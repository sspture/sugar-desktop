use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use sugar_core::{
    ActionTag, DeliveryReport, EngineConfig, EngineStep, EventQuotas, FrameSnapshot, GoalActor,
    GoalConfig, GoalLedger, GoalSection, PageId, Performance, Rotation,
    round::{Round, RoundConfig, RoundObservation},
};
use sugar_driver::{Delivery, DeviceDriver, DriverError, Operation, Point, Swipe, TimedDriver};
use sugar_runner::{
    CN_GAME_PACKAGE, Control, Diagnosis, ObservedFrame, Observer, RunEvent, RunState, Runner,
    TimingEvent,
};
use sugar_vision::{FRAME_BYTES, RgbaFrame};
use tokio::time::{Instant, sleep, timeout};

#[derive(Default)]
struct TransportTrace {
    captures: Vec<Instant>,
    login_taps: Vec<Instant>,
    home_taps: usize,
}

struct DelayedScreen {
    login: RgbaFrame,
    home: RgbaFrame,
    captures: usize,
    response_at: Option<Instant>,
    delay: Duration,
    trace: Arc<Mutex<TransportTrace>>,
}

impl DelayedScreen {
    fn new(delay: Duration) -> Self {
        let mut home = vec![0; FRAME_BYTES];
        home[0] = 1;
        Self {
            login: RgbaFrame::new(vec![0; FRAME_BYTES]).unwrap(),
            home: RgbaFrame::new(home).unwrap(),
            captures: 0,
            response_at: None,
            delay,
            trace: Arc::default(),
        }
    }
}

impl DeviceDriver for DelayedScreen {
    fn capture_rgba(&mut self) -> Operation<'_, RgbaFrame> {
        Box::pin(async {
            sleep(Duration::from_millis(3)).await;
            let mut trace = self.trace.lock().unwrap();
            trace.captures.push(Instant::now());
            if trace.home_taps != 0 {
                return Err(DriverError::EndOfReplay);
            }
            self.captures += 1;
            // An isolated transition frame resembles Home before the login page settles.
            if self.captures == 2 || self.response_at.is_some_and(|at| Instant::now() >= at) {
                Ok(self.home.clone())
            } else {
                Ok(self.login.clone())
            }
        })
    }

    fn tap<'a>(&'a mut self, point: Point, delivery: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(async move {
            assert!(delivery.try_mark_sent());
            let mut trace = self.trace.lock().unwrap();
            match point {
                [640, 576] => {
                    trace.login_taps.push(Instant::now());
                    // The first tap reaches the driver and is swallowed by the game.
                    if trace.login_taps.len() == 2 {
                        self.response_at = Some(Instant::now() + self.delay);
                    }
                }
                [1150, 318] => {
                    assert!(self.response_at.is_some_and(|at| Instant::now() >= at));
                    trace.home_taps += 1;
                }
                _ => panic!("unexpected point {point:?}"),
            }
            Ok(())
        })
    }

    fn swipe_with_hold<'a>(&'a mut self, _: Swipe<'a>, _: &'a Delivery) -> Operation<'a, ()> {
        unreachable!("login and home use taps")
    }

    fn touch_up<'a>(&'a mut self, _: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn foreground_package(&mut self) -> Operation<'_, Option<String>> {
        Box::pin(async { Ok(Some(CN_GAME_PACKAGE.into())) })
    }
}

struct TimingObserver {
    first_frame_delay: Duration,
    started: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Observer for TimingObserver {
    fn clear(&mut self) {}

    fn observe(
        &mut self,
        image: &RgbaFrame,
        sequence: u64,
        _: &RoundConfig,
        _: &GoalLedger,
    ) -> anyhow::Result<ObservedFrame> {
        if sequence == 1 {
            if let Some(started) = self.started.take() {
                let _ = started.send(());
            }
            std::thread::sleep(self.first_frame_delay);
        }
        let page = match image.bytes()[0] {
            0 => PageId::Login,
            1 => PageId::Home,
            _ => unreachable!("unrecognized fixture frame"),
        };
        Ok(ObservedFrame {
            diagnosis: Diagnosis {
                frame: FrameSnapshot::known(sequence, page),
                source_size: image.source_size(),
                input_rotation: Some(Rotation::Normal),
                proof: Some("timing fixture".into()),
                missing: Vec::new(),
                ocr_available: false,
                evidence: None,
                last_decision: None,
                timing: None,
            },
            rules: RoundObservation::default(),
        })
    }
}

fn round() -> Round {
    let mut config = RoundConfig::default();
    config.entry.enabled = true;
    config.entry.chapter = sugar_core::entry::Chapter::Zero;
    Round::new(
        EngineConfig {
            performance: Performance::Fast,
            ..Default::default()
        },
        config,
        GoalLedger::new(GoalConfig {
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

async fn swallowed_login_and_late_page_response(delay_ms: u64) {
    let driver = DelayedScreen::new(Duration::from_millis(delay_ms));
    let trace = Arc::clone(&driver.trace);
    let (runner, mut channels) = Runner::new(
        TimedDriver::new(driver, Duration::from_secs(2)),
        TimingObserver {
            first_frame_delay: Duration::ZERO,
            started: None,
        },
        round(),
    );
    let task = tokio::spawn(runner.with_timing().run());
    channels.control.send(Control::Start).await.unwrap();
    timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap();
    let mut acts = Vec::new();
    let mut reports = Vec::new();
    let mut frames = Vec::new();
    let mut input_timing = Vec::new();
    while let Ok(event) = channels.events.try_recv() {
        match event {
            RunEvent::Decision(EngineStep::Act(intent), ..) => acts.push(intent.action),
            RunEvent::Delivery { report, .. } => reports.push(report),
            RunEvent::Timing(timing) => match *timing {
                TimingEvent::Frame(frame) => frames.push(frame),
                TimingEvent::Input(input) => input_timing.push(input),
            },
            _ => {}
        }
    }
    assert_eq!(
        acts,
        [
            ActionTag::LoginEnter,
            ActionTag::LoginEnter,
            ActionTag::HomeOpen
        ]
    );
    assert_eq!(reports, [DeliveryReport::Sent; 3]);
    assert_eq!(input_timing.len(), reports.len());
    assert!(
        frames
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
    for input in &input_timing {
        let frame = frames
            .iter()
            .find(|frame| frame.sequence == input.sequence)
            .unwrap();
        assert_eq!(frame.attempt_id, Some(input.attempt_id));
        assert_eq!(frame.session_start_unix_us, input.session_start_unix_us);
        assert_eq!(frame.page_id, frame.confirmed_page_id);
        let ordered = [
            frame.capture_due_us,
            frame.capture_start_us,
            frame.capture_end_us,
            frame.observer_start_us.unwrap(),
            frame.observer_end_us.unwrap(),
            frame.observation_received_us.unwrap(),
            frame.decision_start_us.unwrap(),
            frame.decision_end_us.unwrap(),
            input.dispatch_start_us,
            input.driver_start_us.unwrap(),
            input.report_us,
        ];
        assert!(
            ordered.windows(2).all(|pair| pair[0] <= pair[1]),
            "{ordered:?}"
        );
        assert!(input.crossed_delivery_boundary);
        assert_eq!(input.report, "Sent");
    }
    let after_login = input_timing[1].report_us;
    let first_home = frames
        .iter()
        .find(|frame| {
            frame.capture_start_us > after_login && frame.page_id == Some(PageId::Home.raw())
        })
        .unwrap();
    let stable_home = frames
        .iter()
        .find(|frame| {
            frame.capture_start_us > after_login
                && frame.confirmed_page_id == Some(PageId::Home.raw())
        })
        .unwrap();
    assert!(first_home.sequence < stable_home.sequence);
    let trace = trace.lock().unwrap();
    assert!(trace.login_taps[1] - trace.login_taps[0] >= Duration::from_secs(3));
    assert_eq!(trace.home_taps, 1);
    assert!(
        trace
            .captures
            .windows(2)
            .all(|p| p[1] - p[0] >= Duration::from_millis(70)),
        "individual 3 ms captures must not become the engine's cadence"
    );
}

#[tokio::test]
async fn fast_capture_and_swallowed_tap_with_200_to_800_ms_page_latency() {
    tokio::join!(
        swallowed_login_and_late_page_response(200),
        swallowed_login_and_late_page_response(500),
        swallowed_login_and_late_page_response(800),
    );
}

#[tokio::test]
async fn slow_recognition_is_discarded_when_paused_and_resumes_on_new_frames() {
    let (started, reading) = tokio::sync::oneshot::channel();
    let driver = DelayedScreen::new(Duration::from_millis(200));
    let (runner, mut channels) = Runner::new(
        TimedDriver::new(driver, Duration::from_secs(2)),
        TimingObserver {
            first_frame_delay: Duration::from_millis(350),
            started: Some(started),
        },
        round(),
    );
    let task = tokio::spawn(runner.run());
    channels.control.send(Control::Start).await.unwrap();
    timeout(Duration::from_secs(2), reading)
        .await
        .unwrap()
        .unwrap();
    channels.control.send(Control::Pause).await.unwrap();
    let paused = timeout(
        Duration::from_millis(300),
        channels.status.wait_for(|s| s.state == RunState::Paused),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(paused.diagnosis.is_none());
    drop(paused);
    channels.control.send(Control::Resume).await.unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            match channels.events.recv().await.unwrap() {
                RunEvent::PageObserved { diagnosis, .. } => assert!(diagnosis.frame.sequence > 1),
                RunEvent::Decision(EngineStep::Act(intent), ..) => {
                    assert_eq!(intent.action, ActionTag::LoginEnter);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    channels.control.send(Control::Stop).await.unwrap();
    task.await.unwrap();
}
