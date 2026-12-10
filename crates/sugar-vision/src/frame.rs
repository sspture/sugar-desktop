use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub const WIDTH: i32 = 1280;
pub const HEIGHT: i32 = 720;
pub const FRAME_BYTES: usize = (WIDTH * HEIGHT * 4) as usize;
pub const FLOAT_EXCLUSION: Rect = Rect {
    x: 0,
    y: 264,
    w: 64,
    h: 64,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(self, x: i32, y: i32) -> bool {
        self.x <= x && x < self.x + self.w && self.y <= y && y < self.y + self.h
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    fn in_frame(self) -> bool {
        self.w > 0
            && self.h > 0
            && self.x >= 0
            && self.y >= 0
            && self.w <= WIDTH
            && self.h <= HEIGHT
            && self.x <= WIDTH - self.w
            && self.y <= HEIGHT - self.h
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rotation {
    Normal,
    Reversed,
}

impl Rotation {
    pub const fn other(self) -> Self {
        match self {
            Self::Normal => Self::Reversed,
            Self::Reversed => Self::Normal,
        }
    }

    pub const fn id(self) -> u8 {
        self as u8
    }

    pub const fn map_portrait(self, x: i32, y: i32) -> [i32; 2] {
        match self {
            Self::Normal => [y, HEIGHT - 1 - x],
            Self::Reversed => [WIDTH - 1 - y, x],
        }
    }

    pub const fn map_absolute(self, x: i32, y: i32) -> [i32; 2] {
        self.map_portrait(HEIGHT - 1 - y, x)
    }

    fn rect(self, rect: Rect) -> Rect {
        match self {
            Self::Normal => rect,
            Self::Reversed => Rect {
                x: WIDTH - rect.x - rect.w,
                y: HEIGHT - rect.y - rect.h,
                ..rect
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct RgbaFrame {
    bytes: Arc<Vec<u8>>,
    portrait: bool,
    reversed: bool,
}

impl RgbaFrame {
    pub fn new(bytes: Vec<u8>) -> anyhow::Result<Self> {
        Self::from_capture(bytes, 1280, 720)
    }

    /// Accepts tightly packed physical RGBA from either supported capture orientation.
    /// Portrait frames are projected onto the canonical plane when sampled.
    pub fn from_capture(bytes: Vec<u8>, width: u32, height: u32) -> anyhow::Result<Self> {
        anyhow::ensure!(
            matches!((width, height), (1280, 720) | (720, 1280)),
            "unsupported capture dimensions"
        );
        anyhow::ensure!(bytes.len() == FRAME_BYTES, "unexpected RGBA buffer length");
        Ok(Self {
            bytes: Arc::new(bytes),
            portrait: width == 720,
            reversed: false,
        })
    }

    /// Raw bytes from the capture. Logical transforms are reflected by the pixel view.
    pub fn bytes(&self) -> &[u8] {
        self.bytes.as_slice()
    }

    pub fn source_size(&self) -> [u32; 2] {
        if self.portrait {
            [720, 1280]
        } else {
            [1280, 720]
        }
    }

    pub fn reversed(&self) -> Self {
        Self {
            reversed: !self.reversed,
            ..self.clone()
        }
    }

    pub fn view(&self, rotation: Rotation, exclusion: Option<Rect>) -> Pixels<'_> {
        Pixels {
            rgba: self.bytes(),
            rotation,
            exclusion,
            portrait: self.portrait,
            reversed: self.reversed,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Pixels<'a> {
    rgba: &'a [u8],
    portrait: bool,
    reversed: bool,
    pub rotation: Rotation,
    pub exclusion: Option<Rect>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MaskPoint {
    pub x: i32,
    pub y: i32,
    pub on: bool,
    pub cut: Option<u8>,
}

impl<'a> Pixels<'a> {
    pub fn excluded(self, x: i32, y: i32) -> bool {
        self.exclusion.is_some_and(|rect| rect.contains(x, y))
    }

    pub fn pixel(self, x: i32, y: i32) -> Option<[u8; 3]> {
        if !(0..WIDTH).contains(&x) || !(0..HEIGHT).contains(&y) || self.excluded(x, y) {
            return None;
        }
        let (x, y) = if self.reversed {
            (WIDTH - 1 - x, HEIGHT - 1 - y)
        } else {
            (x, y)
        };
        let pos = if self.portrait {
            x * HEIGHT + (HEIGHT - 1 - y)
        } else {
            y * WIDTH + x
        };
        let offset = (pos * 4) as usize;
        self.rgba[offset..offset + 3].try_into().ok()
    }

    pub fn absolute(self, x: i32, y: i32) -> Option<[u8; 3]> {
        let [x, y] = self.rotation.map_absolute(x, y);
        self.pixel(x, y)
    }

    pub fn crop(self, rect: Rect) -> Option<Crop<'a>> {
        if !rect.in_frame()
            || self
                .exclusion
                .is_some_and(|excluded| excluded.overlaps(self.rotation.rect(rect)))
        {
            return None;
        }
        Some(Crop { pixels: self, rect })
    }

    pub fn mask(self, points: &[MaskPoint], cut: u8, dx: i32, dy: i32, strict: bool) -> bool {
        let mut misses = 0;
        let mut sampled = 0;
        let limit = if strict { 0 } else { points.len() * 3 / 100 };
        for point in points {
            let [x, y] = self.rotation.map_absolute(point.x + dx, point.y + dy);
            if self.excluded(x, y) {
                continue;
            }
            let Some(color) = self.pixel(x, y) else {
                return false;
            };
            sampled += 1;
            if (color.into_iter().min().unwrap() >= point.cut.unwrap_or(cut)) != point.on {
                misses += 1;
                if misses > limit {
                    return false;
                }
            }
        }
        sampled >= points.len().min(12).max(points.len().div_ceil(2))
            && (strict || sampled > 0 && misses <= sampled * 3 / 100)
    }

    pub fn overlay_mask(self, points: &[MaskPoint], cut: u8, strict: bool) -> Option<bool> {
        let total = points.len();
        if total == 0 {
            return Some(false);
        }
        let limit = if strict { 0 } else { total * 3 / 100 };
        let mut known = 0;
        let mut misses = 0;
        for point in points {
            if let Some(color) = self.absolute(point.x, point.y) {
                known += 1;
                if (color.into_iter().min().unwrap() >= point.cut.unwrap_or(cut)) != point.on {
                    misses += 1;
                    if misses > limit {
                        return Some(false);
                    }
                }
            }
        }
        (known == total).then_some(true)
    }
}

#[derive(Clone, Copy)]
pub struct Crop<'a> {
    pixels: Pixels<'a>,
    rect: Rect,
}

impl Crop<'_> {
    pub fn rect(self) -> Rect {
        self.rect
    }

    /// Hash only the source pixels inside this crop, in contiguous physical rows.
    pub fn content_hash(self) -> [u8; 32] {
        let pixels = self.pixels;
        let mut rect = pixels.rotation.rect(self.rect);
        if pixels.reversed {
            rect = Rotation::Reversed.rect(rect);
        }
        let (x, y, w, h, stride) = if pixels.portrait {
            (HEIGHT - rect.y - rect.h, rect.x, rect.h, rect.w, HEIGHT)
        } else {
            (rect.x, rect.y, rect.w, rect.h, WIDTH)
        };
        let mut hasher = Sha256::new();
        hasher.update([
            pixels.rotation.id(),
            u8::from(pixels.reversed),
            u8::from(pixels.portrait),
        ]);
        for row in y..y + h {
            let start = ((row * stride + x) * 4) as usize;
            hasher.update(&pixels.rgba[start..start + w as usize * 4]);
        }
        hasher.finalize().into()
    }

    pub fn width(self) -> i32 {
        self.rect.w
    }
    pub fn height(self) -> i32 {
        self.rect.h
    }
    pub fn rgb(self, x: i32, y: i32) -> [u8; 3] {
        assert!((0..self.width()).contains(&x) && (0..self.height()).contains(&y));
        self.pixels
            .absolute(self.rect.x + x, self.rect.y + y)
            .expect("validated crop")
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ColorOrder {
    Rgb,
    Bgr,
}

#[derive(Clone, Debug)]
pub struct Color(Vec<([u8; 3], [u8; 3])>);

impl Color {
    pub fn parse(raw: &str, order: ColorOrder) -> anyhow::Result<Self> {
        let decode = |part: &str| -> anyhow::Result<[u8; 3]> {
            anyhow::ensure!(
                part.len() == 6 && part.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid color {part}"
            );
            let [_, mut r, g, mut b] = u32::from_str_radix(part, 16)?.to_be_bytes();
            if matches!(order, ColorOrder::Bgr) {
                std::mem::swap(&mut r, &mut b);
            }
            Ok([r, g, b])
        };
        let limits = raw
            .split('|')
            .map(|part| {
                let (color, tolerance) = part.split_once('-').unwrap_or((part, "000000"));
                Ok((decode(color)?, decode(tolerance)?))
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Self(limits))
    }

    pub fn matches(&self, rgb: [u8; 3], precision: f64) -> bool {
        let slack = (255.0 * (1.0 - precision) + 0.5).floor().max(0.0) as u16;
        self.0.iter().any(|(center, tolerance)| {
            (0..3).all(|i| u16::from(rgb[i].abs_diff(center[i])) <= u16::from(tolerance[i]) + slack)
        })
    }
}

#[derive(Clone, Copy)]
pub struct Search {
    pub dx: f64,
    pub dy: f64,
    pub rate: f64,
    pub precision: f64,
}

#[derive(Debug)]
pub struct ColorPoint {
    pub x: i32,
    pub y: i32,
    pub color: Color,
}

impl Pixels<'_> {
    pub fn region_absolute(
        self,
        x: f64,
        y: f64,
        rx: f64,
        ry: f64,
        color: &Color,
        precision: f64,
    ) -> Option<bool> {
        let mut complete = true;
        let mut sampled = false;
        for py in (y - ry).ceil() as i32..=(y + ry).floor() as i32 {
            for px in (x - rx).ceil() as i32..=(x + rx).floor() as i32 {
                if self.excluded(px, py) {
                    continue;
                }
                sampled = true;
                if let Some(rgb) = self.pixel(px, py) {
                    if color.matches(rgb, precision) {
                        return Some(true);
                    }
                } else {
                    complete = false;
                }
            }
        }
        (sampled && complete).then_some(false)
    }

    pub fn region(self, x: i32, y: i32, search: Search, color: &Color) -> Option<bool> {
        let [x, y] = self.rotation.map_portrait(x, y);
        self.region_absolute(
            f64::from(x),
            f64::from(y),
            search.dy,
            search.dx,
            color,
            search.precision,
        )
    }

    pub fn visible(self, point: &ColorPoint, bx: i32, by: i32, dx: f64, dy: f64) -> bool {
        let [x, y] = self.rotation.map_portrait(bx + point.x, by + point.y);
        let (x, y) = (f64::from(x), f64::from(y));
        self.exclusion.is_none_or(|e| {
            !(x - dy < f64::from(e.x + e.w)
                && x + dy >= f64::from(e.x)
                && y - dx < f64::from(e.y + e.h)
                && y + dx >= f64::from(e.y))
        })
    }

    pub fn group(self, points: &[ColorPoint], bx: i32, by: i32, search: Search) -> Option<bool> {
        let visible = || {
            points
                .iter()
                .filter(|p| self.visible(p, bx, by, search.dx, search.dy))
        };
        let count = visible().count();
        if count == 0 || count < points.len().min(4).max(points.len().div_ceil(2)) {
            return None;
        }
        let needed = (count as f64 * search.rate - 1e-9).ceil() as usize;
        let (mut passed, mut unknown) = (0, 0);
        for (i, point) in visible().enumerate() {
            match self.region(bx + point.x, by + point.y, search, &point.color) {
                Some(true) => passed += 1,
                None => unknown += 1,
                Some(false) => {}
            }
            if passed >= needed {
                return Some(true);
            }
            if passed + unknown + count - i - 1 < needed {
                return Some(false);
            }
        }
        if passed + unknown >= needed {
            None
        } else {
            Some(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_crop_and_alpha() {
        let mut rgba = vec![0; FRAME_BYTES];
        let pos = ((719 * WIDTH + 1279) * 4) as usize;
        rgba[pos..pos + 4].copy_from_slice(&[17, 129, 231, 43]);
        let raw = rgba.as_ptr();
        let frame = RgbaFrame::new(rgba).unwrap();
        assert_eq!(frame.bytes().as_ptr(), raw);
        assert_eq!(Rotation::Normal.map_portrait(0, 0), [0, 719]);
        assert_eq!(Rotation::Reversed.map_portrait(0, 0), [1279, 0]);
        let crop = frame
            .view(Rotation::Reversed, Some(FLOAT_EXCLUSION))
            .crop(Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            })
            .unwrap();
        assert_eq!(crop.rgb(0, 0), [17, 129, 231]);
        assert!(
            frame
                .view(Rotation::Normal, Some(FLOAT_EXCLUSION))
                .pixel(63, 327)
                .is_none()
        );
    }

    #[test]
    fn portrait_and_reversed_views_borrow_the_capture() {
        let mut source = vec![0; FRAME_BYTES];
        source[..4].copy_from_slice(&[251, 142, 33, 255]);
        let frame = RgbaFrame::from_capture(source, 720, 1280).unwrap();
        assert_eq!(frame.source_size(), [720, 1280]);
        assert_eq!(
            frame.view(Rotation::Normal, None).pixel(0, 719),
            Some([251, 142, 33])
        );
        let alternate = frame.reversed();
        assert_eq!(frame.bytes().as_ptr(), alternate.bytes().as_ptr());
        assert_eq!(
            alternate.view(Rotation::Normal, None).pixel(1279, 0),
            Some([251, 142, 33])
        );
    }

    #[test]
    fn crop_hash_tracks_only_sampled_pixels_in_each_orientation() {
        let area = Rect {
            x: 8,
            y: 13,
            w: 4,
            h: 3,
        };
        let frames = [([1280, 720], false), ([720, 1280], true)];
        for ([width, height], portrait) in frames {
            for rotation in [Rotation::Normal, Rotation::Reversed] {
                for capture_reversed in [false, true] {
                    let capture = |bytes| {
                        let frame = RgbaFrame::from_capture(bytes, width, height).unwrap();
                        if capture_reversed {
                            frame.reversed()
                        } else {
                            frame
                        }
                    };
                    let mut bytes = vec![0; FRAME_BYTES];
                    let baseline = capture(bytes.clone());
                    let crop = baseline.view(rotation, None).crop(area).unwrap();
                    let expected = crop.content_hash();
                    bytes[0] = 35; // The logical crop never covers this physical corner.
                    let outside = capture(bytes.clone());
                    assert_eq!(
                        outside
                            .view(rotation, None)
                            .crop(area)
                            .unwrap()
                            .content_hash(),
                        expected
                    );

                    let [x, y] = rotation.map_absolute(area.x + 1, area.y + 2);
                    let (x, y) = if capture_reversed {
                        (WIDTH - 1 - x, HEIGHT - 1 - y)
                    } else {
                        (x, y)
                    };
                    let offset = if portrait {
                        x * HEIGHT + HEIGHT - 1 - y
                    } else {
                        y * WIDTH + x
                    };
                    bytes[(offset * 4) as usize] = 99;
                    let changed = capture(bytes);
                    let sample = changed.view(rotation, None).crop(area).unwrap();
                    assert_eq!(sample.rgb(1, 2), [99, 0, 0]);
                    assert_ne!(sample.content_hash(), expected);
                }
            }
        }
    }

    #[test]
    fn bgr_alt_and_boundary() {
        let color = Color::parse("0102F0-020104|112233", ColorOrder::Bgr).unwrap();
        assert!(color.matches([244, 3, 3], 1.0));
        assert!(!color.matches([245, 3, 3], 1.0));
        assert!(color.matches([245, 3, 3], 0.997));
        assert!(color.matches([51, 34, 17], 1.0));
    }
}
