use sugar_core::{
    ActionIntent, ActionTag, DeliveryReport, EngineConfig, EngineEvent, EngineStep, EventQuotas,
    FrameSnapshot, GoalActor, GoalConfig, GoalKind, GoalLedger, GoalSection, GoalTarget,
    InputCommand, PageId, PauseReason, Recovery, Watchdog,
    reward_cards::{CardIdentity, DeckCard, DeckCardId, DeckEvidence},
    reward_flow::{TreasuryLayout, TreasuryWitness},
    round::{Round, RoundConfig, RoundObservation},
    route_events::{EventEvidence, EventIdentity, EventOption, EventTitle, SelectionProof},
};

struct Replay {
    round: Round,
    sequence: u64,
}

impl Replay {
    fn new() -> Self {
        Self::with_watchdog(Watchdog::Disabled)
    }

    fn with_watchdog(watchdog: Watchdog) -> Self {
        Self::with_quotas(watchdog, EventQuotas { remove: 1, copy: 0 })
    }

    fn with_quotas(watchdog: Watchdog, quotas: EventQuotas) -> Self {
        let mut cfg = RoundConfig::default();
        cfg.routes.event.enabled = true;
        cfg.recipient.enabled = true;
        let goals = GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            quotas,
            targets: vec![GoalTarget::collection(
                GoalKind::Card,
                "拦截",
                vec!["拦截".into()],
                1,
                true,
            )],
        };
        Self {
            round: Round::new(
                EngineConfig {
                    watchdog,
                    ..Default::default()
                },
                cfg,
                GoalLedger::new(goals),
                0,
            ),
            sequence: 0,
        }
    }

    fn frame(&mut self, page: PageId, subtype: Option<u16>, view: &RoundObservation) -> EngineStep {
        self.sequence += 1;
        let frame = FrameSnapshot {
            subtype,
            ..FrameSnapshot::known(self.sequence, page)
        };
        self.round.on_frame(self.sequence * 250, frame, view).engine
    }

    fn action(
        &mut self,
        page: PageId,
        subtype: Option<u16>,
        view: &RoundObservation,
        expected: ActionTag,
    ) -> ActionIntent {
        self.action_with_delivery(page, subtype, view, expected, DeliveryReport::Sent)
    }

    fn action_with_delivery(
        &mut self,
        page: PageId,
        subtype: Option<u16>,
        view: &RoundObservation,
        expected: ActionTag,
        report: DeliveryReport,
    ) -> ActionIntent {
        for _ in 0..24 {
            match self.frame(page, subtype, view) {
                EngineStep::Wait(_) | EngineStep::Collected(_) => {}
                EngineStep::Act(intent) => {
                    assert_eq!(intent.action, expected);
                    self.round.control(
                        self.sequence * 250,
                        EngineEvent::Delivery(intent.attempt, report),
                    );
                    return intent;
                }
                other => panic!("expected {expected:?} on {page:?}, got {other:?}"),
            }
        }
        panic!("no {expected:?} on {page:?}");
    }

    fn event(&mut self, removes: bool) {
        let mut view = RoundObservation::default();
        view.route.event = EventEvidence {
            identity: EventIdentity::Verified,
            title: EventTitle::Verified,
            stage: Some(if removes { "removal" } else { "next-event" }.into()),
            options: vec![
                EventOption {
                    available: Some(true),
                    removes_now: removes,
                    key: "option".into(),
                    ..Default::default()
                },
                EventOption {
                    available: Some(false),
                    ..Default::default()
                },
                EventOption {
                    available: Some(false),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        self.action(PageId::Event, Some(3), &view, ActionTag::EventChoice);
        view.route.event.selected = SelectionProof::Selected;
        self.action(PageId::Event, Some(3), &view, ActionTag::EventConfirm);
    }
}

#[test]
fn verified_copy_is_counted_with_zero_quota_but_unverified_returns_are_not() {
    for (outcome, delivery, expected) in [
        ("copy", DeliveryReport::Sent, 1),
        ("copy", DeliveryReport::NotSent, 0),
        ("return", DeliveryReport::Sent, 0),
        ("generic", DeliveryReport::Sent, 0),
        ("memory", DeliveryReport::Sent, 0),
        ("cancel", DeliveryReport::Sent, 0),
    ] {
        let mut replay = Replay::new();
        let mut view = RoundObservation::default();
        view.cards.recommendations[0] = Some(true);
        let intent = replay.action_with_delivery(
            PageId::CopyList,
            Some(1),
            &view,
            ActionTag::EventCopyReceipt,
            delivery,
        );
        assert_eq!(replay.round.goals.quota_remaining().copy, 0);
        assert_eq!(replay.round.goals.confirmed_card_operations().copy, 0);
        if outcome == "cancel" {
            replay.round.control(
                replay.sequence * 250,
                EngineEvent::VerifiedCancel(intent.transaction.unwrap()),
            );
        }
        let mut result = RoundObservation::default();
        result.cards.readback.copy_notice = true;
        result.cards.readback.confirmed_copy = outcome != "generic";
        if outcome == "memory" {
            result.cards.readback.notice_name = Some("记忆：王国".into());
        }
        let page = if outcome == "return" {
            PageId::Route
        } else {
            PageId::Notice
        };
        for _ in 0..4 {
            replay.frame(page, None, &result);
        }
        assert_eq!(
            replay.round.goals.confirmed_card_operations().copy,
            expected,
            "{outcome} {delivery:?}"
        );
        assert_eq!(replay.round.goals.quota_remaining().copy, 0);
    }
}

#[test]
fn copy_limit_confirmation_can_return_to_the_list_without_counting_a_copy() {
    let mut replay = Replay::new();
    let mut view = RoundObservation::default();
    view.cards.deck = Some(DeckEvidence {
        presets: vec![DeckCard {
            id: DeckCardId {
                row: 0,
                column: 0,
                preset: true,
            },
            pin: [250, 220].into(),
            selected: Some(false),
            title: Some("预设卡".into()),
        }],
        ..Default::default()
    });
    view.cards.confirm_ready = Some(false);
    replay.action(
        PageId::CopyList,
        Some(0),
        &view,
        ActionTag::PresetListSelect,
    );
    view.cards.deck.as_mut().unwrap().presets[0].selected = Some(true);
    view.cards.confirm_ready = Some(true);
    replay.action(
        PageId::CopyList,
        Some(0),
        &view,
        ActionTag::EventCopyReceipt,
    );
    let mut limit = RoundObservation::default();
    limit.common.modal.ocr_meaning = Some(sugar_core::modal::ModalMeaning::RewardMemoryLimit);
    replay.action(PageId::Confirmation, None, &limit, ActionTag::DismissModal);
    replay.action(PageId::CopyList, Some(0), &view, ActionTag::SkipReward);
    assert_eq!(replay.round.goals.confirmed_card_operations().copy, 0);
}

#[test]
fn zero_remove_quota_counts_the_verified_removal_once() {
    for (report, expected) in [(DeliveryReport::Sent, 1), (DeliveryReport::NotSent, 0)] {
        let mut replay = Replay::with_quotas(Watchdog::Disabled, EventQuotas::default());
        replay.event(true);
        let mut view = removal_list();
        view.cards.deck.as_mut().unwrap().presets.push(DeckCard {
            id: DeckCardId {
                row: 0,
                column: 0,
                preset: true,
            },
            pin: [250, 220].into(),
            selected: Some(false),
            title: Some("预设卡".into()),
        });
        replay.action(PageId::Removal, None, &view, ActionTag::SelectCard);
        let deck = view.cards.deck.as_mut().unwrap();
        deck.presets[0].selected = Some(true);
        deck.removal_selected = Some(1);
        view.cards.confirm_ready = Some(true);
        replay.action_with_delivery(
            PageId::Removal,
            None,
            &view,
            ActionTag::RemovalConfirm,
            report,
        );
        assert_eq!(replay.round.goals.confirmed_card_operations().remove, 0);
        let mut receipt = RoundObservation::default();
        receipt.cards.readback.removal_count = Some(1);
        for _ in 0..4 {
            replay.frame(PageId::Notice, None, &receipt);
        }
        assert_eq!(
            replay.round.goals.confirmed_card_operations().remove,
            expected
        );
        assert_eq!(replay.round.goals.quota_remaining().remove, 0);
    }
}

#[test]
fn removal_back_yields_to_a_restored_exit_and_never_repeats_back() {
    for watchdog in [Watchdog::Recover, Watchdog::Disabled] {
        for next in [PageId::Removal, PageId::Settlement] {
            let mut replay = Replay::with_watchdog(watchdog);
            replay.event(true);
            let mut unread = removal_list();
            unread.cards.deck = None;
            unread.cards.skip_ready = Some(false);
            let back = replay.action(PageId::Removal, None, &unread, ActionTag::RecoveryBack);
            let back_at = replay.sequence * 250;
            if next == PageId::Settlement {
                replay.action(
                    next,
                    None,
                    &RoundObservation::default(),
                    ActionTag::SettlementContinue,
                );
                assert!(replay.round.routes.events.removal().is_none());
                continue;
            }
            let list = removal_list();
            let first = replay.action(next, None, &list, ActionTag::RemovalSafeSkip);
            assert_eq!(replay.sequence * 250, back_at + 3000);
            let second = replay.action(next, None, &list, ActionTag::RemovalSafeSkip);
            assert_eq!(second.visit, back.visit);
            assert_eq!(first.input, second.input);
            let end = (0..16).find_map(|_| match replay.frame(next, None, &list) {
                EngineStep::Wait(_) => None,
                other => Some(other),
            });
            assert_eq!(
                end,
                Some(EngineStep::HoldForUser(PauseReason::RecoveryExhausted))
            );
            assert_eq!(replay.round.goals.quota_remaining().remove, 1);
        }
    }
}

#[test]
fn removal_exit_rechecks_one_missing_button_frame_before_giving_up() {
    for restore in [false, true] {
        let mut replay = Replay::new();
        replay.event(true);
        let ready = removal_list();
        replay.action(PageId::Removal, None, &ready, ActionTag::RemovalSafeSkip);
        for _ in 0..11 {
            assert!(matches!(
                replay.frame(PageId::Removal, None, &ready),
                EngineStep::Wait(_)
            ));
        }
        let mut unread = ready.clone();
        unread.cards.skip_ready = Some(false);
        assert!(matches!(
            replay.frame(PageId::Removal, None, &unread),
            EngineStep::Recover(intent) if intent.reason == Recovery::RecheckFrame && intent.ticket.is_none()
        ));
        if restore {
            replay.action(PageId::Removal, None, &ready, ActionTag::RemovalSafeSkip);
        } else {
            assert_eq!(
                replay.frame(PageId::Removal, None, &unread),
                EngineStep::HoldForUser(PauseReason::ActionNeedsUser)
            );
        }
        assert_eq!(replay.round.goals.quota_remaining().remove, 1);
    }
}

#[test]
fn removal_skip_retries_once_on_the_same_visit_even_across_its_confirmation() {
    for prompt in [false, true] {
        let mut replay = Replay::new();
        let blank = RoundObservation::default();
        let list = removal_list();
        replay.event(true);
        let first = replay.action(PageId::Removal, None, &list, ActionTag::RemovalSafeSkip);
        let first_at = replay.sequence * 250;
        if prompt {
            replay.action(
                PageId::Confirmation,
                Some(1),
                &blank,
                ActionTag::DismissModal,
            );
        }
        let second = replay.action(PageId::Removal, None, &list, ActionTag::RemovalSafeSkip);
        assert!(replay.sequence * 250 >= first_at + 3000);
        assert_eq!(second.visit, first.visit);
        assert_eq!(second.input, first.input);
        if prompt {
            replay.action(
                PageId::Confirmation,
                Some(1),
                &blank,
                ActionTag::DismissModal,
            );
        }
        let end = (0..24).find_map(|_| match replay.frame(PageId::Removal, None, &list) {
            EngineStep::Wait(_) => None,
            other => Some(other),
        });
        assert_eq!(
            end,
            Some(EngineStep::HoldForUser(PauseReason::ActionNeedsUser))
        );
        assert!(replay.round.routes.events.removal().unwrap().entered);
        assert_eq!(replay.round.goals.quota_remaining().remove, 1);
    }
}

#[test]
fn removal_skip_refused_delivery_can_retry_but_unknown_delivery_cannot_double_send() {
    let mut replay = Replay::new();
    let list = removal_list();
    replay.event(true);
    let first = replay.action_with_delivery(
        PageId::Removal,
        None,
        &list,
        ActionTag::RemovalSafeSkip,
        DeliveryReport::NotSent,
    );
    let first_at = replay.sequence * 250;
    let uncertain = replay.action_with_delivery(
        PageId::Removal,
        None,
        &list,
        ActionTag::RemovalSafeSkip,
        DeliveryReport::DeliveryUnknown,
    );
    assert_eq!(first.visit, uncertain.visit);
    assert!(replay.sequence * 250 < first_at + 3000);
    let mut rechecked = false;
    for _ in 0..24 {
        match replay.frame(PageId::Removal, None, &list) {
            EngineStep::Wait(_) => {}
            EngineStep::Recover(intent) if intent.reason == Recovery::RecheckFrame => {
                rechecked = true;
            }
            EngineStep::HoldForUser(PauseReason::ActionNeedsUser) => {
                assert!(rechecked);
                assert_eq!(replay.round.goals.quota_remaining().remove, 1);
                return;
            }
            other => panic!("unexpected action after uncertain delivery: {other:?}"),
        }
    }
    panic!("removal never stopped after uncertain delivery");
}

fn removal_list() -> RoundObservation {
    let mut view = RoundObservation::default();
    view.cards.skip_ready = Some(true);
    view.cards.deck = Some(DeckEvidence {
        bottom: true,
        loaded: Some(true),
        removal_required: Some(1),
        removal_selected: Some(0),
        ..Default::default()
    });
    view
}

#[test]
fn event_removal_skip_releases_the_lock_before_treasury_equipment() {
    let mut replay = Replay::new();
    let blank = RoundObservation::default();
    let list = removal_list();
    replay.event(true);
    replay.action(PageId::Removal, None, &list, ActionTag::RemovalSafeSkip);
    replay.action(
        PageId::Confirmation,
        Some(1),
        &blank,
        ActionTag::DismissModal,
    );
    for _ in 0..2 {
        assert!(matches!(
            replay.frame(PageId::Removal, None, &list),
            EngineStep::Wait(_)
        ));
    }
    assert!(replay.round.routes.events.removal().unwrap().entered);
    replay.action(
        PageId::Settlement,
        None,
        &blank,
        ActionTag::SettlementContinue,
    );
    replay.event(false);
    let mut treasury = RoundObservation::default();
    for visible in [
        [Some(true), Some(true), Some(false)],
        [Some(false), Some(true), Some(false)],
    ] {
        treasury.route.event.treasury = Some(TreasuryWitness {
            layout: TreasuryLayout::Live,
            visible,
        });
        replay.action(PageId::Event, Some(3), &treasury, ActionTag::TreasuryPickup);
    }
    let mut gear = RoundObservation::default();
    gear.equipment.refine_ready = true;
    replay.action(
        PageId::EquipmentRecipient,
        Some(0),
        &gear,
        ActionTag::RefineFreeEquipment,
    );
    assert!(replay.round.routes.events.removal().is_none());
    assert_eq!(replay.round.goals.quota_remaining().remove, 1);
}

#[test]
fn manually_finished_removal_releases_later_card_confirmation_and_new_removal() {
    let mut replay = Replay::new();
    replay.event(true);
    let mut list = removal_list();
    for _ in 0..4 {
        assert!(matches!(
            replay.frame(PageId::Removal, None, &list),
            EngineStep::Wait(_)
        ));
    }
    replay
        .round
        .control(replay.sequence * 250 + 1, EngineEvent::Pause);
    replay
        .round
        .control(replay.sequence * 250 + 2, EngineEvent::Resume);
    let blank = RoundObservation::default();
    replay.frame(PageId::Settlement, None, &blank);
    assert!(replay.round.rewards.cards.removal_in_progress());
    replay.action(
        PageId::Settlement,
        None,
        &blank,
        ActionTag::SettlementContinue,
    );
    let mut card = RoundObservation::default();
    card.cards.offered[0] = CardIdentity::Named("拦截".into());
    card.cards.confirm_ready = Some(true);
    replay.action(PageId::CardOffer, Some(0), &card, ActionTag::SelectCard);
    replay.action(
        PageId::CardOffer,
        Some(0),
        &card,
        ActionTag::SimpleRewardConfirm,
    );
    card.recipient.free_ready = Some(true);
    let selected = replay.action(PageId::CardRecipient, Some(1), &card, ActionTag::SelectCard);
    assert_eq!(selected.input, InputCommand::Tap([832, 215].into()));
    replay.event(true);
    list.cards.deck.as_mut().unwrap().presets.push(DeckCard {
        id: DeckCardId {
            row: 0,
            column: 0,
            preset: true,
        },
        pin: [250, 220].into(),
        selected: Some(false),
        title: Some("预设卡".into()),
    });
    replay.action(PageId::Removal, None, &list, ActionTag::SelectCard);
    assert_eq!(replay.round.goals.quota_remaining().remove, 1);
}
