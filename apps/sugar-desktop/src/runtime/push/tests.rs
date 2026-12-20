use super::*;
use crate::runtime::tests::runner_status;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
};
use sugar_runner::StatisticsSnapshot;

fn running() -> RunStatus {
    let mut s = runner_status(RunState::Running, Vec::new());
    s.statistics.elapsed_ms = Some(7261000);
    s
}

fn settle(s: &mut RunStatus, storage: Value, required: bool) {
    let record = json!({"number":1,"mode":"S3","map":"裁决之沼","startedAtMs":1,"elapsedMs":1122000,
        "result":"completed","storage":storage,"groups":[{"label":"装备","required":required,"total":1,"remaining":0}],
        "targets":[],"removed":0,"copied":0});
    s.statistics = StatisticsSnapshot::from_archive(
        &serde_json::to_vec(&json!({"version":1,"rounds":[record],"unfinished":null})).unwrap(),
    )
    .unwrap();
    s.statistics.elapsed_ms = Some(7261000);
    s.qualified_saves = u16::from(storage == "qualified");
}
fn enabled() -> PushPlus {
    let mut service = PushPlus::open(PathBuf::new(), true);
    Arc::get_mut(service.config.get_mut().unwrap())
        .unwrap()
        .options
        .enabled = true;
    service
}

#[test]
fn push_saved_requires_actual_retention_and_an_explicit_requirement() {
    let service = enabled();
    for (storage, required, notify) in [
        (Value::Null, true, false),
        (json!("discarded"), true, false),
        (json!("kept"), true, false),
        (json!("qualified"), false, false),
        (json!("qualified"), true, true),
    ] {
        let mut notices = Notices::default();
        let mut s = running();
        settle(&mut s, storage, required);
        let event = notices.next(&s, &service);
        assert_eq!(event.is_some(), notify);
        if let Some((_, message)) = event {
            assert_eq!(message.0, "达标存档已获得");
            assert!(message.1.contains("S3 · 裁决之沼") && message.1.contains("00:18:42"));
        }
        assert!(notices.next(&s, &service).is_none());
        s.state = RunState::Idle;
        assert!(Notices::default().next(&s, &service).is_none());
        s.qualified_saves = 0;
        s.state = RunState::Running;
        assert!(notices.next(&s, &service).is_none());
    }
}

#[test]
fn push_completion_merges_last_save_only_at_real_stop() {
    for stop in [
        EntryStop::QualifiedSaves(1),
        EntryStop::Consecutive(1),
        EntryStop::GoalsCollected,
    ] {
        let service = enabled();
        let mut n = Notices::default();
        let mut s = running();
        settle(&mut s, json!("qualified"), true);
        s.entry_stop = Some(stop);
        s.qualified_limit = 1;
        s.consecutive_limit = 1;
        assert!(n.next(&s, &service).is_none());
        s.state = RunState::Paused;
        s.pause = Some(PauseReason::RunComplete);
        let (_, message) = n.next(&s, &service).unwrap();
        assert_eq!(message.0, "刷取任务已完成");
        assert!(message.1.contains("已留档") && message.1.contains("02:01:01"));
        assert!(n.next(&s, &service).is_none());
        let mut options = lock(&service.config).options;
        options.complete = false;
        *lock(&service.config) = Arc::new(Config {
            options,
            ..Default::default()
        });
        assert_eq!(
            Notices::default().next(&s, &service).unwrap().1.0,
            "达标存档已获得"
        );
    }
}

#[test]
fn y10_repeat_stall_after_confirmed_game_progress_needs_a_new_notice() {
    use sugar_core::{FrameSnapshot, PageId};
    let service = enabled();
    let mut notices = Notices::default();
    let mut s = running();
    for (sec, page, paused, send) in [
        (10, PageId::Shop, true, true),
        (11, PageId::Shop, true, false),
        (12, PageId::Shop, false, false),
        (13, PageId::Confirmation, false, false),
        (14, PageId::Shop, true, false),
        (15, PageId::Safety, false, false),
        (16, PageId::Route, false, false),
        (25, PageId::Battle, false, false),
        (260, PageId::Safety, true, true),
        (261, PageId::Safety, true, false),
    ] {
        s.page = Some(FrameSnapshot::known(sec, page));
        s.confirmed_run_page = (!sugar_core::is_interrupt_page(page) && sec != 15).then_some(page);
        s.statistics.elapsed_ms = Some(sec * 1000);
        s.state = if paused {
            RunState::Paused
        } else {
            RunState::Running
        };
        s.pause = paused.then_some(PauseReason::QualifiedStall);
        assert_eq!(notices.next(&s, &service).is_some(), send, "{sec}s");
    }
}

#[test]
fn y10_same_page_requires_verified_progress_to_repeat_takeover() {
    use sugar_core::{BoardFingerprint, EngineStep, FrameSnapshot, PageId, WaitReason};
    let service = enabled();
    for (board, receipt, confirmed, stale, repeat) in [
        (Some(1), false, true, false, false),
        (None, false, true, false, false),
        (Some(2), false, false, false, false),
        (Some(2), false, true, false, true),
        (None, true, false, true, false),
        (None, true, false, false, true),
    ] {
        let mut notices = Notices::default();
        let mut s = running();
        for sec in [10, 12, 20, 100, 101] {
            let progress = sec == 20;
            let paused = sec == 10 || sec >= 100;
            s.state = if paused {
                RunState::Paused
            } else {
                RunState::Running
            };
            s.pause = paused.then_some(PauseReason::QualifiedStall);
            let page = if progress && receipt {
                PageId::Confirmation
            } else {
                PageId::Event
            };
            let frame = FrameSnapshot::known(sec, page);
            s.page = Some(frame);
            s.confirmed_run_page = (!progress || confirmed).then_some(page);
            s.diagnosis = Some(Arc::new(sugar_runner::Diagnosis {
                frame,
                transition: None,
                source_size: [1280, 720],
                proof: None,
                missing: vec![],
                input_rotation: None,
                ocr_available: true,
                evidence: None,
                timing: None,
                last_decision: Some(Arc::new(sugar_runner::FrameDecision {
                    sequence: sec - u64::from(progress && stale),
                    verified_event_board: if progress { board } else { Some(1) }
                        .map(BoardFingerprint),
                    confirmed_receipt: progress && receipt,
                    domain: sugar_core::round::DecisionDomain::Modal,
                    step: EngineStep::Wait(WaitReason::Idle),
                    modal_evidence: None,
                })),
            }));
            assert_eq!(
                notices.next(&s, &service).is_some(),
                sec == 10 || (sec == 100 && repeat)
            );
        }
    }
}

#[test]
fn y10_two_completed_runs_with_coalesced_idle_and_equal_limits() {
    let service = enabled();
    let mut notices = Notices::default();
    for start in [100, 200, 300] {
        let mut s = running();
        s.run_start_us = Some(start);
        s.statistics.elapsed_ms = Some(0);
        assert!(notices.next(&s, &service).is_none());
        if start == 300 {
            settle(&mut s, json!("qualified"), true);
        }
        s.entry_stop = Some(EntryStop::Consecutive(1));
        s.consecutive_limit = 1;
        assert!(notices.next(&s, &service).is_none());
        s.state = RunState::Paused;
        s.pause = Some(PauseReason::RunComplete);
        let (_, message) = notices
            .next(&s, &service)
            .unwrap_or_else(|| panic!("missing task {start}"));
        assert_eq!(message.0, "刷取任务已完成");
        assert_eq!(message.1.contains("已留档"), start == 300);
        assert!(notices.next(&s, &service).is_none());
    }
}

#[test]
fn push_only_target_takeovers_once_across_repeated_frames_and_resume() {
    let service = enabled();
    let mut n = Notices::default();
    let mut s = running();
    for reason in [
        PauseReason::OctopusTargetFound,
        PauseReason::S3Qualified,
        PauseReason::S5QualifiedFinalShop,
        PauseReason::QualifiedStall,
        PauseReason::QualifiedCollapse,
    ] {
        s.state = RunState::Paused;
        s.pause = Some(reason);
        let (_, msg) = n.next(&s, &service).unwrap();
        assert_eq!(msg.0, "请手动接管");
        assert!(msg.1.contains(pause_label(reason)) && !msg.1.contains("已留档"));
        assert!(n.next(&s, &service).is_none());
        s.state = RunState::Running;
        s.pause = None;
        assert!(n.next(&s, &service).is_none());
        s.state = RunState::Paused;
        s.pause = Some(reason);
        assert!(n.next(&s, &service).is_none());
    }
    for reason in [
        PauseReason::User,
        PauseReason::ActionNeedsUser,
        PauseReason::BattleTakeover,
        PauseReason::RecoveryExhausted,
        PauseReason::SortieComplete,
    ] {
        s.pause = Some(reason);
        assert!(n.next(&s, &service).is_none());
    }
    s.state = RunState::Idle;
    assert!(n.next(&s, &service).is_none());
}

fn mock(code: u16, delay: Duration) -> (String, thread::JoinHandle<Value>) {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/send", socket.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let (mut socket, _) = socket.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&mut socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert!(reader.read_line(&mut headers).unwrap() > 0);
        }
        assert!(headers.starts_with("POST /send HTTP/1.1") && !headers.contains("sample-secret"));
        let headers = headers.to_lowercase();
        assert!(headers.contains("content-type: application/json"));
        let len = headers
            .split("content-length: ")
            .nth(1)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        let value = serde_json::from_slice(&body).unwrap();
        thread::sleep(delay);
        let result = json!({"code":code,"msg":"sample-secret"}).to_string();
        let _ = write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            result.len(),
            result
        );
        value
    });
    (url, handle)
}

#[tokio::test]
async fn push_local_http_rejection_timeout_and_disconnect_do_not_echo_body() {
    for (code, delay) in [(401, 0), (200, 650)] {
        let (url, handle) = mock(code, Duration::from_millis(delay));
        let error = submit(
            &url,
            "sample-secret",
            Message("测试", "文本".into()),
            Duration::from_millis(350),
        )
        .await
        .unwrap_err();
        assert!(!error.contains("sample-secret"));
        handle.join().unwrap();
        assert!(
            submit(
                &url,
                "sample-secret",
                Message("测试", "文本".into()),
                Duration::from_secs(1)
            )
            .await
            .is_err()
        );
    }
}

#[cfg(windows)]
#[tokio::test]
async fn y10_automatic_failure_logs_once_and_keeps_credentials_and_response_private() {
    use crate::runtime::EventSink;
    let tmp = tempfile::tempdir().unwrap();
    let mut service = PushPlus::open(tmp.path().join("pushplus.json"), true);
    let mut options = lock(&service.config).options;
    options.enabled = true;
    service.save(options, "sample-secret", false).unwrap();
    let (url, handle) = mock(401, Duration::from_millis(100));
    service.endpoint = Some(url);
    let logs = tmp.path().join("logs");
    let mut events = EventSink::new(logs.clone()).for_session("A".into());
    events.push = Some(Arc::new(service));
    let mut rx = events.subscribe();
    let mut notices = Notices::default();
    let mut s = running();
    s.state = RunState::Paused;
    s.pause = Some(PauseReason::QualifiedCollapse);
    for _ in 0..3 {
        notices.observe(&s, &events);
    }
    assert!(rx.try_recv().is_err());
    let event = tokio::time::timeout(Duration::from_secs(8), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.kind, "status");
    assert!(event.detail.contains("PushPlus") && event.detail.contains("推送未被接受"));
    assert_eq!(event.session_id.as_deref(), Some("A"));
    assert_eq!(handle.join().unwrap()["title"], "【友纪】请手动接管");
    notices.observe(&s, &events);
    events.export_logs(tmp.path().into()).await.unwrap();
    let text = std::fs::read_to_string(logs.join("runtime.jsonl")).unwrap();
    assert_eq!(text.lines().count(), 1);
    for secret in ["sample-secret", "精神崩溃", "401", "wechat", "/send"] {
        assert!(!event.detail.contains(secret));
    }
    assert!(!text.contains("sample-secret") && !text.contains("精神崩溃"));
}

#[cfg(windows)]
#[tokio::test]
async fn push_local_dpapi_and_loopback_contract_and_disable() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("pushplus.json");
    let service = PushPlus::open(path.clone(), true);
    let mut options = lock(&service.config).options;
    assert!(!options.enabled);
    options.enabled = true;
    assert!(service.save(options, "", false).is_err());
    let view = service.save(options, "sample-secret", false).unwrap();
    assert!(!view.to_string().contains("sample-secret"));
    assert!(!String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains("sample-secret"));
    let mut service = PushPlus::open(path, true);
    let config = lock(&service.config).clone();
    assert_eq!(config.token().unwrap(), "sample-secret");
    let (url, handle) = mock(200, Duration::ZERO);
    service.endpoint = Some(url);
    service
        .send(config.clone(), Message("测试", "内容".into()))
        .await
        .unwrap();
    assert_eq!(
        handle.join().unwrap(),
        json!({"token":"sample-secret","title":"【友纪】测试","content":"内容","template":"txt","channel":"wechat"})
    );
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    service.endpoint = Some(format!("http://{}/send", socket.local_addr().unwrap()));
    options.enabled = false;
    service.save(options, "", true).unwrap();
    assert!(
        service
            .send(config, Message("旧请求", String::new()))
            .await
            .is_err()
    );
    let mut s = running();
    settle(&mut s, json!("qualified"), true);
    assert!(Notices::default().next(&s, &service).is_none());
    assert_eq!(
        socket.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(lock(&service.config).sealed.is_empty());
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "requires SUGAR_REPLAY_RUNTIME"]
async fn push_monitor_delivers_to_loopback_and_exports_no_credentials() {
    use crate::runtime::{
        Display, EventSink, RuntimeEvent, RuntimeSnapshot, diagnostics,
        incidents::{Evidence, Store},
        monitor_runner,
    };
    use sugar_core::settings::SettingsProfile;
    use tokio::sync::{broadcast, watch};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let assets =
        sugar_assets::Assets::load_runtime(std::env::var_os("SUGAR_REPLAY_RUNTIME").unwrap())
            .unwrap();
    let export = || {
        SettingsProfile::new(
            "测试",
            crate::settings::LocalSettings::new(root.into())
                .active(&assets)
                .unwrap(),
        )
        .unwrap()
        .export_ds1()
        .unwrap()
    };
    let before = export();
    let mut push = PushPlus::open(root.join("pushplus.json"), true);
    let mut options = lock(&push.config).options;
    options.enabled = true;
    push.save(options, "sample-secret", false).unwrap();
    assert_eq!(before, export());

    let (url, handle) = mock(200, Duration::ZERO);
    push.endpoint = Some(url);
    let mut events = EventSink::new(root.join("logs"));
    events.push = Some(Arc::new(push));
    let (tx, status) = watch::channel(running());
    let (out, messages) = broadcast::channel(8);
    let display = Arc::new(Mutex::new(Display {
        snapshot: RuntimeSnapshot::default(),
        image: None,
        history: diagnostics::History::default(),
    }));
    let worker = tokio::spawn(monitor_runner(
        status,
        messages,
        display,
        events.clone(),
        None,
        None,
    ));
    let mut s = running();
    settle(&mut s, json!("qualified"), true);
    tx.send_replace(s);
    tokio::time::timeout(Duration::from_secs(6), async {
        while !handle.is_finished() {
            tokio::time::sleep(Duration::from_millis(10)).await
        }
    })
    .await
    .unwrap();
    let body = handle.join().unwrap();
    assert_eq!(body["title"], "【友纪】达标存档已获得");
    assert_eq!(body["token"], "sample-secret");
    assert_eq!(body.as_object().unwrap().len(), 5);
    drop(tx);
    drop(out);
    worker.await.unwrap();
    events.emit(RuntimeEvent::new("status", "接管", json!({})));
    let logs = events.export_logs(root.into()).await.unwrap();
    let store = Store::new(root.into());
    let record = Evidence::Scene(Arc::new(sugar_runner::DiagnosticIncident {
        key: "test".into(),
        title: "卡点".into(),
        frames: vec![],
        details: json!({"kind":"pause","runStartUs":10}),
    }))
    .archive(&store, 1, json!({"sessionId":"one"}))
    .unwrap();
    for zip in [
        logs,
        store.export(&record.id).unwrap(),
        store.export_run(&record.id).unwrap(),
    ] {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(zip).unwrap()).unwrap();
        assert!(!archive.is_empty());
        for index in 0..archive.len() {
            let mut file = archive.by_index(index).unwrap();
            assert!(!file.name().contains("pushplus"));
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            assert!(!text.contains("sample-secret") && !text.contains("sealed"));
        }
    }
}
