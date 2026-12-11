use image::{
    RgbImage,
    imageops::{FilterType, crop_imm, resize},
};
use sugar_vision::{Crop, OcrLine, OcrResult, OcrSite};

pub(crate) const MIN_CONFIDENCE: f32 = 0.85;
const DB_PIXEL_THRESHOLD: f32 = 0.3;
const DB_BOX_THRESHOLD: f32 = 0.6;
const DB_UNCLIP: f64 = 1.5;
const MAX_DETECTOR_SIDE: u32 = 960;
const MAX_LINE_SIDE: u32 = 2048;
const MAX_BOXES: usize = 64;

pub(crate) fn site_image(site: OcrSite, crop: Crop<'_>) -> RgbImage {
    let mut image = RgbImage::from_fn(crop.width() as u32, crop.height() as u32, |x, y| {
        image::Rgb(crop.rgb(x as i32, y as i32))
    });
    if matches!(site, OcrSite::GearMarkEffect | OcrSite::GearMarkEffectRaw) {
        // The rune is beside the first line. Wrapped letters can start underneath it.
        for x in 0..22.min(image.width()) {
            let background = *image.get_pixel(x, 0);
            for y in 0..25.min(image.height()) {
                image.put_pixel(x, y, background);
            }
        }
    }
    if site == OcrSite::Difficulty {
        for image::Rgb(rgb) in image.pixels_mut() {
            let low = rgb.iter().copied().min().unwrap_or(0);
            let high = rgb.iter().copied().max().unwrap_or(0);
            *rgb = [if low < 173 && high - low > 24 { 0 } else { 255 }; 3];
        }
    }
    let (width, height) = match site {
        OcrSite::MaskEngravingReceipt | OcrSite::GearMarkEffectRaw => return image,
        OcrSite::CrystalDialog | OcrSite::CodexConfirmation if image.width() >= 400 => {
            return image;
        }
        OcrSite::MemoryRefreshCount | OcrSite::ShopCredits => (280, 160),
        _ => (image.width() * 2, image.height() * 2),
    };
    resize(&image, width, height, FilterType::CatmullRom)
}

pub(crate) struct ImageTensor {
    pub shape: [usize; 4],
    pub data: Vec<f32>,
}

impl ImageTensor {
    fn empty(width: u32, height: u32) -> Self {
        let (width, height) = (width as usize, height as usize);
        Self {
            shape: [1, 3, height, width],
            data: vec![0.0; width * height * 3],
        }
    }

    fn fill(&mut self, image: &RgbImage, mean: [f32; 3], std: [f32; 3]) {
        let [_, _, height, width] = self.shape;
        let area = width * height;
        for (x, y, pixel) in image.enumerate_pixels() {
            let i = y as usize * width + x as usize;
            for (channel, &intensity) in pixel.0.iter().rev().enumerate() {
                self.data[channel * area + i] =
                    (f32::from(intensity) / 255.0 - mean[channel]) / std[channel];
            }
        }
    }
}

pub(crate) fn detector_tensor(
    image: &RgbImage,
    fixed_width: Option<u32>,
    fixed_height: Option<u32>,
) -> ImageTensor {
    let scale =
        (f64::from(MAX_DETECTOR_SIDE) / f64::from(image.width().max(image.height()))).min(1.0);
    let aligned = |n| ((f64::from(n) * scale / 32.0).round() as u32).max(1) * 32;
    let width = fixed_width.unwrap_or_else(|| aligned(image.width()));
    let height = fixed_height.unwrap_or_else(|| aligned(image.height()));
    let fitted = resize(image, width, height, FilterType::Triangle);
    let mut tensor = ImageTensor::empty(width, height);
    // Paddle's detector receives OpenCV channel order.
    tensor.fill(&fitted, [0.485, 0.456, 0.406], [0.229, 0.224, 0.225]);
    tensor
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextBox {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl TextBox {
    const fn width(self) -> u32 {
        self.right - self.left
    }
    const fn height(self) -> u32 {
        self.bottom - self.top
    }

    pub fn crop_local(self, detector: &RgbImage, crop: Crop<'_>) -> [f64; 4] {
        let scale_x = f64::from(crop.width()) / f64::from(detector.width());
        let scale_y = f64::from(crop.height()) / f64::from(detector.height());
        [
            f64::from(self.left) * scale_x,
            f64::from(self.top) * scale_y,
            (f64::from(self.right) * scale_x).min(f64::from(crop.width())),
            (f64::from(self.bottom) * scale_y).min(f64::from(crop.height())),
        ]
    }
}

pub(crate) fn recognizer_tensor(
    image: &RgbImage,
    region: TextBox,
    fixed_width: Option<u32>,
    height: u32,
) -> ImageTensor {
    let cropped = crop_imm(
        image,
        region.left,
        region.top,
        region.width(),
        region.height(),
    )
    .to_image();
    let required_width = (u64::from(height) * u64::from(region.width()))
        .div_ceil(u64::from(region.height()))
        .clamp(1, u64::from(MAX_LINE_SIDE)) as u32;
    let width = fixed_width.unwrap_or_else(|| required_width.max(320));
    let line = resize(
        &cropped,
        required_width.min(width),
        height,
        FilterType::Triangle,
    );
    let mut tensor = ImageTensor::empty(width, height);
    tensor.fill(&line, [0.5; 3], [0.5; 3]);
    tensor
}

/// PP-OCR DB heatmap decoding for the game's horizontal text. Connected islands
/// are scored before expansion and mapped back to the detector source image.
pub(crate) fn detector_boxes(
    shape: &[i64],
    data: &[f32],
    source_size: (u32, u32),
) -> Option<Vec<TextBox>> {
    let (height, width) = match *shape {
        [1, 1, height, width] | [1, height, width] => {
            (usize::try_from(height).ok()?, usize::try_from(width).ok()?)
        }
        _ => return None,
    };
    if width == 0
        || height == 0
        || width > 2048
        || height > 2048
        || width.checked_mul(height)? != data.len()
        // Vectorized Sigmoid can overshoot a probability endpoint by one rounding unit.
        || data.iter().any(|p| !(-f32::EPSILON..=1.0 + f32::EPSILON).contains(p))
    {
        return None;
    }
    let (source_width, source_height) = source_size;
    let mut visited = vec![false; data.len()];
    let mut regions = Vec::new();
    let mut component = Vec::new();
    for (start, &probability) in data.iter().enumerate() {
        if visited[start] || probability <= DB_PIXEL_THRESHOLD {
            continue;
        }
        visited[start] = true;
        component.clear();
        component.push(start);
        let (mut left, mut top) = (width, height);
        let (mut right, mut bottom) = (0, 0);
        let mut inspected = 0;
        let mut confidence = 0.0_f64;
        while let Some(&offset) = component.get(inspected) {
            inspected += 1;
            confidence += f64::from(data[offset].clamp(0.0, 1.0));
            let (x, y) = (offset % width, offset / width);
            left = left.min(x);
            right = right.max(x + 1);
            top = top.min(y);
            bottom = bottom.max(y + 1);
            for yy in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for xx in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let index = yy * width + xx;
                    if !visited[index] && data[index] > DB_PIXEL_THRESHOLD {
                        visited[index] = true;
                        component.push(index);
                    }
                }
            }
        }
        let confidence = confidence / inspected as f64;
        let (w, h) = ((right - left) as f64, (bottom - top) as f64);
        if w.min(h) < 3.0 || confidence < f64::from(DB_BOX_THRESHOLD) {
            continue;
        }
        let padding = DB_UNCLIP * w * h / (2.0 * (w + h));
        let sx = f64::from(source_width) / width as f64;
        let sy = f64::from(source_height) / height as f64;
        let region = TextBox {
            left: ((left as f64 - padding) * sx).floor().max(0.0) as u32,
            top: ((top as f64 - padding) * sy).floor().max(0.0) as u32,
            right: (((right as f64 + padding) * sx).ceil() as u32).min(source_width),
            bottom: (((bottom as f64 + padding) * sy).ceil() as u32).min(source_height),
        };
        if region.width() >= 3 && region.height() >= 3 {
            regions.push((confidence, region));
        }
    }
    regions.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut boxes: Vec<_> = regions
        .into_iter()
        .take(MAX_BOXES)
        .map(|(_, region)| region)
        .collect();
    boxes.sort_unstable_by_key(|region| (region.top, region.left));
    let mut beginning = 0;
    while beginning < boxes.len() {
        let top = boxes[beginning].top;
        let end = boxes[beginning..].partition_point(|region| region.top - top < 10) + beginning;
        boxes[beginning..end].sort_unstable_by_key(|region| region.left);
        beginning = end;
    }
    Some(boxes)
}

/// Greedy CTC decoding. Blank breaks a repeated run; consecutive duplicates do
/// not contribute a second character or a second confidence observation.
pub(crate) fn decode_ctc(shape: &[i64], data: &[f32], symbols: &[String]) -> Option<(String, f32)> {
    let [1, steps, classes] = *shape else {
        return None;
    };
    let (steps, classes) = (usize::try_from(steps).ok()?, usize::try_from(classes).ok()?);
    if classes < 2
        || steps == 0
        || classes != symbols.len()
        || steps.checked_mul(classes)? != data.len()
    {
        return None;
    }
    let mut text = String::new();
    let mut previous = 0;
    let mut used = 0;
    let mut total = 0.0;
    for row in data.chunks_exact(classes) {
        let mut best = (0, f32::NEG_INFINITY);
        let mut sum = 0.0;
        let mut probabilities = true;
        for (index, &score) in row.iter().enumerate() {
            if !score.is_finite() {
                return None;
            }
            if score > best.1 {
                best = (index, score);
            }
            probabilities &= (0.0..=1.0).contains(&score);
            sum += score;
        }
        if best.0 != 0 && best.0 != previous {
            let probability = if probabilities && (sum - 1.0).abs() < 0.005 {
                best.1
            } else {
                1.0 / row.iter().map(|&score| (score - best.1).exp()).sum::<f32>()
            };
            used += 1;
            total += probability;
            text.push_str(&symbols[best.0]);
        }
        previous = best.0;
    }
    (used != 0).then(|| (text, total / used as f32))
}

pub(crate) fn site_result(site: OcrSite, lines: Vec<OcrLine>) -> Option<OcrResult> {
    match site {
        OcrSite::MemoryRefreshCount | OcrSite::ShopCredits => {
            let text: String = lines.iter().map(|line| line.text.trim()).collect();
            let number = match site {
                OcrSite::MemoryRefreshCount => count_ratio(&text),
                _ => credits(&text),
            }?;
            Some(OcrResult::Number(number))
        }
        _ => Some(OcrResult::Text(lines)),
    }
}

fn ascii_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn count_ratio(text: &str) -> Option<u32> {
    let (remaining, maximum) = text.split_once('/')?;
    let (remaining, maximum) = (remaining.trim_end(), maximum.trim_start());
    if remaining.len() > 2
        || maximum.len() > 2
        || maximum.starts_with('0')
        || !ascii_digits(remaining)
        || !ascii_digits(maximum)
    {
        return None;
    }
    let (remaining, maximum) = (remaining.parse().ok()?, maximum.parse().ok()?);
    (remaining <= maximum).then_some(remaining)
}

fn credits(text: &str) -> Option<u32> {
    if ascii_digits(text) {
        return text.parse().ok();
    }
    let mut groups = text.split(',');
    let first = groups.next()?;
    if !ascii_digits(first) || first.len() > 3 {
        return None;
    }
    groups.try_fold(first.parse::<u32>().ok()?, |value, group| {
        if group.len() != 3 || !ascii_digits(group) {
            return None;
        }
        value.checked_mul(1000)?.checked_add(group.parse().ok()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sugar_vision::{Rect, RgbaFrame, Rotation};

    #[test]
    fn receipt_keeps_original_scale_and_gear_rune_erase_preserves_the_wrapped_line() {
        let mut bytes = vec![0; sugar_vision::FRAME_BYTES];
        for y in 5..50 {
            let i = (y * 1280 + 7) * 4;
            bytes[i..i + 3].fill(255);
        }
        let frame = RgbaFrame::new(bytes).unwrap();
        let crop = frame
            .view(Rotation::Normal, None)
            .crop(Rect {
                x: 0,
                y: 0,
                w: 90,
                h: 55,
            })
            .unwrap();
        let receipt = site_image(OcrSite::MaskEngravingReceipt, crop);
        assert_eq!(receipt.dimensions(), (90, 55));
        let mark = site_image(OcrSite::GearMarkEffect, crop);
        assert_eq!(mark.get_pixel(14, 16).0, [0; 3]);
        assert!(mark.get_pixel(14, 70).0[0] >= 200);
    }

    const SITES: [(OcrSite, bool); 10] = [
        (OcrSite::CrystalDialog, false),
        (OcrSite::CodexConfirmation, false),
        (OcrSite::MaskEngravingReceipt, false),
        (OcrSite::EventTitle, false),
        (OcrSite::FreeEquipmentRefresh, false),
        (OcrSite::S5BossTitle, false),
        (OcrSite::MemoryTitle, false),
        (OcrSite::MemoryRefreshCount, true),
        (OcrSite::ShopCredits, true),
        (OcrSite::S1TabooTitle, false),
    ];

    #[test]
    fn large_confirmation_crops_keep_source_resolution() {
        let frame = RgbaFrame::new(vec![0; sugar_vision::FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        let crop = pixels
            .crop(Rect {
                x: 270,
                y: 146,
                w: 740,
                h: 480,
            })
            .unwrap();
        for site in [OcrSite::CrystalDialog, OcrSite::CodexConfirmation] {
            let prepared = site_image(site, crop);
            assert_eq!(prepared.dimensions(), (740, 480));
            assert_eq!(
                detector_tensor(&prepared, None, None).shape,
                [1, 3, 480, 736]
            );
        }
    }

    fn carried_lines(text: &[&str]) -> Vec<OcrLine> {
        text.iter()
            .map(|text| OcrLine {
                text: (*text).to_owned(),
                rect: Some([1.0, 2.0, 3.0, 4.0]),
            })
            .collect()
    }

    #[test]
    fn probes_prepare_legacy_scale_and_use_bgr_tensors() {
        let pixels = [255, 128, 0, 255].repeat(1280 * 720);
        let frame = RgbaFrame::new(pixels).unwrap();
        let crop = frame
            .view(Rotation::Normal, None)
            .crop(Rect {
                x: 5,
                y: 7,
                w: 24,
                h: 18,
            })
            .unwrap();
        for (site, numeric) in SITES {
            let prepared = site_image(site, crop);
            assert_eq!(
                prepared.dimensions(),
                if numeric {
                    (280, 160)
                } else if site == OcrSite::MaskEngravingReceipt {
                    (24, 18)
                } else {
                    (48, 36)
                }
            );
            let area = prepared.width() as usize * prepared.height() as usize;
            let tensor =
                detector_tensor(&prepared, Some(prepared.width()), Some(prepared.height()));
            assert_eq!(tensor.data[0], -0.485 / 0.229);
            assert!((tensor.data[area] - (128.0 / 255.0 - 0.456) / 0.224).abs() < 1.0e-6);
            assert_eq!(tensor.data[area * 2], (1.0 - 0.406) / 0.225);
            let box_ = TextBox {
                left: prepared.width() / 4,
                top: prepared.height() / 2,
                right: prepared.width() / 2,
                bottom: prepared.height(),
            };
            assert_eq!(box_.crop_local(&prepared, crop), [6.0, 9.0, 12.0, 18.0]);
            let rec = recognizer_tensor(&prepared, box_, Some(320), 48);
            assert_eq!(rec.shape, [1, 3, 48, 320]);
            assert_eq!(rec.data[0], -1.0);
            assert_eq!(rec.data[319], 0.0);
            assert_eq!(rec.data[2 * 48 * 320], 1.0);
            if !numeric {
                assert_eq!(
                    site_result(site, carried_lines(&[" 繁體 "])),
                    Some(OcrResult::Text(carried_lines(&[" 繁體 "])))
                );
            }
        }
    }

    #[test]
    fn heatmap_rejects_unread_shapes_and_locates_two_text_boxes() {
        let (width, height) = (40, 16);
        let mut heat = vec![0.0; width * height];
        for y in 2..8 {
            for x in 3..11 {
                heat[y * width + x] = 0.80;
            }
        }
        for y in 4..10 {
            for x in 23..34 {
                heat[y * width + x] = 0.95;
            }
        }
        for y in 11..15 {
            for x in 2..8 {
                heat[y * width + x] = 0.40;
            }
        }
        let shape = [1, 1, height as i64, width as i64];
        let boxes = detector_boxes(&shape, &heat, (80, 32)).unwrap();
        assert_eq!(
            boxes,
            [
                TextBox {
                    left: 0,
                    top: 0,
                    right: 28,
                    bottom: 22
                },
                TextBox {
                    left: 40,
                    top: 2,
                    right: 74,
                    bottom: 26
                },
            ]
        );
        heat[2 * width + 3] = 1.0 + f32::EPSILON;
        assert_eq!(detector_boxes(&shape, &heat, (80, 32)), Some(boxes));
        heat[0] = 1.01;
        assert!(detector_boxes(&shape, &heat, (80, 32)).is_none());
        assert!(detector_boxes(&[1, 2, 16, 40], &heat, (80, 32)).is_none());
        heat[0] = f32::NAN;
        assert!(detector_boxes(&shape, &heat, (80, 32)).is_none());
    }

    #[test]
    fn ctc_respects_blank_duplicates_and_pinned_confidence() {
        let symbols: Vec<String> = ["", "記", "憶"].into_iter().map(str::to_owned).collect();
        let data = [
            0.05, 0.90, 0.05, 0.04, 0.91, 0.05, 0.90, 0.05, 0.05, 0.05, 0.90, 0.05, 0.04, 0.04,
            0.92,
        ];
        let (text, confidence) = decode_ctc(&[1, 5, 3], &data, &symbols).unwrap();
        assert_eq!(text, "記記憶");
        assert!((confidence - (0.90 + 0.90 + 0.92) / 3.0).abs() < 1.0e-6);
        assert!(confidence >= MIN_CONFIDENCE);
        let (_, confidence) = decode_ctc(&[1, 1, 3], &[0.1, 0.8, 0.1], &symbols).unwrap();
        assert!(confidence < MIN_CONFIDENCE);
        let (text, confidence) = decode_ctc(&[1, 1, 3], &[0.0, -1.0, 7.0], &symbols).unwrap();
        assert_eq!(text, "憶");
        assert!(confidence > 0.99);
        assert!(decode_ctc(&[1, 1, 4], &[0.1, 0.8, 0.1], &symbols).is_none());
        assert!(decode_ctc(&[1, 1, 3], &[1.0, 0.0, 0.0], &symbols).is_none());
    }

    #[test]
    fn numeric_sites_reject_malformed_or_ambiguous_values() {
        assert_eq!(
            site_result(
                OcrSite::MemoryRefreshCount,
                carried_lines(&[" 02 / ", " 9 "])
            ),
            Some(OcrResult::Number(2))
        );
        assert_eq!(
            site_result(OcrSite::MemoryRefreshCount, carried_lines(&["0 / 8"])),
            Some(OcrResult::Number(0))
        );
        for (ratio, expected) in [("5/5", 5), ("6/6", 6)] {
            assert_eq!(
                site_result(OcrSite::MemoryRefreshCount, carried_lines(&[ratio])),
                Some(OcrResult::Number(expected))
            );
        }
        for invalid in [
            "9 / 8", "1/0", "1/001", "1/03", "1/100", "１/２", "1/2/3", "PT 1/2", "1 2/3",
        ] {
            assert_eq!(count_ratio(invalid), None, "{invalid}");
        }
        assert_eq!(
            site_result(OcrSite::ShopCredits, carried_lines(&[" 1, ", " 234 "])),
            Some(OcrResult::Number(1234))
        );
        for invalid in [
            "45PT",
            "123 456",
            "1,23",
            "1, 234",
            "1000,000",
            "10,",
            "4,294,967,296",
        ] {
            assert_eq!(credits(invalid), None, "{invalid}");
        }
    }
}
