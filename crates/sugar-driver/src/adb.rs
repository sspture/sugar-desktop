use std::{io::Cursor, net::SocketAddr, path::PathBuf, process::Stdio, time::Duration};

use sugar_vision::{FRAME_BYTES, RgbaFrame};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{Instant, sleep_until},
};

use crate::driver::{
    Delivery, DeviceDriver, DriverError, DriverResult, InputFailure, Operation, Point, Swipe,
};

const RAW_FORMAT: &str = "adb raw screencap header or format";
const PNG_FORMAT: &str = "adb PNG screencap";
const CAPTURE_SIZE: &str = "adb screencap requires 1280×720 or 720×1280";
const MAX_READ_BYTES: u64 = (FRAME_BYTES as u64) * 2;
const SHELL_READY: &str = "__SUGAR_ADB_READY__";
const SHELL_OK: &str = "__SUGAR_ADB_OK__";
const SHELL_FAILED: &str = "__SUGAR_ADB_FAILED__";

/// An ADB connection always addresses one explicit serial. The read-only constructor
/// leaves every input method disabled, even if the serial supports input.
pub struct AdbDriver {
    adb: PathBuf,
    serial: String,
    input_allowed: bool,
    reconnect_loopback: bool,
    ld: Option<crate::LdAdbBinding>,
    verified: bool,
    capture_size: Option<[u32; 2]>,
    active_contact: Option<Point>,
}

impl AdbDriver {
    pub fn new(adb: impl Into<PathBuf>, serial: impl Into<String>) -> DriverResult<Self> {
        Self::bind(adb.into(), serial.into(), true)
    }

    pub fn read_only(adb: impl Into<PathBuf>, serial: impl Into<String>) -> DriverResult<Self> {
        Self::bind(adb.into(), serial.into(), false)
    }

    fn bind(adb: PathBuf, serial: String, input_allowed: bool) -> DriverResult<Self> {
        if adb.as_os_str().is_empty()
            || serial.starts_with('-')
            || serial.is_empty()
            || !serial.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(DriverError::BackendUnavailable(
                "ADB requires an explicit device serial",
            ));
        }
        Ok(Self {
            adb,
            serial,
            input_allowed,
            reconnect_loopback: false,
            ld: None,
            verified: false,
            capture_size: None,
            active_contact: None,
        })
    }

    pub fn serial(&self) -> &str {
        &self.serial
    }

    /// Allow a run to attach its selected local TCP ADB transport on demand.
    /// Regular read-only connections leave this disabled.
    pub fn with_loopback_reconnect(mut self) -> Self {
        self.reconnect_loopback = self
            .serial
            .parse::<SocketAddr>()
            .is_ok_and(|address| address.ip().is_loopback() && address.port() != 0);
        self
    }

    pub(crate) fn with_ld_binding(mut self, binding: crate::LdAdbBinding) -> Self {
        self.ld = Some(binding);
        self
    }

    fn command(&self) -> DriverResult<Command> {
        if let Some(binding) = &self.ld {
            return binding.command();
        }
        let mut command = Command::new(&self.adb);
        command.args(["-s", &self.serial]);
        command.kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        Ok(command)
    }

    async fn read(&self, args: &[&str], limit: u64) -> DriverResult<Vec<u8>> {
        let mut command = self.command()?;
        command.args(args);
        read_stdout(command, limit).await
    }

    /// Explicitly check that the selected serial is a usable attached device.
    pub async fn verify_device(&mut self) -> DriverResult<()> {
        self.verified = false;
        if self.ld.is_some() {
            // A selected LDPlayer transport never reconnects by serial or by port.
            let state = self
                .read(&["get-state"], 128)
                .await
                .map_err(|error| match error {
                    DriverError::Transport("ADB command exited unsuccessfully") => {
                        DriverError::BackendUnavailable("LDPlayer ADB offline")
                    }
                    other => other,
                })?;
            if state.trim_ascii() != b"device" {
                return Err(DriverError::BackendUnavailable("LDPlayer ADB offline"));
            }
            self.verified = true;
            return Ok(());
        }
        if !self.device_online().await {
            if !self.reconnect_loopback {
                return Err(DriverError::BackendUnavailable("ADB serial not online"));
            }
            let mut command = Command::new(&self.adb);
            command.args(["connect", &self.serial]);
            #[cfg(windows)]
            command.creation_flags(0x0800_0000);
            read_stdout(command, 1024).await?;
            if !self.device_online().await {
                return Err(DriverError::BackendUnavailable("ADB serial not online"));
            }
        }
        self.verified = true;
        Ok(())
    }

    async fn device_online(&self) -> bool {
        self.read(&["get-state"], 128)
            .await
            .is_ok_and(|output| std::str::from_utf8(&output).ok().map(str::trim) == Some("device"))
    }

    async fn ensure_device(&mut self) -> DriverResult<()> {
        if !self.verified {
            self.verify_device().await?;
        }
        Ok(())
    }

    async fn grab(&mut self) -> DriverResult<RgbaFrame> {
        self.ensure_device().await?;
        let raw = self
            .read(&["exec-out", "screencap"], MAX_READ_BYTES)
            .await
            .and_then(decode_raw);
        let frame = match raw {
            Ok(frame) => frame,
            Err(_) => match self
                .read(&["exec-out", "screencap", "-p"], MAX_READ_BYTES)
                .await
                .and_then(decode_png)
            {
                Ok(frame) => frame,
                Err(error) => {
                    self.capture_size = None;
                    self.verified = false;
                    return Err(error);
                }
            },
        };
        self.capture_size = Some(frame.source_size());
        Ok(frame)
    }

    async fn package(&mut self) -> DriverResult<Option<String>> {
        self.ensure_device().await?;
        // If an external frame deadline cancels the probe, recheck the transport next time.
        self.verified = false;
        let mut online = false;
        let mut failure = None;
        for (section, limit) in [("displays", 256 * 1024), ("windows", 4 * 1024 * 1024)] {
            match self
                .read(&["shell", "-T", "dumpsys", "window", section], limit)
                .await
            {
                Ok(output) => {
                    online = true;
                    // A resumed activity may be under a system overlay or in transition.
                    // Only a focused window authorizes input. Try the legacy section
                    // if the newer command omitted the field entirely.
                    let package = match window_focus(&output) {
                        WindowFocus::Missing => continue,
                        WindowFocus::Uncertain => None,
                        WindowFocus::Package(package) => Some(package),
                    };
                    self.verified = true;
                    return Ok(package);
                }
                Err(error) => failure = Some(error),
            }
        }
        self.verified = online;
        if online {
            Ok(None)
        } else {
            Err(failure.expect("at least one foreground probe"))
        }
    }

    fn allow_input(&self) -> DriverResult<()> {
        if self.input_allowed {
            Ok(())
        } else {
            Err(DriverError::NotSent(InputFailure::InputDisabled))
        }
    }

    fn require_point(&self, point: Point) -> DriverResult<()> {
        if self
            .capture_size
            .is_some_and(|size| u32::from(point[0]) < size[0] && u32::from(point[1]) < size[1])
        {
            Ok(())
        } else {
            Err(DriverError::NotSent(InputFailure::Rejected))
        }
    }

    async fn input_session(&mut self) -> DriverResult<InputSession> {
        self.ensure_device()
            .await
            .map_err(|_| not_sent("ADB serial not online"))?;
        let mut command = self
            .command()
            .map_err(|_| not_sent("LDPlayer connection changed"))?;
        command.args(["shell", "-T", "sh"]);
        InputSession::launch(command).await
    }

    async fn perform_tap(&mut self, point: Point, delivery: &Delivery) -> DriverResult<()> {
        self.allow_input()?;
        self.require_point(point)?;
        let [x, y] = point;
        let mut session = self.input_session().await?;
        if !delivery.try_mark_sent() {
            return Err(DriverError::NotSent(InputFailure::Deadline));
        }
        self.active_contact = Some(point);
        session
            .action(&format!(
                "sx={x}; sy={y}; held=1; input touchscreen tap {x} {y} && held=0"
            ))
            .await?;
        session.finish().await?;
        self.active_contact = None;
        Ok(())
    }

    async fn perform_back(&mut self, delivery: &Delivery) -> DriverResult<()> {
        self.allow_input()?;
        let mut session = self.input_session().await?;
        if !delivery.try_mark_sent() {
            return Err(DriverError::NotSent(InputFailure::Deadline));
        }
        session.action("input keyevent KEYCODE_BACK").await?;
        session.finish().await
    }

    async fn perform_swipe(&mut self, gesture: Swipe<'_>, delivery: &Delivery) -> DriverResult<()> {
        self.allow_input()?;
        let points = waypoints(gesture)?;
        for &point in &points {
            self.require_point(point)?;
        }

        let mut session = self.input_session().await?;
        if !delivery.try_mark_sent() {
            return Err(DriverError::NotSent(InputFailure::Deadline));
        }
        let [x, y] = gesture.from;
        self.active_contact = Some(gesture.from);
        if points.len() == 2 && gesture.end_hold.is_zero() {
            let [end_x, end_y] = gesture.to;
            let duration = gesture.duration.as_millis();
            session
                .action(&format!(
                    "sx={end_x}; sy={end_y}; held=1; input touchscreen swipe {x} {y} {end_x} {end_y} {duration} && held=0"
                ))
                .await?;
        } else {
            session
                .action(&format!(
                    "sx={x}; sy={y}; held=1; input touchscreen motionevent DOWN {x} {y}"
                ))
                .await?;
            let started = Instant::now();
            let duration = gesture.duration.as_millis() as u64;
            let legs = (points.len() - 1) as u64;
            for (index, &point) in points.iter().enumerate().skip(1) {
                sleep_until(started + Duration::from_millis(duration * index as u64 / legs)).await;
                self.active_contact = Some(point);
                let [x, y] = point;
                session
                    .action(&format!(
                        "sx={x}; sy={y}; input touchscreen motionevent MOVE {x} {y}"
                    ))
                    .await?;
            }
            sleep_until(Instant::now() + gesture.end_hold).await;
            session
                .action("input touchscreen motionevent UP $sx $sy && held=0")
                .await?;
        }
        session.finish().await?;
        self.active_contact = None;
        Ok(())
    }

    async fn release(&mut self, delivery: &Delivery) -> DriverResult<()> {
        self.allow_input()?;
        let Some([x, y]) = self.active_contact else {
            return Ok(());
        };
        let mut session = self.input_session().await?;
        if !delivery.try_mark_sent() {
            return Err(DriverError::NotSent(InputFailure::Deadline));
        }
        session
            .action(&format!("input touchscreen motionevent UP {x} {y}"))
            .await?;
        session.finish().await?;
        self.active_contact = None;
        Ok(())
    }
}

impl DeviceDriver for AdbDriver {
    fn capture_rgba(&mut self) -> Operation<'_, RgbaFrame> {
        Box::pin(self.grab())
    }

    fn tap<'a>(&'a mut self, point: Point, delivery: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(self.perform_tap(point, delivery))
    }

    fn swipe_with_hold<'a>(
        &'a mut self,
        gesture: Swipe<'a>,
        delivery: &'a Delivery,
    ) -> Operation<'a, ()> {
        Box::pin(self.perform_swipe(gesture, delivery))
    }

    fn touch_up<'a>(&'a mut self, delivery: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(self.release(delivery))
    }

    fn back<'a>(&'a mut self, delivery: &'a Delivery) -> Operation<'a, ()> {
        Box::pin(self.perform_back(delivery))
    }

    fn foreground_package(&mut self) -> Operation<'_, Option<String>> {
        Box::pin(self.package())
    }
}

fn not_sent(label: &'static str) -> DriverError {
    DriverError::NotSent(InputFailure::BackendUnavailable(label))
}

/// One session belongs to one operation. Dropping it closes the pipe and kills adb
/// immediately. The guest shell release trap and an explicit driver release both
/// address an input interrupted after the delivery boundary.
struct InputSession {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl InputSession {
    async fn launch(mut command: Command) -> DriverResult<Self> {
        command
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().map_err(|_| not_sent("ADB shell spawn"))?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| not_sent("ADB shell stdin"))?;
        let output = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| not_sent("ADB shell stdout"))?,
        );
        let mut session = Self {
            child,
            input,
            output,
        };
        let setup = concat!(
            "held=0; sx=0; sy=0; cleanup() { ",
            "if [ \"$held\" = 1 ]; then input touchscreen motionevent UP \"$sx\" \"$sy\"; held=0; fi; ",
            "}; trap 'cleanup' EXIT; trap 'exit 1' HUP INT TERM; ",
            "printf '__SUGAR_ADB_READY__\\n'\n"
        );
        session
            .write(setup)
            .await
            .map_err(|_| not_sent("ADB shell handshake write"))?;
        if session
            .response()
            .await
            .ok()
            .is_none_or(|line| line.trim_end() != SHELL_READY)
        {
            return Err(not_sent("ADB shell handshake"));
        }
        Ok(session)
    }

    async fn write(&mut self, command: &str) -> std::io::Result<()> {
        self.input.write_all(command.as_bytes()).await?;
        self.input.flush().await
    }

    async fn response(&mut self) -> std::io::Result<String> {
        let mut line = String::new();
        (&mut self.output).take(4096).read_line(&mut line).await?;
        Ok(line)
    }

    async fn action(&mut self, command: &str) -> DriverResult<()> {
        let line = format!(
            "if {command}; then printf '{SHELL_OK}\\n'; else printf '{SHELL_FAILED}\\n'; fi\n"
        );
        self.write(&line)
            .await
            .map_err(|_| DriverError::DeliveryUnknown)?;
        match self.response().await {
            Ok(line) if line.trim_end() == SHELL_OK => Ok(()),
            _ => Err(DriverError::DeliveryUnknown),
        }
    }

    async fn finish(mut self) -> DriverResult<()> {
        drop(self.input);
        match self.child.wait().await {
            Ok(status) if status.success() => Ok(()),
            _ => Err(DriverError::DeliveryUnknown),
        }
    }
}

pub(crate) async fn read_stdout(mut command: Command, limit: u64) -> DriverResult<Vec<u8>> {
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|_| DriverError::Transport("ADB process spawn"))?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .ok_or(DriverError::Transport("ADB process stdout"))?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| DriverError::Transport("ADB stdout read"))?;
    if bytes.len() as u64 > limit {
        return Err(DriverError::Transport("ADB stdout exceeded limit"));
    }
    let status = child
        .wait()
        .await
        .map_err(|_| DriverError::Transport("ADB process wait"))?;
    if status.success() {
        Ok(bytes)
    } else {
        Err(DriverError::Transport("ADB command exited unsuccessfully"))
    }
}

fn waypoints(gesture: Swipe<'_>) -> DriverResult<Vec<Point>> {
    if !(1..=10_000).contains(&gesture.duration.as_millis())
        || gesture.end_hold > Duration::from_secs(1)
        || gesture.path.len() > 512
    {
        return Err(DriverError::NotSent(InputFailure::Rejected));
    }
    let mut points = Vec::with_capacity(gesture.path.len() + 2);
    points.push(gesture.from);
    points.extend_from_slice(gesture.path);
    points.push(gesture.to);
    points.dedup();
    if points.len() == 1 {
        points.push(gesture.to);
    }
    Ok(points)
}

fn require_size(width: u32, height: u32) -> DriverResult<()> {
    if matches!((width, height), (1280, 720) | (720, 1280)) {
        Ok(())
    } else {
        Err(DriverError::InvalidFrame(CAPTURE_SIZE))
    }
}

fn decode_raw(mut raw: Vec<u8>) -> DriverResult<RgbaFrame> {
    let header = raw
        .first_chunk::<12>()
        .ok_or(DriverError::InvalidFrame(RAW_FORMAT))?;
    let field =
        |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().expect("fixed header"));
    let (width, height, format) = (field(0), field(4), field(8));
    require_size(width, height)?;
    let bytes_per_pixel = match format {
        1 | 2 | 5 => 4,
        3 => 3,
        4 => 2,
        _ => return Err(DriverError::InvalidFrame(RAW_FORMAT)),
    };
    let payload = width as usize * height as usize * bytes_per_pixel;
    let offset = raw
        .len()
        .checked_sub(payload)
        .filter(|offset| matches!(offset, 12 | 16))
        .ok_or(DriverError::InvalidFrame(RAW_FORMAT))?;
    raw.drain(..offset);
    let rgba = match format {
        1 => raw,
        2 => {
            for pixel in raw.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
            raw
        }
        3 => raw
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
            .collect(),
        4 => raw
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|word| {
                let value = u16::from_le_bytes([word[0], word[1]]);
                let expand_5 = |channel: u16| ((channel << 3) | (channel >> 2)) as u8;
                let expand_6 = |channel: u16| ((channel << 2) | (channel >> 4)) as u8;
                [
                    expand_5(value >> 11),
                    expand_6((value >> 5) & 63),
                    expand_5(value & 31),
                    255,
                ]
            })
            .collect(),
        5 => {
            for pixel in raw.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            raw
        }
        _ => unreachable!("format checked"),
    };
    RgbaFrame::from_capture(rgba, width, height).map_err(|_| DriverError::InvalidFrame(RAW_FORMAT))
}

fn decode_png(encoded: Vec<u8>) -> DriverResult<RgbaFrame> {
    let png = |bytes| image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let (width, height) = png(encoded.as_slice())
        .into_dimensions()
        .map_err(|_| DriverError::InvalidFrame(PNG_FORMAT))?;
    require_size(width, height)?;
    let decoded = png(encoded.as_slice())
        .decode()
        .map_err(|_| DriverError::InvalidFrame(PNG_FORMAT))?;
    RgbaFrame::from_capture(decoded.into_rgba8().into_raw(), width, height)
        .map_err(|_| DriverError::InvalidFrame(PNG_FORMAT))
}

#[derive(Debug, PartialEq, Eq)]
enum WindowFocus {
    Missing,
    Uncertain,
    Package(String),
}

fn window_focus(output: &[u8]) -> WindowFocus {
    let text = String::from_utf8_lossy(output);
    let reports = text.lines().filter_map(|line| {
        let (name, value) = line.trim_start().split_once([':', '='])?;
        (name.trim_end() == "mCurrentFocus").then_some(value)
    });
    let mut focused = None;
    for report in reports {
        let package = report.split_whitespace().find_map(|token| {
            let (package, class) = token.split_once('/')?;
            (!class.is_empty()
                && package.split('.').all(|part| {
                    let mut bytes = part.bytes();
                    bytes
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
                        && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
                }))
            .then_some(package)
        });
        let Some(package) = package else {
            return WindowFocus::Uncertain;
        };
        if focused
            .replace(package)
            .is_some_and(|previous| previous != package)
        {
            return WindowFocus::Uncertain;
        }
    }
    focused.map_or(WindowFocus::Missing, |package| {
        WindowFocus::Package(package.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::TimedDriver;
    use image::ImageEncoder;

    #[test]
    fn reconnect_is_opt_in_for_explicit_loopback_serials() {
        for (serial, allowed) in [
            ("127.0.0.1:16384", true),
            ("[::1]:5555", true),
            ("127.0.0.1:0", false),
            ("192.168.1.2:5555", false),
            ("emulator-5554", false),
        ] {
            let driver = AdbDriver::read_only("adb", serial).unwrap();
            assert!(!driver.reconnect_loopback);
            assert_eq!(driver.with_loopback_reconnect().reconnect_loopback, allowed);
        }
    }

    fn raw_fixture(width: u32, height: u32, format: u32, newer: bool, pixels: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for field in [width, height, format] {
            bytes.extend_from_slice(&field.to_le_bytes());
        }
        if newer {
            bytes.extend_from_slice(&0x881_0000u32.to_le_bytes()); // dataspace
        }
        for _ in 0..width * height {
            bytes.extend_from_slice(pixels);
        }
        bytes
    }

    #[test]
    fn raw_capture_parses_both_headers_orientation_and_channel_order() {
        for (width, height) in [(1280, 720), (720, 1280)] {
            for has_dataspace in [false, true] {
                for (format, pixel, rgba) in [
                    (1, &[12, 32, 132, 215][..], [12, 32, 132, 215]),
                    (2, &[12, 32, 132, 0][..], [12, 32, 132, 255]),
                    (3, &[12, 32, 132][..], [12, 32, 132, 255]),
                    (4, &[0, 248][..], [255, 0, 0, 255]),
                    (5, &[132, 32, 12, 215][..], [12, 32, 132, 215]),
                ] {
                    let mut bytes = raw_fixture(width, height, format, has_dataspace, pixel);
                    let top_left = if has_dataspace { 16 } else { 12 };
                    bytes[top_left + pixel.len()] ^= 0xff;
                    let output = decode_raw(bytes).unwrap();
                    assert_eq!(output.source_size(), [width, height]);
                    assert_eq!(output.bytes()[..4], rgba);
                    assert_eq!(output.bytes()[FRAME_BYTES - 4..], rgba);
                    assert_ne!(output.bytes()[4..8], rgba);
                }
            }
        }
        assert!(matches!(
            decode_raw(vec![0; 11]),
            Err(DriverError::InvalidFrame(RAW_FORMAT))
        ));
        assert!(matches!(
            decode_raw(raw_fixture(8, 6, 1, false, &[0; 4])),
            Err(DriverError::InvalidFrame(CAPTURE_SIZE))
        ));
        assert!(matches!(
            decode_raw(raw_fixture(1280, 720, 9, true, &[0; 4])),
            Err(DriverError::InvalidFrame(RAW_FORMAT))
        ));
        let mut bytes = raw_fixture(1280, 720, 1, false, &[0; 4]);
        bytes.pop();
        assert!(matches!(
            decode_raw(bytes),
            Err(DriverError::InvalidFrame(RAW_FORMAT))
        ));
    }

    #[test]
    fn png_fallback_preserves_rows_and_rejects_wrong_size() {
        let encoded = |width, height| {
            let mut bytes = Vec::new();
            let mut pixels = vec![0; width as usize * height as usize * 4];
            pixels[0..4].copy_from_slice(&[61, 10, 190, 255]);
            image::codecs::png::PngEncoder::new(&mut bytes)
                .write_image(&pixels, width, height, image::ExtendedColorType::Rgba8)
                .unwrap();
            bytes
        };
        let frame = decode_png(encoded(720, 1280)).unwrap();
        assert_eq!(frame.source_size(), [720, 1280]);
        assert_eq!(&frame.bytes()[..4], &[61, 10, 190, 255]);
        assert_eq!(&frame.bytes()[4..8], &[0; 4]);
        assert!(matches!(
            decode_png(encoded(7, 512)),
            Err(DriverError::InvalidFrame(CAPTURE_SIZE))
        ));
    }

    #[test]
    fn foreground_requires_a_focused_window_not_a_resumed_activity() {
        assert_eq!(
            window_focus(b"mResumedActivity: ActivityRecord{123 u0 com.old/.Old t3}\n topResumedActivity=ActivityRecord{234 u0 com.tencent.czn/.Current t2}\n"),
            WindowFocus::Missing,
        );
        assert_eq!(
            window_focus(b"mCurrentFocus=Window{12 u0 com.other/.Current}\n topResumedActivity=ActivityRecord{234 u0 com.tencent.czn/.Old t2}\n"),
            WindowFocus::Package("com.other".into()),
        );
        assert_eq!(
            window_focus(b"mCurrentFocus=Window{21 u0 com.active/com.active.Scene}\n"),
            WindowFocus::Package("com.active".into())
        );
        assert_eq!(
            window_focus(
                b"mCurrentFocus=null\nmFocusedApp=ActivityRecord{a u0 com.tencent.czn/.Main}"
            ),
            WindowFocus::Uncertain
        );
        assert_eq!(
            window_focus(b"mCurrentFocus=Window{a u0 NotificationShade}\nmFocusedApp=ActivityRecord{a u0 com.tencent.czn/.Main}"),
            WindowFocus::Uncertain
        );
    }

    #[test]
    fn lightweight_display_probe_tolerates_non_utf8_noise_but_not_invalid_or_ambiguous_packages() {
        assert_eq!(
            window_focus(
                b"title=\xff\n mCurrentFocus=Window{ab u0 com.tencent.czn/.Main title=\xfe}\n"
            ),
            WindowFocus::Package("com.tencent.czn".into())
        );
        assert_eq!(
            window_focus(b" mCurrentFocus=Window{ab u0 com.tencent.\xffczn/.Main}"),
            WindowFocus::Uncertain
        );
        assert_eq!(window_focus(b"mCurrentFocus=Window{a u0 com.tencent.czn/.Main}\nmCurrentFocus=Window{b u0 another.app/.Other}"), WindowFocus::Uncertain);
    }

    #[test]
    fn path_preserves_interior_waypoints_and_validates_timing() {
        let base = Swipe {
            from: [8, 34],
            to: [150, 50],
            duration: Duration::from_millis(500),
            path: &[[8, 34], [50, 65], [150, 50]],
            end_hold: Duration::from_millis(100),
        };
        assert_eq!(waypoints(base).unwrap(), [[8, 34], [50, 65], [150, 50]]);
        assert_eq!(
            waypoints(Swipe {
                path: &[[50, 65]],
                ..base
            })
            .unwrap(),
            [[8, 34], [50, 65], [150, 50]]
        );
        assert_eq!(
            waypoints(Swipe {
                end_hold: Duration::from_secs(2),
                ..base
            }),
            Err(DriverError::NotSent(InputFailure::Rejected))
        );
    }

    #[tokio::test]
    async fn failed_foreground_probe_requires_the_next_probe_to_verify_connection() {
        let mut driver = AdbDriver::new("fixture-adb-does-not-exist.exe", "127.0.0.1:5555")
            .unwrap()
            .with_loopback_reconnect();
        driver.verified = true;
        assert!(matches!(
            driver.package().await,
            Err(DriverError::Transport(_))
        ));
        assert!(!driver.verified);
        assert!(matches!(
            driver.package().await,
            Err(DriverError::Transport(_))
        ));
        assert!(!driver.verified);
    }

    #[tokio::test]
    async fn read_only_rejects_touch_before_opening_even_a_missing_adb() {
        for serial in ["", " ", "-e", "serial1 serial2"] {
            assert!(matches!(
                AdbDriver::read_only("nonexistent-adb", serial),
                Err(DriverError::BackendUnavailable(_))
            ));
        }
        let mut driver = TimedDriver::new(
            AdbDriver::read_only("nonexistent-adb", "[::1]:5555").unwrap(),
            Duration::from_millis(250),
        );
        assert_eq!(
            driver.tap([0, 0]).await,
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
        assert_eq!(
            driver
                .swipe_with_hold(Swipe {
                    from: [9, 10],
                    to: [20, 10],
                    duration: Duration::from_millis(100),
                    path: &[],
                    end_hold: Duration::ZERO,
                })
                .await,
            Err(DriverError::NotSent(InputFailure::InputDisabled))
        );
    }

    // A fixture subprocess echoes known sentinels. It never executes the received text.
    #[cfg(windows)]
    fn fake_shell(script: &str) -> Command {
        let mut command = Command::new("powershell.exe");
        command.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ]);
        command.creation_flags(0x0800_0000);
        command
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn mock_subprocess_separates_handshake_failure_from_unconfirmed_action() {
        let before = fake_shell("exit 9");
        assert!(matches!(
            InputSession::launch(before).await,
            Err(DriverError::NotSent(_))
        ));
        let source = "[void][Console]::ReadLine(); [Console]::WriteLine('__SUGAR_ADB_READY__'); [void][Console]::ReadLine(); ";
        let after = fake_shell(&format!("{source} exit 9"));
        let mut session = InputSession::launch(after).await.unwrap();
        assert_eq!(
            session.action("fixture-command").await,
            Err(DriverError::DeliveryUnknown)
        );
        let good = fake_shell(&format!(
            "{source} [Console]::WriteLine('__SUGAR_ADB_OK__'); [void][Console]::ReadLine()"
        ));
        let mut session = InputSession::launch(good).await.unwrap();
        session.action("fixture-command").await.unwrap();
        session.finish().await.unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn dropping_timed_out_subprocess_releases_local_pipe() {
        let mut session = InputSession::launch(fake_shell(
            "[void][Console]::ReadLine(); [Console]::WriteLine('__SUGAR_ADB_READY__'); [void][Console]::ReadLine(); Start-Sleep -Seconds 60",
        )).await.unwrap();
        let pid = session.child.id().unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(25), session.action("fixture-command"))
                .await
                .is_err()
        );
        drop(session);
        fn running_script(id: u32) -> Command {
            fake_shell(&format!(
                "if (Get-Process -Id {id} -ErrorAction SilentlyContinue) {{ exit 1 }}"
            ))
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            while read_stdout(running_script(pid), 16).await.is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
}
