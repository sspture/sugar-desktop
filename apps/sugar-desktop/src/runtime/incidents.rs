pub(crate) mod cleanup;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sugar_core::{ActionTag, PageId};
use sugar_runner::{DiagnosticIncident, FrameTiming, RouteSurveyFrame};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::{
    diagnostics::frame_description,
    io::encode_png,
    model::{action_label, page_name},
    route_diagnostics::frame_description as route_frame_description,
};

const MAX_RECORDS: usize = 20;
const MAX_BYTES: u64 = 120 * 1024 * 1024;
const MAX_EVENT_SAMPLES: usize = 60;
const MAX_EVENT_SAMPLE_BYTES: u64 = 90 * 1024 * 1024;
const MAX_COLLECTION_RECORDS: usize = 100;
const MAX_COLLECTION_BYTES: u64 = 160 * 1024 * 1024;
const MANIFEST: &str = "manifest.json";

pub(crate) struct Store {
    directory: PathBuf,
}

pub(super) enum Evidence {
    Scene(Arc<DiagnosticIncident>),
    Survey(Arc<[RouteSurveyFrame]>),
}

impl Evidence {
    pub(super) fn cleared_update(
        &self,
        timeline: &Value,
        cleared: &mut std::collections::HashSet<String>,
    ) -> bool {
        let Self::Scene(scene) = self else {
            return false;
        };
        if cleared.is_empty() || scene.details["recoveryEpisode"] != true {
            return false;
        }
        let id = record_id(&archive_key(
            &scene.key,
            &mut scene.details.clone(),
            timeline,
        ));
        if scene.details["finishedMs"].is_u64() {
            cleared.remove(&id)
        } else {
            cleared.contains(&id)
        }
    }

    pub fn timing(&self) -> Option<&FrameTiming> {
        let diagnosis = match self {
            Self::Scene(scene) => &scene.frames.last()?.diagnosis,
            Self::Survey(frames) => &frames.last()?.diagnosis,
        };
        diagnosis.timing.as_deref()
    }

    pub fn archive(self, store: &Store, time: u64, timeline: Value) -> Result<Record> {
        match self {
            Self::Scene(scene) => {
                let mut details = scene.details.clone();
                if let Some(action) = timeline["lastInput"]["action"].as_str() {
                    details["lastAction"] = json!(action);
                }
                let episode = details["recoveryEpisode"] == true;
                let key = archive_key(&scene.key, &mut details, &timeline);
                store.record_capture(&key, &scene.title, time, details, |directory, saved| {
                    write_evidence(
                        directory,
                        &timeline,
                        saved,
                        scene
                            .frames
                            .iter()
                            .take(if episode { 4 } else { 3 })
                            .map(|frame| (&frame.image, frame_description(&frame.diagnosis))),
                    )
                })
            }
            Self::Survey(frames) => {
                let Some(last) = frames.last() else {
                    bail!("扫图诊断缺少取证帧");
                };
                let decision = &last.decision;
                let key = format!("route-survey:{:?}:{}", decision.season, decision.reason);
                let mut details = json!({
                    "kind": "routeSurveyFailed",
                    "reason": decision.reason,
                    "task": {"season": format!("{:?}", decision.season), "map": timeline["map"]},
                    "runStartUs": timeline["runStartUs"],
                    "pageId": last.diagnosis.frame.page.raw(),
                });
                let key = archive_key(&key, &mut details, &timeline);
                store.record(
                    &key,
                    "天使导航扫图失败",
                    time,
                    details,
                    |directory| {
                        write_evidence(
                            directory,
                            &timeline,
                            None,
                            frames
                                .iter()
                                .take(12)
                                .map(|frame| (&frame.image, route_frame_description(frame))),
                        )
                    },
                )
            }
        }
    }
}

fn record_id(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))[..32].to_owned()
}

fn archive_key(key: &str, details: &mut Value, timeline: &Value) -> String {
    let session = timeline["sessionId"].as_str();
    if let Some(session) = session {
        if matches!(
            details["kind"].as_str(),
            Some("collectionSample" | "eventSample")
        ) {
            details
                .as_object_mut()
                .expect("diagnostic details")
                .remove("runStartUs");
        } else if let Some(start) = details["runStartUs"].as_u64() {
            details["sessionId"] = json!(session);
            return format!("{session}:{start}:{key}");
        } else if details["recoveryEpisode"] == true || details["ticket"].is_u64() {
            details["sessionId"] = json!(session);
        }
    }
    if details["recoveryEpisode"] == true {
        format!("{}:{key}", session.unwrap_or("local"))
    } else {
        key.to_owned()
    }
}

fn write_evidence<'a>(
    directory: &Path,
    timeline: &Value,
    saved: Option<usize>,
    frames: impl Iterator<Item = (&'a sugar_vision::RgbaFrame, Value)>,
) -> Result<usize> {
    let timeline_path = directory.join("timeline.json");
    let mut count = saved.unwrap_or_default();
    for (image, description) in frames.skip(count) {
        let png = encode_png(image.bytes(), image.source_size())?;
        fs::write(directory.join(image_name(count)), png)?;
        write_json(&directory.join(frame_name(count)), &description)?;
        count += 1;
    }
    if saved.is_some() {
        let mut original: Value = serde_json::from_reader(File::open(&timeline_path)?)?;
        original["recovery"] = timeline.clone();
        write_json(&timeline_path, &original)?;
    } else {
        write_json(&timeline_path, timeline)?;
    }
    Ok(count)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Record {
    pub id: String,
    pub title: String,
    pub count: u64,
    first_at: u64,
    last_at: u64,
    image_count: usize,
    bytes: u64,
    schema_version: u8,
    app_version: String,
    build: Value,
    first_details: Value,
    last_details: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_recovery_result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_recovery_result: Option<Value>,
}

impl Record {
    fn kind(&self) -> Option<&str> {
        // Older eventUnread captures acquired a kind only on a later occurrence.
        self.last_details["kind"]
            .as_str()
            .or_else(|| self.first_details["kind"].as_str())
    }

    pub(super) fn is_collection(&self) -> bool {
        self.kind() == Some("collectionSample")
    }

    fn event_sample(&self) -> bool {
        self.kind() == Some("eventSample")
    }

    fn recognition_sample(&self) -> bool {
        matches!(
            self.kind(),
            Some("eventSample" | "eventUnread" | "ocrFallback")
        )
    }

    fn is_normal_event_sample(&self) -> bool {
        self.event_sample()
            && matches!(
                self.first_details.get("sample").and_then(Value::as_str),
                Some("foldedTitle" | "confirmation")
            )
    }

    fn summary(&self) -> Value {
        let first = &self.first_details;
        let last = &self.last_details;
        let task = first.get("task").unwrap_or(&last["task"]);
        let season = task["season"].as_str().or_else(|| first["season"].as_str());
        let mut attempts = Vec::new();
        for attempt in last["recoveryAttempts"].as_array().into_iter().flatten() {
            let Some(label) = recovery_attempt(attempt) else {
                continue;
            };
            if let Some((previous, count)) = attempts.last_mut()
                && *previous == label
            {
                *count += 1;
            } else {
                attempts.push((label, 1));
            }
        }
        let evidence = &last["evidenceFrames"];
        json!({
            "problem": self.problem(),
            "map": task["map"],
            "season": match season { Some("Unspecified") => Some("常规"), other => other },
            "cultivation": task["cultivation"],
            "page": self.incident_page().map(page_name),
            "operation": readable_action(first["action"].as_str().or_else(|| first["lastAction"].as_str())),
            "attempts": attempts,
            "roles": evidence,
            "recovering": last["recoveryEpisode"] == true && !last["finishedMs"].is_u64(),
            "technical": {
                "kind": self.kind(), "reason": first["reason"], "endReason": last["endReason"],
                "action": first["action"].as_str().or_else(|| first["lastAction"].as_str()),
                "recoveryAttempts": last["recoveryAttempts"],
            },
        })
    }

    fn incident_page(&self) -> Option<PageId> {
        let first = &self.first_details;
        [
            &first["evidenceFrames"]["failure"]["pageId"],
            &first["fromPageId"],
            &first["pageId"],
            &first["evidenceFrames"]["before"]["pageId"],
        ]
        .into_iter()
        .filter_map(|value| PageId::from_raw(value.as_u64()?.try_into().ok()?))
        .find(|page| *page != PageId::Unknown)
    }

    fn problem(&self) -> &str {
        if self.event_sample()
            && self.first_details["sample"] == "optionVariant"
            && self.first_details["outcome"] == "waiting"
        {
            return "事件选项变体 · 识别时采样";
        }
        match self.first_details["reason"].as_str() {
            Some("Watchdog" | "StalledInDebug" | "ActionNeedsUser") => "画面或操作长时间没有推进",
            Some("StaticUnknown" | "UnknownInDebug") => "无法识别当前画面",
            Some("RepeatedPageLoop") => "页面反复往返",
            Some("RecoveryExhausted") => "多次脱困后仍无法继续",
            _ => &self.title,
        }
    }

    fn run_scope(&self) -> Option<(&str, u64)> {
        let first = &self.first_details;
        Some((first["sessionId"].as_str()?, first["runStartUs"].as_u64()?))
    }
}

fn readable_action(tag: Option<&str>) -> Option<&'static str> {
    let tag = tag?;
    ActionTag::ALL
        .iter()
        .copied()
        .find(|action| format!("{action:?}") == tag)
        .map(action_label)
}

fn recovery_attempt(attempt: &Value) -> Option<String> {
    if let Some(action) = readable_action(attempt["action"].as_str()) {
        let delivery = match attempt["delivery"].as_str() {
            Some("Sent") => "（已送达）",
            Some("NotSent") => "（未送达）",
            Some("DeliveryUnknown") => "（送达未核实）",
            Some("TimedOut") => "（送达超时，结果未核实）",
            _ => "",
        };
        return Some(format!("{action}{delivery}"));
    }
    if let Some(reason) = attempt["reason"].as_str() {
        return Some(
            match reason {
                "ClearRecognition" | "RecheckFrame" => "重新识别画面",
                _ => "尝试自动脱困",
            }
            .into(),
        );
    }
    if attempt["handlerAvailable"] == false {
        return Some("当前无法自动重启游戏".into());
    }
    if attempt["launchReported"] == true {
        return Some("游戏已启动，等待核实能否继续".into());
    }
    if attempt["gameClosed"] == true {
        return Some("已关闭游戏，尝试重新启动".into());
    }
    if attempt["retryScheduled"] == true {
        return Some("准备再次尝试重启游戏".into());
    }
    None
}

impl Store {
    pub(crate) fn new(diagnostics: PathBuf) -> Self {
        Self {
            directory: diagnostics.join("automatic"),
        }
    }

    pub(super) fn record(
        &self,
        key: &str,
        title: &str,
        time: u64,
        details: Value,
        write_evidence: impl FnOnce(&Path) -> Result<usize>,
    ) -> Result<Record> {
        self.record_capture(key, title, time, details, |directory, _| {
            write_evidence(directory)
        })
    }

    fn record_capture(
        &self,
        key: &str,
        title: &str,
        time: u64,
        details: Value,
        write_evidence: impl FnOnce(&Path, Option<usize>) -> Result<usize>,
    ) -> Result<Record> {
        fs::create_dir_all(&self.directory)?;
        let _guard = self.lock()?;
        let id = record_id(key);
        let destination = self.directory.join(&id);
        if destination.exists() {
            let mut record = self.read(&id)?;
            if details["recoveryEpisode"] == true {
                record.image_count = write_evidence(&destination, Some(record.image_count))?;
                record.bytes = evidence_bytes(&destination)?;
                record.last_at = record.last_at.max(time);
                record.last_details = details;
                write_json(&destination.join(MANIFEST), &record)?;
                self.trim(&record)?;
                return Ok(record);
            }
            let previous_kind = record.kind().map(str::to_owned);
            record.count = record.count.saturating_add(1);
            if time >= record.last_at {
                record.last_at = time;
                record.last_details = details;
                record.last_recovery_result = None;
            }
            record.first_at = record.first_at.min(time);
            write_json(&destination.join(MANIFEST), &record)?;
            if previous_kind.as_deref() != record.kind() {
                self.trim(&record)?;
            }
            return Ok(record);
        }
        let staged = tempfile::Builder::new()
            .prefix("pending-")
            .tempdir_in(&self.directory)?;
        let image_count = write_evidence(staged.path(), None)?;
        let bytes = evidence_bytes(staged.path())?;
        let record = Record {
            id,
            title: title.into(),
            count: 1,
            first_at: time,
            last_at: time,
            image_count,
            bytes,
            schema_version: 1,
            app_version: env!("CARGO_PKG_VERSION").into(),
            build: portable_build(),
            first_details: details.clone(),
            last_details: details,
            first_recovery_result: None,
            last_recovery_result: None,
        };
        write_json(&staged.path().join(MANIFEST), &record)?;
        fs::rename(staged.path(), destination)?;
        self.trim(&record)?;
        Ok(record)
    }

    pub(crate) fn list(&self) -> Result<Value> {
        let entries: Vec<_> = if self.directory.is_dir() {
            let _guard = self.lock()?;
            self.records()?.into_iter().filter(|record| !record.is_normal_event_sample()).map(|record| json!({
                "id": record.id, "title": record.title, "count": record.count,
                "kind": if record.is_collection() { "collection" } else { "diagnostic" },
                "outcome": record.last_details.get("outcome"),
                "category": record.first_details.get("category"),
                "pageId": record.first_details.get("pageId"),
                "firstAt": record.first_at, "lastAt": record.last_at, "imageCount": record.image_count,
                "canExportRun": record.run_scope().is_some() && !record.is_collection(),
                "summary": (!record.is_collection()).then(|| record.summary()),
                "recoveryOutcome": recovery_label(&record.last_details).or_else(|| record.last_recovery_result.as_ref().and_then(|result| result["detail"].as_str())),
            })).collect()
        } else {
            Vec::new()
        };
        Ok(json!(entries))
    }

    pub(crate) fn stability(&self) -> Result<Value> {
        if !self.directory.is_dir() {
            return Ok(stability_summary(&[]));
        }
        let _guard = self.lock()?;
        Ok(stability_summary(&self.records()?))
    }

    pub(crate) fn preview(&self, id: &str, index: usize) -> Result<Value> {
        let _guard = self.lock()?;
        let record = self.read(id)?;
        if index >= record.image_count {
            bail!("该诊断没有这张原图");
        }
        let source = self.directory.join(id);
        let image = fs::read(source.join(image_name(index)))?;
        let details = File::open(source.join(frame_name(index)))
            .ok()
            .and_then(|file| serde_json::from_reader::<_, Value>(file).ok());
        Ok(
            json!({"image": format!("data:image/png;base64,{}", STANDARD.encode(image)), "details": details}),
        )
    }

    pub(crate) fn export(&self, id: &str) -> Result<PathBuf> {
        let _guard = self.lock()?;
        let record = self.read(id)?;
        self.export_zip(&format!("Sugar-diagnostic-{id}"), &[record], false)
    }

    pub(crate) fn export_run(&self, id: &str) -> Result<PathBuf> {
        let _guard = self.lock()?;
        let record = self.read(id)?;
        let scope = record
            .run_scope()
            .filter(|_| !record.is_collection())
            .ok_or_else(|| anyhow::anyhow!("这条诊断没有可核实的运行归属，可单独导出。"))?;
        let mut records = self.records()?;
        records.retain(|record| {
            record.run_scope() == Some(scope)
                && !record.is_collection()
                && !record.is_normal_event_sample()
        });
        records.reverse();
        let first = records
            .first()
            .ok_or_else(|| anyhow::anyhow!("这次运行没有保留的异常记录。"))?;
        self.export_zip(
            &format!("Sugar-diagnostic-run-{}", first.id),
            &records,
            true,
        )
    }

    fn export_zip(&self, name: &str, records: &[Record], run: bool) -> Result<PathBuf> {
        let exports = self
            .directory
            .parent()
            .expect("automatic has a parent")
            .join("exports");
        fs::create_dir_all(&exports)?;
        let mut staged = tempfile::NamedTempFile::new_in(&exports)?;
        let mut writer = ZipWriter::new(staged.as_file_mut());
        let plain = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let png = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        if run {
            writer.start_file("run.json", plain)?;
            serde_json::to_writer_pretty(
                &mut writer,
                &json!({
                    "scope": "retainedIncidents",
                    "incidentCount": records.len(),
                    "incidents": records.iter().map(|record| &record.id).collect::<Vec<_>>(),
                    "logs": "incident timelines",
                }),
            )?;
        }
        for record in records {
            let source = self.directory.join(&record.id);
            let prefix = if run {
                format!("{}/", record.id)
            } else {
                String::new()
            };
            for file in [MANIFEST.to_owned(), "timeline.json".to_owned()]
                .into_iter()
                .chain(
                    (0..record.image_count)
                        .flat_map(|index| [image_name(index), frame_name(index)]),
                )
            {
                let path = source.join(&file);
                if !fs::symlink_metadata(&path)?.file_type().is_file() {
                    bail!("诊断附件不是普通文件");
                }
                let mut file_data = File::open(path)?;
                if file.ends_with(".png") {
                    writer.start_file(format!("{prefix}{file}"), png)?;
                    io::copy(&mut file_data, &mut writer)?;
                } else {
                    let mut value = serde_json::from_reader(file_data)?;
                    scrub_export(&mut value);
                    writer.start_file(format!("{prefix}{file}"), plain)?;
                    serde_json::to_writer_pretty(&mut writer, &value)?;
                    writer.write_all(b"\n")?;
                }
            }
        }
        writer.finish()?;
        staged.as_file().sync_all()?;
        let target = exports.join(format!("{name}.zip"));
        staged.persist(&target)?;
        Ok(target)
    }

    fn lock(&self) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join(".lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn read(&self, id: &str) -> Result<Record> {
        if !valid_id(id) {
            bail!("无效的诊断编号");
        }
        let source = self.directory.join(id);
        if !fs::symlink_metadata(&source)?.file_type().is_dir() {
            bail!("诊断记录已不可用");
        }
        let record: Record = serde_json::from_reader(File::open(source.join(MANIFEST))?)?;
        if record.id != id || record.image_count > 12 {
            bail!("无效的诊断清单");
        }
        Ok(record)
    }

    fn records(&self) -> Result<Vec<Record>> {
        let mut records = Vec::new();
        for file in fs::read_dir(&self.directory)? {
            let file = file?;
            if file.file_type()?.is_dir()
                && let Some(id) = file.file_name().to_str()
                && valid_id(id)
                && let Ok(record) = self.read(id)
            {
                records.push(record);
            }
        }
        records
            .sort_unstable_by_key(|record| (std::cmp::Reverse(record.last_at), record.id.clone()));
        Ok(records)
    }

    fn trim(&self, current: &Record) -> Result<()> {
        let mut records = self.records()?;
        let training = current.recognition_sample();
        let collection = current.is_collection();
        records.retain(|record| {
            record.recognition_sample() == training && record.is_collection() == collection
        });
        let (max_records, max_bytes) = if collection {
            (MAX_COLLECTION_RECORDS, MAX_COLLECTION_BYTES)
        } else if training {
            (MAX_EVENT_SAMPLES, MAX_EVENT_SAMPLE_BYTES)
        } else {
            (MAX_RECORDS, MAX_BYTES)
        };
        let mut bytes: u64 = records.iter().map(|record| record.bytes).sum();
        while records.len() > max_records || bytes > max_bytes {
            let Some(oldest) = records.iter().rposition(|record| record.id != current.id) else {
                break;
            };
            let outdated = records.remove(oldest);
            fs::remove_dir_all(self.directory.join(&outdated.id))?;
            bytes -= outdated.bytes;
        }
        Ok(())
    }
}

fn scrub_export(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for field in [
                "driverError",
                "rejection",
                "serial",
                "adbSerial",
                "deviceSerial",
                "deviceAddress",
                "adbPath",
                "localPath",
                "privatePath",
            ] {
                fields.remove(field);
            }
            if matches!(
                fields.get("kind").and_then(Value::as_str),
                Some("connection" | "control" | "error" | "diagnostic")
            ) {
                fields.remove("detail");
            }
            fields.values_mut().for_each(scrub_export);
        }
        Value::Array(items) => items.iter_mut().for_each(scrub_export),
        Value::String(value)
            if value.as_bytes().windows(3).any(|part| {
                part[0].is_ascii_alphabetic() && part[1] == b':' && matches!(part[2], b'\\' | b'/')
            }) || [
                "\\\\",
                "file://",
                "/home/",
                "/Users/",
                "/data/",
                "127.0.0.1:",
            ]
            .iter()
            .any(|path| value.contains(path)) =>
        {
            *value = "已省略本机信息".into();
        }
        _ => {}
    }
}

fn stability_summary(records: &[Record]) -> Value {
    let mut episodes = 0u64;
    let mut automatic = 0u64;
    let mut automatic_verified = 0u64;
    let mut automatic_resolved = 0u64;
    let mut elapsed = 0u64;
    let mut elapsed_count = 0u64;
    let mut outcomes = [0u64; 5];
    let mut hotspots = BTreeMap::new();
    for record in records {
        let details = &record.last_details;
        if details["recoveryEpisode"] != true {
            continue;
        }
        episodes += 1;
        let attempted = details["recoveryAttempts"]
            .as_array()
            .is_some_and(|attempts| {
                attempts.iter().any(|attempt| {
                    attempt["action"].is_string()
                        || attempt["reason"].is_string()
                        || attempt["ticket"].is_u64()
                })
            });
        automatic += u64::from(attempted);
        let outcome = match details["recoveryOutcome"].as_str() {
            Some("resumedOriginalRound") => 0,
            Some("roundRestarted") => 1,
            Some("gameRestarted") => 2,
            Some("manualTakeover") => 3,
            _ => 4,
        };
        outcomes[outcome] += 1;
        automatic_verified += u64::from(attempted && outcome < 4);
        automatic_resolved += u64::from(attempted && outcome < 3);
        if let Some(ms) = details["elapsedMs"].as_u64() {
            elapsed = elapsed.saturating_add(ms);
            elapsed_count += 1;
        }
        let page = record.incident_page().map_or("未知画面", page_name);
        *hotspots.entry((page, record.problem())).or_insert(0u64) += 1;
    }
    let hotspot = hotspots
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|((page, reason), count)| json!({"page": page, "reason": reason, "count": count}));
    json!({
        "episodes": episodes,
        "automatic": automatic,
        "automaticVerified": automatic_verified,
        "automaticResolved": automatic_resolved,
        "resumed": outcomes[0],
        "roundRestarts": outcomes[1],
        "gameRestarts": outcomes[2],
        "manualTakeovers": outcomes[3],
        "unknown": outcomes[4],
        "elapsedMs": (elapsed_count > 0).then_some(elapsed),
        "elapsedCount": elapsed_count,
        "hotspot": hotspot,
    })
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
}

fn portable_build() -> Value {
    let release = std::env::current_exe().ok().and_then(|exe| {
        let file = File::open(exe.with_file_name("release.json")).ok()?;
        serde_json::from_reader::<_, Value>(file).ok()
    });
    let release = release.unwrap_or_default();
    let commit = release["commit"]
        .as_str()
        .or(option_env!("SUGAR_APP_COMMIT"));
    if release.is_null() && commit.is_none() {
        return Value::Null;
    }
    json!({
        "channel": release["channel"], "testBuild": release["test_build"],
        "commit": commit, "baseCommit": release["base_commit"], "worktreeSha256": release["worktree_sha256"],
        "exeSha256": release["exe_sha256"],
    })
}

fn evidence_bytes(directory: &Path) -> io::Result<u64> {
    fs::read_dir(directory)?.try_fold(0, |total, file| {
        let file = file?;
        if file.file_name() == MANIFEST {
            Ok(total)
        } else {
            Ok(total + file.metadata()?.len())
        }
    })
}

pub(super) fn recovery_label(details: &Value) -> Option<&'static str> {
    Some(match details["recoveryOutcome"].as_str()? {
        "resumedOriginalRound" => "已恢复原局",
        "roundRestarted" => "已重新开局",
        "gameRestarted" => "重启游戏后已恢复刷档",
        "manualTakeover" => "已暂停，等待接管",
        "unknown" => "恢复结果未知",
        _ => return None,
    })
}

pub(super) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    crate::settings::write_json_atomic(path, &bytes).map_err(anyhow::Error::msg)
}

fn image_name(index: usize) -> String {
    format!("frame-{:02}.png", index + 1)
}

fn frame_name(index: usize) -> String {
    format!("frame-{:02}.json", index + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::RuntimeEvent;

    #[test]
    fn diagnostic_list_describes_context_operations_and_evidence_roles() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().into());
        let record = store.record("first", "卡点已请求自动恢复", 1, json!({
            "kind": "repeatedPageLoop",
            "reason": "RepeatedPageLoop",
            "recoveryEpisode": true,
            "task": {"map": "裁决之沼泽", "season": "S3"},
            "lastAction": "ShopRefresh",
            "evidenceFrames": {"failure": {"pageId": 5, "index": 1}, "before": {"pageId":22,"index":0}},
        }), |_| Ok(0)).unwrap();
        store.record("first", "页面反复往返", 2, json!({
            "kind": "repeatedPageLoop",
            "recoveryEpisode": true,
            "finishedMs": 1000,
            "recoveryOutcome": "resumedOriginalRound",
            "task": {"map": "changed"},
            "evidenceFrames": {"before": {"index":0}, "failure":{"index":1}, "after":{"index":2}},
            "recoveryAttempts": [
                {"action":"RecoveryBack", "delivery":"Sent"}, {"action":"RecoveryBack", "delivery":"Sent"},
                {"action":"RecoveryBack", "delivery":"DeliveryUnknown"}, {"action":"RecoveryBack", "delivery":"TimedOut"},
            ],
        }), |_| Ok(0)).unwrap();
        let entries = store.list().unwrap();
        let row = &entries[0];
        assert_eq!(row["id"], record.id);
        assert_eq!(row["count"], 1);
        assert_eq!(row["recoveryOutcome"], "已恢复原局");
        assert_eq!(row["summary"]["problem"], "页面反复往返");
        assert_eq!(row["summary"]["page"], "商店");
        assert_eq!(row["summary"]["map"], "裁决之沼泽");
        assert_eq!(row["summary"]["season"], "S3");
        assert_eq!(
            row["summary"]["operation"],
            action_label(ActionTag::ShopRefresh)
        );
        assert_eq!(
            row["summary"]["attempts"],
            json!([
                ["尝试返回（已送达）", 2],
                ["尝试返回（送达未核实）", 1],
                ["尝试返回（送达超时，结果未核实）", 1]
            ])
        );
        assert_eq!(row["summary"]["roles"]["after"]["index"], 2);
    }

    #[test]
    fn stability_counts_episodes_once_with_distinct_results_and_rate_basis() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().into());
        let put =
            |key, outcome, elapsed, attempts| {
                store.record(key, "反复往返", 1, json!({
                "recoveryEpisode": true, "recoveryOutcome": outcome, "elapsedMs": elapsed,
                "fromPageId": 22, "recoveryAttempts": attempts,
            }), |_| Ok(0)).unwrap();
            };
        let automatic = json!([{"action": "RecoveryBack", "delivery": "Sent"}]);
        put("a", "unknown", None, automatic.clone());
        put("a", "resumedOriginalRound", Some(1000), automatic.clone());
        put("b", "roundRestarted", Some(2000), automatic.clone());
        put("c", "gameRestarted", Some(3000), automatic.clone());
        put("d", "manualTakeover", Some(4000), json!([]));
        put("e", "unknown", None, automatic.clone());
        put("f", "manualTakeover", Some(5000), automatic);
        for kind in [
            "collectionSample",
            "eventSample",
            "ocrFallback",
            "qualifiedStop",
            "userPause",
        ] {
            store
                .record(kind, kind, 1, json!({"kind":kind}), |_| Ok(0))
                .unwrap();
        }
        let summary = store.stability().unwrap();
        assert_eq!(
            summary,
            json!({
                "episodes": 6, "automatic": 5, "automaticVerified": 4, "automaticResolved": 3,
                "resumed": 1, "roundRestarts": 1, "gameRestarts": 1, "manualTakeovers": 2,
                "unknown": 1, "elapsedMs": 15000, "elapsedCount": 5,
                "hotspot": {"page":"商店","reason":"反复往返","count":6},
            })
        );
    }

    #[test]
    fn run_export_includes_only_that_start_and_scrubs_transport_details() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().into());
        let archive = |session, run_start, key: &str, kind, outcome| {
            Evidence::Scene(Arc::new(DiagnosticIncident {
                key: key.into(),
                title: "卡点".into(),
                frames: vec![],
                details: json!({
                    "kind": kind, "runStartUs": run_start, "recoveryEpisode": kind == "pause",
                    "recoveryOutcome": outcome, "task": {"map": "裁决之沼泽", "season": "S3"},
                }),
            })).archive(&store, 1, json!({
                "sessionId":session, "environment":{"ocrBackend":"CPU"},
                "lastInput":{"action":"RecoveryBack", "report":"NotSent",
                    "driverError":r"C:\Users\Player\secret.txt",
                    "serial":"private-device", "reason":"transport 127.0.0.1:16384"},
                "recentSessionEvents":[{"kind":"connection","detail":"private-device","data":{"deviceSerial":"private-device"}}],
            })).unwrap()
        };
        let selected = archive("a", Some(10), "same", "pause", "unknown");
        let updated = archive("a", Some(10), "same", "pause", "resumedOriginalRound");
        let second = archive("a", Some(10), "other", "recoveryRequested", "unknown");
        let other_run = archive("a", Some(20), "same", "pause", "unknown");
        let other_connection = archive("b", Some(10), "same", "pause", "unknown");
        let sample = archive("a", Some(10), "sample", "collectionSample", "unknown");
        let older = archive("a", None, "legacy", "pause", "unknown");
        assert_eq!(selected.id, updated.id);
        assert_eq!(updated.count, 1);
        assert_eq!(
            store
                .list()
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .find(|record| record["id"] == older.id)
                .unwrap()["canExportRun"],
            false
        );
        assert!(store.export_run(&older.id).is_err());
        assert!(store.export_run(&sample.id).is_err());
        let path = store.export_run(&selected.id).unwrap();
        let mut zip = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
        let index: Value = serde_json::from_reader(zip.by_name("run.json").unwrap()).unwrap();
        let ids = index["incidents"].as_array().unwrap();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&json!(selected.id)) && ids.contains(&json!(second.id)));
        assert!(
            [other_run.id, other_connection.id, sample.id, older.id]
                .iter()
                .all(|id| !ids.contains(&json!(id)))
        );
        assert_eq!(zip.len(), 5);
        let timeline: Value = serde_json::from_reader(
            zip.by_name(&format!("{}/timeline.json", selected.id))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(timeline["environment"]["ocrBackend"], "CPU");
        assert_eq!(timeline["lastInput"]["report"], "NotSent");
        for secret in ["secret.txt", "private-device", "16384"] {
            assert!(!timeline.to_string().contains(secret));
        }
        let manifest: Record = serde_json::from_reader(
            zip.by_name(&format!("{}/manifest.json", selected.id))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            manifest.last_details["recoveryOutcome"],
            "resumedOriginalRound"
        );
        assert_eq!(manifest.first_details["task"]["season"], "S3");
    }

    #[test]
    fn event_sample_summary_relabels_waiting_without_changing_saved_or_exported_evidence() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().to_owned());
        let png = encode_png(&[0, 0, 0, 255], [1, 1]).unwrap();
        for (key, title, details, problem) in [
            (
                "old",
                "事件选项变体 · 仍在等待",
                json!({"kind":"eventSample", "sample":"optionVariant", "outcome":"waiting"}),
                "事件选项变体 · 识别时采样",
            ),
            (
                "new",
                "事件选项变体 · 识别时采样",
                json!({"kind":"eventSample", "sample":"optionVariant", "outcome":"waiting"}),
                "事件选项变体 · 识别时采样",
            ),
            (
                "stall",
                "卡点",
                json!({"kind":"recoveryRequested", "reason":"Watchdog", "outcome":"blocked"}),
                "画面或操作长时间没有推进",
            ),
            (
                "takeover",
                "需要人工接管",
                json!({"kind":"userPause", "outcome":"manualTakeover"}),
                "需要人工接管",
            ),
        ] {
            let record = store
                .record(key, title, 1, details.clone(), |directory| {
                    fs::write(directory.join(image_name(0)), &png)?;
                    write_json(&directory.join(frame_name(0)), &json!({"frame":1}))?;
                    write_json(&directory.join("timeline.json"), &json!({"sequence":[1]}))?;
                    Ok(1)
                })
                .unwrap();
            let manifest = store.directory.join(&record.id).join(MANIFEST);
            let original = fs::read(&manifest).unwrap();
            let list = store.list().unwrap();
            let row = list
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == record.id)
                .unwrap();
            assert_eq!(row["summary"]["problem"], problem);
            assert_eq!(store.preview(&record.id, 0).unwrap()["details"]["frame"], 1);

            let path = store.export(&record.id).unwrap();
            let mut zip = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
            let saved: Value = serde_json::from_reader(zip.by_name(MANIFEST).unwrap()).unwrap();
            assert_eq!(saved["title"], title);
            assert_eq!(saved["firstDetails"], details);
            let mut exported_png = Vec::new();
            io::Read::read_to_end(&mut zip.by_name(&image_name(0)).unwrap(), &mut exported_png)
                .unwrap();
            assert_eq!(exported_png, png);
            assert_eq!(fs::read(manifest).unwrap(), original);
        }
    }

    #[test]
    fn previously_saved_recovery_result_can_still_be_listed_and_exported() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().to_owned());
        let mut record = store
            .record(
                "legacy recovery",
                "过去的卡点",
                10,
                json!({"kind":"recoveryRequested"}),
                |directory| {
                    write_json(
                        &directory.join("timeline.json"),
                        &json!({"capture":"historical"}),
                    )?;
                    Ok(0)
                },
            )
            .unwrap();
        let result =
            json!({"detail":"恢复已提交","sessionId":"historical","data":{"succeeded":true}});
        record.first_recovery_result = Some(result.clone());
        record.last_recovery_result = Some(result.clone());
        write_json(&store.directory.join(&record.id).join(MANIFEST), &record).unwrap();
        assert_eq!(store.list().unwrap()[0]["recoveryOutcome"], "恢复已提交");
        let mut zip =
            zip::ZipArchive::new(File::open(store.export(&record.id).unwrap()).unwrap()).unwrap();
        let saved: Value = serde_json::from_reader(zip.by_name(MANIFEST).unwrap()).unwrap();
        assert_eq!(saved["firstRecoveryResult"], result);
        assert_eq!(saved["lastRecoveryResult"], result);
    }

    #[test]
    fn takeover_log_and_saved_frame_keep_the_specific_combat_reason() {
        use sugar_core::{EngineStep, FrameSnapshot, PageId, PauseReason};
        use sugar_runner::{Diagnosis, IncidentFrame, RunEvent};
        use sugar_vision::{FRAME_BYTES, RgbaFrame};

        let reason = "自律开关隐藏或被遮挡，等待动作结束";
        let frame = Arc::new(Diagnosis {
            frame: FrameSnapshot::known(1824, PageId::Battle),
            source_size: [1280, 720],
            proof: None,
            missing: vec![],
            input_rotation: None,
            ocr_available: false,
            evidence: Some(Arc::new(json!({"combatReason":reason}))),
            last_decision: None,
            transition: None,
            timing: None,
        });
        let log = RuntimeEvent::from_runner(RunEvent::Decision(
            EngineStep::HoldForUser(PauseReason::BattleTakeover),
            None,
            None,
            Some(frame.clone()),
        ))
        .unwrap();
        assert_eq!(log.kind, "pause");
        assert!(log.detail.contains(reason));
        assert_eq!(log.data["reason"], "BattleTakeover");
        assert_eq!(log.data["frame"]["evidence"]["combatReason"], reason);
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        let incident = Evidence::Scene(Arc::new(DiagnosticIncident {
            key: "battle-takeover".into(),
            title: log.detail,
            details: log.data,
            frames: vec![IncidentFrame {
                image: RgbaFrame::new(vec![73; FRAME_BYTES]).unwrap(),
                diagnosis: frame,
            }],
        }));
        let record = incident
            .archive(
                &store,
                1,
                json!({"priorInputs":[{"action":"FlashEffectChoose"}]}),
            )
            .unwrap();
        let dir = store.directory.join(record.id);
        let load = |file: &str| -> Value {
            serde_json::from_reader(File::open(dir.join(file)).unwrap()).unwrap()
        };
        let saved = load(&frame_name(0));
        assert_eq!(saved["sequence"], 1824);
        assert_eq!(saved["pageId"], 19);
        assert_eq!(saved["evidence"]["combatReason"], reason);
        assert_eq!(
            image::open(dir.join(image_name(0)))
                .unwrap()
                .into_rgba8()
                .get_pixel(0, 0)
                .0,
            [73; 4]
        );
        assert_eq!(
            load("timeline.json")["priorInputs"][0]["action"],
            "FlashEffectChoose"
        );
    }

    #[test]
    fn loop_archive_preserves_page_pixels_and_ocr_and_deduplicates_repeats() {
        use sugar_core::{FrameSnapshot, PageId};
        use sugar_runner::{Diagnosis, IncidentFrame};
        use sugar_vision::{FRAME_BYTES, RgbaFrame};

        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        let incident = Arc::new(DiagnosticIncident {
            key: "S4:repeatedPageLoop:a:b".into(),
            title: "页面反复往返，已触发脱困".into(),
            details: json!({"kind": "repeatedPageLoop"}),
            frames: [
                (PageId::CardOffer, "卡牌奖励"),
                (PageId::Confirmation, "确定要跳过吗？"),
                (PageId::CardOffer, "卡牌奖励"),
            ]
            .into_iter()
            .enumerate()
            .map(|(index, (page, text))| {
                let marker = index as u8 + 1;
                let mut pixels = vec![0; FRAME_BYTES];
                pixels[0] = marker;
                IncidentFrame {
                    image: RgbaFrame::new(pixels).unwrap(),
                    diagnosis: Arc::new(Diagnosis {
                        frame: FrameSnapshot::known(u64::from(marker), page),
                        source_size: [1280, 720],
                        proof: None,
                        missing: Vec::new(),
                        input_rotation: None,
                        ocr_available: true,
                        evidence: Some(Arc::new(json!({"ocrLines": [text]}))),
                        last_decision: None,
                        transition: None,
                        timing: None,
                    }),
                }
            })
            .collect(),
        });
        let first = Evidence::Scene(Arc::clone(&incident))
            .archive(&store, 10, json!({"test": "first"}))
            .unwrap();
        assert_eq!(first.image_count, 3);
        let second = Evidence::Scene(incident)
            .archive(&store, 11, json!({"test": "repeat"}))
            .unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(second.count, 2);
        assert_eq!(store.records().unwrap().len(), 1);
        let path = store.directory.join(&first.id);
        for index in 0..3 {
            let description: Value =
                serde_json::from_reader(File::open(path.join(frame_name(index))).unwrap()).unwrap();
            let expected_text = if index == 1 {
                "确定要跳过吗？"
            } else {
                "卡牌奖励"
            };
            assert_eq!(description["evidence"]["ocrLines"], json!([expected_text]));
            let pixels = image::open(path.join(image_name(index)))
                .unwrap()
                .into_rgba8();
            assert_eq!(pixels.get_pixel(0, 0).0, [index as u8 + 1, 0, 0, 0]);
        }
        let timeline: Value =
            serde_json::from_reader(File::open(path.join("timeline.json")).unwrap()).unwrap();
        assert_eq!(timeline["test"], "first");
    }

    #[test]
    fn history_hides_old_normal_event_samples_only() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        for sample in ["foldedTitle", "confirmation", "missedText"] {
            store
                .record(
                    sample,
                    sample,
                    1,
                    json!({"kind": "eventSample", "sample": sample}),
                    |_| Ok(0),
                )
                .unwrap();
        }
        store
            .record("stuck", "卡点", 2, json!({}), |_| Ok(0))
            .unwrap();
        let list = store.list().unwrap();
        let entries = list.as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["title"], "卡点");
        assert_eq!(entries[1]["title"], "missedText");
        assert_eq!(store.records().unwrap().len(), 4);
    }

    #[test]
    fn legacy_event_unread_uses_latest_kind_without_rewriting_first_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        let key = "legacy:eventUnread:01";
        let original = json!({"issue":"UnknownOrder","samples":3});
        let first = store
            .record(key, "事件反复读不清", 1, original.clone(), |_| Ok(0))
            .unwrap();
        store
            .record(
                key,
                "事件反复读不清",
                2,
                json!({"kind":"eventUnread","outcome":"waiting"}),
                |_| panic!("duplicate capture"),
            )
            .unwrap();
        let current = store.read(&first.id).unwrap();
        assert_eq!(current.first_details, original);
        assert_eq!(current.count, 2);
        assert!(current.recognition_sample());
        let mut fallback = current;
        std::mem::swap(&mut fallback.first_details, &mut fallback.last_details);
        assert!(fallback.recognition_sample());
    }

    #[test]
    fn compensated_reads_and_waits_do_not_evict_or_count_as_blockages() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        store
            .record(
                "stall",
                "卡点",
                1,
                json!({"kind":"recoveryRequested","outcome":"blocked"}),
                |_| Ok(0),
            )
            .unwrap();
        for n in 0..=MAX_RECORDS {
            let (kind, outcome) = if n % 2 == 0 {
                ("ocrFallback", "advanced")
            } else {
                ("eventUnread", "waiting")
            };
            store
                .record(
                    &format!("sample-{n}"),
                    "识别样本",
                    n as u64 + 2,
                    json!({"kind":kind,"outcome":outcome}),
                    |_| Ok(0),
                )
                .unwrap();
        }
        let list = store.list().unwrap();
        let entries = list.as_array().unwrap();
        assert_eq!(entries.len(), MAX_RECORDS + 2);
        assert_eq!(
            entries.iter().filter(|e| e["outcome"] == "blocked").count(),
            1
        );
        assert_eq!(entries.last().unwrap()["count"], 1);
    }

    #[test]
    fn event_samples_have_a_separate_retention_budget_from_failures() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        let failure = store
            .record("failure", "卡点", 0, json!({}), |_| Ok(0))
            .unwrap();
        for index in 0..=MAX_EVENT_SAMPLES {
            store
                .record(
                    &format!("sample-{index}"),
                    "事件样本",
                    index as u64 + 1,
                    json!({"kind":"eventSample"}),
                    |_| Ok(0),
                )
                .unwrap();
        }
        let entries = store.records().unwrap();
        assert_eq!(
            entries
                .iter()
                .filter(|record| record.event_sample())
                .count(),
            MAX_EVENT_SAMPLES
        );
        assert!(entries.iter().any(|record| record.id == failure.id));
        let repeated = store
            .record(
                "sample-1",
                "事件样本",
                MAX_EVENT_SAMPLES as u64 + 2,
                json!({"kind":"eventSample"}),
                |_| panic!("repeated event samples only update the manifest"),
            )
            .unwrap();
        assert_eq!(repeated.count, 2);
        let legacy = store
            .record("legacy", "旧记录", 1, json!({}), |_| Ok(0))
            .unwrap();
        store
            .record(
                "legacy",
                "事件未读",
                MAX_EVENT_SAMPLES as u64 + 3,
                json!({"kind":"eventUnread"}),
                |_| panic!("keep original evidence"),
            )
            .unwrap();
        let entries = store.records().unwrap();
        assert_eq!(
            entries.iter().filter(|r| r.recognition_sample()).count(),
            MAX_EVENT_SAMPLES
        );
        assert!(entries.iter().any(|r| r.id == legacy.id && r.count == 2));
        assert!(entries.iter().any(|r| r.id == failure.id));
    }

    #[test]
    fn collection_is_listed_separately_and_does_not_replace_diagnostics() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        store
            .record("stall", "卡点", 1, json!({}), |_| Ok(0))
            .unwrap();
        let details = json!({"kind":"collectionSample", "category":"奖励", "pageId":28});
        let record = store
            .record(
                "collection:cards",
                "卡牌奖励",
                2,
                details.clone(),
                |_| Ok(1),
            )
            .unwrap();
        let repeat = store
            .record("collection:cards", "卡牌奖励", 3, details, |_| {
                panic!("该画面已采集")
            })
            .unwrap();
        assert_eq!(record.id, repeat.id);
        let list = store.list().unwrap();
        assert_eq!(list[0]["count"], 2);
        assert_eq!(list[0]["kind"], "collection");
        assert_eq!(list[0]["category"], "奖励");
        assert_eq!(list[0]["pageId"], 28);
        assert_eq!(list[1]["kind"], "diagnostic");
        assert_eq!(list[1]["title"], "卡点");
    }

    #[test]
    fn repeats_update_one_record_and_export_original_evidence_with_current_count() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        let once = store
            .record(
                "s4:shop:refresh",
                "商店刷新循环",
                100,
                json!({"attempt": 3}),
                |directory| {
                    write_json(
                        &directory.join("timeline.json"),
                        &json!({"decisions": ["刷新", "取消"]}),
                    )?;
                    Ok(0)
                },
            )
            .unwrap();
        for at in 101..=109 {
            let same = store
                .record(
                    "s4:shop:refresh",
                    "商店刷新循环",
                    at,
                    json!({"attempt": at}),
                    |_| {
                        panic!("a repeated incident must not encode or save frames again");
                    },
                )
                .unwrap();
            assert_eq!(same.id, once.id);
        }
        let entries = store.records().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            (entries[0].count, entries[0].first_at, entries[0].last_at),
            (10, 100, 109)
        );
        let exported = store.export(&once.id).unwrap();
        let mut zip = zip::ZipArchive::new(fs::File::open(exported).unwrap()).unwrap();
        let entry: Record = serde_json::from_reader(zip.by_name("manifest.json").unwrap()).unwrap();
        assert_eq!(entry.count, 10);
        let timeline: Value =
            serde_json::from_reader(zip.by_name("timeline.json").unwrap()).unwrap();
        assert_eq!(timeline["decisions"], json!(["刷新", "取消"]));
        assert!(store.preview("../outside", 0).is_err());
    }
}
