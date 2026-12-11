use crate::{OcrLine, OcrProbe, OcrProvider, OcrResult, Pixels, Rect};
use std::hash::{DefaultHasher, Hash, Hasher};
use sugar_core::{CrystalSpend, LogicalPoint, rules_common::ModalMeaning};

pub(crate) const DIALOG: Rect = Rect {
    x: 270,
    y: 146,
    w: 740,
    h: 480,
};

pub(crate) struct DialogText {
    pub crystal: Option<CrystalSpend>,
    pub cancel: Option<LogicalPoint>,
    pub confirm: Option<LogicalPoint>,
    pub ocr_non_crystal_verified: bool,
    pub meaning: Option<ModalMeaning>,
    pub body_fingerprint: Option<u64>,
    pub mentions_premium_currency: bool,
    pub credit_refresh: bool,
    pub free_shop_refresh: Option<LogicalPoint>,
    pub free_card_skip_confirm: Option<LogicalPoint>,
    pub free_equipment_refine_confirm: Option<LogicalPoint>,
    pub memory_skip_confirm: Option<LogicalPoint>,
    pub reward_memory_limit_confirm: Option<LogicalPoint>,
    pub settlement_skip_validation_confirm: Option<LogicalPoint>,
}

pub(crate) fn read(pixels: Pixels<'_>, provider: &dyn OcrProvider) -> Option<Vec<OcrLine>> {
    match OcrProbe::CrystalDialog(DIALOG).read(pixels, provider)? {
        OcrResult::Text(lines) => Some(lines),
        OcrResult::Number(_) => None,
    }
}

pub(crate) fn classify(lines: &[OcrLine]) -> DialogText {
    let texts: Vec<String> = lines
        .iter()
        .map(|line| line.text.chars().filter(|ch| !ch.is_whitespace()).collect())
        .collect();
    let body = texts.concat();
    let mut labels = lines
        .iter()
        .zip(&texts)
        .filter(|(_, text)| matches!(text.as_str(), "取消" | "关闭" | "返回"));
    let cancel = labels
        .next()
        .and_then(|(line, _)| labels.next().is_none().then_some(line))
        .and_then(footer_point);
    let mut buttons = lines
        .iter()
        .zip(&texts)
        .filter(|(_, text)| matches!(text.as_str(), "确认" | "确定"))
        .filter_map(|(line, _)| footer_point(line))
        .filter(|point| {
            let [x, y] = point.0;
            (760..=940).contains(&x) && (425..=565).contains(&y)
        });
    let confirm = buttons.next().filter(|_| buttons.next().is_none());
    // The wide OCR crop also sees the underlying game around the modal.
    let dialog_body = lines
        .iter()
        .zip(&texts)
        .filter(|(line, _)| in_dialog_body(line))
        .map(|(_, text)| text.as_str())
        .collect::<String>();
    let unlocated = || {
        lines
            .iter()
            .zip(&texts)
            .filter(|(line, _)| line.rect.is_none())
            .map(|(_, text)| text.as_str())
    };
    let crystal = is_dice_charge_text(&dialog_body)
        || lines.iter().zip(&texts).any(|(line, text)| {
            (line.rect.is_none() || in_dialog_body(line)) && is_dice_charge_text(text)
        });
    let mentions_premium_currency =
        has_premium_currency(&dialog_body) || unlocated().any(has_premium_currency);
    let risky = mentions_premium_currency
        || has_unverified_cost(&dialog_body)
        || unlocated().any(has_unverified_cost);
    let readable = dialog_body
        .replace("不再显示", "")
        .replace("不再提示", "")
        .chars()
        .filter(|ch| ('\u{3400}'..='\u{9fff}').contains(ch))
        .take(4)
        .count()
        == 4;
    let ocr_non_crystal_verified = !crystal && !risky && readable;
    let credit_refresh = !crystal
        && !mentions_premium_currency
        && dialog_body.contains("信用点")
        && (dialog_body.contains("更新商品") || dialog_body.contains("刷新"));
    let meaning = readable.then(|| {
        if credit_refresh {
            ModalMeaning::PaidShopRefresh
        } else if ["再次观测", "重新观测"]
            .iter()
            .any(|word| dialog_body.contains(word))
            && ["词条", "170", "重新", "难度", "PT"]
                .iter()
                .any(|word| dialog_body.contains(word))
        {
            ModalMeaning::CodexObservation
        } else if dialog_body.contains("卡")
            && ["删卡", "删除", "移除", "消除"]
                .iter()
                .any(|word| dialog_body.contains(word))
        {
            if ["跳过", "不删除", "不移除", "不删卡", "放弃"]
                .iter()
                .any(|word| dialog_body.contains(word))
            {
                ModalMeaning::RemovalSkip
            } else {
                ModalMeaning::Removal
            }
        } else {
            ModalMeaning::Ordinary
        }
    });
    let free_card_skip_confirm = if !crystal
        && !risky
        && !body.contains("信用点")
        && body.contains("跳过后将无法获得奖励")
        && body.contains("确定要跳过吗")
        && cancel.is_some_and(|point| point.0[0] < 640)
    {
        confirm.filter(|point| point.0[1] <= 485)
    } else {
        None
    };
    let normalized_body: String = dialog_body
        .chars()
        .filter(|ch| !matches!(ch, '?' | '？' | '.' | '。' | ',' | '，'))
        .collect();
    let body_fingerprint = readable.then(|| {
        let mut hasher = DefaultHasher::new();
        normalized_body.hash(&mut hasher);
        hasher.finish()
    });
    let free_equipment_refine_confirm = cancel.and_then(|left| {
        if crystal
            || normalized_body != "确定要提炼该装备吗提炼时将换算成信用点"
            || left.0[0] >= 640
        {
            return None;
        }
        let mut buttons = lines
            .iter()
            .zip(&texts)
            .filter(|(_, text)| text.as_str() == "以信用点接收")
            .filter_map(|(line, _)| footer_point(line))
            .filter(|right| {
                (760..=940).contains(&right.0[0])
                    && (425..=485).contains(&right.0[1])
                    && left.0[1].abs_diff(right.0[1]) <= 12
            });
        buttons.next().filter(|_| buttons.next().is_none())
    });
    let memory_skip_confirm = cancel.zip(confirm).and_then(|(left, right)| {
        (!crystal
            && normalized_body == "即使未选择卡牌也会消耗加工机会是否继续"
            && left.0[0] < 640
            && (425..=485).contains(&right.0[1])
            && left.0[1].abs_diff(right.0[1]) <= 12)
            .then_some(right)
    });
    let reward_memory_limit_confirm = cancel.zip(confirm).and_then(|(left, right)| {
        let body: String = lines
            .iter()
            .zip(&texts)
            .filter(|(line, text)| in_dialog_body(line) && !memory_limit_points(text))
            .flat_map(|(_, text)| text.chars())
            .filter(|ch| !matches!(ch, '.' | '。' | ',' | '，'))
            .collect();
        let body = body.strip_suffix("模糊的记忆").unwrap_or(&body);
        (!crystal
            && body == "选择奖励时模糊记忆将超出模糊记忆超出时部分存储数据会发生变化"
            && left.0[0] < 640
            && (425..=485).contains(&right.0[1])
            && left.0[1].abs_diff(right.0[1]) <= 12)
            .then_some(right)
    });
    let settlement_skip_validation_confirm = cancel.zip(confirm).and_then(|(left, right)| {
        let body = normalized_body
            .strip_suffix("下次登录前不再显示")
            .unwrap_or(&normalized_body);
        (!crystal
            && body == "还有可获得的额外战利品是否确定不使用战利品验证卡继续进行游戏"
            && left.0[0] < 640
            && (425..=485).contains(&right.0[1])
            && left.0[1].abs_diff(right.0[1]) <= 12)
            .then_some(right)
    });
    let free_shop_refresh = cancel.zip(confirm).and_then(|(left, right)| {
        (!crystal
            && !risky
            && matches!(
                normalized_body.as_str(),
                "是否要刷新商品" | "是否要更新商品"
            )
            && left.0[0] < 640
            && left.0[1].abs_diff(right.0[1]) <= 12)
            .then_some(right)
    });
    DialogText {
        crystal: crystal.then(|| {
            cancel
                .filter(|point| point.0[0] < 640)
                .map_or(CrystalSpend::ConfirmOnly, CrystalSpend::Cancel)
        }),
        cancel,
        confirm,
        ocr_non_crystal_verified,
        meaning,
        body_fingerprint,
        mentions_premium_currency,
        credit_refresh: !crystal
            && !mentions_premium_currency
            && body.contains("信用点")
            && (body.contains("更新商品") || body.contains("刷新")),
        free_shop_refresh,
        free_card_skip_confirm,
        free_equipment_refine_confirm,
        memory_skip_confirm,
        reward_memory_limit_confirm,
        settlement_skip_validation_confirm,
    }
}

fn memory_limit_points(text: &str) -> bool {
    text.to_ascii_lowercase()
        .strip_suffix("pt")
        .and_then(|ratio| ratio.split_once('/'))
        .is_some_and(|(points, limit)| {
            points.parse::<u16>().is_ok() && limit.parse::<u16>().is_ok()
        })
}

fn in_dialog_body(line: &OcrLine) -> bool {
    line.rect.is_some_and(|[left, top, right, bottom]| {
        left >= 0.0
            && right <= f64::from(DIALOG.w)
            && right > left
            && top >= 70.0
            && bottom <= 274.0
            && bottom > top
    })
}

fn is_dice_charge_text(text: &str) -> bool {
    ["时之发条充能", "時之發條充能"].into_iter().any(|phrase| {
        text.match_indices(phrase).any(|(start, _)| {
            text[start + phrase.len()..]
                .chars()
                .next()
                .is_none_or(|next| !('\u{3400}'..='\u{9fff}').contains(&next))
        })
    }) || [
        "沙漏不足",
        "沙漏不够",
        "沙漏不夠",
        "沙漏耗尽",
        "沙漏耗盡",
        "沙漏已耗尽",
        "沙漏已耗盡",
        "沙漏用完",
        "沙漏已用完",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

fn has_premium_currency(text: &str) -> bool {
    let text = text.replace("水晶球", "");
    ["水晶", "晶石", "晶钻", "晶鑽"]
        .iter()
        .any(|word| text.contains(word))
}

fn has_unverified_cost(text: &str) -> bool {
    const RISK_WORDS: &[&str] = &[
        "沙漏",
        "信用点",
        "金币",
        "验证卡",
        "货币",
        "付费",
        "收费",
        "费用",
        "消耗",
        "消费",
        "花费",
        "支付",
        "扣除",
        "扣减",
        "购买",
        "兑换",
        "充值",
        "补充",
        "不足",
        "不够",
        "删除",
        "移除",
        "重掷",
        "替换",
        "神之介入",
    ];
    RISK_WORDS.iter().any(|word| text.contains(word)) || text.to_ascii_lowercase().contains("pt")
}

fn footer_point(line: &OcrLine) -> Option<LogicalPoint> {
    let [left, top, right, bottom] = line.rect?;
    let x = f64::from(DIALOG.x) + (left + right) / 2.0;
    let y = f64::from(DIALOG.y) + (top + bottom) / 2.0;
    // The label must fit inside the dialog footer.
    ((14.0..=156.0).contains(&(right - left))
        && (10.0..=55.0).contains(&(bottom - top))
        && (345.0..=940.0).contains(&x)
        && (408.0..=602.0).contains(&y)
        && left >= 0.0
        && top >= 0.0
        && right <= f64::from(DIALOG.w)
        && bottom <= f64::from(DIALOG.h))
    .then(|| LogicalPoint::new(x.round() as u16, y.round() as u16))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FRAME_BYTES, OcrSite, RgbaFrame, Rotation, StubOcr};

    fn line(text: &str, rect: Option<[f64; 4]>) -> OcrLine {
        OcrLine {
            text: text.into(),
            rect,
        }
    }

    #[test]
    fn refine_confirmation_requires_exact_body_and_aligned_footer() {
        let lines = [
            line("确定要提炼该装备吗?", Some([262., 138., 481., 164.])),
            line("提炼时将换算成信用点。", Some([245., 166., 485., 193.])),
            line("取消", Some([147., 292., 204., 326.])),
            line("以信用点接收", Some([433., 294., 576., 324.])),
        ];
        let text = classify(&lines);
        assert_eq!(
            text.free_equipment_refine_confirm,
            Some(LogicalPoint::new(775, 455))
        );
        assert!(!text.ocr_non_crystal_verified);
        for altered in [
            line("提炼需要消耗信用点。", lines[1].rect),
            line("提炼需要消耗水晶。", lines[1].rect),
            line("提炼时将换算成信用点。", None),
        ] {
            let mut example = lines.clone();
            example[1] = altered;
            assert_eq!(classify(&example).free_equipment_refine_confirm, None);
        }
        assert_eq!(classify(&lines[..3]).free_equipment_refine_confirm, None);
        let mut misplaced = lines;
        misplaced[3].rect = Some([433., 318., 576., 348.]);
        assert_eq!(classify(&misplaced).free_equipment_refine_confirm, None);
    }

    #[test]
    fn only_the_exact_free_memory_limit_warning_is_a_copy_confirmation() {
        let lines = [
            line(
                "选择奖励时，模糊记忆将超出。",
                Some([213., 126., 526., 147.]),
            ),
            line(
                "模糊记忆超出时，部分存储数据会发生变化。",
                Some([143., 153., 580., 179.]),
            ),
            line("模糊的记忆", Some([202., 220., 290., 242.])),
            line("100 / 140pt", Some([347., 220., 448., 242.])),
            line("160 / 140PT", Some([498., 220., 606., 242.])),
            line("取消", Some([153., 295., 197., 322.])),
            line("确认", Some([559., 294., 607., 324.])),
        ];
        let confirm = |lines: &[OcrLine]| classify(lines).reward_memory_limit_confirm;
        assert_eq!(confirm(&lines), Some(LogicalPoint::new(853, 455)));
        let mut paid = lines.clone();
        paid[3].text = "花费100水晶".into();
        assert_eq!(classify(&paid).crystal, None);
        assert_eq!(confirm(&paid), None);
        paid[3].text = "花费100PT".into();
        assert_eq!(confirm(&paid), None);
        paid[1].text = "请确认是否替换法典".into();
        assert_eq!(confirm(&paid), None);
    }

    #[test]
    fn only_the_exact_settlement_no_card_prompt_can_skip_validation() {
        let lines = [
            line("还有可获得的额外战利品。", Some([235., 120., 506., 152.])),
            line(
                "是否确定不使用战利品验证卡，继续进行游戏？",
                Some([123., 149., 602., 178.]),
            ),
            line("下次登录前不再显示", Some([305., 218., 496., 250.])),
            line("取消", Some([148., 292., 203., 326.])),
            line("确认", Some([555., 293., 610., 327.])),
        ];
        let skip = |lines: &[OcrLine]| classify(lines).settlement_skip_validation_confirm;
        assert_eq!(skip(&lines), Some(LogicalPoint::new(853, 456)));
        assert_eq!(skip(&lines[..4]), None);
        for altered in [
            "是否确定使用战利品验证卡，继续进行游戏？",
            "是否确定不使用战利品验证卡，但支付水晶继续进行游戏？",
            "战利品验证卡不足，是否购买？",
        ] {
            let mut wrong = lines.clone();
            wrong[1].text = altered.into();
            assert_eq!(skip(&wrong), None);
        }
    }

    #[test]
    fn recognizes_dice_charge_and_only_uses_unique_left_cancel_label() {
        let footer = line("取 消", Some([150., 362., 182., 388.]));
        let frame = RgbaFrame::new(vec![0; FRAME_BYTES]).unwrap();
        let lines = read(
            frame.view(Rotation::Normal, None),
            &StubOcr(
                [(
                    OcrSite::CrystalDialog,
                    OcrResult::Text(vec![
                        line(
                            "消耗20个水晶，为时之发条充能5",
                            Some([239., 212., 505., 234.]),
                        ),
                        footer.clone(),
                        line("确定", Some([550., 362., 582., 388.])),
                    ]),
                )]
                .into(),
            ),
        )
        .unwrap();
        let result = classify(&lines);
        assert_eq!(
            result.crystal,
            Some(CrystalSpend::Cancel(LogicalPoint::new(436, 521)))
        );
        assert!(!result.credit_refresh);
        for footer in [
            vec![line("确认", Some([150., 362., 182., 388.]))],
            vec![line("取消", Some([550., 362., 582., 388.]))],
            vec![line("取消", Some([150., 42., 182., 68.]))],
            vec![footer.clone(), footer],
            vec![line("取消", None)],
        ] {
            let lines: Vec<_> = [line("时间沙漏不足，是否补充", None)]
                .into_iter()
                .chain(footer)
                .collect();
            assert_eq!(classify(&lines).crystal, Some(CrystalSpend::ConfirmOnly));
        }
    }

    #[test]
    fn generic_cost_words_and_underlying_page_text_cannot_set_the_dice_guard() {
        for body in [
            "是否消耗 50 水晶购买体力",
            "当前晶石不足，请补充",
            "沙漏商店购买奖励",
            "是否购买时之发条充能材料？",
        ] {
            assert_eq!(classify(&[line(body, None)]).crystal, None, "{body}");
        }
        let lines = [
            line("购买时之发条充能材料", Some([545., 26., 722., 58.])),
            line("是否要更新商品？", Some([210., 140., 540., 168.])),
            line("取消", Some([150., 296., 200., 323.])),
            line("确认", Some([558., 296., 606., 323.])),
        ];
        let dialog = classify(&lines);
        assert_eq!(dialog.crystal, None);
        assert_eq!(dialog.free_shop_refresh, Some(LogicalPoint::new(852, 456)));
    }

    #[test]
    fn explicit_winder_charge_without_a_dice_page_or_currency_label_is_guarded() {
        for body in ["时之发条充能", "時之發條充能", "時間沙漏已耗盡，是否補充"]
        {
            assert_eq!(
                classify(&[line(body, None)]).crystal,
                Some(CrystalSpend::ConfirmOnly),
                "{body}"
            );
        }
    }

    #[test]
    fn only_the_free_skip_text_with_both_footer_buttons_can_confirm() {
        let mut lines = vec![
            line("跳过后将无法获得奖励。", None),
            line("确定要跳过吗？", None),
            line("取消", Some([150., 296., 200., 323.])),
            line("确认", Some([558., 296., 606., 323.])),
        ];
        assert_eq!(
            classify(&lines).free_card_skip_confirm,
            Some(LogicalPoint::new(852, 456))
        );
        lines.push(line("需要消耗 50 水晶", None));
        assert_eq!(classify(&lines).free_card_skip_confirm, None);
        lines.pop();
        lines.push(line("确认", Some([565., 296., 611., 323.])));
        assert_eq!(classify(&lines).free_card_skip_confirm, None);
        lines.truncate(4);
        lines[1] = line("确定要更新商品吗？", None);
        assert_eq!(classify(&lines).free_card_skip_confirm, None);
    }

    #[test]
    fn ordinary_confirmation_requires_located_body_text_and_no_unverified_cost() {
        let left = line("取消", Some([150., 296., 200., 323.]));
        let right = line("确 认", Some([558., 296., 606., 323.]));
        let in_body = |text| line(text, Some([210., 140., 540., 168.]));
        let assess = |extra: &[OcrLine]| {
            let lines: Vec<_> = [left.clone(), right.clone()]
                .into_iter()
                .chain(extra.iter().cloned())
                .collect();
            classify(&lines)
        };
        let free = assess(&[
            line("移除卡牌", Some([611., 26., 714., 58.])),
            in_body("是否要更新商品？"),
        ]);
        assert!(free.ocr_non_crystal_verified);
        assert_eq!(free.confirm, Some(LogicalPoint::new(852, 456)));
        for body in [
            "是否要消耗信用点更新商品？",
            "还需扣除 100 信用点",
            "再次观测需要 170 PT",
            "要购买这件装备吗？",
            "要移除选中的卡牌吗？",
            "水晶不足，是否补充？",
            "沙漏余额不足，是否购买？",
        ] {
            assert!(!assess(&[in_body(body)]).ocr_non_crystal_verified, "{body}");
        }
        for text in [
            Vec::new(),
            vec![in_body("不再显示")],
            vec![line("是否要更新商品？", None)],
            vec![line("是否继续挑战？", Some([90., 335., 220., 359.]))],
            vec![in_body("是否继续？"), line("扣除20", None)],
        ] {
            assert!(!assess(&text).ocr_non_crystal_verified);
        }
    }

    #[test]
    fn verified_free_reward_skip_confirms_across_source_pages() {
        use sugar_core::{
            ActionTag, DeliveryReport, EngineConfig, EngineEvent, EngineStep, EventQuotas,
            FrameSnapshot, GoalActor, GoalConfig, GoalLedger, GoalSection, InputCommand, PageId,
            round::{Round, RoundConfig, RoundObservation},
        };
        let lines = [
            line("跳过后将无法获得奖励。", Some([247., 140., 490., 164.])),
            line("确定要跳过吗？", Some([294., 169., 443., 194.])),
            line("取消", Some([150., 296., 200., 323.])),
            line("确认", Some([558., 296., 606., 323.])),
        ];
        let free = classify(&lines);
        assert!(free.ocr_non_crystal_verified);
        for source in [
            PageId::EquipmentRecipient,
            PageId::EquipmentOffer,
            PageId::CardOffer,
            PageId::FlashList,
            PageId::CopyList,
            PageId::CardRecipient,
            PageId::MemoryOffer,
            PageId::MaskOffer,
            PageId::Safety,
            PageId::Escape,
        ] {
            let mut round = Round::new(
                EngineConfig::default(),
                RoundConfig::default(),
                GoalLedger::new(GoalConfig {
                    actor: GoalActor::Top,
                    section: GoalSection::FullFlow,
                    opening_chapter: false,
                    linked_s3: false,
                    quotas: EventQuotas::default(),
                    targets: Vec::new(),
                }),
                0,
            );
            let mut view = RoundObservation::default();
            round.on_frame(100, FrameSnapshot::known(1, source), &view);
            if let EngineStep::Act(intent) = round
                .on_frame(250, FrameSnapshot::known(2, source), &view)
                .engine
            {
                round.control(
                    251,
                    EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                );
            }
            view.common.modal.safe_cancel = free.cancel;
            view.common.modal.ocr_confirm = free.confirm;
            view.common.modal.ocr_non_crystal_verified = free.ocr_non_crystal_verified;
            round.on_frame(1_000, FrameSnapshot::known(3, PageId::Confirmation), &view);
            let step = round.on_frame(1_250, FrameSnapshot::known(4, PageId::Confirmation), &view);
            let EngineStep::Act(intent) = step.engine else {
                panic!("{source:?}: {:?}", step.engine);
            };
            assert_eq!(intent.action, ActionTag::DismissModal, "{source:?}");
            assert_eq!(
                intent.input,
                InputCommand::Tap(LogicalPoint::new(852, 456)),
                "{source:?}",
            );
            assert_eq!(intent.transaction, None);
        }
    }

    #[test]
    fn modal_source_and_body_distinguish_removal_skip_new_free_prompt_and_paid_prompt() {
        use sugar_core::{
            ActionTag, DeliveryReport, EngineConfig, EngineEvent, EngineStep, EventQuotas,
            FrameSnapshot, GoalActor, GoalConfig, GoalLedger, GoalSection, InputCommand, PageId,
            reward_cards::{RemovalRequest, RemovalSource},
            reward_flow::RemovalModal,
            round::{Round, RoundConfig, RoundObservation},
        };

        for (source, body, expected) in [
            (PageId::CardOffer, "确定放弃这次挑选并继续探索吗？", 852),
            (PageId::Conversion, "确定放弃这次转换并继续探索吗？", 852),
            (PageId::CardOffer, "确定要跳过移除卡牌吗？", 445),
            (PageId::CardOffer, "确定消耗100信用点更新商品吗？", 445),
            (PageId::Removal, "确定要跳过移除卡牌吗？", 843),
        ] {
            let mut round = Round::new(
                EngineConfig::default(),
                RoundConfig::default(),
                GoalLedger::new(GoalConfig {
                    actor: GoalActor::Top,
                    section: GoalSection::FullFlow,
                    opening_chapter: false,
                    linked_s3: false,
                    quotas: EventQuotas::default(),
                    targets: Vec::new(),
                }),
                0,
            );
            let mut view = RoundObservation::default();
            view.cards.removal_request = Some(RemovalRequest {
                source: RemovalSource::Page,
                required: Some(2),
            });
            view.cards.skip_ready = Some(true);
            round.config.cards.enabled = source == PageId::Removal;
            let action = (0..=5_000)
                .step_by(250)
                .enumerate()
                .find_map(|(index, time)| {
                    let sequence = index as u64 + 1;
                    let step = round.on_frame(time, FrameSnapshot::known(sequence, source), &view);
                    if let EngineStep::Act(intent) = step.engine {
                        round.control(
                            time + 1,
                            EngineEvent::Delivery(intent.attempt, DeliveryReport::Sent),
                        );
                        Some((time, sequence, intent.action))
                    } else {
                        None
                    }
                })
                .expect("origin must actually dispatch a skip");
            assert_eq!(
                action.2,
                if source == PageId::Removal {
                    ActionTag::RemovalSafeSkip
                } else {
                    ActionTag::SkipReward
                },
            );

            let text = classify(&[
                line(body, Some([220., 140., 540., 164.])),
                line("取消", Some([150., 296., 200., 323.])),
                line("确认", Some([558., 296., 606., 323.])),
                line("移除卡牌", Some([80., 360., 225., 390.])),
            ]);
            assert!(text.free_card_skip_confirm.is_none());
            view = RoundObservation::default();
            // Deliberately feed the same old glyph hit for both visually similar prompts.
            view.cards.readback.removal_modal = Some(RemovalModal::Skip);
            view.common.modal.hide_checked = Some(false);
            view.common.modal.safe_cancel = text.cancel;
            view.common.modal.ocr_confirm = text.confirm;
            view.common.modal.ocr_meaning = text.meaning;
            view.common.modal.ocr_non_crystal_verified = text.ocr_non_crystal_verified;
            round.on_frame(
                action.0 + 950,
                FrameSnapshot::known(action.1 + 1, PageId::Confirmation),
                &view,
            );
            let step = round.on_frame(
                action.0 + 1_200,
                FrameSnapshot::known(action.1 + 2, PageId::Confirmation),
                &view,
            );
            let EngineStep::Act(intent) = step.engine else {
                panic!("{source:?} {body}: {:?}", step.engine);
            };
            assert_eq!(intent.action, ActionTag::DismissModal, "{source:?} {body}");
            assert!(
                matches!(intent.input, InputCommand::Tap(point) if point.0[0] == expected),
                "{source:?} {body}: {:?}",
                intent.input
            );
            assert!(intent.transaction.is_none(), "{body}");
        }
    }

    #[test]
    fn localized_shop_and_item_labels_do_not_become_premium_prompts() {
        let shop = classify(&[line("消耗 100 信用点刷新商店", None)]);
        assert!(shop.credit_refresh);
        assert_eq!(shop.crystal, None);
        assert_eq!(classify(&[line("购买迷雾水晶球", None)]).crystal, None);
        assert!(classify(&[line("确定要消耗信用点更新商品吗？", None)]).credit_refresh);
        for body in [
            "是否要更新商品？",
            "刷新商店",
            "信用点不足",
            "消耗水晶兑换信用点并刷新商店",
        ] {
            assert!(!classify(&[line(body, None)]).credit_refresh, "{body}");
        }
    }
}
