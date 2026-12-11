//! Read the expanded route map using its fixed node grid and connector geometry.
use crate::season_evidence::{ROWS, STRIDE, expanded_controls, terrain};
use crate::{Pixels, Recognition, Recognizer, RgbaFrame, WIDTH};
use std::collections::BTreeSet;
use sugar_core::{
    PageId,
    route_map::{MapTile, RouteNode, RouteReward},
    route_survey::MapView,
    season_s1::Terrain,
};

impl Recognizer<'_> {
    pub fn route_node_details(&self, image: &RgbaFrame, result: &Recognition) -> bool {
        matches!(
            PageId::from_raw(result.frame.page_id),
            Some(PageId::NetworkDialog | PageId::Unknown | PageId::ExpandedMap)
        ) && route_node_details(self.rule_pixels(image, result))
    }

    pub fn route_survey_view(
        &self,
        image: &RgbaFrame,
        result: &Recognition,
        season: Option<i64>,
    ) -> Option<MapView> {
        if result.frame.incomplete
            || !matches!(
                PageId::from_raw(result.frame.page_id),
                Some(PageId::Unknown | PageId::ExpandedMap)
            )
        {
            return None;
        }
        let pixels = self.rule_pixels(image, result);
        read_route_survey(pixels, season).or_else(|| {
            read_route_survey(
                image.view(pixels.rotation.other(), pixels.exclusion),
                season,
            )
        })
    }
}

fn route_node_details(pixels: Pixels<'_>) -> bool {
    let bright = |x, y| {
        pixels
            .absolute(x, y)
            .is_some_and(|rgb| rgb.into_iter().all(|c| c >= 230))
    };
    let dark = |x, y| {
        pixels
            .absolute(x, y)
            .is_some_and(|rgb| rgb.into_iter().all(|c| c <= 40))
    };
    // The map's round info icon stays visible; the panel masks the zoom-out control.
    bright(1216, 116)
        && bright(1240, 116)
        && dark(1228, 116)
        && !expanded_controls(pixels)
        // The node details have a dashed ruler down the left edge.
        && [256, 272, 288, 304].into_iter().all(|y| {
            pixels.absolute(22, y).is_some_and(|[r, g, b]| {
                r >= 44 && r.abs_diff(g) <= 8 && r.abs_diff(b) <= 8
            }) && dark(22, y + 4)
        })
        && [(1204, 659), (1210, 665), (1216, 671)].into_iter()
            .all(|(x, y)| dark(x, y))
}

/// Read one settled viewport. Columns at the faded or clipped screen edges are omitted.
pub fn read_route_survey(pixels: Pixels<'_>, season: Option<i64>) -> Option<MapView> {
    if !expanded_controls(pixels) {
        return None;
    }
    let centers = centers(pixels)?;
    let mut view = MapView::default();
    for (col, &x) in centers.iter().enumerate() {
        let mut tiles = [None; 5];
        for (index, y) in ROWS.into_iter().enumerate() {
            if col <= 1 && start_pin(pixels, x, y) {
                if view.start.replace((col, index as u8 + 1)).is_some() {
                    return None;
                }
                tiles[index] = tile(RouteNode::Empty);
            } else {
                tiles[index] = read_tile(pixels, x, y, season);
            }
        }
        view.columns.push(tiles);
        if let Some(boss_y) = boss(pixels, x + 237) {
            for (index, y) in ROWS.into_iter().enumerate() {
                if tiles[index].is_some() && connected(pixels, x, y, boss_y) == Some(true) {
                    view.boss_from.insert((col, index as u8 + 1));
                }
            }
            if !view.boss_from.is_empty() {
                break;
            }
        }
    }

    for (col, &x) in centers
        .iter()
        .take(view.columns.len().saturating_sub(1))
        .enumerate()
    {
        for (index, y) in ROWS.into_iter().enumerate() {
            if view.columns[col][index].is_none() {
                continue;
            }
            let mut targets = BTreeSet::new();
            let mut covered = true;
            for (dst, next) in ROWS.into_iter().enumerate() {
                if view.columns[col + 1][dst].is_some() {
                    match connected(pixels, x, y, next) {
                        Some(true) => {
                            targets.insert((col + 1, dst as u8 + 1));
                        }
                        Some(false) => {}
                        None => covered = false,
                    }
                }
            }
            if covered {
                view.links.insert((col, index as u8 + 1), targets);
            }
        }
    }
    Some(view)
}

fn centers(pixels: Pixels<'_>) -> Option<Vec<i32>> {
    let mut counts = [0u32; STRIDE];
    for x in 64..1212 {
        for y in ROWS {
            if pixels.absolute(x, y - 28).is_some_and(|color| {
                let top = *color.iter().max().unwrap();
                top > 125 && top - *color.iter().min().unwrap() > 34
            }) {
                counts[x as usize % STRIDE] += 1;
            }
        }
    }
    let &peak = counts.iter().max()?;
    if peak < 9 {
        // The short final floor can contain only two regular nodes. Use
        // its start pin and three visible links instead of the grid density.
        let [start, next, last] = [178, 342, 506];
        return ROWS.into_iter().find_map(|y| {
            if !start_pin(pixels, start, y) {
                return None;
            }
            let boss_y = boss(pixels, last + 237)?;
            (connected(pixels, start, y, y) == Some(true)
                && connected(pixels, next, y, y) == Some(true)
                && connected(pixels, last, y, boss_y) == Some(true))
            .then(|| vec![start, next, last])
        });
    }
    let phase = counts.iter().position(|&count| count == peak)? as i32;
    let adjacent: Vec<_> = (-3..=3)
        .filter(|n| counts[(phase + n).rem_euclid(STRIDE as i32) as usize] * 10 >= peak * 9)
        .collect();
    let shift =
        (f64::from(adjacent.iter().sum::<i32>()) / adjacent.len() as f64).round_ties_even() as i32;
    Some(
        ((phase + shift).rem_euclid(STRIDE as i32)..WIDTH)
            .step_by(STRIDE)
            // The fade starts before the physical screen edge and can hide a single node
            // while leaving the other rows visible. Leave those columns to the next view.
            .filter(|x| (90..1150).contains(x))
            .collect(),
    )
}

fn start_pin(pixels: Pixels<'_>, x: i32, y: i32) -> bool {
    let light = |x, y| {
        pixels
            .absolute(x, y)
            .is_some_and(|[r, g, b]| g >= 245 && b >= 245 && r >= 170)
    };
    light(x, y - 24)
        && ((y - 37)..(y - 34))
            .flat_map(|yy| (x - 10..x + 10).map(move |xx| (xx, yy)))
            .filter(|&(xx, yy)| light(xx, yy))
            .count()
            >= 6
}

fn tile(kind: RouteNode) -> Option<MapTile> {
    Some(MapTile {
        kind,
        reward: RouteReward::default(),
    })
}

fn read_tile(pixels: Pixels<'_>, x: i32, y: i32, season: Option<i64>) -> Option<MapTile> {
    let base = terrain(pixels.absolute(x - 24, y)?);
    if base != terrain(pixels.absolute(x + 24, y)?) {
        return None;
    }
    let mut tile = tile(match base {
        Terrain::Battle => RouteNode::Battle,
        Terrain::Purple => RouteNode::Elite,
        Terrain::Event if event_plate(pixels, x, y) => RouteNode::Event,
        Terrain::Amber if shop_badge(pixels, x, y) => RouteNode::Shop,
        Terrain::Amber if waypoint(pixels, x, y) => RouteNode::Empty,
        Terrain::Amber if flame(pixels, x, y) => RouteNode::Safety,
        Terrain::Amber => RouteNode::Empty,
        Terrain::Event | Terrain::Start | Terrain::Empty => return None,
    })?;
    match (season, tile.kind) {
        (Some(3), RouteNode::Battle | RouteNode::Elite) => {
            tile.reward.mask_body = gold_badge(pixels, x, y, &MASK_BADGE);
        }
        (Some(4), RouteNode::Battle | RouteNode::Elite | RouteNode::Event) => {
            tile.reward.desire = gold_badge(pixels, x, y, &DESIRE_BADGE);
        }
        _ => {}
    }
    Some(tile)
}

fn event_plate(pixels: Pixels<'_>, x: i32, y: i32) -> bool {
    // A blue map highlight can match both fill samples. The lower diamond
    // border also has cyan ink on each side of a real event tile.
    [-1, 1].into_iter().all(|side| {
        (7..=13).any(|dy| {
            (22..=26).any(|dx| {
                pixels
                    .absolute(x + side * dx, y + dy)
                    .is_some_and(|[r, g, b]| {
                        g >= 145 && g >= r.saturating_add(40) && b >= g.saturating_sub(8)
                    })
            })
        })
    })
}

// Gold pixels of the season badges on the CN expanded map. The dark strokes
// distinguish the badges inside their similar rims. Bit 0 is at x + 24, row 0 at y - 42.
const MASK_BADGE: [u32; 32] = [
    0x00006, 0x0001E, 0x0007E, 0x001FE, 0x003FE, 0x00F5E, 0x03DDE, 0x0FBDE, 0x1EFDE, 0x3BFDE,
    0x7BBDE, 0x7FFDE, 0xFFBDE, 0xFD3DE, 0xFE3DE, 0xFFBDE, 0xFF9DE, 0xFFDDE, 0xFFC5E, 0xFFDDE,
    0xFFF5E, 0xFFDDE, 0xFFFBC, 0xFFF78, 0xFFDE0, 0xFF780, 0xFBF00, 0xFBC00, 0xFF000, 0xFE000,
    0xF8000, 0x60000,
];

const DESIRE_BADGE: [u32; 32] = [
    0x0000C, 0x0003E, 0x0007E, 0x001FE, 0x007FE, 0x01FFE, 0x03BDE, 0x0F91E, 0x3F21E, 0x7FEDE,
    0x7FFDE, 0xF87F2, 0xF1BF6, 0xF38FE, 0xF327E, 0xF36DE, 0xF26DE, 0xFE1DE, 0xFF39E, 0xDBB1E,
    0xDBE3E, 0xF3FFC, 0xF2FFC, 0xF0DF0, 0xF13E0, 0xF7B80, 0xFFE00, 0xFFC00, 0xFF000, 0xFC000,
    0xF0000, 0xE0000,
];

fn gold_badge(pixels: Pixels<'_>, x: i32, y: i32, template: &[u32; 32]) -> bool {
    let gold = |x, y| {
        pixels.absolute(x, y).is_some_and(|[r, g, b]| {
            r >= 150 && g >= 120 && r >= b.saturating_add(10) && g >= b.saturating_add(8)
        })
    };
    (-2..=2).any(|dx| {
        (-1..=1).any(|dy| {
            let (left, top) = (x + 24 + dx, y - 42 + dy);
            if !gold(left + 2, top + 13) || !gold(left + 17, top + 21) {
                return false;
            }
            let mut differences = 0;
            for (row, &expected) in template.iter().enumerate() {
                let actual = (0..20).fold(0, |bits, col| {
                    bits | (u32::from(gold(left + col, top + row as i32)) << col)
                });
                differences += (expected ^ actual).count_ones();
                if differences > 44 {
                    return false;
                }
            }
            true
        })
    })
}

fn waypoint(pixels: Pixels<'_>, x: i32, y: i32) -> bool {
    // The compass is a split diamond: the upper-left and lower-right wedges are filled.
    // Its empty shoulders distinguish it from the flame even when the grid center rounds
    // a pixel differently between horizontally scrolled views.
    const WEDGES: [(i32, i32); 9] = [
        (0, -12),
        (-1, -9),
        (-2, -7),
        (-3, -4),
        (-2, -2),
        (3, 1),
        (3, 4),
        (2, 7),
        (1, 10),
    ];
    const SHOULDERS: [(i32, i32); 6] = [(-7, -7), (-8, 0), (-7, 3), (5, -8), (7, -3), (8, 2)];
    (-2..=2).any(|dx| {
        (-1..=1).any(|dy| {
            let light = |&(xx, yy): &(i32, i32)| {
                pixels
                    .absolute(x + dx + xx, y + dy + yy)
                    .is_some_and(|rgb| rgb[2] >= 150)
            };
            WEDGES.iter().filter(|p| light(p)).count() >= 8 && SHOULDERS.iter().all(|p| !light(p))
        })
    })
}

fn shop_badge(pixels: Pixels<'_>, x: i32, y: i32) -> bool {
    // The square gold badge rises off the node's upper-right corner.
    (24..46)
        .flat_map(|dx| (-44..-14).map(move |dy| (dx, dy)))
        .filter(|&(dx, dy)| {
            pixels.absolute(x + dx, y + dy).is_some_and(|[r, g, b]| {
                r >= 155
                    && g >= 125
                    && b >= 116
                    && r >= b.saturating_add(10)
                    && g >= b.saturating_add(8)
                    && r.abs_diff(g) < 50
            })
        })
        .count()
        >= 110
}

fn flame(pixels: Pixels<'_>, x: i32, y: i32) -> bool {
    // The flame curls to the right above its center. The waypoint diamond leaves this patch open.
    (4..8)
        .flat_map(|dx| (-7..-1).map(move |dy| (dx, dy)))
        .filter(|&(dx, dy)| {
            pixels
                .absolute(x + dx, y + dy)
                .is_some_and(|rgb| rgb[2] >= 116)
        })
        .count()
        >= 7
}

fn connected(pixels: Pixels<'_>, x: i32, y: i32, target_y: i32) -> Option<bool> {
    let mut hits = [0; 3];
    for part in 1..20 {
        let xx = (f64::from(x + 51) + 62.0 * f64::from(part) / 20.0).round_ties_even() as i32;
        let yy =
            (f64::from(y + 10) + f64::from((target_y - y) * part) / 20.0).round_ties_even() as i32;
        let mut white = false;
        for dy in -2..=2 {
            for dx in -1..=1 {
                let [r, g, b] = pixels.absolute(xx + dx, yy + dy)?;
                white |= r.min(g).min(b) >= 150 && r.max(g).max(b) - r.min(g).min(b) <= 40;
            }
        }
        hits[((part - 1) / 7) as usize] += usize::from(white);
    }
    // A small icon can cover the middle of a white line. Require ink well beyond a crossing.
    Some(hits.iter().sum::<usize>() >= 14 && hits[0] >= 3 && hits[2] >= 2)
}

fn boss(pixels: Pixels<'_>, x: i32) -> Option<i32> {
    if !(100..WIDTH - 100).contains(&x) {
        return None;
    }
    let white = |x, y| {
        pixels
            .absolute(x, y)
            .is_some_and(|[r, g, b]| r.min(g).min(b) >= 215)
    };
    let pink = |x, y| {
        pixels.absolute(x, y).is_some_and(|[r, g, b]| {
            r >= 115 && r > b.saturating_add(28) && b > g.saturating_add(24)
        })
    };
    ROWS.into_iter().find(|&y| {
        // The end tile spans more than one regular tile and has a large white crest above it.
        let wing = |sign| {
            (60..88)
                .step_by(2)
                .flat_map(|dx| (0..31).step_by(2).map(move |dy| (dx, dy)))
                .filter(|&(dx, dy)| pink(x + dx * sign, y + dy))
                .count()
                >= 12
        };
        let base = (-18..18)
            .step_by(2)
            .flat_map(|dx| (27..49).step_by(2).map(move |dy| (dx, dy)))
            .filter(|&(dx, dy)| pink(x + dx, y + dy))
            .count()
            >= 80;
        base && wing(-1)
            && wing(1)
            && (-55..55)
                .step_by(2)
                .flat_map(|dx| (-104..-38).step_by(2).map(move |dy| (dx, dy)))
                .filter(|&(dx, dy)| white(x + dx, y + dy))
                .count()
                >= 100
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FRAME_BYTES, Rotation};

    fn paint(pixels: &mut [u8], x: i32, y: i32, rgb: [u8; 3]) {
        let i = ((y * WIDTH + x) * 4) as usize;
        pixels[i..i + 3].copy_from_slice(&rgb);
    }

    #[test]
    fn diagonal_and_horizontal_routes_require_line_ink_at_both_ends() {
        let mut bytes = vec![0; FRAME_BYTES];
        for x in 229..=291 {
            let y = 267 + 324 * (x - 229) / 62;
            paint(&mut bytes, x, y, [215; 3]);
        }
        for x in 229..=291 {
            if !(253..=265).contains(&x) {
                paint(&mut bytes, x, 267, [215; 3]);
            }
        }
        let frame = RgbaFrame::new(bytes).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        assert_eq!(connected(pixels, 178, 257, 581), Some(true));
        assert_eq!(connected(pixels, 178, 257, 257), Some(true));
        assert_eq!(connected(pixels, 178, 257, 365), Some(false));
        assert_eq!(read_route_survey(pixels, None), None);
    }

    #[test]
    fn waypoint_and_gold_shop_badge_are_not_read_as_generic_safety() {
        let mut bytes = vec![0; FRAME_BYTES];
        for x in [342, 506, 670] {
            for dx in [-24, 24] {
                paint(&mut bytes, x + dx, 365, [195, 126, 69]);
            }
        }
        for dx in 4..8 {
            for dy in -7..-1 {
                paint(&mut bytes, 342 + dx, 365 + dy, [245, 220, 165]);
            }
        }
        for dx in 26..39 {
            for dy in -39..-26 {
                paint(&mut bytes, 506 + dx, 365 + dy, [245, 220, 165]);
            }
        }
        let frame = RgbaFrame::new(bytes).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        assert_eq!(read_tile(pixels, 342, 365, None), tile(RouteNode::Safety));
        assert_eq!(read_tile(pixels, 506, 365, None), tile(RouteNode::Shop));
        assert_eq!(read_tile(pixels, 670, 365, None), tile(RouteNode::Empty));
    }

    #[test]
    fn an_event_tile_needs_a_plate_border_on_both_sides() {
        let mut bytes = vec![0; FRAME_BYTES];
        for (x, color) in [(358, [40, 113, 147]), (850, [57, 83, 105])] {
            for dx in [-24, 24] {
                paint(&mut bytes, x + dx, 149, color);
            }
        }
        for dx in [-25, 25] {
            paint(&mut bytes, 358 + dx, 159, [126, 253, 255]);
        }
        let frame = RgbaFrame::new(bytes).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        assert_eq!(read_tile(pixels, 358, 149, None), tile(RouteNode::Event));
        assert_eq!(read_tile(pixels, 850, 149, None), None);
    }

    #[test]
    #[ignore = "requires the local S5 navigation incident screenshots"]
    fn photographed_s5_background_does_not_break_the_map_join() {
        let folder = std::env::var_os("SUGAR_S5_SURVEY_EVIDENCE").unwrap();
        let read = |index: u8| {
            let path = std::path::Path::new(&folder).join(format!("frame-{index:02}.png"));
            let image = image::open(path).unwrap().into_rgba8();
            let (width, height) = image.dimensions();
            let frame = RgbaFrame::from_capture(image.into_raw(), width, height).unwrap();
            read_route_survey(frame.view(Rotation::Normal, None), Some(5)).unwrap()
        };
        let prefix = read(1).append(&read(2)).unwrap().append(&read(3)).unwrap();
        assert_eq!(prefix.columns.len(), 10);
        assert_eq!(prefix.tile((8, 1)), None);
        let joined = prefix.append(&read(4)).expect("verified S5 overlap");
        assert_eq!(joined.columns.len(), 12);
    }

    #[test]
    #[ignore = "requires the local S5 short final-floor map screenshot"]
    fn photographed_s5_short_final_floor_links_start_to_boss() {
        let path = std::env::var_os("SUGAR_S5_SHORT_SURVEY").unwrap();
        let pixels = image::open(path).unwrap().into_rgba8();
        let (width, height) = pixels.dimensions();
        let frame = RgbaFrame::from_capture(pixels.into_raw(), width, height).unwrap();
        let view = read_route_survey(frame.view(Rotation::Normal, None), Some(5))
            .expect("the short S5 floor still has a complete map");
        assert_eq!(view.start, Some((0, 3)));
        assert_eq!(view.columns.len(), 3);
        assert_eq!(view.tile((1, 3)).unwrap().kind, RouteNode::Event);
        assert_eq!(view.tile((2, 3)).unwrap().kind, RouteNode::Shop);
        assert_eq!(view.boss_from, BTreeSet::from([(2, 3)]));
        assert!(view.links[&(0, 3)].contains(&(1, 3)));
        assert!(view.links[&(1, 3)].contains(&(2, 3)));
    }

    #[test]
    #[ignore = "requires the archived map-3.png in artifacts/route-survey"]
    fn photographed_waypoint_keeps_its_kind_at_adjacent_sampling_phases() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../artifacts/route-survey/map-3.png");
        let image = image::open(path).unwrap().into_rgba8();
        let (width, height) = image.dimensions();
        let frame = RgbaFrame::from_capture(image.into_raw(), width, height).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for y in [149, 473] {
                    assert_eq!(
                        read_tile(pixels, 590 + dx, y + dy, None),
                        tile(RouteNode::Empty),
                        "waypoint at {dx},{dy} relative to grid center"
                    );
                }
            }
        }
        assert_eq!(read_tile(pixels, 1082, 365, None), tile(RouteNode::Safety));
    }

    #[test]
    #[ignore = "requires the archived map-5.png in artifacts/route-survey"]
    fn photographed_boss_replaces_the_clipped_plate_tail() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../artifacts/route-survey/map-5.png");
        let image = image::open(path).unwrap().into_rgba8();
        let (width, height) = image.dimensions();
        let bytes = image.into_raw();
        let frame = RgbaFrame::from_capture(bytes.clone(), width, height).unwrap();
        let terminal = read_route_survey(frame.view(Rotation::Normal, None), None).unwrap();
        assert_eq!(terminal.boss_from, BTreeSet::from([(4, 3), (4, 4), (4, 5)]));

        for (shift, ghost) in [(180, tile(RouteNode::Battle)), (205, None)] {
            let mut pixels = bytes.clone();
            let stride = width as usize * 4;
            let shift = shift * 4;
            // Scroll only the map, leaving the fixed UI controls in their original positions.
            for y in 120..620 {
                let start = y * stride;
                let end = start + stride;
                pixels[start..start + shift].fill(0);
                pixels[start + shift..end].copy_from_slice(&bytes[start..end - shift]);
            }
            let frame = RgbaFrame::from_capture(pixels, width, height).unwrap();
            let prefix = read_route_survey(frame.view(Rotation::Normal, None), None).unwrap();
            assert_eq!(prefix.columns.len(), 7);
            assert!(prefix.boss_from.is_empty());
            assert_eq!(prefix.tile((6, 3)), ghost);

            let joined = prefix
                .append(&terminal)
                .expect("the endpoint supersedes the clipped tail");
            assert_eq!(joined.columns.len(), 6);
            assert_eq!(&joined.columns[1..], terminal.columns.as_slice());
            assert_eq!(joined.boss_from, BTreeSet::from([(5, 3), (5, 4), (5, 5)]));
            assert!(
                joined
                    .links
                    .values()
                    .flatten()
                    .all(|&(column, _)| column < 6)
            );
        }
    }
}
