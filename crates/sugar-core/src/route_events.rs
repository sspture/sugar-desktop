//! Event selection policy and continuation state for confirmed route boards.
use crate::opening_neutral::NeutralRarity;
use crate::reward_flow::{RewardPlan, RewardProof, TreasuryLayout, TreasuryWitness};
use crate::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, EngineStep, FrameSnapshot, GoalName,
    InputCommand, LogicalPoint, PageId, PageVisit, PauseReason, Recovery, RuleContext,
    RuleDecision,
};
use std::collections::BTreeMap;

const CENTERS: [&[u16]; 3] = [&[640], &[472, 807], &[305, 640, 975]];
const FIXED_POINTS: [[u16; 3]; 3] = [[723, 0, 0], [388, 890, 0], [388, 723, 890]];
const OPENING_STAGES: &[&str] = &[
    "uk_sys_s01_01",
    "uk_sys_s02_01",
    "uk_sys_s02_01a",
    "uk_sys_s03_01",
    "uk_sys_s04_01",
];

macro_rules! event_id {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Hash)]
        pub struct $name(pub String);

        impl From<&str> for $name {
            fn from(value: &str) -> Self { Self(value.to_owned()) }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self { Self(value) }
        }

        impl $name {
            pub fn as_str(&self) -> &str { &self.0 }
        }
    )+};
}

event_id!(EventId, EventStageId, EventOptionId);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OpeningPolicy {
    #[default]
    Auto,
    First,
    RemoveTwo,
    NeutralCard,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EventIdentity {
    #[default]
    Pending,
    Unknown,
    Ambiguous,
    Verified,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EventTitle {
    #[default]
    Unread,
    Collapsed,
    OcrAttempted,
    Verified,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SelectionProof {
    #[default]
    Unread,
    SameBoard,
    Selected,
    ChangedBoard,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RewardKind {
    Copy,
    Remove,
    Credits,
    Flash,
    Reflash,
    Equipment,
    Engraving,
    Leave,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EventRewards {
    pub kinds: Vec<RewardKind>,
    pub equipment: Vec<GoalName>,
    pub remove: u16,
    pub copy: u16,
    pub credits: u32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EventOption {
    pub key: EventOptionId,
    pub label: Option<String>,
    pub target: Option<LogicalPoint>,
    pub available: Option<bool>,
    pub opening_remove_two: bool,
    pub removes_now: bool,
    pub repeats: bool,
    pub risk: u8,
    pub direct: EventRewards,
    pub downstream: EventRewards,
    pub next_stages: Vec<EventStageId>,
    pub card_priority: Option<(usize, bool)>,
    pub automatic_cards: Vec<GoalName>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EventConfig {
    pub enabled: bool,
    pub debug: bool,
    pub collecting: bool,
    pub declare_battle: bool,
    pub opening_policy: OpeningPolicy,
    pub smart: bool,
    pub remove_remaining: u16,
    pub copy_remaining: u16,
    pub prefer_engraving: bool,
    pub preferred: BTreeMap<EventStageId, Vec<EventOptionId>>,
    pub reward_order: Option<Vec<RewardKind>>,
    // Ranks are keyed by the canonical equipment name from the goal ledger.
    pub equipment_targets: BTreeMap<GoalName, (u8, usize)>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FallbackPanel {
    pub available: bool,
    pub safe_exit: bool,
    pub title: Option<BoardFingerprint>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EventTextReview {
    pub title: Option<String>,
    pub options: Vec<Option<String>>,
    pub issue: Option<EventReviewIssue>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EventPanelSafety {
    #[default]
    Unread,
    Ordinary,
    Exit,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EventPanelRead {
    pub lines: Vec<String>,
    pub safety: EventPanelSafety,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventCandidate {
    pub stage: EventStageId,
    pub options: Vec<EventOption>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventReviewIssue {
    IncompleteOptions,
    UnknownOrder,
    AmbiguousOrder,
    ContradictingOrder,
    UnverifiedBody,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EventEvidence {
    pub escaping: bool,
    pub can_declare_battle: Option<bool>,
    pub tunnel_record_ready: bool,
    pub other_transaction_pending: bool,
    pub messenger: bool,
    pub neutral_opening: Option<NeutralRarity>,
    pub needs_waypoint: bool,
    pub waypoint_active: bool,
    pub identity: EventIdentity,
    pub name: Option<String>,
    pub text_review: Option<EventTextReview>,
    /// Unbound OCR boards require independent evidence for the specific slot clicked.
    pub require_verified_options: bool,
    pub panel_text: Vec<EventPanelRead>,
    pub panel_boards: Vec<Option<BoardFingerprint>>,
    pub catalog_candidates: Vec<EventCandidate>,
    pub reveal_title_before_choice: bool,
    pub event_id: Option<EventId>,
    pub stage: Option<EventStageId>,
    pub board: Option<BoardFingerprint>,
    pub route_preference_applies: bool,
    pub options: Vec<EventOption>,
    // Ordinals are one-based, in physical order on the verified layout.
    pub fixed: Option<usize>,
    pub verified_fixed_choice: Option<usize>,
    pub title_preset: Option<usize>,
    pub title: EventTitle,
    pub title_folded: bool,
    pub option_variant: bool,
    pub selected: SelectionProof,
    pub selected_ordinal: Option<usize>,
    pub partial: bool,
    pub configured_followup: bool,
    pub seasonal: Vec<usize>,
    pub blocked: Vec<usize>,
    pub outside: Vec<usize>,
    /// Independently read option panels in display order, for the formal recognition fallback.
    pub fallback_panels: Vec<FallbackPanel>,
    pub treasury: Option<TreasuryWitness>,
}

impl EventEvidence {
    fn panel_safety(&self, ordinal: usize) -> EventPanelSafety {
        self.panel_text
            .get(ordinal - 1)
            .map_or(EventPanelSafety::Unread, |panel| panel.safety)
    }

    fn observed_title(&self) -> Option<&str> {
        self.text_review
            .as_ref()
            .and_then(|review| review.title.as_deref())
            .or_else(|| {
                (self.identity == EventIdentity::Verified || self.verified_fixed_choice.is_some())
                    .then_some(self.name.as_deref())
                    .flatten()
            })
    }

    fn observed_options(&self) -> &[Option<String>] {
        self.text_review
            .as_ref()
            .map_or(&[], |review| review.options.as_slice())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventDecision {
    pub identity: EventIdentity,
    pub title: EventTitle,
    pub name: Option<String>,
    pub choice: Option<EventDecisionChoice>,
    pub text_review: Option<EventTextReview>,
    pub fallback_ocr_lines: Option<Vec<Vec<String>>>,
    /// Available options independently verified as exits, when only such exits are allowed.
    pub safe_exits: Option<usize>,
    pub recovery_reason: Option<&'static str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventDecisionChoice {
    pub ordinal: usize,
    pub label: Option<String>,
    pub confirming: bool,
    pub fallback: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EventRemoval {
    pub required: Option<u8>,
    pub entered: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventChain {
    pub stage: EventStageId,
    pub option: EventOptionId,
    pub expected: Vec<EventStageId>,
    pub confirmed_sequence: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SelectionKind {
    Fixed,
    VerifiedFixed,
    Catalog,
    OpeningGlyph,
    OpeningNeutral,
    Preset,
    Fallback(FallbackPanel),
    TextChoice,
}

#[derive(Clone, Debug)]
struct Selection {
    layout: usize,
    ordinal: usize,
    event_id: Option<EventId>,
    stage: Option<EventStageId>,
    board: Option<BoardFingerprint>,
    source_visit: PageVisit,
    option: EventOption,
    kind: SelectionKind,
    titles: Vec<Option<BoardFingerprint>>,
    panel_boards: Vec<Option<BoardFingerprint>>,
    panel_lines: Vec<Vec<String>>,
    read_title: Option<String>,
    read_options: Vec<Option<String>>,
    required: Option<u8>,
    selection_x: u16,
    sequence: u64,
    at_ms: u64,
    retried: bool,
    confirmation: Option<(u64, u64)>,
}

#[derive(Clone, Debug)]
struct DialogueReturn {
    layout: usize,
    ordinal: usize,
    titles: Vec<Option<BoardFingerprint>>,
    rejected: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
struct TreasuryRound {
    visit: Option<PageVisit>,
    attempts: [u8; 3],
    unread_since: Option<u64>,
    reward_verified: bool,
}

#[derive(Clone, Debug)]
struct EventHeading {
    layout: u16,
    board: Option<BoardFingerprint>,
    title: Option<String>,
    options: Vec<Option<String>>,
}

impl EventHeading {
    fn matches(&self, layout: u16, view: &EventEvidence) -> bool {
        self.layout == layout
            && !evidence_conflicts(self.board, view.board)
            && view.selected != SelectionProof::ChangedBoard
            && !evidence_conflicts(self.title.as_deref(), view.observed_title())
            && !option_names_conflict(&self.options, view.observed_options())
    }
}

fn evidence_conflicts<T: Eq>(before: Option<T>, after: Option<T>) -> bool {
    before
        .zip(after)
        .is_some_and(|(before, after)| before != after)
}

fn option_names_conflict(before: &[Option<String>], after: &[Option<String>]) -> bool {
    before
        .iter()
        .zip(after)
        .any(|(before, after)| evidence_conflicts(before.as_deref(), after.as_deref()))
}

#[derive(Clone, Debug, Default)]
pub struct RouteEvents {
    visit: Option<PageVisit>,
    began_ms: u64,
    selected: Option<Selection>,
    chain: Option<EventChain>,
    removal: Option<EventRemoval>,
    rejected: Vec<usize>,
    rejected_id: Option<EventId>,
    heading: Option<EventHeading>,
    title_revealed: bool,
    title_preset_failed: bool,
    title_attempts: Vec<(u64, u64)>,
    unread_opening_sequence: Option<u64>,
    titleless_wait: Option<(usize, u64, u64)>,
    fallback_reprobed: bool,
    tunnel_record_sent: bool,
    dialogue: Option<DialogueReturn>,
    treasury: TreasuryRound,
    waypoint: Option<(PageVisit, bool)>,
    confirmed_taboo_copy: bool,
    automatic_cards: Vec<GoalName>,
    opening_neutral: Option<NeutralTransition>,
    review_retry: Option<ReviewRetry>,
}

#[derive(Clone, Debug)]
struct ReviewRetry {
    started: u64,
    last: Option<(u64, u64)>,
    retries: u8,
    reason: &'static str,
    back_requested: bool,
}

const REVIEW_LIMIT_MS: u64 = 4_500;
const REVIEW_INTERVAL_MS: u64 = 500;
const REVIEW_RETRIES: u8 = 3;
const REVIEW_BACK_MS: u64 = 12_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NeutralTransition {
    Offer,
    Restart,
}

impl RouteEvents {
    pub(crate) fn decision(
        &self,
        frame: FrameSnapshot,
        view: &EventEvidence,
        step: &EngineStep,
    ) -> Option<EventDecision> {
        if frame.page != PageId::Event || !frame.is_complete() {
            return None;
        }
        let verified =
            view.identity == EventIdentity::Verified || view.verified_fixed_choice.is_some();
        let heading = frame
            .subtype
            .and_then(|layout| self.remembered_title(layout, view));
        let name = view.observed_title().or(heading);
        let raised_on_same_board = self.selected.as_ref().is_some_and(|selection| {
            selection.raised_on(view)
                && selection.matches_visible_board(selection.source_visit, view, true)
        });
        let mut review = view.text_review.clone();
        if let (Some(name), Some(review)) = (name, &mut review) {
            review.title.get_or_insert_with(|| name.to_owned());
            if raised_on_same_board
                && matches!(
                    review.issue,
                    Some(EventReviewIssue::IncompleteOptions | EventReviewIssue::UnknownOrder)
                )
            {
                review.issue = None;
            }
        }
        let choice = self.selected.as_ref().and_then(|selection| {
            let selecting = matches!(step, EngineStep::Act(intent)
                if matches!(intent.action, ActionTag::EventChoice | ActionTag::EventFallbackConfirm));
            let issued_now = selecting && (selection.sequence == frame.sequence
                || selection.confirmation.is_some_and(|(sequence, _)| sequence == frame.sequence));
            let still_visible = (selecting || matches!(step, EngineStep::Wait(_)))
                && (selection.board.is_some() && selection.board == view.board || raised_on_same_board)
                && !view.partial && view.selected != SelectionProof::ChangedBoard;
            (issued_now || still_visible).then(|| EventDecisionChoice {
                ordinal: selection.ordinal,
                label: verified.then(|| selection.option.label.clone()).flatten().or_else(|| {
                    selection.read_options.get(selection.ordinal - 1).cloned().flatten()
                }),
                confirming: selection.confirmation.is_some(),
                fallback: matches!(selection.kind, SelectionKind::Fallback(_) | SelectionKind::TextChoice),
            })
        });
        let fallback_ocr_lines = choice.as_ref().filter(|choice| choice.fallback).map(|_| {
            view.panel_text
                .iter()
                .map(|panel| panel.lines.clone())
                .collect()
        });
        Some(EventDecision {
            identity: view.identity,
            title: if name.is_some() {
                EventTitle::Verified
            } else {
                view.title
            },
            name: name.map(str::to_owned),
            choice,
            text_review: review,
            fallback_ocr_lines,
            recovery_reason: self
                .review_retry
                .as_ref()
                .filter(|_| !raised_on_same_board)
                .map(|retry| retry.reason),
            safe_exits: (!verified
                && view.require_verified_options
                && !view.fallback_panels.is_empty())
            .then(|| {
                view.fallback_panels
                    .iter()
                    .filter(|panel| panel.available && panel.safe_exit)
                    .count()
            }),
        })
    }

    pub(crate) fn take_opening_neutral(&mut self) -> Option<NeutralTransition> {
        self.opening_neutral.take()
    }

    pub(crate) fn automatically_granted(&self, name: &GoalName) -> bool {
        self.automatic_cards.contains(name)
    }
    pub(crate) fn take_waypoint(&mut self) -> Option<(PageVisit, bool)> {
        self.waypoint.take()
    }

    pub(crate) fn confirmed_taboo_copy(&self) -> bool {
        self.confirmed_taboo_copy
    }

    pub fn selection_active(&self) -> bool {
        self.selected.is_some()
    }

    pub fn chain(&self) -> Option<&EventChain> {
        self.chain.as_ref()
    }

    pub fn removal(&self) -> Option<EventRemoval> {
        self.removal
    }

    pub fn clear_removal(&mut self) {
        self.removal = None;
    }

    pub fn forget_visit(&mut self) {
        *self = Self::default();
    }

    pub fn decide_treasury(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        tx: Option<crate::TransactionId>,
    ) -> Option<RewardPlan> {
        if !cfg.enabled
            || view.escaping
            || ctx.frame.page != PageId::Event
            || !ctx.frame.is_complete()
        {
            return None;
        }
        let witness = view.treasury?;
        if self.treasury.visit != Some(ctx.visit) {
            self.treasury = TreasuryRound {
                visit: Some(ctx.visit),
                ..TreasuryRound::default()
            };
        }
        let positions: [[u16; 2]; 3] = match witness.layout {
            TreasuryLayout::Live => [[670, 355], [874, 273], [1024, 344]],
            TreasuryLayout::Legacy => [[669, 307], [824, 342], [1024, 311]],
        };
        let mut exhausted = false;
        for (slot, (visible, point)) in witness.visible.into_iter().zip(positions).enumerate() {
            if visible != Some(true) {
                continue;
            }
            if self.treasury.attempts[slot] >= 2 {
                exhausted = true;
                continue;
            }
            if view.other_transaction_pending || self.selected.is_some() {
                return Some(RewardPlan::plain(RuleDecision::Idle));
            }
            let Some(id) = tx else {
                return Some(RewardPlan::plain(RuleDecision::Hold(
                    PauseReason::CounterExhausted,
                )));
            };
            self.treasury.attempts[slot] += 1;
            self.treasury.unread_since = None;
            let spec = ActionSpec::transaction(ActionTag::TreasuryPickup, point, id)
                .expect("fixed treasury action");
            return Some(RewardPlan::tracked(
                spec,
                None,
                RewardProof::Treasury { slot: slot as u8 },
            ));
        }
        if exhausted {
            return Some(RewardPlan::plain(self.guard(
                ctx,
                cfg,
                view,
                "宝库领取仍未核实",
            )));
        }
        if witness.visible.iter().any(Option::is_none) {
            let start = *self.treasury.unread_since.get_or_insert(ctx.now_ms);
            return Some(RewardPlan::plain(
                if ctx.now_ms.saturating_sub(start) >= 2500 {
                    self.guard(ctx, cfg, view, "宝库选项未读全")
                } else {
                    RuleDecision::Idle
                },
            ));
        }
        self.treasury.unread_since = None;
        None
    }

    pub fn acknowledge_treasury(&mut self, frame: FrameSnapshot) {
        self.treasury.reward_verified = true;
        self.treasury_following(frame);
    }

    fn treasury_following(&mut self, frame: FrameSnapshot) {
        if !self.treasury.reward_verified || frame.is_interrupt() || frame.page == PageId::Event {
            return;
        }
        match frame.page {
            PageId::EquipmentRecipient if frame.subtype.unwrap_or(0) == 0 => {
                if self.removal.is_some_and(|removal| !removal.entered) {
                    self.removal = None;
                }
            }
            PageId::Removal if self.removal.is_none() => {
                self.removal = Some(EventRemoval {
                    required: None,
                    entered: true,
                });
            }
            _ => {}
        }
        self.treasury.reward_verified = false;
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
    ) -> RuleDecision {
        if !ctx.frame.is_complete() {
            return RuleDecision::Idle;
        }
        self.observe_transition(ctx, view);
        if ctx.frame.page != PageId::Event {
            return RuleDecision::Idle;
        }
        let Some(layout) = ctx
            .frame
            .subtype
            .filter(|n| (1..=3).contains(n))
            .map(usize::from)
        else {
            return self.guard(ctx, cfg, view, "事件选项数量未核实");
        };
        if self.visit != Some(ctx.visit) && self.selected.is_none() {
            self.new_visit(ctx);
        }
        if cfg.enabled && view.escaping {
            return escape();
        }
        if let Some(action) = self.return_from_dialogue(ctx, cfg, view, layout) {
            return action;
        }
        if view.tunnel_record_ready {
            if self.tunnel_record_sent
                || self.selected.is_some()
                || self.removal.is_some()
                || view.other_transaction_pending
            {
                return RuleDecision::Idle;
            }
            self.tunnel_record_sent = true;
            return offer(
                ActionTag::TunnelRecord,
                LogicalPoint::new(608, 365),
                Completion::Advanced,
            );
        }
        if self.selected.is_some() {
            return self.continue_selection(ctx, cfg, view, layout);
        }
        if let Some(ordinal) = view.verified_fixed_choice {
            return if view.other_transaction_pending || ctx.has_suspended {
                RuleDecision::Idle
            } else if !view.partial
                && ordinal
                    .checked_sub(1)
                    .and_then(|index| view.options.get(index))
                    .is_some_and(|option| option.available == Some(true))
                && !self.rejected.contains(&ordinal)
            {
                self.review_retry = None;
                self.select(
                    ctx,
                    view,
                    layout,
                    ordinal,
                    SelectionKind::VerifiedFixed,
                    None,
                )
            } else {
                self.guard(ctx, cfg, view, "固定事件选项未核实推进")
            };
        }
        if !cfg.enabled {
            let ordinal = view.fixed.unwrap_or(if layout == 3 { 2 } else { 1 });
            return self.fixed(ctx, view, layout, ordinal);
        }
        let opening_stage = view
            .stage
            .as_ref()
            .is_some_and(|stage| OPENING_STAGES.contains(&stage.as_str()));
        let neutral = view.neutral_opening.filter(|_| !cfg.collecting);
        if let Some(rarity) = neutral {
            if opening_stage && view.identity == EventIdentity::Verified && !view.partial {
                if view.options.len() != layout
                    || view.options.iter().any(|option| option.available.is_none())
                {
                    return self.guard(ctx, cfg, view, "开局中立卡事件选项未读全");
                }
                let option = view.options.iter().enumerate().find(|(i, option)| {
                    option.available == Some(true)
                        && !self.rejected.contains(&(i + 1))
                        && matches!(
                            (rarity, option.key.as_str()),
                            (NeutralRarity::Rare, "uk_sys_s02_01a_s5")
                                | (
                                    NeutralRarity::Legend,
                                    "uk_sys_s02_01a_s9" | "uk_sys_s02_01a_s10"
                                )
                        )
                });
                return if let Some((index, _)) = option {
                    self.select(
                        ctx,
                        view,
                        layout,
                        index + 1,
                        SelectionKind::OpeningNeutral,
                        None,
                    )
                } else if view.other_transaction_pending {
                    RuleDecision::Idle
                } else {
                    self.opening_neutral = Some(NeutralTransition::Restart);
                    escape()
                };
            }
            if view.messenger
                && (view.identity != EventIdentity::Verified
                    || view.stage.is_none()
                    || view.partial)
            {
                return self.guard(ctx, cfg, view, "开局中立卡事件未核实");
            }
        }
        if cfg.declare_battle && !(neutral.is_some() && view.messenger) {
            match view.can_declare_battle {
                None => return RuleDecision::Idle,
                Some(true) => {
                    return offer(
                        ActionTag::EventChoice,
                        LogicalPoint::new(1185, 599),
                        Completion::Departed,
                    );
                }
                Some(false) => {}
            }
        }
        if let Some(ordinal) = view.fixed {
            return self.fixed(ctx, view, layout, ordinal);
        }
        if layout == 1
            && view.identity == EventIdentity::Verified
            && self.chain.as_ref().is_some_and(|chain| {
                chain.expected.len() == 1
                    && view.stage.as_ref() == chain.expected.first()
                    && view.stage.as_ref() != Some(&chain.stage)
                    && ctx.frame.sequence > chain.confirmed_sequence
                    && view.options.len() == 1
                    && view.options[0].next_stages.is_empty()
            })
        {
            return self.fixed(ctx, view, layout, 1);
        }
        let opening = !cfg.collecting
            && matches!(
                cfg.opening_policy,
                OpeningPolicy::First | OpeningPolicy::RemoveTwo
            )
            && view.messenger;
        if opening && (!view.require_verified_options || view.identity == EventIdentity::Verified) {
            match cfg.opening_policy {
                OpeningPolicy::First
                    if view
                        .options
                        .first()
                        .and_then(|option| option.available)
                        .is_none() =>
                {
                    return RuleDecision::Idle;
                }
                OpeningPolicy::First
                    if view
                        .options
                        .first()
                        .is_some_and(|o| o.available == Some(true)) =>
                {
                    return self.select(ctx, view, layout, 1, SelectionKind::OpeningGlyph, None);
                }
                OpeningPolicy::RemoveTwo if layout == 3 => {
                    if let Some(ordinal) = view
                        .options
                        .iter()
                        .take(3)
                        .position(|o| o.opening_remove_two && o.available == Some(true))
                    {
                        return self.select(
                            ctx,
                            view,
                            layout,
                            ordinal + 1,
                            SelectionKind::OpeningGlyph,
                            Some(2),
                        );
                    }
                }
                _ => {}
            }
        }
        let remove_two = opening && cfg.opening_policy == OpeningPolicy::RemoveTwo;
        if layout == 1
            && view.identity != EventIdentity::Verified
            && view.require_verified_options
            && !view.panel_boards.is_empty()
            && view.fallback_panels.len() == 1
            && !remove_two
            && !cfg.debug
            && !view.partial
            && !view.other_transaction_pending
            && !ctx.has_suspended
            && (view.panel_safety(1) != EventPanelSafety::Unread
                || view.fallback_panels[0].safe_exit)
            && Self::safe_fallback(view, layout, &self.rejected) == Some(1)
        {
            return self.select(ctx, view, layout, 1, SelectionKind::TextChoice, None);
        }
        if !(neutral.is_some() && view.messenger)
            && (!view.require_verified_options || view.identity == EventIdentity::Verified)
            && !self.title_preset_failed
            && !remove_two
            && let Some(ordinal) = view.title_preset
        {
            return self.select(ctx, view, layout, ordinal, SelectionKind::Preset, None);
        }
        if view.identity != EventIdentity::Verified {
            if remove_two {
                return self.unread_opening(ctx, cfg, view);
            }
            if view.identity == EventIdentity::Pending {
                return if cfg.debug {
                    RuleDecision::Idle
                } else {
                    self.guard(ctx, cfg, view, "事件正文或选项暂未读全")
                };
            }
        }
        let has_binding = view.stage.is_some();
        if (view.identity != EventIdentity::Verified
            || view.reveal_title_before_choice
            || (!cfg.preferred.is_empty() && !has_binding))
            && let Some(action) = self.title(ctx, view)
        {
            return action;
        }
        if (view.configured_followup && !has_binding)
            || (view.needs_waypoint && !view.waypoint_active)
        {
            let reason = if !has_binding && view.configured_followup {
                "事件后续阶段未绑定"
            } else {
                "事件需要的航路点未核实"
            };
            return self.guard(ctx, cfg, view, reason);
        }
        if view.identity != EventIdentity::Verified {
            if cfg.enabled
                && !cfg.debug
                && !view.partial
                && !view.other_transaction_pending
                && !ctx.has_suspended
                && let Some(ordinal) = self.consensus(cfg, view)
            {
                return self.select(ctx, view, layout, ordinal, SelectionKind::TextChoice, None);
            }
            return self.fallback(ctx, cfg, view, layout);
        }
        if view.options.len() != layout
            || view.options.iter().any(|option| option.available.is_none())
        {
            return if remove_two {
                self.unread_opening(ctx, cfg, view)
            } else {
                self.guard(ctx, cfg, view, "事件选项数量或可用状态冲突")
            };
        }
        if self.rejected_id != view.event_id {
            self.rejected_id.clone_from(&view.event_id);
            self.rejected.clear();
        }
        if remove_two {
            if layout != 3 {
                return self.unread_opening(ctx, cfg, view);
            }
            let ordinal = view
                .options
                .iter()
                .position(|option| option.available == Some(true) && option.direct.remove == 2);
            if let Some(index) = ordinal
                && !self.rejected.contains(&(index + 1))
            {
                return self.select(
                    ctx,
                    view,
                    layout,
                    index + 1,
                    SelectionKind::Catalog,
                    Some(2),
                );
            }
            if view.partial || ordinal.is_some() {
                return self.unread_opening(ctx, cfg, view);
            }
            // Confirm a missing removal option on a fresh frame before abandoning the run.
            let first = *self
                .unread_opening_sequence
                .get_or_insert(ctx.frame.sequence);
            if ctx.frame.sequence <= first || ctx.now_ms.saturating_sub(self.began_ms) < 3_000 {
                return RuleDecision::Idle;
            }
            self.unread_opening_sequence = None;
            return escape();
        }
        if let Some(ordinal) = self.best_option(cfg, view) {
            self.select(ctx, view, layout, ordinal, SelectionKind::Catalog, None)
        } else {
            self.fallback(ctx, cfg, view, layout)
        }
    }

    fn return_from_dialogue(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        layout: usize,
    ) -> Option<RuleDecision> {
        let prior = self.dialogue.as_ref()?;
        let same = if prior.layout != layout {
            Some(false)
        } else {
            let observed = view
                .fallback_panels
                .iter()
                .map(|panel| panel.title)
                .collect::<Vec<_>>();
            let witnesses = prior
                .titles
                .iter()
                .zip(&observed)
                .enumerate()
                .filter(|(index, (old, new))| {
                    *index + 1 != prior.ordinal && old.is_some() && new.is_some()
                })
                .map(|(_, (old, new))| old == new)
                .collect::<Vec<_>>();
            let selected = prior.ordinal.checked_sub(1).and_then(|index| {
                Some((
                    prior.titles.get(index).copied().flatten()?,
                    observed.get(index).copied().flatten()?,
                ))
            });
            if witnesses.contains(&false) {
                Some(false)
            } else if let Some((old, new)) = selected {
                Some(old == new)
            } else if !witnesses.is_empty() {
                Some(true)
            } else {
                None
            }
        };
        if same.is_none() && ctx.now_ms.saturating_sub(self.began_ms) < 1500 {
            return Some(RuleDecision::Idle);
        }
        let prior = self.dialogue.take()?;
        if same == Some(false) {
            return None;
        }
        self.rejected = prior.rejected;
        if !self.rejected.contains(&prior.ordinal) {
            self.rejected.push(prior.ordinal);
        }
        self.rejected_id.clone_from(&view.event_id);
        if self.removal.is_some_and(|removal| !removal.entered) {
            self.removal = None;
        }
        Some(if cfg.debug {
            RuleDecision::Hold(PauseReason::ActionNeedsUser)
        } else {
            RuleDecision::Idle
        })
    }

    fn new_visit(&mut self, ctx: &RuleContext) {
        self.visit = Some(ctx.visit);
        self.began_ms = ctx.now_ms;
        self.review_retry = None;
        self.rejected.clear();
        self.rejected_id = None;
        if self.heading.is_none() {
            self.title_revealed = false;
            self.title_attempts.clear();
        }
        self.title_preset_failed = false;
        self.unread_opening_sequence = None;
        self.titleless_wait = None;
        self.fallback_reprobed = false;
        self.tunnel_record_sent = false;
    }

    fn remembered_title(&self, layout: u16, view: &EventEvidence) -> Option<&str> {
        self.heading
            .as_ref()
            .filter(|heading| heading.matches(layout, view))?
            .title
            .as_deref()
    }

    fn observe_heading(&mut self, layout: u16, view: &EventEvidence) {
        if self
            .heading
            .as_ref()
            .is_some_and(|heading| !heading.matches(layout, view))
        {
            self.clear_heading();
        }
        let heading = self.heading.get_or_insert_with(|| EventHeading {
            layout,
            board: None,
            title: None,
            options: vec![None; usize::from(layout)],
        });
        if heading.title.is_none() {
            heading.title = view.observed_title().map(str::to_owned);
        }
        heading.board = heading.board.or(view.board);
        for (prior, current) in heading.options.iter_mut().zip(view.observed_options()) {
            if prior.is_none() {
                prior.clone_from(current);
            }
        }
    }

    fn clear_heading(&mut self) {
        if self.heading.take().is_some() {
            self.title_revealed = false;
            self.title_attempts.clear();
        }
    }

    fn title(&mut self, ctx: &RuleContext, view: &EventEvidence) -> Option<RuleDecision> {
        if ctx
            .frame
            .subtype
            .and_then(|layout| self.remembered_title(layout, view))
            .is_some()
        {
            return None;
        }
        match view.title {
            EventTitle::Collapsed if !self.title_revealed => {
                self.title_revealed = true;
                Some(offer(
                    ActionTag::EventTitleReveal,
                    LogicalPoint::new(43, 164),
                    Completion::SamePage,
                ))
            }
            EventTitle::OcrAttempted => {
                if self.title_attempts.len() < 3
                    && self.title_attempts.last().is_none_or(|(at, sequence)| {
                        ctx.frame.sequence > *sequence && ctx.now_ms.saturating_sub(*at) >= 500
                    })
                {
                    self.title_attempts.push((ctx.now_ms, ctx.frame.sequence));
                }
                (self.title_attempts.len() < 3
                    && ctx.now_ms.saturating_sub(self.title_attempts[0].0) < 3_000)
                    .then_some(RuleDecision::Idle)
            }
            EventTitle::Unread
                if self.title_attempts.first().is_some_and(|(at, _)| {
                    self.title_attempts.len() < 3 && ctx.now_ms.saturating_sub(*at) < 3_000
                }) =>
            {
                Some(RuleDecision::Idle)
            }
            _ => None,
        }
    }

    fn unread_opening(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
    ) -> RuleDecision {
        let first = *self
            .unread_opening_sequence
            .get_or_insert(ctx.frame.sequence);
        if ctx.frame.sequence <= first || ctx.now_ms.saturating_sub(self.began_ms) < 3_000 {
            RuleDecision::Idle
        } else {
            self.guard(ctx, cfg, view, "开局删两张选项未核实")
        }
    }

    fn guard(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        reason: &'static str,
    ) -> RuleDecision {
        if cfg.debug {
            return RuleDecision::Hold(PauseReason::ActionNeedsUser);
        }
        if view.other_transaction_pending || ctx.has_suspended {
            return RuleDecision::Idle;
        }
        let retry = self.review_retry.get_or_insert(ReviewRetry {
            started: ctx.now_ms,
            last: None,
            retries: 0,
            reason,
            back_requested: false,
        });
        retry.reason = reason;
        let elapsed = ctx.now_ms.saturating_sub(retry.started);
        let new_read = retry.last.is_none_or(|(sequence, last)| {
            ctx.frame.sequence > sequence && ctx.now_ms.saturating_sub(last) >= REVIEW_INTERVAL_MS
        });
        let reviewing = if view.panel_boards.is_empty() {
            elapsed < REVIEW_LIMIT_MS && (!new_read || retry.retries < REVIEW_RETRIES)
        } else {
            elapsed < 2_000
        };
        if reviewing {
            if new_read && retry.retries < REVIEW_RETRIES {
                retry.retries += 1;
                retry.last = Some((ctx.frame.sequence, ctx.now_ms));
                return RuleDecision::Recover(Recovery::RecheckFrame);
            }
            return RuleDecision::Idle;
        }
        if let Some(layout) = ctx.frame.subtype.map(usize::from)
            && (1..=3).contains(&layout)
            && !view.partial
            && self.selected.is_none()
            && view.fallback_panels.len() == layout
            && let Some(ordinal) = Self::safe_fallback(view, layout, &self.rejected)
        {
            let panel = view.fallback_panels[ordinal - 1];
            let kind = if view.panel_boards.is_empty() {
                SelectionKind::Fallback(panel)
            } else {
                SelectionKind::TextChoice
            };
            return self.select(ctx, view, layout, ordinal, kind, None);
        }
        // A blind Back on this foreground event opens the evacuation menu.
        // Do not keep bouncing between it and the same unread event.
        if !view.panel_boards.is_empty() && elapsed >= REVIEW_BACK_MS {
            return RuleDecision::Recover(Recovery::StaticUnknown);
        }
        if elapsed >= REVIEW_BACK_MS && !retry.back_requested {
            retry.back_requested = true;
            return RuleDecision::Offer(
                ActionSpec::with_input(
                    ActionTag::RecoveryBack,
                    InputCommand::Back,
                    Completion::SamePage,
                )
                .expect("valid event exit"),
            );
        }
        if elapsed >= crate::engine::UNKNOWN_RESTART_MS {
            return RuleDecision::Recover(Recovery::StaticUnknown);
        }
        RuleDecision::Idle
    }

    fn fallback(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        layout: usize,
    ) -> RuleDecision {
        if cfg.debug || view.other_transaction_pending || view.fallback_panels.len() != layout {
            return self.guard(ctx, cfg, view, "事件版面与选项识别冲突");
        }
        if view.require_verified_options && !view.panel_boards.is_empty() {
            return self.guard(ctx, cfg, view, "事件选项需要单独核实");
        }
        let available = |rejected: &[usize]| {
            view.fallback_panels
                .iter()
                .enumerate()
                .filter(|(index, panel)| {
                    panel.available
                        && (!view.require_verified_options || panel.safe_exit)
                        && !rejected.contains(&(index + 1))
                })
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        };
        let mut candidates = available(&self.rejected);
        if candidates.is_empty() && !self.fallback_reprobed && !self.rejected.is_empty() {
            let retry = available(&[]);
            if !retry.is_empty() {
                self.rejected.clear();
                self.fallback_reprobed = true;
                self.titleless_wait = None;
                candidates = retry;
            }
        }
        let Some(first) = candidates.first().copied() else {
            self.titleless_wait = None;
            return self.guard(ctx, cfg, view, "事件未绑定，未核实可安全退出的选项");
        };
        let safe = candidates
            .iter()
            .copied()
            .find(|&i| view.fallback_panels[i].safe_exit);
        if layout == 3 {
            candidates.reverse();
        }
        let title = candidates
            .iter()
            .copied()
            .find(|&i| view.fallback_panels[i].title.is_some());
        let index = if let Some(index) = safe.or(title) {
            index
        } else {
            let chosen = if layout == 3 {
                *candidates.first().unwrap_or(&first)
            } else {
                first
            };
            match self.titleless_wait {
                Some((index, at, seq)) if index == chosen => {
                    if ctx.now_ms.saturating_sub(at) < 500 || ctx.frame.sequence == seq {
                        return RuleDecision::Idle;
                    }
                }
                _ => {
                    self.titleless_wait = Some((chosen, ctx.now_ms, ctx.frame.sequence));
                    return RuleDecision::Idle;
                }
            }
            chosen
        };
        self.titleless_wait = None;
        self.select(
            ctx,
            view,
            layout,
            index + 1,
            SelectionKind::Fallback(view.fallback_panels[index]),
            None,
        )
    }

    fn safe_fallback(view: &EventEvidence, layout: usize, rejected: &[usize]) -> Option<usize> {
        let available = |ordinal| {
            let panel: &FallbackPanel = &view.fallback_panels[ordinal - 1];
            panel.available && !rejected.contains(&ordinal)
        };
        (1..=layout)
            .rev()
            .filter(|&ordinal| available(ordinal))
            .find(|&ordinal| {
                view.fallback_panels[ordinal - 1].safe_exit
                    || view.panel_safety(ordinal) == EventPanelSafety::Exit
            })
            .or_else(|| {
                (!view.panel_boards.is_empty())
                    .then(|| (1..=layout).rev().find(|&ordinal| available(ordinal)))
                    .flatten()
            })
    }

    fn consensus(&self, cfg: &EventConfig, view: &EventEvidence) -> Option<usize> {
        let mut choices = view.catalog_candidates.iter();
        let proposal = |candidate: &EventCandidate| {
            self.rank_options(cfg, view, Some(&candidate.stage), &candidate.options)
        };
        let first = proposal(choices.next()?)?;
        choices
            .all(|candidate| proposal(candidate) == Some(first))
            .then_some(first)
    }

    fn fixed(
        &mut self,
        ctx: &RuleContext,
        view: &EventEvidence,
        layout: usize,
        ordinal: usize,
    ) -> RuleDecision {
        self.select(ctx, view, layout, ordinal, SelectionKind::Fixed, None)
    }

    fn select(
        &mut self,
        ctx: &RuleContext,
        view: &EventEvidence,
        layout: usize,
        ordinal: usize,
        kind: SelectionKind,
        required: Option<u8>,
    ) -> RuleDecision {
        let Some(index) = ordinal.checked_sub(1).filter(|index| *index < layout) else {
            return RuleDecision::Idle;
        };
        let x = CENTERS[layout - 1][index];
        // A proven escape does not verify the catalog row that happened to occupy its slot.
        let option = if kind == SelectionKind::TextChoice
            || matches!(kind, SelectionKind::Fallback(panel) if panel.safe_exit)
        {
            EventOption::default()
        } else {
            view.options.get(index).cloned().unwrap_or_default()
        };
        let target = match kind {
            SelectionKind::Fixed | SelectionKind::Fallback(_) => {
                LogicalPoint::new(FIXED_POINTS[layout - 1][index], 664)
            }
            SelectionKind::OpeningGlyph | SelectionKind::Preset => LogicalPoint::new(x, 575),
            SelectionKind::Catalog
            | SelectionKind::OpeningNeutral
            | SelectionKind::VerifiedFixed
            | SelectionKind::TextChoice => option.target.unwrap_or(LogicalPoint::new(x, 575)),
        };
        if !target.in_bounds() || self.rejected.contains(&ordinal) {
            return RuleDecision::Idle;
        }
        self.unread_opening_sequence = None;
        self.selected = Some(Selection {
            layout,
            ordinal,
            event_id: view.event_id.clone(),
            stage: view.stage.clone(),
            board: view.board,
            source_visit: ctx.visit,
            option,
            kind,
            titles: view
                .fallback_panels
                .iter()
                .map(|panel| panel.title)
                .collect(),
            panel_boards: view.panel_boards.clone(),
            panel_lines: view
                .panel_text
                .iter()
                .map(|panel| panel.lines.clone())
                .collect(),
            read_title: view
                .observed_title()
                .or_else(|| {
                    ctx.frame
                        .subtype
                        .and_then(|layout| self.remembered_title(layout, view))
                })
                .map(str::to_owned),
            read_options: view.observed_options().to_vec(),
            required,
            selection_x: target.0[0],
            sequence: ctx.frame.sequence,
            at_ms: ctx.now_ms,
            retried: false,
            confirmation: None,
        });
        offer(ActionTag::EventChoice, target, Completion::SamePage)
    }

    fn continue_selection(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        layout: usize,
    ) -> RuleDecision {
        let selected = self
            .selected
            .as_mut()
            .expect("an event selection is active");
        if selected.kind == SelectionKind::VerifiedFixed
            && (view.other_transaction_pending || ctx.has_suspended)
        {
            return RuleDecision::Idle;
        }
        let same_catalog = selected.board.is_some()
            && selected.board == view.board
            && view.identity == EventIdentity::Verified
            && !view.partial;
        let same_verified_fixed = selected.kind == SelectionKind::VerifiedFixed
            && (view.verified_fixed_choice == Some(selected.ordinal)
                || view.verified_fixed_choice.is_none()
                    && view.identity != EventIdentity::Verified
                    && selected.titles.len() == layout
                    && view.fallback_panels.len() == layout
                    && selected
                        .titles
                        .iter()
                        .zip(&view.fallback_panels)
                        .all(|(old, new)| old.is_some() && *old == new.title))
            && !view.partial;
        if selected.layout != layout
            || view.selected == SelectionProof::ChangedBoard && !same_catalog
        {
            self.selected = None;
            return RuleDecision::Idle;
        }
        if let Some((_, at)) = selected.confirmation {
            if ctx.now_ms.saturating_sub(at) < 3_000 {
                return RuleDecision::Idle;
            }
            self.reject_selection();
            return self.guard(ctx, cfg, view, "事件确认后未见可核实的进展");
        }
        let elapsed = ctx.now_ms.saturating_sub(selected.at_ms);
        let lifted = selected.raised_on(view);
        let live_catalog =
            selected.kind == SelectionKind::Catalog && !selected.panel_boards.is_empty();
        let text_choice = selected.kind == SelectionKind::TextChoice;
        let same_after_fold = lifted
            && selected.heading_folded(view)
            && selected.matches_visible_board(ctx.visit, view, true);
        if same_after_fold && (view.other_transaction_pending || ctx.has_suspended) {
            return RuleDecision::Idle;
        }
        if ctx.frame.sequence <= selected.sequence
            || elapsed < 500 && !(lifted && (live_catalog || text_choice || same_after_fold))
        {
            return RuleDecision::Idle;
        }
        let available = view
            .options
            .get(selected.ordinal - 1)
            .and_then(|option| option.available);
        if available == Some(false) {
            self.reject_selection();
            return RuleDecision::Idle;
        }
        if live_catalog || text_choice {
            if view.other_transaction_pending || ctx.has_suspended {
                return RuleDecision::Idle;
            }
            let same_board = selected.matches_visible_board(ctx.visit, view, lifted);
            if (available == Some(true) || same_after_fold) && same_board {
                if lifted {
                    selected.confirmation = Some((ctx.frame.sequence, ctx.now_ms));
                    let tag = if text_choice {
                        ActionTag::EventFallbackConfirm
                    } else {
                        ActionTag::EventChoice
                    };
                    return offer(
                        tag,
                        LogicalPoint::new(selected.selection_x, 683),
                        Completion::Advanced,
                    );
                }
                if view.selected_ordinal.is_none() && elapsed >= 1_500 && !selected.retried {
                    selected.retried = true;
                    selected.at_ms = ctx.now_ms;
                    selected.sequence = ctx.frame.sequence;
                    return offer(
                        ActionTag::EventChoice,
                        LogicalPoint::new(selected.selection_x, 575),
                        Completion::SamePage,
                    );
                }
            }
            if elapsed >= 1_500 {
                self.reject_selection();
                return self.guard(ctx, cfg, view, "事件选项点击后未核实同板选中");
            }
            return RuleDecision::Idle;
        }
        let is_fixed = matches!(
            selected.kind,
            SelectionKind::Fixed | SelectionKind::Fallback(_)
        );
        if let SelectionKind::Fallback(prior) = selected.kind {
            let current = view.fallback_panels.get(selected.ordinal - 1);
            let same = current.is_some_and(|panel| {
                panel.available
                    && panel.title == prior.title
                    && (!prior.safe_exit || panel.safe_exit)
            });
            if !same {
                self.reject_selection();
                return RuleDecision::Idle;
            }
        }
        if view.require_verified_options
            && !is_fixed
            && !same_catalog
            && !same_verified_fixed
            && !same_after_fold
        {
            if elapsed >= 1_500 {
                self.reject_selection();
            }
            return RuleDecision::Idle;
        }
        if selected.kind == SelectionKind::OpeningNeutral
            && (!same_catalog
                && !same_after_fold
                && (view.stage != selected.stage || view.identity != EventIdentity::Verified)
                || view.selected_ordinal != Some(selected.ordinal))
        {
            if elapsed >= 1500 {
                self.reject_selection();
            }
            return RuleDecision::Idle;
        }
        if !is_fixed
            && (view.selected != SelectionProof::Selected
                || same_verified_fixed && view.selected_ordinal.is_none()
                || view
                    .selected_ordinal
                    .is_some_and(|ordinal| ordinal != selected.ordinal)
                || available != Some(true) && !same_after_fold)
        {
            if elapsed < 1_500 {
                return RuleDecision::Idle;
            }
            if (selected.kind == SelectionKind::OpeningGlyph && view.messenger
                || same_verified_fixed && view.selected_ordinal.is_none())
                && available == Some(true)
                && view.selected == SelectionProof::SameBoard
                && !selected.retried
            {
                selected.retried = true;
                selected.at_ms = ctx.now_ms;
                selected.sequence = ctx.frame.sequence;
                return offer(
                    ActionTag::EventChoice,
                    LogicalPoint::new(selected.selection_x, 575),
                    Completion::SamePage,
                );
            }
            if selected.kind == SelectionKind::Preset {
                self.title_preset_failed = true;
                self.selected = None;
                return RuleDecision::Idle;
            }
            self.reject_selection();
            return self.guard(ctx, cfg, view, "事件选项点击后未核实选中");
        }
        let target = LogicalPoint::new(selected.selection_x, if is_fixed { 664 } else { 683 });
        selected.confirmation = Some((ctx.frame.sequence, ctx.now_ms));
        if selected.kind == SelectionKind::OpeningGlyph && selected.required.is_some() {
            self.removal = Some(EventRemoval {
                required: selected.required,
                entered: false,
            });
        }
        let tag = if matches!(selected.kind, SelectionKind::Fallback(_)) {
            ActionTag::EventFallbackConfirm
        } else {
            ActionTag::EventChoice
        };
        offer(tag, target, Completion::Advanced)
    }

    fn reject_selection(&mut self) {
        if let Some(selected) = self.selected.take() {
            self.rejected_id = selected.event_id;
            if !self.rejected.contains(&selected.ordinal) {
                self.rejected.push(selected.ordinal);
            }
        }
    }

    /// Apply confirmed business transitions even when the destination belongs to another rule.
    pub fn observe_transition(&mut self, ctx: &RuleContext, view: &EventEvidence) {
        let page = ctx.frame.page;
        if !ctx.frame.is_complete()
            || crate::is_interrupt_page(page)
            || ctx.frame.flags.network_retry
            || page == PageId::Event && !matches!(ctx.frame.subtype, Some(1..=3))
        {
            return;
        }
        if page != PageId::Event {
            self.review_retry = None;
            self.clear_heading();
        } else if let Some(layout) = ctx
            .frame
            .subtype
            .filter(|_| view.require_verified_options && !view.partial)
        {
            self.observe_heading(layout, view);
        }
        if page == PageId::Event && view.treasury.is_none() {
            self.treasury.reward_verified = false;
        }
        if !matches!(page, PageId::Story | PageId::CardRecipient) {
            self.automatic_cards.clear();
        }
        self.treasury_following(ctx.frame);
        if let Some(selected) = self.selected.as_ref() {
            let same_board = selected.board.is_some()
                && selected.board == view.board
                && view.identity == EventIdentity::Verified
                && !view.partial;
            let entered_treasury = selected.confirmation.is_some()
                && view.treasury.is_some_and(|treasury| {
                    treasury.layout == TreasuryLayout::Live
                        && treasury.visible.contains(&Some(true))
                });
            let newly_bound_during_selection = selected.kind == SelectionKind::TextChoice
                && selected.confirmation.is_none()
                && selected.stage.is_none();
            let changed_stage = (view.identity == EventIdentity::Verified
                && !newly_bound_during_selection
                && (view.event_id.is_some() && view.event_id != selected.event_id
                    || view.stage.is_some() && view.stage != selected.stage
                    || selected.board.zip(view.board).is_some_and(|(a, b)| a != b)))
                || view.selected == SelectionProof::ChangedBoard && !same_board
                || entered_treasury;
            let sequence = selected
                .confirmation
                .map_or(selected.sequence, |(sequence, _)| sequence);
            if ctx.frame.sequence > sequence
                && (page != PageId::Event
                    || changed_stage
                    || ctx.frame.subtype.map(usize::from) != Some(selected.layout))
            {
                let selected = self.selected.take().expect("selection just matched");
                let known_followup = page == PageId::Event
                    && view.stage.as_ref().is_some_and(|stage| {
                        selected.stage.as_ref() != Some(stage)
                            && selected.option.next_stages.contains(stage)
                    });
                if selected.confirmation.is_some() || known_followup {
                    self.review_retry = None;
                    if matches!(page, PageId::Story | PageId::CardRecipient) {
                        self.automatic_cards = selected.option.automatic_cards.clone();
                    }
                    if selected.kind == SelectionKind::OpeningNeutral {
                        self.opening_neutral = match page {
                            PageId::Story | PageId::CardOffer => Some(NeutralTransition::Offer),
                            PageId::Route | PageId::Safety => Some(NeutralTransition::Restart),
                            _ => None,
                        };
                    }
                    self.confirmed_taboo_copy =
                        crate::season_s1::is_taboo_copy_option(&selected.option.key);
                    if selected
                        .event_id
                        .as_ref()
                        .is_some_and(|id| id.as_str() == "waypoint-activate")
                        && selected.confirmation.is_some()
                    {
                        let reward = page == PageId::EquipmentOffer
                            || page == PageId::EquipmentRecipient
                                && ctx.frame.subtype.unwrap_or(0) == 0;
                        self.waypoint = Some((selected.source_visit, reward));
                    }
                    if page == PageId::Story && selected.confirmation.is_some() {
                        self.dialogue = Some(DialogueReturn {
                            layout: selected.layout,
                            ordinal: selected.ordinal,
                            titles: selected.titles,
                            rejected: self.rejected.clone(),
                        });
                    }
                    if let Some(stage) = selected.stage
                        && !selected.option.next_stages.is_empty()
                    {
                        self.chain = Some(EventChain {
                            stage,
                            option: selected.option.key,
                            expected: selected.option.next_stages,
                            confirmed_sequence: ctx.frame.sequence,
                        });
                    } else {
                        self.chain = None;
                    }
                    if (selected.option.removes_now || selected.required.is_some())
                        && matches!(
                            page,
                            PageId::Story
                                | PageId::Settlement
                                | PageId::Removal
                                | PageId::EquipmentOffer
                                | PageId::EquipmentRecipient
                                | PageId::Dice
                        )
                    {
                        self.removal = Some(EventRemoval {
                            required: selected.required,
                            entered: page == PageId::Removal,
                        });
                    }
                } else if page == PageId::Removal
                    && (selected.option.removes_now
                        || selected.required.is_some()
                        || matches!(
                            selected.kind,
                            SelectionKind::OpeningGlyph | SelectionKind::Preset
                        ))
                {
                    self.removal = Some(EventRemoval {
                        required: selected.required,
                        entered: true,
                    });
                }
            }
        }
        if page == PageId::Removal
            && let Some(removal) = self.removal.as_mut()
        {
            removal.entered = true;
        }
        if matches!(
            page,
            PageId::Formation
                | PageId::Route
                | PageId::Safety
                | PageId::Shop
                | PageId::CheckpointNotice
                | PageId::ExplorationResult
        ) {
            self.chain = None;
            self.dialogue = None;
            self.confirmed_taboo_copy = false;
            // A confirmed route boundary ends the event, even after visiting the removal page.
            if self
                .removal
                .is_some_and(|removal| !removal.entered || !ctx.has_suspended)
            {
                self.removal = None;
            }
        }
    }

    fn best_option(&self, cfg: &EventConfig, view: &EventEvidence) -> Option<usize> {
        self.rank_options(cfg, view, view.stage.as_ref(), &view.options)
    }

    fn rank_options(
        &self,
        cfg: &EventConfig,
        view: &EventEvidence,
        stage: Option<&EventStageId>,
        options: &[EventOption],
    ) -> Option<usize> {
        let preferred = stage.and_then(|stage| cfg.preferred.get(stage));
        let blocked = !cfg.smart
            || options.iter().enumerate().any(|(index, option)| {
                let ordinal = index + 1;
                !view.blocked.contains(&ordinal)
                    && option.available == Some(true)
                    && (!option.repeats || view.outside.contains(&ordinal))
            });
        let mut best = None;
        for (index, option) in options.iter().enumerate() {
            let ordinal = index + 1;
            if self.rejected.contains(&ordinal)
                || option.available != Some(true)
                || (blocked && view.blocked.contains(&ordinal))
            {
                continue;
            }
            let Some(rank) = score(cfg, view, preferred.map(Vec::as_slice), option, ordinal) else {
                continue;
            };
            if best.as_ref().is_none_or(|(current, _)| rank < *current) {
                best = Some((rank, ordinal));
            }
        }
        best.map(|(_, ordinal)| ordinal)
    }
}

impl Selection {
    fn raised_on(&self, view: &EventEvidence) -> bool {
        view.selected == SelectionProof::Selected && view.selected_ordinal == Some(self.ordinal)
    }

    fn heading_folded(&self, view: &EventEvidence) -> bool {
        self.read_title.is_some() && (view.title_folded || view.title == EventTitle::Collapsed)
    }

    fn matches_visible_board(&self, visit: PageVisit, view: &EventEvidence, lifted: bool) -> bool {
        let index = self.ordinal - 1;
        let title = view.observed_title();
        let options = view.observed_options();
        // OCR can retire the engine's visit when the raised title goes unread.
        // Permit that transition only with fresh evidence for the original slot.
        if !lifted && self.source_visit != visit
            || view.partial
            || self.panel_boards.len() != self.layout
            || view.panel_boards.len() != self.layout
            || evidence_conflicts(self.board, view.board)
            || evidence_conflicts(self.read_title.as_deref(), title)
            || option_names_conflict(&self.read_options, options)
        {
            return false;
        }
        // Raising an option also folds the title bubble. The new pixels and
        // missing title are expected when the original slot is visibly raised.
        if lifted && self.heading_folded(view) {
            return true;
        }
        let same_ink = |i: usize| {
            self.panel_boards[i].is_some() && self.panel_boards[i] == view.panel_boards[i]
        };
        let same_title = self
            .read_title
            .as_deref()
            .zip(title)
            .is_some_and(|(old, new)| old == new);
        let same_catalog = self.board.is_some() && self.board == view.board;
        let same_lines = |i: usize| {
            self.panel_lines
                .get(i)
                .zip(view.panel_text.get(i))
                .is_some_and(|(old, new)| old.len() >= 2 && old == &new.lines)
        };
        if !lifted || self.layout > 1 {
            return (0..self.layout)
                .filter(|&i| !lifted || i != index)
                .all(|i| {
                    same_ink(i)
                        || lifted
                            && (self.layout == 3 || same_title || same_catalog)
                            && same_lines(i)
                });
        }
        same_ink(index)
            || same_catalog
            || self
                .read_options
                .get(index)
                .and_then(Option::as_deref)
                .zip(options.get(index).and_then(Option::as_deref))
                .is_some_and(|(old, new)| old == new)
            || same_title
                && self
                    .titles
                    .get(index)
                    .copied()
                    .flatten()
                    .is_some_and(|old| {
                        view.fallback_panels
                            .get(index)
                            .and_then(|panel| panel.title)
                            == Some(old)
                    })
    }
}

fn score(
    cfg: &EventConfig,
    view: &EventEvidence,
    preferred: Option<&[EventOptionId]>,
    row: &EventOption,
    ordinal: usize,
) -> Option<[i64; 7]> {
    let ord = ordinal as i64;
    if let Some(rank) = view.outside.iter().position(|index| *index == ordinal) {
        return Some([-1, rank as i64, ord, 0, 0, 0, 0]);
    }
    if cfg.smart && row.repeats {
        return None;
    }
    if let Some(rank) = view.seasonal.iter().position(|index| *index == ordinal) {
        return Some([1, rank as i64, ord, 0, 0, 0, 0]);
    }
    if let Some((priority, later)) = row
        .direct
        .equipment
        .iter()
        .map(|name| (name, false))
        .chain(row.downstream.equipment.iter().map(|name| (name, true)))
        .filter_map(|(name, later)| cfg.equipment_targets.get(name).map(|value| (*value, later)))
        .min()
    {
        return Some([
            2,
            i64::from(priority.0),
            priority.1 as i64,
            i64::from(later),
            ord,
            0,
            0,
        ]);
    }
    if let Some((rank, later)) = row.card_priority {
        return Some([2, 3, rank as i64, i64::from(later), ord, 0, 0]);
    }
    if !cfg.smart
        && cfg.prefer_engraving
        && !row.repeats
        && row.direct.kinds.contains(&RewardKind::Engraving)
    {
        return Some([3, 0, ord, 0, 0, 0, 0]);
    }
    if (!cfg.smart || view.route_preference_applies)
        && let Some(rank) =
            preferred.and_then(|options| options.iter().position(|key| row.key == *key))
    {
        return Some([3, 1, rank as i64, ord, 0, 0, 0]);
    }
    if row.repeats {
        return None;
    }
    Some(if cfg.smart {
        smart_score(cfg, row, ord)
    } else {
        legacy_score(cfg, row, ord)
    })
}

fn smart_score(cfg: &EventConfig, row: &EventOption, ord: i64) -> [i64; 7] {
    const DEFAULT: [RewardKind; 5] = [
        RewardKind::Copy,
        RewardKind::Remove,
        RewardKind::Credits,
        RewardKind::Flash,
        RewardKind::Reflash,
    ];
    let order = cfg
        .reward_order
        .as_deref()
        .filter(|kinds| !kinds.is_empty())
        .unwrap_or(&DEFAULT);
    let risk = i64::from(row.risk);
    for (rank, kind) in order
        .iter()
        .filter(|kind| matches!(kind, RewardKind::Remove | RewardKind::Copy))
        .enumerate()
    {
        let (needed, now, later) = match kind {
            RewardKind::Remove => (
                cfg.remove_remaining,
                row.direct.remove,
                row.downstream.remove,
            ),
            RewardKind::Copy => (cfg.copy_remaining, row.direct.copy, row.downstream.copy),
            _ => unreachable!(),
        };
        if needed > 0 && (now > 0 || later > 0) {
            let downstream = now == 0 || (later > now && needed > now);
            return [
                4,
                rank as i64,
                -i64::from(needed.min(now.max(later))),
                i64::from(downstream),
                risk,
                ord,
                0,
            ];
        }
    }
    let mut rank = 0i64;
    for kind in order
        .iter()
        .copied()
        .filter(|kind| {
            matches!(
                kind,
                RewardKind::Credits | RewardKind::Flash | RewardKind::Reflash
            )
        })
        .chain([RewardKind::Equipment, RewardKind::Leave])
    {
        let direct = row.direct.kinds.contains(&kind);
        if direct || row.downstream.kinds.contains(&kind) {
            let credits = if kind != RewardKind::Credits {
                0
            } else if direct {
                row.direct.credits
            } else {
                row.downstream.credits
            };
            return [
                5,
                rank,
                i64::from(!direct),
                -i64::from(credits),
                risk,
                ord,
                0,
            ];
        }
        rank += 1;
    }
    [5, rank, 1, 0, risk, ord, 0]
}

fn legacy_score(cfg: &EventConfig, row: &EventOption, ord: i64) -> [i64; 7] {
    let credits = i64::from(row.direct.credits);
    if let Some((rank, kind)) = cfg.reward_order.as_ref().and_then(|order| {
        order.iter().enumerate().find(|(_, kind)| {
            row.direct.kinds.contains(kind) || row.downstream.kinds.contains(kind)
        })
    }) {
        let amount = if *kind == RewardKind::Credits {
            -credits
        } else {
            0
        };
        return [5, 0, rank as i64, amount, ord, 0, 0];
    }
    let (rank, amount, tie) = if row.direct.kinds.contains(&RewardKind::Copy) {
        (0, 0, ord)
    } else if row.removes_now {
        (1, 0, ord)
    } else if credits > 0 {
        (2, -credits.min(999_999), ord)
    } else if row.direct.kinds.contains(&RewardKind::Flash) {
        (3, 0, ord)
    } else if cfg.reward_order.is_none() && row.direct.kinds.contains(&RewardKind::Equipment) {
        (4, 0, ord)
    } else {
        (5, 0, -ord)
    };
    [5, 1, rank, amount, tie, 0, 0]
}

fn escape() -> RuleDecision {
    offer(
        ActionTag::EscapeMenu,
        LogicalPoint::new(1220, 41),
        Completion::Page(PageId::Escape),
    )
}

fn offer(tag: ActionTag, point: LogicalPoint, completion: Completion) -> RuleDecision {
    RuleDecision::Offer(ActionSpec::input(tag, point, completion).expect("valid event action"))
}

#[cfg(test)]
mod neutral_event_tests {
    use super::*;
    use crate::InputCommand;

    fn frame(page: PageId, sequence: u64, time: u64) -> RuleContext {
        RuleContext {
            frame: FrameSnapshot {
                subtype: Some(3),
                ..FrameSnapshot::known(sequence, page)
            },
            visit: PageVisit(1),
            now_ms: time,
            has_suspended: false,
        }
    }

    fn binding(ids: &[&str], rarity: NeutralRarity) -> EventEvidence {
        EventEvidence {
            identity: EventIdentity::Verified,
            board: Some(BoardFingerprint(10)),
            stage: Some("uk_sys_s02_01a".into()),
            messenger: true,
            neutral_opening: Some(rarity),
            options: ids
                .iter()
                .map(|id| EventOption {
                    key: EventOptionId::from(*id),
                    available: Some(true),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_folded_heading_after_selecting_keeps_its_name_and_confirms_the_lifted_slot() {
        let config = EventConfig {
            enabled: true,
            ..Default::default()
        };
        for layout in 1..=3 {
            let context = |seq, now, visit| {
                let mut ctx = frame(PageId::Event, seq, now);
                ctx.frame.subtype = Some(layout as u16);
                ctx.visit = PageVisit(visit);
                ctx
            };
            let labels = (1..=layout)
                .map(|i| Some(format!("选项{i}")))
                .collect::<Vec<_>>();
            let mut view = EventEvidence {
                require_verified_options: true,
                options: vec![
                    EventOption {
                        available: Some(true),
                        ..Default::default()
                    };
                    layout
                ],
                panel_boards: vec![Some(BoardFingerprint(10)); layout],
                identity: EventIdentity::Unknown,
                title: EventTitle::Collapsed,
                title_folded: true,
                text_review: Some(EventTextReview {
                    options: labels.clone(),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let mut state = RouteEvents::default();
            assert!(
                matches!(state.decide(&context(1, 0, 1), &config, &view), RuleDecision::Offer(spec)
                if spec.tag() == ActionTag::EventTitleReveal)
            );

            view.title = EventTitle::Verified;
            view.title_folded = false;
            view.name = Some("计划的启示".into());
            view.identity = EventIdentity::Verified;
            view.board = Some(BoardFingerprint(1));
            view.text_review.as_mut().unwrap().title = view.name.clone();
            let chosen = state.decide(&context(2, 500, 2), &config, &view);
            let RuleDecision::Offer(chosen) = chosen else {
                panic!("{chosen:?}")
            };
            assert_eq!(chosen.tag(), ActionTag::EventChoice);
            let InputCommand::Tap(point) = *chosen.input_command() else {
                panic!("{chosen:?}")
            };
            let ordinal = CENTERS[layout - 1]
                .iter()
                .position(|&center| center == point.0[0])
                .unwrap()
                + 1;
            assert_eq!(point.0[1], 575);

            view.identity = EventIdentity::Unknown;
            view.board = None;
            view.name = None;
            view.title = EventTitle::Collapsed;
            view.title_folded = true;
            view.panel_boards.fill(Some(BoardFingerprint(99)));
            view.text_review.as_mut().unwrap().title = None;
            view.text_review.as_mut().unwrap().issue = Some(EventReviewIssue::IncompleteOptions);
            view.selected = SelectionProof::Selected;
            view.selected_ordinal = Some(ordinal);
            let raised = context(3, 750, 3);
            let mut wrong_board = view.clone();
            wrong_board.text_review.as_mut().unwrap().options[0] = Some("别的选项".into());
            assert!(!state.selected.as_ref().unwrap().matches_visible_board(
                raised.visit,
                &wrong_board,
                true
            ));
            let decision = state.decide(&raised, &config, &view);
            assert!(
                matches!(decision, RuleDecision::Offer(ref spec)
                if spec.tag() == ActionTag::EventChoice && *spec.input_command() == InputCommand::Tap(LogicalPoint::new(point.0[0], 683))),
                "{layout} options: {decision:?}"
            );
            let shown = state
                .decision(
                    raised.frame,
                    &view,
                    &EngineStep::Wait(crate::WaitReason::Idle),
                )
                .unwrap();
            assert_eq!(shown.name.as_deref(), Some("计划的启示"));
            assert_eq!(shown.title, EventTitle::Verified);
            let review = shown.text_review.unwrap();
            assert_eq!(review.title.as_deref(), Some("计划的启示"));
            assert_eq!(review.issue, None);
            assert!(state.rejected.is_empty());
        }
    }

    #[test]
    fn a_new_visit_without_a_new_board_does_not_reopen_the_heading() {
        let config = EventConfig {
            enabled: true,
            ..Default::default()
        };
        let mut state = RouteEvents::default();
        let mut view = EventEvidence {
            require_verified_options: true,
            identity: EventIdentity::Unknown,
            title: EventTitle::Collapsed,
            text_review: Some(EventTextReview {
                options: vec![Some("调查".into()), Some("返回".into()), None],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(
            matches!(state.decide(&frame(PageId::Event, 1, 0), &config, &view), RuleDecision::Offer(spec)
            if spec.tag() == ActionTag::EventTitleReveal)
        );
        view.title = EventTitle::OcrAttempted;
        view.text_review.as_mut().unwrap().title = Some("计划的启示".into());
        state.observe_transition(&frame(PageId::Event, 2, 500), &view);

        view.title = EventTitle::Collapsed;
        view.text_review.as_mut().unwrap().title = None;
        let mut changed_visit = frame(PageId::Event, 3, 900);
        changed_visit.visit = PageVisit(2);
        assert!(
            !matches!(state.decide(&changed_visit, &config, &view), RuleDecision::Offer(spec)
            if spec.tag() == ActionTag::EventTitleReveal)
        );
        let status = state
            .decision(
                changed_visit.frame,
                &view,
                &EngineStep::Wait(crate::WaitReason::Idle),
            )
            .unwrap();
        assert_eq!(status.name.as_deref(), Some("计划的启示"));

        view.text_review.as_mut().unwrap().options[0] = Some("另一个事件的选项".into());
        changed_visit.frame.sequence += 1;
        assert!(
            matches!(state.decide(&changed_visit, &config, &view), RuleDecision::Offer(spec)
            if spec.tag() == ActionTag::EventTitleReveal)
        );
        assert!(
            state
                .decision(
                    changed_visit.frame,
                    &view,
                    &EngineStep::Wait(crate::WaitReason::Idle)
                )
                .unwrap()
                .name
                .is_none()
        );
    }

    #[test]
    fn a_text_choice_can_confirm_when_the_raised_board_gets_a_catalog_identity() {
        let config = EventConfig {
            enabled: true,
            ..Default::default()
        };
        let mut view = EventEvidence {
            require_verified_options: true,
            options: vec![
                EventOption {
                    available: Some(true),
                    ..Default::default()
                };
                3
            ],
            fallback_panels: vec![
                FallbackPanel {
                    available: true,
                    ..Default::default()
                };
                3
            ],
            panel_boards: (1..=3).map(|index| Some(BoardFingerprint(index))).collect(),
            ..Default::default()
        };
        let mut state = RouteEvents::default();
        assert!(matches!(
            state.decide(&frame(PageId::Event, 1, 0), &config, &view),
            RuleDecision::Recover(Recovery::RecheckFrame)
        ));
        assert!(
            matches!(state.decide(&frame(PageId::Event, 2, 2_100), &config, &view), RuleDecision::Offer(spec)
            if spec.input_command() == &InputCommand::Tap(LogicalPoint::new(975, 575)))
        );
        view.selected = SelectionProof::Selected;
        view.selected_ordinal = Some(3);
        view.identity = EventIdentity::Verified;
        view.event_id = Some("now-known".into());
        view.stage = Some("now-known-stage".into());
        assert!(
            matches!(state.decide(&frame(PageId::Event, 3, 2_750), &config, &view), RuleDecision::Offer(spec)
            if spec.tag() == ActionTag::EventFallbackConfirm && spec.input_command() == &InputCommand::Tap(LogicalPoint::new(975, 683)))
        );
    }

    #[test]
    fn an_unbound_single_choice_with_readable_text_does_not_need_title_reveal() {
        let mut ctx = frame(PageId::Event, 1, 0);
        ctx.frame.subtype = Some(1);
        let config = EventConfig {
            enabled: true,
            ..Default::default()
        };
        let view = EventEvidence {
            title: EventTitle::Collapsed,
            require_verified_options: true,
            options: vec![EventOption {
                available: Some(true),
                ..Default::default()
            }],
            panel_boards: vec![Some(BoardFingerprint(1))],
            fallback_panels: vec![FallbackPanel {
                available: true,
                ..Default::default()
            }],
            panel_text: vec![EventPanelRead {
                safety: EventPanelSafety::Ordinary,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(
            matches!(RouteEvents::default().decide(&ctx, &config, &view), RuleDecision::Offer(spec)
            if spec.tag() == ActionTag::EventChoice && spec.input_command() == &InputCommand::Tap(LogicalPoint::new(640, 575)))
        );
    }

    #[test]
    fn two_catalog_stages_must_agree_before_the_formal_fallback_deadline() {
        let options = ["left", "middle", "right"].map(|id| EventOption {
            key: id.into(),
            available: Some(true),
            ..Default::default()
        });
        for agree in [true, false] {
            let cfg = EventConfig {
                enabled: true,
                preferred: BTreeMap::from([
                    ("stage-a".into(), vec!["middle".into()]),
                    (
                        "stage-b".into(),
                        vec![if agree { "middle" } else { "left" }.into()],
                    ),
                ]),
                ..Default::default()
            };
            let view = EventEvidence {
                require_verified_options: true,
                identity: EventIdentity::Ambiguous,
                catalog_candidates: ["stage-a", "stage-b"]
                    .into_iter()
                    .map(|stage| EventCandidate {
                        stage: stage.into(),
                        options: options.to_vec(),
                    })
                    .collect(),
                panel_boards: (1..=3).map(|index| Some(BoardFingerprint(index))).collect(),
                panel_text: vec![
                    EventPanelRead {
                        safety: EventPanelSafety::Ordinary,
                        ..Default::default()
                    };
                    3
                ],
                fallback_panels: vec![
                    FallbackPanel {
                        available: true,
                        ..Default::default()
                    };
                    3
                ],
                options: options.to_vec(),
                ..Default::default()
            };
            let mut state = RouteEvents::default();
            let initial = state.decide(&frame(PageId::Event, 1, 0), &cfg, &view);
            if agree {
                assert!(
                    matches!(initial, RuleDecision::Offer(spec) if spec.input_command() == &InputCommand::Tap(LogicalPoint::new(640, 575)))
                );
            } else {
                assert!(matches!(
                    initial,
                    RuleDecision::Recover(Recovery::RecheckFrame)
                ));
                let fallback = state.decide(&frame(PageId::Event, 2, 2_100), &cfg, &view);
                assert!(
                    matches!(fallback, RuleDecision::Offer(spec) if spec.input_command() == &InputCommand::Tap(LogicalPoint::new(975, 575)))
                );
            }
        }
    }

    #[test]
    fn verified_fixed_event_requires_the_same_board_and_selected_ordinal_to_confirm() {
        let config = EventConfig {
            enabled: true,
            ..Default::default()
        };
        let initial = EventEvidence {
            require_verified_options: true,
            identity: EventIdentity::Ambiguous,
            verified_fixed_choice: Some(3),
            options: vec![
                EventOption {
                    available: Some(true),
                    ..Default::default()
                };
                3
            ],
            ..Default::default()
        };
        for (proof, ordinal, should_confirm) in [
            (Some(3), Some(3), true),
            (None, Some(3), false),
            (Some(3), Some(2), false),
            (Some(3), None, false),
        ] {
            let mut events = RouteEvents::default();
            let start = events.decide(&frame(PageId::Event, 1, 0), &config, &initial);
            assert!(
                matches!(start, RuleDecision::Offer(spec) if *spec.input_command() == InputCommand::Tap(LogicalPoint::new(975, 575)))
            );
            let selected = EventEvidence {
                verified_fixed_choice: proof,
                selected: SelectionProof::Selected,
                selected_ordinal: ordinal,
                ..initial.clone()
            };
            let next = events.decide(&frame(PageId::Event, 2, 600), &config, &selected);
            assert_eq!(
                matches!(next, RuleDecision::Offer(spec) if *spec.input_command() == InputCommand::Tap(LogicalPoint::new(975, 683))),
                should_confirm
            );
        }
    }

    #[test]
    fn a_previously_verified_fixed_event_needs_only_unchanged_panels_and_the_raised_option() {
        let mut events = RouteEvents::default();
        let config = EventConfig {
            enabled: true,
            ..Default::default()
        };
        let initial = EventEvidence {
            require_verified_options: true,
            verified_fixed_choice: Some(3),
            options: vec![
                EventOption {
                    available: Some(true),
                    ..Default::default()
                };
                3
            ],
            fallback_panels: (1..=3)
                .map(|id| FallbackPanel {
                    title: Some(BoardFingerprint(id)),
                    available: true,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        assert!(matches!(
            events.decide(&frame(PageId::Event, 1, 0), &config, &initial),
            RuleDecision::Offer(_)
        ));
        let mut selected = EventEvidence {
            verified_fixed_choice: None,
            selected_ordinal: Some(3),
            selected: SelectionProof::Selected,
            ..initial
        };
        let original = selected.fallback_panels[0].title;
        selected.fallback_panels[0].title = Some(BoardFingerprint(100));
        assert_eq!(
            events.decide(&frame(PageId::Event, 2, 650), &config, &selected),
            RuleDecision::Idle
        );
        selected.fallback_panels[0].title = original;
        assert!(
            matches!(events.decide(&frame(PageId::Event,3,900),&config,&selected),RuleDecision::Offer(spec)
            if spec.input_command()==&InputCommand::Tap(LogicalPoint::new(975,683)))
        );
    }

    #[test]
    fn unknown_event_reports_the_actual_fallback_ordinal_without_unverified_labels() {
        let context = frame(PageId::Event, 1, 0);
        let mut events = RouteEvents::default();
        let view = EventEvidence {
            identity: EventIdentity::Unknown,
            name: Some("未核实的名称".into()),
            options: vec![
                EventOption {
                    label: Some("未核实的选项".into()),
                    ..Default::default()
                };
                3
            ],
            ..Default::default()
        };
        let RuleDecision::Offer(spec) = events.select(
            &context,
            &view,
            3,
            2,
            SelectionKind::Fallback(FallbackPanel::default()),
            None,
        ) else {
            panic!("expected fallback selection");
        };
        let step = EngineStep::Act(crate::ActionIntent {
            attempt: crate::AttemptId(1),
            action: spec.tag(),
            input: spec.input_command().clone(),
            visit: context.visit,
            transaction: None,
        });
        let report = events.decision(context.frame, &view, &step).unwrap();
        assert!(report.name.is_none());
        assert_eq!(
            report.choice,
            Some(EventDecisionChoice {
                ordinal: 2,
                label: None,
                confirming: false,
                fallback: true,
            })
        );
        assert!(
            events
                .decision(FrameSnapshot::known(2, PageId::Shop), &view, &step,)
                .is_none()
        );
    }

    #[test]
    fn an_unverified_ocr_board_can_only_use_a_proven_exit() {
        let cfg = EventConfig {
            enabled: true,
            ..Default::default()
        };
        let mut state = RouteEvents::default();
        let mut view = EventEvidence {
            identity: EventIdentity::Unknown,
            require_verified_options: true,
            fallback_panels: vec![
                FallbackPanel {
                    available: true,
                    title: Some(BoardFingerprint(7)),
                    ..Default::default()
                };
                3
            ],
            ..Default::default()
        };
        for (sequence, at) in [(1, 200), (2, 800), (3, 4_000)] {
            assert!(matches!(
                state.decide(&frame(PageId::Event, sequence, at), &cfg, &view),
                RuleDecision::Idle | RuleDecision::Recover(Recovery::RecheckFrame)
            ));
        }
        view.fallback_panels[1].safe_exit = true;
        assert!(matches!(
            state.decide(&frame(PageId::Event, 4, 4_800), &cfg, &view),
            RuleDecision::Offer(spec)
                if spec.input_command() == &InputCommand::Tap(LogicalPoint::new(723, 664))
        ));
    }

    #[test]
    fn an_ocr_selection_must_still_match_before_confirming() {
        let cfg = EventConfig {
            enabled: true,
            opening_policy: OpeningPolicy::NeutralCard,
            ..Default::default()
        };
        let mut state = RouteEvents::default();
        let mut view = binding(
            &[
                "uk_sys_s02_01a_s6",
                "uk_sys_s02_01a_s5",
                "uk_sys_s02_01a_s10",
            ],
            NeutralRarity::Rare,
        );
        view.require_verified_options = true;
        assert!(matches!(
            state.decide(&frame(PageId::Event, 1, 200), &cfg, &view),
            RuleDecision::Offer(_)
        ));
        view.selected = SelectionProof::Selected;
        view.selected_ordinal = Some(2);
        view.identity = EventIdentity::Unknown;
        view.board = None;
        assert_eq!(
            state.decide(&frame(PageId::Event, 2, 800), &cfg, &view),
            RuleDecision::Idle
        );
        assert_eq!(
            state.decide(&frame(PageId::Event, 3, 1_800), &cfg, &view),
            RuleDecision::Idle
        );
        assert!(!state.selection_active());
    }

    #[test]
    fn pinned_messenger_prefers_matching_pool_and_only_arms_on_reward_page() {
        let cfg = EventConfig {
            enabled: true,
            declare_battle: true,
            opening_policy: OpeningPolicy::NeutralCard,
            ..Default::default()
        };
        let ids = [
            "uk_sys_s02_01a_s6",
            "uk_sys_s02_01a_s5",
            "uk_sys_s02_01a_s10",
        ];
        for (rarity, ordinal, x) in [
            (NeutralRarity::Rare, 2, 640),
            (NeutralRarity::Legend, 3, 975),
        ] {
            let mut state = RouteEvents::default();
            let mut view = binding(&ids, rarity);
            view.can_declare_battle = Some(true);
            assert!(
                matches!(state.decide(&frame(PageId::Event,10,1000), &cfg, &view), RuleDecision::Offer(spec)
                if spec.input_command()==&InputCommand::Tap(LogicalPoint::new(x,575)))
            );
            assert_eq!(state.take_opening_neutral(), None);
            view.selected = SelectionProof::Selected;
            view.selected_ordinal = Some(ordinal);
            assert!(
                matches!(state.decide(&frame(PageId::Event,11,1700), &cfg, &view), RuleDecision::Offer(spec)
                if spec.input_command()==&InputCommand::Tap(LogicalPoint::new(x,683)))
            );
            assert_eq!(state.take_opening_neutral(), None);
            state.observe_transition(
                &frame(PageId::CardOffer, 12, 2000),
                &EventEvidence::default(),
            );
            assert_eq!(state.take_opening_neutral(), Some(NeutralTransition::Offer));
        }
        let mut state = RouteEvents::default();
        let mut view = binding(
            &[
                "uk_sys_s02_01a_s6",
                "uk_sys_s02_01a_s7",
                "uk_sys_s02_01a_s10",
            ],
            NeutralRarity::Rare,
        );
        view.identity = EventIdentity::Pending;
        assert_eq!(
            state.decide(&frame(PageId::Event, 10, 1000), &cfg, &view),
            RuleDecision::Recover(Recovery::RecheckFrame)
        );
        view.identity = EventIdentity::Verified;
        assert!(
            matches!(state.decide(&frame(PageId::Event,11,1400), &cfg, &view), RuleDecision::Offer(spec)
            if spec.tag()==ActionTag::EscapeMenu)
        );
        assert_eq!(
            state.take_opening_neutral(),
            Some(NeutralTransition::Restart)
        );
    }

    #[test]
    fn event_card_priority_orders_named_targets_then_direct_rewards() {
        let cfg = EventConfig {
            enabled: true,
            ..Default::default()
        };
        let view = EventEvidence::default();
        let option = |rank, later| EventOption {
            card_priority: Some((rank, later)),
            ..Default::default()
        };
        assert!(
            score(&cfg, &view, None, &option(0, false), 3)
                < score(&cfg, &view, None, &option(0, true), 1)
        );
        assert!(
            score(&cfg, &view, None, &option(0, true), 3)
                < score(&cfg, &view, None, &option(1, false), 1)
        );
        assert!(
            score(&cfg, &view, None, &option(1, true), 3)
                < score(&cfg, &view, None, &EventOption::default(), 1)
        );
    }
}
