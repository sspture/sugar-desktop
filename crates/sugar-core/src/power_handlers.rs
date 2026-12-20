//! Typed memory and mask choices, refreshes, and receipt expectations.
use crate::{
    ActionSpec, ActionTag, Completion, GoalActor, GoalFact, GoalKind, GoalLedger, GoalName,
    LogicalPoint, MaskSlot, MemoryIdentity, PageId, ReceiptEvidence, RuleContext, RuleDecision,
    TransactionId,
    mask_portrait::{MaskPortrait, MaskRoster, aligned_pair},
    reward_flow::{RewardPlan, RewardProof, RewardReadback},
};
use std::collections::BTreeMap;

const CONFIRM: LogicalPoint = LogicalPoint::new(1130, 669);
const SKIP: LogicalPoint = LogicalPoint::new(975, 669);
const LEAVE: LogicalPoint = LogicalPoint::new(1160, 669);
const MEMORY_CENTERS: [u16; 3] = [324, 646, 968];
const ESCAPE: LogicalPoint = LogicalPoint::new(1220, 41);
const BUSINESS: &[PageId] = &[
    PageId::Story,
    PageId::Route,
    PageId::Escape,
    PageId::Battle,
    PageId::Event,
    PageId::Safety,
    PageId::Shop,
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
    PageId::EquipmentRecipient,
    PageId::Dice,
    PageId::ExplorationResult,
    PageId::StorageList,
    PageId::CollapseNotice,
    PageId::PowerNotice,
    PageId::TabooOffer,
    PageId::MaskOffer,
    PageId::MaskEngraving,
    PageId::DesireReward,
    PageId::MemoryOffer,
    PageId::PromiseOffer,
    PageId::Workshop,
    PageId::MemoryReplacement,
    PageId::MemoryUpgrade,
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PowerConfig {
    pub memory_enabled: bool,
    pub mask_enabled: bool,
    pub mask_mark_enabled: bool,
    pub collecting: bool,
    pub collect_masks: bool,
    pub debug: bool,
    pub actor: Option<GoalActor>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryCounter([u64; 8]);

impl MemoryCounter {
    pub fn from_bits(bits: impl IntoIterator<Item = bool>) -> Option<Self> {
        let mut sample = [0; 8];
        let mut count = 0;
        for (index, white) in bits.into_iter().enumerate() {
            if index >= 460 {
                return None;
            }
            sample[index / 64] |= u64::from(white) << (index % 64);
            count += 1;
        }
        (count == 460).then_some(Self(sample))
    }

    fn changed_from(self, old: Self) -> bool {
        self.0.iter().map(|word| word.count_ones()).sum::<u32>() >= 4
            && self
                .0
                .iter()
                .zip(old.0)
                .map(|(a, b)| (*a ^ b).count_ones())
                .sum::<u32>()
                >= 4
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MemoryCandidate {
    pub title: Option<GoalName>,
    pub effect: Option<GoalName>,
    pub recommended: Option<bool>,
    pub refresh_available: Option<bool>,
    pub refresh_exhausted: bool,
    pub refresh_remaining: Option<u8>,
    pub counter: Option<MemoryCounter>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaskStage {
    Actor,
    Offer,
    Replacement,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MarkFamily {
    Light,
    Dark,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaskActorButton {
    Absent,
    Present(LogicalPoint),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaskCounter {
    Count(u8),
    Shape(CounterShape),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CounterShape {
    width: u8,
    height: u8,
    rows: [u32; 20],
}

impl CounterShape {
    pub fn from_bits(width: usize, height: usize, bits: &[u8]) -> Option<Self> {
        if !(1..=17).contains(&width)
            || !(10..=20).contains(&height)
            || width * height != bits.len()
        {
            return None;
        }
        let mut rows = [0_u32; 20];
        for (row, line) in rows.iter_mut().zip(bits.chunks_exact(width)) {
            for (column, bit) in line.iter().enumerate() {
                match bit {
                    b'1' => *row |= 1 << column,
                    b'0' => {}
                    _ => return None,
                }
            }
        }
        let shape = Self {
            width: width as u8,
            height: height as u8,
            rows,
        };
        (shape.ink() >= 20).then_some(shape)
    }

    fn ink(self) -> u32 {
        self.rows.iter().map(|row| row.count_ones()).sum()
    }

    fn resembles(self, model: Self) -> bool {
        if self.width.abs_diff(model.width) > 2 || self.height.abs_diff(model.height) > 2 {
            return false;
        }
        let limit = 12 * u32::from(model.width) * u32::from(model.height);
        let required = 78 * model.ink();
        for dx in -1_i32..=1 {
            for dy in -1_i32..=1 {
                let (mut errors, mut hits) = (0, 0);
                for y in 0..i32::from(model.height).max(i32::from(self.height) + 1) {
                    let want = model.rows.get(y as usize).copied().unwrap_or(0);
                    let observed = self.rows.get((y + dy) as usize).copied().unwrap_or(0);
                    let shifted = if dx < 0 {
                        observed << -dx
                    } else {
                        observed >> dx
                    };
                    errors += (want ^ shifted).count_ones();
                    hits += (want & shifted).count_ones();
                }
                if 100 * errors <= limit && 100 * hits >= required {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaskPortraits {
    Three([MaskPortrait; 3]),
    PartialThree([Option<MaskPortrait>; 3]),
    Two([MaskPortrait; 2]),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MaskLayout {
    #[default]
    Unknown,
    Two,
    Three,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MaskEvidence {
    pub layout: MaskLayout,
    pub portraits: Option<MaskPortraits>,
    pub body_name: Option<GoalName>,
    /// Full left card read on the engraving screen with a verified actor.
    pub equipped_body_name: Option<GoalName>,
    pub two_card_bodies: Option<[(u16, Option<GoalName>); 2]>,
    pub body_receipt_name: Option<GoalName>,
    pub body_choice: Option<LogicalPoint>,
    pub stage: Option<MaskStage>,
    pub actor_button: Option<MaskActorButton>,
    pub selected_actor: Option<GoalActor>,
    pub mark_name: Option<GoalName>,
    pub mark_family: Option<MarkFamily>,
    pub slots: Option<[Option<MarkFamily>; 2]>,
    // Receipt glyph calibration for the current name, locale, and each possible slot.
    pub mark_receipt_supported: [bool; 2],
    pub refresh_available: Option<bool>,
    pub refresh_counter: Option<MaskCounter>,
    /// Display only. The engraving refresh proof still uses the original shape.
    pub engraving_refresh_remaining: Option<u8>,
    pub escape_menu_collapsed: Option<bool>,
    pub mark_receipt: Option<MaskMarkReceipt>,
    pub mark_receipts: [Option<MaskMarkReceipt>; 2],
}

/// Three options use party order. With only two options the missing character
/// is not necessarily the last one, so screen position alone is insufficient.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActorMask<'a> {
    Unresolved,
    Absent,
    Visible(LogicalPoint, Option<&'a GoalName>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaskMarkReceipt {
    pub known_name: GoalName,
    pub slots: [Option<MarkFamily>; 2],
}

#[derive(Clone, Debug, Default)]
pub struct PowerEvidence {
    pub escaping: bool,
    pub blocked: bool,
    pub cards_ready: Option<bool>,
    pub confirmation_ready: Option<bool>,
    pub selected_center: Option<u16>,
    pub selection_readable: bool,
    pub candidates: [MemoryCandidate; 3],
    pub workshop_title: Option<GoalName>,
    pub upgrade_titles: [Option<GoalName>; 2],
    pub workshop_process: Option<bool>,
    pub workshop_change: Option<bool>,
    pub mask: MaskEvidence,
    pub readback: RewardReadback,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryAssignment {
    pub actor: GoalActor,
    pub fact: Option<GoalFact>,
    pub title: Option<GoalName>,
    pub preset: bool,
}

pub(crate) fn named_memory(ledger: &GoalLedger, title: &str) -> Option<GoalFact> {
    let goal = ledger.item(GoalKind::Memory)?;
    let card = GoalName::from(title);
    let name = match goal.memory_identity() {
        MemoryIdentity::AnyOf(names) if names.contains(&card) => goal.label().into(),
        MemoryIdentity::Target if ledger.wants(GoalKind::Memory, Some(&card)) => card.clone(),
        _ => return None,
    };
    Some(GoalFact::Memory {
        name,
        card_name: Some(card),
    })
}

#[derive(Clone, Debug)]
struct Choice {
    page: PageId,
    point: LogicalPoint,
    opened: u64,
    sequence: u64,
    retried: bool,
    state: ChoiceState,
    fact: Option<GoalFact>,
    title: Option<GoalName>,
    memory_preset: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ChoiceState {
    Selected,
    Submitted,
    AwaitingMask(TransactionId),
}

#[derive(Clone, Debug)]
struct MemoryRefreshSource {
    title: Option<GoalName>,
    remaining: Option<u8>,
}

#[derive(Clone, Debug)]
struct MemoryRefresh {
    slot: usize,
    before: MemoryCounter,
    source: MemoryRefreshSource,
    sent_at: u64,
    sequence: u64,
    retried: bool,
    resumed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RefreshProof {
    Exhausted,
    Offer(GoalName),
    Counter(MaskCounter),
}

#[derive(Clone, Debug)]
struct MaskRefresh {
    sent_at: u64,
    sequence: u64,
    offer: Option<GoalName>,
    counter: Option<MaskCounter>,
    seen: Option<(RefreshProof, u64, u64)>,
    retried: bool,
}

#[derive(Clone, Debug)]
struct MarkClaim {
    tx: TransactionId,
    slot: usize,
    retry_visit: Option<crate::PageVisit>,
    expected: MaskMarkReceipt,
    fact: GoalFact,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Wait {
    Cards,
    Title,
    Recommendation,
    Effect,
    Refresh,
    WorkshopProcess,
    WorkshopChange,
    MaskStage,
    MaskActor,
    MaskName,
    MaskButton,
    MaskSlots,
    EscapeMenu,
}

#[derive(Clone, Debug)]
struct WorkshopAttempt {
    at: u64,
    count: u8,
}

#[derive(Clone, Debug, Default)]
pub struct PowerState {
    current: Option<PageId>,
    entered: u64,
    waits: BTreeMap<Wait, u64>,
    choice: Option<Choice>,
    assignment: Option<MemoryAssignment>,
    memory_refresh: Option<MemoryRefresh>,
    blocked_refresh: [Option<MemoryRefreshSource>; 3],
    memory_exhausted: bool,
    process_not_before: u64,
    process_disabled_since: Option<u64>,
    workshop_attempt: Option<WorkshopAttempt>,
    workshop_replacement_seen: bool,
    workshop_finished: bool,
    mask_refresh: Option<MaskRefresh>,
    mask_actor_selected: bool,
    mask_held: Option<GoalActor>,
    mask_portraits: MaskRoster,
    mask_reason: Option<(u64, &'static str)>,
    mark_claim: Option<MarkClaim>,
    unread_mark: Option<(u64, u64)>,
}

impl PowerState {
    pub fn mask_reason(&self, sequence: u64) -> Option<&'static str> {
        self.mask_reason
            .filter(|(seq, _)| *seq == sequence)
            .map(|(_, reason)| reason)
    }

    // A downstream fallback must not replace the original reason for passing on an offer.
    fn explain_mask(&mut self, ctx: &RuleContext, reason: &'static str) {
        if self.mask_reason(ctx.frame.sequence).is_none() {
            self.mask_reason = Some((ctx.frame.sequence, reason));
        }
    }

    fn mask_skip(&mut self, ctx: &RuleContext, reason: &'static str) -> RewardPlan {
        self.explain_mask(ctx, reason);
        skip(SKIP)
    }

    pub fn actor_mask<'a>(&self, mask: &'a MaskEvidence, actor: GoalActor) -> ActorMask<'a> {
        let index = actor_index(actor);
        if mask.layout == MaskLayout::Three {
            let point = mask
                .body_choice
                .unwrap_or_else(|| LogicalPoint::new([298, 668, 1038][index], 335));
            return ActorMask::Visible(point, mask.body_name.as_ref());
        }
        let (MaskLayout::Two, Some(choices)) = (mask.layout, &mask.two_card_bodies) else {
            return ActorMask::Unresolved;
        };
        let (Some(anchors), Some(MaskPortraits::Two(pair))) =
            (self.mask_portraits.anchors(), &mask.portraits)
        else {
            return ActorMask::Unresolved;
        };
        let Some(owners) = aligned_pair(&anchors, pair) else {
            return ActorMask::Unresolved;
        };
        let Some(slot) = owners.iter().position(|&owner| owner == index) else {
            return ActorMask::Absent;
        };
        let (x, name) = &choices[slot];
        ActorMask::Visible(LogicalPoint::new(*x, 335), name.as_ref())
    }

    /// A selected character's equipped card is independent evidence even when
    /// the brief award notification was missed. An empty slot alone proves nothing.
    pub(crate) fn equipped_mask(
        cfg: &PowerConfig,
        view: &PowerEvidence,
        ledger: &mut GoalLedger,
        sequence: u64,
    ) -> Option<Result<bool, crate::GoalError>> {
        let mask = &view.mask;
        let actor = cfg.actor?;
        let name = mask.equipped_body_name.as_ref()?;
        let slots = mask.slots?;
        if !cfg.mask_enabled
            || cfg.collect_masks
            || view.blocked
            || view.escaping
            || actor != ledger.actor()
            || mask.stage != Some(MaskStage::Offer)
            || mask.selected_actor != Some(actor)
            || ledger.mask() == Some(name)
            || ledger.mask().is_none() && !ledger.wants(GoalKind::Mask, Some(name))
        {
            return None;
        }
        ledger.forget_empty_mask_slots(slots.map(|slot| slot.is_some()));
        Some(ledger.receive(crate::GoalReceipt {
            // A wearer can return to the original mask after a replacement.
            id: format!("equipped-mask:{}:{sequence}", ledger.round()).into(),
            actor: Some(actor),
            confirmed: true,
            fact: GoalFact::Mask(name.clone()),
        }))
    }

    pub fn take_memory_assignment(&mut self) -> Option<MemoryAssignment> {
        self.assignment.take()
    }
    pub fn memory_target_exhausted(&self) -> bool {
        self.memory_exhausted
    }
    pub fn workshop_finished(&self) -> bool {
        self.workshop_finished
    }

    // The last workshop choice can consume the opportunity and go straight
    // to settlement. A standalone replacement screen proves no such visit.
    pub(crate) fn exited_workshop_choice(&self, frame: crate::FrameSnapshot) -> bool {
        self.current == Some(PageId::MemoryReplacement)
            && self.workshop_attempt.is_some()
            && matches!(
                frame.page,
                PageId::Settlement | PageId::CheckpointNotice | PageId::Route
            )
            && frame.is_complete()
            && !frame.flags.network_retry
    }

    pub fn resume(&mut self) {
        if let Some(refresh) = &mut self.memory_refresh {
            refresh.resumed = true;
        }
    }

    pub(crate) fn disable_mark_retry(&mut self, tx: TransactionId) {
        if let Some(claim) = &mut self.mark_claim
            && claim.tx == tx
        {
            claim.retry_visit = None;
        }
    }

    pub fn ack(&mut self, receipt: ReceiptEvidence) {
        // A notice is an interrupt, so observe() may never see a departure from
        // the mask board. Retire only its own choice, also on expiry/cancel.
        if receipt.action == ActionTag::MaskConfirm
            && self.choice.as_ref().is_some_and(|choice| {
                choice.state == ChoiceState::AwaitingMask(receipt.transaction)
            })
        {
            self.choice = None;
            self.mask_refresh = None;
        }
        if receipt.action == ActionTag::MaskEngravingConfirm
            && self
                .mark_claim
                .as_ref()
                .is_some_and(|claim| claim.tx == receipt.transaction)
        {
            self.mark_claim = None;
        }
    }

    pub fn readback(&self, frame: crate::FrameSnapshot, view: &PowerEvidence) -> RewardReadback {
        if frame.page == PageId::MaskEngraving
            && frame.is_complete()
            && !frame.flags.network_retry
            && !view.blocked
            && !view.escaping
            && view.mask.stage == Some(MaskStage::Offer)
            && view.mask.slots.is_some()
            && view.mask.equipped_body_name.is_none()
        {
            return RewardReadback {
                unread_equipped_mask_actor: view.mask.selected_actor,
                ..view.readback.clone()
            };
        }
        if frame.page == PageId::Notice
            && frame.is_complete()
            && !frame.flags.network_retry
            && let Some(name) = &view.mask.body_receipt_name
        {
            return RewardReadback {
                fact: Some(GoalFact::Mask(name.clone())),
                ..RewardReadback::default()
            };
        }
        if let Some(claim) = &self.mark_claim {
            let verified = frame.page == PageId::Notice
                && frame.is_complete()
                && !frame.flags.network_retry
                && (view.mask.mark_receipt.as_ref() == Some(&claim.expected)
                    || view.mask.mark_receipts[claim.slot].as_ref() == Some(&claim.expected));
            return RewardReadback {
                fact: verified.then(|| claim.fact.clone()),
                ..RewardReadback::default()
            };
        }
        view.readback.clone()
    }

    /// Preserve active choices through ordinary overlays and clear them on verified departures.
    pub fn observe(&mut self, ctx: &RuleContext) {
        let page = ctx.frame.page;
        if !ctx.frame.is_complete() || ctx.frame.flags.network_retry {
            return;
        }
        if page == PageId::CardDetail {
            self.choice = None;
        }
        if crate::is_interrupt_page(page) || self.current == Some(page) {
            return;
        }
        if page == PageId::Formation {
            *self = Self::default();
        }
        self.current = Some(page);
        self.entered = ctx.now_ms;
        self.waits.clear();
        self.choice = None;
        self.mask_refresh = None;
        self.unread_mark = None;
        self.mask_actor_selected = false;
        if page != PageId::CardRecipient {
            self.assignment = None;
        }
        if page != PageId::MemoryOffer {
            self.memory_refresh = None;
            self.memory_exhausted = false;
            self.blocked_refresh = Default::default();
        }
        if page == PageId::MemoryReplacement {
            self.workshop_replacement_seen = true;
        }
        if !matches!(
            page,
            PageId::Workshop | PageId::MemoryReplacement | PageId::MemoryUpgrade
        ) {
            self.workshop_attempt = None;
            self.workshop_replacement_seen = false;
            self.process_disabled_since = None;
        }
        if page != PageId::MaskEngraving {
            self.mark_claim = None;
        }
    }

    pub(crate) fn owns(page: PageId) -> bool {
        matches!(
            page,
            PageId::MaskOffer
                | PageId::MaskEngraving
                | PageId::MemoryOffer
                | PageId::PromiseOffer
                | PageId::Workshop
                | PageId::MemoryReplacement
                | PageId::MemoryUpgrade
        )
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &PowerConfig,
        view: &PowerEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        let page = ctx.frame.page;
        let owns = Self::owns(page);
        if !ctx.frame.is_complete() || ctx.frame.flags.network_retry {
            return owns.then(idle);
        }
        self.observe(ctx);
        if !owns {
            return None;
        }
        if page == PageId::MaskOffer {
            self.mask_portraits.enter(ledger.round());
            if !cfg.collect_masks && ledger.mask().is_some() && !view.escaping {
                self.choice = None;
                return Some(self.mask_skip(ctx, "本轮无需再领面具"));
            }
            if !view.blocked && !view.escaping && view.mask.layout == MaskLayout::Three {
                match view.mask.portraits {
                    Some(MaskPortraits::Three(faces)) => {
                        self.mask_portraits.observe(faces.map(Some))
                    }
                    Some(MaskPortraits::PartialThree(faces)) => self.mask_portraits.observe(faces),
                    _ => {}
                }
            }
        }
        if view.escaping && page != PageId::MemoryOffer {
            self.choice = None;
        }
        if self.choice.is_some() {
            return Some(self.confirm_choice(ctx, cfg, view, ledger, tx));
        }
        Some(match page {
            PageId::MemoryOffer => self.memory_offer(ctx, cfg, view, ledger),
            PageId::MemoryReplacement => self.memory_change(ctx, cfg, view),
            PageId::Workshop => self.workshop(ctx, cfg, view, ledger),
            PageId::MemoryUpgrade => tap(
                ActionTag::BottomConfirm,
                LogicalPoint::new(640, 669),
                Completion::Advanced,
            ),
            PageId::PromiseOffer => tap(ActionTag::PromiseConfirm, CONFIRM, Completion::Advanced),
            PageId::MaskOffer => self.mask_offer(ctx, cfg, view, ledger),
            PageId::MaskEngraving => self.mask_mark(ctx, cfg, view, ledger, tx),
            _ => unreachable!(),
        })
    }

    fn wait(
        &mut self,
        ctx: &RuleContext,
        key: Wait,
        unread: bool,
        timeout: u64,
        debug: bool,
    ) -> bool {
        if !unread {
            self.waits.remove(&key);
            return false;
        }
        let started = *self.waits.entry(key).or_insert(ctx.now_ms);
        !debug && ctx.now_ms.saturating_sub(started) >= timeout
    }

    fn memory_offer(
        &mut self,
        ctx: &RuleContext,
        cfg: &PowerConfig,
        view: &PowerEvidence,
        ledger: &GoalLedger,
    ) -> RewardPlan {
        self.memory_exhausted = false;
        let goal = ledger.live(GoalKind::Memory);
        let identity = goal.as_ref().map(|need| need.item.memory_identity());
        let exact = identity.is_some_and(|kind| !matches!(kind, MemoryIdentity::Unrestricted));
        let eligible = if exact {
            view.candidates
                .iter()
                .enumerate()
                .filter_map(|(index, candidate)| {
                    let fact = named_memory(ledger, candidate.title.as_ref()?.as_str())?;
                    Some((index, Some(fact)))
                })
                .min_by_key(|(index, _)| {
                    (view.candidates[*index].recommended != Some(true), *index)
                })
                .or_else(|| {
                    if view.cards_ready != Some(true)
                        || !identity.is_some_and(|kind| match kind {
                            MemoryIdentity::Target => true,
                            MemoryIdentity::AnyOf(names) => names.len() == 1,
                            MemoryIdentity::Unrestricted => false,
                        })
                    {
                        return None;
                    }
                    let slot = match view.candidates.each_ref().map(|card| card.recommended) {
                        [Some(true), Some(false), Some(false)] => 0,
                        [Some(false), Some(true), Some(false)] => 1,
                        [Some(false), Some(false), Some(true)] => 2,
                        _ => return None,
                    };
                    view.candidates[slot]
                        .title
                        .is_none()
                        .then_some((slot, None))
                })
        } else {
            None
        };
        if cfg.memory_enabled
            && let Some(refresh) = self.memory_refresh.clone()
            && let Some(plan) = self.memory_refresh_result(
                ctx,
                view,
                refresh,
                eligible.as_ref().map(|(slot, _)| *slot),
            )
        {
            return plan;
        }
        if view.escaping {
            return self.memory_select(ctx, 0, None, None);
        }
        let ready = view.cards_ready == Some(true);
        let expired = self.wait(ctx, Wait::Cards, !ready, 2_500, cfg.debug);
        if !cfg.memory_enabled {
            return if ready || expired {
                self.plain_memory(ctx, view)
            } else {
                idle()
            };
        }
        if ctx.now_ms.saturating_sub(self.entered) < 1_000 {
            return idle();
        }
        let unread_title = exact && view.candidates.iter().any(|card| card.title.is_none());
        let picked = if exact {
            // 先给迟到的目标卡名复核机会，持续未读时只刷新已知非目标槽。
            let reviewed = self.wait(ctx, Wait::Title, ready && unread_title, 3_000, cfg.debug);
            if eligible.is_none() && (!ready || (unread_title && !reviewed)) {
                return idle();
            }
            eligible
        } else {
            if expired {
                return self.plain_memory(ctx, view);
            }
            if !ready {
                return idle();
            }
            let mut selected = None;
            for (index, candidate) in view.candidates.iter().enumerate() {
                match candidate.recommended {
                    None if self.wait(ctx, Wait::Recommendation, true, 2_500, cfg.debug) => {
                        return self.memory_select(ctx, 0, None, None);
                    }
                    None => return idle(),
                    Some(true) => {
                        selected = Some((index, candidate));
                        break;
                    }
                    Some(false) => {}
                }
            }
            self.waits.remove(&Wait::Recommendation);
            if let Some((index, candidate)) = selected {
                if goal.is_some() && candidate.effect.is_none() {
                    return if self.wait(ctx, Wait::Effect, true, 2_500, cfg.debug) {
                        self.memory_select(ctx, 0, None, None)
                    } else {
                        idle()
                    };
                }
                self.waits.remove(&Wait::Effect);
                let fact = candidate
                    .effect
                    .as_ref()
                    .filter(|name| ledger.wants(GoalKind::Memory, Some(name)))
                    .map(|name| GoalFact::Memory {
                        name: name.clone(),
                        card_name: candidate.title.clone(),
                    });
                Some((index, fact))
            } else {
                None
            }
        };
        if let Some((index, fact)) = picked {
            let candidate = &view.candidates[index];
            let plan = self.memory_select(ctx, index, fact, candidate.title.clone());
            if let Some(choice) = &mut self.choice {
                choice.memory_preset = candidate.recommended == Some(true);
            }
            return plan;
        }
        if goal.is_none() && ledger.item(GoalKind::Memory).is_some() {
            return self.plain_memory(ctx, view);
        }
        let mut unread = false;
        let mut blocked = false;
        // An unread slot is the last resort. Never spend it while a known
        // miss can be refreshed, or while another slot is still animating.
        let mut unknown = view
            .candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.title.is_none());
        let first_unread = unknown.next().map(|(i, _)| i);
        let last = first_unread.filter(|_| exact && unknown.next().is_none());
        if !cfg.collecting {
            for index in (0..3).filter(|i| Some(*i) != last).chain(last) {
                let candidate = &view.candidates[index];
                if exact
                    && candidate.title.is_none()
                    && (last != Some(index)
                        || unread
                        || candidate.recommended == Some(true)
                        || candidate.refresh_remaining.unwrap_or(0) == 0)
                {
                    continue;
                }
                // 动画也会使刷新按钮变灰，次数或零次模板才能证明耗尽。
                if candidate.refresh_available == Some(false)
                    && candidate
                        .refresh_remaining
                        .map_or(candidate.refresh_exhausted, |n| n == 0)
                {
                    continue;
                }
                // 灰帧可能短暂显示新卡或零次，实际发起新刷新时才释放原候选的限制。
                if let Some(old) = &self.blocked_refresh[index] {
                    let spent = matches!((old.remaining, candidate.refresh_remaining),
                        (Some(before), Some(now)) if now < before);
                    let changed = matches!((&old.title, &candidate.title),
                        (Some(before), Some(now)) if now != before);
                    if !spent && !changed {
                        blocked = true;
                        continue;
                    }
                }
                match (candidate.refresh_available, candidate.counter) {
                    (Some(true), Some(before)) if candidate.refresh_remaining != Some(0) => {
                        self.blocked_refresh[index] = None;
                        self.waits.remove(&Wait::Refresh);
                        if candidate.title.is_some() {
                            self.waits.remove(&Wait::Title);
                        }
                        self.memory_refresh = Some(MemoryRefresh {
                            slot: index,
                            before,
                            source: MemoryRefreshSource {
                                remaining: candidate.refresh_remaining,
                                title: candidate.title.clone(),
                            },
                            sent_at: ctx.now_ms,
                            sequence: ctx.frame.sequence,
                            retried: false,
                            resumed: false,
                        });
                        return memory_refresh_tap(index);
                    }
                    _ => unread = true,
                }
            }
        }
        if unread && !self.wait(ctx, Wait::Refresh, true, 2_000, false) {
            return idle();
        }
        if unread_title {
            let index = first_unread.expect("an unread title is visible");
            let preset = view.candidates[index].recommended == Some(true);
            let plan = self.memory_select(ctx, index, None, None);
            if let Some(choice) = &mut self.choice {
                choice.memory_preset = preset;
            }
            return plan;
        }
        if !unread && !blocked && goal.is_some() && !cfg.collecting {
            self.memory_exhausted = true;
        }
        self.memory_select(ctx, 0, None, view.candidates[0].title.clone())
    }

    fn plain_memory(&mut self, ctx: &RuleContext, view: &PowerEvidence) -> RewardPlan {
        if view.cards_ready != Some(false) {
            return self.memory_select(ctx, 0, None, None);
        }
        view.candidates
            .iter()
            .position(|candidate| candidate.title.is_some())
            .map_or_else(idle, |slot| self.memory_select(ctx, slot, None, None))
    }

    fn memory_select(
        &mut self,
        ctx: &RuleContext,
        index: usize,
        fact: Option<GoalFact>,
        title: Option<GoalName>,
    ) -> RewardPlan {
        let point = LogicalPoint::new(
            MEMORY_CENTERS[index],
            if ctx.frame.page == PageId::MemoryOffer {
                311
            } else {
                333
            },
        );
        self.select(ctx, point, fact, title)
    }

    fn memory_change(
        &mut self,
        ctx: &RuleContext,
        cfg: &PowerConfig,
        view: &PowerEvidence,
    ) -> RewardPlan {
        if !cfg.memory_enabled || view.escaping {
            return skip(SKIP);
        }
        if ctx.now_ms.saturating_sub(self.entered) < 1_000 {
            return idle();
        }
        if view.cards_ready != Some(true) {
            return if self.wait(ctx, Wait::Cards, true, 2_500, cfg.debug) {
                skip(SKIP)
            } else {
                idle()
            };
        }
        self.waits.remove(&Wait::Cards);
        if let Some(index) = view
            .candidates
            .iter()
            .position(|candidate| candidate.recommended == Some(true))
        {
            return self.memory_select(ctx, index, None, None);
        }
        let unread = view
            .candidates
            .iter()
            .any(|candidate| candidate.recommended.is_none());
        if unread && !self.wait(ctx, Wait::Recommendation, true, 2_500, cfg.debug) {
            idle()
        } else {
            skip(SKIP)
        }
    }

    fn memory_refresh_result(
        &mut self,
        ctx: &RuleContext,
        view: &PowerEvidence,
        mut refresh: MemoryRefresh,
        target: Option<usize>,
    ) -> Option<RewardPlan> {
        let age = ctx.now_ms.saturating_sub(refresh.sent_at);
        let timed_out = age >= 4_000;
        if age < 1_800 || ctx.frame.sequence <= refresh.sequence {
            return Some(idle());
        }
        let candidate = &view.candidates[refresh.slot];
        let matched_title = candidate.title.is_some() && refresh.source.title == candidate.title;
        let changed_title = candidate.title.is_some()
            && refresh.source.title.is_some()
            && !matched_title
            && (refresh.resumed || view.cards_ready == Some(true));
        // 同一数字可能随动画平移。核实扣次和补点都优先看余次，读空才比较轮廓。
        let (spent, unchanged) = match (refresh.source.remaining, candidate.refresh_remaining) {
            (Some(before), Some(now)) => (now < before, now == before),
            _ => (
                candidate
                    .counter
                    .is_some_and(|counter| counter.changed_from(refresh.before)),
                candidate.counter == Some(refresh.before),
            ),
        };
        if spent || candidate.refresh_exhausted || changed_title {
            // The last charge can disappear before the cards have changed.
            // Reuse the pending refresh deadline and accept a verified target sooner.
            let last_charge_spent = candidate.refresh_remaining == Some(0)
                || candidate.refresh_remaining.is_none() && candidate.refresh_exhausted;
            if last_charge_spent && !changed_title && target.is_none() && !timed_out {
                return Some(idle());
            }
            self.waits.remove(&Wait::Title);
            self.memory_refresh = None;
            return Some(idle());
        }
        // 迟到的目标或已核实的唯一预设标优先于旧补点，补读本身不算换卡。
        let target_visible = target.is_some_and(|slot| {
            slot != refresh.slot
                || refresh.source.title.is_none()
                || view.candidates[slot].title.is_none()
        });
        if !view.escaping
            && (target_visible
                || (refresh.source.title.is_none()
                    && candidate.title.is_none()
                    && candidate.recommended == Some(true)
                    && view.cards_ready == Some(true)))
        {
            self.memory_refresh = None;
            return None;
        }
        // 首击余次读空时，仅用同名且数字轮廓未变的补点或超时帧补齐。
        if refresh.source.remaining.is_none() && matched_title && unchanged {
            refresh.source.remaining = candidate.refresh_remaining;
        }
        if timed_out {
            self.blocked_refresh[refresh.slot] = Some(refresh.source);
            self.memory_refresh = None;
            return Some(idle());
        }
        if age >= 3_000
            && !refresh.retried
            && unchanged
            && candidate.refresh_available == Some(true)
            && (!refresh.resumed || matched_title)
        {
            refresh.retried = true;
            refresh.sent_at = ctx.now_ms;
            refresh.sequence = ctx.frame.sequence;
            let index = refresh.slot;
            self.memory_refresh = Some(refresh);
            return Some(memory_refresh_tap(index));
        }
        Some(idle())
    }

    fn workshop(
        &mut self,
        ctx: &RuleContext,
        cfg: &PowerConfig,
        view: &PowerEvidence,
        ledger: &GoalLedger,
    ) -> RewardPlan {
        if !cfg.memory_enabled {
            return skip(LEAVE);
        }
        if ctx.now_ms < self.process_not_before {
            return idle();
        }
        if view.escaping {
            return tap(
                ActionTag::EscapeMenu,
                ESCAPE,
                Completion::Page(PageId::Escape),
            );
        }
        if !ledger.memory_upgrade_pending() || self.workshop_finished {
            return skip(LEAVE);
        }
        let Some(process_allowed) = view.workshop_process else {
            if self.wait(ctx, Wait::WorkshopProcess, true, 2_500, cfg.debug) {
                return skip(LEAVE);
            }
            return idle();
        };
        self.waits.remove(&Wait::WorkshopProcess);
        if process_allowed {
            self.process_disabled_since = None;
            self.process_not_before = ctx.now_ms.saturating_add(1_000);
            return tap(
                ActionTag::WorkshopProcess,
                LogicalPoint::new(1090, 573),
                Completion::SamePage,
            );
        }
        let since = *self.process_disabled_since.get_or_insert(ctx.now_ms);
        if ctx.now_ms.saturating_sub(since) < 500 {
            return idle();
        }
        if self
            .workshop_attempt
            .as_ref()
            .is_some_and(|attempt| ctx.now_ms.saturating_sub(attempt.at) < 3_000)
        {
            return idle();
        }
        if !self.workshop_replacement_seen
            && self
                .workshop_attempt
                .as_ref()
                .is_none_or(|attempt| attempt.count < 2)
        {
            if view.workshop_change == Some(true) {
                self.workshop_attempt = Some(WorkshopAttempt {
                    at: ctx.now_ms,
                    count: self
                        .workshop_attempt
                        .as_ref()
                        .map_or(1, |prior| prior.count + 1),
                });
                return tap(
                    ActionTag::WorkshopChange,
                    LogicalPoint::new(190, 573),
                    Completion::Page(PageId::MemoryReplacement),
                );
            }
            if view.workshop_change.is_none() && self.workshop_attempt.is_none() {
                return if self.wait(ctx, Wait::WorkshopChange, true, 2_500, cfg.debug) {
                    skip(LEAVE)
                } else {
                    idle()
                };
            }
        }
        self.workshop_finished = view.workshop_change == Some(false);
        skip(LEAVE)
    }

    fn mask_offer(
        &mut self,
        ctx: &RuleContext,
        cfg: &PowerConfig,
        view: &PowerEvidence,
        ledger: &GoalLedger,
    ) -> RewardPlan {
        let goal = ledger.wants(GoalKind::Mask, None);
        if !(cfg.mask_enabled || cfg.collect_masks) || view.escaping || !(goal || cfg.collect_masks)
        {
            return self.mask_skip(
                ctx,
                if view.escaping {
                    "准备离开本局"
                } else if !cfg.mask_enabled {
                    "未开启面具目标"
                } else {
                    "本轮无需再领面具"
                },
            );
        }
        let Some(actor) = cfg.actor else {
            return idle();
        };
        if !cfg.collect_masks && self.mask_held == Some(actor) {
            return self.mask_skip(ctx, "该角色已有面具");
        }
        if self
            .mask_refresh
            .as_ref()
            .is_some_and(|refresh| ctx.now_ms.saturating_sub(refresh.sent_at) < 1_500)
        {
            return idle();
        }
        let mask = &view.mask;
        let (point, name) = match self.actor_mask(mask, actor) {
            ActorMask::Visible(point, name) => (point, name),
            ActorMask::Absent => return self.mask_skip(ctx, "两张面具均不属于目标角色"),
            ActorMask::Unresolved => {
                let reason = if mask.layout == MaskLayout::Unknown {
                    "面具卡位未看清，保留刷新次数"
                } else if self.mask_portraits.anchors().is_none() {
                    "缺少本轮三人头像参照"
                } else if mask.portraits.is_none() {
                    "两张面具的头像未看清"
                } else {
                    "头像与本轮队伍无法一一对应"
                };
                self.explain_mask(ctx, reason);
                return self.mask_wait(ctx, cfg, Wait::MaskActor);
            }
        };
        self.waits.remove(&Wait::MaskActor);
        if self.mask_refresh.is_none() && name.is_none() {
            if !self.wait(ctx, Wait::MaskName, true, 2_500, cfg.debug) {
                return idle();
            }
            if cfg.collect_masks
                || mask.refresh_available != Some(true)
                || !matches!(mask.refresh_counter, Some(MaskCounter::Count(1..=3)))
            {
                return self.mask_skip(ctx, "面具效果未读清，无法继续刷新");
            }
        }
        self.waits.remove(&Wait::MaskName);
        if let Some(name) = name
            && ledger.wants(GoalKind::Mask, Some(name))
            && (!cfg.collect_masks || mask.refresh_available.is_some())
        {
            return self.select(ctx, point, Some(GoalFact::Mask(name.clone())), None);
        }
        if cfg.collect_masks
            && mask.refresh_available == Some(false)
            && let Some(name) = name.filter(|name| name.as_str() != "无模")
        {
            let fact = ledger
                .wants(GoalKind::Mask, Some(name))
                .then(|| GoalFact::Mask(name.clone()));
            return self.select(ctx, point, fact, None);
        }
        self.mask_refresh(ctx, cfg, mask, name.cloned(), false)
    }

    fn mask_mark(
        &mut self,
        ctx: &RuleContext,
        cfg: &PowerConfig,
        view: &PowerEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        let mark = &view.mask;
        if !(cfg.mask_mark_enabled || cfg.collect_masks) {
            return self.mask_skip(ctx, "未开启面具刻印目标");
        }
        if view.escaping {
            return match mark.escape_menu_collapsed {
                Some(true) => tap(
                    ActionTag::EscapeMenu,
                    ESCAPE,
                    Completion::Page(PageId::Escape),
                ),
                Some(false) => self.mask_skip(ctx, "准备离开本局"),
                None => self.mask_wait(ctx, cfg, Wait::EscapeMenu),
            };
        }
        let body_pending = ledger.wants(GoalKind::Mask, None) && !cfg.collect_masks;
        if !cfg.collect_masks
            && (!ledger.wants(GoalKind::MaskEngraving, None)
                || body_pending && ledger.mask().is_some())
        {
            return self.mask_skip(
                ctx,
                if body_pending {
                    "尚未取得目标面具"
                } else {
                    "本轮无需再领面具刻印"
                },
            );
        }
        let Some(actor) = cfg.actor else {
            return idle();
        };
        match mark.stage {
            Some(MaskStage::Replacement) => return self.mask_skip(ctx, "保留已有刻印"),
            Some(MaskStage::Actor) => {
                return match mark.actor_button {
                    Some(MaskActorButton::Present(point)) if !self.mask_actor_selected => {
                        self.mask_actor_selected = true;
                        tap(ActionTag::SelectCard, point, Completion::Advanced)
                    }
                    Some(MaskActorButton::Absent) => self.mask_skip(ctx, "目标角色不在刻印候选中"),
                    _ => self.mask_wait(ctx, cfg, Wait::MaskActor),
                };
            }
            Some(MaskStage::Offer) => {}
            None => return self.mask_wait(ctx, cfg, Wait::MaskStage),
        }
        if mark.selected_actor != Some(actor) {
            return self.mask_wait(ctx, cfg, Wait::MaskActor);
        }
        // A mark belongs to the worn mask, not merely to the wearer.
        if !cfg.collect_masks
            && let Some(worn) = mark.equipped_body_name.as_ref()
            && ledger.mask().map_or_else(
                || body_pending && !ledger.wants(GoalKind::Mask, Some(worn)),
                |credited| credited != worn,
            )
        {
            return self.mask_skip(ctx, "穿戴的面具与目标不符");
        }
        self.waits.remove(&Wait::MaskActor);
        if self
            .mask_refresh
            .as_ref()
            .is_some_and(|refresh| ctx.now_ms.saturating_sub(refresh.sent_at) < 1_500)
        {
            return idle();
        }
        if body_pending {
            let Some(slots) = mark.slots else {
                return self.mask_wait(ctx, cfg, Wait::MaskSlots);
            };
            self.mask_held = Some(actor);
            if slots.iter().all(Option::is_some) {
                return self.mask_skip(ctx, "面具刻印槽已满");
            }
        }
        if let Some(claim) = &mut self.mark_claim {
            // The engine releases the tap before the receipt expires. A retry
            // on the unchanged board must leave the first receipt in charge.
            if view.blocked {
                return idle();
            }
            let mut before = claim.expected.slots;
            let family = before[claim.slot].take();
            if claim.retry_visit == Some(ctx.visit)
                && mark.mark_name.as_ref() == Some(&claim.expected.known_name)
                && mark.mark_family == family
                && mark.slots == Some(before)
                && mark.mark_receipt_supported[claim.slot]
            {
                claim.retry_visit = None;
                self.explain_mask(ctx, "原刻印仍可选，补确认一次");
                return tap(
                    ActionTag::SimpleRewardConfirm,
                    CONFIRM,
                    Completion::Advanced,
                );
            }
            return self.mask_skip(ctx, "刻印到账未核实，不重复提交");
        }
        let name = mark.mark_name.as_ref();
        if name.is_none() && self.mask_refresh.is_none() {
            if !self.wait(ctx, Wait::MaskName, true, 2_500, cfg.debug) {
                return idle();
            }
            // Refresh is independent of the candidate's identity. Require both
            // the enabled control and its counter when the name stays unread.
            if cfg.collect_masks
                || mark.refresh_available != Some(true)
                || !matches!(
                    mark.refresh_counter,
                    Some(MaskCounter::Count(1..=3) | MaskCounter::Shape(_))
                )
            {
                return self.mask_skip(ctx, "刻印效果未读清，无法继续刷新");
            }
        }
        self.waits.remove(&Wait::MaskName);
        if name.is_some_and(|name| matches!(name.as_str(), "光刻" | "暗刻")) {
            let (sequence, started) = *self
                .unread_mark
                .get_or_insert((ctx.frame.sequence, ctx.now_ms));
            if ctx.frame.sequence <= sequence || ctx.now_ms.saturating_sub(started) < 350 {
                return idle();
            }
        } else {
            self.unread_mark = None;
        }
        if !cfg.collect_masks
            && let Some(name) = name
            && ledger.wants(GoalKind::MaskEngraving, Some(name))
        {
            let Some(mut slots) = mark.slots else {
                return self.mask_wait(ctx, cfg, Wait::MaskSlots);
            };
            let Some(index) = slots.iter().position(Option::is_none) else {
                return self.mask_skip(ctx, "面具刻印槽已满");
            };
            let Some(family) = mark.mark_family else {
                return self.mask_wait(ctx, cfg, Wait::MaskSlots);
            };
            if mark.mark_receipt_supported[index] {
                if view.blocked {
                    return idle();
                }
                let Some(tx) = tx else {
                    return idle();
                };
                slots[index] = Some(family);
                let expected = MaskMarkReceipt {
                    known_name: name.clone(),
                    slots,
                };
                let fact = GoalFact::MaskEngraving {
                    slot: Some([MaskSlot::First, MaskSlot::Second][index]),
                    name: name.clone(),
                };
                self.mark_claim = Some(MarkClaim {
                    tx,
                    slot: index,
                    retry_visit: Some(ctx.visit),
                    expected,
                    fact: fact.clone(),
                });
                return tracked(
                    ActionTag::MaskEngravingConfirm,
                    tx,
                    Some(fact),
                    RewardProof::NamedReward,
                )
                .with_actor(actor);
            }
            self.explain_mask(ctx, "该刻印无法核对到账");
        }
        self.mask_refresh(ctx, cfg, mark, name.cloned(), true)
    }

    fn mask_wait(&mut self, ctx: &RuleContext, cfg: &PowerConfig, key: Wait) -> RewardPlan {
        self.explain_mask(
            ctx,
            match key {
                Wait::MaskActor => "尚未核实目标角色",
                Wait::MaskButton => "刷新按钮未看清",
                Wait::MaskStage => "刻印页面未看清",
                Wait::MaskSlots => "刻印槽位或光暗属性未看清",
                _ => "退出按钮未看清",
            },
        );
        if self.wait(ctx, key, true, 2_500, cfg.debug && key != Wait::MaskActor) {
            skip(SKIP)
        } else {
            idle()
        }
    }

    fn mask_refresh(
        &mut self,
        ctx: &RuleContext,
        cfg: &PowerConfig,
        view: &MaskEvidence,
        offer: Option<GoalName>,
        mark: bool,
    ) -> RewardPlan {
        let point = if mark {
            LogicalPoint::new(1120, 481)
        } else {
            LogicalPoint::new(300, 669)
        };
        let specific = offer.filter(|name| {
            !matches!(
                name.as_str(),
                "无模" | "白模" | "黑模" | "无刻" | "光刻" | "暗刻"
            )
        });
        if let Some(refresh) = self.mask_refresh.as_mut() {
            if ctx.frame.sequence <= refresh.sequence {
                return idle();
            }
            let proof = if view.refresh_available == Some(false) {
                Some(RefreshProof::Exhausted)
            } else if !mark
                && let (Some(MaskCounter::Count(before)), Some(after @ MaskCounter::Count(_))) =
                    (refresh.counter, view.refresh_counter)
            {
                mask_counter_changed(MaskCounter::Count(before), after)
                    .then_some(RefreshProof::Counter(after))
            } else if let (Some(before), Some(after)) = (&refresh.offer, &specific)
                && before != after
            {
                Some(RefreshProof::Offer(after.clone()))
            } else if let (Some(before), Some(after)) = (refresh.counter, view.refresh_counter)
                && mask_counter_changed(before, after)
            {
                Some(RefreshProof::Counter(after))
            } else {
                None
            };
            let confirmed = refresh.seen.as_ref().zip(proof.as_ref()).is_some_and(
                |((seen, seq, at), current)| {
                    seen == current
                        && ctx.frame.sequence > *seq
                        && ctx.now_ms.saturating_sub(*at) >= 350
                },
            );
            if confirmed {
                self.mask_refresh = None;
                if specific.is_none() && !cfg.debug {
                    return idle();
                }
            } else {
                match proof {
                    Some(proof)
                        if refresh
                            .seen
                            .as_ref()
                            .is_none_or(|(previous, _, _)| previous != &proof) =>
                    {
                        refresh.seen = Some((proof, ctx.frame.sequence, ctx.now_ms));
                    }
                    None => refresh.seen = None,
                    _ => {}
                }
                let age = ctx.now_ms.saturating_sub(refresh.sent_at);
                let timeout = if mark { 5_500 } else { 3_000 };
                if age < timeout
                    || age < timeout + 1_000
                        && refresh
                            .seen
                            .as_ref()
                            .is_some_and(|(_, _, at)| ctx.now_ms.saturating_sub(*at) < 1_000)
                {
                    return idle();
                }
                if !mark
                    && !cfg.debug
                    && !refresh.retried
                    && view.refresh_available == Some(true)
                    && matches!(refresh.counter, Some(MaskCounter::Count(1..=3)))
                    && view.refresh_counter == refresh.counter
                {
                    refresh.retried = true;
                    refresh.sent_at = ctx.now_ms;
                    refresh.sequence = ctx.frame.sequence;
                    refresh.seen = None;
                    self.explain_mask(ctx, "刷新次数未变，补点一次");
                    return tap(ActionTag::MaskRefresh, point, Completion::SamePage);
                }
                return self.mask_skip(ctx, "未核实刷新结果，停止重复刷新");
            }
        }
        match view.refresh_available {
            None => self.mask_wait(ctx, cfg, Wait::MaskButton),
            Some(false) => self.mask_skip(
                ctx,
                if specific.is_some() {
                    "未命中目标，无法继续刷新"
                } else {
                    "未核实效果，无法继续刷新"
                },
            ),
            Some(true) => {
                self.waits.remove(&Wait::MaskButton);
                self.unread_mark = None;
                self.explain_mask(
                    ctx,
                    if cfg.collect_masks {
                        "采集下一组候选"
                    } else if specific.is_some() {
                        "未命中目标"
                    } else {
                        "未读清具体效果"
                    },
                );
                self.mask_refresh = Some(MaskRefresh {
                    sent_at: ctx.now_ms,
                    sequence: ctx.frame.sequence,
                    offer: specific,
                    counter: view.refresh_counter,
                    seen: None,
                    retried: false,
                });
                tap(ActionTag::MaskRefresh, point, Completion::SamePage)
            }
        }
    }

    fn select(
        &mut self,
        ctx: &RuleContext,
        point: LogicalPoint,
        fact: Option<GoalFact>,
        title: Option<GoalName>,
    ) -> RewardPlan {
        if !point.in_bounds() {
            return idle();
        }
        self.choice = Some(Choice {
            page: ctx.frame.page,
            point,
            opened: ctx.now_ms,
            sequence: ctx.frame.sequence,
            retried: false,
            state: ChoiceState::Selected,
            fact,
            title,
            memory_preset: false,
        });
        tap(ActionTag::SelectCard, point, Completion::SamePage)
    }

    fn confirm_choice(
        &mut self,
        ctx: &RuleContext,
        cfg: &PowerConfig,
        view: &PowerEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        let visible_mask = cfg
            .actor
            .filter(|_| ctx.frame.page == PageId::MaskOffer)
            .map(|actor| self.actor_mask(&view.mask, actor));
        let choice = self.choice.as_mut().expect("a card choice is active");
        let age = ctx.now_ms.saturating_sub(choice.opened);
        if choice.page != ctx.frame.page
            || age < 500
            || ctx.frame.sequence <= choice.sequence
            || view.blocked
        {
            return idle();
        }
        // Re-evaluate ownership before either a retry or confirmation, including
        // when a transient three-card frame replaced a two-card layout.
        if choice.page == PageId::MaskOffer && choice.state == ChoiceState::Selected {
            let expected = matches!(visible_mask, Some(ActorMask::Visible(point, name))
                if point == choice.point
                    && !matches!((&choice.fact, name),
                        (Some(GoalFact::Mask(want)), Some(current)) if current != want));
            if !expected {
                if age >= 3_000 {
                    self.choice = None;
                    return self.mask_skip(ctx, "角色或面具与选中时不一致");
                }
                return idle();
            }
        }
        let memory = (choice.page == PageId::MemoryOffer && !view.escaping && cfg.memory_enabled)
            .then(|| ledger.live(GoalKind::Memory))
            .flatten()
            .filter(|g| !matches!(g.item.memory_identity(), MemoryIdentity::Unrestricted));
        let slot = MEMORY_CENTERS.iter().position(|x| *x == choice.point.0[0]);
        if choice.page == PageId::MemoryOffer {
            let seen = slot.and_then(|i| view.candidates[i].title.as_ref());
            // A verified target can replace any provisional choice before submission.
            let target_elsewhere = choice.state == ChoiceState::Selected
                && choice.fact.is_none()
                && memory.is_some()
                && seen.is_none_or(|title| named_memory(ledger, title.as_str()).is_none())
                && slot.is_some_and(|selected| {
                    view.candidates
                        .iter()
                        .enumerate()
                        .any(|(index, candidate)| {
                            index != selected
                                && candidate.title.as_ref().is_some_and(|title| {
                                    named_memory(ledger, title.as_str()).is_some()
                                })
                        })
                });
            let reselect = target_elsewhere
                || match seen {
                    Some(seen)
                        if choice
                            .title
                            .as_ref()
                            .is_some_and(|original| original != seen) =>
                    {
                        true
                    }
                    Some(seen)
                        if choice.title.is_none() && choice.fact.is_none() && memory.is_some() =>
                    {
                        choice.fact = named_memory(ledger, seen.as_str());
                        choice.fact.is_none()
                    }
                    _ => false,
                };
            if reselect {
                self.choice = None;
                self.assignment = None;
                return self.memory_offer(ctx, cfg, view, ledger);
            }
            if let Some(seen) = seen {
                choice.title.get_or_insert_with(|| seen.clone());
            }
        }
        let readiness = match view.confirmation_ready {
            Some(true) => view
                .selected_center
                .map(|center| center.abs_diff(choice.point.0[0]) <= 36)
                .or(view.selection_readable.then_some(false)),
            value => value,
        };
        if readiness != Some(true) {
            if choice.state == ChoiceState::Selected
                && !choice.retried
                && (readiness == Some(false) && age >= 1_200
                    || readiness.is_none() && !cfg.debug && age >= 2_500)
            {
                choice.opened = ctx.now_ms;
                choice.sequence = ctx.frame.sequence;
                choice.retried = true;
                return tap(ActionTag::SelectCard, choice.point, Completion::SamePage);
            }
            // Once a confirm has been sent, returning to the unselected board
            // cannot use the pre-confirm click or wait for a highlight forever.
            if age >= 3_000
                && matches!(choice.state, ChoiceState::Selected | ChoiceState::Submitted)
            {
                if choice.state == ChoiceState::Selected && choice.page != PageId::MemoryOffer {
                    self.choice = None;
                    return self.mask_skip(ctx, "未核实面具选中状态");
                }
                return RewardPlan::plain(RuleDecision::Hold(crate::PauseReason::ActionNeedsUser));
            }
            return idle();
        }
        match choice.page {
            PageId::MaskOffer if choice.state == ChoiceState::Selected => {
                if let Some(fact) = &choice.fact {
                    let (Some(tx), Some(actor)) = (tx, cfg.actor) else {
                        return idle();
                    };
                    choice.state = ChoiceState::AwaitingMask(tx);
                    tracked(
                        ActionTag::MaskConfirm,
                        tx,
                        Some(fact.clone()),
                        RewardProof::MaskBody,
                    )
                    .with_actor(actor)
                } else {
                    choice.state = ChoiceState::Submitted;
                    tap(
                        ActionTag::SimpleRewardConfirm,
                        CONFIRM,
                        Completion::OneOf(BUSINESS),
                    )
                }
            }
            PageId::MaskOffer => idle(),
            PageId::MemoryOffer => {
                // Only the selected slot can supply the preset. A preset alone
                // cannot distinguish between several configured memories.
                choice.memory_preset |=
                    slot.is_some_and(|i| view.candidates[i].recommended == Some(true));
                if choice.memory_preset
                    && choice.title.is_none()
                    && let Some(goal) = &memory
                {
                    choice.title = match goal.item.memory_identity() {
                        MemoryIdentity::AnyOf(names) if names.len() == 1 => Some(names[0].clone()),
                        MemoryIdentity::Target => Some(goal.item.label().into()),
                        _ => None,
                    };
                    choice.fact = choice
                        .title
                        .as_ref()
                        .and_then(|name| named_memory(ledger, name.as_str()));
                }
                if let Some(actor) = cfg.actor
                    && (choice.fact.is_some() || (choice.title.is_none() && memory.is_some()))
                {
                    self.assignment = Some(MemoryAssignment {
                        actor,
                        fact: choice.fact.clone(),
                        title: choice.title.clone(),
                        preset: choice.memory_preset,
                    });
                }
                choice.state = ChoiceState::Submitted;
                let mut plan = tap(
                    ActionTag::MemoryConfirm,
                    CONFIRM,
                    Completion::OneOf(BUSINESS),
                );
                plan.commit.memory_exhausted = self.memory_exhausted && choice.fact.is_none();
                plan
            }
            PageId::MemoryReplacement => {
                choice.state = ChoiceState::Submitted;
                tap(
                    ActionTag::MemoryConfirm,
                    CONFIRM,
                    Completion::OneOf(BUSINESS),
                )
            }
            _ => idle(),
        }
    }
}

fn actor_index(actor: GoalActor) -> usize {
    match actor {
        GoalActor::Top => 0,
        GoalActor::Middle => 1,
        GoalActor::Bottom => 2,
    }
}

fn mask_counter_changed(before: MaskCounter, after: MaskCounter) -> bool {
    match (before, after) {
        (MaskCounter::Count(before), MaskCounter::Count(after)) => after < before,
        (MaskCounter::Shape(before), MaskCounter::Shape(after)) => !after.resembles(before),
        _ => false,
    }
}

fn memory_refresh_tap(index: usize) -> RewardPlan {
    tap(
        ActionTag::MemoryRefresh,
        LogicalPoint::new([317, 639, 961][index], 593),
        Completion::SamePage,
    )
}

fn tracked(
    tag: ActionTag,
    tx: TransactionId,
    fact: Option<GoalFact>,
    proof: RewardProof,
) -> RewardPlan {
    let assignment = match &fact {
        Some(GoalFact::Mask(_)) => Some(GoalKind::Mask),
        Some(GoalFact::MaskEngraving { .. }) => Some(GoalKind::MaskEngraving),
        _ => None,
    };
    let mut plan = RewardPlan::tracked(
        ActionSpec::transaction(tag, CONFIRM, tx).expect("valid season transaction"),
        fact,
        proof,
    );
    plan.commit.assignment = assignment.map(|kind| (kind, tx));
    plan
}

fn skip(point: LogicalPoint) -> RewardPlan {
    tap(
        if point == LEAVE {
            ActionTag::WorkshopLeave
        } else {
            ActionTag::SkipReward
        },
        point,
        Completion::Advanced,
    )
}

fn tap(tag: ActionTag, point: LogicalPoint, completion: Completion) -> RewardPlan {
    RewardPlan::plain(
        ActionSpec::input(tag, point, completion).map_or(RuleDecision::Idle, RuleDecision::Offer),
    )
}

fn idle() -> RewardPlan {
    RewardPlan::plain(RuleDecision::Idle)
}
