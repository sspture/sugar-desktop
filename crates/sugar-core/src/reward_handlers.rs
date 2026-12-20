//! Shared confirmation for free and shop card and equipment recipients.
use crate::{
    ActionSpec, ActionTag, Completion, GoalActor, GoalFact, GoalKind, GoalLedger, GoalName,
    LogicalPoint, PageId, PageVisit, PauseReason, RuleContext, RuleDecision, TransactionId,
    reward_equipment::{EngravingRead, GearEvidence, GearIdentity, GearWearEvidence},
    reward_flow::{RewardPlan, RewardProof, RewardReadback},
    route_shop::Match,
};

const CONFIRM: LogicalPoint = LogicalPoint::new(1130, 669);
const PURCHASE: LogicalPoint = LogicalPoint::new(730, 669);
const REJECT: LogicalPoint = LogicalPoint::new(480, 669);
const SKIP_CARD: LogicalPoint = LogicalPoint::new(915, 669);
pub(crate) const REFINE: LogicalPoint = LogicalPoint::new(1000, 669);
pub(crate) const ESCAPE_MENU: LogicalPoint = LogicalPoint::new(1220, 41);

const FREE_GEAR_NEXT: &[PageId] = &[
    PageId::Story,
    PageId::Route,
    PageId::Battle,
    PageId::Event,
    PageId::Safety,
    PageId::Settlement,
    PageId::CheckpointNotice,
    PageId::OpeningDestiny,
    PageId::CharacterFlash,
    PageId::CharacterCopy,
    PageId::CardOffer,
    PageId::TrainingCard,
    PageId::CardRecipient,
    PageId::FlashList,
    PageId::Conversion,
    PageId::Removal,
    PageId::CopyList,
    PageId::EquipmentOffer,
    PageId::Dice,
    PageId::ExplorationResult,
    PageId::StorageList,
    PageId::CollapseNotice,
    PageId::TabooOffer,
    PageId::MaskOffer,
    PageId::MaskEngraving,
    PageId::DesireReward,
    PageId::MemoryOffer,
    PageId::PromiseOffer,
    PageId::Workshop,
    PageId::MemoryReplacement,
    PageId::MemoryUpgrade,
    PageId::FlashEffect,
    PageId::FlashEffectNext,
];
const FREE_CARD_ANY_NEXT: &[PageId] = &[
    PageId::Story,
    PageId::ItemReceipt,
    PageId::Route,
    PageId::Battle,
    PageId::Event,
    PageId::Safety,
    PageId::Settlement,
    PageId::CheckpointNotice,
    PageId::OpeningDestiny,
    PageId::CharacterFlash,
    PageId::CharacterCopy,
    PageId::CardOffer,
    PageId::TrainingCard,
    PageId::FlashList,
    PageId::Conversion,
    PageId::Removal,
    PageId::CopyList,
    PageId::EquipmentOffer,
    PageId::EquipmentRecipient,
    PageId::Dice,
    PageId::ExplorationResult,
    PageId::StorageList,
    PageId::CollapseNotice,
    PageId::TabooOffer,
    PageId::MaskOffer,
    PageId::MaskEngraving,
    PageId::DesireReward,
    PageId::MemoryOffer,
    PageId::PromiseOffer,
    PageId::Workshop,
    PageId::MemoryReplacement,
    PageId::MemoryUpgrade,
    PageId::FlashEffect,
    PageId::FlashEffectNext,
];
const FREE_CARD_NAMED_NEXT: &[PageId] = &[
    PageId::Story,
    PageId::Route,
    PageId::Battle,
    PageId::Event,
    PageId::Safety,
    PageId::Settlement,
    PageId::CheckpointNotice,
    PageId::OpeningDestiny,
    PageId::CharacterFlash,
    PageId::CharacterCopy,
    PageId::CardOffer,
    PageId::TrainingCard,
    PageId::FlashList,
    PageId::Conversion,
    PageId::Removal,
    PageId::CopyList,
    PageId::EquipmentOffer,
    PageId::EquipmentRecipient,
    PageId::Dice,
    PageId::ExplorationResult,
    PageId::StorageList,
    PageId::CollapseNotice,
    PageId::TabooOffer,
    PageId::MaskOffer,
    PageId::MaskEngraving,
    PageId::DesireReward,
    PageId::MemoryOffer,
    PageId::PromiseOffer,
    PageId::Workshop,
    PageId::MemoryReplacement,
    PageId::MemoryUpgrade,
    PageId::FlashEffect,
    PageId::FlashEffectNext,
];

#[derive(Clone, Debug)]
pub struct RecipientConfig {
    pub actor: GoalActor,
    pub enabled: bool,
    pub debug: bool,
    pub taboo: Option<GoalName>,
    pub desire_target: Option<GoalName>,
}

impl Default for RecipientConfig {
    fn default() -> Self {
        Self {
            actor: GoalActor::Top,
            enabled: false,
            debug: false,
            taboo: None,
            desire_target: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecipientTitle {
    Memory {
        expected: GoalName,
        allow_unread: bool,
    },
    PendingMemory,
    Taboo(GoalName),
    OpeningNeutral(GoalName),
    EventCard(GoalName),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecipientShop {
    Card { planned: Option<GoalName> },
    Desire { planned: GoalName },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RemovalLock {
    #[default]
    None,
    QueuedEvent,
    Entered,
    Submitted,
    Interrupted,
    Other,
}

#[derive(Clone, Debug, Default)]
pub struct RecipientEvidence {
    pub prior_page: Option<PageId>,
    pub held_card: Option<RecipientTarget>,
    pub gear_target: Option<RecipientTarget>,
    pub gear_detail: Option<GearEvidence>,
    pub shop_preview: bool,
    pub shop: Option<RecipientShop>,
    pub selected: [Option<bool>; 3],
    pub free_ready: Option<bool>,
    pub paid_ready: Option<bool>,
    pub free_leave_ready: bool,
    pub escape_menu: Option<bool>,
    pub mandatory: bool,
    pub card_title: Option<GoalName>,
    pub event_card_title: Option<GoalName>,
    pub event_card: Option<RecipientTarget>,
    pub event_card_expected: bool,
    pub memory_title: Option<GoalName>,
    pub taboo_title: Option<GoalName>,
    pub desire_title: Option<GoalName>,
    pub desire_available: [Option<bool>; 3],
    pub exempt: bool,
    pub escaping: bool,
    pub expect_opening_card: bool,
    pub payment_pending: bool,
    pub event_removal: RemovalLock,
    pub route_removal_pending: bool,
    pub free_gear_fixed_through_removal: bool,
    pub free_confirm_failed: bool,
    pub readback: RewardReadback,
}

impl RecipientEvidence {
    fn conflicting_selection(&self) -> bool {
        self.selected.iter().filter(|s| **s == Some(true)).count() > 1
    }

    fn memory_name(&self) -> Option<&str> {
        self.memory_title
            .as_ref()
            .map(GoalName::as_str)
            .or_else(|| {
                self.card_title
                    .as_ref()
                    .and_then(crate::reward_flow::memory_card_name)
            })
    }

    pub fn permits_queued_removal(&self, gear: bool, paid: bool) -> bool {
        gear && !paid
            && self.free_gear_fixed_through_removal
            && self.event_removal == RemovalLock::QueuedEvent
    }

    pub fn locked(&self, gear: bool, paid: bool) -> bool {
        self.payment_pending
            || self.route_removal_pending
            || self.event_removal != RemovalLock::None && !self.permits_queued_removal(gear, paid)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecipientTarget {
    pub actor: GoalActor,
    pub facts: Vec<GoalFact>,
    title: Option<RecipientTitle>,
    wear: Option<GearWearEvidence>,
    temporary: bool,
    desire: Option<GoalName>,
}

impl RecipientTarget {
    fn memory_title_matches(&self, view: &RecipientEvidence) -> Option<bool> {
        let Some(RecipientTitle::Memory { expected, .. }) = &self.title else {
            return None;
        };
        view.memory_name().map(|seen| seen == expected.as_str())
    }

    fn resolve_pending_memory(&mut self, view: &RecipientEvidence, ledger: &GoalLedger) {
        if self.title == Some(RecipientTitle::PendingMemory)
            && let Some(seen) = view.memory_name()
            && let Some(fact) = crate::power_handlers::named_memory(ledger, seen)
        {
            self.facts = vec![fact];
            self.title = Some(RecipientTitle::Memory {
                expected: seen.into(),
                allow_unread: true,
            });
        }
    }

    pub fn card(actor: GoalActor, facts: Vec<GoalFact>) -> Self {
        Self {
            actor,
            facts,
            title: None,
            wear: None,
            temporary: false,
            desire: None,
        }
    }

    pub fn gear(actor: GoalActor, facts: Vec<GoalFact>, wear: Option<GearWearEvidence>) -> Self {
        Self {
            wear,
            ..Self::card(actor, facts)
        }
    }

    pub fn with_title(mut self, title: RecipientTitle) -> Self {
        self.title = Some(title);
        self
    }

    pub fn temporary(mut self) -> Self {
        self.temporary = true;
        self
    }

    fn desire(actor: GoalActor, name: GoalName) -> Self {
        Self {
            desire: Some(name),
            ..Self::card(actor, Vec::new())
        }
    }
}

#[derive(Clone, Debug)]
struct SelectedRecipient {
    target: RecipientTarget,
    memory_title_conflict: bool,
    gear_detail: Option<GearEvidence>,
    selected_at: u64,
    retries: u8,
    free_card_tx: Option<TransactionId>,
}

enum RecipientDecline {
    Wait,
    Leave,
    Menu,
}

#[derive(Clone, Debug, Default)]
pub struct RecipientState {
    visit: Option<PageVisit>,
    entered_at: u64,
    active: Option<SelectedRecipient>,
    paid_canceled: Option<PageVisit>,
}

impl RecipientState {
    pub fn reset_selection(&mut self) {
        self.active = None;
    }

    pub fn verified_cancel(&mut self, visit: PageVisit, paid: bool) {
        if self.visit == Some(visit) {
            self.reset_selection();
        }
        if paid {
            self.paid_canceled = Some(visit);
        }
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &RecipientConfig,
        view: &RecipientEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        let gear = match ctx.frame.page {
            PageId::CardRecipient => false,
            PageId::EquipmentRecipient => true,
            _ => return None,
        };
        if self.visit != Some(ctx.visit) {
            self.visit = Some(ctx.visit);
            self.entered_at = ctx.now_ms;
            self.active = None;
        }
        let age = ctx.now_ms.saturating_sub(self.entered_at);
        let subtype = ctx.frame.subtype.unwrap_or(0);
        let paid = subtype == if gear { 1 } else { 2 };
        let mandatory = !gear && subtype == 0 && view.mandatory;
        if !ctx.frame.is_complete() || subtype > if gear { 1 } else { 2 } {
            return Some(wait());
        }
        if cfg.enabled && view.escaping && !mandatory {
            self.active = None;
            return Some(if view.escape_menu == Some(true) {
                escape_menu()
            } else {
                leave_recipient(gear, paid, age)
            });
        }
        if paid && self.paid_canceled == Some(ctx.visit) {
            self.active = None;
            return Some(leave_recipient(gear, true, age));
        }
        if gear && self.active.is_none() && view.gear_target.is_none() {
            return None;
        }
        if !paid && view.locked(gear, paid) {
            return Some(wait());
        }
        if !paid && view.free_confirm_failed {
            self.active = None;
            return Some(unresponsive_recipient(cfg, view, gear, false, age));
        }
        if let Some(choice) = &mut self.active {
            let detail = choice
                .gear_detail
                .as_ref()
                .map(|before| before.matches_detail(view.gear_detail.as_ref()));
            if gear && !paid && detail == Some(Match::No) {
                // Another free reward can use this same page. Let EquipmentState
                // evaluate the visible item again on this frame.
                self.active = None;
                return None;
            }
            if paid {
                let check = if gear && view.conflicting_selection() {
                    Match::No
                } else if let Some(result) = detail {
                    result
                } else if let Some(expected) = &choice.target.desire {
                    match &view.desire_title {
                        Some(seen) if seen == expected => Match::Yes,
                        Some(seen) if !matches!(seen.as_str().trim(), "" | "■") => Match::No,
                        _ => Match::Unread,
                    }
                } else {
                    Match::Yes
                };
                let elapsed = ctx.now_ms.saturating_sub(choice.selected_at);
                match check {
                    Match::Unread if elapsed < 2000 => return Some(wait()),
                    Match::No | Match::Unread => {
                        self.verified_cancel(ctx.visit, true);
                        return Some(leave_recipient(gear, true, age));
                    }
                    Match::Yes => {}
                }
            }
            let plan = Self::confirm(ctx, cfg, view, ledger, tx, choice, age, gear, paid);
            return Some(plan);
        }
        let target = if gear {
            view.gear_target.clone().map(Ok)
        } else {
            Some(Self::card_target(cfg, view, ledger, age, mandatory, paid))
        };
        match target? {
            Ok(mut target) => {
                target.resolve_pending_memory(view, ledger);
                let point = actor_point(gear, target.actor);
                self.active = Some(SelectedRecipient {
                    memory_title_conflict: target.memory_title_matches(view) == Some(false),
                    target,
                    gear_detail: view.gear_detail.clone(),
                    selected_at: ctx.now_ms,
                    retries: 0,
                    free_card_tx: None,
                });
                let mut plan = same_page(point);
                plan.commit.consume_opening = !paid;
                Some(plan)
            }
            Err(RecipientDecline::Wait) => Some(wait()),
            Err(RecipientDecline::Leave) => Some(leave_recipient(false, paid, age)),
            Err(RecipientDecline::Menu) => Some(escape_menu()),
        }
    }

    fn card_target(
        cfg: &RecipientConfig,
        view: &RecipientEvidence,
        ledger: &GoalLedger,
        age: u64,
        mandatory: bool,
        paid: bool,
    ) -> Result<RecipientTarget, RecipientDecline> {
        if paid {
            if let Some(RecipientShop::Desire { planned }) = &view.shop {
                if cfg.desire_target.as_ref() != Some(planned)
                    || (view.desire_available.contains(&Some(true))
                        && view.desire_available[actor_index(cfg.actor)] == Some(false))
                {
                    return Err(RecipientDecline::Leave);
                }
                let Some(observed) = &view.desire_title else {
                    return Err(if age < 2000 {
                        RecipientDecline::Wait
                    } else {
                        RecipientDecline::Leave
                    });
                };
                return if observed == planned {
                    Ok(RecipientTarget::desire(cfg.actor, planned.clone()))
                } else {
                    Err(RecipientDecline::Leave)
                };
            }
            let planned = match &view.shop {
                Some(RecipientShop::Card { planned }) => {
                    planned.as_ref().filter(|name| name.as_str() != "■")
                }
                _ => None,
            };
            let goal = cfg.enabled.then(|| ledger.need(GoalKind::Card)).flatten();
            if goal.is_none()
                || planned.is_some_and(|name| {
                    !ledger
                        .item(GoalKind::Card)
                        .is_some_and(|item| item.pending().contains(name))
                })
            {
                return Err(RecipientDecline::Leave);
            }
            let Some(title) = view.card_title.as_ref().filter(|name| name.as_str() != "■") else {
                return Err(if age < 2000 {
                    RecipientDecline::Wait
                } else {
                    RecipientDecline::Leave
                });
            };
            if planned.is_some_and(|name| title != name)
                || !goal.is_some_and(|goal| goal.item.pending().contains(title))
            {
                return Err(RecipientDecline::Leave);
            }
            return Ok(RecipientTarget::card(
                cfg.actor,
                vec![GoalFact::Card(title.clone())],
            ));
        }
        if mandatory
            && cfg.enabled
            && !view.escaping
            && !view.expect_opening_card
            && let Some(taboo) = cfg
                .taboo
                .as_ref()
                .filter(|name| ledger.wants(GoalKind::Taboo, Some(name)))
        {
            if view.taboo_title.as_ref() == Some(taboo) {
                return Ok(
                    RecipientTarget::card(cfg.actor, vec![GoalFact::Taboo(taboo.clone())])
                        .with_title(RecipientTitle::Taboo(taboo.clone())),
                );
            }
            if view.taboo_title.is_none() && age < 1500 {
                return Err(RecipientDecline::Wait);
            }
        }
        if let Some(event) = &view.event_card {
            return Ok(event.clone());
        }
        if view.event_card_expected
            && view
                .event_card_title
                .as_ref()
                .or(view.card_title.as_ref())
                .is_none_or(|title| title.as_str() == "■")
            && age < 2000
        {
            return Err(RecipientDecline::Wait);
        }
        if view.expect_opening_card && view.escape_menu == Some(true) {
            return Err(RecipientDecline::Menu);
        }
        // The title can settle after the actor is selected. Keep the originating
        // memory with that selection and verify its title at confirmation.
        let held = view.held_card.as_ref();
        if let Some(RecipientTitle::OpeningNeutral(expected)) =
            held.and_then(|held| held.title.as_ref())
            && view.card_title.as_ref() != Some(expected)
        {
            return Err(
                if view
                    .card_title
                    .as_ref()
                    .is_none_or(|title| title.as_str() == "■")
                    && (cfg.debug || age < 2000)
                {
                    RecipientDecline::Wait
                } else {
                    RecipientDecline::Leave
                },
            );
        }
        let inherited = view.exempt
            || matches!(
                view.prior_page,
                Some(PageId::Shop | PageId::CardOffer | PageId::TrainingCard | PageId::MemoryOffer)
            );
        if cfg.enabled && !view.expect_opening_card && (held.is_some() || inherited) {
            return Ok(held
                .cloned()
                .unwrap_or_else(|| RecipientTarget::card(cfg.actor, Vec::new())));
        }
        if mandatory {
            let actor = if cfg.actor == GoalActor::Bottom {
                GoalActor::Middle
            } else {
                GoalActor::Bottom
            };
            return Ok(RecipientTarget::card(actor, Vec::new()));
        }
        Err(RecipientDecline::Leave)
    }

    #[allow(clippy::too_many_arguments)]
    fn confirm(
        ctx: &RuleContext,
        cfg: &RecipientConfig,
        view: &RecipientEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
        choice: &mut SelectedRecipient,
        page_age: u64,
        gear: bool,
        paid: bool,
    ) -> RewardPlan {
        let age = ctx.now_ms.saturating_sub(choice.selected_at);
        choice.target.resolve_pending_memory(view, ledger);
        if let Some(matches) = choice.target.memory_title_matches(view) {
            choice.memory_title_conflict = !matches;
        }
        if age < 500 {
            return wait();
        }
        let target = &choice.target;
        let mut facts = target.facts.clone();
        if paid
            && !gear
            && target.desire.is_none()
            && let Some(expected) = facts.iter().find_map(|fact| match fact {
                GoalFact::Card(name) => Some(name),
                _ => None,
            })
            && view.card_title.as_ref() != Some(expected)
        {
            return if page_age < 2000
                && view
                    .card_title
                    .as_ref()
                    .is_none_or(|seen| seen.as_str() == "■")
            {
                wait()
            } else {
                leave_recipient(false, true, page_age)
            };
        }
        let seen_memory = view.memory_name();
        let memory_receipt_only = !choice.memory_title_conflict
            && matches!(
                target.title,
                Some(RecipientTitle::Memory { allow_unread: false, .. }) if seen_memory.is_none()
            );
        match &target.title {
            Some(RecipientTitle::OpeningNeutral(expected))
                if view.card_title.as_ref() != Some(expected) =>
            {
                return if age < 2000 || cfg.debug {
                    wait()
                } else {
                    leave_recipient(gear, paid, page_age)
                };
            }
            Some(RecipientTitle::EventCard(expected))
                if view.event_card_title.as_ref().or(view.card_title.as_ref())
                    != Some(expected) =>
            {
                return if age < 2000 || cfg.debug {
                    wait()
                } else {
                    leave_recipient(gear, paid, page_age)
                };
            }
            Some(RecipientTitle::Memory { .. }) if choice.memory_title_conflict => {
                if age < 2000 {
                    return wait();
                }
                // Only this confirmation lacks a matching title. Keep the original choice
                // for another frame or a retry after a rejected click.
                facts.clear();
            }
            Some(RecipientTitle::Memory { .. }) if memory_receipt_only && age < 2000 => {
                return wait();
            }
            Some(RecipientTitle::PendingMemory) if age < 2000 => return wait(),
            Some(RecipientTitle::Taboo(expected))
                if view.taboo_title.as_ref() != Some(expected) =>
            {
                return if age < 1500 {
                    wait()
                } else if cfg.debug {
                    stop()
                } else {
                    leave_recipient(gear, paid, page_age)
                };
            }
            _ => {}
        }
        let selected = view.selected[actor_index(target.actor)]
            .map(|lit| lit && !view.conflicting_selection());
        // A free card can still be mandatory. Keep the assignment moving, but
        // don't credit an earlier offer when the visible title contradicts it.
        if !paid
            && !gear
            && let Some(seen) = &view.card_title
            && !matches!(seen.as_str().trim(), "" | "■")
            && target.title.is_none()
        {
            facts.retain(|fact| !matches!(fact, GoalFact::Card(name) if name != seen));
        }
        let ready = if paid {
            view.paid_ready
        } else {
            view.free_ready
        };
        if selected != Some(true) || ready != Some(true) {
            if age < 2000 {
                return wait();
            }
            let free_card = !gear && !paid;
            let missed = if free_card {
                selected == Some(false)
            } else {
                selected != Some(true)
            };
            if !target.temporary && missed && choice.retries < if free_card { 1 } else { 3 } {
                choice.retries += 1;
                choice.selected_at = ctx.now_ms;
                return same_page(actor_point(gear, target.actor));
            }
            // Only the lower controls distinguish the shop from a free assignment.
            // While they are covered, allow the original selection to become visible.
            if !paid
                && !target.temporary
                && !view.free_leave_ready
                && !cfg.debug
                && page_age < 5_000
            {
                return wait();
            }
            return unresponsive_recipient(cfg, view, gear, paid, page_age);
        }
        if gear
            && target.actor == cfg.actor
            && let Some(wear) = &target.wear
        {
            if ledger
                .required_slot_mark(wear.slot)
                .is_some_and(|old| !wear.mark.inherits(old))
            {
                return leave_recipient(gear, paid, page_age);
            }
            // A body upgrade may overwrite a preferred mark with a non-target.
            // Track it only as a result, never as a reason to buy.
            if let EngravingRead::Known(new) = &wear.mark
                && ledger
                    .slot_engraving(wear.slot)
                    .is_some_and(|old| old != new)
                && !facts
                    .iter()
                    .any(|f| matches!(f, GoalFact::Engraving { .. }))
            {
                facts.insert(
                    0,
                    GoalFact::Engraving {
                        slot: wear.slot,
                        name: new.clone(),
                        in_place: false,
                    },
                );
            }
            facts.push(GoalFact::WornEquipment {
                slot: wear.slot,
                name: wear.name.clone(),
                quality: wear.quality,
                unknown: wear.unknown,
            });
        }
        let gear_mark = facts.iter().find_map(|fact| match fact {
            GoalFact::Engraving { slot, name, .. } if gear => Some((*slot, name)),
            _ => None,
        });
        let assigned_mark = paid
            && gear_mark.is_some_and(|(slot, mark)| {
                target.actor == cfg.actor
                && target.actor == ledger.actor()
                && target
                    .wear
                    .as_ref()
                    .zip(view.gear_detail.as_ref())
                    .is_some_and(|(wear, detail)| {
                        !wear.unknown
                            && wear.slot == slot
                            && detail.slot == Some(slot)
                            && detail.identity == GearIdentity::Known
                            && detail.name.as_ref() == Some(&wear.name)
                            && matches!(&detail.mark, EngravingRead::Known(seen) if seen == mark)
                    })
            });
        let mark_slot = gear_mark.map(|(slot, _)| slot);
        let desire = target.desire.is_some();
        let proof = if desire {
            RewardProof::PaidDesire
        } else if assigned_mark {
            RewardProof::PaidEngravedGear
        } else if paid {
            RewardProof::PaidPurchase
        } else if gear {
            RewardProof::Pages(FREE_GEAR_NEXT)
        } else if memory_receipt_only {
            // The sent assignment can still be verified by a matching memory banner.
            RewardProof::Pages(&[])
        } else if facts.iter().any(|fact| matches!(fact, GoalFact::Card(_))) {
            RewardProof::NamedRewardOrPages(FREE_CARD_NAMED_NEXT)
        } else if facts
            .iter()
            .any(|fact| matches!(fact, GoalFact::Memory { .. } | GoalFact::Taboo(_)))
        {
            RewardProof::Pages(FREE_CARD_NAMED_NEXT)
        } else {
            RewardProof::Pages(FREE_CARD_ANY_NEXT)
        };
        let Some(tx) = tx else { return wait() };
        let tag = if paid {
            ActionTag::PaidRewardConfirm
        } else {
            ActionTag::FreeRewardConfirm
        };
        let action = ActionSpec::transaction(tag, if paid { PURCHASE } else { CONFIRM }, tx)
            .expect("fixed recipient action");
        let mut assignment_target = None;
        let assignment = facts.iter().find_map(|fact| match fact {
            GoalFact::Card(name)
                if ledger.item(GoalKind::Card).is_some_and(|item| {
                    item.strict_pending()
                        .unwrap_or(item.pending())
                        .contains(name)
                }) =>
            {
                assignment_target = ledger
                    .item(GoalKind::Card)?
                    .accepted()
                    .iter()
                    .position(|n| n == name);
                Some(GoalKind::Card)
            }
            GoalFact::Memory { .. } => Some(GoalKind::Memory),
            GoalFact::WornEquipment {
                slot,
                name,
                unknown,
                ..
            } if ledger.item(GoalKind::Gear(*slot)).is_some_and(|item| {
                item.owned_gear().is_some() || item.accepted().contains(name)
            }) =>
            {
                let kind = GoalKind::Gear(*slot);
                if !unknown {
                    assignment_target =
                        ledger.item(kind)?.accepted().iter().position(|n| n == name);
                }
                Some(kind)
            }
            _ => None,
        });
        let mut plan = RewardPlan::tracked_many(action, facts, proof).with_actor(target.actor);
        if target.actor == ledger.actor() {
            plan.commit.assignment_target = assignment_target;
            plan.commit.assignment = assignment.map(|kind| (kind, tx));
            if assignment.is_none()
                && view.held_card.as_ref().and_then(|c| c.title.as_ref())
                    == Some(&RecipientTitle::PendingMemory)
            {
                if target.title == Some(RecipientTitle::PendingMemory) && seen_memory.is_some() {
                    plan.commit.memory_exhausted = true;
                } else {
                    plan.commit.assignment = Some((GoalKind::Memory, tx));
                }
            }
            // One selection owns one visit, actor and card. NotSent restores this choice.
            if !paid
                && !gear
                && assignment_target.is_some()
                && matches!(target.title, None | Some(RecipientTitle::OpeningNeutral(_)))
            {
                plan.commit.replaces_free_card = choice.free_card_tx.replace(tx);
            }
        }
        if paid && gear && view.shop_preview && target.actor == ledger.actor() {
            plan = plan.with_shop_preview();
        }
        if let Some(name) = &target.desire {
            // Payment verifies the offered card. Inheritance must keep the player's base.
            let base = ledger
                .item(GoalKind::Desire)
                .and_then(|goal| goal.accepted().first())
                .unwrap_or(name);
            plan = plan.with_desire_target(base.clone());
        }
        plan.commit.clear_queued_event_removal = view.permits_queued_removal(gear, paid);
        plan.commit.shop_purchase = paid;
        plan.commit.gear_mark = mark_slot.map(|slot| (slot, tx));
        plan
    }
}

pub(crate) fn actor_index(actor: GoalActor) -> usize {
    match actor {
        GoalActor::Top => 0,
        GoalActor::Middle => 1,
        GoalActor::Bottom => 2,
    }
}

fn actor_point(gear: bool, actor: GoalActor) -> LogicalPoint {
    LogicalPoint::new(
        if gear { 807 } else { 832 },
        [215, 375, 535][actor_index(actor)],
    )
}

pub(crate) fn wait() -> RewardPlan {
    RewardPlan::plain(RuleDecision::Idle)
}

pub(crate) fn stop() -> RewardPlan {
    RewardPlan::plain(RuleDecision::Hold(PauseReason::UnknownInDebug))
}

pub(crate) fn tap(tag: ActionTag, point: LogicalPoint, completion: Completion) -> RewardPlan {
    RewardPlan::plain(RuleDecision::Offer(
        ActionSpec::input(tag, point, completion).expect("fixed reward action"),
    ))
}

pub(crate) fn same_page(point: LogicalPoint) -> RewardPlan {
    tap(ActionTag::SelectCard, point, Completion::SamePage)
}

pub(crate) fn leaving(tag: ActionTag, point: LogicalPoint) -> RewardPlan {
    let mut plan = tap(tag, point, Completion::Departed);
    plan.commit.consume_opening = true;
    plan
}

pub(crate) fn escape_menu() -> RewardPlan {
    leaving(ActionTag::EscapeMenu, ESCAPE_MENU)
}

// The attempted action has consumed its final feedback frame.
// Leave by the visible button if possible. Mandatory assignments have no skip.
fn unresponsive_recipient(
    cfg: &RecipientConfig,
    view: &RecipientEvidence,
    gear: bool,
    paid: bool,
    age: u64,
) -> RewardPlan {
    if cfg.debug {
        stop()
    } else if paid || view.free_leave_ready && (gear || !view.mandatory) {
        leave_recipient(gear, paid, age)
    } else {
        RewardPlan::plain(RuleDecision::Hold(PauseReason::ActionNeedsUser))
    }
}

pub(crate) fn leave_recipient(gear: bool, paid: bool, age: u64) -> RewardPlan {
    if paid {
        leaving(ActionTag::SkipReward, REJECT)
    } else if !gear {
        leaving(ActionTag::SkipReward, SKIP_CARD)
    } else if age >= 400 {
        leaving(ActionTag::RefineFreeEquipment, REFINE)
    } else {
        wait()
    }
}
