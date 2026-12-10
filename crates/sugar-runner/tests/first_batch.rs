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

fn fixture(relative: &str) -> image::RgbaImage {
    image(&required_path("SUGAR_AUDIT_ASCRIPT_IMAGES").join(relative))
}

fn compile(
    observer: &mut LiveObserver<sugar_ocr_onnx::LocalOcr>,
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

fn play(
    observer: &mut LiveObserver<sugar_ocr_onnx::LocalOcr>,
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
    assert!(round.restart_with_config(
        8_000,
        changed.engine,
        changed.round,
        GoalLedger::new(changed.goals)
    ));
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
