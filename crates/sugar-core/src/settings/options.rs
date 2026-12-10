use super::{
    ControlValues, Result, SettingsCatalog, SettingsError, decimal, distinct, object, table,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

macro_rules! choice {
    ($ty:ident, $default:ident, $($variant:ident = $value:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        pub enum $ty { $(#[serde(rename = $value)] $variant),+ }
        impl Default for $ty { fn default() -> Self { Self::$default } }
    };
}

choice!(
    Locale,
    Simplified,
    Simplified = "zh-CN",
    Traditional = "zh-TW"
);
choice!(
    OpeningEvent,
    Auto,
    Auto = "auto",
    First = "first",
    RemoveTwo = "remove-two",
    NeutralCard = "neutral-card"
);
choice!(
    OctopusExit,
    ByChapter,
    ByChapter = "",
    Direct = "direct",
    Safe = "safe"
);
choice!(
    CollectionTarget,
    Events,
    Events = "events",
    Equipment = "equipment"
);
choice!(
    EventPriority,
    Copy,
    Copy = "copy",
    Remove = "remove",
    Credits = "credits",
    Flash = "flash",
    Reflash = "reflash"
);
choice!(
    S3RouteMode,
    Efficiency,
    Efficiency = "efficiency",
    Custom = "custom"
);
choice!(GoalAction, Continue, Continue = "continue", Pause = "pause");
choice!(StageStyle, Fixed, Fixed = "fixed", Stages = "stages");
choice!(RewardOrder, Order, Order = "order", Target = "target");
choice!(
    ShopOrder,
    Removal,
    Removal = "removal",
    Strict = "strict",
    Gear = "gear"
);
choice!(
    ServiceTiming,
    Normal,
    Normal = "normal",
    AfterWaypoint = "after-waypoint",
    Off = "off"
);
choice!(
    S3Stage,
    PrepareOctopus,
    PrepareOctopus = "prepareOctopus",
    HuntOctopus = "huntOctopus",
    ShopAndHunt = "shopAndHunt",
    Engraving = "engraving",
    Mask = "mask",
    Finish = "finish"
);
choice!(
    DesireType,
    Explore,
    Explore = "探寻",
    Control = "控制",
    Possession = "占有",
    Survival = "生存"
);
choice!(
    SavedBoss,
    Auto,
    Auto = "auto",
    JudgmentSeraph = "nb_en_00734",
    Valteloti = "nb_en_00735"
);
choice!(
    AffixFamily,
    Tyrant,
    Tyrant = "tyrant",
    Elite = "elite",
    Disease = "disease",
    Loss = "loss",
    Decay = "decay",
    Rage = "rage",
    Armor = "armor",
    Revenge = "revenge",
    Careless = "careless",
    Anxiety = "anxiety"
);

impl EventPriority {
    pub(super) const DEFAULT: [Self; 5] = [
        Self::Copy,
        Self::Remove,
        Self::Credits,
        Self::Flash,
        Self::Reflash,
    ];
}
impl DesireType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Explore => "探寻",
            Self::Control => "控制",
            Self::Possession => "占有",
            Self::Survival => "生存",
        }
    }
}
impl Locale {
    pub fn code(self) -> &'static str {
        match self {
            Self::Simplified => "zh-CN",
            Self::Traditional => "zh-TW",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NeutralCardGoal {
    pub name: String,
    pub count: u8,
    pub required: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RunSettings {
    pub route_priority: Vec<u8>,
    pub opening_event: OpeningEvent,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub neutral_card_goals: Vec<NeutralCardGoal>,
    pub destiny_priority: Vec<String>,
    pub event_remove_goal: u64,
    pub event_copy_goal: u64,
    pub continue_after_qualified: bool,
    pub save_cleared_runs: bool,
    pub safe_meditation: bool,
    pub meditation_minimum: u64,
    pub claim_extra_rewards: bool,
    pub shop_refresh_limit: bool,
    pub shop_refresh_minimum: u64,
    pub shop_removal_limit: bool,
    pub shop_removal_minimum: u64,
    pub debug: bool,
    pub action_evidence: bool,
    pub skip_removal_when_no_preset: bool,
    pub octopus_retry: bool,
    pub octopus_missing_first_floor: bool,
    pub octopus_exit_mode: OctopusExit,
    pub collection_mode: bool,
    pub collection_missing_only: bool,
    pub collection_targets: Vec<CollectionTarget>,
    pub allow_god_codex: bool,
    pub recognition_locale: Locale,
    pub shop_evidence_gear: bool,
    pub shop_evidence_cards: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_rounds: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_evidence: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flash_evidence: Option<bool>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub codex_affix_exclusions: BTreeMap<AffixFamily, u8>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub season_affix_exclusions: BTreeMap<AffixFamily, u8>,
}

impl Default for RunSettings {
    fn default() -> Self {
        Self {
            route_priority: Vec::new(),
            opening_event: OpeningEvent::Auto,
            neutral_card_goals: Vec::new(),
            destiny_priority: Vec::new(),
            event_remove_goal: 0,
            event_copy_goal: 0,
            continue_after_qualified: false,
            save_cleared_runs: false,
            safe_meditation: false,
            meditation_minimum: 0,
            claim_extra_rewards: false,
            shop_refresh_limit: false,
            shop_refresh_minimum: 0,
            shop_removal_limit: false,
            shop_removal_minimum: 0,
            debug: false,
            action_evidence: false,
            skip_removal_when_no_preset: false,
            octopus_retry: false,
            octopus_missing_first_floor: false,
            octopus_exit_mode: OctopusExit::ByChapter,
            collection_mode: false,
            collection_missing_only: true,
            collection_targets: vec![CollectionTarget::Events, CollectionTarget::Equipment],
            allow_god_codex: false,
            recognition_locale: Locale::Simplified,
            shop_evidence_gear: true,
            shop_evidence_cards: true,
            evidence_rounds: None,
            event_evidence: None,
            flash_evidence: None,
            codex_affix_exclusions: BTreeMap::new(),
            season_affix_exclusions: BTreeMap::new(),
        }
    }
}

impl RunSettings {
    pub(super) fn clear_collection(&mut self) {
        self.collection_mode = false;
        self.collection_missing_only = true;
        self.collection_targets = vec![CollectionTarget::Events, CollectionTarget::Equipment];
    }

    pub(super) fn read(raw: Option<&Value>, catalog: &SettingsCatalog<'_>) -> Result<Self> {
        let Some(raw) = raw.filter(|value| !value.is_null()) else {
            return Ok(Self::default());
        };
        let mut raw = object(raw, "runOptions")?.clone();
        if !raw.contains_key("routePriority") {
            return Err(SettingsError::Invalid("routePriority"));
        }
        for retired in ["recognitionProtection", "diceReroll", "codexMinimumPt"] {
            raw.remove(retired);
        }
        for field in ["eventEvidence", "flashEvidence", "evidenceRounds"] {
            if raw.get(field).is_some_and(Value::is_null) {
                return Err(SettingsError::Invalid(field));
            }
        }
        for field in ["codexAffixExclusions", "seasonAffixExclusions"] {
            if let Some(value) = raw.remove(field) {
                raw.insert(field.into(), clean_exclusions(&value));
            }
        }
        let mut options: Self = serde_json::from_value(Value::Object(raw))
            .map_err(|_| SettingsError::Invalid("runOptions"))?;
        check_order(&options.route_priority)?;
        let neutral_names: Vec<_> = options
            .neutral_card_goals
            .iter()
            .map(|row| row.name.as_str())
            .collect();
        if !distinct(&neutral_names)
            || options
                .neutral_card_goals
                .iter()
                .any(|row| !(1..=4).contains(&row.count) || !catalog.neutral.contains(&row.name))
        {
            return Err(SettingsError::Invalid("neutralCardGoals"));
        }
        if !distinct(&options.destiny_priority)
            || options
                .destiny_priority
                .iter()
                .any(|name| !catalog.destiny_names.contains(name.as_str()))
        {
            return Err(SettingsError::Invalid("destinyPriority"));
        }
        options
            .destiny_priority
            .retain(|name| catalog.opening_destinies.contains(name.as_str()));
        if options.collection_targets.is_empty() || !distinct(&options.collection_targets) {
            return Err(SettingsError::Invalid("collectionTargets"));
        }
        if options.event_remove_goal > (1 << 53) - 1 || options.event_copy_goal > (1 << 53) - 1 {
            return Err(SettingsError::Invalid("event quotas"));
        }
        if options.evidence_rounds.is_some_and(|rounds| rounds > 10) {
            return Err(SettingsError::Invalid("evidenceRounds"));
        }
        Ok(options)
    }
}

fn clean_exclusions(input: &Value) -> Value {
    let limits = [
        ("tyrant", 4),
        ("elite", 4),
        ("disease", 4),
        ("loss", 4),
        ("decay", 3),
        ("rage", 2),
        ("armor", 2),
        ("revenge", 2),
        ("careless", 1),
        ("anxiety", 1),
    ];
    let filtered = limits
        .into_iter()
        .filter_map(|(name, max)| {
            let value = input.get(name)?.as_u64()?;
            (1..=max)
                .contains(&value)
                .then_some((name.into(), json!(value)))
        })
        .collect();
    Value::Object(filtered)
}

pub(super) fn check_order(values: &[u8]) -> Result<()> {
    if values.len() > 8 || values.iter().any(|&value| value > 7) || !distinct(values) {
        Err(SettingsError::Invalid("route priorities"))
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct S3Policy {
    pub route_style: StageStyle,
    pub stage_routes: BTreeMap<S3Stage, Vec<u8>>,
    pub reward_priority: RewardOrder,
    pub floor1_minimum: i8,
    pub waypoint2_minimum: i8,
    pub waypoint2_octopus_exception: bool,
    pub shop_order: ShopOrder,
    pub opening_messenger_first: bool,
    pub shop_removal_timing: ServiceTiming,
    pub meditation_timing: ServiceTiming,
}

impl Default for S3Policy {
    fn default() -> Self {
        Self {
            route_style: StageStyle::Fixed,
            stage_routes: BTreeMap::new(),
            reward_priority: RewardOrder::Order,
            floor1_minimum: 0,
            waypoint2_minimum: 0,
            waypoint2_octopus_exception: true,
            shop_order: ShopOrder::Removal,
            opening_messenger_first: false,
            shop_removal_timing: ServiceTiming::Normal,
            meditation_timing: ServiceTiming::Normal,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct S3Settings {
    pub gear: [String; 3],
    pub mask: String,
    pub marks: [String; 2],
    #[serde(default)]
    pub farm_octopus: bool,
    #[serde(default)]
    pub on_goal: GoalAction,
    #[serde(default)]
    pub route_mode: S3RouteMode,
    #[serde(default)]
    pub simple_mode: bool,
    pub gear_strict: [bool; 3],
    pub mark_strict: [bool; 2],
    #[serde(flatten)]
    pub policy: S3Policy,
}

const MASK: &[&str] = &[
    "",
    "丢牌增伤",
    "丢安息牌",
    "击伤推迟",
    "移攻击牌",
    "堆墓增伤",
    "冲击波",
    "死亡烙印",
    "抽攻击士气",
    "生成后增伤",
    "抽攻击合击",
    "防御脆弱",
    "防御反击",
    "痛苦增伤",
    "手牌攻击增伤",
    "护盾反击",
    "弹药伤害恢复",
    "伤害标记",
    "弹药持续增伤",
    "弃牌痛苦",
    "治愈行动迟缓",
];
const MARK: &[&str] = &[
    "",
    "自身增伤",
    "被丢启动",
    "丟安息牌",
    "移面具牌",
    "己方增伤",
    "光之庇佑",
    "计数一减费",
    "反击波动",
    "每光刻护盾",
    "每光刻反击",
    "每光刻标记",
    "感应减费",
    "光刻全体痛苦",
    "击破减费",
    "每光刻增伤",
    "感应变费",
    "计数减士气",
    "光五脆弱抽牌",
    "消耗后痛苦",
    "光四消耗增伤",
    "抽迅捷",
    "光之祝福",
    "光三推迟",
    "零费增伤",
    "堆墓百分百",
    "弃牌每暗刻增伤",
    "抽攻击共鸣",
    "每暗刻共鸣",
    "暗四安息增伤",
    "暗三启动",
    "每暗刻增伤",
    "暗五丢攻击连击",
    "暗五连击",
    "弃牌堆回攻击",
    "被丢减费",
    "共鸣连击",
    "生成过载增伤",
    "暗刻全体痛苦",
];
const S3_KEYS: &[&str] = &[
    "gear",
    "mask",
    "marks",
    "farmOctopus",
    "onGoal",
    "routeMode",
    "simpleMode",
    "gearStrict",
    "markStrict",
    "routeStyle",
    "stageRoutes",
    "rewardPriority",
    "floor1Minimum",
    "waypoint2Minimum",
    "waypoint2OctopusException",
    "shopOrder",
    "openingMessengerFirst",
    "shopRemovalTiming",
    "meditationTiming",
    "floor1Retry",
    "waypoint2Retry",
    "shopGearFirst",
];

impl S3Settings {
    fn read(
        raw: Option<&Value>,
        values: &ControlValues,
        mask_index: u8,
        catalog: &SettingsCatalog<'_>,
    ) -> Result<Self> {
        let defaults;
        let mut raw = if let Some(raw) = raw.filter(|value| !value.is_null()) {
            object(raw, "s3")?.clone()
        } else {
            let gear = table(catalog.reference, "卡厄思装备刻印集")?
                .get(usize::from(values.index(18)))
                .ok_or(SettingsError::Asset("legacy gear mark"))?;
            let (label, accepted, count) = if gear.is_object() {
                (&gear["1"], &gear["2"], &gear["3"])
            } else {
                (&gear[0], &gear[1], &gear[2])
            };
            let label = label
                .as_str()
                .ok_or(SettingsError::Asset("legacy engraving label"))?;
            let count = count
                .as_u64()
                .ok_or(SettingsError::Asset("legacy mark count"))? as usize;
            let mut gear = accepted
                .as_array()
                .filter(|values| !values.is_empty())
                .cloned()
                .unwrap_or_else(|| vec![json!(label); count]);
            if gear.len() != count {
                gear.clear();
            }
            gear.resize(3, json!(""));
            let mask = table(catalog.reference, "卡厄思赛季力量集")?
                .get(usize::from(mask_index))
                .ok_or(SettingsError::Asset("legacy mask"))?;
            defaults = json!({"gear":gear,"mask":mask[0],"marks":mask[1][1]});
            object(&defaults, "s3")?.clone()
        };
        if raw.keys().any(|key| !S3_KEYS.contains(&key.as_str())) {
            return Err(SettingsError::Invalid("s3"));
        }
        for (field, value) in [
            ("gearStrict", json!(vec![values.index(16) == 1; 3])),
            ("markStrict", json!(vec![values.index(19) == 1; 2])),
        ] {
            raw.entry(field).or_insert(value);
        }
        for (old, new, enabled) in [
            ("floor1Retry", "floor1Minimum", json!(-1)),
            ("waypoint2Retry", "waypoint2Minimum", json!(-1)),
            ("shopGearFirst", "shopOrder", json!("strict")),
        ] {
            if let Some(value) = raw.remove(old)
                && value
                    .as_bool()
                    .ok_or(SettingsError::Invalid("legacy S3 policy"))?
            {
                raw.entry(new).or_insert(enabled);
            }
        }
        let output: Self =
            serde_json::from_value(Value::Object(raw)).map_err(|_| SettingsError::Invalid("s3"))?;
        if !output
            .gear
            .iter()
            .all(|v| crate::season_s3::valid_engraving(v.as_str()))
            || !MASK.contains(&output.mask.as_str())
            || !output.marks.iter().all(|v| MARK.contains(&v.as_str()))
        {
            return Err(SettingsError::Invalid("S3 targets"));
        }
        if !(-1..=3).contains(&output.policy.floor1_minimum)
            || !(-1..=3).contains(&output.policy.waypoint2_minimum)
            || output.policy.meditation_timing == ServiceTiming::Off
        {
            return Err(SettingsError::Invalid("S3 policy"));
        }
        for order in output.policy.stage_routes.values() {
            check_order(order)?;
        }
        Ok(output)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetEnabled {
    pub engraving: bool,
    pub mask: bool,
    pub memory: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabooTarget {
    pub card: String,
    pub count: u8,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeasonSettings {
    pub season: u8,
    pub mask: u8,
    pub memory: u8,
    #[serde(default = "yes")]
    pub use_current_difficulty: bool,
    #[serde(default = "yes")]
    pub use_remembered_attribute: bool,
    #[serde(default)]
    pub engraving_events_first: bool,
    pub route_priority: BTreeMap<u8, Vec<u8>>,
    pub s3: S3Settings,
    #[serde(default)]
    pub desire_types: Vec<DesireType>,
    #[serde(default)]
    pub desire_cards: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub desire_inheritance: Vec<DesireType>,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub desire_base_first: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_enabled: Option<TargetEnabled>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_season: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s1_taboo: Option<TabooTarget>,
    #[serde(default)]
    pub s5_boss: SavedBoss,
}

const S3_INDICES: &[u8] = &[0, 1, 2, 3, 4, 5, 15, 16];
const S5_INDICES: &[u8] = &[6, 7, 8, 9, 10, 11, 12, 13, 17, 18, 19, 14];
fn yes() -> bool {
    true
}
fn is_yes(value: &bool) -> bool {
    *value
}

impl SeasonSettings {
    pub(super) fn read(
        raw: Option<&Value>,
        values: &mut ControlValues,
        catalog: &SettingsCatalog<'_>,
    ) -> Result<Self> {
        let selected = values.index(21);
        let inferred = if S5_INDICES.contains(&selected) { 5 } else { 3 };
        let default_routes = json!({"3":[],"4":[],"5":[]});
        let mut raw = if let Some(raw) = raw.filter(|value| !value.is_null()) {
            object(raw, "seasonOptions")?.clone()
        } else {
            Map::from_iter([
                ("season".into(), json!(inferred)),
                (
                    "mask".into(),
                    json!(if inferred == 3 { selected } else { 0 }),
                ),
                (
                    "memory".into(),
                    json!(if inferred == 5 { selected } else { 6 }),
                ),
            ])
        };
        let season = decimal(raw.get("season").unwrap_or(&Value::Null), "season")?;
        let mask = decimal(raw.get("mask").unwrap_or(&Value::Null), "mask")?;
        let memory = decimal(raw.get("memory").unwrap_or(&Value::Null), "memory")?;
        if !(3..=5).contains(&season)
            || !S3_INDICES.contains(&mask)
            || !S5_INDICES.contains(&memory)
            || season == 3 && selected != mask
            || season == 5 && selected != memory
        {
            return Err(SettingsError::Invalid("season selection"));
        }
        for (key, value) in [("season", season), ("mask", mask), ("memory", memory)] {
            raw.insert(key.into(), json!(value));
        }
        raw.remove("minimumPt");
        for key in ["targetEnabled", "codexSeason", "s1Taboo"] {
            if raw.get(key).is_some_and(Value::is_null) {
                return Err(SettingsError::Invalid(key));
            }
        }
        let routes = raw.entry("routePriority").or_insert(default_routes);
        let routes = routes
            .as_object_mut()
            .ok_or(SettingsError::Invalid("season route priorities"))?;
        if !routes.contains_key("3")
            || !routes.contains_key("5")
            || routes
                .keys()
                .any(|key| !matches!(key.as_str(), "3" | "4" | "5"))
        {
            return Err(SettingsError::Invalid("season route priorities"));
        }
        routes.entry("4").or_insert(json!([]));
        let s3 = S3Settings::read(raw.get("s3"), values, mask, catalog)?;
        raw.insert("s3".into(), json!(s3));
        let mut out: Self = serde_json::from_value(Value::Object(raw))
            .map_err(|_| SettingsError::Invalid("seasonOptions"))?;
        for order in out.route_priority.values() {
            check_order(order)?;
        }
        if out
            .codex_season
            .is_some_and(|value| !(3..=5).contains(&value))
        {
            return Err(SettingsError::Invalid("codexSeason"));
        }
        if out.s1_taboo.as_ref().is_some_and(|target| {
            !(1..=2).contains(&target.count)
                || !(1..=7).any(|id| target.card == format!("card_ta_{id:05}"))
        }) {
            return Err(SettingsError::Invalid("s1Taboo"));
        }
        if !distinct(&out.desire_types)
            || !distinct(&out.desire_cards)
            || out
                .desire_cards
                .iter()
                .any(|name| desire_type(name).is_none())
        {
            return Err(SettingsError::Invalid("S4 desires"));
        }
        out.desire_cards.truncate(1);
        if let Some(kind) = out.desire_cards.first().and_then(|name| desire_type(name))
            && !out.desire_types.contains(&kind)
        {
            out.desire_types.push(kind);
        }
        if !out.desire_inheritance.is_empty()
            && (out.desire_cards.len() != 1 || out.desire_inheritance.len() != 2)
        {
            return Err(SettingsError::Invalid("desireInheritance"));
        }
        if out.memory == 14 {
            out.memory = 6;
            if let Some(targets) = &mut out.target_enabled {
                targets.memory = false;
            }
            if out.season == 5 {
                values.set_check(20, false);
            }
        }
        if values.index(21) == 14 {
            values.set_choice(21, 6);
        }
        Ok(out)
    }
}

pub(super) fn desire_type(name: &str) -> Option<DesireType> {
    Some(match name {
        "感官过载" | "收集标本" | "求知若渴" | "战后分析" | "禁忌假说" => {
            DesireType::Explore
        }
        "臣服吧" | "盲目砍杀" | "巩固权柄" | "处决叛逆" | "服从烙印" => {
            DesireType::Control
        }
        "自恋" | "统统归我" | "执念" | "黄金之巢" | "斩断尘缘" => {
            DesireType::Possession
        }
        "围猎" | "最后挣扎" | "惨烈君临" | "断尾" | "野化" => DesireType::Survival,
        _ => return None,
    })
}
