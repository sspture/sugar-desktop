use sugar_core::{
    ActionTag, DeliveryReport, EngineConfig, EngineEvent, EngineStep, EventQuotas, FrameSnapshot,
    GearChoice, GearQuality, GearSlot, GoalActor, GoalConfig, GoalKind, GoalLedger, GoalSection,
    GoalStatus, GoalTarget, MarkKind, PageId,
    reward_equipment::{EngravingRead, FreeEquipmentRefresh, GearEvidence, GearIdentity},
    round::{Round, RoundConfig, RoundObservation},
    route_handlers::needs_from_ledger,
    route_map::route_weights,
};

const SLOT: GearSlot = GearSlot::Armor;
const BEST: &str = "拷问工具箱";
const NEXT: &str = "强缚锁链";
const MARK: &str = "生成增伤";
const THIRD: &str = "精灵王的金冠";
fn game(marks: bool) -> Round {
    ranked(&[BEST, NEXT], marks, vec![])
}
fn ranked(names: &[&str], marks: bool, extra: Vec<GoalTarget>) -> Round {
    configured(
        names,
        true,
        marks.then(|| GoalTarget::legacy_marks(MarkKind::Equipment, MARK, None, 1, true)),
        extra,
    )
}
fn configured(
    names: &[&str],
    required: bool,
    marks: Option<GoalTarget>,
    extra: Vec<GoalTarget>,
) -> Round {
    let linked = marks.is_some();
    let mut cfg = RoundConfig::default();
    cfg.routes.shop.enabled = true;
    cfg.recipient.enabled = true;
    cfg.equipment.enabled = true;
    cfg.equipment.supplemental = true;
    cfg.equipment.engraving_enabled = linked;
    cfg.equipment.s3_linked = linked;
    let mut targets = vec![
        GoalTarget::gear_priorities(
            SLOT,
            required,
            names
                .iter()
                .map(|&name| GearChoice {
                    name: name.into(),
                    display_name: name.into(),
                    quality: Some(GearQuality::Legendary),
                })
                .collect(),
        )
        .unwrap(),
    ];
    targets.extend(extra);
    targets.extend(marks);
    Round::new(
        EngineConfig::default(),
        cfg,
        GoalLedger::new(GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: linked,
            quotas: EventQuotas::default(),
            targets,
        }),
        0,
    )
}
fn view(name: &str, mark: EngravingRead) -> RoundObservation {
    let mut obs = RoundObservation::default();
    obs.equipment.recipient = GearEvidence {
        identity: GearIdentity::Known,
        slot: Some(SLOT),
        name: Some(name.into()),
        quality: Some(GearQuality::Legendary),
        mark,
    };
    obs.equipment.refine_ready = true;
    obs.equipment.empty_actors = Some([false; 3]);
    obs.recipient.free_leave_ready = true;
    obs
}
fn step(
    round: &mut Round,
    at: u64,
    page: PageId,
    obs: &RoundObservation,
    report: DeliveryReport,
) -> Option<ActionTag> {
    let result = round.on_frame(at, FrameSnapshot::known(at + 1, page), obs);
    match result.engine {
        EngineStep::Act(intent) => {
            round.control(at + 1, EngineEvent::Delivery(intent.attempt, report));
            Some(intent.action)
        }
        EngineStep::Wait(_) | EngineStep::Collected(_) => None,
        step => panic!("{at} {step:?}"),
    }
}
fn accept(
    round: &mut Round,
    start: u64,
    obs: RoundObservation,
    report: DeliveryReport,
    destination: PageId,
) {
    let name = obs.equipment.recipient.name.clone();
    send_assignment(round, start, obs, report);
    let mut next = RoundObservation::default();
    if destination == PageId::ItemReceipt {
        next.recipient.readback.purchase_gear = Some((SLOT, name.unwrap()));
    } else if destination == PageId::Notice {
        next.recipient.readback.purchase_gear = Some((SLOT, NEXT.into()));
    }
    for t in [1250, 1500] {
        step(round, start + t, destination, &next, DeliveryReport::Sent);
    }
}

fn send_assignment(
    round: &mut Round,
    start: u64,
    mut obs: RoundObservation,
    report: DeliveryReport,
) -> sugar_core::TransactionId {
    let page = PageId::EquipmentRecipient;
    let previous = round.goals.worn_gear(SLOT).cloned();
    step(round, start, page, &obs, DeliveryReport::Sent);
    assert_eq!(
        step(round, start + 250, page, &obs, DeliveryReport::Sent),
        Some(ActionTag::SelectCard),
        "{start} {:?}",
        obs.equipment.recipient
    );
    obs.recipient.selected[0] = Some(true);
    obs.recipient.free_ready = Some(true);
    let EngineStep::Act(action) = round
        .on_frame(start + 1000, FrameSnapshot::known(start + 1001, page), &obs)
        .engine
    else {
        panic!("missing assignment")
    };
    assert_eq!(action.action, ActionTag::FreeRewardConfirm);
    round.control(start + 1001, EngineEvent::Delivery(action.attempt, report));
    assert_eq!(round.goals.worn_gear(SLOT), previous.as_ref());
    action.transaction.unwrap()
}

#[test]
fn r04_free_gear_needs_one_clear_recipient_even_if_other_rows_are_unread() {
    let mut round = game(false);
    let mut obs = view(BEST, EngravingRead::Blank);
    let mut tick = |at, obs: &RoundObservation| {
        step(
            &mut round,
            at,
            PageId::EquipmentRecipient,
            obs,
            DeliveryReport::Sent,
        )
    };
    tick(0, &obs);
    assert_eq!(tick(250, &obs), Some(ActionTag::SelectCard));
    obs.recipient.free_ready = Some(true);
    obs.recipient.selected = [Some(true), Some(true), None];
    assert_eq!(tick(1000, &obs), None);
    obs.recipient.selected[1] = None;
    assert_eq!(tick(1250, &obs), Some(ActionTag::FreeRewardConfirm));
}

#[test]
fn free_gear_survives_the_event_loading_transition_only_until_a_real_result() {
    // S3 frames 7574–7627: confirmation, fade, loading, then settlement.
    for case in ["settled", "cancelled", "uncertain", "expired", "notice"] {
        let mut round = game(false);
        let report = if case == "uncertain" {
            DeliveryReport::DeliveryUnknown
        } else {
            DeliveryReport::Sent
        };
        let tx = send_assignment(&mut round, 0, view(BEST, EngravingRead::Blank), report);
        if case == "cancelled" {
            round.control(1150, EngineEvent::VerifiedCancel(tx));
        }
        let obs = RoundObservation::default();
        for t in (1820..5480).step_by(105) {
            let s = round.on_frame(t, FrameSnapshot::unknown(t + 1, None), &obs);
            assert!(!matches!(s.engine, EngineStep::Act(_)));
        }
        for t in [5490, 5595, 5700] {
            step(&mut round, t, PageId::Loading, &obs, DeliveryReport::Sent);
            assert!(round.goals.worn_gear(SLOT).is_none());
        }
        if case == "notice" {
            for t in [5900, 6150] {
                step(&mut round, t, PageId::Notice, &obs, DeliveryReport::Sent);
            }
        }
        let at = if case == "expired" { 11500 } else { 6954 };
        for t in [at, at + 105, at + 210] {
            step(
                &mut round,
                t,
                PageId::Settlement,
                &obs,
                DeliveryReport::Sent,
            );
        }
        assert_eq!(
            round.goals.worn_gear(SLOT).is_some(),
            case == "settled",
            "{case}"
        );
        assert_eq!(
            round
                .goals
                .target_receipt_count(GoalKind::Gear(SLOT), &BEST.into()),
            u32::from(case == "settled"),
            "{case}"
        );
    }
}

#[test]
fn delayed_free_gear_receipt_does_not_need_input_ownership() {
    for page in [PageId::Notice, PageId::ItemReceipt] {
        let mut round = game(false);
        send_assignment(
            &mut round,
            0,
            view(BEST, EngravingRead::Blank),
            DeliveryReport::Sent,
        );
        let mut obs = RoundObservation::default();
        for t in [1250, 1500] {
            step(&mut round, t, page, &obs, DeliveryReport::Sent);
        }
        assert!(round.engine.pending_attempt().is_none());
        assert!(round.goals.worn_gear(SLOT).is_none());
        assert!(!round.goals.progress_known(GoalKind::Gear(SLOT)));
        obs.recipient.readback.purchase_gear = Some((SLOT, BEST.into()));
        for t in [1600, 1700] {
            step(&mut round, t, page, &obs, DeliveryReport::Sent);
            assert_eq!(round.goals.status(), GoalStatus::Collected, "{page:?}");
        }
        assert_eq!(
            round
                .goals
                .target_receipt_count(GoalKind::Gear(SLOT), &BEST.into()),
            1
        );
    }
}

#[test]
fn free_gear_verified_banner_can_credit_the_body_after_settlement_without_crediting_the_mark() {
    use sugar_core::reward_flow::EquipmentReceiptText;

    for heading_on_first_frame in [false, true] {
        let mut round = game(true);
        send_assignment(
            &mut round,
            0,
            view(BEST, EngravingRead::Known(MARK.into())),
            DeliveryReport::Sent,
        );
        let mut notice = RoundObservation::default();
        for t in [1250, 1500, 1750, 2000] {
            if heading_on_first_frame || t >= 1750 {
                notice.recipient.readback.equipment_receipt_text =
                    Some(EquipmentReceiptText::UnreadAward);
            }
            step(&mut round, t, PageId::Notice, &notice, DeliveryReport::Sent);
            assert!(round.goals.worn_gear(SLOT).is_none());
        }
        for t in [2250, 2500, 2750] {
            step(
                &mut round,
                t,
                PageId::Settlement,
                &RoundObservation::default(),
                DeliveryReport::Sent,
            );
        }
        assert_eq!(round.goals.worn_gear(SLOT).unwrap().name.as_str(), BEST);
        assert_eq!(
            round
                .goals
                .target_receipt_count(GoalKind::Gear(SLOT), &BEST.into()),
            1
        );
        assert_eq!(
            round
                .goals
                .target_receipt_count(GoalKind::Engraving, &MARK.into()),
            0
        );
        assert_eq!(round.goals.slot_engraving(SLOT), None);
    }
}

#[test]
fn free_gear_banner_does_not_bridge_conflicts_or_a_different_flow() {
    use sugar_core::reward_flow::EquipmentReceiptText;
    use sugar_core::{ReceiptEvidence, TransactionId};

    for case in [
        "unmatched title",
        "different item",
        "different slot",
        "cancel",
        "actor changed",
        "gear changed",
        "different notice",
        "foreign receipt",
        "expired",
        "unknown delivery",
    ] {
        let mut round = game(false);
        let original = view(BEST, EngravingRead::Blank);
        let tx = send_assignment(
            &mut round,
            0,
            original.clone(),
            if case == "unknown delivery" {
                DeliveryReport::DeliveryUnknown
            } else {
                DeliveryReport::Sent
            },
        );
        let blank = RoundObservation::default();
        let mut at = 1250;
        if matches!(case, "actor changed" | "gear changed") {
            let mut changed = original;
            if case == "actor changed" {
                changed.recipient.selected = [Some(false), Some(true), Some(false)];
            } else {
                changed.equipment.recipient.name = Some(NEXT.into());
                changed.recipient.selected[0] = Some(true);
            }
            step(
                &mut round,
                at,
                PageId::EquipmentRecipient,
                &changed,
                DeliveryReport::Sent,
            );
            at += 250;
        }
        let mut notice = RoundObservation::default();
        notice.recipient.readback.equipment_receipt_text = Some(EquipmentReceiptText::UnreadAward);
        for offset in [0, 250] {
            step(
                &mut round,
                at + offset,
                PageId::Notice,
                &notice,
                DeliveryReport::Sent,
            );
        }
        at += 500;
        match case {
            "unmatched title" => {
                notice.recipient.readback.equipment_receipt_text =
                    Some(EquipmentReceiptText::Unmatched);
                step(
                    &mut round,
                    at,
                    PageId::Notice,
                    &notice,
                    DeliveryReport::Sent,
                );
            }
            "different item" | "different slot" => {
                notice.recipient.readback.purchase_gear = if case == "different item" {
                    Some((SLOT, NEXT.into()))
                } else {
                    Some((GearSlot::Weapon, BEST.into()))
                };
                step(
                    &mut round,
                    at,
                    PageId::Notice,
                    &notice,
                    DeliveryReport::Sent,
                );
            }
            "cancel" => {
                round.control(at, EngineEvent::VerifiedCancel(tx));
            }
            "different notice" => {
                for offset in [0, 250] {
                    step(
                        &mut round,
                        at + offset,
                        PageId::ItemReceipt,
                        &blank,
                        DeliveryReport::Sent,
                    );
                }
                at += 250;
            }
            "foreign receipt" => {
                let frame =
                    FrameSnapshot::known(at + 1, PageId::Notice).with_receipt(ReceiptEvidence {
                        action: ActionTag::FreeRewardConfirm,
                        transaction: TransactionId(999),
                    });
                round.on_frame(at, frame, &blank);
            }
            "expired" => at = 11_500,
            _ => {}
        }
        for offset in [250, 500, 750] {
            step(
                &mut round,
                at + offset,
                PageId::Settlement,
                &blank,
                DeliveryReport::Sent,
            );
        }
        assert!(round.goals.worn_gear(SLOT).is_none(), "{case}");
        assert_eq!(
            round
                .goals
                .target_receipt_count(GoalKind::Gear(SLOT), &BEST.into()),
            0,
            "{case}"
        );
    }
}

#[test]
fn delayed_free_gear_evidence_is_scoped_to_the_sent_assignment() {
    for case in [
        "wrong name",
        "wrong slot",
        "cancel",
        "not sent",
        "unknown",
        "expired",
        "other transaction",
        "bare page",
    ] {
        let mut round = game(false);
        let report = match case {
            "not sent" => DeliveryReport::NotSent,
            "unknown" => DeliveryReport::DeliveryUnknown,
            _ => DeliveryReport::Sent,
        };
        let tx = send_assignment(&mut round, 0, view(BEST, EngravingRead::Blank), report);
        if case == "cancel" {
            round.control(1150, EngineEvent::VerifiedCancel(tx));
        }
        let mut obs = RoundObservation::default();
        for t in [1250, 1500] {
            step(&mut round, t, PageId::Notice, &obs, DeliveryReport::Sent);
        }
        let at = if case == "expired" { 12500 } else { 1700 };
        obs.recipient.readback.purchase_gear = Some(match case {
            "wrong name" => (SLOT, NEXT.into()),
            "wrong slot" => (GearSlot::Weapon, BEST.into()),
            _ => (SLOT, BEST.into()),
        });
        for t in [at, at + 250] {
            let mut frame = FrameSnapshot::known(
                t,
                if case == "bare page" {
                    PageId::Story
                } else {
                    PageId::Notice
                },
            );
            if case == "other transaction" {
                frame.receipt = Some(sugar_core::ReceiptEvidence {
                    transaction: sugar_core::TransactionId(999),
                    action: ActionTag::FreeRewardConfirm,
                });
            }
            round.on_frame(t, frame, &obs);
        }
        assert!(round.goals.worn_gear(SLOT).is_none(), "{case}");
    }
}
#[test]
fn battle_and_event_rewards_follow_the_same_assignment_path() {
    for (origin, destination) in [
        (PageId::Battle, PageId::Route),
        (PageId::Event, PageId::Story),
        (PageId::EquipmentOffer, PageId::Event),
    ] {
        let mut round = game(false);
        let mut obs = view(BEST, EngravingRead::Blank);
        obs.equipment.prior_page = Some(origin);
        obs.recipient.prior_page = Some(origin);
        accept(&mut round, 0, obs, DeliveryReport::Sent, destination);
        assert_eq!(
            round.goals.progress_rows()[0].owned.as_deref(),
            Some(BEST),
            "{origin:?}"
        );
    }
}

#[test]
fn s3_event_gear_is_worn_then_engraved_only_on_the_verified_phantom_theater_map() {
    use sugar_core::{
        PageVisit, RuleContext,
        codex_entry::{CodexDetails, CodexMap},
        reward_equipment::{EngravableSlot, EngravingOption},
        route_map::RouteNode,
        seasons::{Season, SeasonState},
    };
    let artifact = "无法理解的古物";
    let seeks_event = |round: &Round| {
        let mut rules = round.config.routes.clone();
        rules.event.s3_event_gear_first = round.config.prioritize_s3_event_gear();
        let mut route = Default::default();
        let mut season = round.config.season.clone();
        season.season = Season::S3;
        season.farming = true;
        SeasonState::default().configure_route(
            &RuleContext {
                frame: FrameSnapshot::known(1, PageId::Route),
                now_ms: 0,
                visit: PageVisit(1),
                has_suspended: false,
            },
            &season,
            &Default::default(),
            &round.goals,
            &mut rules,
            &mut route,
        );
        let weights = route.map_signals.override_weights.unwrap().0;
        weights[RouteNode::Event as usize - 1] > weights[RouteNode::Shop as usize - 1]
    };
    for (map, element, name, allowed) in [
        (Some(1), 3, artifact, true),
        (Some(2), 3, artifact, false),
        (None, 3, artifact, false),
        (Some(1), 5, artifact, false),
        (Some(1), 3, BEST, false),
        (Some(1), 3, "怪异之壳", false),
    ] {
        let mut round = configured(
            &[name],
            true,
            Some(GoalTarget::legacy_marks(
                MarkKind::Equipment,
                MARK,
                None,
                3,
                true,
            )),
            vec![],
        );
        round.config.neutral_event_map = Some("幻象剧场".into());
        round.config.codex.maps = ["幻象剧场", "裁决之沼"]
            .into_iter()
            .map(|name| CodexMap {
                name: name.into(),
                fixed_element: None,
            })
            .collect();
        round.config.entered_codex = Some(CodexDetails {
            map,
            element: Some(element),
        });
        let mut seen = view(name, EngravingRead::Blank);
        seen.equipment.prior_page = Some(PageId::Battle);
        if !allowed {
            assert_eq!(
                act(&mut round, 0, PageId::EquipmentRecipient, &seen).action,
                ActionTag::RefineFreeEquipment,
                "{map:?} {element} {name}"
            );
            assert!(round.goals.worn_gear(SLOT).is_none());
            continue;
        }
        accept(&mut round, 0, seen, DeliveryReport::Sent, PageId::Story);
        assert_eq!(round.goals.worn_gear(SLOT).unwrap().name.as_str(), artifact);
        assert_eq!(
            round
                .goals
                .item(GoalKind::Engraving)
                .unwrap()
                .required_remaining(),
            3
        );
        assert_ne!(round.goals.status(), GoalStatus::Collected);
        assert!(seeks_event(&round));

        let mut scene = RoundObservation::default();
        scene.equipment.engraving.options = Some(vec![EngravingOption {
            name: MARK.into(),
            x: 370,
            y: 302,
        }]);
        scene.equipment.engraving.slots = [
            EngravableSlot::Available(100, 200),
            EngravableSlot::Available(400, 200),
            EngravableSlot::Unavailable,
        ];
        assert_eq!(
            act(&mut round, 3000, PageId::GearEngraving, &scene).input,
            point(370, 302)
        );
        assert_eq!(
            act(&mut round, 4800, PageId::GearEngraving, &scene).input,
            point(410, 210)
        );
        scene.equipment.engraving.ready = Some(true);
        assert_eq!(
            act(&mut round, 6600, PageId::GearEngraving, &scene).action,
            ActionTag::GearEngravingConfirm
        );
        assert!(round.goals.slot_engraving(SLOT).is_none());
        for at in [8200, 8450, 8700] {
            step(
                &mut round,
                at,
                PageId::Route,
                &Default::default(),
                DeliveryReport::Sent,
            );
        }
        assert_eq!(round.goals.worn_gear(SLOT).unwrap().name.as_str(), artifact);
        assert_eq!(round.goals.slot_engraving(SLOT).unwrap().as_str(), MARK);
        assert_eq!(
            round
                .goals
                .item(GoalKind::Engraving)
                .unwrap()
                .required_remaining(),
            2
        );
        assert_ne!(round.goals.status(), GoalStatus::Collected);
        assert!(!seeks_event(&round));
    }
}

#[test]
fn unrelated_named_notice_does_not_prove_assignment() {
    let mut round = game(false);
    accept(
        &mut round,
        0,
        view(BEST, EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::Notice,
    );
    assert!(round.goals.worn_gear(SLOT).is_none());
}

fn shop_weight(round: &Round) -> f64 {
    let demand = needs_from_ledger(&round.goals, &Default::default(), None);
    route_weights(&demand, &Default::default(), false).0[4]
}
#[test]
fn temporary_then_upgrades_then_lower_priority_offer() {
    let mut round = game(false);
    let mut temp = view("临时防具", EngravingRead::Blank);
    temp.equipment.empty_actors = Some([true, false, false]);
    let initial = shop_weight(&round);
    accept(&mut round, 0, temp, DeliveryReport::Sent, PageId::Story);
    assert_eq!(
        round.goals.worn_gear(SLOT).unwrap().name.as_str(),
        "临时防具"
    );
    assert_eq!(round.goals.status(), GoalStatus::Running);
    accept(
        &mut round,
        3000,
        view(NEXT, EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::Story,
    );
    assert_eq!(round.goals.gear_targets(SLOT), vec![&BEST.into()]);
    assert_eq!(round.goals.status(), GoalStatus::Collected);
    accept(
        &mut round,
        6000,
        view(BEST, EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::Story,
    );
    assert_eq!(round.goals.progress_rows()[0].owned.as_deref(), Some(BEST));
    assert!(round.goals.gear_targets(SLOT).is_empty());
    assert!(shop_weight(&round) < initial);
    let lower = view(NEXT, EngravingRead::Blank);
    for t in [9000, 9250, 9750] {
        assert!(!matches!(
            step(
                &mut round,
                t,
                PageId::EquipmentRecipient,
                &lower,
                DeliveryReport::Sent
            ),
            Some(ActionTag::SelectCard | ActionTag::FreeRewardConfirm)
        ));
    }
    assert_eq!(round.goals.worn_gear(SLOT).unwrap().name.as_str(), BEST);
}

#[test]
fn e05_free_mark_only_assignment_is_unverified_until_the_equipment_receipt() {
    let mut round = configured(
        &[BEST, NEXT],
        false,
        GoalTarget::strict_marks(MarkKind::Equipment, MARK, vec![MARK.into()], vec![]),
        vec![],
    );
    send_assignment(
        &mut round,
        0,
        view(BEST, EngravingRead::Known(MARK.into())),
        DeliveryReport::Sent,
    );
    let mut notice = RoundObservation::default();
    for now in [1250, 1500] {
        step(
            &mut round,
            now,
            PageId::Notice,
            &notice,
            DeliveryReport::Sent,
        );
    }
    assert_eq!(round.goals.status(), GoalStatus::Unverified);
    notice.recipient.readback.purchase_gear = Some((SLOT, BEST.into()));
    for now in [1600, 1700] {
        step(
            &mut round,
            now,
            PageId::Notice,
            &notice,
            DeliveryReport::Sent,
        );
    }
    assert_eq!(round.goals.status(), GoalStatus::Collected);
    assert_eq!(
        round
            .goals
            .target_receipt_count(GoalKind::Engraving, &MARK.into()),
        1
    );
}

#[test]
fn engraving_carrier_leaves_only_the_unclaimed_alternative_for_inheritance() {
    let mut round = configured(
        &[BEST, NEXT],
        false,
        GoalTarget::strict_marks(MarkKind::Equipment, MARK, vec![MARK.into()], vec![]),
        vec![],
    );
    accept(
        &mut round,
        0,
        view(BEST, EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::Story,
    );
    let demand = needs_from_ledger(&round.goals, &Default::default(), None);
    assert!(demand.engraving.wanted && !demand.gear[1].shop.wanted);
    assert!(round.goals.gear_targets(SLOT).is_empty());
    accept(
        &mut round,
        3000,
        view("临时防具", EngravingRead::Known(MARK.into())),
        DeliveryReport::Sent,
        PageId::Story,
    );
    assert_eq!(
        round.goals.worn_gear(SLOT).unwrap().name.as_str(),
        "临时防具"
    );
    assert_eq!(round.goals.slot_engraving(SLOT), Some(&MARK.into()));
    assert_eq!(round.goals.gear_targets(SLOT), vec![&NEXT.into()]);
    assert_eq!(round.goals.status(), GoalStatus::Collected); // Only the mark is required.
    let demand = needs_from_ledger(&round.goals, &Default::default(), None);
    assert!(!demand.engraving.wanted && demand.gear[1].shop.wanted);
    let weight = shop_weight(&round);
    accept(
        &mut round,
        6000,
        view(NEXT, EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::Story,
    );
    assert_eq!(round.goals.worn_gear(SLOT).unwrap().name.as_str(), NEXT);
    assert_eq!(round.goals.slot_engraving(SLOT), Some(&MARK.into()));
    assert!(shop_weight(&round) < weight);
    assert_eq!(round.goals.status(), GoalStatus::Collected);
    assert_eq!(
        round
            .goals
            .target_receipt_count(GoalKind::Gear(SLOT), &BEST.into()),
        1
    );
}

#[test]
fn free_gear_needs_delivery_before_a_generic_page_can_confirm_it() {
    for report in [DeliveryReport::NotSent, DeliveryReport::DeliveryUnknown] {
        let mut round = game(false);
        accept(
            &mut round,
            0,
            view(BEST, EngravingRead::Blank),
            report,
            PageId::Story,
        );
        assert_eq!(
            round.goals.status(),
            if report == DeliveryReport::NotSent {
                GoalStatus::Running
            } else {
                GoalStatus::Unverified
            },
            "{report:?}"
        );
        assert!(round.goals.worn_gear(SLOT).is_none());
    }
}

#[test]
fn named_equipment_receipt_also_confirms_free_gear_once() {
    let mut round = game(false);
    accept(
        &mut round,
        0,
        view(BEST, EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::ItemReceipt,
    );
    assert_eq!(round.goals.status(), GoalStatus::Collected);
    assert_eq!(
        round
            .goals
            .target_receipt_count(GoalKind::Gear(SLOT), &BEST.into()),
        1
    );
}

#[test]
fn another_slot_cannot_pay_an_armor_target() {
    let mut round = game(false);
    let mut wrong = view(BEST, EngravingRead::Blank);
    wrong.equipment.recipient.slot = Some(GearSlot::Weapon);
    for t in [0, 250, 750] {
        assert_ne!(
            step(
                &mut round,
                t,
                PageId::EquipmentRecipient,
                &wrong,
                DeliveryReport::Sent
            ),
            Some(ActionTag::SelectCard)
        );
    }
}

fn shelf(names: &[&str]) -> RoundObservation {
    use sugar_core::route_shop::{RefreshPrice, ShelfCategory, ShelfMargin};
    let mut obs = RoundObservation::default();
    for (i, item) in obs.route.shop.items.iter_mut().enumerate() {
        item.margin = Some(ShelfMargin::Available);
        item.category = Some(if let Some(&name) = names.get(i) {
            obs.shop_item_names[i] = Some(name.into());
            ShelfCategory::Gear
        } else {
            ShelfCategory::Other
        });
    }
    obs.route.shop.refresh_price = Some(RefreshPrice::Free);
    obs.route.shop.refresh_available = Some(true);
    obs
}
fn act(
    round: &mut Round,
    start: u64,
    page: PageId,
    obs: &RoundObservation,
) -> sugar_core::ActionIntent {
    for t in (start..start + 6000).step_by(500) {
        match round
            .on_frame(t, FrameSnapshot::known(t + 1, page), obs)
            .engine
        {
            EngineStep::Act(intent) => {
                round.control(
                    t + 1,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
                return intent;
            }
            EngineStep::Wait(_) | EngineStep::Collected(_) => (),
            other => panic!("{other:?}"),
        }
    }
    panic!("no action on {page:?}")
}
fn point(x: u16, y: u16) -> sugar_core::InputCommand {
    sugar_core::InputCommand::Tap(sugar_core::LogicalPoint::new(x, y))
}

fn detail(round: &mut Round, start: u64, obs: &RoundObservation) -> ActionTag {
    for t in (start..start + 4000).step_by(300) {
        let mut page = FrameSnapshot::known(t + 1, PageId::EquipmentRecipient);
        page.subtype = Some(1);
        if let EngineStep::Act(intent) = round.on_frame(t, page, obs).engine {
            round.control(
                t + 1,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
            );
            return intent.action;
        }
    }
    panic!("missing shop detail decision");
}

#[test]
fn higher_tier_preview_can_be_rejected_without_losing_the_lower_fallback() {
    let mut round = game(false);
    let stock = shelf(&[NEXT, BEST]);
    let first = act(&mut round, 0, PageId::Shop, &stock);
    assert_eq!(first.input, point(330, 599));
    let wrong = view("别的防具", EngravingRead::Blank);
    assert_eq!(detail(&mut round, 6000, &wrong), ActionTag::SkipReward);
    let fallback = act(&mut round, 10500, PageId::Shop, &stock);
    assert_eq!(fallback.input, point(80, 579));
    let mut offered = view(NEXT, EngravingRead::Blank);
    assert_eq!(detail(&mut round, 16500, &offered), ActionTag::SelectCard);
    offered.recipient.selected = [Some(true), Some(false), Some(false)];
    offered.recipient.paid_ready = Some(true);
    assert_eq!(
        detail(&mut round, 17100, &offered),
        ActionTag::PaidRewardConfirm
    );
    let next = act(&mut round, 18600, PageId::Shop, &stock);
    assert_ne!(next.action, ActionTag::ShopOpen);
    assert!(round.goals.worn_gear(SLOT).is_none());
}

#[test]
fn paid_and_free_reject_same_or_lower_when_neither_can_add_a_mark() {
    for name in [BEST, NEXT] {
        for paid in [true, false] {
            let mut round = game(false);
            accept(
                &mut round,
                0,
                view(BEST, EngravingRead::Blank),
                DeliveryReport::Sent,
                PageId::Story,
            );
            let obs = view(name, EngravingRead::Blank);
            if paid {
                assert_eq!(detail(&mut round, 3000, &obs), ActionTag::SkipReward);
            } else {
                assert_eq!(
                    act(&mut round, 3000, PageId::EquipmentRecipient, &obs).action,
                    ActionTag::RefineFreeEquipment
                );
            }
        }
    }
}

#[test]
fn shelf_does_not_open_the_same_protected_slot_for_another_slots_mark() {
    let mut round = ranked(
        &[BEST, NEXT],
        false,
        vec![GoalTarget::legacy_marks(
            MarkKind::Equipment,
            MARK,
            None,
            2,
            true,
        )],
    );
    round.config.equipment.engraving_enabled = true;
    accept(
        &mut round,
        0,
        view(BEST, EngravingRead::Known(MARK.into())),
        DeliveryReport::Sent,
        PageId::Story,
    );
    assert_eq!(round.goals.slot_engraving(SLOT), Some(&MARK.into()));
    assert_eq!(
        round.goals.item(GoalKind::Engraving).unwrap().remaining(),
        1
    );
    assert_eq!(
        act(&mut round, 3000, PageId::Shop, &shelf(&[BEST, "黑曜石剑"])).input,
        point(330, 599)
    );
}

#[test]
fn octopus_slot_alternative_is_not_itself_an_octopus_drop() {
    let mut round = ranked(&["怪异之壳", NEXT], true, vec![]);
    let mut offer = RoundObservation::default();
    let mut other = view("黑曜石剑", EngravingRead::Known(MARK.into()))
        .equipment
        .recipient;
    other.slot = Some(GearSlot::Weapon);
    offer.equipment.offer = [view(NEXT, EngravingRead::Blank).equipment.recipient, other];
    assert_eq!(
        act(&mut round, 0, PageId::EquipmentOffer, &offer).input,
        point(401, 406)
    );
    let mut round = ranked(&["怪异之壳", NEXT], true, vec![]);
    offer.equipment.offer[0] = view("怪异之壳", EngravingRead::Blank).equipment.recipient;
    assert_eq!(
        act(&mut round, 0, PageId::EquipmentOffer, &offer).input,
        point(401, 166)
    );
}

#[test]
fn same_slot_offer_and_shop_choose_the_highest_available_tier() {
    use sugar_core::route_shop::ShelfMargin;
    for (first, second, high) in [
        (THIRD, BEST, 1),
        (NEXT, THIRD, 0),
        (THIRD, NEXT, 1),
        (BEST, NEXT, 0),
    ] {
        let fresh = || ranked(&[BEST, NEXT, THIRD], false, vec![]);
        let mut offer = RoundObservation::default();
        offer.equipment.offer =
            [first, second].map(|n| view(n, EngravingRead::Blank).equipment.recipient);
        let free = act(&mut fresh(), 0, PageId::EquipmentOffer, &offer);
        assert_eq!(free.input, point(401, [166, 406][high]));
        let mut shop = shelf(&[first, second]);
        let buy = act(&mut fresh(), 0, PageId::Shop, &shop);
        assert_eq!(
            buy.input,
            [point(80, 579), point(330, 599)][high],
            "{first} / {second}"
        );
        shop.route.shop.items[high].margin = Some(ShelfMargin::Unaffordable);
        let fallback = act(&mut fresh(), 0, PageId::Shop, &shop);
        assert_eq!(fallback.input, [point(80, 579), point(330, 599)][1 - high]);
    }
}

#[test]
fn upgrades_resume_after_missing_slot_and_stop_at_first_tier() {
    use sugar_core::{GoalFact, GoalReceipt};
    let extra = GoalTarget::gear_priorities(
        GearSlot::Weapon,
        true,
        vec![GearChoice {
            name: "黑曜石剑".into(),
            display_name: "黑曜石剑".into(),
            quality: None,
        }],
    )
    .unwrap();
    let mut round = ranked(&[BEST, NEXT, THIRD], false, vec![extra]);
    accept(
        &mut round,
        0,
        view(THIRD, EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::Story,
    );
    assert!(round.goals.gear_targets(SLOT).is_empty());
    assert!(
        round
            .goals
            .receive(GoalReceipt {
                id: "weapon".into(),
                actor: Some(GoalActor::Top),
                confirmed: true,
                fact: GoalFact::Gear {
                    slot: GearSlot::Weapon,
                    name: "黑曜石剑".into(),
                    quality: None,
                    unknown: false
                }
            })
            .unwrap()
    );
    for (t, name, remaining) in [(3000, NEXT, 1), (6000, BEST, 0)] {
        accept(
            &mut round,
            t,
            view(name, EngravingRead::Blank),
            DeliveryReport::Sent,
            PageId::Story,
        );
        assert_eq!(round.goals.worn_gear(SLOT).unwrap().name.as_str(), name);
        assert_eq!(round.goals.gear_targets(SLOT).len(), remaining);
    }
    assert_eq!(
        act(&mut round, 9000, PageId::Shop, &shelf(&[NEXT, BEST, THIRD])).action,
        ActionTag::LeaveShop
    );
}

#[test]
fn shelf_checks_a_downgrade_only_for_a_required_mark() {
    for (name, required, open) in [
        (NEXT, true, true),
        (BEST, true, false),
        (NEXT, false, false),
    ] {
        let mut round = configured(
            &[BEST, NEXT],
            true,
            Some(GoalTarget::legacy_marks(
                MarkKind::Equipment,
                MARK,
                None,
                1,
                required,
            )),
            vec![],
        );
        accept(
            &mut round,
            0,
            view(BEST, EngravingRead::Blank),
            DeliveryReport::Sent,
            PageId::Story,
        );
        let action = act(&mut round, 3000, PageId::Shop, &shelf(&[name]));
        assert_eq!(
            action.action,
            if open {
                ActionTag::ShopOpen
            } else {
                ActionTag::ShopRefresh
            },
            "{name}"
        );
    }
}

#[test]
fn mandatory_body_survives_and_only_a_missing_required_mark_justifies_a_downgrade() {
    for (name, mark, select) in [
        (NEXT, MARK, true),
        (BEST, MARK, false),
        ("临时防具", MARK, false),
        (NEXT, "偏好", false),
        (NEXT, "其他", false),
    ] {
        for paid in [false, true] {
            let mut round = configured(
                &[BEST, NEXT],
                true,
                GoalTarget::strict_marks(
                    MarkKind::Equipment,
                    MARK,
                    vec![MARK.into()],
                    vec!["偏好".into()],
                ),
                vec![],
            );
            accept(
                &mut round,
                0,
                view(BEST, EngravingRead::Blank),
                DeliveryReport::Sent,
                PageId::Story,
            );
            let obs = view(name, EngravingRead::Known(mark.into()));
            let choice = if paid {
                detail(&mut round, 3000, &obs)
            } else {
                act(&mut round, 3000, PageId::EquipmentRecipient, &obs).action
            };
            assert_eq!(
                choice == ActionTag::SelectCard,
                select,
                "{name} {mark} {paid} {choice:?}"
            );
        }
    }
}

#[test]
fn equal_marks_favour_listed_equipment_in_tier_order_in_offers_and_shop() {
    for lower in ["临时防具", THIRD] {
        let setup = || {
            let mut round = configured(
                &[BEST, NEXT, THIRD],
                false,
                GoalTarget::strict_marks(MarkKind::Equipment, MARK, vec![MARK.into()], vec![]),
                vec![],
            );
            accept(
                &mut round,
                0,
                view(BEST, EngravingRead::Blank),
                DeliveryReport::Sent,
                PageId::Story,
            );
            round
        };
        let mut offer = RoundObservation::default();
        offer.equipment.offer = [lower, NEXT].map(|name| {
            view(name, EngravingRead::Known(MARK.into()))
                .equipment
                .recipient
        });
        assert_eq!(
            act(&mut setup(), 3000, PageId::EquipmentOffer, &offer).input,
            point(401, 406)
        );
        let mut stock = shelf(&[lower, NEXT]);
        for item in &mut stock.route.shop.items[..2] {
            item.engraving = Some(sugar_core::route_shop::Match::Yes);
        }
        let mut shop = setup();
        assert_eq!(
            act(&mut shop, 3000, PageId::Shop, &stock).input,
            point(330, 599)
        );
        assert_eq!(
            detail(
                &mut shop,
                6500,
                &view(NEXT, EngravingRead::Known("其他".into()))
            ),
            ActionTag::SkipReward
        );
        assert_eq!(
            act(&mut shop, 11000, PageId::Shop, &stock).input,
            point(80, 579)
        );
    }
}

#[test]
fn inspecting_an_upgrade_for_a_mark_does_not_consume_its_body_pass() {
    use sugar_core::{power_handlers::MarkFamily, route_shop::Match};
    let mut r = configured(
        &[BEST, NEXT],
        true,
        GoalTarget::strict_marks(
            MarkKind::Equipment,
            MARK,
            vec![MARK.into(), "推迟增伤".into()],
            vec![],
        ),
        vec![],
    );
    let mark = EngravingRead::Known(MARK.into());
    accept(
        &mut r,
        0,
        view(NEXT, mark.clone()),
        DeliveryReport::Sent,
        PageId::Story,
    );
    let mut stock = shelf(&["普通护甲", "空", BEST]);
    stock.route.shop.items[1].category = Some(sugar_core::route_shop::ShelfCategory::Other);
    for i in [0, 2] {
        stock.route.shop.items[i].engraving = Some(Match::Yes);
        stock.route.shop.items[i].engraving_family = Some(MarkFamily::Light);
    }
    let mut upgrade = view(BEST, mark.clone());
    for (start, index) in [(3000, 2), (8500, 0), (14000, 2)] {
        let opened = act(&mut r, start, PageId::Shop, &stock);
        assert_eq!(
            opened.input,
            if index == 2 {
                point(580, 611)
            } else {
                point(80, 579)
            },
            "{start}: {opened:?}"
        );
        let obs = if index == 2 {
            upgrade.clone()
        } else {
            view("普通护甲", mark.clone())
        };
        assert_eq!(
            detail(&mut r, start + 2500, &obs),
            if start == 14000 {
                ActionTag::SelectCard
            } else {
                ActionTag::SkipReward
            }
        );
    }
    upgrade.recipient.selected[0] = Some(true);
    upgrade.recipient.paid_ready = Some(true);
    assert_eq!(
        detail(&mut r, 18000, &upgrade),
        ActionTag::PaidRewardConfirm
    );
    let mut receipt = RoundObservation::default();
    receipt.recipient.readback.purchase_gear = Some((SLOT, BEST.into()));
    for t in [18500, 18800] {
        step(&mut r, t, PageId::Notice, &receipt, DeliveryReport::Sent);
    }
    assert_eq!(r.goals.worn_gear(SLOT).unwrap().name.as_str(), BEST);
    assert_eq!(r.goals.slot_engraving(SLOT), Some(&MARK.into()));
    assert_eq!(
        r.goals
            .item(GoalKind::Engraving)
            .unwrap()
            .required_remaining(),
        1
    );
    assert_ne!(
        act(&mut r, 20300, PageId::Shop, &stock).action,
        ActionTag::ShopOpen
    );
}

#[test]
fn listed_lower_tier_completes_both_goals_then_upgrades_without_double_counting() {
    for upgrade in [EngravingRead::Blank, EngravingRead::Known(MARK.into())] {
        let mut r = ranked(&[THIRD, BEST], true, vec![]);
        accept(
            &mut r,
            3000,
            view(BEST, EngravingRead::Known(MARK.into())),
            DeliveryReport::Sent,
            PageId::Story,
        );
        assert_eq!(r.goals.status(), GoalStatus::Collected);
        assert_eq!(r.goals.worn_gear(SLOT).unwrap().name.as_str(), BEST);
        assert_eq!(r.goals.gear_targets(SLOT), vec![&THIRD.into()]);
        accept(
            &mut r,
            6000,
            view(THIRD, upgrade),
            DeliveryReport::Sent,
            PageId::Story,
        );
        assert_eq!(r.goals.worn_gear(SLOT).unwrap().name.as_str(), THIRD);
        assert_eq!(r.goals.slot_engraving(SLOT), Some(&MARK.into()));
        assert_eq!(
            r.goals
                .target_receipt_count(GoalKind::Engraving, &MARK.into()),
            1
        );
        assert_eq!(r.goals.status(), GoalStatus::Collected);
        assert!(r.goals.gear_targets(SLOT).is_empty());
    }
}

#[test]
fn equal_required_gain_uses_tier_before_preference_and_a_second_required_goal_wins() {
    for (first, second, expected) in [
        (
            view(NEXT, EngravingRead::Known("偏好".into())),
            view(BEST, EngravingRead::Blank),
            406,
        ),
        (
            view("临时防具", EngravingRead::Known(MARK.into())),
            view(BEST, EngravingRead::Blank),
            406,
        ),
        (
            view(BEST, EngravingRead::Blank),
            view(NEXT, EngravingRead::Known(MARK.into())),
            406,
        ),
    ] {
        let mut r = configured(
            &[BEST, NEXT],
            true,
            GoalTarget::strict_marks(
                MarkKind::Equipment,
                MARK,
                vec![MARK.into()],
                vec!["偏好".into()],
            ),
            vec![],
        );
        let mut offer = RoundObservation::default();
        offer.equipment.offer = [first.equipment.recipient, second.equipment.recipient];
        assert_eq!(
            act(&mut r, 0, PageId::EquipmentOffer, &offer).input,
            point(401, expected)
        );
    }
}

#[test]
fn protected_mark_wrong_slot_and_nontransferable_carriers_are_not_downgrades() {
    for (held, mark, quality, slot) in [
        (
            BEST,
            EngravingRead::Known("其他".into()),
            GearQuality::Legendary,
            SLOT,
        ),
        (
            BEST,
            EngravingRead::Known(MARK.into()),
            GearQuality::Mythic,
            SLOT,
        ),
        (
            BEST,
            EngravingRead::Known(MARK.into()),
            GearQuality::Rare,
            GearSlot::Weapon,
        ),
        (
            "怪异之壳",
            EngravingRead::Known(MARK.into()),
            GearQuality::Common,
            SLOT,
        ),
    ] {
        let mut r = ranked(&[held, NEXT], true, vec![]);
        accept(
            &mut r,
            0,
            view(held, EngravingRead::Blank),
            DeliveryReport::Sent,
            PageId::Story,
        );
        let mut obs = view(NEXT, mark);
        obs.equipment.recipient.quality = Some(quality);
        obs.equipment.recipient.slot = Some(slot);
        assert_eq!(
            detail(&mut r, 3000, &obs),
            ActionTag::SkipReward,
            "{held} {slot:?} {quality:?}"
        );
    }
}

#[test]
fn required_carrier_uses_transferable_qualities_on_both_sides() {
    use GearQuality::{Common, Legendary, Mythic, Other, Rare};
    for (old, new, can_change) in [
        (Common, Legendary, true),
        (Legendary, Common, true),
        (Rare, Rare, true),
        (Mythic, Common, false),
        (Legendary, Mythic, false),
        (Other, Rare, false),
        (Rare, Other, false),
    ] {
        let mut r = game(true);
        let mut held = view(BEST, EngravingRead::Blank);
        held.equipment.recipient.quality = Some(old);
        accept(&mut r, 0, held, DeliveryReport::Sent, PageId::Story);
        let mut carrier = view(NEXT, EngravingRead::Known(MARK.into()));
        carrier.equipment.recipient.quality = Some(new);
        assert_eq!(
            detail(&mut r, 3000, &carrier) == ActionTag::SelectCard,
            can_change,
            "{old:?} -> {new:?}"
        );
    }
}

#[test]
fn different_or_unread_effect_cannot_overwrite_an_equipped_target() {
    for mark in [
        EngravingRead::Known("另一个目标".into()),
        EngravingRead::Unread,
    ] {
        for paid in [true, false] {
            let mut r = configured(
                &[BEST, NEXT],
                true,
                GoalTarget::strict_marks(
                    MarkKind::Equipment,
                    MARK,
                    vec![MARK.into(), "另一个目标".into()],
                    vec![],
                ),
                vec![],
            );
            accept(
                &mut r,
                0,
                view(NEXT, EngravingRead::Known(MARK.into())),
                DeliveryReport::Sent,
                PageId::Story,
            );
            let offer = view(BEST, mark.clone());
            if paid {
                assert_eq!(detail(&mut r, 3000, &offer), ActionTag::SkipReward);
            } else {
                assert_eq!(
                    act(&mut r, 3000, PageId::EquipmentRecipient, &offer).action,
                    ActionTag::RefineFreeEquipment
                );
            }
            assert_eq!(r.goals.slot_engraving(SLOT), Some(&MARK.into()));
            assert_eq!(r.goals.worn_gear(SLOT).unwrap().name.as_str(), NEXT);
        }
    }
}

#[test]
fn a_delayed_equipment_prompt_needs_the_actual_result_before_switching_the_body() {
    for (delay, confirmed, cancelled) in [
        (650, true, false),
        (1900, true, false),
        (1900, false, true),
        (650, false, false),
    ] {
        let mut r = game(true);
        accept(
            &mut r,
            0,
            view(NEXT, EngravingRead::Known(MARK.into())),
            DeliveryReport::Sent,
            PageId::Story,
        );
        let tx = send_assignment(
            &mut r,
            3000,
            view(BEST, EngravingRead::Blank),
            DeliveryReport::Sent,
        );
        let t = 4000 + delay;
        let dialog = |seq| FrameSnapshot {
            subtype: Some(0),
            ..FrameSnapshot::known(seq, PageId::NetworkDialog)
        };
        let empty = RoundObservation::default();
        r.on_frame(t, dialog(t + 1), &empty);
        let EngineStep::Act(intent) = r.on_frame(t + 200, dialog(t + 201), &empty).engine else {
            panic!("missing prompt action")
        };
        assert_eq!(intent.action, ActionTag::DismissModal);
        assert_eq!(intent.input, point(843, 483));
        r.control(
            t + 201,
            EngineEvent::Delivery(
                intent.attempt,
                if confirmed || cancelled {
                    DeliveryReport::Sent
                } else {
                    DeliveryReport::NotSent
                },
            ),
        );
        if cancelled {
            r.control(t + 202, EngineEvent::VerifiedCancel(tx));
        }
        assert_eq!(r.goals.worn_gear(SLOT).unwrap().name.as_str(), NEXT);
        let mut notice = RoundObservation::default();
        if confirmed || cancelled {
            notice.recipient.readback.purchase_gear = Some((SLOT, BEST.into()));
        }
        for dt in [500, 750, 1000] {
            step(
                &mut r,
                t + dt,
                PageId::Notice,
                &notice,
                DeliveryReport::Sent,
            );
        }
        assert_eq!(
            r.goals.worn_gear(SLOT).unwrap().name.as_str(),
            if confirmed { BEST } else { NEXT }
        );
        assert_eq!(r.goals.slot_engraving(SLOT), Some(&MARK.into()));
        assert_eq!(
            r.goals
                .target_receipt_count(GoalKind::Engraving, &MARK.into()),
            1
        );
    }
}

fn e061_plan(count: usize) -> Round {
    let extra = [
        (GearSlot::Weapon, "乱世之触"),
        (GearSlot::Accessory, "破碎核心"),
    ]
    .map(|(slot, name)| {
        GoalTarget::gear_priorities(
            slot,
            true,
            vec![GearChoice {
                name: name.into(),
                display_name: name.into(),
                quality: Some(if slot == GearSlot::Weapon {
                    GearQuality::Mythic
                } else {
                    GearQuality::Legendary
                }),
            }],
        )
        .unwrap()
    });
    let mut r = configured(
        &[BEST, NEXT],
        true,
        GoalTarget::strict_marks(
            MarkKind::Equipment,
            "装备刻印",
            vec![MARK.into(); count],
            if count < 3 {
                vec!["推迟增伤".into()]
            } else {
                vec![]
            },
        ),
        extra.to_vec(),
    );
    r.config.season.season = sugar_core::seasons::Season::S3;
    r
}
fn e061_view(slot: GearSlot, name: &str, mark: EngravingRead) -> RoundObservation {
    let mut v = view(name, mark);
    v.equipment.recipient.slot = Some(slot);
    v
}
#[test]
fn e061_same_detail_all_sources_reserve_only_required_space() {
    for source in [
        PageId::Battle,
        PageId::Event,
        PageId::Shop,
        PageId::EquipmentOffer,
    ] {
        for (count, mark, take) in [
            (3, EngravingRead::Blank, false),
            (3, EngravingRead::Known("推迟增伤".into()), false),
            (3, EngravingRead::Known(MARK.into()), true),
            (2, EngravingRead::Blank, true),
            (1, EngravingRead::Blank, true),
        ] {
            let mut r = e061_plan(count);
            let mut v = e061_view(SLOT, BEST, mark.clone());
            v.equipment.prior_page = Some(source);
            let action = if source == PageId::Shop {
                detail(&mut r, 0, &v)
            } else {
                act(&mut r, 0, PageId::EquipmentRecipient, &v).action
            };
            println!("{source:?} strict={count} {mark:?} {action:?}");
            assert_eq!(action == ActionTag::SelectCard, take);
            assert_eq!(
                r.goals
                    .target_receipt_count(GoalKind::Gear(SLOT), &BEST.into()),
                0
            );
        }
    }
}
#[test]
fn e061_three_slots_prepare_then_graduate_and_release_route_demand() {
    use sugar_core::season_s3::{S3, S3Stage};
    let mut r = e061_plan(3);
    let stage = |r: &Round| S3::default().stage(&r.config.season, &Default::default(), &r.goals);
    assert_eq!(stage(&r), S3Stage::PrepareOctopus);
    assert!(
        needs_from_ledger(&r.goals, &Default::default(), None)
            .gear
            .iter()
            .all(|g| g.needs_slot)
    );
    for (index, (slot, carrier, final_name)) in [
        (GearSlot::Weapon, "阿萨辛之牙", "乱世之触"),
        (SLOT, NEXT, BEST),
        (GearSlot::Accessory, "次元方块", "破碎核心"),
    ]
    .into_iter()
    .enumerate()
    {
        let start = index as u64 * 6000;
        let mut v = e061_view(slot, carrier, EngravingRead::Known(MARK.into()));
        v.equipment.recipient.quality = Some(GearQuality::Rare);
        accept(&mut r, start, v, DeliveryReport::Sent, PageId::Story);
        assert_eq!(r.goals.slot_engraving(slot), Some(&MARK.into()));
        if index == 0 {
            assert_eq!(stage(&r), S3Stage::ShopAndHunt);
            assert!(!needs_from_ledger(&r.goals, &Default::default(), None).gear[0].needs_slot);
        }
        accept(
            &mut r,
            start + 3000,
            e061_view(slot, final_name, EngravingRead::Blank),
            DeliveryReport::Sent,
            PageId::Story,
        );
        assert_eq!(r.goals.worn_gear(slot).unwrap().name.as_str(), final_name);
        assert_eq!(r.goals.slot_engraving(slot), Some(&MARK.into()));
        assert_eq!(
            r.goals
                .item(GoalKind::Engraving)
                .unwrap()
                .required_remaining(),
            2 - index as u32
        );
    }
    assert_eq!(r.goals.status(), GoalStatus::Collected);
    assert_eq!(stage(&r), S3Stage::Finish);
    assert!(
        !needs_from_ledger(&r.goals, &Default::default(), None)
            .engraving
            .wanted
    );
    assert_eq!(
        r.goals
            .target_receipt_count(GoalKind::Engraving, &MARK.into()),
        3
    );
    assert!(
        GearSlot::ALL
            .into_iter()
            .all(|s| r.goals.gear_targets(s).is_empty())
    );
}
#[test]
fn f02_unread_octopus_offer_refresh_is_bounded() {
    bounded_refresh(PageId::EquipmentOffer);
}

#[test]
fn f02_unread_octopus_recipient_refresh_is_bounded() {
    bounded_refresh(PageId::EquipmentRecipient);
}

fn octopus_plan() -> Round {
    let mut r = e061_plan(1);
    r.config.season.farming = true;
    r.config.routes.map.farming = true;
    r.config.equipment.octopus_retry = true;
    r.config.octopus.retry_missed_target = true;
    r.config.octopus.exit = sugar_core::settings::OctopusExit::Direct;
    r
}

fn bounded_refresh(page: PageId) {
    for late_button in [false, true] {
        let mut r = octopus_plan();
        r.config.equipment.supplemental = false;
        let mut v = e061_view(GearSlot::Weapon, "混沌之识", EngravingRead::Blank);
        v.equipment.offer = [
            v.equipment.recipient.clone(),
            view("普通防具", EngravingRead::Blank).equipment.recipient,
        ];
        v.equipment.refresh = FreeEquipmentRefresh::Unread;
        let first = (0..=12_000).step_by(250).find_map(|at| {
            if late_button && at >= 1250 {
                v.equipment.refresh =
                    FreeEquipmentRefresh::Available(sugar_core::LogicalPoint::new(900, 600));
            }
            step(&mut r, at, page, &v, DeliveryReport::Sent).map(|tag| (at, tag))
        });
        if late_button {
            assert_eq!(first, Some((1250, ActionTag::FreeEquipmentRefresh)));
            continue;
        }
        assert!(
            matches!(first, Some((2000..=3000, ActionTag::RefineFreeEquipment))),
            "{page:?} {first:?}"
        );
        let route = act(&mut r, 4000, PageId::Route, &RoundObservation::default());
        assert_eq!(route.action, ActionTag::EscapeMenu);
        assert_eq!(
            sugar_core::strategy::pending_exit_reason(&r),
            Some("章鱼未出目标装备")
        );
    }
}

#[test]
fn f02_disabled_retry_does_not_wait_and_a_late_target_cancels_the_miss() {
    let mut r = e061_plan(1);
    let page = PageId::EquipmentRecipient;
    let weapon = GearSlot::Weapon;
    let v = e061_view(weapon, "混沌之识", EngravingRead::Blank);
    assert_eq!(step(&mut r, 0, page, &v, DeliveryReport::Sent), None);
    assert_eq!(step(&mut r, 250, page, &v, DeliveryReport::Sent), None);
    assert_eq!(
        step(&mut r, 750, page, &v, DeliveryReport::Sent),
        Some(ActionTag::RefineFreeEquipment)
    );
    assert!(!r.rewards.equipment.octopus_retry_pending());

    let mut r = octopus_plan();
    let page = PageId::EquipmentOffer;
    let mut v = v;
    v.equipment.offer = [
        v.equipment.recipient.clone(),
        view("普通防具", EngravingRead::Blank).equipment.recipient,
    ];
    for t in [0, 250, 500] {
        assert_eq!(step(&mut r, t, page, &v, DeliveryReport::Sent), None);
    }
    assert!(r.rewards.equipment.octopus_retry_pending());
    v.equipment.offer[1] = e061_view(weapon, "乱世之触", EngravingRead::Known(MARK.into()))
        .equipment
        .recipient;
    v.equipment.refresh = FreeEquipmentRefresh::Available(sugar_core::LogicalPoint::new(900, 600));
    assert_eq!(act(&mut r, 750, page, &v).input, point(401, 406));
    assert!(!r.rewards.equipment.octopus_retry_pending());
}

#[test]
fn f02_unlinked_offers_keep_the_second_slot_after_a_bounded_reread() {
    use sugar_core::{entry::Chapter, seasons::Season};
    let mut v = RoundObservation::default();
    v.equipment.offer[1] = view(BEST, EngravingRead::Blank).equipment.recipient;
    let mut failures = Vec::new();
    for season in [Season::S3, Season::S4, Season::S5, Season::Unspecified] {
        let mut r = game(false);
        r.config.season.season = season;
        r.config.entry.chapter = if season == Season::Unspecified {
            Chapter::Zero
        } else {
            Chapter::Season
        };
        assert!(!r.config.equipment.s3_linked);
        let first = (0..=4000).step_by(250).find_map(|t| {
            match r
                .on_frame(t, FrameSnapshot::known(t + 1, PageId::EquipmentOffer), &v)
                .engine
            {
                EngineStep::Act(i) => Some((t, i.input)),
                EngineStep::Wait(_) => None,
                other => panic!("{other:?}"),
            }
        });
        if !matches!(first,Some((2500..=3000, ref tap)) if *tap == point(401,406)) {
            failures.push((season, first));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn f02_octopus_mark_can_arrive_after_the_refresh_button() {
    for page in [PageId::EquipmentOffer, PageId::EquipmentRecipient] {
        for arrives in [true, false] {
            let mut r = octopus_plan();
            let mut v = e061_view(GearSlot::Weapon, "乱世之触", EngravingRead::Unread);
            let refresh = sugar_core::LogicalPoint::new(910, 600);
            v.equipment.refresh = FreeEquipmentRefresh::Available(refresh);
            v.equipment.offer = [
                v.equipment.recipient.clone(),
                view("普通防具", EngravingRead::Blank).equipment.recipient,
            ];
            let (t, act) = (0..=4000)
                .step_by(250)
                .find_map(|t| {
                    if arrives && t >= 1500 {
                        v.equipment.recipient.mark = EngravingRead::Known(MARK.into());
                        v.equipment.offer[0] = v.equipment.recipient.clone();
                    }
                    match r.on_frame(t, FrameSnapshot::known(t + 1, page), &v).engine {
                        EngineStep::Act(i) => Some((t, i)),
                        EngineStep::Wait(_) => None,
                        other => panic!("{other:?}"),
                    }
                })
                .unwrap();
            if arrives {
                assert_eq!(
                    act.action,
                    ActionTag::SelectCard,
                    "{page:?} t={t} {:?}",
                    act.input
                );
                assert_eq!(t, 1500);
                assert!(!r.rewards.equipment.octopus_retry_pending());
            } else {
                assert!((2500..=3000).contains(&t));
                assert_eq!(act.input, point(910, 600));
            }
        }
    }
}

fn refreshable_octopus() -> RoundObservation {
    let mut v = e061_view(GearSlot::Weapon, "混沌之识", EngravingRead::Blank);
    v.equipment.offer = [
        v.equipment.recipient.clone(),
        view("普通防具", EngravingRead::Blank).equipment.recipient,
    ];
    v.equipment.refresh = FreeEquipmentRefresh::Available(sugar_core::LogicalPoint::new(910, 600));
    v
}

#[test]
fn f02_octopus_refresh_on_same_page_gives_new_mark_time_to_appear() {
    assert_octopus_offer(2250, 4250, 4250);
}

#[test]
fn r08_octopus_refresh_does_not_spend_offer_confirmation_attempts() {
    for (arrival, select) in [
        // Release a successful refresh once the new board is stable and the mark is visible.
        (750, 1250),
        (2250, 2750),
        (3500, 4000),
        (4250, 4750),
        (6500, 7000),
    ] {
        assert_octopus_offer(arrival, arrival + 500, select);
    }
}

fn assert_octopus_offer(arrival: u64, mark_at: u64, select: u64) {
    use ActionTag::{FreeEquipmentRefresh as Refresh, SelectCard, SimpleRewardConfirm};
    let slot = GearSlot::Weapon;
    let name = "乱世之触";
    let mut r = octopus_plan();
    let mut v = refreshable_octopus();
    let mut actions = vec![];
    for t in (0..=select + 750).step_by(250) {
        if t == arrival {
            v.equipment.offer[0] = e061_view(slot, name, EngravingRead::Unread)
                .equipment
                .recipient;
        } else if t == mark_at {
            v.equipment.offer[0].mark = EngravingRead::Known(MARK.into());
        }
        if let EngineStep::Act(i) = r
            .on_frame(t, FrameSnapshot::known(t + 1, PageId::EquipmentOffer), &v)
            .engine
        {
            actions.push((t, i.action, i.input));
            r.control(
                t + 1,
                EngineEvent::Delivery(i.attempt, DeliveryReport::Sent),
            );
        }
    }
    let mut expected = vec![(250, Refresh, point(910, 600))];
    if arrival > 3250 {
        expected.push((3250, Refresh, point(910, 600)));
    }
    expected.extend([
        (select, SelectCard, point(401, 166)),
        (select + 750, SimpleRewardConfirm, point(1130, 669)),
    ]);
    assert_eq!(actions, expected, "target appeared at {arrival}");

    let gear = e061_view(slot, name, EngravingRead::Known(MARK.into()));
    send_assignment(&mut r, select + 1000, gear, DeliveryReport::Sent);
    assert!(r.goals.worn_gear(slot).is_none());
    assert!(r.goals.slot_engraving(slot).is_none());
    let mut receipt = RoundObservation::default();
    receipt.recipient.readback.purchase_gear = Some((slot, name.into()));
    for dt in [2250, 2500, 2750] {
        step(
            &mut r,
            select + dt,
            PageId::ItemReceipt,
            &receipt,
            DeliveryReport::Sent,
        );
    }
    assert_eq!(r.goals.worn_gear(slot).unwrap().name.as_str(), name);
    assert_eq!(r.goals.slot_engraving(slot), Some(&MARK.into()));
    assert_eq!(
        r.goals
            .target_receipt_count(GoalKind::Gear(slot), &name.into()),
        1
    );
    assert_eq!(
        r.goals
            .target_receipt_count(GoalKind::Engraving, &MARK.into()),
        1
    );
}

#[test]
fn r08_free_refresh_only_refunds_an_unsent_attempt() {
    use DeliveryReport::{DeliveryUnknown, NotSent, Sent};
    let v = refreshable_octopus();
    for page in [PageId::EquipmentOffer, PageId::EquipmentRecipient] {
        for (first, expected) in [
            (Sent, &[250, 3250][..]),
            (NotSent, &[250, 500, 3500]),
            (DeliveryUnknown, &[250]),
        ] {
            let mut r = octopus_plan();
            let mut times = Vec::new();
            for t in (0..=20_000).step_by(250) {
                let result = r.on_frame(t, FrameSnapshot::known(t + 1, page), &v).engine;
                match result {
                    EngineStep::Act(i) => {
                        assert_eq!(i.action, ActionTag::FreeEquipmentRefresh);
                        assert_eq!(i.input, point(910, 600));
                        let report = if times.is_empty() { first } else { Sent };
                        r.control(t + 1, EngineEvent::Delivery(i.attempt, report));
                        times.push(t);
                    }
                    EngineStep::Wait(_) => {}
                    EngineStep::Recover(intent) if first == DeliveryUnknown && t == 3250 => {
                        assert_eq!(intent.reason, sugar_core::Recovery::RecheckFrame);
                    }
                    other => panic!("{page:?} {first:?} {t} {other:?}"),
                }
            }
            assert_eq!(times, expected, "{page:?} {first:?}");
            assert!(r.goals.worn_gear(GearSlot::Weapon).is_none());
        }
    }
}

#[test]
fn f02_octopus_unread_mark_without_refresh_reports_the_actual_reason() {
    let mut r = octopus_plan();
    let mut v = e061_view(GearSlot::Weapon, "乱世之触", EngravingRead::Unread);
    v.equipment.refresh = FreeEquipmentRefresh::Unavailable;
    assert_eq!(
        act(&mut r, 0, PageId::EquipmentRecipient, &v).action,
        ActionTag::RefineFreeEquipment
    );
    assert_eq!(
        act(&mut r, 4000, PageId::Route, &RoundObservation::default()).action,
        ActionTag::EscapeMenu
    );
    assert_eq!(
        sugar_core::strategy::pending_exit_reason(&r),
        Some("章鱼目标装备刻印未读清")
    );
}

#[test]
fn f02_partial_offer_keeps_the_readable_target_at_its_original_index() {
    let mut r = octopus_plan();
    let mut v = RoundObservation::default();
    v.equipment.offer[0].identity = GearIdentity::Unknown;
    v.equipment.offer[1] = e061_view(
        GearSlot::Weapon,
        "乱世之触",
        EngravingRead::Known(MARK.into()),
    )
    .equipment
    .recipient;
    assert_eq!(
        act(&mut r, 0, PageId::EquipmentOffer, &v).input,
        point(401, 406)
    );
    assert!(!r.rewards.equipment.octopus_retry_pending());
}

#[test]
fn e061_unmarked_octopus_cannot_consume_the_last_slot() {
    let mut r = octopus_plan();
    accept(
        &mut r,
        0,
        view(BEST, EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::Story,
    );
    accept(
        &mut r,
        3000,
        e061_view(GearSlot::Accessory, "破碎核心", EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::Story,
    );
    let v = e061_view(GearSlot::Weapon, "乱世之触", EngravingRead::Blank);
    let action = act(&mut r, 6000, PageId::EquipmentRecipient, &v);
    assert_eq!(action.action, ActionTag::RefineFreeEquipment);
    assert!(r.rewards.equipment.octopus_retry_pending());
    assert!(r.goals.worn_gear(GearSlot::Weapon).is_none());
    assert_eq!(
        act(&mut r, 8000, PageId::Route, &RoundObservation::default()).action,
        ActionTag::EscapeMenu
    );
    assert_eq!(
        sugar_core::strategy::pending_exit_reason(&r),
        Some("章鱼目标装备未垫好必达刻印")
    );
}
#[test]
fn e061_skipped_preview_and_refused_delivery_do_not_spend_an_upgrade() {
    let mut r = e061_plan(3);
    let _ = detail(&mut r, 0, &e061_view(SLOT, BEST, EngravingRead::Blank));
    assert_eq!(r.goals.gear_targets(SLOT).len(), 2);
    let mut other = e061_plan(1);
    send_assignment(
        &mut other,
        0,
        view(BEST, EngravingRead::Blank),
        DeliveryReport::NotSent,
    );
    assert_eq!(other.goals.gear_targets(SLOT).len(), 2);
}
#[test]
fn e061_a_spent_item_cannot_reappear_via_shelf_route_or_redelivery() {
    use sugar_core::{GoalFact, GoalReceipt};
    let mut r = ranked(&[BEST, NEXT], true, vec![]);
    accept(
        &mut r,
        0,
        view(BEST, EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::Story,
    );
    accept(
        &mut r,
        3000,
        view(NEXT, EngravingRead::Known(MARK.into())),
        DeliveryReport::Sent,
        PageId::Story,
    );
    assert!(r.goals.gear_targets(SLOT).is_empty());
    assert!(
        !needs_from_ledger(&r.goals, &Default::default(), None).gear[1]
            .shop
            .wanted
    );
    assert!(
        !r.goals
            .receive(GoalReceipt {
                id: "late".into(),
                actor: Some(GoalActor::Top),
                confirmed: true,
                fact: GoalFact::WornEquipment {
                    slot: SLOT,
                    name: BEST.into(),
                    quality: None,
                    unknown: false
                }
            })
            .unwrap()
    );
    assert_eq!(r.goals.worn_gear(SLOT).unwrap().name.as_str(), NEXT);
    assert_eq!(r.goals.restarted().gear_targets(SLOT).len(), 2);
    assert_ne!(
        act(&mut r, 6000, PageId::Shop, &shelf(&[BEST])).action,
        ActionTag::ShopOpen
    );
}

#[test]
fn e061_early_armor_consumes_only_the_spare_slot_then_reserves_the_other_two() {
    use sugar_core::route_shop::Match;
    let mut r = e061_plan(2);
    accept(
        &mut r,
        0,
        view(BEST, EngravingRead::Blank),
        DeliveryReport::Sent,
        PageId::Story,
    );
    let demand = needs_from_ledger(&r.goals, &Default::default(), None);
    assert!(demand.gear[0].needs_slot && demand.gear[2].needs_slot);
    let mut stock = shelf(&["破碎核心"]);
    stock.route.shop.items[0].engraving = Some(Match::No);
    assert_ne!(
        act(&mut r, 3000, PageId::Shop, &stock).action,
        ActionTag::ShopOpen
    );
    let mut offer = RoundObservation::default();
    offer.equipment.offer = [
        e061_view(GearSlot::Accessory, "破碎核心", EngravingRead::Blank)
            .equipment
            .recipient,
        e061_view(
            GearSlot::Weapon,
            "阿萨辛之牙",
            EngravingRead::Known(MARK.into()),
        )
        .equipment
        .recipient,
    ];
    assert_eq!(
        act(&mut r, 8000, PageId::EquipmentOffer, &offer).input,
        point(401, 406)
    );
}

#[test]
fn e061_treasury_uses_the_same_mark_reservation_as_free_rewards() {
    use sugar_core::reward_flow::{TreasuryLayout, TreasuryWitness};
    for (mark, select) in [
        (EngravingRead::Blank, false),
        (EngravingRead::Known(MARK.into()), true),
    ] {
        let mut r = e061_plan(3);
        r.config.routes.event.enabled = true;
        let mut chest = RoundObservation::default();
        chest.route.event.treasury = Some(TreasuryWitness {
            layout: TreasuryLayout::Legacy,
            visible: [Some(true), Some(false), Some(false)],
        });
        let open = act(&mut r, 0, PageId::Event, &chest);
        assert!(open.transaction.is_some());
        let result = act(&mut r, 2500, PageId::EquipmentRecipient, &view(BEST, mark));
        assert_eq!(result.action == ActionTag::SelectCard, select);
    }
}

#[test]
fn e061_preference_never_blocks_and_two_distinct_marks_cannot_overwrite_one_another() {
    let mut preferences = e061_plan(0);
    assert!(
        needs_from_ledger(&preferences.goals, &Default::default(), None)
            .engraving
            .wanted
    );
    assert_eq!(
        detail(&mut preferences, 0, &view(BEST, EngravingRead::Blank)),
        ActionTag::SelectCard
    );
    let mut r = configured(
        &[BEST, NEXT],
        true,
        GoalTarget::strict_marks(
            MarkKind::Equipment,
            "装备刻印",
            vec![MARK.into(), "推迟增伤".into()],
            vec![],
        ),
        vec![],
    );
    accept(
        &mut r,
        0,
        view(NEXT, EngravingRead::Known(MARK.into())),
        DeliveryReport::Sent,
        PageId::Story,
    );
    let candidate = view(BEST, EngravingRead::Known("推迟增伤".into()));
    assert_eq!(detail(&mut r, 3000, &candidate), ActionTag::SkipReward);
    assert_eq!(r.goals.slot_engraving(SLOT), Some(&MARK.into()));
    assert_eq!(
        r.goals
            .item(GoalKind::Engraving)
            .unwrap()
            .required_remaining(),
        1
    );
}

#[test]
fn f02_in_place_preference_needs_a_spare_slot_before_selecting_the_effect() {
    use sugar_core::reward_equipment::{EngravableSlot, EngravingOption};
    let mut v = RoundObservation::default();
    v.equipment.engraving.options = Some(vec![EngravingOption {
        name: "推迟增伤".into(),
        x: 370,
        y: 302,
    }]);
    v.equipment.engraving.slots = [
        EngravableSlot::Available(100, 200),
        EngravableSlot::Unavailable,
        EngravableSlot::Unavailable,
    ];
    for strict in [1, 2] {
        let mut r = e061_plan(strict);
        accept(
            &mut r,
            0,
            e061_view(GearSlot::Accessory, "破碎核心", EngravingRead::Blank),
            DeliveryReport::Sent,
            PageId::Story,
        );
        let first = act(&mut r, 3000, PageId::GearEngraving, &v);
        if strict == 2 {
            assert_eq!(first.action, ActionTag::GearEngravingSkip);
        } else {
            assert_eq!(first.input, point(370, 302));
            assert_eq!(
                act(&mut r, 4800, PageId::GearEngraving, &v).input,
                point(110, 210)
            );
        }
    }
}

#[test]
fn e061_direct_engraving_prefers_the_future_octopus_slot() {
    use sugar_core::reward_equipment::{EngravableSlot, EngravingOption};
    let mut r = ranked(&["怪异之壳"], true, vec![]);
    let mut v = RoundObservation::default();
    v.equipment.engraving.options = Some(vec![EngravingOption {
        name: MARK.into(),
        x: 370,
        y: 302,
    }]);
    v.equipment.engraving.slots = [
        EngravableSlot::Available(100, 200),
        EngravableSlot::Available(400, 200),
        EngravableSlot::Unavailable,
    ];
    assert_eq!(
        act(&mut r, 0, PageId::GearEngraving, &v).input,
        point(370, 302)
    );
    assert_eq!(
        act(&mut r, 1800, PageId::GearEngraving, &v).input,
        point(410, 210)
    );
    assert!(r.goals.slot_engraving(SLOT).is_none());
}

#[test]
fn e061_mixed_plan_stops_detours_after_strict_marks_but_keeps_shop_preferences() {
    let mut r = e061_plan(1);
    accept(
        &mut r,
        0,
        view(BEST, EngravingRead::Known(MARK.into())),
        DeliveryReport::Sent,
        PageId::Story,
    );
    assert!(
        !needs_from_ledger(&r.goals, &Default::default(), None)
            .engraving
            .wanted
    );
    let v = e061_view(
        GearSlot::Accessory,
        "破碎核心",
        EngravingRead::Known("推迟增伤".into()),
    );
    assert_eq!(detail(&mut r, 3000, &v), ActionTag::SelectCard);
    let mut r = e061_plan(3);
    let received = e061_view(
        GearSlot::Weapon,
        "乱世之触",
        EngravingRead::Known(MARK.into()),
    );
    accept(&mut r, 0, received, DeliveryReport::Sent, PageId::Story);
    assert_eq!(
        r.goals.worn_gear(GearSlot::Weapon).unwrap().name.as_str(),
        "乱世之触"
    );
    assert_eq!(r.goals.slot_engraving(GearSlot::Weapon), Some(&MARK.into()));
    assert!(!r.rewards.equipment.octopus_retry_pending());
}

const SOFT: &str = "推迟增伤";

#[test]
fn preferred_weapon_still_needs_space_after_the_spare_slot_is_spent() {
    use sugar_core::season_s3::{S3, S3Stage};
    for (paid, strict, mark, take) in [
        (false, 2, EngravingRead::Blank, false),
        (true, 2, EngravingRead::Blank, false),
        (false, 2, EngravingRead::Known(SOFT.into()), false),
        (true, 2, EngravingRead::Known(MARK.into()), true),
        (false, 1, EngravingRead::Blank, true),
    ] {
        let mut r = e061_plan(strict);
        let weapon = GearSlot::Weapon;
        let mut v = e061_view(weapon, "阿萨辛之牙", EngravingRead::Known(SOFT.into()));
        v.equipment.recipient.quality = Some(GearQuality::Rare);
        accept(&mut r, 0, v, DeliveryReport::Sent, PageId::Story);
        assert_eq!(r.goals.slot_engraving(weapon), Some(&SOFT.into()));
        accept(
            &mut r,
            3000,
            e061_view(GearSlot::Accessory, "破碎核心", EngravingRead::Blank),
            DeliveryReport::Sent,
            PageId::Story,
        );
        assert!(r.goals.worn_gear(GearSlot::Accessory).is_some());
        let v = e061_view(weapon, "乱世之触", mark);
        let choice = if paid {
            detail(&mut r, 6000, &v)
        } else {
            act(&mut r, 6000, PageId::EquipmentRecipient, &v).action
        };
        assert_eq!(
            choice == ActionTag::SelectCard,
            take,
            "{choice:?} paid={paid} strict={strict}"
        );
        assert_eq!(
            needs_from_ledger(&r.goals, &Default::default(), None).gear[0].needs_slot,
            strict == 2
        );
        assert_eq!(
            S3::default().stage(&r.config.season, &Default::default(), &r.goals)
                == S3Stage::PrepareOctopus,
            strict == 2
        );
    }
}

fn mixed_armor(worn_mark: &str) -> Round {
    let mut round = configured(
        &[BEST, NEXT],
        true,
        GoalTarget::strict_marks(
            MarkKind::Equipment,
            "装备刻印",
            vec![MARK.into()],
            vec![SOFT.into()],
        ),
        vec![],
    );
    accept(
        &mut round,
        0,
        view(NEXT, EngravingRead::Known(worn_mark.into())),
        DeliveryReport::Sent,
        PageId::ItemReceipt,
    );
    assert_eq!(round.goals.slot_engraving(SLOT), Some(&worn_mark.into()));
    round
}

#[test]
fn preferred_carrier_yields_to_required_upgrade_only_after_receipt() {
    for paid in [false, true] {
        let mut r = mixed_armor(SOFT);
        assert!(
            needs_from_ledger(&r.goals, &Default::default(), None)
                .engraving
                .wanted
        );
        let mut v = view(BEST, EngravingRead::Known(MARK.into()));
        if paid {
            let mut goods = shelf(&[BEST]);
            goods.route.shop.items[0].engraving = Some(sugar_core::route_shop::Match::Yes);
            assert_eq!(
                act(&mut r, 3000, PageId::Shop, &goods).action,
                ActionTag::ShopOpen
            );
            assert_eq!(detail(&mut r, 5000, &v), ActionTag::SelectCard);
            v.recipient.selected = [Some(true), Some(false), Some(false)];
            v.recipient.paid_ready = Some(true);
            assert_eq!(detail(&mut r, 6100, &v), ActionTag::PaidRewardConfirm);
        } else {
            send_assignment(&mut r, 5000, v, DeliveryReport::Sent);
        }
        assert_eq!(r.goals.slot_engraving(SLOT), Some(&SOFT.into()));
        let mut notice = RoundObservation::default();
        notice.recipient.readback.purchase_gear = Some((SLOT, BEST.into()));
        for at in [6600, 6850, 7100] {
            step(
                &mut r,
                at,
                PageId::ItemReceipt,
                &notice,
                DeliveryReport::Sent,
            );
        }
        assert_eq!(r.goals.worn_gear(SLOT).unwrap().name.as_str(), BEST);
        assert_eq!(r.goals.slot_engraving(SLOT), Some(&MARK.into()));
        assert_eq!(r.goals.status(), GoalStatus::Collected);
        assert_eq!(
            r.goals.item(GoalKind::Engraving).unwrap().pending(),
            &[sugar_core::GoalName::from(SOFT)]
        );
        assert_eq!(
            r.goals
                .target_receipt_count(GoalKind::Engraving, &MARK.into()),
            1
        );
        assert!(
            !needs_from_ledger(&r.goals, &Default::default(), None)
                .engraving
                .wanted
        );
    }
}

#[test]
fn required_mark_blocks_preference_and_unrelated_even_for_first_tier() {
    for name in [SOFT, "其他"] {
        for paid in [false, true] {
            let mut r = mixed_armor(MARK);
            let v = view(BEST, EngravingRead::Known(name.into()));
            if paid {
                assert_eq!(detail(&mut r, 3000, &v), ActionTag::SkipReward);
            } else {
                assert_eq!(
                    act(&mut r, 3000, PageId::EquipmentRecipient, &v).action,
                    ActionTag::RefineFreeEquipment
                );
            }
            assert_eq!(r.goals.slot_engraving(SLOT), Some(&MARK.into()));
            assert_eq!(r.goals.status(), GoalStatus::Collected);
        }
    }
}

#[test]
fn unrelated_mark_can_replace_a_preference_only_with_a_body_gain() {
    let mut r = mixed_armor(SOFT);
    let wrong = EngravingRead::Known("其他".into());
    assert_eq!(
        detail(&mut r, 3000, &view("临时防具", wrong.clone())),
        ActionTag::SkipReward
    );
    accept(
        &mut r,
        6500,
        view(BEST, wrong),
        DeliveryReport::Sent,
        PageId::ItemReceipt,
    );
    assert_eq!(r.goals.slot_engraving(SLOT), Some(&"其他".into()));
    assert_eq!(r.goals.item(GoalKind::Engraving).unwrap().remaining(), 2);
    assert_eq!(r.goals.status(), GoalStatus::Running);
    for mark in [SOFT, MARK] {
        let mut r = mixed_armor(mark);
        accept(
            &mut r,
            3000,
            view(BEST, EngravingRead::Blank),
            DeliveryReport::Sent,
            PageId::ItemReceipt,
        );
        assert_eq!(r.goals.slot_engraving(SLOT), Some(&mark.into()));
    }
}

#[test]
fn preferred_mark_shop_body_pass_survives_a_wrong_engraving_preview() {
    let mut r = mixed_armor(SOFT);
    let mut stock = shelf(&[BEST]);
    stock.route.shop.items[0].engraving = Some(sugar_core::route_shop::Match::Yes);
    let v = view(BEST, EngravingRead::Known("其他".into()));
    assert_eq!(
        act(&mut r, 3000, PageId::Shop, &stock).action,
        ActionTag::ShopOpen
    );
    assert_eq!(detail(&mut r, 5200, &v), ActionTag::SkipReward);
    assert_eq!(
        act(&mut r, 8500, PageId::Shop, &stock).action,
        ActionTag::ShopOpen
    );
    assert_eq!(detail(&mut r, 10600, &v), ActionTag::SelectCard);
    assert_eq!(r.goals.slot_engraving(SLOT), Some(&SOFT.into()));
}

#[test]
fn extra_copy_of_a_strict_name_may_yield_while_the_last_copy_survives() {
    use sugar_core::{GoalFact, GoalReceipt};
    let mut r = configured(
        &[BEST, NEXT],
        true,
        GoalTarget::strict_marks(
            MarkKind::Equipment,
            "装备刻印",
            vec![MARK.into(), SOFT.into()],
            vec![MARK.into()],
        ),
        vec![],
    );
    accept(
        &mut r,
        0,
        view(NEXT, EngravingRead::Known(MARK.into())),
        DeliveryReport::Sent,
        PageId::ItemReceipt,
    );
    assert!(
        r.goals
            .receive(GoalReceipt {
                id: "extra".into(),
                actor: Some(GoalActor::Top),
                confirmed: true,
                fact: GoalFact::Engraving {
                    slot: GearSlot::Accessory,
                    name: MARK.into(),
                    in_place: true
                }
            })
            .unwrap()
    );
    accept(
        &mut r,
        3000,
        view(BEST, EngravingRead::Known(SOFT.into())),
        DeliveryReport::Sent,
        PageId::ItemReceipt,
    );
    assert_eq!(r.goals.status(), GoalStatus::Collected);
    assert_eq!(
        r.goals.slot_engraving(GearSlot::Accessory),
        Some(&MARK.into())
    );
    assert_eq!(
        r.goals.item(GoalKind::Engraving).unwrap().pending(),
        &[sugar_core::GoalName::from(MARK)]
    );
}

#[test]
fn a_changed_gear_offer_must_not_confirm_the_old_slot() {
    let mut r = game(false);
    let mut v = RoundObservation::default();
    v.equipment.offer =
        [BEST, NEXT].map(|name| view(name, EngravingRead::Blank).equipment.recipient);
    let mut taps = Vec::new();
    for t in (0..=2000).step_by(250) {
        if t == 500 {
            v.equipment.offer.swap(0, 1);
        }
        if let EngineStep::Act(a) = r
            .on_frame(t, FrameSnapshot::known(t + 1, PageId::EquipmentOffer), &v)
            .engine
        {
            taps.push((a.action, a.input));
            r.control(
                t + 1,
                EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
            );
        }
    }
    assert_eq!(
        taps,
        [
            (ActionTag::SelectCard, point(401, 166)),
            (ActionTag::SelectCard, point(401, 406)),
            (ActionTag::SimpleRewardConfirm, point(1130, 669))
        ]
    );
}

#[test]
fn a_fading_unselected_offer_does_not_cancel_the_current_choice() {
    let mut r = game(false);
    let mut v = RoundObservation::default();
    v.equipment.offer =
        [BEST, NEXT].map(|name| view(name, EngravingRead::Blank).equipment.recipient);
    let mut taps = Vec::new();
    for t in (0..=2000).step_by(250) {
        if t == 500 {
            v.equipment.offer[1] = GearEvidence::default();
        }
        if let Some(tag) = step(&mut r, t, PageId::EquipmentOffer, &v, DeliveryReport::Sent) {
            taps.push((t, tag));
        }
    }
    assert_eq!(
        taps,
        [
            (250, ActionTag::SelectCard),
            (1000, ActionTag::SimpleRewardConfirm)
        ]
    );
}

#[test]
fn one_frame_of_gear_noise_does_not_end_a_refresh_or_grant_new_attempts() {
    let mut r = octopus_plan();
    let current = refreshable_octopus();
    let mut glimpse = current.clone();
    glimpse.equipment.offer[0] = e061_view(
        GearSlot::Weapon,
        "乱世之触",
        EngravingRead::Known(MARK.into()),
    )
    .equipment
    .recipient;
    let mut actions = vec![];
    for t in (0..=6000).step_by(250) {
        let v = if t == 1000 || t == 4000 {
            &glimpse
        } else {
            &current
        };
        if let Some(tag) = step(&mut r, t, PageId::EquipmentOffer, v, DeliveryReport::Sent) {
            actions.push((t, tag));
        }
    }
    assert_eq!(
        actions,
        [
            (250, ActionTag::FreeEquipmentRefresh),
            (3250, ActionTag::FreeEquipmentRefresh)
        ]
    );
    assert!(r.goals.worn_gear(GearSlot::Weapon).is_none());
}

#[test]
fn covered_controls_do_not_authorize_payment_or_an_early_return() {
    for reveals_button in [true, false] {
        let mut r = game(false);
        let mut obs = view(BEST, EngravingRead::Blank);
        obs.equipment.refine_ready = false;
        obs.recipient.free_leave_ready = false;
        obs.recipient.free_ready = Some(false);
        obs.recipient.selected[0] = Some(true);
        let mut tick = |at, obs: &RoundObservation| {
            step(
                &mut r,
                at,
                PageId::EquipmentRecipient,
                obs,
                DeliveryReport::Sent,
            )
        };
        tick(0, &obs);
        assert_eq!(tick(250, &obs), Some(ActionTag::SelectCard));
        for t in (500..=3_500).step_by(250) {
            assert_eq!(tick(t, &obs), None, "at {t}");
        }
        if reveals_button {
            obs.recipient.free_ready = Some(true);
            assert_eq!(tick(3750, &obs), Some(ActionTag::FreeRewardConfirm));
        } else {
            assert_eq!(tick(5250, &obs), Some(ActionTag::RecoveryBack));
        }
    }
}
