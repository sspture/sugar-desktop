use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub type DataMap = BTreeMap<String, Value>;

macro_rules! records {
    ($($type:ident { $($(#[$meta:meta])* $field:ident: $kind:ty),* $(,)? })*) => {
        $(
            #[derive(Debug, Serialize, Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            pub struct $type { $($(#[$meta])* pub $field: $kind,)* }
        )*
    }
}

records! {
    Scenes {
        manual_probes: Vec<String>, probe_source_sha256: String, probe_names: Vec<String>,
        scene_checks: Vec<SceneCheck>, predicate_groups: BTreeMap<String, ColorGroup>,
        source_precision: Precision, model_probes: BTreeMap<String, ModelProbe>,
        helper_conditions: BTreeMap<String, Helper>, color_groups: BTreeMap<String, ColorGroup>,
        sample_size: [u32; 2], static_only: bool, color_order: DataMap, manual_probe_sources: DataMap,
        captions: DataMap, probe_source: String, page_ids: DataMap, point_ids: DataMap,
        missing_predicates: DataMap,
    }
    Precision {
        base: f64, up: f64, down: f64, full_base: f64, full_up: f64,
        full_down: f64, high_base: f64, high_up: f64, high_down: f64, source_lines: Vec<u32>,
    }
    ModelProbe { model: String, threshold: f64, source_line: u32 }
    Helper { params: Value, condition: Value, source_line: u32 }
    Entry {
        list_labels: Vec<Value>, orb_fees: DataMap, orb_currency: Vec<Value>, map_models: DataMap,
        elements: Vec<Value>, fees: DataMap, icons: Vec<Value>, element_models: DataMap,
        maps: Vec<Value>, digits: DataMap, patterns: BTreeMap<String, Vec<Value>>, season: Vec<Value>,
        workshop_digits: Vec<Value>, season_pt: Vec<Value>, season_refresh: DataMap,
        codex_choice: DataMap, codex_affixes: DataMap,
    }
    Models { files: DataMap, groups: Vec<Value> }
    Objects {
        removal_complete: DataMap, events: Vec<Value>, memories: Vec<Value>, removal_skip: DataMap,
        removal_partial: DataMap, messenger_options: Vec<Value>, aliases: DataMap, schema: u32,
        gear_recommendation: DataMap, equipment: Vec<Value>, workshop_entries: Vec<Value>,
        collection_coverage: DataMap,
    }
    Reference { controls: Vec<Value>, unresolved_source_tables: DataMap, version: String,
        source_sha256: String, points: DataMap, data: DataMap,
    }
    Routes { profiles: DataMap, nodes: Vec<Value>, reward_badges: Vec<RouteBadge> }
    PrivateScenes {
        clinic_anchors: Vec<Value>, clinic_title: Vec<Value>, removal_patterns: DataMap,
        disputed_probes: DataMap, clinic_currency: Vec<Value>, flash_effect_caption: DataMap,
        divine_caption_points: Vec<Value>, clinic_warning: Vec<Value>, clinic_cost_rows: Vec<Value>,
        conversion_caption_points: Vec<Value>, mask_flow: DataMap, gear_engraving_flow: DataMap,
        clinic_currency_cloud: Vec<Value>, safety_shop_title: DataMap, safety_rest_unavailable: DataMap,
        safety_gold_flash: DataMap, equipment_slots: DataMap, team_storage: DataMap, dice_flow: DataMap,
        event_selection: DataMap,
        // The pinned replay archive contains additional fields that are absent in national builds.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clinic_title_t_w: Vec<Value>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clinic_warning_t_w: Vec<Value>,
        s5_child_event: DataMap,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        safety_exit_text: Option<Value>,
    }
    EquipmentIcons { groups: Vec<Value>, captured_names: Vec<Value> }
    Desire {
        buttons: Vec<Value>, types: Vec<Value>, pages: Vec<Value>, levels: Vec<Value>,
        inherit_levels: Vec<Value>, tags: Vec<Value>, new_badge: Vec<Value>, event_badge: Vec<Value>,
        refresh_label: Vec<Value>, refresh_count: Vec<Value>, refresh_suffix: Vec<Value>,
        route_badge: Vec<Value>, card_tags: Vec<Value>, receipt_close: Vec<Value>,
        card_names: Vec<Value>, combo_tags: Vec<Value>,
    }
    Events {
        version: u32, categories: Vec<Value>, events: Vec<Value>, bindings: DataMap,
        legacy_preferences: DataMap, retired_preferences: DataMap, chains: Vec<Value>,
        next_stages: DataMap, transitions: Vec<Value>, equipment_labels: DataMap, title_calibration: DataMap,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        declaration_rewards: BTreeMap<String, Vec<String>>,
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteBadge {
    pub glyphs: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bottom_glyphs: Vec<Value>,
    pub rewards: Vec<String>,
    #[serde(flatten)]
    pub metadata: DataMap,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorPoint {
    pub raw_color: String,
    #[serde(rename = "rawXY", default, skip_serializing_if = "Option::is_none")]
    pub raw_xy: Option<[i32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_offset: Option<[i32; 2]>,
    #[serde(flatten)]
    pub metadata: DataMap,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorGroup {
    pub count: usize,
    pub points: Vec<ColorPoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(flatten)]
    pub metadata: DataMap,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneCheck {
    #[serde(rename = "pageId")]
    pub page_id: u16,
    pub page: String,
    pub condition: Value,
    pub source_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<bool>,
    #[serde(flatten)]
    pub metadata: DataMap,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destiny {
    pub id: String,
    #[serde(rename = "nameTW", default, skip_serializing_if = "String::is_empty")]
    pub name_tw: String,
    #[serde(rename = "effectCN")]
    pub effect_cn: String,
    #[serde(rename = "effectTW", default, skip_serializing_if = "String::is_empty")]
    pub effect_tw: String,
    pub tags: Vec<Value>,
    pub penalty: bool,
}

records! {
    MaskEffect { locale: String, family: String, name: String, bits: String, count: usize, sha256: String }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Control {
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_checked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equipment: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_groups: Option<Value>,
}
