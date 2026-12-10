//! Fixed-pixel and glyph evidence for memory and mask choices. M1 markers stay unchanged.
use crate::{
    Color, ColorOrder, ColorPoint, Config, Glyph, MaskPoint, Pixels, Recognition, Recognizer, Rect,
    RgbaFrame, Search, item_ocr::ItemReader,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::BTreeMap;
use sugar_assets::{Asset, Assets};
use sugar_core::{
    GoalActor, GoalName, LogicalPoint, PageId,
    power_handlers::{
        CounterShape, MarkFamily, MaskActorButton, MaskCounter, MaskMarkReceipt, MaskStage,
        MemoryCandidate, MemoryCounter, PowerEvidence,
    },
};

type Patterns = Vec<Vec<ColorPoint>>;

#[derive(Debug)]
struct NameGlyph {
    name: GoalName,
    locale: String,
    glyph: Glyph,
}

#[derive(Debug)]
struct Effect {
    name: GoalName,
    locale: String,
    family: String,
    bytes: Vec<u8>,
    count: usize,
}

#[derive(Debug)]
struct Receipt {
    name: GoalName,
    slot: usize,
    y: i32,
    bytes: Vec<u8>,
}

#[derive(Debug)]
pub struct PowerDetector {
    memory: Vec<NameGlyph>,
    memory_ready: Vec<MaskPoint>,
    memory_zero: [Vec<MaskPoint>; 2],
    mask_groups: BTreeMap<String, Patterns>,
    actor_rectangles: [[i32; 4]; 3],
    actor_points: Vec<ColorPoint>,
    mask_high: f64,
    effects: Vec<Effect>,
    receipts: Vec<Receipt>,
}

impl PowerDetector {
    pub fn compile(assets: &Assets) -> Result<Self> {
        let entry = assets.entry();
        let pattern = |name: &str| -> Result<Vec<MaskPoint>> {
            entry
                .patterns
                .get(name)
                .with_context(|| format!("power pattern {name}"))?
                .iter()
                .map(|row| {
                    let values: Vec<i32> = serde_json::from_value(row.clone())?;
                    match values.as_slice() {
                        [x, y, on] => Ok(MaskPoint {
                            x: *x,
                            y: *y,
                            on: *on != 0,
                            cut: None,
                        }),
                        [x, y, on, cut] => Ok(MaskPoint {
                            x: *x,
                            y: *y,
                            on: *on != 0,
                            cut: Some(u8::try_from(*cut)?),
                        }),
                        _ => anyhow::bail!("invalid power pattern {name}"),
                    }
                })
                .collect()
        };
        let memory = match assets.entries.get("object_data.json") {
            Some(Asset::Objects(rows)) => rows
                .memories
                .iter()
                .filter_map(|row| {
                    Some(NameGlyph {
                        name: GoalName::from(row["name"].as_str()?),
                        locale: row["locale"].as_str().unwrap_or("zh-CN").to_owned(),
                        glyph: Glyph::from_json(&row["glyph"])?,
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        let effects = match assets.entries.get("mask_effects.json") {
            Some(Asset::MaskEffects(rows)) => rows
                .iter()
                .map(|row| {
                    Ok(Effect {
                        name: GoalName::from(row.name.as_str()),
                        locale: row.locale.clone(),
                        family: row.family.clone(),
                        bytes: from_hex(&row.bits)?,
                        count: row.count,
                    })
                })
                .collect::<Result<_>>()?,
            _ => Vec::new(),
        };
        let bank = &assets.private().mask_flow;
        let order = match bank.get("colorOrder").and_then(Value::as_str) {
            Some("BGR") => ColorOrder::Bgr,
            Some("RGB") => ColorOrder::Rgb,
            _ => anyhow::bail!("unknown mask color order"),
        };
        let color_points = |row: &Value, field: &str| -> Result<Vec<ColorPoint>> {
            row.as_array()
                .context("mask color rows")?
                .iter()
                .map(|point| {
                    let [x, y]: [i32; 2] = serde_json::from_value(point[field].clone())?;
                    let color =
                        Color::parse(point["rawColor"].as_str().context("mask color")?, order)?;
                    Ok(ColorPoint { x, y, color })
                })
                .collect()
        };
        let mask_groups = bank
            .get("groups")
            .and_then(Value::as_object)
            .context("mask groups")?
            .iter()
            .map(|(key, rows)| {
                let group = rows
                    .as_array()
                    .context("mask variants")?
                    .iter()
                    .map(|row| color_points(row, "rawXY"))
                    .collect::<Result<_>>()?;
                Ok((key.clone(), group))
            })
            .collect::<Result<_>>()?;
        let actor = bank.get("actorButton").context("mask actor buttons")?;
        let actor_rectangles = serde_json::from_value(actor["rectangles"].clone())?;
        let actor_points = color_points(&actor["points"], "rawOffset")?;
        ensure!(!actor_points.is_empty(), "missing mask actor colors");
        let data: Value = serde_json::from_str(include_str!(concat!(
            env!("OUT_DIR"),
            "/power_receipts.json"
        )))?;
        let receipts = data["templates"]
            .as_array()
            .context("missing pinned mask receipt data")?
            .iter()
            .map(|row| {
                let (name, slot, y, _original, text): (String, usize, i32, String, String) =
                    serde_json::from_value(row.clone())?;
                let bytes = from_hex(&text)?;
                ensure!(
                    slot < 2 && (370..570).contains(&y),
                    "invalid receipt template position"
                );
                Ok(Receipt {
                    name: name.into(),
                    slot,
                    y,
                    bytes,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            memory,
            memory_ready: pattern("memoryCardReady")?,
            memory_zero: [
                pattern("memoryRefreshZero")?,
                pattern("memoryRefreshZeroCloud")?,
            ],
            mask_groups,
            actor_rectangles,
            actor_points,
            mask_high: assets.scenes().source_precision.high_base,
            effects,
            receipts,
        })
    }

    pub fn read(
        &self,
        reader: &Recognizer<'_>,
        image: &RgbaFrame,
        observation: &Recognition,
        config: &Config,
        actor: Option<GoalActor>,
    ) -> PowerEvidence {
        self.read_with_items(reader, image, observation, config, actor, None)
    }

    pub(crate) fn read_with_items(
        &self,
        reader: &Recognizer<'_>,
        image: &RgbaFrame,
        observation: &Recognition,
        config: &Config,
        actor: Option<GoalActor>,
        items: Option<ItemReader<'_>>,
    ) -> PowerEvidence {
        let mut evidence = PowerEvidence::default();
        let Some(page) = PageId::from_raw(observation.frame.page_id) else {
            return evidence;
        };
        if !observation.frame.known
            || observation.frame.incomplete
            || observation
                .frame
                .markers
                .get("networkRetry")
                .and_then(Value::as_bool)
                == Some(true)
        {
            return evidence;
        }
        let pixels = reader.rule_pixels(image, observation);
        let locale = config.locale.as_deref().unwrap_or("zh-CN");
        let mut eval = reader.rule_eval(pixels, config);
        if matches!(
            page,
            PageId::MaskOffer | PageId::MemoryOffer | PageId::MemoryReplacement
        ) {
            evidence.confirmation_ready = standard_confirm(pixels);
            (evidence.selected_center, evidence.selection_readable) = selected_card(pixels, page);
        }
        match page {
            PageId::MemoryOffer | PageId::MemoryReplacement => {
                let top = if page == PageId::MemoryOffer {
                    163
                } else {
                    195
                };
                evidence.cards_ready = Some((0..3).all(|slot| {
                    (-3..=3).any(|dy| {
                        (-3..=3).any(|dx| {
                            pixels.mask(
                                &self.memory_ready,
                                220,
                                210 + 322 * slot + dx,
                                top + dy,
                                false,
                            )
                        })
                    })
                }));
                for (index, candidate) in evidence.candidates.iter_mut().enumerate() {
                    let offset = 322 * index as i32;
                    let y = if page == PageId::MemoryOffer {
                        160
                    } else {
                        192
                    };
                    let x = if page == PageId::MemoryOffer {
                        508
                    } else {
                        476
                    };
                    let area = Rect {
                        x: 248 + offset,
                        y,
                        w: 185,
                        h: 29,
                    };
                    candidate.title = if let Some(items) = items {
                        (evidence.cards_ready == Some(true))
                            .then(|| items.memory(pixels, area))
                            .flatten()
                    } else {
                        self.memory_title(pixels, area, locale)
                    };
                    candidate.recommended = eval
                        .probe("判据_变更记忆卡牌推荐", &[x, 209 + offset])
                        .map(|value| value == 1);
                    if page == PageId::MemoryOffer {
                        *candidate =
                            self.memory_offer(reader, pixels, config, candidate.clone(), offset);
                        if let Some(items) = items {
                            candidate.refresh_remaining = (evidence.cards_ready == Some(true))
                                .then(|| items.memory_refresh(pixels, index as u8))
                                .flatten();
                            candidate.refresh_exhausted = candidate.refresh_available
                                == Some(false)
                                && candidate.refresh_remaining == Some(0);
                        }
                    }
                }
            }
            PageId::Workshop => {
                if let Some(items) = items {
                    evidence.workshop_title = items.memory(
                        pixels,
                        Rect {
                            x: 552,
                            y: 204,
                            w: 201,
                            h: 32,
                        },
                    );
                }
                evidence.workshop_process =
                    eval.probe("判据_记忆加工余裕", &[]).map(|value| value == 1);
                evidence.workshop_change =
                    eval.probe("判据_记忆变更余裕", &[]).map(|value| value == 1);
            }
            PageId::MemoryUpgrade => {
                if let Some(items) = items {
                    evidence.upgrade_titles = [326, 801].map(|x| {
                        items.memory(
                            pixels,
                            Rect {
                                x,
                                y: 181,
                                w: 205,
                                h: 37,
                            },
                        )
                    });
                }
            }
            PageId::MaskOffer => {
                let count = mask_body_refresh_count(pixels);
                // A failed match on the refresh icon alone does not prove that the count is zero.
                evidence.mask.refresh_available = count
                    .map(|count| count > 0)
                    .or_else(|| self.group(pixels, "maskRefresh").filter(|&enabled| enabled));
                evidence.mask.refresh_counter = count
                    .map(MaskCounter::Count)
                    .or_else(|| mask_counter(pixels, false));
                if let Some(items) = items {
                    let centers = mask_card_centers(pixels).unwrap_or_default();
                    if centers == MASK_TWO {
                        // Two visible cards can omit any party member. Read both, without
                        // treating their screen order as proof of the configured actor.
                        evidence.mask.two_card_bodies = Some(MASK_TWO.map(|center| {
                            (
                                center as u16,
                                items.mask_body(pixels, mask_body_area(center)),
                            )
                        }));
                    } else if let Some(actor) = actor
                        && centers == MASK_THREE
                    {
                        evidence.mask.body_name =
                            items.mask_body(pixels, mask_body_area(centers[actor_index(actor)]));
                    }
                } else if let Some(actor) = actor {
                    evidence.mask.body_name =
                        self.mask_body(reader, pixels, config, actor_index(actor), locale);
                }
            }
            PageId::MaskEngraving => {
                evidence.mask.escape_menu_collapsed = eval
                    .probe("判据_右上沉三标颜色", &[])
                    .map(|value| value == 1);
                evidence.mask.stage = self.mask_stage(pixels);
                match evidence.mask.stage {
                    Some(MaskStage::Actor) => {
                        if let Some(actor) = actor {
                            evidence.mask.actor_button =
                                self.actor_button(pixels, actor_index(actor));
                        }
                    }
                    Some(MaskStage::Offer) => {
                        evidence.mask.selected_actor = selected_actor(pixels);
                        evidence.mask.slots = mark_slots(pixels, false);
                        evidence.mask.refresh_available = self.group(pixels, "engravingRefresh");
                        evidence.mask.refresh_counter = mask_counter(pixels, true);
                        let family = mark_symbol(pixels, 693, 391, None).flatten();
                        evidence.mask.mark_family = family;
                        evidence.mask.mark_name = if let Some(items) = items {
                            family.and_then(|family| {
                                items.mask_mark(
                                    pixels,
                                    Rect {
                                        x: 752,
                                        y: 344,
                                        w: 400,
                                        h: 92,
                                    },
                                    Some(family),
                                    false,
                                )
                            })
                        } else {
                            self.mask_mark(reader, pixels, config, family, locale)
                        };
                        if let Some(name) = &evidence.mask.mark_name
                            && locale == "zh-CN"
                        {
                            evidence.mask.mark_receipt_supported = if items.is_some() {
                                [true; 2]
                            } else {
                                [0, 1].map(|slot| {
                                    self.receipts.iter().any(|receipt| {
                                        receipt.slot == slot && &receipt.name == name
                                    })
                                })
                            };
                        }
                    }
                    _ => {}
                }
            }
            PageId::Notice if locale == "zh-CN" => {
                let slots = mark_slots(pixels, true);
                if let Some(items) = items
                    && slots.is_none_or(|slots| slots == [None, None])
                {
                    evidence.mask.body_receipt_name = items.mask_body_receipt(pixels);
                }
                if let Some(slots) = slots {
                    evidence.mask.mark_receipts = if let Some(items) = items {
                        latest_mask_receipt(slots, |family| {
                            items.mask_mark(
                                pixels,
                                Rect {
                                    x: 514,
                                    y: 365,
                                    w: 284,
                                    h: 209,
                                },
                                Some(family),
                                true,
                            )
                        })
                    } else {
                        [0, 1].map(|slot| {
                            self.receipt_name(pixels, slot)
                                .map(|known_name| MaskMarkReceipt { known_name, slots })
                        })
                    };
                }
            }
            _ => {}
        }
        evidence
    }

    fn memory_offer(
        &self,
        reader: &Recognizer<'_>,
        pixels: Pixels<'_>,
        config: &Config,
        mut candidate: MemoryCandidate,
        offset: i32,
    ) -> MemoryCandidate {
        candidate.effect = model(
            reader,
            pixels,
            config,
            "判据_记忆纹",
            [433, 484, 252 + offset, 407 + offset],
        );
        candidate.refresh_available = memory_refresh(pixels, offset);
        candidate.refresh_exhausted = candidate.refresh_available == Some(false)
            && self
                .memory_zero
                .iter()
                .any(|pattern| pixels.mask(pattern, 220, offset, 0, true));
        candidate.counter = memory_counter(pixels, offset);
        candidate
    }

    pub fn read_memory_title(&self, pixels: Pixels<'_>, locale: &str) -> Option<GoalName> {
        self.memory_title(
            pixels,
            Rect {
                x: 204,
                y: 182,
                w: 185,
                h: 29,
            },
            locale,
        )
    }

    fn memory_title(&self, pixels: Pixels<'_>, rect: Rect, locale: &str) -> Option<GoalName> {
        for gold in [false, true] {
            let glyph = Glyph::sample(pixels, rect, |[r, g, b]| {
                let min = r.min(g).min(b);
                let max = r.max(g).max(b);
                min >= 210 && max - min < 35
                    || gold && r >= 230 && g >= 200 && (55..=170).contains(&b)
            })?;
            if glyph.ink_count() < 20 {
                continue;
            }
            let mut names = self
                .memory
                .iter()
                .filter(|row| {
                    (row.locale == locale || row.locale == "zh-CN")
                        && row.glyph.w == glyph.w
                        && row.glyph.h == glyph.h
                        && row.glyph.bits() == glyph.bits()
                })
                .map(|row| &row.name);
            if let Some(first) = names.next()
                && names.all(|name| name == first)
            {
                return Some(first.clone());
            }
        }
        None
    }

    fn group(&self, pixels: Pixels<'_>, key: &str) -> Option<bool> {
        let mut unread = false;
        for group in self.mask_groups.get(key)? {
            match pixels.group(group, 0, 0, self.search()) {
                Some(true) => return Some(true),
                inexact => unread |= inexact.is_none(),
            }
        }
        (!unread).then_some(false)
    }

    fn search(&self) -> Search {
        Search {
            dx: 0.0,
            dy: 0.0,
            rate: 1.0,
            precision: self.mask_high,
        }
    }

    fn mask_stage(&self, pixels: Pixels<'_>) -> Option<MaskStage> {
        if self.group(pixels, "engravingPage") != Some(true) {
            return None;
        }
        [
            ("actorPrompt", MaskStage::Actor),
            ("replacementPrompt", MaskStage::Replacement),
            ("engravingConfirm", MaskStage::Offer),
        ]
        .into_iter()
        .find_map(|(key, stage)| (self.group(pixels, key) == Some(true)).then_some(stage))
    }

    fn actor_button(&self, pixels: Pixels<'_>, index: usize) -> Option<MaskActorButton> {
        let [left, top, right, bottom] = self.actor_rectangles[index];
        let mut unread = false;
        for y in top..=bottom {
            for x in left..=right {
                let Some(rgb) = pixels.absolute(x, y) else {
                    unread = true;
                    continue;
                };
                if self.actor_points[0].color.matches(rgb, self.mask_high)
                    && pixels.group(&self.actor_points, 719 - y, x, self.search()) == Some(true)
                {
                    let point = LogicalPoint::new((x + 20) as u16, (y + 20) as u16);
                    return point.in_bounds().then_some(MaskActorButton::Present(point));
                }
            }
        }
        (!unread).then_some(MaskActorButton::Absent)
    }

    fn mask_body(
        &self,
        reader: &Recognizer<'_>,
        pixels: Pixels<'_>,
        config: &Config,
        index: usize,
        locale: &str,
    ) -> Option<GoalName> {
        let offset = 370 * index as i32;
        if let Some(name) = self.effect_name(
            pixels,
            "body",
            Rect {
                x: 177 + offset,
                y: 409,
                w: 240,
                h: 128,
            },
            locale,
        ) {
            return Some(name);
        }
        let shape = model(
            reader,
            pixels,
            config,
            "判据_面具纹",
            [413, 462, 229 + offset, 378 + offset],
        )?;
        let (probe, accepted): (&str, &[&str]) = match shape.as_str() {
            "白模" => (
                "判据_面具白模辞",
                &["丢牌增伤", "丢安息牌", "移攻击牌", "堆墓增伤"],
            ),
            "黑模" => ("判据_面具黑模辞", &["击伤推迟"]),
            _ => return Some("无模".into()),
        };
        let word = model(
            reader,
            pixels,
            config,
            probe,
            [187, 307, 192 + offset, 405 + offset],
        )?;
        Some(if accepted.contains(&word.as_str()) {
            word
        } else {
            shape
        })
    }

    fn mask_mark(
        &self,
        reader: &Recognizer<'_>,
        pixels: Pixels<'_>,
        config: &Config,
        family: Option<MarkFamily>,
        locale: &str,
    ) -> Option<GoalName> {
        let (family_name, symbol, probe, accepted): (&str, &str, &str, &[&str]) = match family? {
            MarkFamily::Light => ("lux", "光刻", "判据_面具光刻文", &["己方增伤", "光之庇佑"]),
            MarkFamily::Dark => (
                "umbra",
                "暗刻",
                "判据_面具暗刻文",
                &["自身增伤", "被丢启动", "丟安息牌", "移面具牌"],
            ),
        };
        self.effect_name(
            pixels,
            family_name,
            Rect {
                x: 752,
                y: 344,
                w: 400,
                h: 92,
            },
            locale,
        )
        .or_else(|| {
            model(reader, pixels, config, probe, [297, 362, 760, 1139]).map(|word| {
                if accepted.contains(&word.as_str()) {
                    word
                } else {
                    symbol.into()
                }
            })
        })
    }

    fn effect_name(
        &self,
        pixels: Pixels<'_>,
        family: &str,
        rect: Rect,
        locale: &str,
    ) -> Option<GoalName> {
        let crop = pixels.crop(rect)?;
        let mut best = BTreeMap::new();
        for threshold in [170, 145] {
            let sample = pack_bits((0..rect.h).flat_map(|y| {
                (0..rect.w).map(move |x| {
                    let [r, g, b] = crop.rgb(x, y);
                    g >= threshold - 25 && r.max(g).max(b) >= threshold
                })
            }));
            let count = bits_count(&sample);
            if count < 20 {
                continue;
            }
            for effect in self
                .effects
                .iter()
                .filter(|row| row.family == family && row.locale == locale)
            {
                let score = dice_score(&sample, &effect.bytes, count, effect.count);
                let previous = best.entry(&effect.name).or_insert(0_f64);
                *previous = previous.max(score);
            }
        }
        winner(best, 0.86, 0.07, true)
    }

    fn receipt_name(&self, pixels: Pixels<'_>, slot: usize) -> Option<GoalName> {
        let mut samples = BTreeMap::new();
        let mut ranked = BTreeMap::new();
        for receipt in self.receipts.iter().filter(|receipt| receipt.slot == slot) {
            let sample = if let Some(sample) = samples.get(&receipt.y) {
                sample
            } else {
                let rect = Rect {
                    x: 520,
                    y: receipt.y,
                    w: 252,
                    h: 570 - receipt.y,
                };
                let crop = pixels.crop(rect)?;
                let sample = pack_bits((0..rect.h / 2).flat_map(|y| {
                    (0..rect.w / 2).map(move |x| {
                        [(0, 0), (0, 1), (1, 0), (1, 1)]
                            .into_iter()
                            .filter(|(dx, dy)| {
                                let [r, g, b] = crop.rgb(2 * x + dx, 2 * y + dy);
                                g >= 120 && r.max(g).max(b) >= 157
                            })
                            .count()
                            >= 2
                    })
                }));
                samples.entry(receipt.y).or_insert(sample)
            };
            let score = dice_score(
                sample,
                &receipt.bytes,
                bits_count(sample),
                bits_count(&receipt.bytes),
            );
            let best = ranked.entry(&receipt.name).or_insert(0_f64);
            *best = best.max(score);
        }
        winner(ranked, 0.93, 0.08, false)
    }
}

fn model(
    reader: &Recognizer<'_>,
    pixels: Pixels<'_>,
    config: &Config,
    name: &str,
    rect: [i32; 4],
) -> Option<GoalName> {
    let (word, score) =
        reader
            .rule_models()
            .identify(name, pixels, rect, config.locale.as_deref())?;
    (score >= 0.0).then(|| word.into())
}

fn from_hex(text: &str) -> Result<Vec<u8>> {
    let text = text.trim_start_matches("0x");
    ensure!(text.is_ascii(), "non-ASCII glyph hex");
    let mut out = Vec::with_capacity(text.len().div_ceil(2));
    let mut index = 0;
    if text.len() % 2 == 1 {
        out.push(u8::from_str_radix(&text[..1], 16)?);
        index = 1;
    }
    while index < text.len() {
        out.push(u8::from_str_radix(&text[index..index + 2], 16)?);
        index += 2;
    }
    Ok(out)
}

fn pack_bits(bits: impl IntoIterator<Item = bool>) -> Vec<u8> {
    let mut out = Vec::new();
    for (index, bit) in bits.into_iter().enumerate() {
        if index % 8 == 0 {
            out.push(0);
        }
        if bit {
            out[index / 8] |= 1 << (7 - index % 8);
        }
    }
    out
}

fn bits_count(bytes: &[u8]) -> usize {
    bytes.iter().map(|byte| byte.count_ones() as usize).sum()
}

fn dice_score(sample: &[u8], target: &[u8], sample_count: usize, target_count: usize) -> f64 {
    if sample_count + target_count == 0 {
        return 0.0;
    }
    let intersection = sample
        .iter()
        .rev()
        .zip(target.iter().rev())
        .map(|(a, b)| (a & b).count_ones())
        .sum::<u32>();
    2.0 * f64::from(intersection) / (sample_count + target_count) as f64
}

fn winner(
    scores: BTreeMap<&GoalName, f64>,
    minimum: f64,
    margin: f64,
    exact_wins: bool,
) -> Option<GoalName> {
    let mut scores = scores.into_iter().collect::<Vec<_>>();
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (name, score) = *scores.first()?;
    (score >= minimum
        && scores.get(1).is_none_or(|(_, runner)| {
            score - runner >= margin || exact_wins && score == 1.0 && *runner < 1.0
        }))
    .then(|| name.clone())
}

fn memory_refresh(pixels: Pixels<'_>, offset: i32) -> Option<bool> {
    let mut brightest = 0;
    for (x, y) in [(195, 602), (195, 583), (187, 591)] {
        let [r, g, b] = pixels.absolute(x + offset, y)?;
        let white = r.min(g).min(b);
        if white < 212 {
            return Some(false);
        }
        brightest = brightest.max(white);
    }
    Some(brightest >= 230)
}

fn memory_counter(pixels: Pixels<'_>, offset: i32) -> Option<MemoryCounter> {
    let crop = pixels.crop(Rect {
        x: 410 + offset,
        y: 582,
        w: 20,
        h: 23,
    })?;
    MemoryCounter::from_bits((0..23).flat_map(|y| {
        (0..20).map(move |x| {
            let [r, g, b] = crop.rgb(x, y);
            r.min(g).min(b) >= 205
        })
    }))
}

fn standard_confirm(pixels: Pixels<'_>) -> Option<bool> {
    let mut hits = 0;
    for (x, y) in [(1050, 650), (1248, 650), (1050, 690), (1248, 690)] {
        let [r, g, b] = pixels.absolute(x, y)?;
        hits += usize::from(r > 190 && (75..=190).contains(&g) && b < 100);
    }
    Some(hits >= 3)
}

const MASK_THREE: [i32; 3] = [292, 662, 1032];
const MASK_TWO: [i32; 2] = [477, 847];
const MASK_EDGES: (i32, i32) = (165, 569);

fn mask_body_area(center: i32) -> Rect {
    Rect {
        x: center - 115,
        y: 409,
        w: 240,
        h: 140,
    }
}

fn mask_card_centers(pixels: Pixels<'_>) -> Option<&'static [i32]> {
    let present = |center| {
        [MASK_EDGES.0, MASK_EDGES.1 - 7].into_iter().all(|top| {
            [center - 114, center + 114].into_iter().all(|x| {
                let Some(corner) = pixels.crop(Rect {
                    x: x - 2,
                    y: top,
                    w: 5,
                    h: 5,
                }) else {
                    return false;
                };
                (0..5)
                    .flat_map(|y| (0..5).map(move |x| corner.rgb(x, y)))
                    .filter(|&[r, g, b]| {
                        let min = r.min(g).min(b);
                        min >= 135 && r.max(g).max(b) - min <= 73
                    })
                    .take(4)
                    .count()
                    == 4
            })
        })
    };
    match MASK_THREE.map(present) {
        [true, true, true] => Some(&MASK_THREE),
        [false, _, false] if MASK_TWO.into_iter().all(present) => Some(&MASK_TWO),
        _ => None,
    }
}

pub(crate) fn latest_mask_receipt(
    slots: [Option<MarkFamily>; 2],
    read: impl FnOnce(MarkFamily) -> Option<GoalName>,
) -> [Option<MaskMarkReceipt>; 2] {
    let index = usize::from(slots[1].is_some());
    let mut result = [None, None];
    if let Some(family) = slots[index]
        && let Some(known_name) = read(family)
        && crate::item_ocr::mask_mark_matches_family(&known_name, family)
    {
        result[index] = Some(MaskMarkReceipt { known_name, slots });
    }
    result
}

fn selected_card(pixels: Pixels<'_>, page: PageId) -> (Option<u16>, bool) {
    let (centers, top, bottom): (&[i32], i32, i32) = match page {
        PageId::MaskOffer => (
            &[
                MASK_THREE[0],
                MASK_THREE[1],
                MASK_THREE[2],
                MASK_TWO[0],
                MASK_TWO[1],
            ],
            MASK_EDGES.0,
            MASK_EDGES.1,
        ),
        PageId::MemoryOffer => (&[318, 640, 962], 137, 562),
        _ => (&[318, 640, 962], 169, 593),
    };
    let mut complete = true;
    let mut count = 0;
    let mut selected = None;
    for center in centers {
        match card_highlight(pixels, *center, top, bottom) {
            Some(true) => {
                count += 1;
                selected = Some(*center as u16);
            }
            Some(false) => {}
            None => complete = false,
        }
    }
    if count == 1 {
        (selected, true)
    } else {
        (None, complete)
    }
}

fn card_highlight(pixels: Pixels<'_>, center: i32, top: i32, bottom: i32) -> Option<bool> {
    let mut verified = true;
    for (edge, direction) in [(top, -1), (bottom, 1)] {
        for x in [center - 70, center + 70] {
            let colors = (-1..5)
                .map(|offset| pixels.absolute(x, edge + offset * direction))
                .collect::<Option<Vec<_>>>()?;
            let border = colors[..4]
                .iter()
                .any(|&[r, g, b]| r >= 238 && g >= 215 && i16::from(r) - i16::from(b) >= 20);
            let glow = colors[2..].iter().any(|&[r, g, b]| {
                r >= 180
                    && g >= 90
                    && i16::from(r) - i16::from(g) >= 45
                    && i16::from(r) - i16::from(b) >= 100
            });
            verified &= border && glow;
        }
    }
    Some(verified)
}

fn mask_body_refresh_count(pixels: Pixels<'_>) -> Option<u8> {
    // Fixed game digits 0–3 from the CN mask reward refresh control, in screen order.
    const DIGITS: [[u16; 19]; 4] = [
        [
            0x0F00, 0x7FC0, 0x70E0, 0xE060, 0xE060, 0xE060, 0xE060, 0xE060, 0xE060, 0xE060, 0xE060,
            0xE060, 0xE060, 0xE060, 0xE060, 0x6060, 0x7FE0, 0x3FC0, 0,
        ],
        [
            0x3C00, 0x3F00, 0x3F80, 0x3F80, 0x3980, 0x3800, 0x3800, 0x3800, 0x3800, 0x3800, 0x3800,
            0x3800, 0x3800, 0x3800, 0x3800, 0x3800, 0x3800, 0x3800, 0,
        ],
        [
            0x1F80, 0x7FE0, 0x7FE0, 0x70F0, 0xE070, 0xE070, 0x7000, 0x7000, 0x7800, 0x3E00, 0x0F00,
            0x0780, 0x03C0, 0x01E0, 0x00F0, 0x00F0, 0xFFF0, 0xFFF0, 0x7FE0,
        ],
        [
            0x1FC0, 0x7FE0, 0x7FF0, 0xF070, 0xE070, 0xE070, 0xE000, 0x7000, 0x7E00, 0x3E00, 0x7C00,
            0xF000, 0xE060, 0xE070, 0xE070, 0x70F0, 0x7FE0, 0x3FC0, 0x0600,
        ],
    ];
    let ink = |[r, g, b]: [u8; 3], threshold| {
        let min = r.min(g).min(b);
        min >= threshold && r.max(g).max(b) - min < 35
    };
    // Two parts of the adjacent /3 suffix verify the counter's location. The game
    // dims the whole counter when exhausted, so its zero has a separate threshold.
    let suffix = [(372, 667), (382, 662), (383, 677)];
    if !suffix
        .into_iter()
        .all(|(x, y)| pixels.absolute(x, y).is_some_and(|rgb| ink(rgb, 125)))
    {
        return None;
    }
    let crop = pixels.crop(Rect {
        x: 351,
        y: 661,
        w: 16,
        h: 19,
    })?;
    let mut rows = [0; 19];
    for (y, row) in rows.iter_mut().enumerate() {
        for x in 0..16 {
            *row |= u16::from(ink(crop.rgb(x, y as i32), 125)) << x;
        }
    }
    let mut matched = DIGITS.iter().enumerate().filter(|(_, digit)| {
        digit
            .iter()
            .zip(rows)
            .map(|(&expected, actual)| (expected ^ actual).count_ones())
            .sum::<u32>()
            <= 18
    });
    let (count, _) = matched.next()?;
    (matched.next().is_none()
        && (count == 0
            || suffix
                .into_iter()
                .all(|(x, y)| pixels.absolute(x, y).is_some_and(|rgb| ink(rgb, 200)))))
    .then_some(count as u8)
}

fn mask_counter(pixels: Pixels<'_>, engraving: bool) -> Option<MaskCounter> {
    let rect = if engraving {
        Rect {
            x: 1155,
            y: 470,
            w: 13,
            h: 24,
        }
    } else {
        Rect {
            x: 351,
            y: 658,
            w: 17,
            h: 26,
        }
    };
    let glyph = Glyph::sample(pixels, rect, |[r, g, b]| {
        let min = r.min(g).min(b);
        min >= 210 && r.max(g).max(b) - min < 35
    })?;
    if glyph.ink_count() < 20 || !(10..=20).contains(&glyph.h) {
        return None;
    }
    CounterShape::from_bits(glyph.w, glyph.h, glyph.bits()).map(MaskCounter::Shape)
}

fn actor_index(actor: GoalActor) -> usize {
    match actor {
        GoalActor::Top => 0,
        GoalActor::Middle => 1,
        GoalActor::Bottom => 2,
    }
}

fn selected_actor(pixels: Pixels<'_>) -> Option<GoalActor> {
    let mut selected = None;
    for (index, center) in [297, 400, 503].into_iter().enumerate() {
        let mut hits = 0;
        for (x, dy) in [(145, -20), (150, -10), (150, 10), (145, 20)] {
            let [r, g, b] = pixels.absolute(x, center + dy)?;
            hits += usize::from(
                r >= 55
                    && g >= 35
                    && i16::from(r) - i16::from(g) >= 15
                    && i16::from(g) - i16::from(b) >= 8,
            );
        }
        if hits == 4 {
            if selected.is_some() {
                return None;
            }
            selected = Some([GoalActor::Top, GoalActor::Middle, GoalActor::Bottom][index]);
        }
    }
    selected
}

fn mark_symbol(
    pixels: Pixels<'_>,
    x: i32,
    y: i32,
    alternate: Option<(i32, i32)>,
) -> Option<Option<MarkFamily>> {
    let colors = [(-13, -3), (-10, 0), (10, 0), (0, -10), (0, 10), (10, 5)]
        .map(|(dx, dy)| pixels.absolute(x + dx, y + dy));
    let colors = colors.into_iter().collect::<Option<Vec<_>>>()?;
    if colors
        .iter()
        .filter(|&&[r, g, b]| {
            i16::from(b) - i16::from(r) >= 20 && i16::from(b) - i16::from(g) >= 35
        })
        .count()
        >= 3
    {
        return Some(Some(MarkFamily::Dark));
    }
    if colors
        .iter()
        .filter(|&&[r, g, b]| r >= g && i16::from(g) - i16::from(b) >= 24)
        .count()
        >= 3
    {
        return Some(Some(MarkFamily::Light));
    }
    let neutral = |[r, g, b]: [u8; 3], ceiling, spread| {
        let max = r.max(g).max(b);
        max <= ceiling && max - r.min(g).min(b) <= spread
    };
    if colors.iter().filter(|&&rgb| neutral(rgb, 115, 12)).count() >= 5 {
        return Some(None);
    }
    if let Some((x, y)) = alternate
        && colors.iter().all(|&rgb| neutral(rgb, 130, 42))
        && mark_symbol(pixels, x, y, None) == Some(None)
    {
        return Some(None);
    }
    None
}

pub(crate) fn mark_slots(pixels: Pixels<'_>, receipt: bool) -> Option<[Option<MarkFamily>; 2]> {
    if receipt {
        let title = [
            (595, 72, true),
            (595, 85, true),
            (619, 79, true),
            (629, 72, true),
            (645, 74, true),
            (657, 78, true),
            (676, 72, true),
            (693, 87, true),
            (607, 98, false),
            (635, 66, false),
            (664, 98, false),
        ];
        if !title.into_iter().all(|(x, y, on)| {
            pixels
                .absolute(x, y)
                .is_some_and(|[r, g, b]| (r.max(g).max(b) >= 220) == on)
        }) {
            return None;
        }
        let line = |y| {
            let mark = mark_symbol(pixels, 538, y, None)?;
            if mark != Some(MarkFamily::Light) {
                return Some(mark);
            }
            let colors = [-10, 0, 10]
                .map(|dy| pixels.absolute(538, y + dy))
                .into_iter()
                .collect::<Option<Vec<_>>>()?;
            if colors
                .iter()
                .filter(|&&[r, g, _]| r >= 210 && g >= 190)
                .count()
                >= 2
            {
                return Some(mark);
            }
            colors
                .iter()
                .all(|&[r, g, b]| r.max(g).max(b) <= 150)
                .then_some(None)
        };
        return Some([line(257)?, line(300)?]);
    }
    Some([
        mark_symbol(pixels, 510, 342, Some((210, 297)))?,
        mark_symbol(pixels, 510, 438, Some((210, 334)))?,
    ])
}

#[cfg(test)]
mod mask_layout_tests {
    use super::*;
    use crate::{FRAME_BYTES, Rotation};

    #[test]
    #[ignore = "requires the CN screenshots in the adjacent read-only AScript repository"]
    fn mask_reward_counts_are_read_even_when_the_refresh_icon_is_obscured() {
        use crate::{Session, StubOcr};
        use std::path::Path;

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let assets =
            Assets::load_pinned(root.join(".baseline/ascript/res/runtime-data.zip")).unwrap();
        let read = Recognizer::new(&assets, None).unwrap();
        let vision = PowerDetector::compile(&assets).unwrap();
        let config = Config {
            locale: Some("zh-CN".into()),
            season: Some(3),
            farming_mode: true,
            ..Config::default()
        };
        let sources = root.join("../asscript/assets/素材库/原图");
        let cn = "国服/简体/赛季/回荡在银河中的歌声/面具本体";
        for (filename, expected) in [
            (format!("{cn}/面具候选_de9a9294f4acc759.png"), 0),
            ("面具/S3/面具本体/面具本体_13_0b3fca55924e.png".into(), 1),
            (format!("{cn}/面具候选_2deb577380ba2bdc.png"), 2),
            (format!("{cn}/面具候选_22bf1649c08877c1.png"), 3),
        ] {
            let mut image = image::open(sources.join(filename)).unwrap().into_rgba8();
            for y in 655..=681 {
                for x in 172..=207 {
                    image.put_pixel(x, y, image::Rgba([42, 42, 42, 255]));
                }
            }
            let frame = RgbaFrame::new(image.into_raw()).unwrap();
            assert_eq!(
                vision.group(frame.view(Rotation::Normal, None), "maskRefresh"),
                Some(false)
            );
            let page = read.read(
                &frame,
                &mut Session::default(),
                &config,
                &StubOcr::default(),
            );
            assert_eq!(page.frame.page_id, PageId::MaskOffer.raw());
            let evidence = vision.read(&read, &frame, &page, &config, Some(GoalActor::Top));
            assert_eq!(
                evidence.mask.refresh_counter,
                Some(MaskCounter::Count(expected))
            );
            assert_eq!(evidence.mask.refresh_available, Some(expected > 0));
        }
    }

    #[test]
    #[ignore = "requires the local OCR catalog with mask families"]
    fn latest_mask_receipt_binds_only_to_the_visible_slot_and_family() {
        use MarkFamily::{Dark, Light};
        let slots = [Some(Light), Some(Dark)];
        let [old, latest] = latest_mask_receipt(slots, |family| {
            assert_eq!(family, Dark);
            Some("暗三启动".into())
        });
        assert!(old.is_none());
        assert_eq!(latest.unwrap().known_name.as_str(), "暗三启动");
        assert_eq!(
            latest_mask_receipt(slots, |_| Some("光之庇佑".into())),
            [None, None]
        );
        let [first, second] = latest_mask_receipt([Some(Light), None], |_| Some("光之庇佑".into()));
        assert_eq!(first.unwrap().known_name.as_str(), "光之庇佑");
        assert!(second.is_none());
    }

    #[test]
    fn mask_crop_follows_both_visible_layouts_and_respects_exclusion() {
        for centers in [&MASK_THREE[..], &MASK_TWO[..]] {
            let mut rgba = vec![0; FRAME_BYTES];
            for &x in centers {
                for corner in [x - 114, x + 114] {
                    for top in [MASK_EDGES.0, MASK_EDGES.1 - 7] {
                        for y in top..top + 5 {
                            for x in corner - 2..corner + 3 {
                                let index = ((y * 1280 + x) * 4) as usize;
                                rgba[index..index + 4].fill(230);
                            }
                        }
                    }
                }
            }
            let frame = RgbaFrame::new(rgba).unwrap();
            assert_eq!(
                mask_card_centers(frame.view(Rotation::Normal, None)),
                Some(centers)
            );
            assert_eq!(mask_body_area(centers[0]).h, 140);
            let blocked = Rect {
                x: centers[0] - 120,
                y: MASK_EDGES.0 - 2,
                w: 18,
                h: 11,
            };
            assert!(mask_card_centers(frame.view(Rotation::Normal, Some(blocked))).is_none());
        }
    }
}
