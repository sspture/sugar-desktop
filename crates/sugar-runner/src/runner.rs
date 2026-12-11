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
    ObservedFrame, Observer, RouteSurveyFrame, TimingEvent,
    player_diagnostics::{IncidentObservation, IncidentTrace},
    route_diagnostics::RouteSurveyTrace,
    timing::TimingClock,
};

pub const CN_GAME_PACKAGE: &str = "com.tencent.czn";
const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(75);
const MAX_INPUT_FRAME_AGE: Duration = Duration::from_millis(1_500);
pub const OBSERVATION_TIMEOUT: Duration = MAX_INPUT_FRAME_AGE;

#[derive(Debug)]
pub enum Control {
    Start,
    StartConfigured(ConfiguredStart),
    Pause,
    Resume,
    StopRun,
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
    pub route_navigation: bool,
    pub state: RunState,
    pub mode: RunMode,
    pub page: Option<FrameSnapshot>,
    pub status: GoalStatus,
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
    ),
    RouteSurveyFailed(Arc<[RouteSurveyFrame]>),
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
type RecoveryHandler = Arc<dyn Fn(RecoveryIntent) -> RecoveryFuture + Send + Sync>;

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
        let (status, status_rx) =
            watch::channel(status_from(&round, RunState::Idle, None, None, None, None));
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
            restart_on_start: false,
            diagnosis: None,
            image: None,
            frame_ms: None,
            captured_at: None,
            recover: None,
            formal_recovery_only: false,
            pause: None,
            sequence: 0,
            reader,
            timing: None,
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
        self.actor.recover = Some(Arc::new(recover));
        self
    }

    pub fn with_formal_recovery(
        mut self,
        recover: impl Fn(RecoveryIntent) -> RecoveryFuture + Send + Sync + 'static,
    ) -> Self {
        self.actor.formal_recovery_only = true;
        self.with_recovery(recover)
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
        done: oneshot::Sender<ObservationReply>,
    },
}

struct ObservationReply {
    started: Instant,
    finished: Instant,
    result: anyhow::Result<ObservedFrame>,
}

fn serve_observations<O: Observer>(mut observer: O, mut requests: mpsc::Receiver<ObserveRequest>) {
    while let Some(request) = requests.blocking_recv() {
        match request {
            ObserveRequest::Clear => observer.clear(),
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
                    }
                }
            }
            ObserveRequest::Read {
                image,
                sequence,
                config,
                goals,
                gold_focus,
                done,
            } => {
                if !done.is_closed() {
                    let started = Instant::now();
                    observer.safety_gold_focus(gold_focus);
                    let result = observer.observe(&image, sequence, &config, &goals);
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
    restart_on_start: bool,
    diagnosis: Option<Arc<Diagnosis>>,
    image: Option<RgbaFrame>,
    frame_ms: Option<f64>,
    captured_at: Option<Instant>,
    recover: Option<RecoveryHandler>,
    formal_recovery_only: bool,
    pause: Option<PauseReason>,
    sequence: u64,
    reader: mpsc::Sender<ObserveRequest>,
    timing: Option<TimingClock>,
    route_trace: Option<RouteSurveyTrace>,
    player_trace: Option<IncidentTrace>,
}

impl<D: DeviceDriver> Actor<D> {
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
        self.status.send_replace(status_from(
            &self.round,
            self.state,
            self.pause,
            self.diagnosis.clone(),
            self.image.clone(),
            self.frame_ms,
        ));
    }

    async fn release(&mut self) {
        let result = self.driver.touch_up().await;
        self.emit(RunEvent::Release(result));
    }

    async fn pause_for(&mut self, reason: PauseReason) {
        self.pause = Some(reason);
        self.state = RunState::Paused;
        self.release().await;
        self.publish();
    }

    async fn command(&mut self, control: Control) {
        match control {
            Control::StartConfigured(request) => {
                self.configure_start(request).await;
                return;
            }
            Control::Start if self.state == RunState::Idle => {
                if self.restart_on_start {
                    self.round.restart(self.now(), &self.initial_goals);
                    let _ = self.reader.try_send(ObserveRequest::Clear);
                    self.restart_on_start = false;
                } else {
                    self.started = Instant::now();
                }
                self.state = RunState::Running;
            }
            Control::Pause if self.state == RunState::Running => {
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
            Control::Resume if self.state == RunState::Paused => {
                self.state = RunState::Running;
                self.pause = None;
                let step = self.round.control(self.now(), EngineEvent::Resume);
                self.emit(RunEvent::Decision(step, None, None));
            }
            Control::StopRun | Control::Stop => {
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
        self.restart_on_start = false;
        self.state = RunState::Running;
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
                    self.emit(RunEvent::CaptureFailed(error));
                    if !refresh_only && self.round.engine.mode() == RunMode::Formal {
                        let Some(sequence) = self.next_sequence().await else {
                            break;
                        };
                        self.missing_frame(sequence).await;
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
            let observed = match result {
                Ok(frame) => frame,
                Err(error) => {
                    self.emit_frame_timing(timing, "observationFailed");
                    self.emit(RunEvent::ObservationFailed(error.to_string()));
                    if refresh_only {
                        continue;
                    }
                    if self.round.engine.mode() == RunMode::Formal {
                        self.missing_frame(sequence).await;
                        due = Instant::now() + Duration::from_millis(250);
                    } else {
                        self.command(Control::Pause).await;
                    }
                    continue;
                }
            };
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
                self.missing_frame(sequence).await;
                due = Instant::now() + MIN_FRAME_INTERVAL;
                continue;
            }
            let mut diagnosis = observed.diagnosis;
            let frame_ms = frame_started.elapsed().as_secs_f64() * 1_000.0;
            let decision = (!refresh_only).then(|| {
                if let (Some(clock), Some(timing)) = (clock, &mut timing) {
                    timing.decision_start_us = Some(clock.at(Instant::now()));
                }
                let step = self
                    .round
                    .on_frame(self.now(), diagnosis.frame, &observed.rules);
                if let (Some(clock), Some(timing)) = (clock, &mut timing) {
                    timing.decision_end_us = Some(clock.at(Instant::now()));
                    timing.decided(
                        &step.engine,
                        self.round.engine.current_page(),
                        self.round.engine.visit().0,
                    );
                }
                step
            });
            diagnosis.last_decision = if let Some(step) = &decision {
                Some(Arc::new(FrameDecision {
                    sequence: diagnosis.frame.sequence,
                    step: step.engine.clone(),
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
                    if matches!(intent.action, ActionTag::Navigate | ActionTag::SkipReward | ActionTag::MaskConfirm | ActionTag::MaskEngravingConfirm));
            if mask_decision
                || self
                    .diagnosis
                    .as_ref()
                    .is_none_or(|previous| page_signature(previous) != page_signature(&diagnosis))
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
            if self.observation_config.entered_codex != self.round.config.entered_codex {
                self.observation_config = Arc::new(self.round.config.clone());
            }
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
                self.emit(RunEvent::RouteSurveyFailed(frames));
            }
            self.emit(RunEvent::Decision(
                engine.clone(),
                event_decision.map(Arc::new),
                route_decision.map(Arc::new),
            ));
            self.publish();
            self.emit_frame_timing(timing, "observed");
            self.observe_incident(&engine, &observed.rules);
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

    fn observe_incident(&mut self, step: &EngineStep, rules: &RoundObservation) {
        let now_ms = self.now();
        let page_loop = self.round.engine.take_repeated_page_loop();
        let (Some(trace), Some(image), Some(diagnosis)) =
            (&mut self.player_trace, &self.image, &self.diagnosis)
        else {
            return;
        };
        let season = self.round.config.season.season;
        let incident = if let Some(evidence) = page_loop {
            Some(trace.repeated_page_loop(
                season,
                evidence,
                IncidentFrame {
                    image: image.clone(),
                    diagnosis: Arc::clone(diagnosis),
                },
            ))
        } else {
            trace.observe(IncidentObservation {
                now_ms,
                season,
                visit: self.round.engine.visit(),
                confirmed: self.round.engine.current_page() == Some(diagnosis.frame.page),
                postcondition: matches!(step, EngineStep::Act(intent)
                    if self.round.engine.pending_attempt() == Some(intent.attempt)),
                step,
                image,
                diagnosis,
                rules,
            })
        };
        if let Some(incident) = incident {
            self.emit(RunEvent::DiagnosticIncident(Arc::new(incident)));
        }
    }

    fn incident_delivery(
        &mut self,
        attempt: AttemptId,
        report: DeliveryReport,
        rejection: Option<&InputRejection>,
    ) {
        let Some(trace) = &mut self.player_trace else {
            return;
        };
        if report == DeliveryReport::Sent {
            trace.track_loop_frame(
                self.image.as_ref().zip(self.diagnosis.as_ref()),
                |sequence| self.round.engine.retains_page_loop_frame(sequence),
            );
        }
        if let Some(incident) = trace.delivery(attempt, report, rejection) {
            self.emit(RunEvent::DiagnosticIncident(Arc::new(incident)));
        }
    }

    async fn missing_frame(&mut self, sequence: u64) {
        let step = self.round.on_frame(
            self.now(),
            FrameSnapshot::unknown(sequence, None),
            &RoundObservation::default(),
        );
        self.emit(RunEvent::Decision(
            step.engine.clone(),
            step.event_decision.map(Arc::new),
            step.route_decision.map(Arc::new),
        ));
        self.publish();
        self.apply_step(step.engine, false).await;
    }

    async fn apply_step(&mut self, step: EngineStep, has_live_frame: bool) {
        let step = if let EngineStep::Recover(intent) = step
            && intent.reason == Recovery::RepeatedPageLoop
            && has_live_frame
        {
            self.round.begin_loop_round_restart(intent).unwrap_or(step)
        } else {
            step
        };
        match step {
            EngineStep::Act(intent) if has_live_frame => self.dispatch(intent).await,
            EngineStep::Act(intent) => self.delivery(intent.attempt, DeliveryReport::NotSent),
            EngineStep::HoldForUser(reason) => self.pause_for(reason).await,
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
        let success = if let Some(handler) = handler {
            self.release().await;
            let mut recovery = std::pin::pin!(tokio::time::timeout(
                Duration::from_secs(15),
                handler(intent)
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
        let step = self
            .round
            .control(self.now(), EngineEvent::RecoveryFinished(ticket, success));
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
        });
        if let Some(trace) = &mut self.player_trace {
            trace.clear();
            if interrupted.is_none() && has_handler && !success {
                let frame = self
                    .image
                    .as_ref()
                    .zip(self.diagnosis.as_ref())
                    .filter(|(_, diagnosis)| diagnosis.frame.is_complete())
                    .map(|(image, diagnosis)| IncidentFrame {
                        image: image.clone(),
                        diagnosis: Arc::clone(diagnosis),
                    });
                let event = IncidentTrace::recovery_failed(
                    self.round.config.season.season,
                    intent.reason,
                    retry_scheduled,
                    frame,
                );
                self.emit(RunEvent::DiagnosticIncident(Arc::new(event)));
            }
        }
        if let Some(command) = interrupted {
            self.command(command).await;
        } else if let EngineStep::HoldForUser(reason) = step {
            self.pause_for(reason).await;
        } else if success {
            let _ = self.reader.try_send(ObserveRequest::Clear);
            self.publish();
        } else if retry_scheduled {
            self.publish();
        } else {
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
            dispatch_start_us: clock.at(Instant::now()),
            foreground_start_us: None,
            foreground_end_us: None,
            driver_start_us: None,
            report_us: 0,
            report: String::new(),
            crossed_delivery_boundary: false,
        });
        let Some(input) = self
            .diagnosis
            .as_ref()
            .and_then(|view| PhysicalInput::resolve(&intent, view))
        else {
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
        let requires_cn_game = matches!(input, PhysicalInput::Back)
            || matches!(
                intent.action,
                ActionTag::UnknownSafeTap | ActionTag::CrystalCancel
            );
        let captured_at = self.captured_at;
        let (report, interruption, rejection) = {
            let mut operation = std::pin::pin!(async {
                let deadline = captured_at.unwrap_or_else(Instant::now) + MAX_INPUT_FRAME_AGE;
                if Instant::now() >= deadline {
                    return Err(InputRejection::StaleFrame);
                }
                if requires_cn_game {
                    if let (Some(clock), Some(timing)) = (clock, &mut timing) {
                        timing.foreground_start_us = Some(clock.at(Instant::now()));
                    }
                    let foreground = timeout_at(deadline, self.driver.foreground_package()).await;
                    if let (Some(clock), Some(timing)) = (clock, &mut timing) {
                        timing.foreground_end_us = Some(clock.at(Instant::now()));
                    }
                    match foreground {
                        Ok(Ok(Some(package))) if package == CN_GAME_PACKAGE => {}
                        Ok(Ok(Some(_))) => return Err(InputRejection::ForeignForeground),
                        Ok(Ok(None)) => return Err(InputRejection::ForegroundUnavailable),
                        Ok(Err(error)) => return Err(InputRejection::ForegroundProbe(error)),
                        Err(_) => {
                            return Err(InputRejection::ForegroundProbe(
                                DriverError::DeadlineExceeded,
                            ));
                        }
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
                            break (report, Some(command), None);
                        }
                        if matches!(command, Control::RouteNavigation(_)) && deferred.len() < 32 {
                            deferred.push(command);
                        }
                    }
                    result = &mut operation => break match result {
                        Ok(result) => (delivery_report(result, &delivery), None, None),
                        Err(reason) => (DeliveryReport::NotSent, None, Some(reason)),
                    },
                }
            }
        };
        if let Some(timing) = &mut timing {
            timing.crossed_delivery_boundary = delivery.is_sent();
        }
        self.emit_input_timing(timing, report);
        if let Some(reason) = &rejection {
            self.emit(RunEvent::InputRejected {
                attempt: intent.attempt,
                reason: reason.clone(),
            });
        }
        self.delivery(intent.attempt, report);
        if interruption.is_none() {
            self.incident_delivery(intent.attempt, report, rejection.as_ref());
        } else if let Some(trace) = &mut self.player_trace {
            trace.clear();
        }
        if let Some(command) = interruption {
            self.command(command).await;
        } else if matches!(input, PhysicalInput::Swipe { .. }) && report != DeliveryReport::Sent {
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
    state: RunState,
    pause: Option<PauseReason>,
    diagnosis: Option<Arc<Diagnosis>>,
    latest_image: Option<RgbaFrame>,
    frame_ms: Option<f64>,
) -> RunStatus {
    RunStatus {
        route_navigation: !round.config.disable_route_survey,
        state,
        mode: round.engine.mode(),
        page: diagnosis.as_ref().map(|view| view.frame),
        status: round.goals.status(),
        checkpoint: round.goals.checkpoint(),
        quotas: round.goals.quota_remaining(),
        ledger: Arc::new(round.goals.clone()),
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
    fn page_loop_breaker_archives_the_frames_that_would_have_caused_a_third_return() {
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
                    timing: None,
                }));
                actor.observe_incident(&step, &RoundObservation::default());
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
        actor.diagnosis = Some(Arc::new(Diagnosis {
            frame: FrameSnapshot::unknown(1, None),
            source_size: [1280, 720],
            proof: None,
            missing: Vec::new(),
            input_rotation: None,
            ocr_available: false,
            evidence: None,
            last_decision: None,
            timing: None,
        }));
        let tap = |id| ActionIntent {
            attempt: AttemptId(id),
            action: ActionTag::UnknownSafeTap,
            input: InputCommand::Tap(sugar_core::LogicalPoint::new(640, 30)),
            visit: sugar_core::PageVisit(0),
            transaction: None,
        };
        actor.captured_at =
            Some(Instant::now() - (MAX_INPUT_FRAME_AGE - Duration::from_millis(100)));
        actor.dispatch(tap(1)).await;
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
