//! S4 free offer, manifestation, inheritance, and verified desire receipt state.
use crate::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, GoalActor, GoalFact, GoalLedger, GoalName,
    PageId, RuleContext, TransactionId,
    reward_flow::{DesireReceipt, RewardPlan, RewardProof},
    route_handlers::{RouteConfig, RouteObservation},
    route_map::RewardWeights,
    seasons::{Season, SeasonConfig, SeasonEvidence, SeasonPlugin, idle, tap},
};

const CONFIRM: [u16; 2] = [1130, 669];
const SKIP: [u16; 2] = [915, 669];
const EXIT: &[PageId] = &[
    PageId::Story,
    PageId::Route,
    PageId::Battle,
    PageId::Settlement,
    PageId::Event,
    PageId::Safety,
    PageId::CharacterCopy,
    PageId::ExplorationResult,
];
const AFTER_OFFER: &[PageId] = &[
    PageId::DesireReward,
    PageId::Story,
    PageId::Route,
    PageId::Battle,
    PageId::Event,
    PageId::Safety,
    PageId::CharacterCopy,
    PageId::ExplorationResult,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum DesireKind {
    Explore,
    Control,
    Possession,
    Survival,
}

impl DesireKind {
    pub fn from_catalog(name: &str) -> Option<Self> {
        match name {
            "探寻" => Some(Self::Explore),
            "控制" => Some(Self::Control),
            "占有" => Some(Self::Possession),
            "生存" => Some(Self::Survival),
            _ => None,
        }
    }
}

pub fn reflected_ordinal(targets: &[DesireKind], offered: Option<DesireKind>) -> Option<usize> {
    let offered = offered?;
    Some(if targets.contains(&offered) {
        1
    } else if targets.iter().any(|kind| *kind != DesireKind::Survival) {
        2
    } else {
        3
    })
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum DesireTarget {
    #[default]
    None,
    Types(Vec<DesireKind>),
    Named {
        name: GoalName,
        kind: DesireKind,
    },
    Composition {
        name: GoalName,
        attributes: Vec<DesireKind>,
        base_first: bool,
    },
}

#[derive(Clone, Debug, Default)]
pub struct S4Config {
    pub actor: Option<GoalActor>,
    pub target: DesireTarget,
    pub survival_collection: bool,
    pub slow_frames: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum DesireStage {
    Offer,
    Manifest,
    Inherit,
    Receipt,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DesireCard {
    pub name: Option<GoalName>,
    pub kind: Option<DesireKind>,
    pub level: Option<u8>,
    pub attributes: Vec<DesireKind>,
    pub title: Option<BoardFingerprint>,
}

impl DesireTarget {
    pub(crate) fn receipt_match(&self, card: &DesireCard) -> Option<DesireReceipt> {
        let name = card.name.as_ref()?;
        match self {
            Self::Named { name: target, .. } if name == target => match card.level {
                Some(3) => Some(DesireReceipt::Complete(name.clone())),
                Some(_) => Some(DesireReceipt::Conflict),
                None => None,
            },
            Self::Composition {
                name: target,
                attributes,
                ..
            } if name == target => {
                if card.level.map(usize::from) == Some(card.attributes.len())
                    && multiset(&card.attributes) == multiset(attributes)
                {
                    Some(DesireReceipt::Complete(name.clone()))
                } else if card.level.is_some_and(|level| level != 3)
                    || !subtract(&card.attributes, attributes).is_empty()
                {
                    Some(DesireReceipt::Conflict)
                } else {
                    None
                }
            }
            Self::Types(_) | Self::None => None,
            _ => Some(DesireReceipt::Conflict),
        }
    }

    pub(crate) fn incomplete_receipt(&self, card: Option<&DesireCard>) -> bool {
        match self {
            Self::Named { name, .. } | Self::Composition { name, .. } => {
                let Some(card) = card else {
                    return true;
                };
                let Some(title) = &card.name else {
                    return true;
                };
                title == name
                    && (card.level.is_none()
                        || matches!(self, Self::Composition { .. })
                            && card.level.map(usize::from) != Some(card.attributes.len()))
            }
            Self::Types(_) | Self::None => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DesireRefresh {
    pub available: Option<bool>,
    pub counter: Option<BoardFingerprint>,
    pub suffix_verified: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct S4Evidence {
    pub stage: Option<DesireStage>,
    pub foreground_verified: bool,
    pub rotation: Option<crate::Rotation>,
    pub cards: [Option<DesireCard>; 3],
    pub receipt: Option<DesireCard>,
    pub reflected: Option<DesireKind>,
    pub molt_badge: bool,
    pub confirm_ready: Option<bool>,
    pub close_ready: bool,
    pub back_ready: bool,
    pub skip_ready: bool,
    pub skip_obscured: bool,
    pub actor_available: [Option<bool>; 3],
    pub actor_selected: [Option<bool>; 3],
    pub highlighted: [Option<bool>; 3],
    pub refresh: [DesireRefresh; 3],
}

impl S4Evidence {
    pub fn source_board(&self) -> Option<BoardFingerprint> {
        // Visual changes to a title/counter alone must not complete a confirmation action.
        self.stage.map(|stage| BoardFingerprint(stage as u64 + 1))
    }
}

#[derive(Clone, Debug)]
struct Choice {
    slot: usize,
    card: DesireCard,
    began: u64,
    at: u64,
    seq: u64,
    retried: bool,
}

#[derive(Clone, Debug)]
struct Claim {
    actor: GoalActor,
    offer: DesireCard,
    kept_name: Option<GoalName>,
    attributes: Vec<DesireKind>,
    confirmed_recipient: bool,
    inheritance_seen: bool,
    inheritance_submitted: bool,
    skipped: bool,
    grace_at: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct RefreshPending {
    slot: usize,
    at: u64,
    seq: u64,
    before: DesireRefresh,
    title: Option<BoardFingerprint>,
}

#[derive(Clone, Copy, Debug)]
struct Settling {
    slot: usize,
    at: u64,
    seq: u64,
    title: Option<BoardFingerprint>,
}

#[derive(Clone, Debug, Default)]
pub struct S4 {
    stage: Option<DesireStage>,
    // Allocation screens are the only source of compatibility hints for this run.
    eligible: Vec<(GoalActor, GoalName)>,
    rejected: [Option<GoalName>; 3],
    from_manifest: Option<(usize, GoalName)>,
    choice: Option<Choice>,
    claim: Option<Claim>,
    worn: Option<DesireCard>,
    recovery: bool,
    named_max: Option<GoalName>,
    unread: Option<u64>,
    skip_started: Option<u64>,
    refresh_unread: Option<u64>,
    refresh: Option<RefreshPending>,
    settling: Option<Settling>,
    misses: [u8; 3],
    molt_badge_spent: bool,
}

impl S4 {
    pub(crate) fn note_recipient(
        &mut self,
        actor: GoalActor,
        name: &GoalName,
        available: [Option<bool>; 3],
    ) {
        let slot = actor_index(actor);
        if available[slot] == Some(true) {
            if !self.known_recipient(actor, Some(name)) {
                self.eligible.push((actor, name.clone()));
            }
        } else if available[slot] == Some(false) && available.contains(&Some(true)) {
            self.eligible
                .retain(|(who, card)| *who != actor || card != name);
        }
    }

    fn known_recipient(&self, actor: GoalActor, name: Option<&GoalName>) -> bool {
        self.eligible
            .iter()
            .any(|(who, card)| *who == actor && Some(card) == name)
    }

    pub fn observe(&mut self, ctx: &RuleContext, ev: &SeasonEvidence) {
        if ctx.frame.page == PageId::Event {
            return;
        }
        if ctx.frame.page != PageId::DesireReward {
            if self.stage.is_some() {
                self.clear_offer();
            }
            self.molt_badge_spent = false;
            return;
        }
        if ev.s4.stage.is_some() && ev.s4.stage != self.stage {
            use DesireStage::{Manifest, Offer};
            match (self.stage, ev.s4.stage) {
                (Some(Manifest), Some(Offer)) if self.claim.is_some() => {
                    self.from_manifest = self
                        .choice
                        .as_ref()
                        .and_then(|choice| Some((choice.slot, choice.card.name.clone()?)));
                }
                (Some(Offer), Some(Manifest)) => self.from_manifest = None,
                _ => {
                    self.from_manifest = None;
                    self.rejected = Default::default();
                }
            }
            self.stage = ev.s4.stage;
            self.choice = None;
            self.unread = None;
            self.skip_started = None;
            self.refresh_unread = None;
            self.refresh = None;
            self.settling = None;
            self.misses = [0; 3];
            if self.stage == Some(DesireStage::Offer) {
                self.claim = None;
            }
        }
    }

    fn clear_offer(&mut self) {
        self.stage = None;
        self.from_manifest = None;
        self.rejected = Default::default();
        self.choice = None;
        self.claim = None;
        self.unread = None;
        self.skip_started = None;
        self.refresh_unread = None;
        self.refresh = None;
        self.settling = None;
        self.misses = [0; 3];
    }

    pub fn acknowledge(&mut self, action: ActionTag) {
        if action == ActionTag::DesireReceiptClose {
            self.claim = None;
        }
    }

    pub fn shop_target<'a>(&self, cfg: &'a SeasonConfig) -> Option<&'a GoalName> {
        if !Self::active(cfg) || cfg.collecting {
            return None;
        }
        match &cfg.s4.target {
            DesireTarget::Named { name, kind } if self.targets(&cfg.s4.target).contains(kind) => {
                Some(name)
            }
            DesireTarget::Composition {
                name, attributes, ..
            } if attributes
                .first()
                .is_some_and(|base| self.targets(&cfg.s4.target).contains(base)) =>
            {
                Some(name)
            }
            _ => None,
        }
    }

    pub(crate) fn shop_material(&self, base: &GoalName, product: &GoalName) -> bool {
        self.worn.as_ref().is_some_and(|card| {
            card.name.as_ref() == Some(base)
                && matches!(card.level, Some(1 | 2))
                && crate::settings::desire_type(base.as_str()).is_some_and(|kind| {
                    Some(kind) == crate::settings::desire_type(product.as_str())
                })
        })
    }

    pub fn paid_goal_ready(&self, cfg: &SeasonConfig, ev: &S4Evidence) -> bool {
        let Some(card) = &ev.receipt else {
            return false;
        };
        if self
            .shop_target(cfg)
            .is_none_or(|want| card.name.as_ref() != Some(want))
        {
            return false;
        }
        match &cfg.s4.target {
            DesireTarget::Named { .. } => {
                ev.stage == Some(DesireStage::Receipt) && card.level == Some(3)
            }
            DesireTarget::Composition { attributes, .. } => {
                card.level.map(usize::from) == Some(card.attributes.len())
                    && multiset(&card.attributes) == multiset(attributes)
            }
            _ => false,
        }
    }

    pub fn accept_paid_desire(&mut self, ev: &S4Evidence, cfg: &SeasonConfig) {
        if let Some(card) = &ev.receipt
            && ev.stage.is_none_or(|stage| stage == DesireStage::Receipt)
        {
            self.record_paid_card(card, cfg);
        }
    }

    fn record_paid_card(&mut self, card: &DesireCard, cfg: &SeasonConfig) {
        if self
            .shop_target(cfg)
            .is_none_or(|want| card.name.as_ref() != Some(want))
            || !matches!(card.level, Some(1..=3))
        {
            return;
        }
        match cfg.s4.target {
            DesireTarget::Named { .. } => {
                self.worn = Some(card.clone());
                if card.level == Some(3) {
                    self.named_max.clone_from(&card.name);
                }
            }
            DesireTarget::Composition { .. }
                if card.level.map(usize::from) == Some(card.attributes.len()) =>
            {
                self.update_progress(&cfg.s4.target, card, true);
            }
            _ => {}
        }
    }

    pub(crate) fn settle_receipt(
        &mut self,
        cfg: &SeasonConfig,
        ledger: &GoalLedger,
        paid: Option<&DesireCard>,
    ) {
        // Both acquisition paths stop searching only once the close was
        // acknowledged and the named card was credited to this run.
        if let Some(card) = paid {
            self.record_paid_card(card, cfg);
        }
        if let DesireTarget::Named { name, .. } | DesireTarget::Composition { name, .. } =
            &cfg.s4.target
        {
            self.named_max = (ledger.target_receipt_count(crate::GoalKind::Desire, name) > 0)
                .then(|| name.clone());
        }
    }

    pub fn targets(&self, target: &DesireTarget) -> Vec<DesireKind> {
        match target {
            DesireTarget::None => Vec::new(),
            DesireTarget::Types(kinds) => kinds
                .iter()
                .copied()
                .filter(|kind| {
                    self.worn
                        .as_ref()
                        .is_none_or(|card| card.kind != Some(*kind) || card.level.unwrap_or(0) < 3)
                })
                .collect(),
            DesireTarget::Named { name, .. } | DesireTarget::Composition { name, .. }
                if self.named_max.as_ref() == Some(name) =>
            {
                Vec::new()
            }
            DesireTarget::Named { kind, .. } => vec![*kind],
            DesireTarget::Composition {
                name,
                attributes,
                base_first,
            } => {
                let Some(&base) = attributes.first() else {
                    return Vec::new();
                };
                let current = self
                    .worn
                    .as_ref()
                    .map_or(&[][..], |card| card.attributes.as_slice());
                if self
                    .worn
                    .as_ref()
                    .is_some_and(|card| card.name.as_ref() == Some(name))
                {
                    subtract(attributes, current)
                } else if !base_first && !self.recovery {
                    [base]
                        .into_iter()
                        .chain(subtract(&attributes[1..], current))
                        .collect()
                } else if self.recovery && *base_first {
                    attributes.clone()
                } else {
                    vec![base]
                }
            }
        }
    }

    fn active(cfg: &SeasonConfig) -> bool {
        cfg.farming
            && cfg.season == Season::S4
            && matches!(cfg.event_season, Season::Unspecified | Season::S4)
            && (!matches!(cfg.s4.target, DesireTarget::None) || cfg.s4.survival_collection)
    }

    // A matching tag can appear before the title. Only a definite miss may
    // spend a refresh without using the existing read window.
    fn accepts(
        &self,
        target: &DesireTarget,
        card: Option<&DesireCard>,
        stage: DesireStage,
    ) -> Option<bool> {
        let card = card?;
        let kind = card.kind?;
        if !self.targets(target).contains(&kind) {
            return Some(false);
        }
        Some(match target {
            // The kind was checked above. Once the base belongs to our actor,
            // any card of that kind can level it up, even with a different title.
            DesireTarget::Named { name, .. } => {
                card.name.as_ref()? == name
                    || self.worn.as_ref().is_some_and(|held| {
                        held.name.as_ref() == Some(name) && matches!(held.level, Some(1 | 2))
                    })
            }
            DesireTarget::Composition {
                name,
                attributes,
                base_first,
            } => {
                let Some(&base) = attributes.first() else {
                    return Some(false);
                };
                let held = self
                    .worn
                    .as_ref()
                    .is_some_and(|card| card.name.as_ref() == Some(name));
                let current = self
                    .worn
                    .as_ref()
                    .map_or(&[][..], |card| card.attributes.as_slice());
                let before_base = !held && !base_first && !self.recovery;
                let strict_base = if before_base {
                    !subtract(&attributes[1..], current).contains(&base)
                } else {
                    !held && (!self.recovery || stage == DesireStage::Manifest || !base_first)
                };
                let offered = card.name.as_ref()?;
                kind != base || !strict_base || offered == name
            }
            _ => true,
        })
    }

    fn claim(&self, cfg: &S4Config, card: DesireCard, actor: GoalActor, received: bool) -> Claim {
        let (kept_name, attributes) = match &cfg.target {
            DesireTarget::Named { name, .. } => (Some(name.clone()), Vec::new()),
            DesireTarget::Composition {
                name, base_first, ..
            } => {
                let worn = self.worn.as_ref();
                let held = worn.and_then(|card| card.name.as_ref());
                let before_base = held != Some(name) && !base_first && !self.recovery;
                let kept = if before_base && card.name.as_ref() != Some(name) {
                    held.cloned().or_else(|| card.name.clone())
                } else {
                    Some(name.clone())
                };
                let mut attributes = worn.map_or_else(Vec::new, |card| card.attributes.clone());
                attributes.extend(card.kind);
                (kept, attributes)
            }
            _ => (card.name.clone(), Vec::new()),
        };
        Claim {
            actor,
            offer: card,
            kept_name,
            attributes,
            confirmed_recipient: received,
            inheritance_seen: false,
            inheritance_submitted: false,
            skipped: false,
            grace_at: None,
        }
    }

    fn offer(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &S4Evidence,
        actor: GoalActor,
    ) -> RewardPlan {
        if let Some(claim) = &mut self.claim {
            if claim.actor != actor {
                return idle();
            }
            if let Some(due) = claim.grace_at {
                if ctx.now_ms < due {
                    return idle();
                }
                if ctx.now_ms < due.saturating_add(2_000) {
                    if ev.cards[0]
                        .as_ref()
                        .is_some_and(|card| !same_card(card, &claim.offer))
                    {
                        return self.leave(ctx, cfg, ev, DesireStage::Offer);
                    }
                    if ev.confirm_ready == Some(true)
                        && actor_visible(ev, actor)
                        && ev.cards[0]
                            .as_ref()
                            .is_some_and(|card| same_card(card, &claim.offer))
                    {
                        claim.grace_at = None;
                        return confirm();
                    }
                    return idle();
                }
            }
            return self.leave(ctx, cfg, ev, DesireStage::Offer);
        }
        let candidate = ev.cards[0].as_ref();
        let accepted = self.accepts(&cfg.s4.target, candidate, DesireStage::Offer);
        let Some(card) = candidate.filter(|_| accepted == Some(true)) else {
            if accepted.is_none() && !elapsed(&mut self.unread, ctx.now_ms, 2_000, cfg.debug) {
                return idle();
            }
            return self.next_offer(ctx, cfg, ev, DesireStage::Offer, &[0]);
        };
        let index = actor_index(actor);
        let count = ev
            .actor_selected
            .iter()
            .filter(|value| **value == Some(true))
            .count();
        if count > 1
            || ev.actor_available.iter().all(Option::is_none)
            || ev.actor_selected[index] == Some(true) && ev.confirm_ready != Some(true)
        {
            if !elapsed(&mut self.unread, ctx.now_ms, 2_000, cfg.debug) {
                return idle();
            }
            return self.leave(ctx, cfg, ev, DesireStage::Offer);
        }
        self.unread = None;
        if let Some(name) = &card.name {
            self.note_recipient(actor, name, ev.actor_available);
            if ev.actor_available[index] == Some(false)
                && ev.actor_available.contains(&Some(true))
                && ev.actor_selected[index] != Some(true)
                && ev.back_ready
                && let Some((slot, chosen)) = &self.from_manifest
                && chosen == name
            {
                self.rejected[*slot] = Some(name.clone());
                return tap(
                    ActionTag::DesireReturn,
                    [100, 669],
                    Completion::OneOf(AFTER_OFFER),
                );
            }
        }
        if ev.actor_available[index] != Some(true) {
            return self.next_offer(ctx, cfg, ev, DesireStage::Offer, &[0]);
        }
        if actor_visible(ev, actor) {
            if let Some(previous) = &self.choice
                && (ctx.frame.sequence <= previous.seq || !same_card(card, &previous.card))
            {
                if ctx.frame.sequence > previous.seq {
                    self.choice = None;
                }
                return idle();
            }
            let mut claim = self.claim(&cfg.s4, card.clone(), actor, true);
            claim.grace_at = card.name.as_ref().map(|_| ctx.now_ms.saturating_add(3_000));
            self.claim = Some(claim);
            self.choice = None;
            return confirm();
        }
        // 同角色同属性时，只有明确读到不同卡名才重置选人次数。
        if let Some(choice) = &mut self.choice
            && choice.slot == index
            && choice.card.kind == card.kind
            && (choice.card.name.is_none() || card.name.is_none() || choice.card.name == card.name)
        {
            if choice.card.name.is_none() && card.name.is_some() {
                choice.card = card.clone();
            }
            if ctx.frame.sequence <= choice.seq || ctx.now_ms.saturating_sub(choice.at) < 3_000 {
                return idle();
            }
            if choice.retried {
                return self.leave(ctx, cfg, ev, DesireStage::Offer);
            }
            choice.retried = true;
            choice.at = ctx.now_ms;
            choice.seq = ctx.frame.sequence;
        } else {
            self.choice = Some(Choice {
                slot: index,
                card: card.clone(),
                began: ctx.now_ms,
                at: ctx.now_ms,
                seq: ctx.frame.sequence,
                retried: false,
            });
        }
        tap(
            ActionTag::DesireActor,
            [800, 200 + 160 * index as u16],
            Completion::SamePage,
        )
    }

    fn manifest(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &S4Evidence,
        actor: GoalActor,
    ) -> RewardPlan {
        if let Some(choice) = &mut self.choice {
            if ctx.frame.sequence <= choice.seq || ctx.now_ms <= choice.at {
                return idle();
            }
            if self.claim.is_some() {
                return if cfg.debug {
                    idle()
                } else {
                    self.leave(ctx, cfg, ev, DesireStage::Manifest)
                };
            }
            if ev.confirm_ready == Some(true)
                && is_highlighted(ev, choice.slot, 3)
                && ev.cards[choice.slot]
                    .as_ref()
                    .is_some_and(|card| same_card(card, &choice.card))
            {
                let card = choice.card.clone();
                self.claim = Some(self.claim(&cfg.s4, card, actor, false));
                return confirm();
            }
            if ctx.now_ms.saturating_sub(choice.began) >= 2_000 {
                return self.leave(ctx, cfg, ev, DesireStage::Manifest);
            }
            if ev.highlighted[choice.slot] == Some(true)
                || ctx.now_ms.saturating_sub(choice.at) < 600
            {
                return idle();
            }
            choice.at = ctx.now_ms;
            choice.seq = ctx.frame.sequence;
            return manifest_select(choice.slot);
        }
        let mut unread = false;
        let selected = ev
            .cards
            .iter()
            .enumerate()
            .filter_map(|(index, card)| {
                if let Some(rejected) = &self.rejected[index]
                    && card
                        .as_ref()
                        .and_then(|c| c.name.as_ref())
                        .is_none_or(|name| name == rejected)
                {
                    return None;
                }
                let accepted = self.accepts(&cfg.s4.target, card.as_ref(), DesireStage::Manifest);
                unread |= accepted.is_none();
                accepted?.then_some((index, card.as_ref()?))
            })
            .min_by_key(|(number, card)| {
                let exact = match &cfg.s4.target {
                    DesireTarget::Composition {
                        name,
                        base_first: false,
                        ..
                    } => card.name.as_ref() == Some(name),
                    _ => false,
                };
                (
                    !exact,
                    !self.known_recipient(actor, card.name.as_ref()),
                    *number,
                )
            });
        if let Some((slot, card)) = selected {
            self.choice = Some(Choice {
                slot,
                card: card.clone(),
                began: ctx.now_ms,
                at: ctx.now_ms,
                seq: ctx.frame.sequence,
                retried: false,
            });
            return manifest_select(slot);
        }
        if unread && !elapsed(&mut self.unread, ctx.now_ms, 2_000, cfg.debug) {
            return idle();
        }
        let mut slots = [0, 1, 2];
        slots.sort_by_key(|slot| ev.cards[*slot].is_some());
        self.next_offer(ctx, cfg, ev, DesireStage::Manifest, &slots)
    }

    fn inherit(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &S4Evidence,
        actor: GoalActor,
    ) -> RewardPlan {
        let Some(claim) = &mut self.claim else {
            return self.leave(ctx, cfg, ev, DesireStage::Inherit);
        };
        if claim.actor != actor || claim.skipped {
            return self.leave(ctx, cfg, ev, DesireStage::Inherit);
        }
        claim.inheritance_seen = true;
        // On takeover the offer may be a donor for a base already held by
        // the player. Preserve the visible base, and never finish Lv3 on a donor.
        if let DesireTarget::Composition { name, .. } = &cfg.s4.target
            && !claim.inheritance_submitted
            && claim.kept_name.as_ref() != Some(name)
            && ev.cards[..2]
                .iter()
                .flatten()
                .any(|card| card.name.as_ref() == Some(name) || card.level == Some(3))
        {
            claim.kept_name = Some(name.clone());
            self.choice = None;
        }
        let slots = self
            .choice
            .as_ref()
            .map_or(vec![0, 1], |choice| vec![choice.slot]);
        let desired = match &cfg.s4.target {
            DesireTarget::Composition { attributes, .. } => Some(attributes),
            _ => None,
        };
        let mut unread = false;
        let selected = slots.into_iter().find_map(|slot| {
            let Some(card) = ev.cards[slot].as_ref() else {
                unread = true;
                return None;
            };
            match inheritance_matches(claim, card, desired, self.recovery) {
                None => {
                    unread = true;
                    None
                }
                Some(true) => Some((slot, card)),
                Some(false) => None,
            }
        });
        if claim.inheritance_submitted {
            let Some(due) = claim.grace_at else {
                return self.leave(ctx, cfg, ev, DesireStage::Inherit);
            };
            if ctx.now_ms > due.saturating_add(2_000) {
                return self.leave(ctx, cfg, ev, DesireStage::Inherit);
            }
            if ctx.now_ms < due || !ev.confirm_ready.unwrap_or(false) {
                return idle();
            }
            if let Some((slot, card)) = selected
                && is_highlighted(ev, slot, 2)
                && self
                    .choice
                    .as_ref()
                    .is_some_and(|choice| same_inheritance(card, &choice.card))
            {
                claim.grace_at = None;
                return confirm();
            }
            return idle();
        }
        // A donor is safe to keep only once the other choice cannot be the base.
        let selected = selected.filter(|(slot, _)| {
            if let DesireTarget::Composition {
                name, attributes, ..
            } = &cfg.s4.target
                && claim.kept_name.as_ref() != Some(name)
                && ev.cards[1 - slot].as_ref().is_none_or(|other| {
                    other.name.is_none()
                        && (other.kind.is_none() || other.kind.as_ref() == attributes.first())
                })
            {
                unread = true;
                return false;
            }
            true
        });
        let Some((slot, card)) = selected else {
            if unread
                && !elapsed(
                    &mut self.unread,
                    ctx.now_ms,
                    2_000 + if cfg.s4.slow_frames { 1_000 } else { 0 },
                    cfg.debug,
                )
            {
                return idle();
            }
            return self.leave(ctx, cfg, ev, DesireStage::Inherit);
        };
        self.unread = None;
        if let Some(choice) = &mut self.choice {
            if ctx.frame.sequence <= choice.seq || ctx.now_ms <= choice.at {
                return idle();
            }
            if ev.confirm_ready == Some(true)
                && is_highlighted(ev, slot, 2)
                && same_inheritance(card, &choice.card)
            {
                claim.inheritance_submitted = true;
                claim.grace_at = Some(ctx.now_ms.saturating_add(3_000));
                return confirm();
            }
            let age = ctx.now_ms.saturating_sub(choice.at);
            if age >= 1_200
                && !choice.retried
                && (ev.confirm_ready == Some(false) || ev.highlighted[slot] == Some(false))
            {
                choice.retried = true;
                choice.seq = ctx.frame.sequence;
                choice.at = ctx.now_ms;
                return inherit_select(slot);
            }
            if age >= 3_000 {
                return self.leave(ctx, cfg, ev, DesireStage::Inherit);
            }
            return idle();
        }
        if desired.is_some() {
            claim.attributes.clone_from(&card.attributes);
        }
        self.choice = Some(Choice {
            slot,
            card: card.clone(),
            began: ctx.now_ms,
            at: ctx.now_ms,
            seq: ctx.frame.sequence,
            retried: false,
        });
        inherit_select(slot)
    }

    fn receipt(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        view: &S4Evidence,
        tx: Option<TransactionId>,
        credit_actor: Option<GoalActor>,
    ) -> RewardPlan {
        if !view.close_ready {
            return idle();
        }
        let pending = self.claim.clone();
        let mut fact = None;
        let mut proof = RewardProof::Pages(EXIT);
        let mut incomplete = false;
        if let Some(claim) = pending.filter(|claim| {
            Some(claim.actor) == credit_actor
                && !claim.skipped
                && (!claim.inheritance_seen || claim.inheritance_submitted)
        }) {
            let readable = view
                .receipt
                .as_ref()
                .filter(|card| self.valid_receipt(&cfg.s4.target, card, &claim));
            if let Some(card) = readable {
                fact = self.update_progress(&cfg.s4.target, card, claim.confirmed_recipient);
            } else {
                if !elapsed(&mut self.unread, ctx.now_ms, 2_000, cfg.debug) {
                    return idle();
                }
                incomplete = cfg.s4.target.incomplete_receipt(view.receipt.as_ref());
                if matches!(cfg.s4.target, DesireTarget::Composition { .. }) {
                    self.recovery = true;
                }
            }
            // Missing details can identify a close retry, never a new goal fact.
            let partial_receipt = incomplete
                && view.receipt.as_ref().is_some_and(|card| {
                    card.name.is_some()
                        && card.name == claim.kept_name
                        && cfg.s4.target.receipt_match(card).is_none()
                });
            if claim.confirmed_recipient && (fact.is_some() || partial_receipt) {
                proof = RewardProof::AssignedDesireReceipt {
                    pages: EXIT,
                    incomplete,
                };
            }
        }
        let Some(tx) = tx else {
            return idle();
        };
        let spec = ActionSpec::transaction(ActionTag::DesireReceiptClose, [640, 675], tx)
            .expect("desire receipt point");
        let mut plan = RewardPlan::tracked(spec, fact, proof);
        if incomplete {
            plan.commit.assignment = Some((crate::GoalKind::Desire, tx));
        }
        if let Some(actor) = credit_actor {
            plan.with_actor(actor)
        } else {
            plan
        }
    }

    fn valid_receipt(&self, target: &DesireTarget, card: &DesireCard, claim: &Claim) -> bool {
        match target {
            DesireTarget::Named { name, .. } => {
                claim.kept_name.as_ref() == Some(name)
                    && card.name.as_ref() == Some(name)
                    && card.level.is_some_and(|level| (1..=3).contains(&level))
            }
            DesireTarget::Composition { .. } => {
                card.name.is_some()
                    && (!claim.inheritance_submitted || card.name == claim.kept_name)
                    && card.level.is_some_and(|level| (1..=3).contains(&level))
                    && card.level.map(usize::from) == Some(card.attributes.len())
            }
            DesireTarget::Types(_) => {
                card.kind.is_some() && card.level.is_some_and(|level| (1..=3).contains(&level))
            }
            DesireTarget::None => false,
        }
    }

    fn update_progress(
        &mut self,
        target: &DesireTarget,
        card: &DesireCard,
        confirmed: bool,
    ) -> Option<GoalFact> {
        match target {
            DesireTarget::Named { name, .. } if !confirmed || card.name.as_ref() != Some(name) => {
                return None;
            }
            DesireTarget::Composition { .. } => self.recovery = false,
            DesireTarget::None => return None,
            _ => {}
        }
        self.worn = Some(card.clone());
        match target.receipt_match(card) {
            Some(DesireReceipt::Complete(name)) => Some(GoalFact::Desire(name)),
            _ => None,
        }
    }

    fn leave(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        view: &S4Evidence,
        stage: DesireStage,
    ) -> RewardPlan {
        if !view.skip_ready
            && (view.skip_obscured
                || cfg.debug && stage != DesireStage::Inherit
                || !elapsed(&mut self.skip_started, ctx.now_ms, 1_000, false))
        {
            return idle();
        }
        if stage == DesireStage::Inherit
            && let Some(claim) = &mut self.claim
        {
            claim.skipped = true;
        }
        if stage == DesireStage::Offer {
            self.claim = None;
            // 离开后仍可能回显原卡，保留已用的选人次数，换卡或切页时再重置。
        }
        tap(
            if stage == DesireStage::Inherit {
                ActionTag::DesireInheritSkip
            } else {
                ActionTag::DesireLeave
            },
            SKIP,
            Completion::OneOf(EXIT),
        )
    }

    fn next_offer(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        view: &S4Evidence,
        stage: DesireStage,
        slots: &[usize],
    ) -> RewardPlan {
        let mut unread = false;
        for &slot in slots {
            if self.misses[slot] >= 2 {
                continue;
            }
            let evidence = view.refresh[slot];
            let title = view.cards[slot].as_ref().and_then(|card| card.title);
            if evidence.available == Some(true)
                && (stage == DesireStage::Manifest || evidence.counter.is_some() || title.is_some())
            {
                self.refresh = Some(RefreshPending {
                    slot,
                    at: ctx.now_ms,
                    seq: ctx.frame.sequence,
                    before: evidence,
                    title,
                });
                self.choice = None;
                self.refresh_unread = None;
                let point = if stage == DesireStage::Offer {
                    [660, 670]
                } else {
                    [300 + 350 * slot as u16, 580]
                };
                return tap(ActionTag::Navigate, point, Completion::SamePage);
            }
            unread |= evidence.available != Some(false);
        }
        if unread && !elapsed(&mut self.refresh_unread, ctx.now_ms, 750, false) {
            return idle();
        }
        self.leave(ctx, cfg, view, stage)
    }

    fn waiting_refresh(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        view: &S4Evidence,
    ) -> bool {
        if let Some(pending) = self.refresh {
            if ctx.frame.sequence <= pending.seq || ctx.now_ms.saturating_sub(pending.at) < 600 {
                return true;
            }
            let after = view.refresh[pending.slot];
            let title = view.cards[pending.slot]
                .as_ref()
                .and_then(|card| card.title);
            let counter = after.suffix_verified
                && after
                    .counter
                    .zip(pending.before.counter)
                    .is_some_and(|(now, before)| now != before);
            let shifted = title
                .zip(pending.title)
                .is_some_and(|(now, before)| now != before);
            if after.available == Some(false) || counter || shifted {
                self.refresh = None;
                if view.stage == Some(DesireStage::Manifest) && (counter || shifted) {
                    self.rejected[pending.slot] = None;
                }
                self.misses[pending.slot] = 0;
                self.unread = None;
                self.refresh_unread = None;
                self.settling = Some(Settling {
                    slot: pending.slot,
                    at: ctx.now_ms,
                    seq: ctx.frame.sequence,
                    title: pending.title,
                });
                return true;
            }
            if ctx.now_ms.saturating_sub(pending.at) < 3_000 {
                return true;
            }
            self.refresh = None;
            self.misses[pending.slot] += 1;
            self.unread = None;
        }
        if let Some(settling) = self.settling {
            if ctx.frame.sequence <= settling.seq || ctx.now_ms <= settling.at {
                return true;
            }
            let title = view.cards[settling.slot]
                .as_ref()
                .and_then(|card| card.title);
            let changed = title
                .zip(settling.title)
                .is_some_and(|(now, before)| now != before);
            let remaining = 750 + if cfg.s4.slow_frames { 1_000 } else { 0 };
            if !changed && ctx.now_ms.saturating_sub(settling.at) < remaining {
                return true;
            }
            self.settling = None;
            if !changed && cfg.s4.slow_frames {
                self.misses[settling.slot] = 2;
                return true;
            }
        }
        false
    }

    fn decision(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        let view = &ev.s4;
        let Some(stage) = view.stage else {
            return idle();
        };
        let active = Self::active(cfg) && !ev.escaping;
        if stage == DesireStage::Receipt {
            if ev.blocked_transaction {
                return idle();
            }
            // The receipt is already onscreen. Its close button only needs
            // visual proof. Crediting a card still needs an owned goal.
            let credit_actor = cfg.s4.actor.filter(|&actor| {
                actor == ledger.actor() && active && !matches!(cfg.s4.target, DesireTarget::None)
            });
            return self.receipt(ctx, cfg, view, tx, credit_actor);
        }
        if !active {
            return self.leave(ctx, cfg, view, stage);
        }
        let Some(actor) = cfg.s4.actor else {
            return idle();
        };
        if ev.blocked_transaction {
            return idle();
        }
        if self.waiting_refresh(ctx, cfg, view) {
            return idle();
        }
        if cfg.s4.survival_collection
            && matches!(stage, DesireStage::Offer | DesireStage::Manifest)
            && self.choice.is_none()
        {
            let slots: &[usize] = if stage == DesireStage::Offer {
                &[0]
            } else {
                &[0, 1, 2]
            };
            if slots
                .iter()
                .any(|&slot| view.refresh[slot].available == Some(true))
            {
                return self.next_offer(ctx, cfg, view, stage, slots);
            }
        }
        if matches!(stage, DesireStage::Offer | DesireStage::Manifest)
            && self.targets(&cfg.s4.target).is_empty()
        {
            return self.leave(ctx, cfg, view, stage);
        }
        match stage {
            DesireStage::Offer => self.offer(ctx, cfg, view, actor),
            DesireStage::Manifest => self.manifest(ctx, cfg, view, actor),
            DesireStage::Inherit => self.inherit(ctx, cfg, view, actor),
            DesireStage::Receipt => unreachable!("receipts handled before offer selection"),
        }
    }
}

impl SeasonPlugin for S4 {
    fn configure_route(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        _ledger: &GoalLedger,
        rules: &mut RouteConfig,
        route: &mut RouteObservation,
    ) {
        if !Self::active(cfg) {
            // Do not let generic event scoring take a random card with no S4 goal.
            if cfg.farming
                && !cfg.collecting
                && cfg.season == Season::S4
                && ctx.frame.page == PageId::Event
                && route.event.reflected_desire.is_some()
                && route
                    .event
                    .options
                    .get(2)
                    .is_some_and(|opt| opt.available == Some(true))
            {
                route.event.fixed = Some(3);
            }
            return;
        }
        let targets = self.targets(&cfg.s4.target);
        if !targets.is_empty() || cfg.s4.survival_collection {
            route
                .map_signals
                .reward_weights
                .get_or_insert(RewardWeights::default())
                .desire = 8_f64.powi(9) + 1.0;
        } else {
            route.map_signals.fulfilled_reward_note = match &cfg.s4.target {
                DesireTarget::Named { .. } => Some("目标欲望卡已满级，不再优先经过欲望奖励节点。"),
                DesireTarget::Types(kinds) if !kinds.is_empty() => {
                    Some("目标欲望卡已满级，不再优先经过欲望奖励节点。")
                }
                DesireTarget::Composition { attributes, .. } if !attributes.is_empty() => {
                    Some("欲望卡组合已达成，不再优先经过欲望奖励节点。")
                }
                _ => None,
            };
        }
        if ctx.frame.page != PageId::Event {
            return;
        }
        if let Some(kind) = ev.s4.reflected {
            let slot = if cfg.s4.survival_collection {
                if kind == DesireKind::Survival { 1 } else { 3 }
            } else {
                reflected_ordinal(&targets, Some(kind)).expect("reflected kind is known")
            };
            if route
                .event
                .options
                .get(slot - 1)
                .is_some_and(|option| option.available == Some(true))
            {
                route.event.fixed = Some(slot);
            }
        }
        if cfg.collecting || !targets.contains(&DesireKind::Survival) {
            return;
        }
        let available = |i| {
            route
                .event
                .options
                .get(i)
                .is_some_and(|o: &crate::route_events::EventOption| o.available == Some(true))
        };
        let direct = ev
            .event
            .iter()
            .enumerate()
            .filter_map(|(i, tag)| (available(i) && tag.survival_direct).then_some(i + 1));
        let later = ev.event.iter().enumerate().filter_map(|(i, tag)| {
            (available(i) && !tag.survival_direct && tag.survival_later).then_some(i + 1)
        });
        if rules.event.smart {
            route.event.seasonal.extend(direct.chain(later));
        } else if route.event.stage.is_some() {
            route.event.suggested.extend(direct);
        }
    }

    fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        match ctx.frame.page {
            PageId::DesireReward => Some(self.decision(ctx, cfg, ev, ledger, tx)),
            PageId::Event
                if Self::active(cfg)
                    && ev.s4.molt_badge
                    && !self.molt_badge_spent
                    && !ev.blocked_transaction
                    && !ev.escaping =>
            {
                self.molt_badge_spent = true;
                Some(tap(ActionTag::EventBadge, [640, 379], Completion::Advanced))
            }
            _ => None,
        }
    }
}

fn multiset(attributes: &[DesireKind]) -> [usize; 4] {
    let mut counts = [0; 4];
    for kind in attributes {
        counts[*kind as usize] += 1;
    }
    counts
}

pub(super) fn subtract(wanted: &[DesireKind], earlier: &[DesireKind]) -> Vec<DesireKind> {
    let mut counts = multiset(earlier);
    wanted
        .iter()
        .copied()
        .filter(|kind| {
            let have = &mut counts[*kind as usize];
            if *have == 0 {
                true
            } else {
                *have -= 1;
                false
            }
        })
        .collect()
}

fn inheritance_matches(
    claim: &Claim,
    card: &DesireCard,
    desired: Option<&Vec<DesireKind>>,
    recovering: bool,
) -> Option<bool> {
    if let Some(wanted) = &claim.kept_name {
        if card.name.as_ref()? != wanted {
            return Some(false);
        }
    } else if card.kind? != claim.offer.kind? {
        return Some(false);
    }
    if let Some(desired) = desired {
        if card.attributes.is_empty() {
            return None;
        }
        if !card.attributes.contains(&claim.offer.kind?)
            || !subtract(&card.attributes, desired).is_empty()
            || !recovering && !subtract(&claim.attributes, &card.attributes).is_empty()
        {
            return Some(false);
        }
    }
    Some(true)
}

pub(crate) fn paid_inheritance_matches(
    card: &DesireCard,
    name: &GoalName,
    target: &DesireTarget,
) -> Option<bool> {
    if card.name.as_ref()? != name {
        return Some(false);
    }
    if let DesireTarget::Composition { attributes, .. } = target {
        let base = attributes.first()?;
        if card.attributes.is_empty() {
            return None;
        }
        return Some(
            card.attributes.contains(base) && subtract(&card.attributes, attributes).is_empty(),
        );
    }
    Some(true)
}

// The gold title changes pixels when the chosen card lights up. Require an
// exact title fingerprint only when we cannot compare readable names.
fn same_inheritance(current: &DesireCard, original: &DesireCard) -> bool {
    (current.name.is_some() || current.title.is_some() && original.title.is_some())
        && same_card(current, original)
}

fn same_card(current: &DesireCard, original: &DesireCard) -> bool {
    if current.kind != original.kind || current.name != original.name {
        return false;
    }
    current.name.is_some()
        || current
            .title
            .zip(original.title)
            .is_none_or(|(a, b)| a == b)
}

fn actor_index(actor: GoalActor) -> usize {
    match actor {
        GoalActor::Top => 0,
        GoalActor::Middle => 1,
        GoalActor::Bottom => 2,
    }
}

fn actor_visible(ev: &S4Evidence, actor: GoalActor) -> bool {
    let index = actor_index(actor);
    ev.actor_available[index] == Some(true)
        && ev.actor_selected[index] == Some(true)
        && ev
            .actor_selected
            .iter()
            .enumerate()
            .all(|(at, selected)| at == index || *selected == Some(false))
}

fn is_highlighted(ev: &S4Evidence, slot: usize, count: usize) -> bool {
    unique_highlight(&ev.highlighted[..count], slot)
}

pub(crate) fn unique_highlight(highlights: &[Option<bool>], slot: usize) -> bool {
    highlights.get(slot) == Some(&Some(true))
        && highlights
            .iter()
            .enumerate()
            .all(|(index, state)| index == slot || *state == Some(false))
}

fn elapsed(start: &mut Option<u64>, now: u64, duration: u64, debug: bool) -> bool {
    let from = *start.get_or_insert(now);
    !debug && now.saturating_sub(from) >= duration
}

fn manifest_select(slot: usize) -> RewardPlan {
    tap(
        ActionTag::DesireActor,
        [300 + 350 * slot as u16, 339],
        Completion::SamePage,
    )
}
fn inherit_select(slot: usize) -> RewardPlan {
    tap(
        ActionTag::DesireActor,
        [[398, 369], [883, 369]][slot],
        Completion::SamePage,
    )
}
fn confirm() -> RewardPlan {
    tap(
        ActionTag::DesireConfirm,
        CONFIRM,
        Completion::OneOf(AFTER_OFFER),
    )
}
