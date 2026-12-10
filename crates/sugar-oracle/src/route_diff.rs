use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    path::Path,
};
use sugar_assets::Assets;
use sugar_core::{
    ActionTag, BoardFingerprint, FrameSnapshot, InputCommand, PageId, PageVisit, RuleContext,
    RuleDecision,
    route_map::{
        FloorProgress, MapConfig, MapEvidence, MapSignals, MapTile, NodePosition, RouteMap,
        RouteNeeds, RouteNode,
    },
};
use sugar_vision::{Config, FLOAT_EXCLUSION, Recognizer, Session, StubOcr};

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<Case>,
    interruptions: Vec<InterruptCase>,
    events: Vec<EventCase>,
}
#[derive(Deserialize)]
struct Case {
    name: String,
    image: Option<String>,
    order: Vec<u8>,
    progress: Option<u8>,
    cutoff: Option<u8>,
    enabled: bool,
    rows: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    input: Evidence,
    expected: Expected,
}
#[derive(Deserialize)]
struct Evidence {
    at: u64,
    origin: Option<[u8; 2]>,
    links: Option<[Option<bool>; 5]>,
    nodes: Option<[u8; 5]>,
    upper: Option<bool>,
    board: Option<u64>,
    #[serde(default)]
    generation: u64,
}
#[derive(Debug, Deserialize, PartialEq)]
struct Expected {
    action: String,
    point: Option<[u16; 2]>,
    progress: Option<u8>,
}
#[derive(Deserialize)]
struct InterruptCase {
    page: u16,
    last: u16,
    event: bool,
    fixed: bool,
}
#[derive(Deserialize)]
struct EventCase {
    image: String,
    direction: u8,
    kind: String,
    point: Option<[u16; 2]>,
    completion: Option<String>,
}

#[derive(Deserialize)]
struct GoldenImage {
    image: String,
    rgba_sha256: String,
    direction: u8,
}

fn floor(value: Option<u8>) -> Option<FloorProgress> {
    Some(match value? {
        10 => FloorProgress::First,
        19 => FloorProgress::BeforeFirstBoss,
        20 => FloorProgress::Second,
        30 => FloorProgress::Third,
        39 => FloorProgress::BeforeFinalBoss,
        40 => FloorProgress::Finished,
        _ => return None,
    })
}

fn synthetic(row: &Evidence) -> Result<MapEvidence> {
    let mut input = MapEvidence::default();
    input.upper = row.upper;
    input.fingerprint = row.board.map(BoardFingerprint);
    input.generation = row.generation;
    let root = row.origin.context("missing synthetic route origin")?;
    let pos = NodePosition::new(root[0], root[1]).context("invalid synthetic route origin")?;
    for col in 1..=4 {
        for i in 1..=5 {
            input.set_origin(NodePosition::new(i, col).unwrap(), Some([i, col] == root));
        }
    }
    for (i, link) in row
        .links
        .context("missing route links")?
        .into_iter()
        .enumerate()
    {
        let to = NodePosition::new(i as u8 + 1, pos.column() + 1)
            .context("invalid synthetic destination")?;
        input.graph.set_link(pos, to, link);
        if link == Some(true) {
            let kind = RouteNode::from_value(row.nodes.context("missing route nodes")?[i])
                .context("invalid node type")?;
            input.graph.set_tile(
                to,
                Some(MapTile {
                    kind,
                    reward: Default::default(),
                }),
            );
        }
    }
    Ok(input)
}

pub fn run(
    zip: &Path,
    fixture: &Path,
    golden_frames: &Path,
    frames: &Path,
    output: &Path,
) -> Result<()> {
    let data: Fixture = serde_json::from_slice(&fs::read(fixture)?)?;
    let assets = Assets::load_pinned(zip)?;
    let recognizer = Recognizer::new(&assets, Some(FLOAT_EXCLUSION))?;
    let ocr = StubOcr::default();
    let mut indices = BTreeMap::new();
    for line in BufReader::new(fs::File::open(golden_frames)?).lines() {
        let image: GoldenImage = serde_json::from_str(&line?)?;
        if image.direction == 0 {
            indices.insert(image.image, image.rgba_sha256);
        }
    }
    let mut rows = 0;
    let mut originals = 0;
    let mut failures = Vec::new();
    for case in data.cases {
        let image = case
            .image
            .as_ref()
            .map(|path| {
                super::load_frame(
                    frames,
                    indices
                        .get(path)
                        .with_context(|| format!("missing frozen image {path}"))?,
                )
            })
            .transpose()?;
        if image.is_some() {
            originals += 1;
        }
        let config = MapConfig {
            farming: case.enabled,
            finish_at: floor(case.cutoff),
            route_order: case
                .order
                .into_iter()
                .map(|value| RouteNode::from_value(value + 1).context("invalid route priority"))
                .collect::<Result<_>>()?,
            ..Default::default()
        };
        let mut map = RouteMap::default();
        map.progress = floor(case.progress);
        let needs = RouteNeeds::default();
        for (index, row) in case.rows.into_iter().enumerate() {
            let evidence = if let Some(image) = &image {
                let cfg = Config {
                    locale: Some("zh-CN".into()),
                    farming_mode: true,
                    ..Default::default()
                };
                let recognition = recognizer.read(image, &mut Session::default(), &cfg, &ocr);
                recognizer
                    .route_evidence(image, &cfg, &recognition, 0)
                    .with_context(|| format!("not a recognized map: {}", case.name))?
            } else {
                synthetic(&row.input)?
            };
            let context = RuleContext {
                frame: FrameSnapshot::known(index as u64 + 1, PageId::Route),
                visit: PageVisit(1),
                now_ms: row.input.at,
                has_suspended: false,
            };
            let result = map.select(&context, &config, &needs, &evidence, MapSignals::default());
            let (action, point) = match result {
                RuleDecision::Offer(action) => {
                    let tag = match action.tag() {
                        ActionTag::RouteSelect => "route",
                        ActionTag::EscapeMenu => "escape",
                        _ => "unexpected",
                    };
                    (
                        tag,
                        match action.input_command() {
                            InputCommand::Tap(point) => Some(point.0),
                            _ => None,
                        },
                    )
                }
                RuleDecision::Idle => ("wait", None),
                RuleDecision::Hold(_) => ("stop", None),
                RuleDecision::Recover(_) => ("recover", None),
                RuleDecision::Milestone(_) => ("milestone", None),
            };
            let result = Expected {
                action: action.into(),
                point,
                progress: map.progress.map(FloorProgress::tenths),
            };
            rows += 1;
            if result != row.expected {
                failures.push(format!(
                    "{} #{}: expected {:?}, Rust {:?}",
                    case.name,
                    index + 1,
                    row.expected,
                    result
                ));
            }
        }
    }
    let map_matches = rows - failures.len();
    let mut events_matched = 0;
    for case in &data.events {
        use sugar_core::route_events::{EventConfig, OpeningPolicy, RouteEvents};
        let image = super::load_frame(
            frames,
            indices
                .get(&case.image)
                .with_context(|| format!("missing frozen event {}", case.image))?,
        )?;
        let image = if case.direction == 0 {
            image
        } else {
            image.reversed()
        };
        let config = Config {
            locale: Some("zh-CN".into()),
            farming_mode: true,
            ..Default::default()
        };
        let recognition = recognizer.read(&image, &mut Session::default(), &config, &ocr);
        let evidence = recognizer.round_evidence(&image, &config, &recognition, 0);
        let context = RuleContext {
            frame: FrameSnapshot {
                subtype: recognition.frame.subtype,
                ..FrameSnapshot::known(1, PageId::Event)
            },
            visit: PageVisit(1),
            now_ms: 2000,
            has_suspended: false,
        };
        let cfg = EventConfig {
            enabled: true,
            opening_policy: OpeningPolicy::RemoveTwo,
            ..Default::default()
        };
        let decision = RouteEvents::default().decide(&context, &cfg, &evidence.route.event);
        let actual = match decision {
            RuleDecision::Idle => ("wait", None, None),
            RuleDecision::Offer(spec) if spec.tag() == ActionTag::EventChoice => {
                match spec.input_command() {
                    InputCommand::Tap(point) => (
                        "tap",
                        Some(point.0),
                        Some(format!("{:?}", spec.completion())),
                    ),
                    _ => ("unexpected", None, None),
                }
            }
            _ => ("unexpected", None, None),
        };
        if actual == (case.kind.as_str(), case.point, case.completion.clone()) {
            events_matched += 1;
        } else {
            failures.push(format!(
                "{} direction {}: expected {:?}, Rust {actual:?} [{:?}]",
                case.image,
                case.direction,
                (&case.kind, case.point, &case.completion),
                evidence
                    .route
                    .event
                    .options
                    .iter()
                    .map(|option| (option.available, option.opening_remove_two))
                    .collect::<Vec<_>>()
            ));
        }
    }
    let interruptions = verify_interruptions(&data.interruptions)?;
    let report = json!({"map_decisions": rows,"frozen_map_originals":originals,
        "map_matches":map_matches,"interrupt_transitions":interruptions,"frozen_event_decisions":data.events.len(),
        "frozen_event_matches":events_matched,"differences":failures});
    fs::write(output, serde_json::to_vec_pretty(&report)?)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    ensure!(failures.is_empty(), "M3-A route decisions differ");
    Ok(())
}

fn verify_interruptions(cases: &[InterruptCase]) -> Result<usize> {
    use sugar_core::{
        EventQuotas, GoalActor, GoalConfig, GoalLedger, GoalName, GoalSection,
        route_events::{EventConfig, EventEvidence},
        route_handlers::{FixedEquipment, RouteObservation, Routes},
    };
    let mut routes = Routes::default();
    let mut ledger = GoalLedger::new(GoalConfig {
        actor: GoalActor::Middle,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3: false,
        targets: vec![],
        quotas: EventQuotas::default(),
    });
    let mut frame = FrameSnapshot::known(1, PageId::Event);
    frame.subtype = Some(3);
    let context = RuleContext {
        frame,
        visit: PageVisit(1),
        now_ms: 100,
        has_suspended: false,
    };
    let award = FixedEquipment {
        name: GoalName::from("冻结样本装备"),
        through_removal: true,
        visit: None,
    };
    routes.observe(
        &context,
        &RouteObservation {
            event_equipment: Some(award.clone()),
            ..Default::default()
        },
        &mut ledger,
    );
    let event = EventEvidence {
        fixed: Some(2),
        ..Default::default()
    };
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut warmed = context;
    warmed.now_ms += 500;
    let _ = routes.events.decide(&warmed, &config, &event);
    for (index, step) in cases.iter().enumerate() {
        let page = PageId::from_raw(step.page).context("invalid interrupt case")?;
        let frame = FrameSnapshot::known(index as u64 + 2, page);
        let context = RuleContext {
            frame,
            visit: PageVisit(index as u64 + 2),
            now_ms: 200 + index as u64,
            has_suspended: true,
        };
        routes.observe(&context, &RouteObservation::default(), &mut ledger);
        ensure!(
            routes
                .last_frame
                .is_some_and(|anchor| anchor.page.raw() == step.last),
            "interrupt changed last route page"
        );
        ensure!(
            (routes.fixed_equipment.as_ref() == Some(&award)) == step.fixed,
            "interrupt changed fixed equipment"
        );
        ensure!(
            routes.events.selection_active() == step.event,
            "interrupt changed event selection"
        );
    }
    Ok(cases.len())
}
