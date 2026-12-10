use sugar_core::*;

const INTERRUPTS: [PageId; 5] = [
    PageId::FlashEffect,
    PageId::FlashEffectNext,
    PageId::Announcement,
    PageId::Clinic,
    PageId::CardDetail,
];
const POINT: [u16; 2] = [640, 360];
const HOME: PageId = PageId::Shop;

#[derive(Clone, Copy, Debug)]
enum Fault {
    Sent,
    DeliveryUnknown,
    TransportTimeout,
    EvidenceTimeout,
    PauseResume,
}

const FAULTS: [Fault; 5] = [
    Fault::Sent,
    Fault::DeliveryUnknown,
    Fault::TransportTimeout,
    Fault::EvidenceTimeout,
    Fault::PauseResume,
];

struct Replay {
    engine: Engine,
    time: u64,
    seq: u64,
}

impl Replay {
    fn new(mode: RunMode) -> Self {
        Self {
            engine: Engine::new(
                EngineConfig {
                    mode,
                    ..EngineConfig::default()
                },
                0,
            ),
            time: 0,
            seq: 0,
        }
    }
    fn event(&mut self, event: EngineEvent) -> EngineStep {
        self.time += 1;
        self.engine.step(self.time, event)
    }
    fn frame(
        &mut self,
        page: PageId,
        board: u64,
        receipt: Option<ReceiptEvidence>,
        rule: RuleDecision,
    ) -> EngineStep {
        self.seq += 1;
        self.time += 1;
        self.engine.on_frame(
            self.time,
            FrameSnapshot {
                receipt,
                ..FrameSnapshot::known(self.seq, page).with_board(BoardFingerprint(board))
            },
            |_| rule,
        )
    }
    fn pair(
        &mut self,
        page: PageId,
        board: u64,
        receipt: Option<ReceiptEvidence>,
        rule: RuleDecision,
    ) -> EngineStep {
        let first = self.frame(page, board, receipt, RuleDecision::Idle);
        assert_eq!(first, EngineStep::Wait(WaitReason::Confirming));
        self.frame(page, board, receipt, rule)
    }
    fn issue(&mut self, page: PageId, action: ActionSpec) -> ActionIntent {
        let step = self.pair(page, 1, None, RuleDecision::Offer(action));
        let EngineStep::Act(intent) = step else {
            panic!("expected Act, got {step:?}")
        };
        intent
    }
}

fn guard_case(tag: ActionTag, interrupt: PageId, mode: RunMode, fault: Fault) {
    let mut state = Replay::new(mode);
    let tx = TransactionId(101);
    let expected = ReceiptEvidence {
        transaction: tx,
        action: tag,
    };
    let spec = ActionSpec::transaction(tag, POINT, tx).unwrap();
    let intent = state.issue(HOME, spec.clone());
    let report = match fault {
        Fault::DeliveryUnknown => DeliveryReport::DeliveryUnknown,
        Fault::TransportTimeout => DeliveryReport::TimedOut,
        _ => DeliveryReport::Sent,
    };
    state.event(EngineEvent::Delivery(intent.attempt, report));
    let wrong = ReceiptEvidence {
        transaction: TransactionId(102),
        action: tag,
    };
    state.pair(interrupt, 2, Some(wrong), RuleDecision::Offer(spec.clone()));
    assert_eq!(
        state.engine.suspended_count(),
        1,
        "{tag:?} {interrupt:?} {mode:?} {fault:?}"
    );
    assert_eq!(
        state.engine.active_receipts().collect::<Vec<_>>(),
        [expected]
    );
    if mode == RunMode::Formal && !matches!(fault, Fault::Sent | Fault::PauseResume) {
        state.time += 25_000;
        assert!(!matches!(
            state.frame(interrupt, 2, None, RuleDecision::Offer(spec.clone())),
            EngineStep::HoldForUser(_) | EngineStep::Collected(_)
        ));
        assert_eq!(state.engine.active_receipt_count(), 0);
        assert!(!matches!(
            state.pair(HOME, 1, Some(expected), RuleDecision::Offer(spec)),
            EngineStep::Act(ActionIntent {
                transaction: Some(_),
                ..
            }) | EngineStep::Collected(_)
                | EngineStep::HoldForUser(_)
        ));
        return;
    }
    state.time += if mode == RunMode::Debug { 25_000 } else { 200 };
    assert!(!matches!(
        state.frame(interrupt, 2, None, RuleDecision::Offer(spec.clone())),
        EngineStep::Act(_)
    ));
    if matches!(fault, Fault::PauseResume) {
        assert_eq!(
            state.event(EngineEvent::Pause),
            EngineStep::HoldForUser(PauseReason::User)
        );
        state.time += 50_000;
        state.event(EngineEvent::Resume);
        assert_eq!(state.engine.active_receipt_count(), 1);
    }
    let result = state.pair(HOME, 1, None, RuleDecision::Offer(spec.clone()));
    assert_eq!(result, EngineStep::Wait(WaitReason::AwaitingEvidence));
    assert_eq!(state.engine.suspended_count(), 0);
    if matches!(fault, Fault::EvidenceTimeout) {
        state.time += tag.policy().timeout_ms;
        assert_eq!(
            state.frame(HOME, 1, None, RuleDecision::Offer(spec.clone())),
            EngineStep::HoldForUser(PauseReason::ReceiptUnverified(expected))
        );
        assert_eq!(state.engine.active_receipt_count(), 1);
        state.event(EngineEvent::Resume);
        let first = state.frame(HOME, 1, Some(expected), RuleDecision::Offer(spec.clone()));
        assert_eq!(first, EngineStep::Wait(WaitReason::Confirming));
    }
    assert_eq!(
        state.frame(HOME, 1, Some(expected), RuleDecision::Offer(spec.clone())),
        EngineStep::Collected(expected)
    );
    assert_eq!(state.engine.active_receipt_count(), 0);
    assert!(!matches!(
        state.frame(HOME, 1, Some(expected), RuleDecision::Offer(spec)),
        EngineStep::Act(_) | EngineStep::Collected(_)
    ));
}

#[test]
fn protected_actions_interrupt_delivery_and_mode_matrix() {
    let mut executed = 0;
    for &tag in ActionTag::ALL
        .iter()
        .filter(|tag| tag.policy().effect == EffectKind::IrreversibleTx)
    {
        for interrupt in INTERRUPTS {
            for mode in [RunMode::Formal, RunMode::Debug] {
                for fault in FAULTS {
                    guard_case(tag, interrupt, mode, fault);
                    executed += 1;
                }
            }
        }
    }
    assert_eq!(executed, 13 * 5 * 2 * 5);
    println!("{executed} irreversible fault subcases");
}

#[test]
fn a_fresh_transaction_id_cannot_retry_an_unverified_purchase_on_the_same_shelf() {
    let mut state = Replay::new(RunMode::Formal);
    let tag = ActionTag::PaidRewardConfirm;
    let first = ActionSpec::transaction(tag, POINT, TransactionId(1)).unwrap();
    let sent = state.issue(HOME, first);
    state.event(EngineEvent::Delivery(
        sent.attempt,
        DeliveryReport::DeliveryUnknown,
    ));
    let other = ActionSpec::transaction(tag, POINT, TransactionId(2)).unwrap();
    state.time += tag.policy().timeout_ms;
    assert!(matches!(
        state.frame(HOME, 1, None, RuleDecision::Offer(other.clone())),
        EngineStep::Recover(RecoveryIntent { ticket: None, .. })
    ));
    assert_eq!(state.engine.active_receipt_count(), 0);
    assert!(matches!(
        state.frame(HOME, 1, None, RuleDecision::Offer(other)),
        EngineStep::Act(ActionIntent {
            action: ActionTag::RecoveryBack,
            transaction: None,
            ..
        })
    ));
}

#[test]
fn even_an_unacknowledged_debug_intent_keeps_receipt_until_cancel_or_proof() {
    let mut state = Replay::new(RunMode::Debug);
    let tx = TransactionId(3);
    let spec = ActionSpec::transaction(ActionTag::CodexStore, POINT, tx).unwrap();
    let intent = state.issue(HOME, spec.clone());
    state.time += 3000;
    let receipt = ReceiptEvidence {
        transaction: tx,
        action: spec.tag(),
    };
    assert_eq!(
        state.frame(HOME, 1, None, RuleDecision::Offer(spec.clone())),
        EngineStep::HoldForUser(PauseReason::ReceiptUnverified(receipt))
    );
    state.event(EngineEvent::VerifiedCancel(tx));
    state.event(EngineEvent::Resume);
    assert_eq!(state.engine.active_receipt_count(), 0);
    let step = state.pair(HOME, 1, None, RuleDecision::Offer(spec));
    assert_eq!(step, EngineStep::Wait(WaitReason::BlockedTransaction));
    state.event(EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent));
    assert_eq!(state.engine.active_receipt_count(), 0);
}

#[test]
fn an_explicit_cancel_retires_a_rolled_back_transaction_id() {
    let mut state = Replay::new(RunMode::Formal);
    let tx = TransactionId(31);
    let spec = ActionSpec::transaction(ActionTag::CodexStore, POINT, tx).unwrap();
    let intent = state.issue(HOME, spec.clone());
    state.event(EngineEvent::Delivery(
        intent.attempt,
        DeliveryReport::NotSent,
    ));
    state.event(EngineEvent::VerifiedCancel(tx));
    state.event(EngineEvent::Pause);
    state.event(EngineEvent::Resume);
    assert_eq!(
        state.pair(HOME, 1, None, RuleDecision::Offer(spec)),
        EngineStep::Wait(WaitReason::BlockedTransaction)
    );
}

#[test]
fn not_sent_rolls_back_but_late_not_sent_cannot_overturn_a_send() {
    let mut state = Replay::new(RunMode::Formal);
    let tx = TransactionId(4);
    let spec = ActionSpec::transaction(ActionTag::CodexStore, POINT, tx).unwrap();
    let first = state.issue(HOME, spec.clone());
    state.event(EngineEvent::Delivery(
        first.attempt,
        DeliveryReport::NotSent,
    ));
    assert_eq!(state.engine.active_receipt_count(), 0);
    let step = state.frame(HOME, 1, None, RuleDecision::Offer(spec));
    let EngineStep::Act(second) = step else {
        panic!("{step:?}")
    };
    assert_ne!(second.attempt, first.attempt);
    state.event(EngineEvent::Delivery(
        second.attempt,
        DeliveryReport::DeliveryUnknown,
    ));
    state.event(EngineEvent::Delivery(
        second.attempt,
        DeliveryReport::NotSent,
    ));
    assert_eq!(state.engine.active_receipt_count(), 1);
}

#[test]
fn nested_interrupts_resume_in_order_and_keep_remaining_time() {
    let mut state = Replay::new(RunMode::Formal);
    let main =
        ActionSpec::input(ActionTag::Navigate, POINT, Completion::Page(PageId::Route)).unwrap();
    let outer = state.issue(HOME, main);
    state.event(EngineEvent::Delivery(outer.attempt, DeliveryReport::Sent));
    state.time = 1000;
    let opening =
        ActionSpec::input(ActionTag::CloseAnnouncement, POINT, Completion::Page(HOME)).unwrap();
    let popup = state.pair(PageId::Announcement, 2, None, RuleDecision::Offer(opening));
    let EngineStep::Act(popup) = popup else {
        panic!("{popup:?}")
    };
    state.event(EngineEvent::Delivery(popup.attempt, DeliveryReport::Sent));
    state.time = 2000;
    state.pair(PageId::CardDetail, 3, None, RuleDecision::Idle);
    assert_eq!(state.engine.suspended_count(), 2);
    state.time = 40_000;
    state.pair(PageId::Announcement, 2, None, RuleDecision::Idle);
    assert_eq!(state.engine.pending_attempt(), Some(popup.attempt));
    assert_eq!(state.engine.suspended_count(), 1);
    state.pair(HOME, 1, None, RuleDecision::Idle);
    assert_eq!(state.engine.pending_attempt(), Some(outer.attempt));
    assert_eq!(state.engine.suspended_count(), 0);
    state.time += 1900;
    assert_eq!(
        state.frame(HOME, 1, None, RuleDecision::Idle),
        EngineStep::Wait(WaitReason::AwaitingEvidence)
    );
    state.time += 150;
    assert_eq!(
        state.frame(HOME, 1, None, RuleDecision::Idle),
        EngineStep::Wait(WaitReason::Idle)
    );
    assert!(state.engine.pending_attempt().is_none());
}

#[test]
fn only_linked_settlement_interrupt_retires_the_continuation_on_page_23() {
    for (popup, retired) in [
        (PageId::FlashEffect, true),
        (PageId::FlashEffectNext, true),
        (PageId::Confirmation, false),
        (PageId::CardDetail, false),
    ] {
        let mut state = Replay::new(RunMode::Formal);
        let spec =
            ActionSpec::input(ActionTag::SettlementContinue, POINT, Completion::Departed).unwrap();
        let first = state.issue(PageId::Settlement, spec);
        state.event(EngineEvent::Delivery(first.attempt, DeliveryReport::Sent));
        state.pair(popup, 2, None, RuleDecision::Idle);
        state.pair(PageId::Settlement, 1, None, RuleDecision::Idle);
        assert_eq!(state.engine.pending_attempt().is_none(), retired);
        assert_eq!(state.engine.suspended_count(), 0);
    }
}

#[test]
fn locked_same_page_retires_only_after_two_new_board_frames() {
    let mut state = Replay::new(RunMode::Formal);
    let first = ActionSpec::input(ActionTag::EventChoice, POINT, Completion::BoardChanged).unwrap();
    let old = state.issue(PageId::Event, first.clone());
    state.event(EngineEvent::Delivery(old.attempt, DeliveryReport::Sent));
    assert_eq!(
        state.frame(PageId::Event, 2, None, RuleDecision::Offer(first.clone())),
        EngineStep::Wait(WaitReason::Confirming)
    );
    assert_eq!(state.engine.visit(), old.visit);
    assert_eq!(
        state.frame(PageId::Event, 1, None, RuleDecision::Offer(first.clone())),
        EngineStep::Wait(WaitReason::AwaitingEvidence)
    );
    let step = state.pair(PageId::Event, 2, None, RuleDecision::Offer(first));
    let EngineStep::Act(next) = step else {
        panic!("{step:?}")
    };
    assert!(next.visit > old.visit);
    assert_ne!(next.attempt, old.attempt);
}

#[test]
fn unverified_nonpayment_receipt_retires_on_unexpected_business_page() {
    let mut state = Replay::new(RunMode::Formal);
    let spec = ActionSpec::transaction(ActionTag::RewardReceipt, POINT, TransactionId(1)).unwrap();
    let start = state.issue(HOME, spec.clone());
    state.event(EngineEvent::Delivery(start.attempt, DeliveryReport::Sent));
    state.pair(PageId::Route, 2, None, RuleDecision::Idle);
    assert_eq!(state.engine.active_receipt_count(), 0);
    assert!(state.engine.pending_attempt().is_none());
    assert_eq!(
        state.frame(PageId::Route, 2, None, RuleDecision::Offer(spec)),
        EngineStep::Wait(WaitReason::BlockedTransaction)
    );
}
