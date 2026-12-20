//! Decide which event option to pick. See selection for matching a prior tap to the screen.
mod selection;

use crate::opening_neutral::NeutralRarity;
use crate::reward_flow::{RewardPlan, RewardProof, TreasuryLayout, TreasuryWitness};
use crate::season_s5::EventBonus;
use crate::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, EngineStep, FrameSnapshot, GearSlot,
    GoalLedger, GoalName, InputCommand, LogicalPoint, PageId, PageVisit, PauseReason, Recovery,
    RuleContext, RuleDecision,
};
use selection::{DialogueReturn, Selection};
use std::collections::BTreeMap;

const CENTERS: [&[u16]; 3] = [&[640], &[472, 807], &[305, 640, 975]];
const DECLARATION_POINT: LogicalPoint = LogicalPoint::new(1185, 599);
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
    /// Catalog equipment which depends on a dice result or a merged option variant.
    pub conditional_equipment: Vec<GoalName>,
    pub downstream: EventRewards,
    pub next_stages: Vec<EventStageId>,
    pub card_priority: Option<(usize, bool)>,
    pub automatic_cards: Vec<GoalName>,
    /// A direct equipment reward read on this slot, without a verified catalog stage.
    pub visible_equipment: Option<GoalName>,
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
    #[doc(hidden)]
    pub s3_event_gear_first: bool,
    #[doc(hidden)]
    pub s3_declaration_before_engraving: bool,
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
    /// Fixed rewards for the current declaration, after resolving the event stage.
    pub declaration_equipment: Vec<GoalName>,
    pub tunnel_record_ready: bool,
    pub other_transaction_pending: bool,
    pub messenger: bool,
    pub neutral_opening: Option<NeutralRarity>,
    /// Verified three-option reflection board, including while the title is folded.
    pub reflected_desire: Option<crate::season_s4::DesireKind>,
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
    /// Catalog stages sharing the heading of a readable direct equipment option.
    /// This only scopes preferences on an otherwise unbound board.
    pub equipment_preference_scope: Option<Vec<EventStageId>>,
    pub event_id: Option<EventId>,
    pub stage: Option<EventStageId>,
    pub board: Option<BoardFingerprint>,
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
    /// Season suggestions in the legacy scoring order, separate from saved preferences.
    pub suggested: Vec<usize>,
    pub blocked: Vec<usize>,
    pub outside: Vec<usize>,
    /// Independently read option panels in display order, for the formal recognition fallback.
    pub fallback_panels: Vec<FallbackPanel>,
    pub treasury: Option<TreasuryWitness>,
}

impl EventEvidence {
    pub(crate) fn opening_remove_two(&self, cfg: &EventConfig) -> bool {
        self.messenger && !cfg.collecting && cfg.opening_policy == OpeningPolicy::RemoveTwo
    }

    fn options_ready(&self, layout: usize) -> bool {
        self.options.len() == layout && self.options.iter().all(|option| option.available.is_some())
    }

    fn folded(&self) -> bool {
        self.title_folded || self.title == EventTitle::Collapsed
    }

    // A shared heading (e.g. the treasury entrance and exit) can't improve
    // on a fully bound ordinary option. Keep normal ranking and confirmation.
    fn single_choice_clear(&self, layout: usize) -> bool {
        layout == 1
            && self.identity == EventIdentity::Verified
            && self.stage.is_some()
            && !self.option_variant
            && !self.partial
            && self.panel_safety(1) == EventPanelSafety::Ordinary
            && matches!(self.options.as_slice(), [option] if option.available == Some(true))
    }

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
    pub declaration_reason: Option<String>,
    pub declaration_stage: Option<EventStageId>,
    pub text_review: Option<EventTextReview>,
    pub fallback_ocr_lines: Option<Vec<Vec<String>>>,
    /// Available options independently verified as exits, when only such exits are allowed.
    pub safe_exits: Option<usize>,
    pub recovery_reason: Option<&'static str>,
}

impl EventDecision {
    pub(crate) fn annotate_declaration(
        &mut self,
        step: &EngineStep,
        view: &EventEvidence,
        config: &EventConfig,
        ledger: &GoalLedger,
        s3_event_gear_first: bool,
    ) {
        let EngineStep::Act(intent) = step else {
            return;
        };
        if intent.action != ActionTag::EventChoice
            || self
                .choice
                .as_ref()
                .is_some_and(|choice| choice.preference_rank.is_some())
        {
            return;
        }
        let target = || {
            ledger
                .event_equipment_targets(s3_event_gear_first)
                .filter(|(name, _)| view.declaration_equipment.contains(name))
                .min_by_key(|(_, rank)| *rank)
                .map(|(name, _)| name)
        };
        self.declaration_reason = if intent.input == InputCommand::Tap(DECLARATION_POINT) {
            Some(if config.declare_battle {
                "已设置优先战斗，选择宣战".into()
            } else {
                target().map_or_else(
                    || "为目标装备选择宣战".into(),
                    |name| format!("缺少{}，选择宣战", name.as_str()),
                )
            })
        } else if self.choice.is_some() && !view.declaration_equipment.is_empty() {
            match (view.can_declare_battle, target()) {
                (Some(true), None)
                    if GearSlot::ALL.into_iter().any(|slot| {
                        ledger.mark_reserved(slot)
                            && ledger
                                .gear_targets(slot)
                                .into_iter()
                                .any(|name| view.declaration_equipment.contains(name))
                    }) =>
                {
                    Some("为必达刻印预留部位，选择普通选项".into())
                }
                (Some(false), Some(_)) => Some("当前宣战按钮不可用，选择普通选项".into()),
                (None, Some(_)) => Some("宣战按钮尚未核实，选择普通选项".into()),
                _ => None,
            }
        } else {
            None
        };
        if self.declaration_reason.is_some() {
            self.declaration_stage.clone_from(&view.stage);
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventDecisionChoice {
    pub ordinal: usize,
    pub label: Option<String>,
    pub confirming: bool,
    pub fallback: bool,
    pub consensus: bool,
    /// One-based position in the player's saved preference list.
    pub preference_rank: Option<usize>,
    pub verified_default: bool,
    pub preference_conflict: bool,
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
    VerifiedFixed { preference_conflict: bool },
    Catalog,
    OpeningGlyph,
    OpeningNeutral,
    Preset,
    Fallback(FallbackPanel),
    TextChoice,
    Consensus,
    VisibleEquipment,
}

impl SelectionKind {
    fn is_verified_fixed(self) -> bool {
        matches!(self, Self::VerifiedFixed { .. })
    }

    fn is_text_choice(self) -> bool {
        matches!(
            self,
            Self::TextChoice | Self::Consensus | Self::VisibleEquipment
        )
    }
}

enum BoardPreference {
    Default,
    Shared(usize, usize),
    Conflict,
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
    declaration_rechecks: Option<(PageVisit, u8)>,
}

#[derive(Clone, Debug)]
struct EventBonusAttempt {
    event: Option<EventId>,
    stage: Option<EventStageId>,
    sent_at: u64,
    divine: bool,
    retried: bool,
    closed: bool,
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
    title_attempts: Vec<(u64, u64)>,
    unread_opening_sequence: Option<u64>,
    titleless_wait: Option<(usize, u64, u64)>,
    tunnel_record_sent: bool,
    dialogue: Option<DialogueReturn>,
    treasury: TreasuryRound,
    waypoint: Option<(PageVisit, bool)>,
    waypoint_story: Option<PageVisit>,
    confirmed_taboo_copy: bool,
    automatic_cards: Vec<GoalName>,
    opening_neutral: Option<NeutralTransition>,
    review_retry: Option<ReviewRetry>,
    event_bonus: Option<EventBonusAttempt>,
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

    pub(crate) fn has_pending_or_preferred_choice(
        &self,
        cfg: &EventConfig,
        view: &EventEvidence,
        layout: usize,
    ) -> bool {
        self.selection_active()
            || cfg.enabled
                && !view.partial
                && self.preferred_board_choice(cfg, view, layout).is_some()
    }

    pub(crate) fn scene_bonus(
        &mut self,
        ctx: &RuleContext,
        view: &EventEvidence,
        bonus: Option<EventBonus>,
    ) -> Option<RuleDecision> {
        if self.selection_active()
            || view.selected_ordinal.is_some()
            || view.escaping
            || view.other_transaction_pending
            || ctx.has_suspended
        {
            return None;
        }
        let divine = matches!(bonus, Some(EventBonus::DivineFlash(_)));
        if let Some(attempt) = &mut self.event_bonus {
            if attempt.closed {
                return None;
            }
            if bonus.is_none() && !attempt.divine {
                attempt.closed = true;
                return None;
            }
            if ctx.now_ms.saturating_sub(attempt.sent_at)
                < ActionTag::EventBadge.policy().timeout_ms
            {
                return Some(RuleDecision::Idle);
            }
            if attempt.retried || bonus.is_none() || divine != attempt.divine {
                attempt.closed = true;
                return None;
            }
            attempt.sent_at = ctx.now_ms;
            attempt.retried = true;
        } else {
            bonus?;
            self.event_bonus = Some(EventBonusAttempt {
                event: view.event_id.clone(),
                stage: view.stage.clone(),
                sent_at: ctx.now_ms,
                divine,
                retried: false,
                closed: false,
            });
        }
        bonus.map(|bonus| offer(ActionTag::EventBadge, bonus.point(), Completion::SamePage))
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
        let visible = |slot: usize| witness.visible[slot] == Some(true);
        let next = (0..positions.len())
            .filter(|&slot| visible(slot) && self.treasury.attempts[slot] < 2)
            .min_by_key(|&slot| self.treasury.attempts[slot]);
        if let Some(slot) = next {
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
            let spec = ActionSpec::transaction(ActionTag::TreasuryPickup, positions[slot], id)
                .expect("fixed treasury action");
            return Some(RewardPlan::tracked(
                spec,
                None,
                RewardProof::Treasury { slot: slot as u8 },
            ));
        }
        if (0..positions.len()).any(visible) {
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
        self.observe_transition(ctx, view);
        self.decide_observed(ctx, cfg, view)
    }

    // The round has already processed this frame before taking the action snapshot.
    pub(crate) fn decide_observed(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
    ) -> RuleDecision {
        if !ctx.frame.is_complete() || ctx.frame.page != PageId::Event {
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
        // Only reveal on entering a fresh, unselected board. Raising a
        // choice folds the heading again and belongs to continue_selection.
        if cfg.enabled
            && view.folded()
            && !view.single_choice_clear(layout)
            && let Some(action) = self.title(ctx, view)
        {
            return action;
        }
        if let Some(default) = view.verified_fixed_choice {
            let preferred = if cfg.enabled && !cfg.collecting {
                self.fixed_board_preference(cfg, view)
            } else {
                BoardPreference::Default
            };
            let ordinal = match preferred {
                BoardPreference::Shared(ordinal, _) => ordinal,
                _ => default,
            };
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
                let decision = self.select(
                    ctx,
                    view,
                    layout,
                    ordinal,
                    SelectionKind::VerifiedFixed {
                        preference_conflict: matches!(preferred, BoardPreference::Conflict),
                    },
                    None,
                );
                if let BoardPreference::Shared(_, rank) = preferred {
                    self.mark_preferred(rank);
                }
                decision
            } else {
                self.guard(ctx, cfg, view, "固定事件选项未核实推进")
            };
        }
        if !cfg.enabled {
            let ordinal = view.fixed.unwrap_or(if layout == 3 { 2 } else { 1 });
            return self.fixed(ctx, view, layout, ordinal);
        }
        self.choose_option(ctx, cfg, view, layout)
    }

    fn choose_opening_card(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        layout: usize,
        rarity: NeutralRarity,
    ) -> RuleDecision {
        if !view.options_ready(layout) {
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
        if let Some((index, _)) = option {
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
        }
    }

    fn choose_option(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        layout: usize,
    ) -> RuleDecision {
        let neutral = view.neutral_opening.filter(|_| !cfg.collecting);
        let neutral_messenger = neutral.is_some() && view.messenger;
        let verified = view.identity == EventIdentity::Verified;
        if let Some(rarity) = neutral {
            if verified
                && !view.partial
                && view
                    .stage
                    .as_ref()
                    .is_some_and(|s| OPENING_STAGES.contains(&s.as_str()))
            {
                return self.choose_opening_card(ctx, cfg, view, layout, rarity);
            }
            if view.messenger && (!verified || view.stage.is_none() || view.partial) {
                return self.guard(ctx, cfg, view, "开局中立卡事件未核实");
            }
        }
        if evidence_conflicts(self.rejected_id.as_ref(), view.event_id.as_ref()) {
            self.rejected.clear();
            self.rejected_id = None;
        } else if !self.rejected.is_empty() && self.rejected_id.is_none() {
            self.rejected_id.clone_from(&view.event_id);
        }
        let can_choose = !cfg.collecting
            && !view.partial
            && !view.other_transaction_pending
            && !ctx.has_suspended
            && (!view.needs_waypoint || view.waypoint_active)
            && (!view.messenger || cfg.opening_policy == OpeningPolicy::Auto);
        if can_choose {
            if let Some(((ordinal, rank), candidate)) =
                self.preferred_board_choice(cfg, view, layout)
            {
                return match candidate {
                    Some(candidate) => self.select_readable_preference(
                        ctx,
                        view,
                        layout,
                        (ordinal, rank),
                        candidate,
                    ),
                    None => self.select_preferred(ctx, view, layout, ordinal, rank),
                };
            }
            if !verified
                && !cfg.debug
                && !view.messenger
                && !view.configured_followup
                && view.fixed.is_none()
                && matches!(view.catalog_candidates.as_slice(), [_, _, ..])
                && let BoardPreference::Shared(ordinal, rank) =
                    self.fixed_board_preference(cfg, view)
            {
                let choice =
                    self.select(ctx, view, layout, ordinal, SelectionKind::Consensus, None);
                self.mark_preferred(rank);
                return choice;
            }
        }
        let declare = || {
            offer(
                ActionTag::EventChoice,
                DECLARATION_POINT,
                Completion::Departed,
            )
        };
        if cfg.declare_battle && !neutral_messenger {
            match view.can_declare_battle {
                None => return RuleDecision::Idle,
                Some(true) => return declare(),
                Some(false) => {}
            }
        }
        if can_choose
            && !view.messenger
            && view.fixed.is_none()
            && view.title_preset.is_none()
            && self.declaration_improves_choice(cfg, view)
        {
            if view.can_declare_battle == Some(true) {
                return declare();
            }
            // A previous read can justify rereading this board, but only a
            // currently available button authorizes the tap.
            if let Some(heading) = &mut self.heading
                && heading.board.is_some()
                && heading.board == view.board
                && let Some((visit, remaining)) = &mut heading.declaration_rechecks
                && *visit == ctx.visit
                && *remaining > 0
            {
                *remaining -= 1;
                return RuleDecision::Recover(Recovery::RecheckFrame);
            }
        }
        if let Some(ordinal) = view.fixed {
            return self.fixed(ctx, view, layout, ordinal);
        }
        if layout == 1
            && verified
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
        let options_verified = verified || !view.require_verified_options;
        if !cfg.collecting && view.messenger && options_verified {
            match cfg.opening_policy {
                OpeningPolicy::First => match view.options.first().and_then(|o| o.available) {
                    None => return RuleDecision::Idle,
                    Some(true) => {
                        return self.select(
                            ctx,
                            view,
                            layout,
                            1,
                            SelectionKind::OpeningGlyph,
                            None,
                        );
                    }
                    Some(false) => {}
                },
                OpeningPolicy::RemoveTwo if layout == 3 => {
                    if let Some(index) = view
                        .options
                        .iter()
                        .take(3)
                        .position(|o| o.opening_remove_two && o.available == Some(true))
                    {
                        return self.select(
                            ctx,
                            view,
                            layout,
                            index + 1,
                            SelectionKind::OpeningGlyph,
                            Some(2),
                        );
                    }
                }
                _ => {}
            }
        }
        let remove_two = view.opening_remove_two(cfg);
        if layout == 1
            && !options_verified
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
        if !neutral_messenger
            && options_verified
            && !remove_two
            && let Some(ordinal) = view.title_preset
        {
            return self.select(ctx, view, layout, ordinal, SelectionKind::Preset, None);
        }
        self.choose_from_text(ctx, cfg, view, layout)
    }

    fn choose_from_text(
        &mut self,
        ctx: &RuleContext,
        cfg: &EventConfig,
        view: &EventEvidence,
        layout: usize,
    ) -> RuleDecision {
        let remove_two = view.opening_remove_two(cfg);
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
        // Folded headings were handled before selecting a fresh option.
        if !view.folded()
            && (view.identity != EventIdentity::Verified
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
            if !cfg.debug && !view.partial && !view.other_transaction_pending && !ctx.has_suspended
            {
                if !view.messenger
                    && let Some(ordinal) = self.visible_equipment_option(cfg, view, layout)
                {
                    return self.select(
                        ctx,
                        view,
                        layout,
                        ordinal,
                        SelectionKind::VisibleEquipment,
                        None,
                    );
                }
                if let Some(ordinal) = self.consensus(cfg, view) {
                    return self.select(ctx, view, layout, ordinal, SelectionKind::Consensus, None);
                }
            }
            return self.fallback(ctx, cfg, view, layout);
        }
        if !view.options_ready(layout) {
            return if remove_two {
                self.unread_opening(ctx, cfg, view)
            } else {
                self.guard(ctx, cfg, view, "事件选项数量或可用状态冲突")
            };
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

    fn new_visit(&mut self, ctx: &RuleContext) {
        self.visit = Some(ctx.visit);
        self.began_ms = ctx.now_ms;
        self.review_retry = None;
        if self.heading.is_none() {
            self.title_revealed = false;
            self.title_attempts.clear();
        }
        self.unread_opening_sequence = None;
        self.titleless_wait = None;
        self.tunnel_record_sent = false;
    }

    fn remembered_title(&self, layout: u16, view: &EventEvidence) -> Option<&str> {
        self.heading
            .as_ref()
            .filter(|heading| heading.matches(layout, view))?
            .title
            .as_deref()
    }

    fn observe_heading(&mut self, layout: u16, visit: PageVisit, view: &EventEvidence) {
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
            declaration_rechecks: None,
        });
        if heading.title.is_none() && !view.folded() {
            heading.title = view.observed_title().map(str::to_owned);
        }
        heading.board = heading.board.or(view.board);
        if view.board.is_some() && view.can_declare_battle == Some(true) {
            heading.declaration_rechecks = Some((visit, REVIEW_RETRIES));
        }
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
            _ if view.folded()
                && !self.title_revealed
                && view.selected_ordinal.is_none()
                && view.selected != SelectionProof::Selected
                && !ctx.has_suspended
                && !view.other_transaction_pending =>
            {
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
        let mut candidates = view
            .fallback_panels
            .iter()
            .enumerate()
            .filter(|(index, panel)| {
                panel.available
                    && (!view.require_verified_options || panel.safe_exit)
                    && !self.rejected.contains(&(index + 1))
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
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
        if !matches!(view.catalog_candidates.as_slice(), [_, _, ..]) {
            return None;
        }
        let mut choices = view.catalog_candidates.iter();
        let proposal = |candidate: &EventCandidate| {
            self.preferred_option(cfg, view, Some(&candidate.stage), &candidate.options)
                .map(|(ordinal, _)| ordinal)
                .or_else(|| self.rank_options(cfg, view, &candidate.options))
        };
        let first = proposal(choices.next()?)?;
        choices
            .all(|candidate| proposal(candidate) == Some(first))
            .then_some(first)
    }

    fn fixed_board_preference(&self, cfg: &EventConfig, view: &EventEvidence) -> BoardPreference {
        let mut choices = view.catalog_candidates.iter().filter_map(|candidate| {
            self.preferred_option(cfg, view, Some(&candidate.stage), &candidate.options)
        });
        let Some((ordinal, mut rank)) = choices.next() else {
            return BoardPreference::Default;
        };
        let mut matched = 1;
        for (other, other_rank) in choices {
            if other != ordinal {
                return BoardPreference::Conflict;
            }
            rank = rank.max(other_rank);
            matched += 1;
        }
        if matched == view.catalog_candidates.len() {
            BoardPreference::Shared(ordinal, rank)
        } else {
            BoardPreference::Default
        }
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

    fn best_option(&self, cfg: &EventConfig, view: &EventEvidence) -> Option<usize> {
        self.rank_options(cfg, view, &view.options)
    }

    fn preferred_board_choice<'a>(
        &self,
        cfg: &EventConfig,
        view: &'a EventEvidence,
        layout: usize,
    ) -> Option<((usize, usize), Option<&'a EventCandidate>)> {
        if view.identity == EventIdentity::Verified {
            if view.options.len() != layout {
                return None;
            }
            return self
                .preferred_option(cfg, view, view.stage.as_ref(), &view.options)
                .map(|choice| (choice, None));
        }
        let [candidate] = view.catalog_candidates.as_slice() else {
            return None;
        };
        if candidate.options.len() != layout
            || view.messenger
            || view.configured_followup
            || !matches!(
                view.text_review.as_ref().and_then(|review| review.issue),
                Some(EventReviewIssue::IncompleteOptions | EventReviewIssue::AmbiguousOrder)
            )
        {
            return None;
        }
        self.readable_preference(cfg, view, candidate)
            .map(|choice| (choice, Some(candidate)))
    }

    fn preferred_option(
        &self,
        cfg: &EventConfig,
        view: &EventEvidence,
        stage: Option<&EventStageId>,
        options: &[EventOption],
    ) -> Option<(usize, usize)> {
        let preferred = cfg.preferred.get(stage?)?;
        preferred.iter().enumerate().find_map(|(rank, id)| {
            options.iter().enumerate().find_map(|(index, option)| {
                let ordinal = index + 1;
                (option.key == *id
                    && option.available == Some(true)
                    && !self.rejected.contains(&ordinal)
                    && !view.blocked.contains(&ordinal)
                    && (!cfg.smart || !option.repeats || view.outside.contains(&ordinal)))
                .then_some((ordinal, rank + 1))
            })
        })
    }

    fn readable_preference(
        &self,
        cfg: &EventConfig,
        view: &EventEvidence,
        candidate: &EventCandidate,
    ) -> Option<(usize, usize)> {
        let (ordinal, rank) =
            self.preferred_option(cfg, view, Some(&candidate.stage), &candidate.options)?;
        if view
            .text_review
            .as_ref()
            .is_some_and(|review| review.issue == Some(EventReviewIssue::AmbiguousOrder))
            && view.panel_safety(ordinal) == EventPanelSafety::Unread
        {
            return None;
        }
        let prior = &cfg.preferred.get(&candidate.stage)?[..rank - 1];
        prior
            .iter()
            .all(|key| {
                candidate.options.iter().enumerate().any(|(i, option)| {
                    option.key == *key
                        && (option.available == Some(false)
                            || self.rejected.contains(&(i + 1))
                            || view.blocked.contains(&(i + 1)))
                })
            })
            .then_some((ordinal, rank))
    }

    fn visible_equipment_option(
        &self,
        cfg: &EventConfig,
        view: &EventEvidence,
        layout: usize,
    ) -> Option<usize> {
        let has_preference = |stage: &EventStageId| {
            cfg.preferred
                .get(stage)
                .is_some_and(|list| !list.is_empty())
        };
        if cfg.equipment_targets.is_empty()
            || cfg.collecting
            || view.options.len() != layout
            || !view.outside.is_empty()
            || !view.seasonal.is_empty()
            || if view.catalog_candidates.is_empty() {
                view.equipment_preference_scope.as_ref().map_or_else(
                    || !cfg.preferred.is_empty(),
                    |stages| stages.iter().any(has_preference),
                )
            } else {
                view.catalog_candidates
                    .iter()
                    .any(|candidate| has_preference(&candidate.stage))
            }
        {
            return None;
        }
        view.options
            .iter()
            .enumerate()
            .filter_map(|(i, option)| {
                let ordinal = i + 1;
                let wanted = cfg
                    .equipment_targets
                    .get(option.visible_equipment.as_ref()?)?;
                (option.available == Some(true)
                    && view.panel_safety(ordinal) == EventPanelSafety::Ordinary
                    && view.panel_boards.get(i).is_some_and(Option::is_some)
                    && !view.blocked.contains(&ordinal)
                    && !self.rejected.contains(&ordinal))
                .then_some((*wanted, ordinal))
            })
            .min()
            .map(|(_, ordinal)| ordinal)
    }

    fn rank_options(
        &self,
        cfg: &EventConfig,
        view: &EventEvidence,
        options: &[EventOption],
    ) -> Option<usize> {
        self.ranked_option(cfg, view, options, false)
            .map(|(_, ordinal)| ordinal)
    }

    fn ranked_option(
        &self,
        cfg: &EventConfig,
        view: &EventEvidence,
        options: &[EventOption],
        defer_seasonal: bool,
    ) -> Option<([i64; 7], usize)> {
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
            let Some(rank) = score(cfg, view, option, ordinal, defer_seasonal) else {
                continue;
            };
            if best.as_ref().is_none_or(|(current, _)| rank < *current) {
                best = Some((rank, ordinal));
            }
        }
        best
    }

    fn declaration_improves_choice(&self, cfg: &EventConfig, view: &EventEvidence) -> bool {
        let Some(&priority) = view
            .declaration_equipment
            .iter()
            .filter_map(|name| cfg.equipment_targets.get(name))
            .min()
        else {
            return false;
        };
        // At the same equipment tier, keep a direct ordinary choice ahead of combat.
        let declaration_rank = equipment_score(priority, EquipmentAccess::Followup, 0);
        let better_than = |options| {
            self.ranked_option(cfg, view, options, cfg.s3_declaration_before_engraving)
                .is_none_or(|(rank, _)| declaration_rank < rank)
        };
        if view.identity == EventIdentity::Verified {
            better_than(&view.options)
        } else {
            !cfg.debug
                && !view.configured_followup
                && matches!(view.catalog_candidates.as_slice(), [_, _, ..])
                && view.catalog_candidates.iter().all(|candidate| {
                    cfg.preferred
                        .get(&candidate.stage)
                        .is_none_or(Vec::is_empty)
                        && better_than(&candidate.options)
                })
        }
    }
}

pub(crate) fn waypoint_reward_page(frame: FrameSnapshot) -> bool {
    frame.page == PageId::EquipmentOffer
        || frame.page == PageId::EquipmentRecipient && frame.subtype.unwrap_or(0) == 0
}

fn waypoint_activation(view: &EventEvidence, option: &EventOption, index: usize) -> bool {
    let id = view.event_id.as_ref().map(EventId::as_str);
    if id == Some("waypoint-activate") || option.key.as_str() == "uk_sys_s00_99_s1" {
        return true;
    }
    let title = view.observed_title().or(view.name.as_deref());
    let option = option.label.as_deref().or_else(|| {
        view.observed_options()
            .get(index)
            .and_then(Option::as_deref)
    });
    (id == Some("uk_sys_s00_99") || matches!(title.map(str::trim), Some("航路点" | "传送点")))
        && matches!(option.map(str::trim), Some("激活航路点" | "激活传送点"))
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum EquipmentAccess {
    Direct,
    Followup,
    Conditional,
}

fn equipment_score(
    (priority, tier): (u8, usize),
    access: EquipmentAccess,
    ordinal: i64,
) -> [i64; 7] {
    [
        2,
        i64::from(priority),
        tier as i64,
        access as i64,
        ordinal,
        0,
        0,
    ]
}

fn score(
    cfg: &EventConfig,
    view: &EventEvidence,
    row: &EventOption,
    ordinal: usize,
    defer_seasonal: bool,
) -> Option<[i64; 7]> {
    let ord = ordinal as i64;
    if let Some(rank) = view.outside.iter().position(|index| *index == ordinal) {
        return Some([-1, rank as i64, ord, 0, 0, 0, 0]);
    }
    if cfg.smart && row.repeats {
        return None;
    }
    if !defer_seasonal && let Some(rank) = view.seasonal.iter().position(|index| *index == ordinal)
    {
        return Some([1, rank as i64, ord, 0, 0, 0, 0]);
    }
    if let Some((priority, access)) = row
        .direct
        .equipment
        .iter()
        .map(|name| {
            let access = if row.conditional_equipment.contains(name) {
                EquipmentAccess::Conditional
            } else {
                EquipmentAccess::Direct
            };
            (name, access)
        })
        .chain(
            row.downstream
                .equipment
                .iter()
                .map(|name| (name, EquipmentAccess::Followup)),
        )
        .filter_map(|(name, access)| {
            cfg.equipment_targets
                .get(name)
                .map(|value| (*value, access))
        })
        .min()
    {
        return Some(equipment_score(priority, access, ord));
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
    if !cfg.smart
        && let Some(rank) = view.suggested.iter().position(|index| *index == ordinal)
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
mod neutral_event_tests;
