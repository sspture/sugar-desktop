use sugar_core::{
    ActionTag, BoardFingerprint, Completion, EffectKind, FrameSnapshot, InputCommand, LogicalPoint,
    PageId, PageVisit, RuleContext, RuleDecision, TransactionId,
    route_events::{
        EventConfig, EventEvidence, EventIdentity, EventOption, EventTitle, FallbackPanel,
        OpeningPolicy, RouteEvents, SelectionProof,
    },
    route_safety::{GoldFlash, RouteSafety, SafetyConfig, SafetyEvidence},
    route_shop::{
        Match, RefreshPrice, RouteShop, ShelfCategory, ShelfMargin, ShopConfig, ShopEvidence,
        ShopItem,
    },
};

fn context(
    page: PageId,
    sequence: u64,
    now_ms: u64,
    visit: u64,
    subtype: Option<u16>,
) -> RuleContext {
    RuleContext {
        frame: FrameSnapshot {
            subtype,
            ..FrameSnapshot::known(sequence, page)
        },
        visit: PageVisit(visit),
        now_ms,
        has_suspended: false,
    }
}

#[test]
fn shop_previews_affordable_gear_with_unread_engraving_before_refreshing() {
    let mut shop = RouteShop::default();
    let config = ShopConfig {
        enabled: true,
        engraving_target: true,
        ..ShopConfig::default()
    };
    let other = ShopItem {
        category: Some(ShelfCategory::Other),
        ..ShopItem::default()
    };
    let mut view = ShopEvidence {
        items: [other; 5],
        refresh_price: Some(RefreshPrice::Free),
        refresh_available: Some(true),
        ..ShopEvidence::default()
    };
    view.items[0] = ShopItem {
        category: Some(ShelfCategory::Gear),
        margin: Some(ShelfMargin::Available),
        engraving: Some(Match::No),
        ..ShopItem::default()
    };
    view.items[2] = ShopItem {
        category: Some(ShelfCategory::Gear),
        margin: Some(ShelfMargin::Available),
        ..ShopItem::default()
    };
    let decision = shop.decide(&context(PageId::Shop, 2, 1000, 1, None), &config, &view);
    assert_eq!(target(decision).0, ActionTag::ShopOpen);
    let choice = shop.choice().unwrap();
    assert_eq!(choice.index, 2);
    assert!(choice.engraving_only);
}

#[test]
fn paid_refresh_requires_stable_stock_change_when_balance_is_unreadable() {
    let mut shop = RouteShop::default();
    let config = ShopConfig {
        enabled: true,
        gear_target: true,
        ..ShopConfig::default()
    };
    let mut view = ShopEvidence {
        items: [ShopItem {
            category: Some(ShelfCategory::Other),
            ..ShopItem::default()
        }; 5],
        stock: Some(BoardFingerprint(1)),
        refresh_price: Some(RefreshPrice::Paid),
        refresh_available: Some(true),
        ..ShopEvidence::default()
    };
    assert_eq!(
        target(shop.decide(&context(PageId::Shop, 1, 1000, 1, None), &config, &view)).0,
        ActionTag::Navigate
    );
    view.refresh_confirmation = Some(TransactionId(7));
    assert_eq!(
        target(shop.decide(
            &context(PageId::Confirmation, 2, 1600, 2, None),
            &config,
            &view
        ))
        .0,
        ActionTag::ShopRefreshConfirm
    );

    // Losing full OCR names cannot make unrelated artwork/page fingerprints a stock change.
    view.stock = None;
    view.shelf_art = Some(BoardFingerprint(500));
    for sequence in [3, 4] {
        let mut frame = FrameSnapshot::known(sequence, PageId::Shop);
        frame.board = Some(BoardFingerprint(900));
        assert!(shop.refresh_receipt(frame, &view).is_none());
    }
    for (sequence, fingerprint) in [(5, 2), (6, 3), (7, 1), (8, 2), (10, 2), (10, 2)] {
        view.stock = Some(BoardFingerprint(fingerprint));
        assert!(
            shop.refresh_receipt(FrameSnapshot::known(sequence, PageId::Shop), &view)
                .is_none()
        );
    }
    let receipt = shop
        .refresh_receipt(FrameSnapshot::known(11, PageId::Shop), &view)
        .unwrap();
    assert_eq!(receipt.transaction, TransactionId(7));
    shop.acknowledge_refresh(receipt);
    assert!(!shop.payment_pending());
}

fn event_option(key: &str) -> EventOption {
    EventOption {
        key: key.into(),
        available: Some(true),
        ..EventOption::default()
    }
}

fn target(decision: RuleDecision) -> (ActionTag, LogicalPoint, Completion) {
    let RuleDecision::Offer(spec) = decision else {
        panic!("expected tap, got {decision:?}");
    };
    let InputCommand::Tap(point) = *spec.input_command() else {
        panic!("expected tap, got {:?}", spec.input_command());
    };
    (spec.tag(), point, spec.completion())
}

#[derive(Default)]
struct Trace(Vec<String>);

impl Trace {
    fn push(&mut self, case: &str, step: impl std::fmt::Display, decision: RuleDecision) {
        let result = match decision {
            RuleDecision::Idle => "Idle\t-\t-\t-".to_string(),
            RuleDecision::Recover(_) => "Recover\t-\t-\t-".to_string(),
            action => {
                let (tag, point, completion) = target(action);
                let protection = if tag.policy().effect == EffectKind::IrreversibleTx {
                    assert_eq!(completion, Completion::Receipt);
                    "protected"
                } else {
                    "-"
                };
                format!("{tag:?}\t{}\t{}\t{protection}", point.0[0], point.0[1])
            }
        };
        self.0.push(format!("{case}\t{step}\t{result}"));
    }
}

fn event_trace(trace: &mut Trace) {
    let mut cfg = EventConfig {
        enabled: true,
        ..EventConfig::default()
    };
    cfg.preferred
        .insert("uk_404_s01_01b".into(), vec!["root0".into()]);
    cfg.preferred
        .insert("uk_404_s01_01b-1".into(), vec!["child1".into()]);
    let mut root = EventEvidence {
        stage: Some("uk_404_s01_01b".into()),
        event_id: Some("root".into()),
        identity: EventIdentity::Verified,
        options: vec![
            event_option("root0"),
            event_option("root1"),
            event_option("root2"),
        ],
        ..EventEvidence::default()
    };
    root.options[0].next_stages = vec!["uk_404_s01_01b-1".into()];
    let mut events = RouteEvents::default();
    let name = "event-catalog-chain";
    let mut input = context(PageId::Event, 1, 1_000, 1, Some(3));
    trace.push(name, 0, events.decide(&input, &cfg, &root));
    input.now_ms = 1_600;
    trace.push(name, 1, events.decide(&input, &cfg, &root));
    root.selected = SelectionProof::Selected;
    input.frame.sequence = 2;
    trace.push(name, 2, events.decide(&input, &cfg, &root));
    assert!(events.chain().is_none());
    let child = EventEvidence {
        stage: Some("uk_404_s01_01b-1".into()),
        event_id: Some("child".into()),
        identity: EventIdentity::Verified,
        options: vec![
            event_option("child0"),
            event_option("child1"),
            event_option("child2"),
        ],
        ..EventEvidence::default()
    };
    trace.push(
        name,
        3,
        events.decide(&context(PageId::Event, 3, 2_200, 2, Some(3)), &cfg, &child),
    );
    assert_eq!(
        events.chain().unwrap().expected[0].as_str(),
        "uk_404_s01_01b-1"
    );

    let cfg = EventConfig {
        enabled: true,
        opening_policy: OpeningPolicy::RemoveTwo,
        ..EventConfig::default()
    };
    let mut opening = EventEvidence {
        messenger: true,
        options: vec![event_option("0"), event_option("1"), event_option("2")],
        ..EventEvidence::default()
    };
    opening.options[1].opening_remove_two = true;
    let mut events = RouteEvents::default();
    let name = "event-opening-two";
    for (step, at) in [0, 499, 500].into_iter().enumerate() {
        opening.selected = SelectionProof::Selected;
        trace.push(
            name,
            step,
            events.decide(
                &context(PageId::Event, step as u64 + 1, at, 1, Some(3)),
                &cfg,
                &opening,
            ),
        );
    }
    assert_eq!(events.removal().unwrap().required, Some(2));

    opening.options.clear();
    let mut events = RouteEvents::default();
    let name = "event-opening-unread";
    for (step, (sequence, at)) in [(1, 0), (1, 3_000), (2, 3_000)].into_iter().enumerate() {
        trace.push(
            name,
            step,
            events.decide(
                &context(PageId::Event, sequence, at, 1, Some(3)),
                &cfg,
                &opening,
            ),
        );
    }

    let cfg = EventConfig {
        enabled: true,
        ..EventConfig::default()
    };
    let mut events = RouteEvents::default();
    let fixed = EventEvidence {
        fixed: Some(1),
        ..EventEvidence::default()
    };
    let name = "event-fixed";
    for (step, at) in [0, 499, 500].into_iter().enumerate() {
        trace.push(
            name,
            step,
            events.decide(
                &context(PageId::Event, step as u64 + 1, at, 1, Some(1)),
                &cfg,
                &fixed,
            ),
        );
    }
}

fn shop_trace(trace: &mut Trace) {
    let cfg = ShopConfig {
        enabled: true,
        gear_target: true,
        refresh_minimum: Some(350),
        ..ShopConfig::default()
    };
    let mut view = ShopEvidence {
        items: [ShopItem {
            category: Some(ShelfCategory::Other),
            ..ShopItem::default()
        }; 5],
        refresh_price: Some(RefreshPrice::Paid),
        refresh_available: Some(true),
        ..ShopEvidence::default()
    };
    let mut shop = RouteShop::default();
    let name = "shop-paid";
    let input = |sequence, at| {
        let mut ctx = context(PageId::Shop, sequence, at, 1, None);
        ctx.frame.board = Some(BoardFingerprint(1));
        ctx
    };
    trace.push(name, 0, shop.decide(&input(1, 2_000), &cfg, &view));
    trace.push(name, 1, shop.decide(&input(1, 2_100), &cfg, &view));
    view.credits = Some(350);
    trace.push(name, 2, shop.decide(&input(2, 2_250), &cfg, &view));
    view.refresh_confirmation = Some(TransactionId(10));
    let confirmation = shop.decide(
        &context(PageId::Confirmation, 3, 2_600, 2, None),
        &cfg,
        &view,
    );
    assert_eq!(target(confirmation.clone()).2, Completion::Receipt);
    trace.push(name, 3, confirmation);
    assert!(
        shop.refresh_receipt(FrameSnapshot::known(4, PageId::Notice), &view)
            .is_none()
    );
    view.credits = Some(320);
    assert!(shop.refresh_receipt(input(5, 2_700).frame, &view).is_none());
    let receipt = shop.refresh_receipt(input(6, 2_775).frame, &view).unwrap();
    shop.acknowledge_refresh(receipt);
    assert!(!shop.payment_pending());
    trace.push(name, 4, shop.decide(&input(7, 4_599), &cfg, &view));

    let cfg = ShopConfig {
        enabled: true,
        gear_target: true,
        removal_allowed: true,
        removal_minimum: Some(350),
        ..ShopConfig::default()
    };
    for (label, credits) in [("None", None), ("349", Some(349)), ("350", Some(350))] {
        let mut shop = RouteShop::default();
        view.credits = credits;
        trace.push(
            "shop-removal-limit",
            label,
            shop.decide(&input(1, 2_000), &cfg, &view),
        );
    }

    let cfg = ShopConfig {
        enabled: true,
        gear_target: true,
        ..ShopConfig::default()
    };
    view.items = [ShopItem {
        category: Some(ShelfCategory::Gear),
        margin: Some(ShelfMargin::Available),
        gear: Some(Match::No),
        ..ShopItem::default()
    }; 5];
    view.items[2].gear = Some(Match::Yes);
    let mut shop = RouteShop::default();
    trace.push("shop-shelf", 0, shop.decide(&input(1, 2_000), &cfg, &view));
    assert_eq!(shop.choice().unwrap().index, 2);
}

fn safety_trace(trace: &mut Trace) {
    let cfg = SafetyConfig {
        enabled: true,
        ..SafetyConfig::default()
    };
    let mut safety = RouteSafety::default();
    let mut view = SafetyEvidence {
        hp_at_or_below_half: Some(false),
        rest_unavailable: Some(true),
        ..SafetyEvidence::default()
    };
    for (step, at) in [0, 749, 750, 3_750, 3_950].into_iter().enumerate() {
        view.shop_present = (step == 4).then_some(true);
        trace.push(
            "safety-shop-probe",
            step,
            safety.decide(
                &context(PageId::Safety, step as u64 + 1, at, 1, None),
                &cfg,
                &view,
            ),
        );
    }

    let cfg = SafetyConfig {
        enabled: true,
        prefer_meditation: true,
        meditation_minimum: 350,
        ..SafetyConfig::default()
    };
    for credits in [349, 350, 351] {
        let mut safety = RouteSafety::default();
        let view = SafetyEvidence {
            returned_from_shop: true,
            meditation_allowed: true,
            meditation_credits: Some(credits),
            hp_at_or_below_half: Some(true),
            rest_unavailable: Some(false),
            ..SafetyEvidence::default()
        };
        trace.push(
            "safety-meditation-credit",
            credits,
            safety.decide(&context(PageId::Safety, 1, 2_000, 1, None), &cfg, &view),
        );
    }
}

#[test]
#[ignore = "requires the pinned offline Python snapshot prepared for the milestone"]
fn matches_pinned_python_route_trace() {
    let mut trace = Trace::default();
    event_trace(&mut trace);
    shop_trace(&mut trace);
    safety_trace(&mut trace);

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let executable = std::env::var_os("SUGAR_M3_PYTHON").unwrap_or_else(|| "python".into());
    let result = std::process::Command::new(executable)
        .args(["-B", "-X", "utf8", "tools/m3_route_domains_truth.py"])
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
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert_eq!(expected.len(), trace.0.len());
    for (python, rust) in expected.iter().zip(&trace.0) {
        assert_eq!(python, rust, "Python versus Rust");
    }
}

#[test]
fn shop_confirmation_requires_scoped_modal_and_cannot_be_reoffered() {
    let mut shop = RouteShop::default();
    let cfg = ShopConfig {
        enabled: true,
        gear_target: true,
        ..ShopConfig::default()
    };
    let mut view = ShopEvidence {
        items: [ShopItem {
            category: Some(ShelfCategory::Other),
            ..ShopItem::default()
        }; 5],
        refresh_price: Some(RefreshPrice::Paid),
        refresh_available: Some(true),
        ..ShopEvidence::default()
    };
    let mut modal = context(PageId::Confirmation, 3, 2_600, 2, None);
    view.refresh_confirmation = Some(TransactionId(7));
    assert_eq!(shop.decide(&modal, &cfg, &view), RuleDecision::Idle);
    let (_, _, completion) =
        target(shop.decide(&context(PageId::Shop, 1, 1_000, 1, None), &cfg, &view));
    assert_eq!(completion, Completion::SamePage);
    modal.frame.flags.network_retry = true;
    assert_eq!(shop.decide(&modal, &cfg, &view), RuleDecision::Idle);
    modal.frame.flags.network_retry = false;
    view.refresh_confirmation = None;
    assert_eq!(shop.decide(&modal, &cfg, &view), RuleDecision::Idle);
    view.refresh_confirmation = Some(TransactionId(7));
    assert_eq!(
        target(shop.decide(&modal, &cfg, &view)).0,
        ActionTag::ShopRefreshConfirm
    );
    view.refresh_confirmation = Some(TransactionId(8));
    modal.frame.sequence = 4;
    assert_eq!(shop.decide(&modal, &cfg, &view), RuleDecision::Idle);
    let mut round = sugar_core::round::Round::new(
        sugar_core::EngineConfig::default(),
        sugar_core::round::RoundConfig::default(),
        sugar_core::GoalLedger::new(sugar_core::GoalConfig {
            actor: sugar_core::GoalActor::Middle,
            section: sugar_core::GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            targets: Vec::new(),
            quotas: Default::default(),
        }),
        0,
    );
    round.routes.shop = shop;
    round.control(
        3000,
        sugar_core::EngineEvent::VerifiedCancel(TransactionId(8)),
    );
    assert!(round.routes.shop.payment_pending());
    round.control(
        3001,
        sugar_core::EngineEvent::VerifiedCancel(TransactionId(7)),
    );
    assert!(!round.routes.shop.payment_pending());
}

#[test]
fn event_requires_separate_confirmation_and_bounds_title_retries() {
    let cfg = EventConfig {
        enabled: true,
        ..EventConfig::default()
    };
    let mut events = RouteEvents::default();
    let mut view = EventEvidence {
        identity: EventIdentity::Unknown,
        title: EventTitle::Collapsed,
        ..EventEvidence::default()
    };
    let mut input = context(PageId::Event, 1, 0, 1, Some(3));
    assert_eq!(
        target(events.decide(&input, &cfg, &view)).0,
        ActionTag::EventTitleReveal
    );
    view.title = EventTitle::OcrAttempted;
    for (sequence, at) in [(2, 100), (2, 600), (3, 600)] {
        input.frame.sequence = sequence;
        input.now_ms = at;
        assert_eq!(events.decide(&input, &cfg, &view), RuleDecision::Idle);
    }
    input.frame.sequence = 4;
    input.now_ms = 1_100;
    assert!(matches!(
        events.decide(&input, &cfg, &view),
        RuleDecision::Recover(_)
    ));

    let mut events = RouteEvents::default();
    view = EventEvidence {
        identity: EventIdentity::Verified,
        options: vec![event_option("only")],
        ..EventEvidence::default()
    };
    input.frame.subtype = Some(1);
    assert_eq!(
        target(events.decide(&input, &cfg, &view)).2,
        Completion::SamePage
    );
    input.frame.sequence += 1;
    input.now_ms += 500;
    assert_eq!(events.decide(&input, &cfg, &view), RuleDecision::Idle);
    view.selected = SelectionProof::Selected;
    assert_eq!(
        target(events.decide(&input, &cfg, &view)).2,
        Completion::Advanced
    );
}

#[test]
fn gold_absence_requires_consecutive_frames_and_duration() {
    let cfg = SafetyConfig {
        enabled: true,
        ..SafetyConfig::default()
    };
    let point = LogicalPoint::new(372, 294);
    let mut safety = RouteSafety::default();
    let mut view = SafetyEvidence {
        exit_ready: true,
        gold_ready: true,
        gold: GoldFlash::Present(point),
        ..SafetyEvidence::default()
    };
    let input = |sequence, at| context(PageId::Safety, sequence, at, 1, None);
    assert_eq!(target(safety.decide(&input(1, 0), &cfg, &view)).1, point);
    view.focused_gold = GoldFlash::Absent;
    view.gold = GoldFlash::Absent;
    for (sequence, at) in [(2, 500), (4, 900), (5, 1_250), (6, 1_599)] {
        assert_eq!(
            safety.decide(&input(sequence, at), &cfg, &view),
            RuleDecision::Idle
        );
    }
    assert_eq!(
        target(safety.decide(&input(7, 1_600), &cfg, &view)).0,
        ActionTag::SafetySkip
    );
}

#[test]
fn titleless_event_requires_a_fresh_frame_and_rejects_changed_panel_before_confirmation() {
    let config = EventConfig {
        enabled: true,
        ..EventConfig::default()
    };
    let mut evidence = EventEvidence {
        identity: EventIdentity::Unknown,
        title: EventTitle::Verified,
        options: (0..3).map(|_| event_option("")).collect(),
        fallback_panels: vec![
            FallbackPanel {
                available: true,
                ..FallbackPanel::default()
            };
            3
        ],
        ..EventEvidence::default()
    };
    let run = |state: &mut RouteEvents, seq, ms, evidence: &EventEvidence| {
        state.decide(
            &context(PageId::Event, seq, ms, 1, Some(3)),
            &config,
            evidence,
        )
    };
    let mut events = RouteEvents::default();
    assert!(matches!(
        run(&mut events, 1, 0, &evidence),
        RuleDecision::Idle
    ));
    assert!(matches!(
        run(&mut events, 1, 600, &evidence),
        RuleDecision::Idle
    ));
    assert_eq!(
        target(run(&mut events, 2, 600, &evidence)),
        (
            ActionTag::EventChoice,
            LogicalPoint::new(890, 664),
            Completion::SamePage
        )
    );
    evidence.fallback_panels[2].title = Some(BoardFingerprint(17));
    assert!(matches!(
        run(&mut events, 3, 1150, &evidence),
        RuleDecision::Idle
    ));
    assert!(!events.selection_active());

    let mut events = RouteEvents::default();
    evidence.fallback_panels[0].safe_exit = true;
    assert_eq!(
        target(run(&mut events, 1, 0, &evidence)),
        (
            ActionTag::EventChoice,
            LogicalPoint::new(388, 664),
            Completion::SamePage
        )
    );
    assert_eq!(
        target(run(&mut events, 2, 550, &evidence)).0,
        ActionTag::EventFallbackConfirm
    );
}

#[test]
fn safety_and_checkpoint_only_clear_the_shop_domain_on_arrival() {
    use sugar_core::{
        EventQuotas, GoalActor, GoalConfig, GoalLedger, GoalSection,
        route_handlers::{RouteObservation, Routes},
    };
    for destination in [PageId::Safety, PageId::CheckpointNotice] {
        let mut routes = Routes::default();
        let mut goals = GoalLedger::new(GoalConfig {
            actor: GoalActor::Middle,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            targets: Vec::new(),
            quotas: EventQuotas::default(),
        });
        let shop = ShopConfig {
            enabled: true,
            neutral_target: true,
            ..ShopConfig::default()
        };
        let view = ShopEvidence {
            items: [ShopItem {
                category: Some(ShelfCategory::Other),
                margin: Some(ShelfMargin::Available),
                ..Default::default()
            }; 5],
            refresh_price: Some(RefreshPrice::Paid),
            refresh_available: Some(true),
            ..Default::default()
        };
        let observation = RouteObservation {
            shop: view,
            ..Default::default()
        };
        let on_shop = context(PageId::Shop, 1, 1000, 1, None);
        routes.observe(&on_shop, &observation, &mut goals);
        routes.shop.decide(&on_shop, &shop, &view);
        assert!(routes.shop.payment_pending());
        routes.observe(
            &context(PageId::Announcement, 2, 1100, 2, None),
            &observation,
            &mut goals,
        );
        assert!(routes.shop.payment_pending());
        routes.observe(
            &context(destination, 3, 1200, 3, None),
            &observation,
            &mut goals,
        );
        assert!(!routes.shop.payment_pending());
    }
}

#[test]
fn safety_rest_retires_an_unopened_meditation_dialog() {
    let mut safety = RouteSafety::default();
    let cfg = SafetyConfig {
        enabled: true,
        prefer_meditation: true,
        ..SafetyConfig::default()
    };
    let mut view = SafetyEvidence {
        shop_present: Some(false),
        meditation_allowed: true,
        hp_at_or_below_half: Some(true),
        rest_unavailable: Some(false),
        ..SafetyEvidence::default()
    };
    let at_safety = |sequence, now_ms| context(PageId::Safety, sequence, now_ms, 1, None);
    assert_eq!(
        safety.decide(&at_safety(1, 100), &cfg, &view),
        RuleDecision::Idle
    );
    assert_eq!(
        target(safety.decide(&at_safety(2, 900), &cfg, &view)).0,
        ActionTag::SafetyMeditation
    );
    assert!(safety.meditation_pending());
    assert_eq!(
        target(safety.decide(&at_safety(3, 3600), &cfg, &view)).1,
        LogicalPoint::new(377, 545)
    );
    assert!(
        safety.meditation_attempted(),
        "a later flash can still be linked"
    );
    assert!(
        !safety.meditation_pending(),
        "the rest dialog cannot inherit an old meditation"
    );
    view.meditation_dialog_verified = true;
    assert_eq!(
        safety.decide(
            &context(PageId::NetworkDialog, 4, 3900, 2, Some(0)),
            &cfg,
            &view
        ),
        RuleDecision::Idle
    );
}

#[test]
fn unconfirmed_paid_refresh_does_not_own_later_shop_dialogs() {
    let mut shop = RouteShop::default();
    let cfg = ShopConfig {
        enabled: true,
        gear_target: true,
        ..ShopConfig::default()
    };
    let mut view = ShopEvidence {
        items: [ShopItem {
            category: Some(ShelfCategory::Other),
            ..ShopItem::default()
        }; 5],
        refresh_price: Some(RefreshPrice::Paid),
        refresh_available: Some(true),
        ..ShopEvidence::default()
    };
    let at_shop = |sequence, now_ms| context(PageId::Shop, sequence, now_ms, 1, None);
    assert_eq!(
        target(shop.decide(&at_shop(1, 1000), &cfg, &view)).2,
        Completion::SamePage
    );
    assert_eq!(
        shop.decide(&at_shop(2, 2500), &cfg, &view),
        RuleDecision::Idle
    );
    assert!(shop.payment_pending());
    // The late frame verifies that the dialog did not open. Further actions must get their own ownership.
    view.refresh_available = Some(false);
    let _ = shop.decide(&at_shop(3, 4100), &cfg, &view);
    assert!(!shop.payment_pending());
    view.refresh_confirmation = Some(TransactionId(7));
    assert_eq!(
        shop.decide(
            &context(PageId::Confirmation, 4, 4200, 2, None),
            &cfg,
            &view
        ),
        RuleDecision::Idle
    );
}
