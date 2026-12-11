use super::*;
use sugar_core::{ActionIntent, AttemptId, FrameSnapshot, LogicalPoint, PageVisit};

fn shot(sequence: u64, page: PageId) -> IncidentFrame {
    IncidentFrame {
        image: RgbaFrame::new(vec![0; sugar_vision::FRAME_BYTES]).unwrap(),
        diagnosis: Arc::new(Diagnosis {
            frame: FrameSnapshot::known(sequence, page),
            source_size: [1280, 720],
            proof: None,
            missing: Vec::new(),
            input_rotation: None,
            ocr_available: false,
            evidence: None,
            last_decision: None,
            timing: None,
        }),
    }
}

fn click(sequence: u64, tag: ActionTag, x: u16, y: u16) -> EngineStep {
    EngineStep::Act(ActionIntent {
        action: tag,
        input: InputCommand::Tap(LogicalPoint::new(x, y)),
        attempt: AttemptId(sequence),
        transaction: None,
        visit: PageVisit(1),
    })
}

fn dispatch(
    trace: &mut IncidentTrace,
    page: PageId,
    sequence: u64,
    rules: &RoundObservation,
    step: EngineStep,
) -> Option<DiagnosticIncident> {
    let shot = shot(sequence, page);
    assert!(
        trace
            .observe(IncidentObservation {
                now_ms: sequence * 1_000,
                season: Season::S4,
                visit: PageVisit(1),
                confirmed: true,
                postcondition: true,
                step: &step,
                image: &shot.image,
                diagnosis: &shot.diagnosis,
                rules,
            })
            .is_none()
    );
    trace.delivery(AttemptId(sequence), DeliveryReport::Sent, None)
}

#[test]
fn shop_cancel_loop_emits_one_key_with_matching_frames_and_real_changes_reset_it() {
    let mut trace = IncidentTrace::default();
    let mut shop = RoundObservation::default();
    shop.route.shop.credits = Some(500);
    shop.route.shop.refresh_price = Some(sugar_core::route_shop::RefreshPrice::Free);
    let mut modal = RoundObservation::default();
    modal.common.modal.safe_cancel = Some(LogicalPoint::new(395, 505));
    let mut records = Vec::new();
    for n in 1..=10 {
        let refresh = click(n * 2, ActionTag::Navigate, 150, 674);
        records.extend(dispatch(&mut trace, PageId::Shop, n * 2, &shop, refresh));
        let cancel = click(n * 2 + 1, ActionTag::DismissModal, 395, 505);
        assert!(dispatch(&mut trace, PageId::Confirmation, n * 2 + 1, &modal, cancel).is_none());
    }
    assert_eq!(records.len(), 9);
    assert!(records.iter().all(|item| item.key == records[0].key));
    assert_eq!(
        records[0]
            .frames
            .iter()
            .map(|frame| frame.diagnosis.frame.sequence)
            .collect::<Vec<_>>(),
        [2, 3, 4]
    );
    for n in 11..=20 {
        shop.route.shop.credits = Some(n * 100);
        let seq = u64::from(n * 2);
        assert!(
            dispatch(
                &mut trace,
                PageId::Shop,
                seq,
                &shop,
                click(seq, ActionTag::Navigate, 150, 674)
            )
            .is_none()
        );
        assert!(
            dispatch(
                &mut trace,
                PageId::Confirmation,
                seq + 1,
                &modal,
                click(seq + 1, ActionTag::DismissModal, 395, 505)
            )
            .is_none()
        );
    }
}

#[test]
fn waiting_for_battle_loading_or_normal_event_never_archives() {
    let mut trace = IncidentTrace::default();
    for page in [PageId::Battle, PageId::Loading, PageId::Event] {
        let shot = shot(1, page);
        for tick in 0..120 {
            assert!(
                trace
                    .observe(IncidentObservation {
                        now_ms: tick * 1_000,
                        season: Season::S4,
                        visit: PageVisit(1),
                        confirmed: true,
                        postcondition: false,
                        step: &EngineStep::Wait(WaitReason::Idle),
                        image: &shot.image,
                        diagnosis: &shot.diagnosis,
                        rules: &RoundObservation::default(),
                    })
                    .is_none()
            );
        }
    }
}

#[test]
fn blocked_event_has_bounded_recheck_windows_and_resets_on_recognition() {
    use sugar_core::route_events::{EventIdentity, EventReviewIssue, EventTextReview};
    let mut trace = IncidentTrace::default();
    let image = shot(1, PageId::Event);
    let mut event = RoundObservation::default();
    event.route.event.identity = EventIdentity::Unknown;
    event.route.event.require_verified_options = true;
    event.route.event.text_review = Some(EventTextReview {
        title: Some("勇气".into()),
        options: Vec::new(),
        issue: Some(EventReviewIssue::UnknownOrder),
    });
    let inspect = |trace: &mut IncidentTrace, event: &RoundObservation, now_ms: u64| {
        trace.observe(IncidentObservation {
            now_ms,
            season: Season::S4,
            visit: PageVisit(1),
            confirmed: true,
            postcondition: false,
            step: &EngineStep::Wait(WaitReason::Idle),
            image: &image.image,
            diagnosis: &image.diagnosis,
            rules: event,
        })
    };
    let records = (0..20)
        .filter_map(|tick| inspect(&mut trace, &event, tick * 1000))
        .collect::<Vec<_>>();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].key, records[1].key);
    event.route.event.identity = EventIdentity::Verified;
    assert!(inspect(&mut trace, &event, 20_000).is_none());
    event.route.event.identity = EventIdentity::Unknown;
    event.route.event.text_review.as_mut().unwrap().title = Some("控制".into());
    assert!(inspect(&mut trace, &event, 21_000).is_none());
    assert!(inspect(&mut trace, &event, 22_000).is_none());
    assert_ne!(
        inspect(&mut trace, &event, 27_000).unwrap().key,
        records[0].key
    );
}

#[test]
fn event_training_samples_classify_and_deduplicate_confirmed_boards() {
    use sugar_core::route_events::{EventReviewIssue, EventTextReview, SelectionProof};

    for (title, issue, options, selected, kind) in [
        (
            EventTitle::OcrAttempted,
            Some(EventReviewIssue::IncompleteOptions),
            vec![None],
            None,
            "missedText",
        ),
        (
            EventTitle::OcrAttempted,
            Some(EventReviewIssue::ContradictingOrder),
            vec![Some("观察".into())],
            None,
            "conflictingRecognition",
        ),
        (EventTitle::Collapsed, None, vec![], None, "foldedTitle"),
        (
            EventTitle::OcrAttempted,
            Some(EventReviewIssue::UnknownOrder),
            vec![Some("观察".into()), Some("离开".into())],
            None,
            "optionVariant",
        ),
        (
            EventTitle::Verified,
            None,
            vec![Some("观察".into())],
            Some(1),
            "confirmation",
        ),
    ] {
        let mut trace = IncidentTrace::default();
        let mut rules = RoundObservation::default();
        let event = &mut rules.route.event;
        event.title = title;
        event.require_verified_options = true;
        event.identity = if selected.is_some() {
            EventIdentity::Verified
        } else {
            EventIdentity::Unknown
        };
        event.text_review = Some(EventTextReview {
            title: Some("试验事件".into()),
            options,
            issue,
        });
        event.selected_ordinal = selected;
        if selected.is_some() {
            event.selected = SelectionProof::Selected;
        }
        let mut observe = |sequence, visit, now_ms, confirmed, step: EngineStep| {
            let frame = shot(sequence, PageId::Event);
            trace.observe(IncidentObservation {
                now_ms,
                season: Season::S4,
                visit: PageVisit(visit),
                confirmed,
                postcondition: selected.is_some(),
                step: &step,
                image: &frame.image,
                diagnosis: &frame.diagnosis,
                rules: &rules,
            })
        };
        let step = |seq| {
            if selected.is_some() {
                click(seq, ActionTag::EventChoice, 290, 683)
            } else {
                EngineStep::Wait(WaitReason::Idle)
            }
        };
        assert!(observe(1, 1, 0, false, step(1)).is_none());
        let first = observe(2, 1, 100, true, step(2));
        let second = observe(3, 1, 500, true, step(3));
        let sample = match (first, second) {
            (Some(sample), None) | (None, Some(sample)) => sample,
            other => panic!("{kind} expected one sample, got {other:?}"),
        };
        assert_eq!(sample.details["sample"], kind);
        assert_eq!(sample.frames.len(), 1);
        assert!(observe(4, 1, 900, true, step(4)).is_none());
        let repeat = observe(5, 2, 1_100, true, step(5))
            .or_else(|| observe(6, 2, 1_500, true, step(6)))
            .unwrap();
        assert_eq!(repeat.key, sample.key);
    }
}

#[test]
fn event_confirmation_sampling_ignores_ocr_flicker_within_the_same_visit() {
    use sugar_core::route_events::{EventReviewIssue, EventTextReview, SelectionProof};

    let mut trace = IncidentTrace::default();
    let mut observe = |sequence, visit, selected_ordinal, left: &str| {
        let frame = shot(sequence, PageId::Event);
        let mut rules = RoundObservation::default();
        let event = &mut rules.route.event;
        event.selected = SelectionProof::Selected;
        event.selected_ordinal = Some(selected_ordinal);
        event.text_review = Some(EventTextReview {
            title: Some("蜕皮的痕迹".into()),
            options: vec![Some(left.into()), None, Some("凝视碎片".into())],
            issue: Some(EventReviewIssue::IncompleteOptions),
        });
        trace.observe(IncidentObservation {
            now_ms: sequence * 100,
            season: Season::S4,
            visit: PageVisit(visit),
            confirmed: true,
            postcondition: false,
            step: &EngineStep::Wait(WaitReason::Idle),
            image: &frame.image,
            diagnosis: &frame.diagnosis,
            rules: &rules,
        })
    };
    assert!(observe(1, 1, 2, "观察皮奥").is_some());
    assert!(observe(2, 1, 2, "观察皮奧").is_none());
    assert!(observe(3, 1, 3, "观察皮奥").is_some());
    assert!(observe(4, 2, 2, "观察皮奥").is_some());
}

#[test]
fn same_unadvanced_delivered_action_and_actual_driver_failure_have_distinct_keys() {
    let mut trace = IncidentTrace::default();
    for n in 1..=4 {
        let result = dispatch(
            &mut trace,
            PageId::Formation,
            n,
            &RoundObservation::default(),
            click(n, ActionTag::TeamEnter, 100, 200),
        );
        assert_eq!(result.is_some(), n == 4);
        if let Some(record) = result {
            assert!(record.key.contains("unadvanced"));
        }
    }
    for seq in 5..=7 {
        let shot = shot(seq, PageId::Formation);
        let step = click(seq, ActionTag::TeamEnter, 100, 200);
        trace.observe(IncidentObservation {
            now_ms: seq * 1000,
            season: Season::S4,
            visit: PageVisit(1),
            confirmed: true,
            postcondition: true,
            step: &step,
            image: &shot.image,
            diagnosis: &shot.diagnosis,
            rules: &RoundObservation::default(),
        });
        let result = trace.delivery(AttemptId(seq), DeliveryReport::TimedOut, None);
        assert_eq!(result.is_some(), seq == 7);
        if let Some(record) = result {
            assert!(record.key.contains("TimedOut"));
        }
    }
}

#[tokio::test]
async fn player_diagnostics_replays_a_cancelled_refresh_without_real_input() {
    use crate::{Control, ObservedFrame, Observer, RunEvent, Runner};
    use std::time::Duration;
    use sugar_core::{
        EngineConfig, EventQuotas, GoalActor, GoalConfig, GoalLedger, GoalSection, Performance,
        Rotation,
        round::{Round, RoundConfig},
        route_shop::{RefreshPrice, ShelfCategory, ShopItem},
    };
    use sugar_driver::{Delivery, DeviceDriver, Operation, Point, Swipe, TimedDriver};

    struct LoopReplay {
        originals: [RgbaFrame; 2],
        in_modal: bool,
    }

    impl DeviceDriver for LoopReplay {
        fn capture_rgba(&mut self) -> Operation<'_, RgbaFrame> {
            Box::pin(async { Ok(self.originals[usize::from(self.in_modal)].clone()) })
        }

        fn tap<'a>(&'a mut self, point: Point, delivery: &'a Delivery) -> Operation<'a, ()> {
            Box::pin(async move {
                assert_eq!(
                    point,
                    if self.in_modal {
                        [435, 454]
                    } else {
                        SHOP_REFRESH.0
                    }
                );
                assert!(delivery.try_mark_sent());
                self.in_modal = !self.in_modal;
                Ok(())
            })
        }

        fn swipe_with_hold<'a>(&'a mut self, _: Swipe<'a>, _: &'a Delivery) -> Operation<'a, ()> {
            unreachable!("no swipe in this replay")
        }

        fn touch_up<'a>(&'a mut self, _: &'a Delivery) -> Operation<'a, ()> {
            Box::pin(async { Ok(()) })
        }

        fn foreground_package(&mut self) -> Operation<'_, Option<String>> {
            Box::pin(async { Ok(None) })
        }
    }

    struct ShopFixture;

    impl Observer for ShopFixture {
        fn clear(&mut self) {}

        fn observe(
            &mut self,
            image: &RgbaFrame,
            sequence: u64,
            _: &RoundConfig,
            _: &GoalLedger,
        ) -> anyhow::Result<ObservedFrame> {
            let is_modal = image.bytes()[0] == 1;
            let page = if is_modal {
                PageId::Confirmation
            } else {
                PageId::Shop
            };
            let mut rules = RoundObservation::default();
            if is_modal {
                rules.common.modal.safe_cancel = Some(LogicalPoint::new(435, 454));
            } else {
                rules.route.shop.refresh_available = Some(true);
                rules.route.shop.refresh_price = Some(RefreshPrice::Free);
                rules.route.shop.items = [ShopItem {
                    category: Some(ShelfCategory::Other),
                    ..ShopItem::default()
                }; 5];
                rules.route.shop.credits = Some(500);
            }
            Ok(ObservedFrame {
                diagnosis: Diagnosis {
                    frame: FrameSnapshot::known(sequence, page),
                    source_size: image.source_size(),
                    proof: None,
                    missing: vec![],
                    input_rotation: Some(Rotation::Normal),
                    ocr_available: false,
                    evidence: None,
                    last_decision: None,
                    timing: None,
                },
                rules,
            })
        }
    }

    let mut config = RoundConfig::default();
    config.routes.shop.enabled = true;
    config.routes.shop.neutral_target = true;
    let goals = GoalLedger::new(GoalConfig {
        actor: GoalActor::Top,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3: false,
        quotas: EventQuotas::default(),
        targets: vec![],
    });
    let round = Round::new(
        EngineConfig {
            performance: Performance::Fast,
            ..EngineConfig::default()
        },
        config,
        goals,
        0,
    );
    let driver = LoopReplay {
        originals: [0, 1]
            .map(|code| RgbaFrame::new(vec![code; sugar_vision::FRAME_BYTES]).unwrap()),
        in_modal: false,
    };
    let (runner, mut channels) = Runner::new(
        TimedDriver::new(driver, Duration::from_secs(1)),
        ShopFixture,
        round,
    );
    let actor = tokio::spawn(runner.with_player_diagnostics().run());
    channels.control.send(Control::Start).await.unwrap();
    let incident = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let RunEvent::DiagnosticIncident(incident) = channels.events.recv().await.unwrap() {
                break incident;
            }
        }
    })
    .await
    .expect("the retry after a cancelled free refresh should capture automatic evidence");
    assert!(incident.key.ends_with(":cancelLoop"));
    assert_eq!(
        incident
            .frames
            .iter()
            .map(|shot| shot.image.bytes()[0])
            .collect::<Vec<_>>(),
        [0, 1, 0]
    );
    assert!(incident.frames.iter().all(|shot| {
        shot.diagnosis.last_decision.as_ref().unwrap().sequence == shot.diagnosis.frame.sequence
    }));
    channels.control.send(Control::Stop).await.unwrap();
    actor.await.unwrap();
}
