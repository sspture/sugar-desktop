use sugar_core::{
    ActionIntent, ActionTag, CrystalSpend, DeliveryReport, EngineConfig, EngineEvent, EngineStep,
    EventQuotas, FrameSnapshot, GoalActor, GoalConfig, GoalKind, GoalLedger, GoalSection,
    GoalTarget, InputCommand, LogicalPoint, PageId, PauseReason, WaitReason,
    dice::DiceStage,
    reward_handlers::RecipientShop,
    round::{Round, RoundConfig, RoundObservation},
    route_shop::{RefreshPrice, ShelfCategory, ShelfMargin, ShopItem},
};

fn frame(sequence: u64, page: PageId, subtype: Option<u16>) -> FrameSnapshot {
    FrameSnapshot {
        subtype,
        ..FrameSnapshot::known(sequence, page)
    }
}
fn tap(step: EngineStep, tag: ActionTag) -> ActionIntent {
    let EngineStep::Act(intent) = step else {
        panic!("expected {tag:?}, got {step:?}")
    };
    assert_eq!(intent.action, tag);
    intent
}
fn run(config: RoundConfig, targets: Vec<GoalTarget>) -> Round {
    Round::new(
        EngineConfig::default(),
        config,
        GoalLedger::new(GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            quotas: EventQuotas::default(),
            targets,
        }),
        0,
    )
}
fn sent(round: &mut Round, now: u64, intent: &ActionIntent) {
    round.control(
        now,
        EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
    );
}

#[test]
fn copy_actor_fallback_confirms_after_two_unanswered_confirmations() {
    let mut cfg = RoundConfig::default();
    cfg.cards.actor = Some(GoalActor::Middle);
    let mut round = run(cfg, Vec::new());
    let mut view = RoundObservation::default();
    view.cards.confirm_ready = Some(true);
    let mut selected = Vec::new();
    let mut confirms = 0;
    for (index, now) in (0..18_000).step_by(250).enumerate() {
        let frame = frame(index as u64 + 1, PageId::CharacterCopy, None);
        if let EngineStep::Act(intent) = round.on_frame(now, frame, &view).engine {
            let InputCommand::Tap(point) = intent.input else {
                panic!("unexpected copy action: {intent:?}");
            };
            if intent.action == ActionTag::SelectCard {
                selected.push(point.0[0]);
            } else {
                assert_eq!(intent.action, ActionTag::CopyActorConfirm);
                assert_eq!(point, LogicalPoint::new(1130, 669));
                assert!(intent.transaction.is_none());
                confirms += 1;
            }
            sent(&mut round, now + 1, &intent);
            if confirms == 3 {
                break;
            }
        }
    }
    assert_eq!(selected, [640, 640, 967]);
    assert_eq!(confirms, 3, "the alternate actor must have a confirmation");
}

#[test]
fn storage_retries_next_when_the_first_tap_does_not_change_the_page() {
    let mut round = run(RoundConfig::default(), Vec::new());
    let mut view = RoundObservation::default();
    view.common.storage.qualified = true;
    view.common.storage.cultivation_slot = 1;
    view.common.storage.removable = [Some(false), Some(true), Some(false)];
    let storage = |sequence| frame(sequence, PageId::StorageList, None);
    round.on_frame(100, storage(1), &view);
    let first = tap(
        round.on_frame(200, storage(2), &view).engine,
        ActionTag::StorageContinue,
    );
    sent(&mut round, 255, &first);
    assert!(matches!(
        round.on_frame(1000, storage(3), &view).engine,
        EngineStep::Wait(WaitReason::AwaitingEvidence)
    ));
    let retry = tap(
        round.on_frame(3300, storage(4), &view).engine,
        ActionTag::StorageContinue,
    );
    assert_eq!(retry.input, first.input);
    assert_ne!(retry.attempt, first.attempt);
    sent(&mut round, 3355, &retry);
    assert!(matches!(
        round.on_frame(6500, storage(5), &view).engine,
        EngineStep::Wait(_)
    ));
}

#[test]
fn storage_checks_unwanted_slots_before_continuing() {
    let mut round = run(RoundConfig::default(), Vec::new());
    let mut view = RoundObservation::default();
    view.common.storage.qualified = true;
    view.common.storage.cultivation_slot = 1;
    view.common.storage.removable = [Some(true); 3];
    let points = [
        LogicalPoint::new(427, 583),
        LogicalPoint::new(834, 583),
        LogicalPoint::new(1238, 583),
    ];
    view.common.storage.delete_points = points.map(Some);
    let storage = |sequence| frame(sequence, PageId::StorageList, None);
    round.on_frame(100, storage(1), &view);
    let first = tap(
        round.on_frame(200, storage(2), &view).engine,
        ActionTag::StorageDelete,
    );
    assert_eq!(first.input, InputCommand::Tap(points[0]));
    round.control(
        210,
        EngineEvent::Delivery(first.attempt, DeliveryReport::NotSent),
    );
    let retry = tap(
        round.on_frame(1100, storage(3), &view).engine,
        ActionTag::StorageDelete,
    );
    assert_eq!(retry.input, InputCommand::Tap(points[0]));
    round.control(
        1110,
        EngineEvent::Delivery(retry.attempt, DeliveryReport::DeliveryUnknown),
    );
    assert!(matches!(
        round.on_frame(1800, storage(4), &view).engine,
        EngineStep::Wait(_)
    ));

    view.common.storage.removable[0] = Some(false);
    assert!(matches!(
        round.on_frame(2200, storage(5), &view).engine,
        EngineStep::Wait(_)
    ));
    let last = tap(
        round.on_frame(2300, storage(6), &view).engine,
        ActionTag::StorageDelete,
    );
    assert_eq!(last.input, InputCommand::Tap(points[2]));
    sent(&mut round, 2310, &last);
    view.common.storage.removable[2] = Some(false);
    assert!(matches!(
        round.on_frame(3100, storage(7), &view).engine,
        EngineStep::Wait(_)
    ));
    tap(
        round.on_frame(3200, storage(8), &view).engine,
        ActionTag::StorageContinue,
    );
}

#[test]
fn storage_continue_requires_consecutive_fresh_absence() {
    let mut round = run(RoundConfig::default(), Vec::new());
    let mut view = storage_with_unwanted_slot();
    let storage = |sequence| frame(sequence, PageId::StorageList, None);
    round.on_frame(100, storage(1), &view);
    let deletion = tap(
        round.on_frame(200, storage(2), &view).engine,
        ActionTag::StorageDelete,
    );
    round.control(
        210,
        EngineEvent::Delivery(deletion.attempt, DeliveryReport::DeliveryUnknown),
    );

    for (time, sequence, removable) in [
        (1100, 3, Some(false)),
        (1150, 3, Some(false)), // A repeated frame is not a second reading.
        (1220, 4, Some(true)),
        (1300, 5, Some(false)),
        (1400, 6, None),
        (1500, 7, Some(false)),
    ] {
        view.common.storage.removable[0] = removable;
        assert!(matches!(
            round.on_frame(time, storage(sequence), &view).engine,
            EngineStep::Wait(_)
        ));
    }
    assert!(matches!(
        round
            .on_frame(1600, FrameSnapshot::unknown(8, None), &view)
            .engine,
        EngineStep::Wait(_)
    ));
    assert!(matches!(
        round.on_frame(1700, storage(9), &view).engine,
        EngineStep::Wait(_)
    ));
    tap(
        round.on_frame(1800, storage(10), &view).engine,
        ActionTag::StorageContinue,
    );
}

fn storage_with_unwanted_slot() -> RoundObservation {
    let mut view = RoundObservation::default();
    view.common.storage.qualified = true;
    view.common.storage.cultivation_slot = 1;
    view.common.storage.removable = [Some(true), Some(true), Some(false)];
    view.common.storage.delete_points[0] = Some(LogicalPoint::new(427, 583));
    view
}

#[test]
fn storage_delete_has_a_bounded_fallback_for_an_unread_slot() {
    use sugar_core::{Engine, RunMode};

    for mode in [RunMode::Formal, RunMode::Debug] {
        let mut round = run(RoundConfig::default(), Vec::new());
        round.config.common.debug = mode == RunMode::Debug;
        round.engine = Engine::new(
            EngineConfig {
                mode,
                ..EngineConfig::default()
            },
            0,
        );
        let mut view = storage_with_unwanted_slot();
        let storage = |sequence| frame(sequence, PageId::StorageList, None);
        round.on_frame(100, storage(1), &view);
        let first = tap(
            round.on_frame(200, storage(2), &view).engine,
            ActionTag::StorageDelete,
        );
        round.control(
            210,
            EngineEvent::Delivery(first.attempt, DeliveryReport::DeliveryUnknown),
        );
        let second = tap(
            round.on_frame(3300, storage(3), &view).engine,
            ActionTag::StorageDelete,
        );
        assert_eq!(first.input, second.input);
        round.control(
            3310,
            EngineEvent::Delivery(second.attempt, DeliveryReport::TimedOut),
        );

        view.common.storage.removable[0] = None;
        assert!(matches!(
            round.on_frame(3900, storage(4), &view).engine,
            EngineStep::Wait(_)
        ));
        let fallback = round.on_frame(6400, storage(5), &view).engine;
        if mode == RunMode::Formal {
            tap(fallback, ActionTag::StorageContinue);
        } else {
            assert_eq!(
                fallback,
                EngineStep::HoldForUser(PauseReason::ActionNeedsUser)
            );
        }
    }
}

#[test]
fn paid_card_cancelled_at_shop_needs_a_later_named_receipt_to_credit() {
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    let target =
        GoalTarget::collection(GoalKind::Card, "环绕之光", vec!["环绕之光".into()], 1, true);
    let mut round = run(cfg, vec![target]);
    let mut view = RoundObservation::default();
    view.recipient.prior_page = Some(PageId::Shop);
    view.recipient.shop = Some(RecipientShop::Card {
        planned: Some("环绕之光".into()),
    });
    view.recipient.card_title = Some("环绕之光".into());
    view.recipient.paid_ready = Some(true);
    let recipient = |sequence| frame(sequence, PageId::CardRecipient, Some(2));
    round.on_frame(100, recipient(1), &view);
    let select = tap(
        round.on_frame(200, recipient(2), &view).engine,
        ActionTag::SelectCard,
    );
    sent(&mut round, 210, &select);
    view.recipient.selected = [Some(true), Some(false), Some(false)];
    let buy = tap(
        round.on_frame(1100, recipient(3), &view).engine,
        ActionTag::PaidRewardConfirm,
    );
    assert_eq!(buy.input, InputCommand::Tap(LogicalPoint::new(730, 669)));
    sent(&mut round, 1110, &buy);
    let expired_input = round.on_frame(4_200, recipient(4), &view);
    assert!(expired_input.grants.is_empty());
    assert_eq!(round.engine.pending_attempt(), None);
    for seq in [5, 6] {
        let cancelled = round.on_frame(4_300 + seq, frame(seq, PageId::Shop, None), &view);
        assert!(cancelled.grants.is_empty());
    }
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 1);
    assert_eq!(round.engine.pending_attempt(), None);
    assert_eq!(round.engine.active_receipt_count(), 1);

    view.recipient.readback.notice_name = Some("环绕之光".into());
    let notice = |seq| frame(seq, PageId::Notice, None);
    assert!(round.on_frame(4500, notice(7), &view).grants.is_empty());
    let confirmed = round.on_frame(4600, notice(8), &view);
    assert!(matches!(confirmed.engine, EngineStep::Collected(receipt) if
            receipt.action == ActionTag::PaidRewardConfirm
                && Some(receipt.transaction) == buy.transaction));
    assert_eq!(confirmed.grants, vec![Ok(true)]);
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 0);
    assert!(round.on_frame(4700, notice(9), &view).grants.is_empty());
}

#[test]
fn concurrent_same_name_purchases_require_attribution_and_round_restart_clears_old_results() {
    use sugar_core::ReceiptEvidence;
    let target =
        GoalTarget::collection(GoalKind::Card, "环绕之光", vec!["环绕之光".into()], 2, true);
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    let mut round = run(cfg.clone(), vec![target]);
    let initial = round.goals.clone();
    let mut view = RoundObservation::default();
    view.recipient.prior_page = Some(PageId::Shop);
    view.recipient.shop = Some(RecipientShop::Card {
        planned: Some("环绕之光".into()),
    });
    view.recipient.card_title = Some("环绕之光".into());
    view.recipient.paid_ready = Some(true);
    let buy = |round: &mut Round, view: &mut RoundObservation, at, seq| {
        let detail = |sequence| frame(sequence, PageId::CardRecipient, Some(2));
        view.recipient.selected = [None; 3];
        round.on_frame(at, detail(seq), view);
        let select = tap(
            round.on_frame(at + 100, detail(seq + 1), view).engine,
            ActionTag::SelectCard,
        );
        sent(round, at + 110, &select);
        view.recipient.selected = [Some(true), Some(false), Some(false)];
        let paid = tap(
            round.on_frame(at + 1000, detail(seq + 2), view).engine,
            ActionTag::PaidRewardConfirm,
        );
        round.control(
            at + 1010,
            EngineEvent::Delivery(paid.attempt, DeliveryReport::DeliveryUnknown),
        );
        ReceiptEvidence {
            transaction: paid.transaction.unwrap(),
            action: paid.action,
        }
    };
    let first = buy(&mut round, &mut view, 100, 1);
    for seq in 4..=5 {
        round.on_frame(
            1_200 + seq,
            frame(seq, PageId::Shop, None),
            &RoundObservation::default(),
        );
    }
    let second = buy(&mut round, &mut view, 2_000, 6);
    assert_ne!(first, second);
    view.recipient.readback.notice_name = Some("环绕之光".into());
    let notice = |seq| frame(seq, PageId::Notice, None);
    for seq in 9..=10 {
        let ambiguous = round.on_frame(3_500 + seq, notice(seq), &view);
        assert!(ambiguous.grants.is_empty());
    }
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 2);
    let verified = round.on_frame(4_000, notice(11).with_receipt(first), &view);
    assert_eq!(verified.engine, EngineStep::Collected(first));
    assert_eq!(verified.grants, [Ok(true)]);
    assert!(round.on_frame(4_100, notice(12), &view).grants.is_empty());
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 1);

    round.restart_with_config(4_200, EngineConfig::default(), cfg, initial);
    for seq in 13..=14 {
        let old = round.on_frame(4_300 + seq, notice(seq).with_receipt(second), &view);
        assert!(old.grants.is_empty());
    }
    assert_eq!(round.engine.active_receipt_count(), 0);
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 2);
}

#[test]
fn scoped_shop_refresh_returns_its_original_receipt() {
    let mut cfg = RoundConfig::default();
    cfg.routes.shop.enabled = true;
    cfg.routes.shop.neutral_target = true;
    let mut round = run(cfg, Vec::new());
    let mut shop = RoundObservation::default();
    shop.route.shop.items = [ShopItem {
        category: Some(ShelfCategory::Other),
        margin: Some(ShelfMargin::Available),
        ..Default::default()
    }; 5];
    shop.route.shop.refresh_available = Some(true);
    shop.route.shop.refresh_price = Some(RefreshPrice::Paid);
    shop.route.shop.credits = Some(1000);
    round.on_frame(100, frame(1, PageId::Shop, None), &shop);
    round.on_frame(200, frame(2, PageId::Shop, None), &shop);
    let open = tap(
        round
            .on_frame(1000, frame(3, PageId::Shop, None), &shop)
            .engine,
        ActionTag::Navigate,
    );
    sent(&mut round, 1020, &open);

    let mut modal = RoundObservation::default();
    let confirmation = |seq| frame(seq, PageId::Confirmation, Some(0));
    modal.common.modal.ocr_meaning = Some(sugar_core::rules_common::ModalMeaning::PaidShopRefresh);
    modal.common.modal.ocr_confirm = Some(LogicalPoint::new(852, 455));
    round.on_frame(1770, confirmation(4), &modal);
    let confirmed = tap(
        round.on_frame(1780, confirmation(5), &modal).engine,
        ActionTag::ShopRefreshConfirm,
    );
    sent(&mut round, 1790, &confirmed);
    round.on_frame(1900, frame(8, PageId::Shop, None), &shop);
    assert!(matches!(
        round
            .on_frame(2000, frame(9, PageId::Shop, None), &shop)
            .engine,
        EngineStep::Wait(_)
    ));
    assert!(round.routes.shop.payment_pending());
    shop.route.shop.credits = Some(950);
    assert!(matches!(
        round
            .on_frame(2100, frame(10, PageId::Shop, None), &shop)
            .engine,
        EngineStep::Wait(_)
    ));
    assert!(matches!(
        round
            .on_frame(2150, frame(10, PageId::Shop, None), &shop)
            .engine,
        EngineStep::Wait(WaitReason::StaleInput)
    ));
    assert!(
        matches!(round.on_frame(2200,frame(11,PageId::Shop,None),&shop).engine,
        EngineStep::Collected(receipt) if receipt.action==ActionTag::ShopRefreshConfirm && Some(receipt.transaction)==confirmed.transaction)
    );
    assert!(!round.routes.shop.payment_pending());
}

#[test]
fn dice_hourglass_never_passes_to_generic_confirmation() {
    let mut round = run(RoundConfig::default(), Vec::new());
    let mut evidence = RoundObservation::default();
    evidence.common.modal.hide_checked = Some(true);
    evidence.dice.stage = Some(DiceStage::InsufficientHourglass);
    evidence.dice.point = Some(LogicalPoint::new(421, 469));
    round.on_frame(100, frame(1, PageId::Confirmation, None), &evidence);
    let cancel = tap(
        round
            .on_frame(200, frame(2, PageId::Confirmation, None), &evidence)
            .engine,
        ActionTag::CrystalCancel,
    );
    assert_eq!(cancel.input, InputCommand::Tap(LogicalPoint::new(421, 469)));
    sent(&mut round, 210, &cancel);
    evidence.dice.stage = None;
    evidence.dice.point = None;
    for seq in 3..=6 {
        assert!(matches!(
            round
                .on_frame(
                    1000 + seq,
                    frame(seq, PageId::Confirmation, None),
                    &evidence
                )
                .engine,
            EngineStep::Wait(
                WaitReason::Confirming
                    | WaitReason::Idle
                    | WaitReason::AwaitingEvidence
                    | WaitReason::BlockedTransaction
                    | WaitReason::BackoffUntil(_)
            ) | EngineStep::HoldForUser(PauseReason::CrystalSpendGuard)
        ));
    }
}

#[test]
fn restarting_with_settings_cannot_clear_a_present_charge_dialog() {
    let mut round = run(RoundConfig::default(), Vec::new());
    let initial = round.goals.clone();
    let panel = |seq| frame(seq, PageId::Confirmation, Some(0));
    let mut evidence = RoundObservation {
        crystal_spend: Some(CrystalSpend::Cancel(LogicalPoint::new(448, 570))),
        ..RoundObservation::default()
    };
    round.on_frame(100, panel(1), &evidence);
    let cancel = tap(
        round.on_frame(200, panel(2), &evidence).engine,
        ActionTag::CrystalCancel,
    );
    round.control(
        220,
        EngineEvent::Delivery(cancel.attempt, DeliveryReport::NotSent),
    );

    round.restart_with_config(
        250,
        EngineConfig::default(),
        RoundConfig::default(),
        initial,
    );
    // The same fleeting dialog can lose its title OCR but still show the ordinary footer.
    evidence.crystal_spend = None;
    evidence.common.modal.ocr_confirm = Some(LogicalPoint::new(842, 570));
    for seq in 3..=5 {
        assert!(matches!(
            round
                .on_frame(1_000 * seq - 2_000, panel(seq), &evidence)
                .engine,
            EngineStep::Wait(_)
        ));
    }
    assert_eq!(
        round.on_frame(6_000, panel(6), &evidence).engine,
        EngineStep::HoldForUser(PauseReason::CrystalSpendGuard)
    );
}

#[test]
fn only_an_owned_free_card_skip_can_confirm_on_the_second_page() {
    for (source, report, expected_x) in [
        (None, DeliveryReport::Sent, 445),
        (Some(0), DeliveryReport::Sent, 852),
        (Some(1), DeliveryReport::DeliveryUnknown, 852),
        (Some(0), DeliveryReport::NotSent, 445),
        (Some(2), DeliveryReport::Sent, 445),
    ] {
        let mut round = run(RoundConfig::default(), Vec::new());
        let mut view = RoundObservation::default();
        if let Some(subtype) = source {
            round.on_frame(100, frame(1, PageId::CardRecipient, Some(subtype)), &view);
            let skip = tap(
                round
                    .on_frame(200, frame(2, PageId::CardRecipient, Some(subtype)), &view)
                    .engine,
                ActionTag::SkipReward,
            );
            round.control(210, EngineEvent::Delivery(skip.attempt, report));
        }
        view.common.modal.safe_cancel = Some(LogicalPoint::new(445, 455));
        view.common.modal.free_card_skip_confirm = Some(LogicalPoint::new(852, 455));
        round.on_frame(600, frame(3, PageId::Confirmation, None), &view);
        let decision = round.on_frame(750, frame(4, PageId::Confirmation, None), &view);
        let confirm = tap(decision.engine, ActionTag::DismissModal);
        assert_eq!(
            confirm.input,
            InputCommand::Tap(LogicalPoint::new(expected_x, 455))
        );
        assert!(confirm.transaction.is_none());
        assert!(decision.grants.is_empty());
    }
}

#[test]
fn crystal_evidence_preempts_even_a_matching_shop_confirmation_owner() {
    let mut round = run(RoundConfig::default(), Vec::new());
    let mut view = RoundObservation {
        crystal_spend: Some(CrystalSpend::ConfirmOnly),
        ..RoundObservation::default()
    };
    view.common.modal.hide_checked = Some(true);
    view.common.modal.ocr_non_crystal_verified = true;
    view.common.modal.ocr_confirm = Some(LogicalPoint::new(852, 455));
    view.route.shop.refresh_confirmation = Some(sugar_core::TransactionId(9));
    assert!(!matches!(
        round
            .on_frame(100, frame(1, PageId::Confirmation, None), &view)
            .engine,
        EngineStep::Act(_)
    ));
    assert!(matches!(
        round
            .on_frame(700, frame(2, PageId::Confirmation, None), &view)
            .engine,
        EngineStep::HoldForUser(PauseReason::CrystalSpendGuard) | EngineStep::Wait(_)
    ));
    assert!(matches!(
        round
            .on_frame(6200, frame(3, PageId::Confirmation, None), &view)
            .engine,
        EngineStep::HoldForUser(PauseReason::CrystalSpendGuard)
    ));
}

#[test]
fn desire_purchase_waits_for_a_named_page_59_receipt_and_shop_return() {
    use sugar_core::desire_shop::DesireShopStage;
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    cfg.recipient.desire_target = Some("自恋".into());
    let desired = GoalTarget::collection(GoalKind::Desire, "自恋", vec!["自恋".into()], 1, true);
    let mut round = run(cfg, vec![desired]);
    let mut view = RoundObservation::default();
    view.recipient.prior_page = Some(PageId::Shop);
    view.recipient.shop = Some(RecipientShop::Desire {
        planned: "自恋".into(),
    });
    view.recipient.desire_title = Some("自恋".into());
    view.recipient.paid_ready = Some(true);
    let card = |seq| frame(seq, PageId::CardRecipient, Some(2));
    round.on_frame(100, card(1), &view);
    let select = tap(
        round.on_frame(200, card(2), &view).engine,
        ActionTag::SelectCard,
    );
    sent(&mut round, 210, &select);
    view.recipient.selected = [Some(true), Some(false), Some(false)];
    let buy = tap(
        round.on_frame(1100, card(3), &view).engine,
        ActionTag::PaidRewardConfirm,
    );
    sent(&mut round, 1110, &buy);
    let released = round.on_frame(4_200, card(4), &view);
    assert!(released.grants.is_empty());
    assert_eq!(round.engine.pending_attempt(), None);
    assert_eq!(round.engine.active_receipt_count(), 1);
    view.desire_shop.stage = Some(DesireShopStage::Receipt);
    view.desire_shop.receipt_name = Some("自恋".into());
    view.desire_shop.close_ready = true;
    round.on_frame(4_300, frame(5, PageId::DesireReward, None), &view);
    let at_receipt = round.on_frame(4_400, frame(6, PageId::DesireReward, None), &view);
    assert!(
        matches!(at_receipt.engine,EngineStep::Collected(receipt) if receipt.action==ActionTag::PaidRewardConfirm)
    );
    assert!(at_receipt.grants.is_empty());
    let close = tap(
        round
            .on_frame(4_500, frame(7, PageId::DesireReward, None), &view)
            .engine,
        ActionTag::DesireReceiptClose,
    );
    sent(&mut round, 4_520, &close);
    round.on_frame(4_600, frame(8, PageId::Shop, None), &view);
    let claimed = round.on_frame(4_700, frame(9, PageId::Shop, None), &view);
    assert_eq!(claimed.grants, vec![Ok(true)]);
    assert_eq!(round.goals.item(GoalKind::Desire).unwrap().remaining(), 0);
}

#[test]
fn verified_meditation_modal_only_dispatches_the_owned_safety_action() {
    let mut cfg = RoundConfig::default();
    cfg.routes.safety.enabled = true;
    cfg.routes.safety.prefer_meditation = true;
    let mut round = run(cfg, Vec::new());
    let mut view = RoundObservation::default();
    view.route.safety.meditation_allowed = true;
    view.route.safety.shop_present = Some(false);
    round.on_frame(100, frame(1, PageId::Safety, None), &view);
    round.on_frame(200, frame(2, PageId::Safety, None), &view);
    let start = tap(
        round
            .on_frame(1100, frame(3, PageId::Safety, None), &view)
            .engine,
        ActionTag::SafetyMeditation,
    );
    sent(&mut round, 1110, &start);
    view.route.safety.meditation_dialog_verified = true;
    round.on_frame(1250, frame(4, PageId::NetworkDialog, Some(0)), &view);
    let confirm = tap(
        round
            .on_frame(1350, frame(5, PageId::NetworkDialog, Some(0)), &view)
            .engine,
        ActionTag::MeditationConfirm,
    );
    sent(&mut round, 1360, &confirm);
    round.on_frame(1500, frame(6, PageId::FlashList, Some(1)), &view);
    round.on_frame(1600, frame(7, PageId::FlashList, Some(1)), &view);
    assert!(!round.engine.owns_attempt(confirm.attempt));
}

#[test]
fn returning_from_meditation_keeps_the_current_safety_stage() {
    let mut cfg = RoundConfig::default();
    cfg.routes.safety.enabled = true;
    cfg.routes.safety.prefer_meditation = true;
    let mut round = run(cfg, Vec::new());
    let mut view = RoundObservation::default();
    view.route.safety.shop_present = Some(false);
    view.route.safety.meditation_allowed = true;
    view.route.safety.hp_at_or_below_half = Some(false);
    view.route.safety.rest_unavailable = Some(true);

    round.on_frame(100, frame(1, PageId::Safety, None), &view);
    round.on_frame(200, frame(2, PageId::Safety, None), &view);
    let start = tap(
        round
            .on_frame(1100, frame(3, PageId::Safety, None), &view)
            .engine,
        ActionTag::SafetyMeditation,
    );
    sent(&mut round, 1110, &start);
    view.route.safety.meditation_dialog_verified = true;
    round.on_frame(1250, frame(4, PageId::NetworkDialog, Some(0)), &view);
    let confirm = tap(
        round
            .on_frame(1350, frame(5, PageId::NetworkDialog, Some(0)), &view)
            .engine,
        ActionTag::MeditationConfirm,
    );
    sent(&mut round, 1360, &confirm);
    round.on_frame(1500, frame(6, PageId::FlashList, Some(1)), &view);
    round.on_frame(1600, frame(7, PageId::FlashList, Some(1)), &view);
    view.route.safety.shop_present = Some(true);
    round.on_frame(4500, frame(8, PageId::Safety, None), &view);
    let mut exit = false;
    for (sequence, at) in (9..15).zip((4600..6100).step_by(250)) {
        if let EngineStep::Act(intent) = round
            .on_frame(at, frame(sequence, PageId::Safety, None), &view)
            .engine
        {
            assert_eq!(intent.action, ActionTag::SafetySkip);
            exit = true;
            break;
        }
    }
    assert!(exit, "the same safety encounter should proceed to exit");
}

#[test]
fn preview_closure_retires_the_selection_only_and_keeps_meditation_pending() {
    use sugar_core::{ActionSpec, Completion, RuleDecision};
    for (page, tag, retires) in [
        (PageId::CopyList, ActionTag::PresetListSelect, true),
        (PageId::NetworkDialog, ActionTag::MeditationConfirm, false),
    ] {
        let mut round = run(RoundConfig::default(), Vec::new());
        let offer =
            ActionSpec::input(tag, [600, 350], Completion::Page(PageId::FlashList)).unwrap();
        round.engine.on_frame(100, frame(1, page, Some(0)), |_| {
            RuleDecision::Offer(offer.clone())
        });
        let original = tap(
            round
                .engine
                .on_frame(200, frame(2, page, Some(0)), |_| RuleDecision::Offer(offer)),
            tag,
        );
        sent(&mut round, 210, &original);
        let observation = RoundObservation::default();
        round.on_frame(300, frame(3, PageId::CardDetail, Some(2)), &observation);
        let close = tap(
            round
                .on_frame(400, frame(4, PageId::CardDetail, Some(2)), &observation)
                .engine,
            ActionTag::CloseCardDetail,
        );
        assert_eq!(round.engine.owns_attempt(original.attempt), !retires);
        sent(&mut round, 410, &close);
        round.on_frame(500, frame(5, PageId::FlashEffect, None), &observation);
        round.on_frame(600, frame(6, PageId::FlashEffect, None), &observation);
        assert!(!round.engine.owns_attempt(close.attempt));
        assert_eq!(round.engine.owns_attempt(original.attempt), !retires);
        if !retires {
            round.on_frame(700, frame(7, PageId::FlashList, Some(1)), &observation);
            round.on_frame(800, frame(8, PageId::FlashList, Some(1)), &observation);
            assert!(!round.engine.owns_attempt(original.attempt));
        }
    }
}

#[test]
fn verified_paid_cancel_rejects_the_same_offer_and_never_credits_it() {
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    let target =
        GoalTarget::collection(GoalKind::Card, "环绕之光", vec!["环绕之光".into()], 1, true);
    let mut round = run(cfg, vec![target]);
    let mut view = RoundObservation::default();
    view.recipient.card_title = Some("环绕之光".into());
    view.recipient.paid_ready = Some(true);
    view.recipient.prior_page = Some(PageId::Shop);
    view.recipient.shop = Some(RecipientShop::Card {
        planned: Some("环绕之光".into()),
    });
    let recipient = |seq| frame(seq, PageId::CardRecipient, Some(2));
    round.on_frame(100, recipient(1), &view);
    let select = tap(
        round.on_frame(200, recipient(2), &view).engine,
        ActionTag::SelectCard,
    );
    sent(&mut round, 210, &select);
    view.recipient.selected = [Some(true), Some(false), Some(false)];
    let purchase = tap(
        round.on_frame(1100, recipient(3), &view).engine,
        ActionTag::PaidRewardConfirm,
    );
    round.control(
        1110,
        EngineEvent::Delivery(purchase.attempt, DeliveryReport::DeliveryUnknown),
    );
    round.control(
        1150,
        EngineEvent::VerifiedCancel(purchase.transaction.unwrap()),
    );
    assert_eq!(round.engine.active_receipt_count(), 0);
    let mut rejected = false;
    for seq in [4, 5, 6] {
        let outcome = round.on_frame(3300 + seq, recipient(seq), &view);
        if let EngineStep::Act(action) = outcome.engine {
            assert_eq!(action.action, ActionTag::SkipReward);
            assert!(action.transaction.is_none());
            rejected = true;
            break;
        }
    }
    assert!(
        rejected,
        "manual cancellation should leave the current offer"
    );
    assert_eq!(round.goals.item(GoalKind::Card).unwrap().remaining(), 1);
}

#[test]
fn sent_free_reward_can_retry_and_then_leave_without_a_receipt() {
    let mut cfg = RoundConfig::default();
    cfg.recipient.enabled = true;
    let mut round = run(cfg, Vec::new());
    let mut view = RoundObservation::default();
    view.recipient.prior_page = Some(PageId::CardOffer);
    view.recipient.free_ready = Some(true);
    view.recipient.free_leave_ready = true;
    let card = |seq| frame(seq, PageId::CardRecipient, Some(1));
    round.on_frame(100, card(1), &view);
    let choose = tap(
        round.on_frame(200, card(2), &view).engine,
        ActionTag::SelectCard,
    );
    sent(&mut round, 210, &choose);
    view.recipient.selected = [Some(true), Some(false), Some(false)];
    let mut now = 1100;
    let mut seq = 3;
    for _ in 0..4 {
        let confirm = tap(
            round.on_frame(now, card(seq), &view).engine,
            ActionTag::FreeRewardConfirm,
        );
        sent(&mut round, now + 10, &confirm);
        now += 5100;
        seq += 1;
        assert!(round.on_frame(now, card(seq), &view).grants.is_empty());
        now += 100;
        seq += 1;
    }
    let retreat = round.on_frame(now, card(seq), &view);
    assert!(retreat.grants.is_empty());
    tap(retreat.engine, ActionTag::SkipReward);
}

#[test]
fn stale_shop_removal_request_does_not_block_a_usable_ordinary_modal() {
    use sugar_core::{PageVisit, RuleContext, RuleDecision};
    let mut cfg = RoundConfig::default();
    cfg.routes.shop.enabled = true;
    cfg.routes.shop.removal_allowed = true;
    let mut round = run(cfg, Vec::new());
    let mut observed = RoundObservation::default();
    observed.common.modal.hide_checked = Some(true);
    let shop = RuleContext {
        frame: frame(1, PageId::Shop, None),
        visit: PageVisit(1),
        now_ms: 100,
        has_suspended: false,
    };
    assert!(matches!(
        round
            .routes
            .shop
            .decide(&shop, &round.config.routes.shop, &observed.route.shop),
        RuleDecision::Offer(_)
    ));
    assert!(round.routes.shop.removal_requested());
    round.on_frame(200, frame(2, PageId::Confirmation, Some(0)), &observed);
    let confirm = tap(
        round
            .on_frame(300, frame(3, PageId::Confirmation, Some(0)), &observed)
            .engine,
        ActionTag::DismissModal,
    );
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(843, 454))
    );
}

#[test]
fn a_recognized_removal_modal_still_requires_an_owner() {
    use sugar_core::reward_flow::RemovalModal;

    let mut round = run(RoundConfig::default(), Vec::new());
    let mut view = RoundObservation::default();
    view.common.modal.hide_checked = Some(true);
    view.common.modal.safe_cancel = Some(LogicalPoint::new(435, 454));
    view.common.modal.ocr_meaning = Some(sugar_core::rules_common::ModalMeaning::Removal);
    view.cards.readback.removal_modal = Some(RemovalModal::Partial);
    round.on_frame(100, frame(1, PageId::Confirmation, Some(0)), &view);
    let cancel = tap(
        round
            .on_frame(200, frame(2, PageId::Confirmation, Some(0)), &view)
            .engine,
        ActionTag::DismissModal,
    );
    assert_eq!(cancel.input, InputCommand::Tap(LogicalPoint::new(435, 454)));
}

#[test]
fn missed_shop_removal_entry_does_not_block_free_refresh() {
    let mut cfg = RoundConfig::default();
    cfg.routes.shop.enabled = true;
    cfg.routes.shop.neutral_target = true;
    cfg.routes.shop.removal_allowed = true;
    let mut round = run(cfg, Vec::new());
    let mut view = RoundObservation::default();
    view.route.shop.items = [ShopItem {
        category: Some(ShelfCategory::Other),
        margin: Some(ShelfMargin::Available),
        ..Default::default()
    }; 5];
    view.route.shop.refresh_available = Some(true);
    view.route.shop.refresh_price = Some(RefreshPrice::Free);
    round.on_frame(100, frame(1, PageId::Shop, None), &view);
    round.on_frame(200, frame(2, PageId::Shop, None), &view);
    for (sequence, time) in [(3, 1_000), (4, 6_000)] {
        let removal = tap(
            round
                .on_frame(time, frame(sequence, PageId::Shop, None), &view)
                .engine,
            ActionTag::Navigate,
        );
        assert_eq!(
            removal.input,
            InputCommand::Tap(LogicalPoint::new(890, 221))
        );
        assert!(round.routes.shop.removal_requested());
        sent(&mut round, time + 20, &removal);
    }
    let refresh = tap(
        round
            .on_frame(11_000, frame(5, PageId::Shop, None), &view)
            .engine,
        ActionTag::Navigate,
    );
    assert_eq!(
        refresh.input,
        InputCommand::Tap(LogicalPoint::new(150, 674))
    );
    sent(&mut round, 11_020, &refresh);
    view.common.modal.ocr_non_crystal_verified = true;
    view.common.modal.ocr_confirm = Some(LogicalPoint::new(852, 455));
    round.on_frame(11_750, frame(6, PageId::Confirmation, None), &view);
    let confirm = tap(
        round
            .on_frame(12_000, frame(7, PageId::Confirmation, None), &view)
            .engine,
        ActionTag::DismissModal,
    );
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(852, 455))
    );
    assert!(confirm.transaction.is_none());
}

#[test]
fn typed_s4_paid_receipt_requires_matching_composition_and_shop_return() {
    use sugar_core::season_s4::{DesireCard, DesireKind, DesireStage, DesireTarget};
    use sugar_core::seasons::Season;

    let name = "自恋";
    for matching in [false, true] {
        let mut cfg = RoundConfig::default();
        cfg.recipient.enabled = true;
        cfg.season.season = Season::S4;
        cfg.season.farming = true;
        cfg.season.s4.target = DesireTarget::Composition {
            name: name.into(),
            attributes: vec![DesireKind::Survival, DesireKind::Explore],
            base_first: true,
        };
        let desired = GoalTarget::collection(GoalKind::Desire, name, vec![name.into()], 1, true);
        let mut round = run(cfg, vec![desired]);
        let mut view = RoundObservation::default();
        view.recipient.prior_page = Some(PageId::Shop);
        view.recipient.shop = Some(RecipientShop::Desire {
            planned: name.into(),
        });
        view.recipient.desire_title = Some(name.into());
        view.recipient.paid_ready = Some(true);
        let recipient = |seq| frame(seq, PageId::CardRecipient, Some(2));
        round.on_frame(100, recipient(1), &view);
        let select = tap(
            round.on_frame(200, recipient(2), &view).engine,
            ActionTag::SelectCard,
        );
        sent(&mut round, 210, &select);
        view.recipient.selected = [Some(true), Some(false), Some(false)];
        let buy = tap(
            round.on_frame(1100, recipient(3), &view).engine,
            ActionTag::PaidRewardConfirm,
        );
        sent(&mut round, 1110, &buy);

        let mut receipt = RoundObservation::default();
        receipt.season.s4.foreground_verified = true;
        receipt.season.s4.stage = Some(DesireStage::Receipt);
        receipt.season.s4.close_ready = true;
        receipt.season.s4.receipt = Some(DesireCard {
            name: Some(name.into()),
            kind: Some(DesireKind::Survival),
            level: Some(2),
            attributes: vec![
                DesireKind::Survival,
                if matching {
                    DesireKind::Explore
                } else {
                    DesireKind::Survival
                },
            ],
            ..DesireCard::default()
        });
        // The M1 reader can classify a receipt as a generic notice.
        let raw_receipt = |seq| frame(seq, PageId::Notice, None);
        round.on_frame(1200, raw_receipt(4), &receipt);
        let intermediate = round.on_frame(1300, raw_receipt(5), &receipt);
        assert!(matches!(intermediate.engine, EngineStep::Collected(token)
                   if Some(token.transaction) == buy.transaction));
        assert!(intermediate.grants.is_empty());
        let close = tap(
            round.on_frame(1450, raw_receipt(6), &receipt).engine,
            ActionTag::DesireReceiptClose,
        );
        sent(&mut round, 1470, &close);
        let shop = RoundObservation::default();
        let first = round.on_frame(1500, frame(7, PageId::Shop, None), &shop);
        assert!(first.grants.is_empty());
        let collected = round.on_frame(1600, frame(8, PageId::Shop, None), &shop);
        assert_eq!(collected.grants.len(), usize::from(matching));
        assert_eq!(
            round.goals.item(GoalKind::Desire).unwrap().remaining(),
            u32::from(!matching)
        );
    }
}
