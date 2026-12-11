use crate::frame::FrameKey;
use crate::page_loop::{PageLoop, PageLoopEvidence};
use crate::reward_flow::{RewardFollowup, RewardReadback, VerifiedReward};
use crate::{
    ActionSpec, ActionTag, AttemptId, Completion, CrystalSpend, FrameQuality, FrameSnapshot,
    InputCommand, InterruptPolicy, LogicalPoint, MotionFingerprint, PageId, PageVisit, PausePolicy,
    ReceiptEvidence, RetryPolicy, TransactionId, is_interrupt_page, is_settlement_interrupt,
};
use std::collections::{BTreeMap, BTreeSet};

const WATCHDOG_MS: u64 = 180_000;
const STARTUP_WAKE_MS: u64 = 3_000;
const UNKNOWN_SAFE_POINT: LogicalPoint = LogicalPoint::new(640, 30);
const STORY_UNKNOWN_SETTLE_MS: u64 = 3_000;
const QUIET_GAP_MS: u64 = 3_000;
const UNKNOWN_STAGES: [u64; 4] = [10_000, 15_000, 25_000, 35_000];
pub(crate) const UNKNOWN_RESTART_MS: u64 = 50_000;
const RECOVERY_TIMEOUT_MS: u64 = 15_000;
const RECOVERY_BACKOFF_MS: [u64; 3] = [15_000, 60_000, 180_000];
const EXIT_WAIT_MS: u64 = 8_000;
const RESULT_WINDOW_MS: u64 = 10_000;
const RESULT_LIMIT: usize = 16;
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
    RecoveryExhausted,
    CounterExhausted,
    RunComplete,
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
    transaction: Option<ActiveTransaction>,
    result_until: u64,
    settlement_interrupted: bool,
}

struct RewardFrame<'a> {
    evidence: &'a RewardReadback,
    verified: Option<(ReceiptEvidence, VerifiedReward)>,
}

impl Pending {
    fn receipt(&self) -> Option<ReceiptEvidence> {
        self.transaction.as_ref().map(|tx| tx.token)
    }

    fn result_can_follow(&self, frame: FrameSnapshot) -> bool {
        use PageId::*;
        if self.origin.same_screen(frame.key()) || frame.is_interrupt() {
            return true;
        }
        match self.action {
            ActionTag::PaidRewardConfirm | ActionTag::DesireReceiptClose => {
                matches!(frame.page, Shop | DesireReward)
            }
            ActionTag::ShopRefreshConfirm => frame.page == Shop,
            ActionTag::ClinicConfirm => matches!(frame.page, Waypoint50 | ClinicReport),
            _ => frame.page == PowerNotice,
        }
    }

    fn confirmed(&self, frame: FrameSnapshot) -> bool {
        if let Some(receipt) = self.receipt() {
            return frame.receipt == Some(receipt);
        }
        let key = frame.key();
        let policy = self.action.policy();
        if policy.interrupt == InterruptPolicy::Settlement
            && self.settlement_interrupted
            && frame.page == PageId::Settlement
            && self.origin.page == PageId::Settlement
        {
            return true;
        }
        match self.completion {
            Completion::Page(page) => frame.page == page && !self.origin.same_screen(key),
            Completion::OneOf(pages) => {
                pages.contains(&frame.page) && !self.origin.same_screen(key)
            }
            Completion::Departed => !self.origin.same_screen(key) && !frame.is_interrupt(),
            Completion::DepartedOr(pages) => {
                !self.origin.same_screen(key)
                    && (!frame.is_interrupt()
                        || pages.contains(&frame.page) && !frame.flags.network_retry)
            }
            Completion::BoardChanged => self.origin.board_changed(key),
            Completion::Advanced => {
                self.origin.board_changed(key)
                    || !self.origin.same_screen(key) && !frame.is_interrupt()
            }
            Completion::Receipt | Completion::SamePage => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct RetryState {
    sends: u32,
    ready_at: u64,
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
    config: EngineConfig,
    now: u64,
    last_progress: u64,
    last_exhausted: Option<(ActionTag, PageVisit)>,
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
    startup_wake_at: Option<u64>,
    story_unknown_tapped: Option<PageVisit>,
    unknown_since: Option<u64>,
    quiet: Option<QuietScreen>,
    crystal: Option<CrystalGuard>,
    exit_attempt: Option<(FrameKey, u64)>,
    in_run: bool,
    recovery: Option<RecoveryAttempt>,
    recovery_attempts: u8,
    recovery_failures: u8,
    page_loop: PageLoop,
    repeated_page_loop: Option<PageLoopEvidence>,
}

impl Engine {
    pub fn new(config: EngineConfig, now_ms: u64) -> Self {
        Self {
            config,
            now: now_ms,
            last_progress: now_ms,
            last_exhausted: None,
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
            startup_wake_at: (config.mode == RunMode::Formal)
                .then_some(now_ms.saturating_add(STARTUP_WAKE_MS)),
            story_unknown_tapped: None,
            unknown_since: None,
            quiet: None,
            crystal: None,
            exit_attempt: None,
            in_run: false,
            recovery: None,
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
    pub(crate) fn business_page(&self) -> Option<PageId> {
        self.business.map(|(key, _)| key.page)
    }
    pub fn suspended_count(&self) -> usize {
        self.suspended.len()
    }
    pub(crate) fn last_exhausted(&self) -> Option<(ActionTag, PageVisit)> {
        self.last_exhausted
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

    pub(crate) fn take_released_inputs(&mut self) -> Vec<(ReceiptEvidence, PageVisit)> {
        std::mem::take(&mut self.released_inputs)
    }

    pub(crate) fn clear_results(&mut self) {
        for action in std::mem::take(&mut self.observing) {
            self.expire_result(&action);
        }
    }

    pub(crate) fn take_expired_receipts(&mut self) -> Vec<(ReceiptEvidence, PageVisit)> {
        std::mem::take(&mut self.expired_receipts)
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

    pub(crate) fn awaiting_memory_skip_confirmation(&self) -> bool {
        self.pending
            .iter()
            .chain(self.suspended.iter())
            .any(|action| {
                action.action == ActionTag::SkipReward
                    && action.origin.page == PageId::MemoryReplacement
                    && action.delivery != DeliveryState::AwaitingReport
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

    pub fn active_receipts(&self) -> impl Iterator<Item = ReceiptEvidence> + '_ {
        self.suspended
            .iter()
            .chain(self.pending.iter())
            .chain(self.observing.iter())
            .filter_map(Pending::receipt)
    }
    pub(crate) fn receipt_owner(
        &self,
        transaction: TransactionId,
    ) -> Option<(ReceiptEvidence, PageVisit)> {
        self.pending
            .iter()
            .chain(self.suspended.iter())
            .chain(self.observing.iter())
            .find_map(|pending| {
                let token = pending.receipt()?;
                (token.transaction == transaction).then_some((token, pending.visit))
            })
    }

    pub(crate) fn transaction_spent(&self, transaction: TransactionId) -> bool {
        self.spent.contains(&transaction)
    }

    pub fn active_receipt_count(&self) -> usize {
        self.active_receipts().count()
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
        self.frame(frame, None, rule)
    }

    /// Evaluate reward proofs only after the engine confirms the frame.
    pub(crate) fn on_reward_frame(
        &mut self,
        now_ms: u64,
        frame: FrameSnapshot,
        evidence: &RewardReadback,
        rule: impl FnOnce(RuleContext) -> RuleDecision,
    ) -> (EngineStep, Option<VerifiedReward>) {
        if now_ms < self.now {
            return (EngineStep::Wait(WaitReason::StaleInput), None);
        }
        self.now = now_ms;
        let mut readback = RewardFrame {
            evidence,
            verified: None,
        };
        let step = self.frame(frame, Some(&mut readback), rule);
        let facts = match (&step, readback.verified) {
            (EngineStep::Collected(token), Some((verified, facts))) if *token == verified => {
                Some(facts)
            }
            _ => None,
        };
        (step, facts)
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

    fn hold(&mut self, reason: PauseReason) -> EngineStep {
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
            self.last_progress = self.now;
            self.confirmed_grace = false;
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

    fn cancel(&mut self, id: TransactionId) -> EngineStep {
        self.spent.insert(id);
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.receipt().is_some_and(|token| token.transaction == id))
        {
            self.pending = None;
        }
        self.observing
            .retain(|p| p.receipt().is_none_or(|token| token.transaction != id));
        self.paused
            .map_or(EngineStep::Wait(WaitReason::Idle), EngineStep::HoldForUser)
    }

    fn delivery(&mut self, id: AttemptId, report: DeliveryReport) -> EngineStep {
        self.page_loop.delivery(id, report);
        if let Some(guard) = &mut self.crystal
            && guard.cancel_attempt == Some(id)
        {
            guard.cancel_attempt = None;
            if report == DeliveryReport::NotSent {
                guard.cancels = guard.cancels.saturating_sub(1);
            }
            guard.blocked_before_send = report == DeliveryReport::NotSent;
            return self.paused.map_or(
                EngineStep::Wait(WaitReason::AwaitingEvidence),
                EngineStep::HoldForUser,
            );
        }
        if self
            .same_page_dispatch
            .is_some_and(|(attempt, _)| attempt == id)
        {
            self.same_page_dispatch = None;
            if report != DeliveryReport::NotSent {
                self.cool_after_input();
            }
            return self
                .paused
                .map_or(EngineStep::Wait(WaitReason::Idle), EngineStep::HoldForUser);
        }
        let awaiting = |p: &Pending| p.attempt == id && p.delivery == DeliveryState::AwaitingReport;
        if report == DeliveryReport::NotSent {
            let state = if self.pending.as_ref().is_some_and(awaiting) {
                self.pending.take()
            } else if let Some(i) = self.suspended.iter().position(awaiting) {
                Some(self.suspended.remove(i))
            } else {
                self.observing
                    .iter()
                    .position(awaiting)
                    .map(|i| self.observing.remove(i))
            };
            if let Some(state) = state {
                if let Some(receipt) = state.receipt() {
                    self.spent.remove(&receipt.transaction);
                    self.quarantined.remove(&(state.visit, state.action));
                }
                if let Some(record) = self.retries.get_mut(&(state.visit, state.action)) {
                    record.sends = record.sends.saturating_sub(1);
                }
            }
        } else {
            let pending = self
                .pending
                .iter_mut()
                .chain(self.suspended.iter_mut())
                .chain(self.observing.iter_mut())
                .find(|p| awaiting(p));
            if let Some(pending) = pending {
                pending.delivery = if report == DeliveryReport::Sent {
                    DeliveryState::Sent
                } else {
                    DeliveryState::Uncertain
                };
            }
        }
        self.paused.map_or(
            EngineStep::Wait(WaitReason::AwaitingEvidence),
            EngineStep::HoldForUser,
        )
    }

    fn cool_after_input(&mut self) {
        self.not_before_ms = self
            .now
            .saturating_add(500 + 100 * u64::from(self.config.delay_multiplier));
    }

    fn frame(
        &mut self,
        mut frame: FrameSnapshot,
        readback: Option<&mut RewardFrame<'_>>,
        rule: impl FnOnce(RuleContext) -> RuleDecision,
    ) -> EngineStep {
        if self.last_frame.is_some_and(|last| frame.sequence <= last) {
            return EngineStep::Wait(WaitReason::StaleInput);
        }
        self.last_frame = Some(frame.sequence);
        if let Some(reason) = self.paused {
            return EngineStep::HoldForUser(reason);
        }
        if frame.is_complete() && frame.page != PageId::Loading {
            self.startup_wake_at = None;
        }
        if let Some(step) = self.guard_crystal(frame) {
            self.page_loop = PageLoop::default();
            return step;
        }
        if let Some(step) = self.recovering_frame(frame) {
            return step;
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
            return self.unknown(frame);
        }
        self.unknown_since = None;
        self.quiet = None;
        let key = frame.key();
        if self.current != Some(key) {
            if self.candidate != Some(key) {
                self.candidate = Some(key);
                if self.watchdog_due(self.last_progress, frame.flags.blank_flash) {
                    if self.confirmed_grace {
                        return self.watchdog(frame.flags.blank_flash);
                    }
                    self.confirmed_grace = true;
                }
                return EngineStep::Wait(WaitReason::Confirming);
            }
            if !self.confirm(frame) {
                return self.hold(PauseReason::CounterExhausted);
            }
        } else {
            // An intervening frame from the already-confirmed page breaks the candidate sequence.
            self.candidate = None;
        }
        self.page_loop.observe(frame);
        self.verify_reward(&mut frame, readback);
        self.discard_unrelated_results(frame);
        if let Some(receipt) = frame.receipt
            && let Some(index) = self
                .observing
                .iter()
                .position(|p| p.receipt() == Some(receipt))
        {
            self.observing.remove(index);
            self.page_loop = PageLoop::default();
            self.note_progress();
            return EngineStep::Collected(receipt);
        }
        if let Some(step) = self.advance(frame) {
            return step;
        }
        if let Some((origin, until)) = self.exit_attempt {
            if origin != key {
                self.exit_attempt = None;
            } else if self.now < until {
                return EngineStep::Wait(WaitReason::BackoffUntil(until));
            } else if self.config.watchdog == Watchdog::Recover {
                return self.recover(Recovery::Watchdog);
            } else {
                self.exit_attempt = None;
            }
        }
        if self.same_page_dispatch.is_some() {
            return EngineStep::Wait(WaitReason::AwaitingDelivery);
        }
        if self.now < self.not_before_ms {
            return EngineStep::Wait(WaitReason::BackoffUntil(self.not_before_ms));
        }
        let decision = rule(RuleContext {
            frame,
            visit: self.visit,
            now_ms: self.now,
            has_suspended: !self.suspended.is_empty(),
        });
        if let RuleDecision::Hold(reason) = decision {
            if self.config.mode == RunMode::Formal
                && !matches!(
                    reason,
                    PauseReason::CrystalSpendGuard
                        | PauseReason::CrystalSpendGuardBlocked
                        | PauseReason::User
                        | PauseReason::RunComplete
                )
            {
                return self.exit_screen(frame);
            }
            return self.hold(reason);
        }
        if let RuleDecision::Recover(reason) = decision {
            if self.has_actions() {
                return EngineStep::Wait(WaitReason::BlockedTransaction);
            }
            if self.watchdog_due(self.last_progress, frame.flags.blank_flash) {
                return self.watchdog(frame.flags.blank_flash);
            }
            return match reason {
                Recovery::ClearRecognition | Recovery::RecheckFrame => Self::recheck(reason),
                Recovery::StaticUnknown => self.recover(reason),
                Recovery::Watchdog | Recovery::RepeatedPageLoop => {
                    EngineStep::Wait(WaitReason::Idle)
                }
            };
        }
        if let RuleDecision::Milestone(mark) = decision
            && !frame.is_interrupt()
            && self.milestones.insert(mark)
        {
            self.page_loop = PageLoop::default();
            self.last_progress = self.now;
        }
        if self.watchdog_due(self.last_progress, frame.flags.blank_flash) {
            return self.watchdog(frame.flags.blank_flash);
        }
        let RuleDecision::Offer(spec) = decision else {
            return EngineStep::Wait(WaitReason::Idle);
        };
        let step = self.propose(frame, spec);
        if self.config.mode == RunMode::Formal
            && let EngineStep::Act(intent) = &step
        {
            if self.active_receipts().next().is_some() {
                self.page_loop = PageLoop::default();
            } else if let Some(evidence) = self.page_loop.prepare(frame, self.now, intent) {
                self.repeated_page_loop = Some(evidence);
                return self.recover(Recovery::RepeatedPageLoop);
            }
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
        self.in_run |= frame.indicates_run();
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
                self.note_progress();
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
        self.recovery_attempts = 0;
        self.recovery_failures = 0;
    }

    fn guard_crystal(&mut self, frame: FrameSnapshot) -> Option<EngineStep> {
        let Some(evidence) = frame.flags.crystal_spend else {
            let guard = self.crystal.as_mut()?;
            guard.consecutive = 0;
            if frame.is_complete()
                && !matches!(
                    frame.page,
                    PageId::Confirmation | PageId::NetworkDialog | PageId::Notice
                )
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
            if frame.is_complete()
                && guard.clear_frames == 0
                && self.now.saturating_sub(guard.last_seen) >= CRYSTAL_PROOF_WAIT_MS
            {
                let reason = if guard.blocked_before_send {
                    PauseReason::CrystalSpendGuardBlocked
                } else {
                    PauseReason::CrystalSpendGuard
                };
                return Some(self.hold(reason));
            }
            if !frame.is_complete()
                && self.config.mode == RunMode::Formal
                && self.config.watchdog == Watchdog::Recover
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

    fn recovery_input(&mut self, action: ActionTag, input: InputCommand) -> EngineStep {
        let Some(attempt) = self.next_attempt() else {
            return self.hold(PauseReason::CounterExhausted);
        };
        EngineStep::Act(ActionIntent {
            attempt,
            action,
            input,
            visit: self.visit,
            transaction: None,
        })
    }

    fn exit_screen(&mut self, frame: FrameSnapshot) -> EngineStep {
        self.exit_attempt = Some((frame.key(), self.now.saturating_add(EXIT_WAIT_MS)));
        self.recovery_input(ActionTag::RecoveryBack, InputCommand::Back)
    }

    fn verify_reward(&mut self, frame: &mut FrameSnapshot, readback: Option<&mut RewardFrame<'_>>) {
        let explicit = frame.receipt.take();
        if frame.flags.network_retry {
            return;
        }
        let mut matches = Vec::new();
        for (pending, released) in self
            .pending
            .iter_mut()
            .map(|pending| (pending, false))
            .chain(self.observing.iter_mut().map(|pending| (pending, true)))
        {
            if frame.sequence <= pending.origin_sequence
                || pending.delivery == DeliveryState::AwaitingReport
                || self.now >= pending.result_until
            {
                continue;
            }
            let Some(transaction) = pending.transaction.as_mut() else {
                continue;
            };
            if explicit.is_some_and(|token| token != transaction.token)
                || explicit.is_none() && transaction.inference_conflicted
            {
                continue;
            }
            let verified = if let Some(reward) = transaction.reward.as_mut() {
                readback.as_ref().and_then(|view| {
                    let credit = reward.verify(*frame, pending.origin, view.evidence, released)?;
                    Some(Some(VerifiedReward {
                        facts: if credit {
                            reward.verified_facts(view.evidence)
                        } else {
                            Vec::new()
                        },
                        actor: reward.actor,
                        desire_target: (frame.page == PageId::DesireReward)
                            .then(|| reward.paid_desire_target.clone())
                            .flatten(),
                    }))
                })
            } else {
                (explicit == Some(transaction.token)).then_some(None)
            };
            if let Some(facts) = verified {
                matches.push((transaction.token, facts));
            }
        }
        if matches.len() > 1 {
            // This result cannot distinguish the candidate actions. Expiration of one
            // candidate must not make the same on-screen receipt attributable to another.
            let owners = self.pending.iter_mut().chain(self.observing.iter_mut());
            for transaction in owners.filter_map(|pending| pending.transaction.as_mut()) {
                if matches.iter().any(|(token, _)| *token == transaction.token) {
                    transaction.inference_conflicted = true;
                }
            }
        } else if let Some((token, facts)) = matches.pop() {
            frame.receipt = Some(token);
            if let Some(facts) = facts
                && let Some(readback) = readback
            {
                readback.verified = Some((token, facts));
            }
        }
    }

    fn advance(&mut self, frame: FrameSnapshot) -> Option<EngineStep> {
        let key = frame.key();
        if is_settlement_interrupt(frame.page) && !frame.flags.network_retry {
            for pending in self.pending.iter_mut().chain(self.suspended.iter_mut()) {
                if pending.action.policy().interrupt == InterruptPolicy::Settlement
                    && pending.origin.page == PageId::Settlement
                {
                    pending.settlement_interrupted = true;
                }
            }
        }
        loop {
            if self.pending.is_none()
                && self
                    .suspended
                    .last()
                    .is_some_and(|p| !frame.is_interrupt() || p.origin.same_screen(key))
            {
                self.pending = self.suspended.pop();
                if let Some(pending) = &mut self.pending {
                    pending.deadline.resume(self.now);
                }
            }
            let mut pending = self.pending.take()?;
            if pending.confirmed(frame) {
                if let Some(step) = self.complete(pending, frame) {
                    return Some(step);
                }
                continue;
            }
            let changed = !pending.origin.same_screen(key);
            let policy = pending.action.policy();
            let changed_board = pending.origin.board_changed(key);
            if pending.transaction.is_some()
                && (changed || changed_board || pending.deadline.elapsed(self.now))
            {
                let on_origin = !changed && !changed_board;
                if on_origin
                    && pending.action == ActionTag::FreeRewardConfirm
                    && pending.delivery == DeliveryState::Sent
                {
                    let sends = self.retries[&(pending.visit, pending.action)].sends;
                    if matches!(policy.retry, RetryPolicy::Limited(limit) if sends > u32::from(limit))
                    {
                        self.last_exhausted = Some((pending.action, pending.visit));
                    }
                    self.observe_result(pending);
                    return Some(EngineStep::Wait(WaitReason::Idle));
                }
                if pending.result_can_follow(frame) {
                    self.release_input(pending, on_origin);
                } else {
                    self.expire_result(&pending);
                }
                if changed_board && !changed {
                    if !self.allocate_visit() {
                        return Some(self.hold(PauseReason::CounterExhausted));
                    }
                    if !frame.is_interrupt() {
                        self.business = Some((key, self.visit));
                    }
                }
                if on_origin {
                    return Some(Self::recheck(Recovery::RecheckFrame));
                }
                continue;
            }
            if changed && frame.is_interrupt() {
                if policy.interrupt == InterruptPolicy::RetireOnPreview
                    && frame.page == PageId::CardDetail
                    && matches!(pending.origin.page, PageId::FlashList | PageId::CopyList)
                    && matches!(frame.subtype, None | Some(2))
                {
                    continue;
                }
                pending.deadline.freeze(self.now);
                self.suspended.push(pending);
                return None;
            }
            let changed_board = policy.lock_instance && changed_board;
            if (changed || changed_board) && pending.transaction.is_none() {
                if changed_board {
                    if !self.allocate_visit() {
                        return Some(self.hold(PauseReason::CounterExhausted));
                    }
                    if !frame.is_interrupt() {
                        self.business = Some((key, self.visit));
                    }
                }
                continue;
            }
            if !pending.deadline.elapsed(self.now) {
                let waiting = if pending.delivery == DeliveryState::AwaitingReport {
                    WaitReason::AwaitingDelivery
                } else {
                    WaitReason::AwaitingEvidence
                };
                self.pending = Some(pending);
                if self.watchdog_due(self.last_progress, frame.flags.blank_flash) {
                    return Some(self.watchdog(frame.flags.blank_flash));
                }
                return Some(EngineStep::Wait(waiting));
            }
            let ledger = self
                .retries
                .entry((pending.visit, pending.action))
                .or_default();
            let uncertain = pending.delivery != DeliveryState::Sent;
            match policy.retry {
                RetryPolicy::Navigation {
                    fast_retries,
                    backoff_ms,
                } if ledger.sends > u32::from(fast_retries) => {
                    ledger.ready_at = self.now.saturating_add(backoff_ms);
                }
                RetryPolicy::Limited(limit) if uncertain => {
                    ledger.sends = u32::from(limit) + 1;
                    return Some(Self::recheck(Recovery::RecheckFrame));
                }
                _ => {}
            }
            if matches!(
                pending.action,
                ActionTag::FreeRewardConfirm | ActionTag::StoryContinue
            ) && matches!(policy.retry,RetryPolicy::Limited(count) if ledger.sends > u32::from(count))
            {
                self.last_exhausted = Some((pending.action, pending.visit));
            }
            if self.config.mode == RunMode::Debug {
                let exhausted = match policy.retry {
                    RetryPolicy::Never => true,
                    RetryPolicy::Limited(count) => ledger.sends > u32::from(count),
                    RetryPolicy::Navigation { fast_retries, .. } => {
                        ledger.sends > u32::from(fast_retries)
                    }
                };
                if exhausted {
                    return Some(self.hold(PauseReason::ActionNeedsUser));
                }
            }
        }
    }

    fn release_input(&mut self, pending: Pending, still_on_origin: bool) {
        if let Some(receipt) = pending.receipt() {
            self.quarantined.insert((pending.visit, pending.action));
            if still_on_origin {
                self.released_inputs.push((receipt, pending.visit));
            }
            self.observe_result(pending);
        }
    }

    fn observe_result(&mut self, pending: Pending) {
        if self.observing.len() == RESULT_LIMIT {
            let oldest = self.observing.remove(0);
            self.expire_result(&oldest);
        }
        self.observing.push(pending);
    }

    fn expire_result(&mut self, pending: &Pending) {
        if let Some(receipt) = pending.receipt() {
            self.expired_receipts.push((receipt, pending.visit));
        }
    }

    fn discard_unrelated_results(&mut self, frame: FrameSnapshot) {
        for index in (0..self.observing.len()).rev() {
            let action = &self.observing[index];
            if action.receipt() != frame.receipt && !action.result_can_follow(frame) {
                let pending = self.observing.remove(index);
                self.expire_result(&pending);
            }
        }
    }

    fn expire_results(&mut self) {
        for index in (0..self.observing.len()).rev() {
            if self.now >= self.observing[index].result_until {
                let pending = self.observing.remove(index);
                self.expire_result(&pending);
            }
        }
    }

    fn complete(&mut self, pending: Pending, frame: FrameSnapshot) -> Option<EngineStep> {
        let policy = pending.action.policy();
        let board_changed = policy.lock_instance && pending.origin.board_changed(frame.key());
        if board_changed && !self.allocate_visit() {
            return Some(self.hold(PauseReason::CounterExhausted));
        }
        if board_changed && !frame.is_interrupt() {
            self.business = Some((frame.key(), self.visit));
        }
        // A settlement returning after a linked interrupt can run its continuation again on page 23.
        if policy.interrupt == InterruptPolicy::Settlement && pending.settlement_interrupted {
            self.retries.remove(&(pending.visit, pending.action));
        }
        if let Some(receipt) = pending.receipt() {
            self.note_progress();
            return Some(EngineStep::Collected(receipt));
        }
        if board_changed {
            self.note_progress();
        }
        None
    }

    fn propose(&mut self, frame: FrameSnapshot, spec: ActionSpec) -> EngineStep {
        let policy = spec.policy();
        if spec.tag == ActionTag::UnknownSafeTap {
            return EngineStep::Wait(WaitReason::BlockedTransaction);
        }
        if policy.interrupt == InterruptPolicy::Dismiss && !policy.dismiss_on.contains(&frame.page)
            || policy.interrupt == InterruptPolicy::Settlement && frame.page != PageId::Settlement
        {
            return EngineStep::Wait(WaitReason::Idle);
        }
        if self.has_actions()
            && !(frame.is_interrupt() && policy.interrupt == InterruptPolicy::Dismiss)
        {
            return EngineStep::Wait(WaitReason::BlockedTransaction);
        }
        if spec.transaction.is_some_and(|id| self.spent.contains(&id)) {
            return EngineStep::Wait(WaitReason::Idle);
        }
        if spec.transaction.is_some() && self.quarantined.contains(&(self.visit, spec.tag)) {
            return self.exit_screen(frame);
        }
        if spec.completion == Completion::SamePage {
            let Some(attempt) = self.next_attempt() else {
                return self.hold(PauseReason::CounterExhausted);
            };
            self.same_page_dispatch = Some((attempt, self.now.saturating_add(policy.timeout_ms)));
            return EngineStep::Act(ActionIntent {
                attempt,
                action: spec.tag,
                input: spec.input,
                visit: self.visit,
                transaction: None,
            });
        }
        let state = self
            .retries
            .get(&(self.visit, spec.tag))
            .copied()
            .unwrap_or_default();
        if self.now < state.ready_at {
            return EngineStep::Wait(WaitReason::BackoffUntil(state.ready_at));
        }
        let allowed = match policy.retry {
            RetryPolicy::Never => state.sends == 0 || spec.transaction.is_some(),
            RetryPolicy::Limited(count) => state.sends <= u32::from(count),
            RetryPolicy::Navigation { fast_retries, .. } => {
                self.config.mode == RunMode::Formal || state.sends <= u32::from(fast_retries)
            }
        };
        if !allowed {
            return EngineStep::Wait(WaitReason::Idle);
        }
        let Some(attempt) = self.next_attempt() else {
            return self.hold(PauseReason::CounterExhausted);
        };
        if spec.tag == ActionTag::FreeRewardConfirm {
            // A retry on the same page replaces the observation for the same free claim.
            self.observing
                .retain(|p| p.visit != self.visit || p.action != spec.tag);
        }
        let transaction = spec.transaction.map(|id| {
            self.spent.insert(id);
            ActiveTransaction {
                token: ReceiptEvidence {
                    transaction: id,
                    action: spec.tag,
                },
                reward: spec.reward,
                inference_conflicted: false,
            }
        });
        self.retries
            .entry((self.visit, spec.tag))
            .or_default()
            .sends = state.sends.saturating_add(1);
        let intent = ActionIntent {
            attempt,
            action: spec.tag,
            input: spec.input.clone(),
            visit: self.visit,
            transaction: spec.transaction,
        };
        self.pending = Some(Pending {
            action: spec.tag,
            completion: spec.completion,
            origin: frame.key(),
            visit: self.visit,
            attempt,
            origin_sequence: frame.sequence,
            delivery: DeliveryState::AwaitingReport,
            deadline: Deadline::Running(self.now.saturating_add(policy.timeout_ms)),
            transaction,
            result_until: self.now.saturating_add(RESULT_WINDOW_MS),
            settlement_interrupted: false,
        });
        EngineStep::Act(intent)
    }

    fn has_actions(&self) -> bool {
        self.pending.is_some() || self.same_page_dispatch.is_some() || !self.suspended.is_empty()
    }

    fn unknown(&mut self, frame: FrameSnapshot) -> EngineStep {
        self.candidate = None;
        let since = *self.unknown_since.get_or_insert(self.now);
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.transaction.is_some() && p.deadline.elapsed(self.now))
            && let Some(pending) = self.pending.take()
        {
            self.release_input(pending, true);
        }
        if self.config.mode == RunMode::Formal
            && self.config.watchdog == Watchdog::Recover
            && frame.page == PageId::Unknown
            && frame.motion.is_some()
            && self.now.saturating_sub(since) >= UNKNOWN_RESTART_MS
        {
            return self.recover(Recovery::StaticUnknown);
        }
        let in_battle = self.current.is_some_and(|key| key.page == PageId::Battle);
        if self.watchdog_due(
            if in_battle { since } else { self.last_progress },
            frame.flags.blank_flash,
        ) {
            return self.watchdog(frame.flags.blank_flash);
        }
        if self.config.mode == RunMode::Debug
            && !in_battle
            && !frame.flags.blank_flash
            && self.now.saturating_sub(since) >= 6000
            && !self.has_actions()
        {
            return self.hold(PauseReason::UnknownInDebug);
        }
        if self.config.mode == RunMode::Debug
            || frame.page != PageId::Unknown
            || frame.flags.overlay_incomplete
            || frame.flags.network_retry
            || frame.flags.blank_flash
        {
            self.quiet = None;
            return EngineStep::Wait(WaitReason::Unknown);
        }
        if frame.flags.route_survey_exit
            && self
                .current
                .is_some_and(|key| key.page == PageId::ExpandedMap)
            && !self.has_actions()
        {
            return self.recovery_input(ActionTag::RecoveryBack, InputCommand::Back);
        }
        let Some(sample) = frame.motion else {
            self.quiet = None;
            return EngineStep::Wait(WaitReason::Unknown);
        };
        if frame.quality == FrameQuality::Unknown
            && self.startup_wake_at.is_some_and(|at| self.now >= at)
            && !self.has_actions()
        {
            self.startup_wake_at = None;
            return self.recovery_input(
                ActionTag::UnknownSafeTap,
                InputCommand::Tap(UNKNOWN_SAFE_POINT),
            );
        }
        let follows_story = self.current.is_some_and(|key| {
            key.page == PageId::Story && key.subtype.unwrap_or_default() == 0 && key.board.is_some()
        }) && self
            .retries
            .get(&(self.visit, ActionTag::StoryContinue))
            .is_some_and(|retry| retry.sends > 0);
        let story_can_release = follows_story
            && self.same_page_dispatch.is_none()
            && self.suspended.is_empty()
            && self.pending.as_ref().is_none_or(|pending| {
                matches!(
                    pending.action,
                    ActionTag::StoryContinue | ActionTag::StorySafeTap
                ) && pending.transaction.is_none()
                    && pending.delivery == DeliveryState::Sent
                    && pending.deadline.elapsed(self.now)
            });
        if self
            .quiet
            .is_none_or(|q| q.sample != sample || self.now.saturating_sub(q.last) > QUIET_GAP_MS)
        {
            self.quiet = Some(QuietScreen {
                sample,
                since: self.now,
                last: self.now,
                stage: UnknownStage::Clear,
            });
            return EngineStep::Wait(WaitReason::Unknown);
        }
        let Some(quiet) = &mut self.quiet else {
            unreachable!()
        };
        quiet.last = self.now;
        if story_can_release
            && frame.quality == FrameQuality::Unknown
            && self.story_unknown_tapped != Some(self.visit)
            && self.now.saturating_sub(quiet.since) >= STORY_UNKNOWN_SETTLE_MS
        {
            self.story_unknown_tapped = Some(self.visit);
            self.pending = None;
            quiet.stage = UnknownStage::Back;
            return self.recovery_input(
                ActionTag::UnknownSafeTap,
                InputCommand::Tap(UNKNOWN_SAFE_POINT),
            );
        }
        if self.now.saturating_sub(quiet.since) < UNKNOWN_STAGES[quiet.stage.index()] {
            return EngineStep::Wait(WaitReason::Unknown);
        }
        match quiet.stage {
            UnknownStage::Clear => {
                quiet.stage = UnknownStage::FirstTap;
                Self::recheck(Recovery::ClearRecognition)
            }
            UnknownStage::FirstTap | UnknownStage::SecondTap => {
                quiet.stage = if matches!(quiet.stage, UnknownStage::FirstTap) {
                    UnknownStage::SecondTap
                } else {
                    UnknownStage::Back
                };
                if !self.in_run || self.has_actions() || follows_story {
                    return EngineStep::Wait(WaitReason::Unknown);
                }
                self.recovery_input(
                    ActionTag::UnknownSafeTap,
                    InputCommand::Tap(UNKNOWN_SAFE_POINT),
                )
            }
            UnknownStage::Back => {
                quiet.stage = UnknownStage::Finished;
                if self.in_run && !self.has_actions() {
                    self.recovery_input(ActionTag::RecoveryBack, InputCommand::Back)
                } else {
                    EngineStep::Wait(WaitReason::Unknown)
                }
            }
            UnknownStage::Finished => EngineStep::Wait(WaitReason::Unknown),
        }
    }

    fn watchdog_due(&self, since: u64, blank_flash: bool) -> bool {
        (self.config.watchdog == Watchdog::Recover
            || self.config.mode == RunMode::Debug && blank_flash)
            && self.now.saturating_sub(since) >= WATCHDOG_MS
    }

    fn watchdog(&mut self, _blank_flash: bool) -> EngineStep {
        if self.config.mode == RunMode::Debug {
            return self.hold(PauseReason::StalledInDebug);
        }
        self.recover(Recovery::Watchdog)
    }

    fn recheck(reason: Recovery) -> EngineStep {
        EngineStep::Recover(RecoveryIntent {
            reason,
            ticket: None,
        })
    }

    fn recover(&mut self, reason: Recovery) -> EngineStep {
        self.page_loop = PageLoop::default();
        if self.config.mode == RunMode::Debug
            && (self.recovery_failures >= 3 || self.recovery_attempts >= 2)
        {
            return self.hold(PauseReason::RecoveryExhausted);
        }
        let Some(ticket) = self.next_attempt() else {
            return self.hold(PauseReason::CounterExhausted);
        };
        if let Some(pending) = self.pending.take() {
            self.expire_result(&pending);
        }
        self.same_page_dispatch = None;
        self.not_before_ms = 0;
        for pending in std::mem::take(&mut self.suspended) {
            self.expire_result(&pending);
        }
        self.clear_results();
        self.retries.clear();
        self.quarantined.clear();
        self.current = None;
        self.business = None;
        self.candidate = None;
        self.quiet = None;
        self.exit_attempt = None;
        self.recovery = Some(RecoveryAttempt::Dispatch {
            ticket,
            expires: self.now.saturating_add(RECOVERY_TIMEOUT_MS),
        });
        EngineStep::Recover(RecoveryIntent {
            reason,
            ticket: Some(ticket),
        })
    }

    fn recovering_frame(&mut self, frame: FrameSnapshot) -> Option<EngineStep> {
        match self.recovery? {
            RecoveryAttempt::Dispatch { ticket, expires } if self.now >= expires => {
                Some(self.finish_recovery(ticket, false))
            }
            RecoveryAttempt::Dispatch { .. } => Some(EngineStep::Wait(WaitReason::Recovering)),
            RecoveryAttempt::BackingOff { until } if self.now >= until => {
                Some(self.recover(Recovery::Watchdog))
            }
            RecoveryAttempt::BackingOff { until } => {
                Some(EngineStep::Wait(WaitReason::BackoffUntil(until)))
            }
            RecoveryAttempt::Starting { until } if self.now >= until => {
                Some(if self.config.mode == RunMode::Formal {
                    self.schedule_recovery_retry()
                } else {
                    self.recover(Recovery::Watchdog)
                })
            }
            RecoveryAttempt::Starting { .. } => {
                if !frame.is_complete()
                    || frame.is_interrupt()
                    || frame.flags.startup_season_observation
                {
                    self.candidate = None;
                    return Some(EngineStep::Wait(WaitReason::Recovering));
                }
                if self.candidate != Some(frame.key()) {
                    self.candidate = Some(frame.key());
                    return Some(EngineStep::Wait(WaitReason::Confirming));
                }
                self.recovery = None;
                None
            }
        }
    }

    fn finish_recovery(&mut self, ticket: AttemptId, success: bool) -> EngineStep {
        if !matches!(self.recovery,Some(RecoveryAttempt::Dispatch {ticket:id,..}) if id==ticket) {
            return EngineStep::Wait(WaitReason::StaleInput);
        }
        self.candidate = None;
        if success {
            self.recovery_attempts = self.recovery_attempts.saturating_add(1);
            self.recovery = Some(RecoveryAttempt::Starting {
                until: self.now.saturating_add(WATCHDOG_MS),
            });
            self.in_run = false;
            self.unknown_since = Some(self.now);
            return EngineStep::Wait(WaitReason::Confirming);
        }
        self.schedule_recovery_retry()
    }

    /// Switch a watchdog recovery from an external restart to in-game navigation.
    pub(crate) fn begin_round_restart(
        &mut self,
        ticket: AttemptId,
        back_on_unknown: bool,
    ) -> Option<EngineStep> {
        if self.config.mode != RunMode::Formal
            || !self.in_run
            || !matches!(self.recovery, Some(RecoveryAttempt::Dispatch { ticket: id, .. }) if id == ticket)
        {
            return None;
        }
        self.recovery = None;
        self.unknown_since = None;
        self.note_progress();
        Some(if back_on_unknown {
            self.recovery_input(ActionTag::RecoveryBack, InputCommand::Back)
        } else {
            Self::recheck(Recovery::ClearRecognition)
        })
    }

    fn schedule_recovery_retry(&mut self) -> EngineStep {
        self.recovery_failures = self.recovery_failures.saturating_add(1);
        if self.config.mode == RunMode::Debug && self.recovery_failures >= 3 {
            return self.hold(PauseReason::RecoveryExhausted);
        }
        let stage = usize::from(self.recovery_failures - 1).min(RECOVERY_BACKOFF_MS.len() - 1);
        let delay = if self.config.mode == RunMode::Debug {
            5_000
        } else {
            RECOVERY_BACKOFF_MS[stage]
        };
        let until = self.now.saturating_add(delay);
        self.recovery = Some(RecoveryAttempt::BackingOff { until });
        EngineStep::Wait(WaitReason::BackoffUntil(until))
    }
}
