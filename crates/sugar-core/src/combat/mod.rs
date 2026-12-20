//! Combat is opt-in per run. No device or wall clock lives in this module.
mod view;
pub use view::*;
mod ego;
pub use ego::*;
mod feedback;
mod planner;
pub use planner::{Plan, plan};
mod session;
pub use session::{CombatPhase, CombatState};

impl CardKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Attack => "攻击",
            Self::Skill => "技能",
            Self::Power => "强化",
            Self::Unknown => "未读",
        }
    }
}

use serde::{Deserialize, Serialize};

pub const GAME_AUTO_UNAVAILABLE: &str = "本场无法使用游戏自律，请手动完成战斗";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskMode {
    #[default]
    Farm,
    Sortie,
    Current,
    /// The player navigates; Yuki only acts on confirmed battle screens.
    Assist,
}

impl TaskMode {
    pub fn battle_only(self) -> bool {
        matches!(self, Self::Current | Self::Assist)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Strategy {
    /// Original declaration, prompts and in-game auto behaviour.
    #[default]
    Game,
    Auto,
    Yuki,
    Suggest,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Priority {
    #[default]
    Balanced,
    Attack,
    Skill,
    /// Optional mainland card-name hints. No hint means balanced planning.
    Tactical,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Target {
    #[default]
    Center,
    Left,
    Right,
    Urgent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct CombatConfig {
    pub mode: TaskMode,
    pub strategy: Strategy,
    pub priority: Priority,
    pub target: Target,
    pub auto_end_turn: bool,
    pub speed_up: bool,
    /// A single charge in this explicit start, never a stored preference.
    pub accept_entry_cost: bool,
    pub difficulty: Option<u8>,
    pub round_limit: u16,
}

impl Default for CombatConfig {
    fn default() -> Self {
        Self {
            mode: TaskMode::Farm,
            strategy: Strategy::Game,
            priority: Priority::Balanced,
            target: Target::Center,
            auto_end_turn: false,
            speed_up: false,
            accept_entry_cost: false,
            difficulty: None,
            round_limit: 1,
        }
    }
}

impl CombatConfig {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.is_sortie() {
            if !(1..=99).contains(&self.round_limit) {
                return Err("出击次数须在 1 到 99 之间");
            }
            if !matches!(self.difficulty, None | Some(40 | 50 | 60 | 65 | 80)) {
                return Err("请选择支持的出击难度");
            }
        }
        if self.mode == TaskMode::Assist && self.strategy != Strategy::Yuki {
            return Err("智能辅助仅支持友纪出牌");
        }
        if self.mode == TaskMode::Sortie && self.strategy != Strategy::Yuki {
            return Err("出击没有游戏自律，请选择友纪出牌");
        }
        if self.accept_entry_cost && !self.is_sortie() {
            return Err("仅独立出击可以允许消耗入场以太");
        }
        match (self.mode, self.strategy) {
            (TaskMode::Current, Strategy::Game) => Err("仅本场需要选择战斗方式"),
            (TaskMode::Farm | TaskMode::Sortie, Strategy::Suggest) => Err("仅建议只支持当前战斗"),
            _ => Ok(()),
        }
    }

    pub fn needs_probes(self) -> bool {
        self.strategy != Strategy::Game
    }

    pub fn is_sortie(self) -> bool {
        self.mode == TaskMode::Sortie
    }

    pub fn sortie(self) -> crate::sortie::SortieConfig {
        crate::sortie::SortieConfig {
            enabled: self.is_sortie(),
            difficulty: self.difficulty,
            round_limit: self.round_limit,
            accept_entry_cost: self.accept_entry_cost,
        }
    }
}
