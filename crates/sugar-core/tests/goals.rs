use sugar_core::*;

fn config(targets: Vec<GoalTarget>) -> GoalConfig {
    GoalConfig {
        actor: GoalActor::Middle,
        section: GoalSection::FirstBoss,
        opening_chapter: true,
        linked_s3: false,
        targets,
        quotas: EventQuotas { remove: 3, copy: 1 },
    }
}

fn receipt(id: &str, fact: GoalFact) -> GoalReceipt {
    GoalReceipt {
        id: id.into(),
        confirmed: true,
        actor: Some(GoalActor::Middle),
        fact,
    }
}

fn collect(kind: GoalKind, name: &str, count: u32, required: bool) -> GoalTarget {
    GoalTarget::collection(kind, name, vec![name.into()], count, required)
}

fn choice(name: &str, quality: Option<GearQuality>) -> GearChoice {
    GearChoice {
        name: name.into(),
        display_name: name.to_owned(),
        quality,
    }
}

fn gear(slot: GearSlot, name: &str) -> GoalFact {
    GoalFact::Gear {
        slot,
        name: name.into(),
        quality: None,
        unknown: false,
    }
}

fn engraving(slot: GearSlot, name: &str, in_place: bool) -> GoalFact {
    GoalFact::Engraving {
        slot,
        name: name.into(),
        in_place,
    }
}

fn destiny(name: &str, base: f64) -> DestinyEntry {
    let mut quantities = [0.0; 10];
    quantities[0] = base;
    DestinyEntry {
        name: name.into(),
        quantities,
    }
}

#[test]
fn counted_card_and_quota_receipts_are_confirmed_and_globally_deduplicated() {
    let mut ledger = GoalLedger::new(config(vec![collect(GoalKind::Card, "梦之边境", 2, true)]));
    let card = GoalFact::Card("梦之边境".into());
    let mut preview = receipt("card-1", card.clone());
    preview.confirmed = false;
    assert!(ledger.need_opening());
    let receipts = [
        preview,
        receipt("card-1", card.clone()),
        receipt("card-1", GoalFact::Remove(2)),
        receipt("remove-1", GoalFact::Remove(3)),
        receipt("remove-1", GoalFact::Remove(2)),
        receipt("remove-2", GoalFact::Remove(2)),
        receipt("remove-3", GoalFact::Remove(1)),
        receipt("copy-1", GoalFact::Copy(2)),
        receipt("copy-1", GoalFact::Copy(1)),
        receipt("copy-1", card.clone()),
    ];
    let mut accepted: String = receipts
        .into_iter()
        .map(|receipt| {
            if ledger.receive(receipt).unwrap() {
                '1'
            } else {
                '0'
            }
        })
        .collect();
    assert_eq!(ledger.quota_remaining(), EventQuotas::default());
    assert_eq!(ledger.item(GoalKind::Card).unwrap().remaining(), 1);
    assert_eq!(ledger.status(), GoalStatus::Running);
    accepted.push(if ledger.receive(receipt("card-2", card)).unwrap() {
        '1'
    } else {
        '0'
    });
    assert_eq!(accepted, "01001110101");
    assert_eq!(
        ledger.confirmed_card_operations(),
        EventQuotas { remove: 5, copy: 1 }
    );
    let name = "梦之边境".into();
    assert_eq!(ledger.target_receipt_count(GoalKind::Card, &name), 2);
    assert!(!ledger.need_opening());
    assert_eq!(ledger.status(), GoalStatus::Collected);
    assert!(!ledger.ready_to_stop());
    assert!(ledger.observe_checkpoint(2.0).unwrap());
    assert!(ledger.observe_checkpoint(1.0).unwrap());
    assert_eq!(ledger.checkpoint(), 2.0);
    assert!(ledger.ready_to_stop());
    assert_eq!(
        ledger.observe_checkpoint(-1.0),
        Err(GoalError::InvalidCheckpoint)
    );
    assert_eq!(
        ledger.receive(receipt("", GoalFact::Copy(1))),
        Err(GoalError::EmptyReceiptId)
    );
    let next = ledger.restarted();
    assert_eq!(next.round(), 2);
    assert_eq!(next.checkpoint(), 0.0);
    assert_eq!(next.quota_remaining(), EventQuotas { remove: 3, copy: 1 });
    assert_eq!(next.confirmed_card_operations(), EventQuotas::default());
    assert!(!next.has_receipt(&"card-1".into()));
    assert_eq!(next.target_receipt_count(GoalKind::Card, &name), 0);
    println!(
        "m3-goals quota {accepted}|{}|{}|{}|{}|{}",
        ledger.quota_remaining().remove,
        ledger.quota_remaining().copy,
        ledger.item(GoalKind::Card).unwrap().remaining(),
        u8::from(ledger.ready_to_stop()),
        next.round(),
    );
}

#[test]
fn worn_slot_is_current_but_receipts_are_historical() {
    let slot = GearSlot::Weapon;
    let kind = GoalKind::Gear(slot);
    for linked in [false, true] {
        let mut cfg = config(vec![
            GoalTarget::gear_priorities(
                slot,
                true,
                vec![choice("幻影匕首", None), choice("符文图样之锤", None)],
            )
            .unwrap(),
        ]);
        cfg.linked_s3 = linked;
        let mut ledger = GoalLedger::new(cfg);
        let wear = |id: &str, name: &str| {
            receipt(
                id,
                GoalFact::WornEquipment {
                    slot,
                    name: name.into(),
                    quality: Some(GearQuality::Rare),
                    unknown: false,
                },
            )
        };
        let first = wear("a", "幻影匕首");
        assert!(ledger.receive(first.clone()).unwrap());
        assert_eq!(ledger.status(), GoalStatus::Collected);
        assert!(ledger.gear_targets(slot).is_empty());
        assert!(ledger.receive(wear("b", "符文图样之锤")).unwrap());
        assert_eq!(
            ledger.progress_rows()[0].owned.as_deref(),
            Some("符文图样之锤")
        );
        assert!(ledger.gear_targets(slot).is_empty());
        assert!(!ledger.receive(first).unwrap());
        assert!(ledger.receive(wear("c", "临时装备")).unwrap());
        assert_eq!(ledger.status(), GoalStatus::Running);
        assert_eq!(ledger.progress_rows()[0].remaining, Some(1));
        assert!(ledger.gear_targets(slot).is_empty());
        assert_eq!(ledger.target_receipt_count(kind, &"幻影匕首".into()), 1);
        assert_eq!(ledger.target_receipt_count(kind, &"符文图样之锤".into()), 1);
        assert!(!ledger.receive(wear("d", "幻影匕首")).unwrap());
        assert_eq!(ledger.status(), GoalStatus::Running);
    }
}

#[test]
fn another_actor_cannot_replace_the_tracked_slot() {
    let slot = GearSlot::Weapon;
    let mut ledger = GoalLedger::new(config(vec![
        GoalTarget::gear_priorities(slot, true, vec![choice("幻影匕首", None)]).unwrap(),
    ]));
    ledger
        .receive(receipt("a", gear(slot, "幻影匕首")))
        .unwrap();
    let mut other = receipt(
        "b",
        GoalFact::WornEquipment {
            slot,
            name: "临时装备".into(),
            quality: None,
            unknown: false,
        },
    );
    other.actor = Some(GoalActor::Top);
    assert!(!ledger.receive(other).unwrap());
    assert_eq!(ledger.worn_gear(slot).unwrap().name.as_str(), "幻影匕首");
}

#[test]
fn replacing_a_mythic_restores_the_other_slots_in_original_order() {
    use GearSlot::{Accessory, Armor, Weapon};
    let mythic = Some(GearQuality::Mythic);
    for linked in [false, true] {
        let mut cfg = config(vec![
            GoalTarget::gear_priorities(
                Weapon,
                true,
                vec![choice("乱世之触", mythic), choice("幻影匕首", None)],
            )
            .unwrap(),
            GoalTarget::gear_priorities(
                Armor,
                true,
                vec![choice("怪异之壳", mythic), choice("忏悔之盾", None)],
            )
            .unwrap(),
            GoalTarget::gear_priorities(Accessory, true, vec![choice("灾难之像", mythic)]).unwrap(),
        ]);
        cfg.linked_s3 = linked;
        let mut ledger = GoalLedger::new(cfg);
        ledger
            .receive(receipt("shield", gear(Armor, "忏悔之盾")))
            .unwrap();
        ledger
            .receive(receipt("mythic", gear(Weapon, "乱世之触")))
            .unwrap();
        assert_eq!(ledger.status(), GoalStatus::Collected);
        assert!(ledger.item(GoalKind::Gear(Accessory)).is_none());
        let conflicting = GoalFact::WornEquipment {
            slot: Armor,
            name: "怪异之壳".into(),
            quality: mythic,
            unknown: false,
        };
        assert!(!ledger.receive(receipt("conflict", conflicting)).unwrap());
        assert_eq!(ledger.worn_gear(Armor).unwrap().name.as_str(), "忏悔之盾");
        let worn = GoalFact::WornEquipment {
            slot: Weapon,
            name: "幻影匕首".into(),
            quality: Some(GearQuality::Rare),
            unknown: false,
        };
        ledger.receive(receipt("replace", worn)).unwrap();
        assert!(ledger.cancelled_mythics(Armor).is_empty());
        assert_eq!(
            ledger.item(GoalKind::Gear(Armor)).unwrap().label(),
            "怪异之壳 / 忏悔之盾"
        );
        assert_eq!(ledger.item(GoalKind::Gear(Armor)).unwrap().remaining(), 0);
        assert_eq!(ledger.status(), GoalStatus::Running);
        assert_eq!(
            ledger.gear_targets(Accessory),
            vec![&GoalName::from("灾难之像")]
        );
    }
}

#[test]
fn priorities_wait_for_all_slots_and_cancel_other_mythics_only_on_receipt() {
    use GearSlot::{Armor, Weapon};
    let mythic = Some(GearQuality::Mythic);
    let weapon = GoalTarget::gear_priorities(
        Weapon,
        true,
        vec![
            choice("核心拆解机", mythic),
            choice("幻影匕首", None),
            choice("符文图样之锤", None),
        ],
    )
    .unwrap();
    let armor = GoalTarget::gear_priorities(
        Armor,
        true,
        vec![choice("怪异之壳", None), choice("忏悔之盾", None)],
    )
    .unwrap();
    let mut ledger = GoalLedger::new(config(vec![weapon, armor]));
    assert!(
        ledger
            .receive(receipt("w", gear(Weapon, "符文图样之锤")))
            .unwrap()
    );
    let before = ledger.gear_targets(Weapon).len();
    assert_eq!(before, 0);
    assert!(
        !ledger
            .receive(receipt("upgrade", gear(Weapon, "幻影匕首")))
            .unwrap()
    );
    assert!(
        ledger
            .receive(receipt("a", gear(Armor, "忏悔之盾")))
            .unwrap()
    );
    let rank = ledger.gear_priority(Weapon, &"幻影匕首".into());
    assert_eq!(rank, Some((1, 1)));
    assert!(
        ledger
            .receive(receipt("upgrade", gear(Weapon, "幻影匕首")))
            .unwrap()
    );
    assert!(
        !ledger
            .receive(receipt("downgrade", gear(Weapon, "符文图样之锤")))
            .unwrap()
    );
    assert!(
        ledger
            .receive(receipt("mythic", gear(Weapon, "核心拆解机")))
            .unwrap()
    );
    assert_eq!(
        ledger.cancelled_mythics(Armor),
        &[GoalName::from("怪异之壳")]
    );
    assert_eq!(
        ledger.item(GoalKind::Gear(Armor)).unwrap().label(),
        "忏悔之盾"
    );
    let active = ledger.progress_rows();
    let row = active
        .iter()
        .find(|row| row.kind == GoalKind::Gear(Armor))
        .unwrap();
    assert_eq!(row.label, "忏悔之盾");
    assert_eq!(row.remaining, Some(0));
    assert_eq!(
        ledger.worn_gear(Weapon).unwrap().name.as_str(),
        "核心拆解机"
    );
    assert!(
        ledger
            .restarted()
            .item(GoalKind::Gear(Armor))
            .unwrap()
            .accepted()
            .contains(&"怪异之壳".into())
    );
    assert_eq!(
        GoalTarget::gear_priorities(
            Weapon,
            true,
            vec![choice("same", None), choice("same", None)]
        ),
        Err(GoalError::InvalidGearPriorities)
    );
    let (tier, index) = rank.unwrap();
    println!(
        "m3-goals gear {before}|{tier}|{index}|{}|{}",
        ledger.item(GoalKind::Gear(Armor)).unwrap().label(),
        ledger.cancelled_mythics(Armor)[0].as_str(),
    );
}

#[test]
fn incompatible_mythic_only_goal_is_retired_in_plan_and_comes_back_next_round() {
    use GearSlot::{Armor, Weapon};
    let mythic = Some(GearQuality::Mythic);
    let mut ledger = GoalLedger::new(config(vec![
        GoalTarget::gear_priorities(Weapon, true, vec![choice("核心拆解机", mythic)]).unwrap(),
        GoalTarget::gear_priorities(Armor, true, vec![choice("怪异之壳", mythic)]).unwrap(),
    ]));
    assert!(
        ledger
            .receive(receipt("weapon", gear(Weapon, "核心拆解机")))
            .unwrap()
    );
    assert_eq!(ledger.status(), GoalStatus::Collected);
    assert_eq!(ledger.progress_rows().len(), 1);
    assert_eq!(ledger.restarted().progress_rows().len(), 2);
}

#[test]
fn legacy_marks_only_consume_one_receipt_per_slot_and_preserve_in_place_gear() {
    use GearSlot::{Armor, Weapon};
    let target = GoalTarget::legacy_marks(MarkKind::Equipment, "生成增伤", None, 2, true);
    let gear_target =
        GoalTarget::gear_priorities(Weapon, true, vec![choice("幻影匕首", None)]).unwrap();
    let mut ledger = GoalLedger::new(config(vec![target, gear_target]));
    assert!(
        ledger
            .receive(receipt("wear", gear(Weapon, "幻影匕首")))
            .unwrap()
    );
    assert!(
        ledger
            .receive(receipt("mark-1", engraving(Weapon, "生成增伤", true)))
            .unwrap()
    );
    assert!(
        !ledger
            .receive(receipt("mark-2", engraving(Weapon, "生成增伤", true)))
            .unwrap()
    );
    assert_eq!(ledger.item(GoalKind::Gear(Weapon)).unwrap().remaining(), 0);
    assert!(
        ledger
            .receive(receipt("mark-2", engraving(Armor, "生成增伤", false)))
            .unwrap()
    );
    assert_eq!(ledger.item(GoalKind::Engraving).unwrap().remaining(), 0);
    assert_eq!(ledger.slot_engraving(Armor).unwrap().as_str(), "生成增伤");
}

#[test]
fn identical_gear_marks_count_current_slots_and_reopen_on_verified_overwrite() {
    use GearSlot::{Armor, Weapon};
    let name = "生成增伤";
    let mut cfg = config(vec![
        GoalTarget::strict_marks(
            MarkKind::Equipment,
            "装备刻印",
            vec![name.into(), name.into()],
            vec![],
        )
        .unwrap(),
    ]);
    cfg.linked_s3 = true;
    let mut ledger = GoalLedger::new(cfg);
    for (id, slot, mark, remaining) in [
        ("one", Weapon, name, 1),
        ("echo", Weapon, name, 1),
        ("two", Armor, name, 0),
        ("replace", Weapon, "其他刻印", 1),
        ("replace", Weapon, name, 1),
        ("restore", Weapon, name, 0),
    ] {
        ledger
            .receive(receipt(id, engraving(slot, mark, true)))
            .unwrap();
        assert_eq!(
            ledger
                .item(GoalKind::Engraving)
                .unwrap()
                .required_remaining(),
            remaining
        );
        assert_eq!(ledger.progress_rows()[0].remaining, Some(remaining));
        assert_eq!(ledger.required_pending(), remaining > 0);
    }
}

#[test]
fn linked_marks_reconcile_slot_overwrites_and_mask_body_changes() {
    use GearSlot::{Armor, Weapon};
    let mut cfg = config(vec![
        collect(GoalKind::Gear(Weapon), "幻影匕首", 1, true),
        GoalTarget::strict_marks(
            MarkKind::Equipment,
            "装备刻印",
            vec!["生成增伤".into()],
            vec!["迅捷增伤".into()],
        )
        .unwrap(),
        collect(GoalKind::Mask, "丢牌增伤", 1, true),
        GoalTarget::strict_marks(
            MarkKind::Mask,
            "面具刻印",
            vec!["自身增伤".into(), "自身增伤".into()],
            vec![],
        )
        .unwrap(),
    ]);
    cfg.linked_s3 = true;
    let mut ledger = GoalLedger::new(cfg);
    let mark = |slot, name: &str| GoalFact::MaskEngraving {
        slot,
        name: name.into(),
    };
    let mut wrong_actor = receipt("wear", gear(Weapon, "幻影匕首"));
    wrong_actor.actor = Some(GoalActor::Top);
    assert!(!ledger.receive(wrong_actor).unwrap());
    assert!(
        ledger
            .receive(receipt("wear", gear(Weapon, "幻影匕首")))
            .unwrap()
    );
    assert!(
        ledger
            .receive(receipt("mark-1", engraving(Weapon, "生成增伤", true)))
            .unwrap()
    );
    assert!(
        ledger
            .receive(receipt("mark-2", engraving(Armor, "迅捷增伤", true)))
            .unwrap()
    );
    assert!(
        ledger
            .receive(receipt("mark-3", engraving(Armor, "无关刻印", true)))
            .unwrap()
    );
    let gear_marks = ledger.item(GoalKind::Engraving).unwrap();
    assert_eq!(
        (gear_marks.remaining(), gear_marks.required_remaining()),
        (1, 0)
    );
    assert!(
        ledger
            .receive(receipt("body", GoalFact::Mask("丢牌增伤".into())))
            .unwrap()
    );
    assert!(
        !ledger
            .receive(receipt("missing-slot", mark(None, "自身增伤")))
            .unwrap()
    );
    assert!(
        ledger
            .receive(receipt("slot-1", mark(Some(MaskSlot::First), "自身增伤")))
            .unwrap()
    );
    assert!(
        ledger
            .receive(receipt(
                "slot-1-again",
                mark(Some(MaskSlot::First), "自身增伤")
            ))
            .unwrap()
    );
    assert!(!ledger.required_complete());
    assert!(
        ledger
            .receive(receipt("slot-2", mark(Some(MaskSlot::Second), "自身增伤")))
            .unwrap()
    );
    let collected = ledger.required_complete();
    assert!(collected);
    assert!(
        ledger
            .receive(receipt(
                "replace-gear",
                engraving(Weapon, "生成增伤", false)
            ))
            .unwrap()
    );
    assert_eq!(ledger.item(GoalKind::Gear(Weapon)).unwrap().remaining(), 1);
    assert!(ledger.worn_gear(Weapon).is_none());
    assert!(
        ledger
            .receive(receipt("replace-mask", GoalFact::Mask("丢安息牌".into())))
            .unwrap()
    );
    assert!(ledger.mask_engraving(MaskSlot::First).is_none());
    assert_eq!(ledger.item(GoalKind::MaskEngraving).unwrap().remaining(), 2);
    println!(
        "m3-goals linked {}|{}|{}|{}|{}|{}",
        u8::from(collected),
        ledger.item(GoalKind::Gear(Weapon)).unwrap().remaining(),
        ledger.item(GoalKind::Engraving).unwrap().remaining(),
        ledger
            .item(GoalKind::Engraving)
            .unwrap()
            .required_remaining(),
        ledger.item(GoalKind::Mask).unwrap().remaining(),
        ledger.item(GoalKind::MaskEngraving).unwrap().remaining(),
    );
}

#[test]
fn memory_identity_and_taboo_actor_use_independent_evidence() {
    let memory = GoalTarget::memory(
        "叠加卡牌",
        true,
        MemoryIdentity::AnyOf(vec!["丧失".into(), "强制".into()]),
    );
    let taboo = GoalTarget::collection(
        GoalKind::Taboo,
        "禁忌：铭刻恶意",
        vec!["card_ta_00001".into()],
        1,
        false,
    );
    let mut ledger = GoalLedger::new(config(vec![memory, taboo]));
    assert!(ledger.memory_upgrade_pending());
    let memory = |card_name: &str| GoalFact::Memory {
        name: "叠加卡牌".into(),
        card_name: Some(card_name.into()),
    };
    let invalid = ledger
        .receive(receipt("memory", memory("无效记忆")))
        .unwrap();
    let mut wrong = receipt("other-actor", memory("强制"));
    wrong.actor = Some(GoalActor::Bottom);
    assert!(!ledger.receive(wrong).unwrap());
    let valid = ledger.receive(receipt("memory", memory("强制"))).unwrap();
    assert!(!invalid);
    assert!(valid);
    let upgrade_pending = ledger.memory_upgrade_pending();
    assert!(upgrade_pending);
    ledger.set_memory_upgrade_pending(false);
    assert!(!ledger.memory_upgrade_pending());
    let mut taboo = receipt("taboo", GoalFact::Taboo("card_ta_00001".into()));
    taboo.actor = None;
    let wrong_actor = ledger.receive(taboo.clone()).unwrap();
    assert!(!wrong_actor);
    taboo.actor = Some(GoalActor::Middle);
    let correct_actor = ledger.receive(taboo).unwrap();
    assert!(correct_actor);
    assert_eq!(ledger.status(), GoalStatus::Collected);
    println!(
        "m3-goals memory {}|{}|{}|{}|{}",
        u8::from(invalid),
        u8::from(valid),
        u8::from(upgrade_pending),
        u8::from(wrong_actor),
        u8::from(correct_actor),
    );
}

#[test]
fn e05_unresolved_mask_does_not_override_a_known_missing_card_or_a_wrong_recipient() {
    let mut cfg = config(vec![
        collect(GoalKind::Card, "拦截", 1, true),
        collect(GoalKind::Mask, "面具", 1, true),
    ]);
    cfg.linked_s3 = true;
    let mut ledger = GoalLedger::new(cfg);
    ledger.set_mask_progress_unknown(true);
    assert_eq!(ledger.status(), GoalStatus::Running);
    let mut card = receipt("card", GoalFact::Card("拦截".into()));
    card.actor = Some(GoalActor::Bottom);
    assert!(!ledger.receive(card.clone()).unwrap());
    card.actor = Some(GoalActor::Middle);
    assert!(ledger.receive(card).unwrap());
    assert_eq!(ledger.status(), GoalStatus::Unverified);
    assert!(
        ledger
            .receive(receipt("mask", GoalFact::Mask("面具".into())))
            .unwrap()
    );
    assert_eq!(ledger.status(), GoalStatus::Collected);
    ledger.set_mask_progress_unknown(true);
    assert!(!ledger.required_complete());
    assert_eq!(ledger.status(), GoalStatus::Unverified);
}

#[test]
fn opening_destiny_weights_include_every_pending_named_card() {
    let target = GoalTarget::cards(&[
        ("沉思".into(), 1, false),
        ("急救包".into(), 1, true),
        ("装备包".into(), 1, true),
        ("梦之边境".into(), 1, true),
    ])
    .unwrap();
    let mut ledger = GoalLedger::new(config(vec![target]));
    let scoring = DestinyScoring {
        prices: [[0.0; 10], [9.0; 10]],
        entries: Vec::new(),
    };
    let weights = |ledger: &GoalLedger| {
        let values = scoring.weights(ledger);
        [values[1], values[3], values[5]]
    };
    assert_eq!(weights(&ledger), [9.0, 9.0, 9.0]);
    for (index, card, expected) in [
        ("1", "梦之边境", [9.0, 9.0, 0.0]),
        ("2", "急救包", [0.0, 9.0, 0.0]),
        ("3", "装备包", [0.0, 0.0, 0.0]),
    ] {
        assert!(
            ledger
                .receive(receipt(index, GoalFact::Card(card.into())))
                .unwrap()
        );
        assert_eq!(weights(&ledger), expected);
    }
}

#[test]
fn opening_destiny_prefers_known_saved_order_only_inside_the_opening_window() {
    let ledger = GoalLedger::new(config(vec![]));
    let scoring = DestinyScoring {
        prices: [
            [0.0; 10],
            [0.0, 7.0, 11.0, 40.0, 80.0, 80.0, 3.0, 20.0, 240.0, 30.0],
        ],
        entries: vec![
            destiny("忍耐", 5.0),
            destiny("贪婪", -100.0),
            destiny("启示", 0.0),
        ],
    };
    let options = [
        Some("忍耐".into()),
        Some("贪婪".into()),
        Some("启示".into()),
    ];
    let priority = ["贪婪".into(), "启示".into()];
    let mut opening = OpeningDestiny::started();
    let choose = |visible: &[Option<DestinyName>], priorities: &[DestinyName], debug| {
        scoring.choose(&ledger, visible, priorities, debug)
    };
    let opening_choice = choose(&options, opening.priorities(&priority, false), true);
    assert_eq!(
        opening_choice,
        DestinySelection::Choose {
            index: 1,
            unknown: false
        }
    );
    let later_choice = choose(&options, opening.priorities(&priority, true), true);
    assert_eq!(
        later_choice,
        DestinySelection::Choose {
            index: 0,
            unknown: false
        }
    );
    opening.observe_entry(
        PageId::Battle,
        FrameQuality::Incomplete,
        Some(PageId::Formation),
    );
    opening.observe_entry(
        PageId::Notice,
        FrameQuality::Known,
        Some(PageId::OpeningDestiny),
    );
    let through_notice = opening.is_active();
    assert!(through_notice);
    opening.observe_entry(
        PageId::Route,
        FrameQuality::Known,
        Some(PageId::OpeningDestiny),
    );
    let after_route = opening.is_active();
    assert!(!after_route);
    assert_eq!(
        choose(&options, opening.priorities(&priority, false), true),
        DestinySelection::Choose {
            index: 0,
            unknown: false
        }
    );
    let unknown = choose(&[options[0].clone(), Some("■".into())], &priority, true);
    assert_eq!(unknown, DestinySelection::StopUnknown);
    assert_eq!(choose(&[None], &priority, true), DestinySelection::Single);
    assert_eq!(
        choose(&[options[0].clone(), None], &priority, true),
        DestinySelection::Wait
    );
    let coordinate = |selection| match selection {
        DestinySelection::Choose { index, .. } => [325, 639, 953][index],
        _ => panic!("destiny was not selected"),
    };
    println!(
        "m3-goals destiny {}|{}|{}|{}|{}",
        coordinate(opening_choice),
        coordinate(later_choice),
        u8::from(through_notice),
        u8::from(after_route),
        u8::from(unknown == DestinySelection::StopUnknown),
    );
}

#[test]
fn destiny_weights_use_configured_exclusions_and_live_goal_requirements() {
    use GearSlot::{Accessory, Armor, Weapon};
    let cfg = config(vec![
        collect(GoalKind::Card, "环绕之光", 1, true),
        collect(GoalKind::Gear(Weapon), "混沌之识", 1, true),
        collect(GoalKind::Gear(Accessory), "鲜艳赤石", 1, true),
        GoalTarget::collection(
            GoalKind::Gear(Armor),
            "金冠 / 工具箱",
            vec!["精…金冠".into(), "拷…具箱".into()],
            1,
            true,
        ),
    ]);
    let mut ledger = GoalLedger::new(cfg);
    let scoring = DestinyScoring {
        prices: [
            [0.0; 10],
            [0.0, 7.0, 11.0, 40.0, 80.0, 80.0, 3.0, 20.0, 240.0, 30.0],
        ],
        entries: vec![destiny("忍耐", 5.0), destiny("嫉妒", 5.0)],
    };
    let initial = scoring.weights(&ledger);
    assert_eq!(
        initial,
        [1.0, 0.0, 0.0, 40.0, 0.0, 80.0, 0.0, 0.0, 240.0, 0.0]
    );
    assert!(
        ledger
            .receive(receipt("card", GoalFact::Card("环绕之光".into())))
            .unwrap()
    );
    ledger.mark_unavailable(GoalKind::Gear(Weapon));
    let settled = scoring.weights(&ledger);
    assert_eq!(settled, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    assert_eq!(
        scoring.choose(
            &ledger,
            &[Some("忍耐".into()), Some("嫉妒".into())],
            &[],
            false
        ),
        DestinySelection::Choose {
            index: 1,
            unknown: false
        }
    );
    let weights = initial
        .into_iter()
        .chain(settled)
        .map(|weight| weight.to_string())
        .collect::<Vec<_>>()
        .join("|");
    println!("m3-goals destiny_weights {weights}");
}

#[test]
fn empty_and_optional_goals_keep_their_distinct_completion_and_full_flow_rules() {
    let mut empty = GoalLedger::new(config(vec![]));
    assert!(empty.observe_checkpoint(2.0).unwrap());
    assert_eq!(empty.status(), GoalStatus::Running);
    assert!(!empty.ready_to_stop());
    assert!(empty.required_complete());
    let mut cfg = config(vec![collect(GoalKind::Desire, "感官过载", 1, false)]);
    cfg.section = GoalSection::FullFlow;
    let mut full = GoalLedger::new(cfg);
    assert_eq!(full.status(), GoalStatus::Collected);
    assert!(!full.observe_checkpoint(4.0).unwrap());
    assert!(!full.ready_to_stop());
    assert!(
        full.receive(receipt("desire", GoalFact::Desire("感官过载".into())))
            .unwrap()
    );
    assert_eq!(full.item(GoalKind::Desire).unwrap().remaining(), 0);
}
#[test]
fn memory_goal_displays_card_title_without_changing_its_effect_identity() {
    let goal = GoalTarget::memory("单独费用", true, MemoryIdentity::AnyOf(vec!["王国".into()]));
    let ledger = GoalLedger::new(config(vec![goal]));
    let memory = ledger.item(GoalKind::Memory).unwrap();
    assert_eq!(memory.display_label(GoalKind::Memory), "记忆：王国");
    assert_eq!(memory.label(), "单独费用");
    assert!(ledger.wants(GoalKind::Memory, Some(&"单独费用".into())));
}
