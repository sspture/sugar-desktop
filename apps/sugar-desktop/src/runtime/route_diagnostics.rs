use serde_json::{Value, json};
use sugar_core::{EngineStep, route_survey::MapView};
use sugar_runner::RouteSurveyFrame;

use super::diagnostics::frame_description as describe_frame;

pub(super) fn frame_description(shot: &RouteSurveyFrame) -> Value {
    let diagnosis = &shot.diagnosis;
    let frame = diagnosis.frame;
    let action = diagnosis
        .last_decision
        .as_ref()
        .and_then(|decision| match &decision.step {
            EngineStep::Act(intent) if decision.sequence == frame.sequence => Some(json!({
                "tag": format!("{:?}", intent.action),
                "attemptId": intent.attempt.0,
                "input": format!("{:?}", intent.input),
            })),
            _ => None,
        });
    let mut description = describe_frame(diagnosis);
    description["routeSurvey"] = json!({
        "decision": {"state": format!("{:?}", shot.decision.state), "reason": shot.decision.reason},
        "action": action,
        "viewport": shot.view.as_ref().map(describe_map),
        "verifiedPrefix": shot.verified.as_deref().map(describe_map),
    });
    description
}

fn describe_map(map: &MapView) -> Value {
    let columns: Vec<_> = map
        .columns
        .iter()
        .map(|rows| rows.map(|tile| tile.map(|tile| format!("{:?}", tile.kind))))
        .collect();
    let links: Vec<_> = map
        .links
        .iter()
        .map(|(from, to)| json!({"from": from, "to": to}))
        .collect();
    json!({"start": map.start, "columns": columns, "links": links, "bossFrom": map.boss_from})
}

#[cfg(test)]
mod tests {
    use std::{fs::File, io::Read, sync::Arc};

    use super::*;
    use crate::runtime::incidents::{Evidence, Store};
    use sugar_core::{
        FrameSnapshot, PageId,
        route_map::{MapTile, RouteNode},
        route_survey_runtime::{RouteDecision, RouteDecisionState},
    };
    use sugar_runner::Diagnosis;
    use sugar_vision::RgbaFrame;
    use zip::ZipArchive;

    #[test]
    fn retains_one_survey_incident_with_exact_pixels_and_the_matching_graph() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("diagnostics");
        let bytes = vec![37; sugar_vision::FRAME_BYTES];
        let make = |sequence| RouteSurveyFrame {
            image: RgbaFrame::new(bytes.clone()).unwrap(),
            diagnosis: Arc::new(Diagnosis {
                frame: FrameSnapshot::known(sequence, PageId::ExpandedMap),
                source_size: [1280, 720],
                proof: None,
                missing: Vec::new(),
                input_rotation: None,
                ocr_available: false,
                evidence: None,
                last_decision: None,
                timing: None,
            }),
            decision: RouteDecision {
                state: RouteDecisionState::Fallback,
                reason: "重叠未核实".into(),
                pick: None,
                next: Vec::new(),
                season: Default::default(),
            },
            view: Some(MapView {
                columns: vec![[
                    Some(MapTile {
                        kind: RouteNode::Shop,
                        reward: Default::default(),
                    }),
                    None,
                    None,
                    None,
                    None,
                ]],
                boss_from: [(0, 1)].into(),
                ..MapView::default()
            }),
            verified: None,
        };
        let store = Store::new(directory);
        let first = Evidence::Survey(vec![make(5), make(6)].into())
            .archive(&store, 100, json!({}))
            .unwrap();
        let latest = Evidence::Survey(vec![make(12)].into())
            .archive(&store, 200, json!({}))
            .unwrap();
        assert_eq!(latest.id, first.id);
        assert_eq!(latest.count, 2);
        assert_eq!(store.list().unwrap().as_array().unwrap().len(), 1);
        assert!(
            store.preview(&first.id, 1).unwrap()["image"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        let mut archive =
            ZipArchive::new(File::open(store.export(&first.id).unwrap()).unwrap()).unwrap();
        assert_eq!(archive.len(), 6);
        let manifest: Value =
            serde_json::from_reader(archive.by_name("manifest.json").unwrap()).unwrap();
        assert_eq!(manifest["count"], 2);
        assert_eq!(manifest["imageCount"], 2);
        let metadata: Value =
            serde_json::from_reader(archive.by_name("frame-01.json").unwrap()).unwrap();
        assert_eq!(metadata["sequence"], 5);
        assert_eq!(metadata["routeSurvey"]["viewport"]["columns"][0][0], "Shop");
        assert_eq!(
            metadata["routeSurvey"]["viewport"]["bossFrom"],
            json!([[0, 1]])
        );
        let mut png = Vec::new();
        archive
            .by_name("frame-01.png")
            .unwrap()
            .read_to_end(&mut png)
            .unwrap();
        let image = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(image.dimensions(), (1280, 720));
        assert_eq!(image.into_raw(), bytes);
    }
}
