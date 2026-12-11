use std::path::{Path, PathBuf};

use sugar_core::{
    ActionIntent, ActionTag, DeliveryReport, EngineEvent, EngineStep, GoalLedger, InputCommand,
    LogicalPoint, PageId,
    round::Round,
    settings::{SettingsCatalog, SugarSettings},
};
use sugar_ocr_onnx::{ModelConfig, ModelHashes};
use sugar_runner::{LiveObserver, Observer};
use sugar_vision::{Config, RgbaFrame};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("missing local fixture {name}")))
}

fn sha(value: &str) -> [u8; 32] {
    std::array::from_fn(|index| u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).unwrap())
}

fn frame(path: impl AsRef<Path>) -> RgbaFrame {
    let image = image::open(path).unwrap().into_rgba8();
    let (width, height) = image.dimensions();
    RgbaFrame::from_capture(image.into_raw(), width, height).unwrap()
}

fn setup(
    configure: impl FnOnce(&mut serde_json::Value),
) -> (LiveObserver<sugar_ocr_onnx::LocalOcr>, Round) {
    let models = ModelConfig::from_directory(
        fixture("SUGAR_SHOP_MODELS"),
        ModelHashes {
            detector: sha("a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d"),
            recognizer: sha("da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092"),
            dictionary: sha("d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b"),
            runtime: sha("c0926f3b9a7f166e13630f600d78c155562d808936ca3c3a9e0449c755ec7e39"),
        },
    );
    let observer = LiveObserver::load_local(
        fixture("SUGAR_SHOP_ASSETS"),
        Config {
            season: Some(3),
            locale: Some("zh-CN".into()),
            ..Config::default()
        },
        Some(&models),
    )
    .unwrap();
    assert!(
        observer.ocr_backend_name().is_some(),
        "{:?}",
        observer.ocr_unavailable_reason()
    );
    let catalog = SettingsCatalog::new(observer.assets()).unwrap();
    let mut active: serde_json::Value = serde_json::from_slice(
        &SugarSettings::defaults(&catalog)
            .unwrap()
            .encode_active()
            .unwrap(),
    )
    .unwrap();
    active["values"]["c22"] = 1.into();
    active["values"]["c23"] = 0.into();
    active["modeChoices"][1] = "0".into();
    active["values"]["c40"] = 8.into();
    for index in [3, 7, 10, 13, 17, 20] {
        active["values"][format!("c{index}")] = false.into();
    }
    active["runOptions"]["shopRemovalLimit"] = true.into();
    active["runOptions"]["shopRemovalMinimum"] = 3000.into();
    configure(&mut active);
    let compiled = SugarSettings::decode_active(&serde_json::to_vec(&active).unwrap(), &catalog)
        .unwrap()
        .compile(&catalog, false)
        .unwrap();
    let mut config = compiled.round;
    observer.prepare(&mut config);
    let round = Round::new(compiled.engine, config, GoalLedger::new(compiled.goals), 0);
    (observer, round)
}

fn for_card(index: u32) -> (LiveObserver<sugar_ocr_onnx::LocalOcr>, Round) {
    setup(|active| {
        active["values"]["c2"] = 0.into();
        active["values"]["c3"] = true.into();
        active["values"]["c5"] = index.into();
    })
}

fn advance(
    observer: &mut LiveObserver<sugar_ocr_onnx::LocalOcr>,
    round: &mut Round,
    image: &RgbaFrame,
    page: PageId,
    seq: u64,
) -> Option<ActionIntent> {
    let observed = observer
        .observe(image, seq, &round.config, &round.goals)
        .unwrap();
    assert_eq!(observed.diagnosis.frame.page, page);
    match round
        .on_frame(seq * 250, observed.diagnosis.frame, &observed.rules)
        .engine
    {
        EngineStep::Act(action) => {
            round.control(
                seq * 250 + 1,
                EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
            );
            Some(action)
        }
        _ => None,
    }
}

#[test]
#[ignore = "requires the private real shop frames and validated local PP-OCR models"]
fn target_card_on_real_shelf_opens_the_matching_detail() {
    let (mut observer, mut round) = for_card(32); // 拦截 in the fourth slot
    let shelf = frame(fixture("SUGAR_SHOP_SHELF"));
    let (seq, action) = (1..13)
        .find_map(|seq| {
            advance(&mut observer, &mut round, &shelf, PageId::Shop, seq)
                .map(|action| (seq, action))
        })
        .expect("a recognized, affordable matching card should open");
    assert_eq!(action.action, ActionTag::ShopOpen);
    assert_eq!(action.input, InputCommand::Tap(LogicalPoint::new(830, 599)));
    let detail = frame(fixture("SUGAR_SHOP_CARD_DETAIL"));
    let action = (seq + 1..seq + 15)
        .find_map(|seq| {
            advance(
                &mut observer,
                &mut round,
                &detail,
                PageId::CardRecipient,
                seq,
            )
            .filter(|action| action.action != ActionTag::SelectCard)
        })
        .expect("the matched name and purchasable price should reach the guarded purchase");
    assert_eq!(action.action, ActionTag::PaidRewardConfirm);
    assert!(action.transaction.is_some());
}

#[test]
#[ignore = "requires the private real shop frames and validated local PP-OCR models"]
fn repeated_free_refresh_dialog_then_unchanged_shelf_leaves() {
    let (mut observer, mut round) = for_card(0); // a card absent from this shelf
    let shelf = frame(fixture("SUGAR_SHOP_SHELF"));
    let dialog = frame(fixture("SUGAR_SHOP_FREE_DIALOG"));
    let confirm = observer
        .observe(&dialog, 0, &round.config, &round.goals)
        .unwrap()
        .rules
        .route
        .shop
        .free_refresh_confirm
        .expect("free refresh text and its visible confirm button");
    assert!((800..=900).contains(&confirm.0[0]) && (440..=470).contains(&confirm.0[1]));
    let mut on_dialog = false;
    let mut refreshes = 0;
    let mut confirms = 0;
    let mut left = false;
    for seq in 1..150 {
        let (image, page) = if on_dialog {
            (&dialog, PageId::Confirmation)
        } else {
            (&shelf, PageId::Shop)
        };
        let Some(action) = advance(&mut observer, &mut round, image, page, seq) else {
            continue;
        };
        match action.input {
            InputCommand::Tap(LogicalPoint([150, 674])) => {
                refreshes += 1;
                on_dialog = true;
            }
            InputCommand::Tap(point) if point == confirm && on_dialog => {
                confirms += 1;
                on_dialog = false; // the device returns without changing stock or free count
            }
            InputCommand::Tap(LogicalPoint([1150, 674])) => {
                left = true;
                break;
            }
            InputCommand::Back if on_dialog => on_dialog = false,
            _ => {}
        }
    }
    assert!(left, "stuck on unchanged stock after {refreshes} attempts");
    assert!((1..=2).contains(&refreshes), "{refreshes} refresh attempts");
    assert!(
        (1..=2).contains(&confirms),
        "{confirms} recognized free confirmations"
    );
}

#[test]
#[ignore = "requires the private real equipment shelf/detail and validated local PP-OCR models"]
fn wrong_engraving_is_not_reopened_on_the_same_shelf() {
    let (mut observer, mut round) = setup(|active| {
        let values = &mut active["values"];
        values["c13"] = true.into();
        values["c15"] = 47.into(); // 破坏之月
        values["c17"] = true.into();
        values["c18"] = 3.into(); // different from the +30% extra-attack inscription
        active["equipmentChoices"]["accessory"] = serde_json::json!(["破坏之月"]);
        active["seasonOptions"]["targetEnabled"] =
            serde_json::json!({"engraving": true, "mask": false, "memory": false});
        active["seasonOptions"]["s3"]["gear"] = serde_json::json!(["迅捷增伤", "", ""]);
    });
    let shelf = frame(fixture("SUGAR_SHOP_MARK_SHELF"));
    let detail = frame(fixture("SUGAR_SHOP_MARK_DETAIL"));
    // A small change in the artwork after returning must not restart the scan.
    let mut animated = shelf.bytes().to_vec();
    animated[(398 * 1280 + 145) * 4] ^= 0x10;
    let animated = RgbaFrame::new(animated).unwrap();
    let mut on_detail = false;
    let mut rejected = false;
    let mut left = false;
    let mut opened = 0;
    for seq in 1..100 {
        let (image, page) = if on_detail {
            (&detail, PageId::EquipmentRecipient)
        } else if rejected {
            (&animated, PageId::Shop)
        } else {
            (&shelf, PageId::Shop)
        };
        let Some(action) = advance(&mut observer, &mut round, image, page, seq) else {
            continue;
        };
        match action.input {
            InputCommand::Tap(LogicalPoint([1080, 579])) => {
                opened += 1;
                on_detail = true;
            }
            InputCommand::Tap(LogicalPoint([1150, 674])) => {
                left = true;
                break;
            }
            InputCommand::Tap(LogicalPoint([150, 674])) => {
                assert!(rejected, "refreshed before reading the marked article");
                break;
            }
            _ if action.action == ActionTag::SkipReward && on_detail => {
                rejected = true;
                on_detail = false;
            }
            _ => panic!("unexpected action {action:?}"),
        }
    }
    assert!(rejected);
    assert_eq!(opened, 1, "the shelf did not change");
    assert!(left || !on_detail);
}

#[test]
#[ignore = "requires the private real equipment shelf and validated local PP-OCR models"]
fn light_engraving_target_skips_unrelated_dark_shelf_item() {
    use sugar_core::{power_handlers::MarkFamily, route_shop::shelf_position};

    let (mut observer, mut round) = setup(|active| {
        active["values"]["c17"] = true.into();
        active["seasonOptions"]["targetEnabled"] =
            serde_json::json!({"engraving": true, "mask": false, "memory": false});
        active["seasonOptions"]["s3"]["gear"] = serde_json::json!(["生成增伤", "", ""]);
    });
    let shelf = frame(fixture("SUGAR_SHOP_DARK_SHELF"));
    let evidence = observer
        .observe(&shelf, 0, &round.config, &round.goals)
        .unwrap();
    let items = evidence.rules.route.shop.items;
    let families = items.map(|item| item.engraving_family);
    assert!(
        items
            .iter()
            .any(|item| item.engraving_family == Some(MarkFamily::Dark)
                && item.margin == Some(sugar_core::route_shop::ShelfMargin::Available)),
        "{families:?}"
    );
    let first = (1..13)
        .find_map(|seq| advance(&mut observer, &mut round, &shelf, PageId::Shop, seq))
        .expect("the shelf should produce an action");
    let InputCommand::Tap(point) = first.input else {
        panic!("unexpected input {:?}", first.input);
    };
    if first.action == ActionTag::ShopOpen {
        let slot = shelf_position(point).expect("on the shelf") - 1;
        assert_ne!(families[slot], Some(MarkFamily::Dark));
    } else {
        assert!(matches!(
            first.action,
            ActionTag::Navigate | ActionTag::LeaveShop
        ));
    }
}
