//! Zero-system codex selection, synthesis, replacement and seasonal observation.
use crate::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, InputCommand, LogicalPoint, PageId,
    PauseReason, RuleContext, RuleDecision, TransactionId,
    codex_affixes::{
        AffixCard, AffixEvidence, AffixExclusions, AffixScan, AffixSignature, CandidateBase,
        ScanContext, ScanStep,
    },
    is_interrupt_page,
    reward_flow::{RewardPlan, RewardProof},
};

const BACK: LogicalPoint = LogicalPoint::new(56, 33);
const STORE: LogicalPoint = LogicalPoint::new(1120, 665);
const OBSERVE_CONFIRM: LogicalPoint = LogicalPoint::new(844, 474);
const GOD_CONFIRM: LogicalPoint = LogicalPoint::new(843, 454);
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
pub enum CodexLocale {
    #[default]
    Default,
    Traditional,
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
    Existing,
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
    pub locale: CodexLocale,
    pub currency: CodexCurrency,
    pub slot: CodexSlot,
    pub target: CodexTarget,
    pub regular_element: u8,
    pub maps: Vec<CodexMap>,
    pub allow_god: bool,
    pub filter_free_map: bool,
    pub codex_exclusions: AffixExclusions,
    pub season_exclusions: AffixExclusions,
}

impl Default for CodexConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            zero_chapter: false,
            debug: false,
            locale: CodexLocale::Default,
            currency: CodexCurrency::Gold,
            slot: CodexSlot::Current,
            target: CodexTarget::Existing,
            regular_element: 0,
            maps: Vec::new(),
            allow_god: false,
            filter_free_map: false,
            codex_exclusions: AffixExclusions::default(),
            season_exclusions: AffixExclusions::default(),
        }
    }
}

impl CodexConfig {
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
    slot: Option<SlotSelection>,
    verified_slot: Option<u8>,
    prepared_slot: Option<u8>,
    remembered_map: Option<u8>,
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
    season_bypass: bool,
    candidate_unread: Option<u64>,
    choice: Option<CandidateSelection>,
    affixes: AffixScan,
    manual_block: Option<PageId>,
    expired: Option<ActionTag>,
}

impl CodexState {
    pub fn blocks_generic_modal(&self) -> bool {
        self.payment.is_some()
            || self.store.is_some()
            || self.replacement.is_some()
            || self.reroll.is_some()
            || self.season.is_some()
            || self.manual_block.is_some()
    }

    pub fn verified_slot(&self) -> Option<u8> {
        self.verified_slot
    }

    pub fn replacement_pending(&self) -> bool {
        self.replacement.is_some()
    }

    pub fn observation_pending(&self) -> bool {
        self.reroll.is_some() || self.season.is_some()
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
            ActionTag::SeasonObservation => {
                self.season = None;
                self.season_bypass = true;
            }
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
            self.page = Some(page);
            self.entered_at = ctx.now_ms;
            self.currency_unavailable = None;
            self.candidate_unread = None;
            self.season_unread = None;
            if page != PageId::SeasonList {
                self.season_bypass = false;
            }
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
            PageId::CodexSynthesis if !zero && self.blocks_generic_modal() => idle(),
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
        if !cfg.enabled || !cfg.zero_chapter || cfg.allow_god || cfg.target == CodexTarget::Existing
        {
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

    fn zero(&mut self, ctx: &RuleContext, cfg: &CodexConfig, ev: &CodexEvidence) -> RewardPlan {
        if cfg.regular_element > 5
            || matches!(cfg.target,CodexTarget::Map(id) if cfg.map(id).is_none())
            || matches!(cfg.target,CodexTarget::Remembered{element:Some(element)} if element>5)
        {
            return hold();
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
        let Some(slot) = target else {
            return idle();
        };
        if slot >= 3 {
            return hold();
        }
        if self.replacement.is_some() && self.replacement_slot(cfg) != Some(slot) {
            return hold();
        }
        let selected = ev.selected_slot;
        if let Some(active) = self.slot.filter(|s| s.slot == slot) {
            let age = ctx.now_ms.saturating_sub(active.at);
            if age < 1000 || ctx.frame.sequence == active.sequence {
                return idle();
            }
            if selected != Some(slot) {
                if age < 3000 || active.retries >= 1 || cfg.debug && selected.is_none() {
                    return idle();
                }
                return self.select_slot(ctx, slot, active.retries + 1);
            }
        } else if override_slot.is_some() {
            if selected != Some(slot) {
                if selected.is_none() && ctx.now_ms.saturating_sub(self.entered_at) < 3000 {
                    return idle();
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
            return self.select_slot(ctx, slot, 0);
        } else {
            self.slot = Some(SlotSelection {
                slot,
                at: ctx.now_ms,
                sequence: ctx.frame.sequence,
                retries: 0,
            });
            return idle();
        }
        self.verified_slot = Some(slot);
        let enter = || {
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
            let DetailsMatch { conflict, .. } = details_match(ev.slot_details, store.details);
            if ev.slot_enter_ready == Some(true) && !conflict {
                self.prepared_slot = Some(slot);
                self.payment = None;
                self.store = None;
                self.replacement = None;
                return enter();
            }
            if ev.slot_empty != Some(true) {
                return idle();
            }
            return hold();
        }
        let empty = ev.slot_empty == Some(true);
        if self.prepared_slot == Some(slot) && self.replacement.is_none() {
            if ev.slot_enter_ready == Some(true) {
                return enter();
            }
            if !empty {
                return idle();
            }
        }
        let d = ev.slot_details;
        let wanted = match cfg.target {
            CodexTarget::Existing => CodexDetails::default(),
            CodexTarget::Map(id) => CodexDetails {
                map: Some(id),
                element: Some(
                    cfg.map(id)
                        .and_then(|map| map.fixed_element)
                        .unwrap_or(cfg.regular_element),
                ),
            },
            CodexTarget::Remembered { element } => CodexDetails { map: None, element },
        };
        if !empty && (d.map.is_none() || wanted.element.is_some() && d.element.is_none()) {
            return idle();
        }
        let matching = !empty && !details_match(d, wanted).conflict;
        if matching && self.replacement.is_none() {
            return if ev.slot_enter_ready == Some(true) {
                enter()
            } else {
                idle()
            };
        }
        if cfg.target == CodexTarget::Existing {
            return if empty { hold() } else { idle() };
        }
        if empty {
            return tap(
                ActionTag::CodexOpen,
                LogicalPoint::new(1065, 650),
                Completion::Page(PageId::CodexSynthesis),
            );
        }
        if matches!(cfg.target, CodexTarget::Remembered { element: Some(_) }) {
            let map = d.map.and_then(|id| cfg.map(id));
            let Some(map) = map else {
                return idle();
            };
            if map.fixed_element.is_some() {
                return hold();
            }
            self.remembered_map = d.map;
        }
        if self.replacement.is_some() && ev.slot_enter_ready != Some(true) {
            return idle();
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
            CodexTarget::Existing => return hold(),
            CodexTarget::Map(id) => {
                let Some(map) = cfg.map(id) else {
                    return hold();
                };
                (
                    Some(id),
                    Some(map.fixed_element.unwrap_or(cfg.regular_element)),
                )
            }
            CodexTarget::Remembered { element } => (self.remembered_map, element),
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
            if !cfg.codex_exclusions.is_empty()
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
            if selected.fallback
                && !free
                && card
                    .affixes
                    .as_ref()
                    .is_some_and(|read| read.hits(&cfg.codex_exclusions).next().is_some())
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
                return select_candidate(selected.index, free, cfg.locale);
            }
            if selected.fallback && free && card.storage == StorageClass::GodNoStorage {
                selected.god = true;
            }
            if selected.god
                && !cfg.allow_god
                && selected.provisional_slot.is_none()
                && !selected.fallback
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
        let fallback_due = !cfg.debug && ctx.now_ms.saturating_sub(self.entered_at) >= 10_000;
        if !cfg.debug && free && self.expired == Some(ActionTag::RewardCodexProvisional) {
            return self.choose_fallback(ctx, cfg, ev, [CandidateBase::Unread; 3], true, tx);
        }
        let replacement = self.replacement_slot(cfg);
        let expected = if free && cfg.filter_free_map {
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
            classify(
                card,
                cfg,
                if free { None } else { self.payment },
                expected,
                free,
            )
        });
        if !cfg.debug && self.expired == Some(ActionTag::CodexReroll) {
            return self.choose_fallback(ctx, cfg, ev, bases, false, tx);
        }
        if !cfg.codex_exclusions.is_empty() {
            let cards = std::array::from_fn(|index| {
                let card = &ev.candidates[index];
                AffixCard {
                    signature: card.signature,
                    affixes: card.affixes.as_ref(),
                    base: bases[index],
                    ordinary: card.storage == StorageClass::Ordinary,
                    no_storage: card.storage == StorageClass::GodNoStorage,
                }
            });
            match self.affixes.scan(
                cards,
                &cfg.codex_exclusions,
                ScanContext {
                    now: ctx.now_ms,
                    sequence: ctx.frame.sequence,
                    free,
                    debug: cfg.debug,
                    provisional_god: replacement.is_some(),
                },
            ) {
                ScanStep::Wait => {
                    self.rejected = None;
                    return if fallback_due {
                        self.choose_fallback(ctx, cfg, ev, bases, free, tx)
                    } else {
                        idle()
                    };
                }
                ScanStep::Hold => {
                    self.rejected = None;
                    return if cfg.debug {
                        hold()
                    } else {
                        self.choose_fallback(ctx, cfg, ev, bases, free, tx)
                    };
                }
                ScanStep::Scroll(index) => {
                    self.rejected = None;
                    if fallback_due {
                        return self.choose_fallback(ctx, cfg, ev, bases, free, tx);
                    }
                    return swipe(ActionTag::Scroll, 238 + 400 * index as u16, 552, 339, 470);
                }
                ScanStep::Choose { index, fallback } => {
                    self.rejected = None;
                    let slot = if free && fallback { replacement } else { None };
                    return self.choose_candidate(ctx, cfg, ev, index, free, slot);
                }
                ScanStep::Rejected => {}
            }
        } else if free {
            if cfg.filter_free_map {
                if let Some(index) = (0..3).find(|index| bases[*index] == CandidateBase::Eligible) {
                    return self.choose_candidate(ctx, cfg, ev, index, true, None);
                }
                if bases.iter().all(|base| *base == CandidateBase::NoStorage) {
                    if let Some(slot) = replacement {
                        return self.choose_candidate(ctx, cfg, ev, 1, true, Some(slot));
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
            if !cfg.allow_god && bases[1] == CandidateBase::NoStorage {
                if let Some(index) = [0, 2]
                    .into_iter()
                    .find(|index| bases[*index] == CandidateBase::Eligible)
                {
                    return self.choose_candidate(ctx, cfg, ev, index, true, None);
                }
                if bases.iter().all(|base| *base == CandidateBase::NoStorage) {
                    if let Some(slot) = replacement {
                        return self.choose_candidate(ctx, cfg, ev, 1, true, Some(slot));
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
            return self.choose_candidate(ctx, cfg, ev, 1, true, None);
        } else if let Some(index) = ORDER
            .into_iter()
            .find(|index| bases[*index] == CandidateBase::Eligible)
        {
            self.rejected = None;
            self.candidate_unread = None;
            return self.choose_candidate(ctx, cfg, ev, index, false, None);
        } else if bases.contains(&CandidateBase::Unread) {
            self.rejected = None;
            let since = *self.candidate_unread.get_or_insert(ctx.now_ms);
            return if !cfg.debug && ctx.now_ms.saturating_sub(since) >= 2500 {
                self.choose_fallback(ctx, cfg, ev, bases, false, tx)
            } else {
                idle()
            };
        }
        self.reroll_rejected(ctx, cfg, ev, tx)
    }

    fn choose_candidate(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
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
        select_candidate(index, free, cfg.locale)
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
        let excluded = |index: usize| {
            let card = &ev.candidates[index];
            self.affixes.excluded_on_candidate(index, card.signature)
                || card
                    .affixes
                    .as_ref()
                    .is_some_and(|read| read.hits(&cfg.codex_exclusions).next().is_some())
        };
        let index = if free {
            ORDER
                .into_iter()
                .min_by_key(|&index| match ev.candidates[index].storage {
                    StorageClass::Ordinary if !excluded(index) => 0,
                    StorageClass::Ordinary => 1,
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
                    ) && !excluded(index)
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
        let plan = self.choose_candidate(ctx, cfg, ev, index, free, None);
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
            let loaded =
                ev.candidates.iter().any(|card| {
                    classify(card, cfg, payment, None, false) == CandidateBase::Eligible
                }) || ev
                    .candidates
                    .iter()
                    .all(|card| card.storage != StorageClass::Unread);
            let result = observation.follow(
                ctx,
                ev.candidate_batch.filter(|_| loaded),
                (!cfg.debug).then_some(6000),
            );
            if result == Fresh::Stable {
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
        if !cfg.debug && self.expired.is_some() && ev.modal.is_some() {
            return Some(back());
        }
        match ev.modal {
            Some(CodexModal::Observation) => {
                if !cfg.enabled
                    || self.season.is_some()
                        && (cfg.zero_chapter
                            || cfg.locale == CodexLocale::Traditional
                            || cfg.season_exclusions.is_empty())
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
                        if tx.is_none() || ctx.now_ms.saturating_sub(obs.at) >= 6000 {
                            if cfg.debug {
                                hold()
                            } else {
                                self.expire_transaction(tag);
                                back()
                            }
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
                    cfg.allow_god || !cfg.debug && self.store.is_some_and(|store| store.free)
                };
                if !authorized {
                    return Some(hold());
                }
                let Some(store) = self.store.as_mut().filter(|store| store.god) else {
                    return Some(hold());
                };
                if store.god_confirmed {
                    if cfg.debug || ctx.now_ms.saturating_sub(store.at) < 3000 {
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
                store.god_confirmed = true;
                store.at = ctx.now_ms;
                let tag = if store.free && self.replacement.is_some() {
                    ActionTag::RewardCodexProvisional
                } else {
                    ActionTag::CodexGodConfirm
                };
                return Some(transaction(
                    tag,
                    GOD_CONFIRM,
                    tx,
                    if store.free { FREE_RETURN } else { PAID_RETURN },
                    None,
                    None,
                ));
            }
            None => {}
        }
        if let Some(store) = self.store.filter(|store| store.free)
            && self
                .replacement
                .is_some_and(|replacement| replacement.phase == ReplacementPhase::Claim)
        {
            return Some(if ctx.now_ms.saturating_sub(store.at) >= 3000 {
                if cfg.debug {
                    hold()
                } else {
                    self.expire_transaction(ActionTag::RewardCodexProvisional);
                    back()
                }
            } else {
                idle()
            });
        }
        self.blocks_generic_modal().then(hold)
    }

    fn season(
        &mut self,
        ctx: &RuleContext,
        cfg: &CodexConfig,
        ev: &CodexEvidence,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        if !cfg.debug && self.season_bypass {
            return None;
        }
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
                        return None;
                    }
                    Fresh::Wait => idle(),
                },
            );
        }
        if !cfg.enabled
            || cfg.zero_chapter
            || cfg.locale == CodexLocale::Traditional
            || cfg.season_exclusions.is_empty()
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
        if ev
            .season_affixes
            .as_ref()
            .is_some_and(|read| read.hits(&cfg.season_exclusions).next().is_some())
        {
            let Some(fingerprint) = ev
                .season_fingerprint
                .filter(|_| ev.season_refresh_ready == Some(true))
            else {
                return self.unread_season(ctx, cfg);
            };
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
        if ev
            .season_affixes
            .as_ref()
            .is_none_or(|read| !read.bottom_clear || read.has_unread(&cfg.season_exclusions, false))
        {
            return self.unread_season(ctx, cfg);
        }
        self.season_unread = None;
        None
    }

    fn unread_season(&mut self, ctx: &RuleContext, cfg: &CodexConfig) -> Option<RewardPlan> {
        let start = *self.season_unread.get_or_insert(ctx.now_ms);
        if ctx.now_ms.saturating_sub(start) < 5500 {
            Some(idle())
        } else if cfg.debug {
            Some(hold())
        } else {
            self.season_bypass = true;
            None
        }
    }
}

fn select_candidate(index: usize, free: bool, locale: CodexLocale) -> RewardPlan {
    let x = 238 + 400 * index as u16;
    let point = if free && locale == CodexLocale::Traditional {
        LogicalPoint::new([292, 570, 1038][index], 480)
    } else {
        LogicalPoint::new(x, if free { 209 } else { 536 })
    };
    tap(ActionTag::CodexRewardSelect, point, Completion::SamePage)
}

fn classify(
    card: &CodexCandidate,
    cfg: &CodexConfig,
    payment: Option<PaidCodex>,
    expected: Option<CodexDetails>,
    free: bool,
) -> CandidateBase {
    if let Some(remembered) = payment.filter(|payment| payment.remembered)
        && card
            .details
            .element
            .zip(remembered.details.element)
            .is_some_and(|(actual, expected)| actual != expected)
    {
        return CandidateBase::Rejected;
    }
    if card.storage == StorageClass::Unread {
        return CandidateBase::Unread;
    }
    if free && card.storage == StorageClass::GodNoStorage {
        return CandidateBase::NoStorage;
    }
    if !free {
        return if (card.storage == StorageClass::GodNoStorage) == cfg.allow_god {
            CandidateBase::Eligible
        } else if card.storage == StorageClass::GodNoStorage {
            CandidateBase::NoStorage
        } else {
            CandidateBase::Rejected
        };
    }
    if let Some(expected) = expected {
        let mut details = card.details;
        if details.element.is_none() {
            details.element = details
                .map
                .and_then(|id| cfg.map(id))
                .and_then(|map| map.fixed_element);
        }
        let matched = details_match(details, expected);
        if matched.unread {
            return CandidateBase::Unread;
        }
        if matched.conflict {
            return CandidateBase::Rejected;
        }
    }
    CandidateBase::Eligible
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
