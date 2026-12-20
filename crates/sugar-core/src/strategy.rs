//! Read-only guidance from this round's settings and verified rewards.
//! Nothing here grants progress, chooses an input or changes storage policy.
use crate::{
    GearSlot, GoalActor, GoalItem, GoalKind, GoalLedger, GoalName, PageId,
    entry::{Chapter, CultivationTarget, LimitProblem},
    round::Round,
    rules_common::StorageResult,
    season_s3::{GateReview, RetryGate, S3RouteStyle},
    season_s4::{DesireKind, DesireTarget},
    season_s5::{BossId, BossPreference},
    seasons::Season,
};

/// Read the fired rule before Formation clears seasonal and reward state.
/// A reason alone is not proof of withdrawal. Statistics must wait for the
/// confirmed return to the lobby and the abandoned-round result.
pub fn pending_exit_reason(round: &Round) -> Option<&'static str> {
    if !round.common.escape_requested {
        return None;
    }
    if round.restarting_round_on_stall() {
        return Some("卡点恢复重开");
    }
    if let Some(reason) = round.common.withdrawal_reason {
        return Some(reason);
    }
    if let Some(reason) = round.octopus.triggered_reason(round.engine.visit()) {
        return Some(reason);
    }
    if matches!(
        round.engine.current_page(),
        Some(PageId::Route | PageId::Safety)
    ) {
        return round.season.s3.retry_gate().map(|gate| match gate {
            RetryGate::FirstFloor => "S3 首层刻印未达标",
            RetryGate::SecondWaypoint => "S3 二传门槛未达标",
        });
    }
    None
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GearUpgrade {
    pub slot: GearSlot,
    pub current: String,
    pub target: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildPlan {
    pub character: Option<CultivationTarget>,
    pub cultivation: Option<String>,
    pub cultivation_pending: bool,
    pub season: Season,
    pub map: Option<String>,
    pub focus: String,
    pub next: String,
    pub reason: String,
    pub upgrades: Vec<GearUpgrade>,
}

impl BuildPlan {
    pub fn from_round(round: &Round) -> Self {
        // A zero map may provide S1 events without a seasonal reward cohort.
        let season = match (round.config.run_season(), round.config.run_element()) {
            (Season::Unspecified, Some(1)) => Season::S1,
            (actual, _) => actual,
        };
        let mut upgrades = Vec::new();
        let [focus, next, reason] = if round.config.season.collecting {
            lines("素材采集", "按采集路线推进", "本轮不检查刷取目标")
        } else if round.config.entered_codex.is_some()
            && round.entry.stop.is_none()
            && let Some(problem) = round.config.entry.limit_problem(&round.goals)
        {
            let reason = match problem {
                LimitProblem::NeedsFullFlow => "这张法典会在通关前收尾",
                LimitProblem::NeedsRequiredGoal => "这张法典没有适用的必达目标",
            };
            lines(
                "当前法典与停止条件不符",
                "换一张法典或停止后调整参数",
                reason,
            )
        } else if round.common.escape_requested {
            lines(
                "本轮收尾",
                "等待撤离完成",
                pending_exit_reason(round).unwrap_or("已触发退出条件"),
            )
        } else if let Some(result) = round.common.flow.storage_result {
            let outcome = match result {
                StorageResult::Qualified if !round.goals.has_required_goals() => {
                    "已保留存档，无必达门槛"
                }
                StorageResult::Qualified => "已保留达标存档",
                StorageResult::Kept => "已按设置保留存档",
                StorageResult::Discarded => "本轮未留档",
            };
            lines(outcome, "可在统计中查看本轮记录", "已离开仓库")
        } else if round.config.routes.event.opening_policy
            == crate::route_events::OpeningPolicy::NeutralCard
            && (round.rewards.cards.opening_card_rarity().is_some()
                || round.engine.current_page() == Some(PageId::OpeningDestiny)
                || !round.entry.active_run()
                    && matches!(
                        round.engine.current_page(),
                        None | Some(
                            PageId::Home
                                | PageId::HomeAlternate
                                | PageId::Formation
                                | PageId::CodexSlot
                                | PageId::SeasonList
                        )
                    ))
        {
            match round
                .config
                .neutral
                .opening_target(&round.goals, round.config.run_element())
            {
                Some((name, _)) => lines(
                    format!("开局刷「{}」", name.as_str()),
                    "未出目标则重开",
                    "按当前开局卡池和目标顺序选择",
                ),
                None => lines(
                    "本局不开局刷卡",
                    "继续按原策略推进",
                    "当前开局卡池没有可刷目标",
                ),
            }
        } else if season == Season::S3
            && matches!(
                round.engine.current_page(),
                Some(PageId::Route | PageId::Safety)
            )
            && let Some(review) = round.season.s3.review()
        {
            let gate = match review {
                GateReview::Waiting(gate, _) | GateReview::Inconclusive(gate) => gate,
            };
            let focus = match gate {
                RetryGate::SecondWaypoint => "S3 二传进度",
                RetryGate::FirstFloor => "S3 首层刻印",
            };
            match review {
                GateReview::Waiting(..) => lines(focus, "正在核对奖励和刻印", "最多等 2 秒"),
                GateReview::Inconclusive(_) => {
                    lines(focus, "继续本局", "进度未读清，本次不据此重刷")
                }
            }
        } else if round.common.flow.storage_confirmed {
            lines(
                "已留档，目标待核实",
                "可在统计中查看本轮记录",
                "本轮不计入达标率",
            )
        } else if round.goals.status() == crate::GoalStatus::Unverified
            || round.goals.progress_unknown()
            || round.goals.mask_progress_unknown()
        {
            lines("进度待核实", "等下一次领取或穿戴结果", "暂不判断是否达标")
        } else {
            upgrades = gear_upgrades(&round.goals);
            match season {
                Season::S1 => {
                    let [focus, next, _] = general(round, &upgrades);
                    [focus, next, "次元隧道暂未开放定向刷禁忌卡".into()]
                }
                Season::S3 => masks(round, &upgrades),
                Season::S4 => desire(round, &upgrades),
                Season::S5 => memory(round, &upgrades),
                Season::Unspecified => general(round, &upgrades),
            }
        };
        let character = round.config.entry.auto_character;
        let position = round.cultivation_position();
        let cultivation = character.map(|target| {
            let name = target.name();
            if let Some(position) = position {
                let actor = position.actor.label();
                if position.source == crate::entry::CultivationSource::TemporaryManual {
                    format!("{name} · 本次手选培养{actor}")
                } else {
                    let slot = round
                        .config
                        .entry
                        .formation_slot
                        .map_or("—", |slot| ["左", "中", "右"][slot.index()]);
                    format!("{name} · 编队{slot} → 培养{actor}")
                }
            } else {
                format!("{name} · 按所选编队格计算")
            }
        });
        let map = round.config.run_map().or_else(|| {
            (round.config.entry.chapter == Chapter::Season && season == Season::S5)
                .then_some("天幕")
        });
        Self {
            character,
            cultivation,
            cultivation_pending: position.is_none(),
            season,
            map: map.map(str::to_owned),
            focus,
            next,
            reason,
            upgrades,
        }
    }
}

fn lines(
    focus: impl Into<String>,
    next: impl Into<String>,
    reason: impl Into<String>,
) -> [String; 3] {
    [focus.into(), next.into(), reason.into()]
}

fn power_recipient(round: &Round) -> Option<&'static str> {
    let position = round.entry.formation.position(&round.config.entry);
    if let (Some(character), None) = (round.config.entry.auto_character, position) {
        return Some(character.name());
    }
    position
        .map(|location| location.actor)
        .or(round.config.power.actor)
        .map(|position| match position {
            GoalActor::Top => "上位角色",
            GoalActor::Middle => "中位角色",
            GoalActor::Bottom => "下位角色",
        })
}

fn first_pending(item: &GoalItem) -> &str {
    item.strict_pending()
        .and_then(|names| names.first())
        .or_else(|| item.pending().first())
        .map_or(item.label(), GoalName::as_str)
}

fn missing_marks(item: &GoalItem) -> String {
    let strict = item.required_remaining();
    let optional = item.remaining().saturating_sub(strict);
    match (strict, optional) {
        (0, _) => format!("可补宽松 {optional} 枚"),
        (_, 0) => format!("缺严苛 {strict} 枚"),
        _ => format!("缺严苛 {strict} 枚、宽松 {optional} 枚"),
    }
}

fn masks(round: &Round, upgrades: &[GearUpgrade]) -> [String; 3] {
    let goals = &round.goals;
    let cfg = &round.config.season;
    let weighted = cfg.farming
        && (cfg.s3.route_style == S3RouteStyle::Efficiency || cfg.s3.target_reward_priority);
    let engraving = goals.item(GoalKind::Engraving);
    let mask = goals.item(GoalKind::Mask);
    let marks = goals.item(GoalKind::MaskEngraving);
    let mask_done = mask.is_some_and(|item| item.remaining() == 0)
        && marks.is_none_or(|item| item.remaining() == 0);
    let mask_pending =
        goals.wants(GoalKind::Mask, None) || goals.wants(GoalKind::MaskEngraving, None);
    if let Some(item) = engraving
        && round.config.equipment.engraving_enabled
        && goals.wants(GoalKind::Engraving, None)
        && (item.required_remaining() > 0 || !mask_pending)
    {
        let remaining = missing_marks(item);
        return lines(
            format!("装备刻印 · {}", first_pending(item)),
            if round.config.routes.shop.enabled {
                "留意商店装备详情和刻印奖励"
            } else {
                "留意装备刻印奖励"
            },
            if mask_done {
                format!("面具已齐，{remaining}")
            } else if mask_pending && weighted {
                format!("{remaining} · 面具徽标也参与选路")
            } else {
                remaining
            },
        );
    }
    if let Some(item) = mask
        && round.config.power.mask_enabled
        && goals.wants(GoalKind::Mask, None)
        && let Some(recipient) = power_recipient(round)
    {
        return lines(
            format!("找面具 · {}", item.label()),
            format!("先给{recipient}拿本体"),
            if weighted {
                "选路会考虑面具徽标"
            } else {
                "按节点权重走，留意面具奖励"
            },
        );
    }
    if let Some(mark) = marks
        && round.config.power.mask_mark_enabled
        && goals.wants(GoalKind::MaskEngraving, None)
    {
        let focus = format!("面具刻印 · {}", first_pending(mark));
        if mask.is_none_or(|item| item.remaining() != 0) {
            return lines(focus, "先核对目标角色佩戴的面具", missing_marks(mark));
        }
        return lines(
            focus,
            format!("本体已到，{}", missing_marks(mark)),
            if weighted {
                "面具徽标继续加权"
            } else {
                "按节点权重走，留意面具刻印"
            },
        );
    }
    if mask_done {
        let [focus, next, _] = general(round, upgrades);
        return [focus, next, "面具目标已齐，不再刷新本体".into()];
    }
    general(round, upgrades)
}

fn attributes(kinds: &[DesireKind]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(kinds.len() * 9);
    for (index, kind) in kinds.iter().enumerate() {
        if kinds[..index].contains(kind) {
            continue;
        }
        if !text.is_empty() {
            text.push('、');
        }
        text.push_str(match kind {
            DesireKind::Explore => "探寻",
            DesireKind::Control => "控制",
            DesireKind::Possession => "占有",
            DesireKind::Survival => "生存",
        });
        let copies = kinds.iter().filter(|candidate| *candidate == kind).count();
        if copies > 1 {
            let _ = write!(text, " ×{copies}");
        }
    }
    text
}

fn desire(round: &Round, upgrades: &[GearUpgrade]) -> [String; 3] {
    let cfg = round.config.run_season_config();
    let s4 = &round.season.s4;
    let target = &cfg.s4.target;
    if !cfg.farming
        || cfg.s4.actor.is_none()
        || !matches!(cfg.event_season, Season::Unspecified | Season::S4)
    {
        return general(round, upgrades);
    }
    let needs = s4.targets(target);
    if !matches!(target, DesireTarget::None) && needs.is_empty() {
        let [focus, next, _] = general(round, upgrades);
        return [focus, next, "当前不再追欲望奖励".into()];
    }
    let shop = || {
        if !round.config.routes.shop.enabled || !round.goals.wants(GoalKind::Desire, None) {
            return false;
        }
        s4.shop_target(&cfg).is_some()
    };
    match target {
        DesireTarget::Named { name, .. } => lines(
            format!("欲望卡 · {}", name.as_str()),
            if shop() {
                "在欲望区和商店找同名卡"
            } else {
                "在欲望区找同名卡"
            },
            "满级后计入优先目标，不计必达",
        ),
        DesireTarget::Composition { name, .. } => lines(
            format!("继承 · {}", name.as_str()),
            format!("下一步找{}", attributes(&needs)),
            if shop() {
                "欲望区和商店都可找本体"
            } else {
                "留意继承素材，商店不再追本体"
            },
        ),
        DesireTarget::Types(_) => lines(
            format!("欲望偏好 · {}", attributes(&needs)),
            "留意欲望奖励区",
            "按属性选卡，不计必达",
        ),
        DesireTarget::None => general(round, upgrades),
    }
}

fn memory(round: &Round, upgrades: &[GearUpgrade]) -> [String; 3] {
    let goals = &round.goals;
    let cfg = round.config.season.s5;
    let boss = match cfg.boss {
        BossPreference::Auto => "首领自动选择",
        BossPreference::Named(BossId::JudgmentSeraph) => "首领偏好 · 裁决之炽天使",
        BossPreference::Named(BossId::Valteloti) => "首领偏好 · 瓦尔特洛缇",
    };
    let reason = if cfg.pause_qualified_final_shop && goals.configured_goals().next().is_none() {
        "未设刷取目标，最终战前不会自动暂停"
    } else if cfg.pause_qualified_final_shop && !goals.has_required_goals() {
        "仅优先获取，无需集齐也会在末战前商店暂停"
    } else if cfg.pause_qualified_final_shop {
        "达标后在最终战前商店暂停"
    } else {
        boss
    };
    if let Some(item) = goals.item(GoalKind::Memory)
        && round.config.power.memory_enabled
    {
        let name = item.display_label(GoalKind::Memory);
        let next = if item.unavailable() {
            "本次未刷到指定记忆".into()
        } else if item.remaining() > 0 {
            power_recipient(round).map_or_else(
                || "请核对记忆分配角色".into(),
                |recipient| format!("留意记忆奖励，分给{recipient}"),
            )
        } else if goals.memory_upgrade_pending() && !goals.memory_upgrade_unavailable() {
            "记忆已到，留意工坊加工".into()
        } else if goals.required_pending() {
            let [focus, next, _] = general(round, upgrades);
            return lines(focus, next, reason);
        } else {
            "记忆已到，按路线权重推进".into()
        };
        return lines(name, next, reason);
    }
    let mut advice = general(round, upgrades);
    advice[2] = reason.into();
    advice
}

fn gear_upgrades(goals: &GoalLedger) -> Vec<GearUpgrade> {
    GearSlot::ALL
        .into_iter()
        .filter_map(|slot| {
            let kind = GoalKind::Gear(slot);
            let item = goals.item(kind)?;
            let current = item.owned_gear()?;
            let target = goals.gear_targets(slot).into_iter().next()?;
            (item.remaining() == 0 && current.name != *target).then(|| GearUpgrade {
                slot,
                current: item
                    .display_target(kind, current.name.as_str())
                    .into_owned(),
                target: item.display_target(kind, target.as_str()).into_owned(),
            })
        })
        .collect()
}

fn general(round: &Round, upgrades: &[GearUpgrade]) -> [String; 3] {
    let goals = &round.goals;
    // Keep the checklist distinct from the route optimizer. A preferred item
    // should never hide an outstanding mandatory piece or card.
    for required in [true, false] {
        for slot in GearSlot::ALL {
            let kind = GoalKind::Gear(slot);
            let Some(item) = goals.item(kind) else {
                continue;
            };
            if item.remaining() == 0 || item.required() != required {
                continue;
            }
            let Some(target) = goals.gear_targets(slot).into_iter().next() else {
                continue;
            };
            let profiles = &round.config.routes.gear_profiles;
            let name = profiles.aliases.get(target).unwrap_or(target);
            let next = if crate::octopus::is_octopus(name) {
                "留意章鱼装备奖励"
            } else if profiles
                .items
                .get(&(slot, target.clone()))
                .is_some_and(|p| p.event_only)
            {
                "留意专属事件的装备选项"
            } else if round.config.routes.shop.enabled {
                "留意装备奖励和商店货架"
            } else {
                "留意装备奖励"
            };
            return lines(
                format!("找装备 · {}", item.display_target(kind, target.as_str())),
                next,
                if required {
                    "该部位必须达成"
                } else {
                    "该部位优先获取"
                },
            );
        }
        if let Some(card) = goals.item(GoalKind::Card)
            && goals.wants(GoalKind::Card, None)
            && (card.required_remaining() > 0) == required
        {
            return card_plan(round, card, required);
        }
    }
    if let Some(upgrade) = upgrades.first() {
        return lines(
            format!("可升级 · {}", upgrade.target),
            "留意更高优先级的装备",
            format!("已持有{}", upgrade.current),
        );
    }
    let quota = goals.quota_remaining();
    if quota.remove > 0 || quota.copy > 0 {
        return lines(
            "调整牌组",
            "留意删卡与复制机会",
            format!("还需删卡 {} 张、复制 {} 张", quota.remove, quota.copy),
        );
    }
    if goals.configured_goals().next().is_none() {
        return lines("自由探索", "按路线权重推进", "未设置刷取目标");
    }
    if goals.required_pending() {
        return lines("仍缺必达目标", "按路线权重推进", "尚未核实全部必达目标");
    }
    lines("继续探索", "按路线权重收尾", "留档结果以仓库为准")
}

fn card_plan(round: &Round, card: &GoalItem, required: bool) -> [String; 3] {
    let name = first_pending(card);
    let config = &round.config;
    let remaining = if let Some(strict) = card.strict_pending() {
        let pending = if required { strict } else { card.pending() };
        pending.iter().filter(|n| n.as_str() == name).count()
    } else {
        card.remaining() as usize
    };
    let priority = if required {
        "必达还缺"
    } else {
        "优先获取"
    };
    let reason = format!("{priority} {remaining} 张");
    // Match the event-card route's map rule per card, not the whole deck.
    if let Some(event) = config.neutral.event_cards.get(name) {
        let map = config.run_map();
        let by_map = map.is_some_and(|m| event.maps.iter().any(|candidate| candidate == m));
        let by_season = matches!(map, None | Some("当前赛季"))
            && config
                .run_element()
                .is_some_and(|s| event.seasons.contains(&s));
        let next = if by_map || by_season {
            "留意本图的专属事件选项"
        } else if matches!(map, None | Some("当前赛季")) && config.run_element().is_none() {
            "等待确认地图或赛季来源"
        } else {
            "当前地图未匹配到这张卡的事件"
        };
        return lines(format!("事件卡 · {name}"), next, reason);
    }
    let next = match (config.routes.safety.train, config.routes.shop.enabled) {
        (true, true) => "留意选卡、训练和商店",
        (true, false) => "留意选卡和训练",
        (false, true) => "留意选卡和商店",
        (false, false) => "留意卡牌奖励",
    };
    lines(format!("找中立卡 · {name}"), next, reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ActionTag, EngineConfig, EngineStep, FrameSnapshot, GearChoice, GoalConfig, GoalFact,
        GoalReceipt, GoalTarget, MarkKind, MaskSlot, MemoryIdentity,
        codex_entry::{CodexDetails, CodexMap},
        entry::{FormationJob, FormationSlot, TeamMode},
        round::{RoundConfig, RoundObservation},
        season_s4::{DesireCard, S4Evidence},
        seasons::SeasonConfig,
    };

    fn run(season: Season, targets: Vec<GoalTarget>) -> Round {
        let mut round = Round::new(
            EngineConfig::default(),
            RoundConfig {
                season: SeasonConfig {
                    season,
                    farming: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            GoalLedger::new(GoalConfig {
                actor: GoalActor::Middle,
                section: Default::default(),
                opening_chapter: false,
                linked_s3: season == Season::S3,
                quotas: Default::default(),
                targets,
            }),
            0,
        );
        round.config.power.actor = Some(GoalActor::Middle);
        round.config.season.s4.actor = Some(GoalActor::Middle);
        round.config.routes.shop.enabled = true;
        round.config.power.mask_enabled = round.goals.item(GoalKind::Mask).is_some();
        round.config.power.mask_mark_enabled = round.goals.item(GoalKind::MaskEngraving).is_some();
        round.config.equipment.engraving_enabled = round.goals.item(GoalKind::Engraving).is_some();
        round.config.power.memory_enabled = round.goals.item(GoalKind::Memory).is_some();
        round
    }

    fn grant(round: &mut Round, id: &str, fact: GoalFact) {
        assert!(
            round
                .goals
                .receive(GoalReceipt {
                    id: id.into(),
                    confirmed: true,
                    actor: Some(GoalActor::Middle),
                    fact,
                })
                .unwrap()
        );
    }

    #[test]
    fn actual_codex_overrides_old_season_and_an_s1_event_pack_does_not_promise_farming() {
        let mut round = run(Season::S5, vec![]);
        round.config.codex.maps.push(CodexMap {
            name: "幻象剧场".into(),
            fixed_element: None,
        });
        round.config.entered_codex = Some(CodexDetails {
            map: Some(1),
            element: Some(0),
        });
        let plan = BuildPlan::from_round(&round);
        assert_eq!(plan.season, Season::Unspecified);
        assert_eq!(plan.map.as_deref(), Some("幻象剧场"));
        assert!(!plan.reason.contains("首领"));
        round.config.entered_codex = None;
        round.config.season.season = Season::Unspecified;
        round.config.neutral_event_season = Some(1);
        let s1 = BuildPlan::from_round(&round);
        assert_eq!(s1.season, Season::S1);
        assert!(s1.reason.contains("未开放"));
    }

    #[test]
    fn s3_only_moves_from_body_to_mark_and_finish_after_verified_grants() {
        let mut round = run(
            Season::S3,
            vec![
                GoalTarget::collection(
                    GoalKind::Mask,
                    "丢牌增伤",
                    vec!["丢牌增伤".into()],
                    1,
                    true,
                ),
                GoalTarget::strict_marks(
                    MarkKind::Mask,
                    "面具刻印",
                    vec!["光之庇佑".into()],
                    vec![],
                )
                .unwrap(),
            ],
        );
        let before = round.goals.clone();
        let plan = BuildPlan::from_round(&round);
        assert!(plan.focus.contains("丢牌增伤") && plan.next.contains("中位"));
        assert_eq!(before, round.goals);
        grant(&mut round, "body", GoalFact::Mask("丢牌增伤".into()));
        let pending = BuildPlan::from_round(&round);
        assert!(pending.focus.contains("光之庇佑") && pending.reason.contains("继续加权"));
        round.config.season.s3.route_style = S3RouteStyle::Fixed;
        assert!(!BuildPlan::from_round(&round).reason.contains("加权"));
        grant(
            &mut round,
            "mark",
            GoalFact::MaskEngraving {
                slot: Some(MaskSlot::First),
                name: "光之庇佑".into(),
            },
        );
        assert!(BuildPlan::from_round(&round).reason.contains("不再刷新"));
        round.goals.set_mask_progress_unknown(true);
        assert!(BuildPlan::from_round(&round).focus.contains("待核实"));
    }

    #[test]
    fn s4_recipe_keeps_duplicate_ingredients_but_retires_the_shop_target() {
        use DesireKind::{Control, Survival};
        let mut round = run(
            Season::S5,
            vec![GoalTarget::collection(
                GoalKind::Desire,
                "目标卡",
                vec!["目标卡".into()],
                1,
                false,
            )],
        );
        round.config.season.s4.target = DesireTarget::Composition {
            name: "目标卡".into(),
            attributes: vec![Control, Survival, Survival],
            base_first: true,
        };
        round.config.entered_codex = Some(CodexDetails {
            map: None,
            element: Some(4),
        });
        let plan = BuildPlan::from_round(&round);
        assert!(plan.next.contains("控制") && plan.reason.contains("商店都可找"));
        round.season.s4.accept_paid_desire(
            &S4Evidence {
                receipt: Some(DesireCard {
                    name: Some("目标卡".into()),
                    attributes: vec![Control],
                    level: Some(1),
                    ..Default::default()
                }),
                ..Default::default()
            },
            &round.config.run_season_config(),
        );
        let after = BuildPlan::from_round(&round);
        assert!(after.next.contains("生存 ×2") && after.reason.contains("不再追本体"));
        assert!(round.goals.wants(GoalKind::Desire, None));
    }

    #[test]
    fn s5_separates_memory_assignment_from_workshop_and_final_shop_takeover() {
        let mut round = run(
            Season::S5,
            vec![GoalTarget::memory(
                "单独费用",
                true,
                MemoryIdentity::AnyOf(vec!["王国".into()]),
            )],
        );
        round.config.season.s5.boss = BossPreference::Named(BossId::Valteloti);
        let plan = BuildPlan::from_round(&round);
        assert_eq!(plan.focus, "记忆：王国");
        assert!(plan.next.contains("中位") && plan.reason.contains("瓦尔特洛缇"));
        grant(
            &mut round,
            "memory",
            GoalFact::Memory {
                name: "单独费用".into(),
                card_name: Some("王国".into()),
            },
        );
        round.config.season.s5.pause_qualified_final_shop = true;
        let plan = BuildPlan::from_round(&round);
        assert!(plan.next.contains("工坊") && plan.reason.contains("商店暂停"));
        round.goals.set_memory_upgrade_pending(false);
        assert!(!BuildPlan::from_round(&round).next.contains("加工"));
    }

    #[test]
    fn seasonal_reward_advice_uses_the_verified_position_or_the_named_character() {
        for (season, target, expected) in [
            (
                Season::S5,
                GoalTarget::memory("单独费用", true, MemoryIdentity::AnyOf(vec!["王国".into()])),
                [
                    "留意记忆奖励，分给上位角色",
                    "留意记忆奖励，分给海德玛丽",
                    "留意记忆奖励，分给中位角色",
                    "留意记忆奖励，分给下位角色",
                ],
            ),
            (
                Season::S3,
                GoalTarget::collection(
                    GoalKind::Mask,
                    "丢牌增伤",
                    vec!["丢牌增伤".into()],
                    1,
                    true,
                ),
                [
                    "先给上位角色拿本体",
                    "先给海德玛丽拿本体",
                    "先给中位角色拿本体",
                    "先给下位角色拿本体",
                ],
            ),
        ] {
            let mut round = run(season, vec![target]);
            round.config.power.actor = Some(GoalActor::Top);
            assert_eq!(
                BuildPlan::from_round(&round).next,
                expected[0],
                "{season:?}"
            );

            round.config.entry.auto_character = CultivationTarget::from_name("海德玛丽");
            round.config.entry.formation_slot = Some(FormationSlot::Middle);
            let pending = BuildPlan::from_round(&round);
            assert!(pending.cultivation_pending);
            assert_eq!(pending.next, expected[1], "{season:?}");

            round.config.entry.enabled = true;
            round.entry.accept_verified_team();
            let mut view = RoundObservation::default();
            view.entry.mode = Some(TeamMode::Normal);
            view.entry.team_storage = Some(true);
            view.entry.jobs = [
                FormationJob::Guardian,
                FormationJob::Ranger,
                FormationJob::Controller,
            ]
            .map(Some);
            assert!((1..=8).any(|seq| matches!(
                round.on_frame(seq * 250, FrameSnapshot::known(seq, PageId::Formation), &view).engine,
                EngineStep::Act(intent) if intent.action == ActionTag::TeamEnter
            )));
            let verified = BuildPlan::from_round(&round);
            assert!(!verified.cultivation_pending);
            assert_eq!(verified.next, expected[2], "{season:?}");

            round.choose_cultivation(GoalActor::Bottom);
            let manual = BuildPlan::from_round(&round);
            assert!(!manual.cultivation_pending);
            assert_eq!(manual.next, expected[3], "{season:?}");
        }
    }

    #[test]
    fn empty_s5_run_does_not_promise_a_takeover_or_call_a_kept_save_qualified() {
        let mut round = run(Season::S5, vec![]);
        round.config.season.s5.pause_qualified_final_shop = true;
        assert!(
            BuildPlan::from_round(&round)
                .reason
                .contains("不会自动暂停")
        );
        round.common.flow.storage_result = Some(StorageResult::Kept);
        let kept = BuildPlan::from_round(&round);
        assert!(!kept.focus.contains("达标"));
        assert!(kept.focus.contains("保留"));
        round.common.flow.storage_result = Some(StorageResult::Qualified);
        assert!(BuildPlan::from_round(&round).focus.contains("无必达门槛"));
    }

    #[test]
    fn a_retained_priority_only_save_is_not_presented_as_meeting_a_requirement() {
        for required in [false, true] {
            let mut round = run(
                Season::S4,
                vec![GoalTarget::cards(&[("拦截".into(), 4, required)]).unwrap()],
            );
            round.common.flow.storage_result = Some(StorageResult::Qualified);
            let plan = BuildPlan::from_round(&round);
            assert_eq!(plan.focus.contains("达标"), required);
            assert_eq!(plan.focus.contains("无必达门槛"), !required);
        }
    }

    #[test]
    fn a_better_gear_option_is_visible_only_when_the_ledger_allows_it() {
        let gear = |slot, names: &[&str]| {
            GoalTarget::gear_priorities(
                slot,
                true,
                names
                    .iter()
                    .map(|name| GearChoice {
                        name: (*name).into(),
                        display_name: format!("展示名{name}"),
                        quality: None,
                    })
                    .collect(),
            )
            .unwrap()
        };
        let mut round = run(
            Season::Unspecified,
            vec![
                gear(GearSlot::Armor, &["甲", "乙"]),
                gear(GearSlot::Weapon, &["丙"]),
            ],
        );
        let wear = |slot, name: &str| GoalFact::Gear {
            slot,
            name: name.into(),
            quality: None,
            unknown: false,
        };
        grant(&mut round, "armor", wear(GearSlot::Armor, "乙"));
        let plan = BuildPlan::from_round(&round);
        assert!(plan.upgrades.is_empty());
        assert!(plan.focus.contains("展示名丙"));
        grant(&mut round, "weapon", wear(GearSlot::Weapon, "丙"));
        let plan = BuildPlan::from_round(&round);
        assert_eq!(
            plan.upgrades,
            vec![GearUpgrade {
                slot: GearSlot::Armor,
                current: "展示名乙".into(),
                target: "展示名甲".into(),
            }]
        );
        grant(&mut round, "best", wear(GearSlot::Armor, "甲"));
        assert!(BuildPlan::from_round(&round).upgrades.is_empty());
    }

    #[test]
    fn s3_explains_strict_versus_optional_marks_and_the_actor_receiving_the_mask() {
        let mut round = run(
            Season::S3,
            vec![
                GoalTarget::strict_marks(
                    MarkKind::Equipment,
                    "装备刻印",
                    vec!["迅捷增伤".into()],
                    vec!["推迟增伤".into(), "推迟增伤".into()],
                )
                .unwrap(),
                GoalTarget::collection(
                    GoalKind::Mask,
                    "丢牌增伤",
                    vec!["丢牌增伤".into()],
                    1,
                    true,
                ),
            ],
        );
        let plan = BuildPlan::from_round(&round);
        assert!(plan.focus.contains("迅捷增伤"));
        assert!(plan.reason.contains("严苛 1") && plan.reason.contains("宽松 2"));
        grant(
            &mut round,
            "mark",
            GoalFact::Engraving {
                slot: GearSlot::Weapon,
                name: "迅捷增伤".into(),
                in_place: true,
            },
        );
        let plan = BuildPlan::from_round(&round);
        assert!(plan.focus.contains("丢牌增伤"));
        assert!(plan.next.contains("中位"));
        grant(&mut round, "mask", GoalFact::Mask("丢牌增伤".into()));
        let plan = BuildPlan::from_round(&round);
        assert!(plan.reason.contains("宽松 2") && !plan.reason.contains("严苛 1"));
    }

    #[test]
    fn s3_a_mark_without_a_verified_mask_does_not_claim_an_equipped_body() {
        let round = run(
            Season::S3,
            vec![
                GoalTarget::strict_marks(
                    MarkKind::Mask,
                    "面具刻印",
                    vec!["光之庇佑".into()],
                    vec![],
                )
                .unwrap(),
            ],
        );
        let plan = BuildPlan::from_round(&round);
        assert!(plan.focus.contains("光之庇佑") && plan.next.contains("核对"));
        assert!(!plan.reason.contains("已到"));
    }

    #[test]
    fn season_preferences_do_not_imply_a_mandatory_reward_or_level_requirement() {
        let mut round = run(Season::S4, vec![]);
        round.config.season.s4.target = DesireTarget::Types(vec![DesireKind::Control]);
        let plan = BuildPlan::from_round(&round);
        assert!(plan.focus.contains("控制") && plan.reason.contains("不计必达"));
        let mut round = run(
            Season::S5,
            vec![GoalTarget::memory("记忆", false, MemoryIdentity::Target)],
        );
        round.config.season.s5.pause_qualified_final_shop = true;
        let plan = BuildPlan::from_round(&round);
        assert!(plan.reason.contains("仅优先") && plan.reason.contains("商店暂停"));
        round.goals.mark_unavailable(GoalKind::Memory);
        let plan = BuildPlan::from_round(&round);
        assert!(plan.next.contains("未刷到"));
        assert!(!plan.next.contains("工坊"));
    }

    #[test]
    fn only_available_rewards_and_active_policies_are_recommended() {
        let mut round = run(
            Season::S4,
            vec![GoalTarget::collection(
                GoalKind::Desire,
                "目标卡",
                vec!["目标卡".into()],
                1,
                false,
            )],
        );
        round.config.season.s4.target = DesireTarget::Named {
            name: "目标卡".into(),
            kind: DesireKind::Survival,
        };
        assert!(BuildPlan::from_round(&round).next.contains("商店"));
        round.config.routes.shop.enabled = false;
        assert!(!BuildPlan::from_round(&round).next.contains("商店"));
        round.config.season.event_season = Season::S1;
        assert!(!BuildPlan::from_round(&round).focus.contains("欲望"));
        round.config.entered_codex = Some(CodexDetails {
            map: Some(1),
            element: Some(4),
        });
        assert!(BuildPlan::from_round(&round).focus.contains("欲望"));
        round.config.entry.track_full_flow = true;
        round.config.entry.qualified_saves = 1;
        round.common.flow.storage_result = Some(StorageResult::Qualified);
        let plan = BuildPlan::from_round(&round);
        assert!(plan.focus.contains("停止条件") && plan.reason.contains("必达目标"));
    }

    #[test]
    fn exclusive_event_card_uses_actual_map_and_its_own_count_not_the_whole_deck() {
        use crate::opening_neutral::{EventCardMetadata, NeutralRarity};
        let mut round = run(
            Season::Unspecified,
            vec![
                GoalTarget::cards(&[("普通卡".into(), 1, false), ("画廊卡".into(), 2, true)])
                    .unwrap(),
            ],
        );
        round.config.neutral.event_cards.insert(
            "画廊卡".into(),
            EventCardMetadata {
                rarity: NeutralRarity::Event,
                game_rarity: NeutralRarity::Rare,
                card_id: "card".into(),
                maps: vec!["指定地图".into()],
                seasons: vec![3],
                options: Default::default(),
                direct_options: vec![],
                recipient_glyph: None,
                recipient_source: None,
            },
        );
        round.config.neutral_event_map = Some("指定地图".into());
        let plan = BuildPlan::from_round(&round);
        assert!(plan.focus.contains("画廊卡") && plan.reason.contains("2 张"));
        assert!(plan.next.contains("事件") && !plan.next.contains("商店"));
        grant(&mut round, "event", GoalFact::Card("画廊卡".into()));
        round.config.codex.maps.push(CodexMap {
            name: "另一张图".into(),
            fixed_element: None,
        });
        round.config.entered_codex = Some(CodexDetails {
            map: Some(1),
            element: Some(3),
        });
        let plan = BuildPlan::from_round(&round);
        assert!(plan.next.contains("未匹配") && plan.reason.contains("1 张"));
    }
}
