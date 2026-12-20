//! National formation icons. Only the 24×24 white strokes are compared.
use crate::Pixels;
use sugar_core::entry::FormationJob;

const JOBS: [(FormationJob, [u32; 24]); 6] = [
    (
        FormationJob::Vanguard,
        [
            0x000000, 0x000000, 0x000000, 0x1e0078, 0x1a0058, 0x190098, 0x0cc130, 0x026260,
            0x0330c0, 0x019980, 0x00cc00, 0x006600, 0x083308, 0x0d9998, 0x070ce0, 0x026640,
            0x03c3c0, 0x07c1e0, 0x0c6230, 0x38761c, 0x38001c, 0x38001c, 0x000000, 0x000000,
        ],
    ),
    (
        FormationJob::Guardian,
        [
            0x000000, 0x000000, 0x007c00, 0x01c700, 0x0710c0, 0x0cd630, 0x111198, 0x141048,
            0x141008, 0x17ffd8, 0x141050, 0x181050, 0x0a1050, 0x0a10b0, 0x0c10a0, 0x051160,
            0x069240, 0x025480, 0x013180, 0x009300, 0x004600, 0x003c00, 0x001000, 0x000000,
        ],
    ),
    (
        FormationJob::Ranger,
        [
            0x000000, 0x000000, 0x000002, 0x58000a, 0x0c0038, 0x2700e4, 0x2bc3d4, 0x16ff28,
            0x133cc8, 0x04d920, 0x0366c0, 0x019980, 0x006600, 0x003c00, 0x007e00, 0x01e780,
            0x03e7c0, 0x0381c0, 0x0381c0, 0x028140, 0x010080, 0x000000, 0x0c0030, 0x000000,
        ],
    ),
    (
        FormationJob::Hunter,
        [
            0x000000, 0x000000, 0x002400, 0x004200, 0x008100, 0x010080, 0x020040, 0x040020,
            0x0f08f0, 0x1e2478, 0x184218, 0x009900, 0x009900, 0x004000, 0x1c623c, 0x0f1870,
            0x040020, 0x020040, 0x010080, 0x008100, 0x004200, 0x002400, 0x000000, 0x000000,
        ],
    ),
    (
        FormationJob::Mystic,
        [
            0x000000, 0x000000, 0x000000, 0x010000, 0x008000, 0x008030, 0x004000, 0x006000,
            0x003000, 0x003800, 0x001c00, 0x00fe00, 0x007e00, 0x003f00, 0x001800, 0x000c00,
            0x008400, 0x000200, 0x000300, 0x040100, 0x000080, 0x000000, 0x000000, 0x000000,
        ],
    ),
    (
        FormationJob::Controller,
        [
            0x000000, 0x000000, 0x00ff00, 0x0381c0, 0x060060, 0x0c0030, 0x080018, 0x100008,
            0x300004, 0x200004, 0x200004, 0x201804, 0x201804, 0x200004, 0x200004, 0x300004,
            0x100008, 0x180018, 0x0c0030, 0x060060, 0x0381c0, 0x00ff00, 0x000000, 0x000000,
        ],
    ),
];

fn profession(pixels: Pixels<'_>, center: i32) -> Option<FormationJob> {
    let rows: [u32; 24] = std::array::from_fn(|row| {
        (0..24).fold(0, |bits, col| {
            if pixels
                .absolute(center - 12 + col, 127 + row as i32)
                .is_some_and(|rgb| rgb.into_iter().all(|v| v > 150))
            {
                bits | 1 << col
            } else {
                bits
            }
        })
    });
    // Closest pair differs in 106 pixels. A blank tile differs by at least 47.
    JOBS.iter().find_map(|(job, reference)| {
        let distance: u32 = rows
            .iter()
            .zip(reference)
            .map(|(a, b)| (a ^ b).count_ones())
            .sum();
        (distance <= 32).then_some(*job)
    })
}

pub(crate) fn jobs(pixels: Pixels<'_>) -> [Option<FormationJob>; 3] {
    [73, 347, 622].map(|x| profession(pixels, x))
}
