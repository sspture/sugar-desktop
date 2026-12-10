use std::{
    collections::VecDeque,
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use sugar_vision::RgbaFrame;

pub type Point = [u16; 2];
pub type DriverResult<T> = Result<T, DriverError>;
pub type Operation<'a, T> = Pin<Box<dyn Future<Output = DriverResult<T>> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriverError {
    DeadlineExceeded,
    EndOfReplay,
    NotSent(InputFailure),
    DeliveryUnknown,
    BackendUnavailable(&'static str),
    Transport(&'static str),
    InvalidFrame(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputFailure {
    Deadline,
    InputDisabled,
    BackendUnavailable(&'static str),
    Rejected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriverAccess {
    ReadOnly,
    InputEnabled,
}

/// A cancelled input cannot cross the delivery boundary later on a queued worker.
#[derive(Clone, Default)]
pub struct Delivery(Arc<AtomicU8>);

impl Delivery {
    const SENT: u8 = 1;
    const CANCELLED: u8 = 2;
    const TIMED_OUT: u8 = 4;

    pub fn try_mark_sent(&self) -> bool {
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state & Self::CANCELLED == 0).then_some(state | Self::SENT)
            })
            .is_ok()
    }

    pub fn mark_sent(&self) -> bool {
        self.try_mark_sent()
    }

    pub fn is_sent(&self) -> bool {
        self.0.load(Ordering::Acquire) & Self::SENT != 0
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire) & Self::CANCELLED != 0
    }

    pub fn is_timed_out(&self) -> bool {
        self.0.load(Ordering::Acquire) & Self::TIMED_OUT != 0
    }

    fn expire(&self) -> DriverError {
        self.close(Self::CANCELLED | Self::TIMED_OUT)
    }

    pub fn cancel(&self) -> DriverError {
        self.close(Self::CANCELLED)
    }

    fn close(&self, flags: u8) -> DriverError {
        if self.0.fetch_or(flags, Ordering::AcqRel) & Self::SENT != 0 {
            DriverError::DeliveryUnknown
        } else {
            DriverError::NotSent(InputFailure::Deadline)
        }
    }
}

#[derive(Clone, Copy)]
pub struct Swipe<'a> {
    pub from: Point,
    pub to: Point,
    pub duration: Duration,
    pub path: &'a [Point],
    pub end_hold: Duration,
}

/// Coordinates are physical capture coordinates. Futures must yield and be cancellation-safe.
/// A live backend must enforce the same deadline in its transport and release an interrupted
/// contact. A detached, blocking FFI call cannot meet this contract.
pub trait DeviceDriver: Send {
    fn capture_rgba(&mut self) -> Operation<'_, RgbaFrame>;
    fn tap<'a>(&'a mut self, point: Point, delivery: &'a Delivery) -> Operation<'a, ()>;
    fn swipe_with_hold<'a>(
        &'a mut self,
        gesture: Swipe<'a>,
        delivery: &'a Delivery,
    ) -> Operation<'a, ()>;
    fn touch_up<'a>(&'a mut self, delivery: &'a Delivery) -> Operation<'a, ()>;
    fn back<'a>(&'a mut self, _delivery: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(async { Err(DriverError::NotSent(InputFailure::InputDisabled)) })
    }
    fn foreground_package(&mut self) -> Operation<'_, Option<String>>;
}

/// Public entry point for calling the driver with an enforced per-operation deadline.
/// Cancellation drops the operation, including on a limit of zero.
pub struct TimedDriver<D> {
    driver: D,
    timeout: Duration,
}

impl<D: DeviceDriver> TimedDriver<D> {
    pub fn new(driver: D, timeout: Duration) -> Self {
        Self { driver, timeout }
    }

    async fn call<T>(
        timeout: Duration,
        operation: Operation<'_, T>,
        delivery: Option<&Delivery>,
    ) -> DriverResult<T> {
        let expired = || delivery.map_or(DriverError::DeadlineExceeded, Delivery::expire);
        if timeout.is_zero() {
            return Err(expired());
        }
        tokio::time::timeout(timeout, operation)
            .await
            .map_err(|_| expired())?
    }

    pub async fn capture_rgba(&mut self) -> DriverResult<RgbaFrame> {
        Self::call(self.timeout, self.driver.capture_rgba(), None).await
    }

    pub async fn tap(&mut self, point: Point) -> DriverResult<()> {
        self.tap_with_delivery(point, &Delivery::default()).await
    }

    pub async fn tap_with_delivery(
        &mut self,
        point: Point,
        delivery: &Delivery,
    ) -> DriverResult<()> {
        Self::call(
            self.timeout,
            self.driver.tap(point, delivery),
            Some(delivery),
        )
        .await
    }

    pub async fn swipe_with_hold(&mut self, gesture: Swipe<'_>) -> DriverResult<()> {
        self.swipe_with_delivery(gesture, &Delivery::default())
            .await
    }

    pub async fn swipe_with_delivery(
        &mut self,
        gesture: Swipe<'_>,
        delivery: &Delivery,
    ) -> DriverResult<()> {
        Self::call(
            self.timeout,
            self.driver.swipe_with_hold(gesture, delivery),
            Some(delivery),
        )
        .await
    }

    pub async fn touch_up(&mut self) -> DriverResult<()> {
        self.touch_up_with_delivery(&Delivery::default()).await
    }

    pub async fn touch_up_with_delivery(&mut self, delivery: &Delivery) -> DriverResult<()> {
        Self::call(self.timeout, self.driver.touch_up(delivery), Some(delivery)).await
    }

    pub async fn back_with_delivery(&mut self, delivery: &Delivery) -> DriverResult<()> {
        Self::call(self.timeout, self.driver.back(delivery), Some(delivery)).await
    }

    pub async fn foreground_package(&mut self) -> DriverResult<Option<String>> {
        Self::call(self.timeout, self.driver.foreground_package(), None).await
    }
}

pub struct ReplayDriver {
    frames: std::vec::IntoIter<RgbaFrame>,
    foreground: Option<String>,
    simulated: Option<VecDeque<ReplayDelivery>>,
}

impl ReplayDriver {
    pub fn new(frames: Vec<RgbaFrame>, foreground: Option<String>) -> Self {
        Self {
            frames: frames.into_iter(),
            foreground,
            simulated: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ReplayDelivery {
    Sent,
    NotSent,
    Unknown,
}

impl ReplayDriver {
    /// Script acknowledgements in memory. This driver has no external transport.
    pub fn with_simulated_delivery(
        mut self,
        replies: impl IntoIterator<Item = ReplayDelivery>,
    ) -> Self {
        self.simulated = Some(replies.into_iter().collect());
        self
    }

    fn reply(&mut self, delivery: &Delivery) -> DriverResult<()> {
        match self.simulated.as_mut().and_then(VecDeque::pop_front) {
            Some(ReplayDelivery::Sent) if delivery.try_mark_sent() => Ok(()),
            Some(ReplayDelivery::Unknown) if delivery.try_mark_sent() => {
                Err(DriverError::DeliveryUnknown)
            }
            Some(ReplayDelivery::NotSent) => Err(DriverError::NotSent(InputFailure::Rejected)),
            Some(_) => Err(delivery.cancel()),
            None => Err(DriverError::NotSent(InputFailure::InputDisabled)),
        }
    }
}

impl DeviceDriver for ReplayDriver {
    fn capture_rgba(&mut self) -> Operation<'_, RgbaFrame> {
        Box::pin(async { self.frames.next().ok_or(DriverError::EndOfReplay) })
    }

    fn tap<'a>(&'a mut self, _: Point, delivery: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(async { self.reply(delivery) })
    }

    fn back<'a>(&'a mut self, delivery: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(async { self.reply(delivery) })
    }

    fn swipe_with_hold<'a>(
        &'a mut self,
        _: Swipe<'a>,
        delivery: &'a Delivery,
    ) -> Operation<'a, ()> {
        Box::pin(async { self.reply(delivery) })
    }

    fn touch_up<'a>(&'a mut self, _: &'a Delivery) -> Operation<'a, ()> {
        let simulated = self.simulated.is_some();
        Box::pin(async move {
            if simulated {
                Ok(())
            } else {
                Err(DriverError::NotSent(InputFailure::InputDisabled))
            }
        })
    }

    fn foreground_package(&mut self) -> Operation<'_, Option<String>> {
        Box::pin(async { Ok(self.foreground.clone()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sugar_vision::FRAME_BYTES;

    #[tokio::test]
    async fn replay_consumes_owned_frames_and_disables_input() {
        let frame = RgbaFrame::new(vec![123; FRAME_BYTES]).unwrap();
        let source = ReplayDriver::new(vec![frame.clone()], Some("offline.test".into()));
        let mut driver = TimedDriver::new(source, Duration::from_secs(1));
        assert_eq!(
            driver.capture_rgba().await.unwrap().bytes().as_ptr(),
            frame.bytes().as_ptr()
        );
        assert_eq!(
            driver.foreground_package().await.unwrap().as_deref(),
            Some("offline.test")
        );
        assert!(matches!(
            driver.capture_rgba().await,
            Err(DriverError::EndOfReplay)
        ));
        assert_eq!(
            driver.tap([0, 0]).await,
            Err(DriverError::NotSent(InputFailure::InputDisabled))
        );
        assert_eq!(
            driver.touch_up().await,
            Err(DriverError::NotSent(InputFailure::InputDisabled))
        );
    }

    #[tokio::test]
    async fn stalled_operation_times_out() {
        let stalled: Operation<'_, ()> = Box::pin(std::future::pending());
        assert_eq!(
            TimedDriver::<ReplayDriver>::call(Duration::from_millis(2), stalled, None).await,
            Err(DriverError::DeadlineExceeded)
        );
    }
    #[tokio::test]
    async fn input_deadline_preserves_delivery_boundary() {
        for sent in [false, true] {
            let delivery = Delivery::default();
            let stall = Box::pin(async {
                if sent {
                    delivery.mark_sent();
                }
                std::future::pending::<DriverResult<()>>().await
            });
            let expected = if sent {
                DriverError::DeliveryUnknown
            } else {
                DriverError::NotSent(InputFailure::Deadline)
            };
            assert_eq!(
                TimedDriver::<ReplayDriver>::call(Duration::from_millis(1), stall, Some(&delivery))
                    .await,
                Err(expected)
            );
        }
    }
}
