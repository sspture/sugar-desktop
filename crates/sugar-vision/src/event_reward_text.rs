//! Compare already-read reward text only on boards shared by multiple stages.
use serde_json::Value;
use sugar_assets::{Events, Objects};
use sugar_core::route_events::EventOption;

use super::event_ocr::{PanelText, normalized_chinese};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Feature<'a> {
    Credits(i16),
    CreditRequirement(u16),
    Health(i16),
    MaxHealth(i16),
    Pressure(i16),
    RandomGear(&'a str),
    PoolGear(&'a str),
    NamedGear(&'a str),
    StrengthenGear(&'a str),
    Flash(&'a str, bool, u16), // category, selected, count
    NamedCard(&'a str, u16),
    CardOffer(&'a str, u16),
    Remove(u16),
    Copy(u16),
}

fn number(text: &str) -> Option<u16> {
    text.parse().ok()
}

fn signed(text: &str) -> Option<i16> {
    matches!(text.as_bytes().first(), Some(b'+' | b'-'))
        .then(|| text.parse().ok())
        .flatten()
}

fn metric(text: &str) -> Option<i16> {
    for (prefix, sign) in [("增加", 1), ("恢复", 1), ("减少", -1), ("损失", -1)] {
        if let Some(value) = text.strip_prefix(prefix) {
            return number(value)
                .and_then(|value| i16::try_from(value).ok())
                .map(|value| sign * value);
        }
    }
    signed(text)
}

fn bracketed<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    line.strip_prefix(prefix)?
        .strip_suffix(']')
        .filter(|name| !name.is_empty())
}

fn flash_kind(code: &str) -> Option<&'static str> {
    match code {
        "" => Some("普通"),
        "SECRED" => Some("瑟克洛斯"),
        "CALIGO" => Some("卡利戈"),
        "VITOR" => Some("维托尔"),
        _ => None,
    }
}

fn pool_grade<'a>(text: &'a str, ending: &str) -> Option<&'a str> {
    let grade = text.strip_suffix(ending)?;
    let rarity = grade.strip_prefix("中立").unwrap_or(grade);
    matches!(rarity, "普通" | "稀有" | "传说" | "神话" | "稀有~传说").then_some(grade)
}

fn catalog_feature(line: &str) -> Option<Feature<'_>> {
    use Feature::*;
    let mut words = line.strip_prefix("执行：")?.split('；');
    let effect = words.next()?;
    let (head, name) = effect.split_once('：').unwrap_or((effect, ""));
    let quantity = words
        .next()
        .and_then(|word| number(word.strip_prefix("数量/强度 ")?));
    Some(match head {
        "随机获得装备" => RandomGear(pool_grade(name, "装备")?),
        "从预选池随机获得装备" => PoolGear(pool_grade(name, "装备")?),
        "获得指定装备" if !name.is_empty() => NamedGear(name),
        "强化指定装备" if !name.is_empty() => StrengthenGear(name),
        "获得指定卡牌" if !name.is_empty() => NamedCard(name, quantity?),
        "从候选卡牌中选择1张" | "从3张卡牌中选择1张" => {
            CardOffer(pool_grade(name, "卡牌")?, quantity?)
        }
        "选择持有卡牌移除" => Remove(quantity?),
        "选择持有卡牌复制" => Copy(quantity?),
        "随机重新闪光" | "选择重新闪光" => {
            Flash("普通", head == "选择重新闪光", quantity?)
        }
        "增加随机重新闪光机会（神话类别）" | "增加选择重新闪光机会（神话类别）" =>
        {
            let code = words.find_map(|word| word.strip_prefix("opt2="))?;
            Flash(flash_kind(code)?, head.contains("选择"), quantity?)
        }
        _ if effect.starts_with("信用点 ") => Credits(signed(effect.strip_prefix("信用点 ")?)?),
        _ if effect.starts_with("最大生命值百分比 ") => MaxHealth(signed(
            effect
                .strip_prefix("最大生命值百分比 ")?
                .strip_suffix('%')?,
        )?),
        _ if effect.starts_with("生命值百分比 ") => Health(signed(
            effect.strip_prefix("生命值百分比 ")?.strip_suffix('%')?,
        )?),
        _ if effect.starts_with("压力 ") => Pressure(signed(effect.strip_prefix("压力 ")?)?),
        _ => return None,
    })
}

fn seen_feature(line: &str) -> Option<Feature<'_>> {
    use Feature::*;
    if let Some(value) = line.strip_prefix("信用点不足") {
        return Some(CreditRequirement(number(value)?));
    }
    if let Some(value) = line.strip_prefix("信用点") {
        return Some(Credits(metric(value)?));
    }
    if let Some(value) = line
        .strip_prefix("消耗")
        .and_then(|value| value.strip_suffix("信用点"))
    {
        return Some(Credits(-i16::try_from(number(value)?).ok()?));
    }
    for prefix in ["所有主战员", "己方", ""] {
        if let Some(value) = line
            .strip_prefix(prefix)
            .and_then(|line| line.strip_prefix("压力"))
        {
            return Some(Pressure(metric(value)?));
        }
    }
    if let Some(value) = line.strip_prefix("最大生命值") {
        return Some(MaxHealth(metric(value.strip_suffix('%')?)?));
    }
    if let Some(value) = line.strip_prefix("生命值") {
        return Some(Health(metric(value.strip_suffix('%')?)?));
    }
    if let Some(name) = bracketed(line, "获得装备[") {
        return Some(NamedGear(name));
    }
    if let Some(name) = bracketed(line, "强化装备[") {
        return Some(StrengthenGear(name));
    }
    if let Some(gear) = line.strip_prefix("随机获得") {
        return Some(RandomGear(pool_grade(gear, "装备")?));
    }
    if let Some(name) = bracketed(line, "获得卡牌[") {
        return Some(NamedCard(name, 1));
    }
    if let Some(offer) = line
        .strip_prefix('从')
        .and_then(|line| line.strip_suffix("中选择1张"))
        .or_else(|| {
            line.strip_prefix("在随机")
                .and_then(|line| line.strip_suffix("中选择1张获得"))
        })
        && let Some((count, cards)) = offer.split_once('张')
    {
        return Some(CardOffer(pool_grade(cards, "卡牌")?, number(count)?));
    }
    for (prefix, selected) in [
        ("随机", false),
        ("选择", true),
        ("移除", false),
        ("复制", false),
    ] {
        if let Some((count, rest)) = line
            .strip_prefix(prefix)
            .and_then(|line| line.split_once('张'))
        {
            let count = number(count)?;
            return match (prefix, rest) {
                ("移除", "所选卡牌") => Some(Remove(count)),
                ("复制", "所选卡牌") => Some(Copy(count)),
                (_, "卡牌闪光") if matches!(prefix, "随机" | "选择") => {
                    Some(Flash("普通", selected, count))
                }
                _ => None,
            };
        }
    }
    let (count, target) = line
        .strip_prefix("赋予")?
        .strip_suffix("闪光")?
        .split_once('张')?;
    let (kind, selected) = if let Some(kind) = target.strip_prefix("随机卡牌") {
        (kind, false)
    } else {
        (target.strip_prefix("所选卡牌")?, true)
    };
    let kind = if kind.is_empty() { "普通" } else { kind };
    matches!(kind, "普通" | "瑟克洛斯" | "卡利戈" | "维托尔").then_some(Flash(
        kind,
        selected,
        number(count)?,
    ))
}

fn observed(body: &str) -> Vec<Feature<'_>> {
    body.split([',', '。', ';'])
        .filter_map(seen_feature)
        .collect()
}

pub(super) fn direct_named_gear(body: &str) -> Option<&str> {
    let mut equipment = None;
    for clause in body
        .split([',', '。', ';'])
        .filter(|clause| !clause.is_empty())
    {
        match seen_feature(clause)? {
            Feature::NamedGear(name) if equipment.is_none() => equipment = Some(name),
            Feature::Credits(amount) if amount > 0 => {}
            _ => return None,
        }
    }
    equipment
}

pub(super) fn dice_named_gear(body: &str) -> impl Iterator<Item = &str> {
    ["成功时", "失败时"]
        .into_iter()
        .filter_map(move |condition| {
            let dice = body.strip_prefix("滚动骰子")?;
            if !dice.starts_with(|c: char| c.is_ascii_digit()) {
                return None;
            }
            let (_, result) = dice.split_once(condition)?;
            let gear = result
                .trim_start_matches([',', ':'])
                .split([',', '。', ';'])
                .next()?;
            bracketed(gear, "获得装备[")
        })
}

fn expected(option: &Value) -> Vec<Feature<'_>> {
    let mut features = option["outcomes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(catalog_feature)
        .collect::<Vec<_>>();
    features.sort_unstable();
    features.dedup();
    features
}

pub(super) fn known_gear<'a>(
    catalog: &'a Events,
    objects: &'a Objects,
    name: &str,
) -> Option<&'a str> {
    if let Some(id) = objects.aliases.get(name).and_then(Value::as_str) {
        return Some(id);
    }
    let mut matches = catalog.equipment_labels.iter().filter(|(id, label)| {
        normalized_chinese(id) == name
            || label
                .as_str()
                .is_some_and(|text| normalized_chinese(text) == name)
    });
    let (id, _) = matches.next()?;
    matches.next().is_none().then_some(id.as_str())
}

pub(super) fn attach_named_pool_gear(
    catalog: &Events,
    objects: &Objects,
    stage: &str,
    panels: &[Option<PanelText>],
    options: &mut [EventOption],
) {
    let Some(declared) = catalog
        .events
        .iter()
        .find(|row| row["id"] == stage)
        .and_then(|row| row["options"].as_array())
    else {
        return;
    };
    for (option, panel) in options.iter_mut().zip(panels) {
        if let Some(panel) = panel
            && declared.iter().any(|row| {
                row["id"].as_str() == Some(option.key.as_str())
                    && expected(row)
                        .iter()
                        .any(|feature| matches!(feature, Feature::PoolGear(_)))
            })
        {
            for feature in observed(&panel.body) {
                if let Feature::NamedGear(name) = feature
                    && let Some(id) = known_gear(catalog, objects, name)
                {
                    option.visible_equipment = Some(id.into());
                    if !option
                        .direct
                        .equipment
                        .iter()
                        .any(|item| item.as_str() == id)
                    {
                        option.direct.equipment.push(id.into());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{dice_named_gear, direct_named_gear};

    #[test]
    fn dice_equipment_keeps_both_visible_results_conditional() {
        assert_eq!(
            dice_named_gear(
                "滚动骰子12成功时,获得装备[灿烂的孑然业火],失败时,获得装备[苍白孑然业火]"
            )
            .collect::<Vec<_>>(),
            ["灿烂的孑然业火", "苍白孑然业火"]
        );
        assert_eq!(dice_named_gear("成功时,获得装备[RFS-17]").count(), 0);
        assert_eq!(
            dice_named_gear("滚动骰子12失败时,随机获得装备[任意]").count(),
            0
        );
    }

    #[test]
    fn standalone_equipment_proof_requires_a_direct_positive_reward() {
        assert_eq!(
            direct_named_gear("获得装备[RFS-17],信用点增加40"),
            Some("RFS-17")
        );
        for body in [
            "成功时,获得装备[RFS-17]",
            "滚动骰子12,获得装备[RFS-17]",
            "获得装备[RFS-17],信用点减少40",
            "获得装备[RFS-17],信用点不足40",
            "获得装备[RFS-17],消耗40信用点",
            "无法获得装备[RFS-17]",
            "获得装备[RFS-17],获得装备[其他装备]",
            "获得装备[RFS-17],生命值减少40%",
        ] {
            assert_eq!(direct_named_gear(body), None, "{body}");
        }
    }
}

fn agrees(wanted: Feature<'_>, seen: Feature<'_>, gear_known: &impl Fn(&str) -> bool) -> bool {
    use Feature::*;
    match (wanted, seen) {
        (PoolGear(_), NamedGear(name)) => gear_known(name),
        // Generic random text can establish rarity, but doesn't prove a hidden pool.
        (PoolGear(_), RandomGear(_)) => false,
        (NamedGear(a), NamedGear(b)) | (StrengthenGear(a), StrengthenGear(b)) => {
            normalized_chinese(a) == b
        }
        (NamedCard(a, n), NamedCard(b, m)) => n == m && normalized_chinese(a) == b,
        (a, b) => a == b,
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Match {
    Unique(usize),
    NoDistinction,
    Incomplete(Vec<usize>),
    Conflict,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Support {
    Conflict,
    Partial,
    Complete,
}

pub(super) fn discriminate(
    options: &[Vec<&Value>],
    panels: &[Option<PanelText>],
    gear_known: impl Fn(&str) -> bool,
) -> Match {
    let mut viable = vec![Support::Complete; options.len()];
    let mut differing = false;
    for (slot, panel) in panels.iter().enumerate() {
        let profiles = options
            .iter()
            .map(|row| expected(row[slot]))
            .collect::<Vec<_>>();
        if profiles.iter().all(|profile| *profile == profiles[0]) {
            continue;
        }
        differing = true;
        let Some(panel) = panel.as_ref().filter(|panel| !panel.conflicting) else {
            return Match::Conflict;
        };
        let mut seen = observed(&panel.body);
        seen.sort_unstable();
        seen.dedup();
        for (status, profile) in viable.iter_mut().zip(profiles) {
            let supports = |&value| profile.iter().any(|&want| agrees(want, value, &gear_known));
            let evidence = if !seen.iter().all(supports) {
                Support::Conflict
            } else if !seen.is_empty()
                && profile.len() == seen.len()
                && profile
                    .iter()
                    .all(|&want| seen.iter().any(|&value| agrees(want, value, &gear_known)))
            {
                Support::Complete
            } else {
                // Clipped text still excludes a contradictory branch.
                Support::Partial
            };
            *status = (*status).min(evidence);
        }
    }
    let candidates = viable
        .iter()
        .enumerate()
        .filter_map(|(i, &status)| (status != Support::Conflict).then_some(i))
        .collect::<Vec<_>>();
    match candidates.as_slice() {
        [] => Match::Conflict,
        _ if !differing => Match::NoDistinction,
        [only] if viable[*only] == Support::Complete => Match::Unique(*only),
        _ => Match::Incomplete(candidates),
    }
}
