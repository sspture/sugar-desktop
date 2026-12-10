use crate::{Pixels, Rect};
use serde::Serialize;
use serde_json::Value;
use sugar_assets::PrivateScenes;

#[derive(Serialize)]
pub struct OrdinaryFlashCard {
    pub id: String,
    pub selected: Option<bool>,
}

fn selected(pixels: Pixels<'_>, x: i32, y: i32) -> Option<bool> {
    let top = (y + 13).max(72);
    let bottom = (y + 113).min(631);
    let rows: Vec<_> = (top..bottom).step_by(2).collect();
    if rows.len() < 20 {
        return Some(false);
    }
    let columns = |xs: std::ops::Range<i32>| -> Option<bool> {
        let mut matched = 0;
        for x in xs {
            let mut gold = 0;
            for &y in &rows {
                let [r, g, b] = pixels.absolute(x, y)?;
                gold += usize::from(r > 175 && g > 95 && b < 200);
            }
            matched += usize::from(gold as f64 >= rows.len() as f64 * 0.65);
        }
        Some(matched >= 2)
    };
    if columns(x - 184..x - 181)? {
        return Some(true);
    }
    if !columns(x - 189..x - 184)? {
        return Some(false);
    }
    columns(x + 3..x + 9)
}

pub fn confirm(pixels: Pixels<'_>) -> Option<bool> {
    let mut hits = 0;
    for (x, y) in [(1050, 650), (1248, 650), (1050, 690), (1248, 690)] {
        let [r, g, b] = pixels.absolute(x, y)?;
        hits += u32::from(r > 190 && (75..=190).contains(&g) && b < 100);
    }
    Some(hits >= 3)
}

pub fn ordinary_cards(
    pixels: Pixels<'_>,
    assets: &PrivateScenes,
) -> Option<Vec<OrdinaryFlashCard>> {
    let mut first = None;
    let mut last = 88;
    for y in 88..633 {
        if pixels.absolute(1257, y)?.into_iter().min().unwrap() >= 220 {
            first.get_or_insert(y);
            last = y;
        }
    }
    let offset = if let Some(first) = first {
        let length = last - first + 1;
        if length < 24 {
            return None;
        }
        if first > 90 {
            f64::from((first - 88) * 550) / f64::from(length)
        } else {
            0.0
        }
    } else {
        0.0
    };
    let pin: Vec<[i32; 6]> = assets.removal_patterns["pin"]
        .as_array()?
        .iter()
        .map(|p| serde_json::from_value::<[i32; 6]>(p.clone()).ok())
        .collect::<Option<_>>()?;
    let centers = [541, 754, 965, 1177];
    // preset_card_view rejects an off-row pin before it hands its offset to the ordinary-card scan.
    for anchor in centers {
        let mut y = 78;
        while y <= 580 {
            let mut hit = None;
            for shift in [0, -1, 1, -2, 2, -3, 3] {
                let x = anchor + shift;
                let matches = pin.iter().all(|&[dx, dy, r, g, b, threshold]| {
                    pixels.absolute(x + dx, y + dy).is_some_and(|rgb| {
                        rgb.into_iter()
                            .map(i32::from)
                            .zip([r, g, b])
                            .all(|(value, goal)| (value - goal).abs() <= threshold)
                    })
                });
                if matches {
                    hit = Some(x);
                    break;
                }
            }
            if let Some(x) = hit {
                let bright = |u, v| {
                    pixels
                        .absolute(u, v)
                        .is_some_and(|rgb| rgb.into_iter().min().unwrap() >= 220)
                };
                let eligible = (y + 29..y + 48)
                    .any(|yy| (x - 116..x - 85).any(|xx| bright(xx, yy) && bright(xx, yy - 1)));
                let sample = f64::from(y) + offset - 86.0;
                let row = (sample / 302.0 + 0.5).floor();
                if eligible && (sample - row * 302.0).abs() > 75.0 {
                    return None;
                }
                y += 16;
            } else {
                y += 1;
            }
        }
    }
    let mut results = Vec::new();
    let first = ((78.0 + offset - 86.0) / 302.0).ceil().max(0.0) as i32;
    for row in first..first + 2 {
        let y = (86.0 - offset + f64::from(row * 302)).round_ties_even() as i32;
        if !(78..=340).contains(&y) {
            continue;
        }
        for (column, x) in centers.into_iter().enumerate() {
            let mut white = 0;
            if let Some(crop) = pixels.crop(Rect {
                x: x - 170,
                y: y + 10,
                w: 140,
                h: 38,
            }) {
                for yy in (0..38).step_by(2) {
                    for xx in (0..140).step_by(2) {
                        white += usize::from(crop.rgb(xx, yy).into_iter().min().unwrap() >= 195);
                    }
                }
            } else {
                for yy in (y + 10..y + 48).step_by(2) {
                    for xx in (x - 170..x - 30).step_by(2) {
                        white +=
                            usize::from(pixels.absolute(xx, yy)?.into_iter().min().unwrap() >= 195);
                    }
                }
            }
            if white >= 20 {
                results.push(OrdinaryFlashCard {
                    id: format!("ordinary:{}:{row}", column + 1),
                    selected: selected(pixels, x, y),
                });
            }
        }
    }
    Some(results)
}

pub fn ordinary_evidence(pixels: Pixels<'_>, assets: &PrivateScenes) -> Value {
    serde_json::json!({"cards":ordinary_cards(pixels,assets),"confirmReady":confirm(pixels)})
}
