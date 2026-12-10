use std::collections::VecDeque;

use serde_json::{Value, json};
use sugar_runner::{FrameTiming, InputTiming, TimingEvent};

use super::RuntimeEvent;

#[derive(Default)]
pub(super) struct History {
    frames: VecDeque<FrameTiming>,
    inputs: VecDeque<InputTiming>,
    events: VecDeque<RuntimeEvent>,
    dropped: u64,
}

fn push<T>(queue: &mut VecDeque<T>, value: T, limit: usize) {
    if queue.len() == limit {
        queue.pop_front();
    }
    queue.push_back(value);
}

impl History {
    pub(super) fn timing(&mut self, event: &TimingEvent) {
        match event {
            TimingEvent::Frame(frame) => push(&mut self.frames, frame.clone(), 256),
            TimingEvent::Input(input) => push(&mut self.inputs, input.clone(), 80),
        }
    }

    pub(super) fn event(&mut self, event: &RuntimeEvent) {
        if event.kind != "status" {
            push(&mut self.events, event.clone(), 128);
        }
    }

    pub(super) fn dropped(&mut self, count: u64) {
        self.dropped = self.dropped.saturating_add(count);
    }

    pub(super) fn snapshot(&self, saved: Option<&FrameTiming>) -> Value {
        self.timeline(saved, false)
    }

    pub(super) fn for_incident(&self, saved: Option<&FrameTiming>) -> Value {
        self.timeline(saved.or_else(|| self.frames.back()), true)
    }

    fn timeline(&self, saved: Option<&FrameTiming>, incident: bool) -> Value {
        let minimum_us = saved.map_or(0, |saved| saved.capture_end_us.saturating_sub(30_000_000));
        let frames: Vec<_> = self
            .frames
            .iter()
            .filter(|frame| {
                saved.is_some_and(|saved| {
                    frame.session_start_unix_us == saved.session_start_unix_us
                        && frame.capture_end_us >= minimum_us
                        && frame.capture_end_us < saved.capture_end_us
                        && frame
                            .sequence
                            .zip(saved.sequence)
                            .is_none_or(|(frame, saved)| frame < saved)
                })
            })
            .collect();
        let inputs: Vec<_> = self
            .inputs
            .iter()
            .filter(|input| {
                saved.is_some_and(|saved| {
                    input.session_start_unix_us == saved.session_start_unix_us
                        && input.dispatch_start_us >= minimum_us
                        && input
                            .sequence
                            .zip(saved.sequence)
                            .is_some_and(|(input, saved)| input <= saved)
                })
            })
            .collect();
        let same_frame = inputs.iter().rev().find(|input| {
            saved.is_some_and(|saved| {
                saved.sequence == input.sequence && saved.attempt_id == Some(input.attempt_id)
            })
        });
        let recent = super::model::epoch_ms().saturating_sub(30_000);
        let events = self.events.iter().filter(|event| event.time_ms >= recent).map(|event| {
            if incident && matches!(event.kind, "error" | "connection" | "diagnostic" | "control") {
                // Runtime errors may contain local paths or device serials.
                json!({"timeMs": event.time_ms, "kind": event.kind, "stage": event.data["stage"]})
            } else {
                json!(event)
            }
        }).collect::<Vec<_>>();
        json!({
            "previousFrames": frames,
            "recentInputs": inputs,
            "lastInput": inputs.last(),
            "savedFrameInput": same_frame,
            "recentSessionEvents": events,
            "droppedRunnerEvents": self.dropped,
        })
    }
}

pub(super) fn frame_timing(timing: &FrameTiming) -> Value {
    let difference = |start: Option<u64>, end: Option<u64>| {
        start
            .zip(end)
            .and_then(|(start, end)| end.checked_sub(start))
    };
    json!({
        "timestamps": timing,
        "durationUs": {
            "scheduleLate": timing.capture_start_us.saturating_sub(timing.capture_due_us),
            "capture": timing.capture_end_us.saturating_sub(timing.capture_start_us),
            "observerQueue": difference(Some(timing.capture_end_us), timing.observer_start_us),
            "recognition": difference(timing.observer_start_us, timing.observer_end_us),
            "observerReturn": difference(timing.observer_end_us, timing.observation_received_us),
            "decision": difference(timing.decision_start_us, timing.decision_end_us),
        }
    })
}

pub(super) fn frame_description(diagnosis: &sugar_runner::Diagnosis) -> Value {
    use sugar_core::{CrystalSpend, EngineStep, WaitReason};

    let frame = diagnosis.frame;
    let decision = diagnosis.last_decision.as_ref().map(|decision| {
        let mut value = match &decision.step {
            EngineStep::Wait(WaitReason::BackoffUntil(until)) => json!({
                "kind": "wait", "reason": "BackoffUntil", "untilRunnerMs": until,
            }),
            EngineStep::Wait(reason) => {
                json!({"kind": "wait", "reason": format!("{reason:?}")})
            }
            EngineStep::Act(intent) => json!({
                "kind": "action", "action": format!("{:?}", intent.action),
                "input": format!("{:?}", intent.input),
                "attemptId": intent.attempt.0.to_string(),
                "transactionId": intent.transaction.map(|id| id.0.to_string()),
            }),
            EngineStep::HoldForUser(reason) => {
                json!({"kind": "pause", "reason": format!("{reason:?}")})
            }
            EngineStep::Collected(receipt) => json!({
                "kind": "receipt", "transactionId": receipt.transaction.0.to_string(),
                "action": format!("{:?}", receipt.action),
            }),
            EngineStep::Recover(intent) => {
                json!({"kind": "recovery", "reason": format!("{:?}", intent.reason)})
            }
        };
        value["sourceSequence"] = decision.sequence.into();
        value["forSavedFrame"] = (decision.sequence == frame.sequence).into();
        value
    });
    json!({
        "sequence": frame.sequence,
        "pageId": frame.page.raw(),
        "subtype": frame.subtype,
        "sourceSize": diagnosis.source_size,
        "inputRotation": diagnosis.input_rotation.map(|rotation| format!("{rotation:?}")),
        "proof": diagnosis.proof,
        "missing": diagnosis.missing,
        "ocrAvailable": diagnosis.ocr_available,
        "complete": frame.is_complete(),
        "recognizerRotation": frame.rotation.map(|rotation| format!("{rotation:?}")),
        "networkRetry": frame.flags.network_retry,
        "overlayIncomplete": frame.flags.overlay_incomplete,
        "blankFlash": frame.flags.blank_flash,
        "timing": diagnosis.timing.as_deref().map(frame_timing),
        "crystalGuard": frame.flags.crystal_spend.map(|guard| match guard {
            CrystalSpend::Cancel(point) => json!({"state": "cancelOnly", "cancelPoint": point.0}),
            CrystalSpend::ConfirmOnly => json!({"state": "noSafeCancel"}),
        }),
        "evidence": diagnosis.evidence.as_deref(),
        "lastDecision": decision,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_timeline_excludes_later_frames_and_marks_only_the_matching_input() {
        let mut history = History::default();
        let frame = |session, seq| FrameTiming {
            session_start_unix_us: session,
            sequence: Some(seq),
            capture_end_us: seq * 100,
            attempt_id: Some(seq),
            ..FrameTiming::default()
        };
        for (session, seq) in [(5, 2), (5, 3), (9, 1), (5, 4)] {
            history.timing(&TimingEvent::Frame(frame(session, seq)));
            history.timing(&TimingEvent::Input(InputTiming {
                session_start_unix_us: session,
                sequence: Some(seq),
                attempt_id: seq,
                transaction_id: None,
                page_visit: 1,
                action: "Navigate".into(),
                dispatch_start_us: seq * 100,
                foreground_start_us: None,
                foreground_end_us: None,
                driver_start_us: Some(seq * 101),
                report_us: seq * 102,
                report: "Sent".into(),
                crossed_delivery_boundary: true,
            }));
        }
        let saved = frame(5, 3);
        let snapshot = history.snapshot(Some(&saved));
        assert_eq!(snapshot["previousFrames"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["previousFrames"][0]["sequence"], 2);
        assert_eq!(snapshot["recentInputs"].as_array().unwrap().len(), 2);
        assert_eq!(snapshot["savedFrameInput"]["attemptId"], 3);
        assert_eq!(snapshot["lastInput"]["report"], "Sent");
        let no_action = FrameTiming {
            attempt_id: None,
            ..saved
        };
        assert!(history.snapshot(Some(&no_action))["savedFrameInput"].is_null());
    }
}
