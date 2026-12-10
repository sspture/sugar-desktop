use sugar_core::{
    ActionTag, DeliveryReport, EngineConfig, EngineEvent, EngineStep, EventQuotas, FrameSnapshot,
    GoalActor, GoalConfig, GoalLedger, GoalSection, PageId,
    round::{Round, RoundConfig, RoundObservation},
    route_map::FloorProgress,
    rules_common::CheckpointObservation,
};

fn round() -> Round {
    Round::new(
        EngineConfig::default(),
        RoundConfig::default(),
        GoalLedger::new(GoalConfig {
            actor: GoalActor::Middle,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            targets: Vec::new(),
            quotas: EventQuotas::default(),
        }),
        0,
    )
}

#[test]
fn battle_vote_needs_distinct_confirmed_frames_and_same_page_departure_releases_attempt() {
    let mut round = round();
    let mut evidence = RoundObservation::default();
    evidence.common.battle.enemy_info = Some(false);
    evidence.common.battle.declaration_sample = Some(true);
    let frame = |seq| FrameSnapshot::known(seq, PageId::Battle);
    assert!(matches!(
        round.on_frame(100, frame(1), &evidence).engine,
        EngineStep::Wait(_)
    ));
    assert!(matches!(
        round.on_frame(200, frame(2), &evidence).engine,
        EngineStep::Wait(_)
    ));
    assert!(matches!(
        round.on_frame(250, frame(2), &evidence).engine,
        EngineStep::Wait(_)
    ));
    let EngineStep::Act(intent) = round.on_frame(400, frame(3), &evidence).engine else {
        panic!("a second confirmed vote should declare battle");
    };
    assert_eq!(intent.action, ActionTag::BattleStart);
    round.control(
        410,
        EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
    );
    evidence.common.battle.declaration_sample = Some(false);
    for seq in 4..=6 {
        round.on_frame(500 + seq * 100, frame(seq), &evidence);
    }
    assert_eq!(round.engine.pending_attempt(), None);
}

#[test]
fn checkpoint_progress_is_confirmed_and_cannot_regress() {
    let mut round = round();
    let mut evidence = RoundObservation::default();
    evidence.common.checkpoint = CheckpointObservation::Reached(2);
    assert!(matches!(
        round
            .on_frame(
                100,
                FrameSnapshot::known(1, PageId::CheckpointNotice),
                &evidence
            )
            .engine,
        EngineStep::Wait(_)
    ));
    assert_eq!(round.goals.checkpoint(), 0.0);
    let EngineStep::Act(intent) = round
        .on_frame(
            200,
            FrameSnapshot::known(2, PageId::CheckpointNotice),
            &evidence,
        )
        .engine
    else {
        panic!("a confirmed checkpoint should offer continuation");
    };
    assert_eq!(round.routes.map.progress, Some(FloorProgress::Second));
    assert_eq!(round.goals.checkpoint(), 2.0);
    round.control(
        300,
        EngineEvent::Delivery(intent.attempt, DeliveryReport::NotSent),
    );
    evidence.common.checkpoint = CheckpointObservation::Reached(1);
    round.on_frame(
        1500,
        FrameSnapshot::known(3, PageId::CheckpointNotice),
        &evidence,
    );
    assert_eq!(round.routes.map.progress, Some(FloorProgress::Second));
    assert_eq!(round.goals.checkpoint(), 2.0);
}

#[test]
fn safety_route_exit_confirms_only_after_the_escape_menu_input_is_dispatched() {
    for (report, expected) in [
        (DeliveryReport::Sent, ActionTag::EscapeConfirm),
        (DeliveryReport::DeliveryUnknown, ActionTag::EscapeConfirm),
        (DeliveryReport::NotSent, ActionTag::EscapeClose),
    ] {
        let mut round = round();
        round.config.routes.safety.enabled = true;
        let mut view = RoundObservation::default();
        view.route.safety.boss_shop_checkpoint_exit = true;
        round.on_frame(100, FrameSnapshot::known(1, PageId::Safety), &view);
        let EngineStep::Act(open) = round
            .on_frame(250, FrameSnapshot::known(2, PageId::Safety), &view)
            .engine
        else {
            panic!("the S3 route gate should ask to leave");
        };
        assert_eq!(open.action, ActionTag::EscapeMenu);
        round.control(300, EngineEvent::Delivery(open.attempt, report));
        for (sequence, time) in [(3, 850), (4, 1_000), (5, 1_150)] {
            if let EngineStep::Act(action) = round
                .on_frame(time, FrameSnapshot::known(sequence, PageId::Escape), &view)
                .engine
            {
                assert_eq!(action.action, expected, "{report:?}");
                break;
            }
            assert_ne!(sequence, 5, "escape page should be handled: {report:?}");
        }
    }
}

#[test]
fn verified_cancel_releases_only_matching_clinic_and_extra_reward_state() {
    use sugar_core::rules_common::{ClinicMode, CommonObservation, ExtraRewardObservation};
    for (origin, destination, tag) in [
        (
            PageId::Clinic,
            PageId::ClinicReport,
            ActionTag::ClinicConfirm,
        ),
        (
            PageId::Confirmation,
            PageId::Settlement,
            ActionTag::ExtraRewardConfirm,
        ),
    ] {
        let mut round = round();
        round.config.common.clinic = ClinicMode::Gold;
        round.config.common.extra_reward = true;
        let mut view = RoundObservation::default();
        if origin == PageId::Confirmation {
            view.common.extra_reward = ExtraRewardObservation {
                dialog: true,
                ready: true,
                count: Some(1),
                ..Default::default()
            };
        }
        round.on_frame(100, FrameSnapshot::known(1, origin), &view);
        let EngineStep::Act(intent) = round
            .on_frame(200, FrameSnapshot::known(2, origin), &view)
            .engine
        else {
            panic!("expected {tag:?}")
        };
        assert_eq!(intent.action, tag);
        let tx = intent.transaction.unwrap();
        round.control(
            210,
            EngineEvent::Delivery(intent.attempt, DeliveryReport::DeliveryUnknown),
        );
        let next = FrameSnapshot::known(3, destination);
        let business_receipt = |round: &Round| {
            round
                .common
                .receipt_evidence(next, &CommonObservation::default())
        };
        let previous = business_receipt(&round).unwrap();
        round.control(
            220,
            EngineEvent::VerifiedCancel(sugar_core::TransactionId(tx.0 + 50)),
        );
        assert_eq!(business_receipt(&round), Some(previous));
        round.control(215, EngineEvent::VerifiedCancel(tx));
        assert_eq!(business_receipt(&round), Some(previous));
        round.control(230, EngineEvent::VerifiedCancel(tx));
        assert_eq!(round.engine.active_receipt_count(), 0);
        assert_eq!(business_receipt(&round), None);
    }
}
