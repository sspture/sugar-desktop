//! Confirmed-frame dispatcher for headless Sugar rounds. A host supplies typed visual evidence and delivers intents.
use crate::{
    ActionIntent, ActionSpec, ActionTag, AttemptId, BoardFingerprint, Completion, CrystalSpend,
    DeliveryReport, Engine, EngineConfig, EngineEvent, EngineStep, FrameSnapshot, GoalError,
    GoalLedger, GoalReceipt, GoalStatus, PageId, ReceiptEvidence, RuleDecision, TransactionId,
    codex_entry::{CodexConfig, CodexEvidence, CodexModal, CodexState},
    desire_shop::{DesireShopEvidence, DesireShopState},
    dice::DiceEvidence,
    entry::{EntryConfig, EntryEvidence, EntryState, EntryStop, ReconnectKind, RunEvidence},
    power_handlers::{MemoryAssignment, PowerConfig, PowerEvidence, PowerState},
    reward_cards::{CardsConfig, CardsEvidence, CardsState, RemovalRequest, RemovalSource},
    reward_equipment::{EquipmentConfig, EquipmentEvidence, EquipmentState},
    reward_flow::{RewardCommit, RewardReadback},
    reward_handlers::{
        RecipientConfig, RecipientEvidence, RecipientShop, RecipientState, RecipientTarget,
        RecipientTitle, RemovalLock,
    },
    route_events::RouteEvents,
    route_handlers::{RouteConfig, RouteObservation, Routes, required_unavailable},
    route_map::{FloorProgress, RouteMap},
    route_safety::RouteSafety,
    route_shop::{RouteShop, ShopItemKind},
    rules_common::{
        CommonConfig, CommonObservation, CommonState, ESCAPE_CONFIRM, ESCAPE_MENU, ModalMeaning,
        decide_common_after_priority, decide_common_priority, escape_destination,
    },
    seasons::{Season, SeasonConfig, SeasonEvidence, SeasonState},
};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
};

const ROUND_RESTART_WINDOW_MS: u64 = 12_000;
const MODAL_CAUSE_WINDOW_MS: u64 = 3_000;

#[derive(Clone, Debug, Default)]
pub struct RoundConfig {
    pub disable_route_survey: bool,
    pub common: CommonConfig,
    pub routes: RouteConfig,
    pub cards: CardsConfig,
    pub equipment: EquipmentConfig,
    pub recipient: RecipientConfig,
    pub power: PowerConfig,
    pub entry: EntryConfig,
    pub codex: CodexConfig,
    pub season: SeasonConfig,
    pub neutral: crate::opening_neutral::NeutralCatalog,
    pub neutral_season: Option<u8>,
    pub neutral_event_map: Option<String>,
    pub neutral_event_season: Option<u8>,
    pub entered_codex: Option<crate::codex_entry::CodexDetails>,
}

impl RoundConfig {
    pub fn run_element(&self) -> Option<u8> {
        self.entered_codex.map_or(
            self.neutral_event_season.or(self.neutral_season),
            |actual| actual.element,
        )
    }

    pub fn run_season(&self) -> Season {
        self.entered_codex.map_or(self.season.season, |actual| {
            actual
                .element
                .map_or(Season::Unspecified, Season::from_element)
        })
    }

    pub fn run_map(&self) -> Option<&str> {
        match self.entered_codex {
            Some(actual) => actual
                .map
                .and_then(|id| self.codex.maps.get(usize::from(id.checked_sub(1)?)))
                .map(|map| map.name.as_str()),
            None => self.neutral_event_map.as_deref(),
        }
    }

    fn run_season_config(&self) -> std::borrow::Cow<'_, SeasonConfig> {
        if self.entered_codex.is_none() {
            return std::borrow::Cow::Borrowed(&self.season);
        }
        let mut config = self.season.clone();
        config.season = self.run_season();
        config.event_season = config.season;
        std::borrow::Cow::Owned(config)
    }
}

#[derive(Clone, Debug)]
pub struct GoalGrant {
    pub expected: ReceiptEvidence,
    pub fact: GoalReceipt,
}

#[derive(Clone, Debug, Default)]
pub struct RoundObservation {
    pub common: CommonObservation,
    /// Modal lines from the already executed OCR pass, for screenshot diagnostics.
    pub dialog_ocr_lines: Vec<String>,
    pub route: RouteObservation,
    pub grant: Option<GoalGrant>,
    pub reward_readback: RewardReadback,
    pub dice: DiceEvidence,
    pub crystal_spend: Option<CrystalSpend>,
    pub desire_shop: DesireShopEvidence,
    pub shop_item_names: [Option<crate::GoalName>; 5],
    pub cards: CardsEvidence,
    pub equipment: EquipmentEvidence,
    pub recipient: RecipientEvidence,
    pub power: PowerEvidence,
    pub entry: EntryEvidence,
    pub codex: CodexEvidence,
    pub season: SeasonEvidence,
}

#[derive(Debug)]
pub struct RoundStep {
    pub engine: EngineStep,
    pub event_decision: Option<crate::route_events::EventDecision>,
    pub route_decision: Option<crate::route_survey_runtime::RouteDecision>,
    pub goals: GoalStatus,
    pub grant: Option<Result<bool, GoalError>>,
    pub grants: Vec<Result<bool, GoalError>>,
    pub completed_run: Option<EntryStop>,
}

#[derive(Clone, Copy)]
enum RouteDomain {
    Map,
    Event,
    Shop,
    Safety,
}

enum RouteChange {
    Map(Box<RouteMap>),
    Event(Box<RouteEvents>),
    Shop(Box<RouteShop>),
    Safety(Box<RouteSafety>),
}
impl RouteDomain {
    fn from_scene(page: PageId, route: &RouteObservation) -> Option<Self> {
        match page {
            PageId::Route => Some(Self::Map),
            PageId::Event => Some(Self::Event),
            PageId::Shop => Some(Self::Shop),
            PageId::Safety => Some(Self::Safety),
            PageId::Confirmation
                if route.shop.refresh_confirmation.is_some() || route.shop.free_refresh_owned =>
            {
                Some(Self::Shop)
            }
            PageId::NetworkDialog if route.safety.meditation_dialog_verified => Some(Self::Safety),
            _ => None,
        }
    }

    fn capture(self, routes: &Routes) -> RouteChange {
        match self {
            Self::Map => RouteChange::Map(Box::new(routes.map.clone())),
            Self::Event => RouteChange::Event(Box::new(routes.events.clone())),
            Self::Shop => RouteChange::Shop(Box::new(routes.shop.clone())),
            Self::Safety => RouteChange::Safety(Box::new(routes.safety.clone())),
        }
    }
}
impl RouteChange {
    fn restore(self, routes: &mut Routes) {
        match self {
            Self::Map(value) => routes.map = *value,
            Self::Event(value) => routes.events = *value,
            Self::Shop(value) => routes.shop = *value,
            Self::Safety(value) => routes.safety = *value,
        }
    }
}

enum RewardChange {
    Cards(Box<CardsState>),
    Gear(Box<EquipmentState>),
    Recipient(Box<RecipientState>),
    Power(Box<PowerState>),
    Desire(Box<DesireShopState>),
    Entry(Box<EntryState>),
    Codex(Box<CodexState>),
    Season(Box<SeasonState>),
}

impl RewardChange {
    fn restore(self, round: &mut Round) {
        match self {
            Self::Cards(state) => round.cards = *state,
            Self::Gear(state) => round.equipment = *state,
            Self::Recipient(state) => round.recipient = *state,
            Self::Power(state) => round.power = *state,
            Self::Desire(state) => round.desire_shop = *state,
            Self::Entry(state) => round.entry = *state,
            Self::Codex(state) => round.codex = *state,
            Self::Season(state) => round.season = *state,
        }
    }
}

pub struct Round {
    pub engine: Engine,
    pub common: CommonState,
    pub routes: Routes,
    pub goals: GoalLedger,
    pub config: RoundConfig,
    route_undo: BTreeMap<AttemptId, RouteChange>,
    rewards_undo: BTreeMap<AttemptId, RewardChange>,
    memory_assignment: Option<MemoryAssignment>,
    reward_commit: BTreeMap<AttemptId, RewardCommit>,
    pub cards: CardsState,
    pub equipment: EquipmentState,
    pub recipient: RecipientState,
    pub power: PowerState,
    pub desire_shop: DesireShopState,
    pub entry: EntryState,
    pub codex: CodexState,
    pub season: SeasonState,
    route_survey: crate::route_survey_runtime::SurveyRuntime,
    team_start: Option<(AttemptId, u64)>,
    codex_entry_pending: Option<(AttemptId, u64, crate::codex_entry::CodexDetails)>,
    confirmed_entry: Option<EntrySignature>,
    next_transaction: Option<u64>,
    restart_round_on_stall: bool,
    round_restart_until: Option<u64>,
    modal_trigger: Option<ModalTrigger>,
}

#[derive(Clone, Copy)]
struct ModalTrigger {
    source: PageId,
    subtype: Option<u16>,
    action: ActionTag,
    attempt: AttemptId,
    at_ms: u64,
    sent: bool,
    shop_refresh: bool,
}

impl ModalTrigger {
    fn may_confirm_free(self) -> bool {
        use ActionTag::*;
        use PageId::*;
        matches!(
            (self.source, self.subtype, self.action),
            (
                CardOffer
                    | TrainingCard
                    | Conversion
                    | OpeningDestiny
                    | EquipmentOffer
                    | MemoryOffer
                    | MemoryReplacement
                    | MaskOffer
                    | MaskEngraving
                    | FlashList
                    | CopyList
                    | DesireReward,
                _,
                SkipReward,
            ) | (CardRecipient, None | Some(0 | 1), SkipReward)
                | (
                    EquipmentRecipient,
                    None | Some(0),
                    SkipReward | RefineFreeEquipment
                )
                | (EquipmentOffer, _, RefineFreeEquipment)
                | (GearEngraving, _, GearEngravingSkip)
                | (FlashEffect | FlashEffectNext, _, FlashEffectSkip)
                | (DesireReward, _, DesireLeave | DesireInheritSkip)
                | (Safety, _, SafetySkip)
                | (Shop, _, LeaveShop)
                | (Escape, _, EscapeConfirm)
                | (Settlement, _, SettlementContinue)
                | (ExplorationResult, _, ExplorationResultContinue)
                | (Workshop, _, WorkshopLeave)
        )
    }

    fn removal(self) -> bool {
        self.source == PageId::Removal
            && matches!(
                self.action,
                ActionTag::SkipReward
                    | ActionTag::RemovalSafeSkip
                    | ActionTag::RemovalConfirm
                    | ActionTag::RemovalPartialConfirm
            )
    }

    fn skipped_removal(self) -> bool {
        self.source == PageId::Removal
            && matches!(
                self.action,
                ActionTag::SkipReward | ActionTag::RemovalSafeSkip
            )
    }
}

fn loop_fingerprint(evidence: impl Hash) -> u64 {
    let mut hash = DefaultHasher::new();
    evidence.hash(&mut hash);
    hash.finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EntrySignature {
    chapter: crate::entry::Chapter,
    difficulty: crate::entry::SeasonDifficulty,
    target: crate::codex_entry::CodexTarget,
    slot: crate::codex_entry::CodexSlot,
    element: u8,
}

impl From<&RoundConfig> for EntrySignature {
    fn from(config: &RoundConfig) -> Self {
        Self {
            chapter: config.entry.chapter,
            difficulty: config.entry.difficulty,
            target: config.codex.target,
            slot: config.codex.slot,
            element: config.codex.regular_element,
        }
    }
}

impl Round {
    pub fn new(engine: EngineConfig, config: RoundConfig, goals: GoalLedger, now_ms: u64) -> Self {
        Self::with_engine(Engine::new(engine, now_ms), config, goals)
    }

    fn with_engine(engine: Engine, mut config: RoundConfig, goals: GoalLedger) -> Self {
        if let Some(target) = &config.season.s1.taboo_target {
            config.cards.taboo = Some(target.clone());
            config.recipient.taboo = Some(target.clone());
        }
        let mut cards = CardsState::default();
        cards.start_round();
        Self {
            engine,
            common: CommonState::default(),
            routes: Routes::default(),
            goals,
            config,
            route_undo: BTreeMap::new(),
            rewards_undo: BTreeMap::new(),
            equipment: EquipmentState::default(),
            recipient: RecipientState::default(),
            power: PowerState::default(),
            desire_shop: DesireShopState::default(),
            entry: EntryState::default(),
            codex: CodexState::default(),
            season: SeasonState::default(),
            route_survey: Default::default(),
            team_start: None,
            codex_entry_pending: None,
            confirmed_entry: None,
            memory_assignment: None,
            reward_commit: BTreeMap::new(),
            cards,
            next_transaction: Some(1),
            restart_round_on_stall: false,
            round_restart_until: None,
            modal_trigger: None,
        }
    }

    /// Start a new run and discard results belonging to the previous run.
    pub fn restart(&mut self, now_ms: u64, initial_goals: &GoalLedger) {
        self.reset_for_start(now_ms, None, self.config.clone(), initial_goals.clone());
    }

    pub fn restart_with_config(
        &mut self,
        now_ms: u64,
        engine: EngineConfig,
        config: RoundConfig,
        goals: GoalLedger,
    ) {
        self.reset_for_start(now_ms, Some(engine), config, goals);
    }

    pub fn enable_round_restart_on_stall(&mut self) {
        self.restart_round_on_stall = true;
    }

    pub fn begin_loop_round_restart(
        &mut self,
        intent: crate::RecoveryIntent,
    ) -> Option<EngineStep> {
        if !self.restart_round_on_stall || intent.reason != crate::Recovery::RepeatedPageLoop {
            return None;
        }
        let step = self.engine.begin_round_restart(intent.ticket?, false)?;
        self.round_restart_until =
            Some(self.engine.now_ms().saturating_add(ROUND_RESTART_WINDOW_MS));
        self.modal_trigger = None;
        Some(step)
    }

    fn reset_for_start(
        &mut self,
        now_ms: u64,
        engine: Option<EngineConfig>,
        config: RoundConfig,
        goals: GoalLedger,
    ) {
        let last_entry = self
            .confirmed_entry
            .unwrap_or_else(|| EntrySignature::from(&self.config));
        let entry_changed = last_entry != EntrySignature::from(&config);
        let mut next = Self::with_engine(self.engine.restart(now_ms, engine), config, goals);
        if entry_changed || self.entry.requires_home() {
            next.entry.require_entry_recheck();
            next.config.entered_codex = None;
        } else {
            next.config.entered_codex = self.config.entered_codex;
            next.codex_entry_pending = self.codex_entry_pending;
            next.confirmed_entry = self.confirmed_entry;
        }
        next.next_transaction = self.next_transaction;
        next.restart_round_on_stall = self.restart_round_on_stall;
        *self = next;
    }

    pub fn route_chart(&self) -> Option<crate::route_survey_runtime::RouteChart> {
        self.route_survey.chart().map(|mut chart| {
            chart.season = self.config.run_season();
            chart
        })
    }

    pub fn set_route_navigation(&mut self, enabled: bool) {
        self.config.disable_route_survey = !enabled;
        if !enabled {
            self.route_survey.disable();
        }
    }

    pub fn on_frame(
        &mut self,
        now_ms: u64,
        mut frame: FrameSnapshot,
        original: &RoundObservation,
    ) -> RoundStep {
        let mut dice = original.dice;
        dice.linked_dice |= self
            .routes
            .last_frame
            .is_some_and(|anchor| anchor.page == PageId::Dice);
        frame = original.season.normalize(dice.normalize(frame));
        if frame.page == PageId::Unknown
            && self.route_survey.observes_expanded()
            && original.season.s1.expanded_controls_verified
            && !frame.flags.network_retry
            && !frame.flags.overlay_incomplete
        {
            frame.page = PageId::ExpandedMap;
            frame.quality = crate::FrameQuality::Known;
            frame.rotation = original.season.s1.expanded_rotation.or(frame.rotation);
        }
        if frame.page == PageId::Unknown {
            frame.flags.route_survey_exit = self
                .route_survey
                .release_if_unclassified(now_ms, self.config.disable_route_survey);
        }
        frame.flags.crystal_spend = frame
            .flags
            .crystal_spend
            .or(original.crystal_spend)
            .or_else(|| dice.crystal_spend(frame));
        frame.flags.blank_flash |= original.cards.flash_blank_candidate
            && matches!(frame.page, PageId::FlashEffect | PageId::FlashEffectNext);
        let last_exhausted = self.engine.last_exhausted();
        original.route.normalize_treasury(&mut frame);
        let source = self.engine.business_page();
        let trigger = self.modal_trigger.filter(|trigger| {
            trigger.sent
                && now_ms.saturating_sub(trigger.at_ms) <= MODAL_CAUSE_WINDOW_MS
                && (source == Some(trigger.source) || crate::is_interrupt_page(trigger.source))
        });
        let meaning = original.common.modal.ocr_meaning;
        let codex_modal = match (meaning, original.codex.modal) {
            (Some(ModalMeaning::CodexObservation), _) | (None, Some(CodexModal::Observation))
                if trigger.is_some_and(|cause| {
                    matches!(
                        (cause.source, cause.action),
                        (PageId::SeasonList, ActionTag::SeasonObservation)
                            | (PageId::CodexChoice, ActionTag::CodexReroll)
                    )
                }) =>
            {
                Some(CodexModal::Observation)
            }
            (Some(ModalMeaning::CodexGod), _) | (None, Some(CodexModal::GodNoStorage))
                if trigger.is_some_and(|cause| {
                    matches!(
                        (cause.source, cause.action),
                        (
                            PageId::CodexChoice | PageId::CodexReward,
                            ActionTag::CodexStore | ActionTag::RewardCodexProvisional
                        )
                    )
                }) =>
            {
                Some(CodexModal::GodNoStorage)
            }
            _ => None,
        };
        if codex_modal == Some(CodexModal::Observation)
            && self.codex.observation_pending()
            && frame.page == PageId::Unknown
            && !frame.flags.network_retry
            && !frame.flags.overlay_incomplete
        {
            frame.page = PageId::NetworkDialog;
            frame.quality = crate::FrameQuality::Known;
        }
        frame.board = frame
            .board
            .or_else(|| original.codex.source_board(frame.page));
        frame.flags.loop_fingerprint = (match frame.page {
            PageId::Confirmation | PageId::NetworkDialog => {
                original.common.modal.ocr_body_fingerprint
            }
            PageId::Shop => original
                .route
                .shop
                .stock
                .or(original.route.shop.shelf_art)
                .map(|stock| {
                    loop_fingerprint((
                        stock,
                        original.route.shop.free_remaining,
                        original.route.shop.credits,
                    ))
                }),
            PageId::CardOffer | PageId::TrainingCard => {
                let titles = original.cards.offered.each_ref().map(|card| match card {
                    crate::reward_cards::CardIdentity::Named(name) => Some(name.as_str()),
                    _ => None,
                });
                titles
                    .iter()
                    .all(Option::is_some)
                    .then(|| loop_fingerprint(titles))
            }
            _ => None,
        })
        .or(frame.flags.loop_fingerprint);
        if frame.board.is_none() {
            frame.board = match frame.page {
                PageId::Story => original.common.story_board,
                PageId::Event => original.route.event.board.or_else(|| {
                    original.route.event.treasury.map(|treasury| {
                        BoardFingerprint(match treasury.layout {
                            crate::reward_flow::TreasuryLayout::Live => 0x7472656173757279,
                            crate::reward_flow::TreasuryLayout::Legacy => 0x7472656173757278,
                        })
                    })
                }),
                PageId::DesireReward => original
                    .desire_shop
                    .stage
                    .map(|stage| BoardFingerprint(0x4445534952450000 + stage as u64)),
                PageId::Formation => {
                    original
                        .entry
                        .mode
                        .zip(original.entry.mode_phase)
                        .map(|(mode, phase)| {
                            BoardFingerprint(
                                0x7465_616d_0000_0000 + u64::from(phase) * 2 + mode as u64,
                            )
                        })
                }
                PageId::Battle => original.common.battle.enemy_info.map(|info| {
                    let needs_declaration = original
                        .common
                        .battle
                        .declaration_sample
                        .or(original.common.battle.declaration_needed)
                        .unwrap_or(false);
                    BoardFingerprint(if info {
                        1
                    } else if needs_declaration {
                        2
                    } else {
                        0
                    })
                }),
                _ => None,
            };
        }
        let shop_receipt = (now_ms >= self.engine.now_ms())
            .then(|| self.routes.receipt(frame, &original.route))
            .flatten();
        if frame
            .receipt
            .is_some_and(|receipt| receipt.action == crate::ActionTag::ShopRefreshConfirm)
        {
            frame.receipt = None;
        }
        if frame.receipt.is_none() {
            frame.receipt = self
                .common
                .receipt_evidence(frame, &original.common)
                .or(shop_receipt);
        }
        let mut prepared = None;
        let mut undo = None;
        let mut rewards_undo = None;
        let mut reward_commit = None;
        let mut began_new_run = false;
        while let Some(next) = self.next_transaction
            && self.engine.transaction_spent(TransactionId(next))
        {
            self.next_transaction = next.checked_add(1);
        }
        let id = self.next_transaction.map(TransactionId);
        let mut readback = original.reward_readback.clone();
        readback.merge(&original.cards.readback);
        readback.merge(&original.recipient.readback);
        let removal_text_owned = trigger.is_some_and(|cause| {
            cause.removal()
                && if cause.skipped_removal() {
                    meaning == Some(ModalMeaning::RemovalSkip)
                        || meaning == Some(ModalMeaning::Ordinary)
                            && original.common.modal.free_card_skip_confirm.is_some()
                } else {
                    meaning == Some(ModalMeaning::Removal)
                }
        });
        if source != Some(PageId::Removal) || meaning.is_some() && !removal_text_owned {
            readback.removal_modal = None;
        } else if removal_text_owned && trigger.is_some_and(ModalTrigger::skipped_removal) {
            readback.removal_modal = Some(crate::reward_flow::RemovalModal::Skip);
        } else if meaning.is_some()
            && readback.removal_modal == Some(crate::reward_flow::RemovalModal::Skip)
        {
            readback.removal_modal = None;
        }
        readback.desire_stage_verified |= original.desire_shop.stage.is_some()
            || matches!(
                original.season.s4.stage,
                Some(
                    crate::season_s4::DesireStage::Inherit | crate::season_s4::DesireStage::Receipt
                )
            );
        readback.merge(&self.power.readback(frame, &original.power));
        readback.treasury = original.route.event.treasury;
        readback.codex_modal = codex_modal;
        let free_equipment_refine_pending = trigger.is_some_and(|cause| {
            cause.action == ActionTag::RefineFreeEquipment && cause.may_confirm_free()
        });
        let memory_skip_pending = self.engine.awaiting_memory_skip_confirmation();
        let memory_limit_origin = self.engine.memory_limit_confirmation_origin();
        if self
            .round_restart_until
            .is_some_and(|until| now_ms >= until)
        {
            self.round_restart_until = None;
        }
        let (mut step, facts) = self
            .engine
            .on_reward_frame(now_ms, frame, &readback, |context| {
                if self.config.disable_route_survey && frame.page == PageId::Route {
                    self.route_survey = Default::default();
                }
                self.route_survey.observe(frame.page);
                if let Some((_, sequence, details)) = self.codex_entry_pending
                    && frame.sequence > sequence
                    && matches!(
                        frame.page,
                        PageId::Formation
                            | PageId::NightmarePrompt
                            | PageId::Route
                            | PageId::Battle
                    )
                {
                    self.config.entered_codex = Some(details);
                    self.codex_entry_pending = None;
                }
                let season_config = self.config.run_season_config();
                if let Some((_, starting_sequence)) = self.team_start
                    && frame.sequence > starting_sequence
                    && matches!(
                        frame.page,
                        PageId::OpeningDestiny
                            | PageId::Route
                            | PageId::Battle
                            | PageId::Event
                            | PageId::Story
                            | PageId::Safety
                    )
                {
                    began_new_run = true;
                    self.entry.begin_new_run(starting_sequence);
                    self.team_start = None;
                    self.goals = self.goals.restarted();
                    self.common = CommonState::default();
                    self.routes = Routes::default();
                    self.route_survey = Default::default();
                    self.cards.start_round();
                    if self.config.entry.enabled
                        && self.config.cards.enabled
                        && !self.config.routes.event.collecting
                        && self.config.routes.event.opening_policy
                            == crate::route_events::OpeningPolicy::NeutralCard
                    {
                        self.cards.arm_opening_card(
                            &self.goals,
                            &self.config.neutral,
                            self.config
                                .entered_codex
                                .map_or(self.config.neutral_season, |actual| actual.element),
                        );
                    }
                    self.power = PowerState::default();
                    self.equipment = EquipmentState::default();
                    self.recipient = RecipientState::default();
                    self.desire_shop.clear();
                    self.memory_assignment = None;
                } else if matches!(
                    frame.page,
                    PageId::Login
                        | PageId::Home
                        | PageId::HomeAlternate
                        | PageId::CodexSlot
                        | PageId::SeasonActivity
                        | PageId::SeasonList
                ) {
                    self.team_start = None;
                }
                let mut common = original.common.clone();
                common.transaction = id;
                if frame.page == PageId::Story
                    && frame.subtype.unwrap_or_default() == 0
                    && common.story_continue
                    && common.story_board.is_some()
                    && last_exhausted == Some((ActionTag::StoryContinue, context.visit))
                {
                    common.story_safe_retry = true;
                }
                if frame.page == PageId::StorageList {
                    common.storage.qualified |= self.goals.status() == GoalStatus::Collected;
                    common.storage.resumed_without_entry = !self.entry.active_run();
                    common.storage.season_return |= self.config.entry.chapter
                        == crate::entry::Chapter::Season
                        && self.config.entry.track_full_flow
                        && self.common.flow.result;
                }
                common.notice.removal_submitted |= self.cards.removal_submitted();
                common.notice.removal_complete |= readback.removal_complete;
                let mut route = original.route.clone();
                if frame.page == PageId::Shop {
                    route.shop.match_names(
                        &original.shop_item_names,
                        &self.goals,
                        self.config.recipient.desire_target.as_ref(),
                        &self.config.equipment,
                    );
                }
                if matches!(frame.page, PageId::Route | PageId::Shop | PageId::Safety)
                    && !self.config.routes.event.collecting
                {
                    route.card_demand = crate::route_handlers::CardRouteDemand::from_goals(
                        &self.goals,
                        &self.config.neutral,
                        self.config.run_map(),
                        self.config.run_element(),
                    );
                }
                let linked = self.routes.last_frame.map(|anchor| anchor.page);
                let shop_refresh_trigger = trigger.is_some_and(|cause| cause.shop_refresh);
                let paid_refresh_text = meaning == Some(ModalMeaning::PaidShopRefresh);
                let shop_owns_confirmation = linked == Some(PageId::Shop)
                    && shop_refresh_trigger
                    && !self.routes.shop.removal_requested()
                    && !self.cards.removal_in_progress()
                    && readback.removal_modal.is_none()
                    && codex_modal.is_none()
                    && !context.has_suspended;
                let owned_refresh = shop_owns_confirmation
                    && paid_refresh_text
                    && self.routes.shop.payment_pending();
                route.shop.free_refresh_owned = shop_owns_confirmation
                    && route.shop.free_refresh_confirm.is_some()
                    && self.routes.shop.free_refresh_pending()
                    && !self.routes.shop.payment_pending();
                route.shop.refresh_dialog_candidate = paid_refresh_text && shop_owns_confirmation;
                route.shop.refresh_confirmation = owned_refresh.then_some(id).flatten();
                if frame.page == PageId::Event && !self.config.routes.event.collecting {
                    rank_event_cards(
                        &mut route.event,
                        &self.config.neutral,
                        &self.goals,
                        self.routes.events.chain(),
                    );
                }
                let arrival = self.routes.map.next_safety;
                self.routes.observe(&context, &route, &mut self.goals);
                if let Some(transition) = self.routes.events.take_opening_neutral() {
                    self.cards.observe_opening_card(transition);
                }
                route.event.neutral_opening = self.cards.opening_card_rarity();
                let mut season = original.season.clone();
                season.floor = season.floor.or(self.routes.map.progress);
                season.s3.progress_known |= !self.goals.progress_unknown();
                if let Some((visit, reward)) = self.routes.events.take_waypoint() {
                    season.s3.waypoint_started = Some(visit.0);
                    season.s3.waypoint_reward_verified = Some(reward);
                }
                season.s3.floor1_end_shop |= arrival.is_some_and(|arrival| arrival.first_floor_end);
                season.s3.before_boss_shop |= arrival.is_some_and(|arrival| arrival.before_boss);
                season.s3.octopus_retry_needed |= self.equipment.octopus_retry_pending;
                let watch_octopus = season_config.season == Season::S3
                    && season_config.s3.first_floor_octopus
                    && self.config.entry.mode == crate::entry::TeamMode::Nightmare
                    && self.entry.active_run()
                    && !season_config.collecting
                    && season.floor == Some(FloorProgress::First);
                season.s3.octopus_seen = season.s3.octopus_seen.or_else(|| {
                    (watch_octopus && !self.equipment.first_floor_octopus_unread)
                        .then_some(self.equipment.first_floor_octopus_seen)
                        .or_else(|| self.equipment.first_floor_octopus_seen.then_some(true))
                });
                season.s3.legal_shop_target |= [
                    crate::GoalKind::Engraving,
                    crate::GoalKind::Card,
                    crate::GoalKind::Desire,
                ]
                .into_iter()
                .any(|kind| self.goals.wants(kind, None))
                    || crate::GearSlot::ALL
                        .into_iter()
                        .any(|slot| self.goals.wants(crate::GoalKind::Gear(slot), None));
                season.escaping |= self.common.escape_requested;
                self.season
                    .observe(&context, season_config.as_ref(), &season);
                let mut cards = original.cards.clone();
                cards.linked_page = linked;
                cards.readback.removal_modal = readback.removal_modal;
                cards.reserved_taboo_copy |= season_config.s1.copies == 2
                    && self.routes.events.confirmed_taboo_copy()
                    && self
                        .goals
                        .item(crate::GoalKind::Taboo)
                        .is_some_and(|item| item.remaining() == 1);
                cards.meditation |= frame.page == PageId::FlashList
                    && frame.subtype == Some(1)
                    && matches!(linked, Some(PageId::Safety | PageId::FlashList))
                    && self.routes.safety.meditation_attempted();
                cards.escaping |= self.common.escape_requested;
                cards.opening_card_expected |= self.common.expect_opening_card;
                cards.removal_request = cards
                    .removal_request
                    .or_else(|| {
                        self.routes.events.removal().map(|request| RemovalRequest {
                            source: RemovalSource::Event,
                            required: request.required,
                        })
                    })
                    .or_else(|| {
                        self.routes
                            .shop
                            .removal_requested()
                            .then_some(RemovalRequest {
                                source: RemovalSource::Shop,
                                required: Some(1),
                            })
                    });
                if frame.page == PageId::Formation && linked != Some(PageId::Formation) {
                    self.cards.start_round();
                    self.power = PowerState::default();
                    self.equipment = EquipmentState::default();
                    self.recipient = RecipientState::default();
                    self.desire_shop.clear();
                    self.memory_assignment = None;
                }
                self.power.observe(&context);
                let run_card_rule = |state: &mut CardsState| {
                    let prior = state.clone();
                    let plan = state.decide(&context, &self.config.cards, &cards, &self.goals, id);
                    (prior, plan)
                };
                if frame.page == PageId::CardDetail {
                    let (prior, plan) = run_card_rule(&mut self.cards);
                    if let Some(plan) = plan {
                        if matches!(plan.decision(), RuleDecision::Offer(_)) {
                            rewards_undo = Some(RewardChange::Cards(Box::new(prior)));
                        }
                        reward_commit = Some(plan.commit);
                        common.detail_override = Some(plan.into_decision());
                    }
                }
                common.required_goal_unavailable |= required_unavailable(&self.goals);
                if let Some(progress) = self.routes.map.progress {
                    let tenths = u16::from(progress.tenths());
                    self.common.progress_tenths =
                        Some(self.common.progress_tenths.unwrap_or_default().max(tenths));
                }
                let priority = decide_common_priority(
                    &context,
                    &self.config.common,
                    &common,
                    &mut self.common,
                );
                self.entry.observe(
                    &context,
                    &self.config.entry,
                    run_evidence(&self.common, &self.goals),
                );
                if let Some(decision) = priority {
                    prepared = Some((context, common));
                    return decision;
                }
                if self.round_restart_until.is_some() {
                    if escape_destination(frame.page)
                        || matches!(
                            frame.page,
                            PageId::Home | PageId::HomeAlternate | PageId::Login
                        )
                    {
                        self.round_restart_until = None;
                    } else if frame.page == PageId::Escape {
                        prepared = Some((context, common));
                        return RuleDecision::Offer(
                            ActionSpec::input(
                                ActionTag::EscapeConfirm,
                                ESCAPE_CONFIRM,
                                Completion::Departed,
                            )
                            .expect("known escape confirmation"),
                        );
                    } else if frame.indicates_run()
                        && !frame.is_interrupt()
                        && frame.page != PageId::Dice
                        && common.escape_menu_visible
                    {
                        prepared = Some((context, common));
                        return RuleDecision::Offer(
                            ActionSpec::input(
                                ActionTag::EscapeMenu,
                                ESCAPE_MENU,
                                Completion::Page(PageId::Escape),
                            )
                            .expect("known escape menu"),
                        );
                    }
                }
                if self.cards.restart_opening_card()
                    && !self.common.escape_requested
                    && matches!(frame.page, PageId::Route | PageId::Event | PageId::Safety)
                {
                    prepared = Some((context, common));
                    if route.event.other_transaction_pending {
                        return RuleDecision::Idle;
                    }
                    return opening_escape();
                }
                let mut codex = original.codex.clone();
                codex.modal = codex_modal;
                let checked_difficulty =
                    self.entry
                        .season_detail(&self.config.entry, &original.entry, &context);
                codex.season_detail_verified |= checked_difficulty.is_some();
                codex.season_selected_at = codex.season_selected_at.or(checked_difficulty);
                self.codex.observe_confirmed(&context, &codex);
                let before_codex = self.codex.clone();
                let codex_back = self.entry.requires_home()
                    && matches!(frame.page, PageId::CodexSystem | PageId::CodexSlot);
                if !codex_back
                    && let Some(plan) = self.codex.decide(&context, &self.config.codex, &codex, id)
                {
                    if matches!(plan.decision(), RuleDecision::Offer(_)) {
                        rewards_undo = Some(RewardChange::Codex(Box::new(before_codex)));
                    }
                    reward_commit = Some(plan.commit);
                    prepared = Some((context, common));
                    return plan.into_decision();
                }
                let entry_prior = self.entry.clone();
                if let Some(decision) =
                    self.entry
                        .decide(&context, &self.config.entry, &original.entry)
                {
                    if matches!(decision, RuleDecision::Offer(_)) {
                        rewards_undo = Some(RewardChange::Entry(Box::new(entry_prior)));
                    }
                    prepared = Some((context, common));
                    return decision;
                }
                let (prior_cards, card_plan) = run_card_rule(&mut self.cards);
                if let Some(plan) = card_plan {
                    if matches!(plan.decision(), RuleDecision::Offer(_)) {
                        rewards_undo = Some(RewardChange::Cards(Box::new(prior_cards)));
                    }
                    reward_commit = Some(plan.commit);
                    prepared = Some((context, common));
                    return plan.into_decision();
                }
                if let Some(decision) = crate::dice::decide(&context, &dice) {
                    prepared = Some((context, common));
                    return decision;
                }
                if frame.page == PageId::DesireReward {
                    let before = self.desire_shop.clone();
                    let season_policy = (season_config.season == Season::S4).then(|| {
                        (
                            &season.s4,
                            &season_config.s4.target,
                            self.season
                                .s4
                                .paid_goal_ready(season_config.as_ref(), &season.s4),
                        )
                    });
                    if let Some(plan) = self.desire_shop.decide_with_season(
                        &context,
                        &original.desire_shop,
                        id,
                        season_policy,
                    ) {
                        if matches!(plan.decision(), RuleDecision::Offer(_)) {
                            rewards_undo = Some(RewardChange::Desire(Box::new(before)));
                        }
                        prepared = Some((context, common));
                        return plan.into_decision();
                    }
                } else if !frame.is_interrupt() {
                    self.desire_shop.clear();
                }
                let before_season = self.season.clone();
                if frame.page == PageId::ExpandedMap
                    && !season.blocked_transaction
                    && let Some(decision) = if original.route.survey_node_details {
                        self.route_survey.node_details(&context)
                    } else {
                        self.route_survey.expanded(
                            &context,
                            original.route.survey_view.as_ref(),
                            season.s1.expanded_controls_verified,
                        )
                    }
                {
                    prepared = Some((context, common));
                    return decision;
                }
                if let Some(plan) =
                    self.season
                        .decide(&context, season_config.as_ref(), &season, &self.goals, id)
                {
                    if matches!(plan.decision(), RuleDecision::Offer(_)) {
                        rewards_undo = Some(RewardChange::Season(Box::new(before_season)));
                    }
                    reward_commit = Some(plan.commit);
                    prepared = Some((context, common));
                    return plan.into_decision();
                }
                let owns_power = matches!(
                    frame.page,
                    PageId::MaskOffer
                        | PageId::MaskEngraving
                        | PageId::MemoryOffer
                        | PageId::PromiseOffer
                        | PageId::Workshop
                        | PageId::MemoryReplacement
                        | PageId::MemoryUpgrade
                );
                let prior_power = owns_power.then(|| self.power.clone());
                let mut power = original.power.clone();
                power.escaping |= self.common.escape_requested || self.common.expect_opening_card;
                if let Some(plan) =
                    self.power
                        .decide(&context, &self.config.power, &power, &self.goals, id)
                {
                    if matches!(plan.decision(), RuleDecision::Offer(_))
                        && let Some(prior) = prior_power
                    {
                        rewards_undo = Some(RewardChange::Power(Box::new(prior)));
                    }
                    let mut commit = plan.commit;
                    commit.memory_exhausted =
                        frame.page == PageId::MemoryOffer && self.power.memory_target_exhausted();
                    commit.workshop_finished =
                        frame.page == PageId::Workshop && self.power.workshop_finished();
                    reward_commit = Some(commit);
                    prepared = Some((context, common));
                    return plan.into_decision();
                }
                if frame.page != PageId::CardRecipient && !frame.is_interrupt() {
                    self.memory_assignment = None;
                }
                if matches!(
                    frame.page,
                    PageId::CardRecipient
                        | PageId::EquipmentRecipient
                        | PageId::EquipmentOffer
                        | PageId::GearEngraving
                ) {
                    let mut recipient = original.recipient.clone();
                    let mut recipient_config = self.config.recipient.clone();
                    if season_config.season == Season::S4 {
                        recipient_config.desire_target = self
                            .season
                            .desire_shop_target(season_config.as_ref())
                            .cloned();
                    }
                    let mut gear = original.equipment.clone();
                    let prior = self.routes.prior_business();
                    recipient.prior_page = recipient.prior_page.or(prior);
                    gear.prior_page = gear.prior_page.or(prior);
                    gear.watch_first_floor |= watch_octopus;
                    recipient.escaping |= self.common.escape_requested;
                    gear.escaping |= recipient.escaping;
                    recipient.expect_opening_card |= self.common.expect_opening_card;
                    recipient.free_confirm_failed |= last_exhausted
                        == Some((crate::ActionTag::FreeRewardConfirm, context.visit));
                    recipient.route_removal_pending |= self.routes.shop.removal_requested();
                    if recipient.event_removal == RemovalLock::None {
                        recipient.event_removal =
                            self.routes
                                .events
                                .removal()
                                .map_or(RemovalLock::None, |request| {
                                    if request.entered {
                                        RemovalLock::Entered
                                    } else {
                                        RemovalLock::QueuedEvent
                                    }
                                });
                    }
                    recipient.free_gear_fixed_through_removal |= self
                        .routes
                        .fixed_equipment
                        .as_ref()
                        .is_some_and(|item| item.through_removal);
                    gear.transaction_pending |= recipient.payment_pending
                        || recipient.route_removal_pending
                        || recipient.event_removal != RemovalLock::None
                            && !recipient.permits_queued_removal(true, frame.subtype == Some(1));
                    let choice = self.routes.shop.choice();
                    gear.engraving_only_shop |= choice.is_some_and(|choice| choice.engraving_only);
                    if frame.page == PageId::CardRecipient
                        && frame.subtype == Some(2)
                        && recipient.prior_page == Some(PageId::Shop)
                    {
                        recipient.shop =
                            recipient
                                .shop
                                .or_else(|| match choice.map(|choice| choice.item)? {
                                    ShopItemKind::Card => Some(RecipientShop::Card {
                                        planned: self.routes.shop.planned_name().cloned(),
                                    }),
                                    ShopItemKind::Desire => self
                                        .config
                                        .recipient
                                        .desire_target
                                        .clone()
                                        .map(|planned| RecipientShop::Desire { planned }),
                                    ShopItemKind::UnreadCard => self
                                        .config
                                        .recipient
                                        .desire_target
                                        .clone()
                                        .filter(|name| {
                                            recipient.desire_title.as_ref() == Some(name)
                                        })
                                        .map(|planned| RecipientShop::Desire { planned })
                                        .or(Some(RecipientShop::Card { planned: None })),
                                    ShopItemKind::Gear => None,
                                });
                    }
                    if frame.page == PageId::CardRecipient && frame.subtype != Some(2) {
                        if self.memory_assignment.is_none()
                            && recipient.prior_page == Some(PageId::MemoryOffer)
                        {
                            self.memory_assignment = self.power.take_memory_assignment();
                        }
                        if let Some(memory) = &self.memory_assignment {
                            let target =
                                RecipientTarget::card(memory.actor, vec![memory.fact.clone()]);
                            recipient.held_card = Some(match &memory.title {
                                Some(name) => {
                                    target.with_title(RecipientTitle::Memory(name.clone()))
                                }
                                None => target,
                            });
                        } else if let Some(name) = self.cards.held_card() {
                            let target = RecipientTarget::card(
                                self.config.recipient.actor,
                                vec![crate::GoalFact::Card(name.clone())],
                            );
                            recipient.held_card = Some(if self.cards.opening_card_held(&name) {
                                target.with_title(RecipientTitle::OpeningNeutral(name))
                            } else {
                                target
                            });
                        }
                        if recipient_config.enabled
                            && !recipient.escaping
                            && recipient.held_card.is_none()
                        {
                            let catalog = &self.config.neutral.event_cards;
                            let recognized = recipient.event_card_title.as_ref().or_else(|| {
                                recipient
                                    .card_title
                                    .as_ref()
                                    .filter(|name| name.as_str() != "■")
                            });
                            if let Some(title) =
                                recognized.filter(|title| catalog.contains_key(title.as_str()))
                            {
                                let wanted = self.goals.wants(crate::GoalKind::Card, Some(title));
                                if wanted || !self.routes.events.automatically_granted(title) {
                                    let facts = if wanted {
                                        vec![crate::GoalFact::Card(title.clone())]
                                    } else {
                                        Vec::new()
                                    };
                                    recipient.event_card = Some(
                                        RecipientTarget::card(recipient_config.actor, facts)
                                            .with_title(RecipientTitle::EventCard(title.clone())),
                                    );
                                }
                            }
                            recipient.event_card_expected |= !catalog.is_empty()
                                && (matches!(prior, Some(PageId::Story | PageId::Event))
                                    || self.goals.live(crate::GoalKind::Card).is_some_and(
                                        |goal| {
                                            goal.accepted
                                                .iter()
                                                .any(|name| catalog.contains_key(name.as_str()))
                                        },
                                    ));
                        }
                    }
                    let original_recipient = self.recipient.clone();
                    if let Some(plan) = self.recipient.decide(
                        &context,
                        &recipient_config,
                        &recipient,
                        &self.goals,
                        id,
                    ) {
                        if matches!(plan.decision(), RuleDecision::Offer(_)) {
                            rewards_undo =
                                Some(RewardChange::Recipient(Box::new(original_recipient)));
                        }
                        reward_commit = Some(plan.commit);
                        prepared = Some((context, common));
                        return plan.into_decision();
                    }
                    let original_gear = self.equipment.clone();
                    if let Some(plan) = self.equipment.decide(
                        &context,
                        &self.config.equipment,
                        &gear,
                        &self.goals,
                        id,
                    ) {
                        if matches!(plan.decision(), RuleDecision::Offer(_)) {
                            rewards_undo = Some(RewardChange::Gear(Box::new(original_gear)));
                        }
                        reward_commit = Some(plan.commit);
                        prepared = Some((context, common));
                        return plan.into_decision();
                    }
                    if frame.page == PageId::EquipmentRecipient {
                        recipient.gear_target = self.equipment.recipient_target().cloned();
                        if let Some(plan) = self.recipient.decide(
                            &context,
                            &recipient_config,
                            &recipient,
                            &self.goals,
                            id,
                        ) {
                            if matches!(plan.decision(), RuleDecision::Offer(_)) {
                                rewards_undo =
                                    Some(RewardChange::Recipient(Box::new(original_recipient)));
                            }
                            reward_commit = Some(plan.commit);
                            prepared = Some((context, common));
                            return plan.into_decision();
                        }
                    }
                }
                let mut route_cfg = self.config.routes.clone();
                self.season.configure_route(
                    &context,
                    season_config.as_ref(),
                    &season,
                    &self.goals,
                    &mut route_cfg,
                    &mut route,
                );
                let s1_taboo = season_config.s1.taboo_target.is_some()
                    && (season_config.season == Season::S1
                        || season_config.event_season == Season::S1);
                if frame.page == PageId::Route
                    && !self.config.disable_route_survey
                    && route.survey_enabled
                    && route_cfg.map.farming
                    && !route_cfg.event.collecting
                    && !s1_taboo
                    && !season.escaping
                    && !season.blocked_transaction
                    && let Some(map) = route.map.as_ref()
                {
                    let needs = self.routes.route_needs(&route_cfg, &route, &self.goals);
                    let opening = self.routes.map.opening
                        || map.origin().is_some_and(|point| point.column() == 4);
                    let weights = route.map_signals.override_weights.unwrap_or_else(|| {
                        crate::route_map::route_weights(&needs, &route_cfg.map, opening)
                    });
                    if let Some(decision) = self.route_survey.compact(
                        &context,
                        map,
                        season.s1.preview_control,
                        weights,
                        &mut route.map_signals,
                        route_cfg.map.capture_event_titles,
                    ) {
                        prepared = Some((context, common));
                        return decision;
                    }
                }
                let prior = RouteDomain::from_scene(frame.page, &route)
                    .map(|domain| domain.capture(&self.routes));
                let decision = self
                    .routes
                    .event_is_ready(&context)
                    .then(|| {
                        self.routes.events.decide_treasury(
                            &context,
                            &route_cfg.event,
                            &route.event,
                            id,
                        )
                    })
                    .flatten()
                    .map(crate::reward_flow::RewardPlan::into_decision)
                    .or_else(|| {
                        self.routes
                            .decide(&context, &route_cfg, &route, &self.goals)
                    });
                if let Some(decision) = decision {
                    if matches!(decision, RuleDecision::Offer(_)) {
                        undo = prior;
                    }
                    prepared = Some((context, common));
                    return decision;
                }
                common.modal.requires_business_owner = owned_refresh
                    || meaning.is_some() && codex_modal.is_some()
                    || removal_text_owned && readback.removal_modal.is_some();
                if removal_text_owned && trigger.is_some_and(ModalTrigger::skipped_removal) {
                    common.modal.removal_skip_confirm = common.modal.ocr_confirm;
                }
                if !trigger.is_some_and(|cause| {
                    cause.action == ActionTag::SkipReward && cause.may_confirm_free()
                }) {
                    common.modal.free_card_skip_confirm = None;
                }
                if !free_equipment_refine_pending {
                    common.modal.free_equipment_refine_confirm = None;
                }
                if !memory_skip_pending {
                    common.modal.memory_skip_confirm = None;
                }
                // Flash choices are interrupts and never replace the last route page.
                let reward_owns_warning = match memory_limit_origin {
                    Some(PageId::CopyList) => linked == memory_limit_origin,
                    Some(PageId::FlashEffect | PageId::FlashEffectNext) => true,
                    _ => false,
                };
                if !reward_owns_warning {
                    common.modal.reward_memory_limit_confirm = None;
                }
                if matches!(frame.page, PageId::Confirmation | PageId::NetworkDialog)
                    && common.modal.ocr_non_crystal_verified
                    && !common.modal.requires_business_owner
                    && (trigger.is_some_and(ModalTrigger::may_confirm_free)
                        || shop_refresh_trigger && self.routes.shop.free_refresh_pending())
                {
                    common.modal.causal_confirm = common.modal.ocr_confirm;
                }
                let decision = decide_common_after_priority(
                    &context,
                    &self.config.common,
                    &common,
                    &mut self.common,
                )
                .unwrap_or(RuleDecision::Idle);
                if frame.page == PageId::CheckpointNotice {
                    let tenths = self.common.highest_checkpoint_tenths;
                    let progress = match tenths {
                        10 => Some(FloorProgress::First),
                        20 => Some(FloorProgress::Second),
                        30 => Some(FloorProgress::Third),
                        40 | 50 => Some(FloorProgress::Finished),
                        _ => None,
                    };
                    if let Some(progress) = progress {
                        self.routes.map.progress = self.routes.map.progress.max(Some(progress));
                        let _ = self.goals.observe_checkpoint(f64::from(tenths) / 10.0);
                    }
                }
                prepared = Some((context, common));
                decision
            });
        if self.restart_round_on_stall
            && let EngineStep::Recover(intent) = step
            && intent.reason != crate::Recovery::RepeatedPageLoop
            && let Some(ticket) = intent.ticket
            && let Some(local) = self.engine.begin_round_restart(
                ticket,
                frame.page == PageId::Unknown
                    && frame.motion.is_some()
                    && !frame.flags.network_retry
                    && !frame.flags.overlay_incomplete
                    && !frame.flags.blank_flash,
            )
        {
            self.round_restart_until = Some(now_ms.saturating_add(ROUND_RESTART_WINDOW_MS));
            step = local;
        }
        let mut grants = Vec::new();
        match &step {
            EngineStep::Act(intent) => {
                self.route_survey.dispatched(intent);
                if let Some((ctx, common)) = prepared {
                    self.record_dispatch(intent, &ctx, &common, undo);
                    if intent.action == crate::ActionTag::ShopOpen {
                        self.routes.shop.record_name(&original.shop_item_names);
                    }
                    if intent.action == crate::ActionTag::TeamEnter {
                        self.confirmed_entry = Some(EntrySignature::from(&self.config));
                        self.team_start = Some((intent.attempt, ctx.frame.sequence));
                    }
                    if intent.action == crate::ActionTag::EscapeMenu {
                        if let Some(transition) = self.routes.events.take_opening_neutral() {
                            self.cards.observe_opening_card(transition);
                        }
                        if self.cards.restart_opening_card() {
                            self.common.escape_requested = true;
                            self.common.flow.aborted = true;
                        }
                    }
                    if intent.action == crate::ActionTag::CodexEnter {
                        self.codex_entry_pending = Some((
                            intent.attempt,
                            ctx.frame.sequence,
                            original.codex.slot_details,
                        ));
                        self.entry.accept_verified_team();
                    }
                    if let Some(change) = rewards_undo {
                        self.rewards_undo.insert(intent.attempt, change);
                    }
                    if let Some(commit) =
                        reward_commit.filter(|commit| *commit != RewardCommit::default())
                    {
                        self.reward_commit.insert(intent.attempt, commit);
                    }
                }
            }
            EngineStep::Collected(receipt) => {
                self.common.record_receipt(*receipt);
                self.season.acknowledge(receipt.action);
                if matches!(
                    receipt.action,
                    crate::ActionTag::CodexFreeClaim
                        | crate::ActionTag::RewardCodexProvisional
                        | crate::ActionTag::CodexGodConfirm
                ) && matches!(
                    frame.page,
                    PageId::CodexSystem
                        | PageId::CodexSlot
                        | PageId::Formation
                        | PageId::StorageList
                ) {
                    self.entry.confirmed_codex_reward();
                }
                self.power.ack(*receipt);
                self.routes.acknowledge_receipt(*receipt);
                if receipt.action == crate::ActionTag::TreasuryPickup {
                    self.routes.events.acknowledge_treasury(frame);
                }
                if matches!(
                    receipt.action,
                    crate::ActionTag::RemovalConfirm | crate::ActionTag::RemovalPartialConfirm
                ) && (readback.removal_complete || readback.removal_count.is_some())
                {
                    self.cards.acknowledge_receipt(&readback);
                    self.routes.events.clear_removal();
                    self.routes.shop.clear_removal_request();
                }
                let managed = facts.is_some();
                if receipt.action == crate::ActionTag::DesireReceiptClose {
                    if let Some(card) = self.desire_shop.verified_card() {
                        let evidence = crate::season_s4::S4Evidence {
                            receipt: Some(card.clone()),
                            ..crate::season_s4::S4Evidence::default()
                        };
                        self.season.accept_paid_desire(
                            &evidence,
                            self.config.run_season_config().as_ref(),
                        );
                    }
                    self.desire_shop.clear();
                }
                if let Some(verified) = facts {
                    if let Some(target) = verified.desire_target {
                        self.desire_shop.begin(target);
                    }
                    for (ordinal, fact) in verified.facts.into_iter().enumerate() {
                        let opening = match &fact {
                            crate::GoalFact::Card(name)
                                if verified.actor == Some(self.config.recipient.actor)
                                    && receipt.action == crate::ActionTag::FreeRewardConfirm
                                    && self.cards.opening_card_held(name) =>
                            {
                                Some(name.clone())
                            }
                            _ => None,
                        };
                        let granted = self.goals.receive(GoalReceipt {
                            id: format!("sugar:{}:{}", receipt.transaction.0, ordinal).into(),
                            actor: verified.actor,
                            confirmed: true,
                            fact,
                        });
                        if let Some(name) = opening.filter(|_| granted == Ok(true)) {
                            self.cards.confirm_opening_card(&name);
                        }
                        grants.push(granted);
                    }
                }
                if let Some(observed) = &original.grant
                    && observed.expected == *receipt
                    && !managed
                {
                    grants.push(self.goals.receive(observed.fact.clone()));
                }
            }
            _ => {
                if let Some(undo) = undo {
                    undo.restore(&mut self.routes);
                }
                if let Some(change) = rewards_undo {
                    change.restore(self);
                }
            }
        }
        if began_new_run {
            self.engine.clear_results();
        }
        for (token, visit) in self.engine.take_released_inputs() {
            self.release_receipt_input(token, visit);
        }
        for (token, visit) in self.engine.take_expired_receipts() {
            self.clear_receipt_owner(token.transaction, Some((token, visit)), true);
        }
        self.retain_live_attempts();
        let route_page = if frame.flags.route_survey_exit {
            PageId::ExpandedMap
        } else {
            frame.page
        };
        RoundStep {
            route_decision: self.route_survey.decision(route_page).map(|mut decision| {
                decision.season = self.config.run_season();
                decision
            }),
            event_decision: self
                .routes
                .events
                .decision(frame, &original.route.event, &step),
            engine: step,
            goals: self.goals.status(),
            grant: grants.first().cloned(),
            grants,
            completed_run: self.entry.stop,
        }
    }

    fn retain_live_attempts(&mut self) {
        self.route_undo
            .retain(|id, _| self.engine.owns_attempt(*id));
        self.rewards_undo
            .retain(|id, _| self.engine.owns_attempt(*id));
        self.reward_commit
            .retain(|id, _| self.engine.owns_attempt(*id));
    }

    fn release_receipt_input(&mut self, token: ReceiptEvidence, visit: crate::PageVisit) {
        use crate::ActionTag::*;
        self.common.cancel_transaction(token.transaction);
        self.routes.shop.retire_refresh(token.transaction, true);
        match token.action {
            PaidRewardConfirm | FreeRewardConfirm => self
                .recipient
                .verified_cancel(visit, token.action == PaidRewardConfirm),
            RemovalConfirm | RemovalPartialConfirm => {
                self.cards.expire_transaction(token.action);
                self.routes.events.clear_removal();
                self.routes.shop.clear_removal_request();
            }
            _ => self.codex.expire_transaction(token.action),
        }
    }

    fn clear_receipt_owner(
        &mut self,
        id: TransactionId,
        owned: Option<(ReceiptEvidence, crate::PageVisit)>,
        expired: bool,
    ) {
        self.common.cancel_transaction(id);
        self.routes.shop.retire_refresh(id, expired);
        if let Some((token, visit)) = owned {
            self.power.ack(token);
            if expired {
                return;
            }
            self.cards.verified_cancel(token.action);
            self.codex.verified_cancel(token.action);
            match token.action {
                crate::ActionTag::PaidRewardConfirm | crate::ActionTag::FreeRewardConfirm => {
                    self.recipient.verified_cancel(
                        visit,
                        token.action == crate::ActionTag::PaidRewardConfirm,
                    );
                }
                crate::ActionTag::DesireReceiptClose => self.desire_shop.clear(),
                _ => {}
            }
        }
    }

    fn record_dispatch(
        &mut self,
        intent: &ActionIntent,
        ctx: &crate::RuleContext,
        common: &CommonObservation,
        undo: Option<RouteChange>,
    ) {
        self.common.record_dispatch(intent, ctx, common);
        self.modal_trigger = Some(ModalTrigger {
            source: ctx.frame.page,
            subtype: ctx.frame.subtype,
            action: intent.action,
            attempt: intent.attempt,
            at_ms: ctx.now_ms,
            sent: false,
            shop_refresh: ctx.frame.page == PageId::Shop
                && intent.action == ActionTag::Navigate
                && intent.input == crate::InputCommand::Tap(crate::route_shop::REFRESH),
        });
        if let Some(undo) = undo {
            self.route_undo.insert(intent.attempt, undo);
        }
        if intent.transaction.is_some() {
            self.next_transaction = self.next_transaction.and_then(|id| id.checked_add(1));
        }
    }

    /// Mark a host-verified app reopen; device access belongs to the driver.
    pub fn prepare_reopen_on_route(&mut self) {
        let protected = self.cards.removal_in_progress()
            || self.routes.shop.removal_requested()
            || self.routes.events.removal().is_some();
        self.entry.prepare_recovery(
            ReconnectKind::ReopenOnRoute,
            run_evidence(&self.common, &self.goals),
            protected,
        );
    }

    pub fn control(&mut self, now_ms: u64, event: EngineEvent) -> EngineStep {
        let report = match &event {
            EngineEvent::Delivery(id, report) => Some((*id, *report)),
            _ => None,
        };
        if matches!(event, EngineEvent::Pause) && now_ms >= self.engine.now_ms() {
            self.cards.interrupt_removal();
            self.entry.pause_run();
            self.round_restart_until = None;
            self.modal_trigger = None;
        }
        let canceled = match event {
            EngineEvent::VerifiedCancel(id) => Some((id, self.engine.receipt_owner(id))),
            _ => None,
        };
        let resuming = event == EngineEvent::Resume;
        let restarting = matches!(&event, EngineEvent::RecoveryFinished(_, true));
        let step = self.engine.step(now_ms, event);
        if restarting && step == EngineStep::Wait(crate::WaitReason::Confirming) {
            self.entry.prepare_recovery(
                ReconnectKind::Restart,
                run_evidence(&self.common, &self.goals),
                false,
            );
            self.team_start = None;
            self.codex_entry_pending = None;
        }
        if resuming && !matches!(step, EngineStep::Wait(crate::WaitReason::StaleInput)) {
            self.power.resume();
            self.entry.resume_run();
        }
        if let Some((id, owned)) = canceled
            && !matches!(step, EngineStep::Wait(crate::WaitReason::StaleInput))
        {
            self.clear_receipt_owner(id, owned, false);
        }
        if let Some((id, report)) = report
            && !matches!(step, EngineStep::Wait(crate::WaitReason::StaleInput))
        {
            if let Some(trigger) = self
                .modal_trigger
                .as_mut()
                .filter(|trigger| trigger.attempt == id)
            {
                trigger.sent = matches!(
                    report,
                    DeliveryReport::Sent | DeliveryReport::DeliveryUnknown
                );
            }
            self.common.record_delivery(id, report);
            if report == DeliveryReport::NotSent {
                self.route_survey.not_sent(id);
                if self
                    .codex_entry_pending
                    .is_some_and(|(attempt, _, _)| attempt == id)
                {
                    self.codex_entry_pending = None;
                    self.entry.revoke_verified_team();
                }
            }
            if report == DeliveryReport::NotSent
                && self.team_start.is_some_and(|(attempt, _)| attempt == id)
            {
                self.team_start = None;
            }
            if let Some(change) = self.rewards_undo.remove(&id)
                && report == DeliveryReport::NotSent
            {
                change.restore(self);
            }
            if let Some(commit) = self.reward_commit.remove(&id)
                && report != DeliveryReport::NotSent
            {
                if commit.shop_purchase {
                    self.routes.shop.record_purchase_attempt();
                }
                if commit.reject_wrong_shop_engraving
                    && let Some(choice) = self.routes.shop.choice()
                {
                    self.routes.shop.reject_wrong_engraving(choice.index);
                }
                if commit.clear_queued_event_removal {
                    self.routes.events.clear_removal();
                }
                if commit.consume_opening && self.common.expect_opening_card {
                    self.common.expect_opening_card = false;
                    self.common.escape_requested |= !self.goals.full_flow();
                }
                if commit.workshop_finished {
                    self.goals.set_memory_upgrade_pending(false);
                }
                if commit.memory_exhausted {
                    let required = self
                        .goals
                        .item(crate::GoalKind::Memory)
                        .is_some_and(|item| item.required_remaining() != 0);
                    self.goals.mark_unavailable(crate::GoalKind::Memory);
                    if required {
                        self.common.escape_requested = true;
                        self.common.flow.aborted = true;
                    }
                }
            }
            if let Some(undo) = self.route_undo.remove(&id) {
                if report == DeliveryReport::NotSent {
                    undo.restore(&mut self.routes);
                } else if matches!(undo, RouteChange::Map(_))
                    && let Some(progress) = self.routes.map.progress
                {
                    let _ = self
                        .goals
                        .observe_checkpoint(f64::from(progress.tenths()) / 10.0);
                }
            }
        }
        self.retain_live_attempts();
        step
    }
}

fn opening_escape() -> RuleDecision {
    RuleDecision::Offer(
        crate::ActionSpec::input(
            crate::ActionTag::EscapeMenu,
            crate::LogicalPoint::new(1220, 41),
            crate::Completion::Page(PageId::Escape),
        )
        .expect("known opening exit"),
    )
}

fn rank_event_cards(
    view: &mut crate::route_events::EventEvidence,
    catalog: &crate::opening_neutral::NeutralCatalog,
    goals: &GoalLedger,
    chain: Option<&crate::route_events::EventChain>,
) {
    use crate::{GoalKind, GoalName, route_events::EventIdentity};

    if catalog.event_cards.is_empty() {
        return;
    }
    let target = goals.live(GoalKind::Card);
    let targets = target
        .iter()
        .flat_map(|goal| goal.accepted.iter())
        .filter_map(|name| catalog.event_cards.get(name.as_str()))
        .collect::<Vec<_>>();
    view.configured_followup |= chain.is_some_and(|chain| {
        chain.expected.iter().any(|stage| {
            targets
                .iter()
                .any(|target| target.options.contains_key(stage.as_str()))
        })
    });
    let rank = |stage: &crate::route_events::EventStageId,
                option: &mut crate::route_events::EventOption| {
        let is_direct = |card: &crate::opening_neutral::EventCardMetadata| {
            card.direct_options
                .iter()
                .any(|id| id == option.key.as_str())
        };
        option.automatic_cards = catalog
            .event_cards
            .iter()
            .filter_map(|(name, card)| is_direct(card).then_some(GoalName::from(name.as_str())))
            .collect();
        option.card_priority = targets.iter().enumerate().find_map(|(rank, card)| {
            card.options
                .get(stage.as_str())
                .is_some_and(|options| options.iter().any(|id| id == option.key.as_str()))
                .then_some((rank, !is_direct(card)))
        });
    };
    if view.identity == EventIdentity::Verified
        && let Some(stage) = &view.stage
    {
        for option in &mut view.options {
            rank(stage, option);
        }
    }
    for candidate in &mut view.catalog_candidates {
        for option in &mut candidate.options {
            rank(&candidate.stage, option);
        }
    }
}

fn run_evidence(common: &CommonState, goals: &GoalLedger) -> RunEvidence {
    let flow = common.flow;
    RunEvidence {
        boss: flow.boss,
        cleared: flow.cleared,
        result: flow.result,
        failed: flow.failed,
        aborted: flow.aborted || flow.escape_seen || common.escape_requested,
        storage_offered: flow.storage_offered,
        storage_confirmed: flow.storage_confirmed || flow.season_stored,
        season_returned: flow.season_returned,
        debug_storage_handled: flow.debug_storage_handled,
        qualified: goals.status() == GoalStatus::Collected,
        ready_to_stop: goals.ready_to_stop(),
    }
}
