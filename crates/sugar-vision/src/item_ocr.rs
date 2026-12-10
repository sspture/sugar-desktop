//! Local OCR only supplies names. The caller owns page, slot and receipt structure.
use crate::{OcrLine, OcrProbe, OcrProvider, OcrResult, OcrSite, Pixels, Rect, entry_ocr};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};
use sugar_assets::{Asset, Assets};
use sugar_core::{GearSlot, GoalName, power_handlers::MarkFamily};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TextAsset {
    cards: Vec<String>,
    simplified_chars: BTreeMap<char, char>,
    gear_effects: Vec<(String, String)>,
    mask_bodies: Vec<(String, String)>,
    mask_marks: Vec<(String, String, String)>,
}
static TEXT: LazyLock<TextAsset> = LazyLock::new(|| {
    serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/item-ocr-text.json"
    )))
    .expect("checked O3 text catalog")
});
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("fixed markup"));
static DISPLAY_STACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([0-9]+)\([0-9]+\)(层)|([光暗]之刻印)\([0-9]+\)")
        .expect("fixed mark preview stack")
});
static RECEIPT_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:赋予(?:消耗[0-9]*|保留|迅捷)|费用增加[0-9]+))+")
        .expect("fixed mask receipt prefixes")
});
static PARAMETERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{cal\}[^\n]+?\{/\}|#[a-z0-9_]+#").expect("fixed numeric templates")
});

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct GearName {
    pub name: GoalName,
    pub slot: GearSlot,
}

#[derive(Default)]
pub(crate) struct ItemCatalog {
    card: BTreeMap<String, BTreeSet<GoalName>>,
    desire: BTreeMap<String, BTreeSet<GoalName>>,
    gear: BTreeMap<String, BTreeSet<GearName>>,
    memory: BTreeMap<String, BTreeSet<GoalName>>,
    gear_effect: BTreeMap<String, BTreeSet<String>>,
    mask_body: Vec<(Regex, GoalName)>,
    mask_marks: Vec<(MarkFamily, GoalName, String)>,
}

fn register<T: Ord>(rows: &mut BTreeMap<String, BTreeSet<T>>, visible: &str, value: T) {
    let visible = normalize(visible);
    if !visible.is_empty() && visible != "■" {
        rows.entry(visible).or_default().insert(value);
    }
}

impl ItemCatalog {
    pub(crate) fn new(assets: &Assets) -> Self {
        let mut result = Self::default();
        for name in TEXT.cards.iter().map(String::as_str) {
            register(&mut result.card, name, name.into());
        }
        if let Some(Asset::Reference(reference)) = assets.entries.get("reference.json")
            && let Some(cards) = reference.data["卡厄思中立卡名"].as_array()
        {
            for name in cards.iter().filter_map(Value::as_str) {
                register(&mut result.card, name, name.into());
            }
        }
        for row in assets
            .models()
            .groups
            .iter()
            .filter(|row| row["predicate"] == "判据_卡牌")
        {
            for model in row["models"].as_array().into_iter().flatten() {
                if let Some(name) = model["label"].as_str() {
                    register(&mut result.card, name, name.into());
                }
            }
        }
        if let Some(Asset::Events(catalog)) = assets.entries.get("event_catalog.json") {
            for option in catalog
                .events
                .iter()
                .filter_map(|row| row["options"].as_array())
                .flatten()
            {
                for outcome in option["outcomes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if let Some(name) = outcome
                        .strip_prefix("执行：获得指定卡牌：")
                        .and_then(|v| v.split_once('；'))
                        .map(|(name, _)| name)
                    {
                        register(&mut result.card, name, name.into());
                    }
                }
            }
        }
        if let Some(Asset::Desire(data)) = assets.entries.get("desire_data.json") {
            for name in data
                .card_names
                .iter()
                .filter(|row| cn(row))
                .filter_map(|row| row["name"].as_str())
            {
                register(&mut result.desire, name, name.into());
            }
        }
        if let Some(Asset::Objects(objects)) = assets.entries.get("object_data.json") {
            let canonical = |name: &str| {
                objects
                    .aliases
                    .get(name)
                    .and_then(Value::as_str)
                    .map_or_else(|| name.to_owned(), str::to_owned)
            };
            for row in objects.equipment.iter().filter(|row| cn(row)) {
                if let Some((name, slot)) = row["name"]
                    .as_str()
                    .zip(row["slot"].as_str().and_then(gear_slot))
                {
                    register(
                        &mut result.gear,
                        name,
                        GearName {
                            name: canonical(name).into(),
                            slot,
                        },
                    );
                }
            }
            if let Some(Asset::Controls(rows)) = assets.entries.get("controls.json") {
                for category in rows {
                    let Some(slot) = category.name.chars().last().and_then(|last| match last {
                        '器' if category.name.ends_with("武器") => Some(GearSlot::Weapon),
                        '具' if category.name.ends_with("防具") => Some(GearSlot::Armor),
                        '品' if category.name.ends_with("饰品") => Some(GearSlot::Accessory),
                        _ => None,
                    }) else {
                        continue;
                    };
                    if let Some(items) = category
                        .equipment
                        .as_ref()
                        .and_then(|data| data["items"].as_array())
                    {
                        for row in items {
                            if let Some((visible, key)) =
                                row["name"].as_str().zip(row["id"].as_str())
                            {
                                register(
                                    &mut result.gear,
                                    visible,
                                    GearName {
                                        name: canonical(key).into(),
                                        slot,
                                    },
                                );
                            }
                        }
                    }
                }
            }
            for (visible, key) in &objects.aliases {
                if let Some(key) = key.as_str()
                    && let Some(canonical) = one(&result.gear, &normalize(key)).cloned()
                {
                    register(&mut result.gear, visible, canonical);
                }
            }
            for name in objects
                .memories
                .iter()
                .filter_map(|row| row["name"].as_str())
            {
                register(&mut result.memory, &format!("记忆:{name}"), name.into());
            }
        }
        for (id, text) in &TEXT.gear_effects {
            result
                .gear_effect
                .entry(prose(text))
                .or_default()
                .insert(id.clone());
        }
        for (name, text) in &TEXT.mask_bodies {
            let text = TAGS
                .replace_all(text, "")
                .replace("若本回合自身主动生成过卡牌", "若本回合生成过卡牌")
                .replace("{cal}10*#cs_ev_0_0#{/}", "#result_visible_cap#");
            let mut pattern = String::from("^");
            let mut end = 0;
            for parameter in PARAMETERS.find_iter(&text) {
                pattern.push_str(&regex::escape(&prose(&text[end..parameter.start()])));
                pattern.push_str(match parameter.as_str() {
                    "#result_damage_0#" | "#result_coeff_ev_0#" => "[0-9]{1,4}%",
                    digits if digits.starts_with("#n_") => "[0-9]{0,2}",
                    _ => "[0-9]{1,4}",
                });
                end = parameter.end();
            }
            pattern.push_str(&regex::escape(&prose(&text[end..])));
            pattern.push('$');
            result.mask_body.push((
                Regex::new(&pattern).expect("escaped effect template"),
                name.as_str().into(),
            ));
            let variant = match name.as_str() {
                "堆墓增伤" => Some(pattern.replace("己方攻击卡牌", "攻击卡牌")),
                "弹药持续增伤" => Some(pattern.replace("己方弹药卡牌", "弹药卡牌")),
                _ => None,
            };
            if let Some(variant) = variant {
                result.mask_body.push((
                    Regex::new(&variant).expect("escaped effect template variant"),
                    name.as_str().into(),
                ));
            }
        }
        result.mask_marks = mask_mark_catalog();
        result
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ItemReader<'a> {
    catalog: &'a ItemCatalog,
    provider: &'a dyn OcrProvider,
}

impl<'a> ItemReader<'a> {
    pub(crate) fn new(
        catalog: &'a ItemCatalog,
        provider: Option<&'a dyn OcrProvider>,
        locale: Option<&str>,
    ) -> Option<Self> {
        (locale != Some("zh-TW")).then_some(())?;
        let provider = entry_ocr::for_site(provider, OcrSite::ItemTitle)?;
        Some(Self { catalog, provider })
    }

    pub(crate) fn card(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        one(&self.catalog.card, &title(pixels, self.provider, area)?).cloned()
    }

    pub(crate) fn equipment_refine_button(self, pixels: Pixels<'_>) -> bool {
        let area = Rect {
            x: 779,
            y: 650,
            w: 56,
            h: 40,
        };
        entry_ocr::lines(pixels, self.provider, OcrSite::EquipmentRefineButton, area)
            .is_some_and(|lines| matches!(lines.as_slice(), [line] if line.text.trim() == "提炼"))
    }

    pub(crate) fn desire(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        one(&self.catalog.desire, &title(pixels, self.provider, area)?).cloned()
    }

    pub(crate) fn gear(self, pixels: Pixels<'_>, area: Rect) -> Option<GearName> {
        self.read_gear(pixels, area, false)
    }

    fn read_gear(self, pixels: Pixels<'_>, area: Rect, shelf: bool) -> Option<GearName> {
        let area = if shelf {
            area
        } else {
            without_title_badge(pixels, area)?
        };
        let read = title_at(pixels, self.provider, area, shelf, true)?;
        one(&self.catalog.gear, read.trim_end_matches(['🎆', '★', '✦'])).cloned()
    }

    pub(crate) fn shop_card(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        let read = title_at(pixels, self.provider, area, true, false)?;
        let ordinary = one(&self.catalog.card, &read);
        let desire = one(&self.catalog.desire, &read);
        match (ordinary, desire) {
            (Some(card), None) | (None, Some(card)) => Some(card.clone()),
            (Some(a), Some(b)) if a == b => Some(a.clone()),
            _ => None,
        }
    }

    pub(crate) fn shop_gear(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        if let Some(gear) = self.read_gear(pixels, area, true) {
            return Some(gear.name);
        }
        // Long equipment names wrap upwards on the shelf. Keep the retry inside
        // the text band, away from the edges of the card, item icon and price.
        let band = Rect {
            x: area.x + 18,
            y: area.y - 13,
            w: area.w - 36,
            h: 43,
        };
        let mut lines = entry_ocr::lines(pixels, self.provider, OcrSite::ShopGearTitle, band)?;
        if !(1..=2).contains(&lines.len()) || lines.iter().any(|line| line.rect.is_none()) {
            return None;
        }
        lines.sort_by(|a, b| a.rect.unwrap()[1].total_cmp(&b.rect.unwrap()[1]));
        let name = normalize(&lines.into_iter().map(|line| line.text).collect::<String>());
        one(&self.catalog.gear, &name).map(|gear| gear.name.clone())
    }

    pub(crate) fn matches_gear_name(self, visible: &str, expected: &GearName) -> bool {
        self.catalog
            .gear
            .get(&normalize(visible))
            .is_some_and(|rows| rows.contains(expected))
            || expected.name.as_str() == visible
    }

    pub(crate) fn memory(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        one(&self.catalog.memory, &title(pixels, self.provider, area)?).cloned()
    }

    pub(crate) fn memory_refresh(self, pixels: Pixels<'_>, index: u8) -> Option<u8> {
        let OcrResult::Number(value) =
            (OcrProbe::MemoryRefreshCount { index }).read(pixels, self.provider)?
        else {
            return None;
        };
        u8::try_from(value).ok().filter(|&n| n <= 4)
    }

    pub(crate) fn gear_effect(
        self,
        pixels: Pixels<'_>,
        area: Rect,
        family: Option<MarkFamily>,
        with_badge: bool,
    ) -> Option<&'a str> {
        let site = if with_badge {
            OcrSite::GearMarkEffect
        } else {
            OcrSite::ItemEffect
        };
        let read = |site| {
            let (_, text) = effect(pixels, self.provider, area, site)?;
            self.lookup_gear_effect(&text, family)
        };
        read(site).or_else(|| {
            with_badge
                .then(|| read(OcrSite::GearMarkEffectRaw))
                .flatten()
        })
    }

    fn lookup_gear_effect(self, text: &str, family: Option<MarkFamily>) -> Option<&'a str> {
        let ids = self.catalog.gear_effect.get(&prose(text))?;
        let mut ids = ids.iter().filter(|id| {
            family.is_none_or(|family| {
                id.starts_with(match family {
                    MarkFamily::Light => "rr_lux_",
                    MarkFamily::Dark => "rr_umbra_",
                })
            })
        });
        let id = ids.next()?;
        ids.next().is_none().then_some(id)
    }

    pub(crate) fn mask_body(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        let (bottom, text) = effect(pixels, self.provider, area, OcrSite::ItemEffect)?;
        let text = prose(&text);
        if let Some(name) = self.lookup_mask_body(&text) {
            return Some(name);
        }
        // A wrap can leave just the final glyph and closing bracket on their own line.
        if !text.ends_with("发动后恢") {
            return None;
        }
        let top = bottom.ceil() as i32 + 2;
        let tail = entry_ocr::line(
            pixels,
            self.provider,
            OcrSite::ItemTitle,
            Rect {
                x: area.x + area.w / 2 - 24,
                y: area.y + top,
                w: 29,
                h: (area.h - 15 - top).min(23),
            },
        )?;
        self.lookup_mask_body(&format!("{text}{}", prose(&tail)))
    }

    fn lookup_mask_body(self, text: &str) -> Option<GoalName> {
        let choices = self
            .catalog
            .mask_body
            .iter()
            .filter(|(pattern, _)| pattern.is_match(text))
            .map(|(_, name)| name.clone())
            .collect::<BTreeSet<_>>();
        unique(&choices).cloned()
    }

    pub(crate) fn mask_body_receipt(self, pixels: Pixels<'_>) -> Option<GoalName> {
        let heading = title(
            pixels,
            self.provider,
            Rect {
                x: 536,
                y: 64,
                w: 208,
                h: 37,
            },
        )?;
        if heading != "获得面具卡牌" {
            return None;
        }
        self.mask_body(
            pixels,
            Rect {
                x: 518,
                y: 460,
                w: 272,
                h: 112,
            },
        )
    }

    pub(crate) fn mask_mark(
        self,
        pixels: Pixels<'_>,
        area: Rect,
        family: Option<MarkFamily>,
        receipt: bool,
    ) -> Option<GoalName> {
        let site = if receipt {
            OcrSite::MaskEngravingReceipt
        } else {
            OcrSite::ItemEffect
        };
        let (bottom, text) = effect(pixels, self.provider, area, site)?;
        if receipt && bottom < f64::from(area.h - 18) {
            return None;
        }
        self.lookup_mask_mark(&text, family, receipt)
    }

    fn lookup_mask_mark(
        self,
        text: &str,
        family: Option<MarkFamily>,
        receipt: bool,
    ) -> Option<GoalName> {
        let text = mask_prose(text);
        let names = self
            .catalog
            .mask_marks
            .iter()
            .filter(|(kind, _, pattern)| {
                family.is_none_or(|family| *kind == family)
                    && if receipt {
                        let terminal = RECEIPT_PREFIX.replace(pattern, "");
                        !terminal.is_empty() && text.ends_with(terminal.as_ref())
                            || pattern == "每有1层暗之刻印即可赋予全体敌人痛苦1"
                                && text.ends_with("每有1层暗之刻印即可赋予全体敌痛苦1")
                    } else {
                        text == *pattern
                    }
            })
            .map(|(_, name, _)| name.clone())
            .collect::<BTreeSet<_>>();
        unique(&names).cloned()
    }
}

fn without_title_badge(pixels: Pixels<'_>, mut area: Rect) -> Option<Rect> {
    let crop = pixels.crop(area)?;
    let mut color_columns = Vec::with_capacity(area.w as usize);
    for x in 0..area.w {
        let mut violet = 0;
        let mut gold = 0;
        for y in area.h / 2 - 10..area.h / 2 + 7 {
            let [r, g, b] = crop.rgb(x, y);
            violet +=
                usize::from(b >= 200 && b.saturating_sub(g) >= 55 && b.saturating_sub(r) >= 52);
            gold += usize::from(r >= 225 && (126..=210).contains(&g) && b <= 110);
        }
        color_columns.push((violet, gold));
    }
    let badge = color_columns
        .windows(17)
        .enumerate()
        .skip(35)
        .filter_map(|(x, window)| {
            let (violet, gold) = window.iter().fold((0, 0), |(a, b), &(v, g)| (a + v, b + g));
            (violet >= 190 || gold >= 150).then_some((violet.max(gold), x))
        })
        .max();
    if let Some((_, left)) = badge {
        area.w = left as i32 - 5;
    }
    Some(area)
}

fn mark_family(kind: &str) -> MarkFamily {
    if kind == "lux" {
        MarkFamily::Light
    } else {
        MarkFamily::Dark
    }
}

pub(crate) fn mask_mark_matches_family(name: &GoalName, family: MarkFamily) -> bool {
    TEXT.mask_marks
        .iter()
        .any(|(kind, label, _)| label == name.as_str() && mark_family(kind) == family)
}

fn mask_prose(text: &str) -> String {
    let text = normalize(text);
    let text = DISPLAY_STACK.replace_all(&text, "$1$2$3");
    prose(&text)
        .replace("自身每有1层光之刻印", "每有1层光之刻印")
        .replace("自身每有1层暗之刻印", "每有1层暗之刻印")
}

fn mask_mark_catalog() -> Vec<(MarkFamily, GoalName, String)> {
    TEXT.mask_marks
        .iter()
        .map(|(family, name, text)| (mark_family(family), name.as_str().into(), mask_prose(text)))
        .collect()
}

fn cn(row: &Value) -> bool {
    if let Some(locales) = row["locales"].as_array().filter(|rows| !rows.is_empty()) {
        locales
            .iter()
            .any(|locale| locale.is_null() || matches!(locale.as_str(), Some("zh-CN" | "common")))
    } else {
        row["locale"]
            .as_str()
            .is_none_or(|locale| matches!(locale, "zh-CN" | "common"))
    }
}

fn gear_slot(slot: &str) -> Option<GearSlot> {
    match slot {
        "武器" => Some(GearSlot::Weapon),
        "防具" => Some(GearSlot::Armor),
        "饰品" => Some(GearSlot::Accessory),
        _ => None,
    }
}

fn unique<T: Ord>(rows: &BTreeSet<T>) -> Option<&T> {
    (rows.len() == 1).then(|| rows.first()).flatten()
}

fn one<'a, T: Ord>(dict: &'a BTreeMap<String, BTreeSet<T>>, text: &str) -> Option<&'a T> {
    unique(dict.get(text)?)
}

fn normalize(text: &str) -> String {
    entry_ocr::normalize(text)
        .chars()
        .filter(|ch| !matches!(ch, '\u{200b}'..='\u{200f}'))
        .map(|ch| TEXT.simplified_chars.get(&ch).copied().unwrap_or(ch))
        .collect()
}

fn prose(text: &str) -> String {
    normalize(&TAGS.replace_all(text, ""))
        .replace("已方", "己方")
        .chars()
        .filter(|ch| !"，。；：、（）(),;:$。◆◇◈✦■●○≈".contains(*ch))
        .collect()
}

fn title(pixels: Pixels<'_>, provider: &dyn OcrProvider, area: Rect) -> Option<String> {
    title_at(pixels, provider, area, false, false)
}

fn title_at(
    pixels: Pixels<'_>,
    provider: &dyn OcrProvider,
    area: Rect,
    shelf: bool,
    gear: bool,
) -> Option<String> {
    let crop = pixels.crop(area)?;
    let (mut left, mut top, mut right, mut bottom, mut count) = (area.w, area.h, 0, 0, 0);
    for y in 0..area.h {
        for x in 0..area.w {
            let [r, g, b] = crop.rgb(x, y);
            let lo = r.min(g).min(b);
            let hi = r.max(g).max(b);
            let text = lo >= 161 && hi - lo <= 65
                || r >= 212 && g >= 159 && g.saturating_sub(b) >= 23
                || b >= 202 && g >= 140 && b.saturating_sub(r) >= 27
                || r >= 183 && b >= 190 && r.saturating_sub(g) >= 38
                || gear
                    && (r >= 170
                        && g >= 92
                        && r.saturating_sub(g) >= 45
                        && g.saturating_sub(b) >= 45
                        || r >= 120
                            && b >= 195
                            && b.saturating_sub(r) >= 38
                            && r.saturating_sub(g) >= 10)
                || shelf
                    && (lo >= 83 && hi - lo <= 40
                        || g >= 102 && hi >= 126 && hi.saturating_sub(lo) >= 30);
            if text {
                left = left.min(x);
                right = right.max(x);
                top = top.min(y);
                bottom = bottom.max(y);
                count += 1;
            }
        }
    }
    if count < 23 || right - left < 9 || bottom - top < 8 {
        return None;
    }
    let left = (left - 4).max(0);
    let top = (top - 4).max(0);
    let right = (right + 5).min(area.w);
    let bottom = (bottom + 5).min(area.h);
    entry_ocr::line(
        pixels,
        provider,
        OcrSite::ItemTitle,
        Rect {
            x: area.x + left,
            y: area.y + top,
            w: right - left,
            h: bottom - top,
        },
    )
    .map(|text| normalize(&text))
}

fn effect(
    pixels: Pixels<'_>,
    provider: &dyn OcrProvider,
    area: Rect,
    site: OcrSite,
) -> Option<(f64, String)> {
    let mut lines: Vec<([f64; 4], String)> = entry_ocr::lines(pixels, provider, site, area)?
        .into_iter()
        .filter_map(|OcrLine { text, rect }| Some((rect?, text)))
        .collect();
    lines.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
    let mut output = String::new();
    let mut bottom = 0.0_f64;
    let mut offset = 0;
    while offset < lines.len() {
        let top = lines[offset].0[1];
        let length = lines[offset..]
            .iter()
            .take_while(|(rect, _)| rect[1] - top <= 6.0)
            .count();
        let group = &mut lines[offset..offset + length];
        group.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        for (rect, word) in group {
            bottom = bottom.max(rect[3]);
            let word = word.trim().trim_matches(['[', ']', '【', '】']);
            if !output.is_empty() || !effect_badge(word) {
                output.push_str(word);
            }
        }
        offset += length;
    }
    (!output.is_empty()).then_some((bottom, output))
}

fn effect_badge(word: &str) -> bool {
    let word = normalize(word);
    let suffix = ["唯一", "唯—", "唯"]
        .into_iter()
        .find_map(|prefix| word.strip_prefix(prefix))
        .map(|suffix| suffix.trim_start_matches(['/', '1']));
    matches!(
        suffix.unwrap_or(&word),
        "" | "安息" | "弹药" | "消耗" | "消耗2" | "消耗5"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FRAME_BYTES, OcrResult, RgbaFrame, Rotation, StubOcr};

    #[test]
    fn names_require_the_whole_label_and_ambiguous_aliases_are_unread() {
        let mut lookup = BTreeMap::new();
        register(&mut lookup, "破碎核心", GoalName::from("破碎核心"));
        register(&mut lookup, "破碎核心SE", GoalName::from("破碎核心SE"));
        assert_eq!(
            one(&lookup, &normalize("破碎核心ＳＥ")).unwrap().as_str(),
            "破碎核心SE"
        );
        assert!(one(&lookup, "破碎核").is_none());
        register(&mut lookup, "破碎核心", GoalName::from("另一个装备"));
        assert!(one(&lookup, "破碎核心").is_none());
        assert_ne!(prose("伤害量+30%"), prose("伤害量+80%"));
    }

    #[test]
    #[ignore = "requires the local OCR catalog"]
    fn national_label_catalog_covers_extended_names_and_han_variants() {
        assert!(TEXT.cards.iter().any(|name| name == "物我一体"));
        assert!(TEXT.cards.iter().any(|name| name == "乱和"));
        assert!(!TEXT.cards.iter().any(|name| name.contains('\u{200b}')));
        assert_eq!(normalize("災難之像　ＳＥ"), "灾难之像SE");
        assert_eq!(normalize("踏雲之靴"), "踏云之靴");
        assert_eq!(
            prose("已方主动丢弃安息卡牌时，抽取1张（每回合1次）"),
            prose("己方主动丢弃安息卡牌时，抽取1张（每回合1次）")
        );
        assert_ne!(prose("攻击卡牌伤害量+30%"), prose("攻击卡牌伤害量+3%"));
    }

    #[test]
    #[ignore = "requires the local OCR catalog"]
    fn mask_terminal_clauses_survive_ui_prefixes_and_counter_annotations() {
        let catalog = ItemCatalog {
            mask_marks: mask_mark_catalog(),
            ..Default::default()
        };
        let stub = StubOcr::default();
        let reader = ItemReader {
            catalog: &catalog,
            provider: &stub,
        };
        let prefixed: BTreeSet<_> = catalog
            .mask_marks
            .iter()
            .filter_map(|(family, name, pattern)| {
                let terminal = RECEIPT_PREFIX.replace(pattern, "");
                (terminal != pattern.as_str()).then_some((*family, name, terminal))
            })
            .map(|(family, name, terminal)| {
                assert_eq!(
                    reader
                        .lookup_mask_mark(&format!("面具效果{terminal}"), Some(family), true)
                        .as_ref(),
                    Some(name)
                );
                name.as_str()
            })
            .collect();
        assert!(prefixed.len() >= 14, "{prefixed:?}");
        let read = |text, family, receipt| {
            reader
                .lookup_mask_mark(text, Some(family), receipt)
                .map(|name| name.as_str().to_owned())
        };
        assert_eq!(
            read(
                "自身每有1(0)层光之刻印(0)，即可获得反击1",
                MarkFamily::Light,
                false
            )
            .as_deref(),
            Some("每光刻反击")
        );
        assert_eq!(
            read("暗之刻印(0)3：选择并启动1张手牌", MarkFamily::Dark, true).as_deref(),
            Some("暗三启动")
        );
        assert!(read("暗之刻印(0)3：选择并启动1张手牌", MarkFamily::Light, true).is_none());
        assert!(
            read(
                "若本回合内消耗过卡牌，则每有1层光之刻印，即可赋予痛苦",
                MarkFamily::Light,
                true
            )
            .is_none()
        );
        for text in ["唯—", "唯/安息", "唯", "唯一1消耗5"] {
            assert!(effect_badge(text));
        }
        assert!(!effect_badge("唯一效果"));
    }

    #[test]
    fn blank_or_excluded_title_does_not_use_even_a_whitelisted_read() {
        let area = Rect {
            x: 204,
            y: 181,
            w: 164,
            h: 30,
        };
        let provider = StubOcr(BTreeMap::from([(
            OcrSite::ItemTitle,
            OcrResult::Text(vec![OcrLine {
                text: "乱和".into(),
                rect: None,
            }]),
        )]));
        let mut catalog = ItemCatalog::default();
        register(&mut catalog.card, "乱和", "乱和".into());
        assert!(ItemReader::new(&catalog, Some(&provider), Some("zh-TW")).is_none());
        let reader = ItemReader::new(&catalog, Some(&provider), Some("zh-CN")).unwrap();
        let blank = RgbaFrame::new(vec![0; FRAME_BYTES]).unwrap();
        assert!(
            reader
                .card(blank.view(Rotation::Normal, None), area)
                .is_none()
        );
        let mut rgba = vec![0; FRAME_BYTES];
        for y in 185..207 {
            for x in 210..240 {
                let index = (y * 1280 + x) * 4;
                rgba[index..index + 4].fill(230);
            }
        }
        let frame = RgbaFrame::new(rgba).unwrap();
        assert_eq!(
            reader
                .card(frame.view(Rotation::Normal, None), area)
                .unwrap()
                .as_str(),
            "乱和"
        );
        assert!(
            reader
                .card(frame.view(Rotation::Normal, Some(area)), area)
                .is_none()
        );
    }
}
