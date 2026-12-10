use crate::{Pixels, Rect};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
pub struct Glyph {
    pub w: usize,
    pub h: usize,
    mask: String,
    count: usize,
}

impl Glyph {
    pub fn from_json(value: &Value) -> Option<Self> {
        let w = value["w"].as_u64()? as usize;
        let h = value["h"].as_u64()? as usize;
        let mask = value["mask"].as_str()?;
        if mask.len() != w.checked_mul(h)? || !mask.bytes().all(|b| b == b'0' || b == b'1') {
            return None;
        }
        Some(Self {
            w,
            h,
            mask: mask.to_owned(),
            count: mask.bytes().filter(|b| *b == b'1').count(),
        })
    }

    pub fn from_mask(w: usize, h: usize, mut ink: impl FnMut(usize, usize) -> bool) -> Self {
        let mut data = Vec::with_capacity(w * h);
        let (mut left, mut top, mut right, mut bottom, mut count) = (w, h, 0, 0, 0);
        for y in 0..h {
            for x in 0..w {
                let on = ink(x, y);
                data.push(if on { b'1' } else { b'0' });
                if on {
                    left = left.min(x);
                    top = top.min(y);
                    right = right.max(x + 1);
                    bottom = bottom.max(y + 1);
                    count += 1;
                }
            }
        }
        if count == 0 {
            return Self {
                w: 0,
                h: 0,
                mask: String::new(),
                count,
            };
        }
        let mut mask = String::with_capacity((right - left) * (bottom - top));
        for y in top..bottom {
            for &b in &data[y * w + left..y * w + right] {
                mask.push(char::from(b));
            }
        }
        Self {
            w: right - left,
            h: bottom - top,
            mask,
            count,
        }
    }

    pub fn sample(pixels: Pixels<'_>, rect: Rect, ink: impl Fn([u8; 3]) -> bool) -> Option<Self> {
        let crop = pixels.crop(rect)?;
        Some(Self::from_mask(rect.w as usize, rect.h as usize, |x, y| {
            ink(crop.rgb(x as i32, y as i32))
        }))
    }

    pub(crate) fn bits(&self) -> &[u8] {
        self.mask.as_bytes()
    }

    pub fn ink_count(&self) -> usize {
        self.count
    }

    fn at(&self, x: isize, y: isize) -> bool {
        x >= 0
            && y >= 0
            && (x as usize) < self.w
            && (y as usize) < self.h
            && self.mask.as_bytes()[y as usize * self.w + x as usize] == b'1'
    }

    pub fn columns(&self) -> Vec<(usize, usize)> {
        let mut result: Vec<(usize, usize)> = Vec::new();
        for x in 0..self.w {
            if (0..self.h).any(|y| self.at(x as isize, y as isize)) {
                if let Some(last) = result.last_mut()
                    && last.1 == x
                {
                    last.1 += 1;
                } else {
                    result.push((x, x + 1));
                }
            }
        }
        result
    }

    pub fn slice_columns(&self, start: usize, end: usize) -> Option<Self> {
        if start >= end || end > self.w {
            return None;
        }
        let top = (0..self.h).find(|&y| (start..end).any(|x| self.at(x as isize, y as isize)))?;
        let bottom =
            (top..self.h).rfind(|&y| (start..end).any(|x| self.at(x as isize, y as isize)))? + 1;
        let mut mask = String::with_capacity((bottom - top) * (end - start));
        for y in top..bottom {
            mask.push_str(&self.mask[y * self.w + start..y * self.w + end]);
        }
        let count = mask.bytes().filter(|b| *b == b'1').count();
        Some(Self {
            w: end - start,
            h: bottom - top,
            mask,
            count,
        })
    }
}

/// Source glyph similarity. Any candidate displaced more than two pixels in size is rejected.
/// Horizontal shifting uses zero-padded unbounded rows, including the possible extra column.
pub fn similarity(sample: &Glyph, model: &Glyph, min_coverage: f64, max_error: f64) -> f64 {
    if sample.count < 20 || sample.w.abs_diff(model.w) > 2 || sample.h.abs_diff(model.h) > 2 {
        return 0.0;
    }
    if sample.w == model.w && sample.h == model.h && sample.mask == model.mask {
        return 1.0;
    }
    if model.count == 0 {
        return 0.0;
    }
    let limit = (model.w * model.h) as f64 * max_error;
    let mut best: f64 = 0.0;
    for dx in -1..=1 {
        for dy in -1..=1 {
            let mut errors = 0;
            let mut hits = 0;
            'rows: for y in 0..(model.h.max(sample.h + 1) as isize) {
                for x in 0..(model.w.max(sample.w + 1) as isize) {
                    let a = sample.at(x + dx, y + dy);
                    let b = model.at(x, y);
                    errors += usize::from(a != b);
                    if errors as f64 > limit {
                        break 'rows;
                    }
                    hits += usize::from(a && b);
                }
            }
            if errors as f64 <= limit && hits as f64 / model.count as f64 >= min_coverage {
                best = best.max((2 * hits) as f64 / (model.count + sample.count) as f64);
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifted_shape_and_coverage_keep_source_thresholds() {
        let target = Glyph::from_mask(9, 8, |x, y| x < 4 && (1..8).contains(&y));
        let shifted = Glyph::from_mask(9, 8, |x, y| (1..5).contains(&x) && y < 7);
        assert_eq!(similarity(&target, &shifted, 0.88, 0.06), 1.0);
        let unrelated = Glyph::from_mask(9, 8, |x, y| (x + y) % 2 == 0);
        assert_eq!(similarity(&target, &unrelated, 0.88, 0.06), 0.0);
    }
}
