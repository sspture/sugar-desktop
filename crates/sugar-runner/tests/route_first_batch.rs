use std::{
    env, fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sugar_core::{
    ActionTag, DeliveryReport, EngineStep, FrameSnapshot, GoalLedger, PageId, Recovery, WaitReason,
    round::{Round, RoundConfig},
    route_events::{EventIdentity, EventTitle},
    settings::{SettingsCatalog, SugarSettings},
};
use sugar_driver::{ReplayDelivery, ReplayDriver, TimedDriver};
use sugar_ocr_onnx::LocalOcr;
use sugar_runner::{
    CN_GAME_PACKAGE, Control, InputRejection, LiveObserver, ObservedFrame, Observer, RunEvent,
    Runner,
};
use sugar_vision::{Config, RgbaFrame};
use tokio::time::timeout;

fn local(name: &str) -> PathBuf {
    env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("set {name}"))
}

fn frame(name: &str) -> RgbaFrame {
    let pixels = image::open(local("SUGAR_AUDIT_ROUTE_DIR").join(name))
        .unwrap()
        .into_rgba8();
    assert_eq!(pixels.dimensions(), (1280, 720));
    RgbaFrame::new(pixels.into_raw()).unwrap()
}

enum Fault {
    CloseAnchor(Arc<AtomicBool>),
    EventBinding,
}

struct FaultObserver {
    live: LiveObserver<LocalOcr>,
    fault: Fault,
}

impl Observer for FaultObserver {
    fn clear(&mut self) {
        self.live.clear();
    }

    fn observe(
        &mut self,
        image: &RgbaFrame,
        sequence: u64,
        config: &RoundConfig,
        goals: &GoalLedger,
    ) -> anyhow::Result<ObservedFrame> {
        let mut seen = self.live.observe(image, sequence, config, goals)?;
        match &self.fault {
            Fault::CloseAnchor(lose_page) if seen.diagnosis.frame.page == PageId::ExpandedMap => {
                // Retain the real foreground witness; only same-page exit recognition failed.
                seen.rules.season.s1.expanded_controls_verified = false;
                if lose_page.load(Ordering::Relaxed) {
                    seen.diagnosis.frame =
                        FrameSnapshot::unknown(sequence, seen.diagnosis.frame.motion);
                }
            }
            Fault::EventBinding if seen.diagnosis.frame.page == PageId::Event => {
                // Real scene and layout, but the catalog's required follow-up did not bind.
                let event = &mut seen.rules.route.event;
                event.identity = EventIdentity::Ambiguous;
                event.stage = None;
                event.title = EventTitle::Unread;
                event.fixed = None;
                event.title_preset = None;
                event.configured_followup = true;
                event.fallback_panels.clear();
            }
            _ => {}
        }
        Ok(seen)
    }
}

fn ready(fault: Fault) -> (FaultObserver, Round) {
    let mut live = LiveObserver::load_local(local("SUGAR_AUDIT_ASSETS"), Config::default(), None)
        .unwrap()
        .with_route_survey();
    let catalog = SettingsCatalog::new(live.assets()).unwrap();
    let data = fs::read(local("SUGAR_AUDIT_SETTINGS")).unwrap();
    let mut run = SugarSettings::decode_active(&data, &catalog)
        .unwrap()
        .compile(&catalog, false)
        .unwrap();
    live.prepare(&mut run.round);
    run.round.routes.map.farming = true;
    run.round.routes.event.enabled = true;
    run.round.routes.event.declare_battle = false;
    run.round.disable_route_survey = false;
    live.configure_vision(Config {
        season: run.effective_season.map(i64::from),
        ..Config::default()
    });
    (
        FaultObserver { live, fault },
        Round::new(run.engine, run.round, GoalLedger::new(run.goals), 0),
    )
}

#[tokio::test]
#[ignore = "requires the local CN route captures and portable runtime bundle"]
async fn real_map_frames_disabled_survey_back_is_gated_and_does_not_tap_the_lost_anchor() {
    for (lose_page, package, expected) in [
        (false, CN_GAME_PACKAGE, DeliveryReport::Sent),
        (true, CN_GAME_PACKAGE, DeliveryReport::Sent),
        (true, "offline.foreign-foreground", DeliveryReport::NotSent),
    ] {
        map_close_with_fault(lose_page, package, expected).await;
    }
}

async fn map_close_with_fault(lose_page: bool, package: &str, expected: DeliveryReport) {
    let obscured = Arc::new(AtomicBool::new(false));
    let (observer, round) = ready(Fault::CloseAnchor(Arc::clone(&obscured)));
    let compact = frame("frame-1796889139372-0.png");
    let expanded = frame("frame-1796889150721-1.png");
    let frames = (0..2)
        .map(|_| compact.clone())
        .chain((0..30).map(|_| expanded.clone()))
        .collect();
    let driver = ReplayDriver::new(frames, Some(package.to_owned()))
        .with_simulated_delivery([ReplayDelivery::Sent, ReplayDelivery::Sent]);
    let (runner, mut channels) = Runner::new(
        TimedDriver::new(driver, Duration::from_secs(2)),
        observer,
        round,
    );
    let task = tokio::spawn(runner.run());
    channels.control.send(Control::Start).await.unwrap();
    timeout(Duration::from_secs(10), async {
        let mut expanded_seen = false;
        let mut expected_delivery = None;
        let mut foreground_rejected = false;
        loop {
            match channels.events.recv().await.unwrap() {
                RunEvent::Decision(EngineStep::Wait(WaitReason::Idle), _, Some(route))
                    if !expanded_seen && route.reason.contains("展开地图，读取") =>
                {
                    // Idle here means Round confirmed the map; a first candidate frame is insufficient.
                    if channels
                        .status
                        .borrow()
                        .page
                        .is_some_and(|page| page.page == PageId::ExpandedMap)
                    {
                        expanded_seen = true;
                        channels
                            .control
                            .send(Control::RouteNavigation(false))
                            .await
                            .unwrap();
                        obscured.store(lose_page, Ordering::Relaxed);
                    }
                }
                RunEvent::Decision(EngineStep::Act(intent), _, _)
                    if intent.action == ActionTag::RecoveryBack =>
                {
                    assert!(expanded_seen);
                    expected_delivery = Some(intent.attempt);
                }
                RunEvent::Delivery { attempt, report } if Some(attempt) == expected_delivery => {
                    assert_eq!(report, expected);
                    assert_eq!(foreground_rejected, report == DeliveryReport::NotSent);
                    break;
                }
                RunEvent::InputRejected { attempt, reason }
                    if Some(attempt) == expected_delivery =>
                {
                    assert_eq!(reason, InputRejection::ForeignForeground);
                    foreground_rejected = true;
                }
                RunEvent::Decision(EngineStep::Act(intent), _, _) => {
                    assert_eq!(
                        intent.action,
                        ActionTag::Navigate,
                        "unexpected map input {intent:?}"
                    );
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    channels.control.send(Control::Stop).await.unwrap();
    task.await.unwrap();
}

#[tokio::test]
#[ignore = "requires the local CN event capture and portable runtime bundle"]
async fn real_event_with_failed_binding_rechecks_only_a_bounded_number_of_times() {
    let (observer, round) = ready(Fault::EventBinding);
    let image = frame("frame-1796882859387-0.png");
    let driver = ReplayDriver::new(vec![image; 75], Some(CN_GAME_PACKAGE.to_owned()));
    let (runner, mut channels) = Runner::new(
        TimedDriver::new(driver, Duration::from_secs(2)),
        observer,
        round,
    );
    let task = tokio::spawn(runner.run());
    channels.control.send(Control::Start).await.unwrap();
    timeout(Duration::from_secs(9), async {
        let mut reviewed = 0;
        loop {
            match channels.events.recv().await.unwrap() {
                RunEvent::Decision(EngineStep::Recover(recovery), Some(event), _) => {
                    assert_eq!(event.recovery_reason, Some("事件后续阶段未绑定"));
                    if recovery.ticket.is_some() {
                        assert_eq!(recovery.reason, Recovery::StaticUnknown);
                        assert!((1..=3).contains(&reviewed));
                        break;
                    }
                    assert_eq!(recovery.reason, Recovery::RecheckFrame);
                    reviewed += 1;
                }
                RunEvent::Decision(EngineStep::Act(intent), _, _) => {
                    panic!("unverified event input {intent:?}")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    channels.control.send(Control::Stop).await.unwrap();
    task.await.unwrap();
}
