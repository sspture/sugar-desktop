mod collection;
mod diagnostics;
mod incidents;
mod io;
mod model;
mod plan;
#[cfg(test)]
mod plan_tests;
pub(crate) mod push;
mod route_diagnostics;
mod smoke;
mod statistics;
mod watchdog;

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex as StdMutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sugar_assets::Assets;
use sugar_core::{
    GoalLedger, RunMode, Watchdog,
    combat::{CombatConfig, Strategy, TaskMode},
    round::{Round, RoundConfig},
    settings::{SettingsCatalog, SugarSettings},
};
use sugar_driver::{
    AdbDriver, DeviceDriver, DriverAccess, DriverError, InstanceInfo, LdInstallation, LdInstance,
    MuMuInstallation, MuMuIpcDriver, TimedDriver,
};
use sugar_ocr_onnx::{LocalOcr, ModelConfig};
use sugar_runner::{
    Control, Diagnosis, FrameTiming, LiveObserver, OBSERVATION_TIMEOUT, Observer, RunConfiguration,
    RunState, RunStatus, Runner, SceneContinuity, StartError, TimingClock, TimingEvent,
    start_configured,
};
use sugar_vision::{Config, RgbaFrame};
use tokio::{
    sync::{Mutex, broadcast, mpsc, oneshot, watch},
    task::JoinHandle,
};

use self::io::{EventSink, render_preview, save_capture};
pub use self::io::{Preview, SavedDiagnostic};
use self::model::InstanceIssue;
use self::statistics::StatisticsStore;
use crate::platform::{RunLimit, StopBasis};
pub(crate) use incidents::Store as IncidentStore;
pub(crate) use incidents::cleanup::{Cleanup, CleanupResult};
pub use model::{
    ConnectRequest, ConnectionMode, ControlAction, ControlRequest, DeviceSource, InstanceList,
    RuntimeEvent, RuntimeSnapshot, WatchdogPolicy,
};
pub(crate) use plan::preview as preview_plan;
pub(crate) use smoke::run as run_portable_smoke;
use watchdog::RestartGame;

const DRIVER_TIMEOUT: Duration = Duration::from_secs(5);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(8);
const PREVIEW_INTERVAL: Duration = Duration::from_millis(334);

pub struct RuntimeManager {
    session_index: AtomicU64,
    review_mode: bool,
    session: Mutex<Option<Session>>,
    events: EventSink,
    statistics: Option<Arc<StatisticsStore>>,
    manual_capture: Mutex<()>,
    instance_list_id: AtomicU64,
    mumu_listing: Mutex<Option<MuMuListing>>,
    ld_listing: Mutex<Option<LdListing>>,
}

struct LdListing {
    id: u64,
    installation: LdInstallation,
    instances: Vec<LdInstance>,
}

impl LdListing {
    fn select(&self, list: Option<u64>, id: u32) -> Result<&LdInstance, String> {
        if list != Some(self.id) {
            return Err("雷电实例列表已变化，请刷新后重选。".into());
        }
        let instance = self
            .instances
            .iter()
            .find(|row| row.id == id)
            .ok_or("雷电实例已不存在，请重新刷新。")?;
        if !instance.running {
            return Err(if instance.pid.is_some() {
                "雷电模拟器正在启动，请稍后刷新。".into()
            } else {
                "请先启动所选雷电实例，再刷新列表。".into()
            });
        }
        Ok(instance)
    }
}

struct MuMuListing {
    id: u64,
    installation: MuMuInstallation,
    instances: Vec<InstanceInfo>,
}

impl MuMuListing {
    fn select(&self, list: Option<u64>, instance: u32) -> Result<InstanceInfo, String> {
        if list != Some(self.id) {
            return Err("MuMu 实例列表已变化，请刷新后重选。".into());
        }
        select_instance(&self.instances, instance)
    }
}

struct Session {
    mode: ConnectionMode,
    display: Arc<StdMutex<Display>>,
    preview: Arc<Mutex<Option<(Instant, Preview)>>>,
    worker: Worker,
    start_settings: Option<StartSettings>,
    events: EventSink,
}

struct StartSettings {
    assets: Arc<Assets>,
    active: SugarSettings,
    limit: RunLimit,
    formal_watchdog: Watchdog,
}

struct Display {
    snapshot: RuntimeSnapshot,
    image: Option<RgbaFrame>,
    history: diagnostics::History,
}

impl Display {
    fn incident_timeline(&self, timing: Option<&FrameTiming>, run_start_us: Option<u64>) -> Value {
        let run_start = self.snapshot.session_start_unix_us.zip(run_start_us);
        let mut timeline = self.history.for_incident(timing, run_start);
        timeline["environment"] = json!({
            "ocrBackend": self.snapshot.ocr_backend.unwrap_or("disabled"),
            "engineMode": self.snapshot.engine_mode,
            "captureCadence": self.snapshot.capture_cadence,
            "delayMultiplier": self.snapshot.delay_multiplier,
            "resourceSha256": self.snapshot.resource_sha256,
            "gameVersion": null,
            "gameVersionUnavailable": "运行时未读取游戏版本",
        });
        timeline
    }
}

enum Worker {
    Preview {
        shutdown: Option<oneshot::Sender<()>>,
        task: JoinHandle<()>,
    },
    Runner {
        control: mpsc::Sender<Control>,
        status: watch::Receiver<RunStatus>,
        runner: JoinHandle<Round>,
        monitor: JoinHandle<()>,
    },
}

struct Prepared {
    observer: LiveObserver<LocalOcr>,
    engine: sugar_core::EngineConfig,
    rules: RoundConfig,
    goals: GoalLedger,
    settings: SugarSettings,
    requested_limit: RunLimit,
    resource_sha256: String,
}

enum SessionRecovery {
    Pause,
    RestartRound {
        protect_qualified: bool,
        fallback: Option<RestartGame>,
    },
    RestartGame(RestartGame),
}

impl RuntimeManager {
    pub fn new(
        logs: PathBuf,
        platform: Arc<crate::platform::PlatformStore>,
        statistics_path: PathBuf,
        push: Arc<push::PushPlus>,
    ) -> Self {
        let mut runtime =
            Self::for_mode(logs, std::env::var_os("SUGAR_DESKTOP_ACCEPTANCE").is_some());
        runtime.events = runtime.events.with_incidents(platform);
        runtime.events.push = Some(push);
        runtime.statistics = Some(Arc::new(StatisticsStore::open(statistics_path)));
        runtime
    }

    fn for_mode(logs: PathBuf, review_mode: bool) -> Self {
        Self {
            events: EventSink::new(logs),
            session_index: AtomicU64::new(0),
            review_mode,
            session: Mutex::new(None),
            statistics: None,
            manual_capture: Mutex::new(()),
            instance_list_id: AtomicU64::new(0),
            mumu_listing: Mutex::new(None),
            ld_listing: Mutex::new(None),
        }
    }

    pub fn report_error(&self, error: String) {
        self.events
            .emit(RuntimeEvent::new("error", error, Value::Null));
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.events.subscribe()
    }

    pub async fn export_logs(&self, diagnostics: PathBuf) -> Result<PathBuf, String> {
        self.events.export_logs(diagnostics).await
    }

    pub fn collection_enabled(&self) -> bool {
        self.events.collection_enabled()
    }

    pub fn set_collection_enabled(&self, enabled: bool) {
        self.events.set_collection_enabled(enabled);
    }

    pub async fn clear_logs(&self) -> Result<usize, String> {
        self.events.clear_logs().await
    }

    pub async fn clear_records(&self, store: IncidentStore, scope: Cleanup) -> CleanupResult {
        // Snapshot before any await, including an in-flight connect holding session.
        let requested = self.session_index.load(Ordering::Acquire);
        let _manual = self.manual_capture.lock().await;
        let mut result = self.events.clear_records(store, scope).await;
        if scope.logs {
            let active = self.session.lock().await;
            if self.session_index.load(Ordering::Acquire) != requested {
                result
                    .failures
                    .push("连接已切换，已保留运行及性能日志".into());
                return result;
            }
            let display = active.as_ref().map(|s| s.display.clone());
            let pending = self.events.enqueue_log_clear();
            drop(active);
            match pending.await {
                Ok(n) => {
                    result.removed_files += n;
                    result.logs_cleared = true;
                }
                Err(e) => result.failures.push(e),
            }
            if result.logs_cleared
                && let Some(display) = display
            {
                lock(&display).history = diagnostics::History::default();
            }
        }
        result
    }

    pub async fn invalidate_mumu_listing(&self) {
        *self.mumu_listing.lock().await = None;
    }

    pub async fn invalidate_ld_listing(&self) {
        *self.ld_listing.lock().await = None;
    }

    pub async fn list_instances(&self, manual: Option<PathBuf>) -> Result<InstanceList, String> {
        let mut listing = self
            .mumu_listing
            .try_lock()
            .map_err(|_| "正在读取 MuMu 实例，请稍后重试。")?;
        let previous = listing.take();
        let id = self.instance_list_id.fetch_add(1, Ordering::Relaxed) + 1;
        let failed = |issue, install, source| {
            self.log_mumu_failure(issue, install, source);
            InstanceList {
                list_id: id,
                same_installation: false,
                installation_key: None,
                instances: Vec::new(),
                issue: Some(issue),
            }
        };
        let source = if std::env::var_os("SUGAR_MUMU_HOME").is_some() {
            Some(sugar_driver::MuMuSource::Environment.label())
        } else {
            manual
                .is_some()
                .then_some(sugar_driver::MuMuSource::Manual.label())
        };
        let installation = match discover(manual).await {
            Ok(installation) => installation,
            Err(error) => return Ok(failed(InstanceIssue::discovery(error), None, source)),
        };
        let instances = match installation.instances(DRIVER_TIMEOUT).await {
            Ok(instances) => instances,
            Err(error) => {
                return Ok(failed(
                    InstanceIssue::query(error),
                    Some(&installation),
                    None,
                ));
            }
        };
        let result = InstanceList {
            list_id: id,
            same_installation: previous.is_some_and(|old| old.installation == installation),
            installation_key: None,
            instances: instances.iter().cloned().map(Into::into).collect(),
            issue: None,
        };
        *listing = Some(MuMuListing {
            id,
            installation,
            instances,
        });
        Ok(result)
    }

    pub async fn list_ld_instances(&self, manual: Option<PathBuf>) -> Result<InstanceList, String> {
        let mut listing = self
            .ld_listing
            .try_lock()
            .map_err(|_| "正在读取雷电实例，请稍后重试。")?;
        let previous = listing.take();
        let id = self.instance_list_id.fetch_add(1, Ordering::Relaxed) + 1;
        let failed = |issue| InstanceList {
            list_id: id,
            same_installation: false,
            installation_key: None,
            instances: Vec::new(),
            issue: Some(issue),
        };
        let installation =
            match tokio::task::spawn_blocking(move || LdInstallation::discover(manual.as_deref()))
                .await
            {
                Ok(Ok(installation)) => installation,
                Ok(Err(error)) => return Ok(failed(InstanceIssue::discovery(error))),
                Err(_) => return Ok(failed(InstanceIssue::QueryFailed)),
            };
        let instances = match installation.instances(DRIVER_TIMEOUT).await {
            Ok(instances) => instances,
            Err(error) => return Ok(failed(InstanceIssue::query(error))),
        };
        let result = InstanceList {
            list_id: id,
            same_installation: previous.is_some_and(|old| old.installation == installation),
            installation_key: Some(format!(
                "{:x}",
                Sha256::digest(installation.root().as_os_str().as_encoded_bytes())
            )),
            instances: instances
                .iter()
                .map(|instance| model::InstanceRow {
                    id: instance.id,
                    name: instance.name.clone(),
                    running: instance.running,
                    process_started: instance.pid.or(instance.backend_pid).is_some(),
                    adb_port: None,
                    adb_serial: None,
                })
                .collect(),
            issue: None,
        };
        *listing = Some(LdListing {
            id,
            installation,
            instances,
        });
        Ok(result)
    }

    async fn listed_ld_instance(
        &self,
        list: Option<u64>,
        id: u32,
    ) -> Result<(LdInstallation, LdInstance), String> {
        let listing = self.ld_listing.lock().await;
        let listing = listing.as_ref().ok_or("请先刷新雷电实例列表。")?;
        let instance = listing.select(list, id)?;
        let current = listing
            .installation
            .instances(DRIVER_TIMEOUT)
            .await
            .map_err(display_ld_error)?;
        if !current.contains(instance) {
            return Err("所选雷电实例已变化，请重新刷新实例列表。".into());
        }
        Ok((listing.installation.clone(), instance.clone()))
    }

    fn log_mumu_failure(
        &self,
        issue: InstanceIssue,
        installation: Option<&MuMuInstallation>,
        source: Option<&'static str>,
    ) {
        self.events.emit(RuntimeEvent::new(
            "error",
            issue.message(),
            json!({
                "connection": "MuMu",
                "source": installation.map(|install| install.source().label()).or(source),
                "manager": installation.map(MuMuInstallation::manager_name),
                "result": issue,
            }),
        ));
    }

    fn log_mumu_connection_failure(
        &self,
        installation: &MuMuInstallation,
        detail: &'static str,
        has_adb: bool,
    ) {
        self.events.emit(RuntimeEvent::new(
            "error",
            detail,
            json!({
                "connection": "MuMu",
                "source": installation.source().label(),
                "manager": installation.manager_name(),
                "adbAvailable": has_adb,
            }),
        ));
    }

    async fn listed_instance(
        &self,
        list: Option<u64>,
        id: u32,
    ) -> Result<(MuMuInstallation, InstanceInfo), String> {
        let listing = self.mumu_listing.lock().await;
        let listing = listing.as_ref().ok_or("请先刷新 MuMu 实例列表。")?;
        let instance = listing.select(list, id)?;
        let installation = listing.installation.clone();
        let current = installation.clone();
        if !tokio::task::spawn_blocking(move || current.is_current())
            .await
            .unwrap_or(false)
        {
            self.log_mumu_connection_failure(
                &installation,
                "原 MuMu 安装已变化。",
                instance.adb_serial().is_some(),
            );
            return Err("原 MuMu 安装已变化，请重新刷新实例列表。".into());
        }
        let instances = installation
            .instances(DRIVER_TIMEOUT)
            .await
            .map_err(|error| {
                let issue = InstanceIssue::query(error);
                self.log_mumu_failure(issue, Some(&installation), None);
                format!("{}请重新刷新实例列表。", issue.message())
            })?;
        if !instances.contains(&instance) {
            self.events.emit(RuntimeEvent::new("error", "所选 MuMu 实例已变化。", json!({
                "connection": "MuMu", "source": installation.source().label(),
                "manager": installation.manager_name(), "result": "instanceChanged",
                "instances": instances.len(), "running": instances.iter().filter(|item| item.running).count(),
            })));
            return Err("所选 MuMu 实例已变化，请重新刷新实例列表。".into());
        }
        Ok((installation, instance))
    }

    pub async fn connect(
        &self,
        request: ConnectRequest,
        assets: PathBuf,
        settings: SugarSettings,
        models: Option<ModelConfig>,
        watchdog: WatchdogPolicy,
        limit: RunLimit,
    ) -> Result<RuntimeSnapshot, String> {
        let access = requested_access(&request, self.review_mode)?;
        let mut active = self.session.lock().await;
        if active.is_some() {
            return Err("请先断开当前设备。".into());
        }

        let route_navigation = request.route_navigation.unwrap_or(true);
        let mut prepared =
            tokio::task::spawn_blocking(move || prepare(assets, settings, models, limit))
                .await
                .map_err(|error| error.to_string())??;
        prepared.rules.disable_route_survey = !route_navigation;
        let formal = prepared.engine.mode == RunMode::Formal;
        let mode = request.mode;
        let adb = request
            .adb_path
            .map(|path| PathBuf::from(path.trim()))
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("adb"));
        let mut device_label = None;
        let session = match request.source {
            DeviceSource::Mumu => {
                let id = request.instance_id.ok_or("请选择 MuMu 实例。")?;
                let (installation, instance) =
                    self.listed_instance(request.instance_list_id, id).await?;
                let serial = instance.adb_serial();
                let has_adb = serial.is_some();
                if mode == ConnectionMode::InputEnabled && !has_adb {
                    self.log_mumu_connection_failure(&installation, "未获取到 ADB 端口。", false);
                    return Err("当前 MuMu 实例没有可用的 ADB 端口，无法核实游戏前台。请检查模拟器的 ADB 设置。".into());
                }
                let ipc_failed = |_| {
                    self.log_mumu_connection_failure(&installation, "MuMu 直连失败。", has_adb);
                    "MuMu 直连失败，可尝试手动 ADB。".to_owned()
                };
                let mut driver =
                    MuMuIpcDriver::connect(&installation, &instance, access, DRIVER_TIMEOUT)
                        .await
                        .map_err(ipc_failed)?;
                let adb = bundled_mumu_adb(&installation, adb);
                if mode == ConnectionMode::InputEnabled {
                    driver = driver.with_adb(&adb).map_err(|error| {
                        self.log_mumu_connection_failure(
                            &installation,
                            "MuMu ADB 连接配置无效。",
                            has_adb,
                        );
                        display_driver_error(error)
                    })?;
                }
                let watchdog = if formal || serial.is_some() {
                    watchdog
                } else {
                    WatchdogPolicy::Pause
                };
                let restart = restart_for(
                    mode,
                    watchdog,
                    serial.map(|serial| RestartGame::new(adb, serial)),
                )?;
                self.attach(driver, prepared, mode, Some(request.source), restart)
                    .await
                    .map_err(|_| {
                        self.log_mumu_connection_failure(
                            &installation,
                            "MuMu 未返回画面。",
                            has_adb,
                        );
                        "MuMu 直连未能获取画面，可尝试手动 ADB。".to_owned()
                    })?
            }
            DeviceSource::LdPlayer => {
                let id = request.instance_id.ok_or("请选择雷电实例。")?;
                let (installation, instance) = self
                    .listed_ld_instance(request.instance_list_id, id)
                    .await?;
                device_label = Some(if instance.name == "雷电模拟器" {
                    format!("雷电模拟器（{}）", instance.id)
                } else {
                    format!("雷电模拟器 · {}（{}）", instance.name, instance.id)
                });
                let binding = installation
                    .bind_adb(&instance, &adb, access, DRIVER_TIMEOUT)
                    .await
                    .map_err(display_ld_error)?;
                let driver = binding.driver(access).map_err(display_ld_error)?;
                let recovery = restart_for(mode, watchdog, Some(RestartGame::ldplayer(binding)))?;
                self.attach(driver, prepared, mode, Some(request.source), recovery)
                    .await?
            }
            DeviceSource::Adb => {
                let serial = request
                    .adb_serial
                    .as_deref()
                    .map(str::trim)
                    .filter(|serial| !serial.is_empty())
                    .ok_or("请输入 ADB 设备序列号。")?
                    .to_owned();
                // Keep the user's serial and working platform-tools. A portable
                // install need not have an adb command on PATH.
                let adb = if needs_local_adb(&adb, &serial, std::env::var_os("PATH").as_deref()) {
                    let emulator_serial = is_local_emulator_serial(&serial);
                    tokio::task::spawn_blocking(move || {
                        if !emulator_serial
                            && let Some(adb) =
                                MuMuInstallation::local_adb(request.mumu_home.as_deref())
                        {
                            return Some(adb);
                        }
                        LdInstallation::discover(request.ld_home.as_deref())
                            .ok()?
                            .adb()
                    })
                    .await
                    .map_err(|error| error.to_string())?
                    .unwrap_or(adb)
                } else {
                    adb
                };
                let driver = match access {
                    DriverAccess::ReadOnly => AdbDriver::read_only(&adb, &serial),
                    DriverAccess::InputEnabled => {
                        AdbDriver::new(&adb, &serial).map(AdbDriver::with_loopback_reconnect)
                    }
                }
                .map_err(display_driver_error)?;
                let restart = restart_for(mode, watchdog, Some(RestartGame::new(adb, serial)))?;
                self.attach(driver, prepared, mode, Some(request.source), restart)
                    .await?
            }
        };
        let snapshot = {
            let mut display = lock(&session.display);
            display.snapshot.device_label = device_label;
            display.snapshot.clone()
        };
        *active = Some(session);
        self.session_index.fetch_add(1, Ordering::Release);
        Ok(snapshot)
    }

    async fn attach<D: DeviceDriver + 'static>(
        &self,
        driver: D,
        mut prepared: Prepared,
        mode: ConnectionMode,
        source: Option<DeviceSource>,
        recovery: SessionRecovery,
    ) -> Result<Session, String> {
        let formal_watchdog = if matches!(recovery, SessionRecovery::Pause) {
            Watchdog::Pause
        } else {
            Watchdog::Recover
        };
        if prepared.engine.mode == RunMode::Formal {
            prepared.engine.watchdog = formal_watchdog;
        }
        let mut driver = TimedDriver::new(driver, DRIVER_TIMEOUT);
        let start_settings = (mode == ConnectionMode::InputEnabled).then(|| StartSettings {
            assets: prepared.observer.shared_assets(),
            active: prepared.settings.clone(),
            limit: prepared.requested_limit,
            formal_watchdog,
        });
        let clock = TimingClock::new();
        let session_id = format!(
            "{}-{}-{}",
            clock.session_start_unix_us(),
            std::process::id(),
            self.session_index.load(Ordering::Relaxed)
        );
        let events = self.events.clone().for_session(session_id.clone());
        let started = Instant::now();
        let first = driver.capture_rgba().await.map_err(display_driver_error)?;
        let timing =
            FrameTiming::capture(clock, started.into(), started.into(), Instant::now().into());
        let (prepared, first, diagnosis) = observe(prepared, first, 0, clock, timing).await?;
        let mut snapshot = RuntimeSnapshot {
            session_id: Some(session_id),
            session_start_unix_us: Some(clock.session_start_unix_us()),
            resource_sha256: Some(prepared.resource_sha256.clone()),
            mode: Some(mode),
            driver_source: source,
            ocr_backend: prepared.observer.ocr_backend_name(),
            engine_mode: Some(format!("{:?}", prepared.engine.mode)),
            capture_cadence: Some(format!("{:?}", prepared.engine.performance)),
            delay_multiplier: Some(prepared.engine.delay_multiplier),
            statistics: self
                .statistics
                .as_ref()
                .map_or_else(sugar_runner::StatisticsSnapshot::default, |store| {
                    store.snapshot()
                }),
            ..RuntimeSnapshot::default()
        };
        snapshot.use_diagnosis(&diagnosis, Some(elapsed_ms(started)));
        events.emit(RuntimeEvent::new(
            "connection",
            match mode {
                ConnectionMode::ReadOnly => "已连接只读预览",
                ConnectionMode::InputEnabled => "已连接运行模式，等待手动开始",
            },
            json!({
                "mode": mode,
                "recoveryPolicy": match &recovery {
                    SessionRecovery::Pause => "pause",
                    SessionRecovery::RestartRound { .. } => "restartRound",
                    SessionRecovery::RestartGame(_) => "restartGame",
                },
                "protectQualifiedOnStall": matches!(recovery, SessionRecovery::RestartRound { protect_qualified: true, .. }),
                "routeNavigation": !prepared.rules.disable_route_survey,
                "appVersion": env!("CARGO_PKG_VERSION"),
                "appCommit": option_env!("SUGAR_APP_COMMIT"),
                "resourceSha256": snapshot.resource_sha256,
                "ocrBackend": snapshot.ocr_backend.unwrap_or("disabled"),
                "sessionStartUnixUs": snapshot.session_start_unix_us,
                "driverSource": snapshot.driver_source,
            }),
        ));
        let display = Arc::new(StdMutex::new(Display {
            snapshot,
            image: Some(first),
            history: diagnostics::History::default(),
        }));

        let worker = match mode {
            ConnectionMode::ReadOnly => {
                let (shutdown, stop) = oneshot::channel();
                let task = tokio::spawn(preview_only(
                    driver,
                    prepared,
                    display.clone(),
                    events.clone(),
                    stop,
                    clock,
                ));
                Worker::Preview {
                    shutdown: Some(shutdown),
                    task,
                }
            }
            ConnectionMode::InputEnabled => {
                let Prepared {
                    observer,
                    engine,
                    rules,
                    goals,
                    ..
                } = prepared;
                let mut round = Round::new(engine, rules, goals, 0);
                if let SessionRecovery::RestartRound {
                    protect_qualified, ..
                } = recovery
                {
                    round.enable_round_restart_on_stall();
                    round.protect_qualified_on_stall = protect_qualified;
                }
                let (runner, channels) = Runner::new(driver, observer, round);
                let mut runner = runner
                    .with_timing_clock(clock)
                    .with_route_diagnostics()
                    .with_player_diagnostics();
                if let Some(store) = &self.statistics {
                    runner = runner.with_statistics_history(&store.snapshot());
                }
                if let SessionRecovery::RestartGame(restart)
                | SessionRecovery::RestartRound {
                    fallback: Some(restart),
                    ..
                } = recovery
                {
                    let events = events.clone();
                    runner = runner.with_formal_recovery(move |intent, closed| {
                        restart.restart(intent.reason, events.clone(), closed)
                    });
                }
                let monitor = tokio::spawn(monitor_runner(
                    channels.status.clone(),
                    channels.events,
                    display.clone(),
                    events.clone(),
                    self.statistics.clone(),
                    Some(channels.control.downgrade()),
                ));
                Worker::Runner {
                    control: channels.control,
                    status: channels.status,
                    runner: tokio::spawn(runner.run()),
                    monitor,
                }
            }
        };
        Ok(Session {
            mode,
            display,
            preview: Arc::new(Mutex::new(None)),
            worker,
            start_settings,
            events,
        })
    }

    pub async fn snapshot(&self) -> RuntimeSnapshot {
        let mut snapshot = self
            .session
            .lock()
            .await
            .as_ref()
            .map(|session| lock(&session.display).snapshot.clone())
            .unwrap_or_else(|| RuntimeSnapshot {
                statistics: self
                    .statistics
                    .as_ref()
                    .map_or_else(sugar_runner::StatisticsSnapshot::default, |store| {
                        store.snapshot()
                    }),
                ..RuntimeSnapshot::default()
            });
        snapshot.collection_enabled = self.collection_enabled();
        snapshot
    }

    pub async fn clear_statistics(&self) -> Result<(), String> {
        let mut active = self.session.lock().await;
        let store = self.statistics.clone().ok_or("统计服务不可用")?;
        let display = active.as_ref().map(|s| s.display.clone());
        let runner = match active.as_mut().map(|s| &mut s.worker) {
            Some(Worker::Runner {
                control, status, ..
            }) => {
                if status.borrow().state != RunState::Idle {
                    return Err("请先停止任务，再清空统计。".into());
                }
                let permit = control
                    .try_reserve()
                    .map_err(|_| "运行会话忙或已关闭，请稍后重试。")?;
                Some((permit, status))
            }
            _ => None,
        };
        let empty = tokio::task::spawn_blocking(move || store.clear())
            .await
            .map_err(|e| e.to_string())??;
        if let Some((permit, status)) = runner {
            let generation = empty.generation();
            permit.send(Control::ClearStatistics(Box::new(empty)));
            await_status(status, |s| s.statistics.generation() == generation).await?;
            let cleared = status.borrow().clone();
            if let Some(display) = display {
                lock(&display).snapshot.use_runner(&cleared);
            }
        } else if let Some(display) = display {
            lock(&display).snapshot.statistics = empty;
        }
        Ok(())
    }

    pub async fn statistics_page(
        &self,
        offset: usize,
        latest_only: bool,
        compare_offset: usize,
    ) -> Value {
        let mut page = serde_json::to_value(self.snapshot().await.statistics.comparison_page(
            offset,
            latest_only,
            compare_offset,
        ))
        .expect("statistics page only contains JSON values");
        if let Some(error) = self.statistics.as_ref().and_then(|store| store.error()) {
            page["archiveError"] = Value::String(error);
        }
        page
    }

    pub async fn preview(&self) -> Result<Option<Preview>, String> {
        let (display, cache) = {
            let sessions = self.session.lock().await;
            let Some(session) = sessions.as_ref() else {
                return Ok(None);
            };
            (session.display.clone(), session.preview.clone())
        };
        let mut cache = cache.lock().await;
        let (sequence, image) = {
            let display = lock(&display);
            (display.snapshot.preview_sequence, display.image.clone())
        };
        let (Some(sequence), Some(image)) = (sequence, image) else {
            return Ok(None);
        };
        if let Some((updated, preview)) = cache.as_ref()
            && (preview.sequence == sequence || updated.elapsed() < PREVIEW_INTERVAL)
        {
            return Ok(Some(preview.clone()));
        }
        let preview = tokio::task::spawn_blocking(move || render_preview(sequence, image))
            .await
            .map_err(|error| error.to_string())??;
        *cache = Some((Instant::now(), preview.clone()));
        Ok(Some(preview))
    }

    pub async fn save_diagnostics(&self, directory: PathBuf) -> Result<SavedDiagnostic, String> {
        let _manual = self.manual_capture.lock().await;
        let requested_at_us = model::epoch_us();
        let (display, events, runner) = {
            let sessions = self.session.lock().await;
            let session = sessions.as_ref().ok_or("尚未连接设备。")?;
            let runner = if let Worker::Runner {
                control, status, ..
            } = &session.worker
            {
                Some((control.clone(), status.clone()))
            } else {
                None
            };
            (session.display.clone(), session.events.clone(), runner)
        };
        let observed = if let Some((control, mut status)) = runner {
            let running = status.borrow().state == RunState::Running;
            let deadline = if running {
                Duration::from_secs(2)
            } else {
                CONTROL_TIMEOUT
            };
            tokio::time::timeout(deadline, async {
                if !running && control.send(Control::RefreshFrame).await.is_err() {
                    return None;
                }
                status
                    .wait_for(|state| {
                        state.latest_image.is_some()
                            && state
                                .diagnosis
                                .as_ref()
                                .and_then(|d| d.timing.as_ref())
                                .is_some_and(|timing| {
                                    timing
                                        .session_start_unix_us
                                        .saturating_add(timing.capture_end_us)
                                        >= requested_at_us
                                })
                    })
                    .await
                    .ok()
                    .map(|view| view.clone())
            })
            .await
            .ok()
            .flatten()
        } else {
            None
        };
        let (snapshot, frame, history) = {
            let display = lock(&display);
            let mut snapshot = display.snapshot.clone();
            let frame = if let Some(observed) = observed {
                snapshot.use_runner(&observed);
                observed.latest_image
            } else {
                display.image.clone()
            }
            .ok_or("当前没有画面。")?;
            let history = display.history.snapshot(
                snapshot
                    .frame_diagnostic
                    .as_ref()
                    .and_then(|d| d.timing.as_deref()),
            );
            (snapshot, frame, history)
        };
        let saved = tokio::task::spawn_blocking(move || {
            save_capture(&directory, snapshot, frame, history, requested_at_us)
        })
        .await
        .map_err(|error| error.to_string())??;
        events.emit(RuntimeEvent::new(
            "diagnostic",
            if saved.stale {
                "未取得新画面，已保存最后一帧"
            } else {
                "已保存原图和诊断"
            },
            json!(&saved),
        ));
        Ok(saved)
    }

    pub async fn control(
        &self,
        request: ControlRequest,
        local: Option<(Arc<crate::settings::LocalSettings>, RunLimit)>,
    ) -> Result<(), String> {
        let mut active = self.session.lock().await;
        let session = active.as_mut().ok_or("尚未连接设备。")?;
        if session.mode != ConnectionMode::InputEnabled || self.review_mode {
            return Err("只读连接不允许启动或控制游戏。".into());
        }
        let Worker::Runner {
            control, status, ..
        } = &mut session.worker
        else {
            return Err("当前连接没有运行控制。".into());
        };
        let command = plan_control(&status.borrow(), &request)?;
        let battle = request.battle;
        let mut applied_settings = None;
        let mut applied_run = Value::Null;
        if matches!(command, Control::Start)
            && let Some(saved) = session.start_settings.as_ref()
        {
            let assets = Arc::clone(&saved.assets);
            let old = saved.active.clone();
            let previous_limit = saved.limit;
            let formal_watchdog = saved.formal_watchdog;
            // An idle connection has not validated any task, even when its
            // settings match Start. Never infer the task from the last report.
            let settings = tokio::task::spawn_blocking(move || {
                let (latest, limit) = match local {
                    Some((local, limit)) => local.active_for_start(&assets, limit)?,
                    None => (old, previous_limit),
                };
                let mut profile = compile_profile(&assets, &latest)?;
                if profile.engine.mode == RunMode::Formal {
                    profile.engine.watchdog = formal_watchdog;
                }
                let config = configure_task(profile, battle, limit)?;
                Ok::<_, String>((latest, limit, Arc::new(config)))
            })
            .await
            .map_err(|error| error.to_string())??;
            applied_settings = Some(settings);
        } else if matches!(command, Control::Start) && battle != Default::default() {
            return Err("当前连接缺少战斗配置，请重新连接。".into());
        }
        if matches!(command, Control::StopRun) {
            stop_runner(control, status, true).await?;
            let stopped = status.borrow().clone();
            lock(&session.display).snapshot.use_runner(&stopped);
        } else if let Some((settings, limit, config)) = applied_settings {
            start_configured(control, Arc::clone(&config), CONTROL_TIMEOUT)
                .await
                .map_err(|error| match error {
                    StartError::TimedOut => "等待开始运行超时，启动请求已取消。",
                    StartError::Unavailable => "运行会话当前不可用。",
                    StartError::NotIdle => "当前状态不允许开始运行。",
                })?;
            let cultivation_profile = plan::CultivationProfileView::from_settings(&settings);
            if let Some(saved) = session.start_settings.as_mut() {
                saved.active = settings;
                // Stand-alone combat clears its own farm goals and limits.
                // Keep the user's requested stop condition for the next farm run.
                saved.limit = limit;
            }
            let mut display = lock(&session.display);
            display.snapshot.use_runner(&status.borrow());
            display.snapshot.cultivation_profile = Some(cultivation_profile);
            display.snapshot.engine_mode = Some(format!("{:?}", config.engine.mode));
            display.snapshot.capture_cadence = Some(format!("{:?}", config.engine.performance));
            display.snapshot.delay_multiplier = Some(config.engine.delay_multiplier);
            applied_run = json!({
                "chapter": format!("{:?}", config.rules.entry.chapter),
                "targetMap": format!("{:?}", config.rules.codex.target),
                "season": config.vision.season,
                "qualifiedLimit": config.rules.entry.qualified_saves,
                "consecutiveLimit": config.rules.entry.complete_rounds,
            });
        } else {
            control
                .send(command)
                .await
                .map_err(|_| "运行会话已结束。")?;
        }
        let event = RuntimeEvent::new(
            "control",
            request.action.label(),
            json!({
                "command": format!("{:?}", request.action),
                "battle": matches!(request.action, ControlAction::Start).then_some(battle),
                "appliedRunSettings": applied_run,
            }),
        );
        lock(&session.display).history.event(&event);
        session.events.emit(event);
        Ok(())
    }

    pub async fn route_navigation(&self, enabled: bool) -> Result<RuntimeSnapshot, String> {
        let mut active = self.session.lock().await;
        let session = active.as_mut().ok_or("尚未连接设备。")?;
        if session.mode != ConnectionMode::InputEnabled || self.review_mode {
            return Err("只读连接不支持切换运行策略。".into());
        }
        let Worker::Runner {
            control, status, ..
        } = &mut session.worker
        else {
            return Err("当前连接没有运行控制。".into());
        };
        control
            .send(Control::RouteNavigation(enabled))
            .await
            .map_err(|_| "运行会话已结束。")?;
        await_status(status, |view| view.route_navigation == enabled).await?;
        let event = RuntimeEvent::new(
            "control",
            if enabled {
                "天使导航已开启"
            } else {
                "天使导航已关闭，按每次分路选路"
            },
            json!({"routeNavigation": enabled}),
        );
        let mut display = lock(&session.display);
        display.snapshot.use_runner(&status.borrow());
        display.history.event(&event);
        session.events.emit(event);
        Ok(display.snapshot.clone())
    }

    pub async fn disconnect(&self) -> Result<(), String> {
        let mut active = self.session.lock().await;
        let Some(session) = active.as_mut() else {
            return Ok(());
        };
        let stop_result = if let Worker::Runner {
            control, status, ..
        } = &mut session.worker
            && !control.is_closed()
        {
            stop_runner(control, status, false).await
        } else {
            Ok(())
        };
        let mut session = active.take().expect("an attached session was checked");
        let result = match &mut session.worker {
            Worker::Preview { shutdown, task } => {
                if let Some(signal) = shutdown.take() {
                    let _ = signal.send(());
                }
                finish_task(task).await
            }
            Worker::Runner {
                runner, monitor, ..
            } => {
                if stop_result.is_err() {
                    runner.abort();
                    monitor.abort();
                    stop_result
                } else {
                    let (runner, monitor) = tokio::join!(finish_task(runner), finish_task(monitor));
                    runner.and(monitor)
                }
            }
        };
        session
            .events
            .emit(RuntimeEvent::new("connection", "连接已断开", Value::Null));
        result
    }
}

fn lock<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn display_driver_error(error: DriverError) -> String {
    match error {
        DriverError::Transport("ADB process spawn") => {
            "无法启动 ADB。请在设置中选择模拟器目录下的 adb.exe，再重新连接。".into()
        }
        DriverError::DeadlineExceeded => "设备响应超时。".into(),
        DriverError::InvalidFrame("adb screencap requires 1280×720 or 720×1280") => {
            "画面尺寸不受支持，请将模拟器调整为 1280×720 或 720×1280，再重新连接。".into()
        }
        DriverError::InvalidFrame(reason) => format!("画面无效 {reason}"),
        DriverError::BackendUnavailable("LDPlayer connection changed" | "LDPlayer ADB offline") => {
            display_ld_error(error)
        }
        DriverError::BackendUnavailable(reason) => format!("设备不可用 {reason}"),
        other => format!("设备连接失败 {other:?}"),
    }
}

fn display_ld_error(error: DriverError) -> String {
    match error {
        DriverError::BackendUnavailable("LDPlayer installation") => {
            "未找到雷电模拟器，请指定安装目录。"
        }
        DriverError::BackendUnavailable("LDPlayer installation directory") => {
            "雷电安装目录无效，请重新选择。"
        }
        DriverError::BackendUnavailable("LDPlayer manager") => {
            "未找到雷电管理工具，请检查安装目录。"
        }
        DriverError::BackendUnavailable("multiple LDPlayer installations") => {
            "发现多个雷电安装，请指定要使用的安装目录。"
        }
        DriverError::BackendUnavailable(
            "LDPlayer ADB ownership conflict" | "LDPlayer connection changed",
        ) => "无法确认所选雷电实例对应的设备，请刷新后重新选择。",
        DriverError::BackendUnavailable("LDPlayer adb.exe") => {
            "未找到雷电的 ADB，请检查安装或指定可用的 ADB。"
        }
        DriverError::BackendUnavailable("LDPlayer incompatible ADB server") => {
            "当前 ADB 服务与所选工具版本不兼容，请选择匹配的 ADB。"
        }
        DriverError::BackendUnavailable("LDPlayer ADB offline" | "LDPlayer local ADB server") => {
            "所选雷电实例的本地 ADB 尚不可用，请检查模拟器设置或等待安卓启动。"
        }
        DriverError::DeadlineExceeded => "雷电响应超时，请刷新实例后重试。",
        DriverError::BackendUnavailable("LDPlayer requires Windows") => "雷电连接仅支持 Windows。",
        DriverError::Transport("invalid LDPlayer instance list") => {
            "雷电返回了无法读取的实例列表，请检查模拟器版本。"
        }
        DriverError::Transport("LDPlayer instance query failed") => {
            "无法读取雷电实例，请刷新重试。"
        }
        other => return display_driver_error(other),
    }
    .into()
}

fn requested_access(request: &ConnectRequest, review_mode: bool) -> Result<DriverAccess, String> {
    match request.mode {
        ConnectionMode::ReadOnly => Ok(DriverAccess::ReadOnly),
        ConnectionMode::InputEnabled if review_mode => Err("验收模式仅开放只读连接。".into()),
        ConnectionMode::InputEnabled if !request.approved => {
            Err("请确认允许向选定设备发送游戏输入。".into())
        }
        ConnectionMode::InputEnabled => Ok(DriverAccess::InputEnabled),
    }
}

fn select_instance(instances: &[InstanceInfo], id: u32) -> Result<InstanceInfo, String> {
    let instance = instances
        .iter()
        .find(|instance| instance.id == id)
        .ok_or("实例已不存在，请重新刷新实例列表。")?;
    if instance.running {
        Ok(instance.clone())
    } else {
        Err("选定实例尚未运行。".into())
    }
}

fn needs_local_adb(adb: &std::path::Path, serial: &str, path: Option<&std::ffi::OsStr>) -> bool {
    adb == std::path::Path::new("adb")
        && (is_local_emulator_serial(serial)
            || serial
                .parse::<std::net::SocketAddr>()
                .is_ok_and(|addr| addr.ip().is_loopback() && addr.port() != 0))
        && !path.is_some_and(|paths| {
            std::env::split_paths(paths).any(|dir| dir.join("adb.exe").is_file())
        })
}

fn is_local_emulator_serial(serial: &str) -> bool {
    serial.strip_prefix("emulator-").is_some_and(|port| {
        !port.starts_with('0')
            && port.bytes().all(|byte| byte.is_ascii_digit())
            && port
                .parse::<u16>()
                .is_ok_and(|number| number >= 5554 && number % 2 == 0)
    })
}

fn bundled_mumu_adb(installation: &MuMuInstallation, configured: PathBuf) -> PathBuf {
    if configured != std::path::Path::new("adb") {
        return configured;
    }
    installation.adb().unwrap_or(configured)
}

fn restart_for(
    mode: ConnectionMode,
    policy: WatchdogPolicy,
    target: Option<RestartGame>,
) -> Result<SessionRecovery, String> {
    if mode != ConnectionMode::InputEnabled {
        return Ok(SessionRecovery::Pause);
    }
    match policy {
        WatchdogPolicy::Pause => Ok(SessionRecovery::Pause),
        WatchdogPolicy::RestartRound { protect_qualified } => Ok(SessionRecovery::RestartRound {
            protect_qualified,
            fallback: target,
        }),
        WatchdogPolicy::AdbRestart => {
            let target = target.ok_or("所选实例没有 ADB 序列号，无法配置自动重启。")?;
            Ok(SessionRecovery::RestartGame(target))
        }
    }
}

async fn discover(manual: Option<PathBuf>) -> Result<MuMuInstallation, DriverError> {
    tokio::task::spawn_blocking(move || {
        MuMuInstallation::discover_with_preference(manual.as_deref())
    })
    .await
    .map_err(|_| DriverError::Transport("MuMu discovery task failed"))?
}

fn prepare(
    assets: PathBuf,
    settings: SugarSettings,
    models: Option<ModelConfig>,
    limit: RunLimit,
) -> Result<Prepared, String> {
    let bytes = std::fs::read(&assets)
        .map_err(|error| format!("无法加载运行资源 {} {error}", assets.display()))?;
    let resource_sha256 = format!("{:x}", Sha256::digest(&bytes));
    let data = Assets::from_runtime_zip(&bytes)
        .map_err(|error| format!("无法加载运行资源 {} {error}", assets.display()))?;
    drop(bytes);
    let provider = models.as_ref().map(LocalOcr::load).unwrap_or_default();
    let mut observer = LiveObserver::from_assets(data, Config::default(), provider, None)
        .map_err(|error| format!("无法加载运行资源 {} {error}", assets.display()))?
        .with_combat_guide(sugar_vision::CombatGuide::load(assets.parent()))
        .with_route_survey();
    let mut compiled = compile_profile(observer.assets(), &settings)?;
    observer.set_vision_config(compiled.vision);
    observer.prepare(&mut compiled.rules);
    Ok(Prepared {
        observer,
        engine: compiled.engine,
        rules: compiled.rules,
        goals: compiled.goals,
        settings,
        requested_limit: limit,
        resource_sha256,
    })
}

fn configure_task(
    mut profile: RunConfiguration,
    mut battle: CombatConfig,
    limit: RunLimit,
) -> Result<RunConfiguration, String> {
    match battle.mode {
        TaskMode::Farm => {
            battle.strategy = Strategy::Auto;
            battle.auto_end_turn = false;
        }
        TaskMode::Assist => return Err("智能辅助暂未开放。".into()),
        TaskMode::Sortie => return Err("独立出击暂未开放，请使用普通刷档。".into()),
        TaskMode::Current if battle.strategy == Strategy::Yuki => {
            return Err("本场友纪出牌暂未开放。".into());
        }
        _ => {}
    }
    profile.set_combat(battle)?;
    if battle.mode == TaskMode::Farm {
        if profile.rules.entry.auto_character.is_some()
            && profile.rules.entry.formation_slot.is_none()
        {
            return Err("请打开「编辑编队」，登记培养角色在游戏中的位置，再开始刷取。".into());
        }
        limit.apply(&mut profile.rules, &profile.goals)?;
    }
    Ok(profile)
}

impl RunLimit {
    fn apply(self, rules: &mut RoundConfig, goals: &GoalLedger) -> Result<(), String> {
        use sugar_core::entry::LimitProblem;
        let mut entry = rules.entry;
        (entry.complete_rounds, entry.qualified_saves) = match self.basis {
            StopBasis::QualifiedSaves => (0, self.count),
            StopBasis::Consecutive => (self.count, 0),
        };
        match entry.limit_problem(goals) {
            Some(LimitProblem::NeedsFullFlow) => {
                return Err(
                    "计数停止需要完整通关。请调整运行终点，或在设置里把停止数量设为 0。".into(),
                );
            }
            Some(LimitProblem::NeedsRequiredGoal) => {
                return Err(
                    "按达标存档停止需要至少一个必达目标。请调整运行参数，或在设置里改用连续通关。"
                        .into(),
                );
            }
            None => rules.entry = entry,
        }
        Ok(())
    }
}

fn compile_profile(assets: &Assets, settings: &SugarSettings) -> Result<RunConfiguration, String> {
    let catalog = SettingsCatalog::new(assets).map_err(|error| error.to_string())?;
    let mut compiled = settings
        .compile(&catalog, false)
        .map_err(|error| error.to_string())?;
    let goals = GoalLedger::new(compiled.goals);
    let vision = Config {
        locale: Some(compiled.locale.code().into()),
        season: compiled.effective_season.map(i64::from),
        farming_mode: true,
    };
    // The desktop recovery setting governs formal mode; the legacy toggle still applies to debug.
    if compiled.engine.mode == RunMode::Formal || compiled.engine.watchdog != Watchdog::Disabled {
        compiled.engine.watchdog = Watchdog::Recover;
    }
    Ok(RunConfiguration {
        engine: compiled.engine,
        rules: compiled.round,
        goals,
        vision,
    })
}

async fn observe(
    mut prepared: Prepared,
    frame: RgbaFrame,
    sequence: u64,
    clock: TimingClock,
    mut timing: FrameTiming,
) -> Result<(Prepared, RgbaFrame, Diagnosis), String> {
    let (done, observed) = oneshot::channel();
    std::thread::Builder::new()
        .name("sugar-preview-observer".into())
        .spawn(move || {
            let started = Instant::now();
            let result = prepared
                .observer
                .observe(&frame, sequence, &prepared.rules, &prepared.goals)
                .map_err(|error| error.to_string())
                .map(|observed| (prepared, frame, observed.diagnosis, started, Instant::now()));
            let _ = done.send(result);
        })
        .map_err(|error| error.to_string())?;
    let (prepared, frame, mut diagnosis, started, finished) =
        tokio::time::timeout(OBSERVATION_TIMEOUT, observed)
            .await
            .map_err(|_| format!("预览画面识别超过 {} ms", OBSERVATION_TIMEOUT.as_millis()))?
            .map_err(|error| error.to_string())??;
    timing.sequence = Some(sequence);
    timing.observer_start_us = Some(clock.at(started.into()));
    timing.observer_end_us = Some(clock.at(finished.into()));
    timing.observation_received_us = Some(clock.at(Instant::now().into()));
    timing.identify(diagnosis.frame);
    timing.outcome = "previewOnly";
    diagnosis.timing = Some(Arc::new(timing));
    Ok((prepared, frame, diagnosis))
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

async fn preview_only<D: DeviceDriver>(
    mut driver: TimedDriver<D>,
    mut prepared: Prepared,
    display: Arc<StdMutex<Display>>,
    events: EventSink,
    mut shutdown: oneshot::Receiver<()>,
    clock: TimingClock,
) {
    let mut interval = tokio::time::interval(PREVIEW_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut sequence = 1;
    let mut samples = collection::Sampler::default();
    let mut scenes = SceneContinuity::default();
    loop {
        let captured = tokio::select! {
            biased;
            _ = &mut shutdown => break,
            result = async {
                let due = interval.tick().await;
                let started = Instant::now();
                let result = driver.capture_rgba().await;
                (due, started, result)
            } => result,
        };
        let (capture_due, capture_started, capture) = captured;
        let captured_at = Instant::now();
        let timing = FrameTiming::capture(
            clock,
            capture_due,
            capture_started.into(),
            captured_at.into(),
        );
        let frame = match capture {
            Ok(frame) => frame,
            Err(error) => {
                samples.interrupted();
                set_error(&display, &events, display_driver_error(error));
                continue;
            }
        };
        let observed = tokio::select! {
            biased;
            _ = &mut shutdown => break,
            result = observe(prepared, frame, sequence, clock, timing) => result,
        };
        match observed {
            Ok((state, frame, mut diagnosis)) => {
                prepared = state;
                sequence += 1;
                scenes.annotate(&mut diagnosis, captured_at);
                let sample = samples.observe(events.collection_enabled(), &diagnosis, &frame);
                let mut display = lock(&display);
                if let Some(timing) = &diagnosis.timing {
                    display
                        .history
                        .timing(&TimingEvent::Frame((**timing).clone()));
                }
                display
                    .snapshot
                    .use_diagnosis(&diagnosis, Some(elapsed_ms(capture_started)));
                display.image = Some(frame);
                if let Some(sample) = sample {
                    let timeline = display.history.for_incident(sample.evidence.timing(), None);
                    drop(display);
                    events.archive_sample(sample, timeline);
                }
            }
            Err(error) => {
                set_error(&display, &events, error);
                break;
            }
        }
    }
}

fn set_error(display: &StdMutex<Display>, events: &EventSink, error: String) {
    let mut display = lock(display);
    if display.snapshot.error.as_ref() != Some(&error) {
        display.snapshot.error = Some(error.clone());
        let event = events.stamp(RuntimeEvent::new("error", error, Value::Null));
        display.history.event(&event);
        drop(display);
        events.emit(event);
    }
}

async fn monitor_runner(
    mut statuses: watch::Receiver<RunStatus>,
    mut messages: broadcast::Receiver<sugar_runner::RunEvent>,
    display: Arc<StdMutex<Display>>,
    events: EventSink,
    statistics_store: Option<Arc<StatisticsStore>>,
    control: Option<mpsc::WeakSender<Control>>,
) {
    let mut events_open = true;
    let mut status_open = true;
    let mut samples = collection::Sampler::default();
    let mut collection_changes = events.collection_changes();
    let mut refresh = collection::IdleRefresh::new(control);
    let mut notices = push::Notices::default();
    let mut observed = statistics_store.as_ref().map(|store| store.snapshot());
    let mut retry = statistics_store
        .as_ref()
        .filter(|store| store.pending())
        .map(|_| tokio::time::Instant::now());
    // Poll the single disk writer alongside the feeds. While it runs, stage
    // only the newest snapshot and drain that last change on disconnect.
    let mut writer: Option<JoinHandle<Result<(), String>>> = None;
    let mut flush = false;
    let mut final_attempt = false;
    while events_open || status_open || writer.is_some() {
        let idle_collection =
            status_open && events.collection_enabled() && refresh.active(statuses.borrow().state);
        tokio::select! {
            _ = collection_changes.changed(), if status_open => samples.interrupted(),
            _ = refresh.wait(), if idle_collection => {
                if events.collection_enabled() && !statuses.has_changed().unwrap_or(true) {
                    refresh.request(&statuses.borrow());
                }
            }
            _ = async {
                if let Some(deadline) = retry {
                    tokio::time::sleep_until(deadline).await;
                }
            }, if retry.is_some() && writer.is_none() => flush = true,
            saved = async { writer.as_mut().unwrap().await }, if writer.is_some() => {
                writer = None;
                if let Err(error) = saved.map_err(|e| e.to_string()).and_then(|result| result) {
                    if retry.is_none() {
                        events.emit(RuntimeEvent::new("error", error, json!({"stage": "statisticsArchive"})));
                    }
                    let pending = statistics_store.as_ref().is_some_and(|store| store.pending());
                    retry = (status_open && pending)
                        .then(|| tokio::time::Instant::now() + Duration::from_secs(2));
                    // A write started before disconnect can fail after both feeds close.
                    // Give the latest snapshot one final attempt, without a retry timer.
                    flush = !status_open && pending && !final_attempt;
                } else {
                    retry = None;
                    flush = statistics_store.as_ref().is_some_and(|store| store.pending());
                }
            }
            result = statuses.changed(), if status_open => {
                match result {
                    Ok(()) => {
                        let (archive, sample) = {
                            let state = statuses.borrow_and_update();
                            notices.observe(&state, &events);
                            refresh.observed(&state);
                            let sample = match (&state.diagnosis, &state.latest_image) {
                                (Some(diagnosis), Some(image)) => {
                                    samples.observe(events.collection_enabled(), diagnosis, image)
                                }
                                _ => {
                                    samples.interrupted();
                                    None
                                }
                            };
                            let mut display = lock(&display);
                            display.snapshot.use_runner(&state);
                            if let Some(image) = state.latest_image.as_ref() {
                                display.image = Some(image.clone());
                            }
                            let archive = observed.as_ref()
                                .filter(|saved| !saved.same_archive(&state.statistics))
                                .map(|_| state.statistics.clone());
                            (archive, sample)
                        };
                        if let Some(sample) = sample {
                            let timeline = lock(&display).history.for_incident(sample.evidence.timing(), None);
                            events.archive_sample(sample, timeline);
                        }
                        if let (Some(snapshot), Some(store)) = (archive, &statistics_store) {
                            observed = Some(snapshot.clone());
                            store.stage(snapshot);
                            flush = retry.is_none() || writer.is_some();
                        }
                    }
                    Err(_) => {
                        status_open = false;
                        flush |= retry.is_some() && writer.is_none();
                    }
                }
            }
            result = messages.recv(), if events_open => match result {
                Ok(sugar_runner::RunEvent::Timing(timing)) => {
                    lock(&display).history.timing(&timing);
                    events.archive_timing(timing);
                }
                Ok(sugar_runner::RunEvent::RouteSurveyFailed { frames, run_start_us, map }) => {
                    let evidence = incidents::Evidence::Survey(frames);
                    let mut timeline = lock(&display).incident_timeline(evidence.timing(), run_start_us);
                    timeline["runStartUs"] = json!(run_start_us);
                    timeline["map"] = json!(map);
                    events.archive_incident(evidence, timeline);
                }
                Ok(sugar_runner::RunEvent::DiagnosticIncident(incident)) => {
                    let use_recent_timing = incident.details["finishedMs"].is_u64()
                        || incident.details["hostResultUpdate"] == true;
                    let run_start_us = incident.details["runStartUs"].as_u64();
                    let evidence = incidents::Evidence::Scene(incident);
                    let timeline = lock(&display).incident_timeline(if use_recent_timing {
                        None
                    } else {
                        evidence.timing()
                    }, run_start_us);
                    events.archive_incident(evidence, timeline);
                }
                Ok(message) => {
                    if matches!(message, sugar_runner::RunEvent::CaptureFailed(_)
                        | sugar_runner::RunEvent::ObservationFailed(_))
                    {
                        refresh.finished();
                        samples.interrupted();
                    }
                    if let sugar_runner::RunEvent::Decision(step, event, route, diagnosis) = &message {
                        let mut decision = model::RuntimeDecision::from_step(
                            step,
                            event.as_deref(),
                            route.as_deref(),
                        );
                        decision.domain = diagnosis.as_ref().and_then(|frame| {
                            frame.last_decision.as_ref().filter(|last| {
                                last.sequence == frame.frame.sequence && last.step == *step
                            }).map(|last| last.domain.label())
                        });
                        if let Some(reason) = model::gateway_reason(diagnosis.as_deref()) {
                            decision.text = reason.to_owned().into();
                        } else if let Some((_, detail)) = model::mask_action(step,diagnosis.as_deref()) {
                            decision.text = detail.into();
                        }
                        lock(&display).snapshot.decision = Some(decision);
                    }
                    if let Some(event) = RuntimeEvent::from_runner(message).map(|event| events.stamp(event)) {
                        {
                            let mut display = lock(&display);
                            if event.kind == "error" {
                                display.snapshot.error = Some(event.detail.clone());
                            }
                            display.history.event(&event);
                        }
                        events.emit(event);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(count)) => {
                    lock(&display).history.dropped(count);
                    events.emit(RuntimeEvent::new("error", "运行日志接收延迟", json!({"skipped": count})));
                }
                Err(broadcast::error::RecvError::Closed) => events_open = false,
            }
        }
        if flush
            && writer.is_none()
            && let Some(store) = &statistics_store
        {
            let store = store.clone();
            final_attempt = !status_open;
            writer = Some(tokio::task::spawn_blocking(move || store.flush()));
            flush = false;
        }
    }
}

fn plan_control(view: &RunStatus, request: &ControlRequest) -> Result<Control, String> {
    let choose = view.state == RunState::Paused
        && view.pause == Some(sugar_core::PauseReason::FormationPosition);
    match request.action {
        ControlAction::CultivateTop if choose => {
            Ok(Control::ResumeWithPosition(sugar_core::GoalActor::Top))
        }
        ControlAction::CultivateMiddle if choose => {
            Ok(Control::ResumeWithPosition(sugar_core::GoalActor::Middle))
        }
        ControlAction::CultivateBottom if choose => {
            Ok(Control::ResumeWithPosition(sugar_core::GoalActor::Bottom))
        }
        ControlAction::Start if view.state == RunState::Idle => Ok(Control::Start),
        ControlAction::Pause if view.state == RunState::Running => Ok(Control::Pause),
        ControlAction::Resume if view.state == RunState::Paused => Ok(Control::Resume),
        ControlAction::Stop if matches!(view.state, RunState::Running | RunState::Paused) => {
            Ok(Control::StopRun)
        }
        _ => Err("当前状态不允许此操作。".into()),
    }
}

async fn await_status(
    status: &mut watch::Receiver<RunStatus>,
    condition: impl Fn(&RunStatus) -> bool,
) -> Result<(), String> {
    tokio::time::timeout(CONTROL_TIMEOUT, status.wait_for(condition))
        .await
        .map_err(|_| "等待运行状态变更超时。".to_owned())?
        .map(|_| ())
        .map_err(|_| "运行会话已关闭。".into())
}

async fn stop_runner(
    control: &mpsc::Sender<Control>,
    status: &mut watch::Receiver<RunStatus>,
    keep_connected: bool,
) -> Result<(), String> {
    let (command, target) = if keep_connected {
        (Control::StopRun, RunState::Idle)
    } else {
        (Control::Stop, RunState::Stopped)
    };
    if status.borrow().state != target {
        tokio::time::timeout(CONTROL_TIMEOUT, async {
            control
                .send(command)
                .await
                .map_err(|_| "运行会话已关闭。")?;
            status
                .wait_for(|view| view.state == target)
                .await
                .map(|_| ())
                .map_err(|_| "运行会话已关闭。")
        })
        .await
        .map_err(|_| "等待运行状态变更超时。")??;
    }
    Ok(())
}

async fn finish_task<T>(task: &mut JoinHandle<T>) -> Result<(), String> {
    match tokio::time::timeout(CONTROL_TIMEOUT, &mut *task).await {
        Ok(result) => result.map(|_| ()).map_err(|error| error.to_string()),
        Err(_) => {
            task.abort();
            Err("等待运行线程结束超时，已退出会话。".into())
        }
    }
}

#[cfg(test)]
mod tests;
