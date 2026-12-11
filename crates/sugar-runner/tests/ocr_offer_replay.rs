use std::path::PathBuf;

use sugar_core::{
    GoalLedger, PageId,
    reward_cards::CardIdentity,
    round::RoundConfig,
    settings::{SettingsCatalog, SugarSettings},
};
use sugar_ocr_onnx::{LocalOcr, ModelConfig, ModelHashes};
use sugar_runner::{LiveObserver, Observer};
use sugar_vision::{Config, RgbaFrame};

fn required_path(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("set {name}")))
}

fn sha(hex: &str) -> [u8; 32] {
    std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
}

fn setup() -> (LiveObserver<LocalOcr>, RoundConfig, GoalLedger) {
    let models = ModelConfig::from_directory(
        required_path("SUGAR_AUDIT_OCR"),
        ModelHashes {
            detector: sha("a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d"),
            recognizer: sha("da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092"),
            dictionary: sha("d1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b"),
            runtime: sha("c0926f3b9a7f166e13630f600d78c155562d808936ca3c3a9e0449c755ec7e39"),
        },
    );
    let observer = LiveObserver::load_local(
        required_path("SUGAR_AUDIT_ASSETS"),
        Config {
            locale: Some("zh-CN".into()),
            farming_mode: true,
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
    let mut compiled = SugarSettings::defaults(&catalog)
        .unwrap()
        .compile(&catalog, false)
        .unwrap();
    observer.prepare(&mut compiled.round);
    (observer, compiled.round, GoalLedger::new(compiled.goals))
}

fn capture(path: PathBuf) -> RgbaFrame {
    let pixels = image::open(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .into_rgba8();
    let (width, height) = pixels.dimensions();
    RgbaFrame::from_capture(pixels.into_raw(), width, height).unwrap()
}

#[test]
#[ignore = "requires the local OCR model, runtime assets, and photographed card offers"]
fn card_offer_reads_bright_and_dim_titles() {
    let (mut observer, round, goals) = setup();
    let fixtures = required_path("SUGAR_AUDIT_OCR_SAMPLES");
    for (seq, (file, expected)) in [
        (
            "opening-card-layout-dim.png",
            ["装备包", "瞄准射击", "精密瞄准"],
        ),
        (
            "opening-card-layout-02.png",
            ["战斗准备", "好战", "瞄准射击"],
        ),
        (
            "opening-card-confirmed-01.png",
            ["回收利用", "跃击冲拳", "战略重构"],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let seen = observer
            .observe(&capture(fixtures.join(file)), seq as u64, &round, &goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::CardOffer, "{file}");
        assert_eq!(
            seen.rules.cards.offered,
            expected.map(|name| CardIdentity::Named(name.into())),
            "{file}"
        );
    }
}

#[test]
#[ignore = "requires the local OCR model, runtime assets, and photographed memory offers"]
fn memory_offer_reads_five_and_six_refreshes() {
    let (mut observer, round, goals) = setup();
    let evidence = required_path("SUGAR_AUDIT_ASCRIPT_IMAGES").join("../checks/evidence");
    for (seq, (file, remaining)) in [
        (
            "20261208-perf-p2/paired-after/assets/回归样本/记忆/选择/cn-s5-promise-20261202.png",
            5,
        ),
        (
            "20261208-smart-events/live-cn/engine-evidence/篇0_图1_角色3/1796711975-a471bba6/卡牌_候选/000003-000748.png",
            6,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let seen = observer
            .observe(&capture(evidence.join(file)), seq as u64, &round, &goals)
            .unwrap();
        assert_eq!(seen.diagnosis.frame.page, PageId::MemoryOffer, "{file}");
        assert_eq!(
            seen.rules.power.candidates.map(|slot| slot.refresh_remaining),
            [Some(remaining); 3],
            "{file}"
        );
    }
}
