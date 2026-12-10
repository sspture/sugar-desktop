use std::io::Write;

use flate2::{Compression, Decompress, FlushDecompress, Status, write::ZlibEncoder};
use serde_json::json;

use super::{
    DATA_LIMIT, Result, SettingsCatalog, SettingsError, SugarSettings, decode_json, encode_json,
};

const PREFIX: &str = "DS1.";
const CODE_LIMIT: usize = 90_000;
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsProfile {
    name: String,
    settings: SugarSettings,
}

impl SettingsProfile {
    pub fn new(name: &str, settings: SugarSettings) -> Result<Self> {
        Ok(Self {
            name: valid_name(name)?,
            settings,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn settings(&self) -> &SugarSettings {
        &self.settings
    }

    /// Manual profile use hands the settings to the caller. Decoding a profile changes no active settings.
    pub fn into_settings(self) -> SugarSettings {
        self.settings
    }

    pub fn export_ds1(&self) -> Result<String> {
        let raw = encode_json(&json!({"name":self.name,"settings":self.settings.record(true)}))?;
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&raw)
            .map_err(|_| SettingsError::DamagedCode)?;
        let packed = encoder.finish().map_err(|_| SettingsError::DamagedCode)?;
        Ok(format!("{PREFIX}{}", encode_base64(&packed)))
    }

    pub fn import_ds1(
        code: &str,
        override_name: Option<&str>,
        catalog: &SettingsCatalog<'_>,
    ) -> Result<Self> {
        if code.chars().count() > CODE_LIMIT {
            return Err(SettingsError::TooLarge);
        }
        let encoded = code
            .trim()
            .strip_prefix(PREFIX)
            .ok_or(SettingsError::UnsupportedCode)?;
        let packed = decode_base64(encoded)?;
        let data = decode_json(&unpack(&packed)?)?;
        let object = data
            .as_object()
            .filter(|object| object.len() == 2 && object.contains_key("settings"))
            .ok_or(SettingsError::Invalid("DS1 envelope"))?;
        let original = valid_name(
            object
                .get("name")
                .and_then(serde_json::Value::as_str)
                .ok_or(SettingsError::Invalid("profile name"))?,
        )?;
        let mut settings = SugarSettings::from_record(&object["settings"], catalog, true)?;
        settings.run.clear_collection();
        Self::new(override_name.unwrap_or(&original), settings)
    }
}

fn unpack(packed: &[u8]) -> Result<Vec<u8>> {
    let mut raw = Vec::with_capacity(DATA_LIMIT + 1);
    let mut decoder = Decompress::new(true);
    let status = decoder
        .decompress_vec(packed, &mut raw, FlushDecompress::Finish)
        .map_err(|_| SettingsError::DamagedCode)?;
    if raw.len() > DATA_LIMIT {
        return Err(SettingsError::TooLarge);
    }
    if status != Status::StreamEnd || decoder.total_in() != packed.len() as u64 {
        return Err(SettingsError::DamagedCode);
    }
    Ok(raw)
}

fn valid_name(value: &str) -> Result<String> {
    let trimmed = value.trim();
    if !(1..=40).contains(&trimmed.chars().count())
        || value.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}')
    {
        return Err(SettingsError::Invalid("profile name"));
    }
    Ok(trimmed.to_owned())
}

fn encode_base64(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        for index in [a >> 2, (a & 3) << 4 | b >> 4] {
            encoded.push(char::from(ALPHABET[usize::from(index)]));
        }
        encoded.push(if chunk.len() > 1 {
            char::from(ALPHABET[usize::from((b & 15) << 2 | c >> 6)])
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            char::from(ALPHABET[usize::from(c & 63)])
        } else {
            '='
        });
    }
    encoded
}

fn decode_base64(text: &str) -> Result<Vec<u8>> {
    let code = text.as_bytes();
    let values = code.split(|b| *b == b'=').next().unwrap_or_default();
    let padding = code.len() - values.len();
    if code[values.len()..].iter().any(|&b| b != b'=') {
        return Err(SettingsError::DamagedCode);
    }
    let remainder = values.len() % 4;
    if !matches!((remainder, padding), (0, _) | (2, 2) | (3, 1)) {
        return Err(SettingsError::DamagedCode);
    }
    let mut decoded = Vec::with_capacity(values.len() * 3 / 4);
    let mut remainder = 0u32;
    let mut bits = 0u32;
    for &value in values {
        let value = match value {
            b'A'..=b'Z' => value - b'A',
            b'a'..=b'z' => value - b'a' + 26,
            b'0'..=b'9' => value - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return Err(SettingsError::DamagedCode),
        };
        remainder = remainder << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push((remainder >> bits) as u8);
        }
    }
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ds1_alphabet_and_padding_match_padded_python_codes() {
        for (raw, code) in [
            (&b""[..], ""),
            (&b"f"[..], "Zg=="),
            (&b"fo"[..], "Zm8="),
            (&b"foo"[..], "Zm9v"),
            (&[0xfb, 0xff, 0xef][..], "-__v"),
        ] {
            assert_eq!(encode_base64(raw), code);
            assert_eq!(decode_base64(code).unwrap(), raw);
        }
        assert_eq!(decode_base64("+//v").unwrap(), [0xfb, 0xff, 0xef]);
        for corrupt in ["foobar=", "Zg", "Zg=", "Zg===", "Zg==x", "Z g==", "👀"] {
            assert!(decode_base64(corrupt).is_err(), "{corrupt}");
        }
    }

    #[test]
    fn ds1_rejects_truncated_trailing_and_excess_expansion() {
        fn pack(bytes: &[u8]) -> Vec<u8> {
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(bytes).unwrap();
            encoder.finish().unwrap()
        }
        let mut exact = pack(&vec![b'0'; DATA_LIMIT]);
        assert_eq!(unpack(&exact).unwrap().len(), DATA_LIMIT);
        assert_eq!(
            unpack(&exact[..exact.len() - 1]),
            Err(SettingsError::DamagedCode)
        );
        exact.extend_from_slice(&pack(b"other stream"));
        assert_eq!(unpack(&exact), Err(SettingsError::DamagedCode));
        assert_eq!(
            unpack(&pack(&vec![0; DATA_LIMIT * 4])),
            Err(SettingsError::TooLarge)
        );
    }
}
