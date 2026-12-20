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
fn s3_frame(
    state: &mut SeasonState,
    goals: &GoalLedger,
    page: PageId,
    at: u64,
    ev: &SeasonEvidence,
) {
    let cfg = SeasonConfig {
        season: Season::S3,
        farming: true,
        ..Default::default()
    };
    let ctx = context(page, at, at);
    state.observe(&ctx, &cfg, ev);
    state.configure_route(
        &ctx,
        &cfg,
        ev,
        goals,
        &mut RouteConfig::default(),
        &mut RouteObservation::default(),
    );
}

#[test]
fn s3_pause_requires_verified_mandatory_goals() {
    let (mut cfg, mut ev) = set();
    cfg.season = Season::S3;
    cfg.s3.pause_after_qualified = true;
    ev.s3.progress_known = true;
    let ctx = context(PageId::Route, 1, 0);
    let mut state = SeasonState::default();
    let mut goals = ledger(
        vec![GoalTarget::collection(
            GoalKind::Mask,
            "面具",
            vec!["面具".into()],
            1,
            true,
        )],
        true,
    );
    assert!(
        goals
            .receive(GoalReceipt {
                id: "mask".into(),
                confirmed: true,
                actor: Some(GoalActor::Middle),
                fact: GoalFact::Mask("面具".into())
            })
            .unwrap()
    );
    goals.set_mask_progress_unknown(true);
    assert_eq!(goals.status(), sugar_core::GoalStatus::Unverified);
    assert!(state.decide(&ctx, &cfg, &ev, &goals, None).is_none());
    goals.set_mask_progress_unknown(false);
    assert!(matches!(
        state
            .decide(&ctx, &cfg, &ev, &goals, None)
            .as_ref()
            .map(RewardPlan::decision),
        Some(RuleDecision::Hold(sugar_core::PauseReason::S3Qualified))
    ));
    assert!(state.decide(&ctx, &cfg, &ev, &goals, None).is_none());
}

fn s3_marks(count: usize) -> GoalTarget {
    GoalTarget::strict_marks(
        MarkKind::Equipment,
        "刻印",
        vec!["生成增伤".into(); count],
        vec![],
    )
    .unwrap()
}

#[test]
fn a02_waypoint_late_progress_does_not_spend_the_gate_or_double_count_a_reward() {
    let cfg = SeasonConfig {
        season: Season::S3,
        farming: true,
        ..Default::default()
    };
    for first in [0, 1, 3] {
        for second in [0, 1, 3] {
            for pass in [false, true] {
                let mut state = SeasonState::default();
                let mut goals = ledger(vec![s3_marks(2)], true);
                for (visit, delay) in [(1, first), (2, second)] {
                    let t = visit * 5000;
                    let mut ev = SeasonEvidence::default();
                    ev.s3.waypoint_started = Some(visit);
                    ev.s3.waypoint_reward_verified = Some(true);
                    for (ms, page) in [
                        (0, PageId::EquipmentOffer),
                        (100, PageId::Notice),
                        (200, PageId::EquipmentOffer),
                    ] {
                        s3_frame(&mut state, &goals, page, t + ms, &ev);
                    }
                    ev.s3.waypoint_started = None;
                    ev.s3.waypoint_reward_verified = None;
                    for i in 0..delay {
                        s3_frame(&mut state, &goals, PageId::Route, t + 300 + i * 400, &ev);
                        assert!(!state.s3.abort_ready() && !state.s3.second_waypoint_cleared());
                    }
                    if visit == 2 && pass {
                        goals
                            .receive(GoalReceipt {
                                id: "late".into(),
                                confirmed: true,
                                actor: Some(GoalActor::Middle),
                                fact: GoalFact::Engraving {
                                    slot: GearSlot::Armor,
                                    name: "生成增伤".into(),
                                    in_place: true,
                                },
                            })
                            .unwrap();
                    }
                    ev.s3.progress_known = true;
                    s3_frame(
                        &mut state,
                        &goals,
                        PageId::Route,
                        t + 300 + delay * 400,
                        &ev,
                    );
                    assert_eq!(
                        state.s3.abort_ready(),
                        visit == 2 && !pass,
                        "delays {first}/{second}, visit {visit}"
                    );
                    assert_eq!(state.s3.removal_allowed(&cfg, &goals), visit == 2 && pass);
                }
                let mut ev = SeasonEvidence::default();
                ev.s3.progress_known = true;
                s3_frame(&mut state, &goals, PageId::Shop, 13000, &ev);
                s3_frame(&mut state, &goals, PageId::Safety, 14000, &ev);
                assert_eq!(state.s3.meditation_allowed(&cfg, &goals), pass);
            }
        }
    }
}

#[test]
fn a02_delayed_waypoint_reward_respects_worn_octopus_exception() {
    for echo in [PageId::Route, PageId::Safety] {
        delayed_waypoint_with_octopus(echo);
    }
}

fn delayed_waypoint_with_octopus(echo: PageId) {
    use sugar_core::season_s3::S3ServiceTiming;
    let (mut cfg, _) = set();
    cfg.season = Season::S3;
    cfg.s3.removal = S3ServiceTiming::AfterSecondWaypoint;
    cfg.s3.meditation = S3ServiceTiming::AfterSecondWaypoint;
    let mut goals = ledger(
        vec![
            s3_marks(3),
            GoalTarget::collection(
                GoalKind::Gear(GearSlot::Weapon),
                "章鱼",
                vec!["乱世之触".into()],
                1,
                true,
            ),
        ],
        true,
    );
    let mut state = SeasonState::default();
    let mut ev = SeasonEvidence::default();
    ev.s3.progress_known = true;
    for visit in [1, 2] {
        ev.s3.waypoint_started = Some(visit);
        ev.s3.waypoint_reward_verified = Some(visit == 1);
        s3_frame(&mut state, &goals, PageId::Story, visit * 1000, &ev);
        ev.s3.waypoint_started = None;
        ev.s3.waypoint_reward_verified = None;
        s3_frame(&mut state, &goals, echo, visit * 1000 + 200, &ev);
    }
    assert!(!state.s3.abort_ready());
    assert!(!state.s3.removal_allowed(&cfg, &goals));
    for (id, fact) in [
        (
            "gear",
            GoalFact::WornEquipment {
                slot: GearSlot::Weapon,
                name: "乱世之触".into(),
                quality: None,
                unknown: false,
            },
        ),
        (
            "mark",
            GoalFact::Engraving {
                slot: GearSlot::Armor,
                name: "生成增伤".into(),
                in_place: true,
            },
        ),
    ] {
        goals
            .receive(GoalReceipt {
                id: id.into(),
                confirmed: true,
                actor: Some(GoalActor::Middle),
                fact,
            })
            .unwrap();
    }
    // Once the gate flashed up the event no longer repeats its visit id.
    s3_frame(&mut state, &goals, PageId::Notice, 2400, &ev);
    s3_frame(&mut state, &goals, PageId::EquipmentOffer, 2500, &ev);
    ev.s3.waypoint_started = Some(2);
    ev.s3.waypoint_reward_verified = Some(false);
    s3_frame(&mut state, &goals, echo, 2900, &ev);
    assert!(
        state.s3.second_waypoint_cleared() && !state.s3.abort_ready(),
        "{echo:?}"
    );
    assert!(state.s3.removal_allowed(&cfg, &goals));
    assert!(!state.s3.meditation_allowed(&cfg, &goals));
    s3_frame(&mut state, &goals, PageId::Shop, 3100, &ev);
    s3_frame(&mut state, &goals, PageId::Safety, 3300, &ev);
    assert!(state.s3.meditation_allowed(&cfg, &goals));
}

#[test]
fn a02_no_waypoint_credit_for_stale_visits_paid_equipment_or_late_frames() {
    for echo in [PageId::Route, PageId::Safety] {
        unowned_or_late_reward(echo);
    }
}

fn unowned_or_late_reward(echo: PageId) {
    let goals = ledger(vec![s3_marks(2)], true);
    for (visit, at, subtype) in [(Some(1), 400, 0), (None, 400, 1), (None, 2300, 0)] {
        let mut state = SeasonState::default();
        let mut ev = SeasonEvidence::default();
        ev.s3.progress_known = true;
        for id in [1, 2] {
            ev.s3.waypoint_started = Some(id);
            ev.s3.waypoint_reward_verified = Some(false);
            s3_frame(&mut state, &goals, PageId::Story, id * 100, &ev);
        }
        ev.s3.waypoint_started = None;
        s3_frame(&mut state, &goals, echo, 300, &ev);
        let mut ctx = context(PageId::EquipmentRecipient, at, at);
        ctx.frame.subtype = Some(subtype);
        ev.s3.waypoint_started = visit;
        ev.s3.waypoint_reward_verified = visit.map(|_| true);
        state.observe(
            &ctx,
            &SeasonConfig {
                season: Season::S3,
                farming: true,
                ..Default::default()
            },
            &ev,
        );
        ev.s3.waypoint_started = None;
        ev.s3.waypoint_reward_verified = None;
        s3_frame(&mut state, &goals, echo, 2500, &ev);
        assert!(!state.s3.abort_ready() && !state.s3.second_waypoint_cleared());
    }
}

#[test]
fn a02_end_shop_can_supply_the_missing_mark_and_does_not_rejudge_after_return() {
    let mut goals = ledger(vec![s3_marks(2)], true);
    let mut state = SeasonState::default();
    let mut ev = SeasonEvidence::default();
    ev.s3.floor1_end_shop = true;
    ev.s3.legal_shop_target = true;
    ev.s3.progress_known = true;
    s3_frame(&mut state, &goals, PageId::Shop, 100, &ev);
    assert!(!state.s3.abort_ready());
    ev.s3.floor1_end_shop = false;
    goals.set_progress_unknown(true);
    s3_frame(&mut state, &goals, PageId::Safety, 300, &ev);
    s3_frame(&mut state, &goals, PageId::Notice, 600, &ev);
    goals
        .receive(GoalReceipt {
            id: "shop".into(),
            confirmed: true,
            actor: Some(GoalActor::Middle),
            fact: GoalFact::Engraving {
                slot: GearSlot::Armor,
                name: "生成增伤".into(),
                in_place: true,
            },
        })
        .unwrap();
    goals.set_progress_unknown(false);
    s3_frame(&mut state, &goals, PageId::Safety, 900, &ev);
    assert!(!state.s3.abort_ready());
    let without_mark = ledger(vec![s3_marks(2)], true);
    s3_frame(&mut state, &without_mark, PageId::Route, 1500, &ev);
    assert!(!state.s3.abort_ready());
}

fn desire_card(kind: DesireKind) -> DesireCard {
    DesireCard {
        kind: Some(kind),
        title: Some(BoardFingerprint(10)),
        ..DesireCard::default()
    }
}
#[test]
fn s4_type_preference_stops_at_level_three_without_creating_a_card_goal() {
    s4(&mut Vec::new());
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
    assert!(state.s4.targets(&cfg.s4.target).is_empty());
    assert!(goals.item(sugar_core::GoalKind::Desire).is_none());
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
#[test]
fn f01_only_the_entered_season_can_use_the_saved_boss_preference() {
    use sugar_core::{
        ActionTag, EngineConfig, EngineStep,
        codex_entry::CodexDetails,
        round::{Round, RoundConfig, RoundObservation},
    };
    let mut cfg = RoundConfig::default();
    cfg.season.season = Season::S5;
    cfg.season.event_season = Season::S5;
    cfg.season.s5.boss = BossPreference::Named(BossId::Valteloti);
    cfg.neutral_season = Some(5);
    let goals = ledger(vec![], false);
    let mut round = Round::new(EngineConfig::default(), cfg.clone(), goals.clone(), 0);
    let mut view = RoundObservation::default();
    view.season.s5.bosses = [Some(BossId::JudgmentSeraph), Some(BossId::Valteloti)];
    view.season.s5.boss_selected = Some(0);
    view.season.s5.boss_ready = Some(true);
    for (index, element) in [Some(5), Some(0), Some(1), Some(3), Some(4), None]
        .into_iter()
        .enumerate()
    {
        let at = index as u64 * 2000;
        round.restart_with_config(at, EngineConfig::default(), cfg.clone(), goals.clone());
        round.config.entered_codex = Some(CodexDetails {
            element,
            ..Default::default()
        });
        let frame = |n| FrameSnapshot::known(at + n, PageId::BossChoice);
        round.on_frame(at + 100, frame(1), &view);
        let decision = round.on_frame(at + 450, frame(2), &view);
        assert_eq!(
            matches!(decision.engine, EngineStep::Act(ref intent) if intent.action == ActionTag::BossSelect),
            element.unwrap_or(5) == 5,
            "element={element:?} {:?}",
            decision.engine
        );
    }
}

#[test]
fn f01_s1_event_pack_survives_regular_maps_and_resets_between_runs() {
    let (mut cfg, mut ev) = set();
    cfg.s1.taboo_target = Some("card_ta_00007".into());
    ev.s1.route_origin = Some((4, 1));
    ev.s1.preview_control = Some(true);
    let mut state = SeasonState::default();
    let goals = ledger(Vec::new(), false);
    for (n, season, event_season, expected) in [
        (1, Season::Unspecified, Season::Unspecified, false),
        (2, Season::Unspecified, Season::S1, true),
        (3, Season::Unspecified, Season::S1, false),
        (4, Season::Unspecified, Season::Unspecified, false),
        (5, Season::Unspecified, Season::S1, true),
        (6, Season::S1, Season::S1, true),
    ] {
        cfg.season = season;
        cfg.event_season = event_season;
        let ctx = context(PageId::Route, n, n * 1000);
        state.observe(&ctx, &cfg, &ev);
        let plan = state.decide(&ctx, &cfg, &ev, &goals, None);
        assert_eq!(plan.is_some(), expected, "step {n}");
    }
}

#[test]
fn f01_desire_completion_is_local_to_one_run_but_visible_receipts_still_close() {
    let (mut cfg, mut ev) = set();
    cfg.season = Season::S4;
    cfg.s4.target = DesireTarget::Named {
        name: "战后分析".into(),
        kind: DesireKind::Control,
    };
    let mut state = SeasonState::default();
    let goals = ledger(Vec::new(), false);
    ev.s4.receipt = Some(DesireCard {
        name: Some("战后分析".into()),
        level: Some(3),
        ..desire_card(DesireKind::Control)
    });
    ev.s4.stage = Some(DesireStage::Receipt);
    ev.s4.close_ready = true;
    state.observe(&context(PageId::Route, 1, 0), &cfg, &ev);
    state.accept_paid_desire(&ev.s4, &cfg);
    assert!(state.desire_shop_target(&cfg).is_none());
    state.observe(&context(PageId::Formation, 2, 500), &cfg, &ev);
    assert!(state.desire_shop_target(&cfg).is_some());
    state.accept_paid_desire(&ev.s4, &cfg);
    assert!(state.desire_shop_target(&cfg).is_none());

    cfg.season = Season::Unspecified;
    let ctx = context(PageId::DesireReward, 3, 1000);
    state.observe(&ctx, &cfg, &ev);
    assert!(state.desire_shop_target(&cfg).is_none());
    let plan = state
        .decide(&ctx, &cfg, &ev, &goals, Some(TransactionId(1)))
        .unwrap();
    assert!(matches!(plan.decision(), RuleDecision::Offer(spec)
        if spec.tag() == sugar_core::ActionTag::DesireReceiptClose));
    cfg.season = Season::S4;
    state.observe(&context(PageId::Shop, 4, 1500), &cfg, &ev);
    assert!(state.desire_shop_target(&cfg).is_some());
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
                if spec.tag() == sugar_core::ActionTag::BossSelect
                    && spec.policy().effect == sugar_core::EffectKind::Stateful
                    && spec.policy().retry == sugar_core::RetryPolicy::Limited(1))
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

type BossNames = [Option<BossId>; 2];
type BossAction = (sugar_core::ActionTag, InputCommand);

#[test]
fn s5_child_uses_the_available_preference_independently_of_the_scene_bonus() {
    use sugar_core::{
        ActionTag, DeliveryReport, EngineConfig, EngineEvent, EngineStep, LogicalPoint,
        round::{Round, RoundConfig, RoundObservation},
        route_events::{
            EventCandidate, EventEvidence, EventIdentity, EventOption, EventReviewIssue,
            EventTextReview, SelectionProof,
        },
        season_s5::EventBonus,
    };

    for (case, preferred, available, unread, expect_slot, choice_x, choice_y, bonus_taps) in [
        ("left", Some(1), true, None, 1, 305, 575, 0),
        ("right", Some(3), true, None, 3, 975, 575, 0),
        ("disabled", Some(1), false, None, 2, 723, 664, 0),
        ("automatic", None, true, None, 2, 723, 664, 0),
        ("late badge", Some(3), true, None, 3, 975, 575, 0),
        ("ignored badge twice", Some(1), true, None, 1, 305, 575, 2),
        ("right unread", Some(1), true, Some(3), 1, 305, 575, 0),
        ("left unread", Some(3), true, Some(1), 3, 975, 575, 0),
        ("preferred unread", Some(1), true, Some(1), 2, 723, 664, 0),
        (
            "preferred disabled",
            Some(1),
            false,
            Some(3),
            2,
            723,
            664,
            0,
        ),
        (
            "automatic with unread neighbor",
            None,
            true,
            Some(3),
            2,
            723,
            664,
            0,
        ),
        ("fragment granted", Some(3), true, Some(1), 3, 975, 575, 1),
        (
            "neighbor unread after two missed taps",
            Some(1),
            true,
            Some(3),
            1,
            305,
            575,
            2,
        ),
    ] {
        let mut config = RoundConfig::default();
        config.season.season = Season::S5;
        config.season.event_season = Season::S5;
        config.season.farming = true;
        config.routes.event.enabled = true;
        if let Some(slot) = preferred {
            config.routes.event.preferred.insert(
                "uk_e04_s02_01b".into(),
                vec![format!("option{slot}").into()],
            );
        }
        let mut round = Round::new(EngineConfig::default(), config, ledger(vec![], false), 0);
        let badge_point = LogicalPoint::new(940, 320);
        let bonus = Some(if bonus_taps == 1 {
            EventBonus::Fragment(badge_point)
        } else {
            EventBonus::DivineFlash(badge_point)
        });
        let mut observation = RoundObservation {
            route: RouteObservation {
                event: EventEvidence {
                    identity: EventIdentity::Verified,
                    stage: Some("uk_e04_s02_01b".into()),
                    options: (1..=3)
                        .map(|slot| EventOption {
                            key: format!("option{slot}").into(),
                            available: Some(preferred != Some(slot) || available),
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        observation.season.s5.child_title = true;
        observation.season.s5.child_heal = true;
        observation.season.s5.child_option_available = true;
        if let Some(slot) = unread {
            let view = &mut observation.route.event;
            view.identity = EventIdentity::Unknown;
            view.require_verified_options = true;
            view.options[slot - 1] = EventOption::default();
            view.catalog_candidates = vec![EventCandidate {
                stage: view.stage.take().unwrap(),
                options: view.options.clone(),
            }];
            view.text_review = Some(EventTextReview {
                title: Some("记忆：一个孩子".into()),
                options: (1..=3)
                    .map(|index| (index != slot).then(|| format!("option{index}")))
                    .collect(),
                issue: Some(EventReviewIssue::IncompleteOptions),
            });
            view.panel_boards = (1..=3).map(|n| Some(BoardFingerprint(n))).collect();
        }
        if bonus_taps > 0 {
            observation.season.s5.event_bonus = bonus;
        }
        let mut actions = Vec::new();
        for sequence in 1..=40 {
            let at = sequence * 250;
            let frame = FrameSnapshot {
                subtype: Some(3),
                ..FrameSnapshot::known(sequence, PageId::Event)
            };
            match round.on_frame(at, frame, &observation).engine {
                EngineStep::Act(intent) => {
                    round.control(
                        at + 1,
                        EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                    );
                    actions.push((intent.action, intent.input));
                    if intent.action == ActionTag::EventChoice {
                        observation.route.event.selected = SelectionProof::Selected;
                        observation.route.event.selected_ordinal = Some(expect_slot);
                        if case == "late badge" {
                            observation.season.s5.event_bonus = bonus;
                        }
                    } else if matches!(
                        intent.action,
                        ActionTag::EventConfirm | ActionTag::EventFallbackConfirm
                    ) {
                        break;
                    } else if intent.action == ActionTag::EventBadge && bonus_taps == 1 {
                        observation.season.s5.event_bonus = None;
                    }
                }
                EngineStep::Wait(_) => {}
                other => panic!("{case} at {at}: {other:?}"),
            }
        }
        let point = |y| InputCommand::Tap(LogicalPoint::new(choice_x, y));
        let expected: Vec<_> = std::iter::repeat_n(
            (ActionTag::EventBadge, InputCommand::Tap(badge_point)),
            bonus_taps,
        )
        .chain([
            (ActionTag::EventChoice, point(choice_y)),
            (
                if unread.is_some() && choice_y == 575 {
                    ActionTag::EventFallbackConfirm
                } else {
                    ActionTag::EventConfirm
                },
                point(if choice_y == 575 { 683 } else { 664 }),
            ),
        ])
        .collect();
        assert_eq!(actions, expected, "{case}");
    }
}

#[test]
fn s5_scene_bonus_claims_before_options_and_hands_divine_flash_to_cards() {
    use sugar_core::{
        ActionTag, DeliveryReport, EngineConfig, EngineEvent, EngineStep, LogicalPoint,
        reward_cards::{CardsEvidence, DeckCard, DeckCardId, DeckEvidence},
        round::{Round, RoundConfig, RoundObservation},
        route_events::{EventEvidence, EventIdentity, EventOption, SelectionProof},
        season_s5::EventBonus,
    };
    let mut config = RoundConfig::default();
    config.season.season = Season::S5;
    config.season.event_season = Season::S5;
    config.season.farming = true;
    config.routes.event.enabled = true;
    config
        .routes
        .event
        .preferred
        .insert("stage".into(), vec!["p1".into()]);
    let mut round = Round::new(EngineConfig::default(), config, ledger(vec![], false), 0);
    let mut sequence = 0;
    let mut actions = |now, page, subtype, view: &RoundObservation| {
        sequence += 1;
        let frame = FrameSnapshot {
            subtype: Some(subtype),
            ..FrameSnapshot::known(sequence, page)
        };
        match round.on_frame(now, frame, view).engine {
            EngineStep::Act(intent) => {
                round.control(
                    now + 1,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
                Some((intent.action, intent.input))
            }
            EngineStep::Wait(_) => None,
            other => panic!("{now}: {other:?}"),
        }
    };
    let point = LogicalPoint::new(915, 400);
    let mut event = RoundObservation::default();
    event.route.event = EventEvidence {
        identity: EventIdentity::Verified,
        event_id: Some("memory-event".into()),
        stage: Some("stage".into()),
        options: ["p1", "p2", "p3"]
            .map(|id| EventOption {
                key: id.into(),
                available: Some(true),
                ..Default::default()
            })
            .to_vec(),
        ..Default::default()
    };
    event.season.s5.event_bonus = Some(EventBonus::DivineFlash(point));
    event.season.s5.child_title = true;
    event.season.s5.child_heal = true;
    event.season.s5.child_option_available = true;
    let badge = Some((ActionTag::EventBadge, InputCommand::Tap(point)));
    let first = (0..=6).find_map(|n| actions(n * 250, PageId::Event, 3, &event));
    assert_eq!(first, badge);
    for now in [1750, 2000] {
        assert_eq!(actions(now, PageId::Event, 3, &event), None);
    }
    let retry = (9..=20).find_map(|n| actions(n * 250, PageId::Event, 3, &event));
    assert_eq!(retry, badge);

    let mut flash = RoundObservation {
        cards: CardsEvidence {
            deck: Some(DeckEvidence {
                bottom: true,
                presets: vec![DeckCard {
                    id: DeckCardId {
                        row: 0,
                        column: 0,
                        preset: true,
                    },
                    pin: LogicalPoint::new(355, 93),
                    selected: Some(false),
                    title: None,
                }],
                loaded: Some(true),
                ..Default::default()
            }),
            confirm_ready: Some(false),
            ..Default::default()
        },
        ..Default::default()
    };
    let selection = (21..=32).find_map(|n| actions(n * 250, PageId::FlashList, 0, &flash));
    assert_eq!(selection.map(|a| a.0), Some(ActionTag::PresetListSelect));
    flash.cards.deck.as_mut().unwrap().presets[0].selected = Some(true);
    flash.cards.confirm_ready = Some(true);
    let confirmation = (33..=43).find_map(|n| actions(n * 250, PageId::FlashList, 0, &flash));
    assert_eq!(
        confirmation.map(|a| a.0),
        Some(ActionTag::FlashPresetConfirm)
    );

    let picked = (44..=54).find_map(|n| actions(n * 250, PageId::Event, 3, &event));
    assert_eq!(
        picked,
        Some((
            ActionTag::EventChoice,
            InputCommand::Tap(LogicalPoint::new(305, 575))
        ))
    );
    event.route.event.selected = SelectionProof::Selected;
    event.route.event.selected_ordinal = Some(1);
    let confirmed = (55..=65).find_map(|n| actions(n * 250, PageId::Event, 3, &event));
    assert_eq!(confirmed.map(|a| a.0), Some(ActionTag::EventConfirm));

    event.route.event.selected = SelectionProof::ChangedBoard;
    event.route.event.selected_ordinal = None;
    event.route.event.stage = Some("followup".into());
    event.season.s5.event_bonus = Some(EventBonus::Fragment(point));
    let followup = (66..=81).find_map(|n| actions(n * 250, PageId::Event, 3, &event));
    assert_eq!(followup, badge);
    event.season.s5.event_bonus = None;
    let heal = (82..=92).find_map(|n| actions(n * 250, PageId::Event, 3, &event));
    assert_eq!(
        heal,
        Some((
            ActionTag::EventChoice,
            InputCommand::Tap(LogicalPoint::new(723, 664))
        ))
    );
}

fn s5_boss_frames() -> impl FnMut(u64, BossNames, Option<usize>, bool) -> Option<BossAction> {
    use sugar_core::{
        DeliveryReport, EngineConfig, EngineEvent, EngineStep,
        round::{Round, RoundConfig, RoundObservation},
    };
    let mut cfg = RoundConfig::default();
    cfg.season.season = Season::S5;
    cfg.season.s5.boss = BossPreference::Named(BossId::Valteloti);
    let mut round = Round::new(EngineConfig::default(), cfg, ledger(vec![], false), 0);
    let mut view = RoundObservation::default();
    let mut seq = 0;
    move |now, bosses, selected, ready| {
        view.season.s5.bosses = bosses;
        view.season.s5.boss_selected = selected;
        view.season.s5.boss_ready = Some(ready);
        seq += 1;
        let step = round.on_frame(now, FrameSnapshot::known(seq, PageId::BossChoice), &view);
        match step.engine {
            EngineStep::Wait(_) => None,
            EngineStep::Act(intent) => {
                round.control(
                    now + 1,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
                Some((intent.action, intent.input))
            }
            other => panic!("{now}: {other:?}"),
        }
    }
}

#[test]
fn s5_late_unique_boss_overrides_the_temporary_left_choice() {
    use sugar_core::{ActionTag, LogicalPoint};
    let left = BossId::JudgmentSeraph;
    let right = BossId::Valteloti;
    for (initial, names, slot) in [
        ([None; 2], [Some(left), Some(right)], 1),
        ([Some(right); 2], [Some(left), Some(right)], 1),
        ([None; 2], [Some(right), Some(left)], 0),
        ([None; 2], [None; 2], 0),
        ([Some(right); 2], [Some(right); 2], 0),
        ([None; 2], [Some(left), None], 0),
    ] {
        let mut frame = s5_boss_frames();
        let tap = |x, y| InputCommand::Tap(LogicalPoint::new(x, y));
        for now in [0, 200, 3199] {
            assert_eq!(frame(now, initial, None, false), None);
        }
        assert_eq!(
            frame(3200, initial, None, false),
            Some((ActionTag::BossSelect, tap(463, 324)))
        );
        assert_eq!(frame(3450, names, Some(0), true), None);
        let after = frame(3700, names, Some(0), true);
        let confirm = tap(1163, 671);
        if slot == 1 {
            assert_eq!(after, Some((ActionTag::BossSelect, tap(823, 324))));
            assert_eq!(frame(3950, names, Some(1), true), None);
            assert_eq!(
                frame(4200, names, Some(1), true),
                Some((ActionTag::BossSelect, confirm))
            );
        } else {
            assert_eq!(after, Some((ActionTag::BossSelect, confirm)));
        }
    }
}

#[test]
fn s5_later_fallback_invalidates_the_previous_right_press_when_highlight_is_unreadable() {
    use sugar_core::{ActionTag, LogicalPoint};
    let mut frame = s5_boss_frames();
    let names = [Some(BossId::JudgmentSeraph), Some(BossId::Valteloti)];
    let tap = |x| InputCommand::Tap(LogicalPoint::new(x, 324));
    assert_eq!(frame(0, names, None, false), None);
    assert_eq!(
        frame(200, names, None, false),
        Some((ActionTag::BossSelect, tap(823)))
    );
    for now in [500, 750, 3749] {
        assert_eq!(frame(now, [None; 2], None, false), None);
    }
    assert_eq!(
        frame(3750, [None; 2], None, false),
        Some((ActionTag::BossSelect, tap(463)))
    );
    for now in [4000, 4250, 7249] {
        assert_eq!(frame(now, names, None, true), None);
    }
    assert_eq!(
        frame(7250, names, None, true),
        Some((ActionTag::BossSelect, tap(823)))
    );
}

#[test]
fn unreadable_boss_names_and_highlights_have_a_bounded_fallback() {
    use sugar_core::{ActionTag, LogicalPoint};
    let mut frame = s5_boss_frames();
    let mut inputs = vec![];
    for now in (0..=24000).step_by(250) {
        if let Some((tag, input)) = frame(now, [None; 2], None, true) {
            inputs.push(input);
            if tag == ActionTag::RecoveryBack {
                break;
            }
        }
    }
    let left = InputCommand::Tap(LogicalPoint::new(463, 324));
    assert_eq!(inputs, [left.clone(), left, InputCommand::Back]);
}

#[test]
fn s5_unreadable_highlight_after_reselection_cannot_confirm_or_idle_forever() {
    use sugar_core::{ActionTag, LogicalPoint};
    let mut frame = s5_boss_frames();
    let names = [Some(BossId::JudgmentSeraph), Some(BossId::Valteloti)];
    let mut actions = Vec::new();
    for now in (0..=14000).step_by(250) {
        let (names, selected) = if now <= 3250 {
            ([None; 2], None)
        } else {
            (names, None)
        };
        if let Some(action) = frame(now, names, selected, now > 3250) {
            let back = action.0 == ActionTag::RecoveryBack;
            actions.push(action);
            if back {
                break;
            }
        }
    }
    let select = |x| InputCommand::Tap(LogicalPoint::new(x, 324));
    assert_eq!(
        actions,
        [
            (ActionTag::BossSelect, select(463)),
            (ActionTag::BossSelect, select(823)),
            (ActionTag::BossSelect, select(823)),
            (ActionTag::RecoveryBack, InputCommand::Back)
        ]
    );
}

#[test]
fn s5_delivered_boss_confirmation_is_not_reopened_by_a_name_or_highlight_echo() {
    use sugar_core::{ActionTag, LogicalPoint};
    let mut frame = s5_boss_frames();
    let names = [Some(BossId::JudgmentSeraph), Some(BossId::Valteloti)];
    assert_eq!(frame(0, names, Some(1), true), None);
    assert_eq!(
        frame(250, names, Some(1), true),
        Some((
            ActionTag::BossSelect,
            InputCommand::Tap(LogicalPoint::new(1163, 671))
        ))
    );
    for now in [550, 800, 1250, 3249] {
        assert_eq!(frame(now, names, Some(0), true), None);
    }
    // A delivered confirmation that never changed pages still has a deadline.
    assert_eq!(
        frame(3250, names, Some(0), true),
        Some((
            ActionTag::BossSelect,
            InputCommand::Tap(LogicalPoint::new(823, 324))
        ))
    );
}

#[test]
fn f04_s5_event_and_route_demand_follow_current_memory_progress() {
    use sugar_core::{MemoryIdentity, route_handlers::needs_from_ledger, seasons::SeasonOption};
    let mut goals = ledger(
        vec![GoalTarget::memory(
            "单独费用",
            false,
            MemoryIdentity::AnyOf(vec!["王国".into()]),
        )],
        false,
    );
    let evaluate = |goals: &GoalLedger, workshop: bool| {
        let (mut cfg, mut ev) = set();
        cfg.season = Season::S5;
        ev.s5.workshop_event = workshop;
        ev.event = vec![
            SeasonOption {
                memory_later: true,
                ..Default::default()
            },
            SeasonOption {
                memory_direct: true,
                ..Default::default()
            },
        ];
        let mut rules = RouteConfig::default();
        rules.event.smart = true;
        let mut view = RouteObservation::default();
        view.event.options.resize_with(2, Default::default);
        for option in &mut view.event.options {
            option.available = Some(true);
        }
        SeasonState::default().configure_route(
            &context(PageId::Event, 1, 1),
            &cfg,
            &ev,
            goals,
            &mut rules,
            &mut view,
        );
        (
            needs_from_ledger(goals, &Default::default(), None)
                .memory
                .wanted,
            view.event.seasonal,
            view.event.fixed,
        )
    };
    assert_eq!(evaluate(&goals, false), (true, vec![2, 1], None));
    let mut missed = goals.clone();
    missed.mark_unavailable(GoalKind::Memory);
    assert_eq!(evaluate(&missed, true), (false, vec![], Some(2)));
    goals
        .receive(GoalReceipt {
            id: "assigned".into(),
            actor: Some(GoalActor::Middle),
            confirmed: true,
            fact: GoalFact::Memory {
                name: "单独费用".into(),
                card_name: Some("王国".into()),
            },
        })
        .unwrap();
    assert_eq!(evaluate(&goals, true), (true, vec![], Some(1)));
    goals.set_memory_upgrade_pending(false);
    assert_eq!(evaluate(&goals, true), (false, vec![], Some(2)));
}

#[test]
fn s5_auto_uses_the_verified_button_without_requiring_card_text() {
    let (mut config, mut evidence) = set();
    config.season = Season::S5;
    let goals = ledger(Vec::new(), false);
    let mut state = SeasonState::default();
    let mut trace = Vec::new();
    for (index, (now, ready)) in [(0, None), (2_999, None), (3_000, None), (3_700, Some(true))]
        .into_iter()
        .enumerate()
    {
        evidence.s5.boss_ready = ready;
        let ctx = context(PageId::BossChoice, index as u64 + 1, now);
        state.observe(&ctx, &config, &evidence);
        action(
            &mut trace,
            "s5-auto-unread",
            index,
            state.decide(&ctx, &config, &evidence, &goals, None),
        );
    }
    assert_eq!(
        trace,
        [
            "s5-auto-unread\t0\tidle",
            "s5-auto-unread\t1\tidle",
            "s5-auto-unread\t2\t463,324",
            "s5-auto-unread\t3\t1163,671"
        ]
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
fn unowned_s4_receipt_requires_both_receipt_stage_and_visible_close() {
    use sugar_core::ActionTag;

    let (mut cfg, mut ev) = set();
    cfg.season = Season::S4;
    let mut state = SeasonState::default();
    let goals = ledger(Vec::new(), false);
    for (index, (stage, close_ready, closes)) in [
        (DesireStage::Offer, true, false),
        (DesireStage::Receipt, false, false),
        (DesireStage::Receipt, true, true),
    ]
    .into_iter()
    .enumerate()
    {
        let ctx = context(PageId::DesireReward, index as u64 + 1, index as u64 * 200);
        ev.s4.stage = Some(stage);
        ev.s4.close_ready = close_ready;
        state.observe(&ctx, &cfg, &ev);
        let plan = state
            .decide(&ctx, &cfg, &ev, &goals, Some(TransactionId(1)))
            .unwrap();
        assert_eq!(
            matches!(plan.decision(), RuleDecision::Offer(spec) if spec.tag() == ActionTag::DesireReceiptClose),
            closes
        );
    }
}

#[test]
fn paid_inheritance_retries_only_the_same_unselected_pair_once_per_purchase() {
    use sugar_core::{
        ActionTag, PauseReason,
        desire_shop::{DesireShopEvidence, DesireShopStage, DesireShopState},
    };
    let mut shop = DesireShopState::default();
    let mut view = DesireShopEvidence {
        stage: Some(DesireShopStage::Inherit),
        candidates: [Some("黄金之巢".into()), Some("斩断尘缘".into())],
        highlighted: [Some(false); 2],
        confirm_ready: Some(false),
        ..Default::default()
    };
    let decide = |shop: &mut DesireShopState, at, view: &DesireShopEvidence| {
        shop.decide(&context(PageId::DesireReward, at, at), view, None)
            .unwrap()
            .into_decision()
    };
    let right = RuleDecision::Offer(
        sugar_core::ActionSpec::input(
            ActionTag::DesireActor,
            [883, 369],
            sugar_core::Completion::SamePage,
        )
        .unwrap(),
    );
    shop.begin("斩断尘缘".into());
    assert_eq!(decide(&mut shop, 100, &view), right);
    assert_eq!(decide(&mut shop, 1299, &view), RuleDecision::Idle);
    view.candidates.swap(0, 1);
    assert_eq!(decide(&mut shop, 1300, &view), RuleDecision::Idle);
    view.candidates.swap(0, 1);
    view.candidates[0] = Some("统统归我".into());
    assert_eq!(decide(&mut shop, 1400, &view), RuleDecision::Idle);
    view.candidates[0] = Some("黄金之巢".into());
    view.highlighted[0] = None;
    assert_eq!(decide(&mut shop, 1500, &view), RuleDecision::Idle);
    view.highlighted[0] = Some(false);
    assert_eq!(decide(&mut shop, 1600, &view), right);
    assert_eq!(decide(&mut shop, 2900, &view), RuleDecision::Idle);
    view.confirm_ready = Some(true);
    view.highlighted = [Some(true); 2];
    assert_eq!(decide(&mut shop, 3000, &view), RuleDecision::Idle);
    assert_eq!(
        decide(&mut shop, 4600, &DesireShopEvidence::default()),
        RuleDecision::Hold(PauseReason::ActionNeedsUser)
    );

    shop.begin("斩断尘缘".into());
    view.candidates.swap(0, 1);
    view.highlighted = [Some(false); 2];
    view.confirm_ready = Some(false);
    let left = decide(&mut shop, 4800, &view);
    assert!(
        matches!(&left, RuleDecision::Offer(spec) if spec.input_command() == &InputCommand::Tap([398, 369].into()))
    );
    assert_eq!(decide(&mut shop, 6000, &view), left);
}

#[test]
fn paid_receipt_retry_only_reuses_compatible_evidence_from_this_purchase() {
    use DesireKind::{Explore, Possession};
    use sugar_core::desire_shop::{DesireShopEvidence, DesireShopState};
    let name = "斩断尘缘";
    let target = DesireTarget::Composition {
        name: name.into(),
        attributes: vec![Possession, Possession, Possession],
        base_first: true,
    };
    let complete = DesireCard {
        name: Some(name.into()),
        kind: Some(Possession),
        level: Some(2),
        attributes: vec![Possession, Possession],
        ..Default::default()
    };
    let close = |shop: &mut DesireShopState, at, card: DesireCard| {
        let mut ev = SeasonEvidence::default();
        ev.s4.stage = Some(DesireStage::Receipt);
        ev.s4.close_ready = true;
        ev.s4.receipt = Some(card);
        shop.decide_with_season(
            &context(PageId::DesireReward, at, at),
            &DesireShopEvidence::default(),
            Some(TransactionId(at)),
            Some((&ev.s4, &target, false)),
        )
        .unwrap()
    };
    let mut shop = DesireShopState::default();
    shop.begin(name.into());
    close(&mut shop, 100, complete.clone());
    for (title, kind, level, attributes, reuse) in [
        (name, Possession, None, vec![], true),
        (name, Possession, Some(2), vec![Possession], true),
        (name, Explore, None, vec![], false),
        (name, Possession, Some(3), vec![], false),
        (name, Possession, None, vec![Explore], false),
        (name, Possession, None, vec![Possession; 3], false),
        ("黄金之巢", Possession, None, vec![], false),
    ] {
        let mut retry = shop.clone();
        let partial = DesireCard {
            name: Some(title.into()),
            kind: Some(kind),
            level,
            attributes,
            ..Default::default()
        };
        let plan = close(&mut retry, 2200, partial);
        assert_eq!(retry.verified_card() == Some(&complete), reuse);
        if reuse {
            assert!(plan.commit.assignment.is_none());
        }
    }
    shop.begin(name.into());
    let empty = DesireCard {
        name: Some(name.into()),
        ..Default::default()
    };
    close(&mut shop, 3000, empty.clone());
    let plan = close(&mut shop, 5200, empty);
    assert!(plan.commit.assignment.is_some());
    assert_ne!(shop.verified_card(), Some(&complete));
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
    // The confirmation deadline has just elapsed. A missing highlight is
    // neither a new selection nor a reason to abandon a late receipt.
    ev.s4.highlighted[1] = None;
    assert_eq!(
        offer(&mut shop, 4500, 5, &ev).decision(),
        &RuleDecision::Idle
    );
    let mut stalled = shop.clone();
    let mut changed = ev.clone();
    changed.s4.highlighted[1] = Some(true);
    changed.s4.cards[0].as_mut().unwrap().name = Some("统统归我".into());
    assert_eq!(
        offer(&mut stalled, 4750, 6, &changed).decision(),
        &RuleDecision::Idle
    );
    assert_eq!(
        offer(&mut stalled, 7499, 7, &ev).decision(),
        &RuleDecision::Idle
    );
    assert_eq!(
        offer(&mut stalled, 7500, 8, &ev).decision(),
        &RuleDecision::Hold(sugar_core::PauseReason::ActionNeedsUser)
    );
    ev.s4.stage = Some(DesireStage::Receipt);
    ev.s4.close_ready = true;
    ev.s4.receipt = ev.s4.cards[1].clone();
    let action = offer(&mut shop, 4750, 6, &ev);
    assert!(
        matches!(action.decision(),RuleDecision::Offer(spec) if spec.tag()==ActionTag::DesireReceiptClose)
    );
    assert_eq!(shop.verified_card(), ev.s4.receipt.as_ref());
    shop.clear();
    assert!(shop.verified_card().is_none());
}

fn f03_step(state: &mut SeasonState, cfg: &SeasonConfig, ev: &SeasonEvidence, at: u64) -> String {
    let ctx = context(PageId::DesireReward, at + 1, at);
    let mut trace = Vec::new();
    state.observe(&ctx, cfg, ev);
    action(
        &mut trace,
        "s4",
        0,
        state.decide(
            &ctx,
            cfg,
            ev,
            &ledger(vec![], false),
            Some(TransactionId(1)),
        ),
    );
    trace[0].split('\t').next_back().unwrap().to_owned()
}

fn f03_offer() -> (SeasonConfig, SeasonEvidence) {
    let (mut cfg, mut ev) = set();
    cfg.season = Season::S4;
    cfg.s4.actor = Some(GoalActor::Middle);
    cfg.s4.target = DesireTarget::Named {
        name: "战后分析".into(),
        kind: DesireKind::Explore,
    };
    ev.s4.actor_available = [Some(false), Some(true), Some(false)];
    ev.s4.actor_selected = ev.s4.actor_available;
    ev.s4.confirm_ready = Some(true);
    ev.s4.stage = Some(DesireStage::Offer);
    ev.s4.skip_ready = true;
    ev.s4.refresh[0].available = Some(true);
    ev.s4.cards[0] = Some(desire_card(DesireKind::Explore));
    (cfg, ev)
}

#[test]
fn s42_offer_unread_title_preserves_the_retry_budget_until_a_known_change() {
    let (mut cfg, mut ev) = f03_offer();
    cfg.s4.target = DesireTarget::Types(vec![DesireKind::Possession]);
    ev.s4.actor_selected = [Some(false); 3];
    let mut state = SeasonState::default();
    for (at, name, expected) in [
        (250, None, "800,360"),
        (500, None, "idle"),
        (750, Some("黄金之巢"), "idle"),
        (1000, None, "idle"),
        (1750, Some("黄金之巢"), "idle"),
        (3250, Some("黄金之巢"), "800,360"),
        (6000, None, "idle"),
        (6250, Some("统统归我"), "800,360"),
    ] {
        ev.s4.cards[0] = Some(DesireCard {
            name: name.map(Into::into),
            title: Some(BoardFingerprint(at)),
            ..desire_card(DesireKind::Possession)
        });
        assert_eq!(f03_step(&mut state, &cfg, &ev, at), expected, "{at}");
    }
}

#[test]
fn s42_offer_retries_the_same_actor_once_and_accepts_a_late_border() {
    let (mut cfg, mut ev) = f03_offer();
    cfg.s4.target = DesireTarget::Types(vec![DesireKind::Possession]);
    ev.s4.cards[0] = Some(DesireCard {
        name: Some("黄金之巢".into()),
        ..desire_card(DesireKind::Possession)
    });
    ev.s4.actor_selected = [Some(false); 3];
    let mut state = SeasonState::default();
    for (at, expected) in [
        (250, "800,360"),
        (3249, "idle"),
        (3250, "800,360"),
        (6249, "idle"),
    ] {
        assert_eq!(f03_step(&mut state, &cfg, &ev, at), expected);
    }
    let mut selected = ev.clone();
    selected.s4.actor_selected[1] = Some(true);
    assert_eq!(
        f03_step(&mut state.clone(), &cfg, &selected, 6250),
        "1130,669"
    );
    for at in [6250, 6500, 9250, 27500] {
        assert_eq!(f03_step(&mut state, &cfg, &ev, at), "915,669");
    }
    ev.s4.cards[0].as_mut().unwrap().name = Some("统统归我".into());
    assert_eq!(f03_step(&mut state, &cfg, &ev, 27750), "800,360");
}

#[test]
fn s4_manifest_rejections_are_local_and_only_follow_a_verified_return() {
    let (mut cfg, mut board) = f03_offer();
    cfg.s4.target = DesireTarget::Types(vec![DesireKind::Possession]);
    board.s4.stage = Some(DesireStage::Manifest);
    board.s4.cards = [
        Some(desire_card(DesireKind::Control)),
        Some(DesireCard {
            name: Some("统统归我".into()),
            ..desire_card(DesireKind::Possession)
        }),
        Some(DesireCard {
            name: Some("黄金之巢".into()),
            ..desire_card(DesireKind::Possession)
        }),
    ];
    for r in &mut board.s4.refresh {
        r.available = Some(false);
    }
    let mut offer = board.clone();
    offer.s4.stage = Some(DesireStage::Offer);
    offer.s4.actor_available = [Some(false), Some(false), Some(true)];
    offer.s4.actor_selected = offer.s4.actor_available;
    offer.s4.back_ready = true;
    let mut state = SeasonState::default();
    for (slot, at, point) in [(1, 0, "650,339"), (2, 1200, "1000,339")] {
        board.s4.highlighted = [Some(false); 3];
        assert_eq!(f03_step(&mut state, &cfg, &board, at), point);
        board.s4.highlighted[slot] = Some(true);
        assert_eq!(f03_step(&mut state, &cfg, &board, at + 200), "1130,669");
        offer.s4.cards = [board.s4.cards[slot].clone(), None, None];
        let mut no_back = offer.clone();
        no_back.s4.back_ready = false;
        assert_eq!(
            f03_step(&mut state.clone(), &cfg, &no_back, at + 400),
            "915,669"
        );
        let mut unread = offer.clone();
        unread.s4.actor_available = [None; 3];
        assert_eq!(
            f03_step(&mut state.clone(), &cfg, &unread, at + 400),
            "idle"
        );
        let mut other = offer.clone();
        other.s4.cards[0] = board.s4.cards[3 - slot].clone();
        assert_eq!(
            f03_step(&mut state.clone(), &cfg, &other, at + 400),
            "915,669"
        );
        assert_eq!(f03_step(&mut state, &cfg, &offer, at + 400), "100,669");
    }
    assert_eq!(f03_step(&mut state.clone(), &cfg, &board, 2400), "915,669");
    let mut fresh = state.clone();
    fresh.observe(
        &context(PageId::Route, 2401, 2400),
        &cfg,
        &SeasonEvidence::default(),
    );
    assert_eq!(f03_step(&mut fresh, &cfg, &board, 2600), "650,339");
    board.s4.refresh[1].available = Some(true);
    assert_eq!(f03_step(&mut state, &cfg, &board, 2500), "650,580");
    board.s4.cards[1].as_mut().unwrap().title = Some(BoardFingerprint(11));
    assert_eq!(f03_step(&mut state, &cfg, &board, 3200), "idle");
    assert_eq!(f03_step(&mut state, &cfg, &board, 3400), "650,339");
}

#[test]
fn f03_free_name_appears_after_matching_tag_before_refresh() {
    let (cfg, mut ev) = f03_offer();
    let mut state = SeasonState::default();
    assert_eq!(f03_step(&mut state, &cfg, &ev, 0), "idle");
    ev.s4.cards[0].as_mut().unwrap().name = Some("战后分析".into());
    assert_eq!(f03_step(&mut state, &cfg, &ev, 200), "1130,669");
}

#[test]
fn f03_manifest_late_name_and_failed_refresh_stay_bounded() {
    let (cfg, mut ev) = f03_offer();
    ev.s4.stage = Some(DesireStage::Manifest);
    ev.s4.cards[1..].fill(Some(desire_card(DesireKind::Control)));
    let mut state = SeasonState::default();
    assert_eq!(f03_step(&mut state, &cfg, &ev, 0), "idle");
    let mut delayed = state.clone();
    let mut clear = ev.clone();
    clear.s4.cards[0].as_mut().unwrap().name = Some("战后分析".into());
    assert_eq!(f03_step(&mut delayed, &cfg, &clear, 200), "300,339");
    assert_eq!(f03_step(&mut state, &cfg, &ev, 2001), "300,580");
    assert_eq!(f03_step(&mut state, &cfg, &ev, 2200), "idle");
    let mut taps = 0;
    for at in (2500..=17000).step_by(500) {
        if f03_step(&mut state, &cfg, &ev, at) == "300,580" {
            taps += 1;
        }
    }
    assert_eq!(taps, 1);
}

#[test]
fn f041_named_desire_uses_same_kind_donors_after_the_base_and_keeps_its_name() {
    use DesireKind::*;
    for paid in [false, true] {
        let (cfg, mut ev) = f03_offer();
        let mut state = SeasonState::default();
        let base = DesireCard {
            name: Some("战后分析".into()),
            level: Some(1),
            ..desire_card(Explore)
        };
        let donor = DesireCard {
            name: Some("感官过载".into()),
            ..desire_card(Explore)
        };
        ev.s4.cards[0] = Some(donor.clone());
        assert_ne!(f03_step(&mut state.clone(), &cfg, &ev, 0), "1130,669");
        ev.s4.cards[0] = Some(base.clone());
        if !paid {
            assert_eq!(f03_step(&mut state, &cfg, &ev, 0), "1130,669");
        }
        ev.s4.stage = Some(DesireStage::Receipt);
        ev.s4.close_ready = true;
        ev.s4.receipt = Some(base.clone());
        if paid {
            state.observe(&context(PageId::Shop, 1, 0), &cfg, &ev);
            state.accept_paid_desire(&ev.s4, &cfg);
        } else {
            assert_eq!(f03_step(&mut state, &cfg, &ev, 500), "640,675");
        }
        for level in [2, 3] {
            ev.s4.stage = Some(DesireStage::Offer);
            ev.s4.cards[0] = Some(desire_card(Control));
            ev.s4.cards[1] = None;
            let at = u64::from(level) * 2000;
            assert_ne!(f03_step(&mut state.clone(), &cfg, &ev, at), "1130,669");
            ev.s4.cards[0] = Some(donor.clone());
            assert_eq!(
                f03_step(&mut state, &cfg, &ev, at),
                "1130,669",
                "paid={paid}"
            );
            ev.s4.stage = Some(DesireStage::Inherit);
            let kept = DesireCard {
                level: Some(level),
                attributes: vec![Explore; usize::from(level)],
                ..base.clone()
            };
            let index = usize::from(level - 2);
            ev.s4.cards[index] = Some(kept.clone());
            ev.s4.cards[1 - index] = Some(DesireCard {
                level: Some(level),
                ..donor.clone()
            });
            ev.s4.highlighted = [Some(false), Some(false), None];
            ev.s4.highlighted[1 - index] = Some(true);
            assert_eq!(
                f03_step(&mut state, &cfg, &ev, at + 200),
                ["398,369", "883,369"][index]
            );
            ev.s4.highlighted.swap(0, 1);
            assert_eq!(f03_step(&mut state, &cfg, &ev, at + 500), "1130,669");
            ev.s4.stage = Some(DesireStage::Receipt);
            ev.s4.receipt = Some(kept);
            assert_eq!(f03_step(&mut state, &cfg, &ev, at + 800), "640,675");
        }
    }
}

#[test]
fn f03_second_level_does_not_confirm_the_donor_before_the_base_title() {
    use DesireKind::*;
    for base in [0, 1] {
        let (mut cfg, mut ev) = f03_offer();
        cfg.s4.target = DesireTarget::Composition {
            name: "战后分析".into(),
            attributes: vec![Explore, Control, Control],
            base_first: false,
        };
        let mut state = SeasonState::default();
        let donor = DesireCard {
            name: Some("盲目砍杀".into()),
            ..desire_card(Control)
        };
        ev.s4.cards[0] = Some(donor.clone());
        assert_eq!(f03_step(&mut state, &cfg, &ev, 0), "1130,669");
        ev.s4.stage = Some(DesireStage::Inherit);
        ev.s4.cards[1 - base] = Some(DesireCard {
            level: Some(2),
            attributes: vec![Control, Explore],
            ..donor
        });
        ev.s4.cards[base] = Some(DesireCard {
            level: Some(2),
            attributes: vec![Explore, Control],
            ..desire_card(Explore)
        });
        ev.s4.highlighted = [Some(false), Some(false), None];
        ev.s4.highlighted[1 - base] = Some(true);
        assert_eq!(f03_step(&mut state, &cfg, &ev, 200), "idle");
        assert_eq!(f03_step(&mut state, &cfg, &ev, 500), "idle");
        assert_eq!(f03_step(&mut state.clone(), &cfg, &ev, 2300), "915,669");
        ev.s4.cards[base].as_mut().unwrap().name = Some("战后分析".into());
        assert_eq!(
            f03_step(&mut state, &cfg, &ev, 600),
            ["398,369", "883,369"][base]
        );
        ev.s4.highlighted.swap(0, 1);
        assert_eq!(f03_step(&mut state, &cfg, &ev, 800), "1130,669");
        assert_eq!(f03_step(&mut state, &cfg, &ev, 1000), "idle");
    }
}

#[test]
fn f03_donors_can_start_a_combo_but_cannot_finish_it_without_the_base() {
    use DesireKind::*;
    let (mut cfg, mut ev) = f03_offer();
    cfg.s4.target = DesireTarget::Composition {
        name: "黄金之巢".into(),
        attributes: vec![Possession, Control, Control],
        base_first: false,
    };
    let mut donor = desire_card(Control);
    donor.name = Some("处决叛逆".into());
    ev.s4.cards[0] = Some(donor.clone());
    let mut first = cfg.clone();
    if let DesireTarget::Composition { base_first, .. } = &mut first.s4.target {
        *base_first = true;
    }
    assert_eq!(
        f03_step(&mut SeasonState::default(), &first, &ev, 0),
        "660,670"
    );
    let mut state = SeasonState::default();
    assert_eq!(f03_step(&mut state, &cfg, &ev, 0), "1130,669");
    ev.s4.stage = Some(DesireStage::Inherit);
    for (level, attributes, expected) in [
        (2, vec![Control, Control], "398,369"),
        (3, vec![Control, Control, Possession], "915,669"),
    ] {
        donor.level = Some(level);
        donor.attributes = attributes;
        ev.s4.cards = [
            Some(donor.clone()),
            Some(DesireCard {
                name: Some("盲目砍杀".into()),
                ..donor.clone()
            }),
            None,
        ];
        assert_eq!(f03_step(&mut state.clone(), &cfg, &ev, 200), expected);
    }
}

#[test]
fn f03_midrun_inheritance_keeps_visible_base_and_waits_for_both_control_tags() {
    use DesireKind::*;
    let (mut cfg, mut ev) = f03_offer();
    cfg.s4.target = DesireTarget::Composition {
        name: "黄金之巢".into(),
        attributes: vec![Possession, Control, Control],
        base_first: false,
    };
    let mut state = SeasonState::default();
    let mut donor = desire_card(Control);
    donor.name = Some("处决叛逆".into());
    ev.s4.cards[0] = Some(donor.clone());
    assert_eq!(f03_step(&mut state, &cfg, &ev, 0), "1130,669");
    ev.s4.stage = Some(DesireStage::Inherit);
    donor.level = Some(3);
    donor.attributes = vec![Control, Control, Possession];
    let base = DesireCard {
        name: Some("黄金之巢".into()),
        level: Some(3),
        attributes: vec![Possession, Control, Control],
        ..desire_card(Possession)
    };
    ev.s4.cards = [Some(donor), Some(base.clone()), None];
    let mut partial = ev.clone();
    partial.s4.cards[1].as_mut().unwrap().attributes.clear();
    assert_eq!(f03_step(&mut state, &cfg, &partial, 100), "idle");
    assert_eq!(f03_step(&mut state, &cfg, &ev, 300), "883,369");
    ev.s4.highlighted = [Some(false), Some(true), None];
    assert_eq!(f03_step(&mut state, &cfg, &ev, 500), "1130,669");
    ev.s4.stage = Some(DesireStage::Receipt);
    ev.s4.close_ready = true;
    let mut stale = ev.clone();
    stale.s4.receipt = ev.s4.cards[0].clone();
    assert_eq!(f03_step(&mut state.clone(), &cfg, &stale, 550), "idle");
    ev.s4.receipt = Some(DesireCard {
        attributes: vec![],
        ..base.clone()
    });
    assert_eq!(f03_step(&mut state, &cfg, &ev, 600), "idle");
    assert!(!state.s4.targets(&cfg.s4.target).is_empty());
    ev.s4.receipt = Some(base);
    assert_eq!(f03_step(&mut state, &cfg, &ev, 800), "640,675");
    // The receipt is still visible. Only the engine knows whether the previous
    // tap is pending or due for a retry (covered in m3b_round).
    assert_eq!(f03_step(&mut state, &cfg, &ev, 900), "640,675");
    assert!(state.s4.targets(&cfg.s4.target).is_empty());
    assert!(state.s4.shop_target(&cfg).is_none());
    ev.s4.stage = Some(DesireStage::Offer);
    assert_eq!(f03_step(&mut state, &cfg, &ev, 1200), "915,669");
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
