use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use sugar_core::{
    GoalKind, GoalLedger, PageId,
    entry::{Chapter, RoundOutcome, StreakCredit},
    round::Round,
    rules_common::StorageResult,
    seasons::Season,
};

mod insights;
mod quality;
#[cfg(test)]
mod quality_tests;
use insights::{Insights, Totals};

const PAGE_SIZE: usize = 10;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RoundResult {
    Completed,
    GoalReached,
    Failed,
    Restarted,
    Abandoned,
    Stopped,
    Unverified,
}

impl RoundResult {
    fn is_sample(self) -> bool {
        !matches!(self, Self::Stopped | Self::Unverified)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundTarget {
    category: String,
    name: String,
    received: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unverified: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct RoundGoal {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owned: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_wear: Option<String>,
    total: u32,
    remaining: Option<u32>,
    required: Option<bool>,
    required_remaining: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundRecord {
    number: u64,
    // Only the first recorded round after Start owns this marker. Old records
    // predate it; time gaps and reconnects alone do not prove a run boundary.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    starts_run: bool,
    mode: String,
    map: Option<String>,
    started_at_ms: u64,
    elapsed_ms: u64,
    pub(crate) result: RoundResult,
    reason: Option<String>,
    storage: Option<StorageResult>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    kept_unverified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    streak: Option<StreakCredit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quality: Option<quality::Evidence>,
    groups: Vec<RoundGoal>,
    targets: Vec<RoundTarget>,
    removed: u64,
    copied: u64,
    // Original v1 records did not distinguish strict goals from preferences.
    #[serde(skip_serializing_if = "Option::is_none")]
    requirements: Option<BTreeMap<String, u32>>,
    #[serde(default, skip_deserializing)]
    missing_groups: Option<usize>,
    #[serde(default, skip_deserializing)]
    missing_label: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct DropCount {
    hit_rounds: u64,
    sample_rounds: u64,
    received: u64,
}

impl DropCount {
    fn add(&mut self, received: u64) {
        self.sample_rounds += 1;
        self.hit_rounds += u64::from(received != 0);
        self.received += received;
    }
}

#[derive(Clone, Debug, Serialize)]
struct TargetRate {
    category: String,
    name: String,
    #[serde(flatten)]
    count: DropCount,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageRate {
    qualified_rounds: u64,
    verified_rounds: u64,
}

#[derive(Clone, Debug, Default)]
struct Rollup {
    ranking: std::sync::OnceLock<Option<quality::Ranking>>,
    totals: Totals,
    storage_rate: StorageRate,
    retained_rounds: u64,
    retained_pending_rounds: u64,
    by_target: BTreeMap<(String, String), DropCount>,
}

impl Rollup {
    fn record(&mut self, round: &mut RoundRecord, index: usize) {
        self.ranking.take();
        self.totals.push(round, index);
        if round.result == RoundResult::Completed {
            if let Some(storage) = round.storage {
                self.storage_rate.verified_rounds += 1;
                self.storage_rate.qualified_rounds +=
                    u64::from(storage == StorageResult::Qualified);
                self.retained_rounds += u64::from(storage != StorageResult::Discarded);
            } else if round.kept_unverified {
                self.retained_rounds += 1;
                self.retained_pending_rounds += 1;
            }
        }
        if round.result.is_sample() && !round.targets.is_empty() {
            for item in &round.targets {
                if item.unverified {
                    continue;
                }
                self.by_target
                    .entry((item.category.clone(), item.name.clone()))
                    .or_default()
                    .add(u64::from(item.received));
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
struct History {
    // In-memory only. A delayed monitor update cannot cross an explicit reset.
    generation: u64,
    rounds: Vec<Arc<RoundRecord>>,
    all: Rollup,
    last_run: Option<(usize, Rollup)>,
}

impl History {
    fn push(&mut self, mut round: RoundRecord) {
        let index = self.rounds.len();
        self.all.record(&mut round, index);
        if round.starts_run {
            self.last_run = Some((index, Rollup::default()));
        }
        if let Some((start, recent)) = &mut self.last_run {
            recent.record(&mut round, index - *start);
        }
        self.rounds.push(Arc::new(round));
    }
}

#[derive(Clone, Debug, Default)]
pub struct StatisticsSnapshot {
    pub elapsed_ms: Option<u64>,
    pub round_elapsed_ms: Option<u64>,
    round_limit: u16,
    awaiting_first_record: bool,
    active_round: Option<u64>,
    history: Arc<History>,
    draft: Option<Arc<RoundRecord>>,
}

#[derive(Deserialize, Serialize)]
struct Archive<T> {
    version: u32,
    rounds: Vec<T>,
    unfinished: Option<T>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatisticsPage {
    latest_run_start: Option<u64>,
    latest_only: bool,
    elapsed_ms: Option<u64>,
    round_limit: u16,
    active_round: Option<u64>,
    completed_rounds: u64,
    average_round_ms: Option<u64>,
    restarted_rounds: u64,
    failed_rounds: u64,
    storage_rate: StorageRate,
    retained_rounds: u64,
    retained_pending_rounds: u64,
    insights: Insights,
    comparison: Option<quality::Comparison>,
    targets: Vec<TargetRate>,
    total_rounds: usize,
    offset: usize,
    rounds: Vec<RoundRecord>,
}

impl StatisticsSnapshot {
    /// Use the settled record, never the next round's plan or a draft.
    pub fn latest_required_save(&self) -> Option<(&str, Option<&str>, u64)> {
        let saved = self.history.rounds.last()?;
        (saved.result == RoundResult::Completed
            && saved.storage == Some(StorageResult::Qualified)
            && saved.groups.iter().any(|goal| goal.required == Some(true)))
        .then_some((&saved.mode, saved.map.as_deref(), saved.elapsed_ms))
    }

    pub fn generation(&self) -> u64 {
        self.history.generation
    }

    pub fn cleared(&self) -> Self {
        Self {
            history: Arc::new(History {
                generation: self.generation().wrapping_add(1),
                ..History::default()
            }),
            ..Self::default()
        }
    }

    pub fn from_archive(bytes: &[u8]) -> anyhow::Result<Self> {
        let archive: Archive<RoundRecord> = serde_json::from_slice(bytes)?;
        anyhow::ensure!(archive.version == 1, "未知的统计记录版本");
        let mut history = History::default();
        for round in archive.rounds.into_iter().chain(archive.unfinished) {
            history.push(round);
        }
        Ok(Self {
            history: Arc::new(history),
            ..Self::default()
        })
    }

    pub fn archive_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&Archive {
            version: 1,
            rounds: self.history.rounds.iter().map(Arc::as_ref).collect(),
            unfinished: self.draft.as_deref(),
        })
    }

    pub fn same_archive(&self, other: &Self) -> bool {
        (Arc::ptr_eq(&self.history, &other.history)
            || self.history.rounds.is_empty() && other.history.rounds.is_empty())
            && match (&self.draft, &other.draft) {
                (None, None) => true,
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                _ => false,
            }
    }

    pub fn offline_history(&self) -> Self {
        let mut history = Arc::clone(&self.history);
        if let Some(draft) = &self.draft {
            Arc::make_mut(&mut history).push((**draft).clone());
        }
        Self {
            history,
            ..Self::default()
        }
    }

    pub fn page(&self, offset: usize) -> StatisticsPage {
        self.scoped_page(offset, false)
    }

    pub fn scoped_page(&self, offset: usize, latest_only: bool) -> StatisticsPage {
        self.comparison_page(offset, latest_only, 0)
    }

    pub fn comparison_page(
        &self,
        offset: usize,
        latest_only: bool,
        compare_offset: usize,
    ) -> StatisticsPage {
        // Start changes the live scope immediately. Only a finished round
        // writes the boundary to history, so the archive itself stays intact.
        let pending = self
            .awaiting_first_record
            .then(|| (self.history.rounds.len(), Rollup::default()));
        let latest = pending.as_ref().or(self.history.last_run.as_ref());
        let scope = latest.filter(|_| latest_only);
        let (rounds, history) = match scope {
            Some((start, summary)) => (&self.history.rounds[*start..], summary),
            None => (&self.history.rounds[..], &self.history.all),
        };
        let total_rounds = rounds.len();
        let last_page = total_rounds.saturating_sub(1) / PAGE_SIZE * PAGE_SIZE;
        let offset = offset.min(last_page);
        let completed = history.totals.result(RoundResult::Completed);
        StatisticsPage {
            latest_run_start: latest.map(|(index, _)| {
                self.history
                    .rounds
                    .get(*index)
                    .map_or(*index as u64 + 1, |row| row.number)
            }),
            latest_only: scope.is_some(),
            elapsed_ms: self.elapsed_ms,
            round_limit: self.round_limit,
            active_round: self.active_round,
            completed_rounds: completed.count,
            average_round_ms: completed.elapsed_ms.checked_div(completed.count),
            restarted_rounds: history.totals.result(RoundResult::Restarted).count,
            failed_rounds: history.totals.result(RoundResult::Failed).count,
            storage_rate: history.storage_rate.clone(),
            retained_rounds: history.retained_rounds,
            retained_pending_rounds: history.retained_pending_rounds,
            comparison: history
                .ranking
                .get_or_init(|| quality::Ranking::new(rounds))
                .as_ref()
                .map(|ranking| ranking.page(rounds, compare_offset)),
            insights: history.totals.insights(rounds, &history.storage_rate),
            targets: history
                .by_target
                .iter()
                .map(|((category, name), count)| TargetRate {
                    category: category.clone(),
                    name: name.clone(),
                    count: count.clone(),
                })
                .collect(),
            total_rounds,
            offset,
            rounds: rounds
                .iter()
                .rev()
                .skip(offset)
                .take(PAGE_SIZE)
                .map(|entry| entry.as_ref().clone())
                .collect(),
        }
    }
}

#[derive(Default)]
pub(crate) struct RunStatistics {
    started: bool,
    first_index: usize,
    since: Option<u64>,
    elapsed: u64,
    last_ledger_round: u64,
    current: Option<ActiveRound>,
    history: Arc<History>,
    draft: Option<Arc<RoundRecord>>,
}

struct ActiveRound {
    number: u64,
    starts_run: bool,
    joined_late: bool,
    started_ms: u64,
    started_at_ms: u64,
    watchdog_restart: bool,
    manual_menu: bool,
    manual_return: bool,
    mode: &'static str,
    map: Option<String>,
}

impl RunStatistics {
    pub(crate) fn start(&mut self, round: &Round, now: u64) {
        *self = Self {
            started: true,
            first_index: self.history.rounds.len(),
            since: Some(now),
            last_ledger_round: round.goals.round(),
            history: Arc::clone(&self.history),
            ..Self::default()
        };
    }

    pub(crate) fn restore(&mut self, archive: &StatisticsSnapshot) {
        self.history = Arc::clone(&archive.history);
    }

    pub(crate) fn elapsed(&self, now: u64) -> u64 {
        self.elapsed + self.since.map_or(0, |since| now.saturating_sub(since))
    }

    pub(crate) fn pause(&mut self, now: u64) {
        self.elapsed = self.elapsed(now);
        self.since = None;
    }

    pub(crate) fn resume(&mut self, now: u64) {
        self.since.get_or_insert(now);
    }

    pub(crate) fn observe(&mut self, round: &Round, previous: &GoalLedger, now: u64) {
        let new_round = round.goals.round() != self.last_ledger_round;
        // A confirmed in-game screen without a team entry at Start belongs to
        // a partial run. Track its duration, never grant it an entry or a quota.
        let joined_late = !new_round
            && self.current.is_none()
            && self.history.rounds.len() == self.first_index
            && round.joined_in_progress();
        if new_round || joined_late {
            self.finish(
                round,
                previous,
                now,
                RoundResult::Unverified,
                Some("新一轮开始前未核实上一轮结算"),
            );
            self.last_ledger_round = round.goals.round();
            self.current = Some(ActiveRound {
                number: self.history.rounds.len() as u64 + 1,
                starts_run: self.history.rounds.len() == self.first_index,
                joined_late,
                started_ms: self.elapsed(now),
                started_at_ms: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |stamp| stamp.as_millis() as u64),
                watchdog_restart: false,
                manual_menu: false,
                manual_return: false,
                mode: mode(round),
                map: round.config.run_map().map(str::to_owned),
            });
        }
        let Some(active) = self.current.as_mut() else {
            return;
        };
        active.watchdog_restart |= round.restarting_round_on_stall();
        // Screen evidence can suggest a manual exit, never prove who clicked.
        // This classification affects reporting only, not storage or goal decisions.
        if round.common.escape_requested {
            active.manual_menu = false;
        } else if let Some(page) = round.engine.current_page() {
            match page {
                PageId::Escape => active.manual_menu = true,
                PageId::ExplorationResult if active.manual_menu => {
                    active.manual_return = true;
                    active.manual_menu = false;
                }
                PageId::Loading | PageId::Confirmation | PageId::NetworkDialog => {}
                _ => active.manual_menu = false,
            }
        }
        let chapter_changed =
            active.mode != mode(round) || active.map.as_deref() != round.config.run_map();
        active.mode = mode(round);
        if chapter_changed {
            active.map = round.config.run_map().map(str::to_owned);
        }
        let (result, reason) = match round.entry.round_outcome() {
            _ if active.joined_late
                && matches!(
                    round.engine.current_page(),
                    Some(
                        PageId::Formation
                            | PageId::Home
                            | PageId::HomeAlternate
                            | PageId::CodexSlot
                            | PageId::CodexSystem
                            | PageId::SeasonList
                    )
                ) =>
            {
                (
                    RoundResult::Unverified,
                    Some("中途接手，未核实完整对局，不计连续轮数"),
                )
            }
            Some(RoundOutcome::Completed) => (RoundResult::Completed, None),
            Some(RoundOutcome::Failed) => (RoundResult::Failed, Some("游戏结算判为失败")),
            Some(RoundOutcome::Abandoned) if active.watchdog_restart => {
                (RoundResult::Restarted, Some("卡点恢复重开"))
            }
            Some(RoundOutcome::Abandoned) => (
                RoundResult::Abandoned,
                sugar_core::strategy::pending_exit_reason(round)
                    .or(Some("主动撤离（具体原因未记录）")),
            ),
            Some(RoundOutcome::Unverified) if round.common.escape_requested => {
                (RoundResult::Unverified, Some("请求撤离，结果未核实"))
            }
            Some(RoundOutcome::Unverified)
                if active.manual_return
                    && !active.watchdog_restart
                    && !round.common.flow.cleared =>
            {
                (RoundResult::Abandoned, Some("手动撤离（画面推定）"))
            }
            Some(RoundOutcome::Unverified) => (RoundResult::Unverified, Some("结算或留档未核实")),
            None if round.entry.stop == Some(sugar_core::entry::EntryStop::GoalsCollected) => {
                (RoundResult::GoalReached, Some("配置的目标已达成"))
            }
            None => {
                if self.draft.is_none() || chapter_changed || &round.goals != previous {
                    let elapsed = self.elapsed(now);
                    let active = self.current.as_ref().expect("active round");
                    let mut draft = Self::record(
                        active,
                        round,
                        &round.goals,
                        elapsed,
                        RoundResult::Unverified,
                        Some("上次运行结束前，本轮结算未核实"),
                    );
                    draft.storage = None;
                    self.draft = Some(Arc::new(draft));
                }
                return;
            }
        };
        self.finish(round, &round.goals, now, result, reason);
    }

    pub(crate) fn finish(
        &mut self,
        round: &Round,
        ledger: &GoalLedger,
        now: u64,
        result: RoundResult,
        reason: Option<&'static str>,
    ) {
        let Some(active) = self.current.take() else {
            return;
        };
        self.draft = None;
        let record = Self::record(&active, round, ledger, self.elapsed(now), result, reason);
        Arc::make_mut(&mut self.history).push(record);
    }

    fn record(
        active: &ActiveRound,
        round: &Round,
        ledger: &GoalLedger,
        elapsed: u64,
        result: RoundResult,
        reason: Option<&str>,
    ) -> RoundRecord {
        let mut targets = BTreeMap::new();
        for (kind, goal) in ledger.configured_goals() {
            for name in goal.accepted() {
                targets.insert(
                    (
                        category(kind),
                        goal.display_target(kind, name.as_str()).into_owned(),
                    ),
                    (
                        ledger.target_receipt_count(kind, name),
                        ledger.progress_known(kind),
                    ),
                );
            }
        }
        let confirmed = ledger.confirmed_card_operations();
        let (storage, streak) = if active.joined_late
            || ledger.round() != round.goals.round()
            || result == RoundResult::Restarted
        {
            (None, None)
        } else if let Some(settlement) = round.entry.settlement() {
            (settlement.storage, Some(settlement.streak))
        } else {
            (round.common.flow.storage_result, None)
        };
        // Match the live checklist. A preferred card and a required card can
        // share GoalKind::Card without sharing their quota or their name.
        let rows = ledger.progress_rows();
        let requirements = (result == RoundResult::Completed && storage.is_some())
            .then(|| insights::requirements(&rows))
            .flatten();
        let groups = rows
            .into_iter()
            .map(|row| RoundGoal {
                category: Some(row.category().to_owned()),
                label: row.label,
                owned: row.owned,
                pending_wear: match row.kind {
                    GoalKind::Gear(slot) => ledger
                        .pending_gear_assignment(slot)
                        .zip(ledger.item(row.kind))
                        .map(|(name, goal)| {
                            goal.display_target(row.kind, name.as_str()).into_owned()
                        }),
                    _ => None,
                },
                total: row.total,
                remaining: row.remaining,
                required: Some(row.required),
                required_remaining: row
                    .remaining
                    .map(|left| if row.required { left } else { 0 }),
            })
            .collect();
        RoundRecord {
            number: active.number,
            starts_run: active.starts_run,
            mode: active.mode.to_owned(),
            map: active.map.clone(),
            started_at_ms: active.started_at_ms,
            elapsed_ms: elapsed.saturating_sub(active.started_ms),
            result,
            reason: reason.map(str::to_owned),
            storage,
            kept_unverified: result == RoundResult::Completed
                && !active.joined_late
                && ledger.round() == round.goals.round()
                && storage.is_none()
                && round.common.flow.storage_confirmed,
            streak,
            quality: storage
                .filter(|_| result == RoundResult::Completed)
                .map(|result| quality::Evidence::capture(round, ledger, result)),
            groups,
            targets: targets
                .into_iter()
                .map(|((category, name), (received, known))| RoundTarget {
                    category: category.to_owned(),
                    name,
                    received,
                    unverified: active.joined_late || (!known && received == 0),
                })
                .collect(),
            removed: confirmed.remove,
            copied: confirmed.copy,
            requirements,
            missing_groups: None,
            missing_label: None,
        }
    }

    pub(crate) fn snapshot(&self, now: u64, round_limit: u16) -> StatisticsSnapshot {
        let elapsed_ms = self.started.then(|| self.elapsed(now));
        // Keep the last settled duration until the next entry, never across runs.
        let round_elapsed_ms = elapsed_ms.and_then(|elapsed| match &self.current {
            Some(active) => Some(elapsed.saturating_sub(active.started_ms)),
            None => self.history.rounds[self.first_index..]
                .last()
                .filter(|r| r.result != RoundResult::Restarted)
                .map(|r| r.elapsed_ms),
        });
        StatisticsSnapshot {
            elapsed_ms,
            round_elapsed_ms,
            round_limit,
            awaiting_first_record: self.started && self.first_index == self.history.rounds.len(),
            active_round: self.current.as_ref().map(|round| round.number),
            history: Arc::clone(&self.history),
            draft: self.draft.clone(),
        }
    }
}

fn mode(round: &Round) -> &'static str {
    match (round.config.entry.chapter, round.config.run_season()) {
        (Chapter::Zero, Season::Unspecified) => "零式",
        (Chapter::Zero, Season::S1) => "零式 · S1",
        (Chapter::Zero, Season::S3) => "零式 · S3",
        (Chapter::Zero, Season::S4) => "零式 · S4",
        (Chapter::Zero, Season::S5) => "零式 · S5",
        (_, Season::Unspecified) => "当前赛季",
        (_, Season::S1) => "S1",
        (_, Season::S3) => "S3",
        (_, Season::S4) => "S4",
        (_, Season::S5) => "S5",
    }
}

fn category(kind: GoalKind) -> &'static str {
    match kind {
        GoalKind::Gear(_) => "装备",
        GoalKind::Engraving => "装备刻印",
        GoalKind::Card => "卡牌",
        GoalKind::Memory => "记忆",
        GoalKind::Mask => "面具",
        GoalKind::MaskEngraving => "面具刻印",
        GoalKind::Desire => "欲望卡",
        GoalKind::Taboo => "禁忌卡",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sugar_core::{
        ActionTag, DeliveryReport, EngineConfig, EngineEvent, EngineStep, EventQuotas,
        FrameSnapshot, GoalActor, GoalConfig, GoalFact, GoalReceipt, GoalSection, GoalTarget,
        PageId,
        entry::TeamMode,
        round::{RoundConfig, RoundObservation},
        route_map::FloorProgress,
        rules_common::{CheckpointObservation, ResultOutcome},
    };

    #[test]
    fn a_new_codex_slot_never_relabels_the_previous_archived_save() {
        use sugar_core::codex_entry::{CodexDetails, CodexMap, CodexTarget, StorageClass};
        let mut config = RoundConfig::default();
        config.entry.enabled = true;
        config.entry.chapter = Chapter::Zero;
        config.entry.track_full_flow = true;
        config.entry.requires_storage = true;
        config.entry.qualified_saves = 2;
        config.codex.zero_chapter = true;
        config.codex.target = CodexTarget::Remembered { element: None };
        config.codex.maps = ["原图", "下一张图"]
            .map(|name| CodexMap {
                name: name.to_owned(),
                fixed_element: None,
            })
            .to_vec();
        config.entered_codex = Some(CodexDetails {
            map: Some(1),
            element: Some(3),
        });
        let mut game = Round::new(
            EngineConfig::default(),
            config,
            GoalLedger::new(GoalConfig {
                actor: GoalActor::Middle,
                section: GoalSection::FullFlow,
                opening_chapter: false,
                linked_s3: false,
                targets: vec![GoalTarget::collection(
                    GoalKind::Card,
                    "梦之边境",
                    vec!["梦之边境".into()],
                    1,
                    true,
                )],
                quotas: EventQuotas::default(),
            }),
            0,
        );
        let mut stats = RunStatistics::default();
        stats.start(&game, 0);
        let mut view = RoundObservation::default();
        view.entry.mode = Some(TeamMode::Normal);
        view.entry.team_storage = Some(true);
        view.route.floor = Some(FloorProgress::BeforeFinalBoss);
        view.common.checkpoint = CheckpointObservation::Reached(4);
        view.common.result = ResultOutcome::Normal;
        view.common.storage.removable = [Some(true), Some(false), Some(false)];
        for candidate in &mut view.codex.candidates {
            candidate.storage = StorageClass::Ordinary;
        }
        view.codex.selected_slot = Some(1);
        view.codex.slot_empty = Some(false);
        view.codex.slot_enter_ready = Some(true);
        view.codex.slot_details = CodexDetails {
            map: Some(2),
            element: Some(0),
        };
        let mut sequence = 0;
        for (page, expected) in [
            (PageId::Formation, Some(ActionTag::TeamEnter)),
            (PageId::Battle, None),
            (PageId::CheckpointNotice, Some(ActionTag::CheckpointConfirm)),
            (
                PageId::ExplorationResult,
                Some(ActionTag::ExplorationResultContinue),
            ),
            (PageId::StorageList, Some(ActionTag::StorageContinue)),
            (PageId::CodexReward, Some(ActionTag::CodexRewardSelect)),
            (PageId::CodexReward, Some(ActionTag::CodexFreeClaim)),
            (PageId::CodexSystem, Some(ActionTag::CodexOpen)),
            (PageId::CodexSlot, Some(ActionTag::CodexEnter)),
            (PageId::Formation, Some(ActionTag::TeamEnter)),
        ] {
            for i in 0..10 {
                sequence += 1;
                let now = sequence * 600;
                let previous = game.goals.clone();
                let step = game.on_frame(now, FrameSnapshot::known(sequence, page), &view);
                stats.observe(&game, &previous, now);
                if let EngineStep::Act(intent) = step.engine {
                    assert_eq!(Some(intent.action), expected);
                    game.control(
                        now + 1,
                        EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                    );
                    break;
                }
                if expected.is_none() && i == 1 {
                    break;
                }
                assert!(
                    i < 9,
                    "{page:?} expected {expected:?}, got {:?}",
                    step.engine
                );
            }
            if page == PageId::CodexSystem {
                assert_eq!(game.qualified_saves(), 1);
                assert_eq!(stats.history.rounds.len(), 1);
            }
            if page == PageId::Battle {
                assert!(
                    game.goals
                        .receive(GoalReceipt {
                            id: "card".into(),
                            actor: Some(GoalActor::Middle),
                            confirmed: true,
                            fact: GoalFact::Card("梦之边境".into()),
                        })
                        .unwrap()
                );
            }
            if expected == Some(ActionTag::CodexRewardSelect) {
                view.codex.candidates[1].highlighted = Some(true);
            }
        }
        assert_eq!(game.config.run_map(), Some("下一张图"));
        assert_eq!(game.qualified_saves(), 1);
        let raw = stats.snapshot(sequence * 600, 0).archive_bytes().unwrap();
        let history = StatisticsSnapshot::from_archive(&raw).unwrap().page(0);
        assert_eq!(history.storage_rate.qualified_rounds, 1);
        assert_eq!(history.total_rounds, 1);
        assert_eq!(history.rounds[0].mode, "零式 · S3");
        assert_eq!(history.rounds[0].map.as_deref(), Some("原图"));
        assert_eq!(history.rounds[0].targets[0].received, 1);
    }

    #[test]
    fn replay_counts_only_qualified_archives_as_drops_and_preserves_target_receipts() {
        let mut config = RoundConfig::default();
        config.entry.enabled = true;
        config.entry.track_full_flow = true;
        config.entry.requires_storage = true;
        config.entry.continue_after_goal = true;
        config.season.season = Season::S5;
        let mut replay = Round::new(
            EngineConfig::default(),
            config,
            GoalLedger::new(GoalConfig {
                actor: GoalActor::Middle,
                section: GoalSection::FullFlow,
                opening_chapter: false,
                linked_s3: false,
                targets: vec![GoalTarget::collection(
                    GoalKind::Card,
                    "梦之边境",
                    vec!["梦之边境".into()],
                    2,
                    true,
                )],
                quotas: EventQuotas::default(),
            }),
            0,
        );
        let mut stats = RunStatistics::default();
        stats.start(&replay, 0);
        let mut sequence = 0;
        let mut now = 0;
        for attempt in 0..4 {
            replay.config.common.save_cleared_runs = attempt != 2;
            let mut view = RoundObservation::default();
            view.entry.mode = Some(TeamMode::Normal);
            view.entry.team_storage = Some(true);
            view.route.floor = Some(FloorProgress::BeforeFinalBoss);
            view.common.checkpoint = CheckpointObservation::Reached(4);
            view.common.result = ResultOutcome::Normal;
            view.common.storage.removable = [Some(attempt != 2), Some(false), Some(false)];
            let pages = [
                (PageId::Formation, Some(ActionTag::TeamEnter)),
                (PageId::Battle, None),
                (PageId::CheckpointNotice, Some(ActionTag::CheckpointConfirm)),
                (
                    PageId::ExplorationResult,
                    Some(ActionTag::ExplorationResultContinue),
                ),
                (PageId::StorageList, Some(ActionTag::StorageContinue)),
                (PageId::Formation, None),
            ];
            let pages = if attempt == 3 {
                &pages[..2]
            } else {
                &pages[..]
            };
            for &(page, expected) in pages {
                view.entry.mode = expected
                    .filter(|action| *action == ActionTag::TeamEnter)
                    .map(|_| TeamMode::Normal);
                for index in 0..8 {
                    sequence += 1;
                    now += 600;
                    let previous = replay.goals.clone();
                    let step = replay.on_frame(now, FrameSnapshot::known(sequence, page), &view);
                    stats.observe(&replay, &previous, now);
                    if let Some(expected) = expected {
                        if let EngineStep::Act(intent) = step.engine {
                            assert_eq!(intent.action, expected);
                            replay.control(
                                now + 1,
                                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                            );
                            break;
                        }
                        assert!(
                            index < 7,
                            "round {attempt} missing {expected:?}: {:?}",
                            step.engine
                        );
                    } else if index == 1 {
                        break;
                    }
                }
                if page == PageId::Battle && matches!(attempt, 0 | 3) {
                    let previous = replay.goals.clone();
                    for (id, fact) in [
                        ("card-1", GoalFact::Card("梦之边境".into())),
                        ("card-1", GoalFact::Card("梦之边境".into())),
                        ("card-2", GoalFact::Card("梦之边境".into())),
                        ("removed", GoalFact::Remove(1)),
                        ("removed", GoalFact::Remove(1)),
                        ("copied", GoalFact::Copy(1)),
                        ("copy-quota-only", GoalFact::CopyQuota),
                    ] {
                        replay
                            .goals
                            .receive(GoalReceipt {
                                id: id.into(),
                                confirmed: true,
                                actor: Some(GoalActor::Middle),
                                fact,
                            })
                            .unwrap();
                    }
                    stats.observe(&replay, &previous, now);
                }
            }
        }
        let snapshot = stats.snapshot(now, 0);
        let restored =
            StatisticsSnapshot::from_archive(&snapshot.archive_bytes().unwrap()).unwrap();
        let archive = restored.page(0);
        assert_eq!(archive.active_round, None);
        assert_eq!(archive.total_rounds, 4);
        assert_eq!(archive.rounds[0].result, RoundResult::Unverified);
        assert_eq!(archive.rounds[0].groups[0].remaining, Some(0));
        assert_eq!(archive.rounds[0].targets[0].received, 2);
        assert_eq!(archive.rounds[0].removed, 1);
        assert_eq!(archive.rounds[0].copied, 1);
        assert_eq!(archive.rounds[0].storage, None);
        assert_eq!(archive.storage_rate.verified_rounds, 3);
        assert_eq!(archive.storage_rate.qualified_rounds, 1);
        let restored_view = serde_json::to_value(&archive).unwrap();
        // The fourth round has the same two receipts but no verified save.
        assert_eq!(restored_view["comparison"]["best"]["number"], 1);
        assert_eq!(restored_view["comparison"]["count"], 1);
        let insights = &restored_view["insights"];
        assert_eq!(insights["assessedRounds"], 3);
        assert_eq!(insights["nearMissRounds"], 2);
        assert_eq!(insights["bottlenecks"][0]["sampleRounds"], 3);
        assert_eq!(insights["bottlenecks"][0]["missingRounds"], 2);
        assert_eq!(insights["bottlenecks"][0]["lastRound"], 3);
        assert_eq!(insights["recent"][0]["missingGroups"], 0);
        assert_eq!(insights["recent"][1]["missingLabel"], "卡牌 · 梦之边境 ×2");
        assert_eq!(insights["recent"][2]["missingGroups"], 1);
        assert!(insights["recent"][3]["missingGroups"].is_null());
        assert_eq!(
            restored_view["rounds"][1]["groups"][0]["requiredRemaining"],
            2
        );
        assert_eq!(restored_view["rounds"][1]["groups"][0]["required"], true);
        let mut new_session = RunStatistics::default();
        new_session.restore(&restored);
        new_session.start(&replay, now);
        assert_eq!(new_session.snapshot(now, 0).page(0).total_rounds, 4);

        stats.finish(
            &replay,
            &replay.goals,
            now,
            RoundResult::Stopped,
            Some("运行已停止"),
        );
        let page = stats.snapshot(now, 0).page(0);
        assert_eq!(page.completed_rounds, 3);
        assert_eq!(page.total_rounds, 4);
        assert_eq!(page.storage_rate.verified_rounds, 3);
        assert_eq!(page.storage_rate.qualified_rounds, 1);
        assert_eq!(page.targets[0].count.received, 2);
        assert_eq!(page.rounds[0].result, RoundResult::Stopped);
        assert_eq!(page.rounds[0].targets[0].received, 2);
        assert_eq!(page.rounds[0].storage, None);
        assert_eq!(page.rounds[1].storage, Some(StorageResult::Discarded));
        assert_eq!(page.rounds[2].storage, Some(StorageResult::Kept));
        assert_eq!(page.rounds[3].storage, Some(StorageResult::Qualified));
        assert_eq!(page.rounds[3].mode, "S5");
        assert_eq!(page.rounds[3].groups[0].remaining, Some(0));
        assert_eq!(page.rounds[3].removed, 1);
    }

    #[test]
    fn pause_freezes_elapsed_time() {
        let mut stats = RunStatistics::default();
        stats.resume(20);
        stats.pause(120);
        assert_eq!(stats.elapsed(10_000), 100);
        stats.resume(10_000);
        assert_eq!(stats.elapsed(10_100), 200);
    }

    #[test]
    fn cleared_history_reconnects_and_starts_with_round_one() {
        let mut run = ExitReplay::connected(RoundConfig::default(), vec![], GoalSection::FullFlow);
        let empty = run.stats.snapshot(0, 0).cleared();
        run.stats.restore(&empty);
        run.stats.start(&run.round, 0);
        run.enter();
        for _ in 0..3 {
            run.frame(PageId::Battle, &RoundObservation::default());
        }
        run.stats.finish(
            &run.round,
            &run.round.goals,
            8000,
            RoundResult::Stopped,
            None,
        );
        let next = run.stats.snapshot(8000, 0);
        assert_eq!(next.generation(), empty.generation());
        assert_eq!(next.page(0).rounds[0].number, 1);
    }

    #[test]
    fn run_and_round_clocks_share_statistics_pause_stop_and_restart() {
        let mut run = ExitReplay::connected(RoundConfig::default(), vec![], GoalSection::FullFlow);
        assert_eq!(RunStatistics::default().snapshot(500, 0).elapsed_ms, None);
        assert_eq!(run.stats.snapshot(500, 0).round_elapsed_ms, None);
        run.enter();
        for _ in 0..3 {
            run.frame(PageId::Battle, &RoundObservation::default());
        }
        let stats = &mut run.stats;
        stats.pause(10_000);
        let paused = stats.snapshot(30_000, 0);
        assert_eq!(paused.elapsed_ms, Some(10_000));
        let active = paused.round_elapsed_ms.unwrap();
        assert!(active > 0 && active < 10_000);
        stats.resume(30_000);
        stats.finish(
            &run.round,
            &run.round.goals,
            32_000,
            RoundResult::Stopped,
            None,
        );
        stats.pause(32_000);
        let stopped = stats.snapshot(60_000, 0);
        assert_eq!(stopped.elapsed_ms, Some(12_000));
        assert_eq!(stopped.round_elapsed_ms, Some(active + 2_000));
        assert_eq!(
            stopped.round_elapsed_ms,
            Some(stopped.page(0).rounds[0].elapsed_ms)
        );
        stats.start(&run.round, 65_000);
        let next = stats.snapshot(65_000, 0);
        assert_eq!(next.elapsed_ms, Some(0));
        assert_eq!(next.round_elapsed_ms, None);
    }

    struct ExitReplay {
        round: Round,
        stats: RunStatistics,
        sequence: u64,
    }

    #[test]
    fn equipment_history_preserves_both_receipts_but_shows_only_the_last_wear() {
        use sugar_core::{GearChoice, GearQuality, GearSlot};
        let names = ["拷问工具箱", "强缚锁链"];
        let slot = GearSlot::Armor;
        let target = GoalTarget::gear_priorities(
            slot,
            true,
            names
                .map(|name| GearChoice {
                    name: name.into(),
                    display_name: name.into(),
                    quality: Some(GearQuality::Legendary),
                })
                .to_vec(),
        )
        .unwrap();
        let mut replay = ExitReplay::start(RoundConfig::default(), target);
        for _ in 0..3 {
            replay.frame(PageId::Battle, &RoundObservation::default());
        }
        for name in names.into_iter().rev() {
            replay
                .round
                .goals
                .receive(GoalReceipt {
                    id: name.into(),
                    actor: Some(GoalActor::Middle),
                    confirmed: true,
                    fact: GoalFact::WornEquipment {
                        slot,
                        name: name.into(),
                        quality: Some(GearQuality::Legendary),
                        unknown: false,
                    },
                })
                .unwrap();
        }
        replay.stats.finish(
            &replay.round,
            &replay.round.goals,
            10000,
            RoundResult::Completed,
            None,
        );
        let entry = &replay.stats.history.rounds[0];
        assert_eq!(entry.targets.len(), 2);
        assert!(entry.targets.iter().all(|goal| goal.received == 1));
        let mut row = serde_json::to_value(&entry.groups[0]).unwrap();
        assert_eq!(row["owned"], names[0]);
        assert_eq!(row["remaining"], 0);
        row.as_object_mut().unwrap().remove("owned");
        let old: RoundGoal = serde_json::from_value(row).unwrap();
        assert_eq!(old.remaining, Some(0));
    }

    #[test]
    fn pending_gear_history_names_only_the_unverified_attempt_and_keeps_receipt_counts() {
        use sugar_core::{
            GearChoice, GearQuality, GearSlot, GoalStatus,
            reward_equipment::{GearEvidence, GearIdentity},
        };
        let choices = [
            ("凝结的光辉残片", "凝聚的辉光残片"),
            ("乱世之触", "乱世之触"),
            ("混沌之识", "混沌之识"),
        ];
        let slot = GearSlot::Weapon;
        let target = GoalTarget::gear_priorities(
            slot,
            true,
            choices
                .map(|(id, label)| GearChoice {
                    name: id.into(),
                    display_name: label.to_owned(),
                    quality: Some(GearQuality::Legendary),
                })
                .to_vec(),
        )
        .unwrap();
        let mut config = RoundConfig::default();
        config.equipment.enabled = true;
        config.equipment.actor = GoalActor::Middle;
        config.recipient.enabled = true;
        config.recipient.actor = GoalActor::Middle;
        let mut replay = ExitReplay::start(config, target);
        for _ in 0..3 {
            replay.frame(PageId::Battle, &RoundObservation::default());
        }
        replay
            .round
            .goals
            .receive(GoalReceipt {
                id: "first".into(),
                actor: Some(GoalActor::Middle),
                confirmed: true,
                fact: GoalFact::WornEquipment {
                    slot,
                    name: choices[1].0.into(),
                    quality: Some(GearQuality::Legendary),
                    unknown: false,
                },
            })
            .unwrap();
        let mut current = RoundObservation::default();
        current.equipment.recipient = GearEvidence {
            identity: GearIdentity::Known,
            name: Some(choices[0].0.into()),
            slot: Some(slot),
            quality: Some(GearQuality::Legendary),
            ..Default::default()
        };
        replay.send(PageId::EquipmentRecipient, &current, ActionTag::SelectCard);
        current.recipient.selected[1] = Some(true);
        current.recipient.free_ready = Some(true);
        replay.send(
            PageId::EquipmentRecipient,
            &current,
            ActionTag::FreeRewardConfirm,
        );
        assert_eq!(replay.round.goals.status(), GoalStatus::Unverified);
        replay.stats.finish(
            &replay.round,
            &replay.round.goals,
            10_000,
            RoundResult::Completed,
            None,
        );
        let snapshot = replay.stats.snapshot(10_000, 0);
        let restored =
            StatisticsSnapshot::from_archive(&snapshot.archive_bytes().unwrap()).unwrap();
        let page = restored.page(0);
        let entry = &page.rounds[0];
        assert_eq!(entry.groups[0].remaining, None);
        assert_eq!(entry.groups[0].pending_wear.as_deref(), Some(choices[0].1));
        assert_eq!(
            entry
                .targets
                .iter()
                .filter(|goal| goal.received > 0)
                .count(),
            1
        );
        assert!(
            entry
                .targets
                .iter()
                .any(|goal| goal.name == choices[1].1 && goal.received == 1)
        );
        assert_eq!(page.targets.len(), 1);
        assert_eq!(page.storage_rate.qualified_rounds, 0);
    }

    impl ExitReplay {
        fn start(config: RoundConfig, target: GoalTarget) -> Self {
            Self::with_section(config, target, GoalSection::FullFlow)
        }

        fn with_section(config: RoundConfig, target: GoalTarget, section: GoalSection) -> Self {
            let mut replay = Self::connected(config, vec![target], section);
            replay.enter();
            replay
        }

        fn connected(
            mut config: RoundConfig,
            targets: Vec<GoalTarget>,
            section: GoalSection,
        ) -> Self {
            config.entry.enabled = true;
            config.entry.track_full_flow = true;
            config.entry.continue_after_goal = true;
            config.season.farming = true;
            config.routes.map.farming = true;
            config.routes.safety.enabled = true;
            let mut replay = Self {
                round: Round::new(
                    EngineConfig::default(),
                    config,
                    GoalLedger::new(GoalConfig {
                        actor: GoalActor::Middle,
                        section,
                        opening_chapter: false,
                        linked_s3: false,
                        targets,
                        quotas: Default::default(),
                    }),
                    0,
                ),
                stats: RunStatistics::default(),
                sequence: 0,
            };
            replay.stats.start(&replay.round, 0);
            replay
        }

        fn enter(&mut self) {
            let mut entry = RoundObservation::default();
            entry.entry.mode = Some(TeamMode::Normal);
            entry.entry.team_storage = Some(true);
            self.send(PageId::Formation, &entry, ActionTag::TeamEnter);
        }

        fn frame(&mut self, page: PageId, view: &RoundObservation) -> EngineStep {
            self.sequence += 1;
            let now = self.sequence * 600;
            let mut frame = FrameSnapshot::known(self.sequence, page);
            if page == PageId::Event {
                frame.subtype = Some(3);
            }
            let previous = self.round.goals.clone();
            let step = self.round.on_frame(now, frame, view);
            self.stats.observe(&self.round, &previous, now);
            step.engine
        }

        fn send(&mut self, page: PageId, view: &RoundObservation, action: ActionTag) {
            self.deliver(page, view, action, DeliveryReport::Sent);
        }

        fn deliver(
            &mut self,
            page: PageId,
            view: &RoundObservation,
            action: ActionTag,
            report: DeliveryReport,
        ) {
            for _ in 0..10 {
                if let EngineStep::Act(intent) = self.frame(page, view) {
                    assert_eq!(intent.action, action, "{page:?}");
                    self.round.control(
                        self.sequence * 600 + 1,
                        EngineEvent::Delivery(intent.attempt, report),
                    );
                    return;
                }
            }
            panic!("missing {action:?} on {page:?}");
        }

        fn returned(mut self, cause: &str) {
            let view = RoundObservation::default();
            self.send(PageId::Escape, &view, ActionTag::EscapeConfirm);
            assert!(self.stats.history.rounds.is_empty());
            for _ in 0..3 {
                self.frame(PageId::Formation, &view);
            }
            let snapshot = self.stats.snapshot(self.sequence * 600, 0);
            let restored =
                StatisticsSnapshot::from_archive(&snapshot.archive_bytes().unwrap()).unwrap();
            let page = restored.page(0);
            assert_eq!(page.total_rounds, 1);
            assert_eq!(page.rounds[0].result, RoundResult::Abandoned);
            assert_eq!(page.rounds[0].reason.as_deref(), Some(cause));
            assert_eq!(
                serde_json::to_value(page).unwrap()["insights"]["earlyExits"][0]["reason"],
                cause
            );
        }
    }

    #[test]
    fn mayor_auto_slot_is_the_actor_archived_in_save_statistics() {
        use sugar_core::entry::{
            CultivationTarget, FormationJob::*, FormationSlot, RegisteredFormation,
        };
        for (jobs, actor, key, manual, registered) in [
            (
                [Mystic, Ranger, Ranger],
                GoalActor::Top,
                "top",
                false,
                false,
            ),
            (
                [Guardian, Ranger, Controller],
                GoalActor::Middle,
                "middle",
                false,
                false,
            ),
            (
                [Guardian, Ranger, Vanguard],
                GoalActor::Bottom,
                "bottom",
                false,
                false,
            ),
            (
                [Guardian, Ranger, Controller],
                GoalActor::Bottom,
                "bottom",
                true,
                false,
            ),
            (
                [Guardian, Ranger, Vanguard],
                GoalActor::Bottom,
                "bottom",
                false,
                true,
            ),
        ] {
            let mut config = RoundConfig::default();
            config.entry.requires_storage = true;
            config.entry.auto_character = CultivationTarget::from_name("海德玛丽");
            config.entry.formation_slot = Some(FormationSlot::Middle);
            if registered {
                config.entry.registered_formation = RegisteredFormation::new(
                    ["九", "海德玛丽", "罗丝薇瑟"].map(CultivationTarget::from_name),
                    config.entry.auto_character.unwrap(),
                );
            }
            config.entry.qualified_saves = 1;
            let target = GoalTarget::collection(
                GoalKind::Card,
                "梦之边境",
                vec!["梦之边境".into()],
                1,
                true,
            );
            let mut replay = ExitReplay::connected(config, vec![target], GoalSection::FullFlow);
            if registered {
                assert_eq!(replay.round.goals.actor(), actor);
            }
            let mut view = RoundObservation::default();
            view.entry.mode = Some(TeamMode::Normal);
            view.entry.team_storage = Some(true);
            replay.send(PageId::SeasonList, &view, ActionTag::SeasonEnter);
            view.entry.jobs = if manual || registered {
                [None; 3]
            } else {
                jobs.map(Some)
            };
            if manual {
                let step = (0..15)
                    .map(|_| replay.frame(PageId::Formation, &view))
                    .find(|step| !matches!(step, EngineStep::Wait(_) | EngineStep::Collected(_)));
                assert!(matches!(
                    step,
                    Some(EngineStep::HoldForUser(
                        sugar_core::PauseReason::FormationPosition
                    ))
                ));
                replay.round.choose_cultivation(actor);
                replay
                    .round
                    .control(replay.sequence * 600 + 1, EngineEvent::Resume);
            }
            replay.send(PageId::Formation, &view, ActionTag::TeamEnter);
            assert_eq!(replay.round.goals.actor(), actor);
            view.route.floor = Some(FloorProgress::BeforeFinalBoss);
            for _ in 0..2 {
                replay.frame(PageId::Battle, &view);
            }
            assert!(
                replay
                    .round
                    .goals
                    .receive(GoalReceipt {
                        id: "award".into(),
                        confirmed: true,
                        actor: Some(actor),
                        fact: GoalFact::Card("梦之边境".into())
                    })
                    .unwrap()
            );
            view.common.checkpoint = CheckpointObservation::Reached(4);
            replay.send(
                PageId::CheckpointNotice,
                &view,
                ActionTag::CheckpointConfirm,
            );
            view.common.result = ResultOutcome::Normal;
            replay.send(
                PageId::ExplorationResult,
                &view,
                ActionTag::ExplorationResultContinue,
            );
            let slot = match actor {
                GoalActor::Top => 0,
                GoalActor::Middle => 1,
                GoalActor::Bottom => 2,
            };
            view.common.storage.cultivation_slot = slot;
            view.common.storage.removable = [Some(false); 3];
            view.common.storage.removable[usize::from(slot)] = Some(true);
            replay.send(PageId::StorageList, &view, ActionTag::StorageContinue);
            for _ in 0..4 {
                replay.frame(PageId::Formation, &view);
            }
            let raw = replay
                .stats
                .snapshot(replay.sequence * 600, 0)
                .archive_bytes()
                .unwrap();
            let history = StatisticsSnapshot::from_archive(&raw).unwrap();
            assert_eq!(history.page(0).storage_rate.qualified_rounds, 1);
            assert_eq!(history.page(0).total_rounds, 1);
            let record = &history.history.rounds[0];
            assert_eq!(
                serde_json::to_value(&record.quality).unwrap()["plan"][0],
                key
            );
        }
    }

    fn accounting_replay(
        target: Option<bool>,
        save: bool,
        pause: bool,
        attach: bool,
        row: Option<bool>,
    ) -> ExitReplay {
        let mut config = RoundConfig::default();
        config.entry.requires_storage = true;
        config.common.save_cleared_runs = save;
        if pause {
            config.entry.qualified_saves = 1;
        } else {
            config.entry.complete_rounds = 1;
        }
        let goals = target
            .map(|required| {
                GoalTarget::collection(
                    GoalKind::Card,
                    "梦之边境",
                    vec!["梦之边境".into()],
                    1,
                    required,
                )
            })
            .into_iter()
            .collect();
        let mut replay = ExitReplay::connected(config, goals, GoalSection::FullFlow);
        if !attach {
            replay.enter();
        }
        let mut view = RoundObservation::default();
        view.route.floor = Some(FloorProgress::BeforeFinalBoss);
        for _ in 0..2 {
            replay.frame(PageId::Battle, &view);
        }
        if pause {
            replay
                .round
                .goals
                .receive(GoalReceipt {
                    id: "found".into(),
                    confirmed: true,
                    actor: Some(GoalActor::Middle),
                    fact: GoalFact::Card("梦之边境".into()),
                })
                .unwrap();
            let now = replay.sequence * 600;
            replay.round.control(now + 1, EngineEvent::Pause);
            replay.round.control(now + 2, EngineEvent::Resume);
        }
        view.common.checkpoint = CheckpointObservation::Reached(4);
        replay.send(
            PageId::CheckpointNotice,
            &view,
            ActionTag::CheckpointConfirm,
        );
        view.common.result = ResultOutcome::Normal;
        replay.send(
            PageId::ExplorationResult,
            &view,
            ActionTag::ExplorationResultContinue,
        );
        view.common.storage.removable = [row, Some(false), Some(false)];
        replay.send(PageId::StorageList, &view, ActionTag::StorageContinue);
        for _ in 0..4 {
            replay.frame(PageId::Formation, &view);
        }
        let snapshot = replay.stats.snapshot(
            replay.sequence * 600,
            replay.round.config.entry.complete_rounds,
        );
        println!("A09 {}", serde_json::to_string(&snapshot.page(0)).unwrap());
        replay
    }

    #[test]
    fn a09_reward_before_first_route_does_not_create_a_partial_round() {
        let mut replay =
            ExitReplay::connected(RoundConfig::default(), vec![], GoalSection::FullFlow);
        replay.enter();
        let view = RoundObservation::default();
        for _ in 0..2 {
            replay.frame(PageId::EquipmentOffer, &view);
        }
        assert!(replay.stats.current.is_none());
        for _ in 0..2 {
            replay.frame(PageId::Route, &view);
        }
        assert!(!replay.stats.current.as_ref().unwrap().joined_late);
        assert!(replay.stats.history.rounds.is_empty());
    }

    #[test]
    fn a09_paused_win_counts_as_a_clear_and_a_save_but_not_a_streak() {
        let replay = accounting_replay(Some(true), false, true, false, Some(true));
        assert_eq!(replay.round.entry.completed_rounds(), 1);
        assert_eq!(replay.round.entry.consecutive_rounds(), 0);
        assert_eq!(
            replay.round.entry.stop,
            Some(sugar_core::entry::EntryStop::QualifiedSaves(1))
        );
        let page = replay.stats.snapshot(10000, 0).page(0);
        assert_eq!(page.storage_rate.qualified_rounds, 1);
        assert_eq!(page.total_rounds, 1);
        assert_eq!(
            serde_json::to_value(page).unwrap()["rounds"][0]["streak"]["status"],
            "interrupted"
        );
    }

    #[test]
    fn a09_mid_run_takeover_leaves_a_trace_without_a_zero_hit_or_stop() {
        let replay = accounting_replay(Some(true), true, false, true, Some(true));
        let page = replay.stats.snapshot(10000, 1).page(0);
        assert_eq!(page.total_rounds, 1);
        assert_eq!(page.rounds[0].result, RoundResult::Unverified);
        assert!(
            page.rounds[0]
                .reason
                .as_deref()
                .unwrap()
                .contains("中途接手")
        );
        assert_eq!(page.storage_rate.verified_rounds, 0);
        assert!(page.targets.is_empty());
        assert_eq!(replay.round.entry.stop, None);
    }

    #[test]
    fn a09_missing_receipt_does_not_turn_an_unknown_target_into_a_miss() {
        let mut run = battle_started(RoundConfig::default());
        run.round.goals.set_progress_unknown(true);
        let view = RoundObservation::default();
        run.round.common.escape_requested = true;
        run.send(PageId::Escape, &view, ActionTag::EscapeConfirm);
        for _ in 0..3 {
            run.frame(PageId::Formation, &view);
        }
        let bytes = run
            .stats
            .snapshot(run.sequence * 600, 0)
            .archive_bytes()
            .unwrap();
        let page = StatisticsSnapshot::from_archive(&bytes).unwrap().page(0);
        assert_eq!(page.rounds[0].result, RoundResult::Abandoned);
        assert!(page.rounds[0].targets[0].unverified);
        assert!(page.targets.is_empty());
    }

    #[test]
    fn e05_preserved_unknown_save_survives_reload_without_changing_the_rate() {
        let mut config = RoundConfig::default();
        config.entry.requires_storage = true;
        config.entry.qualified_saves = 1;
        let mut run = ExitReplay::start(
            config,
            GoalTarget::collection(GoalKind::Card, "卡牌", vec!["拦截".into()], 1, true),
        );
        let mut view = RoundObservation::default();
        view.route.floor = Some(FloorProgress::BeforeFinalBoss);
        for _ in 0..2 {
            run.frame(PageId::Battle, &view);
        }
        run.round.goals.set_progress_unknown(true);
        view.common.checkpoint = CheckpointObservation::Reached(4);
        run.send(
            PageId::CheckpointNotice,
            &view,
            ActionTag::CheckpointConfirm,
        );
        view.common.result = ResultOutcome::Normal;
        run.send(
            PageId::ExplorationResult,
            &view,
            ActionTag::ExplorationResultContinue,
        );
        view.common.storage.removable = [Some(true), Some(false), Some(false)];
        run.send(PageId::StorageList, &view, ActionTag::StorageContinue);
        for _ in 0..4 {
            run.frame(PageId::Formation, &view);
        }
        let bytes = run
            .stats
            .snapshot(run.sequence * 600, 0)
            .archive_bytes()
            .unwrap();
        let page = StatisticsSnapshot::from_archive(&bytes).unwrap().page(0);
        assert_eq!(page.completed_rounds, 1);
        assert_eq!(page.storage_rate.verified_rounds, 0);
        assert_eq!(page.storage_rate.qualified_rounds, 0);
        assert_eq!(page.rounds[0].groups[0].remaining, None);
        assert_eq!(run.round.qualified_saves(), 0);
        let json = serde_json::to_value(page).unwrap();
        assert_eq!(json["rounds"][0]["keptUnverified"], true);
        assert_eq!(json["insights"]["recent"][0]["keptUnverified"], true);
    }

    #[test]
    fn a09_streak_credit_survives_history_reload_and_matches_stop_and_save_rate() {
        use sugar_core::entry::EntryStop;
        for (target, save, row, storage, status) in [
            (
                None,
                false,
                Some(false),
                Some(StorageResult::Discarded),
                "counted",
            ),
            (
                Some(false),
                false,
                Some(true),
                Some(StorageResult::Qualified),
                "counted",
            ),
            (
                Some(true),
                true,
                Some(true),
                Some(StorageResult::Kept),
                "counted",
            ),
            (
                Some(true),
                false,
                Some(false),
                Some(StorageResult::Discarded),
                "notRetained",
            ),
            (Some(true), false, None, None, "storageUnverified"),
        ] {
            let replay = accounting_replay(target, save, false, false, row);
            let bytes = replay.stats.snapshot(10000, 1).archive_bytes().unwrap();
            let page = StatisticsSnapshot::from_archive(&bytes).unwrap().page(0);
            assert_eq!(page.total_rounds, 1);
            assert_eq!(page.rounds[0].storage, storage);
            assert_eq!(page.completed_rounds, replay.round.entry.completed_rounds());
            assert_eq!(
                page.storage_rate.verified_rounds,
                u64::from(storage.is_some())
            );
            assert_eq!(
                page.storage_rate.qualified_rounds,
                u64::from(replay.round.qualified_saves())
            );
            assert_eq!(
                replay.round.entry.stop,
                (status == "counted").then_some(EntryStop::Consecutive(1))
            );
            let value = serde_json::to_value(page).unwrap();
            let streak = &value["rounds"][0]["streak"];
            assert_eq!(streak["status"], status);
            assert_eq!(
                streak["rounds"].as_u64(),
                (status == "counted").then_some(1)
            );
        }
    }

    #[test]
    fn actual_octopus_gate_distinguishes_first_floor_miss_and_a_wrong_drop() {
        use sugar_core::{
            GearSlot,
            reward_equipment::{GearEvidence, GearIdentity},
            route_map::{MapEvidence, NodePosition},
            settings::OctopusExit,
        };
        for wrong_drop in [true, false] {
            let mut cfg = RoundConfig::default();
            cfg.season.season = Season::S5;
            cfg.octopus.exit = OctopusExit::Direct;
            cfg.octopus.retry_missed_target = true;
            cfg.octopus.retry_missing_first_floor = true;
            cfg.equipment.enabled = true;
            cfg.equipment.octopus_retry = true;
            let mut run = ExitReplay::start(
                cfg,
                GoalTarget::collection(
                    GoalKind::Gear(GearSlot::Accessory),
                    "灾难之像",
                    vec!["灾难之像".into()],
                    1,
                    true,
                ),
            );
            let mut view = RoundObservation::default();
            for _ in 0..2 {
                run.frame(PageId::Battle, &view);
            }
            if wrong_drop {
                view.equipment.offer[1] = GearEvidence {
                    identity: GearIdentity::Known,
                    name: Some("乱世之触".into()),
                    slot: Some(GearSlot::Accessory),
                    ..Default::default()
                };
                for _ in 0..2 {
                    run.frame(PageId::EquipmentOffer, &view);
                }
                assert!(run.round.rewards.equipment.octopus_retry_pending());
            } else {
                run.round.routes.map.progress = Some(FloorProgress::BeforeFirstBoss);
                let mut map = MapEvidence::default();
                map.set_origin(NodePosition::new(3, 1).unwrap(), Some(true));
                view.route.map = Some(map);
            }
            assert!(sugar_core::strategy::pending_exit_reason(&run.round).is_none());
            run.send(PageId::Route, &view, ActionTag::EscapeMenu);
            run.returned(if wrong_drop {
                "章鱼未出目标装备"
            } else {
                "首层未遇章鱼"
            });
        }
    }

    fn missing_opening_pool() -> (ExitReplay, RoundObservation) {
        use sugar_core::{
            opening_neutral::{NeutralMetadata, NeutralRarity},
            route_events::{EventIdentity, EventOption, OpeningPolicy},
        };
        let mut cfg = RoundConfig::default();
        cfg.cards.enabled = true;
        cfg.routes.shop.enabled = true;
        cfg.routes.shop.removal_allowed = true;
        cfg.routes.event.enabled = true;
        cfg.routes.event.opening_policy = OpeningPolicy::NeutralCard;
        cfg.neutral_season = Some(3);
        cfg.neutral.configured.insert(
            "梦之边境".into(),
            NeutralMetadata {
                id: "target".into(),
                rarity: NeutralRarity::Rare,
                tag: "ds03".into(),
            },
        );
        let mut run = ExitReplay::start(
            cfg,
            GoalTarget::cards(&[("梦之边境".into(), 1, true)]).unwrap(),
        );
        let mut view = RoundObservation::default();
        view.route.event.messenger = true;
        view.route.event.identity = EventIdentity::Verified;
        view.route.event.stage = Some("uk_sys_s02_01a".into());
        view.route.event.options = [
            "uk_sys_s02_01a_s6",
            "uk_sys_s02_01a_s7",
            "uk_sys_s02_01a_s10",
        ]
        .into_iter()
        .map(|key| EventOption {
            key: key.into(),
            available: Some(true),
            ..Default::default()
        })
        .collect();
        run.send(PageId::Event, &view, ActionTag::EscapeMenu);
        (run, view)
    }

    #[test]
    fn missing_opening_pool_records_only_after_a_verified_withdrawal() {
        let (run, _) = missing_opening_pool();
        run.returned("开局未刷到指定中立卡");
    }

    #[test]
    fn a01_opening_retry_after_echo_on_every_route_page() {
        for page in [PageId::Route, PageId::Safety, PageId::Shop, PageId::Event] {
            let (mut run, mut view) = missing_opening_pool();
            run.send(PageId::Escape, &view, ActionTag::EscapeConfirm);
            view.route = Default::default();
            view.route.map = Some(Default::default());
            for _ in 0..6 {
                let step = run.frame(page, &view);
                assert!(matches!(step, EngineStep::Wait(_)), "{page:?}: {step:?}");
            }
            if page == PageId::Shop {
                run.send(page, &view, ActionTag::LeaveShop);
                run.send(PageId::Safety, &view, ActionTag::EscapeMenu);
            } else {
                run.send(page, &view, ActionTag::EscapeMenu);
            }
            run.returned("开局未刷到指定中立卡");
        }
    }

    #[test]
    fn a01_route_exit_records_required_goal_loss() {
        use sugar_core::route_map::{MapEvidence, NodePosition};
        let mut run = ExitReplay::with_section(
            RoundConfig::default(),
            GoalTarget::collection(GoalKind::Card, "卡牌", vec!["拦截".into()], 1, true),
            GoalSection::SecondBoss,
        );
        for _ in 0..2 {
            run.frame(PageId::Battle, &RoundObservation::default());
        }
        run.round.goals.mark_unavailable(GoalKind::Card);
        run.round.routes.map.progress = Some(FloorProgress::First);
        let mut map = MapEvidence::default();
        map.set_origin(NodePosition::new(1, 4).unwrap(), Some(true));
        let mut view = RoundObservation::default();
        view.route.map = Some(map);
        run.send(PageId::Route, &view, ActionTag::EscapeMenu);
        run.returned("必达目标已无法取得");
    }

    #[test]
    fn a01_opening_remove_two_missing_records_its_own_reason() {
        use sugar_core::route_events::{EventIdentity, EventOption, OpeningPolicy};
        let mut cfg = RoundConfig::default();
        cfg.routes.event.enabled = true;
        cfg.routes.event.opening_policy = OpeningPolicy::RemoveTwo;
        let mut run = ExitReplay::start(
            cfg,
            GoalTarget::collection(GoalKind::Card, "卡牌", vec!["拦截".into()], 1, true),
        );
        let mut view = RoundObservation::default();
        view.route.event.messenger = true;
        view.route.event.identity = EventIdentity::Verified;
        view.route.event.options = vec![
            EventOption {
                available: Some(true),
                ..Default::default()
            };
            3
        ];
        run.send(PageId::Event, &view, ActionTag::EscapeMenu);
        run.returned("开局未出现删两张选项");
    }

    fn first_floor_exit() -> (ExitReplay, RoundObservation) {
        use sugar_core::{
            MarkKind,
            season_s3::{S3Gate, S3RouteStyle},
        };
        let mut cfg = RoundConfig::default();
        cfg.season.season = Season::S3;
        cfg.season.s3.route_style = S3RouteStyle::Fixed;
        cfg.season.s3.first_floor_gate = S3Gate::Minimum(1);
        let mut run = ExitReplay::start(
            cfg,
            GoalTarget::strict_marks(
                MarkKind::Equipment,
                "装备刻印",
                vec!["生成增伤".into()],
                vec![],
            )
            .unwrap(),
        );
        let mut view = RoundObservation::default();
        for _ in 0..2 {
            run.frame(PageId::Battle, &view);
        }
        view.season.s3.floor1_end_shop = true;
        for _ in 0..2 {
            run.frame(PageId::Shop, &view);
        }
        view.season.s3.floor1_end_shop = false;
        (run, view)
    }

    #[test]
    fn a02_end_shop_rechecks_on_both_return_pages_then_exits_once() {
        for page in [PageId::Route, PageId::Safety] {
            for delay in [0, 1, 3] {
                let (mut run, mut view) = first_floor_exit();
                view.route.map = Some(Default::default());
                run.round.goals.set_progress_unknown(true);
                for _ in 0..=delay {
                    assert!(matches!(run.frame(page, &view), EngineStep::Wait(_)));
                }
                run.round.goals.set_progress_unknown(false);
                run.send(page, &view, ActionTag::EscapeMenu);
                run.returned("S3 首层刻印未达标");
            }
        }
    }

    #[test]
    fn a02_end_shop_unread_expires_without_claiming_success_or_retrying() {
        let (mut run, view) = first_floor_exit();
        run.round.goals.set_mask_progress_unknown(true);
        for _ in 0..4 {
            assert!(matches!(
                run.frame(PageId::Safety, &view),
                EngineStep::Wait(_)
            ));
        }
        let plan = sugar_core::strategy::BuildPlan::from_round(&run.round);
        assert!(plan.focus.contains("首层"), "{plan:?}");
        for _ in 0..3 {
            run.frame(PageId::Safety, &view);
        }
        let plan = sugar_core::strategy::BuildPlan::from_round(&run.round);
        assert!(plan.next.contains("继续"), "{plan:?}");
        run.round.goals.set_mask_progress_unknown(false);
        run.frame(PageId::Safety, &view);
        assert!(!run.round.season.s3.abort_ready());
    }

    #[test]
    fn a01_echo_after_withdrawal_is_not_a_second_menu_or_an_unknown_exit() {
        // #23/#24: Escape -> confirm dialog -> Escape -> in-run echo -> loading -> result.
        for echo in [
            PageId::Safety,
            PageId::Battle,
            PageId::Route,
            PageId::Event,
            PageId::Shop,
            PageId::Settlement,
        ] {
            let (mut run, view) = first_floor_exit();
            run.send(PageId::Safety, &view, ActionTag::EscapeMenu);
            run.send(PageId::Escape, &view, ActionTag::EscapeConfirm);
            run.send(PageId::Confirmation, &view, ActionTag::DismissModal);
            for page in [PageId::Escape, echo, echo, PageId::Loading, PageId::Loading] {
                let step = run.frame(page, &view);
                assert!(matches!(step, EngineStep::Wait(_)), "{page:?}: {step:?}");
            }
            assert!(!run.round.common.flow.escape_seen);
            for page in [PageId::ExplorationResult, PageId::Formation] {
                for _ in 0..3 {
                    run.frame(page, &view);
                }
            }
            let history = run.stats.snapshot(run.sequence * 600, 0);
            let restored =
                StatisticsSnapshot::from_archive(&history.archive_bytes().unwrap()).unwrap();
            let page = restored.page(0);
            assert_eq!(page.total_rounds, 1);
            assert_eq!(
                page.rounds[0].reason.as_deref(),
                Some("S3 首层刻印未达标"),
                "{echo:?}"
            );
        }
    }

    #[test]
    fn a01_stuck_in_run_rechecks_after_four_seconds() {
        let (mut run, view) = first_floor_exit();
        run.send(PageId::Safety, &view, ActionTag::EscapeMenu);
        run.send(PageId::Escape, &view, ActionTag::EscapeConfirm);
        for _ in 0..6 {
            let step = run.frame(PageId::Safety, &view);
            assert!(matches!(step, EngineStep::Wait(_)), "{step:?}");
        }
        run.send(PageId::Safety, &view, ActionTag::EscapeMenu);
        run.returned("S3 首层刻印未达标");
    }

    #[test]
    fn s3_gate_requires_an_actual_return_not_a_refused_confirmation() {
        for refused in [
            None,
            Some(ActionTag::EscapeMenu),
            Some(ActionTag::EscapeConfirm),
        ] {
            let (mut run, view) = first_floor_exit();
            let menu_report = if refused == Some(ActionTag::EscapeMenu) {
                DeliveryReport::NotSent
            } else {
                DeliveryReport::Sent
            };
            run.deliver(PageId::Safety, &view, ActionTag::EscapeMenu, menu_report);
            assert!(run.round.season.s3.abort_ready());
            if refused.is_none() {
                run.returned("S3 首层刻印未达标");
            } else {
                if refused == Some(ActionTag::EscapeConfirm) {
                    run.deliver(
                        PageId::Escape,
                        &view,
                        ActionTag::EscapeConfirm,
                        DeliveryReport::NotSent,
                    );
                }
                for _ in 0..3 {
                    run.frame(PageId::Formation, &view);
                }
                let page = run.stats.snapshot(run.sequence * 600, 0).page(0);
                let expected = if refused == Some(ActionTag::EscapeMenu) {
                    "结算或留档未核实"
                } else {
                    "请求撤离，结果未核实"
                };
                assert_eq!(page.rounds[0].result, RoundResult::Unverified);
                assert_eq!(page.rounds[0].reason.as_deref(), Some(expected));
            }
        }
    }

    fn battle_started(config: RoundConfig) -> ExitReplay {
        let mut run = ExitReplay::start(
            config,
            GoalTarget::collection(GoalKind::Card, "卡牌", vec!["拦截".into()], 1, true),
        );
        for _ in 0..2 {
            run.frame(PageId::Battle, &RoundObservation::default());
        }
        run
    }

    fn second_waypoint(verified: bool) -> (ExitReplay, RoundObservation) {
        use sugar_core::{
            MarkKind,
            season_s3::{S3Gate, S3RouteStyle},
        };
        let mut cfg = RoundConfig::default();
        cfg.season.season = Season::S3;
        cfg.season.s3.route_style = S3RouteStyle::Fixed;
        cfg.season.s3.waypoint_gate = S3Gate::Minimum(1);
        cfg.season.s3.first_floor_gate = S3Gate::Minimum(1);
        let mut run = ExitReplay::start(
            cfg,
            GoalTarget::strict_marks(
                MarkKind::Equipment,
                "装备刻印",
                vec!["生成增伤".into()],
                vec![],
            )
            .unwrap(),
        );
        let mut view = RoundObservation::default();
        view.route.map = Some(Default::default());
        for visit in [1, 2] {
            view.season.s3.waypoint_started = Some(visit);
            view.season.s3.waypoint_reward_verified = Some(visit == 1 || verified);
            for _ in 0..2 {
                run.frame(
                    if visit == 2 && !verified {
                        PageId::Story
                    } else {
                        PageId::EquipmentOffer
                    },
                    &view,
                );
            }
            view.season.s3.waypoint_started = None;
            view.season.s3.waypoint_reward_verified = None;
            if visit == 1 {
                for _ in 0..2 {
                    run.frame(PageId::Route, &view);
                }
            }
        }
        (run, view)
    }

    #[test]
    fn a01_second_waypoint_has_its_own_reason() {
        let (mut run, view) = second_waypoint(true);
        run.send(PageId::Route, &view, ActionTag::EscapeMenu);
        run.returned("S3 二传门槛未达标");
    }

    #[test]
    fn a02_second_waypoint_equipment_after_safety_or_route_uses_the_same_gate() {
        for echo in [PageId::Route, PageId::Safety] {
            let (mut run, view) = second_waypoint(false);
            for _ in 0..2 {
                assert!(matches!(run.frame(echo, &view), EngineStep::Wait(_)));
            }
            for _ in 0..2 {
                run.frame(PageId::EquipmentOffer, &view);
            }
            run.send(PageId::Route, &view, ActionTag::EscapeMenu);
            run.returned("S3 二传门槛未达标");
        }
    }

    #[test]
    fn a02_second_waypoint_recovers_late_ledger_and_keeps_its_reason() {
        let (mut run, view) = second_waypoint(true);
        run.round.goals.set_progress_unknown(true);
        for _ in 0..4 {
            assert!(matches!(
                run.frame(PageId::Route, &view),
                EngineStep::Wait(_)
            ));
        }
        run.round.goals.set_progress_unknown(false);
        run.send(PageId::Route, &view, ActionTag::EscapeMenu);
        run.returned("S3 二传门槛未达标");
    }

    #[test]
    fn a02_second_waypoint_timeout_allows_play_but_never_invents_a_receipt() {
        for verified in [false, true] {
            let (mut run, view) = second_waypoint(verified);
            run.round.goals.set_progress_unknown(verified);
            for _ in 0..4 {
                assert!(matches!(
                    run.frame(PageId::Route, &view),
                    EngineStep::Wait(_)
                ));
            }
            let plan = sugar_core::strategy::BuildPlan::from_round(&run.round);
            assert!(plan.focus.contains("二传"), "{plan:?}");
            run.send(PageId::Route, &view, ActionTag::RouteSelect);
            let plan = sugar_core::strategy::BuildPlan::from_round(&run.round);
            assert!(plan.next.contains("继续"), "{plan:?}");
            assert_eq!(run.round.season.s3.second_waypoint_cleared(), verified);
            assert_eq!(
                run.round
                    .goals
                    .item(GoalKind::Engraving)
                    .unwrap()
                    .required_remaining(),
                1
            );
            assert!(!run.round.season.s3.abort_ready());
        }
    }

    #[test]
    fn a01_checkpoint_and_stall_are_not_the_same_exit() {
        let mut cfg = RoundConfig::default();
        cfg.common.checkpoint_end = sugar_core::rules_common::CheckpointEnd::AtTenths(20);
        let mut run = battle_started(cfg);
        let mut view = RoundObservation::default();
        view.common.checkpoint = CheckpointObservation::Reached(2);
        run.send(PageId::CheckpointNotice, &view, ActionTag::EscapeMenu);
        run.returned("检查点达限");

        let mut run = battle_started(RoundConfig::default());
        run.round.enable_round_restart_on_stall();
        let mut view = RoundObservation::default();
        view.common.escape_menu_visible = true;
        for _ in 0..2 {
            run.frame(PageId::Story, &view);
        }
        run.sequence += 301;
        run.send(PageId::Story, &view, ActionTag::EscapeMenu);
        run.send(PageId::Escape, &view, ActionTag::EscapeConfirm);
        for _ in 0..3 {
            run.frame(PageId::Formation, &view);
        }
        let snapshot = run.stats.snapshot(run.sequence * 600, 0);
        assert_eq!(snapshot.round_elapsed_ms, None);
        assert!(snapshot.elapsed_ms.unwrap() > 180_000);
        let page = snapshot.page(0);
        assert_eq!(page.rounds[0].result, RoundResult::Restarted);
        assert_eq!(page.rounds[0].reason.as_deref(), Some("卡点恢复重开"));
    }

    #[test]
    fn a01_manual_exit_needs_unrequested_menu_and_result_without_resuming_play() {
        let view = RoundObservation::default();
        for resumes in [false, true] {
            let mut run = battle_started(RoundConfig::default());
            run.deliver(
                PageId::Escape,
                &view,
                ActionTag::EscapeClose,
                DeliveryReport::NotSent,
            );
            if resumes {
                for _ in 0..3 {
                    run.frame(PageId::Battle, &view);
                }
            }
            for p in [PageId::ExplorationResult, PageId::Formation] {
                for _ in 0..3 {
                    run.frame(p, &view);
                }
            }
            let page = run.stats.snapshot(run.sequence * 600, 0).page(0);
            assert_eq!(
                page.rounds[0].reason.as_deref(),
                Some(if resumes {
                    "结算或留档未核实"
                } else {
                    "手动撤离（画面推定）"
                })
            );
        }
    }

    #[test]
    fn a01_loading_releases_wait_and_crystal_guard_always_wins() {
        for crystal in [false, true] {
            let (mut run, mut view) = first_floor_exit();
            run.send(PageId::Safety, &view, ActionTag::EscapeMenu);
            run.send(PageId::Escape, &view, ActionTag::EscapeConfirm);
            let sent = run.sequence;
            if crystal {
                view.crystal_spend = Some(sugar_core::CrystalSpend::Cancel([435, 454].into()));
                run.send(PageId::Confirmation, &view, ActionTag::CrystalCancel);
            } else {
                run.frame(PageId::Loading, &view);
                assert!(!run.round.common.flow.escape_seen);
                run.send(PageId::Safety, &view, ActionTag::EscapeMenu);
            }
            assert!((run.sequence - sent) * 600 < 4000);
        }
    }

    #[test]
    fn a01_not_sent_can_retry_and_new_team_does_not_inherit_the_exit() {
        let (mut run, mut view) = first_floor_exit();
        run.send(PageId::Safety, &view, ActionTag::EscapeMenu);
        run.deliver(
            PageId::Escape,
            &view,
            ActionTag::EscapeConfirm,
            DeliveryReport::NotSent,
        );
        let refused = run.sequence;
        run.send(PageId::Escape, &view, ActionTag::EscapeConfirm);
        assert!((run.sequence - refused) * 600 < 4000);
        view.entry.mode = Some(TeamMode::Normal);
        view.entry.team_storage = Some(true);
        run.send(PageId::Formation, &view, ActionTag::TeamEnter);
        for _ in 0..3 {
            run.frame(PageId::Battle, &view);
        }
        assert_eq!(run.stats.history.rounds.len(), 1);
        assert!(!run.round.common.escape_requested && !run.round.common.flow.escape_seen);
        assert_eq!(sugar_core::strategy::pending_exit_reason(&run.round), None);
    }

    #[test]
    fn exhausted_s5_memory_uses_delivery_and_ledger_evidence() {
        let mut cfg = RoundConfig::default();
        cfg.season.season = Season::S5;
        cfg.power.memory_enabled = true;
        let mut run = ExitReplay::start(
            cfg,
            GoalTarget::memory(
                "单独费用",
                true,
                sugar_core::MemoryIdentity::AnyOf(vec!["王国".into()]),
            ),
        );
        let mut view = RoundObservation::default();
        for _ in 0..2 {
            run.frame(PageId::Battle, &view);
        }
        view.power.cards_ready = Some(true);
        for candidate in &mut view.power.candidates {
            candidate.title = Some("压抑".into());
            candidate.refresh_available = Some(false);
            candidate.refresh_remaining = Some(0);
        }
        run.send(PageId::MemoryOffer, &view, ActionTag::SelectCard);
        assert!(
            !run.round
                .goals
                .item(GoalKind::Memory)
                .unwrap()
                .unavailable()
        );
        view.power.confirmation_ready = Some(true);
        view.power.selected_center = Some(324);
        run.send(PageId::MemoryOffer, &view, ActionTag::MemoryConfirm);
        assert!(
            run.round
                .goals
                .item(GoalKind::Memory)
                .unwrap()
                .unavailable()
        );
        run.send(PageId::Workshop, &view, ActionTag::EscapeMenu);
        run.returned("S5 未刷到指定记忆");
    }
}
