//! Zero-system codex selection, synthesis, replacement and seasonal observation.
use crate::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, InputCommand, LogicalPoint, PageId,
    PauseReason, RuleContext, RuleDecision, TransactionId,
    codex_affixes::{
        AffixAssessment, AffixCard, AffixEvidence, AffixExclusions, AffixRules, AffixScan,
        AffixSignature, AffixThresholds, CandidateBase, ScanContext, ScanStep,
    },
    is_interrupt_page,
    reward_flow::{RewardPlan, RewardProof},
};

const BACK: LogicalPoint = LogicalPoint::new(56, 33);
const STORE: LogicalPoint = LogicalPoint::new(1120, 665);
const OBSERVE_CONFIRM: LogicalPoint = LogicalPoint::new(844, 474);
const FREE_RETURN: &[PageId] = &[
    PageId::CodexSystem,
    PageId::CodexSlot,
    PageId::Formation,
    PageId::StorageList,
];
const PAID_RETURN: &[PageId] = &[PageId::CodexSlot];
const ORDER: [usize; 3] = [1, 0, 2];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodexModal {
    Observation,
    GodNoStorage,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CodexCurrency {
    #[default]
    Gold,
    Orb,
}

impl CodexCurrency {
    fn index(self) -> usize {
        usize::from(self == Self::Orb)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CodexSlot {
    #[default]
    Current,
    Fixed(u8),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CodexTarget {
    #[default]
    Unconfigured,
    Map(u8),
    Remembered {
        element: Option<u8>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodexMap {
    pub name: String,
    pub fixed_element: Option<u8>,
}

#[derive(Clone, Debug)]
pub struct CodexConfig {
    pub enabled: bool,
    pub zero_chapter: bool,
    pub debug: bool,
    pub currency: CodexCurrency,
    pub slot: CodexSlot,
    pub target: CodexTarget,
    pub regular_element: u8,
    pub maps: Vec<CodexMap>,
    pub filter_free_map: bool,
    pub codex_exclusions: AffixExclusions,
    pub season_exclusions: AffixExclusions,
    pub codex_minimum_pt: u16,
    pub season_minimum_pt: u16,
    pub codex_requirements: AffixThresholds,
    pub season_requirements: AffixThresholds,
}

impl Default for CodexConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            zero_chapter: false,
            debug: false,
            currency: CodexCurrency::Gold,
            slot: CodexSlot::Current,
            target: CodexTarget::Unconfigured,
            regular_element: 0,
            maps: Vec::new(),
            filter_free_map: false,
            codex_exclusions: AffixExclusions::default(),
            season_exclusions: AffixExclusions::default(),
            codex_minimum_pt: 0,
            season_minimum_pt: 0,
            codex_requirements: AffixThresholds::default(),
            season_requirements: AffixThresholds::default(),
        }
    }
}

impl CodexConfig {
    pub fn checks_codex_entry(&self) -> bool {
        self.codex_minimum_pt != 0 || self.checks_codex_affixes()
    }

    pub fn checks_season_entry(&self) -> bool {
        self.season_minimum_pt != 0 || self.checks_season_affixes()
    }

    pub fn checks_codex_affixes(&self) -> bool {
        self.codex_affix_rules().active()
    }

    pub fn checks_season_affixes(&self) -> bool {
        self.season_affix_rules().active()
    }

    fn codex_affix_rules(&self) -> AffixRules<'_> {
        AffixRules {
            excluded: &self.codex_exclusions,
            required: &self.codex_requirements,
        }
    }

    fn season_affix_rules(&self) -> AffixRules<'_> {
        AffixRules {
            excluded: &self.season_exclusions,
            required: &self.season_requirements,
        }
    }

    fn target_details(&self) -> CodexDetails {
        match self.target {
            CodexTarget::Map(map) => CodexDetails {
                map: Some(map),
                element: Some(
                    self.map(map)
                        .and_then(|row| row.fixed_element)
                        .unwrap_or(self.regular_element),
                ),
            },
            CodexTarget::Remembered { element } => CodexDetails { map: None, element },
            CodexTarget::Unconfigured => CodexDetails::default(),
        }
    }

    fn map(&self, id: u8) -> Option<&CodexMap> {
        self.maps.get(usize::from(id.checked_sub(1)?))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CodexDetails {
    pub map: Option<u8>,
    pub element: Option<u8>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StorageClass {
    #[default]
    Unread,
    Ordinary,
    GodNoStorage,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CodexCandidate {
    pub details: CodexDetails,
    pub storage: StorageClass,
    pub pt: Option<u16>,
    pub highlighted: Option<bool>,
    pub signature: Option<AffixSignature>,
    pub affixes: Option<AffixEvidence>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SynthesisEvidence {
    pub details: CodexDetails,
    /// Candidate row centers in configured map/element index order.
    pub map_rows: [Option<u16>; 9],
    pub element_rows: [Option<u16>; 6],
    /// Compact normalized bits, retained to tolerate minor scrolling jitter.
    pub map_list: Option<Vec<bool>>,
    pub element_list: Option<Vec<bool>>,
    pub ready: [Option<bool>; 2],
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CodexEvidence {
    pub coordinate_reset: bool,
    pub modal: Option<CodexModal>,
    pub selected_slot: Option<u8>,
    pub slot_empty: Option<bool>,
    pub slot_enter_ready: Option<bool>,
    pub slot_details: CodexDetails,
    pub slot_affixes: Option<AffixEvidence>,
    pub slot_pt: Option<u16>,
    pub slot_storage: StorageClass,
    pub synthesis: SynthesisEvidence,
    pub candidates: [CodexCandidate; 3],
    pub candidate_details: CodexDetails,
    pub candidate_batch: Option<BoardFingerprint>,
    pub reroll_ready: [Option<bool>; 2],
    pub season_detail_verified: bool,
    pub season_selected_at: Option<u64>,
    pub season_affixes: Option<AffixEvidence>,
    pub season_fingerprint: Option<BoardFingerprint>,
    pub season_refresh_ready: Option<bool>,
    pub season_pt: Option<u16>,
}

impl CodexEvidence {
    pub(crate) fn changed_from(&self, slot: Option<u8>, details: CodexDetails) -> bool {
        self.selected_slot
            .zip(slot)
            .is_some_and(|(current, old)| current != old)
            || self.slot_empty == Some(true)
            || details_match(self.slot_details, details).conflict
    }

    pub fn source_board(&self, page: PageId) -> Option<BoardFingerprint> {
        match page {
            PageId::CodexChoice | PageId::CodexReward => self.candidate_batch,
            PageId::SeasonList => self.season_fingerprint,
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SlotSelection {
    slot: u8,
    at: u64,
    sequence: u64,
    retries: u8,
}

// The season heading can leave the viewport before the last affix becomes visible.
#[derive(Clone, Debug, Default)]
struct SlotRead {
    slot: u8,
    details: CodexDetails,
    pt: Option<u16>,
    affixes: Option<AffixEvidence>,
    scrolled: bool,
}

impl SlotRead {
    fn changed(&self, ev: &CodexEvidence) -> bool {
        ev.changed_from(Some(self.slot), self.details)
            || self.pt.zip(ev.slot_pt).is_some_and(|(a, b)| a != b)
            || self
                .affixes
                .as_ref()
                .zip(ev.slot_affixes.as_ref())
                .is_some_and(|(old, new)| {
                    old.visible.iter().any(|a| {
                        new.visible
                            .iter()
                            .any(|b| a.family == b.family && a.tier != b.tier)
                    })
                })
    }

    fn observe(&mut self, ev: &CodexEvidence) {
        self.details.map = ev.slot_details.map.or(self.details.map);
        self.details.element = ev.slot_details.element.or(self.details.element);
        self.pt = ev.slot_pt.or(self.pt);
        let Some(current) = &ev.slot_affixes else {
            return;
        };
        let Some(old) = &mut self.affixes else {
            self.affixes = Some(current.clone());
            return;
        };
        if old.bottom_clear
            && old.unread_rows == 0
            && current.visible.iter().all(|a| old.visible.contains(a))
        {
            return;
        }
        current.extend_visible(&mut old.visible);
        old.bottom_clear = current.bottom_clear;
        old.unread_rows = current.unread_rows;
        old.unread_full_rows = current.unread_full_rows;
        old.unread_tiers.clone_from(&current.unread_tiers);
    }
}

#[derive(Clone, Copy, Debug)]
struct CandidateSelection {
    index: usize,
    at: u64,
    sequence: u64,
    signature: Option<AffixSignature>,
    details: CodexDetails,
    god: bool,
    provisional_slot: Option<u8>,
    fallback: bool,
    retries: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ObservationPhase {
    Requested,
    Confirmed,
}

#[derive(Clone, Copy, Debug)]
struct Observation {
    phase: ObservationPhase,
    before: BoardFingerprint,
    at: u64,
    stable: Option<(BoardFingerprint, u64, u64)>,
}

#[derive(Clone, Copy, Debug)]
struct PaidCodex {
    details: CodexDetails,
    slot: Option<u8>,
    remembered: bool,
}

#[derive(Clone, Copy, Debug)]
struct StoreIntent {
    details: CodexDetails,
    slot: Option<u8>,
    god: bool,
    god_confirmed: bool,
    at: u64,
    free: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReplacementPhase {
    Claim,
    Replace,
}

#[derive(Clone, Copy, Debug)]
struct Replacement {
    slot: u8,
    phase: ReplacementPhase,
}

#[derive(Clone, Debug, Default)]
struct ListScan {
    commands: u8,
    forward: bool,
    same: u8,
    previous: Option<Vec<bool>>,
    retry_at: u64,
}

#[derive(Clone, Debug, Default)]
pub struct CodexState {
    page: Option<PageId>,
    entered_at: u64,
    coordinate_resets: u8,
    opened_system: bool,
    slot_exit_attempted: bool,
    enter_rejections: u8,
    slot: Option<SlotSelection>,
    slot_read: Option<SlotRead>,
    verified_slot: Option<u8>,
    prepared_slot: Option<(u8, CodexDetails)>,
    remembered_details: CodexDetails,
    synthesis_at: Option<u64>,
    map_scan: ListScan,
    element_scan: ListScan,
    currency_unavailable: Option<u64>,
    payment: Option<PaidCodex>,
    store: Option<StoreIntent>,
    replacement: Option<Replacement>,
    reroll: Option<Observation>,
    season: Option<Observation>,
    rejected: Option<(BoardFingerprint, u64, u64)>,
    season_unread: Option<u64>,
    candidate_review_at: u64,
    candidate_unread: Option<u64>,
    choice: Option<CandidateSelection>,
    affixes: AffixScan,
    manual_block: Option<PageId>,
    expired: Option<ActionTag>,
}

impl CodexState {
    pub fn verified_slot(&self) -> Option<u8> {
        self.verified_slot
    }

    pub(crate) fn entry_details(&self, ev: &CodexEvidence) -> CodexDetails {
        let actual = self
            .slot_read
            .as_ref()
            .map_or(ev.slot_details, |r| r.details);
        let Some((slot, stored)) = self.prepared_slot else {
            return actual;
        };
        if ev.selected_slot != Some(slot) || details_match(actual, stored).conflict {
            return actual;
        }
        CodexDetails {
            map: actual.map.or(stored.map),
            element: actual.element.or(stored.element),
        }
    }

    pub(crate) fn resume_slot(&mut self, now_ms: u64) {
        if self.page == Some(PageId::CodexSlot) {
            self.entered_at = now_ms;
            if let Some(read) = &mut self.slot_read {
                read.scrolled = false;
            }
        }
    }

    pub fn replacement_pending(&self) -> bool {
        self.replacement.is_some()
    }

    pub fn observation_pending(&self) -> bool {
        self.reroll.is_some() || self.season.is_some()
    }

    pub(crate) fn god_claim_pending(&self) -> bool {
        self.store.is_some_and(|store| store.god)
    }

    pub fn verified_cancel(&mut self, tag: ActionTag) {
        match tag {
            ActionTag::CodexSynthesis => {
                self.payment = None;
                self.manual_block = Some(PageId::CodexSynthesis);
            }
            ActionTag::CodexStore | ActionTag::CodexGodConfirm => {
                self.store = None;
                self.manual_block = Some(PageId::CodexChoice);
            }
            ActionTag::RewardCodexProvisional | ActionTag::CodexFreeClaim => {
                self.store = None;
                self.replacement = None;
                self.manual_block = Some(PageId::CodexReward);
            }
            ActionTag::CodexReroll => {
                self.reroll = None;
                self.manual_block = Some(PageId::CodexChoice);
            }
            ActionTag::SeasonObservation => {
                self.season = None;
                self.manual_block = Some(PageId::SeasonList);
            }
            _ => {}
        }
    }

    pub fn expire_transaction(&mut self, tag: ActionTag) {
        let tag = if tag == ActionTag::CodexGodConfirm && self.store.is_some_and(|store| store.free)
        {
            ActionTag::CodexFreeClaim
        } else {
            tag
        };
        match tag {
            ActionTag::CodexSynthesis => self.payment = None,
            ActionTag::CodexStore | ActionTag::CodexGodConfirm => self.store = None,
            ActionTag::RewardCodexProvisional | ActionTag::CodexFreeClaim => {
                self.store = None;
                self.replacement = None;
                self.choice = None;
            }
            ActionTag::CodexReroll => {
                self.reroll = None;
                self.choice = None;
            }
            ActionTag::SeasonObservation => self.season = None,
            _ => return,
        }
        self.expired = Some(tag);
    }

    pub fn observe_confirmed(&mut self, ctx: &RuleContext, ev: &CodexEvidence) {
        if !ctx.frame.is_complete() || ctx.frame.flags.network_retry {
            return;
        }
        let page = ctx.frame.page;
        if page == PageId::Notice && self.opened_system && ev.coordinate_reset {
            self.opened_system = false;
            self.coordinate_resets = self.coordinate_resets.saturating_add(1);
        }
        if self.page != Some(page) && !is_interrupt_page(page) {
            if !matches!(page, PageId::CodexSystem | PageId::CodexSlot) {
                self.slot_exit_attempted = false;
            }
            self.enter_rejections = 0;
            self.page = Some(page);
            self.entered_at = ctx.now_ms;
            self.candidate_review_at = ctx.now_ms;
            self.currency_unavailable = None;
            self.candidate_unread = None;
            self.season_unread = None;
            if self
                .expired
                .is_some_and(|tag| !expired_owns_page(tag, page))
            {
                self.expired = None;
            }
            if self.manual_block.is_some_and(|owner| owner != page) {
                self.manual_block = None;
            }
            if !matches!(page, PageId::CodexChoice | PageId::CodexReward) {
                self.choice = None;
                self.affixes.reset();
                self.rejected = None;
            }
            if !matches!(
                page,
                PageId::CodexSlot | PageId::CodexSynthesis | PageId::CodexChoice
            ) {
                self.slot = None;
            }
            if !matches!(
                page,
                PageId::CodexSlot | PageId::CodexSynthesis | PageId::CodexChoice
            ) && self.store.is_none()
                && self.reroll.is_none()
            {
                self.payment = None;
            }
            if page == PageId::CodexSynthesis {
                self.synthesis_at = None;
                self.map_scan = ListScan::default();
                self.element_scan = ListScan::default();
            }
            if page == PageId::CodexSlot {
                self.opened_system = false;
                self.coordinate_resets = 0;
            } else {
                self.prepared_slot = None;
                self.slot_read = None;
            }
            if let Some(store) = self.store
                && store.free
                && FREE_RETURN.contains(&page)
            {
                if let Some(replacement) = self.replacement.as_mut() {
                    replacement.phase = ReplacementPhase::Replace;
                    self.slot = None;
                }
                self.store = None;
            }
        }
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
        ev: &CodexEvidence,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        self.observe_confirmed(ctx, ev);
        if !ctx.frame.is_complete() || ctx.frame.flags.network_retry {
            return None;
        }
        let page = ctx.frame.page;
        if self.manual_block.is_some()
            && (self.manual_block == Some(page)
                || matches!(page, PageId::Confirmation | PageId::NetworkDialog))
        {
            return Some(hold());
        }
        if matches!(page, PageId::Confirmation | PageId::NetworkDialog) {
            return self.modal(ctx, cfg, ev, tx);
        }
        if page == PageId::SeasonList {
            return self.season(ctx, cfg, ev, tx);
        }
        if page == PageId::Formation
            && let Some(replacement) = self.replacement
        {
            let phase = replacement.phase;
            return Some(
                if phase == ReplacementPhase::Replace && self.replacement_slot(cfg).is_some() {
                    tap(ActionTag::FormationExit, BACK, Completion::Advanced)
                } else {
                    hold()
                },
            );
        }
        let zero = cfg.enabled && cfg.zero_chapter;
        if zero
            && cfg.target == CodexTarget::Unconfigured
            && matches!(
                page,
                PageId::CodexSystem
                    | PageId::CodexSlot
                    | PageId::CodexSynthesis
                    | PageId::CodexChoice
            )
        {
            return Some(RewardPlan::plain(RuleDecision::Hold(
                PauseReason::CodexSlotBlocked("请在刷取设置中选择目标地图"),
            )));
        }
        if !cfg.debug
            && self.expired.is_some_and(|tag| {
                matches!(
                    tag,
                    ActionTag::CodexSynthesis
                        | ActionTag::CodexStore
                        | ActionTag::CodexGodConfirm
                        | ActionTag::CodexFreeClaim
                ) && expired_owns_page(tag, page)
            })
        {
            return Some(back());
        }
        if matches!(
            page,
            PageId::CodexSystem | PageId::CodexSlot | PageId::CodexSynthesis
        ) && let Some(replacement) = self.replacement
            && (replacement.phase != ReplacementPhase::Replace
                || self.replacement_slot(cfg) != Some(replacement.slot))
        {
            return Some(hold());
        }
        Some(match page {
            PageId::CodexSystem if !zero => tap(ActionTag::CodexReturn, BACK, Completion::Advanced),
            PageId::CodexSystem => {
                if self.coordinate_resets >= 2 {
                    hold()
                } else if ctx.now_ms.saturating_sub(self.entered_at) < 1000 {
                    idle()
                } else {
                    self.opened_system = true;
                    tap(
                        ActionTag::CodexOpen,
                        LogicalPoint::new(1040, 334),
                        Completion::OneOf(&[PageId::CodexSlot, PageId::Notice]),
                    )
                }
            }
            PageId::CodexSlot if !zero => tap(ActionTag::CodexReturn, BACK, Completion::Advanced),
            PageId::CodexSlot => self.zero(ctx, cfg, ev),
            PageId::CodexSynthesis if !zero => tap(
                ActionTag::HomeOpen,
                LogicalPoint::new(1150, 34),
                Completion::Advanced,
            ),
            PageId::CodexSynthesis => self.synthesis(ctx, cfg, ev, tx),
            PageId::CodexChoice if zero => self.paid_candidates(ctx, cfg, ev, tx),
            PageId::CodexChoice => idle(),
            PageId::CodexReward => self.free_candidates(ctx, cfg, ev, tx),
            _ => return None,
        })
    }
}

fn idle() -> RewardPlan {
    RewardPlan::plain(RuleDecision::Idle)
}
fn hold() -> RewardPlan {
    RewardPlan::plain(RuleDecision::Hold(PauseReason::ActionNeedsUser))
}

fn tap(tag: ActionTag, point: LogicalPoint, completion: Completion) -> RewardPlan {
    RewardPlan::plain(RuleDecision::Offer(
        ActionSpec::input(tag, point, completion).expect("known codex input"),
    ))
}

fn back() -> RewardPlan {
    RewardPlan::plain(RuleDecision::Offer(
        ActionSpec::with_input(
            ActionTag::RecoveryBack,
            InputCommand::Back,
            Completion::Departed,
        )
        .expect("known codex back action"),
    ))
}

fn expired_owns_page(tag: ActionTag, page: PageId) -> bool {
    match tag {
        ActionTag::CodexSynthesis => page == PageId::CodexSynthesis,
        ActionTag::CodexStore | ActionTag::CodexGodConfirm | ActionTag::CodexReroll => {
            page == PageId::CodexChoice
        }
        ActionTag::RewardCodexProvisional | ActionTag::CodexFreeClaim => {
            page == PageId::CodexReward
        }
        ActionTag::SeasonObservation => page == PageId::SeasonList,
        _ => false,
    }
}

fn transaction(
    tag: ActionTag,
    point: LogicalPoint,
    tx: Option<TransactionId>,
    pages: &'static [PageId],
    modal: Option<CodexModal>,
    changed_from: Option<(PageId, BoardFingerprint)>,
) -> RewardPlan {
    tx.map_or_else(hold, |id| {
        let spec = ActionSpec::transaction(tag, point, id).expect("known codex transaction");
        RewardPlan::tracked(
            spec,
            None,
            RewardProof::CodexTransition {
                pages,
                modal,
                board_changed: changed_from.is_some(),
                changed_from,
            },
        )
    })
}

fn swipe(tag: ActionTag, x: u16, from: u16, to: u16, duration_ms: u32) -> RewardPlan {
    RewardPlan::plain(RuleDecision::Offer(
        ActionSpec::with_input(
            tag,
            InputCommand::Swipe {
                from: LogicalPoint::new(x, from),
                to: LogicalPoint::new(x, to),
                path: Box::new([]),
                duration_ms,
                end_hold_ms: 0,
            },
            Completion::SamePage,
        )
        .expect("known codex swipe"),
    ))
}

impl CodexState {
    fn replacement_slot(&self, cfg: &CodexConfig) -> Option<u8> {
        if !cfg.enabled || !cfg.zero_chapter || cfg.target == CodexTarget::Unconfigured {
            return None;
        }
        let candidate = self.replacement.map(|replacement| replacement.slot);
        match cfg.slot {
            CodexSlot::Current => candidate.or(self.verified_slot).filter(|slot| *slot < 3),
            CodexSlot::Fixed(slot)
                if slot < 3
                    && candidate
                        .or(self.verified_slot)
                        .is_none_or(|known| known == slot) =>
            {
                Some(slot)
            }
            _ => None,
        }
    }

    fn select_slot(&mut self, ctx: &RuleContext, slot: u8, retries: u8) -> RewardPlan {
        self.slot = Some(SlotSelection {
            slot,
            at: ctx.now_ms,
            sequence: ctx.frame.sequence,
            retries,
        });
        tap(
            ActionTag::SelectCard,
            LogicalPoint::new(113, 255 + 134 * u16::from(slot)),
            Completion::SamePage,
        )
    }

    pub(crate) fn enter_delivery(&mut self, report: crate::DeliveryReport) {
        self.enter_rejections = if report == crate::DeliveryReport::NotSent {
            self.enter_rejections.saturating_add(1)
        } else {
            0
        };
    }

    pub(crate) fn blocked_slot(
        &mut self,
        cfg: &CodexConfig,
        expired: bool,
        reason: &'static str,
    ) -> RewardPlan {
        if !expired {
            return idle();
        }
        if !cfg.debug && !self.slot_exit_attempted {
            self.slot_exit_attempted = true;
            return back();
        }
        RewardPlan::plain(RuleDecision::Hold(PauseReason::CodexSlotBlocked(reason)))
    }

    fn zero(&mut self, ctx: &RuleContext, cfg: &CodexConfig, ev: &CodexEvidence) -> RewardPlan {
        if cfg.regular_element > 5
            || matches!(cfg.target,CodexTarget::Map(id) if cfg.map(id).is_none())
            || matches!(cfg.target,CodexTarget::Remembered{element:Some(element)} if element>5)
        {
            return hold();
        }
        if let Some((slot, stored)) = self.prepared_slot
            && ev.changed_from(Some(slot), stored)
        {
            self.prepared_slot = None;
        }
        if self.slot_read.as_ref().is_some_and(|read| read.changed(ev)) {
            self.slot_read = None;
        }
        let override_slot = self
            .replacement
            .map(|replacement| replacement.slot)
            .or_else(|| self.store.and_then(|store| store.slot));
        let target = if let Some(slot) = override_slot {
            Some(slot)
        } else {
            match cfg.slot {
                CodexSlot::Current => self.slot.map(|s| s.slot).or(ev.selected_slot),
                CodexSlot::Fixed(slot) => Some(slot),
            }
        };
        if self.replacement.is_some() && self.replacement_slot(cfg) != target {
            return hold();
        }
        const SLOT: &str = "未确认法典槽位，请检查选中的法典";
        const MAP: &str = "未读清法典地图，请检查当前法典";
        const BUTTON: &str = "法典进入按钮不可用，请检查当前法典";
        // 共用本页期限，失读字段变化不重计。回到上层自动重开后仍不清楚才交还玩家。
        let expired = ctx.now_ms.saturating_sub(self.entered_at) >= 6_000;
        let Some(slot) = target else {
            return self.blocked_slot(cfg, expired, SLOT);
        };
        if slot >= 3 {
            return hold();
        }
        let selected = ev.selected_slot;
        let active = self.slot.filter(|s| s.slot == slot);
        if let Some(active) = active {
            let age = ctx.now_ms.saturating_sub(active.at);
            if age < 1000 || ctx.frame.sequence == active.sequence {
                return idle();
            }
            if selected != Some(slot) {
                if expired || age < 3000 || active.retries >= 1 || cfg.debug && selected.is_none() {
                    return self.blocked_slot(cfg, expired, SLOT);
                }
                return self.select_slot(ctx, slot, active.retries + 1);
            }
        } else if override_slot.is_some() {
            if selected != Some(slot) {
                if expired
                    || selected.is_none() && ctx.now_ms.saturating_sub(self.entered_at) < 3000
                {
                    return self.blocked_slot(cfg, expired, SLOT);
                }
                return self.select_slot(ctx, slot, 0);
            }
            self.slot = Some(SlotSelection {
                slot,
                at: ctx.now_ms,
                sequence: ctx.frame.sequence,
                retries: 0,
            });
        } else if matches!(cfg.slot, CodexSlot::Fixed(_)) {
            if expired {
                return self.blocked_slot(cfg, expired, SLOT);
            }
            return self.select_slot(ctx, slot, 0);
        } else {
            self.slot = Some(SlotSelection {
                slot,
                at: ctx.now_ms,
                sequence: ctx.frame.sequence,
                retries: 0,
            });
        }
        if ev.slot_empty == Some(false) {
            self.slot_read
                .get_or_insert_with(|| SlotRead {
                    slot,
                    ..Default::default()
                })
                .observe(ev);
        }
        if active.is_none() && override_slot.is_none() {
            return idle();
        }
        self.verified_slot = Some(slot);
        let read = self.slot_read.as_ref();
        let criteria = assess_entry(
            cfg.codex_affix_rules(),
            read.and_then(|r| r.affixes.as_ref())
                .or(ev.slot_affixes.as_ref()),
            cfg.codex_minimum_pt,
            read.and_then(|r| r.pt).or(ev.slot_pt),
            ev.slot_storage,
        );
        // 到限才读清也允许首击和短暂拒发。驱动连续拒发时无需再向它发送返回。
        let mut enter = || {
            if expired && self.enter_rejections >= 3 {
                self.enter_rejections = 0;
                return RewardPlan::plain(RuleDecision::Hold(PauseReason::CodexSlotBlocked(
                    "法典进入指令连续发送失败，请检查设备连接",
                )));
            }
            tap(
                ActionTag::CodexEnter,
                LogicalPoint::new(1050, 649),
                Completion::OneOf(&[
                    PageId::Formation,
                    PageId::NightmarePrompt,
                    PageId::Battle,
                    PageId::Route,
                ]),
            )
        };
        if let Some(store) = self.store.filter(|store| !store.free) {
            let conflict = details_match(ev.slot_details, store.details).conflict
                || criteria == AffixAssessment::Rejected;
            if ev.slot_enter_ready == Some(true) && !conflict {
                self.prepared_slot = Some((slot, store.details));
                self.payment = None;
                self.store = None;
                self.replacement = None;
                return enter();
            }
            if ev.slot_empty != Some(true) {
                return self.blocked_slot(
                    cfg,
                    expired,
                    if conflict {
                        "法典详情与刚保存的法典不符"
                    } else {
                        BUTTON
                    },
                );
            }
            return hold();
        }
        let empty = ev.slot_empty == Some(true);
        if let Some((prepared, _)) = self.prepared_slot
            && prepared == slot
            && self.replacement.is_none()
        {
            if criteria == AffixAssessment::Rejected {
                return self.blocked_slot(cfg, expired, "法典已不满足入场条件，请检查当前法典");
            }
            if ev.slot_enter_ready == Some(true) {
                return enter();
            }
            if !empty {
                return self.blocked_slot(cfg, expired, BUTTON);
            }
        }
        let d = read.map_or(ev.slot_details, |r| r.details);
        let wanted = cfg.target_details();
        if !empty && d.map.is_none() {
            return self.blocked_slot(cfg, expired, MAP);
        }
        let identity = details_match(d, wanted);
        if !empty && !identity.conflict && identity.unread {
            return self.blocked_slot(cfg, expired, "未读清法典赛季要素，请检查当前法典");
        }
        let matching = !empty && !identity.conflict;
        if matching && criteria == AffixAssessment::Unread {
            if !expired
                && let Some(read) = &mut self.slot_read
                && !read.scrolled
                && ev
                    .slot_affixes
                    .as_ref()
                    .is_some_and(|a| a.needs_scroll(cfg.codex_affix_rules()))
            {
                read.scrolled = true;
                return swipe(ActionTag::Scroll, 1080, 527, 436, 350);
            }
            return self.blocked_slot(cfg, expired, "未读清法典入场条件，请检查词条和 PT");
        }
        if matching && criteria == AffixAssessment::Passed && self.replacement.is_none() {
            return if ev.slot_enter_ready == Some(true) {
                enter()
            } else {
                self.blocked_slot(cfg, expired, BUTTON)
            };
        }
        if empty {
            return tap(
                ActionTag::CodexOpen,
                LogicalPoint::new(1065, 650),
                Completion::Page(PageId::CodexSynthesis),
            );
        }
        if let CodexTarget::Remembered { element } = cfg.target {
            let map = d.map.and_then(|id| cfg.map(id));
            let Some(map) = map else {
                return self.blocked_slot(cfg, expired, MAP);
            };
            if map
                .fixed_element
                .is_some_and(|fixed| element.is_some_and(|wanted| fixed != wanted))
            {
                return hold();
            }
            if d.element.is_none() && element.is_none() {
                return self.blocked_slot(cfg, expired, "未读清法典赛季要素，请检查当前法典");
            }
            self.remembered_details = d;
        }
        if self.replacement.is_some() && ev.slot_enter_ready != Some(true) {
            return self.blocked_slot(cfg, expired, BUTTON);
        }
        tap(
            ActionTag::CodexReplace,
            LogicalPoint::new(1238, 109),
            Completion::Page(PageId::CodexSynthesis),
        )
    }

    fn synthesis(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
        ev: &CodexEvidence,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        if self.payment.is_some() || self.store.is_some() || self.reroll.is_some() {
            return idle();
        }
        if let Some(replacement) = self.replacement
            && (replacement.phase != ReplacementPhase::Replace
                || self.slot.map(|s| s.slot) != Some(replacement.slot))
        {
            return hold();
        }
        if cfg.regular_element > 5 {
            return hold();
        }
        let details = ev.synthesis.details;
        let (map, element) = match cfg.target {
            CodexTarget::Unconfigured => return hold(),
            CodexTarget::Map(id) => {
                let Some(map) = cfg.map(id) else {
                    return hold();
                };
                (
                    Some(id),
                    Some(map.fixed_element.unwrap_or(cfg.regular_element)),
                )
            }
            CodexTarget::Remembered { element } => (
                self.remembered_details.map,
                element.or(self.remembered_details.element),
            ),
        };
        let since = self.synthesis_at.unwrap_or(self.entered_at);
        if !cfg.debug
            && (ctx.now_ms.saturating_sub(self.entered_at) >= 18_000
                || self.map_scan.commands >= 10
                || self.element_scan.commands >= 10)
            && (details.map.is_none()
                || details.element.is_none()
                || details_match(details, CodexDetails { map, element }).conflict)
        {
            return hold();
        }
        if ctx.now_ms.saturating_sub(since) < 1000 {
            return idle();
        }
        if let Some(id) = map
            && details.map != Some(id)
        {
            let row = ev
                .synthesis
                .map_rows
                .get(usize::from(id - 1))
                .copied()
                .flatten();
            let action =
                self.map_scan
                    .decide(ctx.now_ms, row, ev.synthesis.map_list.as_deref(), 185);
            if matches!(action.decision(), RuleDecision::Offer(_)) {
                self.map_scan.commands = self.map_scan.commands.saturating_add(1);
                self.synthesis_at = Some(ctx.now_ms);
            }
            return action;
        }
        let Some(id) = details.map else {
            return idle();
        };
        let Some(map) = cfg.map(id) else {
            return idle();
        };
        if let Some(element) = element {
            if element >= 6 {
                return hold();
            }
            if matches!(cfg.target, CodexTarget::Remembered { .. })
                && map.fixed_element.is_some_and(|fixed| fixed != element)
            {
                return hold();
            }
            if details.element != Some(element) {
                if map.fixed_element.is_some() {
                    return idle();
                }
                let action = self.element_scan.decide(
                    ctx.now_ms,
                    ev.synthesis.element_rows[usize::from(element)],
                    ev.synthesis.element_list.as_deref(),
                    382,
                );
                if matches!(action.decision(), RuleDecision::Offer(_)) {
                    self.element_scan.commands = self.element_scan.commands.saturating_add(1);
                    self.synthesis_at = Some(ctx.now_ms);
                }
                return action;
            }
        }
        if details.element.is_none() {
            return idle();
        }
        if let Some(decision) = currency_gate(
            ev.synthesis.ready[cfg.currency.index()],
            &mut self.currency_unavailable,
            ctx.now_ms,
            cfg.debug,
        ) {
            return decision;
        }
        if tx.is_none() {
            return hold();
        }
        self.payment = Some(PaidCodex {
            details,
            slot: self.slot.map(|s| s.slot).or(self.verified_slot),
            remembered: matches!(cfg.target, CodexTarget::Remembered { .. }),
        });
        self.choice = None;
        self.affixes.reset();
        self.rejected = None;
        transaction(
            ActionTag::CodexSynthesis,
            LogicalPoint::new(
                if cfg.currency == CodexCurrency::Orb {
                    1055
                } else {
                    630
                },
                665,
            ),
            tx,
            &[PageId::CodexChoice],
            None,
            None,
        )
    }
}

impl ListScan {
    fn decide(
        &mut self,
        now: u64,
        row: Option<u16>,
        fingerprint: Option<&[bool]>,
        x: u16,
    ) -> RewardPlan {
        if now < self.retry_at {
            return idle();
        }
        if let Some(y) = row.filter(|y| (70..=610).contains(y)) {
            return tap(
                ActionTag::SelectCard,
                LogicalPoint::new(x, y),
                Completion::SamePage,
            );
        }
        let same = self
            .previous
            .as_deref()
            .zip(fingerprint)
            .is_some_and(|(a, b)| {
                a.len() == b.len()
                    && a.len() >= 100
                    && a.iter().filter(|bit| **bit).count() >= 12
                    && b.iter().filter(|bit| **bit).count() >= 12
                    && a.iter().zip(b).filter(|(a, b)| a != b).count() * 100 <= a.len() * 3
            });
        self.same = if same { self.same.saturating_add(1) } else { 0 };
        if self.same >= 2 {
            self.same = 0;
            self.previous = None;
            self.forward = !self.forward;
            if !self.forward {
                self.retry_at = now.saturating_add(3000);
            }
            return idle();
        }
        self.previous = fingerprint.map(<[bool]>::to_vec);
        let (from, to) = if self.forward { (550, 130) } else { (150, 580) };
        swipe(ActionTag::Scroll, x, from, to, 500)
    }
}

struct DetailsMatch {
    conflict: bool,
    unread: bool,
}

fn details_match(actual: CodexDetails, wanted: CodexDetails) -> DetailsMatch {
    let pairs = [(actual.map, wanted.map), (actual.element, wanted.element)];
    DetailsMatch {
        conflict: pairs.iter().any(|(actual, wanted)| {
            actual
                .zip(*wanted)
                .is_some_and(|(actual, wanted)| actual != wanted)
        }),
        unread: pairs
            .iter()
            .any(|(actual, wanted)| actual.is_none() && wanted.is_some()),
    }
}

fn currency_gate(
    ready: Option<bool>,
    since: &mut Option<u64>,
    now: u64,
    debug: bool,
) -> Option<RewardPlan> {
    if ready == Some(true) {
        *since = None;
        return None;
    }
    if ready == Some(false) && !debug {
        let start = *since.get_or_insert(now);
        if now.saturating_sub(start) >= 6000 {
            return Some(hold());
        }
    } else {
        *since = None;
    }
    Some(idle())
}

impl CodexState {
    fn candidate(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
        ev: &CodexEvidence,
        free: bool,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        if let Some(store) = self.store {
            if cfg.debug || ctx.now_ms.saturating_sub(store.at) < 6000 {
                return idle();
            }
            let tag = if free && self.replacement.is_some() {
                ActionTag::RewardCodexProvisional
            } else if free {
                ActionTag::CodexFreeClaim
            } else {
                ActionTag::CodexStore
            };
            self.expire_transaction(tag);
            if tag != ActionTag::RewardCodexProvisional {
                return back();
            }
        }
        if ctx.now_ms.saturating_sub(self.entered_at) < 1000 {
            return idle();
        }
        if let Some(mut selected) = self.choice {
            if cfg.checks_codex_entry()
                && selected.signature != ev.candidates[selected.index].signature
                && !(selected.fallback
                    && selected
                        .signature
                        .zip(ev.candidates[selected.index].signature)
                        .is_some_and(|(old, new)| old.header == new.header))
            {
                self.choice = None;
                self.affixes.reset();
                return idle();
            }
            let age = ctx.now_ms.saturating_sub(selected.at);
            let card = &ev.candidates[selected.index];
            let settling_free_reward = free && selected.fallback;
            if !settling_free_reward
                && pt_requirement(cfg.codex_minimum_pt, card.pt) == AffixAssessment::Rejected
            {
                self.choice = None;
                self.affixes.reset();
                return idle();
            }
            if !settling_free_reward
                && cfg.checks_codex_affixes()
                && card
                    .affixes
                    .as_ref()
                    .is_some_and(|read| cfg.codex_affix_rules().excluded_hit(&read.visible))
            {
                self.choice = None;
                return idle();
            }
            if age < 1000 || ctx.frame.sequence == selected.sequence {
                return idle();
            }
            if card.highlighted != Some(true) {
                if age < 3000 || cfg.debug && card.highlighted.is_none() {
                    return idle();
                }
                if !cfg.debug && selected.retries > 0 {
                    return back();
                }
                selected.at = ctx.now_ms;
                selected.sequence = ctx.frame.sequence;
                selected.retries = selected.retries.saturating_add(1);
                self.choice = Some(selected);
                return select_candidate(selected.index, free);
            }
            if settling_free_reward
                && !cfg.checks_codex_entry()
                && card.storage == StorageClass::GodNoStorage
            {
                selected.god = true;
            }
            if selected.god && selected.provisional_slot.is_none() && !selected.fallback
                || matches!(
                    (selected.god, card.storage),
                    (true, StorageClass::Ordinary) | (false, StorageClass::GodNoStorage)
                )
                || tx.is_none()
            {
                return hold();
            }
            if let Some(slot) = selected.provisional_slot {
                if self.replacement_slot(cfg) != Some(slot) {
                    return hold();
                }
                self.replacement = Some(Replacement {
                    slot,
                    phase: ReplacementPhase::Claim,
                });
            }
            self.store = Some(StoreIntent {
                details: selected.details,
                slot: if free {
                    selected.provisional_slot
                } else {
                    self.payment.and_then(|payment| payment.slot)
                },
                god: selected.god,
                god_confirmed: false,
                at: ctx.now_ms,
                free,
            });
            let tag = if !free {
                ActionTag::CodexStore
            } else if selected.provisional_slot.is_some() {
                ActionTag::RewardCodexProvisional
            } else {
                ActionTag::CodexFreeClaim
            };
            return transaction(
                tag,
                STORE,
                tx,
                if free { FREE_RETURN } else { PAID_RETURN },
                selected.god.then_some(CodexModal::GodNoStorage),
                None,
            );
        }
        let fallback_due =
            !cfg.debug && ctx.now_ms.saturating_sub(self.candidate_review_at) >= 10_000;
        if !cfg.debug && free && self.expired == Some(ActionTag::RewardCodexProvisional) {
            return self.choose_fallback(ctx, cfg, ev, [CandidateBase::Unread; 3], true, tx);
        }
        let replacement = self.replacement_slot(cfg);
        let expected = if cfg.checks_codex_entry() && matches!(cfg.target, CodexTarget::Map(_)) {
            Some(cfg.target_details())
        } else if free && cfg.filter_free_map {
            let mut target = ev.candidate_details;
            if let Some(fixed) = target
                .map
                .and_then(|id| cfg.map(id))
                .and_then(|map| map.fixed_element)
            {
                target.element = Some(fixed);
            }
            if target.map.is_none() || target.element.is_none() {
                return if fallback_due {
                    self.choose_fallback(ctx, cfg, ev, [CandidateBase::Unread; 3], true, tx)
                } else {
                    idle()
                };
            }
            Some(target)
        } else {
            None
        };
        let bases: [CandidateBase; 3] = std::array::from_fn(|index| {
            let card = &ev.candidates[index];
            classify(card, cfg, if free { None } else { self.payment }, expected)
        });
        if !free
            && cfg.checks_codex_entry()
            && bases.contains(&CandidateBase::WrongMap)
            && bases
                .iter()
                .all(|base| matches!(base, CandidateBase::WrongMap | CandidateBase::NoStorage))
        {
            // Regenerating this board cannot change the selected synthesis map.
            return back();
        }
        if !cfg.debug && self.expired == Some(ActionTag::CodexReroll) {
            if cfg.checks_codex_entry() {
                return back();
            }
            return self.choose_fallback(ctx, cfg, ev, bases, false, tx);
        }
        if cfg.checks_codex_affixes() {
            let cards = std::array::from_fn(|index| {
                let card = &ev.candidates[index];
                AffixCard {
                    signature: card.signature,
                    affixes: card.affixes.as_ref(),
                    base: bases[index],
                }
            });
            match self.affixes.scan(
                cards,
                cfg.codex_affix_rules(),
                ScanContext {
                    now: ctx.now_ms,
                    sequence: ctx.frame.sequence,
                    debug: cfg.debug,
                },
            ) {
                ScanStep::Wait if !fallback_due => return idle(),
                ScanStep::Scroll(index) if !fallback_due => {
                    self.rejected = None;
                    return swipe(ActionTag::Scroll, 238 + 400 * index as u16, 552, 339, 470);
                }
                ScanStep::Choose(index) => {
                    self.rejected = None;
                    return self.choose_candidate(ctx, ev, index, free, None);
                }
                ScanStep::Rejected if !free => {}
                _ if free => return self.choose_fallback(ctx, cfg, ev, bases, true, tx),
                _ => return hold(),
            }
        } else if free {
            if cfg.codex_minimum_pt != 0 {
                if let Some(index) = ORDER
                    .into_iter()
                    .find(|&index| bases[index] == CandidateBase::Eligible)
                {
                    return self.choose_candidate(ctx, ev, index, true, None);
                }
                return if bases.contains(&CandidateBase::Unread) && !fallback_due {
                    idle()
                } else {
                    self.choose_fallback(ctx, cfg, ev, bases, true, tx)
                };
            }
            if cfg.filter_free_map {
                if let Some(index) = (0..3).find(|index| bases[*index] == CandidateBase::Eligible) {
                    return self.choose_candidate(ctx, ev, index, true, None);
                }
                if bases.iter().all(|base| *base == CandidateBase::NoStorage) {
                    if let Some(slot) = replacement {
                        return self.choose_candidate(ctx, ev, 1, true, Some(slot));
                    }
                    if cfg.debug {
                        return hold();
                    }
                }
                return if fallback_due {
                    self.choose_fallback(ctx, cfg, ev, bases, true, tx)
                } else {
                    idle()
                };
            }
            if bases[1] == CandidateBase::NoStorage {
                if let Some(index) = [0, 2]
                    .into_iter()
                    .find(|index| bases[*index] == CandidateBase::Eligible)
                {
                    return self.choose_candidate(ctx, ev, index, true, None);
                }
                if bases.iter().all(|base| *base == CandidateBase::NoStorage) {
                    if let Some(slot) = replacement {
                        return self.choose_candidate(ctx, ev, 1, true, Some(slot));
                    }
                    if cfg.debug {
                        return hold();
                    }
                }
                return if fallback_due {
                    self.choose_fallback(ctx, cfg, ev, bases, true, tx)
                } else {
                    idle()
                };
            }
            return self.choose_candidate(ctx, ev, 1, true, None);
        } else if let Some(index) = ORDER
            .into_iter()
            .find(|index| bases[*index] == CandidateBase::Eligible)
        {
            self.rejected = None;
            self.candidate_unread = None;
            return self.choose_candidate(ctx, ev, index, false, None);
        } else if bases.contains(&CandidateBase::Unread) {
            self.rejected = None;
            let since = *self.candidate_unread.get_or_insert(ctx.now_ms);
            return if !cfg.debug && ctx.now_ms.saturating_sub(since) >= 2500 {
                if cfg.checks_codex_entry() {
                    hold()
                } else {
                    self.choose_fallback(ctx, cfg, ev, bases, false, tx)
                }
            } else {
                idle()
            };
        }
        self.reroll_rejected(ctx, cfg, ev, tx)
    }

    fn choose_candidate(
        &mut self,
        ctx: &RuleContext,
        ev: &CodexEvidence,
        index: usize,
        free: bool,
        provisional_slot: Option<u8>,
    ) -> RewardPlan {
        let card = &ev.candidates[index];
        let god = card.storage == StorageClass::GodNoStorage;
        self.choice = Some(CandidateSelection {
            index,
            at: ctx.now_ms,
            sequence: ctx.frame.sequence,
            signature: card.signature,
            details: self.payment.map_or(card.details, |payment| {
                if payment.remembered
                    && card.details.map.is_some()
                    && card.details.element.is_some()
                {
                    card.details
                } else {
                    payment.details
                }
            }),
            god,
            provisional_slot,
            fallback: false,
            retries: 0,
        });
        select_candidate(index, free)
    }

    fn choose_fallback(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
        ev: &CodexEvidence,
        bases: [CandidateBase; 3],
        free: bool,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        let index = if free && cfg.checks_codex_entry() {
            // An ordinary reward can close this round without authorizing
            // the next entry. Keep the existing god-codex policy separate.
            let Some(index) = ORDER
                .into_iter()
                .filter(|&index| ev.candidates[index].storage == StorageClass::Ordinary)
                .min_by_key(|&index| bases[index] == CandidateBase::WrongMap)
            else {
                return hold();
            };
            Some(index)
        } else if free {
            ORDER
                .into_iter()
                .min_by_key(|&index| match ev.candidates[index].storage {
                    StorageClass::Ordinary => 0,
                    StorageClass::Unread => 2,
                    StorageClass::GodNoStorage => 3,
                })
        } else {
            ORDER
                .into_iter()
                .filter(|&index| {
                    matches!(
                        bases[index],
                        CandidateBase::Eligible | CandidateBase::Unread
                    )
                })
                .min_by_key(|&index| bases[index] != CandidateBase::Eligible)
        };
        let Some(index) = index else {
            return if self.expired == Some(ActionTag::CodexReroll) || ev.candidate_batch.is_none() {
                back()
            } else {
                self.reroll_rejected(ctx, cfg, ev, tx)
            };
        };
        self.rejected = None;
        let plan = self.choose_candidate(ctx, ev, index, free, None);
        if let Some(choice) = self.choice.as_mut() {
            choice.fallback = true;
        }
        plan
    }

    fn paid_candidates(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
        ev: &CodexEvidence,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        if self.payment.is_none() {
            let slot = match cfg.slot {
                CodexSlot::Current => self.verified_slot,
                CodexSlot::Fixed(slot) => Some(slot),
            };
            self.payment = Some(PaidCodex {
                details: CodexDetails::default(),
                slot,
                remembered: true,
            });
        }
        if let Some(observation) = self.reroll.as_mut() {
            let payment = self.payment;
            let loaded = ev
                .candidates
                .iter()
                .any(|card| classify(card, cfg, payment, None) == CandidateBase::Eligible)
                || ev
                    .candidates
                    .iter()
                    .all(|card| card.storage != StorageClass::Unread);
            let result = observation.follow(
                ctx,
                ev.candidate_batch.filter(|_| loaded),
                (!cfg.debug).then_some(6000),
            );
            if result == Fresh::Stable {
                // Restart only the review deadline, not the page's opening delay.
                self.candidate_review_at = ctx.now_ms;
                self.candidate_unread = None;
                self.reroll = None;
                self.rejected = None;
                self.choice = None;
                self.affixes.reset();
            }
            if result == Fresh::Expired {
                self.expire_transaction(ActionTag::CodexReroll);
            } else {
                return idle();
            }
        }
        self.candidate(ctx, cfg, ev, false, tx)
    }

    fn free_candidates(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
        ev: &CodexEvidence,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        if self
            .replacement
            .is_some_and(|r| r.phase == ReplacementPhase::Replace)
        {
            if cfg.debug {
                return hold();
            }
            self.expire_transaction(ActionTag::RewardCodexProvisional);
        }
        self.candidate(ctx, cfg, ev, true, tx)
    }

    fn reroll_rejected(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
        ev: &CodexEvidence,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        let Some(batch) = ev.candidate_batch else {
            return bounded_wait(&mut self.candidate_unread, ctx.now_ms, cfg.debug, 2500);
        };
        if let Some((before, at, sequence)) = self.rejected
            && before == batch
        {
            if ctx.frame.sequence == sequence || ctx.now_ms.saturating_sub(at) < 500 {
                return idle();
            }
            if let Some(decision) = currency_gate(
                ev.reroll_ready[cfg.currency.index()],
                &mut self.currency_unavailable,
                ctx.now_ms,
                cfg.debug,
            ) {
                return decision;
            }
            if tx.is_none() {
                return hold();
            }
            self.reroll = Some(Observation::request(batch, ctx.now_ms));
            return transaction(
                ActionTag::CodexReroll,
                LogicalPoint::new(
                    if cfg.currency == CodexCurrency::Orb {
                        590
                    } else {
                        200
                    },
                    665,
                ),
                tx,
                &[],
                Some(CodexModal::Observation),
                Some((PageId::CodexChoice, batch)),
            );
        }
        self.rejected = Some((batch, ctx.now_ms, ctx.frame.sequence));
        idle()
    }

    fn modal(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
        ev: &CodexEvidence,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        if self.expired.is_some() && ev.modal.is_some() {
            return Some(back());
        }
        match ev.modal {
            Some(CodexModal::Observation) => {
                if !cfg.enabled
                    || self.season.is_some() && (cfg.zero_chapter || !cfg.checks_season_entry())
                    || self.reroll.is_some() && !cfg.zero_chapter
                {
                    return Some(hold());
                }
                let (obs, tag) = if let Some(season) = &mut self.season {
                    (season, ActionTag::SeasonObservation)
                } else if let Some(reroll) = &mut self.reroll {
                    (reroll, ActionTag::CodexReroll)
                } else {
                    return Some(hold());
                };
                if obs.phase == ObservationPhase::Confirmed || tx.is_none() {
                    return Some(
                        if tx.is_none() || ctx.now_ms.saturating_sub(obs.at) >= 3000 {
                            self.expire_transaction(tag);
                            back()
                        } else {
                            idle()
                        },
                    );
                }
                obs.phase = ObservationPhase::Confirmed;
                obs.at = ctx.now_ms;
                let destination = if tag == ActionTag::SeasonObservation {
                    PageId::SeasonList
                } else {
                    PageId::CodexChoice
                };
                return Some(transaction(
                    tag,
                    OBSERVE_CONFIRM,
                    tx,
                    &[],
                    None,
                    Some((destination, obs.before)),
                ));
            }
            Some(CodexModal::GodNoStorage) => {
                let authorized = if self.replacement.is_some() {
                    self.replacement_slot(cfg).is_some()
                } else {
                    !cfg.debug && self.store.is_some_and(|store| store.free)
                };
                if !authorized {
                    return Some(hold());
                }
                let Some(store) = self.store.as_mut().filter(|store| store.god) else {
                    return Some(hold());
                };
                if store.god_confirmed {
                    if ctx.now_ms.saturating_sub(store.at) < 3000 {
                        return Some(idle());
                    }
                    let tag = if store.free && self.replacement.is_some() {
                        ActionTag::RewardCodexProvisional
                    } else {
                        ActionTag::CodexGodConfirm
                    };
                    self.expire_transaction(tag);
                    return Some(back());
                }
                if tx.is_none() {
                    return Some(hold());
                }
                let Some(confirm) = crate::modal::confirm_point(ctx) else {
                    return Some(hold());
                };
                store.god_confirmed = true;
                store.at = ctx.now_ms;
                let tag = if store.free && self.replacement.is_some() {
                    ActionTag::RewardCodexProvisional
                } else {
                    ActionTag::CodexGodConfirm
                };
                return Some(transaction(
                    tag,
                    confirm,
                    tx,
                    if store.free { FREE_RETURN } else { PAID_RETURN },
                    None,
                    None,
                ));
            }
            None => {}
        }
        None
    }

    fn season(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
        ev: &CodexEvidence,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        if let Some(observation) = self.season.as_mut() {
            return Some(
                match observation.follow(ctx, ev.season_fingerprint, Some(6000)) {
                    Fresh::Stable => {
                        self.season = None;
                        idle()
                    }
                    Fresh::Expired if cfg.debug => hold(),
                    Fresh::Expired => {
                        self.expire_transaction(ActionTag::SeasonObservation);
                        hold()
                    }
                    Fresh::Wait => idle(),
                },
            );
        }
        if !cfg.enabled
            || cfg.zero_chapter
            || !cfg.checks_season_entry()
            || !ev.season_detail_verified
        {
            return None;
        }
        let initial = ev.season_selected_at.unwrap_or(self.entered_at);
        if ctx.now_ms.saturating_sub(initial) < 1000
            && (cfg.debug || ctx.now_ms.saturating_sub(self.entered_at) < 1000)
        {
            return Some(idle());
        }
        let criteria = assess_entry(
            cfg.season_affix_rules(),
            ev.season_affixes.as_ref(),
            cfg.season_minimum_pt,
            ev.season_pt,
            StorageClass::Unread,
        );
        if criteria == AffixAssessment::Passed {
            self.season_unread = None;
            return None;
        }
        // An expired observation permits neither another payment nor entry
        // with the rejected details. A verified clean result above still wins.
        if self.expired == Some(ActionTag::SeasonObservation) {
            return Some(hold());
        }
        let rejected = criteria == AffixAssessment::Rejected;
        if let Some(fingerprint) = ev
            .season_fingerprint
            .filter(|_| rejected && ev.season_refresh_ready == Some(true))
        {
            self.season_unread = None;
            if tx.is_none() {
                return Some(hold());
            }
            self.season = Some(Observation::request(fingerprint, ctx.now_ms));
            return Some(transaction(
                ActionTag::SeasonObservation,
                LogicalPoint::new(975, 572),
                tx,
                &[],
                Some(CodexModal::Observation),
                Some((PageId::SeasonList, fingerprint)),
            ));
        }
        let start = *self.season_unread.get_or_insert(ctx.now_ms);
        if ctx.now_ms.saturating_sub(start) < 5500 {
            Some(idle())
        } else {
            Some(hold())
        }
    }
}

fn select_candidate(index: usize, free: bool) -> RewardPlan {
    let x = 238 + 400 * index as u16;
    let point = LogicalPoint::new(x, if free { 209 } else { 536 });
    tap(ActionTag::CodexRewardSelect, point, Completion::SamePage)
}

fn classify(
    card: &CodexCandidate,
    cfg: &CodexConfig,
    payment: Option<PaidCodex>,
    expected: Option<CodexDetails>,
) -> CandidateBase {
    if let Some(remembered) = payment.filter(|payment| payment.remembered)
        && card
            .details
            .element
            .zip(remembered.details.element)
            .is_some_and(|(actual, expected)| actual != expected)
    {
        return CandidateBase::WrongMap;
    }
    if card.storage == StorageClass::GodNoStorage {
        return CandidateBase::NoStorage;
    }
    if let Some(expected) =
        expected.or_else(|| cfg.checks_codex_entry().then(|| cfg.target_details()))
    {
        let mut details = card.details;
        if details.element.is_none() {
            details.element = details
                .map
                .and_then(|id| cfg.map(id))
                .and_then(|map| map.fixed_element);
        }
        // A verified synthesis authorizes its own map and element. A new
        // observation can still contradict it, and a manually opened choice
        // with no payment context must supply its own evidence.
        if let Some(payment) = payment {
            details.map = details.map.or(payment.details.map);
            details.element = details.element.or(payment.details.element);
        }
        let matched = details_match(details, expected);
        if matched.conflict {
            return CandidateBase::WrongMap;
        }
        if matched.unread {
            return CandidateBase::Unread;
        }
    }
    if cfg
        .codex_affix_rules()
        .excluded_hit(card.affixes.as_ref().map_or(&[], |read| &read.visible))
    {
        return CandidateBase::Rejected;
    }
    if cfg.checks_codex_entry() && card.signature.is_none() {
        return CandidateBase::Unread;
    }
    match pt_requirement(cfg.codex_minimum_pt, card.pt) {
        AffixAssessment::Rejected => CandidateBase::Rejected,
        AffixAssessment::Passed if card.storage == StorageClass::Ordinary => {
            CandidateBase::Eligible
        }
        _ => CandidateBase::Unread,
    }
}

fn pt_requirement(minimum: u16, pt: Option<u16>) -> AffixAssessment {
    if minimum == 0 {
        return AffixAssessment::Passed;
    }
    match pt {
        Some(pt) if pt >= minimum => AffixAssessment::Passed,
        Some(_) => AffixAssessment::Rejected,
        None => AffixAssessment::Unread,
    }
}

fn assess_entry(
    rules: AffixRules<'_>,
    affixes: Option<&AffixEvidence>,
    minimum_pt: u16,
    pt: Option<u16>,
    storage: StorageClass,
) -> AffixAssessment {
    use AffixAssessment::{Passed, Rejected, Unread};
    if storage == StorageClass::GodNoStorage {
        return Rejected;
    }
    let affix_match = if rules.active() {
        affixes.map_or(Unread, |read| read.assess(rules))
    } else {
        Passed
    };
    match (affix_match, pt_requirement(minimum_pt, pt)) {
        (Rejected, _) | (_, Rejected) => Rejected,
        (Passed, Passed) => Passed,
        _ => Unread,
    }
}

fn bounded_wait(since: &mut Option<u64>, now: u64, debug: bool, timeout: u64) -> RewardPlan {
    let at = *since.get_or_insert(now);
    if !debug && now.saturating_sub(at) >= timeout {
        hold()
    } else {
        idle()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fresh {
    Wait,
    Stable,
    Expired,
}

impl Observation {
    fn request(before: BoardFingerprint, at: u64) -> Self {
        Self {
            phase: ObservationPhase::Requested,
            before,
            at,
            stable: None,
        }
    }

    fn follow(
        &mut self,
        ctx: &RuleContext,
        fingerprint: Option<BoardFingerprint>,
        timeout: Option<u64>,
    ) -> Fresh {
        if let Some(current) = fingerprint.filter(|current| *current != self.before) {
            if let Some((seen, sequence, at)) = self.stable.filter(|(seen, _, _)| *seen == current)
            {
                if ctx.frame.sequence != sequence && ctx.now_ms.saturating_sub(at) >= 500 {
                    return Fresh::Stable;
                }
                self.stable = Some((seen, sequence, at));
            } else {
                self.stable = Some((current, ctx.frame.sequence, ctx.now_ms));
            }
        } else {
            self.stable = None;
        }
        if let Some(timeout) = timeout {
            let deadline = self.at.saturating_add(timeout);
            let deadline = self
                .stable
                .filter(|(_, _, at)| *at < deadline)
                .map_or(deadline, |(_, _, at)| deadline.max(at.saturating_add(500)));
            if ctx.now_ms >= deadline {
                return Fresh::Expired;
            }
        }
        Fresh::Wait
    }
}

#[test]
fn y05_slot_evidence_ends_at_a_new_slot_new_codex_or_synthesis() {
    let original = SlotRead {
        slot: 0,
        details: CodexDetails {
            map: Some(4),
            element: Some(5),
        },
        pt: Some(140),
        scrolled: true,
        ..Default::default()
    };
    for (slot, map, element, pt) in [
        (1, Some(4), None, None),
        (0, Some(2), None, None),
        (0, None, Some(3), None),
        (0, None, None, Some(160)),
    ] {
        let mut state = CodexState {
            slot_read: Some(original.clone()),
            ..Default::default()
        };
        let ev = CodexEvidence {
            selected_slot: Some(slot),
            slot_empty: Some(false),
            slot_details: CodexDetails { map, element },
            slot_pt: pt,
            ..Default::default()
        };
        state.zero(
            &codex_frame(PageId::CodexSlot, 1000),
            &CodexConfig::default(),
            &ev,
        );
        assert_eq!(state.entry_details(&ev), ev.slot_details);
        assert_eq!(state.slot_read.unwrap().pt, pt);
    }
    let mut state = CodexState {
        slot_read: Some(original),
        ..Default::default()
    };
    state.observe_confirmed(
        &codex_frame(PageId::CodexSynthesis, 2000),
        &CodexEvidence::default(),
    );
    assert!(state.slot_read.is_none());
}

#[test]
fn z03_a_changed_slot_or_codex_invalidates_prepared_details_even_if_text_later_fades() {
    let stored = CodexDetails {
        map: Some(4),
        element: Some(3),
    };
    for (slot, map, element) in [(0, None, None), (1, Some(2), None), (1, None, Some(0))] {
        let mut state = CodexState {
            prepared_slot: Some((1, stored)),
            ..Default::default()
        };
        let ctx = RuleContext {
            frame: crate::FrameSnapshot::known(1, PageId::CodexSlot),
            visit: crate::PageVisit(1),
            now_ms: 0,
            has_suspended: false,
        };
        let mut ev = CodexEvidence {
            selected_slot: Some(1),
            ..Default::default()
        };
        assert_eq!(state.entry_details(&ev), stored);
        ev.selected_slot = Some(slot);
        ev.slot_details = CodexDetails { map, element };
        state.zero(&ctx, &CodexConfig::default(), &ev);
        ev.selected_slot = Some(1);
        ev.slot_details = CodexDetails::default();
        assert_eq!(state.entry_details(&ev), ev.slot_details);
    }
}

#[cfg(test)]
fn codex_frame(page: PageId, now_ms: u64) -> RuleContext {
    RuleContext {
        frame: crate::FrameSnapshot::known(now_ms + 1, page),
        visit: crate::PageVisit(1),
        now_ms,
        has_suspended: false,
    }
}

#[test]
fn z04_excluded_season_never_falls_through_to_enter_for_an_unread_button() {
    use crate::codex_affixes::{AffixFamily::Elite, VisibleAffix};
    let cfg = CodexConfig {
        season_exclusions: AffixExclusions::new([(Elite, 1)]),
        ..Default::default()
    };
    let hit = AffixEvidence {
        visible: vec![VisibleAffix {
            family: Elite,
            tier: 1,
        }],
        bottom_clear: true,
        ..Default::default()
    };
    for ready in [None, Some(false)] {
        let mut state = CodexState::default();
        let mut ev = CodexEvidence {
            season_detail_verified: true,
            season_affixes: Some(hit.clone()),
            season_fingerprint: Some(BoardFingerprint(4)),
            season_refresh_ready: ready,
            ..Default::default()
        };
        let step = |s: &mut CodexState, t, e: &CodexEvidence| {
            s.decide(
                &codex_frame(PageId::SeasonList, t),
                &cfg,
                e,
                Some(TransactionId(1)),
            )
            .map(RewardPlan::into_decision)
        };
        for t in [0, 1000, 6499] {
            assert!(matches!(step(&mut state, t, &ev), Some(RuleDecision::Idle)));
        }
        let mut missing = state.clone();
        ev.season_refresh_ready = Some(true);
        assert!(
            matches!(step(&mut state, 6500, &ev), Some(RuleDecision::Offer(a)) if a.tag()==ActionTag::SeasonObservation)
        );
        ev.season_refresh_ready = ready;
        assert!(matches!(
            step(&mut missing, 6500, &ev),
            Some(RuleDecision::Hold(_))
        ));
        ev.season_affixes = None;
        let mut unread = CodexState::default();
        for t in [0, 1000] {
            step(&mut unread, t, &ev);
        }
        assert!(matches!(
            step(&mut unread, 6500, &ev),
            Some(RuleDecision::Hold(_))
        ));
    }
}

#[test]
fn y05_candidates_keep_pt_and_affixes_on_their_own_card() {
    use crate::codex_affixes::{
        AffixFamily::{Anxiety, Elite},
        VisibleAffix,
    };
    let cfg = CodexConfig {
        zero_chapter: true,
        target: CodexTarget::Remembered { element: None },
        codex_minimum_pt: 150,
        codex_requirements: AffixThresholds::new([(Elite, 2)]),
        codex_exclusions: AffixExclusions::new([(Anxiety, 1)]),
        ..Default::default()
    };
    let tag = |family, tier| VisibleAffix { family, tier };
    let evidence = |pt, tags, id| CodexCandidate {
        storage: StorageClass::Ordinary,
        pt,
        signature: Some(AffixSignature {
            header: BoardFingerprint(id),
            body: BoardFingerprint(id),
        }),
        affixes: Some(AffixEvidence {
            visible: tags,
            bottom_clear: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut ev = CodexEvidence {
        candidates: [
            evidence(Some(140), vec![tag(Elite, 3)], 1),
            evidence(Some(160), vec![tag(Elite, 1)], 2),
            evidence(None, vec![tag(Elite, 3)], 3),
        ],
        reroll_ready: [Some(true), None],
        candidate_batch: Some(BoardFingerprint(1)),
        ..Default::default()
    };
    let step = |s: &mut CodexState, t, e: &CodexEvidence| {
        s.decide(
            &codex_frame(PageId::CodexChoice, t),
            &cfg,
            e,
            Some(TransactionId(1)),
        )
        .unwrap()
        .into_decision()
    };
    let mut unknown = CodexState::default();
    let mut held = false;
    for now in (0..=9000).step_by(250) {
        match step(&mut unknown, now, &ev) {
            RuleDecision::Offer(action) => assert_eq!(action.tag(), ActionTag::Scroll),
            RuleDecision::Hold(_) => held = true,
            _ => {}
        }
    }
    assert!(
        held,
        "An unread value on the third card must not authorize a choice or payment"
    );
    ev.candidates[2].pt = Some(150);
    let mut fresh = CodexState::default();
    let mut chosen = false;
    let mut stored = false;
    for now in (0..=9000).step_by(250) {
        if let RuleDecision::Offer(action) = step(&mut fresh, now, &ev) {
            match action.tag() {
                ActionTag::Scroll => {}
                ActionTag::CodexRewardSelect => {
                    assert_eq!(
                        action.input_command(),
                        &InputCommand::Tap(LogicalPoint::new(1038, 536))
                    );
                    ev.candidates[2].highlighted = Some(true);
                    chosen = true;
                }
                ActionTag::CodexStore => {
                    stored = true;
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }
    assert!(chosen && stored);
}

#[test]
fn z05_only_stable_replacements_get_a_fresh_review_without_another_payment() {
    use crate::codex_affixes::AffixFamily::Elite;
    {
        let cfg = CodexConfig {
            zero_chapter: true,
            target: CodexTarget::Remembered { element: None },
            codex_exclusions: AffixExclusions::new([(Elite, 1)]),
            ..Default::default()
        };
        let mut state = CodexState::default();
        let mut ev = CodexEvidence {
            candidates: std::array::from_fn(|_| CodexCandidate {
                storage: StorageClass::GodNoStorage,
                signature: Some(AffixSignature {
                    header: BoardFingerprint(1),
                    body: BoardFingerprint(2),
                }),
                ..Default::default()
            }),
            candidate_batch: Some(BoardFingerprint(1)),
            reroll_ready: [Some(true), None],
            ..Default::default()
        };
        let step = |s: &mut CodexState, t, e: &CodexEvidence| {
            s.decide(
                &codex_frame(PageId::CodexChoice, t),
                &cfg,
                e,
                Some(TransactionId(1)),
            )
            .unwrap()
            .into_decision()
        };
        for t in [0, 8500] {
            assert!(matches!(step(&mut state, t, &ev), RuleDecision::Idle));
        }
        let unsent = state.clone();
        assert!(
            matches!(step(&mut state,9000,&ev),RuleDecision::Offer(a) if a.tag()==ActionTag::CodexReroll)
        );
        let mut same = state.clone();
        ev.candidate_batch = Some(BoardFingerprint(2));
        assert!(matches!(step(&mut same, 9250, &ev), RuleDecision::Idle));
        ev.candidate_batch = Some(BoardFingerprint(1));
        assert!(matches!(step(&mut same, 9750, &ev), RuleDecision::Idle));
        assert!(same.reroll.is_some());
        assert!(unsent.reroll.is_none());
        assert_eq!(same.candidate_review_at, unsent.candidate_review_at);
        ev.candidate_batch = Some(BoardFingerprint(3));
        ev.candidates[1].storage = StorageClass::Ordinary;
        for t in [9500, 10000, 10250] {
            assert!(matches!(step(&mut state, t, &ev), RuleDecision::Idle));
        }
        ev.candidates[1].affixes = Some(AffixEvidence {
            bottom_clear: true,
            ..Default::default()
        });
        assert!(
            matches!(step(&mut state,10500,&ev),RuleDecision::Offer(a) if a.tag()==ActionTag::Scroll)
        );
        assert_eq!(state.candidate_review_at, 10000);
        {
            let mut free = CodexState::default();
            let free_cfg = CodexConfig::default();
            for t in [0, 1250] {
                let d = free
                    .decide(&codex_frame(PageId::CodexReward, t), &free_cfg, &ev, None)
                    .unwrap()
                    .into_decision();
                if t == 0 {
                    assert!(matches!(d, RuleDecision::Idle));
                } else {
                    assert!(
                        matches!(d,RuleDecision::Offer(a) if a.tag()==ActionTag::CodexRewardSelect)
                    );
                }
            }
        }
    }
}
