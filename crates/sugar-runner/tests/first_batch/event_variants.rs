use super::*;
use sugar_core::{InputCommand, LogicalPoint, route_events::EventIdentity};

#[test]
#[ignore = "requires a photographed S5 workshop event and hybrid OCR"]
fn workshop_does_not_report_catalog_failure_for_its_actual_choices() {
    let pixels = fixture(
        "素材库/原图/事件/S5_凝结于雪上的约定/记忆工坊入口/阶段待核实/记忆工坊入口_e3683db26ad0.png",
    );
    let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
    let mut observer = observer_with(hybrid_models());
    let mut compiled = compile(&mut observer, |values| {
        values["values"]["c22"] = "0".into();
    });
    compiled.round.routes.event.enabled = true;
    assert_eq!(compiled.round.run_season(), sugar_core::seasons::Season::S5);
    observer.configure_vision(Config {
        season: Some(5),
        locale: Some("zh-CN".into()),
        farming_mode: true,
    });
    let mut goals = GoalLedger::new(compiled.goals);
    goals.set_memory_upgrade_pending(false);
    let seen = observer
        .observe(&frame, 1, &compiled.round, &goals)
        .unwrap();
    let review = seen.rules.route.event.text_review.as_ref().unwrap();
    assert!(seen.rules.season.s5.workshop_event, "{review:?}");
    assert_eq!(
        review.options,
        vec![Some("精密加工记忆".into()), Some("就此离开".into())]
    );
    let mut round = Round::new(compiled.engine, compiled.round, goals, 0);
    let mut seq = 1;
    let start = if seen.rules.route.event.title_folded {
        play(
            &mut observer,
            &mut round,
            pixels.clone(),
            &mut seq,
            0,
            ActionTag::EventTitleReveal,
        );
        800
    } else {
        0
    };
    let choice = play(
        &mut observer,
        &mut round,
        pixels,
        &mut seq,
        start,
        ActionTag::EventChoice,
    );
    assert_eq!(choice.input, InputCommand::Tap(LogicalPoint::new(890, 664)));
    assert_eq!(review.issue, None);
}

#[test]
#[ignore = "requires photographed CN beast events and the portable hybrid OCR bundle"]
fn beast_tracks_distinguishes_reward_variants_through_the_round() {
    let mut observer = observer_with(hybrid_models());
    let root = "素材库/原图/事件/裁决之沼/野兽的踪迹";
    let samples = [
        (
            "uk_905_s02_10a",
            "uk_905_s02_10a/未选中_caf83c88566d81c7.png",
            None,
        ),
        (
            "uk_905_s02_10b",
            "uk_905_s02_10b/野兽的踪迹_75f2d20be82b98de.png",
            None,
        ),
        (
            "uk_905_s02_10c",
            "uk_905_s02_10c/野兽的踪迹_RFS-17_1ed20ebe431b3488.png",
            Some("RFS-17"),
        ),
        (
            "uk_905_s02_10c",
            "uk_905_s02_10c/未选中_0739e0f336d4b40c.png",
            Some("讥笑匕首"),
        ),
        (
            "uk_905_s02_10c",
            "uk_905_s02_10c/野兽的踪迹_7b6b96b618c47853.png",
            None,
        ),
        (
            "uk_905_s02_10c",
            "uk_905_s02_10c/野兽的踪迹_29216f2ca4a28662.png",
            None,
        ),
    ];
    for (stage, path, gear) in samples {
        let pixels = fixture(&format!("{root}/{path}"));
        let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
        for slot in [None, Some(1), Some(2)] {
            observer.clear();
            let mut compiled = compile(&mut observer, |_| {});
            compiled.round.routes.event.enabled = true;
            if let Some(slot) = slot {
                compiled.round.routes.event.preferred.insert(
                    stage.into(),
                    vec![format!("{stage}_s{slot}").as_str().into()],
                );
            }
            let goals = GoalLedger::new(compiled.goals);
            let seen = observer
                .observe(&frame, 1, &compiled.round, &goals)
                .unwrap();
            let event = &seen.rules.route.event;
            println!(
                "{path} {slot:?} {:?} {:?} {:?} {:?}",
                event.stage, event.title, event.text_review, event.panel_text
            );
            assert_eq!(event.identity, EventIdentity::Verified, "{path}");
            assert_eq!(event.stage.as_ref().map(|s| s.as_str()), Some(stage));
            assert_eq!(event.text_review.as_ref().and_then(|r| r.issue), None);
            if let Some(gear) = gear {
                assert!(
                    event.options[1]
                        .direct
                        .equipment
                        .iter()
                        .any(|item| item.as_str() == gear)
                );
            }
            if event.selected_ordinal.is_some() {
                continue;
            }
            let folded = event.title_folded;
            let mut round = Round::new(compiled.engine, compiled.round, goals, 0);
            let mut seq = 1;
            let start = if folded {
                play(
                    &mut observer,
                    &mut round,
                    pixels.clone(),
                    &mut seq,
                    0,
                    ActionTag::EventTitleReveal,
                );
                800
            } else {
                0
            };
            let choice = play(
                &mut observer,
                &mut round,
                pixels.clone(),
                &mut seq,
                start,
                ActionTag::EventChoice,
            );
            let slot = slot.unwrap_or(if stage.ends_with("10a") { 1 } else { 2 });
            assert_eq!(
                choice.input,
                InputCommand::Tap(LogicalPoint::new([472, 807][slot - 1], 575)),
                "{path}"
            );
        }
    }
}

#[test]
#[ignore = "uses a CN gallery screenshot with three injected reward variants"]
fn gallery_appraisal_binds_only_when_the_visible_body_proves_a_branch() {
    use sugar_vision::{Crop, OcrLine, OcrProvider, OcrResult, OcrSite};

    struct GalleryOcr {
        live: sugar_ocr_onnx::LocalOcr,
        branch: Option<usize>,
    }
    impl OcrProvider for GalleryOcr {
        fn recognize(&self, site: OcrSite, crop: Crop<'_>) -> Option<OcrResult> {
            let mut result = self.live.recognize(site, crop)?;
            if let Some(branch) = self.branch
                && site == OcrSite::EventChoiceText
                && let OcrResult::Text(lines) = &mut result
                && let Some(slot) = lines.first().and_then(|line| {
                    ["杰作", "神话", "残片"]
                        .iter()
                        .position(|ending| line.text.ends_with(ending))
                })
            {
                let effect = [
                    [
                        "赋予1张随机卡牌卡利戈闪光",
                        "赋予1张随机卡牌卡利戈闪光",
                        "赋予1张所选卡牌卡利戈闪光",
                    ],
                    ["信用点增加200", "信用点增加200", "信用点增加300"],
                    ["随机获得传说装备", "随机获得传说装备", "随机获得神话装备"],
                ][branch][slot];
                let prefix = ["生命值恢复20%，", "己方压力减少3，", ""][slot];
                lines.truncate(1);
                lines.push(OcrLine {
                    text: format!("{prefix}{effect}"),
                    rect: Some([8., 34., 247., 51.]),
                });
            }
            Some(result)
        }

        fn clear_cache(&self) {
            self.live.clear_cache();
        }
    }

    let pixels = fixture(
        "素材库/原图/事件/S3/渴望的品鉴/uk_402_s01_13b-3/渴望的品鉴_child-unselected_b70a3479235d.png",
    );
    let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
    let stages = ["uk_402_s01_13b-1", "uk_402_s01_13b-2", "uk_402_s01_13b-3"];
    for branch in [None, Some(0), Some(1), Some(2)] {
        let mut observer = LiveObserver::load(
            required_path("SUGAR_AUDIT_ASSETS"),
            Config::default(),
            GalleryOcr {
                live: sugar_ocr_onnx::LocalOcr::load(&hybrid_models()),
                branch,
            },
            None,
        )
        .unwrap();
        let mut compiled = compile(&mut observer, |_| {});
        compiled.round.routes.event.enabled = true;
        for (slot, stage) in stages.into_iter().enumerate() {
            let ordinal = if branch.is_none() { 1 } else { slot + 1 };
            compiled.round.routes.event.preferred.insert(
                stage.into(),
                vec![format!("{stage}_s{ordinal}").as_str().into()],
            );
        }
        let goals = GoalLedger::new(compiled.goals);
        let seen = observer
            .observe(&frame, 1, &compiled.round, &goals)
            .unwrap();
        let event = &seen.rules.route.event;
        println!(
            "gallery {branch:?} {:?} {:?}",
            event.stage, event.text_review
        );
        assert_eq!(
            event.stage.as_ref().map(|s| s.as_str()),
            branch.map(|i| stages[i])
        );
        assert_eq!(
            event.identity,
            if branch.is_some() {
                EventIdentity::Verified
            } else {
                EventIdentity::Ambiguous
            }
        );
        let folded = event.title_folded;
        let mut seq = 1;
        let mut round = Round::new(compiled.engine, compiled.round, goals, 0);
        let start = if folded {
            play(
                &mut observer,
                &mut round,
                pixels.clone(),
                &mut seq,
                0,
                ActionTag::EventTitleReveal,
            );
            800
        } else {
            0
        };
        let choice = play(
            &mut observer,
            &mut round,
            pixels.clone(),
            &mut seq,
            start,
            ActionTag::EventChoice,
        );
        assert_eq!(
            choice.input,
            InputCommand::Tap(LogicalPoint::new([305, 640, 975][branch.unwrap_or(0)], 575))
        );
    }
}

#[test]
#[ignore = "requires CN portraits of repeated shop, equipment and card events"]
fn other_repeated_event_rewards_keep_the_actual_catalog_stage() {
    let mut observer = observer_with(hybrid_models());
    for (stage, path) in [
        (
            "uk_900_s02_04a",
            "降临的混沌/机械装置的泉水/uk_900_s02_04a/标题与完整选项_899af3f07f2bdb90.png",
        ),
        (
            "uk_900_s02_04c",
            "降临的混沌/机械装置的泉水/uk_900_s02_04c/标题与完整选项_0398629c07a9c645.png",
        ),
        (
            "uk_904_s01_02a",
            "雾之都市/亡魂之花/uk_904_s01_02a/标题与完整选项_a174e4288d677e2d.png",
        ),
        (
            "uk_904_s01_02b",
            "雾之都市/亡魂之花/uk_904_s01_02b/标题与完整选项_9508d02665c3d96d.png",
        ),
    ] {
        observer.clear();
        let mut compiled = compile(&mut observer, |_| {});
        compiled.round.routes.event.enabled = true;
        let goals = GoalLedger::new(compiled.goals);
        let pixels = fixture(&format!("素材库/原图/国服/简体/事件/{path}"));
        let frame = RgbaFrame::new(pixels.into_raw()).unwrap();
        let seen = observer
            .observe(&frame, 1, &compiled.round, &goals)
            .unwrap();
        let evidence = &seen.rules.route.event;
        println!(
            "{path} {:?} {:?} {:?}",
            evidence.stage, evidence.text_review, evidence.panel_text
        );
        assert_eq!(
            evidence.stage.as_ref().map(|stage| stage.as_str()),
            Some(stage)
        );
    }
}

#[derive(Clone, Copy)]
enum BeastRead {
    Full,
    MissingCredit,
    MissingFlashReward,
    MissingFlash,
}

struct BeastOcr {
    live: sugar_ocr_onnx::LocalOcr,
    read: BeastRead,
}

impl sugar_vision::OcrProvider for BeastOcr {
    fn recognize(
        &self,
        site: sugar_vision::OcrSite,
        crop: sugar_vision::Crop<'_>,
    ) -> Option<sugar_vision::OcrResult> {
        use sugar_vision::{OcrResult, OcrSite};
        let mut result = self.live.recognize(site, crop)?;
        if site == OcrSite::EventChoiceText
            && let OcrResult::Text(lines) = &mut result
        {
            match (self.read, lines.first().map(|line| line.text.as_str())) {
                (BeastRead::MissingFlashReward, Some(title)) if title.contains("巨大的脚印") =>
                {
                    lines.truncate(1);
                }
                (BeastRead::MissingFlash, Some(title)) if title.contains("巨大的脚印") => {
                    lines.clear();
                }
                (BeastRead::MissingCredit, Some(title)) if title.contains("翻找舰载机") => {
                    lines.truncate(2);
                    if let Some(body) = lines.get_mut(1)
                        && let Some(end) = body.text.find(']')
                    {
                        body.text.truncate(end + 1);
                    }
                }
                _ => {}
            }
        }
        Some(result)
    }
}

#[test]
#[ignore = "requires photographed CN beast events and the portable hybrid OCR bundle"]
fn partial_beast_reward_preserves_the_readable_player_preference() {
    let pixels = image(&required_path("SUGAR_EV_BEAST_LIVE"));
    let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
    for (read, preferred, expected) in [
        (BeastRead::Full, [1, 1], 472),
        (BeastRead::Full, [2, 2], 807),
        (BeastRead::MissingCredit, [1, 1], 472),
        (BeastRead::MissingCredit, [2, 1], 472),
        (BeastRead::MissingFlashReward, [2, 2], 807),
    ] {
        let mut observer = LiveObserver::load(
            required_path("SUGAR_AUDIT_ASSETS"),
            Config::default(),
            BeastOcr {
                live: sugar_ocr_onnx::LocalOcr::load(&hybrid_models()),
                read,
            },
            None,
        )
        .unwrap();
        let mut compiled = compile(&mut observer, |_| {});
        compiled.round.routes.event.enabled = true;
        for (stage, ordinal) in ["uk_905_s02_10a", "uk_905_s02_10c"]
            .into_iter()
            .zip(preferred)
        {
            compiled.round.routes.event.preferred.insert(
                stage.into(),
                vec![format!("{stage}_s{ordinal}").as_str().into()],
            );
        }
        let goals = GoalLedger::new(compiled.goals);
        let seen = observer
            .observe(&frame, 1, &compiled.round, &goals)
            .unwrap();
        let event = &seen.rules.route.event;
        if !matches!(read, BeastRead::Full) {
            assert_eq!(
                event.identity,
                EventIdentity::Ambiguous,
                "{:?}",
                event.panel_text
            );
            assert!(event.stage.is_none());
            assert_eq!(event.catalog_candidates.len(), 1);
            assert_eq!(event.catalog_candidates[0].stage.as_str(), "uk_905_s02_10c");
        }
        let mut round = Round::new(compiled.engine, compiled.round, goals, 0);
        let mut seq = 1;
        let start = if event.title_folded {
            play(
                &mut observer,
                &mut round,
                pixels.clone(),
                &mut seq,
                0,
                ActionTag::EventTitleReveal,
            );
            800
        } else {
            0
        };
        let choice = play(
            &mut observer,
            &mut round,
            pixels.clone(),
            &mut seq,
            start,
            ActionTag::EventChoice,
        );
        assert_eq!(
            choice.input,
            InputCommand::Tap(LogicalPoint::new(expected, 575))
        );
        assert!(
            seq <= 8,
            "selection should use the verified slot without waiting"
        );
    }
}

#[test]
#[ignore = "requires the CN beast diagnostic and hybrid OCR"]
fn visible_equipment_can_be_picked_before_the_branch_is_proven() {
    use sugar_core::{GearSlot, GoalTarget};

    let pixels = image(&required_path("SUGAR_EV_BEAST_LIVE"));
    let frame = RgbaFrame::new(pixels.clone().into_raw()).unwrap();
    let mut observer = LiveObserver::load(
        required_path("SUGAR_AUDIT_ASSETS"),
        Config::default(),
        BeastOcr {
            live: sugar_ocr_onnx::LocalOcr::load(&hybrid_models()),
            read: BeastRead::MissingFlash,
        },
        None,
    )
    .unwrap();
    for (preferred, fast) in [
        (None, true),
        (Some(("uk_400_s01_13a", "uk_400_s01_13a_s2")), true),
        (Some(("uk_905_s02_10a", "uk_905_s02_10a_s1")), false),
    ] {
        observer.clear();
        let mut compiled = compile(&mut observer, |_| {});
        compiled.round.routes.event.enabled = true;
        if let Some((stage, option)) = preferred {
            compiled
                .round
                .routes
                .event
                .preferred
                .insert(stage.into(), vec![option.into()]);
        }
        let target: sugar_core::GoalName = "RFS-17".into();
        compiled.goals.targets = vec![GoalTarget::collection(
            GoalKind::Gear(GearSlot::Weapon),
            "RFS-17",
            vec![target.clone()],
            1,
            false,
        )];
        let goals = GoalLedger::new(compiled.goals);
        let seen = observer
            .observe(&frame, 1, &compiled.round, &goals)
            .unwrap();
        let event = &seen.rules.route.event;
        assert!(event.stage.is_none());
        assert!(event.catalog_candidates.is_empty());
        assert_eq!(event.options[1].visible_equipment, Some(target.clone()));
        let scope = event.equipment_preference_scope.as_deref().unwrap();
        assert!(scope.iter().any(|stage| stage.as_str() == "uk_905_s02_10a"));
        assert!(!scope.iter().any(|stage| stage.as_str() == "uk_400_s01_13a"));
        let mut round = Round::new(compiled.engine, compiled.round, goals, 0);
        let mut seq = 1;
        let choice = play(
            &mut observer,
            &mut round,
            pixels.clone(),
            &mut seq,
            0,
            ActionTag::EventChoice,
        );
        assert_eq!(choice.input, InputCommand::Tap(LogicalPoint::new(807, 575)));
        assert_eq!(seq == 5, fast, "preference {preferred:?}, sequence {seq}");
        assert!(
            round
                .goals
                .gear_targets(GearSlot::Weapon)
                .contains(&&target)
        );
    }
}
