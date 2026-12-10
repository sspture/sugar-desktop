//! Equipment selection, shop detail checks, and the three-step in-place engraving flow.
use std::collections::BTreeMap;

use crate::{
    ActionSpec, ActionTag, Completion, GearQuality, GearSlot, GoalActor, GoalFact, GoalItem,
    GoalKind, GoalLedger, GoalName, LogicalPoint, PageId, PageVisit, RuleContext, TransactionId,
    reward_flow::{RewardPlan, RewardProof},
    reward_handlers::{
        RecipientTarget, escape_menu, leave_recipient, leaving, same_page, stop, tap, wait,
    },
};

const OFFER_POINTS: [LogicalPoint; 2] = [LogicalPoint::new(401, 166), LogicalPoint::new(401, 406)];
const OFFER_CONFIRM: LogicalPoint = LogicalPoint::new(1130, 669);
const OFFER_REFINE: LogicalPoint = LogicalPoint::new(870, 669);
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
    pub s3_progress_known: bool,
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
    visit: Option<PageVisit>,
    entered_at: u64,
    unread: [Option<(GoalName, Option<GearSlot>, u64)>; 3],
    unread_engraving: Option<u64>,
    offer_selected_at: Option<(u64, bool)>,
    held_offer: bool,
    recipient: Option<RecipientTarget>,
    engraving_choice: Option<EngravingChoice>,
    pub first_floor_octopus_seen: bool,
    pub first_floor_octopus_unread: bool,
    pub octopus_retry_pending: bool,
}

impl EquipmentState {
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
            self.entered_at = ctx.now_ms;
            self.unread = Default::default();
            self.unread_engraving = None;
            self.offer_selected_at = None;
            self.recipient = None;
            self.engraving_choice = None;
        }
        let age = ctx.now_ms.saturating_sub(self.entered_at);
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
            return Some(self.offer(ctx, cfg, view, ledger, marks));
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
            progress_known: view.s3_progress_known && !ledger.progress_unknown(),
        };
        let candidate = match read_gear(
            &scope,
            &view.recipient,
            shop,
            &mut self.unread[2],
            ctx.frame.sequence,
        ) {
            GearRead::Pending if !cfg.debug && age >= 2_500 => {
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
        if !shop && let Some(plan) = self.refresh(&scope, view, std::slice::from_ref(&candidate)) {
            return Some(plan);
        }
        if candidate.excluded
            || candidate.other_octopus
            || shop && view.engraving_only_shop && candidate.mark_fact().is_none()
        {
            let mut plan = leave_recipient(true, shop, age);
            plan.commit.reject_wrong_shop_engraving = shop
                && view.engraving_only_shop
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
    ) -> RewardPlan {
        if let Some((selected_at, held)) = self.offer_selected_at {
            if view.transaction_pending || ctx.now_ms.saturating_sub(selected_at) < 500 {
                return wait();
            }
            self.held_offer = held;
            return tap(
                ActionTag::SimpleRewardConfirm,
                OFFER_CONFIRM,
                Completion::Departed,
            );
        }
        if !cfg.enabled || !needs_gear(ledger, marks) && !cfg.supplemental {
            self.held_offer = false;
            return leaving(ActionTag::RefineFreeEquipment, OFFER_REFINE);
        }
        let scope = ScanScope {
            cfg,
            ledger,
            marks,
            progress_known: view.s3_progress_known && !ledger.progress_unknown(),
        };
        let priorities = GearSlot::ALL.into_iter().any(|slot| {
            ledger
                .item(GoalKind::Gear(slot))
                .is_some_and(GoalItem::has_priorities)
        });
        let ranked = priorities
            || marks.is_some_and(|goal| goal.remaining() > 0)
            || scope.has_target_octopus();
        let mut candidates = Vec::new();
        for (index, evidence) in view.offer.iter().enumerate() {
            match read_gear(
                &scope,
                evidence,
                false,
                &mut self.unread[index],
                ctx.frame.sequence,
            ) {
                GearRead::Ready(candidate) if !ranked && !candidate.facts.is_empty() => {
                    return self.select_offer(ctx, index, true);
                }
                GearRead::Ready(candidate) => candidates.push(candidate),
                GearRead::Pending => return wait(),
                GearRead::Blocked => return stop(),
            }
        }
        if let Some(plan) = self.refresh(&scope, view, &candidates) {
            return plan;
        }
        let choice = candidates
            .iter()
            .enumerate()
            .filter(|(_, candidate)| !candidate.facts.is_empty())
            .min_by_key(|(_, candidate)| {
                let mark = candidate.mark_fact();
                let prepared = mark.is_some_and(|(_, slot)| scope.target_octopus_slot(slot));
                let strict = mark.is_some_and(|(mark, _)| {
                    marks
                        .and_then(GoalItem::strict_pending)
                        .is_some_and(|pending| pending.contains(mark))
                });
                (
                    !candidate.target_octopus,
                    mark.is_none(),
                    !prepared,
                    !strict,
                    candidate.rank,
                )
            });
        if let Some((index, _)) = choice {
            return self.select_offer(ctx, index, true);
        }
        let preview = candidates.iter().position(|candidate| {
            !candidate.other_octopus
                && !candidate.excluded
                && candidate.slot.is_some()
                && candidate
                    .quality
                    .is_some_and(|quality| quality != GearQuality::Mythic)
        });
        if cfg.supplemental
            && let Some(index) = preview
        {
            return self.select_offer(ctx, index, true);
        }
        self.held_offer = false;
        leaving(ActionTag::RefineFreeEquipment, OFFER_REFINE)
    }

    fn select_offer(&mut self, ctx: &RuleContext, index: usize, held: bool) -> RewardPlan {
        self.offer_selected_at = Some((ctx.now_ms, held));
        let mut plan = same_page(OFFER_POINTS[index]);
        plan.commit.consume_opening = true;
        plan
    }

    fn refresh(
        &mut self,
        scope: &ScanScope<'_>,
        view: &EquipmentEvidence,
        offers: &[Candidate],
    ) -> Option<RewardPlan> {
        if !scope.cfg.octopus_retry
            || view.prior_page == Some(PageId::Shop)
            || offers.iter().any(|row| row.unknown)
            || !offers
                .iter()
                .any(|row| octopus(canonical(scope.cfg, &row.name)))
        {
            return None;
        }
        let needs_octopus = GearSlot::ALL.into_iter().any(|slot| {
            scope
                .ledger
                .gear_targets(slot)
                .iter()
                .any(|name| octopus(canonical(scope.cfg, name)))
        });
        let got_octopus = offers.iter().any(|row| {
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
            return None;
        }
        if scope.cfg.s3_linked {
            if view.transaction_pending {
                return Some(wait());
            }
            let reserved = offers.iter().any(|row| {
                row.target_octopus
                    && row.reserved
                    && row.slot.is_some_and(|slot| {
                        scope
                            .ledger
                            .item(GoalKind::Gear(slot))
                            .is_some_and(GoalItem::required)
                    })
            });
            if !reserved {
                match view.refresh {
                    FreeEquipmentRefresh::Unread => return Some(wait()),
                    FreeEquipmentRefresh::Available(position) => {
                        return Some(tap(
                            ActionTag::SimpleRewardConfirm,
                            position,
                            Completion::Advanced,
                        ));
                    }
                    FreeEquipmentRefresh::Unavailable => {}
                }
            }
        }
        self.octopus_retry_pending = true;
        None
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
        let Some(choice) = &mut self.engraving_choice else {
            let Some(option) = target
                .unwrap()
                .pending()
                .iter()
                .find_map(|wanted| options.iter().find(|o| &o.name == wanted))
            else {
                return skip();
            };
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
        for (slot, evidence) in slots {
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

    fn mark_reserved(&self, slot: GearSlot, target: &GoalItem) -> bool {
        let Some(body) = self.ledger.item(GoalKind::Gear(slot)) else {
            return false;
        };
        if !self.cfg.s3_linked
            || !self.progress_known
            || target.remaining() == 0
            || body.remaining() == 0
        {
            return false;
        }
        let available = GearSlot::ALL
            .into_iter()
            .filter(|&other| {
                other != slot
                    && self
                        .ledger
                        .slot_engraving(other)
                        .is_none_or(|name| !target.accepted().contains(name))
                    && self
                        .ledger
                        .item(GoalKind::Gear(other))
                        .is_none_or(|body| body.remaining() > 0)
            })
            .count() as u32;
        target.required_remaining() > available
            || !body.required() && target.remaining() > available
    }

    fn carrier(&self, slot: GearSlot, body: &GoalItem, mark: Option<&GoalName>) -> bool {
        let Some(goal) = self.marks else { return false };
        let acceptable = goal.strict_pending().unwrap_or_else(|| goal.pending());
        self.cfg.s3_linked
            && goal.required_remaining() > 0
            && mark.is_some_and(|name| acceptable.contains(name))
            && body.owned_gear().is_some_and(|owned| {
                !octopus(canonical(self.cfg, &owned.name)) && transfer_quality(owned.quality)
            })
            && self
                .ledger
                .slot_engraving(slot)
                .is_none_or(|existing| !goal.accepted().contains(existing))
    }
}

fn needs_gear(ledger: &GoalLedger, marks: Option<&GoalItem>) -> bool {
    marks.is_some_and(|goal| goal.remaining() > 0)
        || GearSlot::ALL
            .into_iter()
            .any(|slot| ledger.need(GoalKind::Gear(slot)).is_some())
}

fn octopus(name: &GoalName) -> bool {
    matches!(
        name.as_str(),
        "混沌之识" | "乱世之触" | "怪异之壳" | "灾难之像" | "随机之球" | "乱数球体" | "错乱之骰"
    )
}

fn canonical<'a>(cfg: &'a EquipmentConfig, name: &'a GoalName) -> &'a GoalName {
    cfg.aliases.get(name).unwrap_or(name)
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
    for slot in GearSlot::ALL {
        if let Some(wanted) = scope.ledger.need(GoalKind::Gear(slot)).and_then(|need| {
            need.accepted
                .into_iter()
                .find(|wanted| canonical(scope.cfg, wanted) == canonical(scope.cfg, &name))
        }) {
            name = wanted.clone();
        }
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
        } else if let Some(existing) = protected {
            !mark.inherits(existing)
        } else if mark == EngravingRead::Blank && preset {
            reserved = slot.is_some_and(|slot| scope.mark_reserved(slot, target));
            reserved
        } else if target_slot.is_some() {
            !skip_mark
                && off_target
                && mark != EngravingRead::Blank
                && (target.remaining() > 0
                    || mark
                        .name()
                        .is_none_or(|name| !target.accepted().contains(name)))
        } else {
            preset && !is_octopus && target.remaining() > 0 && off_target
        };
    }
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
    let rank = facts
        .iter()
        .filter_map(|fact| match fact {
            GoalFact::Gear { slot, name, .. } => scope.ledger.gear_priority(*slot, name),
            _ => None,
        })
        .min()
        .unwrap_or((2, 0));
    GearRead::Ready(Candidate {
        name,
        slot,
        quality,
        mark,
        unknown: unknown || unknown_mark,
        facts,
        excluded,
        other_octopus,
        target_octopus: target_slot.is_some(),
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
    let owned_mark = scope.marks.is_some_and(|goal| {
        slot.and_then(|slot| scope.ledger.slot_engraving(slot))
            .is_some_and(|mark| goal.accepted().contains(mark))
    });
    let wants_mark = scope.marks.is_some_and(|goal| {
        !owned_mark
            && goal.remaining() > 0
            && mark.is_some_and(|mark| goal.pending().contains(mark))
    });
    let active_body = GearSlot::ALL
        .into_iter()
        .find(|&slot| scope.wants_body(slot, name));
    if let Some(slot) = slot {
        if let Some(body) = body.filter(|body| body.remaining() == 0) {
            let invalid_replacement = !body.accepted().contains(name)
                && !(wants_mark
                    && name.as_str() != "■"
                    && transfer_quality(quality)
                    && scope.carrier(slot, body, mark));
            let downgrade = body.has_priorities()
                && body.owned_gear().is_some_and(|owned| &owned.name != name)
                && scope.ledger.gear_priority(slot, name).is_none();
            if invalid_replacement || body.accepted().contains(name) && downgrade {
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
