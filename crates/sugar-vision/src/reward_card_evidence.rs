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

fn destiny_title(
    pixels: Pixels<'_>,
    assets: &Assets,
    ocr: Option<&dyn OcrProvider>,
    x: i32,
) -> Option<DestinyName> {
    let site = crate::OcrSite::DestinyTitle;
    let provider = crate::entry_ocr::for_site(ocr, site)?;
    let Asset::Reference(reference) = assets.entries.get("reference.json")? else {
        return None;
    };
    let names = reference.data.get("命运项矩阵")?.as_array()?;
    let text = crate::entry_ocr::line(pixels, provider, site, rect(x - 64, 379, 128, 32))?;
    names
        .iter()
        .filter_map(destiny_entry_name)
        .find(|&name| name == text)
        .map(DestinyName::from)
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

// The fourth brightest neutral sample keeps the original four-pixel test.
// Above the normal white threshold no further sampling is needed.
fn offer_ink(pixels: Pixels<'_>, area: Rect) -> Option<u8> {
    let mut top = [0; 4];
    for y in (0..area.h).step_by(2) {
        for x in (0..area.w).step_by(2) {
            let [r, g, b] = pixels.absolute(area.x + x, area.y + y)?;
            let value = r.min(g).min(b);
            if value > top[0] {
                top[0] = value;
                top.sort_unstable();
                if top[0] >= 160 {
                    return Some(160);
                }
            }
        }
    }
    Some(top[0])
}

fn unavailable_offers(pixels: Pixels<'_>, areas: [Rect; 3]) -> [bool; 3] {
    let labels = areas.map(|t| offer_ink(pixels, rect(t.x + 30, t.y + 33, 44, 21)));
    let row = labels.iter().flatten().max().copied();
    std::array::from_fn(|i| {
        let Some(label) = labels[i].filter(|&v| v < 160) else {
            return false;
        };
        let title = areas[i];
        let Some(cost) =
            offer_ink(pixels, rect(title.x - 42, title.y + 4, 38, 41)).filter(|&v| v < 160)
        else {
            return false;
        };
        // A disabled card dims both its cost and type, but not its class badge.
        // During a row fade compare those same UI elements at their current brightness.
        let brighter = |v| v >= 160 || v > cost.max(label).saturating_mul(2);
        row.is_some_and(brighter)
            || offer_ink(pixels, rect(title.x - 39, title.y + 65, 23, 25)).is_some_and(brighter)
    })
}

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
        let card_ocr = ocr.filter(|_| {
            config.season == Some(1) || result.frame.page_id == PageId::OpeningDestiny.raw()
        });
        self.card_reward_with_items(
            image,
            config,
            result,
            card_ocr,
            self.item_reader(ocr, config),
        )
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
        let locale = Some("zh-CN");
        let private = assets.private();

        use PageId::*;
        match page {
            OpeningDestiny => {
                let mut eval = self.rule_eval(pixels, config);
                out.confirm_ready = flash::confirm(pixels);
                out.destiny = FATE_ANCHORS.map(|x| {
                    let corner = eval.probe("判据_选赠命运存在", &[640, x]);
                    // The white rim below the title remains visible under an art overlay.
                    if corner != Some(1)
                        && ![x - 127, x + 129]
                            .into_iter()
                            .all(|p| pixels.absolute(p, 502).is_some_and(|rgb| bright(rgb, 150)))
                    {
                        return corner.map_or(DestinySlot::Unread, |_| DestinySlot::Empty);
                    }
                    DestinySlot::Present(
                        eval.destiny_art(x)
                            .map(DestinyName::from)
                            .or_else(|| destiny_title(pixels, assets, ocr, x)),
                    )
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
                let areas = if page == TrainingCard {
                    [247, 569, 891].map(|left| rect(left, 191, 164, 31))
                } else {
                    OPENING_TITLES
                };
                let unavailable = unavailable_offers(pixels, areas);
                out.offered = std::array::from_fn(|i| {
                    let area = areas[i];
                    if unavailable[i] {
                        return CardIdentity::Unavailable;
                    }
                    if let Some(items) = items {
                        let title = if page == CardOffer {
                            items.opening_card(pixels, area)
                        } else {
                            items.card(pixels, area)
                        };
                        return title.map_or(CardIdentity::Unread, CardIdentity::Named);
                    }
                    match self
                        .rule_models()
                        .identify("判据_卡牌", pixels, positions[i], locale)
                    {
                        Some(("■", _)) => CardIdentity::Unmatched,
                        Some((name, _)) => CardIdentity::Named(GoalName::from(name)),
                        None => CardIdentity::Unread,
                    }
                });
                out.confirm_ready = flash::confirm(pixels);
            }
            CharacterFlash | CharacterCopy => {
                out.confirm_ready = flash::confirm(pixels);
                if page == CharacterFlash {
                    out.actor_selected = std::array::from_fn(|i| flash_actor(pixels, i as i32));
                    // Compare the matching corner stars, not the character art.
                    // Whole-screen fading cannot prove an individual slot is exhausted.
                    let peak = |x| {
                        (188..=190)
                            .flat_map(|y| (x - 1..=x + 1).map(move |i| (i, y)))
                            .filter_map(|(i, y)| pixels.absolute(i, y).map(|rgb| rgb[1]))
                            .max()
                    };
                    let stars = [313, 640, 967].map(|x| Some((peak(x - 129)?, peak(x + 128)?)));
                    if stars.iter().flatten().any(|&(l, r)| l >= 150 && r >= 120) {
                        // On the bright S3 event backdrop, dimmed corners reach 120
                        // while a neighbouring portrait still has two bright stars.
                        out.flash_actor_dimmed = stars.map(|s| {
                            s.is_some_and(|(l, r)| {
                                (75..=125).contains(&l) && (65..=125).contains(&r)
                            })
                        });
                    }
                }
            }
            FlashList | Removal => {
                out.deck = deck(pixels, private, page, None);
                out.confirm_ready = flash::confirm(pixels);
                out.flash_exit_visible =
                    (page == FlashList).then(|| exit_visible(pixels)).flatten();
                out.skip_ready = match skip_ready(pixels, false) {
                    Some(false) if page == Removal => removal_cancel_ready(pixels),
                    other => other,
                };
            }
            CopyList => {
                out.confirm_ready = flash::confirm(pixels);
                match subtype {
                    0 => out.deck = deck(pixels, private, page, ocr),
                    1 => {
                        let mut eval = self.rule_eval(pixels, config);
                        if let Some(pin) = pin_points(private) {
                            for (index, x) in COPY_ANCHORS.into_iter().enumerate() {
                                let recommend = eval.probe("判据_复制卡牌推荐", &[476, x]);
                                let pin = effect_pin(pixels, x + 241, 178, &pin, 1, false);
                                out.recommendations[index] = tri_or(recommend.map(|n| n == 1), pin);
                                if let Some(ocr) =
                                    ocr.filter(|_| out.recommendations[index] == Some(true))
                                {
                                    out.copy_titles[index] =
                                        taboo_title(pixels, ocr, rect(x + 42, 188, 182, 43), false);
                                }
                            }
                        }
                    }
                    2 => {
                        if let Some(ocr) = ocr {
                            out.copy_preview_title =
                                taboo_title(pixels, ocr, rect(562, 135, 230, 35), false);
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
                let mut title_light = false;
                out.flash_visible = xs.map(|x| flash_art(pixels, x - 30, top, &mut title_light));
                out.flash_badges = [222, 546, 870].map(|x| flash::effect_badge(pixels, x));
                // The backdrop can be colorful before any of the three titles or badges appear.
                out.flash_blank_candidate = out.flash_visible == [Some(false); 3]
                    || !divine && !title_light && out.flash_badges == [None; 3];
                out.skip_ready = skip_ready(pixels, false);
                out.flash_right_skip_ready = skip_ready(pixels, true);
                if let Some(pin) = pin_points(private) {
                    let visible = out.flash_visible.contains(&Some(true));
                    let count = if divine { 6 } else { 3 };
                    for i in 0..count {
                        if out.flash_visible[i % 3] != Some(true) {
                            continue;
                        }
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
            Confirmation | NetworkDialog if page == Confirmation || subtype <= 2 => {
                let footer_shift = if page == Confirmation {
                    0
                } else {
                    [29, 42, 60][usize::from(subtype)]
                };
                let shifts: &[_] = if footer_shift == 0 {
                    &[0]
                } else {
                    &[0, footer_shift]
                };
                out.flash_unique_warning = shifts
                    .iter()
                    .copied()
                    .any(|dy| self.rule_mask_at_y(pixels, "flashUniqueWarningLive", 130, dy));
                if shifts.iter().copied().any(|dy| memory_limit(pixels, dy)) {
                    out.readback.removal_modal = Some(RemovalModal::MemoryLimit);
                } else if let Some(Asset::Objects(objects)) = assets.entries.get("object_data.json")
                {
                    let partial = value_map(&objects.removal_partial);
                    let skip = value_map(&objects.removal_skip);
                    out.readback.removal_modal = if shifts
                        .iter()
                        .copied()
                        .any(|dy| footer_glyph_at_y(pixels, &partial, &partial, dy))
                    {
                        Some(RemovalModal::Partial)
                    } else if shifts
                        .iter()
                        .copied()
                        .any(|dy| footer_glyph_at_y(pixels, &skip, &skip, dy))
                    {
                        Some(RemovalModal::Skip)
                    } else {
                        None
                    };
                }
            }
            Notice | ItemReceipt => {
                if let Some(Asset::Objects(objects)) = assets.entries.get("object_data.json") {
                    let glyph = value_map(&objects.removal_complete);
                    out.readback.removal_complete = footer_glyph(pixels, &glyph, &glyph)
                        // The white flash brightens antialiased edges and particles below
                        // the text. Resample the title only, retaining the full shape test.
                        || Glyph::sample(pixels, rect(550, 67, 190, 29), |c| bright(c, 225))
                                .zip(Glyph::from_json(&glyph))
                                .is_some_and(|(sample, model)| matches_shape(&sample, &model, 0.0));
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
                    let generic_receipt = copy_notice(pixels, assets);
                    out.readback.confirmed_copy = copied_card_title(pixels);
                    out.readback.copy_notice = out.readback.confirmed_copy || generic_receipt;
                    if generic_receipt && let Some(ocr) = ocr {
                        out.readback.notice_name =
                            taboo_title(pixels, ocr, rect(565, 142, 215, 37), false);
                    }
                }
            }
            TabooOffer => {
                out.confirm_ready = flash::confirm(pixels);
                if let Some(ocr) = ocr {
                    out.taboo_offer =
                        [135, 730].map(|x| taboo_title(pixels, ocr, rect(x, 170, 230, 43), true));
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

fn flash_art(pixels: Pixels<'_>, left: i32, top: i32, title_light: &mut bool) -> Option<bool> {
    let crop = pixels.crop(rect(left, top, 270, 78))?;
    let mut colored = 0;
    let mut white = 0;
    for y in (0..78).step_by(8) {
        for x in (0..270).step_by(8) {
            let color = crop.rgb(x, y);
            let max = color.into_iter().max()?;
            let min = color.into_iter().min()?;
            colored += usize::from(max >= 50 && max - min >= 30);
            white += usize::from(min >= 220);
        }
    }
    *title_light |= white > 0;
    // During the reveal the gold border is already colored, but the title is white.
    // Keep this distinct from a genuinely empty slot (which can allow a skip).
    (white < 170).then_some(colored >= 8)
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
    exit_button_samples(pixels, samples)
}

fn removal_cancel_ready(pixels: Pixels<'_>) -> Option<bool> {
    // The shop uses an X icon and 取消 in the same footer as the event skip.
    exit_button_samples(
        pixels,
        &[
            (814, 650, true),
            (1009, 650, true),
            (814, 689, true),
            (1009, 689, true),
            (830, 670, true),
            (826, 660, false),
            (843, 660, false),
            (826, 678, false),
            (843, 678, false),
            (968, 666, false),
            (1012, 670, true),
        ],
    )
}

fn exit_button_samples(pixels: Pixels<'_>, samples: &[(i32, i32, bool)]) -> Option<bool> {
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
                        taboo_title(pixels, ocr, rect(x - 141, y + 10, 139, 23), false)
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
    for (index, key) in [(0, "countOne"), (1, "countTwo")] {
        let Some(rows) = private.removal_patterns.get(key).and_then(Value::as_array) else {
            continue;
        };
        let total = rows.len() * rows.first()?.as_str()?.len();
        'offset: for (dx, dy) in [
            (0, 0),
            (-1, 0),
            (1, 0),
            (0, -1),
            (0, 1),
            (-1, -1),
            (1, -1),
            (-1, 1),
            (1, 1),
        ] {
            let mut misses = 0;
            for (row, bits) in rows.iter().enumerate() {
                for (col, bit) in bits.as_str()?.bytes().enumerate() {
                    let [r, g, b] = pixels.absolute(201 + dx + col as i32, 23 + dy + row as i32)?;
                    misses += usize::from((r > 220 && g < 160 && b < 190) != (bit == b'1'));
                    if misses > total * 3 / 100 {
                        continue 'offset;
                    }
                }
            }
            matches[index] = total > 0;
            break;
        }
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
            let mut gold = 0;
            for &[x, y, r, g, b, _] in pin {
                let [cr, cg, cb] = pixels.absolute(cx + dx + x, cy + dy + y)?.map(u16::from);
                let max = cr.max(cg).max(cb);
                brightest = brightest.max(max);
                let sum = cr + cg + cb;
                if r == g && g == b {
                    white.push((sum, max - cr.min(cg).min(cb)));
                } else {
                    light.push(sum);
                    // A gold sweep also has R > G > B. The pin has a saturated orange
                    // background on both sides of the white strokes, even when dimmed.
                    orange += u8::from(cr >= cg + 40 && cg >= cb + 22);
                    gold += u8::from(cr + 3 >= cg && cg >= cb + 35 && cr >= cb + 45);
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
            // Divine flash can saturate the orange pin to yellow. Only accept
            // that colour with the needle and its surrounding gaps intact.
            if matches!(cy, 140 | 160)
                && strokes >= 7
                && gold >= 7
                && gold_pin_shape(pixels, cx + dx, cy + dy + 3)
            {
                return Some(true);
            }
            partial += usize::from(strokes >= 6 && orange >= 6);
        }
    }
    (partial < partial_limit && (brightest >= 60 || visible)).then_some(false)
}

fn gold_pin_shape(pixels: Pixels<'_>, x: i32, y: i32) -> bool {
    let white = [(-6, 6), (-5, 5), (0, 0), (2, -4), (4, -4), (0, 2)];
    let gaps = [(-9, 0), (-5, -6), (-2, -9), (6, 4), (8, 0), (4, 8), (0, 10)];
    let strokes = white
        .into_iter()
        .filter(|&(dx, dy)| {
            pixels.absolute(x + dx, y + dy).is_some_and(|[r, g, b]| {
                r >= 100 && r.max(g).saturating_sub(b) <= 18 && r.abs_diff(g) < 15
            })
        })
        .count();
    strokes >= 4
        && strokes
            + gaps
                .into_iter()
                .filter(|&(dx, dy)| {
                    pixels.absolute(x + dx, y + dy).is_some_and(|[r, g, b]| {
                        g.saturating_sub(r) <= 4
                            && g.saturating_sub(b) >= 30
                            && r.saturating_sub(b) >= 40
                    })
                })
                .count()
            >= 11
}

fn is_white_title_ink(color: [u8; 3]) -> bool {
    let low = color.into_iter().min().unwrap();
    let high = color.into_iter().max().unwrap();
    low >= 210 && high - low < 35
}

fn white_title(pixels: Pixels<'_>, area: Rect) -> Option<Glyph> {
    Glyph::sample(pixels, area, is_white_title_ink)
}

fn matches_shape(sample: &Glyph, model: &Glyph, threshold: f64) -> bool {
    sample.ink_count() >= 20
        && sample.w.abs_diff(model.w) <= 2
        && sample.h.abs_diff(model.h) <= 2
        && similarity(sample, model, 0.88, 0.06) >= threshold.max(f64::EPSILON)
}

fn footer_glyph(pixels: Pixels<'_>, spec: &Value, model: &Value) -> bool {
    footer_glyph_at_y(pixels, spec, model, 0)
}

fn footer_glyph_at_y(pixels: Pixels<'_>, spec: &Value, model: &Value, dy: i32) -> bool {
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
    let Some(sample) = white_title(pixels, rect(x, y + dy, w, h)) else {
        return false;
    };
    Glyph::from_json(model).is_some_and(|model| matches_shape(&sample, &model, 0.0))
}

fn copy_notice(pixels: Pixels<'_>, assets: &Assets) -> bool {
    let Some(Asset::Desire(data)) = assets.entries.get("desire_data.json") else {
        return false;
    };
    let Some(sample) = white_title(pixels, rect(573, 62, 135, 39)) else {
        return false;
    };
    data.pages
        .iter()
        .filter(|row| row["name"].as_str() == Some("receipt"))
        .any(|row| {
            let Some(glyph) = Glyph::from_json(&row["glyph"]) else {
                return false;
            };
            matches_shape(&sample, &glyph, 0.92)
        })
}

fn copied_card_title(pixels: Pixels<'_>) -> bool {
    // 「已复制卡牌」 uses a wider title than the generic reward receipt.
    // Sample every second pixel to keep the fixed title template small.
    const WIDTH: usize = 78;
    const ROWS: [u128; 16] = [
        0x00000000000000000000,
        0x00000000000000000000,
        0x000301000a0001004040,
        0x000103ff0b0801f843f8,
        0x00010400130801804248,
        0x00010b06120801005bf8,
        0x010103021fc801804248,
        0x01ff020202083ffe4248,
        0x010103fe0208010040c0,
        0x010000801fc801004920,
        0x010001fe124801e04920,
        0x010047841240010c4bfc,
        0x01004058124001004820,
        0x01ffc1fc12c201000820,
        0x00000c00020600000820,
        0x00000000000000000000,
    ];
    static MODEL: std::sync::LazyLock<Glyph> = std::sync::LazyLock::new(|| {
        Glyph::from_mask(WIDTH, ROWS.len(), |x, y| {
            ROWS[y] >> (WIDTH - 1 - x) & 1 != 0
        })
    });
    let sample = Glyph::from_mask(WIDTH, ROWS.len(), |x, y| {
        pixels
            .absolute(563 + 2 * x as i32, 66 + 2 * y as i32)
            .is_some_and(is_white_title_ink)
    });
    matches_shape(&sample, &MODEL, 0.92)
}

fn memory_limit(pixels: Pixels<'_>, dy: i32) -> bool {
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
            let Some(color) = pixels.absolute(x, y + dy) else {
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
    let mut matched = sugar_core::season_s1::TABOO_TITLES_CN
        .into_iter()
        .filter(|(_, cn)| {
            let title = cn.trim_start_matches("禁忌：");
            words
                .iter()
                .any(|name| name.strip_prefix("禁忌:") == Some(title) || sealed && name == title)
        });
    let (key, _) = matched.next()?;
    matched.next().is_none().then(|| GoalName::from(key))
}
