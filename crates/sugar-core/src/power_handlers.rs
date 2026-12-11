//! Typed memory and mask choices, refreshes, and receipt expectations.
use crate::{
    ActionSpec, ActionTag, Completion, GoalActor, GoalFact, GoalKind, GoalLedger, GoalName,
    LogicalPoint, MaskSlot, MemoryIdentity, PageId, ReceiptEvidence, RuleContext, RuleDecision,
    TransactionId,
    reward_flow::{RewardPlan, RewardProof, RewardReadback},
};
use std::collections::BTreeMap;

const CONFIRM: LogicalPoint = LogicalPoint::new(1130, 669);
const SKIP: LogicalPoint = LogicalPoint::new(975, 669);
const LEAVE: LogicalPoint = LogicalPoint::new(1160, 669);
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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MaskEvidence {
    pub body_name: Option<GoalName>,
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
    pub escape_menu_collapsed: Option<bool>,
    pub mark_receipt: Option<MaskMarkReceipt>,
    pub mark_receipts: [Option<MaskMarkReceipt>; 2],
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
    pub fact: GoalFact,
    pub title: Option<GoalName>,
}

#[derive(Clone, Debug)]
struct Choice {
    page: PageId,
    point: LogicalPoint,
    opened: u64,
    sequence: u64,
    retried: bool,
    plain_fallback: bool,
    offered: bool,
    fact: Option<GoalFact>,
    title: Option<GoalName>,
}

#[derive(Clone, Debug)]
struct MemoryRefresh {
    slot: usize,
    before: MemoryCounter,
    original_title: Option<GoalName>,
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
    issued_at: u64,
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

#[derive(Clone, Debug, Default)]
pub struct PowerState {
    current: Option<PageId>,
    entered: u64,
    waits: BTreeMap<Wait, u64>,
    choice: Option<Choice>,
    assignment: Option<MemoryAssignment>,
    memory_refresh: Option<MemoryRefresh>,
    blocked_refresh: [bool; 3],
    memory_exhausted: bool,
    process_not_before: u64,
    process_disabled_since: Option<u64>,
    workshop_attempt: Option<(u64, u8)>,
    workshop_replacement_seen: bool,
    workshop_finished: bool,
    mask_refresh: Option<MaskRefresh>,
    mask_actor_selected: bool,
    mask_held: Option<GoalActor>,
    mark_claim: Option<MarkClaim>,
    unread_mark: Option<(u64, u64)>,
}

impl PowerState {
    pub fn take_memory_assignment(&mut self) -> Option<MemoryAssignment> {
        self.assignment.take()
    }
    pub fn memory_target_exhausted(&self) -> bool {
        self.memory_exhausted
    }
    pub fn workshop_finished(&self) -> bool {
        self.workshop_finished
    }

    pub fn resume(&mut self) {
        if let Some(refresh) = &mut self.memory_refresh {
            refresh.resumed = true;
        }
    }

    pub fn ack(&mut self, receipt: ReceiptEvidence) {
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
            self.blocked_refresh = [false; 3];
        }
        if page == PageId::MemoryReplacement {
            self.workshop_replacement_seen = true;
        }
        if page != PageId::MaskEngraving {
            self.mark_claim = None;
        }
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
        let owns = matches!(
            page,
            PageId::MaskOffer
                | PageId::MaskEngraving
                | PageId::MemoryOffer
                | PageId::PromiseOffer
                | PageId::Workshop
                | PageId::MemoryReplacement
                | PageId::MemoryUpgrade
        );
        if !ctx.frame.is_complete() || ctx.frame.flags.network_retry {
            return owns.then(idle);
        }
        self.observe(ctx);
        if !owns {
            return None;
        }
        if view.escaping && page != PageId::MemoryOffer {
            self.choice = None;
        }
        if self.choice.is_some() {
            return Some(self.confirm_choice(ctx, cfg, view, tx));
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
            PageId::PromiseOffer => tap(ActionTag::Navigate, CONFIRM, Completion::Advanced),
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
        if cfg.memory_enabled
            && let Some(refresh) = self.memory_refresh.clone()
        {
            return self.memory_refresh_result(ctx, view, refresh);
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
        let goal = ledger.live(GoalKind::Memory);
        let identity = goal.as_ref().map(|need| need.item.memory_identity());
        let exact = identity.is_some_and(|kind| !matches!(kind, MemoryIdentity::Unrestricted));
        let unread_names = exact
            && view
                .candidates
                .iter()
                .any(|candidate| candidate.title.is_none());
        let picked = if exact {
            let eligible = view
                .candidates
                .iter()
                .enumerate()
                .filter(|(_, candidate)| {
                    candidate
                        .title
                        .as_ref()
                        .is_some_and(|title| match identity {
                            Some(MemoryIdentity::AnyOf(names)) => names.contains(title),
                            _ => ledger.wants(GoalKind::Memory, Some(title)),
                        })
                })
                .min_by_key(|(index, candidate)| (candidate.recommended != Some(true), *index));
            if eligible.is_none()
                && unread_names
                && !self.wait(ctx, Wait::Title, true, 2_000, false)
            {
                return idle();
            }
            if eligible.is_none() && expired {
                return self.plain_memory(ctx, view);
            }
            if eligible.is_none() && !ready && !unread_names {
                return idle();
            }
            eligible.map(|(index, candidate)| {
                let name = match identity {
                    Some(MemoryIdentity::AnyOf(_)) => {
                        GoalName::from(goal.as_ref().expect("exact memory goal").item.label())
                    }
                    _ => candidate.title.clone().expect("verified title"),
                };
                (
                    index,
                    Some(GoalFact::Memory {
                        name,
                        card_name: candidate.title.clone(),
                    }),
                )
            })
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
            return self.memory_select(ctx, index, fact, view.candidates[index].title.clone());
        }
        let mut unread = false;
        if !cfg.collecting {
            for (index, candidate) in view.candidates.iter().enumerate() {
                if self.blocked_refresh[index] {
                    continue;
                }
                match (candidate.refresh_available, candidate.counter) {
                    (Some(false), _) => {}
                    (Some(true), Some(before)) => {
                        self.waits.remove(&Wait::Refresh);
                        self.memory_refresh = Some(MemoryRefresh {
                            slot: index,
                            before,
                            original_title: candidate.title.clone(),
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
        if unread && !unread_names && !self.wait(ctx, Wait::Refresh, true, 2_000, false) {
            return idle();
        }
        if !unread
            && !unread_names
            && !self.blocked_refresh.contains(&true)
            && goal.is_some()
            && !cfg.collecting
        {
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
            [324, 646, 968][index],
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
    ) -> RewardPlan {
        let age = ctx.now_ms.saturating_sub(refresh.sent_at);
        if age < 1_800 || ctx.frame.sequence <= refresh.sequence {
            return idle();
        }
        let candidate = &view.candidates[refresh.slot];
        let matched_title = candidate.title.is_some() && refresh.original_title == candidate.title;
        let changed_title = refresh.resumed
            && refresh.original_title.is_some()
            && candidate.title.is_some()
            && !matched_title;
        if candidate
            .counter
            .is_some_and(|counter| counter.changed_from(refresh.before))
            || candidate.refresh_exhausted
            || changed_title
        {
            self.memory_refresh = None;
            self.waits.remove(&Wait::Title);
            return idle();
        }
        if age >= 4_000 {
            self.blocked_refresh[refresh.slot] = true;
            self.memory_refresh = None;
            self.waits.remove(&Wait::Title);
            return idle();
        }
        if age >= 3_000
            && !refresh.retried
            && candidate.counter == Some(refresh.before)
            && candidate.refresh_available == Some(true)
            && (!refresh.resumed || matched_title)
        {
            refresh.retried = true;
            refresh.sent_at = ctx.now_ms;
            refresh.sequence = ctx.frame.sequence;
            let index = refresh.slot;
            self.memory_refresh = Some(refresh);
            return memory_refresh_tap(index);
        }
        idle()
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
                self.workshop_finished = true;
                return skip(LEAVE);
            }
            return idle();
        };
        self.waits.remove(&Wait::WorkshopProcess);
        if process_allowed {
            self.process_disabled_since = None;
            self.process_not_before = ctx.now_ms.saturating_add(1_000);
            return tap(
                ActionTag::Navigate,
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
            .is_some_and(|(at, _)| ctx.now_ms.saturating_sub(at) < 3_000)
        {
            return idle();
        }
        if !self.workshop_replacement_seen
            && self.workshop_attempt.is_none_or(|(_, attempt)| attempt < 2)
        {
            if view.workshop_change == Some(true) {
                let attempt = self.workshop_attempt.map_or(1, |(_, count)| count + 1);
                self.workshop_attempt = Some((ctx.now_ms, attempt));
                return tap(
                    ActionTag::Navigate,
                    LogicalPoint::new(190, 573),
                    Completion::Page(PageId::MemoryReplacement),
                );
            }
            if view.workshop_change.is_none()
                && self.workshop_attempt.is_none()
                && !self.wait(ctx, Wait::WorkshopChange, true, 2_500, cfg.debug)
            {
                return idle();
            }
        }
        self.workshop_finished = true;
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
            return skip(SKIP);
        }
        let Some(actor) = cfg.actor else {
            return idle();
        };
        if !cfg.collect_masks && self.mask_held == Some(actor) {
            return skip(SKIP);
        }
        if self
            .mask_refresh
            .as_ref()
            .is_some_and(|refresh| ctx.now_ms.saturating_sub(refresh.sent_at) < 1_500)
        {
            return idle();
        }
        let mask = &view.mask;
        let name = mask.body_name.as_ref();
        if self.mask_refresh.is_none() && name.is_none() {
            if !self.wait(ctx, Wait::MaskName, true, 2_500, cfg.debug) {
                return idle();
            }
            if cfg.collect_masks
                || mask.refresh_available != Some(true)
                || !matches!(mask.refresh_counter, Some(MaskCounter::Count(1..=3)))
            {
                return skip(SKIP);
            }
        }
        self.waits.remove(&Wait::MaskName);
        let point = mask
            .body_choice
            .unwrap_or_else(|| LogicalPoint::new([298, 668, 1038][actor_index(actor)], 335));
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
            return skip(SKIP);
        }
        if view.escaping {
            return match mark.escape_menu_collapsed {
                Some(true) => tap(
                    ActionTag::EscapeMenu,
                    ESCAPE,
                    Completion::Page(PageId::Escape),
                ),
                Some(false) => skip(SKIP),
                None => self.mask_wait(ctx, cfg, Wait::EscapeMenu),
            };
        }
        let body_pending = ledger.wants(GoalKind::Mask, None) && !cfg.collect_masks;
        if !cfg.collect_masks
            && (!ledger.wants(GoalKind::MaskEngraving, None)
                || body_pending && ledger.mask().is_some())
        {
            return skip(SKIP);
        }
        let Some(actor) = cfg.actor else {
            return idle();
        };
        match mark.stage {
            Some(MaskStage::Replacement) => return skip(SKIP),
            Some(MaskStage::Actor) => {
                return match mark.actor_button {
                    Some(MaskActorButton::Present(point)) if !self.mask_actor_selected => {
                        self.mask_actor_selected = true;
                        tap(ActionTag::SelectCard, point, Completion::Advanced)
                    }
                    Some(MaskActorButton::Absent) => skip(SKIP),
                    _ => self.mask_wait(ctx, cfg, Wait::MaskActor),
                };
            }
            Some(MaskStage::Offer) => {}
            None => return self.mask_wait(ctx, cfg, Wait::MaskStage),
        }
        if mark.selected_actor != Some(actor) {
            return self.mask_wait(ctx, cfg, Wait::MaskActor);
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
                return skip(SKIP);
            }
        }
        if let Some(claim) = &self.mark_claim {
            return if ctx.now_ms.saturating_sub(claim.issued_at) >= 3_000 {
                skip(SKIP)
            } else {
                idle()
            };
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
                return skip(SKIP);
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
                return skip(SKIP);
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
                    issued_at: ctx.now_ms,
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
        }
        self.mask_refresh(ctx, cfg, mark, name.cloned(), true)
    }

    fn mask_wait(&mut self, ctx: &RuleContext, cfg: &PowerConfig, key: Wait) -> RewardPlan {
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
                    return tap(ActionTag::Navigate, point, Completion::SamePage);
                }
                return skip(SKIP);
            }
        }
        match view.refresh_available {
            None => self.mask_wait(ctx, cfg, Wait::MaskButton),
            Some(false) => skip(SKIP),
            Some(true) => {
                self.waits.remove(&Wait::MaskButton);
                self.unread_mark = None;
                self.mask_refresh = Some(MaskRefresh {
                    sent_at: ctx.now_ms,
                    sequence: ctx.frame.sequence,
                    offer: specific,
                    counter: view.refresh_counter,
                    seen: None,
                    retried: false,
                });
                tap(ActionTag::Navigate, point, Completion::SamePage)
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
            plain_fallback: false,
            offered: false,
            fact,
            title,
        });
        tap(ActionTag::SelectCard, point, Completion::SamePage)
    }

    fn confirm_choice(
        &mut self,
        ctx: &RuleContext,
        cfg: &PowerConfig,
        view: &PowerEvidence,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        let choice = self.choice.as_mut().expect("a card choice is active");
        let age = ctx.now_ms.saturating_sub(choice.opened);
        if choice.page != ctx.frame.page
            || age < 500
            || ctx.frame.sequence <= choice.sequence
            || view.blocked
        {
            return idle();
        }
        let readiness = match view.confirmation_ready {
            Some(true) => view
                .selected_center
                .map(|center| center.abs_diff(choice.point.0[0]) <= 36)
                .or(view.selection_readable.then_some(false)),
            value => value,
        };
        if readiness != Some(true) {
            if !choice.offered
                && !choice.retried
                && (readiness == Some(false) && age >= 1_200
                    || readiness.is_none() && !cfg.debug && age >= 2_500)
            {
                choice.opened = ctx.now_ms;
                choice.sequence = ctx.frame.sequence;
                choice.retried = true;
                return tap(ActionTag::SelectCard, choice.point, Completion::SamePage);
            }
            if !choice.offered && age >= 3_000 {
                if choice.page != PageId::MemoryOffer {
                    self.choice = None;
                    return skip(SKIP);
                }
                if !choice.plain_fallback && view.cards_ready == Some(true) {
                    choice.point =
                        LogicalPoint::new(if choice.point.0[0] == 324 { 646 } else { 324 }, 311);
                    choice.opened = ctx.now_ms;
                    choice.sequence = ctx.frame.sequence;
                    choice.retried = true;
                    choice.plain_fallback = true;
                    choice.fact = None;
                    choice.title = None;
                    return tap(ActionTag::SelectCard, choice.point, Completion::SamePage);
                }
            }
            return idle();
        }
        match choice.page {
            PageId::MaskOffer if !choice.offered => {
                let plan = if let Some(fact) = &choice.fact {
                    let (Some(tx), Some(actor)) = (tx, cfg.actor) else {
                        return idle();
                    };
                    tracked(
                        ActionTag::MaskConfirm,
                        tx,
                        Some(fact.clone()),
                        RewardProof::Pages(BUSINESS),
                    )
                    .with_actor(actor)
                } else {
                    tap(
                        ActionTag::SimpleRewardConfirm,
                        CONFIRM,
                        Completion::OneOf(BUSINESS),
                    )
                };
                choice.offered = true;
                plan
            }
            PageId::MaskOffer => idle(),
            PageId::MemoryOffer => {
                if let (Some(actor), Some(fact)) = (cfg.actor, &choice.fact) {
                    self.assignment = Some(MemoryAssignment {
                        actor,
                        fact: fact.clone(),
                        title: choice.title.clone(),
                    });
                }
                choice.offered = true;
                tap(
                    ActionTag::MemoryConfirm,
                    CONFIRM,
                    Completion::OneOf(BUSINESS),
                )
            }
            PageId::MemoryReplacement => {
                choice.offered = true;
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
        ActionTag::Navigate,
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
    RewardPlan::tracked(
        ActionSpec::transaction(tag, CONFIRM, tx).expect("valid season transaction"),
        fact,
        proof,
    )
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
