use std::{
    env, fs,
    path::{Path, PathBuf},
};

use sugar_core::{
    ActionTag, DeliveryReport, EngineEvent, EngineStep, GoalKind, GoalLedger, MemoryIdentity,
    PauseReason,
    round::Round,
    settings::{SettingsCatalog, SettingsProfile, SugarSettings},
};
use sugar_driver::{
    Delivery, DeviceDriver, DriverError, InputFailure, Operation, Point, Swipe, TimedDriver,
};
use sugar_ocr_onnx::{ModelConfig, ModelHashes};
use sugar_runner::{Control, LiveObserver, Observer, RunState, Runner};
use sugar_vision::{Config, RgbaFrame};

fn required_path(name: &str) -> PathBuf {
    env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("set {name}"))
}

fn parse_hash(value: &str) -> [u8; 32] {
    assert_eq!(value.len(), 64);
    std::array::from_fn(|i| u8::from_str_radix(&value[2 * i..2 * i + 2], 16).unwrap())
}

fn model_bundle(directory: &Path) -> ModelConfig {
    ModelConfig::from_directory(
        directory,
        ModelHashes {
            detector: parse_hash(
                "a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d",
            ),
            recognizer: parse_hash(
                "da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092",
            ),
            dictionary: parse_hash(
                "d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b",
            ),
            runtime: parse_hash("c0926f3b9a7f166e13630f600d78c155562d808936ca3c3a9e0449c755ec7e39"),
        },
    )
    .prefer_directml()
}

fn observer() -> LiveObserver<sugar_ocr_onnx::LocalOcr> {
    let models = model_bundle(&required_path("SUGAR_AUDIT_OCR"));
    let observer = LiveObserver::load_local(
        required_path("SUGAR_AUDIT_ASSETS"),
        Config::default(),
        Some(&models),
    )
    .unwrap();
    assert!(
        observer.ocr_backend_name().is_some(),
        "{:?}",
        observer.ocr_unavailable_reason()
    );
    observer
}

fn image(path: &Path) -> image::RgbaImage {
    let pixels = image::open(path).unwrap().into_rgba8();
    assert_eq!(pixels.dimensions(), (1280, 720));
    pixels
}

#[test]
#[ignore = "requires the local runtime assets and flash notification patterns"]
fn flash_notice_pattern_replays_through_live_observer_and_waits_before_closing() {
    use sugar_core::{InputCommand, LogicalPoint, PageId, rules_common::NoticeKind};

    let patterns: serde_json::Value = serde_json::from_slice(
        &fs::read(required_path("SUGAR_LOCAL_CATALOGS").join("patterns.json")).unwrap(),
    )
    .unwrap();
    let mut pixels = image::RgbaImage::from_pixel(1280, 720, image::Rgba([96, 96, 96, 255]));
    for name in ["CARD_FLASH_TITLE", "CARD_FLASH_CLOSE"] {
        for point in patterns[name].as_array().unwrap() {
            let [x, y, on, ..] = point.as_array().unwrap().as_slice() else {
                panic!("invalid {name} point: {point}");
            };
            if on.as_u64() == Some(1) {
                pixels.put_pixel(
                    x.as_u64().unwrap() as u32,
                    y.as_u64().unwrap() as u32,
                    image::Rgba([255, 255, 255, 255]),
                );
            }
        }
    }
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let image = RgbaFrame::new(pixels.into_raw()).unwrap();
    for (seq, at) in [(1, 50), (2, 200), (3, 400), (4, 549), (5, 550)] {
        let row = observer
            .observe(&image, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(
            row.diagnosis.frame.page,
            PageId::Notice,
            "{:?}",
            row.diagnosis.proof
        );
        assert_eq!(row.diagnosis.proof.as_deref(), Some("card-flash-result"));
        assert_eq!(row.rules.common.notice.kind, NoticeKind::CardFlashResult);
        let step = round.on_frame(at, row.diagnosis.frame, &row.rules).engine;
        if at < 550 {
            assert!(matches!(step, EngineStep::Wait(_)), "{step:?}");
        } else {
            assert!(matches!(step,
                EngineStep::Act(intent) if intent.action == ActionTag::CloseNotice
                    && intent.input == InputCommand::Tap(LogicalPoint::new(695, 674))));
        }
    }
}

#[test]
#[ignore = "requires the photographed CN nightmare confirmation and local assets"]
fn s5_nightmare_confirmation_works_without_a_hide_checkbox() {
    use sugar_core::{InputCommand, LogicalPoint, PageId};

    let mut observer = observer();
    let compiled = compile(&mut observer, |_| {});
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let pixels = image(&required_path("SUGAR_AUDIT_S5_NIGHTMARE"));
    let seen = observer
        .observe(
            &RgbaFrame::new(pixels.clone().into_raw()).unwrap(),
            1,
            &round.config,
            &round.goals,
        )
        .unwrap();
    assert_eq!(seen.diagnosis.frame.page, PageId::NightmarePrompt);
    assert_eq!(seen.rules.entry.nightmare_checked, None);
    assert!(seen.rules.entry.nightmare_confirm_ready);
    let mut blocked = pixels.clone();
    for y in 632..690 {
        for x in 1013..1261 {
            blocked.put_pixel(x, y, image::Rgba([120, 120, 120, 255]));
        }
    }
    let grey = observer
        .observe(
            &RgbaFrame::new(blocked.into_raw()).unwrap(),
            2,
            &round.config,
            &round.goals,
        )
        .unwrap();
    assert!(!grey.rules.entry.nightmare_confirm_ready);
    let confirm = play(
        &mut observer,
        &mut round,
        pixels,
        &mut 2,
        0,
        ActionTag::NightmareConfirm,
    );
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(1160, 659))
    );
}

#[test]
#[ignore = "requires the photographed CN flash list and local assets"]
fn s5_flash_list_restarts_after_the_previous_list_and_a_dice_notice() {
    use sugar_core::{FrameSnapshot, InputCommand, LogicalPoint, PageId, round::RoundObservation};

    let mut observer = observer();
    let compiled = compile(&mut observer, |_| {});
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let pixels = image(&required_path("SUGAR_AUDIT_S5_FLASH_LIST"));
    let seen = observer
        .observe(
            &RgbaFrame::new(pixels.clone().into_raw()).unwrap(),
            1,
            &round.config,
            &round.goals,
        )
        .unwrap();
    assert_eq!(seen.diagnosis.frame.page, PageId::FlashList);
    let mut list = seen.rules;
    let deck = list
        .cards
        .deck
        .as_ref()
        .expect("the pinned flash cards are visible");
    assert_eq!(deck.presets.len(), 2, "{deck:?}");
    let mut sequence = 0;
    let mut tick = |round: &mut Round, now, page, subtype, evidence: &RoundObservation| {
        sequence += 1;
        let step = round
            .on_frame(
                now,
                FrameSnapshot {
                    subtype,
                    ..FrameSnapshot::known(sequence, page)
                },
                evidence,
            )
            .engine;
        if let EngineStep::Act(intent) = &step {
            round.control(
                now + 1,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
            );
        }
        step
    };
    for now in [0, 100, 1300] {
        tick(&mut round, now, PageId::FlashList, Some(1), &list);
    }
    assert!(
        matches!(tick(&mut round, 1800, PageId::FlashList, Some(1), &list), EngineStep::Act(intent) if intent.action == ActionTag::PresetListSelect)
    );
    list.cards.confirm_ready = Some(true);
    list.cards.deck.as_mut().unwrap().presets[0].selected = Some(true);
    assert!(
        matches!(tick(&mut round, 3000, PageId::FlashList, Some(1), &list), EngineStep::Act(intent) if intent.action == ActionTag::FlashPresetConfirm)
    );
    let blank = RoundObservation::default();
    for (now, page) in [
        (4100, PageId::Dice),
        (4300, PageId::Dice),
        (5000, PageId::Notice),
        (5300, PageId::Notice),
    ] {
        tick(&mut round, now, page, None, &blank);
    }
    let choice = play(
        &mut observer,
        &mut round,
        pixels,
        &mut sequence,
        7000,
        ActionTag::PresetListSelect,
    );
    assert_eq!(choice.input, InputCommand::Tap(LogicalPoint::new(491, 438)));
}

#[test]
#[ignore = "requires the chronological CN treasury incident frames and local OCR"]
fn s5_treasury_picks_up_after_the_one_option_event_confirmation() {
    use sugar_core::{InputCommand, LogicalPoint};

    let captures = required_path("SUGAR_AUDIT_S5_TREASURY");
    let initial = image(&captures.join("automatic/288748a025e9a3f7519ef3fc20e309a6/frame-01.png"));
    let selected = image(&captures.join("automatic/454ebe7e88c684fa0a2ce44cbba03955/frame-01.png"));
    let treasury = image(&captures.join("frame-1796923580281-0.png"));
    let mut observer = observer();
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.routes.event.enabled = true;
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut sequence = 0;
    play(
        &mut observer,
        &mut round,
        initial.clone(),
        &mut sequence,
        0,
        ActionTag::EventTitleReveal,
    );
    let choose = play(
        &mut observer,
        &mut round,
        initial,
        &mut sequence,
        900,
        ActionTag::EventChoice,
    );
    assert_eq!(choose.input, InputCommand::Tap(LogicalPoint::new(640, 575)));
    let confirm = play(
        &mut observer,
        &mut round,
        selected,
        &mut sequence,
        1700,
        ActionTag::EventChoice,
    );
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(640, 683))
    );
    let pickup = play(
        &mut observer,
        &mut round,
        treasury,
        &mut sequence,
        2700,
        ActionTag::TreasuryPickup,
    );
    assert_eq!(pickup.input, InputCommand::Tap(LogicalPoint::new(670, 355)));
    assert!(pickup.transaction.is_some());
}

#[test]
#[ignore = "requires the local S5 warehouse screenshot, runtime bundle and OCR"]
fn s5_warehouse_after_a_cold_start_does_not_delete_the_cultivation_slot() {
    let mut observer = observer();
    let compiled = compile(&mut observer, |settings| {
        settings["values"]["c2"] = 1.into();
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let pixels = image(&required_path("SUGAR_AUDIT_S5_WAREHOUSE"));
    let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
    let seen = observer
        .observe(&frame, 1, &round.config, &round.goals)
        .unwrap();
    assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::StorageList);
    assert_eq!(seen.rules.common.storage.cultivation_slot, 1);
    assert_eq!(
        seen.rules.common.storage.removable,
        [Some(false), Some(true), Some(false)]
    );
    let next = play(
        &mut observer,
        &mut round,
        pixels,
        &mut 1,
        0,
        ActionTag::StorageContinue,
    );
    assert!(next.transaction.is_none());
    assert_eq!(round.entry.consecutive_rounds(), 0);
}

#[test]
#[ignore = "requires the local S5 ship event screenshot, runtime bundle and OCR"]
fn s5_ship_followup_binds_the_current_option_wording() {
    let mut observer = observer();
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.routes.event.enabled = true;
    let pixels = image(&required_path("SUGAR_AUDIT_S5_SHIP_EVENT"));
    let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
    let goals = GoalLedger::new(compiled.goals);
    let seen = observer
        .observe(&frame, 1, &compiled.round, &goals)
        .unwrap();
    let event = &seen.rules.route.event;
    assert_eq!(
        event.identity,
        sugar_core::route_events::EventIdentity::Verified
    );
    assert_eq!(event.stage.as_ref().unwrap().as_str(), "uk_404_s01_02b-1");
    assert_eq!(event.options[1].key.as_str(), "uk_404_s01_02b-1_s2");
    assert_eq!(event.options[1].label.as_deref(), Some("祈愿平安"));
    let mut round = Round::new(compiled.engine, compiled.round, goals, 0);
    let choice = play(
        &mut observer,
        &mut round,
        pixels,
        &mut 1,
        0,
        ActionTag::EventChoice,
    );
    assert!(choice.transaction.is_none());
}

#[test]
#[ignore = "requires the photographed CN copy-limit list and confirmation and local OCR"]
fn copy_limit_confirms_only_the_pending_copy_from_the_real_prompt() {
    use sugar_core::{FrameSnapshot, InputCommand, LogicalPoint, PageId, round::RoundObservation};
    let mut observer = observer();
    let mut compiled = compile(&mut observer, |settings| {
        settings["runOptions"]["eventCopyGoal"] = 0.into();
    });
    compiled.round.cards.enabled = true;
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let list = image(&required_path("SUGAR_AUDIT_S5_COPY_LIST"));
    let frame = RgbaFrame::new(list.into_raw()).unwrap();
    let mut options = observer
        .observe(&frame, 1, &round.config, &round.goals)
        .unwrap()
        .rules;
    options.cards.confirm_ready = Some(false);
    let deck = options.cards.deck.as_mut().unwrap();
    assert!(!deck.presets.is_empty());
    for card in &mut deck.presets {
        card.selected = Some(false);
    }
    let mut sequence = 0;
    let mut send_from_list = |round: &mut Round, start_ms, options: &RoundObservation, expected| {
        for now in (start_ms..start_ms + 5000).step_by(250) {
            sequence += 1;
            let frame = FrameSnapshot {
                subtype: Some(0),
                ..FrameSnapshot::known(sequence, PageId::CopyList)
            };
            if let EngineStep::Act(intent) = round.on_frame(now, frame, options).engine {
                assert_eq!(intent.action, expected);
                round.control(
                    now + 1,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
                return;
            }
        }
        panic!("no {expected:?} on copy list");
    };
    send_from_list(&mut round, 0, &options, ActionTag::PresetListSelect);
    options.cards.confirm_ready = Some(true);
    options.cards.deck.as_mut().unwrap().presets[0].selected = Some(true);
    send_from_list(&mut round, 5200, &options, ActionTag::CopyPresetConfirm);
    let modal = image(&required_path("SUGAR_AUDIT_S5_COPY_LIMIT"));
    let confirm = play(
        &mut observer,
        &mut round,
        modal.clone(),
        &mut sequence,
        5500,
        ActionTag::DismissModal,
    );
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(853, 455))
    );
    let nothing_changed = image(&required_path("SUGAR_AUDIT_S5_COPY_LIST"));
    let skip = play(
        &mut observer,
        &mut round,
        nothing_changed,
        &mut sequence,
        9000,
        ActionTag::SkipReward,
    );
    assert_eq!(skip.input, InputCommand::Tap(LogicalPoint::new(915, 669)));
    let mut unowned = Round::new(
        sugar_core::EngineConfig::default(),
        round.config.clone(),
        round.goals.clone(),
        0,
    );
    let cancel = play(
        &mut observer,
        &mut unowned,
        modal,
        &mut 0,
        0,
        ActionTag::DismissModal,
    );
    assert_eq!(cancel.input, InputCommand::Tap(LogicalPoint::new(445, 456)));
}

#[test]
#[ignore = "requires the photographed CN S4 event after a conditional option disappears"]
fn s4_residue_of_reason_reads_the_conditional_second_board() {
    use sugar_core::{InputCommand, LogicalPoint, route_events::EventIdentity};

    let mut observer = observer();
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.routes.event.enabled = true;
    compiled.round.routes.event.smart = true;
    let pixels = image(&required_path("SUGAR_AUDIT_S4_RESIDUE"));
    let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let seen = observer
        .observe(&frame, 1, &round.config, &round.goals)
        .unwrap();
    let event = &seen.rules.route.event;
    assert_eq!(event.identity, EventIdentity::Verified, "{event:?}");
    assert_eq!(event.stage.as_ref().unwrap().as_str(), "uk_403_s01_11a");
    assert_eq!(
        event
            .options
            .iter()
            .map(|option| option.key.as_str())
            .collect::<Vec<_>>(),
        [
            "uk_403_s01_11a_s2",
            "uk_403_s01_11a_s5",
            "uk_403_s01_11a_s6"
        ]
    );
    assert!(event.options[0].repeats);
    let choice = play(
        &mut observer,
        &mut round,
        pixels,
        &mut 1,
        0,
        ActionTag::EventChoice,
    );
    assert_eq!(choice.input, InputCommand::Tap(LogicalPoint::new(640, 575)));
}

#[test]
#[ignore = "requires the saved CN Plan's Revelation screenshot and local OCR"]
fn plans_revelation_uses_the_only_catalog_option() {
    use sugar_core::{InputCommand, LogicalPoint, route_events::EventIdentity};

    let mut observer = observer();
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.routes.event.enabled = true;
    let pixels = image(&required_path("SUGAR_AUDIT_PLAN_REVELATION"));
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let seen = observer
        .observe(
            &RgbaFrame::new(pixels.clone().into_raw()).unwrap(),
            1,
            &round.config,
            &round.goals,
        )
        .unwrap();
    let event = &seen.rules.route.event;
    assert_eq!(event.identity, EventIdentity::Verified, "{event:?}");
    assert_eq!(event.stage.as_ref().unwrap().as_str(), "uk_e04_s01_01a");
    assert_eq!(
        play(
            &mut observer,
            &mut round,
            pixels,
            &mut 1,
            0,
            ActionTag::EventChoice
        )
        .input,
        InputCommand::Tap(LogicalPoint::new(640, 575)),
    );
}

#[test]
#[ignore = "requires the saved CN single-option screenshot and local runtime assets"]
fn event_text_replay_binds_a_unique_typo_and_advances_an_unbound_board() {
    use sugar_core::route_events::{EventIdentity, EventPanelSafety};
    use sugar_vision::{OcrLine, OcrResult, OcrSite, StubOcr};

    let pixels = image(&required_path("SUGAR_AUDIT_PLAN_REVELATION"));
    let line = |text: &str, rect| OcrLine {
        text: text.into(),
        rect,
    };
    for (title, option, body, bound, blank) in [
        (
            "計劃的啟示",
            "銘刻記億",
            Some("領受計劃的啟示"),
            true,
            false,
        ),
        ("未知测试标题", "离开", None, false, false),
        ("未知测试标题", "离开", None, false, true),
    ] {
        let mut sample = pixels.clone();
        if blank {
            let background = *pixels.get_pixel(720, 635);
            for x in 503..784 {
                for y in 591..652 {
                    sample.put_pixel(x, y, background);
                }
            }
        }
        let frame = RgbaFrame::new(sample.into_raw()).unwrap();
        let mut rows = vec![line(option, Some([5.5, 8.0, 81.5, 30.0]))];
        if let Some(body) = body {
            rows.push(line(body, Some([10.0, 35.0, 151.5, 58.5])));
        }
        let stub = StubOcr(
            [
                (
                    OcrSite::EventHeader,
                    OcrResult::Text(vec![line(title, None)]),
                ),
                (OcrSite::EventChoiceText, OcrResult::Text(rows)),
            ]
            .into_iter()
            .collect(),
        );
        let mut observer = LiveObserver::load(
            required_path("SUGAR_AUDIT_ASSETS"),
            Config::default(),
            stub,
            None,
        )
        .unwrap();
        let mut compiled = compile(&mut observer, |_| {});
        compiled.round.routes.event.enabled = true;
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let mut chosen = false;
        for (index, at) in [0, 250, 750, 1_250, 2_500, 4_500].into_iter().enumerate() {
            let frame = observer
                .observe(&frame, index as u64 + 1, &round.config, &round.goals)
                .unwrap();
            let event = &frame.rules.route.event;
            assert_eq!(
                event.identity == EventIdentity::Verified,
                bound,
                "{event:?}"
            );
            if !bound {
                let proof = if blank {
                    EventPanelSafety::Exit
                } else {
                    EventPanelSafety::Unread
                };
                assert_eq!(event.panel_text[0].safety, proof);
            }
            if let EngineStep::Act(intent) = round
                .on_frame(at, frame.diagnosis.frame, &frame.rules)
                .engine
            {
                assert_eq!(intent.action, ActionTag::EventChoice, "{title}");
                assert_eq!(
                    intent.input,
                    sugar_core::InputCommand::Tap(sugar_core::LogicalPoint::new(640, 575))
                );
                if !bound && !blank {
                    assert!(at >= 2_000);
                } else {
                    assert!(at < 2_000);
                }
                chosen = true;
                break;
            }
        }
        assert!(chosen, "{title}, {option}");
    }
}

#[test]
#[ignore = "requires an actual CN dice refill prompt and local assets"]
fn real_dice_refill_frame_can_only_offer_crystal_cancel() {
    use sugar_core::{InputCommand, LogicalPoint};

    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let pixels = image(&required_path("SUGAR_AUDIT_DICE_REFILL"));
    let cancel = play(
        &mut observer,
        &mut round,
        pixels,
        &mut 0,
        0,
        ActionTag::CrystalCancel,
    );
    assert_eq!(cancel.input, InputCommand::Tap(LogicalPoint::new(448, 570)));
}

#[test]
#[ignore = "requires an actual CN dice refill prompt and local OCR"]
fn real_dice_charge_text_protects_with_fixed_icon_hidden() {
    use sugar_core::{CrystalSpend, InputCommand, Rotation};

    let mut observer = observer();
    let compiled = compile(&mut observer, |_| {});
    let mut pixels = image(&required_path("SUGAR_AUDIT_DICE_REFILL"));
    for y in 232..244 {
        for x in 523..532 {
            pixels.put_pixel(x, y, image::Rgba([232, 232, 232, 255]));
        }
    }
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let seen = observer
        .observe(
            &RgbaFrame::new(pixels.clone().into_raw()).unwrap(),
            1,
            &round.config,
            &round.goals,
        )
        .unwrap();
    assert_eq!(
        seen.diagnosis.proof.as_deref(),
        Some("crystal-recharge-ocr")
    );
    assert_eq!(seen.diagnosis.input_rotation, Some(Rotation::Normal));
    let Some(CrystalSpend::Cancel(point)) = seen.diagnosis.frame.flags.crystal_spend else {
        panic!("missing cancel: {:?}", seen.diagnosis);
    };
    assert!((440..=453).contains(&point.0[0]) && (564..=576).contains(&point.0[1]));
    let cancel = play(
        &mut observer,
        &mut round,
        pixels,
        &mut 1,
        0,
        ActionTag::CrystalCancel,
    );
    assert_eq!(cancel.input, InputCommand::Tap(point));
}

#[test]
#[ignore = "requires photographed CN event screens and local OCR"]
fn catalog_event_retries_the_same_slot_once_after_a_swallowed_tap() {
    use sugar_core::{InputCommand, LogicalPoint};

    let mut observer = observer();
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.routes.event.enabled = true;
    let pixels = image(&required_path("SUGAR_AUDIT_S4_SHED_SKIN"));
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut sequence = 0;
    let lifted = image(&required_path("SUGAR_AUDIT_S4_SHED_SKIN_SELECTED"));
    for at in [0, 1_750] {
        let action = play(
            &mut observer,
            &mut round,
            pixels.clone(),
            &mut sequence,
            at,
            ActionTag::EventChoice,
        );
        assert_eq!(action.input, InputCommand::Tap(LogicalPoint::new(640, 575)));
    }
    let action = play(
        &mut observer,
        &mut round,
        lifted,
        &mut sequence,
        3_500,
        ActionTag::EventChoice,
    );
    assert_eq!(action.input, InputCommand::Tap(LogicalPoint::new(640, 683)));
}

#[test]
#[ignore = "requires photographed CN event screens and local OCR"]
fn event_lifted_ocr_dropout_can_confirm_but_a_different_neighbor_cannot() {
    use image::imageops::{crop_imm, replace};
    use sugar_core::{InputCommand, LogicalPoint};

    let mut observer = observer();
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.routes.event.enabled = true;
    let before = image(&required_path("SUGAR_AUDIT_S4_SHED_SKIN"));
    let mut lifted = image(&required_path("SUGAR_AUDIT_S4_SHED_SKIN_SELECTED"));
    let panel_background = *lifted.get_pixel(710, 531);
    for x in 503..622 {
        for y in 516..542 {
            lifted.put_pixel(x, y, panel_background);
        }
    }
    let mut different = lifted.clone();
    let source = image(&required_path("SUGAR_AUDIT_EVENT_OTHER_BOARD"));
    replace(
        &mut different,
        &crop_imm(&source, 160, 556, 290, 90).to_image(),
        160,
        556,
    );
    for (pixels, should_confirm) in [(lifted, true), (different, false)] {
        let mut round = Round::new(
            compiled.engine,
            compiled.round.clone(),
            GoalLedger::new(compiled.goals.clone()),
            0,
        );
        let mut seq = 0;
        let first = play(
            &mut observer,
            &mut round,
            before.clone(),
            &mut seq,
            0,
            ActionTag::EventChoice,
        );
        assert_eq!(first.input, InputCommand::Tap(LogicalPoint::new(640, 575)));
        let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
        let mut confirmed = false;
        for now in (1_000..2_000).step_by(250) {
            seq += 1;
            let next = observer
                .observe(&frame, seq, &round.config, &round.goals)
                .unwrap();
            assert_eq!(next.rules.route.event.selected_ordinal, Some(2));
            assert_ne!(
                next.rules.route.event.identity,
                sugar_core::route_events::EventIdentity::Verified
            );
            let step = round
                .on_frame(now, next.diagnosis.frame, &next.rules)
                .engine;
            if let EngineStep::Act(intent) = step {
                confirmed |= intent.input == InputCommand::Tap(LogicalPoint::new(640, 683));
            }
        }
        assert_eq!(confirmed, should_confirm);
    }
}

#[test]
#[ignore = "requires photographed CN S4 event screens and local OCR"]
fn s4_event_retains_the_expanded_heading_when_the_selected_panel_folds_it() {
    use image::imageops::{crop_imm, replace};
    use sugar_core::{InputCommand, LogicalPoint, route_events::EventTitle};

    let mut observer = observer();
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.routes.event.enabled = true;
    let mut before = image(&required_path("SUGAR_AUDIT_S4_SHED_SKIN"));
    let expanded = image(&required_path("SUGAR_AUDIT_S4_SHED_SKIN_SELECTED"));
    replace(
        &mut before,
        &crop_imm(&expanded, 28, 125, 307, 63).to_image(),
        28,
        125,
    );
    let folded = image(&required_path("SUGAR_AUDIT_S4_SHED_SKIN_FOLDED"));
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let observed = observer
        .observe(
            &RgbaFrame::new(before.clone().into_raw()).unwrap(),
            1,
            &round.config,
            &round.goals,
        )
        .unwrap();
    let event = observed.rules.route.event;
    assert!(!event.title_folded, "{event:?}");
    assert_eq!(
        event.text_review.and_then(|review| review.title).as_deref(),
        Some("蜕皮的痕迹")
    );
    let mut sequence = 1;
    let choose = play(
        &mut observer,
        &mut round,
        before,
        &mut sequence,
        0,
        ActionTag::EventChoice,
    );
    assert_eq!(choose.input, InputCommand::Tap(LogicalPoint::new(640, 575)));

    let folded = RgbaFrame::new(folded.into_raw()).unwrap();
    for now in (1_000..3_000).step_by(250) {
        sequence += 1;
        let observed = observer
            .observe(&folded, sequence, &round.config, &round.goals)
            .unwrap();
        assert!(observed.rules.route.event.title_folded);
        assert_eq!(observed.rules.route.event.selected_ordinal, Some(2));
        let step = round.on_frame(now, observed.diagnosis.frame, &observed.rules);
        let decision = step.event_decision.unwrap();
        assert_eq!(decision.title, EventTitle::Verified);
        assert_eq!(decision.name.as_deref(), Some("蜕皮的痕迹"));
        if let EngineStep::Act(intent) = step.engine {
            assert_eq!(intent.action, ActionTag::EventChoice);
            assert_eq!(intent.input, InputCommand::Tap(LogicalPoint::new(640, 683)));
            return;
        }
    }
    panic!("the raised option was not confirmed");
}

#[test]
#[ignore = "requires the photographed CN S4 event screens and local OCR"]
fn s4_shed_skin_confirms_the_already_verified_middle_option() {
    use sugar_core::{InputCommand, LogicalPoint};

    let mut observer = observer();
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.routes.event.enabled = true;
    let before = image(&required_path("SUGAR_AUDIT_S4_SHED_SKIN"));
    for fixture in [
        "SUGAR_AUDIT_S4_SHED_SKIN_FOLDED",
        "SUGAR_AUDIT_S4_SHED_SKIN_SELECTED",
    ] {
        let mut round = Round::new(
            compiled.engine,
            compiled.round.clone(),
            GoalLedger::new(compiled.goals.clone()),
            0,
        );
        let mut sequence = 0;
        let choose = play(
            &mut observer,
            &mut round,
            before.clone(),
            &mut sequence,
            0,
            ActionTag::EventChoice,
        );
        assert_eq!(choose.input, InputCommand::Tap(LogicalPoint::new(640, 575)));
        let confirm = play(
            &mut observer,
            &mut round,
            image(&required_path(fixture)),
            &mut sequence,
            1_750,
            ActionTag::EventChoice,
        );
        assert_eq!(
            confirm.input,
            InputCommand::Tap(LogicalPoint::new(640, 683))
        );
    }
}

#[test]
#[ignore = "requires the photographed CN neutral-card skip dialog and local OCR"]
fn neutral_card_offer_confirms_its_free_skip_dialog() {
    use sugar_core::{FrameSnapshot, InputCommand, LogicalPoint, PageId, round::RoundObservation};

    let mut models = model_bundle(&required_path("SUGAR_AUDIT_OCR"));
    models.recognizer.sha256 =
        parse_hash("7795d64f7af361bf7ee6eda44b4cb3bd2b340275978079fe2eae2f78429e86ff");
    models.dictionary.sha256 =
        parse_hash("c5cbe34ef40c29c4df07ed012bf96569cb69a2d2a01a07027e9f13cb832bd9cd");
    let mut observer = LiveObserver::load_local(
        required_path("SUGAR_AUDIT_ASSETS"),
        Config::default(),
        Some(&models),
    )
    .unwrap();
    assert!(observer.ocr_backend_name().is_some());
    let compiled = compile(&mut observer, |_| {});
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let offer = RoundObservation::default();
    round.on_frame(0, FrameSnapshot::known(1, PageId::CardOffer), &offer);
    let EngineStep::Act(skip) = round
        .on_frame(250, FrameSnapshot::known(2, PageId::CardOffer), &offer)
        .engine
    else {
        panic!("the offer with no wanted cards should be skipped");
    };
    assert_eq!(skip.action, ActionTag::SkipReward);
    assert_eq!(skip.input, InputCommand::Tap(LogicalPoint::new(915, 669)));
    round.control(
        251,
        EngineEvent::Delivery(skip.attempt, DeliveryReport::Sent),
    );

    let pixels = image(&required_path("SUGAR_AUDIT_NEUTRAL_SKIP_DIALOG"));
    let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
    let seen = observer
        .observe(&frame, 3, &round.config, &round.goals)
        .unwrap();
    assert_eq!(seen.diagnosis.frame.page, PageId::Confirmation);
    assert!(seen.rules.common.modal.free_card_skip_confirm.is_some());
    assert_eq!(
        seen.rules.cards.readback.removal_modal,
        Some(sugar_core::reward_flow::RemovalModal::Skip),
        "the fixture must exercise the ambiguous removal glyph"
    );
    let confirm = seen.rules.common.modal.free_card_skip_confirm.unwrap();
    let mut sequence = 3;
    let action = play(
        &mut observer,
        &mut round,
        pixels,
        &mut sequence,
        950,
        ActionTag::DismissModal,
    );
    assert_eq!(action.input, InputCommand::Tap(confirm));
}

#[test]
#[ignore = "requires the photographed CN flash result and memory-limit dialog and local OCR"]
fn flash_reward_confirms_only_its_own_memory_limit_dialog() {
    use sugar_core::{InputCommand, LogicalPoint};

    let mut observer = observer();
    let compiled = compile(&mut observer, |_| {});
    let config = compiled.round;
    let goals = GoalLedger::new(compiled.goals);
    let result = image(&required_path("SUGAR_AUDIT_S5_FLASH_REWARD"));
    let modal = image(&required_path("SUGAR_AUDIT_S5_FLASH_LIMIT"));
    let mut round = Round::new(compiled.engine, config, goals, 0);
    let mut sequence = 0;
    let cancel = play(
        &mut observer,
        &mut round,
        modal.clone(),
        &mut sequence,
        0,
        ActionTag::DismissModal,
    );
    assert_eq!(cancel.input, InputCommand::Tap(LogicalPoint::new(445, 456)));
    play(
        &mut observer,
        &mut round,
        result,
        &mut sequence,
        1_000,
        ActionTag::FlashEffectChoose,
    );
    let confirm = play(
        &mut observer,
        &mut round,
        modal,
        &mut sequence,
        3_500,
        ActionTag::DismissModal,
    );
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(852, 455))
    );
}

#[test]
#[ignore = "requires the S5 copy-role diagnostic, runtime bundle and local OCR"]
fn s5_copy_role_can_confirm_the_alternate_after_two_failed_taps() {
    let mut observer = observer();
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.cards.actor = Some(sugar_core::GoalActor::Middle);
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let pixels = image(&required_path("SUGAR_AUDIT_COPY_ACTOR"));
    let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
    let mut selected = Vec::new();
    let mut confirms = 0;
    for (index, now) in (0..14_000).step_by(250).enumerate() {
        let seen = observer
            .observe(&frame, index as u64 + 1, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::CharacterCopy);
        assert_eq!(seen.rules.cards.confirm_ready, Some(true));
        if let EngineStep::Act(intent) = round
            .on_frame(now, seen.diagnosis.frame, &seen.rules)
            .engine
        {
            let sugar_core::InputCommand::Tap(point) = intent.input else {
                panic!("unexpected actor action {intent:?}");
            };
            if intent.action == ActionTag::SelectCard {
                selected.push(point.0[0]);
            } else {
                assert_eq!(intent.action, ActionTag::CopyActorConfirm);
                assert_eq!(point.0, [1130, 669]);
                assert!(intent.transaction.is_none());
                confirms += 1;
            }
            round.control(
                now + 1,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
            );
            if confirms == 3 {
                break;
            }
        }
    }
    assert_eq!(selected, [640, 640, 967]);
    assert_eq!(confirms, 3);
}

fn fixture(relative: &str) -> image::RgbaImage {
    image(&required_path("SUGAR_AUDIT_ASCRIPT_IMAGES").join(relative))
}

fn compile<O: sugar_vision::OcrProvider + Send + 'static>(
    observer: &mut LiveObserver<O>,
    customize: impl FnOnce(&mut serde_json::Value),
) -> sugar_core::settings::CompiledSettings {
    let catalog = SettingsCatalog::new(observer.assets()).unwrap();
    let defaults = SugarSettings::defaults(&catalog)
        .unwrap()
        .encode_active()
        .unwrap();
    let mut values: serde_json::Value = serde_json::from_slice(&defaults).unwrap();
    customize(&mut values);
    let settings =
        SugarSettings::decode_active(&serde_json::to_vec(&values).unwrap(), &catalog).unwrap();
    let code = SettingsProfile::new("国服回归", settings)
        .unwrap()
        .export_ds1()
        .unwrap();
    let settings = SettingsProfile::import_ds1(&code, None, &catalog).unwrap();
    let mut compiled = settings.settings().compile(&catalog, false).unwrap();
    observer.prepare(&mut compiled.round);
    observer.configure_vision(Config {
        season: compiled.effective_season.map(i64::from),
        ..Config::default()
    });
    compiled
}

fn play<O: sugar_vision::OcrProvider + Send + 'static>(
    observer: &mut LiveObserver<O>,
    round: &mut Round,
    pixels: image::RgbaImage,
    sequence: &mut u64,
    start_ms: u64,
    expected: ActionTag,
) -> sugar_core::ActionIntent {
    let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
    for now in (start_ms..start_ms + 6_000).step_by(250) {
        *sequence += 1;
        let seen = observer
            .observe(&frame, *sequence, &round.config, &round.goals)
            .unwrap();
        let step = round.on_frame(now, seen.diagnosis.frame, &seen.rules);
        if let EngineStep::Act(intent) = step.engine {
            println!(
                "seq={sequence} page={:?} action={:?}",
                seen.diagnosis.frame.page, intent
            );
            assert_eq!(intent.action, expected);
            round.control(
                now,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
            );
            return intent;
        }
    }
    panic!("no {expected:?} by the replay deadline")
}

#[test]
#[ignore = "requires the local Chinese diagnostic, runtime bundle, settings and official PP-OCR files"]
fn live_observer_round_equipment_incident() {
    let pixels = image(&required_path("SUGAR_AUDIT_EQUIPMENT_PNG"));
    let image = RgbaFrame::new(pixels.into_raw()).unwrap();
    let mut observer = observer();
    let settings = fs::read(required_path("SUGAR_AUDIT_SETTINGS")).unwrap();
    let catalog = SettingsCatalog::new(observer.assets()).unwrap();
    let settings = SugarSettings::decode_active(&settings, &catalog).unwrap();
    let mut compiled = settings.compile(&catalog, false).unwrap();
    observer.prepare(&mut compiled.round);
    observer.configure_vision(Config {
        season: compiled.effective_season.map(i64::from),
        ..Config::default()
    });
    let config = compiled.round;
    let mut round = Round::new(
        compiled.engine,
        config.clone(),
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut first_action = None;
    for (index, now) in [0, 250, 500, 1000, 2000, 3000, 4000]
        .into_iter()
        .enumerate()
    {
        let seen = observer
            .observe(&image, index as u64 + 1, &config, &round.goals)
            .unwrap();
        let step = round.on_frame(now, seen.diagnosis.frame, &seen.rules);
        println!(
            "t={now} page={:?} subtype={:?} proof={:?} backend={:?} refine={} item={:?} slot={:?} decision={:?}",
            seen.diagnosis.frame.page,
            seen.diagnosis.frame.subtype,
            seen.diagnosis.proof,
            observer.ocr_backend_name(),
            seen.rules.equipment.refine_ready,
            seen.rules.equipment.recipient.name,
            seen.rules.equipment.recipient.slot,
            step,
        );
        assert_eq!(
            seen.diagnosis.frame.page,
            sugar_core::PageId::EquipmentRecipient
        );
        assert!(seen.rules.equipment.refine_ready);
        if let EngineStep::Act(intent) = step.engine {
            first_action.get_or_insert(intent.action);
            round.control(
                now,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
            );
        }
    }
    assert!(
        first_action.is_some(),
        "the actual image must produce a decision"
    );
}

#[test]
#[ignore = "requires the original CN saved codex and formation frames and local OCR"]
fn codex_actual_element_reaches_round_and_changed_start_leaves_old_formation() {
    let mut observer = observer();
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = serde_json::json!(1);
        v["values"]["c40"] = serde_json::json!(0);
        v["values"]["c23"] = serde_json::json!(0);
        v["seasonOptions"]["codexSeason"] = serde_json::json!(5);
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut seq = 0;
    play(
        &mut observer,
        &mut round,
        fixture("回归样本/入口/法典槽位/codex-slot-1-1.png"),
        &mut seq,
        0,
        ActionTag::CodexEnter,
    );
    let formation = fixture("素材库/原图/入口/万花筒孵化场/万花筒孵化场编队_b6e1179fc5cb251c.png");
    let frame = RgbaFrame::new(formation.clone().into_raw()).unwrap();
    for now in [7_000, 7_250, 7_500] {
        seq += 1;
        let seen = observer
            .observe(&frame, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::Formation);
        let _ = round.on_frame(now, seen.diagnosis.frame, &seen.rules);
    }
    let actual = round
        .config
        .entered_codex
        .expect("actual codex must survive entry");
    assert_eq!(actual.map, Some(6));
    assert_eq!(actual.element, Some(1));
    assert_eq!(round.config.run_season(), sugar_core::seasons::Season::S1);
    let changed = compile(&mut observer, |v| {
        v["values"]["c22"] = serde_json::json!(1);
        v["values"]["c40"] = serde_json::json!(8);
        v["values"]["c23"] = serde_json::json!(0);
    });
    round.restart_with_config(
        8_000,
        changed.engine,
        changed.round,
        GoalLedger::new(changed.goals),
    );
    play(
        &mut observer,
        &mut round,
        formation,
        &mut seq,
        8_250,
        ActionTag::WaypointReturn,
    );
}

#[test]
#[ignore = "requires the CN saved codex with no season element"]
fn a_verified_no_element_codex_does_not_inherit_an_old_s5_selection() {
    let mut observer = observer();
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = serde_json::json!(1);
        v["values"]["c40"] = serde_json::json!(0);
        v["values"]["c23"] = serde_json::json!(0);
        v["seasonOptions"]["codexSeason"] = serde_json::json!(5);
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut seq = 0;
    play(
        &mut observer,
        &mut round,
        fixture("../checks/evidence/20261207-v3-095-release/fog-round1/s1-codex-before-launch.png"),
        &mut seq,
        0,
        ActionTag::CodexEnter,
    );
    let formation = fixture("素材库/原图/入口/万花筒孵化场/万花筒孵化场编队_b6e1179fc5cb251c.png");
    let frame = RgbaFrame::new(formation.into_raw()).unwrap();
    for now in [7_000, 7_250, 7_500] {
        seq += 1;
        let seen = observer
            .observe(&frame, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::Formation);
        round.on_frame(now, seen.diagnosis.frame, &seen.rules);
    }
    let actual = round
        .config
        .entered_codex
        .expect("actual codex must survive entry");
    assert_eq!(actual.map, Some(3));
    assert_eq!(actual.element, Some(0));
    assert_eq!(round.config.run_element(), Some(0));
    assert_eq!(
        round.config.run_season(),
        sugar_core::seasons::Season::Unspecified
    );
}

#[test]
#[ignore = "requires the original CN memory screenshot and local OCR"]
fn promise_memory_uses_compiled_ds1_identity_on_a_real_offer() {
    let mut observer = observer();
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = serde_json::json!(0);
        v["values"]["c21"] = serde_json::json!(19);
        v["seasonOptions"]["season"] = serde_json::json!(5);
        v["seasonOptions"]["memory"] = serde_json::json!(19);
        v["seasonOptions"]["targetEnabled"] =
            serde_json::json!({"engraving":false,"mask":false,"memory":true});
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    assert_eq!(
        round
            .goals
            .item(GoalKind::Memory)
            .unwrap()
            .memory_identity(),
        &MemoryIdentity::AnyOf(vec!["约定".into()])
    );
    let mut seq = 0;
    let offer_path = "素材库/原图/国服/简体/记忆/记忆：约定/铭刻候选_cf2fae128bab4f2f.png";
    let offer = fixture(offer_path);
    let evidence = observer
        .observe(
            &RgbaFrame::new(offer.clone().into_raw()).unwrap(),
            seq,
            &round.config,
            &round.goals,
        )
        .unwrap();
    let promise = &evidence.rules.power.candidates[0];
    assert_eq!(
        promise.title.as_ref().map(|title| title.as_str()),
        Some("约定")
    );
    assert_ne!(promise.recommended, Some(true));
    let intent = play(
        &mut observer,
        &mut round,
        offer.clone(),
        &mut seq,
        0,
        ActionTag::SelectCard,
    );
    assert!(matches!(intent.input, sugar_core::InputCommand::Tap(point) if point.0[0] < 480));
    // The original capture ends before selection. Inject game response at the
    // pixel boundary, then let the production recognizer create all evidence.
    let mut selected_offer = offer.clone();
    for x in [248, 388] {
        for (edge, outer) in [(137, 134), (562, 565)] {
            selected_offer.put_pixel(x, edge, image::Rgba([250, 234, 112, 255]));
            selected_offer.put_pixel(x, outer, image::Rgba([221, 135, 35, 255]));
        }
    }
    enable_confirm(&mut selected_offer);
    play(
        &mut observer,
        &mut round,
        selected_offer,
        &mut seq,
        2_000,
        ActionTag::MemoryConfirm,
    );

    let mut recipient = fixture("回归样本/卡牌/角色分配/card-recipient-before-ball-animation.png");
    let title = image::imageops::crop_imm(&offer, 248, 160, 185, 29).to_image();
    image::imageops::replace(&mut recipient, &title, 204, 182);
    let intent = play(
        &mut observer,
        &mut round,
        recipient.clone(),
        &mut seq,
        3_000,
        ActionTag::SelectCard,
    );
    let sugar_core::InputCommand::Tap(point) = intent.input else {
        panic!("a recipient requires a tap")
    };
    let offset = point.0[1] as u32 - 215;
    for (x, y) in [(544, 180), (544, 250), (1151, 182), (1151, 251)] {
        recipient.put_pixel(x, y + offset, image::Rgba([242, 205, 150, 255]));
    }
    enable_confirm(&mut recipient);
    let confirm = play(
        &mut observer,
        &mut round,
        recipient,
        &mut seq,
        4_000,
        ActionTag::FreeRewardConfirm,
    );
    assert!(confirm.transaction.is_some());
    assert_eq!(round.goals.item(GoalKind::Memory).unwrap().remaining(), 1);
    let route = image(
        &required_path("SUGAR_AUDIT_CRYSTAL_PNG").with_file_name("frame-1796889139372-0.png"),
    );
    let route = RgbaFrame::new(route.into_raw()).unwrap();
    for now in [5_000, 5_250, 5_500, 5_750] {
        seq += 1;
        let observed = observer
            .observe(&route, seq, &round.config, &round.goals)
            .unwrap();
        round.on_frame(now, observed.diagnosis.frame, &observed.rules);
    }
    assert_eq!(round.goals.item(GoalKind::Memory).unwrap().remaining(), 0);
}

fn enable_confirm(panel: &mut image::RgbaImage) {
    for (x, y) in [(1050, 650), (1248, 650), (1050, 690), (1248, 690)] {
        panel.put_pixel(x, y, image::Rgba([238, 127, 36, 255]));
    }
}

#[test]
#[ignore = "requires a real CN extra-reward modal and local OCR"]
fn unread_validation_card_count_cancels_without_submitting() {
    let mut observer = observer();
    let compiled = compile(&mut observer, |v| {
        v["runOptions"]["claimExtraRewards"] = serde_json::json!(true);
    });
    let available = fixture("回归样本/奖励/验证卡额外奖励/after-open.png");
    let mut panel = available.clone();
    for y in 185..219 {
        for x in 1200..1253 {
            panel.put_pixel(x, y, image::Rgba([34, 34, 34, 255]));
        }
    }
    let empty = image(&required_path("SUGAR_AUDIT_EMPTY_VALIDATION_PNG"));
    for (panel, expected) in [
        (panel, ActionTag::ExtraRewardCancel),
        (empty, ActionTag::ExtraRewardCancel),
        (available, ActionTag::ExtraRewardConfirm),
    ] {
        observer.clear();
        let mut round = Round::new(
            compiled.engine,
            compiled.round.clone(),
            GoalLedger::new(compiled.goals.clone()),
            0,
        );
        play(&mut observer, &mut round, panel, &mut 0, 0, expected);
    }
}

#[test]
#[ignore = "requires the reported CN settlement skip screenshot and official OCR"]
fn settlement_can_continue_without_spending_a_validation_card() {
    use sugar_core::InputCommand;

    let panel = image(&required_path("SUGAR_AUDIT_VALIDATION_SKIP_PNG"));
    let mut observer = observer();
    for claim in [false, true] {
        let compiled = compile(&mut observer, |values| {
            values["runOptions"]["claimExtraRewards"] = claim.into();
        });
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let frame = RgbaFrame::new(panel.clone().into_raw()).unwrap();
        let info = observer
            .observe(&frame, 1, &round.config, &round.goals)
            .unwrap();
        eprintln!(
            "page={:?} text={:?} extra={:?}",
            info.diagnosis.frame.page, info.rules.dialog_ocr_lines, info.rules.common.extra_reward
        );
        let intent = play(
            &mut observer,
            &mut round,
            panel.clone(),
            &mut 0,
            0,
            ActionTag::DismissModal,
        );
        assert!(
            matches!(intent.input,InputCommand::Tap(point) if (760..=940).contains(&point.0[0])),
            "{intent:?}"
        );
        assert_eq!(intent.transaction, None);
    }
}

#[test]
#[ignore = "requires CN synthesis and difficulty screenshots"]
fn stuck_zero_map_and_season_difficulty_leave_without_submitting() {
    let mut observer = observer();
    for (chapter, target, source, expected_page) in [
        (
            1,
            1,
            "素材库/原图/入口/通用/法典合成_卡厄思之珠图标偏暗_5c1d54daebd6.png",
            sugar_core::PageId::CodexSynthesis,
        ),
        (
            0,
            0,
            "回归样本/入口/赛季PT/season-difficulty.png",
            sugar_core::PageId::SeasonList,
        ),
    ] {
        let compiled = compile(&mut observer, |v| {
            v["values"]["c22"] = serde_json::json!(chapter);
            v["values"]["c40"] = serde_json::json!(target);
            v["values"]["c23"] = serde_json::json!(if chapter == 1 { 0 } else { 10 });
            if chapter == 0 {
                v["modeChoices"][0] = serde_json::json!("10");
            }
            v["seasonOptions"]["useCurrentDifficulty"] = serde_json::json!(false);
        });
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let frame = RgbaFrame::new(fixture(source).into_raw()).unwrap();
        let mut departed = false;
        for (i, now) in (0..31_000).step_by(250).enumerate() {
            let seen = observer
                .observe(&frame, i as u64 + 1, &round.config, &round.goals)
                .unwrap();
            assert_eq!(seen.diagnosis.frame.page, expected_page);
            if let EngineStep::Act(intent) = round
                .on_frame(now, seen.diagnosis.frame, &seen.rules)
                .engine
            {
                assert!(intent.transaction.is_none(), "{intent:?}");
                if intent.action == ActionTag::RecoveryBack {
                    departed = true;
                    println!("{expected_page:?} returned at {now} ms");
                    break;
                }
                assert!(
                    matches!(
                        intent.action,
                        ActionTag::Scroll
                            | ActionTag::SelectCard
                            | ActionTag::SeasonSelectionReturn
                    ),
                    "{intent:?}"
                );
                round.control(
                    now,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
            }
        }
        assert!(departed, "{expected_page:?} never reached its fallback");
    }
}

#[test]
#[ignore = "requires the local equipment diagnostic and official OCR"]
fn visually_unread_equipment_leaves_through_the_verified_refine_button() {
    let mut panel = image(&required_path("SUGAR_AUDIT_EQUIPMENT_PNG"));
    for y in 280..312 {
        for x in 280..640 {
            panel.put_pixel(x, y, image::Rgba([24, 33, 32, 255]));
        }
    }
    let mut observer = observer();
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = serde_json::json!(1);
        v["values"]["c40"] = serde_json::json!(8);
        v["values"]["c23"] = serde_json::json!(0);
        v["values"]["c44"] = serde_json::json!(1);
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let check = RgbaFrame::new(panel.clone().into_raw()).unwrap();
    let observed = observer
        .observe(&check, 1, &round.config, &round.goals)
        .unwrap();
    assert!(observed.rules.equipment.recipient.name.is_none());
    assert!(observed.rules.equipment.refine_ready);
    play(
        &mut observer,
        &mut round,
        panel,
        &mut 1,
        0,
        ActionTag::RefineFreeEquipment,
    );
}

#[test]
#[ignore = "requires the original CN mask frames and local PP-OCR files"]
fn s3_mask_body_consumes_verified_refreshes_when_the_name_is_unreadable() {
    use sugar_core::{InputCommand, LogicalPoint, PageId, power_handlers::MaskCounter};

    let mut observer = observer();
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = 1.into();
        v["values"]["c23"] = 0.into();
        v["values"]["c40"] = 8.into();
        v["seasonOptions"]["targetEnabled"] =
            serde_json::json!({"engraving": false, "mask": true, "memory": false});
        v["seasonOptions"]["s3"]["mask"] = "丢牌增伤".into();
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    assert!(round.goals.wants(GoalKind::Mask, None));
    let cn = "国服/简体/赛季/回荡在银河中的歌声/面具本体";
    let mut sequence = 0;
    for (count, filename) in [
        (3, format!("{cn}/面具候选_22bf1649c08877c1.png")),
        (2, format!("{cn}/面具候选_2deb577380ba2bdc.png")),
        (1, "面具/S3/面具本体/面具本体_13_0b3fca55924e.png".into()),
        (0, format!("{cn}/面具候选_de9a9294f4acc759.png")),
    ] {
        let mut pixels = fixture(&filename);
        for center in [292, 477, 662, 847, 1032] {
            for y in 409..549 {
                for x in center - 115..center + 125 {
                    pixels.put_pixel(x, y, image::Rgba([34, 29, 35, 255]));
                }
            }
        }
        let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
        let seen = observer
            .observe(&frame, sequence, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::MaskOffer);
        assert_eq!(
            seen.rules.power.mask.refresh_counter,
            Some(MaskCounter::Count(count))
        );
        assert!(seen.rules.power.mask.body_name.is_none());
        let intent = play(
            &mut observer,
            &mut round,
            pixels,
            &mut sequence,
            (3 - u64::from(count)) * 5_000,
            if count > 0 {
                ActionTag::Navigate
            } else {
                ActionTag::SkipReward
            },
        );
        assert_eq!(
            intent.input,
            InputCommand::Tap(if count > 0 {
                LogicalPoint::new(300, 669)
            } else {
                LogicalPoint::new(975, 669)
            })
        );
    }
}

#[test]
#[ignore = "requires the saved CN event frame and official OCR"]
fn gallery_appraisal_replays_the_verified_fixed_choice_without_binding_a_reward_branch() {
    use sugar_core::{InputCommand, LogicalPoint, PageId, route_events::EventIdentity};

    let pixels = image(&required_path("SUGAR_AUDIT_EVENT_PNG"));
    let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
    let mut observer = observer();
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = 1.into();
        v["values"]["c23"] = 0.into();
        v["values"]["c40"] = 8.into();
    });
    let mut config = compiled.round;
    config.routes.event.enabled = true;
    let mut round = Round::new(compiled.engine, config, GoalLedger::new(compiled.goals), 0);
    let seen = observer
        .observe(&frame, 1, &round.config, &round.goals)
        .unwrap();
    assert_eq!(seen.diagnosis.frame.page, PageId::Event);
    let event = &seen.rules.route.event;
    assert_eq!(event.identity, EventIdentity::Ambiguous);
    assert_eq!(event.name.as_deref(), Some("渴望的品鉴"));
    assert_eq!(
        event.verified_fixed_choice,
        Some(3),
        "{:?}",
        event.text_review
    );
    assert!(event.stage.is_none());
    let choice = play(
        &mut observer,
        &mut round,
        pixels,
        &mut 1,
        0,
        ActionTag::EventChoice,
    );
    assert_eq!(choice.input, InputCommand::Tap(LogicalPoint::new(975, 575)));
}

#[test]
#[ignore = "requires archived CN gallery event screens and official OCR"]
fn gallery_appraisal_keeps_the_fixed_choice_when_the_title_folds_after_selecting() {
    let mut observer = observer();
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = 1.into();
        v["values"]["c23"] = 0.into();
        v["values"]["c40"] = 8.into();
    });
    let goals = GoalLedger::new(compiled.goals);
    for (index, (branch, name)) in [
        (1, "渴望的品鉴_child-selected_45611687491c.png"),
        (2, "渴望的品鉴_子阶段_扭曲神话选中_1b99b39ea13e.png"),
        (3, "渴望的品鉴_child-selected_04201bbf42f8.png"),
    ]
    .into_iter()
    .enumerate()
    {
        let pixels = fixture(&format!(
            "事件/S3/渴望的品鉴/uk_402_s01_13b-{branch}/{name}"
        ));
        let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
        let seen = observer
            .observe(&frame, (index + 1) as u64, &compiled.round, &goals)
            .unwrap();
        let event = &seen.rules.route.event;
        assert_eq!(event.selected_ordinal, Some(2), "{name}");
        assert_eq!(
            event.verified_fixed_choice,
            Some(3),
            "{name}: {:?}",
            event.text_review
        );
    }
}

#[test]
#[ignore = "requires the saved CN gallery screen, archived selected frames and official OCR"]
fn gallery_appraisal_replays_selection_and_confirmation_on_the_same_board() {
    use image::imageops::{crop_imm, replace};
    use sugar_core::{InputCommand, LogicalPoint};

    let unselected =
        fixture("事件/S3/渴望的品鉴/uk_402_s01_13b-3/渴望的品鉴_child-unselected_b70a3479235d.png");
    let middle =
        fixture("事件/S3/渴望的品鉴/uk_402_s01_13b-3/渴望的品鉴_child-selected_04201bbf42f8.png");
    let mut right = unselected.clone();
    // The archived take selected the middle option. Move the real lifted
    // frame to the right slot and retain that slot's real text.
    replace(
        &mut right,
        &crop_imm(&middle, 472, 492, 320, 228).to_image(),
        807,
        492,
    );
    replace(
        &mut right,
        &crop_imm(&unselected, 830, 552, 288, 77).to_image(),
        830,
        507,
    );

    let mut observer = observer();
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = 1.into();
        v["values"]["c23"] = 0.into();
        v["values"]["c40"] = 8.into();
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut sequence = 0;
    let initial = play(
        &mut observer,
        &mut round,
        unselected,
        &mut sequence,
        0,
        ActionTag::EventChoice,
    );
    assert_eq!(
        initial.input,
        InputCommand::Tap(LogicalPoint::new(975, 575))
    );
    let observed = observer
        .observe(
            &RgbaFrame::new(right.clone().into_raw()).unwrap(),
            sequence + 1,
            &round.config,
            &round.goals,
        )
        .unwrap();
    assert_eq!(
        observed.rules.route.event.selected_ordinal,
        Some(3),
        "{:?}",
        observed.rules.route.event.text_review
    );
    let confirm = play(
        &mut observer,
        &mut round,
        right,
        &mut sequence,
        1_000,
        ActionTag::EventChoice,
    );
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(975, 683))
    );
}

struct BlockedAdb(RgbaFrame);

impl DeviceDriver for BlockedAdb {
    fn capture_rgba(&mut self) -> Operation<'_, RgbaFrame> {
        Box::pin(async { Ok(self.0.clone()) })
    }

    fn tap<'a>(&'a mut self, _: Point, _: &'a Delivery) -> Operation<'a, ()> {
        panic!("no tap may reach a driver with unverified foreground")
    }

    fn swipe_with_hold<'a>(&'a mut self, _: Swipe<'a>, _: &'a Delivery) -> Operation<'a, ()> {
        panic!("a crystal prompt must not produce a swipe")
    }

    fn touch_up<'a>(&'a mut self, _: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn foreground_package(&mut self) -> Operation<'_, Option<String>> {
        Box::pin(async { Err(DriverError::NotSent(InputFailure::Deadline)) })
    }
}

#[tokio::test]
#[ignore = "requires the local CN crystal screen and official OCR"]
async fn permanent_adb_failure_reaches_the_crystal_guard_through_runner() {
    use std::time::Duration;

    let panel = image(&required_path("SUGAR_AUDIT_CRYSTAL_PNG"));
    let mut observer = observer();
    let compiled = compile(&mut observer, |_| {});
    let round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let frame = RgbaFrame::new(panel.into_raw()).unwrap();
    let driver = TimedDriver::new(BlockedAdb(frame), Duration::from_secs(5));
    let (runner, mut channels) = Runner::new(driver, observer, round);
    let task = tokio::spawn(runner.run());
    channels.control.send(Control::Start).await.unwrap();
    tokio::time::timeout(
        Duration::from_secs(12),
        channels
            .status
            .wait_for(|status| status.state == RunState::Paused),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        channels.status.borrow().pause,
        Some(PauseReason::CrystalSpendGuardBlocked)
    );
    drop(channels);
    task.await.unwrap();
}
