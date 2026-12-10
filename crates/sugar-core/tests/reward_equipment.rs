use sugar_core::{
    ActionTag, FrameSnapshot, GearQuality, GearSlot, GoalActor, GoalConfig, GoalFact, GoalKind,
    GoalLedger, GoalName, GoalReceipt, GoalSection, GoalTarget, InputCommand, MarkKind, PageId,
    PageVisit, RuleContext, RuleDecision, TransactionId, reward_equipment::*, reward_flow::*,
    reward_handlers::*,
};

fn context(page: PageId, subtype: u16, at: u64) -> RuleContext {
    RuleContext {
        frame: FrameSnapshot {
            subtype: Some(subtype),
            ..FrameSnapshot::known(at, page)
        },
        visit: PageVisit(1),
        now_ms: at,
        has_suspended: false,
    }
}

fn ledger(targets: Vec<GoalTarget>) -> GoalLedger {
    GoalLedger::new(GoalConfig {
        actor: GoalActor::Middle,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3: false,
        targets,
        quotas: Default::default(),
    })
}

fn tag(plan: &RewardPlan) -> Option<ActionTag> {
    match plan.decision() {
        RuleDecision::Offer(action) => Some(action.tag()),
        _ => None,
    }
}

fn trace(case: &str, plans: &[RewardPlan]) {
    let fields = plans
        .iter()
        .map(|plan| match plan.decision() {
            RuleDecision::Offer(action) => match action.input_command() {
                InputCommand::Tap(point) => format!("{},{}", point.0[0], point.0[1]),
                _ => panic!("expected a tap"),
            },
            RuleDecision::Idle => "wait".to_owned(),
            _ => panic!("unexpected recipient decision"),
        })
        .collect::<Vec<_>>()
        .join("|");
    println!("m3-equipment {case} {fields}");
}

#[test]
fn paid_card_requires_verified_detail_actor_and_button() {
    let ledger = ledger(vec![GoalTarget::collection(
        GoalKind::Card,
        "装备包",
        vec!["装备包".into()],
        1,
        true,
    )]);
    let mut state = RecipientState::default();
    let cfg = RecipientConfig {
        actor: GoalActor::Middle,
        enabled: true,
        ..Default::default()
    };
    let mut evidence = RecipientEvidence {
        shop: Some(RecipientShop::Card {
            planned: Some("装备包".into()),
        }),
        card_title: Some("装备包".into()),
        ..Default::default()
    };
    let decide = |state: &mut RecipientState, at, evidence: &RecipientEvidence| {
        state
            .decide(
                &context(PageId::CardRecipient, 2, at),
                &cfg,
                evidence,
                &ledger,
                Some(TransactionId(1)),
            )
            .unwrap()
    };
    let select = decide(&mut state, 100, &evidence);
    assert_eq!(tag(&select), Some(ActionTag::SelectCard));
    evidence.selected[1] = Some(true);
    let wait = decide(&mut state, 699, &evidence);
    assert_eq!(tag(&wait), None);
    evidence.paid_ready = Some(true);
    let purchase = decide(&mut state, 800, &evidence);
    assert_eq!(tag(&purchase), Some(ActionTag::PaidRewardConfirm));
    trace("paid_card", &[select, wait, purchase]);
    state.verified_cancel(PageVisit(1), true);
    assert_eq!(
        tag(&decide(&mut state, 900, &evidence)),
        Some(ActionTag::SkipReward)
    );
    let mut next = context(PageId::CardRecipient, 2, 1000);
    next.visit = PageVisit(2);
    assert_eq!(
        tag(&state
            .decide(&next, &cfg, &evidence, &ledger, Some(TransactionId(2)))
            .unwrap()),
        Some(ActionTag::SelectCard)
    );
    evidence.card_title = Some("急救包".into());
    next.now_ms = 1501;
    assert_eq!(
        tag(&state
            .decide(&next, &cfg, &evidence, &ledger, Some(TransactionId(2)))
            .unwrap()),
        Some(ActionTag::SkipReward)
    );
}

#[test]
fn real_free_equipment_can_clear_only_a_matching_unentered_removal() {
    let ledger = ledger(vec![]);
    let mut state = RecipientState::default();
    let cfg = RecipientConfig {
        actor: GoalActor::Middle,
        enabled: true,
        ..Default::default()
    };
    let mut evidence = RecipientEvidence {
        gear_target: Some(RecipientTarget::gear(GoalActor::Middle, Vec::new(), None)),
        free_gear_fixed_through_removal: true,
        event_removal: RemovalLock::Entered,
        ..Default::default()
    };
    let decide = |state: &mut RecipientState, at, evidence: &RecipientEvidence| {
        state
            .decide(
                &context(PageId::EquipmentRecipient, 0, at),
                &cfg,
                evidence,
                &ledger,
                Some(TransactionId(1)),
            )
            .unwrap()
    };
    let wait = decide(&mut state, 100, &evidence);
    assert_eq!(tag(&wait), None);
    evidence.event_removal = RemovalLock::QueuedEvent;
    let select = decide(&mut state, 200, &evidence);
    assert_eq!(tag(&select), Some(ActionTag::SelectCard));
    evidence.selected[1] = Some(true);
    evidence.free_ready = Some(true);
    let confirm = decide(&mut state, 750, &evidence);
    assert_eq!(tag(&confirm), Some(ActionTag::FreeRewardConfirm));
    assert!(confirm.commit.clear_queued_event_removal);
    trace("free_gear", &[wait, select, confirm]);
}

#[test]
fn engraving_requires_confirmed_effect_same_slot_and_ready_button() {
    let ledger = ledger(vec![GoalTarget::legacy_marks(
        MarkKind::Equipment,
        "生成增伤",
        None,
        1,
        true,
    )]);
    let cfg = EquipmentConfig {
        actor: GoalActor::Middle,
        enabled: true,
        engraving_enabled: true,
        ..Default::default()
    };
    let mut state = EquipmentState::default();
    let mut evidence = EquipmentEvidence {
        engraving: GearEngravingEvidence {
            options: Some(vec![EngravingOption {
                name: GoalName::from("生成增伤"),
                x: 383,
                y: 270,
            }]),
            slots: [
                EngravableSlot::Available(460, 354),
                EngravableSlot::Unavailable,
                EngravableSlot::Unavailable,
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let decide = |state: &mut EquipmentState, at, evidence: &EquipmentEvidence| {
        state
            .decide(
                &context(PageId::GearEngraving, 0, at),
                &cfg,
                evidence,
                &ledger,
                Some(TransactionId(1)),
            )
            .unwrap()
    };
    let effect = decide(&mut state, 100, &evidence);
    assert_eq!(tag(&effect), Some(ActionTag::SelectCard));
    let slot = decide(&mut state, 601, &evidence);
    assert_eq!(tag(&slot), Some(ActionTag::SelectCard));
    evidence.engraving.ready = Some(true);
    evidence.engraving.slots[0] = EngravableSlot::Available(461, 354);
    let wait = decide(&mut state, 1102, &evidence);
    assert_eq!(tag(&wait), None);
    evidence.engraving.slots[0] = EngravableSlot::Available(460, 354);
    let confirm = decide(&mut state, 1103, &evidence);
    assert_eq!(tag(&confirm), Some(ActionTag::GearEngravingConfirm));
    trace("engraving", &[effect, slot, wait, confirm]);
}

#[test]
fn paid_gear_rejects_a_replacement_that_would_overwrite_a_protected_mark() {
    let mut ledger = ledger(vec![
        GoalTarget::collection(
            GoalKind::Gear(GearSlot::Weapon),
            "幻影匕首",
            vec!["幻影匕首".into()],
            1,
            true,
        ),
        GoalTarget::legacy_marks(MarkKind::Equipment, "生成增伤", None, 1, true),
    ]);
    ledger
        .receive(GoalReceipt {
            id: "wear-mark".into(),
            confirmed: true,
            actor: Some(GoalActor::Middle),
            fact: GoalFact::Engraving {
                slot: GearSlot::Weapon,
                name: "生成增伤".into(),
                in_place: true,
            },
        })
        .unwrap();
    let cfg = EquipmentConfig {
        actor: GoalActor::Middle,
        enabled: true,
        engraving_enabled: true,
        ..Default::default()
    };
    let mut state = EquipmentState::default();
    let mut view = EquipmentEvidence {
        recipient: GearEvidence {
            identity: GearIdentity::Known,
            name: Some("幻影匕首".into()),
            slot: Some(GearSlot::Weapon),
            quality: Some(GearQuality::Legendary),
            mark: EngravingRead::Known("迅捷增伤".into()),
        },
        ..Default::default()
    };
    let ctx = context(PageId::EquipmentRecipient, 1, 2000);
    assert_eq!(
        tag(&state
            .decide(&ctx, &cfg, &view, &ledger, Some(TransactionId(1)))
            .unwrap()),
        Some(ActionTag::SkipReward)
    );
    assert!(state.recipient_target().is_none());
    view.recipient.mark = EngravingRead::Blank;
    assert!(
        state
            .decide(&ctx, &cfg, &view, &ledger, Some(TransactionId(1)))
            .is_none()
    );
    assert!(state.recipient_target().is_some());
}

#[test]
fn paid_desire_requires_an_exact_shop_title() {
    let mut state = RecipientState::default();
    let ledger = ledger(Vec::new());
    let cfg = RecipientConfig {
        actor: GoalActor::Middle,
        enabled: true,
        desire_target: Some("自恋".into()),
        ..Default::default()
    };
    let mut view = RecipientEvidence {
        shop: Some(RecipientShop::Desire {
            planned: "自恋".into(),
        }),
        desire_title: Some("臣服吧".into()),
        ..Default::default()
    };
    let decide = |state: &mut RecipientState, at, view: &RecipientEvidence| {
        state
            .decide(
                &context(PageId::CardRecipient, 2, at),
                &cfg,
                view,
                &ledger,
                Some(TransactionId(1)),
            )
            .unwrap()
    };
    assert_eq!(
        tag(&decide(&mut state, 100, &view)),
        Some(ActionTag::SkipReward)
    );
    view.desire_title = Some("自恋".into());
    assert_eq!(
        tag(&decide(&mut state, 150, &view)),
        Some(ActionTag::SelectCard)
    );
    view.selected[1] = Some(true);
    view.paid_ready = Some(true);
    let confirm = decide(&mut state, 650, &view);
    assert_eq!(tag(&confirm), Some(ActionTag::PaidRewardConfirm));
    assert!(confirm.commit.desire_purchase);
}
