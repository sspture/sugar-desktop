use sugar_core::{
    ActionIntent, ActionTag, CrystalSpend, DeliveryReport, EngineConfig, EngineEvent, EngineStep,
    EventQuotas, FrameSnapshot, GoalActor, GoalConfig, GoalKind, GoalLedger, GoalSection,
    GoalTarget, InputCommand, LogicalPoint, PageId,
    codex_entry::{CodexDetails, CodexMap, CodexTarget, StorageClass},
    modal::{ModalCause, ModalKind},
    reward_cards::{DeckCard, DeckCardId, DeckEvidence, RemovalRequest, RemovalSource},
    reward_flow::RemovalModal,
    reward_handlers::RecipientTarget,
    round::{DecisionDomain, Round, RoundConfig, RoundObservation},
    route_shop::{RefreshPrice, ShelfCategory, ShelfMargin, ShopItem},
};

fn round(config: RoundConfig) -> Round {
    let targets = if config.routes.shop.neutral_target {
        vec![GoalTarget::collection(
            GoalKind::Card,
            "商店卡牌目标",
            vec!["拦截".into()],
            1,
            true,
        )]
    } else {
        Vec::new()
    };
    Round::new(
        EngineConfig::default(),
        config,
        GoalLedger::new(GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            quotas: EventQuotas { remove: 2, copy: 1 },
            targets,
        }),
        0,
    )
}

fn tap(step: EngineStep, tag: ActionTag) -> ActionIntent {
    let EngineStep::Act(intent) = step else {
        panic!("expected {tag:?}, got {step:?}");
    };
    assert_eq!(intent.action, tag);
    intent
}

fn first_action(
    round: &mut Round,
    page: PageId,
    view: &RoundObservation,
    tag: ActionTag,
) -> (u64, u64, ActionIntent) {
    first_action_after(round, page, view, tag, 0, 0)
}

fn first_action_after(
    round: &mut Round,
    page: PageId,
    view: &RoundObservation,
    tag: ActionTag,
    previous_at: u64,
    previous_seq: u64,
) -> (u64, u64, ActionIntent) {
    for (index, offset) in (100..=1600).step_by(150).enumerate() {
        let now = previous_at + offset;
        let seq = previous_seq + index as u64 + 1;
        let step = round.on_frame(now, FrameSnapshot::known(seq, page), view);
        if matches!(step.engine, EngineStep::Act(_)) {
            return (now, seq, tap(step.engine, tag));
        }
    }
    panic!("{page:?} did not offer {tag:?}");
}

fn shop(price: RefreshPrice) -> RoundObservation {
    let mut view = RoundObservation::default();
    view.route.shop.items = [ShopItem {
        category: Some(ShelfCategory::Other),
        margin: Some(ShelfMargin::Available),
        ..Default::default()
    }; 5];
    view.route.shop.refresh_available = Some(true);
    view.route.shop.refresh_price = Some(price);
    view.route.shop.credits = Some(476);
    view
}

fn shop_config() -> RoundConfig {
    let mut config = RoundConfig::default();
    config.routes.shop.enabled = true;
    config.routes.shop.neutral_target = true;
    config.routes.shop.refresh_minimum = Some(350);
    config
}

fn deliver(round: &mut Round, now: u64, attempt: &ActionIntent) {
    round.control(
        now,
        EngineEvent::Delivery(attempt.attempt, DeliveryReport::Sent),
    );
}

#[test]
fn replacing_a_mismatched_codex_confirms_the_slot_dialog_without_ocr() {
    let mut config = RoundConfig::default();
    config.codex.zero_chapter = true;
    config.codex.target = CodexTarget::Map(8);
    config.codex.maps = vec![
        CodexMap {
            name: String::new(),
            fixed_element: None
        };
        8
    ];
    let mut round = round(config);
    let mut slot = RoundObservation::default();
    slot.codex.selected_slot = Some(1);
    slot.codex.slot_empty = Some(false);
    slot.codex.slot_enter_ready = Some(true);
    slot.codex.slot_details = CodexDetails {
        map: Some(7),
        element: Some(0),
    };
    let (now, seq, trigger) = first_action(
        &mut round,
        PageId::CodexSlot,
        &slot,
        ActionTag::CodexReplace,
    );
    assert_eq!(
        trigger.input,
        InputCommand::Tap(LogicalPoint::new(1238, 109))
    );
    deliver(&mut round, now + 10, &trigger);
    let blank = RoundObservation::default();
    round.on_frame(
        now + 650,
        FrameSnapshot {
            subtype: Some(0),
            ..FrameSnapshot::known(seq + 1, PageId::NetworkDialog)
        },
        &blank,
    );
    let step = round.on_frame(
        now + 800,
        FrameSnapshot {
            subtype: Some(0),
            ..FrameSnapshot::known(seq + 2, PageId::NetworkDialog)
        },
        &blank,
    );
    assert_eq!(
        tap(step.engine, ActionTag::DismissModal).input,
        InputCommand::Tap(LogicalPoint::new(843, 483))
    );
    assert!(step.modal_decision.unwrap().reason.contains("法典重新合成"));
    assert!(round.can_skip_confirmation_ocr(now + 850));
}

#[test]
fn storage_disassembly_confirms_only_a_delivered_delete_from_the_storage_list() {
    let mut storage = RoundObservation::default();
    storage.common.storage.cultivation_slot = 1;
    storage.common.storage.removable = [Some(true), Some(true), Some(false)];
    let delete = LogicalPoint::new(427, 583);
    storage.common.storage.delete_points = [Some(delete), Some(LogicalPoint::new(834, 583)), None];
    for report in [
        DeliveryReport::Sent,
        DeliveryReport::NotSent,
        DeliveryReport::DeliveryUnknown,
        DeliveryReport::TimedOut,
    ] {
        let mut round = round(RoundConfig::default());
        round.entry.begin_new_run(0);
        let (now, seq, trigger) = first_action(
            &mut round,
            PageId::StorageList,
            &storage,
            ActionTag::StorageDelete,
        );
        assert_eq!(trigger.input, InputCommand::Tap(delete));
        round.control(now + 10, EngineEvent::Delivery(trigger.attempt, report));
        let blank = RoundObservation::default();
        for (time, sequence) in [(now + 650, seq + 1), (now + 800, seq + 2)] {
            let step = round.on_frame(
                time,
                FrameSnapshot {
                    subtype: Some(0),
                    ..FrameSnapshot::known(sequence, PageId::NetworkDialog)
                },
                &blank,
            );
            if sequence == seq + 2 {
                let (point, kind) = if report == DeliveryReport::Sent {
                    (
                        LogicalPoint::new(843, 483),
                        ModalKind::Direct(ModalCause::StorageDisassembly),
                    )
                } else {
                    (LogicalPoint::new(435, 483), ModalKind::Unknown)
                };
                assert_eq!(
                    tap(step.engine, ActionTag::DismissModal).input,
                    InputCommand::Tap(point)
                );
                assert_eq!(step.modal_decision.unwrap().kind, kind);
            }
        }
    }
}

#[test]
fn e06_old_storage_confirmation_has_no_authority_after_a_restart_or_reopen() {
    let mut storage = RoundObservation::default();
    storage.common.storage.cultivation_slot = 1;
    storage.common.storage.removable = [Some(true); 3];
    storage.common.storage.delete_points[0] = Some(LogicalPoint::new(427, 583));
    for interruption in ["restart", "reopen", "cold", "pause"] {
        let mut run = round(RoundConfig::default());
        let initial = run.goals.clone();
        if interruption != "cold" {
            run.entry.begin_new_run(0);
            let (now, _, delete) = first_action(
                &mut run,
                PageId::StorageList,
                &storage,
                ActionTag::StorageDelete,
            );
            deliver(&mut run, now + 1, &delete);
            match interruption {
                "restart" => run.restart(now + 2, &initial),
                "reopen" => run.prepare_reopen_on_route(),
                _ => {
                    run.control(now + 2, EngineEvent::Pause);
                    run.control(now + 3, EngineEvent::Resume);
                }
            }
        }
        let mut acted = false;
        for seq in 10..16 {
            let step = run.on_frame(
                seq * 150,
                FrameSnapshot::known(seq, PageId::Confirmation),
                &RoundObservation::default(),
            );
            if let EngineStep::Act(action) = step.engine {
                assert_eq!(action.action, ActionTag::DismissModal);
                assert_eq!(
                    action.input,
                    InputCommand::Tap(LogicalPoint::new(435, 454)),
                    "{interruption}"
                );
                acted = true;
                break;
            }
        }
        assert!(acted, "{interruption}");
    }
}

fn modal_after_sent(
    round: &mut Round,
    now: u64,
    seq: u64,
    source: &ActionIntent,
) -> sugar_core::round::RoundStep {
    deliver(round, now + 10, source);
    let dialog = |sequence| FrameSnapshot {
        subtype: Some(0),
        ..FrameSnapshot::known(sequence, PageId::NetworkDialog)
    };
    let blank = RoundObservation::default();
    round.on_frame(now + 650, dialog(seq + 1), &blank);
    round.on_frame(now + 820, dialog(seq + 2), &blank)
}

#[test]
fn pending_clinic_request_only_blocks_unowned_popups_not_the_treatment_room() {
    use sugar_core::{
        round::DecisionDomain,
        rules_common::{ClinicMode, StorageDisposition},
    };
    let mut config = RoundConfig::default();
    config.common.clinic = ClinicMode::Gold;
    let mut run = round(config);
    run.entry.begin_new_run(0);
    run.common
        .restore_storage_disposition(StorageDisposition::Discard);
    let mut view = RoundObservation::default();
    let (now, seq, treat) = first_action(
        &mut run,
        PageId::CollapseNotice,
        &view,
        ActionTag::CollapseTreat,
    );
    deliver(&mut run, now + 10, &treat);
    view.common.clinic.patient_present = Some(true);
    view.common.clinic.patient_focused = Some(false);
    let room = |n: u64| FrameSnapshot::known(seq + n, PageId::Waypoint50);
    run.on_frame(now + 750, room(1), &view);
    let select = run.on_frame(now + 950, room(2), &view);
    assert_eq!(select.domain, DecisionDomain::Common);
    let select = tap(select.engine, ActionTag::ClinicSelectPatient);
    deliver(&mut run, now + 960, &select);
    view.common.clinic.patient_focused = Some(true);
    let open = run.on_frame(now + 1700, room(3), &view);
    assert_eq!(open.domain, DecisionDomain::Common);
    let open = tap(open.engine, ActionTag::ClinicOpen);
    let blocked = modal_after_sent(&mut run, now + 1700, seq + 3, &open);
    assert_eq!(
        blocked.modal_decision.unwrap().kind,
        ModalKind::BusinessBlocked
    );
    let cancel = tap(blocked.engine, ActionTag::DismissModal);
    assert!(matches!(cancel.input, InputCommand::Tap(LogicalPoint([x, _])) if x < 640));
}

#[test]
fn storage_continue_and_memory_replacement_confirm_without_ocr() {
    let mut storage = RoundObservation::default();
    storage.common.storage.removable = [Some(false); 3];
    let mut run = round(RoundConfig::default());
    let (now, seq, action) = first_action(
        &mut run,
        PageId::StorageList,
        &storage,
        ActionTag::StorageContinue,
    );
    let modal = modal_after_sent(&mut run, now, seq, &action);
    assert_eq!(
        tap(modal.engine, ActionTag::DismissModal).input,
        InputCommand::Tap(LogicalPoint::new(843, 483))
    );
    assert_eq!(
        modal.modal_decision.unwrap().kind,
        ModalKind::Direct(ModalCause::StorageContinue)
    );

    let mut config = RoundConfig::default();
    config.power.memory_enabled = true;
    let mut run = round(config);
    let mut view = RoundObservation::default();
    view.power.cards_ready = Some(true);
    view.power.confirmation_ready = Some(true);
    view.power.candidates[1].recommended = Some(true);
    let (now, seq, select) = first_action(
        &mut run,
        PageId::MemoryReplacement,
        &view,
        ActionTag::SelectCard,
    );
    deliver(&mut run, now + 10, &select);
    view.power.selected_center = Some(640);
    let at = now + 1100;
    let confirm = tap(
        run.on_frame(
            at,
            FrameSnapshot::known(seq + 1, PageId::MemoryReplacement),
            &view,
        )
        .engine,
        ActionTag::MemoryConfirm,
    );
    let modal = modal_after_sent(&mut run, at, seq + 1, &confirm);
    assert_eq!(
        tap(modal.engine, ActionTag::DismissModal).input,
        InputCommand::Tap(LogicalPoint::new(843, 483))
    );
    assert_eq!(
        modal.modal_decision.unwrap().kind,
        ModalKind::Direct(ModalCause::RewardConfirm)
    );
}

#[test]
fn ordinary_and_god_codex_claims_follow_different_modal_paths() {
    for god in [false, true] {
        let mut run = round(RoundConfig::default());
        let mut view = RoundObservation::default();
        for slot in &mut view.codex.candidates {
            slot.storage = if god {
                StorageClass::GodNoStorage
            } else {
                StorageClass::Ordinary
            };
        }
        let (now, seq, select) = if god {
            (1..=50)
                .find_map(|seq| {
                    let now = seq * 250;
                    let step =
                        run.on_frame(now, FrameSnapshot::known(seq, PageId::CodexReward), &view);
                    matches!(step.engine, EngineStep::Act(_))
                        .then(|| (now, seq, tap(step.engine, ActionTag::CodexRewardSelect)))
                })
                .expect("free no-storage reward uses the existing late fallback")
        } else {
            first_action(
                &mut run,
                PageId::CodexReward,
                &view,
                ActionTag::CodexRewardSelect,
            )
        };
        deliver(&mut run, now + 10, &select);
        view.codex
            .candidates
            .iter_mut()
            .for_each(|slot| slot.highlighted = Some(true));
        let at = now + 1250;
        let claim = tap(
            run.on_frame(
                at,
                FrameSnapshot::known(seq + 1, PageId::CodexReward),
                &view,
            )
            .engine,
            ActionTag::CodexFreeClaim,
        );
        let mut modal = modal_after_sent(&mut run, at, seq + 1, &claim);
        if god && matches!(modal.engine, EngineStep::Collected(_)) {
            modal = run.on_frame(
                at + 1100,
                FrameSnapshot {
                    subtype: Some(0),
                    ..FrameSnapshot::known(seq + 4, PageId::NetworkDialog)
                },
                &RoundObservation::default(),
            );
        }
        let tag = if god {
            ActionTag::CodexGodConfirm
        } else {
            ActionTag::DismissModal
        };
        assert_eq!(
            tap(modal.engine, tag).input,
            InputCommand::Tap(LogicalPoint::new(843, 483))
        );
        assert_eq!(
            modal.modal_decision.unwrap().reason.contains("神之介入"),
            god
        );
    }
}

#[test]
fn equipment_recipient_confirms_the_followup_without_ocr() {
    for paid in [false, true] {
        let mut config = RoundConfig::default();
        config.recipient.enabled = true;
        let mut run = round(config);
        let mut view = RoundObservation::default();
        view.recipient.gear_target = Some(RecipientTarget::gear(GoalActor::Top, Vec::new(), None));
        view.recipient.paid_ready = Some(true);
        view.recipient.free_ready = Some(true);
        let recipient = |seq| FrameSnapshot {
            subtype: Some(u16::from(paid)),
            ..FrameSnapshot::known(seq, PageId::EquipmentRecipient)
        };
        run.on_frame(100, recipient(1), &view);
        let select = tap(
            run.on_frame(270, recipient(2), &view).engine,
            ActionTag::SelectCard,
        );
        deliver(&mut run, 280, &select);
        view.recipient.selected[0] = Some(true);
        let confirm_tag = if paid {
            ActionTag::PaidRewardConfirm
        } else {
            ActionTag::FreeRewardConfirm
        };
        let confirm = tap(run.on_frame(1200, recipient(3), &view).engine, confirm_tag);
        let modal = modal_after_sent(&mut run, 1200, 3, &confirm);
        assert!(modal.grants.is_empty());
        assert_eq!(
            tap(modal.engine, ActionTag::DismissModal).input,
            InputCommand::Tap(LogicalPoint::new(843, 483))
        );
        assert_eq!(
            modal.modal_decision.unwrap().kind,
            ModalKind::Direct(ModalCause::RewardConfirm)
        );
    }
}

#[test]
fn flash_warning_in_network_layout_denies_the_selected_slot() {
    let mut config = RoundConfig::default();
    config.cards.enabled = true;
    let mut run = round(config);
    let mut choices = RoundObservation::default();
    choices.cards.flash_visible = [Some(true); 3];
    choices.cards.recommendations[..3].copy_from_slice(&[Some(true), Some(true), Some(false)]);
    let (now, seq, pick) = first_action(
        &mut run,
        PageId::FlashEffect,
        &choices,
        ActionTag::FlashEffectChoose,
    );
    assert_eq!(pick.input, InputCommand::Tap(LogicalPoint::new(323, 333)));
    deliver(&mut run, now + 10, &pick);
    let mut warning = RoundObservation::default();
    warning.cards.flash_unique_warning = true;
    let dialog = |seq| FrameSnapshot {
        subtype: Some(1),
        ..FrameSnapshot::known(seq, PageId::NetworkDialog)
    };
    run.on_frame(now + 650, dialog(seq + 1), &warning);
    let rejected = run.on_frame(now + 820, dialog(seq + 2), &warning);
    assert_eq!(
        rejected.modal_decision.unwrap().kind,
        ModalKind::BusinessBlocked
    );
    let cancel = tap(rejected.engine, ActionTag::DismissModal);
    assert_eq!(cancel.input, InputCommand::Tap(LogicalPoint::new(435, 496)));
    deliver(&mut run, now + 830, &cancel);
    run.on_frame(
        now + 1450,
        FrameSnapshot::known(seq + 3, PageId::FlashEffect),
        &choices,
    );
    let next = tap(
        run.on_frame(
            now + 1630,
            FrameSnapshot::known(seq + 4, PageId::FlashEffect),
            &choices,
        )
        .engine,
        ActionTag::FlashEffectChoose,
    );
    assert_eq!(next.input, InputCommand::Tap(LogicalPoint::new(646, 333)));
}

fn submit_one_removal(required: u8) -> (Round, u64, u64) {
    let mut config = RoundConfig::default();
    config.cards.enabled = true;
    let mut run = round(config);
    let (now, seq) = select_and_submit(&mut run, required, 0, 0);
    (run, now, seq)
}

fn select_and_submit(run: &mut Round, required: u8, base: u64, first_seq: u64) -> (u64, u64) {
    let mut view = RoundObservation::default();
    view.cards.removal_request = Some(RemovalRequest {
        source: if required == 1 {
            RemovalSource::Shop
        } else {
            RemovalSource::Event
        },
        required: Some(required),
    });
    view.cards.confirm_ready = Some(true);
    view.cards.deck = Some(DeckEvidence {
        bottom: true,
        loaded: Some(true),
        removal_required: Some(required),
        removal_selected: Some(0),
        presets: vec![DeckCard {
            id: DeckCardId {
                row: 0,
                column: 0,
                preset: true,
            },
            pin: LogicalPoint::new(250, 220),
            selected: Some(false),
            title: Some("测试卡".into()),
        }],
        ..Default::default()
    });
    let removals = (1..=12).find_map(|i| {
        let seq = first_seq + i;
        let at = base + i * 300;
        if let EngineStep::Act(intent) = run
            .on_frame(at, FrameSnapshot::known(seq, PageId::Removal), &view)
            .engine
        {
            Some((at, seq, intent))
        } else {
            None
        }
    });
    let (start, mut seq, select) = removals.expect("select one preset for removal");
    assert_eq!(select.action, ActionTag::SelectCard);
    deliver(run, start + 10, &select);
    let deck = view.cards.deck.as_mut().unwrap();
    deck.presets[0].selected = Some(true);
    deck.removal_selected = Some(1);
    let (now, remove) = (1..=12)
        .find_map(|index| {
            seq += 1;
            let at = start + index * 300;
            if let EngineStep::Act(intent) = run
                .on_frame(at, FrameSnapshot::known(seq, PageId::Removal), &view)
                .engine
            {
                Some((at, intent))
            } else {
                None
            }
        })
        .expect("submit one selected card");
    assert_eq!(remove.action, ActionTag::RemovalConfirm);
    deliver(run, now + 10, &remove);
    (now, seq)
}

fn return_to_shop(run: &mut Round, now: u64, seq: u64) {
    let view = RoundObservation::default();
    for i in 1..=2 {
        let at = now + i * 200;
        let step = run.on_frame(at, FrameSnapshot::known(seq + i, PageId::Shop), &view);
        if let EngineStep::Act(action) = step.engine {
            assert_ne!(action.action, ActionTag::RemovalConfirm);
            deliver(run, at + 10, &action);
        }
    }
    assert_eq!(run.engine.current_page(), Some(PageId::Shop));
}

fn ordinary_notice_closes(run: &mut Round, now: u64, seq: u64, page: PageId) {
    let view = RoundObservation::default();
    for i in 1..=6 {
        let step = run.on_frame(now + i * 200, FrameSnapshot::known(seq + i, page), &view);
        assert!(step.grants.is_empty());
        assert!(step.modal_decision.is_none());
        if let EngineStep::Act(action) = step.engine {
            assert_eq!(step.domain, DecisionDomain::Notice);
            assert_eq!(action.action, ActionTag::CloseNotice);
            assert_eq!(step.notice_reason, Some("关闭通知 · 普通提示"));
            deliver(run, now + i * 200 + 10, &action);
            return;
        }
    }
    panic!("old removal still owns an unrelated {page:?}");
}

#[test]
fn removal_return_to_shop_does_not_delay_an_unrelated_notice() {
    let (mut run, now, seq) = submit_one_removal(1);
    return_to_shop(&mut run, now, seq);
    ordinary_notice_closes(&mut run, now + 500, seq + 2, PageId::Notice);
    assert!(!run.rewards.cards.removal_in_progress());
    assert_eq!(run.goals.quota_remaining().remove, 2);
}

fn timeout_first_removal_notice(run: &mut Round, now: u64, seq: u64) {
    for i in 1..=17 {
        let at = now + i * 200;
        let step = run.on_frame(
            at,
            FrameSnapshot::known(seq + i, PageId::Notice),
            &RoundObservation::default(),
        );
        assert!(step.grants.is_empty());
        if i == 17 {
            assert_eq!(step.notice_reason, Some("关闭通知 · 回执复核已超时"));
            let close = tap(step.engine, ActionTag::CloseNotice);
            deliver(run, at + 10, &close);
        } else {
            assert!(
                matches!(step.engine, EngineStep::Wait(_)),
                "{i} {:?}",
                step.engine
            );
        }
    }
}

#[test]
fn removal_direct_notice_timeout_does_not_hold_the_next_prompt() {
    let (mut run, now, seq) = submit_one_removal(1);
    timeout_first_removal_notice(&mut run, now, seq);
    ordinary_notice_closes(&mut run, now + 3500, seq + 17, PageId::ItemReceipt);
    assert_eq!(run.goals.quota_remaining().remove, 2);
}

#[test]
fn removal_late_receipt_counts_once_after_shop_or_first_notice_timeout() {
    for shop_first in [true, false] {
        let (mut run, now, mut seq) = submit_one_removal(1);
        if shop_first {
            return_to_shop(&mut run, now, seq);
            seq += 2;
        } else {
            timeout_first_removal_notice(&mut run, now, seq);
            seq += 17;
        }
        let mut view = RoundObservation::default();
        let mut grants = 0;
        for i in 1..=6 {
            view.cards.readback.removal_count = Some(if i < 3 { 2 } else { 1 });
            let step = run.on_frame(
                now + 4000 + i * 200,
                FrameSnapshot::known(seq + i, PageId::Notice),
                &view,
            );
            if i < 3 {
                assert_eq!(run.goals.quota_remaining().remove, 2);
            }
            grants += step.grants.len();
        }
        assert_eq!(grants, 1, "shop_first={shop_first}");
        assert_eq!(run.goals.quota_remaining().remove, 1);
    }
}

#[test]
fn removal_new_list_owns_its_completion_banner_and_old_receipt_expires() {
    for new_list in [false, true] {
        let (mut run, now, seq) = submit_one_removal(1);
        return_to_shop(&mut run, now, seq);
        let (at, seq) = if new_list {
            select_and_submit(&mut run, 1, now + 500, seq + 2)
        } else {
            (now + 11_000, seq + 2)
        };
        let mut view = RoundObservation::default();
        // The CN footer glyph confirms completion without a printed count.
        view.cards.readback.removal_complete = true;
        let mut grants = 0;
        for i in 1..=4 {
            grants += run
                .on_frame(
                    at + i * 200,
                    FrameSnapshot::known(seq + i, PageId::Notice),
                    &view,
                )
                .grants
                .len();
        }
        assert_eq!(grants, usize::from(new_list));
        assert_eq!(
            run.goals.quota_remaining().remove,
            if new_list { 1 } else { 2 }
        );
        assert!(
            !run.engine
                .active_receipts()
                .any(|r| r.action == ActionTag::RemovalConfirm)
        );
    }
}

#[test]
fn partial_removal_in_network_layout_requires_and_credits_one_actual_receipt() {
    let (mut run, now, seq) = submit_one_removal(2);

    let mut partial = RoundObservation::default();
    partial.cards.readback.removal_modal = Some(RemovalModal::Partial);
    let dialog = |seq| FrameSnapshot {
        subtype: Some(2),
        ..FrameSnapshot::known(seq, PageId::NetworkDialog)
    };
    run.on_frame(now + 640, dialog(seq + 1), &partial);
    let mut step = run.on_frame(now + 820, dialog(seq + 2), &partial).engine;
    let (mut now, mut seq) = (now + 820, seq + 2);
    if matches!(step, EngineStep::Collected(_)) {
        now += 250;
        seq += 1;
        step = run.on_frame(now, dialog(seq), &partial).engine;
    }
    let confirm = tap(step, ActionTag::RemovalPartialConfirm);
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(843, 514))
    );
    assert!(confirm.transaction.is_some());
    assert_eq!(run.goals.quota_remaining().remove, 2);
    deliver(&mut run, now + 10, &confirm);

    let mut receipt = RoundObservation::default();
    receipt.cards.readback.removal_complete = true;
    receipt.cards.readback.removal_count = Some(1);
    let mut granted = 0;
    for offset in 1..=5 {
        let step = run.on_frame(
            now + offset * 250,
            FrameSnapshot::known(seq + offset, PageId::Notice),
            &receipt,
        );
        granted += step.grants.len();
        if let EngineStep::Collected(receipt) = step.engine {
            assert_eq!(receipt.action, ActionTag::RemovalPartialConfirm);
        }
    }
    assert_eq!(granted, 1);
    assert_eq!(run.goals.quota_remaining().remove, 1);
}

#[test]
fn closing_copy_preview_has_no_confirmation_ownership() {
    let mut run = round(RoundConfig::default());
    let blank = RoundObservation::default();
    let preview = |seq| FrameSnapshot {
        subtype: Some(2),
        ..FrameSnapshot::known(seq, PageId::CopyList)
    };
    run.on_frame(100, preview(1), &blank);
    let close = tap(
        run.on_frame(250, preview(2), &blank).engine,
        ActionTag::CopyPreviewClose,
    );
    assert_eq!(close.input, InputCommand::Tap(LogicalPoint::new(465, 670)));
    let modal = modal_after_sent(&mut run, 250, 2, &close);
    assert_eq!(
        tap(modal.engine, ActionTag::DismissModal).input,
        InputCommand::Tap(LogicalPoint::new(435, 483))
    );
    assert_eq!(modal.modal_decision.unwrap().kind, ModalKind::Unknown);
}

#[test]
fn recorded_progress_actions_confirm_on_real_rule_path_without_reading_dialog_text() {
    let mut removal_config = RoundConfig::default();
    removal_config.cards.enabled = true;
    let mut removal = RoundObservation::default();
    removal.cards.skip_ready = Some(true);
    removal.cards.removal_request = Some(RemovalRequest {
        source: RemovalSource::Page,
        required: Some(2),
    });
    removal.cards.deck = Some(DeckEvidence {
        removal_required: Some(1),
        ..Default::default()
    });
    for (config, source, view, tag, confirmation_tag) in [
        (
            shop_config(),
            PageId::Shop,
            shop(RefreshPrice::Paid),
            ActionTag::ShopRefresh,
            ActionTag::ShopRefreshConfirm,
        ),
        (
            shop_config(),
            PageId::Shop,
            shop(RefreshPrice::Free),
            ActionTag::ShopRefresh,
            ActionTag::DismissModal,
        ),
        (
            RoundConfig::default(),
            PageId::CardOffer,
            RoundObservation::default(),
            ActionTag::SkipReward,
            ActionTag::DismissModal,
        ),
        (
            RoundConfig::default(),
            PageId::EquipmentOffer,
            RoundObservation::default(),
            ActionTag::RefineFreeEquipment,
            ActionTag::DismissModal,
        ),
        (
            RoundConfig::default(),
            PageId::MemoryReplacement,
            RoundObservation::default(),
            ActionTag::SkipReward,
            ActionTag::DismissModal,
        ),
        (
            removal_config,
            PageId::Removal,
            removal,
            ActionTag::RemovalSafeSkip,
            ActionTag::DismissModal,
        ),
        (
            RoundConfig::default(),
            PageId::Settlement,
            RoundObservation::default(),
            ActionTag::SettlementContinue,
            ActionTag::DismissModal,
        ),
    ] {
        let mut round = round(config);
        let (now, seq, trigger) = first_action(&mut round, source, &view, tag);
        assert!(!round.can_skip_confirmation_ocr(now));
        if source == PageId::Shop {
            assert_eq!(
                trigger.input,
                InputCommand::Tap(LogicalPoint::new(150, 674))
            );
        }
        deliver(&mut round, now + 10, &trigger);
        assert!(round.can_skip_confirmation_ocr(now + 650), "{source:?}");

        // Neither recognized words nor OCR-inferred button positions are supplied.
        let blank_dialog = RoundObservation::default();
        let first = round.on_frame(
            now + 650,
            FrameSnapshot::known(seq + 1, PageId::Confirmation),
            &blank_dialog,
        );
        assert!(matches!(first.engine, EngineStep::Wait(_)), "{source:?}");
        let second = round.on_frame(
            now + 800,
            FrameSnapshot::known(seq + 2, PageId::Confirmation),
            &blank_dialog,
        );
        let intent = tap(second.engine, confirmation_tag);
        let expected_point = if source == PageId::EquipmentOffer {
            LogicalPoint::new(775, 454)
        } else {
            LogicalPoint::new(843, 454)
        };
        assert_eq!(
            intent.input,
            InputCommand::Tap(expected_point),
            "{source:?}"
        );
        assert_eq!(
            intent.transaction.is_some(),
            confirmation_tag == ActionTag::ShopRefreshConfirm,
            "{source:?}"
        );
        let trace = second.modal_decision.expect("missing modal adjudication");
        let expected_cause = match source {
            PageId::Shop => ModalCause::ShopRefresh,
            PageId::CardOffer => ModalCause::CardSkip,
            PageId::EquipmentOffer => ModalCause::Refine,
            PageId::MemoryReplacement => ModalCause::MemorySkip,
            PageId::Removal => ModalCause::RemovalSkip,
            PageId::Settlement => ModalCause::SettlementContinue,
            other => panic!("{other:?} missing gateway cause"),
        };
        assert_eq!(trace.kind, ModalKind::Direct(expected_cause), "{source:?}");
        assert!(trace.reason.contains("免OCR"), "{source:?}: {trace:?}");
    }
}

#[test]
fn crystal_evidence_preempts_valid_shop_confirmation_even_on_generic_page() {
    let mut round = round(shop_config());
    let (now, seq, trigger) = first_action(
        &mut round,
        PageId::Shop,
        &shop(RefreshPrice::Paid),
        ActionTag::ShopRefresh,
    );
    deliver(&mut round, now + 10, &trigger);
    assert!(round.can_skip_confirmation_ocr(now + 650));

    let cancel = LogicalPoint::new(448, 570);
    let mut view = RoundObservation {
        crystal_spend: Some(CrystalSpend::Cancel(cancel)),
        ..Default::default()
    };
    round.on_frame(
        now + 650,
        FrameSnapshot::known(seq + 1, PageId::Confirmation),
        &view,
    );
    let second = round.on_frame(
        now + 800,
        FrameSnapshot::known(seq + 2, PageId::Confirmation),
        &view,
    );
    let intent = tap(second.engine, ActionTag::CrystalCancel);
    assert_eq!(intent.input, InputCommand::Tap(cancel));
    assert!(intent.transaction.is_none());
    let decision = second.modal_decision.unwrap();
    assert_eq!(decision.kind, ModalKind::Crystal);
    assert!(decision.reason.contains("红线"));

    // A recognition drop on the still-open dialog never authorizes confirmation.
    view.crystal_spend = None;
    for (age, next) in [(900, 3), (1100, 4), (7200, 5)] {
        let step = round.on_frame(
            now + age,
            FrameSnapshot::known(seq + next, PageId::Confirmation),
            &view,
        );
        assert!(matches!(step.engine, EngineStep::Wait(_)));
    }
    // A later unowned prompt can only take the normal left exit. No shop
    // authorization survives a charge, even if the footer looks identical.
    let mut exits = 0;
    for next in 6..=10 {
        let step = round.on_frame(
            now + 7200 + next * 200,
            FrameSnapshot::known(seq + next, PageId::Confirmation),
            &view,
        );
        match step.engine {
            EngineStep::Wait(_) => {}
            EngineStep::Act(intent) => {
                assert_eq!(intent.action, ActionTag::DismissModal);
                assert_eq!(intent.input, InputCommand::Tap([435, 454].into()));
                exits += 1;
                deliver(&mut round, now + 7210 + next * 200, &intent);
            }
            other => panic!("unexpected step {other:?}"),
        }
    }
    assert_eq!(exits, 1);
}

#[test]
fn orphan_unread_confirmation_cannot_inherit_a_generic_right_button() {
    let mut round = round(RoundConfig::default());
    let mut orphan = RoundObservation::default();
    orphan.common.modal.hide_checked = Some(false);
    orphan.common.modal.safe_cancel = Some(LogicalPoint::new(435, 454));
    orphan.common.modal.ocr_confirm = Some(LogicalPoint::new(852, 455));
    assert!(!round.can_skip_confirmation_ocr(0));
    round.on_frame(100, FrameSnapshot::known(1, PageId::Confirmation), &orphan);
    let second = round.on_frame(250, FrameSnapshot::known(2, PageId::Confirmation), &orphan);
    let intent = tap(second.engine, ActionTag::DismissModal);
    assert_eq!(intent.input, InputCommand::Tap(LogicalPoint::new(435, 454)));
    let trace = second.modal_decision.unwrap();
    assert_eq!(trace.kind, ModalKind::Unknown);
    assert!(trace.reason.contains("保守取消"), "{trace:?}");
}

#[test]
fn dont_show_checkbox_does_not_replace_the_original_confirm_cause() {
    let mut round = round(RoundConfig::default());
    let (now, seq, trigger) = first_action(
        &mut round,
        PageId::CardOffer,
        &RoundObservation::default(),
        ActionTag::SkipReward,
    );
    deliver(&mut round, now + 10, &trigger);
    let mut dialog = RoundObservation::default();
    dialog.common.modal.hide_checked = Some(false);
    let confirmation = |sequence| FrameSnapshot::known(sequence, PageId::Confirmation);
    round.on_frame(now + 650, confirmation(seq + 1), &dialog);
    let preference = tap(
        round
            .on_frame(now + 800, confirmation(seq + 2), &dialog)
            .engine,
        ActionTag::PopupPreference,
    );
    assert_eq!(
        preference.input,
        InputCommand::Tap(LogicalPoint::new(540, 383))
    );
    deliver(&mut round, now + 810, &preference);
    dialog.common.modal.hide_checked = Some(true);
    assert!(round.can_skip_confirmation_ocr(now + 1650));
    let chosen = round.on_frame(now + 1650, confirmation(seq + 3), &dialog);
    let trace = chosen.modal_decision.unwrap();
    assert_eq!(trace.trigger.unwrap().attempt, trigger.attempt);
    let confirm = tap(chosen.engine, ActionTag::DismissModal);
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(843, 454))
    );
}

#[test]
fn safety_rest_confirms_standard_layouts_only_after_a_fresh_delivery() {
    for (page, subtype, y, age, report, confirm) in [
        (
            PageId::Confirmation,
            None,
            454,
            650,
            DeliveryReport::Sent,
            true,
        ),
        (
            PageId::NetworkDialog,
            Some(0),
            483,
            650,
            DeliveryReport::Sent,
            true,
        ),
        (
            PageId::NetworkDialog,
            Some(1),
            496,
            650,
            DeliveryReport::Sent,
            true,
        ),
        (
            PageId::NetworkDialog,
            Some(2),
            514,
            650,
            DeliveryReport::Sent,
            true,
        ),
        (
            PageId::NetworkDialog,
            Some(1),
            496,
            650,
            DeliveryReport::NotSent,
            false,
        ),
        (
            PageId::NetworkDialog,
            Some(2),
            514,
            3_200,
            DeliveryReport::Sent,
            false,
        ),
    ] {
        let mut config = RoundConfig::default();
        config.routes.safety.enabled = true;
        let mut round = round(config);
        let mut view = RoundObservation::default();
        view.route.safety.shop_present = Some(false);
        view.route.safety.hp_at_or_below_half = Some(true);
        view.route.safety.rest_unavailable = Some(false);
        let (now, seq, rest) =
            first_action(&mut round, PageId::Safety, &view, ActionTag::SafetyRest);
        assert_eq!(rest.input, InputCommand::Tap(LogicalPoint::new(377, 545)));
        round.control(now + 10, EngineEvent::Delivery(rest.attempt, report));

        let dialog = |sequence| FrameSnapshot {
            subtype,
            ..FrameSnapshot::known(sequence, page)
        };
        let blank = RoundObservation::default();
        round.on_frame(
            now + 300,
            FrameSnapshot::known(seq + 1, PageId::Unknown),
            &blank,
        );
        round.on_frame(now + age, dialog(seq + 2), &blank);
        let result = round.on_frame(now + age + 150, dialog(seq + 3), &blank);
        let trace = result.modal_decision.unwrap();
        let tap = tap(result.engine, ActionTag::DismissModal);
        assert_eq!(
            tap.input,
            InputCommand::Tap(LogicalPoint::new(if confirm { 843 } else { 435 }, y))
        );
        if confirm {
            assert_eq!(trace.reason, "直通确认(免OCR) · 来源=安全区休息");
        } else {
            assert_eq!(trace.kind, ModalKind::Unknown);
        }
    }
}

#[test]
fn rest_only_advances_on_disabled_service_with_exit_ready() {
    let mut config = RoundConfig::default();
    config.routes.safety.enabled = true;
    let mut round = round(config);
    let mut view = RoundObservation::default();
    view.route.safety.shop_present = Some(false);
    view.route.safety.hp_at_or_below_half = Some(true);
    view.route.safety.rest_unavailable = Some(false);
    let (now, seq, rest) = first_action(&mut round, PageId::Safety, &view, ActionTag::SafetyRest);
    round.control(
        now + 1,
        EngineEvent::Delivery(rest.attempt, DeliveryReport::Sent),
    );
    for (offset, disabled, exit) in [
        (1, Some(false), true),
        (2, None, true),
        (3, Some(true), false),
        (4, Some(true), true),
    ] {
        view.route.safety.rest_unavailable = disabled;
        view.route.safety.exit_ready = exit;
        let step = round.on_frame(
            now + offset * 300,
            FrameSnapshot::known(seq + offset, PageId::Safety),
            &view,
        );
        if offset == 4 {
            tap(step.engine, ActionTag::SafetySkip);
        } else {
            assert!(matches!(step.engine, EngineStep::Wait(_)));
        }
    }
}

#[test]
fn training_confirms_directly_and_consultation_requires_verified_ocr() {
    use sugar_core::modal::ModalMeaning;
    for (page, tag, point, report, meaning, kind) in [
        (
            PageId::Safety,
            ActionTag::SafetyTrain,
            [1118, 151],
            DeliveryReport::Sent,
            None,
            ModalKind::Direct(ModalCause::SafetyTrain),
        ),
        (
            PageId::Waypoint50,
            ActionTag::ClinicConsult,
            [1100, 664],
            DeliveryReport::Sent,
            Some(ModalMeaning::Ordinary),
            ModalKind::OcrVerified(ActionTag::ClinicConsult),
        ),
        (
            PageId::Waypoint50,
            ActionTag::ClinicConsult,
            [1100, 664],
            DeliveryReport::Sent,
            Some(ModalMeaning::Risky),
            ModalKind::Unknown,
        ),
        (
            PageId::Waypoint50,
            ActionTag::ClinicConsult,
            [1100, 664],
            DeliveryReport::Sent,
            None,
            ModalKind::Unknown,
        ),
        (
            PageId::Waypoint50,
            ActionTag::ClinicConsult,
            [1100, 664],
            DeliveryReport::DeliveryUnknown,
            Some(ModalMeaning::Ordinary),
            ModalKind::Unknown,
        ),
    ] {
        let mut config = RoundConfig::default();
        config.routes.safety.enabled = true;
        config.routes.safety.train = true;
        config.common.clinic = sugar_core::rules_common::ClinicMode::Consultation;
        let mut round = round(config);
        let mut view = RoundObservation::default();
        view.route.safety.shop_present = Some(false);
        view.route.safety.hp_at_or_below_half = Some(false);
        view.common.clinic.patient_present = Some(true);
        view.common.clinic.patient_focused = Some(true);
        view.common.clinic.consultation_available = Some(true);
        let (previous_at, previous_seq) = if page == PageId::Waypoint50 {
            round.entry.begin_new_run(0);
            let (now, seq, treat) = first_action(
                &mut round,
                PageId::CollapseNotice,
                &view,
                ActionTag::CollapseTreat,
            );
            deliver(&mut round, now + 10, &treat);
            (now + 10, seq)
        } else {
            (0, 0)
        };
        let (now, seq, action) =
            first_action_after(&mut round, page, &view, tag, previous_at, previous_seq);
        assert_eq!(action.input, InputCommand::Tap(LogicalPoint(point)));
        round.control(now + 10, EngineEvent::Delivery(action.attempt, report));
        assert_eq!(
            round.can_skip_confirmation_ocr(now + 650),
            page == PageId::Safety
        );

        let mut obs = RoundObservation::default();
        obs.common.modal.ocr_meaning = meaning;
        obs.common.modal.ocr_confirm = meaning.map(|_| LogicalPoint::new(850, 453));
        let dialog = |sequence| FrameSnapshot::known(sequence, PageId::Confirmation);
        round.on_frame(now + 650, dialog(seq + 1), &obs);
        let result = round.on_frame(now + 800, dialog(seq + 2), &obs);
        let trace = result.modal_decision.unwrap();
        assert_eq!(trace.trigger.unwrap().action, tag);
        assert_eq!(trace.kind, kind);
        assert_eq!(
            tap(result.engine, ActionTag::DismissModal).input,
            InputCommand::Tap(match kind {
                ModalKind::Direct(_) => LogicalPoint::new(843, 454),
                ModalKind::OcrVerified(_) => LogicalPoint::new(850, 453),
                _ => LogicalPoint::new(435, 454),
            })
        );
    }
}

#[test]
fn meditation_requires_verified_dialog_then_keeps_its_cause_through_checkbox_and_retry() {
    for verified in [true, false] {
        let mut config = RoundConfig::default();
        config.routes.safety.enabled = true;
        config.routes.safety.prefer_meditation = true;
        let mut round = round(config);
        let mut view = RoundObservation::default();
        view.route.safety.meditation_allowed = true;
        view.route.safety.shop_present = Some(false);
        let (now, seq, start) = first_action(
            &mut round,
            PageId::Safety,
            &view,
            ActionTag::SafetyMeditation,
        );
        deliver(&mut round, now + 10, &start);
        assert!(round.can_skip_confirmation_ocr(now + 150));

        view.route.safety.meditation_dialog_verified = verified;
        view.common.modal.hide_checked = Some(false);
        let dialog = |sequence| FrameSnapshot {
            subtype: Some(0),
            ..FrameSnapshot::known(sequence, PageId::NetworkDialog)
        };
        round.on_frame(now + 650, dialog(seq + 1), &view);
        let first = round.on_frame(now + 800, dialog(seq + 2), &view);
        if !verified {
            assert_eq!(
                first.modal_decision.unwrap().kind,
                ModalKind::BusinessBlocked
            );
            assert_eq!(
                tap(first.engine, ActionTag::DismissModal).input,
                InputCommand::Tap(LogicalPoint::new(435, 483))
            );
            continue;
        }
        let preference = tap(first.engine, ActionTag::PopupPreference);
        assert_eq!(
            preference.input,
            InputCommand::Tap(LogicalPoint::new(540, 405))
        );
        deliver(&mut round, now + 810, &preference);
        view.common.modal.hide_checked = Some(true);
        let second = round.on_frame(now + 1650, dialog(seq + 3), &view);
        let reason = second.modal_decision.unwrap();
        assert_eq!(reason.reason, "直通确认(免OCR) · 来源=冥想");
        let confirm = tap(second.engine, ActionTag::MeditationConfirm);
        assert_eq!(
            confirm.input,
            InputCommand::Tap(LogicalPoint::new(843, 483))
        );
        round.control(
            now + 1660,
            EngineEvent::Delivery(confirm.attempt, DeliveryReport::NotSent),
        );

        assert!(round.can_skip_confirmation_ocr(now + 2400));
        let retry = round.on_frame(now + 2400, dialog(seq + 4), &view);
        assert_eq!(
            retry.modal_decision.unwrap().trigger.unwrap().attempt,
            start.attempt
        );
        assert_eq!(
            tap(retry.engine, ActionTag::MeditationConfirm).input,
            confirm.input
        );
    }
}

fn owned_skip_dialog() -> (Round, u64, u64, RoundObservation) {
    let mut run = round(RoundConfig::default());
    let (now, seq, source) = first_action(
        &mut run,
        PageId::CardOffer,
        &RoundObservation::default(),
        ActionTag::SkipReward,
    );
    deliver(&mut run, now + 10, &source);
    let mut dialog = RoundObservation::default();
    dialog.common.modal.ocr_body_fingerprint = Some(123);
    run.on_frame(
        now + 650,
        FrameSnapshot::known(seq + 1, PageId::Confirmation),
        &dialog,
    );
    (run, now + 800, seq + 2, dialog)
}

#[test]
fn a_static_card_prompt_retries_only_confirm_then_exits_once() {
    let (mut run, start, seq, dialog) = owned_skip_dialog();
    let mut actions = vec![];
    for n in 0..=70 {
        let now = start + n * 220;
        let step = run.on_frame(
            now,
            FrameSnapshot::known(seq + n, PageId::Confirmation),
            &dialog,
        );
        if let EngineStep::Act(intent) = step.engine {
            deliver(&mut run, now + 10, &intent);
            actions.push(intent.input);
        }
    }
    let confirm = InputCommand::Tap([843, 454].into());
    assert_eq!(
        actions,
        [
            confirm.clone(),
            confirm.clone(),
            confirm.clone(),
            confirm,
            InputCommand::Back
        ]
    );

    // A new prompt can replace the old one without changing the layout.
    let mut replacement = dialog;
    replacement.common.modal.ocr_body_fingerprint = Some(789);
    let next = run.on_frame(
        start + 16000,
        FrameSnapshot::known(seq + 71, PageId::Confirmation),
        &replacement,
    );
    assert_eq!(
        tap(next.engine, ActionTag::DismissModal).input,
        InputCommand::Tap([435, 454].into())
    );
}

#[test]
fn skip_retry_uses_dialog_text_not_background_motion() {
    for (glyph, expected) in [
        (Some(42), InputCommand::Tap([843, 454].into())),
        (Some(77), InputCommand::Back),
        (None, InputCommand::Back),
    ] {
        let (mut run, start, seq, mut view) = owned_skip_dialog();
        let frame = |i| FrameSnapshot {
            motion: Some(sugar_core::MotionFingerprint(i)),
            ..FrameSnapshot::known(seq + i, PageId::Confirmation)
        };
        view.common.modal.ocr_body_fingerprint = None;
        view.common.modal.body_glyph = Some(sugar_core::BoardFingerprint(42));
        let first = tap(
            run.on_frame(start, frame(0), &view).engine,
            ActionTag::DismissModal,
        );
        deliver(&mut run, start + 10, &first);
        view.common.modal.body_glyph = glyph.map(sugar_core::BoardFingerprint);
        let mut inputs = vec![];
        for n in 1..=20 {
            let now = start + n * 250;
            if n > 12 {
                view.common.modal.ocr_body_fingerprint = Some(123);
            }
            if let EngineStep::Act(action) = run.on_frame(now, frame(n), &view).engine {
                deliver(&mut run, now + 10, &action);
                inputs.push(action.input);
            }
        }
        assert_eq!(inputs, [expected], "{glyph:?}");
    }
}

#[test]
fn same_visit_new_body_does_not_inherit_skip_confirmation() {
    let (mut run, start, seq, mut dialog) = owned_skip_dialog();
    let first = tap(
        run.on_frame(
            start,
            FrameSnapshot::known(seq, PageId::Confirmation),
            &dialog,
        )
        .engine,
        ActionTag::DismissModal,
    );
    deliver(&mut run, start + 10, &first);
    dialog.common.modal.ocr_body_fingerprint = Some(456);
    let next = run.on_frame(
        start + 900,
        FrameSnapshot::known(seq + 1, PageId::Confirmation),
        &dialog,
    );
    assert_eq!(
        tap(next.engine, ActionTag::DismissModal).input,
        InputCommand::Tap([435, 454].into())
    );
}

#[test]
fn an_active_skip_retry_yields_to_crystals_reconnect_and_business_refusal() {
    for case in ["crystal", "network", "flag", "refused", "unread", "paid"] {
        let (mut run, start, seq, mut view) = owned_skip_dialog();
        let dialog = |i| FrameSnapshot::known(seq + i, PageId::Confirmation);
        let first = tap(
            run.on_frame(start, dialog(0), &view).engine,
            ActionTag::DismissModal,
        );
        deliver(&mut run, start + 10, &first);
        let mut frame = dialog(1);
        let cancel = LogicalPoint::new(448, 570);
        match case {
            "crystal" => view.crystal_spend = Some(CrystalSpend::Cancel(cancel)),
            "flag" => {
                frame.page = PageId::NetworkDialog;
                frame.subtype = Some(4);
                frame.flags.network_retry = true;
            }
            "network" => {
                frame.page = PageId::NetworkDialog;
                frame.subtype = Some(3);
            }
            "refused" => view.cards.flash_unique_warning = true,
            "unread" => view.common.modal.ocr_body_fingerprint = None,
            _ => {
                view.common.modal.ocr_meaning =
                    Some(sugar_core::modal::ModalMeaning::PaidShopRefresh)
            }
        }
        let mut seen = Vec::new();
        for n in 1..=5 {
            frame.sequence = seq + n;
            let at = start + 3000 + n * 200;
            let step = run.on_frame(at, frame, &view);

            if let EngineStep::Act(intent) = step.engine {
                deliver(&mut run, at + 10, &intent);
                seen.push((intent.action, intent.input));
            }
        }
        match case {
            "crystal" => assert_eq!(
                seen.first(),
                Some(&(ActionTag::CrystalCancel, InputCommand::Tap(cancel)))
            ),
            "network" | "flag" => {
                let point = if case == "network" {
                    [822, 552]
                } else {
                    [640, 670]
                };
                assert_eq!(
                    seen,
                    [(ActionTag::Reconnect, InputCommand::Tap(point.into()))]
                );
            }
            "refused" => assert_eq!(
                seen,
                [(
                    ActionTag::DismissModal,
                    InputCommand::Tap([435, 454].into())
                )]
            ),
            _ => assert_eq!(
                seen,
                [(ActionTag::RecoveryBack, InputCommand::Back)],
                "{case}"
            ),
        }
    }
}

#[test]
fn free_shop_refresh_exits_only_once_when_the_confirmation_never_closes() {
    let mut run = round(shop_config());
    let (now, seq, source) = first_action(
        &mut run,
        PageId::Shop,
        &shop(RefreshPrice::Free),
        ActionTag::ShopRefresh,
    );
    deliver(&mut run, now + 10, &source);
    let mut actions = vec![];
    for n in 1..=36 {
        let at = now + n * 250;
        if let EngineStep::Act(intent) = run
            .on_frame(
                at,
                FrameSnapshot::known(seq + n, PageId::Confirmation),
                &RoundObservation::default(),
            )
            .engine
        {
            deliver(&mut run, at + 10, &intent);
            actions.push(intent.input);
        }
    }
    assert_eq!(
        actions,
        [InputCommand::Tap([843, 454].into()), InputCommand::Back]
    );
}

#[test]
fn a_refused_dispatch_retries_the_owned_confirmation_without_canceling() {
    let mut round = round(RoundConfig::default());
    let (now, seq, trigger) = first_action(
        &mut round,
        PageId::CardOffer,
        &RoundObservation::default(),
        ActionTag::SkipReward,
    );
    deliver(&mut round, now + 10, &trigger);

    let dialog = RoundObservation::default();
    let confirmation = |sequence| FrameSnapshot::known(sequence, PageId::Confirmation);
    round.on_frame(now + 650, confirmation(seq + 1), &dialog);
    let first = tap(
        round
            .on_frame(now + 800, confirmation(seq + 2), &dialog)
            .engine,
        ActionTag::DismissModal,
    );
    let confirm_point = InputCommand::Tap(LogicalPoint::new(843, 454));
    assert_eq!(first.input, confirm_point);
    round.control(
        now + 810,
        EngineEvent::Delivery(first.attempt, DeliveryReport::NotSent),
    );

    let (retry, trace) = (950..=2700)
        .step_by(150)
        .enumerate()
        .find_map(|(index, offset)| {
            let step = round.on_frame(now + offset, confirmation(seq + 3 + index as u64), &dialog);
            match step.engine {
                EngineStep::Act(intent) => Some((intent, step.modal_decision.unwrap())),
                EngineStep::Wait(_) => None,
                other => panic!("unexpected response to NotSent on the same popup: {other:?}"),
            }
        })
        .expect("expected another confirmation before the causal window expired");
    assert_eq!(retry.action, ActionTag::DismissModal);
    assert_eq!(retry.input, confirm_point);
    assert_ne!(first.attempt, retry.attempt);
    assert_eq!(trace.kind, ModalKind::Direct(ModalCause::CardSkip));
    assert_eq!(trace.trigger.unwrap().attempt, trigger.attempt);
}

#[test]
fn paid_shop_refresh_is_not_requested_below_the_configured_credit_floor() {
    let mut config = shop_config();
    config.routes.shop.refresh_minimum = Some(500);
    let mut round = round(config);
    let view = shop(RefreshPrice::Paid);
    let (now, _, exit) = first_action(&mut round, PageId::Shop, &view, ActionTag::LeaveShop);
    assert_ne!(exit.input, InputCommand::Tap(LogicalPoint::new(150, 674)));
    assert!(!round.routes.shop.payment_pending());
    deliver(&mut round, now + 10, &exit);
    assert!(!round.routes.shop.payment_pending());
}

#[test]
fn a_free_shop_refresh_cannot_own_an_ocr_verified_paid_prompt() {
    use sugar_core::modal::ModalMeaning;

    let mut run = round(shop_config());
    let (now, seq, refresh) = first_action(
        &mut run,
        PageId::Shop,
        &shop(RefreshPrice::Free),
        ActionTag::ShopRefresh,
    );
    deliver(&mut run, now + 10, &refresh);
    let mut prompt = RoundObservation::default();
    prompt.common.modal.ocr_meaning = Some(ModalMeaning::PaidShopRefresh);
    prompt.common.modal.ocr_confirm = Some(LogicalPoint::new(843, 454));
    let dialog = |seq| FrameSnapshot::known(seq, PageId::Confirmation);
    run.on_frame(now + 650, dialog(seq + 1), &prompt);
    let step = run.on_frame(now + 820, dialog(seq + 2), &prompt);
    assert_eq!(
        step.modal_decision.unwrap().kind,
        ModalKind::BusinessBlocked
    );
    assert_eq!(
        tap(step.engine, ActionTag::DismissModal).input,
        InputCommand::Tap(LogicalPoint::new(435, 454))
    );
}

#[test]
fn a_delivered_reward_prompt_supersedes_dice_history_but_never_live_spending() {
    use sugar_core::{modal::ModalMeaning, reward_cards::FlashBadge};
    for (delivery, meaning, spend, expected) in [
        (
            DeliveryReport::Sent,
            None,
            false,
            ModalKind::Direct(ModalCause::CardSkip),
        ),
        (
            DeliveryReport::Sent,
            Some(ModalMeaning::Ordinary),
            false,
            ModalKind::Direct(ModalCause::CardSkip),
        ),
        (
            DeliveryReport::Sent,
            Some(ModalMeaning::Ordinary),
            true,
            ModalKind::Crystal,
        ),
        (
            DeliveryReport::Sent,
            Some(ModalMeaning::Risky),
            false,
            ModalKind::Unknown,
        ),
        (
            DeliveryReport::DeliveryUnknown,
            Some(ModalMeaning::Ordinary),
            false,
            ModalKind::Unknown,
        ),
    ] {
        let mut run = round(RoundConfig::default());
        let mut view = RoundObservation::default();
        for seq in 1..=2 {
            run.on_frame(
                seq * 150,
                FrameSnapshot {
                    subtype: Some(10),
                    ..FrameSnapshot::known(seq, PageId::Dice)
                },
                &view,
            );
        }
        view.cards.flash_visible = [Some(true); 3];
        view.cards.flash_badges = [Some(FlashBadge::Divine); 3];
        view.cards.recommendations = [Some(false); 6];
        view.cards.skip_ready = Some(false);
        view.cards.flash_right_skip_ready = Some(true);
        let (now, seq, skip) = (3..30)
            .find_map(|seq| {
                let now = seq * 180;
                match run
                    .on_frame(
                        now,
                        FrameSnapshot::known(seq, PageId::FlashEffectNext),
                        &view,
                    )
                    .engine
                {
                    EngineStep::Act(a) => Some((now, seq, a)),
                    _ => None,
                }
            })
            .unwrap();
        assert_eq!(skip.action, ActionTag::FlashEffectSkip);
        run.control(now + 10, EngineEvent::Delivery(skip.attempt, delivery));
        let skip_ocr = run.can_skip_confirmation_ocr(now + 500);
        let mut popup = RoundObservation::default();
        popup.common.modal.ocr_meaning = meaning;
        let cancel = LogicalPoint::new(445, 456);
        popup.common.modal.safe_cancel = Some(cancel);
        popup.crystal_spend = spend.then_some(CrystalSpend::Cancel(cancel));
        run.on_frame(
            now + 500,
            FrameSnapshot::known(seq + 1, PageId::Confirmation),
            &popup,
        );
        let step = run.on_frame(
            now + 750,
            FrameSnapshot::known(seq + 2, PageId::Confirmation),
            &popup,
        );
        assert_eq!(step.modal_decision.unwrap().kind, expected);
        if meaning.is_none() {
            assert!(skip_ocr);
        }
        let action = tap(
            step.engine,
            if spend {
                ActionTag::CrystalCancel
            } else {
                ActionTag::DismissModal
            },
        );
        assert_eq!(
            action.input == InputCommand::Tap(cancel),
            !matches!(expected, ModalKind::Direct(_))
        );
    }
}

#[test]
fn dice_origin_remains_cancel_only_without_a_readable_charge_caption() {
    let mut round = round(RoundConfig::default());
    let view = RoundObservation::default();
    for seq in 1..=2 {
        let dice = FrameSnapshot {
            subtype: Some(10),
            ..FrameSnapshot::known(seq, PageId::Dice)
        };
        assert!(matches!(
            round.on_frame(seq * 150, dice, &view).engine,
            EngineStep::Wait(_)
        ));
    }
    let mut confirm = RoundObservation::default();
    confirm.common.modal.safe_cancel = Some(LogicalPoint::new(447, 570));
    confirm.common.modal.ocr_confirm = Some(LogicalPoint::new(843, 454));
    assert!(!round.can_skip_confirmation_ocr(350));
    round.on_frame(400, FrameSnapshot::known(3, PageId::Confirmation), &confirm);
    let step = round.on_frame(550, FrameSnapshot::known(4, PageId::Confirmation), &confirm);
    let cancel = tap(step.engine, ActionTag::DismissModal);
    assert_eq!(cancel.input, InputCommand::Tap(LogicalPoint::new(447, 570)));
    assert_eq!(step.modal_decision.unwrap().kind, ModalKind::Unknown);
}

#[test]
fn a_completed_rest_at_the_watchdog_deadline_is_progress() {
    let mut config = RoundConfig::default();
    config.routes.safety.enabled = true;
    let mut run = round(config);
    let mut view = RoundObservation::default();
    view.route.safety.shop_present = Some(false);
    view.route.safety.hp_at_or_below_half = Some(true);
    view.route.safety.rest_unavailable = Some(false);
    let frame = |n| FrameSnapshot::known(n, PageId::Safety);
    for (seq, ms) in [(1, 0), (2, 250)] {
        assert!(matches!(
            run.on_frame(ms, frame(seq), &view).engine,
            EngineStep::Wait(_)
        ));
    }
    let rest = tap(
        run.on_frame(179_500, frame(3), &view).engine,
        ActionTag::SafetyRest,
    );
    deliver(&mut run, 179_501, &rest);
    view.route.safety.rest_unavailable = Some(true);
    view.route.safety.exit_ready = true;
    tap(
        run.on_frame(180_250, frame(4), &view).engine,
        ActionTag::SafetySkip,
    );
}
