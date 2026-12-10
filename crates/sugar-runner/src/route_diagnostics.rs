use std::{collections::VecDeque, fmt, sync::Arc};

use sugar_core::{
    ActionIntent, ActionTag, InputCommand,
    route_survey::MapView,
    route_survey_runtime::{RouteDecision, RouteDecisionState},
};
use sugar_vision::RgbaFrame;

use crate::Diagnosis;

const LIMIT: usize = 12;

#[derive(Clone)]
pub struct RouteSurveyFrame {
    pub image: RgbaFrame,
    pub diagnosis: Arc<Diagnosis>,
    pub decision: RouteDecision,
    pub view: Option<MapView>,
    pub verified: Option<Arc<MapView>>,
}

impl fmt::Debug for RouteSurveyFrame {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output
            .debug_struct("RouteSurveyFrame")
            .field("sequence", &self.diagnosis.frame.sequence)
            .field("decision", &self.decision)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
pub(crate) struct RouteSurveyTrace {
    frames: Option<VecDeque<RouteSurveyFrame>>,
}

impl RouteSurveyTrace {
    pub fn clear(&mut self) {
        self.frames = None;
    }

    /// Collect only the exact frames behind the automatic survey's map actions.
    pub fn record(
        &mut self,
        intent: &ActionIntent,
        decision: &RouteDecision,
        expanded_verified: bool,
        frame: impl FnOnce() -> RouteSurveyFrame,
    ) -> Option<Arc<[RouteSurveyFrame]>> {
        match (&intent.action, &intent.input, expanded_verified) {
            (ActionTag::Navigate, InputCommand::Tap(point), false)
                if point.0 == [505, 472] && decision.state == RouteDecisionState::Scanning =>
            {
                self.frames = Some(VecDeque::with_capacity(LIMIT));
            }
            (ActionTag::Scroll, InputCommand::Swipe { .. }, true)
                if decision.state == RouteDecisionState::Scanning =>
            {
                if let Some(frames) = &mut self.frames {
                    push(frames, frame());
                }
            }
            (ActionTag::Navigate, InputCommand::Tap(point), true) if point.0 == [104, 670] => {
                let mut frames = self.frames.take()?;
                if decision.state == RouteDecisionState::Fallback {
                    push(&mut frames, frame());
                    return Some(frames.into_iter().collect());
                }
            }
            (ActionTag::RouteSelect, _, false) => self.clear(),
            _ => {}
        }
        None
    }
}

fn push(frames: &mut VecDeque<RouteSurveyFrame>, frame: RouteSurveyFrame) {
    if frames.len() == LIMIT {
        frames.pop_front();
    }
    frames.push_back(frame);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Diagnosis;
    use sugar_core::{
        ActionIntent, AttemptId, FrameSnapshot, LogicalPoint, PageId, PageVisit,
        route_survey_runtime::RouteDecision,
    };

    #[test]
    fn captures_the_exact_bounded_failed_scan_once_and_discards_success() {
        let mut trace = RouteSurveyTrace::default();
        let image = RgbaFrame::new(vec![0; sugar_vision::FRAME_BYTES]).unwrap();
        let decision = |state| RouteDecision {
            state,
            reason: String::new(),
            pick: None,
            next: Vec::new(),
            season: Default::default(),
        };
        let scanning = decision(RouteDecisionState::Scanning);
        let fallback = decision(RouteDecisionState::Fallback);
        let record = |trace: &mut RouteSurveyTrace,
                      action,
                      input,
                      verified,
                      sequence,
                      decision: &RouteDecision| {
            let intent = ActionIntent {
                action,
                input,
                attempt: AttemptId(sequence),
                visit: PageVisit(1),
                transaction: None,
            };
            trace.record(&intent, decision, verified, || RouteSurveyFrame {
                image: image.clone(),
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
                decision: decision.clone(),
                view: None,
                verified: None,
            })
        };
        let open = || InputCommand::Tap(LogicalPoint::new(505, 472));
        let close = || InputCommand::Tap(LogicalPoint::new(104, 670));
        let swipe = || InputCommand::Swipe {
            from: LogicalPoint::new(850, 423),
            to: LogicalPoint::new(530, 423),
            path: Box::new([]),
            duration_ms: 650,
            end_hold_ms: 130,
        };
        assert!(record(&mut trace, ActionTag::Navigate, open(), false, 1, &scanning).is_none());
        assert!(record(&mut trace, ActionTag::Scroll, swipe(), false, 2, &scanning).is_none());
        let first = 3;
        for n in first..first + LIMIT as u64 {
            assert!(record(&mut trace, ActionTag::Scroll, swipe(), true, n, &scanning).is_none());
        }
        let last = first + LIMIT as u64;
        let failed = record(
            &mut trace,
            ActionTag::Navigate,
            close(),
            true,
            last,
            &fallback,
        )
        .unwrap();
        assert_eq!(failed.len(), LIMIT);
        assert_eq!(failed.first().unwrap().diagnosis.frame.sequence, first + 1);
        assert_eq!(failed.last().unwrap().diagnosis.frame.sequence, last);
        assert!(
            record(
                &mut trace,
                ActionTag::Navigate,
                close(),
                true,
                last + 1,
                &fallback
            )
            .is_none()
        );

        assert!(
            record(
                &mut trace,
                ActionTag::Navigate,
                open(),
                false,
                last + 2,
                &scanning
            )
            .is_none()
        );
        assert!(
            record(
                &mut trace,
                ActionTag::Scroll,
                swipe(),
                true,
                last + 3,
                &scanning
            )
            .is_none()
        );
        assert!(
            record(
                &mut trace,
                ActionTag::Navigate,
                close(),
                true,
                last + 4,
                &scanning
            )
            .is_none()
        );
        assert!(
            record(
                &mut trace,
                ActionTag::Navigate,
                close(),
                true,
                last + 5,
                &fallback
            )
            .is_none()
        );
    }
}
