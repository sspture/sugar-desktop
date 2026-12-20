//! Local replay through saved settings, live recognition, Round and Engine.
use std::{env, fs, path::PathBuf};

use serde_json::{Value, json};
use sugar_core::{
    ActionTag, DeliveryReport, EngineEvent, EngineStep, GearSlot, GoalFact, GoalLedger,
    GoalReceipt, InputCommand, LogicalPoint, PageId,
    round::Round,
    route_events::{EventIdentity, SelectionProof},
    settings::{SettingsCatalog, SettingsProfile, SugarSettings},
};
use sugar_ocr_onnx::{LocalOcr, ModelConfig, ModelHashes};
use sugar_runner::{LiveObserver, ObservedFrame, Observer};
use sugar_vision::{Config, RgbaFrame};

const STAGE: &str = "uk_404_s01_09a";
const FLASH: &str = "uk_404_s01_09a_s2";
const GEAR: &str = "uk_404_s01_09a_s3";

fn path(key: &str) -> PathBuf {
    env::var_os(key).expect(key).into()
}

fn observer() -> LiveObserver<LocalOcr> {
    let root = path("SUGAR_TEST_ROOT");
    let manifest = fs::read_to_string(root.join("models-sha256.txt")).unwrap();
    let digest = |name: &str| {
        let hex = manifest
            .lines()
            .find(|line| line.ends_with(name))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap();
        std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
    };
    let models = ModelConfig::from_directory(
        root.join("models/ppocr"),
        ModelHashes {
            detector: digest("det.onnx"),
            recognizer: digest("rec.onnx"),
            dictionary: digest("ppocr_keys_v1.txt"),
            runtime: digest("onnxruntime.dll"),
        },
    )
    .prefer_directml();
    LiveObserver::load_local(
        root.join("resources/runtime-data.zip"),
        Config {
            locale: Some("zh-CN".into()),
            season: Some(5),
            farming_mode: true,
        },
        Some(&models),
    )
    .unwrap()
}

fn event_frame() -> RgbaFrame {
    let pixels = image::open(path("SUGAR_EVENT_PREFERENCE_FRAME"))
        .unwrap()
        .into_rgba8();
    let (w, h) = pixels.dimensions();
    RgbaFrame::from_capture(pixels.into_raw(), w, h).unwrap()
}

fn settings_record(catalog: &SettingsCatalog<'_>) -> Value {
    let settings = SugarSettings::defaults(catalog).unwrap();
    let mut record: Value = serde_json::from_slice(&settings.encode_active().unwrap()).unwrap();
    record["values"]["c22"] = json!(1);
    record["values"]["c40"] = json!(0);
    record["values"]["c23"] = json!(0);
    record["seasonOptions"]["codexSeason"] = json!(5);
    record["eventRewardPriority"] = json!(["flash", "copy", "remove", "credits", "reflash"]);
    record
}

#[test]
#[ignore = "requires a local mainland event frame, models and runtime assets"]
fn compiled_event_preferences_select_and_confirm_the_actual_slot() {
    let mut observer = observer();
    let image = event_frame();
    for (case, remove, copy, preferred, slot, rank) in [
        ("automatic", 0, 0, vec![], 2, None),
        ("manual", 0, 0, vec![GEAR], 3, Some(1)),
        ("remove quota", 2, 0, vec![GEAR], 3, Some(1)),
        ("copy quota", 0, 2, vec![GEAR], 3, Some(1)),
        ("automatic recommendations", 2, 2, vec![GEAR], 3, Some(1)),
        ("disabled first choice", 2, 2, vec![GEAR, FLASH], 2, Some(2)),
        (
            "same group after swallowed tap",
            2,
            2,
            vec![GEAR],
            3,
            Some(1),
        ),
    ] {
        let catalog = SettingsCatalog::new(observer.assets()).unwrap();
        let mut record = settings_record(&catalog);
        record["runOptions"]["eventRemoveGoal"] = json!(remove);
        record["runOptions"]["eventCopyGoal"] = json!(copy);
        record["eventPreferences"] = json!({ (STAGE): preferred });
        let settings =
            SugarSettings::decode_active(&serde_json::to_vec(&record).unwrap(), &catalog).unwrap();
        let saved =
            SugarSettings::decode_active(&settings.encode_active().unwrap(), &catalog).unwrap();
        let exported = SettingsProfile::new("事件复验", saved)
            .unwrap()
            .export_ds1()
            .unwrap();
        let compiled = SettingsProfile::import_ds1(&exported, None, &catalog)
            .unwrap()
            .into_settings()
            .compile(&catalog, false)
            .unwrap();
        assert_eq!(compiled.round.routes.event.smart, remove + copy != 0);
        let goals = GoalLedger::new(compiled.goals);
        let mut observed = observer
            .observe(&image, 1, &compiled.round, &goals)
            .unwrap();
        assert_eq!(observed.diagnosis.frame.page, PageId::Event);
        let event = &mut observed.rules.route.event;
        assert_eq!(event.identity, EventIdentity::Verified);
        assert_eq!(event.stage.as_ref().unwrap().as_str(), STAGE);
        assert_eq!(event.options[slot - 1].available, Some(true));
        if case == "automatic recommendations" {
            event.seasonal = vec![2];
            event.outside = vec![2];
            event.options[1].card_priority = Some((0, false));
        } else if case == "disabled first choice" {
            event.options[2].available = Some(false);
        }
        assert_event_actions(
            case,
            Round::new(compiled.engine, compiled.round, goals, 0),
            observed,
            slot,
            rank,
            case == "same group after swallowed tap",
            None,
        );
    }
}

fn assert_event_actions(
    case: &str,
    mut round: Round,
    mut observed: ObservedFrame,
    slot: usize,
    rank: Option<usize>,
    swallowed: bool,
    mut raised: Option<ObservedFrame>,
) {
    let picked = observed.rules.route.event.options[slot - 1]
        .target
        .unwrap_or(LogicalPoint::new([305, 640, 975][slot - 1], 575));
    let mut taps = Vec::new();
    for seq in 1..=36 {
        let now = seq * 250;
        let mut frame = observed.diagnosis.frame;
        frame.sequence = seq;
        let result = round.on_frame(now, frame, &observed.rules);
        if let EngineStep::Act(action) = result.engine {
            if action.action == ActionTag::EventTitleReveal {
                round.control(
                    now + 1,
                    EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                );
                continue;
            }
            let choice = result
                .event_decision
                .and_then(|event| event.choice)
                .unwrap_or_else(|| panic!("{case}: missing choice report for {:?}", action.action));
            assert_eq!(
                (choice.ordinal, choice.preference_rank),
                (slot, rank),
                "{case}"
            );
            match action.action {
                ActionTag::EventChoice => {
                    assert_eq!(action.input, InputCommand::Tap(picked), "{case}");
                    taps.push(action.action);
                }
                ActionTag::EventConfirm => {
                    assert_eq!(
                        action.input,
                        InputCommand::Tap(LogicalPoint::new(picked.0[0], 683)),
                        "{case}"
                    );
                    taps.push(action.action);
                    break;
                }
                other => panic!("{case}: unexpected {other:?}"),
            }
            round.control(
                now + 1,
                EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
            );
            if !swallowed || taps.len() == 2 {
                if let Some(frame) = raised.take() {
                    assert_eq!(frame.rules.route.event.selected_ordinal, Some(slot));
                    observed = frame;
                } else {
                    observed.rules.route.event.selected = SelectionProof::Selected;
                    observed.rules.route.event.selected_ordinal = Some(slot);
                }
            }
        }
    }
    let mut expected = vec![ActionTag::EventChoice];
    if swallowed {
        expected.push(ActionTag::EventChoice);
    }
    expected.push(ActionTag::EventConfirm);
    assert_eq!(taps, expected, "{case}");
    eprintln!("{case}: slot {slot}, {taps:?}");
}

#[test]
#[ignore = "requires local runtime assets and configured OCR models"]
fn dawn_fragment_raises_event_weights_after_loading_visual_profiles() {
    use sugar_core::{
        FrameSnapshot,
        codex_entry::CodexDetails,
        entry::Chapter,
        round::RoundObservation,
        route_map::{MapEvidence, MapTile, NodePosition, RouteNode, RoutePick},
    };
    let pick = |engine, config, ledger: GoalLedger, alternate| {
        let actor = ledger.actor();
        let mut round = Round::new(engine, config, ledger, 0);
        round.choose_cultivation(actor);
        let origin = NodePosition::new(3, 2).unwrap();
        let mut map = MapEvidence::default();
        map.set_origin(origin, Some(true));
        map.upper = Some(true);
        for row in 1..=5 {
            let point = NodePosition::new(row, 3).unwrap();
            let kind = match row {
                2 => Some(RouteNode::Event),
                3 => Some(alternate),
                _ => None,
            };
            map.graph.set_link(origin, point, Some(kind.is_some()));
            map.graph.set_tile(
                point,
                kind.map(|kind| MapTile {
                    kind,
                    reward: Default::default(),
                }),
            );
        }
        let mut view = RoundObservation::default();
        view.route.map = Some(map);
        for seq in 1..=12 {
            match round
                .on_frame(seq * 450, FrameSnapshot::known(seq, PageId::Route), &view)
                .engine
            {
                EngineStep::Act(action) => {
                    assert_eq!(action.action, ActionTag::RouteSelect);
                    return action.input;
                }
                EngineStep::Wait(_) => {}
                step => panic!("unexpected route decision {step:?}"),
            }
        }
        panic!("route did not dispatch");
    };
    let observer = observer();
    let catalog = SettingsCatalog::new(observer.assets()).unwrap();
    for id in ["S5-05", "S5-07", "S5-08", "S5-09"] {
        let settings = SugarSettings::defaults(&catalog)
            .unwrap()
            .recommended_build(&catalog, id)
            .unwrap();
        let mut compiled = settings.compile(&catalog, false).unwrap();
        observer.prepare(&mut compiled.round);
        let actor = compiled.goals.actor;
        let mut ledger = GoalLedger::new(compiled.goals);
        let receive = |ledger: &mut GoalLedger, slot| {
            let item = &settings.equipment().by_slot(slot)[0];
            assert!(
                ledger
                    .receive(GoalReceipt {
                        id: format!("equip {item}").into(),
                        confirmed: true,
                        actor: Some(actor),
                        fact: GoalFact::Gear {
                            slot,
                            name: item.as_str().into(),
                            quality: None,
                            unknown: false
                        },
                    })
                    .unwrap()
            );
        };
        receive(&mut ledger, GearSlot::Armor);
        receive(&mut ledger, GearSlot::Accessory);
        let tap = |branch: RoutePick| InputCommand::Tap(branch.point());
        let cfg = &compiled.round;
        assert_eq!(
            pick(
                compiled.engine,
                cfg.clone(),
                ledger.clone(),
                RouteNode::Safety
            ),
            tap(RoutePick::Upper),
            "{id} 天幕"
        );
        let mut done = ledger.clone();
        receive(&mut done, GearSlot::Weapon);
        assert_eq!(
            pick(compiled.engine, cfg.clone(), done, RouteNode::Safety),
            tap(RoutePick::Middle),
            "{id} 拿齐后"
        );
        assert_eq!(
            pick(
                compiled.engine,
                cfg.clone(),
                ledger.clone(),
                RouteNode::Shop
            ),
            tap(RoutePick::Middle),
            "{id} 保留商店机会"
        );
        let mut custom = cfg.clone();
        custom.routes.map.general_weights = Some([0, 0, 0, 100, 0, 0, 0, 0]);
        assert_eq!(
            pick(compiled.engine, custom, ledger.clone(), RouteNode::Safety),
            tap(RoutePick::Middle),
            "{id} 自定义权重"
        );
        for (map, element) in [("幻象剧场", 3), ("裁决之沼", 5)] {
            let mut other = cfg.clone();
            other.entry.chapter = Chapter::Zero;
            other.entered_codex = Some(CodexDetails {
                map: Some(
                    (other
                        .codex
                        .maps
                        .iter()
                        .position(|row| row.name == map)
                        .unwrap()
                        + 1) as u8,
                ),
                element: Some(element),
            });
            assert_eq!(
                pick(compiled.engine, other, ledger.clone(), RouteNode::Safety),
                tap(RoutePick::Middle),
                "{id} {map}"
            );
        }
    }
}

#[test]
#[ignore = "requires a local mainland event frame, models and runtime assets"]
fn event_gear_goal_uses_the_internal_id_and_respects_the_players_choice() {
    const TARGET: &str = "凝结的光辉残片";
    let mut observer = observer();
    let image = event_frame();
    for (case, wanted, owned, available, manual, slot) in [
        ("missing target", true, false, true, false, 3),
        ("player prefers flash", true, false, true, true, 2),
        ("already wearing target", true, true, true, false, 2),
        ("no target", false, false, true, false, 2),
        ("target unavailable", true, false, false, false, 2),
    ] {
        let catalog = SettingsCatalog::new(observer.assets()).unwrap();
        let base = SugarSettings::defaults(&catalog)
            .unwrap()
            .recommended_build(&catalog, "S5-05")
            .unwrap();
        let mut record: Value = serde_json::from_slice(&base.encode_active().unwrap()).unwrap();
        record["values"]["c7"] = json!(wanted);
        record["equipmentChoices"]["weapon"] = json!([TARGET]);
        record["eventPreferences"] = if manual {
            json!({ (STAGE): [FLASH] })
        } else {
            json!({})
        };
        let compiled =
            SugarSettings::decode_active(&serde_json::to_vec(&record).unwrap(), &catalog)
                .unwrap()
                .compile(&catalog, false)
                .unwrap();
        let actor = compiled.goals.actor;
        let mut goals = GoalLedger::new(compiled.goals);
        if owned {
            assert!(
                goals
                    .receive(GoalReceipt {
                        id: "already equipped".into(),
                        confirmed: true,
                        actor: Some(actor),
                        fact: GoalFact::Gear {
                            slot: GearSlot::Weapon,
                            name: TARGET.into(),
                            quality: None,
                            unknown: false,
                        },
                    })
                    .unwrap()
            );
        }
        assert_eq!(
            goals
                .gear_priority(GearSlot::Weapon, &TARGET.into())
                .is_some(),
            wanted && !owned,
            "{case}",
        );
        let mut observed = observer
            .observe(&image, 1, &compiled.round, &goals)
            .unwrap();
        let event = &mut observed.rules.route.event;
        assert_eq!(event.identity, EventIdentity::Verified);
        assert_eq!(event.stage.as_ref().unwrap().as_str(), STAGE);
        assert_eq!(event.options[2].direct.equipment, [TARGET.into()]);
        if !available {
            event.options[2].available = Some(false);
        }
        let mut round = Round::new(compiled.engine, compiled.round, goals, 0);
        round.choose_cultivation(actor);
        assert_event_actions(
            case,
            round,
            observed,
            slot,
            manual.then_some(1),
            false,
            None,
        );
    }
}

#[test]
#[ignore = "requires the archived mainland gallery sequence and local runtime assets"]
fn gallery_preferences_need_agreement_and_confirm_on_the_original_slot() {
    let mut observer = observer();
    let root = path("SUGAR_GALLERY_FRAMES");
    let read = |directory, name| {
        let pixels = image::open(root.join(directory).join(name))
            .unwrap()
            .into_rgba8();
        let (w, h) = pixels.dimensions();
        RgbaFrame::from_capture(pixels.into_raw(), w, h).unwrap()
    };
    for (branch, unselected, selected) in [
        (
            "uk_402_s01_13b-1",
            "渴望的品鉴_child-unselected_400a88e6d8e0.png",
            "渴望的品鉴_child-selected_45611687491c.png",
        ),
        (
            "uk_402_s01_13b-2",
            "渴望的品鉴_子阶段_未选_b26c7b9e705a.png",
            "渴望的品鉴_子阶段_扭曲神话选中_1b99b39ea13e.png",
        ),
        (
            "uk_402_s01_13b-3",
            "渴望的品鉴_child-unselected_b70a3479235d.png",
            "渴望的品鉴_child-selected_04201bbf42f8.png",
        ),
    ] {
        let board = read(branch, unselected);
        let middle = read(branch, selected);
        for (prefs, slot, rank, swallowed) in [
            ([1, 1, 1], 1, Some(1), false),
            ([2, 2, 2], 2, Some(1), true),
            ([3, 3, 3], 3, Some(1), false),
            ([0, 0, 0], 3, None, false),
            ([1, 2, 1], 3, None, false),
            ([1, 0, 1], 3, None, false),
            ([4, 4, 4], 3, None, false),
        ] {
            let catalog = SettingsCatalog::new(observer.assets()).unwrap();
            let mut record = settings_record(&catalog);
            record["values"]["c40"] = json!(8);
            let options = (1..=3)
                .zip(prefs)
                .filter(|&(_, slot)| slot > 0)
                .map(|(i, slot)| {
                    let stage = format!("uk_402_s01_13b-{i}");
                    (
                        stage.clone(),
                        json!([format!("{stage}_s{}", if slot == 4 { 1 } else { slot })]),
                    )
                })
                .collect::<serde_json::Map<_, _>>();
            record["eventPreferences"] = Value::Object(options);
            let settings =
                SugarSettings::decode_active(&serde_json::to_vec(&record).unwrap(), &catalog)
                    .unwrap();
            let code = SettingsProfile::new("品鉴复验", settings)
                .unwrap()
                .export_ds1()
                .unwrap();
            let compiled = SettingsProfile::import_ds1(&code, None, &catalog)
                .unwrap()
                .into_settings()
                .compile(&catalog, false)
                .unwrap();
            let goals = GoalLedger::new(compiled.goals);
            let mut observed = observer
                .observe(&board, 1, &compiled.round, &goals)
                .unwrap();
            let event = &mut observed.rules.route.event;
            assert_eq!(event.identity, EventIdentity::Ambiguous);
            assert!(event.stage.is_none());
            assert_eq!(event.catalog_candidates.len(), 3);
            assert!(
                event
                    .options
                    .iter()
                    .all(|option| option.direct.kinds.is_empty())
            );
            if prefs[0] == 4 {
                event.options[0].available = Some(false);
                for candidate in &mut event.catalog_candidates {
                    candidate.options[0].available = Some(false);
                }
            }
            let raised = (slot == 2).then(|| {
                observer
                    .observe(&middle, 2, &compiled.round, &goals)
                    .unwrap()
            });
            assert_event_actions(
                &format!("{branch} {prefs:?}"),
                Round::new(compiled.engine, compiled.round, goals, 0),
                observed,
                slot,
                rank,
                swallowed,
                raised,
            );
        }
    }
}
