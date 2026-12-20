//! End-of-round projections only. An old archive cannot tell us which goals were required.
use super::{
    Arc, BTreeMap, PAGE_SIZE, RoundRecord, RoundResult, Serialize, StorageRate, StorageResult,
};
use sugar_core::GoalProgress;

const RECENT: usize = 20;
const TOP_GAPS: usize = 5;

pub(super) fn requirements(rows: &[GoalProgress]) -> Option<BTreeMap<String, u32>> {
    let mut groups = BTreeMap::new();
    for row in rows.iter().filter(|row| row.required) {
        let category = row.category();
        let mut label = if row.label.starts_with(category) {
            row.label.clone()
        } else {
            format!("{category} · {}", row.label)
        };
        if row.total > 1 {
            label.push_str(&format!(" ×{}", row.total));
        }
        groups.insert(label, row.remaining?);
    }
    (!groups.is_empty()).then_some(groups)
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ResultTotal {
    result: RoundResult,
    pub(super) count: u64,
    pub(super) elapsed_ms: u64,
}

#[derive(Clone, Debug, Default)]
struct GapCount {
    missing_rounds: u64,
    sample_rounds: u64,
    near_miss_rounds: u64,
    last_index: usize,
}

#[derive(Clone, Debug, Default)]
struct ExitCount {
    count: u64,
    elapsed_ms: u64,
    last_index: usize,
}

/// Old v1 exits often say only where the player returned. Never reconstruct a
/// cause from today's settings, an unmet target, or the duration of a round.
fn early_exit_reason(round: &RoundRecord) -> Option<&str> {
    let unknown = match round.result {
        RoundResult::Abandoned => "未通关返回入口（原因未记录）",
        RoundResult::Restarted => "重新开始（原因未记录）",
        RoundResult::Stopped => "停止运行（原因未记录）",
        _ => return None,
    };
    Some(
        round
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "未通关返回入口")
            .unwrap_or(unknown),
    )
}

#[derive(Clone, Debug, Default)]
pub(super) struct Totals {
    elapsed_ms: u64,
    results: BTreeMap<RoundResult, ResultTotal>,
    assessed_rounds: u64,
    requirements_met: u64,
    near_miss_rounds: u64,
    last_near_miss: Option<usize>,
    gaps: BTreeMap<String, GapCount>,
    early_exits: BTreeMap<String, ExitCount>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Insights {
    elapsed_ms: u64,
    qualified_per_hour: Option<f64>,
    results: [ResultTotal; 7],
    recent: Vec<RecentRound>,
    assessed_rounds: u64,
    requirements_met: u64,
    near_miss_rounds: u64,
    latest_near_miss: Option<NearMiss>,
    bottlenecks: Vec<Bottleneck>,
    early_exits: Vec<EarlyExit>,
}

#[derive(Serialize)]
struct NearMiss {
    round: u64,
    offset: usize,
    label: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EarlyExit {
    reason: String,
    count: u64,
    elapsed_ms: u64,
    last_round: u64,
    last_offset: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RecentRound {
    number: u64,
    offset: usize,
    mode: String,
    map: Option<String>,
    result: RoundResult,
    elapsed_ms: u64,
    storage: Option<StorageResult>,
    kept_unverified: bool,
    streak: Option<super::StreakCredit>,
    missing_groups: Option<usize>,
    missing_label: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bottleneck {
    label: String,
    missing_rounds: u64,
    sample_rounds: u64,
    near_miss_rounds: u64,
    last_round: u64,
    last_offset: usize,
}

impl Totals {
    pub(super) fn result(&self, result: RoundResult) -> ResultTotal {
        self.results.get(&result).copied().unwrap_or(ResultTotal {
            result,
            count: 0,
            elapsed_ms: 0,
        })
    }

    pub(super) fn push(&mut self, round: &mut RoundRecord, index: usize) {
        self.elapsed_ms = self.elapsed_ms.saturating_add(round.elapsed_ms);
        let mut result = self.result(round.result);
        result.count += 1;
        result.elapsed_ms = result.elapsed_ms.saturating_add(round.elapsed_ms);
        self.results.insert(round.result, result);
        if let Some(reason) = early_exit_reason(round) {
            let exit = self.early_exits.entry(reason.to_owned()).or_default();
            exit.count += 1;
            exit.elapsed_ms = exit.elapsed_ms.saturating_add(round.elapsed_ms);
            exit.last_index = index;
        }

        let Some(groups) = round.requirements.as_ref() else {
            return;
        };
        if groups.is_empty() || round.result != RoundResult::Completed || round.storage.is_none() {
            return;
        }
        let missing = groups.values().filter(|&&count| count > 0).count();
        // A contradictory result is not evidence that one particular target was the bottleneck.
        if (missing == 0) != (round.storage == Some(StorageResult::Qualified)) {
            return;
        }
        round.missing_groups = Some(missing);
        self.assessed_rounds += 1;
        self.requirements_met += u64::from(missing == 0);
        self.near_miss_rounds += u64::from(missing == 1);
        for (label, &remaining) in groups {
            let count = self.gaps.entry(label.clone()).or_default();
            count.sample_rounds += 1;
            if remaining > 0 {
                count.missing_rounds += 1;
                count.last_index = index;
                if missing == 1 {
                    count.near_miss_rounds += 1;
                    self.last_near_miss = Some(index);
                    round.missing_label = Some(label.clone());
                }
            }
        }
    }

    pub(super) fn insights(&self, rounds: &[Arc<RoundRecord>], rate: &StorageRate) -> Insights {
        use RoundResult::*;
        let offset = |index: usize| (rounds.len() - index - 1) / PAGE_SIZE * PAGE_SIZE;
        let mut early_exits: Vec<_> = self
            .early_exits
            .iter()
            .map(|(reason, exit)| EarlyExit {
                reason: reason.clone(),
                count: exit.count,
                elapsed_ms: exit.elapsed_ms,
                last_round: rounds[exit.last_index].number,
                last_offset: offset(exit.last_index),
            })
            .collect();
        early_exits
            .sort_by_key(|exit| std::cmp::Reverse((exit.count, exit.elapsed_ms, exit.last_round)));
        let recent = rounds
            .iter()
            .enumerate()
            .skip(rounds.len().saturating_sub(RECENT))
            .map(|(index, round)| RecentRound {
                number: round.number,
                offset: offset(index),
                mode: round.mode.clone(),
                map: round.map.clone(),
                result: round.result,
                elapsed_ms: round.elapsed_ms,
                storage: round.storage,
                kept_unverified: round.kept_unverified,
                streak: round.streak,
                missing_groups: round.missing_groups,
                missing_label: round.missing_label.clone(),
            })
            .collect();
        let mut ranked: Vec<_> = self
            .gaps
            .iter()
            .filter(|(_, g)| g.missing_rounds > 0)
            .collect();
        ranked.sort_by_key(|(_, g)| {
            std::cmp::Reverse((g.missing_rounds, g.near_miss_rounds, g.last_index))
        });
        let bottlenecks = ranked
            .into_iter()
            .take(TOP_GAPS)
            .map(|(label, g)| Bottleneck {
                label: label.clone(),
                missing_rounds: g.missing_rounds,
                sample_rounds: g.sample_rounds,
                near_miss_rounds: g.near_miss_rounds,
                last_round: rounds[g.last_index].number,
                last_offset: offset(g.last_index),
            })
            .collect();
        Insights {
            elapsed_ms: self.elapsed_ms,
            qualified_per_hour: (self.elapsed_ms != 0 && rate.verified_rounds != 0)
                .then(|| rate.qualified_rounds as f64 * 3_600_000.0 / self.elapsed_ms as f64),
            results: [
                Completed,
                GoalReached,
                Failed,
                Restarted,
                Abandoned,
                Stopped,
                Unverified,
            ]
            .map(|result| self.result(result)),
            recent,
            assessed_rounds: self.assessed_rounds,
            requirements_met: self.requirements_met,
            near_miss_rounds: self.near_miss_rounds,
            latest_near_miss: self.last_near_miss.and_then(|index| {
                Some(NearMiss {
                    round: rounds[index].number,
                    offset: offset(index),
                    label: rounds[index].missing_label.clone()?,
                })
            }),
            bottlenecks,
            early_exits,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::StatisticsSnapshot;
    use super::*;
    use serde_json::{Value, json};
    use sugar_core::{
        GearChoice, GearSlot, GoalActor, GoalConfig, GoalFact, GoalKind, GoalLedger, GoalReceipt,
        GoalTarget, MarkKind,
    };

    fn old_record(number: u64, result: &str, storage: Option<&str>, elapsed: u64) -> Value {
        json!({
            "number":number,"mode":"零式 · S3","map":"裁决之沼","startedAtMs":1,
            "elapsedMs":elapsed,"result":result,"storage":storage,
            "groups":[{"label":"面具刻印","total":2,"remaining":1}],
            "targets":[],"removed":0,"copied":0
        })
    }

    fn page(rounds: Vec<Value>) -> Value {
        let data = json!({"version":1,"rounds":rounds,"unfinished":null});
        let snapshot =
            StatisticsSnapshot::from_archive(&serde_json::to_vec(&data).unwrap()).unwrap();
        serde_json::to_value(snapshot.page(0)).unwrap()
    }

    #[test]
    fn retained_counts_use_only_completed_storage_evidence_in_each_scope() {
        let record = |number, result, storage| old_record(number, result, storage, 60_000);
        let mut qualified = record(23, "completed", Some("qualified"));
        qualified["startsRun"] = json!(true);
        let mut pending = record(24, "completed", None);
        pending["keptUnverified"] = json!(true);
        let mut discarded = record(28, "completed", Some("discarded"));
        discarded["keptUnverified"] = json!(true);
        let rounds = vec![
            record(19, "completed", Some("kept")),
            record(20, "failed", Some("kept")),
            qualified,
            pending,
            record(25, "completed", Some("kept")),
            record(27, "completed", Some("qualified")),
            discarded,
        ];
        let data = json!({"version":1,"rounds":rounds,"unfinished":null});
        let snapshot =
            StatisticsSnapshot::from_archive(&serde_json::to_vec(&data).unwrap()).unwrap();
        for (latest, total, verified) in [(false, 5, 5), (true, 4, 4)] {
            let page = json!(snapshot.scoped_page(0, latest));
            assert_eq!(page["retainedRounds"], total);
            assert_eq!(page["retainedPendingRounds"], 1);
            assert_eq!(page["storageRate"]["verifiedRounds"], verified);
        }
        let archive: Value = serde_json::from_slice(&snapshot.archive_bytes().unwrap()).unwrap();
        assert!(
            archive["rounds"]
                .as_array()
                .unwrap()
                .iter()
                .all(|round| round.get("retainedRounds").is_none()
                    && round.get("retainedPendingRounds").is_none())
        );
    }

    #[test]
    fn last_run_view_after_reopen_keeps_its_own_denominators_and_offsets() {
        let from_rows = |rounds| {
            let data = json!({"version":1,"rounds":rounds,"unfinished":null});
            StatisticsSnapshot::from_archive(&serde_json::to_vec(&data).unwrap()).unwrap()
        };
        let mut old = old_record(91, "completed", Some("qualified"), 4000);
        let archive = from_rows(vec![old.clone()]);
        let legacy = serde_json::to_value(archive.scoped_page(0, true)).unwrap();
        assert!(legacy["latestRunStart"].is_null());
        assert_eq!(legacy["latestOnly"], false);
        old["startsRun"] = json!(true);
        old["targets"] = json!([{"category":"装备","name":"旧目标","received":1}]);
        let mut latest = old_record(92, "completed", Some("kept"), 2000);
        latest["startsRun"] = json!(true);
        latest["requirements"] = json!({"面具 · 丢牌增伤":1});
        let mut rows = vec![old, latest];
        rows.extend((93..=102).map(|number| old_record(number, "abandoned", None, 100)));
        let snapshot = from_rows(rows);
        let snapshot =
            StatisticsSnapshot::from_archive(&snapshot.archive_bytes().unwrap()).unwrap();
        let all = serde_json::to_value(snapshot.page(0)).unwrap();
        let last = serde_json::to_value(snapshot.scoped_page(0, true)).unwrap();
        assert_eq!(all["totalRounds"], 12);
        assert_eq!(all["storageRate"]["verifiedRounds"], 2);
        assert_eq!(all["storageRate"]["qualifiedRounds"], 1);
        assert_eq!(last["latestRunStart"], 92);
        assert_eq!(last["latestOnly"], true);
        assert_eq!(last["totalRounds"], 11);
        assert_eq!(last["targets"], json!([]));
        assert_eq!(last["storageRate"]["verifiedRounds"], 1);
        assert_eq!(last["storageRate"]["qualifiedRounds"], 0);
        assert_eq!(last["insights"]["elapsedMs"], 3000);
        assert_eq!(last["insights"]["latestNearMiss"]["round"], 92);
        assert_eq!(last["insights"]["latestNearMiss"]["offset"], 10);
        let first = snapshot.scoped_page(1000, true);
        assert_eq!(first.rounds.len(), 1);
        assert_eq!(first.rounds[0].number, 92);
    }

    #[test]
    fn early_exit_ranking_preserves_known_facts_and_labels_legacy_blanks() {
        let mut rounds = (100..=114)
            .map(|n| old_record(n, "completed", None, 1))
            .collect::<Vec<_>>();
        for (index, result, reason) in [
            (0, "abandoned", "首层未遇章鱼"),
            (3, "abandoned", "首层未遇章鱼"),
            (5, "abandoned", "未通关返回入口"),
            (6, "abandoned", "  "),
            (7, "restarted", "卡点恢复后重启游戏"),
            (8, "stopped", "玩家主动停止"),
            (9, "unverified", "结算未核实"),
            (10, "goalReached", "目标已达成"),
            (11, "failed", "游戏结算失败"),
        ] {
            let mut record = old_record(100 + index as u64, result, None, 100 - index as u64);
            record["reason"] = json!(reason);
            rounds[index] = record;
        }
        let p = page(rounds);
        let exits = &p["insights"]["earlyExits"];
        assert_eq!(exits.as_array().unwrap().len(), 4);
        assert_eq!(
            exits[0],
            json!({
                "reason":"首层未遇章鱼","count":2,"elapsedMs":197,"lastRound":103,"lastOffset":10
            })
        );
        assert_eq!(exits[1]["reason"], "未通关返回入口（原因未记录）");
        assert_eq!(exits[1]["count"], 2);
        assert_eq!(exits[1]["lastOffset"], 0);
        assert_eq!(exits[2]["reason"], "卡点恢复后重启游戏");
        assert_eq!(exits[3]["reason"], "玩家主动停止");
        assert_eq!(p["rounds"][9]["reason"], "未通关返回入口");
        assert_eq!(page(vec![])["insights"]["earlyExits"], json!([]));
    }

    #[test]
    fn hourly_yield_includes_abandoned_time_without_inventing_legacy_requirements() {
        let empty = page(vec![]);
        assert!(empty["insights"]["qualifiedPerHour"].is_null());
        assert_eq!(empty["insights"]["elapsedMs"], 0);
        assert_eq!(empty["insights"]["recent"], json!([]));
        let mut rounds = vec![
            old_record(1, "abandoned", None, 1_800_000),
            old_record(2, "stopped", None, 300_000),
            old_record(3, "unverified", Some("discarded"), 300_000),
        ];
        let partial = page(rounds.clone());
        assert!(partial["insights"]["qualifiedPerHour"].is_null());
        assert_eq!(
            partial["insights"]["results"][4],
            json!({
                "result":"abandoned","count":1,"elapsedMs":1_800_000
            })
        );
        rounds.push(old_record(4, "completed", Some("kept"), 600_000));
        assert_eq!(page(rounds.clone())["insights"]["qualifiedPerHour"], 0.0);
        rounds.push(old_record(5, "completed", Some("qualified"), 600_000));
        let full = page(rounds);
        assert_eq!(full["insights"]["elapsedMs"], 3_600_000);
        assert_eq!(full["insights"]["qualifiedPerHour"], 1.0);
        assert_eq!(
            full["storageRate"],
            json!({"qualifiedRounds":1,"verifiedRounds":2})
        );
        assert_eq!(full["averageRoundMs"], 600_000);
        assert_eq!(full["insights"]["assessedRounds"], 0);
        assert_eq!(full["insights"]["bottlenecks"], json!([]));
        assert!(full["rounds"][1]["groups"][0]["requiredRemaining"].is_null());
        assert!(full["rounds"][1]["groups"][0]["required"].is_null());
        assert!(full["rounds"][1]["missingGroups"].is_null());
        assert!(full["insights"]["latestNearMiss"].is_null());
        assert!(page(vec![old_record(1, "completed", Some("qualified"), 0)])
            ["insights"]["qualifiedPerHour"].is_null());
    }

    #[test]
    fn required_save_rate_separates_preferences_and_unverified_results_from_storage() {
        let mut empty = old_record(1, "completed", Some("discarded"), 500);
        empty["groups"] = json!([]);
        let mut preferred = old_record(2, "completed", Some("qualified"), 500);
        preferred["groups"] = json!([
            {"label":"卡牌","total":4,"remaining":4,"required":false,"requiredRemaining":0}
        ]);
        let mut mixed = preferred.clone();
        mixed["number"] = json!(3);
        mixed["requirements"] = json!({"面具 · 旅人":0});
        mixed["groups"].as_array_mut().unwrap().push(json!({
            "label":"旅人","total":1,"remaining":0,"required":true,"requiredRemaining":0
        }));
        let mut missing = mixed.clone();
        missing["number"] = json!(4);
        missing["storage"] = json!("kept");
        missing["requirements"] = json!({"面具 · 旅人":1});
        missing["groups"][1]["remaining"] = json!(1);
        missing["groups"][1]["requiredRemaining"] = json!(1);
        let mut unknown = old_record(5, "completed", None, 500);
        unknown["keptUnverified"] = json!(true);
        let manual = old_record(6, "unverified", None, 500);
        let legacy = old_record(7, "completed", Some("qualified"), 500);
        let rows = vec![empty, preferred, mixed, missing, unknown, manual, legacy];
        let expected = [(0, 0), (0, 0), (1, 1), (1, 2), (1, 2), (1, 2), (1, 2)];
        for (i, (met, assessed)) in expected.into_iter().enumerate() {
            let p = page(rows[..=i].to_vec());
            assert_eq!(p["insights"]["requirementsMet"], met);
            assert_eq!(p["insights"]["assessedRounds"], assessed);
        }
        let p = page(rows);
        assert_eq!(p["completedRounds"], 6);
        assert_eq!(
            p["storageRate"],
            json!({"qualifiedRounds":3,"verifiedRounds":5})
        );
        assert!(p["insights"]["recent"][1]["missingGroups"].is_null());
        assert_eq!(p["insights"]["recent"][2]["missingGroups"], 0);
    }

    #[test]
    fn recent_strip_and_bottlenecks_link_to_actual_history_offsets() {
        let mut rounds = (100..=123)
            .map(|n| old_record(n, "abandoned", None, 200))
            .collect::<Vec<_>>();
        for (index, requirements) in [
            (0, json!({"必达甲":1,"必达乙":1})),
            (2, json!({"必达甲":1,"必达乙":0})),
            (7, json!({"必达甲":0,"必达乙":1})),
            (9, json!({"必达甲":1})),
        ] {
            let mut round = old_record(100 + index as u64, "completed", Some("discarded"), 100);
            round["requirements"] = requirements;
            rounds[index] = round;
        }
        let p = page(rounds);
        let view = &p["insights"];
        let recent = view["recent"].as_array().unwrap();
        assert_eq!(recent.len(), 20);
        assert_eq!(recent[0]["number"], 104);
        assert_eq!(recent[0]["offset"], 10);
        assert_eq!(recent[19]["number"], 123);
        assert_eq!(recent[19]["offset"], 0);
        assert_eq!(recent[5]["missingLabel"], "必达甲");
        assert_eq!(view["assessedRounds"], 4);
        assert_eq!(view["nearMissRounds"], 3);
        assert_eq!(
            view["bottlenecks"][0],
            json!({
                "label":"必达甲","missingRounds":3,"sampleRounds":4,
                "nearMissRounds":2,"lastRound":109,"lastOffset":10
            })
        );
        assert_eq!(view["bottlenecks"][1]["sampleRounds"], 3);
        assert_eq!(view["bottlenecks"][1]["nearMissRounds"], 1);
    }

    #[test]
    fn mixed_card_history_uses_each_checklist_quota_and_preserves_unknown_progress() {
        use super::super::RunStatistics;
        use sugar_core::round::Round;

        let ledger = GoalLedger::new(GoalConfig {
            actor: GoalActor::Middle,
            section: Default::default(),
            opening_chapter: false,
            linked_s3: false,
            quotas: Default::default(),
            targets: vec![
                GoalTarget::cards(&[("环绕之光".into(), 2, false), ("梦之边境".into(), 1, true)])
                    .unwrap(),
            ],
        });
        let mut round = Round::new(Default::default(), Default::default(), ledger.clone(), 0);
        let mut stats = RunStatistics::default();
        stats.start(&round, 0);
        round.goals = ledger.restarted();
        stats.observe(&round, &ledger, 1);
        let grant = GoalReceipt {
            id: "card".into(),
            actor: Some(GoalActor::Middle),
            confirmed: true,
            fact: GoalFact::Card("梦之边境".into()),
        };
        assert!(round.goals.receive(grant).unwrap());
        round.common.flow.storage_result = Some(StorageResult::Qualified);
        stats.finish(&round, &round.goals, 10, RoundResult::Completed, None);
        let previous = round.goals.clone();
        round.goals = previous.restarted();
        round.goals.set_progress_unknown(true);
        round.common.flow.storage_result = None;
        stats.observe(&round, &previous, 11);
        stats.finish(&round, &round.goals, 20, RoundResult::Stopped, None);
        let data = stats.snapshot(20, 0).archive_bytes().unwrap();
        let replay = StatisticsSnapshot::from_archive(&data).unwrap();
        let view = serde_json::to_value(replay.page(0)).unwrap();
        let passed = &view["rounds"][1];
        assert_eq!(
            passed["groups"],
            json!([
                {"category":"卡牌", "label":"环绕之光", "total":2, "remaining":2, "required":false, "requiredRemaining":0},
                {"category":"卡牌", "label":"梦之边境", "total":1, "remaining":0, "required":true, "requiredRemaining":0}
            ])
        );
        assert_eq!(passed["requirements"], json!({"卡牌 · 梦之边境":0}));
        assert_eq!(view["insights"]["assessedRounds"], 1);
        assert_eq!(view["insights"]["nearMissRounds"], 0);
        let unknown = view["rounds"][0]["groups"].as_array().unwrap();
        assert_eq!(unknown.len(), 2);
        assert!(
            unknown
                .iter()
                .all(|g| g["remaining"].is_null() && g["requiredRemaining"].is_null())
        );
    }

    #[test]
    fn near_miss_link_stays_on_the_single_missing_goal_after_a_later_multi_target_miss() {
        let mut rounds = (500..=520)
            .map(|n| old_record(n, "completed", Some("kept"), 100))
            .collect::<Vec<_>>();
        rounds[0]["requirements"] = json!({"卡牌 · 甲":1, "卡牌 · 乙":0});
        rounds[19]["requirements"] = json!({"卡牌 · 甲":1, "卡牌 · 乙":1});
        // A newer contradictory record is not a verified miss.
        rounds[20]["requirements"] = json!({"卡牌 · 甲":1});
        rounds[20]["storage"] = json!("qualified");
        let view = page(rounds);
        let insights = &view["insights"];
        assert_eq!(insights["nearMissRounds"], 1);
        assert_eq!(
            insights["latestNearMiss"],
            json!({
                "round":500, "offset":20, "label":"卡牌 · 甲"
            })
        );
        assert_eq!(insights["bottlenecks"][0]["lastRound"], 519);
        assert_eq!(insights["bottlenecks"][0]["lastOffset"], 0);
    }

    #[test]
    fn alternatives_are_one_group_and_preferred_cards_and_marks_never_block() {
        let choices = ["甲", "乙"].map(|name| GearChoice {
            name: name.into(),
            display_name: name.to_owned(),
            quality: None,
        });
        let mut ledger = GoalLedger::new(GoalConfig {
            actor: GoalActor::Middle,
            section: Default::default(),
            opening_chapter: false,
            linked_s3: false,
            quotas: Default::default(),
            targets: vec![
                GoalTarget::gear_priorities(GearSlot::Armor, true, choices.into()).unwrap(),
                GoalTarget::cards(&[
                    ("优先".into(), 1, false),
                    ("独立甲".into(), 1, true),
                    ("独立乙".into(), 2, true),
                ])
                .unwrap(),
                GoalTarget::strict_marks(
                    MarkKind::Equipment,
                    "装备刻印",
                    vec!["必选".into()],
                    vec!["任选".into()],
                )
                .unwrap(),
                GoalTarget::collection(
                    GoalKind::Mask,
                    "丢牌增伤",
                    vec!["丢牌增伤".into()],
                    1,
                    false,
                ),
            ],
        });
        assert_eq!(requirements(&ledger.progress_rows()).unwrap().len(), 4);
        for (id, fact) in [
            (
                "a",
                GoalFact::Gear {
                    slot: GearSlot::Armor,
                    name: "乙".into(),
                    quality: None,
                    unknown: false,
                },
            ),
            ("b", GoalFact::Card("独立甲".into())),
            ("c", GoalFact::Card("独立乙".into())),
            (
                "d",
                GoalFact::Engraving {
                    slot: GearSlot::Armor,
                    name: "必选".into(),
                    in_place: true,
                },
            ),
        ] {
            assert!(
                ledger
                    .receive(GoalReceipt {
                        id: id.into(),
                        actor: Some(GoalActor::Middle),
                        confirmed: true,
                        fact
                    })
                    .unwrap()
            );
        }
        assert_eq!(
            requirements(&ledger.progress_rows()).unwrap(),
            BTreeMap::from([
                ("防具 · 甲 / 乙".into(), 0),
                ("卡牌 · 独立甲".into(), 0),
                ("卡牌 · 独立乙 ×2".into(), 1),
                ("装备刻印 · 必选".into(), 0),
            ])
        );
        assert_eq!(ledger.item(GoalKind::Card).unwrap().required_remaining(), 1);
        assert_eq!(ledger.item(GoalKind::Card).unwrap().remaining(), 2);
        ledger.set_progress_unknown(true);
        assert_eq!(requirements(&ledger.progress_rows()), None);
    }

    #[test]
    #[ignore = "set SUGAR_AUDIT_STATISTICS to a local statistics.json for read-only replay"]
    fn player_archive_read_only_replay() {
        let path = std::env::var_os("SUGAR_AUDIT_STATISTICS").unwrap();
        let snapshot = StatisticsSnapshot::from_archive(&std::fs::read(path).unwrap()).unwrap();
        let serialized = serde_json::to_value(snapshot.page(0)).unwrap();
        let restored =
            StatisticsSnapshot::from_archive(&snapshot.archive_bytes().unwrap()).unwrap();
        assert_eq!(serialized, serde_json::to_value(restored.page(0)).unwrap());
        let totals = &serialized["insights"];
        let outcomes = totals["results"].as_array().unwrap();
        let exits = totals["earlyExits"].as_array().unwrap();
        for field in ["count", "elapsedMs"] {
            assert_eq!(
                exits
                    .iter()
                    .map(|r| r[field].as_u64().unwrap())
                    .sum::<u64>(),
                outcomes
                    .iter()
                    .filter(|r| matches!(
                        r["result"].as_str(),
                        Some("abandoned" | "restarted" | "stopped")
                    ))
                    .map(|r| r[field].as_u64().unwrap())
                    .sum::<u64>()
            );
        }
        println!("earlyExits={}", totals["earlyExits"]);
        assert_eq!(
            outcomes
                .iter()
                .map(|r| r["count"].as_u64().unwrap())
                .sum::<u64>(),
            serialized["totalRounds"]
        );
        assert_eq!(
            outcomes
                .iter()
                .map(|r| r["elapsedMs"].as_u64().unwrap())
                .sum::<u64>(),
            totals["elapsedMs"]
        );
        println!(
            "rounds={} totalMs={} rate={} assessed={} outcomes={}",
            serialized["totalRounds"],
            totals["elapsedMs"],
            totals["qualifiedPerHour"],
            totals["assessedRounds"],
            totals["results"]
        );
    }
}
