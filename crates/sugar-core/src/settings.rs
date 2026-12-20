//! Validated v3-111 settings and detached DS1 transfers.
mod codec;
mod recommended;
pub use recommended::{RecommendedBuild, recommended_catalog};
mod compiler;
mod options;
mod profiles;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sugar_assets::{Asset, Assets, Control, Events};

pub use codec::SettingsProfile;
pub use compiler::CompiledSettings;
pub use options::*;
pub use profiles::{ProfileId, SettingsProfiles};

const DATA_LIMIT: usize = 65_536;
const PROFILE_FIELDS: &[&str] = &[
    "version",
    "values",
    "modeChoices",
    "equipmentChoices",
    "seasonOptions",
    "eventPreferences",
    "eventPreferencesVersion",
    "eventCombat",
    "runOptions",
    "eventRewardPriority",
];

#[derive(Debug, Eq, PartialEq)]
pub enum SettingsError {
    Asset(&'static str),
    Invalid(&'static str),
    MissingControl(usize),
    InvalidControl(usize),
    MinimumPt(&'static str, u16),
    TooLarge,
    UnsupportedCode,
    DamagedCode,
    InvalidJson,
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Asset(name) => write!(f, "Invalid settings catalog {name}"),
            Self::Invalid(field) => write!(f, "Invalid setting {field}"),
            Self::MissingControl(index) => write!(f, "Missing setting c{index}"),
            Self::InvalidControl(index) => write!(f, "Invalid setting c{index}"),
            Self::MinimumPt(mode, value) => write!(
                f,
                "{mode}最低 PT 原值 {value} 超出范围，请在运行参数中重新选择。"
            ),
            Self::TooLarge => f.write_str("Settings payload exceeds its size limit"),
            Self::UnsupportedCode => f.write_str("Unsupported settings code version"),
            Self::DamagedCode => f.write_str("Settings code is damaged or incomplete"),
            Self::InvalidJson => f.write_str("Settings payload is not valid JSON"),
        }
    }
}
impl std::error::Error for SettingsError {}

type Result<T> = std::result::Result<T, SettingsError>;

pub struct SettingsCatalog<'a> {
    assets: &'a Assets,
    controls: &'a [Control],
    reference: &'a BTreeMap<String, Value>,
    events: &'a Events,
    destiny_names: BTreeSet<&'a str>,
    opening_destinies: BTreeSet<&'a str>,
    neutral: crate::opening_neutral::NeutralCatalog,
}

impl<'a> SettingsCatalog<'a> {
    pub fn new(assets: &'a Assets) -> Result<Self> {
        let Some(Asset::Controls(controls)) = assets.entries.get("controls.json") else {
            return Err(SettingsError::Asset("controls.json"));
        };
        if controls.len() != 44
            || controls
                .iter()
                .map(|row| &row.name)
                .collect::<BTreeSet<_>>()
                .len()
                != 44
        {
            return Err(SettingsError::Asset("controls.json"));
        }
        let Some(Asset::Reference(reference)) = assets.entries.get("reference.json") else {
            return Err(SettingsError::Asset("reference.json"));
        };
        let Some(Asset::Events(events)) = assets.entries.get("event_catalog.json") else {
            return Err(SettingsError::Asset("event_catalog.json"));
        };
        let Some(Asset::OpeningDestinies(opening)) = assets.entries.get("destiny_opening.json")
        else {
            return Err(SettingsError::Asset("destiny_opening.json"));
        };
        let destiny_names = table(&reference.data, "命运项矩阵")?
            .iter()
            .filter_map(row_name)
            .collect();
        Ok(Self {
            assets,
            controls,
            reference: &reference.data,
            events,
            destiny_names,
            opening_destinies: opening.keys().map(String::as_str).collect(),
            neutral: crate::opening_neutral::NeutralCatalog::load(assets)
                .map_err(|_| SettingsError::Asset("neutral card metadata"))?,
        })
    }

    pub fn neutral_cards(&self) -> &crate::opening_neutral::NeutralCatalog {
        &self.neutral
    }

    pub fn memory_name(&self, index: u8) -> Option<&str> {
        let title = self
            .controls
            .get(20)?
            .options
            .as_ref()?
            .get(usize::from(index))?;
        title
            .strip_prefix("记忆：")
            .or_else(|| title.strip_prefix("记忆:"))
    }

    pub fn recommended_destinies(&self) -> Vec<String> {
        ["感应", "贪食", "激昂", "启示", "回忆", "摧残", "忍耐"]
            .into_iter()
            .filter(|name| {
                self.opening_destinies.contains(name) && self.destiny_names.contains(name)
            })
            .map(String::from)
            .collect()
    }

    fn primary_card(&self, values: &ControlValues) -> Result<&str> {
        self.controls[4]
            .options
            .as_ref()
            .and_then(|options| options.get(usize::from(values.index(5))))
            .map(|name| name.trim())
            .ok_or(SettingsError::Asset("neutral card target"))
    }

    fn equipment(&self, slot: usize) -> Result<&Value> {
        self.controls[EQUIP[slot].pick - 1]
            .equipment
            .as_ref()
            .ok_or(SettingsError::Asset("equipment controls"))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(untagged)]
enum ControlValue {
    Check(bool),
    Choice(u8),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ControlValues([ControlValue; 44]);

impl ControlValues {
    pub fn checked(&self, id: usize) -> Option<bool> {
        match self.0.get(id.checked_sub(1)?)? {
            ControlValue::Check(value) => Some(*value),
            _ => None,
        }
    }

    pub fn choice(&self, id: usize) -> Option<u8> {
        match self.0.get(id.checked_sub(1)?)? {
            ControlValue::Choice(value) => Some(*value),
            _ => None,
        }
    }

    fn flag(&self, id: usize) -> bool {
        self.checked(id).expect("fixed checkbox index")
    }
    fn index(&self, id: usize) -> u8 {
        self.choice(id).expect("fixed dropdown index")
    }
    fn set_check(&mut self, id: usize, value: bool) {
        self.0[id - 1] = ControlValue::Check(value);
    }
    fn set_choice(&mut self, id: usize, value: u8) {
        self.0[id - 1] = ControlValue::Choice(value);
    }

    fn root(&self) -> BTreeMap<String, ControlValue> {
        self.0
            .iter()
            .enumerate()
            .map(|(i, value)| (format!("c{}", i + 1), *value))
            .collect()
    }

    fn read(value: &Value, catalog: &SettingsCatalog<'_>) -> Result<Self> {
        let raw = object(value, "values")?;
        if raw.len() != 44 {
            return Err(SettingsError::Invalid("values"));
        }
        let mut items = [ControlValue::Check(false); 44];
        for (offset, control) in catalog.controls.iter().enumerate() {
            let i = offset + 1;
            let value = raw
                .get(&format!("c{i}"))
                .ok_or(SettingsError::MissingControl(i))?;
            items[offset] = if control.default_checked.is_some() {
                ControlValue::Check(value.as_bool().ok_or(SettingsError::InvalidControl(i))?)
            } else {
                let number = value.as_f64().or_else(|| dropdown_number(value.as_str()?));
                let max = control
                    .options
                    .as_ref()
                    .ok_or(SettingsError::Asset("dropdown options"))?
                    .len();
                let value = number
                    .filter(|v| v.is_finite() && v.fract() == 0.0 && *v >= 0.0 && *v < max as f64)
                    .ok_or(SettingsError::InvalidControl(i))?;
                ControlValue::Choice(value as u8)
            };
        }
        let mut values = Self(items);
        if values.index(22) == 1 && values.index(23) > 3 {
            return Err(SettingsError::InvalidControl(23));
        }
        values.set_check(1, true);
        values.set_choice(25, 6);
        values.set_check(30, true);
        values.set_choice(31, 0);
        values.set_check(39, false);
        values.set_choice(
            41,
            catalog.controls[40]
                .default_index
                .ok_or(SettingsError::Asset("codex difficulty"))? as u8,
        );
        for id in [27, 29] {
            if values.index(id) == 1 {
                values.set_choice(id, 0);
            }
        }
        Ok(values)
    }
}

fn dropdown_number(value: &str) -> Option<f64> {
    let value = value.trim();
    if !value.contains('_') {
        return value.parse().ok();
    }
    let bytes = value.as_bytes();
    for (i, &byte) in bytes.iter().enumerate() {
        if byte == b'_'
            && (!i
                .checked_sub(1)
                .and_then(|index| bytes.get(index))
                .is_some_and(u8::is_ascii_digit)
                || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            return None;
        }
    }
    value.replace('_', "").parse().ok()
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquipmentChoices {
    pub weapon: Vec<String>,
    pub armor: Vec<String>,
    pub accessory: Vec<String>,
}

impl EquipmentChoices {
    pub fn by_slot(&self, slot: crate::GearSlot) -> &[String] {
        match slot {
            crate::GearSlot::Weapon => &self.weapon,
            crate::GearSlot::Armor => &self.armor,
            crate::GearSlot::Accessory => &self.accessory,
        }
    }

    fn read(
        raw: Option<&Value>,
        values: &mut ControlValues,
        catalog: &SettingsCatalog<'_>,
    ) -> Result<Self> {
        let choices = if let Some(raw) = raw.filter(|v| !v.is_null()) {
            Some(
                serde_json::from_value::<Self>(raw.clone())
                    .map_err(|_| SettingsError::Invalid("equipmentChoices"))?,
            )
        } else {
            None
        };
        let mut slots = [Vec::new(), Vec::new(), Vec::new()];
        for (i, (slot, control)) in crate::GearSlot::ALL.into_iter().zip(EQUIP).enumerate() {
            let spec = catalog.equipment(i)?;
            let indices = spec["indices"]
                .as_array()
                .ok_or(SettingsError::Asset("equipment indices"))?;
            let items = spec["items"]
                .as_array()
                .ok_or(SettingsError::Asset("equipment items"))?;
            let known: BTreeSet<_> = items.iter().filter_map(|row| row["id"].as_str()).collect();
            let mut selected = if let Some(choices) = &choices {
                choices.by_slot(slot).to_vec()
            } else {
                serde_json::from_value(indices[usize::from(values.index(control.pick))].clone())
                    .map_err(|_| SettingsError::Asset("equipment index"))?
            };
            if selected.len() > 3 || !distinct(&selected) {
                return Err(SettingsError::Invalid("equipmentChoices"));
            }
            if selected.iter().any(|name| !known.contains(name.as_str())) {
                let reserved: BTreeSet<_> = indices
                    .iter()
                    .filter_map(Value::as_array)
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                if selected
                    .iter()
                    .any(|name| !known.contains(name.as_str()) && !reserved.contains(name.as_str()))
                {
                    return Err(SettingsError::Invalid("equipmentChoices"));
                }
                selected.retain(|name| known.contains(name.as_str()));
                if let Some(name) = selected.first() {
                    let index = indices
                        .iter()
                        .position(|row| {
                            row.as_array()
                                .is_some_and(|a| a.len() == 1 && a[0] == *name)
                        })
                        .ok_or(SettingsError::Asset("equipment index"))?;
                    values.set_choice(control.pick, index as u8);
                } else {
                    let index = catalog.controls[control.pick - 1]
                        .default_index
                        .ok_or(SettingsError::Asset("equipment default"))?;
                    values.set_choice(control.pick, index as u8);
                    values.set_check(control.enabled, false);
                }
            }
            if selected.is_empty() && values.flag(control.enabled) {
                return Err(SettingsError::Invalid("equipmentChoices"));
            }
            slots[i] = selected;
        }
        let [weapon, armor, accessory] = slots;
        Ok(Self {
            weapon,
            armor,
            accessory,
        })
    }
}

#[derive(Clone, Copy)]
struct EquipmentControl {
    pick: usize,
    enabled: usize,
    strict: usize,
}
const EQUIP: [EquipmentControl; 3] = [
    EquipmentControl {
        pick: 9,
        enabled: 7,
        strict: 8,
    },
    EquipmentControl {
        pick: 12,
        enabled: 10,
        strict: 11,
    },
    EquipmentControl {
        pick: 15,
        enabled: 13,
        strict: 14,
    },
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SugarSettings {
    controls: ControlValues,
    mode_choices: [u8; 2],
    equipment: EquipmentChoices,
    season: SeasonSettings,
    event_preferences: BTreeMap<String, Vec<String>>,
    event_combat: bool,
    run: RunSettings,
    event_reward_priority: [EventPriority; 5],
}

impl SugarSettings {
    pub fn controls(&self) -> &ControlValues {
        &self.controls
    }
    pub fn equipment(&self) -> &EquipmentChoices {
        &self.equipment
    }
    pub fn season(&self) -> &SeasonSettings {
        &self.season
    }
    pub fn run(&self) -> &RunSettings {
        &self.run
    }
    pub fn mode_choices(&self) -> [u8; 2] {
        self.mode_choices
    }
    pub fn event_preferences(&self) -> &BTreeMap<String, Vec<String>> {
        &self.event_preferences
    }
    pub fn event_reward_priority(&self) -> &[EventPriority; 5] {
        &self.event_reward_priority
    }

    pub fn defaults(catalog: &SettingsCatalog<'_>) -> Result<Self> {
        let Some(Asset::SettingsImport(seed)) = catalog.assets.entries.get("settings-import.json")
        else {
            return Err(SettingsError::Asset("settings-import.json"));
        };
        // Seed only a new profile. An empty saved order requests dynamic scoring.
        let mut settings = Self::from_legacy(&json!(seed), catalog)?;
        settings.run.destiny_priority = catalog.recommended_destinies();
        Ok(settings)
    }

    /// Apply fresh farming goals while retaining the player's resource controls.
    pub fn recommended_build(&self, catalog: &SettingsCatalog<'_>, id: &str) -> Result<Self> {
        let plan = recommended_catalog()
            .builds
            .iter()
            .find(|row| row.id == id)
            .ok_or(SettingsError::Invalid("推荐方案"))?;
        let zero = plan.mode == "零式";
        let mode = usize::from(zero);
        // S5 uses the live season entrance for 天幕, which has no Zero map slot.
        let map = if zero {
            catalog
                .assets
                .entry()
                .maps
                .iter()
                .position(|row| row["name"] == plan.map)
                .ok_or(SettingsError::Asset("推荐方案地图"))?
                + 1
        } else {
            0
        };
        let mut draft = self.record(false);
        let values = &mut draft["values"];
        for field in [3, 17] {
            values[format!("c{field}")] = json!(false);
        }
        for (field, slot) in EQUIP.into_iter().zip([
            crate::GearSlot::Weapon,
            crate::GearSlot::Armor,
            crate::GearSlot::Accessory,
        ]) {
            let choices = plan.equipment_choices.by_slot(slot);
            values[format!("c{}", field.enabled)] = json!(!choices.is_empty());
            values[format!("c{}", field.strict)] = json!(u8::from(!choices.is_empty()));
        }
        values["c19"] = json!(1);
        values["c20"] = json!(true);
        values["c21"] = json!(plan.memory);
        values["c22"] = json!(mode);
        values["c23"] = json!(self.mode_choices[mode]);
        values["c40"] = json!(map);
        values["c42"] = json!(5);
        draft["equipmentChoices"] = json!(plan.equipment_choices);
        draft["seasonOptions"] = json!({
            "season":5, "memory":plan.memory, "memoryStrict":true,
            "mask":0, "maskStrict":self.season.mask_strict, "codexSeason":5,
            "useCurrentDifficulty":self.season.use_current_difficulty,
            "targetEnabled":{"engraving":false,"mask":false,"memory":true}
        });
        draft["eventPreferences"] = json!({});
        draft["eventCombat"] = json!(false);
        draft["eventRewardPriority"] = json!(EventPriority::DEFAULT);
        let run = &self.run;
        draft["runOptions"] = json!(RunSettings {
            auto_character: Some(plan.character),
            formation_members: run.known_formation_members(),
            game_preset_code: Some(plan.game_preset_code.clone()),
            destiny_priority: catalog.recommended_destinies(),
            continue_after_qualified: true,
            save_cleared_runs: run.save_cleared_runs,
            safe_meditation: run.safe_meditation,
            meditation_minimum: run.meditation_minimum,
            claim_extra_rewards: run.claim_extra_rewards,
            shop_refresh_limit: run.shop_refresh_limit,
            shop_refresh_minimum: run.shop_refresh_minimum,
            shop_removal_limit: run.shop_removal_limit,
            shop_removal_minimum: run.shop_removal_minimum,
            skip_removal_when_no_preset: run.skip_removal_when_no_preset,
            recognition_locale: run.recognition_locale,
            debug: run.debug,
            action_evidence: run.action_evidence,
            evidence_rounds: run.evidence_rounds,
            event_evidence: run.event_evidence,
            flash_evidence: run.flash_evidence,
            shop_evidence_gear: run.shop_evidence_gear,
            shop_evidence_cards: run.shop_evidence_cards,
            collection_targets: run.collection_targets.clone(),
            collection_missing_only: run.collection_missing_only,
            ..Default::default()
        });
        let settings = Self::from_record(&draft, catalog, false)?;
        settings.compile(catalog, false)?;
        Ok(settings)
    }

    pub fn with_profile_details(
        mut self,
        character: Option<crate::entry::CultivationTarget>,
        game_preset_code: Option<&str>,
    ) -> Result<Self> {
        if self.run.registered_formation() && character.is_none() {
            return Err(SettingsError::Invalid("请为已登记的编队选择培养角色"));
        }
        if self.run.auto_character != character {
            self.run.formation_slot = None;
        }
        self.run.auto_character = character;
        self.run.formation_slot = self.run.cultivation_slot();
        self.run.game_preset_code = options::game_preset_code(game_preset_code)?;
        Ok(self)
    }

    pub fn decode_active(raw: &[u8], catalog: &SettingsCatalog<'_>) -> Result<Self> {
        Self::from_record(&decode_json(raw)?, catalog, false)
    }

    pub fn migrate_legacy(raw: &[u8], catalog: &SettingsCatalog<'_>) -> Result<Self> {
        Self::from_legacy(&decode_json(raw)?, catalog)
    }

    fn from_legacy(raw: &Value, catalog: &SettingsCatalog<'_>) -> Result<Self> {
        let saved = object(raw, "legacy values")?;
        let mut controls = Map::new();
        for (offset, control) in catalog.controls.iter().enumerate() {
            let i = offset + 1;
            let key = format!("c{i}");
            let checkbox = control.default_checked.is_some();
            let prefix = if checkbox {
                "CheckBoxGroup_"
            } else {
                "ComboBox_"
            };
            let value = saved
                .get(&format!("{prefix}{key}"))
                .or_else(|| saved.get(&key))
                .or_else(|| saved.get(&control.name))
                .filter(|value| !value.is_null())
                .ok_or(SettingsError::MissingControl(i))?;
            let value = if checkbox && !value.is_boolean() {
                if value.as_f64() == Some(0.0) || value == "0" {
                    Value::Bool(true)
                } else if value == "" {
                    Value::Bool(false)
                } else {
                    return Err(SettingsError::InvalidControl(i));
                }
            } else {
                value.clone()
            };
            controls.insert(key, value);
        }
        let controls = ControlValues::read(&Value::Object(controls), catalog)?;
        let mut choices = [0; 2];
        choices[usize::from(controls.index(22))] = controls.index(23);
        Self::from_record(
            &json!({"version":1,"values":controls.root(),"modeChoices":choices}),
            catalog,
            false,
        )
    }

    pub fn encode_active(&self) -> Result<Vec<u8>> {
        encode_json(&self.record(false))
    }

    fn from_record(raw: &Value, catalog: &SettingsCatalog<'_>, profile: bool) -> Result<Self> {
        let object = object(raw, "record")?;
        if profile
            && (object.len() != PROFILE_FIELDS.len()
                || !PROFILE_FIELDS.iter().all(|key| object.contains_key(*key)))
        {
            return Err(SettingsError::Invalid("profile fields"));
        }
        if raw["version"] != 1 {
            return Err(SettingsError::Invalid("version"));
        }
        let mut controls = ControlValues::read(&raw["values"], catalog)?;
        let choices = raw["modeChoices"]
            .as_array()
            .filter(|list| list.len() == 2)
            .ok_or(SettingsError::Invalid("modeChoices"))?;
        let mode_choices = [
            decimal(&choices[0], "modeChoices")?,
            decimal(&choices[1], "modeChoices")?,
        ];
        if mode_choices[0] > 10
            || mode_choices[1] > 3
            || mode_choices[usize::from(controls.index(22))] != controls.index(23)
        {
            return Err(SettingsError::Invalid("modeChoices"));
        }
        let equipment =
            EquipmentChoices::read(object.get("equipmentChoices"), &mut controls, catalog)?;
        let season = SeasonSettings::read(object.get("seasonOptions"), &mut controls, catalog)?;
        let preference_version = object
            .get("eventPreferencesVersion")
            .map_or(Some(1), Value::as_u64)
            .filter(|n| matches!(n, 1 | 2))
            .ok_or(SettingsError::Invalid("eventPreferencesVersion"))?;
        let event_preferences = parse_events(
            object.get("eventPreferences"),
            preference_version == 1,
            catalog.events,
        )?;
        let event_combat = object
            .get("eventCombat")
            .map_or(Some(false), Value::as_bool)
            .ok_or(SettingsError::Invalid("eventCombat"))?;
        let event_reward_priority =
            if let Some(order) = object.get("eventRewardPriority").filter(|v| !v.is_null()) {
                let order: [EventPriority; 5] = serde_json::from_value(order.clone())
                    .map_err(|_| SettingsError::Invalid("eventRewardPriority"))?;
                if !distinct(&order) {
                    return Err(SettingsError::Invalid("eventRewardPriority"));
                }
                order
            } else {
                EventPriority::DEFAULT
            };
        let run = RunSettings::read(object.get("runOptions"), catalog)?;
        let primary = catalog.primary_card(&controls)?;
        if run.neutral_card_goals.iter().any(|row| row.name == primary) {
            return Err(SettingsError::Invalid("duplicate neutral card target"));
        }
        if run.opening_event == OpeningEvent::NeutralCard
            && (!controls.flag(3)
                || !catalog
                    .neutral
                    .configured
                    .get(primary)
                    .is_some_and(|card| card.rarity.opening_drop()))
        {
            return Err(SettingsError::Invalid(
                "opening requires a rare or legendary neutral card target",
            ));
        }
        Ok(Self {
            controls,
            mode_choices,
            equipment,
            season,
            event_preferences,
            event_combat,
            run,
            event_reward_priority,
        })
    }

    fn record(&self, exporting: bool) -> Value {
        let mut run = serde_json::to_value(&self.run).expect("typed run settings serialize");
        if exporting && let Some(run) = run.as_object_mut() {
            for key in [
                "collectionMode",
                "collectionMissingOnly",
                "collectionTargets",
            ] {
                run.remove(key);
            }
        }
        let mut season = json!(self.season);
        // Older readers reject unknown fields. Drop only the lossless pair.
        if self.season.mask_strict == self.season.memory_strict
            && self.season.mask_strict == (self.controls.index(19) == 1)
            && let Some(options) = season.as_object_mut()
        {
            options.remove("maskStrict");
            options.remove("memoryStrict");
        }
        json!({"version":1,"values":self.controls.root(),"modeChoices":self.mode_choices.map(|v|v.to_string()),
            "equipmentChoices":self.equipment,"seasonOptions":season,
            "eventPreferences":self.event_preferences,"eventPreferencesVersion":2,
            "eventCombat":self.event_combat,"runOptions":run,"eventRewardPriority":self.event_reward_priority})
    }
}

fn parse_events(
    raw: Option<&Value>,
    legacy: bool,
    catalog: &Events,
) -> Result<BTreeMap<String, Vec<String>>> {
    let Some(raw) = raw else {
        return Ok(BTreeMap::new());
    };
    let raw = object(raw, "eventPreferences")?;
    let mut current = BTreeMap::new();
    for (key, selected) in raw {
        let selected: Vec<String> = serde_json::from_value(selected.clone())
            .map_err(|_| SettingsError::Invalid("eventPreferences"))?;
        if !distinct(&selected) {
            return Err(SettingsError::Invalid("eventPreferences"));
        }
        if let Some(retired) = catalog.retired_preferences.get(key) {
            if !selected.iter().all(|choice| {
                retired
                    .as_array()
                    .is_some_and(|values| values.iter().any(|value| value == choice))
            }) {
                return Err(SettingsError::Invalid("retired eventPreferences"));
            }
        } else if legacy {
            let rules = catalog
                .legacy_preferences
                .get(key)
                .and_then(Value::as_array)
                .ok_or(SettingsError::Invalid("legacy eventPreferences"))?;
            if !selected.iter().all(|choice| {
                rules
                    .iter()
                    .any(|rule| rule["options"].get(choice).is_some())
            }) {
                return Err(SettingsError::Invalid("legacy event option"));
            }
            for rule in rules {
                let event = rule["event"]
                    .as_str()
                    .ok_or(SettingsError::Asset("legacy preferences"))?;
                let choices: Vec<_> = selected
                    .iter()
                    .filter_map(|old| rule["options"][old].as_str().map(str::to_owned))
                    .collect();
                if !choices.is_empty() {
                    current.insert(event.to_owned(), choices);
                }
            }
        } else {
            current.insert(key.clone(), selected);
        }
    }
    for (event, alternatives) in &current {
        let options = catalog
            .events
            .iter()
            .find(|row| row["id"] == *event)
            .and_then(|row| row["options"].as_array())
            .ok_or(SettingsError::Invalid("event stage"))?;
        if !distinct(alternatives)
            || !alternatives
                .iter()
                .all(|choice| options.iter().any(|option| option["id"] == *choice))
        {
            return Err(SettingsError::Invalid("event option"));
        }
    }
    current.retain(|_, options| !options.is_empty());
    Ok(current)
}

fn object<'a>(value: &'a Value, field: &'static str) -> Result<&'a Map<String, Value>> {
    value.as_object().ok_or(SettingsError::Invalid(field))
}
fn distinct<T: Ord>(values: &[T]) -> bool {
    values.iter().collect::<BTreeSet<_>>().len() == values.len()
}
fn decimal(value: &Value, field: &'static str) -> Result<u8> {
    value
        .as_u64()
        .and_then(|n| n.try_into().ok())
        .or_else(|| {
            let text = value.as_str()?;
            (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
                .then(|| text.parse().ok())
                .flatten()
        })
        .ok_or(SettingsError::Invalid(field))
}
fn row_name(row: &Value) -> Option<&str> {
    row.as_str().or_else(|| row.get(0)?.as_str())
}
fn table<'a>(reference: &'a BTreeMap<String, Value>, name: &'static str) -> Result<&'a [Value]> {
    reference
        .get(name)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or(SettingsError::Asset(name))
}
fn decode_json(raw: &[u8]) -> Result<Value> {
    if raw.len() > DATA_LIMIT {
        return Err(SettingsError::TooLarge);
    }
    serde_json::from_slice(raw).map_err(|_| SettingsError::InvalidJson)
}
fn encode_json(value: &Value) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value).map_err(|_| SettingsError::InvalidJson)?;
    if bytes.len() > DATA_LIMIT {
        return Err(SettingsError::TooLarge);
    }
    Ok(bytes)
}
