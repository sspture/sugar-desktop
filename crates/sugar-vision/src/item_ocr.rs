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

// OCR can read a national title even when no matching glyph sample exists.
pub(crate) const MEMORY_NAMES: [&str; 11] = [
    "压抑",
    "王国",
    "金色",
    "渴望",
    "女子",
    "贪婪",
    "万花筒",
    "埋怨",
    "丧失",
    "强制",
    "约定",
];

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct GearName {
    pub name: GoalName,
    pub slot: GearSlot,
}

#[derive(Debug, PartialEq)]
pub(crate) enum EquipmentReceiptReading {
    Named(GearName),
    UnreadAward,
    Unmatched,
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
        for name in MEMORY_NAMES {
            register(&mut result.memory, &format!("记忆:{name}"), name.into());
        }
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
                "生成后增伤" => {
                    Some(pattern.replace("若本回合自身主动生成过卡牌", "若本回合生成过卡牌"))
                }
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
        (matches!(locale, Some("zh-CN") | None)).then_some(())?;
        let provider = entry_ocr::for_site(provider, OcrSite::ItemTitle)?;
        Some(Self { catalog, provider })
    }

    pub(crate) fn card(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        one(&self.catalog.card, &title(pixels, self.provider, area)?).cloned()
    }

    pub(crate) fn opening_card(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        self.card(pixels, area).or_else(|| {
            // Dimmed offers can hide the ink used to crop a bright title.
            let text = entry_ocr::line(pixels, self.provider, OcrSite::EventTitle, area)?;
            one(&self.catalog.card, &normalize(&text)).cloned()
        })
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

    pub(crate) fn card_or_desire(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        let read = title(pixels, self.provider, area)?;
        self.lookup_card(&read)
    }

    pub(crate) fn desire(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        one(&self.catalog.desire, &title(pixels, self.provider, area)?).cloned()
    }

    pub(crate) fn gear(self, pixels: Pixels<'_>, area: Rect) -> Option<GearName> {
        self.read_gear(pixels, area, false)
    }

    pub(crate) fn equipment_receipt(self, pixels: Pixels<'_>) -> Option<EquipmentReceiptReading> {
        let heading = Rect {
            x: 573,
            y: 62,
            w: 135,
            h: 39,
        };
        let heading = title(pixels, self.provider, heading)?;
        let area = match heading.as_str() {
            "获得装备" => Rect {
                x: 566,
                y: 170,
                w: 198,
                h: 35,
            },
            "已继承" | "已继承。" => Rect {
                x: 529,
                y: 278,
                w: 260,
                h: 35,
            },
            _ => return None,
        };
        let title = self.gear_title(pixels, area, false);
        if let Some(name) = title.as_deref().filter(|title| !title.is_empty()) {
            return Some(self.gear_name(name).map_or(
                EquipmentReceiptReading::Unmatched,
                EquipmentReceiptReading::Named,
            ));
        }
        Some(if heading == "获得装备" {
            EquipmentReceiptReading::UnreadAward
        } else {
            EquipmentReceiptReading::Unmatched
        })
    }

    fn read_gear(self, pixels: Pixels<'_>, area: Rect, shelf: bool) -> Option<GearName> {
        self.gear_name(&self.gear_title(pixels, area, shelf)?)
    }

    fn gear_title(self, pixels: Pixels<'_>, area: Rect, shelf: bool) -> Option<String> {
        let area = if shelf {
            area
        } else {
            without_title_badge(pixels, area)?
        };
        title_at(pixels, self.provider, area, shelf, true)
    }

    fn gear_name(self, title: &str) -> Option<GearName> {
        one(&self.catalog.gear, title.trim_end_matches(['🎆', '★', '✦'])).cloned()
    }

    pub(crate) fn shop_card(self, pixels: Pixels<'_>, area: Rect) -> Option<GoalName> {
        if let Some(name) = title_at(pixels, self.provider, area, true, false)
            .and_then(|read| self.lookup_card(&read))
        {
            return Some(name);
        }
        let lines = self.shelf_title_lines(pixels, area, OcrSite::ShopCardTitle)?;
        let [(_, name)] = lines.as_slice() else {
            return None;
        };
        self.lookup_card(name)
    }

    fn lookup_card(self, read: &str) -> Option<GoalName> {
        let ordinary = one(&self.catalog.card, read);
        let desire = one(&self.catalog.desire, read);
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
        let band = Rect {
            x: area.x + 18,
            y: area.y - 13,
            w: area.w - 36,
            h: 43,
        };
        if let Some(gear) = self.compact_shop_gear(pixels, band) {
            return Some(gear.name.clone());
        }
        let lines = self.shelf_title_lines(pixels, area, OcrSite::ShopGearTitle)?;
        let name = match lines.as_slice() {
            [(_, name)] => name.clone(),
            [(first_y, first), (last_y, last)] if last_y - first_y >= 12.0 => {
                format!("{first}{last}")
            }
            _ => return None,
        };
        one(&self.catalog.gear, &name).map(|gear| gear.name.clone())
    }

    fn compact_shop_gear(self, pixels: Pixels<'_>, band: Rect) -> Option<&'a GearName> {
        let mut lines = entry_ocr::lines(pixels, self.provider, OcrSite::ShopGearTitle, band)?;
        if !(1..=2).contains(&lines.len()) || lines.iter().any(|line| line.rect.is_none()) {
            return None;
        }
        lines.sort_by(|a, b| a.rect.unwrap()[1].total_cmp(&b.rect.unwrap()[1]));
        let name = normalize(&lines.into_iter().map(|line| line.text).collect::<String>());
        one(&self.catalog.gear, &name)
    }

    fn shelf_title_lines(
        self,
        pixels: Pixels<'_>,
        area: Rect,
        site: OcrSite,
    ) -> Option<Vec<(f64, String)>> {
        // Center on one shelf slot. The extra height preserves wrapped titles and
        // gives the text detector room to separate letters from the artwork.
        let band = Rect {
            x: area.x - 17,
            y: area.y - 24,
            w: area.w + 34,
            h: 61,
        };
        let rows = if site == OcrSite::ShopCardTitle {
            7.0..=21.0
        } else {
            -8.0..=26.0
        };
        let mut lines = entry_ocr::lines(pixels, self.provider, site, band)?
            .into_iter()
            .filter_map(|line| {
                let [left, top, right, bottom] = line.rect?;
                let x = (left + right - f64::from(band.w)) / 2.0;
                let y = (top + bottom) / 2.0 - 24.0;
                (x.abs() <= 18.0 && rows.contains(&y) && (13.0..=31.0).contains(&(bottom - top)))
                    .then(|| (y, normalize(&line.text)))
            })
            .collect::<Vec<_>>();
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        Some(lines)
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
        u8::try_from(value).ok().filter(|&n| n <= 6)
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
        self.read_mask_body(pixels, area, OcrSite::ItemEffect)
    }

    pub(crate) fn equipped_mask(
        self,
        pixels: Pixels<'_>,
        area: Rect,
        engraved: bool,
    ) -> Option<GoalName> {
        // Engraved cards have busier backgrounds. The item scale keeps the
        // [唯一/安息] label intact instead of leaving /安息 as part of the effect.
        let site = if engraved {
            OcrSite::ItemEffect
        } else {
            OcrSite::MaskEngravingReceipt
        };
        self.read_mask_body(pixels, area, site)
    }

    fn read_mask_body(self, pixels: Pixels<'_>, area: Rect, site: OcrSite) -> Option<GoalName> {
        let lines = entry_ocr::lines(pixels, self.provider, site, area)?;
        let (bottom, text) = effect_text(&lines)?;
        let text = prose(&text);
        if let Some(name) = self.lookup_mask_body(&text) {
            return Some(name);
        }
        // A wrap can leave just the final glyph and closing bracket on their own line.
        if !text.ends_with("发动后恢") {
            return self.reread_mask_condition(pixels, area, &lines, &text);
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

    fn reread_mask_condition(
        self,
        pixels: Pixels<'_>,
        area: Rect,
        lines: &[OcrLine],
        text: &str,
    ) -> Option<GoalName> {
        if !text.contains("赋予的痛苦每有") {
            return None;
        }
        // The first OCR pass already boxed this line. Keep the row isolated and
        // give it the card's horizontal padding before running recognition again.
        let mut lines = lines.iter().filter_map(|line| {
            let bounds = line.rect?;
            let word = prose(&line.text);
            (word.contains("持有的") && word.ends_with("赋予的")).then_some((word, bounds))
        });
        let (word, [left, top, right, bottom]) = lines.next()?;
        let y = top.floor() as i32;
        let height = bottom.ceil() as i32 - y + 1;
        if lines.next().is_some()
            || text.matches(&word).count() != 1
            || left < 6.0
            || right > f64::from(area.w - 7)
            || y < 0
            || !(10..=28).contains(&height)
            || y + height > area.h
        {
            return None;
        }
        let row = Rect {
            x: area.x + 6,
            y: area.y + y,
            w: area.w - 13,
            h: height,
        };
        let corrected = entry_ocr::line(pixels, self.provider, OcrSite::ItemTitle, row)?;
        if prose(&corrected) != "目标持有的自身赋予的" {
            return None;
        }
        self.lookup_mask_body(&text.replacen(&word, "目标持有的自身赋予的", 1))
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
        // The larger receipt card wraps above y=460. Use the same native-size
        // OCR as mask engravings to retain short trailing digits and glyphs.
        self.read_mask_body(
            pixels,
            Rect {
                x: 513,
                y: 410,
                w: 270,
                h: 166,
            },
            OcrSite::MaskEngravingReceipt,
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
        let found = self.lookup_mask_mark(&text, family, receipt);
        if !receipt || found.is_some() || !text.contains("回合内") {
            return found;
        }
        // A mark icon can swallow the leading duration on the final two lines.
        // Read it off the card, never infer it from the selected reward.
        let tail = Rect {
            x: 551,
            y: 510,
            w: 225,
            h: 64,
        };
        let (end, reread) = effect(pixels, self.provider, tail, site)?;
        let reread = mask_prose(&reread);
        let duration = reread.chars().next().filter(char::is_ascii_digit)?;
        let suffix = reread.strip_prefix(duration)?.strip_prefix("回合内")?;
        let original = mask_prose(&text);
        let prefix = original.strip_suffix(suffix)?.strip_suffix("回合内")?;
        if end < f64::from(tail.h - 18) || prefix.ends_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        self.lookup_mask_mark(&reread, family, true)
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
        .replace("光之刻印5赋予己方脆弱3抽取3", "光之刻印5赋予自身脆弱3抽取3")
        .replace(
            "本回合内卡牌因效果被丢弃时每有1层暗之刻印即可使伤害量+50%",
            "本回合内丢弃卡牌时每有1层暗之刻印即可使伤害量+50%",
        )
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

pub(crate) fn card_names() -> &'static [String] {
    &TEXT.cards
}

pub(crate) fn normalize(text: &str) -> String {
    entry_ocr::normalize(text)
        .chars()
        .filter(|ch| !matches!(ch, '\u{200b}'..='\u{200f}'))
        .map(simplified_char)
        .collect()
}

pub(crate) fn simplified_char(ch: char) -> char {
    TEXT.simplified_chars.get(&ch).copied().unwrap_or(ch)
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
    effect_text(&entry_ocr::lines(pixels, provider, site, area)?)
}

fn effect_text(lines: &[OcrLine]) -> Option<(f64, String)> {
    let mut lines = lines
        .iter()
        .filter_map(|line| Some((line.rect?, line.text.as_str())))
        .collect::<Vec<_>>();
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
    use crate::{Crop, FRAME_BYTES, OcrResult, RgbaFrame, Rotation, StubOcr};

    struct ReadsByCrop(Vec<(Rect, Vec<OcrLine>)>);

    impl OcrProvider for ReadsByCrop {
        fn recognize(&self, _: OcrSite, crop: Crop<'_>) -> Option<OcrResult> {
            self.0
                .iter()
                .find(|(area, _)| *area == crop.rect())
                .map(|(_, lines)| OcrResult::Text(lines.clone()))
        }
    }

    fn boxed(text: &str, rect: [f64; 4]) -> OcrLine {
        OcrLine {
            text: text.into(),
            rect: Some(rect),
        }
    }

    #[test]
    fn mark_receipt_rereads_the_duration_but_never_guesses_it() {
        let full = Rect {
            x: 514,
            y: 365,
            w: 284,
            h: 209,
        };
        let last = Rect {
            x: 551,
            y: 510,
            w: 225,
            h: 64,
        };
        let frame = RgbaFrame::new(vec![0; FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        let effect = "回合内自身攻击卡牌伤害总量提升30%";
        let catalog = ItemCatalog {
            mask_marks: vec![(MarkFamily::Dark, "自身增伤".into(), format!("1{effect}"))],
            ..Default::default()
        };
        for (first, second, family, accepted) in [
            ("", "1", MarkFamily::Dark, true),
            ("", "", MarkFamily::Dark, false),
            ("", "2", MarkFamily::Dark, false),
            ("2", "1", MarkFamily::Dark, false),
            ("", "1", MarkFamily::Light, false),
        ] {
            let provider = ReadsByCrop(vec![
                (
                    full,
                    vec![boxed(
                        &format!("面具{first}{effect}"),
                        [10., 150., 200., 199.],
                    )],
                ),
                (
                    last,
                    vec![boxed(&format!("{second}{effect}"), [6., 10., 214., 55.])],
                ),
            ]);
            let reader = ItemReader {
                catalog: &catalog,
                provider: &provider,
            };
            assert_eq!(
                reader.mask_mark(pixels, full, Some(family), true).is_some(),
                accepted
            );
            assert!(
                reader
                    .mask_mark(pixels, full, Some(family), false)
                    .is_none()
            );
        }
    }

    #[test]
    fn equipment_receipt_distinguishes_an_unread_name_from_an_unmatched_title() {
        use EquipmentReceiptReading::*;
        let frame = RgbaFrame::new(vec![255; FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        let mut catalog = ItemCatalog::default();
        register(
            &mut catalog.gear,
            "黑曜石剑",
            GearName {
                name: "黑曜石剑".into(),
                slot: GearSlot::Weapon,
            },
        );
        let sword = || {
            Named(GearName {
                name: "黑曜石剑".into(),
                slot: GearSlot::Weapon,
            })
        };
        for (header, name, expected) in [
            ("获得装备", "黑曜石剑", Some(sword())),
            ("已继承。", "黑曜石剑", Some(sword())),
            ("已继承", "黑曜石剑", Some(sword())),
            ("已继承。", "未知装备", Some(Unmatched)),
            ("获得卡牌", "黑曜石剑", None),
            ("获得装备", "未知装备", Some(Unmatched)),
            ("获得装备", "", Some(UnreadAward)),
            ("已继承", "", Some(Unmatched)),
            ("", "黑曜石剑", None),
        ] {
            let provider = ReadsByCrop(vec![
                (
                    Rect {
                        x: 573,
                        y: 62,
                        w: 135,
                        h: 39,
                    },
                    vec![boxed(header, [0.; 4])],
                ),
                (
                    if header.starts_with("已继承") {
                        Rect {
                            x: 529,
                            y: 278,
                            w: 260,
                            h: 35,
                        }
                    } else {
                        Rect {
                            x: 566,
                            y: 170,
                            w: 198,
                            h: 35,
                        }
                    },
                    vec![boxed(name, [0.; 4])],
                ),
            ]);
            let reader = ItemReader {
                catalog: &catalog,
                provider: &provider,
            };
            assert_eq!(
                reader.equipment_receipt(pixels),
                expected,
                "{header} {name}"
            );
        }
    }

    #[test]
    fn national_memory_titles_match_without_glyphs() {
        let catalog = ItemCatalog::new(&Assets {
            entries: [(
                "model_data.json".into(),
                Asset::Models(sugar_assets::Models {
                    files: Default::default(),
                    groups: Vec::new(),
                }),
            )]
            .into(),
            json_fields: 0,
        });
        let frame = RgbaFrame::new(vec![255; FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        let area = Rect {
            x: 12,
            y: 20,
            w: 185,
            h: 29,
        };
        let read = |text: &str| {
            let provider = ReadsByCrop(vec![(area, vec![boxed(text, [0.; 4])])]);
            ItemReader {
                catalog: &catalog,
                provider: &provider,
            }
            .memory(pixels, area)
        };
        for name in MEMORY_NAMES {
            assert_eq!(read(&format!("记忆：{name}")), Some(name.into()));
        }
        for text in ["", "强制", "记忆：强", "记忆：强袭", "记忆：强制伤害"] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[test]
    fn memory_refresh_accepts_through_six_remaining() {
        let frame = RgbaFrame::new(vec![0; FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        let catalog = ItemCatalog::default();
        for (value, expected) in [
            (0, Some(0)),
            (4, Some(4)),
            (5, Some(5)),
            (6, Some(6)),
            (7, None),
        ] {
            let provider =
                StubOcr([(OcrSite::MemoryRefreshCount, OcrResult::Number(value))].into());
            let reader = ItemReader {
                catalog: &catalog,
                provider: &provider,
            };
            assert_eq!(reader.memory_refresh(pixels, 0), expected);
        }
    }

    #[test]
    #[ignore = "requires the installed national OCR catalog and local runtime ZIP"]
    fn mask_body_matches_both_generation_phrasings() {
        let assets = Assets::load_runtime(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap()).unwrap();
        let catalog = ItemCatalog::new(&assets);
        let stub = StubOcr::default();
        let reader = ItemReader {
            catalog: &catalog,
            provider: &stub,
        };
        for condition in ["若本回合自身主动生成过卡牌", "若本回合生成过卡牌"]
        {
            let text = format!("伤害250%{condition}则伤害总量提升50%");
            assert_eq!(
                reader
                    .lookup_mask_body(&text)
                    .as_ref()
                    .map(GoalName::as_str),
                Some("生成后增伤")
            );
        }
        assert!(
            reader
                .lookup_mask_body("伤害250%若上回合生成过卡牌则伤害总量提升50%")
                .is_none()
        );
    }

    #[test]
    fn mask_body_receipt_needs_the_heading_and_complete_native_size_effect() {
        let frame = RgbaFrame::new(vec![255; FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        let catalog = ItemCatalog {
            mask_body: vec![(
                Regex::new(r"^伤害200%死亡烙印1$").unwrap(),
                "死亡烙印".into(),
            )],
            ..Default::default()
        };
        for (heading, last, expected) in [
            ("获得面具卡牌", "死亡烙印1", Some("死亡烙印")),
            ("获得面具卡牌", "死亡烙印", None),
            ("刻印完毕", "死亡烙印1", None),
        ] {
            let provider = StubOcr(
                [
                    (
                        OcrSite::ItemTitle,
                        OcrResult::Text(vec![boxed(heading, [0., 0., 160., 32.])]),
                    ),
                    (
                        OcrSite::MaskEngravingReceipt,
                        OcrResult::Text(vec![
                            boxed("[唯一]", [90., 75., 160., 95.]),
                            boxed("伤害200%", [70., 103., 170., 124.]),
                            boxed(last, [78., 129., 170., 151.]),
                        ]),
                    ),
                ]
                .into(),
            );
            let reader = ItemReader {
                catalog: &catalog,
                provider: &provider,
            };
            assert_eq!(
                reader
                    .mask_body_receipt(pixels)
                    .as_ref()
                    .map(GoalName::as_str),
                expected
            );
        }
    }

    #[test]
    fn mask_body_rereads_the_damaged_line_but_requires_the_complete_effect() {
        let frame = RgbaFrame::new(vec![0; FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        let area = Rect {
            x: 917,
            y: 409,
            w: 240,
            h: 140,
        };
        let row = Rect {
            x: 923,
            y: 462,
            w: 227,
            h: 24,
        };
        let catalog = ItemCatalog {
            mask_body: vec![(
                Regex::new(r"^伤害150%目标持有的自身赋予的痛苦每有1层即可使伤害量\+30%$").unwrap(),
                "痛苦增伤".into(),
            )],
            ..Default::default()
        };
        struct RecordingReader {
            reads: std::cell::RefCell<Vec<Rect>>,
            provider: ReadsByCrop,
        }
        impl OcrProvider for RecordingReader {
            fn recognize(&self, site: OcrSite, crop: Crop<'_>) -> Option<OcrResult> {
                self.reads.borrow_mut().push(crop.rect());
                self.provider.recognize(site, crop)
            }
        }
        for (last, expected) in [
            ("即可使伤害量+30%", Some("痛苦增伤")),
            ("即可使伤害量+3%", None),
        ] {
            let provider = ReadsByCrop(vec![
                (
                    area,
                    vec![
                        boxed("伤害150%", [73., 27.5, 171., 50.5]),
                        boxed("标持有的身赋予的", [22.5, 53., 223.5, 76.]),
                        boxed("痛苦每有1层，", [55., 78., 175.5, 100.5]),
                        boxed(last, [33.5, 102.5, 211.5, 125.5]),
                    ],
                ),
                (
                    row,
                    vec![OcrLine {
                        text: "目标持有的自身赋予的".into(),
                        rect: None,
                    }],
                ),
            ]);
            let provider = RecordingReader {
                reads: Default::default(),
                provider,
            };
            let reader = ItemReader {
                catalog: &catalog,
                provider: &provider,
            };
            assert_eq!(
                reader
                    .mask_body(pixels, area)
                    .as_ref()
                    .map(GoalName::as_str),
                expected
            );
            assert_eq!(*provider.reads.borrow(), [area, row]);
        }
    }

    #[test]
    fn shelf_card_reads_only_the_centered_text_line_and_rejects_conflicts() {
        let frame = RgbaFrame::new(vec![0; FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        let title = Rect {
            x: 54,
            y: 464,
            w: 182,
            h: 31,
        };
        let wide = Rect {
            x: 37,
            y: 440,
            w: 216,
            h: 61,
        };
        let mut catalog = ItemCatalog::default();
        register(&mut catalog.card, "本能共鸣", "本能共鸣".into());
        register(&mut catalog.card, "压制", "压制".into());
        let center = boxed("本能共鸣", [69., 26., 147., 49.]);
        let off_center = boxed("压制", [22., 25., 79., 48.]);
        let off_row = boxed("压制", [80., 0., 136., 17.]);
        let ambiguous = boxed("压制", [90., 27., 126., 49.]);
        for (lines, expected) in [
            (
                vec![center.clone(), off_center.clone(), off_row.clone()],
                Some("本能共鸣"),
            ),
            (vec![off_center, off_row], None),
            (vec![center, ambiguous], None),
        ] {
            let provider = ReadsByCrop(vec![(wide, lines)]);
            let reader = ItemReader {
                catalog: &catalog,
                provider: &provider,
            };
            assert_eq!(
                reader
                    .shop_card(pixels, title)
                    .as_ref()
                    .map(GoalName::as_str),
                expected
            );
        }
    }

    #[test]
    fn expanded_equipment_shelf_crop_reassembles_a_wrapped_title() {
        let frame = RgbaFrame::new(vec![0; FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        let title = Rect {
            x: 1054,
            y: 464,
            w: 182,
            h: 31,
        };
        let wide = Rect {
            x: 1037,
            y: 440,
            w: 216,
            h: 61,
        };
        let mut catalog = ItemCatalog::default();
        register(
            &mut catalog.gear,
            "未爆炸的等离子炸弹",
            GearName {
                name: "未爆炸的等离子炸弹".into(),
                slot: GearSlot::Weapon,
            },
        );
        let provider = ReadsByCrop(vec![(
            wide,
            vec![
                boxed("炸弹", [83., 32., 124., 53.5]),
                boxed("未爆炸的等离子", [39.5, 11., 168., 32.]),
            ],
        )]);
        let reader = ItemReader {
            catalog: &catalog,
            provider: &provider,
        };
        assert_eq!(
            reader
                .shop_gear(pixels, title)
                .as_ref()
                .map(GoalName::as_str),
            Some("未爆炸的等离子炸弹")
        );
    }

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
    fn discard_mark_keeps_the_stack_family_and_percentage() {
        let printed = "本回合内卡牌因效果被丢弃时，自身每有1层暗之刻印，即可使伤害量+50%";
        let catalog = mask_prose("本回合内丢弃卡牌时，每有1层暗之刻印，即可使伤害量+50%");
        assert_eq!(mask_prose(printed), catalog);
        for (from, to) in [
            ("暗之", "光之"),
            ("1层", "2层"),
            ("50%", "5%"),
            ("丢弃", "消耗"),
        ] {
            assert_ne!(mask_prose(&printed.replace(from, to)), catalog);
        }
    }

    #[test]
    fn mask_self_wording_is_scoped_to_the_exact_light_five_effect() {
        let expected = mask_prose("赋予消耗，费用增加1；光之刻印5：赋予自身脆弱3，抽取3");
        let printed = "赋予消耗，费用增加1 光之刻印5：赋予己方脆弱3，抽取3";
        assert_eq!(mask_prose(printed), expected);
        for other in ["暗之刻印5：赋予", "光之刻印4：赋予", "赋予"] {
            assert_ne!(
                mask_prose(&format!("{other}己方脆弱3，抽取3")),
                mask_prose(&format!("{other}自身脆弱3，抽取3"))
            );
        }
        for change in [("增加1", "增加2"), ("脆弱3", "脆弱2"), ("抽取3", "抽取2")] {
            assert_ne!(mask_prose(&printed.replace(change.0, change.1)), expected);
        }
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
