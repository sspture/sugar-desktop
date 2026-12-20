//! Resolve page visits and choose at most one action per frame. Delivery,
//! reward attribution and recovery each have one owner below.
mod input;
mod receipts;
mod recovery;

use receipts::ReceiptFrame;

use crate::frame::FrameKey;
use crate::page_loop::{PageLoop, PageLoopEvidence};
use crate::reward_flow::{RewardFollowup, RewardReadback, VerifiedReward};
use crate::{
    ActionSpec, ActionTag, AttemptId, Completion, CrystalSpend, FrameQuality, FrameSnapshot,
    InputCommand, InterruptPolicy, LogicalPoint, MotionFingerprint, PageId, PageVisit, PausePolicy,
    ReceiptEvidence, RetryPolicy, TransactionId, is_interrupt_page, is_settlement_interrupt,
};
use std::collections::{BTreeMap, BTreeSet};

const STARTUP_WAKE_MS: u64 = 3_000;
const STARTUP_WAKE_LIMIT: u8 = 3;
pub(crate) const UNKNOWN_RESTART_MS: u64 = 50_000;
/// Outer bound for releasing a touch and awaiting one host recovery report.
pub const RECOVERY_TIMEOUT_MS: u64 = 31_000;
const CRYSTAL_CANCEL_WAIT_MS: u64 = 1_000;
const CRYSTAL_PROOF_WAIT_MS: u64 = 5_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RunMode {
    #[default]
    Formal,
    Debug,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Performance {
    Fast,
    #[default]
    Normal,
    Slow,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Watchdog {
    #[default]
    Recover,
    /// Run ordinary business inputs and stop when a stall needs intervention.
    Pause,
    ObserveOnly,
    Disabled,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EngineConfig {
    pub mode: RunMode,
    pub performance: Performance,
    pub watchdog: Watchdog,
    pub delay_multiplier: u8,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ProgressMark(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PauseReason {
    User,
    CrystalSpendGuard,
    CrystalSpendGuardBlocked,
    UnknownInDebug,
    StalledInDebug,
    ActionNeedsUser,
    CodexSlotBlocked(&'static str),
    FormationBlocked(&'static str),
    FormationPosition,
    RecoveryExhausted,
    QualifiedStall,
    QualifiedCollapse,
    CounterExhausted,
    RunComplete,
    QualifiedPlanUnavailable,
    OctopusTargetFound,
    S3Qualified,
    S5QualifiedFinalShop,
    BattleTakeover,
    BattleComplete,
    SortieComplete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitReason {
    Confirming,
    Unknown,
    Idle,
    AwaitingDelivery,
    AwaitingEvidence,
    BackoffUntil(u64),
    BlockedTransaction,
    StaleInput,
    Recovering,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Recovery {
    ClearRecognition,
    RecheckFrame,
    StaticUnknown,
    Watchdog,
    RepeatedPageLoop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecoveryIntent {
    pub reason: Recovery,
    /// Present only for a recovery that needs an out-of-engine acknowledgement.
    pub ticket: Option<AttemptId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionIntent {
    pub attempt: AttemptId,
    pub action: ActionTag,
    pub input: InputCommand,
    pub visit: PageVisit,
    pub transaction: Option<TransactionId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineStep {
    Wait(WaitReason),
    Act(ActionIntent),
    HoldForUser(PauseReason),
    Collected(ReceiptEvidence),
    Recover(RecoveryIntent),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuleDecision {
    Idle,
    DeferLoginUntil(u64),
    Offer(ActionSpec),
    Hold(PauseReason),
    Milestone(ProgressMark),
    Recover(Recovery),
}

/// The rule sees only a confirmed, complete frame at a point where it may propose work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuleContext {
    pub frame: FrameSnapshot,
    pub visit: PageVisit,
    pub now_ms: u64,
    pub has_suspended: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryReport {
    Sent,
    NotSent,
    DeliveryUnknown,
    TimedOut,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineEvent {
    Delivery(AttemptId, DeliveryReport),
    Pause,
    Resume,
    /// The operator verified cancellation. The same transaction id cannot be sent again.
    VerifiedCancel(TransactionId),
    RecoveryFinished(AttemptId, bool),
    /// The previous game session ended, but the new launch still needs evidence.
    RecoveryLaunchUnverified(AttemptId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DeliveryState {
    AwaitingReport,
    Sent,
    Uncertain,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Deadline {
    Running(u64),
    Frozen(u64),
}

impl Deadline {
    fn freeze(&mut self, now: u64) {
        if let Self::Running(until) = *self {
            *self = Self::Frozen(until.saturating_sub(now));
        }
    }

    fn resume(&mut self, now: u64) {
        if let Self::Frozen(remaining) = *self {
            *self = Self::Running(now.saturating_add(remaining));
        }
    }

    fn elapsed(self, now: u64) -> bool {
        matches!(self,Self::Running(until) if now>=until)
    }
}

/// The receipt has no lifetime separate from the action that can prove it.
#[derive(Debug)]
pub struct ActiveTransaction {
    token: ReceiptEvidence,
    reward: Option<RewardFollowup>,
    free_gear_notice: Option<crate::reward_flow::FreeGearNotice>,
    inference_conflicted: bool,
}

#[derive(Debug)]
struct Pending {
    action: ActionTag,
    completion: Completion,
    origin: FrameKey,
    visit: PageVisit,
    attempt: AttemptId,
    origin_sequence: u64,
    delivery: DeliveryState,
    deadline: Deadline,
    nightmare_retry_at: Option<u64>,
    transaction: Option<ActiveTransaction>,
    result_until: u64,
    settlement_interrupted: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct RetryState {
    sends: u32,
    ready_at: u64,
    // Switching actions needs a failed result, not just the last issued attempt.
    fallback_ready: bool,
}

/// Read-only feedback for a single confirmed decision. The owning visit is
/// known only after page confirmation and any previous input has been resolved.
#[derive(Clone, Copy)]
pub(crate) struct RuleFeedback<'a> {
    engine: &'a Engine,
    continued: bool,
    pub(crate) restarting_round: bool,
}

impl RuleFeedback<'_> {
    pub(crate) fn action_sends(self, tag: ActionTag) -> u32 {
        self.engine
            .retries
            .get(&(self.engine.visit, tag))
            .map_or(0, |state| state.sends)
    }

    pub(crate) fn fast_retries_exhausted(self, tag: ActionTag) -> bool {
        // On return from a preview the first frame may just be a brief echo.
        // Don't press Back on that transition. The original send limit still applies.
        self.continued
            && self
                .engine
                .retries
                .get(&(self.engine.visit, tag))
                .is_some_and(|s| s.exhausted(tag.policy().retry))
    }

    pub(crate) fn fallback_ready(self, tag: ActionTag) -> bool {
        self.engine
            .retries
            .get(&(self.engine.visit, tag))
            .is_some_and(|s| s.fallback_ready)
    }
}

impl RetryState {
    fn exhausted(&self, retry: RetryPolicy) -> bool {
        let retries = match retry {
            RetryPolicy::Never => 0,
            RetryPolicy::Limited(count) => count,
            RetryPolicy::Navigation { fast_retries, .. } => fast_retries,
        };
        // One initial input plus the policy's retries.
        self.sends > u32::from(retries)
    }
}

#[derive(Clone, Copy, Debug)]
enum UnknownStage {
    Clear,
    FirstTap,
    SecondTap,
    Back,
    Finished,
}

impl UnknownStage {
    fn index(self) -> usize {
        match self {
            Self::Clear => 0,
            Self::FirstTap => 1,
            Self::SecondTap => 2,
            Self::Back | Self::Finished => 3,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct StartupWake {
    at_ms: u64,
    remaining: u8,
}

#[derive(Clone, Copy, Debug)]
struct QuietScreen {
    sample: MotionFingerprint,
    since: u64,
    last: u64,
    stage: UnknownStage,
}

#[derive(Clone, Copy, Debug)]
enum RecoveryAttempt {
    Dispatch { ticket: AttemptId, expires: u64 },
    BackingOff { until: u64 },
    Starting { until: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stall {
    Page(FrameKey),
    Loop([PageId; 2]),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RoundRestart {
    Available,
    Escaping {
        until: u64,
        // Only a stalled page still awaiting its first escape input can be superseded.
        stalled: Option<Stall>,
    },
    Escalated,
}

#[derive(Clone, Copy, Debug)]
struct CrystalGuard {
    evidence: Option<CrystalSpend>,
    consecutive: u8,
    clear_frames: u8,
    cancels: u8,
    cancel_attempt: Option<AttemptId>,
    blocked_before_send: bool,
    retry_at: u64,
    started_at: u64,
    last_seen: u64,
}

#[derive(Debug)]
pub struct Engine {
    /// Short, stand-alone tasks never own the surrounding game or its lifecycle.
    pub(crate) task: crate::combat::TaskMode,
    config: EngineConfig,
    now: u64,
    last_progress: u64,
    last_frame: Option<u64>,
    visit_counter: u64,
    attempt_counter: u64,
    visit: PageVisit,
    current: Option<FrameKey>,
    flash_memory_limit_origin: Option<PageId>,
    business: Option<(FrameKey, PageVisit)>,
    candidate: Option<FrameKey>,
    confirmed_grace: bool,
    pending: Option<Pending>,
    same_page_dispatch: Option<(AttemptId, u64)>,
    not_before_ms: u64,
    suspended: Vec<Pending>,
    // These records may collect a result but never own the input channel.
    observing: Vec<Pending>,
    released_inputs: Vec<(ReceiptEvidence, PageVisit)>,
    // Only the idempotency key survives retirement. It carries no receipt or business state.
    spent: BTreeSet<TransactionId>,
    expired_receipts: Vec<(ReceiptEvidence, PageVisit)>,
    quarantined: BTreeSet<(PageVisit, ActionTag)>,
    retries: BTreeMap<(PageVisit, ActionTag), RetryState>,
    milestones: BTreeSet<ProgressMark>,
    paused: Option<PauseReason>,
    startup_wake: Option<StartupWake>,
    story_unknown_tapped: Option<PageVisit>,
    unknown_since: Option<u64>,
    quiet: Option<QuietScreen>,
    crystal: Option<CrystalGuard>,
    exit_attempt: Option<(FrameKey, u64)>,
    in_run: bool,
    round_restart: RoundRestart,
    recovery: Option<RecoveryAttempt>,
    recovery_origin: Option<PageId>,
    recovery_attempts: u8,
    recovery_failures: u8,
    page_loop: PageLoop,
    repeated_page_loop: Option<PageLoopEvidence>,
}

impl Engine {
    pub fn new(config: EngineConfig, now_ms: u64) -> Self {
        Self {
            task: Default::default(),
            config,
            now: now_ms,
            last_progress: now_ms,
            last_frame: None,
            visit_counter: 0,
            attempt_counter: 0,
            visit: PageVisit::default(),
            current: None,
            flash_memory_limit_origin: None,
            business: None,
            candidate: None,
            confirmed_grace: false,
            pending: None,
            same_page_dispatch: None,
            not_before_ms: 0,
            suspended: Vec::new(),
            observing: Vec::new(),
            released_inputs: Vec::new(),
            spent: BTreeSet::new(),
            expired_receipts: Vec::new(),
            quarantined: BTreeSet::new(),
            retries: BTreeMap::new(),
            milestones: BTreeSet::new(),
            paused: None,
            startup_wake: (config.mode == RunMode::Formal).then_some(StartupWake {
                at_ms: now_ms.saturating_add(STARTUP_WAKE_MS),
                remaining: STARTUP_WAKE_LIMIT,
            }),
            story_unknown_tapped: None,
            unknown_since: None,
            quiet: None,
            crystal: None,
            exit_attempt: None,
            in_run: false,
            round_restart: RoundRestart::Available,
            recovery: None,
            recovery_origin: None,
            recovery_attempts: 0,
            recovery_failures: 0,
            page_loop: PageLoop::default(),
            repeated_page_loop: None,
        }
    }

    pub fn visit(&self) -> PageVisit {
        self.visit
    }
    pub fn current_page(&self) -> Option<PageId> {
        self.current.map(|key| key.page)
    }
    /// A new board can have the same page id before it is confirmed.
    /// Diagnostics must not report progress from that candidate alone.
    pub fn frame_confirmed(&self, frame: FrameSnapshot) -> bool {
        self.last_frame == Some(frame.sequence)
            && frame.is_complete()
            && self.candidate.is_none()
            && self.current.is_some_and(|key| key.same_screen(frame.key()))
    }

    pub(crate) fn confirmed_board(&self, frame: FrameSnapshot) -> Option<crate::BoardFingerprint> {
        self.current
            .filter(|k| k.same_screen(frame.key()))
            .and_then(|k| k.board)
    }

    pub(crate) fn in_run(&self) -> bool {
        self.in_run
    }
    pub(crate) fn restarting_round(&self) -> bool {
        matches!(self.round_restart, RoundRestart::Escaping { .. })
    }
    pub(crate) fn business_page(&self) -> Option<PageId> {
        self.business.map(|(key, _)| key.page)
    }
    pub(crate) fn business_visit(&self) -> Option<PageVisit> {
        self.business.map(|(_, visit)| visit)
    }
    pub fn suspended_count(&self) -> usize {
        self.suspended.len()
    }

    pub(crate) fn retire_retry(&mut self, visit: PageVisit, tag: ActionTag) {
        self.retries.remove(&(visit, tag));
    }

    // A new dialog can reuse the previous footer and page visit. Only the
    // generic button and its Back belong to the old prompt, never a receipt.
    pub(crate) fn retire_modal(&mut self, visit: PageVisit, key: FrameKey) {
        if self.visit != visit || self.current != Some(key) {
            return;
        }
        self.retire_retry(visit, ActionTag::DismissModal);
        if self.pending.as_ref().is_some_and(|p| {
            p.visit == visit
                && p.action == ActionTag::DismissModal
                && p.delivery != DeliveryState::AwaitingReport
        }) {
            self.pending = None;
        }
        if self.exit_attempt.is_some_and(|(origin, _)| origin == key) {
            self.exit_attempt = None;
        }
    }

    pub(crate) fn feedback(&self, previous: PageVisit) -> RuleFeedback<'_> {
        RuleFeedback {
            engine: self,
            continued: previous == self.visit,
            restarting_round: self.restarting_round(),
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.now
    }

    pub fn mode(&self) -> RunMode {
        self.config.mode
    }

    pub(crate) fn restart(&self, now_ms: u64, config: Option<EngineConfig>) -> Self {
        let mut engine = Self::new(config.unwrap_or(self.config), now_ms);
        engine.attempt_counter = self.attempt_counter;
        engine.crystal = self.crystal.map(|guard| CrystalGuard {
            consecutive: 0,
            clear_frames: 0,
            cancels: 0,
            cancel_attempt: None,
            blocked_before_send: false,
            retry_at: now_ms,
            started_at: now_ms,
            last_seen: now_ms,
            ..guard
        });
        engine
    }

    pub fn pending_attempt(&self) -> Option<AttemptId> {
        self.pending.as_ref().map(|action| action.attempt)
    }

    pub(crate) fn memory_limit_confirmation_origin(&self) -> Option<PageId> {
        if let Some(origin) = self.flash_memory_limit_origin
            && self.current_page() == Some(PageId::Confirmation)
        {
            return Some(origin);
        }
        self.pending
            .iter()
            .chain(self.suspended.iter().rev())
            .filter(|action| action.delivery != DeliveryState::AwaitingReport)
            .find_map(|action| match (action.action, action.origin.page) {
                (ActionTag::CopyPresetConfirm | ActionTag::EventCopyReceipt, PageId::CopyList) => {
                    Some(action.origin.page)
                }
                (ActionTag::FlashEffectChoose, PageId::FlashEffect | PageId::FlashEffectNext)
                    if self
                        .current
                        .is_some_and(|key| key.same_screen(action.origin)) =>
                {
                    Some(action.origin.page)
                }
                _ => None,
            })
    }

    pub fn owns_attempt(&self, id: AttemptId) -> bool {
        self.same_page_dispatch
            .is_some_and(|(attempt, _)| attempt == id)
            || self
                .pending
                .iter()
                .chain(self.suspended.iter())
                .chain(self.observing.iter())
                .any(|pending| pending.attempt == id)
    }

    pub fn interval_ms(&self, step: &EngineStep) -> u64 {
        let profile = match self.config.performance {
            Performance::Fast => 0,
            Performance::Normal => 1,
            Performance::Slow => 2,
        };
        if self.paused.is_some() {
            return 100;
        }
        let urgent = |key: FrameKey| key.page == PageId::Battle || is_interrupt_page(key.page);
        if self.current.is_some_and(urgent) || self.candidate.is_some_and(urgent) {
            return [100, 150, 150][profile];
        }
        if matches!(step, EngineStep::Wait(WaitReason::Confirming)) {
            return [150, 250, 350][profile];
        }
        if self.recovery.is_some()
            || self.unknown_since.is_some()
            || self.current.is_some_and(|key| {
                matches!(
                    key.page,
                    PageId::NightmarePrompt
                        | PageId::Escape
                        | PageId::Settlement
                        | PageId::CheckpointNotice
                        | PageId::Dice
                        | PageId::CollapseNotice
                        | PageId::PowerNotice
                        | PageId::MemoryUpgrade
                )
            })
        {
            return [100, 150, 350][profile];
        }
        let interval = [250, 500, 1000][profile];
        if let EngineStep::Wait(WaitReason::BackoffUntil(at)) = step {
            interval.min(at.saturating_sub(self.now))
        } else {
            interval
        }
    }

    pub fn not_before_ms(&self) -> u64 {
        self.not_before_ms
    }

    pub fn on_frame(
        &mut self,
        now_ms: u64,
        frame: FrameSnapshot,
        rule: impl FnOnce(RuleContext) -> RuleDecision,
    ) -> EngineStep {
        if now_ms < self.now {
            return EngineStep::Wait(WaitReason::StaleInput);
        }
        self.now = now_ms;
        self.frame(frame, None, |context, _| rule(context))
    }

    pub fn step(&mut self, now_ms: u64, event: EngineEvent) -> EngineStep {
        if now_ms < self.now {
            return EngineStep::Wait(WaitReason::StaleInput);
        }
        self.now = now_ms;
        match event {
            EngineEvent::Delivery(attempt, report) => self.delivery(attempt, report),
            EngineEvent::Pause => self.hold(PauseReason::User),
            EngineEvent::Resume => self.resume(),
            EngineEvent::VerifiedCancel(id) => self.cancel(id),
            EngineEvent::RecoveryFinished(id, success) => self.finish_recovery(id, success),
            EngineEvent::RecoveryLaunchUnverified(id) => {
                let step = self.finish_recovery(id, false);
                if step != EngineStep::Wait(WaitReason::StaleInput) {
                    self.in_run = false;
                }
                step
            }
        }
    }

    pub fn take_repeated_page_loop(&mut self) -> Option<PageLoopEvidence> {
        self.repeated_page_loop.take()
    }

    /// Whether the loop detector still needs the original frame for this sent input.
    pub fn retains_page_loop_frame(&self, sequence: u64) -> bool {
        self.page_loop.contains_sequence(sequence)
    }

    fn next_attempt(&mut self) -> Option<AttemptId> {
        self.attempt_counter = self.attempt_counter.checked_add(1)?;
        Some(AttemptId(self.attempt_counter))
    }

    fn pause_action(action: &mut Pending, now: u64) -> bool {
        match action.action.policy().pause {
            PausePolicy::Discard => false,
            PausePolicy::Retain => {
                action.deadline.freeze(now);
                true
            }
        }
    }

    pub(crate) fn hold(&mut self, reason: PauseReason) -> EngineStep {
        if self.restarting_round() {
            self.round_restart = RoundRestart::Escalated;
        }
        self.page_loop = PageLoop::default();
        self.paused = Some(reason);
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.transaction.is_some())
            && let Some(pending) = self.pending.take()
        {
            self.release_input(pending, false);
        }
        if self
            .pending
            .as_mut()
            .is_some_and(|p| !Self::pause_action(p, self.now))
        {
            self.pending = None;
        }
        self.suspended
            .retain_mut(|p| Self::pause_action(p, self.now));
        self.current = None;
        self.flash_memory_limit_origin = None;
        self.candidate = None;
        self.unknown_since = None;
        self.quiet = None;
        self.recovery = None;
        self.exit_attempt = None;
        EngineStep::HoldForUser(reason)
    }

    fn resume(&mut self) -> EngineStep {
        if self.paused.take().is_some() {
            self.note_progress();
            self.current = None;
            self.candidate = None;
            if let Some(guard) = &mut self.crystal {
                guard.consecutive = 0;
                guard.cancels = 0;
                guard.cancel_attempt = None;
                guard.retry_at = self.now;
                guard.started_at = self.now;
            }
            // Manual resume re-arms the visible action. Nested interrupts keep their frozen time.
            if let Some(action) = self.pending.as_mut() {
                action.deadline =
                    Deadline::Running(self.now.saturating_add(action.action.policy().timeout_ms));
            }
        }
        EngineStep::Wait(WaitReason::Confirming)
    }

    fn frame(
        &mut self,
        mut frame: FrameSnapshot,
        readback: Option<&mut ReceiptFrame<'_>>,
        rule: impl FnOnce(RuleContext, RuleFeedback<'_>) -> RuleDecision,
    ) -> EngineStep {
        let previous_visit = self.visit;
        if let Some(step) = self.prepare_frame(frame) {
            return step;
        }
        if let Some(step) = self.confirm_page(&mut frame) {
            return step;
        }

        // A delayed reward can be credited while another input is still pending.
        // Resolve both before asking the current page what to do.
        let evidence = readback.as_ref().map(|result| result.evidence);
        if let Some(step) = self.settle_feedback(&mut frame, readback) {
            return step;
        }
        if let Some(step) = self.advance(frame, evidence) {
            return step;
        }
        if let Some(step) = self.wait_for_input(frame) {
            return step;
        }

        let context = RuleContext {
            frame,
            visit: self.visit,
            now_ms: self.now,
            has_suspended: !self.suspended.is_empty(),
        };
        let decision = rule(context, self.feedback(previous_visit));
        self.apply_decision(frame, decision)
    }

    fn prepare_frame(&mut self, frame: FrameSnapshot) -> Option<EngineStep> {
        if self.last_frame.is_some_and(|last| frame.sequence <= last) {
            return Some(EngineStep::Wait(WaitReason::StaleInput));
        }
        self.last_frame = Some(frame.sequence);
        // Even a single interrupted frame cancels the early retry. Keep the NAV
        // deadline intact and always let the current page decide the next tap.
        if let Some(p) = &mut self.pending
            && p.nightmare_retry_at.is_some()
            && (!frame.flags.nightmare_retry_ready
                || !frame.is_complete()
                || frame.is_interrupt()
                || frame.flags.crystal_spend.is_some()
                || frame.key() != p.origin
                || self.visit != p.visit)
        {
            p.nightmare_retry_at = None;
        }
        if let Some(reason) = self.paused {
            return Some(EngineStep::HoldForUser(reason));
        }
        if frame.is_complete() && frame.page != PageId::Loading {
            self.startup_wake = None;
        }
        if self.task.battle_only() && frame.flags.crystal_spend.is_some() {
            return Some(self.hold(PauseReason::CrystalSpendGuard));
        }
        if let Some(step) = self.guard_crystal(frame) {
            if self.recovery.is_some() {
                self.candidate = None;
            }
            self.page_loop = PageLoop::default();
            return Some(step);
        }
        if self.task == crate::combat::TaskMode::Assist {
            // The player owns navigation. Never wake, back out, or restart on
            // a non-battle screen, even if they stay there for several minutes.
            if frame.page != PageId::Battle || self.current_page() != Some(PageId::Battle) {
                self.last_progress = self.now;
            }
            if !frame.is_complete() || frame.flags.network_retry {
                self.candidate = None;
                return Some(EngineStep::Wait(WaitReason::Idle));
            }
        }
        if let Some(step) = self.recovering_frame(frame) {
            return Some(step);
        }
        if self
            .same_page_dispatch
            .is_some_and(|(_, expires)| self.now >= expires)
        {
            self.same_page_dispatch = None;
            self.cool_after_input();
        }
        self.expire_results();
        if !frame.is_complete() || frame.page == PageId::Loading && self.has_actions() {
            if self.round_restart_expired() {
                return Some(self.recover(Recovery::Watchdog));
            }
            return Some(self.unknown(frame));
        }
        None
    }

    fn confirm_page(&mut self, frame: &mut FrameSnapshot) -> Option<EngineStep> {
        let key = frame.key();
        if self.current != Some(key) {
            let moving_text =
                key.story_arrow() && self.candidate.is_some_and(|prev| prev.board_changed(key));
            if moving_text
                && let Some(current) = self
                    .current
                    .filter(|old| old.story_arrow() && old.same_screen(key))
            {
                // Two matching arrows allow progression. Only stable new text can
                // complete the old tap and grant a fresh retry budget.
                self.candidate = Some(key);
                frame.board = current.board;
            } else if self.candidate != Some(key) && !moving_text {
                self.candidate = Some(key);
                if self.round_restart_expired() && !frame.ends_run() {
                    return Some(self.recover(Recovery::Watchdog));
                }
                if self.watchdog_due(self.last_progress, frame.flags.blank_flash) {
                    if self.confirmed_grace {
                        return Some(self.watchdog());
                    }
                    self.confirmed_grace = true;
                }
                return Some(EngineStep::Wait(WaitReason::Confirming));
            } else if !self.confirm(*frame) {
                return Some(self.hold(PauseReason::CounterExhausted));
            }
        } else {
            // An intervening frame from the already-confirmed page breaks the candidate sequence.
            self.candidate = None;
        }
        self.unknown_since = None;
        self.quiet = None;
        if self.play_resumed_before_escape(*frame) {
            self.round_restart = RoundRestart::Available;
        } else if frame.page == PageId::Escape
            && let RoundRestart::Escaping { stalled, .. } = &mut self.round_restart
        {
            // A delivered menu tap can be ignored by the game. Commit to
            // the restart only once the escape page is actually visible.
            *stalled = None;
        }
        if self.round_restart_expired() {
            return Some(self.recover(Recovery::Watchdog));
        }
        self.page_loop.observe(*frame);
        None
    }

    fn wait_for_input(&mut self, frame: FrameSnapshot) -> Option<EngineStep> {
        if let Some((origin, until)) = self.exit_attempt {
            if origin != frame.key() {
                self.exit_attempt = None;
            } else if self.now < until {
                return Some(EngineStep::Wait(WaitReason::BackoffUntil(until)));
            } else if self.config.watchdog == Watchdog::Recover {
                return Some(self.recover(Recovery::Watchdog));
            } else {
                return Some(self.hold(PauseReason::ActionNeedsUser));
            }
        }
        if self.same_page_dispatch.is_some() {
            return Some(EngineStep::Wait(WaitReason::AwaitingDelivery));
        }
        if self.now < self.not_before_ms {
            return Some(EngineStep::Wait(WaitReason::BackoffUntil(
                self.not_before_ms,
            )));
        }
        None
    }

    fn apply_decision(&mut self, frame: FrameSnapshot, decision: RuleDecision) -> EngineStep {
        // A scheduled reconnect is intentional only while the login page is still visible.
        if let RuleDecision::DeferLoginUntil(until) = decision
            && frame.page == PageId::Login
            && self.now < until
        {
            self.last_progress = self.now;
            return EngineStep::Wait(WaitReason::BackoffUntil(until));
        }
        if let RuleDecision::Hold(reason) = decision {
            return self.resolve_hold(frame, reason);
        }
        if matches!(decision, RuleDecision::Recover(_)) && self.has_actions() {
            return EngineStep::Wait(WaitReason::BlockedTransaction);
        }
        if let RuleDecision::Milestone(mark) = decision
            && !frame.is_interrupt()
            && self.milestones.insert(mark)
        {
            self.page_loop = PageLoop::default();
            self.last_progress = self.now;
        }
        if self.watchdog_due(self.last_progress, frame.flags.blank_flash) {
            return self.watchdog();
        }
        if let RuleDecision::Recover(reason) = decision {
            return match reason {
                Recovery::ClearRecognition | Recovery::RecheckFrame => Self::recheck(reason),
                Recovery::StaticUnknown => self.recover(reason),
                Recovery::Watchdog | Recovery::RepeatedPageLoop => {
                    EngineStep::Wait(WaitReason::Idle)
                }
            };
        }
        let RuleDecision::Offer(spec) = decision else {
            return EngineStep::Wait(WaitReason::Idle);
        };
        let step = self.propose(frame, spec);
        if self.config.mode == RunMode::Formal
            && let EngineStep::Act(intent) = &step
            && let Some(evidence) = self.page_loop.prepare(frame, self.now, intent)
        {
            self.repeated_page_loop = Some(evidence);
            return self.recover(Recovery::RepeatedPageLoop);
        }
        step
    }

    fn confirm(&mut self, frame: FrameSnapshot) -> bool {
        let key = frame.key();
        let previous = self.current_page();
        // Completing the flash action retires it even if an earlier dismissal delays the dialog rule.
        self.flash_memory_limit_origin = if frame.page == PageId::Confirmation
            && matches!(
                previous,
                Some(PageId::FlashEffect | PageId::FlashEffectNext)
            ) {
            self.memory_limit_confirmation_origin()
                .filter(|origin| Some(*origin) == previous)
        } else {
            None
        };
        self.current = Some(key);
        self.candidate = None;
        if frame.ends_run() {
            self.in_run = false;
            self.round_restart = RoundRestart::Available;
        } else if frame.indicates_run() {
            self.in_run = true;
        }
        let owner = self
            .pending
            .iter()
            .chain(self.suspended.iter().rev())
            .find(|p| {
                p.origin.same_screen(key) && (p.origin == key || p.action.policy().lock_instance)
            })
            .map(|p| p.visit);
        if let Some(visit) = owner {
            self.visit = visit;
        } else if let Some((_, visit)) = self.business.filter(|(previous, _)| *previous == key) {
            self.visit = visit;
        } else if !self.allocate_visit() {
            return false;
        }
        if !frame.is_interrupt() {
            let changed = self
                .business
                .is_none_or(|(previous, _)| previous.page != key.page);
            if changed {
                // Returning through login to the stalled screen is not progress
                // in the run. Give the page its normal time, not fresh restarts.
                if self
                    .recovery_origin
                    .is_some_and(|page| page == frame.page || frame.page == PageId::Login)
                {
                    self.last_progress = self.now;
                    self.confirmed_grace = false;
                } else {
                    self.note_progress();
                }
                self.milestones.clear();
            }
            self.business = Some((key, self.visit));
        }
        true
    }

    fn allocate_visit(&mut self) -> bool {
        let Some(counter) = self.visit_counter.checked_add(1) else {
            return false;
        };
        self.visit_counter = counter;
        self.visit = PageVisit(counter);
        self.retries.retain(|(visit, _), _| {
            *visit == self.visit
                || self.business.is_some_and(|(_, b)| b == *visit)
                || self
                    .pending
                    .iter()
                    .chain(self.suspended.iter())
                    .any(|p| p.visit == *visit)
        });
        self.quarantined.retain(|(visit, _)| {
            *visit == self.visit || self.business.is_some_and(|(_, saved)| saved == *visit)
        });
        true
    }

    fn note_progress(&mut self) {
        self.last_progress = self.now;
        self.confirmed_grace = false;
        self.recovery_origin = None;
        self.recovery_attempts = 0;
        self.recovery_failures = 0;
    }

    fn guard_crystal(&mut self, frame: FrameSnapshot) -> Option<EngineStep> {
        let Some(evidence) = frame.flags.crystal_spend else {
            let guard = self.crystal.as_mut()?;
            guard.consecutive = 0;
            // A disappearing charge title during the cancel tap is not a new
            // prompt. A clear notice, however, is already a different screen.
            if frame.is_complete()
                && (!frame.is_confirmation_dialog() || self.now >= guard.retry_at)
            {
                guard.clear_frames += 1;
                if guard.clear_frames == 2 {
                    self.crystal = None;
                    self.exit_attempt = None;
                    return None;
                }
            } else {
                guard.clear_frames = 0;
            }
            if !frame.is_complete()
                && self.config.mode == RunMode::Formal
                && matches!(self.config.watchdog, Watchdog::Recover | Watchdog::Pause)
                && self.now.saturating_sub(guard.last_seen) >= UNKNOWN_RESTART_MS
            {
                self.crystal = None;
                return Some(self.recover(Recovery::StaticUnknown));
            }
            return Some(EngineStep::Wait(WaitReason::Confirming));
        };
        let guard = self.crystal.get_or_insert(CrystalGuard {
            evidence: None,
            consecutive: 0,
            clear_frames: 0,
            cancels: 0,
            cancel_attempt: None,
            blocked_before_send: false,
            retry_at: self.now,
            started_at: self.now,
            last_seen: self.now,
        });
        guard.last_seen = self.now;
        guard.clear_frames = 0;
        let matches = match (guard.evidence, evidence) {
            (Some(CrystalSpend::Cancel(a)), CrystalSpend::Cancel(b)) => {
                a.0[0].abs_diff(b.0[0]) <= 4 && a.0[1].abs_diff(b.0[1]) <= 4
            }
            (previous, current) => previous == Some(current),
        };
        guard.consecutive = if matches {
            guard.consecutive.saturating_add(1)
        } else {
            1
        };
        guard.evidence = Some(evidence);
        if guard.blocked_before_send
            && self.now.saturating_sub(guard.started_at) >= CRYSTAL_PROOF_WAIT_MS
        {
            return Some(self.hold(PauseReason::CrystalSpendGuardBlocked));
        }
        if guard.consecutive < 2 {
            if self.now.saturating_sub(guard.started_at) >= CRYSTAL_PROOF_WAIT_MS {
                return Some(self.hold(PauseReason::CrystalSpendGuard));
            }
            return Some(EngineStep::Wait(WaitReason::Confirming));
        }
        if self.now < guard.retry_at {
            return Some(EngineStep::Wait(WaitReason::BackoffUntil(guard.retry_at)));
        }
        if let CrystalSpend::Cancel(point) = evidence
            && point.in_bounds()
            && guard.cancels < 2
        {
            let step = self.recovery_input(ActionTag::CrystalCancel, InputCommand::Tap(point));
            if let EngineStep::Act(intent) = &step
                && let Some(guard) = &mut self.crystal
            {
                guard.cancels += 1;
                guard.cancel_attempt = Some(intent.attempt);
                guard.retry_at = self.now.saturating_add(CRYSTAL_CANCEL_WAIT_MS);
            }
            return Some(step);
        }
        Some(self.hold(PauseReason::CrystalSpendGuard))
    }
}
