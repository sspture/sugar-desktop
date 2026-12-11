use crate::{
    ActionIntent, ActionSpec, ActionTag, AttemptId, BoardFingerprint, Completion, DeliveryReport,
    FrameSnapshot, InputCommand, LogicalPoint, PageId, PageVisit, PauseReason, ReceiptEvidence,
    Recovery, RuleContext, RuleDecision, TransactionId, is_interrupt_page,
};

const CONTINUE: LogicalPoint = LogicalPoint::new(1140, 659);
pub(crate) const ESCAPE_MENU: LogicalPoint = LogicalPoint::new(1220, 41);
pub(crate) const ESCAPE_CONFIRM: LogicalPoint = LogicalPoint::new(1140, 669);
const WAYPOINT_RETURN: LogicalPoint = LogicalPoint::new(56, 33);
const STORAGE_DELETE_WAIT_MS: u64 = 3_000;
const NOTICE_CLOSE_SETTLE_MS: u64 = 350;
const STORAGE_DELETE_ATTEMPTS: u8 = 2;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ClinicMode {
    #[default]
    Disabled,
    Consultation,
    Gold,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CheckpointEnd {
    #[default]
    FullFlow,
    /// Route thresholds use tenths, because some configured cutoffs fall before a boss.
    AtTenths(u16),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CommonConfig {
    pub debug: bool,
    pub reconnect: bool,
    pub clinic: ClinicMode,
    pub extra_reward: bool,
    pub save_cleared_runs: bool,
    pub checkpoint_end: CheckpointEnd,
}

impl Default for CommonConfig {
    fn default() -> Self {
        Self {
            debug: false,
            reconnect: true,
            clinic: ClinicMode::Disabled,
            extra_reward: false,
            save_cleared_runs: false,
            checkpoint_end: CheckpointEnd::FullFlow,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ModalObservation {
    pub hide_checked: Option<bool>,
    pub startup_cancel: bool,
    pub safe_cancel: Option<LogicalPoint>,
    pub ocr_confirm: Option<LogicalPoint>,
    pub ocr_non_crystal_verified: bool,
    pub ocr_meaning: Option<ModalMeaning>,
    pub ocr_body_fingerprint: Option<u64>,
    pub causal_confirm: Option<LogicalPoint>,
    pub removal_skip_confirm: Option<LogicalPoint>,
    pub requires_business_owner: bool,
    pub free_card_skip_confirm: Option<LogicalPoint>,
    pub free_equipment_refine_confirm: Option<LogicalPoint>,
    pub memory_skip_confirm: Option<LogicalPoint>,
    pub reward_memory_limit_confirm: Option<LogicalPoint>,
    pub settlement_skip_validation_confirm: Option<LogicalPoint>,
    pub manual_season_observation: bool,
    /// Verified decision from the owning codex, removal, flash, or route rule.
    pub override_decision: Option<RuleDecision>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModalMeaning {
    Ordinary,
    Removal,
    RemovalSkip,
    PaidShopRefresh,
    CodexObservation,
    CodexGod,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum NoticeKind {
    #[default]
    Other,
    CardFlashResult,
    ExplorationRecordUnlocked,
    DifficultyUnlocked,
    /// An independently identified notice outside the removal workflow.
    UnrelatedToRemoval,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NoticeObservation {
    pub kind: NoticeKind,
    pub removal_submitted: bool,
    pub removal_confirmed: bool,
    pub removal_complete: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BattleObservation {
    pub card_choice: bool,
    pub enemy_info: Option<bool>,
    pub declaration_needed: Option<bool>,
    pub declaration_sample: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CheckpointObservation {
    #[default]
    Unread,
    Unrecognized,
    Reached(u8),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ResultOutcome {
    #[default]
    Unread,
    Normal,
    Failure,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ClinicObservation {
    pub patient_present: Option<bool>,
    pub patient_focused: Option<bool>,
    pub consultation_available: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExtraRewardView {
    #[default]
    Unread,
    Offer,
    Claimed,
    Absent,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ExtraRewardObservation {
    pub dialog: bool,
    pub unavailable: bool,
    pub ready: bool,
    pub count: Option<u16>,
    pub existing_card_text: bool,
    pub view: ExtraRewardView,
    pub receipt: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StorageDisposition {
    Keep,
    Discard,
    Unreadable,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StorageObservation {
    /// Slot evidence in display order from the current confirmed screen.
    pub removable: [Option<bool>; 3],
    pub delete_points: [Option<LogicalPoint>; 3],
    pub cultivation_slot: u8,
    /// After attaching mid-run, the preceding goal receipts may not be available.
    pub(crate) resumed_without_entry: bool,
    pub qualified: bool,
    pub save_unqualified_clear: bool,
    pub season_preferences_only: bool,
    pub track_cultivation_receipt: bool,
    pub season_return: bool,
    pub debug_discard: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StorySide {
    Left,
    Right,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CommonObservation {
    pub escape_menu_visible: bool,
    pub modal: ModalObservation,
    pub notice: NoticeObservation,
    pub detail_override: Option<RuleDecision>,
    pub story_continue: bool,
    pub story_board: Option<crate::BoardFingerprint>,
    pub story_safe_retry: bool,
    pub story_side: Option<StorySide>,
    pub battle: BattleObservation,
    pub checkpoint: CheckpointObservation,
    pub required_goal_unavailable: bool,
    pub checkpoint_retry: Option<RuleDecision>,
    pub result: ResultOutcome,
    pub clinic: ClinicObservation,
    pub extra_reward: ExtraRewardObservation,
    pub storage: StorageObservation,
    /// A fresh ID reserved for this proposal by the dispatcher.
    pub transaction: Option<TransactionId>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CommonFlow {
    pub boss: bool,
    pub cleared: bool,
    pub result: bool,
    pub failed: bool,
    pub aborted: bool,
    pub escape_seen: bool,
    pub storage_offered: bool,
    pub storage_confirmed: bool,
    pub season_stored: bool,
    pub season_returned: bool,
    pub debug_storage_handled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ClinicPayment {
    token: Option<ReceiptEvidence>,
    patient: Option<BoardFingerprint>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ExtraPhase {
    Opening,
    DialogReady,
    Confirming,
    Canceling,
    Accepted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ExtraPayment {
    phase: ExtraPhase,
    token: Option<ReceiptEvidence>,
    at: u64,
    opening_count: Option<u16>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct StorageReturn {
    disposition: StorageDisposition,
    tracked: bool,
    season: bool,
    debug_discard: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct StorageDeletion {
    sent_at: u64,
    attempts: u8,
    absence: StorageAbsence,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StorageAbsence {
    Unseen,
    Seen(u64),
    Confirmed,
}

impl StorageDeletion {
    fn observe_absence(&mut self, absent: bool, sequence: u64) -> bool {
        use StorageAbsence::*;
        self.absence = match (absent, self.absence) {
            (false, _) => Unseen,
            (true, Confirmed) => Confirmed,
            // A missing or incomplete frame cannot bridge two readings.
            (true, Seen(previous)) if previous.checked_add(1) == Some(sequence) => Confirmed,
            (true, _) => Seen(sequence),
        };
        self.absence == Confirmed
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Rollback {
    PopupPreference(Option<PageVisit>),
    EscapeRequest(bool),
    Escape(bool),
    ClinicRequest(bool),
    Clinic(Option<ClinicPayment>),
    ClinicSelection {
        payment: Option<ClinicPayment>,
        patient: Option<BoardFingerprint>,
        selection: Option<ClinicSelection>,
    },
    Extra(Option<ExtraPayment>),
    Storage(Option<StorageReturn>),
    StorageDelete(usize, Option<StorageDeletion>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ClinicSelection {
    visit: PageVisit,
    patient: Option<BoardFingerprint>,
    attempts: u8,
    at: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct BattleVote {
    visit: Option<PageVisit>,
    sequence: Option<u64>,
    preferred: Option<bool>,
    score: i16,
    value: Option<bool>,
}

impl BattleVote {
    fn observe(&mut self, ctx: &RuleContext, sample: Option<bool>) {
        if self.visit != Some(ctx.visit) {
            *self = Self {
                visit: Some(ctx.visit),
                ..Self::default()
            };
        }
        if self.sequence == Some(ctx.frame.sequence) {
            return;
        }
        self.sequence = Some(ctx.frame.sequence);
        self.value = None;
        let Some(sample) = sample else {
            self.preferred = None;
            self.score = 0;
            return;
        };
        let preferred = *self.preferred.get_or_insert(sample);
        self.score += if preferred == sample { 51 } else { -101 };
        if self.score > 100 {
            self.value = Some(preferred);
            self.score = 100;
        } else if self.score < 0 {
            self.preferred = None;
            self.score = 0;
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CommonState {
    pub escape_requested: bool,
    pub expect_opening_card: bool,
    pub clinic_requested: bool,
    pub removal_receipt_seen: bool,
    pub extra_reward_claimed: bool,
    pub progress_tenths: Option<u16>,
    pub flow: CommonFlow,
    pub(crate) highest_checkpoint_tenths: u16,
    screen: Option<(PageId, PageVisit)>,
    linked_page: Option<PageId>,
    entered_at: u64,
    enemy_info_unread: Option<u64>,
    battle_declare_unread: Option<u64>,
    battle_vote: BattleVote,
    checkpoint_unread: Option<u64>,
    storage_unread: Option<u64>,
    storage_deletions: [Option<StorageDeletion>; 3],
    popup_preference: Option<PageVisit>,
    escape_pending: bool,
    allow_treatment: bool,
    clinic_patient: Option<BoardFingerprint>,
    clinic_selection: Option<ClinicSelection>,
    clinic_payment: Option<ClinicPayment>,
    extra_payment: Option<ExtraPayment>,
    extra_reward_handled: bool,
    storage_offer: Option<StorageReturn>,
    storage_return: Option<StorageReturn>,
    rollback: Option<(AttemptId, Rollback)>,
}

impl CommonState {
    pub const fn linked_page(&self) -> Option<PageId> {
        self.linked_page
    }

    pub const fn storage_disposition(&self) -> Option<StorageDisposition> {
        match self.storage_return {
            Some(pending) => Some(pending.disposition),
            None => None,
        }
    }

    pub fn restore_storage_disposition(&mut self, disposition: StorageDisposition) {
        self.storage_return = Some(StorageReturn {
            disposition,
            tracked: false,
            season: false,
            debug_discard: false,
        });
    }

    pub fn restore_clinic_confirmation(&mut self, patient: Option<BoardFingerprint>) {
        self.clinic_payment = Some(ClinicPayment {
            token: None,
            patient,
        });
    }

    pub fn restore_extra_confirmation(&mut self, at: u64) {
        self.extra_payment = Some(ExtraPayment {
            phase: ExtraPhase::Confirming,
            token: None,
            at,
            opening_count: None,
        });
    }

    pub fn observe_confirmed(&mut self, ctx: &RuleContext, obs: &CommonObservation) {
        if ctx.frame.is_complete() && ctx.frame.page == PageId::Battle {
            self.battle_vote.observe(ctx, obs.battle.declaration_sample);
        }
        let page = ctx.frame.page;
        if !ctx.frame.is_complete() {
            return;
        }
        let screen = (page, ctx.visit);
        if self.screen != Some(screen) {
            self.screen = Some(screen);
            self.entered_at = ctx.now_ms;
            self.enemy_info_unread = None;
            self.battle_declare_unread = None;
            self.checkpoint_unread = None;
            self.storage_unread = None;
            if !is_interrupt_page(page) && !ctx.frame.flags.network_retry {
                if page != PageId::StorageList {
                    self.storage_deletions = [None; 3];
                }
                self.allow_treatment =
                    page == PageId::CollapseNotice && self.linked_page != Some(PageId::Waypoint50);
                self.linked_page = Some(page);
                if !reward_page(page) {
                    self.extra_reward_handled = false;
                }
                if page != PageId::Waypoint50 {
                    self.clinic_selection = None;
                }
                // A completed treatment can play a story before returning to the same room.
                if !matches!(
                    page,
                    PageId::Waypoint50 | PageId::ClinicReport | PageId::Story
                ) && self
                    .clinic_payment
                    .is_some_and(|payment| payment.token.is_none())
                {
                    self.clinic_payment = None;
                }
            }
        }

        if self.escape_pending
            && page != PageId::Escape
            && !ctx.frame.flags.network_retry
            && !is_interrupt_page(page)
        {
            self.escape_pending = false;
            self.flow.escape_seen |= escape_destination(page);
        }
        if page == PageId::Battle && self.progress_tenths.is_some_and(|progress| progress >= 39) {
            self.flow.boss = true;
        }
        if page == PageId::PowerNotice
            || page == PageId::ExplorationResult && obs.result == ResultOutcome::Failure
        {
            self.flow.failed = true;
        }
        if page == PageId::ExplorationResult
            && obs.result == ResultOutcome::Normal
            && !self.escape_requested
        {
            self.flow.result = true;
        }
        if page == PageId::StorageList {
            self.flow.storage_offered = true;
        }
        if page == PageId::SeasonList && self.flow.season_stored && self.flow.result {
            self.flow.season_returned = true;
        }
        if let Some(pending) = self.storage_return {
            self.advance_storage(page, pending);
        }
    }

    fn advance_storage(&mut self, page: PageId, pending: StorageReturn) {
        use PageId::*;
        if is_interrupt_page(page) || matches!(page, StorageList | CollapseNotice) {
            return;
        }
        if self.flow.failed || self.flow.aborted || self.flow.escape_seen || self.escape_requested {
            self.storage_return = None;
            return;
        }
        if page == ExplorationResult && !pending.season {
            return;
        }
        let returned = if pending.season {
            matches!(page, Formation | SeasonList)
        } else if pending.debug_discard {
            matches!(page, CodexSystem | CodexSlot | Formation | CodexReward)
        } else {
            matches!(
                page,
                CodexSystem | CodexSlot | Formation | SeasonList | CodexReward
            )
        };
        if returned {
            self.flow.storage_confirmed |= pending.tracked;
            self.flow.season_stored |= pending.season;
            self.flow.season_returned |= pending.season && page == SeasonList;
            self.flow.debug_storage_handled |= pending.debug_discard;
        }
        self.storage_return = None;
    }

    /// Call after the engine accepts the action and before delivering its input.
    pub fn record_dispatch(
        &mut self,
        intent: &ActionIntent,
        ctx: &RuleContext,
        obs: &CommonObservation,
    ) {
        use ActionTag::*;
        self.rollback = None;
        let token = intent.transaction.map(|transaction| ReceiptEvidence {
            transaction,
            action: intent.action,
        });
        match intent.action {
            PopupPreference => {
                self.rollback = Some((
                    intent.attempt,
                    Rollback::PopupPreference(self.popup_preference),
                ));
                self.popup_preference = Some(ctx.visit);
            }
            EscapeMenu => {
                self.rollback = Some((
                    intent.attempt,
                    Rollback::EscapeRequest(self.escape_requested),
                ));
                self.escape_requested = true;
            }
            EscapeConfirm => {
                self.rollback = Some((intent.attempt, Rollback::Escape(self.escape_pending)));
                self.escape_pending = true;
            }
            CollapseTreat => {
                self.rollback = Some((
                    intent.attempt,
                    Rollback::ClinicRequest(self.clinic_requested),
                ));
                self.clinic_requested = true;
            }
            ClinicOpen => self.clinic_patient = ctx.frame.board,
            ClinicSelectPatient => {
                self.rollback = Some((
                    intent.attempt,
                    Rollback::ClinicSelection {
                        payment: self.clinic_payment,
                        patient: self.clinic_patient,
                        selection: self.clinic_selection,
                    },
                ));
                self.clinic_selection = Some(ClinicSelection {
                    visit: ctx.visit,
                    patient: ctx.frame.board,
                    attempts: self.clinic_attempts(ctx).saturating_add(1),
                    at: ctx.now_ms,
                });
                self.clinic_patient = ctx.frame.board;
                if self
                    .clinic_payment
                    .is_some_and(|payment| payment.token.is_none())
                {
                    self.clinic_payment = None;
                }
            }
            ClinicConfirm if token.is_some() => {
                self.rollback = Some((intent.attempt, Rollback::Clinic(self.clinic_payment)));
                self.clinic_payment = Some(ClinicPayment {
                    token,
                    patient: self.clinic_patient,
                });
            }
            ClinicExitAfterPayment => {
                self.clinic_requested = false;
                self.clinic_patient = None;
            }
            ExtraRewardOpen | ExtraRewardConfirm if token.is_some() => {
                self.rollback = Some((intent.attempt, Rollback::Extra(self.extra_payment)));
                let phase = if intent.action == ExtraRewardOpen {
                    ExtraPhase::Opening
                } else {
                    ExtraPhase::Confirming
                };
                self.extra_payment = Some(ExtraPayment {
                    phase,
                    token,
                    at: ctx.now_ms,
                    opening_count: obs
                        .extra_reward
                        .count
                        .or_else(|| self.extra_payment.and_then(|payment| payment.opening_count)),
                });
            }
            ExtraRewardCancel => {
                self.rollback = Some((intent.attempt, Rollback::Extra(self.extra_payment)));
                self.extra_payment = Some(ExtraPayment {
                    phase: ExtraPhase::Canceling,
                    token: None,
                    at: ctx.now_ms,
                    opening_count: None,
                });
            }
            StorageDelete if ctx.frame.page == PageId::StorageList => {
                if let InputCommand::Tap(point) = intent.input
                    && let Some(index) = obs
                        .storage
                        .delete_points
                        .iter()
                        .position(|candidate| *candidate == Some(point))
                {
                    let previous = self.storage_deletions[index];
                    self.rollback =
                        Some((intent.attempt, Rollback::StorageDelete(index, previous)));
                    self.storage_deletions[index] = Some(StorageDeletion {
                        sent_at: ctx.now_ms,
                        attempts: previous.map_or(1, |value| value.attempts.saturating_add(1)),
                        absence: StorageAbsence::Unseen,
                    });
                }
            }
            StorageContinue if ctx.frame.page == PageId::StorageList => {
                self.rollback = Some((intent.attempt, Rollback::Storage(self.storage_return)));
                self.storage_return = self.storage_offer.take();
            }
            _ => {}
        }
        if obs.clinic.patient_focused == Some(true) {
            self.clinic_selection = None;
        }
    }

    pub fn record_delivery(&mut self, attempt: AttemptId, report: DeliveryReport) {
        if self.rollback.is_some_and(|(owner, _)| owner == attempt) {
            let (_, rollback) = self.rollback.take().expect("matching rollback");
            if report == DeliveryReport::NotSent {
                match rollback {
                    Rollback::PopupPreference(previous) => self.popup_preference = previous,
                    Rollback::EscapeRequest(previous) => self.escape_requested = previous,
                    Rollback::Escape(previous) => self.escape_pending = previous,
                    Rollback::ClinicRequest(previous) => self.clinic_requested = previous,
                    Rollback::Clinic(previous) => self.clinic_payment = previous,
                    Rollback::ClinicSelection {
                        payment,
                        patient,
                        selection,
                    } => {
                        self.clinic_payment = payment;
                        self.clinic_patient = patient;
                        self.clinic_selection = selection;
                    }
                    Rollback::Extra(previous) => self.extra_payment = previous,
                    Rollback::Storage(previous) => self.storage_return = previous,
                    Rollback::StorageDelete(index, previous) => {
                        self.storage_deletions[index] = previous
                    }
                }
            }
        }
    }

    /// Construct an owned receipt from the currently observed postcondition.
    /// Engine confirmation still requires a complete, confirmed screen.
    pub fn receipt_evidence(
        &self,
        frame: FrameSnapshot,
        obs: &CommonObservation,
    ) -> Option<ReceiptEvidence> {
        if !frame.is_complete() || frame.flags.network_retry {
            return None;
        }
        if matches!(frame.page, PageId::Waypoint50 | PageId::ClinicReport)
            && let Some(token) = self.clinic_payment.and_then(|payment| payment.token)
        {
            return Some(token);
        }
        self.extra_payment.and_then(|payment| {
            let verified = match payment.phase {
                ExtraPhase::Opening => {
                    frame.page == PageId::Confirmation && obs.extra_reward.dialog
                }
                ExtraPhase::Confirming => {
                    (frame.page == PageId::ItemReceipt && obs.extra_reward.receipt)
                        || reward_page(frame.page) && !obs.extra_reward.dialog
                }
                _ => false,
            };
            verified.then_some(payment.token).flatten()
        })
    }

    pub fn record_receipt(&mut self, receipt: ReceiptEvidence) {
        if let Some(payment) = self.clinic_payment.as_mut()
            && payment.token == Some(receipt)
        {
            payment.token = None;
        }
        if let Some(payment) = self.extra_payment.as_mut()
            && payment.token == Some(receipt)
        {
            payment.token = None;
            payment.phase = if receipt.action == ActionTag::ExtraRewardOpen {
                ExtraPhase::DialogReady
            } else {
                ExtraPhase::Accepted
            };
        }
    }

    pub(crate) fn cancel_transaction(&mut self, id: TransactionId) {
        if self
            .clinic_payment
            .and_then(|payment| payment.token)
            .is_some_and(|token| token.transaction == id)
        {
            self.clinic_payment = None;
            self.rollback = None;
        }
        if self
            .extra_payment
            .and_then(|payment| payment.token)
            .is_some_and(|token| token.transaction == id)
        {
            self.extra_payment = None;
            self.rollback = None;
        }
    }

    fn clinic_attempts(&self, ctx: &RuleContext) -> u8 {
        self.clinic_selection
            .filter(|selection| {
                selection.visit == ctx.visit && selection.patient == ctx.frame.board
            })
            .map_or(0, |selection| selection.attempts)
    }
}

fn hold() -> RuleDecision {
    RuleDecision::Hold(PauseReason::ActionNeedsUser)
}

fn recover() -> RuleDecision {
    RuleDecision::Recover(Recovery::RecheckFrame)
}

fn tap(tag: ActionTag, point: LogicalPoint, completion: Completion) -> RuleDecision {
    RuleDecision::Offer(ActionSpec::input(tag, point, completion).expect("known common tap"))
}

fn transaction(tag: ActionTag, point: LogicalPoint, id: Option<TransactionId>) -> RuleDecision {
    id.map_or_else(hold, |id| {
        RuleDecision::Offer(
            ActionSpec::transaction(tag, point, id).expect("known common transaction"),
        )
    })
}

pub(crate) fn escape_destination(page: PageId) -> bool {
    use PageId::*;
    matches!(
        page,
        CodexSystem
            | CodexSlot
            | Formation
            | ExplorationResult
            | StorageList
            | CollapseNotice
            | PowerNotice
            | SeasonList
            | CodexReward
    )
}

fn reward_page(page: PageId) -> bool {
    matches!(page, PageId::Settlement | PageId::CheckpointNotice)
}

pub fn decide_common_priority(
    ctx: &RuleContext,
    cfg: &CommonConfig,
    obs: &CommonObservation,
    state: &mut CommonState,
) -> Option<RuleDecision> {
    use ActionTag::*;
    use Completion::Advanced;
    use PageId::*;
    state.observe_confirmed(ctx, obs);
    if !ctx.frame.is_complete() {
        return Some(RuleDecision::Idle);
    }
    if ctx.frame.page == CardDetail {
        return Some(obs.detail_override.clone().unwrap_or_else(|| {
            let target = match ctx.frame.subtype {
                Some(1..=3) => LogicalPoint::new(478, 670),
                _ => LogicalPoint::new(640, 670),
            };
            tap(
                CloseCardDetail,
                target,
                Completion::DepartedOr(&[FlashEffect, FlashEffectNext]),
            )
        }));
    }
    if ctx.frame.flags.network_retry {
        return Some(if cfg.reconnect {
            tap(Reconnect, LogicalPoint::new(640, 670), Advanced)
        } else if cfg.debug {
            RuleDecision::Idle
        } else {
            hold()
        });
    }
    if state.extra_payment.is_some() || obs.extra_reward.dialog {
        return extra_reward(ctx, cfg, obs, state);
    }
    None
}

pub fn decide_common(
    ctx: &RuleContext,
    cfg: &CommonConfig,
    obs: &CommonObservation,
    state: &mut CommonState,
) -> Option<RuleDecision> {
    decide_common_priority(ctx, cfg, obs, state)
        .or_else(|| decide_common_after_priority(ctx, cfg, obs, state))
}

pub(crate) fn decide_common_after_priority(
    ctx: &RuleContext,
    cfg: &CommonConfig,
    obs: &CommonObservation,
    state: &mut CommonState,
) -> Option<RuleDecision> {
    use ActionTag::*;
    use Completion::{Advanced, Departed};
    use PageId::*;
    let page = ctx.frame.page;
    let subtype = ctx.frame.subtype.unwrap_or_default();
    let decision = match page {
        Loading | Unknown => RuleDecision::Idle,
        Confirmation | NetworkDialog => modal(ctx, cfg, obs, state),
        Story if subtype == 0 => {
            if !cfg.debug && obs.story_continue && obs.story_safe_retry {
                tap(StorySafeTap, LogicalPoint::new(1196, 630), Advanced)
            } else if obs.story_continue {
                tap(StoryContinue, LogicalPoint::new(1196, 623), Advanced)
            } else {
                RuleDecision::Idle
            }
        }
        Story => match obs.story_side {
            Some(StorySide::Left) => tap(StoryContinue, LogicalPoint::new(293, 327), Advanced),
            Some(StorySide::Right) => tap(StoryContinue, LogicalPoint::new(986, 327), Advanced),
            None => RuleDecision::Idle,
        },
        Notice | ItemReceipt => notice(ctx, cfg, obs, state),
        Announcement => tap(
            CloseAnnouncement,
            if subtype == 1 {
                LogicalPoint::new(1166, 86)
            } else {
                LogicalPoint::new(1208, 33)
            },
            Departed,
        ),
        Escape if state.escape_requested => tap(EscapeConfirm, ESCAPE_CONFIRM, Departed),
        Escape => tap(EscapeClose, ESCAPE_MENU, Departed),
        Battle => battle(ctx, cfg, obs, state),
        Settlement => {
            if let Some(extra) = extra_reward(ctx, cfg, obs, state) {
                return Some(extra);
            }
            escape_missing_opening_card(state);
            if state.escape_requested && subtype == 2 {
                tap(EscapeMenu, ESCAPE_MENU, Completion::Page(Escape))
            } else {
                tap(SettlementContinue, CONTINUE, Advanced)
            }
        }
        CheckpointNotice => checkpoint(ctx, cfg, obs, state),
        ExplorationResult => tap(ExplorationResultContinue, CONTINUE, Advanced),
        StorageList => storage(ctx, cfg, obs, state),
        CollapseNotice => {
            let treat = cfg.clinic != ClinicMode::Disabled
                && state.allow_treatment
                && state.storage_disposition() == Some(StorageDisposition::Discard);
            if treat {
                tap(CollapseTreat, LogicalPoint::new(865, 659), Departed)
            } else {
                tap(CollapseContinue, CONTINUE, Departed)
            }
        }
        PowerNotice => tap(Navigate, CONTINUE, Departed),
        Waypoint44 | Waypoint45 | Waypoint46 | Waypoint47 | Waypoint48 | Waypoint49 => {
            tap(WaypointReturn, WAYPOINT_RETURN, Departed)
        }
        Waypoint50 => clinic_room(ctx, cfg, obs, state),
        ClinicReport => tap(ClinicReportConfirm, LogicalPoint::new(1000, 587), Departed),
        Clinic => {
            if state.clinic_payment.is_some() {
                RuleDecision::Idle
            } else if cfg.clinic == ClinicMode::Gold {
                transaction(ClinicConfirm, LogicalPoint::new(888, 504), obs.transaction)
            } else {
                tap(ClinicCancel, LogicalPoint::new(445, 506), Departed)
            }
        }
        _ => return None,
    };
    Some(decision)
}

fn modal(
    ctx: &RuleContext,
    cfg: &CommonConfig,
    obs: &CommonObservation,
    state: &CommonState,
) -> RuleDecision {
    use ActionTag::*;
    let confirmation = ctx.frame.page == PageId::Confirmation;
    let subtype = ctx.frame.subtype.unwrap_or_default();
    let reconnect = !confirmation && subtype == 3;
    if let Some(decision) = &obs.modal.override_decision {
        return decision.clone();
    }
    if !reconnect && obs.modal.manual_season_observation {
        return hold();
    }
    if !reconnect && state.linked_page == Some(PageId::Dice) {
        return RuleDecision::Idle;
    }
    if confirmation && obs.modal.startup_cancel && state.clinic_payment.is_none() {
        return tap(
            DismissModal,
            LogicalPoint::new(435, 454),
            Completion::Advanced,
        );
    }
    let clinic_context = state.linked_page == Some(PageId::Waypoint50) && state.clinic_requested;
    if !reconnect
        && cfg.clinic == ClinicMode::Gold
        && clinic_context
        && state.clinic_payment.is_none()
    {
        return obs.modal.safe_cancel.map_or(RuleDecision::Idle, |point| {
            tap(DismissModal, point, Completion::Advanced)
        });
    }
    if reconnect {
        return if cfg.reconnect {
            tap(Reconnect, LogicalPoint::new(822, 552), Completion::Advanced)
        } else {
            hold()
        };
    }
    if !cfg.debug
        && confirmation
        && let Some(point) = obs
            .modal
            .free_card_skip_confirm
            .or(obs.modal.free_equipment_refine_confirm)
            .or(obs.modal.memory_skip_confirm)
            .or(obs.modal.reward_memory_limit_confirm)
            .or(obs.modal.settlement_skip_validation_confirm)
            .or(obs.modal.removal_skip_confirm)
    {
        return tap(DismissModal, point, Completion::Advanced);
    }
    if !cfg.debug
        && !obs.modal.requires_business_owner
        && let Some(point) = obs.modal.causal_confirm
    {
        return tap(DismissModal, point, Completion::Advanced);
    }
    if obs.modal.requires_business_owner
        || !cfg.debug
            && !obs.modal.ocr_non_crystal_verified
            && (obs.modal.ocr_meaning.is_some()
                || obs.modal.ocr_confirm.is_none() && obs.modal.hide_checked.is_none())
    {
        let cancel = obs.modal.safe_cancel.or_else(|| {
            let identified = obs.modal.hide_checked.is_some();
            match (confirmation, subtype) {
                (true, _) if identified => Some(LogicalPoint::new(435, 454)),
                (false, 0) if identified => Some(LogicalPoint::new(435, 483)),
                (false, 1) if identified => Some(LogicalPoint::new(435, 496)),
                (false, 2) => Some(LogicalPoint::new(435, 514)),
                _ => None,
            }
        });
        return cancel.map_or(RuleDecision::Idle, |point| {
            tap(DismissModal, point, Completion::Advanced)
        });
    }
    let (checkbox, confirm) = if confirmation {
        (
            Some(LogicalPoint::new(540, 383)),
            LogicalPoint::new(843, 454),
        )
    } else {
        match subtype {
            0 => (
                Some(LogicalPoint::new(540, 405)),
                LogicalPoint::new(843, 483),
            ),
            1 => (
                Some(LogicalPoint::new(570, 420)),
                LogicalPoint::new(843, 496),
            ),
            2 => (None, LogicalPoint::new(843, 514)),
            _ => return RuleDecision::Idle,
        }
    };
    if let Some(point) = checkbox {
        match obs.modal.hide_checked {
            None if cfg.debug || obs.modal.ocr_confirm.is_none() => return RuleDecision::Idle,
            Some(false) if state.popup_preference != Some(ctx.visit) => {
                return tap(PopupPreference, point, Completion::SamePage);
            }
            _ => {}
        }
    }
    let confirm = if cfg.debug {
        confirm
    } else {
        obs.modal.ocr_confirm.unwrap_or(confirm)
    };
    tap(DismissModal, confirm, Completion::Advanced)
}

fn notice(
    ctx: &RuleContext,
    cfg: &CommonConfig,
    obs: &CommonObservation,
    state: &mut CommonState,
) -> RuleDecision {
    if obs.notice.removal_submitted
        && !obs.notice.removal_confirmed
        && matches!(
            obs.notice.kind,
            NoticeKind::Other | NoticeKind::CardFlashResult
        )
    {
        if obs.notice.removal_complete {
            state.removal_receipt_seen = true;
        } else if cfg.debug || ctx.now_ms.saturating_sub(state.entered_at) < 3000 {
            return RuleDecision::Idle;
        }
    }
    // These banners are recognizable before the game accepts the close tap.
    if ctx.frame.page == PageId::Notice
        && (obs.notice.kind == NoticeKind::CardFlashResult
            || ctx.frame.subtype == Some(0) && obs.notice.kind == NoticeKind::Other)
        && ctx.now_ms.saturating_sub(state.entered_at) < NOTICE_CLOSE_SETTLE_MS
    {
        return RuleDecision::Idle;
    }
    let point = match obs.notice.kind {
        NoticeKind::ExplorationRecordUnlocked => LogicalPoint::new(640, 675),
        NoticeKind::DifficultyUnlocked => LogicalPoint::new(411, 79),
        _ => LogicalPoint::new(695, 674),
    };
    tap(ActionTag::CloseNotice, point, Completion::Advanced)
}

fn escape_missing_opening_card(state: &mut CommonState) {
    if state.expect_opening_card {
        state.escape_requested = true;
        state.expect_opening_card = false;
    }
}

fn battle(
    ctx: &RuleContext,
    cfg: &CommonConfig,
    obs: &CommonObservation,
    state: &mut CommonState,
) -> RuleDecision {
    use ActionTag::*;
    if obs.battle.card_choice {
        return tap(
            BattleCardChoice,
            LogicalPoint::new(560, 360),
            Completion::SamePage,
        );
    }
    match obs.battle.enemy_info {
        Some(true) => {
            state.enemy_info_unread = None;
            return tap(
                EnemyInfoClose,
                LogicalPoint::new(640, 30),
                Completion::Advanced,
            );
        }
        Some(false) => state.enemy_info_unread = None,
        None => return unread(ctx, cfg, &mut state.enemy_info_unread),
    }
    escape_missing_opening_card(state);
    if state.escape_requested {
        return tap(EscapeMenu, ESCAPE_MENU, Completion::Page(PageId::Escape));
    }
    match obs.battle.declaration_needed.or(state.battle_vote.value) {
        Some(needed) => {
            state.battle_declare_unread = None;
            if needed {
                tap(
                    BattleStart,
                    LogicalPoint::new(655, 589),
                    Completion::Advanced,
                )
            } else {
                RuleDecision::Idle
            }
        }
        None => unread(ctx, cfg, &mut state.battle_declare_unread),
    }
}

fn unread(ctx: &RuleContext, cfg: &CommonConfig, since: &mut Option<u64>) -> RuleDecision {
    let since = *since.get_or_insert(ctx.now_ms);
    if !cfg.debug && ctx.now_ms.saturating_sub(since) >= 2500 {
        recover()
    } else {
        RuleDecision::Idle
    }
}

fn checkpoint(
    ctx: &RuleContext,
    cfg: &CommonConfig,
    obs: &CommonObservation,
    state: &mut CommonState,
) -> RuleDecision {
    escape_missing_opening_card(state);
    let mut progress = None;
    if !state.escape_requested {
        match obs.checkpoint {
            CheckpointObservation::Unread if cfg.debug => return RuleDecision::Idle,
            CheckpointObservation::Unread | CheckpointObservation::Unrecognized
                if !cfg.debug && matches!(ctx.frame.subtype, Some(0 | 1)) =>
            {
                // The classified checkpoint subtypes already verify the settlement button.
            }
            CheckpointObservation::Unread | CheckpointObservation::Unrecognized => {
                let since = *state.checkpoint_unread.get_or_insert(ctx.now_ms);
                if ctx.now_ms.saturating_sub(since) < 2500 {
                    return RuleDecision::Idle;
                }
                if cfg.checkpoint_end == CheckpointEnd::FullFlow {
                    return recover();
                }
                state.escape_requested = true;
            }
            CheckpointObservation::Reached(value) => {
                progress = Some(value);
                state.checkpoint_unread = None;
                let tenths = u16::from(value) * 10;
                state.progress_tenths = Some(tenths);
                state.highest_checkpoint_tenths = state.highest_checkpoint_tenths.max(tenths);
                if value >= 4 && state.flow.boss {
                    state.flow.cleared = true;
                }
                if let CheckpointEnd::AtTenths(end) = cfg.checkpoint_end {
                    state.escape_requested =
                        state.highest_checkpoint_tenths >= end || obs.required_goal_unavailable;
                }
            }
        }
    }
    if let Some(extra) = extra_reward(ctx, cfg, obs, state) {
        return extra;
    }
    if state.escape_requested {
        return tap(
            ActionTag::EscapeMenu,
            ESCAPE_MENU,
            Completion::Page(PageId::Escape),
        );
    }
    if matches!(progress, Some(1 | 3))
        && let Some(retry) = &obs.checkpoint_retry
    {
        return retry.clone();
    }
    let completion = if state.flow.cleared {
        Completion::Page(PageId::ExplorationResult)
    } else {
        Completion::Advanced
    };
    tap(ActionTag::CheckpointConfirm, CONTINUE, completion)
}

fn extra_reward(
    ctx: &RuleContext,
    cfg: &CommonConfig,
    obs: &CommonObservation,
    state: &mut CommonState,
) -> Option<RuleDecision> {
    use ActionTag::*;
    let page = ctx.frame.page;
    let reward = obs.extra_reward;
    let payment = state.extra_payment;
    if reward.dialog && page == PageId::Confirmation {
        if payment.is_some_and(|payment| {
            !matches!(
                payment.phase,
                ExtraPhase::DialogReady | ExtraPhase::Canceling
            )
        }) {
            return Some(RuleDecision::Idle);
        }
        let previous_count = payment.and_then(|payment| payment.opening_count);
        let count_proved = reward.count.is_some_and(|count| count > 0)
            || reward.count.is_none()
                && reward.existing_card_text
                && previous_count.is_some_and(|count| count > 0);
        let unread_expired = ctx.now_ms.saturating_sub(state.entered_at) >= 1_500;
        return Some(
            if !cfg.extra_reward
                || reward.count == Some(0)
                || reward.unavailable
                || unread_expired && (!count_proved || !reward.ready)
                || payment.is_some_and(|payment| payment.phase == ExtraPhase::Canceling)
            {
                tap(
                    ExtraRewardCancel,
                    LogicalPoint::new(450, 511),
                    Completion::Departed,
                )
            } else if reward.ready && count_proved {
                transaction(
                    ExtraRewardConfirm,
                    LogicalPoint::new(824, 511),
                    obs.transaction,
                )
            } else {
                RuleDecision::Idle
            },
        );
    }
    if let Some(payment) = payment {
        if matches!(page, PageId::Loading | PageId::Unknown) {
            return Some(RuleDecision::Idle);
        }
        if page == PageId::ItemReceipt && reward.receipt {
            state.extra_reward_claimed = true;
            state.extra_reward_handled = true;
            state.extra_payment = None;
            return None;
        }
        if is_interrupt_page(page) {
            return None;
        }
        if reward_page(page) {
            if reward.view == ExtraRewardView::Claimed {
                state.extra_reward_claimed = true;
                state.extra_reward_handled = true;
                state.extra_payment = None;
                return Some(RuleDecision::Idle);
            }
            if payment.phase == ExtraPhase::Opening && ctx.now_ms.saturating_sub(payment.at) < 3000
                || matches!(payment.phase, ExtraPhase::Confirming | ExtraPhase::Accepted)
                    && ctx.now_ms.saturating_sub(state.entered_at) < 1000
            {
                return Some(RuleDecision::Idle);
            }
            if payment.token.is_some() && ctx.now_ms.saturating_sub(payment.at) < 3000 {
                return Some(RuleDecision::Idle);
            }
            state.extra_reward_handled = true;
        }
        state.extra_payment = None;
        return None;
    }
    if !cfg.extra_reward || !reward_page(page) || state.extra_reward_handled {
        return None;
    }
    if reward.view == ExtraRewardView::Offer && reward.count.is_some_and(|count| count > 0) {
        return Some(transaction(
            ExtraRewardOpen,
            LogicalPoint::new(1089, 278),
            obs.transaction,
        ));
    }
    if page == PageId::CheckpointNotice
        && reward.view == ExtraRewardView::Unread
        && ctx.now_ms.saturating_sub(state.entered_at) < 1000
    {
        return Some(RuleDecision::Idle);
    }
    None
}

fn clinic_room(
    ctx: &RuleContext,
    cfg: &CommonConfig,
    obs: &CommonObservation,
    state: &mut CommonState,
) -> RuleDecision {
    use ActionTag::*;
    let back = || tap(WaypointReturn, WAYPOINT_RETURN, Completion::Departed);
    let age = ctx.now_ms.saturating_sub(state.entered_at);
    if let Some(payment) = state.clinic_payment {
        if payment.token.is_some() {
            return RuleDecision::Idle;
        }
        if cfg.clinic == ClinicMode::Gold && obs.clinic.patient_present == Some(true) {
            if age < 1000 {
                return RuleDecision::Idle;
            }
            if payment
                .patient
                .zip(ctx.frame.board)
                .is_some_and(|(a, b)| a != b)
                && obs.clinic.patient_focused == Some(false)
            {
                return select_patient(ctx, cfg, state);
            }
        }
        return tap(
            ClinicExitAfterPayment,
            WAYPOINT_RETURN,
            Completion::Departed,
        );
    }
    if cfg.clinic == ClinicMode::Disabled {
        return back();
    }
    match obs.clinic.patient_present {
        Some(true) => {}
        Some(false) if age >= 6000 => return back(),
        _ => return RuleDecision::Idle,
    }
    match obs.clinic.patient_focused {
        Some(false) => return select_patient(ctx, cfg, state),
        Some(true) => state.clinic_selection = None,
        None => return RuleDecision::Idle,
    }
    if cfg.clinic == ClinicMode::Gold {
        return tap(
            ClinicOpen,
            LogicalPoint::new(775, 664),
            Completion::Page(PageId::Clinic),
        );
    }
    match obs.clinic.consultation_available {
        Some(true) => tap(Navigate, LogicalPoint::new(1100, 664), Completion::Departed),
        Some(false) => back(),
        None => RuleDecision::Idle,
    }
}

fn select_patient(ctx: &RuleContext, cfg: &CommonConfig, state: &CommonState) -> RuleDecision {
    let attempts = state.clinic_attempts(ctx);
    if let Some(selection) = state.clinic_selection
        && attempts > 0
        && ctx.now_ms.saturating_sub(selection.at) < 3000
    {
        return RuleDecision::Idle;
    }
    if attempts >= 3 {
        return if cfg.debug {
            hold()
        } else {
            tap(
                ActionTag::WaypointReturn,
                WAYPOINT_RETURN,
                Completion::Departed,
            )
        };
    }
    tap(
        ActionTag::ClinicSelectPatient,
        LogicalPoint::new(534, 260),
        Completion::SamePage,
    )
}

fn storage(
    ctx: &RuleContext,
    cfg: &CommonConfig,
    obs: &CommonObservation,
    state: &mut CommonState,
) -> RuleDecision {
    let mut evidence = obs.storage;
    let cultivation = usize::from(evidence.cultivation_slot);
    if cfg.debug && cultivation >= evidence.removable.len() {
        return hold();
    }
    let flow = state.flow;
    let qualified = evidence.qualified;
    let save_unqualified = cfg.save_cleared_runs || evidence.save_unqualified_clear;
    let clear = flow.boss && flow.cleared;
    let failed_or_aborted =
        flow.failed || flow.aborted || flow.escape_seen || state.escape_requested;
    let keep = !failed_or_aborted
        && (qualified
            || flow.result && (evidence.season_preferences_only || save_unqualified && clear));
    let preserve = keep || !cfg.debug && !failed_or_aborted && evidence.resumed_without_entry;
    // Without a verified cultivation index, no row may be assumed safe to delete.
    let can_delete = cultivation < evidence.removable.len() && !ctx.has_suspended;
    for (slot, removable) in evidence.removable.iter_mut().enumerate() {
        if preserve && slot == cultivation {
            continue;
        }
        if let Some(deletion) = &mut state.storage_deletions[slot] {
            let absent = can_delete && *removable == Some(false);
            if deletion.observe_absence(absent, ctx.frame.sequence) {
                continue;
            }
            if ctx.now_ms.saturating_sub(deletion.sent_at) < STORAGE_DELETE_WAIT_MS {
                return RuleDecision::Idle;
            }
            // An unconfirmed disappearance takes the existing unread fallback.
            if *removable == Some(false) {
                *removable = None;
            }
            if deletion.attempts >= STORAGE_DELETE_ATTEMPTS {
                continue;
            }
        }
        if can_delete
            && *removable == Some(true)
            && let Some(point) = evidence.delete_points[slot]
        {
            return tap(ActionTag::StorageDelete, point, Completion::SamePage);
        }
    }
    let mut disposition = StorageDisposition::Discard;
    if !cfg.debug {
        let target = evidence.removable.get(cultivation).copied().flatten();
        let uncertain = cultivation >= evidence.removable.len()
            || evidence.removable.iter().enumerate().any(|(slot, ready)| {
                if preserve && slot == cultivation {
                    ready.is_none()
                } else {
                    *ready != Some(false)
                }
            });
        if uncertain && !(keep && qualified) {
            let since = *state.storage_unread.get_or_insert(ctx.now_ms);
            if ctx.now_ms.saturating_sub(since) < 3000 {
                return RuleDecision::Idle;
            }
        }
        disposition = if keep && target == Some(true) {
            StorageDisposition::Keep
        } else if uncertain || preserve && !keep && target == Some(true) {
            StorageDisposition::Unreadable
        } else {
            StorageDisposition::Discard
        };
    } else {
        for (slot, removable) in evidence.removable.into_iter().enumerate() {
            if slot == cultivation && keep {
                disposition = match removable {
                    Some(true) => StorageDisposition::Keep,
                    Some(false) => StorageDisposition::Discard,
                    None => {
                        let since = *state.storage_unread.get_or_insert(ctx.now_ms);
                        if ctx.now_ms.saturating_sub(since) < 3000 {
                            return RuleDecision::Idle;
                        }
                        StorageDisposition::Unreadable
                    }
                };
            } else {
                match removable {
                    Some(false) => {}
                    Some(true) => return hold(),
                    None if state.storage_deletions[slot].is_some() => return hold(),
                    None => return RuleDecision::Idle,
                }
            }
        }
    }
    let tracked = disposition == StorageDisposition::Keep
        && (cfg.checkpoint_end == CheckpointEnd::FullFlow
            || evidence.track_cultivation_receipt
            || save_unqualified
            || evidence.season_preferences_only);
    state.storage_offer = Some(StorageReturn {
        disposition,
        tracked,
        season: evidence.season_return,
        debug_discard: disposition == StorageDisposition::Discard && evidence.debug_discard,
    });
    tap(ActionTag::StorageContinue, CONTINUE, Completion::Advanced)
}
