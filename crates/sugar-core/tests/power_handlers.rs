use sugar_core::{
    ActionTag, EventQuotas, FrameSnapshot, GoalActor, GoalConfig, GoalFact, GoalKind, GoalLedger,
    GoalSection, GoalTarget, InputCommand, LogicalPoint, MaskSlot, MemoryIdentity, PageId,
    PageVisit, RuleContext, RuleDecision, TransactionId,
    dice::{self, DiceEvidence, DiceStage},
    power_handlers::{
        MarkFamily, MaskCounter, MaskLayout, MaskMarkReceipt, MaskStage, MemoryCounter,
        PowerConfig, PowerEvidence, PowerState,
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

fn f04_board() -> (GoalLedger, PowerEvidence) {
    let goals = ledger(GoalTarget::memory(
        "单独费用",
        true,
        MemoryIdentity::AnyOf(vec!["王国".into()]),
    ));
    let mut view = PowerEvidence {
        cards_ready: Some(true),
        ..Default::default()
    };
    for (row, name) in view.candidates.iter_mut().zip(["约定", "金色", "万花筒"]) {
        row.title = Some(name.into());
        row.recommended = Some(false);
        row.refresh_available = Some(false);
        row.refresh_remaining = Some(0);
        row.refresh_exhausted = true;
        row.counter = MemoryCounter::from_bits((0..460).map(|i| i < 20));
    }
    (goals, view)
}

fn f04_tap(
    state: &mut PowerState,
    goals: &GoalLedger,
    view: &PowerEvidence,
    page: PageId,
    at: u64,
) -> Option<(ActionTag, LogicalPoint)> {
    let cfg = PowerConfig {
        memory_enabled: true,
        actor: Some(GoalActor::Middle),
        ..Default::default()
    };
    read(
        state
            .decide(&context(page, at + 1, at), &cfg, view, goals, None)
            .unwrap()
            .decision(),
    )
}

#[test]
fn f04_memory_gray_frame_is_not_exhaustion_and_real_zero_still_exits() {
    let (goals, mut v) = f04_board();
    let page = PageId::MemoryOffer;
    let mut s = PowerState::default();
    f04_tap(&mut s, &goals, &v, page, 0);
    let mut spent = s.clone();
    assert_eq!(
        f04_tap(&mut spent, &goals, &v, page, 1000).unwrap().0,
        ActionTag::SelectCard
    );
    assert!(spent.memory_target_exhausted());
    v.candidates[0].refresh_remaining = Some(2);
    v.candidates[0].refresh_exhausted = false;
    assert_eq!(f04_tap(&mut s, &goals, &v, page, 1000), None);
    assert!(!s.memory_target_exhausted());
    let mut unclear = s.clone();
    v.candidates[0].refresh_remaining = None;
    assert_eq!(
        f04_tap(&mut unclear, &goals, &v, page, 3100).unwrap().0,
        ActionTag::SelectCard
    );
    assert!(!unclear.memory_target_exhausted());
    v.candidates[0].refresh_remaining = Some(2);
    v.candidates[0].refresh_available = Some(true);
    assert_eq!(
        f04_tap(&mut s, &goals, &v, page, 1150).unwrap().0,
        ActionTag::MemoryRefresh
    );
}

#[test]
fn last_memory_refresh_keeps_old_titles_provisional_in_every_slot() {
    let (goals, board) = f04_board();
    let page = PageId::MemoryOffer;
    for slot in 0..3 {
        let mut state = PowerState::default();
        let mut view = board.clone();
        let candidate = &mut view.candidates[slot];
        candidate.refresh_remaining = Some(1);
        candidate.refresh_available = Some(true);
        candidate.refresh_exhausted = false;
        assert_eq!(f04_tap(&mut state, &goals, &view, page, 0), None);
        assert_eq!(
            f04_tap(&mut state, &goals, &view, page, 1500).unwrap().0,
            ActionTag::MemoryRefresh
        );
        view.candidates[slot].refresh_remaining = Some(0);
        view.candidates[slot].refresh_available = Some(false);
        view.candidates[slot].refresh_exhausted = true;
        for at in [2500, 3500, 3750] {
            assert_eq!(f04_tap(&mut state, &goals, &view, page, at), None);
            assert!(!state.memory_target_exhausted());
        }
        view.candidates[slot].title = Some("王国".into());
        view.candidates[slot].recommended = Some(true);
        let actions: Vec<_> = [4000, 4250]
            .into_iter()
            .filter_map(|at| f04_tap(&mut state, &goals, &view, page, at))
            .collect();
        assert_eq!(
            actions,
            [(
                ActionTag::SelectCard,
                LogicalPoint::new([324, 646, 968][slot], 311)
            )]
        );
        assert!(!state.memory_target_exhausted());
    }
}

#[test]
fn several_unread_memories_continue_after_review_without_proving_a_miss() {
    let (goals, board) = f04_board();
    let page = PageId::MemoryOffer;
    for slots in [&[0, 2][..], &[1, 2], &[0, 1, 2]] {
        let mut state = PowerState::default();
        let mut view = board.clone();
        for &slot in slots {
            view.candidates[slot].title = None;
        }
        for at in [0, 1000, 3999] {
            assert_eq!(f04_tap(&mut state, &goals, &view, page, at), None);
        }
        assert_eq!(
            f04_tap(&mut state, &goals, &view, page, 4000),
            Some((
                ActionTag::SelectCard,
                LogicalPoint::new([324, 646, 968][slots[0]], 311)
            ))
        );
        assert!(!state.memory_target_exhausted());
    }
}

#[test]
fn s51_unread_target_cannot_be_replaced_by_a_neighbor_or_refreshed_away() {
    for ready in [false, true] {
        let (goals, mut view) = f04_board();
        let mut state = PowerState::default();
        let page = PageId::MemoryOffer;
        view.cards_ready = Some(ready);
        view.candidates[1].title = None;
        view.candidates[1].refresh_available = Some(true);
        view.candidates[1].refresh_remaining = Some(1);
        view.candidates[1].refresh_exhausted = false;
        for at in [0, 1000, 3250] {
            assert_eq!(f04_tap(&mut state, &goals, &view, page, at), None);
            assert!(!state.memory_target_exhausted());
        }
        view.candidates[1].title = Some("王国".into());
        assert_eq!(
            f04_tap(&mut state, &goals, &view, page, 3500),
            Some((ActionTag::SelectCard, LogicalPoint::new(646, 311)))
        );
    }
}

#[test]
fn s51_partial_titles_only_refresh_verified_misses_after_recheck() {
    let (goals, mut view) = f04_board();
    let page = PageId::MemoryOffer;
    for row in &mut view.candidates[1..] {
        row.refresh_available = Some(true);
        row.refresh_remaining = Some(1);
        row.refresh_exhausted = false;
    }
    for (unread, x) in [(0, 639), (1, 961), (2, 639)] {
        let mut state = PowerState::default();
        let mut board = view.clone();
        board.candidates[unread].title = None;
        for at in [0, 1000, 3250, 3999] {
            assert_eq!(f04_tap(&mut state, &goals, &board, page, at), None);
        }
        let mut restored = board.clone();
        restored.candidates[unread].title = Some("王国".into());
        assert_eq!(
            f04_tap(&mut state.clone(), &goals, &restored, page, 4000),
            Some((
                ActionTag::SelectCard,
                LogicalPoint::new([324, 646, 968][unread], 311)
            ))
        );
        assert_eq!(
            f04_tap(&mut state, &goals, &board, page, 4500),
            Some((ActionTag::MemoryRefresh, LogicalPoint::new(x, 593)))
        );
        assert!(!state.memory_target_exhausted());
    }
}

#[test]
fn s5_last_unread_card_uses_its_own_count_and_never_declares_a_miss() {
    for (available, remaining, preset, expected) in [
        (true, Some(1), false, (ActionTag::MemoryRefresh, 961)),
        (false, Some(0), false, (ActionTag::SelectCard, 968)),
        (true, Some(1), true, (ActionTag::SelectCard, 968)),
        (false, None, false, (ActionTag::SelectCard, 968)),
    ] {
        let (goals, mut view) = f04_board();
        let mut state = PowerState::default();
        let last = &mut view.candidates[2];
        last.title = None;
        last.refresh_available = Some(available);
        last.refresh_remaining = remaining;
        last.refresh_exhausted = remaining == Some(0);
        last.recommended = Some(preset);
        let page = PageId::MemoryOffer;
        for t in [0, 999] {
            assert_eq!(f04_tap(&mut state, &goals, &view, page, t), None);
        }
        if !preset {
            for t in [1000, 3999] {
                assert_eq!(f04_tap(&mut state, &goals, &view, page, t), None);
            }
        }
        let (tag, point) = f04_tap(
            &mut state,
            &goals,
            &view,
            page,
            if preset { 1000 } else { 4100 },
        )
        .unwrap();
        assert_eq!((tag, point.0[0]), expected);
        assert!(!state.memory_target_exhausted());
        assert!(goals.wants(GoalKind::Memory, None));
    }
}

#[test]
fn unique_unread_memory_preset_stays_behind_refresh_animation_but_ahead_of_retry() {
    let page = PageId::MemoryOffer;
    for slot in 0..3 {
        let (goals, mut view) = f04_board();
        let mut state = PowerState::default();
        view.candidates[0].refresh_available = Some(true);
        view.candidates[0].refresh_remaining = Some(2);
        view.candidates[0].refresh_exhausted = false;
        f04_tap(&mut state, &goals, &view, page, 0);
        assert_eq!(
            f04_tap(&mut state, &goals, &view, page, 1000).unwrap().0,
            ActionTag::MemoryRefresh
        );
        view.candidates[slot].title = None;
        view.candidates[slot].recommended = Some(true);
        assert_eq!(f04_tap(&mut state, &goals, &view, page, 2799), None);
        assert_eq!(
            f04_tap(&mut state, &goals, &view, page, 2800),
            Some((
                ActionTag::SelectCard,
                LogicalPoint::new([324, 646, 968][slot], 311)
            ))
        );
        assert!(!state.memory_target_exhausted());
    }
}

#[test]
fn unread_memory_preset_requires_ready_cards_and_known_unmarked_neighbors() {
    let page = PageId::MemoryOffer;
    for (ready, neighbor) in [
        (Some(false), Some(false)),
        (None, Some(false)),
        (Some(true), None),
    ] {
        let (goals, mut view) = f04_board();
        let mut state = PowerState::default();
        view.cards_ready = ready;
        view.candidates[1].title = None;
        view.candidates[1].recommended = Some(true);
        view.candidates[2].recommended = neighbor;
        f04_tap(&mut state, &goals, &view, page, 0);
        assert_eq!(f04_tap(&mut state, &goals, &view, page, 1000), None);
    }
}

#[test]
fn unread_memory_preset_checks_recovered_title_before_confirming() {
    let page = PageId::MemoryOffer;
    for conflict in [false, true] {
        let (goals, mut view) = f04_board();
        let mut state = PowerState::default();
        view.candidates[0].title = None;
        view.candidates[0].recommended = Some(true);
        f04_tap(&mut state, &goals, &view, page, 0);
        assert_eq!(
            f04_tap(&mut state, &goals, &view, page, 1000),
            Some((ActionTag::SelectCard, LogicalPoint::new(324, 311)))
        );
        assert!(state.take_memory_assignment().is_none());
        view.confirmation_ready = Some(true);
        view.selected_center = Some(324);
        view.candidates[0].title = Some(if conflict { "约定" } else { "王国" }.into());
        view.candidates[1].title = Some("王国".into());
        if conflict {
            assert_eq!(
                f04_tap(&mut state, &goals, &view, page, 1500),
                Some((ActionTag::SelectCard, LogicalPoint::new(646, 311)))
            );
            assert!(state.take_memory_assignment().is_none());
        } else {
            assert_eq!(
                f04_tap(&mut state, &goals, &view, page, 1500).unwrap().0,
                ActionTag::MemoryConfirm
            );
            assert_eq!(
                state.take_memory_assignment().unwrap().title,
                Some("王国".into())
            );
        }
    }
}

#[test]
fn submitted_memory_preset_does_not_reselect_when_a_neighbor_becomes_readable() {
    let page = PageId::MemoryOffer;
    let (goals, mut view) = f04_board();
    let mut state = PowerState::default();
    view.candidates[0].title = None;
    view.candidates[0].recommended = Some(true);
    f04_tap(&mut state, &goals, &view, page, 0);
    assert_eq!(
        f04_tap(&mut state, &goals, &view, page, 1000).unwrap().0,
        ActionTag::SelectCard
    );
    view.confirmation_ready = Some(true);
    view.selected_center = Some(324);
    assert_eq!(
        f04_tap(&mut state, &goals, &view, page, 1500).unwrap().0,
        ActionTag::MemoryConfirm
    );
    view.candidates[1].title = Some("王国".into());
    assert_ne!(
        f04_tap(&mut state, &goals, &view, page, 2000).map(|(action, _)| action),
        Some(ActionTag::SelectCard)
    );
    assert_eq!(
        state.take_memory_assignment().unwrap().title,
        Some("王国".into())
    );
}

#[test]
fn unread_last_slot_recovering_its_title_is_not_a_fresh_refresh() {
    for (title, preset) in [(Some("万花筒"), false), (Some("王国"), false), (None, true)] {
        let (goals, mut view) = f04_board();
        let mut state = PowerState::default();
        let last = &mut view.candidates[2];
        last.title = None;
        last.refresh_available = Some(true);
        last.refresh_remaining = Some(1);
        last.refresh_exhausted = false;
        let page = PageId::MemoryOffer;
        for at in [0, 1000] {
            assert!(f04_tap(&mut state, &goals, &view, page, at).is_none());
        }
        assert_eq!(
            f04_tap(&mut state, &goals, &view, page, 4100).unwrap().0,
            ActionTag::MemoryRefresh
        );
        view.candidates[2].title = title.map(Into::into);
        view.candidates[2].recommended = Some(preset);
        if title == Some("万花筒") {
            for at in [5900, 6200] {
                assert!(f04_tap(&mut state, &goals, &view, page, at).is_none());
            }
            assert_eq!(
                f04_tap(&mut state, &goals, &view, page, 7100).unwrap().0,
                ActionTag::MemoryRefresh
            );
            for at in [9000, 10100, 11100, 11500] {
                assert_ne!(
                    f04_tap(&mut state, &goals, &view, page, at).map(|a| a.0),
                    Some(ActionTag::MemoryRefresh)
                );
            }
        } else {
            let action = f04_tap(&mut state, &goals, &view, page, 7100).unwrap();
            assert_eq!((action.0, action.1.0[0]), (ActionTag::SelectCard, 968));
        }
    }
}

#[test]
fn last_slot_spending_a_refresh_gives_the_new_card_its_title_window() {
    let (goals, mut view) = f04_board();
    let mut state = PowerState::default();
    let page = PageId::MemoryOffer;
    let last = &mut view.candidates[2];
    last.title = None;
    last.refresh_available = Some(true);
    last.refresh_remaining = Some(2);
    last.refresh_exhausted = false;
    for t in [0, 1000] {
        assert!(f04_tap(&mut state, &goals, &view, page, t).is_none());
    }
    assert_eq!(
        f04_tap(&mut state, &goals, &view, page, 4100).unwrap().0,
        ActionTag::MemoryRefresh
    );
    view.candidates[2].refresh_remaining = Some(1);
    for t in [5900, 6150] {
        assert!(f04_tap(&mut state, &goals, &view, page, t).is_none());
    }
    view.candidates[2].title = Some("王国".into());
    assert_eq!(
        f04_tap(&mut state, &goals, &view, page, 6400).unwrap().0,
        ActionTag::SelectCard
    );
}

#[test]
fn s51_unread_refreshable_slots_never_imply_exhaustion() {
    let (goals, mut view) = f04_board();
    let mut state = PowerState::default();
    for row in &mut view.candidates[1..] {
        row.title = None;
        row.refresh_available = Some(true);
        row.refresh_remaining = Some(1);
        row.refresh_exhausted = false;
    }
    for at in [0, 1000, 3999] {
        assert_eq!(
            f04_tap(&mut state, &goals, &view, PageId::MemoryOffer, at),
            None
        );
        assert!(!state.memory_target_exhausted());
    }
    assert_eq!(
        f04_tap(&mut state, &goals, &view, PageId::MemoryOffer, 4000),
        Some((ActionTag::SelectCard, LogicalPoint::new(646, 311)))
    );
    assert!(!state.memory_target_exhausted());
}

#[test]
fn s53_late_target_preempts_neighbor_retry_after_the_animation() {
    let (goals, mut view) = f04_board();
    let mut state = PowerState::default();
    let page = PageId::MemoryOffer;
    view.candidates[1].title = None;
    view.candidates[2].refresh_available = Some(true);
    view.candidates[2].refresh_remaining = Some(6);
    view.candidates[2].refresh_exhausted = false;
    for at in [0, 1250] {
        assert_eq!(f04_tap(&mut state, &goals, &view, page, at), None);
    }
    let refresh = Some((ActionTag::MemoryRefresh, LogicalPoint::new(961, 593)));
    assert_eq!(f04_tap(&mut state, &goals, &view, page, 4250), refresh);
    let mut miss = state.clone();
    view.candidates[1].title = Some("女子".into());
    assert_eq!(f04_tap(&mut miss, &goals, &view, page, 7250), refresh);

    view.candidates[1].title = Some("王国".into());
    assert_eq!(f04_tap(&mut state, &goals, &view, page, 6049), None);
    let same_frame = context(page, 4251, 6050);
    let cfg = PowerConfig {
        memory_enabled: true,
        ..Default::default()
    };
    assert_eq!(
        read(
            state
                .decide(&same_frame, &cfg, &view, &goals, None)
                .unwrap()
                .decision()
        ),
        None
    );
    for at in [6050, 7250] {
        let mut restored = state.clone();
        assert_eq!(
            f04_tap(&mut restored, &goals, &view, page, at),
            Some((ActionTag::SelectCard, LogicalPoint::new(646, 311)))
        );
        assert!(!restored.memory_target_exhausted());
    }
    assert!(goals.wants(GoalKind::Memory, None));
}

#[test]
fn s53_recommendation_alone_does_not_preempt_a_pending_refresh() {
    let goals = memory();
    let (_, mut view) = f04_board();
    let page = PageId::MemoryOffer;
    let mut state = PowerState::default();
    view.candidates[2].refresh_available = Some(true);
    view.candidates[2].refresh_remaining = Some(6);
    view.candidates[2].refresh_exhausted = false;
    let refresh = Some((ActionTag::MemoryRefresh, LogicalPoint::new(961, 593)));
    f04_tap(&mut state, &goals, &view, page, 0);
    assert_eq!(f04_tap(&mut state, &goals, &view, page, 1000), refresh);
    view.candidates[1].recommended = Some(true);
    view.candidates[1].effect = Some("叠加卡牌".into());
    assert_eq!(f04_tap(&mut state, &goals, &view, page, 2800), None);
    assert_eq!(f04_tap(&mut state, &goals, &view, page, 4000), refresh);
}

#[test]
fn s53_memory_digit_motion_does_not_reopen_the_refresh_budget() {
    let (goals, mut view) = f04_board();
    let page = PageId::MemoryOffer;
    let mut state = PowerState::default();
    let refresh = Some((ActionTag::MemoryRefresh, LogicalPoint::new(639, 593)));
    view.candidates[1].refresh_available = Some(true);
    view.candidates[1].refresh_remaining = Some(2);
    view.candidates[1].refresh_exhausted = false;
    f04_tap(&mut state, &goals, &view, page, 0);
    assert_eq!(f04_tap(&mut state, &goals, &view, page, 1000), refresh);
    let mut paid = state.clone();
    let mut unread = state.clone();
    let mut shifted = view.clone();
    shifted.candidates[1].counter =
        MemoryCounter::from_bits((0..460).map(|i| (20..40).contains(&i)));
    // 暂停恢复后仍需同槽同名且亮键才能补点。
    let mut resumed = state.clone();
    resumed.resume();
    let mut obscured = shifted.clone();
    obscured.candidates[1].title = None;
    assert_eq!(f04_tap(&mut resumed, &goals, &obscured, page, 4000), None);
    obscured.candidates[1].title = shifted.candidates[1].title.clone();
    obscured.candidates[1].refresh_available = Some(false);
    assert_eq!(f04_tap(&mut resumed, &goals, &obscured, page, 4250), None);
    assert_eq!(f04_tap(&mut resumed, &goals, &shifted, page, 4500), refresh);

    for (at, board) in [(2800, &shifted), (3050, &view), (3900, &shifted)] {
        assert_eq!(f04_tap(&mut state, &goals, board, page, at), None);
    }
    assert_eq!(f04_tap(&mut state, &goals, &shifted, page, 4000), refresh);
    for (at, board) in [
        (5800, &shifted),
        (6100, &view),
        (7000, &view),
        (8000, &shifted),
    ] {
        assert_eq!(f04_tap(&mut state, &goals, board, page, at), None);
    }
    assert_ne!(f04_tap(&mut state, &goals, &view, page, 8250), refresh);
    assert!(!state.memory_target_exhausted());

    // 同名但次数确实扣减，即使轮廓没有变化也应继续刷新。
    view.candidates[1].refresh_remaining = Some(1);
    assert_eq!(f04_tap(&mut paid, &goals, &view, page, 2800), None);
    assert_eq!(f04_tap(&mut paid, &goals, &view, page, 3050), refresh);

    // 次数读空时保留原有轮廓证据。
    shifted.candidates[1].refresh_remaining = None;
    assert_eq!(f04_tap(&mut unread, &goals, &shifted, page, 2800), None);
    assert_eq!(f04_tap(&mut unread, &goals, &shifted, page, 3050), refresh);
}

#[test]
fn s54_late_refresh_reopens_only_the_changed_memory_slot() {
    let (goals, mut view) = f04_board();
    let mut state = PowerState::default();
    let page = PageId::MemoryOffer;
    let left = Some((ActionTag::MemoryRefresh, LogicalPoint::new(317, 593)));
    let pick = Some((ActionTag::SelectCard, LogicalPoint::new(324, 311)));
    for card in &mut view.candidates[..2] {
        card.refresh_available = Some(true);
        card.refresh_exhausted = false;
        card.refresh_remaining = Some(5);
    }
    for (t, expected) in [(0, None), (1000, left), (4000, left), (8200, None)] {
        assert_eq!(f04_tap(&mut state, &goals, &view, page, t), expected);
    }

    let middle = Some((ActionTag::MemoryRefresh, LogicalPoint::new(639, 593)));
    view.candidates[1].title = Some("渴望".into());
    view.candidates[1].refresh_remaining = Some(4);
    view.candidates[0].counter = MemoryCounter::from_bits((0..460).map(|i| i > 400));
    for (title, remaining, expected) in [
        ("约定", None, middle),
        ("约定", Some(5), middle),
        ("约定", Some(4), left),
        ("女子", Some(5), left),
        ("女子", Some(4), left),
        ("王国", Some(4), pick),
    ] {
        view.candidates[0].title = Some(title.into());
        view.candidates[0].refresh_remaining = remaining;
        assert_eq!(
            f04_tap(&mut state.clone(), &goals, &view, page, 8400),
            expected,
            "{title} {remaining:?}"
        );
    }

    let (_, zero) = f04_board();
    assert_eq!(f04_tap(&mut state, &goals, &zero, page, 8400), pick);
    assert!(state.memory_target_exhausted());
}

#[test]
fn s54_gray_frame_cannot_reopen_the_original_memory_refresh_budget() {
    let page = PageId::MemoryOffer;
    let middle = Some((ActionTag::MemoryRefresh, LogicalPoint::new(639, 593)));
    let right = Some((ActionTag::MemoryRefresh, LogicalPoint::new(961, 593)));
    for (flash, count) in [("压抑", 2), ("压抑", 3), ("渴望", 0)] {
        for (restored, remaining, expected) in [("渴望", 3, right), ("压抑", 2, middle)] {
            let (goals, mut view) = f04_board();
            let mut state = PowerState::default();
            view.candidates[2].refresh_exhausted = false;
            view.candidates[2].refresh_remaining = Some(6);
            for (t, title, n, enabled, action) in [
                (0, "渴望", 3, true, None),
                (1250, "渴望", 3, true, middle),
                (4250, "渴望", 3, true, middle),
                (8250, "渴望", 3, true, None),
                (8500, flash, count, false, None),
                (8750, restored, remaining, true, expected),
            ] {
                view.candidates[1].title = Some(title.into());
                view.candidates[1].refresh_remaining = Some(n);
                view.candidates[1].refresh_exhausted = n == 0;
                view.candidates[1].refresh_available = Some(enabled);
                view.candidates[2].refresh_available = Some(enabled);
                assert_eq!(f04_tap(&mut state, &goals, &view, page, t), action);
            }
            assert!(!state.memory_target_exhausted());
        }
    }
}

#[test]
fn s54_late_same_memory_spend_needs_a_verified_original_count() {
    let page = PageId::MemoryOffer;
    let left = Some((ActionTag::MemoryRefresh, LogicalPoint::new(317, 593)));
    let middle = Some((ActionTag::MemoryRefresh, LogicalPoint::new(639, 593)));
    for (retry, timeout, title, pixels, expected) in [
        (Some(5), None, Some("约定"), 20, left),
        (None, Some(5), Some("约定"), 20, left),
        (None, Some(5), None, 20, middle),
        (None, Some(5), Some("约定"), 21, middle),
        (Some(4), Some(5), Some("约定"), 20, middle),
    ] {
        let (goals, mut view) = f04_board();
        let mut state = PowerState::default();
        for card in &mut view.candidates[..2] {
            card.refresh_available = Some(true);
            card.refresh_exhausted = false;
            card.refresh_remaining = Some(5);
        }
        for (t, count, action) in [
            (0, None, None),
            (1000, None, left),
            (4000, retry, left),
            (8200, timeout, None),
            (8400, Some(4), expected),
        ] {
            let card = &mut view.candidates[0];
            card.title = if t == 8200 { title } else { Some("约定") }.map(Into::into);
            card.refresh_remaining = count;
            let width = if t == 8200 { pixels } else { 20 };
            card.counter = MemoryCounter::from_bits((0..460).map(|i| i < width));
            assert_eq!(f04_tap(&mut state, &goals, &view, page, t), action);
        }
        assert!(!state.memory_target_exhausted());
    }
}

#[test]
fn f04_memory_late_title_wins_over_unchanged_refresh_pixels() {
    let (goals, mut v) = f04_board();
    let mut s = PowerState::default();
    let page = PageId::MemoryOffer;
    v.candidates[0].refresh_exhausted = false;
    v.candidates[0].refresh_available = Some(true);
    v.candidates[0].refresh_remaining = Some(5);
    f04_tap(&mut s, &goals, &v, page, 0);
    assert_eq!(
        f04_tap(&mut s, &goals, &v, page, 1000).unwrap().0,
        ActionTag::MemoryRefresh
    );
    let mut missed = s.clone();
    assert_eq!(
        f04_tap(&mut missed, &goals, &v, page, 4000).unwrap().0,
        ActionTag::MemoryRefresh
    );
    assert_eq!(f04_tap(&mut missed, &goals, &v, page, 8200), None);
    assert_ne!(
        f04_tap(&mut missed, &goals, &v, page, 8400).map(|x| x.0),
        Some(ActionTag::MemoryRefresh)
    );
    assert!(!missed.memory_target_exhausted());
    v.candidates[0].title = Some("王国".into());
    let taps: Vec<_> = [3000, 3300, 4000]
        .into_iter()
        .filter_map(|at| f04_tap(&mut s, &goals, &v, page, at))
        .collect();
    assert_eq!(taps, [(ActionTag::SelectCard, LogicalPoint::new(324, 311))]);
}

#[test]
fn f04_fixed_memory_does_not_refresh_for_an_absent_recommendation() {
    let (mut goals, mut v) = f04_board();
    goals
        .receive(sugar_core::GoalReceipt {
            id: "confirmed".into(),
            actor: Some(GoalActor::Middle),
            confirmed: true,
            fact: GoalFact::Memory {
                name: "单独费用".into(),
                card_name: Some("王国".into()),
            },
        })
        .unwrap();
    for row in &mut v.candidates {
        row.title = Some("王国".into());
        row.refresh_available = Some(true);
        row.refresh_remaining = Some(5);
        row.refresh_exhausted = false;
    }
    let mut s = PowerState::default();
    let page = PageId::MemoryOffer;
    f04_tap(&mut s, &goals, &v, page, 0);
    assert_eq!(
        f04_tap(&mut s, &goals, &v, page, 1000).unwrap().0,
        ActionTag::SelectCard
    );
    assert!(!s.memory_target_exhausted());
}

#[test]
fn f04_unapplied_workshop_change_does_not_exhaust_processing() {
    let (goals, mut v) = f04_board();
    let mut s = PowerState::default();
    v.workshop_process = Some(false);
    v.workshop_change = Some(true);
    let page = PageId::Workshop;
    let actions: Vec<_> = [0, 500, 3500, 6500]
        .into_iter()
        .filter_map(|at| f04_tap(&mut s, &goals, &v, page, at).map(|p| p.0))
        .collect();
    assert_eq!(
        actions,
        [
            ActionTag::WorkshopChange,
            ActionTag::WorkshopChange,
            ActionTag::WorkshopLeave
        ]
    );
    assert!(!s.workshop_finished());
    v.workshop_change = Some(false);
    assert_eq!(
        f04_tap(&mut s, &goals, &v, page, 7000).unwrap().0,
        ActionTag::WorkshopLeave
    );
    assert!(s.workshop_finished());
}

#[test]
fn fixed_memory_allows_processing_and_recommended_effect_despite_title_noise() {
    use sugar_core::GoalReceipt;
    let cfg = PowerConfig {
        actor: Some(GoalActor::Middle),
        memory_enabled: true,
        ..Default::default()
    };
    for (required, owned, effect) in [
        (true, true, false),
        (false, true, false),
        (true, false, false),
        (true, true, true),
    ] {
        let identity = if effect {
            MemoryIdentity::Unrestricted
        } else {
            MemoryIdentity::AnyOf(vec!["王国".into()])
        };
        let mut goals = ledger(GoalTarget::memory("单独费用", required, identity));
        if owned {
            assert!(
                goals
                    .receive(GoalReceipt {
                        id: "earned".into(),
                        confirmed: true,
                        actor: cfg.actor,
                        fact: GoalFact::Memory {
                            name: "单独费用".into(),
                            card_name: Some("王国".into())
                        }
                    })
                    .unwrap()
            );
        }
        let mut state = PowerState::default();
        let mut view = PowerEvidence {
            workshop_process: Some(true),
            workshop_title: Some("王国".into()),
            ..Default::default()
        };
        let mut act = |p, seq, at, v: &PowerEvidence| {
            let plan = state
                .decide(&context(p, seq, at), &cfg, v, &goals, None)
                .unwrap();
            read(plan.decision()).map(|pair| pair.0)
        };
        assert_eq!(
            act(PageId::Workshop, 1, 0, &view),
            Some(ActionTag::WorkshopProcess)
        );
        view.cards_ready = Some(true);
        view.candidates[0].recommended = Some(true);
        view.candidates[0].title = Some("王国".into());
        let page = PageId::MemoryReplacement;
        assert_eq!(act(page, 2, 1200, &view), None);
        assert_eq!(act(page, 3, 2300, &view), Some(ActionTag::SelectCard));
        view.selected_center = Some(324);
        view.confirmation_ready = Some(true);
        view.candidates[0].title = Some("王囯".into());
        assert_eq!(act(page, 4, 2900, &view), Some(ActionTag::MemoryConfirm));
    }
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
            |(tag, point)| {
                let legacy = match (case, tag) {
                    ("memory-workshop", ActionTag::WorkshopProcess | ActionTag::WorkshopChange)
                    | ("memory-counter-retry", ActionTag::MemoryRefresh)
                    | ("mask-body" | "mask-counter", ActionTag::MaskRefresh) => ActionTag::Navigate,
                    _ => tag,
                };
                format!("{legacy:?}\t{}\t{}", point.0[0], point.0[1])
            },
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
        entry.refresh_exhausted = index != 0;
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
            view.candidates[0].refresh_exhausted = true;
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
    view.mask.layout = MaskLayout::Three;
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
fn s52_missing_memory_border_retries_only_the_target_then_exits() {
    let (goals, mut view) = f04_board();
    view.candidates[1].title = Some("王国".into());
    view.candidates[0].recommended = Some(true);
    let mut state = PowerState::default();
    let page = PageId::MemoryOffer;
    let pick = Some((ActionTag::SelectCard, LogicalPoint::new(646, 311)));
    assert_eq!(f04_tap(&mut state, &goals, &view, page, 0), None);
    assert_eq!(f04_tap(&mut state, &goals, &view, page, 1000), pick);
    view.confirmation_ready = Some(true);
    view.selection_readable = true;
    assert_eq!(f04_tap(&mut state, &goals, &view, page, 2200), pick);
    view.selected_center = Some(318);
    let plan = state
        .decide(
            &context(page, 5201, 5200),
            &PowerConfig {
                memory_enabled: true,
                ..Default::default()
            },
            &view,
            &goals,
            None,
        )
        .unwrap();
    assert!(matches!(
        plan.decision(),
        RuleDecision::Hold(sugar_core::PauseReason::ActionNeedsUser)
    ));
    assert!(state.take_memory_assignment().is_none());
}

#[test]
fn s52_changed_memory_board_reselects_the_target_before_confirming() {
    let (goals, mut view) = f04_board();
    view.candidates[1].title = Some("王国".into());
    let mut state = PowerState::default();
    let page = PageId::MemoryOffer;
    f04_tap(&mut state, &goals, &view, page, 0);
    assert_eq!(
        f04_tap(&mut state, &goals, &view, page, 1000),
        Some((ActionTag::SelectCard, LogicalPoint::new(646, 311)))
    );
    view.candidates.swap(1, 2);
    view.confirmation_ready = Some(true);
    view.selected_center = Some(640);
    assert_eq!(
        f04_tap(&mut state, &goals, &view, page, 1600),
        Some((ActionTag::SelectCard, LogicalPoint::new(968, 311)))
    );
    view.selected_center = Some(962);
    assert_eq!(
        f04_tap(&mut state, &goals, &view, page, 2200).unwrap().0,
        ActionTag::MemoryConfirm
    );
    assert_eq!(
        state
            .take_memory_assignment()
            .unwrap()
            .title
            .unwrap()
            .as_str(),
        "王国"
    );
}

#[test]
fn s52_plain_memory_still_confirms_a_verified_selection() {
    let mut state = PowerState::default();
    let goals = memory();
    let mut view = PowerEvidence {
        cards_ready: Some(true),
        ..Default::default()
    };
    let mut decide = |at, view: &PowerEvidence| {
        let ctx = context(PageId::MemoryOffer, at + 1, at);
        read(
            state
                .decide(&ctx, &PowerConfig::default(), view, &goals, None)
                .unwrap()
                .decision(),
        )
    };
    assert_eq!(
        decide(0, &view),
        Some((ActionTag::SelectCard, LogicalPoint::new(324, 311)))
    );
    view.selected_center = Some(318);
    view.confirmation_ready = Some(true);
    assert_eq!(decide(500, &view).unwrap().0, ActionTag::MemoryConfirm);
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
fn dice_history_leaves_ordinary_prompts_to_the_modal_rule() {
    let evidence = DiceEvidence {
        linked_dice: true,
        ..DiceEvidence::default()
    };
    let mut ctx = context(PageId::Confirmation, 1, 0);
    assert_eq!(dice::decide(&ctx, &evidence), None);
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
fn matching_mark_without_receipt_support_preserves_reason_when_refresh_exhausted() {
    let mut state = PowerState::default();
    let cfg = PowerConfig {
        mask_mark_enabled: true,
        actor: Some(GoalActor::Middle),
        ..Default::default()
    };
    let mut view = PowerEvidence::default();
    view.mask.stage = Some(MaskStage::Offer);
    view.mask.selected_actor = cfg.actor;
    view.mask.mark_name = Some("光之庇佑".into());
    view.mask.mark_family = Some(MarkFamily::Light);
    view.mask.slots = Some([None, None]);
    view.mask.refresh_available = Some(false);
    let plan = state
        .decide(
            &context(PageId::MaskEngraving, 5, 100),
            &cfg,
            &view,
            &mark(),
            Some(TransactionId(1)),
        )
        .unwrap();
    assert!(
        matches!(plan.decision(), RuleDecision::Offer(spec) if spec.tag()==ActionTag::SkipReward)
    );
    assert_eq!(state.mask_reason(5), Some("该刻印无法核对到账"));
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
            Some(ActionTag::MaskRefresh),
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
                    let point = if tag == ActionTag::MaskRefresh {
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
        (0, 3, Some("伤害标记"), Some(ActionTag::MaskRefresh)),
        (1500, 2, None, None),
        (1850, 2, None, None),
        (2100, 2, None, None),
        (4599, 2, None, None),
        (4600, 2, None, Some(ActionTag::MaskRefresh)),
        (6100, 1, Some("死亡烙印"), None),
        (6450, 1, Some("死亡烙印"), Some(ActionTag::MaskRefresh)),
        (7950, 0, Some("死亡烙印"), None),
        (8300, 0, Some("死亡烙印"), Some(ActionTag::SkipReward)),
    ]
    .into_iter()
    .enumerate()
    {
        view.mask.layout = MaskLayout::Three;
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
    view.mask.layout = MaskLayout::Three;
    view.mask.body_name = Some("伤害标记".into());
    view.mask.refresh_available = Some(true);
    view.mask.refresh_counter = Some(MaskCounter::Count(3));
    for (index, (now, expected)) in [
        (0, Some(ActionTag::MaskRefresh)),
        (1500, None),
        (2999, None),
        (3000, Some(ActionTag::MaskRefresh)),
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
