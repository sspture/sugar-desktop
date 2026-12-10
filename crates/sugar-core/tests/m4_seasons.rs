use std::path::Path;
use sugar_core::{
    BoardFingerprint, EventQuotas, FrameSnapshot, GearSlot, GoalActor, GoalConfig, GoalFact,
    GoalKind, GoalLedger, GoalReceipt, GoalSection, GoalTarget, InputCommand, MarkKind, PageId,
    PageVisit, RuleContext, RuleDecision, TransactionId,
    reward_flow::RewardPlan,
    route_handlers::{RouteConfig, RouteObservation},
    route_map::{RouteReward, S3RewardPriority},
    season_s1::{ExpandedBoard, S1},
    season_s3::{S3Stage, default_order},
    season_s4::{DesireCard, DesireKind, DesireStage, DesireTarget, reflected_ordinal},
    season_s5::{BossId, BossPreference},
    seasons::{Season, SeasonConfig, SeasonEvidence, SeasonState},
};

fn ledger(targets: Vec<GoalTarget>, linked_s3: bool) -> GoalLedger {
    GoalLedger::new(GoalConfig {
        actor: GoalActor::Middle,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3,
        targets,
        quotas: EventQuotas::default(),
    })
}
fn context(page: PageId, sequence: u64, at: u64) -> RuleContext {
    RuleContext {
        frame: FrameSnapshot::known(sequence, page),
        visit: PageVisit(1),
        now_ms: at,
        has_suspended: false,
    }
}
fn set() -> (SeasonConfig, SeasonEvidence) {
    (
        SeasonConfig {
            farming: true,
            ..SeasonConfig::default()
        },
        SeasonEvidence::default(),
    )
}
fn output(
    trace: &mut Vec<String>,
    case: &str,
    step: impl std::fmt::Display,
    value: impl std::fmt::Display,
) {
    trace.push(format!("{case}\t{step}\t{value}"));
}
fn action(trace: &mut Vec<String>, case: &str, step: usize, plan: Option<RewardPlan>) {
    let value = match plan.as_ref().map(RewardPlan::decision) {
        None | Some(RuleDecision::Idle) => "idle".into(),
        Some(RuleDecision::Offer(action)) => match action.input_command() {
            InputCommand::Tap(point) => format!("{},{}", point.0[0], point.0[1]),
            input => panic!("unexpected {input:?}"),
        },
        other => panic!("unexpected {other:?}"),
    };
    output(trace, case, step, value);
}
fn s1(trace: &mut Vec<String>) {
    let mut map = ExpandedBoard {
        start: Some((0, 2)),
        entrances: [(2, 4)].into(),
        links: [((0, 2), [(1, 2)].into()), ((1, 2), [(2, 2)].into())].into(),
        ..ExpandedBoard::default()
    };
    for index in 0..2 {
        if index == 1 {
            map.links.get_mut(&(1, 2)).unwrap().insert((2, 4));
        }
        output(
            trace,
            "s1-path",
            index,
            map.path()
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    let (mut cfg, mut view) = set();
    cfg.season = Season::S1;
    cfg.s1.taboo_target = Some("card_ta_00007".into());
    cfg.s1.copies = 2;
    view.s1.route_origin = Some((4, 1));
    view.s1.preview_control = Some(true);
    let mut state = SeasonState::default();
    let empty = ledger(Vec::new(), false);
    let start = context(PageId::Route, 1, 0);
    state.observe(&start, &cfg, &view);
    action(
        trace,
        "s1-scan",
        0,
        state.decide(&start, &cfg, &view, &empty, None),
    );
    view.s1.expanded_controls_verified = true;
    for (index, at) in [400, 550, 6100].into_iter().enumerate() {
        let input = context(PageId::ExpandedMap, index as u64 + 2, at);
        state.observe(&input, &cfg, &view);
        action(
            trace,
            "s1-scan",
            index + 1,
            state.decide(&input, &cfg, &view, &empty, None),
        );
    }
    let mut goals = ledger(
        vec![GoalTarget::collection(
            GoalKind::Taboo,
            "card_ta_00007",
            vec!["card_ta_00007".into()],
            2,
            false,
        )],
        false,
    );
    for remaining in [2, 1, 0] {
        if remaining < 2 {
            let _ = goals.receive(GoalReceipt {
                id: format!("taboo{remaining}").into(),
                confirmed: true,
                actor: Some(GoalActor::Middle),
                fact: GoalFact::Taboo("card_ta_00007".into()),
            });
        }
        output(
            trace,
            "s1-taboo-copy",
            remaining,
            u8::from(S1::can_copy(&cfg.s1, &goals, "uk_400_s01_17a_s3")),
        );
    }
}
fn s3(trace: &mut Vec<String>) {
    let stages = [
        S3Stage::PrepareOctopus,
        S3Stage::HuntOctopus,
        S3Stage::ShopAndHunt,
        S3Stage::Engraving,
        S3Stage::Mask,
        S3Stage::Finish,
    ];
    for (index, (stage, missing, useful)) in stages
        .into_iter()
        .flat_map(|stage| {
            [false, true].into_iter().flat_map(move |missing| {
                [false, true]
                    .into_iter()
                    .map(move |useful| (stage, missing, useful))
            })
        })
        .enumerate()
    {
        let order = default_order(stage, missing, useful)
            .iter()
            .map(|kind| (*kind as u8).to_string())
            .collect::<Vec<_>>();
        output(trace, "s3-stage-order", index, order.join(","));
    }
    let (mut cfg, mut ev) = set();
    cfg.season = Season::S3;
    let mut goals = ledger(
        vec![
            GoalTarget::strict_marks(
                MarkKind::Equipment,
                "刻印",
                vec!["生成增伤".into(), "生成增伤".into()],
                vec!["推迟增伤".into()],
            )
            .unwrap(),
        ],
        true,
    );
    let mut state = SeasonState::default();
    for index in 0..3 {
        ev.s3.progress_known = index > 0;
        if index == 2 {
            let _ = goals.receive(GoalReceipt {
                id: "strict".into(),
                confirmed: true,
                actor: Some(GoalActor::Middle),
                fact: GoalFact::Engraving {
                    slot: GearSlot::Armor,
                    name: "生成增伤".into(),
                    in_place: true,
                },
            });
        }
        let result = state.s3.gate(&cfg, &ev, &goals, false).unwrap();
        output(
            trace,
            "s3-floor-gate",
            index,
            format!("{result:?}").to_ascii_lowercase(),
        );
    }
    let goals = ledger(
        vec![GoalTarget::collection(
            GoalKind::Mask,
            "mask",
            vec!["x".into()],
            1,
            false,
        )],
        true,
    );
    let emit = |trace: &mut Vec<String>, index, state: &SeasonState| {
        output(
            trace,
            "s3-services",
            index,
            format!(
                "{},{}",
                u8::from(state.s3.removal_allowed(&cfg, &goals)),
                u8::from(state.s3.meditation_allowed(&cfg, &goals))
            ),
        )
    };
    emit(trace, 0, &state);
    let mut rules = RouteConfig::default();
    let mut route = RouteObservation::default();
    for (sequence, page) in [
        (1, PageId::EquipmentOffer),
        (2, PageId::Route),
        (3, PageId::EquipmentOffer),
        (4, PageId::Route),
    ] {
        ev.s3.waypoint_started = (page == PageId::EquipmentOffer).then_some(sequence);
        ev.s3.waypoint_reward_verified = (page == PageId::EquipmentOffer).then_some(true);
        let ctx = context(page, sequence, sequence * 700);
        state.observe(&ctx, &cfg, &ev);
        state.configure_route(&ctx, &cfg, &ev, &goals, &mut rules, &mut route);
    }
    emit(trace, 1, &state);
    for (sequence, page) in [(5, PageId::Shop), (6, PageId::Safety)] {
        state.observe(&context(page, sequence, sequence * 700), &cfg, &ev);
    }
    emit(trace, 2, &state);
    let mask = RouteReward {
        mask_body: true,
        ..RouteReward::default()
    };
    let cases = [
        (mask, false, 64.0),
        (mask, false, 8_f64.powi(11)),
        (
            RouteReward {
                light_engraving: true,
                ..mask
            },
            true,
            64.0,
        ),
        (
            RouteReward {
                dark_engraving: true,
                ..RouteReward::default()
            },
            true,
            64.0,
        ),
        (
            RouteReward {
                equipment: true,
                ..RouteReward::default()
            },
            true,
            64.0,
        ),
        (
            RouteReward {
                mask_only: true,
                ..RouteReward::default()
            },
            true,
            64.0,
        ),
        (mask, true, 64.0),
        (
            RouteReward {
                mask_engraving: true,
                ..mask
            },
            false,
            64.0,
        ),
    ];
    for (index, (badge, strict, base)) in cases.into_iter().enumerate() {
        let policy = S3RewardPriority {
            mask_needed: true,
            mask_first: !strict,
            gear_needed: true,
            light_needed: true,
            dark_needed: true,
            ..S3RewardPriority::default()
        };
        output(
            trace,
            "s3-reward-badge",
            index,
            format!("{:.8}", policy.bonus(badge, base)),
        );
    }
}
fn desire_card(kind: DesireKind) -> DesireCard {
    DesireCard {
        kind: Some(kind),
        title: Some(BoardFingerprint(10)),
        ..DesireCard::default()
    }
}
fn s4(trace: &mut Vec<String>) {
    use DesireKind::*;
    for (index, (kinds, offer)) in [
        (vec![Survival], Some(Survival)),
        (vec![Control], Some(Survival)),
        (vec![Survival], Some(Control)),
        (vec![], None),
    ]
    .into_iter()
    .enumerate()
    {
        output(
            trace,
            "s4-reflected",
            index,
            reflected_ordinal(&kinds, offer).map_or("None".into(), |v| v.to_string()),
        );
    }
    let (mut cfg, mut ev) = set();
    cfg.season = Season::S4;
    cfg.s4.actor = Some(GoalActor::Middle);
    cfg.s4.target = DesireTarget::Types(vec![Possession]);
    let goals = ledger(Vec::new(), false);
    let mut state = SeasonState::default();
    ev.s4.actor_available = [Some(false), Some(true), Some(false)];
    ev.s4.actor_selected = [Some(false); 3];
    ev.s4.confirm_ready = Some(true);
    ev.s4.stage = Some(DesireStage::Offer);
    ev.s4.cards[0] = Some(desire_card(Possession));
    for (index, at) in [1000, 1500, 1700, 2200, 2500].into_iter().enumerate() {
        match index {
            1 => ev.s4.actor_selected[1] = Some(true),
            2 => {
                ev.s4.stage = Some(DesireStage::Inherit);
                ev.s4.cards = [
                    Some(desire_card(Control)),
                    Some(desire_card(Possession)),
                    None,
                ];
            }
            3 => ev.s4.highlighted = [Some(false), Some(true), None],
            4 => {
                ev.s4.stage = Some(DesireStage::Receipt);
                ev.s4.close_ready = true;
                ev.s4.receipt = Some(DesireCard {
                    level: Some(3),
                    ..desire_card(Possession)
                });
            }
            _ => {}
        }
        let ctx = context(PageId::DesireReward, index as u64 + 1, at);
        state.observe(&ctx, &cfg, &ev);
        action(
            trace,
            "s4-award",
            index,
            state.decide(&ctx, &cfg, &ev, &goals, Some(TransactionId(1))),
        );
    }
    output(trace, "s4-goal", 0, state.s4.targets(&cfg.s4.target).len());
    let mut state = SeasonState::default();
    ev.s4.stage = Some(DesireStage::Manifest);
    ev.s4.cards = [
        Some(desire_card(Control)),
        Some(desire_card(Possession)),
        Some(desire_card(Control)),
    ];
    ev.s4.highlighted = [Some(false), Some(true), Some(false)];
    for (index, at) in [3000, 3000, 3500].into_iter().enumerate() {
        let ctx = context(PageId::DesireReward, index as u64 + 1, at);
        state.observe(&ctx, &cfg, &ev);
        action(
            trace,
            "s4-manifest",
            index,
            state.decide(&ctx, &cfg, &ev, &goals, None),
        );
    }
}
fn s5(trace: &mut Vec<String>) {
    let (mut cfg, mut ev) = set();
    cfg.season = Season::S5;
    cfg.s5.boss = BossPreference::Named(BossId::Valteloti);
    let known = [Some(BossId::JudgmentSeraph), Some(BossId::Valteloti)];
    let mut state = SeasonState::default();
    let goals = ledger(Vec::new(), false);
    for (index, (at, selected, bosses)) in [
        (0, 0, known),
        (500, 1, known),
        (1000, 1, [None; 2]),
        (3999, 1, [None; 2]),
        (4000, 1, [None; 2]),
        (4500, 0, [None; 2]),
    ]
    .into_iter()
    .enumerate()
    {
        ev.s5.bosses = bosses;
        ev.s5.boss_ready = Some(true);
        ev.s5.boss_selected = Some(selected);
        let ctx = context(PageId::BossChoice, index as u64 + 1, at);
        state.observe(&ctx, &cfg, &ev);
        let plan = state.decide(&ctx, &cfg, &ev, &goals, None);
        if index >= 4 {
            assert!(
                matches!(plan.as_ref().map(RewardPlan::decision), Some(RuleDecision::Offer(spec))
                if spec.policy().effect == sugar_core::EffectKind::IdempotentNav)
            );
        }
        action(trace, "s5-boss", index, plan);
    }
    cfg.s5.boss = BossPreference::Auto;
    let mut state = SeasonState::default();
    ev.s5.bosses = known;
    ev.s5.boss_ready = Some(false);
    ev.s5.boss_selected = None;
    let ctx = context(PageId::BossChoice, 1, 0);
    state.observe(&ctx, &cfg, &ev);
    action(
        trace,
        "s5-boss-auto",
        0,
        state.decide(&ctx, &cfg, &ev, &goals, None),
    );
}

#[test]
#[ignore = "uses pinned Python and locally cached archive dependencies"]
fn matches_pinned_season_decisions() {
    let mut trace = Vec::new();
    s1(&mut trace);
    s3(&mut trace);
    s4(&mut trace);
    s5(&mut trace);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let program = std::env::var_os("SUGAR_M3_PYTHON").unwrap_or_else(|| "python".into());
    let oracle = std::process::Command::new(program)
        .args(["-B", "-X", "utf8", "tools/m4_seasons_truth.py"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        oracle.status.success(),
        "{}",
        String::from_utf8_lossy(&oracle.stderr)
    );
    let python = String::from_utf8(oracle.stdout).unwrap();
    assert_eq!(trace.len(), python.lines().count());
    for (actual, expected) in trace.iter().zip(python.lines()) {
        assert_eq!(actual, expected);
    }
}

#[test]
fn paid_desire_preserves_inheritance_scope_and_requires_observed_attributes() {
    use DesireKind::{Explore, Possession, Survival};
    use sugar_core::{
        ActionTag,
        desire_shop::{DesireShopEvidence, DesireShopState},
    };
    let target = DesireTarget::Composition {
        name: "黄金之巢".into(),
        attributes: vec![Possession, Explore],
        base_first: true,
    };
    let mut shop = DesireShopState::default();
    shop.begin("黄金之巢".into());
    let mut ev = SeasonEvidence::default();
    ev.s4.stage = Some(DesireStage::Inherit);
    ev.s4.cards[0] = Some(DesireCard {
        name: Some("黄金之巢".into()),
        kind: Some(Possession),
        level: Some(2),
        attributes: vec![Possession, Survival],
        ..DesireCard::default()
    });
    let offer = |state: &mut DesireShopState, at, sequence, evidence: &SeasonEvidence| {
        let fallback = DesireShopEvidence::default();
        state
            .decide_with_season(
                &context(PageId::DesireReward, sequence, at),
                &fallback,
                Some(TransactionId(7)),
                Some((&evidence.s4, &target, true)),
            )
            .unwrap()
    };
    assert_eq!(offer(&mut shop, 0, 1, &ev).decision(), &RuleDecision::Idle);
    ev.s4.cards[1] = Some(DesireCard {
        name: Some("黄金之巢".into()),
        kind: Some(Possession),
        level: Some(2),
        attributes: vec![Possession, Explore],
        ..DesireCard::default()
    });
    let plan = offer(&mut shop, 500, 2, &ev);
    let RuleDecision::Offer(spec) = plan.decision() else {
        panic!("wanted inheritance option");
    };
    assert_eq!(spec.input_command(), &InputCommand::Tap([883, 369].into()));
    ev.s4.confirm_ready = Some(true);
    ev.s4.highlighted = [Some(true), Some(false), None];
    assert_eq!(
        offer(&mut shop, 1000, 3, &ev).decision(),
        &RuleDecision::Idle
    );
    ev.s4.highlighted = [Some(false), Some(true), None];
    let plan = offer(&mut shop, 1500, 4, &ev);
    assert_eq!(
        plan.decision().clone(),
        RuleDecision::Offer(
            sugar_core::ActionSpec::input(
                ActionTag::DesireConfirm,
                [1130, 669],
                sugar_core::Completion::Advanced
            )
            .unwrap()
        )
    );
    ev.s4.stage = Some(DesireStage::Receipt);
    ev.s4.close_ready = true;
    ev.s4.receipt = ev.s4.cards[1].clone();
    let action = offer(&mut shop, 2000, 5, &ev);
    assert!(
        matches!(action.decision(),RuleDecision::Offer(spec) if spec.tag()==ActionTag::DesireReceiptClose)
    );
    assert_eq!(shop.verified_card(), ev.s4.receipt.as_ref());
    shop.clear();
    assert!(shop.verified_card().is_none());
}

#[test]
fn free_desire_refresh_waits_for_a_changed_counter_and_new_card_frame() {
    use sugar_core::season_s4::DesireRefresh;
    let (mut cfg, mut ev) = set();
    cfg.season = Season::S4;
    cfg.s4.actor = Some(GoalActor::Middle);
    cfg.s4.target = DesireTarget::Types(vec![DesireKind::Possession]);
    ev.s4.stage = Some(DesireStage::Offer);
    ev.s4.cards[0] = Some(desire_card(DesireKind::Control));
    ev.s4.skip_ready = true;
    ev.s4.refresh[0] = DesireRefresh {
        available: Some(true),
        counter: Some(BoardFingerprint(3)),
        suffix_verified: true,
    };
    let mut state = SeasonState::default();
    let goals = ledger(Vec::new(), false);
    let mut trace = Vec::new();
    for (idx, at) in [0, 599, 600, 1000, 1350, 1360].into_iter().enumerate() {
        if idx == 2 {
            ev.s4.refresh[0].counter = Some(BoardFingerprint(2));
        }
        if idx == 5 {
            ev.s4.cards[0].as_mut().unwrap().title = Some(BoardFingerprint(20));
        }
        let ctx = context(PageId::DesireReward, idx as u64 + 1, at);
        state.observe(&ctx, &cfg, &ev);
        action(
            &mut trace,
            "refresh",
            idx,
            state.decide(&ctx, &cfg, &ev, &goals, None),
        );
    }
    assert_eq!(trace[0], "refresh\t0\t660,670");
    assert_eq!(
        trace[1..4],
        ["refresh\t1\tidle", "refresh\t2\tidle", "refresh\t3\tidle"]
    );
    // On a normal profile, the confirmed decrement can release a still-similar title after 750 ms.
    assert_eq!(trace[4], "refresh\t4\t660,670");
    assert_eq!(trace[5], "refresh\t5\tidle");
}
