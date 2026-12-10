use sugar_core::*;

const POINT: [u16; 2] = [640, 360];

fn frame(seq: u64, page: PageId, mode: Option<u64>) -> FrameSnapshot {
    if page == PageId::Unknown {
        FrameSnapshot::unknown(seq, mode.map(MotionFingerprint))
    } else {
        FrameSnapshot::known(seq, page).with_board(BoardFingerprint(1))
    }
}

fn source_for(tag: ActionTag) -> PageId {
    match tag {
        ActionTag::Reconnect => PageId::NetworkDialog,
        ActionTag::DismissModal | ActionTag::PopupPreference => PageId::Confirmation,
        ActionTag::CloseNotice | ActionTag::DesireReceiptClose => PageId::Notice,
        ActionTag::CloseAnnouncement => PageId::Announcement,
        ActionTag::CloseCardDetail => PageId::CardDetail,
        ActionTag::FlashEffectChoose
        | ActionTag::FlashEffectSkip
        | ActionTag::BorrowedFlashSkip => PageId::FlashEffect,
        ActionTag::BottomConfirm => PageId::ItemReceipt,
        ActionTag::ExtraRewardCancel | ActionTag::RemovalMemoryLimitCancel => PageId::Confirmation,
        ActionTag::DiceCancel => PageId::Dice,
        ActionTag::ClinicCancel => PageId::Clinic,
        ActionTag::SettlementContinue => PageId::Settlement,
        _ => PageId::Shop,
    }
}

#[test]
fn every_nonirreversible_action_reaches_recovery_or_debug_hold() {
    let mut cases = 0;
    for &tag in ActionTag::ALL
        .iter()
        .filter(|tag| tag.policy().effect != EffectKind::IrreversibleTx)
    {
        for mode in [RunMode::Formal, RunMode::Debug] {
            let mut engine = Engine::new(
                EngineConfig {
                    mode,
                    ..EngineConfig::default()
                },
                0,
            );
            let (mut seq, mut terminal) = (0, false);
            if tag == ActionTag::UnknownSafeTap {
                for i in 1..=2 {
                    engine.on_frame(i, frame(i, PageId::Route, None), |_| RuleDecision::Idle);
                }
                for second in 1..=181 {
                    let step = engine.on_frame(
                        2 + second * 1000,
                        frame(second + 2, PageId::Unknown, Some(9)),
                        |_| RuleDecision::Idle,
                    );
                    if matches!(
                        step,
                        EngineStep::Recover(RecoveryIntent {
                            reason: Recovery::StaticUnknown | Recovery::Watchdog,
                            ..
                        }) | EngineStep::HoldForUser(PauseReason::UnknownInDebug)
                    ) {
                        terminal = true;
                        break;
                    }
                }
            } else {
                let page = source_for(tag);
                let spec = if tag.policy().receipt == ReceiptPolicy::None {
                    ActionSpec::input(tag, POINT, Completion::Page(PageId::Route)).unwrap()
                } else {
                    ActionSpec::transaction(tag, POINT, TransactionId(3)).unwrap()
                };
                let mut sends = 0;
                for now in (0..=180_100).step_by(100) {
                    seq += 1;
                    let step = engine.on_frame(now, frame(seq, page, None), |_| {
                        RuleDecision::Offer(spec.clone())
                    });
                    match step {
                        EngineStep::Act(intent) => {
                            sends += 1;
                            engine.step(
                                now,
                                EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                            );
                        }
                        EngineStep::Recover(RecoveryIntent {
                            reason: Recovery::Watchdog,
                            ..
                        })
                        | EngineStep::HoldForUser(
                            PauseReason::ActionNeedsUser | PauseReason::StalledInDebug,
                        ) => {
                            terminal = true;
                            break;
                        }
                        _ => {}
                    }
                }
                assert!(sends > 0, "{tag:?} was never sent in {mode:?}");
                assert_eq!(
                    engine.active_receipt_count(),
                    0,
                    "{tag:?} leaked a transient receipt"
                );
            }
            assert!(terminal, "{tag:?} missed watchdog in {mode:?}");
            cases += 1;
        }
    }
    assert_eq!(cases, 2 * (ActionTag::ALL.len() - 13));
    println!("{cases} nonirreversible liveness subcases");
}

#[test]
fn three_fast_navigation_retries_then_backoff_and_original_watchdog() {
    let mut engine = Engine::new(EngineConfig::default(), 0);
    let spec =
        ActionSpec::input(ActionTag::Navigate, POINT, Completion::Page(PageId::Route)).unwrap();
    let page = PageId::Shop;
    let mut attempts = Vec::new();
    let mut backoff = None;
    let mut recovery = None;
    for (i, now) in (0..=181_000).step_by(100).enumerate() {
        let step = engine.on_frame(now, frame(i as u64, page, None), |_| {
            RuleDecision::Offer(spec.clone())
        });
        match step {
            EngineStep::Act(intent) => {
                attempts.push(now);
                engine.step(
                    now,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
            }
            EngineStep::Wait(WaitReason::BackoffUntil(until)) => {
                backoff.get_or_insert(until);
            }
            EngineStep::Recover(RecoveryIntent {
                reason: Recovery::Watchdog,
                ..
            }) => {
                recovery = Some(now);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(&attempts[..5], &[100, 3100, 6100, 9100, 18100]);
    assert_eq!(backoff, Some(18100));
    assert_eq!(recovery, Some(180100));
}

#[test]
fn startup_wakes_once_at_three_seconds_without_waiting_for_the_watchdog() {
    let mut engine = Engine::new(EngineConfig::default(), 0);
    let unknown = |seq| frame(seq, PageId::Unknown, Some(seq));
    assert_eq!(
        engine.on_frame(2_999, unknown(1), |_| RuleDecision::Idle),
        EngineStep::Wait(WaitReason::Unknown)
    );
    assert!(matches!(
        engine.on_frame(3_000, unknown(2), |_| RuleDecision::Idle),
        EngineStep::Act(ActionIntent {
            action: ActionTag::UnknownSafeTap,
            input: InputCommand::Tap(point),
            transaction: None,
            ..
        }) if point == LogicalPoint::new(640, 30)
    ));
    assert_eq!(
        engine.on_frame(6_000, unknown(3), |_| RuleDecision::Idle),
        EngineStep::Wait(WaitReason::Unknown)
    );
}

#[test]
fn startup_tap_is_blocked_after_recognition_or_on_an_incomplete_frame() {
    let mut engine = Engine::new(EngineConfig::default(), 0);
    let mut incomplete = frame(1, PageId::Unknown, Some(1));
    incomplete.quality = FrameQuality::Incomplete;
    assert_eq!(
        engine.on_frame(3_000, incomplete, |_| RuleDecision::Idle),
        EngineStep::Wait(WaitReason::Unknown)
    );
    engine.on_frame(3_100, frame(2, PageId::Home, None), |_| RuleDecision::Idle);
    assert_eq!(
        engine.on_frame(3_200, frame(3, PageId::Unknown, Some(1)), |_| {
            RuleDecision::Idle
        }),
        EngineStep::Wait(WaitReason::Unknown)
    );
}

#[test]
fn static_unknown_requires_continuous_samples_and_never_taps_with_a_transaction() {
    for protected in [false, true] {
        let mut engine = Engine::new(EngineConfig::default(), 0);
        let offer = if protected {
            RuleDecision::Offer(
                ActionSpec::transaction(ActionTag::RemovalConfirm, POINT, TransactionId(1))
                    .unwrap(),
            )
        } else {
            RuleDecision::Idle
        };
        engine.on_frame(1, frame(1, PageId::Removal, None), |_| RuleDecision::Idle);
        let initial = engine.on_frame(2, frame(2, PageId::Removal, None), |_| offer);
        if let EngineStep::Act(intent) = initial {
            engine.step(
                3,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::DeliveryUnknown),
            );
        }
        let mut milestones = Vec::new();
        for i in 1..=51 {
            let result =
                engine.on_frame(2 + i * 1000, frame(2 + i, PageId::Unknown, Some(1)), |_| {
                    RuleDecision::Idle
                });
            match result {
                EngineStep::Recover(RecoveryIntent {
                    reason: Recovery::ClearRecognition,
                    ..
                }) => milestones.push((i, 0)),
                EngineStep::Act(ActionIntent {
                    action: ActionTag::UnknownSafeTap,
                    ..
                }) => milestones.push((i, 1)),
                EngineStep::Act(ActionIntent {
                    action: ActionTag::RecoveryBack,
                    input: InputCommand::Back,
                    ..
                }) => milestones.push((i, 3)),
                EngineStep::Recover(RecoveryIntent {
                    reason: Recovery::StaticUnknown,
                    ..
                }) => milestones.push((i, 2)),
                _ => {}
            }
        }
        if protected {
            assert_eq!(milestones, [(11, 0), (36, 3), (51, 2)]);
            assert_eq!(engine.active_receipt_count(), 0);
        } else {
            assert_eq!(milestones, [(11, 0), (16, 1), (26, 1), (36, 3), (51, 2)]);
        }
    }
}

#[test]
fn restart_ack_waits_for_fresh_screen_and_transport_failure_backs_off() {
    let mut engine = Engine::new(EngineConfig::default(), 0);
    for i in 1..=2 {
        engine.on_frame(i, frame(i, PageId::Shop, None), |_| RuleDecision::Idle);
    }
    let stalled = |seq| frame(seq, PageId::Unknown, None);
    let EngineStep::Recover(RecoveryIntent {
        ticket: Some(first),
        ..
    }) = engine.on_frame(180_002, stalled(3), |_| RuleDecision::Idle)
    else {
        panic!("watchdog must recover")
    };
    let (mut now, mut seq, mut ticket) = (180_003, 3, first);
    for delay in [15_000, 60_000, 180_000, 180_000, 180_000] {
        let due = now + delay;
        assert_eq!(
            engine.step(now, EngineEvent::RecoveryFinished(ticket, false)),
            EngineStep::Wait(WaitReason::BackoffUntil(due))
        );
        seq += 1;
        assert_eq!(
            engine.on_frame(due - 1, stalled(seq), |_| RuleDecision::Idle),
            EngineStep::Wait(WaitReason::BackoffUntil(due))
        );
        seq += 1;
        let EngineStep::Recover(RecoveryIntent {
            ticket: Some(next), ..
        }) = engine.on_frame(due, stalled(seq), |_| RuleDecision::Idle)
        else {
            panic!("backoff must expire")
        };
        ticket = next;
        now = due + 1;
    }
    engine.step(now, EngineEvent::RecoveryFinished(ticket, true));
    let loaded = |seq| frame(seq, PageId::Login, None);
    assert_eq!(
        engine.on_frame(now + 1, stalled(seq + 1), |_| RuleDecision::Idle),
        EngineStep::Wait(WaitReason::Recovering)
    );
    assert_eq!(
        engine.on_frame(now + 2, loaded(seq + 2), |_| RuleDecision::Idle),
        EngineStep::Wait(WaitReason::Confirming)
    );
    assert_eq!(
        engine.on_frame(now + 3, loaded(seq + 3), |_| RuleDecision::Idle),
        EngineStep::Wait(WaitReason::Idle)
    );
}

#[test]
fn crystal_cancel_only_charges_attempts_that_may_have_reached_the_device() {
    for possibly_sent in [
        DeliveryReport::Sent,
        DeliveryReport::DeliveryUnknown,
        DeliveryReport::TimedOut,
    ] {
        let mut engine = Engine::new(EngineConfig::default(), 0);
        let point = LogicalPoint::new(423, 484);
        let crystal = |sequence| {
            let mut frame = FrameSnapshot::known(sequence, PageId::Confirmation);
            frame.flags.crystal_spend = Some(CrystalSpend::Cancel(point));
            frame
        };
        let never = |_| panic!("crystal guard must preempt business rules");
        engine.on_frame(1, crystal(1), never);
        for (index, report) in [
            DeliveryReport::NotSent,
            DeliveryReport::NotSent,
            possibly_sent,
            possibly_sent,
        ]
        .into_iter()
        .enumerate()
        {
            let index = index as u64;
            let now = 2 + 1_000 * index;
            let EngineStep::Act(intent) = engine.on_frame(now, crystal(index + 2), never) else {
                panic!("cancel attempt {index} was incorrectly blocked after {report:?}");
            };
            assert_eq!(intent.action, ActionTag::CrystalCancel);
            assert_eq!(intent.input, InputCommand::Tap(point));
            engine.step(now + 10, EngineEvent::Delivery(intent.attempt, report));
            // An old or conflicting report cannot refund the same attempt twice.
            engine.step(
                now + 11,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::NotSent),
            );
        }
        assert_eq!(
            engine.on_frame(4_002, crystal(6), never),
            EngineStep::HoldForUser(PauseReason::CrystalSpendGuard)
        );
    }
}

#[test]
fn visible_crystal_cancel_with_permanent_pre_send_failure_stops() {
    let mut engine = Engine::new(EngineConfig::default(), 0);
    let never = |_| panic!("a crystal dialog must always preempt business rules");
    let crystal = |sequence| {
        let mut frame = FrameSnapshot::known(sequence, PageId::Confirmation);
        frame.flags.crystal_spend = Some(CrystalSpend::Cancel(LogicalPoint::new(423, 484)));
        frame
    };
    engine.on_frame(1, crystal(1), never);
    for index in 0..5 {
        let now = 2 + 1_000 * index;
        let EngineStep::Act(intent) = engine.on_frame(now, crystal(index + 2), never) else {
            panic!("failed before the guard deadline");
        };
        assert_eq!(intent.action, ActionTag::CrystalCancel);
        engine.step(
            now + 1,
            EngineEvent::Delivery(intent.attempt, DeliveryReport::NotSent),
        );
    }
    assert_eq!(
        engine.on_frame(5_002, crystal(7), never),
        EngineStep::HoldForUser(PauseReason::CrystalSpendGuardBlocked)
    );
}

#[test]
fn crystal_cancel_requires_fresh_evidence_and_a_persistent_dialog_stops() {
    let mut engine = Engine::new(EngineConfig::default(), 0);
    let cancel = LogicalPoint::new(423, 484);
    let crystal = |sequence| {
        let mut frame = FrameSnapshot::known(sequence, PageId::Confirmation);
        frame.flags.crystal_spend = Some(CrystalSpend::Cancel(cancel));
        frame
    };
    let never = |_| panic!("business rule must not run while the crystal dialog is visible");
    assert_eq!(
        engine.on_frame(1, crystal(1), never),
        EngineStep::Wait(WaitReason::Confirming)
    );
    for (at, seq) in [(2, 2), (1_002, 4)] {
        assert!(
            matches!(engine.on_frame(at, crystal(seq), never), EngineStep::Act(ActionIntent { action: ActionTag::CrystalCancel, input: InputCommand::Tap(point), transaction: None, .. }) if point == cancel)
        );
    }
    assert_eq!(
        engine.on_frame(2_002, crystal(5), never),
        EngineStep::HoldForUser(PauseReason::CrystalSpendGuard)
    );
    assert_eq!(
        engine.step(2_003, EngineEvent::Resume),
        EngineStep::Wait(WaitReason::Confirming)
    );
    assert_eq!(
        engine.on_frame(2_004, FrameSnapshot::known(6, PageId::Confirmation), never),
        EngineStep::Wait(WaitReason::Confirming)
    );
    assert_eq!(
        engine.on_frame(2_005, FrameSnapshot::known(7, PageId::Notice), never),
        EngineStep::Wait(WaitReason::Confirming)
    );
    assert_eq!(
        engine.on_frame(2_006, FrameSnapshot::known(8, PageId::Route), never),
        EngineStep::Wait(WaitReason::Confirming)
    );
    assert_eq!(
        engine.on_frame(2_007, FrameSnapshot::known(9, PageId::Route), never),
        EngineStep::Wait(WaitReason::Confirming)
    );
    assert_eq!(
        engine.on_frame(2_008, FrameSnapshot::known(10, PageId::Route), |_| {
            RuleDecision::Idle
        }),
        EngineStep::Wait(WaitReason::Idle)
    );
}
