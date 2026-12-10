mod diagnostics;
mod incidents;
mod io;
mod model;
mod route_diagnostics;
mod smoke;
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
    GoalLedger, RunMode, TransactionId, Watchdog,
    round::{Round, RoundConfig},
    settings::{SettingsCatalog, SugarSettings},
};
use sugar_driver::{
    AdbDriver, DeviceDriver, DriverAccess, DriverError, InstanceInfo, MuMuInstallation,
    MuMuIpcDriver, TimedDriver,
};
use sugar_ocr_onnx::{LocalOcr, ModelConfig};
use sugar_runner::{
    Control, Diagnosis, FrameTiming, LiveObserver, OBSERVATION_TIMEOUT, Observer, RunConfiguration,
    RunState, RunStatus, Runner, StartError, TimingClock, TimingEvent, start_configured,
};
use sugar_vision::{Config, RgbaFrame};
use tokio::{
    sync::{Mutex, broadcast, mpsc, oneshot, watch},
    task::JoinHandle,
};

use self::io::{EventSink, render_preview, save_capture};
pub use self::io::{Preview, SavedDiagnostic};
pub(crate) use incidents::Store as IncidentStore;
pub use model::{
    ConnectRequest, ConnectionMode, ControlAction, ControlRequest, DeviceSource, InstanceRow,
    RuntimeEvent, RuntimeSnapshot, WatchdogPolicy,
};
pub(crate) use smoke::run as run_portable_smoke;
use watchdog::RestartGame;

const DRIVER_TIMEOUT: Duration = Duration::from_secs(5);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(8);
const PREVIEW_INTERVAL: Duration = Duration::from_millis(334);
static SESSION_INDEX: AtomicU64 = AtomicU64::new(0);

pub struct RuntimeManager {
    review_mode: bool,
    session: Mutex<Option<Session>>,
    events: EventSink,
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
    complete_rounds: u16,
}

struct Display {
    snapshot: RuntimeSnapshot,
    image: Option<RgbaFrame>,
    history: diagnostics::History,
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
    resource_sha256: String,
}

impl RuntimeManager {
    pub fn new(logs: PathBuf, platform: Arc<crate::platform::PlatformStore>) -> Self {
        let mut runtime =
            Self::for_mode(logs, std::env::var_os("SUGAR_DESKTOP_ACCEPTANCE").is_some());
        runtime.events = runtime.events.with_incidents(platform);
        runtime
    }

    fn for_mode(logs: PathBuf, review_mode: bool) -> Self {
        Self {
            events: EventSink::new(logs),
            review_mode,
            session: Mutex::new(None),
        }
    }

    pub fn report_error(&self, error: String) {
        self.events
            .emit(RuntimeEvent::new("error", error, Value::Null));
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.events.subscribe()
    }

    pub async fn list_instances(&self) -> Result<Vec<InstanceRow>, String> {
        let Some(installation) = discover().await? else {
            return Ok(Vec::new());
        };
        installation
            .instances(DRIVER_TIMEOUT)
            .await
            .map(|instances| instances.into_iter().map(Into::into).collect())
            .map_err(display_driver_error)
    }

    pub async fn connect(
        &self,
        request: ConnectRequest,
        assets: PathBuf,
        settings: SugarSettings,
        models: Option<ModelConfig>,
        watchdog: WatchdogPolicy,
        complete_rounds: u16,
    ) -> Result<RuntimeSnapshot, String> {
        let access = requested_access(&request, self.review_mode)?;
        let mut active = self.session.lock().await;
        if active.is_some() {
            return Err("请先断开当前设备。".into());
        }

        let route_navigation = request.route_navigation.unwrap_or(true);
        let mut prepared =
            tokio::task::spawn_blocking(move || prepare(assets, settings, models, complete_rounds))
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
        let session = match request.source {
            DeviceSource::Mumu => {
                let id = request.instance_id.ok_or("请选择 MuMu 实例。")?;
                let installation = discover().await?.ok_or("没有发现 MuMu 安装。")?;
                let instance = select_instance(
                    installation
                        .instances(DRIVER_TIMEOUT)
                        .await
                        .map_err(display_driver_error)?,
                    id,
                )?;
                let mut driver =
                    MuMuIpcDriver::connect(&installation, &instance, access, DRIVER_TIMEOUT)
                        .await
                        .map_err(display_driver_error)?;
                let serial = instance.adb_serial();
                let adb = bundled_mumu_adb(&installation, adb);
                if mode == ConnectionMode::InputEnabled && serial.is_some() {
                    driver = driver.with_adb(&adb).map_err(display_driver_error)?;
                }
                let watchdog = if formal || serial.is_some() {
                    watchdog
                } else {
                    WatchdogPolicy::Pause
                };
                let restart = restart_for(mode, watchdog, adb, serial)?;
                self.attach(driver, prepared, mode, Some(request.source), restart)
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
                let driver = match access {
                    DriverAccess::ReadOnly => AdbDriver::read_only(&adb, &serial),
                    DriverAccess::InputEnabled => {
                        AdbDriver::new(&adb, &serial).map(AdbDriver::with_loopback_reconnect)
                    }
                }
                .map_err(display_driver_error)?;
                let restart = restart_for(mode, watchdog, adb, Some(serial))?;
                self.attach(driver, prepared, mode, Some(request.source), restart)
                    .await?
            }
        };
        let snapshot = lock(&session.display).snapshot.clone();
        *active = Some(session);
        Ok(snapshot)
    }

    async fn attach<D: DeviceDriver + 'static>(
        &self,
        driver: D,
        prepared: Prepared,
        mode: ConnectionMode,
        source: Option<DeviceSource>,
        restart: Option<RestartGame>,
    ) -> Result<Session, String> {
        let mut driver = TimedDriver::new(driver, DRIVER_TIMEOUT);
        let start_settings = (mode == ConnectionMode::InputEnabled).then(|| StartSettings {
            assets: prepared.observer.shared_assets(),
            active: prepared.settings.clone(),
            complete_rounds: prepared.rules.entry.complete_rounds,
        });
        let clock = TimingClock::new();
        let session_id = format!(
            "{}-{}-{}",
            clock.session_start_unix_us(),
            std::process::id(),
            SESSION_INDEX.fetch_add(1, Ordering::Relaxed)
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
                let round = Round::new(engine, rules, goals, 0);
                let (runner, channels) = Runner::new(driver, observer, round);
                let mut runner = runner
                    .with_timing_clock(clock)
                    .with_route_diagnostics()
                    .with_player_diagnostics();
                if let Some(restart) = restart {
                    let events = events.clone();
                    runner = runner.with_formal_recovery(move |intent| {
                        restart.restart(intent.reason, events.clone())
                    });
                }
                let monitor = tokio::spawn(monitor_runner(
                    channels.status.clone(),
                    channels.events,
                    display.clone(),
                    events.clone(),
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
        self.session
            .lock()
            .await
            .as_ref()
            .map(|session| lock(&session.display).snapshot.clone())
            .unwrap_or_default()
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
        local: Option<Arc<crate::settings::LocalSettings>>,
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
        let mut applied_settings = None;
        let mut applied_run = Value::Null;
        if matches!(command, Control::Start)
            && let (Some(local), Some(saved)) = (local, session.start_settings.as_ref())
        {
            let assets = Arc::clone(&saved.assets);
            let old = saved.active.clone();
            let complete_rounds = saved.complete_rounds;
            let changed = tokio::task::spawn_blocking(move || {
                let latest = local.active(&assets)?;
                if latest == old {
                    return Ok(None);
                }
                let config = compile_run(&assets, &latest, complete_rounds)?;
                Ok::<_, String>(Some((latest, Arc::new(config))))
            })
            .await
            .map_err(|error| error.to_string())??;
            if let Some((settings, config)) = changed {
                if status.borrow().pending.is_empty() {
                    applied_settings = Some((settings, config));
                } else {
                    session.events.emit(RuntimeEvent::new(
                        "control",
                        "先按原参数处理待核交易，新参数将在下一次开始时载入",
                        Value::Null,
                    ));
                }
            }
        }
        if matches!(command, Control::StopRun) {
            stop_runner(control, status, true).await?;
            let stopped = status.borrow().clone();
            lock(&session.display).snapshot.use_runner(&stopped);
        } else if let Some((settings, config)) = applied_settings {
            start_configured(control, Arc::clone(&config), CONTROL_TIMEOUT)
                .await
                .map_err(|error| match error {
                    StartError::TimedOut => "等待开始运行超时，启动请求已取消。",
                    StartError::Unavailable => "运行会话当前不可用。",
                    StartError::NotIdle => "当前状态不允许开始运行。",
                    StartError::PendingReceipt => "待核实交易须先人工确认。",
                })?;
            if let Some(saved) = session.start_settings.as_mut() {
                saved.active = settings;
            }
            let mut display = lock(&session.display);
            display.snapshot.use_runner(&status.borrow());
            display.snapshot.engine_mode = Some(format!("{:?}", config.engine.mode));
            display.snapshot.capture_cadence = Some(format!("{:?}", config.engine.performance));
            display.snapshot.delay_multiplier = Some(config.engine.delay_multiplier);
            applied_run = json!({
                "chapter": format!("{:?}", config.rules.entry.chapter),
                "targetMap": format!("{:?}", config.rules.codex.target),
                "season": config.vision.season,
            });
        } else {
            let cancel_id = match &command {
                Control::VerifiedCancel(id) => Some(*id),
                _ => None,
            };
            control
                .send(command)
                .await
                .map_err(|_| "运行会话已结束。")?;
            if let Some(id) = cancel_id {
                await_status(status, |view| {
                    !view.pending.iter().any(|pending| pending.transaction == id)
                })
                .await?;
            }
        }
        let event = RuntimeEvent::new(
            "control",
            request.action.label(),
            json!({
                "command": format!("{:?}", request.action),
                "transactionId": request.transaction_id,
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
        if let Worker::Runner {
            control, status, ..
        } = &mut session.worker
            && !control.is_closed()
        {
            stop_runner(control, status, false).await?;
        }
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
                let runner = finish_task(runner).await;
                let monitor = finish_task(monitor).await;
                runner.and(monitor)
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
        DriverError::DeadlineExceeded => "设备响应超时。".into(),
        DriverError::InvalidFrame(reason) => format!("画面无效 {reason}"),
        DriverError::BackendUnavailable(reason) => format!("设备不可用 {reason}"),
        other => format!("设备连接失败 {other:?}"),
    }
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

fn select_instance(instances: Vec<InstanceInfo>, id: u32) -> Result<InstanceInfo, String> {
    let instance = instances
        .into_iter()
        .find(|instance| instance.id == id)
        .ok_or("实例已不存在。")?;
    if instance.running {
        Ok(instance)
    } else {
        Err("选定实例尚未运行。".into())
    }
}

fn bundled_mumu_adb(installation: &MuMuInstallation, configured: PathBuf) -> PathBuf {
    if configured != std::path::Path::new("adb") {
        return configured;
    }
    ["nx_main/adb.exe", "shell/adb.exe"]
        .into_iter()
        .map(|path| installation.root().join(path))
        .find(|path| path.is_file())
        .unwrap_or(configured)
}

fn restart_for(
    mode: ConnectionMode,
    policy: WatchdogPolicy,
    adb: PathBuf,
    serial: Option<String>,
) -> Result<Option<RestartGame>, String> {
    if mode != ConnectionMode::InputEnabled || policy != WatchdogPolicy::AdbRestart {
        return Ok(None);
    }
    let serial = serial.ok_or("所选实例没有 ADB 序列号，无法配置自动重启。")?;
    Ok(Some(RestartGame::new(adb, serial)))
}

async fn discover() -> Result<Option<MuMuInstallation>, String> {
    match tokio::task::spawn_blocking(MuMuInstallation::discover)
        .await
        .map_err(|error| error.to_string())?
    {
        Ok(installation) => Ok(Some(installation)),
        Err(DriverError::BackendUnavailable(_)) => Ok(None),
        Err(error) => Err(display_driver_error(error)),
    }
}

fn prepare(
    assets: PathBuf,
    settings: SugarSettings,
    models: Option<ModelConfig>,
    complete_rounds: u16,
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
        .with_route_survey();
    let mut compiled = compile_run(observer.assets(), &settings, complete_rounds)?;
    observer.set_vision_config(compiled.vision);
    observer.prepare(&mut compiled.rules);
    Ok(Prepared {
        observer,
        engine: compiled.engine,
        rules: compiled.rules,
        goals: compiled.goals,
        settings,
        resource_sha256,
    })
}

fn compile_run(
    assets: &Assets,
    settings: &SugarSettings,
    complete_rounds: u16,
) -> Result<RunConfiguration, String> {
    let catalog = SettingsCatalog::new(assets).map_err(|error| error.to_string())?;
    let mut compiled = settings
        .compile(&catalog, false)
        .map_err(|error| error.to_string())?;
    compiled.round.entry.complete_rounds = complete_rounds;
    let vision = Config {
        locale: Some(compiled.locale.code().into()),
        season: compiled.effective_season.map(i64::from),
        farming_mode: true,
        region: 0,
    };
    // The desktop recovery setting governs formal mode; the legacy toggle still applies to debug.
    if compiled.engine.mode == RunMode::Formal || compiled.engine.watchdog != Watchdog::Disabled {
        compiled.engine.watchdog = Watchdog::Recover;
    }
    Ok(RunConfiguration {
        engine: compiled.engine,
        rules: compiled.round,
        goals: GoalLedger::new(compiled.goals),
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
        let timing = FrameTiming::capture(
            clock,
            capture_due,
            capture_started.into(),
            Instant::now().into(),
        );
        let frame = match capture {
            Ok(frame) => frame,
            Err(error) => {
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
            Ok((state, frame, diagnosis)) => {
                prepared = state;
                sequence += 1;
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
) {
    let mut events_open = true;
    let mut status_open = true;
    while events_open || status_open {
        tokio::select! {
            result = statuses.changed(), if status_open => {
                match result {
                    Ok(()) => {
                        let state = statuses.borrow_and_update();
                        let mut display = lock(&display);
                        display.snapshot.use_runner(&state);
                        if let Some(image) = state.latest_image.as_ref() {
                            display.image = Some(image.clone());
                        }
                    }
                    Err(_) => status_open = false,
                }
            }
            result = messages.recv(), if events_open => match result {
                Ok(sugar_runner::RunEvent::Timing(timing)) => {
                    lock(&display).history.timing(&timing);
                    events.archive_timing(timing);
                }
                Ok(sugar_runner::RunEvent::RouteSurveyFailed(frames)) => {
                    let evidence = incidents::Evidence::Survey(frames);
                    let timeline = lock(&display).history.for_incident(evidence.timing());
                    events.archive_incident(evidence, timeline);
                }
                Ok(sugar_runner::RunEvent::DiagnosticIncident(incident)) => {
                    let evidence = incidents::Evidence::Scene(incident);
                    let timeline = lock(&display).history.for_incident(evidence.timing());
                    events.archive_incident(evidence, timeline);
                }
                Ok(message) => {
                    if let sugar_runner::RunEvent::Decision(step, event, route) = &message {
                        lock(&display).snapshot.decision = Some(model::RuntimeDecision::from_step(
                            step,
                            event.as_deref(),
                            route.as_deref(),
                        ));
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
    }
}

fn plan_control(view: &RunStatus, request: &ControlRequest) -> Result<Control, String> {
    match request.action {
        ControlAction::Start if view.state == RunState::Idle => Ok(Control::Start),
        ControlAction::Pause if view.state == RunState::Running => Ok(Control::Pause),
        ControlAction::Resume
            if view.state == RunState::Paused
                && (view.mode == RunMode::Formal || view.pending.is_empty()) =>
        {
            Ok(Control::Resume)
        }
        ControlAction::ConfirmResume
            if view.state == RunState::Paused && !view.pending.is_empty() =>
        {
            reviewed_receipt(view, request)?;
            Ok(Control::Resume)
        }
        ControlAction::VerifiedCancel if view.state == RunState::Paused => {
            reviewed_receipt(view, request).map(Control::VerifiedCancel)
        }
        ControlAction::Stop if matches!(view.state, RunState::Running | RunState::Paused) => {
            Ok(Control::StopRun)
        }
        _ => Err("当前状态不允许此操作。待核实交易须先人工确认。".into()),
    }
}

fn reviewed_receipt(view: &RunStatus, request: &ControlRequest) -> Result<TransactionId, String> {
    let id = request
        .transaction_id
        .as_deref()
        .and_then(|id| id.parse::<u64>().ok())
        .map(TransactionId)
        .ok_or("缺少有效的交易编号。")?;
    if view.pending.iter().any(|receipt| receipt.transaction == id) {
        Ok(id)
    } else {
        Err("该交易已变化或已经处理。".into())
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
    let preserve = status.borrow().mode == RunMode::Debug;
    if preserve && status.borrow().state == RunState::Running {
        control
            .send(Control::Pause)
            .await
            .map_err(|_| "运行会话已关闭。")?;
        await_status(status, |view| view.state != RunState::Running).await?;
    }
    let view = status.borrow().clone();
    if preserve && !view.pending.is_empty() {
        return Err("已暂停并保留待核交易。请先确认画面，再停止或断开。".into());
    }
    let (command, target) = if keep_connected {
        (Control::StopRun, RunState::Idle)
    } else {
        (Control::Stop, RunState::Stopped)
    };
    if view.state != target {
        control
            .send(command)
            .await
            .map_err(|_| "运行会话已关闭。")?;
        await_status(status, |view| view.state == target).await?;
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
