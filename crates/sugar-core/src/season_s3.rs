//! S3 progression gates, octopus priorities and service timing.
use crate::{
    GearSlot, GoalKind, GoalLedger, PageId, PauseReason, RuleContext, RuleDecision, TransactionId,
    reward_flow::RewardPlan,
    route_events::OpeningPolicy,
    route_handlers::{RouteConfig, RouteObservation},
    route_map::{
        FloorProgress, RewardWeights, RouteNode, RouteOrderMode, RouteWeights, S3RewardPriority,
    },
    seasons::{SeasonConfig, SeasonEvidence, SeasonPlugin},
};
use std::collections::BTreeMap;

const OCTOPUS: &[&str] = &[
    "混沌之识",
    "乱世之触",
    "怪异之壳",
    "灾难之像",
    "随机之球",
    "乱数球体",
    "错乱之骰",
];

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum S3Stage {
    PrepareOctopus,
    HuntOctopus,
    ShopAndHunt,
    Engraving,
    Mask,
    #[default]
    Finish,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum S3RouteStyle {
    #[default]
    Efficiency,
    Fixed,
    Stages,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum S3ServiceTiming {
    #[default]
    Always,
    AfterSecondWaypoint,
    Disabled,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum S3ShopOrder {
    #[default]
    Removal,
    Strict,
    Equipment,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum S3Gate {
    #[default]
    Disabled,
    Automatic,
    Minimum(u8),
}

#[derive(Clone, Debug, Default)]
pub struct S3Config {
    pub route_style: S3RouteStyle,
    pub route_order: Vec<RouteNode>,
    pub stage_routes: BTreeMap<S3Stage, Vec<RouteNode>>,
    pub target_reward_priority: bool,
    pub gear_first: S3ShopOrder,
    pub removal: S3ServiceTiming,
    pub meditation: S3ServiceTiming,
    pub first_floor_gate: S3Gate,
    pub waypoint_gate: S3Gate,
    pub waypoint_octopus_exception: bool,
    pub first_floor_octopus: bool,
    pub octopus_retry: bool,
    pub safe_octopus_exit: bool,
    pub pause_after_qualified: bool,
    pub prefer_engraving_events: bool,
    pub opening_messenger_first: bool,
}

#[derive(Clone, Debug, Default)]
pub struct S3Evidence {
    pub progress_known: bool,
    pub waypoint_started: Option<u64>,
    pub waypoint_reward_verified: Option<bool>,
    pub octopus_seen: Option<bool>,
    pub octopus_retry_needed: bool,
    pub floor1_end_shop: bool,
    pub before_boss_shop: bool,
    pub legal_shop_target: bool,
}

#[derive(Clone, Debug, Default)]
pub struct S3 {
    waypoint_seen: Option<u64>,
    waypoint_ordinal: u8,
    waypoint_pending: bool,
    waypoint_reward: Option<bool>,
    second_waypoint_cleared: bool,
    returned_from_shop: bool,
    seen_octopus: bool,
    shop_gate_checked: bool,
    shop_gate_arrival: bool,
    boss_shop_arrival: bool,
    shop_return: bool,
    route_abort: bool,
    goal_paused: bool,
    last: Option<PageId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GateOutcome {
    Unknown,
    Continue,
    Retry,
}

impl S3 {
    pub fn observe(&mut self, ctx: &RuleContext, ev: &SeasonEvidence) {
        let s3 = &ev.s3;
        if let Some(visit) = s3.waypoint_started
            && self.waypoint_seen != Some(visit)
        {
            self.waypoint_seen = Some(visit);
            self.waypoint_pending = true;
            self.waypoint_ordinal = self.waypoint_ordinal.saturating_add(1);
            self.waypoint_reward = None;
        }
        if self.waypoint_pending && s3.waypoint_reward_verified.is_some() {
            self.waypoint_reward = s3.waypoint_reward_verified;
        }
        self.seen_octopus |= s3.octopus_seen == Some(true);
        if ctx.frame.page == PageId::Shop {
            self.shop_gate_arrival |= s3.floor1_end_shop;
            self.boss_shop_arrival |= s3.before_boss_shop;
        }
        self.shop_return = matches!(ctx.frame.page, PageId::Route | PageId::Safety)
            && self.last == Some(PageId::Shop)
            || self.shop_return && ctx.frame.page == PageId::Safety;
        if ctx.frame.page == PageId::Safety && self.shop_return {
            self.returned_from_shop = self.second_waypoint_cleared;
        } else if ctx.frame.page != PageId::Safety {
            self.returned_from_shop = false;
        }
        self.last = Some(ctx.frame.page);
    }

    pub fn abort_ready(&self) -> bool {
        self.route_abort
    }
    pub fn second_waypoint_cleared(&self) -> bool {
        self.second_waypoint_cleared
    }

    fn active(cfg: &SeasonConfig, ledger: &GoalLedger) -> bool {
        cfg.farming
            && !cfg.collecting
            && ([GoalKind::Engraving, GoalKind::Mask, GoalKind::MaskEngraving]
                .into_iter()
                .any(|kind| ledger.item(kind).is_some())
                || GearSlot::ALL
                    .into_iter()
                    .any(|slot| Self::octopus_slot(ledger, slot)))
    }

    fn octopus_slot(ledger: &GoalLedger, slot: GearSlot) -> bool {
        ledger.item(GoalKind::Gear(slot)).is_some_and(|item| {
            item.accepted()
                .iter()
                .any(|name| OCTOPUS.contains(&name.as_str()))
        })
    }

    fn octopus_owned(ledger: &GoalLedger) -> bool {
        GearSlot::ALL.into_iter().any(|slot| {
            Self::octopus_slot(ledger, slot)
                && ledger
                    .worn_gear(slot)
                    .is_some_and(|wear| OCTOPUS.contains(&wear.name.as_str()))
        })
    }

    fn hunting(&self, ledger: &GoalLedger) -> bool {
        !self.seen_octopus
            && !Self::octopus_owned(ledger)
            && GearSlot::ALL.into_iter().any(|slot| {
                ledger
                    .gear_targets(slot)
                    .iter()
                    .any(|name| OCTOPUS.contains(&name.as_str()))
            })
    }

    fn gear_order(&self, cfg: &SeasonConfig, ledger: &GoalLedger) -> bool {
        cfg.s3.route_style == S3RouteStyle::Efficiency && Self::active(cfg, ledger)
            || cfg.s3.gear_first == S3ShopOrder::Equipment
            || cfg.s3.gear_first == S3ShopOrder::Strict && strict_remaining(ledger) > 0
    }

    pub fn removal_allowed(&self, cfg: &SeasonConfig, ledger: &GoalLedger) -> bool {
        self.service_allowed(cfg.s3.removal, cfg, ledger)
    }

    pub fn meditation_allowed(&self, cfg: &SeasonConfig, ledger: &GoalLedger) -> bool {
        let after_waypoint = cfg.s3.meditation == S3ServiceTiming::AfterSecondWaypoint
            || cfg.s3.route_style == S3RouteStyle::Efficiency && Self::active(cfg, ledger);
        self.service_allowed(cfg.s3.meditation, cfg, ledger)
            && (!after_waypoint || self.returned_from_shop)
    }

    fn service_allowed(
        &self,
        timing: S3ServiceTiming,
        cfg: &SeasonConfig,
        ledger: &GoalLedger,
    ) -> bool {
        match timing {
            S3ServiceTiming::Disabled => false,
            S3ServiceTiming::AfterSecondWaypoint => self.second_waypoint_cleared,
            S3ServiceTiming::Always => {
                cfg.s3.route_style != S3RouteStyle::Efficiency
                    || !Self::active(cfg, ledger)
                    || self.second_waypoint_cleared
            }
        }
    }

    pub fn gate(
        &self,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
        waypoint: bool,
    ) -> Option<GateOutcome> {
        let item = ledger.item(GoalKind::Engraving)?;
        let count = item.strict_targets().len();
        let setting = if cfg.s3.route_style == S3RouteStyle::Efficiency && Self::active(cfg, ledger)
        {
            S3Gate::Automatic
        } else if waypoint {
            cfg.s3.waypoint_gate
        } else {
            cfg.s3.first_floor_gate
        };
        let minimum = match setting {
            S3Gate::Automatic if count >= 2 => {
                if waypoint {
                    count - 1
                } else {
                    1
                }
            }
            S3Gate::Minimum(n) if n > 0 && usize::from(n) <= count => usize::from(n),
            _ => return None,
        };
        if !ev.s3.progress_known
            || ledger.progress_unknown()
            || ledger.mask_progress_unknown()
            || ev.blocked_transaction
        {
            return Some(GateOutcome::Unknown);
        }
        let worn = count.saturating_sub(item.required_remaining() as usize);
        let exception = waypoint
            && worn == 1
            && (cfg.s3.waypoint_octopus_exception
                || cfg.s3.route_style == S3RouteStyle::Efficiency)
            && (Self::octopus_owned(ledger)
                || self.hunting(ledger)
                    && GearSlot::ALL.into_iter().any(|slot| {
                        Self::octopus_slot(ledger, slot)
                            && ledger
                                .item(GoalKind::Gear(slot))
                                .is_some_and(|item| item.required())
                            && ledger
                                .slot_engraving(slot)
                                .is_some_and(|mark| item_strict_has(ledger, mark))
                    }));
        Some(if worn >= minimum || exception {
            GateOutcome::Continue
        } else {
            GateOutcome::Retry
        })
    }

    fn reserve(ledger: &GoalLedger, slot: GearSlot, known: bool) -> bool {
        let (Some(mark), Some(gear)) = (
            ledger.live(GoalKind::Engraving),
            ledger.live(GoalKind::Gear(slot)),
        ) else {
            return false;
        };
        if !known
            || ledger
                .slot_engraving(slot)
                .is_some_and(|name| mark.item.accepted().contains(name))
        {
            return false;
        }
        let free = GearSlot::ALL
            .into_iter()
            .filter(|&other| {
                other != slot
                    && ledger
                        .slot_engraving(other)
                        .is_none_or(|name| !mark.item.accepted().contains(name))
                    && ledger
                        .item(GoalKind::Gear(other))
                        .is_none_or(|body| body.remaining() != 0)
            })
            .count() as u32;
        mark.item.required_remaining() > free
            || !gear.item.required() && mark.item.remaining() > free
    }

    pub fn stage(&self, cfg: &SeasonConfig, ev: &SeasonEvidence, ledger: &GoalLedger) -> S3Stage {
        let hunting = self.hunting(ledger);
        let gear = ledger.wants(GoalKind::Engraving, None);
        if hunting
            && GearSlot::ALL.into_iter().any(|slot| {
                Self::octopus_slot(ledger, slot)
                    && ledger.wants(GoalKind::Gear(slot), None)
                    && !Self::reserve(
                        ledger,
                        slot,
                        ev.s3.progress_known && !ledger.progress_unknown(),
                    )
            })
        {
            let early_hunt = cfg.s3.first_floor_octopus
                && ev.floor.is_none_or(|floor| floor < FloorProgress::Second);
            if gear && strict_remaining(ledger) > 0 && !early_hunt {
                S3Stage::ShopAndHunt
            } else {
                S3Stage::HuntOctopus
            }
        } else if gear {
            if hunting {
                S3Stage::PrepareOctopus
            } else {
                S3Stage::Engraving
            }
        } else if ledger.wants(GoalKind::Mask, None) || ledger.wants(GoalKind::MaskEngraving, None)
        {
            S3Stage::Mask
        } else {
            S3Stage::Finish
        }
    }

    fn weights<'a>(
        &self,
        cfg: &'a SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
    ) -> Option<(RouteWeights, Option<&'a [RouteNode]>)> {
        if cfg.s3.route_style == S3RouteStyle::Fixed {
            return None;
        }
        let stage = self.stage(cfg, ev, ledger);
        let chosen = (cfg.s3.route_style == S3RouteStyle::Stages)
            .then(|| cfg.s3.stage_routes.get(&stage))
            .flatten()
            .filter(|order| !order.is_empty());
        if chosen.is_none()
            && (!Self::active(cfg, ledger)
                || stage == S3Stage::Finish
                    && (ledger.wants(GoalKind::Card, None)
                        || GearSlot::ALL.into_iter().any(|slot| {
                            ledger
                                .gear_targets(slot)
                                .iter()
                                .any(|name| !OCTOPUS.contains(&name.as_str()))
                        })))
        {
            return None;
        }
        let mask_missing =
            ledger.wants(GoalKind::Mask, None) || ledger.wants(GoalKind::MaskEngraving, None);
        let shop_useful = self.removal_allowed(cfg, ledger) || ev.s3.legal_shop_target;
        let base = default_order(stage, mask_missing, shop_useful);
        let mut order = chosen.cloned().unwrap_or_default();
        for kind in base {
            if !order.contains(&kind) {
                order.push(kind);
            }
        }
        let mut weights = [0.0; 8];
        for (rank, kind) in order
            .into_iter()
            .filter(|kind| *kind != RouteNode::Empty)
            .take(8)
            .enumerate()
        {
            weights[kind as usize - 1] = 8_f64.powi(9 - rank as i32);
        }
        if stage == S3Stage::ShopAndHunt && chosen.is_none() {
            weights[RouteNode::Shop as usize - 1] = 8_f64.powi(11);
        }
        Some((RouteWeights(weights), chosen.map(Vec::as_slice)))
    }

    fn update_gates(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
    ) {
        if ev.escaping || ev.blocked_transaction {
            return;
        }
        if ctx.frame.page == PageId::Route
            && cfg.s3.octopus_retry
            && ev.s3.octopus_retry_needed
            && (!cfg.s3.safe_octopus_exit || self.waypoint_pending)
        {
            self.route_abort = true;
        }
        if ctx.frame.page == PageId::Route && self.waypoint_pending {
            self.waypoint_pending = false;
            if self.waypoint_ordinal == 2
                && self.waypoint_reward == Some(true)
                && ev.s3.progress_known
                && !ledger.progress_unknown()
            {
                if self.gate(cfg, ev, ledger, true) == Some(GateOutcome::Retry) {
                    self.route_abort = true;
                } else {
                    self.second_waypoint_cleared = true;
                }
            }
        }
        if self.shop_return {
            if self.shop_gate_arrival && !self.shop_gate_checked {
                self.shop_gate_checked = true;
                self.route_abort |= self.gate(cfg, ev, ledger, false) == Some(GateOutcome::Retry);
                self.shop_gate_arrival = false;
            }
            if self.boss_shop_arrival && cfg.s3.safe_octopus_exit {
                self.route_abort |= cfg.s3.octopus_retry && ev.s3.octopus_retry_needed
                    || cfg.s3.first_floor_octopus
                        && ev.floor.is_some_and(|floor| floor < FloorProgress::Second)
                        && self.hunting(ledger)
                        && ev.s3.octopus_seen == Some(false);
            }
            self.boss_shop_arrival = false;
        }
    }
}

impl SeasonPlugin for S3 {
    fn configure_route(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
        rules: &mut RouteConfig,
        route: &mut RouteObservation,
    ) {
        if !cfg.farming || cfg.collecting {
            return;
        }
        self.update_gates(ctx, cfg, ev, ledger);
        rules.season3 = true;
        if !cfg.s3.route_order.is_empty() {
            rules.map.season_order.clone_from(&cfg.s3.route_order);
            rules.map.order_mode = RouteOrderMode::SeasonCustom;
        }
        rules.shop.gear_first = self.gear_order(cfg, ledger);
        rules.shop.removal_allowed &= self.removal_allowed(cfg, ledger);
        route.safety.meditation_allowed &= self.meditation_allowed(cfg, ledger);
        if self.route_abort {
            route.map_signals.must_leave = true;
            route.safety.boss_shop_checkpoint_exit = true;
        }
        let order = if let Some((weights, order)) = self.weights(cfg, ev, ledger) {
            route.map_signals.override_weights = Some(weights);
            order.unwrap_or_default()
        } else {
            rules.map.saved_order()
        };
        if !order.is_empty() {
            route.map_signals.node_order = Some(std::array::from_fn(|index| {
                order.get(index).copied().unwrap_or(RouteNode::Empty)
            }));
        }
        if Self::active(cfg, ledger)
            && (cfg.s3.route_style == S3RouteStyle::Efficiency || cfg.s3.target_reward_priority)
        {
            let body_needed = ledger.wants(GoalKind::Mask, None);
            let mark_needed = !body_needed && ledger.wants(GoalKind::MaskEngraving, None);
            let gear = ledger.live(GoalKind::Engraving);
            let pending = gear.as_ref().map_or(&[][..], |need| need.item.pending());
            route.map_signals.reward_weights = Some(RewardWeights {
                s3: Some(S3RewardPriority {
                    mask_needed: body_needed || mark_needed,
                    mark_needed,
                    mask_first: (body_needed || mark_needed)
                        && strict_remaining(ledger) == 0
                        && !self.hunting(ledger),
                    gear_needed: gear.is_some(),
                    light_needed: pending
                        .iter()
                        .any(|name| LIGHT_ENGRAVINGS.contains(&name.as_str())),
                    dark_needed: pending
                        .iter()
                        .any(|name| DARK_ENGRAVINGS.contains(&name.as_str())),
                }),
                ..RewardWeights::default()
            });
        }
        if !self.shop_gate_checked {
            let gate = self.gate(cfg, ev, ledger, false);
            route.map_signals.first_floor_engraving_gate = gate.is_some();
            route.map_signals.abort_first_floor |= gate == Some(GateOutcome::Retry);
            if ev.s3.floor1_end_shop || self.shop_gate_arrival {
                route.shop.retry_at_exit |= gate == Some(GateOutcome::Retry);
            }
        }
        if ctx.frame.page == PageId::Event {
            if route.event.messenger
                && rules.event.opening_policy == OpeningPolicy::Auto
                && (Self::active(cfg, ledger) && cfg.s3.route_style == S3RouteStyle::Efficiency
                    || cfg.s3.opening_messenger_first)
                && route
                    .event
                    .options
                    .first()
                    .is_some_and(|option| option.available == Some(true))
            {
                route.event.outside.push(1);
            }
            rules.event.prefer_engraving |= cfg.s3.prefer_engraving_events;
            let protected = GearSlot::ALL
                .into_iter()
                .all(|slot| ledger.slot_engraving(slot).is_some());
            let empty_worn = GearSlot::ALL.into_iter().any(|slot| {
                ledger.worn_gear(slot).is_some() && ledger.slot_engraving(slot).is_none()
            });
            let needed = ledger.wants(GoalKind::Engraving, None);
            let available =
                |i| {
                    route.event.options.get(i).is_some_and(
                        |o: &crate::route_events::EventOption| o.available == Some(true),
                    )
                };
            let wanted = !protected && (cfg.s3.prefer_engraving_events || needed && empty_worn);
            if wanted && rules.event.smart {
                let direct =
                    ev.event.iter().enumerate().filter_map(|(i, tag)| {
                        (available(i) && tag.engraving_direct).then_some(i + 1)
                    });
                let later = ev.event.iter().enumerate().filter_map(|(i, tag)| {
                    (available(i) && !tag.engraving_direct && tag.engraving_later).then_some(i + 1)
                });
                route.event.seasonal.extend(direct.chain(later));
            } else if !rules.event.smart && Self::active(cfg, ledger) && needed && empty_worn {
                route.event.outside.extend(
                    ev.event
                        .iter()
                        .enumerate()
                        .position(|(i, tag)| available(i) && tag.engraving_direct)
                        .map(|i| i + 1),
                );
            }
            if rules.event.smart && protected {
                route
                    .event
                    .blocked
                    .extend(ev.event.iter().enumerate().filter_map(|(i, tag)| {
                        (available(i) && tag.engraving_direct).then_some(i + 1)
                    }));
            }
        }
    }

    fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
        _tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        let strict = [
            GoalKind::Engraving,
            GoalKind::Mask,
            GoalKind::MaskEngraving,
            GoalKind::Card,
            GoalKind::Memory,
            GoalKind::Gear(GearSlot::Weapon),
            GoalKind::Gear(GearSlot::Armor),
            GoalKind::Gear(GearSlot::Accessory),
        ];
        let active = Self::active(cfg, ledger);
        if active
            && ctx.frame.page == PageId::Route
            && cfg.s3.pause_after_qualified
            && !self.goal_paused
            && ev.s3.progress_known
            && !ledger.progress_unknown()
            && !ev.blocked_transaction
            && !ev.escaping
            && strict
                .into_iter()
                .any(|kind| ledger.item(kind).is_some_and(|item| item.required()))
            && strict.into_iter().all(|kind| {
                ledger
                    .item(kind)
                    .is_none_or(|item| item.required_remaining() == 0)
            })
        {
            self.goal_paused = true;
            return Some(RewardPlan::plain(RuleDecision::Hold(
                PauseReason::ActionNeedsUser,
            )));
        }
        None
    }
}

const LIGHT_ENGRAVINGS: &[&str] = &[
    "生成增伤",
    "推迟增伤",
    "迅捷增伤",
    "开局固伤",
    "减计数弱化",
    "出牌推迟",
    "破盾固伤",
    "低计数固伤",
    "低计数弱化",
    "保留护盾",
    "受击减益",
    "迅捷后增伤",
    "击破推迟",
    "连接共鸣",
];
const DARK_ENGRAVINGS: &[&str] = &[
    "消耗增伤",
    "堆墓增伤",
    "堆墓暴伤",
    "安息固伤",
    "双弃抽安息",
    "丢安息抽牌",
    "安息增伤",
    "弃牌后增伤",
    "减益固伤",
    "额外攻击士气",
    "受击丢安息",
    "丢先导启动",
    "堆墓士气",
    "耗墓增伤",
];

pub(crate) fn valid_engraving(name: &str) -> bool {
    name.is_empty() || engraving_family(name).is_some()
}

pub(crate) fn engraving_family(name: &str) -> Option<crate::power_handlers::MarkFamily> {
    use crate::power_handlers::MarkFamily;
    if name == "光刻增加" || LIGHT_ENGRAVINGS.contains(&name) {
        Some(MarkFamily::Light)
    } else if name == "暗刻增加" || DARK_ENGRAVINGS.contains(&name) {
        Some(MarkFamily::Dark)
    } else {
        None
    }
}

fn strict_remaining(ledger: &GoalLedger) -> u32 {
    ledger
        .item(GoalKind::Engraving)
        .map_or(0, |item| item.required_remaining())
}

fn item_strict_has(ledger: &GoalLedger, name: &crate::GoalName) -> bool {
    ledger
        .item(GoalKind::Engraving)
        .is_some_and(|item| item.strict_targets().contains(name))
}

pub fn default_order(stage: S3Stage, mask_missing: bool, shop_useful: bool) -> Vec<RouteNode> {
    use RouteNode::*;
    let mut order = match stage {
        S3Stage::PrepareOctopus => vec![Shop, EventReward, Event, Elite, Battle, Safety],
        S3Stage::HuntOctopus => vec![Battle, Elite, Shop, EventReward, Event, Safety],
        S3Stage::ShopAndHunt => vec![Shop, Battle, Elite, EventReward, Event, Safety],
        S3Stage::Engraving => vec![Shop, Elite, EventReward, Event, Battle, Safety],
        S3Stage::Mask if !shop_useful => vec![
            EliteReward,
            BattleReward,
            EventReward,
            Event,
            Battle,
            Elite,
            Shop,
            Safety,
        ],
        S3Stage::Mask => vec![
            EliteReward,
            BattleReward,
            EventReward,
            Event,
            Shop,
            Battle,
            Elite,
            Safety,
        ],
        S3Stage::Finish => vec![
            Safety,
            Shop,
            Battle,
            BattleReward,
            Event,
            EventReward,
            Elite,
            EliteReward,
        ],
    };
    if order.len() == 6 {
        for (normal, special) in [(Battle, BattleReward), (Elite, EliteReward)] {
            let i = order
                .iter()
                .position(|node| *node == normal)
                .expect("season route includes combat");
            order.insert(i + usize::from(!mask_missing), special);
        }
    }
    order
}
