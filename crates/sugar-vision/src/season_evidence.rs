//! Supplemental S1/S4/S5 visual evidence built from the pinned resources.
use crate::glyph::fingerprint;
use crate::item_ocr::ItemReader;
use crate::m3_evidence::{desire_card_name, match_highlight};
mod s5_event_bonus;
use crate::{
    Config, Glyph, MaskPoint, Pixels, Recognition, Recognizer, Rect, RgbaFrame, similarity,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use sugar_assets::{Asset, Desire};
use sugar_core::{
    PageId,
    route_handlers::RouteObservation,
    season_s1::{ExpandedBoard, Terrain},
    season_s4::{DesireCard, DesireKind, DesireRefresh, DesireStage, S4Evidence},
    season_s5::BossId,
    seasons::{SeasonEvidence, SeasonOption},
};

pub(crate) const ROWS: [i32; 5] = [149, 257, 365, 473, 581];
pub(crate) const STRIDE: usize = 164;
const SPIRAL: [u32; 22] = [
    0, 6144, 1792, 896, 960, 1984, 65472, 254176, 508000, 1015904, 622690, 557154, 32892, 49276,
    57592, 65504, 31232, 28672, 12288, 6144, 1792, 0,
];

pub(crate) fn provides_equipment_engraving(option: &Value) -> bool {
    [
        (&option["seasonTags"], "equipment-engraving"),
        (&option["rewardTypes"], "equipmentEngraving"),
    ]
    .into_iter()
    .any(|(tags, key)| {
        tags.as_array()
            .is_some_and(|tags| tags.iter().any(|tag| tag == key))
    })
}

impl Recognizer<'_> {
    pub fn season_evidence(
        &self,
        image: &RgbaFrame,
        result: &Recognition,
        config: &Config,
        route: &RouteObservation,
    ) -> SeasonEvidence {
        self.season_evidence_with_items(image, result, config, route, None)
    }

    pub(crate) fn season_evidence_with_items(
        &self,
        image: &RgbaFrame,
        result: &Recognition,
        config: &Config,
        route: &RouteObservation,
        items: Option<ItemReader<'_>>,
    ) -> SeasonEvidence {
        let mut evidence = SeasonEvidence {
            floor: route.floor,
            ..SeasonEvidence::default()
        };
        let pixels = self.rule_pixels(image, result);
        let page = PageId::from_raw(result.frame.page_id);
        if result.frame.incomplete
            || result.frame.markers.get("networkRetry") == Some(&Value::Bool(true))
        {
            return evidence;
        }
        if matches!(page, Some(PageId::Route)) {
            evidence.s1.route_origin = route
                .map
                .as_ref()
                .and_then(|map| map.origin())
                .map(|node| (node.row(), node.column()));
            evidence.s1.preview_control = colors(
                pixels,
                &[
                    (504, 462, 201, 249, 255, 40),
                    (504, 471, 201, 249, 255, 45),
                    (488, 453, 134, 229, 224, 55),
                    (510, 492, 156, 255, 255, 55),
                ],
            );
        }
        if matches!(page, Some(PageId::Unknown | PageId::ExpandedMap))
            || (page == Some(PageId::NetworkDialog) && result.frame.subtype == Some(0))
        {
            let candidates = [
                pixels,
                image.view(pixels.rotation.other(), pixels.exclusion),
            ];
            for candidate in candidates {
                if !expanded_controls(candidate) {
                    continue;
                }
                evidence.s1.expanded_controls_verified = true;
                evidence.s1.expanded = expanded_map(candidate);
                evidence.s1.expanded_rotation = Some(match candidate.rotation {
                    crate::Rotation::Normal => sugar_core::Rotation::Normal,
                    crate::Rotation::Reversed => sugar_core::Rotation::Reversed,
                });
                break;
            }
        }
        if config.season == Some(5) && page == Some(PageId::BossChoice) {
            evidence.s5.boss_ready = result
                .frame
                .markers
                .get("bossChoiceReady")
                .and_then(Value::as_bool);
            evidence.s5.boss_selected = result
                .frame
                .markers
                .get("bossSelected")
                .and_then(Value::as_u64)
                .map(|slot| slot as usize);
            if let Some(names) = result
                .frame
                .markers
                .get("bossCandidates")
                .and_then(Value::as_array)
            {
                for (slot, name) in evidence.s5.bosses.iter_mut().zip(names) {
                    *slot = name.as_str().and_then(BossId::from_catalog);
                }
            }
        }
        let locale = config.locale.as_deref().unwrap_or("zh-CN");
        if page == Some(PageId::Event) {
            if let (Some(Asset::Events(catalog)), Some(stage)) = (
                self.rule_assets().entries.get("event_catalog.json"),
                &route.event.stage,
            ) && let Some(entry) = catalog
                .events
                .iter()
                .find(|row| row["id"] == stage.as_str())
                && let Some(options) = entry["options"].as_array()
            {
                evidence.event = route
                    .event
                    .options
                    .iter()
                    .map(|observed| {
                        options
                            .iter()
                            .find(|option| option["id"] == observed.key.as_str())
                            .map_or_else(SeasonOption::default, |option| {
                                let has = |value: &Value, key: &str| {
                                    value
                                        .as_array()
                                        .is_some_and(|tags| tags.iter().any(|tag| tag == key))
                                };
                                let direct = &option["seasonTags"];
                                let later = &option["downstream"]["seasonTags"];
                                SeasonOption {
                                    engraving_direct: provides_equipment_engraving(option),
                                    engraving_later: has(later, "equipment-engraving"),
                                    survival_direct: has(direct, "survival-desire")
                                        || option["outcomes"].as_array().is_some_and(|outcomes| {
                                            outcomes.iter().any(|line| {
                                                line.as_str().is_some_and(|text| {
                                                    text.starts_with(
                                                        "执行：随机获得欲望卡牌：欲望：生存卡牌；",
                                                    )
                                                })
                                            })
                                        }),
                                    survival_later: has(later, "survival-desire"),
                                    memory_direct: has(direct, "memory-offer"),
                                    memory_later: has(later, "memory-offer"),
                                }
                            })
                    })
                    .collect();
                if config.season == Some(4)
                    && stage.as_str() == "uk_403_s01_99a"
                    && route
                        .event
                        .options
                        .iter()
                        .map(|option| option.key.as_str())
                        .eq([
                            "uk_403_s01_99a_s1",
                            "uk_403_s01_99a_s3",
                            "uk_403_s01_99a_s4",
                        ])
                {
                    evidence.s4.molt_badge = mask(
                        pixels,
                        &[
                            (616, 361, 1),
                            (616, 374, 1),
                            (616, 379, 1),
                            (665, 354, 1),
                            (666, 371, 1),
                            (666, 386, 1),
                            (666, 394, 1),
                            (664, 402, 1),
                            (629, 361, 1),
                            (642, 367, 1),
                            (645, 374, 1),
                            (654, 377, 1),
                            (648, 388, 1),
                            (625, 354, 0),
                            (646, 383, 0),
                        ],
                        160,
                    );
                }
            }
            if config.season == Some(4) {
                if let Some(kind) = route.event.reflected_desire {
                    evidence.s4.reflected = Some(kind);
                } else if let Some(Asset::Desire(data)) =
                    self.rule_assets().entries.get("desire_data.json")
                    && result.frame.subtype == Some(3)
                    && glyph_name(pixels, area(18, 142, 50, 50), &data.event_badge, title_ink)
                        == Some("reflected")
                {
                    evidence.s4.reflected =
                        glyph_name(pixels, area(334, 589, 45, 27), &data.types, blue)
                            .and_then(DesireKind::from_catalog);
                }
            } else if config.season == Some(5) {
                if matches!(result.frame.subtype, Some(1..=3)) {
                    evidence.s5.event_bonus = s5_event_bonus::find(pixels);
                }
                let child = &self.rule_assets().private().s5_child_event;
                if let Some(labels) = child.get(locale)
                    && let Some(box_) = child.get("titleBox").and_then(rect_from_json)
                    && glyph_score(pixels, box_, &labels["title"], title_ink)
                        .is_some_and(|score| score >= 0.97)
                {
                    evidence.s5.child_title = true;
                    if let Some(layout @ (2 | 3)) = result.frame.subtype {
                        let start = if layout == 2 { 668 } else { 501 };
                        evidence.s5.child_heal = [0, -45].into_iter().any(|shift| {
                            glyph_score(
                                pixels,
                                area(start, 556 + shift, 285, 33),
                                &labels["heal"],
                                |rgb| min(rgb) >= 140 && max(rgb) - min(rgb) < 35,
                            )
                            .is_some_and(|score| score >= 0.97)
                        });
                        evidence.s5.child_option_available = route
                            .event
                            .options
                            .get(1)
                            .is_some_and(|option| option.available == Some(true))
                            || route
                                .event
                                .fallback_panels
                                .get(1)
                                .is_some_and(|panel| panel.available);
                    }
                }
                let mut eval = self.rule_eval(pixels, config);
                evidence.s5.workshop_event =
                    eval.text_probe("判据_未知区事件").as_deref() == Some("记忆工坊");
            }
        }
        if config.season == Some(4)
            && matches!(
                page,
                Some(
                    PageId::DesireReward | PageId::Unknown | PageId::Notice | PageId::CardRecipient
                )
            )
            && let Some(Asset::Desire(data)) = self.rule_assets().entries.get("desire_data.json")
        {
            for candidate in [
                pixels,
                image.view(pixels.rotation.other(), pixels.exclusion),
            ] {
                let mut view = read_desire(candidate, data, items);
                let verified = match view.stage {
                    Some(DesireStage::Offer) => {
                        view.skip_ready
                            && (view.actor_available.contains(&Some(true))
                                || view.confirm_ready == Some(true))
                    }
                    Some(DesireStage::Manifest) => view.skip_ready,
                    // The shop shows Back instead of Skip. Both inheritance
                    // previews show the resulting level, even before selection.
                    Some(DesireStage::Inherit) => {
                        view.skip_ready
                            || matches!(
                                [0, 1].map(|i| view.cards[i].as_ref().and_then(|c| c.level)),
                                [Some(2), Some(2)] | [Some(3), Some(3)]
                            )
                    }
                    Some(DesireStage::Receipt) => {
                        // A named receipt can appear as a notice before its level fades in.
                        // Leave the level check and its deadline to the receipt owner.
                        view.close_ready
                            && view.receipt.as_ref().is_some_and(|card| {
                                card.kind.is_some()
                                    && (card.level.is_some()
                                        || (page == Some(PageId::Notice) && card.name.is_some()))
                            })
                    }
                    None => false,
                };
                if verified || page == Some(PageId::DesireReward) && view.stage.is_some() {
                    view.foreground_verified = verified;
                    view.rotation = Some(match candidate.rotation {
                        crate::Rotation::Normal => sugar_core::Rotation::Normal,
                        crate::Rotation::Reversed => sugar_core::Rotation::Reversed,
                    });
                    evidence.s4 = view;
                    break;
                }
            }
        }
        evidence
    }
}

fn colors(pixels: Pixels<'_>, probes: &[(i32, i32, u8, u8, u8, u8)]) -> Option<bool> {
    let mut matched = true;
    for &(x, y, r, g, b, tolerance) in probes {
        let actual = pixels.absolute(x, y)?;
        matched &= actual
            .into_iter()
            .zip([r, g, b])
            .all(|(a, b)| a.abs_diff(b) <= tolerance);
    }
    Some(matched)
}

pub(crate) fn expanded_controls(pixels: Pixels<'_>) -> bool {
    colors(
        pixels,
        &[
            (59, 646, 214, 255, 255, 25),
            (101, 646, 214, 255, 255, 25),
            (143, 646, 214, 255, 255, 25),
            (101, 693, 214, 255, 255, 25),
            (99, 667, 205, 248, 246, 25),
        ],
    ) == Some(true)
}

fn expanded_map(pixels: Pixels<'_>) -> Option<ExpandedBoard> {
    let crop = pixels.crop(area(80, 112, 1150, 508))?;
    let rgb = |x: i32, y: i32| crop.rgb(x, y - 112);
    let white = |x, y| {
        (0..1150).contains(&x) && (112..620).contains(&y) && rgb(x, y).into_iter().all(|c| c >= 185)
    };
    let mut counts = [0_u32; STRIDE];
    for x in 0..1150 {
        for row in ROWS {
            let [r, g, b] = rgb(x, row - 28);
            let top = r.max(g).max(b);
            if top > 125 && top - r.min(g).min(b) > 34 {
                counts[x as usize % STRIDE] += 1;
            }
        }
    }
    let peak_value = *counts.iter().max()?;
    if peak_value < 9 {
        return None;
    }
    let peak = counts.iter().position(|&count| count == peak_value)? as i32;
    let neighbors = (-3..=3)
        .filter(|offset| {
            counts[(peak + offset).rem_euclid(STRIDE as i32) as usize] * 10 >= peak_value * 9
        })
        .collect::<Vec<_>>();
    let center = (f64::from(neighbors.iter().sum::<i32>()) / neighbors.len() as f64)
        .round_ties_even() as i32;
    let centers = ((peak + center).rem_euclid(STRIDE as i32)..1150)
        .step_by(STRIDE)
        .filter(|x| (53..1097).contains(x))
        .collect::<Vec<_>>();
    let mut board = ExpandedBoard::default();
    for (column, &x) in centers.iter().enumerate() {
        let mut tiles = [Terrain::Empty; 5];
        for (index, y) in ROWS.into_iter().enumerate() {
            let kind = terrain(rgb(x - 24, y));
            let point = (column, index as u8 + 1);
            if kind == terrain(rgb(x + 24, y)) {
                tiles[index] = kind;
            }
            if column <= 1
                && rgb(x, y - 24)[1] >= 245
                && ((y - 37)..(y - 34))
                    .flat_map(|yy| (x - 10..x + 10).map(move |xx| (xx, yy)))
                    .filter(|&(xx, yy)| (112..620).contains(&yy) && rgb(xx, yy)[1] >= 247)
                    .count()
                    >= 6
            {
                if board.start.replace(point).is_some() {
                    return None;
                }
                tiles[index] = Terrain::Start;
            }
            if tiles[index] == Terrain::Event && has_spiral(&white, x + 74, y + 10) {
                board.entrances.insert(point);
            }
        }
        board.columns.push(tiles);
    }
    for (col, &x) in centers
        .iter()
        .enumerate()
        .take(centers.len().saturating_sub(1))
    {
        for (row, &y) in ROWS.iter().enumerate() {
            if board.columns[col][row] == Terrain::Empty {
                continue;
            }
            let targets = ROWS
                .iter()
                .enumerate()
                .filter_map(|(target, next)| {
                    (board.columns[col + 1][target] != Terrain::Empty
                        && linked(&white, x, y, *next))
                    .then_some((col + 1, target as u8 + 1))
                })
                .collect::<BTreeSet<_>>();
            board.links.insert((col, row as u8 + 1), targets);
        }
    }
    Some(board)
}

pub(crate) fn terrain([r, g, b]: [u8; 3]) -> Terrain {
    let [r, g, b] = [r, g, b].map(i32::from);
    if r >= 85 && 5 * r >= 7 * g && r > b && b >= g + 15 {
        Terrain::Battle
    } else if b >= 80 && 25 * b >= 34 * g && b >= r + 15 && r >= g + 16 {
        Terrain::Purple
    } else if b >= 80 && g >= 63 && g - r >= 26 && b - g >= 15 {
        Terrain::Event
    } else if r >= 115 && g >= 65 && r - g >= 35 && g - b >= 21 {
        Terrain::Amber
    } else {
        Terrain::Empty
    }
}

fn has_spiral(white: &impl Fn(i32, i32) -> bool, x: i32, y: i32) -> bool {
    (-1..=1).any(|dy| {
        (-2..=2).any(|dx| {
            let left = x + dx - 11;
            let top = y + dy - 11;
            left >= 0
                && left + 22 <= 1150
                && top >= 112
                && top + 22 <= 620
                && (0..22)
                    .flat_map(|row| (0..22).map(move |col| (row, col)))
                    .filter(|&(row, col)| {
                        white(left + col, top + row) != (SPIRAL[row as usize] >> col & 1 == 1)
                    })
                    .count()
                    <= 32
        })
    })
}

fn linked(white: &impl Fn(i32, i32) -> bool, x: i32, y: i32, target: i32) -> bool {
    (1..20)
        .filter(|&part| {
            let xx = (f64::from(x + 51) + 62.0 * f64::from(part) / 20.0).round_ties_even() as i32;
            let yy = (f64::from(y + 10) + f64::from((target - y) * part) / 20.0).round_ties_even()
                as i32;
            (-2..=2).any(|dy| (-1..=1).any(|dx| white(xx + dx, yy + dy)))
        })
        .count()
        >= 16
}

pub(crate) fn desire_actor_available(pixels: Pixels<'_>, actor: i32) -> Option<bool> {
    for x in [561, 560] {
        let [r, g, b] = pixels.absolute(x, 161 + actor * 160)?;
        if r >= 190 && g >= 95 && r.saturating_sub(b) >= 65 {
            return Some(true);
        }
    }
    Some(false)
}

fn desire_actor_selected(pixels: Pixels<'_>, actor: i32) -> Option<bool> {
    let y = actor * 160;
    let gold = |[r, g, b]: [u8; 3]| r >= 215 && g >= 195 && r.saturating_sub(b) >= 35;
    for dx in [0, 1, -1, 2] {
        let left = pixels.absolute(544 + dx, 163 + y)?;
        let right = pixels.absolute(1150 + dx, 215 + y)?;
        if gold(left) && gold(right) {
            return Some(true);
        }
    }
    Some(false)
}

fn manifest_highlighted(pixels: Pixels<'_>, slot: i32) -> Option<bool> {
    let dx = 350 * slot;
    for dy in [0, -1, 1] {
        let mut matched = true;
        for (x, y) in [(272, 128), (272, 551), (340, 128), (340, 551)] {
            let [r, g, b] = pixels.absolute(x + dx, y + dy)?;
            matched &= r >= 170 && g >= 90 && b <= 65;
        }
        if matched {
            return Some(true);
        }
    }
    Some(false)
}

fn read_desire(pixels: Pixels<'_>, data: &Desire, items: Option<ItemReader<'_>>) -> S4Evidence {
    let captions = [
        (DesireStage::Manifest, "manifest", area(570, 72, 140, 25)),
        (DesireStage::Inherit, "inherit", area(511, 91, 260, 28)),
        (DesireStage::Offer, "offer", area(171, 655, 151, 29)),
        // Returning from the three-card manifest adds a Back button and
        // moves "查看欲望协同" right. Card and recipient coordinates stay put.
        (DesireStage::Offer, "offer", area(367, 655, 151, 29)),
        (DesireStage::Receipt, "receipt", area(573, 62, 135, 39)),
    ];
    let matched = captions.into_iter().find_map(|(stage, caption, rect)| {
        (glyph_name(pixels, rect, &data.pages, white) == Some(caption)).then_some((stage, rect.x))
    });
    let stage = matched.map(|(stage, _)| stage);
    let skip = [(856, 650), (879, 688), (928, 650)].map(|(x, y)| pixels.absolute(x, y));
    // The translucent Skip button drops to 232 on dark offer backgrounds.
    let skip_min = if stage == Some(DesireStage::Offer) {
        230
    } else {
        235
    };
    let mut evidence = S4Evidence {
        stage,
        skip_ready: skip
            .iter()
            .all(|sample| sample.is_some_and(|c| c.into_iter().all(|v| v >= skip_min))),
        skip_obscured: skip.iter().any(Option::is_none),
        confirm_ready: crate::flash::confirm(pixels),
        ..S4Evidence::default()
    };
    match stage {
        Some(DesireStage::Offer) => {
            evidence.back_ready = matched == Some((DesireStage::Offer, 367))
                && [(90, 650), (165, 650), (90, 688), (165, 688)]
                    .into_iter()
                    .all(|(x, y)| {
                        pixels
                            .absolute(x, y)
                            .is_some_and(|c| c.into_iter().all(|v| v >= 230))
                    });
            evidence.cards[0] = read_card(pixels, data, DesireStage::Offer, 0, items);
            evidence.refresh[0] = refresh(pixels, data, 0, false, evidence.skip_ready);
            for index in 0..3 {
                evidence.actor_selected[index] = desire_actor_selected(pixels, index as i32);
                evidence.actor_available[index] = desire_actor_available(pixels, index as i32);
            }
        }
        Some(DesireStage::Manifest) => {
            for index in 0..3 {
                evidence.cards[index] =
                    read_card(pixels, data, DesireStage::Manifest, index, items);
                evidence.refresh[index] = refresh(pixels, data, index, true, evidence.skip_ready);
                evidence.highlighted[index] = manifest_highlighted(pixels, index as i32);
            }
        }
        Some(DesireStage::Inherit) => {
            evidence.cards[0] = read_card(pixels, data, DesireStage::Inherit, 0, items);
            evidence.cards[1] = read_card(pixels, data, DesireStage::Inherit, 1, items);
            for (slot, center) in [398, 883].into_iter().enumerate() {
                evidence.highlighted[slot] = match_highlight(pixels, center);
            }
        }
        Some(DesireStage::Receipt) => {
            evidence.close_ready = glyph_name(
                pixels,
                area(560, 659, 160, 32),
                &data.receipt_close,
                title_ink,
            ) == Some("visible");
            evidence.receipt = read_card(pixels, data, DesireStage::Receipt, 0, items);
        }
        _ => {}
    }
    evidence
}

pub fn desire_kind(name: &str) -> Option<DesireKind> {
    match name {
        "感官过载" | "收集标本" | "求知若渴" | "战后分析" | "禁忌假说" => {
            Some(DesireKind::Explore)
        }
        "臣服吧" | "盲目砍杀" | "巩固权柄" | "处决叛逆" | "服从烙印" => {
            Some(DesireKind::Control)
        }
        "自恋" | "统统归我" | "执念" | "黄金之巢" | "斩断尘缘" => {
            Some(DesireKind::Possession)
        }
        "围猎" | "最后挣扎" | "惨烈君临" | "断尾" | "野化" => {
            Some(DesireKind::Survival)
        }
        _ => None,
    }
}

fn read_card(
    pixels: Pixels<'_>,
    data: &Desire,
    stage: DesireStage,
    index: usize,
    items: Option<ItemReader<'_>>,
) -> Option<DesireCard> {
    let offset = index as i32;
    let (title, tag, level, glyphs) = match stage {
        DesireStage::Offer => (
            area(202, 181, 198, 30),
            Some((262, 335, 538)),
            None,
            &data.levels,
        ),
        DesireStage::Manifest => (
            area(229 + 350 * offset, 152, 198, 30),
            Some((287 + 350 * offset, 308, 505)),
            None,
            &data.levels,
        ),
        DesireStage::Inherit => (
            area(329 + 482 * offset, 182, 197, 30),
            Some((356 + 482 * offset, 330, 529)),
            Some(area(381 + 482 * offset, 250, 12, 21)),
            &data.inherit_levels,
        ),
        DesireStage::Receipt => (
            area(566, 170, 198, 35),
            None,
            Some(area(619, 241, 15, 25)),
            &data.levels,
        ),
    };
    let name = match items {
        Some(items) => items.desire(pixels, title),
        None => desire_card_name(pixels, title, &data.card_names),
    };
    let title = fingerprint(pixels, title, |rgb| blue(rgb) || gold_title(rgb));
    let level = level
        .and_then(|rect| glyph_name(pixels, rect, glyphs, white))
        .and_then(|value| value.parse::<u8>().ok())
        .filter(|n| (1..=3).contains(n));
    let kind = name
        .as_ref()
        .and_then(|name| desire_kind(name.as_str()))
        .or_else(|| {
            if let Some((left, top, bottom)) = tag {
                let rects = tag_rects(pixels, area(left - 19, top, 95, bottom - top))
                    .into_iter()
                    .filter(|rect| (rect.x + 11 - left).abs() <= 2);
                type_from_tags(pixels, rects, &data.card_tags)
            } else {
                type_from_tags(
                    pixels,
                    tag_rects(pixels, area(515, 381, 250, 139)).into_iter(),
                    &data.tags,
                )
            }
        });
    let attributes = level
        .and_then(|level| combination(pixels, data, stage, index, level))
        .unwrap_or_default();
    (name.is_some() || kind.is_some() || title.is_some() || !attributes.is_empty()).then_some(
        DesireCard {
            name,
            kind,
            level,
            attributes,
            title,
        },
    )
}

fn type_from_tags(
    pixels: Pixels<'_>,
    rects: impl Iterator<Item = Rect>,
    glyphs: &[Value],
) -> Option<DesireKind> {
    let mut types = rects.filter_map(|rect| {
        glyph_name(
            pixels,
            area(rect.x + 11, rect.y, 46, rect.h),
            glyphs,
            gold_tag,
        )
        .and_then(DesireKind::from_catalog)
    });
    let first = types.next()?;
    types.all(|kind| kind == first).then_some(first)
}

fn combination(
    pixels: Pixels<'_>,
    bank: &Desire,
    stage: DesireStage,
    slot: usize,
    level: u8,
) -> Option<Vec<DesireKind>> {
    let (center, top, bottom, scale) = if stage == DesireStage::Receipt {
        (640, 381, 520, 1.09_f64)
    } else {
        (399 + 482 * slot as i32, 330, 529, 1.0_f64)
    };
    let layouts: &[(i32, &[usize])] = match level {
        1 => &[(63, &[1])],
        2 => &[(81, &[2]), (123, &[1, 1])],
        3 => &[
            (81, &[3]),
            (141, &[2, 1]),
            (141, &[1, 2]),
            (183, &[1, 1, 1]),
        ],
        _ => return None,
    };
    let mut verified = Vec::new();
    for rect in tag_rects(pixels, area(center - 119, top, 238, bottom - top)) {
        if (f64::from(rect.x) + f64::from(rect.w) / 2.0 - f64::from(center)).abs() > 12.0 {
            continue;
        }
        for (nominal, counts) in layouts {
            if (f64::from(rect.w) - f64::from(*nominal) * scale).abs() > 5.0 {
                continue;
            }
            let mut pos = 11_i32;
            let mut used = Vec::new();
            let mut attributes = Vec::new();
            for &count in *counts {
                let glyph = area(
                    rect.x + (f64::from(pos) * scale).round_ties_even() as i32,
                    rect.y,
                    (46.0 * scale).round_ties_even() as i32,
                    rect.h,
                );
                let Some(kind) = combo_word(pixels, glyph, &bank.combo_tags) else {
                    break;
                };
                if used.contains(&kind) {
                    break;
                }
                used.push(kind);
                attributes.extend(std::iter::repeat_n(kind, count));
                pos += 60 + 18 * i32::from(count > 1);
            }
            if used.len() == counts.len() && !verified.contains(&attributes) {
                verified.push(attributes);
            }
        }
    }
    (verified.len() == 1).then(|| verified.remove(0))
}

fn combo_word(pixels: Pixels<'_>, rect: Rect, models: &[Value]) -> Option<DesireKind> {
    let source = Glyph::sample(pixels, rect, gold_tag)?;
    if !(31..=47).contains(&source.w) || source.h < 15 {
        return None;
    }
    let resized = Glyph::from_mask(40, 20, |x, y| {
        let scale = |at: usize, old: usize, new: f64| {
            ((at as f64 + 0.5) * old as f64 / new - 0.5).clamp(0.0, (old - 1) as f64)
        };
        let x = scale(x, source.w, 40.0);
        let y = scale(y, source.h, 20.0);
        let (left, top) = (x.floor() as usize, y.floor() as usize);
        let right = (left + 1).min(source.w - 1);
        let bottom = (top + 1).min(source.h - 1);
        let bit = |x, y| f64::from(u8::from(source.bits()[y * source.w + x] == b'1'));
        let (dx, dy) = (x.fract(), y.fract());
        bit(left, top) * (1.0 - dx) * (1.0 - dy)
            + bit(right, top) * dx * (1.0 - dy)
            + bit(left, bottom) * (1.0 - dx) * dy
            + bit(right, bottom) * dx * dy
            >= 0.45
    });
    let mut scores = BTreeMap::<&str, f64>::new();
    let mut exact = BTreeSet::new();
    for model in models {
        let Some((name, target)) = model["name"]
            .as_str()
            .zip(Glyph::from_json(&model["glyph"]))
        else {
            continue;
        };
        if resized.w == target.w && resized.h == target.h && resized.bits() == target.bits() {
            exact.insert(name);
        }
        let score = similarity(&resized, &target, 0.0, 1.0);
        let best = scores.entry(name).or_default();
        *best = best.max(score);
    }
    if !exact.is_empty() {
        return (exact.len() == 1)
            .then(|| exact.into_iter().next())
            .flatten()
            .and_then(DesireKind::from_catalog);
    }
    let mut scores = scores.into_iter().collect::<Vec<_>>();
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (name, score) = *scores.first()?;
    if score >= 0.76
        && scores
            .get(1)
            .is_none_or(|(_, runner)| score - runner >= 0.10)
    {
        DesireKind::from_catalog(name)
    } else {
        None
    }
}

fn tag_rects(pixels: Pixels<'_>, rect: Rect) -> Vec<Rect> {
    let Some(crop) = pixels.crop(rect) else {
        return Vec::new();
    };
    let mut bands = Vec::new();
    let mut run = None;
    for y in 0..=rect.h {
        let (mut lx, mut rx, mut count) = (rect.w, 0, 0);
        if y < rect.h {
            for x in 0..rect.w {
                if gold_tag(crop.rgb(x, y)) {
                    lx = lx.min(x);
                    rx = rx.max(x);
                    count += 1;
                }
            }
        }
        if count > 3 {
            let (_, left, right) = run.get_or_insert((y, lx, rx));
            *left = (*left).min(lx);
            *right = (*right).max(rx);
        } else if let Some((first, left, right)) = run.take()
            && (15..=24).contains(&(y - first))
        {
            bands.push(area(
                rect.x + left,
                rect.y + first,
                right - left + 1,
                y - first,
            ));
        }
    }
    bands
}

fn refresh(
    pixels: Pixels<'_>,
    data: &Desire,
    index: usize,
    manifest: bool,
    skip_ready: bool,
) -> DesireRefresh {
    let dx = 350 * index as i32;
    let (count, suffix, disabled, enabled) = if manifest {
        let count = area(397 + dx, 568, 15, 24);
        let suffix = area(411 + dx, 568, 23, 24);
        let points = [(402, 581), (405, 586), (415, 579), (427, 575)];
        let light = [(173, 576), (182, 570), (192, 580), (181, 590)]
            .into_iter()
            .map(|(x, y)| pixels.absolute(x + dx, y).map(min))
            .collect::<Option<Vec<_>>>()
            .and_then(|colors| colors.into_iter().min());
        let enabled = light
            .zip(pixels.absolute(300 + dx, 572).map(max))
            .map(|(light, fill)| light >= 195 && light.saturating_sub(fill) >= 65);
        (
            count,
            suffix,
            disabled(pixels, &points, dx, 115, 185, 10),
            enabled,
        )
    } else {
        let count = area(727, 660, 16, 23);
        let suffix = area(742, 660, 25, 23);
        let enabled = [643, 688, 696]
            .into_iter()
            .map(|y| pixels.absolute(676, y))
            .collect::<Option<Vec<_>>>()
            .map(|rgb| {
                min(rgb[0]).min(min(rgb[2])).saturating_sub(max(rgb[1])) >= 30 && skip_ready
                    || glyph_name(pixels, area(592, 653, 55, 35), &data.refresh_label, white)
                        == Some("visible")
            });
        (
            count,
            suffix,
            disabled(
                pixels,
                &[(646, 654), (683, 670), (712, 686)],
                0,
                175,
                215,
                6,
            ),
            enabled,
        )
    };
    let available = if enabled == Some(true) {
        Some(true)
    } else if disabled == Some(true) {
        Some(false)
    } else {
        None
    };
    DesireRefresh {
        available,
        counter: fingerprint(pixels, count, white),
        suffix_verified: glyph_name(pixels, suffix, &data.refresh_suffix, white) == Some("visible"),
    }
}

fn disabled(
    pixels: Pixels<'_>,
    points: &[(i32, i32)],
    dx: i32,
    low: u8,
    high: u8,
    spread: u8,
) -> Option<bool> {
    let mut disabled = true;
    for &(x, y) in points {
        let rgb = pixels.absolute(x + dx, y)?;
        disabled &= min(rgb) >= low && max(rgb) <= high && max(rgb) - min(rgb) <= spread;
    }
    Some(disabled)
}

fn area(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}
fn rect_from_json(value: &Value) -> Option<Rect> {
    let [x, y, w, h] = serde_json::from_value::<[i32; 4]>(value.clone()).ok()?;
    Some(area(x, y, w, h))
}
fn max([r, g, b]: [u8; 3]) -> u8 {
    r.max(g).max(b)
}
fn min([r, g, b]: [u8; 3]) -> u8 {
    r.min(g).min(b)
}
fn white(rgb: [u8; 3]) -> bool {
    min(rgb) >= 210 && max(rgb) - min(rgb) < 35
}
fn title_ink(rgb: [u8; 3]) -> bool {
    max(rgb) >= 175
}
fn blue([r, g, b]: [u8; 3]) -> bool {
    b >= 145 && b.saturating_sub(r) >= 45 && g.saturating_sub(r) >= 25
}
fn gold_tag([r, g, b]: [u8; 3]) -> bool {
    r >= 226 && g >= 172 && b < 181 && g.saturating_sub(b) >= 25
}
fn gold_title([r, g, b]: [u8; 3]) -> bool {
    r >= 240 && g >= 190 && r.saturating_sub(b) >= 45 && g.saturating_sub(b) >= 15
}

fn glyph_score(
    pixels: Pixels<'_>,
    rect: Rect,
    model: &Value,
    ink: impl Fn([u8; 3]) -> bool,
) -> Option<f64> {
    let sample = Glyph::sample(pixels, rect, ink)?;
    let target = Glyph::from_json(model)?;
    Some(similarity(&sample, &target, 0.88, 0.06))
}
pub(crate) fn glyph_name<'a>(
    pixels: Pixels<'_>,
    rect: Rect,
    rows: &'a [Value],
    ink: impl Fn([u8; 3]) -> bool,
) -> Option<&'a str> {
    let sample = Glyph::sample(pixels, rect, ink)?;
    if sample.ink_count() < 20 {
        return None;
    }
    let mut scores = BTreeMap::<&str, f64>::new();
    for entry in rows {
        if let Some((name, model)) = entry["name"]
            .as_str()
            .zip(Glyph::from_json(&entry["glyph"]))
        {
            let score = similarity(&sample, &model, 0.88, 0.06);
            let best = scores.entry(name).or_default();
            *best = best.max(score);
        }
    }
    let mut scores = scores.into_iter().collect::<Vec<_>>();
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (name, score) = *scores.first()?;
    (score >= 0.92
        && scores
            .get(1)
            .is_none_or(|(_, runner)| score - runner >= 0.02))
    .then_some(name)
}
fn mask(pixels: Pixels<'_>, points: &[(i32, i32, i32)], cut: u8) -> bool {
    let points = points
        .iter()
        .map(|&(x, y, on)| MaskPoint {
            x,
            y,
            on: on != 0,
            cut: None,
        })
        .collect::<Vec<_>>();
    !points.is_empty() && pixels.mask(&points, cut, 0, 0, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FRAME_BYTES, Rotation};

    fn frame(points: &[(usize, usize)]) -> RgbaFrame {
        let mut rgba = vec![0; FRAME_BYTES];
        for &(x, y) in points {
            let i = (y * 1280 + x) * 4;
            rgba[i..i + 3].copy_from_slice(&[230, 210, 45]);
        }
        RgbaFrame::new(rgba).unwrap()
    }

    #[test]
    fn s44_manifest_requires_all_four_samples_on_one_vertical_shift() {
        for slot in 0..3 {
            let x = 272 + slot * 350;
            for (top, bottom, expected) in [
                (128, 551, true),
                (127, 550, true),
                (129, 552, true),
                (127, 552, false),
            ] {
                let image = frame(&[(x, top), (x, bottom), (x + 68, top), (x + 68, bottom)]);
                let pixels = image.view(Rotation::Normal, None);
                assert_eq!(manifest_highlighted(pixels, slot as i32), Some(expected));
            }
        }
    }

    #[test]
    fn r04_desire_availability_accepts_either_icon_point_but_not_neighboring_art() {
        let image = frame(&[(560, 161), (561, 321), (559, 481), (562, 481)]);
        let pixels = image.view(Rotation::Normal, None);
        assert_eq!(desire_actor_available(pixels, 0), Some(true));
        assert_eq!(desire_actor_available(pixels, 1), Some(true));
        assert_eq!(desire_actor_available(pixels, 2), Some(false));

        let masked = image.view(
            Rotation::Normal,
            Some(Rect {
                x: 561,
                y: 161,
                w: 1,
                h: 1,
            }),
        );
        assert_eq!(desire_actor_available(masked, 0), None);
    }

    #[test]
    fn s42_actor_border_requires_both_sides_at_the_same_offset() {
        for (left, right, expected) in [(545, 1151, true), (544, 1151, false), (546, 1149, false)] {
            let image = frame(&[(left, 323), (right, 375)]);
            let pixels = image.view(Rotation::Normal, None);
            assert_eq!(desire_actor_selected(pixels, 1), Some(expected));
            assert_eq!(desire_actor_selected(pixels, 0), Some(false));
        }
    }
}
