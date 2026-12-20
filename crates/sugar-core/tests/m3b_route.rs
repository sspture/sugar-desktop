use sugar_core::{
    ActionTag, FrameSnapshot, PageId, PageVisit, RuleContext, RuleDecision, TransactionId,
    route_events::{
        EventConfig, EventEvidence, EventIdentity, EventOption, EventTitle, FallbackPanel,
        OpeningPolicy, RouteEvents, SelectionProof,
    },
};

fn ctx(sequence: u64, time: u64, visit: u64, page: PageId) -> RuleContext {
    RuleContext {
        frame: FrameSnapshot {
            subtype: (page == PageId::Event).then_some(3),
            ..FrameSnapshot::known(sequence, page)
        },
        visit: PageVisit(visit),
        now_ms: time,
        has_suspended: false,
    }
}

#[test]
fn declarations_compete_with_ordinary_rewards_using_existing_equipment_ranks() {
    use sugar_core::{InputCommand, LogicalPoint};

    let declaration = InputCommand::Tap(LogicalPoint::new(1185, 599));
    let mut cfg = EventConfig {
        enabled: true,
        equipment_targets: [("ring".into(), (0, 1)), ("quill".into(), (0, 0))].into(),
        ..Default::default()
    };
    let mut view = EventEvidence {
        identity: EventIdentity::Verified,
        stage: Some("vendor".into()),
        can_declare_battle: Some(true),
        declaration_equipment: vec!["ring".into()],
        options: vec![
            EventOption {
                available: Some(true),
                ..Default::default()
            };
            3
        ],
        ..Default::default()
    };
    let choose = |cfg: &EventConfig, view: &EventEvidence| {
        let RuleDecision::Offer(action) =
            RouteEvents::default().decide(&ctx(1, 750, 1, PageId::Event), cfg, view)
        else {
            panic!("expected an event choice")
        };
        action.input_command().clone()
    };
    assert_eq!(choose(&cfg, &view), declaration);
    view.options[0].direct.equipment.push("quill".into());
    assert_ne!(choose(&cfg, &view), declaration);
    view.options[0].available = Some(false);
    assert_eq!(choose(&cfg, &view), declaration);
    view.options[1].direct.equipment.push("ring".into());
    assert_ne!(choose(&cfg, &view), declaration);
    view.options[1].conditional_equipment.push("ring".into());
    assert_eq!(choose(&cfg, &view), declaration);
    view.can_declare_battle = Some(false);
    assert_eq!(
        choose(&cfg, &view),
        InputCommand::Tap(LogicalPoint::new(640, 575))
    );
    view.can_declare_battle = Some(true);
    view.options[1].direct.equipment.clear();
    cfg.equipment_targets.remove(&"ring".into());
    assert_ne!(choose(&cfg, &view), declaration);
}

#[test]
fn declaration_recheck_requires_the_same_board_and_a_current_equipment_need() {
    use sugar_core::{BoardFingerprint, InputCommand, LogicalPoint, Recovery};

    let declare = InputCommand::Tap(LogicalPoint::new(1185, 599));
    let ordinary = InputCommand::Tap(LogicalPoint::new(305, 575));
    let config = EventConfig {
        enabled: true,
        equipment_targets: [("ring".into(), (0, 0))].into(),
        ..Default::default()
    };
    let available = EventEvidence {
        identity: EventIdentity::Verified,
        title: EventTitle::Verified,
        stage: Some("vendor".into()),
        board: Some(BoardFingerprint(1)),
        require_verified_options: true,
        can_declare_battle: Some(true),
        declaration_equipment: vec!["ring".into()],
        options: ["left", "center", "right"]
            .into_iter()
            .map(|key| EventOption {
                key: key.into(),
                available: Some(true),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    for scenario in [
        "same board",
        "changed option group",
        "changed stage",
        "new visit",
        "after battle",
        "no eligible target",
        "direct reward",
        "player choice",
    ] {
        let mut events = RouteEvents::default();
        let mut cfg = config.clone();
        let mut view = available.clone();
        events.observe_transition(&ctx(1, 750, 1, PageId::Event), &available);
        view.can_declare_battle = Some(false);
        let mut visit = 1;
        match scenario {
            "changed option group" => view.selected = SelectionProof::ChangedBoard,
            "changed stage" => {
                view.stage = Some("another vendor".into());
                view.board = Some(BoardFingerprint(2));
            }
            "new visit" => visit = 2,
            "after battle" => {
                events.observe_transition(&ctx(2, 1000, 2, PageId::Battle), &Default::default());
            }
            "no eligible target" => cfg.equipment_targets.clear(),
            "direct reward" => view.options[0].direct.equipment.push("ring".into()),
            "player choice" => {
                cfg.preferred.insert("vendor".into(), vec!["left".into()]);
            }
            _ => {}
        }
        let decision = events.decide(&ctx(3, 1250, visit, PageId::Event), &cfg, &view);
        if scenario == "same board" {
            assert!(matches!(
                decision,
                RuleDecision::Recover(Recovery::RecheckFrame)
            ));
            let RuleDecision::Offer(intent) =
                events.decide(&ctx(4, 1500, visit, PageId::Event), &cfg, &available)
            else {
                panic!("recovered button should be clicked");
            };
            assert_eq!(intent.input_command(), &declare);
        } else {
            let RuleDecision::Offer(intent) = decision else {
                panic!("{scenario} should choose normally");
            };
            assert_ne!(intent.input_command(), &declare, "{scenario}");
            if matches!(scenario, "direct reward" | "player choice") {
                assert_eq!(intent.input_command(), &ordinary, "{scenario}");
            }
        }
    }
}

#[test]
fn treasury_equipment_releases_only_an_unentered_event_removal() {
    let config = EventConfig {
        enabled: true,
        opening_policy: OpeningPolicy::RemoveTwo,
        ..Default::default()
    };
    for entered in [false, true] {
        let mut events = RouteEvents::default();
        let mut view = EventEvidence {
            messenger: true,
            options: vec![
                EventOption {
                    available: Some(true),
                    opening_remove_two: true,
                    ..Default::default()
                };
                3
            ],
            ..Default::default()
        };
        assert!(matches!(
            events.decide(&ctx(1, 0, 1, PageId::Event), &config, &view),
            RuleDecision::Offer(_)
        ));
        view.selected = SelectionProof::Selected;
        assert!(matches!(
            events.decide(&ctx(2, 600, 1, PageId::Event), &config, &view),
            RuleDecision::Offer(_)
        ));
        if entered {
            events.observe_transition(&ctx(3, 750, 2, PageId::Removal), &EventEvidence::default());
        }
        events.acknowledge_treasury(FrameSnapshot {
            subtype: Some(0),
            ..FrameSnapshot::known(4, PageId::EquipmentRecipient)
        });
        assert_eq!(events.removal().is_some(), entered);
    }
}

#[test]
fn story_return_keeps_the_previous_option_rejected_after_the_unread_grace() {
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut events = RouteEvents::default();
    let view = EventEvidence {
        identity: EventIdentity::Unknown,
        title: EventTitle::Verified,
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
        ..Default::default()
    };
    assert_eq!(
        events.decide(&ctx(1, 0, 1, PageId::Event), &config, &view),
        RuleDecision::Idle
    );
    assert!(matches!(
        events.decide(&ctx(2, 600, 1, PageId::Event), &config, &view),
        RuleDecision::Offer(_)
    ));
    assert!(
        matches!(events.decide(&ctx(3,1200,1,PageId::Event),&config,&view),RuleDecision::Offer(spec) if spec.tag()==ActionTag::EventFallbackConfirm)
    );
    events.observe_transition(&ctx(4, 1500, 2, PageId::Story), &EventEvidence::default());
    for (sequence, time) in [(5, 2000), (6, 3499), (7, 3500), (8, 3501)] {
        assert_eq!(
            events.decide(&ctx(sequence, time, 3, PageId::Event), &config, &view),
            RuleDecision::Idle
        );
    }
    let RuleDecision::Offer(spec) = events.decide(&ctx(9, 4100, 3, PageId::Event), &config, &view)
    else {
        panic!("expected another option after returning from dialogue")
    };
    assert_eq!(
        *spec.input_command(),
        sugar_core::InputCommand::Tap([723, 664].into())
    );
}

#[test]
fn confirmed_treasury_does_not_take_unread_chest_as_visible() {
    use sugar_core::reward_flow::{TreasuryLayout, TreasuryWitness};
    let mut rules = RouteEvents::default();
    let cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut view = EventEvidence {
        treasury: Some(TreasuryWitness {
            layout: TreasuryLayout::Legacy,
            visible: [None, Some(false), Some(false)],
        }),
        ..Default::default()
    };
    let out = rules
        .decide_treasury(
            &ctx(1, 0, 1, PageId::Event),
            &cfg,
            &view,
            Some(TransactionId(1)),
        )
        .unwrap();
    assert_eq!(out.decision(), &RuleDecision::Idle);
    view.treasury.as_mut().unwrap().visible[1] = Some(true);
    let offer = rules
        .decide_treasury(
            &ctx(2, 200, 1, PageId::Event),
            &cfg,
            &view,
            Some(TransactionId(1)),
        )
        .unwrap();
    assert!(
        matches!(offer.decision(),RuleDecision::Offer(spec) if spec.tag()==ActionTag::TreasuryPickup)
    );
}

#[test]
fn treasury_prioritizes_untried_visible_chests_and_caps_retries_per_slot() {
    use sugar_core::{
        InputCommand, LogicalPoint,
        reward_flow::{TreasuryLayout, TreasuryWitness},
    };
    let mut events = RouteEvents::default();
    let cfg = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let view = EventEvidence {
        treasury: Some(TreasuryWitness {
            layout: TreasuryLayout::Live,
            visible: [Some(false), Some(true), Some(true)],
        }),
        ..Default::default()
    };
    for (index, point) in [[874, 273], [1024, 344], [874, 273], [1024, 344]]
        .into_iter()
        .enumerate()
    {
        let sequence = index as u64 + 1;
        let plan = events
            .decide_treasury(
                &ctx(sequence, sequence * 3_500, 1, PageId::Event),
                &cfg,
                &view,
                Some(TransactionId(sequence)),
            )
            .unwrap();
        let RuleDecision::Offer(spec) = plan.decision() else {
            panic!("expected a visible chest");
        };
        assert_eq!(
            *spec.input_command(),
            InputCommand::Tap(LogicalPoint(point))
        );
    }
    let exhausted = events
        .decide_treasury(
            &ctx(5, 17_500, 1, PageId::Event),
            &cfg,
            &view,
            Some(TransactionId(5)),
        )
        .unwrap();
    assert!(!matches!(exhausted.decision(), RuleDecision::Offer(_)));
}

#[test]
fn an_unverified_static_event_without_a_safe_exit_defers_to_recovery() {
    let mut events = RouteEvents::default();
    let config = EventConfig {
        enabled: true,
        ..Default::default()
    };
    let mut event = EventEvidence {
        identity: EventIdentity::Unknown,
        title: EventTitle::Unread,
        require_verified_options: true,
        fallback_panels: vec![
            FallbackPanel {
                available: true,
                ..Default::default()
            };
            3
        ],
        ..Default::default()
    };
    for (sequence, now) in [(1, 100), (2, 800), (3, 1400), (4, 1600)] {
        assert!(matches!(
            events.decide(&ctx(sequence, now, 1, PageId::Event), &config, &event),
            RuleDecision::Idle | RuleDecision::Recover(sugar_core::Recovery::RecheckFrame)
        ));
    }
    event.other_transaction_pending = true;
    assert_ne!(
        events.decide(&ctx(5, 6_000, 1, PageId::Event), &config, &event),
        RuleDecision::Recover(sugar_core::Recovery::StaticUnknown),
    );
    event.other_transaction_pending = false;
    assert_eq!(
        events.decide(&ctx(6, 6_001, 1, PageId::Event), &config, &event),
        RuleDecision::Idle,
    );
    assert!(matches!(
        events.decide(&ctx(7, 12_100, 1, PageId::Event), &config, &event),
        RuleDecision::Offer(spec) if spec.tag() == ActionTag::RecoveryBack,
    ));
    assert_eq!(
        events.decide(&ctx(8, 50_099, 1, PageId::Event), &config, &event),
        RuleDecision::Idle,
    );
    assert_eq!(
        events.decide(&ctx(9, 50_100, 1, PageId::Event), &config, &event),
        RuleDecision::Recover(sugar_core::Recovery::StaticUnknown),
    );
}
