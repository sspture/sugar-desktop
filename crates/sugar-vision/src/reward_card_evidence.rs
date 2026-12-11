//! Frame-local card evidence from pinned pixels, DSC models, and an optional S1 OCR provider.
use crate::{
    Config, Glyph, OcrProbe, OcrProvider, OcrResult, Pixels, Recognition, Recognizer, Rect,
    RgbaFrame, flash, item_ocr::ItemReader, similarity,
};
use serde_json::Value;
use sugar_assets::{Asset, Assets, PrivateScenes};
use sugar_core::{
    DestinyEntry, DestinyName, DestinyScoring, GoalName, LogicalPoint, PageId,
    opening_neutral::NeutralCatalog,
    reward_cards::{CardIdentity, CardsEvidence, DeckCard, DeckCardId, DeckEvidence, DestinySlot},
    reward_flow::RemovalModal,
};

const CENTERS: [i32; 4] = [541, 754, 965, 1177];
const COPY_ANCHORS: [i32; 5] = [531, 209, 853, 370, 692];
const FATE_ANCHORS: [i32; 3] = [639, 325, 953];

impl Recognizer<'_> {
    pub(crate) fn read_opening_destiny_ocr(
        &self,
        pixels: Pixels<'_>,
        config: &Config,
        ocr: &dyn OcrProvider,
        slots: &mut [DestinySlot; 3],
    ) {
        let Some(Asset::Reference(reference)) = self.rule_assets().entries.get("reference.json")
        else {
            return;
        };
        let Some(names) = reference.data.get("命运项矩阵").and_then(Value::as_array) else {
            return;
        };
        let mut eval = self.rule_eval(pixels, config);
        *slots = FATE_ANCHORS.map(|x| match eval.probe("判据_选赠命运存在", &[640, x]) {
            Some(1) => {
                let name = crate::entry_ocr::line(
                    pixels,
                    ocr,
                    crate::OcrSite::DestinyTitle,
                    rect(x - 64, 379, 128, 32),
                )
                .filter(|text| {
                    names
                        .iter()
                        .filter_map(destiny_entry_name)
                        .any(|name| name == text)
                })
                .map(DestinyName::from);
                DestinySlot::Present(name)
            }
            Some(_) => DestinySlot::Empty,
            None => DestinySlot::Unread,
        });
    }
}
const OPENING_TITLES: [Rect; 3] = [
    Rect {
        x: 281,
        y: 207,
        w: 180,
        h: 32,
    },
    Rect {
        x: 575,
        y: 207,
        w: 180,
        h: 32,
    },
    Rect {
        x: 869,
        y: 207,
        w: 180,
        h: 32,
    },
];

pub(crate) fn opening_other_titles(
    pixels: Pixels<'_>,
    catalog: &NeutralCatalog,
    offered: &[CardIdentity; 3],
    provider: &dyn OcrProvider,
) -> [Option<GoalName>; 3] {
    std::array::from_fn(|i| {
        if offered[i] != CardIdentity::Unmatched {
            return None;
        }
        let mut names = read_card_names(pixels, OPENING_TITLES[i], provider)?;
        names.retain(|name| catalog.pool_titles.contains(name));
        (names.len() == 1).then(|| GoalName::from(names.into_iter().next().expect("one title")))
    })
}

pub(crate) fn event_card_recipient(
    pixels: Pixels<'_>,
    catalog: &NeutralCatalog,
    provider: Option<&dyn OcrProvider>,
) -> Option<GoalName> {
    let region = rect(205, 178, 209, 35);
    let glyph = Glyph::sample(pixels, region, |[r, g, b]| {
        r >= 226 && g >= 172 && b < 181 && g.saturating_sub(b) >= 25
    })?;
    let mut exact = catalog.event_cards.iter().filter(|(_, card)| {
        card.recipient_glyph.as_ref().is_some_and(|known| {
            glyph.w == known.w as usize
                && glyph.h == known.h as usize
                && glyph.ink_count() == known.count as usize
                && glyph.bits() == known.mask.as_bytes()
        })
    });
    if let Some((name, _)) = exact.next().filter(|_| exact.next().is_none()) {
        return Some(GoalName::from(name.as_str()));
    }
    let names = read_card_names(pixels, region, provider?)?;
    if names.len() != 1 {
        return None;
    }
    names
        .into_iter()
        .next()
        .filter(|name| catalog.event_cards.contains_key(name))
        .map(GoalName::from)
}

fn read_card_names(
    pixels: Pixels<'_>,
    area: Rect,
    provider: &dyn OcrProvider,
) -> Option<std::collections::BTreeSet<String>> {
    if Glyph::sample(pixels, area, |rgb| {
        rgb.into_iter().any(|value| value >= 175)
    })?
    .ink_count()
        < 20
    {
        return None;
    }
    let OcrResult::Text(lines) = OcrProbe::EventTitle(area).read(pixels, provider)? else {
        return None;
    };
    Some(
        lines
            .into_iter()
            .map(|line| line.text.split_whitespace().collect::<String>())
            .filter(|name| !name.is_empty())
            .collect(),
    )
}

fn destiny_entry_name(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| value.get(0)?.as_str())
}

pub fn destiny_scoring(assets: &Assets) -> Option<DestinyScoring> {
    let Asset::Reference(reference) = assets.entries.get("reference.json")? else {
        return None;
    };
    let prices = reference.data.get("命运价矩阵")?.as_array()?;
    let read_prices = |index: usize| -> Option<[f64; 10]> {
        let row = prices.get(index)?.as_array()?;
        let mut out = [0.0; 10];
        for (slot, value) in out.iter_mut().zip(row).skip(1) {
            *slot = value.as_f64()?;
        }
        Some(out)
    };
    let names = reference.data.get("命运项矩阵")?.as_array()?;
    let quantities = reference.data.get("命运量矩阵")?.as_array()?;
    if names.len() != quantities.len() {
        return None;
    }
    let entries = names
        .iter()
        .zip(quantities)
        .map(|(name, quantities)| {
            let name = destiny_entry_name(name)?;
            let quantities = quantities
                .as_array()?
                .iter()
                .take(10)
                .map(Value::as_f64)
                .collect::<Option<Vec<_>>>()?
                .try_into()
                .ok()?;
            Some(DestinyEntry {
                name: DestinyName::from(name),
                quantities,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(DestinyScoring {
        prices: [read_prices(0)?, read_prices(1)?],
        entries,
    })
}

impl Recognizer<'_> {
    pub fn card_reward_evidence(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        ocr: Option<&dyn OcrProvider>,
    ) -> CardsEvidence {
        self.card_reward_with_items(image, config, result, ocr, self.item_reader(ocr, config))
    }

    pub(crate) fn card_reward_with_items(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        ocr: Option<&dyn OcrProvider>,
        items: Option<ItemReader<'_>>,
    ) -> CardsEvidence {
        let mut out = CardsEvidence::default();
        if !result.frame.known || result.frame.incomplete {
            return out;
        }
        let Some(page) = PageId::from_raw(result.frame.page_id) else {
            return out;
        };
        let subtype = result.frame.subtype.unwrap_or_default();
        let pixels = self.rule_pixels(image, result);
        let assets = self.rule_assets();
        let locale = config
            .locale
            .as_deref()
            .filter(|name| matches!(*name, "zh-CN" | "zh-TW"));
        let taboo = (config.season == Some(1)).then_some(ocr).flatten();
        let private = assets.private();

        use PageId::*;
        match page {
            OpeningDestiny => {
                let mut eval = self.rule_eval(pixels, config);
                out.destiny =
                    FATE_ANCHORS.map(|x| match eval.probe("判据_选赠命运存在", &[640, x]) {
                        Some(1) => DestinySlot::Present(
                            eval.text_probe_args("判据_命运", &[640, x])
                                .map(DestinyName::from),
                        ),
                        Some(_) => DestinySlot::Empty,
                        None => DestinySlot::Unread,
                    });
            }
            CardOffer | TrainingCard => {
                let positions = if page == TrainingCard {
                    [
                        [401, 452, 253, 407],
                        [401, 452, 574, 728],
                        [401, 452, 896, 1050],
                    ]
                } else {
                    [
                        [392, 439, 285, 428],
                        [392, 439, 579, 722],
                        [392, 439, 873, 1016],
                    ]
                };
                if let Some(items) = items {
                    let areas = if page == TrainingCard {
                        [247, 569, 891].map(|left| rect(left, 191, 164, 31))
                    } else {
                        OPENING_TITLES
                    };
                    out.offered = areas.map(|area| {
                        let title = if page == CardOffer {
                            items.opening_card(pixels, area)
                        } else {
                            items.card(pixels, area)
                        };
                        title.map_or(CardIdentity::Unread, CardIdentity::Named)
                    });
                } else {
                    out.offered = positions.map(|position| {
                        match self
                            .rule_models()
                            .identify("判据_卡牌", pixels, position, locale)
                        {
                            Some(("■", _)) => CardIdentity::Unmatched,
                            Some((name, _)) => CardIdentity::Named(GoalName::from(name)),
                            None => CardIdentity::Unread,
                        }
                    });
                }
                out.confirm_ready = flash::confirm(pixels);
            }
            CharacterFlash | CharacterCopy => {
                out.confirm_ready = flash::confirm(pixels);
                if page == CharacterFlash {
                    out.actor_selected = std::array::from_fn(|i| flash_actor(pixels, i as i32));
                }
            }
            FlashList | Removal => {
                out.deck = deck(pixels, private, page, None, locale);
                out.confirm_ready = flash::confirm(pixels);
                out.flash_exit_visible =
                    (page == FlashList).then(|| exit_visible(pixels)).flatten();
                out.skip_ready = skip_ready(pixels, false);
            }
            CopyList => {
                out.confirm_ready = flash::confirm(pixels);
                match subtype {
                    0 => out.deck = deck(pixels, private, page, taboo, locale),
                    1 => {
                        let mut eval = self.rule_eval(pixels, config);
                        if let Some(pin) = pin_points(private) {
                            for (index, x) in COPY_ANCHORS.into_iter().enumerate() {
                                let recommend = eval.probe("判据_复制卡牌推荐", &[476, x]);
                                let pin = effect_pin(pixels, x + 241, 178, &pin, 1, false);
                                out.recommendations[index] = tri_or(recommend.map(|n| n == 1), pin);
                                if let Some(ocr) =
                                    taboo.filter(|_| out.recommendations[index] == Some(true))
                                {
                                    out.copy_titles[index] = taboo_title(
                                        pixels,
                                        ocr,
                                        rect(x + 42, 188, 182, 43),
                                        locale,
                                        false,
                                    );
                                }
                            }
                        }
                    }
                    2 => {
                        if let Some(ocr) = taboo {
                            out.copy_preview_title =
                                taboo_title(pixels, ocr, rect(562, 135, 230, 35), locale, false);
                        }
                    }
                    _ => {}
                }
            }
            FlashEffect | FlashEffectNext => {
                let divine = page == FlashEffectNext;
                let xs = if divine {
                    [206, 530, 854]
                } else {
                    [208, 531, 854]
                };
                let top = if divine { 137 } else { 171 };
                out.flash_visible = xs.map(|x| flash_art(pixels, x - 30, top));
                out.flash_blank_candidate = out.flash_visible == [Some(false); 3];
                out.skip_ready = skip_ready(pixels, false);
                out.meditation_skip_ready = skip_ready(pixels, true);
                if let Some(pin) = pin_points(private) {
                    let visible = out.flash_visible.contains(&Some(true));
                    let count = if divine { 6 } else { 3 };
                    for i in 0..count {
                        let y = if !divine {
                            174
                        } else if i < 3 {
                            140
                        } else {
                            160
                        };
                        out.recommendations[i] = effect_pin(
                            pixels,
                            xs[i % 3] + 244,
                            y,
                            &pin,
                            if divine { 1 } else { 2 },
                            visible,
                        );
                    }
                }
            }
            Confirmation => {
                out.flash_unique_warning =
                    self.rule_mask(pixels, "flashUniqueWarningLive", 130, true);
                if memory_limit(pixels) {
                    out.readback.removal_modal = Some(RemovalModal::MemoryLimit);
                } else if let Some(Asset::Objects(objects)) = assets.entries.get("object_data.json")
                {
                    let partial = value_map(&objects.removal_partial);
                    let skip = value_map(&objects.removal_skip);
                    let skip_glyph = if locale == Some("zh-TW") && !skip["traditional"].is_null() {
                        &skip["traditional"]
                    } else {
                        &skip
                    };
                    out.readback.removal_modal = if footer_glyph(pixels, &partial, &partial) {
                        Some(RemovalModal::Partial)
                    } else if footer_glyph(pixels, &skip, skip_glyph) {
                        Some(RemovalModal::Skip)
                    } else {
                        None
                    };
                }
            }
            Notice | ItemReceipt => {
                if let Some(Asset::Objects(objects)) = assets.entries.get("object_data.json") {
                    let glyph = value_map(&objects.removal_complete);
                    out.readback.removal_complete = locale == Some("zh-TW")
                        && footer_glyph(pixels, &glyph, &glyph["traditional"])
                        || footer_glyph(pixels, &glyph, &glyph);
                }
                if page == Notice
                    && !matches!(
                        result.title.as_str(),
                        "图鉴解锁提示"
                            | "探索记录解锁提示"
                            | "征服新难度提示"
                            | "法典坐标提示"
                            | "获得物主命运提示"
                            | "卡牌闪光结果"
                    )
                {
                    out.readback.copy_notice = copy_notice(pixels, assets, locale);
                    if out.readback.copy_notice
                        && let Some(ocr) = taboo
                    {
                        out.readback.notice_name =
                            taboo_title(pixels, ocr, rect(565, 142, 215, 37), locale, false);
                    }
                }
            }
            TabooOffer => {
                out.confirm_ready = flash::confirm(pixels);
                if let Some(ocr) = taboo {
                    out.taboo_offer = [135, 730]
                        .map(|x| taboo_title(pixels, ocr, rect(x, 170, 230, 43), locale, true));
                }
            }
            _ => {}
        }
        out
    }
}

fn tri_or(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    if a == Some(true) || b == Some(true) {
        Some(true)
    } else if a.is_none() || b.is_none() {
        None
    } else {
        Some(false)
    }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn value_map(map: &sugar_assets::DataMap) -> Value {
    Value::Object(
        map.iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

fn bright(color: [u8; 3], threshold: u8) -> bool {
    color.into_iter().all(|v| v >= threshold)
}

fn flash_actor(pixels: Pixels<'_>, actor: i32) -> Option<bool> {
    let x = 313 + 327 * actor;
    for (dx, y) in [(0, 100), (0, 115), (142, 200), (142, 395)] {
        let [r, g, _] = pixels.absolute(x + dx, y)?;
        if r < 205 || g < 190 {
            return Some(false);
        }
    }
    Some(true)
}

fn flash_art(pixels: Pixels<'_>, left: i32, top: i32) -> Option<bool> {
    let crop = pixels.crop(rect(left, top, 270, 78))?;
    let mut colored = 0;
    for y in (0..78).step_by(8) {
        for x in (0..270).step_by(8) {
            let color = crop.rgb(x, y);
            let max = color.into_iter().max()?;
            let min = color.into_iter().min()?;
            colored += u8::from(max >= 50 && max - min >= 30);
            if colored >= 8 {
                return Some(true);
            }
        }
    }
    Some(false)
}

fn skip_ready(pixels: Pixels<'_>, right: bool) -> Option<bool> {
    let samples: &[(i32, i32, bool)] = if right {
        &[
            (1077, 650, true),
            (1245, 650, true),
            (1161, 670, true),
            (1077, 689, true),
            (1245, 689, true),
            (1090, 670, false),
        ]
    } else {
        &[
            (814, 650, true),
            (1009, 650, true),
            (913, 670, true),
            (814, 689, true),
            (1009, 689, true),
            (830, 670, false),
            (968, 666, false),
            (1012, 670, true),
        ]
    };
    let area = if right {
        rect(1062, 643, 201, 55)
    } else {
        rect(808, 645, 220, 50)
    };
    pixels.crop(area)?;
    for &(x, y, light) in samples {
        let color = pixels.absolute(x, y)?;
        if if light {
            !bright(color, 230)
        } else {
            !color.into_iter().all(|v| (70..=140).contains(&v))
        } {
            return Some(false);
        }
    }
    Some(true)
}

fn exit_visible(pixels: Pixels<'_>) -> Option<bool> {
    for y in (646..701).step_by(3) {
        for x in (90..1000).step_by(3) {
            if let Some(color) = pixels.absolute(x, y)
                && bright(color, 175)
            {
                return Some(true);
            }
        }
    }
    Some(false)
}

fn pin_points(private: &PrivateScenes) -> Option<Vec<[i32; 6]>> {
    private.removal_patterns["pin"]
        .as_array()?
        .iter()
        .map(|p| serde_json::from_value::<[i32; 6]>(p.clone()).ok())
        .collect()
}

fn deck(
    pixels: Pixels<'_>,
    private: &PrivateScenes,
    page: PageId,
    ocr: Option<&dyn OcrProvider>,
    locale: Option<&str>,
) -> Option<DeckEvidence> {
    let removal_required = if page == PageId::Removal {
        Some(removal_count(pixels, private)?)
    } else {
        None
    };
    let mut first = None;
    let mut last = 88;
    for y in 88..633 {
        if bright(pixels.absolute(1257, y)?, 220) {
            first.get_or_insert(y);
            last = y;
        }
    }
    let len = first.map_or(0, |first| last - first + 1);
    if (1..24).contains(&len) {
        return None;
    }
    let offset = first
        .filter(|y| *y > 90)
        .map_or(0.0, |y| f64::from((y - 88) * 550) / f64::from(len));
    let pin = pin_points(private)?;
    let mut presets = Vec::new();
    for (column, x) in CENTERS.into_iter().enumerate() {
        let mut y = 78;
        while y <= 580 {
            let mut hit = None;
            for shift in [0, -1, 1, -2, 2, -3, 3] {
                let x = x + shift;
                let mut matched = true;
                for &[dx, dy, r, g, b, t] in &pin {
                    let color = pixels.absolute(x + dx, y + dy)?;
                    if !color
                        .into_iter()
                        .map(i32::from)
                        .zip([r, g, b])
                        .all(|(value, expected)| (value - expected).abs() <= t)
                    {
                        matched = false;
                        break;
                    }
                }
                if matched {
                    hit = Some(x);
                    break;
                }
            }
            if let Some(x) = hit {
                if card_cost(pixels, x, y)? {
                    let sample = f64::from(y) + offset - 86.0;
                    let row = (sample / 302.0 + 0.5).floor() as i16;
                    if (sample - f64::from(row) * 302.0).abs() > 75.0 {
                        return None;
                    }
                    let id = DeckCardId {
                        row,
                        column: u8::try_from(column).ok()? + 1,
                        preset: true,
                    };
                    let title = ocr.filter(|_| presets.len() < 8).and_then(|ocr| {
                        taboo_title(pixels, ocr, rect(x - 141, y + 10, 139, 23), locale, false)
                    });
                    presets.push(DeckCard {
                        id,
                        pin: LogicalPoint::new(u16::try_from(x).ok()?, u16::try_from(y).ok()?),
                        selected: selected(pixels, x, y, true),
                        title,
                    });
                }
                y += 16;
            } else {
                y += 1;
            }
        }
    }
    presets.sort_by_key(|c| (c.pin.0[1], c.pin.0[0]));
    let bottom = len == 0 || last >= 610;
    let ordinary_cards = (page == PageId::FlashList)
        .then(|| ordinary(pixels, offset, false))
        .flatten();
    let loaded = if presets.is_empty() {
        ordinary(pixels, offset, true).map(|cards| !cards.is_empty())
    } else {
        Some(true)
    };
    Some(DeckEvidence {
        offset: offset.round_ties_even() as i32,
        bottom,
        scrollbar: len != 0,
        presets,
        ordinary: ordinary_cards,
        loaded,
        removal_required,
        removal_selected: (page == PageId::Removal)
            .then(|| selected_count(pixels))
            .flatten(),
    })
}

fn card_cost(pixels: Pixels<'_>, x: i32, y: i32) -> Option<bool> {
    for yy in y + 29..y + 48 {
        for xx in x - 116..x - 85 {
            if bright(pixels.absolute(xx, yy)?, 220) && bright(pixels.absolute(xx, yy - 1)?, 220) {
                return Some(true);
            }
        }
    }
    Some(false)
}

fn ordinary(pixels: Pixels<'_>, offset: f64, title_only: bool) -> Option<Vec<DeckCard>> {
    let mut cards = Vec::new();
    let first = ((78.0 + offset - 86.0) / 302.0).ceil().max(0.0) as i16;
    for row in first..first + 2 {
        let y = (86.0 - offset + f64::from(row) * 302.0).round_ties_even() as i32;
        if !(78..=if title_only { 580 } else { 340 }).contains(&y) {
            continue;
        }
        for (column, x) in CENTERS.into_iter().enumerate() {
            let (top, bottom) = if title_only {
                (88.max(y - 65), 631.min(y + 123))
            } else {
                (y + 10, y + 48)
            };
            let mut white = 0;
            for yy in (top..bottom).step_by(2) {
                for xx in (x - 170..x - 30).step_by(2) {
                    white += u32::from(bright(pixels.absolute(xx, yy)?, 195));
                }
            }
            if white >= 20 {
                cards.push(DeckCard {
                    id: DeckCardId {
                        row,
                        column: u8::try_from(column).ok()? + 1,
                        preset: false,
                    },
                    pin: LogicalPoint::new(u16::try_from(x).ok()?, u16::try_from(y).ok()?),
                    selected: (!title_only)
                        .then(|| selected(pixels, x, y, false))
                        .flatten(),
                    title: None,
                });
            }
        }
    }
    Some(cards)
}

fn selected(pixels: Pixels<'_>, x: i32, y: i32, preset: bool) -> Option<bool> {
    let rows = (72.max(y + 13)..631.min(y + 113)).step_by(2);
    let count = rows.len();
    if count < 20 {
        return Some(false);
    }
    let columns = |xs: std::ops::Range<i32>| {
        let mut matched = 0;
        for x in xs {
            let mut gold = 0;
            for y in rows.clone() {
                let [r, g, b] = pixels.absolute(x, y)?;
                gold += usize::from(r > 175 && g > 95 && b < 200);
            }
            matched += usize::from(gold * 100 >= count * 65);
        }
        Some(matched >= 2)
    };
    if columns(x - 184..x - 181)? {
        return Some(true);
    }
    if preset || !columns(x - 189..x - 184)? {
        return Some(false);
    }
    columns(x + 3..x + 9)
}

fn removal_count(pixels: Pixels<'_>, private: &PrivateScenes) -> Option<u8> {
    let mut matches = [false; 2];
    for (index, key) in [(0, "countOne"), (1, "countTwo"), (1, "countTwoTW")] {
        let Some(rows) = private.removal_patterns.get(key).and_then(Value::as_array) else {
            continue;
        };
        let mut total = 0;
        let mut misses = 0;
        for (row, bits) in rows.iter().enumerate() {
            for (col, bit) in bits.as_str()?.bytes().enumerate() {
                let [r, g, b] = pixels.absolute(201 + col as i32, 23 + row as i32)?;
                total += 1;
                misses += usize::from((r > 220 && g < 160 && b < 190) != (bit == b'1'));
            }
        }
        matches[index] |= total > 0 && misses <= total * 3 / 100;
    }
    match matches {
        [true, false] => Some(1),
        [false, true] => Some(2),
        _ => None,
    }
}

fn selected_count(pixels: Pixels<'_>) -> Option<u8> {
    pixels.crop(rect(20, 641, 112, 50))?;
    let border = |x, y| {
        pixels
            .absolute(x, y)
            .is_some_and(|[r, g, b]| r >= 200 && (95..=205).contains(&g) && b < 100)
    };
    let mut slots = [false; 2];
    for (index, x) in [23, 83].into_iter().enumerate() {
        let top =
            (642..648).any(|y| (6..36).step_by(5).filter(|dx| border(x + dx, y)).count() >= 4);
        let side =
            (x - 2..x + 4).any(|x| (651..686).step_by(6).filter(|y| border(x, *y)).count() >= 4);
        if top != side {
            return None;
        }
        slots[index] = top;
    }
    if !slots[0] && slots[1] {
        return None;
    }
    Some(u8::from(slots[0]) + u8::from(slots[1]))
}

fn effect_pin(
    pixels: Pixels<'_>,
    cx: i32,
    cy: i32,
    pin: &[[i32; 6]],
    partial_limit: usize,
    visible: bool,
) -> Option<bool> {
    pixels.crop(rect(cx - 11, cy - 11, 23, 23))?;
    let mut partial = 0;
    let mut brightest = 0;
    for dy in -3..=3 {
        for dx in -3..=3 {
            let mut light = Vec::new();
            let mut white = Vec::new();
            let mut orange = 0;
            for &[x, y, r, g, b, _] in pin {
                let [cr, cg, cb] = pixels.absolute(cx + dx + x, cy + dy + y)?.map(u16::from);
                let max = cr.max(cg).max(cb);
                brightest = brightest.max(max);
                let sum = cr + cg + cb;
                if r == g && g == b {
                    white.push((sum, max - cr.min(cg).min(cb)));
                } else {
                    light.push(sum);
                    orange += u8::from(cr >= cg + 8 && cg >= cb + 3);
                }
            }
            light.sort_unstable();
            let base2 = *light.get(3)? + *light.get(4)?;
            let strokes = white
                .into_iter()
                .filter(|(sum, spread)| {
                    let contrast = (u32::from(*sum) * 2).saturating_sub(u32::from(base2));
                    contrast >= 60
                        && contrast * 100 >= u32::from(base2) * 12
                        && u32::from(*spread) * 300 <= u32::from(*sum) * 35
                })
                .count();
            if strokes >= 7 && orange >= 7 {
                return Some(true);
            }
            partial += usize::from(strokes >= 6 && orange >= 6);
        }
    }
    (partial < partial_limit && (brightest >= 60 || visible)).then_some(false)
}

fn white_title(pixels: Pixels<'_>, area: Rect) -> Option<Glyph> {
    Glyph::sample(pixels, area, |color| {
        let low = color.into_iter().min().unwrap();
        let high = color.into_iter().max().unwrap();
        low >= 210 && high - low < 35
    })
}

fn matches_shape(sample: &Glyph, model: &Glyph, threshold: f64) -> bool {
    sample.ink_count() >= 20
        && sample.w.abs_diff(model.w) <= 2
        && sample.h.abs_diff(model.h) <= 2
        && similarity(sample, model, 0.88, 0.06) >= threshold.max(f64::EPSILON)
}

fn footer_glyph(pixels: Pixels<'_>, spec: &Value, model: &Value) -> bool {
    let Some([x, y, w, h]) = spec
        .get("box")
        .and_then(|value| serde_json::from_value::<[i32; 4]>(value.clone()).ok())
        .or_else(|| {
            model
                .get("box")
                .and_then(|value| serde_json::from_value(value.clone()).ok())
        })
    else {
        return false;
    };
    let Some(sample) = white_title(pixels, rect(x, y, w, h)) else {
        return false;
    };
    Glyph::from_json(model).is_some_and(|model| matches_shape(&sample, &model, 0.0))
}

fn copy_notice(pixels: Pixels<'_>, assets: &Assets, locale: Option<&str>) -> bool {
    let Some(Asset::Desire(data)) = assets.entries.get("desire_data.json") else {
        return false;
    };
    let Some(sample) = white_title(pixels, rect(573, 62, 135, 39)) else {
        return false;
    };
    let tail = |glyph: &Glyph, w: usize| {
        Glyph::from_mask(w, glyph.h, |x, y| {
            glyph.bits()[y * glyph.w + glyph.w - w + x] == b'1'
        })
    };
    data.pages
        .iter()
        .filter(|row| row["name"].as_str() == Some("receipt"))
        .any(|row| {
            let Some(glyph) = Glyph::from_json(&row["glyph"]) else {
                return false;
            };
            if locale == Some("zh-TW") {
                let w = glyph.w * 3 / 4;
                if sample.w < w || sample.w.abs_diff(glyph.w) > 2 || sample.h.abs_diff(glyph.h) > 2
                {
                    return false;
                }
                matches_shape(&tail(&sample, w), &tail(&glyph, w), 0.92)
            } else {
                matches_shape(&sample, &glyph, 0.92)
            }
        })
}

fn memory_limit(pixels: Pixels<'_>) -> bool {
    const FIRST: &[(i32, i32, bool)] = &[
        (635, 287, true),
        (641, 280, false),
        (647, 280, true),
        (655, 269, false),
        (683, 281, true),
        (675, 278, false),
        (697, 288, true),
        (695, 281, false),
        (716, 283, true),
        (713, 280, false),
        (728, 283, true),
        (732, 280, false),
    ];
    const SECOND: &[(i32, i32, bool)] = &[
        (427, 315, true),
        (428, 319, false),
        (441, 312, true),
        (437, 311, false),
        (465, 308, true),
        (467, 311, false),
        (508, 313, true),
        (505, 311, false),
        (532, 318, true),
        (528, 311, false),
        (547, 313, true),
        (550, 311, false),
        (569, 306, true),
        (572, 311, false),
        (601, 313, true),
        (593, 311, false),
        (606, 309, true),
        (619, 311, false),
    ];
    [FIRST, SECOND].into_iter().all(|line| {
        let mut misses = 0;
        for &(x, y, on) in line {
            let Some(color) = pixels.absolute(x, y) else {
                return false;
            };
            misses += u8::from(bright(color, 220) != on);
        }
        misses <= 1
    })
}

pub(crate) fn taboo_title(
    pixels: Pixels<'_>,
    ocr: &dyn OcrProvider,
    area: Rect,
    locale: Option<&str>,
    sealed: bool,
) -> Option<GoalName> {
    let OcrResult::Text(lines) = OcrProbe::S1TabooTitle(area).read(pixels, ocr)? else {
        return None;
    };
    let mut words: Vec<String> = lines
        .into_iter()
        .map(|line| {
            line.text
                .chars()
                .filter(|c| !c.is_whitespace())
                .map(|c| if c == '：' { ':' } else { c })
                .collect()
        })
        .filter(|word: &String| !word.is_empty())
        .collect();
    let joined = words
        .windows(2)
        .filter(|pair| matches!(pair[0].as_str(), "禁忌" | "禁忌:"))
        .map(|pair| format!("禁忌:{}", pair[1].trim_start_matches(':')))
        .collect::<Vec<_>>();
    words.extend(joined);
    let labels = [
        ("铭刻恶意", "刻印的惡意", "刻印的惡意"),
        ("暴怒之像", "憤怒的肖像", "憤怒的肖像"),
        ("暴虐欢愉", "暴力的歡愉", "暴力的歡愉"),
        ("虚无指引", "虛無的引導", "虛無的引導"),
        ("即弃之我", "一次性自我", "一次性自我"),
        ("自由之召", "自由的召喚", "自由的手勢"),
        ("永生饥渴", "永生的飢餓", "永恆的飢餓"),
    ];
    let mut matched = labels
        .into_iter()
        .enumerate()
        .filter(|(_, (cn, tw, tw_sealed))| {
            let (title, short) = if locale == Some("zh-TW") {
                (*tw, *tw_sealed)
            } else {
                (*cn, *cn)
            };
            words
                .iter()
                .any(|name| name.strip_prefix("禁忌:") == Some(title) || sealed && name == short)
        });
    let (index, _) = matched.next()?;
    matched
        .next()
        .is_none()
        .then(|| GoalName::from(format!("card_ta_{:05}", index + 1)))
}
