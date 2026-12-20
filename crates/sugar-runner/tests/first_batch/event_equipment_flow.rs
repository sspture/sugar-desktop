use super::*;
use sugar_core::{
    FrameSnapshot, GearSlot, GoalActor, GoalFact, GoalReceipt, InputCommand, PageId,
    round::RoundObservation,
};

const LETTER: &str = "某人的信";
const RING: &str = "只剩一只的结婚戒指";
const LETTER_DIR: &str = "素材库/原图/事件/S3/撕裂的真心/uk_402_s01_04a";

#[test]
#[ignore = "requires CN event reward photos and hybrid OCR"]
fn event_gear_assignment_uses_the_arrived_reward_after_combat_or_skip() {
    let mut observer = observer_with(hybrid_models());
    let shot =
        |filename| RgbaFrame::new(fixture(&format!("{LETTER_DIR}/{filename}")).into_raw()).unwrap();
    let recipient = [
        shot("某人的信_free-reward-before_398ed2ced367.png"),
        shot("某人的信_recipient-selected_c821b3eda9fc.png"),
    ];
    let result = shot("某人的信_received-result_ab6c943a40fe.png");
    for (battle, target, simulated_ring, delivered) in [
        (false, LETTER, false, true),
        (true, LETTER, false, true),
        (true, RING, true, true),
        (true, RING, false, true),
        (true, RING, true, false),
    ] {
        observer.clear();
        let mut compiled = compile(&mut observer, |values| {
            values["values"]["c13"] = true.into();
            values["values"]["c14"] = "1".into();
            values["equipmentChoices"]["accessory"] = serde_json::json!([target]);
        });
        compiled.goals.actor = GoalActor::Middle;
        compiled.round.equipment.enabled = true;
        compiled.round.equipment.actor = GoalActor::Middle;
        compiled.round.recipient.enabled = true;
        compiled.round.recipient.actor = GoalActor::Middle;
        let mut round = Round::new(
            compiled.engine,
            compiled.round,
            GoalLedger::new(compiled.goals),
            0,
        );
        if battle {
            for sequence in 1..=4 {
                round.on_frame(
                    sequence * 250,
                    FrameSnapshot::known(sequence, PageId::Battle),
                    &RoundObservation::default(),
                );
            }
        }
        assert!(round.goals.worn_gear(GearSlot::Accessory).is_none());
        let expected_here = target == LETTER || simulated_ring;
        let mut selected = false;
        let mut confirmed = false;
        for sequence in 5..=20 {
            let now = sequence * 250;
            let mut observed = observer
                .observe(
                    &recipient[usize::from(selected)],
                    sequence,
                    &round.config,
                    &round.goals,
                )
                .unwrap();
            assert_eq!(
                observed
                    .rules
                    .equipment
                    .recipient
                    .name
                    .as_ref()
                    .unwrap()
                    .as_str(),
                LETTER
            );
            if simulated_ring {
                // The only ring photograph is a collection page. Exercise the real
                // recipient flow with an injected identity, never a synthetic receipt.
                observed.rules.equipment.recipient.name = Some(RING.into());
            }
            if let EngineStep::Act(action) = round
                .on_frame(now, observed.diagnosis.frame, &observed.rules)
                .engine
            {
                if action.action == ActionTag::SelectCard {
                    selected = true;
                    if expected_here {
                        let InputCommand::Tap(point) = action.input else {
                            panic!("recipient requires a tap");
                        };
                        assert!(
                            (300..455).contains(&point.0[1]),
                            "expected the middle recipient: {point:?}"
                        );
                    }
                } else if action.action == ActionTag::FreeRewardConfirm {
                    confirmed = true;
                }
                let report = if confirmed && !delivered {
                    DeliveryReport::NotSent
                } else {
                    DeliveryReport::Sent
                };
                round.control(now, EngineEvent::Delivery(action.attempt, report));
                if confirmed || !expected_here && action.action == ActionTag::RefineFreeEquipment {
                    break;
                }
            }
        }
        assert!(
            round.goals.worn_gear(GearSlot::Accessory).is_none(),
            "sent is not worn"
        );
        assert!(
            !expected_here || confirmed,
            "{battle} {target} {simulated_ring} {delivered}"
        );
        for sequence in 21..=27 {
            let observed = observer
                .observe(&result, sequence, &round.config, &round.goals)
                .unwrap();
            let _ = round.on_frame(sequence * 250, observed.diagnosis.frame, &observed.rules);
        }
        let earned = round
            .goals
            .worn_gear(GearSlot::Accessory)
            .map(|entry| entry.name.as_str());
        let accepted = expected_here && delivered;
        println!(
            "battle={battle}, target={target}, simulated_ring={simulated_ring}, sent={delivered}, worn={earned:?}"
        );
        assert_eq!(earned, accepted.then_some(target));
        assert_eq!(
            round
                .goals
                .item(GoalKind::Gear(GearSlot::Accessory))
                .unwrap()
                .remaining(),
            u32::from(!accepted)
        );
    }
}

#[test]
#[ignore = "requires the generated national event catalog"]
fn native_event_metadata_distinguishes_dice_options_and_map_scopes() {
    use sugar_assets::Asset;
    let assets = sugar_assets::Assets::load_runtime(required_path("SUGAR_AUDIT_ASSETS")).unwrap();
    let Asset::Events(catalog) = &assets.entries["event_catalog.json"] else {
        panic!("missing national event catalog");
    };
    for (stage, option, names) in [
        ("uk_300_s02_03c", "uk_300_s02_03c_s4", &["誓死拳甲"][..]),
        (
            "uk_302_s02_13b",
            "uk_302_s02_13b_s2",
            &["紫蝴蝶的鞭子", "蕾皮多拉的鞭子"][..],
        ),
        (
            "uk_401_s01_18a",
            "uk_401_s01_18a_s1",
            &["灿烂的孑然业火", "苍白孑然业火"][..],
        ),
        ("uk_904_s01_12b", "uk_904_s01_12b_s2", &["污染的头盔"][..]),
    ] {
        let event = catalog
            .events
            .iter()
            .find(|event| event["id"] == stage)
            .unwrap();
        let row = event["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == option)
            .unwrap();
        assert_eq!(
            row["conditionalEquipmentNames"],
            serde_json::json!(names),
            "{stage}"
        );
    }
    let profile = sugar_vision::m3_evidence::gear_route_profiles(&assets);
    assert!(profile.opening_declarations["幻象剧场"].contains(&RING.into()));
    for (map, gear) in &profile.opening_declarations {
        assert!(map == "幻象剧场" || !gear.contains(&RING.into()));
    }
    for stage in ["uk_905_s02_14b", "uk_905_s02_14b-1"] {
        let event = catalog
            .events
            .iter()
            .find(|event| event["id"] == stage)
            .unwrap();
        let open = format!("{stage}_s5");
        let row = event["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == open.as_str())
            .unwrap();
        assert_eq!(
            row["downstream"]["equipmentNames"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            catalog.next_stages[stage][&open],
            serde_json::json!([stage])
        );
    }
}

#[test]
fn only_the_worn_dice_result_completes_an_equipment_target() {
    use sugar_core::{EventQuotas, GoalConfig, GoalSection, GoalTarget};
    for (worn, expected) in [("灿烂的孑然业火", 0), ("苍白孑然业火", 1)] {
        let slot = GearSlot::Weapon;
        let mut ledger = GoalLedger::new(GoalConfig {
            actor: GoalActor::Middle,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            quotas: EventQuotas::default(),
            targets: vec![
                GoalTarget::gear_priorities(
                    slot,
                    true,
                    vec![sugar_core::GearChoice {
                        name: "灿烂的孑然业火".into(),
                        display_name: "灿烂的孑然业火".into(),
                        quality: None,
                    }],
                )
                .unwrap(),
            ],
        });
        let actual = GoalReceipt {
            id: "equipment".into(),
            confirmed: true,
            actor: Some(GoalActor::Middle),
            fact: GoalFact::WornEquipment {
                slot,
                name: worn.into(),
                quality: None,
                unknown: false,
            },
        };
        assert_eq!(ledger.item(GoalKind::Gear(slot)).unwrap().remaining(), 1);
        assert!(ledger.receive(actual.clone()).unwrap());
        assert!(!ledger.receive(actual).unwrap());
        assert_eq!(
            ledger.item(GoalKind::Gear(slot)).unwrap().remaining(),
            expected
        );
        assert_eq!(ledger.worn_gear(slot).unwrap().name.as_str(), worn);
    }
}
