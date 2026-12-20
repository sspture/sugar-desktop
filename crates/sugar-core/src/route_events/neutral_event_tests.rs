use super::*;
use crate::InputCommand;

fn frame(page: PageId, sequence: u64, time: u64) -> RuleContext {
    RuleContext {
        frame: FrameSnapshot {
            subtype: Some(3),
            ..FrameSnapshot::known(sequence, page)
        },
        visit: PageVisit(1),
        now_ms: time,
        has_suspended: false,
    }
}

fn binding(ids: &[&str], rarity: NeutralRarity) -> EventEvidence {
    EventEvidence {
        identity: EventIdentity::Verified,
        board: Some(BoardFingerprint(10)),
        stage: Some("uk_sys_s02_01a".into()),
        messenger: true,
        neutral_opening: Some(rarity),
        options: ids
            .iter()
            .map(|id| EventOption {
                key: EventOptionId::from(*id),
                available: Some(true),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn catalog_waypoint_confirmation_and_delayed_reward_unlock_second_waypoint_services() {
    use crate::{
        EventQuotas, GoalActor, GoalConfig, GoalSection,
        route_handlers::{RouteConfig, RouteObservation},
        season_s3::S3ServiceTiming,
        seasons::{Season, SeasonConfig, SeasonEvidence, SeasonState},
    };

    let view = EventEvidence {
        identity: EventIdentity::Verified,
        event_id: Some("uk_sys_s00_99".into()),
        stage: Some("uk_sys_s00_99-1".into()),
        name: Some("航路点".into()),
        board: Some(BoardFingerprint(27)),
        options: vec![EventOption {
            key: "uk_sys_s00_99_s1".into(),
            label: Some("激活航路点".into()),
            available: Some(true),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut title_only = view.clone();
    title_only.event_id = None;
    title_only.options[0].key = EventOptionId::default();
    title_only.options[0].label = Some("激活传送点".into());
    title_only.name = Some("传送点".into());
    assert!(waypoint_activation(&title_only, &title_only.options[0], 0));
    title_only.options[0].label = Some("离开".into());
    assert!(!waypoint_activation(&title_only, &title_only.options[0], 0));

    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut season_config = SeasonConfig {
        season: Season::S3,
        farming: true,
        ..Default::default()
    };
    season_config.s3.removal = S3ServiceTiming::AfterSecondWaypoint;
    season_config.s3.meditation = S3ServiceTiming::AfterSecondWaypoint;
    let ledger = crate::GoalLedger::new(GoalConfig {
        actor: GoalActor::Top,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3: true,
        targets: vec![],
        quotas: EventQuotas::default(),
    });
    let mut events = RouteEvents::default();
    let mut season = SeasonState::default();
    let mut route_config = RouteConfig::default();
    let mut route = RouteObservation::default();
    let mut season_view = SeasonEvidence::default();
    season_view.s3.progress_known = true;
    for visit in [1, 2] {
        let base = visit * 10;
        let mut source = frame(PageId::Event, base, base * 100);
        source.frame.subtype = Some(1);
        source.visit = PageVisit(visit);
        events.select(&source, &view, 1, 1, SelectionKind::Catalog, None);
        let mut raised = view.clone();
        raised.selected = SelectionProof::Selected;
        raised.selected_ordinal = Some(1);
        source.frame.sequence += 1;
        source.now_ms += 700;
        assert!(matches!(
            events.continue_selection(&source, &config, &raised, 1),
            RuleDecision::Offer(_)
        ));

        for (offset, page) in [
            (2, PageId::Story),
            (3, PageId::EquipmentOffer),
            (4, PageId::Route),
        ] {
            let ctx = frame(page, base + offset, source.now_ms + offset * 100);
            events.observe_transition(&ctx, &EventEvidence::default());
            let waypoint = events.take_waypoint();
            if page == PageId::Story {
                assert_eq!(waypoint, Some((PageVisit(visit), false)));
            }
            if page == PageId::EquipmentOffer {
                assert_eq!(waypoint, Some((PageVisit(visit), true)));
            }
            season_view.s3.waypoint_started = waypoint.map(|(visit, _)| visit.0);
            season_view.s3.waypoint_reward_verified = waypoint.map(|(_, reward)| reward);
            season.observe(&ctx, &season_config, &season_view);
            season.configure_route(
                &ctx,
                &season_config,
                &season_view,
                &ledger,
                &mut route_config,
                &mut route,
            );
        }
        assert_eq!(season.s3.second_waypoint_cleared(), visit == 2);
    }
    let shop = frame(PageId::Shop, 25, 4500);
    season.observe(&shop, &season_config, &season_view);
    assert!(season.s3.removal_allowed(&season_config, &ledger));
    season.observe(
        &frame(PageId::Safety, 26, 4700),
        &season_config,
        &season_view,
    );
    assert!(season.s3.meditation_allowed(&season_config, &ledger));
}

fn ordinary_board() -> EventEvidence {
    let labels = ["离开", "观察", "交谈"];
    EventEvidence {
        identity: EventIdentity::Verified,
        event_id: Some("test".into()),
        stage: Some("stage".into()),
        selected: SelectionProof::SameBoard,
        require_verified_options: true,
        options: labels
            .map(|key| EventOption {
                key: key.into(),
                available: Some(true),
                ..Default::default()
            })
            .into(),
        text_review: Some(EventTextReview {
            options: labels.map(|s| Some(s.to_owned())).into(),
            ..Default::default()
        }),
        panel_boards: (1..=3).map(|i| Some(BoardFingerprint(i))).collect(),
        fallback_panels: (1..=3)
            .map(|i| FallbackPanel {
                available: true,
                title: Some(BoardFingerprint(i)),
                safe_exit: i == 1,
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn scene_fragment_retries_once_then_releases_the_option_board() {
    let mut events = RouteEvents::default();
    let point = LogicalPoint::new(796, 302);
    let board = ordinary_board();
    let timeout = ActionTag::EventBadge.policy().timeout_ms;
    let decide = |events: &mut RouteEvents, index, time, badge: Option<LogicalPoint>| {
        let ctx = frame(PageId::Event, index, time);
        events.observe_transition(&ctx, &board);
        events.scene_bonus(&ctx, &board, badge.map(EventBonus::Fragment))
    };
    for (index, time, badge, expected) in [
        (1, 500, Some(point), Some(ActionTag::EventBadge)),
        (2, 750, Some(point), None),
        (3, 500 + timeout, Some(point), Some(ActionTag::EventBadge)),
        (4, 750 + timeout, Some(point), None),
    ] {
        let decision = decide(&mut events, index, time, badge).unwrap();
        match expected {
            Some(tag) => assert!(matches!(decision, RuleDecision::Offer(ref spec)
                if spec.tag() == tag && *spec.input_command() == InputCommand::Tap(point))),
            None => assert_eq!(decision, RuleDecision::Idle),
        }
    }
    assert_eq!(decide(&mut events, 5, 500 + timeout * 2, Some(point)), None);
    assert_eq!(decide(&mut events, 6, 750 + timeout * 2, None), None);
    assert_eq!(
        decide(&mut events, 7, 1000 + timeout * 2, Some(point)),
        None
    );
}

fn raised(board: &EventEvidence, ordinal: usize) -> EventEvidence {
    EventEvidence {
        selected: SelectionProof::Selected,
        selected_ordinal: Some(ordinal),
        ..board.clone()
    }
}

#[test]
fn returned_options_ignore_line_wrapping_but_not_slot_boundaries_or_rewards() {
    let mut board = ordinary_board();
    let panel = |lines: &[&str]| EventPanelRead {
        lines: lines.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    board.panel_text = vec![
        panel(&["甲"]),
        panel(&["乙", "获得装备[碎珀蘑菇]"]),
        panel(&["丙"]),
    ];
    let mut events = RouteEvents::default();
    events.select(
        &frame(PageId::Event, 1, 1),
        &board,
        3,
        3,
        SelectionKind::Catalog,
        None,
    );
    let pick = events.selected.unwrap();
    let cfg = EventConfig::default();
    board.panel_text[1] = panel(&["乙获得", "装备[碎珀蘑菇]"]);
    assert!(pick.back_at_options(&cfg, &board));
    board.panel_text[1] = panel(&["乙获得装备[讥笑匕首]"]);
    assert!(!pick.back_at_options(&cfg, &board));
    board.panel_text[0] = panel(&["甲乙"]);
    board.panel_text[1] = panel(&["获得装备[碎珀蘑菇]"]);
    assert!(!pick.back_at_options(&cfg, &board));
}

#[test]
fn same_unraised_options_after_confirmation_spend_one_retry_then_move_on() {
    let mut state = RouteEvents::default();
    let cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let board = ordinary_board();
    let ctx = |t| frame(PageId::Event, t, t);
    state.select(&ctx(1), &board, 3, 3, SelectionKind::Catalog, None);
    assert!(matches!(state.decide(&ctx(650), &cfg, &raised(&board,3)),
        RuleDecision::Offer(a) if a.tag() == ActionTag::EventConfirm));
    let mut pending = board.clone();
    pending.other_transaction_pending = true;
    assert_eq!(state.decide(&ctx(3750), &cfg, &pending), RuleDecision::Idle);
    for i in 0..3 {
        let mut blocked = board.clone();
        match i {
            0 => blocked.partial = true,
            1 => blocked.text_review.as_mut().unwrap().options[0] = Some("查看".into()),
            _ => blocked.options[2].available = Some(false),
        }
        assert!(!matches!(
            state.clone().decide(&ctx(3800), &cfg, &blocked),
            RuleDecision::Offer(_)
        ));
    }
    assert!(
        matches!(state.decide(&ctx(4000), &cfg, &board), RuleDecision::Offer(a)
        if a.tag()==ActionTag::EventChoice && a.input_command()==&InputCommand::Tap([975,575].into()))
    );
    let mut retry = state.clone();
    assert!(
        matches!(retry.decide(&ctx(4650), &cfg, &raised(&board,3)), RuleDecision::Offer(a)
        if a.tag()==ActionTag::EventConfirm)
    );
    assert!(!matches!(
        retry.decide(&ctx(8000), &cfg, &raised(&board, 3)),
        RuleDecision::Offer(_)
    ));
    for mut run in [state, retry] {
        let mut advanced = false;
        for t in (8300..13000).step_by(250) {
            let mut next = ctx(t);
            next.visit = PageVisit(2);
            if let RuleDecision::Offer(a) = run.decide(&next, &cfg, &board) {
                assert_eq!(a.tag(), ActionTag::EventChoice);
                assert_ne!(a.input_command(), &InputCommand::Tap([975, 575].into()));
                advanced = true;
                break;
            }
        }
        assert!(advanced && run.rejected.contains(&3));
    }
}

#[test]
fn returning_from_dialogue_uses_partial_titles_but_a_conflicting_slot_wins() {
    let mut events = RouteEvents::default();
    let cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let board = ordinary_board();
    let ctx = |t| frame(PageId::Event, t, t);
    events.select(&ctx(1), &board, 3, 3, SelectionKind::Catalog, None);
    events.decide(&ctx(650), &cfg, &raised(&board, 3));
    events.observe_transition(&frame(PageId::Story, 700, 700), &EventEvidence::default());

    let mut current = board.clone();
    for panel in &mut current.fallback_panels {
        panel.title = None;
    }
    assert_eq!(events.decide(&ctx(950), &cfg, &current), RuleDecision::Idle);
    assert!(events.rejected.is_empty());

    current.fallback_panels[0].title = board.fallback_panels[0].title;
    let mut changed = events.clone();
    assert_eq!(
        events.decide(&ctx(1100), &cfg, &current),
        RuleDecision::Idle
    );
    assert_eq!(events.rejected, [3]);
    current.fallback_panels[2].title = Some(BoardFingerprint(99));
    assert!(matches!(
        changed.decide(&ctx(1100), &cfg, &current),
        RuleDecision::Offer(_)
    ));
    assert!(changed.rejected.is_empty());
}

#[test]
fn rewards_end_the_dialogue_but_a_late_catalog_id_does_not_reset_tried_slots() {
    let cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut state = RouteEvents::default();
    let board = ordinary_board();
    let ctx = |t| frame(PageId::Event, t, t);
    state.select(&ctx(1), &board, 3, 3, SelectionKind::Catalog, None);
    state.decide(&ctx(650), &cfg, &raised(&board, 3));
    state.observe_transition(&frame(PageId::Story, 700, 700), &EventEvidence::default());
    let mut rewarded = state.clone();
    rewarded.observe_transition(
        &frame(PageId::EquipmentOffer, 900, 900),
        &EventEvidence::default(),
    );
    assert!(rewarded.dialogue.is_none());
    assert!(matches!(
        rewarded.decide(&ctx(1900), &cfg, &board),
        RuleDecision::Offer(_)
    ));
    assert!(rewarded.rejected.is_empty());

    let mut unbound = board.clone();
    unbound.event_id = None;
    assert_eq!(state.decide(&ctx(1900), &cfg, &unbound), RuleDecision::Idle);
    let mut retry = ctx(2100);
    retry.visit = PageVisit(2);
    state.decide(&retry, &cfg, &board);
    assert_eq!(state.rejected, [3]);
    assert_ne!(state.selected.as_ref().unwrap().ordinal, 3);
}

#[test]
fn unraised_return_does_not_replace_a_target_or_confirm_another_slot() {
    let mut state = RouteEvents::default();
    let mut board = ordinary_board();
    let mut cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    cfg.equipment_targets.insert("金冠".into(), (1, 0));
    board.options[2].direct.equipment.push("金冠".into());
    let ctx = |t| frame(PageId::Event, t, t);
    state.select(&ctx(1), &board, 3, 3, SelectionKind::Catalog, None);
    assert!(!matches!(
        state.decide(&ctx(600), &cfg, &raised(&board, 2)),
        RuleDecision::Offer(_)
    ));
    state.decide(&ctx(700), &cfg, &raised(&board, 3));
    for t in (4000..10000).step_by(500) {
        assert!(!matches!(
            state.decide(&ctx(t), &cfg, &board),
            RuleDecision::Offer(_)
        ));
    }
    assert!(state.rejected.is_empty());
    assert_eq!(state.selected.as_ref().unwrap().ordinal, 3);
}

#[test]
fn saved_preference_overrides_a_recommendation_only_on_its_own_stage() {
    let mut board = ordinary_board();
    board.fixed = Some(1);
    board.options.swap(1, 2);
    let preferred = board.options[1].key.clone();
    let cfg = EventConfig {
        enabled: true,
        smart: true,
        preferred: BTreeMap::from([("stage".into(), vec![preferred])]),
        ..Default::default()
    };
    let mut events = RouteEvents::default();
    let choose = frame(PageId::Event, 1, 1000);
    assert!(matches!(
        events.decide(&choose, &cfg, &board),
        RuleDecision::Offer(action)
            if action.input_command() == &InputCommand::Tap([640, 575].into())
    ));
    let confirm = frame(PageId::Event, 2, 1600);
    assert!(matches!(
        events.decide(&confirm, &cfg, &raised(&board, 2)),
        RuleDecision::Offer(action) if action.tag() == ActionTag::EventConfirm
    ));
    board.stage = Some("next-stage-with-the-same-title".into());
    board.board = Some(BoardFingerprint(402));
    events.observe_transition(&frame(PageId::Event, 3, 2000), &board);
    assert!(matches!(
        events.decide(&frame(PageId::Event, 4, 2500), &cfg, &board),
        RuleDecision::Offer(action)
            if action.input_command() == &InputCommand::Tap([FIXED_POINTS[2][0], 664].into())
    ));
}

#[test]
fn new_conditional_choice_releases_the_previous_pick_on_the_same_stage() {
    let mut before = ordinary_board();
    let first = EventOptionId::from("上前协助拉拽");
    let next = EventOptionId::from("加大力道拉拽");
    before.options[0].key = first.clone();
    before.board = Some(BoardFingerprint(101));
    before.text_review.as_mut().unwrap().options[0] = Some(first.as_str().into());
    let cfg = EventConfig {
        enabled: true,
        preferred: BTreeMap::from([("stage".into(), vec![first, next.clone()])]),
        ..Default::default()
    };
    let mut events = RouteEvents::default();
    let visit = |sequence, ms| frame(PageId::Event, sequence, ms);
    assert!(matches!(
        events.decide(&visit(1, 750), &cfg, &before),
        RuleDecision::Offer(action) if action.input_command() == &InputCommand::Tap([305, 575].into())
    ));
    assert!(matches!(
        events.decide(&visit(2, 1_000), &cfg, &raised(&before, 1)),
        RuleDecision::Offer(action) if action.tag() == ActionTag::EventConfirm
            && action.input_command() == &InputCommand::Tap([305, 683].into())
    ));
    let mut after = before;
    after.board = Some(BoardFingerprint(102));
    after.options[0].key = next.clone();
    after.text_review.as_mut().unwrap().options[0] = Some(next.as_str().into());
    events.observe_transition(&visit(3, 1_250), &after);
    assert!(!events.selection_active());
    assert!(matches!(
        events.decide(&visit(3, 1_250), &cfg, &after),
        RuleDecision::Offer(action) if action.tag() == ActionTag::EventChoice
            && action.input_command() == &InputCommand::Tap([305, 575].into())
    ));
}

#[test]
fn a_readable_first_preference_does_not_wait_for_an_unrelated_label() {
    let mut view = ordinary_board();
    view.identity = EventIdentity::Unknown;
    view.event_id = None;
    view.stage = None;
    let review = view.text_review.as_mut().unwrap();
    review.title = Some("事件标题".into());
    review.options[0] = None;
    review.issue = Some(EventReviewIssue::IncompleteOptions);
    let mut mapped = view.options.clone();
    mapped[0] = EventOption::default();
    mapped[2].automatic_cards = vec!["超再生".into()];
    view.catalog_candidates = vec![EventCandidate {
        stage: "stage".into(),
        options: mapped,
    }];
    let cfg = EventConfig {
        enabled: true,
        preferred: BTreeMap::from([("stage".into(), vec!["交谈".into(), "观察".into()])]),
        ..Default::default()
    };
    let choose = frame(PageId::Event, 1, 750);
    let mut events = RouteEvents::default();
    assert!(matches!(
        events.decide(&choose, &cfg, &view),
        RuleDecision::Offer(action) if action.input_command() == &InputCommand::Tap([975, 575].into())
    ));
    let lifted = raised(&view, 3);
    assert!(matches!(
        events.decide(&frame(PageId::Event, 2, 1350), &cfg, &lifted),
        RuleDecision::Offer(action) if action.tag() == ActionTag::EventFallbackConfirm
            && action.input_command() == &InputCommand::Tap([975, 683].into())
    ));
    assert!(matches!(
        events.clone().decide(&frame(PageId::Event, 3, 4_350), &cfg, &view),
        RuleDecision::Offer(action) if action.tag() == ActionTag::EventChoice
            && action.input_command() == &InputCommand::Tap([975, 575].into())
    ));
    let mut reward = frame(PageId::CardRecipient, 3, 1_750);
    reward.frame.subtype = None;
    events.observe_transition(&reward, &EventEvidence::default());
    assert!(events.automatically_granted(&"超再生".into()));
    // An explicitly disabled first preference can yield to a readable backup.
    view.catalog_candidates[0].options[2].available = Some(false);
    assert!(matches!(
        RouteEvents::default().decide(&choose, &cfg, &view),
        RuleDecision::Offer(action) if action.input_command() == &InputCommand::Tap([640, 575].into())
    ));
    view.catalog_candidates[0].options[2].available = None;
    assert!(!matches!(
        RouteEvents::default().decide(&choose, &cfg, &view),
        RuleDecision::Offer(_)
    ));
}

#[test]
fn a_single_reward_candidate_preserves_only_readable_preferences() {
    let mut view = ordinary_board();
    view.identity = EventIdentity::Ambiguous;
    view.event_id = None;
    view.stage = None;
    view.text_review.as_mut().unwrap().issue = Some(EventReviewIssue::AmbiguousOrder);
    view.panel_text = ["离开", "观察", "交谈"]
        .map(|label| EventPanelRead {
            lines: vec![label.into(), "己方压力减少6".into()],
            safety: EventPanelSafety::Ordinary,
        })
        .into();
    let mut options = view.options.clone();
    options[2].automatic_cards = vec!["超再生".into()];
    view.catalog_candidates = vec![EventCandidate {
        stage: "stage".into(),
        options,
    }];
    let cfg = EventConfig {
        enabled: true,
        preferred: BTreeMap::from([
            ("stage".into(), vec!["交谈".into(), "观察".into()]),
            ("excluded".into(), vec!["离开".into()]),
        ]),
        ..Default::default()
    };
    let start = frame(PageId::Event, 1, 750);
    let mut events = RouteEvents::default();
    assert!(matches!(
        events.decide(&start, &cfg, &view),
        RuleDecision::Offer(action) if action.input_command() == &InputCommand::Tap([975, 575].into())
    ));
    let lifted = raised(&view, 3);
    assert!(matches!(
        events.decide(&frame(PageId::Event, 2, 1350), &cfg, &lifted),
        RuleDecision::Offer(action) if action.tag() == ActionTag::EventFallbackConfirm
            && action.input_command() == &InputCommand::Tap([975, 683].into())
    ));
    let mut reward = frame(PageId::CardRecipient, 3, 1_750);
    reward.frame.subtype = None;
    events.observe_transition(&reward, &EventEvidence::default());
    assert!(!events.automatically_granted(&"超再生".into()));

    view.panel_text[2].safety = EventPanelSafety::Unread;
    assert!(!matches!(
        RouteEvents::default().decide(&start, &cfg, &view),
        RuleDecision::Offer(_)
    ));
    view.catalog_candidates[0].options[2].available = Some(false);
    assert!(matches!(
        RouteEvents::default().decide(&start, &cfg, &view),
        RuleDecision::Offer(action) if action.input_command() == &InputCommand::Tap([640, 575].into())
    ));
    view.text_review.as_mut().unwrap().issue = Some(EventReviewIssue::UnverifiedBody);
    assert!(!matches!(
        RouteEvents::default().decide(&start, &cfg, &view),
        RuleDecision::Offer(_)
    ));
}

#[test]
fn a_visible_equipment_target_can_replace_an_old_pick_without_waking_a_blocked_slot() {
    let mut board = ordinary_board();
    board.identity = EventIdentity::Unknown;
    board.stage = None;
    board.event_id = None;
    board.options[0].visible_equipment = Some("目标装备".into());
    board.panel_text = vec![
        EventPanelRead {
            lines: vec!["离开".into(), "获得装备[目标装备]".into()],
            safety: EventPanelSafety::Ordinary,
        };
        3
    ];
    let cfg = EventConfig {
        enabled: true,
        equipment_targets: BTreeMap::from([("目标装备".into(), (0, 0))]),
        ..Default::default()
    };
    let start = frame(PageId::Event, 1, 750);
    let mut events = RouteEvents::default();
    assert!(matches!(events.decide(&start, &cfg, &board),
        RuleDecision::Offer(action) if action.input_command() == &InputCommand::Tap([305,575].into())));
    let switched = frame(PageId::Event, 2, 1250);
    board.options[0].visible_equipment = Some("其他装备".into());
    board.options[0].available = Some(false);
    board.options[1].visible_equipment = Some("目标装备".into());
    events.observe_transition(&switched, &board);
    assert!(!events.selection_active());
    assert!(matches!(events.decide(&switched, &cfg, &board),
        RuleDecision::Offer(action) if action.input_command() == &InputCommand::Tap([640,575].into())));
    let mut preferred = cfg.clone();
    preferred
        .preferred
        .insert("未确认分支".into(), vec!["手选".into()]);
    assert!(!matches!(
        RouteEvents::default().decide(&start, &preferred, &board),
        RuleDecision::Offer(_)
    ));
    board.blocked.push(2);
    assert!(!matches!(
        RouteEvents::default().decide(&start, &cfg, &board),
        RuleDecision::Offer(_)
    ));
}

#[test]
fn dialogue_returns_exhaust_each_slot_once_and_a_new_board_reuses_it() {
    let mut state = RouteEvents::default();
    let cfg = EventConfig {
        enabled: true,
        preferred: [(
            "stage".into(),
            vec!["交谈".into(), "观察".into(), "离开".into()],
        )]
        .into(),
        ..Default::default()
    };
    let mut board = ordinary_board();
    for (n, slot) in [3, 2, 1].into_iter().enumerate() {
        let t = 1000 + n as u64 * 3000;
        let ctx = |t| frame(PageId::Event, t, t);
        assert!(
            matches!(state.decide(&ctx(t),&cfg,&board),RuleDecision::Offer(a)
            if a.input_command()==&InputCommand::Tap([CENTERS[2][slot-1],575].into()))
        );
        assert!(
            matches!(state.decide(&ctx(t+600), &cfg, &raised(&board,slot)),RuleDecision::Offer(a)
            if a.tag()==ActionTag::EventConfirm)
        );
        state.observe_transition(
            &frame(PageId::Story, t + 800, t + 800),
            &EventEvidence::default(),
        );
        assert_eq!(
            state.decide(&ctx(t + 1500), &cfg, &board),
            RuleDecision::Idle
        );
    }
    assert!(!matches!(
        state.decide(&frame(PageId::Event, 11000, 11000), &cfg, &board),
        RuleDecision::Offer(_)
    ));
    board.event_id = Some("other".into());
    assert!(
        matches!(state.decide(&frame(PageId::Event,12000,12000),&cfg,&board),RuleDecision::Offer(a)
        if a.input_command()==&InputCommand::Tap([975,575].into()))
    );
}

#[test]
fn a_submitted_event_releases_an_unraised_followup_with_two_independent_changes() {
    let cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let panel = |names: [&str; 3]| EventEvidence {
        identity: EventIdentity::Unknown,
        selected: SelectionProof::SameBoard,
        require_verified_options: true,
        title: EventTitle::Collapsed,
        title_folded: true,
        panel_boards: vec![Some(BoardFingerprint(1)); 3],
        options: vec![
            EventOption {
                available: Some(true),
                ..Default::default()
            };
            3
        ],
        text_review: Some(EventTextReview {
            options: names.map(|s| Some(s.to_owned())).to_vec(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut first = panel(["查看包内", "进入舰船内", "查看使徒的手"]);
    first.identity = EventIdentity::Verified;
    first.stage = Some("uk_404_s01_02b".into());
    first.panel_text = vec![EventPanelRead {
        lines: vec!["查看包内".into(), "获得一件装备".into()],
        ..Default::default()
    }];
    let next = panel(["探索船内", "祈愿平安", "打开机械看看"]);
    let mut state = RouteEvents::default();
    let ctx = |seq| frame(PageId::Event, seq, seq * 600);
    state.select(&ctx(1), &first, 3, 2, SelectionKind::Catalog, None);
    state.observe_transition(&ctx(2), &next);
    assert!(state.selection_active());
    first.selected = SelectionProof::Selected;
    first.selected_ordinal = Some(2);
    assert!(
        matches!(state.decide(&ctx(3),&cfg,&first),RuleDecision::Offer(ref a) if a.tag()==ActionTag::EventConfirm)
    );
    let mut lifted = next.clone();
    lifted.selected = SelectionProof::Selected;
    lifted.selected_ordinal = Some(2);
    let mut partial = next.clone();
    partial.partial = true;
    let mut obscured = next.clone();
    obscured.text_review.as_mut().unwrap().options[1] = None;
    for changed in [
        obscured.clone(),
        panel(["探索船内", "祈愿平安", "查看使徒的手"]),
    ] {
        let mut followup = state.clone();
        followup.observe_transition(&ctx(4), &changed);
        assert!(!followup.selection_active());
    }
    obscured.text_review.as_mut().unwrap().options[0] = None;
    let mut reward = obscured.clone();
    reward.panel_text = vec![EventPanelRead {
        lines: vec!["获得一件".into(), "装备".into()],
        ..Default::default()
    }];
    let selected = state.selected.as_ref().unwrap();
    assert!(!selected.new_option_set(&reward));
    reward.panel_text[0].lines = vec!["随机获得".into(), "一张中立卡".into()];
    assert!(selected.new_option_set(&reward));
    for same in [
        first,
        lifted,
        partial,
        obscured,
        panel(["探索船内", "探索船内", "查看使徒的手"]),
        panel(["查看包肉", "进入船内", "查看使徒的手"]),
        panel(["查看包内", "进入船内", "查看使徒的手"]),
    ] {
        let mut retry = state.clone();
        retry.observe_transition(&ctx(4), &same);
        assert!(retry.selection_active());
    }
    assert!(
        matches!(state.decide(&ctx(4),&cfg,&next),RuleDecision::Offer(ref a) if a.tag()==ActionTag::EventTitleReveal)
    );
    assert!(!state.selection_active());
}

#[test]
fn folded_verified_board_reveals_once_and_keeps_the_choice_across_a_disabled_read() {
    let cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut view = EventEvidence {
        require_verified_options: true,
        title_folded: true,
        title: EventTitle::Collapsed,
        name: Some("已收录事件".into()),
        stage: Some("stage".into()),
        identity: EventIdentity::Verified,
        options: vec![
            EventOption {
                available: Some(true),
                ..Default::default()
            };
            3
        ],
        panel_boards: vec![Some(BoardFingerprint(1)); 3],
        selected: SelectionProof::SameBoard,
        ..Default::default()
    };
    let mut state = RouteEvents::default();
    let ctx = |seq, ms| frame(PageId::Event, seq, ms);
    assert!(
        matches!(state.decide(&ctx(1,0),&cfg,&view),RuleDecision::Offer(a) if a.tag()==ActionTag::EventTitleReveal)
    );
    let RuleDecision::Offer(first) = state.decide(&ctx(2, 600), &cfg, &view) else {
        panic!()
    };
    assert_eq!(first.tag(), ActionTag::EventChoice);
    let slot = state.selected.as_ref().unwrap().ordinal;
    view.options[slot - 1].available = Some(false);
    assert!(!matches!(
        state.decide(&ctx(3, 1300), &cfg, &view),
        RuleDecision::Offer(_)
    ));
    assert!(state.selection_active());
    view.options[slot - 1].available = Some(true);
    assert!(
        matches!(state.decide(&ctx(4,2200),&cfg,&view),RuleDecision::Offer(a) if a.tag()==ActionTag::EventChoice && a.input_command()==first.input_command())
    );
    view.selected = SelectionProof::Selected;
    view.selected_ordinal = Some(slot);
    let RuleDecision::Offer(confirm) = state.decide(&ctx(5, 2600), &cfg, &view) else {
        panic!()
    };
    assert_eq!(confirm.tag(), ActionTag::EventConfirm);
    assert!(
        matches!(state.decide(&ctx(6,5700),&cfg,&view),RuleDecision::Offer(a) if a.tag()==ActionTag::EventConfirm && a.input_command()==confirm.input_command())
    );
    assert!(!matches!(
        state.decide(&ctx(7, 8900), &cfg, &view),
        RuleDecision::Offer(_)
    ));
}

#[test]
fn raised_catalog_choice_survives_ocr_loss_and_swallowed_confirmation() {
    let cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let ctx = |seq, now| {
        let mut c = frame(PageId::Event, seq, now);
        c.frame.subtype = Some(2);
        c
    };
    let board = EventEvidence {
        identity: EventIdentity::Verified,
        stage: Some("uk_905_s02_11a".into()),
        board: Some(BoardFingerprint(1)),
        panel_boards: vec![Some(BoardFingerprint(2)), Some(BoardFingerprint(3))],
        options: vec![
            EventOption {
                available: Some(true),
                ..Default::default()
            };
            2
        ],
        text_review: Some(EventTextReview {
            options: vec![Some("一起凭吊逝者".into()), Some("答应为它报仇".into())],
            ..Default::default()
        }),
        ..Default::default()
    };
    for ordinal in [1, 2] {
        let mut state = RouteEvents::default();
        let x = CENTERS[1][ordinal - 1];
        state.select(&ctx(1, 0), &board, 2, ordinal, SelectionKind::Catalog, None);
        let mut lifted = board.clone();
        lifted.identity = EventIdentity::Unknown;
        lifted.stage = None;
        lifted.board = None;
        lifted.selected = SelectionProof::Selected;
        lifted.selected_ordinal = Some(ordinal);
        lifted.panel_boards[ordinal - 1] = None;
        lifted.text_review.as_mut().unwrap().options[ordinal - 1] = Some("漏读".into());
        lifted.text_review.as_mut().unwrap().options[2 - ordinal] = Some("相邻项漏字".into());
        let mut changed = state.clone();
        let mut next = board.clone();
        next.stage = Some("next".into());
        changed.observe_transition(&ctx(2, 120), &next);
        assert!(!changed.selection_active());
        // The lift is still on the original slot even if the folded
        // heading and changed panel text now bind to a different stage.
        let mut rebound = state.clone();
        let mut raised = lifted.clone();
        raised.identity = EventIdentity::Verified;
        raised.stage = next.stage.clone();
        raised.board = Some(BoardFingerprint(42));
        assert!(matches!(rebound.decide(&ctx(2, 120), &cfg, &raised),
            RuleDecision::Offer(ref a) if a.tag() == ActionTag::EventConfirm
                && a.input_command() == &InputCommand::Tap(LogicalPoint::new(x, 683))));
        let mut unknown = state.clone();
        unknown.selected.as_mut().unwrap().kind = SelectionKind::TextChoice;
        assert_eq!(
            unknown.decide(&ctx(2, 120), &cfg, &lifted),
            RuleDecision::Idle
        );
        let mut missing = state.clone();
        for (sequence, at) in [(2, 1500), (3, 3000), (4, 5600)] {
            let step = missing.decide(&ctx(sequence, at), &cfg, &board);
            if sequence == 2 {
                assert!(matches!(step, RuleDecision::Offer(ref a)
                    if a.tag() == ActionTag::EventChoice
                        && a.input_command() == &InputCommand::Tap(LogicalPoint::new(x, 575))));
            } else {
                assert!(!matches!(step, RuleDecision::Offer(_)));
            }
        }
        for (seq, now) in [(2, 120), (3, 3120)] {
            assert!(matches!(state.decide(&ctx(seq, now), &cfg, &lifted),
                RuleDecision::Offer(ref a) if a.tag() == ActionTag::EventConfirm
                    && a.input_command() == &InputCommand::Tap(LogicalPoint::new(x, 683))));
        }
        for (seq, now) in [(4, 6120), (5, 9000)] {
            assert!(!matches!(
                state.decide(&ctx(seq, now), &cfg, &lifted),
                RuleDecision::Offer(_)
            ));
        }
        assert!(state.selection_active());
        state.observe_transition(&ctx(6, 9200), &next);
        assert!(!state.selection_active());
    }
}

#[test]
fn a_folded_heading_after_selecting_keeps_its_name_and_confirms_the_lifted_slot() {
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    for layout in 1..=3 {
        let context = |seq, now, visit| {
            let mut ctx = frame(PageId::Event, seq, now);
            ctx.frame.subtype = Some(layout as u16);
            ctx.visit = PageVisit(visit);
            ctx
        };
        let labels = (1..=layout)
            .map(|i| Some(format!("选项{i}")))
            .collect::<Vec<_>>();
        let mut view = EventEvidence {
            require_verified_options: true,
            options: vec![
                EventOption {
                    available: Some(true),
                    ..Default::default()
                };
                layout
            ],
            panel_boards: vec![Some(BoardFingerprint(10)); layout],
            identity: EventIdentity::Unknown,
            title: EventTitle::Collapsed,
            title_folded: true,
            text_review: Some(EventTextReview {
                options: labels.clone(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut state = RouteEvents::default();
        assert!(
            matches!(state.decide(&context(1, 0, 1), &config, &view), RuleDecision::Offer(spec)
            if spec.tag() == ActionTag::EventTitleReveal)
        );

        view.title = EventTitle::Verified;
        view.title_folded = false;
        view.name = Some("计划的启示".into());
        view.identity = EventIdentity::Verified;
        view.board = Some(BoardFingerprint(1));
        view.text_review.as_mut().unwrap().title = view.name.clone();
        let chosen = state.decide(&context(2, 500, 2), &config, &view);
        let RuleDecision::Offer(chosen) = chosen else {
            panic!("{chosen:?}")
        };
        assert_eq!(chosen.tag(), ActionTag::EventChoice);
        let InputCommand::Tap(point) = *chosen.input_command() else {
            panic!("{chosen:?}")
        };
        let ordinal = CENTERS[layout - 1]
            .iter()
            .position(|&center| center == point.0[0])
            .unwrap()
            + 1;
        assert_eq!(point.0[1], 575);

        view.identity = EventIdentity::Unknown;
        view.board = None;
        view.name = None;
        view.title = EventTitle::Collapsed;
        view.title_folded = true;
        view.panel_boards.fill(Some(BoardFingerprint(99)));
        view.text_review.as_mut().unwrap().title = None;
        view.text_review.as_mut().unwrap().issue = Some(EventReviewIssue::IncompleteOptions);
        view.selected = SelectionProof::Selected;
        view.selected_ordinal = Some(ordinal);
        let raised = context(3, 750, 3);
        let mut wrong_board = view.clone();
        wrong_board.text_review.as_mut().unwrap().options[0] = Some("别的选项".into());
        assert!(!state.selected.as_ref().unwrap().matches_visible_board(
            raised.visit,
            &wrong_board,
            true
        ));
        let decision = state.decide(&raised, &config, &view);
        assert!(
            matches!(decision, RuleDecision::Offer(ref spec)
            if spec.tag() == ActionTag::EventConfirm && *spec.input_command() == InputCommand::Tap(LogicalPoint::new(point.0[0], 683))),
            "{layout} options: {decision:?}"
        );
        let shown = state
            .decision(
                raised.frame,
                &view,
                &EngineStep::Wait(crate::WaitReason::Idle),
            )
            .unwrap();
        assert_eq!(shown.name.as_deref(), Some("计划的启示"));
        assert_eq!(shown.title, EventTitle::Verified);
        let review = shown.text_review.unwrap();
        assert_eq!(review.title.as_deref(), Some("计划的启示"));
        assert_eq!(review.issue, None);
        assert!(state.rejected.is_empty());
    }
}

#[test]
fn a_new_visit_without_a_new_board_does_not_reopen_the_heading() {
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut state = RouteEvents::default();
    let mut view = EventEvidence {
        require_verified_options: true,
        identity: EventIdentity::Unknown,
        title: EventTitle::Collapsed,
        text_review: Some(EventTextReview {
            options: vec![Some("调查".into()), Some("返回".into()), None],
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(
        matches!(state.decide(&frame(PageId::Event, 1, 0), &config, &view), RuleDecision::Offer(spec)
        if spec.tag() == ActionTag::EventTitleReveal)
    );
    view.title = EventTitle::OcrAttempted;
    view.text_review.as_mut().unwrap().title = Some("计划的启示".into());
    state.observe_transition(&frame(PageId::Event, 2, 500), &view);

    view.title = EventTitle::Collapsed;
    view.text_review.as_mut().unwrap().title = None;
    let mut changed_visit = frame(PageId::Event, 3, 900);
    changed_visit.visit = PageVisit(2);
    assert!(
        !matches!(state.decide(&changed_visit, &config, &view), RuleDecision::Offer(spec)
        if spec.tag() == ActionTag::EventTitleReveal)
    );
    let status = state
        .decision(
            changed_visit.frame,
            &view,
            &EngineStep::Wait(crate::WaitReason::Idle),
        )
        .unwrap();
    assert_eq!(status.name.as_deref(), Some("计划的启示"));

    view.text_review.as_mut().unwrap().options[0] = Some("另一个事件的选项".into());
    changed_visit.frame.sequence += 1;
    assert!(
        matches!(state.decide(&changed_visit, &config, &view), RuleDecision::Offer(spec)
        if spec.tag() == ActionTag::EventTitleReveal)
    );
    assert!(
        state
            .decision(
                changed_visit.frame,
                &view,
                &EngineStep::Wait(crate::WaitReason::Idle)
            )
            .unwrap()
            .name
            .is_none()
    );
}

#[test]
fn raised_center_survives_a_corrected_panel_count_only_for_the_same_option() {
    let source = EventEvidence {
        identity: EventIdentity::Verified,
        stage: Some("stage".into()),
        panel_boards: vec![Some(BoardFingerprint(1))],
        options: vec![EventOption {
            key: "center".into(),
            available: Some(true),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut state = RouteEvents::default();
    let mut first = frame(PageId::Event, 1, 0);
    first.frame.subtype = Some(1);
    state.select(&first, &source, 1, 1, SelectionKind::Catalog, None);
    let mut lifted = source;
    lifted.options = vec![
        EventOption::default(),
        lifted.options[0].clone(),
        EventOption::default(),
    ];
    lifted.panel_boards = vec![Some(BoardFingerprint(2)); 3];
    lifted.selected = SelectionProof::Selected;
    lifted.selected_ordinal = Some(2);
    let ctx = frame(PageId::Event, 2, 750);
    for (ordinal, stage, key) in [
        (1, "stage", "center"),
        (2, "other", "center"),
        (2, "stage", "other"),
    ] {
        let mut changed = lifted.clone();
        changed.selected_ordinal = Some(ordinal);
        changed.stage = Some(stage.into());
        changed.options[1].key = key.into();
        let mut check = state.clone();
        check.observe_transition(&ctx, &changed);
        assert!(!check.selection_active());
    }
    assert!(
        matches!(state.decide(&ctx, &EventConfig::default(), &lifted),
        RuleDecision::Offer(spec) if spec.tag() == ActionTag::EventConfirm
            && spec.input_command() == &InputCommand::Tap(LogicalPoint::new(640, 683)))
    );
}

#[test]
fn folded_text_choice_tolerates_one_missing_character_or_a_disabled_neighbor() {
    let mut original = EventEvidence {
        require_verified_options: true,
        title: EventTitle::OcrAttempted,
        text_review: Some(EventTextReview {
            title: Some("原事件".into()),
            options: ["需要装备", "承认懦弱", "用闪光点燃罪恶"]
                .map(|s| Some(s.into()))
                .into(),
            ..Default::default()
        }),
        options: [false, true, true]
            .map(|enabled| EventOption {
                available: Some(enabled),
                ..Default::default()
            })
            .into(),
        panel_boards: vec![Some(BoardFingerprint(1)); 3],
        panel_text: ["需要装备", "承认懦弱", "用闪光点燃罪恶"]
            .map(|s| EventPanelRead {
                lines: vec![s.into(), "移除2张所选卡牌".into()],
                safety: EventPanelSafety::Ordinary,
            })
            .into(),
        ..Default::default()
    };
    original.fallback_panels = original
        .options
        .iter()
        .map(|o| FallbackPanel {
            available: o.available == Some(true),
            ..Default::default()
        })
        .collect();
    let mut state = RouteEvents::default();
    state.select(
        &frame(PageId::Event, 1, 0),
        &original,
        3,
        3,
        SelectionKind::TextChoice,
        None,
    );
    let confirms = |view: &EventEvidence| {
        matches!(state.clone().decide(&frame(PageId::Event, 2, 750), &EventConfig::default(), view),
            RuleDecision::Offer(spec) if spec.tag() == ActionTag::EventFallbackConfirm
                && spec.input_command() == &InputCommand::Tap(LogicalPoint::new(975, 683)))
    };
    let mut raised = original.clone();
    raised.selected = SelectionProof::Selected;
    raised.selected_ordinal = Some(3);
    raised.title = EventTitle::Collapsed;
    raised.text_review.as_mut().unwrap().title = None;
    let mut gray = raised.clone();
    gray.text_review.as_mut().unwrap().options[0] = Some("接受试炼".into());
    assert!(confirms(&gray));
    let mut rebound = gray.clone();
    rebound.identity = EventIdentity::Verified;
    rebound.stage = Some("now-bound".into());
    let mut retry = state.clone();
    for (seq, now) in [(2, 750), (3, 3750)] {
        assert!(
            matches!(retry.decide(&frame(PageId::Event, seq, now), &EventConfig::default(), &rebound),
            RuleDecision::Offer(spec) if spec.tag() == ActionTag::EventFallbackConfirm
                && spec.input_command() == &InputCommand::Tap(LogicalPoint::new(975, 683)))
        );
    }
    gray.options[0].available = Some(true);
    assert!(!confirms(&gray));
    raised.text_review.as_mut().unwrap().options[2] = Some("闪光点燃罪恶".into());
    raised.panel_text[2].lines[0] = "闪光点燃罪恶".into();
    assert!(confirms(&raised));
    let mut conflict = raised.clone();
    conflict.text_review.as_mut().unwrap().title = Some("另一事件".into());
    assert!(!confirms(&conflict));
    conflict = raised.clone();
    conflict.selected_ordinal = Some(1);
    assert!(!confirms(&conflict));
    conflict = raised.clone();
    conflict.other_transaction_pending = true;
    assert!(!confirms(&conflict));
    conflict = raised.clone();
    conflict.text_review.as_mut().unwrap().options[2] = Some("放弃资格".into());
    assert!(!confirms(&conflict));
    conflict = raised.clone();
    conflict.panel_text[1].lines[1] = "消耗100信用点".into();
    assert!(!confirms(&conflict));
    raised.panel_text[2].lines[1] = "消耗100信用点".into();
    assert!(!confirms(&raised));

    original.text_review.as_mut().unwrap().options[1] = None;
    original.panel_text[1].lines.remove(0);
    let candidate = EventCandidate {
        stage: "stage".into(),
        options: original.options.clone(),
    };
    let mut partial = RouteEvents::default();
    partial.select_readable_preference(
        &frame(PageId::Event, 1, 0),
        &original,
        3,
        (3, 1),
        &candidate,
    );
    let mut lifted = original;
    lifted.selected = SelectionProof::Selected;
    lifted.selected_ordinal = Some(3);
    lifted.title = EventTitle::Collapsed;
    lifted.text_review.as_mut().unwrap().title = None;
    lifted.text_review.as_mut().unwrap().options[2] = Some("闪光点燃罪恶".into());
    lifted.panel_text[2].lines[0] = "闪光点燃罪恶".into();
    let confirms_partial = |view: &EventEvidence| {
        matches!(partial.clone().decide(&frame(PageId::Event, 2, 750), &EventConfig::default(), view),
            RuleDecision::Offer(spec) if spec.tag() == ActionTag::EventFallbackConfirm)
    };
    assert!(confirms_partial(&lifted));
    lifted.panel_text[2].lines[1] = "移除2张".into();
    lifted.panel_text[2].lines.push("所选卡牌".into());
    assert!(confirms_partial(&lifted));
    lifted.panel_boards[1] = Some(BoardFingerprint(99));
    assert!(!confirms_partial(&lifted));
    lifted.panel_boards[1] = Some(BoardFingerprint(1));
    lifted.panel_text[2].lines.truncate(2);
    lifted.panel_text[2].lines[1] = "消耗100信用点".into();
    assert!(!confirms_partial(&lifted));
}

#[test]
fn a_text_choice_can_confirm_when_the_raised_board_gets_a_catalog_identity() {
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut view = EventEvidence {
        require_verified_options: true,
        options: vec![
            EventOption {
                available: Some(true),
                ..Default::default()
            };
            3
        ],
        fallback_panels: vec![
            FallbackPanel {
                available: true,
                ..Default::default()
            };
            3
        ],
        panel_boards: (1..=3).map(|index| Some(BoardFingerprint(index))).collect(),
        ..Default::default()
    };
    let mut state = RouteEvents::default();
    assert!(matches!(
        state.decide(&frame(PageId::Event, 1, 0), &config, &view),
        RuleDecision::Recover(Recovery::RecheckFrame)
    ));
    assert!(
        matches!(state.decide(&frame(PageId::Event, 2, 2_100), &config, &view), RuleDecision::Offer(spec)
        if spec.input_command() == &InputCommand::Tap(LogicalPoint::new(975, 575)))
    );
    view.selected = SelectionProof::Selected;
    view.selected_ordinal = Some(3);
    view.identity = EventIdentity::Verified;
    view.event_id = Some("now-known".into());
    view.stage = Some("now-known-stage".into());
    assert!(
        matches!(state.decide(&frame(PageId::Event, 3, 2_750), &config, &view), RuleDecision::Offer(spec)
        if spec.tag() == ActionTag::EventFallbackConfirm && spec.input_command() == &InputCommand::Tap(LogicalPoint::new(975, 683)))
    );
}

#[test]
fn only_a_complete_bound_single_option_can_skip_the_folded_heading() {
    let mut ctx = frame(PageId::Event, 1, 0);
    ctx.frame.subtype = Some(1);
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut view = EventEvidence {
        title: EventTitle::Collapsed,
        identity: EventIdentity::Verified,
        stage: Some("uk_evt_s01_01".into()),
        options: vec![EventOption {
            available: Some(true),
            label: Some("进入门内".into()),
            ..Default::default()
        }],
        panel_text: vec![EventPanelRead {
            safety: EventPanelSafety::Ordinary,
            ..Default::default()
        }],
        ..Default::default()
    };
    let first = |v: &EventEvidence| {
        let RuleDecision::Offer(spec) = RouteEvents::default().decide(&ctx, &config, v) else {
            panic!("expected an event action");
        };
        spec.tag()
    };
    assert_eq!(first(&view), ActionTag::EventChoice);
    // A bright background can hide both outer options of a three-panel event.
    view.option_variant = true;
    assert_eq!(first(&view), ActionTag::EventTitleReveal);
    view.option_variant = false;
    view.partial = true;
    assert_eq!(first(&view), ActionTag::EventTitleReveal);
    view.partial = false;
    view.options[0].available = None;
    assert_eq!(first(&view), ActionTag::EventTitleReveal);
    view.options[0].available = Some(true);
    view.panel_text[0].safety = EventPanelSafety::Unread;
    assert_eq!(first(&view), ActionTag::EventTitleReveal);
    view.panel_text[0].safety = EventPanelSafety::Exit;
    assert_eq!(first(&view), ActionTag::EventTitleReveal);
}

#[test]
fn a_folded_single_choice_reveals_once_before_using_readable_text() {
    let mut state = RouteEvents::default();
    let mut ctx = frame(PageId::Event, 1, 0);
    ctx.frame.subtype = Some(1);
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let view = EventEvidence {
        title: EventTitle::Collapsed,
        require_verified_options: true,
        options: vec![EventOption {
            available: Some(true),
            ..Default::default()
        }],
        panel_boards: vec![Some(BoardFingerprint(1))],
        fallback_panels: vec![FallbackPanel {
            available: true,
            ..Default::default()
        }],
        panel_text: vec![EventPanelRead {
            safety: EventPanelSafety::Ordinary,
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(
        matches!(state.decide(&ctx, &config, &view), RuleDecision::Offer(spec)
        if spec.tag() == ActionTag::EventTitleReveal)
    );
    ctx.frame.sequence += 1;
    ctx.now_ms += 600;
    assert!(
        matches!(state.decide(&ctx, &config, &view), RuleDecision::Offer(spec)
        if spec.tag() == ActionTag::EventChoice && spec.input_command() == &InputCommand::Tap(LogicalPoint::new(640, 575)))
    );
}

#[test]
fn two_catalog_stages_must_agree_before_the_formal_fallback_deadline() {
    let options = ["left", "middle", "right"].map(|id| EventOption {
        key: id.into(),
        available: Some(true),
        ..Default::default()
    });
    for agree in [true, false] {
        let cfg = EventConfig {
            enabled: true,
            declare_battle: agree,
            preferred: BTreeMap::from([
                ("stage-a".into(), vec!["middle".into()]),
                (
                    "stage-b".into(),
                    vec![if agree { "middle" } else { "left" }.into()],
                ),
            ]),
            ..Default::default()
        };
        let view = EventEvidence {
            require_verified_options: true,
            identity: EventIdentity::Ambiguous,
            can_declare_battle: Some(true),
            catalog_candidates: ["stage-a", "stage-b"]
                .into_iter()
                .map(|stage| EventCandidate {
                    stage: stage.into(),
                    options: options.to_vec(),
                })
                .collect(),
            panel_boards: (1..=3).map(|index| Some(BoardFingerprint(index))).collect(),
            panel_text: vec![
                EventPanelRead {
                    safety: EventPanelSafety::Ordinary,
                    ..Default::default()
                };
                3
            ],
            fallback_panels: vec![
                FallbackPanel {
                    available: true,
                    ..Default::default()
                };
                3
            ],
            options: options.to_vec(),
            ..Default::default()
        };
        let mut state = RouteEvents::default();
        let context = frame(PageId::Event, 1, 0);
        let initial = state.decide(&context, &cfg, &view);
        if agree {
            let RuleDecision::Offer(spec) = initial else {
                panic!("expected a consensus choice")
            };
            assert_eq!(
                spec.input_command(),
                &InputCommand::Tap(LogicalPoint::new(640, 575))
            );
            let step = EngineStep::Act(crate::ActionIntent {
                attempt: crate::AttemptId(1),
                action: spec.tag(),
                input: spec.input_command().clone(),
                visit: context.visit,
                transaction: None,
            });
            let choice = state
                .decision(context.frame, &view, &step)
                .unwrap()
                .choice
                .unwrap();
            assert!(choice.consensus && !choice.fallback);
        } else {
            assert!(matches!(
                initial,
                RuleDecision::Recover(Recovery::RecheckFrame)
            ));
            let fallback = state.decide(&frame(PageId::Event, 2, 2_100), &cfg, &view);
            assert!(
                matches!(fallback, RuleDecision::Offer(spec) if spec.input_command() == &InputCommand::Tap(LogicalPoint::new(975, 575)))
            );
        }
    }
}

#[test]
fn hidden_branches_report_only_conflicting_available_preferences() {
    let options = ["left", "middle", "right"].map(|id| EventOption {
        key: id.into(),
        available: Some(true),
        ..Default::default()
    });
    let view = EventEvidence {
        identity: EventIdentity::Ambiguous,
        verified_fixed_choice: Some(3),
        catalog_candidates: ["a", "b", "c"]
            .map(|stage| EventCandidate {
                stage: stage.into(),
                options: options.to_vec(),
            })
            .to_vec(),
        options: options.to_vec(),
        ..Default::default()
    };
    for (preferences, expected, conflict) in [
        (vec![], 3, false),
        (vec![("a", "left"), ("b", "left"), ("c", "left")], 1, false),
        (
            vec![("a", "left"), ("b", "middle"), ("c", "right")],
            3,
            true,
        ),
    ] {
        let cfg = EventConfig {
            enabled: true,
            preferred: preferences
                .into_iter()
                .map(|(stage, key)| (stage.into(), vec![key.into()]))
                .collect(),
            ..Default::default()
        };
        let context = frame(PageId::Event, 1, 750);
        let mut events = RouteEvents::default();
        let RuleDecision::Offer(spec) = events.decide(&context, &cfg, &view) else {
            panic!("expected ordinary selection");
        };
        let step = EngineStep::Act(crate::ActionIntent {
            attempt: crate::AttemptId(1),
            action: spec.tag(),
            input: spec.input_command().clone(),
            visit: context.visit,
            transaction: None,
        });
        let choice = events
            .decision(context.frame, &view, &step)
            .unwrap()
            .choice
            .unwrap();
        assert_eq!(
            (choice.ordinal, choice.preference_conflict),
            (expected, conflict)
        );
    }
}

#[test]
fn verified_fixed_event_requires_the_same_board_and_selected_ordinal_to_confirm() {
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let initial = EventEvidence {
        require_verified_options: true,
        identity: EventIdentity::Ambiguous,
        verified_fixed_choice: Some(3),
        options: vec![
            EventOption {
                available: Some(true),
                ..Default::default()
            };
            3
        ],
        ..Default::default()
    };
    for (proof, ordinal, should_confirm) in [
        (Some(3), Some(3), true),
        (None, Some(3), false),
        (Some(3), Some(2), false),
        (Some(3), None, false),
    ] {
        let mut events = RouteEvents::default();
        let start = events.decide(&frame(PageId::Event, 1, 0), &config, &initial);
        assert!(
            matches!(start, RuleDecision::Offer(spec) if *spec.input_command() == InputCommand::Tap(LogicalPoint::new(975, 575)))
        );
        let selected = EventEvidence {
            verified_fixed_choice: proof,
            selected: SelectionProof::Selected,
            selected_ordinal: ordinal,
            ..initial.clone()
        };
        let next = events.decide(&frame(PageId::Event, 2, 600), &config, &selected);
        assert_eq!(
            matches!(next, RuleDecision::Offer(spec) if *spec.input_command() == InputCommand::Tap(LogicalPoint::new(975, 683))),
            should_confirm
        );
    }
}

#[test]
fn a_previously_verified_fixed_event_needs_only_unchanged_panels_and_the_raised_option() {
    let mut events = RouteEvents::default();
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let initial = EventEvidence {
        require_verified_options: true,
        verified_fixed_choice: Some(3),
        options: vec![
            EventOption {
                available: Some(true),
                ..Default::default()
            };
            3
        ],
        fallback_panels: (1..=3)
            .map(|id| FallbackPanel {
                title: Some(BoardFingerprint(id)),
                available: true,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    assert!(matches!(
        events.decide(&frame(PageId::Event, 1, 0), &config, &initial),
        RuleDecision::Offer(_)
    ));
    let mut selected = EventEvidence {
        verified_fixed_choice: None,
        selected_ordinal: Some(3),
        selected: SelectionProof::Selected,
        ..initial
    };
    let original = selected.fallback_panels[0].title;
    selected.fallback_panels[0].title = Some(BoardFingerprint(100));
    assert_eq!(
        events.decide(&frame(PageId::Event, 2, 650), &config, &selected),
        RuleDecision::Idle
    );
    selected.fallback_panels[0].title = original;
    assert!(
        matches!(events.decide(&frame(PageId::Event,3,900),&config,&selected),RuleDecision::Offer(spec)
        if spec.input_command()==&InputCommand::Tap(LogicalPoint::new(975,683)))
    );
}

#[test]
fn unknown_event_reports_the_actual_fallback_ordinal_without_unverified_labels() {
    let context = frame(PageId::Event, 1, 0);
    let mut events = RouteEvents::default();
    let view = EventEvidence {
        identity: EventIdentity::Unknown,
        name: Some("未核实的名称".into()),
        options: vec![
            EventOption {
                label: Some("未核实的选项".into()),
                ..Default::default()
            };
            3
        ],
        ..Default::default()
    };
    let RuleDecision::Offer(spec) = events.select(
        &context,
        &view,
        3,
        2,
        SelectionKind::Fallback(FallbackPanel::default()),
        None,
    ) else {
        panic!("expected fallback selection");
    };
    let step = EngineStep::Act(crate::ActionIntent {
        attempt: crate::AttemptId(1),
        action: spec.tag(),
        input: spec.input_command().clone(),
        visit: context.visit,
        transaction: None,
    });
    let report = events.decision(context.frame, &view, &step).unwrap();
    assert!(report.name.is_none());
    assert_eq!(
        report.choice,
        Some(EventDecisionChoice {
            ordinal: 2,
            label: None,
            confirming: false,
            fallback: true,
            preference_rank: None,
            verified_default: false,
            preference_conflict: false,
            consensus: false,
        })
    );
    assert!(
        events
            .decision(FrameSnapshot::known(2, PageId::Shop), &view, &step,)
            .is_none()
    );
}

#[test]
fn an_unverified_ocr_board_can_only_use_a_proven_exit() {
    let cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut state = RouteEvents::default();
    let mut view = EventEvidence {
        identity: EventIdentity::Unknown,
        require_verified_options: true,
        fallback_panels: vec![
            FallbackPanel {
                available: true,
                title: Some(BoardFingerprint(7)),
                ..Default::default()
            };
            3
        ],
        ..Default::default()
    };
    for (sequence, at) in [(1, 200), (2, 800), (3, 4_000)] {
        assert!(matches!(
            state.decide(&frame(PageId::Event, sequence, at), &cfg, &view),
            RuleDecision::Idle | RuleDecision::Recover(Recovery::RecheckFrame)
        ));
    }
    view.fallback_panels[1].safe_exit = true;
    assert!(matches!(
        state.decide(&frame(PageId::Event, 4, 4_800), &cfg, &view),
        RuleDecision::Offer(spec)
            if spec.input_command() == &InputCommand::Tap(LogicalPoint::new(723, 664))
    ));
}

#[test]
fn an_ocr_selection_must_still_match_before_confirming() {
    let cfg = EventConfig {
        enabled: true,
        opening_policy: OpeningPolicy::NeutralCard,
        ..Default::default()
    };
    let mut state = RouteEvents::default();
    let mut view = binding(
        &[
            "uk_sys_s02_01a_s6",
            "uk_sys_s02_01a_s5",
            "uk_sys_s02_01a_s10",
        ],
        NeutralRarity::Rare,
    );
    view.require_verified_options = true;
    assert!(matches!(
        state.decide(&frame(PageId::Event, 1, 200), &cfg, &view),
        RuleDecision::Offer(_)
    ));
    view.selected = SelectionProof::Selected;
    view.selected_ordinal = Some(2);
    view.identity = EventIdentity::Unknown;
    view.board = None;
    assert_eq!(
        state.decide(&frame(PageId::Event, 2, 800), &cfg, &view),
        RuleDecision::Idle
    );
    assert_eq!(
        state.decide(&frame(PageId::Event, 3, 1_800), &cfg, &view),
        RuleDecision::Recover(Recovery::RecheckFrame)
    );
    assert!(state.selection_active());
    view.identity = EventIdentity::Verified;
    view.board = Some(BoardFingerprint(10));
    assert!(
        matches!(state.decide(&frame(PageId::Event,4,2100),&cfg,&view), RuleDecision::Offer(a)
        if a.tag()==ActionTag::EventConfirm && a.input_command()==&InputCommand::Tap(LogicalPoint::new(640,683)))
    );
}

#[test]
fn pinned_messenger_prefers_matching_pool_and_only_arms_on_reward_page() {
    let cfg = EventConfig {
        enabled: true,
        declare_battle: true,
        opening_policy: OpeningPolicy::NeutralCard,
        ..Default::default()
    };
    let ids = [
        "uk_sys_s02_01a_s6",
        "uk_sys_s02_01a_s5",
        "uk_sys_s02_01a_s10",
    ];
    for (rarity, ordinal, x) in [
        (NeutralRarity::Rare, 2, 640),
        (NeutralRarity::Legend, 3, 975),
    ] {
        let mut state = RouteEvents::default();
        let mut view = binding(&ids, rarity);
        view.can_declare_battle = Some(true);
        assert!(
            matches!(state.decide(&frame(PageId::Event,10,1000), &cfg, &view), RuleDecision::Offer(spec)
            if spec.input_command()==&InputCommand::Tap(LogicalPoint::new(x,575)))
        );
        assert_eq!(state.take_opening_neutral(), None);
        view.selected = SelectionProof::Selected;
        view.selected_ordinal = Some(ordinal);
        assert!(
            matches!(state.decide(&frame(PageId::Event,11,1700), &cfg, &view), RuleDecision::Offer(spec)
            if spec.input_command()==&InputCommand::Tap(LogicalPoint::new(x,683)))
        );
        assert_eq!(state.take_opening_neutral(), None);
        state.observe_transition(
            &frame(PageId::CardOffer, 12, 2000),
            &EventEvidence::default(),
        );
        assert_eq!(state.take_opening_neutral(), Some(NeutralTransition::Offer));
    }
    let mut state = RouteEvents::default();
    let mut view = binding(
        &[
            "uk_sys_s02_01a_s6",
            "uk_sys_s02_01a_s7",
            "uk_sys_s02_01a_s10",
        ],
        NeutralRarity::Rare,
    );
    view.identity = EventIdentity::Pending;
    assert_eq!(
        state.decide(&frame(PageId::Event, 10, 1000), &cfg, &view),
        RuleDecision::Recover(Recovery::RecheckFrame)
    );
    view.identity = EventIdentity::Verified;
    assert!(
        matches!(state.decide(&frame(PageId::Event,11,1400), &cfg, &view), RuleDecision::Offer(spec)
        if spec.tag()==ActionTag::EscapeMenu)
    );
    assert_eq!(
        state.take_opening_neutral(),
        Some(NeutralTransition::Restart)
    );
}

#[test]
fn event_card_priority_orders_named_targets_then_direct_rewards() {
    let cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let view = EventEvidence::default();
    let option = |rank, later| EventOption {
        card_priority: Some((rank, later)),
        ..Default::default()
    };
    assert!(
        score(&cfg, &view, &option(0, false), 3, false)
            < score(&cfg, &view, &option(0, true), 1, false)
    );
    assert!(
        score(&cfg, &view, &option(0, true), 3, false)
            < score(&cfg, &view, &option(1, false), 1, false)
    );
    assert!(
        score(&cfg, &view, &option(1, true), 3, false)
            < score(&cfg, &view, &EventOption::default(), 1, false)
    );
}
