use sugar_core::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, DeliveryReport, Engine, EngineConfig,
    EngineEvent, EngineStep, FrameSnapshot, InputCommand, LogicalPoint, PageId, Recovery,
    RuleDecision,
};

fn replay(
    pages: [PageId; 2],
    fingerprints: impl Fn(usize) -> u64,
    decision: impl Fn(usize) -> ActionSpec,
    report: impl Fn(usize) -> DeliveryReport,
) -> Engine {
    let mut engine = Engine::new(EngineConfig::default(), 0);
    let mut sequence = 0;
    let mut now_ms = 0;
    for visit in 0..6 {
        let mut proposed = false;
        for _ in 0..30 {
            sequence += 1;
            now_ms += 200;
            let mut frame = FrameSnapshot::known(sequence, pages[visit % 2])
                .with_board(BoardFingerprint(fingerprints(visit)));
            frame.flags.loop_fingerprint = Some(fingerprints(visit));
            match engine.on_frame(now_ms, frame, |_| RuleDecision::Offer(decision(visit))) {
                EngineStep::Act(intent) => {
                    engine.step(now_ms, EngineEvent::Delivery(intent.attempt, report(visit)));
                    proposed = true;
                    break;
                }
                EngineStep::Recover(intent) if intent.ticket.is_some() => {
                    assert_eq!(intent.reason, Recovery::RepeatedPageLoop);
                    assert_eq!(visit, 5, "the third return is blocked before dispatch");
                    return engine;
                }
                step => assert!(matches!(step, EngineStep::Wait(_)), "{step:?}"),
            }
        }
        assert!(proposed, "visit {visit} did not issue its action");
        now_ms += if visit.is_multiple_of(2) { 600 } else { 8_500 };
    }
    engine
}

fn skip_or_cancel(visit: usize) -> ActionSpec {
    let (action, point) = if visit.is_multiple_of(2) {
        (ActionTag::SkipReward, LogicalPoint::new(915, 669))
    } else {
        (ActionTag::DismissModal, LogicalPoint::new(445, 456))
    };
    ActionSpec::input(action, point, Completion::Advanced).unwrap()
}

#[test]
fn three_identical_round_trips_recover_before_the_last_cancel() {
    let mut engine = replay(
        [PageId::CardOffer, PageId::Confirmation],
        |visit| (visit % 2) as u64,
        skip_or_cancel,
        |_| DeliveryReport::Sent,
    );
    let evidence = engine.take_repeated_page_loop().unwrap();
    assert_eq!(evidence.fingerprints, [1, 0]);
    assert!(evidence.prior_sequences[0] < evidence.prior_sequences[1]);
    assert!(evidence.prior_sequences[1] < evidence.current_sequence);
    assert!(engine.take_repeated_page_loop().is_none());
}

#[test]
fn new_shop_shelves_and_unreported_inputs_do_not_form_a_loop() {
    for (new_shelves, not_sent) in [(true, false), (false, true)] {
        let mut engine = replay(
            [PageId::Shop, PageId::Confirmation],
            |visit| {
                if new_shelves && visit.is_multiple_of(2) {
                    (visit * 3) as u64
                } else {
                    (visit % 2) as u64
                }
            },
            |visit| {
                if visit.is_multiple_of(2) {
                    ActionSpec::input(
                        ActionTag::Navigate,
                        LogicalPoint::new(150, 675),
                        Completion::Advanced,
                    )
                    .unwrap()
                } else {
                    skip_or_cancel(visit)
                }
            },
            |visit| {
                if not_sent && visit == 2 {
                    DeliveryReport::NotSent
                } else {
                    DeliveryReport::Sent
                }
            },
        );
        assert!(engine.take_repeated_page_loop().is_none());
    }
}

#[test]
fn battle_and_a_swipe_between_pages_do_not_form_a_loop() {
    let mut battle = replay(
        [PageId::Battle, PageId::Confirmation],
        |visit| (visit % 2) as u64,
        skip_or_cancel,
        |_| DeliveryReport::Sent,
    );
    assert!(battle.take_repeated_page_loop().is_none());
    let mut scrolling = replay(
        [PageId::CardOffer, PageId::Formation],
        |visit| (visit % 2) as u64,
        |visit| {
            if visit.is_multiple_of(2) {
                ActionSpec::with_input(
                    ActionTag::Scroll,
                    InputCommand::Swipe {
                        from: LogicalPoint::new(700, 350),
                        to: LogicalPoint::new(300, 350),
                        path: Box::new([]),
                        duration_ms: 300,
                        end_hold_ms: 0,
                    },
                    Completion::Advanced,
                )
                .unwrap()
            } else {
                ActionSpec::input(
                    ActionTag::Navigate,
                    LogicalPoint::new(640, 620),
                    Completion::Advanced,
                )
                .unwrap()
            }
        },
        |_| DeliveryReport::Sent,
    );
    assert!(scrolling.take_repeated_page_loop().is_none());
}
