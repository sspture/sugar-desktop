use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Write},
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
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::incidents::cleanup::{Cleanup, CleanupResult, managed_directory, redirected};
use super::incidents::{Evidence, Store};
use super::model::{RuntimeEvent, RuntimeSnapshot, epoch_us};
use crate::platform::PlatformStore;

static SNAPSHOT_INDEX: AtomicU64 = AtomicU64::new(0);
const INCIDENT_CAPACITY: usize = 8;
const PERF_LOG_MAX_BYTES: u64 = 16 * 1024 * 1024;
const RUNTIME_LOG_MAX_BYTES: u64 = 32 * 1024 * 1024;
const LOG_NAMES: [&str; 4] = [
    "runtime.previous.jsonl",
    "runtime.jsonl",
    "performance.previous.jsonl",
    "performance.jsonl",
];

enum LogEntry {
    Runtime(RuntimeEvent),
    Timing(Box<TimingEvent>),
    Snapshot(oneshot::Sender<io::Result<Vec<LogSnapshot>>>),
    Clear(oneshot::Sender<io::Result<usize>>),
}

struct LogSnapshot {
    name: &'static str,
    file: File,
    bytes: u64,
}

enum IncidentWork {
    Save(IncidentJob),
    Clear(Store, Cleanup, oneshot::Sender<CleanupResult>),
}

struct IncidentJob {
    evidence: Evidence,
    saved: Option<oneshot::Sender<()>>,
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
    pub(super) push: Option<Arc<super::push::PushPlus>>,
    broadcast: broadcast::Sender<RuntimeEvent>,
    archive: mpsc::Sender<LogEntry>,
    incidents: Option<mpsc::Sender<IncidentWork>>,
    collection: watch::Sender<bool>,
    session_id: Option<String>,
}

impl EventSink {
    #[cfg(test)]
    pub(super) fn delay_next_log_clear(
        &mut self,
    ) -> impl Future<Output = oneshot::Sender<io::Result<usize>>> + use<> {
        let (tx, mut rx) = mpsc::channel(8);
        self.archive = tx;
        async move {
            let Some(LogEntry::Clear(reply)) = rx.recv().await else {
                panic!("missing clear")
            };
            reply
        }
    }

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
            push: None,
            collection: watch::channel(false).0,
            session_id: None,
        }
    }

    pub fn for_session(mut self, id: String) -> Self {
        self.session_id = Some(id);
        self
    }

    pub(super) fn collection_enabled(&self) -> bool {
        *self.collection.borrow()
    }

    pub(super) fn set_collection_enabled(&self, enabled: bool) {
        self.collection.send_if_modified(|current| {
            if *current == enabled {
                return false;
            }
            *current = enabled;
            true
        });
    }

    pub(super) fn collection_changes(&self) -> watch::Receiver<bool> {
        self.collection.subscribe()
    }

    pub fn stamp(&self, mut event: RuntimeEvent) -> RuntimeEvent {
        if event.session_id.is_none() {
            event.session_id.clone_from(&self.session_id);
        }
        event
    }

    pub fn with_incidents(mut self, platform: Arc<PlatformStore>) -> Self {
        let (sender, mut receiver) = mpsc::channel(INCIDENT_CAPACITY);
        let events = self.clone();
        match thread::Builder::new()
            .name("sugar-desktop-diagnostics".into())
            .spawn(move || archive_incidents(&platform, &events, &mut receiver))
        {
            Ok(_) => self.incidents = Some(sender),
            Err(error) => self.emit(RuntimeEvent::new(
                "error",
                format!("无法启动诊断记录 {error}"),
                json!({"stage": "incidentArchive"}),
            )),
        }
        self
    }

    pub fn archive_incident(&self, evidence: Evidence, timeline: serde_json::Value) {
        self.queue_capture(evidence, timeline, None);
    }

    pub(super) fn archive_sample(
        &self,
        sample: super::collection::Sample,
        timeline: serde_json::Value,
    ) {
        self.queue_capture(sample.evidence, timeline, Some(sample.saved));
    }

    fn queue_capture(
        &self,
        evidence: Evidence,
        mut timeline: serde_json::Value,
        saved: Option<oneshot::Sender<()>>,
    ) {
        if let Some(session) = &self.session_id {
            timeline["sessionId"] = json!(session);
        }
        self.queue_incident(IncidentJob {
            evidence,
            saved,
            time: epoch_us() / 1_000,
            timeline,
            session_id: self.session_id.clone(),
        });
    }

    fn queue_incident(&self, job: IncidentJob) {
        let Some(queue) = &self.incidents else { return };
        let sample = job.saved.is_some();
        // Reserve atomically. Dropping the unused permit leaves one slot for
        // incidents, while a rejected sample follows the normal retry path.
        let (reason, detail) = match queue.try_reserve_many(if sample { 2 } else { 1 }) {
            Ok(mut permits) => {
                let permit = permits.next().expect("at least one permit requested");
                drop(permits);
                permit.send(IncidentWork::Save(job));
                return;
            }
            Err(mpsc::error::TrySendError::Closed(_)) => ("closed", "自动诊断写入队列已关闭"),
            Err(_) if sample && queue.capacity() > 0 => (
                "reservedForIncident",
                "采集样本暂未保存，队列为故障留证保留一个位置",
            ),
            Err(_) => ("full", "自动诊断写入队列已满，本次未保存"),
        };
        self.emit(RuntimeEvent::new(
            "error",
            detail,
            json!({"stage": "incidentArchive", "reason":reason, "collection":sample}),
        ));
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

    pub(super) async fn export_logs(&self, diagnostics: PathBuf) -> Result<PathBuf, String> {
        let files = self.log_request(LogEntry::Snapshot).await?;
        if files.is_empty() {
            return Err("没有可导出的运行或性能日志。".into());
        }
        tokio::task::spawn_blocking(move || write_log_zip(&diagnostics.join("exports"), files))
            .await
            .map_err(|error| format!("导出日志任务中止。{error}"))?
            .map_err(|error| format!("导出日志失败。{error}"))
    }

    pub(super) async fn clear_logs(&self) -> Result<usize, String> {
        self.enqueue_log_clear().await
    }

    // Order the clear before a new connection can enqueue logs. Never hold the
    // session lock for writer capacity or disk acknowledgement.
    pub(super) fn enqueue_log_clear(&self) -> impl Future<Output = Result<usize, String>> + use<> {
        let (reply, response) = oneshot::channel();
        let sent = self.archive.try_send(LogEntry::Clear(reply));
        async move {
            sent.map_err(|e| format!("无法提交日志清理请求。{e}"))?;
            response
                .await
                .map_err(|_| "日志写入服务未回报结果。".to_owned())?
                .map_err(|error| format!("无法访问日志文件。{error}"))
        }
    }

    pub(super) async fn clear_records(&self, store: Store, scope: Cleanup) -> CleanupResult {
        // Flush earlier captures before their corresponding log entries.
        let (reply, response) = oneshot::channel();
        if let Some(queue) = &self.incidents
            && queue
                .send(IncidentWork::Clear(store, scope, reply))
                .await
                .is_ok()
            && let Ok(report) = response.await
        {
            report
        } else {
            CleanupResult {
                failures: vec!["诊断写入服务已关闭".into()],
                ..Default::default()
            }
        }
    }

    async fn log_request<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<io::Result<T>>) -> LogEntry,
    ) -> Result<T, String> {
        let (reply, response) = oneshot::channel();
        self.archive
            .send(command(reply))
            .await
            .map_err(|_| "日志写入服务已关闭。".to_owned())?;
        response
            .await
            .map_err(|_| "日志写入服务未回报结果。".to_owned())?
            .map_err(|error| format!("无法访问日志文件。{error}"))
    }
}

fn archive_incidents(
    platform: &PlatformStore,
    events: &EventSink,
    receiver: &mut mpsc::Receiver<IncidentWork>,
) {
    // Only retire episodes whose manifest was actually removed. A failed first
    // capture still needs its final snapshot to create the record.
    let mut cleared = std::collections::HashSet::new();
    while let Some(work) = receiver.blocking_recv() {
        let IncidentJob {
            evidence,
            saved,
            time,
            timeline,
            session_id,
        } = match work {
            IncidentWork::Save(job) => job,
            IncidentWork::Clear(store, scope, reply) => {
                let mut result = store.clean(scope);
                cleared.extend(std::mem::take(&mut result.unfinished));
                let _ = reply.send(result);
                continue;
            }
        };
        if evidence.cleared_update(&timeline, &mut cleared) {
            continue;
        }
        let resolution = match &evidence {
            Evidence::Scene(scene) if scene.details["finishedMs"].is_u64() => {
                super::incidents::recovery_label(&scene.details)
            }
            _ => None,
        };
        let intermediate = matches!(&evidence, Evidence::Scene(scene)
                    if scene.details["recoveryEpisode"] == true
                        && scene.details["hostResultUpdate"] == true);
        let result = platform.preferences().and_then(|prefs| {
            let store = Store::new(prefs.diagnostic_path());
            let record = evidence
                .archive(&store, time, timeline)
                .map_err(|error| format!("{error:#}"))?;
            Ok(record)
        });
        let mut notification = match result {
            Ok(record) => {
                if let Some(saved) = saved {
                    let _ = saved.send(());
                }
                if intermediate && resolution.is_none() {
                    continue;
                }
                RuntimeEvent::new(
                    "diagnostic",
                    if let Some(label) = resolution {
                        format!("已更新自动诊断 · {label}")
                    } else if record.is_collection() && record.count == 1 {
                        format!("已保存采集样本 · {}", record.title)
                    } else if record.count == 1 {
                        format!("已自动留证 · {}", record.title)
                    } else {
                        format!("{} · 已出现 {} 次", record.title, record.count)
                    },
                    json!({"incidentId": record.id, "count": record.count}),
                )
            }
            Err(error) => RuntimeEvent::new(
                "error",
                format!("自动诊断保存失败 {error}"),
                json!({"stage": "incidentArchive"}),
            ),
        };
        notification.session_id = session_id;
        events.emit(notification);
    }
}

/// Take a consistent snapshot in the writer thread, then compress it elsewhere.
/// Each already-open file is read only up to the length it had at snapshot time.
fn snapshot_logs(directory: &Path) -> io::Result<Vec<LogSnapshot>> {
    let mut result = Vec::new();
    for name in LOG_NAMES {
        let path = directory.join(name);
        if let Some(meta) = log_metadata(&path)? {
            result.push(LogSnapshot {
                name,
                file: File::open(path)?,
                bytes: meta.len(),
            });
        }
    }
    Ok(result)
}

fn log_metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !redirected(&meta) => Ok(Some(meta)),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("日志必须是普通文件 {}", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn clear_logs(directory: &Path) -> io::Result<usize> {
    if !managed_directory(directory)? {
        return Ok(0);
    }
    let mut paths = Vec::new();
    for name in LOG_NAMES {
        let path = directory.join(name);
        if log_metadata(&path)?.is_some() {
            paths.push(path);
        }
    }
    let mut removed = 0;
    for path in paths {
        match fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!(
                        "已清理 {removed} 个文件，无法删除 {}。{error}",
                        path.display()
                    ),
                ));
            }
        }
    }
    Ok(removed)
}

fn write_log_zip(directory: &Path, files: Vec<LogSnapshot>) -> anyhow::Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let prefix = format!("Sugar-logs-{}-", epoch_us() / 1_000);
    let mut staged = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".partial")
        .tempfile_in(directory)?;
    let mut writer = ZipWriter::new(staged.as_file_mut());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for log in files {
        writer.start_file(log.name, options)?;
        let copied = io::copy(&mut log.file.take(log.bytes), &mut writer)?;
        anyhow::ensure!(copied == log.bytes, "导出期间日志内容已被外部程序改动");
    }
    writer.finish()?.sync_all()?;
    let path = staged.path().with_extension("zip");
    staged.persist_noclobber(&path)?;
    Ok(path)
}

fn archive_events(
    directory: &Path,
    mut receiver: mpsc::Receiver<LogEntry>,
    diagnostics: broadcast::Sender<RuntimeEvent>,
) {
    if let Err(error) = fs::create_dir_all(directory) {
        let _ = diagnostics.send(RuntimeEvent::new(
            "error",
            format!("日志无法保存 {error}"),
            serde_json::Value::Null,
        ));
        return;
    }
    let mut runtime = RotatingJsonLog {
        path: directory.join("runtime.jsonl"),
        previous: directory.join("runtime.previous.jsonl"),
        max_bytes: RUNTIME_LOG_MAX_BYTES,
        writer: None,
    };
    let mut performance = RotatingJsonLog {
        path: directory.join("performance.jsonl"),
        previous: directory.join("performance.previous.jsonl"),
        max_bytes: PERF_LOG_MAX_BYTES,
        writer: None,
    };
    let mut runtime_available = true;
    let mut timing_available = true;
    while let Some(entry) = receiver.blocking_recv() {
        let event = match entry {
            LogEntry::Runtime(event) => event,
            LogEntry::Timing(timing) => {
                if timing_available && let Err(error) = performance.append(&timing) {
                    timing_available = false;
                    let _ = diagnostics.send(RuntimeEvent::new(
                        "error",
                        format!("性能日志无法保存 {error}"),
                        serde_json::Value::Null,
                    ));
                }
                continue;
            }
            LogEntry::Snapshot(reply) => {
                let _ = reply.send(snapshot_logs(directory));
                continue;
            }
            LogEntry::Clear(reply) => {
                runtime.writer = None;
                performance.writer = None;
                let result = clear_logs(directory);
                if result.is_ok() {
                    runtime_available = true;
                    timing_available = true;
                }
                let _ = reply.send(result);
                continue;
            }
        };
        if runtime_available && let Err(error) = runtime.append(&event) {
            runtime_available = false;
            let _ = diagnostics.send(RuntimeEvent::new(
                "error",
                format!("日志无法保存 {error}"),
                serde_json::Value::Null,
            ));
        }
    }
}

struct RotatingJsonLog {
    path: PathBuf,
    previous: PathBuf,
    max_bytes: u64,
    writer: Option<(BufWriter<File>, u64)>,
}

impl RotatingJsonLog {
    fn open(&self) -> io::Result<(BufWriter<File>, u64)> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let size = file.metadata()?.len();
        Ok((BufWriter::new(file), size))
    }

    fn append(&mut self, value: &impl Serialize) -> io::Result<()> {
        let mut line = serde_json::to_vec(value)?;
        line.push(b'\n');
        let length = line.len() as u64;
        let (mut writer, mut size) = match self.writer.take() {
            Some(open) => open,
            None => self.open()?,
        };
        if size != 0 && size.saturating_add(length) > self.max_bytes {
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
    let captured_at_us = snapshot.captured_at_unix_us;
    let stale = captured_at_us.is_none_or(|capture| capture < requested_at_us);
    let frame_age_ms = captured_at_us.map(|capture| saved_at_us.saturating_sub(capture) / 1_000);
    metadata["schemaVersion"] = 4.into();
    metadata["savedAtUnixMs"] = saved_at.into();
    metadata["requestedAtUnixUs"] = requested_at_us.into();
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

    #[test]
    fn slow_collection_writer_keeps_a_slot_for_incident_evidence() {
        use crate::runtime::collection::Sample;
        use sugar_runner::DiagnosticIncident;

        let temp = tempfile::tempdir().unwrap();
        let platform = PlatformStore::open(temp.path().to_owned(), vec![], None, true).unwrap();
        let mut prefs = platform.preferences().unwrap();
        let diagnostics = temp.path().join("samples");
        prefs.diagnostics_directory = Some(diagnostics.clone());
        platform.save(prefs).unwrap();
        let mut sink = EventSink::new(temp.path().join("logs"));
        let mut notices = sink.subscribe();
        let incident = |key: &str, kind| {
            Evidence::Scene(Arc::new(DiagnosticIncident {
                key: key.to_owned(),
                title: key.to_owned(),
                details: json!({"kind":kind}),
                frames: vec![],
            }))
        };
        // Hold the receiver until all captures have been offered. No disk write
        // can acknowledge a job or release capacity during this burst.
        let (sender, mut receiver) = mpsc::channel(INCIDENT_CAPACITY);
        sink.incidents = Some(sender);
        let mut receipts = Vec::new();
        let mut longest = std::time::Duration::ZERO;
        for index in 0..INCIDENT_CAPACITY {
            let (saved, receipt) = oneshot::channel();
            receipts.push(receipt);
            let sample = Sample {
                evidence: incident(&format!("sample-{index}"), "collectionSample"),
                saved,
            };
            let start = std::time::Instant::now();
            sink.archive_sample(sample, json!({}));
            longest = longest.max(start.elapsed());
        }
        let Evidence::Scene(mut fault) = incident("stall", "pause") else {
            unreachable!()
        };
        Arc::make_mut(&mut fault)
            .frames
            .push(sugar_runner::IncidentFrame {
                image: RgbaFrame::new(vec![140; sugar_vision::FRAME_BYTES]).unwrap(),
                diagnosis: Arc::new(sugar_runner::Diagnosis {
                    frame: sugar_core::FrameSnapshot::known(9, sugar_core::PageId::Event),
                    source_size: [1280, 720],
                    proof: None,
                    missing: vec![],
                    input_rotation: None,
                    ocr_available: false,
                    evidence: None,
                    last_decision: None,
                    transition: None,
                    timing: None,
                }),
            });
        sink.archive_incident(Evidence::Scene(fault), json!({"sequence": 9}));
        sink.incidents = None;
        archive_incidents(&platform, &sink, &mut receiver);
        let store = Store::new(diagnostics);
        let records = store.list().unwrap();
        let rows = records.as_array().unwrap();
        let saved = receipts
            .iter_mut()
            .filter_map(|r| r.try_recv().ok())
            .count();
        let faults = rows.iter().filter(|row| row["title"] == "stall").count();
        eprintln!("stalled writer: saved={saved} faults={faults} max sample enqueue={longest:?}");
        assert_eq!(rows.len(), INCIDENT_CAPACITY);
        assert_eq!(faults, 1);
        let fault = rows.iter().find(|row| row["title"] == "stall").unwrap();
        assert!(store.preview(fault["id"].as_str().unwrap(), 0).is_ok());
        assert_eq!(saved, INCIDENT_CAPACITY - 1);
        assert_eq!(
            notices.try_recv().unwrap().data["reason"],
            "reservedForIncident"
        );
    }

    #[tokio::test]
    async fn collection_retries_the_same_scene_after_full_queue() {
        retry_collection(true).await;
    }

    #[tokio::test]
    async fn collection_retries_the_same_scene_after_write_error() {
        retry_collection(false).await;
    }

    async fn retry_collection(full_queue: bool) {
        use crate::runtime::collection::Sampler;
        use std::time::Duration;
        use sugar_core::{FrameSnapshot, PageId};
        use sugar_runner::Diagnosis;
        let temp = tempfile::tempdir().unwrap();
        let diagnostics = temp.path().join("samples");
        let platform = PlatformStore::open(temp.path().to_owned(), vec![], None, true).unwrap();
        let mut prefs = platform.preferences().unwrap();
        prefs.diagnostics_directory = Some(diagnostics.clone());
        platform.save(prefs).unwrap();
        let mut events = EventSink::new(temp.path().join("logs"))
            .with_incidents(Arc::new(platform))
            .for_session("one".into());
        let mut notices = events.subscribe();
        let original = events.incidents.clone();
        let (queue, _reader) = mpsc::channel(1);
        if full_queue {
            queue
                .try_send(IncidentWork::Save(IncidentJob {
                    evidence: Evidence::Survey(Arc::from([])),
                    saved: None,
                    time: 0,
                    timeline: json!({}),
                    session_id: None,
                }))
                .unwrap();
            events.incidents = Some(queue);
        } else {
            fs::create_dir_all(&diagnostics).unwrap();
            fs::write(diagnostics.join("automatic"), b"not a directory").unwrap();
        }
        let image = RgbaFrame::new(vec![100; sugar_vision::FRAME_BYTES]).unwrap();
        let observe = |samples: &mut Sampler, enabled, seq| {
            let view = Diagnosis {
                frame: FrameSnapshot::known(seq, PageId::Shop),
                source_size: [1280, 720],
                proof: None,
                missing: vec![],
                input_rotation: None,
                ocr_available: false,
                evidence: None,
                last_decision: None,
                transition: None,
                timing: None,
            };
            samples.observe(enabled, &view, &image)
        };
        let mut samples = Sampler::default();
        assert!(observe(&mut samples, true, 1).is_none());
        events.archive_sample(observe(&mut samples, true, 2).unwrap(), json!({}));
        let error = tokio::time::timeout(Duration::from_secs(3), notices.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(error.kind, "error");
        assert!(
            error
                .detail
                .contains(if full_queue { "队列" } else { "保存失败" }),
            "{}",
            error.detail
        );
        events.incidents = original;
        if !full_queue {
            fs::remove_file(diagnostics.join("automatic")).unwrap();
        }
        assert!(observe(&mut samples, true, 3).is_none());
        tokio::time::sleep(Duration::from_millis(650)).await;
        let retry =
            observe(&mut samples, true, 4).expect("same scene must be eligible after failure");
        events.archive_sample(retry, json!({}));
        assert!(observe(&mut samples, true, 5).is_none());
        let saved = tokio::time::timeout(Duration::from_secs(3), notices.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.kind, "diagnostic", "{}", saved.detail);
        assert_eq!(saved.data["count"], 1);
        assert!(observe(&mut samples, false, 6).is_none());
        assert!(observe(&mut samples, true, 7).is_none());
        assert!(observe(&mut samples, true, 8).is_none());
        let mut next = Sampler::default();
        let next_events = events.for_session("two".into());
        assert!(observe(&mut next, true, 1).is_none());
        next_events.archive_sample(observe(&mut next, true, 2).unwrap(), json!({}));
        let repeat = tokio::time::timeout(Duration::from_secs(3), notices.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(repeat.data["incidentId"], saved.data["incidentId"]);
        let description: serde_json::Value = serde_json::from_reader(
            File::open(
                diagnostics
                    .join("automatic")
                    .join(saved.data["incidentId"].as_str().unwrap())
                    .join("frame-01.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            description["sequence"], 4,
            "retain the first successful frame across reconnects"
        );
        let list = Store::new(diagnostics).list().unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["imageCount"], 1);
    }

    #[tokio::test]
    async fn clear_records_orders_writes_keeps_unselected_files_and_accepts_new_incidents() {
        let root = tempfile::tempdir().unwrap();
        let diagnostics = root.path().join("diagnostics");
        let logs = root.path().join("logs");
        let platform = PlatformStore::open(root.path().to_owned(), vec![], None, true).unwrap();
        let mut prefs = platform.preferences().unwrap();
        prefs.diagnostics_directory = Some(diagnostics.clone());
        platform.save(prefs).unwrap();
        let mut runtime = crate::runtime::RuntimeManager::for_mode(logs.clone(), true);
        runtime.events = runtime.events.with_incidents(Arc::new(platform));
        let events = &runtime.events;
        let clear = |scope| runtime.clear_records(Store::new(diagnostics.clone()), scope);
        let capture = |key: &str, kind: &str| {
            events.archive_incident(
                Evidence::Scene(Arc::new(sugar_runner::DiagnosticIncident {
                    key: key.into(),
                    title: key.into(),
                    details: json!({"kind":kind}),
                    frames: vec![],
                })),
                json!({}),
            )
        };
        let manual = save_capture(
            &diagnostics,
            RuntimeSnapshot::default(),
            RgbaFrame::new(vec![120; sugar_vision::FRAME_BYTES]).unwrap(),
            json!({}),
            0,
        )
        .unwrap();
        let preserved = [
            "statistics.json",
            "settings.json",
            "det.onnx",
            "export.zip",
            "frame-15-1.png",
        ];
        for file in preserved {
            fs::write(diagnostics.join(file), b"keep").unwrap();
        }
        capture("1", "pause");
        capture("2", "eventUnread");
        capture("3", "collectionSample");
        let defaults = Cleanup {
            logs: true,
            automatic: true,
            manual: false,
            collection: false,
        };
        let result = clear(defaults).await;
        assert!(result.failures.is_empty(), "{:?}", result.failures);
        assert!(result.logs_cleared && !logs.join("runtime.jsonl").exists());
        assert!(manual.image.exists() && manual.diagnosis.exists());
        let store = Store::new(diagnostics.clone());
        let list = store.list().unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["kind"], "collection");
        capture("1", "pause");
        let selected = Cleanup {
            logs: false,
            automatic: false,
            manual: true,
            collection: true,
        };
        let result = clear(selected).await;
        assert!(result.failures.is_empty(), "{:?}", result.failures);
        assert!(!manual.image.exists() && !manual.diagnosis.exists());
        let list = Store::new(diagnostics.clone()).list().unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["count"], 1);
        assert_eq!(list[0]["kind"], "diagnostic");
        for file in preserved {
            assert_eq!(fs::read(diagnostics.join(file)).unwrap(), b"keep");
        }
        assert!(clear(defaults).await.failures.is_empty());
        assert_eq!(Store::new(diagnostics).list().unwrap(), json!([]));
    }

    #[tokio::test]
    async fn y07_clear_uses_confirmed_directory_even_when_worker_starts_after_switch() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("A");
        let b = tmp.path().join("B");
        let platform = PlatformStore::open(tmp.path().into(), vec![], None, true).unwrap();
        let mut prefs = platform.preferences().unwrap();
        for dir in [&a, &b] {
            Store::new(dir.clone())
                .record("seed", "old", 1, json!({}), |_| Ok(0))
                .unwrap();
        }
        prefs.diagnostics_directory = Some(a.clone());
        platform.save(prefs.clone()).unwrap();
        let mut events = EventSink::new(tmp.path().join("logs"));
        let (sender, mut receiver) = mpsc::channel(1);
        events.incidents = Some(sender);
        let scope = Cleanup {
            logs: false,
            automatic: true,
            manual: false,
            collection: false,
        };
        let copy = events.clone();
        let store = Store::new(platform.preferences().unwrap().diagnostic_path());
        let job = tokio::spawn(async move { copy.clear_records(store, scope).await });
        while receiver.is_empty() {
            tokio::task::yield_now().await;
        }
        prefs.diagnostics_directory = Some(b.clone());
        platform.save(prefs).unwrap();
        events.incidents = None;
        let worker = thread::spawn(move || archive_incidents(&platform, &events, &mut receiver));
        assert!(job.await.unwrap().failures.is_empty());
        worker.join().unwrap();
        assert_eq!(
            [a, b].map(|path| Store::new(path).list().unwrap().as_array().unwrap().len()),
            [0, 1]
        );
    }

    #[tokio::test]
    async fn y07_switching_sessions_during_clear_keeps_the_new_log_and_history() {
        for (connecting, disconnect) in [(false, false), (true, false), (false, true)] {
            switched_session(connecting, disconnect).await;
        }
    }

    async fn switched_session(connecting: bool, disconnect: bool) {
        use crate::runtime::{
            ConnectionMode, Display, RuntimeManager, Session, Worker, diagnostics,
        };
        let tmp = tempfile::tempdir().unwrap();
        let logs = tmp.path().join("logs");
        let mut runtime = RuntimeManager::for_mode(logs.clone(), true);
        let (sender, mut receiver) = mpsc::channel(1);
        runtime.events.incidents = Some(sender);
        let scope = Cleanup {
            logs: true,
            automatic: true,
            manual: false,
            collection: false,
        };
        let connecting_session = if connecting {
            Some(runtime.session.lock().await)
        } else {
            None
        };
        let mut clear = Box::pin(runtime.clear_records(Store::new(tmp.path().into()), scope));
        let work = tokio::select! {
            _=&mut clear=>panic!("unexpected completion before writer"),
            work=receiver.recv()=>work.unwrap()
        };
        let events = runtime.events.clone().for_session("new".into());
        let mut history = diagnostics::History::default();
        let event = RuntimeEvent::new("connection", "new-session", json!({}));
        history.event(&event);
        events.emit(event);
        let display = Arc::new(std::sync::Mutex::new(Display {
            snapshot: RuntimeSnapshot::default(),
            image: None,
            history,
        }));
        let mut active = match connecting_session {
            Some(guard) => guard,
            None => runtime.session.lock().await,
        };
        *active = Some(Session {
            mode: ConnectionMode::ReadOnly,
            display: display.clone(),
            events,
            preview: Arc::new(tokio::sync::Mutex::new(None)),
            start_settings: None,
            worker: Worker::Preview {
                shutdown: None,
                task: tokio::spawn(async {}),
            },
        });
        runtime.session_index.fetch_add(1, Ordering::Release);
        drop(active);
        if disconnect {
            runtime.disconnect().await.unwrap();
        }
        let IncidentWork::Clear(_, _, reply) = work else {
            panic!()
        };
        assert!(reply.send(CleanupResult::default()).is_ok());
        let result = clear.await;
        assert!(!result.logs_cleared && result.failures.len() == 1);
        runtime.events.export_logs(tmp.path().into()).await.unwrap();
        assert!(
            fs::read_to_string(logs.join("runtime.jsonl"))
                .unwrap()
                .contains("new-session")
        );
        assert!(
            display
                .lock()
                .unwrap()
                .history
                .snapshot(None)
                .to_string()
                .contains("new-session")
        );
    }

    #[tokio::test]
    async fn y07_late_recovery_cannot_recreate_an_earlier_cleared_episode() {
        let tmp = tempfile::tempdir().unwrap();
        let diagnostics = tmp.path().join("diagnostics");
        let platform = PlatformStore::open(tmp.path().into(), vec![], None, true).unwrap();
        let mut prefs = platform.preferences().unwrap();
        prefs.diagnostics_directory = Some(diagnostics.clone());
        platform.save(prefs).unwrap();
        let mut runtime = crate::runtime::RuntimeManager::for_mode(tmp.path().join("logs"), true);
        runtime.events = runtime.events.with_incidents(Arc::new(platform));
        let events = runtime.events.clone().for_session("one".into());
        let clear = |scope| runtime.clear_records(Store::new(diagnostics.clone()), scope);
        let store = Store::new(diagnostics.clone());
        let scope = Cleanup {
            logs: false,
            automatic: true,
            manual: false,
            collection: false,
        };
        let logs = Cleanup {
            logs: true,
            automatic: false,
            ..scope
        };
        let capture = |seq, reason: Option<&str>, update: bool| {
            events.archive_incident(
                Evidence::Scene(Arc::new(sugar_runner::DiagnosticIncident {
                    key: format!("intervention:{seq}"),
                    title: "卡点".into(),
                    frames: vec![],
                    details: json!({
                        "kind":"localRecovery", "runStartUs":123, "recoveryEpisode":true,
                        "hostResultUpdate":update, "finishedMs":reason.map(|_|900),
                        "endReason":reason, "recoveryOutcome":reason.unwrap_or("unknown")
                    }),
                })),
                json!({}),
            )
        };
        for (seq, reason) in [
            "resumedOriginalRound",
            "manualTakeover",
            "userPaused",
            "userStopped",
            "disconnected",
        ]
        .into_iter()
        .enumerate()
        {
            capture(seq, None, false);
            assert!(clear(logs).await.failures.is_empty());
            assert_eq!(store.list().unwrap().as_array().unwrap().len(), 1);
            assert!(clear(scope).await.failures.is_empty());
            assert_eq!(store.list().unwrap(), json!([]));
            capture(seq, None, true);
            capture(seq, Some(reason), false);
            assert!(clear(logs).await.failures.is_empty());
            assert_eq!(
                Store::new(diagnostics.clone()).list().unwrap(),
                json!([]),
                "{reason}"
            );
        }
        // The first write actually failed. No manifest was deleted, so the
        // final evidence must still be accepted.
        let blocked = diagnostics.join("automatic").join(".lock");
        fs::remove_file(&blocked).unwrap();
        fs::create_dir(&blocked).unwrap();
        let mut notices = events.subscribe();
        capture(19, None, false);
        assert_eq!(notices.recv().await.unwrap().kind, "error");
        fs::remove_dir(&blocked).unwrap();
        assert!(clear(scope).await.failures.is_empty());
        capture(19, Some("resumedOriginalRound"), false);
        assert!(clear(logs).await.failures.is_empty());
        assert_eq!(store.list().unwrap()[0]["recoveryOutcome"], "已恢复原局");
        assert!(clear(scope).await.failures.is_empty());
        capture(20, None, false);
        assert!(clear(logs).await.failures.is_empty());
        capture(20, Some("resumedOriginalRound"), false);
        assert!(clear(logs).await.failures.is_empty());
        assert_eq!(store.list().unwrap()[0]["recoveryOutcome"], "已恢复原局");
    }

    #[tokio::test]
    async fn recovery_updates_append_the_after_frame_without_recounting_the_fault() {
        use sugar_core::{FrameSnapshot, PageId};
        use sugar_runner::{Diagnosis, DiagnosticIncident, IncidentFrame};
        let root = tempfile::tempdir().unwrap();
        let diagnostics = root.path().join("diagnostics");
        let platform = PlatformStore::open(root.path().to_owned(), vec![], None, true).unwrap();
        let mut prefs = platform.preferences().unwrap();
        prefs.diagnostics_directory = Some(diagnostics.clone());
        platform.save(prefs).unwrap();
        let events = EventSink::new(root.path().join("logs")).with_incidents(Arc::new(platform));
        let mut notices = events.subscribe();
        let session = events.clone().for_session("first".into());
        let evidence = |after: bool, intermediate: bool| {
            Evidence::Scene(Arc::new(DiagnosticIncident {
                key: "intervention:2".into(),
                title: "游戏画面未推进".into(),
                details: json!({
                    "kind": "localRecovery", "outcome": "blocked", "recoveryEpisode": true,
                    "hostResultUpdate": intermediate, "finishedMs": after.then_some(700),
                    "recoveryOutcome": if after { "resumedOriginalRound" } else { "unknown" }
                }),
                frames: [
                    PageId::Shop,
                    PageId::Confirmation,
                    PageId::Shop,
                    PageId::Route,
                ]
                .into_iter()
                .take(if after { 4 } else { 3 })
                .enumerate()
                .map(|(i, page)| IncidentFrame {
                    image: RgbaFrame::new(vec![i as u8; sugar_vision::FRAME_BYTES]).unwrap(),
                    diagnosis: Arc::new(Diagnosis {
                        frame: FrameSnapshot::known(i as u64 + 1, page),
                        source_size: [1280, 720],
                        missing: Vec::new(),
                        proof: None,
                        transition: None,
                        input_rotation: None,
                        ocr_available: false,
                        evidence: None,
                        last_decision: None,
                        timing: None,
                    }),
                })
                .collect(),
            }))
        };
        session.archive_incident(evidence(false, false), json!({"capture": "before"}));
        let initial = tokio::time::timeout(std::time::Duration::from_secs(5), notices.recv())
            .await
            .unwrap()
            .unwrap();
        let id = initial.data["incidentId"].as_str().unwrap();
        let store = Store::new(diagnostics.clone());
        assert_eq!(store.list().unwrap()[0]["recoveryOutcome"], "恢复结果未知");
        assert_eq!(store.list().unwrap()[0]["imageCount"], 3);
        session.archive_incident(evidence(false, true), json!({"capture": "retry"}));
        session.archive_incident(evidence(true, false), json!({"capture": "after"}));
        let final_notice = tokio::time::timeout(std::time::Duration::from_secs(5), notices.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(final_notice.data["incidentId"], id);
        assert_eq!(final_notice.data["count"], 1);
        assert!(notices.try_recv().is_err());
        let rows = store.list().unwrap();
        assert_eq!(rows[0]["recoveryOutcome"], "已恢复原局");
        assert_eq!(rows[0]["imageCount"], 4);
        let file = File::open(store.export(id).unwrap()).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let timeline: serde_json::Value =
            serde_json::from_reader(archive.by_name("timeline.json").unwrap()).unwrap();
        assert_eq!(timeline["capture"], "before");
        assert_eq!(timeline["recovery"]["capture"], "after");
        let modal: serde_json::Value =
            serde_json::from_reader(archive.by_name("frame-02.json").unwrap()).unwrap();
        assert_eq!(modal["pageId"], PageId::Confirmation.raw());
        assert!(archive.by_name("frame-04.png").is_ok());
        let other = events.for_session("second".into());
        other.archive_incident(
            evidence(true, false),
            json!({"capture": "recovered without initial write"}),
        );
        let second = tokio::time::timeout(std::time::Duration::from_secs(5), notices.recv())
            .await
            .unwrap()
            .unwrap();
        assert_ne!(second.data["incidentId"], id);
        assert_eq!(store.list().unwrap().as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn export_and_clear_keep_retained_logs_and_unrelated_saved_evidence_separate() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("logs");
        let diagnostics = root.path().join("diagnostics");
        fs::create_dir(&logs).unwrap();
        fs::create_dir(&diagnostics).unwrap();
        for name in LOG_NAMES {
            fs::write(logs.join(name), format!("{name}\n")).unwrap();
        }
        fs::write(logs.join("unrelated.json"), b"untouched").unwrap();
        fs::write(diagnostics.join("frame.png"), b"original screenshot").unwrap();
        let events = EventSink::new(logs.clone());
        events.emit(RuntimeEvent::new("status", "before export", json!({})));
        let zip = events.export_logs(diagnostics.clone()).await.unwrap();
        assert!(zip.starts_with(diagnostics.join("exports")));
        let mut archive = zip::ZipArchive::new(File::open(&zip).unwrap()).unwrap();
        assert_eq!(archive.len(), LOG_NAMES.len());
        for name in LOG_NAMES {
            let mut content = String::new();
            archive
                .by_name(name)
                .unwrap()
                .read_to_string(&mut content)
                .unwrap();
            assert!(content.starts_with(name));
            assert_eq!(content.contains("before export"), name == "runtime.jsonl");
        }
        assert_eq!(events.clear_logs().await.unwrap(), 4);
        assert_eq!(events.clear_logs().await.unwrap(), 0);
        assert!(LOG_NAMES.iter().all(|name| !logs.join(name).exists()));
        assert!(zip.is_file());
        assert!(diagnostics.join("frame.png").is_file());
        assert!(logs.join("unrelated.json").is_file());
        events.emit(RuntimeEvent::new("status", "after clear", json!({})));
        // A queued snapshot waits for the new event to reach the same writer.
        let _files = events.log_request(LogEntry::Snapshot).await.unwrap();
        let fresh = fs::read_to_string(logs.join("runtime.jsonl")).unwrap();
        assert!(fresh.contains("after clear"));
        assert!(!fresh.contains("before export"));
    }

    #[test]
    fn export_uses_snapshot_length_and_clear_refuses_a_directory_masquerading_as_log() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        fs::create_dir(&logs).unwrap();
        let current = logs.join("runtime.jsonl");
        fs::write(&current, "previous line\n").unwrap();
        let snapshot = snapshot_logs(&logs).unwrap();
        let mut writer = OpenOptions::new().append(true).open(&current).unwrap();
        writer.write_all(b"new line\n").unwrap();
        drop(writer);
        fs::rename(&current, logs.join("runtime.previous.jsonl")).unwrap();
        fs::write(&current, "next rotation\n").unwrap();
        let exported = write_log_zip(&dir.path().join("exports"), snapshot).unwrap();
        let mut archive = zip::ZipArchive::new(File::open(exported).unwrap()).unwrap();
        let mut contents = String::new();
        archive
            .by_name("runtime.jsonl")
            .unwrap()
            .read_to_string(&mut contents)
            .unwrap();
        assert_eq!(contents, "previous line\n");
        fs::create_dir(logs.join("performance.jsonl")).unwrap();
        assert_eq!(
            clear_logs(&logs).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(current.is_file());
        assert!(logs.join("performance.jsonl").is_dir());
    }

    #[tokio::test]
    async fn runtime_log_rotates_without_losing_current_events_or_creating_more_backups() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("runtime.jsonl");
        let previous = dir.path().join("runtime.previous.jsonl");
        fs::write(&previous, "previous rotation").unwrap();
        File::create(&current)
            .unwrap()
            .set_len(RUNTIME_LOG_MAX_BYTES)
            .unwrap();
        let events = EventSink::new(dir.path().to_owned());
        let mut ui = events.subscribe();
        events.emit(RuntimeEvent::new("status", "new event", json!({})));
        assert_eq!(ui.recv().await.unwrap().detail, "new event");
        drop(events);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if fs::read_to_string(&current).is_ok_and(|data| data.contains("new event")) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let data: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(current).unwrap()).unwrap();
        assert_eq!(data["detail"], "new event");
        assert_eq!(fs::metadata(previous).unwrap().len(), RUNTIME_LOG_MAX_BYTES);
    }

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
