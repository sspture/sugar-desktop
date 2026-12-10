//! Fixed entry glyphs and fresh board evidence for codex/season rule decisions.
use crate::{
    Config, Glyph, OcrLine, OcrProbe, OcrProvider, OcrResult, OcrSite, Pixels, Recognition,
    Recognizer, Rect, RgbaFrame,
    auxiliary::{
        codex_affixes, codex_affixes_ocr, codex_storage, codex_storage_ocr, obscured_tag_column,
        orange_tag, storage_label,
    },
    crystal_evidence::DIALOG,
    entry_ocr,
    ocr::CODEX_CONFIRMATION,
    similarity,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sugar_assets::{Assets, DataMap, Entry};
use sugar_core::{
    BoardFingerprint, PageId,
    codex_affixes::{AffixEvidence, AffixFamily, AffixSignature, VisibleAffix},
    codex_entry::{
        CodexCandidate, CodexConfig, CodexDetails, CodexEvidence, CodexMap, CodexModal,
        CodexTarget, StorageClass,
    },
};

pub fn codex_maps(assets: &Assets) -> Vec<CodexMap> {
    assets
        .entry()
        .maps
        .iter()
        .map(|row| CodexMap {
            name: row["name"].as_str().expect("validated map name").to_owned(),
            fixed_element: (row["season"].as_bool() == Some(true))
                .then(|| row["element"].as_u64().and_then(|n| u8::try_from(n).ok()))
                .flatten(),
        })
        .collect()
}

impl Recognizer<'_> {
    pub fn codex_evidence(
        &self,
        image: &RgbaFrame,
        vision: &Config,
        recognition: &Recognition,
        settings: &CodexConfig,
        ocr: Option<&dyn OcrProvider>,
    ) -> CodexEvidence {
        self.codex_evidence_with_confirmation(image, vision, recognition, settings, ocr, |pixels| {
            let Some(OcrResult::Text(lines)) =
                ocr.and_then(|provider| OcrProbe::CodexConfirmation.read(pixels, provider))
            else {
                return false;
            };
            god_modal(&lines)
        })
    }

    pub(crate) fn codex_evidence_with_confirmation(
        &self,
        image: &RgbaFrame,
        vision: &Config,
        recognition: &Recognition,
        settings: &CodexConfig,
        ocr: Option<&dyn OcrProvider>,
        is_god_confirmation: impl FnOnce(Pixels<'_>) -> bool,
    ) -> CodexEvidence {
        let mut out = CodexEvidence::default();
        let page = PageId::from_raw(recognition.frame.page_id);
        let pixels = self.rule_pixels(image, recognition);
        let entry = self.rule_assets().entry();
        let ocr = if vision.locale.as_deref() == Some("zh-TW")
            || settings.locale == sugar_core::codex_entry::CodexLocale::Traditional
        {
            None
        } else {
            ocr
        };
        if !recognition
            .frame
            .markers
            .get("networkRetry")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && matches!(
                page,
                Some(PageId::Confirmation | PageId::NetworkDialog | PageId::Unknown) | None
            )
            && season_refresh(pixels, entry, true) == Some(true)
        {
            out.modal = Some(CodexModal::Observation);
            return out;
        }
        if !recognition.frame.known || recognition.frame.incomplete {
            return out;
        }
        use PageId::*;
        match page {
            Some(Confirmation) => {
                if is_god_confirmation(pixels) {
                    out.modal = Some(CodexModal::GodNoStorage);
                }
            }
            Some(Notice) => {
                out.coordinate_reset = recognition
                    .frame
                    .markers
                    .get("coordinateReset")
                    .and_then(Value::as_bool)
                    == Some(true)
                    || self.rule_mask(pixels, "reset", 220, false)
                    || self.rule_mask(pixels, "coordinateResetTW", 220, true);
            }
            Some(CodexSlot) => {
                out.selected_slot = selected_slot(pixels);
                let empty = self.rule_mask(pixels, "empty", 220, true)
                    || self.rule_mask(pixels, "emptyTW", 220, true);
                out.slot_empty = Some(empty);
                out.slot_enter_ready = enter_ready(pixels);
                if !empty {
                    out.slot_details = slot_details(pixels, entry, ocr);
                }
            }
            Some(CodexSynthesis) => {
                out.synthesis.details = CodexDetails {
                    map: map_name(pixels, rect(797, 270, 220, 33), entry, ocr),
                    element: synthesis_element(
                        pixels,
                        entry,
                        self.rule_mask(pixels, "none", 140, true)
                            || self.rule_mask(pixels, "noneTW", 140, true),
                        ocr,
                    ),
                };
                out.synthesis.ready = [560, 1050].map(|x| currency_ready(pixels, x, 683));
                let map_list_ocr = entry_ocr::for_site(ocr, OcrSite::EntryList);
                let rows = map_list_ocr
                    .filter(|_| {
                        !matches!(
                            settings.target,
                            CodexTarget::Existing | CodexTarget::Remembered { element: None }
                        )
                    })
                    .map(|provider| read_map_rows(pixels, entry, provider));
                let map_row = |map: usize| {
                    if let Some(rows) = &rows {
                        return rows.get(map.checked_sub(1)?).copied().flatten();
                    }
                    find_map(
                        pixels,
                        entry,
                        map,
                        self.rule_mask(pixels, "mapListTopTW", 220, true),
                    )
                };
                if let CodexTarget::Map(map) = settings.target {
                    if let Some(bin) = map
                        .checked_sub(1)
                        .and_then(|map| out.synthesis.map_rows.get_mut(usize::from(map)))
                    {
                        *bin = map_row(usize::from(map));
                    }
                } else if matches!(
                    settings.target,
                    CodexTarget::Remembered { element: Some(_) }
                ) {
                    // A remembered-map replacement can refer to any visible original map.
                    for (index, row) in out.synthesis.map_rows.iter_mut().enumerate() {
                        *row = map_row(index + 1);
                    }
                }
                let desired = match settings.target {
                    CodexTarget::Map(id) => entry
                        .maps
                        .get(usize::from(id.saturating_sub(1)))
                        .and_then(|map| map["element"].as_u64())
                        .and_then(|id| u8::try_from(id).ok())
                        .or(Some(settings.regular_element)),
                    CodexTarget::Remembered { element } => element,
                    CodexTarget::Existing => None,
                };
                if let Some(element) = desired
                    && let Some(row) = out.synthesis.element_rows.get_mut(usize::from(element))
                {
                    *row = find_element(pixels, entry, usize::from(element));
                }
                out.synthesis.map_list = list_fingerprint(pixels, false);
                out.synthesis.element_list = list_fingerprint(pixels, true);
            }
            Some(CodexChoice | CodexReward) => {
                let details = matches!(settings.target, CodexTarget::Remembered { .. })
                    || page == Some(CodexReward) && settings.filter_free_map;
                let inspect_affixes = !settings.codex_exclusions.is_empty();
                out.candidate_batch = batch_fingerprint(pixels);
                if details {
                    out.candidate_details = candidate_details(pixels, entry, 1, ocr);
                }
                let storage_ocr = entry_ocr::for_site(ocr, OcrSite::CodexStorage);
                let affix_ocr = entry_ocr::for_site(ocr, OcrSite::AffixTag);
                out.candidates = std::array::from_fn(|index| {
                    let storage = if let Some(provider) = storage_ocr {
                        codex_storage_ocr(pixels, index as i32, provider)
                    } else {
                        let storage = codex_storage(pixels, entry, index as i32);
                        if storage["noStorage"].as_bool() == Some(true) {
                            StorageClass::GodNoStorage
                        } else if storage["storageKnown"].as_bool() == Some(true) {
                            StorageClass::Ordinary
                        } else {
                            StorageClass::Unread
                        }
                    };
                    CodexCandidate {
                        details: if details {
                            if index == 1 {
                                out.candidate_details
                            } else {
                                candidate_details(pixels, entry, index, ocr)
                            }
                        } else {
                            CodexDetails::default()
                        },
                        storage,
                        highlighted: choice_selected(pixels, index),
                        signature: inspect_affixes
                            .then(|| candidate_signature(pixels, index))
                            .flatten(),
                        affixes: if !inspect_affixes {
                            None
                        } else if let Some(provider) = affix_ocr {
                            codex_affixes_ocr(pixels, entry, index as i32, provider)
                        } else {
                            codex_affixes(pixels, entry, index as i32).and_then(affix_evidence)
                        },
                    }
                });
                if page == Some(CodexChoice) {
                    out.reroll_ready = ["gold", "orb"].map(|currency| {
                        let [x, y] = coords::<2>(&entry.codex_choice["fees"][currency]["ready"])?;
                        currency_ready(pixels, x, y)
                    });
                }
            }
            Some(SeasonList) => {
                out.season_fingerprint = season_fingerprint(pixels);
                out.season_pt = season_pt(pixels, entry);
                if !settings.season_exclusions.is_empty()
                    && vision.locale.as_deref() != Some("zh-TW")
                    && settings.locale != sugar_core::codex_entry::CodexLocale::Traditional
                {
                    out.season_affixes =
                        season_affixes(pixels, entry, entry_ocr::for_site(ocr, OcrSite::AffixTag));
                    out.season_refresh_ready = season_refresh(pixels, entry, false);
                }
            }
            _ => {}
        }
        out
    }
}

fn coords<const N: usize>(value: &Value) -> Option<[i32; N]> {
    value
        .as_array()?
        .iter()
        .map(|v| i32::try_from(v.as_i64()?).ok())
        .collect::<Option<Vec<_>>>()?
        .try_into()
        .ok()
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn rect_json(value: &Value) -> Option<Rect> {
    let [x, y, w, h] = coords(value)?;
    Some(rect(x, y, w, h))
}

fn hash(bits: impl IntoIterator<Item = u8>) -> BoardFingerprint {
    let buffer = bits.into_iter().collect::<Vec<_>>();
    let result = Sha256::digest(buffer);
    BoardFingerprint(u64::from_le_bytes(
        result[..8].try_into().expect("digest prefix"),
    ))
}

fn selected_slot(pixels: Pixels<'_>) -> Option<u8> {
    let mut selected = None;
    for index in 0..3 {
        let mut hits = 0;
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (0, 0)] {
            let color = pixels.absolute(35 + dx, 255 + 134 * index + dy)?;
            let min = color.into_iter().min()?;
            let max = color.into_iter().max()?;
            hits += u8::from(min >= 160 && max - min <= 20);
        }
        if hits >= 4 && selected.replace(index as u8).is_some() {
            return None;
        }
    }
    selected
}

fn enter_ready(pixels: Pixels<'_>) -> Option<bool> {
    if pixels.absolute(906, 649)?.into_iter().min()? < 220 {
        return Some(false);
    }
    for (x, y) in [(1050, 649), (1130, 651)] {
        let [r, g, b] = pixels.absolute(x, y)?.map(u16::from);
        if r <= g + 6 || b <= r + 8 {
            return Some(false);
        }
    }
    Some(true)
}

fn currency_ready(pixels: Pixels<'_>, x: i32, y: i32) -> Option<bool> {
    let [r, g, b] = pixels.absolute(x, y)?;
    Some(r < 100 && g > 80 && b > 150)
}

fn choice_selected(pixels: Pixels<'_>, index: usize) -> Option<bool> {
    let mut hits = 0;
    for x in [100, 200, 300] {
        let [r, g, b] = pixels.absolute(x + 400 * index as i32, 147)?.map(i16::from);
        hits += u8::from(r >= 180 && g >= 175 && b < g - 15 && r >= g);
    }
    Some(hits >= 2)
}

fn slot_details(pixels: Pixels<'_>, entry: &Entry, ocr: Option<&dyn OcrProvider>) -> CodexDetails {
    let map = map_name(pixels, rect(896, 140, 210, 39), entry, ocr);
    let fixed = map.and_then(|id| fixed_element(entry, id));
    CodexDetails {
        map,
        element: fixed.or_else(|| stored_element(pixels, rect(927, 279, 314, 34), entry, ocr)),
    }
}

fn candidate_details(
    pixels: Pixels<'_>,
    entry: &Entry,
    index: usize,
    ocr: Option<&dyn OcrProvider>,
) -> CodexDetails {
    let x = 400 * (index as i32 - 1);
    CodexDetails {
        map: map_name(pixels, rect(487 + x, 195, 219, 40), entry, ocr),
        element: stored_element(pixels, rect(512 + x, 315, 282, 30), entry, ocr),
    }
}

fn fixed_element(entry: &Entry, id: u8) -> Option<u8> {
    let map = entry.maps.get(usize::from(id.checked_sub(1)?))?;
    (map["season"].as_bool() == Some(true))
        .then(|| u8::try_from(map["element"].as_u64()?).ok())
        .flatten()
}

/// Trim large blank margins so the line fits the recognizer without squeezing its strokes.
fn ink_bounds(pixels: Pixels<'_>, area: Rect, lit: impl Fn([u8; 3]) -> bool) -> Option<Rect> {
    let crop = pixels.crop(area)?;
    let (mut left, mut right, mut top, mut bottom) = (area.w, -1, area.h, -1);
    for y in 0..area.h {
        for x in 0..area.w {
            if lit(crop.rgb(x, y)) {
                left = left.min(x);
                right = right.max(x);
                top = top.min(y);
                bottom = bottom.max(y);
            }
        }
    }
    if right - left < 10 || bottom - top < 8 {
        return None;
    }
    let left = (left - 4).max(0);
    let right = (right + 5).min(area.w);
    let top = (top - 4).max(0);
    let bottom = (bottom + 5).min(area.h);
    Some(rect(
        area.x + left,
        area.y + top,
        right - left,
        bottom - top,
    ))
}

fn map_name(
    pixels: Pixels<'_>,
    area: Rect,
    entry: &Entry,
    ocr: Option<&dyn OcrProvider>,
) -> Option<u8> {
    if let Some(provider) = entry_ocr::for_site(ocr, OcrSite::EntryTitle) {
        let area =
            ink_bounds(pixels, area, |[r, g, b]| r >= 175 && g >= 185 && b >= 165).unwrap_or(area);
        let name = entry_ocr::line(pixels, provider, OcrSite::EntryTitle, area)?;
        return map_id(entry, &name);
    }
    map_id(entry, word(pixels, area, &entry.map_models, false)?)
}

fn map_id(entry: &Entry, name: &str) -> Option<u8> {
    entry
        .maps
        .iter()
        .position(|row| row["name"].as_str() == Some(name))
        .and_then(|index| u8::try_from(index + 1).ok())
}

fn element_id(entry: &Entry, text: &str) -> Option<u8> {
    entry
        .elements
        .iter()
        .position(|name| name.as_str() == Some(text))
        .and_then(|i| u8::try_from(i).ok())
}

fn stored_element(
    pixels: Pixels<'_>,
    area: Rect,
    entry: &Entry,
    ocr: Option<&dyn OcrProvider>,
) -> Option<u8> {
    if let Some(provider) = entry_ocr::for_site(ocr, OcrSite::EntryTitle) {
        let purple = ink_bounds(pixels, area, |rgb| {
            let [r, g, b] = rgb.map(i16::from);
            r + b - 2 * g >= 74 && b >= 166
        });
        if let Some(title) = purple {
            let text = entry_ocr::line(pixels, provider, OcrSite::EntryTitle, title)?;
            return element_id(entry, &text);
        }
        // The first block can explicitly be the storage line when no element is active.
        // A blank or occluded panel alone is not evidence of "none".
        let text = entry_ocr::line(
            pixels,
            provider,
            OcrSite::EntryTitle,
            rect(area.x - 21, area.y, 218, area.h),
        )?;
        return (storage_label(&text) == StorageClass::Ordinary).then_some(0);
    }
    if let Some(word) =
        word(pixels, area, &entry.element_models, true).and_then(|name| name.parse().ok())
    {
        return Some(word);
    }
    let crop = pixels.crop(area)?;
    for y in (0..area.h).step_by(3) {
        for x in (0..area.w).step_by(3) {
            let [r, g, b] = crop.rgb(x, y).map(i16::from);
            if r + b - 2 * g >= 70 {
                return None;
            }
        }
    }
    Some(0)
}

fn synthesis_element(
    pixels: Pixels<'_>,
    entry: &Entry,
    none: bool,
    ocr: Option<&dyn OcrProvider>,
) -> Option<u8> {
    if let Some(provider) = entry_ocr::for_site(ocr, OcrSite::EntryTitle)
        && let Some(area) = ink_bounds(pixels, rect(751, 319, 277, 32), |[r, g, b]| {
            r >= 160 && g >= 180 && b >= 170
        })
        && let Some(element) = entry_ocr::line(pixels, provider, OcrSite::EntryTitle, area)
            .and_then(|text| element_id(entry, &text))
    {
        return Some(element);
    }
    let ring = |x: i32, y: i32| {
        let mut hits = 0;
        for dx in [-3, 0, 3] {
            for dy in [-5, 0, 5] {
                let Some([r, g, b]) = pixels.absolute(x + dx, y + dy).map(|c| c.map(i16::from))
                else {
                    return false;
                };
                hits += u8::from(g >= 115 && g - r >= 40 && b - r >= 55);
            }
        }
        hits >= 4
    };
    let mut selected = [104, 197, 288, 380, 472, 565]
        .into_iter()
        .enumerate()
        .filter(|(_, y)| ring(347, *y) && ring(416, *y));
    if let Some((index, _)) = selected.next() {
        return selected.next().is_none().then_some(index as u8);
    }
    if entry_ocr::for_site(ocr, OcrSite::EntryTitle).is_some() {
        return None;
    }
    if none {
        return Some(0);
    }
    word(
        pixels,
        rect(726, 319, 303, 32),
        &entry.element_models,
        false,
    )
    .and_then(|name| name.parse().ok())
}

fn read_map_rows(
    pixels: Pixels<'_>,
    entry: &Entry,
    provider: &dyn OcrProvider,
) -> [Option<u16>; 9] {
    let area = rect(61, 70, 158, 540);
    let detections =
        entry_ocr::lines(pixels, provider, OcrSite::EntryList, area).unwrap_or_default();
    std::array::from_fn(|i| {
        let mut matches = detections.iter().filter_map(|line| {
            if usize::from(map_id(entry, &entry_ocr::normalize(&line.text))?) != i + 1 {
                return None;
            }
            let [left, top, right, bottom] = line.rect?;
            if left < 0.0
                || right > f64::from(area.w)
                || top < 1.0
                || bottom > f64::from(area.h - 1)
                || bottom - top < 10.0
            {
                return None;
            }
            // The first tile stays clickable below the upper edge of the viewport.
            Some(105.max((f64::from(area.y) + (top + bottom) / 2.0).round() as u16))
        });
        matches.next().filter(|_| matches.next().is_none())
    })
}

fn word<'a>(pixels: Pixels<'_>, area: Rect, models: &'a DataMap, purple: bool) -> Option<&'a str> {
    let crop = pixels.crop(area)?;
    let w = usize::try_from(area.w).ok()?;
    let h = usize::try_from(area.h).ok()?;
    let mut levels = Vec::with_capacity(w * h);
    for y in 0..area.h {
        for x in 0..area.w {
            let [r, g, b] = crop.rgb(x, y).map(i16::from);
            levels.push(if purple {
                r + b - 2 * g
            } else {
                r.min(g).min(b)
            });
        }
    }
    let minimum = if purple { 70 } else { 100 };
    let peak = *levels.iter().max()?;
    if peak < minimum {
        return None;
    }
    let threshold = (i32::from(minimum) * 100).max(i32::from(peak) * 88);
    let lit =
        |x: usize, y: usize| x < w && y < h && i32::from(levels[y * w + x]) * 100 >= threshold;
    let (mut left, mut right, mut top, mut bottom) = (w, 0, h, 0);
    for y in 0..h {
        for x in 0..w {
            if lit(x, y) {
                left = left.min(x);
                right = right.max(x);
                top = top.min(y);
                bottom = bottom.max(y);
            }
        }
    }
    if right < left || bottom < top {
        return None;
    }
    let w = right - left + 1;
    let h = bottom - top + 1;
    let ratio = w as f64 / h as f64;
    let lit = |x: usize, y: usize| {
        if x >= w || y >= h {
            return false;
        }
        i32::from(
            levels[(top + y) * usize::try_from(area.w).expect("positive word width") + left + x],
        ) * 100
            >= threshold
    };
    let mut samples = std::collections::BTreeMap::new();
    let (mut best, mut second, mut name) = (-1.0, -1.0, None);
    for (label, variants) in models {
        let mut score: f64 = -1.0;
        for model in variants.as_array()?.iter() {
            let chars = usize::try_from(model["chars"].as_u64()?).ok()?;
            if (ratio / model["ratio"].as_f64()? - 1.0).abs() >= 0.22 {
                continue;
            }
            let sample = samples
                .entry(chars)
                .or_insert_with(|| render_word(&lit, w, h, chars));
            let template = model["grids"]["W:01"]["values"].as_array()?;
            if template.len() != sample.len() {
                continue;
            }
            let mut both = 0;
            let mut total = 0;
            for (seen, wanted) in sample.iter().zip(template) {
                let wanted = wanted.as_u64()? != 0;
                total += u32::from(*seen) + u32::from(wanted);
                both += u32::from(*seen && wanted);
            }
            if total > 0 {
                score = score.max(f64::from(2 * both) / f64::from(total));
            }
        }
        if score > best {
            second = best;
            best = score;
            name = Some(label.as_str());
        } else if score > second {
            second = score;
        }
    }
    (best >= 0.79 && best - second >= 0.12)
        .then_some(name)
        .flatten()
}

fn render_word(lit: &impl Fn(usize, usize) -> bool, w: usize, h: usize, chars: usize) -> Vec<bool> {
    let output_h = chars * 12;
    let mut rendered = Vec::with_capacity(14 * output_h);
    let edge = |length: usize, slot: usize, count: usize| (2 * length * slot + count) / (2 * count);
    for row in 0..output_h {
        let xmin = edge(w, row, output_h);
        let xmax = (xmin + 1).max(edge(w, row + 1, output_h));
        for col in 0..14 {
            let start = edge(h, col, 14);
            let end = (start + 1).max(edge(h, col + 1, 14));
            rendered.push((xmin..xmax).any(|x| (start..end).any(|y| y < h && lit(x, h - 1 - y))));
        }
    }
    rendered
}

fn find_map(pixels: Pixels<'_>, entry: &Entry, index: usize, top_tw: bool) -> Option<u16> {
    let records = &entry.list_labels;
    let scan = |record: &Value, y: i32| {
        let Some(height) = record["height"].as_i64() else {
            return false;
        };
        if pixels.crop(rect(64, y, 160, height as i32)).is_none() {
            return false;
        }
        let Some(points) = record["points"].as_array() else {
            return false;
        };
        let mut positive = 0;
        let mut negative = 0;
        for point in points {
            let Some([dx, dy, on]) = coords(point) else {
                return false;
            };
            let Some(color) = pixels.absolute(64 + dx, y + dy) else {
                return false;
            };
            let bright = color.into_iter().min().unwrap() >= if on == 1 { 190 } else { 220 };
            if bright == (on == 1) {
                if on == 1 {
                    positive += 1;
                } else {
                    negative += 1;
                }
            }
        }
        (positive + negative) * 100 >= points.len() * 92 && positive >= 21 && negative >= 22
    };
    if index <= 4 && (top_tw || scan(records.first()?, 156) && scan(records.get(1)?, 276)) {
        return u16::try_from(140 + 120 * index.checked_sub(1)?).ok();
    }
    let record = records.get(index.checked_sub(1)?)?;
    let height = i32::try_from(record["height"].as_i64()?).ok()?;
    (70..611 - height)
        .find(|y| scan(record, *y))
        .and_then(|y| u16::try_from(105.max(y + 14)).ok())
}

fn find_element(pixels: Pixels<'_>, entry: &Entry, index: usize) -> Option<u16> {
    let points = entry
        .icons
        .get(index)?
        .as_array()?
        .iter()
        .map(coords::<3>)
        .collect::<Option<Vec<_>>>()?;
    (98..593)
        .find(|y| {
            let mut misses = 0;
            for &[dx, dy, on] in &points {
                let Some(rgb) = pixels.absolute(382 + dx, y + dy) else {
                    return false;
                };
                misses += usize::from((rgb.into_iter().min().unwrap() >= 100) != (on == 1));
                if misses > points.len() * 3 / 100 {
                    return false;
                }
            }
            true
        })
        .and_then(|y| u16::try_from(y).ok())
}

fn list_fingerprint(pixels: Pixels<'_>, element: bool) -> Option<Vec<bool>> {
    let (left, right, cut) = if element {
        (370, 394, 100)
    } else {
        (64, 160, 220)
    };
    let bits = (90..601)
        .step_by(4)
        .flat_map(|y| {
            (left..=right).step_by(7).filter_map(move |x| {
                pixels
                    .absolute(x, y)
                    .map(|rgb| rgb.into_iter().all(|channel| channel >= cut))
            })
        })
        .collect::<Vec<_>>();
    (!bits.is_empty()).then_some(bits)
}

fn candidate_signature(pixels: Pixels<'_>, index: usize) -> Option<AffixSignature> {
    let x = 95 + 400 * index as i32;
    let header = pixels.crop(rect(x, 198, 100, 65))?;
    let body = pixels.crop(rect(x, 315, 282, 255))?;
    Some(AffixSignature {
        header: hash((0..65).flat_map(|y| {
            (0..100).map(move |x| u8::from(header.rgb(x, y).into_iter().all(|c| c > 212)))
        })),
        body: hash((0..255).flat_map(|y| {
            (0..282).map(move |x| u8::from(body.rgb(x, y).into_iter().any(|c| c < 188)))
        })),
    })
}

fn batch_fingerprint(pixels: Pixels<'_>) -> Option<BoardFingerprint> {
    let mut bits = Vec::new();
    for card in 0..3 {
        let left = 95 + card * 400;
        for y in (315..566).step_by(4) {
            for x in (left..left + 300).step_by(4) {
                bits.push(u8::from(
                    pixels.absolute(x, y)?.into_iter().all(|c| c < 185),
                ));
            }
        }
    }
    if bits.iter().filter(|value| **value == 1).count() < 100 {
        return None;
    }
    Some(hash(bits))
}

fn season_fingerprint(pixels: Pixels<'_>) -> Option<BoardFingerprint> {
    let mut bits = Vec::new();
    for (x1, y1, x2, y2) in [(1054, 276, 1114, 301), (915, 340, 1240, 545)] {
        for y in (y1..y2).step_by(3) {
            for x in (x1..x2).step_by(3) {
                bits.push(u8::from(
                    pixels.absolute(x, y)?.into_iter().any(|c| c >= 175),
                ));
            }
        }
    }
    // A black or entirely blank panel is an animation, not a new fingerprint.
    bits.contains(&1).then(|| hash(bits))
}

fn season_refresh(pixels: Pixels<'_>, entry: &Entry, confirm: bool) -> Option<bool> {
    let matches = |key: &str, offset: i32| {
        let model = entry.season_refresh.get(key)?;
        let [left, top, _, _] = coords::<4>(&model["rect"])?;
        for point in model["coarse"].as_array()? {
            let [dx, dy, wanted, tolerance] = coords(point)?;
            let color = pixels.absolute(left + dx, top + dy + offset)?;
            if color
                .into_iter()
                .map(i32::from)
                .zip([(wanted >> 16) & 255, (wanted >> 8) & 255, wanted & 255])
                .any(|(a, b)| (a - b).abs() > tolerance)
            {
                return Some(false);
            }
        }
        Some(true)
    };
    if !confirm {
        return matches("refreshButton", 0);
    }
    if matches("dialog", 0)? {
        return matches("dialogConfirm", 0);
    }
    if !matches("dialog", 8)? {
        return Some(false);
    }
    for (x, y) in [(760, 460), (960, 489)] {
        let [r, g, b] = pixels.absolute(x, y)?;
        if r < 200 || !(85..=155).contains(&g) || b > 75 {
            return Some(false);
        }
    }
    Some(true)
}

pub(crate) fn god_modal_from_dialog(lines: &[OcrLine]) -> bool {
    // Shared OCR boxes are relative to the larger dialog crop.
    god_modal(lines.iter().filter(|line| {
        line.rect.is_none_or(|[left, top, right, bottom]| {
            let x = f64::from(DIALOG.x) + (left + right) / 2.0;
            let y = f64::from(DIALOG.y) + (top + bottom) / 2.0;
            (f64::from(CODEX_CONFIRMATION.x)
                ..f64::from(CODEX_CONFIRMATION.x + CODEX_CONFIRMATION.w))
                .contains(&x)
                && (f64::from(CODEX_CONFIRMATION.y)
                    ..f64::from(CODEX_CONFIRMATION.y + CODEX_CONFIRMATION.h))
                    .contains(&y)
        })
    }))
}

fn god_modal<'a>(lines: impl IntoIterator<Item = &'a OcrLine>) -> bool {
    let mut text = lines
        .into_iter()
        .flat_map(|line| line.text.chars())
        .filter(|ch| ('\u{3400}'..='\u{9fff}').contains(ch))
        .collect::<String>();
    const EXPECTED: &str = "无法获得该法典的存储数据确定要获得法典吗";
    if !text.contains(EXPECTED) {
        return false;
    }
    text = text.replacen(EXPECTED, "", 1);
    for label in ["获得法典", "取消", "确认", "确定"] {
        text = text.replace(label, "");
    }
    text.is_empty()
}

fn affix_evidence(data: Value) -> Option<AffixEvidence> {
    let visible = data["visible"]
        .as_object()?
        .values()
        .map(|row| {
            let family = AffixFamily::parse(row["family"].as_str()?)?;
            let tier = u8::try_from(row["tier"].as_u64()?).ok()?;
            Some(VisibleAffix { family, tier })
        })
        .collect::<Option<_>>()?;
    Some(AffixEvidence {
        visible,
        unread_rows: usize::try_from(data["unreadRows"].as_u64()?).ok()?,
        unread_full_rows: usize::try_from(data["unreadFullRows"].as_u64()?).ok()?,
        unread_tiers: data["unreadTiers"]
            .as_array()?
            .iter()
            .filter_map(|family| AffixFamily::parse(family.as_str()?))
            .collect(),
        bottom_clear: data["bottomClear"].as_bool()?,
    })
}

fn contiguous(active: impl IntoIterator<Item = usize>) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    for y in active {
        if let Some((_, end)) = runs.last_mut()
            && *end == y
        {
            *end = y + 1;
        } else {
            runs.push((y, y + 1));
        }
    }
    runs
}

fn season_affixes(
    pixels: Pixels<'_>,
    entry: &Entry,
    ocr: Option<&dyn OcrProvider>,
) -> Option<AffixEvidence> {
    let crop = pixels.crop(rect(900, 345, 345, 201))?;
    let mask = |x, y| orange_tag(crop, x, y);
    let mut evidence = AffixEvidence::default();
    let mut regions = Vec::new();
    let bands = contiguous((0..201).filter(|y| (13..17).any(|x| mask(x, *y))));
    for (top, bottom) in bands {
        let height = bottom - top;
        if height < 4 || (top..bottom).any(|y| (0..13).any(|x| mask(x, y))) {
            continue;
        }
        let long_bracket = (13..17)
            .map(|x| (top..bottom).filter(|y| mask(x, *y)).count())
            .max()?;
        if long_bracket < height - 2 {
            continue;
        }
        regions.push((top, bottom));
        let complete = (16..=17).contains(&height)
            && (top..bottom)
                .filter(|y| (66..71).any(|x| mask(x, *y)))
                .count()
                >= 13;
        if !complete {
            evidence.unread_rows += 1;
            evidence.unread_full_rows += usize::from(top < 201 - 17);
            continue;
        }
        if let Some(provider) = ocr {
            if top == 0 || bottom >= 201 {
                evidence.unread_rows += 1;
                evidence.unread_full_rows += usize::from(top < 201 - 17);
                continue;
            }
            let digit_ink = (top..bottom).any(|y| (54..66).any(|x| mask(x, y)));
            entry_ocr::read_affix(
                &mut evidence,
                pixels,
                entry,
                provider,
                rect(919, 344 + top as i32, 47, height as i32 + 2),
                digit_ink,
            );
            continue;
        }
        let family = Glyph::from_mask(35, height, |x, y| mask(x + 19, y + top));
        let tier = Glyph::from_mask(12, height, |x, y| mask(x + 54, y + top));
        let models = &entry.codex_affixes["models"]["season"];
        let family = best_match(&family, &models["families"], "family", 0.76)
            .and_then(Value::as_str)
            .and_then(AffixFamily::parse);
        let tier = best_match(&tier, &models["tiers"], "tier", 0.88)
            .and_then(Value::as_u64)
            .and_then(|tier| u8::try_from(tier).ok());
        if let Some(family) = family
            && let Some(tier) = tier.filter(|tier| (1..=family.max_tier()).contains(tier))
        {
            let visible = VisibleAffix { family, tier };
            if !evidence.visible.contains(&visible) {
                evidence.visible.push(visible);
            }
        } else {
            evidence.unread_rows += 1;
            evidence.unread_full_rows += 1;
            evidence.unread_tiers.extend(family);
        }
    }
    let unmatched = contiguous((0..201).filter(|y| {
        !regions.iter().any(|(lo, hi)| (*lo..*hi).contains(y)) && (0..35).any(|x| mask(x, *y))
    }))
    .into_iter()
    .filter(|(lo, hi)| hi - lo >= 4)
    .count();
    let unread = unmatched + usize::from(ocr.is_some() && obscured_tag_column(crop));
    evidence.unread_rows += unread;
    evidence.unread_full_rows += unread;
    evidence.bottom_clear = !evidence.visible.is_empty()
        && !(198..201).any(|y| (0..345).any(|x| crop.rgb(x, y).into_iter().any(|c| c < 188)));
    Some(evidence)
}

fn best_match<'a>(
    sample: &Glyph,
    models: &'a Value,
    key: &str,
    threshold: f64,
) -> Option<&'a Value> {
    let mut scores = std::collections::BTreeMap::new();
    for row in models.as_array()? {
        let Some(template) = Glyph::from_json(&row["glyph"]) else {
            continue;
        };
        let id = &row[key];
        let score = similarity(sample, &template, 0.72, 0.26);
        let saved = scores.entry(id.to_string()).or_insert((id, 0.0_f64));
        saved.1 = saved.1.max(score);
    }
    let mut scores = scores.into_values().collect::<Vec<_>>();
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (value, best) = scores.first()?;
    (*best >= threshold
        && scores
            .get(1)
            .is_none_or(|(_, second)| best - second >= 0.08))
    .then_some(*value)
}

fn season_pt(pixels: Pixels<'_>, entry: &Entry) -> Option<u16> {
    let area = rect_json(&entry.season_pt.first()?["rect"])?;
    let sample = Glyph::sample(pixels, area, |rgb| {
        let [r, g, b] = rgb.map(i16::from);
        g >= 90 && g > r + 20 && g > b + 20
    })?;
    let digit = |glyph: &Glyph, index| {
        let (left, right) = *glyph.columns().get(index)?;
        glyph.slice_columns(left, right)
    };
    let normalized = |glyph: &Glyph| {
        (0..14)
            .flat_map(|y| {
                (0..8).map(move |x| {
                    let yr = ((2 * y + 1) * glyph.h / 28).min(glyph.h - 1);
                    let xr = ((2 * x + 1) * glyph.w / 16).min(glyph.w - 1);
                    u128::from(glyph.bits()[yr * glyph.w + xr] == b'1')
                })
            })
            .fold(0u128, |packed, bit| (packed << 1) | bit)
    };
    let middle = digit(&sample, 1)?;
    let target = normalized(&middle);
    let mut best = [0.0_f64; 8];
    let mut vote = |digit: usize, model: &Glyph| {
        let Some(score) = best.get_mut(digit) else {
            return;
        };
        let mask = normalized(model);
        let count = target.count_ones() + mask.count_ones();
        if count != 0 {
            let binary = f64::from(2 * (target & mask).count_ones()) / f64::from(count);
            let penalty =
                (middle.w as f64 / middle.h as f64 - model.w as f64 / model.h as f64).abs() * 0.12;
            *score = score.max(binary - penalty);
        }
    };
    for row in &entry.workshop_digits {
        if let Some(value) = row["digit"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|v| (1..=7).contains(v))
            && let Some(model) = Glyph::from_json(row)
        {
            vote(value, &model);
        }
    }
    for row in entry.codex_choice["pt"].as_array()? {
        if let Some(model) =
            Glyph::from_json(&row["glyph"]).filter(|model| (4..=5).contains(&model.columns().len()))
            && let Some(value) = row["value"].as_u64()
        {
            for (index, value) in [(0, 1), (1, (value / 10 % 10) as usize)] {
                if let Some(glyph) = digit(&model, index) {
                    vote(value, &glyph);
                }
            }
        }
    }
    for row in &entry.season_pt {
        let area = rect_json(&row["rect"])?;
        let mask = row["mask"].as_str()?.as_bytes();
        let model = Glyph::from_mask(area.w as usize, area.h as usize, |x, y| {
            mask[y * area.w as usize + x] == b'1'
        });
        let value = row["value"].as_u64()? as usize;
        for (index, value) in [(0, 1), (1, value / 10 % 10)] {
            if let Some(glyph) = digit(&model, index) {
                vote(value, &glyph);
            }
        }
    }
    let mut ranked = best.into_iter().enumerate().collect::<Vec<_>>();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (value, quality) = ranked[0];
    (quality >= 0.9 && quality - ranked[1].1 >= 0.06).then(|| 100 + value as u16 * 10)
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;

    #[test]
    fn shared_dialog_ocr_checks_the_exact_codex_prompt_within_its_original_area() {
        let line = |text: &str, top: f64| OcrLine {
            text: text.into(),
            rect: Some([210.0, top, 520.0, top + 20.0]),
        };
        let title = line("无法获得该法典的存储数据", 160.0);
        let question = line("确定要获得法典吗？", 187.0);
        let unrelated = line("商品说明", 430.0);
        assert!(god_modal_from_dialog(&[
            title.clone(),
            question.clone(),
            line("取消", 330.0),
            unrelated,
        ]));
        assert!(!god_modal_from_dialog(&[
            title.clone(),
            line("确定要获得法典吗？", 430.0),
        ]));
        assert!(!god_modal_from_dialog(&[
            title,
            question,
            line("消耗水晶", 220.0),
        ]));
    }
}
