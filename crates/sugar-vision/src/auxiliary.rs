use crate::{
    Color, ColorOrder, Crop, Glyph, OcrProvider, OcrSite, Pixels, Rect, Search, entry_ocr,
    similarity,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use sugar_assets::{Entry, Routes};
use sugar_core::{codex_affixes::AffixEvidence, codex_entry::StorageClass};

fn green([r, g, b]: [u8; 3]) -> bool {
    g >= 70 && i16::from(g) > i16::from(r) + 10 && i16::from(g) > i16::from(b) + 10
}

fn pink([r, g, b]: [u8; 3], delta: i16) -> bool {
    i16::from(r) > i16::from(g) + delta
        && i16::from(b) > i16::from(g) + 15
        && i16::from(r) > i16::from(b) + 5
}

fn chunks(values: impl Iterator<Item = i32>, gap: i32) -> Vec<(i32, i32)> {
    let mut runs: Vec<(i32, i32)> = Vec::new();
    for y in values {
        if let Some(last) = runs.last_mut()
            && y <= last.1 + gap
        {
            last.1 = y;
        } else {
            runs.push((y, y));
        }
    }
    runs
}

fn owner_band(pixels: Pixels<'_>, index: i32) -> bool {
    let x = 84 + 400 * index;
    let (mut bands, mut height) = (0, 0);
    for y in (310..566).step_by(2) {
        let (Some(l), Some(r)) = (pixels.absolute(x - 2, y), pixels.absolute(x + 2, y)) else {
            return false;
        };
        let violet = [l, r].iter().all(|[r, g, b]| {
            let (r, g, b) = (i16::from(*r), i16::from(*g), i16::from(*b));
            (214..=239).contains(&g) && (2..=14).contains(&(r - g)) && (9..=26).contains(&(b - g))
        });
        height = if violet { height + 2 } else { 0 };
        if height == 24 {
            bands += 1;
            if bands == 2 {
                return true;
            }
        }
    }
    false
}

fn pt_label(pixels: Pixels<'_>, entry: &Entry, index: i32) -> Option<bool> {
    let model = Glyph::from_json(&entry.codex_choice["pt"][0]["glyph"])?;
    let suffix = model.slice_columns(model.columns().get(3)?.0, model.w)?;
    let x = 218 + 400 * index;
    let labeled = |y, h| {
        let shape = Glyph::sample(pixels, Rect { x, y, w: 72, h }, green)?;
        if !(12..=20).contains(&shape.h) || !(36..=45).contains(&shape.w) {
            return Some(false);
        }
        let tail = shape.slice_columns(shape.w.checked_sub(suffix.w)?, shape.w)?;
        Some(similarity(&tail, &suffix, 0.72, 0.20) >= 0.78)
    };
    if labeled(410, 29) == Some(true) {
        return Some(true);
    }
    let crop = pixels.crop(Rect {
        x,
        y: 319,
        w: 72,
        h: 233,
    })?;
    let runs = chunks(
        (0..233).filter(|y| (0..72).step_by(2).any(|x| green(crop.rgb(x, *y)))),
        1,
    );
    let matches = runs
        .iter()
        .filter(|&&(top, bottom)| {
            let h = bottom - top + 1;
            (10..=20).contains(&h) && labeled(top + 319, h) == Some(true)
        })
        .count();
    Some(matches == 1)
}

pub fn codex_storage(pixels: Pixels<'_>, entry: &Entry, index: i32) -> Value {
    let outcome = |known, no| json!({"pt": null, "storageKnown": known, "noStorage": no});
    if owner_band(pixels, index) {
        return outcome(true, true);
    }
    if pt_label(pixels, entry, index) == Some(true) {
        return outcome(true, false);
    }
    let x = 120 + 400 * index;
    let Some(crop) = pixels.crop(Rect {
        x,
        y: 315,
        w: 62,
        h: 251,
    }) else {
        return outcome(false, false);
    };
    let runs = chunks(
        (0..251).filter(|y| (0..62).step_by(2).any(|x| pink(crop.rgb(x, *y), 30))),
        2,
    );
    let models = [
        &entry.codex_choice["noStorage"],
        &entry.codex_affixes["noStorageScrolled"]["glyph"],
    ]
    .into_iter()
    .filter_map(Glyph::from_json)
    .collect::<Vec<_>>();
    for (top, bottom) in runs {
        if !(8..=22).contains(&(bottom - top + 1)) {
            continue;
        }
        let shape = Glyph::sample(
            pixels,
            Rect {
                x,
                y: top + 314,
                w: 140,
                h: bottom - top + 3,
            },
            |rgb| rgb.into_iter().max().unwrap() <= 185 || pink(rgb, 20),
        );
        if let Some(shape) = shape
            && models
                .iter()
                .any(|model| similarity(&shape, model, 0.88, 0.06) >= 0.96)
        {
            return outcome(true, true);
        }
    }
    outcome(false, false)
}

pub(crate) fn codex_storage_ocr(
    pixels: Pixels<'_>,
    index: i32,
    provider: &dyn OcrProvider,
) -> StorageClass {
    if owner_band(pixels, index) {
        return StorageClass::GodNoStorage;
    }
    let x = 400 * index;
    let Some(crop) = pixels.crop(Rect {
        x: 100 + x,
        y: 315,
        w: 205,
        h: 255,
    }) else {
        return StorageClass::Unread;
    };
    let points_band = |y| (124..151).any(|dx| green(crop.rgb(dx, y)));
    let god_band = |y| (14..66).any(|dx| pink(crop.rgb(dx, y), 25));
    let bands = [
        (false, chunks((0..255).filter(|&y| points_band(y)), 2)),
        (true, chunks((0..255).filter(|&y| god_band(y)), 2)),
    ];
    let mut ordinary = false;
    for (god, ranges) in bands {
        for (top, bottom) in ranges {
            if top < 4 || bottom >= 251 || !(9..=22).contains(&(bottom - top + 1)) {
                continue;
            }
            let width = if god {
                170
            } else {
                // The green amount is only a locator. Do not ask CTC to read the PT value.
                (122..151)
                    .find(|&dx| (top..=bottom).any(|y| green(crop.rgb(dx, y))))
                    .unwrap_or(129)
                    + 3
            };
            let area = Rect {
                x: 98 + x,
                y: 311 + top,
                w: width,
                h: bottom - top + 9,
            };
            let Some(text) = entry_ocr::line(pixels, provider, OcrSite::CodexStorage, area) else {
                continue;
            };
            match storage_label(&text) {
                StorageClass::GodNoStorage => return StorageClass::GodNoStorage,
                StorageClass::Ordinary if !god => ordinary = true,
                _ => {}
            }
        }
    }
    if ordinary {
        StorageClass::Ordinary
    } else {
        StorageClass::Unread
    }
}

pub(crate) fn storage_label(text: &str) -> StorageClass {
    let text = text.trim_start_matches(['·', '•', '・', '.', '-']);
    if matches!(
        text,
        "无法获取存储数据" | "无法获得存储数据" | "无法获得该法典的存储数据"
    ) {
        return StorageClass::GodNoStorage;
    }
    let amount = text.strip_prefix("存储数据保存上限");
    if amount.is_some_and(|amount| {
        let amount = amount.to_ascii_lowercase();
        amount.strip_suffix("pt").is_some_and(|digits| {
            !digits.is_empty() && digits.bytes().all(|ch| ch.is_ascii_digit())
        }) || amount.is_empty()
    }) {
        StorageClass::Ordinary
    } else {
        StorageClass::Unread
    }
}

fn label(shape: &Glyph, models: &Value, key: &str, threshold: f64) -> Option<Value> {
    let mut scores: BTreeMap<String, (Value, f64)> = BTreeMap::new();
    for row in models.as_array()? {
        let Some(glyph) = Glyph::from_json(&row["glyph"]) else {
            continue;
        };
        let value = &row[key];
        let score = similarity(shape, &glyph, 0.72, 0.26);
        let best = scores
            .entry(value.to_string())
            .or_insert((value.clone(), 0.0));
        best.1 = best.1.max(score);
    }
    let mut scores: Vec<_> = scores.into_values().collect();
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (name, best) = scores.first()?;
    (*best >= threshold && scores.get(1).is_none_or(|second| best - second.1 >= 0.08))
        .then(|| name.clone())
}

fn codex_affix_area(index: i32) -> Rect {
    Rect {
        x: 95 + 400 * index,
        y: 315,
        w: 282,
        h: 255,
    }
}

pub(crate) fn orange_tag(crop: Crop<'_>, x: usize, y: usize) -> bool {
    let [r, g, b] = crop.rgb(x as i32, y as i32).map(i16::from);
    r >= 218 && r - g >= 66 && g - b >= 38 && (95..=172).contains(&g)
}

pub(crate) fn obscured_tag_column(crop: Crop<'_>) -> bool {
    (0..crop.height() - 5).step_by(2).any(|y| {
        [y, y + 2, y + 4].into_iter().all(|y| {
            (14..58)
                .step_by(4)
                .all(|x| crop.rgb(x, y).into_iter().all(|c| c < 145))
        })
    })
}

struct TagRow {
    top: usize,
    bottom: usize,
    locale: &'static str,
    complete: bool,
    name_start: usize,
    digit_start: usize,
    closing: usize,
}

fn codex_affix_rows(crop: Crop<'_>) -> Option<(Vec<TagRow>, usize, bool)> {
    let mask = |x, y| orange_tag(crop, x, y);
    let mut rows = Vec::new();
    for (locale, opening, name_start, digit_start, closing) in
        [("zh-CN", 9, 14, 45, 55), ("zh-TW", 18, 24, 55, 65)]
    {
        let active = (0..255).filter(|y| (opening..opening + 4).any(|x| mask(x, *y as usize)));
        for (top, bottom) in chunks(active, 1) {
            let top = top as usize;
            let bottom = bottom as usize + 1;
            let height = bottom - top;
            if height < 4 || (top..bottom).any(|y| (0..opening).any(|x| mask(x, y))) {
                continue;
            }
            let bracket = (opening..opening + 4)
                .map(|x| (top..bottom).filter(|y| mask(x, *y)).count())
                .max()?;
            if bracket < height - 2 {
                continue;
            }
            let complete = (14..=15).contains(&height)
                && (top..bottom)
                    .filter(|y| (closing..closing + 5).any(|x| mask(x, *y)))
                    .count()
                    >= 12;
            rows.push(TagRow {
                top,
                bottom,
                locale,
                complete,
                name_start,
                digit_start,
                closing,
            });
        }
    }
    rows.sort_by_key(|r| r.top);
    let unmatched = (0..255).filter(|y| {
        !rows
            .iter()
            .any(|r| (r.top..r.bottom).contains(&(*y as usize)))
            && (0..35).any(|x| mask(x, *y as usize))
    });
    let unread = chunks(unmatched, 1)
        .iter()
        .filter(|&&(a, b)| b - a + 1 >= 4)
        .count();
    let bottom_clear =
        !(252..255).any(|y| (0..282).any(|x| crop.rgb(x, y).into_iter().min().unwrap() < 188));
    Some((rows, unread, bottom_clear))
}

pub fn codex_affixes(pixels: Pixels<'_>, entry: &Entry, index: i32) -> Option<Value> {
    let crop = pixels.crop(codex_affix_area(index))?;
    let mask = |x, y| orange_tag(crop, x, y);
    let (rows, mut unread, bottom_clear) = codex_affix_rows(crop)?;
    let mut full = unread;
    let mut tiers = Vec::new();
    let mut visible = Map::new();
    for TagRow {
        top,
        bottom,
        locale,
        complete,
        name_start,
        digit_start,
        closing,
    } in rows
    {
        if !complete {
            unread += 1;
            full += usize::from(top < 255 - 17);
            continue;
        }
        let models = &entry.codex_affixes["models"][locale];
        let name_bits = Glyph::from_mask(digit_start - name_start, bottom - top, |x, y| {
            mask(x + name_start, y + top)
        });
        let tier_bits = Glyph::from_mask(closing - digit_start, bottom - top, |x, y| {
            mask(x + digit_start, y + top)
        });
        let family = label(&name_bits, &models["families"], "family", 0.76);
        let model = family
            .as_ref()
            .and_then(Value::as_str)
            .map(|name| &entry.codex_affixes["labels"][name]);
        let tier = label(&tier_bits, &models["tiers"], "tier", 0.88).and_then(|tier| tier.as_u64());
        if let (Some(model), Some(tier)) = (model, tier)
            && let (Some(first), Some(count)) = (model["first"].as_u64(), model["count"].as_u64())
            && (1..=count).contains(&tier)
        {
            let id = format!("zero_orb_penalty_{:03}", first + tier - 1);
            visible.insert(
                id,
                json!({"family":family,"name":model["name"],"tier":tier}),
            );
        } else {
            unread += 1;
            full += 1;
            if model.is_some_and(|model| !model.is_null()) {
                tiers.push(family);
            }
        }
    }
    let clear = !visible.is_empty() && bottom_clear;
    Some(
        json!({"visible":visible,"unreadRows":unread,"unreadFullRows":full,"unreadTiers":tiers,"bottomClear":clear}),
    )
}

pub(crate) fn codex_affixes_ocr(
    pixels: Pixels<'_>,
    entry: &Entry,
    index: i32,
    provider: &dyn OcrProvider,
) -> Option<AffixEvidence> {
    let area = codex_affix_area(index);
    let crop = pixels.crop(area)?;
    let (rows, unmatched, bottom_clear) = codex_affix_rows(crop)?;
    let unmatched = unmatched + usize::from(obscured_tag_column(crop));
    let mut evidence = AffixEvidence {
        unread_rows: unmatched,
        unread_full_rows: unmatched,
        ..Default::default()
    };
    for row in rows {
        if !row.complete || row.top == 0 || row.bottom >= 255 {
            evidence.unread_rows += 1;
            evidence.unread_full_rows += usize::from(row.top < 255 - 17);
            continue;
        }
        let start = row.name_start as i32;
        let region = Rect {
            x: area.x + start,
            y: area.y + row.top as i32 - 1,
            w: row.closing as i32 - start,
            h: (row.bottom - row.top) as i32 + 2,
        };
        let digit_ink = (row.top..row.bottom)
            .any(|y| (row.digit_start..row.closing).any(|x| orange_tag(crop, x, y)));
        entry_ocr::read_affix(&mut evidence, pixels, entry, provider, region, digit_ink);
    }
    evidence.bottom_clear = !evidence.visible.is_empty() && bottom_clear;
    Some(evidence)
}

fn region(pixels: Pixels<'_>, x: i32, y: i32, dx: f64, dy: f64, raw: &str) -> Option<bool> {
    pixels.region(
        x,
        y,
        Search {
            dx,
            dy,
            rate: 1.0,
            precision: 1.0,
        },
        &Color::parse(raw, ColorOrder::Bgr).expect("valid source constant"),
    )
}

pub fn route_upper(pixels: Pixels<'_>) -> Option<u8> {
    region(pixels, 550, 628, 5.0, 10.0, "FEFFD4-6F6F6F").map(u8::from)
}

pub fn route_reward(
    pixels: Pixels<'_>,
    routes: &Routes,
    season: Option<i64>,
    phase: i32,
    row: i32,
    col: i32,
) -> Option<Vec<String>> {
    if season != Some(3) {
        return None;
    }
    let x = -23 + 76 * col - 6 * phase;
    let y = 719 - (277 - 45 * row);
    let matches = |shape: &Glyph, models: &[Value]| {
        models
            .iter()
            .filter_map(Glyph::from_json)
            .any(|model| similarity(shape, &model, 0.88, 0.06) >= 0.97)
    };
    let title = |rgb: [u8; 3]| rgb.into_iter().max().unwrap() >= 175;
    for shift in [0, -6] {
        let Some(shape) = Glyph::sample(
            pixels,
            Rect {
                x: x + 32 + shift,
                y: y - 13,
                w: 24,
                h: 26,
            },
            title,
        ) else {
            break;
        };
        if let Some(badge) = routes
            .reward_badges
            .iter()
            .find(|b| matches(&shape, &b.glyphs))
        {
            return Some(badge.rewards.clone());
        }
    }
    if row == 5 {
        let shape = Glyph::sample(
            pixels,
            Rect {
                x: x + 26,
                y: y - 9,
                w: 24,
                h: 26,
            },
            title,
        )?;
        if let Some(badge) = routes
            .reward_badges
            .iter()
            .find(|b| matches(&shape, &b.bottom_glyphs))
        {
            return Some(badge.rewards.clone());
        }
    }
    None
}

pub fn route_node(
    pixels: Pixels<'_>,
    routes: &Routes,
    season: Option<i64>,
    phase: i32,
    row: i32,
    col: i32,
) -> Option<u8> {
    let (x, y) = (277 - 45 * row, -23 + 76 * col - 6 * phase);
    if season == Some(3) {
        for (color, normal, special) in [("502D87-142029", 1, 6), ("8E2B40-1F2023", 2, 7)] {
            if region(pixels, x, y + 10, 5.0, 3.0, color)? {
                let reward = route_reward(pixels, routes, season, phase, row, col);
                return Some(if reward.is_some_and(|r| !r.is_empty()) {
                    special
                } else {
                    normal
                });
            }
        }
    }
    for (color, normal, special) in [
        ("502D87-142029", 1, 6),
        ("4F4B34-1F1A25", 3, 8),
        ("274D7E-141B25", 4, 5),
        ("8E2B40-1F2023", 2, 7),
    ] {
        if region(pixels, x, y, 1.0, 1.0, color)? {
            return Some(if region(pixels, x, y + 28, 1.0, 1.0, "C9FBFF-141414")? {
                special
            } else {
                normal
            });
        }
    }
    Some(0)
}

pub fn route_link(
    pixels: Pixels<'_>,
    phase: i32,
    from_row: i32,
    from_col: i32,
    to_row: i32,
    to_col: i32,
) -> Option<u8> {
    let (ex, ey) = (274 - 45 * to_row, -36 + 76 * to_col - 6 * phase);
    let sx = (f64::from(274 - 45 * from_row) * 0.6 + f64::from(ex) * 0.4).round_ties_even() as i32;
    let sy = (f64::from(15 + 76 * from_col - 6 * phase) * 0.6 + f64::from(ey) * 0.4)
        .round_ties_even() as i32;
    if [sx, ex].iter().any(|x| !(0..720).contains(x))
        || [sy, ey].iter().any(|y| !(0..1280).contains(y))
    {
        return None;
    }
    let [x1, y1] = pixels.rotation.map_portrait(sx, sy);
    let [x2, y2] = pixels.rotation.map_portrait(ex, ey);
    let (dx, dy) = (x2 - x1, y2 - y1);
    let length = dx.abs().max(dy.abs());
    if length == 0 {
        return Some(0);
    }
    let mut passed = 0;
    let mut unknown = 0;
    let color = Color::parse("FEFFD4-202020", ColorOrder::Bgr).expect("valid source constant");
    for i in 0..length {
        let x = f64::from(x1) + f64::from(i * dx) / f64::from(length);
        let y = f64::from(y1) + f64::from(i * dy) / f64::from(length);
        match pixels.region_absolute(x, y, 3.0, 3.0, &color, 1.0) {
            Some(true) => passed += 1,
            None => unknown += 1,
            Some(false) => (),
        }
        if f64::from(passed) / f64::from(length) >= 0.9 {
            return Some(1);
        }
        if f64::from(passed + unknown + length - 1 - i) / f64::from(length) < 0.9 {
            return Some(0);
        }
    }
    if f64::from(passed + unknown) / f64::from(length) >= 0.9 {
        None
    } else {
        Some(0)
    }
}
