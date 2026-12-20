//! Desktop planning contracts. Only the opt-in tests read local resources.
use super::*;
use crate::{platform::DesktopPreferences, settings::LocalSettings};
use std::{fs, path::Path};
use sugar_core::combat::Strategy;
use sugar_core::{GoalActor, GoalConfig, GoalSection, GoalTarget, settings::SettingsProfile};

fn qualified(count: u16) -> RunLimit {
    RunLimit {
        basis: StopBasis::QualifiedSaves,
        count,
    }
}

fn cards(required: bool) -> GoalLedger {
    GoalLedger::new(GoalConfig {
        actor: GoalActor::Middle,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3: false,
        targets: vec![
            GoalTarget::cards(&[
                ("环绕之光".into(), 2, false),
                ("梦之边境".into(), 1, required),
            ])
            .unwrap(),
        ],
        quotas: Default::default(),
    })
}

#[test]
fn qualified_limits_require_a_full_run_and_a_strict_goal_while_old_preferences_stay_consecutive() {
    let old: DesktopPreferences = serde_json::from_value(json!({"complete_rounds": 3})).unwrap();
    let new: DesktopPreferences = serde_json::from_value(json!({
        "complete_rounds":3,"stop_basis":"qualified_saves"
    }))
    .unwrap();
    let mut config = RoundConfig::default();
    assert!(
        old.run_limit()
            .apply(&mut config, &cards(false))
            .unwrap_err()
            .contains("完整通关")
    );
    RunLimit::default()
        .apply(&mut config, &cards(false))
        .unwrap();
    assert!(
        new.run_limit()
            .apply(&mut config, &cards(true))
            .unwrap_err()
            .contains("完整通关")
    );
    config.entry.track_full_flow = true;
    assert!(
        new.run_limit()
            .apply(&mut config, &cards(false))
            .unwrap_err()
            .contains("必达目标")
    );
    old.run_limit().apply(&mut config, &cards(false)).unwrap();
    assert_eq!(
        (config.entry.complete_rounds, config.entry.qualified_saves),
        (3, 0)
    );
    new.run_limit().apply(&mut config, &cards(true)).unwrap();
    assert_eq!(config.entry.qualified_saves, 3);
    assert_eq!(config.entry.complete_rounds, 0);
    qualified(0).apply(&mut config, &cards(false)).unwrap();
    assert_eq!(
        (config.entry.complete_rounds, config.entry.qualified_saves),
        (0, 0)
    );
}

#[test]
fn mixed_card_rows_split_required_and_preferred_without_hiding_quantities() {
    let rows = serde_json::to_value(plan::goal_rows(&cards(true))).unwrap();
    assert_mixed_cards(&rows);
}

#[test]
fn equipment_rows_keep_icon_ids_and_the_selected_priority_order() {
    use sugar_core::{GearChoice, GearQuality, GearSlot};
    let ledger = GoalLedger::new(GoalConfig {
        actor: GoalActor::Middle,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3: false,
        targets: vec![
            GoalTarget::gear_priorities(
                GearSlot::Weapon,
                true,
                vec![
                    GearChoice {
                        name: "凝结的光辉残片".into(),
                        display_name: "凝聚的辉光残片".into(),
                        quality: Some(GearQuality::Legendary),
                    },
                    GearChoice {
                        name: "RFS-17".into(),
                        display_name: "RFS-17".into(),
                        quality: Some(GearQuality::Rare),
                    },
                ],
            )
            .unwrap(),
        ],
        quotas: Default::default(),
    });
    let rows = serde_json::to_value(plan::goal_rows(&ledger)).unwrap();
    assert_eq!(
        rows[0]["equipment"],
        json!([
            {"slot":"weapon","id":"凝结的光辉残片","name":"凝聚的辉光残片","rarity":"传说"},
            {"slot":"weapon","id":"RFS-17","name":"RFS-17","rarity":"稀有"}
        ])
    );
    assert_eq!(rows[0]["remaining"], 1);
}

fn assert_mixed_cards(rows: &Value) {
    assert_eq!(rows.as_array().unwrap().len(), 2);
    for (index, name, required, count) in [(0, "梦之边境", true, 1), (1, "环绕之光", false, 2)]
    {
        let row = &rows[index];
        assert_eq!(row["label"], name);
        assert_eq!(row["required"], required);
        assert_eq!(row["total"], count);
        assert_eq!(row["remaining"], count);
        assert_eq!(row["acquired"], 0);
    }
}

fn runtime_zip() -> PathBuf {
    std::env::var_os("SUGAR_REPLAY_RUNTIME")
        .expect("set SUGAR_REPLAY_RUNTIME")
        .into()
}

/// Generate an anonymous DS1 from actual runtime controls, never a player's code.
fn sample(catalog: &SettingsCatalog<'_>, required: bool) -> SugarSettings {
    let default = SugarSettings::defaults(catalog).unwrap();
    let mut draft: Value = serde_json::from_slice(&default.encode_active().unwrap()).unwrap();
    for field in ["c7", "c10", "c13", "c17", "c20"] {
        draft["values"][field] = json!(false);
    }
    draft["values"]["c3"] = json!(true);
    for (field, index) in [
        ("c2", 1),
        ("c4", 0),
        ("c5", 0),
        ("c6", 1),
        ("c22", 0),
        ("c25", 6),
    ] {
        draft["values"][field] = json!(index);
    }
    draft["seasonOptions"]["season"] = json!(5);
    draft["seasonOptions"]["targetEnabled"] =
        json!({"engraving":false,"memory":false,"mask":false});
    draft["runOptions"]["neutralCardGoals"] = json!([{
        "name":"梦之边境","count":1,"required":required
    }]);
    SugarSettings::decode_active(&serde_json::to_vec(&draft).unwrap(), catalog).unwrap()
}

#[test]
fn a07_farm_limits_are_scoped_and_hidden_tasks_cannot_start_from_desktop() {
    let profile = || {
        let mut rules = RoundConfig::default();
        rules.routes.map.general_weights = Some([20; 8]);
        RunConfiguration {
            engine: Default::default(),
            rules,
            goals: GoalLedger::new(GoalConfig {
                actor: GoalActor::Middle,
                section: GoalSection::FirstBoss,
                opening_chapter: false,
                linked_s3: false,
                targets: vec![GoalTarget::cards(&[("梦之边境".into(), 1, true)]).unwrap()],
                quotas: Default::default(),
            }),
            vision: Config::default(),
        }
    };
    for limit in [
        qualified(3),
        RunLimit {
            count: 2,
            ..Default::default()
        },
    ] {
        assert!(
            configure_task(profile(), CombatConfig::default(), limit)
                .unwrap_err()
                .contains("完整通关")
        );
        let task = CombatConfig {
            mode: TaskMode::Current,
            strategy: Strategy::Suggest,
            ..Default::default()
        };
        let run = configure_task(profile(), task, limit).unwrap();
        assert_eq!(run.rules.combat, task);
        assert_eq!(run.rules.routes.map.general_weights, Some([20; 8]));
        assert_eq!(run.goals.configured_goals().count(), 0);
        assert_eq!(
            (
                run.rules.entry.complete_rounds,
                run.rules.entry.qualified_saves
            ),
            (0, 0)
        );
    }
    let mut task = CombatConfig {
        strategy: Strategy::Yuki,
        auto_end_turn: true,
        round_limit: 0,
        difficulty: Some(99),
        ..Default::default()
    };
    let farm = configure_task(profile(), task, RunLimit::default()).unwrap();
    assert_eq!(farm.rules.combat.mode, TaskMode::Farm);
    assert_eq!(farm.rules.combat.strategy, Strategy::Auto);
    assert!(!farm.rules.combat.auto_end_turn);
    assert_eq!(farm.goals.configured_goals().count(), 1);
    task.mode = TaskMode::Assist;
    assert!(
        configure_task(profile(), task, qualified(3))
            .unwrap_err()
            .contains("智能辅助暂未开放")
    );
    task.mode = TaskMode::Current;
    assert!(
        configure_task(profile(), task, qualified(3))
            .unwrap_err()
            .contains("友纪出牌暂未开放")
    );
    task.mode = TaskMode::Sortie;
    task.round_limit = 2;
    task.difficulty = Some(65);
    task.accept_entry_cost = true;
    assert!(
        configure_task(profile(), task, qualified(3))
            .unwrap_err()
            .contains("独立出击暂未开放")
    );
    let mut underlying = profile();
    underlying.set_combat(task).unwrap();
    assert_eq!(underlying.rules.combat, task);
    assert_eq!(underlying.goals.configured_goals().count(), 0);
}

async fn replay_session(
    temp: &tempfile::TempDir,
    prepared: Prepared,
) -> (RuntimeManager, watch::Receiver<RunStatus>, String) {
    let manager = RuntimeManager::for_mode(temp.path().join("logs"), false);
    let frame = RgbaFrame::from_capture(vec![0; 1280 * 720 * 4], 1280, 720).unwrap();
    let driver = sugar_driver::ReplayDriver::new(vec![frame; 24], None).with_simulated_delivery([]);
    let session = manager
        .attach(
            driver,
            prepared,
            ConnectionMode::InputEnabled,
            None,
            SessionRecovery::Pause,
        )
        .await
        .unwrap();
    let Worker::Runner { status, .. } = &session.worker else {
        panic!("replay did not create a runner");
    };
    let status = status.clone();
    *manager.session.lock().await = Some(session);
    let id = manager.snapshot().await.session_id.unwrap();
    (manager, status, id)
}

#[tokio::test]
#[ignore = "requires SUGAR_REPLAY_RUNTIME and local catalogs; synthetic frames only"]
async fn a07_invalid_farm_limit_only_blocks_farm_start() {
    let zip = runtime_zip();
    let assets = Assets::load_runtime(&zip).unwrap();
    let catalog = SettingsCatalog::new(&assets).unwrap();
    for (card_enabled, legacy) in [(false, false), (true, false), (true, true)] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("settings");
        let local = Arc::new(LocalSettings::new(home.clone()));
        let mut draft: Value =
            serde_json::from_slice(&sample(&catalog, false).encode_active().unwrap()).unwrap();
        if !card_enabled {
            draft["values"]["c3"] = json!(false);
            draft["runOptions"]["neutralCardGoals"] = json!([]);
        }
        if legacy {
            // Desktop normalizes old c25 values to full flow on read. Keep the
            // original file to verify that changing tasks does not migrate it.
            draft["values"]["c25"] = json!(2);
            draft["runOptions"]["collectionMode"] = json!(true);
            fs::create_dir_all(&home).unwrap();
            fs::write(
                home.join("settings.json"),
                serde_json::to_vec(&draft).unwrap(),
            )
            .unwrap();
        } else {
            local.action(&assets, "save", draft).unwrap();
        }
        let original = fs::read(home.join("settings.json")).unwrap();
        let prepared = prepare(
            zip.clone(),
            local.active(&assets).unwrap(),
            None,
            qualified(3),
        )
        .unwrap();
        assert!(prepared.goals.full_flow());
        assert!(!prepared.rules.season.collecting);
        assert_eq!(local.active(&assets).unwrap().run().collection_mode, legacy);
        assert_eq!(
            prepared.goals.configured_goals().count(),
            usize::from(card_enabled)
        );
        let (manager, mut status, id) = replay_session(&temp, prepared).await;
        manager.set_collection_enabled(true);
        await_status(&mut status, |s| {
            s.diagnosis.is_some() && s.latest_image.is_some()
        })
        .await
        .unwrap();
        manager.set_collection_enabled(false);
        assert_eq!(status.borrow().state, RunState::Idle);

        let start = |battle| {
            manager.control(
                ControlRequest {
                    action: ControlAction::Start,
                    battle,
                },
                Some((Arc::clone(&local), qualified(3))),
            )
        };
        // First Start has exactly the same preferences as the connected session.
        assert!(
            start(CombatConfig::default())
                .await
                .unwrap_err()
                .contains("必达目标")
        );
        let assist = CombatConfig {
            mode: TaskMode::Assist,
            strategy: Strategy::Yuki,
            ..Default::default()
        };
        assert!(
            start(assist)
                .await
                .unwrap_err()
                .contains("智能辅助暂未开放")
        );
        let sortie = CombatConfig {
            mode: TaskMode::Sortie,
            strategy: Strategy::Yuki,
            round_limit: 2,
            accept_entry_cost: true,
            ..Default::default()
        };
        assert!(
            start(sortie)
                .await
                .unwrap_err()
                .contains("独立出击暂未开放")
        );
        assert_eq!(status.borrow().state, RunState::Idle);
        let battle = CombatConfig {
            mode: TaskMode::Current,
            strategy: Strategy::Suggest,
            round_limit: 2,
            ..Default::default()
        };
        start(battle).await.unwrap();
        await_status(&mut status, |s| s.state == RunState::Running)
            .await
            .unwrap();
        {
            let live = status.borrow();
            assert_eq!(live.battle.as_ref().unwrap().config, battle);
            assert_eq!((live.consecutive_limit, live.qualified_limit), (0, 0));
            assert_eq!(live.ledger.configured_goals().count(), 0);
        }
        manager
            .control(
                ControlRequest {
                    action: ControlAction::Stop,
                    battle: Default::default(),
                },
                None,
            )
            .await
            .unwrap();
        assert!(
            manager
                .control(
                    ControlRequest {
                        action: ControlAction::Start,
                        battle: Default::default()
                    },
                    None
                )
                .await
                .unwrap_err()
                .contains("必达目标")
        );
        assert_eq!(status.borrow().state, RunState::Idle);
        assert_eq!(
            manager.snapshot().await.session_id.as_deref(),
            Some(id.as_str())
        );
        assert_eq!(fs::read(home.join("settings.json")).unwrap(), original);
        manager.disconnect().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires SUGAR_REPLAY_RUNTIME and local catalogs; synthetic frames only"]
async fn stopped_session_applies_a_changed_basis_even_when_the_limit_and_script_match() {
    let zip = runtime_zip();
    let assets = Assets::load_runtime(&zip).unwrap();
    let catalog = SettingsCatalog::new(&assets).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let local = Arc::new(LocalSettings::new(temp.path().join("settings")));
    let save = |required| {
        let data = sample(&catalog, required).encode_active().unwrap();
        local
            .action(&assets, "save", serde_json::from_slice(&data).unwrap())
            .unwrap();
    };
    let consecutive = RunLimit {
        basis: StopBasis::Consecutive,
        count: 3,
    };
    save(true);
    let prepared = prepare(zip, local.active(&assets).unwrap(), None, consecutive).unwrap();
    let (manager, mut status, id) = replay_session(&temp, prepared).await;
    let start = |limit| {
        manager.control(
            ControlRequest {
                action: ControlAction::Start,
                battle: CombatConfig {
                    strategy: Strategy::Yuki,
                    auto_end_turn: true,
                    ..Default::default()
                },
            },
            Some((Arc::clone(&local), limit)),
        )
    };
    save(false);
    assert!(start(qualified(3)).await.unwrap_err().contains("必达目标"));
    assert_eq!(status.borrow().state, RunState::Idle);
    save(true);
    let preview = local.action(&assets, "preview_plan", Value::Null).unwrap();
    for (limit, expected) in [
        (qualified(3), (0, 3)),
        (consecutive, (3, 0)),
        (qualified(2), (0, 2)),
    ] {
        start(limit).await.unwrap();
        await_status(&mut status, |view| view.state == RunState::Running)
            .await
            .unwrap();
        {
            let live = status.borrow();
            let battle = &live.battle.as_ref().unwrap().config;
            assert_eq!(
                (battle.mode, battle.strategy, battle.auto_end_turn),
                (TaskMode::Farm, Strategy::Auto, false)
            );
            assert_eq!((live.consecutive_limit, live.qualified_limit), expected);
            assert_eq!(live.qualified_saves, 0);
            assert_eq!(
                serde_json::to_value(plan::goal_rows(&live.ledger)).unwrap(),
                preview["goals"]
            );
            assert_eq!(
                serde_json::to_value(plan::PlanView::from_live(&live.plan, &live.ledger)).unwrap(),
                preview["plan"]
            );
        }
        manager
            .control(
                ControlRequest {
                    action: ControlAction::Stop,
                    battle: Default::default(),
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(status.borrow().state, RunState::Idle);
        assert_eq!(
            manager.snapshot().await.session_id.as_deref(),
            Some(id.as_str())
        );
    }
    // Switching to an independent hand review and back must not replace
    // the saved farm quota with the temporary task's zero quota.
    let advice = sugar_core::combat::CombatConfig {
        mode: sugar_core::combat::TaskMode::Current,
        strategy: sugar_core::combat::Strategy::Suggest,
        ..Default::default()
    };
    for (battle, expected) in [(advice, 0), (Default::default(), 2)] {
        manager
            .control(
                ControlRequest {
                    action: ControlAction::Start,
                    battle,
                },
                None,
            )
            .await
            .unwrap();
        await_status(&mut status, |s| s.state == RunState::Running)
            .await
            .unwrap();
        assert_eq!(status.borrow().qualified_limit, expected);
        let actual = status.borrow().battle.as_ref().unwrap().config;
        assert_eq!(actual.mode, battle.mode);
        assert_eq!(
            actual.strategy,
            if battle == advice {
                Strategy::Suggest
            } else {
                Strategy::Auto
            }
        );
        manager
            .control(
                ControlRequest {
                    action: ControlAction::Stop,
                    battle: Default::default(),
                },
                None,
            )
            .await
            .unwrap();
    }
    manager.disconnect().await.unwrap();
}

#[test]
#[ignore = "read-only player preview; set SUGAR_DASHBOARD_FIXTURE, SUGAR_AUDIT_STATISTICS and SUGAR_REPLAY_RUNTIME"]
fn dashboard_player_replay() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .canonicalize()
        .unwrap();
    let dir = PathBuf::from(std::env::var_os("SUGAR_DASHBOARD_FIXTURE").unwrap())
        .canonicalize()
        .unwrap();
    assert!(dir.starts_with(target) && dir.is_dir());
    let assets = Assets::load_runtime(runtime_zip()).unwrap();
    let catalog = SettingsCatalog::new(&assets).unwrap();
    let home = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("local.sugar.desktop");
    let active_path = home.join("settings.json");
    let before = fs::read(&active_path).unwrap();
    let player = LocalSettings::new(home);
    let plan = player.action(&assets, "preview_plan", Value::Null).unwrap();
    let compiled = compile_profile(&assets, &player.active(&assets).unwrap()).unwrap();
    assert!(plan["goals"] == serde_json::to_value(plan::goal_rows(&compiled.goals)).unwrap());
    assert_eq!(plan["plan"]["fullFlow"], compiled.goals.full_flow());

    let temp = tempfile::tempdir().unwrap();
    let local = LocalSettings::new(temp.path().into());
    let old = local.active(&assets).unwrap();
    for (name, required) in [("中立卡必达", true), ("中立卡优先", false)] {
        let code = SettingsProfile::new(name, sample(&catalog, required))
            .unwrap()
            .export_ds1()
            .unwrap();
        let imported = local
            .action(&assets, "profile_import", json!({"name":name, "code":code}))
            .unwrap();
        let id = &imported["selected"];
        let export = local
            .action(&assets, "profile_export", json!({"id":id}))
            .unwrap();
        assert_eq!(
            SettingsProfile::import_ds1(export["code"].as_str().unwrap(), None, &catalog)
                .unwrap()
                .settings(),
            &sample(&catalog, required)
        );
    }
    let profiles = local.action(&assets, "profile_list", Value::Null).unwrap();
    let preview = |index: usize| {
        local
            .action(&assets, "preview_plan", json!({"id":profiles[index]["id"]}))
            .unwrap()
    };
    assert_eq!(profiles.as_array().unwrap().len(), 2);
    let profile_plan = preview(0);
    assert_mixed_cards(&profile_plan["goals"]);
    assert!(
        preview(1)["goals"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["required"] == false)
    );
    assert!(
        local
            .action(&assets, "preview_plan", json!({"id":"bad"}))
            .is_err()
    );
    assert_eq!(local.active(&assets).unwrap(), old);
    assert!(!temp.path().join("settings.json").exists());
    assert!(fs::read(&active_path).unwrap() == before);

    let data = fs::read(std::env::var_os("SUGAR_AUDIT_STATISTICS").unwrap()).unwrap();
    let snapshot = sugar_runner::StatisticsSnapshot::from_archive(&data).unwrap();
    // Exercise the new scope with a temporary Start marker in the last two
    // archived rounds. The real archive predates markers and stays read-only.
    let mut example: Value = serde_json::from_slice(&data).unwrap();
    let examples = example["rounds"].as_array_mut().unwrap();
    let start = examples.len().saturating_sub(2);
    examples[start]["startsRun"] = json!(true);
    let scoped =
        sugar_runner::StatisticsSnapshot::from_archive(&serde_json::to_vec(&example).unwrap())
            .unwrap();
    let fixture = json!({
        "plan":plan, "profiles":profiles, "profilePlan":profile_plan,
        "statistics":snapshot.page(0), "history":snapshot.page(10),
        "latest":scoped.scoped_page(0, true)
    });
    let output = serde_json::to_string(&fixture).unwrap();
    for key in [
        "code",
        "settings",
        "values",
        "runOptions",
        "seasonOptions",
        "ocr_hashes",
        "account",
    ] {
        assert!(!output.contains(&format!("\"{key}\":")));
    }
    fs::write(dir.join("dashboard-fixture.json"), output).unwrap();
}

#[test]
#[ignore = "national runtime catalog"]
fn mayor_limits_are_local_to_the_active_plan_across_restart() {
    use crate::platform::PlatformStore;
    let zip = PathBuf::from(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap());
    let assets = Assets::load_runtime(&zip).unwrap();
    let catalog = SettingsCatalog::new(&assets).unwrap();
    for base in [
        RunLimit {
            basis: StopBasis::Consecutive,
            count: 3,
        },
        RunLimit::default(),
        qualified(2),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let open = || PlatformStore::open(root.into(), vec![zip.clone()], None, false).unwrap();
        let platform = open();
        let local = LocalSettings::new(root.into());
        let mut prefs = platform.preferences().unwrap();
        prefs.set_run_limit(base);
        prefs.adb_path = "custom-adb".into();
        platform.save(prefs).unwrap();
        let mut draft: Value =
            serde_json::from_slice(&local.active(&assets).unwrap().encode_active().unwrap())
                .unwrap();
        for id in [3, 7, 10, 13, 17, 20] {
            draft["values"][format!("c{id}")] = false.into();
        }
        draft["seasonOptions"]["targetEnabled"] =
            json!({"mask":false,"engraving":false,"memory":false});
        if base == qualified(2) {
            draft["values"]["c7"] = true.into();
            draft["values"]["c8"] = 1.into();
            draft["equipmentChoices"]["weapon"] = json!(["混沌之识"]);
        }
        local.action(&assets, "save", draft).unwrap();
        let id = local
            .action(
                &assets,
                "profile_save",
                json!({"name":"个人","useActiveSettings":true}),
            )
            .unwrap()["selected"]
            .clone();
        let profiles = root.join("settings-profiles.json");
        let original = fs::read(&profiles).unwrap();
        let check = |expected: RunLimit| {
            let reopened = open();
            let settings = LocalSettings::new(root.into());
            let view = settings.preferences_view(&reopened).unwrap();
            assert_eq!(view.preferences.run_limit(), expected);
            assert_eq!(view.preferences.adb_path, "custom-adb");
            assert_eq!(reopened.preferences().unwrap().run_limit(), base);
            let (current, limit) = settings.active_for_start(&assets, base).unwrap();
            assert_eq!(limit, expected);
            let profile = compile_profile(&assets, &current).unwrap();
            if expected == base && base.basis == StopBasis::Consecutive {
                assert!(
                    !profile
                        .goals
                        .progress_rows()
                        .iter()
                        .any(|goal| goal.required)
                );
            }
            let configured = configure_task(profile, CombatConfig::default(), limit).unwrap();
            let entry = configured.rules.entry;
            assert_eq!(
                (entry.complete_rounds, entry.qualified_saves),
                if limit.basis == StopBasis::Consecutive {
                    (limit.count, 0)
                } else {
                    (0, limit.count)
                }
            );
        };
        check(base);
        local
            .action(
                &assets,
                "profile_recommended",
                json!({"id":"S5-01","confirmed":true}),
            )
            .unwrap();
        let active = local.active(&assets).unwrap();
        assert_eq!(active.run().formation_slot, None);
        assert!(
            configure_task(
                compile_profile(&assets, &active).unwrap(),
                CombatConfig::default(),
                qualified(1)
            )
            .is_err()
        );
        assert!(
            local
                .action(&assets, "set_formation_slot", json!("bad"))
                .is_err()
        );
        local
            .action(&assets, "set_formation_slot", json!("right"))
            .unwrap();
        assert_eq!(
            LocalSettings::new(root.into())
                .active(&assets)
                .unwrap()
                .run()
                .formation_slot,
            Some(sugar_core::entry::FormationSlot::Right)
        );
        let selected = local.active(&assets).unwrap();
        let code = SettingsProfile::new("编队格", selected.clone())
            .unwrap()
            .export_ds1()
            .unwrap();
        let imported = SettingsProfile::import_ds1(&code, None, &catalog).unwrap();
        assert_eq!(imported.settings(), &selected);
        check(qualified(1));
        let mut updated = local.preferences_view(&platform).unwrap().preferences;
        updated.complete_rounds = 4;
        local.save_preferences(&platform, updated).unwrap();
        let stale = local.active(&assets).unwrap().encode_active().unwrap();
        local
            .action(
                &assets,
                "save_script",
                serde_json::from_slice(&stale).unwrap(),
            )
            .unwrap();
        check(qualified(4));
        assert!(
            local
                .action(
                    &assets,
                    "profile_load",
                    json!({"confirmed":true,"id":"bad"})
                )
                .is_err()
        );
        check(qualified(4));
        local
            .action(&assets, "profile_load", json!({"confirmed":true,"id":id}))
            .unwrap();
        check(base);
        assert_eq!(local.active(&assets).unwrap().run().formation_slot, None);
        assert_eq!(fs::read(&profiles).unwrap(), original);
    }
}
