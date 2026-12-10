pub use sugar_core::LogicalPoint;

/// Inverse of frame normalization, applied exactly once at the input boundary.
pub fn to_physical(
    point: LogicalPoint,
    rotation: impl Into<crate::Rotation>,
    source_size: [u32; 2],
) -> Option<[u16; 2]> {
    if !point.in_bounds() {
        return None;
    }
    let [x, y] = point.0;
    let (x, y) = match rotation.into() {
        crate::Rotation::Normal => (x, y),
        crate::Rotation::Reversed => (1279 - x, 719 - y),
    };
    match source_size {
        [1280, 720] => Some([x, y]),
        [720, 1280] => Some([719 - y, x]),
        _ => None,
    }
}

impl From<sugar_core::Rotation> for crate::Rotation {
    fn from(value: sugar_core::Rotation) -> Self {
        match value {
            sugar_core::Rotation::Normal => Self::Normal,
            sugar_core::Rotation::Reversed => Self::Reversed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FRAME_BYTES, RgbaFrame, Rotation};

    #[test]
    fn all_four_orientation_transforms_invert_pixel_view() {
        let point = LogicalPoint::new(123, 456);
        for (size, rotation, expected) in [
            ([1280, 720], Rotation::Normal, [123, 456]),
            ([1280, 720], Rotation::Reversed, [1156, 263]),
            ([720, 1280], Rotation::Normal, [263, 123]),
            ([720, 1280], Rotation::Reversed, [456, 1156]),
        ] {
            let actual = to_physical(point, rotation, size).unwrap();
            assert_eq!(actual, expected);
            let mut rgba = vec![0; FRAME_BYTES];
            let offset = ((u32::from(actual[1]) * size[0] + u32::from(actual[0])) * 4) as usize;
            rgba[offset..offset + 4].copy_from_slice(&[7, 21, 42, 255]);
            let frame = RgbaFrame::from_capture(rgba, size[0], size[1]).unwrap();
            assert_eq!(
                frame.view(rotation, None).absolute(123, 456),
                Some([7, 21, 42])
            );
        }
        assert!(to_physical(LogicalPoint::new(1280, 0), Rotation::Normal, [1280, 720]).is_none());
        assert!(to_physical(point, Rotation::Normal, [800, 600]).is_none());
    }
}
