//! S3 progression gates, octopus priorities and service timing.
use crate::{
    GearSlot, GoalKind, GoalLedger, GoalName, PageId, PauseReason, RuleContext, RuleDecision,
    TransactionId,
    reward_flow::{GATE_RECHECK_MS, RewardPlan},
    route_events::{OpeningPolicy, waypoint_reward_page},
    route_handlers::{RouteConfig, RouteObservation},
    route_map::{
        FloorProgress, RewardWeights, RouteNode, RouteOrderMode, RouteWeightSource, RouteWeights,
        S3RewardPriority,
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

// Fixed 幻象剧场 event rewards in the CN equipment and event catalogs.
pub(crate) fn event_gear(slot: GearSlot, name: &GoalName) -> bool {
    matches!(
        (slot, name.as_str()),
        (GearSlot::Weapon, "断裂的黄金羽毛笔")
            | (GearSlot::Armor, "无法理解的古物")
            | (GearSlot::Accessory, "只剩一只的结婚戒指" | "某人的信")
    )
}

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
impl S3Stage {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::PrepareOctopus => "备章鱼位刻印",
            Self::HuntOctopus => "追章鱼",
            Self::ShopAndHunt => "补刻印兼找章鱼",
            Self::Engraving => "补装备刻印",
            Self::Mask => "补面具",
            Self::Finish => "达标收尾",
        }
    }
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
    pub stage_weights: BTreeMap<S3Stage, [u8; 8]>,
    pub target_reward_priority: bool,
    pub gear_first: S3ShopOrder,
    pub removal: S3ServiceTiming,
    pub meditation: S3ServiceTiming,
    pub first_floor_gate: S3Gate,
    pub waypoint_gate: S3Gate,
    pub waypoint_octopus_exception: bool,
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
    pub watch_first_floor_octopus: bool,
    pub floor1_end_shop: bool,
    pub legal_shop_target: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RetryGate {
    FirstFloor,
    SecondWaypoint,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum GateReview {
    Waiting(RetryGate, u64),
    Inconclusive(RetryGate),
}

#[derive(Clone, Debug, Default)]
pub struct S3 {
    waypoint_seen: Option<u64>,
    waypoint_ordinal: u8,
    // None outside the second waypoint; a story transition alone is not its reward.
    second_reward: Option<bool>,
    second_waypoint_cleared: bool,
    returned_from_shop: bool,
    seen_octopus: bool,
    shop_gate_checked: bool,
    shop_gate_arrival: bool,
    shop_return: bool,
    review: Option<GateReview>,
    route_abort: Option<RetryGate>,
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
    fn gate_page(page: PageId) -> bool {
        matches!(page, PageId::Route | PageId::Safety)
    }

    pub fn observe(&mut self, ctx: &RuleContext, ev: &SeasonEvidence) {
        let s3 = &ev.s3;
        if let Some(visit) = s3.waypoint_started
            && self.waypoint_ordinal < 2
            && self.waypoint_seen.is_none_or(|seen| visit > seen)
        {
            self.waypoint_seen = Some(visit);
            self.waypoint_ordinal += 1;
            self.second_reward = (self.waypoint_ordinal == 2).then_some(false);
        }
        if let Some(verified) = &mut self.second_reward
            && s3
                .waypoint_started
                .is_none_or(|visit| Some(visit) == self.waypoint_seen)
        {
            // Either gate page can separate the story from its reward. While navigation
            // is held, accept only the immediate, non-shop equipment screen.
            let late_reward = self.last.is_some_and(Self::gate_page)
                && waypoint_reward_page(ctx.frame)
                && matches!(self.review, Some(GateReview::Waiting(RetryGate::SecondWaypoint, since))
                    if ctx.now_ms.saturating_sub(since) < GATE_RECHECK_MS);
            *verified |= s3.waypoint_reward_verified == Some(true) || late_reward;
        }
        if !Self::gate_page(ctx.frame.page)
            && matches!(self.review, Some(GateReview::Inconclusive(_)))
        {
            self.review = None;
        }
        self.seen_octopus |= s3.octopus_seen == Some(true);
        if ctx.frame.page == PageId::Shop {
            self.shop_gate_arrival |= s3.floor1_end_shop;
        }
        self.shop_return = Self::gate_page(ctx.frame.page) && self.last == Some(PageId::Shop)
            || self.shop_return && ctx.frame.page == PageId::Safety;
        if ctx.frame.page == PageId::Safety && self.shop_return {
            self.returned_from_shop = self.second_waypoint_cleared;
        } else if ctx.frame.page != PageId::Safety {
            self.returned_from_shop = false;
        }
        self.last = Some(ctx.frame.page);
    }

    pub fn abort_ready(&self) -> bool {
        self.route_abort.is_some()
    }
    pub(crate) fn retry_gate(&self) -> Option<RetryGate> {
        self.route_abort
    }
    pub(crate) fn review(&self) -> Option<GateReview> {
        self.review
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

    pub fn stage(&self, _cfg: &SeasonConfig, ev: &SeasonEvidence, ledger: &GoalLedger) -> S3Stage {
        let hunting = self.hunting(ledger);
        let gear = !ledger.engraving_route_targets().is_empty();
        if hunting
            && GearSlot::ALL.into_iter().any(|slot| {
                ledger
                    .gear_targets(slot)
                    .iter()
                    .any(|n| OCTOPUS.contains(&n.as_str()))
                    && !ledger.mark_reserved(slot)
            })
        {
            let early_hunt = ev.s3.watch_first_floor_octopus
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
        seek_event_engraving: bool,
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
        let shop_useful = self.removal_allowed(cfg, ledger)
            || ev.s3.legal_shop_target
            || ledger.wants(GoalKind::Engraving, None)
            || ledger.wants(GoalKind::Card, None)
            || ledger.needs_gear();
        let mut base = default_order(stage, mask_missing, shop_useful);
        if seek_event_engraving && stage == S3Stage::Engraving && chosen.is_none() {
            base.sort_by_key(|kind| !kind.is_event());
        }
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

    // An inconclusive read may delay a route action, never manufacture a failed goal.
    fn resolve(&mut self, gate: RetryGate, outcome: GateOutcome, now: u64) -> bool {
        if outcome == GateOutcome::Unknown {
            let since = match self.review {
                Some(GateReview::Waiting(active, since)) if gate == active => since,
                _ => now,
            };
            if now.saturating_sub(since) < GATE_RECHECK_MS {
                self.review = Some(GateReview::Waiting(gate, since));
                return false;
            }
            self.review = Some(GateReview::Inconclusive(gate));
        } else {
            self.review = None;
            if outcome == GateOutcome::Retry {
                self.route_abort.get_or_insert(gate);
            }
        }
        true
    }

    fn update_gates(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
    ) {
        if ev.escaping || self.abort_ready() || !Self::gate_page(ctx.frame.page) {
            return;
        }
        if let Some(verified) = self.second_reward {
            let outcome = if verified {
                self.gate(cfg, ev, ledger, true)
                    .unwrap_or(GateOutcome::Continue)
            } else {
                GateOutcome::Unknown
            };
            if !self.resolve(RetryGate::SecondWaypoint, outcome, ctx.now_ms) {
                return;
            }
            self.second_reward = None;
            // Timing of services follows the verified waypoint, not an assumed mark count.
            self.second_waypoint_cleared = verified && !self.abort_ready();
        }
        if self.shop_gate_arrival && !self.shop_gate_checked && !self.abort_ready() {
            let outcome = self
                .gate(cfg, ev, ledger, false)
                .unwrap_or(GateOutcome::Continue);
            if !self.resolve(RetryGate::FirstFloor, outcome, ctx.now_ms) {
                return;
            }
            self.shop_gate_checked = true;
            self.shop_gate_arrival = false;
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
        if self.abort_ready() {
            route.map_signals.must_leave = true;
            route.safety.boss_shop_checkpoint_exit = true;
        }
        let stage = self.stage(cfg, ev, ledger);
        if stage == S3Stage::PrepareOctopus {
            route.map_signals.fulfilled_reward_note = Some("先给章鱼装备所在部位垫必达刻印。");
        } else if self.hunting(ledger)
            && GearSlot::ALL.into_iter().any(|s| {
                ledger.has_target_mark(s)
                    && !ledger.mark_reserved(s)
                    && ledger
                        .gear_targets(s)
                        .iter()
                        .any(|n| OCTOPUS.contains(&n.as_str()))
            })
        {
            route.map_signals.fulfilled_reward_note = Some("刻印已准备好，接下来找章鱼装备。");
        }
        if stage == S3Stage::Finish
            && ledger
                .item(GoalKind::Engraving)
                .is_some_and(|m| m.remaining() == 0)
            && ledger.progress_known(GoalKind::Engraving)
            && GearSlot::ALL
                .into_iter()
                .any(|s| ledger.item(GoalKind::Gear(s)).is_some())
            && GearSlot::ALL.into_iter().all(|s| {
                let kind = GoalKind::Gear(s);
                ledger.progress_known(kind)
                    && ledger.item(kind).is_none_or(|g| g.remaining() == 0)
                    && ledger.gear_targets(s).is_empty()
            })
        {
            route.map_signals.fulfilled_reward_note = Some("装备和刻印都已达标，不再为它们绕路。");
        }
        let stage_weights = cfg.s3.stage_weights.get(&stage);
        let order = if cfg.s3.route_style == S3RouteStyle::Stages
            && let Some(&weights) = stage_weights
        {
            route
                .map_signals
                .set_custom_weights(RouteWeightSource::Stage(stage), weights);
            &[][..]
        } else if let Some((weights, order)) = self.weights(
            cfg,
            ev,
            ledger,
            rules.event.s3_event_gear_first
                && cfg.s3.route_order.is_empty()
                && rules.map.custom_weights().is_none()
                && ledger.needs_event_gear_engraving(),
        ) {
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
            if !mark_needed
                && route.map_signals.fulfilled_reward_note.is_none()
                && ledger.progress_known(GoalKind::Mask)
                && ledger
                    .item(GoalKind::Mask)
                    .is_some_and(|goal| goal.remaining() == 0)
                && ledger.mask().is_some()
            {
                route.map_signals.fulfilled_reward_note =
                    Some("目标面具已获取，不再优先经过面具奖励节点。");
            }
            let pending = ledger.engraving_route_targets();
            route.map_signals.reward_weights = Some(RewardWeights {
                s3: Some(S3RewardPriority {
                    mask_needed: body_needed || mark_needed,
                    mark_needed,
                    mask_first: (body_needed || mark_needed)
                        && strict_remaining(ledger) == 0
                        && !self.hunting(ledger),
                    gear_needed: !pending.is_empty(),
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
        if !self.shop_gate_checked && !self.abort_ready() {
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
                let engraving = ev
                    .event
                    .iter()
                    .enumerate()
                    .position(|(i, tag)| available(i) && tag.engraving_direct)
                    .map(|i| i + 1);
                if rules.event.s3_event_gear_first {
                    route.event.seasonal.extend(engraving);
                } else {
                    route.event.outside.extend(engraving);
                }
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
        let active = Self::active(cfg, ledger);
        if active
            && ctx.frame.page == PageId::Route
            && cfg.s3.pause_after_qualified
            && !self.goal_paused
            && ev.s3.progress_known
            && !ev.blocked_transaction
            && !ev.escaping
            && ledger.has_required_goals()
            && ledger.status() == crate::GoalStatus::Collected
        {
            self.goal_paused = true;
            return Some(RewardPlan::plain(RuleDecision::Hold(
                PauseReason::S3Qualified,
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
