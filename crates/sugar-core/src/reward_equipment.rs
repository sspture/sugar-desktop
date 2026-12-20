//! Equipment selection, shop detail checks, and the three-step in-place engraving flow.
use std::collections::BTreeMap;

use crate::{
    ActionSpec, ActionTag, Completion, GearQuality, GearSlot, GoalActor, GoalFact, GoalItem,
    GoalKind, GoalLedger, GoalName, LogicalPoint, PageId, PageVisit, RuleContext, TransactionId,
    octopus::is_octopus as octopus,
    reward_flow::{RewardPlan, RewardProof},
    reward_handlers::{
        RecipientTarget, escape_menu, leave_recipient, leaving, same_page, stop, tap, wait,
    },
    route_shop::Match,
};

const OFFER_POINTS: [LogicalPoint; 2] = [LogicalPoint::new(401, 166), LogicalPoint::new(401, 406)];
const OFFER_CONFIRM: LogicalPoint = LogicalPoint::new(1130, 669);
const OFFER_REFINE: LogicalPoint = LogicalPoint::new(870, 669);
const FREE_REVIEW_MS: u64 = 2_500;
const ENGRAVING_CONFIRM: LogicalPoint = LogicalPoint::new(1130, 672);
const ENGRAVING_CANCEL: LogicalPoint = LogicalPoint::new(896, 674);
const ENGRAVING_NEXT: &[PageId] = &[
    PageId::Route,
    PageId::Battle,
    PageId::Event,
    PageId::Safety,
    PageId::Shop,
    PageId::Settlement,
    PageId::CheckpointNotice,
];

#[derive(Clone, Debug)]
pub struct EquipmentConfig {
    pub actor: GoalActor,
    pub enabled: bool,
    pub debug: bool,
    pub supplemental: bool,
    pub engraving_enabled: bool,
    pub s3_linked: bool,
    pub octopus_retry: bool,
    pub aliases: BTreeMap<GoalName, GoalName>,
}

impl Default for EquipmentConfig {
    fn default() -> Self {
        Self {
            actor: GoalActor::Top,
            enabled: false,
            debug: false,
            supplemental: false,
            engraving_enabled: false,
            s3_linked: false,
            octopus_retry: false,
            aliases: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GearIdentity {
    #[default]
    Pending,
    Known,
    Unknown,
    Ambiguous,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum EngravingRead {
    #[default]
    Unchecked,
    Unread,
    Blank,
    Known(GoalName),
}

impl EngravingRead {
    fn name(&self) -> Option<&GoalName> {
        match self {
            Self::Known(name) => Some(name),
            _ => None,
        }
    }

    fn unread(&self) -> bool {
        matches!(self, Self::Unchecked | Self::Unread)
    }

    pub(crate) fn inherits(&self, expected: &GoalName) -> bool {
        *self == Self::Blank || self.name() == Some(expected)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GearEvidence {
    pub identity: GearIdentity,
    pub name: Option<GoalName>,
    pub slot: Option<GearSlot>,
    pub quality: Option<GearQuality>,
    pub mark: EngravingRead,
}

impl GearEvidence {
    pub(crate) fn known_name(&self) -> Option<&GoalName> {
        self.name
            .as_ref()
            .filter(|n| self.identity == GearIdentity::Known && n.as_str() != "■")
    }

    // Compare actual readings, not the player's label (which can be an alias).
    // Missing detail may delay payment, but cannot prove a different item.
    pub(crate) fn matches_detail(&self, now: Option<&Self>) -> Match {
        let Some(now) = now else { return Match::Unread };
        if self.slot.zip(now.slot).is_some_and(|(a, b)| a != b)
            || self
                .known_name()
                .zip(now.known_name())
                .is_some_and(|(a, b)| a != b)
            || !self.mark.unread() && !now.mark.unread() && self.mark != now.mark
        {
            Match::No
        } else if self.slot.is_some() && now.slot.is_none()
            || self.known_name().is_some() && now.known_name().is_none()
            || !self.mark.unread() && now.mark.unread()
        {
            Match::Unread
        } else {
            Match::Yes
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GearWearEvidence {
    pub name: GoalName,
    pub slot: GearSlot,
    pub quality: Option<GearQuality>,
    pub mark: EngravingRead,
    pub unknown: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EngravableSlot {
    #[default]
    Unread,
    Unavailable,
    Available(u16, u16),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EngravingOption {
    pub name: GoalName,
    pub x: u16,
    pub y: u16,
}

#[derive(Clone, Debug, Default)]
pub struct GearEngravingEvidence {
    pub slots: [EngravableSlot; 3],
    pub options: Option<Vec<EngravingOption>>,
    pub partial_options: Vec<EngravingOption>,
    pub ready: Option<bool>,
    pub confirm_timed_out: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FreeEquipmentRefresh {
    #[default]
    Unread,
    Unavailable,
    Available(LogicalPoint),
}

#[derive(Clone, Debug, Default)]
pub struct EquipmentEvidence {
    pub offer: [GearEvidence; 2],
    pub recipient: GearEvidence,
    pub engraving: GearEngravingEvidence,
    pub empty_actors: Option<[bool; 3]>,
    pub refine_ready: bool,
    pub escaping: bool,
    pub escape_menu: Option<bool>,
    pub transaction_pending: bool,
    pub free_confirm_failed: bool,
    pub refine_failed: bool,
    pub prior_page: Option<PageId>,
    pub gear_exempt: bool,
    pub engraving_only_shop: bool,
    #[doc(hidden)]
    pub s3_event_gear_first: bool,
    pub watch_first_floor: bool,
    pub refresh: FreeEquipmentRefresh,
}

#[derive(Clone, Debug)]
struct Candidate {
    name: GoalName,
    slot: Option<GearSlot>,
    quality: Option<GearQuality>,
    mark: EngravingRead,
    unknown: bool,
    facts: Vec<GoalFact>,
    excluded: bool,
    other_octopus: bool,
    target_octopus: bool,
    reserved: bool,
    rank: (u8, usize),
}

impl Candidate {
    fn reason(&self, ledger: &GoalLedger) -> Option<&'static str> {
        let slot = self.slot?;
        if self.reserved {
            return Some(match slot {
                GearSlot::Weapon => "武器位还要垫必达刻印，先跳过这件装备。",
                GearSlot::Armor => "防具位还要垫必达刻印，先跳过这件装备。",
                GearSlot::Accessory => "饰品位还要垫必达刻印，先跳过这件装备。",
            });
        }
        if ledger.has_target_mark(slot) {
            if self.excluded
                && !self.mark.unread()
                && ledger
                    .slot_engraving(slot)
                    .is_some_and(|old| !self.mark.inherits(old))
            {
                return Some("这件装备会覆盖目标刻印，跳过。");
            }
            if self.mark_fact().is_some() {
                return Some("优先补齐严苛刻印，替换宽松刻印。");
            }
            return (!self.facts.is_empty()).then_some(
                if ledger
                    .slot_engraving(slot)
                    .is_some_and(|old| self.mark.inherits(old))
                {
                    "可以保留目标刻印，换上目标装备。"
                } else {
                    "装备档位提升，允许替换宽松刻印。"
                },
            );
        }
        self.mark_fact()?;
        Some(
            if self
                .facts
                .iter()
                .any(|fact| matches!(fact, GoalFact::Gear { .. }))
            {
                "装备和刻印都符合目标。"
            } else {
                "先用这件装备垫目标刻印。"
            },
        )
    }

    fn wear(&self) -> Option<GearWearEvidence> {
        Some(GearWearEvidence {
            name: self.name.clone(),
            slot: self.slot?,
            quality: self.quality,
            mark: self.mark.clone(),
            unknown: self.unknown,
        })
    }

    fn mark_fact(&self) -> Option<(&GoalName, GearSlot)> {
        self.facts.iter().find_map(|fact| match fact {
            GoalFact::Engraving { name, slot, .. } => Some((name, *slot)),
            _ => None,
        })
    }
}

enum GearRead {
    Pending,
    Blocked,
    Ready(Candidate),
}

#[derive(Clone, Debug)]
struct EngravingChoice {
    option: EngravingOption,
    actor: GoalActor,
    selected_at: u64,
    slot: Option<(GearSlot, u16, u16)>,
}

#[derive(Clone, Debug, Default)]
pub struct EquipmentState {
    reason: Option<(u64, &'static str)>,
    visit: Option<PageVisit>,
    review_started: Option<u64>,
    unread: [Option<(GoalName, Option<GearSlot>, u64)>; 3],
    unread_engraving: Option<u64>,
    offer_selection: Option<(u64, usize, GearEvidence)>,
    held_offer: bool,
    recipient: Option<RecipientTarget>,
    engraving_choice: Option<EngravingChoice>,
    pub first_floor_octopus_seen: bool,
    pub first_floor_octopus_unread: bool,
    pub(crate) octopus_retry_reason: Option<&'static str>,
}

impl EquipmentState {
    pub fn octopus_retry_pending(&self) -> bool {
        self.octopus_retry_reason.is_some()
    }

    pub fn reason(&self, sequence: u64) -> Option<&'static str> {
        self.reason
            .filter(|(seq, _)| *seq == sequence)
            .map(|(_, reason)| reason)
    }

    pub fn recipient_target(&self) -> Option<&RecipientTarget> {
        self.recipient.as_ref()
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &EquipmentConfig,
        view: &EquipmentEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        if self.visit != Some(ctx.visit) {
            self.visit = Some(ctx.visit);
            self.review_started = None;
            self.unread = Default::default();
            self.unread_engraving = None;
            self.offer_selection = None;
            self.recipient = None;
            self.engraving_choice = None;
        }
        let age = ctx
            .now_ms
            .saturating_sub(*self.review_started.get_or_insert(ctx.now_ms));
        if !matches!(
            ctx.frame.page,
            PageId::EquipmentOffer | PageId::EquipmentRecipient | PageId::GearEngraving
        ) {
            return None;
        }
        if !ctx.frame.is_complete() {
            return Some(wait());
        }
        if ctx.frame.page == PageId::GearEngraving {
            return Some(self.engrave(ctx, cfg, view, ledger, tx, age));
        }
        let shop = ctx.frame.page == PageId::EquipmentRecipient && ctx.frame.subtype == Some(1);
        if ctx.frame.page == PageId::EquipmentRecipient && ctx.frame.subtype.unwrap_or(0) > 1 {
            return Some(wait());
        }
        if view.escaping {
            match view.escape_menu {
                None => return Some(wait()),
                Some(true) => return Some(escape_menu()),
                Some(false) => {}
            }
        }
        if !shop
            && view.watch_first_floor
            && !self.first_floor_octopus_seen
            && !view.escaping
            && view.prior_page != Some(PageId::Shop)
        {
            let candidates: &[GearEvidence] = if ctx.frame.page == PageId::EquipmentOffer {
                &view.offer
            } else {
                std::slice::from_ref(&view.recipient)
            };
            if candidates.iter().any(|gear| {
                gear.identity == GearIdentity::Known
                    && gear
                        .name
                        .as_ref()
                        .is_some_and(|name| octopus(canonical(cfg, name)))
            }) {
                self.first_floor_octopus_seen = true;
            } else if age < 3000
                && candidates
                    .iter()
                    .any(|gear| gear.identity == GearIdentity::Pending)
            {
                return Some(wait());
            } else if candidates
                .iter()
                .any(|gear| gear.identity != GearIdentity::Known)
            {
                self.first_floor_octopus_unread = true;
            }
        }
        let marks = cfg
            .engraving_enabled
            .then(|| ledger.item(GoalKind::Engraving))
            .flatten();
        if ctx.frame.page == PageId::EquipmentOffer {
            return Some(self.offer(ctx, cfg, view, ledger, marks, age));
        }
        self.recipient = None;
        if !shop && view.transaction_pending {
            return Some(wait());
        }
        if !shop && view.free_confirm_failed {
            return Some(if cfg.debug || view.refine_failed {
                stop()
            } else if view.refine_ready {
                leave_recipient(true, false, age)
            } else if age >= 2_500 {
                stop()
            } else {
                wait()
            });
        }
        let supplemental = !shop && cfg.enabled && cfg.supplemental;
        let held = view.prior_page == Some(PageId::EquipmentOffer) && self.held_offer;
        if cfg.enabled
            && !shop
            && !held
            && !supplemental
            && marks.is_none()
            && (view.gear_exempt || view.prior_page == Some(PageId::EquipmentOffer))
        {
            self.recipient = Some(RecipientTarget::gear(cfg.actor, Vec::new(), None));
            return None;
        }
        if !cfg.enabled || !needs_gear(ledger, marks) && !supplemental {
            return Some(leave_recipient(true, shop, age));
        }
        let scope = ScanScope {
            cfg,
            ledger,
            marks,
            progress_known: !ledger.progress_unknown(),
            s3_event_gear_first: view.s3_event_gear_first,
        };
        let candidate = match read_gear(
            &scope,
            &view.recipient,
            shop,
            &mut self.unread[2],
            ctx.frame.sequence,
        ) {
            GearRead::Pending if !cfg.debug && age >= FREE_REVIEW_MS => {
                return Some(if shop || view.refine_ready {
                    leave_recipient(true, shop, age)
                } else {
                    stop()
                });
            }
            GearRead::Pending => return Some(wait()),
            GearRead::Blocked => return Some(stop()),
            GearRead::Ready(candidate) => candidate,
        };
        if !shop && let Some(plan) = self.refresh(&scope, view, std::iter::once(&candidate), age) {
            return Some(plan);
        }
        if !shop
            || !view.engraving_only_shop
            || candidate.excluded
            || candidate.mark_fact().is_some()
        {
            self.reason = candidate.reason(ledger).map(|s| (ctx.frame.sequence, s));
        }
        if candidate.excluded
            || candidate.other_octopus
            || shop && view.engraving_only_shop && candidate.mark_fact().is_none()
        {
            let mut plan = leave_recipient(true, shop, age);
            plan.commit.reject_wrong_shop_engraving = shop
                && view.engraving_only_shop
                && candidate.facts.is_empty()
                && matches!(&view.recipient.mark, EngravingRead::Known(name)
                    if marks.is_some_and(|target| !target.accepted().contains(name)));
            return Some(plan);
        }
        if !candidate.facts.is_empty() {
            let wear = candidate.wear();
            self.recipient = Some(RecipientTarget::gear(cfg.actor, candidate.facts, wear));
            return None;
        }
        if supplemental
            && candidate.quality != Some(GearQuality::Mythic)
            && let Some(slot) = candidate.slot
        {
            let Some(empty) = view.empty_actors else {
                return Some(if cfg.debug || age < 2_500 {
                    wait()
                } else if view.refine_ready {
                    leave_recipient(true, false, age)
                } else {
                    stop()
                });
            };
            let protected = ledger
                .item(GoalKind::Gear(slot))
                .is_some_and(|item| item.remaining() == 0)
                || marks.is_some_and(|goal| {
                    ledger
                        .slot_engraving(slot)
                        .is_some_and(|mark| goal.accepted().contains(mark))
                });
            let actors = [GoalActor::Top, GoalActor::Middle, GoalActor::Bottom];
            let actor = [cfg.actor, actors[0], actors[1], actors[2]]
                .into_iter()
                .find(|&actor| {
                    empty[crate::reward_handlers::actor_index(actor)]
                        && (actor != cfg.actor || !protected && candidate.quality.is_some())
                });
            if let Some(actor) = actor {
                self.recipient =
                    Some(RecipientTarget::gear(actor, Vec::new(), candidate.wear()).temporary());
                return None;
            }
        }
        Some(leave_recipient(true, shop, age))
    }

    fn offer(
        &mut self,
        ctx: &RuleContext,
        cfg: &EquipmentConfig,
        view: &EquipmentEvidence,
        ledger: &GoalLedger,
        marks: Option<&GoalItem>,
        age: u64,
    ) -> RewardPlan {
        if let Some((selected_at, slot, original)) = &self.offer_selection {
            if view.transaction_pending || ctx.now_ms.saturating_sub(*selected_at) < 500 {
                return wait();
            }
            if original.matches_detail(Some(&view.offer[*slot])) != Match::No {
                self.held_offer = true;
                return tap(
                    ActionTag::SimpleRewardConfirm,
                    OFFER_CONFIRM,
                    Completion::Departed,
                );
            }
            self.offer_selection = None;
        }
        if !cfg.enabled || !needs_gear(ledger, marks) && !cfg.supplemental {
            self.held_offer = false;
            return leaving(ActionTag::RefineFreeEquipment, OFFER_REFINE);
        }
        let scope = ScanScope {
            cfg,
            ledger,
            marks,
            progress_known: !ledger.progress_unknown(),
            s3_event_gear_first: view.s3_event_gear_first,
        };
        let priorities = GearSlot::ALL.into_iter().any(|slot| {
            ledger
                .item(GoalKind::Gear(slot))
                .is_some_and(GoalItem::has_priorities)
        });
        let ranked = priorities
            || marks.is_some_and(|goal| goal.remaining() > 0)
            || scope.has_target_octopus();
        self.observe_octopus_names(&scope, view);
        // A missing row must not move the other item's tap coordinate.
        let mut candidates = [None, None];
        for (index, evidence) in view.offer.iter().enumerate() {
            match read_gear(
                &scope,
                evidence,
                false,
                &mut self.unread[index],
                ctx.frame.sequence,
            ) {
                GearRead::Ready(candidate)
                    if !ranked
                        && !candidate.facts.is_empty()
                        && candidates[..index].iter().all(Option::is_some) =>
                {
                    return self.select_offer(ctx, index, view);
                }
                GearRead::Ready(candidate) => candidates[index] = Some(candidate),
                GearRead::Pending if !cfg.debug => {}
                GearRead::Pending => return wait(),
                GearRead::Blocked => return stop(),
            }
        }
        if candidates.iter().any(Option::is_none)
            && (age < FREE_REVIEW_MS || view.transaction_pending)
        {
            return wait();
        }
        if let Some(plan) = self.refresh(&scope, view, candidates.iter().flatten(), age) {
            return plan;
        }
        // Tiers are comparable within a slot. Across slots keep the
        // existing preference for a required engraving on equal gains.
        let same_slot = !matches!(&candidates, [Some(a), Some(b)] if a.slot != b.slot);
        let mut rows = candidates
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.as_ref().map(|c| (i, c)));
        let choice = rows
            .clone()
            .filter(|(_, candidate)| !candidate.facts.is_empty())
            .min_by_key(|(_, candidate)| {
                let mark = candidate.mark_fact();
                let prepared = mark.is_some_and(|(_, slot)| scope.target_octopus_slot(slot));
                let strict = mark.is_some_and(|(mark, _)| {
                    marks.is_some_and(|goal| required_mark(goal, Some(mark)))
                });
                let adds_body = candidate.facts.iter().any(|fact| {
                    matches!(fact, GoalFact::Gear {slot,..} if ledger.item(GoalKind::Gear(*slot))
                        .is_some_and(|body| body.required_remaining() > 0))
                });
                (
                    std::cmp::Reverse(u8::from(strict) + u8::from(adds_body)),
                    !candidate.target_octopus,
                    !prepared,
                    !same_slot && !strict,
                    candidate.rank,
                    mark.is_none(),
                )
            });
        if let Some((index, chosen)) = choice {
            self.reason = chosen.reason(ledger).map(|s| (ctx.frame.sequence, s));
            return self.select_offer(ctx, index, view);
        }
        let preview = rows.clone().find(|(_, candidate)| {
            !candidate.other_octopus
                && !candidate.excluded
                && candidate.slot.is_some()
                && candidate
                    .quality
                    .is_some_and(|quality| quality != GearQuality::Mythic)
        });
        if cfg.supplemental
            && let Some((index, _)) = preview
        {
            return self.select_offer(ctx, index, view);
        }
        self.reason = rows
            .find_map(|(_, c)| c.reason(ledger))
            .map(|s| (ctx.frame.sequence, s));
        self.held_offer = false;
        leaving(ActionTag::RefineFreeEquipment, OFFER_REFINE)
    }

    fn select_offer(
        &mut self,
        ctx: &RuleContext,
        index: usize,
        view: &EquipmentEvidence,
    ) -> RewardPlan {
        self.offer_selection = Some((ctx.now_ms, index, view.offer[index].clone()));
        let mut plan = same_page(OFFER_POINTS[index]);
        plan.commit.consume_opening = true;
        plan
    }

    fn refresh<'a>(
        &mut self,
        scope: &ScanScope<'_>,
        view: &EquipmentEvidence,
        mut offers: impl Iterator<Item = &'a Candidate> + Clone,
        age: u64,
    ) -> Option<RewardPlan> {
        if !scope.cfg.octopus_retry
            || view.prior_page == Some(PageId::Shop)
            || !offers
                .clone()
                .any(|row| octopus(canonical(scope.cfg, &row.name)))
        {
            return None;
        }
        let needs_octopus = crate::octopus::wants_octopus(scope.ledger, scope.cfg);
        let got_octopus = offers.clone().any(|row| {
            !row.excluded
                && !row.other_octopus
                && GearSlot::ALL.into_iter().any(|slot| {
                    scope
                        .ledger
                        .gear_targets(slot)
                        .iter()
                        .any(|name| *name == &row.name && octopus(canonical(scope.cfg, name)))
                })
        });
        if !needs_octopus || got_octopus {
            self.octopus_retry_reason = None;
            return None;
        }
        let mut miss = "章鱼未出目标装备";
        if scope.cfg.s3_linked {
            if view.transaction_pending {
                return Some(wait());
            }
            if offers.clone().any(|row| {
                row.target_octopus
                    && row.unknown
                    && row.mark.unread()
                    && row.slot.is_some_and(|slot| {
                        scope
                            .ledger
                            .gear_targets(slot)
                            .into_iter()
                            .any(|wanted| wanted == &row.name)
                    })
            }) {
                if age < FREE_REVIEW_MS {
                    return Some(wait());
                }
                miss = "章鱼目标装备刻印未读清";
            }
            let reserved = offers.any(|row| {
                row.target_octopus
                    && row.reserved
                    && row.slot.is_some_and(|slot| {
                        scope
                            .ledger
                            .item(GoalKind::Gear(slot))
                            .is_some_and(GoalItem::required)
                    })
            });
            if reserved {
                self.octopus_retry_reason = Some("章鱼目标装备未垫好必达刻印");
                return None;
            }
            match view.refresh {
                FreeEquipmentRefresh::Unread if age < FREE_REVIEW_MS => return Some(wait()),
                FreeEquipmentRefresh::Available(position) => {
                    // A refresh can replace the items without changing the page visit.
                    self.review_started = None;
                    self.unread = Default::default();
                    return Some(tap(
                        ActionTag::FreeEquipmentRefresh,
                        position,
                        Completion::Advanced,
                    ));
                }
                FreeEquipmentRefresh::Unread | FreeEquipmentRefresh::Unavailable => {}
            }
        }
        self.octopus_retry_reason = Some(miss);
        None
    }

    fn observe_octopus_names(&mut self, scope: &ScanScope<'_>, view: &EquipmentEvidence) {
        if !scope.cfg.octopus_retry || view.prior_page == Some(PageId::Shop) {
            return;
        }
        let observed = view.offer.iter().filter_map(|row| {
            row.name
                .as_ref()
                .filter(|_| row.identity == GearIdentity::Known)
        });
        let mut has_octopus = false;
        for name in observed
            .map(|name| canonical(scope.cfg, name))
            .filter(|name| octopus(name))
        {
            has_octopus = true;
            if GearSlot::ALL.into_iter().any(|slot| {
                scope
                    .ledger
                    .gear_targets(slot)
                    .into_iter()
                    .any(|target| canonical(scope.cfg, target) == name)
            }) {
                self.octopus_retry_reason = None;
                return;
            }
        }
        if has_octopus && crate::octopus::wants_octopus(scope.ledger, scope.cfg) {
            self.octopus_retry_reason = Some("章鱼未出目标装备");
        }
    }

    fn engrave(
        &mut self,
        ctx: &RuleContext,
        cfg: &EquipmentConfig,
        view: &EquipmentEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
        age: u64,
    ) -> RewardPlan {
        let data = &view.engraving;
        let target = ledger
            .item(GoalKind::Engraving)
            .filter(|goal| cfg.enabled && cfg.engraving_enabled && goal.remaining() > 0);
        let skip = || leaving(ActionTag::GearEngravingSkip, ENGRAVING_CANCEL);
        if target.is_none() || view.escaping || data.confirm_timed_out {
            self.engraving_choice = None;
            return skip();
        }
        if view.transaction_pending {
            return wait();
        }
        let slots = GearSlot::ALL
            .into_iter()
            .zip(data.slots)
            .filter(|(slot, _)| ledger.slot_engraving(*slot).is_none());
        if self.engraving_choice.is_none()
            && !slots
                .clone()
                .any(|(_, value)| matches!(value, EngravableSlot::Available(..)))
        {
            return if age < 2500
                && slots
                    .clone()
                    .any(|(_, slot)| slot == EngravableSlot::Unread)
            {
                wait()
            } else {
                skip()
            };
        }
        let options = if let Some(options) = &data.options {
            options.as_slice()
        } else if self
            .unread_engraving
            .is_some_and(|seq| seq != ctx.frame.sequence)
        {
            data.partial_options.as_slice()
        } else {
            self.unread_engraving = Some(ctx.frame.sequence);
            return wait();
        };
        let goal = target.unwrap();
        let eligible_slots = |strict: bool| {
            slots
                .clone()
                .filter(move |(s, _)| strict || !ledger.mark_reserved(*s))
        };
        let Some(choice) = &mut self.engraving_choice else {
            let Some(option) = goal
                .pending()
                .iter()
                .filter_map(|wanted| options.iter().find(|o| &o.name == wanted))
                .min_by_key(|opt| !required_mark(goal, Some(&opt.name)))
            else {
                return skip();
            };
            // Don't tap a preference just to back out when all usable slots
            // are reserved. An unread slot can still become available.
            if !required_mark(goal, Some(&option.name))
                && !eligible_slots(false).any(|(_, state)| state != EngravableSlot::Unavailable)
            {
                return skip();
            }
            let point = LogicalPoint::new(option.x, option.y);
            if !point.in_bounds() {
                return skip();
            }
            self.engraving_choice = Some(EngravingChoice {
                option: option.clone(),
                actor: cfg.actor,
                selected_at: ctx.now_ms,
                slot: None,
            });
            return same_page(point);
        };
        let age = ctx.now_ms.saturating_sub(choice.selected_at);
        if age < 500 {
            return wait();
        }
        if cfg.actor != choice.actor
            || !options.iter().any(|option| {
                option.name == choice.option.name
                    && option.x.abs_diff(choice.option.x) <= 3
                    && option.y.abs_diff(choice.option.y) <= 3
            })
        {
            self.engraving_choice = None;
            return skip();
        }
        if let Some((slot, x, y)) = choice.slot {
            if data.slots[slot_index(slot)] != EngravableSlot::Available(x, y)
                || data.ready != Some(true)
            {
                return if age < 2500 { wait() } else { skip() };
            }
            let Some(tx) = tx else { return wait() };
            let action =
                ActionSpec::transaction(ActionTag::GearEngravingConfirm, ENGRAVING_CONFIRM, tx)
                    .expect("fixed engraving confirmation");
            let fact = GoalFact::Engraving {
                slot,
                name: choice.option.name.clone(),
                in_place: true,
            };
            return RewardPlan::tracked(action, Some(fact), RewardProof::Pages(ENGRAVING_NEXT))
                .with_actor(cfg.actor);
        }
        let strict = required_mark(goal, Some(&choice.option.name));
        let slots = eligible_slots(strict);
        let preferred = if strict {
            slots
                .clone()
                .filter(|(_, evidence)| matches!(evidence, EngravableSlot::Available(..)))
                .filter_map(|(slot, evidence)| {
                    if ledger
                        .gear_targets(slot)
                        .iter()
                        .any(|name| octopus(canonical(cfg, name)))
                    {
                        Some((0, (slot, evidence)))
                    } else if view.s3_event_gear_first && ledger.unmarked_event_gear(slot) {
                        Some((1, (slot, evidence)))
                    } else {
                        None
                    }
                })
                .min_by_key(|(rank, _)| *rank)
                .map(|(_, slot)| slot)
        } else {
            None
        };
        for (slot, evidence) in preferred.into_iter().chain(slots) {
            match evidence {
                EngravableSlot::Unread if age < 2500 => return wait(),
                EngravableSlot::Available(x, y) => {
                    let Some(target_x) = x.checked_add(10) else {
                        continue;
                    };
                    let Some(target_y) = y.checked_add(10) else {
                        continue;
                    };
                    let point = LogicalPoint::new(target_x, target_y);
                    if !point.in_bounds() {
                        continue;
                    }
                    choice.slot = Some((slot, x, y));
                    choice.selected_at = ctx.now_ms;
                    return same_page(point);
                }
                _ => {}
            }
        }
        skip()
    }
}

pub(crate) fn slot_index(slot: GearSlot) -> usize {
    match slot {
        GearSlot::Weapon => 0,
        GearSlot::Armor => 1,
        GearSlot::Accessory => 2,
    }
}

struct ScanScope<'a> {
    cfg: &'a EquipmentConfig,
    ledger: &'a GoalLedger,
    marks: Option<&'a GoalItem>,
    progress_known: bool,
    s3_event_gear_first: bool,
}

impl ScanScope<'_> {
    fn wants_body(&self, slot: GearSlot, name: &GoalName) -> bool {
        self.ledger
            .need(GoalKind::Gear(slot))
            .is_some_and(|need| need.accepted.contains(&name))
    }

    fn target_octopus_slot(&self, slot: GearSlot) -> bool {
        self.cfg.s3_linked
            && self.marks.is_some()
            && self.ledger.item(GoalKind::Gear(slot)).is_some_and(|item| {
                item.accepted()
                    .iter()
                    .any(|name| octopus(canonical(self.cfg, name)))
            })
    }

    fn has_target_octopus(&self) -> bool {
        GearSlot::ALL
            .into_iter()
            .any(|slot| self.target_octopus_slot(slot))
    }

    fn octopus_slot(&self, name: &GoalName, shop: bool) -> Option<GearSlot> {
        GearSlot::ALL
            .into_iter()
            .find(|&slot| {
                self.target_octopus_slot(slot)
                    && self
                        .ledger
                        .item(GoalKind::Gear(slot))
                        .is_some_and(|goal| goal.accepted().contains(name))
            })
            .or_else(|| {
                (shop
                    && self.marks.is_some()
                    && name.as_str() == "混沌之识"
                    && self.ledger.gear_targets(GearSlot::Weapon).contains(&name))
                .then_some(GearSlot::Weapon)
            })
    }
}

// A shelf can only tell us whether inspection is worthwhile. A detail
// decision also needs a matching name and a transferable incoming item.
fn required_mark(goal: &GoalItem, mark: Option<&GoalName>) -> bool {
    goal.required_remaining() > 0
        && mark.is_none_or(|name| {
            goal.strict_pending()
                .unwrap_or_else(|| goal.pending())
                .contains(name)
        })
}

fn needs_gear(ledger: &GoalLedger, marks: Option<&GoalItem>) -> bool {
    marks.is_some_and(|goal| goal.remaining() > 0)
        || GearSlot::ALL
            .into_iter()
            .any(|slot| ledger.need(GoalKind::Gear(slot)).is_some())
}

pub(crate) fn canonical<'a>(cfg: &'a EquipmentConfig, name: &'a GoalName) -> &'a GoalName {
    cfg.aliases.get(name).unwrap_or(name)
}

impl EquipmentConfig {
    // gear_targets contains upgrades only. Keep the original list for
    // matching aliases, validating the slot and comparing mark carriers.
    pub(crate) fn listed_gear<'a>(
        &self,
        ledger: &'a GoalLedger,
        name: &GoalName,
    ) -> Option<(GearSlot, usize, &'a GoalName)> {
        let name = canonical(self, name);
        GearSlot::ALL.into_iter().find_map(|slot| {
            let body = ledger.item(GoalKind::Gear(slot))?;
            let (tier, wanted) = body
                .accepted()
                .iter()
                .enumerate()
                .find(|(_, n)| canonical(self, n) == name)?;
            Some((slot, tier, wanted))
        })
    }

    fn can_carry(
        &self,
        ledger: &GoalLedger,
        slot: GearSlot,
        body: &GoalItem,
        mark: Option<&GoalName>,
    ) -> bool {
        self.s3_linked
            && self.engraving_enabled
            && body.owned_gear().is_some_and(|owned| {
                !octopus(canonical(self, &owned.name)) && transfer_quality(owned.quality)
            })
            && ledger.item(GoalKind::Engraving).is_some_and(|goal| {
                required_mark(goal, mark) && ledger.required_slot_mark(slot).is_none()
            })
    }

    // Called only when the shelf name cannot improve the body. Unknown
    // carriers still need a detail check. Acquired gear cannot drop again.
    pub(crate) fn reject_mark_preview(&self, ledger: &GoalLedger, name: &GoalName) -> bool {
        let listed = self.listed_gear(ledger, name);
        let Some((slot, _, wanted)) = listed else {
            return GearSlot::ALL
                .into_iter()
                .any(|s| ledger.acquired_gear(s, name));
        };
        ledger.acquired_gear(slot, wanted)
            || ledger.item(GoalKind::Gear(slot)).is_some_and(|body| {
                body.has_priorities()
                    && body.owned_gear().is_some()
                    && (octopus(name) || !self.can_carry(ledger, slot, body, None))
            })
    }
}

fn transfer_quality(quality: Option<GearQuality>) -> bool {
    matches!(
        quality,
        Some(GearQuality::Common | GearQuality::Rare | GearQuality::Legendary)
    )
}

fn read_gear(
    scope: &ScanScope<'_>,
    evidence: &GearEvidence,
    shop: bool,
    prior: &mut Option<(GoalName, Option<GearSlot>, u64)>,
    seq: u64,
) -> GearRead {
    if evidence.identity == GearIdentity::Pending {
        return GearRead::Pending;
    }
    let unknown = evidence.identity != GearIdentity::Known || evidence.name.is_none();
    let mut name = evidence
        .name
        .clone()
        .filter(|_| !unknown)
        .unwrap_or_else(|| "■".into());
    let listed = scope.cfg.listed_gear(scope.ledger, &name);
    if let Some((_, _, wanted)) = listed {
        name = wanted.clone();
    }
    let slot = evidence.slot;
    let target_slot = scope.octopus_slot(&name, shop);
    let is_octopus = octopus(canonical(scope.cfg, &name));
    let other_octopus = target_slot.is_none() && scope.has_target_octopus() && is_octopus;
    let quality = if is_octopus {
        Some(GearQuality::Mythic)
    } else {
        evidence.quality
    };
    let mark = evidence.mark.clone();
    let mut excluded = false;
    let mut reserved = false;
    let mut unknown_mark = false;
    if let Some(target) = scope.marks.filter(|_| !other_octopus) {
        if slot.is_none() {
            return if scope.cfg.debug && unknown {
                GearRead::Blocked
            } else {
                GearRead::Pending
            };
        }
        let existing = target_slot
            .or(slot)
            .and_then(|slot| scope.ledger.slot_engraving(slot));
        let protected = existing.filter(|name| target.accepted().contains(name));
        let skip_mark = target_slot.is_some()
            && target_slot == slot
            && protected.is_none()
            && target.remaining() == 0
            && scope.progress_known;
        unknown_mark = !skip_mark && mark.unread();
        if unknown_mark
            && prior
                .as_ref()
                .is_none_or(|row| row.0 != name || row.1 != slot || row.2 == seq)
        {
            *prior = Some((name, slot, seq));
            return GearRead::Pending;
        }
        let preset = slot
            .and_then(|slot| scope.ledger.item(GoalKind::Gear(slot)))
            .is_some_and(|item| item.accepted().contains(&name));
        let off_target = mark
            .name()
            .is_none_or(|name| !target.pending().contains(name));
        excluded = if shop && unknown_mark {
            true
        } else if unknown_mark {
            protected.is_some() || target_slot.is_some() || preset && target.remaining() > 0
        } else if target_slot.is_some() && target_slot != slot {
            true
        } else {
            let supplies_required = mark.name().is_some_and(|m| required_mark(target, Some(m)));
            let can_mark_later = !shop
                && scope.s3_event_gear_first
                && slot.is_some_and(|slot| {
                    crate::season_s3::event_gear(slot, &name) && scope.wants_body(slot, &name)
                });
            reserved = scope.cfg.s3_linked
                && !supplies_required
                && !can_mark_later
                && (preset || !off_target)
                && slot.is_some_and(|s| scope.ledger.mark_reserved(s));
            reserved
                || protected.is_some_and(|old| !mark.inherits(old))
                    && slot.is_some_and(|s| {
                        scope.ledger.required_slot_mark(s).is_some()
                            || !(scope.wants_body(s, &name) || supplies_required)
                    })
        };
    }
    excluded |= slot.is_some_and(|s| scope.ledger.acquired_gear(s, &name))
        || listed.is_some_and(|(expected, _, _)| slot.is_some_and(|actual| actual != expected));
    let mut facts = if excluded || other_octopus {
        Vec::new()
    } else {
        gear_facts(scope, &name, slot, mark.name(), quality)
    };
    if unknown {
        facts.retain(|fact| matches!(fact, GoalFact::Engraving { .. }));
        if (facts.is_empty() || quality.is_none())
            && (scope.cfg.debug
                || evidence.identity == GearIdentity::Ambiguous && !scope.cfg.supplemental)
        {
            return GearRead::Blocked;
        }
    } else if scope.cfg.debug && unknown_mark {
        return GearRead::Blocked;
    }
    let rank = listed.map_or((2, 0), |(slot, tier, _)| {
        (
            u8::from(
                scope
                    .ledger
                    .item(GoalKind::Gear(slot))
                    .is_some_and(|item| item.remaining() == 0),
            ),
            tier,
        )
    });
    GearRead::Ready(Candidate {
        name,
        slot,
        quality,
        mark,
        unknown: unknown || unknown_mark,
        facts,
        excluded,
        other_octopus,
        target_octopus: is_octopus && target_slot.is_some(),
        reserved,
        rank,
    })
}

fn gear_facts(
    scope: &ScanScope<'_>,
    name: &GoalName,
    slot: Option<GearSlot>,
    mark: Option<&GoalName>,
    quality: Option<GearQuality>,
) -> Vec<GoalFact> {
    let body = slot.and_then(|slot| scope.ledger.item(GoalKind::Gear(slot)));
    let current = slot.and_then(|s| scope.ledger.slot_engraving(s));
    let owned_mark = scope
        .marks
        .is_some_and(|goal| current.is_some_and(|old| goal.accepted().contains(old)));
    // read_gear has already rejected any loss of required progress.
    let wants_mark = scope.marks.is_some_and(|goal| {
        mark != current
            && mark.is_some_and(|new| goal.pending().contains(new))
            && (!owned_mark || required_mark(goal, mark))
    });
    let active_body = GearSlot::ALL
        .into_iter()
        .find(|&slot| scope.wants_body(slot, name));
    if let Some(slot) = slot {
        if let Some(body) = body.filter(|body| body.remaining() == 0) {
            let listed = body.accepted().contains(name);
            let downgrade = body.has_priorities()
                && body.owned_gear().is_some_and(|owned| &owned.name != name)
                && scope.ledger.gear_priority(slot, name).is_none();
            if !listed && body.required() {
                return Vec::new();
            }
            if (!listed || downgrade)
                && !(wants_mark
                    && name.as_str() != "■"
                    && transfer_quality(quality)
                    && scope.cfg.can_carry(scope.ledger, slot, body, mark))
            {
                return Vec::new();
            }
        }
        if quality == Some(GearQuality::Mythic) {
            if !scope.ledger.mythic_allowed(slot) {
                return Vec::new();
            }
            if scope.marks.is_some()
                && scope.cfg.s3_linked
                && active_body.is_none()
                && GearSlot::ALL.into_iter().any(|other| {
                    other != slot
                        && scope
                            .ledger
                            .live(GoalKind::Gear(other))
                            .is_some_and(|need| {
                                need.item.required()
                                    && need.item.remaining() > 0
                                    && need.accepted.iter().any(|name| {
                                        octopus(canonical(scope.cfg, name))
                                            || name.as_str() == "混沌骰子"
                                    })
                            })
                })
            {
                return Vec::new();
            }
        }
        if !wants_mark
            && body.is_some_and(|item| item.has_priorities() && item.owned_gear().is_some())
            && scope.ledger.gear_priority(slot, name).is_none()
        {
            return Vec::new();
        }
    }
    if scope.marks.is_some_and(|goal| {
        slot.is_none()
            || goal.remaining() > 0
                && !owned_mark
                && goal.total() == 3
                && !wants_mark
                && !(scope.cfg.s3_linked && active_body.is_some())
    }) {
        return Vec::new();
    }
    let mut facts = Vec::new();
    if wants_mark && let (Some(slot), Some(mark)) = (slot, mark) {
        facts.push(GoalFact::Engraving {
            slot,
            name: mark.clone(),
            in_place: false,
        });
    }
    if let Some(slot) = GearSlot::ALL.into_iter().find(|&slot| {
        scope.wants_body(slot, name)
            || wants_mark
                && scope
                    .ledger
                    .item(GoalKind::Gear(slot))
                    .is_some_and(|item| item.accepted().contains(name))
    }) {
        let quality = scope
            .ledger
            .item(GoalKind::Gear(slot))
            .is_some_and(GoalItem::has_priorities)
            .then_some(quality)
            .flatten();
        facts.push(GoalFact::Gear {
            slot,
            name: name.clone(),
            quality,
            unknown: false,
        });
    }
    facts
}
