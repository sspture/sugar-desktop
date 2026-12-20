use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::platform::{DesktopPreferences, PlatformStore, PreferencesView, RunLimit, StopBasis};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sugar_assets::{Asset, Assets, Events, Objects};
use sugar_core::entry::{CultivationTarget, ordered_formation};
use sugar_core::settings::{
    ProfileId, SettingsCatalog, SettingsProfile, SettingsProfiles, SugarSettings,
    recommended_catalog,
};

const ACTIVE_LIMIT: u64 = 65_536;
const PROFILES_LIMIT: u64 = 4 * 1024 * 1024;
const PROFILE_CAPACITY: usize = 10;
const PROFILE_CODE_LIMIT: usize = 90_000;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunControls {
    cadence: u8,
    delay: u8,
    debug: bool,
    debug_recovery: bool,
}

impl From<&SugarSettings> for RunControls {
    fn from(settings: &SugarSettings) -> Self {
        Self {
            cadence: settings.controls().choice(37).unwrap_or_default(),
            delay: settings.controls().choice(33).unwrap_or_default(),
            debug: settings.run().debug,
            debug_recovery: settings.controls().checked(28).unwrap_or_default(),
        }
    }
}

impl RunControls {
    fn apply(&self, payload: &mut Value) -> Result<(), String> {
        let values = payload["values"]
            .as_object_mut()
            .ok_or("运行参数缺少控件值")?;
        values.insert("c28".into(), self.debug_recovery.into());
        values.insert("c33".into(), self.delay.into());
        values.insert("c37".into(), self.cadence.into());
        let options = payload["runOptions"]
            .as_object_mut()
            .ok_or("运行参数缺少运行选项")?;
        options.insert("debug".into(), self.debug.into());
        Ok(())
    }
}

pub(crate) struct LocalSettings {
    root: PathBuf,
    transaction: Mutex<()>,
}

impl LocalSettings {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            transaction: Mutex::new(()),
        }
    }

    pub(crate) fn active(&self, assets: &Assets) -> Result<SugarSettings, String> {
        let _transaction = self.lock()?;
        self.active_in(&SettingsCatalog::new(assets).map_err(failure)?)
    }

    pub(crate) fn bootstrap(&self, assets: &Assets) -> Result<Value, String> {
        let _transaction = self.lock()?;
        let catalog = SettingsCatalog::new(assets).map_err(failure)?;
        let mut boot = serde_json::from_str::<Value>(include_str!(concat!(
            env!("OUT_DIR"),
            "/settings-catalog.json"
        )))
        .map_err(failure)?;
        let active = encode(&self.active_in(&catalog)?)?;
        let active = active.as_object().ok_or("生效设置格式错误")?;
        let fields = boot.as_object_mut().ok_or("内置设置分类格式错误")?;
        fields.extend(active.clone());
        let roster: Vec<_> = CultivationTarget::names()
            .filter_map(CultivationTarget::from_name)
            .map(|member| {
                let aliases: BTreeSet<_> = recommended_catalog()
                    .builds
                    .iter()
                    .filter(|build| build.character == member)
                    .flat_map(|build| &build.aliases)
                    .collect();
                json!({"name":member,"job":member.job().label(),"aliases":aliases})
            })
            .collect();
        fields.insert("formationRoster".into(), json!(roster));
        if let Some(Asset::Controls(controls)) = assets.entries.get("controls.json") {
            fields.insert("controls".into(), json!(controls));
        }
        if let Some(Asset::Entry(entry)) = assets.entries.get("entry_data.json") {
            fields.insert("maps".into(), json!(entry.maps));
            fields.insert("elements".into(), json!(entry.elements));
        }
        if let Some(Asset::Routes(routes)) = assets.entries.get("route_private.json") {
            fields.insert("routeNodes".into(), json!(routes.nodes));
        }
        if let Some(Asset::OpeningDestinies(destinies)) = assets.entries.get("destiny_opening.json")
        {
            fields.insert("openingDestinies".into(), json!(destinies));
            fields.insert(
                "recommendedDestinies".into(),
                json!(catalog.recommended_destinies()),
            );
        }
        if let Some(Asset::Reference(reference)) = assets.entries.get("reference.json")
            && let Some(metadata) = reference.data.get("中立卡开局掉落")
        {
            fields.insert(
                "neutralCardMetadata".into(),
                json!(neutral_card_labels(metadata, catalog.neutral_cards())),
            );
        }
        if let Some(Asset::Events(events)) = assets.entries.get("event_catalog.json") {
            fields.insert(
                "eventCatalog".into(),
                json!({
                    "categories": events.categories, "chains": events.chains,
                    "events": events.events, "equipmentLabels": events.equipment_labels,
                }),
            );
            if let Some(Asset::Objects(objects)) = assets.entries.get("object_data.json") {
                fields.insert("eventCoverage".into(), json!(coverage(events, objects)));
            }
        }
        let (list, error) = match self.profiles_in(&catalog) {
            Ok(profiles) => (profile_list(&profiles), String::new()),
            Err(error) => (json!([]), format!("方案暂不可用：{error}")),
        };
        fields.insert("profileCapacity".into(), json!(PROFILE_CAPACITY));
        fields.insert("profileCodeLimit".into(), json!(PROFILE_CODE_LIMIT));
        fields.insert("profiles".into(), list);
        fields.insert("profilesError".into(), json!(error));
        Ok(boot)
    }

    // A recommended plan owns its stop condition only while it is active.
    // Keep it in settings.json alongside the active draft, outside personal profiles and DS1.
    fn plan_limit(&self) -> Result<Option<RunLimit>, String> {
        #[derive(Deserialize)]
        struct Active {
            #[serde(rename = "planLimit")]
            limit: Option<RunLimit>,
        }
        let Some(bytes) = read_optional(&self.root.join("settings.json"), ACTIVE_LIMIT)? else {
            return Ok(None);
        };
        Ok(serde_json::from_slice::<Active>(&bytes)
            .map_err(failure)?
            .limit)
    }

    pub(crate) fn active_for_start(
        &self,
        assets: &Assets,
        default: RunLimit,
    ) -> Result<(SugarSettings, RunLimit), String> {
        let _transaction = self.lock()?;
        let active = self.active_in(&SettingsCatalog::new(assets).map_err(failure)?)?;
        Ok((active, self.plan_limit()?.unwrap_or(default)))
    }

    pub(crate) fn preferences_view(
        &self,
        store: &PlatformStore,
    ) -> Result<PreferencesView, String> {
        let mut view = store.view()?;
        if let Some(limit) = self.plan_limit()? {
            view.preferences.set_run_limit(limit);
        }
        Ok(view)
    }

    pub(crate) fn save_preferences(
        &self,
        store: &PlatformStore,
        mut prefs: DesktopPreferences,
    ) -> Result<PreferencesView, String> {
        let _transaction = self.lock()?;
        let path = self.root.join("settings.json");
        let Some(bytes) = read_optional(&path, ACTIVE_LIMIT)? else {
            return store.save(prefs);
        };
        let mut draft: Value = serde_json::from_slice(&bytes).map_err(failure)?;
        if draft.get("planLimit").is_none() {
            return store.save(prefs);
        }
        let limit = prefs.run_limit();
        prefs.set_run_limit(store.preferences()?.run_limit());
        draft["planLimit"] = json!(limit);
        self.write_active(&serde_json::to_vec(&draft).map_err(failure)?)?;
        match store.save(prefs) {
            Ok(mut view) => {
                view.preferences.set_run_limit(limit);
                Ok(view)
            }
            Err(error) => {
                write_json_atomic(&path, &bytes)?;
                Err(error)
            }
        }
    }

    pub(crate) fn preview_icons(&self, group: &Value) -> Value {
        // The default Release build does not load game art.
        let root = if cfg!(debug_assertions) && std::env::var_os("SUGAR_DESKTOP_DATA").is_some() {
            self.root.join("ui-preview")
        } else if cfg!(feature = "catalog-art") {
            let Ok(executable) = std::env::current_exe() else {
                return json!({});
            };
            executable.with_file_name("resources").join("ui-preview")
        } else {
            return json!({});
        };
        let file = match group.as_str() {
            Some("character") => "character.json",
            Some("weapon") => "weapon.json",
            Some("armor") => "armor.json",
            Some("accessory") => "accessory.json",
            Some("rarity") => "rarity.json",
            _ => return json!({}),
        };
        if let Ok(Some(bytes)) = read_optional(&root.join(file), 4 * 1024 * 1024)
            && let Ok(icons) = serde_json::from_slice::<BTreeMap<String, String>>(&bytes)
        {
            return json!(icons);
        }
        json!({})
    }

    pub(crate) fn action(
        &self,
        assets: &Assets,
        action: &str,
        payload: Value,
    ) -> Result<Value, String> {
        let _transaction = self.lock()?;
        let catalog = SettingsCatalog::new(assets).map_err(failure)?;
        match action {
            "preview_formation" => {
                let members: [Option<CultivationTarget>; 3] =
                    serde_json::from_value(payload).map_err(failure)?;
                Ok(json!(ordered_formation(members)))
            }
            "preview_plan" => {
                if payload.get("id").is_some() {
                    let profiles = self.profiles_in(&catalog)?;
                    let profile = find(&profiles, profile_id(&payload)?)?;
                    crate::runtime::preview_plan(profile.settings(), &catalog)
                } else {
                    crate::runtime::preview_plan(&self.active_in(&catalog)?, &catalog)
                }
            }
            "read_run_controls" => {
                let active = self.active_in(&catalog)?;
                Ok(json!({
                    "controls": RunControls::from(&active),
                    "delayOptions": delay_options(assets)?,
                }))
            }
            "save_run_controls" => {
                let controls: RunControls = serde_json::from_value(payload).map_err(failure)?;
                if controls.cadence > 2
                    || usize::from(controls.delay) >= delay_options(assets)?.len()
                {
                    return Err("采帧节奏或操作延迟不在可选范围内".into());
                }
                let mut active = encode(&self.active_in(&catalog)?)?;
                controls.apply(&mut active)?;
                self.persist_active(&decode(&active, &catalog)?, self.plan_limit()?)?;
                Ok(json!({"controls": controls}))
            }
            "save" | "save_script" => {
                let mut payload = payload;
                if action == "save_script" {
                    RunControls::from(&self.active_in(&catalog)?).apply(&mut payload)?;
                }
                let active = decode(&payload, &catalog)?;
                self.persist_active(&active, self.plan_limit()?)?;
                Ok(json!({"settings": encode(&active)?}))
            }
            "set_formation_slot" => {
                let slot: sugar_core::entry::FormationSlot =
                    serde_json::from_value(payload).map_err(failure)?;
                let active = self.active_in(&catalog)?;
                if active.run().registered_formation() || active.run().auto_character.is_none() {
                    return Err("当前方案未启用按编队格计算培养位".into());
                }
                let mut draft = encode(&active)?;
                draft["runOptions"]["formationSlot"] = json!(slot);
                self.persist_active(&decode(&draft, &catalog)?, self.plan_limit()?)?;
                Ok(json!(true))
            }
            "profile_list" => {
                let profiles = self.profiles_in(&catalog)?;
                Ok(profile_list(&profiles))
            }
            "profile_export" => {
                let profiles = self.profiles_in(&catalog)?;
                let code = find(&profiles, profile_id(&payload)?)?
                    .export_ds1()
                    .map_err(failure)?;
                Ok(json!({"code":code}))
            }
            "profile_recommendations" => {
                let plans = recommended_catalog();
                let mut recommendations = json!(plans);
                for (row, plan) in recommendations["builds"]
                    .as_array_mut()
                    .into_iter()
                    .flatten()
                    .zip(&plans.builds)
                {
                    let name = catalog
                        .memory_name(plan.memory)
                        .ok_or_else(|| format!("{}：缺少记忆名称（{}）", plan.id, plan.memory))?;
                    row["memoryName"] = json!(name);
                }
                if let Some(Asset::Controls(controls)) = assets.entries.get("controls.json") {
                    for gear in recommendations["items"]
                        .as_array_mut()
                        .into_iter()
                        .flatten()
                    {
                        let index = match gear["slot"].as_str() {
                            Some("weapon") => 8,
                            Some("armor") => 11,
                            Some("accessory") => 14,
                            _ => continue,
                        };
                        if let Some(item) = controls
                            .get(index)
                            .and_then(|control| control.equipment.as_ref())
                            .and_then(|catalog| catalog["items"].as_array())
                            .and_then(|items| items.iter().find(|item| item["id"] == gear["id"]))
                        {
                            gear["name"] = item["name"].clone();
                            gear["rarity"] = item["rarity"].clone();
                        }
                    }
                }
                Ok(recommendations)
            }
            "profile_details" => {
                let active = self.active_in(&catalog)?;
                Ok(json!({
                    "character": active.run().auto_character,
                    "gamePresetCode": active.run().game_preset_code,
                }))
            }
            "profile_game_code" => {
                let profiles = self.profiles_in(&catalog)?;
                let code = find(&profiles, profile_id(&payload)?)?
                    .settings()
                    .run()
                    .game_preset_code
                    .as_deref()
                    .ok_or("此方案没有游戏预设码")?;
                Ok(json!({"code": code}))
            }
            "profile_recommended" => {
                require_confirmation(&payload)?;
                let id = required_text(&payload, "id")?;
                let next = self
                    .active_in(&catalog)?
                    .recommended_build(&catalog, id)
                    .map_err(failure)?;
                let limit = RunLimit {
                    basis: StopBasis::QualifiedSaves,
                    count: 1,
                };
                self.persist_active(&next, Some(limit))?;
                Ok(json!({"message":"推荐方案已载入","limit":limit}))
            }
            "profile_load" => {
                require_confirmation(&payload)?;
                let profiles = self.profiles_in(&catalog)?;
                let profile = find(&profiles, profile_id(&payload)?)?;
                self.persist_active(profile.settings(), None)?;
                Ok(json!({"message":"方案已载入", "settings": encode(profile.settings())?}))
            }
            "profile_import" | "profile_save" | "profile_delete" | "profile_rename" => {
                let mut profiles = self.profiles_in(&catalog)?;
                let (selected, message) = match action {
                    "profile_import" => {
                        let code = required_text(&payload, "code")?;
                        let profile =
                            SettingsProfile::import_ds1(code, payload["name"].as_str(), &catalog)
                                .map_err(failure)?;
                        let id = next_id(&profiles)?;
                        profiles.insert(id, profile).map_err(failure)?;
                        (Some(id), "已导入为独立方案")
                    }
                    "profile_save" => {
                        let name = required_text(&payload, "name")?;
                        let settings = if payload["useActiveSettings"] == true {
                            self.active_in(&catalog)?
                        } else {
                            let mut snapshot = payload["settings"].clone();
                            if payload["useActiveRunControls"] == true {
                                RunControls::from(&self.active_in(&catalog)?)
                                    .apply(&mut snapshot)?;
                            }
                            decode(&snapshot, &catalog)?
                        };
                        let settings = if let Some(details) = payload.get("details") {
                            #[derive(Deserialize)]
                            #[serde(rename_all = "camelCase", deny_unknown_fields)]
                            struct Details {
                                character: Option<sugar_core::entry::CultivationTarget>,
                                game_preset_code: Option<String>,
                            }
                            let edits_character = details.get("character").is_some();
                            let details: Details =
                                serde_json::from_value(details.clone()).map_err(failure)?;
                            let character = if edits_character {
                                details.character
                            } else {
                                settings.run().auto_character
                            };
                            settings
                                .with_profile_details(
                                    character,
                                    details.game_preset_code.as_deref(),
                                )
                                .map_err(failure)?
                        } else {
                            settings
                        };
                        let profile = SettingsProfile::new(name, settings).map_err(failure)?;
                        let id = if payload.get("id").is_some() {
                            require_confirmation(&payload)?;
                            let id = profile_id(&payload)?;
                            profiles.replace(id, profile).map_err(failure)?;
                            id
                        } else {
                            let id = next_id(&profiles)?;
                            profiles.insert(id, profile).map_err(failure)?;
                            id
                        };
                        (Some(id), "方案已保存")
                    }
                    "profile_delete" => {
                        require_confirmation(&payload)?;
                        profiles
                            .remove(profile_id(&payload)?)
                            .ok_or("未找到该方案")?;
                        (None, "方案已删除")
                    }
                    "profile_rename" => {
                        let id = profile_id(&payload)?;
                        let current = find(&profiles, id)?.settings().clone();
                        let profile =
                            SettingsProfile::new(required_text(&payload, "name")?, current)
                                .map_err(failure)?;
                        profiles.replace(id, profile).map_err(failure)?;
                        (Some(id), "已修改方案名称")
                    }
                    _ => unreachable!(),
                };
                write_json_atomic(
                    &self.root.join("settings-profiles.json"),
                    &profiles.encode().map_err(failure)?,
                )?;
                Ok(json!({
                    "profiles":profile_list(&profiles),
                    "selected":selected.map(display_id),
                    "message":message,
                }))
            }
            _ => Err("未知的设置操作".into()),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, ()>, String> {
        self.transaction.lock().map_err(|_| "设置事务不可用".into())
    }

    fn active_in(&self, catalog: &SettingsCatalog<'_>) -> Result<SugarSettings, String> {
        match read_optional(&self.root.join("settings.json"), ACTIVE_LIMIT)? {
            Some(bytes) => SugarSettings::decode_active(&bytes, catalog).map_err(failure),
            None => SugarSettings::defaults(catalog).map_err(failure),
        }
    }

    fn persist_active(
        &self,
        settings: &SugarSettings,
        limit: Option<RunLimit>,
    ) -> Result<(), String> {
        let mut bytes = settings.encode_active().map_err(failure)?;
        if let Some(limit) = limit {
            let mut draft: Value = serde_json::from_slice(&bytes).map_err(failure)?;
            draft["planLimit"] = json!(limit);
            bytes = serde_json::to_vec(&draft).map_err(failure)?;
        }
        self.write_active(&bytes)
    }

    fn write_active(&self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() as u64 > ACTIVE_LIMIT {
            return Err("配置文件过大".into());
        }
        write_json_atomic(&self.root.join("settings.json"), bytes)
    }

    fn profiles_in(&self, catalog: &SettingsCatalog<'_>) -> Result<SettingsProfiles, String> {
        match read_optional(&self.root.join("settings-profiles.json"), PROFILES_LIMIT)? {
            Some(bytes) => SettingsProfiles::decode(&bytes, catalog).map_err(failure),
            None => Ok(SettingsProfiles::default()),
        }
    }
}

pub(crate) fn write_json_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let folder = path.parent().ok_or("配置路径没有父目录")?;
    fs::create_dir_all(folder).map_err(failure)?;
    let mut temporary = tempfile::NamedTempFile::new_in(folder).map_err(failure)?;
    temporary.write_all(bytes).map_err(failure)?;
    temporary.as_file().sync_all().map_err(failure)?;
    temporary.persist(path).map_err(failure)?;
    Ok(())
}

fn read_optional(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failure(error)),
    };
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(failure)?;
    if bytes.len() as u64 > limit {
        return Err("配置文件过大".into());
    }
    Ok(Some(bytes))
}

fn failure(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn delay_options(assets: &Assets) -> Result<&[String], String> {
    let Some(Asset::Controls(controls)) = assets.entries.get("controls.json") else {
        return Err("运行资源缺少控件".into());
    };
    controls
        .get(32)
        .and_then(|control| control.options.as_deref())
        .ok_or_else(|| "运行资源缺少操作延迟倍率".into())
}

fn decode(payload: &Value, catalog: &SettingsCatalog<'_>) -> Result<SugarSettings, String> {
    SugarSettings::decode_active(&serde_json::to_vec(payload).map_err(failure)?, catalog)
        .map_err(failure)
}

fn encode(settings: &SugarSettings) -> Result<Value, String> {
    let mut draft: Value =
        serde_json::from_slice(&settings.encode_active().map_err(failure)?).map_err(failure)?;
    draft["seasonOptions"]["maskStrict"] = json!(settings.season().mask_strict);
    draft["seasonOptions"]["memoryStrict"] = json!(settings.season().memory_strict);
    Ok(draft)
}

fn required_text<'a>(payload: &'a Value, field: &str) -> Result<&'a str, String> {
    payload[field]
        .as_str()
        .ok_or_else(|| format!("设置字段缺失或格式错误：{field}"))
}

fn require_confirmation(payload: &Value) -> Result<(), String> {
    (payload["confirmed"].as_bool() == Some(true))
        .then_some(())
        .ok_or("操作需要确认".into())
}

fn display_id(id: ProfileId) -> String {
    format!("{:032x}", id.0)
}

fn profile_id(payload: &Value) -> Result<ProfileId, String> {
    let id = required_text(payload, "id")?;
    if id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return u128::from_str_radix(id, 16).map(ProfileId).map_err(failure);
    }
    Err("方案编号格式错误".into())
}

fn next_id(profiles: &SettingsProfiles) -> Result<ProfileId, String> {
    let next = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(failure)?
        .as_nanos();
    let max_id = profiles
        .catalog()
        .map(|(id, _)| id.0)
        .max()
        .unwrap_or_default();
    Ok(ProfileId(
        next.max(max_id.checked_add(1).ok_or("方案编号已用尽")?),
    ))
}

fn find(profiles: &SettingsProfiles, id: ProfileId) -> Result<&SettingsProfile, String> {
    profiles.get(id).ok_or("未找到该方案".into())
}

fn profile_list(profiles: &SettingsProfiles) -> Value {
    Value::Array(
        profiles
            .catalog()
            .map(|(id, name)| {
                let profile = profiles.get(id).expect("existing profile");
                json!({"id":display_id(id),"name":name,
                    "hasGamePreset":profile.settings().run().game_preset_code.is_some()})
            })
            .collect(),
    )
}

fn neutral_card_labels<'a>(
    metadata: &'a Value,
    cards: &sugar_core::opening_neutral::NeutralCatalog,
) -> BTreeMap<&'a str, Value> {
    let mut labels = BTreeMap::new();
    if let Some(configured) = metadata["configured"].as_object() {
        for (name, card) in configured {
            if let Some(rarity) = card["rarity"].as_str() {
                let elements: Vec<_> = (0..=5)
                    .filter(|&id| {
                        cards
                            .opening_rarity(name, (id != 0).then_some(id))
                            .is_some()
                    })
                    .collect();
                labels.insert(
                    name.as_str(),
                    json!({"rarity": rarity, "openingElements": elements}),
                );
            }
        }
    }
    if let Some(cards) = metadata["eventCards"].as_object() {
        for (name, card) in cards {
            labels.insert(
                name.as_str(),
                json!({
                    "rarity": "event",
                    "gameRarity": card["gameRarity"],
                    "maps": card["maps"],
                }),
            );
        }
    }
    labels
}

fn coverage<'a>(events: &'a Events, objects: &'a Objects) -> BTreeMap<&'a str, &'static str> {
    let mut matched = BTreeSet::new();
    for key in ["eventOptionFingerprints", "eventOptionTitleFingerprints"] {
        let Some(values) = objects
            .collection_coverage
            .get(key)
            .and_then(Value::as_object)
        else {
            continue;
        };
        for row in values.values() {
            let Some(bindings) = row["bindings"].as_array().filter(|list| list.len() == 1) else {
                continue;
            };
            let allows = row["locales"]
                .as_array()
                .is_none_or(|locales| locales.iter().any(|entry| entry == "zh-CN"));
            if allows && let Some(id) = bindings[0]["event"].as_str() {
                matched.insert(id);
            }
        }
    }
    let titles: BTreeSet<_> = events
        .title_calibration
        .get("templates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| row["locale"].as_str().unwrap_or("zh-CN") == "zh-CN")
        .filter_map(|row| row["name"].as_str())
        .collect();
    events
        .events
        .iter()
        .filter_map(|event| {
            let id = event["id"].as_str()?;
            if matched.contains(id)
                || event["stages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .any(|stage| matched.contains(stage))
            {
                Some((id, "options"))
            } else if titles.contains(event["name"].as_str()?) {
                Some((id, "title"))
            } else {
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;

    fn assets() -> &'static Assets {
        static ASSETS: OnceLock<Assets> = OnceLock::new();
        ASSETS.get_or_init(|| {
            let archive = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .map(|dir| dir.join(".baseline/ascript/res/runtime-data.zip"))
                .find(|candidate| candidate.is_file())
                .expect("frozen assets location");
            Assets::load_pinned(archive).expect("frozen assets")
        })
    }

    #[test]
    #[ignore = "national runtime catalog"]
    fn recommended_plans_compile_and_personal_metadata_round_trips() {
        use sugar_core::{GearSlot, GoalKind, GoalLedger, entry::Chapter, seasons::Season};
        let assets = Assets::load_runtime(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap()).unwrap();
        let catalog = SettingsCatalog::new(&assets).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(tmp.path().into());
        let recommendations = recommended_catalog();
        assert_eq!(recommendations.builds.len(), 31);
        assert_eq!(
            recommendations
                .builds
                .iter()
                .map(|row| row.character.name())
                .collect::<BTreeSet<_>>()
                .len(),
            15
        );
        let mut sizes = [0; 5];
        let mut modes = [0; 3];
        let memory_names = [
            "埋怨",
            "埋怨",
            "金色",
            "丧失",
            "约定",
            "强制",
            "强制",
            "丧失",
            "丧失",
            "丧失",
            "丧失",
            "丧失",
            "强制",
            "强制",
            "丧失",
            "丧失",
            "约定",
            "万花筒",
            "万花筒",
            "丧失",
            "丧失",
            "渴望",
            "渴望",
            "金色",
            "万花筒",
            "万花筒",
            "金色",
            "女子",
            "女子",
            "女子",
            "丧失",
        ];
        let shown = store
            .action(&assets, "profile_recommendations", Value::Null)
            .unwrap();
        for build in &recommendations.builds {
            let number = build
                .id
                .strip_prefix("S5-")
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let expected_memory = memory_names[number - 1];
            let result = store
                .action(
                    &assets,
                    "profile_recommended",
                    json!({"id":build.id,"confirmed":true}),
                )
                .unwrap_or_else(|error| panic!("{}: {error}", build.id));
            assert_eq!(result["limit"]["count"], 1);
            let settings = store.active(&assets).unwrap();
            let cfg = settings.compile(&catalog, false).unwrap();
            assert_eq!(cfg.round.run_season(), Season::S5);
            assert_eq!(cfg.round.entry.auto_character, Some(build.character));
            assert_eq!(
                settings.run().game_preset_code.as_deref(),
                Some(build.game_preset_code.as_str())
            );
            assert_eq!(settings.equipment(), &build.equipment_choices);
            let preview = crate::runtime::preview_plan(&settings, &catalog).unwrap();
            assert_eq!(preview["plan"]["character"], build.character.name());
            if build.mode == "赛季" {
                assert_eq!(preview["plan"]["map"], build.map);
            }
            assert_eq!(preview["plan"]["cultivationPending"], true);
            let style = preview["cultivationProfile"]["recommendedStyle"]
                .as_str()
                .unwrap();
            assert!(style.ends_with(&build.style));
            let zero = build.mode == "零式";
            modes[if zero {
                0
            } else if build.flexible_map {
                2
            } else {
                1
            }] += 1;
            assert_eq!(
                cfg.round.entry.chapter,
                if zero { Chapter::Zero } else { Chapter::Season }
            );
            if zero {
                assert_eq!(cfg.round.run_map(), Some(build.map.as_str()));
                assert_eq!(cfg.round.run_element(), Some(5));
            }
            let ledger = GoalLedger::new(cfg.goals);
            let rows = ledger.progress_rows();
            let memories: Vec<_> = rows
                .iter()
                .filter(|row| row.kind == GoalKind::Memory)
                .collect();
            assert_eq!(memories.len(), 1, "{}", build.id);
            assert_eq!(
                memories[0].label,
                format!("记忆：{expected_memory}"),
                "{}",
                build.id
            );
            assert!(memories[0].required);
            assert_eq!(settings.controls().checked(20), Some(true));
            assert!(settings.season().memory_strict);
            assert_eq!(
                shown["builds"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["id"] == build.id)
                    .unwrap()["memoryName"],
                expected_memory
            );
            let count = rows.iter().filter(|row| row.required).count();
            sizes[count] += 1;
            for (slot, control) in [
                (GearSlot::Weapon, 7),
                (GearSlot::Armor, 10),
                (GearSlot::Accessory, 13),
            ] {
                let equipped = settings.equipment().by_slot(slot);
                assert_eq!(
                    settings.controls().checked(control),
                    Some(!equipped.is_empty())
                );
                for item in equipped {
                    assert!(recommendations.items.iter().any(|row| &row.id == item));
                }
            }
            if build.id == "S5-05" {
                assert!(settings.event_preferences().is_empty());
                assert_eq!(settings.equipment().weapon, ["凝结的光辉残片"]);
            }
        }
        assert_eq!(sizes, [0, 0, 6, 2, 23]);
        assert_eq!(modes, [10, 14, 7]);
        let before = store.active(&assets).unwrap();
        for id in ["S5-01", "unknown"] {
            assert!(
                store
                    .action(
                        &assets,
                        "profile_recommended",
                        json!({"id":id,"confirmed":id == "unknown"})
                    )
                    .is_err()
            );
            assert_eq!(store.active(&assets).unwrap(), before);
        }
        let own = store.action(&assets,"profile_save",json!({"name":"个人预设","useActiveSettings":true,"details":{"character":"达莉安","gamePresetCode":"A8_b-C_-"}})).unwrap()["selected"].clone();
        assert_eq!(store.active(&assets).unwrap(), before);
        store
            .action(
                &assets,
                "profile_rename",
                json!({"id":own,"name":"改名方案"}),
            )
            .unwrap();
        let reopened = LocalSettings::new(tmp.path().into());
        assert_eq!(
            reopened
                .action(&assets, "profile_game_code", json!({"id":own}))
                .unwrap()["code"],
            "A8_b-C_-"
        );
        let exported = reopened
            .action(&assets, "profile_export", json!({"id":own}))
            .unwrap();
        let decoded =
            SettingsProfile::import_ds1(exported["code"].as_str().unwrap(), None, &catalog)
                .unwrap();
        assert_eq!(decoded.name(), "改名方案");
        assert_eq!(
            decoded.settings().run().auto_character.unwrap().name(),
            "达莉安"
        );
        assert_eq!(
            decoded.settings().run().game_preset_code.as_deref(),
            Some("A8_b-C_-")
        );
    }

    #[test]
    #[ignore = "national runtime catalog"]
    fn recommended_memory_switches_preserve_personal_and_legacy_settings() {
        use sugar_core::{GoalKind, GoalLedger};
        let assets = Assets::load_runtime(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap()).unwrap();
        let catalog = SettingsCatalog::new(&assets).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(tmp.path().into());
        let call = |name, payload| store.action(&assets, name, payload).unwrap();
        let mut values =
            encode(&SugarSettings::defaults(&catalog).unwrap()).unwrap()["values"].clone();
        values["c19"] = json!(0);
        values["c20"] = json!(true);
        values["c21"] = json!(0);
        values["c22"] = json!(1);
        values["c23"] = json!(0);
        values["c40"] = json!(0);
        values["c42"] = json!(3);
        let legacy = |values: &Value| {
            SugarSettings::migrate_legacy(&serde_json::to_vec(values).unwrap(), &catalog).unwrap()
        };
        let personal = legacy(&values);
        assert!(
            GoalLedger::new(personal.compile(&catalog, false).unwrap().goals)
                .item(GoalKind::Mask)
                .is_some()
        );
        store.persist_active(&personal, None).unwrap();
        let id = call(
            "profile_save",
            json!({"name":"S3 个人方案","useActiveSettings":true}),
        )["selected"]
            .clone();
        for (plan, memory) in [
            ("S5-01", 13),
            ("S5-03", 8),
            ("S5-04", 17),
            ("S5-05", 19),
            ("S5-06", 18),
        ] {
            call("profile_recommended", json!({"id":plan,"confirmed":true}));
            let reopened = LocalSettings::new(tmp.path().into())
                .active(&assets)
                .unwrap();
            assert_eq!(reopened.season().memory, memory);
            assert!(reopened.season().memory_strict);
            assert_eq!(reopened.season().mask_strict, personal.season().mask_strict);
            let code = SettingsProfile::new(plan, reopened.clone())
                .unwrap()
                .export_ds1()
                .unwrap();
            assert_eq!(
                SettingsProfile::import_ds1(&code, None, &catalog)
                    .unwrap()
                    .settings(),
                &reopened
            );
        }
        call("profile_load", json!({"id":id,"confirmed":true}));
        assert_eq!(store.active(&assets).unwrap(), personal);
        assert!(store.plan_limit().unwrap().is_none());

        values["c22"] = json!(0);
        for (index, enabled, expected) in [(6, false, false), (14, true, false), (6, true, true)] {
            values["c20"] = json!(enabled);
            values["c21"] = json!(index);
            let code = SettingsProfile::new("S5 旧版", legacy(&values))
                .unwrap()
                .export_ds1()
                .unwrap();
            let saved = SettingsProfile::import_ds1(&code, None, &catalog).unwrap();
            let cfg = saved.settings().compile(&catalog, false).unwrap();
            assert_eq!(saved.settings().season().memory, 6);
            assert_eq!(cfg.round.power.memory_enabled, expected);
            let ledger = GoalLedger::new(cfg.goals);
            assert_eq!(
                ledger
                    .item(GoalKind::Memory)
                    .map(|item| item.display_label(GoalKind::Memory).into_owned()),
                expected.then(|| "记忆：压抑".to_owned())
            );
        }
    }

    #[test]
    #[ignore = "national runtime catalog"]
    fn recommended_memory_governs_qualification_and_credits_once_after_a_reselection() {
        use sugar_core::{
            ActionTag, DeliveryReport, EngineEvent, EngineStep, FrameSnapshot, GearQuality,
            GearSlot, GoalActor, GoalFact, GoalKind, GoalLedger, GoalReceipt, InputCommand,
            LogicalPoint, PageId,
            entry::{EntryStop, RoundOutcome},
            round::{Round, RoundObservation},
            route_map::FloorProgress,
            rules_common::{CheckpointObservation, ResultOutcome, StorageResult},
        };
        let assets = Assets::load_runtime(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap()).unwrap();
        let catalog = SettingsCatalog::new(&assets).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(tmp.path().into());
        store
            .action(
                &assets,
                "profile_recommended",
                json!({"id":"S5-01","confirmed":true}),
            )
            .unwrap();
        let settings = store.active(&assets).unwrap();
        let preview = crate::runtime::preview_plan(&settings, &catalog).unwrap();
        assert_eq!(preview["plan"]["character"], "海德玛丽");
        for (required, receives_memory) in [(false, false), (true, false), (true, true)] {
            let mut values = encode(&settings).unwrap();
            values["seasonOptions"]["memoryStrict"] = json!(required);
            // Deliberately use a different effective recipient from the saved fallback.
            values["values"]["c2"] = json!(0);
            let mut compiled = decode(&values, &catalog)
                .unwrap()
                .compile(&catalog, false)
                .unwrap();
            let goals = GoalLedger::new(compiled.goals);
            let limit = store.plan_limit().unwrap().unwrap();
            assert_eq!(limit.basis, StopBasis::QualifiedSaves);
            compiled.round.entry.qualified_saves = limit.count;
            let mut round = Round::new(compiled.engine, compiled.round, goals, 0);
            round.entry.begin_new_run(0);
            round.choose_cultivation(GoalActor::Middle);
            for (slot, name, quality) in [
                (GearSlot::Weapon, "混沌之识", GearQuality::Mythic),
                (GearSlot::Armor, "精灵王的金冠", GearQuality::Legendary),
                (GearSlot::Accessory, "深绿黑夜", GearQuality::Legendary),
            ] {
                round
                    .goals
                    .receive(GoalReceipt {
                        id: name.into(),
                        actor: Some(GoalActor::Middle),
                        confirmed: true,
                        fact: GoalFact::WornEquipment {
                            slot,
                            name: name.into(),
                            quality: Some(quality),
                            unknown: false,
                        },
                    })
                    .unwrap();
            }
            assert_eq!(round.goals.required_complete(), !required);
            let mut seq = 0;
            let send =
                |round: &mut Round, seq: &mut u64, page, view: &RoundObservation, expected| {
                    for _ in 0..14 {
                        *seq += 1;
                        let now = (*seq - 1) * 250;
                        if let EngineStep::Act(action) = round
                            .on_frame(now, FrameSnapshot::known(*seq, page), view)
                            .engine
                        {
                            assert_eq!(action.action, expected);
                            round.control(
                                now,
                                EngineEvent::Delivery(action.attempt, DeliveryReport::Sent),
                            );
                            return action.input;
                        }
                    }
                    panic!("missing {expected:?}");
                };
            if receives_memory {
                let mut view = RoundObservation::default();
                view.power.cards_ready = Some(true);
                view.power.candidates[0].recommended = Some(true);
                view.power.candidates[1].recommended = Some(false);
                view.power.candidates[2].recommended = Some(false);
                view.power.candidates[2].title = Some("王国".into());
                assert_eq!(
                    send(
                        &mut round,
                        &mut seq,
                        PageId::MemoryOffer,
                        &view,
                        ActionTag::SelectCard
                    ),
                    InputCommand::Tap(LogicalPoint::new(324, 311))
                );
                view.power.candidates[1].title = Some("埋怨".into());
                view.power.confirmation_ready = Some(true);
                view.power.selected_center = Some(324);
                assert_eq!(
                    send(
                        &mut round,
                        &mut seq,
                        PageId::MemoryOffer,
                        &view,
                        ActionTag::SelectCard
                    ),
                    InputCommand::Tap(LogicalPoint::new(646, 311))
                );
                view.power.selected_center = Some(646);
                send(
                    &mut round,
                    &mut seq,
                    PageId::MemoryOffer,
                    &view,
                    ActionTag::MemoryConfirm,
                );
                let mut recipient = RoundObservation::default();
                recipient.recipient.memory_title = Some("埋怨".into());
                assert_eq!(
                    send(
                        &mut round,
                        &mut seq,
                        PageId::CardRecipient,
                        &recipient,
                        ActionTag::SelectCard
                    ),
                    InputCommand::Tap(LogicalPoint::new(832, 375))
                );
                recipient.recipient.selected[1] = Some(true);
                recipient.recipient.free_ready = Some(true);
                send(
                    &mut round,
                    &mut seq,
                    PageId::CardRecipient,
                    &recipient,
                    ActionTag::FreeRewardConfirm,
                );
                assert!(!round.goals.required_complete());
                let mut notice = RoundObservation::default();
                notice.recipient.readback.notice_name = Some("记忆：埋怨".into());
                for _ in 0..4 {
                    seq += 1;
                    round.on_frame(
                        (seq - 1) * 250,
                        FrameSnapshot::known(seq, PageId::Notice),
                        &notice,
                    );
                }
                assert!(round.goals.required_complete());
                assert_eq!(
                    round
                        .goals
                        .target_receipt_count(GoalKind::Memory, &"丢弃卡牌".into()),
                    1
                );
            }
            let mut result = RoundObservation::default();
            result.route.floor = Some(FloorProgress::BeforeFinalBoss);
            for _ in 0..2 {
                seq += 1;
                round.on_frame(
                    (seq - 1) * 250,
                    FrameSnapshot::known(seq, PageId::Battle),
                    &result,
                );
            }
            result.common.checkpoint = CheckpointObservation::Reached(4);
            send(
                &mut round,
                &mut seq,
                PageId::CheckpointNotice,
                &result,
                ActionTag::CheckpointConfirm,
            );
            result.common.result = ResultOutcome::Normal;
            send(
                &mut round,
                &mut seq,
                PageId::ExplorationResult,
                &result,
                ActionTag::ExplorationResultContinue,
            );
            let mut storage = RoundObservation::default();
            storage.common.storage.cultivation_slot = 1;
            storage.common.storage.removable = [Some(false), Some(true), Some(false)];
            storage.common.storage.delete_points[1] = Some(LogicalPoint::new(834, 583));
            storage.common.storage.track_cultivation_receipt = true;
            if required && !receives_memory && !round.config.common.save_cleared_runs {
                send(
                    &mut round,
                    &mut seq,
                    PageId::StorageList,
                    &storage,
                    ActionTag::StorageDelete,
                );
                storage.common.storage.removable[1] = Some(false);
            }
            send(
                &mut round,
                &mut seq,
                PageId::StorageList,
                &storage,
                ActionTag::StorageContinue,
            );
            round.entry.confirmed_codex_reward();
            for _ in 0..4 {
                seq += 1;
                round.on_frame(
                    (seq - 1) * 250,
                    FrameSnapshot::known(seq, PageId::CodexSystem),
                    &RoundObservation::default(),
                );
            }
            let qualifying = !required || receives_memory;
            assert_eq!(round.entry.round_outcome(), Some(RoundOutcome::Completed));
            assert_eq!(
                round.entry.settlement().unwrap().storage == Some(StorageResult::Qualified),
                qualifying
            );
            assert_eq!(round.entry.completed_rounds(), 1);
            assert_eq!(round.entry.qualified_saves, u16::from(qualifying));
            assert_eq!(
                round.entry.stop,
                qualifying.then_some(EntryStop::QualifiedSaves(1))
            );
        }
    }

    #[test]
    #[ignore = "national runtime catalog"]
    fn overwriting_a_profile_uses_active_character_and_code() {
        use sugar_core::entry::FormationSlot;
        let assets = Assets::load_runtime(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap()).unwrap();
        let catalog = SettingsCatalog::new(&assets).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(tmp.path().into());
        let call = |action, payload| store.action(&assets, action, payload);
        let load = |id| call("profile_recommended", json!({"id":id,"confirmed":true})).unwrap();
        let save = |name| {
            call(
                "profile_save",
                json!({"name":name,"useActiveSettings":true}),
            )
            .unwrap()["selected"]
                .clone()
        };
        let legacy = save("旧无码档");
        load("S5-01");
        let mayor = save("市长");
        let other = save("全自动");
        let data = tmp.path().join("settings-profiles.json");
        for (id, from, name, custom_code) in [
            (&mayor, "S5-05", "市长", None),
            (&other, "S5-02", "全自动", None),
            (&legacy, "S5-28", "旧无码档", Some("Own_Aa-")),
        ] {
            load(from);
            let active = store.active(&assets).unwrap();
            let mut record = encode(&active).unwrap();
            record["runOptions"]["formationMembers"] =
                json!([null, null, active.run().auto_character]);
            call("save", record).unwrap();
            let active = store.active(&assets).unwrap();
            let fields = call("profile_details", json!({"id":id})).unwrap();
            assert_eq!(fields["character"], json!(active.run().auto_character));
            assert_eq!(
                fields["gamePresetCode"],
                json!(active.run().game_preset_code)
            );
            let previous = fs::read(&data).unwrap();
            let mut request = json!({"id":id, "name":name, "useActiveSettings":true, "details":{
                "character": fields["character"], "gamePresetCode":custom_code.map_or_else(|| fields["gamePresetCode"].clone(), |code|json!(code))
            }});
            assert!(call("profile_save", request.clone()).is_err());
            assert_eq!(fs::read(&data).unwrap(), previous);
            request["confirmed"] = true.into();
            call("profile_save", request).unwrap();
            let exported = call("profile_export", json!({"id":id})).unwrap();
            let restored =
                SettingsProfile::import_ds1(exported["code"].as_str().unwrap(), None, &catalog)
                    .unwrap();
            let settings = restored.settings();
            assert_eq!(settings.run().auto_character, active.run().auto_character);
            assert_eq!(
                settings.run().game_preset_code.as_deref(),
                custom_code.or(active.run().game_preset_code.as_deref())
            );
            assert_eq!(settings.run().formation_slot, Some(FormationSlot::Right));
            assert_eq!(settings.equipment(), active.equipment());
            assert_eq!(store.active(&assets).unwrap(), active);
        }
    }

    #[test]
    #[ignore = "national runtime catalog"]
    fn registered_formation_compiles_the_named_member_and_round_trips() {
        use sugar_core::{GoalActor, entry::FormationSlot};

        let assets = Assets::load_runtime(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap()).unwrap();
        let catalog = SettingsCatalog::new(&assets).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(directory.path().into());
        let call = |action, payload| store.action(&assets, action, payload);
        let legacy = encode(&store.active(&assets).unwrap()).unwrap();
        assert!(legacy["runOptions"].get("formationMembers").is_none());
        call(
            "profile_recommended",
            json!({"id":"S5-01","confirmed":true}),
        )
        .unwrap();
        call("set_formation_slot", json!("middle")).unwrap();
        let draft = encode(&store.active(&assets).unwrap()).unwrap();
        assert!(draft["runOptions"].get("formationMembers").is_none());
        for (members, order, slot) in [
            (
                ["米卡", "海德玛丽", "绯"],
                ["海德玛丽", "绯", "米卡"],
                FormationSlot::Middle,
            ),
            (
                ["米卡", "绯", "海德玛丽"],
                ["绯", "海德玛丽", "米卡"],
                FormationSlot::Right,
            ),
            (
                ["米卡", "海德玛丽", "罗丝薇瑟"],
                ["罗丝薇瑟", "海德玛丽", "米卡"],
                FormationSlot::Middle,
            ),
            (
                ["九", "海德玛丽", "罗丝薇瑟"],
                ["九", "罗丝薇瑟", "海德玛丽"],
                FormationSlot::Middle,
            ),
        ] {
            let mut snapshot = draft.clone();
            snapshot["runOptions"]["formationMembers"] = json!(members);
            // The old slot in the same snapshot must not win over the registered member.
            snapshot["runOptions"]["formationSlot"] = json!("left");
            snapshot["values"]["c2"] = json!(0);
            call("save", snapshot).unwrap();
            assert_eq!(
                call("preview_formation", json!(members)).unwrap(),
                json!(order)
            );
            let active = store.active(&assets).unwrap();
            let preview = crate::runtime::preview_plan(&active, &catalog).unwrap();
            let rank = order
                .iter()
                .position(|member| *member == "海德玛丽")
                .unwrap();
            assert_eq!(preview["predictedActor"], ["上位", "中位", "下位"][rank]);
            assert_eq!(preview["plan"]["actor"], preview["predictedActor"]);
            assert_eq!(preview["plan"]["cultivationPending"], false);
            assert_eq!(
                preview["cultivationProfile"]["formationMembers"],
                json!(members)
            );
            let compiled = active.compile(&catalog, false).unwrap();
            let actor = [GoalActor::Top, GoalActor::Middle, GoalActor::Bottom][rank];
            assert_eq!(compiled.round.entry.formation_slot, Some(slot));
            assert_eq!(compiled.goals.actor, actor);
            assert_eq!(compiled.round.recipient.actor, actor);
            assert!(call("set_formation_slot", json!("left")).is_err());
        }
        let persisted = store.active(&assets).unwrap();
        let id = call(
            "profile_save",
            json!({"name":"三人编队","useActiveSettings":true,
            "details":{"gamePresetCode":persisted.run().game_preset_code}}),
        )
        .unwrap()["selected"]
            .clone();
        let code = call("profile_export", json!({"id":id})).unwrap();
        let restored =
            SettingsProfile::import_ds1(code["code"].as_str().unwrap(), None, &catalog).unwrap();
        assert_eq!(
            restored.settings().run().formation_members,
            persisted.run().formation_members
        );
        assert_eq!(
            restored.settings().run().auto_character,
            persisted.run().auto_character
        );
        assert_eq!(
            restored.settings().run().formation_slot,
            Some(FormationSlot::Middle)
        );
        assert_eq!(
            restored
                .settings()
                .compile(&catalog, false)
                .unwrap()
                .goals
                .actor,
            GoalActor::Bottom
        );

        let mut left_team = encode(&persisted).unwrap();
        left_team["runOptions"]["formationMembers"] = json!(["九", null, "罗丝薇瑟"]);
        call("save", left_team.clone()).unwrap();
        assert_eq!(
            store
                .active(&assets)
                .unwrap()
                .compile(&catalog, false)
                .unwrap()
                .round
                .entry
                .formation_slot,
            None
        );
        left_team["runOptions"]["formationMembers"] = json!(["九", "九", "罗丝薇瑟"]);
        assert!(call("save", left_team).is_err());
        call(
            "profile_recommended",
            json!({"id":"S5-01","confirmed":true}),
        )
        .unwrap();
        let active = store.active(&assets).unwrap();
        assert_eq!(
            active
                .run()
                .known_formation_members()
                .map(|member| member.map(CultivationTarget::name)),
            [Some("九"), None, Some("罗丝薇瑟")]
        );
        assert_eq!(active.run().cultivation_slot(), None);
        call("profile_load", json!({"id":id,"confirmed":true})).unwrap();
        let active = store.active(&assets).unwrap();
        assert_eq!(
            active.run().formation_members,
            persisted.run().formation_members
        );
        assert_eq!(active.run().cultivation_slot(), Some(FormationSlot::Middle));
    }

    #[test]
    #[ignore = "national runtime catalog"]
    fn recommended_events_use_automatic_policy_until_the_player_changes_it() {
        use sugar_core::{
            FrameSnapshot, GoalLedger, InputCommand, LogicalPoint, PageId, PageVisit, RuleContext,
            RuleDecision,
            route_events::{EventIdentity, EventOption, EventRewards, RewardKind},
            route_handlers::{RouteObservation, Routes},
            settings::EventPriority,
        };
        let assets = Assets::load_runtime(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap()).unwrap();
        let catalog = SettingsCatalog::new(&assets).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(tmp.path().into());
        let call = |action, data| store.action(&assets, action, data);
        let mut old = encode(&store.active(&assets).unwrap()).unwrap();
        old["eventCombat"] = true.into();
        old["eventRewardPriority"] = json!(["reflash", "flash", "credits", "remove", "copy"]);
        old["eventPreferences"] = json!({"uk_404_s01_13a":["uk_404_s01_13a_s2"]});
        call("save", old).unwrap();
        let original = store.active(&assets).unwrap();
        let saved = call(
            "profile_save",
            json!({"name":"原事件配置","useActiveSettings":true}),
        )
        .unwrap()["selected"]
            .clone();

        let chooses = |settings: &SugarSettings, x, combat| {
            let cfg = settings.compile(&catalog, false).unwrap();
            assert_eq!(cfg.round.routes.event.declare_battle, combat);
            let mut view = RouteObservation::default();
            view.event.identity = EventIdentity::Verified;
            view.event.stage = Some("uk_404_s01_13b".into());
            view.event.can_declare_battle = Some(false);
            view.event.options = vec![
                EventOption {
                    key: "uk_404_s01_13b_s1".into(),
                    available: Some(true),
                    direct: EventRewards {
                        kinds: vec![RewardKind::Reflash],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                EventOption {
                    key: "uk_404_s01_13b_s2".into(),
                    available: Some(true),
                    direct: EventRewards {
                        kinds: vec![RewardKind::Credits],
                        credits: 140,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ];
            let frame = FrameSnapshot {
                subtype: Some(2),
                ..FrameSnapshot::known(1, PageId::Event)
            };
            let ctx = RuleContext {
                frame,
                visit: PageVisit(1),
                now_ms: 1200,
                has_suspended: false,
            };
            let Some(RuleDecision::Offer(action)) = Routes::default().decide(
                &ctx,
                &cfg.round.routes,
                &view,
                &GoalLedger::new(cfg.goals),
            ) else {
                panic!("missing event choice");
            };
            assert_eq!(
                action.input_command(),
                &InputCommand::Tap(LogicalPoint::new(x, 575))
            );
        };
        chooses(&original, 472, true);
        call(
            "profile_recommended",
            json!({"id":"S5-05","confirmed":true}),
        )
        .unwrap();
        let plan = store.active(&assets).unwrap();
        assert!(plan.event_preferences().is_empty());
        assert_eq!(
            plan.event_reward_priority(),
            SugarSettings::defaults(&catalog)
                .unwrap()
                .event_reward_priority()
        );
        assert_eq!(plan.event_reward_priority()[0], EventPriority::Copy);
        chooses(&plan, 807, false);
        let mut manual = encode(&plan).unwrap();
        manual["eventPreferences"] = json!({"uk_404_s01_13b":["uk_404_s01_13b_s1"]});
        call("save", manual).unwrap();
        chooses(&store.active(&assets).unwrap(), 472, false);
        call("profile_load", json!({"id":saved,"confirmed":true})).unwrap();
        assert_eq!(store.active(&assets).unwrap(), original);
    }

    #[test]
    #[ignore = "national runtime catalog"]
    fn mayor_compiles_and_keeps_personal_profiles() {
        use sugar_core::{GearSlot, GoalKind, GoalLedger};

        let assets = Assets::load_runtime(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap()).unwrap();
        let catalog = SettingsCatalog::new(&assets).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(dir.path().into());
        let mut old = encode(&store.active(&assets).unwrap()).unwrap();
        old["values"]["c2"] = json!(1);
        old["values"]["c44"] = json!(0);
        old["values"]["c26"] = json!(1);
        old["runOptions"]["saveClearedRuns"] = json!(true);
        old["values"]["c20"] = json!(true);
        old["seasonOptions"]["targetEnabled"] =
            json!({"engraving":false, "mask":true, "memory":false});
        old["seasonOptions"]["season"] = json!(3);
        old["seasonOptions"]["mask"] = json!(1);
        old["values"]["c21"] = json!(1);
        old["seasonOptions"]["maskStrict"] = json!(true);
        old["runOptions"]["shopRefreshLimit"] = json!(true);
        old["runOptions"]["codexEntryMinimumPt"] = json!(170);
        old["runOptions"]["octopusPauseOnTarget"] = json!(true);
        old["runOptions"]["routeWeights"] = json!([5, 1, 30, 0, 80, 0, 0, 40]);
        old["eventPreferences"] = json!({"uk_404_s01_09a":["uk_404_s01_09a_s3"]});
        store.action(&assets, "save", old).unwrap();
        let original = store.active(&assets).unwrap();
        let id = store
            .action(
                &assets,
                "profile_save",
                json!({"name":"旧存档","useActiveSettings":true}),
            )
            .unwrap()["selected"]
            .clone();
        let file = dir.path().join("settings-profiles.json");
        let personal = fs::read(&file).unwrap();
        let yes = json!({"id":"S5-01","confirmed":true});
        assert!(
            store
                .action(
                    &assets,
                    "profile_recommended",
                    json!({"id":"S5-01","confirmed":false})
                )
                .is_err()
        );
        assert_eq!(store.active(&assets).unwrap(), original);
        store.action(&assets, "profile_recommended", yes).unwrap();
        let next = store.active(&assets).unwrap();
        let cfg = next.compile(&catalog, false).unwrap();
        assert_eq!(cfg.round.run_map(), Some("裁决之沼"));
        assert_eq!(cfg.round.run_element(), Some(5));
        assert_eq!(cfg.round.codex.codex_minimum_pt, 0);
        assert!(cfg.round.entry.track_full_flow && cfg.round.entry.requires_storage);
        assert_eq!(cfg.goals.targets.len(), 4);
        let ledger = GoalLedger::new(cfg.goals);
        assert!(ledger.progress_rows().iter().all(|item| item.required));
        for (slot, name) in [
            (GearSlot::Weapon, "混沌之识"),
            (GearSlot::Armor, "精灵王的金冠"),
            (GearSlot::Accessory, "深绿黑夜"),
        ] {
            let gear = ledger.item(GoalKind::Gear(slot)).unwrap();
            assert_eq!(
                gear.gear_choices()
                    .map(|choice| choice.name.as_str())
                    .collect::<Vec<_>>(),
                [name]
            );
        }
        let memory = ledger.item(GoalKind::Memory).unwrap();
        assert_eq!(memory.display_label(GoalKind::Memory), "记忆：埋怨");
        assert!(next.run().route_weights.is_none());
        assert!(next.run().shop_refresh_limit);
        assert!(!cfg.round.equipment.supplemental);
        assert!(cfg.round.common.save_cleared_runs);
        assert!(!next.run().octopus_pause_on_target && !next.run().octopus_retry);
        assert_eq!(next.controls().choice(2), Some(1));
        assert!(next.event_preferences().is_empty());
        for id in [24, 26, 27, 41, 43, 44] {
            assert_eq!(next.controls().choice(id), original.controls().choice(id));
        }
        if let Some(dir) = std::env::var_os("SUGAR_DASHBOARD_FIXTURE") {
            for (file, view) in [
                ("mayor-ui.json", store.bootstrap(&assets).unwrap()),
                (
                    "mayor-plan.json",
                    crate::runtime::preview_plan(&next, &catalog).unwrap(),
                ),
            ] {
                fs::write(
                    Path::new(&dir).join(file),
                    serde_json::to_vec(&view).unwrap(),
                )
                .unwrap();
            }
        }
        assert_eq!(fs::read(file).unwrap(), personal);
        store
            .action(&assets, "profile_load", json!({"confirmed":true,"id":id}))
            .unwrap();
        assert_eq!(store.active(&assets).unwrap(), original);
    }

    fn edit(store: &LocalSettings, actor: u8) -> Value {
        let mut draft = encode(&store.active(assets()).unwrap()).unwrap();
        draft["values"]["c2"] = json!(actor);
        draft
    }

    #[test]
    #[ignore = "requires current neutral card catalog"]
    fn u01_opening_preview_follows_actual_codex_without_changing_goals() {
        use sugar_core::{
            GoalLedger, codex_entry::CodexDetails, round::Round, strategy::BuildPlan,
        };
        let assets =
            Assets::load_runtime(std::env::var_os("SUGAR_REPLAY_RUNTIME").unwrap()).unwrap();
        let catalog = SettingsCatalog::new(&assets).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        let mut draft = encode(&SugarSettings::defaults(&catalog).unwrap()).unwrap();
        draft["values"]["c3"] = json!(true);
        draft["values"]["c5"] = json!(0);
        draft["values"]["c22"] = json!(1);
        draft["values"]["c23"] = json!(0);
        draft["values"]["c40"] = json!(1);
        draft["runOptions"]["openingEvent"] = json!("neutral-card");
        for second in [true, false] {
            draft["runOptions"]["neutralCardGoals"] = if second {
                json!([{"name":"能量护盾","count":1,"required":false}])
            } else {
                json!([])
            };
            for element in [0, 3, 5] {
                draft["values"]["c42"] = json!(element);
                store.action(&assets, "save_script", draft.clone()).unwrap();
                let boot = store.bootstrap(&assets).unwrap();
                let cfg = store
                    .active(&assets)
                    .unwrap()
                    .compile(&catalog, false)
                    .unwrap();
                let mut round = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
                for actual in [None, Some(3), Some(5), Some(0)] {
                    round.config.entered_codex = actual.map(|id| CodexDetails {
                        element: Some(id),
                        map: Some(1),
                    });
                    let season = actual.unwrap_or(element);
                    let plan = BuildPlan::from_round(&round);
                    let expected = if season == 5 {
                        "环绕之光"
                    } else if second {
                        "能量护盾"
                    } else {
                        "不开局刷卡"
                    };
                    assert!(plan.focus.contains(expected), "{season} {plan:?}");
                    for name in ["环绕之光", "能量护盾"] {
                        let choices = boot["neutralCardMetadata"][name]["openingElements"]
                            .as_array()
                            .unwrap();
                        assert_eq!(
                            choices.contains(&json!(season)),
                            name == "能量护盾" || season == 5
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn s34_mask_marks_stay_drafts_until_a_body_is_enabled() {
        use sugar_core::{GoalKind, GoalLedger, round::Round};
        let catalog = SettingsCatalog::new(assets()).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        for (i, enabled) in [false, true, false].into_iter().enumerate() {
            let mut draft = edit(&store, 1);
            let values = &mut draft["values"];
            values["c20"] = json!(true);
            values["c21"] = json!(0);
            values["c22"] = json!(1);
            values["c23"] = json!(0);
            values["c40"] = json!(0);
            let s = &mut draft["seasonOptions"];
            s["season"] = json!(3);
            s["mask"] = json!(0);
            s["codexSeason"] = json!(3);
            s["targetEnabled"] = json!({"engraving":false,"memory":true,"mask":true});
            s["s3"]["mask"] = json!(if enabled { "丢牌增伤" } else { "" });
            if i == 0 {
                s["s3"]["marks"] = json!(["自身增伤", ""]);
                s["s3"]["markStrict"] = json!([true, false]);
            }
            store.action(assets(), "save_script", draft).unwrap();
            let saved = LocalSettings::new(folder.path().into())
                .active(assets())
                .unwrap();
            let code = SettingsProfile::new("S3", saved)
                .unwrap()
                .export_ds1()
                .unwrap();
            let profile = SettingsProfile::import_ds1(&code, None, &catalog).unwrap();
            let settings = profile.settings();
            assert_eq!(settings.controls().checked(20), Some(enabled));
            let targets = settings.season().target_enabled.as_ref().unwrap();
            assert_eq!(targets.mask, enabled);
            assert!(targets.memory);
            assert_eq!(settings.season().s3.marks[0], "自身增伤");
            assert!(settings.season().s3.mark_strict[0]);
            let cfg = settings.compile(&catalog, false).unwrap();
            let run = Round::new(cfg.engine, cfg.round, GoalLedger::new(cfg.goals), 0);
            assert_eq!(run.config.power.mask_enabled, enabled);
            assert_eq!(run.goals.item(GoalKind::Mask).is_some(), enabled);
            assert_eq!(
                run.goals
                    .progress_rows()
                    .iter()
                    .any(|row| { row.kind == GoalKind::MaskEngraving && row.required }),
                enabled
            );
            assert_eq!(
                run.goals
                    .item(GoalKind::MaskEngraving)
                    .map(|g| g.required()),
                enabled.then_some(true)
            );
        }
    }

    #[test]
    fn s33_power_strictness_survives_save_ds1_and_actual_codex_switches() {
        use sugar_core::{GoalKind, GoalLedger, codex_entry::CodexDetails, round::Round};
        let catalog = SettingsCatalog::new(assets()).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        for (mask, memory, legacy) in [
            (true, false, false),
            (false, true, false),
            (true, true, true),
            (false, false, true),
        ] {
            let mut draft = edit(&store, 1);
            let values = &mut draft["values"];
            values["c19"] = json!(u8::from(memory));
            values["c21"] = json!(10);
            values["c22"] = json!(1);
            values["c23"] = json!(0);
            values["c40"] = json!(0);
            let s = &mut draft["seasonOptions"];
            s["season"] = json!(5);
            s["memory"] = json!(10);
            s["codexSeason"] = json!(5);
            s["targetEnabled"] = json!({"engraving":false,"memory":true,"mask":true});
            s["s3"]["mask"] = json!("丢牌增伤");
            s["s3"]["marks"] = json!(["自身增伤", ""]);
            s["s3"]["markStrict"] = json!([!mask, false]);
            if legacy {
                s.as_object_mut().unwrap().remove("maskStrict");
                s.as_object_mut().unwrap().remove("memoryStrict");
            } else {
                s["maskStrict"] = json!(mask);
                s["memoryStrict"] = json!(memory);
            }
            store.action(assets(), "save_script", draft).unwrap();
            let saved = LocalSettings::new(folder.path().into())
                .active(assets())
                .unwrap();
            let wire: Value = serde_json::from_slice(&saved.encode_active().unwrap()).unwrap();
            let ui = store.bootstrap(assets()).unwrap();
            for (key, expected) in [("maskStrict", mask), ("memoryStrict", memory)] {
                assert_eq!(wire["seasonOptions"].get(key).is_none(), mask == memory);
                assert_eq!(ui["seasonOptions"][key], expected);
            }
            let ds = SettingsProfile::new("S3 S5", saved)
                .unwrap()
                .export_ds1()
                .unwrap();
            let imported = SettingsProfile::import_ds1(&ds, None, &catalog).unwrap();
            assert_eq!(
                imported.settings().controls().choice(19),
                Some(u8::from(memory))
            );
            let cfg = imported.settings().compile(&catalog, false).unwrap();
            let fresh = || GoalLedger::new(cfg.goals.clone());
            let mut run = Round::new(cfg.engine, cfg.round.clone(), fresh(), 0);
            for (i, element) in [3, 5, 3].into_iter().enumerate() {
                run.config.entered_codex = Some(CodexDetails {
                    element: Some(element),
                    map: Some(1),
                });
                run.restart_with_config(i as u64 + 1, cfg.engine, cfg.round.clone(), fresh());
                for (kind, season, required) in [
                    (GoalKind::Mask, 3, mask),
                    (GoalKind::MaskEngraving, 3, !mask),
                    (GoalKind::Memory, 5, memory),
                ] {
                    assert_eq!(
                        run.goals.item(kind).map(|g| g.required()),
                        (element == season).then_some(required),
                        "{kind:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn s4_explicit_filters_survive_autosave_ds1_shop_and_navigation() {
        use sugar_core::{
            FrameSnapshot, GoalLedger, PageId, PageVisit, RuleContext,
            route_handlers::RouteObservation, season_s4::DesireTarget, seasons::SeasonState,
        };
        let catalog = SettingsCatalog::new(assets()).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        for (named, manual, inherit) in [
            (true, false, false),
            (true, false, true),
            (false, false, false),
            (true, true, false),
            (false, true, false),
        ] {
            let mut payload = edit(&store, 1);
            payload["values"]["c22"] = json!(1);
            payload["values"]["c23"] = json!(0);
            payload["values"]["c40"] = json!(0);
            let season = &mut payload["seasonOptions"];
            season["codexSeason"] = json!(4);
            season["desireTypes"] = if manual { json!(["探寻"]) } else { json!([]) };
            season["desireCards"] = if named {
                json!(["战后分析"])
            } else {
                json!([])
            };
            season["desireInheritance"] = if inherit {
                json!(["探寻", "探寻"])
            } else {
                json!([])
            };
            store.action(assets(), "save_script", payload).unwrap();
            let active = LocalSettings::new(folder.path().into())
                .active(assets())
                .unwrap();
            assert_eq!(active.season().desire_types.len(), usize::from(manual));
            let code = SettingsProfile::new("S4", active)
                .unwrap()
                .export_ds1()
                .unwrap();
            let imported = SettingsProfile::import_ds1(&code, None, &catalog).unwrap();
            assert_eq!(
                imported.settings().season().desire_types.len(),
                usize::from(manual)
            );
            let mut compiled = imported.settings().compile(&catalog, false).unwrap();
            let cfg = &compiled.round.season;
            assert!(match cfg.s4.target {
                DesireTarget::Composition { .. } => inherit,
                DesireTarget::Named { .. } => named && !inherit,
                DesireTarget::Types(_) => !named && manual,
                DesireTarget::None => !named && !manual,
            });
            let mut state = SeasonState::default();
            assert_eq!(
                state.desire_shop_target(cfg).map(|n| n.as_str()),
                named.then_some("战后分析")
            );
            let mut route = RouteObservation::default();
            state.configure_route(
                &RuleContext {
                    frame: FrameSnapshot::known(1, PageId::Route),
                    visit: PageVisit(1),
                    now_ms: 0,
                    has_suspended: false,
                },
                cfg,
                &Default::default(),
                &GoalLedger::new(compiled.goals),
                &mut compiled.round.routes,
                &mut route,
            );
            assert_eq!(
                route
                    .map_signals
                    .reward_weights
                    .is_some_and(|w| w.desire > 0.0),
                named || manual
            );
        }
    }

    #[test]
    fn y05_entry_pt_preserves_each_mode_across_save_reload_and_ds1() {
        let catalog = SettingsCatalog::new(assets()).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        let defaults = store.active(assets()).unwrap();
        assert_eq!(defaults.run().season_entry_minimum_pt, 0);
        assert_eq!(defaults.run().codex_entry_minimum_pt, 0);
        for (season, codex, expected) in [
            (0, 130, (0, 130)),
            (140, 150, (140, 150)),
            (160, 170, (160, 170)),
            (170, 0, (170, 0)),
            (131, 159, (140, 160)),
        ] {
            let mut draft = edit(&store, 1);
            draft["runOptions"]["seasonEntryMinimumPt"] = json!(season);
            draft["runOptions"]["codexEntryMinimumPt"] = json!(codex);
            store.action(assets(), "save_script", draft).unwrap();
            let saved = LocalSettings::new(folder.path().into())
                .active(assets())
                .unwrap();
            let code = SettingsProfile::new("最低 PT", saved)
                .unwrap()
                .export_ds1()
                .unwrap();
            let imported = SettingsProfile::import_ds1(&code, None, &catalog).unwrap();
            let cfg = imported
                .settings()
                .compile(&catalog, false)
                .unwrap()
                .round
                .codex;
            assert_eq!((cfg.season_minimum_pt, cfg.codex_minimum_pt), expected);
        }
    }

    #[test]
    fn y05_out_of_range_pt_remains_editable_and_only_blocks_its_own_mode() {
        let catalog = SettingsCatalog::new(assets()).unwrap();
        for (mode, key, old) in [
            (0, "seasonEntryMinimumPt", 120),
            (1, "codexEntryMinimumPt", 65535),
        ] {
            let mut draft = encode(&SugarSettings::defaults(&catalog).unwrap()).unwrap();
            draft["runOptions"][key] = json!(old);
            for chapter in [0usize, 1] {
                draft["values"]["c22"] = json!(chapter);
                draft["values"]["c23"] = draft["modeChoices"][chapter].clone();
                let settings = decode(&draft, &catalog).unwrap();
                assert_eq!(encode(&settings).unwrap()["runOptions"][key], old);
                let result = settings.compile(&catalog, false);
                if chapter == mode {
                    assert!(result.err().unwrap().to_string().contains("重新选择"));
                } else {
                    result.unwrap();
                }
            }
        }
    }

    #[test]
    fn manual_takeover_settings_default_off_and_compile_after_ds1_round_trip() {
        let catalog = SettingsCatalog::new(assets()).unwrap();
        let defaults = SugarSettings::defaults(&catalog).unwrap();
        assert!(!defaults.run().octopus_pause_on_target);
        assert!(!defaults.season().s5_pause_qualified_final_shop);
        let mut payload = encode(&defaults).unwrap();
        payload["runOptions"]["octopusPauseOnTarget"] = json!(true);
        payload["seasonOptions"]["s5PauseQualifiedFinalShop"] = json!(true);
        let active =
            SugarSettings::decode_active(&serde_json::to_vec(&payload).unwrap(), &catalog).unwrap();
        let code = SettingsProfile::new("手动接管", active)
            .unwrap()
            .export_ds1()
            .unwrap();
        let imported = SettingsProfile::import_ds1(&code, None, &catalog).unwrap();
        let compiled = imported.settings().compile(&catalog, false).unwrap();
        assert!(compiled.round.octopus.pause_on_target);
        assert!(compiled.round.season.s5.pause_qualified_final_shop);
    }

    #[test]
    fn custom_route_weights_round_trip_for_general_seasons_and_s3_stages() {
        use sugar_core::season_s3::S3Stage;

        let catalog = SettingsCatalog::new(assets()).unwrap();
        let defaults = SugarSettings::defaults(&catalog).unwrap();
        let mut payload = encode(&defaults).unwrap();
        payload["runOptions"]["routeWeights"] = json!([5, 1, 30, 0, 80, 0, 0, 40]);
        let (s1, s2, s5) = ([1; 8], [2; 8], [0; 8]);
        payload["seasonOptions"]["routeWeights"] = json!({"1":s1, "2":s2, "5":s5});
        payload["seasonOptions"]["s3"]["routeMode"] = json!("custom");
        payload["seasonOptions"]["s3"]["simpleMode"] = json!(false);
        payload["seasonOptions"]["s3"]["routeStyle"] = json!("stages");
        payload["seasonOptions"]["s3"]["stageWeights"] =
            json!({"huntOctopus":[70, 50, 0, 0, 15, 0, 0, 0]});
        let decode = |payload: &Value| {
            SugarSettings::decode_active(&serde_json::to_vec(payload).unwrap(), &catalog)
        };
        let settings = decode(&payload).unwrap();
        let code = SettingsProfile::new("自定义路线", settings.clone())
            .unwrap()
            .export_ds1()
            .unwrap();
        let imported = SettingsProfile::import_ds1(&code, None, &catalog).unwrap();
        assert_eq!(imported.settings(), &settings);
        let round = imported.settings().compile(&catalog, false).unwrap().round;
        assert_eq!(
            round.routes.map.general_weights,
            Some([5, 1, 30, 0, 80, 0, 0, 40])
        );
        assert_eq!(
            round.routes.map.season_weights,
            [Some([1; 8]), Some([2; 8]), None, None, Some([0; 8])]
        );
        assert_eq!(
            round.season.s3.stage_weights.get(&S3Stage::HuntOctopus),
            Some(&[70, 50, 0, 0, 15, 0, 0, 0])
        );

        payload["runOptions"]["routeWeights"][0] = json!(101);
        assert!(decode(&payload).is_err());
        payload["runOptions"]["routeWeights"][0] = json!(0);
        payload["seasonOptions"]["s3"]["stageWeights"]["huntOctopus"] = json!([2, 4]);
        assert!(decode(&payload).is_err());
    }

    #[test]
    fn neutral_card_labels_keep_rarity_and_event_maps_without_gameplay_data() {
        let metadata = json!({
            "configured": {"环绕之光": {"id":"test", "rarity": "legend", "tag": "ds05"}},
            "eventCards": {"无脸女": {"gameRarity":"legend", "maps":["幻象剧场"], "recipientGlyph": {"shape": 1}}},
        });
        let cards = sugar_core::opening_neutral::NeutralCatalog {
            configured: serde_json::from_value(metadata["configured"].clone()).unwrap(),
            ..Default::default()
        };
        let labels = neutral_card_labels(&metadata, &cards);
        assert_eq!(
            labels["环绕之光"],
            json!({"rarity":"legend","openingElements":[5]})
        );
        assert_eq!(
            labels["无脸女"],
            json!({"rarity":"event", "gameRarity":"legend", "maps":["幻象剧场"]})
        );
    }

    #[test]
    #[ignore = "requires the locally exported e69075966 runtime ZIP"]
    fn current_bootstrap_and_saved_draft_expose_all_neutral_cards() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let assets = Assets::load_runtime(root.join("artifacts/m6/runtime-data.zip")).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        let boot = store.bootstrap(&assets).unwrap();
        let labels = boot["neutralCardMetadata"].as_object().unwrap();
        assert_eq!(labels.len(), 79);
        assert_eq!(labels["无脸女"]["maps"], json!(["幻象剧场"]));

        let mut draft = encode(&store.active(&assets).unwrap()).unwrap();
        draft["values"]["c3"] = json!(true);
        draft["values"]["c5"] = json!(0);
        draft["runOptions"]["openingEvent"] = json!("neutral-card");
        let goals = json!([{"name":"无脸女", "count":4, "required":true}]);
        draft["runOptions"]["neutralCardGoals"] = goals.clone();
        store.action(&assets, "save", draft).unwrap();
        let loaded = store.bootstrap(&assets).unwrap();
        assert_eq!(loaded["runOptions"]["openingEvent"], "neutral-card");
        assert_eq!(loaded["runOptions"]["neutralCardGoals"], goals);
    }

    #[test]
    #[ignore = "requires local settings resources and catalogs"]
    fn advanced_run_controls_survive_a_stale_script_draft_and_ds1_profile() {
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        let stale = edit(&store, 2);
        let controls = json!({"cadence": 2, "delay": 1, "debug": true, "debugRecovery": true});
        store
            .action(assets(), "save_run_controls", controls.clone())
            .unwrap();
        let read = |store: &LocalSettings| {
            store
                .action(assets(), "read_run_controls", Value::Null)
                .unwrap()
        };
        assert_eq!(read(&store)["controls"], controls);
        let saved = store
            .action(assets(), "save_script", stale.clone())
            .unwrap();
        assert_eq!(saved["settings"]["values"]["c2"], 2);
        assert_eq!(read(&store)["controls"], controls);
        let snapshot = store
            .action(
                assets(),
                "profile_save",
                json!({
                    "name": "运行设置回归", "settings": stale, "useActiveRunControls": true,
                }),
            )
            .unwrap();
        let code = store
            .action(
                assets(),
                "profile_export",
                json!({
                    "id": snapshot["selected"],
                }),
            )
            .unwrap();
        let catalog = SettingsCatalog::new(assets()).unwrap();
        let decoded =
            SettingsProfile::import_ds1(code["code"].as_str().unwrap(), None, &catalog).unwrap();
        assert_eq!(json!(RunControls::from(decoded.settings())), controls);
    }

    #[test]
    #[ignore = "requires local settings resources and catalogs"]
    fn profile_page_can_snapshot_and_overwrite_the_latest_saved_settings() {
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        store.action(assets(), "save", edit(&store, 2)).unwrap();
        let saved = store
            .action(
                assets(),
                "profile_save",
                json!({"name":"当前设置","useActiveSettings":true}),
            )
            .unwrap();
        let id = saved["selected"].clone();
        store.action(assets(), "save", edit(&store, 1)).unwrap();
        let loaded = store
            .action(assets(), "profile_load", json!({"id":id,"confirmed":true}))
            .unwrap();
        assert_eq!(loaded["settings"]["values"]["c2"], 2);
        store.action(assets(), "save", edit(&store, 1)).unwrap();
        let overwrite = json!({"id":id,"name":"当前设置","useActiveSettings":true});
        assert!(
            store
                .action(assets(), "profile_save", overwrite.clone())
                .is_err()
        );
        let mut overwrite = overwrite;
        overwrite["confirmed"] = json!(true);
        store.action(assets(), "profile_save", overwrite).unwrap();
        let loaded = store
            .action(assets(), "profile_load", json!({"id":id,"confirmed":true}))
            .unwrap();
        assert_eq!(loaded["settings"]["values"]["c2"], 1);
    }

    #[test]
    #[ignore = "requires runtime catalog for opening destinies"]
    fn y03_only_new_settings_seed_recommendations() {
        let assets = Assets::load_runtime(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap()).unwrap();
        let catalog = SettingsCatalog::new(&assets).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        let boot = store.bootstrap(&assets).unwrap();
        let order = json!(["感应", "贪食", "激昂", "启示", "回忆", "摧残", "忍耐"]);
        assert_eq!(boot["recommendedDestinies"], order);
        assert_eq!(boot["runOptions"]["destinyPriority"], order);
        let fresh = store.active(&assets).unwrap();
        let map = fresh.compile(&catalog, false).unwrap().round.routes.map;
        assert!(map.general_weights.is_none() && map.season_weights.iter().all(Option::is_none));
        assert!(map.route_order.is_empty());
        for priority in [json!([]), json!(["忍耐", "激昂", "控制"])] {
            let mut record = encode(&fresh).unwrap();
            record["runOptions"]["destinyPriority"] = priority.clone();
            record["runOptions"]["routeWeights"] = json!([0, 0, 0, 0, 0, 0, 0, 0]);
            record["seasonOptions"]["routeWeights"] = json!({"4":[1,2,3,4,5,6,7,8]});
            record["seasonOptions"]["routePriority"]["5"] = json!([4, 1]);
            record["seasonOptions"]["s3"]["routeMode"] = json!("custom");
            record["seasonOptions"]["s3"]["stageWeights"] = json!({"mask":[8,7,6,5,4,3,2,1]});
            let saved =
                SugarSettings::decode_active(&serde_json::to_vec(&record).unwrap(), &catalog)
                    .unwrap();
            let ds1 = SettingsProfile::new("旧设置", saved.clone())
                .unwrap()
                .export_ds1()
                .unwrap();
            let imported = SettingsProfile::import_ds1(&ds1, None, &catalog).unwrap();
            assert_eq!(imported.settings(), &saved);
            store.persist_active(imported.settings(), None).unwrap();
            let back = store.bootstrap(&assets).unwrap();
            assert_eq!(back["runOptions"]["destinyPriority"], priority);
            assert_eq!(
                back["seasonOptions"]["s3"]["stageWeights"],
                record["seasonOptions"]["s3"]["stageWeights"]
            );
            assert_eq!(back["seasonOptions"]["routePriority"]["5"], json!([4, 1]));
            let compiled = imported.settings().compile(&catalog, false).unwrap().round;
            assert_eq!(compiled.routes.map.general_weights, Some([0; 8]));
            assert_eq!(
                compiled.routes.map.season_weights[3],
                Some([1, 2, 3, 4, 5, 6, 7, 8])
            );
            assert_eq!(
                compiled.cards.destiny_priority.len(),
                priority.as_array().unwrap().len()
            );
        }
    }

    #[test]
    #[ignore = "export default settings for the offline desktop UI replay"]
    fn export_entry_ui_fixture() {
        let dir = std::env::var_os("SUGAR_DASHBOARD_FIXTURE").unwrap();
        let assets = Assets::load_runtime(std::env::var_os("SUGAR_AUDIT_ASSETS").unwrap()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let defaults = LocalSettings::new(temp.path().into())
            .bootstrap(&assets)
            .unwrap();
        std::fs::write(
            Path::new(&dir).join("entry-ui.json"),
            serde_json::to_vec(&defaults).unwrap(),
        )
        .unwrap();
    }

    #[test]
    #[ignore = "requires local settings resources and catalogs"]
    fn saves_and_reloads_all_controls_with_catalog() {
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        store.action(assets(), "save", edit(&store, 2)).unwrap();
        assert_eq!(
            LocalSettings::new(folder.path().into())
                .active(assets())
                .unwrap()
                .controls()
                .choice(2),
            Some(2)
        );

        let boot = store.bootstrap(assets()).unwrap();
        assert_eq!(boot["controls"].as_array().unwrap().len(), 44);
        assert_eq!(boot["codexAffixes"].as_array().unwrap().len(), 10);
        assert!(
            boot["openingDestinies"]
                .as_object()
                .is_some_and(|pool| !pool.is_empty())
        );
        assert!(
            boot["eventCoverage"]
                .as_object()
                .is_some_and(|coverage| !coverage.is_empty())
        );
    }

    #[test]
    #[ignore = "requires local settings resources and catalogs"]
    fn ds1_import_detached_and_confirmed_load_persists() {
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        store.action(assets(), "save", edit(&store, 1)).unwrap();
        let original = fs::read(folder.path().join("settings.json")).unwrap();
        let mut profile = edit(&store, 2);
        // These controls have no desktop UI but older DS1 profiles still carry them.
        profile["values"]["c32"] = json!(3);
        profile["values"]["c36"] = json!(1);
        let saved = store
            .action(
                assets(),
                "profile_save",
                json!({"name":"备份","settings":profile}),
            )
            .unwrap();
        let code = store
            .action(assets(), "profile_export", json!({"id":saved["selected"]}))
            .unwrap();
        assert!(code["code"].as_str().unwrap().starts_with("DS1."));
        let imported = store
            .action(
                assets(),
                "profile_import",
                json!({"name":"导入","code":code["code"]}),
            )
            .unwrap();
        let id = &imported["selected"];
        assert_ne!(*id, saved["selected"]);
        assert_eq!(
            fs::read(folder.path().join("settings.json")).unwrap(),
            original
        );
        assert!(
            store
                .action(assets(), "profile_load", json!({"id":id}))
                .is_err()
        );
        let edited = store
            .action(assets(), "profile_rename", json!({"id":id,"name":"已更名"}))
            .unwrap();
        assert_eq!(edited["profiles"][1]["name"], "已更名");
        store
            .action(assets(), "profile_load", json!({"id":id,"confirmed":true}))
            .unwrap();
        assert_eq!(
            store.active(assets()).unwrap().controls().choice(2),
            Some(2)
        );
        let active = store.active(assets()).unwrap();
        assert_eq!(active.controls().choice(32), Some(3));
        assert_eq!(active.controls().choice(36), Some(1));
        store
            .action(
                assets(),
                "profile_delete",
                json!({"id":id,"confirmed":true}),
            )
            .unwrap();
        assert_eq!(
            store
                .action(assets(), "profile_list", json!({}))
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store.active(assets()).unwrap().controls().choice(2),
            Some(2)
        );
    }

    #[test]
    #[ignore = "requires local settings resources and catalogs"]
    fn capacity_and_invalid_records_preserve_previous_files() {
        let folder = tempfile::tempdir().unwrap();
        let store = LocalSettings::new(folder.path().into());
        let mut active = edit(&store, 0);
        for index in 1..=10 {
            store
                .action(
                    assets(),
                    "profile_save",
                    json!({"name":format!("方案{index}"),"settings":active}),
                )
                .unwrap();
        }
        let profiles = fs::read(folder.path().join("settings-profiles.json")).unwrap();
        assert!(
            store
                .action(
                    assets(),
                    "profile_save",
                    json!({"name":"第十一份","settings":active})
                )
                .is_err()
        );
        assert_eq!(
            fs::read(folder.path().join("settings-profiles.json")).unwrap(),
            profiles
        );

        store.action(assets(), "save", active.clone()).unwrap();
        let saved = fs::read(folder.path().join("settings.json")).unwrap();
        active["values"]["c2"] = json!(9);
        assert!(store.action(assets(), "save", active).is_err());
        assert_eq!(
            fs::read(folder.path().join("settings.json")).unwrap(),
            saved
        );
    }
}
