//! Reuse preview and running frames. Idle/paused sessions can request
//! rate-limited read-only frames. No game input or image backlog.
use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
    time::Duration,
};

use serde_json::json;
use sugar_core::PageId;
use sugar_runner::{Control, Diagnosis, DiagnosticIncident, IncidentFrame, RunState, RunStatus};
use sugar_vision::RgbaFrame;
use tokio::{
    sync::{mpsc, oneshot},
    time::Instant,
};

use super::{DRIVER_TIMEOUT, OBSERVATION_TIMEOUT, incidents::Evidence, model::page_name};

const RECENT_SCENES: usize = 100;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(600);

/// The input-capable runner sleeps in Idle/Paused. Ask for a read-only frame
/// there only. A second RefreshFrame interrupts the observer, so wait for a
/// fresh sequence or explicit failure before scheduling another request.
pub(super) struct IdleRefresh {
    sender: Option<mpsc::WeakSender<Control>>,
    due: Instant,
    awaiting: Option<u64>,
}

impl IdleRefresh {
    pub(super) fn new(sender: Option<mpsc::WeakSender<Control>>) -> Self {
        Self {
            sender,
            due: Instant::now(),
            awaiting: None,
        }
    }

    pub(super) fn active(&self, state: RunState) -> bool {
        self.sender.is_some() && matches!(state, RunState::Idle | RunState::Paused)
    }

    pub(super) async fn wait(&self) {
        tokio::time::sleep_until(self.due).await;
    }

    pub(super) fn request(&mut self, state: &RunStatus) {
        let Some(sender) = self.sender.as_ref().and_then(mpsc::WeakSender::upgrade) else {
            self.sender = None;
            return;
        };
        self.due = Instant::now() + SAMPLE_INTERVAL;
        if self.active(state.state)
            && sender.capacity() == sender.max_capacity()
            && sender.try_send(Control::RefreshFrame).is_ok()
        {
            self.awaiting = Some(state.diagnosis.as_ref().map_or(0, |d| d.frame.sequence));
            // A lost broadcast must not leave collection blocked forever.
            self.due += DRIVER_TIMEOUT + OBSERVATION_TIMEOUT;
        }
    }

    pub(super) fn observed(&mut self, state: &RunStatus) {
        if !self.active(state.state)
            || self.awaiting.is_some_and(|seq| {
                state
                    .diagnosis
                    .as_ref()
                    .is_some_and(|d| d.frame.sequence > seq)
            })
        {
            self.finished();
        }
    }

    pub(super) fn finished(&mut self) {
        self.awaiting = None;
        self.due = Instant::now() + SAMPLE_INTERVAL;
    }
}

pub(super) struct Sample {
    pub evidence: Evidence,
    pub saved: oneshot::Sender<()>,
}

struct Writing {
    signature: u64,
    retry_at: Instant,
    receipt: oneshot::Receiver<()>,
}

#[derive(Default)]
pub(super) struct Sampler {
    last_sequence: Option<u64>,
    pending: Option<(u64, [u8; 40 * 24])>,
    writing: Vec<Writing>,
    saved: VecDeque<u64>,
}

impl Sampler {
    pub(super) fn interrupted(&mut self) {
        self.pending = None;
    }

    // Never hold images here or wait for disk. A dropped job (including a
    // rejected try_send) closes its channel without acknowledging the save.
    fn begin_write(&mut self, signature: u64) -> Option<oneshot::Sender<()>> {
        use oneshot::error::TryRecvError;
        let now = Instant::now();
        self.writing
            .retain_mut(|write| match write.receipt.try_recv() {
                Ok(()) => {
                    if self.saved.len() == RECENT_SCENES {
                        self.saved.pop_front();
                    }
                    self.saved.push_back(write.signature);
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Closed) => now < write.retry_at,
            });
        if self.saved.contains(&signature)
            || self.writing.iter().any(|w| w.signature == signature)
            || self.writing.len() >= RECENT_SCENES
        {
            return None;
        }
        let (saved, receipt) = oneshot::channel();
        self.writing.push(Writing {
            signature,
            retry_at: now + SAMPLE_INTERVAL,
            receipt,
        });
        Some(saved)
    }

    pub(super) fn observe(
        &mut self,
        enabled: bool,
        diagnosis: &Diagnosis,
        image: &RgbaFrame,
    ) -> Option<Sample> {
        let frame = diagnosis.frame;
        if !enabled {
            self.last_sequence = Some(frame.sequence);
            self.interrupted();
            return None;
        }
        // A control or delivery update can publish the same watch image again.
        if self.last_sequence.is_some_and(|seq| frame.sequence <= seq) {
            return None;
        }
        if self.last_sequence.replace(frame.sequence) != frame.sequence.checked_sub(1) {
            self.interrupted();
        }
        if !frame.is_complete()
            || frame.flags.blank_flash
            || diagnosis.source_size != image.source_size()
        {
            self.interrupted();
            return None;
        }
        let Some(category) = category(frame.page) else {
            self.interrupted();
            return None;
        };
        // The battle HUD can stay still before the first deal. Don't let this
        // empty scene occupy the only sample for a playable battle.
        if frame.page == PageId::Battle {
            let empty = match diagnosis.evidence.as_deref() {
                Some(view) if view["kind"] == "battle" => {
                    view["handCount"] == 0
                        && view["enemies"].as_array().is_some_and(Vec::is_empty)
                        && view["cardChoice"] != true
                }
                _ => {
                    diagnosis
                        .input_rotation
                        .or(frame.rotation)
                        .and_then(|rotation| image.battle_hand_count(rotation))
                        == Some(0)
                }
            };
            if empty {
                self.interrupted();
                return None;
            }
        }
        let title = match diagnosis.proof.as_deref() {
            Some("route-map-node-details") => "地图节点详情",
            Some("treasury-chest-foreground") => "宝库",
            Some("crystal-recharge-fixed-icons") => "时之发条充能",
            Some("extra-reward-disabled") => "战利品验证卡已用完",
            _ => page_name(frame.page),
        };
        let signature = scene_signature(diagnosis, title);
        // Page labels can stay constant through fades and scrolling. Compare a
        // sparse brightness grid, without retaining a frame or delaying input.
        let width = image.source_size()[0] as usize;
        let bytes = image.bytes();
        let grid = std::array::from_fn(|i| {
            let x = (2 * (i % 40) + 1) * width / 80;
            let y = (2 * (i / 40) + 1) * image.source_size()[1] as usize / 48;
            let p = (y * width + x) * 4;
            ((u16::from(bytes[p]) + 2 * u16::from(bytes[p + 1]) + u16::from(bytes[p + 2])) / 4)
                as u8
        });
        let (previous, before) = self.pending.replace((signature, grid))?;
        if previous != signature {
            return None;
        }
        let mut changed = 0;
        let mut delta = 0;
        for (a, b) in before.iter().zip(grid) {
            let diff = a.abs_diff(b);
            delta += usize::from(diff);
            changed += usize::from(diff >= 16);
        }
        if changed * 100 > grid.len() * 6 || delta > grid.len() * 6 {
            return None;
        }
        let saved = self.begin_write(signature)?;
        let evidence = Evidence::Scene(Arc::new(DiagnosticIncident {
            // Previously stored first frames can be mid-transition. Keep them
            // separate so they cannot suppress the first stable capture.
            key: format!("collection:stable:{}:{signature:016x}", frame.page.raw()),
            title: title.into(),
            frames: vec![IncidentFrame {
                image: image.clone(),
                diagnosis: Arc::new(diagnosis.clone()),
            }],
            details: json!({
                "kind": "collectionSample",
                "changedPoints": changed,
                "samplePoints": grid.len(),
                "category": category,
                "pageId": frame.page.raw(),
                "subtype": frame.subtype,
                "sequence": frame.sequence,
            }),
        }));
        Some(Sample { evidence, saved })
    }
}

fn category(page: PageId) -> Option<&'static str> {
    use PageId::*;
    Some(match page {
        Loading | Unknown | Login => return None,
        Home | HomeAlternate | EntryBranch | OldEntry | OldEntryAlternate | CodexSystem
        | CodexSlot | Formation | TeamDetail | NightmarePrompt | SeasonActivity | SeasonList
        | CodexEntry | CodexSynthesis | CodexChoice | CodexReward => "入口与法典",
        Route | TunnelMap | ExpandedMap => "地图路线",
        Event | Story | Dice => "事件剧情",
        Battle | Sortie => "战斗",
        OpeningDestiny | CharacterFlash | CharacterCopy | CardOffer | TrainingCard
        | CardRecipient | FlashList | Conversion | Removal | CopyList | EquipmentOffer
        | EquipmentRecipient | FlashEffect | FlashEffectNext | GearEngraving | CardDetail => {
            "卡牌装备"
        }
        Shop | Safety | Waypoint44 | Waypoint45 | Waypoint46 | Waypoint47 | Waypoint48
        | Waypoint49 | Waypoint50 | Clinic | ClinicReport => "商店休整",
        TabooOffer | MaskOffer | MaskEngraving | DesireReward | MemoryOffer | PromiseOffer
        | Workshop | MemoryReplacement | MemoryUpgrade | BossChoice => "赛季玩法",
        Confirmation | NetworkDialog | Notice | ItemReceipt | Announcement | CollapseNotice
        | PowerNotice => "通知弹窗",
        Settlement | CheckpointNotice | Escape | ExplorationResult | StorageList => "结算仓库",
    })
}

/// Use content that identifies the board, not animation, cursor, selected
/// buttons, remaining credits, timings, counters or this run's target settings.
fn scene_signature(diagnosis: &Diagnosis, title: &str) -> u64 {
    let mut key = DefaultHasher::new();
    let frame = diagnosis.frame;
    (frame.page, frame.subtype, title).hash(&mut key);
    if let Some(scene) = diagnosis.evidence.as_deref() {
        let fields: &[&str] = match scene["kind"].as_str() {
            Some("story") => &["textFingerprint"],
            Some("route") => &["origin", "reachable"],
            Some("openingDestiny") => &["slotsLeftToRight"],
            Some("event") => &["stage", "catalogName", "panelCount"],
            Some("dialog") => &["ocrMeaning", "ocrLines", "diceStage"],
            Some("removal") => &["cardsRequired"],
            Some("safety") => &["shopPresent"],
            Some("flashEffects") => &["badges"],
            Some("deck" | "cardOffer") => &["names"],
            Some("cardRecipient") => &["name"],
            Some("seasonAffixes" | "codex") => &["affixes"],
            Some("memory") => &["workshopTitle", "upgradeTitles"],
            Some("maskBodyNotice") => &["bodyRead"],
            Some("mask") => &["name", "equippedBody", "otherVisibleCandidates"],
            Some("settlement") => &["checkpoint", "extraRewardState"],
            _ => &[],
        };
        for field in fields {
            scene[*field].hash(&mut key);
        }
        // Only the visible labels belong to the scene. The same row can be
        // published with changing selection, tap locations and refresh counts.
        let (list, labels): (&str, &[&str]) = match scene["kind"].as_str() {
            Some("event") => ("options", &["optionId", "catalogLabel", "ocrText"]),
            Some("shop") => ("shelves", &["category", "name"]),
            Some("equipment") => ("items", &["name", "engraving"]),
            Some("memory") => ("candidates", &["title", "effect"]),
            Some("codex") => ("candidates", &["storage", "affixes"]),
            _ => ("", &[]),
        };
        if let Some(rows) = scene[list].as_array() {
            for row in rows {
                for field in labels {
                    row[*field].hash(&mut key);
                }
            }
        }
    }
    frame.board.hash(&mut key);
    key.finish()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{
        platform::PlatformStore,
        runtime::{
            Display, EventSink, IncidentStore, RuntimeSnapshot, monitor_runner,
            tests::fixture_round,
        },
    };
    use sugar_core::{
        BoardFingerprint, FrameSnapshot, GoalLedger, MotionFingerprint, round::RoundConfig,
    };
    use sugar_driver::{ReplayDriver, TimedDriver};
    use sugar_runner::{ObservedFrame, Observer, RunEvent, Runner};

    fn diagnosis(sequence: u64, page: PageId) -> Diagnosis {
        Diagnosis {
            frame: FrameSnapshot::known(sequence, page),
            source_size: [1280, 720],
            proof: None,
            missing: vec![],
            input_rotation: None,
            ocr_available: false,
            evidence: None,
            last_decision: None,
            transition: None,
            timing: None,
        }
    }

    fn frame() -> RgbaFrame {
        RgbaFrame::new(vec![128; sugar_vision::FRAME_BYTES]).unwrap()
    }

    #[test]
    fn business_pages_need_two_fresh_complete_frames_and_skip_login_and_loading() {
        let mut samples = Sampler::default();
        let image = frame();
        let mut groups = std::collections::HashSet::new();
        for id in 1..=76 {
            let page = PageId::from_raw(id).unwrap();
            let mut view = diagnosis(3 * u64::from(id), page);
            assert!(samples.observe(true, &view, &image).is_none());
            assert!(samples.observe(true, &view, &image).is_none());
            view.frame.sequence += 1;
            let saved = samples.observe(true, &view, &image);
            if matches!(page, PageId::Unknown | PageId::Loading | PageId::Login) {
                assert!(saved.is_none());
                continue;
            }
            let Some(Sample {
                evidence: Evidence::Scene(sample),
                saved,
            }) = saved
            else {
                panic!("missing {page:?}")
            };
            assert_eq!(sample.details["kind"], "collectionSample");
            assert_eq!(sample.details["pageId"], id);
            groups.insert(sample.details["category"].as_str().unwrap().to_owned());
            assert_eq!(sample.frames.len(), 1);
            assert_eq!(
                sample.frames[0].diagnosis.frame.sequence,
                view.frame.sequence
            );
            assert!(sample.key.starts_with("collection:stable:"));
            saved.send(()).unwrap();
            view.frame.sequence += 1;
            assert!(samples.observe(true, &view, &image).is_none());
        }
        assert_eq!(groups.len(), 9);
    }

    #[test]
    #[ignore = "requires local empty and dealt CN battle captures"]
    fn real_battle_collection_skips_empty_before_deal_in_all_modes() {
        use sugar_core::combat::Strategy;
        use sugar_runner::LiveObserver;
        let path = |name: &str| std::path::PathBuf::from(std::env::var_os(name).expect(name));
        let [empty, active] = ["SUGAR_EMPTY_BATTLE", "SUGAR_ACTIVE_BATTLE"].map(|name| {
            let img = image::open(path(name)).unwrap().into_rgba8();
            let (w, h) = img.dimensions();
            RgbaFrame::from_capture(img.into_raw(), w, h).unwrap()
        });
        let mut live = LiveObserver::load_local(
            path("SUGAR_AUDIT_ASSETS"),
            sugar_vision::Config::default(),
            None,
        )
        .unwrap();
        for strategy in [Strategy::Game, Strategy::Auto, Strategy::Yuki] {
            let mut samples = Sampler::default();
            let mut config = RoundConfig::default();
            config.combat.strategy = strategy;
            live.prepare(&mut config);
            let goals = fixture_round().goals;
            for (i, image) in [&empty, &empty, &active, &active].into_iter().enumerate() {
                let view = live
                    .observe(image, i as u64 + 1, &config, &goals)
                    .unwrap()
                    .diagnosis;
                assert_eq!(view.frame.page, PageId::Battle);
                let probe = view.evidence.as_ref().filter(|v| v["kind"] == "battle");
                assert_eq!(probe.is_some(), strategy != Strategy::Game);
                let sample = samples.observe(true, &view, image);
                eprintln!(
                    "{strategy:?} {i}: probe={:?}, saved={}",
                    probe.map(|v| &v["handCount"]),
                    sample.is_some()
                );
                assert_eq!(sample.is_some(), i == 3, "{strategy:?} frame {i}");
            }
        }
    }

    #[test]
    fn city_and_clinic_samples_keep_their_actual_names_outside_routes() {
        use PageId::*;
        for (page, label) in [
            (Waypoint44, "方舟城市"),
            (Waypoint45, "方舟街区"),
            (Waypoint46, "外出"),
            (Waypoint47, "咖啡店"),
            (Waypoint48, "咖啡店点单"),
            (Waypoint49, "创伤中心"),
            (Waypoint50, "治疗室"),
        ] {
            assert_eq!(page_name(page), label);
            assert_eq!(category(page), Some("商店休整"));
        }
        assert_eq!(category(Route), Some("地图路线"));
        assert_eq!(category(Safety), Some("商店休整"));
    }

    #[test]
    fn empty_battle_intro_does_not_claim_the_playable_scene() {
        let mut samples = Sampler::default();
        let image = frame();
        let mut view = diagnosis(1, PageId::Battle);
        for seq in 1..=4 {
            view.frame.sequence = seq;
            view.evidence = Some(Arc::new(json!({
                "kind": "battle", "handCount": if seq < 3 { 0 } else { 4 },
                "enemies": [], "cardChoice": false
            })));
            let result = samples.observe(true, &view, &image);
            assert_eq!(result.is_some(), seq == 4, "frame {seq}");
        }
    }

    #[test]
    fn same_page_during_fade_or_scroll_waits_for_a_clean_sample_only() {
        let mut samples = Sampler::default();
        let mut observe = |seq, image: &RgbaFrame| {
            samples.observe(true, &diagnosis(seq, PageId::FlashList), image)
        };
        let plain = frame();
        let mut moving = plain.bytes().to_vec();
        moving[900_000..1_650_000].fill(230);
        let moving = RgbaFrame::new(moving).unwrap();
        let dim = RgbaFrame::new(vec![50; sugar_vision::FRAME_BYTES]).unwrap();
        assert!(observe(1, &dim).is_none());
        assert!(observe(2, &moving).is_none());
        assert!(observe(3, &plain).is_none());
        let mut sparkle = plain.bytes().to_vec();
        sparkle[900_000..910_000].fill(240);
        let sample = observe(4, &RgbaFrame::new(sparkle).unwrap()).unwrap();
        sample.saved.send(()).unwrap();
        assert!(observe(5, &plain).is_none());
    }

    #[test]
    fn changing_stock_not_credits_or_animation_creates_a_new_sample() {
        let mut samples = Sampler::default();
        let image = frame();
        let mut view = diagnosis(0, PageId::Shop);
        let mut observe = |enabled, seq, name, blocked| {
            view.frame.sequence = seq;
            view.frame.flags.overlay_incomplete = blocked;
            view.frame.motion = Some(MotionFingerprint(seq));
            view.evidence = Some(Arc::new(json!({
                "kind": "shop", "credits": seq, "shelves": [{"name":name}]
            })));
            samples
                .observe(enabled, &view, &image)
                .is_some_and(|sample| sample.saved.send(()).is_ok())
        };
        assert!(!observe(false, 1, "毁灭", false));
        assert!(!observe(true, 2, "毁灭", false));
        assert!(!observe(true, 3, "毁灭", true));
        assert!(!observe(true, 4, "毁灭", false));
        assert!(!observe(true, 6, "毁灭", false));
        assert!(observe(true, 7, "毁灭", false));
        assert!(!observe(true, 8, "毁灭", false));
        assert!(!observe(true, 9, "王国", false));
        assert!(observe(true, 10, "王国", false));
        assert!(!observe(true, 11, "毁灭", false));
        assert!(!observe(true, 12, "毁灭", false));
    }

    #[test]
    fn slow_write_survives_toggling_without_blocking_other_scenes() {
        let mut samples = Sampler::default();
        let image = frame();
        let see = |sampler: &mut Sampler, seq, enabled, page| {
            sampler.observe(enabled, &diagnosis(seq, page), &image)
        };
        assert!(see(&mut samples, 1, true, PageId::Shop).is_none());
        let first = see(&mut samples, 2, true, PageId::Shop).unwrap();
        samples.writing[0].retry_at = Instant::now();
        assert!(see(&mut samples, 3, false, PageId::Shop).is_none());
        assert!(see(&mut samples, 4, true, PageId::Shop).is_none());
        assert!(see(&mut samples, 5, true, PageId::Shop).is_none());
        assert!(see(&mut samples, 6, true, PageId::Safety).is_none());
        let second = see(&mut samples, 7, true, PageId::Safety).unwrap();
        assert!(samples.saved.is_empty());
        second.saved.send(()).unwrap();
        first.saved.send(()).unwrap();
        assert!(see(&mut samples, 8, true, PageId::Shop).is_none());
        assert!(see(&mut samples, 9, true, PageId::Shop).is_none());
        assert_eq!(samples.saved.len(), 2);
        assert!(samples.writing.is_empty());
    }

    #[test]
    fn board_changes_are_distinct_and_history_is_bounded() {
        let image = frame();
        let mut samples = Sampler::default();
        for n in 1..=150 {
            let mut view = diagnosis(2 * n, PageId::ExpandedMap);
            view.frame.board = Some(BoardFingerprint(n));
            assert!(samples.observe(true, &view, &image).is_none());
            view.frame.sequence += 1;
            samples
                .observe(true, &view, &image)
                .unwrap()
                .saved
                .send(())
                .unwrap();
        }
        assert_eq!(samples.saved.len(), RECENT_SCENES);
    }

    struct SlowObserver(Arc<AtomicUsize>);

    impl Observer for SlowObserver {
        fn observe(
            &mut self,
            _: &RgbaFrame,
            seq: u64,
            _: &RoundConfig,
            _: &GoalLedger,
        ) -> anyhow::Result<ObservedFrame> {
            self.0.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(700));
            Ok(ObservedFrame {
                diagnosis: diagnosis(seq, PageId::MaskOffer),
                rules: Default::default(),
            })
        }

        fn clear(&mut self) {}
    }

    #[tokio::test]
    async fn idle_collection_allows_slow_observation_and_archives_once_without_running() {
        let temp = tempfile::tempdir().unwrap();
        let diagnostics = temp.path().join("samples");
        let platform = PlatformStore::open(temp.path().to_path_buf(), vec![], None, true).unwrap();
        let mut prefs = platform.preferences().unwrap();
        prefs.diagnostics_directory = Some(diagnostics.clone());
        platform.save(prefs).unwrap();
        let events = EventSink::new(temp.path().join("logs")).with_incidents(Arc::new(platform));
        let mut receipts = events.subscribe();
        let reads = Arc::new(AtomicUsize::new(0));
        let driver = ReplayDriver::new(vec![frame(); 4], None);
        let (runner, channels) = Runner::new(
            TimedDriver::new(driver, DRIVER_TIMEOUT),
            SlowObserver(reads.clone()),
            fixture_round(),
        );
        let status = channels.status.clone();
        let mut outputs = channels.events.resubscribe();
        let display = Arc::new(std::sync::Mutex::new(Display {
            snapshot: RuntimeSnapshot::default(),
            image: None,
            history: Default::default(),
        }));
        let monitor = tokio::spawn(monitor_runner(
            channels.status,
            channels.events,
            display,
            events.clone(),
            None,
            Some(channels.control.downgrade()),
        ));
        let actor = tokio::spawn(runner.run());
        assert!(!events.collection_enabled());
        tokio::task::yield_now().await;
        events.set_collection_enabled(true);
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                let event = receipts.recv().await.unwrap();
                if event.kind == "diagnostic" {
                    break;
                }
                assert_ne!(event.kind, "error", "{}", event.detail);
            }
        })
        .await
        .unwrap();
        events.set_collection_enabled(false);
        tokio::time::sleep(SAMPLE_INTERVAL + Duration::from_millis(100)).await;
        assert_eq!(reads.load(Ordering::Relaxed), 2);
        assert_eq!(status.borrow().state, RunState::Idle);
        while let Ok(event) = outputs.try_recv() {
            assert!(!matches!(
                event,
                RunEvent::Decision(..) | RunEvent::Delivery { .. }
            ));
        }
        let list = IncidentStore::new(diagnostics).list().unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["kind"], "collection");
        assert_eq!(list[0]["pageId"], 57);
        assert_eq!(list[0]["imageCount"], 1);
        channels.control.send(Control::Stop).await.unwrap();
        actor.await.unwrap();
        monitor.await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires the local runtime assets and archived S5 screenshots"]
    async fn idle_collection_keeps_distinct_manual_s5_scenes_without_starting() {
        use std::path::PathBuf;

        use sugar_core::{
            round::Round,
            seasons::Season,
            settings::{SettingsCatalog, SugarSettings},
        };
        use sugar_runner::{LiveObserver, TimingClock};

        let assets =
            PathBuf::from(std::env::var_os("SUGAR_AUDIT_ASSETS").expect("set SUGAR_AUDIT_ASSETS"));
        let archive = PathBuf::from(
            std::env::var_os("SUGAR_AUDIT_ASCRIPT_ROOT").expect("set SUGAR_AUDIT_ASCRIPT_ROOT"),
        )
        .join("checks/evidence/20261202-v3-056-release/test-live");
        let originals = [
            "cn-branch-current.png",
            "cn-boss-selected.png",
            "cn-boss-next.png",
        ]
        .map(|name| {
            let image = image::open(archive.join(name)).unwrap().into_rgba8();
            let (width, height) = image.dimensions();
            RgbaFrame::from_capture(image.into_raw(), width, height).unwrap()
        });
        let frames = originals
            .iter()
            .flat_map(|frame| [frame.clone(), frame.clone()])
            .collect();
        let observer = LiveObserver::load_local(
            assets,
            sugar_vision::Config {
                locale: Some("zh-CN".into()),
                season: Some(5),
                farming_mode: true,
            },
            None,
        )
        .unwrap();
        let catalog = SettingsCatalog::new(observer.assets()).unwrap();
        let mut run = SugarSettings::defaults(&catalog)
            .unwrap()
            .compile(&catalog, false)
            .unwrap();
        run.round.season.season = Season::S5;
        run.round.season.event_season = Season::S5;
        run.round.season.farming = true;
        let round = Round::new(run.engine, run.round, GoalLedger::new(run.goals), 0);
        let (runner, channels) = Runner::new(
            TimedDriver::new(ReplayDriver::new(frames, None), DRIVER_TIMEOUT),
            observer,
            round,
        );

        let temp = tempfile::tempdir().unwrap();
        let diagnostics = temp.path().join("samples");
        let platform = PlatformStore::open(temp.path().to_path_buf(), vec![], None, true).unwrap();
        let mut prefs = platform.preferences().unwrap();
        prefs.diagnostics_directory = Some(diagnostics.clone());
        platform.save(prefs).unwrap();
        let events = EventSink::new(temp.path().join("logs")).with_incidents(Arc::new(platform));
        let mut receipts = events.subscribe();
        let status = channels.status.clone();
        let mut outputs = channels.events.resubscribe();
        let display = Arc::new(std::sync::Mutex::new(Display {
            snapshot: RuntimeSnapshot::default(),
            image: None,
            history: Default::default(),
        }));
        let monitor = tokio::spawn(monitor_runner(
            channels.status,
            channels.events,
            display,
            events.clone(),
            None,
            Some(channels.control.downgrade()),
        ));
        let actor = tokio::spawn(runner.with_timing_clock(TimingClock::new()).run());
        assert_eq!(status.borrow().state, RunState::Idle);
        assert!(!events.collection_enabled());
        events.set_collection_enabled(true);
        tokio::time::timeout(Duration::from_secs(8), async {
            let mut archived = 0;
            while archived < originals.len() {
                let event = receipts.recv().await.unwrap();
                if event.kind == "diagnostic" {
                    archived += 1;
                    assert_eq!(status.borrow().state, RunState::Idle);
                }
                assert_ne!(event.kind, "error", "{}", event.detail);
            }
        })
        .await
        .unwrap();
        events.set_collection_enabled(false);

        let list = IncidentStore::new(diagnostics.clone()).list().unwrap();
        let samples = list.as_array().unwrap();
        assert_eq!(samples.len(), originals.len());
        let pages = [PageId::BossChoice, PageId::BossChoice, PageId::Settlement];
        let mut found = [false; 3];
        for sample in samples {
            assert_eq!(sample["kind"], "collection");
            assert_eq!(sample["imageCount"], 1);
            let directory = diagnostics
                .join("automatic")
                .join(sample["id"].as_str().unwrap());
            let saved = image::open(directory.join("frame-01.png"))
                .unwrap()
                .into_rgba8();
            let index = originals
                .iter()
                .position(|frame| frame.bytes() == saved.as_raw())
                .expect("the sample must retain one of the original scenes");
            assert!(!std::mem::replace(&mut found[index], true));
            assert_eq!(sample["pageId"], pages[index].raw());
            let description: serde_json::Value = serde_json::from_reader(
                std::fs::File::open(directory.join("frame-01.json")).unwrap(),
            )
            .unwrap();
            assert!(description["lastDecision"].is_null());
            if pages[index] == PageId::BossChoice {
                let evidence = &description["evidence"];
                assert_eq!(evidence["kind"], "bossChoice");
                assert_eq!(evidence["confirmReady"], index == 1);
                assert_eq!(
                    evidence.get("selectedSlot"),
                    Some(&json!((index == 1).then_some(0)))
                );
            }
            let timeline: serde_json::Value = serde_json::from_reader(
                std::fs::File::open(directory.join("timeline.json")).unwrap(),
            )
            .unwrap();
            assert!(timeline["recentInputs"].as_array().unwrap().is_empty());
        }
        assert_eq!(found, [true; 3]);
        assert_eq!(status.borrow().state, RunState::Idle);
        assert_eq!(
            status.borrow().diagnosis.as_ref().unwrap().frame.page,
            PageId::Settlement
        );
        while let Ok(event) = outputs.try_recv() {
            assert!(!matches!(
                event,
                RunEvent::Decision(..)
                    | RunEvent::Delivery { .. }
                    | RunEvent::RecoveryFinished { .. }
            ));
        }
        channels.control.send(Control::Stop).await.unwrap();
        actor.await.unwrap();
        monitor.await.unwrap();
    }
}
