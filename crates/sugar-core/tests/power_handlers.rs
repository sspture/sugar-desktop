use sugar_core::{
    ActionTag, EventQuotas, FrameSnapshot, GoalActor, GoalConfig, GoalFact, GoalKind, GoalLedger,
    GoalSection, GoalTarget, InputCommand, LogicalPoint, MaskSlot, MemoryIdentity, PageId,
    PageVisit, RuleContext, RuleDecision, TransactionId,
    dice::{self, DiceEvidence, DiceStage},
    power_handlers::{
        MarkFamily, MaskCounter, MaskMarkReceipt, MaskStage, MemoryCounter, PowerConfig,
        PowerEvidence, PowerState,
    },
};

fn context(page: PageId, sequence: u64, now_ms: u64) -> RuleContext {
    RuleContext {
        frame: FrameSnapshot::known(sequence, page),
        visit: PageVisit(1),
        now_ms,
        has_suspended: false,
    }
}

fn ledger(target: GoalTarget) -> GoalLedger {
    GoalLedger::new(GoalConfig {
        actor: GoalActor::Middle,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3: false,
        targets: vec![target],
        quotas: EventQuotas::default(),
    })
}

fn memory() -> GoalLedger {
    ledger(GoalTarget::memory(
        "叠加卡牌",
        false,
        MemoryIdentity::Unrestricted,
    ))
}

fn mark() -> GoalLedger {
    ledger(GoalTarget::collection(
        GoalKind::MaskEngraving,
        "光之庇佑",
        vec!["光之庇佑".into()],
        1,
        false,
    ))
}

fn read(decision: &RuleDecision) -> Option<(ActionTag, LogicalPoint)> {
    match decision {
        RuleDecision::Idle => None,
        RuleDecision::Offer(spec) => {
            let InputCommand::Tap(point) = spec.input_command() else {
                panic!("expected tap");
            };
            Some((spec.tag(), *point))
        }
        _ => panic!("unexpected decision {decision:?}"),
    }
}

#[derive(Default)]
struct Trace(Vec<String>);
impl Trace {
    fn push(&mut self, case: &str, row: usize, decision: &RuleDecision) {
        let value = read(decision).map_or_else(
            || "Idle\t-\t-".into(),
            |(tag, point)| format!("{tag:?}\t{}\t{}", point.0[0], point.0[1]),
        );
        self.0.push(format!("{case}\t{row}\t{value}"));
    }
}

fn dice_trace(trace: &mut Trace) {
    for (stage, page, name, count, point) in [
        (
            DiceStage::Result,
            PageId::Dice,
            "dice-reroll",
            5,
            [848, 647],
        ),
        (
            DiceStage::ConfirmReroll,
            PageId::Confirmation,
            "dice-confirm",
            2,
            [448, 536],
        ),
        (
            DiceStage::InsufficientHourglass,
            PageId::Confirmation,
            "dice-insufficient",
            3,
            [448, 570],
        ),
    ] {
        let input = DiceEvidence {
            stage: Some(stage),
            point: Some(LogicalPoint(point)),
            linked_dice: false,
        };
        let mut ctx = context(page, 1, 0);
        ctx.frame = input.normalize(ctx.frame);
        for row in 0..count {
            trace.push(name, row, &dice::decide(&ctx, &input).unwrap());
        }
    }
    trace.push(
        "dice-legacy",
        0,
        &dice::decide(&context(PageId::Dice, 1, 0), &DiceEvidence::default()).unwrap(),
    );
}

fn memory_trace(trace: &mut Trace) {
    let goals = memory();
    let mut state = PowerState::default();
    let mut config = PowerConfig::default();
    let mut view = PowerEvidence {
        cards_ready: Some(true),
        confirmation_ready: Some(true),
        selected_center: Some(318),
        ..PowerEvidence::default()
    };
    for (row, at) in [0, 499, 500].into_iter().enumerate() {
        let plan = state
            .decide(
                &context(PageId::MemoryOffer, row as u64 + 1, at),
                &config,
                &view,
                &goals,
                None,
            )
            .unwrap();
        trace.push("memory-mandatory", row, plan.decision());
    }
    assert!(state.take_memory_assignment().is_none());

    config.memory_enabled = true;
    let mut state = PowerState::default();
    for (index, entry) in view.candidates.iter_mut().enumerate() {
        entry.recommended = Some(false);
        entry.refresh_available = Some(index == 0);
        entry.counter = MemoryCounter::from_bits((0..460).map(|index| index < 20));
    }
    for (row, at) in [0, 1000, 2799, 2800, 4000, 5800, 5900]
        .into_iter()
        .enumerate()
    {
        if row == 5 {
            view.candidates[0].counter =
                MemoryCounter::from_bits((0..460).map(|index| (20..40).contains(&index)));
            view.candidates[0].refresh_available = Some(false);
        }
        let plan = state
            .decide(
                &context(PageId::MemoryOffer, row as u64 + 1, at),
                &config,
                &view,
                &goals,
                None,
            )
            .unwrap();
        trace.push("memory-counter-retry", row, plan.decision());
    }
    assert!(state.memory_target_exhausted());

    let mut state = PowerState::default();
    view.workshop_change = Some(true);
    for (row, (at, allowed)) in [
        (0, true),
        (999, true),
        (1000, false),
        (1499, false),
        (1500, false),
    ]
    .into_iter()
    .enumerate()
    {
        view.workshop_process = Some(allowed);
        let plan = state
            .decide(
                &context(PageId::Workshop, row as u64 + 1, at),
                &config,
                &view,
                &goals,
                None,
            )
            .unwrap();
        trace.push("memory-workshop", row, plan.decision());
    }
    view.candidates[1].recommended = Some(true);
    view.selected_center = Some(640);
    for (row, at) in [1600, 2599, 2600, 3099, 3100].into_iter().enumerate() {
        let plan = state
            .decide(
                &context(PageId::MemoryReplacement, row as u64 + 6, at),
                &config,
                &view,
                &goals,
                None,
            )
            .unwrap();
        trace.push("memory-replacement", row, plan.decision());
    }
    let upgrade = state
        .decide(
            &context(PageId::MemoryUpgrade, 12, 3500),
            &config,
            &view,
            &goals,
            None,
        )
        .unwrap();
    trace.push("memory-upgrade", 0, upgrade.decision());
}

fn mask_trace(trace: &mut Trace) {
    let goals = ledger(GoalTarget::collection(
        GoalKind::Mask,
        "丢牌增伤",
        vec!["丢牌增伤".into()],
        1,
        false,
    ));
    let mut state = PowerState::default();
    let config = PowerConfig {
        mask_enabled: true,
        actor: Some(GoalActor::Middle),
        ..PowerConfig::default()
    };
    let mut view = PowerEvidence {
        confirmation_ready: Some(true),
        selected_center: Some(662),
        ..PowerEvidence::default()
    };
    view.mask.body_name = Some("丢牌增伤".into());
    for (row, at) in [0, 499, 500].into_iter().enumerate() {
        let action = state
            .decide(
                &context(PageId::MaskOffer, row as u64 + 1, at),
                &config,
                &view,
                &goals,
                Some(TransactionId(5)),
            )
            .unwrap();
        trace.push("mask-body", row, action.decision());
    }

    let goals = mark();
    let mut state = PowerState::default();
    let config = PowerConfig {
        mask_mark_enabled: true,
        actor: Some(GoalActor::Middle),
        ..PowerConfig::default()
    };
    let mut view = PowerEvidence::default();
    view.mask.stage = Some(MaskStage::Offer);
    view.mask.selected_actor = Some(GoalActor::Middle);
    view.mask.mark_name = Some("无关刻印".into());
    for (row, (at, count)) in [
        (0, 3),
        (1499, 2),
        (1500, 2),
        (1849, 2),
        (1850, 2),
        (3350, 1),
        (3700, 1),
        (5200, 0),
        (5550, 0),
    ]
    .into_iter()
    .enumerate()
    {
        view.mask.refresh_available = Some(count > 0);
        view.mask.refresh_counter = Some(MaskCounter::Count(count));
        let plan = state
            .decide(
                &context(PageId::MaskEngraving, row as u64 + 1, at),
                &config,
                &view,
                &goals,
                None,
            )
            .unwrap();
        trace.push("mask-counter", row, plan.decision());
    }

    let mut state = PowerState::default();
    view.mask.mark_name = Some("光之庇佑".into());
    view.mask.mark_family = Some(MarkFamily::Light);
    view.mask.slots = Some([None, None]);
    view.mask.mark_receipt_supported = [true, false];
    for (row, actor) in [GoalActor::Top, GoalActor::Middle].into_iter().enumerate() {
        view.mask.selected_actor = Some(actor);
        let plan = state
            .decide(
                &context(PageId::MaskEngraving, row as u64 + 1, row as u64 * 500),
                &config,
                &view,
                &goals,
                Some(TransactionId(7)),
            )
            .unwrap();
        trace.push("mask-mark-receipt", row, plan.decision());
    }
    let expected = GoalFact::MaskEngraving {
        slot: Some(MaskSlot::First),
        name: "光之庇佑".into(),
    };
    for (page, name, slots, verified) in [
        (
            PageId::MaskEngraving,
            "光之庇佑",
            [Some(MarkFamily::Light), None],
            false,
        ),
        (
            PageId::Notice,
            "光之庇佑",
            [Some(MarkFamily::Dark), None],
            false,
        ),
        (
            PageId::Notice,
            "己方增伤",
            [Some(MarkFamily::Light), None],
            false,
        ),
        (
            PageId::Notice,
            "光之庇佑",
            [Some(MarkFamily::Light), None],
            true,
        ),
    ] {
        view.mask.mark_receipts[0] = Some(MaskMarkReceipt {
            known_name: name.into(),
            slots,
        });
        assert_eq!(
            state.readback(FrameSnapshot::known(3, page), &view).fact,
            verified.then(|| expected.clone())
        );
    }
}

#[test]
#[ignore = "requires the pinned offline Python snapshot"]
fn matches_pinned_python_power_trace() {
    let mut trace = Trace::default();
    dice_trace(&mut trace);
    memory_trace(&mut trace);
    mask_trace(&mut trace);

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let executable = std::env::var_os("SUGAR_M3_PYTHON").unwrap_or_else(|| "python".into());
    let result = std::process::Command::new(executable)
        .args(["-B", "-X", "utf8", "tools/m3_power_truth.py"])
        .current_dir(root)
        .output()
        .expect("can run offline Python oracle");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let expected = std::str::from_utf8(&result.stdout)
        .unwrap()
        .lines()
        .collect::<Vec<_>>();
    assert_eq!(expected.len(), trace.0.len());
    for (python, rust) in expected.iter().zip(&trace.0) {
        assert_eq!(python, rust, "Python versus Rust");
    }
}

#[test]
fn verified_exact_memory_assignment_does_not_credit_the_ledger() {
    let goals = ledger(GoalTarget::memory(
        "定向",
        true,
        MemoryIdentity::AnyOf(vec!["约定".into()]),
    ));
    let mut state = PowerState::default();
    let config = PowerConfig {
        memory_enabled: true,
        actor: Some(GoalActor::Middle),
        ..PowerConfig::default()
    };
    let mut view = PowerEvidence {
        cards_ready: Some(true),
        ..PowerEvidence::default()
    };
    view.candidates[1].title = Some("约定".into());
    view.candidates[1].recommended = Some(true);
    let decide = |state: &mut PowerState, seq, at, view: &PowerEvidence| {
        state
            .decide(
                &context(PageId::MemoryOffer, seq, at),
                &config,
                view,
                &goals,
                None,
            )
            .unwrap()
    };
    assert!(read(decide(&mut state, 1, 0, &view).decision()).is_none());
    assert_eq!(
        read(decide(&mut state, 2, 1000, &view).decision())
            .unwrap()
            .1,
        LogicalPoint::new(646, 311)
    );
    assert!(state.take_memory_assignment().is_none());
    view.confirmation_ready = Some(true);
    view.selected_center = Some(318);
    assert!(read(decide(&mut state, 3, 1500, &view).decision()).is_none());
    view.selected_center = Some(640);
    assert_eq!(
        read(decide(&mut state, 4, 1510, &view).decision())
            .unwrap()
            .0,
        ActionTag::MemoryConfirm
    );
    let assignment = state.take_memory_assignment().unwrap();
    assert_eq!(assignment.title.unwrap().as_str(), "约定");
    assert!(goals.wants(GoalKind::Memory, None));
}

#[test]
fn unverified_dice_modal_cannot_propose_the_generic_confirm() {
    let evidence = DiceEvidence {
        linked_dice: true,
        ..DiceEvidence::default()
    };
    let mut ctx = context(PageId::Confirmation, 1, 0);
    assert_eq!(dice::decide(&ctx, &evidence), Some(RuleDecision::Idle));
    ctx.frame.flags.network_retry = true;
    assert_eq!(dice::decide(&ctx, &evidence), None);
}

#[test]
fn a_one_pixel_counter_shift_is_not_observed_as_a_spent_refresh() {
    use sugar_core::power_handlers::CounterShape;
    let shape = |predicate: fn(usize, usize) -> bool| {
        let bits = (0..12)
            .flat_map(|y| (0..8).map(move |x| if predicate(x, y) { b'1' } else { b'0' }))
            .collect::<Vec<_>>();
        MaskCounter::Shape(CounterShape::from_bits(8, 12, &bits).unwrap())
    };
    let before = shape(|x, _| (1..4).contains(&x));
    let shifted = shape(|x, _| (2..5).contains(&x));
    let after = shape(|_, y| y >= 7);
    let mut state = PowerState::default();
    let goals = mark();
    let config = PowerConfig {
        mask_mark_enabled: true,
        actor: Some(GoalActor::Middle),
        ..PowerConfig::default()
    };
    let mut view = PowerEvidence::default();
    view.mask.stage = Some(MaskStage::Offer);
    view.mask.selected_actor = Some(GoalActor::Middle);
    view.mask.mark_name = Some("无关刻印".into());
    view.mask.refresh_available = Some(true);
    for (row, (at, counter, sent)) in [
        (0, before, true),
        (1500, shifted, false),
        (1850, shifted, false),
        (2000, after, false),
        (2350, after, true),
    ]
    .into_iter()
    .enumerate()
    {
        view.mask.refresh_counter = Some(counter);
        let plan = state
            .decide(
                &context(PageId::MaskEngraving, row as u64 + 1, at),
                &config,
                &view,
                &goals,
                None,
            )
            .unwrap();
        assert_eq!(read(plan.decision()).is_some(), sent);
    }
}

#[test]
fn unread_mask_engraving_refreshes_after_recheck_only_with_verified_refresh() {
    use sugar_core::power_handlers::CounterShape;

    // The lit refresh control and counter observed in the live page-58 failure.
    let rows = [
        60_u8, 231, 131, 131, 128, 128, 112, 112, 192, 128, 131, 131, 195, 126,
    ];
    let bits = rows
        .into_iter()
        .flat_map(|row| (0..8).map(move |column| b'0' + (row >> column & 1)))
        .collect::<Vec<_>>();
    let counter = MaskCounter::Shape(CounterShape::from_bits(8, 14, &bits).unwrap());
    let goals = mark();
    for (available, counter, debug, collect_masks, expected) in [
        (
            Some(true),
            Some(counter),
            false,
            false,
            Some(ActionTag::Navigate),
        ),
        (Some(true), None, false, false, Some(ActionTag::SkipReward)),
        (Some(false), None, false, false, Some(ActionTag::SkipReward)),
        (
            Some(true),
            Some(MaskCounter::Count(0)),
            false,
            false,
            Some(ActionTag::SkipReward),
        ),
        (Some(true), Some(counter), true, false, None),
        (
            Some(true),
            Some(counter),
            false,
            true,
            Some(ActionTag::SkipReward),
        ),
    ] {
        let mut state = PowerState::default();
        let config = PowerConfig {
            mask_mark_enabled: true,
            actor: Some(GoalActor::Middle),
            debug,
            collect_masks,
            ..PowerConfig::default()
        };
        let mut view = PowerEvidence::default();
        view.mask.stage = Some(MaskStage::Offer);
        view.mask.selected_actor = Some(GoalActor::Middle);
        view.mask.refresh_available = available;
        view.mask.refresh_counter = counter;
        for (sequence, now_ms) in [(12675, 0), (12680, 2499), (12686, 2709)] {
            let plan = state
                .decide(
                    &context(PageId::MaskEngraving, sequence, now_ms),
                    &config,
                    &view,
                    &goals,
                    Some(TransactionId(1)),
                )
                .unwrap();
            let expected = if now_ms < 2500 {
                None
            } else {
                expected.map(|tag| {
                    let point = if tag == ActionTag::Navigate {
                        LogicalPoint::new(1120, 481)
                    } else {
                        LogicalPoint::new(975, 669)
                    };
                    (tag, point)
                })
            };
            assert_eq!(
                read(plan.decision()),
                expected,
                "{available:?} at {now_ms}ms"
            );
        }
    }
}

#[test]
fn mask_body_continues_with_verified_remaining_refreshes_when_ocr_is_unread() {
    let mut state = PowerState::default();
    let goals = ledger(GoalTarget::collection(
        GoalKind::Mask,
        "丢牌增伤",
        vec!["丢牌增伤".into()],
        1,
        false,
    ));
    let config = PowerConfig {
        mask_enabled: true,
        actor: Some(GoalActor::Middle),
        ..PowerConfig::default()
    };
    let mut view = PowerEvidence::default();
    for (index, (now, count, name, expected)) in [
        (0, 3, Some("伤害标记"), Some(ActionTag::Navigate)),
        (1500, 2, None, None),
        (1850, 2, None, None),
        (2100, 2, None, None),
        (4599, 2, None, None),
        (4600, 2, None, Some(ActionTag::Navigate)),
        (6100, 1, Some("死亡烙印"), None),
        (6450, 1, Some("死亡烙印"), Some(ActionTag::Navigate)),
        (7950, 0, Some("死亡烙印"), None),
        (8300, 0, Some("死亡烙印"), Some(ActionTag::SkipReward)),
    ]
    .into_iter()
    .enumerate()
    {
        view.mask.body_name = name.map(Into::into);
        view.mask.refresh_counter = Some(MaskCounter::Count(count));
        view.mask.refresh_available = Some(count != 0);
        let plan = state
            .decide(
                &context(PageId::MaskOffer, index as u64 + 1, now),
                &config,
                &view,
                &goals,
                None,
            )
            .unwrap();
        assert_eq!(
            read(plan.decision()).map(|(tag, _)| tag),
            expected,
            "{now}ms with {count} remaining"
        );
    }
}

#[test]
fn mask_body_retries_one_swallowed_refresh_when_the_verified_count_is_unchanged() {
    let mut state = PowerState::default();
    let goals = ledger(GoalTarget::collection(
        GoalKind::Mask,
        "丢牌增伤",
        vec!["丢牌增伤".into()],
        1,
        false,
    ));
    let config = PowerConfig {
        mask_enabled: true,
        actor: Some(GoalActor::Middle),
        ..PowerConfig::default()
    };
    let mut view = PowerEvidence::default();
    view.mask.body_name = Some("伤害标记".into());
    view.mask.refresh_available = Some(true);
    view.mask.refresh_counter = Some(MaskCounter::Count(3));
    for (index, (now, expected)) in [
        (0, Some(ActionTag::Navigate)),
        (1500, None),
        (2999, None),
        (3000, Some(ActionTag::Navigate)),
        (5999, None),
        (6000, Some(ActionTag::SkipReward)),
    ]
    .into_iter()
    .enumerate()
    {
        let plan = state
            .decide(
                &context(PageId::MaskOffer, index as u64 + 1, now),
                &config,
                &view,
                &goals,
                None,
            )
            .unwrap();
        assert_eq!(
            read(plan.decision()).map(|(tag, _)| tag),
            expected,
            "{now}ms"
        );
    }
}
