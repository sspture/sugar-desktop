use super::*;
use serde_json::Value;
use sugar_core::{
    FrameSnapshot, GearQuality, GearSlot, GoalActor, GoalStatus, InputCommand, LogicalPoint,
    PageId,
    codex_entry::{CodexDetails, CodexSlot, CodexTarget, StorageClass},
    entry::{FormationJob, FormationSlot},
    reward_equipment::{EngravingRead, GearEvidence, GearIdentity},
    round::RoundObservation,
    route_handlers::needs_from_ledger,
    route_map::FloorProgress,
    rules_common::{StorageDisposition, StorageResult},
};

#[derive(Default)]
struct Clock(u64);

impl Clock {
    fn step(&mut self, round: &mut Round, page: PageId, obs: &RoundObservation) -> EngineStep {
        self.0 += 250;
        let step = round
            .on_frame(self.0, FrameSnapshot::known(self.0, page), obs)
            .engine;
        if let EngineStep::Act(action) = &step {
            round.control(
                self.0 + 1,
                EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
            );
        }
        step
    }
    fn next(&mut self, round: &mut Round, page: PageId, obs: &RoundObservation) -> EngineStep {
        for _ in 0..32 {
            let step = self.step(round, page, obs);
            if !matches!(step, EngineStep::Wait(_) | EngineStep::Collected(_)) {
                return step;
            }
        }
        panic!("{page:?} did not advance")
    }
    fn send(
        &mut self,
        round: &mut Round,
        page: PageId,
        obs: &RoundObservation,
        expected: ActionTag,
    ) -> InputCommand {
        let step = self.next(round, page, obs);
        let EngineStep::Act(action) = step else {
            panic!("{page:?} expected {expected:?}, got {step:?}")
        };
        assert_eq!(action.action, expected);
        action.input
    }
}
fn tap(x: u16, y: u16) -> InputCommand {
    InputCommand::Tap(LogicalPoint::new(x, y))
}

fn check_codex(clock: &mut Clock, round: &mut Round, element: u8, correct_map: bool) {
    let mut obs = RoundObservation::default();
    let CodexTarget::Map(map) = round.config.codex.target else {
        panic!()
    };
    obs.codex.selected_slot = Some(match round.config.codex.slot {
        CodexSlot::Fixed(i) => i,
        CodexSlot::Current => 0,
    });
    obs.codex.slot_empty = Some(false);
    obs.codex.slot_details = CodexDetails {
        map: Some(if correct_map {
            map
        } else if map == 1 {
            2
        } else {
            1
        }),
        element: Some(element),
    };
    obs.codex.slot_enter_ready = Some(true);
    obs.codex.slot_storage = StorageClass::Ordinary;
    if let CodexSlot::Fixed(_) = round.config.codex.slot {
        clock.send(round, PageId::CodexSlot, &obs, ActionTag::SelectCard);
    }
    clock.send(
        round,
        PageId::CodexSlot,
        &obs,
        if correct_map && element == 5 {
            ActionTag::CodexEnter
        } else {
            ActionTag::CodexReplace
        },
    );
}

#[test]
#[ignore = "requires national formation samples and runtime assets"]
fn registered_formation_replay_uses_the_same_order_as_the_18_original_frames() {
    use sugar_core::entry::{CultivationSource, CultivationTarget, RegisteredFormation, TeamMode};

    let mut observer = observer_with(hybrid_models());
    let file = required_path("SUGAR_FORMATION_CASES");
    let samples: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let catalog = SettingsCatalog::new(observer.assets()).unwrap();
    let compiled = SugarSettings::defaults(&catalog)
        .unwrap()
        .compile(&catalog, false)
        .unwrap();
    let mut checked = 0;
    for item in ["live", "historical"]
        .into_iter()
        .flat_map(|group| samples[group].as_array().unwrap())
    {
        let members: [Option<CultivationTarget>; 3] = std::array::from_fn(|i| {
            CultivationTarget::from_name(item["teamLeftToRight"][i].as_str().unwrap())
        });
        let path = file
            .parent()
            .unwrap()
            .join(item["teamImage"].as_str().unwrap());
        let frame = RgbaFrame::new(image(&path).into_raw()).unwrap();
        for (slot, target) in FormationSlot::ALL
            .into_iter()
            .zip(members.map(Option::unwrap))
        {
            let mut cfg = compiled.clone();
            cfg.round.entry.auto_character = Some(target);
            cfg.round.entry.formation_slot = Some(slot);
            cfg.round.entry.registered_formation = RegisteredFormation::new(members, target);
            cfg.round.entry.mode = TeamMode::Normal;
            cfg.round.entry.requires_storage = false;
            cfg.round.entry.chapter = sugar_core::entry::Chapter::Season;
            let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
            round.entry.accept_verified_team();
            let rank = item["actualTopToBottom"]
                .as_array()
                .unwrap()
                .iter()
                .position(|name| name == target.name())
                .unwrap();
            let expected = [GoalActor::Top, GoalActor::Middle, GoalActor::Bottom][rank];
            let position = round.cultivation_position().unwrap();
            assert_eq!(position.actor, expected, "{path:?} {slot:?}");
            assert_eq!(position.source, CultivationSource::RegisteredFormation);
            observer.clear();
            let seen = observer
                .observe(&frame, 1, &round.config, &round.goals)
                .unwrap();
            assert_eq!(seen.diagnosis.frame.page, PageId::Formation);
            assert_eq!(
                seen.rules.entry.jobs,
                members.map(|member| member.map(CultivationTarget::job)),
                "{path:?}"
            );
            let mut view = seen.rules;
            // Use the photographed job recognition while giving both supported team modes the same entry controls.
            view.entry.mode = Some(TeamMode::Normal);
            view.entry.team_ready = true;
            Clock::default().send(&mut round, PageId::Formation, &view, ActionTag::TeamEnter);
            assert_eq!(round.goals.actor(), expected);
            assert_eq!(round.config.recipient.actor, expected);
            checked += 1;
        }
    }
    assert_eq!(checked, 54);
}

#[test]
#[ignore = "requires national formation samples and runtime assets"]
fn mayor_formation_replay() {
    use FormationJob::*;
    let mut observer = observer_with(hybrid_models());
    let file = required_path("SUGAR_FORMATION_CASES");
    let samples: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let picture = |value: &Value| image(&file.parent().unwrap().join(value.as_str().unwrap()));
    let catalog = SettingsCatalog::new(observer.assets()).unwrap();
    let mut draft: Value = serde_json::from_slice(
        &SugarSettings::defaults(&catalog)
            .unwrap()
            .encode_active()
            .unwrap(),
    )
    .unwrap();
    draft["values"]["c2"] = 1.into();
    draft["values"]["c24"] = 1.into();
    draft["values"]["c44"] = 1.into();
    let saved = SugarSettings::decode_active(&serde_json::to_vec(&draft).unwrap(), &catalog)
        .unwrap()
        .recommended_build(&catalog, "S5-01")
        .unwrap();
    let compiled = saved.compile(&catalog, false).unwrap();
    let make_for = |watchdog| {
        let mut cfg = compiled.clone();
        cfg.engine.watchdog = watchdog;
        let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
        round.config.entry.qualified_saves = 1;
        round.config.entry.formation_slot = Some(FormationSlot::Middle);
        assert_eq!(round.goals.actor(), GoalActor::Middle);
        round
    };
    let make = || make_for(compiled.engine.watchdog);
    let mut round = make();
    assert!(round.config.equipment.supplemental);
    forest_choices(&round);
    let mut late = make();
    assert!(matches!(
        Clock::default().next(
            &mut late,
            PageId::EquipmentRecipient,
            &RoundObservation::default()
        ),
        EngineStep::HoldForUser(PauseReason::FormationPosition)
    ));
    check_codex(&mut Clock::default(), &mut make(), 3, true);
    check_codex(&mut Clock::default(), &mut make(), 5, false);
    let mut cold = make();
    Clock::default().send(
        &mut cold,
        PageId::Formation,
        &RoundObservation::default(),
        ActionTag::WaypointReturn,
    );
    observer.prepare(&mut round.config);
    let mut seq = 0;
    {
        let mut unknown_storage = make();
        let mut clock = Clock::default();
        let mut view = RoundObservation::default();
        view.common.storage.removable = [Some(true); 3];
        view.common.storage.delete_points =
            [427, 834, 1238].map(|x| Some(LogicalPoint::new(x, 583)));
        for (slot, point) in view.common.storage.delete_points.into_iter().enumerate() {
            assert_eq!(
                clock.send(
                    &mut unknown_storage,
                    PageId::StorageList,
                    &view,
                    ActionTag::StorageDelete,
                ),
                InputCommand::Tap(point.unwrap())
            );
            view.common.storage.removable[slot] = Some(false);
        }
        clock.send(
            &mut unknown_storage,
            PageId::StorageList,
            &view,
            ActionTag::StorageContinue,
        );
        assert_eq!(unknown_storage.common.storage_disposition(), None);
        assert_eq!(unknown_storage.qualified_saves(), 0);
    }
    let mut manual_round = make();
    let mut clock = Clock::default();
    check_codex(&mut clock, &mut manual_round, 5, true);
    let read = |observer: &mut LiveObserver<_>, round: &Round, seq, value: &Value| {
        let img = RgbaFrame::new(picture(value).into_raw()).unwrap();
        let seen = observer
            .observe(&img, seq, &round.config, &round.goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::Formation);
        seen.rules
    };
    let mut formation = read(
        &mut observer,
        &manual_round,
        seq,
        &samples["nameChecks"]["teamImage"],
    );
    let jobs = std::mem::take(&mut formation.entry.jobs);
    for _ in 0..2 {
        assert!(matches!(
            clock.next(&mut manual_round, PageId::Formation, &formation),
            EngineStep::HoldForUser(PauseReason::FormationPosition)
        ));
        manual_round.control(clock.0 + 1, EngineEvent::Resume);
        assert!(matches!(
            clock.step(&mut manual_round, PageId::Formation, &formation),
            EngineStep::Wait(_)
        ));
    }
    manual_round.choose_cultivation(GoalActor::Bottom);
    clock.send(
        &mut manual_round,
        PageId::Formation,
        &formation,
        ActionTag::TeamEnter,
    );
    let codex = manual_round.config.entered_codex;
    manual_round.config.entry.qualified_saves = 2;
    finish(&mut observer, &mut manual_round, &mut clock, 2);
    formation.entry.jobs = jobs;
    clock.send(
        &mut manual_round,
        PageId::Formation,
        &formation,
        ActionTag::TeamEnter,
    );
    assert_eq!(manual_round.goals.actor(), GoalActor::Bottom);
    assert_eq!(manual_round.config.entered_codex, codex);
    let mut legacy = make();
    legacy.config.entry.auto_character = None;
    Clock::default().send(
        &mut legacy,
        PageId::Formation,
        &formation,
        ActionTag::TeamEnter,
    );
    assert_eq!(legacy.goals.actor(), GoalActor::Middle);
    let fresh = make();
    manual_round.restart_with_config(clock.0 + 5000, compiled.engine, fresh.config, fresh.goals);
    assert_eq!(manual_round.goals.actor(), GoalActor::Middle);
    assert!(manual_round.config.entry.auto_character.is_some());

    for group in ["live", "historical"] {
        for item in samples[group].as_array().unwrap() {
            let mut round = make();
            let team = item["teamLeftToRight"].as_array().unwrap();
            let wanted = team.iter().position(|name| name == "海德玛丽");
            round.config.entry.formation_slot = wanted
                .map(|i| {
                    [
                        FormationSlot::Left,
                        FormationSlot::Middle,
                        FormationSlot::Right,
                    ][i]
                })
                .or(Some(FormationSlot::Middle));
            observer.prepare(&mut round.config);
            let mut clock = Clock::default();
            check_codex(&mut clock, &mut round, 5, true);
            seq += 1;
            let obs = read(&mut observer, &round, seq, &item["teamImage"]);
            let jobs = obs.entry.jobs.map(Option::unwrap);
            for (i, name) in team.iter().enumerate() {
                let job = match samples["jobByCharacter"][name.as_str().unwrap()]
                    .as_str()
                    .unwrap()
                {
                    "前锋" => Vanguard,
                    "守卫" => Guardian,
                    "游侠" => Ranger,
                    "猎人" => Hunter,
                    "奥义师" => Mystic,
                    "操控师" => Controller,
                    _ => unreachable!(),
                };
                assert_eq!(jobs[i], job);
            }
            if wanted.is_none() {
                assert!(matches!(
                    clock.next(&mut round, PageId::Formation, &obs),
                    EngineStep::HoldForUser(PauseReason::FormationBlocked(_))
                ));
                continue;
            }
            let order = item["actualTopToBottom"].as_array().unwrap();
            let i = order.iter().position(|name| name == "海德玛丽").unwrap();
            let actor = [GoalActor::Top, GoalActor::Middle, GoalActor::Bottom][i];
            clock.send(&mut round, PageId::Formation, &obs, ActionTag::TeamEnter);
            assert_eq!(round.goals.actor(), actor);
            assert_eq!(round.config.recipient.actor, actor);
            println!("{} {:?} {actor:?}", item["case"], jobs);
            if matches!(item["case"].as_str(), Some("B" | "C" | "F")) {
                if item["case"] != "C" {
                    let mut pending = obs.clone();
                    pending.entry.jobs = [None; 3];
                    clock.0 += 3000;
                    assert!(!matches!(
                        clock.step(&mut round, PageId::Formation, &pending),
                        EngineStep::HoldForUser(_)
                    ));
                    if item["case"] == "F" {
                        pending.entry.nightmare_confirm_ready = true;
                        clock.send(
                            &mut round,
                            PageId::NightmarePrompt,
                            &pending,
                            ActionTag::NightmareConfirm,
                        );
                    }
                    assert_eq!(round.goals.actor(), actor);
                }
                let index = match actor {
                    GoalActor::Top => 0,
                    GoalActor::Middle => 1,
                    GoalActor::Bottom => 2,
                };
                finish(&mut observer, &mut round, &mut clock, index);
            }
        }
    }
}

fn finish(
    observer: &mut LiveObserver<sugar_ocr_onnx::LocalOcr>,
    round: &mut Round,
    clock: &mut Clock,
    index: usize,
) {
    let initial = round.goals.round();
    for _ in 0..3 {
        clock.step(round, PageId::Route, &RoundObservation::default());
    }
    assert_eq!(round.goals.round(), initial + 1);
    let demands = |round: &Round| {
        needs_from_ledger(
            &round.goals,
            &round.config.routes.gear_profiles,
            Some(FloorProgress::Third),
        )
        .gear
    };
    let needs = demands(round);
    assert!(
        needs[0].battle.wanted && needs[1].shop.wanted && needs[2].event.wanted,
        "{needs:?}"
    );
    for (slot, name, quality) in [
        (GearSlot::Weapon, "混沌之识", GearQuality::Mythic),
        (GearSlot::Armor, "精灵王的金冠", GearQuality::Legendary),
        (GearSlot::Accessory, "深绿黑夜", GearQuality::Legendary),
    ] {
        let mut view = RoundObservation::default();
        view.equipment.recipient = GearEvidence {
            identity: GearIdentity::Known,
            slot: Some(slot),
            name: Some(name.into()),
            quality: Some(quality),
            mark: EngravingRead::Blank,
        };
        view.equipment.refine_ready = true;
        view.equipment.empty_actors = Some([true; 3]);
        view.recipient.free_leave_ready = true;
        let pick = clock.send(
            round,
            PageId::EquipmentRecipient,
            &view,
            ActionTag::SelectCard,
        );
        assert_eq!(pick, tap(807, [215, 375, 535][index]));
        view.recipient.selected[index] = Some(true);
        view.recipient.free_ready = Some(true);
        clock.send(
            round,
            PageId::EquipmentRecipient,
            &view,
            ActionTag::FreeRewardConfirm,
        );
        assert_ne!(round.goals.status(), GoalStatus::Collected);
        let mut receipt = RoundObservation::default();
        receipt.recipient.readback.purchase_gear = Some((slot, name.into()));
        for _ in 0..3 {
            clock.step(round, PageId::ItemReceipt, &receipt);
        }
        assert_eq!(round.goals.worn_gear(slot).unwrap().name.as_str(), name);
        let needs = demands(round);
        assert!(!needs[0].battle.wanted);
        assert_eq!(needs[1].shop.wanted, slot == GearSlot::Weapon);
        assert_eq!(needs[2].event.wanted, slot != GearSlot::Accessory);
        println!("{pick:?} {name} {:?}", round.goals.status());
    }
    assert_eq!(round.goals.status(), GoalStatus::Collected);
    assert!(
        demands(round)
            .iter()
            .all(|g| !g.event.wanted && !g.battle.wanted && !g.shop.wanted)
    );
    for slot in [GearSlot::Weapon, GearSlot::Armor, GearSlot::Accessory] {
        let mut ledger = round.goals.clone();
        let mut receipt = sugar_core::GoalReceipt {
            id: "switch".into(),
            confirmed: true,
            actor: Some(if index == 0 {
                GoalActor::Bottom
            } else {
                GoalActor::Top
            }),
            fact: sugar_core::GoalFact::WornEquipment {
                slot,
                name: "临时装备".into(),
                quality: None,
                unknown: false,
            },
        };
        assert!(!ledger.receive(receipt.clone()).unwrap());
        assert_eq!(ledger.status(), GoalStatus::Collected);
        receipt.id = "worn".into();
        receipt.actor = Some(ledger.actor());
        assert!(ledger.receive(receipt).unwrap());
        assert_ne!(ledger.status(), GoalStatus::Collected);
    }
    round.common.flow.boss = true;
    round.common.flow.cleared = true;
    round.common.flow.result = true;
    let img = RgbaFrame::new(image(&required_path("SUGAR_E06_STORAGE")).into_raw()).unwrap();
    let seen = observer
        .observe(&img, clock.0 + 1, &round.config, &round.goals)
        .unwrap();
    let mut storage = seen.rules;
    assert_eq!(storage.common.storage.cultivation_slot as usize, index);
    assert_eq!(storage.common.storage.removable, [Some(true); 3]);
    for i in 0..3 {
        if i == index {
            continue;
        }
        let point = clock.send(
            round,
            PageId::StorageList,
            &storage,
            ActionTag::StorageDelete,
        );
        assert_eq!(point, tap([427, 834, 1238][i], 583));
        println!("storage remove {point:?}");
        storage.common.storage.removable[i] = Some(false);
    }
    clock.send(
        round,
        PageId::StorageList,
        &storage,
        ActionTag::StorageContinue,
    );
    assert_eq!(
        round.common.storage_disposition(),
        Some(StorageDisposition::Keep)
    );
    assert_eq!(round.qualified_saves(), 0);
    for _ in 0..3 {
        clock.step(round, PageId::CodexReward, &RoundObservation::default());
    }
    assert_eq!(
        round.common.flow.storage_result,
        Some(StorageResult::Qualified)
    );
    round.entry.confirmed_codex_reward();
    for _ in 0..4 {
        clock.step(round, PageId::CodexSystem, &RoundObservation::default());
    }
    assert_eq!(round.qualified_saves(), 1);
    assert_eq!(round.entry.completed_rounds(), 1);
    let limit = round.config.entry.qualified_saves;
    assert_eq!(round.entry.stop.is_some(), limit == 1);
    println!("storage slot {} qualified 1/{limit}", index + 1);
}

fn forest_choices(round: &Round) {
    use sugar_core::{
        PageVisit, RuleContext, RuleDecision,
        route_events::{EventIdentity, EventOption, EventRewards, RewardKind},
        route_handlers::{RouteObservation, Routes},
    };
    for (suffix, answer) in [
        ("a", 2),
        ("a-1", 2),
        ("b", 4),
        ("b-1", 4),
        ("b", 5),
        ("b-1", 5),
    ] {
        let stage = format!("uk_905_s02_14{suffix}");
        let mut obs = RouteObservation::default();
        obs.event.identity = EventIdentity::Verified;
        obs.event.stage = Some(stage.as_str().into());
        obs.event.event_id = Some(stage.as_str().into());
        obs.event.options.push(EventOption {
            key: format!("{stage}_s1").as_str().into(),
            available: Some(true),
            direct: EventRewards {
                kinds: vec![RewardKind::Flash],
                ..Default::default()
            },
            ..Default::default()
        });
        let target = EventRewards {
            equipment: vec!["深绿黑夜".into()],
            ..Default::default()
        };
        let mut option = EventOption {
            key: format!("{stage}_s{answer}").as_str().into(),
            available: Some(true),
            ..Default::default()
        };
        if answer == 5 {
            option.downstream = target;
        } else {
            option.direct = target;
        }
        obs.event.options.push(option);
        let ctx = RuleContext {
            frame: FrameSnapshot {
                subtype: Some(2),
                ..FrameSnapshot::known(1, PageId::Event)
            },
            visit: PageVisit(1),
            now_ms: 1000,
            has_suspended: false,
        };
        let Some(RuleDecision::Offer(choice)) =
            Routes::default().decide(&ctx, &round.config.routes, &obs, &round.goals)
        else {
            panic!("{stage}")
        };
        assert_eq!(choice.input_command(), &tap(807, 575), "{stage} {answer}");
        assert!(round.goals.worn_gear(GearSlot::Accessory).is_none());
        let mut equipped = round.goals.clone();
        assert!(
            equipped
                .receive(sugar_core::GoalReceipt {
                    id: "已有深绿黑夜".into(),
                    confirmed: true,
                    actor: Some(equipped.actor()),
                    fact: sugar_core::GoalFact::Gear {
                        slot: GearSlot::Accessory,
                        name: "深绿黑夜".into(),
                        quality: None,
                        unknown: false
                    }
                })
                .unwrap()
        );
        let Some(RuleDecision::Offer(fallback)) =
            Routes::default().decide(&ctx, &round.config.routes, &obs, &equipped)
        else {
            panic!("{stage}")
        };
        assert_eq!(fallback.input_command(), &tap(472, 575), "{stage} {answer}");
    }
}
