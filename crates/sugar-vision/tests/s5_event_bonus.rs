use std::{env, fs};
use sugar_assets::Assets;
use sugar_core::{
    ActionTag, EngineConfig, EngineStep, EventQuotas, FrameSnapshot, GoalActor, GoalConfig,
    GoalLedger, GoalSection, LogicalPoint, PageId,
    round::{Round, RoundConfig},
    season_s5::EventBonus,
};
use sugar_vision::{Config, Recognizer, RgbaFrame, Session, StubOcr};

#[test]
#[ignore = "requires the local CN runtime and the 08b original"]
fn blessing_fragment_is_recognized_at_the_right_edge_of_the_scene() {
    use image::imageops::{crop_imm, replace};
    use std::path::PathBuf;

    let assets = Assets::load_runtime(env::var_os("SUGAR_SP_RUNTIME").unwrap()).unwrap();
    let recognizer = Recognizer::new(&assets, None).unwrap();
    let root = PathBuf::from(env::var_os("SUGAR_AUDIT_ASCRIPT_IMAGES").unwrap());
    let image = image::open(root.join(
        "素材库/原图/事件/S5_凝结于雪上的约定/所谓的祝福/08b_原谅他/改名后完整三项_448ef43b27bfd537.png",
    ))
    .unwrap()
    .into_rgba8();
    let config = Config {
        locale: Some("zh-CN".into()),
        season: Some(5),
        farming_mode: true,
    };
    let identify = |image: image::RgbaImage, config: &Config| {
        let (width, height) = image.dimensions();
        let frame = RgbaFrame::from_capture(image.into_raw(), width, height).unwrap();
        let result =
            recognizer.read_live(&frame, &mut Session::default(), config, &StubOcr::default());
        assert_eq!(PageId::from_raw(result.frame.page_id), Some(PageId::Event));
        let observed = recognizer.round_evidence(&frame, config, &result, 1);
        recognizer
            .season_evidence(&frame, &result, config, &observed.route)
            .s5
            .event_bonus
    };
    let fragment = |x| Some(EventBonus::Fragment(LogicalPoint::new(x, 388)));
    assert_eq!(identify(image.clone(), &config), fragment(640));

    let badge = crop_imm(&image, 614, 362, 52, 52).to_image();
    let background = crop_imm(&image, 674, 362, 52, 52).to_image();
    let mut board = image;
    replace(&mut board, &background, 614, 362);
    assert_eq!(identify(board.clone(), &config), None);
    for x in 1177..=1182 {
        let mut shifted = board.clone();
        replace(&mut shifted, &badge, i64::from(x) - 26, 362);
        let observed = identify(shifted, &config);
        println!("fragment at x={x}: {observed:?}");
        assert_eq!(observed, fragment(x), "shifted fragment at x={x}");
    }
}

#[test]
#[ignore = "requires local CN runtime and original screenshots"]
fn s5_event_bonus_originals() {
    let assets = Assets::load_runtime(env::var_os("SUGAR_SP_RUNTIME").unwrap()).unwrap();
    let recognizer = Recognizer::new(&assets, None).unwrap();
    let config = Config {
        locale: Some("zh-CN".into()),
        season: Some(5),
        farming_mode: true,
    };
    let fixtures = fs::read_to_string(env::var_os("SUGAR_SP_IMAGES").unwrap()).unwrap();
    for row in fixtures.lines() {
        let [kind, x, y, path]: [&str; 4] =
            row.splitn(4, '\t').collect::<Vec<_>>().try_into().unwrap();
        let pixels = image::open(path).unwrap().into_rgba8();
        let (w, h) = pixels.dimensions();
        let frame = RgbaFrame::from_capture(pixels.into_raw(), w, h).unwrap();
        let read = |config| {
            let result =
                recognizer.read_live(&frame, &mut Session::default(), config, &StubOcr::default());
            let observed = recognizer.round_evidence(&frame, config, &result, 1);
            let bonus = recognizer.season_evidence(&frame, &result, config, &observed.route);
            (
                PageId::from_raw(result.frame.page_id),
                bonus.s5.event_bonus,
                result.frame.subtype,
                observed,
            )
        };
        let point = || LogicalPoint::new(x.parse().unwrap(), y.parse().unwrap());
        let (page, observed, subtype, rules) = read(&config);
        let expected = match kind {
            "fragment" => Some(EventBonus::Fragment(point())),
            "divine" => Some(EventBonus::DivineFlash(point())),
            "none" | "flash-page" => None,
            _ => panic!("invalid fixture kind: {kind}"),
        };
        if kind == "flash-page" {
            assert_eq!(page, Some(PageId::FlashList), "{path}");
            let goals = GoalLedger::new(GoalConfig {
                actor: GoalActor::Middle,
                section: GoalSection::FullFlow,
                opening_chapter: false,
                linked_s3: false,
                quotas: EventQuotas::default(),
                targets: vec![],
            });
            let mut round = Round::new(EngineConfig::default(), RoundConfig::default(), goals, 0);
            let action = (1..=36).find_map(|sequence| {
                let frame = FrameSnapshot {
                    subtype,
                    ..FrameSnapshot::known(sequence, PageId::FlashList)
                };
                match round.on_frame(sequence * 250, frame, &rules).engine {
                    EngineStep::Act(intent) => Some(intent.action),
                    EngineStep::Wait(_) => None,
                    other => panic!("{path}: {other:?}"),
                }
            });
            assert!(
                matches!(
                    action,
                    Some(ActionTag::PresetListSelect | ActionTag::SkipReward)
                ),
                "{path}: {subtype:?} {action:?}"
            );
            println!("flash action {action:?}");
        } else if expected.is_some() {
            assert_eq!(page, Some(PageId::Event), "{path}");
        }
        assert_eq!(observed, expected, "page={page:?} {path}");
        if expected.is_some() {
            let mut other_season = config.clone();
            other_season.season = Some(4);
            assert_eq!(read(&other_season).1, None, "{path}");
        }
        println!("{kind}\t{page:?}\t{observed:?}\t{path}");
    }
}
