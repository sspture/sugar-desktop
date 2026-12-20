use std::{fs, io::ErrorKind, path::PathBuf, sync::Mutex};

use sugar_runner::StatisticsSnapshot;

use crate::settings::write_json_atomic;

use super::lock;

pub(super) struct StatisticsStore {
    path: PathBuf,
    state: Mutex<Progress>,
    writer: Mutex<()>,
}

struct Progress {
    read_error: Option<String>,
    latest: StatisticsSnapshot,
    dirty: bool,
    error: Option<String>,
}

impl StatisticsStore {
    pub(super) fn open(path: PathBuf) -> Self {
        let (snapshot, read_error) = match fs::read(&path) {
            Ok(bytes) => match StatisticsSnapshot::from_archive(&bytes) {
                Ok(snapshot) => (snapshot, None),
                Err(error) => (StatisticsSnapshot::default(), Some(error.to_string())),
            },
            Err(error) if error.kind() == ErrorKind::NotFound => {
                (StatisticsSnapshot::default(), None)
            }
            Err(error) => (StatisticsSnapshot::default(), Some(error.to_string())),
        };
        Self {
            path,
            state: Mutex::new(Progress {
                latest: snapshot,
                read_error: read_error
                    .map(|error| format!("本地进度记录无法读取，已保留原文件 · {error}")),
                dirty: false,
                error: None,
            }),
            writer: Mutex::new(()),
        }
    }

    pub(super) fn snapshot(&self) -> StatisticsSnapshot {
        let latest = lock(&self.state).latest.clone();
        latest.offline_history()
    }

    pub(super) fn error(&self) -> Option<String> {
        let state = lock(&self.state);
        state.read_error.clone().or_else(|| state.error.clone())
    }

    pub(super) fn clear(&self) -> Result<StatisticsSnapshot, String> {
        let _writer = lock(&self.writer);
        let mut state = lock(&self.state);
        let empty = state.latest.cleared();
        write_json_atomic(
            &self.path,
            &empty.archive_bytes().map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("清空统计失败 · {e}"))?;
        state.latest = empty.clone();
        state.dirty = false;
        state.read_error = None;
        state.error = None;
        Ok(empty)
    }

    pub(super) fn stage(&self, snapshot: StatisticsSnapshot) {
        let mut state = lock(&self.state);
        if snapshot.generation() != state.latest.generation() {
            return;
        }
        state.latest = snapshot;
        state.dirty = true;
    }

    pub(super) fn pending(&self) -> bool {
        let state = lock(&self.state);
        state.read_error.is_none() && state.dirty
    }

    pub(super) fn flush(&self) -> Result<(), String> {
        // A detached blocking task can run after a reconnect. Serialize disk
        // writes and read the newest staged snapshot only once we own the writer.
        let _writer = lock(&self.writer);
        let snapshot = {
            let state = lock(&self.state);
            if let Some(error) = &state.read_error {
                return Err(error.clone());
            }
            if !state.dirty {
                return Ok(());
            }
            state.latest.clone()
        };
        let result = snapshot
            .archive_bytes()
            .map_err(|error| error.to_string())
            .and_then(|bytes| write_json_atomic(&self.path, &bytes))
            .map_err(|error| format!("本地进度记录保存失败 · {error}"));
        let mut state = lock(&self.state);
        if state.latest.same_archive(&snapshot) {
            state.dirty = result.is_err();
            state.error = result.as_ref().err().cloned();
        }
        result
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::runtime::{
        Display, EventSink, RuntimeSnapshot, monitor_runner, tests::runner_status,
    };
    use serde_json::json;
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    use sugar_core::{AttemptId, DeliveryReport, FrameSnapshot, PageId};
    use sugar_runner::{Diagnosis, RunEvent, RunState};
    use tokio::sync::{broadcast, watch};

    pub(in crate::runtime) fn history(n: usize) -> StatisticsSnapshot {
        let rounds: Vec<_>=(1..=n).map(|i|json!({
            "number":i,"mode":"S5","map":null,"startedAtMs":i*500000,"elapsedMs":490000,
            "result":"stopped","groups":[{"label":"王国","total":1,"remaining":1}],
            "targets":[{"category":"记忆","name":"王国","received":0}],"removed":1,"copied":0
        })).collect();
        StatisticsSnapshot::from_archive(
            &serde_json::to_vec(&json!({"version":1,"rounds":rounds,"unfinished":null})).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn clear_rejects_late_snapshots_and_queued_flushes_even_after_reconnect() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("statistics.json");
        let store = StatisticsStore::open(path.clone());
        let old = history(8);
        store.stage(old.clone());
        store.flush().unwrap();
        store.stage(history(9));
        let empty = store.clear().unwrap();
        store.stage(old);
        store.flush().unwrap();
        assert!(!store.pending());
        for archive in [store.snapshot(), StatisticsStore::open(path).snapshot()] {
            assert_eq!(
                archive.archive_bytes().unwrap(),
                empty.archive_bytes().unwrap()
            );
            let page = json!(archive.page(0));
            assert_eq!(page["totalRounds"], 0);
            assert_eq!(page["completedRounds"], 0);
            assert_eq!(page["targets"], json!([]));
            assert_eq!(page["insights"]["assessedRounds"], 0);
        }
    }

    #[test]
    fn failed_clear_preserves_statistics_and_explicit_clear_repairs_unreadable_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("statistics.json");
        fs::create_dir(&path).unwrap();
        let store = StatisticsStore::open(path.clone());
        store.stage(history(2));
        assert!(store.clear().is_err());
        assert_eq!(json!(store.snapshot().page(0))["totalRounds"], 2);
        fs::remove_dir(&path).unwrap();
        store.clear().unwrap();
        assert!(store.error().is_none());
        assert_eq!(json!(store.snapshot().page(0))["totalRounds"], 0);
    }

    #[test]
    #[ignore = "local statistics write latency measurement"]
    fn statistics_archive_cost() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("statistics.json");
        let store = StatisticsStore::open(path.clone());
        for n in [100, 1000, 10000] {
            let snapshot = history(n);
            let mut times = [0; 5];
            for time in &mut times {
                store.stage(snapshot.clone());
                let start = Instant::now();
                store.flush().unwrap();
                *time = start.elapsed().as_micros();
            }
            println!(
                "rounds={n} bytes={} write_us={times:?}",
                fs::metadata(&path).unwrap().len()
            );
            assert_eq!(fs::read(&path).unwrap(), snapshot.archive_bytes().unwrap());
        }
    }

    #[tokio::test]
    async fn statistics_disconnect_retries_failed_in_flight_save_once() {
        use std::task::{Context, Waker};

        for writable_again in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("statistics.json");
            let store = Arc::new(StatisticsStore::open(path.clone()));
            fs::create_dir(&path).unwrap();
            let (sender, status) = watch::channel(runner_status(RunState::Running, vec![]));
            let (_, messages) = broadcast::channel(4);
            let mut last = runner_status(RunState::Stopped, vec![]);
            last.statistics = history(3);
            let expected = last.statistics.archive_bytes().unwrap();
            sender.send_replace(last);
            drop(sender);
            let mut monitor = Box::pin(monitor_runner(
                status,
                messages,
                Arc::new(Mutex::new(Display {
                    snapshot: RuntimeSnapshot::default(),
                    image: None,
                    history: Default::default(),
                })),
                EventSink::new(tmp.path().join("logs")),
                Some(store.clone()),
                None,
            ));
            // Consume both closed channels before letting the real disk write fail.
            {
                let _busy = lock(&store.writer);
                assert!(
                    monitor
                        .as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert!(store.pending());
            }
            tokio::time::timeout(Duration::from_secs(3), async {
                while store.error().is_none() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("first write must fail");
            if writable_again {
                fs::remove_dir(&path).unwrap();
            }
            tokio::time::timeout(Duration::from_secs(3), monitor)
                .await
                .expect("disconnect must finish even on persistent errors");
            assert_eq!(store.pending(), !writable_again);
            assert_eq!(store.error().is_none(), writable_again);
            if writable_again {
                assert_eq!(fs::read(path).unwrap(), expected);
            }
        }
    }

    #[tokio::test]
    async fn statistics_slow_writer_does_not_block_frames_or_delivery_reports() {
        let mut losses = Vec::new();
        for (n, delay) in [(100, 500), (1000, 1000), (10000, 2000)] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("statistics.json");
            let store = Arc::new(StatisticsStore::open(path.clone()));
            let events = EventSink::new(tmp.path().join("logs"));
            let mut notifications = events.subscribe();
            let deliveries = tokio::spawn(async move {
                let mut ids = Vec::new();
                while let Ok(event) = notifications.recv().await {
                    if event.kind == "delivery" {
                        ids.push(
                            event.data["attemptId"]
                                .as_str()
                                .unwrap()
                                .parse::<u64>()
                                .unwrap(),
                        );
                    }
                }
                ids
            });
            let (sender, status) = watch::channel(runner_status(RunState::Running, vec![]));
            let (tx, rx) = broadcast::channel(256);
            let display = Arc::new(Mutex::new(Display {
                snapshot: RuntimeSnapshot::default(),
                image: None,
                history: Default::default(),
            }));
            let monitor = tokio::spawn(monitor_runner(
                status,
                rx,
                display.clone(),
                events,
                Some(store.clone()),
                None,
            ));
            let mut state = runner_status(RunState::Running, vec![]);
            state.statistics = history(n);
            let last = history(n + 1);
            let disk = store.clone();
            let (ready, started) = tokio::sync::oneshot::channel();
            let busy = tokio::task::spawn_blocking(move || {
                let _guard = lock(&disk.writer);
                ready.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(delay));
            });
            started.await.unwrap();
            let start = Instant::now();
            sender.send_replace(state.clone());
            tokio::time::timeout(Duration::from_secs(2), async {
                while !store.pending() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("monitor did not stage the initial history");
            let mut missed = 0;
            for seq in 1..=32 {
                state.diagnosis = Some(Arc::new(Diagnosis {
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
                }));
                if seq == 32 {
                    state.statistics = last.clone();
                }
                sender.send_replace(state.clone());
                for i in 0..10 {
                    tx.send(RunEvent::Delivery {
                        attempt: AttemptId((seq - 1) * 10 + i),
                        report: DeliveryReport::Sent,
                    })
                    .unwrap();
                }
                tokio::time::sleep(Duration::from_millis(8)).await;
                if lock(&display).snapshot.preview_sequence != Some(seq) {
                    missed += 1;
                }
            }
            drop((sender, tx));
            busy.await.unwrap();
            tokio::time::timeout(Duration::from_secs(5), monitor)
                .await
                .expect("monitor did not drain the final update")
                .unwrap();
            let elapsed = start.elapsed().as_millis();
            let ids = deliveries.await.unwrap();
            assert!(ids.windows(2).all(|w| w[0] < w[1]));
            assert_eq!(fs::read(&path).unwrap(), last.archive_bytes().unwrap());
            println!(
                "rounds={n} writer_busy_ms={delay} missed={missed}/32 delivery={}/320 final_ms={elapsed} latest=ok",
                ids.len()
            );
            losses.push((missed, 320 - ids.len()));
        }
        assert_eq!(losses, [(0, 0); 3]);
    }
}
