use crate::Pixels;
use sugar_core::{LogicalPoint, season_s5::EventBonus};

// The two glyphs share a purple tile. These samples describe the white ink,
// the holes in the glyph, and the gaps around it at two-pixel intervals.
// The lower half of the divine glyph stays visible under scene dialogue.
const FRAGMENT: &[&str] = &[
    ".... ###.#...........",
    ".... ...##.#.........",
    "....### ##...........",
    "....###.. ...........",
    "....#.#...# .........",
    "....#.....###........",
    ".....#.# .###........",
    "...... ###.##........",
    "....... ##..#........",
    "........ # ..#.......",
    "..........#..........",
    ".....................",
    ".....................",
    "..............#......",
];
const DIVINE: &[&str] = &[
    "..... .#.##.#.. .....",
    ".....## .##..###.....",
    ". #####..  ..##### ..",
    "...### .#####.### ...",
    "...###.######.###....",
    "...### #....##.##....",
    "....####. #. # # ....",
    ".... ###.#.#.# #.....",
    ".....###.# #.##......",
    ".......#..#.##.......",
];

fn ink([r, g, b]: [u8; 3]) -> bool {
    g >= 137 && (5..=53).contains(&b.saturating_sub(g)) && r <= b && r.abs_diff(g) <= 33
}

fn tile([r, g, b]: [u8; 3]) -> bool {
    b.saturating_sub(g) >= 43 && b.saturating_sub(r) >= 31 && r.saturating_add(5) >= g
}

fn similarity(
    pixels: Pixels<'_>,
    x: i32,
    y: i32,
    pattern: &[&str],
    top: i32,
    min_ink: usize,
) -> Option<usize> {
    let (mut marks, mut hits, mut gaps, mut noise) = (0, 0, 0, 0);
    for (row, line) in pattern.iter().enumerate() {
        for (column, expected) in line.bytes().enumerate() {
            let point = || {
                pixels
                    .pixel(x + column as i32 * 2 - 20, y + row as i32 * 2 + top)
                    .map(ink)
            };
            match expected {
                b'#' => {
                    marks += 1;
                    hits += usize::from(point()?);
                }
                b'.' => {
                    gaps += 1;
                    noise += usize::from(point()?);
                }
                _ => {}
            }
        }
    }
    (hits * 100 >= marks * min_ink && noise * 100 <= gaps * 10)
        .then(|| hits * 1000 / marks - noise * 1000 / gaps)
}

pub(super) fn find(pixels: Pixels<'_>) -> Option<EventBonus> {
    let mut best = None;
    // Only the scene, above the option panels and below the title and HUD.
    for y in 224..493 {
        for x in 245..1200 {
            let fragment = pixels.pixel(x - 10, y - 9).is_some_and(ink);
            let divine = pixels.pixel(x - 10, y + 9).is_some_and(ink);
            if !(fragment || divine)
                || ![(-20, 12), (20, 12), (0, 21)]
                    .iter()
                    .all(|(dx, dy)| pixels.pixel(x + dx, y + dy).is_some_and(tile))
            {
                continue;
            }
            let point = LogicalPoint::new(x as u16, y as u16);
            let candidates = [
                (fragment, FRAGMENT, -13, 93, EventBonus::Fragment(point)),
                (divine, DIVINE, 1, 82, EventBonus::DivineFlash(point)),
            ];
            for (anchor, pattern, top, min_ink, bonus) in candidates {
                if anchor
                    && let Some(score) = similarity(pixels, x, y, pattern, top, min_ink)
                    && best.is_none_or(|(previous, _)| score > previous)
                {
                    best = Some((score, bonus));
                }
            }
        }
    }
    best.map(|(_, bonus)| bonus)
}
