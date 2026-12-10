use crate::{OcrLine, OcrProbe, OcrProvider, OcrResult, Pixels, Rect};
use sugar_core::{CrystalSpend, LogicalPoint};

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
    pub credit_refresh: bool,
    pub free_shop_refresh: Option<LogicalPoint>,
    pub free_card_skip_confirm: Option<LogicalPoint>,
    pub free_equipment_refine_confirm: Option<LogicalPoint>,
    pub memory_skip_confirm: Option<LogicalPoint>,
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
    let currency = body.replace("水晶球", "");
    let crystal = ["水晶", "晶石", "晶钻"]
        .iter()
        .any(|word| currency.contains(word))
        && [
            "消耗", "花费", "支付", "扣除", "使用", "不足", "不够", "兑换", "购买", "补充",
        ]
        .iter()
        .any(|word| currency.contains(word))
        || body.contains("沙漏")
            && ["不足", "不够", "补充", "购买"]
                .iter()
                .any(|word| body.contains(word));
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
    let risky = has_unverified_cost(&dialog_body)
        || lines
            .iter()
            .zip(&texts)
            .any(|(line, text)| line.rect.is_none() && has_unverified_cost(text));
    let ocr_non_crystal_verified = !crystal
        && !risky
        && dialog_body
            .replace("不再显示", "")
            .replace("不再提示", "")
            .chars()
            .filter(|ch| ('\u{3400}'..='\u{9fff}').contains(ch))
            .take(4)
            .count()
            == 4;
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
        crystal: crystal.then(|| cancel.map_or(CrystalSpend::ConfirmOnly, CrystalSpend::Cancel)),
        cancel,
        confirm,
        ocr_non_crystal_verified,
        credit_refresh: !crystal
            && body.contains("信用点")
            && (body.contains("更新商品") || body.contains("刷新")),
        free_shop_refresh,
        free_card_skip_confirm,
        free_equipment_refine_confirm,
        memory_skip_confirm,
        settlement_skip_validation_confirm,
    }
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

fn has_unverified_cost(text: &str) -> bool {
    const RISK_WORDS: &[&str] = &[
        "水晶",
        "晶石",
        "晶钻",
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
    let text = text.replace("水晶球", "");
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
    fn recognizes_crystal_terms_and_only_uses_unique_verified_cancel_label() {
        let footer = line("取 消", Some([150., 362., 182., 388.]));
        let frame = RgbaFrame::new(vec![0; FRAME_BYTES]).unwrap();
        let lines = read(
            frame.view(Rotation::Normal, None),
            &StubOcr(
                [(
                    OcrSite::CrystalDialog,
                    OcrResult::Text(vec![
                        line("是否消耗 50 水晶购买体力", None),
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
