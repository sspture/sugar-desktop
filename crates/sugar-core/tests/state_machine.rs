use proptest::{
    collection,
    prelude::*,
    test_runner::{Config, RngAlgorithm, TestCaseResult, TestRng, TestRunner},
};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
};
use sugar_core::*;

const CASES: u32 = 5000;
const POS: [u16; 2] = [400, 300];
const PAGES: [PageId; 9] = [
    PageId::Shop,
    PageId::Route,
    PageId::Event,
    PageId::Unknown,
    PageId::FlashEffect,
    PageId::FlashEffectNext,
    PageId::Announcement,
    PageId::Clinic,
    PageId::CardDetail,
];
const TAGS: [ActionTag; 4] = [
    ActionTag::ClinicConfirm,
    ActionTag::RemovalConfirm,
    ActionTag::CodexStore,
    ActionTag::PaidRewardConfirm,
];

#[derive(Debug, Clone)]
enum Input {
    Observe {
        page: usize,
        board: u8,
        proposal: u8,
        key: u64,
        proof: u8,
        advance: u64,
    },
    Dispatch(DeliveryReport),
    Pause,
    Resume,
    Cancel(u64),
    FinishRecovery(bool),
}

fn input() -> impl Strategy<Value = Input> {
    let observe = (
        0_usize..PAGES.len(),
        0_u8..3,
        0_u8..7,
        0_u64..5,
        0_u8..5,
        0_u64..13_000,
    )
        .prop_map(
            |(page, board, proposal, key, proof, advance)| Input::Observe {
                page,
                board,
                proposal,
                key,
                proof,
                advance,
            },
        );
    prop_oneof![
        12=>observe,
        2=>Just(Input::Dispatch(DeliveryReport::Sent)),
        2=>Just(Input::Dispatch(DeliveryReport::DeliveryUnknown)),
        2=>Just(Input::Dispatch(DeliveryReport::TimedOut)),
        1=>Just(Input::Dispatch(DeliveryReport::NotSent)),
        1=>Just(Input::Pause),
        1=>Just(Input::Resume),
        1=>(0_u64..5).prop_map(Input::Cancel),
        1=>any::<bool>().prop_map(Input::FinishRecovery),
    ]
}

#[derive(Default)]
struct Coverage {
    cases: Cell<u32>,
    events: Cell<u64>,
    unknown_delivery: Cell<u64>,
    free_input_with_receipts: Cell<u64>,
    collected: Cell<u64>,
    holds: Cell<u64>,
    crystal_frames: Cell<u64>,
    progress_checks: Cell<u64>,
}

fn drive(mode: RunMode, flow: Vec<Input>, coverage: &Coverage) -> TestCaseResult {
    let mut engine = Engine::new(
        EngineConfig {
            mode,
            ..EngineConfig::default()
        },
        0,
    );
    let (mut time, mut sequence) = (1_u64, 1_u64);
    let (mut latest, mut recovery) = (None, None);
    let mut outstanding = BTreeMap::<TransactionId, AttemptId>::new();
    let mut settled = BTreeSet::new();
    let mut reported = BTreeSet::new();
    let tag_for = |key: u64| TAGS[key as usize % TAGS.len()];
    // Start with a real irreversible intent so faults always exercise transaction ownership.
    let key = TransactionId(0);
    let spec = ActionSpec::transaction(tag_for(0), POS, key).unwrap();
    engine.on_frame(0, FrameSnapshot::known(0, PageId::Shop), |_| {
        RuleDecision::Idle
    });
    let start = engine.on_frame(time, FrameSnapshot::known(1, PageId::Shop), |_| {
        RuleDecision::Offer(spec)
    });
    if let EngineStep::Act(intent) = start {
        outstanding.insert(key, intent.attempt);
        latest = Some(intent.attempt);
    }

    for item in flow {
        coverage.events.set(coverage.events.get() + 1);
        time += 1;
        let mut crystal = None;
        let (step, claimed) = match item {
            Input::Observe {
                page,
                board,
                proposal,
                key,
                proof,
                advance,
            } => {
                time += advance;
                sequence += 1;
                let page = PAGES[page];
                let mut frame = if page == PageId::Unknown {
                    FrameSnapshot::unknown(sequence, Some(MotionFingerprint(u64::from(board))))
                } else if board == 0 {
                    FrameSnapshot::known(sequence, page)
                } else {
                    FrameSnapshot::known(sequence, page)
                        .with_board(BoardFingerprint(u64::from(board)))
                };
                if proof == 0 {
                    frame.receipt = Some(ReceiptEvidence {
                        transaction: TransactionId(key),
                        action: tag_for(key),
                    });
                }
                if proposal == 6 {
                    crystal = Some(if proof % 2 == 0 {
                        CrystalSpend::Cancel(LogicalPoint::new(340, 440))
                    } else {
                        CrystalSpend::ConfirmOnly
                    });
                    frame.flags.crystal_spend = crystal;
                    coverage
                        .crystal_frames
                        .set(coverage.crystal_frames.get() + 1);
                }
                let decision = if proposal == 0 {
                    RuleDecision::Offer(
                        ActionSpec::input(ActionTag::Navigate, POS, Completion::Departed).unwrap(),
                    )
                } else if proposal <= 3 {
                    RuleDecision::Offer(
                        ActionSpec::transaction(tag_for(key), POS, TransactionId(key)).unwrap(),
                    )
                } else if proposal == 4 && page == PageId::CardDetail {
                    RuleDecision::Offer(
                        ActionSpec::input(
                            ActionTag::CloseCardDetail,
                            POS,
                            Completion::Page(PageId::Shop),
                        )
                        .unwrap(),
                    )
                } else if proposal == 5 {
                    RuleDecision::Hold(PauseReason::ActionNeedsUser)
                } else if proposal == 6 {
                    RuleDecision::Offer(
                        ActionSpec::transaction(tag_for(key), POS, TransactionId(key)).unwrap(),
                    )
                } else {
                    RuleDecision::Idle
                };
                (engine.on_frame(time, frame, |_| decision), frame.receipt)
            }
            Input::Dispatch(report) => {
                let id = latest.unwrap_or(AttemptId(0));
                if matches!(
                    report,
                    DeliveryReport::DeliveryUnknown | DeliveryReport::TimedOut
                ) {
                    coverage
                        .unknown_delivery
                        .set(coverage.unknown_delivery.get() + 1);
                }
                if reported.insert(id) && report == DeliveryReport::NotSent {
                    outstanding.retain(|_, attempt| *attempt != id);
                }
                (engine.step(time, EngineEvent::Delivery(id, report)), None)
            }
            Input::Pause => (engine.step(time, EngineEvent::Pause), None),
            Input::Resume => (engine.step(time, EngineEvent::Resume), None),
            Input::Cancel(key) => (
                engine.step(time, EngineEvent::VerifiedCancel(TransactionId(key))),
                None,
            ),
            Input::FinishRecovery(success) => (
                engine.step(
                    time,
                    EngineEvent::RecoveryFinished(recovery.unwrap_or(AttemptId(0)), success),
                ),
                None,
            ),
        };
        match step {
            EngineStep::Act(intent) => {
                if let Some(crystal) = crystal {
                    let CrystalSpend::Cancel(point) = crystal else {
                        return Err(TestCaseError::fail(
                            "sent input on a crystal confirmation without cancel",
                        ));
                    };
                    prop_assert_eq!(intent.action, ActionTag::CrystalCancel);
                    prop_assert_eq!(&intent.input, &InputCommand::Tap(point));
                }
                latest = Some(intent.attempt);
                if let Some(tx) = intent.transaction {
                    prop_assert!(
                        !settled.contains(&tx),
                        "collected transaction emitted a later intent"
                    );
                    prop_assert!(
                        outstanding.insert(tx, intent.attempt).is_none(),
                        "potentially delivered transaction emitted twice"
                    );
                }
                if intent.transaction.is_none() && engine.active_receipt_count() > 0 {
                    coverage
                        .free_input_with_receipts
                        .set(coverage.free_input_with_receipts.get() + 1);
                }
            }
            EngineStep::Collected(proof) => {
                coverage.collected.set(coverage.collected.get() + 1);
                prop_assert_eq!(claimed, Some(proof));
                prop_assert!(outstanding.contains_key(&proof.transaction));
                prop_assert!(settled.insert(proof.transaction));
                prop_assert!(
                    !engine
                        .active_receipts()
                        .any(|token| token.transaction == proof.transaction)
                );
            }
            EngineStep::Recover(RecoveryIntent { ticket, .. }) => {
                if ticket.is_some() {
                    prop_assert_eq!(engine.active_receipt_count(), 0);
                }
                recovery = ticket;
            }
            EngineStep::HoldForUser(reason) => {
                if mode == RunMode::Formal {
                    prop_assert!(matches!(
                        reason,
                        PauseReason::CrystalSpendGuard
                            | PauseReason::CrystalSpendGuardBlocked
                            | PauseReason::User
                            | PauseReason::RunComplete
                    ));
                }
                coverage.holds.set(coverage.holds.get() + 1);
            }
            _ => {}
        }
        let mut ids = BTreeSet::new();
        for receipt in engine.active_receipts() {
            prop_assert!(
                ids.insert(receipt.transaction),
                "duplicated receipt ownership"
            );
            prop_assert!(
                !settled.contains(&receipt.transaction),
                "orphan after settlement"
            );
            prop_assert!(
                outstanding.contains_key(&receipt.transaction),
                "receipt lost its intent"
            );
        }
    }

    {
        // Finish an outstanding host recovery, restore a fresh business page and stop all progress.
        coverage
            .progress_checks
            .set(coverage.progress_checks.get() + 1);
        if let Some(ticket) = recovery {
            engine.step(time, EngineEvent::RecoveryFinished(ticket, true));
        }
        engine.step(time, EngineEvent::Pause);
        engine.step(time, EngineEvent::Resume);
        for delta in 1..=4 {
            engine.on_frame(
                time + delta,
                FrameSnapshot::known(sequence + delta, PageId::Route),
                |_| RuleDecision::Idle,
            );
        }
        let last = engine.on_frame(
            time + 180_100,
            FrameSnapshot::known(sequence + 5, PageId::Route),
            |_| RuleDecision::Idle,
        );
        prop_assert_eq!(engine.active_receipt_count(), 0);
        prop_assert!(
            matches!(
                last,
                EngineStep::Recover(_) | EngineStep::Wait(WaitReason::BackoffUntil(_))
            ) || mode == RunMode::Debug && matches!(last, EngineStep::HoldForUser(_)),
            "soft state never reached watchdog: {:?}",
            last
        );
    }
    Ok(())
}

#[test]
fn five_thousand_shrinkable_state_machine_sequences() {
    let coverage = Coverage::default();
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[0x51; 32]);
    let config = Config {
        cases: CASES,
        failure_persistence: None,
        ..Config::default()
    };
    let mut runner = TestRunner::new_with_rng(config, rng);
    runner
        .run(
            &(any::<bool>(), collection::vec(input(), 24..97)),
            |(debug, flow)| {
                coverage.cases.set(coverage.cases.get() + 1);
                drive(
                    if debug {
                        RunMode::Debug
                    } else {
                        RunMode::Formal
                    },
                    flow,
                    &coverage,
                )
            },
        )
        .unwrap();
    assert_eq!(coverage.cases.get(), CASES);
    assert!(
        coverage.unknown_delivery.get() > 0
            && coverage.free_input_with_receipts.get() > 0
            && coverage.collected.get() > 0
            && coverage.holds.get() > 0
            && coverage.crystal_frames.get() > 0
            && coverage.progress_checks.get() > 0
    );
    println!(
        "proptest: cases={}, events={}, unknown/timeout reports={}, independent actions with pending results={}, collections={}, holds={}, crystal observations={}, soft liveness checks={}",
        coverage.cases.get(),
        coverage.events.get(),
        coverage.unknown_delivery.get(),
        coverage.free_input_with_receipts.get(),
        coverage.collected.get(),
        coverage.holds.get(),
        coverage.crystal_frames.get(),
        coverage.progress_checks.get()
    );
}
