mod ocr_fixture;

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

#[path = "first_batch/event_declaration.rs"]
mod event_declaration;
#[path = "first_batch/event_equipment_flow.rs"]
mod event_equipment_flow;
#[path = "first_batch/event_variants.rs"]
mod event_variants;
#[path = "first_batch/mayor.rs"]
mod mayor;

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
    observer_with(model_bundle(&required_path("SUGAR_AUDIT_OCR")))
}

fn observer_with(models: ModelConfig) -> LiveObserver<sugar_ocr_onnx::LocalOcr> {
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
#[ignore = "requires the expanded-map stall captures and national OCR"]
fn live_expanded_map_stall() {
    use sugar_core::{
        FrameSnapshot, PageId,
        round::RoundObservation,
        route_map::{MapEvidence, MapTile, NodePosition, RouteNode},
    };

    let root = required_path("SUGAR_LIVE_MAP_STALL");
    let mut observer = observer_with(hybrid_models()).with_route_survey();
    let catalog = SettingsCatalog::new(observer.assets()).unwrap();
    let settings = SugarSettings::decode_active(
        &fs::read(required_path("SUGAR_LIVE_MAP_SETTINGS")).unwrap(),
        &catalog,
    )
    .unwrap();
    let compiled = settings.compile(&catalog, false).unwrap();
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    observer.prepare(&mut round.config);
    round.config.entry.auto_character = None;
    let mut compact = MapEvidence::default();
    compact.upper = Some(true);
    let start = NodePosition::new(3, 1).unwrap();
    let exit = NodePosition::new(3, 2).unwrap();
    compact.set_origin(start, Some(true));
    compact.graph.set_link(start, exit, Some(true));
    compact.graph.set_tile(
        exit,
        Some(MapTile {
            kind: RouteNode::Battle,
            reward: Default::default(),
        }),
    );
    let mut origin = RoundObservation::default();
    origin.route.map = Some(compact);
    origin.route.survey_enabled = true;
    origin.season.s1.preview_control = Some(true);
    round.on_frame(100, FrameSnapshot::known(1, PageId::Route), &origin);
    let step = round.on_frame(200, FrameSnapshot::known(2, PageId::Route), &origin);
    let EngineStep::Act(action) = step.engine else {
        panic!("expected the expanded route survey to open: {step:?}");
    };
    assert_eq!(action.action, ActionTag::Navigate);
    round.control(
        201,
        EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
    );
    let mut continued = false;
    let mut saw_weak_dialog = false;
    for index in 0..6 {
        let pixels =
            RgbaFrame::new(image(&root.join(format!("live-{index}.png"))).into_raw()).unwrap();
        for offset in 0..2 {
            let seq = 3 + index * 2 + offset;
            let seen = observer
                .observe(&pixels, seq, &round.config, &round.goals)
                .unwrap();
            let raw = seen.diagnosis.frame;
            let mut corrected = raw;
            if raw.page == PageId::NetworkDialog {
                saw_weak_dialog = true;
                let mut dialog = seen.rules.clone();
                dialog.dialog_ocr_lines = vec!["重新连接".into()];
                assert!(!round.correct_survey_dialog(&mut corrected, &dialog));
                let mut protected = raw;
                protected.flags.crystal_spend = Some(sugar_core::CrystalSpend::ConfirmOnly);
                assert!(!round.correct_survey_dialog(&mut protected, &seen.rules));
                assert!(
                    round.correct_survey_dialog(&mut corrected, &seen.rules),
                    "captured expanded map {index}, OCR {:?}",
                    seen.rules.dialog_ocr_lines,
                );
                assert_eq!(corrected.page, PageId::ExpandedMap);
            }
            let step = round.on_frame(seq * 500, raw, &seen.rules);
            if let EngineStep::Act(action) = step.engine {
                assert!(
                    matches!(action.action, ActionTag::Scroll | ActionTag::Navigate),
                    "{action:?}"
                );
                continued = true;
                break;
            }
        }
        if continued {
            break;
        }
    }
    assert!(
        saw_weak_dialog,
        "captures must reproduce the weak dialog reading"
    );
    assert!(continued, "expanded map should advance before the watchdog");
}

#[test]
#[ignore = "requires N15-1 formation captures and the bundled national OCR"]
fn n15_formation_storage_follows_the_target_mode() {
    use sugar_core::{
        PageId,
        entry::{Chapter, TeamMode},
    };

    let root = required_path("SUGAR_N15_FORMATION");
    let mut observer = observer_with(ocr_fixture::models());
    let normal_pixels = image(&root.join("scene-live-formation.png"));
    let normal = RgbaFrame::new(normal_pixels.clone().into_raw()).unwrap();
    let nightmare_pixels = image(&root.join("scene-formation-mode-checked.png"));
    let nightmare = RgbaFrame::new(nightmare_pixels.clone().into_raw()).unwrap();
    let full_pixels = image(&required_path("SUGAR_N15_STORAGE_FULL"));
    let full = RgbaFrame::new(full_pixels.clone().into_raw()).unwrap();
    let mut normal_full = normal_pixels.clone();
    let mut unread = normal_pixels;
    for y in 575..602 {
        for x in 915..1110 {
            normal_full.put_pixel(x, y, *full_pixels.get_pixel(x, y));
            unread.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
        }
    }
    // The storage icon carries the old mode probe. Match the disabled icon color
    // so this composite exercises the switch as the independent mode evidence.
    for y in 574..579 {
        for x in 895..900 {
            normal_full.put_pixel(x, y, *full_pixels.get_pixel(x, y));
            unread.put_pixel(x, y, *full_pixels.get_pixel(x, y));
        }
    }
    let normal_full = RgbaFrame::new(normal_full.into_raw()).unwrap();
    let unread = RgbaFrame::new(unread.into_raw()).unwrap();

    let enter = Some(ActionTag::TeamEnter);
    let switch = Some(ActionTag::TeamModeSwitch);
    let normal_ready = (&normal, TeamMode::Normal, Some(true), enter);
    let nightmare_ready = (&nightmare, TeamMode::Nightmare, Some(true), enter);
    let cases = [
        (TeamMode::Nightmare, vec![nightmare_ready]),
        (TeamMode::Normal, vec![normal_ready]),
        (
            TeamMode::Normal,
            vec![
                (&nightmare, TeamMode::Nightmare, Some(true), switch),
                normal_ready,
            ],
        ),
        (
            TeamMode::Nightmare,
            vec![
                (&normal, TeamMode::Normal, Some(true), switch),
                nightmare_ready,
            ],
        ),
        (
            TeamMode::Nightmare,
            vec![(&full, TeamMode::Nightmare, Some(false), None)],
        ),
        (
            TeamMode::Normal,
            vec![(&normal_full, TeamMode::Normal, Some(false), None)],
        ),
        (
            TeamMode::Normal,
            vec![(&unread, TeamMode::Normal, None, None)],
        ),
        (
            TeamMode::Nightmare,
            vec![(&unread, TeamMode::Normal, None, switch), nightmare_ready],
        ),
        (
            TeamMode::Normal,
            vec![
                (&full, TeamMode::Nightmare, Some(false), switch),
                normal_ready,
            ],
        ),
    ];
    for (target, frames) in cases {
        let mut compiled = compile(&mut observer, |_| {});
        compiled.round.entry.chapter = Chapter::Season;
        compiled.round.entry.mode = target;
        compiled.round.entry.enabled = true;
        compiled.round.entry.requires_storage = true;
        let mut round = Round::new(
            compiled.engine,
            compiled.round.clone(),
            GoalLedger::new(compiled.goals),
            0,
        );
        let mut sequence = 0;
        for (pixels, current, storage, expected) in frames {
            let mut outcome = None;
            let start = sequence * 250;
            for _ in 0..30 {
                sequence += 1;
                let now = sequence * 250;
                let seen = observer
                    .observe(pixels, sequence, &compiled.round, &round.goals)
                    .unwrap();
                assert_eq!(seen.diagnosis.frame.page, PageId::Formation);
                assert_eq!(seen.rules.entry.mode, Some(current));
                assert_eq!(seen.rules.entry.team_storage, storage);
                match round
                    .on_frame(now, seen.diagnosis.frame, &seen.rules)
                    .engine
                {
                    EngineStep::Act(action) => {
                        outcome = Some(Ok(action.action));
                        round.control(
                            now + 1,
                            EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                        );
                        break;
                    }
                    EngineStep::HoldForUser(reason) => {
                        if storage.is_none() {
                            assert!((6_000..=7_000).contains(&(now - start)));
                        }
                        outcome = Some(Err(reason));
                        break;
                    }
                    _ => {}
                }
            }
            eprintln!("{current:?} → {target:?}: storage={storage:?}, result={outcome:?}");
            assert_eq!(
                outcome,
                Some(expected.ok_or(PauseReason::ActionNeedsUser)),
                "{current:?} → {target:?}, storage={storage:?}"
            );
        }
    }
}

#[test]
#[ignore = "requires R01 shelf captures and the bundled national OCR"]
fn n08_r01_partial_shelf_evidence_does_not_hide_a_shop_cancel_loop() {
    use sugar_core::{
        BoardFingerprint, GoalTarget, PageId, Recovery,
        modal::ModalMeaning,
        round::RoundObservation,
        route_shop::{RefreshPrice, ShelfCategory, ShelfMargin, ShopItem},
    };
    let root = required_path("SUGAR_D6_IMAGES").join("v0220/s4");
    let full = image(&root.join("003617-detail22.png"));
    let mut partial = full.clone();
    for x in 54..236 {
        for y in 464..495 {
            partial.put_pixel(x, y, image::Rgba([32, 32, 32, 255]));
        }
    }
    let mut observer = observer_with(ocr_fixture::models());
    let mut cfg = compile(&mut observer, |_| {});
    cfg.round.routes.shop.enabled = true;
    cfg.round.routes.shop.removal_allowed = false;
    cfg.round.routes.shop.refresh_minimum = None;
    cfg.goals.targets = vec![GoalTarget::cards(&[("梦之边境".into(), 1, true)]).unwrap()];
    let goals = GoalLedger::new(cfg.goals);
    let mut extract = |image: image::RgbaImage, seq| {
        let mut view = observer
            .observe(
                &RgbaFrame::new(image.into_raw()).unwrap(),
                seq,
                &cfg.round,
                &goals,
            )
            .unwrap();
        assert_eq!(view.diagnosis.frame.page, PageId::Shop);
        // Reuse the real name/art evidence. Drive a safely refused paid refresh
        // so the same shelf is revisited; the test never approves a payment.
        view.rules.route.shop.items = [ShopItem {
            category: Some(ShelfCategory::Other),
            margin: Some(ShelfMargin::Available),
            ..Default::default()
        }; 5];
        view.rules.route.shop.refresh_price = Some(RefreshPrice::Paid);
        view.rules.route.shop.refresh_available = Some(true);
        (view.diagnosis.frame, view.rules)
    };
    let (shelf, complete) = extract(full, 1);
    let (_, incomplete) = extract(partial, 2);
    assert!(complete.route.shop.stock.is_some());
    assert!(incomplete.route.shop.stock.is_none());
    assert_eq!(
        complete.route.shop.shelf_art,
        incomplete.route.shop.shelf_art
    );
    assert!(incomplete.route.shop.shelf_art.is_some());
    let mut cancel = RoundObservation::default();
    cancel.common.modal.ocr_meaning = Some(ModalMeaning::Risky);
    cancel.common.modal.ocr_body_fingerprint = Some(44);
    for changed in [false, true] {
        let mut round = Round::new(cfg.engine, cfg.round.clone(), goals.clone(), 0);
        let mut actions = Vec::new();
        let mut sequence = 0;
        let mut recovered_at = None;
        'cycles: for visit in 0..6 {
            let on_shelf = visit % 2 == 0;
            let mut current = complete.clone();
            if changed && visit >= 2 {
                current.route.shop.stock = Some(BoardFingerprint(50 + visit));
            }
            for i in 0..20 {
                sequence += 1;
                let now = 1 + visit * 4200 + i * 175;
                let frame = if on_shelf {
                    sugar_core::FrameSnapshot { sequence, ..shelf }
                } else {
                    sugar_core::FrameSnapshot {
                        subtype: Some(0),
                        ..sugar_core::FrameSnapshot::known(sequence, PageId::Confirmation)
                    }
                };
                let view = if !on_shelf {
                    &cancel
                } else if !changed && visit == 2 && i == 1 {
                    &incomplete
                } else {
                    &current
                };
                match round.on_frame(now, frame, view).engine {
                    EngineStep::Act(intent) => {
                        assert_eq!(
                            intent.action,
                            if on_shelf {
                                ActionTag::ShopRefresh
                            } else {
                                ActionTag::DismissModal
                            }
                        );
                        if !on_shelf {
                            assert!(
                                matches!(intent.input,sugar_core::InputCommand::Tap(point) if point.0[0]<640)
                            );
                        }
                        actions.push(intent.action);
                        round.control(
                            now + 1,
                            EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                        );
                        break;
                    }
                    EngineStep::Recover(intent) if intent.reason == Recovery::RepeatedPageLoop => {
                        assert!(round.engine.take_repeated_page_loop().is_some());
                        recovered_at = Some(visit);
                        break 'cycles;
                    }
                    EngineStep::Wait(_) => {}
                    other => panic!("{visit}: {other:?}"),
                }
            }
        }
        assert_eq!(recovered_at, (!changed).then_some(5), "{actions:?}");
        assert_eq!(actions.len(), if changed { 6 } else { 5 });
    }
}

#[test]
#[ignore = "requires local post-settlement captures"]
fn b12_collapsed_marks_move_as_a_whole_without_changing_slot_ownership() {
    let root = required_path("SUGAR_D6_IMAGES");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let mut seq = 0;
    let mut misses = vec![];
    for (name, slots) in [
        ("v0219/live/zero/011652-p41.png", [true, false, false]),
        ("v0219/live/zero/011666-p41.png", [true, false, false]),
        ("v0219/live/s3check/s3/010520-p41.png", [true, false, false]),
        ("v0219/live/s3check/s3/010534-p41.png", [true, false, false]),
        ("v0219/live/s4check/s4/013059-p41.png", [true, false, false]),
        ("v0219/live/s4check/s4/013073-p41.png", [true, false, false]),
        ("v0219/live/s5check/s5/008666-p41.png", [true, false, true]),
        ("v0220/s4/010106-p41.png", [true, false, true]),
        ("v0220/s4/010121-p41.png", [true, false, true]),
        ("f041-live/s4/stored.png", [false, true, false]),
        ("v0216/stability/01-s5/008547-p41.png", [false; 3]),
    ] {
        let source = image(&root.join(name));
        for (actor, collapsed) in slots.into_iter().enumerate() {
            let cfg = compile(&mut observer, |v| v["values"]["c2"] = actor.into());
            let goals = GoalLedger::new(cfg.goals);
            let x = [105, 512, 916][actor];
            let mut original = None;
            for offset in [0, -1, 1] {
                let mut pixels = source.clone();
                for y in 452u32..495 {
                    for col in x - 20..x + 21 {
                        pixels.put_pixel(
                            col,
                            y,
                            *source.get_pixel(col, y.checked_add_signed(offset).unwrap()),
                        );
                    }
                }
                seq += 1;
                let seen = observer
                    .observe(
                        &RgbaFrame::new(pixels.into_raw()).unwrap(),
                        seq,
                        &cfg.round,
                        &goals,
                    )
                    .unwrap();
                assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::StorageList);
                let storage = seen.rules.common.storage;
                assert_eq!(storage.cultivation_slot as usize, actor);
                if storage.cultivation_collapsed != collapsed
                    || storage.removable != *original.get_or_insert(storage.removable)
                {
                    misses.push((name, actor, offset));
                }
            }
        }
    }
    assert!(misses.is_empty(), "{misses:?}");
}

#[test]
#[ignore = "requires F04-1 safety and rest confirmation frames"]
fn b10_rest_exit_on_a_verified_return() {
    let base = required_path("SUGAR_D6_IMAGES").join("f041-live");
    let mut obs =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();

    for (dir, start, done) in [
        ("s5", 5718, 5726),
        ("s5", 8614, 8622),
        ("s3", 1817, 1824),
        ("s3", 2700, 2708),
        ("s3", 2948, 2956),
        ("s3", 3816, 3824),
        ("zero5b", 382, 390),
        ("zero5b", 614, 621),
        ("zero5b", 2205, 2212),
    ] {
        let root = base.join(dir);
        let mut cfg = compile(&mut obs, |_| {});
        cfg.round.routes.safety = sugar_core::route_safety::SafetyConfig {
            enabled: true,
            ..Default::default()
        };
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        let read = |n, tag| {
            RgbaFrame::new(image(&root.join(format!("{n:06}-{tag}.png"))).into_raw()).unwrap()
        };
        let first = read(start, "SafetyRest");
        // Reuse the clear rest modal. Several action captures show the tap over its confirm button.
        let dialog = RgbaFrame::new(image(&base.join("s3/001820-p3.png")).into_raw()).unwrap();
        // The orange exit is already visible while the healing animation still blocks input.
        let healing = read(done, "p21");
        let after = read(done + 4, "p21");

        let mut actions = Vec::new();
        for (i, (ms, frame)) in [
            (0, &first),
            (250, &first),
            (1100, &first),
            (1400, &dialog),
            (1700, &dialog),
            (2000, &healing),
            (2250, &healing),
            (2500, &after),
        ]
        .into_iter()
        .enumerate()
        {
            let mut seen = obs
                .observe(frame, i as u64 + 1, &round.config, &round.goals)
                .unwrap();
            // Start after returning from the shop.
            seen.rules.route.safety.shop_present = Some(false);
            let safety = &seen.rules.route.safety;
            let step = round.on_frame(ms, seen.diagnosis.frame, &seen.rules);
            if ms == 2250 {
                assert!(
                    matches!(step.engine, EngineStep::Wait(_)),
                    "{dir}/{done}: early exit"
                );
            }
            if ms == 2500 {
                assert!(safety.exit_ready && safety.rest_unavailable == Some(true));
            }
            if let EngineStep::Act(intent) = step.engine {
                actions.push(intent.action);
                round.control(
                    ms + 1,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
            }
        }

        assert_eq!(
            actions,
            [
                ActionTag::SafetyRest,
                ActionTag::DismissModal,
                ActionTag::SafetySkip
            ],
            "{dir}/{start}"
        );
    }
}

#[test]
#[ignore = "requires local removal and flash captures"]
fn r10_removal_digits_and_flash_corners_tolerate_local_offsets() {
    let root = required_path("SUGAR_D6_IMAGES").join("v0219/live");
    let mut obs =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let cfg = compile(&mut obs, |_| {});
    let goals = GoalLedger::new(cfg.goals);
    let mut errors = Vec::new();
    let mut seq = 0;
    for (file, count) in [
        ("zero/001207-p33.png", 1),
        ("s4check/s4/008164-p33.png", 2),
        ("s3check/s3/001965-p26.png", 0),
        ("s3check/s3/001332-p26.png", 0),
    ] {
        let source = image(&root.join(file));
        let offsets = (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| Some((dx, dy))));
        for offset in offsets.chain([None]) {
            let mut frame = source.clone();
            let blank = offset.is_none();
            let (xs, ys) = if count == 0 {
                (165..1120, 174..204)
            } else {
                (196..221, 19..51)
            };
            for x in xs {
                for y in ys.clone() {
                    frame.put_pixel(
                        x,
                        y,
                        offset.map_or(image::Rgba([0, 0, 0, 255]), |(dx, dy)| {
                            *source.get_pixel(
                                x.checked_add_signed(dx).unwrap(),
                                y.checked_add_signed(dy).unwrap(),
                            )
                        }),
                    );
                }
            }
            seq += 1;
            let seen = obs
                .observe(
                    &RgbaFrame::new(frame.into_raw()).unwrap(),
                    seq,
                    &cfg.round,
                    &goals,
                )
                .unwrap();
            let cards = seen.rules.cards;
            let actual = cards.deck.as_ref().and_then(|deck| deck.removal_required);
            if count == 0 {
                assert_eq!(
                    seen.diagnosis.frame.page,
                    sugar_core::PageId::CharacterFlash
                );
                if cards.flash_actor_dimmed != [false, !blank && file.contains("001965"), false] {
                    errors.push((file, offset));
                }
            } else {
                assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::Removal);
                if actual != (!blank).then_some(count) {
                    errors.push((file, offset));
                }
            }
        }
    }
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
#[ignore = "requires local season details and bundled OCR"]
fn z04_engine_observation_timeout_and_unread_deadline_respect_exclusions() {
    use ActionTag::{SeasonEnter, SeasonObservation};
    let root = required_path("SUGAR_S5_CHECK").join("s5");
    let source = image(&root.join("000059-p55.png"));
    let mut blocked = source.clone();
    for y in 554..591 {
        for x in 892..1042 {
            blocked.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
        }
    }
    let mut shifted = blocked.clone();
    for y in 356..382 {
        for x in 907..973 {
            shifted.put_pixel(x, y, *source.get_pixel(x + 1, y));
        }
    }
    let mut unread = source.clone();
    image::imageops::replace(
        &mut unread,
        &image::imageops::crop_imm(&shifted, 907, 356, 66, 26).to_image(),
        907,
        356,
    );
    let frames = [
        source,
        blocked,
        shifted,
        image(&root.join("008717-p55.png")),
        unread,
    ]
    .map(|im| RgbaFrame::new(im.into_raw()).unwrap());
    let mut observed = Vec::new();
    let mut held = Vec::new();
    for case in [
        "sent", "unknown", "deadline", "back", "late", "unread", "changed", "clear", "not_sent",
        "good", "retry",
    ] {
        let mut obs = observer_with(ocr_fixture::models());
        let cfg = compile(&mut obs, |v| {
            v["values"]["c22"] = 0.into();
            v["seasonOptions"]["useCurrentDifficulty"] = true.into();
            v["runOptions"]["seasonAffixExclusions"] = serde_json::json!({"anxiety":1});
        });
        let mut r = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        for now in (0..=7000).step_by(250) {
            let index = match case {
                "good" if now >= 2500 => 3,
                "retry" if now >= 2250 => 0,
                "not_sent" | "good" | "retry" if now >= 1500 => 4,
                "clear" => 3,
                "changed" if now >= 1750 => 3,
                "unread" => 2,
                "deadline" if now == 6750 => 2,
                "back" | "deadline" => 1,
                "late" if now < 6250 => 1,
                _ => 0,
            };
            let seen = obs
                .observe(&frames[index], now / 250 + 1, &r.config, &r.goals)
                .unwrap();
            let step = r.on_frame(now, seen.diagnosis.frame, &seen.rules).engine;
            if matches!(step, EngineStep::HoldForUser(_)) {
                held.push(case);
                break;
            }
            if let EngineStep::Act(a) = step {
                observed.push((case, now, a.action));
                if a.action != SeasonObservation || case == "late" || case == "retry" && now > 1250
                {
                    break;
                }
                let report = if matches!(case, "not_sent" | "good" | "retry") {
                    DeliveryReport::NotSent
                } else if case == "unknown" {
                    DeliveryReport::DeliveryUnknown
                } else {
                    DeliveryReport::Sent
                };
                r.control(now + 1, EngineEvent::Delivery(a.attempt, report));
            }
        }
    }
    assert_eq!(
        observed,
        [
            ("sent", 1250, SeasonObservation),
            ("unknown", 1250, SeasonObservation),
            ("late", 6250, SeasonObservation),
            ("changed", 1250, SeasonObservation),
            ("changed", 3000, SeasonEnter),
            ("clear", 1250, SeasonEnter),
            ("not_sent", 1250, SeasonObservation),
            ("good", 1250, SeasonObservation),
            ("good", 2750, SeasonEnter),
            ("retry", 1250, SeasonObservation),
            ("retry", 2250, SeasonObservation),
        ]
    );
    assert_eq!(
        held,
        ["sent", "unknown", "deadline", "back", "unread", "not_sent"]
    );
}

#[test]
#[ignore = "requires the local mainland season and codex fixtures"]
fn y02_entry_affixes_are_compiled_and_enforced_for_both_chapters() {
    use sugar_core::{InputCommand, LogicalPoint, PageId};

    let mut observer = observer_with(hybrid_models());
    for (case, zero, asset, required, excluded, expected, point) in [
        (
            "season required only",
            false,
            "回归样本/入口/赛季PT/season-difficulty-xi.png",
            serde_json::json!({"elite":3}),
            serde_json::json!({}),
            ActionTag::SeasonEnter,
            None,
        ),
        (
            "season both pass",
            false,
            "回归样本/入口/赛季PT/season-difficulty-xi.png",
            serde_json::json!({"elite":2,"armor":2}),
            serde_json::json!({"anxiety":1}),
            ActionTag::SeasonEnter,
            None,
        ),
        (
            "season too low",
            false,
            "回归样本/入口/赛季PT/season-difficulty-xi.png",
            serde_json::json!({"elite":4}),
            serde_json::json!({}),
            ActionTag::SeasonObservation,
            None,
        ),
        (
            "existing codex passes",
            true,
            "回归样本/入口/法典槽位/codex-slot-1-1.png",
            serde_json::json!({"decay":3}),
            serde_json::json!({"elite":2}),
            ActionTag::CodexEnter,
            Some(LogicalPoint::new(1050, 649)),
        ),
        (
            "existing codex missing requirement",
            true,
            "回归样本/入口/法典槽位/codex-slot-1-1.png",
            serde_json::json!({"elite":2}),
            serde_json::json!({}),
            ActionTag::CodexReplace,
            Some(LogicalPoint::new(1238, 109)),
        ),
    ] {
        let compiled = compile(&mut observer, |v| {
            v["values"]["c22"] = u8::from(zero).into();
            v["values"]["c23"] = if zero { 3 } else { 0 }.into();
            v["modeChoices"][usize::from(zero)] = v["values"]["c23"].clone();
            v["values"]["c40"] = if zero { 10 } else { 0 }.into();
            let prefix = if zero { "codex" } else { "season" };
            v["runOptions"][format!("{prefix}AffixRequirements")] = required;
            v["runOptions"][format!("{prefix}AffixExclusions")] = excluded;
        });
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let frame = RgbaFrame::new(fixture(asset).into_raw()).unwrap();
        let seen = observer
            .observe(&frame, 1, &round.config, &round.goals)
            .unwrap();
        assert_eq!(
            seen.diagnosis.frame.page,
            if zero {
                PageId::CodexSlot
            } else {
                PageId::SeasonList
            }
        );
        let affixes = if zero {
            &seen.rules.codex.slot_affixes
        } else {
            &seen.rules.codex.season_affixes
        };
        assert!(
            affixes
                .as_ref()
                .is_some_and(|affixes| !affixes.visible.is_empty()),
            "{case}: {affixes:?}"
        );
        let mut action = None;
        for seq in 1..=28 {
            let mut snapshot = seen.diagnosis.frame;
            snapshot.sequence = seq;
            if let EngineStep::Act(intent) = round.on_frame(seq * 250, snapshot, &seen.rules).engine
            {
                action = Some(intent);
                break;
            }
        }
        let intent = action.unwrap_or_else(|| panic!("{case} did not advance: {affixes:?}"));
        assert_eq!(intent.action, expected, "{case} {affixes:?}");
        if let Some(point) = point {
            assert_eq!(intent.input, InputCommand::Tap(point), "{case}");
        }
    }
}

#[test]
#[ignore = "requires mainland season, slot, paid and free codex screenshots"]
fn y05_entry_minimum_reads_each_real_pt_amount_and_enforces_the_threshold() {
    use sugar_core::{InputCommand, LogicalPoint, PageId, codex_entry::StorageClass};
    let mut observer = observer_with(hybrid_models());
    let paid = image(&required_path("SUGAR_PT_PAID_FRAME"));
    let free = image(&required_path("SUGAR_PT_FREE_FRAME"));
    let god = image(&required_path("SUGAR_PT_GOD_FRAME"));
    let season = fixture("回归样本/入口/赛季PT/season-difficulty-xi.png");
    let season_high = fixture("回归样本/入口/赛季PT/season-difficulty.png");
    let slot = fixture("回归样本/入口/法典槽位/codex-slot-1-1.png");
    let mut unread = season.clone();
    for y in 276..301 {
        for x in 1054..1114 {
            unread.put_pixel(x, y, *season.get_pixel(1120, y));
        }
    }
    for (name, page, pixels, minimum, expected_pt, pick) in [
        (
            "season equality",
            PageId::SeasonList,
            season.clone(),
            150,
            [Some(150), None, None],
            Some((ActionTag::SeasonEnter, None)),
        ),
        (
            "season below",
            PageId::SeasonList,
            season,
            160,
            [Some(150), None, None],
            Some((ActionTag::SeasonObservation, None)),
        ),
        (
            "season above",
            PageId::SeasonList,
            season_high,
            150,
            [Some(170), None, None],
            Some((ActionTag::SeasonEnter, None)),
        ),
        (
            "unread season PT",
            PageId::SeasonList,
            unread,
            150,
            [None; 3],
            None,
        ),
        (
            "saved exact",
            PageId::CodexSlot,
            slot.clone(),
            130,
            [Some(130), None, None],
            Some((ActionTag::CodexEnter, None)),
        ),
        (
            "saved too low",
            PageId::CodexSlot,
            slot,
            140,
            [Some(130), None, None],
            Some((ActionTag::CodexReplace, None)),
        ),
        (
            "paid exact",
            PageId::CodexChoice,
            paid.clone(),
            170,
            [Some(160), Some(150), Some(170)],
            Some((ActionTag::CodexRewardSelect, Some([1038, 536]))),
        ),
        (
            "paid first sufficient",
            PageId::CodexChoice,
            paid.clone(),
            150,
            [Some(160), Some(150), Some(170)],
            Some((ActionTag::CodexRewardSelect, Some([638, 536]))),
        ),
        (
            "wrong synthesis map",
            PageId::CodexChoice,
            paid,
            150,
            [Some(160), Some(150), Some(170)],
            Some((ActionTag::RecoveryBack, None)),
        ),
        (
            "free exact",
            PageId::CodexReward,
            free,
            160,
            [Some(140), Some(160), Some(150)],
            Some((ActionTag::CodexRewardSelect, Some([638, 209]))),
        ),
        (
            "god is never substituted",
            PageId::CodexChoice,
            god,
            150,
            [Some(160), Some(150), None],
            Some((ActionTag::CodexRewardSelect, Some([638, 536]))),
        ),
    ] {
        observer.clear();
        let zero = page != PageId::SeasonList;
        let compiled = compile(&mut observer, |v| {
            v["values"]["c22"] = u8::from(zero).into();
            v["values"]["c23"] = if zero { 3 } else { 0 }.into();
            v["modeChoices"][usize::from(zero)] = v["values"]["c23"].clone();
            v["values"]["c40"] = if name == "wrong synthesis map" {
                8
            } else if zero {
                10
            } else {
                0
            }
            .into();
            v["runOptions"][if zero {
                "codexEntryMinimumPt"
            } else {
                "seasonEntryMinimumPt"
            }] = minimum.into();
        });
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
        let seen = observer
            .observe(&frame, 1, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, page, "{name}");
        let codex = &seen.rules.codex;
        let actual_pt = match page {
            PageId::SeasonList => [codex.season_pt, None, None],
            PageId::CodexSlot => [codex.slot_pt, None, None],
            _ => std::array::from_fn(|index| codex.candidates[index].pt),
        };
        assert_eq!(actual_pt, expected_pt, "{name}");
        if name == "god is never substituted" {
            assert_eq!(codex.candidates[2].storage, StorageClass::GodNoStorage);
        }
        let mut action = None;
        for seq in 1..=30 {
            let mut snapshot = seen.diagnosis.frame;
            snapshot.sequence = seq;
            if let EngineStep::Act(intent) = round.on_frame(seq * 250, snapshot, &seen.rules).engine
            {
                action = Some(intent);
                break;
            }
        }
        assert_eq!(
            action.as_ref().map(|intent| intent.action),
            pick.map(|(tag, _)| tag),
            "{name}"
        );
        if let Some(point) = pick.and_then(|(_, point)| point) {
            assert_eq!(
                action.unwrap().input,
                InputCommand::Tap(LogicalPoint(point)),
                "{name}"
            );
        }
    }
}

#[test]
#[ignore = "requires the mainland codex slot captures from the second-batch review"]
fn y02_y05_existing_slot_reads_both_detail_layouts() {
    use sugar_core::codex_affixes::AffixFamily::{Armor, Decay, Elite, Tyrant};
    let mut observer = observer_with(hybrid_models());
    let workspace = required_path("SUGAR_REVIEW_ROOT");
    let codex = "素材库/原图/入口/裁决之沼/";
    let low = fixture("回归样本/入口/法典槽位/codex-slot-1-1.png");
    let cases = [
        (
            "130 PT accepted",
            low.clone(),
            130,
            serde_json::json!({}),
            serde_json::json!({}),
            130,
            Some(ActionTag::CodexEnter),
        ),
        (
            "130 PT below threshold",
            low,
            140,
            serde_json::json!({}),
            serde_json::json!({}),
            130,
            Some(ActionTag::CodexReplace),
        ),
        (
            "plain live, require elite",
            image(&workspace.join("target/v0219/live/zero/000001-p14.png")),
            0,
            serde_json::json!({"elite":3}),
            serde_json::json!({}),
            150,
            Some(ActionTag::CodexEnter),
        ),
        (
            "plain live, exclude elite",
            image(&workspace.join("target/v0219/live/zero/000001-p14.png")),
            0,
            serde_json::json!({}),
            serde_json::json!({"elite":3}),
            150,
            Some(ActionTag::CodexReplace),
        ),
        (
            "plain fixture, PT only",
            fixture("回归样本/入口/法典槽位/codex-slot-2-2.png"),
            150,
            serde_json::json!({}),
            serde_json::json!({}),
            150,
            Some(ActionTag::CodexEnter),
        ),
        (
            "plain live, all conditions",
            image(&workspace.join("target/v0219/live/zero/000001-p14.png")),
            150,
            serde_json::json!({"elite":3}),
            serde_json::json!({"decay":1}),
            150,
            Some(ActionTag::CodexEnter),
        ),
        (
            "plain alternative, all conditions",
            fixture(&format!(
                "{codex}裁决之沼法典_无赛季属性_4724d82c3de264c7.png"
            )),
            160,
            serde_json::json!({"decay":3}),
            serde_json::json!({"elite":1}),
            160,
            Some(ActionTag::CodexEnter),
        ),
    ];
    let mut results = Vec::new();
    for (name, pixels, minimum, required, excluded, wanted_pt, expected) in cases {
        observer.clear();
        let compiled = compile(&mut observer, |v| {
            v["values"]["c22"] = 1.into();
            v["values"]["c23"] = 3.into();
            v["modeChoices"][1] = 3.into();
            v["values"]["c40"] = 10.into();
            v["runOptions"]["codexEntryMinimumPt"] = minimum.into();
            v["runOptions"]["codexAffixRequirements"] = required;
            v["runOptions"]["codexAffixExclusions"] = excluded;
        });
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let image = RgbaFrame::new(pixels.into_raw()).unwrap();
        let seen = observer
            .observe(&image, 1, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::CodexSlot);
        let actual = (1..=34).find_map(|sequence| {
            let mut frame = seen.diagnosis.frame;
            frame.sequence = sequence;
            match round.on_frame(sequence * 250, frame, &seen.rules).engine {
                EngineStep::Act(action) => Some(action.action),
                _ => None,
            }
        });
        let slot = &seen.rules.codex;
        eprintln!(
            "{name}: PT {:?}, affixes {:?}, action {actual:?}",
            slot.slot_pt, slot.slot_affixes
        );
        let affixes_ok = if name.starts_with("plain live") {
            [(Elite, 3), (Tyrant, 4), (Armor, 2)]
                .iter()
                .all(|&(family, tier)| {
                    slot.slot_affixes.as_ref().is_some_and(|read| {
                        read.bottom_clear
                            && read
                                .visible
                                .iter()
                                .any(|tag| tag.family == family && tag.tier == tier)
                    })
                })
        } else if name.contains("require") || name.contains("all conditions") {
            slot.slot_affixes.as_ref().is_some_and(|read| {
                read.visible
                    .iter()
                    .any(|tag| tag.family == Decay && tag.tier == 3)
            })
        } else {
            true
        };
        results.push((
            name,
            actual == expected,
            slot.slot_pt == (minimum != 0).then_some(wanted_pt),
            affixes_ok,
        ));
    }
    assert!(
        results.iter().all(|row| row.1 && row.2 && row.3),
        "{results:?}"
    );
}

#[test]
#[ignore = "requires the mainland S3 codex with a clipped final affix"]
fn y02_visible_requirements_can_pass_a_clipped_unrelated_affix() {
    let mut observer = observer_with(hybrid_models());
    let pixels = fixture("素材库/原图/入口/裁决之沼/裁决之沼法典_S3_324f6575d2da07fb.png");
    let screenshot = RgbaFrame::new(pixels.into_raw()).unwrap();
    for (minimum, exclusions, expected) in [
        (0, serde_json::json!({}), ActionTag::CodexEnter),
        (140, serde_json::json!({}), ActionTag::CodexEnter),
        (140, serde_json::json!({"elite":1}), ActionTag::Scroll),
        (
            140,
            serde_json::json!({"disease":3}),
            ActionTag::CodexReplace,
        ),
    ] {
        let compiled = compile(&mut observer, |v| {
            v["values"]["c22"] = 1.into();
            v["values"]["c23"] = 3.into();
            v["modeChoices"][1] = 3.into();
            v["values"]["c40"] = 10.into();
            v["runOptions"]["codexEntryMinimumPt"] = minimum.into();
            v["runOptions"]["codexAffixRequirements"] = serde_json::json!({"decay":3});
            v["runOptions"]["codexAffixExclusions"] = exclusions;
        });
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let seen = observer
            .observe(&screenshot, 1, &round.config, &round.goals)
            .unwrap();
        let affixes = seen.rules.codex.slot_affixes.as_ref().unwrap();
        assert!(!affixes.bottom_clear || affixes.unread_rows > 0);
        let action = (1..=30).find_map(|sequence| {
            let mut frame = seen.diagnosis.frame;
            frame.sequence = sequence;
            match round.on_frame(sequence * 250, frame, &seen.rules).engine {
                EngineStep::Act(action) => Some(action.action),
                _ => None,
            }
        });
        assert_eq!(action, Some(expected), "{minimum} {affixes:?}");
    }
}

#[test]
#[ignore = "requires five mainland S5 detail frames from the second-batch review"]
fn y05_s5_pt_at_the_bottom_of_the_saved_region() {
    let root = required_path("SUGAR_REVIEW_ROOT").join("target/v0219/live/s5check/s5");
    let hidden = required_path("SUGAR_REVIEW_HIDDEN_SEASON");
    let mut observer = observer_with(hybrid_models());
    let mut results = Vec::new();
    for (file, value) in [
        (root.join("000059-p55.png"), 170),
        (root.join("008717-p55.png"), 170),
        (hidden.join("s5-viii-decay3.png"), 160),
        (hidden.join("s5-viii-rage2-careless.png"), 170),
        (hidden.join("s5-viii-revenge2.png"), 140),
    ] {
        let image = RgbaFrame::new(image(&file).into_raw()).unwrap();
        for minimum in [0, 150, 170] {
            observer.clear();
            let cfg = compile(&mut observer, |v| {
                v["values"]["c22"] = 0.into();
                v["seasonOptions"]["useCurrentDifficulty"] = true.into();
                v["runOptions"]["seasonEntryMinimumPt"] = minimum.into();
            });
            let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
            let seen = observer
                .observe(&image, 1, &round.config, &round.goals)
                .unwrap();
            let actual = (1..=34).find_map(|sequence| {
                let mut frame = seen.diagnosis.frame;
                frame.sequence = sequence;
                match round.on_frame(sequence * 250, frame, &seen.rules).engine {
                    EngineStep::Act(action) => Some(action.action),
                    _ => None,
                }
            });
            let expect = if value >= minimum {
                ActionTag::SeasonEnter
            } else {
                ActionTag::SeasonObservation
            };
            eprintln!(
                "{:?} minimum {minimum}: {:?}, {actual:?}",
                file.file_name().unwrap(),
                seen.rules.codex.season_pt
            );
            results.push((
                file.clone(),
                minimum,
                seen.rules.codex.season_pt == (minimum != 0).then_some(value)
                    && actual == Some(expect),
            ));
        }
    }
    assert!(results.iter().all(|row| row.2), "{results:?}");
}

#[test]
#[ignore = "requires real S3 and S4 free codex rewards from the second-batch review"]
fn y05_free_codex_can_be_claimed_without_meeting_next_entry_conditions() {
    use sugar_core::{InputCommand, LogicalPoint, PageId};
    let repo = required_path("SUGAR_REVIEW_ROOT");
    let s3 = repo.join("target/v0219/live/s3check/s3");
    let s4 = repo.join("target/v0220/s4");
    let selected_middle =
        RgbaFrame::new(image(&s3.join("010616-CodexFreeClaim.png")).into_raw()).unwrap();
    let mut observer = observer_with(hybrid_models());
    let mut outcomes = Vec::new();
    for (file, minimum, exclude_disease, x, selected) in [
        (
            s3.join("010600-p69.png"),
            170,
            false,
            638,
            Some(&selected_middle),
        ),
        (
            s3.join("010612-CodexRewardSelect.png"),
            170,
            false,
            638,
            Some(&selected_middle),
        ),
        (
            s3.join("010600-p69.png"),
            140,
            true,
            638,
            Some(&selected_middle),
        ),
        (s3.join("010600-p69.png"), 160, false, 1038, None),
        (s4.join("010186-p69.png"), 170, false, 638, None),
    ] {
        observer.clear();
        let frame = RgbaFrame::new(image(&file).into_raw()).unwrap();
        let cfg = compile(&mut observer, |v| {
            v["values"]["c22"] = 1.into();
            v["values"]["c23"] = 3.into();
            v["modeChoices"][1] = 3.into();
            v["values"]["c40"] = 10.into();
            v["runOptions"]["codexEntryMinimumPt"] = minimum.into();
            if exclude_disease {
                v["runOptions"]["codexAffixExclusions"] = serde_json::json!({"disease":1});
            }
        });
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        let mut seen = observer
            .observe(&frame, 1, &round.config, &round.goals)
            .unwrap();
        let mut actions = Vec::new();
        let mut stopped = None;
        for seq in 1..=48 {
            let now = seq * 250;
            seen.diagnosis.frame.sequence = seq;
            assert_eq!(seen.diagnosis.frame.page, PageId::CodexReward);
            match round
                .on_frame(now, seen.diagnosis.frame, &seen.rules)
                .engine
            {
                EngineStep::Act(action) => {
                    actions.push((action.action, action.input.clone()));
                    round.control(
                        now + 1,
                        EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                    );
                    if action.action == ActionTag::CodexFreeClaim {
                        break;
                    }
                    if let Some(selected) = selected {
                        seen = observer
                            .observe(selected, seq + 1, &round.config, &round.goals)
                            .unwrap();
                        assert_eq!(seen.rules.codex.candidates[1].highlighted, Some(true));
                    } else {
                        let index = usize::from((x - 238) / 400);
                        seen.rules.codex.candidates[index].highlighted = Some(true);
                    }
                }
                EngineStep::HoldForUser(reason) => {
                    stopped = Some((now, reason));
                    break;
                }
                _ => {}
            }
        }
        let expected = [
            (
                ActionTag::CodexRewardSelect,
                InputCommand::Tap(LogicalPoint::new(x, 209)),
            ),
            (
                ActionTag::CodexFreeClaim,
                InputCommand::Tap(LogicalPoint::new(1120, 665)),
            ),
        ];
        eprintln!(
            "{:?}, PT {minimum}, exclude disease {exclude_disease}: {actions:?}, {stopped:?}",
            file.file_name().unwrap()
        );
        let max_selects = if file.ends_with("010612-CodexRewardSelect.png") {
            2
        } else {
            1
        };
        let correct = actions.split_last().is_some_and(|(claim, selections)| {
            *claim == expected[1]
                && (1..=max_selects).contains(&selections.len())
                && selections.iter().all(|select| *select == expected[0])
        });
        outcomes.push((file, minimum, exclude_disease, stopped.is_none() && correct));
    }
    assert!(outcomes.iter().all(|row| row.3), "{outcomes:?}");
}

#[test]
#[ignore = "requires historical zero-system S3/S4 reward, slot and synthesis captures"]
fn y05_zero_reward_settles_before_preparing_the_next_codex() {
    use ActionTag::*;
    use sugar_core::{entry::EntryStop, rules_common::StorageResult};
    let root = required_path("SUGAR_REVIEW_ROOT").join("target/v0219/live");
    let mut observer = observer_with(hybrid_models());
    let mut failures = Vec::new();
    for (season, map, threshold, files) in [
        (
            3,
            4,
            170,
            [
                "010600-p69",
                "010616-CodexFreeClaim",
                "010624-CodexOpen",
                "010628-p14",
                "000099-CodexSynthesis",
                "010644-p15",
            ],
        ),
        (
            4,
            9,
            160,
            [
                "013137-p69",
                "013154-CodexFreeClaim",
                "013162-CodexOpen",
                "013165-p14",
                "000111-CodexSynthesis",
                "013181-p15",
            ],
        ),
    ] {
        let dir = root.join(format!("s{season}check/s{season}"));
        let frames = files.map(|file| {
            RgbaFrame::new(image(&dir.join(format!("{file}.png"))).into_raw()).unwrap()
        });
        for (limit, saves, minimum) in [
            (1, false, threshold),
            (1, true, threshold),
            (2, false, threshold),
            (2, true, threshold),
            (1, false, 130),
            (2, false, 130),
        ] {
            observer.clear();
            let mut cfg = compile(&mut observer, |v| {
                v["values"]["c22"] = 1.into();
                v["values"]["c23"] = 3.into();
                v["modeChoices"][1] = 3.into();
                v["values"]["c40"] = map.into();
                v["values"]["c42"] = season.into();
                v["runOptions"]["codexEntryMinimumPt"] = minimum.into();
            });
            let entry = &mut cfg.round.entry;
            entry.track_full_flow = true;
            entry.qualified_saves = if saves { limit } else { 0 };
            entry.complete_rounds = if saves { 0 } else { limit };
            let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
            round.entry.begin_new_run(1);
            let flow = &mut round.common.flow;
            flow.boss = true;
            flow.cleared = true;
            flow.result = true;
            flow.storage_offered = true;
            flow.storage_completed = true;
            flow.storage_confirmed = true;
            flow.storage_result = Some(StorageResult::Qualified);
            let mut index = 0;
            let mut actions = Vec::new();
            let mut hold = None;
            let mut settled_before_open = false;
            let mut receipts = 0;
            let mut sequence = 1..=80;
            for seq in sequence.by_ref() {
                let now = seq * 250;
                let seen = observer
                    .observe(&frames[index], seq, &round.config, &round.goals)
                    .unwrap();
                match round
                    .on_frame(now, seen.diagnosis.frame, &seen.rules)
                    .engine
                {
                    EngineStep::Act(intent) => {
                        actions.push(intent.action);
                        round.control(
                            now + 1,
                            EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                        );
                        index = match intent.action {
                            CodexRewardSelect => 1,
                            CodexFreeClaim => 2,
                            CodexOpen => {
                                settled_before_open = round.entry.completed_rounds() == 1
                                    && round.qualified_saves() == 1;
                                3
                            }
                            CodexReplace => 4,
                            CodexEnter => 5,
                            _ => break,
                        };
                    }
                    EngineStep::HoldForUser(reason) => {
                        hold = Some(reason);
                        break;
                    }
                    EngineStep::Collected(receipt) => {
                        assert_eq!(receipt.action, CodexFreeClaim);
                        receipts += 1;
                    }
                    EngineStep::Wait(_) => {}
                    step => panic!("{step:?}"),
                }
                if receipts == 0 {
                    assert_eq!(round.entry.settlement(), None);
                }
            }
            assert_eq!(receipts, 1);
            if limit == 1 || actions.last() == Some(&TeamEnter) {
                // Repeated return and formation frames must not spend or count again.
                for (seq, i) in sequence.zip(if limit == 1 { [2, 2, 5, 5] } else { [5; 4] }) {
                    let seen = observer
                        .observe(&frames[i], seq, &round.config, &round.goals)
                        .unwrap();
                    let step = round.on_frame(seq * 250, seen.diagnosis.frame, &seen.rules);
                    assert!(matches!(
                        step.engine,
                        EngineStep::Wait(_) | EngineStep::HoldForUser(PauseReason::RunComplete)
                    ));
                }
            }
            let mut expected = vec![CodexRewardSelect, CodexFreeClaim];
            if limit == 2 {
                expected.push(CodexOpen);
                if minimum == threshold {
                    expected.extend([CodexReplace, CodexSynthesis]);
                } else {
                    expected.extend([CodexEnter, TeamEnter]);
                }
            }
            let stop = (limit == 1).then_some(if saves {
                EntryStop::QualifiedSaves(1)
            } else {
                EntryStop::Consecutive(1)
            });
            let counts = (
                round.entry.completed_rounds(),
                round.entry.consecutive_rounds(),
                round.qualified_saves(),
            );
            eprintln!(
                "S{season} PT {minimum} saves={saves} limit={limit}: {actions:?} {hold:?} {counts:?}"
            );
            if actions != expected
                || counts != (1, 1, 1)
                || round.entry.stop != stop
                || hold != stop.map(|_| PauseReason::RunComplete)
                || (limit == 2 && !settled_before_open)
            {
                failures.push((season, minimum, saves, limit));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
#[ignore = "requires SUGAR_S5_CHECK season detail"]
fn z04_season_refresh_uses_the_whole_button_at_one_offset() {
    use sugar_core::codex_affixes::{AffixExclusions, AffixFamily};
    let mut obs =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let mut cfg = compile(&mut obs, |_| {});
    cfg.round.codex.season_exclusions = AffixExclusions::new([(AffixFamily::Elite, 1)]);
    let goals = GoalLedger::new(cfg.goals);
    let source = image(&required_path("SUGAR_S5_CHECK").join("s5/000059-p55.png"));
    for (seq, offset) in [
        Some((0, 0)),
        Some((1, 0)),
        Some((-1, 0)),
        Some((0, 1)),
        Some((0, -1)),
        None,
    ]
    .into_iter()
    .enumerate()
    {
        let mut shifted = source.clone();
        for y in 554..591 {
            for x in 892..1042 {
                let color = offset.map_or(image::Rgba([0, 0, 0, 255]), |(dx, dy)| {
                    *source.get_pixel((x as i32 - dx) as u32, (y as i32 - dy) as u32)
                });
                shifted.put_pixel(x, y, color);
            }
        }
        let seen = obs
            .observe(
                &RgbaFrame::new(shifted.into_raw()).unwrap(),
                seq as u64 + 1,
                &cfg.round,
                &goals,
            )
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::SeasonList);
        assert_eq!(
            seen.rules.codex.season_refresh_ready,
            Some(offset.is_some()),
            "{offset:?}"
        );
    }
}

#[test]
#[ignore = "requires the local runtime assets and flash notification patterns"]
fn flash_notice_pattern_replays_through_live_observer_and_waits_before_closing() {
    use sugar_core::{
        InputCommand, LogicalPoint, PageId,
        notice::{NoticeKind, NoticePrompt},
    };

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
        assert_eq!(
            row.rules.common.notice.kind,
            NoticeKind::Prompt(NoticePrompt::CardFlashResult)
        );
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
#[ignore = "requires the CN +60 equipment refinement diagnostic and local models"]
fn cn_refine_credit_footer_follows_only_the_sent_refinement() {
    use sugar_core::{FrameSnapshot, InputCommand, PageId, round::RoundObservation};
    let mut observer = observer_with(ocr_fixture::models());
    let compiled = compile(&mut observer, |_| {});
    let new_round = || {
        Round::new(
            compiled.engine,
            compiled.round.clone(),
            GoalLedger::new(compiled.goals.clone()),
            0,
        )
    };
    let mut run = new_round();
    let photo = image(&required_path("SUGAR_REFINE_60"));
    let pixels = RgbaFrame::new(photo.clone().into_raw()).unwrap();
    let mut blank = photo;
    for y in 270..350 {
        for x in 493..780 {
            blank.put_pixel(x, y, image::Rgba([23, 23, 23, 255]));
        }
    }
    let masked = observer
        .observe(
            &RgbaFrame::new(blank.into_raw()).unwrap(),
            1,
            &run.config,
            &run.goals,
        )
        .unwrap();
    assert_ne!(
        masked.rules.common.modal.ocr_meaning,
        Some(sugar_core::modal::ModalMeaning::FreeEquipmentRefine)
    );
    assert_eq!(masked.diagnosis.frame.page, PageId::Unknown);
    let mut entry = RoundObservation::default();
    entry.equipment.refine_ready = true;
    let mut sent = None;
    for seq in 1..=35 {
        if let EngineStep::Act(a) = run
            .on_frame(
                seq * 100,
                FrameSnapshot::known(seq, PageId::EquipmentRecipient),
                &entry,
            )
            .engine
        {
            assert_eq!(a.action, ActionTag::RefineFreeEquipment);
            run.control(
                seq * 100 + 55,
                EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
            );
            sent = Some(seq);
            break;
        }
    }
    let first = sent.expect("source action");
    for (mut round, linked) in [(run, true), (new_round(), false)] {
        let mut tap = None;
        for seq in first + 1..=first + 8 {
            let seen = observer
                .observe_with_confirmation_hint(&pixels, seq, &round.config, &round.goals, linked)
                .unwrap();
            assert_eq!(seen.diagnosis.frame.page, PageId::Confirmation);
            let step = round.on_frame(seq * 100, seen.diagnosis.frame, &seen.rules);
            eprintln!(
                "{seq} linked={linked} {:?} {:?} {:?}",
                seen.diagnosis.frame.page, seen.rules.common.modal.ocr_meaning, step.engine
            );
            if let EngineStep::Act(a) = step.engine {
                assert_eq!(a.action, ActionTag::DismissModal);
                tap = Some(a.input);
                break;
            }
        }
        if linked {
            assert_eq!(tap, Some(InputCommand::Tap([775, 454].into())));
        } else {
            // Cancel text can be a few pixels off the layout centre.
            assert!(
                matches!(tap, Some(InputCommand::Tap(p)) if (400..=480).contains(&p.0[0]) && (430..=480).contains(&p.0[1]))
            );
        }
    }
}

#[test]
#[ignore = "requires F06 prompt captures, performance timelines and local assets"]
fn nightmare_replay_keeps_the_first_tap_and_only_advances_the_retry() {
    use sugar_core::{FrameSnapshot, InputCommand, PageId};
    let root = required_path("SUGAR_H02_LIVE");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let mut actual = vec![];
    for (session, first, sample, expected_retry) in [
        ("nav5", 80, 87, Some(92)),
        ("nav3", 174, 172, None),
        ("navfinal", 102, 108, Some(114)),
        ("navend", 79, 86, Some(91)),
    ] {
        let dir = root.join(session);
        let mut run = Round::new(
            compiled.engine,
            compiled.round.clone(),
            GoalLedger::new(compiled.goals.clone()),
            0,
        );
        let pixels =
            RgbaFrame::new(image(&dir.join(format!("{sample:06}-p16.png"))).into_raw()).unwrap();
        let seen = observer
            .observe(&pixels, 1, &run.config, &run.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::NightmarePrompt);
        assert!(seen.rules.entry.nightmare_confirm_ready || expected_retry.is_none());
        // Retain the logged first decision. The sparse screenshots are not
        // synchronized with dispatch. Hold the sampled button through the
        // recorded page interval, even after an earlier retry.
        let mut taps = vec![];
        let mut start = 0;
        for line in fs::read_to_string(dir.join("performance.jsonl"))
            .unwrap()
            .lines()
        {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            if row["kind"] != "frame" {
                continue;
            }
            let seq = row["sequence"].as_u64().unwrap();
            if seq + 1 < first {
                continue;
            }
            let now = row["decisionEndUs"].as_u64().unwrap();
            let mut view = seen.rules.clone();
            if seq == first {
                start = now;
                view.entry.nightmare_confirm_ready = true;
            }
            if row["pageId"] != 16 {
                run.on_frame(now / 1000, FrameSnapshot::unknown(seq, None), &view);
                break;
            }
            let frame = FrameSnapshot {
                sequence: seq,
                ..seen.diagnosis.frame
            };
            if let EngineStep::Act(a) = run.on_frame(now / 1000, frame, &view).engine {
                assert_eq!(a.action, ActionTag::NightmareConfirm);
                assert_eq!(a.input, InputCommand::Tap([1160, 659].into()));
                taps.push(seq);
                eprintln!("{session} frame={seq} +{}ms", (now - start) / 1000);
                run.control(
                    now / 1000 + 55,
                    EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                );
            }
        }
        actual.push((
            taps,
            std::iter::once(first)
                .chain(expected_retry)
                .collect::<Vec<_>>(),
        ));
    }
    assert!(actual.iter().all(|(got, want)| got == want), "{actual:?}");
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
#[ignore = "requires local SUGAR_REFLASH_FRAME and runtime assets"]
fn reflash_scrolled_to_a_white_card_pixel_stays_on_the_deck() {
    use sugar_core::PageId;
    let mut observer = observer_with(ocr_fixture::models());
    let compiled = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(compiled.goals);
    let mut pixels = image(&required_path("SUGAR_REFLASH_FRAME"));
    let original = *pixels.get_pixel(639, 617);
    for (seq, pixel) in [(1, image::Rgba([0, 0, 0, 255])), (2, original)] {
        pixels.put_pixel(639, 617, pixel);
        let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
        let seen = observer
            .observe(&frame, seq, &compiled.round, &goals)
            .unwrap();
        assert_eq!(
            (seen.diagnosis.frame.page, seen.diagnosis.frame.subtype),
            (PageId::FlashList, Some(1)),
            "frame {seq}"
        );
        assert!(seen.rules.cards.deck.unwrap().scrollbar);
    }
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
    let mut observer = observer_with(hybrid_models());
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.routes.event.enabled = true;
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut sequence = 0;
    // A readable single option advances without opening the title bubble.
    let choose = play(
        &mut observer,
        &mut round,
        initial,
        &mut sequence,
        0,
        ActionTag::EventChoice,
    );
    assert_eq!(choose.input, InputCommand::Tap(LogicalPoint::new(640, 575)));
    let confirm = play(
        &mut observer,
        &mut round,
        selected,
        &mut sequence,
        1700,
        ActionTag::EventConfirm,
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
#[ignore = "requires the local CN treasury incident frames and runtime bundle"]
fn treasury_claims_the_third_chest_after_the_second_chest_flash() {
    use sugar_core::{FrameSnapshot, InputCommand, LogicalPoint, PageId, round::RoundObservation};

    let captures = required_path("SUGAR_AUDIT_S5_TREASURY");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let mut compiled = compile(&mut observer, |_| {});
    compiled.round.routes.event.enabled = true;
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );

    let before = image(&captures.join("frame-1796923580281-0.png"));
    let before = RgbaFrame::new(before.into_raw()).unwrap();
    let after = image(&captures.join("frame-1796996100554-0.png"));
    let after = RgbaFrame::new(after.into_raw()).unwrap();
    let mut sequence = 0;
    let mut next = || {
        sequence += 1;
        sequence
    };
    let mut second = None;
    for at in (0..1_500).step_by(150) {
        let seen = observer
            .observe(&before, next(), &round.config, &round.goals)
            .unwrap();
        let mut rules = seen.rules;
        // The log verifies the first pickup before the second tap.
        let treasury = rules.route.event.treasury.as_mut().unwrap();
        treasury.visible[0] = Some(false);
        assert_eq!(treasury.visible[1], Some(true));
        if let EngineStep::Act(intent) = round.on_frame(at, seen.diagnosis.frame, &rules).engine {
            assert_eq!(intent.action, ActionTag::TreasuryPickup);
            assert_eq!(intent.input, InputCommand::Tap(LogicalPoint::new(874, 273)));
            round.control(
                at,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
            );
            second = Some((at, intent));
            break;
        }
    }
    let (at, second) = second.expect("the second chest was never offered");
    let blank = RoundObservation::default();
    for (offset, page) in [
        (250, PageId::Unknown),
        (3_100, PageId::Unknown),
        (4_306, PageId::FlashEffectNext),
        (4_456, PageId::FlashEffectNext),
        (5_518, PageId::Notice),
        (5_668, PageId::Notice),
    ] {
        let mut frame = FrameSnapshot::known(next(), page);
        if page == PageId::Unknown {
            frame.quality = sugar_core::FrameQuality::Unknown;
        }
        let _ = round.on_frame(at + offset, frame, &blank);
    }
    for offset in (10_502..12_000).step_by(150) {
        let seen = observer
            .observe(&after, next(), &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::Event);
        assert_eq!(
            seen.rules.route.event.treasury.unwrap().visible,
            [Some(false), Some(false), Some(true)]
        );
        if let EngineStep::Act(intent) = round
            .on_frame(at + offset, seen.diagnosis.frame, &seen.rules)
            .engine
        {
            assert_eq!(intent.visit, second.visit);
            assert_eq!(intent.action, ActionTag::TreasuryPickup);
            assert_eq!(
                intent.input,
                InputCommand::Tap(LogicalPoint::new(1024, 344))
            );
            assert_ne!(intent.transaction, second.transaction);
            return;
        }
    }
    panic!("no pickup for the remaining third chest");
}

#[test]
#[ignore = "requires the local equipment and route catalogs"]
fn f06_full_equipment_names_keep_the_elite_route_demand() {
    use sugar_core::route_handlers::needs_from_ledger;
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    for (armor, accessory, expected) in [
        ("精灵王的金冠", "裂开的设计核心", true),
        ("拷问工具箱", "鲜艳赤石", true),
        ("拷问工具箱", "裂开的设计核心", false),
    ] {
        let cfg = compile(&mut observer, |v| {
            v["values"]["c7"] = false.into();
            v["values"]["c10"] = true.into();
            v["values"]["c13"] = true.into();
            v["equipmentChoices"]["armor"] = serde_json::json!([armor]);
            v["equipmentChoices"]["accessory"] = serde_json::json!([accessory]);
        });
        let ledger = GoalLedger::new(cfg.goals);
        let needs = needs_from_ledger(&ledger, &cfg.round.routes.gear_profiles, None);
        assert_eq!(
            needs.gear[1].elite.wanted, expected,
            "{armor} + {accessory}"
        );
    }
}

#[test]
#[ignore = "requires SUGAR_S5_TRAINING captures before and after skipping a training card"]
fn safety_leaves_after_training_but_not_on_the_card_choice() {
    use sugar_core::PageId;
    let dir = required_path("SUGAR_S5_TRAINING");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |v| {
        *v = serde_json::from_slice(
            &fs::read(dir.parent().unwrap().join("01-s5/settings.json")).unwrap(),
        )
        .unwrap();
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut actions = vec![];
    for (index, name) in [
        "001109-p21.png",
        "001137-p21.png",
        "001140-p3.png",
        "001147-p29.png",
        "001151-p29.png",
        "001231-wait5.png",
        "001315-wait5.png",
        "001398-wait5.png",
        "001481-wait5.png",
    ]
    .into_iter()
    .enumerate()
    {
        let frame = RgbaFrame::new(image(&dir.join(name)).into_raw()).unwrap();
        let seen = observer
            .observe(&frame, index as u64 + 1, &round.config, &round.goals)
            .unwrap();
        if index < 5 {
            assert!(!seen.rules.route.safety.exit_ready, "{name}");
            continue;
        }
        assert_eq!(seen.diagnosis.frame.page, PageId::Safety, "{name}");
        assert!(seen.rules.route.safety.exit_ready, "{name}");
        let now = index as u64 * 150;
        if let EngineStep::Act(a) = round
            .on_frame(now, seen.diagnosis.frame, &seen.rules)
            .engine
        {
            actions.push(a.action);
            round.control(
                now + 1,
                EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
            );
        }
    }
    assert_eq!(actions, [ActionTag::SafetySkip]);
}

#[test]
#[ignore = "requires F05 zero-element safety captures before and after meditation"]
fn f05_regular_safety_remains_actionable_after_meditation() {
    use sugar_core::PageId;
    let root = required_path("SUGAR_D6_IMAGES").join("f041-live/zero5");
    let mut observer = observer_with(ocr_fixture::models());
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = 1.into();
        v["values"]["c23"] = 0.into();
        v["values"]["c40"] = 3.into();
        v["values"]["c42"] = 0.into();
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut advanced = false;
    for (seq, file) in [
        "002277-p21.png",
        "002528-p5.png",
        "002607-p5.png",
        "safety-2672.png",
    ]
    .into_iter()
    .enumerate()
    {
        let frame = RgbaFrame::new(image(&root.join(file)).into_raw()).unwrap();
        let mut row = observer
            .observe(&frame, seq as u64 + 1, &round.config, &round.goals)
            .unwrap();
        println!(
            "{file} {:?} {:?}",
            row.diagnosis.frame.page, row.diagnosis.proof
        );
        assert_eq!(row.diagnosis.frame.page, PageId::Safety);
        if seq == 0 {
            assert!(!row.rules.route.safety.meditation_disabled);
            assert!(!row.rules.route.safety.exit_ready);
            continue;
        }
        assert!(row.rules.route.safety.meditation_disabled);
        assert!(row.rules.route.safety.exit_ready, "{file}");
        row.rules.route.safety.returned_from_shop = true;
        if let EngineStep::Act(intent) = round
            .on_frame(seq as u64 * 600, row.diagnosis.frame, &row.rules)
            .engine
        {
            println!("{:?}", intent.action);
            assert_eq!(intent.action, ActionTag::SafetySkip, "{file}");
            advanced = true;
        }
    }
    assert!(advanced);
}

#[test]
#[ignore = "requires F04-1 S4 post-settlement storage and collapse captures"]
fn f041_completed_cultivation_save_pauses_before_gold_treatment() {
    use sugar_core::{
        GoalActor, GoalFact, GoalReceipt, GoalStatus, GoalTarget, PageId,
        rules_common::{ClinicMode, StorageDisposition},
    };
    let root = required_path("SUGAR_D6_IMAGES").join("f041-live/s4");
    let mut observer = observer_with(hybrid_models());
    let mut compiled = compile(&mut observer, |v| v["values"]["c2"] = 1.into());
    compiled.goals.targets = vec![GoalTarget::collection(
        GoalKind::Card,
        "梦之边境",
        vec!["梦之边境".into()],
        1,
        true,
    )];
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    round.entry.begin_new_run(1);
    round.common.flow.result = true;
    round.common.flow.cleared = true;
    round.common.flow.boss = true;
    round.config.common.clinic = ClinicMode::Gold;
    round
        .goals
        .receive(GoalReceipt {
            id: "result-card".into(),
            actor: Some(GoalActor::Middle),
            confirmed: true,
            fact: GoalFact::Card("梦之边境".into()),
        })
        .unwrap();
    assert_eq!(round.goals.status(), GoalStatus::Collected);
    let frame = RgbaFrame::new(image(&root.join("stored.png")).into_raw()).unwrap();
    let mut seq = 0;
    for now in (100..=6000).step_by(200) {
        seq += 1;
        let mut seen = observer
            .observe(&frame, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::StorageList);
        let storage = &mut seen.rules.common.storage;
        if seq == 1 {
            println!("stored={storage:?}");
        }
        assert_ne!(storage.removable[1], Some(true));
        // Simulate a completed run with the two unrelated slots already empty.
        assert!(storage.cultivation_collapsed);
        storage.removable[0] = Some(false);
        storage.removable[2] = Some(false);
        if let EngineStep::Act(action) = round
            .on_frame(now, seen.diagnosis.frame, &seen.rules)
            .engine
        {
            assert_eq!(action.action, ActionTag::StorageContinue);
            round.control(
                now + 1,
                EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
            );
            break;
        }
    }
    assert_eq!(
        round.common.storage_disposition(),
        Some(StorageDisposition::Keep)
    );
    let collapse = RgbaFrame::new(image(&root.join("manual-leave.png")).into_raw()).unwrap();
    for now in (7000..=9000).step_by(200) {
        seq += 1;
        let seen = observer
            .observe(&collapse, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::CollapseNotice);
        match round
            .on_frame(now, seen.diagnosis.frame, &seen.rules)
            .engine
        {
            EngineStep::HoldForUser(sugar_core::PauseReason::QualifiedCollapse) => return,
            EngineStep::Wait(_) => {}
            other => panic!("unexpected input before handoff: {other:?}"),
        }
    }
    panic!("did not stop before removing the verified save");
}

#[test]
#[ignore = "requires local three-slot capture and hybrid OCR"]
fn e06_cold_start_disassembles_current_settlement_without_claiming_a_save() {
    let mut observer = observer_with(hybrid_models());
    let compiled = compile(&mut observer, |settings| {
        settings["runOptions"]["autoCharacter"] = "海德玛丽".into();
        settings["runOptions"]["formationSlot"] = "middle".into();
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let pixels = image(&required_path("SUGAR_E06_STORAGE"));
    let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
    let seen = observer
        .observe(&frame, 1, &round.config, &round.goals)
        .unwrap();
    assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::StorageList);
    assert_eq!(seen.rules.common.storage.removable, [Some(true); 3]);
    let deletion = play(
        &mut observer,
        &mut round,
        pixels,
        &mut 1,
        0,
        ActionTag::StorageDelete,
    );
    assert_eq!(
        deletion.input,
        sugar_core::InputCommand::Tap(sugar_core::LogicalPoint::new(427, 583))
    );
    assert_eq!(round.common.storage_disposition(), None);
    assert_eq!(round.qualified_saves(), 0);
    assert_eq!(round.entry.completed_rounds(), 0);
}

#[test]
#[ignore = "requires local three-slot capture and hybrid OCR"]
fn e06_three_slots_map_the_cultivation_actor_and_delete_icons() {
    use sugar_core::{InputCommand, LogicalPoint};
    let mut observer = observer_with(hybrid_models());
    let pixels = image(&required_path("SUGAR_E06_STORAGE"));
    let points = [427, 834, 1238].map(|x| LogicalPoint::new(x, 583));
    for actor in 0..3 {
        let compiled = compile(&mut observer, |settings| {
            settings["values"]["c2"] = actor.into()
        });
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        round.entry.begin_new_run(1);
        round.common.flow.result = true;
        round.common.flow.cleared = true;
        round.common.flow.boss = true;
        round.config.common.save_cleared_runs = true;
        let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
        let seen = observer
            .observe(&frame, 1, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.rules.common.storage.cultivation_slot, actor);
        assert_eq!(seen.rules.common.storage.delete_points, points.map(Some));
        assert_eq!(seen.rules.common.storage.removable, [Some(true); 3]);
        assert!(!seen.rules.common.storage.cultivation_collapsed);
        let first = play(
            &mut observer,
            &mut round,
            pixels.clone(),
            &mut 1,
            0,
            ActionTag::StorageDelete,
        );
        assert_eq!(
            first.input,
            InputCommand::Tap(points[usize::from(actor == 0)])
        );
    }
}

#[test]
#[ignore = "requires local three-slot capture and hybrid OCR"]
fn e06_lock_icon_alone_does_not_authorize_deletion() {
    let mut observer = observer_with(hybrid_models());
    let compiled = compile(&mut observer, |settings| {
        settings["values"]["c2"] = 1.into()
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    round.entry.begin_new_run(1);
    let mut pixels = image(&required_path("SUGAR_E06_STORAGE"));
    for y in 560..605 {
        for x in 405..451 {
            pixels.put_pixel(x, y, image::Rgba([72, 75, 83, 255]));
        }
    }
    let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
    let seen = observer
        .observe(&frame, 1, &round.config, &round.goals)
        .unwrap();
    assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::StorageList);
    assert_eq!(
        seen.rules.common.storage.removable,
        [None, Some(true), Some(true)]
    );
}

#[test]
#[ignore = "requires local CN warehouse images and hybrid OCR"]
fn e06_recheck_after_decomposition_uses_the_remaining_slot_only() {
    let mut observer = observer_with(hybrid_models());
    let compiled = compile(&mut observer, |settings| {
        settings["values"]["c2"] = 1.into()
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    round.entry.begin_new_run(1);
    round.common.flow.result = true;
    round.common.flow.cleared = true;
    round.common.flow.boss = true;
    round.config.common.save_cleared_runs = true;
    let before = image(&required_path("SUGAR_E06_STORAGE"));
    let left_gone = image(&required_path("SUGAR_E06_TWO_SLOTS"));
    let middle_only = image(&required_path("SUGAR_AUDIT_S5_WAREHOUSE"));
    let mut seq = 1;
    for (at, pixels, x) in [(0, before, 427), (1250, left_gone, 1238)] {
        let action = play(
            &mut observer,
            &mut round,
            pixels,
            &mut seq,
            at,
            ActionTag::StorageDelete,
        );
        assert_eq!(
            action.input,
            sugar_core::InputCommand::Tap(sugar_core::LogicalPoint::new(x, 583))
        );
    }
    play(
        &mut observer,
        &mut round,
        middle_only,
        &mut seq,
        2500,
        ActionTag::StorageContinue,
    );
    assert_eq!(
        round.common.storage_disposition(),
        Some(sugar_core::rules_common::StorageDisposition::Keep)
    );
}

#[test]
#[ignore = "requires the local S5 warehouse screenshot, runtime bundle and OCR"]
fn s5_warehouse_after_a_cold_start_disassembles_the_only_removable_slot() {
    let mut observer = observer_with(hybrid_models());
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
        ActionTag::StorageDelete,
    );
    assert_eq!(
        next.input,
        sugar_core::InputCommand::Tap(sugar_core::LogicalPoint::new(834, 583))
    );
    assert!(next.transaction.is_none());
    assert_eq!(round.entry.consecutive_rounds(), 0);
}

#[test]
#[ignore = "requires photographed CN elf event stages, runtime bundle and OCR"]
fn cn_elf_event_binds_current_conditional_slots() {
    let mut observer = observer_with(hybrid_models());
    for (sample, expected_choice, x) in [
        ("SUGAR_EV_ELF_INITIAL", "uk_905_s02_02a_s1", 305),
        ("SUGAR_EV_ELF_MIDDLE", "uk_905_s02_02a_s2", 305),
        ("SUGAR_EV_ELF_LATER", "uk_905_s02_02a_s3", 305),
        ("SUGAR_EV_ELF_LAST", "uk_905_s02_02a_s4", 472),
    ] {
        let mut compiled = compile(&mut observer, |_| {});
        compiled.round.routes.event.enabled = true;
        let stage = "uk_905_s02_02a";
        compiled
            .round
            .routes
            .event
            .preferred
            .insert(stage.into(), vec![expected_choice.into()]);
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let pixels = image(&required_path(sample));
        let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
        let seen = observer
            .observe(&frame, 1, &round.config, &round.goals)
            .unwrap();
        let event = &seen.rules.route.event;
        println!(
            "{sample}: stage={:?} folded={} variant={} review={:?}",
            event.stage, event.title_folded, event.option_variant, event.text_review
        );
        assert_eq!(event.stage.as_ref().map(|id| id.as_str()), Some(stage));
        assert_eq!(event.options[0].key.as_str(), expected_choice);
        assert!(!event.option_variant);
        assert_eq!(event.text_review.as_ref().unwrap().issue, None);
        let mut sequence = 1;
        let start = if event.title_folded {
            play(
                &mut observer,
                &mut round,
                pixels.clone(),
                &mut sequence,
                0,
                ActionTag::EventTitleReveal,
            );
            800
        } else {
            0
        };
        let choice = play(
            &mut observer,
            &mut round,
            pixels,
            &mut sequence,
            start,
            ActionTag::EventChoice,
        );
        assert_eq!(
            choice.input,
            sugar_core::InputCommand::Tap(sugar_core::LogicalPoint::new(x, 575))
        );
    }
}

#[test]
#[ignore = "requires the local S5 ship event screenshot, runtime bundle and OCR"]
fn s5_ship_followup_binds_the_current_option_wording() {
    let mut observer = observer_with(hybrid_models());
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
    assert!(!event.option_variant);
    assert!(matches!(
        event.options[1].label.as_deref(),
        Some("祈愿平安" | "祝贺平安")
    ));
    assert_eq!(
        event.options[1].label,
        event.text_review.as_ref().unwrap().options[1]
    );
    let mut round = Round::new(compiled.engine, compiled.round, goals, 0);
    let mut seq = 1;
    if event.title_folded {
        play(
            &mut observer,
            &mut round,
            pixels.clone(),
            &mut seq,
            0,
            ActionTag::EventTitleReveal,
        );
    }
    // A swallowed reveal must not toggle the title or block an identified board.
    let choice = play(
        &mut observer,
        &mut round,
        pixels,
        &mut seq,
        800,
        ActionTag::EventChoice,
    );
    assert!(choice.transaction.is_none());
}

#[test]
#[ignore = "requires a photographed copy receipt from a CN run"]
fn copied_card_receipt_counts_with_no_copy_quota() {
    use sugar_core::{FrameSnapshot, PageId, round::RoundObservation};

    let inputs = required_path("SUGAR_AUDIT_COPY_REPLAY");
    let mut observer = observer_with(hybrid_models());
    let compiled = compile(&mut observer, |settings| {
        settings["runOptions"]["eventCopyGoal"] = 0.into();
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut view = RoundObservation::default();
    view.cards.recommendations[0] = Some(true);
    let mut seq = 0;
    let mut copied = false;
    for now in (0..5000).step_by(250) {
        seq += 1;
        let frame = FrameSnapshot {
            subtype: Some(1),
            ..FrameSnapshot::known(seq, PageId::CopyList)
        };
        if let EngineStep::Act(intent) = round.on_frame(now, frame, &view).engine {
            assert_eq!(intent.action, ActionTag::EventCopyReceipt);
            round.control(
                now,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
            );
            copied = true;
            break;
        }
    }
    assert!(copied);
    assert_eq!(round.goals.confirmed_card_operations().copy, 0);

    for (at, name, confirmed) in [
        (2500, "003918-p8.png", false),
        (2750, "003961-p8.png", true),
        (3000, "003967-p8.png", true),
        (3250, "003967-p8.png", true),
    ] {
        let receipt = RgbaFrame::new(image(&inputs.join(name)).into_raw()).unwrap();
        seq += 1;
        let seen = observer
            .observe(&receipt, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::Notice);
        assert_eq!(
            seen.rules.cards.readback.confirmed_copy, confirmed,
            "{name}"
        );
        round.on_frame(at, seen.diagnosis.frame, &seen.rules);
    }
    assert_eq!(round.goals.confirmed_card_operations().copy, 1);
    assert_eq!(round.goals.quota_remaining().copy, 0);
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
    send_from_list(&mut round, 5200, &options, ActionTag::EventCopyReceipt);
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
        InputCommand::Tap(LogicalPoint::new(843, 454))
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
#[ignore = "requires a CN unique-card warning capture and local runtime assets"]
fn real_flash_unique_warning_is_recognized_without_ocr() {
    use sugar_core::PageId;

    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let frame =
        RgbaFrame::new(image(&required_path("SUGAR_AUDIT_FLASH_WARNING")).into_raw()).unwrap();
    let seen = observer
        .observe(&frame, 1, &compiled.round, &GoalLedger::new(compiled.goals))
        .unwrap();
    assert!(matches!(
        seen.diagnosis.frame.page,
        PageId::Confirmation | PageId::NetworkDialog
    ));
    assert!(
        seen.rules.cards.flash_unique_warning,
        "{:?}",
        seen.diagnosis
    );
}

#[test]
#[ignore = "requires an actual CN dice refill prompt and local assets"]
fn real_dice_refill_frame_can_only_offer_crystal_cancel() {
    use sugar_core::{InputCommand, LogicalPoint};

    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let original = image(&required_path("SUGAR_AUDIT_DICE_REFILL"));
    for (dx, dy) in [(0, 0), (-3, 0), (0, 2)] {
        observer.clear();
        let compiled = compile(&mut observer, |_| {});
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let mut pixels = original.clone();
        image::imageops::replace(&mut pixels, &original, dx, dy);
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
#[ignore = "requires the local CN refresh popup, dice refill prompt and runtime assets"]
fn live_confirmation_hint_skips_body_ocr_but_keeps_independent_recharge_detection() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use sugar_core::{CrystalSpend, PageId};
    use sugar_vision::{Crop, OcrLine, OcrProvider, OcrResult, OcrSite};

    struct CountingDialog {
        calls: Arc<AtomicUsize>,
        body: &'static str,
    }

    impl OcrProvider for CountingDialog {
        fn supports(&self, site: OcrSite) -> bool {
            site == OcrSite::CrystalDialog
        }

        fn recognize(&self, site: OcrSite, _crop: Crop<'_>) -> Option<OcrResult> {
            if !self.supports(site) {
                return None;
            }
            self.calls.fetch_add(1, Ordering::Relaxed);
            Some(OcrResult::Text(vec![OcrLine {
                text: self.body.into(),
                rect: Some([210., 140., 540., 168.]),
            }]))
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let mut ordinary = LiveObserver::load(
        required_path("SUGAR_AUDIT_ASSETS"),
        Config::default(),
        CountingDialog {
            calls: Arc::clone(&calls),
            body: "确定要消耗信用点更新商品吗？",
        },
        None,
    )
    .unwrap();
    let compiled = compile(&mut ordinary, |_| {});
    let goals = GoalLedger::new(compiled.goals);
    let paid = RgbaFrame::new(image(&required_path("SUGAR_AUDIT_PAID_REFRESH_DIALOG")).into_raw())
        .unwrap();
    let baseline = ordinary.observe(&paid, 1, &compiled.round, &goals).unwrap();
    assert_eq!(baseline.diagnosis.frame.page, PageId::Confirmation);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let skipped = ordinary
        .observe_with_confirmation_hint(&paid, 2, &compiled.round, &goals, true)
        .unwrap();
    assert_eq!(skipped.diagnosis.frame.page, PageId::Confirmation);
    assert!(skipped.rules.dialog_ocr_lines.is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    let mut charge = LiveObserver::load(
        required_path("SUGAR_AUDIT_ASSETS"),
        Config::default(),
        CountingDialog {
            calls: Arc::clone(&calls),
            body: "时之发条充能",
        },
        None,
    )
    .unwrap();
    let mut pixels = image(&required_path("SUGAR_AUDIT_DICE_REFILL"));
    for y in 232..244 {
        for x in 523..532 {
            pixels.put_pixel(x, y, image::Rgba([232, 232, 232, 255]));
        }
    }
    let edited = RgbaFrame::new(pixels.into_raw()).unwrap();
    let guarded = charge
        .observe_with_confirmation_hint(&edited, 1, &compiled.round, &goals, true)
        .unwrap();
    assert_eq!(guarded.diagnosis.frame.page, PageId::Dice);
    assert_eq!(
        guarded.diagnosis.proof.as_deref(),
        Some("crystal-recharge-ocr")
    );
    assert_eq!(
        guarded.diagnosis.frame.flags.crystal_spend,
        Some(CrystalSpend::ConfirmOnly)
    );
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    let mut no_ocr =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let guarded = no_ocr
        .observe_with_confirmation_hint(&edited, 1, &compiled.round, &goals, true)
        .unwrap();
    assert_eq!(guarded.diagnosis.frame.page, PageId::Dice);
    assert_eq!(
        guarded.diagnosis.proof.as_deref(),
        Some("crystal-recharge-fixed-panel")
    );
    assert!(matches!(
        guarded.diagnosis.frame.flags.crystal_spend,
        Some(CrystalSpend::Cancel(_) | CrystalSpend::ConfirmOnly)
    ));

    let mut hidden_cancel = image(&required_path("SUGAR_AUDIT_DICE_REFILL"));
    for y in 535..608 {
        for x in 242..636 {
            hidden_cancel.put_pixel(x, y, image::Rgba([72, 72, 72, 255]));
        }
    }
    let hidden_cancel = RgbaFrame::new(hidden_cancel.into_raw()).unwrap();
    let guarded = no_ocr
        .observe_with_confirmation_hint(&hidden_cancel, 2, &compiled.round, &goals, true)
        .unwrap();
    assert_eq!(guarded.diagnosis.frame.page, PageId::Dice);
    assert_eq!(
        guarded.diagnosis.frame.flags.crystal_spend,
        Some(CrystalSpend::ConfirmOnly)
    );
}

#[test]
#[ignore = "requires a real CN extra reward dialog and local OCR"]
fn known_action_hint_does_not_skip_validation_card_dialog_text() {
    let mut observer = observer();
    let compiled = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(compiled.goals);
    let panel = fixture("回归样本/奖励/验证卡额外奖励/after-open.png");
    let image = RgbaFrame::new(panel.into_raw()).unwrap();
    let baseline = observer
        .observe(&image, 1, &compiled.round, &goals)
        .unwrap();
    assert!(baseline.rules.common.extra_reward.dialog);
    assert!(!baseline.rules.common.extra_reward.unavailable);
    assert!(baseline.rules.common.extra_reward.existing_card_text);
    let hinted = observer
        .observe_with_confirmation_hint(&image, 2, &compiled.round, &goals, true)
        .unwrap();
    assert!(!hinted.rules.dialog_ocr_lines.is_empty());
    assert!(hinted.rules.common.extra_reward.existing_card_text);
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
        ActionTag::EventConfirm,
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
            assert_eq!(intent.action, ActionTag::EventConfirm);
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
            ActionTag::EventConfirm,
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
    use sugar_core::{
        FrameSnapshot, InputCommand, LogicalPoint, PageId, modal::ModalMeaning,
        round::RoundObservation,
    };

    let models = hybrid_models();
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
    assert_eq!(
        seen.rules.common.modal.ocr_meaning,
        Some(ModalMeaning::FreeCardSkip)
    );
    assert_eq!(
        seen.rules.cards.readback.removal_modal,
        Some(sugar_core::reward_flow::RemovalModal::Skip),
        "the fixture must exercise the ambiguous removal glyph"
    );
    let mut sequence = 3;
    let action = play(
        &mut observer,
        &mut round,
        pixels,
        &mut sequence,
        950,
        ActionTag::DismissModal,
    );
    assert_eq!(action.input, InputCommand::Tap(LogicalPoint::new(843, 454)));
}

#[test]
#[ignore = "requires the two archived checkbox frames and local assets"]
fn real_mask_engraving_modal_reads_both_checkbox_states_without_ocr() {
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let ledger = GoalLedger::new(compiled.goals);
    for (i, (name, checked)) in [
        ("checkbox-unchecked_800971dc6239.png", false),
        ("checkbox-checked_7c6b12bfd705.png", true),
    ]
    .into_iter()
    .enumerate()
    {
        let path = required_path("SUGAR_AUDIT_MASK_CONFIRM").join(name);
        let pixels = RgbaFrame::new(image(&path).into_raw()).unwrap();
        let seen = observer
            .observe(&pixels, i as u64 + 1, &compiled.round, &ledger)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::Confirmation);
        assert_eq!(seen.rules.common.modal.hide_checked, Some(checked));
        assert_eq!(
            seen.rules.common.modal.hide_checkbox,
            Some(sugar_core::LogicalPoint::new(540, 383))
        );
    }
}

#[test]
#[ignore = "requires the D5.1 S3 gold sweep and clear right-hand preset"]
fn flash_right_pin_wins_during_the_gold_sweep() {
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
    let root = required_path("SUGAR_D51_LIVE");
    let mut chosen = None;
    for (i, file) in [
        "2887-page-37",
        "2892-FlashEffectChoose",
        "2892-card-loaded",
        "2906-FlashEffectChoose",
    ]
    .iter()
    .enumerate()
    {
        let seq = i as u64 + 1;
        let cards =
            RgbaFrame::new(image(&root.join(format!("223445-{file}.png"))).into_raw()).unwrap();
        let seen = observer
            .observe(&cards, seq, &round.config, &round.goals)
            .unwrap();
        eprintln!(
            "{file} {:?} {:?}",
            seen.rules.cards.recommendations, seen.rules.cards.flash_visible
        );
        if i >= 2 {
            assert_eq!(seen.rules.cards.recommendations[2], Some(true));
        }
        if let EngineStep::Act(a) = round
            .on_frame([0, 527, 750, 857][i], seen.diagnosis.frame, &seen.rules)
            .engine
        {
            assert!(chosen.is_none());
            chosen = Some(a.input);
        }
    }
    assert_eq!(
        chosen,
        Some(sugar_core::InputCommand::Tap([969, 333].into()))
    );
}

#[test]
#[ignore = "requires the local R12 blank flash captures and runtime assets"]
fn r12_blank_flash_keeps_the_selected_slot_and_exits_after_feedback() {
    use sugar_core::{InputCommand, LogicalPoint, PageId, Watchdog};

    let mut observer = observer_with(hybrid_models());
    let captures = fs::read_to_string(required_path("SUGAR_R12_BLANK_FRAMES")).unwrap();
    let blanks: Vec<_> = captures
        .lines()
        .map(|path| RgbaFrame::new(image(Path::new(path)).into_raw()).unwrap())
        .collect();
    assert_eq!(blanks.len(), 13);
    let player_timings: Vec<Vec<u64>> =
        serde_json::from_slice(&fs::read(required_path("SUGAR_R12_PLAYER_TIMINGS")).unwrap())
            .unwrap();
    let pin_path = required_path("SUGAR_R12_PINNED_FRAME");
    let pinned = [
        pin_path.clone(),
        pin_path.with_file_name("006650-FlashEffectChoose.png"),
    ]
    .map(|path| RgbaFrame::new(image(&path).into_raw()).unwrap());
    let mut compiled = compile(&mut observer, |_| {});
    compiled.engine.watchdog = Watchdog::Recover;
    compiled.round.cards.enabled = true;
    let goals = GoalLedger::new(compiled.goals);
    let mut replay = |name: &str,
                      times: &[u64],
                      first: (&RgbaFrame, bool),
                      transition: Option<(u64, &RgbaFrame, bool)>,
                      choices: &[(u64, u16)],
                      exit_at: Option<u64>| {
        let mut round = Round::new(compiled.engine, compiled.round.clone(), goals.clone(), 0);
        let mut next = 0;
        for (seq, &at) in times.iter().enumerate() {
            let (pixels, blank) = transition
                .filter(|&(start, ..)| at >= start)
                .map_or(first, |(_, pixels, blank)| (pixels, blank));
            let seen = observer
                .observe(pixels, seq as u64 + 1, &round.config, &round.goals)
                .unwrap();
            assert_eq!(seen.diagnosis.frame.page, PageId::FlashEffect, "{name}");
            let cards = &seen.rules.cards;
            assert_eq!(cards.flash_blank_candidate, blank, "{name} at {at}");
            match round.on_frame(at, seen.diagnosis.frame, &seen.rules).engine {
                EngineStep::Act(action) if action.action == ActionTag::FlashEffectChoose => {
                    let &(expected_at, x) = choices.get(next).expect(name);
                    assert_eq!(at, expected_at, "{name}");
                    assert_eq!(
                        action.input,
                        InputCommand::Tap(LogicalPoint::new(x, 333)),
                        "{name}"
                    );
                    next += 1;
                    round.control(
                        at + 1,
                        EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                    );
                    if next == choices.len() && exit_at.is_none() {
                        return;
                    }
                }
                EngineStep::Act(action) => {
                    assert_eq!(Some(at), exit_at, "{name}");
                    assert_eq!(next, choices.len(), "{name}");
                    if cards.skip_ready == Some(true) || cards.flash_right_skip_ready == Some(true)
                    {
                        assert_eq!(action.action, ActionTag::FlashEffectSkip, "{name}");
                    } else {
                        assert_eq!(action.action, ActionTag::RecoveryBack, "{name}");
                        assert_eq!(action.input, InputCommand::Back, "{name}");
                    }
                    eprintln!("{name}: {at}ms {:?}", action.action);
                    return;
                }
                EngineStep::Wait(_) => {}
                other => panic!("{name} at {at}: {other:?}"),
            }
        }
        panic!("{name}: replay ended with {next} choices, expected {choices:?}, exit {exit_at:?}");
    };
    let times: Vec<_> = (0..=14_000).step_by(500).collect();
    for (index, blank) in blanks.iter().enumerate() {
        replay(
            &format!("blank/{index}"),
            &times,
            (blank, true),
            None,
            &[(8500, 646), (10_000, 646)],
            Some(11_500),
        );
        for (pin_index, pin) in pinned.iter().enumerate() {
            replay(
                &format!("pin/{pin_index}/then-blank/{index}"),
                &times,
                (pin, false),
                Some((1500, blank, true)),
                &[(1000, 323), (2500, 323)],
                Some(4000),
            );
        }
    }
    for (index, pin) in pinned.iter().enumerate() {
        replay(
            &format!("pin/{index}"),
            &times,
            (pin, false),
            None,
            &[(1000, 323)],
            None,
        );
        for first_pin in [2500, 5500, 7000] {
            replay(
                &format!("pin/{index}/late/{first_pin}"),
                &times,
                (&blanks[1], true),
                Some((first_pin, pin, false)),
                &[(first_pin + 500, 323)],
                None,
            );
        }
    }
    replay(
        "restores-after-two-taps",
        &times,
        (&blanks[1], true),
        Some((11_000, &pinned[0], false)),
        &[(8500, 646), (10_000, 646), (12_000, 323)],
        None,
    );
    // Logs have timing but no matching original frames. Reuse a known backdrop.
    assert_eq!(player_timings.len(), 2);
    for (times, first) in player_timings.iter().zip([8462, 8613]) {
        replay(
            &format!("player-timing/{first}"),
            times,
            (&blanks[1], true),
            None,
            &[(first, 646), (first + 1500, 646)],
            Some(first + 3000),
        );
    }
}

#[test]
#[ignore = "requires the photographed S3 flash cards after the D5.1 sweep"]
fn flash_single_frame_glint_does_not_select_an_unpinned_card() {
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
    let cards = RgbaFrame::new(image(&required_path("SUGAR_FLASH_SWEEP")).into_raw()).unwrap();
    for seq in 1..=24 {
        let mut seen = observer
            .observe(&cards, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::FlashEffect);
        assert!(!seen.rules.cards.recommendations.contains(&Some(true)));
        // The screenshot was taken after dispatch. Inject the inferred single-frame false pin.
        if seq == 4 {
            seen.rules.cards.recommendations[0] = Some(true);
        }
        if let EngineStep::Act(a) = round
            .on_frame((seq - 1) * 106, seen.diagnosis.frame, &seen.rules)
            .engine
        {
            assert_eq!(a.input, sugar_core::InputCommand::Tap([646, 333].into()));
            return;
        }
    }
    panic!("no selection on clear cards");
}

#[test]
#[ignore = "requires D5 flash frames, performance timeline and D3/D4 loaded cards"]
fn flash_fade_then_loaded_cards_follow_the_four_live_timelines() {
    let root = required_path("SUGAR_D5_LIVE");
    let times: std::collections::HashMap<u64, u64> = fs::read_to_string(root.join("frames.jsonl"))
        .unwrap()
        .lines()
        .map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            (
                row["sequence"].as_u64().unwrap(),
                row["captureStartUs"].as_u64().unwrap() / 1000,
            )
        })
        .collect();
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let ledger = GoalLedger::new(compiled.goals);
    let clear = image(&required_path("SUGAR_D34_FLASH"));
    for (start, first, slot) in [
        (659, 664, 2),
        (2708, 2709, 1),
        (2939, 2944, 0),
        (3932, 3937, 0),
    ] {
        let mut run = Round::new(compiled.engine, compiled.round.clone(), ledger.clone(), 0);
        let fading =
            RgbaFrame::new(image(&root.join(format!("220320-{start}-page-37.png"))).into_raw())
                .unwrap();
        for seq in start..=first {
            let mut seen = observer
                .observe(&fading, seq, &run.config, &run.goals)
                .unwrap();
            let card = &mut seen.rules.cards;
            assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::FlashEffect);
            assert_eq!(card.flash_visible, [None; 3], "{seq}");
            assert!(!card.recommendations.contains(&Some(true)));
            // The exact tap frame wasn't archived. Inject a transient pin into the real fade.
            if seq == first {
                card.recommendations[slot] = Some(true);
            }
            let result = run.on_frame(
                times[&seq] - times[&start],
                seen.diagnosis.frame,
                &seen.rules,
            );
            assert!(
                !matches!(result.engine, EngineStep::Act(_)),
                "{seq}: {:?}",
                result.engine
            );
        }
        let mut sequence = first;
        let choice = play(
            &mut observer,
            &mut run,
            clear.clone(),
            &mut sequence,
            times[&first] - times[&start] + 100,
            ActionTag::FlashEffectChoose,
        );
        assert_eq!(
            choice.input,
            sugar_core::InputCommand::Tap([646, 333].into())
        );
        assert!(sequence - first <= 9);
    }
    let mut round = Round::new(compiled.engine, compiled.round, ledger, 0);
    let mut sequence = 0;
    let preset = play(
        &mut observer,
        &mut round,
        image(&required_path("SUGAR_AUDIT_FLASH_PIN")),
        &mut sequence,
        0,
        ActionTag::FlashEffectChoose,
    );
    assert_eq!(
        preset.input,
        sugar_core::InputCommand::Tap([323, 333].into())
    );
    assert!(sequence <= 3);
}

#[test]
#[ignore = "requires local F06 flash captures"]
fn flash_f06_timing_replays_loaded_cards_and_an_ignored_early_tap() {
    use sugar_core::{InputCommand, PageId};
    let root = required_path("SUGAR_H02_LIVE").join("navend");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    // These are sampled images, not the original decision frames. Inject an
    // input blackout and a deterministic transition to compare the same traces.
    let mut mismatches = Vec::new();
    for (label, first, clear, switch_ms, accepts_ms, expected) in [
        (
            "whiteout",
            "001392-p37",
            "001399-FlashEffectChoose",
            525,
            1000,
            [646, 333],
        ),
        ("gold", "008724-p38", "008733-p38", 945, 1000, [645, 299]),
        (
            "loaded",
            "001399-FlashEffectChoose",
            "001399-FlashEffectChoose",
            0,
            0,
            [646, 333],
        ),
        (
            "offset",
            "002668-FlashEffectChoose",
            "002668-FlashEffectChoose",
            0,
            0,
            [321, 319],
        ),
        ("late", "005895-p38", "005904-p38", 945, 1000, [321, 299]),
    ] {
        let load = |name: &str| {
            RgbaFrame::new(image(&root.join(format!("{name}.png"))).into_raw()).unwrap()
        };
        let (initial, loaded, next) = (load(first), load(clear), load("001444-p23"));
        let mut run = Round::new(
            compiled.engine,
            compiled.round.clone(),
            GoalLedger::new(compiled.goals.clone()),
            0,
        );
        let mut taps = vec![];
        let mut accepted = false;
        let mut exit = None;
        for seq in 1..=61 {
            let now = (seq - 1) * 105;
            let pixels = if accepted {
                &next
            } else if now < switch_ms {
                &initial
            } else {
                &loaded
            };
            let seen = observer
                .observe(pixels, seq, &run.config, &run.goals)
                .unwrap();
            let page = seen.diagnosis.frame.page;
            let step = run.on_frame(now, seen.diagnosis.frame, &seen.rules);
            if accepted && page == PageId::Settlement && run.engine.current_page() == Some(page) {
                exit = Some(now);
                break;
            }
            if let EngineStep::Act(a) = step.engine {
                assert_eq!(a.action, ActionTag::FlashEffectChoose);
                taps.push((now, a.input));
                run.control(
                    now + 55,
                    EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                );
                accepted = now >= accepts_ms;
            }
        }
        eprintln!("{label}: {taps:?} exit={exit:?}");
        if taps.len() != 1 || taps[0].1 != InputCommand::Tap(expected.into()) || exit.is_none() {
            mismatches.push(label);
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:?}");
}

#[test]
#[ignore = "requires H02 local flash captures and annotated CN pins"]
fn flash_f06_sweep_is_not_a_pin_and_real_presets_survive() {
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(compiled.goals);
    let pins: Vec<(PathBuf, Option<usize>)> =
        serde_json::from_slice(&fs::read(required_path("SUGAR_H02_PINS")).unwrap()).unwrap();
    assert!(!pins.is_empty());
    let root = required_path("SUGAR_H02_LIVE");
    let mut failures = vec![];
    for (path, expected) in pins.into_iter().chain(
        [
            ("navend/008724-p38.png", None),
            ("navend/008725-FlashEffectChoose.png", None),
            ("navend/008733-p38.png", None),
            ("navend/008748-FlashEffectChoose.png", None),
            ("navend/005895-p38.png", None),
            // The gold wash turns the left pin yellow. Its white needle is still visible.
            ("navend/005904-p38.png", Some(0)),
            ("navend/005952-FlashEffectChoose.png", Some(0)),
            ("navend/000649-FlashEffectChoose.png", None),
            ("navend/001399-FlashEffectChoose.png", Some(1)),
            ("navend/006635-FlashEffectChoose.png", Some(0)),
            ("navend/002668-FlashEffectChoose.png", Some(3)),
            ("nav3/001055-p38.png", None),
            ("nav3/005273-p38.png", None),
            ("nav3/004965-p37.png", None),
            ("nav3/009233-FlashEffectChoose.png", Some(1)),
            ("nav5/003290-FlashEffectChoose.png", Some(2)),
        ]
        .map(|(path, pin)| (root.join(path), pin)),
    ) {
        let cards = RgbaFrame::new(image(&path).into_raw()).unwrap();
        let seen = observer
            .observe(&cards, 1, &compiled.round, &goals)
            .unwrap();
        assert!(matches!(
            seen.diagnosis.frame.page,
            sugar_core::PageId::FlashEffect | sugar_core::PageId::FlashEffectNext
        ));
        let found = seen
            .rules
            .cards
            .recommendations
            .iter()
            .enumerate()
            .filter_map(|(i, p)| (*p == Some(true)).then_some(i))
            .collect::<Vec<_>>();
        if found != expected.into_iter().collect::<Vec<_>>() {
            failures.push((path, expected, found));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
#[ignore = "requires SUGAR_S5_RUN and the F04-1 flash originals"]
fn flash_gold_pin_beats_skip_but_the_animated_border_is_not_a_pin() {
    let root = required_path("SUGAR_H02_LIVE").join("navend");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let left = image(&root.join("005904-p38.png"));
    // The S5 side capture is after Skip, with the modal already open.
    // Replay just the unobscured corner on a live, unpinned three-card board.
    let dialog = image(&required_path("SUGAR_S5_RUN").join("013763-FlashEffectSkip.png"));
    let bare = image(
        &required_path("SUGAR_S5_RUN").join("021855-fx38-1797162248042373-1797162248438068.png"),
    );
    let mut right = bare.clone();
    for y in 120..170 {
        for x in 1075..1120 {
            right.put_pixel(x, y, *dialog.get_pixel(x, y));
        }
    }
    for (board, x) in [(bare, None), (left, Some(321)), (right, Some(969))] {
        let mut round = Round::new(
            compiled.engine,
            compiled.round.clone(),
            GoalLedger::new(compiled.goals.clone()),
            0,
        );
        let pixels = RgbaFrame::new(board.into_raw()).unwrap();
        let mut chosen = None;
        for seq in 1..=32 {
            let seen = observer
                .observe(&pixels, seq, &round.config, &round.goals)
                .unwrap();
            assert_eq!(
                seen.diagnosis.frame.page,
                sugar_core::PageId::FlashEffectNext
            );
            if let EngineStep::Act(a) = round
                .on_frame(seq * 110, seen.diagnosis.frame, &seen.rules)
                .engine
            {
                chosen = Some((a.action, a.input));
                break;
            }
        }
        let (action, point) = match x {
            None => (ActionTag::FlashEffectSkip, [1160, 669]),
            Some(x) => (ActionTag::FlashEffectChoose, [x, 299]),
        };
        assert_eq!(
            chosen,
            Some((action, sugar_core::InputCommand::Tap(point.into())))
        );
    }
}

#[test]
#[ignore = "requires annotated CN originals and local assets"]
fn flash_badges_replay_without_ocr() {
    use serde::Deserialize;
    use sugar_core::{PageId, reward_cards::FlashBadge};

    #[derive(Deserialize)]
    struct Case {
        path: PathBuf,
        expected: [Option<bool>; 3],
    }
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let ledger = GoalLedger::new(compiled.goals);
    let rows: Vec<Case> =
        serde_json::from_slice(&fs::read(required_path("SUGAR_AUDIT_FLASH_BADGES")).unwrap())
            .unwrap();
    for (index, row) in rows.into_iter().enumerate() {
        let pixels = RgbaFrame::new(image(&row.path).into_raw()).unwrap();
        let seen = observer
            .observe(&pixels, index as u64 + 1, &compiled.round, &ledger)
            .unwrap();
        assert!(
            matches!(
                seen.diagnosis.frame.page,
                PageId::FlashEffect | PageId::FlashEffectNext
            ),
            "{:?}: {:?}",
            row.path,
            seen.diagnosis.frame
        );
        assert_eq!(
            seen.rules
                .cards
                .flash_badges
                .map(|b| b.map(|badge| badge == FlashBadge::Divine)),
            row.expected,
            "{:?}",
            row.path
        );
    }
    for (env, expected, point) in [
        (
            "SUGAR_AUDIT_FLASH_MIXED",
            ActionTag::FlashEffectChoose,
            [321, 299],
        ),
        (
            "SUGAR_AUDIT_S5_FLASH_REWARD",
            ActionTag::FlashEffectSkip,
            [1160, 669],
        ),
    ] {
        let mut round = Round::new(compiled.engine, compiled.round.clone(), ledger.clone(), 0);
        let mut sequence = 0;
        let intent = play(
            &mut observer,
            &mut round,
            image(&required_path(env)),
            &mut sequence,
            0,
            expected,
        );
        assert_eq!(
            intent.input,
            sugar_core::InputCommand::Tap(point.into()),
            "{env}"
        );
    }
}

#[test]
#[ignore = "requires the photographed CN flash result and memory-limit dialog and local OCR"]
fn flash_reward_confirms_only_its_own_memory_limit_dialog() {
    use sugar_core::{InputCommand, LogicalPoint};

    let mut observer = observer();
    let compiled = compile(&mut observer, |_| {});
    let mut result = image(&required_path("SUGAR_AUDIT_S5_FLASH_REWARD"));
    // Simulate an all-divine board with no skip button, preserving the original badges.
    for y in 640..700 {
        for x in 1058..1266 {
            result.put_pixel(x, y, image::Rgba([30, 24, 16, 255]));
        }
    }
    let original = image(&required_path("SUGAR_AUDIT_S5_FLASH_LIMIT"));
    let mut altered = original.clone();
    // Hide legacy outer-edge probes without touching the body or footer text.
    for (x, y) in [
        (33, 225),
        (640, 225),
        (1247, 225),
        (33, 409),
        (1247, 409),
        (277, 429),
        (604, 429),
        (678, 429),
        (1004, 429),
    ] {
        altered.put_pixel(x, y, image::Rgba([112, 61, 152, 255]));
    }
    for (modal, expected_proof) in [
        (original, "rule-source:504"),
        (altered, "reward-memory-limit-dialog"),
    ] {
        let mut round = Round::new(
            compiled.engine,
            compiled.round.clone(),
            GoalLedger::new(compiled.goals.clone()),
            0,
        );
        let evidence = observer
            .observe(
                &RgbaFrame::new(modal.clone().into_raw()).unwrap(),
                0,
                &round.config,
                &round.goals,
            )
            .unwrap();
        assert_eq!(evidence.diagnosis.proof.as_deref(), Some(expected_proof));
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
            result.clone(),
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
            InputCommand::Tap(LogicalPoint::new(843, 454))
        );
    }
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
            .observe_with_confirmation_hint(
                &frame,
                *sequence,
                &round.config,
                &round.goals,
                round.can_skip_confirmation_ocr(now),
            )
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
#[ignore = "requires CN event equipment captures and the local OCR bundle"]
fn e01_event_gear_rereads_the_current_item_before_assigning() {
    use sugar_core::{
        FrameSnapshot, GearChoice, GearSlot, GoalActor, GoalTarget, PageId, round::RoundObservation,
    };
    let mut observer = observer_with(hybrid_models());
    let root = required_path("SUGAR_AUDIT_ASCRIPT_ROOT")
        .join("assets/素材库/原图/国服/简体/装备/饰品/传说");
    let names = ["疯子的艺术作品", "使团的证物"];
    let photos = ["9195e85d7354bdf5", "e3717a7856728306"]
        .into_iter()
        .zip(names)
        .map(|(hash, name)| {
            RgbaFrame::new(
                image(&root.join(format!("{name}/事件奖励分配页_{hash}.png"))).into_raw(),
            )
            .unwrap()
        })
        .collect::<Vec<_>>();
    let slot = GearSlot::Accessory;
    for change in [false, true] {
        let mut cfg = compile(&mut observer, |_| {});
        cfg.goals.targets = vec![
            GoalTarget::gear_priorities(
                slot,
                true,
                names
                    .iter()
                    .map(|name| GearChoice {
                        name: (*name).into(),
                        display_name: name.to_string(),
                        quality: None,
                    })
                    .collect(),
            )
            .unwrap(),
        ];
        cfg.goals.actor = GoalActor::Top;
        cfg.round.equipment.enabled = true;
        cfg.round.equipment.actor = GoalActor::Top;
        cfg.round.recipient.enabled = true;
        cfg.round.recipient.actor = GoalActor::Top;
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        let mut actions = Vec::new();
        for seq in 1..=8 {
            let now = (seq - 1) * 250;
            let index = usize::from(change && seq >= 3);
            let seen = observer
                .observe(&photos[index], seq, &round.config, &round.goals)
                .unwrap();
            let mut view = seen.rules;
            let frame = seen.diagnosis.frame;
            assert_eq!(frame.page, PageId::EquipmentRecipient);
            assert_ne!(frame.subtype, Some(1));
            assert_eq!(
                view.equipment.recipient.name.as_ref().unwrap().as_str(),
                names[index]
            );
            // The photos are from different rewards. Inject only the actor highlight,
            // ready button and delivery, not the gear identity or the ledger result.
            view.recipient.selected = [Some(seq > 2), Some(false), Some(false)];
            view.recipient.free_ready = Some(seq > 2);
            let step = round.on_frame(now, frame, &view).engine;
            println!("{change} t={now}: {step:?}");
            if let EngineStep::Act(intent) = step {
                actions.push(intent.action);
                round.control(
                    now + 1,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
                if intent.action == ActionTag::FreeRewardConfirm {
                    break;
                }
            }
        }
        assert!(round.goals.worn_gear(slot).is_none());
        assert_eq!(actions.last(), Some(&ActionTag::FreeRewardConfirm));
        for i in 9..=10 {
            round.on_frame(
                i * 250,
                FrameSnapshot::known(i, PageId::Story),
                &RoundObservation::default(),
            );
        }
        assert_eq!(
            round.goals.worn_gear(slot).map(|w| w.name.as_str()),
            Some(names[usize::from(change)]),
            "{actions:?}"
        );
        assert_eq!(round.goals.gear_targets(slot).len(), usize::from(change));
    }
}

#[test]
#[ignore = "requires CN free gear, a notification frame, S3 settings and hybrid OCR"]
fn e01_mark_only_free_assignment_reads_the_late_equipment_banner() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use sugar_core::{GearSlot, GoalActor, PageId, reward_equipment::EngravingRead};
    use sugar_vision::{Crop, OcrLine, OcrProvider, OcrResult, OcrSite};
    // No photographed free equipment banner yet. Keep the real notification
    // layout and supply only the two OCR responses at their original crops.
    struct Banner(Arc<AtomicUsize>);
    impl OcrProvider for Banner {
        fn supports(&self, site: OcrSite) -> bool {
            site == OcrSite::ItemTitle
        }
        fn recognize(&self, site: OcrSite, crop: Crop<'_>) -> Option<OcrResult> {
            let r = crop.rect();
            if !self.supports(site) || !(566..700).contains(&r.x) {
                return None;
            }
            let text = match r.y {
                62..101 => "获得装备",
                170..205 if self.0.fetch_add(1, Ordering::Relaxed) >= 2 => "情感面具",
                _ => return None,
            };
            Some(OcrResult::Text(vec![OcrLine {
                text: text.into(),
                rect: None,
            }]))
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mut banner = LiveObserver::load(
        required_path("SUGAR_AUDIT_ASSETS"),
        Config {
            season: Some(3),
            ..Config::default()
        },
        Banner(calls.clone()),
        None,
    )
    .unwrap();
    let mut observer = observer_with(hybrid_models());
    let mut settings: serde_json::Value =
        serde_json::from_slice(&fs::read(required_path("SUGAR_D63_SETTINGS")).unwrap()).unwrap();
    for field in ["c7", "c10", "c13"] {
        settings["values"][field] = false.into();
    }
    settings["seasonOptions"]["targetEnabled"]["mask"] = false.into();
    settings["seasonOptions"]["s3"]["gear"] = serde_json::json!(["迅捷增伤", "", ""]);
    settings["seasonOptions"]["s3"]["gearStrict"] = serde_json::json!([true, false, false]);
    let cfg = compile(&mut observer, |v| *v = settings);
    let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
    assert_eq!(round.config.run_element(), Some(3));
    assert!(
        GearSlot::ALL
            .into_iter()
            .all(|slot| round.goals.item(GoalKind::Gear(slot)).is_none())
    );
    assert!(round.goals.progress_known(GoalKind::Engraving));
    assert_eq!(
        round.goals.item(GoalKind::Engraving).unwrap().remaining(),
        1
    );
    let root = required_path("SUGAR_AUDIT_ASCRIPT_ROOT").join("assets/素材库/原图");
    let photo = |p: &str| RgbaFrame::new(image(&root.join(p)).into_raw()).unwrap();
    let detail = photo("国服/简体/装备刻印/光刻/rr_lux_03/历史实图_20c9b0b879cfa193.png");
    let notice = RgbaFrame::new(
        image(&required_path("SUGAR_D6_IMAGES").join("d63-live/001600-1006-page-8.png")).into_raw(),
    )
    .unwrap();
    let actor = match round.goals.actor() {
        GoalActor::Top => 0,
        GoalActor::Middle => 1,
        GoalActor::Bottom => 2,
    };
    let mut selected = false;
    let mut sent = false;
    for seq in 1..=12 {
        let now = seq * 250;
        let mut seen = observer
            .observe(&detail, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::EquipmentRecipient);
        assert_ne!(seen.diagnosis.frame.subtype, Some(1));
        assert_eq!(
            seen.rules.equipment.recipient.mark,
            EngravingRead::Known("迅捷增伤".into())
        );
        seen.rules.recipient.selected = [Some(false); 3];
        seen.rules.recipient.selected[actor] = Some(selected);
        seen.rules.recipient.free_ready = Some(selected);
        if let EngineStep::Act(action) = round
            .on_frame(now, seen.diagnosis.frame, &seen.rules)
            .engine
        {
            round.control(
                now + 1,
                EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
            );
            match action.action {
                ActionTag::SelectCard => selected = true,
                ActionTag::FreeRewardConfirm if selected => {
                    sent = true;
                    break;
                }
                _ => panic!("{action:?}"),
            }
        }
    }
    assert!(sent);
    for i in 0..4 {
        let seen = banner
            .observe_with_hints(
                &notice,
                20 + i,
                &round.config,
                &round.goals,
                false,
                round.engine.expects_free_equipment(),
            )
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::Notice);
        assert_eq!(calls.load(Ordering::Relaxed), (i + 1).min(3) as usize);
        round.on_frame(3100 + i * 110, seen.diagnosis.frame, &seen.rules);
        assert_eq!(
            round.goals.slot_engraving(GearSlot::Armor).is_some(),
            i >= 2
        );
    }
    assert_eq!(
        round
            .goals
            .worn_gear(GearSlot::Armor)
            .unwrap()
            .name
            .as_str(),
        "情感面具"
    );
    assert_eq!(
        round.goals.item(GoalKind::Engraving).unwrap().remaining(),
        0
    );
}

#[test]
#[ignore = "requires the CN two-weapon shelf and hybrid OCR"]
fn e02_shelf_respects_both_ds1_weapon_orders_at_the_original_coordinates() {
    use sugar_core::{GearSlot, InputCommand, LogicalPoint};
    let mut observer = observer_with(hybrid_models());
    let capture=image(&required_path("SUGAR_AUDIT_ASCRIPT_ROOT").join(
        "checks/evidence/20261125-v3-018-test-collection/cn/1795601724-7cc69318/商店_装备变体_货架/000085-002812.png"
    ));
    let dagger = "欺骗暗影的匕首";
    let tooth = "阿萨辛之牙";
    for (order, point) in [
        ([tooth, dagger], LogicalPoint::new(1080, 579)),
        ([dagger, tooth], LogicalPoint::new(580, 611)),
    ] {
        let cfg = compile(&mut observer, |v| {
            for index in [3, 10, 13, 17, 20] {
                v["values"][format!("c{index}")] = false.into();
            }
            v["values"]["c7"] = true.into();
            v["values"]["c22"] = 1.into();
            v["values"]["c23"] = 0.into();
            v["modeChoices"][1] = "0".into();
            v["values"]["c40"] = 8.into();
            v["equipmentChoices"]["weapon"] = serde_json::json!(order);
            v["runOptions"]["shopRemovalLimit"] = true.into();
            v["runOptions"]["shopRemovalMinimum"] = 3000.into();
        });
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        assert_eq!(
            round.goals.gear_targets(GearSlot::Weapon)[0].as_str(),
            order[0]
        );
        let raw = RgbaFrame::new(capture.clone().into_raw()).unwrap();
        let seen = observer
            .observe(&raw, 1, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.rules.shop_item_names[2], Some(dagger.into()));
        assert_eq!(seen.rules.shop_item_names[4], Some(tooth.into()));
        // 只移动两件武器下沿的窄条，价签、名称和刻印保持原位。
        for dy in [-2, 2] {
            let mut shifted = capture.clone();
            for (x, y) in [(599, 569), (1099, 537)] {
                for row in 0_i32..10 {
                    let source = y + (row - dy).clamp(0, 9) as u32;
                    for col in x..x + 125 {
                        shifted.put_pixel(col, y + row as u32, *capture.get_pixel(col, source));
                    }
                }
            }
            let frame = RgbaFrame::new(shifted.into_raw()).unwrap();
            let moved = observer
                .observe(&frame, 1, &round.config, &round.goals)
                .unwrap();
            assert_eq!(
                moved.rules.route.shop.items, seen.rules.route.shop.items,
                "dy={dy}"
            );
            assert_eq!(moved.rules.shop_item_names, seen.rules.shop_item_names);
        }
        let click = play(
            &mut observer,
            &mut round,
            capture.clone(),
            &mut 1,
            0,
            ActionTag::ShopOpen,
        );
        assert_eq!(click.input, InputCommand::Tap(point));
    }
}

#[test]
#[ignore = "requires SUGAR_S5_CHECK shop and safety service captures"]
fn s5_red_prices_skip_only_unaffordable_services() {
    use sugar_core::PageId;
    let root = required_path("SUGAR_S5_CHECK");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let cfg = compile(&mut observer, |settings| {
        *settings =
            serde_json::from_slice(&fs::read(root.join("data/settings.json")).unwrap()).unwrap();
    });
    let ledger = GoalLedger::new(cfg.goals);
    for (seq, (name, page, available)) in [
        ("001650-detail22", PageId::Shop, true),
        ("001726-p21", PageId::Safety, true),
        ("003191-detail22", PageId::Shop, false),
        ("003196-detail22", PageId::Shop, false),
        ("003269-detail21", PageId::Safety, false),
        ("004331-p21", PageId::Safety, false),
        ("004332-detail21", PageId::Safety, false),
    ]
    .into_iter()
    .enumerate()
    {
        let frame = RgbaFrame::new(image(&root.join(format!("s5/{name}.png"))).into_raw()).unwrap();
        let seen = observer
            .observe(&frame, seq as u64 + 1, &cfg.round, &ledger)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, page, "{name}");
        let route = seen.rules.route;
        let offered = if page == PageId::Shop {
            !route.shop.removal_unavailable
        } else {
            route.safety.meditation_allowed
        };
        assert_eq!(offered, available, "{name}");
    }
    // Skipping the unavailable service must still leave the shelf actionable.
    let mut round = Round::new(cfg.engine, cfg.round, ledger, 0);
    play(
        &mut observer,
        &mut round,
        image(&root.join("s5/003191-detail22.png")),
        &mut 20,
        0,
        ActionTag::ShopRefresh,
    );
}

#[test]
#[ignore = "requires S4 safety captures with white skip buttons and local OCR"]
fn b09_white_skip_uses_the_meditation_label_to_choose_the_next_service() {
    let root = required_path("SUGAR_D6_IMAGES").join("v0220");
    let mut observer = observer_with(hybrid_models());
    for (file, expected) in [
        ("000888-SafetyMeditation.png", ActionTag::SafetyRest),
        ("002748-SafetyMeditation.png", ActionTag::SafetyMeditation),
    ] {
        let cfg = compile(&mut observer, |settings| {
            *settings = serde_json::from_slice(&fs::read(root.join("data/settings.json")).unwrap())
                .unwrap();
            settings["runOptions"]["meditationMinimum"] = 0.into();
        });
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        play(
            &mut observer,
            &mut round,
            image(&root.join("s4").join(file)),
            &mut 0,
            0,
            expected,
        );
    }
}

#[test]
#[ignore = "requires SUGAR_H02_LIVE S4 safety captures and local OCR"]
fn b09_s4_rests_on_the_first_actionable_frame_with_a_faint_disabled_label() {
    let root = required_path("SUGAR_H02_LIVE");
    let mut observer = observer_with(hybrid_models());
    let cfg = compile(&mut observer, |settings| {
        *settings =
            serde_json::from_slice(&fs::read(root.join("s4left-settings.json")).unwrap()).unwrap();
    });
    let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
    for (seq, ms, name) in [
        (629, 0, "000629-p21.png"),
        (633, 1028, "000633-p21.png"),
        (637, 2056, "000637-SafetyMeditation.png"),
    ] {
        let frame = RgbaFrame::new(image(&root.join("s4left").join(name)).into_raw()).unwrap();
        let seen = observer
            .observe(&frame, seq, &round.config, &round.goals)
            .unwrap();
        let step = round.on_frame(ms, seen.diagnosis.frame, &seen.rules);
        if seq == 637 {
            let EngineStep::Act(intent) = step.engine else {
                panic!("expected rest on frame 637");
            };
            assert_eq!(intent.action, ActionTag::SafetyRest);
        } else {
            assert!(!matches!(step.engine, EngineStep::Act(_)));
        }
    }
}

fn check_meditation_frames(root: PathBuf, frames: &[(&str, sugar_core::PageId)]) {
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let cfg = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(cfg.goals);
    for (n, &(file, expected)) in frames.iter().enumerate() {
        let frame = RgbaFrame::new(image(&root.join(file)).into_raw()).unwrap();
        let seen = observer
            .observe(&frame, n as u64 + 1, &cfg.round, &goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, expected, "{file}");
        assert_eq!(
            seen.rules.route.safety.exit_ready,
            n + 1 == frames.len(),
            "{file}"
        );
    }
}

#[test]
#[ignore = "requires S5 captures with the orange exit before and after input unlocks"]
fn meditation_exit_waits_for_the_unlocked_controls() {
    use sugar_core::PageId::Safety;
    check_meditation_frames(
        required_path("SUGAR_D6_IMAGES").join("f041-live/s5"),
        &[("003473-p21.png", Safety), ("003499-p21.png", Safety)],
    );
}

#[test]
#[ignore = "requires SUGAR_S4_CHECK meditation and flash captures"]
fn s4_meditation_card_blocks_background_rest_without_gold_glare() {
    use sugar_core::PageId;
    check_meditation_frames(
        required_path("SUGAR_S4_CHECK").join("s4"),
        &[
            ("004756-p21.png", PageId::Safety),
            ("004784-p21.png", PageId::Unknown),
            ("004791-p21.png", PageId::Unknown),
            ("004803-FlashEffectChoose.png", PageId::FlashEffectNext),
            ("004845-p21.png", PageId::Safety),
        ],
    );
}

#[test]
#[ignore = "requires the 0.2.19 Zero meditation and flash captures"]
fn zero_meditation_reveal_hides_safety_until_the_card_is_gone() {
    use sugar_core::PageId;
    check_meditation_frames(
        required_path("SUGAR_ZERO_CROWN").join("zero"),
        &[
            ("010359-p21.png", PageId::Safety),
            ("010388-p21.png", PageId::Unknown),
            ("010393-p21.png", PageId::Unknown),
            ("010408-p38.png", PageId::FlashEffectNext),
            ("010462-p21.png", PageId::Safety),
        ],
    );
}

#[test]
#[ignore = "requires the 0.2.19 Zero free equipment captures"]
fn free_equipment_waits_while_the_refine_bar_is_sliding_in() {
    let root = required_path("SUGAR_ZERO_CROWN").join("zero");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let cfg = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(cfg.goals);
    for (seq, file, complete) in [
        (8390, "008390-p36.png", false),
        (8399, "008399-SelectCard.png", true),
    ] {
        let frame = RgbaFrame::new(image(&root.join(file)).into_raw()).unwrap();
        let seen = observer.observe(&frame, seq, &cfg.round, &goals).unwrap();
        assert_eq!(
            seen.diagnosis.frame.page,
            sugar_core::PageId::EquipmentRecipient
        );
        assert!(seen.diagnosis.frame.is_complete());
        assert_eq!(
            seen.rules.equipment.recipient.identity
                != sugar_core::reward_equipment::GearIdentity::Pending,
            complete,
            "{file}"
        );
    }
}

#[test]
#[ignore = "requires the 0.2.19 Zero crown captures, D6 checkout controls and local OCR"]
fn zero_shop_crown_recognizes_scaled_art_on_the_selected_actor() {
    use sugar_core::GearSlot::Armor;
    let mut observer = observer_with(hybrid_models());
    let root = required_path("SUGAR_ZERO_CROWN");
    let d6 = required_path("SUGAR_D6_IMAGES").join("d6-live/clear");
    let cfg = compile(&mut observer, |v| {
        *v = serde_json::from_slice(&fs::read(root.join("data/settings.json")).unwrap()).unwrap()
    });
    let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
    let shot = |file: &str| image(&root.join("zero").join(file));
    let mut seq = 0;
    play(
        &mut observer,
        &mut round,
        shot("005261-p36.png"),
        &mut seq,
        0,
        ActionTag::SelectCard,
    );
    let mut checkout = shot("005264-PaidRewardConfirm.png");
    // The capture includes a tap ripple. Restore the button as in the D6 replay.
    let clean = image(&d6.join("232652-1229-after-PaidRewardConfirm.png"));
    image::imageops::replace(
        &mut checkout,
        &image::imageops::crop_imm(&clean, 650, 640, 165, 62).to_image(),
        650,
        640,
    );
    play(
        &mut observer,
        &mut round,
        checkout.clone(),
        &mut seq,
        1000,
        ActionTag::PaidRewardConfirm,
    );
    // Reconstruct the unsaved checkout transition from the actual worn slot
    // visible on the next reward. Never treat a later visit as a receipt.
    let worn = shot("005400-RefineFreeEquipment.png");
    for (source, y, expected) in [
        (&clean, 351, false),
        (&worn, 191, false),
        (&shot("005397-p36.png"), 351, true),
        (&worn, 351, true),
    ] {
        let mut fitted = checkout.clone();
        image::imageops::replace(
            &mut fitted,
            &image::imageops::crop_imm(source, 1022, 351, 80, 80).to_image(),
            1022,
            y,
        );
        seq += 1;
        let frame = RgbaFrame::new(fitted.into_raw()).unwrap();
        let seen = observer
            .observe_with_confirmation_hint(&frame, seq, &round.config, &round.goals, false)
            .unwrap();
        assert_eq!(
            seen.rules.recipient.readback.shop_wear.is_some(),
            expected,
            "slot y={y}, frame {seq}"
        );
        if expected {
            round.on_frame(1100 + seq * 40, seen.diagnosis.frame, &seen.rules);
        }
    }
    assert!(round.goals.worn_gear(Armor).is_none());
    let shelf = RgbaFrame::new(shot("005268-p22.png").into_raw()).unwrap();
    for now in [2000, 2250] {
        seq += 1;
        let seen = observer
            .observe_with_confirmation_hint(&shelf, seq, &round.config, &round.goals, false)
            .unwrap();
        round.on_frame(now, seen.diagnosis.frame, &seen.rules);
    }
    assert_eq!(
        round.goals.worn_gear(Armor).unwrap().name.as_str(),
        "精灵王的金冠"
    );
}

#[test]
#[ignore = "requires local D6 shop captures and the matching farming settings"]
fn d63_paid_equipment_worn_without_notice() {
    use sugar_core::GearSlot::{Armor, Weapon};
    let mut observer = observer_with(hybrid_models());
    let values: serde_json::Value =
        serde_json::from_slice(&fs::read(required_path("SUGAR_D63_SETTINGS")).unwrap()).unwrap();
    let root = required_path("SUGAR_D6_IMAGES").join("d6-live");
    let mut missed = Vec::new();
    let checkout = |n| {
        let prefix = if matches!(n, 2687 | 2960) {
            "231752"
        } else {
            "clear/232652"
        };
        // Dispatch screenshots contain a touch ripple over 购买. Restore only
        // that button region from the same item's clean second-run capture.
        let mut detail = image(&root.join(format!("{prefix}-{n}-PaidRewardConfirm.png")));
        let button = match n {
            2687 => 2724,
            2960 => 2984,
            _ => n,
        };
        let clean = image(&root.join(format!("clear/232652-{button}-after-PaidRewardConfirm.png")));
        image::imageops::replace(
            &mut detail,
            &image::imageops::crop_imm(&clean, 650, 640, 165, 62).to_image(),
            650,
            640,
        );
        detail
    };
    for (prefix, n, returned, slot, expected, post) in [
        ("231752", 2687, 2691, Weapon, "阿萨辛之牙", false),
        ("231752", 2960, 2964, Armor, "强缚锁链", false),
        ("clear/232652", 1229, 1233, Armor, "拷问工具箱", true),
        ("clear/232652", 2724, 2729, Weapon, "阿萨辛之牙", true),
        ("clear/232652", 2984, 2988, Armor, "强缚锁链", true),
        ("clear/232652", 7330, 7334, Weapon, "蚀化臂铠", true),
    ] {
        let cfg = compile(&mut observer, |v| *v = values.clone());
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        let mut seq = 0;
        let detail = checkout(n);
        if n == 1229 {
            // Keep the title/selection intact but display the other armor.
            let worn =
                |id| image(&root.join(format!("clear/232652-{id}-after-PaidRewardConfirm.png")));
            let mut wrong = worn(1229);
            let chain = worn(2984);
            let slot_art = image::imageops::crop_imm(&chain, 1022, 351, 80, 80).to_image();
            image::imageops::replace(&mut wrong, &slot_art, 1022, 351);
            let frame = RgbaFrame::new(wrong.into_raw()).unwrap();
            let seen = observer
                .observe_with_confirmation_hint(&frame, 1, &round.config, &round.goals, false)
                .unwrap();
            assert_eq!(seen.rules.equipment.recipient.name, Some(expected.into()));
            assert!(seen.rules.recipient.readback.shop_wear.is_none());
            seq = 1;
        }
        play(
            &mut observer,
            &mut round,
            detail.clone(),
            &mut seq,
            0,
            ActionTag::SelectCard,
        );
        play(
            &mut observer,
            &mut round,
            detail,
            &mut seq,
            1000,
            ActionTag::PaidRewardConfirm,
        );
        assert!(round.goals.worn_gear(slot).is_none());
        let mut frames = Vec::new();
        if post {
            frames.push((1310, format!("{prefix}-{n}-after-PaidRewardConfirm.png")));
        }
        frames.push((1950, format!("{prefix}-{returned}-page-22.png")));
        frames.push((2200, format!("{prefix}-{returned}-page-22.png")));
        for (now, file) in frames {
            let frame = RgbaFrame::new(image(&root.join(file)).into_raw()).unwrap();
            seq += 1;
            let seen = observer
                .observe_with_confirmation_hint(&frame, seq, &round.config, &round.goals, false)
                .unwrap();
            let step = round.on_frame(now, seen.diagnosis.frame, &seen.rules);
            assert!(
                !matches!(step.engine, EngineStep::Act(a) if a.action == ActionTag::PaidRewardConfirm)
            );
        }
        let gear = round.goals.worn_gear(slot);
        let mark = round.goals.slot_engraving(slot);
        println!("{n}: {gear:?}, mark={mark:?}");
        if !post {
            assert!(gear.is_none());
        } else if gear.is_none_or(|g| g.name.as_str() != expected)
            || (n == 7330 && mark != Some(&"生成增伤".into()))
        {
            missed.push(n);
        } else if n == 1229 {
            assert!(
                round
                    .goals
                    .gear_priority(Armor, &"强缚锁链".into())
                    .is_none()
            );
            play(
                &mut observer,
                &mut round,
                checkout(2984),
                &mut seq,
                3000,
                ActionTag::SkipReward,
            );
        } else if n == 2724 {
            play(
                &mut observer,
                &mut round,
                checkout(7330),
                &mut seq,
                3000,
                ActionTag::SelectCard,
            );
            play(
                &mut observer,
                &mut round,
                checkout(7330),
                &mut seq,
                4000,
                ActionTag::PaidRewardConfirm,
            );
            for (now, file) in [
                (4310, "7330-after-PaidRewardConfirm"),
                (4560, "7330-after-PaidRewardConfirm"),
                (4950, "7334-page-22"),
                (5200, "7334-page-22"),
                (5450, "7334-page-22"),
            ] {
                let frame = RgbaFrame::new(
                    image(&root.join(format!("clear/232652-{file}.png"))).into_raw(),
                )
                .unwrap();
                seq += 1;
                let seen = observer
                    .observe_with_confirmation_hint(&frame, seq, &round.config, &round.goals, false)
                    .unwrap();
                let step = round.on_frame(now, seen.diagnosis.frame, &seen.rules);
                assert!(
                    !matches!(step.engine, EngineStep::Act(a) if a.action == ActionTag::PaidRewardConfirm)
                );
            }
            assert_eq!(
                round.goals.worn_gear(Weapon).unwrap().name.as_str(),
                "蚀化臂铠"
            );
            assert_eq!(
                round
                    .goals
                    .item(GoalKind::Gear(Weapon))
                    .unwrap()
                    .remaining(),
                1
            );
            assert_eq!(
                round
                    .goals
                    .target_receipt_count(GoalKind::Engraving, &"生成增伤".into()),
                1
            );
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
#[ignore = "requires D6 purchase frames, S3 configuration and local hybrid OCR"]
fn e03_same_checkout_requires_a_listed_carrier_for_a_required_weapon() {
    use sugar_core::GearSlot::Weapon;
    let mut observer = observer_with(hybrid_models());
    let values: serde_json::Value =
        serde_json::from_slice(&fs::read(required_path("SUGAR_D63_SETTINGS")).unwrap()).unwrap();
    let root = required_path("SUGAR_D6_IMAGES").join("d6-live/clear");
    let first = "阿萨辛之牙";
    let next = "蚀化臂铠";
    for (listed, reserve) in [(false, true), (false, false), (true, false)] {
        let cfg = compile(&mut observer, |v| {
            *v = values.clone();
            v["values"]["c8"] = 1.into();
            v["seasonOptions"]["s3"]["gearStrict"] = serde_json::json!([true, true, reserve]);
            v["equipmentChoices"]["weapon"] = if listed {
                serde_json::json!([first, next])
            } else {
                serde_json::json!([first])
            };
        });
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        assert!(round.goals.item(GoalKind::Gear(Weapon)).unwrap().required());
        let mut seq = 0;
        for (id, shop, start) in [(2724, 2729, 0), (7330, 7334, 3000)] {
            let after = image(&root.join(format!("232652-{id}-after-PaidRewardConfirm.png")));
            let mut detail = image(&root.join(format!("232652-{id}-PaidRewardConfirm.png")));
            // As in D6, remove the recorded input ripple on the purchase button only.
            image::imageops::replace(
                &mut detail,
                &image::imageops::crop_imm(&after, 650, 640, 165, 62).to_image(),
                650,
                640,
            );
            if reserve || id == 7330 && !listed {
                play(
                    &mut observer,
                    &mut round,
                    detail,
                    &mut seq,
                    start,
                    ActionTag::SkipReward,
                );
                break;
            }
            play(
                &mut observer,
                &mut round,
                detail.clone(),
                &mut seq,
                start,
                ActionTag::SelectCard,
            );
            play(
                &mut observer,
                &mut round,
                detail,
                &mut seq,
                start + 1000,
                ActionTag::PaidRewardConfirm,
            );
            let shelf = image(&root.join(format!("232652-{shop}-page-22.png")));
            for (offset, pixels) in [(1310, after), (1950, shelf.clone()), (2200, shelf)] {
                let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
                seq += 1;
                let seen = observer
                    .observe(&frame, seq, &round.config, &round.goals)
                    .unwrap();
                let step = round.on_frame(start + offset, seen.diagnosis.frame, &seen.rules);
                assert!(
                    !matches!(step.engine, EngineStep::Act(a) if a.action == ActionTag::PaidRewardConfirm)
                );
            }
            assert_eq!(
                round.goals.worn_gear(Weapon).unwrap().name.as_str(),
                if id == 2724 { first } else { next }
            );
        }
        if reserve {
            assert!(round.goals.worn_gear(Weapon).is_none());
            assert_eq!(round.goals.gear_targets(Weapon).len(), 1);
            println!("2724: three required marks, unmarked weapon skipped");
            continue;
        }
        assert_eq!(
            round
                .goals
                .item(GoalKind::Gear(Weapon))
                .unwrap()
                .remaining(),
            0
        );
        assert_eq!(
            round.goals.slot_engraving(Weapon),
            listed.then(|| "生成增伤".into()).as_ref()
        );
        println!(
            "listed={listed} weapon={:?} mark={:?}",
            round.goals.worn_gear(Weapon),
            round.goals.slot_engraving(Weapon)
        );
    }
}

#[test]
#[ignore = "requires the F06 S3 loadout, free equipment and inheritance captures"]
fn f06_equipment_inheritance_confirms_the_new_weapon_and_preserves_the_mark() {
    use sugar_core::{GearSlot, GoalFact, GoalReceipt, PageId};
    let mut observer = observer_with(hybrid_models());
    let target = required_path("SUGAR_D6_IMAGES");
    let settings =
        serde_json::from_slice(&fs::read(target.join("f06-live/observed-s3.json")).unwrap())
            .unwrap();
    let cfg = compile(&mut observer, |v| *v = settings);
    let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
    let slot = GearSlot::Weapon;
    let goal = GoalKind::Gear(slot);
    for (slot, id) in [(slot, "weapon"), (GearSlot::Accessory, "accessory")] {
        round
            .goals
            .receive(GoalReceipt {
                id: id.into(),
                actor: Some(round.goals.actor()),
                confirmed: true,
                fact: GoalFact::Engraving {
                    slot,
                    name: "生成增伤".into(),
                    in_place: true,
                },
            })
            .unwrap();
    }
    let remaining = (0, 1);
    let marks = round.goals.item(GoalKind::Engraving).unwrap();
    assert_eq!((marks.required_remaining(), marks.remaining()), remaining);
    let mut sent = false;
    let mut saw_name = false;
    let mut seq = 0;
    for (name, count) in [
        ("009826-p36", 2),
        ("009836-FreeRewardConfirm", 5),
        ("009843-p8", 2),
        ("009850-CloseNotice", 4),
    ] {
        let frame =
            RgbaFrame::new(image(&target.join(format!("f041-live/nav3/{name}.png"))).into_raw())
                .unwrap();
        for _ in 0..count {
            seq += 1;
            let seen = observer
                .observe_with_hints(
                    &frame,
                    seq,
                    &round.config,
                    &round.goals,
                    false,
                    round.engine.expects_free_equipment(),
                )
                .unwrap();
            if name.ends_with("p8") || name.ends_with("CloseNotice") {
                assert_eq!(seen.diagnosis.frame.page, PageId::Notice);
                assert!(sent);
                saw_name |= seen.rules.recipient.readback.purchase_gear
                    == Some((slot, "阿萨辛之牙".into()));
            }
            let now = seq * 250;
            if let EngineStep::Act(a) = round
                .on_frame(now, seen.diagnosis.frame, &seen.rules)
                .engine
            {
                if a.action == ActionTag::FreeRewardConfirm {
                    assert!(!sent);
                    sent = true;
                }
                round.control(
                    now + 1,
                    EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                );
            }
        }
    }
    assert!(saw_name, "missing named inheritance receipt");
    assert_eq!(
        round.goals.worn_gear(slot).unwrap().name.as_str(),
        "阿萨辛之牙"
    );
    assert!(round.goals.progress_known(goal));
    assert_eq!(round.goals.item(goal).unwrap().remaining(), 0);
    assert_eq!(
        round.goals.slot_engraving(slot).unwrap().as_str(),
        "生成增伤"
    );
    let marks = round.goals.item(GoalKind::Engraving).unwrap();
    assert_eq!((marks.required_remaining(), marks.remaining()), remaining);
}

fn hybrid_models() -> ModelConfig {
    let mut models = model_bundle(&required_path("SUGAR_AUDIT_OCR"));
    models.recognizer.sha256 =
        parse_hash("7795d64f7af361bf7ee6eda44b4cb3bd2b340275978079fe2eae2f78429e86ff");
    models.dictionary.sha256 =
        parse_hash("c5cbe34ef40c29c4df07ed012bf96569cb69a2d2a01a07027e9f13cb832bd9cd");
    models
}

#[test]
#[ignore = "requires local CN event frames and the portable OCR models"]
fn event_header_replay_preserves_first_choice_and_real_title_reveal() {
    use sugar_core::{InputCommand, LogicalPoint};
    let mut observer = observer_with(ocr_fixture::models());
    for (path, action, x, y) in [
        (
            "素材库/原图/事件/S3/晚钟湿壁画/uk_402_s01_18a/晚钟湿壁画_3e82455b8a4a.png",
            ActionTag::EventChoice,
            645,
            575,
        ),
        (
            "素材库/原图/事件/裁决之沼/记忆之根/uk_905_s02_17a/记忆之根_0ed29cd4fc4619c3.png",
            ActionTag::EventChoice,
            975,
            575,
        ),
        (
            "../checks/evidence/20261125-v3-018-test-collection/cn/1795598312-7ececa67/事件_标题与完整选项/000196-010882.png",
            ActionTag::EventChoice,
            305,
            575,
        ),
        (
            "回归样本/事件/messenger-two-pain/opening-7065.png",
            ActionTag::EventTitleReveal,
            43,
            164,
        ),
    ] {
        observer.clear();
        let cfg = compile(&mut observer, |_| {});
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        round.config.routes.event.enabled = true;
        let mut seq = 0;
        let first = play(
            &mut observer,
            &mut round,
            fixture(path),
            &mut seq,
            0,
            action,
        );
        assert_eq!(
            first.input,
            InputCommand::Tap(LogicalPoint::new(x, y)),
            "{path}"
        );
        assert_eq!(seq, 4, "{path}");
    }
}

#[test]
#[ignore = "requires local D6 conversion, reward skip prompt and result captures"]
fn d6_conversion_skips_and_confirms_on_the_next_prompt() {
    use sugar_core::{InputCommand, LogicalPoint, PageId};
    let mut observer = observer_with(hybrid_models());
    let compiled = compile(&mut observer, |_| {});
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let root = required_path("SUGAR_D6_IMAGES").join("d51b-live");
    let conversion = image(&root.join("final.png"));
    let frame = RgbaFrame::new(conversion.clone().into_raw()).unwrap();
    let seen = observer
        .observe_with_confirmation_hint(&frame, 1, &round.config, &round.goals, false)
        .unwrap();
    assert_eq!(seen.diagnosis.frame.page, PageId::Conversion);
    let mut seq = 1;
    let skip = play(
        &mut observer,
        &mut round,
        conversion,
        &mut seq,
        100,
        ActionTag::SkipReward,
    );
    assert_eq!(skip.input, InputCommand::Tap(LogicalPoint::new(915, 669)));
    // The capture ended on Conversion. Exercise the next two transitions with
    // a separate CN skip prompt and result, not an inferred live continuation.
    let confirm = play(
        &mut observer,
        &mut round,
        image(&required_path("SUGAR_D6_SKIP")),
        &mut seq,
        1500,
        ActionTag::DismissModal,
    );
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(843, 454))
    );
    play(
        &mut observer,
        &mut round,
        image(&root.join("escape.png")),
        &mut seq,
        3000,
        ActionTag::ExplorationResultContinue,
    );
}

#[test]
#[ignore = "requires F04-1 S5 memory-shard and following settlement captures"]
fn f041_claiming_a_shard_advances_to_the_next_visible_reward_on_the_same_page() {
    let root = required_path("SUGAR_D6_IMAGES").join("f041-live/s5");
    check_settlement_rows(
        root,
        &[
            ("003041-SettlementContinue.png", "003045-p23.png"),
            (
                "004989-SettlementContinue.png",
                "005018-SettlementContinue.png",
            ),
            (
                "006706-SettlementContinue.png",
                "006734-SettlementContinue.png",
            ),
        ],
    );
}

#[test]
#[ignore = "requires SUGAR_S5_CHECK shard and gold equipment settlement captures"]
fn s5_claiming_a_shard_advances_to_gold_equipment_without_a_retry_timeout() {
    check_settlement_rows(
        required_path("SUGAR_S5_CHECK").join("s5"),
        &[
            ("005234-p23.png", "005240-SettlementContinue.png"),
            ("005894-p23.png", "005928-SettlementContinue.png"),
        ],
    );
}

#[test]
#[ignore = "requires SUGAR_S5_CHECK equipment reward before and during its gold pulse"]
fn s5_gold_pulse_does_not_change_the_selected_equipment_row() {
    let root = required_path("SUGAR_S5_CHECK").join("s5");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let cfg = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(cfg.goals);
    for seq in [5240, 5268] {
        let path = root.join(format!("{seq:06}-SettlementContinue.png"));
        let frame = RgbaFrame::new(image(&path).into_raw()).unwrap();
        let seen = observer.observe(&frame, seq, &cfg.round, &goals).unwrap();
        assert_eq!(seen.rules.common.settlement_row, Some(1));
    }
}

fn check_settlement_rows(root: PathBuf, samples: &[(&str, &str)]) {
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    for &(first, next) in samples {
        let compiled = compile(&mut observer, |_| {});
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let mut seq = 0;
        let mut times = Vec::new();
        for (file, start, end) in [(first, 0, 1200), (next, 1200, 2400)] {
            let pic = RgbaFrame::new(image(&root.join(file)).into_raw()).unwrap();
            for at in (start..end).step_by(150) {
                seq += 1;
                let seen = observer
                    .observe(&pic, seq, &round.config, &round.goals)
                    .unwrap();
                assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::Settlement);
                if let EngineStep::Act(action) =
                    round.on_frame(at, seen.diagnosis.frame, &seen.rules).engine
                {
                    assert_eq!(action.action, ActionTag::SettlementContinue);
                    times.push(at);
                    round.control(
                        at,
                        EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                    );
                }
            }
        }
        println!("{first} {next} {times:?}");
        assert_eq!(times.len(), 2);
        assert!(times[0] < 1200 && times[1] >= 1650);
    }
}

#[test]
#[ignore = "requires F04-1 live S4 character flash images"]
fn f041_flash_uses_an_available_actor_when_the_target_has_no_cards_left() {
    check_flash_actors(
        "f041-live/s4",
        &[
            ("000643-p26.png", 640, None),
            (
                "002548-p26.png",
                313,
                Some("002566-SimpleRewardConfirm.png"),
            ),
        ],
    );
}

#[test]
#[ignore = "requires the 0.2.19 S3 flash actor captures"]
fn s3_flash_skips_exhausted_actor_even_on_bright_event_backgrounds() {
    check_flash_actors(
        "v0219/live/s3check/s3",
        &[
            ("001332-p26.png", 640, None),
            ("001965-p26.png", 313, None),
            ("001978-SelectCard.png", 313, None),
        ],
    );
}

fn check_flash_actors(dir: &str, cases: &[(&str, u16, Option<&str>)]) {
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let root = required_path("SUGAR_D6_IMAGES").join(dir);
    for &(file, x, confirm) in cases {
        let compiled = compile(&mut observer, |v| v["values"]["c2"] = 1.into());
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let mut seq = 0;
        let intent = play(
            &mut observer,
            &mut round,
            image(&root.join(file)),
            &mut seq,
            0,
            ActionTag::SelectCard,
        );
        assert!(
            matches!(intent.input, sugar_core::InputCommand::Tap(p) if p.0 == [x, 359]),
            "{file}: {intent:?}"
        );
        if let Some(confirm) = confirm {
            play(
                &mut observer,
                &mut round,
                image(&root.join(confirm)),
                &mut seq,
                1800,
                ActionTag::SimpleRewardConfirm,
            );
        }
    }
}

#[test]
#[ignore = "requires local D6 exploration result and level reward captures"]
fn d6_result_next_and_level_confirm_are_distinct_steps() {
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
    let root = required_path("SUGAR_D6_IMAGES");
    let mut taps = Vec::new();
    let mut sequence = 0;
    for (name, start, end) in [
        ("d012-live/203515-6798-review-40.png", 0, 1000),
        ("d34-live/result.png", 1000, 2000),
        ("d51b-live/postresult.png", 2000, 3500),
    ] {
        let pixels = RgbaFrame::new(image(&root.join(name)).into_raw()).unwrap();
        for now in (start..end).step_by(250) {
            sequence += 1;
            let seen = observer
                .observe_with_confirmation_hint(
                    &pixels,
                    sequence,
                    &round.config,
                    &round.goals,
                    false,
                )
                .unwrap();
            assert_eq!(
                seen.diagnosis.frame.page,
                sugar_core::PageId::ExplorationResult
            );
            if let EngineStep::Act(intent) = round
                .on_frame(now, seen.diagnosis.frame, &seen.rules)
                .engine
            {
                assert_eq!(intent.action, ActionTag::ExplorationResultContinue);
                taps.push(now);
                round.control(
                    now,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
            }
        }
    }
    assert_eq!(
        taps.len(),
        2,
        "expected one tap on each stage, got {taps:?}"
    );
    assert!(
        (1000..2000).contains(&taps[0]) && (2000..=2750).contains(&taps[1]),
        "{taps:?}"
    );
}

#[test]
#[ignore = "requires local removal and unrelated notice frames and runtime assets"]
fn removal_incident_checks_the_whole_title_during_the_flash() {
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(compiled.goals);
    let original = image(&required_path("SUGAR_REMOVAL_FRAME"));
    let mut partial = original.clone();
    for y in 65..99 {
        for x in 610..670 {
            partial.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
        }
    }
    let other = image(&required_path("SUGAR_OTHER_NOTICE"));
    for (seq, pixels, expected) in [(1, original, true), (2, partial, false), (3, other, false)] {
        let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
        let seen = observer
            .observe(&frame, seq, &compiled.round, &goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::Notice);
        assert_eq!(
            seen.rules.cards.readback.removal_complete, expected,
            "frame {seq}"
        );
    }
}

#[test]
#[ignore = "requires the local SUGAR_STORY_FRAME incident and runtime assets"]
fn story_incident_continues_with_the_animated_arrow_but_not_when_covered() {
    use sugar_core::{InputCommand, LogicalPoint, PageId};
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let compiled = compile(&mut observer, |_| {});
    let mut run = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let original = image(&required_path("SUGAR_STORY_FRAME"));
    for (i, covered) in [true, true, false, false].into_iter().enumerate() {
        let mut pixels = original.clone();
        if covered {
            for y in 603..643 {
                for x in 1170..1220 {
                    pixels.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
                }
            }
        } else if i == 2 {
            let footer = image::imageops::crop_imm(&original, 850, 581, 430, 139).to_image();
            image::imageops::replace(&mut pixels, &footer, 850, 580);
        } else if i == 3 {
            pixels.put_pixel(300, 601, image::Rgba([255; 4]));
        }
        let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
        let seq = i as u64 + 1;
        let seen = observer
            .observe(&frame, seq, &run.config, &run.goals)
            .unwrap();
        assert_eq!(
            seen.rules.common.story_continue, !covered,
            "{:?}",
            seen.diagnosis.frame
        );
        let step = run.on_frame(seq * 150, seen.diagnosis.frame, &seen.rules);
        if i < 3 {
            assert!(matches!(step.engine, EngineStep::Wait(_)));
        } else {
            assert_eq!(seen.diagnosis.frame.page, PageId::Story);
            let EngineStep::Act(intent) = step.engine else {
                panic!("{:?}", step.engine)
            };
            assert_eq!(intent.action, ActionTag::StoryContinue);
            assert_eq!(
                intent.input,
                InputCommand::Tap(LogicalPoint::new(1196, 623))
            );
        }
    }
}

#[test]
#[ignore = "requires the national clinic fee frame and local assets"]
fn cold_clinic_fee_respects_the_gold_treatment_setting() {
    use sugar_core::rules_common::ClinicMode;
    let mut observer = observer_with(hybrid_models());
    let fee = image(
        &required_path("SUGAR_AUDIT_ASCRIPT_ROOT")
            .join("assets/回归样本/金币治疗/费用确认/fee.png"),
    );
    for plan in ["S5-01", "S5-05"] {
        let catalog = SettingsCatalog::new(observer.assets()).unwrap();
        let settings = SugarSettings::defaults(&catalog)
            .unwrap()
            .recommended_build(&catalog, plan)
            .unwrap();
        let compiled = settings.compile(&catalog, false).unwrap();
        for (mode, action, receipts) in [
            (ClinicMode::Gold, ActionTag::ClinicConfirm, 1),
            (ClinicMode::Disabled, ActionTag::ClinicCancel, 0),
        ] {
            let mut config = compiled.clone();
            config.round.common.clinic = mode;
            let mut round = Round::new(
                config.engine,
                config.round,
                GoalLedger::new(config.goals),
                0,
            );
            play(&mut observer, &mut round, fee.clone(), &mut 1, 0, action);
            assert_eq!(round.engine.active_receipt_count(), receipts);
        }
    }
}

#[test]
#[ignore = "requires the local clinic incident, CN reference frames, runtime and OCR"]
fn clinic_incident_selected_patient_opens_treatment_then_verifies_the_fee() {
    use sugar_core::{InputCommand, LogicalPoint, PageId, rules_common::StorageDisposition};
    let mut observer = observer_with(ocr_fixture::models());
    for needs_selection in [true, false] {
        let compiled = compile(&mut observer, |values| values["values"]["c27"] = 2.into());
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        round.entry.begin_new_run(0);
        round
            .common
            .restore_storage_disposition(StorageDisposition::Discard);
        let samples = required_path("SUGAR_AUDIT_ASCRIPT_ROOT").join("assets/回归样本/金币治疗");
        let mut seq = 0;
        play(
            &mut observer,
            &mut round,
            image(&samples.join("精神崩溃提示.png")),
            &mut seq,
            100,
            ActionTag::CollapseTreat,
        );

        let selected = image(&required_path("SUGAR_CLINIC_FRAME"));
        if needs_selection {
            // The incident captured only the checked patient. Hide its focus edge for
            // the preceding selection step, then replay the untouched incident frame.
            let mut before_selection = selected.clone();
            for y in 375..=381 {
                for x in 534..=540 {
                    before_selection.put_pixel(x, y, image::Rgba([20, 40, 40, 255]));
                }
            }
            let select = play(
                &mut observer,
                &mut round,
                before_selection,
                &mut seq,
                1250,
                ActionTag::ClinicSelectPatient,
            );
            assert_eq!(select.input, InputCommand::Tap(LogicalPoint::new(534, 260)));
        }
        let frame = RgbaFrame::new(selected.into_raw()).unwrap();
        if !needs_selection {
            seq += 1;
            let first = observer
                .observe(&frame, seq, &round.config, &round.goals)
                .unwrap();
            let step = round.on_frame(1950, first.diagnosis.frame, &first.rules);
            assert!(!matches!(step.engine, EngineStep::Act(_)));
        }
        seq += 1;
        let seen = observer
            .observe(&frame, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::Waypoint50);
        assert_eq!(seen.rules.common.clinic.patient_present, Some(true));
        assert_eq!(seen.rules.common.clinic.patient_focused, Some(true));
        let step = round.on_frame(2200, seen.diagnosis.frame, &seen.rules);
        assert_eq!(step.domain, sugar_core::round::DecisionDomain::Common);
        let EngineStep::Act(open) = step.engine else {
            panic!("selected patient did not open treatment: {:?}", step.engine);
        };
        assert_eq!(open.action, ActionTag::ClinicOpen);
        assert_eq!(open.input, InputCommand::Tap(LogicalPoint::new(775, 664)));
        assert!(open.transaction.is_none());
        round.control(
            2250,
            EngineEvent::Delivery(open.attempt, DeliveryReport::Sent),
        );
        let fee = image(&samples.join("费用确认/fee.png"));
        let pay = play(
            &mut observer,
            &mut round,
            fee.clone(),
            &mut seq,
            3100,
            ActionTag::ClinicConfirm,
        );
        assert!(pay.transaction.is_some());
        let fee = RgbaFrame::new(fee.into_raw()).unwrap();
        for now in [3650, 4050, 4700] {
            seq += 1;
            let seen = observer
                .observe(&fee, seq, &round.config, &round.goals)
                .unwrap();
            assert_eq!(seen.diagnosis.frame.page, PageId::Clinic);
            let echo = round.on_frame(now, seen.diagnosis.frame, &seen.rules);
            assert!(
                !matches!(echo.engine, EngineStep::Act(_)),
                "{:?}",
                echo.engine
            );
        }
    }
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
#[ignore = "requires the local settings catalog"]
fn zero_codex_slots_survive_legacy_import_ds1_and_season_switches() {
    use sugar_core::{
        codex_entry::{CodexSlot, CodexTarget},
        entry::SeasonDifficulty,
    };

    let observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let catalog = SettingsCatalog::new(observer.assets()).unwrap();
    let defaults = SugarSettings::defaults(&catalog)
        .unwrap()
        .encode_active()
        .unwrap();
    let mut record: serde_json::Value = serde_json::from_slice(&defaults).unwrap();
    record["values"]["c22"] = 1.into();
    record["values"]["c40"] = 0.into();
    for (index, expected) in [
        CodexSlot::Fixed(0),
        CodexSlot::Fixed(1),
        CodexSlot::Fixed(2),
        CodexSlot::Current,
    ]
    .into_iter()
    .enumerate()
    {
        record["values"]["c23"] = index.into();
        let legacy = serde_json::to_vec(&record["values"]).unwrap();
        let settings = SugarSettings::migrate_legacy(&legacy, &catalog).unwrap();
        assert_eq!(
            settings.compile(&catalog, false).unwrap().round.codex.slot,
            expected
        );
        let mut retired: serde_json::Value =
            serde_json::from_slice(&settings.encode_active().unwrap()).unwrap();
        retired["runOptions"]["allowGodCodex"] = true.into();
        retired["runOptions"]["allow_god_codex"] = true.into();
        let migrated =
            SugarSettings::decode_active(&serde_json::to_vec(&retired).unwrap(), &catalog).unwrap();
        let code = SettingsProfile::new("零式", migrated)
            .unwrap()
            .export_ds1()
            .unwrap();
        let saved = SettingsProfile::import_ds1(&code, None, &catalog).unwrap();
        let mut active: serde_json::Value =
            serde_json::from_slice(&saved.settings().encode_active().unwrap()).unwrap();
        active["seasonOptions"]["useCurrentDifficulty"] = false.into();
        for difficulty in [0, 10] {
            active["modeChoices"][0] = difficulty.to_string().into();
            for chapter in [0usize, 1] {
                active["values"]["c22"] = chapter.into();
                active["values"]["c23"] = active["modeChoices"][chapter].clone();
                let settings =
                    SugarSettings::decode_active(&serde_json::to_vec(&active).unwrap(), &catalog)
                        .unwrap();
                let round = settings.compile(&catalog, false).unwrap().round;
                if chapter == 0 {
                    assert_eq!(round.entry.difficulty, SeasonDifficulty::Index(difficulty));
                    assert_eq!(round.codex.slot, CodexSlot::Current);
                } else {
                    assert_eq!(round.codex.slot, expected);
                    assert_eq!(round.codex.target, CodexTarget::Unconfigured);
                }
            }
        }
    }
    record["values"]["c23"] = 0.into();
    record["modeChoices"][1] = 0.into();
    record["values"]["c40"] = 10.into();
    let remembered = SugarSettings::decode_active(&serde_json::to_vec(&record).unwrap(), &catalog)
        .unwrap()
        .compile(&catalog, false)
        .unwrap()
        .round
        .codex
        .target;
    assert!(matches!(remembered, CodexTarget::Remembered { .. }));
    record["values"]["c23"] = 4.into();
    record["modeChoices"][1] = "4".into();
    assert!(SugarSettings::decode_active(&serde_json::to_vec(&record).unwrap(), &catalog).is_err());
}

#[test]
#[ignore = "requires the local CN entry fixtures and OCR"]
fn shifted_entry_titles_keep_their_panel_readings() {
    use sugar_core::PageId;

    let mut observer = observer();
    let cfg = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(cfg.goals);
    for (path, page) in [
        (
            "回归样本/入口/法典槽位/codex-slot-1-1.png",
            PageId::CodexSlot,
        ),
        (
            "回归样本/入口/命运/fate-single-default.png",
            PageId::OpeningDestiny,
        ),
    ] {
        let original = fixture(path);
        let mut observe = |dx, dy| {
            observer.clear();
            let mut pixels = original.clone();
            image::imageops::replace(&mut pixels, &original, dx, dy);
            let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
            let seen = observer.observe(&frame, 1, &cfg.round, &goals).unwrap();
            assert_eq!(seen.diagnosis.frame.page, page);
            (seen.rules.codex, seen.rules.cards.destiny)
        };
        let baseline = observe(0, 0);
        for (dx, dy) in [(1, 0), (0, -2), (-2, 2)] {
            assert_eq!(observe(dx, dy), baseline);
        }
    }
}

#[test]
#[ignore = "requires the original CN saved codex and formation frames and local OCR"]
fn codex_actual_element_reaches_round_and_changed_start_leaves_old_formation() {
    let mut observer = observer();
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = serde_json::json!(1);
        v["values"]["c40"] = serde_json::json!(0);
        v["values"]["c23"] = 3.into();
        v["modeChoices"][1] = "3".into();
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
        v["values"]["c23"] = 3.into();
        v["modeChoices"][1] = "3".into();
        v["seasonOptions"]["codexSeason"] = serde_json::json!(5);
        v["seasonOptions"]["memory"] = serde_json::json!(19);
        v["seasonOptions"]["season"] = serde_json::json!(5);
        v["values"]["c21"] = serde_json::json!(19);
        v["seasonOptions"]["targetEnabled"] =
            serde_json::json!({"engraving": false, "mask": false, "memory": true});
        v["runOptions"]["eventRemoveGoal"] = serde_json::json!(2);
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    assert!(round.config.power.memory_enabled);
    assert!(round.goals.item(GoalKind::Memory).is_some());
    let receipt = sugar_core::GoalReceipt {
        id: "already-observed-removal".into(),
        confirmed: true,
        actor: None,
        fact: sugar_core::GoalFact::Remove(1),
    };
    assert!(round.goals.receive(receipt.clone()).unwrap());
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
    assert!(!round.config.power.memory_enabled);
    assert!(round.goals.item(GoalKind::Memory).is_none());
    assert_eq!(round.goals.quota_remaining().remove, 1);
    assert!(!round.goals.receive(receipt).unwrap());
}

#[test]
#[ignore = "requires the CN saved codex and formation frames with the local runtime bundle"]
fn existing_codex_s3_overrides_s5_cohort_and_survives_a_same_config_start() {
    use sugar_core::{PageId, seasons::Season};
    let mut observer = observer();
    let compiled = compile(&mut observer, |values| {
        values["values"]["c22"] = serde_json::json!(1);
        values["values"]["c40"] = serde_json::json!(0);
        values["values"]["c23"] = 3.into();
        values["modeChoices"][1] = "3".into();
        values["seasonOptions"]["codexSeason"] = serde_json::json!(5);
        values["seasonOptions"]["engravingEventsFirst"] = serde_json::json!(true);
        values["seasonOptions"]["targetEnabled"] =
            serde_json::json!({"engraving": true, "mask": true, "memory": true});
        values["seasonOptions"]["s3"]["gear"] = serde_json::json!(["迅捷增伤", "", ""]);
        values["seasonOptions"]["s3"]["mask"] = "丢牌增伤".into();
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round.clone(),
        GoalLedger::new(compiled.goals.clone()),
        0,
    );
    assert!(round.config.power.memory_enabled);
    assert!(!round.config.power.mask_enabled);
    let slot = fixture("回归样本/入口/法典槽位/codex-slot-1-1.png");
    let slot = RgbaFrame::new(slot.into_raw()).unwrap();
    let mut sequence = 0;
    let mut entered = false;
    for now in (0..6_000).step_by(250) {
        sequence += 1;
        let mut seen = observer
            .observe(&slot, sequence, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::CodexSlot);
        // Inject the alternate confirmed element at the observer/Round boundary.
        seen.rules.codex.slot_details.element = Some(3);
        if let EngineStep::Act(intent) = round
            .on_frame(now, seen.diagnosis.frame, &seen.rules)
            .engine
        {
            assert_eq!(intent.action, ActionTag::CodexEnter);
            round.control(
                now,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
            );
            entered = true;
            break;
        }
    }
    assert!(entered);
    let formation = fixture("素材库/原图/入口/万花筒孵化场/万花筒孵化场编队_b6e1179fc5cb251c.png");
    let formation = RgbaFrame::new(formation.into_raw()).unwrap();
    for now in [7_000, 7_250] {
        sequence += 1;
        let seen = observer
            .observe(&formation, sequence, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::Formation);
        round.on_frame(now, seen.diagnosis.frame, &seen.rules);
    }
    for restarting in [false, true] {
        if restarting {
            round.restart_with_config(
                7_500,
                compiled.engine,
                compiled.round.clone(),
                GoalLedger::new(compiled.goals.clone()),
            );
        }
        assert_eq!(round.config.run_season(), Season::S3);
        assert!(round.config.equipment.s3_linked);
        assert!(round.config.equipment.engraving_enabled);
        assert!(round.config.routes.event.prefer_engraving);
        assert!(round.config.power.mask_enabled);
        assert!(!round.config.power.memory_enabled);
        assert!(round.goals.item(GoalKind::Engraving).is_some());
        assert!(round.goals.item(GoalKind::Mask).is_some());
        assert!(round.goals.item(GoalKind::Memory).is_none());
    }
}

#[test]
#[ignore = "requires the local CN waypoint screenshots, assets and OCR"]
fn cn_waypoint_ocr_supplies_activation_identity() {
    let mut observer = observer();
    let compiled = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(compiled.goals);
    for (index, file) in [
        "回归样本/事件/waypoint-activate/waypoint-activate.png",
        "素材库/原图/事件/通用/航路点/99_激活航路点/航路点_e942d17980b9.png",
    ]
    .into_iter()
    .enumerate()
    {
        let image = fixture(file);
        let image = RgbaFrame::new(image.into_raw()).unwrap();
        let result = observer
            .observe(&image, index as u64 + 1, &compiled.round, &goals)
            .unwrap();
        let event = result.rules.route.event;
        assert_eq!(result.diagnosis.frame.page, sugar_core::PageId::Event);
        assert!(
            event.options.iter().any(|option| {
                option.label.as_deref() == Some("激活航路点")
                    || option.key.as_str() == "uk_sys_s00_99_s1"
            }) || event.text_review.as_ref().is_some_and(|text| text
                .options
                .iter()
                .any(|option| option.as_deref() == Some("激活航路点"))),
            "{file}: {event:?}"
        );
    }
}

#[test]
#[ignore = "requires the CN desire receipts, local OCR and runtime bundle"]
fn named_s4_desire_without_inheritance_records_only_the_max_level_receipt() {
    let mut observer = observer_with(ocr_fixture::models());
    for start in [0, 1, 2] {
        replay_named_s4_levels(&mut observer, start);
    }
}

#[test]
#[ignore = "requires the local runtime bundle and OCR models"]
fn f01_one_ds1_profile_switches_codex_goals_and_routes_together() {
    use sugar_core::{codex_entry::CodexDetails, seasons::Season};

    let mut observer = observer_with(ocr_fixture::models());
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = 1.into();
        v["values"]["c40"] = 0.into();
        v["values"]["c23"] = 0.into();
        v["seasonOptions"]["codexSeason"] = 5.into();
        v["seasonOptions"]["targetEnabled"] =
            serde_json::json!({"engraving": true, "mask": true, "memory": true});
        v["seasonOptions"]["engravingEventsFirst"] = true.into();
        v["seasonOptions"]["s3"]["gear"] = serde_json::json!(["迅捷增伤", "", ""]);
        v["seasonOptions"]["s3"]["gearStrict"] = serde_json::json!([true, false, false]);
        v["runOptions"]["codexAffixExclusions"] = serde_json::json!({"loss":1});
        v["seasonOptions"]["s3"]["mask"] = "丢牌增伤".into();
        v["seasonOptions"]["desireCards"] = serde_json::json!(["战后分析"]);
        v["seasonOptions"]["desireInheritance"] = serde_json::json!([]);
    });
    let mut preset = compiled.round;
    preset.season.s1.taboo_target = Some("card_ta_00007".into());
    let fresh = || GoalLedger::new(compiled.goals.clone());
    let mut round = Round::new(compiled.engine, preset.clone(), fresh(), 0);
    for (i, element) in [3, 4, 5, 1, 0, 4, 3, 0].into_iter().enumerate() {
        // Inject the verified slot result and restart the task on the same connection.
        round.config.entered_codex = Some(CodexDetails {
            element: Some(element),
            map: Some(1),
        });
        round.restart_with_config(i as u64 + 1, compiled.engine, preset.clone(), fresh());
        let cfg = &round.config;
        assert_eq!(cfg.run_season(), Season::from_element(element));
        assert_eq!(cfg.routes.map.route_element, Some(element));
        assert_eq!(cfg.equipment.s3_linked, element == 3);
        assert_eq!(cfg.codex.filter_free_map, element == 3);
        assert_eq!(cfg.equipment.engraving_enabled, element == 3);
        assert_eq!(cfg.routes.event.prefer_engraving, element == 3);
        assert_eq!(cfg.power.mask_enabled, element == 3);
        assert_eq!(cfg.routes.shop.desire_target, element == 4);
        assert_eq!(cfg.recipient.desire_target.is_some(), element == 4);
        assert_eq!(cfg.power.memory_enabled, element == 5);
        assert_eq!(cfg.cards.taboo.is_some(), element == 1);
        assert_eq!(cfg.recipient.taboo, cfg.cards.taboo);
        for (kind, season) in [
            (GoalKind::Engraving, 3),
            (GoalKind::Mask, 3),
            (GoalKind::Desire, 4),
            (GoalKind::Memory, 5),
        ] {
            assert_eq!(
                round.goals.item(kind).is_some(),
                element == season,
                "{element} {kind:?}"
            );
        }
    }
}

fn named_s4_round(observer: &mut LiveObserver<sugar_ocr_onnx::LocalOcr>) -> (Round, usize) {
    s4_round(observer, "战后分析", &[])
}

#[test]
#[ignore = "requires F04-1 S4 shop image and bundled OCR"]
fn f041_s4_shop_skips_a_desire_card_unavailable_to_the_player() {
    use sugar_core::reward_handlers::RecipientShop;
    let mut observer = observer_with(ocr_fixture::models());
    let pic = image(&required_path("SUGAR_D6_IMAGES").join("f041-live/s4/007241-SelectCard.png"));
    let frame = RgbaFrame::new(pic.into_raw()).unwrap();
    for actor in [1, 2, 0] {
        let compiled = compile(&mut observer, |v| {
            v["values"]["c22"] = 1.into();
            v["values"]["c23"] = 0.into();
            v["values"]["c40"] = 0.into();
            v["values"]["c2"] = actor.into();
            v["seasonOptions"]["codexSeason"] = 4.into();
            v["seasonOptions"]["desireCards"] = serde_json::json!(["斩断尘缘"]);
            v["seasonOptions"]["desireInheritance"] = serde_json::json!([]);
        });
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        let mut action = None;
        for seq in 1..=8 {
            let mut seen = observer
                .observe(&frame, seq, &round.config, &round.goals)
                .unwrap();
            assert_eq!(
                seen.rules.recipient.desire_title.as_ref().unwrap().as_str(),
                "斩断尘缘"
            );
            seen.rules.recipient.prior_page = Some(sugar_core::PageId::Shop);
            seen.rules.recipient.shop = Some(RecipientShop::Desire {
                planned: "斩断尘缘".into(),
            });
            if let EngineStep::Act(intent) = round
                .on_frame(seq * 150, seen.diagnosis.frame, &seen.rules)
                .engine
            {
                action = Some(intent.action);
                break;
            }
        }
        assert_eq!(
            action,
            Some(if actor == 0 {
                ActionTag::SelectCard
            } else {
                ActionTag::SkipReward
            }),
            "actor {actor}"
        );
    }
}

#[test]
#[ignore = "requires F04-1 S4 free reward, inheritance and receipt frames plus bundled OCR"]
fn f041_s4_free_desire_retries_closing_and_keeps_the_base_through_highlight() {
    use sugar_core::season_s4::{DesireKind, DesireTarget};
    let mut observer = observer_with(ocr_fixture::models());
    let root = required_path("SUGAR_D6_IMAGES").join("f041-live/s4");
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = 1.into();
        v["values"]["c23"] = 0.into();
        v["values"]["c40"] = 0.into();
        v["values"]["c2"] = 0.into();
        v["seasonOptions"]["codexSeason"] = 4.into();
        v["seasonOptions"]["desireCards"] = serde_json::json!(["斩断尘缘"]);
    });
    let mut free = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let mut seq = 0;
    for (file, at, expected) in [
        ("011074-p59.png", 0, ActionTag::DesireActor),
        ("011076-DesireConfirm.png", 1000, ActionTag::DesireConfirm),
        ("011087-SkipReward.png", 2200, ActionTag::DesireConfirm),
    ] {
        let pic = image(&root.join(file));
        play(&mut observer, &mut free, pic, &mut seq, at, expected);
    }
    let receipt = image(&root.join("../s4more/stuck.png"));
    let first = play(
        &mut observer,
        &mut free,
        receipt.clone(),
        &mut seq,
        3200,
        ActionTag::DesireReceiptClose,
    );
    let retry = play(
        &mut observer,
        &mut free,
        receipt,
        &mut seq,
        4200,
        ActionTag::DesireReceiptClose,
    );
    assert_ne!(first.attempt, retry.attempt);
    let after = RgbaFrame::new(image(&root.join("000358-p17.png")).into_raw()).unwrap();
    let mut collected = 0;
    for at in (6300..=7100).step_by(200) {
        seq += 1;
        let seen = observer
            .observe(&after, seq, &free.config, &free.goals)
            .unwrap();
        let step = free.on_frame(at, seen.diagnosis.frame, &seen.rules);
        collected += usize::from(matches!(step.engine, EngineStep::Collected(_)));
    }
    assert_eq!(collected, 1);
    assert_eq!(free.goals.item(GoalKind::Desire).unwrap().remaining(), 1);
    // Same run, the second copy upgrades the base to Lv2, then a different
    // Possession card offers Lv3. The gold title shimmers when selected.
    let next = root.join("../s4more");
    for (file, at, expected) in [
        ("002080-DesireConfirm.png", 8000, ActionTag::DesireConfirm),
        ("stuck2.png", 9200, ActionTag::DesireReceiptClose),
        ("../s4/000358-p17.png", 10600, ActionTag::RouteSelect),
        ("003206-DesireActor.png", 12000, ActionTag::DesireActor),
        ("003208-DesireConfirm.png", 13000, ActionTag::DesireConfirm),
        ("003219-DesireActor.png", 14000, ActionTag::DesireActor),
        ("003224-DesireActor.png", 15000, ActionTag::DesireConfirm),
        // Splice in the actual Lv3 receipt from the later store purchase.
        (
            "004063-DesireReceiptClose.png",
            16000,
            ActionTag::DesireReceiptClose,
        ),
        ("../s4/000358-p17.png", 17500, ActionTag::RouteSelect),
    ] {
        let action = play(
            &mut observer,
            &mut free,
            image(&next.join(file)),
            &mut seq,
            at,
            expected,
        );
        if file == "003219-DesireActor.png" {
            assert_eq!(
                action.input,
                sugar_core::InputCommand::Tap(sugar_core::LogicalPoint::new(883, 369))
            );
        }
    }
    assert_eq!(free.goals.item(GoalKind::Desire).unwrap().remaining(), 0);
    let (round, _) = s4_round(&mut observer, "战后分析", &["占有"]);
    let DesireTarget::Composition { attributes, .. } = &round.config.season.s4.target else {
        panic!()
    };
    assert_eq!(
        *attributes,
        [
            DesireKind::Explore,
            DesireKind::Possession,
            DesireKind::Explore
        ]
    );
}
#[test]
#[ignore = "requires local assets and the DS1 settings catalog"]
fn f05_regular_maps_keep_the_selected_event_pack_without_enabling_season_rewards() {
    use sugar_core::{codex_entry::CodexDetails, seasons::Season};
    let mut observer = observer_with(ocr_fixture::models());
    let mut count = 0;
    for map in 1..=9 {
        for element in [0, 1] {
            let compiled = compile(&mut observer, |v| {
                v["values"]["c22"] = 1.into();
                v["values"]["c23"] = 0.into();
                v["values"]["c40"] = map.into();
                v["values"]["c42"] = element.into();
                v["seasonOptions"]["codexSeason"] = 5.into();
                v["seasonOptions"]["targetEnabled"] =
                    serde_json::json!({"engraving":true,"mask":true,"memory":true});
                v["seasonOptions"]["desireCards"] = serde_json::json!(["战后分析"]);
            });
            let mut cfg = compiled.round;
            let data = &cfg.codex.maps[map as usize - 1];
            println!(
                "map={map} {} fixed={:?}, selected={element}, active={:?}",
                data.name,
                data.fixed_element,
                cfg.run_element()
            );
            if data.fixed_element.is_some() {
                assert_eq!(cfg.run_element(), data.fixed_element);
                continue;
            }
            count += 1;
            let name = data.name.clone();
            assert!(cfg.season.s1.taboo_target.is_none());
            assert!(cfg.cards.taboo.is_none() && cfg.recipient.taboo.is_none());
            assert_eq!(cfg.season.event_season == Season::S1, element == 1);
            assert_eq!(cfg.run_season(), Season::Unspecified);
            assert!(
                !cfg.equipment.s3_linked
                    && !cfg.power.memory_enabled
                    && !cfg.power.mask_enabled
                    && !cfg.routes.shop.desire_target
            );
            assert_eq!(cfg.run_map(), Some(name.as_str()));
            cfg.entered_codex = Some(CodexDetails {
                map: Some(map),
                element: None,
            });
            assert_eq!(cfg.run_element(), (element == 1).then_some(1));
            cfg.entered_codex.as_mut().unwrap().element = Some(0);
            assert_eq!(cfg.run_element(), Some(0));
        }
    }
    assert!(count >= 2);
}

fn s4_round(
    observer: &mut LiveObserver<sugar_ocr_onnx::LocalOcr>,
    target: &str,
    inherit: &[&str],
) -> (Round, usize) {
    use sugar_core::{GoalActor, season_s4::DesireTarget};

    let compiled = compile(observer, |values| {
        values["values"]["c22"] = serde_json::json!(1);
        values["values"]["c40"] = serde_json::json!(0);
        values["values"]["c23"] = serde_json::json!(0);
        values["seasonOptions"]["codexSeason"] = serde_json::json!(4);
        values["seasonOptions"]["desireCards"] = serde_json::json!([target]);
        values["seasonOptions"]["desireInheritance"] = serde_json::json!(inherit);
        if !inherit.is_empty() {
            values["seasonOptions"]["desireBaseFirst"] = serde_json::json!(false);
        }
    });
    assert_eq!(
        inherit.is_empty(),
        matches!(compiled.round.season.s4.target, DesireTarget::Named { .. })
    );
    let round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let item = round
        .goals
        .item(GoalKind::Desire)
        .expect("named monitor goal");
    assert_eq!(item.remaining(), 1);
    assert_eq!(item.required_remaining(), 0);

    let actor = match round.goals.actor() {
        GoalActor::Top => 0,
        GoalActor::Middle => 1,
        GoalActor::Bottom => 2,
    };
    (round, actor)
}

#[test]
#[ignore = "requires S4 shop inheritance captures, local OCR and runtime bundle"]
fn s4_shop_inheritance_without_skip_keeps_the_named_base() {
    replay_shop_inheritance(None);
}

#[test]
#[ignore = "requires S4 shop inheritance captures, local OCR and runtime bundle"]
fn s4_shop_inheritance_reselects_the_same_base_after_a_lost_tap() {
    replay_shop_inheritance(Some(ActionTag::DesireActor));
}

#[test]
#[ignore = "requires S4 shop inheritance captures, local OCR and runtime bundle"]
fn s4_shop_inheritance_reconfirms_after_a_lost_tap_and_one_unread_frame() {
    replay_shop_inheritance(Some(ActionTag::DesireConfirm));
}

fn replay_shop_inheritance(missed: Option<ActionTag>) {
    use sugar_core::{InputCommand, LogicalPoint, PageId};
    let root = required_path("SUGAR_D6_IMAGES").join("v0220");
    let mut observer = observer_with(ocr_fixture::models());
    let cfg = compile(&mut observer, |v| {
        v["values"]["c22"] = 1.into();
        v["values"]["c23"] = 0.into();
        v["values"]["c40"] = 0.into();
        v["values"]["c2"] = 0.into();
        v["seasonOptions"]["codexSeason"] = 4.into();
        v["seasonOptions"]["desireCards"] = serde_json::json!(["斩断尘缘"]);
        v["seasonOptions"]["desireInheritance"] = serde_json::json!(["占有", "占有"]);
    });
    let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
    round.config.routes.shop.removal_allowed = false;
    let mut seq = 0;
    for (file, at, action) in [
        ("s4/006698-detail59.png", 0, ActionTag::DesireConfirm),
        (
            "s4/006715-detail59.png",
            1200,
            ActionTag::DesireReceiptClose,
        ),
        ("s4/006746-p23.png", 2400, ActionTag::SettlementContinue),
        ("s4/008274-detail22.png", 4200, ActionTag::ShopOpen),
        ("s4/008278-p30.png", 5500, ActionTag::SelectCard),
    ] {
        play(
            &mut observer,
            &mut round,
            image(&root.join(file)),
            &mut seq,
            at,
            action,
        );
    }
    // The selected actor wasn't captured between the two inputs.
    let offer = RgbaFrame::new(image(&root.join("s4/008278-p30.png")).into_raw()).unwrap();
    let mut sent = false;
    for at in [6200, 6450, 6700] {
        seq += 1;
        let mut seen = observer
            .observe(&offer, seq, &round.config, &round.goals)
            .unwrap();
        seen.rules.recipient.selected = [Some(true), Some(false), Some(false)];
        seen.rules.recipient.paid_ready = Some(true);
        if let EngineStep::Act(intent) =
            round.on_frame(at, seen.diagnosis.frame, &seen.rules).engine
        {
            assert_eq!(intent.action, ActionTag::PaidRewardConfirm);
            round.control(
                at,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
            );
            sent = true;
            break;
        }
    }
    assert!(sent);
    let shop =
        RgbaFrame::new(image(&root.join("s4/008281-PaidRewardConfirm.png")).into_raw()).unwrap();
    for at in [6800, 6900] {
        seq += 1;
        let seen = observer
            .observe(&shop, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::Shop);
        assert!(!matches!(
            round.on_frame(at, seen.diagnosis.frame, &seen.rules).engine,
            EngineStep::Act(_)
        ));
    }
    let mut delay = 0;
    for (file, at, action, point) in [
        (
            "s4/008733-hold5.png",
            7100,
            ActionTag::DesireActor,
            [883, 369],
        ),
        ("highlight.png", 8100, ActionTag::DesireConfirm, [1130, 669]),
        (
            "receipt2.png",
            9400,
            ActionTag::DesireReceiptClose,
            [640, 675],
        ),
    ] {
        let intent = play(
            &mut observer,
            &mut round,
            image(&root.join(file)),
            &mut seq,
            at + delay,
            action,
        );
        assert_eq!(intent.input, InputCommand::Tap(LogicalPoint(point)));
        // Only show the resulting highlight or receipt once the correct retry was sent.
        if missed == Some(action) {
            let retry_at = if action == ActionTag::DesireConfirm {
                let original = image(&root.join(file));
                let mut shifted = original.clone();
                image::imageops::replace(&mut shifted, &original, 2, 0);
                seq += 1;
                let seen = observer
                    .observe(
                        &RgbaFrame::new(shifted.into_raw()).unwrap(),
                        seq,
                        &round.config,
                        &round.goals,
                    )
                    .unwrap();
                assert_eq!(seen.rules.season.s4.highlighted[1], Some(true));
                assert_ne!(seen.rules.season.s4.confirm_ready, Some(true));
                let step = round.on_frame(11500, seen.diagnosis.frame, &seen.rules);
                assert!(
                    matches!(step.engine, EngineStep::Wait(_)),
                    "{:?}",
                    step.engine
                );
                11750
            } else {
                at + 1000
            };
            let before_retry = seq;
            let retry = play(
                &mut observer,
                &mut round,
                image(&root.join(file)),
                &mut seq,
                retry_at,
                action,
            );
            assert_eq!(retry.input, intent.input);
            if action == ActionTag::DesireConfirm {
                assert_eq!(seq, before_retry + 1);
            }
            delay = if action == ActionTag::DesireActor {
                2000
            } else {
                4000
            };
        }
    }
    let back = RgbaFrame::new(image(&root.join("s4/008741-p22.png")).into_raw()).unwrap();
    for at in [10400, 10650, 10900] {
        seq += 1;
        let seen = observer
            .observe(&back, seq, &round.config, &round.goals)
            .unwrap();
        round.on_frame(at + delay, seen.diagnosis.frame, &seen.rules);
    }
    assert_eq!(
        round.season.s4.targets(&round.config.season.s4.target),
        [sugar_core::season_s4::DesireKind::Possession]
    );
    assert_eq!(round.goals.item(GoalKind::Desire).unwrap().remaining(), 1);
    assert_eq!(
        round
            .goals
            .target_receipt_count(GoalKind::Desire, &"斩断尘缘".into()),
        0
    );
    // The shop already showed 黄金之巢 was available to this actor.
    let choice = play(
        &mut observer,
        &mut round,
        image(&root.join("s4/009808-p59.png")),
        &mut seq,
        12500 + delay,
        ActionTag::DesireActor,
    );
    assert_eq!(choice.input, InputCommand::Tap(LogicalPoint([1000, 339])));
}

#[test]
#[ignore = "requires S4 last manifestation captures, local OCR and runtime bundle"]
fn s4_manifest_returns_for_another_matching_material() {
    use sugar_core::{InputCommand, LogicalPoint};
    let root = required_path("SUGAR_D6_IMAGES").join("v0220");
    let mut observer = observer_with(ocr_fixture::models());
    let cfg = compile(&mut observer, |v| {
        v["values"]["c22"] = 1.into();
        v["values"]["c23"] = 0.into();
        v["values"]["c40"] = 0.into();
        v["values"]["c2"] = 0.into();
        v["seasonOptions"]["codexSeason"] = 4.into();
        v["seasonOptions"]["desireCards"] = serde_json::json!(["斩断尘缘"]);
        v["seasonOptions"]["desireInheritance"] = serde_json::json!(["占有", "占有"]);
    });
    let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
    round.config.routes.shop.removal_allowed = false;
    let mut seq = 0;
    for (file, at, action) in [
        ("s4/006698-detail59.png", 0, ActionTag::DesireConfirm),
        (
            "s4/006715-detail59.png",
            1200,
            ActionTag::DesireReceiptClose,
        ),
        ("s4/006746-p23.png", 2400, ActionTag::SettlementContinue),
    ] {
        play(
            &mut observer,
            &mut round,
            image(&root.join(file)),
            &mut seq,
            at,
            action,
        );
    }
    for (file, at, action, point) in [
        ("009808-p59.png", 4000, ActionTag::DesireActor, [650, 339]),
        (
            "009809-DesireActor.png",
            4800,
            ActionTag::DesireConfirm,
            [1130, 669],
        ),
        (
            "009820-detail59.png",
            6000,
            ActionTag::DesireReturn,
            [100, 669],
        ),
        // No live return frame. Replay the same board as the result of Back.
        ("009808-p59.png", 7200, ActionTag::DesireActor, [1000, 339]),
    ] {
        let intent = play(
            &mut observer,
            &mut round,
            image(&root.join("s4").join(file)),
            &mut seq,
            at,
            action,
        );
        assert_eq!(intent.input, InputCommand::Tap(LogicalPoint(point)));
    }
    assert_eq!(round.goals.item(GoalKind::Desire).unwrap().remaining(), 1);
}

#[test]
#[ignore = "requires CN inheritance frames, local OCR and runtime bundle"]
fn named_s4_inheritance_keeps_name_and_attribute_multiplicity() {
    use sugar_core::{
        FrameSnapshot, InputCommand, LogicalPoint, PageId,
        round::RoundObservation,
        season_s4::{DesireCard, DesireKind::*, DesireStage},
    };
    let mut observer = observer_with(ocr_fixture::models());
    for (file, names, kinds, base) in [
        (
            "战后分析_继承_406bc40f843e28dc.png",
            ["战后分析", "盲目砍杀"],
            vec![Explore, Control],
            0,
        ),
        (
            "欲望继承_双控制占有_f49095b75e37b3d4.png",
            ["处决叛逆", "黄金之巢"],
            vec![Control, Control, Possession],
            1,
        ),
    ] {
        let (mut round, actor) = s4_round(&mut observer, names[base], &["控制", "控制"]);
        // Simulate taking a donor after joining mid-run. Read both inheritance alternatives from the original frame.
        let mut offer = RoundObservation::default();
        let view = &mut offer.season.s4;
        view.foreground_verified = true;
        view.stage = Some(DesireStage::Offer);
        view.cards[0] = Some(DesireCard {
            name: Some(names[1 - base].into()),
            kind: Some(Control),
            ..Default::default()
        });
        view.actor_available[actor] = Some(true);
        view.actor_selected = [Some(false); 3];
        view.actor_selected[actor] = Some(true);
        view.confirm_ready = Some(true);
        round.on_frame(100, FrameSnapshot::known(1, PageId::DesireReward), &offer);
        let EngineStep::Act(confirm) = round
            .on_frame(350, FrameSnapshot::known(2, PageId::DesireReward), &offer)
            .engine
        else {
            panic!("donor not accepted")
        };
        assert_eq!(confirm.action, ActionTag::DesireConfirm);
        round.control(
            350,
            EngineEvent::Delivery(confirm.attempt, DeliveryReport::Sent),
        );
        let image = fixture(&format!("素材库/原图/卡牌/万花筒孵化场/欲望/{file}"));
        let frame = RgbaFrame::new(image.clone().into_raw()).unwrap();
        let seen = observer
            .observe(&frame, 3, &round.config, &round.goals)
            .unwrap();
        let ev = seen.rules.season.s4;
        println!("{file} {:?} {:?}", seen.diagnosis.frame.page, ev.cards);
        assert_eq!(ev.stage, Some(DesireStage::Inherit));
        for (slot, name) in names.iter().enumerate() {
            let card = ev.cards[slot].as_ref().unwrap();
            assert_eq!(card.name.as_ref().unwrap().as_str(), *name);
            assert_eq!(card.level, Some(kinds.len() as u8));
            let mut actual = card.attributes.clone();
            actual.sort_by_key(|kind| *kind as u8);
            assert_eq!(actual, kinds);
        }
        let mut seq = 3;
        if base == 0 {
            // The donor is legible and highlighted while the base title fades in.
            let mut masked = image.clone();
            for y in 182..212 {
                for x in 329..526 {
                    masked.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
                }
            }
            let masked = RgbaFrame::new(masked.into_raw()).unwrap();
            let mut premature = Vec::new();
            for now in [850, 1050, 1250, 1450, 1650, 1850] {
                seq += 1;
                let mut row = observer
                    .observe(&masked, seq, &round.config, &round.goals)
                    .unwrap();
                let s4 = &mut row.rules.season.s4;
                assert_eq!(s4.stage, Some(DesireStage::Inherit));
                assert!(s4.cards[0].as_ref().is_none_or(|card| card.name.is_none()));
                assert_eq!(
                    s4.cards[1]
                        .as_ref()
                        .unwrap()
                        .name
                        .as_ref()
                        .unwrap()
                        .as_str(),
                    names[1]
                );
                s4.highlighted = [Some(false), Some(true), None];
                s4.confirm_ready = Some(true);
                if let EngineStep::Act(intent) =
                    round.on_frame(now, row.diagnosis.frame, &row.rules).engine
                {
                    premature.push((now, intent.action, intent.input));
                    round.control(
                        now,
                        EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                    );
                }
            }
            assert!(premature.is_empty(), "{premature:?}");
        }
        let select = play(
            &mut observer,
            &mut round,
            image,
            &mut seq,
            2000,
            ActionTag::DesireActor,
        );
        assert_eq!(
            select.input,
            InputCommand::Tap(LogicalPoint::new([398, 883][base], 369))
        );
        assert_eq!(round.goals.item(GoalKind::Desire).unwrap().remaining(), 1);
    }
}

#[test]
#[ignore = "requires the CN desire receipt, local OCR and runtime bundle"]
fn named_s4_desire_waits_for_a_late_level_on_a_notice() {
    use sugar_core::{
        FrameSnapshot, PageId, reward_handlers::RecipientShop, round::RoundObservation,
    };
    let mut observer = observer_with(ocr_fixture::models());
    let (mut round, actor) = named_s4_round(&mut observer);
    let receipt = fixture(
        "素材库/原图/卡牌/国服/简体/万花筒孵化场/欲望卡领取回执/战后分析_Lv3_76518d7054b2.png",
    );
    let mut delayed = receipt.clone();
    // Hide just the level glyph. Both the name and the close prompt remain visible.
    for y in 241..266 {
        for x in 619..634 {
            delayed.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
        }
    }
    let mut unnamed = delayed.clone();
    for y in 170..205 {
        for x in 566..764 {
            unnamed.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
        }
    }
    let unnamed = RgbaFrame::new(unnamed.into_raw()).unwrap();
    let control = observer
        .observe(&unnamed, 0, &round.config, &round.goals)
        .unwrap();
    assert_eq!(control.diagnosis.frame.page, PageId::Notice);
    assert!(!control.rules.season.s4.foreground_verified);

    // Simulate only the purchase. All receipt evidence comes from LiveObserver.
    let mut view = RoundObservation::default();
    view.recipient.prior_page = Some(PageId::Shop);
    view.recipient.shop = Some(RecipientShop::Desire {
        planned: "战后分析".into(),
    });
    view.recipient.desire_title = Some("战后分析".into());
    view.recipient.paid_ready = Some(true);
    let detail = |seq| FrameSnapshot {
        subtype: Some(2),
        ..FrameSnapshot::known(seq, PageId::CardRecipient)
    };
    round.on_frame(0, detail(1), &view);
    for (seq, now, expected) in [
        (2, 250, ActionTag::SelectCard),
        (3, 1100, ActionTag::PaidRewardConfirm),
    ] {
        let step = round.on_frame(now, detail(seq), &view);
        let EngineStep::Act(intent) = step.engine else {
            panic!("{expected:?}: {:?}", step.engine)
        };
        assert_eq!(intent.action, expected);
        round.control(
            now + 1,
            EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
        );
        view.recipient.selected = [Some(false); 3];
        view.recipient.selected[actor] = Some(true);
    }
    let frame = RgbaFrame::new(delayed.into_raw()).unwrap();
    let mut sequence = 3;
    for now in [1600, 1850, 2100, 2350, 2600] {
        sequence += 1;
        let observed = observer
            .observe(&frame, sequence, &round.config, &round.goals)
            .unwrap();
        let step = round.on_frame(now, observed.diagnosis.frame, &observed.rules);
        assert_eq!(observed.diagnosis.frame.page, PageId::DesireReward);
        let card = observed.rules.season.s4.receipt.as_ref().unwrap();
        assert_eq!(card.name.as_ref().unwrap().as_str(), "战后分析");
        assert_eq!(card.level, None);
        assert!(
            !matches!(step.engine, EngineStep::Act(_)),
            "closed before the level appeared: {:?}",
            step.engine
        );
        assert!(step.grants.is_empty());
    }
    play(
        &mut observer,
        &mut round,
        receipt,
        &mut sequence,
        2850,
        ActionTag::DesireReceiptClose,
    );
    for now in [4000, 4250, 4500] {
        sequence += 1;
        round.on_frame(
            now,
            FrameSnapshot::known(sequence, PageId::Shop),
            &RoundObservation::default(),
        );
    }
    assert_eq!(
        round
            .goals
            .target_receipt_count(GoalKind::Desire, &"战后分析".into()),
        1
    );
    assert!(
        round
            .season
            .desire_shop_target(&round.config.season)
            .is_none()
    );
}

fn replay_named_s4_levels(observer: &mut LiveObserver<sugar_ocr_onnx::LocalOcr>, start: usize) {
    use sugar_core::{
        BoardFingerprint, FrameSnapshot, PageId,
        round::RoundObservation,
        season_s4::{DesireCard, DesireKind, DesireStage},
    };
    let (mut round, actor) = named_s4_round(observer);
    let mut sequence = 0;
    for (index, file) in [
        "战后分析_Lv1_cca39c90e867.png",
        "战后分析_Lv2_d4c55fc14f13.png",
        "战后分析_Lv3_76518d7054b2.png",
    ]
    .into_iter()
    .enumerate()
    .skip(start)
    {
        let now = 10_000 * index as u64 + 100;
        let mut offer = RoundObservation::default();
        offer.season.s4.foreground_verified = true;
        offer.season.s4.stage = Some(DesireStage::Offer);
        offer.season.s4.cards[0] = Some(DesireCard {
            name: Some("战后分析".into()),
            kind: Some(DesireKind::Explore),
            title: Some(BoardFingerprint(10)),
            ..Default::default()
        });
        offer.season.s4.actor_available[actor] = Some(true);
        offer.season.s4.actor_selected = [Some(false); 3];
        offer.season.s4.actor_selected[actor] = Some(true);
        offer.season.s4.confirm_ready = Some(true);
        sequence += 1;
        round.on_frame(
            now,
            FrameSnapshot::known(sequence, PageId::DesireReward),
            &offer,
        );
        sequence += 1;
        let confirmed = round
            .on_frame(
                now + 250,
                FrameSnapshot::known(sequence, PageId::DesireReward),
                &offer,
            )
            .engine;
        let EngineStep::Act(confirmed) = confirmed else {
            panic!("offer {index} did not confirm: {confirmed:?}");
        };
        assert_eq!(confirmed.action, ActionTag::DesireConfirm);
        round.control(
            now + 250,
            EngineEvent::Delivery(confirmed.attempt, DeliveryReport::Sent),
        );

        let path = format!("素材库/原图/卡牌/国服/简体/万花筒孵化场/欲望卡领取回执/{file}");
        play(
            observer,
            &mut round,
            fixture(&path),
            &mut sequence,
            now + 1000,
            ActionTag::DesireReceiptClose,
        );
        for elapsed in [7_000, 7_250] {
            sequence += 1;
            round.on_frame(
                now + elapsed,
                FrameSnapshot::known(sequence, PageId::Battle),
                &RoundObservation::default(),
            );
        }
        assert_eq!(
            round.goals.item(GoalKind::Desire).unwrap().remaining(),
            u32::from(index < 2),
            "first observed level {}, receipt {file}",
            start + 1,
        );
        assert_eq!(
            round
                .season
                .desire_shop_target(&round.config.season)
                .is_some(),
            index < 2
        );
        assert_eq!(
            round
                .goals
                .target_receipt_count(GoalKind::Desire, &"战后分析".into()),
            u32::from(index == 2)
        );
    }
}

#[test]
#[ignore = "requires local S5 memory offer and bundled OCR"]
fn s5_title_glyph_recovers_a_broken_stroke_but_not_a_hidden_card() {
    let mut observer = observer_with(ocr_fixture::models());
    let root = required_path("SUGAR_ZERO_CROWN").join("s5check");
    let cfg = compile(&mut observer, |v| {
        *v = serde_json::from_slice(&fs::read(root.join("data/settings.json")).unwrap()).unwrap();
    });
    let goals = GoalLedger::new(cfg.goals);
    let original = image(&root.join("s5/003967-detail60.png"));
    for (x, width, expected) in [(338, 2, Some("王国")), (248, 185, None)] {
        let mut frame = original.clone();
        let cover = image::RgbaImage::from_pixel(width, 29, image::Rgba([90, 90, 90, 255]));
        image::imageops::replace(&mut frame, &cover, x, 160);
        let seen = observer
            .observe(
                &RgbaFrame::new(frame.into_raw()).unwrap(),
                1,
                &cfg.round,
                &goals,
            )
            .unwrap();
        let cards = &seen.rules.power.candidates;
        assert_eq!(cards[0].title.as_ref().map(|s| s.as_str()), expected);
        assert_eq!(cards[1].title.as_ref().unwrap().as_str(), "女子");
        assert_eq!(cards[2].title.as_ref().unwrap().as_str(), "丧失");
    }
}

#[test]
#[ignore = "requires S5 s5check memory offers, settings and bundled OCR"]
fn s51_memory_target_survives_a_missing_cost_corner_on_any_card() {
    use sugar_core::{InputCommand, LogicalPoint};
    let root = required_path("SUGAR_ZERO_CROWN").join("s5check");
    let settings = fs::read(root.join("data/settings.json")).unwrap();
    let mut observer = observer_with(hybrid_models());
    for x in [205, 527, 849] {
        let cfg = compile(&mut observer, |v| {
            *v = serde_json::from_slice(&settings).unwrap()
        });
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        let mut offer = image(&root.join("s5/003967-detail60.png"));
        let cover = image::RgbaImage::from_pixel(36, 50, image::Rgba([25, 25, 25, 255]));
        image::imageops::replace(&mut offer, &cover, x, 157);
        let mut seq = 0;
        let selected = play(
            &mut observer,
            &mut round,
            offer,
            &mut seq,
            0,
            ActionTag::SelectCard,
        );
        assert_eq!(seq, 6);
        assert_eq!(
            selected.input,
            InputCommand::Tap(LogicalPoint::new(646, 311))
        );
        play(
            &mut observer,
            &mut round,
            image(&root.join("s5/003970-MemoryConfirm.png")),
            &mut seq,
            1500,
            ActionTag::MemoryConfirm,
        );
        assert!(round.goals.wants(GoalKind::Memory, None));
    }
}

#[test]
#[ignore = "requires local S5 offer frames and bundled OCR"]
fn s52_memory_offer_tracks_title_and_button_offsets_with_and_without_selection() {
    let mut observer = observer_with(ocr_fixture::models());
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = 0.into();
        v["seasonOptions"]["season"] = 5.into();
        v["values"]["c21"] = 10.into();
        v["seasonOptions"]["memory"] = 10.into();
    });
    let goals = GoalLedger::new(compiled.goals);
    let root = required_path("SUGAR_D6_IMAGES").join("v0219/live/s5check/s5");
    for (name, selected) in [
        ("003967-detail60.png", false),
        ("003970-MemoryConfirm.png", true),
    ] {
        let original = image(&root.join(name));
        for (dx, dy) in [
            (2, 0),
            (-2, 2),
            (-2, -2),
            (2, 2),
            (2, -2),
            (0, -3),
            (0, 3),
            (0, 0),
        ] {
            let mut shifted = original.clone();
            image::imageops::replace(&mut shifted, &original, dx, dy);
            let seen = observer
                .observe(
                    &RgbaFrame::new(shifted.into_raw()).unwrap(),
                    1,
                    &compiled.round,
                    &goals,
                )
                .unwrap();
            assert_eq!(
                seen.diagnosis.frame.page,
                sugar_core::PageId::MemoryOffer,
                "{name} {dx}/{dy}"
            );
            assert_eq!(
                seen.rules.power.confirmation_ready,
                Some(selected),
                "{name} {dx}/{dy}"
            );
            assert_eq!(seen.rules.power.selected_center, selected.then_some(640));
        }
    }
}

#[test]
#[ignore = "requires F04-1 CN memory assignment and obtained-card captures"]
fn f041_s5_assigned_memory_credits_its_own_card_notice() {
    let mut observer = observer_with(ocr_fixture::models());
    let compiled = compile(&mut observer, |v| {
        v["values"]["c22"] = 0.into();
        v["values"]["c2"] = 1.into();
        v["values"]["c21"] = 10.into();
        v["values"]["c20"] = true.into();
        v["seasonOptions"]["season"] = 5.into();
        v["seasonOptions"]["memory"] = 10.into();
        v["seasonOptions"]["targetEnabled"] =
            serde_json::json!({"engraving":false,"mask":false,"memory":true});
    });
    let mut round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let root = required_path("SUGAR_D6_IMAGES").join("f041-live/s5");
    let mut seq = 0;
    for (t, file, tag) in [
        (0, "004215-p60.png", ActionTag::SelectCard),
        (2000, "004219-MemoryConfirm.png", ActionTag::MemoryConfirm),
        (3000, "004233-p30.png", ActionTag::SelectCard),
        (
            4000,
            "004235-FreeRewardConfirm.png",
            ActionTag::FreeRewardConfirm,
        ),
    ] {
        let a = play(
            &mut observer,
            &mut round,
            image(&root.join(file)),
            &mut seq,
            t,
            tag,
        );
        if t == 3000 {
            assert_eq!(
                a.input,
                sugar_core::InputCommand::Tap(sugar_core::LogicalPoint::new(832, 375))
            );
        }
    }
    assert!(round.goals.wants(GoalKind::Memory, None));
    for (index, file) in [
        "004241-p8.png",
        "004241-p8.png",
        "004245-CloseNotice.png",
        "004245-CloseNotice.png",
    ]
    .iter()
    .enumerate()
    {
        seq += 1;
        let seen = observer
            .observe(
                &RgbaFrame::new(image(&root.join(file)).into_raw()).unwrap(),
                seq,
                &round.config,
                &round.goals,
            )
            .unwrap();
        let result = round.on_frame(4700 + index as u64 * 220, seen.diagnosis.frame, &seen.rules);
        println!(
            "{file} {:?} {:?}",
            seen.rules.recipient.readback.notice_name, result.engine
        );
        if index < 2 {
            assert!(round.goals.wants(GoalKind::Memory, None));
        }
    }
    assert_eq!(round.goals.item(GoalKind::Memory).unwrap().remaining(), 0);
    let name = round.goals.item(GoalKind::Memory).unwrap().label();
    assert_eq!(
        round
            .goals
            .target_receipt_count(GoalKind::Memory, &name.into()),
        1
    );
    assert!(round.goals.progress_known(GoalKind::Memory));
}

#[test]
#[ignore = "requires the original CN memory screenshot and local OCR"]
fn promise_memory_uses_compiled_ds1_identity_on_a_real_offer() {
    let mut observer = observer_with(ocr_fixture::models());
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
    image::imageops::replace(
        &mut selected_offer,
        &image::RgbaImage::from_pixel(220, 44, image::Rgba([238, 127, 36, 255])),
        1030,
        648,
    );
    for dy in [-2, 2] {
        let mut shifted = offer.clone();
        image::imageops::replace(&mut shifted, &selected_offer, 0, dy);
        let seen = observer
            .observe(
                &RgbaFrame::new(shifted.into_raw()).unwrap(),
                seq,
                &round.config,
                &round.goals,
            )
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, sugar_core::PageId::MemoryOffer);
        assert_eq!(seen.rules.power.selected_center, Some(318));
    }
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
#[ignore = "requires the reported CN settlement skip screenshot and bundled OCR"]
fn settlement_can_continue_without_spending_a_validation_card() {
    use sugar_core::InputCommand;

    let panel = image(&required_path("SUGAR_AUDIT_VALIDATION_SKIP_PNG"));
    let mut observer = observer_with(ocr_fixture::models());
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
        // The reported prompt has an unchecked "下次登录前不再显示" box.
        assert_eq!(info.rules.common.modal.hide_checked, Some(false));
        let mut sequence = 1;
        let preference = play(
            &mut observer,
            &mut round,
            panel.clone(),
            &mut sequence,
            0,
            ActionTag::PopupPreference,
        );
        assert_eq!(preference.transaction, None);
        let intent = play(
            &mut observer,
            &mut round,
            panel.clone(),
            &mut sequence,
            750,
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
#[ignore = "requires S3 nav3 engraving captures, s3check settings and local OCR"]
fn s31_mask_refresh_follows_the_whole_button_across_a_one_pixel_shift() {
    use image::imageops::{crop_imm, replace};
    let root = required_path("SUGAR_H02_LIVE").join("nav3");
    let settings =
        fs::read(required_path("SUGAR_ZERO_CROWN").join("s3check/data/settings.json")).unwrap();
    let mut observer = observer_with(hybrid_models());
    let mut start = |target: &str| {
        let cfg = compile(&mut observer, |v| {
            *v = serde_json::from_slice(&settings).unwrap();
            v["seasonOptions"]["s3"]["marks"][0] = target.into();
        });
        Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0)
    };
    let mut refresh = start("光之庇佑");
    let mut covered = start("光之庇佑");
    let mut hit = start("被丢启动");
    let mut seq = 0;
    let mut offer = image(&root.join("009008-p58.png"));
    let button = crop_imm(&offer, 1028, 455, 87, 53).to_image();
    replace(&mut offer, &button, 1029, 455);
    for (ms, frame, action) in [
        (
            0,
            image(&root.join("009001-p58.png")),
            ActionTag::MaskRefresh,
        ),
        (500, offer.clone(), ActionTag::MaskRefresh),
        (
            2500,
            image(&root.join("009018-p58.png")),
            ActionTag::SkipReward,
        ),
    ] {
        play(&mut observer, &mut refresh, frame, &mut seq, ms, action);
    }
    play(
        &mut observer,
        &mut hit,
        offer.clone(),
        &mut seq,
        0,
        ActionTag::MaskEngravingConfirm,
    );
    replace(
        &mut offer,
        &image::RgbaImage::from_pixel(57, 26, image::Rgba([72, 72, 72, 255])),
        1039,
        470,
    );
    play(
        &mut observer,
        &mut covered,
        offer,
        &mut seq,
        0,
        ActionTag::SkipReward,
    );
}

#[test]
#[ignore = "requires D6.3 engraving captures, s3check settings and local OCR"]
fn s32_mask_offer_survives_a_single_button_edge_pixel_and_credits_once() {
    let root = required_path("SUGAR_D6_IMAGES").join("d63-live");
    let settings = required_path("SUGAR_ZERO_CROWN").join("s3check/data/settings.json");
    let mut observer = observer_with(hybrid_models());
    let cfg = compile(&mut observer, |v| {
        *v = serde_json::from_slice(&fs::read(settings).unwrap()).unwrap();
    });
    let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
    let mut offer = image(&root.join("001600-1334-page-58.png"));
    offer.put_pixel(1054, 676, *offer.get_pixel(1054, 677));
    let mut seq = 0;
    play(
        &mut observer,
        &mut round,
        offer,
        &mut seq,
        0,
        ActionTag::MaskEngravingConfirm,
    );
    assert_eq!(seq, 2);
    let receipts = |round: &Round| {
        round
            .goals
            .target_receipt_count(GoalKind::MaskEngraving, &"自身增伤".into())
    };
    assert_eq!(receipts(&round), 0);
    play(
        &mut observer,
        &mut round,
        image(&root.join("001600-1353-CloseNotice.png")),
        &mut seq,
        500,
        ActionTag::CloseNotice,
    );
    assert_eq!(receipts(&round), 1);
}

#[test]
#[ignore = "requires the original CN mask frames and local PP-OCR files"]
fn s3_mask_body_consumes_verified_refreshes_when_the_name_is_unreadable() {
    use sugar_core::{InputCommand, LogicalPoint, PageId, power_handlers::MaskCounter};

    let mut observer = observer_with(ocr_fixture::models());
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
                ActionTag::MaskRefresh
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
    let mut seq = 1;
    let start = if event.title_folded {
        play(
            &mut observer,
            &mut round,
            pixels.clone(),
            &mut seq,
            0,
            ActionTag::EventTitleReveal,
        );
        800
    } else {
        0
    };
    let choice = play(
        &mut observer,
        &mut round,
        pixels,
        &mut seq,
        start,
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
    let first_frame = observer
        .observe(
            &RgbaFrame::new(unselected.clone().into_raw()).unwrap(),
            1,
            &round.config,
            &round.goals,
        )
        .unwrap();
    let start = if first_frame.rules.route.event.title_folded {
        play(
            &mut observer,
            &mut round,
            unselected.clone(),
            &mut sequence,
            0,
            ActionTag::EventTitleReveal,
        );
        800
    } else {
        0
    };
    let initial = play(
        &mut observer,
        &mut round,
        unselected,
        &mut sequence,
        start,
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
        start + 1_000,
        ActionTag::EventConfirm,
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

#[test]
#[ignore = "requires SUGAR_S5_RUN pointing to the collected S5 run and SUGAR_AUDIT_ASSETS"]
fn s5_final_exit_after_battle_counts_only_after_storage_and_return() {
    use sugar_core::{FrameSnapshot, PageId, round::RoundObservation};
    let dir = required_path("SUGAR_S5_RUN");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let mut profile = compile(&mut observer, |v| {
        *v = serde_json::from_slice(&fs::read(dir.join("settings.json")).unwrap()).unwrap();
    });
    profile.round.entry.complete_rounds = 3;
    let read = |observer: &mut LiveObserver<_>, file: &str| {
        let pixels = RgbaFrame::new(image(&dir.join(file)).into_raw()).unwrap();
        observer
            .observe(
                &pixels,
                1,
                &profile.round,
                &GoalLedger::new(profile.goals.clone()),
            )
            .unwrap()
    };
    let mut run = Round::new(
        profile.engine,
        profile.round.clone(),
        GoalLedger::new(profile.goals.clone()),
        0,
    );
    let mut seq = 0;
    let mut drive = |run: &mut Round, mut frame: FrameSnapshot, rules: &RoundObservation| {
        for _ in 0..8 {
            seq += 1;
            frame.sequence = seq;
            let now = seq * 510;
            if let EngineStep::Act(a) = run.on_frame(now, frame, rules).engine {
                run.control(
                    now + 1,
                    EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                );
                return Some(a.action);
            }
        }
        None
    };
    let mut view = RoundObservation::default();
    view.entry.mode = Some(profile.round.entry.mode);
    view.entry.team_storage = Some(true);
    let entry = FrameSnapshot::known(1, PageId::Formation);
    assert_eq!(drive(&mut run, entry, &view), Some(ActionTag::TeamEnter));
    let detached = read(&mut observer, "017012-p24.png");
    assert!(detached.rules.common.final_checkpoint_exit);
    drive(&mut run, detached.diagnosis.frame, &detached.rules);
    assert!(!run.common.flow.cleared);
    let traces = [
        (
            7724,
            [1714, 3402, 6440, 7169, 8347],
            [8466, 8471, 8490],
            8614,
        ),
        (
            16765,
            [10563, 12384, 15299, 16003, 17012],
            [17130, 17134, 17152],
            17279,
        ),
        (
            25576,
            [19139, 21260, 23929, 24765, 25753],
            [25871, 25877, 25896],
            26019,
        ),
    ];
    for (index, (fight, checkpoints, results, season)) in traces.into_iter().enumerate() {
        let before = index as u64;
        let first_battle = read(
            &mut observer,
            [
                "001232-wait19.png",
                "009647-wait19.png",
                "019548-wait19.png",
            ][index],
        );
        assert_eq!(first_battle.diagnosis.frame.page, PageId::Battle);
        drive(&mut run, first_battle.diagnosis.frame, &first_battle.rules);
        for checkpoint in checkpoints {
            let last = checkpoint == checkpoints[4];
            if last {
                let battle = read(&mut observer, &format!("{fight:06}-wait19.png"));
                assert_eq!(battle.diagnosis.frame.page, PageId::Battle);
                drive(&mut run, battle.diagnosis.frame, &battle.rules);
            }
            let file = format!("{checkpoint:06}-p24.png");
            let end = read(&mut observer, &file);
            assert_eq!(end.diagnosis.frame.page, PageId::CheckpointNotice, "{file}");
            assert_eq!(end.rules.common.final_checkpoint_exit, last, "{file}");
            drive(&mut run, end.diagnosis.frame, &end.rules);
            assert_eq!(run.common.flow.cleared, last, "{file}");
            assert_eq!(run.entry.completed_rounds(), before);
        }
        for seq in results {
            let suffix = if seq == results[0] {
                "p40"
            } else {
                "ExplorationResultContinue"
            };
            let result = read(&mut observer, &format!("{seq:06}-{suffix}.png"));
            assert_eq!(result.diagnosis.frame.page, PageId::ExplorationResult);
            if seq == results[2] {
                // The level reward shares the same page but cannot certify a clear.
                assert_eq!(
                    result.rules.common.result,
                    sugar_core::rules_common::ResultOutcome::Unread
                );
            }
            drive(&mut run, result.diagnosis.frame, &result.rules);
        }
        assert!(run.common.flow.result, "round {}", index + 1);
        assert_eq!(run.entry.completed_rounds(), before);
        // Model the verified post-cleanup warehouse. No real game input.
        let mut store = RoundObservation::default();
        store.common.storage.removable = [Some(false); 3];
        assert_eq!(
            drive(
                &mut run,
                FrameSnapshot::known(1, PageId::StorageList),
                &store
            ),
            Some(ActionTag::StorageContinue)
        );
        assert_eq!(run.entry.completed_rounds(), before);
        let list = read(&mut observer, &format!("{season:06}-p55.png"));
        drive(&mut run, list.diagnosis.frame, &list.rules);
        let next = drive(&mut run, entry, &view);
        assert_eq!(run.entry.completed_rounds(), before + 1);
        assert_eq!(
            u64::from(run.entry.consecutive_rounds()),
            before + 1,
            "{:?}",
            run.entry
        );
        if index < 2 {
            assert_eq!(next, Some(ActionTag::TeamEnter));
        } else {
            assert_ne!(next, Some(ActionTag::TeamEnter));
            assert_eq!(
                run.entry.stop,
                Some(sugar_core::entry::EntryStop::Consecutive(3))
            );
        }
    }
}

#[test]
#[ignore = "requires F04-1 checkpoints and SUGAR_AUDIT_ASSETS"]
fn only_final_checkpoint_has_leave_instead_of_temporary_return() {
    let root = required_path("SUGAR_H02_LIVE");
    let mut observer =
        LiveObserver::load_local(required_path("SUGAR_AUDIT_ASSETS"), Config::default(), None)
            .unwrap();
    let profile = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(profile.goals);
    let mut samples = 0;
    for session in [
        "nav3", "nav5", "navend", "navfinal", "s3", "s4", "s5", "zero5", "zero5b",
    ] {
        for entry in std::fs::read_dir(root.join(session)).unwrap() {
            let path = entry.unwrap().path();
            let file = path.file_name().unwrap().to_str().unwrap();
            if !file.ends_with("-p24.png") {
                continue;
            }
            let frame = RgbaFrame::new(image(&path).into_raw()).unwrap();
            let obs = observer.observe(&frame, 1, &profile.round, &goals).unwrap();
            let final_screen = matches!(
                (session, file),
                ("nav5", "008747-p24.png")
                    | ("navend", "008847-p24.png")
                    | ("s5", "009392-p24.png")
                    | ("zero5b", "005710-p24.png")
            );
            assert_eq!(
                obs.rules.common.final_checkpoint_exit, final_screen,
                "{session}/{file}"
            );
            samples += 1;
        }
    }
    assert_eq!(samples, 29);
}

#[test]
#[ignore = "requires the S3 beast tracks diagnostic frame and hybrid OCR"]
fn beast_tracks_rare_equipment_identifies_the_post_battle_branch() {
    let mut obs = observer_with(hybrid_models());
    let mut cfg = compile(&mut obs, |v| {
        v["values"]["c21"] = 0.into();
        v["seasonOptions"]["mask"] = 0.into();
        v["values"]["c40"] = 4.into();
        v["seasonOptions"]["season"] = 3.into();
        v["seasonOptions"]["codexSeason"] = 3.into();
    });
    let frame = RgbaFrame::new(image(&required_path("SUGAR_BEAST_TRACKS")).into_raw()).unwrap();
    cfg.round.routes.event.enabled = true;
    cfg.round
        .routes
        .event
        .preferred
        .insert("uk_905_s02_10a".into(), vec!["uk_905_s02_10a_s1".into()]);
    let mut run = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
    for seq in 1..=5 {
        let seen = obs.observe(&frame, seq, &run.config, &run.goals).unwrap();
        let event = &seen.rules.route.event;
        assert_eq!(
            event.stage.as_ref().map(|s| s.as_str()),
            Some("uk_905_s02_10a"),
            "{:?}",
            event.text_review
        );
        if let EngineStep::Act(intent) = run
            .on_frame((seq - 1) * 250, seen.diagnosis.frame, &seen.rules)
            .engine
        {
            assert_eq!(intent.action, ActionTag::EventChoice);
            assert_eq!(
                intent.input,
                sugar_core::InputCommand::Tap([472, 575].into())
            );
            return;
        }
    }
    panic!("verified reward text did not resolve the preferred option");
}

#[test]
#[ignore = "requires SUGAR_AUDIT_MOLT_RIGHT, runtime assets and hybrid OCR"]
fn raised_event_right_panel_corrects_the_live_layout_in_both_orientations() {
    let original = image(&required_path("SUGAR_AUDIT_MOLT_RIGHT"));
    for pixels in [image::imageops::rotate180(&original), original] {
        let mut observer = observer_with(hybrid_models());
        let cfg = compile(&mut observer, |_| {});
        let input = RgbaFrame::new(pixels.into_raw()).unwrap();
        let screen = observer
            .observe(&input, 1, &cfg.round, &GoalLedger::new(cfg.goals))
            .unwrap();
        assert_eq!(screen.diagnosis.frame.page, sugar_core::PageId::Event);
        assert_eq!(screen.diagnosis.frame.subtype, Some(3));
        assert_eq!(screen.rules.route.event.selected_ordinal, Some(3));
    }
}

#[test]
#[ignore = "requires SUGAR_S3_CHECK, runtime assets and hybrid OCR"]
fn raised_event_keeps_verified_name_for_the_same_confirmed_choice() {
    let root = required_path("SUGAR_S3_CHECK");
    let mut obs = observer_with(hybrid_models());
    let cfg = compile(&mut obs, |v| {
        *v = serde_json::from_slice(&fs::read(root.join("data/settings.json")).unwrap()).unwrap();
    });
    let mut run = Round::new(cfg.engine, cfg.round.clone(), GoalLedger::new(cfg.goals), 0);
    let mut picked = false;
    let mut revealed = false;
    for n in 1..=15 {
        let name = if picked {
            "008448-EventChoice.png"
        } else {
            "008445-p20.png"
        };
        let pixels = RgbaFrame::new(image(&root.join("s3").join(name)).into_raw()).unwrap();
        let mut screen = obs.observe(&pixels, n, &cfg.round, &run.goals).unwrap();
        if picked {
            use sugar_core::route_events::{EventIdentity, EventTitle, SelectionProof};
            // The side capture caught the lift in progress. Replay frame 8452's
            // completed lift, folded title and truncated first option.
            let event = &mut screen.rules.route.event;
            event.selected = SelectionProof::Selected;
            event.selected_ordinal = Some(1);
            event.title = EventTitle::Collapsed;
            event.title_folded = true;
            event.identity = EventIdentity::Unknown;
            event.name = None;
            let review = event.text_review.get_or_insert_default();
            review.title = None;
            review.options = vec![Some("起凭吊逝者".into()), Some("答应为它报仇".into())];
        }
        let now = n * 200;
        let step = run.on_frame(now, screen.diagnosis.frame, &screen.rules);
        let EngineStep::Act(act) = step.engine else {
            continue;
        };
        // Frame 8445 starts with only the folded icon, before the first choice.
        if act.action == ActionTag::EventTitleReveal {
            assert!(!revealed && !picked && screen.rules.route.event.title_folded);
            revealed = true;
            run.control(
                now + 1,
                EngineEvent::Delivery(act.attempt, DeliveryReport::Sent),
            );
            continue;
        }
        let shown = step.event_decision.unwrap();
        let choice = shown.choice.as_ref().unwrap();
        assert_eq!(choice.ordinal, 1);
        assert_eq!(shown.name.as_deref(), Some("哀乐"), "{n}: {shown:?}");
        if picked {
            assert_eq!(act.action, ActionTag::EventConfirm);
            assert!(choice.confirming);
            assert_eq!(shown.text_review.unwrap().title, None);
            assert_eq!(shown.title, sugar_core::route_events::EventTitle::Collapsed);
            return;
        }
        assert_eq!(act.action, ActionTag::EventChoice);
        run.control(
            now + 1,
            EngineEvent::Delivery(act.attempt, DeliveryReport::Sent),
        );
        picked = true;
    }
    panic!("missing confirmation");
}

#[test]
#[ignore = "requires archived event frames, SUGAR_S5_RUN and hybrid OCR"]
fn raised_event_frames_keep_the_original_choice_across_sampling_rates() {
    use sugar_core::{InputCommand, LogicalPoint};
    let mut obs = observer_with(hybrid_models());
    let root = required_path("SUGAR_H02_LIVE");
    let swamp = required_path("SUGAR_AUDIT_SWAMP");
    let profile = fs::read(required_path("SUGAR_S5_RUN").join("settings.json")).unwrap();
    for (dir, plain, raised, want) in [
        ("swamp", "144b7cca0523e3e7.png", "398704cf8e0587a8.png", 472),
        ("swamp", "6ada9ce68ee43f23.png", "748fa50206614416.png", 472),
        ("nav3", "007436-p20.png", "007439-p20.png", 470),
        ("nav5", "004385-p20.png", "004388-p20.png", 807),
        ("nav5", "004845-p20.png", "004848-p20.png", 807),
        ("nav5", "005749-p20.png", "005752-p20.png", 807),
        ("navend", "005764-p20.png", "005767-p20.png", 807),
        ("navend", "006132-p20.png", "006135-p20.png", 807),
        ("navend", "006300-p20.png", "006303-p20.png", 472),
        ("s5", "005787-p20.png", "005790-p20.png", 807),
        ("zero5", "001210-p20.png", "001213-p20.png", 807),
        ("zero5b", "004159-p20.png", "004162-p20.png", 472),
        ("navend", "008003-p20.png", "008006-p20.png", 975),
    ] {
        let mut cfg = compile(&mut obs, |v| {
            *v = serde_json::from_slice(&profile).unwrap();
            let map = match dir {
                "swamp" => 4,
                "nav3" => 8,
                "zero5" | "zero5b" => 3,
                _ => return,
            };
            v["values"]["c22"] = 1.into();
            v["values"]["c23"] = 0.into();
            v["seasonOptions"]["mask"] = 0.into();
            v["seasonOptions"]["memory"] = 10.into();
            v["values"]["c42"] = if map == 3 { 0 } else { 3 }.into();
            v["values"]["c40"] = map.into();
            v["values"]["c20"] = (map != 3).into();
            v["values"]["c21"] = 0.into();
            v["seasonOptions"]["season"] = 3.into();
            v["seasonOptions"]["codexSeason"] = 3.into();
        });
        cfg.round.routes.event.enabled = true;
        let folder = if dir == "swamp" {
            swamp.clone()
        } else {
            root.join(dir)
        };
        let mut get = |name: &str| {
            let p = RgbaFrame::new(image(&folder.join(name)).into_raw()).unwrap();
            let s = obs
                .observe(&p, 1, &cfg.round, &GoalLedger::new(cfg.goals.clone()))
                .unwrap();
            (s.diagnosis.frame, s.rules)
        };
        let start = get(plain);
        let end = get(raised);
        assert_eq!(start.0.subtype, end.0.subtype, "{raised}");
        let ordinal = match want {
            975 => 3,
            807 => 2,
            _ => 1,
        };
        assert_eq!(
            end.1.route.event.selected_ordinal,
            Some(ordinal),
            "{raised}"
        );
        // The long delay simulates a swallowed selection. Keep showing the
        // raised panel in sticky cases to swallow the first confirmation too.
        for (dt, delay, skip, sticky) in [
            (250, 250, false, false),
            (100, 0, false, false),
            (480, 0, false, false),
            (120, 850, true, false),
            (250, 1750, false, false),
            (250, 0, false, true),
            (250, 1750, false, true),
        ] {
            let mut run = Round::new(
                cfg.engine,
                cfg.round.clone(),
                GoalLedger::new(cfg.goals.clone()),
                0,
            );
            let mut first = None;
            let mut actions = Vec::new();
            for n in 1..=90 {
                let now = n * dt;
                let elapsed = first.map_or(0, |t| now - t);
                let (src, rules) = if first.is_some() && elapsed >= delay {
                    &end
                } else {
                    &start
                };
                if skip && first.is_some() && elapsed == dt {
                    continue;
                }
                let mut fr = *src;
                fr.sequence = n;
                if let EngineStep::Act(a) = run.on_frame(now, fr, rules).engine {
                    run.control(
                        now + 1,
                        EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                    );
                    if a.action == ActionTag::EventChoice {
                        first.get_or_insert(now);
                    }
                    actions.push((a.action, a.input));
                    if !sticky && a.action == ActionTag::EventConfirm {
                        break;
                    }
                }
                if now > 9000 {
                    break;
                }
            }
            let mut expected = vec![
                (
                    ActionTag::EventChoice,
                    InputCommand::Tap(LogicalPoint::new(want, 575))
                );
                1 + usize::from(delay == 1750)
            ];
            if start.1.route.event.title_folded {
                expected.insert(
                    0,
                    (
                        ActionTag::EventTitleReveal,
                        InputCommand::Tap(LogicalPoint::new(43, 164)),
                    ),
                );
            }
            expected.extend(vec![
                (
                    ActionTag::EventConfirm,
                    InputCommand::Tap(LogicalPoint::new(want, 683))
                );
                1 + usize::from(sticky)
            ]);
            assert_eq!(actions, expected, "{dir}/{plain} {dt} {delay} {sticky}");
        }
    }
}

#[test]
#[ignore = "requires CN fate frames and local OCR"]
fn destiny_art_survives_title_flash_and_uses_ocr_only_for_obscured_art() {
    use sugar_core::reward_cards::DestinySlot::Present;
    let mut observer = observer_with(ocr_fixture::models());
    let cfg = compile(&mut observer, |_| {});
    let goals = GoalLedger::new(cfg.goals);
    let path = required_path("SUGAR_H02_LIVE").join("zero5b/001292-p25.png");
    for hide_center in [false, true] {
        let mut original = image(&path);
        if hide_center {
            // Only the middle illustration and its corner are covered. A click
            // already obscures the left title in the original capture.
            for y in 80..358 {
                for x in 510..770 {
                    original.put_pixel(x, y, image::Rgba([100, 100, 100, 255]));
                }
            }
        }
        observer.clear();
        let frame = RgbaFrame::new(original.into_raw()).unwrap();
        let view = observer.observe(&frame, 1, &cfg.round, &goals).unwrap();
        assert_eq!(
            view.rules.cards.destiny,
            ["主宰", "嫉妒", "欢愉"].map(|name| Present(Some(name.into())))
        );
    }
}

#[test]
#[ignore = "requires the CN S4 offer and local OCR"]
fn the_active_round_alone_selects_seasonal_reward_recognition() {
    use sugar_core::{PageId, codex_entry::CodexDetails, season_s4::DesireStage};
    let image = image(&required_path("SUGAR_D6_IMAGES").join("v0220/s4/006698-detail59.png"));
    let screen = RgbaFrame::new(image.into_raw()).unwrap();
    let mut observer = observer_with(ocr_fixture::models());
    let (mut s4, _) = named_s4_round(&mut observer);
    // The connection outlives both the settings dialog and individual codices.
    // Leave its initial vision preset at S3 while changing the active task.
    let s3 = compile(&mut observer, |v| {
        v["values"]["c22"] = 1.into();
        v["values"]["c23"] = 0.into();
        v["values"]["c40"] = 4.into();
        v["values"]["c42"] = 3.into();
    });
    assert_eq!(s3.round.run_element(), Some(3));
    let goals = GoalLedger::new(s3.goals);
    let seen = observer.observe(&screen, 1, &s3.round, &goals).unwrap();
    assert_eq!(seen.rules.season.s4.stage, None);
    for (seq, element) in [None, Some(3), Some(4), Some(5), Some(0), None]
        .into_iter()
        .enumerate()
    {
        s4.config.entered_codex = Some(CodexDetails {
            map: Some(4),
            element,
        });
        let seen = observer
            .observe(&screen, (seq + 2) as u64, &s4.config, &s4.goals)
            .unwrap();
        let active = element.unwrap_or(4) == 4;
        assert_eq!(
            seen.rules.season.s4.stage,
            active.then_some(DesireStage::Offer)
        );
        assert_eq!(seen.diagnosis.frame.page == PageId::DesireReward, active);
    }
    s4.config.entered_codex = None;
    let seen = observer.observe(&screen, 8, &s4.config, &s4.goals).unwrap();
    assert_eq!(seen.rules.season.s4.stage, Some(DesireStage::Offer));
}

#[test]
#[ignore = "requires S5 s5check memory offers, settings and bundled OCR"]
fn memory_refresh_still_uses_a_known_miss_if_another_card_loses_both_corner_and_title() {
    use sugar_core::{InputCommand, LogicalPoint};
    let root = required_path("SUGAR_ZERO_CROWN").join("s5check");
    let settings = fs::read(root.join("data/settings.json")).unwrap();
    let mut observer = observer_with(hybrid_models());
    for (x, refresh_x) in [(205, 639), (527, 317), (849, 317)] {
        let cfg = compile(&mut observer, |v| {
            *v = serde_json::from_slice(&settings).unwrap()
        });
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        let mut offer = image(&root.join("s5/003888-detail60.png"));
        let cover = image::RgbaImage::from_pixel(228, 50, image::Rgba([25, 25, 25, 255]));
        image::imageops::replace(&mut offer, &cover, x, 157);
        let mut seq = 0;
        let refreshed = play(
            &mut observer,
            &mut round,
            offer,
            &mut seq,
            0,
            ActionTag::MemoryRefresh,
        );
        assert_eq!(
            refreshed.input,
            InputCommand::Tap(LogicalPoint::new(refresh_x, 593))
        );
        assert!(round.goals.wants(GoalKind::Memory, None));
    }
}
