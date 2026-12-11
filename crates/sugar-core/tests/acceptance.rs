use sugar_core::*;

const SOURCE: PageId = PageId::Shop;
const TARGET: [u16; 2] = [410, 320];

fn frame(sequence: u64, page: PageId, fingerprint: u64) -> FrameSnapshot {
    FrameSnapshot::known(sequence, page).with_board(BoardFingerprint(fingerprint))
}

fn confirm(engine: &mut Engine, at: u64, seq: u64, page: PageId, spec: ActionSpec) -> EngineStep {
    let first = frame(seq, page, 1);
    let second = frame(seq + 1, page, 1);
    assert!(matches!(
        engine.on_frame(at, first, |_| RuleDecision::Idle),
        EngineStep::Wait(_)
    ));
    engine.on_frame(at + 1, second, |_| RuleDecision::Offer(spec))
}

fn act(step: EngineStep) -> ActionIntent {
    match step {
        EngineStep::Act(intent) => intent,
        other => panic!("expected intent, got {other:?}"),
    }
}

#[test]
fn payment_releases_input_across_detail_and_keeps_its_single_receipt() {
    let mut engine = Engine::new(EngineConfig::default(), 0);
    let action =
        ActionSpec::transaction(ActionTag::PaidRewardConfirm, TARGET, TransactionId(42)).unwrap();
    let intent = act(confirm(&mut engine, 1, 1, SOURCE, action.clone()));
    engine.step(
        3,
        EngineEvent::Delivery(intent.attempt, DeliveryReport::DeliveryUnknown),
    );
    engine.on_frame(4, frame(3, PageId::CardDetail, 2), |_| RuleDecision::Idle);
    engine.on_frame(5, frame(4, PageId::CardDetail, 2), |_| RuleDecision::Idle);
    assert_eq!(engine.suspended_count(), 0);
    assert_eq!(engine.pending_attempt(), None);
    assert_eq!(engine.active_receipt_count(), 1);
    assert_eq!(
        engine.step(6, EngineEvent::Pause),
        EngineStep::HoldForUser(PauseReason::User)
    );
    engine.step(7, EngineEvent::Resume);
    let receipt = |seq| {
        frame(seq, SOURCE, 1).with_receipt(ReceiptEvidence {
            transaction: TransactionId(42),
            action: ActionTag::PaidRewardConfirm,
        })
    };
    engine.on_frame(8, receipt(5), |_| RuleDecision::Offer(action.clone()));
    assert!(matches!(
        engine.on_frame(9, receipt(6), |_| RuleDecision::Offer(action.clone())),
        EngineStep::Collected(_)
    ));
    assert_eq!(engine.active_receipt_count(), 0);
    assert!(!matches!(
        engine.on_frame(10, receipt(7), |_| RuleDecision::Offer(action.clone())),
        EngineStep::Act(_)
    ));
}

#[test]
fn a_duplicate_frame_is_not_a_second_confirmation() {
    let mut engine = Engine::new(EngineConfig::default(), 0);
    let action =
        ActionSpec::input(ActionTag::Navigate, TARGET, Completion::Page(PageId::Route)).unwrap();
    let first = frame(1, SOURCE, 1);
    assert_eq!(
        engine.on_frame(1, first, |_| RuleDecision::Offer(action.clone())),
        EngineStep::Wait(WaitReason::Confirming)
    );
    assert_eq!(
        engine.on_frame(2, first, |_| RuleDecision::Offer(action.clone())),
        EngineStep::Wait(WaitReason::StaleInput)
    );
    let _ = act(engine.on_frame(3, frame(2, SOURCE, 1), |_| {
        RuleDecision::Offer(action.clone())
    }));
}

#[test]
fn candidate_polling_accelerates_and_a_paid_receipt_requires_the_exact_action() {
    for (performance, ordinary, accelerated) in [
        (Performance::Fast, 150, 100),
        (Performance::Normal, 250, 150),
        (Performance::Slow, 350, 150),
    ] {
        let mut engine = Engine::new(
            EngineConfig {
                performance,
                ..EngineConfig::default()
            },
            0,
        );
        let pending = engine.on_frame(1, frame(1, PageId::Shop, 1), |_| RuleDecision::Idle);
        assert_eq!(engine.interval_ms(&pending), ordinary);
        let pending = engine.on_frame(2, frame(2, PageId::Battle, 1), |_| RuleDecision::Idle);
        assert_eq!(engine.interval_ms(&pending), accelerated);
    }
    let mut engine = Engine::new(EngineConfig::default(), 0);
    let id = TransactionId(7);
    let spec = ActionSpec::transaction(ActionTag::ClinicConfirm, TARGET, id).unwrap();
    let intent = act(confirm(&mut engine, 1, 1, SOURCE, spec));
    engine.step(
        3,
        EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
    );
    let wrong = ReceiptEvidence {
        transaction: id,
        action: ActionTag::PaidRewardConfirm,
    };
    let step = engine.on_frame(4, frame(3, SOURCE, 1).with_receipt(wrong), |_| {
        RuleDecision::Idle
    });
    assert_eq!(step, EngineStep::Wait(WaitReason::AwaitingEvidence));
    assert_eq!(engine.active_receipt_count(), 1);
}
