use std::sync::atomic::{AtomicUsize, Ordering};

use sugar_core::{
    ActionTag, EngineConfig, EventQuotas, GoalActor, GoalConfig, GoalSection, GoalStatus,
    ReceiptEvidence,
};
use sugar_driver::{Delivery, InputFailure, Operation, Point, Swipe};

use super::*;

#[test]
fn mumu_player_12_finds_its_manager_and_uses_the_bundled_adb() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Netease/MuMu Player 12");
    let shell = root.join("shell");
    std::fs::create_dir_all(&shell).unwrap();
    for file in ["MuMuManager.exe", "adb.exe"] {
        std::fs::write(shell.join(file), []).unwrap();
    }
    let install = MuMuInstallation::discover_at(&root).unwrap();
    let serial = "127.0.0.1:16384";
    let adb = std::path::Path::new("adb");
    assert!(needs_local_adb(adb, serial, None));
    assert!(!needs_local_adb(adb, serial, Some(shell.as_os_str())));
    assert!(!needs_local_adb(&shell.join("adb.exe"), serial, None));
    assert!(needs_local_adb(adb, "emulator-5554", None));
    assert!(!needs_local_adb(
        adb,
        "emulator-5554",
        Some(shell.as_os_str())
    ));
    assert!(!needs_local_adb(
        &shell.join("adb.exe"),
        "emulator-5554",
        None
    ));
    for serial in [
        "emulator-5555",
        "emulator-05554",
        "emulator-65536",
        "emulator-+5554",
    ] {
        assert!(!needs_local_adb(adb, serial, None));
    }
    assert!(!needs_local_adb(adb, "192.168.0.1:16384", None));
    assert!(display_driver_error(DriverError::Transport("ADB process spawn")).contains("adb.exe"));
    assert_eq!(
        bundled_mumu_adb(&install, "adb".into()),
        shell.canonicalize().unwrap().join("adb.exe")
    );
    assert_eq!(
        bundled_mumu_adb(&install, "custom/adb.exe".into()),
        PathBuf::from("custom/adb.exe")
    );
}

#[test]
fn ld_listing_rejects_an_old_list_or_a_stopped_instance() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["dnplayer.exe", "dnconsole.exe"] {
        std::fs::write(tmp.path().join(name), []).unwrap();
    }
    let listing = LdListing {
        id: 2,
        installation: LdInstallation::discover(Some(tmp.path())).unwrap(),
        instances: vec![
            LdInstance {
                id: 9,
                name: "刷档实例".into(),
                running: true,
                pid: Some(90),
                backend_pid: Some(91),
                size: Some([720, 1280]),
                dpi: Some(320),
            },
            LdInstance {
                id: 4,
                name: "未启动".into(),
                running: false,
                pid: None,
                backend_pid: None,
                size: None,
                dpi: None,
            },
        ],
    };
    assert!(listing.select(Some(1), 9).is_err());
    assert!(listing.select(Some(2), 4).is_err());
    assert!(listing.select(Some(2), 0).is_err());
    assert_eq!(listing.select(Some(2), 9).unwrap().id, 9);
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "requires a running local LDPlayer instance and national runtime assets; sends no inputs"]
async fn ld_live_desktop_attach_disconnect_and_reconnect() {
    let runtime = PathBuf::from(std::env::var_os("SUGAR_LDPLAYER_SMOKE_RUNTIME").unwrap());
    let id: u32 = std::env::var("SUGAR_LDPLAYER_SMOKE_INDEX")
        .unwrap()
        .parse()
        .unwrap();
    let assets = Assets::load_runtime(&runtime).unwrap();
    let settings = SugarSettings::defaults(&SettingsCatalog::new(&assets).unwrap()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let desktop = RuntimeManager::for_mode(tmp.path().join("logs"), false);
    let started = Instant::now();
    let list = desktop.list_ld_instances(None).await.unwrap();
    let row = list.instances.iter().find(|row| row.id == id).unwrap();
    assert!(row.running);
    println!(
        "LDPlayer query: {} ms, {} instance(s)",
        started.elapsed().as_millis(),
        list.instances.len()
    );
    let mut session = None;
    for mode in [ConnectionMode::ReadOnly, ConnectionMode::InputEnabled] {
        let request = ConnectRequest {
            mode,
            ..serde_json::from_value(json!({
                "source": "ldPlayer", "instanceId": id, "instanceListId": list.list_id, "approved": true,
            })).unwrap()
        };
        let start = Instant::now();
        let snapshot = desktop
            .connect(
                request,
                runtime.clone(),
                settings.clone(),
                None,
                WatchdogPolicy::Pause,
                RunLimit::default(),
            )
            .await
            .unwrap();
        println!(
            "LDPlayer {mode:?}: connect {} ms, first capture {:?} ms, source {:?}",
            start.elapsed().as_millis(),
            snapshot.frame_ms,
            snapshot.source_size
        );
        assert_eq!(snapshot.driver_source, Some(DeviceSource::LdPlayer));
        let device_label = snapshot.device_label.as_deref().unwrap();
        assert!(device_label.contains(&row.name) && device_label.ends_with(&format!("（{id}）")));
        assert_eq!(snapshot.mode, Some(mode));
        assert!(matches!(
            snapshot.source_size,
            Some([720, 1280] | [1280, 720])
        ));
        assert!(desktop.preview().await.unwrap().is_some());
        assert!(snapshot.session_id.is_some());
        assert_ne!(snapshot.session_id, session);
        session = snapshot.session_id;
        desktop.disconnect().await.unwrap();
        assert!(desktop.preview().await.unwrap().is_none());
    }
}

#[test]
fn scene_and_log_show_battle_transitions_while_diagnostics_keep_unknown() {
    use sugar_core::FrameSnapshot;
    use sugar_runner::{RunEvent, SceneTransition};

    let mut diagnosis = Diagnosis {
        frame: FrameSnapshot::unknown(19, None),
        transition: Some(SceneTransition::Battle),
        source_size: [1280, 720],
        proof: None,
        missing: vec![],
        input_rotation: None,
        ocr_available: false,
        evidence: None,
        last_decision: None,
        timing: None,
    };
    let mut snapshot = RuntimeSnapshot::default();
    for (phase, name, detail) in [
        (
            Some(SceneTransition::Battle),
            "战斗画面切换中",
            "战斗画面切换中",
        ),
        (None, "未知画面", "识别到 未知画面"),
    ] {
        diagnosis.transition = phase;
        snapshot.use_diagnosis(&diagnosis, Some(5.0));
        let event = RuntimeEvent::from_runner(RunEvent::PageObserved {
            diagnosis: Arc::new(diagnosis.clone()),
            frame_ms: 5.0,
        })
        .unwrap();
        assert_eq!(snapshot.page_name, Some(name));
        assert_eq!(event.detail, detail);
        assert_eq!(event.data["sceneTransition"], json!(phase));
        assert_eq!(event.data["pageId"], 5);
        assert_eq!(event.data["quality"], "Unknown");
        assert_eq!(diagnostics::frame_description(&diagnosis)["pageId"], 5);
    }
}

#[test]
fn scene_time_follows_the_capture_across_runner_updates() {
    let mut snapshot = RuntimeSnapshot::default();
    let mut status = runner_status(RunState::Running, Vec::new());
    let frame = |sequence, capture_end_us| {
        Arc::new(Diagnosis {
            frame: sugar_core::FrameSnapshot::unknown(sequence, None),
            transition: None,
            source_size: [1280, 720],
            proof: None,
            missing: vec![],
            input_rotation: None,
            ocr_available: false,
            evidence: None,
            last_decision: None,
            timing: Some(Arc::new(FrameTiming {
                session_start_unix_us: 1_000_000,
                capture_end_us,
                ..Default::default()
            })),
        })
    };
    for (diagnosis, expected) in [
        (Some(frame(1, 120)), 1_000_120),
        (None, 1_000_120),
        (Some(frame(2, 7_000_000)), 8_000_000),
    ] {
        status.diagnosis = diagnosis;
        snapshot.use_runner(&status);
        assert_eq!(json!(snapshot)["capturedAtUnixUs"], expected);
    }
}

#[test]
fn action_and_delivery_are_localized_in_the_console_and_log() {
    use super::model::RuntimeDecision;
    use sugar_core::{
        ActionIntent, AttemptId, DeliveryReport, EngineStep, InputCommand, LogicalPoint, PageVisit,
    };
    use sugar_runner::RunEvent;

    let step = EngineStep::Act(ActionIntent {
        attempt: AttemptId(1),
        action: ActionTag::CodexEnter,
        input: InputCommand::Tap(LogicalPoint::new(1050, 649)),
        visit: PageVisit(1),
        transaction: None,
    });
    assert_eq!(
        RuntimeDecision::from_step(&step, None, None).text,
        "进入零式探索"
    );
    let event = RuntimeEvent::from_runner(RunEvent::Decision(step, None, None, None)).unwrap();
    assert_eq!(event.detail, "进入零式探索");
    assert_eq!(event.data["actionName"], event.detail);
    let delivery = RuntimeEvent::from_runner(RunEvent::Delivery {
        attempt: AttemptId(1),
        report: DeliveryReport::Sent,
    })
    .unwrap();
    assert_eq!(delivery.detail, "已送达");
    assert_eq!(ControlAction::Start.label(), "开始运行");
}

#[test]
fn mask_action_log_identifies_which_refresh_and_why() {
    use sugar_core::{
        ActionIntent, AttemptId, EngineStep, FrameSnapshot, InputCommand, LogicalPoint, PageId,
        PageVisit,
    };
    use sugar_runner::{Diagnosis, RunEvent};
    for (page, label, n) in [
        (PageId::MaskOffer, "刷新面具本体", 1),
        (PageId::MaskEngraving, "刷新面具刻印", 3),
    ] {
        let step = EngineStep::Act(ActionIntent {
            attempt: AttemptId(2),
            action: ActionTag::MaskRefresh,
            input: InputCommand::Tap(LogicalPoint::new(100, 100)),
            visit: PageVisit(1),
            transaction: None,
        });
        let diagnosis = Arc::new(Diagnosis {
            frame: FrameSnapshot::known(120, page),
            transition: None,
            source_size: [1280, 720],
            proof: None,
            missing: Vec::new(),
            input_rotation: None,
            ocr_available: true,
            evidence: Some(Arc::new(
                json!({"kind":"mask","targetActor":"Middle","refreshRemaining":n,"maskReason":"未命中目标"}),
            )),
            last_decision: None,
            timing: None,
        });
        let event =
            RuntimeEvent::from_runner(RunEvent::Decision(step, None, None, Some(diagnosis)))
                .unwrap();
        assert_eq!(
            event.detail,
            format!("{label} · 中位 · 未命中目标 · 操作前剩{n}次")
        );
        assert_eq!(event.data["actionName"], label);
        assert_eq!(event.data["maskDetail"], event.detail);
        assert_eq!(event.data["frame"]["evidence"]["refreshRemaining"], n);
    }
}

#[test]
fn cancelled_paid_refresh_log_includes_the_frame_and_ownership_blocker() {
    use sugar_core::{
        ActionIntent, AttemptId, EngineStep, FrameSnapshot, InputCommand, LogicalPoint, PageId,
        PageVisit,
    };
    use sugar_runner::{Diagnosis, RunEvent};

    let step = EngineStep::Act(ActionIntent {
        attempt: AttemptId(18),
        action: ActionTag::DismissModal,
        input: InputCommand::Tap(LogicalPoint::new(445, 456)),
        visit: PageVisit(4),
        transaction: None,
    });
    let evidence = Arc::new(json!({
        "kind": "dialog",
        "ocrLines": ["确定要消耗信用点更新商品吗？"],
        "safeCancelPoint": [445, 456],
        "shopPaidRefreshText": true,
        "modalDecision": {"shopOwnership": {"blockers": ["删卡流程仍占用"]}},
    }));
    let diagnosis = Arc::new(Diagnosis {
        frame: FrameSnapshot::known(120, PageId::Confirmation),
        transition: None,
        source_size: [1280, 720],
        proof: Some("rule-source:504".into()),
        missing: Vec::new(),
        input_rotation: None,
        ocr_available: true,
        evidence: Some(evidence),
        last_decision: Some(Arc::new(sugar_runner::FrameDecision {
            sequence: 120,
            verified_event_board: None,
            confirmed_receipt: false,
            domain: sugar_core::round::DecisionDomain::Modal,
            step: step.clone(),
            modal_evidence: None,
        })),
        timing: None,
    });
    let event =
        RuntimeEvent::from_runner(RunEvent::Decision(step, None, None, Some(diagnosis))).unwrap();
    assert_eq!(event.detail, "取消付费刷新 · 删卡流程仍占用");
    assert_eq!(event.data["frame"]["sequence"], 120);
    assert_eq!(event.data["frame"]["decisionDomain"], "弹窗网关");
    assert_eq!(
        event.data["frame"]["evidence"]["ocrLines"][0],
        "确定要消耗信用点更新商品吗？"
    );
    assert_eq!(
        event.data["frame"]["evidence"]["modalDecision"]["shopOwnership"]["blockers"][0],
        "删卡流程仍占用"
    );
    assert_eq!(event.data["pageVisit"], 4);

    let mut fresh = event.data["frame"]["evidence"].clone();
    fresh["modalDecision"] = Value::Null;
    let fresh = Diagnosis {
        frame: FrameSnapshot::known(121, PageId::Confirmation),
        transition: None,
        source_size: [1280, 720],
        proof: None,
        missing: Vec::new(),
        input_rotation: None,
        ocr_available: true,
        evidence: Some(Arc::new(fresh)),
        last_decision: Some(Arc::new(sugar_runner::FrameDecision {
            sequence: 120,
            verified_event_board: None,
            confirmed_receipt: false,
            domain: sugar_core::round::DecisionDomain::Modal,
            step: EngineStep::Wait(sugar_core::WaitReason::Idle),
            modal_evidence: Some(Arc::new(event.data["frame"]["evidence"].clone())),
        })),
        timing: None,
    };
    let saved = diagnostics::frame_description(&fresh);
    assert_eq!(saved["sequence"], 121);
    assert_eq!(saved["lastDecision"]["sourceSequence"], 120);
    assert_eq!(saved["lastDecision"]["domain"], "弹窗网关");
    assert_eq!(saved["lastDecision"]["forSavedFrame"], false);
    assert_eq!(
        saved["lastDecision"]["previousFrameEvidence"]["modalDecision"]["shopOwnership"]["blockers"]
            [0],
        "删卡流程仍占用"
    );
}

fn fake_instance(id: u32, running: bool) -> InstanceInfo {
    InstanceInfo {
        id,
        running,
        process_started: running,
        name: "fixture".into(),
        android_version: "13".into(),
        adb_host_ip: Some(std::net::Ipv4Addr::LOCALHOST.into()),
        adb_port: Some(16384),
        pid: None,
    }
}

pub(super) fn fixture_round() -> Round {
    Round::new(
        EngineConfig::default(),
        RoundConfig::default(),
        empty_goals(),
        0,
    )
}

fn empty_goals() -> GoalLedger {
    GoalLedger::new(GoalConfig {
        actor: GoalActor::Top,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3: false,
        targets: Vec::new(),
        quotas: EventQuotas::default(),
    })
}

pub(super) fn runner_status(state: RunState, pending: Vec<ReceiptEvidence>) -> RunStatus {
    RunStatus {
        run_start_us: None,
        confirmed_run_page: None,
        battle: None,
        route_navigation: true,
        state,
        mode: RunMode::Debug,
        page: None,
        status: GoalStatus::Running,
        completed_rounds: 0,
        consecutive_rounds: 0,
        consecutive_limit: 0,
        qualified_saves: 0,
        entry_stop: None,
        qualified_limit: 0,
        continue_after_goal: false,
        plan: Arc::new(sugar_core::strategy::BuildPlan::from_round(&Round::new(
            EngineConfig::default(),
            RoundConfig::default(),
            empty_goals(),
            0,
        ))),
        statistics: sugar_runner::StatisticsSnapshot::default(),
        checkpoint: 0.0,
        quotas: EventQuotas::default(),
        ledger: Arc::new(empty_goals()),
        pause: None,
        pending,
        diagnosis: None,
        latest_image: None,
        frame_ms: None,
        route_chart: None,
    }
}

#[test]
fn statistics_reports_verified_rounds_while_stopped() {
    let mut view = RunStatus {
        completed_rounds: 5,
        consecutive_rounds: 2,
        ..runner_status(RunState::Stopped, Vec::new())
    };
    view.statistics.elapsed_ms = Some(5_025_000);
    view.statistics.round_elapsed_ms = Some(653_000);
    let mut snapshot = RuntimeSnapshot::default();
    snapshot.use_runner(&view);
    let snapshot = serde_json::to_value(snapshot).unwrap();
    assert_eq!(snapshot["completedRounds"], 5);
    assert_eq!(snapshot["consecutiveRounds"], 2);
    assert_eq!(snapshot["elapsedMs"], 5_025_000);
    assert_eq!(snapshot["roundElapsedMs"], 653_000);
}

#[tokio::test]
async fn statistics_monitor_persists_progress_for_a_disconnected_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("statistics.json");
    let store = Arc::new(StatisticsStore::open(path.clone()));
    let (send, status) = watch::channel(runner_status(RunState::Running, Vec::new()));
    let (events, messages) = broadcast::channel(4);
    let display = Arc::new(StdMutex::new(Display {
        snapshot: RuntimeSnapshot::default(),
        image: None,
        history: diagnostics::History::default(),
    }));
    let worker = tokio::spawn(monitor_runner(
        status,
        messages,
        display,
        EventSink::new(tmp.path().join("logs")),
        Some(store),
        None,
    ));
    let archive = json!({
        "version": 1,
        "rounds": [{
            "number": 1, "mode": "S5", "map": null, "startedAtMs": 1_790_000_000_000u64,
            "elapsedMs": 83_000, "result": "stopped", "reason": null, "storage": null,
            "groups": [{"label": "王国", "total": 2, "remaining": 1}],
            "targets": [{"category": "记忆", "name": "王国", "received": 1}],
            "removed": 1, "copied": 0
        }],
        "unfinished": null
    });
    let statistics =
        sugar_runner::StatisticsSnapshot::from_archive(&serde_json::to_vec(&archive).unwrap())
            .unwrap();
    send.send_replace(RunStatus {
        statistics,
        ..runner_status(RunState::Stopped, Vec::new())
    });
    drop(send);
    drop(events);
    worker.await.unwrap();

    let mut reopened = RuntimeManager::for_mode(tmp.path().join("logs"), false);
    reopened.statistics = Some(Arc::new(StatisticsStore::open(path.clone())));
    let page = reopened.statistics_page(0, false, 0).await;
    assert_eq!(page["rounds"][0]["groups"][0]["remaining"], 1);
    assert_eq!(page["rounds"][0]["targets"][0]["received"], 1);
    assert_eq!(page["storageRate"]["verifiedRounds"], 0);
    assert_eq!(page["activeRound"], Value::Null);

    std::fs::write(&path, b"invalid archive").unwrap();
    let damaged = StatisticsStore::open(path.clone());
    damaged.stage(damaged.snapshot());
    assert!(damaged.flush().is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"invalid archive");
}

#[test]
fn statistics_a_detached_old_writer_cannot_replace_a_new_sessions_archive() {
    // Occupy the first monitor's blocking pool. Dropping the monitor detaches
    // the queued disk operation; a reconnected monitor gets to save first.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("statistics.json");
    let store = Arc::new(StatisticsStore::open(path.clone()));
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .build()
            .unwrap()
    };
    let old = runtime();
    let (release, wait) = std::sync::mpsc::channel();
    let blocker = old.spawn_blocking(move || {
        let _ = wait.recv();
    });
    old.block_on(async {
        let test = StatisticsReplay::new(tmp.path(), store.clone());
        test.publish(1).await;
        test.worker.abort();
        let _ = test.worker.await;
    });
    runtime().block_on(async {
        let test = StatisticsReplay::new(tmp.path(), store.clone());
        test.publish(2).await;
        drop(test.send);
        test.worker.await.unwrap();
    });
    assert_eq!(stored_round(&store), 2);
    release.send(()).unwrap();
    old.block_on(blocker).unwrap();
    old.block_on(old.spawn_blocking(|| {})).unwrap();
    assert_eq!(stored_round(&StatisticsStore::open(path)), 2);
    assert_eq!(stored_round(&store), 2);
}

struct StatisticsReplay {
    send: watch::Sender<RunStatus>,
    display: Arc<StdMutex<Display>>,
    worker: JoinHandle<()>,
}

impl StatisticsReplay {
    fn new(tmp: &std::path::Path, store: Arc<StatisticsStore>) -> Self {
        let (send, status) = watch::channel(runner_status(RunState::Running, vec![]));
        let (_, messages) = broadcast::channel(4);
        let display = Arc::new(StdMutex::new(Display {
            snapshot: RuntimeSnapshot::default(),
            image: None,
            history: diagnostics::History::default(),
        }));
        let worker = tokio::spawn(monitor_runner(
            status,
            messages,
            display.clone(),
            EventSink::new(tmp.join("logs")),
            Some(store),
            None,
        ));
        Self {
            send,
            display,
            worker,
        }
    }

    async fn publish(&self, number: u64) {
        let archive = json!({
            "version": 1, "unfinished": null, "rounds": [{
                "number": number, "mode": "S3", "map": null, "startedAtMs": 0,
                "elapsedMs": 100, "result": "stopped", "groups": [], "targets": [],
                "removed": 0, "copied": 0
            }]
        });
        self.send.send_replace(RunStatus {
            completed_rounds: number,
            statistics: sugar_runner::StatisticsSnapshot::from_archive(
                &serde_json::to_vec(&archive).unwrap(),
            )
            .unwrap(),
            ..runner_status(RunState::Paused, Vec::new())
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while lock(&self.display).snapshot.completed_rounds != number {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}

fn stored_round(store: &StatisticsStore) -> u64 {
    serde_json::to_value(store.snapshot().page(0)).unwrap()["rounds"][0]["number"]
        .as_u64()
        .unwrap()
}

#[tokio::test]
async fn statistics_recovers_from_one_disk_error_even_while_paused() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("statistics.json");
    let store = Arc::new(StatisticsStore::open(path.clone()));
    std::fs::create_dir(&path).unwrap();
    let test = StatisticsReplay::new(tmp.path(), store.clone());
    test.publish(3).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while store.error().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(stored_round(&store), 3);
    std::fs::remove_dir(&path).unwrap();
    // No further status update will arrive while the operator is paused.
    tokio::time::timeout(Duration::from_secs(4), async {
        while store.error().is_some() || !path.is_file() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("temporary disk errors must not permanently skip the last save");
    assert_eq!(stored_round(&StatisticsStore::open(path)), 3);
    drop(test.send);
    test.worker.await.unwrap();
}

#[test]
fn route_chart_exports_real_edges_and_resets_when_runner_releases_the_map() {
    use sugar_core::{
        route_map::{MapTile, RouteNode},
        route_survey::MapView,
        route_survey_runtime::RouteChart,
    };
    let tile = |kind| {
        Some(MapTile {
            kind,
            reward: Default::default(),
        })
    };
    let mut board = MapView {
        start: Some((0, 2)),
        columns: vec![
            [None, tile(RouteNode::Empty), None, None, None],
            [
                tile(RouteNode::Battle),
                None,
                tile(RouteNode::Event),
                None,
                None,
            ],
        ],
        links: [((0, 2), [(1, 1), (1, 3)].into())].into(),
        boss_from: [(1, 1), (1, 3)].into(),
    };
    board.columns[1][0].as_mut().unwrap().reward.mask_body = true;
    let mut status = runner_status(RunState::Running, vec![]);
    status.route_chart = Some(RouteChart {
        board: Arc::new(board),
        current: Some((0, 2)),
        planned: Arc::from([(1, 3)]),
        season: sugar_core::seasons::Season::S3,
        partial: true,
    });
    let mut snapshot = RuntimeSnapshot::default();
    snapshot.use_runner(&status);
    let json = serde_json::to_value(&snapshot).unwrap();
    let chart = &json["routeChart"];
    assert_eq!(chart["columns"], 3);
    assert_eq!(chart["partial"], true);
    assert_eq!(
        chart["nodes"][0],
        serde_json::json!({"point":[0,2],"kind":"start","seasonReward":null})
    );
    assert_eq!(chart["nodes"][1]["seasonReward"], "面具奖励");
    assert_eq!(
        chart["nodes"][3],
        serde_json::json!({"point":[2,3],"kind":"boss","seasonReward":null})
    );
    assert_eq!(chart["links"].as_array().unwrap().len(), 4);
    assert_eq!(
        chart["planned"],
        serde_json::json!([[0, 2], [1, 3], [2, 3]])
    );
    status.route_chart = None;
    snapshot.use_runner(&status);
    assert!(snapshot.route_chart.is_none());
}

#[test]
#[ignore = "requires the local M6 runtime ZIP and pinned settings codes"]
fn reconnect_reads_saved_targets_affixes_and_runtime_options() {
    use sugar_core::{
        codex_affixes::{AffixExclusions, AffixFamily},
        route_events::OpeningPolicy,
        settings::SettingsProfile,
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = std::env::var_os("SUGAR_REPLAY_RUNTIME")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("artifacts/m6/runtime-data.zip"));
    let assets = sugar_assets::Assets::load_runtime(&path).unwrap();
    let catalog = SettingsCatalog::new(&assets).unwrap();
    let codes = std::env::var_os("SUGAR_REPLAY_NEUTRAL_SETTINGS")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("artifacts/replay-fixtures/m6_neutral_settings.json"));
    let fixtures: Vec<Value> = serde_json::from_slice(&std::fs::read(codes).unwrap()).unwrap();
    let case = fixtures
        .iter()
        .find(|row| row["expected"]["openingEvent"] == "neutral-card")
        .unwrap();
    let profile =
        SettingsProfile::import_ds1(case["code"].as_str().unwrap(), None, &catalog).unwrap();
    let active =
        serde_json::from_slice::<Value>(&profile.settings().encode_active().unwrap()).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let settings = crate::settings::LocalSettings::new(folder.path().to_path_buf());
    settings.action(&assets, "save", active.clone()).unwrap();
    let first = prepare(
        path.clone(),
        settings.active(&assets).unwrap(),
        None,
        RunLimit::default(),
    )
    .unwrap();

    let mut edited = active;
    for (option, value) in [
        ("saveClearedRuns", json!(true)),
        ("shopRefreshLimit", json!(true)),
        ("shopRefreshMinimum", json!(320)),
        ("eventCopyGoal", json!(1)),
        ("codexAffixExclusions", json!({"decay": 3})),
    ] {
        edited["runOptions"][option] = value;
    }
    settings.action(&assets, "save", edited).unwrap();
    let next = prepare(
        path,
        settings.active(&assets).unwrap(),
        None,
        RunLimit {
            count: 2,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!first.rules.common.save_cleared_runs);
    assert_eq!(first.rules.entry.complete_rounds, 0);
    assert!(next.rules.common.save_cleared_runs);
    assert_eq!(next.rules.entry.complete_rounds, 0);
    assert_eq!(next.requested_limit.count, 2);
    assert_eq!(
        next.rules.routes.event.opening_policy,
        OpeningPolicy::NeutralCard
    );
    assert_eq!(next.rules.routes.shop.refresh_minimum, Some(320));
    assert_eq!(
        next.rules.codex.codex_exclusions,
        AffixExclusions::new([(AffixFamily::Decay, 3)])
    );
    assert!(next.rules.routes.event.smart);
    assert_eq!(next.goals.quota_remaining().copy, 1);
    assert_eq!(next.goals.card_progress().len(), 3);
}

#[test]
fn instance_selection_rejects_missing_and_stopped_devices() {
    let id = 3;
    let row = model::InstanceRow::from(select_instance(&[fake_instance(id, true)], id).unwrap());
    assert_eq!(row.id, id);
    assert_eq!(row.adb_port, Some(16384));
    assert_eq!(row.adb_serial.as_deref(), Some("127.0.0.1:16384"));
    assert!(select_instance(&[fake_instance(id, false)], id).is_err());
    assert!(select_instance(&[fake_instance(id + 1, true)], id).is_err());
}

#[test]
fn mumu_selection_is_tied_to_the_displayed_list_even_when_ids_overlap() {
    let temp = tempfile::tempdir().unwrap();
    let list = |id, root: &str| {
        let path = temp.path().join(root);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("mumu-cli.exe"), []).unwrap();
        MuMuListing {
            id,
            installation: MuMuInstallation::discover_at(path).unwrap(),
            instances: vec![fake_instance(1, true)],
        }
    };
    let first = list(1, "A");
    let second = list(2, "B");
    assert_ne!(first.installation.root(), second.installation.root());
    assert!(first.select(Some(1), 1).is_ok());
    assert!(second.select(Some(1), 1).is_err());
    assert!(second.select(None, 1).is_err());
    assert!(second.select(Some(2), 1).is_ok());
}

#[test]
fn mumu_discovery_and_query_failures_keep_their_own_player_messages() {
    for (error, expected) in [
        (
            DriverError::BackendUnavailable("MuMu installation"),
            InstanceIssue::MissingInstallation,
        ),
        (
            DriverError::BackendUnavailable("MuMu installation directory"),
            InstanceIssue::InvalidDirectory,
        ),
        (
            DriverError::BackendUnavailable("mumu-cli.exe"),
            InstanceIssue::MissingManager,
        ),
        (
            DriverError::BackendUnavailable("multiple MuMu installations"),
            InstanceIssue::AmbiguousInstallation,
        ),
    ] {
        assert_eq!(InstanceIssue::discovery(error), expected);
    }
    for (error, expected) in [
        (DriverError::DeadlineExceeded, InstanceIssue::Timeout),
        (
            DriverError::Transport("invalid MuMu instance JSON"),
            InstanceIssue::UnsupportedResponse,
        ),
        (
            DriverError::Transport("MuMu instance query failed"),
            InstanceIssue::QueryFailed,
        ),
    ] {
        assert_eq!(InstanceIssue::query(error), expected);
    }
}

#[test]
fn read_only_is_default_and_acceptance_rejects_input_even_when_approved() {
    let request: ConnectRequest = serde_json::from_value(json!({"source": "adb"})).unwrap();
    assert_eq!(
        requested_access(&request, true).unwrap(),
        DriverAccess::ReadOnly
    );
    let request = ConnectRequest {
        mode: ConnectionMode::InputEnabled,
        ..request
    };
    assert!(requested_access(&request, false).is_err());
    let request = ConnectRequest {
        approved: true,
        ..request
    };
    assert!(requested_access(&request, true).is_err());
    assert_eq!(
        requested_access(&request, false).unwrap(),
        DriverAccess::InputEnabled
    );
}

#[test]
fn mayor_position_commands_are_only_available_at_an_unresolved_formation() {
    let mut view = runner_status(RunState::Paused, vec![]);
    let mut snapshot = RuntimeSnapshot::default();
    for (name, actor) in [
        ("cultivateTop", GoalActor::Top),
        ("cultivateMiddle", GoalActor::Middle),
        ("cultivateBottom", GoalActor::Bottom),
    ] {
        let request: ControlRequest = serde_json::from_value(json!({"action":name})).unwrap();
        view.pause = Some(sugar_core::PauseReason::FormationPosition);
        snapshot.use_runner(&view);
        assert!(snapshot.choose_cultivation);
        assert!(
            matches!(plan_control(&view, &request), Ok(Control::ResumeWithPosition(a)) if a == actor)
        );
        view.pause = Some(sugar_core::PauseReason::FormationBlocked("请检查编队"));
        snapshot.use_runner(&view);
        assert!(!snapshot.choose_cultivation);
        assert!(plan_control(&view, &request).is_err());
    }
}

#[test]
fn pending_receipts_are_diagnostic_even_when_the_dice_guard_pauses() {
    let evidence = ReceiptEvidence {
        transaction: sugar_core::TransactionId(u64::MAX),
        action: ActionTag::RemovalConfirm,
    };
    let view = RunStatus {
        pause: Some(sugar_core::PauseReason::CrystalSpendGuardBlocked),
        ..runner_status(RunState::Paused, vec![evidence])
    };
    let request = ControlRequest {
        action: ControlAction::Resume,
        battle: Default::default(),
    };
    assert!(matches!(plan_control(&view, &request), Ok(Control::Resume)));
    let mut snapshot = RuntimeSnapshot::default();
    snapshot.use_runner(&view);
    assert_eq!(
        snapshot.pause,
        Some(model::pause_label(
            sugar_core::PauseReason::CrystalSpendGuardBlocked
        ))
    );
    assert_eq!(snapshot.pending.len(), 1);
    assert_eq!(snapshot.pending[0].id, "18446744073709551615");
    assert_eq!(snapshot.pending[0].action_name, "确认删卡");
}

#[tokio::test]
async fn pending_receipts_allow_pause_resume_stop_start_and_disconnect() {
    pending_controls(false).await;
}

#[tokio::test]
async fn y07_control_and_disconnect_do_not_wait_for_the_log_writer() {
    pending_controls(true).await;
}

async fn pending_controls(delayed: bool) {
    let temp = tempfile::tempdir().unwrap();
    let mut manager = RuntimeManager::for_mode(temp.path().to_path_buf(), false);
    let writer = delayed.then(|| {
        let platform =
            crate::platform::PlatformStore::open(temp.path().to_path_buf(), vec![], None, true)
                .unwrap();
        manager.events = manager.events.clone().with_incidents(Arc::new(platform));
        manager.events.delay_next_log_clear()
    });
    let evidence = ReceiptEvidence {
        transaction: sugar_core::TransactionId(87),
        action: ActionTag::PaidRewardConfirm,
    };
    let (control, mut commands) = mpsc::channel(4);
    let (statuses, status) = watch::channel(runner_status(RunState::Running, vec![evidence]));
    let (events, incoming) = broadcast::channel(4);
    let mut snapshot = RuntimeSnapshot::default();
    snapshot.use_runner(&status.borrow());
    let display = Arc::new(StdMutex::new(Display {
        snapshot,
        image: None,
        history: diagnostics::History::default(),
    }));
    let monitor = tokio::spawn(monitor_runner(
        status.clone(),
        incoming,
        display.clone(),
        manager.events.clone(),
        None,
        None,
    ));
    // Each command must reach the runner with no separate receipt action.
    let runner = tokio::spawn(async move {
        for (command, state) in [
            (Control::Pause, RunState::Paused),
            (Control::Resume, RunState::Running),
            (Control::StopRun, RunState::Idle),
            (Control::Start, RunState::Running),
            (Control::Stop, RunState::Stopped),
        ] {
            let actual = commands.recv().await.unwrap();
            assert_eq!(
                std::mem::discriminant(&actual),
                std::mem::discriminant(&command)
            );
            statuses.send_replace(runner_status(state, vec![evidence]));
        }
        drop(events);
        fixture_round()
    });
    *manager.session.lock().await = Some(Session {
        mode: ConnectionMode::InputEnabled,
        display,
        preview: Arc::new(Mutex::new(None)),
        start_settings: None,
        events: manager.events.clone(),
        worker: Worker::Runner {
            control,
            status: status.clone(),
            runner,
            monitor,
        },
    });
    let mut status = status;
    let mut clear = Box::pin(manager.clear_records(
        IncidentStore::new(temp.path().into()),
        Cleanup {
            logs: true,
            automatic: false,
            manual: false,
            collection: false,
        },
    ));
    let reply = if let Some(writer) = writer {
        Some(
            tokio::select! {reply=writer=>reply,_=&mut clear=>panic!("clear completed without writer")},
        )
    } else {
        manager.clear_logs().await.unwrap();
        None
    };
    tokio::time::timeout(Duration::from_secs(2), async {
        for (action, expected) in [
            (ControlAction::Pause, RunState::Paused),
            (ControlAction::Resume, RunState::Running),
            (ControlAction::Stop, RunState::Idle),
            (ControlAction::Start, RunState::Running),
        ] {
            manager
                .control(
                    ControlRequest {
                        action,
                        battle: Default::default(),
                    },
                    None,
                )
                .await
                .unwrap();
            await_status(&mut status, |view| view.state == expected)
                .await
                .unwrap();
        }
        manager.disconnect().await.unwrap();
        assert!(manager.snapshot().await.pending.is_empty());
    })
    .await
    .expect("controls blocked behind disk acknowledgement");
    if let Some(reply) = reply {
        reply
            .send(Err(std::io::Error::other("模拟磁盘错误")))
            .unwrap();
        let result = clear.await;
        assert!(!result.logs_cleared && result.failures[0].contains("模拟磁盘错误"));
    } else {
        assert!(manager.clear_logs().await.unwrap() > 0);
    }
}

#[tokio::test]
async fn disconnect_times_out_even_if_the_control_queue_is_full_and_aborts_both_tasks() {
    let temp = tempfile::tempdir().unwrap();
    let manager = RuntimeManager::for_mode(temp.path().to_path_buf(), false);
    let (control, commands) = mpsc::channel(1);
    control.try_send(Control::Pause).unwrap();
    let (statuses, status) = watch::channel(runner_status(RunState::Running, Vec::new()));
    let (runner_alive, runner_closed) = oneshot::channel::<()>();
    let (monitor_alive, monitor_closed) = oneshot::channel::<()>();
    let runner = tokio::spawn(async move {
        let _alive = (commands, statuses, runner_alive);
        std::future::pending::<Round>().await
    });
    let monitor = tokio::spawn(async move {
        let _alive = monitor_alive;
        std::future::pending::<()>().await;
    });
    *manager.session.lock().await = Some(Session {
        mode: ConnectionMode::InputEnabled,
        display: Arc::new(StdMutex::new(Display {
            snapshot: RuntimeSnapshot::default(),
            image: None,
            history: diagnostics::History::default(),
        })),
        preview: Arc::new(Mutex::new(None)),
        start_settings: None,
        events: manager.events.clone(),
        worker: Worker::Runner {
            control,
            status,
            runner,
            monitor,
        },
    });
    let result = tokio::time::timeout(
        CONTROL_TIMEOUT + Duration::from_secs(2),
        manager.disconnect(),
    )
    .await
    .unwrap();
    assert!(result.unwrap_err().contains("超时"));
    assert!(manager.session.lock().await.is_none());
    tokio::time::timeout(Duration::from_secs(1), async {
        assert!(runner_closed.await.is_err());
        assert!(monitor_closed.await.is_err());
    })
    .await
    .unwrap();
    assert!(manager.disconnect().await.is_ok());
}

#[test]
fn round_restart_enables_host_fallback_only_with_a_selected_serial() {
    for serial in [None, Some("127.0.0.1:16384".to_owned())] {
        let available = serial.is_some();
        for protect_qualified in [true, false] {
            let recovery = restart_for(
                ConnectionMode::InputEnabled,
                WatchdogPolicy::RestartRound { protect_qualified },
                serial
                    .clone()
                    .map(|serial| RestartGame::new("adb".into(), serial)),
            )
            .unwrap();
            let SessionRecovery::RestartRound {
                protect_qualified: enabled,
                fallback,
            } = recovery
            else {
                panic!("lost the session restart choice");
            };
            assert_eq!(enabled, protect_qualified);
            assert_eq!(fallback.is_some(), available);
        }
    }
}

#[test]
fn qualified_collapse_warns_that_gold_treatment_would_remove_the_save() {
    let reason = sugar_core::PauseReason::QualifiedCollapse;
    let event = RuntimeEvent::from_runner(sugar_runner::RunEvent::Decision(
        sugar_core::EngineStep::HoldForUser(reason),
        None,
        None,
        None,
    ))
    .unwrap();
    assert_eq!(event.kind, "pause");
    assert_eq!(event.data["reason"], "QualifiedCollapse");
    assert_eq!(event.detail, model::pause_label(reason));
    assert!(event.detail.contains("清除存档") && event.detail.contains("手动接管"));
}

#[test]
fn qualified_stall_explains_why_the_game_was_not_restarted() {
    let reason = sugar_core::PauseReason::QualifiedStall;
    let event = RuntimeEvent::from_runner(sugar_runner::RunEvent::Decision(
        sugar_core::EngineStep::HoldForUser(reason),
        None,
        None,
        None,
    ))
    .unwrap();
    assert_eq!(event.kind, "pause");
    assert_eq!(event.detail, model::pause_label(reason));
    assert!(event.detail.contains("已达标"));
    assert_eq!(event.data["reason"], "QualifiedStall");
}

struct CaptureOnly {
    fetches: Arc<AtomicUsize>,
}

#[tokio::test]
#[ignore = "requires a local runtime ZIP and recognition catalogs"]
async fn start_uses_saved_script_and_stop_keeps_the_same_device_session() {
    use sugar_core::{codex_entry::CodexTarget, entry::Chapter, seasons::Season};

    let assets_path = PathBuf::from(
        std::env::var_os("SUGAR_REPLAY_RUNTIME")
            .expect("set SUGAR_REPLAY_RUNTIME to a local runtime ZIP"),
    );
    let assets = sugar_assets::Assets::load_runtime(&assets_path).unwrap();
    let settings = SugarSettings::defaults(&SettingsCatalog::new(&assets).unwrap()).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let local = Arc::new(crate::settings::LocalSettings::new(
        temp.path().join("settings"),
    ));
    let mut edit: Value = serde_json::from_slice(&settings.encode_active().unwrap()).unwrap();
    let prepared = prepare(assets_path, settings, None, RunLimit::default()).unwrap();
    let mut manager = RuntimeManager::for_mode(temp.path().join("logs"), false);
    let store = Arc::new(StatisticsStore::open(temp.path().join("statistics.json")));
    store.stage(super::statistics::tests::history(3));
    manager.statistics = Some(store.clone());
    let frame = RgbaFrame::from_capture(vec![0; 1280 * 720 * 4], 1280, 720).unwrap();
    let driver = sugar_driver::ReplayDriver::new(vec![frame; 24], None).with_simulated_delivery([]);
    let session = manager
        .attach(
            driver,
            prepared,
            ConnectionMode::InputEnabled,
            None,
            SessionRecovery::Pause,
        )
        .await
        .unwrap();
    let Worker::Runner { status, .. } = &session.worker else {
        panic!("expected a runner");
    };
    let mut status = status.clone();
    *manager.session.lock().await = Some(session);
    let request = |action| ControlRequest {
        action,
        battle: Default::default(),
    };
    edit["values"]["c22"] = json!(1);
    edit["values"]["c23"] = json!(0);
    edit["values"]["c40"] = json!(8);
    edit["values"]["c42"] = json!(3);
    edit["runOptions"]["eventCopyGoal"] = json!(1);
    local.action(&assets, "save_script", edit.clone()).unwrap();
    manager
        .control(
            request(ControlAction::Start),
            Some((Arc::clone(&local), RunLimit::default())),
        )
        .await
        .unwrap();
    await_status(&mut status, |view| view.state == RunState::Running)
        .await
        .unwrap();
    assert_eq!(status.borrow().quotas.copy, 1);
    let first_start = status.borrow().run_start_us.expect("first task boundary");
    assert!(manager.clear_statistics().await.is_err());
    assert_eq!(manager.statistics_page(0, false, 0).await["totalRounds"], 3);
    manager
        .control(request(ControlAction::Stop), None)
        .await
        .unwrap();
    assert_eq!(status.borrow().state, RunState::Idle);
    manager.clear_statistics().await.unwrap();
    assert_eq!(manager.statistics_page(0, false, 0).await["totalRounds"], 0);
    assert_eq!(status.borrow().statistics.generation(), 1);
    assert_eq!(
        manager.snapshot().await.mode,
        Some(ConnectionMode::InputEnabled)
    );
    manager.route_navigation(false).await.unwrap();
    edit["values"]["c40"] = json!(9);
    edit["values"]["c42"] = json!(4);
    edit["runOptions"]["eventCopyGoal"] = json!(2);
    local.action(&assets, "save_script", edit).unwrap();
    manager
        .control(
            request(ControlAction::Start),
            Some((local, RunLimit::default())),
        )
        .await
        .unwrap();
    await_status(&mut status, |view| view.state == RunState::Running)
        .await
        .unwrap();
    assert_eq!(status.borrow().quotas.copy, 2);
    assert!(
        status
            .borrow()
            .run_start_us
            .is_some_and(|start| start > first_start)
    );
    assert_eq!(status.borrow().statistics.generation(), 1);
    assert_eq!(manager.statistics_page(0, false, 0).await["totalRounds"], 0);
    assert!(!status.borrow().route_navigation);
    manager
        .control(request(ControlAction::Stop), None)
        .await
        .unwrap();
    {
        let mut active = manager.session.lock().await;
        let Worker::Runner {
            control, runner, ..
        } = &mut active.as_mut().unwrap().worker
        else {
            panic!("expected the same runner");
        };
        control.send(Control::Stop).await.unwrap();
        let round = runner.await.unwrap();
        assert_eq!(round.config.entry.chapter, Chapter::Zero);
        assert_eq!(round.config.codex.target, CodexTarget::Map(9));
        assert_eq!(round.config.season.season, Season::S4);
        *active = None;
    }
    manager.disconnect().await.unwrap();
    assert_eq!(manager.snapshot().await.mode, None);
}

impl DeviceDriver for CaptureOnly {
    fn capture_rgba(&mut self) -> Operation<'_, RgbaFrame> {
        Box::pin(async {
            if self.fetches.fetch_add(1, Ordering::Relaxed) != 0 {
                return Err(DriverError::EndOfReplay);
            }
            RgbaFrame::from_capture(vec![100; 1280 * 720 * 4], 1280, 720)
                .map_err(|_| DriverError::InvalidFrame("fixture"))
        })
    }

    fn tap<'a>(&'a mut self, _point: Point, _delivery: &'a Delivery) -> Operation<'a, ()> {
        // A test failure would reveal any accidental forwarding by a read-only connection.
        panic!("read-only preview attempted a tap")
    }

    fn swipe_with_hold<'a>(
        &'a mut self,
        _gesture: Swipe<'a>,
        _delivery: &'a Delivery,
    ) -> Operation<'a, ()> {
        panic!("read-only preview attempted a swipe")
    }

    fn touch_up<'a>(&'a mut self, _delivery: &'a Delivery) -> Operation<'a, ()> {
        panic!("read-only preview attempted touch release")
    }

    fn foreground_package(&mut self) -> Operation<'_, Option<String>> {
        Box::pin(async { Err(DriverError::NotSent(InputFailure::InputDisabled)) })
    }
}

#[tokio::test]
async fn current_decision_updates_from_waits_without_logging_every_frame() {
    use sugar_core::{EngineStep, WaitReason};

    let temp = tempfile::tempdir().unwrap();
    let events = EventSink::new(temp.path().join("logs"));
    let mut logged = events.subscribe();
    let (status_tx, statuses) = watch::channel(runner_status(RunState::Running, Vec::new()));
    let (message_tx, messages) = broadcast::channel(8);
    let display = Arc::new(StdMutex::new(Display {
        snapshot: RuntimeSnapshot::default(),
        image: None,
        history: diagnostics::History::default(),
    }));
    let monitor = tokio::spawn(monitor_runner(
        statuses,
        messages,
        display.clone(),
        events,
        None,
        None,
    ));
    message_tx
        .send(sugar_runner::RunEvent::Decision(
            EngineStep::Wait(WaitReason::Confirming),
            Some(Arc::new(sugar_core::route_events::EventDecision {
                identity: sugar_core::route_events::EventIdentity::Verified,
                title: sugar_core::route_events::EventTitle::Verified,
                name: Some("可能性画廊".into()),
                choice: None,
                declaration_reason: None,
                declaration_stage: None,
                text_review: None,
                fallback_ocr_lines: None,
                safe_exits: None,
                recovery_reason: None,
            })),
            None,
            None,
        ))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&display).snapshot.decision.is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let view = serde_json::to_value(&lock(&display).snapshot).unwrap();
    assert_eq!(view["decision"]["text"], "正在复核当前画面");
    assert_eq!(view["decision"]["event"]["name"], "可能性画廊");
    assert!(logged.try_recv().is_err());

    status_tx.send_replace(runner_status(RunState::Idle, Vec::new()));
    drop(status_tx);
    drop(message_tx);
    monitor.await.unwrap();
    assert!(lock(&display).snapshot.decision.is_none());
}

#[tokio::test]
async fn current_decision_shows_the_planned_route_and_clears_it_on_the_next_scene() {
    use sugar_core::route_map::{MapTile, RouteNode, RoutePick, RouteReward};
    use sugar_core::route_survey_runtime::{RouteDecision, RouteDecisionState};
    use sugar_core::{EngineStep, WaitReason};

    let temp = tempfile::tempdir().unwrap();
    let events = EventSink::new(temp.path().join("logs"));
    let mut logged = events.subscribe();
    let (status_tx, statuses) = watch::channel(runner_status(RunState::Running, Vec::new()));
    let (message_tx, messages) = broadcast::channel(8);
    let display = Arc::new(StdMutex::new(Display {
        snapshot: RuntimeSnapshot::default(),
        image: None,
        history: diagnostics::History::default(),
    }));
    let monitor = tokio::spawn(monitor_runner(
        statuses,
        messages,
        display.clone(),
        events,
        None,
        None,
    ));
    let step = EngineStep::Wait(WaitReason::Confirming);
    message_tx
        .send(sugar_runner::RunEvent::Decision(
            step.clone(),
            None,
            Some(Arc::new(RouteDecision {
                state: RouteDecisionState::Following,
                reason: "按当前优先级，这条路可先经过未知区。".into(),
                pick: Some(RoutePick::Upper),
                next: vec![
                    MapTile {
                        kind: RouteNode::BattleReward,
                        reward: RouteReward {
                            mask_body: true,
                            ..RouteReward::default()
                        },
                    },
                    MapTile {
                        kind: RouteNode::Event,
                        reward: RouteReward::default(),
                    },
                    MapTile {
                        kind: RouteNode::Shop,
                        reward: RouteReward::default(),
                    },
                ],
                season: sugar_core::seasons::Season::S3,
            })),
            None,
        ))
        .unwrap();
    let view = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let view = serde_json::to_value(&lock(&display).snapshot).unwrap();
            if !view["decision"]["route"].is_null() {
                break view;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(view["decision"]["route"]["status"], "按开局规划选路");
    assert_eq!(view["decision"]["route"]["next"], "上路 · 战斗 · 面具奖励");
    assert_eq!(
        view["decision"]["route"]["path"],
        json!(["战斗 · 面具奖励", "未知区", "商店", "首领"])
    );
    assert_eq!(
        view["decision"]["route"]["reason"],
        "按当前优先级，这条路可先经过未知区。"
    );
    message_tx
        .send(sugar_runner::RunEvent::Decision(step, None, None, None))
        .unwrap();
    drop(status_tx);
    drop(message_tx);
    monitor.await.unwrap();
    let view = serde_json::to_value(&lock(&display).snapshot).unwrap();
    assert!(view["decision"]["route"].is_null());
    assert!(logged.try_recv().is_err());
}

#[tokio::test]
#[ignore = "requires local replay resources and catalogs"]
async fn diagnostics_fetch_the_current_frame_while_connected_and_idle() {
    let resources = std::env::var_os("SUGAR_TEST_RUNTIME_ASSETS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../.baseline/ascript/res/runtime-data.zip")
        });
    let assets = sugar_assets::Assets::load_runtime(&resources).unwrap();
    let resource_hash = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(std::fs::read(&resources).unwrap()))
    };
    let settings = SugarSettings::defaults(&SettingsCatalog::new(&assets).unwrap()).unwrap();
    let prepared = prepare(resources, settings, None, RunLimit::default()).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let manager = RuntimeManager::for_mode(temp.path().join("logs"), false);
    let mut logged = manager.subscribe();
    let frame = |value| RgbaFrame::from_capture(vec![value; 1280 * 720 * 4], 1280, 720).unwrap();
    let driver = sugar_driver::ReplayDriver::new(vec![frame(91), frame(111), frame(121)], None)
        .with_simulated_delivery([]);
    let session = manager
        .attach(
            driver,
            prepared,
            ConnectionMode::InputEnabled,
            None,
            SessionRecovery::Pause,
        )
        .await
        .unwrap();
    *manager.session.lock().await = Some(session);
    let connection = logged.recv().await.unwrap();
    assert_eq!(connection.kind, "connection");
    let session = connection.session_id.as_ref().unwrap();
    assert_eq!(connection.data["appVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        connection.data["appCommit"],
        json!(option_env!("SUGAR_APP_COMMIT"))
    );
    assert_eq!(connection.data["resourceSha256"], resource_hash);
    assert_eq!(connection.data["ocrBackend"], "disabled");
    assert!(connection.data["sessionStartUnixUs"].is_number());
    let diagnostics = temp.path().join("diagnostics");
    for (sequence, value) in [(1, 111), (2, 121)] {
        let saved = manager.save_diagnostics(diagnostics.clone()).await.unwrap();
        let png_sha = {
            use sha2::{Digest, Sha256};
            format!("{:x}", Sha256::digest(std::fs::read(&saved.image).unwrap()))
        };
        let pixels = image::open(saved.image).unwrap().into_rgba8();
        assert!(pixels.as_raw().iter().all(|pixel| *pixel == value));
        let info: Value = serde_json::from_slice(&std::fs::read(saved.diagnosis).unwrap()).unwrap();
        assert_eq!(info["state"], "idle");
        assert_eq!(info["previewSequence"], sequence);
        assert_eq!(info["schemaVersion"], 4);
        assert_eq!(info["sessionId"], *session);
        assert_eq!(info["resourceSha256"], resource_hash);
        assert_eq!(info["imageSha256"], png_sha);
        assert!(
            info["capturedAtUnixUs"].as_u64().unwrap()
                >= info["requestedAtUnixUs"].as_u64().unwrap()
        );
        assert!(info["frameAgeMs"].is_number());
        assert_eq!(info["stale"], false);
        assert_eq!(info["frameDiagnostic"]["sequence"], sequence);
        assert_eq!(info["frameDiagnostic"]["complete"], false);
        assert!(info["frameDiagnostic"]["lastDecision"].is_null());
        let timing = &info["frameDiagnostic"]["timing"];
        assert_eq!(
            timing["timestamps"]["sessionStartUnixUs"],
            connection.data["sessionStartUnixUs"]
        );
        assert_eq!(timing["timestamps"]["sequence"], sequence);
        assert_eq!(timing["timestamps"]["outcome"], "refreshOnly");
        assert!(timing["durationUs"]["recognition"].is_number());
        assert!(timing["durationUs"]["decision"].is_null());
        assert!(info["timeline"]["savedFrameInput"].is_null());
        assert!(info["captureCadence"].is_string());
    }
    manager.disconnect().await.unwrap();

    let log = temp.path().join("logs/runtime.jsonl");
    let entries = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let entries: Vec<Value> = std::fs::read_to_string(&log)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect();
            if entries
                .last()
                .is_some_and(|row| row["detail"] == "连接已断开")
            {
                break entries;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(entries[0]["data"], connection.data);
    assert_eq!(
        entries
            .iter()
            .filter(|row| row["kind"] == "diagnostic")
            .count(),
        2
    );
    assert!(entries.iter().all(|row| row["sessionId"] == *session));
}

#[tokio::test]
#[ignore = "requires local replay resources and catalogs"]
async fn preview_connection_never_constructs_a_runner_and_saves_original_pixels() {
    let resources = std::env::var_os("SUGAR_TEST_RUNTIME_ASSETS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../.baseline/ascript/res/runtime-data.zip")
        });
    let assets = sugar_assets::Assets::load_runtime(&resources).unwrap();
    let catalog = SettingsCatalog::new(&assets).unwrap();
    let settings = SugarSettings::defaults(&catalog).unwrap();
    let prepared = prepare(
        resources,
        settings,
        None,
        RunLimit {
            count: 7,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(prepared.rules.entry.complete_rounds, 0);
    assert_eq!(prepared.requested_limit.count, 7);
    let temp = tempfile::tempdir().unwrap();
    let manager = RuntimeManager::for_mode(temp.path().join("logs"), true);
    let fetches = Arc::new(AtomicUsize::new(0));
    let session = manager
        .attach(
            CaptureOnly {
                fetches: fetches.clone(),
            },
            prepared,
            ConnectionMode::ReadOnly,
            None,
            SessionRecovery::Pause,
        )
        .await
        .unwrap();
    assert!(matches!(&session.worker, Worker::Preview { .. }));
    *manager.session.lock().await = Some(session);
    assert!(
        manager
            .control(
                ControlRequest {
                    action: ControlAction::Start,
                    battle: Default::default(),
                },
                None,
            )
            .await
            .is_err()
    );
    let preview = manager.preview().await.unwrap().unwrap();
    assert_eq!((preview.width, preview.height), (640, 360));
    assert!(preview.data_url.starts_with("data:image/png;base64,"));
    let diagnostics = temp.path().join("diagnostics");
    let saved = manager.save_diagnostics(diagnostics.clone()).await.unwrap();
    assert!(saved.stale);
    assert!(saved.frame_age_ms.is_some());
    assert_eq!(saved.image.parent(), Some(diagnostics.as_path()));
    assert_eq!(saved.diagnosis.parent(), Some(diagnostics.as_path()));
    let original = image::open(saved.image).unwrap().into_rgba8();
    assert_eq!((original.width(), original.height()), (1280, 720));
    assert!(original.as_raw().iter().all(|value| *value == 100));
    let info: Value = serde_json::from_slice(&std::fs::read(saved.diagnosis).unwrap()).unwrap();
    assert_eq!(info["mode"], "readOnly");
    assert_eq!(info["schemaVersion"], 4);
    assert_eq!(info["stale"], true);
    assert!(
        info["capturedAtUnixUs"].as_u64().unwrap() < info["requestedAtUnixUs"].as_u64().unwrap()
    );
    let timing = &info["frameDiagnostic"]["timing"];
    assert_eq!(timing["timestamps"]["sequence"], info["previewSequence"]);
    assert_eq!(timing["timestamps"]["outcome"], "previewOnly");
    assert!(timing["durationUs"]["capture"].is_number());
    assert!(timing["durationUs"]["recognition"].is_number());
    assert!(info["timeline"]["lastInput"].is_null());
    assert_eq!(info["frameDiagnostic"]["sequence"], info["previewSequence"]);
    assert!(info["frameDiagnostic"]["lastDecision"].is_null());
    assert!(fetches.load(Ordering::Relaxed) >= 1);
    manager.disconnect().await.unwrap();
    assert!(manager.preview().await.unwrap().is_none());
}
