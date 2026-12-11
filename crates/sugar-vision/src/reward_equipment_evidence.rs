//! Pixel-backed equipment and shared recipient evidence from the pinned v3-111 assets.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sugar_assets::{Asset, Assets};
use sugar_core::{
    GearQuality, GearSlot, GoalActor, GoalName, LogicalPoint, PageId,
    reward_equipment::{
        EngravableSlot, EngravingOption, EngravingRead, EquipmentEvidence, FreeEquipmentRefresh,
        GearEngravingEvidence, GearEvidence, GearIdentity,
    },
    reward_handlers::RecipientEvidence,
};

use crate::{
    Color, ColorOrder, ColorPoint, Config, Glyph, GridModels, MaskPoint, OcrProbe, OcrProvider,
    OcrResult, Pixels, Recognition, Recognizer, Rect, RgbaFrame, Search, item_ocr::ItemReader,
    similarity,
};

type Area = [i32; 4];

const fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}
const WEAR: GearAreas = GearAreas {
    title: rect(280, 280, 360, 32),
    icon: rect(89, 315, 124, 124),
    part: [414, 434, 246, 266],
    legacy: [304, 383, 110, 189],
    runes: [[314, 326, 244, 256], [289, 301, 244, 256]],
    marks: [[291, 330, 266, 665], [266, 305, 266, 665]],
};
const OFFER: GearAreas = GearAreas {
    title: rect(530, 160, 350, 32),
    icon: rect(339, 195, 124, 124),
    part: [534, 554, 496, 516],
    legacy: [424, 503, 360, 439],
    runes: [[434, 446, 494, 506], [409, 421, 494, 506]],
    marks: [[411, 450, 516, 915], [386, 425, 516, 915]],
};

#[derive(Clone, Copy)]
struct GearAreas {
    title: Rect,
    icon: Rect,
    part: Area,
    legacy: Area,
    runes: [Area; 2],
    marks: [Area; 2],
}

impl GearAreas {
    fn lower(mut self) -> Self {
        self.title.y += 240;
        self.icon.y += 240;
        for area in [&mut self.part, &mut self.legacy]
            .into_iter()
            .chain(self.runes.iter_mut())
            .chain(self.marks.iter_mut())
        {
            area[0] -= 240;
            area[1] -= 240;
        }
        self
    }
}

impl Recognizer<'_> {
    pub fn equipment_reward_evidence(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        actor: GoalActor,
        engraving_targets: &[GoalName],
    ) -> (EquipmentEvidence, RecipientEvidence) {
        self.equipment_reward_with_items(image, config, result, actor, engraving_targets, None)
    }

    pub(crate) fn equipment_reward_with_items(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        actor: GoalActor,
        engraving_targets: &[GoalName],
        items: Option<ItemReader<'_>>,
    ) -> (EquipmentEvidence, RecipientEvidence) {
        let mut equipment = EquipmentEvidence::default();
        let mut recipient = RecipientEvidence::default();
        if !result.frame.known || result.frame.incomplete {
            return (equipment, recipient);
        }
        let pixels = self.rule_pixels(image, result);
        let assets = self.rule_assets();
        let mut models = LimitedModels {
            models: self.rule_models(),
            pixels,
            locale: config.locale.as_deref(),
            remaining: 12,
            items,
            assets,
        };
        match PageId::from_raw(result.frame.page_id) {
            Some(PageId::EquipmentOffer) => {
                equipment.offer = [OFFER, OFFER.lower()]
                    .map(|area| gear(&mut models, assets, area, false, engraving_targets));
                equipment.refresh = equipment_refresh(pixels, None);
            }
            Some(PageId::EquipmentRecipient) => {
                let paid = result.frame.subtype == Some(1);
                equipment.recipient = gear(&mut models, assets, WEAR, paid, engraving_targets);
                recipient.selected = [0, 1, 2].map(|actor| equipment_selected(pixels, actor));
                equipment.refine_ready = matches!(result.frame.subtype, None | Some(0))
                    && refine_colors(pixels)
                    && (self.rule_mask(pixels, "equipmentRefineLive", 190, true)
                        || items.is_some_and(|items| items.equipment_refine_button(pixels)));
                recipient.free_leave_ready = equipment.refine_ready;
                if !paid {
                    equipment.empty_actors = equipment
                        .recipient
                        .slot
                        .and_then(|slot| empty_actors(pixels, assets, slot));
                    equipment.refresh = equipment_refresh(pixels, None);
                }
                recipient.free_ready = crate::flash::confirm(pixels);
                recipient.paid_ready = paid.then(|| paid_confirm(pixels)).flatten();
            }
            Some(PageId::CardRecipient) => {
                let paid = result.frame.subtype == Some(2);
                recipient.selected = [0, 1, 2].map(|actor| card_selected(pixels, actor));
                recipient.free_ready = crate::flash::confirm(pixels);
                recipient.paid_ready = paid.then(|| paid_confirm(pixels)).flatten();
                recipient.free_leave_ready =
                    self.rule_mask(pixels, "cardRecipientFreeLive", 190, true);
                recipient.mandatory = mandatory(pixels, assets, recipient.free_ready);
                if let Some(items) = items {
                    if paid {
                        recipient.desire_title = items.desire(pixels, rect(202, 181, 198, 30));
                    }
                    recipient.card_title = items.card(pixels, rect(204, 181, 164, 30));
                    if !paid && config.season == Some(5) {
                        recipient.memory_title = items.memory(pixels, rect(204, 182, 185, 29));
                    }
                } else {
                    recipient.card_title = models
                        .read("判据_卡牌", [408, 461, 207, 367])
                        .filter(|name| *name != "■")
                        .map(GoalName::from);
                    if paid {
                        recipient.desire_title = desire_name(pixels, assets, models.locale);
                    } else if config.season == Some(5) {
                        recipient.memory_title = memory_title(pixels, assets, models.locale);
                    }
                }
            }
            Some(PageId::GearEngraving) => {
                equipment.engraving = engraving_evidence(
                    pixels,
                    assets,
                    actor,
                    models.locale,
                    engraving_targets,
                    items,
                );
            }
            Some(PageId::Notice | PageId::DesireReward) => {
                if let Some(Asset::Desire(desire)) = assets.entries.get("desire_data.json") {
                    let receipt = exact_or_unique_title(
                        pixels,
                        rect(573, 62, 135, 39),
                        &desire.pages,
                        models.locale,
                        white,
                        0.92,
                    )
                    .is_some_and(|name| name == "receipt");
                    if result.frame.page_id == PageId::Notice.raw() && receipt {
                        if let Some(items) = items {
                            let area = rect(566, 170, 198, 35);
                            recipient.readback.notice_name = items
                                .desire(pixels, area)
                                .or_else(|| items.card(pixels, area));
                            recipient.readback.purchase_gear =
                                items.gear(pixels, area).map(|gear| (gear.slot, gear.name));
                        } else {
                            recipient.readback.notice_name = models
                                .read("判据_卡牌", [411, 467, 567, 737])
                                .filter(|name| *name != "■")
                                .map(GoalName::from);
                        }
                    } else if result.frame.page_id == PageId::DesireReward.raw() {
                        let inherit = exact_or_unique_title(
                            pixels,
                            rect(511, 91, 260, 28),
                            &desire.pages,
                            models.locale,
                            white,
                            0.92,
                        )
                        .is_some_and(|name| name == "inherit");
                        recipient.readback.desire_stage_verified = receipt || inherit;
                    }
                }
            }
            _ => {}
        }
        (equipment, recipient)
    }
}

struct LimitedModels<'a> {
    models: &'a GridModels,
    pixels: Pixels<'a>,
    locale: Option<&'a str>,
    remaining: u8,
    items: Option<ItemReader<'a>>,
    assets: &'a Assets,
}

impl<'a> LimitedModels<'a> {
    fn read(&mut self, model: &str, area: Area) -> Option<&'a str> {
        self.remaining = self.remaining.checked_sub(1)?;
        let (name, score) = self
            .models
            .identify(model, self.pixels, area, self.locale)?;
        (score >= 0.0 || self.pixels.crop(area_rect(area)).is_some()).then_some(name)
    }
}

fn area_rect([a, b, c, d]: Area) -> Rect {
    rect(c, 719 - b, d - c + 1, b - a + 1)
}
fn white([r, g, b]: [u8; 3]) -> bool {
    let low = r.min(g).min(b);
    low >= 210 && r.max(g).max(b) - low < 35
}
fn title_ink(rgb: [u8; 3]) -> bool {
    rgb.into_iter().max().unwrap_or_default() >= 175
}

fn uses_locale(row: &Value, locale: Option<&str>, default: &str) -> bool {
    let Some(locale) = locale else { return true };
    if let Some(locales) = row["locales"].as_array().filter(|rows| !rows.is_empty()) {
        locales
            .iter()
            .any(|value| value.is_null() || value == "common" || value == locale)
    } else {
        let configured = row.get("locale");
        configured.is_some_and(Value::is_null)
            || matches!(
                configured.and_then(Value::as_str).unwrap_or(default),
                "common"
            )
            || configured.and_then(Value::as_str).unwrap_or(default) == locale
    }
}

fn gear(
    models: &mut LimitedModels<'_>,
    assets: &Assets,
    areas: GearAreas,
    shop: bool,
    wanted: &[GoalName],
) -> GearEvidence {
    if let Some(items) = models.items {
        let quality = classify_quality(models.pixels, areas.title);
        let Some(read) = items.gear(models.pixels, areas.title) else {
            return GearEvidence {
                quality,
                ..Default::default()
            };
        };
        let raw_part = models.read("判据_部位", areas.part);
        if raw_part
            .and_then(part)
            .is_some_and(|part| part != read.slot)
        {
            return GearEvidence {
                identity: GearIdentity::Ambiguous,
                quality,
                ..Default::default()
            };
        }
        if let Some(raw_part) = raw_part
            && let Icons::Names(names) =
                masked_icons(models.pixels, assets, areas.icon, raw_part, quality)
            && !names
                .iter()
                .any(|name| items.matches_gear_name(name, &read))
        {
            return GearEvidence {
                identity: GearIdentity::Ambiguous,
                quality,
                ..Default::default()
            };
        }
        return GearEvidence {
            identity: GearIdentity::Known,
            name: Some(read.name),
            slot: Some(read.slot),
            quality,
            mark: read_marks(models, areas, shop, wanted),
        };
    }
    let Some(Asset::Objects(objects)) = assets.entries.get("object_data.json") else {
        return GearEvidence::default();
    };
    let Some(raw) = Glyph::sample(models.pixels, areas.title, title_ink) else {
        return GearEvidence::default();
    };
    let stripped = without_badge(&raw);
    let canonical = |name: &str| {
        objects
            .aliases
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or(name)
            .to_owned()
    };
    let quality = classify_quality(models.pixels, areas.title);
    let locale = models.locale;
    let candidates = objects
        .equipment
        .iter()
        .filter(|row| uses_locale(row, locale, "zh-CN"));
    let exact = |shape: &Glyph| {
        candidates
            .clone()
            .filter_map(|row| {
                let glyph = Glyph::from_json(&row["glyph"])?;
                let slot = part(row["slot"].as_str()?)?;
                (shape.ink_count() >= 20 && equal(shape, &glyph))
                    .then(|| (canonical(row["name"].as_str().unwrap_or("■")), slot))
            })
            .collect::<BTreeSet<_>>()
    };
    let mut titles = exact(&raw);
    if titles.is_empty()
        && let Some(stripped) = &stripped
    {
        titles = exact(stripped);
    }
    if titles.len() == 1 {
        let (name, slot) = titles.into_iter().next().unwrap();
        return GearEvidence {
            identity: GearIdentity::Known,
            name: Some(name.into()),
            slot: Some(slot),
            quality,
            mark: read_marks(models, areas, shop, wanted),
        };
    }
    let Some(raw_part) = models.read("判据_部位", areas.part) else {
        return GearEvidence::default();
    };
    let slot = part(raw_part);
    let sample = stripped.as_ref().unwrap_or(&raw);
    let hits = rank(candidates.filter_map(|row| {
        let row_slot = part(row["slot"].as_str()?)?;
        if slot.is_some_and(|slot| slot != row_slot) {
            return None;
        }
        let glyph = Glyph::from_json(&row["glyph"])?;
        let score = similarity(sample, &glyph, 0.86, 0.1);
        (score > 0.0).then_some(((canonical(row["name"].as_str()?), row_slot), score))
    }));
    if let Some((name, slot)) = unique(&hits).cloned() {
        return GearEvidence {
            identity: GearIdentity::Known,
            name: Some(name.into()),
            slot: Some(slot),
            quality,
            mark: read_marks(models, areas, shop, wanted),
        };
    }
    let icons = masked_icons(models.pixels, assets, areas.icon, raw_part, quality);
    let (identity, name, slot) = match icons {
        Icons::Pending => return GearEvidence::default(),
        Icons::MissingCrop => {
            let Some(found) = models.read("判据_装备", areas.legacy) else {
                return GearEvidence::default();
            };
            if matches!(found, "灾难之像" | "■") {
                (GearIdentity::Unknown, None, slot)
            } else {
                (GearIdentity::Known, Some(canonical(found).into()), slot)
            }
        }
        Icons::Unknown => (GearIdentity::Unknown, None, slot),
        Icons::Ambiguous => (GearIdentity::Ambiguous, None, slot),
        Icons::Names(names) => {
            let names = names
                .into_iter()
                .map(|name| canonical(internal_name(assets, name)))
                .collect::<BTreeSet<_>>();
            let agreeing = hits
                .iter()
                .filter(|((title, _), _)| names.contains(title))
                .map(|((title, slot), _)| (title, *slot))
                .collect::<Vec<_>>();
            if agreeing.len() == 1 {
                (
                    GearIdentity::Known,
                    Some(agreeing[0].0.as_str().into()),
                    Some(agreeing[0].1),
                )
            } else if hits.is_empty() && names.len() == 1 {
                (
                    GearIdentity::Known,
                    names.into_iter().next().map(GoalName::from),
                    slot,
                )
            } else {
                (GearIdentity::Ambiguous, None, slot)
            }
        }
    };
    GearEvidence {
        identity,
        name,
        slot,
        quality,
        mark: read_marks(models, areas, shop, wanted),
    }
}

fn equal(a: &Glyph, b: &Glyph) -> bool {
    a.w == b.w && a.h == b.h && a.bits() == b.bits()
}

fn without_badge(shape: &Glyph) -> Option<Glyph> {
    if !(21..=27).contains(&shape.h) || shape.w < 44 {
        return None;
    }
    let columns = shape.columns();
    let [(.., end), (start, right)] = columns.get(columns.len().checked_sub(2)?..)? else {
        return None;
    };
    let width = right - start;
    if !(21..=26).contains(&width) || *end < 18 || start - end < 8 {
        return None;
    }
    let density: Vec<_> = shape
        .bits()
        .chunks_exact(shape.w)
        .map(|row| row[*start..*right].iter().filter(|&&b| b == b'1').count())
        .collect();
    if density.iter().max().copied().unwrap_or(0) < width - 2
        || (density.iter().sum::<usize>() as f64) < (shape.h * width) as f64 * 0.66
        || (*density.first()?.max(density.last()?)) as f64 > width as f64 * 0.55
    {
        return None;
    }
    shape.slice_columns(0, *end)
}

fn part(name: &str) -> Option<GearSlot> {
    match name {
        "武器" => Some(GearSlot::Weapon),
        "防具" => Some(GearSlot::Armor),
        "饰品" | "飾品" => Some(GearSlot::Accessory),
        _ => None,
    }
}

fn quality(name: &str) -> Option<GearQuality> {
    match name {
        "普通" => Some(GearQuality::Common),
        "稀有" => Some(GearQuality::Rare),
        "传说" | "傳說" => Some(GearQuality::Legendary),
        "神话" | "神話" => Some(GearQuality::Mythic),
        _ => None,
    }
}

fn classify_quality(pixels: Pixels<'_>, area: Rect) -> Option<GearQuality> {
    let crop = pixels.crop(area)?;
    let mut slots = [0; 3];
    let mut total = 0;
    for y in (0..area.h).step_by(2) {
        for x in (0..area.w).step_by(2) {
            let [r, g, b] = crop.rgb(x, y).map(f64::from);
            let high = r.max(g).max(b);
            let delta = high - r.min(g).min(b);
            if high < 102.0 || delta / high < 0.35 {
                continue;
            }
            total += 1;
            let h = 60.0
                * if high == r {
                    ((g - b) / delta).rem_euclid(6.0)
                } else if high == g {
                    (b - r) / delta + 2.0
                } else {
                    (r - g) / delta + 4.0
                };
            for (index, (lo, hi)) in [(180.0, 235.0), (20.0, 65.0), (250.0, 310.0)]
                .into_iter()
                .enumerate()
            {
                slots[index] += usize::from((lo..=hi).contains(&h));
            }
        }
    }
    slots
        .into_iter()
        .zip([
            GearQuality::Rare,
            GearQuality::Legendary,
            GearQuality::Mythic,
        ])
        .find_map(|(count, quality)| (count >= 16 && count * 100 >= total * 55).then_some(quality))
}

fn rank<K: Ord>(hits: impl Iterator<Item = (K, f64)>) -> Vec<(K, f64)> {
    let mut scores: BTreeMap<K, f64> = BTreeMap::new();
    for (key, score) in hits {
        let best = scores.entry(key).or_default();
        *best = best.max(score);
    }
    let mut scored: Vec<_> = scores.into_iter().collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored
}

fn unique<K>(hits: &[(K, f64)]) -> Option<&K> {
    let (name, score) = hits.first()?;
    (score - hits.get(1).map_or(0.0, |(_, score)| *score) >= 0.05).then_some(name)
}

enum Icons<'a> {
    Pending,
    MissingCrop,
    Unknown,
    Ambiguous,
    Names(Vec<&'a str>),
}

fn masked_icons<'a>(
    pixels: Pixels<'_>,
    assets: &'a Assets,
    area: Rect,
    slot: &str,
    observed_quality: Option<GearQuality>,
) -> Icons<'a> {
    let Some(crop) = pixels.crop(area) else {
        return Icons::MissingCrop;
    };
    let first = crop.rgb(0, 0);
    if !(0..area.h).any(|y| (0..area.w).any(|x| crop.rgb(x, y) != first)) {
        return Icons::Pending;
    }
    let Some(Asset::EquipmentIcons(icons)) = assets.entries.get("equipment_icons.json") else {
        return Icons::Unknown;
    };
    let scores = rank(
        icons
            .groups
            .iter()
            .enumerate()
            .filter_map(|(index, group)| {
                if part(slot).is_some()
                    && !group["slots"].as_array()?.iter().any(|value| value == slot)
                {
                    return None;
                }
                let points = group["points"].as_array()?;
                let budget = points.len() as u64 * 3 * 25 * 25;
                let mut error = 0u64;
                for point in points {
                    let p = point.as_array()?;
                    let [x, y, r, g, b] =
                        <[&Value; 5]>::try_from(p.iter().collect::<Vec<_>>()).ok()?;
                    let pixel = crop.rgb(x.as_i64()? as i32, y.as_i64()? as i32);
                    for (observed, target) in pixel.into_iter().zip([r, g, b]) {
                        error +=
                            u64::from(u64::from(observed).abs_diff(target.as_u64()?) as u16).pow(2);
                    }
                    if error > budget {
                        return None;
                    }
                }
                (!points.is_empty()).then(|| {
                    (
                        index,
                        1.0 - (error as f64 / (points.len() * 3) as f64).sqrt() / 255.0,
                    )
                })
            }),
    );
    let Some(&index) = unique(&scores) else {
        return if scores.is_empty() {
            Icons::Unknown
        } else {
            Icons::Ambiguous
        };
    };
    let group = &icons.groups[index];
    let Some(names) = group["names"].as_array() else {
        return Icons::Unknown;
    };
    let names = names
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| {
            observed_quality.is_none_or(|seen| {
                group["qualities"][*name].as_str().and_then(quality) == Some(seen)
            })
        })
        .collect::<Vec<_>>();
    if names.is_empty() {
        Icons::Unknown
    } else {
        Icons::Names(names)
    }
}

fn internal_name<'a>(assets: &'a Assets, visible: &'a str) -> &'a str {
    let Some(Asset::Controls(schema)) = assets.entries.get("controls.json") else {
        return visible;
    };
    schema
        .iter()
        .filter_map(|row| row.equipment.as_ref())
        .filter_map(|setup| setup["items"].as_array())
        .flatten()
        .find(|row| row["name"] == visible)
        .and_then(|row| row["id"].as_str())
        .unwrap_or(visible)
}

fn read_marks(
    models: &mut LimitedModels<'_>,
    areas: GearAreas,
    shop: bool,
    wanted: &[GoalName],
) -> EngravingRead {
    if wanted.is_empty() {
        return EngravingRead::Unchecked;
    }
    let mut names = Vec::new();
    let mut unread = false;
    let mut symbols = [None; 2];
    if models.items.is_some() {
        symbols = areas.runes.map(|area| models.read("判据_装备刻符", area));
    }
    for (index, (symbol_area, mark_area)) in areas.runes.into_iter().zip(areas.marks).enumerate() {
        let Some(symbol) = (if models.items.is_some() {
            symbols[index]
        } else {
            models.read("判据_装备刻符", symbol_area)
        }) else {
            return EngravingRead::Unread;
        };
        let model = match symbol {
            "光刻" => "判据_装备光刻文",
            "暗刻" => "判据_装备暗刻文",
            _ => "",
        };
        if model.is_empty() {
            unread |= shop && symbol == "■" && !empty_detail_rune(models.pixels, symbol_area);
            continue;
        }
        if let Some(items) = models.items {
            use sugar_core::power_handlers::MarkFamily;
            let family = if symbol == "光刻" {
                MarkFamily::Light
            } else {
                MarkFamily::Dark
            };
            let next_mark = index == 0 && matches!(symbols[1], Some("光刻" | "暗刻"));
            let area = mark_ocr_area(mark_area, next_mark);
            if let Some(id) = items.gear_effect(models.pixels, area, Some(family), true)
                && let Some(name) = engraving_name(models.assets, id, wanted)
            {
                names.push(GoalName::from(name));
            } else {
                unread = true;
            }
            continue;
        }
        let Some(mark) = models.read(model, mark_area) else {
            return EngravingRead::Unread;
        };
        if mark == "■" {
            unread = true;
            continue;
        }
        let mark = GoalName::from(mark);
        if wanted.first() == Some(&mark) {
            return EngravingRead::Known(mark);
        }
        names.push(mark);
    }
    if let Some(name) = wanted.iter().find(|name| names.contains(name)) {
        EngravingRead::Known(name.clone())
    } else if unread {
        EngravingRead::Unread
    } else if let Some(name) = names.into_iter().next() {
        EngravingRead::Known(name)
    } else {
        EngravingRead::Blank
    }
}

fn mark_ocr_area(mark_area: Area, next_mark: bool) -> Rect {
    let area = area_rect(mark_area);
    rect(
        area.x - 26,
        area.y - 5,
        area.w + 56,
        if next_mark { 26 } else { 55 },
    )
}

fn empty_detail_rune(pixels: Pixels<'_>, area: Area) -> bool {
    let area = area_rect(area);
    pixels.crop(area).is_some_and(|crop| {
        (0..area.h).all(|y| {
            (0..area.w).all(|x| {
                let [r, g, b] = crop.rgb(x, y);
                r.max(g).max(b) >= 20 && b.saturating_sub(r.min(g)) < 35
            })
        })
    })
}

fn card_selected(pixels: Pixels<'_>, actor: i32) -> Option<bool> {
    let colors = [(544, 180), (544, 250), (1151, 182), (1151, 251)]
        .into_iter()
        .map(|(x, y)| pixels.absolute(x, y + 160 * actor))
        .collect::<Option<Vec<_>>>()?;
    Some(colors.into_iter().all(|[r, g, b]| {
        r >= 220 && g >= 180 && (100..=215).contains(&b) && r.saturating_sub(b) >= 30
    }))
}

fn equipment_selected(pixels: Pixels<'_>, actor: i32) -> Option<bool> {
    for (x, y) in [
        (782, 147),
        (777, 180),
        (777, 250),
        (778, 277),
        (1205, 180),
        (1205, 250),
        (1205, 277),
        (1202, 283),
    ] {
        let [r, g, b] = pixels.absolute(x, y + 160 * actor)?;
        if r < 220 || g < 180 || b < 100 || r.saturating_sub(b) < 30 {
            return Some(false);
        }
    }
    Some(true)
}

fn paid_confirm(pixels: Pixels<'_>) -> Option<bool> {
    let mut hits = 0;
    for (x, y) in [(665, 650), (965, 650), (665, 690), (965, 690)] {
        let [r, g, b] = pixels.absolute(x, y)?;
        hits += u8::from(r > 190 && (75..=190).contains(&g) && b < 100);
    }
    Some(hits >= 3)
}

fn refine_colors(pixels: Pixels<'_>) -> bool {
    [(850, 650), (850, 690), (985, 670)]
        .into_iter()
        .all(|(x, y)| {
            pixels.absolute(x, y).is_some_and(|[r, g, b]| {
                r > 140 && r.saturating_sub(g) > 40 && r.saturating_sub(b) > 30
            })
        })
}

fn mandatory(pixels: Pixels<'_>, assets: &Assets, ready: Option<bool>) -> bool {
    let Some(mask) = assets.entry().patterns.get("cardRecipientFreeLive") else {
        return false;
    };
    let header = mask
        .iter()
        .filter_map(|row| {
            let x = row[0].as_i64()? as i32;
            let y = row[1].as_i64()? as i32;
            (y < 120).then_some(MaskPoint {
                x,
                y,
                on: row[2] == 1,
                cut: row[3].as_u64().map(|n| n as u8),
            })
        })
        .collect::<Vec<_>>();
    let colors = |points: &[(i32, i32, [u8; 3])]| {
        points.iter().all(|&(x, y, expected)| {
            pixels.absolute(x, y).is_some_and(|rgb| {
                rgb.into_iter()
                    .zip(expected)
                    .all(|(got, expected)| got.abs_diff(expected) <= 24)
            })
        })
    };
    !header.is_empty()
        && pixels.mask(&header, 190, 0, 0, true)
        && colors(&[
            (815, 659, [56, 56, 58]),
            (915, 670, [58, 57, 59]),
            (981, 676, [62, 60, 66]),
        ])
        && (ready == Some(true)
            || colors(&[
                (1050, 650, [195; 3]),
                (1050, 690, [195; 3]),
                (1248, 690, [195; 3]),
            ]))
}

fn empty_actors(pixels: Pixels<'_>, assets: &Assets, slot: GearSlot) -> Option<[bool; 3]> {
    let part_name = match slot {
        GearSlot::Weapon => "武器",
        GearSlot::Armor => "防具",
        GearSlot::Accessory => "饰品",
    };
    let pattern = assets
        .private()
        .equipment_slots
        .get("patterns")?
        .get(part_name)?;
    let num = |key| pattern[key].as_i64().map(|value| value as i32);
    let (x, y, w, h) = (num("x")?, num("y")?, num("w")?, num("h")?);
    let mut result = [false; 3];
    for (actor, matched) in result.iter_mut().enumerate() {
        let crop = pixels.crop(rect(x, y + 160 * actor as i32, w, h))?;
        let bits = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let [r, g, b] = crop.rgb(x, y);
                let low = r.min(g).min(b);
                low >= 75 && r.max(g).max(b) - low <= 25
            })
            .collect::<Vec<_>>();
        *matched = pattern["masks"]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .any(|mask| {
                let expected = mask.bytes().filter(|&b| b == b'1').count();
                let (hits, extra) = bits.iter().copied().zip(mask.bytes()).fold(
                    (0, 0),
                    |(hits, extra), (on, byte)| {
                        (
                            hits + usize::from(on && byte == b'1'),
                            extra + usize::from(on && byte == b'0'),
                        )
                    },
                );
                hits * 100 >= expected * 94 && extra * 4 <= (24 * 4).max(expected)
            });
    }
    Some(result)
}

fn exact_or_unique_title(
    pixels: Pixels<'_>,
    area: Rect,
    rows: &[Value],
    locale: Option<&str>,
    ink: impl Fn([u8; 3]) -> bool,
    threshold: f64,
) -> Option<String> {
    let actual = Glyph::sample(pixels, area, ink)?;
    let rows = rows.iter().filter(|row| uses_locale(row, locale, "zh-CN"));
    let hits = rank(rows.filter_map(|row| {
        let name = row["name"].as_str()?.to_owned();
        let model = Glyph::from_json(&row["glyph"])?;
        let score = similarity(&actual, &model, 0.86, 0.1);
        (score >= threshold).then_some((name, score))
    }));
    unique(&hits).cloned()
}

fn desire_name(pixels: Pixels<'_>, assets: &Assets, locale: Option<&str>) -> Option<GoalName> {
    let Asset::Desire(data) = assets.entries.get("desire_data.json")? else {
        return None;
    };
    let crop = pixels.crop(rect(202, 181, 198, 30))?;
    let blue = |x, y| {
        let [r, g, b] = crop.rgb(x, y);
        b >= 231 && g >= 170 && b.saturating_sub(r) >= 36 && g.saturating_sub(r) >= 16
    };
    let left = (0..198).find(|&x| (0..30).any(|y| blue(x, y)))?;
    let right = (0..198).rfind(|&x| (0..30).any(|y| blue(x, y)))?;
    let top = (0..30).find(|&y| (left..=right).any(|x| blue(x, y)))?;
    let bottom = (0..30).rfind(|&y| (left..=right).any(|x| blue(x, y)))?;
    let (w, h) = (right - left + 1, bottom - top + 1);
    let target_w = [
        (44, 54, 48),
        (68, 82, 72),
        (94, 111, 96),
        (116, 137, 120),
        (140, 164, 144),
    ]
    .into_iter()
    .find_map(|(lo, hi, w_out)| (lo..=hi).contains(&w).then_some(w_out))?;
    if left > 12 || right == 197 || !(21..=27).contains(&h) {
        return None;
    }
    let sample = Glyph::from_mask(target_w, 24, |x, y| {
        let src = |axis, old, new| {
            ((axis as f64 + 0.5) * f64::from(old) / f64::from(new) - 0.5)
                .clamp(0.0, f64::from(old - 1))
        };
        let (sx, sy) = (src(x, w, target_w as i32), src(y, h, 24));
        let (ix, iy) = (sx.floor() as i32, sy.floor() as i32);
        let (fx, fy) = (sx.fract(), sy.fract());
        let at = |dx, dy| {
            f64::from(u8::from(blue(
                left + ix.saturating_add(dx).min(w - 1),
                top + iy.saturating_add(dy).min(h - 1),
            )))
        };
        (at(0, 0) * (1.0 - fx) + at(1, 0) * fx) * (1.0 - fy)
            + (at(0, 1) * (1.0 - fx) + at(1, 1) * fx) * fy
            >= 0.5
    });
    let ranked = rank(
        data.card_names
            .iter()
            .filter(|row| {
                uses_locale(row, locale, "zh-CN") || uses_locale(row, Some("zh-CN"), "zh-CN")
            })
            .filter_map(|row| {
                let name = row["name"].as_str()?;
                let glyph = Glyph::from_json(&row["glyph"])?;
                let score = similarity(&sample, &glyph, 0.8, 0.15);
                (score >= 0.82).then_some((name, score))
            }),
    );
    unique(&ranked).map(|name| GoalName::from(*name))
}

fn memory_title(pixels: Pixels<'_>, assets: &Assets, locale: Option<&str>) -> Option<GoalName> {
    let Asset::Objects(objects) = assets.entries.get("object_data.json")? else {
        return None;
    };
    let area = rect(204, 182, 185, 29);
    let gold =
        |[r, g, b]: [u8; 3]| white([r, g, b]) || r >= 230 && g >= 200 && (55..=170).contains(&b);
    exact_or_unique_title(pixels, area, &objects.memories, locale, white, 1.0)
        .or_else(|| exact_or_unique_title(pixels, area, &objects.memories, locale, gold, 1.0))
        .map(GoalName::from)
}

pub(crate) fn gear_engraving_page(pixels: Pixels<'_>, data: &sugar_assets::DataMap) -> bool {
    let watch = |name| {
        data["groups"][name].as_array().is_some_and(|groups| {
            groups.iter().any(|row| {
                color_points(row)
                    .is_some_and(|points| pixels.group(&points, 0, 0, exact_search()) == Some(true))
            })
        })
    };
    watch("page") && !watch("reforge") && !watch("reforgeConfirm")
}

fn engraving_evidence(
    pixels: Pixels<'_>,
    assets: &Assets,
    actor: GoalActor,
    locale: Option<&str>,
    wanted: &[GoalName],
    items: Option<ItemReader<'_>>,
) -> GearEngravingEvidence {
    let data = &assets.private().gear_engraving_flow;
    if !gear_engraving_page(pixels, data) {
        return GearEngravingEvidence::default();
    }
    let offset = match actor {
        GoalActor::Top => 0,
        GoalActor::Middle => 1,
        GoalActor::Bottom => 2,
    };
    let actor_top = data["actorTop"][offset].as_i64().unwrap_or(0) as i32;
    let height = data["slotHeight"].as_i64().unwrap_or(0) as i32;
    let slots = ["weapon", "armor", "accessory"]
        .map(|key| engraving_slot(pixels, &data["slots"][key], actor_top, height));
    let mut rows = Vec::new();
    let mut unread = false;
    if let Some(texts) = data["visualEffects"].as_array() {
        for index in 0..3 {
            let y = 212 + index * 110;
            if let Some(items) = items {
                let midpoint = 256 + index * 120;
                if let Some(id) = items.gear_effect(
                    pixels,
                    rect(155, midpoint - 30, 445, 62),
                    engraving_badge_family(pixels, midpoint),
                    false,
                ) && let Some(name) = engraving_name(assets, id, wanted)
                {
                    rows.push(EngravingOption {
                        name: name.into(),
                        x: 383,
                        y: (y + 55) as u16,
                    });
                } else {
                    unread = true;
                }
                continue;
            }
            let actual = Glyph::sample(pixels, rect(155, y, 457, 110), title_ink);
            let mut hits = texts
                .iter()
                .filter(|row| uses_locale(row, locale, "common"))
                .filter(|row| {
                    actual
                        .as_ref()
                        .zip(Glyph::from_json(&row["glyph"]))
                        .is_some_and(|(actual, goal)| equal(actual, &goal))
                })
                .filter_map(|row| Some((row["effectId"].as_str()?, row["name"].as_str())))
                .collect::<Vec<_>>();
            hits.sort_unstable_by_key(|(id, _)| *id);
            hits.dedup_by_key(|(id, _)| *id);
            let [(id, legacy)] = hits.as_slice() else {
                unread = true;
                continue;
            };
            let name = added_effect(id)
                .filter(|name| wanted.iter().any(|wanted| wanted.as_str() == *name))
                .or(*legacy);
            if let Some(name) = name {
                rows.push(EngravingOption {
                    name: name.into(),
                    x: 383,
                    y: (y + 55) as u16,
                });
                if wanted.first().is_some_and(|target| target.as_str() == name) {
                    unread = false;
                    break;
                }
            }
        }
    }
    GearEngravingEvidence {
        slots,
        options: (!unread).then(|| rows.clone()),
        partial_options: rows,
        ready: crate::flash::confirm(pixels),
        confirm_timed_out: false,
    }
}

fn engraving_badge_family(
    pixels: Pixels<'_>,
    y: i32,
) -> Option<sugar_core::power_handlers::MarkFamily> {
    use sugar_core::power_handlers::MarkFamily;
    let marks = [(-13, -3), (5, -5), (-5, 5)].map(|(dx, dy)| pixels.absolute(106 + dx, y + dy));
    let [Some(a), Some(b), Some(c)] = marks else {
        return None;
    };
    let colors = [a, b, c];
    if colors
        .iter()
        .all(|&[r, g, b]| b.saturating_sub(r) >= 30 && b.saturating_sub(g) >= 38)
    {
        Some(MarkFamily::Dark)
    } else if colors
        .iter()
        .all(|&[r, g, b]| r.saturating_sub(g) >= 15 && g.saturating_sub(b) >= 36)
    {
        Some(MarkFamily::Light)
    } else {
        None
    }
}

fn exact_search() -> Search {
    Search {
        dx: 0.0,
        dy: 0.0,
        rate: 1.0,
        precision: 0.97,
    }
}

fn color_points(row: &Value) -> Option<Vec<ColorPoint>> {
    row.as_array()?
        .iter()
        .map(|point| {
            let position = point.get("rawXY").or_else(|| point.get("rawOffset"))?;
            Some(ColorPoint {
                x: position[0].as_i64()? as i32,
                y: position[1].as_i64()? as i32,
                color: Color::parse(point["rawColor"].as_str()?, ColorOrder::Bgr).ok()?,
            })
        })
        .collect()
}

fn engraving_slot(pixels: Pixels<'_>, data: &Value, top: i32, height: i32) -> EngravableSlot {
    let Some(points) = color_points(&data["points"]) else {
        return EngravableSlot::Unread;
    };
    let Some(anchor) = points.first() else {
        return EngravableSlot::Unread;
    };
    let (Some(lo), Some(hi)) = (data["xRange"][0].as_i64(), data["xRange"][1].as_i64()) else {
        return EngravableSlot::Unread;
    };
    let mut masked = false;
    for y in top..=top + height {
        for x in lo as i32..=hi as i32 {
            let Some(color) = pixels.absolute(x, y) else {
                masked = true;
                continue;
            };
            if anchor.color.matches(color, 0.97)
                && pixels.group(&points, 719 - y, x, exact_search()) == Some(true)
            {
                return EngravableSlot::Available(x as u16, y as u16);
            }
        }
    }
    if masked {
        EngravableSlot::Unread
    } else {
        EngravableSlot::Unavailable
    }
}

fn engraving_name<'a>(assets: &'a Assets, id: &str, wanted: &[GoalName]) -> Option<&'a str> {
    let data = &assets.private().gear_engraving_flow;
    let names = data["texts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            row["id"]
                .as_str()
                .is_some_and(|key| key.rsplit('@').next() == Some(id))
        })
        .chain(
            data["visualEffects"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|row| row["effectId"] == id && uses_locale(row, Some("zh-CN"), "common")),
        )
        .filter_map(|row| row["name"].as_str())
        .collect::<BTreeSet<_>>();
    match added_effect(id) {
        Some(name) if wanted.iter().any(|wanted| wanted.as_str() == name) => Some(name),
        _ if names.len() == 1 => names.first().copied(),
        _ if names.is_empty() => added_effect(id),
        _ => None,
    }
}

fn added_effect(id: &str) -> Option<&'static str> {
    Some(match id.rsplit('@').next()? {
        "rr_lux_01" => "开局固伤",
        "rr_lux_02" => "减计数弱化",
        "rr_lux_04" => "出牌推迟",
        "rr_lux_05" => "破盾固伤",
        "rr_lux_07" => "低计数固伤",
        "rr_lux_08" => "低计数弱化",
        "rr_lux_09" => "保留护盾",
        "rr_lux_11" => "受击减益",
        "rr_lux_12" => "迅捷后增伤",
        "rr_lux_13" => "击破推迟",
        "rr_lux_14" | "rr_umbra_14" => "光刻增加",
        "rr_lux_15" | "rr_umbra_15" => "暗刻增加",
        "rr_lux_17" => "连接共鸣",
        "rr_umbra_01" => "双弃抽安息",
        "rr_umbra_02" => "丢安息抽牌",
        "rr_umbra_03" => "安息增伤",
        "rr_umbra_06" => "弃牌后增伤",
        "rr_umbra_09" => "减益固伤",
        "rr_umbra_10" => "额外攻击士气",
        "rr_umbra_11" => "受击丢安息",
        "rr_umbra_12" => "丢先导启动",
        "rr_umbra_13" => "堆墓士气",
        "rr_umbra_16" => "耗墓增伤",
        _ => return None,
    })
}

pub fn equipment_refresh(
    pixels: Pixels<'_>,
    provider: Option<&dyn OcrProvider>,
) -> FreeEquipmentRefresh {
    let blue = |x, y| {
        pixels
            .absolute(x, y)
            .map(|[r, g, b]| b >= 160 && b.saturating_sub(r) >= 45 && b.saturating_sub(g) >= 20)
    };
    let mut hits = 0;
    for y in (620..701).step_by(10) {
        for x in (100..996).step_by(15) {
            let Some(seen) = blue(x, y) else {
                return FreeEquipmentRefresh::Unread;
            };
            hits += usize::from(seen);
        }
    }
    if hits < 4 {
        return FreeEquipmentRefresh::Unavailable;
    }
    let Some(OcrResult::Text(rows)) =
        provider.and_then(|provider| OcrProbe::FreeEquipmentRefresh.read(pixels, provider))
    else {
        return FreeEquipmentRefresh::Unread;
    };
    let targets: Vec<_> = rows
        .iter()
        .filter(|line| line.text.contains("刷新"))
        .collect();
    if targets.is_empty() {
        return FreeEquipmentRefresh::Unavailable;
    }
    let [row] = targets.as_slice() else {
        return FreeEquipmentRefresh::Unread;
    };
    let Some([l, t, r, b]) = row.rect else {
        return FreeEquipmentRefresh::Unread;
    };
    if !(0.0 <= l && l < r && r <= 900.0 && 0.0 <= t && t < b && b <= 100.0) {
        return FreeEquipmentRefresh::Unread;
    }
    let empty = rows.iter().any(|line| {
        line.rect.is_some_and(|rect| (rect[0] - l).abs() < 180.0)
            && line.text.split_once('/').is_some_and(|(before, after)| {
                before
                    .trim_end()
                    .chars()
                    .rev()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    == "0"
                    && after.trim_start().starts_with(|c: char| c.is_ascii_digit())
            })
    });
    if empty {
        return FreeEquipmentRefresh::Unavailable;
    }
    let mut hits = 0;
    for y in ((t + 604.0).round() as i32).max(610)..((b + 626.0).round() as i32).min(710) {
        for x in ((l + 86.0).round() as i32).max(96)..((r + 106.0).round() as i32).min(996) {
            if let Some(value) = blue(x, y) {
                hits += usize::from(value);
            } else {
                return FreeEquipmentRefresh::Unread;
            }
        }
    }
    if hits < 4 {
        FreeEquipmentRefresh::Unread
    } else {
        FreeEquipmentRefresh::Available(LogicalPoint::new(
            ((l + r) / 2.0 + 96.0).round() as u16,
            ((t + b) / 2.0 + 610.0).round() as u16,
        ))
    }
}
