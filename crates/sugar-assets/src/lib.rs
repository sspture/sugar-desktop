//! Verified, lossless loading of assets from the v3-111 source tree.
mod json;
mod schema;
use json::UniqueJson;

pub use schema::*;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Read},
    path::Path,
};

pub const SOURCE_SHA256: &str = "44b3977db1b0b5d0235247f394adf505da3890967049fa22341a94c28672b09e";

#[derive(Debug, Deserialize, Serialize)]
struct Member {
    sha256: String,
    bytes: usize,
    fields: Option<usize>,
}

#[derive(Debug)]
pub enum Asset {
    Scenes(Scenes),
    Entry(Entry),
    Models(Models),
    Objects(Objects),
    Reference(Reference),
    Routes(Routes),
    PrivateScenes(PrivateScenes),
    EquipmentIcons(EquipmentIcons),
    Desire(Desire),
    Events(Events),
    Controls(Vec<Control>),
    MaskEffects(Vec<MaskEffect>),
    SettingsImport(DataMap),
    OpeningDestinies(BTreeMap<String, Destiny>),
    TargetNames(BTreeMap<String, String>),
    Html(String),
    Image {
        encoded: Vec<u8>,
        width: u32,
        height: u32,
    },
}

#[derive(Debug)]
pub struct Assets {
    pub entries: BTreeMap<String, Asset>,
    pub json_fields: usize,
}

fn fields(value: &Value) -> usize {
    match value {
        Value::Object(map) => map.len() + map.values().map(fields).sum::<usize>(),
        Value::Array(list) => list.iter().map(fields).sum(),
        _ => 0,
    }
}

fn identical(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            a == b
                || (a.is_f64() != b.is_f64()
                    && a.as_f64() == b.as_f64()
                    && a.as_f64()
                        .is_some_and(|n| n.abs() < 9_007_199_254_740_992.0))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| identical(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|other| identical(v, other)))
        }
        _ => a == b,
    }
}

fn typed<T: DeserializeOwned + Serialize>(tree: Value) -> Result<T> {
    let result = T::deserialize(&tree)?;
    ensure!(
        identical(&serde_json::to_value(&result)?, &tree),
        "typed JSON round-trip lost or changed fields"
    );
    Ok(result)
}

fn parse(name: &str, bytes: Vec<u8>, expected_fields: Option<usize>) -> Result<(Asset, usize)> {
    if name.ends_with(".json") {
        let UniqueJson(tree) = serde_json::from_slice(&bytes)?;
        let count = fields(&tree);
        ensure!(
            expected_fields.is_none_or(|expected| count == expected),
            "JSON field count mismatch"
        );
        let asset = match name {
            "scene_data.json" => Asset::Scenes(typed(tree)?),
            "entry_data.json" => Asset::Entry(typed(tree)?),
            "model_data.json" => Asset::Models(typed(tree)?),
            "object_data.json" => Asset::Objects(typed(tree)?),
            "reference.json" => Asset::Reference(typed(tree)?),
            "route_private.json" => Asset::Routes(typed(tree)?),
            "scene_private.json" => Asset::PrivateScenes(typed(tree)?),
            "equipment_icons.json" => Asset::EquipmentIcons(typed(tree)?),
            "desire_data.json" => Asset::Desire(typed(tree)?),
            "event_catalog.json" => Asset::Events(typed(tree)?),
            "controls.json" => Asset::Controls(typed(tree)?),
            "mask_effects.json" => Asset::MaskEffects(typed(tree)?),
            "settings-import.json" => Asset::SettingsImport(typed(tree)?),
            "destiny_opening.json" => Asset::OpeningDestinies(typed(tree)?),
            "target_names_tw.json" => Asset::TargetNames(typed(tree)?),
            _ => bail!("JSON member without a schema"),
        };
        return Ok((asset, count));
    }
    if name.ends_with(".html") {
        return Ok((Asset::Html(String::from_utf8(bytes)?), 0));
    }
    let format = image::ImageFormat::from_path(name)?;
    let (width, height) = image::load_from_memory_with_format(&bytes, format)?
        .into_rgba8()
        .dimensions();
    Ok((
        Asset::Image {
            encoded: bytes,
            width,
            height,
        },
        0,
    ))
}

impl Assets {
    pub fn load_pinned(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_pinned_zip(&fs::read(path)?)
    }

    pub fn load_runtime(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_runtime_zip(&fs::read(path)?)
    }

    pub fn from_pinned_zip(bytes: &[u8]) -> Result<Self> {
        ensure!(
            format!("{:x}", Sha256::digest(bytes)) == SOURCE_SHA256,
            "expected v3-111 source ZIP"
        );
        Self::read_zip(
            bytes,
            Some(serde_json::from_str(include_str!("../manifest.json"))?),
        )
    }

    pub fn from_runtime_zip(bytes: &[u8]) -> Result<Self> {
        Self::read_zip(bytes, None)
    }

    fn read_zip(bytes: &[u8], mut inventory: Option<BTreeMap<String, Member>>) -> Result<Self> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
        if let Some(inventory) = &inventory {
            ensure!(
                archive.len() == inventory.len(),
                "ZIP member count mismatch"
            );
        }
        let mut entries = BTreeMap::new();
        let mut json_fields = 0;
        for index in 0..archive.len() {
            let mut file = archive.by_index(index)?;
            let name = file.name().to_owned();
            ensure!(
                file.enclosed_name().is_some() && !file.is_dir() && !entries.contains_key(&name),
                "invalid or duplicate ZIP member {name}"
            );
            let member = inventory
                .as_mut()
                .map(|set| {
                    set.remove(&name)
                        .with_context(|| format!("unexpected member {name}"))
                })
                .transpose()?;
            if let Some(member) = &member {
                ensure!(file.size() == member.bytes as u64, "wrong size for {name}");
            }
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            if let Some(member) = &member {
                ensure!(
                    format!("{:x}", Sha256::digest(&bytes)) == member.sha256,
                    "wrong hash for {name}"
                );
            }
            let (asset, count) = parse(&name, bytes, member.and_then(|entry| entry.fields))
                .with_context(|| name.clone())?;
            json_fields += count;
            entries.insert(name, asset);
        }
        ensure!(
            inventory.is_none_or(|set| set.is_empty()),
            "missing ZIP members"
        );
        for required in [
            "scene_data.json",
            "entry_data.json",
            "model_data.json",
            "route_private.json",
            "scene_private.json",
        ] {
            ensure!(
                entries.contains_key(required),
                "missing required resource {required}"
            );
        }
        Ok(Self {
            entries,
            json_fields,
        })
    }

    pub fn scenes(&self) -> &Scenes {
        match &self.entries["scene_data.json"] {
            Asset::Scenes(value) => value,
            _ => unreachable!("validated assets contain scene data"),
        }
    }

    pub fn models(&self) -> &Models {
        match &self.entries["model_data.json"] {
            Asset::Models(value) => value,
            _ => unreachable!("validated assets contain model data"),
        }
    }

    pub fn entry(&self) -> &Entry {
        match &self.entries["entry_data.json"] {
            Asset::Entry(value) => value,
            _ => unreachable!("validated assets contain entry data"),
        }
    }

    pub fn routes(&self) -> &Routes {
        match &self.entries["route_private.json"] {
            Asset::Routes(value) => value,
            _ => unreachable!("validated assets contain route data"),
        }
    }

    pub fn private(&self) -> &PrivateScenes {
        match &self.entries["scene_private.json"] {
            Asset::PrivateScenes(value) => value,
            _ => unreachable!("validated assets contain private scene data"),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_non_baseline_zip() {
        assert!(super::Assets::from_pinned_zip(b"not an archive").is_err());
    }
    #[test]
    fn runtime_rejects_bad_archives_and_duplicate_object_keys() {
        assert!(super::Assets::from_runtime_zip(b"not an archive").is_err());
        assert!(
            super::parse(
                "settings-import.json",
                br#"{"outer":{"x":1,"x":2}}"#.to_vec(),
                None
            )
            .is_err()
        );
    }
}
