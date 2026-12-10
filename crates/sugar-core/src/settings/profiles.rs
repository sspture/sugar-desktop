use serde_json::{Value, json};

use super::{Result, SettingsCatalog, SettingsError, SettingsProfile, SugarSettings};

const CAPACITY: usize = 10;
const FILE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ProfileId(pub u128);

impl ProfileId {
    fn parse(raw: &Value) -> Result<Self> {
        let hex = raw
            .as_str()
            .filter(|hex| {
                hex.len() == 32
                    && hex
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            .ok_or(SettingsError::Invalid("profile id"))?;
        u128::from_str_radix(hex, 16)
            .map(Self)
            .map_err(|_| SettingsError::Invalid("profile id"))
    }
}

/// Local named snapshots. The host supplies IDs and owns persistence and explicit activation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SettingsProfiles {
    rows: Vec<(ProfileId, SettingsProfile)>,
}

impl SettingsProfiles {
    pub fn decode(raw: &[u8], catalog: &SettingsCatalog<'_>) -> Result<Self> {
        if raw.len() > FILE_LIMIT {
            return Err(SettingsError::TooLarge);
        }
        let data: Value = serde_json::from_slice(raw).map_err(|_| SettingsError::InvalidJson)?;
        let list = data["profiles"]
            .as_array()
            .filter(|_| data["version"] == 1)
            .ok_or(SettingsError::Invalid("profiles"))?;
        let mut profiles = Self::default();
        for row in list {
            let fields = row
                .as_object()
                .filter(|fields| fields.len() == 3)
                .ok_or(SettingsError::Invalid("profile row"))?;
            let id = ProfileId::parse(&row["id"])?;
            let name = fields
                .get("name")
                .and_then(Value::as_str)
                .ok_or(SettingsError::Invalid("profile name"))?;
            let settings = SugarSettings::from_record(&row["settings"], catalog, true)?;
            profiles.insert(id, SettingsProfile::new(name, settings)?)?;
        }
        Ok(profiles)
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let rows: Vec<_> = self
            .rows
            .iter()
            .map(|(id, profile)| {
                json!({"id":format!("{:032x}", id.0), "name":profile.name(),
                   "settings":profile.settings().record(false)})
            })
            .collect();
        let raw = serde_json::to_vec(&json!({"version":1,"profiles":rows}))
            .map_err(|_| SettingsError::InvalidJson)?;
        if raw.len() > FILE_LIMIT {
            return Err(SettingsError::TooLarge);
        }
        Ok(raw)
    }

    pub fn catalog(&self) -> impl ExactSizeIterator<Item = (ProfileId, &str)> {
        self.rows.iter().map(|(id, profile)| (*id, profile.name()))
    }

    pub fn get(&self, id: ProfileId) -> Option<&SettingsProfile> {
        self.rows
            .iter()
            .find(|(stored, _)| *stored == id)
            .map(|(_, profile)| profile)
    }

    pub fn insert(&mut self, id: ProfileId, profile: SettingsProfile) -> Result<()> {
        if self.rows.len() == CAPACITY {
            return Err(SettingsError::Invalid("profile capacity"));
        }
        if self
            .rows
            .iter()
            .any(|(other, row)| *other == id || row.name() == profile.name())
        {
            return Err(SettingsError::Invalid("duplicate profile id or name"));
        }
        self.rows.push((id, profile));
        Ok(())
    }

    pub fn replace(&mut self, id: ProfileId, profile: SettingsProfile) -> Result<()> {
        if self
            .rows
            .iter()
            .any(|(other, row)| *other != id && row.name() == profile.name())
        {
            return Err(SettingsError::Invalid("duplicate profile name"));
        }
        let (_, existing) = self
            .rows
            .iter_mut()
            .find(|(other, _)| *other == id)
            .ok_or(SettingsError::Invalid("profile id"))?;
        *existing = profile;
        Ok(())
    }

    pub fn remove(&mut self, id: ProfileId) -> Option<SettingsProfile> {
        let index = self.rows.iter().position(|(other, _)| *other == id)?;
        Some(self.rows.remove(index).1)
    }
}
