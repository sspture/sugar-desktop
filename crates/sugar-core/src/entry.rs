//! Entry and recovery decisions over confirmed snapshots, without device effects.
use crate::{
    ActionSpec, ActionTag, Completion, InputCommand, LogicalPoint, PageId, PageVisit, PauseReason,
    RuleContext, RuleDecision, rules_common::StorageResult,
};

pub(crate) mod formation;
pub use formation::{
    CultivationPosition, CultivationSource, CultivationTarget, FormationJob, FormationSlot,
    RegisteredFormation, formation_order, ordered_formation,
};
const FORMATION_EVIDENCE_TIMEOUT_MS: u64 = 6_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Chapter {
    #[default]
    Season,
    Zero,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TeamMode {
    #[default]
    Normal,
    Nightmare,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ReconnectPolicy {
    Disabled,
    #[default]
    Immediate,
    Delayed,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SeasonDifficulty {
    #[default]
    Current,
    Index(u8),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum EntryNavigation {
    #[default]
    Unverified,
    CurrentFormation,
    Verified,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EntryConfig {
    pub auto_character: Option<CultivationTarget>,
    pub formation_slot: Option<FormationSlot>,
    pub registered_formation: Option<RegisteredFormation>,
    pub enabled: bool,
    pub chapter: Chapter,
    pub mode: TeamMode,
    pub reconnect: ReconnectPolicy,
    pub difficulty: SeasonDifficulty,
    pub requires_storage: bool,
    pub track_full_flow: bool,
    pub complete_rounds: u16,
    /// Session quota for verified wins kept as qualified saves. Zero disables it.
    pub qualified_saves: u16,
    pub debug_rounds: u16,
    pub continue_after_goal: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LimitProblem {
    NeedsFullFlow,
    NeedsRequiredGoal,
}

impl EntryConfig {
    /// An existing codex can remove both a season's targets and its full-run override.
    pub fn limit_problem(&self, goals: &crate::GoalLedger) -> Option<LimitProblem> {
        if self.complete_rounds == 0 && self.qualified_saves == 0 {
            return None;
        }
        if !self.track_full_flow || !goals.full_flow() {
            return Some(LimitProblem::NeedsFullFlow);
        }
        (self.complete_rounds == 0 && !goals.has_required_goals())
            .then_some(LimitProblem::NeedsRequiredGoal)
    }
}

#[derive(Clone, Debug, Default)]
pub struct EntryEvidence {
    pub jobs: [Option<FormationJob>; 3],
    pub mode: Option<TeamMode>,
    pub mode_phase: Option<u8>,
    pub mode_unavailable: bool,
    pub team_ready: bool,
    pub team_storage: Option<bool>,
    pub nightmare_checked: Option<bool>,
    pub nightmare_confirm_ready: bool,
    /// Independently matched selected difficulty artwork, in logical-screen y coordinates.
    pub season_rows: [Option<Vec<u16>>; 11],
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RunEvidence {
    pub boss: bool,
    pub cleared: bool,
    pub result: bool,
    pub failed: bool,
    pub aborted: bool,
    pub storage_offered: bool,
    pub storage_completed: bool,
    pub storage_confirmed: bool,
    pub storage_result: Option<StorageResult>,
    pub season_returned: bool,
    pub debug_storage_handled: bool,
    pub has_required_goals: bool,
    pub qualified: bool,
    pub ready_to_stop: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryStop {
    Consecutive(u16),
    QualifiedSaves(u16),
    DebugLimit(u16),
    GoalsCollected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoundOutcome {
    Completed,
    Failed,
    Abandoned,
    Unverified,
}

/// Captured at settlement, before a pause, new codex or new round can change the counters.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", content = "rounds", rename_all = "camelCase")]
pub enum StreakCredit {
    Counted(u16),
    Interrupted,
    NotRetained,
    UntrackedSave,
    StorageUnverified,
    ResultUnverified,
    NotCleared,
    NotFullFlow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoundSettlement {
    pub outcome: RoundOutcome,
    pub storage: Option<StorageResult>,
    pub streak: StreakCredit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReconnectKind {
    Restart,
    ReopenOnRoute,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RejoinPhase {
    Opening,
    Login,
    Prompt,
}

#[derive(Clone, Copy, Debug)]
struct Rejoin {
    origin: u64,
    rounds: u16,
    phase: RejoinPhase,
}

#[derive(Clone, Copy, Debug, Default)]
struct DifficultyScan {
    resets: u8,
    offset: i16,
    not_before: Option<u64>,
    selection: Option<Selection>,
    returned: bool,
}

#[derive(Clone, Copy, Debug)]
struct Selection {
    at: u64,
    sequence: u64,
    retried: bool,
}

#[derive(Clone, Debug, Default)]
pub struct EntryState {
    pub(crate) formation: formation::Formation,
    screen: Option<(PageId, PageVisit)>,
    business: Option<PageId>,
    entered_ms: u64,
    home_required: bool,
    navigation: EntryNavigation,
    login_uses: u32,
    nightmare_hidden: Option<PageVisit>,
    difficulty: DifficultyScan,
    entry_sequence: Option<u64>,
    codex_reward: bool,
    settlement: Option<RoundSettlement>,
    interrupted: bool,
    closed_by_restart: bool,
    completed: u64,
    consecutive: u16,
    pub qualified_saves: u16,
    debug_count: u16,
    rejoin: Option<Rejoin>,
    pub stop: Option<EntryStop>,
}

impl EntryState {
    pub fn completed_rounds(&self) -> u64 {
        self.completed
    }

    pub fn round_outcome(&self) -> Option<RoundOutcome> {
        self.settlement.map(|record| record.outcome)
    }

    pub fn settlement(&self) -> Option<RoundSettlement> {
        self.settlement
    }

    pub fn consecutive_rounds(&self) -> u16 {
        self.consecutive
    }
    pub fn debug_rounds(&self) -> u16 {
        self.debug_count
    }
    pub(crate) fn active_run(&self) -> bool {
        self.entry_sequence.is_some() && self.settlement.is_none()
    }

    pub(crate) fn owns_storage(&self) -> bool {
        self.active_run() && !self.closed_by_restart && !self.home_required
    }

    pub(crate) fn requires_home(&self) -> bool {
        self.home_required
    }

    pub(crate) fn navigation(&self) -> EntryNavigation {
        self.navigation
    }

    pub(crate) fn require_entry_recheck(&mut self) {
        self.home_required = true;
        self.navigation = EntryNavigation::Unverified;
    }

    pub fn last_business(&self) -> Option<PageId> {
        self.business
    }
    pub fn accept_verified_team(&mut self) {
        self.navigation = EntryNavigation::Verified;
        self.home_required = false;
    }

    pub(crate) fn revoke_verified_team(&mut self) {
        self.navigation = EntryNavigation::Unverified;
    }

    pub fn confirmed_codex_reward(&mut self) {
        self.codex_reward = true;
    }

    pub fn begin_new_run(&mut self, sequence: u64) {
        if self.active_run() {
            self.consecutive = 0;
        }
        self.entry_sequence = Some(sequence);
        self.codex_reward = false;
        self.settlement = None;
        self.interrupted = false;
        self.closed_by_restart = false;
        self.rejoin = None;
        self.stop = None;
    }

    pub fn pause_run(&mut self) {
        self.interrupted = self.entry_sequence.is_some();
        self.consecutive = 0;
        self.rejoin = None;
    }

    pub fn resume_run(&mut self) {
        if matches!(self.stop, Some(EntryStop::DebugLimit(_))) {
            self.stop = None;
            self.debug_count = 0;
        }
    }

    /// The host chooses the already verified recovery cause; only app reopening may resume a round.
    pub fn prepare_recovery(&mut self, kind: ReconnectKind, run: RunEvidence, protected: bool) {
        // The runner closes the statistics record as Restarted on host recovery.
        // A late Formation frame may still carry this round's warehouse result.
        self.closed_by_restart |= kind == ReconnectKind::Restart;
        let keep = kind == ReconnectKind::ReopenOnRoute
            && self.business == Some(PageId::Route)
            && !self.interrupted
            && !run.aborted
            && !run.failed
            && !protected;
        self.rejoin = self.entry_sequence.filter(|_| keep).map(|origin| Rejoin {
            origin,
            rounds: self.consecutive,
            phase: RejoinPhase::Opening,
        });
        self.consecutive = 0;
        self.interrupted = self.entry_sequence.is_some();
        self.home_required = true;
        self.navigation = EntryNavigation::Unverified;
        self.screen = None;
        self.difficulty = DifficultyScan::default();
    }

    pub fn observe(&mut self, ctx: &RuleContext, cfg: &EntryConfig, run: RunEvidence) {
        if !ctx.frame.is_complete() || ctx.frame.flags.network_retry {
            return;
        }
        let page = ctx.frame.page;
        let previous = self.business;
        let first = self.screen != Some((page, ctx.visit));
        if first {
            self.screen = Some((page, ctx.visit));
            self.entered_ms = ctx.now_ms;
            if page == PageId::Formation && previous != Some(page) {
                self.formation.new_entry();
            }
        }
        if !ctx.frame.is_interrupt() {
            self.business = Some(page);
        }
        if let Some(mut rejoin) = self.rejoin {
            if self.entry_sequence != Some(rejoin.origin)
                || matches!(
                    page,
                    PageId::CodexSystem
                        | PageId::CodexSlot
                        | PageId::Formation
                        | PageId::NightmarePrompt
                        | PageId::ExplorationResult
                        | PageId::StorageList
                        | PageId::CollapseNotice
                        | PageId::PowerNotice
                        | PageId::SeasonList
                        | PageId::CodexReward
                )
            {
                self.rejoin = None;
            } else if page == PageId::Login && rejoin.phase == RejoinPhase::Opening {
                rejoin.phase = RejoinPhase::Login;
                self.rejoin = Some(rejoin);
            } else if page == PageId::NetworkDialog
                && ctx.frame.subtype == Some(3)
                && rejoin.phase == RejoinPhase::Login
            {
                rejoin.phase = RejoinPhase::Prompt;
                self.rejoin = Some(rejoin);
            } else if page == PageId::Route {
                if rejoin.phase == RejoinPhase::Prompt && !run.failed && !run.aborted {
                    self.consecutive = rejoin.rounds;
                    self.interrupted = false;
                    self.home_required = false;
                }
                self.rejoin = None;
            }
        }
        if run.failed {
            self.consecutive = 0;
        }
        if page == PageId::Formation {
            if self.navigation == EntryNavigation::Unverified
                && self.entry_sequence.is_none()
                && !self.home_required
                && !(cfg.auto_character.is_some() && cfg.chapter == Chapter::Season)
            {
                // Legacy hand-picked teams can continue this task without proving the route here.
                self.navigation = EntryNavigation::CurrentFormation;
            }
            self.settle_round(cfg, run, page);
            if !cfg.track_full_flow
                && cfg.debug_rounds == 0
                && cfg.qualified_saves == 0
                && !cfg.continue_after_goal
                && run.has_required_goals
                && run.ready_to_stop
            {
                self.stop = Some(EntryStop::GoalsCollected);
            }
        } else if cfg.chapter == Chapter::Zero
            && matches!(page, PageId::CodexSystem | PageId::CodexSlot)
        {
            // The next slot may require a paid synthesis before Formation.
            self.settle_round(cfg, run, page);
        }
        if first && page == PageId::SeasonList && previous != Some(PageId::SeasonList) {
            let returned = self.difficulty.returned;
            self.difficulty = DifficultyScan {
                returned,
                ..DifficultyScan::default()
            };
        }
    }

    pub(crate) fn settle_round(&mut self, cfg: &EntryConfig, run: RunEvidence, page: PageId) {
        if !self.active_run() {
            return;
        }
        let reward = match cfg.chapter {
            Chapter::Season => !run.storage_offered || run.season_returned,
            Chapter::Zero => self.codex_reward,
        };
        let settled =
            run.boss && run.cleared && run.result && reward && !run.failed && !run.aborted;
        let storage_completed = if run.storage_offered {
            run.storage_completed
        } else {
            !cfg.requires_storage
        };
        let outcome = if settled && storage_completed {
            RoundOutcome::Completed
        } else if matches!(page, PageId::CodexSystem | PageId::CodexSlot) {
            // The reward can precede the warehouse. Leave incomplete runs open
            // for the normal entry boundary instead of freezing a partial result.
            return;
        } else if run.failed {
            RoundOutcome::Failed
        } else if run.aborted {
            RoundOutcome::Abandoned
        } else {
            RoundOutcome::Unverified
        };
        let exclusion = match outcome {
            RoundOutcome::Failed | RoundOutcome::Abandoned => Some(StreakCredit::NotCleared),
            RoundOutcome::Unverified if !storage_completed => Some(StreakCredit::StorageUnverified),
            RoundOutcome::Unverified => Some(StreakCredit::ResultUnverified),
            RoundOutcome::Completed if self.interrupted => Some(StreakCredit::Interrupted),
            RoundOutcome::Completed
                if cfg.requires_storage && run.has_required_goals && !run.storage_confirmed =>
            {
                Some(if run.storage_result == Some(StorageResult::Discarded) {
                    StreakCredit::NotRetained
                } else {
                    StreakCredit::UntrackedSave
                })
            }
            RoundOutcome::Completed => None,
        };
        let finished = exclusion.is_none();
        // The runner already closed a restarted run. Count every other verified
        // clear, including a paused win or a deliberate warehouse discard.
        if !self.closed_by_restart && outcome == RoundOutcome::Completed {
            self.completed = self.completed.saturating_add(1);
            if run.storage_result == Some(StorageResult::Qualified) {
                self.qualified_saves = self.qualified_saves.saturating_add(1);
            }
        }
        if cfg.debug_rounds > 0
            && (finished || settled && (run.debug_storage_handled || self.interrupted))
        {
            self.debug_count = self.debug_count.saturating_add(1);
        }
        let streak = match (cfg.track_full_flow, exclusion) {
            (false, _) => StreakCredit::NotFullFlow,
            (true, Some(reason)) => {
                self.consecutive = 0;
                reason
            }
            (true, None) => {
                self.consecutive = self.consecutive.saturating_add(1);
                StreakCredit::Counted(self.consecutive)
            }
        };
        self.settlement = Some(RoundSettlement {
            outcome,
            storage: run.storage_result,
            streak,
        });
        if cfg.debug_rounds > 0 && self.debug_count >= cfg.debug_rounds {
            self.stop = Some(EntryStop::DebugLimit(self.debug_count));
        } else if cfg.complete_rounds > 0 && self.consecutive >= cfg.complete_rounds {
            self.stop = Some(EntryStop::Consecutive(self.consecutive));
        } else if cfg.complete_rounds == 0
            && cfg.qualified_saves > 0
            && self.qualified_saves >= cfg.qualified_saves
        {
            self.stop = Some(EntryStop::QualifiedSaves(self.qualified_saves));
        } else if cfg.track_full_flow
            && cfg.complete_rounds == 0
            && cfg.qualified_saves == 0
            && cfg.debug_rounds == 0
            && !cfg.continue_after_goal
            && run.has_required_goals
            && finished
            && run.qualified
            && (!run.storage_offered || run.storage_confirmed)
        {
            self.stop = Some(EntryStop::GoalsCollected);
        }
    }

    /// Entry eligibility is shared by difficulty navigation and the owning observation rule.
    pub fn season_detail(
        &self,
        cfg: &EntryConfig,
        view: &EntryEvidence,
        ctx: &RuleContext,
    ) -> Option<u64> {
        if !cfg.enabled
            || cfg.chapter != Chapter::Season
            || self.home_required
            || ctx.frame.page != PageId::SeasonList
        {
            return None;
        }
        match cfg.difficulty {
            SeasonDifficulty::Current => Some(self.entered_ms),
            SeasonDifficulty::Index(index) => {
                let selection = self.difficulty.selection?;
                if ctx.frame.sequence <= selection.sequence || ctx.now_ms <= selection.at {
                    return None;
                }
                let rows = view.season_rows.get(usize::from(index))?.as_ref()?;
                let y = 168 + 86 * i16::from(index) - self.difficulty.offset;
                rows.iter()
                    .any(|cy| (i32::from(*cy) - i32::from(y)).abs() <= 28)
                    .then_some(selection.at)
            }
        }
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &EntryConfig,
        view: &EntryEvidence,
    ) -> Option<RuleDecision> {
        use ActionTag::*;
        use PageId::*;
        if !ctx.frame.is_complete() || ctx.frame.flags.network_retry {
            return None;
        }
        let page = ctx.frame.page;
        let action = match page {
            Formation | CodexSystem | CodexSlot if self.stop.is_some() => {
                RuleDecision::Hold(PauseReason::RunComplete)
            }
            Loading => RuleDecision::Idle,
            Login => {
                if self.login_uses > 0 {
                    match cfg.reconnect {
                        ReconnectPolicy::Disabled => return Some(hold()),
                        ReconnectPolicy::Delayed => {
                            let until = self.entered_ms.saturating_add(600_000);
                            if ctx.now_ms < until {
                                return Some(RuleDecision::DeferLoginUntil(until));
                            }
                        }
                        _ => {}
                    }
                }
                self.login_uses = self.login_uses.saturating_add(1);
                tap(
                    LoginEnter,
                    [640, 576],
                    Completion::DepartedOr(&[Confirmation, NetworkDialog, Announcement]),
                )
            }
            Home | HomeAlternate => {
                if !cfg.enabled {
                    return Some(RuleDecision::Idle);
                }
                self.home_required = false;
                self.navigation = EntryNavigation::Unverified;
                self.difficulty = DifficultyScan::default();
                let point = match (page, cfg.chapter) {
                    (Home, Chapter::Season) => [1090, 644],
                    (Home, Chapter::Zero) => [1150, 318],
                    (_, Chapter::Season) => [702, 644],
                    (_, Chapter::Zero) => [762, 271],
                };
                tap(HomeOpen, point, Completion::DepartedOr(&[Notice]))
            }
            EntryBranch if cfg.enabled && cfg.chapter == Chapter::Zero && !self.home_required => {
                tap(BranchEntry, [945, 374], Completion::Departed)
            }
            EntryBranch | OldEntry | OldEntryAlternate => back(),
            CodexSystem if cfg.enabled && cfg.chapter == Chapter::Zero && !self.home_required => {
                if ctx.now_ms.saturating_sub(self.entered_ms) < 1000 {
                    return Some(RuleDecision::Idle);
                }
                tap(CodexOpen, [1040, 334], Completion::DepartedOr(&[Notice]))
            }
            CodexSystem | CodexSlot => back(),
            Formation => {
                if !cfg.enabled {
                    return Some(RuleDecision::Idle);
                }
                if self.navigation == EntryNavigation::Unverified || self.home_required {
                    return Some(back());
                }
                if cfg
                    .registered_formation
                    .is_some_and(|formation| formation.conflicts(view.jobs))
                {
                    return Some(RuleDecision::Hold(PauseReason::FormationBlocked(
                        "游戏编队与已登记角色的职业不一致，请核对编队后继续。",
                    )));
                }
                let mode_locked = cfg.chapter == Chapter::Season && view.mode_unavailable;
                if let Some(actual) = view.mode
                    && actual != cfg.mode
                {
                    if mode_locked {
                        return Some(hold());
                    }
                    let Some(point) = view.mode_phase.and_then(|phase| {
                        [[1235, 34], [1055, 34]].get(usize::from(phase)).copied()
                    }) else {
                        return Some(RuleDecision::Idle);
                    };
                    return Some(tap(TeamModeSwitch, point, Completion::Advanced));
                }
                let elapsed = ctx.now_ms.saturating_sub(self.entered_ms);
                if cfg.requires_storage {
                    match view.team_storage {
                        None if elapsed < FORMATION_EVIDENCE_TIMEOUT_MS => {
                            return Some(RuleDecision::Idle);
                        }
                        None | Some(false) => return Some(hold()),
                        Some(true) => {}
                    }
                }
                if mode_locked
                    && view.team_ready
                    && view.mode.is_none()
                    && elapsed >= FORMATION_EVIDENCE_TIMEOUT_MS
                {
                    return Some(hold());
                }
                if view.mode.is_none() || mode_locked && !view.team_ready || elapsed < 650 {
                    RuleDecision::Idle
                } else {
                    if cfg.registered_formation.is_none()
                        && let Some(target) = cfg.auto_character
                        && let Some(check) =
                            self.formation
                                .check(target, cfg.formation_slot, view.jobs, elapsed)
                    {
                        return Some(check);
                    }
                    tap(TeamEnter, [1160, 659], Completion::DepartedOr(&[Story]))
                }
            }
            NightmarePrompt => {
                if view.nightmare_checked == Some(false) && self.nightmare_hidden != Some(ctx.visit)
                {
                    self.nightmare_hidden = Some(ctx.visit);
                    tap(NightmareHide, [787, 659], Completion::SamePage)
                } else if view.nightmare_checked.is_some() || view.nightmare_confirm_ready {
                    tap(NightmareConfirm, [1160, 659], Completion::Departed)
                } else {
                    RuleDecision::Idle
                }
            }
            SeasonActivity
                if cfg.enabled && cfg.chapter == Chapter::Season && !self.home_required =>
            {
                tap(EnterSeason, [391, 408], Completion::Departed)
            }
            SeasonActivity => back(),
            SeasonList => self.season_list(ctx, cfg, view),
            _ => return None,
        };
        Some(action)
    }

    fn season_list(
        &mut self,
        ctx: &RuleContext,
        cfg: &EntryConfig,
        view: &EntryEvidence,
    ) -> RuleDecision {
        if !cfg.enabled || cfg.chapter != Chapter::Season || self.home_required {
            return back();
        }
        if self.season_detail(cfg, view, ctx).is_some() {
            self.navigation = EntryNavigation::Verified;
            self.difficulty.returned = false;
            return tap(ActionTag::SeasonEnter, [1100, 649], Completion::Departed);
        }
        if self.difficulty.not_before.is_some_and(|at| ctx.now_ms < at) {
            return RuleDecision::Idle;
        }
        let SeasonDifficulty::Index(index) = cfg.difficulty else {
            return RuleDecision::Idle;
        };
        if index > 10 {
            return hold();
        }
        if let Some(selection) = self.difficulty.selection {
            if ctx.now_ms.saturating_sub(selection.at) < 3000
                || ctx.frame.sequence == selection.sequence
            {
                return RuleDecision::Idle;
            }
            if selection.retried {
                if self.difficulty.returned {
                    return hold();
                }
                self.difficulty.returned = true;
                return tap(
                    ActionTag::SeasonSelectionReturn,
                    [56, 33],
                    Completion::Page(PageId::SeasonActivity),
                );
            }
        }
        let from_right = index >= 6;
        if self.difficulty.resets < 2 {
            self.difficulty.resets += 1;
            self.difficulty.offset = if from_right { 486 } else { 0 };
            self.difficulty.not_before =
                (self.difficulty.resets == 2).then(|| ctx.now_ms.saturating_add(2000));
            return season_swipe(
                if from_right { 177 } else { 551 },
                if from_right { 374 } else { -374 },
            );
        }
        let y = 551 - 86 * i16::from(index) + self.difficulty.offset;
        let delta = (175 - y).max(0) + (553 - y).min(0);
        if delta != 0 {
            let delta = delta.clamp(-374, 374);
            self.difficulty.offset += delta;
            return season_swipe(if from_right { 551 } else { 177 }, delta);
        }
        self.difficulty.selection = Some(Selection {
            at: ctx.now_ms,
            sequence: ctx.frame.sequence,
            retried: self.difficulty.selection.is_some(),
        });
        tap(
            ActionTag::SelectCard,
            [91, (719 - y) as u16],
            Completion::SamePage,
        )
    }
}

fn hold() -> RuleDecision {
    RuleDecision::Hold(PauseReason::ActionNeedsUser)
}
fn back() -> RuleDecision {
    tap(ActionTag::WaypointReturn, [56, 33], Completion::Departed)
}
fn tap(tag: ActionTag, point: [u16; 2], completion: Completion) -> RuleDecision {
    RuleDecision::Offer(ActionSpec::input(tag, point, completion).expect("pinned entry point"))
}
fn season_swipe(start: i16, delta: i16) -> RuleDecision {
    let end = start + delta;
    let from = LogicalPoint::new(91, (719 - start) as u16);
    let to = LogicalPoint::new(59, (719 - end) as u16);
    let path = vec![
        from,
        LogicalPoint::new(75, from.0[1]),
        LogicalPoint::new(75, to.0[1]),
        to,
    ];
    RuleDecision::Offer(
        ActionSpec::with_input(
            ActionTag::Scroll,
            InputCommand::Swipe {
                from,
                to,
                path: path.into(),
                duration_ms: 500,
                end_hold_ms: 0,
            },
            Completion::SamePage,
        )
        .expect("bounded season swipe"),
    )
}
