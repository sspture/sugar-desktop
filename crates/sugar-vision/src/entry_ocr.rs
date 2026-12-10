use crate::{OcrLine, OcrProvider, OcrResult, OcrSite, Pixels, Rect};
use serde_json::Value;
use sugar_assets::Entry;
use sugar_core::codex_affixes::{AffixEvidence, AffixFamily, VisibleAffix};

pub(crate) fn for_site(
    provider: Option<&dyn OcrProvider>,
    site: OcrSite,
) -> Option<&dyn OcrProvider> {
    provider.filter(|p| p.supports(site))
}

pub(crate) fn lines(
    pixels: Pixels<'_>,
    provider: &dyn OcrProvider,
    site: OcrSite,
    area: Rect,
) -> Option<Vec<OcrLine>> {
    match provider.recognize(site, pixels.crop(area)?)? {
        OcrResult::Text(lines) => Some(lines),
        OcrResult::Number(_) => None,
    }
}

pub(crate) fn line(
    pixels: Pixels<'_>,
    provider: &dyn OcrProvider,
    site: OcrSite,
    area: Rect,
) -> Option<String> {
    let lines = lines(pixels, provider, site, area)?;
    let [line] = lines.as_slice() else {
        return None;
    };
    let text = normalize(&line.text);
    (!text.is_empty()).then_some(text)
}

pub(crate) fn normalize(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_whitespace())
        .map(|ch| match ch {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(u32::from(ch) - 0xfee0).unwrap_or(ch),
            _ => ch,
        })
        .collect()
}

pub(crate) fn affix_tag(
    text: &str,
    labels: &Value,
    has_digit_ink: bool,
) -> Result<VisibleAffix, Option<AffixFamily>> {
    let text = match text.chars().next() {
        Some('[') => text[1..].strip_suffix(']').ok_or(None)?,
        Some('【') => text
            .strip_prefix('【')
            .and_then(|body| body.strip_suffix('】'))
            .ok_or(None)?,
        _ => text,
    };
    let split = text
        .find(|ch: char| ch.is_ascii_digit())
        .unwrap_or(text.len());
    let (name, tier) = text.split_at(split);
    let mut matches = AffixFamily::ALL.into_iter().filter(|family| {
        let label = &labels[family.name()];
        label["name"].as_str() == Some(name)
            || label["aliases"]
                .as_array()
                .is_some_and(|names| names.iter().any(|alias| alias.as_str() == Some(name)))
    });
    let family = matches
        .next()
        .filter(|_| matches.next().is_none())
        .ok_or(None)?;
    let tier = match tier.as_bytes() {
        [] if family.max_tier() == 1 && !has_digit_ink => 1,
        [digit @ b'1'..=b'4'] if has_digit_ink => digit - b'0',
        _ => return Err(Some(family)),
    };
    if tier > family.max_tier() {
        return Err(Some(family));
    }
    Ok(VisibleAffix { family, tier })
}

pub(crate) fn read_affix(
    evidence: &mut AffixEvidence,
    pixels: Pixels<'_>,
    entry: &Entry,
    provider: &dyn OcrProvider,
    area: Rect,
    has_digit_ink: bool,
) {
    let read = line(pixels, provider, OcrSite::AffixTag, area)
        .ok_or(None)
        .and_then(|text| affix_tag(&text, &entry.codex_affixes["labels"], has_digit_ink));
    match read {
        Ok(tag) => {
            if !evidence.visible.contains(&tag) {
                evidence.visible.push(tag);
            }
        }
        Err(family) => {
            evidence.unread_rows += 1;
            evidence.unread_full_rows += 1;
            evidence.unread_tiers.extend(family);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn affix_whitelist_checks_all_families_with_pixel_and_tier_evidence() {
        let names = [
            "暴君", "精英", "疾病", "损失", "坏疽", "愤怒", "硬化", "复仇", "疏忽", "不安",
        ];
        let labels: Value = AffixFamily::ALL
            .into_iter()
            .zip(names)
            .map(|(family, name)| (family.name().to_owned(), json!({"name": name})))
            .collect::<serde_json::Map<_, _>>()
            .into();
        for (family, name) in AffixFamily::ALL.into_iter().zip(names) {
            let digit = family.max_tier();
            assert_eq!(
                affix_tag(&format!("【{name}{digit}】"), &labels, true),
                Ok(VisibleAffix {
                    family,
                    tier: digit
                })
            );
            assert_eq!(
                affix_tag(&format!("{name}{}", digit + 1), &labels, true),
                Err(Some(family))
            );
            assert_eq!(
                affix_tag(&format!("{name}1"), &labels, false),
                Err(Some(family))
            );
            if digit == 1 {
                assert_eq!(
                    affix_tag(name, &labels, false),
                    Ok(VisibleAffix { family, tier: 1 })
                );
                assert_eq!(affix_tag(name, &labels, true), Err(Some(family)));
            } else {
                assert_eq!(affix_tag(name, &labels, false), Err(Some(family)));
            }
        }
        assert_eq!(normalize(" ［ 疾 病 ２ ］ "), "[疾病2]");
        for text in [
            "",
            "HARDEN2",
            "[硬化2",
            "硬化2]",
            "硬",
            "疾病1级",
            "包含硬化2",
            "受损失2",
            "無法獲取存儲數據",
        ] {
            assert!(affix_tag(text, &labels, true).is_err(), "{text}");
        }
    }
}
