use sugar_core::{
    ActionIntent, ActionTag, CrystalSpend, DeliveryReport, EngineConfig, EngineEvent, EngineStep,
    EventQuotas, FrameSnapshot, GoalActor, GoalConfig, GoalKind, GoalLedger, GoalSection,
    GoalTarget, InputCommand, LogicalPoint, PageId, PauseReason, WaitReason,
    dice::DiceStage,
    modal::ModalMeaning,
    reward_handlers::RecipientShop,
    round::{Round, RoundConfig, RoundObservation},
    route_shop::{RefreshPrice, ShelfCategory, ShelfMargin, ShopItem},
};

fn frame(sequence: u64, page: PageId, subtype: Option<u16>) -> FrameSnapshot {
    FrameSnapshot {
        subtype,
        ..FrameSnapshot::known(sequence, page)
    }
}
fn tap(step: EngineStep, tag: ActionTag) -> ActionIntent {
    let EngineStep::Act(intent) = step else {
        panic!("expected {tag:?}, got {step:?}")
    };
    assert_eq!(intent.action, tag);
    intent
}
fn run(config: RoundConfig, targets: Vec<GoalTarget>) -> Round {
    Round::new(
        EngineConfig::default(),
        config,
        GoalLedger::new(GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            quotas: EventQuotas::default(),
            targets,
        }),
        0,
    )
}
fn sent(round: &mut Round, now: u64, intent: &ActionIntent) {
    round.control(
        now,
        EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
    );
}

#[test]
fn delayed_login_outlasts_the_general_watchdog_but_only_on_login() {
    use sugar_core::entry::ReconnectPolicy;
    let mut cfg = RoundConfig::default();
    cfg.entry.enabled = true;
    cfg.entry.reconnect = ReconnectPolicy::Delayed;
    for leave_early in [false, true] {
        let mut round = run(cfg.clone(), vec![]);
        let view = RoundObservation::default();
        let mut seq = 0;
        let mut step = |round: &mut Round, t, page| {
            seq += 1;
            round.on_frame(t, frame(seq, page, None), &view).engine
        };
        step(&mut round, 0, PageId::Login);
        let first = tap(step(&mut round, 250, PageId::Login), ActionTag::LoginEnter);
        sent(&mut round, 251, &first);
        for (t, p) in [
            (500, PageId::Home),
            (750, PageId::Home),
            (1000, PageId::Login),
            (1250, PageId::Login),
        ] {
            let actual = step(&mut round, t, p);
            if t == 750 {
                sent(&mut round, t + 1, &tap(actual, ActionTag::HomeOpen));
                continue;
            }
            assert!(matches!(actual, EngineStep::Wait(_)), "{t} {actual:?}");
        }
        for t in [60000, 180000, 181500, 360000, 540000, 601249] {
            let result = step(&mut round, t, PageId::Login);
            assert_eq!(
                result,
                EngineStep::Wait(sugar_core::WaitReason::BackoffUntil(601250)),
                "{t}"
            );
            if leave_early && t == 181500 {
                step(&mut round, 181750, PageId::Home);
                tap(step(&mut round, 182000, PageId::Home), ActionTag::HomeOpen);
                break;
            }
        }
        if !leave_early {
            tap(
                step(&mut round, 601250, PageId::Login),
                ActionTag::LoginEnter,
            );
        }
    }
}

#[test]
fn flash_backdrop_allows_two_taps_and_yields_to_restored_evidence() {
    use sugar_core::reward_cards::FlashBadge;
    for (restores_at, preset, first_tap) in
        [(7000, true, 7500), (11000, true, 0), (11000, false, 0)]
    {
        let mut cfg = RoundConfig::default();
        cfg.cards.enabled = true;
        let mut round = run(cfg, vec![]);
        round.engine = sugar_core::Engine::new(
            EngineConfig {
                watchdog: sugar_core::Watchdog::Recover,
                ..Default::default()
            },
            0,
        );
        let mut taps = vec![];
        for seq in 1..=40 {
            let now = (seq - 1) * 500;
            let mut view = RoundObservation::default();
            view.cards.skip_ready = Some(true);
            view.cards.flash_right_skip_ready = Some(true);
            let restored = now >= restores_at;
            if restored {
                view.cards.flash_visible = [Some(true); 3];
                view.cards.flash_badges = [
                    Some(FlashBadge::Ordinary),
                    Some(FlashBadge::Divine),
                    Some(FlashBadge::Divine),
                ];
                view.cards.recommendations = [Some(false); 6];
                view.cards.recommendations[0] = Some(preset);
            } else {
                // Background colors alone can make two slots appear occupied.
                view.cards.flash_visible = [Some(false), Some(true), Some(true)];
                view.cards.flash_blank_candidate = true;
            }
            match round
                .on_frame(now, frame(seq, PageId::FlashEffect, None), &view)
                .engine
            {
                EngineStep::Wait(_) => {}
                EngineStep::Act(intent) => {
                    assert_eq!(intent.action, ActionTag::FlashEffectChoose, "{now}");
                    assert_eq!(
                        intent.input,
                        InputCommand::Tap([if restored { 323 } else { 646 }, 333].into()),
                        "{now}"
                    );
                    taps.push(now);
                    sent(&mut round, now + 1, &intent);
                    if restored {
                        break;
                    }
                }
                other => panic!("{other:?}"),
            }
        }
        if first_tap > 0 {
            assert_eq!(taps, [first_tap]);
        } else {
            assert_eq!(taps.len(), 3);
            assert!((8000..=9000).contains(&taps[0]));
            assert!(taps[1] >= taps[0] + 1500);
            assert!(taps[2] <= 13000);
        }
    }
}

#[test]
fn flash_backdrop_retries_the_selected_slot_before_a_bounded_exit() {
    use sugar_core::{Watchdog, reward_cards::FlashBadge};
    for first_is_preset in [true, false] {
        for (skip_point, watchdog) in [
            (Some([915, 669]), Watchdog::Disabled),
            (Some([1160, 669]), Watchdog::Disabled),
            (None, Watchdog::Disabled),
            (None, Watchdog::Recover),
        ] {
            let mut round = run(RoundConfig::default(), vec![]);
            round.engine = sugar_core::Engine::new(
                EngineConfig {
                    watchdog,
                    ..Default::default()
                },
                0,
            );
            let chosen = InputCommand::Tap([if first_is_preset { 323 } else { 646 }, 333].into());
            let mut taps = Vec::new();
            let mut skips = 0;
            let mut finished = false;
            for seq in 1..=40 {
                let at = (seq - 1) * 500;
                let mut view = RoundObservation::default();
                let clear = first_is_preset && taps.is_empty();
                view.cards.flash_blank_candidate = !clear;
                view.cards.flash_visible = [Some(clear); 3];
                if clear {
                    view.cards.flash_badges = [Some(FlashBadge::Ordinary); 3];
                    view.cards.recommendations[0] = Some(true);
                }
                view.cards.skip_ready = Some(skip_point == Some([915, 669]));
                view.cards.flash_right_skip_ready = Some(skip_point == Some([1160, 669]));
                let step = round
                    .on_frame(at, frame(seq, PageId::FlashEffect, None), &view)
                    .engine;
                match step {
                    EngineStep::Act(action) => {
                        match action.action {
                            ActionTag::FlashEffectChoose => {
                                assert_eq!(action.input, chosen, "{at}");
                                assert!(skips == 0 && taps.len() < 2, "{at}");
                                taps.push(at);
                            }
                            ActionTag::FlashEffectSkip => {
                                assert_eq!(
                                    action.input,
                                    InputCommand::Tap(skip_point.unwrap().into())
                                );
                                assert!(at >= taps[1] + 1500, "{at}");
                                skips += 1;
                            }
                            ActionTag::RecoveryBack
                                if watchdog == Watchdog::Recover && skip_point.is_none() =>
                            {
                                assert!(at >= taps[1] + 1500, "{at}");
                                finished = true;
                                break;
                            }
                            _ => panic!("{action:?} at {at}"),
                        }
                        sent(&mut round, at + 1, &action);
                    }
                    EngineStep::HoldForUser(PauseReason::ActionNeedsUser)
                        if watchdog == Watchdog::Disabled =>
                    {
                        assert!(at >= taps[1] + 1500, "{at}");
                        finished = true;
                        break;
                    }
                    EngineStep::Wait(_) => {}
                    other => panic!("{other:?} at {at}"),
                }
            }
            let first = if first_is_preset { 1000 } else { 8500 };
            assert_eq!(taps, [first, first + 1500]);
            assert_eq!(skips, if skip_point.is_some() { 2 } else { 0 });
            assert!(
                finished,
                "{first_is_preset:?}, {skip_point:?}, {watchdog:?}: {taps:?}"
            );
        }
    }
}

#[test]
fn flash_effect_exhaustion_waits_for_the_last_tap_and_belongs_to_one_board() {
    use sugar_core::{BoardFingerprint, MotionFingerprint, Watchdog, reward_cards::FlashBadge};
    for (new_board, skip) in [(false, false), (false, true), (true, true)] {
        let mut round = run(RoundConfig::default(), vec![]);
        round.engine = sugar_core::Engine::new(
            EngineConfig {
                watchdog: Watchdog::Disabled,
                ..Default::default()
            },
            0,
        );
        let mut view = RoundObservation::default();
        view.cards.flash_visible = [Some(true); 3];
        view.cards.flash_badges = [Some(FlashBadge::Divine); 3];
        view.cards.recommendations = [Some(false); 6];
        view.cards.recommendations[0] = Some(true);
        let mut actions = vec![];
        let mut held = false;
        for seq in 1..=70 {
            let now = seq * 250;
            let changed = new_board && actions.len() >= 4;
            let mut f = frame(seq, PageId::FlashEffectNext, None)
                .with_board(BoardFingerprint(if changed { 2 } else { 1 }));
            f.motion = Some(MotionFingerprint(seq));
            view.cards.recommendations[0] = Some(!changed);
            view.cards.recommendations[2] = Some(changed);
            view.cards.flash_right_skip_ready = Some(skip && actions.len() >= 4);
            match round.on_frame(now, f, &view).engine {
                EngineStep::Act(intent) => {
                    actions.push((now, intent.action));
                    sent(&mut round, now + 1, &intent);
                    if changed {
                        assert_eq!(intent.input, InputCommand::Tap([969, 299].into()));
                        break;
                    }
                }
                EngineStep::HoldForUser(PauseReason::ActionNeedsUser) => {
                    assert!(now >= actions.last().unwrap().0 + if skip { 3000 } else { 1500 });
                    held = true;
                    break;
                }
                EngineStep::Wait(_) => {}
                other => panic!("{other:?}"),
            }
        }
        let mut expected = vec![ActionTag::FlashEffectChoose; 4];
        if new_board {
            expected.push(ActionTag::FlashEffectChoose);
        } else if skip {
            expected.extend([ActionTag::FlashEffectSkip; 2]);
            assert!(actions[4].0 >= actions[3].0 + 1500);
        }
        assert_eq!(actions.iter().map(|a| a.1).collect::<Vec<_>>(), expected);
        assert_eq!(held, !new_board);
    }
}

#[test]
fn flash_list_retries_only_its_own_highlighted_preset_then_exits_once() {
    use sugar_core::reward_cards::{DeckCard, DeckCardId, DeckEvidence};
    for case in [
        "same",
        "same-slot",
        "other-row",
        "pin-lost",
        "other",
        "disabled",
        "unselected",
        "unknown-origin",
        "detail",
        "late-after-detail",
        "ambiguous",
    ] {
        let mut round = run(RoundConfig::default(), vec![]);
        let mut view = RoundObservation::default();
        view.cards.skip_ready = Some(true);
        view.cards.deck = Some(DeckEvidence {
            bottom: true,
            loaded: Some(true),
            presets: vec![DeckCard {
                id: DeckCardId {
                    row: 1,
                    column: 1,
                    preset: true,
                },
                pin: [541, 390].into(),
                selected: Some(false),
                title: None,
            }],
            ..Default::default()
        });
        let mut actions = vec![];
        let mut detail_closed = None;
        for seq in 1..=120 {
            let now = seq * 250;
            let submitted = actions.contains(&ActionTag::FlashPresetConfirm);
            let selected = case == "unknown-origin" || !actions.is_empty() && case != "unselected";
            let deck = view.cards.deck.as_mut().unwrap();
            let presets = &mut deck.presets;
            let card = &mut presets[0];
            card.selected = Some(selected);
            if submitted && matches!(case, "same-slot" | "other-row" | "pin-lost") {
                let mut ordinary = card.clone();
                ordinary.id.preset = false;
                if case == "other-row" {
                    ordinary.id.row = 0;
                    ordinary.pin = [541, 86].into();
                }
                deck.ordinary = Some(vec![ordinary]);
                if case == "pin-lost" {
                    card.selected = Some(false);
                }
            }
            if submitted && case == "other" {
                card.id.column = 2;
            }
            if submitted && case == "ambiguous" && presets.len() == 1 {
                let mut second = presets[0].clone();
                second.id.column = 2;
                presets.push(second);
            }
            view.cards.confirm_ready = Some(selected && !(submitted && case == "disabled"));
            let late = case == "late-after-detail";
            let second_sent = actions
                .iter()
                .filter(|&&tag| tag == ActionTag::FlashPresetConfirm)
                .count()
                == 2;
            let current = if late && detail_closed.is_some_and(|closed| seq > closed + 2) {
                // The list echoed for just two frames. Its last confirm succeeded.
                frame(seq, PageId::FlashEffect, None)
            } else if detail_closed.is_none()
                && ((case == "detail" && submitted) || (late && second_sent))
            {
                frame(seq, PageId::CardDetail, Some(0))
            } else {
                frame(seq, PageId::FlashList, Some(1))
            };
            match round.on_frame(now, current, &view).engine {
                EngineStep::Act(intent) => {
                    if intent.action == ActionTag::CloseCardDetail {
                        detail_closed = Some(seq);
                    }
                    actions.push(intent.action);
                    sent(&mut round, now + 1, &intent);
                }
                EngineStep::Recover(_) => break,
                EngineStep::Wait(_) => {}
                other => panic!("{other:?}"),
            }
            if late && detail_closed.is_some_and(|closed| seq == closed + 4) {
                break;
            }
        }
        let mut expected = vec![];
        if case != "unknown-origin" {
            expected.push(ActionTag::PresetListSelect);
        }
        match case {
            "unknown-origin" | "unselected" => expected.extend([ActionTag::SkipReward; 4]),
            "same" | "same-slot" => expected.extend([ActionTag::FlashPresetConfirm; 2]),
            "detail" => expected.extend([
                ActionTag::FlashPresetConfirm,
                ActionTag::CloseCardDetail,
                ActionTag::FlashPresetConfirm,
            ]),
            "late-after-detail" => expected.extend([
                ActionTag::FlashPresetConfirm,
                ActionTag::FlashPresetConfirm,
                ActionTag::CloseCardDetail,
            ]),
            _ => expected.push(ActionTag::FlashPresetConfirm),
        }
        if case != "late-after-detail" {
            expected.push(ActionTag::RecoveryBack);
        }
        assert_eq!(actions, expected, "{case}");
    }
}

#[test]
fn flash_scroll_uses_current_preset_only_after_motion_settles() {
    use sugar_core::reward_cards::{DeckCard, DeckCardId, DeckEvidence};
    for jitter in [0, 1] {
        let mut cfg = RoundConfig::default();
        cfg.cards.enabled = true;
        let mut round = run(cfg, vec![]);
        let mut view = RoundObservation::default();
        view.cards.confirm_ready = Some(false);
        view.cards.deck = Some(DeckEvidence {
            scrollbar: true,
            loaded: Some(true),
            ..Default::default()
        });
        let mut seq = 0;
        let mut step = |round: &mut Round, t, view: &RoundObservation| {
            seq += 1;
            round
                .on_frame(t, frame(seq, PageId::FlashList, Some(0)), view)
                .engine
        };
        for t in [0, 250, 1250] {
            assert!(matches!(step(&mut round, t, &view), EngineStep::Wait(_)));
        }
        let scroll = tap(step(&mut round, 1750, &view), ActionTag::Scroll);
        sent(&mut round, 2750, &scroll);
        for (t, y) in [
            (3000, 300),
            (3250, 240),
            (3500, 220),
            (3750, 220 + jitter),
            (4000, 220),
        ] {
            let deck = view.cards.deck.as_mut().unwrap();
            deck.offset = 520 - i32::from(y);
            deck.presets = vec![DeckCard {
                id: DeckCardId {
                    row: 2,
                    column: 0,
                    preset: true,
                },
                pin: LogicalPoint::new(250, y),
                selected: Some(false),
                title: None,
            }];
            let result = step(&mut round, t, &view);
            if t < 4000 {
                assert!(matches!(result, EngineStep::Wait(_)), "{t}: {result:?}");
            } else {
                assert!(matches!(result, EngineStep::Act(_)), "{jitter} {result:?}");
                assert_eq!(
                    tap(result, ActionTag::PresetListSelect).input,
                    InputCommand::Tap(LogicalPoint::new(200, 270))
                );
            }
        }
    }
}

#[test]
fn temporary_gear_rechecks_only_until_the_existing_refine_deadline() {
    use sugar_core::{
        GearQuality, GearSlot,
        reward_equipment::{GearEvidence, GearIdentity},
    };
    for (selected, ready, recovered, refine) in [
        (None, Some(true), false, true),
        (Some(true), None, false, true),
        (None, None, false, true),
        (None, None, true, true),
        (None, None, false, false),
    ] {
        let mut config = RoundConfig::default();
        config.equipment.enabled = true;
        config.equipment.supplemental = true;
        config.recipient.enabled = true;
        let mut round = run(config, vec![]);
        let mut view = RoundObservation::default();
        view.equipment.recipient = GearEvidence {
            identity: GearIdentity::Known,
            slot: Some(GearSlot::Armor),
            name: Some("强缚锁链".into()),
            quality: Some(GearQuality::Legendary),
            ..Default::default()
        };
        view.equipment.empty_actors = Some([true, false, false]);
        view.equipment.refine_ready = refine;
        view.recipient.free_leave_ready = refine;
        let f = |seq| frame(seq, PageId::EquipmentRecipient, Some(0));
        round.on_frame(0, f(1), &view);
        let select = tap(
            round.on_frame(250, f(2), &view).engine,
            ActionTag::SelectCard,
        );
        sent(&mut round, 251, &select);
        view.recipient.selected[0] = selected;
        view.recipient.free_ready = ready;
        assert!(matches!(
            round.on_frame(750, f(3), &view).engine,
            EngineStep::Wait(_)
        ));
        if recovered {
            view.recipient.selected[0] = Some(true);
            view.recipient.free_ready = Some(true);
            tap(
                round.on_frame(950, f(4), &view).engine,
                ActionTag::FreeRewardConfirm,
            );
        } else {
            assert!(matches!(
                round.on_frame(2249, f(4), &view).engine,
                EngineStep::Wait(_)
            ));
            let exit = tap(
                round.on_frame(2250, f(5), &view).engine,
                if refine {
                    ActionTag::RefineFreeEquipment
                } else {
                    ActionTag::RecoveryBack
                },
            );
            if !refine {
                assert_eq!(exit.input, InputCommand::Back);
            }
        }
    }
}

#[test]
fn s5_last_unread_slot_only_credits_a_verified_assignment() {
    use sugar_core::MemoryIdentity;
    for (initial, title, late_preset, expected, verified) in [
        (None, Some("王国"), false, 0, true),
        (Some("王国"), None, false, 0, true),
        (None, Some("女子"), false, 1, true),
        (None, None, false, 1, false),
        (None, None, true, 0, true),
        (Some("女子"), Some("王国"), false, 0, true),
        (Some("王国"), Some("女子"), false, 1, false),
    ] {
        let mut config = RoundConfig::default();
        config.season.season = sugar_core::seasons::Season::S5;
        config.power.memory_enabled = true;
        config.power.actor = Some(GoalActor::Top);
        config.recipient.enabled = true;
        config.recipient.actor = GoalActor::Top;
        let mut round = run(
            config,
            vec![GoalTarget::memory(
                "单独费用",
                true,
                MemoryIdentity::AnyOf(vec!["王国".into()]),
            )],
        );
        let mut v = RoundObservation::default();
        v.power.cards_ready = Some(true);
        for (c, name) in v
            .power
            .candidates
            .iter_mut()
            .zip([Some("压抑"), Some("渴望"), None])
        {
            c.title = name.map(Into::into);
            c.recommended = Some(false);
            c.refresh_available = Some(false);
            c.refresh_remaining = Some(0);
        }
        let mut seq = 0;
        let mut next = |round: &mut Round, page, view: &RoundObservation, tag| {
            for _ in 0..18 {
                seq += 1;
                let now = seq * 400;
                if let EngineStep::Act(a) = round.on_frame(now, frame(seq, page, None), view).engine
                {
                    assert_eq!(a.action, tag);
                    sent(round, now, &a);
                    return a.input;
                }
            }
            panic!("missing {tag:?}");
        };
        let pick = next(&mut round, PageId::MemoryOffer, &v, ActionTag::SelectCard);
        assert_eq!(pick, InputCommand::Tap(LogicalPoint::new(968, 311)));
        v.power.confirmation_ready = Some(true);
        v.power.selected_center = Some(968);
        v.power.candidates[2].recommended = Some(late_preset);
        next(
            &mut round,
            PageId::MemoryOffer,
            &v,
            ActionTag::MemoryConfirm,
        );
        let mut r = RoundObservation::default();
        r.recipient.memory_title = initial.map(Into::into);
        next(&mut round, PageId::CardRecipient, &r, ActionTag::SelectCard);
        r.recipient.free_ready = Some(true);
        r.recipient.selected[0] = Some(true);
        r.recipient.memory_title = title.map(Into::into);
        next(
            &mut round,
            PageId::CardRecipient,
            &r,
            ActionTag::FreeRewardConfirm,
        );
        assert_eq!(round.goals.item(GoalKind::Memory).unwrap().remaining(), 1);
        for _ in 0..3 {
            seq += 1;
            round.on_frame(
                seq * 400,
                frame(seq, PageId::Route, None),
                &RoundObservation::default(),
            );
        }
        let goal = round.goals.item(GoalKind::Memory).unwrap();
        assert_eq!(goal.remaining(), expected, "{title:?}");
        assert_eq!(
            goal.unavailable(),
            verified && title == Some("女子"),
            "{initial:?} {title:?}"
        );
        assert_eq!(
            round.goals.progress_known(GoalKind::Memory),
            verified,
            "{title:?}"
        );
    }
}

#[test]
fn frozen_s5_confirmation_has_a_bounded_exit_without_a_receipt() {
    for delivery in [DeliveryReport::Sent, DeliveryReport::DeliveryUnknown] {
        check_stalled_confirmation(sugar_core::Watchdog::Recover, false, delivery);
    }
}

#[test]
fn provisional_memory_pick_does_not_commit_failure_before_confirmation() {
    use sugar_core::MemoryIdentity;
    for late in [false, true] {
        for report in [
            DeliveryReport::Sent,
            DeliveryReport::DeliveryUnknown,
            DeliveryReport::NotSent,
        ] {
            let mut config = RoundConfig::default();
            config.power.memory_enabled = true;
            config.power.actor = Some(GoalActor::Top);
            let mut round = run(
                config,
                vec![GoalTarget::memory("王国", true, MemoryIdentity::Target)],
            );
            let mut view = RoundObservation::default();
            view.power.cards_ready = Some(true);
            for (candidate, title) in view
                .power
                .candidates
                .iter_mut()
                .zip(["约定", "女子", "丧失"])
            {
                candidate.title = Some(title.into());
                candidate.refresh_available = Some(false);
                candidate.refresh_remaining = Some(0);
            }
            let mut seq = 0;
            let mut drive = |round: &mut Round, view: &RoundObservation, action, delivery| {
                for _ in 0..12 {
                    seq += 1;
                    let at = seq * 600;
                    let step = round
                        .on_frame(at, frame(seq, PageId::MemoryOffer, None), view)
                        .engine;
                    if matches!(step, EngineStep::Act(_)) {
                        let intent = tap(step, action);
                        round.control(at, EngineEvent::Delivery(intent.attempt, delivery));
                        return intent.input;
                    }
                }
                panic!("no {action:?}");
            };
            drive(
                &mut round,
                &view,
                ActionTag::SelectCard,
                DeliveryReport::Sent,
            );
            assert!(round.goals.wants(GoalKind::Memory, None));
            assert!(!round.common.escape_requested);
            view.power.confirmation_ready = Some(true);
            view.power.selected_center = Some(324);
            if late {
                view.power.candidates[1].title = Some("王国".into());
                assert_eq!(
                    drive(
                        &mut round,
                        &view,
                        ActionTag::SelectCard,
                        DeliveryReport::Sent
                    ),
                    InputCommand::Tap(LogicalPoint::new(646, 311))
                );
                view.power.selected_center = Some(646);
            }
            drive(&mut round, &view, ActionTag::MemoryConfirm, report);
            assert_eq!(
                round.common.escape_requested,
                !late && report == DeliveryReport::Sent
            );
            assert_eq!(
                round.goals.wants(GoalKind::Memory, None),
                late || report != DeliveryReport::Sent
            );
        }
    }
}

#[test]
fn sent_memory_confirm_losing_its_highlight_cannot_wait_forever() {
    check_stalled_confirmation(sugar_core::Watchdog::Disabled, true, DeliveryReport::Sent);
}

#[test]
fn failed_local_back_is_not_reissued_when_recovery_is_disabled() {
    check_stalled_confirmation(sugar_core::Watchdog::Disabled, false, DeliveryReport::Sent);
}

fn check_stalled_confirmation(
    watchdog: sugar_core::Watchdog,
    loses_highlight: bool,
    delivery: DeliveryReport,
) {
    let mut cfg = RoundConfig::default();
    cfg.power.memory_enabled = true;
    cfg.power.actor = Some(GoalActor::Top);
    let mut round = run(
        cfg,
        vec![GoalTarget::memory(
            "王国",
            true,
            sugar_core::MemoryIdentity::Target,
        )],
    );
    round.engine = sugar_core::Engine::new(
        EngineConfig {
            watchdog,
            ..Default::default()
        },
        0,
    );
    let mut v = RoundObservation::default();
    let mut backs = 0;
    v.power.cards_ready = Some(true);
    v.power.candidates[0].title = Some("王国".into());
    let mut sent_confirms = 0;
    let mut exited = false;
    for seq in 1..=180 {
        let now = seq * 250;
        match round
            .on_frame(now, frame(seq, PageId::MemoryOffer, None), &v)
            .engine
        {
            EngineStep::Act(a) => {
                match a.action {
                    ActionTag::SelectCard => {
                        v.power.selected_center = Some(324);
                        v.power.confirmation_ready = Some(true);
                    }
                    ActionTag::MemoryConfirm => {
                        sent_confirms += 1;
                        if loses_highlight {
                            v.power.selection_readable = true;
                            v.power.selected_center = None;
                            v.power.confirmation_ready = Some(false);
                        }
                    }
                    ActionTag::RecoveryBack => {
                        backs += 1;
                        assert_eq!(backs, 1, "failed Back sent again");
                        if watchdog == sugar_core::Watchdog::Recover {
                            exited = true;
                            break;
                        }
                    }
                    tag => panic!("unexpected {tag:?}"),
                }
                if a.action == ActionTag::MemoryConfirm {
                    round.control(now, EngineEvent::Delivery(a.attempt, delivery));
                } else {
                    sent(&mut round, now, &a);
                }
            }
            EngineStep::HoldForUser(PauseReason::ActionNeedsUser) => {
                exited = true;
                break;
            }
            _ => {}
        }
    }
    assert!(exited, "still confirming, sent {sent_confirms}");
    assert_eq!(sent_confirms, if loses_highlight { 1 } else { 4 });
    assert!(round.goals.wants(GoalKind::Memory, None));
}

#[test]
fn s5_memory_recipient_uses_the_current_cultivation_position() {
    use sugar_core::{GoalActor::*, MemoryIdentity};

    for (cultivation, y) in [(Top, 215), (Middle, 375), (Bottom, 535)] {
        for specified in [false, true] {
            let mut config = RoundConfig::default();
            config.season.season = sugar_core::seasons::Season::S5;
            config.power.memory_enabled = specified;
            config.recipient.enabled = true;
            let targets = specified
                .then(|| {
                    GoalTarget::memory("单独费用", true, MemoryIdentity::AnyOf(vec!["王国".into()]))
                })
                .into_iter()
                .collect();
            let mut round = run(config, targets);
            round.choose_cultivation(cultivation);
            let mut sequence = 0;
            let mut next_action = |page, view: &RoundObservation, tag| {
                for _ in 0..12 {
                    sequence += 1;
                    let now = sequence * 600;
                    let step = round
                        .on_frame(now, frame(sequence, page, None), view)
                        .engine;
                    if matches!(step, EngineStep::Act(_)) {
                        let action = tap(step, tag);
                        sent(&mut round, now, &action);
                        return action.input;
                    }
                }
                panic!("missing {tag:?} for {cultivation:?}, specified={specified}");
            };
            let mut view = RoundObservation::default();
            view.power.cards_ready = Some(true);
            view.power.candidates[0].title = Some("王国".into());
            view.power.candidates[0].recommended = Some(true);
            assert_eq!(
                next_action(PageId::MemoryOffer, &view, ActionTag::SelectCard),
                InputCommand::Tap(LogicalPoint::new(324, 311))
            );
            view.power.confirmation_ready = Some(true);
            view.power.selected_center = Some(324);
            next_action(PageId::MemoryOffer, &view, ActionTag::MemoryConfirm);

            view.recipient.memory_title = Some("王国".into());
            assert_eq!(
                next_action(PageId::CardRecipient, &view, ActionTag::SelectCard),
                InputCommand::Tap(LogicalPoint::new(832, y)),
                "cultivation={cultivation:?}, specified={specified}"
            );
            view.recipient.selected[usize::from((y - 215) / 160)] = Some(true);
            view.recipient.free_ready = Some(true);
            next_action(PageId::CardRecipient, &view, ActionTag::FreeRewardConfirm);
        }
    }
}

#[test]
fn selected_memory_preset_bridges_unread_assignment_title_but_not_a_different_card() {
    use sugar_core::MemoryIdentity;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Case {
        Normal,
        DifferentOffer,
        DifferentRecipientTitle,
        RecoveredRecipientTitle,
        LateRecipientTitle,
        AmbiguousActor,
        Cancelled,
        Banner(&'static str),
        UnreadThen(PageId, DeliveryReport),
        Transition(PageId, u64, DeliveryReport),
        UnreadOffer(DeliveryReport),
        RecoveredNeighbor,
        OtherReward,
        Delivery(DeliveryReport),
    }
    use Case::*;
    use DeliveryReport::{DeliveryUnknown, NotSent, Sent, TimedOut};
    use PageId::{CardRecipient, Confirmation, Escape, Route, Shop, Workshop};
    for (preset, title, case, wanted) in [
        (true, None, Normal, true),
        (true, Some("王国"), Normal, true),
        (true, Some("压抑"), Normal, false),
        (true, None, DifferentRecipientTitle, false),
        (true, Some("王国"), RecoveredRecipientTitle, true),
        (false, Some("王国"), RecoveredRecipientTitle, true),
        (false, Some("王国"), LateRecipientTitle, true),
        (false, None, Normal, false),
        (false, None, Banner("记忆：王国"), true),
        (true, None, DifferentOffer, false),
        (true, None, AmbiguousActor, false),
        (true, None, Cancelled, false),
        (true, None, Banner("记忆：王国"), true),
        (true, None, Banner("记忆:王国"), true),
        (true, None, Banner("记忆：压抑"), false),
        (true, None, Banner("王国"), false),
        (true, None, Transition(PageId::Loading, 4800, Sent), true),
        (
            true,
            Some("王国"),
            Transition(PageId::Unknown, 5400, Sent),
            true,
        ),
        (true, None, Transition(PageId::Loading, 10200, Sent), false),
        (
            true,
            None,
            Transition(PageId::Loading, 4800, NotSent),
            false,
        ),
        (
            true,
            None,
            Transition(PageId::Loading, 4800, DeliveryUnknown),
            false,
        ),
        (
            true,
            Some("压抑"),
            Transition(PageId::Loading, 4800, Sent),
            false,
        ),
        (true, None, UnreadThen(Route, Sent), true),
        (true, Some("王国"), UnreadThen(Workshop, Sent), true),
        (true, None, UnreadThen(CardRecipient, Sent), false),
        (true, None, UnreadThen(Confirmation, Sent), false),
        (true, None, UnreadThen(Escape, Sent), false),
        (true, None, UnreadThen(Shop, Sent), false),
        (true, None, UnreadThen(Route, NotSent), false),
        (true, None, UnreadThen(Route, DeliveryUnknown), false),
        (true, None, UnreadThen(Route, TimedOut), false),
        (true, None, UnreadOffer(Sent), true),
        (false, Some("王国"), UnreadOffer(Sent), true),
        (true, None, UnreadOffer(DeliveryUnknown), false),
        (true, Some("王国"), RecoveredNeighbor, true),
        (true, None, OtherReward, false),
        (true, None, Delivery(DeliveryReport::NotSent), false),
        (true, None, Delivery(DeliveryReport::DeliveryUnknown), false),
        (true, None, Delivery(DeliveryReport::TimedOut), false),
    ] {
        let mut config = RoundConfig::default();
        config.season.season = sugar_core::seasons::Season::S5;
        config.power.memory_enabled = true;
        config.power.actor = Some(GoalActor::Top);
        config.recipient.enabled = true;
        config.recipient.actor = GoalActor::Top;
        let mut round = run(
            config,
            vec![GoalTarget::memory(
                "单独费用",
                true,
                MemoryIdentity::AnyOf(vec!["王国".into()]),
            )],
        );
        let mut view = RoundObservation::default();
        view.power.cards_ready = Some(true);
        view.power.candidates[0].title = Some("王国".into());
        view.power.candidates[0].recommended = Some(preset);
        if matches!(case, UnreadOffer(_) | RecoveredNeighbor) {
            view.power.candidates[0].title = None;
            for candidate in &mut view.power.candidates {
                candidate.refresh_available = Some(false);
                candidate.refresh_remaining = Some(0);
            }
            for (candidate, title) in view.power.candidates[1..].iter_mut().zip(["女子", "丧失"])
            {
                candidate.title = Some(title.into());
                candidate.recommended = Some(false);
            }
        }
        let mut seq = 0;
        let mut now = 0;
        let mut drive = |round: &mut Round, view: &RoundObservation, page, kind| {
            if kind == ActionTag::FreeRewardConfirm
                && matches!(
                    case,
                    DifferentRecipientTitle | RecoveredRecipientTitle | LateRecipientTitle
                )
            {
                let mut before_ready = view.clone();
                before_ready.recipient.memory_title = None;
                if case != LateRecipientTitle {
                    before_ready.recipient.card_title = Some("记忆：压抑".into());
                    before_ready.recipient.free_ready = Some(false);
                }
                seq += 1;
                now += 900;
                let step = round
                    .on_frame(now, frame(seq, page, None), &before_ready)
                    .engine;
                assert!(
                    matches!(step, EngineStep::Wait(_)),
                    "{case:?} preset={preset}: {step:?}"
                );
            }
            for _ in 0..12 {
                seq += 1;
                now += 600;
                let step = round.on_frame(now, frame(seq, page, None), view).engine;
                if matches!(step, EngineStep::Act(_)) {
                    let intent = tap(step, kind);
                    if let (
                        ActionTag::FreeRewardConfirm,
                        Delivery(report)
                        | UnreadThen(_, report)
                        | Transition(_, _, report)
                        | UnreadOffer(report),
                    ) = (kind, case)
                    {
                        round.control(now, EngineEvent::Delivery(intent.attempt, report));
                    } else {
                        sent(round, now, &intent);
                        if kind == ActionTag::FreeRewardConfirm && case == Cancelled {
                            round.control(
                                now,
                                EngineEvent::VerifiedCancel(intent.transaction.unwrap()),
                            );
                        }
                    }
                    return intent;
                }
            }
            panic!("missing {kind:?} on {page:?} for {case:?}, preset={preset}, title={title:?}");
        };
        drive(
            &mut round,
            &view,
            PageId::MemoryOffer,
            ActionTag::SelectCard,
        );
        assert!(round.goals.wants(GoalKind::Memory, None));
        view.power.confirmation_ready = Some(true);
        view.power.selected_center = Some(324);
        if case == RecoveredNeighbor {
            view.power.candidates[1].title = Some("王国".into());
            let corrected = drive(
                &mut round,
                &view,
                PageId::MemoryOffer,
                ActionTag::SelectCard,
            );
            assert_eq!(
                corrected.input,
                InputCommand::Tap(LogicalPoint::new(646, 311))
            );
            assert!(round.goals.wants(GoalKind::Memory, None));
            view.power.selected_center = Some(646);
        }
        if case == DifferentOffer {
            // All three new names are known. An unread slot could still be the target.
            view.power.candidates[0].title = Some("压抑".into());
            view.power.candidates[1].title = Some("女子".into());
            view.power.candidates[2].title = Some("丧失".into());
            // The original choice expired. Only a fresh pick can reach confirmation.
            let fresh = drive(
                &mut round,
                &view,
                PageId::MemoryOffer,
                ActionTag::SelectCard,
            );
            assert_eq!(fresh.input, InputCommand::Tap(LogicalPoint::new(324, 311)));
        }
        drive(
            &mut round,
            &view,
            PageId::MemoryOffer,
            ActionTag::MemoryConfirm,
        );
        let mut recipient = RoundObservation::default();
        if case == RecoveredNeighbor {
            recipient.recipient.memory_title = title.map(Into::into);
        }
        let selected = drive(
            &mut round,
            &recipient,
            PageId::CardRecipient,
            ActionTag::SelectCard,
        );
        assert_eq!(
            selected.input,
            InputCommand::Tap(LogicalPoint::new(832, 215))
        );
        recipient.recipient.free_ready = Some(true);
        recipient.recipient.selected[0] = Some(true);
        recipient.recipient.memory_title = title.map(Into::into);
        if case == AmbiguousActor {
            recipient.recipient.selected[1] = Some(true);
            seq += 1;
            now += 750;
            assert!(matches!(
                round
                    .on_frame(now, frame(seq, PageId::CardRecipient, None), &recipient)
                    .engine,
                EngineStep::Wait(_)
            ));
        } else {
            drive(
                &mut round,
                &recipient,
                PageId::CardRecipient,
                ActionTag::FreeRewardConfirm,
            );
        }
        assert_eq!(round.goals.item(GoalKind::Memory).unwrap().remaining(), 1);
        if let Transition(page, duration, _) = case {
            for _ in 0..duration / 600 {
                seq += 1;
                now += 600;
                let snapshot = if page == PageId::Loading {
                    frame(seq, page, None)
                } else {
                    FrameSnapshot::unknown(seq, None)
                };
                let step = round.on_frame(now, snapshot, &RoundObservation::default());
                assert!(step.grants.is_empty(), "{case:?}");
                assert!(round.goals.wants(GoalKind::Memory, None));
            }
        } else if let UnreadThen(next, _) = case {
            for page in [PageId::Notice, PageId::Notice, next, next] {
                assert_eq!(round.goals.item(GoalKind::Memory).unwrap().remaining(), 1);
                now += 150;
                seq += 1;
                round.on_frame(now, frame(seq, page, None), &RoundObservation::default());
            }
            assert_eq!(round.goals.required_complete(), wanted, "{case:?}");
        } else if !matches!(case, Normal | RecoveredRecipientTitle | LateRecipientTitle) {
            let title = if let Banner(name) = case {
                name
            } else {
                "记忆：王国"
            };
            for visible in [false, false, true, true] {
                let mut notice = RoundObservation::default();
                notice.recipient.readback.notice_name = visible.then(|| title.into());
                // The real memory receipt shares its heading with copied cards.
                notice.recipient.readback.copy_notice = visible && matches!(case, Banner(_));
                if visible && case == OtherReward {
                    notice.recipient.readback.notice_name = None;
                    notice.recipient.readback.fact =
                        Some(sugar_core::GoalFact::Mask("旅人".into()));
                }
                now += 150;
                seq += 1;
                round.on_frame(now, frame(seq, PageId::Notice, None), &notice);
            }
            assert_eq!(
                round
                    .goals
                    .target_receipt_count(GoalKind::Memory, &"单独费用".into()),
                u32::from(wanted),
                "{case:?}"
            );
        }
        for _ in 0..3 {
            seq += 1;
            now += 200;
            round.on_frame(
                now,
                frame(seq, PageId::Route, None),
                &RoundObservation::default(),
            );
        }
        assert_eq!(
            round.goals.item(GoalKind::Memory).unwrap().remaining(),
            u32::from(!wanted),
            "preset={preset}, title={title:?} {case:?}"
        );
        assert_eq!(
            round
                .goals
                .target_receipt_count(GoalKind::Memory, &"单独费用".into()),
            u32::from(wanted),
            "{case:?}"
        );
        assert_eq!(
            round.goals.progress_known(GoalKind::Memory),
            wanted
                || (preset || title.is_some())
                    && !matches!(
                        case,
                        Banner(_)
                            | OtherReward
                            | UnreadThen(_, Sent | DeliveryUnknown | TimedOut)
                            | Transition(_, _, DeliveryUnknown | TimedOut)
                            | Transition(_, 10200, Sent)
                            | Delivery(DeliveryUnknown | TimedOut)
                            | UnreadOffer(DeliveryUnknown)
                    ),
            "{case:?}"
        );
    }
}

#[test]
fn workshop_timeout_does_not_mean_memory_processing_finished() {
    let mut cfg = RoundConfig::default();
    cfg.power.memory_enabled = true;
    cfg.power.actor = Some(GoalActor::Top);
    cfg.season.season = sugar_core::seasons::Season::S5;
    let mut round = run(
        cfg,
        vec![GoalTarget::memory(
            "约定",
            true,
            sugar_core::MemoryIdentity::Target,
        )],
    );
    let view = RoundObservation::default();
    for (seq, at) in [(1, 0), (2, 200), (3, 2900)] {
        let step = round.on_frame(at, frame(seq, PageId::Workshop, None), &view);
        if seq == 3 {
            sent(&mut round, at, &tap(step.engine, ActionTag::WorkshopLeave));
        }
    }
    assert!(round.goals.memory_upgrade_pending());
}

#[test]
fn s5_workshop_skip_can_return_directly_to_settlement() {
    use sugar_core::{GoalFact, GoalReceipt, MemoryIdentity, seasons::Season};
    for from_workshop in [true, false] {
        let mut cfg = RoundConfig::default();
        cfg.power.memory_enabled = true;
        cfg.power.actor = Some(GoalActor::Top);
        cfg.season.season = Season::S5;
        let mut round = run(
            cfg,
            vec![GoalTarget::memory("女子", true, MemoryIdentity::Target)],
        );
        round
            .goals
            .receive(GoalReceipt {
                id: "assigned".into(),
                actor: Some(GoalActor::Top),
                confirmed: true,
                fact: GoalFact::Memory {
                    name: "女子".into(),
                    card_name: Some("女子".into()),
                },
            })
            .unwrap();
        let mut view = RoundObservation::default();
        if from_workshop {
            view.power.workshop_process = Some(false);
            view.power.workshop_change = Some(true);
            for (seq, at) in [(1, 0), (2, 200), (3, 800)] {
                let step = round.on_frame(at, frame(seq, PageId::Workshop, None), &view);
                if seq == 3 {
                    sent(&mut round, at, &tap(step.engine, ActionTag::WorkshopChange));
                }
            }
        }
        view.power.cards_ready = Some(true);
        for candidate in &mut view.power.candidates {
            candidate.recommended = Some(false);
        }
        for (seq, at) in [(4, 1000), (5, 1200), (6, 2400)] {
            let step = round.on_frame(at, frame(seq, PageId::MemoryReplacement, None), &view);
            if seq == 6 {
                sent(&mut round, at, &tap(step.engine, ActionTag::SkipReward));
            }
        }
        round.on_frame(2600, frame(7, PageId::Unknown, None), &view);
        assert!(round.goals.memory_upgrade_pending());
        for (seq, at) in [(8, 4100), (9, 4350)] {
            round.on_frame(at, frame(seq, PageId::Settlement, None), &view);
        }
        assert_eq!(round.goals.memory_upgrade_pending(), !from_workshop);
        assert!(round.goals.required_complete());
    }
}

#[test]
fn s5_upgrade_preview_does_not_credit_or_replace_the_assigned_memory() {
    use sugar_core::{GoalFact, GoalReceipt, MemoryIdentity, seasons::Season};
    for owned in [true, false] {
        let mut cfg = RoundConfig::default();
        cfg.power.memory_enabled = true;
        cfg.power.actor = Some(GoalActor::Top);
        cfg.season.season = Season::S5;
        let mut round = run(
            cfg,
            vec![GoalTarget::memory("王国", true, MemoryIdentity::Target)],
        );
        let seen = if owned { "王国" } else { "压抑" };
        let valid = round
            .goals
            .receive(GoalReceipt {
                id: "assignment".into(),
                actor: Some(GoalActor::Top),
                confirmed: true,
                fact: GoalFact::Memory {
                    name: "王国".into(),
                    card_name: Some(seen.into()),
                },
            })
            .unwrap();
        assert_eq!(valid, owned);
        let mut view = RoundObservation::default();
        view.power.upgrade_titles = [Some("王国".into()), Some("压抑".into())];
        round.on_frame(0, frame(1, PageId::MemoryUpgrade, None), &view);
        let ok = round.on_frame(300, frame(2, PageId::MemoryUpgrade, None), &view);
        sent(&mut round, 300, &tap(ok.engine, ActionTag::BottomConfirm));
        assert_eq!(round.goals.required_complete(), owned);
        assert!(round.goals.memory_upgrade_pending());
    }
}

#[test]
fn s5_workshop_recommendation_keeps_the_fixed_memory_and_final_shop_progress() {
    use sugar_core::{
        GoalFact, GoalReceipt, MemoryIdentity, route_map::FloorProgress, seasons::Season,
    };
    for (returned, delivered, required) in [
        (Some("王国"), true, true),
        (None, true, true),
        (Some("王国"), false, false),
    ] {
        let mut cfg = RoundConfig::default();
        cfg.season.season = Season::S5;
        cfg.season.s5.pause_qualified_final_shop = true;
        cfg.power.memory_enabled = true;
        cfg.power.actor = Some(GoalActor::Top);
        let mut round = run(
            cfg,
            vec![GoalTarget::memory(
                "单独费用",
                required,
                MemoryIdentity::AnyOf(vec!["王国".into()]),
            )],
        );
        let name = "单独费用".into();
        assert!(
            round
                .goals
                .receive(GoalReceipt {
                    id: "prior".into(),
                    actor: Some(GoalActor::Top),
                    confirmed: true,
                    fact: GoalFact::Memory {
                        name,
                        card_name: Some("王国".into())
                    }
                })
                .unwrap()
        );
        let mut seq = 0;
        let mut step = |at, page, view: &RoundObservation, expected: Option<ActionTag>| {
            seq += 1;
            let decision = round.on_frame(at, frame(seq, page, None), view).engine;
            if let Some(tag) = expected {
                let intent = tap(decision, tag);
                if tag == ActionTag::MemoryConfirm && !delivered {
                    round.control(
                        at,
                        EngineEvent::Delivery(intent.attempt, DeliveryReport::NotSent),
                    );
                } else {
                    sent(&mut round, at, &intent);
                }
            } else {
                assert!(
                    !matches!(decision, EngineStep::Act(_)),
                    "{at}: {decision:?}"
                );
            }
        };
        let mut shop = RoundObservation::default();
        shop.power.workshop_title = Some("王国".into());
        shop.power.workshop_process = Some(false);
        shop.power.workshop_change = Some(true);
        step(0, PageId::Workshop, &shop, None);
        step(200, PageId::Workshop, &shop, None);
        step(
            800,
            PageId::Workshop,
            &shop,
            Some(ActionTag::WorkshopChange),
        );
        let mut choice = RoundObservation::default();
        choice.power.cards_ready = Some(true);
        // The recommendation changes the effect. The memory identity is fixed.
        choice.power.candidates[1].title = Some("王国".into());
        choice.power.candidates[1].recommended = Some(true);
        step(1000, PageId::MemoryReplacement, &choice, None);
        step(1200, PageId::MemoryReplacement, &choice, None);
        step(
            2400,
            PageId::MemoryReplacement,
            &choice,
            Some(ActionTag::SelectCard),
        );
        choice.power.selected_center = Some(646);
        choice.power.confirmation_ready = Some(true);
        step(
            3100,
            PageId::MemoryReplacement,
            &choice,
            Some(ActionTag::MemoryConfirm),
        );
        shop.power.workshop_title = None;
        step(3300, PageId::Workshop, &shop, None);
        step(3500, PageId::Workshop, &shop, None);
        shop.power.workshop_title = returned.map(Into::into);
        step(3600, PageId::Workshop, &shop, None);
        assert_eq!(round.goals.progress_rows()[0].remaining, Some(0));
        assert!(!round.goals.wants(GoalKind::Memory, None));
        assert_eq!(
            round
                .goals
                .target_receipt_count(GoalKind::Memory, &"单独费用".into()),
            1
        );
        let mut final_shop = RoundObservation::default();
        final_shop.route.floor = Some(FloorProgress::BeforeFinalBoss);
        round.on_frame(4100, frame(seq + 1, PageId::Shop, None), &final_shop);
        let step = round.on_frame(4300, frame(seq + 2, PageId::Shop, None), &final_shop);
        assert_eq!(
            step.engine,
            EngineStep::HoldForUser(PauseReason::S5QualifiedFinalShop),
            "{:?}",
            step.engine
        );
    }
}

#[test]
fn octopus_takeover_uses_verified_target_and_resumes_once() {
    use sugar_core::{GearSlot, reward_equipment::GearIdentity};

    let mut config = RoundConfig::default();
    config.octopus.pause_on_target = true;
    let target = || {
        vec![GoalTarget::collection(
            GoalKind::Gear(GearSlot::Weapon),
            "乱世之触",
            vec!["乱世之触".into()],
            1,
            true,
        )]
    };
    let mut unrelated = run(config.clone(), target());
    let mut view = RoundObservation::default();
    view.equipment.offer[0].identity = GearIdentity::Known;
    view.equipment.offer[0].slot = Some(GearSlot::Weapon);
    view.equipment.offer[0].name = Some("混沌之识".into());
    for seq in 1..=2 {
        assert!(!matches!(
            unrelated
                .on_frame(seq * 200, frame(seq, PageId::EquipmentOffer, None), &view)
                .engine,
            EngineStep::HoldForUser(PauseReason::OctopusTargetFound)
        ));
    }
    let mut round = run(config, target());
    view.equipment.offer[0].name = Some("乱世之触".into());
    round.on_frame(200, frame(1, PageId::EquipmentOffer, None), &view);
    assert_eq!(
        round
            .on_frame(400, frame(2, PageId::EquipmentOffer, None), &view)
            .engine,
        EngineStep::HoldForUser(PauseReason::OctopusTargetFound)
    );
    round.control(500, EngineEvent::Resume);
    assert!(!matches!(
        round
            .on_frame(1000, frame(3, PageId::EquipmentOffer, None), &view)
            .engine,
        EngineStep::HoldForUser(PauseReason::OctopusTargetFound)
    ));
}

#[test]
fn s5_takeover_requires_qualified_goals_and_a_verified_final_shop() {
    use FloorProgress::{First, Second};
    use Season::{S4, S5};
    use sugar_core::{
        GoalFact, GoalReceipt, PageVisit,
        route_map::{FloorProgress, RouteNode, SafetyArrival},
        seasons::Season,
    };
    for (season, floor, before_boss, first_boss, qualified, enabled, expected) in [
        (S5, Second, true, false, true, true, true),
        (S5, Second, true, false, true, false, false),
        (S5, First, true, true, true, true, false),
        (S5, Second, false, false, true, true, false),
        (S5, Second, true, false, false, true, false),
        (S4, Second, true, false, true, true, false),
    ] {
        let mut config = RoundConfig::default();
        config.season.season = season;
        config.season.s5.pause_qualified_final_shop = enabled;
        let mut round = run(config, vec![shop_card_goal()]);
        if qualified {
            round
                .goals
                .receive(GoalReceipt {
                    id: "target-card".into(),
                    confirmed: true,
                    actor: Some(GoalActor::Top),
                    fact: GoalFact::Card("拦截".into()),
                })
                .unwrap();
        }
        round.routes.map.progress = Some(floor);
        round.routes.map.next_safety = Some(SafetyArrival {
            kind: RouteNode::Shop,
            source_visit: PageVisit(1),
            source_sequence: 0,
            arrival: None,
            before_boss,
            first_boss,
            first_floor_end: false,
        });
        let view = RoundObservation::default();
        round.on_frame(200, frame(1, PageId::Shop, None), &view);
        let step = round
            .on_frame(400, frame(2, PageId::Shop, None), &view)
            .engine;
        assert_eq!(
            step == EngineStep::HoldForUser(PauseReason::S5QualifiedFinalShop),
            expected,
            "{season:?}, {floor:?}, {before_boss}, {qualified}: {step:?}"
        );
        if expected {
            round.control(500, EngineEvent::Resume);
            assert!(!matches!(
                round
                    .on_frame(1000, frame(3, PageId::Shop, None), &view)
                    .engine,
                EngineStep::HoldForUser(PauseReason::S5QualifiedFinalShop)
            ));
        } else if !qualified {
            round
                .goals
                .receive(GoalReceipt {
                    id: "target-bought-in-shop".into(),
                    confirmed: true,
                    actor: Some(GoalActor::Top),
                    fact: GoalFact::Card("拦截".into()),
                })
                .unwrap();
            assert_eq!(
                round
                    .on_frame(1000, frame(3, PageId::Shop, None), &view)
                    .engine,
                EngineStep::HoldForUser(PauseReason::S5QualifiedFinalShop)
            );
        }
    }
}

fn shop_card_goal() -> GoalTarget {
    GoalTarget::collection(GoalKind::Card, "商店卡牌目标", vec!["拦截".into()], 1, true)
}

fn first_shelf_action(round: &mut Round, view: &RoundObservation, first_seq: u64) -> ActionIntent {
    (first_seq..first_seq + 8)
        .find_map(|seq| {
            match round
                .on_frame(seq * 900, frame(seq, PageId::Shop, None), view)
                .engine
            {
                EngineStep::Act(intent) => Some(intent),
                EngineStep::Wait(_) => None,
                other => panic!("unexpected shop step: {other:?}"),
            }
        })
        .expect("shop should browse, refresh, or leave")
}

fn free_refresh_shelf() -> RoundObservation {
    let mut view = RoundObservation::default();
    view.route.shop.items = [ShopItem {
        category: Some(ShelfCategory::Other),
        margin: Some(ShelfMargin::Available),
        ..Default::default()
    }; 5];
    view.route.shop.refresh_available = Some(true);
    view.route.shop.refresh_price = Some(RefreshPrice::Free);
    view
}

#[test]
fn shop_checks_for_a_gear_upgrade_until_the_highest_priority_is_worn() {
    use sugar_core::{GearChoice, GearSlot, GoalFact, GoalReceipt};

    let slot = GearSlot::Weapon;
    let names = ["幻影匕首", "符文图样之锤", "混沌之识"];
    for (rank, ranked, shelf_offer, expect) in [
        (2, true, Some(names[0]), ActionTag::ShopOpen),
        (1, true, None, ActionTag::ShopRefresh),
        (0, true, None, ActionTag::LeaveShop),
        (0, false, None, ActionTag::LeaveShop),
    ] {
        let mut config = RoundConfig::default();
        config.routes.shop.enabled = true;
        let target = if ranked {
            GoalTarget::gear_priorities(
                slot,
                true,
                names
                    .iter()
                    .map(|name| GearChoice {
                        name: (*name).into(),
                        display_name: (*name).into(),
                        quality: None,
                    })
                    .collect(),
            )
            .unwrap()
        } else {
            GoalTarget::collection(
                GoalKind::Gear(slot),
                names[0],
                vec![names[0].into()],
                1,
                true,
            )
        };
        let mut round = run(config, vec![target]);
        assert!(
            round
                .goals
                .receive(GoalReceipt {
                    id: "worn-weapon".into(),
                    actor: Some(GoalActor::Top),
                    confirmed: true,
                    fact: GoalFact::Gear {
                        slot,
                        name: names[rank].into(),
                        quality: None,
                        unknown: false,
                    },
                })
                .unwrap()
        );
        assert_eq!(round.goals.gear_targets(slot).len(), rank);

        let mut view = free_refresh_shelf();
        if let Some(name) = shelf_offer {
            view.route.shop.items[0].category = Some(ShelfCategory::Gear);
            view.shop_item_names[0] = Some(name.into());
        }
        let action = first_shelf_action(&mut round, &view, 1);
        assert_eq!(action.action, expect, "owned rank {}", rank + 1);
        if rank == 0 {
            assert_eq!(
                action.input,
                InputCommand::Tap(LogicalPoint::new(1150, 674))
            );
        }
    }
}

#[test]
fn f041_s4_shop_opens_a_same_kind_donor_only_after_receiving_the_named_card() {
    use sugar_core::{
        season_s4::{DesireCard, DesireKind, DesireTarget},
        seasons::{Season, SeasonEvidence},
    };
    for (level, product, buy) in [
        (0, "感官过载", false),
        (1, "感官过载", true),
        (2, "盲目砍杀", false),
        (3, "感官过载", false),
    ] {
        let mut cfg = RoundConfig::default();
        let name = "战后分析";
        cfg.season.season = Season::S4;
        cfg.season.farming = true;
        cfg.season.s4.target = DesireTarget::Named {
            name: name.into(),
            kind: DesireKind::Explore,
        };
        cfg.recipient.enabled = true;
        cfg.recipient.desire_target = Some(name.into());
        cfg.routes.shop.enabled = true;
        cfg.routes.shop.desire_target = true;
        let mut round = run(
            cfg,
            vec![GoalTarget::collection(
                GoalKind::Desire,
                name,
                vec![name.into()],
                1,
                false,
            )],
        );
        for seq in 1..=2 {
            round.on_frame(
                seq * 900,
                frame(seq, PageId::Battle, None),
                &RoundObservation::default(),
            );
        }
        if level > 0 {
            let mut ev = SeasonEvidence::default();
            ev.s4.receipt = Some(DesireCard {
                name: Some(name.into()),
                kind: Some(DesireKind::Explore),
                level: Some(level),
                ..Default::default()
            });
            round
                .season
                .accept_paid_desire(&ev.s4, &round.config.season);
        }
        let mut view = free_refresh_shelf();
        view.route.shop.items[0].category = Some(ShelfCategory::Card);
        view.shop_item_names[0] = Some(product.into());
        let opened = first_shelf_action(&mut round, &view, 3);
        assert_eq!(
            opened.action == ActionTag::ShopOpen,
            buy,
            "level {level} {product}"
        );
        if !buy {
            continue;
        }
        sent(&mut round, 9100, &opened);
        let mut detail = RoundObservation::default();
        detail.recipient.desire_title = Some(product.into());
        detail.recipient.paid_ready = Some(true);
        detail.recipient.prior_page = Some(PageId::Shop);
        let card = |seq| frame(seq, PageId::CardRecipient, Some(2));
        let select = (11..=18)
            .find_map(|seq| {
                let step = round.on_frame(9700 + (seq - 11) * 150, card(seq), &detail);
                if let EngineStep::Act(a) = step.engine {
                    Some(a)
                } else {
                    None
                }
            })
            .expect("recipient");
        assert_eq!(select.action, ActionTag::SelectCard);
        sent(&mut round, 10800, &select);
        detail.recipient.selected = [Some(true), Some(false), Some(false)];
        let pay = tap(
            round.on_frame(11400, card(19), &detail).engine,
            ActionTag::PaidRewardConfirm,
        );
        sent(&mut round, 11410, &pay);
        let mut inherit = RoundObservation::default();
        inherit.season.s4.foreground_verified = true;
        inherit.season.s4.stage = Some(sugar_core::season_s4::DesireStage::Inherit);
        for (i, title) in [product, name].into_iter().enumerate() {
            inherit.season.s4.cards[i] = Some(DesireCard {
                name: Some(title.into()),
                kind: Some(DesireKind::Explore),
                level: Some(2),
                ..Default::default()
            });
        }
        let mut chosen = None;
        for seq in 20..=26 {
            if let EngineStep::Act(a) = round
                .on_frame(
                    11600 + (seq - 20) * 250,
                    frame(seq, PageId::DesireReward, None),
                    &inherit,
                )
                .engine
            {
                assert_eq!(a.action, ActionTag::DesireActor);
                chosen = Some(a.input);
                break;
            }
        }
        assert_eq!(chosen, Some(InputCommand::Tap(LogicalPoint::new(883, 369))));
    }
}

#[test]
fn s4_shop_only_browses_for_a_desire_base_still_needed_for_inheritance() {
    use sugar_core::{
        season_s4::{DesireCard, DesireKind, DesireTarget},
        seasons::{Season, SeasonEvidence},
    };

    for (base_worn, show_name, expect) in [
        (false, true, ActionTag::ShopOpen),
        (true, true, ActionTag::LeaveShop),
        (true, false, ActionTag::LeaveShop),
    ] {
        let mut config = RoundConfig::default();
        config.routes.shop.enabled = true;
        config.routes.shop.desire_target = true;
        config.recipient.desire_target = Some("黄金之巢".into());
        config.season.farming = true;
        config.season.season = Season::S4;
        config.season.s4.target = DesireTarget::Composition {
            name: "黄金之巢".into(),
            attributes: vec![DesireKind::Possession, DesireKind::Explore],
            base_first: true,
        };
        let target = GoalTarget::collection(
            GoalKind::Desire,
            "黄金之巢",
            vec!["黄金之巢".into()],
            1,
            true,
        );
        let mut round = run(config, vec![target]);
        for seq in 1..=2 {
            round.on_frame(
                seq * 900,
                frame(seq, PageId::Battle, None),
                &RoundObservation::default(),
            );
        }
        if base_worn {
            let mut evidence = SeasonEvidence::default();
            evidence.s4.receipt = Some(DesireCard {
                name: Some("黄金之巢".into()),
                kind: Some(DesireKind::Possession),
                level: Some(1),
                attributes: vec![DesireKind::Possession],
                ..Default::default()
            });
            round
                .season
                .accept_paid_desire(&evidence.s4, &round.config.season);
        }
        assert_eq!(
            round
                .season
                .desire_shop_target(&round.config.season)
                .is_some(),
            !base_worn
        );
        assert!(round.goals.wants(GoalKind::Desire, None));

        let mut view = free_refresh_shelf();
        view.route.shop.items[0].category = Some(ShelfCategory::Card);
        view.shop_item_names[0] = show_name.then(|| "黄金之巢".into());
        let action = first_shelf_action(&mut round, &view, 3);
        assert_eq!(
            action.action, expect,
            "base worn={base_worn}, name read={show_name}"
        );
        if base_worn {
            assert_eq!(
                action.input,
                InputCommand::Tap(LogicalPoint::new(1150, 674))
            );
        }
    }
}

#[test]
fn copy_actor_fallback_confirms_after_two_unanswered_confirmations() {
    let mut cfg = RoundConfig::default();
    cfg.cards.actor = Some(GoalActor::Middle);
    let mut round = run(cfg, Vec::new());
    let mut view = RoundObservation::default();
    view.cards.confirm_ready = Some(true);
    let mut selected = Vec::new();
    let mut confirms = 0;
    for (index, now) in (0..18_000).step_by(250).enumerate() {
        let frame = frame(index as u64 + 1, PageId::CharacterCopy, None);
        if let EngineStep::Act(intent) = round.on_frame(now, frame, &view).engine {
            let InputCommand::Tap(point) = intent.input else {
                panic!("unexpected copy action: {intent:?}");
            };
            if intent.action == ActionTag::SelectCard {
                selected.push(point.0[0]);
            } else {
                assert_eq!(intent.action, ActionTag::CopyActorConfirm);
                assert_eq!(point, LogicalPoint::new(1130, 669));
                assert!(intent.transaction.is_none());
                confirms += 1;
            }
            sent(&mut round, now + 1, &intent);
            if confirms == 3 {
                break;
            }
        }
    }
    assert_eq!(selected, [640, 640, 967]);
    assert_eq!(confirms, 3, "the alternate actor must have a confirmation");
}

#[test]
fn storage_retries_next_when_the_first_tap_does_not_change_the_page() {
    let mut round = run(RoundConfig::default(), Vec::new());
    round.entry.begin_new_run(0);
    let mut view = RoundObservation::default();
    view.common.storage.qualified = true;
    view.common.storage.cultivation_slot = 1;
    view.common.storage.removable = [Some(false), Some(true), Some(false)];
    let storage = |sequence| frame(sequence, PageId::StorageList, None);
    round.on_frame(100, storage(1), &view);
    let first = tap(
        round.on_frame(200, storage(2), &view).engine,
        ActionTag::StorageContinue,
    );
    sent(&mut round, 255, &first);
    assert!(matches!(
        round.on_frame(1000, storage(3), &view).engine,
        EngineStep::Wait(WaitReason::AwaitingEvidence)
    ));
    let retry = tap(
        round.on_frame(3300, storage(4), &view).engine,
        ActionTag::StorageContinue,
    );
    assert_eq!(retry.input, first.input);
    assert_ne!(retry.attempt, first.attempt);
    sent(&mut round, 3355, &retry);
    assert!(matches!(
        round.on_frame(6500, storage(5), &view).engine,
        EngineStep::Wait(_)
    ));
}

#[test]
fn storage_checks_unwanted_slots_before_continuing() {
    let mut round = run(RoundConfig::default(), Vec::new());
    round.entry.begin_new_run(0);
    let mut view = RoundObservation::default();
    view.common.storage.qualified = true;
    view.common.storage.cultivation_slot = 1;
    view.common.storage.removable = [Some(true); 3];
    let points = [
        LogicalPoint::new(427, 583),
        LogicalPoint::new(834, 583),
        LogicalPoint::new(1238, 583),
    ];
    view.common.storage.delete_points = points.map(Some);
    let storage = |sequence| frame(sequence, PageId::StorageList, None);
    round.on_frame(100, storage(1), &view);
    assert!(matches!(
        round.on_frame(200, storage(2), &view).engine,
        EngineStep::Wait(_)
    ));
    let first = tap(
        round.on_frame(650, storage(3), &view).engine,
        ActionTag::StorageDelete,
    );
    assert_eq!(first.input, InputCommand::Tap(points[0]));
    round.control(
        660,
        EngineEvent::Delivery(first.attempt, DeliveryReport::NotSent),
    );
    let retry = tap(
        round.on_frame(1400, storage(4), &view).engine,
        ActionTag::StorageDelete,
    );
    assert_eq!(retry.input, InputCommand::Tap(points[0]));
    round.control(
        1410,
        EngineEvent::Delivery(retry.attempt, DeliveryReport::DeliveryUnknown),
    );
    assert!(matches!(
        round.on_frame(2100, storage(5), &view).engine,
        EngineStep::Wait(_)
    ));

    view.common.storage.removable[0] = Some(false);
    assert!(matches!(
        round.on_frame(2300, storage(6), &view).engine,
        EngineStep::Wait(_)
    ));
    let last = tap(
        round.on_frame(2400, storage(7), &view).engine,
        ActionTag::StorageDelete,
    );
    assert_eq!(last.input, InputCommand::Tap(points[2]));
    sent(&mut round, 2410, &last);
    view.common.storage.removable[2] = Some(false);
    assert!(matches!(
        round.on_frame(3200, storage(8), &view).engine,
        EngineStep::Wait(_)
    ));
    tap(
        round.on_frame(3300, storage(9), &view).engine,
        ActionTag::StorageContinue,
    );
}

#[test]
fn storage_continue_requires_consecutive_fresh_absence() {
    let mut round = run(RoundConfig::default(), Vec::new());
    round.entry.begin_new_run(0);
    let mut view = storage_with_unwanted_slot();
    let storage = |sequence| frame(sequence, PageId::StorageList, None);
    round.on_frame(100, storage(1), &view);
    round.on_frame(200, storage(2), &view);
    let deletion = tap(
        round.on_frame(650, storage(3), &view).engine,
        ActionTag::StorageDelete,
    );
    round.control(
        660,
        EngineEvent::Delivery(deletion.attempt, DeliveryReport::DeliveryUnknown),
    );

    for (time, sequence, removable) in [
        (1450, 4, Some(false)),
        (1500, 4, Some(false)), // A repeated frame is not a second reading.
        (1570, 5, Some(true)),
        (1650, 6, Some(false)),
        (1750, 7, None),
        (1850, 8, Some(false)),
    ] {
        view.common.storage.removable[0] = removable;
        assert!(matches!(
            round.on_frame(time, storage(sequence), &view).engine,
            EngineStep::Wait(_)
        ));
    }
    assert!(matches!(
        round
            .on_frame(1950, FrameSnapshot::unknown(9, None), &view)
            .engine,
        EngineStep::Wait(_)
    ));
    assert!(matches!(
        round.on_frame(2050, storage(10), &view).engine,
        EngineStep::Wait(_)
    ));
    tap(
        round.on_frame(2150, storage(11), &view).engine,
        ActionTag::StorageContinue,
    );
}

fn storage_with_unwanted_slot() -> RoundObservation {
    let mut view = RoundObservation::default();
    view.common.storage.qualified = true;
    view.common.storage.cultivation_slot = 1;
    view.common.storage.removable = [Some(true), Some(true), Some(false)];
    view.common.storage.delete_points[0] = Some(LogicalPoint::new(427, 583));
    view
}

#[test]
fn storage_delete_has_a_bounded_fallback_for_an_unread_slot() {
    use sugar_core::{Engine, RunMode};

    for mode in [RunMode::Formal, RunMode::Debug] {
        let mut round = run(RoundConfig::default(), Vec::new());
        round.entry.begin_new_run(0);
        round.config.common.debug = mode == RunMode::Debug;
        round.engine = Engine::new(
            EngineConfig {
                mode,
                ..EngineConfig::default()
            },
            0,
        );
        let mut view = storage_with_unwanted_slot();
        let storage = |sequence| frame(sequence, PageId::StorageList, None);
        round.on_frame(100, storage(1), &view);
        round.on_frame(200, storage(2), &view);
        let first = tap(
            round.on_frame(650, storage(3), &view).engine,
            ActionTag::StorageDelete,
        );
        round.control(
            660,
            EngineEvent::Delivery(first.attempt, DeliveryReport::DeliveryUnknown),
        );
        let second = tap(
            round.on_frame(3750, storage(4), &view).engine,
            ActionTag::StorageDelete,
        );
        assert_eq!(first.input, second.input);
        round.control(
            3760,
            EngineEvent::Delivery(second.attempt, DeliveryReport::TimedOut),
        );

        view.common.storage.removable[0] = None;
        assert!(matches!(
            round.on_frame(4350, storage(5), &view).engine,
            EngineStep::Wait(_)
        ));
        let fallback = round.on_frame(6850, storage(6), &view).engine;
        if mode == RunMode::Formal {
            tap(fallback, ActionTag::StorageContinue);
        } else {
            assert_eq!(
                fallback,
                EngineStep::HoldForUser(PauseReason::ActionNeedsUser)
            );
        }
    }
}

#[test]
fn paid_card_cancelled_at_shop_needs_a_later_named_receipt_to_credit() {
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    let target =
        GoalTarget::collection(GoalKind::Card, "环绕之光", vec!["环绕之光".into()], 1, true);
    let mut round = run(cfg, vec![target]);
    let mut view = RoundObservation::default();
    view.recipient.prior_page = Some(PageId::Shop);
    view.recipient.shop = Some(RecipientShop::Card {
        planned: Some("环绕之光".into()),
    });
    view.recipient.card_title = Some("环绕之光".into());
    view.recipient.paid_ready = Some(true);
    let recipient = |sequence| frame(sequence, PageId::CardRecipient, Some(2));
    round.on_frame(100, recipient(1), &view);
    let select = tap(
        round.on_frame(200, recipient(2), &view).engine,
        ActionTag::SelectCard,
    );
    sent(&mut round, 210, &select);
    view.recipient.selected = [Some(true), Some(false), Some(false)];
    let buy = tap(
        round.on_frame(1100, recipient(3), &view).engine,
        ActionTag::PaidRewardConfirm,
    );
    assert_eq!(buy.input, InputCommand::Tap(LogicalPoint::new(730, 669)));
    sent(&mut round, 1110, &buy);
    let expired_input = round.on_frame(4_200, recipient(4), &view);
    assert!(expired_input.grants.is_empty());
    assert_eq!(round.engine.pending_attempt(), None);
    for seq in [5, 6] {
        let cancelled = round.on_frame(4_300 + seq, frame(seq, PageId::Shop, None), &view);
        assert!(cancelled.grants.is_empty());
    }
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 1);
    assert_eq!(round.engine.pending_attempt(), None);
    assert_eq!(round.engine.active_receipt_count(), 1);

    view.recipient.readback.notice_name = Some("环绕之光".into());
    let notice = |seq| frame(seq, PageId::Notice, None);
    assert!(round.on_frame(4500, notice(7), &view).grants.is_empty());
    let confirmed = round.on_frame(4600, notice(8), &view);
    assert!(matches!(confirmed.engine, EngineStep::Collected(receipt) if
            receipt.action == ActionTag::PaidRewardConfirm
                && Some(receipt.transaction) == buy.transaction));
    assert_eq!(confirmed.grants, vec![Ok(true)]);
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 0);
    assert!(round.on_frame(4700, notice(9), &view).grants.is_empty());
}

#[test]
fn concurrent_same_name_purchases_require_attribution_and_round_restart_clears_old_results() {
    use sugar_core::ReceiptEvidence;
    let target =
        GoalTarget::collection(GoalKind::Card, "环绕之光", vec!["环绕之光".into()], 2, true);
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    let mut round = run(cfg.clone(), vec![target]);
    let initial = round.goals.clone();
    let mut view = RoundObservation::default();
    view.recipient.prior_page = Some(PageId::Shop);
    view.recipient.shop = Some(RecipientShop::Card {
        planned: Some("环绕之光".into()),
    });
    view.recipient.card_title = Some("环绕之光".into());
    view.recipient.paid_ready = Some(true);
    let buy = |round: &mut Round, view: &mut RoundObservation, at, seq| {
        let detail = |sequence| frame(sequence, PageId::CardRecipient, Some(2));
        view.recipient.selected = [None; 3];
        round.on_frame(at, detail(seq), view);
        let select = tap(
            round.on_frame(at + 100, detail(seq + 1), view).engine,
            ActionTag::SelectCard,
        );
        sent(round, at + 110, &select);
        view.recipient.selected = [Some(true), Some(false), Some(false)];
        let paid = tap(
            round.on_frame(at + 1000, detail(seq + 2), view).engine,
            ActionTag::PaidRewardConfirm,
        );
        round.control(
            at + 1010,
            EngineEvent::Delivery(paid.attempt, DeliveryReport::DeliveryUnknown),
        );
        ReceiptEvidence {
            transaction: paid.transaction.unwrap(),
            action: paid.action,
        }
    };
    let first = buy(&mut round, &mut view, 100, 1);
    for seq in 4..=5 {
        round.on_frame(
            1_200 + seq,
            frame(seq, PageId::Shop, None),
            &RoundObservation::default(),
        );
    }
    let second = buy(&mut round, &mut view, 2_000, 6);
    assert_ne!(first, second);
    view.recipient.readback.notice_name = Some("环绕之光".into());
    let notice = |seq| frame(seq, PageId::Notice, None);
    for seq in 9..=10 {
        let ambiguous = round.on_frame(3_500 + seq, notice(seq), &view);
        assert!(ambiguous.grants.is_empty());
    }
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 2);
    let verified = round.on_frame(4_000, notice(11).with_receipt(first), &view);
    assert_eq!(verified.engine, EngineStep::Collected(first));
    assert_eq!(verified.grants, [Ok(true)]);
    assert!(round.on_frame(4_100, notice(12), &view).grants.is_empty());
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 1);

    round.restart_with_config(4_200, EngineConfig::default(), cfg, initial);
    for seq in 13..=14 {
        let old = round.on_frame(4_300 + seq, notice(seq).with_receipt(second), &view);
        assert!(old.grants.is_empty());
    }
    assert_eq!(round.engine.active_receipt_count(), 0);
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 2);

    // Expiring competing purchases is not proof of ownership. Exercise the
    // active input and two earlier checkouts watching for the same banner.
    view.recipient.readback.notice_name = None;
    for (at, start) in [(5_000, 15), (7_000, 20)] {
        buy(&mut round, &mut view, at, start);
        for offset in 3..=4 {
            round.on_frame(
                at + 1_200 + offset,
                frame(start + offset, PageId::Shop, None),
                &RoundObservation::default(),
            );
        }
    }
    let third = buy(&mut round, &mut view, 9_000, 25);
    assert_eq!(round.engine.active_receipt_count(), 3);
    view.recipient.readback.notice_name = Some("环绕之光".into());
    for (seq, time) in [(28, 10_500), (29, 10_750), (30, 18_250)] {
        assert!(round.on_frame(time, notice(seq), &view).grants.is_empty());
    }
    assert_eq!(round.engine.active_receipts().collect::<Vec<_>>(), [third]);
    let exact = round.on_frame(18_500, notice(31).with_receipt(third), &view);
    assert_eq!(exact.engine, EngineStep::Collected(third));
    assert_eq!(exact.grants, [Ok(true)]);
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 1);
}

#[test]
fn scoped_shop_refresh_returns_its_original_receipt() {
    let mut cfg = RoundConfig::default();
    cfg.routes.shop.enabled = true;
    cfg.routes.shop.neutral_target = true;
    let mut round = run(cfg, vec![shop_card_goal()]);
    let mut shop = RoundObservation::default();
    shop.route.shop.items = [ShopItem {
        category: Some(ShelfCategory::Other),
        margin: Some(ShelfMargin::Available),
        ..Default::default()
    }; 5];
    shop.route.shop.refresh_available = Some(true);
    shop.route.shop.refresh_price = Some(RefreshPrice::Paid);
    shop.route.shop.credits = Some(1000);
    round.on_frame(100, frame(1, PageId::Shop, None), &shop);
    round.on_frame(200, frame(2, PageId::Shop, None), &shop);
    let open = tap(
        round
            .on_frame(1000, frame(3, PageId::Shop, None), &shop)
            .engine,
        ActionTag::ShopRefresh,
    );
    sent(&mut round, 1020, &open);

    let mut modal = RoundObservation::default();
    let confirmation = |seq| frame(seq, PageId::Confirmation, Some(0));
    modal.common.modal.ocr_meaning = Some(ModalMeaning::PaidShopRefresh);
    modal.common.modal.ocr_confirm = Some(LogicalPoint::new(852, 455));
    round.on_frame(1770, confirmation(4), &modal);
    let decision = round.on_frame(1780, confirmation(5), &modal);
    let trace = decision.modal_decision.unwrap();
    assert_eq!(trace.source_page, Some(PageId::Shop));
    assert_eq!(trace.meaning, Some(ModalMeaning::PaidShopRefresh));
    let trigger = trace.trigger.unwrap();
    assert_eq!(trigger.attempt, open.attempt);
    assert!(trigger.sent && trigger.valid && trigger.shop_refresh);
    let checks = trace.shop.unwrap();
    assert!(checks.paid_refresh_pending && checks.refresh_trigger);
    assert_eq!(checks.credits_before, Some(1000));
    let confirmed = tap(decision.engine, ActionTag::ShopRefreshConfirm);
    sent(&mut round, 1790, &confirmed);
    round.on_frame(1900, frame(8, PageId::Shop, None), &shop);
    assert!(matches!(
        round
            .on_frame(2000, frame(9, PageId::Shop, None), &shop)
            .engine,
        EngineStep::Wait(_)
    ));
    assert!(round.routes.shop.payment_pending());
    shop.route.shop.credits = Some(950);
    assert!(matches!(
        round
            .on_frame(2100, frame(10, PageId::Shop, None), &shop)
            .engine,
        EngineStep::Wait(_)
    ));
    assert!(matches!(
        round
            .on_frame(2150, frame(10, PageId::Shop, None), &shop)
            .engine,
        EngineStep::Wait(WaitReason::StaleInput)
    ));
    assert!(
        matches!(round.on_frame(2200,frame(11,PageId::Shop,None),&shop).engine,
        EngineStep::Collected(receipt) if receipt.action==ActionTag::ShopRefreshConfirm && Some(receipt.transaction)==confirmed.transaction)
    );
    assert!(!round.routes.shop.payment_pending());
}

#[test]
fn dice_hourglass_never_passes_to_generic_confirmation() {
    let mut round = run(RoundConfig::default(), Vec::new());
    let mut evidence = RoundObservation::default();
    evidence.common.modal.hide_checked = Some(true);
    evidence.dice.stage = Some(DiceStage::InsufficientHourglass);
    evidence.dice.point = Some(LogicalPoint::new(421, 469));
    round.on_frame(100, frame(1, PageId::Confirmation, None), &evidence);
    let cancel = tap(
        round
            .on_frame(200, frame(2, PageId::Confirmation, None), &evidence)
            .engine,
        ActionTag::CrystalCancel,
    );
    assert_eq!(cancel.input, InputCommand::Tap(LogicalPoint::new(421, 469)));
    sent(&mut round, 210, &cancel);
    evidence.dice.stage = None;
    evidence.dice.point = None;
    for seq in 3..=6 {
        assert!(matches!(
            round
                .on_frame(
                    1000 + seq,
                    frame(seq, PageId::Confirmation, None),
                    &evidence
                )
                .engine,
            EngineStep::Wait(
                WaitReason::Confirming
                    | WaitReason::Idle
                    | WaitReason::AwaitingEvidence
                    | WaitReason::BlockedTransaction
                    | WaitReason::BackoffUntil(_)
            ) | EngineStep::HoldForUser(PauseReason::CrystalSpendGuard)
        ));
    }
}

#[test]
fn restarting_with_settings_cannot_clear_a_present_charge_dialog() {
    let mut round = run(RoundConfig::default(), Vec::new());
    let initial = round.goals.clone();
    let panel = |seq| frame(seq, PageId::Confirmation, Some(0));
    let mut evidence = RoundObservation {
        crystal_spend: Some(CrystalSpend::Cancel(LogicalPoint::new(448, 570))),
        ..RoundObservation::default()
    };
    round.on_frame(100, panel(1), &evidence);
    let cancel = tap(
        round.on_frame(200, panel(2), &evidence).engine,
        ActionTag::CrystalCancel,
    );
    round.control(
        220,
        EngineEvent::Delivery(cancel.attempt, DeliveryReport::NotSent),
    );

    round.restart_with_config(
        250,
        EngineConfig::default(),
        RoundConfig::default(),
        initial,
    );
    // The same fleeting dialog can lose its title OCR but still show the ordinary footer.
    evidence.crystal_spend = None;
    evidence.common.modal.ocr_confirm = Some(LogicalPoint::new(842, 570));
    assert!(matches!(
        round.on_frame(400, panel(3), &evidence).engine,
        EngineStep::Wait(_)
    ));
    // With the charge visible again it must still be cancelled, never confirmed.
    evidence.crystal_spend = Some(CrystalSpend::Cancel(LogicalPoint::new(448, 570)));
    round.on_frame(600, panel(4), &evidence);
    let retry = tap(
        round.on_frame(800, panel(5), &evidence).engine,
        ActionTag::CrystalCancel,
    );
    assert_eq!(retry.input, InputCommand::Tap([448, 570].into()));
}

#[test]
fn only_an_owned_free_card_skip_can_confirm_on_the_second_page() {
    for (source, report, expected) in [
        (None, DeliveryReport::Sent, [445, 455]),
        (Some(0), DeliveryReport::Sent, [843, 454]),
        (Some(1), DeliveryReport::DeliveryUnknown, [843, 454]),
        (Some(0), DeliveryReport::NotSent, [445, 455]),
        (Some(2), DeliveryReport::Sent, [445, 455]),
    ] {
        let mut round = run(RoundConfig::default(), Vec::new());
        let mut view = RoundObservation::default();
        if let Some(subtype) = source {
            round.on_frame(100, frame(1, PageId::CardRecipient, Some(subtype)), &view);
            let skip = tap(
                round
                    .on_frame(200, frame(2, PageId::CardRecipient, Some(subtype)), &view)
                    .engine,
                ActionTag::SkipReward,
            );
            round.control(210, EngineEvent::Delivery(skip.attempt, report));
        }
        view.common.modal.safe_cancel = Some(LogicalPoint::new(445, 455));
        round.on_frame(600, frame(3, PageId::Confirmation, None), &view);
        let decision = round.on_frame(750, frame(4, PageId::Confirmation, None), &view);
        let confirm = tap(decision.engine, ActionTag::DismissModal);
        assert_eq!(confirm.input, InputCommand::Tap(LogicalPoint(expected)));
        assert!(confirm.transaction.is_none());
        assert!(decision.grants.is_empty());
    }
}

#[test]
fn crystal_evidence_preempts_even_a_matching_shop_confirmation_owner() {
    let mut round = run(RoundConfig::default(), Vec::new());
    let mut view = RoundObservation {
        crystal_spend: Some(CrystalSpend::ConfirmOnly),
        ..RoundObservation::default()
    };
    view.common.modal.hide_checked = Some(true);
    view.common.modal.ocr_meaning = Some(ModalMeaning::Ordinary);
    view.common.modal.ocr_confirm = Some(LogicalPoint::new(852, 455));
    view.route.shop.refresh_modal = Some(sugar_core::route_shop::ShopRefreshModal::Paid(
        sugar_core::TransactionId(9),
    ));
    assert!(!matches!(
        round
            .on_frame(100, frame(1, PageId::Confirmation, None), &view)
            .engine,
        EngineStep::Act(_)
    ));
    assert!(matches!(
        round
            .on_frame(700, frame(2, PageId::Confirmation, None), &view)
            .engine,
        EngineStep::HoldForUser(PauseReason::CrystalSpendGuard) | EngineStep::Wait(_)
    ));
    assert!(matches!(
        round
            .on_frame(6200, frame(3, PageId::Confirmation, None), &view)
            .engine,
        EngineStep::HoldForUser(PauseReason::CrystalSpendGuard)
    ));
}

#[test]
fn desire_purchase_waits_for_a_named_page_59_receipt_and_shop_return() {
    use sugar_core::desire_shop::DesireShopStage;
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    cfg.recipient.desire_target = Some("自恋".into());
    let desired = GoalTarget::collection(GoalKind::Desire, "自恋", vec!["自恋".into()], 1, true);
    let mut round = run(cfg, vec![desired]);
    let mut view = RoundObservation::default();
    view.recipient.prior_page = Some(PageId::Shop);
    view.recipient.shop = Some(RecipientShop::Desire {
        planned: "自恋".into(),
    });
    view.recipient.desire_title = Some("自恋".into());
    view.recipient.paid_ready = Some(true);
    let card = |seq| frame(seq, PageId::CardRecipient, Some(2));
    round.on_frame(100, card(1), &view);
    let select = tap(
        round.on_frame(200, card(2), &view).engine,
        ActionTag::SelectCard,
    );
    sent(&mut round, 210, &select);
    view.recipient.selected = [Some(true), Some(false), Some(false)];
    let buy = tap(
        round.on_frame(1100, card(3), &view).engine,
        ActionTag::PaidRewardConfirm,
    );
    sent(&mut round, 1110, &buy);
    let released = round.on_frame(4_200, card(4), &view);
    assert!(released.grants.is_empty());
    assert_eq!(round.engine.pending_attempt(), None);
    assert_eq!(round.engine.active_receipt_count(), 1);
    view.desire_shop.stage = Some(DesireShopStage::Receipt);
    view.desire_shop.receipt_name = Some("自恋".into());
    view.desire_shop.close_ready = true;
    round.on_frame(4_300, frame(5, PageId::DesireReward, None), &view);
    let at_receipt = round.on_frame(4_400, frame(6, PageId::DesireReward, None), &view);
    assert!(
        matches!(at_receipt.engine,EngineStep::Collected(receipt) if receipt.action==ActionTag::PaidRewardConfirm)
    );
    assert!(at_receipt.grants.is_empty());
    let close = tap(
        round
            .on_frame(4_500, frame(7, PageId::DesireReward, None), &view)
            .engine,
        ActionTag::DesireReceiptClose,
    );
    sent(&mut round, 4_520, &close);
    round.on_frame(4_600, frame(8, PageId::Shop, None), &view);
    let claimed = round.on_frame(4_700, frame(9, PageId::Shop, None), &view);
    assert_eq!(claimed.grants, vec![Ok(true)]);
    assert_eq!(round.goals.item(GoalKind::Desire).unwrap().remaining(), 0);
}

#[test]
fn verified_meditation_modal_only_dispatches_the_owned_safety_action() {
    let mut cfg = RoundConfig::default();
    cfg.routes.safety.enabled = true;
    cfg.routes.safety.prefer_meditation = true;
    let mut round = run(cfg, Vec::new());
    let mut view = RoundObservation::default();
    view.route.safety.meditation_allowed = true;
    view.route.safety.shop_present = Some(false);
    round.on_frame(100, frame(1, PageId::Safety, None), &view);
    round.on_frame(200, frame(2, PageId::Safety, None), &view);
    let start = tap(
        round
            .on_frame(1100, frame(3, PageId::Safety, None), &view)
            .engine,
        ActionTag::SafetyMeditation,
    );
    sent(&mut round, 1110, &start);
    view.route.safety.meditation_dialog_verified = true;
    round.on_frame(1250, frame(4, PageId::NetworkDialog, Some(0)), &view);
    let confirm = tap(
        round
            .on_frame(1350, frame(5, PageId::NetworkDialog, Some(0)), &view)
            .engine,
        ActionTag::MeditationConfirm,
    );
    sent(&mut round, 1360, &confirm);
    round.on_frame(1500, frame(6, PageId::FlashList, Some(1)), &view);
    round.on_frame(1600, frame(7, PageId::FlashList, Some(1)), &view);
    assert!(!round.engine.owns_attempt(confirm.attempt));
}

#[test]
fn returning_from_meditation_keeps_the_current_safety_stage() {
    let mut cfg = RoundConfig::default();
    cfg.routes.safety.enabled = true;
    cfg.routes.safety.prefer_meditation = true;
    let mut round = run(cfg, Vec::new());
    let mut view = RoundObservation::default();
    view.route.safety.shop_present = Some(false);
    view.route.safety.meditation_allowed = true;
    view.route.safety.hp_at_or_below_half = Some(false);
    view.route.safety.rest_unavailable = Some(true);

    round.on_frame(100, frame(1, PageId::Safety, None), &view);
    round.on_frame(200, frame(2, PageId::Safety, None), &view);
    let start = tap(
        round
            .on_frame(1100, frame(3, PageId::Safety, None), &view)
            .engine,
        ActionTag::SafetyMeditation,
    );
    sent(&mut round, 1110, &start);
    view.route.safety.meditation_dialog_verified = true;
    round.on_frame(1250, frame(4, PageId::NetworkDialog, Some(0)), &view);
    let confirm = tap(
        round
            .on_frame(1350, frame(5, PageId::NetworkDialog, Some(0)), &view)
            .engine,
        ActionTag::MeditationConfirm,
    );
    sent(&mut round, 1360, &confirm);
    round.on_frame(1500, frame(6, PageId::FlashList, Some(1)), &view);
    round.on_frame(1600, frame(7, PageId::FlashList, Some(1)), &view);
    view.route.safety.shop_present = Some(true);
    round.on_frame(4500, frame(8, PageId::Safety, None), &view);
    let mut exit = false;
    for (sequence, at) in (9..15).zip((4600..6100).step_by(250)) {
        if let EngineStep::Act(intent) = round
            .on_frame(at, frame(sequence, PageId::Safety, None), &view)
            .engine
        {
            assert_eq!(intent.action, ActionTag::SafetySkip);
            exit = true;
            break;
        }
    }
    assert!(exit, "the same safety encounter should proceed to exit");
}

#[test]
fn preview_closure_retires_the_selection_only_and_keeps_meditation_pending() {
    use sugar_core::{ActionSpec, Completion, RuleDecision};
    for (page, tag, retires) in [
        (PageId::CopyList, ActionTag::PresetListSelect, true),
        (PageId::NetworkDialog, ActionTag::MeditationConfirm, false),
    ] {
        let mut round = run(RoundConfig::default(), Vec::new());
        let offer =
            ActionSpec::input(tag, [600, 350], Completion::Page(PageId::FlashList)).unwrap();
        round.engine.on_frame(100, frame(1, page, Some(0)), |_| {
            RuleDecision::Offer(offer.clone())
        });
        let original = tap(
            round
                .engine
                .on_frame(200, frame(2, page, Some(0)), |_| RuleDecision::Offer(offer)),
            tag,
        );
        sent(&mut round, 210, &original);
        let observation = RoundObservation::default();
        round.on_frame(300, frame(3, PageId::CardDetail, Some(2)), &observation);
        let close = tap(
            round
                .on_frame(400, frame(4, PageId::CardDetail, Some(2)), &observation)
                .engine,
            ActionTag::CloseCardDetail,
        );
        assert_eq!(round.engine.owns_attempt(original.attempt), !retires);
        sent(&mut round, 410, &close);
        round.on_frame(500, frame(5, PageId::FlashEffect, None), &observation);
        round.on_frame(600, frame(6, PageId::FlashEffect, None), &observation);
        assert!(!round.engine.owns_attempt(close.attempt));
        assert_eq!(round.engine.owns_attempt(original.attempt), !retires);
        if !retires {
            round.on_frame(700, frame(7, PageId::FlashList, Some(1)), &observation);
            round.on_frame(800, frame(8, PageId::FlashList, Some(1)), &observation);
            assert!(!round.engine.owns_attempt(original.attempt));
        }
    }
}

#[test]
fn verified_paid_cancel_rejects_the_same_offer_and_never_credits_it() {
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    let target =
        GoalTarget::collection(GoalKind::Card, "环绕之光", vec!["环绕之光".into()], 1, true);
    let mut round = run(cfg, vec![target]);
    let mut view = RoundObservation::default();
    view.recipient.card_title = Some("环绕之光".into());
    view.recipient.paid_ready = Some(true);
    view.recipient.prior_page = Some(PageId::Shop);
    view.recipient.shop = Some(RecipientShop::Card {
        planned: Some("环绕之光".into()),
    });
    let recipient = |seq| frame(seq, PageId::CardRecipient, Some(2));
    round.on_frame(100, recipient(1), &view);
    let select = tap(
        round.on_frame(200, recipient(2), &view).engine,
        ActionTag::SelectCard,
    );
    sent(&mut round, 210, &select);
    view.recipient.selected = [Some(true), Some(false), Some(false)];
    let purchase = tap(
        round.on_frame(1100, recipient(3), &view).engine,
        ActionTag::PaidRewardConfirm,
    );
    round.control(
        1110,
        EngineEvent::Delivery(purchase.attempt, DeliveryReport::DeliveryUnknown),
    );
    round.control(
        1150,
        EngineEvent::VerifiedCancel(purchase.transaction.unwrap()),
    );
    assert_eq!(round.engine.active_receipt_count(), 0);
    let mut rejected = false;
    for seq in [4, 5, 6] {
        let outcome = round.on_frame(3300 + seq, recipient(seq), &view);
        if let EngineStep::Act(action) = outcome.engine {
            assert_eq!(action.action, ActionTag::SkipReward);
            assert!(action.transaction.is_none());
            rejected = true;
            break;
        }
    }
    assert!(
        rejected,
        "manual cancellation should leave the current offer"
    );
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 1);
}

#[test]
fn e05_free_card_assignment_needs_the_right_card_and_a_reliable_result() {
    use sugar_core::{
        GoalFact,
        reward_handlers::{RecipientTarget, RecipientTitle},
    };
    for (event, title, report, named, earned) in [
        (false, "拦截", DeliveryReport::Sent, false, true),
        (false, "沉思", DeliveryReport::Sent, false, false),
        (false, "拦截", DeliveryReport::DeliveryUnknown, false, false),
        (true, "拦截", DeliveryReport::DeliveryUnknown, false, false),
        (true, "拦截", DeliveryReport::DeliveryUnknown, true, true),
        (true, "拦截", DeliveryReport::Sent, false, true),
    ] {
        let mut cfg = RoundConfig::default();
        cfg.recipient.enabled = true;
        let mut round = run(cfg, vec![shop_card_goal()]);
        let mut view = RoundObservation::default();
        let target = RecipientTarget::card(GoalActor::Top, vec![GoalFact::Card("拦截".into())]);
        if event {
            view.recipient.event_card =
                Some(target.with_title(RecipientTitle::EventCard("拦截".into())));
        } else {
            view.recipient.held_card = Some(target);
        }
        view.recipient.card_title = Some("拦截".into());
        view.recipient.free_ready = Some(true);
        let card = |seq| frame(seq, PageId::CardRecipient, Some(1));
        round.on_frame(100, card(1), &view);
        let actor = tap(
            round.on_frame(200, card(2), &view).engine,
            ActionTag::SelectCard,
        );
        sent(&mut round, 210, &actor);
        view.recipient.selected = [Some(true), Some(false), Some(false)];
        view.recipient.card_title = Some(title.into());
        let confirm = tap(
            round.on_frame(1100, card(3), &view).engine,
            ActionTag::FreeRewardConfirm,
        );
        round.control(1110, EngineEvent::Delivery(confirm.attempt, report));
        let mut result = RoundObservation::default();
        let page = if named {
            result.recipient.readback.notice_name = Some("拦截".into());
            PageId::Notice
        } else {
            PageId::Story
        };
        for i in 4..7 {
            round.on_frame(i * 400, frame(i, page, None), &result);
        }
        assert_eq!(
            round.goals.required_complete(),
            earned,
            "event={event} {title} {report:?} named={named}"
        );
        assert_eq!(
            round.goals.progress_known(GoalKind::Card),
            earned || title != "拦截"
        );
    }
}

#[test]
fn e05_another_card_cannot_resolve_an_unverified_assignment() {
    for second in ["沉思", "拦截"] {
        use sugar_core::{GoalFact, GoalStatus, reward_handlers::RecipientTarget};
        let mut cfg = RoundConfig::default();
        cfg.recipient.enabled = true;
        let goals =
            GoalTarget::cards(&[("拦截".into(), 1, true), (second.into(), 1, true)]).unwrap();
        let mut round = run(cfg, vec![goals]);
        for (start, name, delivery) in [
            (0, "拦截", DeliveryReport::DeliveryUnknown),
            (10, second, DeliveryReport::Sent),
        ] {
            let mut view = RoundObservation::default();
            view.recipient.held_card = Some(RecipientTarget::card(
                GoalActor::Top,
                vec![GoalFact::Card(name.into())],
            ));
            view.recipient.free_ready = Some(true);
            view.recipient.card_title = Some(name.into());
            for seq in start + 1..=start + 3 {
                let now = seq * 700;
                let step = round.on_frame(now, frame(seq, PageId::CardRecipient, Some(1)), &view);
                if let EngineStep::Act(a) = step.engine {
                    let report = match a.action {
                        ActionTag::SelectCard => {
                            view.recipient.selected[0] = Some(true);
                            DeliveryReport::Sent
                        }
                        ActionTag::FreeRewardConfirm => delivery,
                        _ => panic!("{:?}", a.action),
                    };
                    round.control(now + 1, EngineEvent::Delivery(a.attempt, report));
                }
            }
            for seq in start + 4..=start + 6 {
                round.on_frame(
                    seq * 700,
                    frame(seq, PageId::Story, None),
                    &RoundObservation::default(),
                );
            }
            assert_eq!(
                round
                    .goals
                    .target_receipt_count(GoalKind::Card, &name.into()),
                u32::from(delivery == DeliveryReport::Sent)
            );
            if second == "沉思" {
                let rows = round.goals.progress_rows();
                assert_eq!(rows[0].remaining, None);
                assert_eq!(rows[1].remaining, Some(u32::from(start == 0)));
            }
            assert_eq!(
                round.goals.status(),
                if start == 0 {
                    GoalStatus::Running
                } else {
                    GoalStatus::Unverified
                },
                "{name}"
            );
        }
    }
}

#[test]
fn sent_free_reward_can_retry_and_then_leave_without_a_receipt() {
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    let mut round = run(cfg, Vec::new());
    let mut view = RoundObservation::default();
    view.recipient.prior_page = Some(PageId::CardOffer);
    view.recipient.free_ready = Some(true);
    view.recipient.free_leave_ready = true;
    let card = |seq| frame(seq, PageId::CardRecipient, Some(1));
    round.on_frame(100, card(1), &view);
    let choose = tap(
        round.on_frame(200, card(2), &view).engine,
        ActionTag::SelectCard,
    );
    sent(&mut round, 210, &choose);
    view.recipient.selected = [Some(true), Some(false), Some(false)];
    let mut now = 1100;
    let mut seq = 3;
    for _ in 0..4 {
        let confirm = tap(
            round.on_frame(now, card(seq), &view).engine,
            ActionTag::FreeRewardConfirm,
        );
        sent(&mut round, now + 10, &confirm);
        now += 5100;
        seq += 1;
        assert!(round.on_frame(now, card(seq), &view).grants.is_empty());
        now += 100;
        seq += 1;
    }
    let retreat = round.on_frame(now, card(seq), &view);
    assert!(retreat.grants.is_empty());
    tap(retreat.engine, ActionTag::SkipReward);
}

#[test]
fn stale_shop_removal_request_does_not_own_an_unread_startup_modal() {
    use sugar_core::{PageVisit, RuleContext, RuleDecision};
    let mut cfg = RoundConfig::default();
    cfg.routes.shop.enabled = true;
    cfg.routes.shop.removal_allowed = true;
    let mut round = run(cfg, Vec::new());
    let mut observed = RoundObservation::default();
    observed.common.modal.hide_checked = Some(true);
    observed.common.modal.safe_cancel = Some(LogicalPoint::new(435, 454));
    let shop = RuleContext {
        frame: frame(1, PageId::Shop, None),
        visit: PageVisit(1),
        now_ms: 100,
        has_suspended: false,
    };
    assert!(matches!(
        round
            .routes
            .shop
            .decide(&shop, &round.config.routes.shop, &observed.route.shop),
        RuleDecision::Offer(_)
    ));
    assert!(round.routes.shop.removal_requested());
    round.on_frame(200, frame(2, PageId::Confirmation, Some(0)), &observed);
    let cancel = tap(
        round
            .on_frame(300, frame(3, PageId::Confirmation, Some(0)), &observed)
            .engine,
        ActionTag::DismissModal,
    );
    assert_eq!(cancel.input, InputCommand::Tap(LogicalPoint::new(435, 454)));
}

#[test]
fn a_recognized_removal_modal_still_requires_an_owner() {
    use sugar_core::reward_flow::RemovalModal;

    let mut round = run(RoundConfig::default(), Vec::new());
    let mut view = RoundObservation::default();
    view.common.modal.hide_checked = Some(true);
    view.common.modal.safe_cancel = Some(LogicalPoint::new(435, 454));
    view.common.modal.ocr_meaning = Some(ModalMeaning::Removal);
    view.cards.readback.removal_modal = Some(RemovalModal::Partial);
    round.on_frame(100, frame(1, PageId::Confirmation, Some(0)), &view);
    let cancel = tap(
        round
            .on_frame(200, frame(2, PageId::Confirmation, Some(0)), &view)
            .engine,
        ActionTag::DismissModal,
    );
    assert_eq!(cancel.input, InputCommand::Tap(LogicalPoint::new(435, 454)));
}

#[test]
fn missed_shop_removal_entry_does_not_block_free_refresh() {
    let mut cfg = RoundConfig::default();
    cfg.routes.shop.enabled = true;
    cfg.routes.shop.neutral_target = true;
    cfg.routes.shop.removal_allowed = true;
    let mut round = run(cfg, vec![shop_card_goal()]);
    let mut view = RoundObservation::default();
    view.route.shop.items = [ShopItem {
        category: Some(ShelfCategory::Other),
        margin: Some(ShelfMargin::Available),
        ..Default::default()
    }; 5];
    view.route.shop.refresh_available = Some(true);
    view.route.shop.refresh_price = Some(RefreshPrice::Free);
    round.on_frame(100, frame(1, PageId::Shop, None), &view);
    round.on_frame(200, frame(2, PageId::Shop, None), &view);
    for (sequence, time) in [(3, 1_000), (4, 6_000)] {
        let removal = tap(
            round
                .on_frame(time, frame(sequence, PageId::Shop, None), &view)
                .engine,
            ActionTag::Navigate,
        );
        assert_eq!(
            removal.input,
            InputCommand::Tap(LogicalPoint::new(890, 221))
        );
        assert!(round.routes.shop.removal_requested());
        sent(&mut round, time + 20, &removal);
    }
    let refresh = tap(
        round
            .on_frame(11_000, frame(5, PageId::Shop, None), &view)
            .engine,
        ActionTag::ShopRefresh,
    );
    assert_eq!(
        refresh.input,
        InputCommand::Tap(LogicalPoint::new(150, 674))
    );
    sent(&mut round, 11_020, &refresh);
    round.on_frame(11_750, frame(6, PageId::Confirmation, None), &view);
    let confirm = tap(
        round
            .on_frame(12_000, frame(7, PageId::Confirmation, None), &view)
            .engine,
        ActionTag::DismissModal,
    );
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(843, 454))
    );
    assert!(confirm.transaction.is_none());
}

#[test]
fn reaching_the_shop_removal_list_closes_the_entry_retry() {
    shop_after_empty_removal(false, false);
}

#[test]
fn remembered_empty_presets_skip_later_shops_before_opening_the_service() {
    shop_after_empty_removal(true, true);
}

fn shop_after_empty_removal(remember_empty: bool, next_shop: bool) {
    use sugar_core::reward_cards::DeckEvidence;

    let mut cfg = RoundConfig::default();
    cfg.routes.shop.enabled = true;
    cfg.routes.shop.neutral_target = true;
    cfg.routes.shop.removal_allowed = true;
    cfg.routes.shop.skip_removal_without_preset = remember_empty;
    cfg.cards.skip_after_no_removal_preset = remember_empty;
    let mut round = run(cfg, vec![shop_card_goal()]);
    let mut shop = RoundObservation::default();
    shop.route.shop.items = [ShopItem {
        category: Some(ShelfCategory::Other),
        ..Default::default()
    }; 5];
    shop.route.shop.refresh_price = Some(RefreshPrice::Free);
    shop.route.shop.refresh_available = Some(true);
    round.on_frame(100, frame(1, PageId::Shop, None), &shop);
    round.on_frame(200, frame(2, PageId::Shop, None), &shop);
    let open = tap(
        round
            .on_frame(1000, frame(3, PageId::Shop, None), &shop)
            .engine,
        ActionTag::Navigate,
    );
    sent(&mut round, 1020, &open);

    let mut empty = RoundObservation::default();
    empty.cards.deck = Some(DeckEvidence {
        bottom: true,
        loaded: Some(true),
        removal_required: Some(1),
        removal_selected: Some(0),
        ..Default::default()
    });
    empty.cards.skip_ready = Some(true);
    for (seq, now) in [(4, 1650), (5, 1800), (6, 2900)] {
        assert!(matches!(
            round
                .on_frame(now, frame(seq, PageId::Removal, None), &empty)
                .engine,
            EngineStep::Wait(_)
        ));
    }
    let skip = tap(
        round
            .on_frame(3500, frame(7, PageId::Removal, None), &empty)
            .engine,
        ActionTag::RemovalSafeSkip,
    );
    sent(&mut round, 3520, &skip);

    if next_shop {
        for (seq, now) in [(8, 4000), (9, 4150)] {
            round.on_frame(
                now,
                frame(seq, PageId::Route, None),
                &RoundObservation::default(),
            );
        }
    }
    round.on_frame(4800, frame(10, PageId::Shop, None), &shop);
    round.on_frame(5000, frame(11, PageId::Shop, None), &shop);
    let refresh = tap(
        round
            .on_frame(6000, frame(12, PageId::Shop, None), &shop)
            .engine,
        ActionTag::ShopRefresh,
    );
    assert_eq!(
        refresh.input,
        InputCommand::Tap(LogicalPoint::new(150, 674))
    );
}

fn selected_desire(name: &str, actor: GoalActor) -> (Round, RoundObservation) {
    use sugar_core::{
        season_s4::{DesireKind, DesireTarget},
        seasons::Season,
    };
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    cfg.season.season = Season::S4;
    cfg.season.farming = true;
    cfg.season.s4.actor = Some(actor);
    cfg.season.s4.target = DesireTarget::Named {
        name: name.into(),
        kind: DesireKind::Explore,
    };
    let mut round = run(
        cfg,
        vec![GoalTarget::collection(
            GoalKind::Desire,
            name,
            vec![name.into()],
            1,
            false,
        )],
    );
    let mut view = RoundObservation::default();
    view.recipient.prior_page = Some(PageId::Shop);
    view.recipient.shop = Some(RecipientShop::Desire {
        planned: name.into(),
    });
    view.recipient.desire_title = Some(name.into());
    view.recipient.paid_ready = Some(true);
    let card = |seq| frame(seq, PageId::CardRecipient, Some(2));
    round.on_frame(100, card(1), &view);
    let select = tap(
        round.on_frame(200, card(2), &view).engine,
        ActionTag::SelectCard,
    );
    sent(&mut round, 210, &select);
    view.recipient.selected = [Some(true), Some(false), Some(false)];
    (round, view)
}

#[test]
fn s4_desire_checkout_rechecks_the_desire_title_before_paying() {
    let name = "战后分析";
    let card = |seq| frame(seq, PageId::CardRecipient, Some(2));
    for (titles, expected) in [
        (&[Some("禁忌假说")][..], ActionTag::SkipReward),
        (&[None, Some(name)], ActionTag::PaidRewardConfirm),
        (&[Some("■"), Some("禁忌假说")], ActionTag::SkipReward),
        (&[None, None, None], ActionTag::SkipReward),
    ] {
        let (mut round, mut view) = selected_desire(name, GoalActor::Top);
        // Reading the general card crop cannot stand in for the desire title.
        view.recipient.card_title = Some(name.into());
        // The character was selected at 200 ms. Recheck either side of the deadline.
        for (i, title) in titles.iter().enumerate() {
            let now = [1100, 2199, 2200][i];
            view.recipient.desire_title = title.map(Into::into);
            let step = round.on_frame(now, card(3 + i as u64), &view);
            assert!(step.grants.is_empty());
            if i + 1 < titles.len() {
                assert!(matches!(step.engine, EngineStep::Wait(_)));
                continue;
            }
            let action = tap(step.engine, expected);
            assert_eq!(
                action.transaction.is_some(),
                expected == ActionTag::PaidRewardConfirm
            );
            sent(&mut round, now + 1, &action);
        }
        if expected == ActionTag::SkipReward {
            // A stale checkout echo must not re-arm the cancelled visit.
            view.recipient.desire_title = Some(name.into());
            for seq in 6..=8 {
                let echo = round.on_frame(400 * seq, card(seq), &view);
                assert!(
                    !matches!(echo.engine, EngineStep::Act(intent) if intent.action == ActionTag::PaidRewardConfirm)
                );
            }
        }
    }
}

#[test]
fn s4_receipt_has_its_own_recheck_window_after_slow_inheritance() {
    use sugar_core::season_s4::{DesireCard, DesireKind, DesireStage};
    let name = "战后分析";
    for arrives in [true, false] {
        let (mut round, view) = selected_desire(name, GoalActor::Top);
        let pay = tap(
            round
                .on_frame(1100, frame(3, PageId::CardRecipient, Some(2)), &view)
                .engine,
            ActionTag::PaidRewardConfirm,
        );
        sent(&mut round, 1110, &pay);
        let page = |seq| frame(seq, PageId::DesireReward, None);
        let card = DesireCard {
            name: Some(name.into()),
            kind: Some(DesireKind::Explore),
            ..Default::default()
        };
        let mut inherit = RoundObservation::default();
        inherit.season.s4.foreground_verified = true;
        inherit.season.s4.stage = Some(DesireStage::Inherit);
        inherit.season.s4.cards[0] = Some(card.clone());
        round.on_frame(1200, page(4), &inherit);
        assert!(matches!(
            round.on_frame(1350, page(5), &inherit).engine,
            EngineStep::Collected(_)
        ));
        let select = tap(
            round.on_frame(1500, page(6), &inherit).engine,
            ActionTag::DesireActor,
        );
        sent(&mut round, 1510, &select);
        inherit.season.s4.highlighted = [Some(true), Some(false), None];
        inherit.season.s4.confirm_ready = Some(true);
        let confirm = tap(
            round.on_frame(2400, page(7), &inherit).engine,
            ActionTag::DesireConfirm,
        );
        sent(&mut round, 2410, &confirm);
        let mut receipt = RoundObservation::default();
        receipt.season.s4.foreground_verified = true;
        receipt.season.s4.stage = Some(DesireStage::Receipt);
        receipt.season.s4.close_ready = true;
        receipt.season.s4.receipt = Some(card);
        for (seq, now) in [(8, 4000), (9, 4200), (10, 4400)] {
            let step = round.on_frame(now, page(seq), &receipt);
            assert!(
                !matches!(step.engine, EngineStep::Act(_)),
                "{now}: {:?}",
                step.engine
            );
            assert!(step.grants.is_empty());
        }
        if arrives {
            receipt.season.s4.receipt.as_mut().unwrap().level = Some(3);
        } else {
            assert!(matches!(
                round.on_frame(6199, page(11), &receipt).engine,
                EngineStep::Wait(_)
            ));
        }
        let now = if arrives { 4650 } else { 6200 };
        let close = tap(
            round.on_frame(now, page(12), &receipt).engine,
            ActionTag::DesireReceiptClose,
        );
        sent(&mut round, now + 10, &close);
        for seq in 13..=15 {
            round.on_frame(
                now + 200 * (seq - 12),
                frame(seq, PageId::Shop, None),
                &RoundObservation::default(),
            );
        }
        assert_eq!(
            round
                .goals
                .target_receipt_count(GoalKind::Desire, &name.into()),
            u32::from(arrives)
        );
        assert_eq!(
            round
                .season
                .desire_shop_target(&round.config.season)
                .is_none(),
            arrives
        );
    }
}

#[test]
fn named_s4_shop_uses_confirmed_level_and_withdraws_route_weight_only_on_return() {
    use sugar_core::{
        PageVisit, RuleContext,
        route_handlers::RouteObservation,
        season_s4::{DesireCard, DesireKind, DesireStage},
    };
    let name = "战后分析";
    use GoalActor::{Middle, Top};
    for (level, seen, actor, cancel, complete) in [
        (Some(3), name, Top, false, true),
        (Some(2), name, Top, false, false),
        (Some(3), "禁忌假说", Top, false, false),
        (Some(3), name, Middle, false, false),
        (Some(3), name, Top, true, false),
        (None, name, Top, false, false),
    ] {
        let (mut round, view) = selected_desire(name, actor);
        let card = |seq| frame(seq, PageId::CardRecipient, Some(2));
        let pay = tap(
            round.on_frame(1100, card(3), &view).engine,
            ActionTag::PaidRewardConfirm,
        );
        sent(&mut round, 1110, &pay);
        let mut receipt = RoundObservation::default();
        receipt.season.s4.foreground_verified = true;
        receipt.season.s4.stage = Some(DesireStage::Receipt);
        receipt.season.s4.close_ready = true;
        receipt.season.s4.receipt = Some(DesireCard {
            name: Some(seen.into()),
            kind: Some(DesireKind::Explore),
            level,
            ..Default::default()
        });
        if !cancel {
            let mut closed = false;
            for seq in 4..=15 {
                // The level glyph may trail the name by a frame.
                receipt.season.s4.receipt.as_mut().unwrap().level =
                    if seq < 7 { None } else { level };
                let now = 1200 + 250 * (seq - 4);
                let step = round.on_frame(now, frame(seq, PageId::Notice, None), &receipt);
                assert!(step.grants.is_empty());
                if let EngineStep::Act(action) = step.engine {
                    assert_eq!(action.action, ActionTag::DesireReceiptClose);
                    sent(&mut round, now + 1, &action);
                    let echo =
                        round.on_frame(now + 120, frame(seq + 1, PageId::Notice, None), &receipt);
                    assert!(echo.grants.is_empty());
                    closed = true;
                    break;
                }
            }
            assert!(closed);
        }
        assert!(
            round
                .season
                .desire_shop_target(&round.config.season)
                .is_some()
        );
        for seq in 16..=18 {
            round.on_frame(
                seq * 300,
                frame(seq + 1, PageId::Shop, None),
                &RoundObservation::default(),
            );
        }
        assert_eq!(
            round
                .goals
                .target_receipt_count(GoalKind::Desire, &name.into()),
            u32::from(complete)
        );
        assert_eq!(
            round
                .season
                .desire_shop_target(&round.config.season)
                .is_none(),
            complete
        );
        let mut route = RouteObservation::default();
        round.season.configure_route(
            &RuleContext {
                frame: frame(19, PageId::Route, None),
                visit: PageVisit(4),
                now_ms: 6000,
                has_suspended: false,
            },
            &round.config.season,
            &Default::default(),
            &round.goals,
            &mut round.config.routes,
            &mut route,
        );
        assert_eq!(
            route
                .map_signals
                .reward_weights
                .is_some_and(|w| w.desire > 0.),
            !complete
        );
    }
}

fn manifest_back_sequence(
    sent_before_change: usize,
    destination: Option<PageId>,
    can_refresh: bool,
) {
    use sugar_core::season_s4::{DesireCard, DesireKind, DesireStage, DesireTarget};
    use sugar_core::seasons::Season;
    let mut cfg = RoundConfig::default();
    cfg.season.season = Season::S4;
    cfg.season.farming = true;
    cfg.season.s4.actor = Some(GoalActor::Top);
    cfg.season.s4.target = DesireTarget::Types(vec![DesireKind::Possession]);
    let mut round = run(cfg, vec![]);
    let mut board = RoundObservation::default();
    let s4 = &mut board.season.s4;
    s4.stage = Some(DesireStage::Manifest);
    s4.cards = ["服从烙印", "统统归我", "黄金之巢"].map(|name| {
        Some(DesireCard {
            name: Some(name.into()),
            kind: Some(if name == "服从烙印" {
                DesireKind::Control
            } else {
                DesireKind::Possession
            }),
            ..Default::default()
        })
    });
    let mut selected = board.clone();
    selected.season.s4.highlighted = [Some(false), Some(true), Some(false)];
    selected.season.s4.confirm_ready = Some(true);
    let mut blocked = RoundObservation::default();
    let s4 = &mut blocked.season.s4;
    s4.stage = Some(DesireStage::Offer);
    s4.cards[0] = board.season.s4.cards[1].clone();
    s4.actor_available = [Some(false), Some(false), Some(true)];
    s4.actor_selected = s4.actor_available;
    s4.back_ready = true;
    s4.skip_ready = true;
    s4.refresh[0].available = Some(can_refresh);
    s4.refresh[0].counter = Some(sugar_core::BoardFingerprint(123));
    let other = RoundObservation::default();
    let mut actions = Vec::new();
    let mut returns = 0;
    for seq in 1..=42 {
        let mut page = PageId::DesireReward;
        let view = match actions.len() {
            0 => &board,
            1 => &selected,
            _ if returns < sent_before_change => &blocked,
            _ => match destination {
                Some(PageId::DesireReward) => &board,
                Some(next) => {
                    page = next;
                    &other
                }
                None => &blocked,
            },
        };
        let at = seq * 250;
        let mut snapshot = frame(seq, page, None);
        snapshot.board = view.season.s4.source_board();
        match round.on_frame(at, snapshot, view).engine {
            EngineStep::Act(intent) => {
                sent(&mut round, at + 1, &intent);
                actions.push((intent.action, intent.input));
                if intent.action == ActionTag::DesireReturn {
                    returns += 1;
                } else if actions.len() > 2 {
                    break;
                }
            }
            EngineStep::Wait(_) => {}
            step => panic!("unexpected {step:?}, actions {actions:?}"),
        }
    }
    let mut expected = vec![
        (ActionTag::DesireActor, [650, 339]),
        (ActionTag::DesireConfirm, [1130, 669]),
    ];
    expected.extend(vec![
        (ActionTag::DesireReturn, [100, 669]);
        sent_before_change
    ]);
    match destination {
        Some(PageId::DesireReward) => expected.push((ActionTag::DesireActor, [1000, 339])),
        Some(_) => {}
        None if can_refresh => expected.push((ActionTag::Navigate, [660, 670])),
        None => expected.push((ActionTag::DesireLeave, [915, 669])),
    }
    assert_eq!(
        actions,
        expected
            .into_iter()
            .map(|(tag, point)| (tag, InputCommand::Tap(LogicalPoint(point))))
            .collect::<Vec<_>>()
    );
}

#[test]
fn manifest_back_returns_to_the_other_material() {
    manifest_back_sequence(1, Some(PageId::DesireReward), false);
}
#[test]
fn manifest_back_retries_one_swallowed_tap() {
    manifest_back_sequence(2, Some(PageId::DesireReward), false);
}
#[test]
fn manifest_back_exhaustion_uses_refresh_or_skip() {
    for can_refresh in [false, true] {
        manifest_back_sequence(2, None, can_refresh);
    }
}
#[test]
fn manifest_back_does_not_follow_a_page_change() {
    manifest_back_sequence(1, Some(PageId::Route), false);
}

#[test]
fn e05_free_desire_keeps_unread_levels_separate_from_a_verified_miss() {
    use sugar_core::season_s4::{DesireCard, DesireKind, DesireStage, DesireTarget};
    use sugar_core::seasons::Season;
    for level in [Some(2), Some(3), None] {
        let name = "战后分析";
        let mut cfg = RoundConfig::default();
        cfg.season.season = Season::S4;
        cfg.season.farming = true;
        cfg.season.s4.actor = Some(GoalActor::Top);
        cfg.season.s4.target = DesireTarget::Named {
            name: name.into(),
            kind: DesireKind::Explore,
        };
        let mut round = run(
            cfg,
            vec![GoalTarget::collection(
                GoalKind::Desire,
                name,
                vec![name.into()],
                1,
                true,
            )],
        );
        let mut view = RoundObservation::default();
        let card = DesireCard {
            name: Some(name.into()),
            kind: Some(DesireKind::Explore),
            level,
            ..Default::default()
        };
        view.season.s4.stage = Some(DesireStage::Offer);
        view.season.s4.actor_available = [Some(true); 3];
        view.season.s4.actor_selected = [Some(true), Some(false), Some(false)];
        view.season.s4.cards[0] = Some(card.clone());
        view.season.s4.confirm_ready = Some(true);
        let page = |seq| frame(seq, PageId::DesireReward, None);
        round.on_frame(100, page(1), &view);
        let confirm = tap(
            round.on_frame(200, page(2), &view).engine,
            ActionTag::DesireConfirm,
        );
        sent(&mut round, 210, &confirm);
        view.season.s4.stage = Some(DesireStage::Receipt);
        view.season.s4.receipt = Some(card);
        view.season.s4.close_ready = true;
        let mut taps = 0;
        // A confirmed level-three receipt may survive two ineffective taps.
        let expected = if level == Some(3) { 3 } else { 1 };
        let mut seq = 2;
        let mut last_tap = 0;
        while seq < 100 && taps < expected {
            seq += 1;
            let now = seq * 100;
            if let EngineStep::Act(action) = round.on_frame(now, page(seq), &view).engine {
                assert_eq!(action.action, ActionTag::DesireReceiptClose);
                assert!(last_tap == 0 || now - last_tap >= 1500);
                last_tap = now;
                sent(&mut round, now + 1, &action);
                taps += 1;
            }
        }
        assert_eq!(taps, expected);
        let mut receipts = 0;
        for i in seq + 1..=seq + 4 {
            let step = round.on_frame(
                i * 100,
                frame(i, PageId::Route, None),
                &RoundObservation::default(),
            );
            receipts += usize::from(matches!(step.engine, EngineStep::Collected(_)));
        }
        assert_eq!(receipts, 1);
        assert_eq!(
            round.goals.required_complete(),
            level == Some(3),
            "{level:?}"
        );
        assert_eq!(
            round.goals.progress_known(GoalKind::Desire),
            level.is_some(),
            "{level:?}"
        );
    }
}

#[test]
fn typed_s4_paid_receipt_requires_matching_composition_and_shop_return() {
    use sugar_core::season_s4::{DesireCard, DesireKind, DesireStage, DesireTarget};
    use sugar_core::seasons::Season;

    let name = "自恋";
    use DesireKind::{Explore, Survival};
    for (attributes, late, retry, matching) in [
        (vec![], true, false, false),
        (vec![Survival, Survival], false, false, false),
        (vec![Survival, Explore], false, false, true),
        (vec![Survival, Explore], true, false, true),
        (vec![Survival, Explore], false, true, true),
        (vec![Survival, Survival], false, true, false),
    ] {
        let mut cfg = RoundConfig::default();
        cfg.recipient.enabled = true;
        cfg.season.season = Season::S4;
        cfg.season.farming = true;
        cfg.season.s4.target = DesireTarget::Composition {
            name: name.into(),
            attributes: vec![DesireKind::Survival, DesireKind::Explore],
            base_first: true,
        };
        let desired = GoalTarget::collection(GoalKind::Desire, name, vec![name.into()], 1, true);
        let mut round = run(cfg, vec![desired]);
        let mut view = RoundObservation::default();
        view.recipient.prior_page = Some(PageId::Shop);
        view.recipient.shop = Some(RecipientShop::Desire {
            planned: name.into(),
        });
        view.recipient.desire_title = Some(name.into());
        view.recipient.paid_ready = Some(true);
        let recipient = |seq| frame(seq, PageId::CardRecipient, Some(2));
        round.on_frame(100, recipient(1), &view);
        let select = tap(
            round.on_frame(200, recipient(2), &view).engine,
            ActionTag::SelectCard,
        );
        sent(&mut round, 210, &select);
        view.recipient.selected = [Some(true), Some(false), Some(false)];
        let buy = tap(
            round.on_frame(1100, recipient(3), &view).engine,
            ActionTag::PaidRewardConfirm,
        );
        sent(&mut round, 1110, &buy);

        let mut receipt = RoundObservation::default();
        receipt.season.s4.foreground_verified = true;
        receipt.season.s4.stage = Some(DesireStage::Receipt);
        receipt.season.s4.close_ready = true;
        receipt.season.s4.receipt = Some(DesireCard {
            name: Some(name.into()),
            kind: Some(DesireKind::Survival),
            level: Some(2),
            attributes: if late { vec![] } else { attributes.clone() },
            ..DesireCard::default()
        });
        // The M1 reader can classify a receipt as a generic notice.
        let raw_receipt = |seq| frame(seq, PageId::Notice, None);
        round.on_frame(1200, raw_receipt(4), &receipt);
        let intermediate = round.on_frame(1300, raw_receipt(5), &receipt);
        assert!(matches!(intermediate.engine, EngineStep::Collected(token)
                   if Some(token.transaction) == buy.transaction));
        assert!(intermediate.grants.is_empty());
        let mut now = 1450;
        let mut seq = 6;
        if late {
            assert!(matches!(
                round.on_frame(now, raw_receipt(seq), &receipt).engine,
                EngineStep::Wait(_)
            ));
            now += if matching { 250 } else { 2100 };
            seq += 1;
            receipt.season.s4.receipt.as_mut().unwrap().attributes = attributes;
        }
        let close = tap(
            round.on_frame(now, raw_receipt(seq), &receipt).engine,
            ActionTag::DesireReceiptClose,
        );
        sent(&mut round, now + 20, &close);
        if retry {
            let partial = receipt.season.s4.receipt.as_mut().unwrap();
            partial.level = None;
            partial.attributes.clear();
            seq += 1;
            let expired = round.on_frame(now + 1600, raw_receipt(seq), &receipt);
            assert!(matches!(expired.engine, EngineStep::Wait(_)));
            now += 2100;
            seq += 1;
            let step = round.on_frame(now, raw_receipt(seq), &receipt);
            assert!(step.grants.is_empty());
            let again = tap(step.engine, ActionTag::DesireReceiptClose);
            sent(&mut round, now + 20, &again);
            assert_eq!(round.goals.item(GoalKind::Desire).unwrap().remaining(), 1);
        }
        let shop = RoundObservation::default();
        let first = round.on_frame(now + 50, frame(seq + 1, PageId::Shop, None), &shop);
        assert!(first.grants.is_empty());
        let collected = round.on_frame(now + 150, frame(seq + 2, PageId::Shop, None), &shop);
        assert_eq!(collected.grants.len(), usize::from(matching));
        assert_eq!(
            round.goals.progress_known(GoalKind::Desire),
            matching || !late
        );
        assert_eq!(
            round.goals.item(GoalKind::Desire).unwrap().remaining(),
            u32::from(!matching)
        );
        assert_eq!(
            round
                .season
                .s4
                .targets(&round.config.season.s4.target)
                .is_empty(),
            matching
        );
    }
}

#[test]
fn confirmed_s3_goal_pause_is_not_a_request_to_press_back() {
    let mut cfg = RoundConfig::default();
    cfg.season.season = sugar_core::seasons::Season::S3;
    cfg.season.farming = true;
    cfg.season.s3.pause_after_qualified = true;
    let mut r = run(
        cfg,
        vec![GoalTarget::collection(
            GoalKind::Mask,
            "面具",
            vec!["面具".into()],
            1,
            true,
        )],
    );
    assert!(
        r.goals
            .receive(sugar_core::GoalReceipt {
                id: "mask".into(),
                confirmed: true,
                actor: Some(GoalActor::Top),
                fact: sugar_core::GoalFact::Mask("面具".into())
            })
            .unwrap()
    );
    let mut obs = RoundObservation::default();
    obs.season.s3.progress_known = true;
    let step = |r: &mut Round, seq| {
        r.on_frame(seq * 250, frame(seq, PageId::Route, None), &obs)
            .engine
    };
    step(&mut r, 1);
    let actual = step(&mut r, 2);
    assert_eq!(actual, EngineStep::HoldForUser(PauseReason::S3Qualified));
    r.control(520, EngineEvent::Resume);
    for seq in 3..=12 {
        assert!(!matches!(step(&mut r, seq), EngineStep::HoldForUser(_)));
    }
}

#[test]
fn recipient_exhaustion_never_guesses_a_hidden_skip_or_leaves_before_feedback() {
    for (selected, late, mandatory) in [
        (true, false, false),
        (true, false, true),
        (false, false, false),
        (false, true, false),
    ] {
        let mut cfg = RoundConfig::default();
        cfg.recipient.enabled = true;
        let mut round = run(cfg, vec![]);
        let mut obs = RoundObservation::default();
        obs.recipient.prior_page = Some(PageId::CardOffer);
        obs.recipient.free_ready = Some(true);
        obs.recipient.mandatory = mandatory;
        let mut attempts = 0;
        let mut confirms = 0;
        let mut finished = false;
        for seq in 1..=90 {
            let now = seq * 250;
            obs.recipient.selected = [
                Some(selected || late && now >= 4250),
                Some(false),
                Some(false),
            ];
            let out = round.on_frame(
                now,
                frame(
                    seq,
                    PageId::CardRecipient,
                    Some(if mandatory { 0 } else { 1 }),
                ),
                &obs,
            );
            assert!(out.grants.is_empty());
            match out.engine {
                EngineStep::Wait(_) => continue,
                EngineStep::Act(intent) => {
                    match intent.action {
                        ActionTag::SelectCard => attempts += 1,
                        ActionTag::FreeRewardConfirm => {
                            confirms += 1;
                            if late {
                                finished = true;
                                break;
                            }
                        }
                        ActionTag::RecoveryBack => {
                            assert!(!late);
                            assert_eq!(confirms, if selected { 4 } else { 0 });
                            finished = true;
                            break;
                        }
                        _ => panic!("unexpected {intent:?}"),
                    }
                    sent(&mut round, now + 1, &intent);
                }
                step => panic!("{step:?}"),
            }
        }
        assert!(
            finished,
            "no exit after {attempts} selections and {confirms} confirmations, mandatory={mandatory}"
        );
        assert_eq!(attempts, if selected { 1 } else { 2 });
    }
}

#[test]
fn a_desire_checkout_only_awaits_its_dedicated_receipt_not_an_unrelated_notice() {
    let (mut round, view) = selected_desire("战后分析", GoalActor::Top);
    let pay = tap(
        round
            .on_frame(1000, frame(3, PageId::CardRecipient, Some(2)), &view)
            .engine,
        ActionTag::PaidRewardConfirm,
    );
    sent(&mut round, 1010, &pay);
    let empty = RoundObservation::default();
    let notice = |seq| frame(seq, PageId::Notice, Some(0));
    for (seq, now) in [(4, 1150), (5, 1350), (6, 1700)] {
        let row = round.on_frame(now, notice(seq), &empty);
        assert!(row.grants.is_empty());
        assert!(matches!(row.engine, EngineStep::Wait(_)));
    }
    let close = round.on_frame(2250, notice(7), &empty);
    assert!(close.grants.is_empty());
    assert!(round.goals.wants(GoalKind::Desire, None));
    let intent = tap(close.engine, ActionTag::CloseNotice);
    sent(&mut round, 2251, &intent);
    assert_eq!(round.engine.active_receipt_count(), 1);
    let mut receipt = view;
    receipt.desire_shop.stage = Some(sugar_core::desire_shop::DesireShopStage::Receipt);
    receipt.desire_shop.receipt_name = Some("战后分析".into());
    receipt.desire_shop.close_ready = true;
    round.on_frame(2450, frame(8, PageId::DesireReward, None), &receipt);
    let result = round.on_frame(2650, frame(9, PageId::DesireReward, None), &receipt);
    assert!(
        matches!(result.engine,EngineStep::Collected(token) if token.action==ActionTag::PaidRewardConfirm),
        "{:?}",
        result.engine
    );
    assert!(result.grants.is_empty());
}

#[test]
fn destiny_uses_visible_cards_in_their_actual_slots_and_never_auto_confirms_a_gap() {
    use sugar_core::{DestinyEntry, DestinyScoring, reward_cards::DestinySlot::*};
    let mut cfg = RoundConfig::default();
    cfg.cards.destiny_priority = vec!["摧残".into(), "忍耐".into()];
    cfg.cards.destiny_scoring = Some(DestinyScoring {
        prices: [[0.; 10]; 2],
        entries: ["摧残", "友情", "忍耐"]
            .map(|name| DestinyEntry {
                name: name.into(),
                quantities: [0.; 10],
            })
            .into(),
    });
    for (slots, expected, target) in [
        (
            [Present(None), Unread, Present(Some("摧残".into()))],
            1000,
            Some(953),
        ),
        (
            [
                Present(None),
                Present(Some("忍耐".into())),
                Present(Some("友情".into())),
            ],
            2500,
            Some(325),
        ),
        (
            [Unread, Present(Some("友情".into())), Empty],
            2500,
            Some(325),
        ),
        ([Present(None), Unread, Present(None)], 2500, None),
    ] {
        let mut round = run(cfg.clone(), vec![]);
        let mut view = RoundObservation::default();
        // Page recognition needs its second frame at t=250 before the board clock starts.
        let expected = expected + 250;
        view.cards.destiny = slots;
        view.cards.confirm_ready = Some(false);
        let mut actions = Vec::new();
        for t in (0..=expected + 500).step_by(250) {
            let step = round.on_frame(t, frame(t + 1, PageId::OpeningDestiny, None), &view);
            if let EngineStep::Act(intent) = step.engine {
                actions.push((t, intent.action, intent.input.clone()));
                sent(&mut round, t, &intent);
                view.cards.confirm_ready = Some(true);
            }
        }
        if let Some(x) = target {
            assert_eq!(actions.len(), 2, "{actions:?}");
            assert_eq!(
                actions[0],
                (
                    expected,
                    ActionTag::SelectCard,
                    InputCommand::Tap([x, 420].into())
                )
            );
            assert_eq!(
                (actions[1].0, actions[1].1),
                (expected + 500, ActionTag::SimpleRewardConfirm)
            );
        } else {
            assert_eq!(actions.len(), 1, "{actions:?}");
            assert_eq!(
                (actions[0].0, actions[0].1),
                (expected, ActionTag::SkipReward)
            );
        }
    }
}

#[test]
fn destiny_never_confirms_a_disabled_button_and_recovers_a_missed_selection_once() {
    use sugar_core::reward_cards::DestinySlot::{Empty, Present};
    for ready_at in [Some(3000), None] {
        let mut round = run(RoundConfig::default(), vec![]);
        let mut view = RoundObservation::default();
        view.cards.destiny = [Present(Some("懒惰".into())), Empty, Empty];
        let mut actions = Vec::new();
        for t in (0..=7500).step_by(250) {
            view.cards.confirm_ready = Some(ready_at.is_some_and(|at| t >= at));
            let step = round.on_frame(t, frame(t + 1, PageId::OpeningDestiny, None), &view);
            if let EngineStep::Act(intent) = step.engine {
                if intent.action == ActionTag::SimpleRewardConfirm {
                    assert_eq!(view.cards.confirm_ready, Some(true));
                }
                actions.push(intent.action);
                sent(&mut round, t, &intent);
                if intent.action != ActionTag::SelectCard {
                    break;
                }
            }
        }
        let last = if ready_at.is_some() {
            ActionTag::SimpleRewardConfirm
        } else {
            ActionTag::SkipReward
        };
        assert_eq!(
            actions,
            [ActionTag::SelectCard, ActionTag::SelectCard, last]
        );
    }
}
