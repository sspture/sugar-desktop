use std::collections::BTreeMap;

use serde::Deserialize;
use sugar_assets::{Asset, Assets};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum NeutralRarity {
    Common,
    Rare,
    Legend,
    Event,
    Unique,
}

impl NeutralRarity {
    pub fn opening_drop(self) -> bool {
        matches!(self, Self::Rare | Self::Legend)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct NeutralMetadata {
    pub id: String,
    pub rarity: NeutralRarity,
    pub tag: String,
}

impl NeutralMetadata {
    pub fn available_in(&self, season: Option<u8>) -> bool {
        if self.tag.is_empty() {
            return true;
        }
        let Some(tag) = self.tag.strip_prefix("ds").and_then(|tag| tag.get(..2)) else {
            return false;
        };
        let Ok(tag) = tag.parse() else { return false };
        self.tag.ends_with("_ban") != (season == Some(tag))
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct RecipientGlyph {
    pub w: u32,
    pub h: u32,
    pub count: u32,
    pub mask: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventCardMetadata {
    pub rarity: NeutralRarity,
    pub game_rarity: NeutralRarity,
    pub card_id: String,
    pub maps: Vec<String>,
    pub seasons: Vec<u8>,
    pub options: BTreeMap<String, Vec<String>>,
    pub direct_options: Vec<String>,
    pub recipient_glyph: Option<RecipientGlyph>,
    pub recipient_source: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NeutralCatalog {
    pub configured: BTreeMap<String, NeutralMetadata>,
    pub pool_titles: Vec<String>,
    pub event_cards: BTreeMap<String, EventCardMetadata>,
}

impl NeutralCatalog {
    pub fn load(assets: &Assets) -> Result<Self, serde_json::Error> {
        let Some(Asset::Reference(reference)) = assets.entries.get("reference.json") else {
            return Ok(Self::default());
        };
        reference.data.get("中立卡开局掉落").map_or_else(
            || Ok(Self::default()),
            |value| serde_json::from_value(value.clone()),
        )
    }

    pub fn contains(&self, name: &str) -> bool {
        self.configured.contains_key(name) || self.event_cards.contains_key(name)
    }

    pub fn rarity(&self, name: &str) -> Option<NeutralRarity> {
        self.configured
            .get(name)
            .map(|card| card.rarity)
            .or_else(|| self.event_cards.get(name).map(|card| card.rarity))
    }
}
