//! Pure, offline frame processing. No Android or Windows device dependencies.
mod frame;
pub use frame::*;
mod auxiliary;
mod glyph;
mod program;
mod recognizer;
pub use glyph::{Glyph, similarity};
pub use recognizer::*;

fn crc32(bytes: impl IntoIterator<Item = u8>) -> u32 {
    let mut crc = 0xffffffff_u32;
    for byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 1 { 0xedb88320 } else { 0 };
        }
    }
    !crc
}
mod grid;
mod ocr;
mod safety;
pub use grid::GridModels;
pub use ocr::*;
mod flash;
mod snapshot;
pub use snapshot::*;
mod coordinates;
pub use coordinates::*;

mod battle_evidence;
mod combat_portraits;
mod combat_text;
pub mod ego_evidence;
pub mod m3_evidence;
pub use combat_text::{CombatGuide, read_combat_names};
pub mod sortie_evidence;

mod crystal_evidence;
pub mod dice_evidence;

pub mod power_evidence;
mod power_portrait;
pub mod reward_card_evidence;

pub mod reward_equipment_evidence;

mod entry_evidence;
mod entry_ocr;
mod formation;
mod item_ocr;

pub mod codex_evidence;

mod route_survey;
mod season_evidence;
pub use route_survey::read_route_survey;

mod mask_ocr_patterns;
mod ocr_bridge;
