//! Entry and recovery decisions over confirmed snapshots, without device effects.
use crate::{
    ActionSpec, ActionTag, Completion, InputCommand, LogicalPoint, PageId, PageVisit, PauseReason,
    RuleContext, RuleDecision,
};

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
pub struct EntryConfig {
    pub enabled: bool,
    pub chapter: Chapter,
    pub mode: TeamMode,
    pub reconnect: ReconnectPolicy,
    pub difficulty: SeasonDifficulty,
    pub requires_storage: bool,
    pub track_full_flow: bool,
    pub complete_rounds: u16,
    pub debug_rounds: u16,
    pub continue_after_goal: bool,
}

#[derive(Clone, Debug, Default)]
pub struct EntryEvidence {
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
    pub storage_confirmed: bool,
    pub season_returned: bool,
    pub debug_storage_handled: bool,
    pub qualified: bool,
    pub ready_to_stop: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryStop {
    Consecutive(u16),
    DebugLimit(u16),
    GoalsCollected,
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
    screen: Option<(PageId, PageVisit)>,
    business: Option<PageId>,
    entered_ms: u64,
    home_required: bool,
    navigation_verified: bool,
    login_uses: u32,
    nightmare_hidden: Option<PageVisit>,
    difficulty: DifficultyScan,
    entry_sequence: Option<u64>,
    codex_reward: bool,
    counted: bool,
    interrupted: bool,
    consecutive: u16,
    debug_count: u16,
    rejoin: Option<Rejoin>,
    pub stop: Option<EntryStop>,
}

impl EntryState {
    pub fn consecutive_rounds(&self) -> u16 {
        self.consecutive
    }
    pub fn debug_rounds(&self) -> u16 {
        self.debug_count
    }
    pub(crate) fn active_run(&self) -> bool {
        self.entry_sequence.is_some() && !self.counted
    }

    pub(crate) fn requires_home(&self) -> bool {
        self.home_required
    }

    pub(crate) fn require_entry_recheck(&mut self) {
        self.home_required = true;
        self.navigation_verified = false;
    }

    pub fn last_business(&self) -> Option<PageId> {
        self.business
    }
    pub fn accept_verified_team(&mut self) {
        self.navigation_verified = true;
        self.home_required = false;
    }

    pub(crate) fn revoke_verified_team(&mut self) {
        self.navigation_verified = false;
    }

    pub fn confirmed_codex_reward(&mut self) {
        self.codex_reward = true;
    }

    pub fn begin_new_run(&mut self, sequence: u64) {
        if self.entry_sequence.is_some() && !self.counted {
            self.consecutive = 0;
        }
        self.entry_sequence = Some(sequence);
        self.codex_reward = false;
        self.counted = false;
        self.interrupted = false;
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
        self.navigation_verified = false;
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
            if self.entry_sequence.is_none() && !self.home_required {
                self.navigation_verified = true;
            }
            if !self.counted && self.entry_sequence.is_some() {
                let reward = match cfg.chapter {
                    Chapter::Season => run.storage_confirmed && run.season_returned,
                    Chapter::Zero => self.codex_reward,
                };
                let settled =
                    run.boss && run.cleared && run.result && reward && !run.failed && !run.aborted;
                let finished = settled
                    && !self.interrupted
                    && (!cfg.requires_storage || run.storage_confirmed);
                if cfg.debug_rounds > 0
                    && (finished || settled && (run.debug_storage_handled || self.interrupted))
                {
                    self.debug_count = self.debug_count.saturating_add(1);
                }
                if cfg.track_full_flow {
                    if finished && (!cfg.requires_storage || run.qualified) {
                        self.consecutive = self.consecutive.saturating_add(1);
                    } else {
                        self.consecutive = 0;
                    }
                }
                self.counted = true;
                if cfg.debug_rounds > 0 && self.debug_count >= cfg.debug_rounds {
                    self.stop = Some(EntryStop::DebugLimit(self.debug_count));
                } else if cfg.complete_rounds > 0 && self.consecutive >= cfg.complete_rounds {
                    self.stop = Some(EntryStop::Consecutive(self.consecutive));
                } else if cfg.track_full_flow
                    && cfg.complete_rounds == 0
                    && cfg.debug_rounds == 0
                    && !cfg.continue_after_goal
                    && finished
                    && run.qualified
                    && (!run.storage_offered || run.storage_confirmed)
                {
                    self.stop = Some(EntryStop::GoalsCollected);
                }
            }
            if !cfg.track_full_flow
                && cfg.debug_rounds == 0
                && !cfg.continue_after_goal
                && run.ready_to_stop
            {
                self.stop = Some(EntryStop::GoalsCollected);
            }
        }
        if first && page == PageId::SeasonList && previous != Some(PageId::SeasonList) {
            let returned = self.difficulty.returned;
            self.difficulty = DifficultyScan {
                returned,
                ..DifficultyScan::default()
            };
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
            Loading => RuleDecision::Idle,
            Login => {
                if self.login_uses > 0 {
                    match cfg.reconnect {
                        ReconnectPolicy::Disabled => return Some(hold()),
                        ReconnectPolicy::Delayed
                            if ctx.now_ms.saturating_sub(self.entered_ms) < 600_000 =>
                        {
                            return Some(RuleDecision::Idle);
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
                self.navigation_verified = false;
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
                if self.stop.is_some() {
                    return Some(RuleDecision::Hold(PauseReason::RunComplete));
                }
                if !cfg.enabled {
                    return Some(RuleDecision::Idle);
                }
                if !self.navigation_verified || self.home_required {
                    return Some(back());
                }
                if cfg.requires_storage {
                    match view.team_storage {
                        None => return Some(RuleDecision::Idle),
                        Some(false) => return Some(hold()),
                        Some(true) => {}
                    }
                }
                let current = cfg.chapter == Chapter::Season && view.mode_unavailable;
                if current && (!view.team_ready || ctx.now_ms.saturating_sub(self.entered_ms) < 500)
                {
                    return Some(RuleDecision::Idle);
                }
                if !current {
                    let Some(actual) = view.mode else {
                        return Some(RuleDecision::Idle);
                    };
                    if actual != cfg.mode {
                        let Some(point) = view.mode_phase.and_then(|phase| {
                            [[1235, 34], [1055, 34]].get(usize::from(phase)).copied()
                        }) else {
                            return Some(RuleDecision::Idle);
                        };
                        return Some(tap(TeamModeSwitch, point, Completion::Advanced));
                    }
                }
                tap(TeamEnter, [1160, 659], Completion::DepartedOr(&[Story]))
            }
            NightmarePrompt => {
                if view.nightmare_checked == Some(false) && self.nightmare_hidden != Some(ctx.visit)
                {
                    self.nightmare_hidden = Some(ctx.visit);
                    tap(NightmareConfirm, [787, 659], Completion::SamePage)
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
            self.navigation_verified = true;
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
