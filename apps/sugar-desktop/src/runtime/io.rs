use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ColorType, ImageEncoder, ImageResult, codecs::png::PngEncoder, imageops};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sugar_runner::TimingEvent;
use sugar_vision::RgbaFrame;
use tokio::sync::{broadcast, mpsc};

use super::incidents::{Evidence, Store};
use super::model::{RuntimeEvent, RuntimeSnapshot, epoch_us};
use crate::platform::PlatformStore;

static SNAPSHOT_INDEX: AtomicU64 = AtomicU64::new(0);
const PERF_LOG_MAX_BYTES: u64 = 16 * 1024 * 1024;

enum LogEntry {
    Runtime(RuntimeEvent),
    Timing(Box<TimingEvent>),
}

struct IncidentJob {
    evidence: Evidence,
    time: u64,
    timeline: serde_json::Value,
    session_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub sequence: u64,
    pub width: u32,
    pub height: u32,
    pub data_url: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SavedDiagnostic {
    pub image: PathBuf,
    pub diagnosis: PathBuf,
    pub stale: bool,
    pub frame_age_ms: Option<u64>,
}

#[derive(Clone)]
pub(super) struct EventSink {
    broadcast: broadcast::Sender<RuntimeEvent>,
    archive: mpsc::Sender<LogEntry>,
    incidents: Option<mpsc::Sender<IncidentJob>>,
    session_id: Option<String>,
}

impl EventSink {
    pub fn new(directory: PathBuf) -> Self {
        let (broadcast, _) = broadcast::channel(256);
        let (archive, receiver) = mpsc::channel(4096);
        let diagnostic = broadcast.clone();
        if let Err(error) = thread::Builder::new()
            .name("sugar-desktop-log".into())
            .spawn(move || archive_events(&directory, receiver, diagnostic))
        {
            let _ = broadcast.send(RuntimeEvent::new(
                "error",
                format!("无法启动日志写入线程 {error}"),
                serde_json::Value::Null,
            ));
        }
        Self {
            broadcast,
            archive,
            incidents: None,
            session_id: None,
        }
    }

    pub fn for_session(mut self, id: String) -> Self {
        self.session_id = Some(id);
        self
    }

    pub fn stamp(&self, mut event: RuntimeEvent) -> RuntimeEvent {
        if event.session_id.is_none() {
            event.session_id.clone_from(&self.session_id);
        }
        event
    }

    pub fn with_incidents(mut self, platform: Arc<PlatformStore>) -> Self {
        let (sender, mut receiver) = mpsc::channel::<IncidentJob>(8);
        let events = self.clone();
        match thread::Builder::new()
            .name("sugar-desktop-diagnostics".into())
            .spawn(move || {
                while let Some(job) = receiver.blocking_recv() {
                    let result = platform.preferences().and_then(|prefs| {
                        job.evidence
                            .archive(&Store::new(prefs.diagnostic_path()), job.time, job.timeline)
                            .map_err(|error| format!("{error:#}"))
                    });
                    let mut event = match result {
                        Ok(record) => RuntimeEvent::new(
                            "diagnostic",
                            if record.count == 1 {
                                format!("已自动留证 · {}", record.title)
                            } else {
                                format!("{} · 已出现 {} 次", record.title, record.count)
                            },
                            json!({"incidentId": record.id, "count": record.count}),
                        ),
                        Err(error) => RuntimeEvent::new(
                            "error",
                            format!("自动诊断保存失败 {error}"),
                            json!({"stage": "incidentArchive"}),
                        ),
                    };
                    event.session_id = job.session_id;
                    events.emit(event);
                }
            }) {
            Ok(_) => self.incidents = Some(sender),
            Err(error) => self.emit(RuntimeEvent::new(
                "error",
                format!("无法启动诊断记录 {error}"),
                json!({"stage": "incidentArchive"}),
            )),
        }
        self
    }

    pub fn archive_incident(&self, evidence: Evidence, mut timeline: serde_json::Value) {
        if let Some(session) = &self.session_id {
            timeline["sessionId"] = json!(session);
        }
        if let Some(queue) = &self.incidents
            && queue
                .try_send(IncidentJob {
                    evidence,
                    time: epoch_us() / 1_000,
                    timeline,
                    session_id: self.session_id.clone(),
                })
                .is_err()
        {
            self.emit(RuntimeEvent::new(
                "error",
                "自动诊断写入队列不可用",
                json!({"stage": "incidentArchive"}),
            ));
        }
    }

    pub fn emit(&self, event: RuntimeEvent) {
        let event = self.stamp(event);
        self.enqueue(LogEntry::Runtime(event.clone()));
        let _ = self.broadcast.send(event);
    }

    pub fn archive_timing(&self, timing: Box<TimingEvent>) {
        self.enqueue(LogEntry::Timing(timing));
    }

    fn enqueue(&self, entry: LogEntry) {
        if let Err(error) = self.archive.try_send(entry) {
            let _ = self.broadcast.send(RuntimeEvent::new(
                "error",
                format!("日志写入队列不可用 {error}"),
                serde_json::Value::Null,
            ));
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.broadcast.subscribe()
    }
}

fn archive_events(
    directory: &Path,
    mut receiver: mpsc::Receiver<LogEntry>,
    diagnostics: broadcast::Sender<RuntimeEvent>,
) {
    let mut writer = (|| {
        fs::create_dir_all(directory)?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(directory.join("runtime.jsonl"))
            .map(BufWriter::new)
    })();
    let mut performance = Some(PerformanceLog {
        path: directory.join("performance.jsonl"),
        previous: directory.join("performance.previous.jsonl"),
        writer: None,
    });
    while let Some(entry) = receiver.blocking_recv() {
        let event = match entry {
            LogEntry::Runtime(event) => event,
            LogEntry::Timing(timing) => {
                if let Some(log) = &mut performance
                    && let Err(error) = log.append(&timing)
                {
                    performance = None;
                    let _ = diagnostics.send(RuntimeEvent::new(
                        "error",
                        format!("性能日志无法保存 {error}"),
                        serde_json::Value::Null,
                    ));
                }
                continue;
            }
        };
        let result = (|| -> std::io::Result<()> {
            let writer = writer
                .as_mut()
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            serde_json::to_writer(&mut *writer, &event)?;
            writer.write_all(b"\n")?;
            writer.flush()
        })();
        if let Err(error) = result {
            let _ = diagnostics.send(RuntimeEvent::new(
                "error",
                format!("日志无法保存 {error}"),
                serde_json::Value::Null,
            ));
            break;
        }
    }
}

struct PerformanceLog {
    path: PathBuf,
    previous: PathBuf,
    writer: Option<(BufWriter<File>, u64)>,
}

impl PerformanceLog {
    fn open(&self) -> io::Result<(BufWriter<File>, u64)> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let size = file.metadata()?.len();
        Ok((BufWriter::new(file), size))
    }

    fn append(&mut self, timing: &TimingEvent) -> io::Result<()> {
        let mut line = serde_json::to_vec(timing)?;
        line.push(b'\n');
        let length = line.len() as u64;
        let (mut writer, mut size) = match self.writer.take() {
            Some(open) => open,
            None => self.open()?,
        };
        if size + length > PERF_LOG_MAX_BYTES {
            drop(writer);
            fs::rename(&self.path, &self.previous)?;
            (writer, size) = self.open()?;
        }
        writer.write_all(&line)?;
        writer.flush()?;
        self.writer = Some((writer, size + length));
        Ok(())
    }
}

pub(super) fn encode_png(bytes: &[u8], [width, height]: [u32; 2]) -> ImageResult<Vec<u8>> {
    let mut png = Vec::new();
    PngEncoder::new(&mut png).write_image(bytes, width, height, ColorType::Rgba8.into())?;
    Ok(png)
}

pub(super) fn render_preview(sequence: u64, frame: RgbaFrame) -> Result<Preview, String> {
    let [width, height] = frame.source_size();
    let source = image::RgbaImage::from_raw(width, height, frame.bytes().to_vec())
        .ok_or_else(|| "原始画面尺寸无效".to_owned())?;
    let scale = (width.max(height) as f32 / 640.0).max(1.0);
    let width = ((width as f32 / scale).round() as u32).max(1);
    let height = ((height as f32 / scale).round() as u32).max(1);
    let thumb = imageops::resize(&source, width, height, imageops::FilterType::Triangle);
    let png = encode_png(&thumb, [width, height]).map_err(|error| error.to_string())?;
    Ok(Preview {
        sequence,
        width,
        height,
        data_url: format!("data:image/png;base64,{}", STANDARD.encode(png)),
    })
}

pub(super) fn save_capture(
    directory: &Path,
    snapshot: RuntimeSnapshot,
    frame: RgbaFrame,
    history: serde_json::Value,
    requested_at_us: u64,
) -> Result<SavedDiagnostic, String> {
    let saved_at_us = epoch_us();
    let saved_at = saved_at_us / 1_000;
    let png = encode_png(frame.bytes(), frame.source_size()).map_err(|error| error.to_string())?;
    let mut metadata = serde_json::to_value(&snapshot).map_err(|error| error.to_string())?;
    let captured_at_us = snapshot
        .frame_diagnostic
        .as_ref()
        .and_then(|diagnosis| diagnosis.timing.as_ref())
        .and_then(|timing| {
            timing
                .session_start_unix_us
                .checked_add(timing.capture_end_us)
        });
    let stale = captured_at_us.is_none_or(|capture| capture < requested_at_us);
    let frame_age_ms = captured_at_us.map(|capture| saved_at_us.saturating_sub(capture) / 1_000);
    metadata["schemaVersion"] = 4.into();
    metadata["savedAtUnixMs"] = saved_at.into();
    metadata["requestedAtUnixUs"] = requested_at_us.into();
    metadata["capturedAtUnixUs"] = json!(captured_at_us);
    metadata["frameAgeMs"] = json!(frame_age_ms);
    metadata["stale"] = stale.into();
    metadata["imageSha256"] = format!("{:x}", Sha256::digest(&png)).into();
    metadata["appVersion"] = env!("CARGO_PKG_VERSION").into();
    metadata["appCommit"] = json!(option_env!("SUGAR_APP_COMMIT"));
    metadata["timeline"] = history;
    if let Some(diagnosis) = &snapshot.frame_diagnostic {
        metadata["frameDiagnostic"] = super::diagnostics::frame_description(diagnosis);
    }
    let mut json = serde_json::to_vec_pretty(&metadata).map_err(|error| error.to_string())?;
    json.push(b'\n');
    fs::create_dir_all(directory).map_err(|error| {
        format!(
            "无法创建截图诊断目录 {}。请在本地资源中选择可用目录。{error}",
            directory.display()
        )
    })?;
    let index = SNAPSHOT_INDEX.fetch_add(1, Ordering::Relaxed);
    let stem = format!("frame-{saved_at}-{index}");
    let image = directory.join(format!("{stem}.png"));
    let diagnosis = directory.join(format!("{stem}.json"));
    write_new(&image, &png).map_err(|error| error.to_string())?;
    if let Err(error) = write_new(&diagnosis, &json) {
        // The generated image belongs to this pair and has not been shared.
        let _ = fs::remove_file(&image);
        return Err(error.to_string());
    }
    Ok(SavedDiagnostic {
        image,
        diagnosis,
        stale,
        frame_age_ms,
    })
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().create_new(true).write(true).open(path)?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod timing_tests {
    use super::*;
    use sugar_runner::FrameTiming;

    #[tokio::test]
    async fn performance_log_rotates_and_never_enters_console_events() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("performance.jsonl");
        let previous = dir.path().join("performance.previous.jsonl");
        fs::write(&previous, "previous rotation").unwrap();
        File::create(&current)
            .unwrap()
            .set_len(PERF_LOG_MAX_BYTES)
            .unwrap();
        let events = EventSink::new(dir.path().to_owned());
        let mut ui = events.subscribe();
        events.archive_timing(Box::new(TimingEvent::Frame(FrameTiming {
            sequence: Some(7),
            outcome: "observed",
            ..FrameTiming::default()
        })));
        events.emit(RuntimeEvent::new("status", "ordinary event", json!({})));
        assert_eq!(ui.recv().await.unwrap().kind, "status");
        drop(events);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if fs::read_to_string(dir.path().join("runtime.jsonl"))
                    .is_ok_and(|data| data.contains("ordinary event"))
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let data: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(current).unwrap()).unwrap();
        assert_eq!(data["kind"], "frame");
        assert_eq!(data["sequence"], 7);
        assert_eq!(fs::metadata(previous).unwrap().len(), PERF_LOG_MAX_BYTES);
        assert!(ui.try_recv().is_err());
    }
}
