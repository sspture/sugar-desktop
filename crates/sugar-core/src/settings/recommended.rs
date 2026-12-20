use std::sync::OnceLock;

use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::Value;

use crate::entry::CultivationTarget;

use super::{EquipmentChoices, options::S5_INDICES};

#[derive(Deserialize, Serialize)]
pub struct RecommendedCatalog {
    pub guide: [String; 2],
    #[serde(deserialize_with = "read_builds")]
    pub builds: Vec<RecommendedBuild>,
    pub items: Vec<RecommendedItem>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendedBuild {
    pub id: String,
    pub memory: u8,
    pub character: CultivationTarget,
    pub aliases: Vec<String>,
    pub style: String,
    pub season: String,
    pub mode: String,
    pub map: String,
    pub season_feature: Option<String>,
    pub flexible_map: bool,
    pub equipment_choices: EquipmentChoices,
    pub game_preset_code: String,
}

fn read_builds<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<RecommendedBuild>, D::Error> {
    Vec::<Value>::deserialize(input)?
        .into_iter()
        .map(|row| {
            let id = row["id"].as_str().unwrap_or("<missing id>").to_owned();
            let build: RecommendedBuild = serde_json::from_value(row)
                .map_err(|error| D::Error::custom(format!("{id}: {error}")))?;
            if !S5_INDICES.contains(&build.memory) || build.memory == 14 {
                return Err(D::Error::custom(format!(
                    "{id}: invalid memory {}",
                    build.memory
                )));
            }
            Ok(build)
        })
        .collect()
}

#[derive(Deserialize, Serialize)]
pub struct RecommendedItem {
    pub id: String,
    pub name: String,
    pub slot: String,
    pub source: String,
    pub unlock: String,
}

pub fn recommended_catalog() -> &'static RecommendedCatalog {
    static CATALOG: OnceLock<RecommendedCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("recommended-s5.json")).expect("embedded S5 catalog")
    })
}

#[test]
fn invalid_recommended_memories_report_the_build_id() {
    let original: Value = serde_json::from_str(include_str!("recommended-s5.json")).unwrap();
    for invalid in [None, Some(Value::from(14)), Some(Value::from(20))] {
        let mut catalog = original.clone();
        let row = catalog["builds"][0].as_object_mut().unwrap();
        if let Some(index) = invalid {
            row.insert("memory".to_owned(), index);
        } else {
            row.remove("memory");
        }
        let error = serde_json::from_value::<RecommendedCatalog>(catalog)
            .err()
            .unwrap();
        assert!(error.to_string().contains("S5-01"), "{error}");
        assert!(error.to_string().contains("memory"), "{error}");
    }
}
