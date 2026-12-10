use std::{collections::BTreeSet, sync::LazyLock};

use regex::{Regex, RegexSet};
use sugar_assets::{Asset, Assets};
use sugar_core::{GoalKind, GoalName, PageId, round::RoundObservation};

use crate::{
    Config, OcrLine, OcrProbe, OcrProvider, OcrResult, Pixels, Rect,
    m3_evidence::RoundVisionContext,
    mask_ocr_patterns::PATTERNS,
    power_evidence::{latest_mask_receipt, mark_slots},
    reward_equipment_evidence::equipment_refresh,
};

const RECEIPT: Rect = Rect {
    x: 520,
    y: 370,
    w: 252,
    h: 200,
};
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("fixed tags"));
static NUMBERS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([0-9])[（(][0-9]+[）)]").expect("fixed display numbers"));
static MARKS: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new(PATTERNS.iter().map(|(_, pattern)| pattern.as_str()))
        .expect("pinned mask fragments")
});

pub(crate) fn supplement(
    assets: &Assets,
    pixels: Pixels<'_>,
    config: &Config,
    context: &RoundVisionContext<'_>,
    page: PageId,
    subtype: Option<u16>,
    out: &mut RoundObservation,
) {
    let Some(provider) = context.ocr.filter(|provider| provider.available()) else {
        return;
    };
    let locale = config.locale.as_deref().unwrap_or("zh-CN");
    let item_titles = locale != "zh-TW" && provider.supports(crate::OcrSite::ItemTitle);
    match page {
        PageId::EquipmentOffer | PageId::EquipmentRecipient
            if context.config.equipment.octopus_retry
                && (page == PageId::EquipmentOffer || subtype != Some(1))
                && out.equipment.refresh
                    == sugar_core::reward_equipment::FreeEquipmentRefresh::Unread =>
        {
            out.equipment.refresh = equipment_refresh(pixels, Some(provider));
        }
        PageId::MemoryOffer | PageId::MemoryReplacement
            if !item_titles
                && context.config.power.memory_enabled
                && out.power.cards_ready == Some(true) =>
        {
            for (index, candidate) in out.power.candidates.iter_mut().enumerate() {
                let index = index as u8;
                if candidate.title.is_none() {
                    candidate.title = memory_title(assets, locale, pixels, provider, page, index);
                }
                if page == PageId::MemoryOffer
                    && candidate.refresh_available == Some(false)
                    && !candidate.refresh_exhausted
                {
                    candidate.refresh_exhausted = matches!(
                        (OcrProbe::MemoryRefreshCount { index }).read(pixels, provider),
                        Some(OcrResult::Number(0))
                    );
                }
            }
        }
        PageId::CardRecipient
            if !item_titles
                && subtype.unwrap_or(0) == 0
                && context.config.power.memory_enabled
                && context.goals.wants(GoalKind::Memory, None)
                && out.recipient.memory_title.is_none() =>
        {
            out.recipient.memory_title = memory_title(assets, locale, pixels, provider, page, 0);
        }
        PageId::MaskEngraving if !item_titles && context.config.power.mask_mark_enabled => {
            if out
                .power
                .mask
                .mark_name
                .as_ref()
                .is_some_and(|name| PATTERNS.iter().any(|(known, _)| *known == name.as_str()))
            {
                out.power.mask.mark_receipt_supported = [true; 2];
            }
        }
        PageId::Notice if !item_titles && context.config.power.mask_mark_enabled => {
            if out.power.mask.mark_receipts.iter().any(Option::is_none)
                && let Some(slots) = mark_slots(pixels, true)
                && let Some(OcrResult::Text(lines)) =
                    OcrProbe::MaskEngravingReceipt(RECEIPT).read(pixels, provider)
                && let Some(known_name) = mask_name(lines)
            {
                for (slot, latest) in out
                    .power
                    .mask
                    .mark_receipts
                    .iter_mut()
                    .zip(latest_mask_receipt(slots, |_| Some(known_name)))
                {
                    if slot.is_none() {
                        *slot = latest;
                    }
                }
            }
        }
        _ => {}
    }
}

fn engraving_text(text: &str) -> String {
    TAGS.replace_all(text, "")
        .chars()
        .filter(|&ch| {
            !ch.is_whitespace()
                && !matches!(ch, '\u{200b}'..='\u{200f}')
                && !"，。；：、（）(),;:$".contains(ch)
        })
        .map(|ch| if ch == '％' { '%' } else { ch })
        .collect()
}

fn within(line: &OcrLine, width: f64, height: f64) -> Option<[f64; 4]> {
    let [x, y, right, bottom] = line.rect?;
    (x >= 0.0 && y >= 0.0 && x < right && y < bottom && right <= width && bottom <= height)
        .then_some([x, y, right, bottom])
}

fn memory_title(
    assets: &Assets,
    locale: &str,
    pixels: Pixels<'_>,
    provider: &dyn OcrProvider,
    page: PageId,
    index: u8,
) -> Option<GoalName> {
    let probe = OcrProbe::MemoryTitle {
        page: page.raw(),
        index,
    };
    let OcrResult::Text(lines) = probe.read(pixels, provider)? else {
        return None;
    };
    let words: BTreeSet<_> = lines
        .iter()
        .filter(|line| within(line, 185.0, 29.0).is_some())
        .map(|line| engraving_text(&line.text))
        .collect();
    let labels = match assets.entries.get("target_names_tw.json") {
        Some(Asset::TargetNames(labels)) if locale == "zh-TW" => Some(labels),
        _ => None,
    };
    let mut names = [
        "丧失",
        "强制",
        "压抑",
        "王国",
        "金色",
        "渴望",
        "女子",
        "贪婪",
        "万花筒",
        "埋怨",
        "约定",
    ]
    .into_iter()
    .filter(|name| {
        let key = format!("记忆：{name}");
        let title = labels.map_or(Some(key.as_str()), |labels| {
            labels.get(&key).map(String::as_str)
        });
        title.is_some_and(|title| words.contains(&engraving_text(title)))
    });
    let name = names.next()?;
    names.next().is_none().then(|| name.into())
}

fn mask_name(lines: Vec<OcrLine>) -> Option<GoalName> {
    let mut rows = lines
        .iter()
        .filter_map(|line| Some((within(line, 252.0, 200.0)?, &line.text)))
        .collect::<Vec<_>>();
    if !rows.iter().any(|(point, text)| {
        point[3] >= 182.0 && text.chars().filter(|c| c.is_alphanumeric()).count() >= 2
    }) {
        return None;
    }
    rows.sort_by(|(a, _), (b, _)| a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0])));
    let mut text = String::new();
    let mut offset = 0;
    while offset < rows.len() {
        let y = rows[offset].0[1];
        let length = rows[offset..]
            .iter()
            .take_while(|row| row.0[1] - y <= 5.0)
            .count();
        let group = &mut rows[offset..offset + length];
        group.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        text.extend(group.iter().map(|(_, text)| text.as_str()));
        offset += length;
    }
    let traditional = "層傷總張啟動護獲賦敵標記隨機擊費減數丟棄過遲續態處選擇並將為於應變發";
    let simplified = "层伤总张启动护获赋敌标记随机击费减数丢弃过迟续态处选择并将为于应变发";
    let mapped = text
        .chars()
        .map(|ch| {
            traditional
                .chars()
                .zip(simplified.chars())
                .find_map(|(a, b)| (ch == a).then_some(b))
                .unwrap_or(ch)
        })
        .collect::<String>();
    let text = engraving_text(&NUMBERS.replace_all(&mapped, "$1"));
    let matches = MARKS.matches(text.trim_matches(|c| "○●◇◆◉◈✦".contains(c)));
    let mut matches = matches.into_iter();
    let index = matches.next()?;
    matches
        .next()
        .is_none()
        .then(|| PATTERNS[index].0.as_str().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires local mask receipt patterns"]
    fn mask_receipt_requires_the_newest_visible_effect_and_accepts_traditional_text() {
        let top = OcrLine {
            text: "獲得光之祝福1".into(),
            rect: Some([8.0, 100.0, 105.0, 122.0]),
        };
        let bottom = OcrLine {
            text: "自身攻擊卡牌傷害30％".into(),
            rect: Some([8.0, 169.0, 200.0, 190.0]),
        };
        assert_eq!(mask_name(vec![top.clone()]), None);
        assert_eq!(mask_name(vec![bottom, top]).unwrap().as_str(), "自身增伤");
    }
}
