use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sugar_core::{
    ActionIntent, ActionTag, AttemptId, DeliveryReport, EngineConfig, EngineEvent, EngineStep,
    EventQuotas, FrameQuality, FrameSnapshot, GoalLedger, GoalStatus, InputCommand, PageId,
    PauseReason, ReceiptEvidence, Recovery, RecoveryIntent, Rotation, RunMode,
    round::{Round, RoundConfig, RoundObservation, RoundStep},
    strategy::BuildPlan,
};
use sugar_driver::{
    Delivery, DeviceDriver, DriverError, DriverResult, Point, Swipe, TimedDriver, to_physical,
};
use sugar_vision::{Config, RgbaFrame};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    time::{Instant, sleep_until, timeout_at},
};

use crate::{
    Diagnosis, DiagnosticIncident, FrameDecision, FrameTiming, IncidentFrame, InputTiming,
    ObservedFrame, Observer, RouteSurveyFrame, SceneContinuity, StatisticsSnapshot, TimingEvent,
    player_diagnostics::{IncidentObservation, IncidentTrace, recovery_input},
    route_diagnostics::RouteSurveyTrace,
    statistics::{RoundResult, RunStatistics},
    timing::TimingClock,
};

pub const CN_GAME_PACKAGE: &str = "com.tencent.czn";
// Covers independent preflight, stop, foreground recheck, launch and verification.
pub const HOST_RECOVERY_TIMEOUT: Duration = Duration::from_secs(25);
const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(75);
const MAX_INPUT_FRAME_AGE: Duration = Duration::from_millis(1_500);
pub const OBSERVATION_TIMEOUT: Duration = MAX_INPUT_FRAME_AGE;

#[derive(Debug)]
pub enum Control {
    Start,
    StartConfigured(ConfiguredStart),
    Pause,
    Resume,
    ResumeWithPosition(sugar_core::GoalActor),
    StopRun,
    ClearStatistics(Box<StatisticsSnapshot>),
    /// End the device session and terminate the actor.
    Stop,
    RouteNavigation(bool),
    /// Capture and diagnose a single idle or paused frame without running rules.
    RefreshFrame,
}

impl Control {
    fn interrupts_work(&self) -> bool {
        matches!(self, Self::Pause | Self::StopRun | Self::Stop)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunState {
    Idle,
    Running,
    Paused,
    Stopped,
}

#[derive(Clone, Debug)]
pub struct RunStatus {
    pub run_start_us: Option<u64>,
    pub confirmed_run_page: Option<PageId>,
    pub battle: Option<crate::BattleReport>,
    pub route_navigation: bool,
    pub state: RunState,
    pub mode: RunMode,
    pub page: Option<FrameSnapshot>,
    pub status: GoalStatus,
    pub completed_rounds: u64,
    pub consecutive_rounds: u16,
    pub consecutive_limit: u16,
    pub qualified_saves: u16,
    pub entry_stop: Option<sugar_core::entry::EntryStop>,
    pub qualified_limit: u16,
    pub continue_after_goal: bool,
    pub plan: Arc<BuildPlan>,
    pub statistics: StatisticsSnapshot,
    pub checkpoint: f64,
    pub quotas: EventQuotas,
    pub ledger: Arc<sugar_core::GoalLedger>,
    pub pause: Option<PauseReason>,
    pub pending: Vec<ReceiptEvidence>,
    pub diagnosis: Option<Arc<Diagnosis>>,
    pub latest_image: Option<RgbaFrame>,
    pub frame_ms: Option<f64>,
    pub route_chart: Option<sugar_core::route_survey_runtime::RouteChart>,
}

#[derive(Clone, Debug)]
pub enum RunEvent {
    Decision(
        EngineStep,
        Option<Arc<sugar_core::route_events::EventDecision>>,
        Option<Arc<sugar_core::route_survey_runtime::RouteDecision>>,
        Option<Arc<Diagnosis>>,
    ),
    RouteSurveyFailed {
        frames: Arc<[RouteSurveyFrame]>,
        run_start_us: Option<u64>,
        map: Option<String>,
    },
    DiagnosticIncident(Arc<DiagnosticIncident>),
    PageObserved {
        diagnosis: Arc<Diagnosis>,
        frame_ms: f64,
    },
    StaleFrame {
        sequence: u64,
        age_ms: u64,
    },
    InputRejected {
        attempt: AttemptId,
        reason: InputRejection,
    },
    Delivery {
        attempt: AttemptId,
        report: DeliveryReport,
    },
    Timing(Box<TimingEvent>),
    Release(DriverResult<()>),
    CaptureFailed(DriverError),
    ObservationFailed(String),
    RecoveryFinished {
        ticket: AttemptId,
        succeeded: bool,
        retry_scheduled: bool,
        handler_available: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InputRejection {
    Unmapped,
    ForegroundUnavailable,
    ForeignForeground,
    ForegroundProbe(DriverError),
    StaleFrame,
}

pub struct RunnerChannels {
    pub control: mpsc::Sender<Control>,
    pub status: watch::Receiver<RunStatus>,
    pub events: broadcast::Receiver<RunEvent>,
}

#[derive(Debug)]
pub struct RunConfiguration {
    pub engine: EngineConfig,
    pub rules: RoundConfig,
    pub goals: GoalLedger,
    pub vision: Config,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartError {
    TimedOut,
    Unavailable,
    NotIdle,
}

#[derive(Debug)]
pub struct ConfiguredStart {
    configuration: Arc<RunConfiguration>,
    deadline: Instant,
    finalized: Arc<AtomicBool>,
    reply: oneshot::Sender<Result<RunStatus, StartError>>,
}

/// Apply the saved configuration and start within one acknowledged request.
pub async fn start_configured(
    control: &mpsc::Sender<Control>,
    configuration: Arc<RunConfiguration>,
    wait: Duration,
) -> Result<RunStatus, StartError> {
    let deadline = Instant::now() + wait;
    let (reply, mut response) = oneshot::channel();
    let finalized = Arc::new(AtomicBool::new(false));
    let request = Control::StartConfigured(ConfiguredStart {
        configuration,
        deadline,
        finalized: Arc::clone(&finalized),
        reply,
    });
    timeout_at(deadline, control.send(request))
        .await
        .map_err(|_| StartError::TimedOut)?
        .map_err(|_| StartError::Unavailable)?;
    let result = match timeout_at(deadline, &mut response).await {
        Ok(result) => result,
        // The actor has claimed the request and will acknowledge its synchronous commit.
        Err(_) if finalized.swap(true, Ordering::AcqRel) => response.await,
        Err(_) => return Err(StartError::TimedOut),
    };
    result.map_err(|_| StartError::Unavailable)?
}

pub type RecoveryFuture = Pin<Box<dyn Future<Output = bool> + Send>>;
type RecoveryHandler =
    Arc<dyn Fn(RecoveryIntent, oneshot::Sender<()>) -> RecoveryFuture + Send + Sync>;

pub struct Runner<D, O> {
    actor: Actor<D>,
    observer: O,
    requests: mpsc::Receiver<ObserveRequest>,
}

impl<D: DeviceDriver, O: Observer> Runner<D, O> {
    pub fn new(driver: TimedDriver<D>, observer: O, mut round: Round) -> (Self, RunnerChannels) {
        observer.prepare(&mut round.config);
        let (control_tx, control) = mpsc::channel(32);
        let (events, event_rx) = broadcast::channel(256);
        let (status, status_rx) = watch::channel(status_from(
            &round,
            (RunState::Idle, None, None),
            None,
            None,
            None,
            None,
            StatisticsSnapshot::default(),
        ));
        let (reader, requests) = mpsc::channel(1);
        let now_base = round.engine.now_ms();
        let actor = Actor {
            driver,
            initial_goals: round.goals.clone(),
            observation_config: Arc::new(round.config.clone()),
            round,
            control,
            status,
            events,
            started: Instant::now(),
            now_base,
            state: RunState::Idle,
            statistics: RunStatistics::default(),
            restart_on_start: false,
            diagnosis: None,
            image: None,
            frame_ms: None,
            captured_at: None,
            scene_continuity: SceneContinuity::default(),
            recover: None,
            formal_recovery_only: false,
            pause: None,
            sequence: 0,
            reader,
            timing: None,
            run_start_us: None,
            route_trace: None,
            player_trace: None,
        };
        (
            Self {
                actor,
                observer,
                requests,
            },
            RunnerChannels {
                control: control_tx,
                status: status_rx,
                events: event_rx,
            },
        )
    }

    pub fn with_statistics_history(mut self, snapshot: &StatisticsSnapshot) -> Self {
        self.actor.statistics.restore(snapshot);
        self.actor.publish();
        self
    }

    /// Enable detailed offline performance records for this connection.
    pub fn with_timing(mut self) -> Self {
        self.actor.timing = Some(TimingClock::new());
        self
    }

    pub fn with_timing_clock(mut self, clock: TimingClock) -> Self {
        self.actor.timing = Some(clock);
        self
    }

    /// Retain a bounded sequence of source images until the next map survey succeeds or fails.
    pub fn with_route_diagnostics(mut self) -> Self {
        self.actor.route_trace = Some(RouteSurveyTrace::default());
        self
    }

    pub fn with_player_diagnostics(mut self) -> Self {
        self.actor.player_trace = Some(IncidentTrace::default());
        self
    }

    /// Configure host recovery. The host future is cancelled on operator pause or stop.
    pub fn with_recovery(
        mut self,
        recover: impl Fn(RecoveryIntent) -> RecoveryFuture + Send + Sync + 'static,
    ) -> Self {
        self.actor.recover = Some(Arc::new(move |intent, _| recover(intent)));
        self
    }

    /// Signal a verified game stop separately from the final launch result.
    pub fn with_formal_recovery(
        mut self,
        recover: impl Fn(RecoveryIntent, oneshot::Sender<()>) -> RecoveryFuture + Send + Sync + 'static,
    ) -> Self {
        self.actor.formal_recovery_only = true;
        self.actor.recover = Some(Arc::new(recover));
        self
    }

    pub async fn run(self) -> Round {
        let Self {
            mut actor,
            observer,
            requests,
        } = self;
        // ORT may block in native code. This worker owns no device or session state
        // and cannot hold the runner or Tokio shutdown open.
        let worker = std::thread::Builder::new()
            .name("sugar-observer".into())
            .spawn(move || serve_observations(observer, requests));
        if let Err(error) = worker {
            actor.emit(RunEvent::ObservationFailed(error.to_string()));
        }
        actor.run().await;
        drop(actor.reader);
        actor.round
    }
}

enum ObserveRequest {
    Clear,
    Configure {
        config: Arc<RunConfiguration>,
        ready: oneshot::Sender<RoundConfig>,
        activate: oneshot::Receiver<()>,
    },
    Read {
        image: RgbaFrame,
        sequence: u64,
        config: Arc<sugar_core::round::RoundConfig>,
        goals: Arc<sugar_core::GoalLedger>,
        gold_focus: Option<sugar_core::LogicalPoint>,
        skip_confirmation_ocr: bool,
        expects_free_equipment: bool,
        done: oneshot::Sender<ObservationReply>,
    },
}

struct ObservationReply {
    started: Instant,
    finished: Instant,
    result: anyhow::Result<ObservedFrame>,
}

fn serve_observations<O: Observer>(mut observer: O, mut requests: mpsc::Receiver<ObserveRequest>) {
    let mut last_config = None;
    while let Some(request) = requests.blocking_recv() {
        match request {
            ObserveRequest::Clear => {
                observer.clear();
                last_config = None;
            }
            ObserveRequest::Configure {
                config,
                ready,
                activate,
            } => {
                if !ready.is_closed() {
                    let mut rules = config.rules.clone();
                    observer.prepare(&mut rules);
                    // A timed-out preparation must leave the current vision settings intact.
                    if ready.send(rules).is_ok() && activate.blocking_recv().is_ok() {
                        observer.configure_vision(config.vision.clone());
                        last_config = None;
                    }
                }
            }
            ObserveRequest::Read {
                image,
                sequence,
                config,
                goals,
                gold_focus,
                skip_confirmation_ocr,
                expects_free_equipment,
                done,
            } => {
                if !done.is_closed() {
                    let started = Instant::now();
                    if last_config
                        .as_ref()
                        .is_some_and(|previous| !Arc::ptr_eq(previous, &config))
                    {
                        observer.clear();
                    }
                    last_config = Some(Arc::clone(&config));
                    observer.safety_gold_focus(gold_focus);
                    let result = observer.observe_with_hints(
                        &image,
                        sequence,
                        &config,
                        &goals,
                        skip_confirmation_ocr,
                        expects_free_equipment,
                    );
                    let _ = done.send(ObservationReply {
                        started,
                        finished: Instant::now(),
                        result,
                    });
                }
            }
        }
    }
}

struct Actor<D> {
    driver: TimedDriver<D>,
    initial_goals: sugar_core::GoalLedger,
    observation_config: Arc<RoundConfig>,
    round: Round,
    control: mpsc::Receiver<Control>,
    status: watch::Sender<RunStatus>,
    events: broadcast::Sender<RunEvent>,
    started: Instant,
    now_base: u64,
    state: RunState,
    statistics: RunStatistics,
    restart_on_start: bool,
    diagnosis: Option<Arc<Diagnosis>>,
    image: Option<RgbaFrame>,
    frame_ms: Option<f64>,
    captured_at: Option<Instant>,
    scene_continuity: SceneContinuity,
    recover: Option<RecoveryHandler>,
    formal_recovery_only: bool,
    pause: Option<PauseReason>,
    sequence: u64,
    reader: mpsc::Sender<ObserveRequest>,
    timing: Option<TimingClock>,
    // A new Start gets its own diagnostic export scope on this connection.
    run_start_us: Option<u64>,
    route_trace: Option<RouteSurveyTrace>,
    player_trace: Option<IncidentTrace>,
}

impl<D: DeviceDriver> Actor<D> {
    fn start_statistics(&mut self) {
        self.run_start_us = self.timing.map(|clock| clock.at(Instant::now()));
        self.statistics.start(&self.round, self.now());
    }

    fn now(&self) -> u64 {
        self.now_base
            .saturating_add(u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX))
    }

    fn emit(&self, event: RunEvent) {
        // UI telemetry must not block delivery reports or operator controls.
        let _ = self.events.send(event);
    }

    fn emit_frame_timing(&self, timing: Option<FrameTiming>, outcome: &'static str) {
        if let Some(mut timing) = timing {
            timing.outcome = outcome;
            self.emit(RunEvent::Timing(Box::new(TimingEvent::Frame(timing))));
        }
    }

    fn emit_input_timing(&self, timing: Option<InputTiming>, report: DeliveryReport) {
        if let (Some(clock), Some(mut timing)) = (self.timing, timing) {
            timing.report_us = clock.at(Instant::now());
            timing.report = format!("{report:?}");
            self.emit(RunEvent::Timing(Box::new(TimingEvent::Input(timing))));
        }
    }

    fn publish(&self) {
        // The ledger can include a long receipt history. Unchanged frames share the
        // last immutable snapshot, including the copy used to finalise a round.
        let previous = Arc::clone(&self.status.borrow().ledger);
        self.status.send_replace(status_from(
            &self.round,
            (self.state, self.pause, self.run_start_us),
            Some(previous),
            self.diagnosis.clone(),
            self.image.clone(),
            self.frame_ms,
            self.statistics
                .snapshot(self.now(), self.round.config.entry.complete_rounds),
        ));
    }

    async fn release(&mut self) {
        if self.round.config.combat.strategy == sugar_core::combat::Strategy::Suggest {
            return;
        }
        let result = self.driver.touch_up().await;
        self.emit(RunEvent::Release(result));
    }

    async fn pause_for(&mut self, reason: PauseReason) {
        self.statistics.pause(self.now());
        self.pause = Some(reason);
        self.state = RunState::Paused;
        self.release().await;
        self.publish();
    }

    async fn command(&mut self, control: Control) {
        match control {
            Control::ClearStatistics(empty) if self.state == RunState::Idle => {
                self.statistics = RunStatistics::default();
                self.statistics.restore(&empty);
            }
            Control::StartConfigured(request) => {
                self.configure_start(request).await;
                return;
            }
            Control::Start if self.state == RunState::Idle => {
                self.scene_continuity = SceneContinuity::default();
                if self.restart_on_start {
                    self.round.restart(self.now(), &self.initial_goals);
                    self.observation_config = Arc::new(self.round.config.clone());
                    let _ = self.reader.try_send(ObserveRequest::Clear);
                    self.restart_on_start = false;
                } else {
                    self.started = Instant::now();
                }
                self.state = RunState::Running;
                self.start_statistics();
            }
            Control::Pause if self.state == RunState::Running => {
                self.finish_incident("unknown", "userPaused");
                self.statistics.pause(self.now());
                self.state = RunState::Paused;
                if let Some(trace) = &mut self.player_trace {
                    trace.clear();
                }
                if let EngineStep::HoldForUser(reason) =
                    self.round.control(self.now(), EngineEvent::Pause)
                {
                    self.pause = Some(reason);
                }
                self.release().await;
            }
            Control::Resume | Control::ResumeWithPosition(_) if self.state == RunState::Paused => {
                if let Control::ResumeWithPosition(actor) = control {
                    if self.pause != Some(PauseReason::FormationPosition) {
                        return;
                    }
                    self.round.choose_cultivation(actor);
                    self.sync_observation_config();
                }
                self.statistics.resume(self.now());
                self.state = RunState::Running;
                self.pause = None;
                let step = self.round.control(self.now(), EngineEvent::Resume);
                self.emit(RunEvent::Decision(step, None, None, None));
            }
            Control::StopRun | Control::Stop => {
                self.finish_incident(
                    "unknown",
                    if matches!(control, Control::StopRun) {
                        "userStopped"
                    } else {
                        "disconnected"
                    },
                );
                let now = self.now();
                self.statistics.finish(
                    &self.round,
                    &self.round.goals,
                    now,
                    RoundResult::Stopped,
                    Some(if matches!(control, Control::StopRun) {
                        "手动停止运行"
                    } else {
                        "已断开连接"
                    }),
                );
                self.statistics.pause(now);
                if let Some(trace) = &mut self.route_trace {
                    trace.clear();
                }
                if let Some(trace) = &mut self.player_trace {
                    trace.clear();
                }
                self.round.control(self.now(), EngineEvent::Pause);
                self.restart_on_start = matches!(control, Control::StopRun);
                self.state = if self.restart_on_start {
                    RunState::Idle
                } else {
                    RunState::Stopped
                };
                self.pause = None;
                self.release().await;
            }
            Control::RouteNavigation(enabled) => {
                self.set_route_navigation(enabled);
            }
            _ => {}
        }
        self.publish();
    }

    async fn configure_start(&mut self, request: ConfiguredStart) {
        let ConfiguredStart {
            configuration: config,
            deadline,
            finalized,
            mut reply,
        } = request;
        if self.state != RunState::Idle {
            let _ = reply.send(Err(StartError::NotIdle));
            return;
        }
        if Instant::now() >= deadline || reply.is_closed() {
            let _ = reply.send(Err(StartError::TimedOut));
            return;
        }
        let (ready, configured) = oneshot::channel();
        let (activate, activation) = oneshot::channel();
        let prepare = ObserveRequest::Configure {
            config: Arc::clone(&config),
            ready,
            activate: activation,
        };
        let prepared = tokio::select! {
            biased;
            _ = reply.closed() => return,
            result = timeout_at(deadline, async {
                self.reader.send(prepare).await.map_err(|_| StartError::Unavailable)?;
                configured.await.map_err(|_| StartError::Unavailable)
            }) => result.unwrap_or(Err(StartError::TimedOut)),
        };
        let mut rules = match prepared {
            Ok(rules) => rules,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        if reply.is_closed() || finalized.swap(true, Ordering::AcqRel) {
            return;
        }
        if Instant::now() >= deadline {
            let _ = reply.send(Err(StartError::TimedOut));
            return;
        }
        rules.disable_route_survey = self.round.config.disable_route_survey;
        if activate.send(()).is_err() {
            let _ = reply.send(Err(StartError::Unavailable));
            return;
        }
        self.round
            .restart_with_config(self.now(), config.engine, rules, config.goals.clone());
        self.initial_goals = config.goals.clone();
        self.observation_config = Arc::new(self.round.config.clone());
        self.diagnosis = None;
        self.image = None;
        self.frame_ms = None;
        self.captured_at = None;
        self.scene_continuity = SceneContinuity::default();
        self.restart_on_start = false;
        self.state = RunState::Running;
        self.start_statistics();
        self.publish();
        let _ = reply.send(Ok(self.status.borrow().clone()));
    }

    async fn run(&mut self) {
        let mut due = Instant::now();
        while self.state != RunState::Stopped {
            let refresh_only = self.state != RunState::Running;
            if refresh_only {
                let command = self.control.recv().await.unwrap_or(Control::Stop);
                due = Instant::now();
                if !matches!(command, Control::RefreshFrame) {
                    self.command(command).await;
                    continue;
                }
            }
            let captured = tokio::select! {
                biased;
                command = self.control.recv() => {
                    self.command(command.unwrap_or(Control::Stop)).await;
                    continue;
                }
                result = async {
                    sleep_until(due).await;
                    let started = Instant::now();
                    (started, self.driver.capture_rgba().await)
                } => result,
            };
            let (frame_started, result) = captured;
            let captured_at = Instant::now();
            let clock = self.timing;
            let mut timing =
                clock.map(|clock| FrameTiming::capture(clock, due, frame_started, captured_at));
            let image = match result {
                Ok(image) => image,
                Err(DriverError::EndOfReplay) if !refresh_only => {
                    self.command(Control::Stop).await;
                    continue;
                }
                Err(error) => {
                    self.emit_frame_timing(timing, "captureFailed");
                    let reason = match error {
                        DriverError::Transport(_) | DriverError::BackendUnavailable(_) => {
                            "captureTransportUnavailable"
                        }
                        DriverError::DeadlineExceeded => "captureTimedOut",
                        DriverError::InvalidFrame(_) => "invalidCapture",
                        _ => "captureFailed",
                    };
                    self.emit(RunEvent::CaptureFailed(error));
                    if !refresh_only && self.round.engine.mode() == RunMode::Formal {
                        let Some(sequence) = self.next_sequence().await else {
                            break;
                        };
                        self.missing_frame(sequence, reason, None).await;
                    }
                    due = Instant::now() + Duration::from_millis(250);
                    continue;
                }
            };
            let Some(sequence) = self.next_sequence().await else {
                break;
            };
            if let Some(timing) = &mut timing {
                timing.sequence = Some(sequence);
            }
            let (done, observed) = oneshot::channel();
            let request = ObserveRequest::Read {
                image: image.clone(),
                sequence,
                config: Arc::clone(&self.observation_config),
                goals: Arc::clone(&self.status.borrow().ledger),
                gold_focus: self.round.routes.safety.gold_focus(),
                skip_confirmation_ocr: !refresh_only
                    && self.round.can_skip_confirmation_ocr(self.now()),
                expects_free_equipment: !refresh_only && self.round.engine.expects_free_equipment(),
                done,
            };
            let result = tokio::select! {
                biased;
                command = self.control.recv() => {
                    self.emit_frame_timing(timing, "observationInterrupted");
                    self.command(command.unwrap_or(Control::Stop)).await;
                    continue;
                }
                result = timeout_at(captured_at + OBSERVATION_TIMEOUT, async {
                    self.reader.send(request).await.map_err(|_| anyhow::anyhow!("observer stopped"))?;
                    observed.await.map_err(|_| anyhow::anyhow!("observer stopped"))
                }) => result.unwrap_or_else(|_| {
                    Err(anyhow::anyhow!("画面识别超过 {} ms", OBSERVATION_TIMEOUT.as_millis()))
                }),
            };
            let received_at = Instant::now();
            let result = result.and_then(|reply| {
                if let (Some(clock), Some(timing)) = (clock, &mut timing) {
                    timing.observer_start_us = Some(clock.at(reply.started));
                    timing.observer_end_us = Some(clock.at(reply.finished));
                    timing.observation_received_us = Some(clock.at(received_at));
                }
                reply.result
            });
            let mut observed = match result {
                Ok(frame) => frame,
                Err(error) => {
                    self.emit_frame_timing(timing, "observationFailed");
                    self.emit(RunEvent::ObservationFailed(error.to_string()));
                    if refresh_only {
                        continue;
                    }
                    if self.round.engine.mode() == RunMode::Formal {
                        self.missing_frame(sequence, "observationFailed", Some(image))
                            .await;
                        due = Instant::now() + Duration::from_millis(250);
                    } else {
                        self.command(Control::Pause).await;
                    }
                    continue;
                }
            };
            if self
                .round
                .correct_survey_dialog(&mut observed.diagnosis.frame, &observed.rules)
            {
                observed.diagnosis.input_rotation = observed.diagnosis.frame.rotation;
                observed.diagnosis.proof = Some("route-map-structure".into());
                observed.diagnosis.evidence = None;
            }
            if let Some(timing) = &mut timing {
                timing.identify(observed.diagnosis.frame);
            }
            if !refresh_only && captured_at.elapsed() >= MAX_INPUT_FRAME_AGE {
                self.emit_frame_timing(timing, "staleFrame");
                self.emit(RunEvent::StaleFrame {
                    sequence,
                    age_ms: captured_at
                        .elapsed()
                        .as_millis()
                        .try_into()
                        .unwrap_or(u64::MAX),
                });
                self.missing_frame(sequence, "staleFrame", None).await;
                due = Instant::now() + MIN_FRAME_INTERVAL;
                continue;
            }
            let mut diagnosis = observed.diagnosis;
            self.scene_continuity
                .annotate(&mut diagnosis, captured_at.into_std());
            let frame_ms = frame_started.elapsed().as_secs_f64() * 1_000.0;
            let decision = (!refresh_only).then(|| {
                if let (Some(clock), Some(timing)) = (clock, &mut timing) {
                    timing.decision_start_us = Some(clock.at(Instant::now()));
                }
                let now = self.now();
                let step = self.round_frame(now, diagnosis.frame, &observed.rules);
                if let (Some(clock), Some(timing)) = (clock, &mut timing) {
                    timing.decision_end_us = Some(clock.at(Instant::now()));
                    timing.decision_domain = Some(step.domain.label());
                    timing.decision_reason = step
                        .modal_decision
                        .as_ref()
                        .map(|trace| trace.reason)
                        .or(step.notice_reason);
                    timing.decided(
                        &step.engine,
                        self.round.engine.current_page(),
                        self.round.engine.visit().0,
                    );
                }
                step
            });
            diagnosis.last_decision = if let Some(step) = &decision {
                if matches!(
                    diagnosis.frame.page,
                    PageId::MaskOffer
                        | PageId::MaskEngraving
                        | PageId::EquipmentRecipient
                        | PageId::EquipmentOffer
                ) || step.grants.contains(&Ok(true))
                {
                    diagnosis.record_reward_outcome(
                        &self.round,
                        &observed.rules,
                        &self.status.borrow().ledger,
                    );
                }
                if let Some(trace) = &step.modal_decision {
                    diagnosis.record_modal_decision(trace);
                }
                if let Some(reason) = step.notice_reason {
                    diagnosis.record_notice_decision(reason);
                }
                if matches!(
                    step.engine,
                    EngineStep::HoldForUser(PauseReason::BattleTakeover)
                ) && self.round.combat.phase == sugar_core::combat::CombatPhase::Manual
                    && !self.round.combat.reason.is_empty()
                {
                    let evidence = diagnosis
                        .evidence
                        .get_or_insert_with(|| Arc::new(serde_json::json!({})));
                    Arc::make_mut(evidence)["combatReason"] =
                        serde_json::json!(self.round.combat.reason);
                }
                Some(Arc::new(FrameDecision {
                    sequence: diagnosis.frame.sequence,
                    verified_event_board: crate::player_diagnostics::verified_event_board(
                        &observed.rules.route.event,
                    ),
                    confirmed_receipt: crate::player_diagnostics::confirmed_receipt(
                        self.round.engine.frame_confirmed(diagnosis.frame),
                        diagnosis.frame,
                        &step.engine,
                    ),
                    domain: step.domain,
                    step: step.engine.clone(),
                    modal_evidence: if step.modal_decision.is_some() || step.notice_reason.is_some()
                    {
                        diagnosis.evidence.clone()
                    } else {
                        None
                    },
                }))
            } else {
                self.diagnosis
                    .as_ref()
                    .and_then(|previous| previous.last_decision.clone())
            };
            let interval = decision
                .as_ref()
                .map(|step| self.round.engine.interval_ms(&step.engine));
            if let Some(timing) = &mut timing {
                timing.outcome = if refresh_only {
                    "refreshOnly"
                } else {
                    "observed"
                };
                timing.poll_interval_ms =
                    interval.map(|ms| ms.max(MIN_FRAME_INTERVAL.as_millis() as u64));
                diagnosis.timing = Some(Arc::new(timing.clone()));
            }
            let diagnosis = Arc::new(diagnosis);
            let mask_decision = matches!(
                diagnosis.frame.page,
                PageId::MaskOffer | PageId::MaskEngraving
            ) && matches!(decision.as_ref().map(|step| &step.engine), Some(EngineStep::Act(intent))
                    if matches!(intent.action, ActionTag::MaskRefresh | ActionTag::SelectCard | ActionTag::SkipReward | ActionTag::MaskConfirm | ActionTag::MaskEngravingConfirm));
            if mask_decision
                || diagnosis
                    .evidence
                    .as_ref()
                    .is_some_and(|scene| scene["maskCredited"].is_string())
                || self.diagnosis.as_ref().is_none_or(|previous| {
                    page_signature(previous) != page_signature(&diagnosis)
                        || previous.transition != diagnosis.transition
                })
            {
                self.emit(RunEvent::PageObserved {
                    diagnosis: Arc::clone(&diagnosis),
                    frame_ms,
                });
            }
            self.diagnosis = Some(diagnosis);
            self.image = Some(image);
            self.frame_ms = Some(frame_ms);
            self.captured_at = Some(captured_at);
            let (
                Some(RoundStep {
                    engine,
                    event_decision,
                    route_decision,
                    ..
                }),
                Some(interval),
            ) = (decision, interval)
            else {
                self.emit_frame_timing(timing, "refreshOnly");
                self.publish();
                continue;
            };
            if let (EngineStep::Act(intent), Some(route), Some(trace), Some(image), Some(diagnosis)) = (
                &engine,
                route_decision.as_ref(),
                self.route_trace.as_mut(),
                self.image.as_ref(),
                self.diagnosis.as_ref(),
            ) && let Some(frames) = trace.record(
                intent,
                route,
                observed.rules.season.s1.expanded_controls_verified,
                || RouteSurveyFrame {
                    image: image.clone(),
                    diagnosis: Arc::clone(diagnosis),
                    decision: route.clone(),
                    view: observed.rules.route.survey_view.clone(),
                    verified: self.round.route_chart().map(|chart| chart.board),
                },
            ) {
                self.emit(RunEvent::RouteSurveyFailed {
                    frames,
                    run_start_us: self.run_start_us,
                    map: self.round.config.run_map().map(str::to_owned),
                });
            }
            let event_decision = event_decision.map(Arc::new);
            self.emit(RunEvent::Decision(
                engine.clone(),
                event_decision.clone(),
                route_decision.map(Arc::new),
                self.diagnosis.clone(),
            ));
            self.publish();
            self.emit_frame_timing(timing, "observed");
            self.observe_incident(
                &engine,
                &observed.rules,
                event_decision
                    .as_ref()
                    .and_then(|decision| decision.choice.as_ref()),
            );
            self.apply_step(engine, true).await;
            due = Instant::now() + Duration::from_millis(interval).max(MIN_FRAME_INTERVAL);
        }
    }

    async fn next_sequence(&mut self) -> Option<u64> {
        let Some(sequence) = self.sequence.checked_add(1) else {
            self.command(Control::Stop).await;
            return None;
        };
        self.sequence = sequence;
        Some(sequence)
    }

    fn observe_incident(
        &mut self,
        step: &EngineStep,
        rules: &RoundObservation,
        event_choice: Option<&sugar_core::route_events::EventDecisionChoice>,
    ) {
        let now_ms = self.now();
        let page_loop = self.round.engine.take_repeated_page_loop();
        let (Some(trace), Some(image), Some(diagnosis)) =
            (&mut self.player_trace, &self.image, &self.diagnosis)
        else {
            return;
        };
        let season = self.round.config.run_season();
        let escaping = self.round.restarting_round_on_stall();
        let round = self.round.goals.round();
        let frame = diagnosis.frame;
        let picture = || IncidentFrame {
            image: image.clone(),
            diagnosis: Arc::clone(diagnosis),
        };
        let view = IncidentObservation {
            now_ms,
            season,
            visit: self.round.engine.visit(),
            confirmed: self.round.engine.frame_confirmed(frame),
            postcondition: matches!(step, EngineStep::Act(intent)
                if self.round.engine.pending_attempt() == Some(intent.attempt)),
            step,
            image,
            diagnosis,
            rules,
            event_choice,
        };
        let progressed = trace.progress(&view, round, escaping, self.round.common.flow.escape_seen);
        if trace.intervening() {
            trace.intervention_step(now_ms, step, escaping);
            if let EngineStep::HoldForUser(reason) = step {
                self.finish_incident(pause_outcome(*reason), &format!("{reason:?}"));
            }
            return;
        }
        if let Some(incident) = progressed {
            self.emit_incident(incident);
        }
        let Some(trace) = &mut self.player_trace else {
            return;
        };
        let local_recovery = escaping
            && matches!(
                step,
                EngineStep::Recover(RecoveryIntent {
                    reason: Recovery::ClearRecognition,
                    ..
                })
            )
            || matches!(step, EngineStep::Act(intent)
            if recovery_input(intent, escaping)
                && (escaping || trace.known_round() && (frame.page == PageId::Unknown
                    || intent.action == ActionTag::RecoveryBack && !view.postcondition)));
        let incident = if let Some(evidence) = page_loop {
            Some(trace.repeated_page_loop(season, evidence, picture()))
        } else if local_recovery {
            Some(DiagnosticIncident {
                key: String::new(),
                title: "画面未推进，已尝试脱困".into(),
                details: serde_json::json!({"kind":"localRecovery","outcome":"blocked"}),
                frames: Vec::new(),
            })
        } else {
            trace.observe(view)
        };
        if let Some(mut incident) = incident {
            if let EngineStep::Recover(intent) = step
                && let Some(ticket) = intent.ticket
            {
                incident.details["ticket"] = serde_json::json!(ticket.0);
            } else if let EngineStep::HoldForUser(reason @ PauseReason::QualifiedStall) = step {
                // Keep the loop's multi-frame evidence, but report the actual decision.
                incident.title = "本局已达标，遇到卡点已暂停保护".into();
                incident.details["reason"] = serde_json::json!(format!("{reason:?}"));
            }
            if incident.details["outcome"] == "blocked" {
                let start =
                    trace.intervention(now_ms, round, frame, Some(picture()), None, incident);
                trace.intervention_step(now_ms, step, escaping);
                if let EngineStep::HoldForUser(reason) = step {
                    self.finish_incident(pause_outcome(*reason), &format!("{reason:?}"));
                } else if let Some(record) = start {
                    self.emit_incident(record);
                }
            } else {
                self.emit_incident(incident);
            }
        } else if !local_recovery {
            // Keep the last verified business frame available when a later capture fails.
            trace.remember(&view);
        }
    }

    fn finish_incident(&mut self, outcome: &str, reason: &str) {
        let now = self.now();
        if let Some(record) = self
            .player_trace
            .as_mut()
            .and_then(|trace| trace.finish_episode(now, outcome, Some(reason), None))
        {
            self.emit_incident(record);
        }
    }

    fn emit_incident(&self, mut incident: DiagnosticIncident) {
        use serde_json::json;
        let config = &self.round.config;
        let position = self.round.cultivation_position();
        if let Some(run_start_us) = self.run_start_us {
            incident.details["runStartUs"] = json!(run_start_us);
        }
        incident.details["task"] = json!({
            "mode": format!("{:?}", config.combat.mode),
            "season": format!("{:?}", config.run_season()),
            "element": config.run_element(),
            "map": config.run_map(),
            "configuredDifficulty": format!("{:?}", config.entry.difficulty),
            "actor": position.map(|position| format!("{:?}", position.actor)),
            "cultivation": {
                "character": config.entry.auto_character,
                "formationSlot": config.entry.formation_slot.map(|slot| slot.label()),
                "position": position.map_or("待定位", |position| position.actor.label()),
                "source": position.map(|position| position.source.label()),
            },
        });
        if incident.details["recoveryEpisode"] == true {
            incident.details["goals"] = json!(self.round.goals.progress_rows().iter().map(|row| json!({
                "category": row.category(), "name": row.label, "required": row.required,
                "total": row.total, "remaining": row.remaining, "verified": row.remaining.is_some(),
                "acquired": row.remaining.map(|remaining| row.total.saturating_sub(remaining)), "owned": row.owned,
            })).collect::<Vec<_>>());
        }
        self.emit(RunEvent::DiagnosticIncident(Arc::new(incident)));
    }

    fn incident_delivery(
        &mut self,
        attempt: AttemptId,
        report: DeliveryReport,
        rejection: Option<&InputRejection>,
    ) {
        let now = self.now();
        let Some(trace) = &mut self.player_trace else {
            return;
        };
        if report == DeliveryReport::Sent {
            trace.track_loop_frame(
                self.image.as_ref().zip(self.diagnosis.as_ref()),
                |sequence| self.round.engine.retains_page_loop_frame(sequence),
            );
        }
        if let Some(incident) = trace.delivery(attempt, report, rejection)
            && let Some(picture) = incident.frames.last().cloned()
            && let Some(record) = trace.intervention(
                now,
                self.round.goals.round(),
                picture.diagnosis.frame,
                Some(picture),
                None,
                incident,
            )
        {
            self.emit_incident(record);
        }
    }

    async fn missing_frame(
        &mut self,
        sequence: u64,
        reason: &'static str,
        captured: Option<RgbaFrame>,
    ) {
        let now = self.now();
        let frame = FrameSnapshot::unknown(sequence, None);
        let step = self
            .round
            .on_frame(now, frame, &RoundObservation::default());
        self.emit(RunEvent::Decision(
            step.engine.clone(),
            step.event_decision.map(Arc::new),
            step.route_decision.map(Arc::new),
            None,
        ));
        if let Some(trace) = &mut self.player_trace {
            let picture = || {
                captured.map(|image| IncidentFrame {
                    diagnosis: Arc::new(Diagnosis {
                        frame,
                        source_size: image.source_size(),
                        missing: vec![reason.into()],
                        proof: None,
                        transition: None,
                        input_rotation: None,
                        ocr_available: false,
                        evidence: None,
                        timing: None,
                        last_decision: None,
                    }),
                    image,
                })
            };
            let record = match &step.engine {
                EngineStep::Recover(RecoveryIntent {
                    ticket: Some(ticket),
                    reason: cause,
                }) => trace.intervention(
                    now,
                    self.round.goals.round(),
                    frame,
                    picture(),
                    Some(reason),
                    DiagnosticIncident {
                        key: String::new(),
                        title: "无法取得有效画面，已请求自动恢复".into(),
                        frames: Vec::new(),
                        details: serde_json::json!({"kind":"recoveryRequested","outcome":"blocked",
                                "ticket":ticket.0,"reason":format!("{cause:?}")}),
                    },
                ),
                EngineStep::HoldForUser(cause) if pause_outcome(*cause) == "manualTakeover" => {
                    trace
                        .intervention(
                            now,
                            self.round.goals.round(),
                            frame,
                            picture(),
                            Some(reason),
                            DiagnosticIncident {
                                key: String::new(),
                                title: "无法取得有效画面，等待接管".into(),
                                frames: Vec::new(),
                                details: serde_json::json!({"kind":"pause","outcome":"blocked",
                                "reason":format!("{cause:?}")}),
                            },
                        )
                        .and_then(|_| {
                            trace.finish_episode(now, "manualTakeover", Some(reason), None)
                        })
                }
                _ => None,
            };
            trace.intervention_step(now, &step.engine, self.round.restarting_round_on_stall());
            if let Some(record) = record {
                self.emit_incident(record);
            }
        }
        self.publish();
        self.apply_step(step.engine, false).await;
    }

    async fn apply_step(&mut self, step: EngineStep, has_live_frame: bool) {
        let config = self.round.config.combat;
        if let EngineStep::Act(intent) = &step
            && (config.strategy == sugar_core::combat::Strategy::Suggest
                || config.mode.battle_only()
                    && (!intent.action.is_battle_input()
                        || self
                            .diagnosis
                            .as_ref()
                            .is_none_or(|d| d.frame.page != PageId::Battle)))
        {
            self.delivery(intent.attempt, DeliveryReport::NotSent);
            self.pause_for(PauseReason::BattleTakeover).await;
            return;
        }
        match step {
            EngineStep::Act(intent) if has_live_frame => self.dispatch(intent).await,
            EngineStep::Act(intent) => {
                self.delivery(intent.attempt, DeliveryReport::NotSent);
                self.incident_delivery(intent.attempt, DeliveryReport::NotSent, None);
            }
            EngineStep::HoldForUser(reason) => {
                self.finish_incident(pause_outcome(reason), &format!("{reason:?}"));
                self.pause_for(reason).await;
            }
            EngineStep::Recover(recovery) => {
                if let Some(ticket) = recovery.ticket {
                    self.recover(recovery, ticket).await;
                } else if recovery.reason == Recovery::ClearRecognition {
                    let _ = self.reader.try_send(ObserveRequest::Clear);
                }
            }
            EngineStep::Wait(_) | EngineStep::Collected(_) => {}
        }
    }

    async fn recover(&mut self, intent: RecoveryIntent, ticket: AttemptId) {
        let formal = self.round.engine.mode() == RunMode::Formal;
        let handler = self
            .recover
            .clone()
            .filter(|_| formal || !self.formal_recovery_only);
        let has_handler = handler.is_some();
        let mut interrupted = None;
        let (closed, mut stop_signal) = oneshot::channel();
        let success = if let Some(handler) = handler {
            self.release().await;
            let mut recovery = std::pin::pin!(tokio::time::timeout(
                HOST_RECOVERY_TIMEOUT,
                handler(intent, closed)
            ));
            loop {
                tokio::select! {
                    biased;
                    command = self.control.recv() => {
                        let command = command.unwrap_or(Control::Stop);
                        if command.interrupts_work() {
                            interrupted = Some(command);
                            break false;
                        }
                        if let Control::RouteNavigation(enabled) = command {
                            self.command(Control::RouteNavigation(enabled)).await;
                        }
                    }
                    result = &mut recovery => break result.unwrap_or(false),
                }
            }
        } else {
            false
        };
        let closed = stop_signal.try_recv().is_ok();
        let report = if closed && !success {
            EngineEvent::RecoveryLaunchUnverified(ticket)
        } else {
            EngineEvent::RecoveryFinished(ticket, success)
        };
        let step = self.round.control(self.now(), report);
        if (success || closed) && step != EngineStep::Wait(sugar_core::WaitReason::StaleInput) {
            let _ = self.reader.try_send(ObserveRequest::Clear);
            self.statistics.finish(
                &self.round,
                &self.round.goals,
                self.now(),
                RoundResult::Restarted,
                Some(if success {
                    "卡点恢复后重启游戏"
                } else {
                    "游戏已关闭，启动待核实"
                }),
            );
        }
        let retry_scheduled = interrupted.is_none()
            && has_handler
            && formal
            && matches!(
                step,
                EngineStep::Wait(sugar_core::WaitReason::BackoffUntil(_))
            );
        self.emit(RunEvent::RecoveryFinished {
            ticket,
            succeeded: success,
            retry_scheduled,
            handler_available: has_handler,
        });
        let now = self.now();
        if let Some(trace) = &mut self.player_trace
            && let Some(record) =
                trace.host_result(now, ticket, success, closed, retry_scheduled, has_handler)
            && (retry_scheduled || success)
        {
            self.emit_incident(record);
        }
        if let Some(command) = interrupted {
            self.command(command).await;
        } else if let EngineStep::HoldForUser(reason) = step {
            self.finish_incident("manualTakeover", &format!("{reason:?}"));
            self.pause_for(reason).await;
        } else if success || retry_scheduled {
            self.publish();
        } else {
            self.finish_incident("manualTakeover", "automaticRecoveryEnded");
            self.round.control(self.now(), EngineEvent::Pause);
            self.pause_for(PauseReason::ActionNeedsUser).await;
        }
    }

    async fn dispatch(&mut self, intent: ActionIntent) {
        let clock = self.timing;
        let mut timing = clock.map(|clock| InputTiming {
            session_start_unix_us: clock.session_start_unix_us,
            sequence: self.diagnosis.as_ref().map(|view| view.frame.sequence),
            attempt_id: intent.attempt.0,
            transaction_id: intent.transaction.map(|id| id.0),
            page_visit: intent.visit.0,
            action: format!("{:?}", intent.action),
            logical_input: format!("{:?}", intent.input),
            source_page_id: self.diagnosis.as_ref().map(|view| view.frame.page.raw()),
            source_proof: self.diagnosis.as_ref().and_then(|view| view.proof.clone()),
            context: (intent.action == ActionTag::UnknownSafeTap
                && self.round.engine.current_page().is_none())
            .then_some("startupWake"),
            dispatch_start_us: clock.at(Instant::now()),
            foreground_start_us: None,
            foreground_end_us: None,
            driver_start_us: None,
            report_us: 0,
            report: String::new(),
            crossed_delivery_boundary: false,
            rejection: None,
            driver_error: None,
        });
        let Some(input) = self
            .diagnosis
            .as_ref()
            .and_then(|view| PhysicalInput::resolve(&intent, view))
        else {
            if let Some(timing) = &mut timing {
                timing.rejection = Some(format!("{:?}", InputRejection::Unmapped));
            }
            self.emit(RunEvent::InputRejected {
                attempt: intent.attempt,
                reason: InputRejection::Unmapped,
            });
            self.emit_input_timing(timing, DeliveryReport::NotSent);
            self.delivery(intent.attempt, DeliveryReport::NotSent);
            self.incident_delivery(
                intent.attempt,
                DeliveryReport::NotSent,
                Some(&InputRejection::Unmapped),
            );
            return;
        };
        let delivery = Delivery::default();
        let mut deferred = Vec::new();
        let captured_at = self.captured_at;
        let direct_touch = D::IPC_TOUCH
            && !matches!(input, PhysicalInput::Back)
            && !matches!(
                intent.action,
                ActionTag::UnknownSafeTap | ActionTag::CrystalCancel
            )
            && self
                .diagnosis
                .as_ref()
                .is_some_and(|view| view.frame.is_complete());
        let (report, interruption, rejection, driver_error) = {
            let mut operation = std::pin::pin!(async {
                // Enemy anchors and the fan of cards move during a turn. Never
                // drag using the larger ageing budget for static OCR dialogs.
                let max_age = if matches!(
                    intent.action,
                    ActionTag::BattlePlay
                        | ActionTag::BattleEndTurn
                        | ActionTag::BattleSpeed
                        | ActionTag::BattleAuto
                ) {
                    Duration::from_millis(350)
                } else {
                    MAX_INPUT_FRAME_AGE
                };
                let deadline = captured_at.unwrap_or_else(Instant::now) + max_age;
                if Instant::now() >= deadline {
                    return Err(InputRejection::StaleFrame);
                }
                if !direct_touch {
                    if let (Some(clock), Some(timing)) = (clock, &mut timing) {
                        timing.foreground_start_us = Some(clock.at(Instant::now()));
                    }
                    // Let a cold ADB connection finish under the driver's own timeout.
                    // A late result warms the transport but cannot authorize this frame.
                    let foreground = if D::IPC_TOUCH {
                        self.driver.foreground_package().await
                    } else {
                        timeout_at(deadline, self.driver.foreground_package())
                            .await
                            .unwrap_or(Err(DriverError::DeadlineExceeded))
                    };
                    if let (Some(clock), Some(timing)) = (clock, &mut timing) {
                        timing.foreground_end_us = Some(clock.at(Instant::now()));
                    }
                    match foreground {
                        Ok(Some(package)) if package == CN_GAME_PACKAGE => {}
                        Ok(Some(_)) => return Err(InputRejection::ForeignForeground),
                        Ok(None) => return Err(InputRejection::ForegroundUnavailable),
                        Err(error) => return Err(InputRejection::ForegroundProbe(error)),
                    }
                }
                if Instant::now() >= deadline {
                    return Err(InputRejection::StaleFrame);
                }
                if let (Some(clock), Some(timing)) = (clock, &mut timing) {
                    timing.driver_start_us = Some(clock.at(Instant::now()));
                }
                Ok(input.execute(&mut self.driver, &delivery).await)
            });
            loop {
                tokio::select! {
                    biased;
                    command = self.control.recv() => {
                        let command = command.unwrap_or(Control::Stop);
                        if command.interrupts_work() {
                            let report = delivery_report(Err(delivery.cancel()), &delivery);
                            break (report, Some(command), None, None);
                        }
                        if matches!(command, Control::RouteNavigation(_)) && deferred.len() < 32 {
                            deferred.push(command);
                        }
                    }
                    result = &mut operation => break match result {
                        Ok(result) => {
                            let error = result.as_ref().err().filter(|_| clock.is_some()).map(|error| format!("{error:?}"));
                            (delivery_report(result, &delivery), None, None, error)
                        }
                        Err(reason) => (DeliveryReport::NotSent, None, Some(reason), None),
                    },
                }
            }
        };
        if let Some(timing) = &mut timing {
            timing.crossed_delivery_boundary = delivery.is_sent();
            timing.rejection = match (&rejection, &interruption) {
                (Some(reason), _) => Some(format!("{reason:?}")),
                (_, Some(Control::Pause)) => Some("InterruptedByPause".into()),
                (_, Some(Control::StopRun | Control::Stop)) => Some("InterruptedByStop".into()),
                _ => None,
            };
            timing.driver_error = driver_error;
        }
        self.emit_input_timing(timing, report);
        if let Some(reason) = &rejection {
            self.emit(RunEvent::InputRejected {
                attempt: intent.attempt,
                reason: reason.clone(),
            });
        }
        self.delivery(intent.attempt, report);
        self.incident_delivery(intent.attempt, report, rejection.as_ref());
        if let Some(command) = interruption {
            self.command(command).await;
        } else if matches!(input, PhysicalInput::Swipe { .. })
            && delivery.is_sent()
            && report != DeliveryReport::Sent
        {
            self.release().await;
        }
        for command in deferred {
            if self.state != RunState::Stopped {
                self.command(command).await;
            }
        }
    }

    fn delivery(&mut self, attempt: AttemptId, report: DeliveryReport) {
        self.round
            .control(self.now(), EngineEvent::Delivery(attempt, report));
        self.emit(RunEvent::Delivery { attempt, report });
        self.publish();
    }

    fn set_route_navigation(&mut self, enabled: bool) {
        self.round.set_route_navigation(enabled);
        self.observation_config = Arc::new(self.round.config.clone());
        if let Some(trace) = &mut self.route_trace {
            trace.clear();
        }
    }

    fn sync_observation_config(&mut self) {
        let before = &self.observation_config;
        let after = &self.round.config;
        // Only the formation needs job recognition.
        let auto_character = after
            .entry
            .auto_character
            .filter(|_| matches!(self.round.entry.last_business(), Some(PageId::Formation)));
        if before.entry.auto_character != auto_character
            || before.recipient.actor != after.recipient.actor
            || before.entered_codex != after.entered_codex
            || before.run_season() != after.run_season()
            || before.run_element() != after.run_element()
            || before.run_map() != after.run_map()
        {
            let mut observation = after.clone();
            observation.entry.auto_character = auto_character;
            self.observation_config = Arc::new(observation);
        }
    }

    fn round_frame(
        &mut self,
        now: u64,
        frame: FrameSnapshot,
        rules: &RoundObservation,
    ) -> RoundStep {
        let previous = Arc::clone(&self.status.borrow().ledger);
        let step = self.round.on_frame(now, frame, rules);
        self.sync_observation_config();
        if self.round.config.combat.mode == sugar_core::combat::TaskMode::Farm {
            self.statistics.observe(&self.round, &previous, now);
        }
        step
    }
}

fn page_signature(
    view: &Diagnosis,
) -> (
    PageId,
    Option<u16>,
    FrameQuality,
    Option<Rotation>,
    Option<&str>,
) {
    (
        view.frame.page,
        view.frame.subtype,
        view.frame.quality,
        view.input_rotation,
        view.proof.as_deref(),
    )
}

fn status_from(
    round: &Round,
    (state, pause, run_start_us): (RunState, Option<PauseReason>, Option<u64>),
    previous: Option<Arc<GoalLedger>>,
    diagnosis: Option<Arc<Diagnosis>>,
    latest_image: Option<RgbaFrame>,
    frame_ms: Option<f64>,
    statistics: StatisticsSnapshot,
) -> RunStatus {
    let page = diagnosis.as_ref().map(|view| view.frame);
    RunStatus {
        run_start_us,
        confirmed_run_page: page
            .filter(|frame| {
                frame.indicates_run()
                    && crate::player_diagnostics::business_frame(*frame)
                    && round.engine.frame_confirmed(*frame)
            })
            .map(|frame| frame.page),
        battle: crate::BattleReport::from_round(
            round,
            statistics.elapsed_ms.unwrap_or_default(),
            pause,
        ),
        route_navigation: !round.config.disable_route_survey,
        state,
        mode: round.engine.mode(),
        page,
        status: round.goals.status(),
        completed_rounds: statistics
            .elapsed_ms
            .map_or(0, |_| round.entry.completed_rounds()),
        consecutive_rounds: statistics
            .elapsed_ms
            .map_or(0, |_| round.entry.consecutive_rounds()),
        consecutive_limit: round.config.entry.complete_rounds,
        qualified_saves: statistics.elapsed_ms.map_or(0, |_| round.qualified_saves()),
        entry_stop: round.entry.stop,
        qualified_limit: round.config.entry.qualified_saves,
        continue_after_goal: round.config.entry.continue_after_goal,
        plan: Arc::new(BuildPlan::from_round(round)),
        statistics,
        checkpoint: round.goals.checkpoint(),
        quotas: round.goals.quota_remaining(),
        ledger: previous
            .filter(|ledger| ledger.as_ref() == &round.goals)
            .unwrap_or_else(|| Arc::new(round.goals.clone())),
        pause,
        pending: round.engine.active_receipts().collect(),
        diagnosis,
        latest_image,
        frame_ms,
        route_chart: if matches!(state, RunState::Running | RunState::Paused) {
            round.route_chart()
        } else {
            None
        },
    }
}

fn pause_outcome(reason: PauseReason) -> &'static str {
    match reason {
        PauseReason::User
        | PauseReason::RunComplete
        | PauseReason::QualifiedPlanUnavailable
        | PauseReason::SortieComplete
        | PauseReason::BattleComplete
        | PauseReason::OctopusTargetFound
        | PauseReason::QualifiedCollapse
        | PauseReason::S3Qualified
        | PauseReason::S5QualifiedFinalShop => "unknown",
        _ => "manualTakeover",
    }
}

fn delivery_report(result: DriverResult<()>, delivery: &Delivery) -> DeliveryReport {
    match result {
        Ok(()) => DeliveryReport::Sent,
        Err(DriverError::NotSent(_)) if !delivery.is_sent() => DeliveryReport::NotSent,
        Err(DriverError::DeliveryUnknown) if delivery.is_timed_out() && delivery.is_sent() => {
            DeliveryReport::TimedOut
        }
        Err(DriverError::DeliveryUnknown) => DeliveryReport::DeliveryUnknown,
        Err(DriverError::DeadlineExceeded) if delivery.is_sent() => DeliveryReport::TimedOut,
        Err(_) if delivery.is_sent() => DeliveryReport::DeliveryUnknown,
        Err(_) => DeliveryReport::NotSent,
    }
}

enum PhysicalInput {
    Tap(Point),
    Swipe {
        from: Point,
        to: Point,
        path: Vec<Point>,
        duration: Duration,
        end_hold: Duration,
    },
    TouchUp,
    Back,
}

impl PhysicalInput {
    fn resolve(intent: &ActionIntent, view: &Diagnosis) -> Option<Self> {
        let rotation = view.input_rotation.or_else(|| {
            // A cold start can lack a recognized orientation. The startup tap
            // uses the upright landscape capture and still requires CN foreground.
            (intent.action == ActionTag::UnknownSafeTap && view.source_size == [1280, 720])
                .then_some(Rotation::Normal)
        });
        let map = |point| to_physical(point, rotation?, view.source_size);
        Some(match &intent.input {
            InputCommand::Tap(point) => Self::Tap(map(*point)?),
            InputCommand::Swipe {
                from,
                to,
                path,
                duration_ms,
                end_hold_ms,
            } => Self::Swipe {
                from: map(*from)?,
                to: map(*to)?,
                path: path.iter().copied().map(map).collect::<Option<Vec<_>>>()?,
                duration: Duration::from_millis(u64::from(*duration_ms)),
                end_hold: Duration::from_millis(u64::from(*end_hold_ms)),
            },
            InputCommand::TouchUp => Self::TouchUp,
            InputCommand::Back => Self::Back,
        })
    }

    async fn execute<D: DeviceDriver>(
        &self,
        driver: &mut TimedDriver<D>,
        delivery: &Delivery,
    ) -> DriverResult<()> {
        match self {
            Self::Tap(point) => driver.tap_with_delivery(*point, delivery).await,
            Self::Swipe {
                from,
                to,
                path,
                duration,
                end_hold,
            } => {
                driver
                    .swipe_with_delivery(
                        Swipe {
                            from: *from,
                            to: *to,
                            path,
                            duration: *duration,
                            end_hold: *end_hold,
                        },
                        delivery,
                    )
                    .await
            }
            Self::TouchUp => driver.touch_up_with_delivery(delivery).await,
            Self::Back => driver.back_with_delivery(delivery).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sugar_core::{EngineConfig, GoalActor, GoalConfig, GoalSection, RuleDecision};
    use sugar_driver::{ReplayDelivery, ReplayDriver};

    struct NoFrames;

    impl Observer for NoFrames {
        fn clear(&mut self) {}

        fn observe(
            &mut self,
            _: &RgbaFrame,
            _: u64,
            _: &sugar_core::round::RoundConfig,
            _: &sugar_core::GoalLedger,
        ) -> anyhow::Result<ObservedFrame> {
            unreachable!("fixture does not capture frames")
        }
    }

    fn round() -> Round {
        Round::new(
            EngineConfig::default(),
            Default::default(),
            sugar_core::GoalLedger::new(GoalConfig {
                actor: GoalActor::Top,
                section: GoalSection::FullFlow,
                opening_chapter: false,
                linked_s3: false,
                quotas: EventQuotas::default(),
                targets: Vec::new(),
            }),
            0,
        )
    }

    #[test]
    fn diagnostic_uses_the_effective_cultivation_source_and_hides_unlocated_legacy_actor() {
        use serde_json::json;
        use sugar_core::entry::{CultivationTarget, FormationSlot, RegisteredFormation};

        let mut base = round();
        let target = CultivationTarget::from_name("海德玛丽").unwrap();
        base.config.entry.auto_character = Some(target);
        base.config.entry.formation_slot = Some(FormationSlot::Middle);
        let registered = RegisteredFormation::new(
            ["九", "海德玛丽", "罗丝薇瑟"].map(CultivationTarget::from_name),
            target,
        );
        for (formation, manual, actor, position, source) in [
            (None, None, None, "待定位", None),
            (registered, None, Some("Bottom"), "下位", Some("已登记编队")),
            (
                registered,
                Some(GoalActor::Middle),
                Some("Middle"),
                "中位",
                Some("本次手选"),
            ),
        ] {
            let mut config = base.config.clone();
            config.entry.registered_formation = formation;
            let mut round = Round::new(EngineConfig::default(), config, base.goals.clone(), 0);
            if let Some(actor) = manual {
                round.choose_cultivation(actor);
            }
            let (runner, mut channels) = Runner::new(
                TimedDriver::new(ReplayDriver::new(Vec::new(), None), Duration::from_secs(1)),
                NoFrames,
                round,
            );
            runner.actor.emit_incident(DiagnosticIncident {
                key: "test".into(),
                title: "test".into(),
                frames: vec![],
                details: json!({}),
            });
            let RunEvent::DiagnosticIncident(record) = channels.events.try_recv().unwrap() else {
                panic!("expected diagnostic");
            };
            assert_eq!(record.details["task"]["actor"], json!(actor));
            assert_eq!(
                record.details["task"]["cultivation"],
                json!({
                    "character": "海德玛丽", "formationSlot": "中间", "position": position, "source": source,
                })
            );
        }
    }

    #[tokio::test]
    async fn battle_takeover_keeps_the_trigger_frame_after_engine_hold() {
        use sugar_core::combat::{GAME_AUTO_UNAVAILABLE, Strategy};

        struct LockedAuto;
        impl Observer for LockedAuto {
            fn clear(&mut self) {}

            fn observe(
                &mut self,
                _: &RgbaFrame,
                sequence: u64,
                _: &RoundConfig,
                _: &GoalLedger,
            ) -> anyhow::Result<ObservedFrame> {
                let mut rules = RoundObservation::default();
                rules.common.battle.enemy_info = Some(false);
                rules.common.battle.combat.manual_lock = true;
                Ok(ObservedFrame {
                    diagnosis: Diagnosis {
                        frame: FrameSnapshot::known(sequence, PageId::Battle),
                        source_size: [1280, 720],
                        proof: None,
                        missing: Vec::new(),
                        input_rotation: Some(Rotation::Normal),
                        ocr_available: false,
                        evidence: None,
                        last_decision: None,
                        transition: None,
                        timing: None,
                    },
                    rules,
                })
            }
        }
        let mut game = round();
        game.config.combat.strategy = Strategy::Auto;
        let images = (1..=8)
            .map(|seq| RgbaFrame::new(vec![seq; sugar_vision::FRAME_BYTES]).unwrap())
            .collect();
        let driver = ReplayDriver::new(images, None).with_simulated_delivery([]);
        let (runner, mut channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(1)),
            LockedAuto,
            game,
        );
        let task = tokio::spawn(runner.with_timing().with_player_diagnostics().run());
        channels.control.send(Control::Start).await.unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            channels
                .status
                .wait_for(|s| s.pause == Some(PauseReason::BattleTakeover)),
        )
        .await
        .unwrap()
        .unwrap();
        channels.control.send(Control::Stop).await.unwrap();
        task.await.unwrap();
        let mut held = None;
        let mut reports = vec![];
        while let Ok(event) = channels.events.try_recv() {
            match event {
                RunEvent::Decision(
                    EngineStep::HoldForUser(PauseReason::BattleTakeover),
                    _,
                    _,
                    Some(frame),
                ) => held = Some(frame),
                RunEvent::DiagnosticIncident(record) => reports.push(record),
                _ => {}
            }
        }
        let frame = held.expect("the battle rule requested a takeover");
        assert_eq!(frame.timing.as_ref().unwrap().confirmed_page_id, None);
        assert!(frame.frame.sequence >= 3);
        assert_eq!(
            reports.len(),
            1,
            "hold cleared the page before automatic capture"
        );
        let record = &reports[0];
        assert_eq!(record.details["reason"], "BattleTakeover");
        assert_eq!(record.details["sequence"], frame.frame.sequence);
        assert_eq!(record.details["pageId"], PageId::Battle.raw());
        assert_eq!(record.details["combatReason"], GAME_AUTO_UNAVAILABLE);
        let index = record.details["evidenceFrames"]["failure"]["index"]
            .as_u64()
            .unwrap() as usize;
        assert_eq!(
            record.frames[index].image.bytes()[0],
            frame.frame.sequence as u8
        );
        assert!(Arc::ptr_eq(&record.frames[index].diagnosis, &frame));
        assert_eq!(
            frame.evidence.as_deref().unwrap()["combatReason"],
            record.details["combatReason"]
        );
    }

    #[test]
    fn actual_unknown_recovery_inputs_share_evidence_until_confirmed_play_returns() {
        use sugar_core::{ActionSpec, Completion, LogicalPoint, MotionFingerprint};
        let (runner, mut channels) = Runner::new(
            TimedDriver::new(ReplayDriver::new(Vec::new(), None), Duration::from_secs(1)),
            NoFrames,
            round(),
        );
        let mut actor = runner.with_player_diagnostics().actor;
        let mut steps = Vec::new();
        for (index, (now, page)) in [
            (100, PageId::Event),
            (300, PageId::Event),
            (500, PageId::Unknown),
            (800, PageId::Route),
            (1000, PageId::Route),
            (2000, PageId::Unknown),
            (4500, PageId::Unknown),
            (7000, PageId::Unknown),
            (9500, PageId::Unknown),
            (12000, PageId::Unknown),
            (14500, PageId::Unknown),
            (17000, PageId::Unknown),
            (19500, PageId::Unknown),
            (22000, PageId::Unknown),
            (24500, PageId::Unknown),
            (27000, PageId::Unknown),
            (27250, PageId::Safety),
            (27500, PageId::Safety),
        ]
        .into_iter()
        .enumerate()
        {
            let sequence = index as u64 + 1;
            let frame = if page == PageId::Unknown {
                FrameSnapshot::unknown(sequence, Some(MotionFingerprint(9)))
            } else {
                FrameSnapshot::known(sequence, page)
            };
            let step = actor.round.engine.on_frame(now, frame, |_| {
                if page == PageId::Event {
                    RuleDecision::Offer(
                        ActionSpec::input(
                            ActionTag::EventChoice,
                            LogicalPoint([600, 400]),
                            Completion::Departed,
                        )
                        .unwrap(),
                    )
                } else {
                    RuleDecision::Idle
                }
            });
            actor.image =
                Some(RgbaFrame::new(vec![sequence as u8; sugar_vision::FRAME_BYTES]).unwrap());
            actor.diagnosis = Some(Arc::new(Diagnosis {
                frame,
                source_size: [1280, 720],
                transition: None,
                proof: None,
                missing: Vec::new(),
                input_rotation: Some(Rotation::Normal),
                ocr_available: false,
                evidence: None,
                timing: None,
                last_decision: None,
            }));
            actor.observe_incident(&step, &RoundObservation::default(), None);
            if let EngineStep::Act(intent) = &step {
                let report = if now == 17000 {
                    DeliveryReport::NotSent
                } else {
                    DeliveryReport::Sent
                };
                actor
                    .round
                    .engine
                    .step(now + 1, EngineEvent::Delivery(intent.attempt, report));
                actor.incident_delivery(intent.attempt, report, None);
                steps.push(intent.action);
            }
        }
        assert_eq!(
            steps,
            [
                ActionTag::EventChoice,
                ActionTag::UnknownSafeTap,
                ActionTag::UnknownSafeTap
            ]
        );
        let reports: Vec<_> = std::iter::from_fn(|| channels.events.try_recv().ok())
            .filter_map(|event| {
                if let RunEvent::DiagnosticIncident(record) = event {
                    Some(record)
                } else {
                    None
                }
            })
            .collect();
        let [start, finish] = reports.as_slice() else {
            panic!("expected one incident and one update: {reports:?}")
        };
        assert_eq!(start.key, finish.key);
        assert_eq!(start.details["recoveryOutcome"], "unknown");
        assert_eq!(finish.details["recoveryOutcome"], "resumedOriginalRound");
        assert_eq!(finish.details["recoveryAttempts"][0]["delivery"], "NotSent");
        assert_eq!(finish.details["recoveryAttempts"][1]["delivery"], "Sent");
        assert_eq!(
            finish
                .frames
                .iter()
                .map(|shot| shot.diagnosis.frame.sequence)
                .collect::<Vec<_>>(),
            [5, 12, 18]
        );
    }

    #[test]
    fn page_loop_breaker_archives_the_frames_that_would_have_caused_a_third_return() {
        check_loop_archive(false);
        check_loop_archive(true);
    }

    fn check_loop_archive(protected: bool) {
        use sugar_core::{ActionSpec, Completion, LogicalPoint};
        use sugar_vision::FRAME_BYTES;

        let (runner, mut channels) = Runner::new(
            TimedDriver::new(ReplayDriver::new(Vec::new(), None), Duration::from_secs(1)),
            NoFrames,
            round(),
        );
        let mut actor = runner.with_player_diagnostics().actor;
        let mut now = 0;
        let mut sequence = 0;
        let mut delivered = Vec::new();
        let mut breaker_frame = None;
        let mut breaker_ticket = None;
        for cycle_step in 0..6 {
            let is_offer = cycle_step % 2 == 0;
            let (page, next, action, point, text) = if is_offer {
                (
                    PageId::CardOffer,
                    PageId::Confirmation,
                    ActionTag::SkipReward,
                    [915, 669],
                    "卡牌奖励",
                )
            } else {
                (
                    PageId::Confirmation,
                    PageId::CardOffer,
                    ActionTag::DismissModal,
                    [445, 456],
                    "跳过后将无法获得奖励。",
                )
            };
            let mut acted = false;
            for _ in 0..10 {
                sequence += 1;
                now += 350;
                let mut frame = FrameSnapshot::known(sequence, page);
                frame.flags.loop_fingerprint = Some(u64::from(page.raw()));
                let step = actor.round.engine.on_frame(now, frame, |_| {
                    RuleDecision::Offer(
                        ActionSpec::input(action, LogicalPoint(point), Completion::Page(next))
                            .unwrap(),
                    )
                });
                if matches!(step, EngineStep::Wait(_)) {
                    continue;
                }
                let mut pixels = vec![0; FRAME_BYTES];
                pixels[0] = sequence as u8;
                actor.image = Some(RgbaFrame::new(pixels).unwrap());
                actor.diagnosis = Some(Arc::new(Diagnosis {
                    frame,
                    source_size: [1280, 720],
                    input_rotation: Some(Rotation::Normal),
                    proof: None,
                    missing: Vec::new(),
                    ocr_available: true,
                    evidence: Some(Arc::new(serde_json::json!({"ocrLines": [text]}))),
                    last_decision: None,
                    transition: None,
                    timing: None,
                }));
                // Round may replace the engine's recovery ticket with a protective pause.
                let hold = EngineStep::HoldForUser(PauseReason::QualifiedStall);
                let decision = if protected && matches!(step, EngineStep::Recover(_)) {
                    &hold
                } else {
                    &step
                };
                actor.observe_incident(decision, &RoundObservation::default(), None);
                match step {
                    EngineStep::Act(action) if cycle_step < 5 => {
                        delivered.push(sequence);
                        actor.round.engine.step(
                            now + 1,
                            EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                        );
                        actor.incident_delivery(action.attempt, DeliveryReport::Sent, None);
                    }
                    EngineStep::Recover(intent)
                        if cycle_step == 5 && intent.reason == Recovery::RepeatedPageLoop =>
                    {
                        breaker_frame = Some(sequence);
                        breaker_ticket = intent.ticket.map(|ticket| ticket.0);
                    }
                    other => panic!("unexpected step {cycle_step}: {other:?}"),
                }
                acted = true;
                break;
            }
            assert!(acted, "no action or recovery on transition {cycle_step}");
        }
        assert_eq!(delivered.len(), 5);
        let RunEvent::DiagnosticIncident(record) = channels.events.try_recv().unwrap() else {
            panic!("breaker must publish an automatic incident");
        };
        assert_eq!(record.details["kind"], "repeatedPageLoop");
        assert!(breaker_ticket.is_some());
        if protected {
            assert!(record.details["ticket"].is_null());
            assert_eq!(record.details["reason"], "QualifiedStall");
            assert!(record.title.contains("已达标"));
        } else {
            assert_eq!(record.details["ticket"].as_u64(), breaker_ticket);
        }
        let expected = [delivered[3], delivered[4], breaker_frame.unwrap()];
        assert_eq!(
            record
                .frames
                .iter()
                .map(|shot| shot.diagnosis.frame.sequence)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            record
                .frames
                .iter()
                .map(|shot| u64::from(shot.image.bytes()[0]))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            record.frames[0].diagnosis.evidence.as_deref().unwrap()["ocrLines"],
            serde_json::json!(["跳过后将无法获得奖励。"])
        );
        assert!(channels.events.try_recv().is_err());
    }

    struct BlockFirstFrame {
        started: Option<oneshot::Sender<()>>,
        release: std::sync::mpsc::Receiver<()>,
        configured: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Observer for BlockFirstFrame {
        fn clear(&mut self) {}

        fn configure_vision(&mut self, _: Config) {
            self.configured.fetch_add(1, Ordering::Relaxed);
        }

        fn observe(
            &mut self,
            _: &RgbaFrame,
            sequence: u64,
            _: &RoundConfig,
            _: &GoalLedger,
        ) -> anyhow::Result<ObservedFrame> {
            if let Some(started) = self.started.take() {
                started.send(()).unwrap();
                self.release.recv_timeout(Duration::from_secs(3)).unwrap();
            }
            Ok(ObservedFrame {
                diagnosis: Diagnosis {
                    frame: FrameSnapshot::unknown(sequence, None),
                    source_size: [1280, 720],
                    proof: None,
                    missing: Vec::new(),
                    input_rotation: None,
                    ocr_available: false,
                    evidence: None,
                    last_decision: None,
                    transition: None,
                    timing: None,
                },
                rules: RoundObservation::default(),
            })
        }
    }

    #[tokio::test]
    async fn configured_start_resets_pending_receipts_and_applies_new_goals() {
        use sugar_core::{ActionSpec, TransactionId};

        let mut previous = round();
        let receipt = ReceiptEvidence {
            transaction: TransactionId(1),
            action: ActionTag::PaidRewardConfirm,
        };
        previous
            .engine
            .on_frame(1, FrameSnapshot::known(1, PageId::Shop), |_| {
                RuleDecision::Idle
            });
        let EngineStep::Act(intent) =
            previous
                .engine
                .on_frame(2, FrameSnapshot::known(2, PageId::Shop), |_| {
                    RuleDecision::Offer(
                        ActionSpec::transaction(receipt.action, [640, 360], receipt.transaction)
                            .unwrap(),
                    )
                })
        else {
            panic!("fixture must issue a purchase transaction");
        };
        previous.control(
            3,
            EngineEvent::Delivery(intent.attempt, DeliveryReport::DeliveryUnknown),
        );
        let driver = ReplayDriver::new(Vec::new(), None).with_simulated_delivery([]);
        let (runner, channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(1)),
            NoFrames,
            previous,
        );
        assert_eq!(channels.status.borrow().pending, [receipt]);
        let actor = tokio::spawn(runner.run());
        let next = round();
        let config = Arc::new(RunConfiguration {
            engine: EngineConfig::default(),
            rules: next.config,
            goals: GoalLedger::new(GoalConfig {
                actor: GoalActor::Top,
                section: GoalSection::FullFlow,
                opening_chapter: false,
                linked_s3: false,
                targets: Vec::new(),
                quotas: EventQuotas { copy: 2, remove: 0 },
            }),
            vision: Config::default(),
        });
        let started = start_configured(&channels.control, config, Duration::from_secs(1))
            .await
            .unwrap();
        assert_eq!(started.state, RunState::Running);
        assert!(started.pending.is_empty());
        assert_eq!(started.quotas.copy, 2);

        // This replay has no frames, so the runner stops itself at EOF.
        let final_round = actor.await.unwrap();
        assert_eq!(final_round.goals.quota_remaining().copy, 2);
    }

    #[tokio::test]
    async fn configured_start_timeout_cannot_restart_a_stopped_run() {
        let (started, observing) = oneshot::channel();
        let (unblock, release) = std::sync::mpsc::channel();
        let configured = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let image = RgbaFrame::new(vec![0; sugar_vision::FRAME_BYTES]).unwrap();
        let driver = ReplayDriver::new(vec![image; 4], None).with_simulated_delivery([]);
        let (runner, mut channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(1)),
            BlockFirstFrame {
                started: Some(started),
                release,
                configured: Arc::clone(&configured),
            },
            round(),
        );
        let actor = tokio::spawn(runner.run());
        channels.control.send(Control::Start).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), observing)
            .await
            .unwrap()
            .unwrap();
        channels.control.send(Control::StopRun).await.unwrap();
        tokio::time::timeout(
            Duration::from_secs(1),
            channels.status.wait_for(|s| s.state == RunState::Idle),
        )
        .await
        .unwrap()
        .unwrap();

        let next = round();
        let config = Arc::new(RunConfiguration {
            engine: EngineConfig::default(),
            rules: next.config,
            goals: next.goals,
            vision: Config::default(),
        });
        assert!(matches!(
            start_configured(
                &channels.control,
                Arc::clone(&config),
                Duration::from_millis(40)
            )
            .await,
            Err(StartError::TimedOut)
        ));
        unblock.send(()).unwrap();
        channels.control.send(Control::RefreshFrame).await.unwrap();
        let state = tokio::time::timeout(
            Duration::from_secs(1),
            channels
                .status
                .wait_for(|s| s.diagnosis.is_some() || s.state == RunState::Running),
        )
        .await
        .unwrap()
        .unwrap()
        .state;
        assert_eq!(state, RunState::Idle);
        assert_eq!(configured.load(Ordering::Relaxed), 0);

        let started = start_configured(&channels.control, config, Duration::from_secs(1))
            .await
            .unwrap();
        assert_eq!(started.state, RunState::Running);
        channels.control.send(Control::Stop).await.unwrap();
        actor.await.unwrap();
    }

    #[tokio::test]
    async fn route_navigation_switch_preserves_run_state() {
        let driver = ReplayDriver::new(Vec::new(), None).with_simulated_delivery([]);
        let (runner, channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(1)),
            NoFrames,
            round(),
        );
        let mut actor = runner.actor;
        actor.command(Control::Start).await;
        for enabled in [false, true] {
            actor.command(Control::RouteNavigation(enabled)).await;
            assert_eq!(channels.status.borrow().route_navigation, enabled);
            assert_eq!(channels.status.borrow().state, RunState::Running);
        }
    }

    #[tokio::test]
    async fn z02_configured_assist_preserves_only_a_visited_farm_formation() {
        use sugar_core::{
            combat::{CombatConfig, Strategy, TaskMode},
            entry::{Chapter, TeamMode},
        };
        let driver = ReplayDriver::new(Vec::new(), None).with_simulated_delivery([]);
        let (runner, channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(1)),
            NoFrames,
            round(),
        );
        let mut actor = runner.actor;
        let worker = tokio::task::spawn_blocking(move || {
            serve_observations(runner.observer, runner.requests)
        });
        let start = async |actor: &mut Actor<ReplayDriver>, mode, chapter| {
            let fresh = round();
            let mut cfg = RunConfiguration {
                engine: EngineConfig::default(),
                rules: fresh.config,
                goals: fresh.goals,
                vision: Config::default(),
            };
            cfg.rules.entry.enabled = true;
            cfg.rules.entry.chapter = chapter;
            cfg.rules.codex.zero_chapter = chapter == Chapter::Zero;
            cfg.set_combat(CombatConfig {
                mode,
                strategy: Strategy::Yuki,
                ..Default::default()
            })
            .unwrap();
            let (started, ()) = tokio::join!(
                start_configured(&channels.control, Arc::new(cfg), Duration::from_secs(2)),
                async {
                    let cmd = actor.control.recv().await.unwrap();
                    actor.command(cmd).await;
                }
            );
            assert_eq!(started.unwrap().state, RunState::Running);
        };
        let mut view = RoundObservation::default();
        view.entry.mode = Some(TeamMode::Normal);
        view.entry.team_storage = Some(true);
        let formation = |actor: &mut Actor<ReplayDriver>, seq| {
            actor.now_base += 250;
            actor
                .round_frame(
                    actor.now(),
                    FrameSnapshot::known(seq, PageId::Formation),
                    &view,
                )
                .engine
        };
        // 初始配置是赛季，首次启动辅助没有走过刷档入口。
        start(&mut actor, TaskMode::Assist, Chapter::Season).await;
        actor.command(Control::StopRun).await;
        assert_eq!(actor.state, RunState::Idle);
        start(&mut actor, TaskMode::Farm, Chapter::Zero).await;
        for seq in 1..=3 {
            assert!(matches!(formation(&mut actor, seq), EngineStep::Wait(_)));
        }
        actor.command(Control::Pause).await;
        assert_eq!(actor.state, RunState::Paused);
        actor.command(Control::Resume).await;
        assert_eq!(actor.state, RunState::Running);
        // 第一次返回未送达，再切一次任务也不能进入旧编队。
        for first in [4, 11] {
            actor.command(Control::StopRun).await;
            assert_eq!(actor.state, RunState::Idle);
            start(&mut actor, TaskMode::Assist, Chapter::Season).await;
            actor.command(Control::StopRun).await;
            start(&mut actor, TaskMode::Farm, Chapter::Season).await;
            let back = (first..first + 7)
                .find_map(|seq| match formation(&mut actor, seq) {
                    EngineStep::Act(intent) => Some(intent),
                    _ => None,
                })
                .expect("changed farm entry must leave the previous formation");
            assert_eq!(back.action, ActionTag::WaypointReturn);
            actor.delivery(back.attempt, DeliveryReport::NotSent);
        }
        drop(actor);
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn verified_codex_updates_the_observer_and_a_restart_uses_a_fresh_snapshot() {
        use sugar_core::{
            codex_entry::{CodexDetails, CodexMap},
            entry::Chapter,
            seasons::Season,
        };

        struct ObserveConfig {
            seen: mpsc::UnboundedSender<(Season, Option<String>, Option<u8>, u32)>,
            clears: u32,
        }
        impl Observer for ObserveConfig {
            fn clear(&mut self) {
                self.clears += 1;
            }

            fn observe(
                &mut self,
                _: &RgbaFrame,
                _: u64,
                config: &RoundConfig,
                _: &GoalLedger,
            ) -> anyhow::Result<ObservedFrame> {
                self.seen
                    .send((
                        config.run_season(),
                        config.run_map().map(str::to_owned),
                        config.run_element(),
                        self.clears,
                    ))
                    .unwrap();
                anyhow::bail!("configuration probe complete")
            }
        }

        let mut round = round();
        round.config.entry.chapter = Chapter::Zero;
        round.config.codex.zero_chapter = true;
        round.config.codex.target =
            sugar_core::codex_entry::CodexTarget::Remembered { element: None };
        round.config.season.season = Season::S5;
        round.config.neutral_season = Some(5);
        round.config.codex.maps = ["预设地图", "实际地图"]
            .map(|name| CodexMap {
                name: name.to_owned(),
                fixed_element: None,
            })
            .to_vec();
        let (seen, mut recorded) = mpsc::unbounded_channel();
        let driver = ReplayDriver::new(Vec::new(), None).with_simulated_delivery([]);
        let (runner, _channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(1)),
            ObserveConfig { seen, clears: 0 },
            round,
        );
        let mut actor = runner.actor;
        let observer_task = tokio::task::spawn_blocking(move || {
            serve_observations(runner.observer, runner.requests)
        });
        let sample = async |actor: &Actor<ReplayDriver>, sequence| {
            let (done, reply) = oneshot::channel();
            actor
                .reader
                .send(ObserveRequest::Read {
                    image: RgbaFrame::new(vec![0; sugar_vision::FRAME_BYTES]).unwrap(),
                    sequence,
                    config: Arc::clone(&actor.observation_config),
                    goals: Arc::new(actor.round.goals.clone()),
                    gold_focus: None,
                    skip_confirmation_ocr: false,
                    expects_free_equipment: false,
                    done,
                })
                .await
                .unwrap();
            assert!(reply.await.unwrap().result.is_err());
        };
        actor.command(Control::Start).await;
        sample(&actor, 1).await;
        assert_eq!(
            recorded.recv().await.unwrap(),
            (Season::S5, None, Some(5), 0)
        );

        let mut slot = RoundObservation::default();
        slot.codex.selected_slot = Some(0);
        slot.codex.slot_empty = Some(false);
        slot.codex.slot_enter_ready = Some(true);
        slot.codex.slot_details = CodexDetails {
            map: Some(2),
            element: Some(3),
        };
        actor.round_frame(100, FrameSnapshot::known(1, PageId::CodexSlot), &slot);
        actor.round_frame(250, FrameSnapshot::known(2, PageId::CodexSlot), &slot);
        let EngineStep::Act(enter) = actor
            .round_frame(1_400, FrameSnapshot::known(3, PageId::CodexSlot), &slot)
            .engine
        else {
            panic!("expected entry using the existing codex")
        };
        assert_eq!(enter.action, ActionTag::CodexEnter);
        actor.round.control(
            1_410,
            EngineEvent::Delivery(enter.attempt, DeliveryReport::Sent),
        );
        let blank = RoundObservation::default();
        for (sequence, time) in [(4, 2_000), (5, 2_200), (6, 2_400)] {
            actor.round_frame(
                time,
                FrameSnapshot::known(sequence, PageId::Formation),
                &blank,
            );
        }
        sample(&actor, 2).await;
        assert_eq!(
            recorded.recv().await.unwrap(),
            (Season::S3, Some("实际地图".into()), Some(3), 1)
        );

        let next_actor = if actor.round.goals.actor() == sugar_core::GoalActor::Top {
            sugar_core::GoalActor::Bottom
        } else {
            sugar_core::GoalActor::Top
        };
        actor.command(Control::Pause).await;
        actor.command(Control::ResumeWithPosition(next_actor)).await;
        assert_eq!(actor.state, RunState::Paused);
        assert_ne!(actor.round.goals.actor(), next_actor);
        actor.round.config.entry.auto_character =
            sugar_core::entry::CultivationTarget::from_name("海德玛丽");
        actor.pause = Some(PauseReason::FormationPosition);
        actor.command(Control::ResumeWithPosition(next_actor)).await;
        assert_eq!(actor.state, RunState::Running);
        assert_eq!(actor.status.borrow().ledger.actor(), next_actor);
        assert_eq!(actor.observation_config.recipient.actor, next_actor);

        let previous = Arc::clone(&actor.observation_config);
        actor.command(Control::StopRun).await;
        actor.command(Control::Start).await;
        assert!(!Arc::ptr_eq(&previous, &actor.observation_config));
        sample(&actor, 3).await;
        assert_eq!(
            recorded.recv().await.unwrap(),
            (Season::S3, Some("实际地图".into()), Some(3), 2)
        );
        drop(actor);
        observer_task.await.unwrap();
    }

    async fn recovery_after_warehouse(closed: bool, launched: bool) -> serde_json::Value {
        use sugar_core::{
            GoalFact, GoalKind, GoalReceipt, GoalTarget,
            entry::TeamMode,
            route_map::FloorProgress,
            rules_common::{CheckpointObservation, ResultOutcome, StorageResult},
        };
        let mut game = round();
        game.config.entry.enabled = true;
        game.config.entry.track_full_flow = true;
        game.config.entry.requires_storage = true;
        game.config.entry.qualified_saves = 1;
        game.goals = GoalLedger::new(GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            quotas: Default::default(),
            targets: vec![GoalTarget::collection(
                GoalKind::Card,
                "梦之边境",
                vec!["梦之边境".into()],
                1,
                true,
            )],
        });
        let driver = ReplayDriver::new(Vec::new(), None).with_simulated_delivery([]);
        let (runner, _channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(1)),
            NoFrames,
            game,
        );
        let mut actor = runner
            .with_formal_recovery(move |_, signal| {
                Box::pin(async move {
                    if closed {
                        signal.send(()).unwrap();
                    }
                    launched
                })
            })
            .actor;
        actor.command(Control::Start).await;
        let mut view = RoundObservation::default();
        view.entry.mode = Some(TeamMode::Normal);
        view.entry.team_storage = Some(true);
        view.route.floor = Some(FloorProgress::BeforeFinalBoss);
        view.common.checkpoint = CheckpointObservation::Reached(4);
        view.common.result = ResultOutcome::Normal;
        view.common.storage.removable = [Some(true), Some(false), Some(false)];
        let mut seq = 0;
        for page in [
            PageId::Formation,
            PageId::Battle,
            PageId::CheckpointNotice,
            PageId::ExplorationResult,
            PageId::StorageList,
            PageId::SeasonList,
        ] {
            for i in 0..8 {
                seq += 1;
                let now = seq * 600;
                let step = actor.round_frame(now, FrameSnapshot::known(seq, page), &view);
                actor.publish();
                if let EngineStep::Act(intent) = step.engine {
                    actor.round.control(
                        now + 1,
                        EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                    );
                    break;
                }
                if i >= 1 && matches!(page, PageId::Battle | PageId::SeasonList) {
                    break;
                }
            }
            if page == PageId::Battle {
                actor
                    .round
                    .goals
                    .receive(GoalReceipt {
                        id: "before-restart".into(),
                        confirmed: true,
                        actor: Some(GoalActor::Top),
                        fact: GoalFact::Card("梦之边境".into()),
                    })
                    .unwrap();
            }
        }
        assert_eq!(
            actor.round.common.flow.storage_result,
            Some(StorageResult::Qualified)
        );
        let at = seq * 600 + 186_000;
        seq += 1;
        let EngineStep::Recover(intent) = actor
            .round_frame(at, FrameSnapshot::unknown(seq, None), &view)
            .engine
        else {
            panic!("watchdog expected")
        };
        actor.now_base = at + 12_000;
        actor.recover(intent, intent.ticket.unwrap()).await;
        view.entry.mode = None;
        let first = if closed {
            PageId::Login
        } else {
            PageId::SeasonList
        };
        for (i, page) in [
            first,
            first,
            PageId::Formation,
            PageId::Formation,
            PageId::Formation,
        ]
        .into_iter()
        .enumerate()
        {
            seq += 1;
            let now = at + 13_000 + i as u64 * 600;
            let step = actor.round_frame(now, FrameSnapshot::known(seq, page), &view);
            if let EngineStep::Act(intent) = step.engine {
                actor.round.control(
                    now + 1,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
            }
            actor.publish();
        }
        let wins = u64::from(!closed);
        assert_eq!(actor.round.entry.completed_rounds(), wins);
        assert_eq!(u64::from(actor.round.entry.consecutive_rounds()), wins);
        assert_eq!(u64::from(actor.round.qualified_saves()), wins);
        assert_eq!(actor.round.entry.stop.is_some(), !closed);
        let page = serde_json::to_value(actor.statistics.snapshot(at + 16_000, 0).page(0)).unwrap();
        assert_eq!(page["totalRounds"], 1);
        assert_eq!(page["storageRate"]["qualifiedRounds"], wins);
        assert_eq!(page["storageRate"]["verifiedRounds"], wins);
        assert_eq!(
            page["rounds"][0]["result"],
            if closed { "restarted" } else { "completed" }
        );
        page
    }

    #[tokio::test]
    async fn late_launch_after_confirmed_stop_never_credits_the_old_save() {
        recovery_after_warehouse(true, false).await;
    }

    #[tokio::test]
    async fn failed_preflight_keeps_the_original_run_and_credits_it_once() {
        recovery_after_warehouse(false, false).await;
    }

    #[tokio::test]
    async fn late_and_acknowledged_launch_have_the_same_restart_accounting() {
        let normal = recovery_after_warehouse(true, true).await;
        let delayed = recovery_after_warehouse(true, false).await;
        assert_eq!(normal["rounds"][0]["reason"], "卡点恢复后重启游戏");
        assert_eq!(delayed["rounds"][0]["reason"], "游戏已关闭，启动待核实");
        for key in [
            "completedRounds",
            "restartedRounds",
            "storageRate",
            "targets",
        ] {
            assert_eq!(normal[key], delayed[key]);
        }
    }

    #[tokio::test]
    async fn missing_capture_and_failed_restart_keep_one_incident_when_the_user_disconnects() {
        let (runner, mut channels) = Runner::new(
            TimedDriver::new(ReplayDriver::new(Vec::new(), None), Duration::from_secs(1)),
            NoFrames,
            round(),
        );
        let mut actor = runner
            .with_player_diagnostics()
            .with_recovery(|_| Box::pin(async { false }))
            .actor;
        actor.command(Control::Start).await;
        actor.started -= Duration::from_secs(181);
        actor
            .missing_frame(1, "captureTransportUnavailable", None)
            .await;
        assert_eq!(actor.state, RunState::Running);
        actor.command(Control::Stop).await;
        let reports: Vec<_> = std::iter::from_fn(|| channels.events.try_recv().ok())
            .filter_map(|event| {
                if let RunEvent::DiagnosticIncident(record) = event {
                    Some(record)
                } else {
                    None
                }
            })
            .collect();
        let [initial, retry, stopped] = reports.as_slice() else {
            panic!("{reports:?}")
        };
        assert_eq!(initial.key, retry.key);
        assert_eq!(initial.key, stopped.key);
        assert!(initial.frames.is_empty());
        assert_eq!(
            initial.details["evidenceFrames"]["failure"]["missing"],
            "captureTransportUnavailable"
        );
        assert_eq!(retry.details["recoveryAttempts"][1]["retryScheduled"], true);
        assert_eq!(stopped.details["recoveryOutcome"], "unknown");
        assert_eq!(stopped.details["endReason"], "disconnected");
    }

    #[tokio::test]
    async fn manual_pause_cancels_host_recovery_without_waiting_for_timeout() {
        let mut round = round();
        let EngineStep::Recover(intent) =
            round
                .engine
                .on_frame(180_001, FrameSnapshot::unknown(1, None), |_| {
                    RuleDecision::Idle
                })
        else {
            panic!("watchdog did not request recovery");
        };
        let driver = ReplayDriver::new(Vec::new(), None).with_simulated_delivery([]);
        let (runner, channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(1)),
            NoFrames,
            round,
        );
        let (started, mut active) = tokio::sync::mpsc::channel(1);
        let mut actor = runner
            .with_recovery(move |_| {
                let started = started.clone();
                Box::pin(async move {
                    let (complete, reply) = tokio::sync::oneshot::channel();
                    started.send(complete).await.unwrap();
                    reply.await.unwrap()
                })
            })
            .actor;
        actor.command(Control::Start).await;
        tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(actor.recover(intent, intent.ticket.unwrap()), async {
                let mut complete = active.recv().await.unwrap();
                channels.control.send(Control::Pause).await.unwrap();
                complete.closed().await;
            });
        })
        .await
        .expect("pause must interrupt the recovery immediately");
        assert_eq!(channels.status.borrow().pause, Some(PauseReason::User));
    }

    #[tokio::test]
    async fn failed_formal_host_recovery_preserves_running_and_manual_pause() {
        let mut round = round();
        let EngineStep::Recover(intent) =
            round
                .engine
                .on_frame(180_001, FrameSnapshot::unknown(1, None), |_| {
                    RuleDecision::Idle
                })
        else {
            panic!("watchdog did not request recovery");
        };
        let driver = ReplayDriver::new(Vec::new(), None).with_simulated_delivery([]);
        let (runner, mut channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(1)),
            NoFrames,
            round,
        );
        let mut actor = runner.with_recovery(|_| Box::pin(async { false })).actor;
        actor.command(Control::Start).await;
        actor.recover(intent, intent.ticket.unwrap()).await;
        assert_eq!(channels.status.borrow().state, RunState::Running);
        assert!(matches!(
            channels.events.recv().await.unwrap(),
            RunEvent::Release(Ok(()))
        ));
        assert!(matches!(
            channels.events.recv().await.unwrap(),
            RunEvent::RecoveryFinished {
                succeeded: false,
                retry_scheduled: true,
                ..
            }
        ));
        actor.command(Control::Pause).await;
        assert_eq!(channels.status.borrow().pause, Some(PauseReason::User));
    }

    #[tokio::test]
    async fn back_requires_the_cn_game_in_foreground() {
        let driver = ReplayDriver::new(Vec::new(), Some("com.example.other".into()))
            .with_simulated_delivery([ReplayDelivery::Sent]);
        let (runner, mut channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(1)),
            NoFrames,
            round(),
        );
        let mut actor = runner.actor;
        actor.diagnosis = Some(Arc::new(Diagnosis {
            frame: FrameSnapshot::known(1, PageId::Confirmation),
            source_size: [1280, 720],
            proof: None,
            missing: Vec::new(),
            input_rotation: Some(sugar_core::Rotation::Normal),
            ocr_available: false,
            evidence: None,
            last_decision: None,
            transition: None,
            timing: None,
        }));
        actor
            .dispatch(ActionIntent {
                attempt: AttemptId(1),
                action: ActionTag::RecoveryBack,
                input: InputCommand::Back,
                visit: actor.round.engine.visit(),
                transaction: None,
            })
            .await;
        assert!(matches!(
            channels.events.recv().await.unwrap(),
            RunEvent::InputRejected {
                reason: InputRejection::ForeignForeground,
                ..
            }
        ));
        assert!(matches!(
            channels.events.recv().await.unwrap(),
            RunEvent::Delivery {
                report: DeliveryReport::NotSent,
                ..
            }
        ));
        assert_eq!(
            actor.driver.back_with_delivery(&Delivery::default()).await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn cold_start_can_tap_upright_landscape_but_an_old_frame_cannot() {
        for (age_ms, stale) in [(0, false), (1_100, false), (1_500, true)] {
            let driver = ReplayDriver::new(Vec::new(), Some(CN_GAME_PACKAGE.into()))
                .with_simulated_delivery([ReplayDelivery::Sent]);
            let (runner, mut channels) = Runner::new(
                TimedDriver::new(driver, Duration::from_secs(1)),
                NoFrames,
                round(),
            );
            let mut actor = runner.actor;
            actor.captured_at = Some(Instant::now() - Duration::from_millis(age_ms));
            actor.diagnosis = Some(Arc::new(Diagnosis {
                frame: FrameSnapshot::unknown(1, None),
                source_size: [1280, 720],
                proof: None,
                missing: Vec::new(),
                input_rotation: None,
                ocr_available: false,
                evidence: None,
                last_decision: None,
                transition: None,
                timing: None,
            }));
            actor
                .dispatch(ActionIntent {
                    attempt: AttemptId(1),
                    action: ActionTag::UnknownSafeTap,
                    input: InputCommand::Tap(sugar_core::LogicalPoint::new(640, 30)),
                    visit: actor.round.engine.visit(),
                    transaction: None,
                })
                .await;
            let wanted = if stale {
                assert!(matches!(
                    channels.events.recv().await.unwrap(),
                    RunEvent::InputRejected {
                        reason: InputRejection::StaleFrame,
                        ..
                    }
                ));
                DeliveryReport::NotSent
            } else {
                DeliveryReport::Sent
            };
            assert!(matches!(
                channels.events.recv().await.unwrap(),
                RunEvent::Delivery { report, .. } if report == wanted
            ));
        }
    }

    #[tokio::test]
    async fn delayed_adb_foreground_is_cancelled_before_touch_then_fresh_probe_can_send() {
        use sugar_driver::Operation;

        struct FlakyForeground {
            probes: u8,
            taps: u8,
        }

        impl DeviceDriver for FlakyForeground {
            fn capture_rgba(&mut self) -> Operation<'_, RgbaFrame> {
                unreachable!()
            }
            fn tap<'a>(&'a mut self, _: Point, delivery: &'a Delivery) -> Operation<'a, ()> {
                Box::pin(async {
                    assert!(delivery.try_mark_sent());
                    assert_eq!(self.taps, 0);
                    self.taps += 1;
                    Ok(())
                })
            }
            fn swipe_with_hold<'a>(
                &'a mut self,
                _: Swipe<'a>,
                _: &'a Delivery,
            ) -> Operation<'a, ()> {
                unreachable!()
            }
            fn touch_up<'a>(&'a mut self, _: &'a Delivery) -> Operation<'a, ()> {
                Box::pin(async { Ok(()) })
            }
            fn foreground_package(&mut self) -> Operation<'_, Option<String>> {
                Box::pin(async {
                    self.probes += 1;
                    if self.probes == 1 {
                        std::future::pending::<()>().await;
                    }
                    Ok(Some(CN_GAME_PACKAGE.into()))
                })
            }
        }

        let driver = FlakyForeground { probes: 0, taps: 0 };
        let (runner, mut channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_secs(5)),
            NoFrames,
            round(),
        );
        let mut actor = runner.actor;
        actor.timing = Some(TimingClock::new());
        actor.diagnosis = Some(Arc::new(Diagnosis {
            frame: FrameSnapshot::known(1, PageId::Settlement),
            source_size: [1280, 720],
            proof: None,
            missing: Vec::new(),
            input_rotation: Some(Rotation::Normal),
            ocr_available: false,
            evidence: None,
            last_decision: None,
            transition: None,
            timing: None,
        }));
        let tap = |id| ActionIntent {
            attempt: AttemptId(id),
            action: ActionTag::SettlementContinue,
            input: InputCommand::Tap(sugar_core::LogicalPoint::new(1140, 659)),
            visit: sugar_core::PageVisit(0),
            transaction: None,
        };
        actor.captured_at =
            Some(Instant::now() - (MAX_INPUT_FRAME_AGE - Duration::from_millis(100)));
        actor.dispatch(tap(1)).await;
        let RunEvent::Timing(timing) = channels.events.recv().await.unwrap() else {
            panic!("missing rejected input timing");
        };
        assert!(matches!(*timing, TimingEvent::Input(input)
            if input.sequence == Some(1) && input.attempt_id == 1
                && input.rejection.as_deref() == Some("ForegroundProbe(DeadlineExceeded)")
                && input.driver_start_us.is_none() && !input.crossed_delivery_boundary));
        assert!(matches!(
            channels.events.recv().await.unwrap(),
            RunEvent::InputRejected {
                reason: InputRejection::ForegroundProbe(DriverError::DeadlineExceeded),
                ..
            }
        ));
        assert!(matches!(
            channels.events.recv().await.unwrap(),
            RunEvent::Delivery {
                report: DeliveryReport::NotSent,
                ..
            }
        ));
        actor.captured_at = Some(Instant::now());
        actor.dispatch(tap(2)).await;
        let RunEvent::Timing(timing) = channels.events.recv().await.unwrap() else {
            panic!("missing delivered input timing");
        };
        assert!(matches!(*timing, TimingEvent::Input(input)
            if input.attempt_id == 2 && input.rejection.is_none() && input.crossed_delivery_boundary));
        assert!(matches!(
            channels.events.recv().await.unwrap(),
            RunEvent::Delivery {
                report: DeliveryReport::Sent,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn hung_observation_has_a_deadline_and_does_not_block_stop() {
        struct HungObserver {
            entered: Option<oneshot::Sender<()>>,
            release: std::sync::mpsc::Receiver<()>,
        }
        impl Observer for HungObserver {
            fn observe(
                &mut self,
                _: &RgbaFrame,
                _: u64,
                _: &RoundConfig,
                _: &GoalLedger,
            ) -> anyhow::Result<ObservedFrame> {
                if let Some(entered) = self.entered.take() {
                    let _ = entered.send(());
                    let _ = self.release.recv();
                }
                Err(anyhow::anyhow!("released test observation"))
            }

            fn clear(&mut self) {}
        }

        let (entered, observing) = oneshot::channel();
        let (release, wait_release) = std::sync::mpsc::channel();
        let image = RgbaFrame::new(vec![0; 1280 * 720 * 4]).unwrap();
        let driver = ReplayDriver::new(vec![image; 3], None).with_simulated_delivery([]);
        let (runner, mut channels) = Runner::new(
            TimedDriver::new(driver, Duration::from_millis(100)),
            HungObserver {
                entered: Some(entered),
                release: wait_release,
            },
            round(),
        );
        let task = tokio::spawn(runner.run());
        channels.control.send(Control::Start).await.unwrap();
        observing.await.unwrap();
        let timed_out = tokio::time::timeout(Duration::from_secs(3), async {
            while let Ok(event) = channels.events.recv().await {
                if matches!(event, RunEvent::ObservationFailed(reason) if reason.contains("1500")) {
                    return true;
                }
            }
            false
        })
        .await;
        channels.control.send(Control::Stop).await.unwrap();
        let stopped = tokio::time::timeout(Duration::from_millis(500), task).await;
        let _ = release.send(());
        assert!(matches!(timed_out, Ok(true)), "observation never timed out");
        assert!(stopped.is_ok(), "Stop waited for the hung observer");
    }
}
