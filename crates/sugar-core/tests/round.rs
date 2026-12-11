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
fn watchdog_reopens_the_round_through_its_verified_escape_menu() {
    use sugar_core::{InputCommand, LogicalPoint, Recovery};

    let mut round = round();
    round.enable_round_restart_on_stall();
    // Start reloads the runner's saved configuration, including the session's recovery choice.
    round.restart(0, &round.goals.clone());
    let mut view = RoundObservation::default();
    view.common.escape_menu_visible = true;
    let story = |sequence| FrameSnapshot::known(sequence, PageId::Story);
    round.on_frame(0, story(1), &view);
    round.on_frame(250, story(2), &view);
    let recovery = round.on_frame(180_500, story(3), &view).engine;
    assert!(
        matches!(recovery, EngineStep::Recover(intent) if intent.reason == Recovery::ClearRecognition && intent.ticket.is_none()),
        "{recovery:?}"
    );
    assert!(matches!(
        round.on_frame(180_750, story(4), &view).engine,
        EngineStep::Wait(_)
    ));
    let EngineStep::Act(menu) = round.on_frame(181_000, story(5), &view).engine else {
        panic!("verified menu should open");
    };
    assert_eq!(menu.action, ActionTag::EscapeMenu);
    assert_eq!(menu.input, InputCommand::Tap(LogicalPoint::new(1220, 41)));
    round.control(
        181_001,
        EngineEvent::Delivery(menu.attempt, DeliveryReport::Sent),
    );

    let escape = |sequence| FrameSnapshot::known(sequence, PageId::Escape);
    round.on_frame(181_750, escape(6), &view);
    let EngineStep::Act(exit) = round.on_frame(182_000, escape(7), &view).engine else {
        panic!("recognized escape menu should be confirmed");
    };
    assert_eq!(exit.action, ActionTag::EscapeConfirm);
    assert_eq!(exit.input, InputCommand::Tap(LogicalPoint::new(1140, 669)));
    round.control(
        182_001,
        EngineEvent::Delivery(exit.attempt, DeliveryReport::Sent),
    );
    for (now, sequence) in [(182_750, 8), (183_000, 9)] {
        round.on_frame(
            now,
            FrameSnapshot::known(sequence, PageId::Formation),
            &view,
        );
    }
    assert!(round.common.flow.escape_seen);
}

#[test]
fn round_restart_does_not_tap_an_unverified_menu_or_confirm_crystals() {
    use sugar_core::{CrystalSpend, LogicalPoint};

    let mut round = round();
    round.enable_round_restart_on_stall();
    let view = RoundObservation::default();
    for (now, sequence) in [(0, 1), (250, 2), (180_500, 3), (180_750, 4), (181_000, 5)] {
        let step = round
            .on_frame(now, FrameSnapshot::known(sequence, PageId::Story), &view)
            .engine;
        assert!(!matches!(step, EngineStep::Act(_)), "{step:?}");
    }
    let mut frame = FrameSnapshot::known(6, PageId::Confirmation);
    frame.flags.crystal_spend = Some(CrystalSpend::Cancel(LogicalPoint::new(435, 454)));
    for (now, sequence) in [(181_250, 6), (181_500, 7)] {
        frame.sequence = sequence;
        let step = round.on_frame(now, frame, &view).engine;
        assert!(
            matches!(
                step,
                EngineStep::Wait(_)
                    | EngineStep::Act(sugar_core::ActionIntent {
                        action: ActionTag::CrystalCancel,
                        ..
                    })
            ),
            "{step:?}"
        );
    }
}

#[test]
fn opening_map_without_a_verified_close_releases_ownership_with_a_guarded_back() {
    use sugar_core::{
        InputCommand,
        route_map::{MapEvidence, MapTile, NodePosition, RouteNode},
    };

    for (disable, unknown) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut round = round();
        round.config.routes.map.farming = true;
        let mut map = MapEvidence::default();
        let origin = NodePosition::new(3, 1).unwrap();
        let next = NodePosition::new(3, 2).unwrap();
        map.set_origin(origin, Some(true));
        map.graph.set_tile(
            next,
            Some(MapTile {
                kind: RouteNode::Battle,
                reward: Default::default(),
            }),
        );
        map.graph.set_link(origin, next, Some(true));
        let mut observation = RoundObservation::default();
        observation.route.map = Some(map);
        observation.route.survey_enabled = true;
        observation.season.s1.preview_control = Some(true);
        let frame = |now, sequence, page, round: &mut Round| {
            round.on_frame(now, FrameSnapshot::known(sequence, page), &observation)
        };
        frame(100, 1, PageId::Route, &mut round);
        let EngineStep::Act(open) = frame(200, 2, PageId::Route, &mut round).engine else {
            panic!("opening map button should be used");
        };
        round.control(
            220,
            EngineEvent::Delivery(open.attempt, DeliveryReport::Sent),
        );
        frame(800, 3, PageId::ExpandedMap, &mut round);
        frame(1100, 4, PageId::ExpandedMap, &mut round);
        if disable {
            round.set_route_navigation(false);
        }
        let at = if disable { 1_500 } else { 18_200 };
        let step = if unknown {
            round.on_frame(at, FrameSnapshot::unknown(5, None), &observation)
        } else {
            frame(at, 5, PageId::ExpandedMap, &mut round)
        };
        assert!(
            matches!(step.engine, EngineStep::Act(ref action) if action.action == ActionTag::RecoveryBack && action.input == InputCommand::Back),
            "{disable}/{unknown}: {step:?}"
        );
        let EngineStep::Act(back) = step.engine else {
            unreachable!()
        };
        round.control(
            at + 50,
            EngineEvent::Delivery(back.attempt, DeliveryReport::Sent),
        );
        frame(at + 600, 6, PageId::Route, &mut round);
        assert!(
            !matches!(frame(at+800, 7, PageId::Route, &mut round).engine, EngineStep::Act(ref action) if action.action == ActionTag::Navigate),
            "fallback must not reopen the survey"
        );
    }
}

#[test]
fn a_conflicting_event_returns_before_it_can_restart() {
    use sugar_core::{Recovery, route_events::EventIdentity};

    let mut round = round();
    round.config.routes.event.enabled = true;
    let mut observation = RoundObservation::default();
    observation.route.event.identity = EventIdentity::Ambiguous;
    observation.route.event.require_verified_options = true;
    observation.route.event.configured_followup = true;
    let event = |seq| FrameSnapshot {
        subtype: Some(3),
        ..FrameSnapshot::known(seq, PageId::Event)
    };
    for (seq, now) in [(1, 100), (2, 250), (3, 900)] {
        round.on_frame(now, event(seq), &observation);
    }
    let early = round.on_frame(6_000, event(4), &observation);
    assert!(matches!(early.engine, EngineStep::Wait(_)), "{early:?}");
    let back = round.on_frame(13_000, event(5), &observation);
    let EngineStep::Act(action) = back.engine else {
        panic!("expected a verified foreground back attempt: {back:?}");
    };
    assert_eq!(action.action, ActionTag::RecoveryBack);
    round.control(
        13_050,
        EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
    );
    let before_restart = round.on_frame(50_000, event(6), &observation);
    assert!(
        matches!(before_restart.engine, EngineStep::Wait(_)),
        "{before_restart:?}"
    );
    let result = round.on_frame(51_000, event(7), &observation);
    assert!(
        matches!(result.engine, EngineStep::Recover(recovery) if recovery.reason == Recovery::StaticUnknown && recovery.ticket.is_some()),
        "{result:?}"
    );
}

#[test]
fn recognition_recheck_does_not_short_circuit_the_engine_watchdog() {
    use sugar_core::{Engine, Recovery, RuleDecision, Watchdog};

    let mut engine = Engine::new(
        EngineConfig {
            watchdog: Watchdog::Recover,
            ..Default::default()
        },
        0,
    );
    let event = |seq| FrameSnapshot::known(seq, PageId::Event);
    let recheck = |_| RuleDecision::Recover(Recovery::RecheckFrame);
    engine.on_frame(100, event(1), recheck);
    engine.on_frame(200, event(2), recheck);
    assert!(
        matches!(engine.on_frame(180_300, event(3), recheck), EngineStep::Recover(recovery) if recovery.reason == Recovery::Watchdog && recovery.ticket.is_some())
    );
}

#[test]
fn a_business_watchdog_request_cannot_restart_before_the_watchdog_deadline() {
    use sugar_core::{Engine, Recovery, RuleDecision, Watchdog};

    let mut engine = Engine::new(
        EngineConfig {
            watchdog: Watchdog::Recover,
            ..Default::default()
        },
        0,
    );
    let frame = |seq| FrameSnapshot::known(seq, PageId::Shop);
    let recover = |_| RuleDecision::Recover(Recovery::Watchdog);
    engine.on_frame(100, frame(1), recover);
    engine.on_frame(200, frame(2), recover);
    assert!(matches!(
        engine.on_frame(6_000, frame(3), recover),
        EngineStep::Wait(_)
    ));
    assert!(
        matches!(engine.on_frame(180_300, frame(4), recover), EngineStep::Recover(intent)
        if intent.reason==Recovery::Watchdog && intent.ticket.is_some())
    );
}

#[test]
fn unsent_map_drags_do_not_spend_the_physical_sweep_budget() {
    use sugar_core::{
        InputCommand,
        route_map::{MapEvidence, MapTile, NodePosition, RouteNode},
        route_survey::MapView,
    };

    let mut round = round();
    round.config.routes.map.farming = true;
    let origin = NodePosition::new(3, 1).unwrap();
    let mut map = MapEvidence::default();
    map.set_origin(origin, Some(true));
    let mut observation = RoundObservation::default();
    observation.route.map = Some(map);
    observation.route.survey_enabled = true;
    observation.season.s1.preview_control = Some(true);
    round.on_frame(100, FrameSnapshot::known(1, PageId::Route), &observation);
    let EngineStep::Act(open) = round
        .on_frame(200, FrameSnapshot::known(2, PageId::Route), &observation)
        .engine
    else {
        panic!("expected map button")
    };
    round.control(
        250,
        EngineEvent::Delivery(open.attempt, DeliveryReport::Sent),
    );

    let mut columns = vec![[None; 5]; 3];
    for (column, kind) in [RouteNode::Empty, RouteNode::Battle, RouteNode::Safety]
        .into_iter()
        .enumerate()
    {
        columns[column][2] = Some(MapTile {
            kind,
            reward: Default::default(),
        });
    }
    observation.season.s1.expanded_controls_verified = true;
    observation.route.survey_view = Some(MapView {
        start: Some((0, 3)),
        columns,
        ..Default::default()
    });
    let expanded = |seq| FrameSnapshot::known(seq, PageId::ExpandedMap);
    round.on_frame(800, expanded(3), &observation);
    round.on_frame(1_100, expanded(4), &observation);
    for seq in 5..=16 {
        let at = 1_400 + (seq - 5) * 300;
        let step = round.on_frame(at, expanded(seq), &observation);
        let EngineStep::Act(drag) = step.engine else {
            panic!("expected same retryable swipe at #{seq}: {step:?}")
        };
        assert_eq!(drag.action, ActionTag::Scroll);
        assert!(
            matches!(drag.input, InputCommand::Swipe {from, to, ..} if from.0 == [850,423] && to.0 == [530,423])
        );
        round.control(
            at + 10,
            EngineEvent::Delivery(drag.attempt, DeliveryReport::NotSent),
        );
    }
    assert!(
        matches!(round.on_frame(18_200, expanded(17), &observation).engine,
        EngineStep::Act(ref action) if action.action == ActionTag::Navigate && matches!(action.input, InputCommand::Tap(_)))
    );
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

#[test]
fn ordinary_and_flash_notices_wait_for_the_opening_animation_before_closing() {
    use sugar_core::{InputCommand, LogicalPoint, rules_common::NoticeKind};

    for (kind, subtype) in [
        (NoticeKind::Other, Some(0)),
        (NoticeKind::CardFlashResult, None),
    ] {
        let mut run = round();
        let mut view = RoundObservation::default();
        let notice = |sequence| FrameSnapshot {
            subtype,
            ..FrameSnapshot::known(sequence, PageId::Notice)
        };
        run.on_frame(100, FrameSnapshot::known(1, PageId::Event), &view);
        run.on_frame(200, FrameSnapshot::known(2, PageId::Event), &view);
        view.common.notice.kind = kind;
        run.on_frame(500, notice(3), &view);
        for (at, sequence) in [(650, 4), (800, 5), (950, 6)] {
            let step = run.on_frame(at, notice(sequence), &view).engine;
            assert!(
                matches!(step, EngineStep::Wait(_)),
                "{kind:?} at {at}: {step:?}"
            );
        }
        let step = run.on_frame(1000, notice(7), &view).engine;
        assert!(
            matches!(step, EngineStep::Act(intent) if intent.action == ActionTag::CloseNotice
                && intent.input == InputCommand::Tap(LogicalPoint::new(695, 674))),
            "{kind:?}",
        );
    }
}

#[test]
fn ordinary_story_rearms_on_the_next_text_without_rearming_the_same_board() {
    use sugar_core::{BoardFingerprint, InputCommand, LogicalPoint};

    let mut run = round();
    let mut view = RoundObservation::default();
    view.common.story_continue = true;
    view.common.story_board = Some(BoardFingerprint(10));
    let story = |sequence| FrameSnapshot::known(sequence, PageId::Story);
    run.on_frame(0, story(1), &view);
    let EngineStep::Act(first) = run.on_frame(250, story(2), &view).engine else {
        panic!("the first story page should advance");
    };
    assert_eq!(first.action, ActionTag::StoryContinue);
    assert_eq!(first.input, InputCommand::Tap(LogicalPoint::new(1196, 623)));
    run.control(
        251,
        EngineEvent::Delivery(first.attempt, DeliveryReport::Sent),
    );

    // The arrow disappears and the same text can return after an unanswered tap.
    run.on_frame(600, FrameSnapshot::unknown(3, None), &view);
    assert!(matches!(
        run.on_frame(850, story(4), &view).engine,
        EngineStep::Wait(_)
    ));
    let EngineStep::Act(retry) = run.on_frame(3500, story(5), &view).engine else {
        panic!("one retry of the same story should remain available");
    };
    assert_eq!(retry.visit, first.visit);
    run.control(
        3501,
        EngineEvent::Delivery(retry.attempt, DeliveryReport::Sent),
    );
    assert!(matches!(
        run.on_frame(7000, story(6), &view).engine,
        EngineStep::Wait(_)
    ));
    assert!(matches!(
        run.on_frame(7100, FrameSnapshot::unknown(7, None), &view)
            .engine,
        EngineStep::Wait(_)
    ));

    // A single changed sample is insufficient, even after the old visit exhausted its retries.
    view.common.story_board = Some(BoardFingerprint(11));
    assert!(matches!(
        run.on_frame(7250, story(8), &view).engine,
        EngineStep::Wait(_)
    ));
    view.common.story_board = Some(BoardFingerprint(10));
    let EngineStep::Act(safe_retry) = run.on_frame(7500, story(9), &view).engine else {
        panic!("unchanged story with a visible arrow should receive one safety tap");
    };
    assert_eq!(safe_retry.action, ActionTag::StorySafeTap);
    assert_eq!(
        safe_retry.input,
        InputCommand::Tap(LogicalPoint::new(1196, 630))
    );
    assert_eq!(safe_retry.visit, first.visit);
    run.control(
        7501,
        EngineEvent::Delivery(safe_retry.attempt, DeliveryReport::Sent),
    );
    assert!(matches!(
        run.on_frame(11000, story(10), &view).engine,
        EngineStep::Wait(_)
    ));
    assert!(matches!(
        run.on_frame(11250, story(11), &view).engine,
        EngineStep::Wait(_)
    ));
    view.common.story_board = Some(BoardFingerprint(11));
    assert!(matches!(
        run.on_frame(11500, story(12), &view).engine,
        EngineStep::Wait(_)
    ));
    let EngineStep::Act(next) = run.on_frame(11750, story(13), &view).engine else {
        panic!("confirmed fresh story text must get its own click budget");
    };
    assert_eq!(next.action, ActionTag::StoryContinue);
    assert_ne!(next.visit, first.visit);
}

#[test]
fn stalled_story_gets_one_foreground_checked_safe_tap_after_unknown_has_settled() {
    use sugar_core::{BoardFingerprint, InputCommand, LogicalPoint, MotionFingerprint};

    let mut run = round();
    let mut view = RoundObservation::default();
    view.common.story_continue = true;
    view.common.story_board = Some(BoardFingerprint(10));
    run.on_frame(0, FrameSnapshot::known(1, PageId::Story), &view);
    let EngineStep::Act(story) = run
        .on_frame(250, FrameSnapshot::known(2, PageId::Story), &view)
        .engine
    else {
        panic!("the story should first use its own continue arrow");
    };
    run.control(
        251,
        EngineEvent::Delivery(story.attempt, DeliveryReport::Sent),
    );
    let frame =
        |sequence, motion| FrameSnapshot::unknown(sequence, Some(MotionFingerprint(motion)));
    for (now, seq, motion) in [(500, 3, 1), (2000, 4, 2), (3500, 5, 2), (4999, 6, 2)] {
        assert!(matches!(
            run.on_frame(now, frame(seq, motion), &view).engine,
            EngineStep::Wait(_)
        ));
    }
    let EngineStep::Act(tap) = run.on_frame(5000, frame(7, 2), &view).engine else {
        panic!("the expired story action should release the safe tap");
    };
    assert_eq!(tap.action, ActionTag::UnknownSafeTap);
    assert_eq!(tap.input, InputCommand::Tap(LogicalPoint::new(640, 30)));
    run.control(
        5001,
        EngineEvent::Delivery(tap.attempt, DeliveryReport::Sent),
    );
    for (index, now) in (6000..33_000).step_by(1000).enumerate() {
        assert!(!matches!(
            run.on_frame(now, frame(index as u64 + 8, 3), &view).engine,
            EngineStep::Act(_)
        ));
    }
}

#[test]
fn treated_clinic_exits_after_a_story_and_loading_without_waiting_for_a_patient() {
    use sugar_core::rules_common::ClinicMode;

    let mut run = round();
    run.config.common.clinic = ClinicMode::Gold;
    let mut view = RoundObservation::default();
    let clinic = |sequence| FrameSnapshot::known(sequence, PageId::Clinic);
    run.on_frame(100, clinic(1), &view);
    let EngineStep::Act(pay) = run.on_frame(250, clinic(2), &view).engine else {
        panic!("expected clinic payment");
    };
    assert_eq!(pay.action, ActionTag::ClinicConfirm);
    run.control(
        305,
        EngineEvent::Delivery(pay.attempt, DeliveryReport::Sent),
    );
    view.common.clinic.patient_present = Some(true);
    let room = |sequence| FrameSnapshot::known(sequence, PageId::Waypoint50);
    run.on_frame(600, room(3), &view);
    assert!(matches!(
        run.on_frame(850, room(4), &view).engine,
        EngineStep::Collected(_)
    ));
    run.on_frame(950, room(5), &view);
    run.on_frame(1050, FrameSnapshot::known(6, PageId::Story), &view);
    run.on_frame(1200, FrameSnapshot::known(7, PageId::Story), &view);
    run.on_frame(1400, FrameSnapshot::known(8, PageId::Loading), &view);
    run.on_frame(1600, FrameSnapshot::known(9, PageId::Loading), &view);
    view.common.clinic.patient_present = Some(false);
    run.on_frame(1900, room(10), &view);
    let step = run.on_frame(2150, room(11), &view).engine;
    assert!(
        matches!(step, EngineStep::Act(ref intent) if intent.action == ActionTag::ClinicExitAfterPayment),
        "{step:?}",
    );
}
