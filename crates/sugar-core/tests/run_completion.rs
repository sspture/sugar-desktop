use sugar_core::{
    ActionIntent, ActionTag, DeliveryReport, EngineConfig, EngineEvent, EngineStep, EventQuotas,
    FrameSnapshot, GearSlot, GoalActor, GoalConfig, GoalFact, GoalKind, GoalLedger, GoalReceipt,
    GoalSection, GoalTarget, InputCommand, LogicalPoint, PageId,
    codex_entry::CodexDetails,
    entry::{EntryStop, RoundOutcome, TeamMode},
    opening_neutral::{NeutralMetadata, NeutralRarity},
    round::{Round, RoundConfig, RoundObservation},
    route_events::{EventIdentity, EventOption, OpeningPolicy},
    route_map::FloorProgress,
    rules_common::{CheckpointObservation, ResultOutcome, StorageDisposition},
    season_s4::{DesireKind, DesireTarget},
    seasons::Season,
};

struct Replay {
    round: Round,
    sequence: u64,
}

impl Replay {
    fn new(config: RoundConfig, targets: Vec<GoalTarget>) -> Self {
        Self {
            round: Round::new(
                EngineConfig::default(),
                config,
                GoalLedger::new(GoalConfig {
                    actor: GoalActor::Middle,
                    section: GoalSection::FullFlow,
                    opening_chapter: false,
                    linked_s3: false,
                    targets,
                    quotas: EventQuotas::default(),
                }),
                0,
            ),
            sequence: 0,
        }
    }

    fn observe(
        &mut self,
        page: PageId,
        subtype: Option<u16>,
        view: &RoundObservation,
    ) -> EngineStep {
        self.sequence += 1;
        let now = self.sequence * 600;
        let frame = FrameSnapshot {
            subtype,
            ..FrameSnapshot::known(self.sequence, page)
        };
        self.round.on_frame(now, frame, view).engine
    }

    fn send(
        &mut self,
        page: PageId,
        subtype: Option<u16>,
        view: &RoundObservation,
        tag: ActionTag,
    ) -> ActionIntent {
        self.send_with_report(page, subtype, view, tag, DeliveryReport::Sent)
    }

    fn send_with_report(
        &mut self,
        page: PageId,
        subtype: Option<u16>,
        view: &RoundObservation,
        tag: ActionTag,
        report: DeliveryReport,
    ) -> ActionIntent {
        for _ in 0..8 {
            match self.observe(page, subtype, view) {
                EngineStep::Act(intent) => {
                    assert_eq!(intent.action, tag, "{page:?}");
                    self.round.control(
                        self.sequence * 600 + 1,
                        EngineEvent::Delivery(intent.attempt, report),
                    );
                    return intent;
                }
                EngineStep::Wait(_) => continue,
                other => panic!("expected {tag:?} on {page:?}, got {other:?}"),
            }
        }
        panic!("no {tag:?} on {page:?}")
    }

    fn begin(&mut self) {
        let mut view = RoundObservation::default();
        view.entry.mode = Some(TeamMode::Normal);
        view.entry.team_storage = Some(true);
        self.send(PageId::Formation, None, &view, ActionTag::TeamEnter);
        view.route.floor = Some(FloorProgress::BeforeFinalBoss);
        for _ in 0..2 {
            assert!(matches!(
                self.observe(PageId::Battle, None, &view),
                EngineStep::Wait(_)
            ));
        }
        assert!(self.round.common.flow.boss);
    }

    fn finish_boss(&mut self) {
        let mut view = RoundObservation::default();
        view.common.checkpoint = CheckpointObservation::Reached(4);
        self.send(
            PageId::CheckpointNotice,
            None,
            &view,
            ActionTag::CheckpointConfirm,
        );
        view.common.result = ResultOutcome::Normal;
        self.send(
            PageId::ExplorationResult,
            None,
            &view,
            ActionTag::ExplorationResultContinue,
        );
        assert!(self.round.common.flow.cleared && self.round.common.flow.result);
    }

    fn warehouse(&mut self, row: Option<bool>) -> Option<StorageDisposition> {
        let mut view = RoundObservation::default();
        view.common.storage.removable = [row, Some(false), Some(false)];
        self.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
        self.round.common.storage_disposition()
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.observe(PageId::Formation, None, &RoundObservation::default());
        }
    }
}

fn config(requires_storage: bool) -> RoundConfig {
    let mut config = RoundConfig::default();
    config.entry.enabled = true;
    config.entry.track_full_flow = true;
    config.entry.requires_storage = requires_storage;
    config
}

fn registered_mayor() -> RoundConfig {
    use sugar_core::entry::{CultivationTarget, FormationSlot, RegisteredFormation};
    let mut cfg = config(true);
    let mayor = CultivationTarget::from_name("海德玛丽").unwrap();
    cfg.entry.auto_character = Some(mayor);
    cfg.entry.formation_slot = Some(FormationSlot::Middle);
    cfg.entry.chapter = sugar_core::entry::Chapter::Season;
    cfg.entry.registered_formation = RegisteredFormation::new(
        ["九", "海德玛丽", "罗丝薇瑟"].map(CultivationTarget::from_name),
        mayor,
    );
    cfg
}

#[test]
fn registered_cultivation_starts_on_home_route_or_recipient_and_handles_team_conflict() {
    use sugar_core::{
        PauseReason,
        entry::{CultivationSource, FormationJob::*},
    };
    let mut cfg = registered_mayor();
    cfg.recipient.enabled = true;
    let mut reward = RoundObservation::default();
    reward.recipient.exempt = true;
    let check_recipient = |run: &mut Replay| {
        let select = run.send(
            PageId::CardRecipient,
            Some(1),
            &reward,
            ActionTag::SelectCard,
        );
        assert_eq!(select.input, InputCommand::Tap(LogicalPoint::new(832, 535)));
    };
    for initial in [None, Some(PageId::Home), Some(PageId::Route)] {
        let mut run = Replay::new(cfg.clone(), vec![]);
        assert_eq!(
            run.round.cultivation_position().unwrap().source,
            CultivationSource::RegisteredFormation
        );
        assert_eq!(run.round.config.recipient.actor, GoalActor::Bottom);
        assert_eq!(run.round.config.equipment.actor, GoalActor::Bottom);
        assert_eq!(run.round.config.cards.actor, Some(GoalActor::Bottom));
        assert_eq!(run.round.config.power.actor, Some(GoalActor::Bottom));
        assert_eq!(run.round.config.season.s4.actor, Some(GoalActor::Bottom));
        if initial == Some(PageId::Home) {
            run.send(
                PageId::Home,
                None,
                &RoundObservation::default(),
                ActionTag::HomeOpen,
            );
        } else if let Some(page) = initial {
            assert!(!matches!(
                run.observe(page, None, &RoundObservation::default()),
                EngineStep::HoldForUser(_)
            ));
        }
        check_recipient(&mut run);
        assert_eq!(run.round.qualified_saves(), 0);
    }

    for jobs in [
        [None; 3],
        [Some(Guardian), None, Some(Vanguard)],
        [Guardian, Ranger, Vanguard].map(Some),
    ] {
        let mut run = Replay::new(cfg.clone(), vec![]);
        run.round.entry.accept_verified_team();
        let mut formation = RoundObservation::default();
        formation.entry.mode = Some(TeamMode::Normal);
        formation.entry.team_storage = Some(true);
        formation.entry.jobs = jobs;
        run.send(PageId::Formation, None, &formation, ActionTag::TeamEnter);
        assert_eq!(run.round.goals.actor(), GoalActor::Bottom);
    }
    let mut run = Replay::new(cfg.clone(), vec![]);
    run.round.entry.accept_verified_team();
    run.round.choose_cultivation(GoalActor::Middle);
    let mut formation = RoundObservation::default();
    formation.entry.mode = Some(TeamMode::Normal);
    formation.entry.team_storage = Some(true);
    // The non-target slot can contradict the registration even if other icons are unread.
    formation.entry.jobs = [Some(Controller), None, None];
    let pause = (0..4)
        .map(|_| run.observe(PageId::Formation, None, &formation))
        .find(|step| !matches!(step, EngineStep::Wait(_)))
        .unwrap();
    assert!(matches!(
        pause,
        EngineStep::HoldForUser(PauseReason::FormationBlocked(_))
    ));
    formation.entry.jobs = [Guardian, Ranger, Vanguard].map(Some);
    run.round
        .control(run.sequence * 600 + 1, EngineEvent::Resume);
    run.send(PageId::Formation, None, &formation, ActionTag::TeamEnter);
    assert_eq!(run.round.goals.actor(), GoalActor::Middle);
    assert_eq!(
        run.round.cultivation_position().unwrap().source,
        CultivationSource::TemporaryManual
    );
    let initial = Replay::new(cfg, vec![]).round.goals;
    run.round.restart(run.sequence * 600 + 1, &initial);
    assert_eq!(run.round.goals.actor(), GoalActor::Bottom);
    assert_eq!(
        run.round.cultivation_position().unwrap().source,
        CultivationSource::RegisteredFormation
    );
    check_recipient(&mut run);

    use sugar_core::entry::{CultivationTarget, FormationSlot, RegisteredFormation};
    let mut switched = run.round.config.clone();
    let other = CultivationTarget::from_name("九").unwrap();
    switched.entry.auto_character = Some(other);
    switched.entry.formation_slot = Some(FormationSlot::Left);
    switched.entry.registered_formation = RegisteredFormation::new(
        ["九", "海德玛丽", "罗丝薇瑟"].map(CultivationTarget::from_name),
        other,
    );
    run.round.restart_with_config(
        run.sequence * 600 + 1,
        EngineConfig::default(),
        switched,
        initial,
    );
    let choose = run.send(
        PageId::CardRecipient,
        Some(1),
        &reward,
        ActionTag::SelectCard,
    );
    assert_eq!(choose.input, InputCommand::Tap(LogicalPoint::new(832, 215)));
}

#[test]
fn two_registered_rounds_assign_equipment_and_keep_only_the_actual_cultivation_slot() {
    use sugar_core::{
        GearQuality,
        reward_equipment::{EngravingRead, GearEvidence, GearIdentity},
        rules_common::StorageResult,
    };
    let mut cfg = registered_mayor();
    cfg.entry.qualified_saves = 2;
    cfg.recipient.enabled = true;
    cfg.equipment.enabled = true;
    let mut run = Replay::new(
        cfg,
        vec![GoalTarget::collection(
            GoalKind::Gear(GearSlot::Weapon),
            "混沌之识",
            vec!["混沌之识".into()],
            1,
            true,
        )],
    );
    run.send(
        PageId::SeasonList,
        None,
        &RoundObservation::default(),
        ActionTag::SeasonEnter,
    );
    for n in 1..=2 {
        run.begin();
        let mut reward = RoundObservation::default();
        reward.equipment.recipient = GearEvidence {
            identity: GearIdentity::Known,
            slot: Some(GearSlot::Weapon),
            name: Some("混沌之识".into()),
            quality: Some(GearQuality::Mythic),
            mark: EngravingRead::Blank,
        };
        reward.equipment.refine_ready = true;
        reward.equipment.empty_actors = Some([true; 3]);
        let pick = run.send(
            PageId::EquipmentRecipient,
            None,
            &reward,
            ActionTag::SelectCard,
        );
        assert_eq!(pick.input, InputCommand::Tap(LogicalPoint::new(807, 535)));
        reward.recipient.selected[2] = Some(true);
        reward.recipient.free_ready = Some(true);
        run.send(
            PageId::EquipmentRecipient,
            None,
            &reward,
            ActionTag::FreeRewardConfirm,
        );
        let mut receipt = RoundObservation::default();
        receipt.recipient.readback.purchase_gear = Some((GearSlot::Weapon, "混沌之识".into()));
        for _ in 0..3 {
            run.observe(PageId::ItemReceipt, None, &receipt);
        }
        assert_eq!(
            run.round
                .goals
                .worn_gear(GearSlot::Weapon)
                .unwrap()
                .name
                .as_str(),
            "混沌之识"
        );
        run.finish_boss();
        let mut warehouse = three_slots(2);
        for i in 0..2 {
            let deletion = run.send(
                PageId::StorageList,
                None,
                &warehouse,
                ActionTag::StorageDelete,
            );
            assert_eq!(
                deletion.input,
                InputCommand::Tap(warehouse.common.storage.delete_points[i].unwrap())
            );
            warehouse.common.storage.removable[i] = Some(false);
        }
        run.send(
            PageId::StorageList,
            None,
            &warehouse,
            ActionTag::StorageContinue,
        );
        run.settle();
        assert_eq!(run.round.qualified_saves(), n);
        assert_eq!(
            run.round.entry.settlement().unwrap().storage,
            Some(StorageResult::Qualified)
        );
    }
    assert_eq!(run.round.entry.stop, Some(EntryStop::QualifiedSaves(2)));

    let mut cold = Replay::new(registered_mayor(), vec![]);
    let mut warehouse = three_slots(2);
    for i in 0..3 {
        let deletion = cold.send(
            PageId::StorageList,
            None,
            &warehouse,
            ActionTag::StorageDelete,
        );
        assert_eq!(
            deletion.input,
            InputCommand::Tap(warehouse.common.storage.delete_points[i].unwrap())
        );
        warehouse.common.storage.removable[i] = Some(false);
    }
    cold.send(
        PageId::StorageList,
        None,
        &warehouse,
        ActionTag::StorageContinue,
    );
    cold.settle();
    assert_eq!(cold.round.qualified_saves(), 0);
    assert_eq!(cold.round.entry.completed_rounds(), 0);
}

#[test]
fn recommended_season_requires_verified_entrance_and_reuses_it_on_restart() {
    use sugar_core::entry::{CultivationTarget, FormationJob, FormationSlot};
    let mut cfg = config(true);
    cfg.entry.auto_character = CultivationTarget::from_name("达莉安");
    cfg.entry.formation_slot = Some(FormationSlot::Middle);
    let pending = RoundObservation::default();
    let mut formation = RoundObservation::default();
    formation.entry.mode = Some(TeamMode::Normal);
    formation.entry.team_storage = Some(true);
    formation.entry.jobs = [
        FormationJob::Mystic,
        FormationJob::Hunter,
        FormationJob::Ranger,
    ]
    .map(Some);
    let mut run = Replay::new(cfg.clone(), vec![]);
    run.send(
        PageId::Formation,
        None,
        &formation,
        ActionTag::WaypointReturn,
    );
    let mut old = config(true);
    old.entry.chapter = sugar_core::entry::Chapter::Zero;
    let mut run = Replay::new(old, vec![]);
    for _ in 0..2 {
        assert!(matches!(
            run.observe(PageId::Formation, None, &formation),
            EngineStep::Wait(_)
        ));
    }
    let goals = run.round.goals.clone();
    run.round.restart_with_config(
        run.sequence * 600 + 2,
        EngineConfig::default(),
        cfg.clone(),
        goals,
    );
    run.send(
        PageId::Formation,
        None,
        &formation,
        ActionTag::WaypointReturn,
    );
    run.send(PageId::Home, None, &pending, ActionTag::HomeOpen);
    run.send(
        PageId::SeasonActivity,
        None,
        &pending,
        ActionTag::EnterSeason,
    );
    run.send_with_report(
        PageId::SeasonList,
        None,
        &pending,
        ActionTag::SeasonEnter,
        DeliveryReport::NotSent,
    );
    run.send(
        PageId::Formation,
        None,
        &formation,
        ActionTag::WaypointReturn,
    );
    run.send(PageId::SeasonList, None, &pending, ActionTag::SeasonEnter);
    run.send(PageId::Formation, None, &formation, ActionTag::TeamEnter);
    run.observe(PageId::Route, None, &pending);
    run.observe(PageId::Route, None, &pending);
    run.send(PageId::Formation, None, &formation, ActionTag::TeamEnter);
    let goals = run.round.goals.clone();
    run.round.restart_with_config(
        run.sequence * 600 + 2,
        EngineConfig::default(),
        cfg.clone(),
        goals.clone(),
    );
    run.send(PageId::Formation, None, &formation, ActionTag::TeamEnter);

    // A different chapter is not authorized by the remembered season entry.
    cfg.entry.chapter = sugar_core::entry::Chapter::Zero;
    run.round
        .restart_with_config(run.sequence * 600 + 2, EngineConfig::default(), cfg, goals);
    run.send(
        PageId::Formation,
        None,
        &formation,
        ActionTag::WaypointReturn,
    );
}

#[test]
fn season_entry_proof_cannot_come_from_a_manual_formation_or_stale_filters() {
    use sugar_core::{
        codex_affixes::{AffixExclusions, AffixFamily, AffixThresholds},
        entry::{CultivationTarget, FormationJob, FormationSlot},
    };
    let mut cfg = config(true);
    cfg.entry.auto_character = CultivationTarget::from_name("达莉安");
    cfg.entry.formation_slot = Some(FormationSlot::Middle);
    cfg.codex.season_minimum_pt = 140;
    let mut formation = RoundObservation::default();
    formation.entry.team_storage = Some(true);
    formation.entry.mode = Some(TeamMode::Normal);
    formation.entry.jobs = [
        FormationJob::Mystic,
        FormationJob::Hunter,
        FormationJob::Ranger,
    ]
    .map(Some);
    let mut season = RoundObservation::default();
    season.codex.season_pt = Some(160);
    let mut legacy = cfg.clone();
    legacy.entry.auto_character = None;
    legacy.entry.formation_slot = None;
    let mut run = Replay::new(legacy, vec![]);
    for _ in 0..2 {
        assert!(matches!(
            run.observe(PageId::Formation, None, &formation),
            EngineStep::Wait(_)
        ));
    }
    let ledger = run.round.goals.clone();
    run.round.restart_with_config(
        run.sequence * 600 + 2,
        EngineConfig::default(),
        cfg.clone(),
        ledger,
    );
    run.send(
        PageId::Formation,
        None,
        &formation,
        ActionTag::WaypointReturn,
    );

    for case in 0..5 {
        let mut run = Replay::new(cfg.clone(), vec![]);
        run.send(PageId::SeasonList, None, &season, ActionTag::SeasonEnter);
        for _ in 0..2 {
            assert!(matches!(
                run.observe(PageId::Formation, None, &formation),
                EngineStep::Wait(_)
            ));
        }
        let mut next = cfg.clone();
        match case {
            0 => {}
            1 => next.codex.season_minimum_pt = 170,
            2 => next.codex.season_requirements = AffixThresholds::new([(AffixFamily::Elite, 2)]),
            3 => next.codex.season_exclusions = AffixExclusions::new([(AffixFamily::Elite, 2)]),
            // Editing the unused Zero profile must not affect a verified season entrance.
            4 => next.codex.codex_minimum_pt = 170,
            _ => unreachable!(),
        }
        let ledger = run.round.goals.clone();
        run.round.restart_with_config(
            run.sequence * 600 + 2,
            EngineConfig::default(),
            next,
            ledger,
        );
        let expected = if matches!(case, 0 | 4) {
            ActionTag::TeamEnter
        } else {
            ActionTag::WaypointReturn
        };
        run.send(PageId::Formation, None, &formation, expected);
    }
}

#[test]
fn u01_opening_plan_uses_new_codex_after_a_saved_run() {
    use sugar_core::{codex_entry::StorageClass, strategy::BuildPlan};
    for element in [3, 0, 5] {
        let mut cfg = codex_quota(0, GoalSection::FullFlow);
        cfg.entry.continue_after_goal = true;
        cfg.cards.enabled = true;
        cfg.routes.event.opening_policy = OpeningPolicy::NeutralCard;
        cfg.neutral.configured.insert(
            "环绕之光".into(),
            NeutralMetadata {
                id: "target".into(),
                tag: "ds05".into(),
                rarity: NeutralRarity::Legend,
            },
        );
        cfg.entered_codex = Some(CodexDetails {
            map: Some(1),
            element: Some(5),
        });
        let mut replay = Replay::new(
            cfg,
            vec![GoalTarget::cards(&[("环绕之光".into(), 1, true)]).unwrap()],
        );
        replay.begin();
        replay
            .round
            .goals
            .receive(GoalReceipt {
                id: "first".into(),
                actor: Some(GoalActor::Middle),
                confirmed: true,
                fact: GoalFact::Card("环绕之光".into()),
            })
            .unwrap();
        replay.finish_boss();
        replay.warehouse(Some(true));
        let mut view = RoundObservation::default();
        let details = CodexDetails {
            map: Some(1),
            element: Some(element),
        };
        for card in &mut view.codex.candidates {
            card.storage = StorageClass::Ordinary;
            card.details = details;
        }
        replay.send(
            PageId::CodexReward,
            None,
            &view,
            ActionTag::CodexRewardSelect,
        );
        view.codex.candidates[1].highlighted = Some(true);
        replay.send(PageId::CodexReward, None, &view, ActionTag::CodexFreeClaim);
        view.codex.selected_slot = Some(1);
        view.codex.slot_empty = Some(false);
        view.codex.slot_enter_ready = Some(true);
        view.codex.slot_details = details;
        for _ in 0..2 {
            replay.observe(PageId::CodexSlot, None, &view);
        }
        replay.send(PageId::CodexSlot, None, &view, ActionTag::CodexEnter);
        view.entry.mode = Some(TeamMode::Normal);
        view.entry.team_storage = Some(true);
        replay.send(PageId::Formation, None, &view, ActionTag::TeamEnter);
        for _ in 0..2 {
            replay.observe(PageId::OpeningDestiny, None, &RoundObservation::default());
        }
        assert_eq!(
            BuildPlan::from_round(&replay.round).focus,
            if element == 5 {
                "开局刷「环绕之光」"
            } else {
                "本局不开局刷卡"
            }
        );
    }
}

fn card_target() -> GoalTarget {
    GoalTarget::collection(GoalKind::Card, "梦之边境", vec!["梦之边境".into()], 1, true)
}

fn receive_card(replay: &mut Replay) {
    replay
        .round
        .goals
        .receive(GoalReceipt {
            id: "result-card".into(),
            actor: Some(GoalActor::Middle),
            confirmed: true,
            fact: GoalFact::Card("梦之边境".into()),
        })
        .unwrap();
}

fn free_card_run() -> (Replay, RoundObservation) {
    let mut cfg = config(true);
    cfg.entry.continue_after_goal = true;
    cfg.recipient.enabled = true;
    cfg.recipient.actor = GoalActor::Middle;
    cfg.common.save_cleared_runs = true;
    let goal = GoalTarget::collection(GoalKind::Card, "拦截", vec!["拦截".into()], 2, true);
    let mut r = Replay::new(cfg, vec![goal]);
    r.begin();
    let mut view = RoundObservation::default();
    view.recipient.held_card = Some(sugar_core::reward_handlers::RecipientTarget::card(
        GoalActor::Middle,
        vec![GoalFact::Card("拦截".into())],
    ));
    view.recipient.card_title = Some("拦截".into());
    view.recipient.free_ready = Some(true);
    (r, view)
}

#[test]
fn free_card_retry_settles_only_this_assignment_and_resets_next_round() {
    use ActionTag::{FreeRewardConfirm, SelectCard};
    use DeliveryReport::{DeliveryUnknown, NotSent, Sent};
    use PageId::CardRecipient;
    use sugar_core::{GoalStatus, rules_common::StorageResult};

    for (earlier, missed, expected, storage) in [
        (None, false, 1, Some(StorageResult::Kept)),
        (None, true, 1, Some(StorageResult::Kept)),
        (Some(Sent), false, 2, Some(StorageResult::Qualified)),
        (Some(DeliveryUnknown), false, 1, None),
    ] {
        let (mut r, mut view) = free_card_run();
        let mut receipts = 0;
        for (retry, report) in [(false, earlier), (true, Some(Sent))] {
            let Some(report) = report else { continue };
            view.recipient.selected[1] = Some(false);
            r.send(CardRecipient, Some(1), &view, SelectCard);
            view.recipient.selected[1] = Some(true);
            let first =
                r.send_with_report(CardRecipient, Some(1), &view, FreeRewardConfirm, report);
            let last = if retry {
                if missed {
                    r.send_with_report(CardRecipient, Some(1), &view, FreeRewardConfirm, NotSent);
                    assert!(!r.round.goals.progress_known(GoalKind::Card));
                }
                let next = r.send(CardRecipient, Some(1), &view, FreeRewardConfirm);
                assert_eq!(first.visit, next.visit);
                assert_ne!(first.transaction, next.transaction);
                assert!(!r.round.goals.progress_known(GoalKind::Card));
                next
            } else {
                first
            };
            for _ in 0..4 {
                if let EngineStep::Collected(token) =
                    r.observe(PageId::Story, None, &RoundObservation::default())
                {
                    assert_eq!(Some(token.transaction), last.transaction);
                    receipts += 1;
                }
            }
        }
        assert_eq!(receipts, expected);
        assert_eq!(
            r.round
                .goals
                .target_receipt_count(GoalKind::Card, &"拦截".into()),
            expected
        );
        assert_eq!(
            r.round.goals.progress_known(GoalKind::Card),
            storage.is_some()
        );
        assert_eq!(
            r.round.goals.progress_rows()[0].remaining,
            storage.map(|_| 2 - expected)
        );
        assert_eq!(
            r.round.goals.status(),
            match storage {
                None => GoalStatus::Unverified,
                Some(StorageResult::Qualified) => GoalStatus::Collected,
                _ => GoalStatus::Running,
            }
        );
        r.finish_boss();
        assert_eq!(r.warehouse(Some(true)), Some(StorageDisposition::Keep));
        r.settle();
        assert_eq!(r.round.entry.settlement().unwrap().storage, storage);
        r.begin();
        assert!(r.round.goals.progress_known(GoalKind::Card));
        assert_eq!(r.round.goals.progress_rows()[0].remaining, Some(2));
    }
}

#[test]
fn free_card_retry_cancellation_resolves_the_claim_but_a_conflicting_title_cannot() {
    use PageId::CardRecipient;
    for cancel in [true, false] {
        let (mut r, mut view) = free_card_run();
        r.send(CardRecipient, Some(1), &view, ActionTag::SelectCard);
        view.recipient.selected[1] = Some(true);
        r.send(CardRecipient, Some(1), &view, ActionTag::FreeRewardConfirm);
        if !cancel {
            view.recipient.card_title = Some("沉思".into());
        }
        let retry = r.send(CardRecipient, Some(1), &view, ActionTag::FreeRewardConfirm);
        if cancel {
            r.round.control(
                r.sequence * 600 + 2,
                EngineEvent::VerifiedCancel(retry.transaction.unwrap()),
            );
        }
        for _ in 0..4 {
            r.observe(PageId::Story, None, &RoundObservation::default());
        }
        assert_eq!(
            r.round
                .goals
                .target_receipt_count(GoalKind::Card, &"拦截".into()),
            0
        );
        assert_eq!(r.round.goals.progress_known(GoalKind::Card), cancel);
        assert_eq!(
            r.round.goals.progress_rows()[0].remaining,
            cancel.then_some(2)
        );
    }
}

#[test]
fn e05_unverified_goals_are_neither_qualified_nor_a_verified_miss() {
    for limit in [0, 1] {
        let mut cfg = config(true);
        cfg.entry.continue_after_goal = false;
        cfg.entry.qualified_saves = limit;
        cfg.common.save_cleared_runs = limit == 1;
        let mut replay = Replay::new(cfg, vec![card_target()]);
        replay.begin();
        receive_card(&mut replay);
        replay.finish_boss();
        replay.round.goals.set_progress_unknown(true);
        assert_eq!(replay.warehouse(Some(true)), Some(StorageDisposition::Keep));
        replay.settle();
        let settled = replay.round.entry.settlement().unwrap();
        assert_eq!(settled.outcome, RoundOutcome::Completed);
        assert_eq!(settled.storage, None);
        assert_eq!(replay.round.qualified_saves(), 0);
        assert_eq!(replay.round.entry.stop, None);
        replay.begin();
        assert!(!replay.round.goals.progress_unknown());
        assert!(replay.round.goals.required_pending());
    }
}

#[test]
fn e05_worn_gear_correction_before_warehouse_return_revokes_qualification() {
    let mut cfg = config(true);
    cfg.entry.qualified_saves = 1;
    let slot = GearSlot::Armor;
    let mut replay = Replay::new(
        cfg,
        vec![GoalTarget::collection(
            GoalKind::Gear(slot),
            "金冠",
            vec!["金冠".into()],
            1,
            true,
        )],
    );
    replay.begin();
    let equip = |r: &mut Replay, name: &str| {
        r.round
            .goals
            .receive(GoalReceipt {
                id: name.into(),
                actor: Some(GoalActor::Middle),
                confirmed: true,
                fact: GoalFact::WornEquipment {
                    slot,
                    name: name.into(),
                    quality: None,
                    unknown: false,
                },
            })
            .unwrap();
    };
    equip(&mut replay, "金冠");
    replay.finish_boss();
    assert_eq!(replay.warehouse(Some(true)), Some(StorageDisposition::Keep));
    equip(&mut replay, "其他防具");
    assert!(replay.round.goals.required_pending());
    replay.settle();
    assert_eq!(
        replay.round.entry.settlement().unwrap().storage,
        Some(sugar_core::rules_common::StorageResult::Kept)
    );
    assert_eq!(replay.round.qualified_saves(), 0);
    assert_eq!(replay.round.entry.stop, None);
}

fn codex_quota(limit: u16, section: GoalSection) -> RoundConfig {
    use sugar_core::round::SeasonRunCohort;
    let mut cfg = config(true);
    cfg.entry.chapter = sugar_core::entry::Chapter::Zero;
    cfg.entry.qualified_saves = limit;
    cfg.codex.zero_chapter = true;
    cfg.codex.target = sugar_core::codex_entry::CodexTarget::Remembered { element: None };
    cfg.season.season = Season::S3;
    cfg.season_cohorts.push(SeasonRunCohort {
        season: Season::Unspecified,
        section,
        targets: Vec::new(),
        s3_linked: false,
        filter_free_map: false,
        engraving: false,
        mask: false,
        mask_marks: false,
        memory: false,
        collect_masks: false,
        prefer_engraving: false,
        shop_gear_first: false,
        desire: None,
        route_order: Vec::new(),
        route_order_mode: Default::default(),
        route_end: section.checkpoint().map(|_| FloorProgress::First),
        requires_storage: section == GoalSection::FullFlow,
    });
    cfg
}

#[test]
fn z02_restarting_twice_in_one_run_keeps_the_actual_codex_and_mask_target() {
    let mut cfg = codex_quota(0, GoalSection::FullFlow);
    cfg.season.season = Season::S5;
    let s3 = &mut cfg.season_cohorts[0];
    s3.season = Season::S3;
    s3.mask = true;
    s3.targets.push(mask_target());
    let mut r = Replay::new(cfg.clone(), vec![]);
    let fresh = r.round.goals.clone();
    let mut view = RoundObservation::default();
    view.codex.selected_slot = Some(2);
    view.codex.slot_empty = Some(false);
    view.codex.slot_enter_ready = Some(true);
    view.codex.slot_details = CodexDetails {
        map: Some(4),
        element: Some(3),
    };
    r.send(PageId::CodexSlot, None, &view, ActionTag::CodexEnter);
    view.entry.mode = Some(TeamMode::Normal);
    view.entry.team_storage = Some(true);
    r.send(PageId::Formation, None, &view, ActionTag::TeamEnter);
    for page in [PageId::Battle, PageId::Route] {
        for _ in 0..3 {
            assert!(matches!(r.observe(page, None, &view), EngineStep::Wait(_)));
        }
        assert_eq!(r.round.entry.last_business(), Some(page));
        r.round.restart_with_config(
            r.sequence * 600 + 1,
            EngineConfig::default(),
            cfg.clone(),
            fresh.clone(),
        );
        assert_eq!(r.round.config.run_season(), Season::S3);
        assert_eq!(r.round.config.entered_codex, Some(view.codex.slot_details));
        assert!(r.round.config.power.mask_enabled);
        assert_eq!(r.round.goals.item(GoalKind::Mask).unwrap().remaining(), 1);
    }
}

#[test]
fn z02_home_ends_the_previous_codex_even_before_team_enter() {
    for (home, switch) in [
        (PageId::Home, true),
        (PageId::HomeAlternate, true),
        (PageId::Home, false),
    ] {
        let cfg = codex_quota(0, GoalSection::FullFlow);
        let mut r = Replay::new(cfg.clone(), vec![]);
        let mut view = RoundObservation::default();
        view.codex.selected_slot = Some(0);
        view.codex.slot_empty = Some(false);
        view.codex.slot_enter_ready = Some(true);
        view.codex.slot_details = CodexDetails {
            map: Some(6),
            element: Some(1),
        };
        r.send(PageId::CodexSlot, None, &view, ActionTag::CodexEnter);
        for _ in 0..3 {
            assert!(matches!(
                r.observe(PageId::Formation, None, &view),
                EngineStep::Wait(_)
            ));
        }
        assert_eq!(r.round.config.run_season(), Season::S1);
        r.send(home, None, &view, ActionTag::HomeOpen);
        let mut next = cfg;
        if switch {
            next = config(false);
            next.season.season = Season::S5;
        }
        let expected = next.season.season;
        r.round.restart_with_config(
            r.sequence * 600 + 1,
            EngineConfig::default(),
            next,
            r.round.goals.clone(),
        );
        assert_eq!(r.round.config.run_season(), expected);
        assert_eq!(r.round.config.entered_codex, None);
    }
}

#[test]
fn z02_standalone_task_keeps_only_the_farm_entry_until_the_new_map_is_verified() {
    use sugar_core::{
        codex_entry::{CodexMap, CodexTarget},
        combat::{Strategy, TaskMode},
    };
    let mut cfg = codex_quota(0, GoalSection::FullFlow);
    cfg.codex.maps = ["旧地图", "新地图"]
        .map(|name| CodexMap {
            name: name.into(),
            fixed_element: None,
        })
        .to_vec();
    let mut view = RoundObservation::default();
    view.entry.mode = Some(TeamMode::Normal);
    view.entry.team_storage = Some(true);
    view.codex.selected_slot = Some(0);
    view.codex.slot_empty = Some(false);
    view.codex.slot_enter_ready = Some(true);
    view.codex.slot_details = CodexDetails {
        map: Some(1),
        element: Some(1),
    };
    let mut r = Replay::new(cfg.clone(), vec![card_target()]);
    r.send(PageId::CodexSlot, None, &view, ActionTag::CodexEnter);
    for _ in 0..3 {
        assert!(matches!(
            r.observe(PageId::Formation, None, &view),
            EngineStep::Wait(_)
        ));
    }
    assert_eq!(r.round.config.run_season(), Season::S1);
    r.round
        .restart(r.sequence * 600 + 1, &r.round.goals.clone());
    assert_eq!(r.round.config.entered_codex, Some(view.codex.slot_details));
    r.round.common.escape_requested = true;
    let fresh = Replay::new(config(false), vec![]).round.goals;
    for mode in [TaskMode::Assist, TaskMode::Sortie] {
        let mut standalone = RoundConfig::default();
        standalone.combat.mode = mode;
        standalone.combat.strategy = Strategy::Yuki;
        r.round.restart_with_config(
            r.sequence * 600 + 1,
            EngineConfig::default(),
            standalone,
            fresh.clone(),
        );
        assert!(r.round.config.entered_codex.is_none());
        assert!(!r.round.common.escape_requested);
        assert!(r.round.goals.item(GoalKind::Card).is_none());
    }
    cfg.codex.target = CodexTarget::Map(2);
    cfg.codex.regular_element = 4;
    r.round
        .restart_with_config(r.sequence * 600 + 2, EngineConfig::default(), cfg, fresh);
    assert!(r.round.config.entered_codex.is_none());
    assert_eq!(r.round.config.run_season(), Season::S3);
    assert!(r.round.goals.item(GoalKind::Card).is_none());
    assert!(!r.round.common.escape_requested);
    r.send(PageId::Formation, None, &view, ActionTag::WaypointReturn);
    r.send(PageId::Home, None, &view, ActionTag::HomeOpen);
    r.round
        .restart(r.sequence * 600 + 1, &r.round.goals.clone());
    r.send(PageId::EntryBranch, None, &view, ActionTag::BranchEntry);
    r.send(PageId::CodexSystem, None, &view, ActionTag::CodexOpen);
    view.codex.slot_details = CodexDetails {
        map: Some(2),
        element: Some(4),
    };
    r.send(PageId::CodexSlot, None, &view, ActionTag::CodexEnter);
    r.send(PageId::Formation, None, &view, ActionTag::TeamEnter);
    assert_eq!(r.round.config.run_map(), Some("新地图"));
    assert_eq!(r.round.config.run_season(), Season::S4);
}

#[test]
fn z03_late_formation_uses_only_an_enter_that_could_have_taken_effect() {
    use DeliveryReport::{DeliveryUnknown, NotSent, Sent};
    for (first, retry, back, end) in [
        (Sent, Sent, Sent, 8000),
        (Sent, Sent, NotSent, 8000),
        (Sent, Sent, DeliveryUnknown, 8000),
        (Sent, NotSent, Sent, 4500),
        (NotSent, Sent, Sent, 1500),
    ] {
        for element in [Some(0), Some(3), None] {
            let mut cfg = codex_quota(0, GoalSection::FullFlow);
            cfg.season.season = Season::S5;
            let mut replay = Replay::new(cfg, vec![]);
            let mut obs = RoundObservation::default();
            obs.codex.selected_slot = Some(2);
            obs.codex.slot_empty = Some(false);
            obs.codex.slot_enter_ready = Some(true);
            obs.codex.slot_details = CodexDetails {
                map: Some(4),
                element,
            };
            for ms in (0..=end + 2000).step_by(500) {
                let page = if ms <= end {
                    PageId::CodexSlot
                } else {
                    PageId::Formation
                };
                let step = replay
                    .round
                    .on_frame(ms, FrameSnapshot::known(ms + 1, page), &obs)
                    .engine;
                if ms > end {
                    continue;
                }
                let (tag, report) = match ms {
                    1500 => (ActionTag::CodexEnter, first),
                    4500 => (ActionTag::CodexEnter, retry),
                    8000 => (ActionTag::RecoveryBack, back),
                    _ => {
                        assert!(matches!(step, EngineStep::Wait(_)), "{ms} {step:?}");
                        continue;
                    }
                };
                let EngineStep::Act(a) = step else {
                    panic!("{ms} {step:?}")
                };
                assert_eq!(a.action, tag);
                replay
                    .round
                    .control(ms + 1, EngineEvent::Delivery(a.attempt, report));
            }
            assert_eq!(
                replay.round.config.entered_codex,
                (first == Sent).then_some(obs.codex.slot_details)
            );
        }
    }
}

#[test]
fn z03_direct_formation_uses_clear_slot_frames_while_enter_is_pending() {
    for element in [Some(3), Some(0), None] {
        let mut replay = Replay::new(codex_quota(0, GoalSection::FullFlow), vec![]);
        let mut obs = RoundObservation::default();
        obs.codex.selected_slot = Some(2);
        obs.codex.slot_empty = Some(false);
        obs.codex.slot_enter_ready = Some(true);
        obs.codex.slot_details.map = Some(4);
        replay.send(PageId::CodexSlot, None, &obs, ActionTag::CodexEnter);
        obs.codex.slot_details.element = element;
        for _ in 0..2 {
            assert!(matches!(
                replay.observe(PageId::CodexSlot, None, &obs),
                EngineStep::Wait(sugar_core::WaitReason::AwaitingEvidence)
            ));
        }
        for _ in 0..2 {
            let step = replay.observe(PageId::Formation, None, &RoundObservation::default());
            assert!(!matches!(step, EngineStep::Act(a) if a.action == ActionTag::CodexEnter));
        }
        assert_eq!(
            replay.round.config.entered_codex,
            Some(obs.codex.slot_details)
        );
    }
}

#[test]
fn z03_interrupted_or_empty_slot_does_not_fill_the_pending_element() {
    for (empty, network, overlay) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let mut replay = Replay::new(codex_quota(0, GoalSection::FullFlow), vec![]);
        let mut obs = RoundObservation::default();
        obs.codex.selected_slot = Some(2);
        obs.codex.slot_empty = Some(false);
        obs.codex.slot_enter_ready = Some(true);
        obs.codex.slot_details.map = Some(4);
        replay.send(PageId::CodexSlot, None, &obs, ActionTag::CodexEnter);
        obs.codex.slot_empty = Some(empty);
        obs.codex.slot_details.element = Some(3);
        replay.sequence += 1;
        let mut frame = FrameSnapshot::known(replay.sequence, PageId::CodexSlot);
        frame.flags.network_retry = network;
        frame.flags.overlay_incomplete = overlay;
        replay.round.on_frame(replay.sequence * 600, frame, &obs);
        for _ in 0..3 {
            replay.observe(PageId::Formation, None, &RoundObservation::default());
        }
        assert_eq!(
            replay.round.config.entered_codex,
            Some(CodexDetails {
                map: Some(4),
                element: None
            })
        );
    }
}

#[test]
fn z03_fill_a_late_element_only_for_the_same_visible_slot_and_map() {
    for (slot, map, element, expected) in [
        (Some(2), Some(4), Some(3), Some(3)),
        (Some(2), Some(4), Some(0), Some(0)),
        (Some(2), Some(4), None, None),
        (None, Some(4), Some(3), None),
        (Some(2), None, Some(3), None),
    ] {
        let mut replay = Replay::new(codex_quota(0, GoalSection::FullFlow), vec![]);
        let mut obs = RoundObservation::default();
        obs.codex.selected_slot = Some(2);
        obs.codex.slot_empty = Some(false);
        obs.codex.slot_enter_ready = Some(true);
        obs.codex.slot_details.map = Some(4);
        replay.send(PageId::CodexSlot, None, &obs, ActionTag::CodexEnter);
        obs.codex.selected_slot = slot;
        obs.codex.slot_details = CodexDetails { map, element };
        obs.codex.slot_enter_ready = Some(false);
        for _ in 0..6 {
            match replay.observe(PageId::CodexSlot, None, &obs) {
                EngineStep::Wait(_) => {}
                EngineStep::Act(a) if slot.is_none() && a.action == ActionTag::SelectCard => {
                    replay.round.control(
                        replay.sequence * 600 + 1,
                        EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                    );
                }
                step => panic!("{slot:?} {map:?} {step:?}"),
            }
        }
        for _ in 0..3 {
            replay.observe(PageId::Formation, None, &RoundObservation::default());
        }
        assert_eq!(
            replay.round.config.entered_codex,
            Some(CodexDetails {
                map: Some(4),
                element: expected
            })
        );
    }
}

#[test]
fn z03_leaving_or_changing_codex_before_formation_discards_old_facts() {
    for (page, slot, map, element) in [
        (PageId::CodexSystem, 2, 4, 3),
        (PageId::CodexSlot, 1, 4, 3),
        (PageId::CodexSlot, 2, 1, 3),
        (PageId::CodexSlot, 2, 4, 0),
    ] {
        let mut replay = Replay::new(codex_quota(0, GoalSection::FullFlow), vec![]);
        let mut obs = RoundObservation::default();
        obs.codex.selected_slot = Some(2);
        obs.codex.slot_empty = Some(false);
        obs.codex.slot_enter_ready = Some(true);
        obs.codex.slot_details = CodexDetails {
            map: Some(4),
            element: Some(3),
        };
        replay.send(PageId::CodexSlot, None, &obs, ActionTag::CodexEnter);
        obs.codex.selected_slot = Some(slot);
        obs.codex.slot_details = CodexDetails {
            map: Some(map),
            element: Some(element),
        };
        obs.codex.slot_enter_ready = Some(false);
        for _ in 0..6 {
            if let EngineStep::Act(a) = replay.observe(page, None, &obs) {
                assert_ne!(a.action, ActionTag::CodexEnter);
                replay.round.control(
                    replay.sequence * 600 + 1,
                    EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                );
            }
        }
        for _ in 0..5 {
            replay.observe(PageId::Formation, None, &RoundObservation::default());
        }
        assert_eq!(
            replay.round.config.entered_codex, None,
            "{page:?} {slot} {map} {element}"
        );
    }
}

#[test]
fn y04_unconfigured_codex_prompts_for_a_map_without_any_input() {
    use sugar_core::codex_entry::CodexTarget;
    for page in [
        PageId::CodexSystem,
        PageId::CodexSlot,
        PageId::CodexSynthesis,
        PageId::CodexChoice,
    ] {
        let mut cfg = codex_quota(0, GoalSection::FullFlow);
        cfg.codex.target = CodexTarget::Unconfigured;
        let mut replay = Replay::new(cfg, vec![]);
        let mut obs = RoundObservation::default();
        obs.codex.selected_slot = Some(0);
        obs.codex.slot_empty = Some(false);
        obs.codex.slot_enter_ready = Some(true);
        obs.codex.synthesis.ready = [Some(true); 2];
        let stopped = (0..10).find_map(|_| match replay.observe(page, None, &obs) {
            EngineStep::HoldForUser(sugar_core::PauseReason::CodexSlotBlocked(reason)) => {
                Some(reason)
            }
            EngineStep::Wait(_) => None,
            other => panic!("{other:?}"),
        });
        assert!(stopped.is_some_and(|reason| reason.contains("选择目标地图")));
    }
}

#[test]
fn z03_only_persistent_enter_rejection_stops_even_for_a_late_button() {
    for rejected in [1, 2, usize::MAX] {
        let mut replay = Replay::new(codex_quota(0, GoalSection::FullFlow), vec![]);
        let mut obs = RoundObservation::default();
        obs.codex.selected_slot = Some(2);
        obs.codex.slot_empty = Some(false);
        obs.codex.slot_details = CodexDetails {
            map: Some(4),
            element: Some(0),
        };
        let mut sent = false;
        let mut held = false;
        let mut count = 0;
        for ms in (0..=12000).step_by(250) {
            obs.codex.slot_enter_ready = Some(ms >= 6250);
            let page = if sent {
                PageId::Formation
            } else {
                PageId::CodexSlot
            };
            match replay
                .round
                .on_frame(ms, FrameSnapshot::known(ms + 1, page), &obs)
                .engine
            {
                _ if sent => {}
                EngineStep::Wait(_) => {}
                EngineStep::Act(a) => {
                    assert_eq!(a.action, ActionTag::CodexEnter);
                    count += 1;
                    sent = count > rejected;
                    let report = if sent {
                        DeliveryReport::Sent
                    } else {
                        DeliveryReport::NotSent
                    };
                    replay
                        .round
                        .control(ms + 1, EngineEvent::Delivery(a.attempt, report));
                }
                EngineStep::HoldForUser(sugar_core::PauseReason::CodexSlotBlocked(reason)) => {
                    assert!(reason.contains("发送"));
                    held = true;
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(count, rejected.min(2) + 1);
        assert_eq!(held, !sent);
        assert_eq!(
            replay.round.config.entered_codex,
            sent.then_some(obs.codex.slot_details)
        );
    }
}

#[test]
fn y05_slot_scroll_keeps_the_actual_season_and_checks_both_ends_before_entry() {
    use sugar_core::codex_affixes::{AffixEvidence, AffixFamily::*, AffixThresholds, VisibleAffix};
    for (required, excluded, minimum, scroll, expected) in [
        (vec![(Rage, 1)], vec![], 140, true, ActionTag::CodexEnter),
        (
            vec![(Armor, 2)],
            vec![(Loss, 1)],
            140,
            true,
            ActionTag::CodexEnter,
        ),
        (vec![], vec![(Rage, 1)], 140, true, ActionTag::CodexReplace),
        (vec![(Loss, 1)], vec![], 140, true, ActionTag::CodexReplace),
        (
            vec![],
            vec![(Elite, 3)],
            140,
            false,
            ActionTag::CodexReplace,
        ),
        (vec![], vec![(Loss, 1)], 150, false, ActionTag::CodexReplace),
        (vec![(Armor, 2)], vec![], 140, false, ActionTag::CodexEnter),
    ] {
        let mut cfg = codex_quota(0, GoalSection::FullFlow);
        cfg.codex.target = sugar_core::codex_entry::CodexTarget::Map(1);
        cfg.codex.maps = vec![sugar_core::codex_entry::CodexMap {
            name: "裁决之沼".into(),
            fixed_element: None,
        }];
        cfg.codex.regular_element = 5;
        cfg.codex.codex_minimum_pt = minimum;
        cfg.codex.codex_requirements = AffixThresholds::new(required);
        cfg.codex.codex_exclusions = AffixThresholds::new(excluded);
        let mut r = Replay::new(cfg, vec![]);
        let mut v = RoundObservation::default();
        r.send(PageId::CodexSystem, None, &v, ActionTag::CodexOpen);
        v.codex.selected_slot = Some(0);
        v.codex.slot_empty = Some(false);
        v.codex.slot_enter_ready = Some(true);
        let actual = CodexDetails {
            map: Some(1),
            element: Some(5),
        };
        v.codex.slot_details = actual;
        v.codex.slot_pt = Some(140);
        v.codex.slot_affixes = Some(AffixEvidence {
            visible: vec![
                VisibleAffix {
                    family: Armor,
                    tier: 2,
                },
                VisibleAffix {
                    family: Elite,
                    tier: 3,
                },
            ],
            unread_rows: 1,
            ..Default::default()
        });
        if scroll {
            r.send(PageId::CodexSlot, None, &v, ActionTag::Scroll);
            v.codex.slot_details = CodexDetails::default();
            v.codex.slot_pt = None;
            v.codex.slot_affixes = Some(AffixEvidence {
                visible: vec![
                    VisibleAffix {
                        family: Elite,
                        tier: 3,
                    },
                    VisibleAffix {
                        family: Rage,
                        tier: 1,
                    },
                ],
                bottom_clear: true,
                ..Default::default()
            });
        }
        r.send(PageId::CodexSlot, None, &v, expected);
        if expected == ActionTag::CodexEnter {
            for _ in 0..3 {
                r.observe(PageId::Formation, None, &RoundObservation::default());
            }
            assert_eq!(r.round.config.entered_codex, Some(actual));
        }
    }
}

#[test]
fn y05_slot_stuck_scroll_is_bounded_and_resume_keeps_the_confirmed_heading() {
    use sugar_core::codex_affixes::{AffixEvidence, AffixFamily::*, AffixThresholds, VisibleAffix};
    for report in [
        DeliveryReport::Sent,
        DeliveryReport::DeliveryUnknown,
        DeliveryReport::NotSent,
    ] {
        let mut cfg = codex_quota(0, GoalSection::FullFlow);
        cfg.codex.target = sugar_core::codex_entry::CodexTarget::Remembered { element: Some(5) };
        cfg.codex.codex_exclusions = AffixThresholds::new([(Loss, 1)]);
        let mut r = Replay::new(cfg, vec![]);
        let mut v = RoundObservation::default();
        v.codex.selected_slot = Some(0);
        v.codex.slot_empty = Some(false);
        v.codex.slot_enter_ready = Some(true);
        v.codex.slot_details = CodexDetails {
            map: Some(4),
            element: Some(5),
        };
        v.codex.slot_affixes = Some(AffixEvidence {
            visible: vec![VisibleAffix {
                family: Elite,
                tier: 3,
            }],
            unread_rows: 1,
            ..Default::default()
        });
        for second_visit in [false, true] {
            r.send(PageId::CodexSystem, None, &v, ActionTag::CodexOpen);
            r.send_with_report(PageId::CodexSlot, None, &v, ActionTag::Scroll, report);
            let result = (0..15)
                .map(|_| r.observe(PageId::CodexSlot, None, &v))
                .find(|step| !matches!(step, EngineStep::Wait(_)))
                .expect("bounded review");
            if second_visit {
                assert!(
                    matches!(
                        result,
                        EngineStep::HoldForUser(sugar_core::PauseReason::CodexSlotBlocked(_))
                    ),
                    "{report:?} {result:?}"
                );
            } else {
                let EngineStep::Act(back) = result else {
                    panic!("{report:?} {result:?}")
                };
                assert_eq!(back.action, ActionTag::RecoveryBack);
                r.round.control(
                    r.sequence * 600 + 1,
                    EngineEvent::Delivery(back.attempt, DeliveryReport::Sent),
                );
            }
        }
        r.sequence += 200;
        r.round.control(r.sequence * 600 + 1, EngineEvent::Resume);
        v.codex.slot_details.element = None;
        let bottom = v.codex.slot_affixes.as_mut().unwrap();
        bottom.bottom_clear = true;
        bottom.unread_rows = 0;
        r.send(PageId::CodexSlot, None, &v, ActionTag::CodexEnter);
    }
}

#[test]
fn y05_slot_resume_has_a_fresh_review_window_even_after_a_long_pause() {
    let mut r = Replay::new(codex_quota(0, GoalSection::FullFlow), vec![]);
    let mut v = RoundObservation::default();
    v.codex.selected_slot = Some(0);
    v.codex.slot_empty = Some(false);
    v.codex.slot_enter_ready = Some(true);
    for _ in 0..6 {
        r.observe(PageId::CodexSlot, None, &v);
    }
    r.round.control(r.sequence * 600 + 1, EngineEvent::Pause);
    r.sequence += 300;
    r.round.control(r.sequence * 600 + 1, EngineEvent::Resume);
    for _ in 0..4 {
        let step = r.observe(PageId::CodexSlot, None, &v);
        assert!(matches!(step, EngineStep::Wait(_)), "{step:?}");
    }
    v.codex.slot_details.map = Some(4);
    r.send(PageId::CodexSlot, None, &v, ActionTag::CodexEnter);
}

#[test]
fn z03_slot_deadline_uses_the_latest_frame_without_restarting_for_each_field() {
    for ready in [false, true] {
        let mut replay = Replay::new(codex_quota(0, GoalSection::FullFlow), vec![]);
        let mut obs = RoundObservation::default();
        obs.codex.selected_slot = Some(2);
        obs.codex.slot_empty = Some(false);
        for ms in (0..=6250).step_by(250) {
            obs.codex.slot_details.map = (ms >= 4000).then_some(4);
            obs.codex.slot_enter_ready = Some(ms < 4000 || (ready && ms == 6250));
            let step = replay
                .round
                .on_frame(ms, FrameSnapshot::known(ms + 1, PageId::CodexSlot), &obs)
                .engine;
            if ms < 6250 {
                assert!(matches!(step, EngineStep::Wait(_)), "{ms} {step:?}");
            } else {
                let EngineStep::Act(intent) = step else {
                    panic!("{step:?}")
                };
                assert_eq!(
                    intent.action,
                    if ready {
                        ActionTag::CodexEnter
                    } else {
                        ActionTag::RecoveryBack
                    }
                );
            }
        }
    }
}

#[test]
fn z03_enter_without_transition_uses_its_existing_retry_then_returns_once() {
    let mut replay = Replay::new(codex_quota(0, GoalSection::FullFlow), vec![]);
    let mut obs = RoundObservation::default();
    obs.codex.selected_slot = Some(2);
    obs.codex.slot_empty = Some(false);
    obs.codex.slot_enter_ready = Some(true);
    obs.codex.slot_details.map = Some(4);
    let mut actions = vec![];
    for _ in 0..30 {
        match replay.observe(PageId::CodexSlot, None, &obs) {
            EngineStep::Wait(_) => {}
            EngineStep::Act(intent) => {
                actions.push(intent.action);
                replay.round.control(
                    replay.sequence * 600 + 1,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
            }
            EngineStep::HoldForUser(sugar_core::PauseReason::CodexSlotBlocked(reason)) => {
                assert!(reason.contains("点击进入"));
                assert_eq!(
                    actions,
                    [
                        ActionTag::CodexEnter,
                        ActionTag::CodexEnter,
                        ActionTag::RecoveryBack
                    ]
                );
                return;
            }
            other => panic!("{other:?}"),
        }
    }
    panic!("no exit after {actions:?}");
}

#[test]
fn z03_unread_slot_returns_once_then_rechecks_even_without_watchdog() {
    use sugar_core::Watchdog;
    for watchdog in [Watchdog::Recover, Watchdog::Disabled] {
        for report in [
            DeliveryReport::Sent,
            DeliveryReport::NotSent,
            DeliveryReport::DeliveryUnknown,
        ] {
            for reopen in [None, Some(false), Some(true)] {
                let cfg = codex_quota(0, GoalSection::FullFlow);
                let goals = Replay::new(cfg.clone(), vec![]).round.goals;
                let mut round = Round::new(
                    EngineConfig {
                        watchdog,
                        ..Default::default()
                    },
                    cfg,
                    goals,
                    0,
                );
                let mut obs = RoundObservation::default();
                obs.codex.selected_slot = Some(2);
                obs.codex.slot_empty = Some(false);
                obs.codex.slot_enter_ready = Some(true);
                let mut page = PageId::CodexSlot;
                let mut taps = vec![];
                let mut paused = false;
                for ms in (0..=24000).step_by(250) {
                    match round
                        .on_frame(ms, FrameSnapshot::known(ms + 1, page), &obs)
                        .engine
                    {
                        EngineStep::Wait(_) => {}
                        EngineStep::Act(a) => {
                            taps.push(a.action);
                            let delivery = if a.action == ActionTag::RecoveryBack {
                                report
                            } else {
                                DeliveryReport::Sent
                            };
                            round.control(ms + 1, EngineEvent::Delivery(a.attempt, delivery));
                            match a.action {
                                ActionTag::RecoveryBack
                                    if reopen.is_some() && report != DeliveryReport::NotSent =>
                                {
                                    page = PageId::CodexSystem;
                                }
                                ActionTag::CodexOpen => {
                                    page = PageId::CodexSlot;
                                    if reopen == Some(true) {
                                        obs.codex.slot_details.map = Some(4);
                                    }
                                }
                                ActionTag::CodexEnter => break,
                                _ => {}
                            }
                        }
                        EngineStep::HoldForUser(sugar_core::PauseReason::CodexSlotBlocked(
                            reason,
                        )) => {
                            assert!(reason.contains("地图"));
                            paused = true;
                            break;
                        }
                        other => panic!("{other:?}"),
                    }
                }
                let reopened = reopen.is_some() && report != DeliveryReport::NotSent;
                let success = reopened && reopen == Some(true);
                let mut expected = vec![ActionTag::RecoveryBack];
                if reopened {
                    expected.push(ActionTag::CodexOpen);
                }
                if success {
                    expected.push(ActionTag::CodexEnter);
                }
                assert_eq!(taps, expected, "{watchdog:?} {report:?} {reopen:?}");
                assert_eq!(paused, !success);
            }
        }
    }
}

#[test]
fn f05_entering_a_stored_codex_keeps_verified_details_if_slot_text_fades() {
    use sugar_core::codex_entry::{CodexMap, CodexTarget, StorageClass};
    for target in [
        CodexTarget::Remembered { element: None },
        CodexTarget::Map(1),
    ] {
        let mut cfg = codex_quota(0, GoalSection::FullFlow);
        cfg.codex.target = target;
        cfg.codex.maps = vec![CodexMap {
            name: "蓝罐".into(),
            fixed_element: None,
        }];
        let mut replay = Replay::new(cfg, vec![mask_target()]);
        let mut evidence = RoundObservation::default();
        let actual = CodexDetails {
            map: Some(1),
            element: Some(0),
        };
        for card in &mut evidence.codex.candidates {
            card.storage = StorageClass::Ordinary;
            card.details = actual;
        }
        replay.send(
            PageId::CodexChoice,
            None,
            &evidence,
            ActionTag::CodexRewardSelect,
        );
        evidence.codex.candidates[1].highlighted = Some(true);
        replay.send(PageId::CodexChoice, None, &evidence, ActionTag::CodexStore);
        let mut slot = RoundObservation::default();
        slot.codex.selected_slot = Some(1);
        slot.codex.slot_empty = Some(false);
        slot.codex.slot_enter_ready = Some(true);
        for _ in 0..2 {
            replay.observe(PageId::CodexSlot, None, &slot);
        }
        replay.send(PageId::CodexSlot, None, &slot, ActionTag::CodexEnter);
        for _ in 0..3 {
            replay.observe(PageId::Formation, None, &RoundObservation::default());
        }
        assert_eq!(replay.round.config.entered_codex, Some(actual));
        assert_eq!(replay.round.config.run_season(), Season::Unspecified);
        assert_eq!(replay.round.config.run_map(), Some("蓝罐"));
        assert!(!replay.round.config.routes.season3);
        assert!(replay.round.goals.item(GoalKind::Mask).is_none());
    }
}

#[test]
fn y04_paid_codex_never_stores_a_no_storage_card() {
    use sugar_core::codex_entry::StorageClass;
    let mut replay = Replay::new(codex_quota(1, GoalSection::FullFlow), vec![card_target()]);
    let mut ev = RoundObservation::default();
    ev.codex.candidates.iter_mut().for_each(|card| {
        card.storage = StorageClass::GodNoStorage;
        card.highlighted = Some(true);
    });
    for _ in 0..18 {
        if let EngineStep::Act(intent) = replay.observe(PageId::CodexChoice, None, &ev) {
            assert_eq!(intent.action, ActionTag::RecoveryBack);
        }
    }
    assert_eq!(replay.round.qualified_saves(), 0);
}

fn slot_without_element() -> RoundObservation {
    let mut slot = RoundObservation::default();
    slot.codex.selected_slot = Some(1);
    slot.codex.slot_empty = Some(false);
    slot.codex.slot_enter_ready = Some(true);
    slot.codex.slot_details = CodexDetails {
        map: Some(2),
        element: Some(0),
    };
    slot
}

fn actual_codex_without_element(replay: &mut Replay) {
    let slot = slot_without_element();
    for _ in 0..10 {
        match replay.observe(PageId::CodexSlot, None, &slot) {
            EngineStep::Act(intent) => {
                assert_eq!(intent.action, ActionTag::CodexEnter);
                replay.round.control(
                    replay.sequence * 600 + 1,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
                return;
            }
            EngineStep::Wait(_) | EngineStep::Collected(_) => {}
            other => panic!("expected entry from verified slot, got {other:?}"),
        }
    }
    panic!("did not enter the existing codex")
}

fn mask_target() -> GoalTarget {
    GoalTarget::collection(
        GoalKind::Mask,
        "弹药持续增伤",
        vec!["弹药持续增伤".into()],
        1,
        true,
    )
}

#[test]
fn actual_codex_quota_requires_a_full_run_and_at_least_one_strict_target() {
    use sugar_core::entry::LimitProblem;
    let optional = GoalTarget::collection(
        GoalKind::Card,
        "梦之边境",
        vec!["梦之边境".into()],
        1,
        false,
    );
    for (quota, section, targets, problem) in [
        (
            1,
            GoalSection::FullFlow,
            vec![mask_target()],
            LimitProblem::NeedsRequiredGoal,
        ),
        (
            1,
            GoalSection::FullFlow,
            vec![mask_target(), optional],
            LimitProblem::NeedsRequiredGoal,
        ),
        (
            1,
            GoalSection::FirstWaypoint,
            vec![mask_target(), card_target()],
            LimitProblem::NeedsFullFlow,
        ),
        (
            0,
            GoalSection::FirstWaypoint,
            vec![mask_target()],
            LimitProblem::NeedsFullFlow,
        ),
    ] {
        let mut cfg = codex_quota(quota, section);
        cfg.entry.complete_rounds = u16::from(quota == 0);
        let mut replay = Replay::new(cfg, targets);
        let initial = replay.round.goals.clone();
        assert_eq!(replay.round.config.entry.limit_problem(&initial), None);
        actual_codex_without_element(&mut replay);
        let mut view = RoundObservation::default();
        view.entry.mode = Some(TeamMode::Normal);
        view.entry.team_storage = Some(true);
        for restart in [false, true] {
            if restart {
                replay.round.restart(replay.sequence * 600 + 1, &initial);
            }
            let step = (0..7)
                .map(|_| replay.observe(PageId::Formation, None, &view))
                .find(|step| !matches!(step, EngineStep::Wait(_)))
                .expect("the player must be told why the current map cannot satisfy this limit");
            assert_eq!(
                step,
                EngineStep::HoldForUser(sugar_core::PauseReason::QualifiedPlanUnavailable)
            );
            assert_eq!(
                replay.round.config.entry.limit_problem(&replay.round.goals),
                Some(problem)
            );
            assert_eq!(replay.round.qualified_saves(), 0);
            assert_eq!(replay.round.entry.stop, None);
        }
    }
}

#[test]
fn actual_codex_quota_allows_valid_shared_goals_and_preserves_unrestricted_priority_saves() {
    for (quota, consecutive) in [(1, 0), (0, 1), (0, 0)] {
        let mut cfg = codex_quota(quota, GoalSection::FullFlow);
        cfg.entry.complete_rounds = consecutive;
        let shared = GoalTarget::collection(
            GoalKind::Card,
            "梦之边境",
            vec!["梦之边境".into()],
            1,
            quota > 0,
        );
        let mut replay = Replay::new(cfg, vec![mask_target(), shared]);
        actual_codex_without_element(&mut replay);
        replay.begin();
        assert_eq!(replay.round.config.run_season(), Season::Unspecified);
        assert!(replay.round.goals.item(GoalKind::Mask).is_none());
        if quota > 0 {
            receive_card(&mut replay);
        }
        replay.finish_boss();
        assert_eq!(replay.warehouse(Some(true)), Some(StorageDisposition::Keep));
    }
}

#[test]
fn actual_codex_quota_settles_previous_run_before_switching_goals() {
    for (page, limit, qualified, shared_goal) in [
        (PageId::Formation, 1, true, false),
        (PageId::Formation, 2, true, false),
        (PageId::NightmarePrompt, 1, true, false),
        (PageId::NightmarePrompt, 2, true, false),
        (PageId::NightmarePrompt, 2, true, true),
        (PageId::NightmarePrompt, 1, false, false),
    ] {
        let mut cfg = codex_quota(limit, GoalSection::FullFlow);
        cfg.common.save_cleared_runs = true;
        let mut targets = vec![mask_target()];
        if shared_goal {
            targets.push(card_target());
        }
        let mut replay = Replay::new(cfg, targets);
        replay.begin();
        if qualified {
            assert!(
                replay
                    .round
                    .goals
                    .receive(GoalReceipt {
                        id: "mask-owned".into(),
                        actor: Some(GoalActor::Middle),
                        confirmed: true,
                        fact: GoalFact::Mask("弹药持续增伤".into()),
                    })
                    .unwrap()
            );
        }
        if shared_goal {
            receive_card(&mut replay);
        }
        replay.finish_boss();
        assert_eq!(replay.warehouse(Some(true)), Some(StorageDisposition::Keep));
        let mut view = RoundObservation::default();
        for candidate in &mut view.codex.candidates {
            candidate.storage = sugar_core::codex_entry::StorageClass::Ordinary;
        }
        replay.send(
            PageId::CodexReward,
            None,
            &view,
            ActionTag::CodexRewardSelect,
        );
        view.codex.candidates[1].highlighted = Some(true);
        replay.send(PageId::CodexReward, None, &view, ActionTag::CodexFreeClaim);
        let count = u16::from(qualified);
        let reached = count == limit;
        let slot = slot_without_element();
        if reached {
            let step = (0..6)
                .map(|_| replay.observe(PageId::CodexSlot, None, &slot))
                .find(|step| !matches!(step, EngineStep::Wait(_) | EngineStep::Collected(_)));
            assert_eq!(
                step,
                Some(EngineStep::HoldForUser(
                    sugar_core::PauseReason::RunComplete
                ))
            );
        } else {
            actual_codex_without_element(&mut replay);
        }
        assert_eq!(
            replay.round.qualified_saves(),
            count,
            "{page:?}, limit {limit}"
        );
        assert_eq!(replay.round.config.run_season(), Season::S3);
        assert_eq!(
            replay.round.goals.item(GoalKind::Mask).unwrap().remaining(),
            1 - u32::from(count)
        );
        assert_eq!(
            replay.round.entry.round_outcome(),
            Some(RoundOutcome::Completed)
        );
        // Reprocessing the same capture must not settle it twice or swap the old ledger.
        let frame = FrameSnapshot::known(replay.sequence, PageId::CodexSlot);
        replay
            .round
            .on_frame(replay.sequence * 600 + 1, frame, &slot);
        assert_eq!(replay.round.qualified_saves(), count);
        assert_eq!(replay.round.entry.completed_rounds(), 1);
        assert_eq!(replay.round.config.run_season(), Season::S3);

        let mut view = RoundObservation::default();
        view.entry.nightmare_confirm_ready = true;
        if shared_goal {
            replay.send(page, None, &view, ActionTag::NightmareConfirm);
            replay.begin();
            assert_eq!(replay.round.qualified_saves(), 1);
            assert_eq!(replay.round.config.run_season(), Season::Unspecified);
            assert!(replay.round.goals.item(GoalKind::Mask).is_none());
            assert_eq!(
                replay.round.goals.item(GoalKind::Card).unwrap().remaining(),
                1
            );
            continue;
        }
        let mut unavailable = false;
        for _ in 0..4 {
            let step = replay.observe(page, None, &view);
            assert!(
                !matches!(step, EngineStep::Act(_)),
                "must not enter an unsuitable or unneeded next round"
            );
            unavailable |=
                step == EngineStep::HoldForUser(sugar_core::PauseReason::QualifiedPlanUnavailable);
        }
        assert_eq!(unavailable, !reached);
        assert_eq!(replay.round.qualified_saves(), count);
        assert_eq!(
            replay.round.config.run_season(),
            if reached {
                Season::S3
            } else {
                Season::Unspecified
            }
        );
    }
}

#[test]
fn save_quota_counts_verified_wins_across_losses_and_pauses_until_a_new_start() {
    let mut config = config(true);
    config.entry.qualified_saves = 2;
    config.entry.continue_after_goal = false;
    config.common.save_cleared_runs = true;
    let mut replay = Replay::new(config, vec![card_target()]);
    let initial_goals = replay.round.goals.clone();

    replay.begin();
    receive_card(&mut replay);
    replay.finish_boss();
    assert_eq!(replay.warehouse(Some(true)), Some(StorageDisposition::Keep));
    assert_eq!(replay.round.qualified_saves(), 0);
    replay.settle();
    assert_eq!(replay.round.qualified_saves(), 1);
    assert_eq!(replay.round.entry.stop, None);

    // Keeping an unqualified save must never spend a quota slot.
    replay.begin();
    replay.finish_boss();
    assert_eq!(replay.warehouse(Some(true)), Some(StorageDisposition::Keep));
    replay.settle();
    assert_eq!(
        replay.round.entry.round_outcome(),
        Some(RoundOutcome::Completed)
    );
    assert_eq!(replay.round.qualified_saves(), 1);

    replay.begin();
    receive_card(&mut replay);
    let mut view = RoundObservation::default();
    view.common.result = ResultOutcome::Failure;
    replay.send(
        PageId::ExplorationResult,
        None,
        &view,
        ActionTag::ExplorationResultContinue,
    );
    replay.settle();
    assert_eq!(
        replay.round.entry.round_outcome(),
        Some(RoundOutcome::Failed)
    );
    assert_eq!(replay.round.qualified_saves(), 1);

    replay.begin();
    receive_card(&mut replay);
    replay.round.common.escape_requested = true;
    replay.send(
        PageId::Escape,
        None,
        &RoundObservation::default(),
        ActionTag::EscapeConfirm,
    );
    replay.settle();
    assert_eq!(
        replay.round.entry.round_outcome(),
        Some(RoundOutcome::Abandoned)
    );
    assert_eq!(replay.round.qualified_saves(), 1);

    replay.begin();
    receive_card(&mut replay);
    let now = replay.sequence * 600;
    replay.round.control(now + 1, EngineEvent::Pause);
    replay.round.control(now + 2, EngineEvent::Resume);
    assert_eq!(replay.round.qualified_saves(), 1);
    replay.finish_boss();
    assert_eq!(replay.warehouse(Some(true)), Some(StorageDisposition::Keep));
    for _ in 0..5 {
        let step = replay.observe(PageId::Formation, None, &RoundObservation::default());
        if replay.round.entry.stop.is_some() {
            assert_eq!(
                step,
                EngineStep::HoldForUser(sugar_core::PauseReason::RunComplete)
            );
        } else {
            assert!(matches!(step, EngineStep::Wait(_)));
        }
    }
    assert_eq!(replay.round.entry.stop, Some(EntryStop::QualifiedSaves(2)));
    assert_eq!(replay.round.qualified_saves(), 2);
    assert_eq!(replay.round.entry.consecutive_rounds(), 0);
    replay
        .round
        .restart(replay.sequence * 600 + 1, &initial_goals);
    assert_eq!(replay.round.qualified_saves(), 0);
    assert_eq!(replay.round.entry.stop, None);
    replay.begin();
}

#[test]
fn save_quota_ignores_missing_unreadable_or_unsent_storage() {
    for storage in ["absent", "unreadable", "not_sent"] {
        let mut config = config(true);
        config.entry.qualified_saves = 1;
        let mut replay = Replay::new(config, vec![card_target()]);
        replay.begin();
        receive_card(&mut replay);
        replay.finish_boss();
        if storage == "unreadable" {
            assert_eq!(replay.warehouse(None), Some(StorageDisposition::Unreadable));
        } else if storage == "not_sent" {
            let mut view = RoundObservation::default();
            view.common.storage.removable = [Some(true), Some(false), Some(false)];
            let intent = loop {
                assert!(replay.sequence < 30);
                if let EngineStep::Act(action) = replay.observe(PageId::StorageList, None, &view) {
                    break action;
                }
            };
            assert_eq!(intent.action, ActionTag::StorageContinue);
            replay.round.control(
                replay.sequence * 600 + 1,
                EngineEvent::Delivery(intent.attempt, DeliveryReport::NotSent),
            );
        }
        replay.settle();
        assert_eq!(
            replay.round.entry.round_outcome(),
            Some(RoundOutcome::Unverified),
            "{storage}"
        );
        assert_eq!(replay.round.qualified_saves(), 0, "{storage}");
        assert_eq!(replay.round.entry.stop, None);
    }
}

#[test]
fn zero_chapter_save_quota_requires_the_codex_return_receipt() {
    for claim in [false, true] {
        let mut config = config(true);
        config.entry.chapter = sugar_core::entry::Chapter::Zero;
        config.codex.zero_chapter = true;
        config.entry.qualified_saves = 1;
        let mut replay = Replay::new(config, vec![card_target()]);
        replay.begin();
        receive_card(&mut replay);
        replay.finish_boss();
        replay.warehouse(Some(true));
        if claim {
            let mut view = RoundObservation::default();
            for candidate in &mut view.codex.candidates {
                candidate.storage = sugar_core::codex_entry::StorageClass::Ordinary;
            }
            replay.send(
                PageId::CodexReward,
                None,
                &view,
                ActionTag::CodexRewardSelect,
            );
            for candidate in &mut view.codex.candidates {
                candidate.highlighted = Some(true);
            }
            replay.send(PageId::CodexReward, None, &view, ActionTag::CodexFreeClaim);
        }
        assert_eq!(replay.round.qualified_saves(), 0);
        replay.settle();
        assert_eq!(replay.round.qualified_saves(), u16::from(claim));
        assert_eq!(
            replay.round.entry.stop,
            claim.then_some(EntryStop::QualifiedSaves(1))
        );
    }
}

#[test]
fn save_quota_stops_before_preparing_a_replacement_codex_for_the_next_run() {
    use sugar_core::codex_entry::{CodexSlot, CodexTarget, StorageClass};
    let mut config = config(true);
    config.entry.chapter = sugar_core::entry::Chapter::Zero;
    config.codex.zero_chapter = true;
    config.codex.slot = CodexSlot::Fixed(0);
    config.codex.target = CodexTarget::Map(1);
    config.entry.qualified_saves = 1;
    let mut replay = Replay::new(config, vec![card_target()]);
    replay.begin();
    receive_card(&mut replay);
    replay.finish_boss();
    replay.warehouse(Some(true));
    let mut view = RoundObservation::default();
    for candidate in &mut view.codex.candidates {
        candidate.storage = StorageClass::GodNoStorage;
    }
    replay.send(
        PageId::CodexReward,
        None,
        &view,
        ActionTag::CodexRewardSelect,
    );
    view.codex.candidates[1].highlighted = Some(true);
    replay.send(
        PageId::CodexReward,
        None,
        &view,
        ActionTag::RewardCodexProvisional,
    );
    for _ in 0..5 {
        let step = replay.observe(PageId::Formation, None, &RoundObservation::default());
        if replay.round.entry.stop.is_some() {
            assert_eq!(
                step,
                EngineStep::HoldForUser(sugar_core::PauseReason::RunComplete)
            );
        } else {
            assert!(!matches!(step, EngineStep::Act(_)));
        }
    }
    assert_eq!(replay.round.entry.stop, Some(EntryStop::QualifiedSaves(1)));
}

#[test]
fn y05_early_free_receipt_waits_for_the_actual_warehouse_result() {
    use sugar_core::codex_entry::StorageClass;
    for row in [Some(true), None] {
        let mut replay = Replay::new(codex_quota(1, GoalSection::FullFlow), vec![card_target()]);
        replay.begin();
        receive_card(&mut replay);
        replay.finish_boss();
        let mut view = RoundObservation::default();
        for candidate in &mut view.codex.candidates {
            candidate.storage = StorageClass::Ordinary;
        }
        replay.send(
            PageId::CodexReward,
            None,
            &view,
            ActionTag::CodexRewardSelect,
        );
        view.codex.candidates[1].highlighted = Some(true);
        replay.send(PageId::CodexReward, None, &view, ActionTag::CodexFreeClaim);

        let receipt = (0..5)
            .map(|_| replay.observe(PageId::StorageList, None, &view))
            .find(|step| !matches!(step, EngineStep::Wait(_)));
        assert!(
            matches!(receipt, Some(EngineStep::Collected(r)) if r.action == ActionTag::CodexFreeClaim)
        );
        assert_eq!(replay.round.entry.settlement(), None);
        replay.warehouse(row);
        assert_eq!(replay.round.qualified_saves(), 0);
        let step = (0..6)
            .map(|_| replay.observe(PageId::CodexSystem, None, &view))
            .find(|step| !matches!(step, EngineStep::Wait(_)));
        if row.is_some() {
            assert_eq!(
                step,
                Some(EngineStep::HoldForUser(
                    sugar_core::PauseReason::RunComplete
                ))
            );
            assert_eq!(replay.round.entry.stop, Some(EntryStop::QualifiedSaves(1)));
        } else {
            assert_eq!(replay.round.entry.settlement(), None);
            assert_eq!(replay.round.entry.stop, None);
        }
        assert_eq!(
            replay.round.entry.completed_rounds(),
            u64::from(row.is_some())
        );
        assert_eq!(replay.round.qualified_saves(), u16::from(row.is_some()));
    }
}

#[test]
fn y05_free_fallback_settles_then_checks_next_entry_without_spending_after_stop() {
    use sugar_core::{
        BoardFingerprint,
        codex_affixes::AffixSignature,
        codex_entry::{CodexMap, CodexTarget, StorageClass},
    };
    let details = CodexDetails {
        map: Some(1),
        element: Some(0),
    };
    let receipt = |replay: &mut Replay, page, view: &RoundObservation, expected| {
        assert!((0..5).any(|_| match replay.observe(page, None, view) {
            EngineStep::Collected(receipt) => {
                assert_eq!(receipt.action, expected);
                true
            }
            EngineStep::Wait(_) => false,
            other => panic!("expected {expected:?} receipt on {page:?}, got {other:?}"),
        }));
    };
    for (save_quota, next_slot_pt) in [(1, 140), (2, 140), (2, 170)] {
        let mut cfg = codex_quota(save_quota, GoalSection::FullFlow);
        cfg.codex.target = CodexTarget::Map(1);
        cfg.codex.codex_minimum_pt = 170;
        cfg.codex.maps = vec![CodexMap {
            name: "蓝罐".into(),
            fixed_element: None,
        }];
        let mut replay = Replay::new(cfg, vec![card_target()]);
        replay.begin();
        receive_card(&mut replay);
        replay.finish_boss();
        replay.warehouse(Some(true));

        let mut board = RoundObservation::default();
        for (index, candidate) in board.codex.candidates.iter_mut().enumerate() {
            let signature = BoardFingerprint(index as u64 + 1);
            candidate.details = details;
            candidate.storage = StorageClass::Ordinary;
            candidate.pt = Some([140, 140, 160][index]);
            candidate.signature = Some(AffixSignature {
                header: signature,
                body: signature,
            });
        }
        replay.send(
            PageId::CodexReward,
            None,
            &board,
            ActionTag::CodexRewardSelect,
        );
        board.codex.candidates[1].highlighted = Some(true);
        replay.send(PageId::CodexReward, None, &board, ActionTag::CodexFreeClaim);

        let mut formation = RoundObservation::default();
        formation.entry.mode = Some(TeamMode::Normal);
        formation.entry.team_storage = Some(true);
        receipt(
            &mut replay,
            PageId::Formation,
            &formation,
            ActionTag::CodexFreeClaim,
        );
        if save_quota == 1 {
            for _ in 0..5 {
                assert!(!matches!(
                    replay.observe(PageId::Formation, None, &formation),
                    EngineStep::Act(_)
                ));
            }
            assert_eq!(replay.round.entry.stop, Some(EntryStop::QualifiedSaves(1)));
            continue;
        }
        // A post-claim formation cannot bypass the actual slot assessment.
        replay.send(
            PageId::Formation,
            None,
            &formation,
            ActionTag::WaypointReturn,
        );
        assert_eq!(replay.round.qualified_saves(), 1);
        let mut slot = RoundObservation::default();
        slot.codex.selected_slot = Some(0);
        slot.codex.slot_empty = Some(false);
        slot.codex.slot_enter_ready = Some(true);
        slot.codex.slot_details = details;
        slot.codex.slot_pt = Some(next_slot_pt);
        slot.codex.slot_storage = StorageClass::Ordinary;
        if next_slot_pt < 170 {
            replay.send(PageId::CodexSlot, None, &slot, ActionTag::CodexReplace);
            let mut synthesis = RoundObservation::default();
            synthesis.codex.synthesis.details = details;
            synthesis.codex.synthesis.ready[0] = Some(true);
            replay.send(
                PageId::CodexSynthesis,
                None,
                &synthesis,
                ActionTag::CodexSynthesis,
            );

            board.codex.candidates[1].pt = Some(170);
            board.codex.candidates[1].highlighted = Some(false);
            receipt(
                &mut replay,
                PageId::CodexChoice,
                &board,
                ActionTag::CodexSynthesis,
            );
            replay.send(
                PageId::CodexChoice,
                None,
                &board,
                ActionTag::CodexRewardSelect,
            );
            board.codex.candidates[1].highlighted = Some(true);
            replay.send(PageId::CodexChoice, None, &board, ActionTag::CodexStore);
            slot.codex.slot_pt = Some(170);
            receipt(&mut replay, PageId::CodexSlot, &slot, ActionTag::CodexStore);
        }
        replay.send(PageId::CodexSlot, None, &slot, ActionTag::CodexEnter);
        replay.send(PageId::Formation, None, &formation, ActionTag::TeamEnter);
        assert_eq!(replay.round.entry.stop, None);
    }
}

#[test]
fn save_quota_does_not_reclassify_a_restart_as_a_verified_win() {
    let mut config = config(true);
    config.entry.qualified_saves = 1;
    let mut replay = Replay::new(config, vec![card_target()]);
    replay.begin();
    receive_card(&mut replay);
    replay.finish_boss();
    replay.warehouse(Some(true));
    for _ in 0..2 {
        if let EngineStep::Act(action) =
            replay.observe(PageId::SeasonList, None, &RoundObservation::default())
        {
            replay.round.control(
                replay.sequence * 600 + 1,
                EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
            );
        }
    }
    assert_eq!(
        replay.round.common.flow.storage_result,
        Some(sugar_core::rules_common::StorageResult::Qualified)
    );
    // A successful host restart archives this round as Restarted in the runner.
    replay.sequence += 310;
    let now = replay.sequence * 600;
    let EngineStep::Recover(recovery) = replay
        .round
        .on_frame(
            now,
            FrameSnapshot::unknown(replay.sequence, None),
            &RoundObservation::default(),
        )
        .engine
    else {
        panic!("expected a host restart after a stalled season list");
    };
    replay.round.control(
        now + 1,
        EngineEvent::RecoveryFinished(recovery.ticket.unwrap(), true),
    );
    replay.settle();
    assert_eq!(replay.round.qualified_saves(), 0);
    assert_eq!(replay.round.entry.stop, None);
}

#[test]
fn save_quota_does_not_override_an_explicit_streak_limit() {
    let mut config = config(true);
    config.entry.complete_rounds = 2;
    config.entry.qualified_saves = 1;
    let mut replay = Replay::new(config, vec![card_target()]);
    for round in 1..=2 {
        replay.begin();
        receive_card(&mut replay);
        replay.finish_boss();
        replay.warehouse(Some(true));
        replay.settle();
        assert_eq!(replay.round.qualified_saves(), round);
        assert_eq!(
            replay.round.entry.stop,
            (round == 2).then_some(EntryStop::Consecutive(2))
        );
    }
}

#[test]
fn a01_unconfirmed_exit_never_deletes_a_qualified_slot_or_loses_its_receipt() {
    let mut replay = Replay::new(config(true), vec![card_target()]);
    replay.begin();
    receive_card(&mut replay);
    replay.finish_boss();
    // A stale request, without a confirmed withdrawal, is not a warehouse outcome.
    replay.round.common.escape_requested = true;
    let mut view = RoundObservation::default();
    view.common.storage.removable = [Some(true), Some(false), Some(false)];
    view.common.storage.delete_points[0] = Some(LogicalPoint::new(100, 200));
    replay.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
    assert_eq!(
        replay.round.common.storage_disposition(),
        Some(StorageDisposition::Keep)
    );
    replay.settle();
    assert_eq!(
        replay.round.entry.round_outcome(),
        Some(RoundOutcome::Completed)
    );
    assert_eq!(replay.round.qualified_saves(), 1);
}

#[test]
fn a01_final_checkpoint_after_failed_escape_preserves_the_normal_clear() {
    for qualified in [true, false] {
        let mut cfg = config(true);
        cfg.common.save_cleared_runs = !qualified;
        let mut replay = Replay::new(cfg, vec![card_target()]);
        replay.begin();
        if qualified {
            receive_card(&mut replay);
        }
        replay.round.common.escape_requested = true;
        replay.send(
            PageId::Escape,
            None,
            &RoundObservation::default(),
            ActionTag::EscapeConfirm,
        );
        // The game did not withdraw and instead finished the final battle.
        replay.finish_boss();
        assert!(!replay.round.common.flow.escape_seen);
        assert!(!replay.round.common.escape_requested);
        assert_eq!(replay.warehouse(Some(true)), Some(StorageDisposition::Keep));
        replay.settle();
        assert_eq!(
            replay.round.entry.round_outcome(),
            Some(RoundOutcome::Completed)
        );
        assert_eq!(replay.round.qualified_saves(), u16::from(qualified));
    }
}

#[test]
fn a01_confirmed_withdrawal_still_discards_the_qualified_slot() {
    let mut replay = Replay::new(config(true), vec![card_target()]);
    replay.begin();
    receive_card(&mut replay);
    replay.round.common.escape_requested = true;
    replay.send(
        PageId::Escape,
        None,
        &RoundObservation::default(),
        ActionTag::EscapeConfirm,
    );
    let mut view = RoundObservation::default();
    view.common.result = ResultOutcome::Normal;
    replay.send(
        PageId::ExplorationResult,
        None,
        &view,
        ActionTag::ExplorationResultContinue,
    );
    assert!(replay.round.common.flow.escape_seen);
    view.common.storage.removable = [Some(true), Some(false), Some(false)];
    view.common.storage.delete_points[0] = Some(LogicalPoint::new(100, 200));
    replay.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
    replay.settle();
    assert_eq!(
        replay.round.entry.round_outcome(),
        Some(RoundOutcome::Abandoned)
    );
    assert_eq!(replay.round.qualified_saves(), 0);
}

#[test]
fn confirmed_clear_counts_a_verified_warehouse_once() {
    for (qualified, save_unqualified, has_goal, warehouse_row, expected, disposition) in [
        (true, false, true, Some(true), 1, StorageDisposition::Keep),
        (false, true, true, Some(true), 1, StorageDisposition::Keep),
        (
            false,
            false,
            false,
            Some(false),
            1,
            StorageDisposition::Discard,
        ),
        (
            false,
            false,
            true,
            Some(false),
            0,
            StorageDisposition::Discard,
        ),
        (false, false, false, None, 0, StorageDisposition::Unreadable),
    ] {
        let mut config = config(true);
        config.entry.complete_rounds = 1;
        config.common.save_cleared_runs = save_unqualified;
        let targets: Vec<_> = has_goal.then(card_target).into_iter().collect();
        let mut replay = Replay::new(config, targets);
        replay.begin();
        if qualified {
            replay
                .round
                .goals
                .receive(GoalReceipt {
                    id: "result-card".into(),
                    actor: Some(GoalActor::Middle),
                    confirmed: true,
                    fact: GoalFact::Card("梦之边境".into()),
                })
                .unwrap();
        }
        replay.finish_boss();
        assert_eq!(replay.warehouse(warehouse_row), Some(disposition));
        replay.settle();
        assert_eq!(replay.round.entry.consecutive_rounds(), expected);
        // A verified discard still counts as a clear, independently of the streak.
        assert_eq!(
            replay.round.entry.completed_rounds(),
            u64::from(warehouse_row.is_some())
        );
        assert_eq!(
            replay.round.entry.round_outcome(),
            Some(if warehouse_row.is_some() {
                RoundOutcome::Completed
            } else {
                RoundOutcome::Unverified
            })
        );
        assert_eq!(
            replay.round.entry.stop,
            (expected > 0).then_some(EntryStop::Consecutive(expected))
        );
    }
}

#[test]
fn total_rounds_survive_a_failure_without_counting_repeated_formation_frames() {
    let mut replay = Replay::new(config(false), Vec::new());
    replay.begin();
    replay.finish_boss();
    replay.settle();
    assert_eq!(replay.round.entry.completed_rounds(), 1);

    replay.begin();
    let mut view = RoundObservation::default();
    view.common.result = ResultOutcome::Failure;
    replay.send(
        PageId::ExplorationResult,
        None,
        &view,
        ActionTag::ExplorationResultContinue,
    );
    replay.settle();
    assert_eq!(replay.round.entry.consecutive_rounds(), 0);
    assert_eq!(replay.round.entry.completed_rounds(), 1);
    assert_eq!(
        replay.round.entry.round_outcome(),
        Some(RoundOutcome::Failed)
    );

    replay.begin();
    replay.finish_boss();
    replay.settle();
    assert_eq!(replay.round.entry.consecutive_rounds(), 1);
    assert_eq!(replay.round.entry.completed_rounds(), 2);
}

#[test]
fn pure_farming_without_a_warehouse_does_not_stop_until_its_round_limit() {
    let mut config = config(false);
    config.entry.complete_rounds = 2;
    let mut replay = Replay::new(config, Vec::new());
    for round in 1..=2 {
        replay.begin();
        replay.finish_boss();
        replay.settle();
        assert_eq!(replay.round.entry.consecutive_rounds(), round);
        assert_eq!(
            replay.round.entry.stop,
            (round == 2).then_some(EntryStop::Consecutive(2))
        );
    }
}

fn s4_composition_receipt(name: &str) -> (Replay, RoundObservation) {
    use ActionTag::DesireConfirm;
    use DesireKind::{Control, Explore, Possession};
    use PageId::DesireReward;
    use sugar_core::season_s4::{DesireCard, DesireStage};

    let mut cfg = config(true);
    cfg.season.farming = true;
    cfg.season.season = Season::S4;
    cfg.season.s4.actor = Some(GoalActor::Middle);
    let attributes = vec![Explore, Possession, Control];
    cfg.season.s4.target = DesireTarget::Composition {
        name: name.into(),
        attributes: attributes.clone(),
        base_first: true,
    };
    let goal = GoalTarget::collection(GoalKind::Desire, name, vec![name.into()], 1, true);
    let mut r = Replay::new(cfg, vec![goal]);
    r.begin();
    let mut view = RoundObservation::default();
    let card = DesireCard {
        name: Some(name.into()),
        kind: Some(Explore),
        ..Default::default()
    };
    view.season.s4.stage = Some(DesireStage::Offer);
    view.season.s4.actor_available = [Some(true); 3];
    view.season.s4.actor_selected = [Some(false), Some(true), Some(false)];
    view.season.s4.confirm_ready = Some(true);
    view.season.s4.cards[0] = Some(card.clone());
    r.send(DesireReward, None, &view, DesireConfirm);
    view.season.s4.stage = Some(DesireStage::Receipt);
    view.season.s4.close_ready = true;
    view.season.s4.receipt = Some(DesireCard {
        level: Some(3),
        attributes,
        ..card
    });
    (r, view)
}

#[test]
fn s4_late_receipt_only_completes_the_assigned_card_when_the_page_advances() {
    use ActionTag::DesireReceiptClose;
    use DeliveryReport::{DeliveryUnknown, Sent};
    use DesireKind::{Control, Explore, Possession};
    use PageId::{DesireReward, Settlement};

    let name = "战后分析";
    for (report, retry, title, level, last_kind, credit) in [
        (Sent, false, name, 3, Some(Control), true),
        (Sent, true, name, 3, None, true),
        (DeliveryUnknown, false, name, 3, Some(Control), false),
        (Sent, false, "黄金之巢", 3, Some(Control), false),
        (Sent, true, name, 3, Some(Explore), false),
        (Sent, false, name, 2, None, false),
    ] {
        let (mut r, mut view) = s4_composition_receipt(name);
        let complete = std::mem::take(&mut view.season.s4.receipt.as_mut().unwrap().attributes);
        r.send_with_report(DesireReward, None, &view, DesireReceiptClose, report);
        if retry {
            r.send(DesireReward, None, &view, DesireReceiptClose);
        }
        view.season.s4.receipt.as_mut().unwrap().attributes = complete;
        assert!(matches!(
            r.observe(DesireReward, None, &view),
            EngineStep::Wait(_)
        ));
        let late = view.season.s4.receipt.as_mut().unwrap();
        late.name = Some(title.into());
        late.level = Some(level);
        late.attributes = last_kind.map_or_else(Vec::new, |kind| vec![Explore, Possession, kind]);
        assert!(matches!(
            r.observe(DesireReward, None, &view),
            EngineStep::Wait(_)
        ));
        assert!(!r.round.goals.required_complete());
        for _ in 0..3 {
            r.observe(Settlement, None, &RoundObservation::default());
        }
        assert_eq!(
            r.round
                .goals
                .target_receipt_count(GoalKind::Desire, &name.into()),
            u32::from(credit)
        );
        assert_eq!(
            r.round
                .season
                .s4
                .targets(&r.round.config.season.s4.target)
                .is_empty(),
            credit
        );
        assert_eq!(r.round.goals.required_complete(), credit);
    }
}

#[test]
fn s43_free_composition_retry_preserves_the_original_receipt_only_for_compatible_attributes() {
    use ActionTag::DesireReceiptClose;
    use DesireKind::{Control, Explore, Survival};
    use PageId::{DesireReward, Settlement};

    let name = "战后分析";
    for (visible, report, compatible) in [
        (vec![], DeliveryReport::NotSent, true),
        (vec![Explore, Control], DeliveryReport::Sent, true),
        (vec![Explore, Survival], DeliveryReport::Sent, false),
        (vec![Explore, Explore], DeliveryReport::Sent, false),
    ] {
        let (mut r, mut view) = s4_composition_receipt(name);
        let first = r.send(DesireReward, None, &view, DesireReceiptClose);
        view.season.s4.receipt.as_mut().unwrap().attributes = visible;
        r.send_with_report(DesireReward, None, &view, DesireReceiptClose, report);
        assert!(!r.round.goals.required_complete());
        let blank = RoundObservation::default();
        r.observe(Settlement, None, &blank);
        let EngineStep::Collected(token) = r.observe(Settlement, None, &blank) else {
            panic!("missing receipt after close retry");
        };
        assert_eq!(Some(token.transaction) == first.transaction, compatible);
        assert_eq!(
            r.round
                .goals
                .target_receipt_count(GoalKind::Desire, &name.into()),
            u32::from(compatible)
        );
    }
}

#[test]
fn s43_battle_settlement_keeps_only_verified_max_level_desire_credit() {
    use ActionTag::{DesireConfirm, DesireLeave, DesireReceiptClose, SettlementContinue};
    use PageId::{DesireReward, Settlement, Shop};
    use sugar_core::{
        rules_common::StorageResult,
        season_s4::{DesireCard, DesireStage},
    };

    let name = "战后分析";
    use DeliveryReport::{DeliveryUnknown, NotSent, Sent};
    use StorageResult::{Kept, Qualified};
    for (offered, level, echoes, retry, next, expected) in [
        (name, Some(3), 0, Sent, Settlement, Qualified),
        (name, Some(3), 3, Sent, Settlement, Qualified),
        (name, Some(3), 7, Sent, Settlement, Qualified),
        (name, Some(3), 4, NotSent, Settlement, Qualified),
        (name, Some(3), 7, DeliveryUnknown, Settlement, Qualified),
        (name, Some(3), 8, Sent, Settlement, Qualified),
        (name, Some(3), 3, Sent, DesireReward, Kept),
        (name, Some(3), 3, Sent, Shop, Kept),
        (name, Some(2), 0, Sent, Settlement, Kept),
        ("禁忌假说", None, 0, Sent, Settlement, Kept),
    ] {
        let complete = expected == StorageResult::Qualified;
        let mut cfg = config(true);
        cfg.entry.continue_after_goal = true;
        cfg.common.save_cleared_runs = !complete;
        cfg.season.farming = true;
        cfg.season.season = Season::S4;
        cfg.season.s4.actor = Some(GoalActor::Middle);
        cfg.season.s4.target = DesireTarget::Named {
            name: name.into(),
            kind: DesireKind::Explore,
        };
        let goal = GoalTarget::collection(GoalKind::Desire, name, vec![name.into()], 1, true);
        let mut r = Replay::new(cfg, vec![goal]);
        r.begin();
        let mut view = RoundObservation::default();
        view.season.s4.stage = Some(DesireStage::Offer);
        view.season.s4.actor_available = [Some(true); 3];
        view.season.s4.actor_selected = [Some(false), Some(true), Some(false)];
        view.season.s4.confirm_ready = Some(true);
        view.season.s4.skip_ready = true;
        let card = DesireCard {
            name: Some(offered.into()),
            kind: Some(DesireKind::Explore),
            ..Default::default()
        };
        view.season.s4.cards[0] = Some(card.clone());
        if level.is_some() {
            r.send(DesireReward, None, &view, DesireConfirm);
            view.season.s4.stage = Some(DesireStage::Receipt);
            view.season.s4.close_ready = true;
            view.season.s4.receipt = Some(DesireCard { level, ..card });
            r.send(DesireReward, None, &view, DesireReceiptClose);
            // The first close times out at echo 3. In the longest case only the level fades.
            let mut retries = 0;
            for echo in 1..=echoes {
                if echoes == 8 && echo >= 4 {
                    view.season.s4.receipt.as_mut().unwrap().level = None;
                }
                match r.observe(DesireReward, None, &view) {
                    EngineStep::Act(intent) => {
                        assert_eq!(intent.action, DesireReceiptClose);
                        assert_eq!(r.round.engine.active_receipt_count(), 1);
                        r.round.control(
                            r.sequence * 600 + 1,
                            EngineEvent::Delivery(intent.attempt, retry),
                        );
                        retries += 1;
                    }
                    EngineStep::Wait(_) => {}
                    other => panic!("unexpected step on receipt: {other:?}"),
                }
            }
            assert_eq!(retries, u32::from(echoes >= 4));
        } else {
            r.send(DesireReward, None, &view, DesireLeave);
        }
        let blank = RoundObservation::default();
        assert!(!r.round.goals.required_complete());
        if next == Shop {
            // A later settlement cannot prove this free claim after an unrelated shop visit.
            for _ in 0..2 {
                assert!(matches!(r.observe(Shop, None, &blank), EngineStep::Wait(_)));
            }
        } else if next == DesireReward {
            // A new offer on page 59 cannot use the preceding close as its receipt.
            view.season.s4.stage = Some(DesireStage::Offer);
            view.season.s4.receipt = None;
            r.send(DesireReward, None, &view, DesireConfirm);
            assert_eq!(r.round.engine.active_receipt_count(), 0);
        }
        r.observe(Settlement, None, &blank);
        assert_eq!(
            matches!(r.observe(Settlement, None, &blank), EngineStep::Collected(token) if token.action == DesireReceiptClose),
            level.is_some() && next == Settlement
        );
        r.send(Settlement, None, &blank, SettlementContinue);
        assert_eq!(
            r.round.goals.progress_rows()[0].remaining,
            Some(u32::from(!complete))
        );
        assert_eq!(
            r.round
                .goals
                .target_receipt_count(GoalKind::Desire, &name.into()),
            u32::from(complete)
        );
        assert_eq!(
            r.round
                .season
                .desire_shop_target(&r.round.config.season)
                .is_none(),
            complete
        );
        r.finish_boss();
        let mut storage = three_slots(1);
        storage.common.storage.removable = [Some(false), Some(true), Some(false)];
        storage.common.storage.track_cultivation_receipt = true;
        r.send(
            PageId::StorageList,
            None,
            &storage,
            ActionTag::StorageContinue,
        );
        assert_eq!(
            r.round.common.storage_disposition(),
            Some(StorageDisposition::Keep)
        );
        r.settle();
        assert_eq!(r.round.entry.settlement().unwrap().storage, Some(expected));
        r.begin();
        assert_eq!(r.round.goals.progress_rows()[0].remaining, Some(1));
    }
}

#[test]
fn a_soft_s4_type_preference_keeps_verified_storage_after_a_normal_clear() {
    for targets in [
        Vec::new(),
        vec![GoalTarget::collection(
            GoalKind::Desire,
            "自恋",
            vec!["自恋".into()],
            1,
            false,
        )],
    ] {
        let mut config = config(true);
        config.season.season = Season::S4;
        config.season.s4.target = DesireTarget::Types(vec![DesireKind::Survival]);
        let mut replay = Replay::new(config, targets);
        replay.begin();
        replay.finish_boss();
        assert_eq!(replay.warehouse(Some(true)), Some(StorageDisposition::Keep));
        replay.settle();
        assert!(replay.round.common.flow.storage_confirmed);
        assert_eq!(replay.round.entry.consecutive_rounds(), 1);
        assert_eq!(replay.round.entry.stop, None);
    }
}

#[test]
fn s5_with_only_a_preferred_equipment_goal_keeps_the_cultivation_slot() {
    let mut config = config(true);
    config.season.season = Season::S5;
    assert!(!config.common.save_cleared_runs);
    let target = GoalTarget::collection(
        GoalKind::Gear(GearSlot::Weapon),
        "幻影匕首",
        vec!["幻影匕首".into()],
        1,
        false,
    );
    let mut replay = Replay::new(config, vec![target]);
    replay.begin();
    replay.finish_boss();

    let mut view = RoundObservation::default();
    view.common.storage.cultivation_slot = 1;
    view.common.storage.removable = [Some(false), Some(true), Some(false)];
    view.common.storage.delete_points[1] = Some(LogicalPoint::new(834, 583));
    replay.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
    assert_eq!(
        replay.round.common.storage_disposition(),
        Some(StorageDisposition::Keep)
    );
    replay.settle();
    assert_eq!(replay.round.entry.consecutive_rounds(), 1);
    assert_eq!(replay.round.entry.stop, None);
}

#[test]
fn attaching_to_an_opening_can_choose_the_neutral_pool_without_team_dispatch() {
    for (initial, progressed, element) in [
        (PageId::OpeningDestiny, false, None),
        (PageId::Route, false, None),
        (PageId::Event, false, None),
        (PageId::Event, true, None),
        (PageId::Event, false, Some(0)),
    ] {
        let mut config = config(false);
        config.cards.enabled = true;
        config.routes.event.enabled = true;
        config.routes.event.declare_battle = true;
        config.routes.event.opening_policy = OpeningPolicy::NeutralCard;
        config.neutral_season = Some(3);
        config.entered_codex = Some(CodexDetails {
            element,
            ..Default::default()
        });
        config.neutral.configured.insert(
            "梦之边境".into(),
            NeutralMetadata {
                id: "target".into(),
                rarity: NeutralRarity::Rare,
                tag: "ds03".into(),
            },
        );
        let mut replay = Replay::new(config, vec![card_target()]);
        if progressed {
            replay.round.goals.observe_checkpoint(1.0).unwrap();
        }
        if initial != PageId::Event {
            for _ in 0..2 {
                assert!(matches!(
                    replay.observe(initial, None, &RoundObservation::default()),
                    EngineStep::Wait(_)
                ));
            }
        }
        let mut view = RoundObservation::default();
        view.route.event.messenger = true;
        view.route.event.can_declare_battle = Some(true);
        view.route.event.identity = EventIdentity::Verified;
        view.route.event.stage = Some("uk_sys_s02_01a".into());
        view.route.event.options = [
            "uk_sys_s02_01a_s6",
            "uk_sys_s02_01a_s5",
            "uk_sys_s02_01a_s10",
        ]
        .into_iter()
        .map(|id| EventOption {
            key: id.into(),
            available: Some(true),
            ..Default::default()
        })
        .collect();
        let intent = replay.send(PageId::Event, Some(3), &view, ActionTag::EventChoice);
        let point = if progressed || element == Some(0) {
            (1185, 599)
        } else {
            (640, 575)
        };
        assert_eq!(
            intent.input,
            InputCommand::Tap(LogicalPoint::new(point.0, point.1)),
            "{initial:?}"
        );
    }
}

fn three_slots(cultivation: u8) -> RoundObservation {
    let mut view = RoundObservation::default();
    view.common.storage.cultivation_slot = cultivation;
    view.common.storage.removable = [Some(true); 3];
    view.common.storage.delete_points = [427, 834, 1238].map(|x| Some(LogicalPoint::new(x, 583)));
    view
}

#[test]
fn e06_unowned_storage_is_disassembled_without_claiming_a_save() {
    for origin in [
        "cold",
        "restart",
        "midgame",
        "reopen",
        "restart_after_withdrawal",
    ] {
        let mut run = Replay::new(config(true), vec![card_target()]);
        let initial = run.round.goals.clone();
        if origin == "midgame" {
            run.observe(PageId::Story, None, &RoundObservation::default());
        }
        if !matches!(origin, "cold" | "midgame") {
            run.begin();
            receive_card(&mut run);
            run.finish_boss();
            if origin == "reopen" {
                run.round.prepare_reopen_on_route();
            } else {
                run.round.restart(run.sequence * 600 + 2, &initial);
            }
        }
        if origin == "restart_after_withdrawal" {
            run.round.common.flow.escape_seen = true;
        }
        let mut view = three_slots(match origin {
            "cold" | "reopen" => 0,
            "restart" | "midgame" => 1,
            _ => 2,
        });
        for (slot, point) in view.common.storage.delete_points.into_iter().enumerate() {
            let action = run.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
            assert_eq!(action.input, InputCommand::Tap(point.unwrap()), "{origin}");
            view.common.storage.removable[slot] = Some(false);
        }
        run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
        assert_eq!(run.round.common.storage_disposition(), None);
        run.settle();
        assert_eq!(run.round.qualified_saves(), 0);
        assert_eq!(run.round.entry.consecutive_rounds(), 0);
        assert_eq!(run.round.entry.completed_rounds(), 0);
    }
}

#[test]
fn unowned_warehouse_and_collapse_continue_without_requesting_treatment() {
    use sugar_core::{entry::CultivationTarget, rules_common::ClinicMode};
    for clinic in [
        ClinicMode::Disabled,
        ClinicMode::Consultation,
        ClinicMode::Gold,
    ] {
        for chapter in [
            sugar_core::entry::Chapter::Season,
            sugar_core::entry::Chapter::Zero,
        ] {
            let mut cfg = config(true);
            cfg.entry.chapter = chapter;
            cfg.entry.auto_character = CultivationTarget::from_name("海德玛丽");
            cfg.common.clinic = clinic;
            let mut run = Replay::new(cfg, vec![card_target()]);
            let mut storage = three_slots(1);
            storage.common.storage.removable = [Some(false); 3];
            storage.common.storage.cultivation_collapsed = true;
            run.send(
                PageId::StorageList,
                None,
                &storage,
                ActionTag::StorageContinue,
            );
            run.send(
                PageId::CollapseNotice,
                None,
                &RoundObservation::default(),
                ActionTag::CollapseContinue,
            );
            run.settle();
            assert_eq!(run.round.common.storage_disposition(), None);
            assert_eq!(run.round.qualified_saves(), 0);
            assert_eq!(run.round.entry.completed_rounds(), 0);
            assert_eq!(run.round.entry.consecutive_rounds(), 0);
        }
    }
}

#[test]
fn e06_rejoining_leaves_locked_slots_and_requires_visible_delete_icons() {
    for actor in [0, 1, 2, u8::MAX] {
        let mut run = Replay::new(config(true), vec![]);
        let mut view = three_slots(actor);
        // The left save is locked and the right has no verified delete button.
        view.common.storage.removable[0] = Some(false);
        view.common.storage.delete_points[2] = None;
        let deletion = run.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
        assert_eq!(
            deletion.input,
            InputCommand::Tap(LogicalPoint::new(834, 583))
        );
        view.common.storage.removable[1] = Some(false);
        // Keep observing long enough for the existing unread fallback.
        for _ in 0..6 {
            assert!(matches!(
                run.observe(PageId::StorageList, None, &view),
                EngineStep::Wait(_)
            ));
        }
        run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
        assert_eq!(run.round.common.storage_disposition(), None);
    }
}

#[test]
fn f041_untreated_collapse_counts_only_the_earned_save_once() {
    for (met, collapsed) in [(true, true), (false, true), (true, false)] {
        let mut cfg = config(true);
        cfg.common.clinic = sugar_core::rules_common::ClinicMode::Disabled;
        cfg.common.save_cleared_runs = true;
        let mut run = Replay::new(cfg, vec![card_target()]);
        run.begin();
        if met {
            receive_card(&mut run);
        }
        run.finish_boss();
        let mut view = three_slots(1);
        view.common.storage.removable = [Some(false); 3];
        view.common.storage.cultivation_collapsed = collapsed;
        run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
        if collapsed && met {
            let hold = (0..6)
                .map(|_| run.observe(PageId::CollapseNotice, None, &RoundObservation::default()))
                .find(|step| !matches!(step, EngineStep::Wait(_)))
                .unwrap();
            assert_eq!(
                hold,
                EngineStep::HoldForUser(sugar_core::PauseReason::QualifiedCollapse)
            );
            assert_eq!(run.round.qualified_saves(), 0);
            // The player returns to a warehouse view that still shows their save.
            run.round
                .control(run.sequence * 600 + 1, EngineEvent::Resume);
            run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
        } else if collapsed {
            run.send(
                PageId::CollapseNotice,
                None,
                &RoundObservation::default(),
                ActionTag::CollapseContinue,
            );
        }
        run.settle();
        run.settle();
        assert_eq!(run.round.qualified_saves(), u16::from(collapsed && met));
        assert_eq!(run.round.entry.consecutive_rounds(), u16::from(collapsed));
    }
}

#[test]
fn qualified_collapse_handoff_requires_visible_storage_outcome() {
    use sugar_core::rules_common::{ClinicMode, StorageResult};
    for treated in [false, true] {
        let mut cfg = config(true);
        cfg.common.clinic = ClinicMode::Gold;
        cfg.common.save_cleared_runs = true;
        cfg.entry.qualified_saves = 1;
        let mut run = Replay::new(cfg, vec![card_target()]);
        run.begin();
        receive_card(&mut run);
        run.finish_boss();
        let mut view = three_slots(1);
        view.common.storage.removable = [Some(false); 3];
        view.common.storage.cultivation_collapsed = true;
        run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
        let blank = RoundObservation::default();
        assert!(
            (0..4).any(|_| run.observe(PageId::CollapseNotice, None, &blank)
                == EngineStep::HoldForUser(sugar_core::PauseReason::QualifiedCollapse))
        );
        run.round
            .control(run.sequence * 600 + 1, EngineEvent::Resume);
        if treated {
            run.send(
                PageId::ClinicReport,
                None,
                &blank,
                ActionTag::ClinicReportConfirm,
            );
        }
        run.settle();
        assert_eq!(run.round.qualified_saves(), 0);
        assert_ne!(run.round.entry.stop, Some(EntryStop::QualifiedSaves(1)));
        let settlement = run.round.entry.settlement().unwrap();
        assert_eq!(
            settlement.storage,
            treated.then_some(StorageResult::Discarded)
        );
        assert_eq!(
            settlement.outcome,
            if treated {
                RoundOutcome::Completed
            } else {
                RoundOutcome::Unverified
            }
        );
    }
}

#[test]
fn collapse_only_hands_off_a_fully_verified_collapsed_cultivation_save() {
    use sugar_core::rules_common::ClinicMode;
    let cases = [
        (1, true, true, false, true, true),
        (1, true, false, false, true, true),
        (1, true, true, false, false, false),
        (2, true, false, false, true, false),
        (1, false, true, false, true, false),
        (1, true, true, true, true, false),
        (0, false, false, false, true, false),
    ];
    for (clinic, (total, got, required, unknown, collapsed, hold)) in [
        ClinicMode::Disabled,
        ClinicMode::Consultation,
        ClinicMode::Gold,
    ]
    .into_iter()
    .flat_map(|mode| cases.into_iter().map(move |case| (mode, case)))
    {
        let mut cfg = config(true);
        cfg.common.clinic = clinic;
        cfg.common.save_cleared_runs = true;
        let target = GoalTarget::collection(
            GoalKind::Card,
            "梦之边境",
            vec!["梦之边境".into()],
            total,
            required,
        );
        let mut run = Replay::new(cfg, if total == 0 { vec![] } else { vec![target] });
        run.begin();
        if got {
            receive_card(&mut run);
        }
        if unknown {
            run.round.goals.set_progress_unknown(true);
        }
        run.finish_boss();
        let mut view = three_slots(1);
        view.common.storage.removable = [Some(false), Some(!collapsed), Some(false)];
        view.common.storage.cultivation_collapsed = collapsed;
        run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
        let blank = RoundObservation::default();
        let outcome = (0..6)
            .map(|_| run.observe(PageId::CollapseNotice, None, &blank))
            .find(|step| !matches!(step, EngineStep::Wait(_)))
            .unwrap();
        if hold {
            assert_eq!(
                outcome,
                EngineStep::HoldForUser(sugar_core::PauseReason::QualifiedCollapse)
            );
            assert_eq!(run.round.qualified_saves(), 0);
        } else {
            assert!(
                matches!(outcome, EngineStep::Act(ref action)
                if action.action == if clinic == ClinicMode::Disabled {
                    ActionTag::CollapseContinue
                } else { ActionTag::CollapseTreat }),
                "{outcome:?}"
            );
        }
    }
}

#[test]
fn gold_treatment_does_not_credit_a_deleted_save_or_discard_a_healthy_one() {
    use sugar_core::rules_common::{ClinicMode, StorageResult};
    for collapsed in [true, false] {
        let mut cfg = config(true);
        cfg.common.clinic = ClinicMode::Gold;
        cfg.common.save_cleared_runs = true;
        let mut run = Replay::new(cfg, vec![card_target()]);
        run.begin();
        if !collapsed {
            receive_card(&mut run);
        }
        run.finish_boss();
        let mut view = three_slots(1);
        view.common.storage.removable = [Some(false), Some(!collapsed), Some(false)];
        view.common.storage.cultivation_collapsed = collapsed;
        run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
        let mut room = RoundObservation::default();
        run.send(
            PageId::CollapseNotice,
            None,
            &room,
            ActionTag::CollapseTreat,
        );
        room.common.clinic.patient_present = Some(true);
        room.common.clinic.patient_focused = Some(true);
        run.send(PageId::Waypoint50, None, &room, ActionTag::ClinicOpen);
        run.send(PageId::Clinic, None, &room, ActionTag::ClinicConfirm);
        assert_eq!(
            run.round.common.storage_disposition(),
            Some(StorageDisposition::Keep)
        );
        assert!((0..3).any(|_| matches!(
            run.observe(PageId::ClinicReport, None, &room),
            EngineStep::Collected(receipt) if receipt.action == ActionTag::ClinicConfirm
        )));
        run.send(
            PageId::ClinicReport,
            None,
            &room,
            ActionTag::ClinicReportConfirm,
        );
        room.common.clinic.patient_present = Some(false);
        run.send(
            PageId::Waypoint50,
            None,
            &room,
            ActionTag::ClinicExitAfterPayment,
        );
        run.settle();
        assert_eq!(
            run.round.entry.settlement().unwrap().storage,
            Some(if collapsed {
                StorageResult::Discarded
            } else {
                StorageResult::Qualified
            })
        );
        assert_eq!(run.round.qualified_saves(), u16::from(!collapsed));
        assert_eq!(run.round.entry.consecutive_rounds(), u16::from(!collapsed));
    }
}

#[test]
fn f041_collapse_tracks_actual_treatment_through_clinic_and_return() {
    use sugar_core::rules_common::{ClinicMode, StorageResult};
    for (clinic, treated) in [
        (ClinicMode::Disabled, false),
        (ClinicMode::Gold, false),
        (ClinicMode::Gold, true),
    ] {
        let mut cfg = config(true);
        cfg.common.clinic = clinic;
        cfg.common.save_cleared_runs = false;
        let mut run = Replay::new(cfg, vec![card_target()]);
        run.begin();
        run.finish_boss();
        let mut view = three_slots(1);
        view.common.storage.removable = [Some(false); 3];
        view.common.storage.cultivation_collapsed = true;
        run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
        let tag = if clinic == ClinicMode::Disabled {
            ActionTag::CollapseContinue
        } else {
            ActionTag::CollapseTreat
        };
        run.send(
            PageId::CollapseNotice,
            None,
            &RoundObservation::default(),
            tag,
        );
        // Entering the clinic alone does not prove the player was treated.
        if clinic == ClinicMode::Gold {
            let mut room = RoundObservation::default();
            room.common.clinic.patient_present = Some(treated);
            room.common.clinic.patient_focused = Some(treated);
            if treated {
                run.send(PageId::Waypoint50, None, &room, ActionTag::ClinicOpen);
                run.send(PageId::Clinic, None, &room, ActionTag::ClinicConfirm);
                assert!((0..3).any(|_| matches!(
                    run.observe(PageId::ClinicReport, None, &room),
                    EngineStep::Collected(receipt) if receipt.action == ActionTag::ClinicConfirm
                )));
                run.send(
                    PageId::ClinicReport,
                    None,
                    &room,
                    ActionTag::ClinicReportConfirm,
                );
                for page in [PageId::Story, PageId::Loading] {
                    for _ in 0..3 {
                        run.observe(page, None, &room);
                    }
                    assert_eq!(
                        run.round.common.storage_disposition(),
                        Some(StorageDisposition::Discard)
                    );
                }
                room.common.clinic.patient_present = Some(false);
                run.send(
                    PageId::Waypoint50,
                    None,
                    &room,
                    ActionTag::ClinicExitAfterPayment,
                );
            } else {
                for _ in 0..3 {
                    run.observe(PageId::Waypoint50, None, &room);
                }
            }
            assert_eq!(
                run.round.common.storage_disposition(),
                Some(StorageDisposition::Discard)
            );
        }
        run.settle();
        assert_eq!(
            run.round.entry.settlement().unwrap().storage,
            Some(if treated {
                StorageResult::Discarded
            } else {
                StorageResult::Kept
            })
        );
        assert_eq!(run.round.qualified_saves(), 0);
        assert_eq!(run.round.entry.consecutive_rounds(), 0);
    }
}

#[test]
fn e06_each_owned_slot_is_removed_once_and_only_the_earned_save_counts() {
    for actor in 0..3 {
        for (met, keep_missed) in [(true, false), (false, false), (false, true)] {
            let mut cfg = config(true);
            cfg.common.save_cleared_runs = keep_missed;
            let mut run = Replay::new(cfg, vec![card_target()]);
            run.begin();
            if met {
                receive_card(&mut run);
            }
            run.finish_boss();
            let mut view = three_slots(actor);
            for slot in 0..3 {
                if slot == actor as usize && (met || keep_missed) {
                    continue;
                }
                let action = run.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
                assert_eq!(
                    action.input,
                    InputCommand::Tap(view.common.storage.delete_points[slot].unwrap())
                );
                view.common.storage.removable[slot] = Some(false);
            }
            run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
            assert_eq!(run.round.qualified_saves(), 0);
            run.settle();
            run.settle();
            assert_eq!(run.round.qualified_saves(), u16::from(met));
            assert_eq!(
                run.round.entry.consecutive_rounds(),
                u16::from(met || keep_missed)
            );
            assert_eq!(run.round.entry.completed_rounds(), 1);
        }
    }
}

#[test]
fn e06_cancelled_disassembly_rechecks_the_slot_and_notice_does_not_claim_a_save() {
    let mut run = Replay::new(config(true), vec![card_target()]);
    run.begin();
    receive_card(&mut run);
    run.finish_boss();
    let mut view = three_slots(1);
    let first = run.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
    let blank = RoundObservation::default();
    let confirm = run.send(
        PageId::Confirmation,
        Some(0),
        &blank,
        ActionTag::DismissModal,
    );
    assert_eq!(
        confirm.input,
        InputCommand::Tap(LogicalPoint::new(843, 454))
    );
    // The dialog closed, but cancellation left the first item on screen.
    let retry = run.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
    assert_eq!(first.input, retry.input);
    run.send(
        PageId::Confirmation,
        Some(0),
        &blank,
        ActionTag::DismissModal,
    );
    run.send(PageId::Notice, Some(0), &blank, ActionTag::CloseNotice);
    assert_eq!(run.round.qualified_saves(), 0);
    view.common.storage.removable[0] = Some(false);
    let before = run.sequence;
    let last = run.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
    assert_eq!(last.input, InputCommand::Tap(LogicalPoint::new(1238, 583)));
    assert!(run.sequence - before <= 3);
    view.common.storage.removable[2] = Some(false);
    run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
    run.settle();
    assert_eq!(run.round.qualified_saves(), 1);
    assert_eq!(run.round.entry.consecutive_rounds(), 1);
}

#[test]
fn e06_a_late_delete_button_is_not_skipped_and_a_locked_or_empty_slot_is_not_tapped() {
    let mut run = Replay::new(config(true), vec![card_target()]);
    run.begin();
    receive_card(&mut run);
    run.finish_boss();
    let mut view = three_slots(1);
    view.common.storage.removable = [Some(false), Some(true), None];
    for _ in 0..2 {
        assert!(matches!(
            run.observe(PageId::StorageList, None, &view),
            EngineStep::Wait(_)
        ));
    }
    view.common.storage.removable[2] = Some(true);
    let action = run.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
    assert_eq!(
        action.input,
        InputCommand::Tap(LogicalPoint::new(1238, 583))
    );
    view.common.storage.removable[2] = Some(false);
    run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
    run.settle();
    assert_eq!(run.round.qualified_saves(), 1);
}

#[test]
fn e06_a_completed_slot_cannot_steal_the_next_slots_retry() {
    let mut run = Replay::new(config(true), vec![card_target()]);
    run.begin();
    receive_card(&mut run);
    run.finish_boss();
    let mut view = three_slots(1);
    let first = run.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
    view.common.storage.removable[0] = Some(false);
    let second = run.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
    assert_ne!(first.input, second.input);
    // A late echo of the original board arrives after the first timeout.
    run.sequence += 5;
    view.common.storage.removable[0] = Some(true);
    let retry = run.send(PageId::StorageList, None, &view, ActionTag::StorageDelete);
    assert_eq!(second.input, retry.input);
    view.common.storage.removable = [Some(false), Some(true), Some(false)];
    run.send(PageId::StorageList, None, &view, ActionTag::StorageContinue);
    run.settle();
    assert_eq!(run.round.qualified_saves(), 1);
}

#[test]
fn zero_late_boss_proof_requires_the_result_and_codex_return() {
    use CheckpointObservation::{Reached, Unrecognized};
    use sugar_core::route_map::{MapEvidence, MapTile, NodePosition, RouteNode};
    for (column, stage, claim, expect) in [
        (4, Reached(4), true, true),
        (4, Unrecognized, true, true),
        (4, Unrecognized, false, false),
        (4, Reached(2), true, false),
        (3, Unrecognized, true, false),
    ] {
        let mut cfg = config(true);
        cfg.entry.chapter = sugar_core::entry::Chapter::Zero;
        cfg.entry.complete_rounds = 1;
        cfg.codex.zero_chapter = true;
        cfg.routes.map.farming = true;
        cfg.routes.map.full_flow = true;
        let mut replay = Replay::new(cfg, vec![card_target()]);
        let mut view = RoundObservation::default();
        view.entry.mode = Some(TeamMode::Normal);
        view.entry.team_storage = Some(true);
        replay.send(PageId::Formation, None, &view, ActionTag::TeamEnter);
        let origin = NodePosition::new(3, column).unwrap();
        let mut map = MapEvidence::default();
        map.set_origin(origin, Some(true));
        map.upper = Some(true);
        for row in 1..=5 {
            let next = NodePosition::new(row, column + 1).unwrap();
            map.graph.set_link(origin, next, Some(row == 3));
            if row == 3 {
                map.graph.set_tile(
                    next,
                    Some(MapTile {
                        kind: RouteNode::Battle,
                        reward: Default::default(),
                    }),
                );
            }
        }
        view.route.map = Some(map);
        replay.send(PageId::Route, None, &view, ActionTag::RouteSelect);
        view = RoundObservation::default();
        for _ in 0..3 {
            replay.observe(PageId::Battle, None, &view);
        }
        assert!(!replay.round.common.flow.boss);
        receive_card(&mut replay);
        view.common.checkpoint = stage;
        replay.send(
            PageId::CheckpointNotice,
            Some(0),
            &view,
            ActionTag::CheckpointConfirm,
        );
        assert!(!replay.round.common.flow.cleared);
        for _ in 0..2 {
            replay.observe(PageId::Loading, None, &view);
        }
        view.common.result = ResultOutcome::Normal;
        replay.send(
            PageId::ExplorationResult,
            None,
            &view,
            ActionTag::ExplorationResultContinue,
        );
        assert_eq!(replay.warehouse(Some(true)), Some(StorageDisposition::Keep));
        if claim {
            for candidate in &mut view.codex.candidates {
                candidate.storage = sugar_core::codex_entry::StorageClass::Ordinary;
            }
            replay.send(
                PageId::CodexReward,
                None,
                &view,
                ActionTag::CodexRewardSelect,
            );
            for candidate in &mut view.codex.candidates {
                candidate.highlighted = Some(true);
            }
            replay.send(PageId::CodexReward, None, &view, ActionTag::CodexFreeClaim);
        }
        replay.settle();
        assert_eq!(
            replay.round.entry.completed_rounds(),
            u64::from(expect),
            "{column} {stage:?} {claim}"
        );
        assert_eq!(
            replay.round.entry.stop,
            expect.then_some(EntryStop::Consecutive(1))
        );
    }
}

fn dialogue_after_first_confirm() -> (Replay, RoundObservation, ActionIntent) {
    use sugar_core::{
        BoardFingerprint,
        route_events::{EventTextReview, SelectionProof},
    };

    let mut cfg = config(false);
    cfg.routes.event.enabled = true;
    cfg.routes.event.preferred.insert(
        "dialogue".into(),
        vec!["交谈".into(), "观察".into(), "离开".into()],
    );
    let mut run = Replay::new(cfg, vec![]);
    let mut view = RoundObservation::default();
    let event = &mut view.route.event;
    let labels = ["离开", "观察", "交谈"];
    event.identity = EventIdentity::Verified;
    event.stage = Some("dialogue".into());
    event.board = Some(BoardFingerprint(71));
    event.selected = SelectionProof::SameBoard;
    event.require_verified_options = true;
    event.options = labels
        .map(|name| EventOption {
            key: name.into(),
            available: Some(true),
            ..Default::default()
        })
        .into();
    event.panel_boards = (1..=3).map(|i| Some(BoardFingerprint(i))).collect();
    event.text_review = Some(EventTextReview {
        options: labels.map(|s| Some(s.to_owned())).into(),
        ..Default::default()
    });

    // The dialogue can end between samples. Nothing changes the page visit.
    let pick = run.send(PageId::Event, Some(3), &view, ActionTag::EventChoice);
    assert_eq!(pick.input, InputCommand::Tap([975, 575].into()));
    view.route.event.selected = SelectionProof::Selected;
    view.route.event.selected_ordinal = Some(3);
    let confirm = run.send(PageId::Event, Some(3), &view, ActionTag::EventConfirm);
    assert_eq!(confirm.input, InputCommand::Tap([975, 683].into()));
    (run, view, pick)
}

#[test]
fn same_event_can_confirm_the_next_slot_after_exhausting_the_first() {
    use sugar_core::route_events::SelectionProof;
    let (mut run, mut view, pick) = dialogue_after_first_confirm();
    let retry = run.send(PageId::Event, Some(3), &view, ActionTag::EventConfirm);
    assert_eq!(retry.input, InputCommand::Tap([975, 683].into()));

    view.route.event.selected = SelectionProof::SameBoard;
    view.route.event.selected_ordinal = None;
    let next = run.send(PageId::Event, Some(3), &view, ActionTag::EventChoice);
    assert_eq!(next.visit, pick.visit);
    assert_eq!(next.input, InputCommand::Tap([640, 575].into()));
    view.route.event.selected = SelectionProof::Selected;
    view.route.event.selected_ordinal = Some(2);
    let confirm = run.send(PageId::Event, Some(3), &view, ActionTag::EventConfirm);
    assert_eq!(confirm.input, InputCommand::Tap([640, 683].into()));
}

#[test]
fn dialogue_reselects_once_and_rechecks_the_next_lift_after_delivery_faults() {
    use sugar_core::route_events::SelectionProof;
    let (mut run, mut view, pick) = dialogue_after_first_confirm();
    view.route.event.selected = SelectionProof::SameBoard;
    view.route.event.selected_ordinal = None;
    let retry = run.send(PageId::Event, Some(3), &view, ActionTag::EventChoice);
    assert_eq!(retry.input, pick.input);
    view.route.event.selected = SelectionProof::Selected;
    view.route.event.selected_ordinal = Some(3);
    let confirm = run.send(PageId::Event, Some(3), &view, ActionTag::EventConfirm);
    assert_eq!(confirm.input, InputCommand::Tap([975, 683].into()));

    view.route.event.selected = SelectionProof::SameBoard;
    view.route.event.selected_ordinal = None;
    for report in [DeliveryReport::NotSent, DeliveryReport::DeliveryUnknown] {
        let next = run.send_with_report(
            PageId::Event,
            Some(3),
            &view,
            ActionTag::EventChoice,
            report,
        );
        assert_eq!(next.visit, pick.visit);
        assert_eq!(next.input, InputCommand::Tap([640, 575].into()));
    }
    // An uncertain tap alone is not proof, nor is the old slot's highlight.
    assert!(matches!(
        run.observe(PageId::Event, Some(3), &view),
        EngineStep::Wait(_)
    ));
    view.route.event.selected = SelectionProof::Selected;
    view.route.event.selected_ordinal = Some(3);
    assert!(matches!(
        run.observe(PageId::Event, Some(3), &view),
        EngineStep::Wait(_)
    ));
    view.route.event.selected_ordinal = Some(2);
    let confirm = run.send(PageId::Event, Some(3), &view, ActionTag::EventConfirm);
    assert_eq!(confirm.input, InputCommand::Tap([640, 683].into()));
}

fn r07_opening() -> (Replay, RoundObservation) {
    use sugar_core::{Watchdog, reward_cards::CardIdentity::*, route_events::SelectionProof};
    let mut cfg = config(false);
    cfg.cards.enabled = true;
    cfg.recipient.enabled = true;
    cfg.recipient.actor = GoalActor::Middle;
    cfg.routes.event.enabled = true;
    cfg.routes.event.declare_battle = true;
    cfg.routes.event.opening_policy = OpeningPolicy::NeutralCard;
    cfg.neutral_season = Some(3);
    cfg.neutral.configured.insert(
        "梦之边境".into(),
        NeutralMetadata {
            id: "target".into(),
            rarity: NeutralRarity::Rare,
            tag: "ds03".into(),
        },
    );
    let mut r = Replay::new(cfg, vec![card_target()]);
    r.round.engine = sugar_core::Engine::new(
        EngineConfig {
            watchdog: Watchdog::Disabled,
            ..Default::default()
        },
        0,
    );
    let mut event = RoundObservation::default();
    let e = &mut event.route.event;
    e.messenger = true;
    e.can_declare_battle = Some(true);
    e.identity = EventIdentity::Verified;
    e.stage = Some("uk_sys_s02_01a".into());
    e.options = [
        "uk_sys_s02_01a_s6",
        "uk_sys_s02_01a_s5",
        "uk_sys_s02_01a_s10",
    ]
    .into_iter()
    .map(|id| EventOption {
        key: id.into(),
        available: Some(true),
        ..Default::default()
    })
    .collect();
    r.send(PageId::Event, Some(3), &event, ActionTag::EventChoice);
    event.route.event.selected = SelectionProof::Selected;
    event.route.event.selected_ordinal = Some(2);
    r.send(PageId::Event, Some(3), &event, ActionTag::EventConfirm);
    let mut offer = RoundObservation::default();
    offer.cards.offered = [Unread, Unavailable, Named("梦之边境".into())];
    offer.cards.confirm_ready = Some(false);
    (r, offer)
}

#[test]
fn r07_confirm_retry_uses_readiness_and_hands_off_to_assignment_once() {
    use ActionTag::{FreeRewardConfirm, SelectCard, SimpleRewardConfirm};
    use PageId::{CardOffer, CardRecipient};
    for (ready_at_first, reselect) in [(true, false), (false, false), (false, true)] {
        let (mut r, mut offer) = r07_opening();
        let first = r.send(CardOffer, None, &offer, SelectCard);
        assert_eq!(first.input, InputCommand::Tap(LogicalPoint::new(933, 348)));
        offer.cards.confirm_ready = Some(ready_at_first);
        r.send(CardOffer, None, &offer, SimpleRewardConfirm);
        let confirmed = r.sequence;
        if reselect {
            let retry = r.send(CardOffer, None, &offer, SelectCard);
            assert_eq!(first.input, retry.input);
        }
        offer.cards.confirm_ready = Some(true);
        r.send(CardOffer, None, &offer, SimpleRewardConfirm);
        assert!((r.sequence - confirmed) * 600 >= 3000);
        assert!(!r.round.goals.required_complete());
        let mut view = RoundObservation::default();
        view.recipient.free_ready = Some(true);
        view.recipient.card_title = Some("梦之边境".into());
        r.send(CardRecipient, Some(1), &view, SelectCard);
        view.recipient.selected[1] = Some(true);
        r.send(CardRecipient, Some(1), &view, FreeRewardConfirm);
        for _ in 0..4 {
            r.observe(PageId::Story, None, &RoundObservation::default());
        }
        assert_eq!(
            r.round
                .goals
                .target_receipt_count(GoalKind::Card, &"梦之边境".into()),
            1
        );
        assert!(r.round.goals.required_complete());
    }
}

#[test]
fn r07_not_sent_rolls_back_but_unknown_does_not_repeat_or_credit() {
    use ActionTag::{SelectCard, SimpleRewardConfirm, SkipReward};
    use DeliveryReport::{DeliveryUnknown, NotSent};
    use PageId::CardOffer;
    let (mut r, mut offer) = r07_opening();
    let rejected = r.send_with_report(CardOffer, None, &offer, SelectCard, NotSent);
    assert_eq!(
        r.send(CardOffer, None, &offer, SelectCard).input,
        rejected.input
    );
    offer.cards.confirm_ready = Some(true);
    r.send_with_report(CardOffer, None, &offer, SimpleRewardConfirm, NotSent);
    r.send_with_report(
        CardOffer,
        None,
        &offer,
        SimpleRewardConfirm,
        DeliveryUnknown,
    );
    let next = (0..8)
        .map(|_| r.observe(CardOffer, None, &offer))
        .find(|step| !matches!(step, EngineStep::Wait(_)));
    assert!(matches!(
        next,
        Some(EngineStep::Recover(sugar_core::RecoveryIntent {
            reason: sugar_core::Recovery::RecheckFrame,
            ticket: None,
        }))
    ));
    r.send(CardOffer, None, &offer, SkipReward);
    assert_eq!(
        r.round
            .goals
            .target_receipt_count(GoalKind::Card, &"梦之边境".into()),
        0
    );
}

#[test]
fn r07_disabled_watchdog_still_leaves_an_unread_or_stalled_offer() {
    use ActionTag::{SelectCard, SimpleRewardConfirm, SkipReward};
    use PageId::CardOffer;
    for unread in [false, true] {
        let (mut r, mut offer) = r07_opening();
        if unread {
            offer.cards.offered[2] = sugar_core::reward_cards::CardIdentity::Unread;
            for _ in 0..3 {
                assert!(matches!(
                    r.observe(CardOffer, None, &offer),
                    EngineStep::Wait(_)
                ));
            }
        } else {
            r.send(CardOffer, None, &offer, SelectCard);
            offer.cards.confirm_ready = Some(true);
            r.send(CardOffer, None, &offer, SimpleRewardConfirm);
            r.send(CardOffer, None, &offer, SimpleRewardConfirm);
        }
        r.send(CardOffer, None, &offer, SkipReward);
        r.send(
            PageId::Route,
            None,
            &RoundObservation::default(),
            ActionTag::EscapeMenu,
        );
        assert_eq!(
            sugar_core::strategy::pending_exit_reason(&r.round),
            Some(if unread {
                "开局中立卡名称未读清"
            } else {
                "开局中立卡确认后未进入分配"
            })
        );
        assert!(!r.round.goals.required_complete());
    }
}

#[test]
fn r07_changed_offer_reselects_the_target_before_confirming() {
    use ActionTag::{SelectCard, SimpleRewardConfirm};
    use PageId::CardOffer;
    let (mut r, mut offer) = r07_opening();
    r.send(CardOffer, None, &offer, SelectCard);
    offer.cards.offered.swap(0, 2);
    offer.cards.offered[2] = sugar_core::reward_cards::CardIdentity::Unavailable;
    offer.cards.confirm_ready = Some(true);
    let new_pick = r.send(CardOffer, None, &offer, SelectCard);
    assert_eq!(
        new_pick.input,
        InputCommand::Tap(LogicalPoint::new(345, 348))
    );
    r.send(CardOffer, None, &offer, SimpleRewardConfirm);
    assert!(!r.round.goals.required_complete());
}

#[test]
fn r07_disabled_watchdog_stops_when_even_the_exit_does_not_advance() {
    use ActionTag::{SelectCard, SimpleRewardConfirm, SkipReward};
    use PageId::CardOffer;
    use sugar_core::reward_cards::CardIdentity::{Named, Unavailable};
    for hit in [true, false] {
        let (mut r, mut offer) = r07_opening();
        if hit {
            r.send(CardOffer, None, &offer, SelectCard);
            offer.cards.confirm_ready = Some(true);
            r.send(CardOffer, None, &offer, SimpleRewardConfirm);
            r.send(CardOffer, None, &offer, SimpleRewardConfirm);
        } else {
            offer.cards.offered = [Named("装备包".into()), Unavailable, Unavailable];
        }
        for _ in 0..4 {
            r.send(CardOffer, None, &offer, SkipReward);
        }
        let next = (0..10)
            .map(|_| r.observe(CardOffer, None, &offer))
            .find(|step| !matches!(step, EngineStep::Wait(_)));
        assert_eq!(
            next,
            Some(EngineStep::HoldForUser(
                sugar_core::PauseReason::ActionNeedsUser
            ))
        );
    }
}

#[test]
fn r07_dim_target_resumes_the_same_selection_when_it_lights_up() {
    use ActionTag::{SelectCard, SimpleRewardConfirm};
    use PageId::CardOffer;
    use sugar_core::reward_cards::CardIdentity::{Named, Unavailable};
    let (mut r, mut offer) = r07_opening();
    offer.cards.offered[0] = Named("装备包".into());
    r.send(CardOffer, None, &offer, SelectCard);
    offer.cards.offered[2] = Unavailable;
    assert!(matches!(
        r.observe(CardOffer, None, &offer),
        EngineStep::Wait(_)
    ));
    offer.cards.offered[2] = Named("梦之边境".into());
    let before = r.sequence;
    r.send(CardOffer, None, &offer, SimpleRewardConfirm);
    assert_eq!(r.sequence, before + 1);
}

#[test]
fn r07_single_readable_frame_does_not_prove_a_miss_or_reset_the_window() {
    use sugar_core::reward_cards::CardIdentity::{Named, Unavailable, Unread};
    let (mut r, mut offer) = r07_opening();
    for i in 0..11 {
        offer.cards.offered = [
            if i == 5 {
                Named("装备包".into())
            } else {
                Unread
            },
            Unavailable,
            Unavailable,
        ];
        match r.observe(PageId::CardOffer, None, &offer) {
            EngineStep::Wait(_) if i < 10 => {}
            EngineStep::Act(a) if i == 10 => assert_eq!(a.action, ActionTag::SkipReward),
            other => panic!("frame {i}: {other:?}"),
        }
    }
}

#[test]
fn r07_unstable_non_targets_share_one_window_and_a_visible_target_wins() {
    use sugar_core::reward_cards::CardIdentity::{Named, Unavailable};
    for (alternate, late_target) in [
        (Unavailable, false),
        (Named("拦截".into()), false),
        (Unavailable, true),
    ] {
        let (mut r, mut offer) = r07_opening();
        offer.cards.offered[0] = Named("装备包".into());
        for i in 0..=10 {
            offer.cards.offered[2] = if i == 10 && late_target {
                Named("梦之边境".into())
            } else if i % 2 == 0 {
                alternate.clone()
            } else {
                Named("瞄准射击".into())
            };
            match r.observe(PageId::CardOffer, None, &offer) {
                EngineStep::Wait(_) if i < 10 => {}
                EngineStep::Act(a) if i == 10 && late_target => {
                    assert_eq!(a.action, ActionTag::SelectCard);
                    assert_eq!(a.input, InputCommand::Tap(LogicalPoint::new(933, 348)));
                }
                EngineStep::Act(a) if i == 10 => assert_eq!(a.action, ActionTag::SkipReward),
                other => panic!("frame {i}: {other:?}"),
            }
        }
    }
}

#[test]
fn r07_expired_review_after_notice_allows_the_target_until_skip_is_sent() {
    use ActionTag::{SelectCard, SimpleRewardConfirm, SkipReward};
    use PageId::{CardOffer, Notice};
    use sugar_core::reward_cards::CardIdentity::{Named, Unavailable, Unread};
    for skip in [
        None,
        Some(DeliveryReport::NotSent),
        Some(DeliveryReport::Sent),
    ] {
        let (mut r, mut offer) = r07_opening();
        offer.cards.offered = [Named("装备包".into()), Unavailable, Unavailable];
        for _ in 0..2 {
            assert!(matches!(
                r.observe(CardOffer, None, &offer),
                EngineStep::Wait(_)
            ));
        }
        for _ in 0..7 {
            if let EngineStep::Act(action) = r.observe(Notice, None, &RoundObservation::default()) {
                r.round.control(
                    r.sequence * 600 + 1,
                    EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                );
            }
        }
        // The original review window has elapsed, but the offer just became visible.
        offer.cards.offered[2] = Unread;
        for _ in 0..2 {
            assert!(matches!(
                r.observe(CardOffer, None, &offer),
                EngineStep::Wait(_)
            ));
        }
        if let Some(report) = skip {
            r.send_with_report(CardOffer, None, &offer, SkipReward, report);
        }
        offer.cards.offered[2] = Named("梦之边境".into());
        if skip == Some(DeliveryReport::Sent) {
            r.send(CardOffer, None, &offer, SkipReward);
        } else {
            let before = r.sequence;
            let pick = r.send(CardOffer, None, &offer, SelectCard);
            assert_eq!(r.sequence, before + 1);
            assert_eq!(pick.input, InputCommand::Tap(LogicalPoint::new(933, 348)));
            r.send(CardOffer, None, &offer, SimpleRewardConfirm);
        }
    }
}

#[test]
fn r07_interrupt_return_keeps_the_sent_title_only_on_the_same_offer() {
    use ActionTag::{SelectCard, SimpleRewardConfirm};
    use PageId::{CardDetail, CardOffer, Notice};
    for (interrupt, frames) in [(CardDetail, 2), (Notice, 4)] {
        let (mut r, offer) = r07_opening();
        let first = r.send(CardOffer, None, &offer, SelectCard);
        r.send(CardOffer, None, &offer, SimpleRewardConfirm);
        for _ in 0..frames {
            if let EngineStep::Act(action) =
                r.observe(interrupt, None, &RoundObservation::default())
            {
                r.round.control(
                    r.sequence * 600 + 1,
                    EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                );
            }
        }
        let retry = r.send(CardOffer, None, &offer, SelectCard);
        assert_eq!((retry.visit, retry.input), (first.visit, first.input));
        assert_eq!(r.round.rewards.cards.held_card(), Some("梦之边境".into()));
        assert!(!r.round.goals.required_complete());
    }
}

#[test]
fn r07_late_free_assignment_after_skip_requires_the_confirmed_title() {
    use ActionTag::{EscapeMenu, FreeRewardConfirm, SelectCard, SimpleRewardConfirm, SkipReward};
    use PageId::{CardOffer, CardRecipient, Route, Story};
    for title in [Some("梦之边境"), Some("装备包"), None] {
        let (mut r, mut offer) = r07_opening();
        r.send(CardOffer, None, &offer, SelectCard);
        offer.cards.confirm_ready = Some(true);
        r.send(CardOffer, None, &offer, SimpleRewardConfirm);
        r.send(CardOffer, None, &offer, SimpleRewardConfirm);
        r.send(CardOffer, None, &offer, SkipReward);
        let mut view = RoundObservation::default();
        view.recipient.free_ready = Some(true);
        view.recipient.card_title = title.map(Into::into);
        let matches = title == Some("梦之边境");
        if matches {
            r.send(CardRecipient, Some(1), &view, SelectCard);
            view.recipient.selected[1] = Some(true);
            r.send(CardRecipient, Some(1), &view, FreeRewardConfirm);
        } else {
            r.send(CardRecipient, Some(1), &view, SkipReward);
        }
        assert!(!r.round.goals.required_complete());
        for _ in 0..4 {
            r.observe(Story, None, &RoundObservation::default());
        }
        assert_eq!(
            r.round
                .goals
                .target_receipt_count(GoalKind::Card, &"梦之边境".into()),
            u32::from(matches)
        );
        assert_eq!(r.round.goals.required_complete(), matches);
        if matches {
            for _ in 0..4 {
                assert!(
                    !matches!(r.observe(Route,None,&RoundObservation::default()),EngineStep::Act(a) if a.action==EscapeMenu)
                );
            }
        } else {
            r.send(Route, None, &RoundObservation::default(), EscapeMenu);
        }
    }
}

#[test]
fn r07_opening_title_does_not_follow_unconfirmed_paid_or_independent_rewards() {
    use ActionTag::{SelectCard, SimpleRewardConfirm};
    use PageId::{CardOffer, CardRecipient, Story};
    for case in [
        "unconfirmed",
        "not_sent",
        "paid",
        "independent",
        "restart",
        "changed",
    ] {
        let (mut r, mut offer) = r07_opening();
        r.send(CardOffer, None, &offer, SelectCard);
        if case != "unconfirmed" {
            r.send_with_report(
                CardOffer,
                None,
                &offer,
                SimpleRewardConfirm,
                if case == "not_sent" {
                    DeliveryReport::NotSent
                } else {
                    DeliveryReport::Sent
                },
            );
        }
        match case {
            "independent" => {
                for _ in 0..4 {
                    r.observe(Story, None, &RoundObservation::default());
                }
            }
            "restart" => r
                .round
                .restart(r.sequence * 600 + 2, &r.round.goals.clone()),
            "changed" => {
                offer.cards.offered[2] =
                    sugar_core::reward_cards::CardIdentity::Named("装备包".into());
                for _ in 0..5 {
                    r.observe(CardOffer, None, &offer);
                }
            }
            _ => {}
        }
        let mut view = RoundObservation::default();
        view.recipient.card_title = Some(
            if case == "changed" {
                "装备包"
            } else {
                "梦之边境"
            }
            .into(),
        );
        view.recipient.free_ready = Some(true);
        for _ in 0..8 {
            if let EngineStep::Act(a) = r.observe(
                CardRecipient,
                Some(if case == "paid" { 2 } else { 1 }),
                &view,
            ) {
                if case == "changed" {
                    assert_ne!(a.action, SelectCard, "{case}");
                }
                if case == "paid" {
                    assert_eq!(r.round.rewards.cards.held_card(), None);
                    assert_ne!(a.action, ActionTag::FreeRewardConfirm);
                }
                view.recipient.selected[1] = Some(true);
                r.round.control(
                    r.sequence * 600 + 1,
                    EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
                );
            }
        }
        for _ in 0..4 {
            r.observe(Story, None, &RoundObservation::default());
        }
        assert_eq!(
            r.round
                .goals
                .target_receipt_count(GoalKind::Card, &"梦之边境".into()),
            0,
            "{case}"
        );
    }
}

#[test]
fn free_offer_rechecks_the_selected_slot_before_confirming() {
    use ActionTag::{SelectCard, SimpleRewardConfirm};
    use sugar_core::reward_cards::CardIdentity::{Named, Unavailable, Unread};
    for moved in [false, true] {
        let (mut r, _) = free_card_run();
        let mut v = RoundObservation::default();
        v.cards.offered = [Named("拦截".into()), Unavailable, Named("梦之边境".into())];
        let original = r.send(PageId::CardOffer, None, &v, SelectCard);
        if moved {
            v.cards.offered.swap(0, 2);
            let selected = r.send(PageId::CardOffer, None, &v, SelectCard);
            assert_ne!(original.input, selected.input);
            assert_eq!(
                selected.input,
                InputCommand::Tap(LogicalPoint::new(933, 348))
            );
        } else {
            v.cards.offered[0] = Unread;
        }
        r.send(PageId::CardOffer, None, &v, SimpleRewardConfirm);
        assert_eq!(
            r.round
                .goals
                .target_receipt_count(GoalKind::Card, &"拦截".into()),
            0
        );
    }
}

#[test]
fn a_stuck_free_card_offer_has_a_bounded_fallback() {
    use ActionTag::{RecoveryBack, SelectCard, SimpleRewardConfirm, SkipReward};
    let (mut r, _) = free_card_run();
    let mut v = RoundObservation::default();
    v.cards.offered[0] = sugar_core::reward_cards::CardIdentity::Named("拦截".into());
    let mut sent = vec![];
    for _ in 0..65 {
        if let EngineStep::Act(a) = r.observe(PageId::CardOffer, None, &v) {
            sent.push(a.action);
            if a.action == RecoveryBack {
                break;
            }
            r.round.control(
                r.sequence * 600 + 1,
                EngineEvent::Delivery(a.attempt, DeliveryReport::Sent),
            );
        }
    }
    assert_eq!(sent.first(), Some(&SelectCard));
    assert_eq!(
        sent.iter().filter(|&&a| a == SimpleRewardConfirm).count(),
        2
    );
    assert!(sent.contains(&SkipReward), "{sent:?}");
    assert_eq!(sent.last(), Some(&RecoveryBack));
}

#[test]
fn a_rejected_free_retry_does_not_erase_the_original_sent_assignment() {
    use PageId::{CardRecipient, Notice};
    for (name, count) in [("拦截", 1), ("沉思", 0)] {
        let (mut r, mut view) = free_card_run();
        r.send(CardRecipient, Some(1), &view, ActionTag::SelectCard);
        view.recipient.selected[1] = Some(true);
        let original = r.send(CardRecipient, Some(1), &view, ActionTag::FreeRewardConfirm);
        let refused = r.send_with_report(
            CardRecipient,
            Some(1),
            &view,
            ActionTag::FreeRewardConfirm,
            DeliveryReport::NotSent,
        );
        assert_ne!(original.transaction, refused.transaction);
        let mut notice = RoundObservation::default();
        notice.recipient.readback.notice_name = Some(name.into());
        let mut payments = 0;
        for _ in 0..4 {
            if let EngineStep::Collected(token) = r.observe(Notice, None, &notice) {
                assert_eq!(Some(token.transaction), original.transaction);
                payments += 1;
            }
        }
        assert_eq!(payments, count);
        assert_eq!(
            r.round
                .goals
                .target_receipt_count(GoalKind::Card, &"拦截".into()),
            count
        );
        assert_eq!(r.round.goals.progress_known(GoalKind::Card), count == 1);
    }
}
