use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::json;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
};
use sugar_assets::Assets;
use sugar_core::{
    ActionTag, EngineConfig, EngineStep, FrameSnapshot, GoalActor, GoalConfig, GoalLedger,
    GoalSection, InputCommand, PageId,
    reward_flow::{TreasuryLayout, TreasuryWitness},
    round::{Round, RoundConfig},
};
use sugar_vision::{Config, FrameEvidence, Recognizer, Session, StubOcr};

#[derive(Deserialize)]
struct Fixture {
    image: String,
    point: [u16; 2],
    samples: Vec<Sample>,
    dialogue: Vec<String>,
    dialogue_next: [u16; 2],
}
#[derive(Deserialize)]
struct Sample {
    sequence: u64,
    collected: bool,
}
#[derive(Deserialize)]
struct ImageRow {
    image: String,
    rgba_sha256: String,
}

pub fn run(zip: &Path, fixture: &Path, golden: &Path, frames: &Path, output: &Path) -> Result<()> {
    let fixture: Fixture = serde_json::from_slice(&fs::read(fixture)?)?;
    let images = BufReader::new(fs::File::open(golden)?);
    let mut rows = images.lines();
    let digest = loop {
        let line = rows
            .next()
            .context("treasury image is absent from frozen Oracle")??;
        let row: ImageRow = serde_json::from_str(&line)?;
        if row.image == fixture.image {
            break row.rgba_sha256;
        }
    };
    let normal = super::load_frame(frames, &digest)?;
    let assets = Assets::load_pinned(zip)?;
    let detector = Recognizer::new(&assets, Some(sugar_vision::FLOAT_EXCLUSION))?;
    let config = Config {
        locale: Some("zh-CN".into()),
        season: Some(4),
        farming_mode: true,
        ..Default::default()
    };
    let mut original_matches = 0;
    for image in [normal.clone(), normal.reversed()] {
        let recognition = detector.read(
            &image,
            &mut Session::default(),
            &config,
            &StubOcr::default(),
        );
        let evidence = detector.round_evidence(&image, &config, &recognition, 0);
        let mut cfg = RoundConfig::default();
        cfg.routes.event.enabled = true;
        let goals = GoalLedger::new(GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            targets: Vec::new(),
            quotas: Default::default(),
        });
        let mut round = Round::new(EngineConfig::default(), cfg, goals, 0);
        let frame = |seq| {
            recognition
                .frame
                .to_snapshot(seq, FrameEvidence::default())
                .expect("fixture frame")
        };
        round.on_frame(500, frame(1), &evidence);
        round.on_frame(1000, frame(2), &evidence);
        let EngineStep::Act(intent) = round.on_frame(1700, frame(3), &evidence).engine else {
            anyhow::bail!(
                "no treasury pickup on frozen original; {:?}",
                evidence.route.event.treasury
            );
        };
        ensure!(
            intent.action == ActionTag::TreasuryPickup
                && matches!(intent.input,InputCommand::Tap(point) if point.0==fixture.point)
        );
        round.control(
            1710,
            sugar_core::EngineEvent::Delivery(intent.attempt, sugar_core::DeliveryReport::Sent),
        );
        let mut after = evidence.clone();
        after.route.event.treasury = Some(TreasuryWitness {
            layout: TreasuryLayout::Live,
            visible: [Some(false), Some(true), Some(true)],
        });
        for row in &fixture.samples {
            let mut observed = FrameSnapshot::known(row.sequence + 2, PageId::Event);
            observed.subtype = Some(1);
            observed.rotation = after.route.treasury_rotation;
            let actual = round.on_frame(2000 + row.sequence, observed, &after).engine;
            ensure!(
                matches!(actual, EngineStep::Collected(_)) == row.collected,
                "treasury postcondition at {} differs",
                row.sequence
            );
        }
        original_matches += 1;
    }
    ensure!(
        fixture.dialogue == ["wait", "stop"],
        "pinned dialogue hold changed"
    );
    verify_dialogue(fixture.dialogue_next)?;
    let report = json!({"treasury_frozen_directions":original_matches,"treasury_disappearance_cases":fixture.samples.len()*original_matches,"dialogue_guard_and_next":3});
    fs::write(output, serde_json::to_vec_pretty(&report)?)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn verify_dialogue(next: [u16; 2]) -> Result<()> {
    use sugar_core::{
        PageVisit, RuleContext, RuleDecision,
        route_events::{
            EventConfig, EventEvidence, EventIdentity, EventOption, EventTitle, FallbackPanel,
            RouteEvents,
        },
    };
    let view = EventEvidence {
        identity: EventIdentity::Unknown,
        title: EventTitle::Verified,
        options: vec![
            EventOption {
                available: Some(true),
                ..Default::default()
            };
            3
        ],
        fallback_panels: vec![
            FallbackPanel {
                available: true,
                ..Default::default()
            };
            3
        ],
        ..Default::default()
    };
    let ctx = |seq, time, page, visit| RuleContext {
        frame: FrameSnapshot {
            subtype: (page == PageId::Event).then_some(3),
            ..FrameSnapshot::known(seq, page)
        },
        visit: PageVisit(visit),
        now_ms: time,
        has_suspended: false,
    };
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut events = RouteEvents::default();
    let _ = events.decide(&ctx(1, 0, PageId::Event, 1), &config, &view);
    let _ = events.decide(&ctx(2, 600, PageId::Event, 1), &config, &view);
    ensure!(
        matches!(events.decide(&ctx(3,1200,PageId::Event,1),&config,&view),RuleDecision::Offer(spec) if spec.tag()==ActionTag::EventFallbackConfirm)
    );
    events.observe_transition(&ctx(4, 1600, PageId::Story, 2), &EventEvidence::default());
    for (seq, time) in [(5, 5000), (6, 6500), (7, 6501)] {
        ensure!(
            events.decide(&ctx(seq, time, PageId::Event, 3), &config, &view) == RuleDecision::Idle
        );
    }
    ensure!(
        matches!(events.decide(&ctx(8,7001,PageId::Event,3),&config,&view),
        RuleDecision::Offer(spec) if spec.input_command()==&InputCommand::Tap(next.into()))
    );
    Ok(())
}
