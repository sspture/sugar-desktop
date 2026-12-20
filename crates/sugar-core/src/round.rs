//! Confirmed-frame dispatcher for headless Sugar rounds. A host supplies typed visual evidence and delivers intents.
use crate::{
    ActionIntent, ActionSpec, ActionTag, AttemptId, BoardFingerprint, Completion, CrystalSpend,
    DeliveryReport, Engine, EngineConfig, EngineEvent, EngineStep, FrameSnapshot, GoalError,
    GoalLedger, GoalName, GoalReceipt, GoalSection, GoalStatus, GoalTarget, PageId,
    ReceiptEvidence, RuleDecision, TransactionId,
    codex_entry::{CodexConfig, CodexEvidence, CodexModal, CodexState},
    desire_shop::DesireShopEvidence,
    dice::DiceEvidence,
    entry::{EntryConfig, EntryEvidence, EntryState, EntryStop, ReconnectKind, RunEvidence},
    modal::{self, ModalCause, ModalKind, ModalMeaning, ModalTracker},
    octopus::{OctopusConfig, OctopusEvidence, OctopusRetry},
    power_handlers::{PowerConfig, PowerEvidence},
    reward_cards::{CardsConfig, CardsEvidence},
    reward_equipment::{EquipmentConfig, EquipmentEvidence},
    reward_flow::RewardReadback,
    reward_handlers::{RecipientConfig, RecipientEvidence},
    rewards::{RewardDomain, RewardEffects, RewardFrame},
    route_events::RouteEvents,
    route_handlers::{RouteConfig, RouteObservation, Routes, required_unavailable},
    route_map::{FloorProgress, RouteMap, RouteNode, RouteOrderMode},
    route_safety::RouteSafety,
    route_shop::{RouteShop, ShopRefreshModal},
    rules_common::{
        CheckpointEnd, CommonConfig, CommonObservation, CommonState, ESCAPE_CONFIRM, ESCAPE_MENU,
        decide_common_after_priority, decide_common_priority,
    },
    seasons::{Season, SeasonConfig, SeasonEvidence, SeasonState},
};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
};

mod dispatch;
mod frame;

pub use crate::modal::{ModalDecisionTrace, ModalTriggerTrace, ShopModalChecks};

#[derive(Clone, Debug)]
#[doc(hidden)]
pub struct SeasonRunCohort {
    pub season: Season,
    pub section: GoalSection,
    pub targets: Vec<GoalTarget>,
    pub s3_linked: bool,
    pub filter_free_map: bool,
    pub engraving: bool,
    pub mask: bool,
    pub mask_marks: bool,
    pub memory: bool,
    pub collect_masks: bool,
    pub prefer_engraving: bool,
    pub shop_gear_first: bool,
    pub desire: Option<GoalName>,
    pub route_order: Vec<RouteNode>,
    pub route_order_mode: RouteOrderMode,
    pub route_end: Option<FloorProgress>,
    pub requires_storage: bool,
}

impl SeasonRunCohort {
    pub(crate) fn apply(&self, config: &mut RoundConfig) {
        let full_flow = self.section == GoalSection::FullFlow;
        config.routes.season3 = self.season == Season::S3;
        config.codex.filter_free_map = self.filter_free_map;
        config.routes.map.season_order.clone_from(&self.route_order);
        config.routes.map.order_mode = self.route_order_mode;
        config.routes.map.full_flow = full_flow;
        config.routes.map.finish_at = self.route_end;
        config.routes.event.prefer_engraving = self.prefer_engraving;
        config.routes.shop.gear_first = self.shop_gear_first;
        config.routes.shop.desire_target = self.desire.is_some();
        config.routes.shop.engraving_target = self.engraving;
        config.routes.shop.farming_needs_engraving = self.s3_linked && self.engraving;
        config.equipment.engraving_enabled = self.engraving;
        config.equipment.s3_linked = self.s3_linked;
        config.recipient.desire_target.clone_from(&self.desire);
        config.power.memory_enabled = self.memory;
        config.power.mask_enabled = self.mask;
        config.power.mask_mark_enabled = self.mask_marks;
        config.power.collect_masks = self.collect_masks;
        config.common.checkpoint_end = self.route_end.map_or(CheckpointEnd::FullFlow, |floor| {
            CheckpointEnd::AtTenths(u16::from(floor.tenths()))
        });
        config.entry.requires_storage = self.requires_storage;
        config.entry.track_full_flow = full_flow;
    }
}

#[derive(Clone, Debug, Default)]
pub struct RoundConfig {
    pub combat: crate::combat::CombatConfig,
    pub disable_route_survey: bool,
    pub common: CommonConfig,
    pub routes: RouteConfig,
    pub cards: CardsConfig,
    pub equipment: EquipmentConfig,
    pub octopus: OctopusConfig,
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
    #[doc(hidden)]
    pub season_cohorts: Vec<SeasonRunCohort>,
}

impl RoundConfig {
    fn apply_cultivation(&mut self, goals: &mut GoalLedger, actor: crate::GoalActor) {
        goals.set_actor(actor);
        self.cards.actor = Some(actor);
        self.equipment.actor = actor;
        self.recipient.actor = actor;
        self.power.actor = Some(actor);
        self.season.s4.actor = Some(actor);
    }

    pub fn run_element(&self) -> Option<u8> {
        self.entered_codex
            .and_then(|actual| actual.element)
            .or(self.neutral_event_season)
            .or(self.neutral_season)
    }

    pub fn run_season(&self) -> Season {
        self.entered_codex
            .and_then(|actual| actual.element)
            .map_or(self.season.season, Season::from_element)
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

    pub fn prioritize_s3_event_gear(&self) -> bool {
        // The preview map/element is just the requested run until the codex is verified.
        self.entered_codex
            .is_some_and(|details| details.element.is_some())
            && self.run_season() == Season::S3
            && self.run_map() == Some("幻象剧场")
    }

    pub(crate) fn run_season_config(&self) -> std::borrow::Cow<'_, SeasonConfig> {
        let Some(element) = self.entered_codex.and_then(|actual| actual.element) else {
            return std::borrow::Cow::Borrowed(&self.season);
        };
        let actual = Season::from_element(element);
        if self.season.season == actual && self.season.event_season == actual {
            return std::borrow::Cow::Borrowed(&self.season);
        }
        let mut config = self.season.clone();
        config.season = actual;
        config.event_season = actual;
        std::borrow::Cow::Owned(config)
    }

    fn sync_taboo_target(&mut self) {
        if let Some(name) = &self.season.s1.taboo_target {
            let target = self.run_season_config().s1_events().then(|| name.clone());
            self.cards.taboo.clone_from(&target);
            self.recipient.taboo = target;
        }
    }

    fn apply_entered_codex(
        &mut self,
        details: Option<crate::codex_entry::CodexDetails>,
        goals: &mut GoalLedger,
    ) {
        self.entered_codex = details;
        self.sync_taboo_target();
        self.routes.map.route_element = self.run_element();
        let season = self.run_season();
        if let Some(cohort) = self
            .season_cohorts
            .iter()
            .find(|cohort| cohort.season == season)
            .cloned()
        {
            cohort.apply(self);
            goals.set_season_targets(cohort.section, cohort.s3_linked, &cohort.targets);
        }
    }
}

#[derive(Clone, Debug)]
pub struct GoalGrant {
    pub expected: ReceiptEvidence,
    pub fact: GoalReceipt,
}

#[derive(Clone, Debug, Default)]
pub struct RoundObservation {
    pub sortie: crate::sortie::SortieEvidence,
    pub common: CommonObservation,
    pub battle_hand: [crate::combat::BattleHandLabel; 10],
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

/// Rule layer that selected the frame's decision, or the engine if no rule ran.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DecisionDomain {
    #[default]
    Engine,
    Modal,
    Notice,
    Entry,
    Codex,
    Reward,
    Season,
    Route,
    Battle,
    Sortie,
    Common,
}

impl DecisionDomain {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Engine => "引擎",
            Self::Modal => "弹窗网关",
            Self::Notice => "通知网关",
            Self::Entry => "入口",
            Self::Codex => "法典",
            Self::Reward => "奖励",
            Self::Season => "赛季",
            Self::Route => "路线",
            Self::Battle => "战斗",
            Self::Sortie => "出击",
            Self::Common => "通用",
        }
    }
}

#[derive(Debug)]
pub struct RoundStep {
    pub domain: DecisionDomain,
    pub engine: EngineStep,
    pub event_decision: Option<crate::route_events::EventDecision>,
    pub route_decision: Option<crate::route_survey_runtime::RouteDecision>,
    pub modal_decision: Option<ModalDecisionTrace>,
    pub notice_reason: Option<&'static str>,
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
            PageId::Confirmation | PageId::NetworkDialog if route.shop.refresh_modal.is_some() => {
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

#[derive(Clone, Copy)]
struct PendingCodexEntry {
    attempt: AttemptId,
    sequence: u64,
    slot: Option<u8>,
    details: crate::codex_entry::CodexDetails,
}

enum FlowChange {
    Entry(Box<EntryState>),
    Codex(Box<CodexState>, ActionTag),
    Season(Box<SeasonState>),
}

impl FlowChange {
    fn restore(self, round: &mut Round) {
        match self {
            Self::Entry(state) => round.entry = *state,
            Self::Codex(state, _) => round.codex = *state,
            Self::Season(state) => round.season = *state,
        }
    }
}

pub struct Round {
    pub combat: crate::combat::CombatState,
    pub sortie: crate::sortie::SortieState,
    pub engine: Engine,
    pub common: CommonState,
    pub routes: Routes,
    pub goals: GoalLedger,
    pub config: RoundConfig,
    route_undo: BTreeMap<AttemptId, RouteChange>,
    flow_undo: BTreeMap<AttemptId, FlowChange>,
    pub rewards: RewardDomain,
    pub(crate) octopus: OctopusRetry,
    takeovers: Takeovers,
    pub entry: EntryState,
    pub codex: CodexState,
    pub season: SeasonState,
    route_survey: crate::route_survey_runtime::SurveyRuntime,
    team_start: Option<(AttemptId, u64)>,
    codex_entry_pending: Option<PendingCodexEntry>,
    remembered_entry: Option<RememberedEntry>,
    next_transaction: Option<u64>,
    restart_round_on_stall: bool,
    pub protect_qualified_on_stall: bool,
    modal_tracker: ModalTracker,
}

#[derive(Default)]
struct Takeovers {
    octopus: bool,
    s5_final_shop: bool,
    in_s5_final_shop: bool,
}

fn loop_fingerprint(evidence: impl Hash) -> u64 {
    let mut hash = DefaultHasher::new();
    evidence.hash(&mut hash);
    hash.finish()
}

#[derive(Clone, Debug)]
struct RememberedEntry {
    signature: EntrySignature,
    navigation: crate::entry::EntryNavigation,
}

impl RememberedEntry {
    fn from_round(round: &Round) -> Self {
        Self {
            signature: EntrySignature::from(&round.config),
            navigation: round.entry.navigation(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EntrySignature {
    chapter: crate::entry::Chapter,
    difficulty: crate::entry::SeasonDifficulty,
    target: crate::codex_entry::CodexTarget,
    slot: crate::codex_entry::CodexSlot,
    element: u8,
    minimum_pt: u16,
    requirements: crate::codex_affixes::AffixThresholds,
    exclusions: crate::codex_affixes::AffixExclusions,
}

impl From<&RoundConfig> for EntrySignature {
    fn from(config: &RoundConfig) -> Self {
        let (minimum_pt, requirements, exclusions) = match config.entry.chapter {
            crate::entry::Chapter::Season => (
                config.codex.season_minimum_pt,
                &config.codex.season_requirements,
                &config.codex.season_exclusions,
            ),
            crate::entry::Chapter::Zero => (
                config.codex.codex_minimum_pt,
                &config.codex.codex_requirements,
                &config.codex.codex_exclusions,
            ),
        };
        Self {
            chapter: config.entry.chapter,
            difficulty: config.entry.difficulty,
            target: config.codex.target,
            slot: config.codex.slot,
            element: config.codex.regular_element,
            minimum_pt,
            requirements: requirements.clone(),
            exclusions: exclusions.clone(),
        }
    }
}

impl Round {
    pub fn cultivation_position(&self) -> Option<crate::entry::CultivationPosition> {
        use crate::entry::{CultivationPosition, CultivationSource};
        self.entry
            .formation
            .position(&self.config.entry)
            .or_else(|| {
                self.config
                    .entry
                    .auto_character
                    .is_none()
                    .then(|| CultivationPosition {
                        actor: self.goals.actor(),
                        source: CultivationSource::LegacyManual,
                    })
            })
    }

    pub fn choose_cultivation(&mut self, actor: crate::GoalActor) {
        self.entry.formation.choose_for_run(actor);
        self.config.apply_cultivation(&mut self.goals, actor);
    }

    pub fn new(engine: EngineConfig, config: RoundConfig, goals: GoalLedger, now_ms: u64) -> Self {
        Self::with_engine(Engine::new(engine, now_ms), config, goals)
    }

    fn with_engine(mut engine: Engine, mut config: RoundConfig, mut goals: GoalLedger) -> Self {
        engine.task = config.combat.mode;
        config.sync_taboo_target();
        if let Some(formation) = config.entry.registered_formation {
            config.apply_cultivation(&mut goals, formation.actor());
        }
        Self {
            engine,
            combat: Default::default(),
            sortie: Default::default(),
            common: CommonState::default(),
            routes: Routes::default(),
            goals,
            config,
            route_undo: BTreeMap::new(),
            flow_undo: BTreeMap::new(),
            rewards: RewardDomain::default(),
            octopus: OctopusRetry::default(),
            takeovers: Takeovers::default(),
            entry: EntryState::default(),
            codex: CodexState::default(),
            season: SeasonState::default(),
            route_survey: Default::default(),
            team_start: None,
            codex_entry_pending: None,
            remembered_entry: None,
            next_transaction: Some(1),
            restart_round_on_stall: false,
            protect_qualified_on_stall: true,
            modal_tracker: ModalTracker::default(),
        }
    }

    pub fn qualified_saves(&self) -> u16 {
        self.entry.qualified_saves
    }

    /// A reward may appear after TeamEnter, before sync_run starts the new ledger.
    pub fn joined_in_progress(&self) -> bool {
        self.team_start.is_none() && !self.entry.active_run() && self.engine.in_run()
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

    pub fn restarting_round_on_stall(&self) -> bool {
        self.engine.restarting_round()
    }

    pub fn can_skip_confirmation_ocr(&self, now_ms: u64) -> bool {
        self.modal_tracker.cause(now_ms, &self.engine).is_some()
    }

    fn reset_for_start(
        &mut self,
        now_ms: u64,
        engine: Option<EngineConfig>,
        config: RoundConfig,
        goals: GoalLedger,
    ) {
        use crate::combat::TaskMode;
        let from_farm = self.config.combat.mode == TaskMode::Farm;
        let to_farm = config.combat.mode == TaskMode::Farm;
        let mut next = Self::with_engine(self.engine.restart(now_ms, engine), config, goals);
        if next.config.combat.mode == self.config.combat.mode
            && next.config.combat.strategy == self.config.combat.strategy
            && next.config.combat.needs_probes()
        {
            // A new task on the same link starts a new tally. A gesture from
            // before Stop can still take effect on the current game board.
            next.combat.retain_unverified_input(&self.combat);
        }
        // 编队可早于 TeamEnter 核实。独立任务和尚未生效的返回都不能替换旧入口。
        let previous = EntrySignature::from(&self.config);
        use crate::entry::EntryNavigation;
        next.remembered_entry =
            if from_farm && self.entry.navigation() != EntryNavigation::Unverified {
                Some(RememberedEntry::from_round(self))
            } else {
                self.remembered_entry.clone()
            };
        if to_farm {
            let requested = EntrySignature::from(&next.config);
            if (from_farm && self.entry.requires_home())
                || next
                    .remembered_entry
                    .as_ref()
                    .is_some_and(|entry| entry.signature != requested)
            {
                next.entry.require_entry_recheck();
                next.config.apply_entered_codex(None, &mut next.goals);
            } else if from_farm {
                // 局内重启会重建导航状态，已核实的同一入口仍有效，直到确认回到主页。
                let reuse = previous == requested
                    && (next.remembered_entry.is_some() || self.entry.last_business().is_none());
                let details = self.config.entered_codex.filter(|_| reuse);
                next.config.apply_entered_codex(details, &mut next.goals);
                next.codex_entry_pending = self.codex_entry_pending.filter(|_| reuse);
            }
            if !next.entry.requires_home()
                && requested.chapter == crate::entry::Chapter::Season
                && next.remembered_entry.as_ref().is_some_and(|entry| {
                    entry.signature == requested && entry.navigation == EntryNavigation::Verified
                })
            {
                next.entry.accept_verified_team();
            }
        }
        next.next_transaction = self.next_transaction;
        next.restart_round_on_stall = self.restart_round_on_stall;
        next.protect_qualified_on_stall = self.protect_qualified_on_stall;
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
        frame: FrameSnapshot,
        observed: &RoundObservation,
    ) -> RoundStep {
        let (input, mut output) = self.prepare_frame(now_ms, frame, observed);
        if input.frame.page != PageId::Battle
            || !input.frame.is_complete()
            || input.frame.flags.network_retry
        {
            self.combat.interrupt();
        }
        self.common.observe_notice_visibility(now_ms, input.frame);
        let (mut step, facts) = self.drive_confirmed(now_ms, &input, &mut output);
        if input.frame.page == PageId::Formation
            && let Some(position) = self.entry.formation.position(&self.config.entry)
            && (self.goals.actor() != position.actor
                || self.config.recipient.actor != position.actor)
        {
            self.config
                .apply_cultivation(&mut self.goals, position.actor);
        }
        if input.frame.page == PageId::Notice
            && matches!(&step, EngineStep::Collected(token) if token.action==ActionTag::MaskEngravingConfirm)
        {
            self.common.engraving_received(self.engine.visit(), now_ms);
        }
        // Loading may bypass the rules while Engine is retiring a pending input.
        if input.frame.page == PageId::Loading
            && input.frame.is_complete()
            && !input.frame.flags.network_retry
            && !matches!(
                step,
                EngineStep::Wait(crate::WaitReason::StaleInput) | EngineStep::HoldForUser(_)
            )
        {
            self.common.withdrawal_loading();
        }
        self.recover_in_round(input.frame, &mut step);
        self.finish_frame(input, output, step, facts)
    }

    fn retain_live_attempts(&mut self) {
        self.route_undo
            .retain(|id, _| self.engine.owns_attempt(*id));
        self.flow_undo.retain(|id, _| self.engine.owns_attempt(*id));
        self.rewards.retain_live_attempts(&self.engine);
    }

    fn release_receipt_input(&mut self, token: ReceiptEvidence, visit: crate::PageVisit) {
        use crate::ActionTag::*;
        self.common.cancel_transaction(token.transaction);
        self.routes.shop.retire_refresh(token.transaction, true);
        match token.action {
            PaidRewardConfirm | FreeRewardConfirm => self
                .rewards
                .recipient
                .verified_cancel(visit, token.action == PaidRewardConfirm),
            RemovalConfirm | RemovalPartialConfirm => {
                self.rewards.cards.expire_transaction(token.action);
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
        if !expired {
            self.goals.cancel_assignment(id);
        }
        self.routes.shop.retire_refresh(id, expired);
        if let Some((token, visit)) = owned {
            self.rewards.power.ack(token);
            if expired {
                return;
            }
            self.rewards.cards.verified_cancel(token.action);
            self.codex.verified_cancel(token.action);
            match token.action {
                crate::ActionTag::PaidRewardConfirm | crate::ActionTag::FreeRewardConfirm => {
                    self.rewards.recipient.verified_cancel(
                        visit,
                        token.action == crate::ActionTag::PaidRewardConfirm,
                    );
                }
                crate::ActionTag::DesireReceiptClose => self.rewards.desire_shop.clear(),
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
        let recovering = self.engine.restarting_round();
        if recovering && intent.action == crate::ActionTag::EscapeConfirm {
            // Round recovery owns navigation until the verified escape page.
            self.common.escape_requested = true;
        }
        if !(recovering && intent.action == crate::ActionTag::EscapeMenu) {
            self.common.record_dispatch(intent, ctx, common);
        }
        self.modal_tracker.dispatched(intent, ctx);
        self.combat.dispatched(intent);
        if self.config.combat.is_sortie() {
            self.sortie.dispatched(intent);
        }
        if let Some(undo) = undo {
            self.route_undo.insert(intent.attempt, undo);
        }
        if intent.transaction.is_some() {
            self.next_transaction = self.next_transaction.and_then(|id| id.checked_add(1));
        }
    }

    /// Mark a host-verified app reopen; device access belongs to the driver.
    pub fn prepare_reopen_on_route(&mut self) {
        self.modal_tracker.pause();
        let protected = self.rewards.cards.removal_in_progress()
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
            self.combat.pause();
            self.rewards.cards.interrupt_removal();
            self.entry.pause_run();
            self.modal_tracker.pause();
        }
        let canceled = match event {
            EngineEvent::VerifiedCancel(id) => Some((id, self.engine.receipt_owner(id))),
            _ => None,
        };
        let resuming = event == EngineEvent::Resume;
        let restarting = matches!(
            &event,
            EngineEvent::RecoveryFinished(_, true) | EngineEvent::RecoveryLaunchUnverified(_)
        );
        let step = self.engine.step(now_ms, event);
        if restarting && step != EngineStep::Wait(crate::WaitReason::StaleInput) {
            self.modal_tracker.pause();
            self.entry.prepare_recovery(
                ReconnectKind::Restart,
                run_evidence(&self.common, &self.goals),
                false,
            );
            self.team_start = None;
            self.codex_entry_pending = None;
        }
        if resuming && !matches!(step, EngineStep::Wait(crate::WaitReason::StaleInput)) {
            self.combat.pause();
            self.rewards.power.resume();
            self.entry.resume_run();
            self.codex.resume_slot(now_ms);
        }
        if let Some((id, owned)) = canceled
            && !matches!(step, EngineStep::Wait(crate::WaitReason::StaleInput))
        {
            self.clear_receipt_owner(id, owned, false);
        }
        if let Some((id, report)) = report
            && !matches!(step, EngineStep::Wait(crate::WaitReason::StaleInput))
        {
            self.modal_tracker.delivered(id, report);
            if report == DeliveryReport::Sent
                && let Some(purchase) = self.modal_tracker.confirmed_purchase(id)
            {
                self.engine.confirm_shop_preview(purchase);
            }
            self.combat.delivery(id, report, now_ms);
            if self.config.combat.is_sortie() {
                self.sortie.delivery(id, report, now_ms);
            }
            self.common.record_delivery(id, report, now_ms);
            if report == DeliveryReport::NotSent {
                self.route_survey.not_sent(id);
                if self
                    .codex_entry_pending
                    .is_some_and(|pending| pending.attempt == id)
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
            if let Some(change) = self.flow_undo.remove(&id) {
                let entering = matches!(change, FlowChange::Codex(_, ActionTag::CodexEnter));
                if report == DeliveryReport::NotSent {
                    change.restore(self);
                } else if report == DeliveryReport::Sent
                    && let FlowChange::Season(previous) = change
                {
                    self.season.s5.boss_choice_sent(&previous.s5);
                }
                if entering {
                    self.codex.enter_delivery(report);
                }
            }
            self.rewards.delivered(
                id,
                report,
                &mut self.routes,
                &mut self.common,
                &mut self.goals,
            );
            if let Some(undo) = self.route_undo.remove(&id) {
                if report == DeliveryReport::NotSent {
                    undo.restore(&mut self.routes);
                } else if let RouteChange::Event(previous) = &undo
                    && let Some((visit, tag)) = self.routes.events.new_confirmation_since(previous)
                {
                    // The old option's limit cannot verify or veto a different option.
                    // As on the first pick, the rule still checks the actual selection.
                    self.engine.retire_retry(visit, tag);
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
        aborted: flow.escape_seen,
        storage_offered: flow.storage_offered,
        storage_completed: flow.storage_completed,
        storage_confirmed: flow.storage_confirmed,
        storage_result: flow.storage_result,
        season_returned: flow.season_returned,
        debug_storage_handled: flow.debug_storage_handled,
        has_required_goals: goals.has_required_goals(),
        qualified: goals.status() == GoalStatus::Collected,
        ready_to_stop: goals.ready_to_stop(),
    }
}
