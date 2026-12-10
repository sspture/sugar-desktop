use super::*;
use crate::TimedDriver;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Eq, PartialEq)]
enum Contact {
    Down([i32; 2]),
    Up,
}

struct FakeRenderer {
    trace: mpsc::UnboundedSender<Contact>,
    portrait: Arc<AtomicBool>,
}

impl Backend for FakeRenderer {
    fn dimensions(&mut self) -> DriverResult<[u32; 2]> {
        if self.portrait.load(Ordering::Acquire) {
            Ok([720, 1280])
        } else {
            Ok([1280, 720])
        }
    }

    fn capture(&mut self, size: [u32; 2], pixels: &mut [u8]) -> DriverResult<()> {
        assert_eq!(size, self.dimensions()?);
        let last_row = (size[0] * (size[1] - 1) * 4) as usize;
        pixels[last_row..last_row + 4].copy_from_slice(&[11, 22, 33, 255]);
        Ok(())
    }

    fn down(&mut self, point: [i32; 2]) -> bool {
        self.trace.send(Contact::Down(point)).is_ok()
    }

    fn up(&mut self) -> bool {
        self.trace.send(Contact::Up).is_ok()
    }
}

async fn fake(
    access: DriverAccess,
) -> (
    MuMuIpcDriver,
    mpsc::UnboundedReceiver<Contact>,
    Arc<AtomicBool>,
) {
    let (trace, events) = mpsc::unbounded_channel();
    let portrait = Arc::new(AtomicBool::new(false));
    let shape = portrait.clone();
    let (requests, ready) = start_worker(MuMuCaptureFormat::default(), move || {
        Ok(FakeRenderer {
            trace,
            portrait: shape,
        })
    })
    .unwrap();
    ready.await.unwrap().unwrap();
    (
        MuMuIpcDriver {
            requests,
            access,
            serial: None,
            foreground: None,
        },
        events,
        portrait,
    )
}

#[test]
fn capture_format_only_transforms_the_selected_axes() {
    let mut pixels = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    normalize_pixels(
        &mut pixels,
        2,
        MuMuCaptureFormat {
            channels: MuMuChannels::Bgra,
            origin: MuMuOrigin::BottomUp,
        },
    );
    assert_eq!(
        pixels,
        [11, 10, 9, 12, 15, 14, 13, 16, 3, 2, 1, 4, 7, 6, 5, 8]
    );
    assert!(checked_dimensions([1280, 721]).is_err());
    assert!(checked_dimensions([1280, 720]).is_ok());
    assert!(checked_dimensions([720, 1280]).is_ok());
}

#[tokio::test]
async fn readonly_never_enqueues_a_contact() {
    let (driver, mut events, _) = fake(DriverAccess::ReadOnly).await;
    let mut driver = TimedDriver::new(driver, Duration::from_secs(1));
    let frame = driver.capture_rgba().await.unwrap();
    assert_eq!(&frame.bytes()[..4], &[11, 22, 33, 255]);
    assert_eq!(
        driver.tap([1, 2]).await,
        Err(DriverError::NotSent(InputFailure::InputDisabled))
    );
    assert_eq!(
        driver.touch_up().await,
        Err(DriverError::NotSent(InputFailure::InputDisabled))
    );
    let delivery = Delivery::default();
    assert_eq!(
        driver.back_with_delivery(&delivery).await,
        Err(DriverError::NotSent(InputFailure::InputDisabled))
    );
    assert!(!delivery.is_sent());
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn tap_is_held_for_at_least_55_ms_before_releasing() {
    let (driver, mut events, _) = fake(DriverAccess::InputEnabled).await;
    let mut driver = TimedDriver::new(driver, Duration::from_secs(1));
    driver.capture_rgba().await.unwrap();
    let started = Instant::now();
    driver.tap([640, 30]).await.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(55));
    assert_eq!(events.try_recv().unwrap(), Contact::Down([640, 30]));
    assert_eq!(events.try_recv().unwrap(), Contact::Up);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn deadline_during_endpoint_hold_releases_the_swipe() {
    let (driver, mut events, _) = fake(DriverAccess::InputEnabled).await;
    let mut driver = TimedDriver::new(driver, Duration::from_millis(200));
    driver.capture_rgba().await.unwrap();
    assert_eq!(
        driver
            .swipe_with_hold(Swipe {
                from: [10, 20],
                path: &[[50, 60], [50, 60]],
                to: [100, 200],
                duration: Duration::ZERO,
                end_hold: Duration::from_secs(3),
            })
            .await,
        Err(DriverError::DeliveryUnknown)
    );
    for wanted in [
        Contact::Down([10, 20]),
        Contact::Down([50, 60]),
        Contact::Down([100, 200]),
        Contact::Up,
    ] {
        let observed = tokio::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .unwrap();
        assert_eq!(observed, Some(wanted));
    }
    driver.touch_up().await.unwrap();
    assert!(
        events.try_recv().is_err(),
        "an already released contact needs no repeat"
    );
}

#[tokio::test]
async fn dropping_the_swipe_future_releases_without_waiting_for_its_deadline() {
    let (mut driver, mut events, _) = fake(DriverAccess::InputEnabled).await;
    driver.capture_rgba().await.unwrap();
    let delivery = Delivery::default();
    {
        let stroke = driver.swipe_with_hold(
            Swipe {
                from: [10, 20],
                to: [100, 200],
                duration: Duration::from_secs(30),
                path: &[],
                end_hold: Duration::ZERO,
            },
            &delivery,
        );
        tokio::pin!(stroke);
        tokio::select! {
            result = &mut stroke => panic!("unexpected gesture result {result:?}"),
            event = events.recv() => assert_eq!(event, Some(Contact::Down([10, 20]))),
        }
    }
    assert!(delivery.is_cancelled());
    let event = tokio::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .unwrap();
    assert_eq!(event, Some(Contact::Up));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn rotated_or_cancelled_input_does_not_cross_the_transport() {
    let (mut driver, mut events, portrait) = fake(DriverAccess::InputEnabled).await;
    driver.capture_rgba().await.unwrap();
    portrait.store(true, Ordering::Release);
    let delivery = Delivery::default();
    assert_eq!(
        driver.tap([0, 0], &delivery).await,
        Err(DriverError::NotSent(InputFailure::Rejected))
    );
    assert!(!delivery.is_sent());
    let next_frame = driver.capture_rgba().await.unwrap();
    assert_eq!(next_frame.source_size(), [720, 1280]);
    let cancelled = Delivery::default();
    cancelled.cancel();
    assert_eq!(
        driver.tap([0, 0], &cancelled).await,
        Err(DriverError::NotSent(InputFailure::Deadline))
    );
    assert!(events.try_recv().is_err());
}
