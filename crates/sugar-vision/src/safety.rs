use crate::{Pixels, Rect};
use serde_json::Value;

/// Match the source's zero-mean template over the same 2×2 averages.
/// The integral images only eliminate windows rejected by the original warm-pixel gate.
pub fn gold_flash(pixels: Pixels<'_>, spec: &Value) -> Option<[i32; 2]> {
    gold_flash_read(pixels, spec, None)?.0
}

/// A verified absence is available only with fully readable relevant regions.
pub(crate) fn gold_flash_read(
    pixels: Pixels<'_>,
    spec: &Value,
    near: Option<[i32; 2]>,
) -> Option<(Option<[i32; 2]>, bool)> {
    let threshold = spec["threshold"].as_f64()?;
    let retry_below = spec["retryBelow"].as_f64().unwrap_or(threshold);
    let mut obscured = false;
    let mut sampled = false;
    let mut best = 0.0;
    let mut point = None;
    for roi in spec["rects"].as_array()? {
        let out: [i32; 4] = serde_json::from_value(roi.clone()).ok()?;
        let [x, y, w, h] = out;
        if near.is_some_and(|[nx, ny]| {
            nx < x - 32 || nx >= x + w + 32 || ny < y - 32 || ny >= y + h + 32
        }) {
            continue;
        }
        let Some(crop) = pixels.crop(Rect { x, y, w, h }) else {
            obscured = true;
            continue;
        };
        if let Some([nx, ny]) = near {
            let (left, top) = ((nx - x - 32).max(0), (ny - y - 32).max(0));
            let (right, bottom) = ((nx - x + 33).min(w), (ny - y + 33).min(h));
            if left >= right || top >= bottom {
                obscured = true;
                continue;
            }
            let first = crop.rgb(left, top);
            if !(top..bottom).any(|row| (left..right).any(|col| crop.rgb(col, row) != first)) {
                obscured = true;
                continue;
            }
        }
        sampled = true;
        let (w, h) = ((w / 2) as usize, (h / 2) as usize);
        let stride = w + 1;
        let mut light = vec![0.0; w * h];
        let mut sums = vec![0.0; stride * (h + 1)];
        let mut squares = sums.clone();
        let mut warm = sums.clone();
        for yy in 0..h {
            for xx in 0..w {
                let (mut intensity, mut gold) = (0_u32, 0_u32);
                for oy in 0..2 {
                    for ox in 0..2 {
                        let [r, g, b] = crop
                            .rgb((2 * xx + ox) as i32, (2 * yy + oy) as i32)
                            .map(u32::from);
                        intensity += r + g;
                        gold += u32::from(r >= 200 && g >= 150 && r >= b + 25);
                    }
                }
                let value = f64::from(intensity) / 8.0;
                light[yy * w + xx] = value;
                let index = (yy + 1) * stride + xx + 1;
                for (plane, sample) in [
                    (&mut sums, value),
                    (&mut squares, value * value),
                    (&mut warm, f64::from(gold) / 4.0),
                ] {
                    plane[index] = sample + plane[index - stride] + plane[index - 1]
                        - plane[index - stride - 1];
                }
            }
        }
        for pattern in spec["templates"].as_array()? {
            let rows: Vec<Vec<f64>> = serde_json::from_value(pattern.clone()).ok()?;
            let (pw, ph) = (rows.first()?.len(), rows.len());
            if pw == 0 || pw > w || ph > h || rows.iter().any(|r| r.len() != pw) {
                return None;
            }
            let count = (pw * ph) as f64;
            let average = rows.iter().flatten().sum::<f64>() / count;
            let pattern: Vec<_> = rows.iter().flatten().map(|value| value - average).collect();
            let energy = pattern.iter().map(|value| value * value).sum::<f64>();
            for cy in 0..=h - ph {
                for cx in 0..=w - pw {
                    let location = [x + (pw + 2 * cx) as i32, y + (ph + 2 * cy) as i32];
                    if near.is_some_and(|[nx, ny]| {
                        (location[0] - nx).pow(2) + (location[1] - ny).pow(2) > 32 * 32
                    }) {
                        continue;
                    }
                    let window = |integral: &[f64]| {
                        let top = cy * stride;
                        let bottom = (cy + ph) * stride;
                        integral[bottom + cx + pw] - integral[top + cx + pw] - integral[bottom + cx]
                            + integral[top + cx]
                    };
                    if window(&warm) < 0.20 * count {
                        continue;
                    }
                    let total = window(&sums);
                    let variance = (window(&squares) - total * total / count).max(1.0);
                    let mut dot = 0.0;
                    for yy in 0..ph {
                        for xx in 0..pw {
                            dot += light[(cy + yy) * w + cx + xx] * pattern[yy * pw + xx];
                        }
                    }
                    let score = dot / (variance * energy).sqrt();
                    if score > best {
                        best = score;
                        point = Some(location);
                    }
                }
            }
        }
    }
    let absent = sampled && !obscured && best < retry_below;
    Some((point.filter(|_| best >= threshold), absent))
}
