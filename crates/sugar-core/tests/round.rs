use sugar_core::{
    ActionTag, DeliveryReport, EngineConfig, EngineEvent, EngineStep, EventQuotas, FrameSnapshot,
    GoalActor, GoalConfig, GoalLedger, GoalSection, PageId,
    round::{DecisionDomain, Round, RoundConfig, RoundObservation},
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
fn nightmare_rechecks_only_the_first_delivered_confirmation_on_an_uninterrupted_prompt() {
    use sugar_core::{BoardFingerprint, InputCommand};
    for case in [
        "swallowed",
        "slow delivery",
        "left",
        "disabled",
        "fading",
        "overlay",
        "modal",
        "unknown",
        "changed",
        "uncertain",
        "checkbox only",
        "still visible",
        "delayed exit",
    ] {
        let mut run = round();
        let mut view = RoundObservation::default();
        let mut taps = Vec::new();
        let frames = match case {
            "still visible" => 46,
            "checkbox only" | "delayed exit" => 40,
            _ => 30,
        };
        for seq in 1..=frames {
            let now = seq * 100;
            if case == "slow delivery" && (3..=5).contains(&seq) {
                continue;
            }
            let mut frame = FrameSnapshot::known(seq, PageId::NightmarePrompt);
            view.entry.nightmare_confirm_ready = true;
            match case {
                "left" if seq >= 5 => frame.page = PageId::Loading,
                "delayed exit" if seq >= 14 => frame.page = PageId::Loading,
                "disabled" if seq >= 9 => view.entry.nightmare_confirm_ready = false,
                "checkbox only" if seq >= 9 => {
                    view.entry.nightmare_confirm_ready = false;
                    view.entry.nightmare_checked = Some(true);
                }
                "fading" if seq >= 13 => frame.flags.blank_flash = true,
                "overlay" if seq == 9 => frame.flags.overlay_incomplete = true,
                "modal" if seq == 9 => frame.page = PageId::Confirmation,
                "unknown" if seq == 9 => frame = FrameSnapshot::unknown(seq, None),
                "changed" if seq >= 9 => frame = frame.with_board(BoardFingerprint(7)),
                _ => {}
            }
            if let EngineStep::Act(a) = run.on_frame(now, frame, &view).engine {
                assert_eq!(a.action, ActionTag::NightmareConfirm, "{case}");
                assert_eq!(a.input, InputCommand::Tap([1160, 659].into()));
                taps.push(now);
                let report = if case == "uncertain" {
                    DeliveryReport::DeliveryUnknown
                } else {
                    DeliveryReport::Sent
                };
                let delay = if case == "slow delivery" { 350 } else { 50 };
                run.control(now + delay, EngineEvent::Delivery(a.attempt, report));
            }
        }
        let expected = match case {
            "swallowed" => vec![200, 1500],
            "slow delivery" => vec![200, 1800],
            "still visible" => vec![200, 1500, 4500],
            _ => vec![200],
        };
        assert_eq!(taps, expected, "{case}");
    }
}

#[test]
fn nightmare_checkbox_does_not_spend_the_confirmation_retry() {
    let mut run = round();
    let mut view = RoundObservation::default();
    let mut taps = vec![];
    for seq in 1..=29 {
        let now = seq * 100;
        view.entry.nightmare_checked = Some(!taps.is_empty());
        view.entry.nightmare_confirm_ready = true;
        if let EngineStep::Act(a) = run
            .on_frame(
                now,
                FrameSnapshot::known(seq, PageId::NightmarePrompt),
                &view,
            )
            .engine
        {
            taps.push((a.action, a.input));
            run.control(
                now + 50,
                EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
            );
        }
    }
    assert_eq!(taps.len(), 3, "{taps:?}");
    assert_eq!(taps[0].0, ActionTag::NightmareHide);
    assert_eq!(taps[0].1, sugar_core::InputCommand::Tap([787, 659].into()));
    assert_eq!(taps[1].0, ActionTag::NightmareConfirm);
    assert_eq!(taps[1], taps[2]);
}

#[test]
fn confirmed_frames_report_the_rule_owner_and_candidates_report_engine_wait() {
    use sugar_core::{desire_shop::DesireShopStage, entry::TeamMode, seasons::Season};

    for (page, expected) in [
        (PageId::Confirmation, DecisionDomain::Modal),
        (PageId::Notice, DecisionDomain::Notice),
        (PageId::Formation, DecisionDomain::Entry),
        (PageId::CodexSlot, DecisionDomain::Codex),
        (PageId::DesireReward, DecisionDomain::Reward),
        (PageId::BossChoice, DecisionDomain::Season),
        (PageId::Shop, DecisionDomain::Route),
        (PageId::Story, DecisionDomain::Common),
    ] {
        let mut round = round();
        round.config.season.season = Season::S5;
        round.config.season.farming = true;
        round.config.entry.enabled = matches!(page, PageId::Formation | PageId::Home);
        round.config.codex.enabled = page == PageId::CodexSlot;
        let mut view = RoundObservation::default();
        view.entry.mode = Some(TeamMode::Normal);
        view.entry.team_storage = Some(true);
        view.common.modal.safe_cancel = Some([435, 454].into());
        if page == PageId::DesireReward {
            round.rewards.desire_shop.begin("自恋".into());
            view.desire_shop.stage = Some(DesireShopStage::Receipt);
            view.desire_shop.receipt_name = Some("自恋".into());
            view.desire_shop.close_ready = true;
        }
        let first = round.on_frame(100, FrameSnapshot::known(1, page), &view);
        assert_eq!(first.domain, DecisionDomain::Engine, "{page:?}");
        let confirmed = round.on_frame(1_000, FrameSnapshot::known(2, page), &view);
        assert_eq!(
            confirmed.domain, expected,
            "{page:?}: {:?}",
            confirmed.engine
        );
    }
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

fn stall_card_goals(required: bool, received: usize) -> GoalLedger {
    use sugar_core::{GoalFact, GoalReceipt, GoalTarget};

    let mut goals = GoalLedger::new(GoalConfig {
        actor: GoalActor::Middle,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3: false,
        targets: vec![
            GoalTarget::cards(&[("拦截".into(), 1, required), ("能量护盾".into(), 1, false)])
                .unwrap(),
        ],
        quotas: EventQuotas::default(),
    });
    for name in ["拦截", "能量护盾"].into_iter().take(received) {
        assert!(
            goals
                .receive(GoalReceipt {
                    id: name.into(),
                    actor: Some(GoalActor::Middle),
                    confirmed: true,
                    fact: GoalFact::Card(name.into()),
                })
                .unwrap()
        );
    }
    goals
}

#[test]
fn qualified_stall_pauses_before_local_escape_or_host_fallback_and_resumes() {
    use sugar_core::{PauseReason, WaitReason};

    for (required, received, known, protect) in [
        (true, 1, true, true),
        (true, 1, false, false),
        (true, 0, true, false),
        (false, 1, true, false),
        (false, 2, true, true),
        (false, 2, false, false),
    ] {
        for stalled in [
            FrameSnapshot::unknown(3, None),
            FrameSnapshot::known(3, PageId::Story),
        ] {
            let mut run = round();
            run.enable_round_restart_on_stall();
            let view = RoundObservation::default();
            let story = |seq| FrameSnapshot::known(seq, PageId::Story);
            run.on_frame(0, story(1), &view);
            run.on_frame(250, story(2), &view);
            run.goals = stall_card_goals(required, received);
            run.goals.set_progress_unknown(!known);
            let step = run.on_frame(180_500, stalled, &view).engine;
            if protect {
                assert_eq!(step, EngineStep::HoldForUser(PauseReason::QualifiedStall));
                assert!(!run.restarting_round_on_stall());
                let goals = run.goals.clone();
                run.control(180_600, EngineEvent::Resume);
                run.on_frame(180_750, story(4), &view);
                assert_eq!(
                    run.on_frame(181_000, story(5), &view).engine,
                    EngineStep::Wait(WaitReason::Idle)
                );
                assert_eq!(run.goals, goals);
            } else {
                assert!(
                    matches!(step, EngineStep::Recover(intent) if intent.ticket.is_some() == (stalled.page == PageId::Unknown)),
                    "{step:?}"
                );
            }
        }
    }
}

#[test]
fn qualified_stall_respects_the_session_policy_and_manual_or_planned_exits() {
    use sugar_core::{PauseReason, rules_common::CheckpointEnd};

    let mut view = RoundObservation::default();
    let story = |seq| FrameSnapshot::known(seq, PageId::Story);
    for local_restart in [false, true] {
        let mut run = round();
        if local_restart {
            run.enable_round_restart_on_stall();
            run.protect_qualified_on_stall = false;
        }
        run.restart(0, &run.goals.clone());
        run.on_frame(0, story(1), &view);
        run.on_frame(250, story(2), &view);
        run.goals = stall_card_goals(true, 1);
        let step = run.on_frame(180_500, story(3), &view).engine;
        assert!(
            matches!(step, EngineStep::Recover(intent) if intent.ticket.is_none() == local_restart)
        );
        assert_eq!(run.restarting_round_on_stall(), local_restart);
    }

    let mut run = round();
    run.enable_round_restart_on_stall();
    run.goals = stall_card_goals(true, 1);
    run.on_frame(0, story(1), &view);
    run.on_frame(250, story(2), &view);
    assert_eq!(
        run.control(500, EngineEvent::Pause),
        EngineStep::HoldForUser(PauseReason::User)
    );
    run.control(750, EngineEvent::Resume);
    run.config.common.checkpoint_end = CheckpointEnd::AtTenths(20);
    view.common.checkpoint = CheckpointObservation::Reached(2);
    let checkpoint = |seq| FrameSnapshot::known(seq, PageId::CheckpointNotice);
    run.on_frame(1_000, checkpoint(3), &view);
    let step = run.on_frame(1_250, checkpoint(4), &view).engine;
    assert!(
        matches!(step, EngineStep::Act(ref intent) if intent.action == ActionTag::EscapeMenu),
        "{step:?}"
    );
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

fn restart_pending_on_story() -> Round {
    let mut run = round();
    run.enable_round_restart_on_stall();
    for (seq, now) in [(1, 0), (2, 250), (3, 180_500)] {
        run.on_frame(
            now,
            FrameSnapshot::known(seq, PageId::Story),
            &RoundObservation::default(),
        );
    }
    assert!(run.restarting_round_on_stall());
    run
}

#[test]
fn round_restart_yields_to_a_confirmed_new_page_before_the_first_escape_input() {
    use sugar_core::rules_common::CheckpointEnd;
    for (visible, due, planned) in [
        (true, 181_000, false),
        (false, 181_000, false),
        (true, 192_500, false),
        (true, 181_000, true),
    ] {
        let mut run = restart_pending_on_story();
        if planned {
            run.config.common.checkpoint_end = CheckpointEnd::AtTenths(20);
        }
        let mut view = RoundObservation::default();
        view.common.checkpoint = CheckpointObservation::Reached(2);
        view.common.escape_menu_visible = visible;
        let checkpoint = |seq| FrameSnapshot::known(seq, PageId::CheckpointNotice);
        run.on_frame(due - 250, checkpoint(4), &view);
        assert!(
            run.restarting_round_on_stall(),
            "one frame is not a confirmed change"
        );
        let step = run.on_frame(due, checkpoint(5), &view).engine;
        let expected = if planned {
            ActionTag::EscapeMenu
        } else {
            ActionTag::CheckpointConfirm
        };
        assert!(
            matches!(&step, EngineStep::Act(a) if a.action == expected),
            "{visible} {due} {planned} {step:?}"
        );
        assert!(!run.restarting_round_on_stall());
        assert_eq!(run.common.escape_requested, planned);
    }
}

#[test]
fn round_restart_yields_to_a_confirmed_new_event_board_even_at_the_deadline() {
    use sugar_core::{BoardFingerprint, MotionFingerprint};
    for (next, due, resumed) in [
        (Some(20), 181_250, true),
        (Some(20), 192_500, true),
        (Some(10), 181_250, false),
        (None, 181_250, false),
    ] {
        let mut run = round();
        run.enable_round_restart_on_stall();
        let mut view = RoundObservation::default();
        view.route.event.board = Some(BoardFingerprint(10));
        for (seq, now) in [(1, 0), (2, 250), (3, 180_500)] {
            run.on_frame(now, FrameSnapshot::known(seq, PageId::Event), &view);
        }
        assert!(run.restarting_round_on_stall());
        view.route.event.board = next.map(BoardFingerprint);
        let event = |seq| FrameSnapshot {
            motion: Some(MotionFingerprint(seq)),
            ..FrameSnapshot::known(seq, PageId::Event)
        };
        run.on_frame(due - 250, event(4), &view);
        assert!(run.restarting_round_on_stall());
        view.common.escape_menu_visible = true;
        let step = run.on_frame(due, event(5), &view).engine;
        assert_eq!(
            !run.restarting_round_on_stall(),
            resumed,
            "{next:?} {due} {step:?}"
        );
        if resumed {
            assert!(!matches!(step, EngineStep::Act(ref a) if a.action == ActionTag::EscapeMenu));
            assert!(!matches!(step, EngineStep::Recover(intent) if intent.ticket.is_some()));
        }
    }
}

#[test]
fn round_restart_yields_to_progress_when_the_escape_menu_never_opened() {
    for report in [
        DeliveryReport::Sent,
        DeliveryReport::DeliveryUnknown,
        DeliveryReport::NotSent,
    ] {
        let mut run = restart_pending_on_story();
        let mut view = RoundObservation::default();
        view.common.escape_menu_visible = true;
        let story = |seq| FrameSnapshot::known(seq, PageId::Story);
        run.on_frame(180_750, story(4), &view);
        let EngineStep::Act(menu) = run.on_frame(181_000, story(5), &view).engine else {
            panic!("same stalled page still needs an escape");
        };
        assert_eq!(menu.action, ActionTag::EscapeMenu);
        run.control(181_001, EngineEvent::Delivery(menu.attempt, report));
        view.common.checkpoint = CheckpointObservation::Reached(2);
        let checkpoint = |seq| FrameSnapshot::known(seq, PageId::CheckpointNotice);
        run.on_frame(181_750, checkpoint(6), &view);
        let step = run.on_frame(182_000, checkpoint(7), &view).engine;
        assert!(!run.restarting_round_on_stall(), "{report:?} {step:?}");
        assert!(!run.common.escape_requested);
        assert!(matches!(step, EngineStep::Act(a) if a.action == ActionTag::CheckpointConfirm));
    }
}

#[test]
fn round_restart_only_yields_to_the_new_route_while_running() {
    let mut view = RoundObservation::default();
    view.common.escape_menu_visible = true;
    for paused in [false, true] {
        let mut run = restart_pending_on_story();
        if paused {
            run.control(180_600, EngineEvent::Pause);
        }
        for (seq, now) in [(4, 180_750), (5, 181_000), (6, 192_501)] {
            let step = run
                .on_frame(now, FrameSnapshot::known(seq, PageId::Route), &view)
                .engine;
            if paused {
                assert_eq!(step, EngineStep::HoldForUser(sugar_core::PauseReason::User));
            } else {
                assert!(
                    !matches!(step, EngineStep::Act(ref a) if a.action == ActionTag::EscapeMenu),
                    "{step:?}"
                );
                assert!(!matches!(step, EngineStep::Recover(i) if i.ticket.is_some()));
                assert_eq!(run.restarting_round_on_stall(), seq == 4);
            }
        }
    }
}

#[test]
fn round_restart_keeps_the_deadline_across_loading_and_a_single_new_frame() {
    let mut run = restart_pending_on_story();
    let view = RoundObservation::default();
    for (seq, page) in [
        PageId::Loading,
        PageId::Loading,
        PageId::Route,
        PageId::Story,
        PageId::Story,
    ]
    .into_iter()
    .enumerate()
    {
        let seq = seq as u64 + 4;
        run.on_frame(180_000 + 250 * seq, FrameSnapshot::known(seq, page), &view);
        assert!(run.restarting_round_on_stall());
    }
    let step = run
        .on_frame(192_500, FrameSnapshot::unknown(9, None), &view)
        .engine;
    assert!(matches!(step, EngineStep::Recover(intent) if intent.ticket.is_some()));
}

#[test]
fn round_restart_does_not_mistake_a_navigation_loop_for_progress() {
    for after in [PageId::Story, PageId::CheckpointNotice, PageId::Route] {
        check_loop_exit(after);
    }
}

fn check_loop_exit(after: PageId) {
    let mut run = round();
    run.enable_round_restart_on_stall();
    let mut view = RoundObservation::default();
    view.common.story_continue = true;
    view.common.checkpoint = CheckpointObservation::Reached(2);
    let mut sequence = 0;
    for visit in 0..6 {
        let page = if visit % 2 == 0 {
            PageId::Story
        } else {
            PageId::CheckpointNotice
        };

        loop {
            sequence += 1;
            assert!(sequence < 60, "visit {visit}");
            let now = sequence * 300;
            let mut frame = FrameSnapshot::known(sequence, page);
            frame.flags.loop_fingerprint = Some(u64::from(page.raw()));
            match run.on_frame(now, frame, &view).engine {
                EngineStep::Wait(_) => continue,
                EngineStep::Act(action) if visit < 5 => {
                    run.control(
                        now + 1,
                        EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                    );
                }
                EngineStep::Recover(_) if visit == 5 => {
                    assert!(run.engine.take_repeated_page_loop().is_some());
                    assert!(run.restarting_round_on_stall());
                }
                other => panic!("visit {visit} {other:?}"),
            }
            break;
        }
    }

    view.common.escape_menu_visible = true;
    let mut next = |page| {
        sequence += 1;
        let mut frame = FrameSnapshot::known(sequence, page);
        frame.flags.loop_fingerprint = Some(u64::from(page.raw()));
        run.on_frame(sequence * 300, frame, &view).engine
    };
    // One spurious different frame cannot cancel the loop.
    assert!(matches!(next(PageId::Route), EngineStep::Wait(_)));
    if after != PageId::Route {
        assert!(matches!(next(after), EngineStep::Wait(_)));
    }
    let step = next(after);
    assert_eq!(
        run.restarting_round_on_stall(),
        after != PageId::Route,
        "{after:?} {step:?}"
    );
    assert_eq!(
        matches!(step,EngineStep::Act(a) if a.action == ActionTag::EscapeMenu),
        after != PageId::Route
    );
}

#[test]
fn city_and_treatment_screens_do_not_start_a_run_or_trigger_withdrawal() {
    use PageId::*;
    for page in [
        Waypoint44,
        Waypoint45,
        Waypoint46,
        Waypoint47,
        Waypoint48,
        Waypoint49,
        Waypoint50,
        ClinicReport,
        Clinic,
        Route,
        Safety,
    ] {
        let mut r = round();
        r.enable_round_restart_on_stall();
        let outside = !matches!(page, Route | Safety);
        for (i, now) in [100, 300, 800, 181_000, 185_000, 190_000]
            .into_iter()
            .enumerate()
        {
            let step = r
                .on_frame(
                    now,
                    FrameSnapshot::known(i as u64 + 1, page),
                    &RoundObservation::default(),
                )
                .engine;
            if i == 1 {
                assert_eq!(r.joined_in_progress(), !outside, "{page:?}");
            }
            if outside {
                assert!(!r.restarting_round_on_stall(), "{page:?} {step:?}");
            }
            if let EngineStep::Act(intent) = step {
                r.control(
                    now + 1,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
            }
        }
    }
}

#[test]
fn round_restart_watchdog_uses_the_host_when_already_outside() {
    use sugar_core::Recovery;
    for page in [
        PageId::Formation,
        PageId::CodexSlot,
        PageId::CodexSynthesis,
        PageId::SeasonList,
        PageId::StorageList,
        PageId::CodexReward,
        PageId::Home,
    ] {
        let mut round = round();
        round.enable_round_restart_on_stall();
        let blank = RoundObservation::default();
        for (time, seq, page) in [
            (100, 1, PageId::Battle),
            (300, 2, PageId::Battle),
            (600, 3, page),
            (900, 4, page),
        ] {
            let step = round
                .on_frame(time, FrameSnapshot::known(seq, page), &blank)
                .engine;
            if let EngineStep::Act(action) = step {
                round.control(
                    time + 1,
                    EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                );
            }
        }
        let mut recovered = false;
        for (time, seq) in [(181_000, 5), (185_000, 6), (190_000, 7)] {
            let step = round
                .on_frame(time, FrameSnapshot::known(seq, page), &blank)
                .engine;
            if let EngineStep::Recover(intent) = step
                && intent.ticket.is_some()
            {
                assert_eq!(intent.reason, Recovery::Watchdog, "{page:?}");
                recovered = true;
                break;
            }
        }
        assert!(recovered, "host recovery missing on {page:?}");
        assert!(!round.restarting_round_on_stall(), "{page:?}");
    }
}

#[test]
fn leaving_a_run_prevents_recovery_touches_on_a_following_unknown_screen() {
    use sugar_core::{Engine, MotionFingerprint, RuleDecision};

    for page in [
        PageId::Formation,
        PageId::StorageList,
        PageId::CodexSynthesis,
        PageId::SeasonList,
        PageId::Home,
    ] {
        let mut engine = Engine::new(EngineConfig::default(), 0);
        for (seq, time, known) in [
            (1, 100, PageId::Battle),
            (2, 400, PageId::Battle),
            (3, 700, page),
            (4, 1_000, page),
        ] {
            engine.on_frame(time, FrameSnapshot::known(seq, known), |_| {
                RuleDecision::Idle
            });
        }
        for (seq, time) in [
            (5, 2_000),
            (6, 12_500),
            (7, 17_500),
            (8, 27_500),
            (9, 37_500),
        ] {
            let step = engine.on_frame(
                time,
                FrameSnapshot::unknown(seq, Some(MotionFingerprint(1))),
                |_| RuleDecision::Idle,
            );
            assert!(!matches!(step, EngineStep::Act(_)), "{page:?}: {step:?}");
        }
    }
}

#[test]
fn a_frozen_or_black_screen_escalates_after_one_escape_window_and_retries_the_host() {
    use sugar_core::{MotionFingerprint, Recovery, WaitReason};
    for becomes_black in [false, true] {
        let mut round = round();
        round.enable_round_restart_on_stall();
        let mut view = RoundObservation::default();
        view.common.escape_menu_visible = true;
        let story = |seq| FrameSnapshot::known(seq, PageId::Story);
        round.on_frame(0, story(1), &view);
        round.on_frame(250, story(2), &view);
        let initial = round.on_frame(180_500, story(3), &view).engine;
        assert!(
            matches!(initial, EngineStep::Recover(intent) if intent.reason == Recovery::ClearRecognition && intent.ticket.is_none())
        );
        assert!(round.restarting_round_on_stall());
        round.on_frame(180_750, story(4), &view);
        let EngineStep::Act(action) = round.on_frame(181_000, story(5), &view).engine else {
            panic!("escape attempt not sent")
        };
        assert_eq!(action.action, ActionTag::EscapeMenu);
        round.control(
            181_001,
            EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
        );

        let stalled = |seq| {
            if becomes_black {
                FrameSnapshot::unknown(seq, Some(MotionFingerprint(1)))
            } else {
                story(seq)
            }
        };
        let EngineStep::Recover(intent) = round.on_frame(192_501, stalled(6), &view).engine else {
            panic!("expired escape window must escalate")
        };
        assert_eq!(intent.reason, Recovery::Watchdog);
        assert!(!round.restarting_round_on_stall());
        assert_eq!(
            round.control(
                192_502,
                EngineEvent::RecoveryFinished(intent.ticket.unwrap(), false)
            ),
            EngineStep::Wait(WaitReason::BackoffUntil(207_502))
        );
        let EngineStep::Recover(retry) = round.on_frame(207_502, stalled(7), &view).engine else {
            panic!("retry host recovery after backoff")
        };
        assert!(retry.ticket.is_some());
        assert!(!round.restarting_round_on_stall());
    }
}

fn startup_step(run: &mut Round, ms: u64, mut frame: FrameSnapshot) -> EngineStep {
    frame.sequence = ms;
    let step = run.on_frame(ms, frame, &RoundObservation::default()).engine;
    if let EngineStep::Act(a) = &step {
        run.control(
            ms + 10,
            EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
        );
    }
    step
}

fn restarted_game() -> Round {
    let mut run = round();
    run.config.entry.enabled = true;
    let EngineStep::Recover(restart) =
        startup_step(&mut run, 180_001, FrameSnapshot::unknown(0, None))
    else {
        panic!("expected host restart");
    };
    run.control(
        180_003,
        EngineEvent::RecoveryFinished(restart.ticket.unwrap(), true),
    );
    run
}

#[test]
fn restarted_game_clears_only_known_interrupts_before_login_and_home() {
    use sugar_core::{
        ActionTag::{CloseAnnouncement, Reconnect},
        EngineStep::{Act, Wait},
        InputCommand,
        PageId::*,
        WaitReason::*,
    };
    for (page, subtype, retry, tag, point) in [
        (Announcement, None, false, CloseAnnouncement, [1208, 33]),
        (Announcement, Some(1), false, CloseAnnouncement, [1166, 86]),
        (NetworkDialog, Some(3), false, Reconnect, [822, 552]),
        (NetworkDialog, Some(3), true, Reconnect, [640, 670]),
        (NetworkDialog, Some(4), true, Reconnect, [640, 670]),
    ] {
        let mut run = restarted_game();
        let mut observe = |at, f| startup_step(&mut run, at, f);
        let screen = |id| FrameSnapshot::known(0, id);
        let mut prompt = screen(page);
        prompt.subtype = subtype;
        prompt.flags.network_retry = retry;
        prompt.flags.overlay_incomplete = true;
        assert_eq!(observe(180_050, prompt), Wait(Recovering));
        prompt.flags.overlay_incomplete = false;
        assert_eq!(observe(180_100, prompt), Wait(Confirming));
        let Act(input) = observe(180_325, prompt) else {
            panic!("blocked {page:?} {subtype:?}")
        };
        assert_eq!(
            (input.action, input.input),
            (tag, InputCommand::Tap(point.into()))
        );
        assert!(matches!(observe(180_650, prompt), Wait(_)));
        // A delivered dismissal is not evidence that the game is ready.
        let mut at = 181_000;
        for next in [Loading, Confirmation, NetworkDialog, Notice] {
            for _ in 0..2 {
                assert_eq!(observe(at, screen(next)), Wait(Recovering));
                at += 250;
            }
        }
        for (next, expected) in [(Login, ActionTag::LoginEnter), (Home, ActionTag::HomeOpen)] {
            assert_eq!(observe(at, screen(next)), Wait(Confirming));
            assert!(matches!(observe(at + 250, screen(next)), Act(a) if a.action == expected));
            at += 1000;
        }
    }
}

#[test]
fn restarted_game_preserves_the_startup_deadline_on_repeated_prompts() {
    use sugar_core::{EngineStep::*, WaitReason};
    for (page, tag) in [
        (PageId::Announcement, ActionTag::CloseAnnouncement),
        (PageId::NetworkDialog, ActionTag::Reconnect),
    ] {
        let mut run = restarted_game();
        let mut prompt = FrameSnapshot::known(0, page);
        prompt.subtype = (page == PageId::NetworkDialog).then_some(3);
        let mut tick = |at| startup_step(&mut run, at, prompt);
        assert!(matches!(tick(180_100), Wait(_)));
        assert!(matches!(tick(180_325), Act(a) if a.action == tag));
        assert!(matches!(tick(183_324), Wait(_)));
        assert!(matches!(tick(183_500), Act(a) if a.action == tag));
        let backoff = Wait(WaitReason::BackoffUntil(375_003));
        assert_eq!(tick(360_003), backoff);
        assert_eq!(tick(374_999), backoff);
        assert!(matches!(tick(375_003), Recover(r) if r.ticket.is_some()));
    }
}

#[test]
fn restarted_game_respects_reconnect_off_crystals_and_user_pause() {
    use sugar_core::{CrystalSpend, EngineStep::*, PauseReason};
    for (enabled, expected) in [
        (false, ActionTag::RecoveryBack),
        (true, ActionTag::CrystalCancel),
    ] {
        let mut run = restarted_game();
        run.config.common.reconnect = enabled;
        let mut dialog = FrameSnapshot::known(0, PageId::NetworkDialog);
        dialog.subtype = Some(3);
        if enabled {
            dialog.flags.crystal_spend = Some(CrystalSpend::Cancel([448, 570].into()));
        }
        assert!(matches!(startup_step(&mut run, 180_100, dialog), Wait(_)));
        assert!(matches!(startup_step(&mut run, 180_325, dialog), Act(a) if a.action == expected));
        run.control(180_400, EngineEvent::Pause);
        let home = FrameSnapshot::known(0, PageId::Home);
        for at in [181_000, 181_250, 360_100] {
            assert_eq!(
                startup_step(&mut run, at, home),
                HoldForUser(PauseReason::User)
            );
        }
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
fn consecutive_route_nodes_can_use_the_same_button_without_waiting_for_the_old_tap() {
    use sugar_core::{
        BoardFingerprint,
        route_map::{MapEvidence, MapTile, NodePosition, RouteNode},
    };
    let mut run = round();
    run.config.routes.map.farming = true;
    run.config.routes.map.full_flow = true;
    let mut picks = Vec::new();
    for seq in 1..=14 {
        let now = seq * 200;
        let page = if (7..=8).contains(&seq) {
            PageId::Battle
        } else {
            PageId::Route
        };
        let mut obs = RoundObservation::default();
        if page == PageId::Route {
            let column = if seq < 7 { 2 } else { 3 };
            let origin = NodePosition::new(3, column).unwrap();
            let mut map = MapEvidence::default();
            map.fingerprint = Some(BoardFingerprint(seq));
            map.upper = Some(true);
            map.set_origin(origin, Some(true));
            for row in 1..=5 {
                let next = NodePosition::new(row, column + 1).unwrap();
                map.graph.set_link(origin, next, Some(row == 3));
                if row == 3 {
                    map.graph.set_tile(
                        next,
                        Some(MapTile {
                            kind: RouteNode::Battle,
                            reward: Default::default(),
                        }),
                    );
                }
            }
            obs.route.map = Some(map);
        }
        if let EngineStep::Act(a) = run
            .on_frame(now, FrameSnapshot::known(seq, page), &obs)
            .engine
        {
            if page == PageId::Route {
                assert_eq!(a.action, ActionTag::RouteSelect);
                picks.push((seq, a.visit, a.input));
            }
            run.control(
                now + 1,
                EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
            );
        }
    }
    assert_eq!(picks.len(), 2, "{picks:?}");
    assert!(picks[0].0 <= 6 && picks[1].0 >= 9);
    assert_ne!(picks[0].1, picks[1].1);
    assert_eq!(picks[0].2, picks[1].2);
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

fn request_owned_clinic(round: &mut Round) {
    round.entry.begin_new_run(0);
    let mut view = RoundObservation::default();
    view.common.clinic.patient_present = Some(true);
    view.common.clinic.patient_focused = Some(true);
    for (i, (page, expected)) in [
        (PageId::CollapseNotice, ActionTag::CollapseTreat),
        (PageId::Waypoint50, ActionTag::ClinicOpen),
    ]
    .into_iter()
    .enumerate()
    {
        let seq = (i as u64) * 2 + 1;
        let at = seq * 10;
        round.on_frame(at, FrameSnapshot::known(seq, page), &view);
        let EngineStep::Act(action) = round
            .on_frame(at + 10, FrameSnapshot::known(seq + 1, page), &view)
            .engine
        else {
            panic!("missing {expected:?}")
        };
        assert_eq!(action.action, expected);
        round.control(
            at + 11,
            EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
        );
    }
}

#[test]
fn unowned_clinic_leaves_the_room_and_respects_the_setting_at_the_fee() {
    use sugar_core::rules_common::ClinicMode;
    for (page, mode, expected) in [
        (
            PageId::Waypoint50,
            ClinicMode::Gold,
            ActionTag::WaypointReturn,
        ),
        (PageId::Clinic, ClinicMode::Gold, ActionTag::ClinicConfirm),
        (
            PageId::Clinic,
            ClinicMode::Disabled,
            ActionTag::ClinicCancel,
        ),
        (
            PageId::Clinic,
            ClinicMode::Consultation,
            ActionTag::ClinicCancel,
        ),
    ] {
        let mut run = round();
        run.config.common.clinic = mode;
        let mut view = RoundObservation::default();
        view.common.clinic.patient_present = Some(true);
        view.common.clinic.patient_focused = Some(false);
        run.on_frame(100, FrameSnapshot::known(1, page), &view);
        let EngineStep::Act(action) = run
            .on_frame(250, FrameSnapshot::known(2, page), &view)
            .engine
        else {
            panic!("missing {expected:?}")
        };
        assert_eq!(action.action, expected);
        assert_eq!(
            action.transaction.is_some(),
            expected == ActionTag::ClinicConfirm
        );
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
        if origin == PageId::Clinic {
            request_owned_clinic(&mut round);
        }
        round.on_frame(100, FrameSnapshot::known(5, origin), &view);
        let EngineStep::Act(intent) = round
            .on_frame(200, FrameSnapshot::known(6, origin), &view)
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
        let next = FrameSnapshot::known(7, destination);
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
fn result_rechecks_the_visible_stage_and_bounds_same_button_retries() {
    use sugar_core::rules_common::ResultButton::{Confirm, Next, Obscured};
    for report in [
        DeliveryReport::Sent,
        DeliveryReport::DeliveryUnknown,
        DeliveryReport::TimedOut,
    ] {
        let mut run = round();
        let mut clicks = Vec::new();
        let mut exited = false;
        for seq in 1..=150 {
            let now = seq * 100;
            let button = match now {
                0..=700 | 1500..=2400 | 4900..=5300 => Obscured,
                800..=1400 => Next,
                _ => Confirm,
            };
            let mut obs = RoundObservation::default();
            obs.common.result_button = Some(button);
            let frame = FrameSnapshot::known(seq, PageId::ExplorationResult);
            if let EngineStep::Act(a) = run.on_frame(now, frame, &obs).engine {
                assert_ne!(button, Obscured);
                if a.action == ActionTag::RecoveryBack {
                    exited = true;
                    break;
                }
                assert_eq!(a.action, ActionTag::ExplorationResultContinue);
                clicks.push((button, now));
                run.control(now + 1, EngineEvent::Delivery(a.attempt, report));
            }
        }
        assert_eq!(
            clicks.iter().map(|p| p.0).collect::<Vec<_>>(),
            [Next, Confirm, Confirm, Confirm]
        );
        assert!(clicks[1].1 - clicks[0].1 < 3000);
        assert!(clicks[1..].windows(2).all(|w| w[1].1 - w[0].1 >= 3000));
        assert!(exited);
    }
}

#[test]
fn notice_after_fade_waits_once_and_same_screen_retries_are_bounded() {
    for jitter in [false, true] {
        let mut run = round();
        let obs = RoundObservation::default();
        let mut clicks = Vec::new();
        for seq in 1..=101 {
            let now = (seq - 1) * 100;
            let mut frame = FrameSnapshot::known(seq, PageId::Notice);
            frame.subtype = Some(0);
            if (400..1300).contains(&now) || (jitter && now >= 1300 && seq % 3 == 0) {
                frame = FrameSnapshot::unknown(seq, None);
            }
            if let EngineStep::Act(a) = run.on_frame(now, frame, &obs).engine {
                if a.action == ActionTag::RecoveryBack {
                    assert_eq!(clicks.len(), 3);
                    break;
                }
                assert_eq!(a.action, ActionTag::CloseNotice);
                clicks.push(now);
                run.control(
                    now + 1,
                    EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                );
            }
        }
        assert!((1600..=2100).contains(&clicks[0]), "{clicks:?}");
        assert!((2..=3).contains(&clicks.len()), "{clicks:?}");
        assert!((1200..=2000).contains(&(clicks[1] - clicks[0])));
    }
}

#[test]
fn stuck_notice_rechecks_before_one_exit_then_recovers() {
    for report in [
        DeliveryReport::Sent,
        DeliveryReport::TimedOut,
        DeliveryReport::DeliveryUnknown,
    ] {
        for disappears in [true, false] {
            let mut run = round();
            let mut taps = 0;
            let mut exits = 0;
            let mut recovered = false;
            for seq in 1..=160 {
                let now = seq * 100;
                let page = if disappears && now >= 4400 {
                    PageId::Loading
                } else {
                    PageId::Notice
                };
                let step = run.on_frame(
                    now,
                    FrameSnapshot::known(seq, page),
                    &RoundObservation::default(),
                );
                match step.engine {
                    EngineStep::Act(a) => {
                        assert_eq!(page, PageId::Notice);
                        match a.action {
                            ActionTag::CloseNotice => taps += 1,
                            ActionTag::RecoveryBack => {
                                assert_eq!(taps, 3);
                                assert!(now >= 5400);
                                exits += 1;
                            }
                            _ => panic!("{a:?}"),
                        }
                        run.control(now + 1, EngineEvent::Delivery(a.attempt, report));
                    }
                    EngineStep::Recover(r) if r.ticket.is_some() => {
                        recovered = true;
                        break;
                    }
                    _ => {}
                }
            }
            assert_eq!(
                (taps, exits, recovered),
                (3, usize::from(!disappears), !disappears),
                "{report:?}, leaves={disappears}"
            );
        }
    }
}

#[test]
fn notice_normal_close_can_be_followed_by_a_different_prompt() {
    let mut run = round();
    let obs = RoundObservation::default();
    let mut clicks = Vec::new();
    for seq in 1..=41 {
        let now = (seq - 1) * 100;
        let mut frame = FrameSnapshot::known(seq, PageId::Notice);
        frame.subtype = Some(u16::from(now >= 900));
        if now >= 1800 {
            frame = FrameSnapshot::known(seq, PageId::Loading);
        }
        if let EngineStep::Act(a) = run.on_frame(now, frame, &obs).engine {
            assert_eq!(a.action, ActionTag::CloseNotice);
            clicks.push(now);
            run.control(
                now + 1,
                EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
            );
        }
    }
    assert_eq!(clicks, [800, 1700]);
}

#[test]
#[ignore = "requires the archived D3/D4 performance timeline"]
fn real_notice_timing_after_flash() {
    let rows = std::fs::read_to_string(std::env::var_os("SUGAR_NOTICE_TIMELINE").unwrap()).unwrap();
    let rows: Vec<serde_json::Value> = rows
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let mut early = 0;
    for first in [
        1084, 1724, 2590, 3023, 3099, 3425, 3992, 4151, 6717, 7222, 8240,
    ] {
        let index = rows.iter().position(|r| r["sequence"] == first).unwrap();
        let mut start = index;
        while rows[start - 1]["pageId"] == 5 {
            start -= 1;
        }
        while rows[start - 1]["pageId"] == 8 {
            start -= 1;
        }
        let mut run = round();
        let mut delay = None;
        let ms = |r: &serde_json::Value| r["decisionStartUs"].as_u64().unwrap() / 1000;
        for r in &rows[start..=index + 10] {
            let seq = r["sequence"].as_u64().unwrap();
            let mut frame = FrameSnapshot::known(seq, PageId::Notice);
            frame.subtype = Some(0);
            if r["pageId"] == 5 {
                frame = FrameSnapshot::unknown(seq, None);
            }
            let out = run.on_frame(
                ms(r) - ms(&rows[start]),
                frame,
                &RoundObservation::default(),
            );
            if let EngineStep::Act(a) = out.engine {
                assert_eq!(a.action, ActionTag::CloseNotice);
                delay = Some(ms(r).saturating_sub(ms(&rows[index])));
                break;
            }
        }
        let delay = delay.unwrap();
        eprintln!("return={first} close_after={delay}ms");
        early += usize::from(delay < 300);
        assert!(delay <= 700);
    }
    assert_eq!(early, 0);
}

#[test]
fn ordinary_and_flash_notices_wait_for_the_opening_animation_before_closing() {
    use sugar_core::{
        InputCommand, LogicalPoint,
        notice::{NoticeKind, NoticePrompt},
    };

    for (kind, subtype, settled_at) in [
        (NoticeKind::Prompt(NoticePrompt::Other), Some(0), 1_350),
        (NoticeKind::Prompt(NoticePrompt::Other), Some(1), 1_350),
        (
            NoticeKind::Prompt(NoticePrompt::CardFlashResult),
            None,
            1_000,
        ),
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
        for (at, sequence) in [(650, 4), (800, 5), (settled_at - 1, 6)] {
            let outcome = run.on_frame(at, notice(sequence), &view);
            assert_eq!(outcome.notice_reason, Some("等待通知稳定 · 关闭键尚在过渡"));
            let step = outcome.engine;
            assert!(
                matches!(step, EngineStep::Wait(_)),
                "{kind:?} at {at}: {step:?}"
            );
        }
        let outcome = run.on_frame(settled_at, notice(7), &view);
        assert_eq!(outcome.notice_reason, Some("关闭通知 · 普通提示"));
        let step = outcome.engine;
        assert!(
            matches!(step, EngineStep::Act(intent) if intent.action == ActionTag::CloseNotice
                && intent.input == InputCommand::Tap(LogicalPoint::new(695, 674))),
            "{kind:?}",
        );
    }
}

#[test]
fn opening_taps_wait_for_the_confirmed_page_before_the_first_send() {
    use sugar_core::{InputCommand, LogicalPoint, entry::TeamMode};

    for (page, action, point) in [
        (PageId::Formation, ActionTag::TeamEnter, [1160, 659]),
        (PageId::CardOffer, ActionTag::SkipReward, [915, 669]),
    ] {
        let mut run = round();
        run.config.entry.enabled = true;
        let mut view = RoundObservation::default();
        view.entry.mode = Some(TeamMode::Normal);
        let frame = |sequence| FrameSnapshot::known(sequence, page);
        for (at, seq) in [(100, 1), (250, 2), (400, 3), (899, 4)] {
            assert!(
                matches!(
                    run.on_frame(at, frame(seq), &view).engine,
                    EngineStep::Wait(_)
                ),
                "{page:?} at {at}"
            );
        }
        let EngineStep::Act(first) = run.on_frame(900, frame(5), &view).engine else {
            panic!("first {action:?} after the page settles")
        };
        assert_eq!(first.action, action);
        assert_eq!(first.input, InputCommand::Tap(LogicalPoint(point)));
        run.control(
            901,
            EngineEvent::Delivery(first.attempt, DeliveryReport::Sent),
        );
        for (at, seq) in [(1_300, 6), (1_600, 7), (4_200, 8)] {
            let step = run
                .on_frame(
                    at,
                    FrameSnapshot::known(seq, PageId::Route),
                    &RoundObservation::default(),
                )
                .engine;
            assert!(
                !matches!(step, EngineStep::Act(intent) if intent.action == action),
                "successful opening tap was retried"
            );
        }
    }
}

#[test]
fn ordinary_story_changes_ink_every_frame_without_blocking_or_resetting_retries() {
    use sugar_core::{BoardFingerprint, InputCommand, LogicalPoint};

    let mut run = round();
    let mut view = RoundObservation::default();
    let mut clicks = Vec::new();
    // Same continue arrow, unstable subtitles and short gaps like the incident.
    for seq in 1..=90 {
        let now = 150 * seq;
        let frame = if seq % 7 == 0 {
            FrameSnapshot::unknown(seq, None)
        } else {
            FrameSnapshot::known(seq, PageId::Story)
        };
        view.common.story_continue = frame.page == PageId::Story;
        view.common.story_board = view.common.story_continue.then_some(BoardFingerprint(seq));
        match run.on_frame(now, frame, &view).engine {
            EngineStep::Act(act) => {
                assert_eq!(frame.page, PageId::Story);
                clicks.push((now, act.visit, act.action));
                run.control(
                    now + 55,
                    EngineEvent::Delivery(act.attempt, DeliveryReport::Sent),
                );
            }
            EngineStep::Wait(_) => {}
            step => panic!("unexpected {step:?}"),
        }
    }
    assert_eq!(clicks.len(), 3, "{clicks:?}");
    assert_eq!(clicks[0].0, 300);
    assert_eq!(clicks[0].2, ActionTag::StoryContinue);
    assert_eq!(clicks[1].2, ActionTag::StoryContinue);
    assert_eq!(clicks[2].2, ActionTag::StorySafeTap);
    assert!(clicks.iter().all(|c| c.1 == clicks[0].1));

    // A new stable line must still receive its own click budget.
    view.common.story_board = Some(BoardFingerprint(1000));
    let mut next = None;
    for seq in 91..=93 {
        if let EngineStep::Act(intent) = run
            .on_frame(seq * 150, FrameSnapshot::known(seq, PageId::Story), &view)
            .engine
        {
            next = Some(intent);
            break;
        }
    }
    let next = next.expect("stable new line");
    assert_ne!(next.visit, clicks[0].1);
    assert_eq!(next.input, InputCommand::Tap(LogicalPoint::new(1196, 623)));
}

#[test]
#[ignore = "requires SUGAR_STORY_TIMELINE from the 2026-12-12 incident"]
fn story_replays_recorded_interleaving_with_unstable_subtitles() {
    use sugar_core::BoardFingerprint;

    let log = std::fs::read_to_string(std::env::var_os("SUGAR_STORY_TIMELINE").unwrap()).unwrap();
    let mut run = round();
    let mut view = RoundObservation::default();
    let mut first = None;
    let mut sent = Vec::new();
    let mut frames = 0;
    for line in log.lines() {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let seq = row["sequence"].as_u64().unwrap_or_default();
        if row["kind"] != "frame" || !(71611..=72827).contains(&seq) {
            continue;
        }
        let at = row["decisionStartUs"].as_u64().unwrap() / 1000;
        let now = at - *first.get_or_insert(at);
        // The trace has page IDs and timestamps but no text hashes. Inject
        // different hashes after the recorded first tap to model moving text.
        let frame = if row["pageId"] == 4 {
            view.common.story_continue = true;
            view.common.story_board = Some(BoardFingerprint(seq.max(71612)));
            FrameSnapshot::known(seq, PageId::Story)
        } else {
            assert_eq!(row["pageId"], 5);
            FrameSnapshot::unknown(seq, None)
        };
        frames += 1;
        match run.on_frame(now, frame, &view).engine {
            EngineStep::Act(act) => {
                assert_eq!(frame.page, PageId::Story);
                sent.push((seq, now, act.action));
                run.control(
                    now + 55,
                    EngineEvent::Delivery(act.attempt, DeliveryReport::Sent),
                );
            }
            EngineStep::Wait(_) => {}
            step => panic!("seq={seq} got {step:?}"),
        }
    }
    println!("frames={frames} taps={sent:?}");
    assert_eq!(frames, 1217);
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0].0, 71612);
    assert_eq!(sent[1].2, ActionTag::StoryContinue);
    assert!(sent[1].1 - sent[0].1 < 4000);
    assert_eq!(sent[2].2, ActionTag::StorySafeTap);
}

#[test]
fn story_branch_and_incomplete_overlay_do_not_use_the_continue_arrow() {
    use sugar_core::{BoardFingerprint, InputCommand, LogicalPoint, rules_common::StorySide};
    let mut view = RoundObservation::default();
    view.common.story_continue = true;
    view.common.story_side = Some(StorySide::Left);
    let mut run = round();
    for seq in 1..=6 {
        let mut frame = FrameSnapshot::known(seq, PageId::Story);
        frame.flags.overlay_incomplete = seq <= 4;
        frame.subtype = Some(if seq <= 4 { 0 } else { 1 });
        view.common.story_board = Some(BoardFingerprint(seq.min(5)));
        let step = run.on_frame(seq * 200, frame, &view).engine;
        if seq < 6 {
            assert!(matches!(step, EngineStep::Wait(_)));
        } else {
            let EngineStep::Act(intent) = step else {
                panic!("{step:?}")
            };
            assert_eq!(intent.input, InputCommand::Tap(LogicalPoint::new(293, 327)));
        }
    }
}

#[test]
fn unverified_story_input_does_not_authorize_the_alternate_tap() {
    for report in [DeliveryReport::DeliveryUnknown, DeliveryReport::TimedOut] {
        let mut run = round();
        let mut view = RoundObservation::default();
        let mut sent = vec![];
        for seq in 1..=34 {
            // A fresh line of text must still be allowed to advance.
            view.common.story_continue = true;
            view.common.story_board =
                Some(sugar_core::BoardFingerprint(if seq < 33 { 1 } else { 2 }));
            let time = seq * 250;
            let frame = FrameSnapshot::known(seq, PageId::Story);
            if let EngineStep::Act(action) = run.on_frame(time, frame, &view).engine {
                sent.push((seq, action.action));
                run.control(time + 1, EngineEvent::Delivery(action.attempt, report));
            }
        }
        assert_eq!(
            sent,
            [
                (2, ActionTag::StoryContinue),
                (34, ActionTag::StoryContinue)
            ]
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
fn flash_next_pin_needs_visible_cards_and_a_consistent_recommendation() {
    let mut run = round();
    let mut obs = RoundObservation::default();
    obs.cards.recommendations = [Some(false); 6];
    for seq in 1..=6 {
        obs.cards.flash_visible = if seq <= 3 { [None; 3] } else { [Some(true); 3] };
        obs.cards.recommendations[2] = Some(seq < 5);
        obs.cards.recommendations[4] = Some(seq >= 5);
        let step = run.on_frame(
            seq * 250,
            FrameSnapshot::known(seq, PageId::FlashEffectNext),
            &obs,
        );
        if seq < 6 {
            assert!(
                matches!(step.engine, EngineStep::Wait(_)),
                "{seq} {:?}",
                step.engine
            );
        } else {
            let EngineStep::Act(a) = step.engine else {
                panic!("stable recommendation missed")
            };
            assert_eq!(a.input, sugar_core::InputCommand::Tap([645, 319].into()));
        }
    }
}

#[test]
fn flash_next_retries_original_row_unless_a_new_pin_or_new_board_is_verified() {
    use sugar_core::{BoardFingerprint, InputCommand, reward_cards::FlashBadge::Ordinary};
    for (new_pin, new_board, unavailable, expected) in [
        (false, false, false, [969, 319]),
        (true, false, false, [321, 299]),
        (false, true, false, [645, 299]),
        (false, false, true, [645, 299]),
    ] {
        let mut run = round();
        let mut obs = RoundObservation::default();
        obs.cards.flash_visible = [Some(true); 3];
        obs.cards.flash_badges = [Some(Ordinary); 3];
        obs.cards.recommendations = [Some(false); 6];
        let mut taps = vec![];
        for seq in 1..=45 {
            let now = seq * 100;
            obs.cards.recommendations[5] = Some(taps.is_empty());
            obs.cards.recommendations[0] = Some(!taps.is_empty() && new_pin);
            obs.cards.flash_visible[2] = Some(taps.is_empty() || !unavailable);
            let board = if new_board && !taps.is_empty() { 2 } else { 1 };
            let frame = FrameSnapshot::known(seq, PageId::FlashEffectNext)
                .with_board(BoardFingerprint(board));
            if let EngineStep::Act(a) = run.on_frame(now, frame, &obs).engine {
                assert_eq!(a.action, ActionTag::FlashEffectChoose);
                taps.push(a.input);
                run.control(
                    now + 1,
                    EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                );
                if taps.len() == 2 {
                    break;
                }
            }
        }
        assert_eq!(
            taps,
            [
                InputCommand::Tap([969, 319].into()),
                InputCommand::Tap(expected.into())
            ],
            "new pin {new_pin}, new board {new_board}, unavailable {unavailable}"
        );
    }
}

#[test]
fn flash_next_loaded_cards_are_not_blocked_by_unstable_badges_or_partial_pins() {
    use sugar_core::reward_cards::FlashBadge::{Divine, Ordinary};
    let mut run = round();
    let mut obs = RoundObservation::default();
    obs.cards.flash_visible = [Some(true); 3];
    for seq in 1..=33 {
        obs.cards.flash_badges = [
            Some(Ordinary),
            (seq % 2 == 0).then_some(Ordinary),
            Some(Divine),
        ];
        if let EngineStep::Act(a) = run
            .on_frame(
                seq * 100,
                FrameSnapshot::known(seq, PageId::FlashEffectNext),
                &obs,
            )
            .engine
        {
            assert_eq!(a.action, ActionTag::FlashEffectChoose);
            return;
        }
    }
    panic!("badge changes kept resetting the three visible cards");
}

#[test]
fn flash_ordinary_after_whiteout_does_not_act_during_the_opening_sweep() {
    let mut run = round();
    let mut obs = RoundObservation::default();
    for seq in 1..=16 {
        if seq >= 5 {
            obs.cards.flash_visible = [Some(true); 3];
            obs.cards.recommendations[2] = Some(true);
        }
        if let EngineStep::Act(a) = run
            .on_frame(
                seq * 105,
                FrameSnapshot::known(seq, PageId::FlashEffect),
                &obs,
            )
            .engine
        {
            assert!(seq >= 11, "premature choice on frame {seq}");
            assert_eq!(a.input, sugar_core::InputCommand::Tap([969, 333].into()));
            return;
        }
    }
    panic!("a reliable recommendation should beat the fallback");
}

#[test]
fn flash_retry_prefers_the_same_card_until_a_new_preset_or_page_is_seen() {
    use sugar_core::{InputCommand, reward_cards::FlashBadge};
    for (next, changed, expected) in [
        (false, false, vec![969, 969]),
        (false, true, vec![969, 323]),
        (true, false, vec![969]),
    ] {
        let mut run = round();
        let mut obs = RoundObservation::default();
        obs.cards.flash_visible = [Some(true); 3];
        obs.cards.flash_badges = [Some(FlashBadge::Ordinary); 3];
        obs.cards.recommendations = [Some(false); 6];
        let mut taps = Vec::new();
        for seq in 1..=31 {
            let now = seq * 100;
            obs.cards.recommendations[2] = Some(taps.is_empty());
            obs.cards.recommendations[0] = Some(!taps.is_empty() && changed);
            let page = if next && !taps.is_empty() {
                PageId::Loading
            } else {
                PageId::FlashEffect
            };
            if let EngineStep::Act(a) = run
                .on_frame(now, FrameSnapshot::known(seq, page), &obs)
                .engine
            {
                assert_eq!(a.action, ActionTag::FlashEffectChoose);
                if taps.is_empty() {
                    assert!(now <= 400);
                }
                let InputCommand::Tap(p) = a.input else {
                    panic!()
                };
                taps.push(p.0[0]);
                run.control(
                    now + 1,
                    EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                );
            }
        }
        assert_eq!(taps, expected);
    }
}

#[test]
fn flash_stable_middle_survives_particle_noise_on_another_slot() {
    use sugar_core::{InputCommand, reward_cards::FlashBadge::Ordinary};
    let mut run = round();
    let mut obs = RoundObservation::default();
    obs.cards.flash_visible = [Some(true); 3];
    obs.cards.recommendations = [Some(false); 6];
    for seq in 1..=24 {
        obs.cards.flash_badges = [(seq % 2 == 0).then_some(Ordinary), Some(Ordinary), None];
        obs.cards.recommendations[2] = (seq % 3 == 0).then_some(false);
        if let EngineStep::Act(a) = run
            .on_frame(
                seq * 100,
                FrameSnapshot::known(seq, PageId::FlashEffect),
                &obs,
            )
            .engine
        {
            assert_eq!(a.input, InputCommand::Tap([646, 333].into()));
            return;
        }
    }
    panic!("a stable ordinary candidate should not wait for unrelated effects");
}

#[test]
fn flash_alternating_ordinary_badges_progress_on_the_current_visible_choice() {
    use sugar_core::{InputCommand, reward_cards::FlashBadge::Ordinary};
    let mut run = round();
    let mut obs = RoundObservation::default();
    obs.cards.flash_visible = [Some(true); 3];
    obs.cards.recommendations = [Some(false); 6];
    for seq in 1..=33 {
        obs.cards.flash_badges = [Some(Ordinary), (seq % 2 == 0).then_some(Ordinary), None];
        if let EngineStep::Act(a) = run
            .on_frame(
                seq * 100,
                FrameSnapshot::known(seq, PageId::FlashEffect),
                &obs,
            )
            .engine
        {
            let x = if seq % 2 == 0 { 646 } else { 323 };
            assert_eq!(a.input, InputCommand::Tap([x, 333].into()));
            return;
        }
    }
    panic!("badge flicker kept restarting the scan");
}

#[test]
fn flash_badges_keep_presets_first_then_prefer_ordinary_and_skip_all_divine() {
    use FlashBadge::{Divine, Ordinary};
    use sugar_core::{InputCommand, LogicalPoint, reward_cards::FlashBadge};

    for (badges, preset, skip_center, skip_right, expected, x) in [
        (
            [Some(Ordinary), Some(Divine), Some(Ordinary)],
            Some(1),
            true,
            false,
            ActionTag::FlashEffectChoose,
            645,
        ),
        (
            [Some(Ordinary), Some(Divine), Some(Ordinary)],
            None,
            true,
            false,
            ActionTag::FlashEffectChoose,
            321,
        ),
        (
            [Some(Divine); 3],
            None,
            false,
            true,
            ActionTag::FlashEffectSkip,
            1160,
        ),
        (
            [Some(Divine); 3],
            None,
            true,
            false,
            ActionTag::FlashEffectSkip,
            915,
        ),
        (
            [Some(Divine); 3],
            None,
            false,
            false,
            ActionTag::FlashEffectChoose,
            645,
        ),
        (
            [Some(Divine), None, Some(Divine)],
            None,
            false,
            true,
            ActionTag::FlashEffectChoose,
            645,
        ),
    ] {
        let mut run = round();
        let mut view = RoundObservation::default();
        view.cards.flash_visible = [Some(true); 3];
        view.cards.flash_badges = badges;
        view.cards.recommendations = [Some(false); 6];
        view.cards.skip_ready = Some(skip_center);
        view.cards.flash_right_skip_ready = Some(skip_right);
        if let Some(index) = preset {
            view.cards.recommendations[index] = Some(true);
        }
        let input = (0..=4000)
            .step_by(250)
            .enumerate()
            .find_map(|(seq, now)| {
                let step = run.on_frame(
                    now,
                    FrameSnapshot::known(seq as u64 + 1, PageId::FlashEffectNext),
                    &view,
                );
                match step.engine {
                    EngineStep::Wait(_) => None,
                    EngineStep::Act(intent) => Some(intent),
                    other => panic!("{other:?} for {badges:?}"),
                }
            })
            .expect("a verified flash should progress");
        let y = if expected == ActionTag::FlashEffectSkip {
            669
        } else {
            299
        };
        assert_eq!(
            (input.action, input.input),
            (expected, InputCommand::Tap(LogicalPoint::new(x, y)))
        );
    }
}

#[test]
fn expired_divine_flash_selection_releases_unknown_screen_recovery() {
    use sugar_core::{MotionFingerprint, Recovery};

    let mut run = round();
    let mut view = RoundObservation::default();
    view.cards.flash_visible = [Some(true); 3];
    view.cards.recommendations[1] = Some(true);
    run.on_frame(0, FrameSnapshot::known(1, PageId::FlashEffectNext), &view);
    run.on_frame(150, FrameSnapshot::known(2, PageId::FlashEffectNext), &view);
    let EngineStep::Act(flash) = run
        .on_frame(250, FrameSnapshot::known(3, PageId::FlashEffectNext), &view)
        .engine
    else {
        panic!("expected the recommended effect");
    };
    assert_eq!(flash.action, ActionTag::FlashEffectChoose);
    run.control(
        251,
        EngineEvent::Delivery(flash.attempt, DeliveryReport::Sent),
    );
    let unknown = |seq| FrameSnapshot::unknown(seq, Some(MotionFingerprint(5)));
    assert!(matches!(
        run.on_frame(500, unknown(4), &view).engine,
        EngineStep::Wait(_)
    ));
    assert_eq!(run.engine.pending_attempt(), Some(flash.attempt));

    let mut cleared = false;
    let mut attempted_safe_exit = false;
    for (index, now) in (2_000..20_000).step_by(500).enumerate() {
        match run.on_frame(now, unknown(index as u64 + 5), &view).engine {
            EngineStep::Recover(recovery) if recovery.reason == Recovery::ClearRecognition => {
                cleared = true
            }
            EngineStep::Act(act) if act.action == ActionTag::UnknownSafeTap => {
                attempted_safe_exit = true;
                break;
            }
            EngineStep::Wait(_) => {}
            step => panic!("unexpected unknown-frame action: {step:?}"),
        }
    }
    assert!(cleared && attempted_safe_exit);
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
    request_owned_clinic(&mut run);
    let clinic = |sequence| FrameSnapshot::known(sequence, PageId::Clinic);
    run.on_frame(100, clinic(5), &view);
    let EngineStep::Act(pay) = run.on_frame(250, clinic(6), &view).engine else {
        panic!("expected clinic payment");
    };
    assert_eq!(pay.action, ActionTag::ClinicConfirm);
    run.control(
        305,
        EngineEvent::Delivery(pay.attempt, DeliveryReport::Sent),
    );
    view.common.clinic.patient_present = Some(true);
    let room = |sequence| FrameSnapshot::known(sequence, PageId::Waypoint50);
    run.on_frame(600, room(7), &view);
    assert!(matches!(
        run.on_frame(850, room(8), &view).engine,
        EngineStep::Collected(_)
    ));
    run.on_frame(950, room(9), &view);
    run.on_frame(1050, FrameSnapshot::known(10, PageId::Story), &view);
    run.on_frame(1200, FrameSnapshot::known(11, PageId::Story), &view);
    run.on_frame(1400, FrameSnapshot::known(12, PageId::Loading), &view);
    run.on_frame(1600, FrameSnapshot::known(13, PageId::Loading), &view);
    view.common.clinic.patient_present = Some(false);
    run.on_frame(1900, room(14), &view);
    let step = run.on_frame(2150, room(15), &view).engine;
    assert!(
        matches!(step, EngineStep::Act(ref intent) if intent.action == ActionTag::ClinicExitAfterPayment),
        "{step:?}",
    );
}

#[test]
fn an_unavailable_card_yields_to_another_target_when_confirm_is_disabled() {
    use sugar_core::{
        GoalTarget, InputCommand, LogicalPoint,
        reward_cards::CardIdentity::{Named, Unavailable, Unread},
    };
    for (clearly_unavailable, confirm_enabled) in [(true, false), (true, true), (false, false)] {
        let mut run = Round::new(
            EngineConfig::default(),
            RoundConfig::default(),
            GoalLedger::new(GoalConfig {
                actor: GoalActor::Top,
                section: GoalSection::FullFlow,
                opening_chapter: false,
                linked_s3: false,
                quotas: EventQuotas::default(),
                targets: vec![
                    GoalTarget::cards(&[("拦截".into(), 1, true), ("梦之边境".into(), 1, false)])
                        .unwrap(),
                ],
            }),
            0,
        );
        let mut view = RoundObservation::default();
        view.cards.offered = [Named("拦截".into()), Named("梦之边境".into()), Unread];
        let frame = |seq| FrameSnapshot::known(seq, PageId::CardOffer);
        run.on_frame(100, frame(1), &view);
        let EngineStep::Act(first) = run.on_frame(300, frame(2), &view).engine else {
            panic!("first card")
        };
        assert_eq!(first.input, InputCommand::Tap(LogicalPoint([345, 348])));
        run.control(
            301,
            EngineEvent::Delivery(first.attempt, DeliveryReport::Sent),
        );
        view.cards.offered[0] = if clearly_unavailable {
            Unavailable
        } else {
            Unread
        };
        view.cards.confirm_ready = Some(confirm_enabled);
        let EngineStep::Act(next) = run.on_frame(901, frame(3), &view).engine else {
            panic!("next card action")
        };
        if clearly_unavailable && !confirm_enabled {
            assert_eq!(next.action, ActionTag::SelectCard);
            assert_eq!(next.input, InputCommand::Tap(LogicalPoint([639, 348])));
        } else {
            assert_eq!(next.action, ActionTag::SimpleRewardConfirm);
        }
        assert_eq!(
            run.goals
                .card_progress()
                .iter()
                .map(|(_, total, remaining)| (total, remaining))
                .collect::<Vec<_>>(),
            [(&1, &1), (&1, &1)]
        );
    }
}

#[test]
fn unread_offer_slots_neither_hide_a_target_nor_stall_the_entire_reward() {
    use sugar_core::{
        GoalTarget, InputCommand, LogicalPoint,
        reward_cards::CardIdentity::{Named, Unavailable, Unread},
    };
    for page in [PageId::TrainingCard, PageId::CardOffer] {
        for (slot, found) in [
            (Unavailable, true),
            (Unavailable, false),
            (Unread, true),
            (Unread, false),
        ] {
            let mut run = Round::new(
                EngineConfig::default(),
                RoundConfig::default(),
                GoalLedger::new(GoalConfig {
                    actor: GoalActor::Top,
                    section: GoalSection::FullFlow,
                    opening_chapter: false,
                    linked_s3: false,
                    quotas: EventQuotas::default(),
                    targets: vec![GoalTarget::cards(&[("拦截".into(), 1, true)]).unwrap()],
                }),
                0,
            );
            let mut view = RoundObservation::default();
            view.cards.offered = [
                slot.clone(),
                if found {
                    Named("拦截".into())
                } else {
                    slot.clone()
                },
                slot.clone(),
            ];
            let mut taken = None;
            for seq in 1..=16 {
                match run
                    .on_frame(seq * 200, FrameSnapshot::known(seq, page), &view)
                    .engine
                {
                    EngineStep::Act(a) => {
                        if slot == Unavailable || found {
                            assert!(seq <= 6, "readable decision was delayed");
                        } else {
                            assert!(seq >= 14, "miss discarded before the recheck");
                        }
                        taken = Some(a);
                        break;
                    }
                    EngineStep::Wait(_) => {}
                    other => panic!("{other:?}"),
                }
            }
            let action = taken.unwrap_or_else(|| panic!("stalled at {page:?} found={found}"));
            if found {
                assert_eq!(
                    action.input,
                    InputCommand::Tap(LogicalPoint::new(
                        639,
                        if page == PageId::TrainingCard {
                            333
                        } else {
                            348
                        }
                    ))
                );
            } else {
                assert_eq!(action.action, ActionTag::SkipReward);
            }
        }
    }
}

#[test]
fn a_playable_page_at_the_startup_deadline_wins_over_another_restart() {
    for at in [360_002, 360_003, 360_150] {
        let mut run = restarted_game();
        let home = FrameSnapshot::known(0, PageId::Home);
        assert!(matches!(
            startup_step(&mut run, at - 250, home),
            EngineStep::Wait(_)
        ));
        let next = startup_step(&mut run, at, home);
        assert!(
            matches!(&next, EngineStep::Act(a) if a.action == ActionTag::HomeOpen),
            "{at} {next:?}"
        );
    }
}
