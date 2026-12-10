use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sugar_core::{EngineStep, FrameSnapshot, PageId};
use tokio::time::Instant;

/// Times ending in `Us` are monotonic offsets from this connection's clock.
#[derive(Clone, Copy)]
pub struct TimingClock {
    started: Instant,
    pub(crate) session_start_unix_us: u64,
}

impl Default for TimingClock {
    fn default() -> Self {
        Self::new()
    }
}

impl TimingClock {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            session_start_unix_us: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |age| age.as_micros() as u64),
        }
    }

    pub fn at(self, instant: Instant) -> u64 {
        instant.saturating_duration_since(self.started).as_micros() as u64
    }

    pub fn session_start_unix_us(self) -> u64 {
        self.session_start_unix_us
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TimingEvent {
    Frame(FrameTiming),
    Input(InputTiming),
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameTiming {
    pub session_start_unix_us: u64,
    pub sequence: Option<u64>,
    pub capture_due_us: u64,
    pub capture_start_us: u64,
    pub capture_end_us: u64,
    pub observer_start_us: Option<u64>,
    pub observer_end_us: Option<u64>,
    pub observation_received_us: Option<u64>,
    pub decision_start_us: Option<u64>,
    pub decision_end_us: Option<u64>,
    pub poll_interval_ms: Option<u64>,
    pub page_id: Option<u16>,
    pub subtype: Option<u16>,
    pub quality: Option<String>,
    pub confirmed_page_id: Option<u16>,
    pub page_visit: Option<u64>,
    pub attempt_id: Option<u64>,
    pub outcome: &'static str,
    pub decision: Option<String>,
}

impl FrameTiming {
    pub fn capture(clock: TimingClock, due: Instant, start: Instant, end: Instant) -> Self {
        Self {
            session_start_unix_us: clock.session_start_unix_us,
            capture_due_us: clock.at(due),
            capture_start_us: clock.at(start),
            capture_end_us: clock.at(end),
            ..Self::default()
        }
    }

    pub fn identify(&mut self, frame: FrameSnapshot) {
        self.page_id = Some(frame.page.raw());
        self.subtype = frame.subtype;
        self.quality = Some(format!("{:?}", frame.quality));
    }

    pub(crate) fn decided(&mut self, step: &EngineStep, active_page: Option<PageId>, visit: u64) {
        self.confirmed_page_id = active_page.map(PageId::raw);
        self.page_visit = Some(visit);
        self.decision = Some(match step {
            EngineStep::Wait(reason) => format!("{reason:?}"),
            EngineStep::Act(intent) => {
                self.attempt_id = Some(intent.attempt.0);
                format!("{:?}", intent.action)
            }
            EngineStep::HoldForUser(reason) => format!("HoldForUser({reason:?})"),
            EngineStep::Collected(receipt) => format!("Collected({:?})", receipt.action),
            EngineStep::Recover(intent) => format!("Recover({:?})", intent.reason),
        });
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputTiming {
    pub session_start_unix_us: u64,
    pub sequence: Option<u64>,
    pub attempt_id: u64,
    pub transaction_id: Option<u64>,
    pub page_visit: u64,
    pub action: String,
    pub dispatch_start_us: u64,
    pub foreground_start_us: Option<u64>,
    pub foreground_end_us: Option<u64>,
    pub driver_start_us: Option<u64>,
    pub report_us: u64,
    pub report: String,
    pub crossed_delivery_boundary: bool,
}
