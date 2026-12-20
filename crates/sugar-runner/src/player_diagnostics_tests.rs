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
            transition: None,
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

fn inspect(
    trace: &mut IncidentTrace,
    shot: &IncidentFrame,
    rules: &RoundObservation,
    step: EngineStep,
    fallback_ordinal: Option<usize>,
) -> Option<DiagnosticIncident> {
    let choice = fallback_ordinal.map(|ordinal| EventDecisionChoice {
        ordinal,
        label: None,
        confirming: false,
        fallback: true,
        consensus: false,
        preference_rank: None,
        verified_default: false,
        preference_conflict: false,
    });
    trace.observe(IncidentObservation {
        now_ms: shot.diagnosis.frame.sequence * 500,
        season: Season::S3,
        visit: PageVisit(1),
        confirmed: shot.diagnosis.frame.is_complete(),
        postcondition: false,
        step: &step,
        image: &shot.image,
        diagnosis: &shot.diagnosis,
        rules,
        event_choice: choice.as_ref(),
    })
}

fn ocr_shot(sequence: u64, page: PageId) -> IncidentFrame {
    let mut image = shot(sequence, page);
    Arc::make_mut(&mut image.diagnosis).ocr_available = true;
    image
}

#[test]
fn missing_title_is_compensated_only_after_a_sent_choice_and_observed_progress() {
    use sugar_core::route_events::EventTextReview;
    let mut rules = RoundObservation::default();
    let event = &mut rules.route.event;
    event.title = EventTitle::OcrAttempted;
    event.identity = EventIdentity::Verified;
    event.name = Some("计划的启示".into());
    event.text_review = Some(EventTextReview {
        title: None,
        options: vec![Some("铭刻记忆".into())],
        issue: None,
    });
    let idle = EngineStep::Wait(WaitReason::Idle);
    for sent in [
        DeliveryReport::Sent,
        DeliveryReport::NotSent,
        DeliveryReport::DeliveryUnknown,
    ] {
        let mut trace = IncidentTrace::default();
        assert!(
            inspect(
                &mut trace,
                &ocr_shot(1, PageId::Event),
                &rules,
                idle.clone(),
                None
            )
            .is_none()
        );
        assert!(
            inspect(
                &mut trace,
                &ocr_shot(2, PageId::Event),
                &rules,
                click(2, ActionTag::EventChoice, 640, 575),
                None
            )
            .is_none()
        );
        assert!(trace.delivery(AttemptId(2), sent, None).is_none());
        assert!(
            inspect(
                &mut trace,
                &ocr_shot(3, PageId::Loading),
                &rules,
                idle.clone(),
                None
            )
            .is_none()
        );
        let record = inspect(
            &mut trace,
            &ocr_shot(4, PageId::Route),
            &rules,
            idle.clone(),
            None,
        );
        assert_eq!(record.is_some(), sent == DeliveryReport::Sent);
        if let Some(record) = record {
            assert_eq!(record.details["outcome"], "advanced");
            assert_eq!(record.details["unreadFields"], json!(["事件标题"]));
            assert_eq!(record.frames.len(), 2);
            assert_eq!(record.frames[0].diagnosis.frame.sequence, 2);
        }
    }
}

#[test]
fn waiting_sample_cannot_hide_a_later_confirmed_stall() {
    let mut trace = IncidentTrace::default();
    let mut rules = RoundObservation::default();
    let event = &mut rules.route.event;
    event.title = EventTitle::OcrAttempted;
    event.text_review = Some(sugar_core::route_events::EventTextReview {
        title: None,
        options: vec![None],
        issue: Some(EventReviewIssue::IncompleteOptions),
    });
    let idle = EngineStep::Wait(WaitReason::Idle);
    assert!(
        inspect(
            &mut trace,
            &ocr_shot(1, PageId::Event),
            &rules,
            idle.clone(),
            None
        )
        .is_none()
    );
    let sample = inspect(&mut trace, &ocr_shot(15, PageId::Event), &rules, idle, None).unwrap();
    let recovery = EngineStep::Recover(RecoveryIntent {
        reason: Recovery::Watchdog,
        ticket: Some(AttemptId(42)),
    });
    let blocked = inspect(
        &mut trace,
        &ocr_shot(361, PageId::Event),
        &rules,
        recovery,
        None,
    )
    .expect("an earlier sample must not suppress recovery evidence");
    assert_ne!(blocked.key, sample.key);
    assert_eq!(sample.details["outcome"], "waiting");
    assert_eq!(sample.title, "事件文字漏读 · 识别时采样");
    assert_eq!(blocked.details["outcome"], "blocked");
}

#[test]
fn fallback_keeps_first_sent_image_until_confirmed_departure_and_shares_the_event_capture() {
    use sugar_core::route_events::EventTextReview;
    let mut trace = IncidentTrace::default();
    let mut rules = RoundObservation::default();
    let event = &mut rules.route.event;
    event.identity = EventIdentity::Unknown;
    event.text_review = Some(EventTextReview {
        title: Some("计划的启示".into()),
        options: vec![None],
        issue: Some(EventReviewIssue::IncompleteOptions),
    });
    let idle = EngineStep::Wait(WaitReason::Idle);
    for seq in 1..=2 {
        assert!(
            inspect(
                &mut trace,
                &ocr_shot(seq, PageId::Event),
                &rules,
                idle.clone(),
                None
            )
            .is_none()
        );
    }
    for seq in [3, 4] {
        assert!(
            inspect(
                &mut trace,
                &ocr_shot(seq, PageId::Event),
                &rules,
                click(seq, ActionTag::EventChoice, 640, 575),
                Some(1)
            )
            .is_none()
        );
        assert!(
            trace
                .delivery(AttemptId(seq), DeliveryReport::Sent, None)
                .is_none()
        );
    }
    rules.route.event.title_folded = true;
    rules.route.event.selected = SelectionProof::Selected;
    assert!(
        inspect(
            &mut trace,
            &ocr_shot(5, PageId::Event),
            &rules,
            click(5, ActionTag::EventFallbackConfirm, 640, 683),
            Some(1)
        )
        .is_none()
    );
    assert!(
        trace
            .delivery(AttemptId(5), DeliveryReport::Sent, None)
            .is_none()
    );
    for (seq, page) in [
        (6, PageId::Event),
        (7, PageId::Unknown),
        (8, PageId::Confirmation),
    ] {
        assert!(inspect(&mut trace, &ocr_shot(seq, page), &rules, idle.clone(), None).is_none());
    }
    let incident = inspect(
        &mut trace,
        &ocr_shot(9, PageId::Route),
        &rules,
        idle.clone(),
        None,
    )
    .unwrap();
    assert_eq!(incident.details["kind"], "ocrFallback");
    assert_eq!(incident.details["action"], "EventFallbackConfirm");
    assert_eq!(incident.details["unreadFields"], json!(["选项1"]));
    assert_eq!(
        incident
            .frames
            .iter()
            .map(|shot| shot.diagnosis.frame.sequence)
            .collect::<Vec<_>>(),
        [3, 9]
    );
    assert!(inspect(&mut trace, &ocr_shot(10, PageId::Route), &rules, idle, None).is_none());
}

#[test]
fn same_page_fallback_preserves_a_partial_preference_after_verified_new_choices() {
    use sugar_core::route_events::{EventCandidate, EventOption, EventTextReview};

    let option = |id: &str| EventOption {
        key: id.into(),
        available: Some(true),
        ..Default::default()
    };
    let mut source = RoundObservation::default();
    source.route.event.catalog_candidates = vec![EventCandidate {
        stage: "stage1".into(),
        options: vec![EventOption::default(), option("pull"), option("leave")],
    }];
    source.route.event.text_review = Some(EventTextReview {
        title: Some("精灵".into()),
        options: vec![None, Some("拉拽".into()), Some("离开".into())],
        issue: Some(EventReviewIssue::IncompleteOptions),
    });
    let mut lifted = source.clone();
    lifted.route.event.selected = SelectionProof::Selected;
    lifted.route.event.title_folded = true;
    let mut readable = source.clone();
    let event = &mut readable.route.event;
    event.identity = EventIdentity::Verified;
    event.stage = Some("stage1".into());
    event.board = Some(BoardFingerprint(11));
    event.options = vec![option("look"), option("pull"), option("leave")];
    event.text_review = None;
    let mut next = readable.clone();
    next.route.event.options[1] = option("pull-harder");
    next.route.event.board = Some(BoardFingerprint(22));
    for report in [DeliveryReport::Sent, DeliveryReport::NotSent] {
        let mut trace = IncidentTrace::default();
        assert!(
            inspect(
                &mut trace,
                &ocr_shot(1, PageId::Event),
                &source,
                click(1, ActionTag::EventChoice, 640, 575),
                None
            )
            .is_none()
        );
        assert!(
            trace
                .delivery(AttemptId(1), DeliveryReport::Sent, None)
                .is_none()
        );
        assert!(
            inspect(
                &mut trace,
                &ocr_shot(2, PageId::Event),
                &lifted,
                click(2, ActionTag::EventFallbackConfirm, 640, 683),
                None
            )
            .is_none()
        );
        assert!(trace.delivery(AttemptId(2), report, None).is_none());
        assert!(
            inspect(
                &mut trace,
                &ocr_shot(3, PageId::Event),
                &readable,
                EngineStep::Wait(WaitReason::Idle),
                None
            )
            .is_none()
        );
        let found = inspect(
            &mut trace,
            &ocr_shot(4, PageId::Event),
            &next,
            EngineStep::Wait(WaitReason::Idle),
            None,
        );
        assert_eq!(found.is_some(), report == DeliveryReport::Sent);
        if let Some(found) = found {
            assert_eq!(found.details["unreadFields"], json!(["选项1"]));
            assert_eq!(found.details["beforeSequence"], 1);
            assert_eq!(found.details["afterSequence"], 4);
        }
    }
}

#[test]
fn same_page_fallback_pairs_only_a_sent_confirmation_and_a_verified_new_board() {
    use sugar_core::route_events::EventTextReview;
    let mut rules = RoundObservation::default();
    let event = &mut rules.route.event;
    event.identity = EventIdentity::Verified;
    event.stage = Some("stage1".into());
    event.board = Some(BoardFingerprint(11));
    event.text_review = Some(EventTextReview {
        title: Some("迷宫".into()),
        options: vec![None],
        issue: Some(EventReviewIssue::IncompleteOptions),
    });
    for report in [
        DeliveryReport::Sent,
        DeliveryReport::NotSent,
        DeliveryReport::DeliveryUnknown,
    ] {
        for change_stage in [false, true] {
            let mut trace = IncidentTrace::default();
            let mut current = rules.clone();
            let observe = |trace: &mut IncidentTrace,
                           seq,
                           rules: &RoundObservation,
                           action: Option<ActionTag>| {
                let mut shot = ocr_shot(seq, PageId::Event);
                Arc::make_mut(&mut shot.diagnosis).frame.motion =
                    Some(sugar_core::MotionFingerprint(seq));
                let step = action.map_or(EngineStep::Wait(WaitReason::Idle), |tag| {
                    click(seq, tag, 640, 576)
                });
                inspect(trace, &shot, rules, step, action.map(|_| 1))
            };
            for (seq, action, delivered) in [
                (1, ActionTag::EventChoice, DeliveryReport::Sent),
                (2, ActionTag::EventFallbackConfirm, report),
            ] {
                current.route.event.selected = if seq == 1 {
                    SelectionProof::SameBoard
                } else {
                    SelectionProof::Selected
                };
                assert!(observe(&mut trace, seq, &current, Some(action)).is_none());
                assert!(trace.delivery(AttemptId(seq), delivered, None).is_none());
            }
            current.route.event.text_review = None;
            current.route.event.selected = SelectionProof::SameBoard;
            assert!(observe(&mut trace, 3, &current, None).is_none());
            if change_stage {
                current.route.event.stage = Some("stage2".into());
            } else {
                current.route.event.board = Some(BoardFingerprint(22));
            }
            current.route.event.title_folded = true;
            let reveal = change_stage.then_some(ActionTag::EventTitleReveal);
            assert!(observe(&mut trace, 4, &current, reveal).is_none());
            if reveal.is_some() {
                trace.delivery(AttemptId(4), DeliveryReport::Sent, None);
            }
            current.route.event.title_folded = false;
            current.route.event.selected = SelectionProof::Selected;
            assert!(observe(&mut trace, 5, &current, None).is_none());
            current.route.event.selected = SelectionProof::SameBoard;
            current.route.event.partial = true;
            assert!(observe(&mut trace, 6, &current, None).is_none());
            current.route.event.partial = false;
            let result = observe(&mut trace, 7, &current, None);
            assert_eq!(result.is_some(), report == DeliveryReport::Sent);
            if let Some(record) = result {
                assert_eq!(record.details["outcome"], "advanced");
                assert_eq!(record.details["attemptId"], 2);
                assert_eq!(record.details["deliveryReport"], "Sent");
                assert_eq!(record.details["action"], "EventFallbackConfirm");
                assert_eq!(record.frames.len(), 2);
                assert_eq!(record.frames[0].diagnosis.frame.sequence, 1);
                assert_eq!(record.frames[1].diagnosis.frame.sequence, 7);
            }
            assert!(observe(&mut trace, 8, &current, None).is_none());
        }
    }
}

#[test]
fn receipt_fallback_requires_ocr_timeout_sent_and_new_page() {
    let rules = RoundObservation::default();
    let mut trace = IncidentTrace::default();
    let idle = EngineStep::Wait(WaitReason::Idle);
    for (seq, available, decision, delivery, expected) in [
        (
            1,
            true,
            NoticeDecision::CloseAfterReceiptRead,
            DeliveryReport::Sent,
            false,
        ),
        (
            3,
            true,
            NoticeDecision::ClosePrompt(LogicalPoint::new(640, 640)),
            DeliveryReport::Sent,
            false,
        ),
        (
            5,
            false,
            NoticeDecision::CloseAfterReceiptTimeout,
            DeliveryReport::Sent,
            false,
        ),
        (
            7,
            true,
            NoticeDecision::CloseAfterReceiptTimeout,
            DeliveryReport::NotSent,
            false,
        ),
        (
            9,
            true,
            NoticeDecision::CloseAfterReceiptTimeout,
            DeliveryReport::DeliveryUnknown,
            false,
        ),
        (
            11,
            true,
            NoticeDecision::CloseAfterReceiptTimeout,
            DeliveryReport::Sent,
            true,
        ),
        (
            13,
            true,
            NoticeDecision::CloseAfterReceiptTimeout,
            DeliveryReport::Sent,
            false,
        ),
        (
            81,
            true,
            NoticeDecision::CloseAfterReceiptTimeout,
            DeliveryReport::Sent,
            true,
        ),
    ] {
        let mut frame = shot(seq, PageId::Notice);
        let diagnosis = Arc::make_mut(&mut frame.diagnosis);
        diagnosis.ocr_available = available;
        diagnosis.record_notice_decision(decision.reason());
        assert!(
            inspect(
                &mut trace,
                &frame,
                &rules,
                click(seq, ActionTag::CloseNotice, 640, 640),
                None
            )
            .is_none()
        );
        assert!(trace.delivery(AttemptId(seq), delivery, None).is_none());
        assert!(inspect(&mut trace, &frame, &rules, idle.clone(), None).is_none());
        let reported = inspect(
            &mut trace,
            &shot(seq + 1, PageId::Route),
            &rules,
            idle.clone(),
            None,
        );
        assert_eq!(reported.is_some(), expected, "seq={seq}");
        if let Some(incident) = reported {
            assert_eq!(incident.details["deliveryReport"], "Sent");
            assert_eq!(incident.details["beforeSequence"], seq);
        }
    }
}

#[test]
fn abnormal_takeover_is_recorded_but_user_pause_is_not() {
    let mut trace = IncidentTrace::default();
    let frame = shot(1, PageId::Battle);
    let mut hold = |reason| {
        inspect(
            &mut trace,
            &frame,
            &RoundObservation::default(),
            EngineStep::HoldForUser(reason),
            None,
        )
    };
    for reason in [
        PauseReason::User,
        PauseReason::RunComplete,
        PauseReason::QualifiedPlanUnavailable,
        PauseReason::OctopusTargetFound,
        PauseReason::S3Qualified,
        PauseReason::S5QualifiedFinalShop,
        PauseReason::QualifiedCollapse,
        PauseReason::BattleComplete,
        PauseReason::SortieComplete,
    ] {
        assert!(hold(reason).is_none());
    }
    let protected = hold(PauseReason::QualifiedStall).unwrap();
    assert_eq!(protected.details["reason"], "QualifiedStall");
    assert!(protected.key.ends_with(":qualifiedStall"));
    let takeover = hold(PauseReason::BattleTakeover).unwrap();
    assert_eq!(takeover.details["outcome"], "blocked");
}

#[test]
fn recovering_the_original_event_does_not_finish_until_the_game_progresses() {
    for (same_page, delivery) in [
        (false, DeliveryReport::NotSent),
        (true, DeliveryReport::Sent),
    ] {
        let mut trace = IncidentTrace::default();
        let before = shot(1, PageId::Event);
        let mut rules = RoundObservation::default();
        rules.route.event.identity = EventIdentity::Verified;
        rules.route.event.board = Some(BoardFingerprint(1));
        trace.remember(&IncidentObservation {
            now_ms: 500,
            season: Season::S3,
            visit: PageVisit(1),
            confirmed: true,
            postcondition: false,
            step: &EngineStep::Wait(WaitReason::Idle),
            image: &before.image,
            diagnosis: &before.diagnosis,
            rules: &rules,
            event_choice: None,
        });
        let failure = shot(2, PageId::Unknown);
        let record = trace
            .intervention(
                1000,
                3,
                failure.diagnosis.frame,
                Some(failure),
                None,
                DiagnosticIncident {
                    key: String::new(),
                    title: "未知画面".into(),
                    frames: Vec::new(),
                    details: json!({"kind":"localRecovery","outcome":"blocked"}),
                },
            )
            .unwrap();
        trace.intervention_step(1000, &click(2, ActionTag::UnknownSafeTap, 640, 30), false);
        trace.delivery(AttemptId(2), DeliveryReport::Sent, None);
        for seq in 3..=6 {
            let current = shot(
                seq,
                if !same_page && seq == 6 {
                    PageId::Route
                } else {
                    PageId::Event
                },
            );
            rules.route.event.board = Some(BoardFingerprint(if seq >= 5 { 2 } else { 1 }));
            rules.route.event.partial = seq == 5;
            let action = click(seq, ActionTag::EventChoice, 630, 400);
            let result = trace.progress(
                &IncidentObservation {
                    now_ms: 500 * seq,
                    season: Season::S3,
                    visit: PageVisit(2),
                    confirmed: true,
                    postcondition: true,
                    step: &action,
                    image: &current.image,
                    diagnosis: &current.diagnosis,
                    rules: &rules,
                    event_choice: None,
                },
                3,
                false,
                false,
            );
            if seq < 6 {
                assert!(result.is_none());
                trace.delivery(AttemptId(seq), delivery, None);
            } else {
                let result = result.unwrap();
                assert_eq!(result.key, record.key);
                assert_eq!(result.details["recoveryOutcome"], "resumedOriginalRound");
                assert_eq!(result.details["evidenceFrames"]["after"]["sequence"], 6);
            }
        }
    }
}

#[test]
fn a_confirmed_receipt_can_finish_original_round_recovery_on_an_interrupt() {
    let mut trace = IncidentTrace::default();
    let failure = shot(2, PageId::Unknown);
    trace
        .intervention(
            1000,
            3,
            failure.diagnosis.frame,
            Some(failure),
            None,
            DiagnosticIncident {
                key: String::new(),
                title: "解卡".into(),
                frames: Vec::new(),
                details: json!({}),
            },
        )
        .unwrap();
    let notice = shot(3, PageId::ItemReceipt);
    let rules = RoundObservation::default();
    let receipt = EngineStep::Collected(sugar_core::ReceiptEvidence {
        transaction: sugar_core::TransactionId(1),
        action: ActionTag::FreeRewardConfirm,
    });
    let mut view = IncidentObservation {
        now_ms: 1500,
        season: Season::S3,
        visit: PageVisit(2),
        confirmed: false,
        postcondition: false,
        step: &receipt,
        image: &notice.image,
        diagnosis: &notice.diagnosis,
        rules: &rules,
        event_choice: None,
    };
    assert!(trace.progress(&view, 3, false, false).is_none());
    view.confirmed = true;
    assert_eq!(
        trace.progress(&view, 3, false, false).unwrap().details["recoveryOutcome"],
        "resumedOriginalRound"
    );
}

#[test]
fn restarted_game_is_only_complete_after_verified_gameplay_in_the_new_round() {
    let mut trace = IncidentTrace::default();
    let frame = shot(1, PageId::Shop);
    let rules = RoundObservation::default();
    let failure = trace
        .intervention(
            500,
            7,
            frame.diagnosis.frame,
            Some(frame.clone()),
            None,
            DiagnosticIncident {
                key: String::new(),
                title: "恢复".into(),
                frames: vec![],
                details: json!({"kind":"recoveryRequested","outcome":"blocked"}),
            },
        )
        .unwrap();
    let launched = trace
        .host_result(700, AttemptId(1), true, true, false, true)
        .unwrap();
    assert_eq!(failure.key, launched.key);
    assert_eq!(launched.details["recoveryOutcome"], "unknown");
    let wait = EngineStep::Wait(WaitReason::Idle);
    for (sequence, page, round, confirmed) in [
        (2, PageId::Home, 7, true),
        (3, PageId::Formation, 7, true),
        (4, PageId::Route, 8, false),
        (5, PageId::Route, 8, true),
    ] {
        let frame = shot(sequence, page);
        let record = trace.progress(
            &IncidentObservation {
                now_ms: sequence * 500,
                season: Season::S5,
                visit: PageVisit(sequence),
                confirmed,
                postcondition: false,
                step: &wait,
                image: &frame.image,
                diagnosis: &frame.diagnosis,
                rules: &rules,
                event_choice: None,
            },
            round,
            false,
            false,
        );
        assert_eq!(record.is_some(), sequence == 5);
        if let Some(record) = record {
            assert_eq!(record.key, failure.key);
            assert_eq!(record.details["recoveryOutcome"], "gameRestarted");
            assert_eq!(
                record.frames.len(),
                1,
                "identical pixels share one stored image"
            );
            assert_eq!(record.details["evidenceFrames"]["after"]["index"], 0);
            assert_eq!(record.details["evidenceFrames"]["after"]["sequence"], 5);
        }
    }
}

#[test]
fn recovery_keeps_unknown_or_stalled_page_only_for_actual_restart_requests() {
    let mut trace = IncidentTrace::default();
    for (seq, page, reason, ticket, expect) in [
        (1, PageId::Unknown, Recovery::StaticUnknown, None, false),
        (2, PageId::Unknown, Recovery::ClearRecognition, None, false),
        (3, PageId::Unknown, Recovery::StaticUnknown, Some(3), true),
        (4, PageId::Unknown, Recovery::StaticUnknown, Some(4), true),
        (5, PageId::Battle, Recovery::Watchdog, Some(5), true),
        (6, PageId::Loading, Recovery::Watchdog, Some(6), true),
        (7, PageId::Login, Recovery::Watchdog, Some(7), true),
        (8, PageId::Shop, Recovery::Watchdog, Some(8), true),
    ] {
        let mut frame = shot(seq, page);
        if page == PageId::Unknown {
            Arc::make_mut(&mut frame.diagnosis).frame = FrameSnapshot::unknown(seq, None);
        }
        let incident = inspect(
            &mut trace,
            &frame,
            &RoundObservation::default(),
            EngineStep::Recover(RecoveryIntent {
                reason,
                ticket: ticket.map(AttemptId),
            }),
            None,
        );
        assert_eq!(incident.is_some(), expect, "{seq}");
        if let Some(incident) = incident {
            assert_eq!(incident.details["kind"], "recoveryRequested");
            assert_eq!(incident.frames[0].diagnosis.frame.sequence, seq);
        }
    }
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
                event_choice: None,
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
        let refresh = click(n * 2, ActionTag::ShopRefresh, 150, 674);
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
    let mut cancel_chain = records.remove(0);
    for (i, frame) in cancel_chain.frames.iter_mut().enumerate() {
        frame.image = RgbaFrame::new(vec![i as u8; sugar_vision::FRAME_BYTES]).unwrap();
    }
    let failure = cancel_chain.frames[2].clone();
    let mut trace_after_cancel = IncidentTrace::default();
    let start = trace_after_cancel
        .intervention(
            2000,
            3,
            failure.diagnosis.frame,
            Some(failure),
            None,
            cancel_chain,
        )
        .unwrap();
    let mut after = shot(5, PageId::Route);
    after.image = RgbaFrame::new(vec![3; sugar_vision::FRAME_BYTES]).unwrap();
    let result = trace_after_cancel
        .progress(
            &IncidentObservation {
                now_ms: 2500,
                season: Season::S3,
                visit: PageVisit(3),
                confirmed: true,
                postcondition: false,
                step: &EngineStep::Wait(WaitReason::Idle),
                image: &after.image,
                diagnosis: &after.diagnosis,
                rules: &shop,
                event_choice: None,
            },
            3,
            false,
            false,
        )
        .unwrap();
    assert_eq!(start.key, result.key);
    assert_eq!(result.frames.len(), 4);
    assert_eq!(result.details["evidenceFrames"]["intermediate"]["index"], 1);
    assert_eq!(result.frames[1].diagnosis.frame.page, PageId::Confirmation);
    for n in 11..=20 {
        shop.route.shop.credits = Some(n * 100);
        let seq = u64::from(n * 2);
        assert!(
            dispatch(
                &mut trace,
                PageId::Shop,
                seq,
                &shop,
                click(seq, ActionTag::ShopRefresh, 150, 674)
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
                        event_choice: None,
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
            event_choice: None,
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
    let records = (0..90)
        .filter_map(|tick| inspect(&mut trace, &event, tick * 1000))
        .collect::<Vec<_>>();
    assert_eq!(records.len(), 9);
    assert!(records.iter().all(|record| record.key == records[0].key));
    event.route.event.identity = EventIdentity::Verified;
    assert!(inspect(&mut trace, &event, 90_000).is_none());
    event.route.event.identity = EventIdentity::Unknown;
    event.route.event.text_review.as_mut().unwrap().title = Some("控制".into());
    assert!(inspect(&mut trace, &event, 91_000).is_none());
    assert!(inspect(&mut trace, &event, 92_000).is_none());
    assert_ne!(
        inspect(&mut trace, &event, 97_000).unwrap().key,
        records[0].key
    );
}

#[test]
fn event_training_samples_classify_and_deduplicate_confirmed_boards() {
    use sugar_core::route_events::{EventReviewIssue, EventTextReview};

    for (issue, options, kind) in [
        (
            Some(EventReviewIssue::IncompleteOptions),
            vec![None],
            "missedText",
        ),
        (
            Some(EventReviewIssue::ContradictingOrder),
            vec![Some("观察".into())],
            "conflictingRecognition",
        ),
        (
            Some(EventReviewIssue::UnknownOrder),
            vec![Some("观察".into()), Some("离开".into())],
            "optionVariant",
        ),
    ] {
        let mut trace = IncidentTrace::default();
        let mut rules = RoundObservation::default();
        let event = &mut rules.route.event;
        event.title = EventTitle::OcrAttempted;
        event.require_verified_options = true;
        event.identity = EventIdentity::Unknown;
        event.text_review = Some(EventTextReview {
            title: Some("试验事件".into()),
            options,
            issue,
        });
        let mut observe = |sequence, visit, now_ms, confirmed| {
            let frame = shot(sequence, PageId::Event);
            trace.observe(IncidentObservation {
                event_choice: None,
                now_ms,
                season: Season::S4,
                visit: PageVisit(visit),
                confirmed,
                postcondition: false,
                step: &EngineStep::Wait(WaitReason::Idle),
                image: &frame.image,
                diagnosis: &frame.diagnosis,
                rules: &rules,
            })
        };
        assert!(observe(1, 1, 0, false).is_none());
        let first = observe(2, 1, 100, true);
        let second = observe(3, 1, 500, true);
        let sample = match (first, second) {
            (Some(sample), None) | (None, Some(sample)) => sample,
            other => panic!("{kind} expected one sample, got {other:?}"),
        };
        assert_eq!(sample.details["sample"], kind);
        assert_eq!(sample.frames.len(), 1);
        assert!(observe(4, 1, 900, true).is_none());
        let repeat = observe(5, 2, 1_100, true)
            .or_else(|| observe(6, 2, 1_500, true))
            .unwrap();
        assert_eq!(repeat.key, sample.key);
    }
}

#[test]
fn branch_consensus_keeps_real_ocr_misses_and_skips_unnecessary_capture() {
    use sugar_core::route_events::EventTextReview;

    let mut rules = RoundObservation::default();
    let event = &mut rules.route.event;
    event.identity = EventIdentity::Ambiguous;
    event.title = EventTitle::OcrAttempted;
    event.text_review = Some(EventTextReview {
        title: Some("试验事件".into()),
        options: vec![Some("观察".into()), Some("离开".into())],
        issue: Some(EventReviewIssue::AmbiguousOrder),
    });
    let choice = EventDecisionChoice {
        ordinal: 2,
        label: Some("离开".into()),
        confirming: false,
        fallback: false,
        consensus: true,
        preference_rank: None,
        verified_default: false,
        preference_conflict: false,
    };
    let frame = ocr_shot(1, PageId::Event);
    let step = click(1, ActionTag::EventChoice, 807, 575);
    let observation = IncidentObservation {
        now_ms: 0,
        season: Season::S3,
        visit: PageVisit(1),
        confirmed: true,
        postcondition: false,
        step: &step,
        image: &frame.image,
        diagnosis: &frame.diagnosis,
        rules: &rules,
        event_choice: Some(&choice),
    };
    assert!(Fallback::detect(&observation, ActionTag::EventChoice).is_none());
    assert!(EventSample::read(&rules.route.event, true).is_none());
    let unresolved = IncidentObservation {
        event_choice: None,
        ..observation
    };
    assert!(Fallback::detect(&unresolved, ActionTag::EventChoice).is_some());
    assert!(EventSample::read(&rules.route.event, false).is_some());
    let mut missing = rules.clone();
    missing.route.event.text_review.as_mut().unwrap().options[0] = None;
    let unread = IncidentObservation {
        rules: &missing,
        ..observation
    };
    let fallback = Fallback::detect(&unread, ActionTag::EventChoice).unwrap();
    assert_eq!(fallback.fields, ["选项1"]);
    assert!(matches!(
        EventSample::read(&missing.route.event, true),
        Some(EventSample::MissedText)
    ));
}

fn verified_variant(stage: &str, slots: &[u8]) -> EventEvidence {
    use sugar_core::route_events::EventOption;

    EventEvidence {
        identity: EventIdentity::Verified,
        title: EventTitle::Verified,
        stage: Some(stage.into()),
        option_variant: true,
        require_verified_options: true,
        text_review: Some(EventTextReview {
            title: Some("事件".into()),
            options: slots.iter().map(|n| Some(format!("选项{n}"))).collect(),
            issue: None,
        }),
        options: slots
            .iter()
            .map(|n| EventOption {
                key: format!("{stage}_s{n}").into(),
                available: Some(true),
                ..EventOption::default()
            })
            .collect(),
        ..EventEvidence::default()
    }
}

#[test]
fn only_complete_verified_option_groups_skip_variant_sampling() {
    for (stage, legal, illegal) in [
        ("uk_sys_s02_01a", [13, 5, 1], [5, 9, 12]),
        ("uk_300_s02_13b-1", [6, 4, 7], [4, 5, 7]),
        ("uk_402_s01_12a", [4, 5, 2], [2, 3, 4]),
        ("uk_904_s01_07b", [1, 2, 4], [1, 2, 3]),
        ("uk_401_s01_10a", [1, 2, 4], [1, 2, 5]),
        ("uk_401_s01_12d", [1, 3, 4], [1, 3, 5]),
        ("uk_evt_s02_03a-1", [1, 5, 7], [1, 5, 8]),
        ("uk_evt_s02_03b-1", [1, 5, 7], [1, 5, 8]),
        ("uk_evt_s02_03c-1", [1, 5, 7], [1, 5, 8]),
        ("uk_evt_s02_03d-1", [1, 5, 7], [1, 5, 8]),
        ("uk_905_s02_14b", [3, 4, 1], [1, 4, 5]),
    ] {
        assert!(EventSample::read(&verified_variant(stage, &legal), false).is_none());
        assert!(EventSample::read(&verified_variant(stage, &illegal), false).is_some());
    }
    assert!(EventSample::read(&verified_variant("uk_905_s02_14b", &[5, 2]), false).is_none());
    for stage in ["uk_905_s02_14b", "uk_905_s02_14b-1"] {
        assert!(EventSample::read(&verified_variant(stage, &[1, 2]), false).is_some());
    }
    assert!(EventSample::read(&verified_variant("uk_905_s02_14b-1", &[5, 2]), false).is_some());
    assert!(EventSample::read(&verified_variant("uk_sys_s02_01", &[1, 4, 12]), false).is_some());

    let legal = verified_variant("uk_sys_s02_01a", &[1, 4, 12]);
    for update in [
        (|e: &mut EventEvidence| e.identity = EventIdentity::Ambiguous) as fn(&mut EventEvidence),
        |e| e.partial = true,
        |e| e.stage = None,
        |e| e.options[1].key = e.options[0].key.clone(),
        |e| e.options[1].key = "uk_sys_s02_01_s4".into(),
        |e| e.options[1].key = "uk_sys_s02_01a_s04".into(),
        |e| e.options[1].available = None,
        |e| {
            e.options.pop();
        },
        |e| e.text_review.as_mut().unwrap().options[1] = None,
        |e| {
            e.title = EventTitle::OcrAttempted;
            e.text_review.as_mut().unwrap().title = None;
        },
        |e| e.text_review.as_mut().unwrap().issue = Some(EventReviewIssue::UnverifiedBody),
        |e| e.text_review.as_mut().unwrap().issue = Some(EventReviewIssue::ContradictingOrder),
    ] {
        let mut candidate = legal.clone();
        update(&mut candidate);
        assert!(
            EventSample::read(&candidate, false).is_some(),
            "{candidate:?}"
        );
    }
}

#[test]
fn normal_option_group_still_keeps_same_page_misses_and_watchdog_evidence() {
    let mut rules = RoundObservation::default();
    rules.route.event = verified_variant("uk_sys_s02_01a", &[1, 4, 12]);
    let mut trace = IncidentTrace::default();
    let idle = EngineStep::Wait(WaitReason::Idle);
    let confirm = click(2, ActionTag::EventConfirm, 640, 580);
    for (seq, step) in [(1, idle.clone()), (2, confirm), (3, idle.clone())] {
        assert!(
            inspect(
                &mut trace,
                &ocr_shot(seq, PageId::Event),
                &rules,
                step,
                None
            )
            .is_none()
        );
        if seq == 2 {
            assert!(
                trace
                    .delivery(AttemptId(2), DeliveryReport::NotSent, None)
                    .is_none()
            );
        }
    }
    let recovery = EngineStep::Recover(RecoveryIntent {
        reason: Recovery::Watchdog,
        ticket: Some(AttemptId(4)),
    });
    let record = inspect(
        &mut trace,
        &ocr_shot(4, PageId::Event),
        &rules,
        recovery,
        None,
    )
    .unwrap();
    assert_eq!(record.details["kind"], "recoveryRequested");

    rules.route.event = verified_variant("uk_sys_s02_01a", &[1, 5, 13]);
    rules.route.event.text_review.as_mut().unwrap().options[1] = None;
    assert!(
        inspect(
            &mut trace,
            &ocr_shot(5, PageId::Event),
            &rules,
            idle.clone(),
            None
        )
        .is_none()
    );
    let record = inspect(
        &mut trace,
        &ocr_shot(6, PageId::Event),
        &rules,
        idle.clone(),
        None,
    )
    .unwrap();
    assert_eq!(record.details["sample"], "missedText");
    assert!(inspect(&mut trace, &ocr_shot(7, PageId::Event), &rules, idle, None).is_none());
}

#[test]
fn preference_conflict_archives_once_when_the_default_is_actually_chosen() {
    let mut rules = RoundObservation::default();
    rules.route.event.name = Some("渴望的品鉴".into());
    rules.route.event.title_folded = true;
    let mut choice = EventDecisionChoice {
        ordinal: 3,
        label: None,
        confirming: false,
        fallback: false,
        consensus: false,
        preference_rank: None,
        verified_default: true,
        preference_conflict: false,
    };
    let mut trace = IncidentTrace::default();
    let observe = |trace: &mut IncidentTrace, choice: &EventDecisionChoice, seq| {
        let frame = ocr_shot(seq, PageId::Event);
        let step = click(seq, ActionTag::EventChoice, 975, 575);
        trace.observe(IncidentObservation {
            now_ms: seq * 750,
            season: Season::S3,
            visit: PageVisit(1),
            confirmed: true,
            postcondition: false,
            step: &step,
            image: &frame.image,
            diagnosis: &frame.diagnosis,
            rules: &rules,
            event_choice: Some(choice),
        })
    };
    assert!(observe(&mut trace, &choice, 1).is_none());
    choice.preference_conflict = true;
    let sample = observe(&mut trace, &choice, 2).unwrap();
    assert_eq!(sample.details["sample"], "preferenceConflict");
    assert_eq!(sample.details["selectedPosition"], 3);
    assert_eq!(sample.frames.len(), 1);
    assert!(observe(&mut trace, &choice, 3).is_none());
}

#[test]
fn event_variant_at_choice_is_not_a_wait_or_a_claim_of_progress() {
    let mut rules = RoundObservation::default();
    let event = &mut rules.route.event;
    event.identity = EventIdentity::Verified;
    event.option_variant = true;
    event.text_review = Some(sugar_core::route_events::EventTextReview {
        title: Some("坚定的信念".into()),
        options: vec![Some("反驳布道".into())],
        issue: None,
    });
    let mut trace = IncidentTrace::default();
    let idle = EngineStep::Wait(WaitReason::Idle);
    let start = ocr_shot(240, PageId::Event);
    assert!(inspect(&mut trace, &start, &rules, idle.clone(), None).is_none());
    let choice = ocr_shot(241, PageId::Event);
    let tap = click(241, ActionTag::EventChoice, 640, 580);
    let sample = inspect(&mut trace, &choice, &rules, tap, None).unwrap();
    assert_eq!(sample.details["sample"], "optionVariant");
    assert_eq!(sample.details["outcome"], "selecting");
    assert_eq!(sample.title, "事件选项变体 · 选择时采样");
    assert_eq!(sample.frames[0].diagnosis.frame.sequence, 241);
    assert!(!sample.title.contains("等待"));
    assert!(
        trace
            .delivery(AttemptId(241), DeliveryReport::Sent, None)
            .is_none()
    );
    rules.route.event.selected = SelectionProof::Selected;
    let confirm = ocr_shot(244, PageId::Event);
    let tap = click(244, ActionTag::EventConfirm, 640, 580);
    assert!(inspect(&mut trace, &confirm, &rules, tap, None).is_none());
    assert!(
        trace
            .delivery(AttemptId(244), DeliveryReport::Sent, None)
            .is_none()
    );
    let route = ocr_shot(245, PageId::Route);
    assert!(inspect(&mut trace, &route, &rules, idle, None).is_none());
}

#[test]
fn normal_event_confirmation_and_folding_do_not_archive() {
    use sugar_core::route_events::{EventReviewIssue, EventTextReview, SelectionProof};

    let mut trace = IncidentTrace::default();
    let mut observe = |sequence, title, folded, selected| {
        let frame = shot(sequence, PageId::Event);
        let mut rules = RoundObservation::default();
        let event = &mut rules.route.event;
        event.title = title;
        event.title_folded = folded;
        if selected {
            event.selected = SelectionProof::Selected;
            event.selected_ordinal = Some(2);
        }
        event.text_review = Some(EventTextReview {
            title: Some("蜕皮的痕迹".into()),
            options: vec![Some("观察皮奥".into()), None, Some("凝视碎片".into())],
            issue: Some(EventReviewIssue::IncompleteOptions),
        });
        trace.observe(IncidentObservation {
            event_choice: None,
            now_ms: sequence * 500,
            season: Season::S4,
            visit: PageVisit(1),
            confirmed: true,
            postcondition: false,
            step: &EngineStep::Wait(WaitReason::Idle),
            image: &frame.image,
            diagnosis: &frame.diagnosis,
            rules: &rules,
        })
    };
    assert!(observe(1, EventTitle::Collapsed, false, false).is_none());
    assert!(observe(2, EventTitle::Collapsed, true, true).is_none());
    assert!(observe(3, EventTitle::Verified, false, true).is_none());
    assert!(observe(4, EventTitle::Verified, false, true).is_none());
    assert!(observe(5, EventTitle::Verified, true, false).is_none());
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
            event_choice: None,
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
async fn player_diagnostics_does_not_report_a_cancel_loop_for_confirmed_refreshes() {
    use crate::{Control, ObservedFrame, Observer, RunEvent, Runner};
    use std::time::Duration;
    use sugar_core::{
        EngineConfig, EventQuotas, GoalActor, GoalConfig, GoalKind, GoalLedger, GoalSection,
        GoalTarget, Performance, Rotation,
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
                if point == [1150, 674] && !self.in_modal {
                    assert!(delivery.try_mark_sent());
                    return Ok(());
                }
                assert_eq!(
                    point,
                    if self.in_modal {
                        [843, 454]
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
            Box::pin(async { Ok(Some(crate::CN_GAME_PACKAGE.into())) })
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
                    transition: None,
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
        targets: vec![GoalTarget::collection(
            GoalKind::Card,
            "商店卡牌目标",
            vec!["拦截".into()],
            1,
            true,
        )],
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
    let confirmation_count = tokio::time::timeout(Duration::from_secs(15), async {
        let mut confirmations = 0;
        loop {
            match channels.events.recv().await.unwrap() {
                RunEvent::DiagnosticIncident(incident) => {
                    assert!(!incident.key.ends_with(":cancelLoop"));
                }
                RunEvent::Decision(EngineStep::Act(action), ..) => match action.action {
                    ActionTag::DismissModal => confirmations += 1,
                    ActionTag::LeaveShop => break confirmations,
                    _ => {}
                },
                _ => {}
            }
        }
    })
    .await
    .expect("an unchanged shelf should lead to leaving after bounded free refreshes");
    assert_eq!(confirmation_count, 2);
    channels.control.send(Control::Stop).await.unwrap();
    actor.await.unwrap();
}
