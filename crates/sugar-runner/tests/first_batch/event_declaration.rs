use super::*;
use sugar_core::round::RoundObservation;
use sugar_core::{
    FrameSnapshot, GearSlot, GoalFact, GoalReceipt, InputCommand, LogicalPoint, PageId,
};

const DECLARE: InputCommand = InputCommand::Tap(LogicalPoint::new(1185, 599));
const RIGHT: InputCommand = InputCommand::Tap(LogicalPoint::new(975, 575));
const CENTER: InputCommand = InputCommand::Tap(LogicalPoint::new(640, 575));
const RING: &str = "只剩一只的结婚戒指";
const QUILL: &str = "断裂的黄金羽毛笔";
const VENDORS: [(&str, &str); 2] = [
    ("uk_402_s01_01a", "遗物摊贩_7e6545d998b4.png"),
    ("uk_402_s01_01b", "遗物摊贩_89f8f04d875b.png"),
];

fn gray_declaration(original: &image::RgbaImage) -> image::RgbaImage {
    let mut gray = original.clone();
    for y in 578..671 {
        for x in 1158..1267 {
            let [r, g, b, a] = original.get_pixel(x, y).0;
            let dim = r.min(g).min(b).min(180);
            gray.put_pixel(x, y, image::Rgba([dim, dim, dim, a]));
        }
    }
    gray
}

#[test]
#[ignore = "requires both CN relic vendor photos and portable hybrid OCR"]
fn relic_vendor_rechecks_a_previously_available_declaration_before_falling_back() {
    let mut observer = observer_with(hybrid_models());
    let mut deviations = Vec::new();
    for (stage, file) in VENDORS {
        let pixels = fixture(&format!("素材库/原图/事件/S3/遗物摊贩/{stage}/{file}"));
        let gray = RgbaFrame::new(gray_declaration(&pixels).into_raw()).unwrap();
        let original = RgbaFrame::new(pixels.into_raw()).unwrap();
        let ordinary = if stage.ends_with('a') { RIGHT } else { CENTER };
        for (name, gray_frames, expected_at, expected_input) in [
            ("always available", 0..=0, 1250, DECLARE),
            ("gray at decision", 6..=6, 1500, DECLARE),
            ("gray before decision", 5..=5, 1250, DECLARE),
            ("stays gray after decision", 6..=28, 2000, ordinary.clone()),
            ("initially gray", 1..=5, 1250, DECLARE),
            ("gray at decision for two frames", 6..=7, 1750, DECLARE),
            ("always gray", 1..=28, 1250, ordinary),
        ] {
            let mut round = event_round(&mut observer, Some(RING), false);
            let mut rechecks = 0;
            let actual = (1..=28).find_map(|sequence| {
                let at = (sequence - 1) * 250;
                let disabled = gray_frames.contains(&sequence);
                let frame = if disabled { &gray } else { &original };
                let seen = observer
                    .observe(frame, sequence, &round.config, &round.goals)
                    .unwrap();
                assert_eq!(seen.rules.route.event.can_declare_battle, Some(!disabled));
                let step = round.on_frame(at, seen.diagnosis.frame, &seen.rules).engine;
                match step {
                    EngineStep::Recover(intent) => {
                        assert_eq!(intent.reason, sugar_core::Recovery::RecheckFrame);
                        assert!(intent.ticket.is_none());
                        rechecks += 1;
                    }
                    EngineStep::Act(intent) => {
                        round.control(
                            at,
                            EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                        );
                        if intent.action == ActionTag::EventChoice {
                            assert!(!disabled || intent.input != DECLARE);
                            return Some((at, intent.input));
                        }
                    }
                    _ => {}
                }
                None
            });
            println!("{stage} {name}: first={actual:?}, rechecks={rechecks}");
            if actual != Some((expected_at, expected_input)) {
                deviations.push((stage, name, actual));
            }
        }
    }
    assert!(deviations.is_empty(), "{deviations:?}");
}

#[test]
#[ignore = "requires CN relic vendor footage and portable hybrid OCR"]
fn relic_vendor_declaration_survives_a_two_pixel_shift_and_preserves_stage_when_disabled() {
    let mut observer = observer_with(hybrid_models());
    for (stage, file) in VENDORS {
        let original = fixture(&format!("素材库/原图/事件/S3/遗物摊贩/{stage}/{file}"));
        let mut shifted = original.clone();
        let gray = gray_declaration(&original);
        let mut absent = original.clone();
        let mut occluded = original.clone();
        for y in 578..671 {
            for x in 1158..1267 {
                shifted.put_pixel(x, y, *original.get_pixel(x + 2, y));
                let a = original.get_pixel(x, y).0[3];
                absent.put_pixel(x, y, image::Rgba([0, 0, 0, a]));
                if x >= 1210 {
                    occluded.put_pixel(x, y, image::Rgba([0, 0, 0, a]));
                }
            }
        }
        for (label, pixels, available) in [
            ("original", original, true),
            ("shifted", shifted, true),
            ("gray", gray, false),
            ("absent", absent, false),
            ("occluded", occluded, false),
        ] {
            let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
            let mut round = event_round(&mut observer, Some(RING), false);
            let observed = observer
                .observe(&frame, 1, &round.config, &round.goals)
                .unwrap();
            let event = &observed.rules.route.event;
            println!(
                "{label}: stage={:?} button={:?} gear={:?}",
                event.stage, event.can_declare_battle, event.declaration_equipment
            );
            let choices = recorded_choices(&mut observer, &mut round, &frame, false, 1);
            assert_eq!(event.can_declare_battle, Some(available), "{label}");
            assert_eq!(
                event.stage.as_ref().map(|id| id.as_str()),
                Some(stage),
                "{label}"
            );
            assert_eq!(event.declaration_equipment, [RING.into()], "{label}");
            assert_eq!(choices[0].1 == DECLARE, available, "{label}");
            let reason = if available {
                "缺少只剩一只的结婚戒指，选择宣战"
            } else {
                "当前宣战按钮不可用，选择普通选项"
            };
            assert_eq!(choices[0].2.as_deref(), Some(reason), "{label}");
            if available {
                assert_eq!(choices[0].0, 1250, "{label}");
            }
        }
    }
}

fn event_round(
    observer: &mut LiveObserver<sugar_ocr_onnx::LocalOcr>,
    gear: Option<&str>,
    prefers_battle: bool,
) -> Round {
    observer.clear();
    let (slot, key, enabled) = match gear {
        Some(QUILL) => (GearSlot::Weapon, "weapon", "c7"),
        Some("恶灵面具") => (GearSlot::Armor, "armor", "c10"),
        _ => (GearSlot::Accessory, "accessory", "c13"),
    };
    let compiled = compile(observer, |values| {
        values["values"][enabled] = gear.is_some().into();
        if let Some(name) = gear {
            values["equipmentChoices"][key] = serde_json::json!([name]);
        }
        values["eventCombat"] = prefers_battle.into();
    });
    let mut goals = GoalLedger::new(compiled.goals);
    goals.set_memory_upgrade_pending(false);
    assert_eq!(
        goals.gear_targets(slot).first().map(|name| name.as_str()),
        gear
    );
    let mut round = Round::new(compiled.engine, compiled.round, goals, 0);
    round.config.routes.event.enabled = true;
    assert_eq!(round.config.routes.event.declare_battle, prefers_battle);
    round
}

fn recorded_choices(
    observer: &mut LiveObserver<sugar_ocr_onnx::LocalOcr>,
    round: &mut Round,
    frame: &RgbaFrame,
    disable_declaration: bool,
    count: usize,
) -> Vec<(u64, InputCommand, Option<String>)> {
    let mut choices = vec![];
    for sequence in 1..=28 {
        let now = (sequence - 1) * 250;
        let mut seen = observer
            .observe(frame, sequence, &round.config, &round.goals)
            .unwrap();
        if sequence == 1 {
            let view = &seen.rules.route.event;
            println!(
                "{:?} {:?} {:?}",
                view.stage, view.can_declare_battle, view.text_review
            );
        }
        if disable_declaration {
            seen.rules.route.event.can_declare_battle = Some(false);
        }
        let step = round.on_frame(now, seen.diagnosis.frame, &seen.rules);
        if let EngineStep::Act(action) = step.engine {
            println!("{now}ms {:?} {:?}", action.action, action.input);
            round.control(
                now,
                EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
            );
            if action.action == ActionTag::EventChoice {
                let reason = step
                    .event_decision
                    .and_then(|event| event.declaration_reason);
                choices.push((now, action.input, reason));
                if choices.len() == count {
                    break;
                }
            }
        }
    }
    assert_eq!(choices.len(), count, "event must continue");
    choices
}

#[test]
#[ignore = "requires photographed CN relic vendors and the portable hybrid OCR bundle"]
fn relic_vendor_target_observation_and_choice() {
    let before = env::var_os("SUGAR_EQ_BASELINE").is_some();
    let mut observer = observer_with(hybrid_models());
    for (stage, file) in VENDORS {
        let frame = RgbaFrame::new(
            fixture(&format!("素材库/原图/事件/S3/遗物摊贩/{stage}/{file}")).into_raw(),
        )
        .unwrap();
        let mut round = event_round(&mut observer, Some(RING), false);
        let choices = recorded_choices(&mut observer, &mut round, &frame, false, 2);
        let expected = if before { RIGHT } else { DECLARE };
        assert!(
            choices.iter().all(|(_, action, _)| *action == expected),
            "{stage}: {choices:?}"
        );
        assert!(
            choices[0].0 < choices[1].0,
            "bounded feedback precedes retry"
        );
        assert!(round.goals.worn_gear(GearSlot::Accessory).is_none());
        for sequence in 100..105 {
            let step = round.on_frame(
                8_000 + (sequence - 100) * 250,
                FrameSnapshot::known(sequence, PageId::Battle),
                &RoundObservation::default(),
            );
            assert!(!matches!(step.engine, EngineStep::Act(ref action) if action.input == DECLARE));
        }
        assert!(round.goals.worn_gear(GearSlot::Accessory).is_none());
        let mut round = event_round(&mut observer, None, false);
        assert_eq!(
            recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1,
            RIGHT
        );
        if before {
            continue;
        }
        let mut round = event_round(&mut observer, Some(RING), false);
        assert_ne!(
            recorded_choices(&mut observer, &mut round, &frame, true, 1)[0].1,
            DECLARE
        );
        let mut round = event_round(&mut observer, Some(RING), false);
        round.config.routes.event.collecting = true;
        assert_ne!(
            recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1,
            DECLARE
        );
        let mut round = event_round(&mut observer, Some(RING), false);
        assert!(
            round
                .goals
                .receive(GoalReceipt {
                    id: "wear-test".into(),
                    confirmed: true,
                    actor: Some(round.goals.actor()),
                    fact: GoalFact::WornEquipment {
                        slot: GearSlot::Accessory,
                        name: RING.into(),
                        quality: None,
                        unknown: false,
                    },
                })
                .unwrap()
        );
        assert_eq!(
            recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1,
            RIGHT
        );
        let mut round = event_round(&mut observer, Some(RING), true);
        assert_eq!(
            recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1,
            DECLARE
        );
        if stage.ends_with('b') {
            let mut round = event_round(&mut observer, Some(RING), false);
            round
                .config
                .routes
                .event
                .preferred
                .insert(stage.into(), vec!["uk_402_s01_01b_s2".into()]);
            assert_eq!(
                recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1,
                CENTER
            );
        }
    }
}

#[test]
#[ignore = "requires a photographed CN declaration board; battle feedback is simulated"]
fn declaration_handoff_only_retries_the_button_on_its_own_page() {
    let mut observer = observer_with(hybrid_models());
    let frame = RgbaFrame::new(
        fixture("素材库/原图/事件/S3/遗物摊贩/uk_402_s01_01b/遗物摊贩_89f8f04d875b.png").into_raw(),
    )
    .unwrap();
    for start_taps in [0, 1, 2] {
        let mut round = event_round(&mut observer, Some(RING), false);
        round.config.combat.strategy = sugar_core::combat::Strategy::Auto;
        let event_clicks = if start_taps == 2 { 2 } else { 1 };
        let choices = recorded_choices(&mut observer, &mut round, &frame, false, event_clicks);
        assert!(choices.iter().all(|(_, input, _)| *input == DECLARE));
        let mut sequence = 100;
        let mut now = choices.last().unwrap().0 + 250;
        let mut battle = RoundObservation::default();
        battle.common.battle.enemy_info = Some(false);
        battle.common.battle.declaration_needed = Some(start_taps > 0);
        battle.common.battle.combat.auto = Some(true);
        let mut emitted = 0;
        for _ in 0..24 {
            sequence += 1;
            now += 250;
            let step = round.on_frame(now, FrameSnapshot::known(sequence, PageId::Battle), &battle);
            if let EngineStep::Act(intent) = step.engine {
                assert_eq!(intent.action, ActionTag::BattleStart);
                assert_eq!(intent.input, InputCommand::Tap(LogicalPoint::new(655, 589)));
                round.control(
                    now,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
                emitted += 1;
                if emitted == start_taps {
                    battle.common.battle.declaration_needed = Some(false);
                }
            }
        }
        assert_eq!(emitted, start_taps);
        for _ in 0..8 {
            sequence += 1;
            now += 250;
            let step = round.on_frame(
                now,
                FrameSnapshot::known(sequence, PageId::EquipmentRecipient),
                &RoundObservation::default(),
            );
            assert!(!matches!(step.engine, EngineStep::Act(ref intent)
                if intent.action == ActionTag::BattleStart || intent.input == DECLARE));
        }
        assert!(round.goals.worn_gear(GearSlot::Accessory).is_none());
    }
}

#[test]
#[ignore = "requires CN relic vendor and critic photos with hybrid OCR"]
fn phantom_theater_s3_takes_an_event_target_then_prefers_engraving() {
    use sugar_core::{
        EventQuotas, GearChoice, GearQuality, GoalActor, GoalConfig, GoalSection, GoalTarget,
        MarkKind,
        codex_entry::{CodexDetails, CodexMap},
        seasons::Season,
    };
    let mut observer = observer_with(hybrid_models());
    let target = |slot, name: &str, required| {
        GoalTarget::gear_priorities(
            slot,
            required,
            vec![GearChoice {
                name: name.into(),
                display_name: name.into(),
                quality: Some(GearQuality::Rare),
            }],
        )
        .unwrap()
    };
    let plan = |observer: &mut LiveObserver<_>, quill| {
        let mut round = event_round(observer, None, false);
        round.config.season.season = Season::S3;
        round.config.neutral_event_map = Some("幻象剧场".into());
        round.config.codex.maps = ["幻象剧场", "裁决之沼"]
            .into_iter()
            .map(|name| CodexMap {
                name: name.into(),
                fixed_element: None,
            })
            .collect();
        round.config.entered_codex = Some(CodexDetails {
            map: Some(1),
            element: Some(3),
        });
        round.config.equipment.engraving_enabled = true;
        round.config.equipment.s3_linked = true;
        let mut targets = vec![
            target(GearSlot::Accessory, RING, true),
            GoalTarget::strict_marks(
                MarkKind::Equipment,
                "装备刻印",
                ["生成增伤", "推迟增伤", "消耗增伤"]
                    .map(Into::into)
                    .to_vec(),
                vec![],
            )
            .unwrap(),
        ];
        if let Some(required) = quill {
            targets.push(target(GearSlot::Weapon, QUILL, required));
        }
        round.goals = GoalLedger::new(GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: true,
            quotas: EventQuotas::default(),
            targets,
        });
        round
    };
    let vendor = RgbaFrame::new(
        fixture("素材库/原图/事件/S3/遗物摊贩/uk_402_s01_01b/遗物摊贩_89f8f04d875b.png").into_raw(),
    )
    .unwrap();
    for (codex, declare) in [
        (
            Some(CodexDetails {
                map: Some(1),
                element: Some(3),
            }),
            true,
        ),
        (
            Some(CodexDetails {
                map: Some(2),
                element: Some(3),
            }),
            false,
        ),
        (
            Some(CodexDetails {
                map: None,
                element: Some(3),
            }),
            false,
        ),
        (
            Some(CodexDetails {
                map: Some(1),
                element: Some(5),
            }),
            false,
        ),
        (
            Some(CodexDetails {
                map: Some(1),
                element: None,
            }),
            false,
        ),
        (None, false),
    ] {
        let mut round = plan(&mut observer, None);
        round.config.entered_codex = codex;
        assert_eq!(
            recorded_choices(&mut observer, &mut round, &vendor, false, 1)[0].1 == DECLARE,
            declare,
            "{codex:?}"
        );
        assert!(round.goals.worn_gear(GearSlot::Accessory).is_none());
    }

    for (name, stage, photo, engraving_x) in [
        ("无情的批评家", "uk_402_s01_05b", "31f8cd0c1feb", 305),
        ("唯美主义者", "uk_402_s01_14a", "8d9aaf36a25a", 310),
    ] {
        let engrave = InputCommand::Tap(LogicalPoint::new(engraving_x, 575));
        let frame = RgbaFrame::new(
            fixture(&format!(
                "素材库/原图/事件/S3/{name}/{stage}/{name}_{photo}.png"
            ))
            .into_raw(),
        )
        .unwrap();
        for smart in [false, true] {
            for (quill, gray, player_preference, expected) in [
                (Some(true), false, false, DECLARE),
                (None, false, false, engrave.clone()),
                (Some(false), false, false, engrave.clone()),
                (Some(true), true, false, engrave.clone()),
                (Some(true), false, true, engrave.clone()),
            ] {
                let mut round = plan(&mut observer, quill);
                round.config.routes.event.smart = smart;
                assert!(
                    round
                        .goals
                        .receive(GoalReceipt {
                            id: "worn-ring".into(),
                            actor: Some(GoalActor::Top),
                            confirmed: true,
                            fact: GoalFact::WornEquipment {
                                slot: GearSlot::Accessory,
                                name: RING.into(),
                                quality: Some(GearQuality::Rare),
                                unknown: false,
                            }
                        })
                        .unwrap()
                );
                if player_preference {
                    round
                        .config
                        .routes
                        .event
                        .preferred
                        .insert(stage.into(), vec![format!("{stage}_s1").into()]);
                }
                assert_eq!(
                    recorded_choices(&mut observer, &mut round, &frame, gray, 1)[0].1,
                    expected,
                    "{stage} {smart} {quill:?} {gray} {player_preference}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires photographed CN critic and aesthete events and the portable hybrid OCR bundle"]
fn golden_quill_declaration_branches() {
    let mut observer = observer_with(hybrid_models());
    for (name, stage, photo) in [
        ("无情的批评家", "uk_402_s01_05a", "f0a29dea02f3"),
        ("无情的批评家", "uk_402_s01_05b", "31f8cd0c1feb"),
        ("无情的批评家", "uk_402_s01_05c", "8e7b5c6564e7"),
        ("无情的批评家", "uk_402_s01_05d", "3bdf650694b3f2cd"),
        ("唯美主义者", "uk_402_s01_14a", "8d9aaf36a25a"),
        ("唯美主义者", "uk_402_s01_14b", "cf05e8794567"),
        ("唯美主义者", "uk_402_s01_14c", "47083efd4957"),
    ] {
        let frame = RgbaFrame::new(
            fixture(&format!(
                "素材库/原图/事件/S3/{name}/{stage}/{name}_{photo}.png"
            ))
            .into_raw(),
        )
        .unwrap();
        let mut round = event_round(&mut observer, Some(QUILL), false);
        let observed = observer
            .observe(&frame, 1, &round.config, &round.goals)
            .unwrap();
        let event = &observed.rules.route.event;
        println!(
            "{stage}: {:?}",
            (
                event.stage.as_ref(),
                event.can_declare_battle,
                &event.text_review
            )
        );
        let button_available = event.can_declare_battle == Some(true);
        assert_eq!(button_available, stage != "uk_402_s01_05d", "{stage}");
        if button_available {
            assert_eq!(event.stage.as_ref().map(|id| id.as_str()), Some(stage));
        }
        assert_eq!(
            recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1 == DECLARE,
            button_available,
            "{stage}"
        );
    }
}

#[test]
#[ignore = "requires a CN S4 event screenshot and the portable hybrid OCR bundle"]
fn rational_remains_prefers_the_direct_target_over_declaration() {
    let mut observer = observer_with(hybrid_models());
    let frame = RgbaFrame::new(
        fixture(
            "素材库/原图/事件/国服/简体/万花筒孵化场/理性的残渣/uk_403_s01_11a/理性的残渣_e66e8a6932c0.png",
        )
        .into_raw(),
    )
    .unwrap();
    let gear = "入侵者观察记录";
    let mut round = event_round(&mut observer, Some(gear), false);
    let observed = observer
        .observe(&frame, 1, &round.config, &round.goals)
        .unwrap();
    let event = &observed.rules.route.event;
    assert_eq!(
        event.stage.as_ref().map(|id| id.as_str()),
        Some("uk_403_s01_11a")
    );
    assert_eq!(event.can_declare_battle, Some(true));
    assert_eq!(
        event.declaration_equipment,
        [sugar_core::GoalName::from(gear)]
    );
    assert_eq!(
        recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1,
        RIGHT
    );
}

#[test]
#[ignore = "requires CN marsh event photos with readable dice-result text"]
fn marsh_declaration_beats_a_dice_dependent_reward_at_the_same_tier() {
    let mut observer = observer_with(hybrid_models());
    for (event, stage, photo, gear) in [
        (
            "警告",
            "uk_905_s02_04b",
            "bc000274e10fa2dd",
            "盗猎者的探路器",
        ),
        (
            "贪婪的代价",
            "uk_905_s02_06a",
            "d86743ddbb9efb0a",
            "恶灵面具",
        ),
    ] {
        let frame = RgbaFrame::new(
            fixture(&format!(
                "素材库/原图/事件/裁决之沼/{event}/{stage}/{event}_{photo}.png"
            ))
            .into_raw(),
        )
        .unwrap();
        let mut round = event_round(&mut observer, Some(gear), false);
        let observed = observer
            .observe(&frame, 1, &round.config, &round.goals)
            .unwrap();
        let option = &observed.rules.route.event.options[0];
        let name = sugar_core::GoalName::from(gear);
        assert!(
            option.conditional_equipment.contains(&name),
            "{stage}: {option:?}"
        );
        assert_eq!(
            recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1,
            DECLARE,
            "{stage}"
        );
        let mut round = event_round(&mut observer, Some(gear), false);
        assert_ne!(
            recorded_choices(&mut observer, &mut round, &frame, true, 1)[0].1,
            DECLARE,
            "{stage}"
        );
    }
}

#[test]
#[ignore = "requires the CN torn-heart boards and portable hybrid OCR"]
fn torn_heart_keeps_explicit_preferences_and_the_unrelated_fallback() {
    use sugar_core::route_events::SelectionProof;

    let mut observer = observer_with(hybrid_models());
    let gear = "某人的信";
    for (stage, filename, wanted, preferred, ordinary) in [
        (
            "uk_402_s01_04a",
            "撕裂的真心_88032dc5ca84.png",
            CENTER,
            305,
            RIGHT,
        ),
        (
            "uk_402_s01_04a",
            "某人的信_parent-options_0b328507f7dd.png",
            CENTER,
            305,
            RIGHT,
        ),
        (
            "uk_402_s01_04b",
            "撕裂的真心_91a87dfa704d.png",
            DECLARE,
            305,
            RIGHT,
        ),
        (
            "uk_402_s01_04c",
            "撕裂的真心_7cca8002e2f3.png",
            InputCommand::Tap(LogicalPoint::new(980, 575)),
            310,
            InputCommand::Tap(LogicalPoint::new(980, 575)),
        ),
    ] {
        let frame = RgbaFrame::new(
            fixture(&format!(
                "素材库/原图/事件/S3/撕裂的真心/{stage}/{filename}"
            ))
            .into_raw(),
        )
        .unwrap();
        let mut round = event_round(&mut observer, Some(gear), false);
        assert_eq!(
            recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1,
            wanted
        );

        let mut round = event_round(&mut observer, Some(gear), false);
        round
            .config
            .routes
            .event
            .preferred
            .insert(stage.into(), vec![format!("{stage}_s1").as_str().into()]);
        assert_eq!(
            recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1,
            InputCommand::Tap(LogicalPoint::new(preferred, 575))
        );
        let mut seen = observer
            .observe(&frame, 50, &round.config, &round.goals)
            .unwrap();
        seen.rules.route.event.selected = SelectionProof::Selected;
        seen.rules.route.event.selected_ordinal = Some(1);
        let confirmed = (50..57).find_map(|sequence| {
            seen.diagnosis.frame.sequence = sequence;
            match round
                .on_frame(
                    1750 + (sequence - 50) * 250,
                    seen.diagnosis.frame,
                    &seen.rules,
                )
                .engine
            {
                EngineStep::Act(action) if action.action == ActionTag::EventConfirm => {
                    Some(action.input)
                }
                _ => None,
            }
        });
        assert_eq!(
            confirmed,
            Some(InputCommand::Tap(LogicalPoint::new(preferred, 683))),
            "{stage}"
        );

        let mut round = event_round(&mut observer, None, false);
        assert_eq!(
            recorded_choices(&mut observer, &mut round, &frame, false, 1)[0].1,
            ordinary
        );
    }
}
