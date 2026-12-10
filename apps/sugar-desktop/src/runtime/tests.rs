use std::sync::atomic::{AtomicUsize, Ordering};

use sugar_core::{
    ActionTag, EngineConfig, EventQuotas, GoalActor, GoalConfig, GoalSection, GoalStatus,
    ReceiptEvidence,
};
use sugar_driver::{Delivery, InputFailure, Operation, Point, Swipe};

use super::*;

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
    let event = RuntimeEvent::from_runner(RunEvent::Decision(step, None, None)).unwrap();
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

fn fake_instance(id: u32, running: bool) -> InstanceInfo {
    InstanceInfo {
        id,
        running,
        name: "fixture".into(),
        android_version: "13".into(),
        adb_host_ip: Some(std::net::Ipv4Addr::LOCALHOST.into()),
        adb_port: Some(16384),
        pid: None,
    }
}

fn fixture_round() -> Round {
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

fn runner_status(state: RunState, pending: Vec<ReceiptEvidence>) -> RunStatus {
    RunStatus {
        route_navigation: true,
        state,
        mode: RunMode::Debug,
        page: None,
        status: GoalStatus::Running,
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
    let path = root.join("artifacts/m6/runtime-data.zip");
    let assets = sugar_assets::Assets::load_runtime(&path).unwrap();
    let catalog = SettingsCatalog::new(&assets).unwrap();
    let fixtures: Vec<Value> = serde_json::from_slice(
        &std::fs::read(root.join("artifacts/replay-fixtures/m6_neutral_settings.json")).unwrap(),
    )
    .unwrap();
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
    let first = prepare(path.clone(), settings.active(&assets).unwrap(), None, 0).unwrap();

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
    let next = prepare(path, settings.active(&assets).unwrap(), None, 2).unwrap();
    assert!(!first.rules.common.save_cleared_runs);
    assert_eq!(first.rules.entry.complete_rounds, 0);
    assert!(next.rules.common.save_cleared_runs);
    assert_eq!(next.rules.entry.complete_rounds, 2);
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
    let row = InstanceRow::from(select_instance(vec![fake_instance(id, true)], id).unwrap());
    assert_eq!(row.id, id);
    assert_eq!(row.adb_port, Some(16384));
    assert_eq!(row.adb_serial.as_deref(), Some("127.0.0.1:16384"));
    assert!(select_instance(vec![fake_instance(id, false)], id).is_err());
    assert!(select_instance(vec![fake_instance(id + 1, true)], id).is_err());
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
fn resume_and_cancel_require_current_exact_pending_receipt() {
    let evidence = ReceiptEvidence {
        transaction: TransactionId(u64::MAX),
        action: ActionTag::RemovalConfirm,
    };
    let view = RunStatus {
        pause: Some(sugar_core::PauseReason::ReceiptUnverified(evidence)),
        ..runner_status(RunState::Paused, vec![evidence])
    };
    let request = ControlRequest {
        action: ControlAction::Resume,
        transaction_id: Some(u64::MAX.to_string()),
    };
    assert!(plan_control(&view, &request).is_err());
    assert!(matches!(
        plan_control(
            &view,
            &ControlRequest {
                action: ControlAction::ConfirmResume,
                ..request.clone()
            }
        )
        .unwrap(),
        Control::Resume
    ));
    assert!(matches!(
        plan_control(
            &view,
            &ControlRequest {
                action: ControlAction::VerifiedCancel,
                ..request.clone()
            }
        )
        .unwrap(),
        Control::VerifiedCancel(id) if id == evidence.transaction
    ));
    assert!(
        plan_control(
            &view,
            &ControlRequest {
                action: ControlAction::VerifiedCancel,
                transaction_id: Some("12".into())
            }
        )
        .is_err()
    );
    let mut snapshot = RuntimeSnapshot::default();
    snapshot.use_runner(&view);
    let receipt = snapshot.receipt.unwrap();
    assert_eq!(receipt.id, "18446744073709551615");
    assert_eq!(receipt.action_name, "确认删卡");
}

#[test]
fn manually_paused_formal_run_can_resume_with_a_pending_receipt() {
    let evidence = ReceiptEvidence {
        transaction: TransactionId(42),
        action: ActionTag::RemovalConfirm,
    };
    let view = RunStatus {
        mode: RunMode::Formal,
        pause: Some(sugar_core::PauseReason::User),
        ..runner_status(RunState::Paused, vec![evidence])
    };
    assert!(matches!(
        plan_control(
            &view,
            &ControlRequest {
                action: ControlAction::Resume,
                transaction_id: None
            },
        ),
        Ok(Control::Resume)
    ));
    let mut snapshot = RuntimeSnapshot::default();
    snapshot.use_runner(&view);
    assert!(snapshot.receipt.is_none());
    assert_eq!(snapshot.pending.len(), 1);
}

#[tokio::test]
async fn verified_cancel_routes_to_session_then_clears_monitor_warning() {
    let temp = tempfile::tempdir().unwrap();
    let manager = RuntimeManager::for_mode(temp.path().to_path_buf(), false);
    let evidence = ReceiptEvidence {
        transaction: TransactionId(87),
        action: ActionTag::PaidRewardConfirm,
    };
    let (control, mut commands) = mpsc::channel(4);
    let (statuses, status) = watch::channel(runner_status(RunState::Paused, vec![evidence]));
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
    ));
    let mut logged = manager.subscribe();
    let runner = tokio::spawn(async move {
        assert!(matches!(
            commands.recv().await.unwrap(),
            Control::VerifiedCancel(TransactionId(87))
        ));
        statuses.send_replace(runner_status(RunState::Paused, Vec::new()));
        events
            .send(sugar_runner::RunEvent::Cancelled(TransactionId(87)))
            .unwrap();
        assert!(matches!(commands.recv().await.unwrap(), Control::Stop));
        statuses.send_replace(runner_status(RunState::Stopped, Vec::new()));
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
            status,
            runner,
            monitor,
        },
    });
    manager
        .control(
            ControlRequest {
                action: ControlAction::VerifiedCancel,
                transaction_id: Some("87".into()),
            },
            None,
        )
        .await
        .unwrap();
    // Wait for the monitor to publish the cancellation event from the runner.
    let mut saw_cancellation = false;
    for _ in 0..2 {
        let event = tokio::time::timeout(Duration::from_secs(2), logged.recv())
            .await
            .unwrap()
            .unwrap();
        if event.kind == "cancelled" {
            assert_eq!(event.data["transactionId"], "87");
            saw_cancellation = true;
            break;
        }
    }
    assert!(saw_cancellation);
    tokio::time::timeout(Duration::from_secs(2), async {
        while !manager.snapshot().await.pending.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    manager.disconnect().await.unwrap();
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
    let prepared = prepare(assets_path, settings, None, 0).unwrap();
    let manager = RuntimeManager::for_mode(temp.path().join("logs"), false);
    let frame = RgbaFrame::from_capture(vec![0; 1280 * 720 * 4], 1280, 720).unwrap();
    let driver = sugar_driver::ReplayDriver::new(vec![frame; 24], None).with_simulated_delivery([]);
    let session = manager
        .attach(driver, prepared, ConnectionMode::InputEnabled, None, None)
        .await
        .unwrap();
    let Worker::Runner { status, .. } = &session.worker else {
        panic!("expected a runner");
    };
    let mut status = status.clone();
    *manager.session.lock().await = Some(session);
    let request = |action| ControlRequest {
        action,
        transaction_id: None,
    };
    edit["values"]["c22"] = json!(1);
    edit["values"]["c23"] = json!(0);
    edit["values"]["c40"] = json!(8);
    edit["values"]["c42"] = json!(3);
    edit["runOptions"]["eventCopyGoal"] = json!(1);
    local.action(&assets, "save_script", edit.clone()).unwrap();
    manager
        .control(request(ControlAction::Start), Some(Arc::clone(&local)))
        .await
        .unwrap();
    await_status(&mut status, |view| view.state == RunState::Running)
        .await
        .unwrap();
    assert_eq!(status.borrow().quotas.copy, 1);
    manager
        .control(request(ControlAction::Stop), None)
        .await
        .unwrap();
    assert_eq!(status.borrow().state, RunState::Idle);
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
        .control(request(ControlAction::Start), Some(local))
        .await
        .unwrap();
    await_status(&mut status, |view| view.state == RunState::Running)
        .await
        .unwrap();
    assert_eq!(status.borrow().quotas.copy, 2);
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
    let monitor = tokio::spawn(monitor_runner(statuses, messages, display.clone(), events));
    message_tx
        .send(sugar_runner::RunEvent::Decision(
            EngineStep::Wait(WaitReason::Confirming),
            Some(Arc::new(sugar_core::route_events::EventDecision {
                identity: sugar_core::route_events::EventIdentity::Verified,
                title: sugar_core::route_events::EventTitle::Verified,
                name: Some("可能性画廊".into()),
                choice: None,
                text_review: None,
                safe_exits: None,
                recovery_reason: None,
            })),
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
    let monitor = tokio::spawn(monitor_runner(statuses, messages, display.clone(), events));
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
        .send(sugar_runner::RunEvent::Decision(step, None, None))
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
    let prepared = prepare(resources, settings, None, 0).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let manager = RuntimeManager::for_mode(temp.path().join("logs"), false);
    let mut logged = manager.subscribe();
    let frame = |value| RgbaFrame::from_capture(vec![value; 1280 * 720 * 4], 1280, 720).unwrap();
    let driver = sugar_driver::ReplayDriver::new(vec![frame(91), frame(111), frame(121)], None)
        .with_simulated_delivery([]);
    let session = manager
        .attach(driver, prepared, ConnectionMode::InputEnabled, None, None)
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
    let prepared = prepare(resources, settings, None, 7).unwrap();
    assert_eq!(prepared.rules.entry.complete_rounds, 7);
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
            None,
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
                    transaction_id: None,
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
