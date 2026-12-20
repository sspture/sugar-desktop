mod discovery;
#[cfg(windows)]
mod ffi;

pub use discovery::{InstanceInfo, MuMuInstallation, MuMuSource};

use std::{
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use sugar_vision::{FRAME_BYTES, RgbaFrame};
use tokio::sync::{mpsc, oneshot};

use crate::{
    AdbDriver, Delivery, DeviceDriver, DriverAccess, DriverError, DriverResult, InputFailure,
    Operation, Point, Swipe,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MuMuChannels {
    Rgba,
    Bgra,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MuMuOrigin {
    TopDown,
    BottomUp,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MuMuCaptureFormat {
    pub channels: MuMuChannels,
    pub origin: MuMuOrigin,
}

impl Default for MuMuCaptureFormat {
    fn default() -> Self {
        // The shipped NemuIpc ABI returns RGBA rows in bottom-up order.
        Self {
            channels: MuMuChannels::Rgba,
            origin: MuMuOrigin::BottomUp,
        }
    }
}

pub struct MuMuIpcDriver {
    requests: mpsc::Sender<Request>,
    access: DriverAccess,
    serial: Option<String>,
    foreground: Option<AdbDriver>,
}

impl MuMuIpcDriver {
    pub async fn connect(
        installation: &MuMuInstallation,
        instance: &InstanceInfo,
        access: DriverAccess,
        timeout: Duration,
    ) -> DriverResult<Self> {
        Self::connect_with_format(
            installation,
            instance,
            access,
            timeout,
            MuMuCaptureFormat::default(),
        )
        .await
    }

    pub async fn connect_with_format(
        installation: &MuMuInstallation,
        instance: &InstanceInfo,
        access: DriverAccess,
        timeout: Duration,
        format: MuMuCaptureFormat,
    ) -> DriverResult<Self> {
        #[cfg(windows)]
        {
            if !instance.running {
                return Err(DriverError::BackendUnavailable(
                    "MuMu instance is not running",
                ));
            }
            let library = installation.library(&instance.android_version)?;
            let root = installation.root().to_owned();
            let id = instance.id;
            let (requests, ready) = start_worker(format, move || {
                ffi::NativeBackend::connect(
                    &library,
                    &root,
                    id,
                    access == DriverAccess::InputEnabled,
                )
            })?;
            tokio::time::timeout(timeout, ready)
                .await
                .map_err(|_| DriverError::DeadlineExceeded)?
                .map_err(|_| DriverError::Transport("MuMu worker stopped while connecting"))??;
            Ok(Self {
                requests,
                access,
                serial: instance.adb_serial(),
                foreground: None,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (installation, instance, access, timeout, format);
            Err(DriverError::BackendUnavailable("MuMu IPC requires Windows"))
        }
    }

    pub fn with_foreground_adb(self, adb_path: impl Into<PathBuf>) -> DriverResult<Self> {
        self.bind_adb(adb_path.into(), false)
    }

    pub fn with_adb(self, adb_path: impl Into<PathBuf>) -> DriverResult<Self> {
        let input_enabled = self.access == DriverAccess::InputEnabled;
        self.bind_adb(adb_path.into(), input_enabled)
    }

    fn bind_adb(mut self, adb_path: PathBuf, input_enabled: bool) -> DriverResult<Self> {
        let serial = self.serial.clone().ok_or(DriverError::BackendUnavailable(
            "MuMu instance has no verified ADB endpoint",
        ))?;
        self.foreground = Some(if input_enabled {
            AdbDriver::new(adb_path, serial)?.with_loopback_reconnect()
        } else {
            AdbDriver::read_only(adb_path, serial)?
        });
        Ok(self)
    }

    async fn input(&self, input: Input, delivery: &Delivery) -> DriverResult<()> {
        if self.access == DriverAccess::ReadOnly {
            return Err(DriverError::NotSent(InputFailure::InputDisabled));
        }
        let (reply, result) = oneshot::channel();
        let mut guard = PendingInput(Some(delivery.clone()));
        self.requests
            .send(Request::Input {
                input,
                delivery: delivery.clone(),
                reply,
            })
            .await
            .map_err(|_| DriverError::NotSent(InputFailure::BackendUnavailable("MuMu worker")))?;
        let response = result.await.map_err(|_| delivery.cancel())?;
        guard.0 = None;
        response
    }
}

impl DeviceDriver for MuMuIpcDriver {
    const IPC_TOUCH: bool = true;

    fn capture_rgba(&mut self) -> Operation<'_, RgbaFrame> {
        Box::pin(async {
            let (reply, result) = oneshot::channel();
            self.requests
                .send(Request::Capture(reply))
                .await
                .map_err(|_| DriverError::Transport("MuMu capture worker stopped"))?;
            result
                .await
                .map_err(|_| DriverError::Transport("MuMu capture worker stopped"))?
        })
    }

    fn tap<'a>(&'a mut self, point: Point, delivery: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(self.input(Input::Tap(point), delivery))
    }

    fn swipe_with_hold<'a>(
        &'a mut self,
        gesture: Swipe<'a>,
        delivery: &'a Delivery,
    ) -> Operation<'a, ()> {
        Box::pin(async move {
            self.input(
                Input::Swipe {
                    from: gesture.from,
                    to: gesture.to,
                    duration: gesture.duration,
                    path: gesture.path.to_vec(),
                    end_hold: gesture.end_hold,
                },
                delivery,
            )
            .await
        })
    }

    fn touch_up<'a>(&'a mut self, delivery: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(self.input(Input::Release, delivery))
    }

    fn back<'a>(&'a mut self, delivery: &'a Delivery) -> Operation<'a, ()> {
        if self.access == DriverAccess::ReadOnly {
            return Box::pin(async { Err(DriverError::NotSent(InputFailure::InputDisabled)) });
        }
        match self.foreground.as_mut() {
            Some(adb) => adb.back(delivery),
            None => Box::pin(async {
                Err(DriverError::NotSent(InputFailure::BackendUnavailable(
                    "MuMu back requires a bound ADB transport",
                )))
            }),
        }
    }

    fn foreground_package(&mut self) -> Operation<'_, Option<String>> {
        match self.foreground.as_mut() {
            Some(adb) => adb.foreground_package(),
            None => Box::pin(async {
                Err(DriverError::BackendUnavailable(
                    "MuMu foreground requires a bound ADB transport",
                ))
            }),
        }
    }
}

struct PendingInput(Option<Delivery>);

impl Drop for PendingInput {
    fn drop(&mut self) {
        if let Some(delivery) = self.0.take() {
            delivery.cancel();
        }
    }
}

enum Request {
    Capture(oneshot::Sender<DriverResult<RgbaFrame>>),
    Input {
        input: Input,
        delivery: Delivery,
        reply: oneshot::Sender<DriverResult<()>>,
    },
}

enum Input {
    Tap(Point),
    Swipe {
        from: Point,
        to: Point,
        duration: Duration,
        path: Vec<Point>,
        end_hold: Duration,
    },
    Release,
}

trait Backend {
    fn dimensions(&mut self) -> DriverResult<[u32; 2]>;
    fn capture(&mut self, dimensions: [u32; 2], pixels: &mut [u8]) -> DriverResult<()>;
    fn down(&mut self, point: [i32; 2]) -> bool;
    fn up(&mut self) -> bool;
}

fn start_worker<B: Backend + 'static>(
    format: MuMuCaptureFormat,
    open: impl FnOnce() -> DriverResult<B> + Send + 'static,
) -> DriverResult<(mpsc::Sender<Request>, oneshot::Receiver<DriverResult<()>>)> {
    let (send, mut requests) = mpsc::channel(1);
    let (ready_tx, ready) = oneshot::channel();
    thread::Builder::new()
        .name("sugar-mumu-ipc".into())
        .spawn(move || {
            let worker = open().and_then(|mut backend| {
                checked_dimensions(backend.dimensions()?)?;
                Ok(Worker {
                    backend,
                    format,
                    last_capture: None,
                    touch_may_be_down: false,
                })
            });
            let mut worker = match worker {
                Ok(worker) => worker,
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            if ready_tx.send(Ok(())).is_err() {
                return;
            }
            while let Some(request) = requests.blocking_recv() {
                match request {
                    Request::Capture(reply) if !reply.is_closed() => {
                        let _ = reply.send(worker.capture());
                    }
                    Request::Capture(_) => {}
                    Request::Input {
                        input,
                        delivery,
                        reply,
                    } => {
                        if reply.is_closed() {
                            // A dropped release request may still be the sole owner of cleanup.
                            if matches!(input, Input::Release) {
                                worker.release();
                            }
                            continue;
                        }
                        let _ = reply.send(worker.input(input, &delivery));
                    }
                }
            }
            worker.release();
        })
        .map_err(|_| DriverError::BackendUnavailable("MuMu IPC worker thread"))?;
    Ok((send, ready))
}

struct Worker<B> {
    backend: B,
    format: MuMuCaptureFormat,
    last_capture: Option<[u32; 2]>,
    touch_may_be_down: bool,
}

impl<B: Backend> Worker<B> {
    fn capture(&mut self) -> DriverResult<RgbaFrame> {
        self.last_capture = None;
        let size = checked_dimensions(self.backend.dimensions()?)?;
        let mut buffer = vec![0; FRAME_BYTES];
        self.backend.capture(size, &mut buffer)?;
        normalize_pixels(&mut buffer, size[0] as usize, self.format);
        let frame = RgbaFrame::from_capture(buffer, size[0], size[1])
            .map_err(|_| DriverError::InvalidFrame("MuMu RGBA frame"))?;
        self.last_capture = Some(size);
        Ok(frame)
    }

    fn input(&mut self, input: Input, delivery: &Delivery) -> DriverResult<()> {
        if matches!(input, Input::Release) {
            if !self.touch_may_be_down {
                return Ok(());
            }
            // Release remains required if its waiter times out.
            delivery.mark_sent();
            return self
                .release()
                .then_some(())
                .ok_or(DriverError::DeliveryUnknown);
        }
        if self.touch_may_be_down {
            // A previous up is unverified. Avoid a second contact and service its cleanup.
            self.release();
            return Err(DriverError::NotSent(InputFailure::Rejected));
        }
        let actual = self
            .backend
            .dimensions()
            .and_then(checked_dimensions)
            .map_err(|_| DriverError::NotSent(InputFailure::Rejected))?;
        if self.last_capture != Some(actual) {
            return Err(DriverError::NotSent(InputFailure::Rejected));
        }
        let (points, duration, hold) = match input {
            Input::Tap(point) => (vec![point], Duration::ZERO, Duration::from_millis(55)),
            Input::Swipe {
                from,
                to,
                duration,
                mut path,
                end_hold,
            } => {
                path.insert(0, from);
                path.push(to);
                path.dedup();
                (path, duration, end_hold)
            }
            Input::Release => unreachable!("handled release"),
        };
        if points
            .iter()
            .any(|&[x, y]| u32::from(x) >= actual[0] || u32::from(y) >= actual[1])
            || Instant::now()
                .checked_add(duration.saturating_add(hold))
                .is_none()
        {
            return Err(DriverError::NotSent(InputFailure::Rejected));
        }
        let finished = self.down(points[0], delivery)
            && self.move_path(&points, duration, delivery)
            && wait_until(Instant::now() + hold, delivery);
        let released = self.release();
        if !finished || !released || delivery.is_cancelled() {
            if delivery.is_sent() {
                return Err(DriverError::DeliveryUnknown);
            }
            return Err(DriverError::NotSent(InputFailure::Deadline));
        }
        Ok(())
    }

    fn down(&mut self, point: Point, delivery: &Delivery) -> bool {
        if !delivery.try_mark_sent() {
            return false;
        }
        self.touch_may_be_down = true;
        // The touch API uses top-left physical coordinates even though capture rows are bottom-up.
        self.backend.down(point.map(i32::from))
    }

    fn move_path(&mut self, points: &[Point], duration: Duration, delivery: &Delivery) -> bool {
        let start = Instant::now();
        let lengths: Vec<_> = points
            .windows(2)
            .map(|pair| {
                let [[x0, y0], [x1, y1]] = [pair[0], pair[1]].map(|point| point.map(f64::from));
                (x1 - x0).hypot(y1 - y0)
            })
            .collect();
        let total = lengths.iter().sum::<f64>();
        if total == 0.0 {
            return wait_until(start + duration, delivery);
        }
        let mut distance = 0.0;
        let mut segment_start = start;
        for (pair, length) in points.windows(2).zip(lengths) {
            distance += length;
            let target = start + duration.mul_f64((distance / total).min(1.0));
            let span = target.duration_since(segment_start);
            let mut tick = segment_start + Duration::from_millis(12);
            while tick < target {
                if !wait_until(tick, delivery) {
                    return false;
                }
                let t = tick.duration_since(segment_start).as_secs_f64() / span.as_secs_f64();
                let point = std::array::from_fn(|index| {
                    let origin = f64::from(pair[0][index]);
                    (origin + (f64::from(pair[1][index]) - origin) * t).round() as u16
                });
                if !self.down(point, delivery) {
                    return false;
                }
                tick += Duration::from_millis(12);
            }
            if !wait_until(target, delivery) || !self.down(pair[1], delivery) {
                return false;
            }
            segment_start = target;
        }
        true
    }

    fn release(&mut self) -> bool {
        if self.touch_may_be_down && self.backend.up() {
            self.touch_may_be_down = false;
        }
        !self.touch_may_be_down
    }
}

fn wait_until(target: Instant, delivery: &Delivery) -> bool {
    while !delivery.is_cancelled() {
        let left = target.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        thread::sleep(left.min(Duration::from_millis(4)));
    }
    false
}

fn checked_dimensions([width, height]: [u32; 2]) -> DriverResult<[u32; 2]> {
    if matches!((width, height), (1280, 720) | (720, 1280)) {
        Ok([width, height])
    } else {
        Err(DriverError::InvalidFrame("unsupported MuMu resolution"))
    }
}

fn normalize_pixels(pixels: &mut [u8], width: usize, format: MuMuCaptureFormat) {
    let row = width * 4;
    if format.origin == MuMuOrigin::BottomUp {
        let height = pixels.len() / row;
        for top in 0..height / 2 {
            let (head, tail) = pixels.split_at_mut((height - 1 - top) * row);
            head[top * row..(top + 1) * row].swap_with_slice(&mut tail[..row]);
        }
    }
    if format.channels == MuMuChannels::Bgra {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
}

#[cfg(test)]
mod tests;
