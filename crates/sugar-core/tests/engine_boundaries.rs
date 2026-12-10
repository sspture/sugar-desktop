use sugar_core::*;

#[test]
fn rules_are_lazy_until_a_confirmed_frame_is_clear_of_pending_work() {
    let mut engine = Engine::new(EngineConfig::default(), 0);
    let shop = |seq| FrameSnapshot::known(seq, PageId::Shop);
    let panic_rule = |_| panic!("rule invoked on a blocked frame");
    let act = ActionSpec::input(ActionTag::Navigate, [12, 34], Completion::Departed).unwrap();
    assert_eq!(
        engine.on_frame(1, shop(1), panic_rule),
        EngineStep::Wait(WaitReason::Confirming)
    );
    let unknown = FrameSnapshot::unknown(2, None);
    assert_eq!(
        engine.on_frame(2, unknown, panic_rule),
        EngineStep::Wait(WaitReason::Unknown)
    );
    let mut incomplete = shop(3);
    incomplete.quality = FrameQuality::Incomplete;
    assert_eq!(
        engine.on_frame(3, incomplete, panic_rule),
        EngineStep::Wait(WaitReason::Unknown)
    );
    engine.on_frame(4, shop(4), panic_rule);
    let EngineStep::Act(intent) = engine.on_frame(5, shop(5), |_| RuleDecision::Offer(act)) else {
        panic!("confirmed frame did not run the rule")
    };
    engine.step(
        6,
        EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
    );
    assert_eq!(
        engine.on_frame(7, shop(6), panic_rule),
        EngineStep::Wait(WaitReason::AwaitingEvidence)
    );
    let route = |seq| FrameSnapshot::known(seq, PageId::Route);
    assert_eq!(
        engine.on_frame(8, route(7), panic_rule),
        EngineStep::Wait(WaitReason::Confirming)
    );
    assert!(matches!(
        engine.on_frame(9, route(8), |_| RuleDecision::Hold(
            PauseReason::ActionNeedsUser
        )),
        EngineStep::Act(ActionIntent {
            action: ActionTag::RecoveryBack,
            input: InputCommand::Back,
            ..
        })
    ));
}

#[test]
fn same_page_inputs_have_no_postcondition_and_cool_down_after_delivery() {
    let mut engine = Engine::new(
        EngineConfig {
            delay_multiplier: 3,
            ..Default::default()
        },
        0,
    );
    let page = |seq| FrameSnapshot::known(seq, PageId::Shop);
    let spec = ActionSpec::input(ActionTag::SelectCard, [30, 40], Completion::SamePage).unwrap();
    assert_eq!(
        ActionSpec::input(ActionTag::ClinicConfirm, [30, 40], Completion::SamePage),
        Err(InvalidAction::NeedsTransaction)
    );
    engine.on_frame(1, page(1), |_| panic!("rule on candidate"));
    let EngineStep::Act(first) = engine.on_frame(2, page(2), |_| RuleDecision::Offer(spec.clone()))
    else {
        panic!()
    };
    assert_eq!(engine.pending_attempt(), None);
    assert_eq!(
        engine.on_frame(3, page(3), |_| panic!("rule during delivery")),
        EngineStep::Wait(WaitReason::AwaitingDelivery)
    );
    engine.step(
        4,
        EngineEvent::Delivery(first.attempt, DeliveryReport::Sent),
    );
    assert_eq!(engine.not_before_ms(), 804);
    assert_eq!(
        engine.on_frame(803, page(4), |_| panic!("rule during cooldown")),
        EngineStep::Wait(WaitReason::BackoffUntil(804))
    );
    let EngineStep::Act(second) =
        engine.on_frame(804, page(5), |_| RuleDecision::Offer(spec.clone()))
    else {
        panic!()
    };
    engine.step(
        805,
        EngineEvent::Delivery(second.attempt, DeliveryReport::NotSent),
    );
    assert!(matches!(
        engine.on_frame(806, page(6), |_| RuleDecision::Offer(spec)),
        EngineStep::Act(_)
    ));
    assert_eq!(engine.pending_attempt(), None);
}
