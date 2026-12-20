//! Project the same compiled goals for the offline preview, live console and profile preview.
use serde::Serialize;
use serde_json::{Value, json};
use sugar_core::{
    GearQuality, GearSlot, GoalKind, GoalLedger,
    entry::CultivationTarget,
    round::Round,
    seasons::Season,
    settings::{SettingsCatalog, SugarSettings, recommended_catalog},
    strategy::BuildPlan,
};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalRow {
    label: String,
    kind: String,
    category: &'static str,
    required: bool,
    total: u32,
    remaining: Option<u32>,
    acquired: Option<u32>,
    unavailable: bool,
    owned: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    worn_equipment_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    equipment: Vec<GoalEquipment>,
}

#[derive(Clone, Debug, Serialize)]
struct GoalEquipment {
    slot: &'static str,
    id: String,
    name: String,
    rarity: Option<&'static str>,
}

fn goal_equipment(ledger: &GoalLedger, kind: GoalKind) -> Vec<GoalEquipment> {
    let slot = match kind {
        GoalKind::Gear(GearSlot::Weapon) => "weapon",
        GoalKind::Gear(GearSlot::Armor) => "armor",
        GoalKind::Gear(GearSlot::Accessory) => "accessory",
        _ => return Vec::new(),
    };
    ledger
        .item(kind)
        .or_else(|| {
            ledger
                .configured_goals()
                .find_map(|(goal, item)| (goal == kind).then_some(item))
        })
        .into_iter()
        .flat_map(|item| item.gear_choices())
        .map(|choice| GoalEquipment {
            slot,
            id: choice.name.as_str().into(),
            name: choice.display_name.clone(),
            rarity: match choice.quality {
                Some(GearQuality::Mythic) => Some("神话"),
                Some(GearQuality::Legendary) => Some("传说"),
                Some(GearQuality::Rare) => Some("稀有"),
                _ => None,
            },
        })
        .collect()
}

pub(super) fn goal_rows(ledger: &GoalLedger) -> Vec<GoalRow> {
    let mut rows: Vec<_> = ledger
        .progress_rows()
        .into_iter()
        .map(|row| GoalRow {
            category: row.category(),
            kind: format!("{:?}", row.kind),
            label: row.label,
            required: row.required,
            total: row.total,
            remaining: row.remaining,
            acquired: row.remaining.map(|n| row.total.saturating_sub(n)),
            unavailable: row.unavailable,
            owned: row.owned,
            worn_equipment_id: ledger
                .item(row.kind)
                .and_then(|item| item.owned_gear())
                .map(|wear| wear.name.as_str().to_owned()),
            equipment: goal_equipment(ledger, row.kind),
        })
        .collect();
    rows.sort_by_key(|row| (!row.required, row.remaining == Some(0)));
    rows
}

#[derive(Clone, Debug, Serialize)]
struct Upgrade {
    slot: &'static str,
    current: String,
    target: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CultivationProfileView {
    formation_members: [Option<CultivationTarget>; 3],
    recommended_style: Option<String>,
}

impl CultivationProfileView {
    pub(super) fn from_settings(settings: &SugarSettings) -> Self {
        let run = settings.run();
        let recommended_style = run.game_preset_code.as_ref().and_then(|code| {
            let mut matches = recommended_catalog().builds.iter().filter(|build| {
                Some(build.character) == run.auto_character && build.game_preset_code == *code
            });
            let build = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            Some(match build.aliases.first() {
                Some(alias) => format!("{alias} · {}", build.style),
                None => build.style.clone(),
            })
        });
        Self {
            formation_members: run.known_formation_members(),
            recommended_style,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    #[serde(skip_serializing_if = "Option::is_none")]
    character: Option<CultivationTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cultivation: Option<String>,
    cultivation_pending: bool,
    pub(super) season: &'static str,
    map: Option<String>,
    pub(super) actor: &'static str,
    full_flow: bool,
    focus: String,
    next: String,
    reason: String,
    upgrades: Vec<Upgrade>,
}

impl PlanView {
    pub(super) fn from_live(plan: &BuildPlan, ledger: &GoalLedger) -> Self {
        let season = match plan.season {
            Season::Unspecified => "常规",
            Season::S1 => "S1",
            Season::S3 => "S3",
            Season::S4 => "S4",
            Season::S5 => "S5",
        };
        Self {
            character: plan.character,
            cultivation: plan.cultivation.clone(),
            cultivation_pending: plan.cultivation_pending,
            season,
            map: plan.map.clone(),
            actor: if plan.cultivation_pending {
                "待定位"
            } else {
                ledger.actor().label()
            },
            full_flow: ledger.full_flow(),
            focus: plan.focus.clone(),
            next: plan.next.clone(),
            reason: plan.reason.clone(),
            upgrades: plan
                .upgrades
                .iter()
                .map(|upgrade| Upgrade {
                    slot: match upgrade.slot {
                        GearSlot::Weapon => "武器",
                        GearSlot::Armor => "防具",
                        GearSlot::Accessory => "饰品",
                    },
                    current: upgrade.current.clone(),
                    target: upgrade.target.clone(),
                })
                .collect(),
        }
    }
}

pub(crate) fn preview(
    settings: &SugarSettings,
    catalog: &SettingsCatalog<'_>,
) -> Result<Value, String> {
    let compiled = settings
        .compile(catalog, false)
        .map_err(|error| error.to_string())?;
    let round = Round::new(
        compiled.engine,
        compiled.round,
        GoalLedger::new(compiled.goals),
        0,
    );
    let plan = BuildPlan::from_round(&round);
    let view = PlanView::from_live(&plan, &round.goals);
    let quotas = round.goals.configured_quotas();
    let profile = CultivationProfileView::from_settings(settings);
    let members = profile.formation_members;
    let predicted_actor = round
        .config
        .entry
        .registered_formation
        .map(|formation| formation.actor().label());
    let formation_summary = match round.config.entry.auto_character {
        Some(target) => match round.config.entry.formation_slot {
            Some(slot) => {
                let mut label = format!("{} · 编队{}", target.name(), slot.label());
                if let Some(actor) = predicted_actor {
                    label.push_str(&format!(" → 预计{actor}"));
                }
                label
            }
            None => format!("{} · 请指定游戏编队中的位置", target.name()),
        },
        None => format!("原设置 · 培养{}", view.actor),
    };
    Ok(json!({
        "goals": goal_rows(&round.goals),
        "plan": view,
        "formationSlot": round.config.entry.formation_slot,
        "character": round.config.entry.auto_character,
        "formationSummary": formation_summary,
        "formationMembers": members,
        "cultivationProfile": profile,
        "predictedActor": predicted_actor,
        "quotas": {"remove": quotas.remove, "copy": quotas.copy},
        "saveCleared": round.config.common.save_cleared_runs,
        "continueAfterGoal": round.config.entry.continue_after_goal,
    }))
}
