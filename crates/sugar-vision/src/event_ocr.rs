//! OCR verifies a complete board and maps catalog options to their visible slots.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use sha2::{Sha256, digest::Output};
use sugar_assets::{Asset, Assets, Events, Objects};
use sugar_core::route_events::{
    EventCandidate, EventEvidence, EventIdentity, EventPanelRead, EventPanelSafety,
    EventReviewIssue, EventStageId, EventTextReview, EventTitle,
};
use sugar_core::season_s4::DesireKind;

use crate::{Glyph, OcrLine, OcrProvider, OcrSite, Pixels, Rect, entry_ocr};

use super::{
    apply_event_binding, collapsed, event_digest, event_equipment_id, event_reward_text, read_rect,
    uses_locale,
};

#[derive(Clone, Debug, Eq, PartialEq)]
struct ChoiceBinding {
    event: String,
    options: Vec<String>,
}

enum RewardBindings {
    Verified(ChoiceBinding),
    Candidates(Vec<ChoiceBinding>),
    Conflict,
}

#[derive(Default)]
pub(crate) struct EventOcrCatalog {
    boards: BTreeMap<Vec<String>, Vec<ChoiceBinding>>,
    declaration_boards: BTreeMap<Vec<String>, Vec<ChoiceBinding>>,
    blocked: BTreeMap<Vec<String>, BTreeSet<String>>,
    labels: BTreeSet<String>,
    legacy: BTreeMap<Vec<String>, Vec<usize>>,
    by_title: BTreeMap<String, Vec<usize>>,
    repeated_boards: BTreeMap<Vec<String>, Vec<usize>>,
    collection_only: BTreeSet<String>,
    reflections: BTreeMap<String, (String, String)>,
}

pub(super) struct EventTextFrame<'a> {
    pub pixels: Pixels<'a>,
    pub columns: &'a [i32],
    pub full: &'a [Option<Glyph>],
    pub map: Option<&'a str>,
    pub element: Option<u8>,
    pub round: &'a super::RoundVisionContext<'a>,
}

pub(super) fn accept_workshop_review(review: &mut EventTextReview) {
    // The S5 rule owns this board. Missing text and conflicting options
    // still need review, even when the workshop itself is recognizable.
    if review.issue == Some(EventReviewIssue::UnknownOrder)
        && review
            .title
            .as_deref()
            .is_none_or(|title| title == "记忆工坊")
        && matches!(review.options.as_slice(), [first, second]
            if first.as_deref() == Some("精密加工记忆") && second.as_deref() == Some("就此离开"))
    {
        review.issue = None;
    }
}

#[cfg(test)]
#[test]
fn workshop_review_only_removes_the_catalog_miss_for_the_known_options() {
    let complete = EventTextReview {
        title: Some("记忆工坊".into()),
        options: vec![Some("精密加工记忆".into()), Some("就此离开".into())],
        issue: Some(EventReviewIssue::UnknownOrder),
    };
    let mut review = complete.clone();
    accept_workshop_review(&mut review);
    assert_eq!(review.issue, None);

    for mut review in [
        EventTextReview {
            options: vec![None, Some("就此离开".into())],
            ..complete.clone()
        },
        EventTextReview {
            options: vec![Some("就此离开".into()), Some("精密加工记忆".into())],
            ..complete.clone()
        },
        EventTextReview {
            title: Some("不同事件".into()),
            ..complete.clone()
        },
        EventTextReview {
            issue: Some(EventReviewIssue::UnverifiedBody),
            ..complete
        },
    ] {
        let issue = review.issue;
        accept_workshop_review(&mut review);
        assert_eq!(review.issue, issue);
    }
}

impl EventOcrCatalog {
    pub(crate) fn new(assets: &Assets) -> Self {
        let mut out = Self {
            reflections: serde_json::from_str(include_str!(concat!(
                env!("OUT_DIR"),
                "/s4-reflections.json"
            )))
            .expect("checked S4 title index"),
            ..Self::default()
        };
        let (Some(Asset::Events(catalog)), Some(Asset::Objects(objects))) = (
            assets.entries.get("event_catalog.json"),
            assets.entries.get("object_data.json"),
        ) else {
            return out;
        };
        let entries: BTreeMap<_, _> = catalog
            .events
            .iter()
            .filter_map(|row| Some((row["id"].as_str()?, row)))
            .collect();
        for (index, row) in catalog.events.iter().enumerate() {
            if let Some(title) = row["name"].as_str() {
                out.by_title
                    .entry(normalized_chinese(title))
                    .or_default()
                    .push(index);
            }
        }
        let mut boards: BTreeMap<Vec<String>, Vec<usize>> = BTreeMap::new();
        for (index, row) in catalog.events.iter().enumerate() {
            if let Some(options) = row["options"].as_array()
                && (1..=3).contains(&options.len())
                && let Some(mut labels) = options
                    .iter()
                    .map(|option| option["text"].as_str().map(option_label))
                    .collect::<Option<Vec<_>>>()
            {
                labels.sort_unstable();
                if !labels.windows(2).any(|pair| pair[0] == pair[1]) {
                    boards.entry(labels).or_default().push(index);
                }
            }
        }
        out.repeated_boards = boards
            .into_iter()
            .filter(|(_, rows)| {
                let mut titles = BTreeSet::new();
                rows.iter().any(|&index| {
                    catalog.events[index]["name"]
                        .as_str()
                        .is_some_and(|name| !titles.insert(normalized_chinese(name)))
                })
            })
            .collect();
        for row in entries.values() {
            if let Some(options) = row["options"].as_array() {
                out.labels.extend(
                    options
                        .iter()
                        .filter_map(|row| row["text"].as_str())
                        .map(option_label),
                );
                out.labels.extend(
                    options
                        .iter()
                        .filter_map(|option| {
                            cn_option_variant(option["id"].as_str()?, option["text"].as_str()?)
                        })
                        .map(str::to_owned),
                );
            }
        }
        let indexed = |binding: &Value| -> Option<_> {
            let event = binding["event"].as_str()?;
            let entry = *entries.get(event)?;
            let declared = entry["options"].as_array()?;
            let ids = binding["options"].as_array()?;
            let labels = ids
                .iter()
                .map(|id| {
                    let exact = declared.iter().find(|row| row["id"] == *id)?;
                    let name = option_label(exact["text"].as_str()?);
                    (!name.is_empty()).then_some(name)
                })
                .collect::<Option<Vec<_>>>()?;
            if !(1..=3).contains(&labels.len()) {
                return None;
            }
            Some((
                labels,
                ChoiceBinding {
                    event: event.to_owned(),
                    options: ids
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                },
            ))
        };
        let coverage = &objects.collection_coverage;
        if let Some(records) = coverage["collectionOnly"]["eventOptionFingerprints"].as_object() {
            for record in records
                .values()
                .filter(|row| uses_locale(row, Some("zh-CN")))
            {
                for binding in record["bindings"].as_array().into_iter().flatten() {
                    if let Some((text, binding)) = indexed(binding) {
                        out.collection_only.insert(binding.event.clone());
                        out.blocked.entry(text).or_default().insert(binding.event);
                    }
                }
            }
        }
        let mut register = |binding: &Value| {
            if let Some((text, choice)) = indexed(binding) {
                // Folded headings use the order index, not the title lookup.
                // Keep the same verified aliases available to both paths.
                for (i, (id, label)) in choice.options.iter().zip(&text).enumerate() {
                    if let Some(alias) = cn_option_variant(id, label) {
                        let mut visible = text.clone();
                        visible[i] = alias.to_owned();
                        let variants = out.boards.entry(visible).or_default();
                        if !variants.contains(&choice) {
                            variants.push(choice.clone());
                        }
                    }
                }
                let choices = out.boards.entry(text).or_default();
                if !choices.contains(&choice) {
                    choices.push(choice);
                }
            }
        };
        for (key, bound) in &catalog.bindings {
            if key.starts_with("cn-eq-board|") {
                if let Some((order, binding)) = indexed(bound) {
                    out.declaration_boards
                        .entry(order)
                        .or_default()
                        .push(binding);
                }
            } else {
                register(bound);
            }
        }
        for key in ["eventOptionFingerprints", "eventOptionTitleFingerprints"] {
            if let Some(records) = coverage[key].as_object() {
                for record in records
                    .values()
                    .filter(|row| uses_locale(row, Some("zh-CN")))
                {
                    for binding in record["bindings"].as_array().into_iter().flatten() {
                        register(binding);
                    }
                }
            }
        }
        // These original screen orders have independent archive labels but no runtime glyph binding.
        let archived: Vec<Value> = serde_json::from_str(include_str!(concat!(
            env!("OUT_DIR"),
            "/event-text-orders.json"
        )))
        .expect("checked original event orders");
        for bound in &archived {
            register(bound);
        }
        // Both CN captures show this follow-up in the same order.
        register(&json!({"event": "uk_404_s01_02b-1", "options": [
            "uk_404_s01_02b-1_s1", "uk_404_s01_02b-1_s2", "uk_404_s01_02b-1_s3"
        ]}));
        // Unobserved catalog orders are evidence of possible collisions, never of a verified board.
        for (&event, row) in &entries {
            let Some(options) = row["options"]
                .as_array()
                .filter(|v| (1..=3).contains(&v.len()))
            else {
                continue;
            };
            let ids: Vec<_> = options
                .iter()
                .filter_map(|row| row["id"].as_str())
                .collect();
            if let Some((text, choice)) = indexed(&json!({"event": event, "options": ids}))
                && !out
                    .boards
                    .get(&text)
                    .is_some_and(|known| known.contains(&choice))
            {
                out.blocked.entry(text).or_default().insert(choice.event);
            }
        }
        for (index, row) in objects
            .events
            .iter()
            .enumerate()
            .filter(|(_, row)| uses_locale(row, Some("zh-CN")))
        {
            let Some((id, policy)) = row["id"].as_str().zip(row["policy"].as_str()) else {
                continue;
            };
            if catalog.bindings.contains_key(&format!("{id}|{policy}")) {
                continue;
            }
            let Some(text) = row["options"].as_array().and_then(|options| {
                options
                    .iter()
                    .map(|option| option["text"].as_str().map(legacy_option_label))
                    .collect::<Option<Vec<_>>>()
            }) else {
                continue;
            };
            if text.iter().any(String::is_empty) {
                continue;
            }
            out.labels.extend(text.iter().cloned());
            let rows = out.legacy.entry(text).or_default();
            if !rows.iter().any(|&old| objects.events[old]["id"] == id) {
                rows.push(index);
            }
        }
        out
    }

    pub(super) fn bind(
        &self,
        catalog: &Events,
        objects: &Objects,
        provider: &dyn OcrProvider,
        frame: EventTextFrame<'_>,
        evidence: &mut EventEvidence,
    ) {
        let EventTextFrame {
            pixels,
            columns,
            full,
            map,
            element,
            round,
        } = frame;
        evidence.require_verified_options = true;
        let short = collapsed(pixels, &catalog.title_calibration) || folded_outline(pixels);
        let read_title = || {
            catalog
                .title_calibration
                .get("box")
                .and_then(read_rect)
                .and_then(|[x, y, w, h]| {
                    // Preserve the top and bottom strokes in the same single-line read.
                    let area = Rect {
                        x,
                        y: y - 2,
                        w,
                        h: h + 4,
                    };
                    entry_ocr::line(pixels, provider, OcrSite::EventHeader, area)
                })
                .map(|read| normalized_chinese(&read))
                .map(|title| {
                    if title == "子然业火" {
                        "孑然业火".to_owned()
                    } else {
                        title
                    }
                })
        };
        // A short outline can still contain a title. Only a catalog hit
        // overrides the outline, never just the bright strokes below it.
        let title = if !short {
            read_title()
        } else if evidence.selected_ordinal.is_none() && map_text_visible(pixels) {
            read_title().filter(|name| {
                self.by_title.contains_key(name) || self.reflections.contains_key(name)
            })
        } else {
            None
        };
        let folded = short && title.is_none();
        evidence.title_folded = folded;
        evidence.title = if folded {
            EventTitle::Collapsed
        } else {
            EventTitle::OcrAttempted
        };
        let mut review = EventTextReview {
            title: title.clone(),
            options: vec![None; columns.len()],
            issue: Some(EventReviewIssue::IncompleteOptions),
        };
        if evidence.options.len() != columns.len()
            || evidence
                .options
                .iter()
                .any(|option| option.available.is_none())
        {
            evidence.text_review = Some(review);
            return;
        }
        let read = |area| {
            // Crop extra ink for recognition only. The original panel remains
            // the safety boundary even if OCR loses the game's ellipsis.
            let crop = option_text_crop(pixels, area);
            let rows = entry_ocr::lines(pixels, provider, OcrSite::EventChoiceText, crop)
                .unwrap_or_default();
            let mut panel = self.read_panel(&rows, area);
            if let Some(panel) = &mut panel {
                panel.blank_body =
                    panel.body.is_empty() && uncovered_text_rows(pixels, area, &rows) == 0;
            }
            let proof = panel_safety(pixels, area, &rows, panel.as_ref());
            (panel, proof)
        };
        let (mut panels, mut panel_text): (Vec<_>, Vec<_>) = columns
            .iter()
            .enumerate()
            .map(|(index, &x)| {
                let shift = if evidence.selected_ordinal == Some(index + 1) {
                    -45
                } else {
                    0
                };
                let area = Rect {
                    x: x - 6,
                    y: 556 + shift,
                    w: 297,
                    h: 98,
                };
                let (panel, proof) = read(area);
                if panel.is_some() || shift == 0 {
                    return (panel, proof);
                }
                // A lifted option can overlap a bright sprite along the left margin.
                read(Rect {
                    x,
                    w: area.w - 6,
                    ..area
                })
            })
            .unzip();
        // A bright background can hide the raised marker or add a stray glyph
        // above the first label. Only retry the raised crop on this exact pair.
        if reflected_kind(&panels).is_none()
            && let [_, Some(random), Some(exit)] = panels.as_slice()
            && reflection_tail(random, exit)
            && let (Some(candidate), proof) = read(Rect {
                x: columns[0],
                y: 518,
                w: 263,
                h: 58,
            })
            && reflection_reward(&candidate).is_some()
        {
            panels[0] = Some(candidate);
            panel_text[0] = proof;
        }
        evidence.panel_text = panel_text;
        if let [_, _, Some(last)] = panels.as_mut_slice()
            && matches!(last.label.as_str(), "觊舰更深层的东西" | "凯觎更深层的东西")
            && last.body.starts_with("滚动骰子12")
        {
            last.label = "觊觎更深层的东西".into();
        }
        if let [_, _, Some(last)] = panels.as_mut_slice()
            && last.label == "闭上眼睛晴不看"
            && matches!(last.body.as_str(), "所有主战员压力减少9" | "己方压力减少9")
        {
            last.label = "闭上眼睛不看".into();
        }
        review.options = panels
            .iter()
            .map(|panel| panel.as_ref().map(|read| read.label.clone()))
            .collect();
        let labels = review.options.iter().cloned().collect::<Option<Vec<_>>>();
        if let Some(kind) = reflected_kind(&panels)
            && !title
                .as_ref()
                .is_some_and(|name| self.by_title.contains_key(name))
        {
            let known = title.as_ref().and_then(|name| self.reflections.get(name));
            if known.is_none_or(|(_, expected)| DesireKind::from_catalog(expected) == Some(kind)) {
                // The same choices appear under several titles. Bind the actual stage
                // only when it was read; folded boards still have a unique reward.
                evidence.reflected_desire = Some(kind);
                evidence.identity = EventIdentity::Verified;
                if let Some((stage, _)) = known {
                    evidence.name.clone_from(&title);
                    evidence.event_id = Some(stage.as_str().into());
                    evidence.stage = Some(stage.as_str().into());
                    evidence.title = EventTitle::Verified;
                }
                for (i, option) in evidence.options.iter_mut().enumerate() {
                    if let Some((stage, _)) = known {
                        option.key = format!("{stage}_s{}", i + 1).into();
                    }
                    option.label.clone_from(&review.options[i]);
                }
                review.issue = None;
                evidence.text_review = Some(review);
                return;
            }
        }
        let match_title = |event: &str| {
            title.as_ref().is_none_or(|title| {
                catalog.events.iter().any(|row| {
                    row["id"] == event
                        && row["name"]
                            .as_str()
                            .is_some_and(|name| normalized_chinese(name) == *title)
                })
            })
        };
        let exact = exact_board(objects, full);
        let by_reward = if exact.is_none() {
            labels.as_deref().and_then(|labels| {
                self.repeated_reward_bindings(catalog, objects, title.as_deref(), labels, &panels)
            })
        } else {
            None
        };
        let reward_checked = by_reward.is_some();
        let reward_verified = matches!(&by_reward, Some(RewardBindings::Verified(_)));
        let verified = if let Some(repeated) = by_reward {
            match repeated {
                RewardBindings::Verified(choice) => Some(choice),
                RewardBindings::Candidates(choices) => {
                    bind_catalog_candidates(catalog, evidence, choices);
                    review.issue = Some(EventReviewIssue::AmbiguousOrder);
                    None
                }
                RewardBindings::Conflict => {
                    evidence.identity = EventIdentity::Unknown;
                    review.issue = Some(EventReviewIssue::UnverifiedBody);
                    evidence.text_review = Some(review);
                    return;
                }
            }
        } else if let Some(bound) = text_variant(&panels)
            && match_title(&bound.event)
            && exact.as_ref().is_none_or(|other| other == &bound)
            && labels_match(catalog, &bound, &panels)
        {
            Some(bound)
        } else if let Some(labels) = &labels {
            let decision = self.unique(labels, match_title);
            match decision {
                Ok(bound) => {
                    if exact.as_ref().is_some_and(|visual| visual != bound) {
                        evidence.identity = EventIdentity::Ambiguous;
                        review.issue = Some(EventReviewIssue::ContradictingOrder);
                        evidence.text_review = Some(review);
                        return;
                    }
                    Some(bound.clone())
                }
                Err(identity) => {
                    evidence.identity = identity;
                    review.issue = Some(if identity == EventIdentity::Ambiguous {
                        EventReviewIssue::AmbiguousOrder
                    } else if self.boards.contains_key(labels) {
                        EventReviewIssue::ContradictingOrder
                    } else {
                        EventReviewIssue::UnknownOrder
                    });
                    exact
                        .as_ref()
                        .filter(|bound| {
                            match_title(&bound.event) && labels_match(catalog, bound, &panels)
                        })
                        .cloned()
                }
            }
        } else {
            exact
                .as_ref()
                .filter(|bound| match_title(&bound.event) && labels_match(catalog, bound, &panels))
                .cloned()
        };
        let verified = verified.or_else(|| {
            if reward_checked
                || exact.is_some()
                || review.issue != Some(EventReviewIssue::UnknownOrder)
            {
                return None;
            }
            self.corrected_order(labels.as_deref()?, &panels)
                .filter(|bound| match_title(&bound.event))
                .cloned()
        });
        let verified = verified.or_else(|| {
            (!reward_checked
                && evidence.identity != EventIdentity::Ambiguous
                && (title.as_deref() == Some("基尔肯的传令兵")
                    || title.is_none() && evidence.messenger))
                .then(|| messenger_binding(catalog, labels.as_deref()?))
                .flatten()
        });
        let verified = verified.or_else(|| {
            labels.as_ref()?;
            let title = title.as_deref()?;
            if reward_checked || exact.is_some() {
                return None;
            }
            let mut eligible = self.catalog_bindings(catalog, title, &panels);
            if let Ok(matches) = &mut eligible {
                prefer_context(catalog, matches, map, element);
            }
            match eligible {
                Ok(matches) if matches.len() == 1 => matches.into_iter().next(),
                Ok(matches) => {
                    bind_catalog_candidates(catalog, evidence, matches);
                    review.issue = Some(EventReviewIssue::AmbiguousOrder);
                    None
                }
                Err(issue) => {
                    if issue == EventReviewIssue::AmbiguousOrder {
                        evidence.identity = EventIdentity::Ambiguous;
                    }
                    review.issue = Some(issue);
                    None
                }
            }
        });
        let verified = verified.or_else(|| {
            if reward_checked || exact.is_some() || evidence.identity == EventIdentity::Ambiguous {
                return None;
            }
            // These orders were reviewed for a declaration. Leave the ordinary
            // fallback unchanged when the player has no related intent.
            let order = labels.as_deref()?;
            let rows = self.declaration_boards.get(order)?;
            let [binding] = rows.as_slice() else {
                return None;
            };
            if !match_title(&binding.event)
                || self
                    .blocked
                    .get(order)
                    .is_some_and(|ids| ids.iter().any(|id| id != &binding.event && match_title(id)))
            {
                return None;
            }
            let event_cfg = &round.config.routes.event;
            let s3_event_gear_first = round.config.prioritize_s3_event_gear();
            let has_preference = event_cfg
                .preferred
                .iter()
                .any(|(stage, options)| stage.as_str() == binding.event && !options.is_empty());
            let has_declaration_target = catalog
                .declaration_rewards
                .get(&binding.event)
                .is_some_and(|rewards| {
                    round
                        .goals
                        .event_equipment_targets(s3_event_gear_first)
                        .any(|(name, _)| {
                            rewards
                                .iter()
                                .any(|reward| event_equipment_id(catalog, reward) == name.as_str())
                        })
                });
            let can_engrave_worn_event_gear = s3_event_gear_first
                && round.goals.needs_event_gear_engraving()
                && catalog
                    .events
                    .iter()
                    .find(|row| row["id"] == binding.event)
                    .and_then(|row| row["options"].as_array())
                    .is_some_and(|options| {
                        options.iter().any(|option| {
                            option["id"]
                                .as_str()
                                .is_some_and(|id| binding.options.iter().any(|known| known == id))
                                && crate::season_evidence::provides_equipment_engraving(option)
                        })
                    });
            (!event_cfg.collecting
                && (has_preference || has_declaration_target || can_engrave_worn_event_gear))
                .then(|| binding.clone())
        });
        let Some(bound) = verified else {
            if labels.is_none()
                && exact.is_none()
                && let Some(title) = title.as_deref()
            {
                self.bind_readable_choices(catalog, title, &panels, evidence, &mut review);
            }
            if let Some(labels) = labels.as_deref()
                && evidence.options.len() == labels.len()
                && let Some(branches) =
                    gallery_appraisal_branches(catalog, title.as_deref(), folded, labels, &panels)
            {
                // The three reward branches share this board. Keep their reward
                // identities unbound and let the actual reward page drive accounting.
                evidence.identity = EventIdentity::Ambiguous;
                evidence.verified_fixed_choice = Some(3);
                evidence.title = EventTitle::Verified;
                evidence.name = Some("渴望的品鉴".into());
                for (option, label) in evidence.options.iter_mut().zip(labels) {
                    option.label = Some(label.clone());
                }
                evidence.catalog_candidates = branches
                    .into_iter()
                    .map(|branch| EventCandidate {
                        stage: branch.event.into(),
                        options: evidence
                            .options
                            .iter()
                            .zip(branch.options)
                            .map(|(panel, id)| {
                                let mut option = panel.clone();
                                option.key = id.into();
                                option
                            })
                            .collect(),
                    })
                    .collect();
                review.issue = None;
                evidence.text_review = Some(review);
                return;
            }
            if evidence.identity == EventIdentity::Unknown
                && let Some(labels) = labels
                && let Some([index]) = self.legacy.get(&labels).map(Vec::as_slice)
                && self.blocked.get(&labels).is_none_or(|blocked| {
                    blocked.is_empty()
                        || objects.events[*index]["id"] == "s5-44"
                            && title.as_deref() == Some("创世前的计划")
                            && blocked.len() == 1
                            && blocked.contains("uk_404_s01_15a")
                })
                && panels.iter().flatten().all(|p| !p.conflicting)
            {
                let row = &objects.events[*index];
                let mut candidate = evidence.clone();
                if super::apply_legacy_options(catalog, row, false, &mut candidate).is_some() {
                    candidate.stage = row["id"].as_str().map(EventStageId::from);
                    if row["id"] == "s5-44" && title.as_deref() == Some("创世前的计划") {
                        candidate.name = title.clone();
                    }
                    candidate.title = if folded {
                        EventTitle::Collapsed
                    } else {
                        EventTitle::Verified
                    };
                    *evidence = candidate;
                }
            }
            if evidence.identity == EventIdentity::Verified {
                review.issue = None;
            } else if matches!(
                review.issue,
                Some(
                    EventReviewIssue::UnknownOrder
                        | EventReviewIssue::IncompleteOptions
                        | EventReviewIssue::AmbiguousOrder
                )
            ) {
                for ((option, panel), read) in evidence
                    .options
                    .iter_mut()
                    .zip(&panels)
                    .zip(&evidence.panel_text)
                {
                    if option.available == Some(true)
                        && read.safety == EventPanelSafety::Ordinary
                        && let Some(panel) = panel.as_ref().filter(|panel| !panel.conflicting)
                        && !["购买", "竞拍", "付款", "支付", "兑换", "出售"]
                            .iter()
                            .any(|verb| panel.label.contains(verb))
                        && let Some(name) = event_reward_text::direct_named_gear(&panel.body)
                        && let Some(id) = event_reward_text::known_gear(catalog, objects, name)
                    {
                        option.visible_equipment = Some(id.into());
                    }
                }
                if evidence.catalog_candidates.is_empty() {
                    let mut direct =
                        evidence
                            .options
                            .iter()
                            .zip(&panels)
                            .filter_map(|(option, panel)| {
                                option.visible_equipment.as_ref()?;
                                panel.as_ref()
                            });
                    if let (Some(panel), None) = (direct.next(), direct.next()) {
                        evidence.equipment_preference_scope = self.equipment_preference_scope(
                            catalog,
                            title.as_deref(),
                            &panel.label,
                        );
                    }
                }
            }
            evidence.text_review = Some(review);
            return;
        };
        if !bodies_match(catalog, &bound, &panels, exact.as_ref() == Some(&bound)) {
            evidence.identity = EventIdentity::Unknown;
            review.issue = Some(EventReviewIssue::UnverifiedBody);
            evidence.text_review = Some(review);
            return;
        }
        let stage = EventStageId::from(bound.event.as_str());
        if apply_event_binding(
            catalog,
            &json!({"event": bound.event, "options": bound.options}),
            &stage,
            evidence,
        )
        .is_none()
        {
            review.issue = Some(EventReviewIssue::UnknownOrder);
            evidence.text_review = Some(review);
            return;
        }
        evidence.option_variant = catalog
            .events
            .iter()
            .find(|row| row["id"] == bound.event)
            .and_then(|row| row["options"].as_array())
            .is_some_and(|options| missing_unconditional_option(options, &bound.options));
        for (option, panel) in evidence.options.iter_mut().zip(&panels) {
            option.repeats |= option.next_stages.contains(&stage)
                && panel
                    .as_ref()
                    .is_some_and(|panel| panel.body.contains("事件重复"));
            if let Some(panel) = panel
                && option.label.as_deref().and_then(|previous| {
                    cn_option_variant(option.key.as_str(), &option_label(previous))
                }) == Some(panel.label.as_str())
            {
                option.label = Some(panel.label.clone());
            }
        }
        review.issue = None;
        evidence.text_review = Some(review);
        evidence.title = if folded {
            EventTitle::Collapsed
        } else if title.is_some() {
            EventTitle::Verified
        } else {
            EventTitle::OcrAttempted
        };
        evidence.messenger |= bound.event.starts_with("uk_sys_s02_01");
        // Preserve the older per-stage anchor/benefit table if it was the only
        // screen-order source. The full-board branch already uses panel centers.
        let mut legacy = objects.events.iter().filter(|row| {
            uses_locale(row, Some("zh-CN"))
                && row["id"]
                    .as_str()
                    .zip(row["policy"].as_str())
                    .and_then(|(id, policy)| catalog.bindings.get(&format!("{id}|{policy}")))
                    .is_some_and(|v| {
                        v["event"] == bound.event
                            && v["options"].as_array().is_some_and(|ids| {
                                ids.iter()
                                    .map(Value::as_str)
                                    .eq(bound.options.iter().map(|id| Some(id.as_str())))
                            })
                    })
        });
        let first_legacy = legacy.next();
        evidence.needs_waypoint = first_legacy.is_some_and(|row| row["routeContext"] == true)
            || legacy.clone().any(|row| row["routeContext"] == true);
        let anchored = full
            .iter()
            .map(Option::as_ref)
            .collect::<Option<Vec<_>>>()
            .is_some_and(|glyphs| {
                super::board_binding(
                    &objects.collection_coverage["eventOptionFingerprints"],
                    &glyphs,
                    Some("zh-CN"),
                )
                .is_some()
            });
        if let Some(row) =
            first_legacy.filter(|reference| legacy.all(|peer| same_anchors(reference, peer)))
            && !anchored
        {
            let mut candidate = evidence.clone();
            if super::apply_legacy_options(catalog, row, true, &mut candidate).is_some() {
                candidate.title = evidence.title;
                *evidence = candidate;
            }
        }
        if reward_verified
            || exact.as_ref() == Some(&bound)
                && panels
                    .iter()
                    .flatten()
                    .any(|panel| panel.body.contains("获得装备["))
        {
            event_reward_text::attach_named_pool_gear(
                catalog,
                objects,
                &bound.event,
                &panels,
                &mut evidence.options,
            );
        }
        for (option, panel) in evidence.options.iter_mut().zip(&panels) {
            if let Some(panel) = panel
                && !option.direct.equipment.is_empty()
            {
                let resolve = |name| event_reward_text::known_gear(catalog, objects, name);
                if let Some(name) =
                    event_reward_text::direct_named_gear(&panel.body).and_then(resolve)
                {
                    option
                        .conditional_equipment
                        .retain(|gear| gear.as_str() != name);
                }
                for name in event_reward_text::dice_named_gear(&panel.body).filter_map(resolve) {
                    let name = sugar_core::GoalName::from(name);
                    if option.direct.equipment.contains(&name)
                        && !option.conditional_equipment.contains(&name)
                    {
                        option.conditional_equipment.push(name);
                    }
                }
            }
            option.opening_remove_two = evidence.messenger && option.direct.remove == 2;
        }
    }

    fn repeated_reward_bindings(
        &self,
        catalog: &Events,
        objects: &Objects,
        title: Option<&str>,
        labels: &[String],
        panels: &[Option<PanelText>],
    ) -> Option<RewardBindings> {
        let mut order = labels.to_vec();
        order.sort_unstable();
        let rows = self.repeated_boards.get(&order)?;
        let matching_title = title.or(catalog.events[*rows.first()?]["name"].as_str())?;
        let mut candidates = Vec::new();
        let mut options = Vec::new();
        for &index in rows {
            let row = &catalog.events[index];
            if normalized_chinese(row["name"].as_str()?) != matching_title {
                // A folded heading cannot distinguish different titles sharing this order.
                title?;
                continue;
            }
            let event = row["id"].as_str()?;
            if self.collection_only.contains(event) {
                return None;
            }
            let declared = row["options"].as_array()?;
            let ordered = labels
                .iter()
                .map(|label| {
                    declared
                        .iter()
                        .find(|option| option_label_matches(option, label))
                })
                .collect::<Option<Vec<_>>>()?;
            candidates.push(ChoiceBinding {
                event: event.to_owned(),
                options: ordered
                    .iter()
                    .map(|option| option["id"].as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()?,
            });
            options.push(ordered);
        }
        if candidates.len() < 2 {
            return None;
        }
        Some(
            match event_reward_text::discriminate(&options, panels, |name| {
                event_reward_text::known_gear(catalog, objects, name).is_some()
            }) {
                event_reward_text::Match::Unique(index) => {
                    RewardBindings::Verified(candidates.swap_remove(index))
                }
                event_reward_text::Match::Incomplete(indices) => RewardBindings::Candidates(
                    candidates
                        .into_iter()
                        .enumerate()
                        .filter_map(|(i, candidate)| indices.contains(&i).then_some(candidate))
                        .collect(),
                ),
                event_reward_text::Match::Conflict => RewardBindings::Conflict,
                event_reward_text::Match::NoDistinction => return None,
            },
        )
    }

    fn unique(
        &self,
        text: &[String],
        allow: impl Fn(&str) -> bool,
    ) -> Result<&ChoiceBinding, EventIdentity> {
        let mut known = self
            .boards
            .get(text)
            .into_iter()
            .flatten()
            .filter(|r| allow(&r.event));
        let exact = known.next().ok_or(EventIdentity::Unknown)?;
        if known.next().is_some()
            || self
                .blocked
                .get(text)
                .is_some_and(|ids| ids.iter().any(|id| id != &exact.event && allow(id)))
        {
            return Err(EventIdentity::Ambiguous);
        }
        Ok(exact)
    }

    fn corrected_order(
        &self,
        labels: &[String],
        panels: &[Option<PanelText>],
    ) -> Option<&ChoiceBinding> {
        let [Some(a), Some(b), Some(c)] = panels else {
            return None;
        };
        // Only extend the two attested OCR confusions to unmatched boards. A change in the rewards must not qualify.
        let (slot, expected, read) = match (a.body.as_str(), b.body.as_str(), c.body.as_str()) {
            (
                "获得装备[粉碎的使者之翼]",
                "在所选主战员3张稀有及以上卡牌中选择1张复制",
                "所有主战员压力减少6,生命值恢复100%" | "己方压力减少6,生命值恢复100%",
            ) => (0, '殓', '验'),
            (
                "赋予选择装备刻印效果",
                "信用点增加200",
                "生命值减少20%,赋予1张随机卡牌卡利戈闪光",
            ) => (2, '洒', '酒'),
            _ => return None,
        };
        let other = 2 - slot;
        if labels.len() != 3 || labels[1] == labels[other] || self.labels.contains(&labels[slot]) {
            return None;
        }
        // The two distinct exact anchors must identify a single recorded order
        // even when including catalog-only alternatives.
        let agrees = |order: &&Vec<String>| {
            order.len() == 3 && order[1] == labels[1] && order[other] == labels[other]
        };
        let mut orders = self.boards.keys().filter(agrees);
        let order = orders.next()?;
        if orders.next().is_some()
            || self.blocked.keys().filter(agrees).any(|peer| peer != order)
            || single_difference(&order[slot], &labels[slot]) != Some((expected, read))
        {
            return None;
        }
        self.unique(order, |_| true).ok()
    }

    fn bind_readable_choices(
        &self,
        catalog: &Events,
        title: &str,
        panels: &[Option<PanelText>],
        evidence: &mut EventEvidence,
        review: &mut EventTextReview,
    ) {
        // An unread panel could distinguish two stages sharing a heading.
        if !matches!(self.by_title.get(title).map(Vec::as_slice), Some([_])) {
            return;
        }
        let bound = match self.catalog_bindings(catalog, title, panels) {
            Ok(mut matches) if matches.len() == 1 => matches.remove(0),
            Err(issue @ (EventReviewIssue::UnverifiedBody | EventReviewIssue::AmbiguousOrder)) => {
                review.issue = Some(issue);
                return;
            }
            _ => return,
        };
        let mut options = evidence.options.clone();
        for (index, (option, key)) in options.iter_mut().zip(bound.options).enumerate() {
            if key.is_empty()
                || option.available != Some(false)
                    && evidence.panel_text[index].safety == EventPanelSafety::Unread
            {
                option.available = None;
            }
            option.key = key.into();
            option.repeats |= panels[index]
                .as_ref()
                .is_some_and(|panel| panel.body.contains("事件重复"));
        }
        evidence.catalog_candidates.push(EventCandidate {
            stage: bound.event.into(),
            options,
        });
    }

    fn equipment_preference_scope(
        &self,
        catalog: &Events,
        title: Option<&str>,
        label: &str,
    ) -> Option<Vec<EventStageId>> {
        // A folded title can be scoped by an exact option label only if that
        // label belongs to one catalog heading. Include every stage under it.
        let mut headings = catalog
            .events
            .iter()
            .filter(|row| {
                row["options"].as_array().is_some_and(|options| {
                    options
                        .iter()
                        .any(|option| option_label_matches(option, label))
                })
            })
            .filter_map(|row| row["name"].as_str().map(normalized_chinese))
            .filter(|name| title.is_none_or(|title| title == name));
        let name = headings.next()?;
        if headings.any(|other| other != name) {
            return None;
        }
        self.by_title
            .get(&name)?
            .iter()
            .map(|&index| catalog.events[index]["id"].as_str().map(EventStageId::from))
            .collect()
    }

    fn catalog_bindings(
        &self,
        catalog: &Events,
        title: &str,
        panels: &[Option<PanelText>],
    ) -> Result<Vec<ChoiceBinding>, EventReviewIssue> {
        use EventReviewIssue::{AmbiguousOrder, IncompleteOptions, UnknownOrder, UnverifiedBody};

        let unread = panels.iter().filter(|panel| panel.is_none()).count();
        if unread == panels.len() {
            return Err(IncompleteOptions);
        }
        let candidates = self
            .by_title
            .get(title)
            .into_iter()
            .flatten()
            .filter_map(|&index| {
                let row = &catalog.events[index];
                let options = row["options"].as_array()?;
                let mut repeated = false;
                let visible = panels
                    .iter()
                    .map(|panel| {
                        let Some(panel) = panel else {
                            return Some(None);
                        };
                        let label = &panel.label;
                        let mut matches = options
                            .iter()
                            .filter(|option| option_label_matches(option, label));
                        let mut similar;
                        if matches.clone().next().is_none() {
                            if unread > 0 {
                                return None;
                            }
                            similar = options.iter().filter(|option| similar_label(option, label));
                            let option = similar.next()?;
                            repeated |= similar.next().is_some();
                            return Some(Some(option));
                        }
                        let option = matches.next()?;
                        repeated |= matches.next().is_some();
                        Some(Some(option))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some((row, visible, options, repeated))
            });
        let mut result = Vec::new();
        let mut issue = UnknownOrder;
        for (row, visible, declared, repeated) in candidates {
            if repeated
                || visible
                    .iter()
                    .enumerate()
                    .any(|(index, option)| option.is_some() && visible[..index].contains(option))
            {
                return Err(AmbiguousOrder);
            }
            let event = row["id"].as_str().ok_or(UnknownOrder)?;
            if self.collection_only.contains(event) {
                continue;
            }
            if declared
                .iter()
                .filter(|option| {
                    !visible.contains(&Some(option)) && !conditional_visibility(option)
                })
                .count()
                > unread
            {
                issue = IncompleteOptions;
                continue;
            }
            let options = visible
                .into_iter()
                .zip(panels)
                .map(|(option, panel)| {
                    let Some(option) = option else {
                        return Ok(String::new());
                    };
                    let panel = panel.as_ref().ok_or(IncompleteOptions)?;
                    if (panel.body.is_empty()
                        && (!panel.blank_body || !dialogue_without_body(option)))
                        || !body_matches_option(option, panel, false)
                        || [("removeCount", "移除"), ("copyCount", "复制")]
                            .into_iter()
                            .any(|(key, verb)| {
                                option[key].as_u64().filter(|&count| count > 0).is_some_and(
                                    |count| !panel.body.contains(&format!("{verb}{count}张")),
                                )
                            })
                    {
                        return Err(UnverifiedBody);
                    }
                    option["id"].as_str().map(str::to_owned).ok_or(UnknownOrder)
                })
                .collect::<Result<Vec<_>, _>>();
            match options {
                Ok(options) => result.push(ChoiceBinding {
                    event: event.to_owned(),
                    options,
                }),
                Err(error) => issue = error,
            }
        }
        if result.is_empty() {
            Err(issue)
        } else if issue != UnknownOrder {
            // An unexplained competing stage is not evidence for a unique binding.
            Err(AmbiguousOrder)
        } else {
            Ok(result)
        }
    }

    fn read_panel(&self, rows: &[OcrLine], area: Rect) -> Option<PanelText> {
        let mut rows: Vec<_> = rows
            .iter()
            .filter_map(|line| Some((line.rect?, line.text.as_str())))
            .collect();
        rows.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
        let (([left, top, right, bottom], text), mut rest) = rows.split_first_mut()?;
        if *left < -2.0
            || *right > f64::from(area.w) + 2.0
            || *top < -2.0
            || *top > 27.0
            || *bottom > 47.0
            || *bottom - *top < 8.0
        {
            return None;
        }
        let mut label = option_label(text);
        // A skill badge and its label can arrive as separate boxes on the same row.
        if let Some(tag) = label.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            && SKILLS.contains(&tag)
            && let Some(([x, y, end, _], word)) = rest.first()
            && *x > *left
            && *end > *right
            && (*y - *top).abs() <= 10.0
            && self.labels.contains(&option_label(word))
        {
            label = option_label(word);
            rest = &mut rest[1..];
        }
        if !self.labels.contains(&label)
            && let Some(([_, next_top, _, next_bottom], continuation)) = rest.first()
            && *next_top <= *bottom + 5.0
            && *next_bottom <= 63.0
        {
            let joined = format!("{label}{}", option_label(continuation));
            if self.labels.contains(&joined) {
                label = joined;
                rest = &mut rest[1..];
            }
        }
        // A second candidate in the header band is ambiguous. The description can legitimately
        // contain the same words as another catalog choice, including "事件结束".
        let conflicting = rest.iter().any(|([_, other_top, _, _], row)| {
            let text = option_label(row);
            *other_top <= 23.0 && text != label && self.labels.contains(&text)
        });
        // Match the detector's 10 px line band at 2x scale. Anchor each band
        // to its first box so vertical jitter cannot chain two lines together.
        let mut body = String::new();
        while let Some(((first, _), tail)) = rest.split_first() {
            let count = 1 + tail.partition_point(|(rect, _)| rect[1] - first[1] < 5.0);
            let (line, next) = rest.split_at_mut(count);
            line.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
            for (_, part) in line {
                body.push_str(&normalized_chinese(part));
            }
            rest = next;
        }
        Some(PanelText {
            label,
            body,
            conflicting,
            blank_body: false,
        })
    }
}

fn bind_catalog_candidates(
    catalog: &Events,
    evidence: &mut EventEvidence,
    matches: Vec<ChoiceBinding>,
) {
    evidence.identity = EventIdentity::Ambiguous;
    evidence.catalog_candidates = matches
        .into_iter()
        .filter_map(|bound| {
            let stage = EventStageId::from(bound.event.as_str());
            let mut candidate = EventEvidence {
                options: evidence.options.clone(),
                ..Default::default()
            };
            apply_event_binding(
                catalog,
                &json!({"event": bound.event, "options": bound.options}),
                &stage,
                &mut candidate,
            )?;
            Some(EventCandidate {
                stage,
                options: candidate.options,
            })
        })
        .collect();
}

#[derive(Default)]
pub(super) struct PanelText {
    label: String,
    pub(super) body: String,
    pub(super) conflicting: bool,
    blank_body: bool,
}

// No screenshot key or title list is required for a reflection. The three
// complete choice texts distinguish it from other events sharing the first label.
fn reflected_kind(panels: &[Option<PanelText>]) -> Option<DesireKind> {
    let [Some(first), Some(random), Some(leave)] = panels else {
        return None;
    };
    if !reflection_tail(random, leave) {
        return None;
    }
    reflection_reward(first)
}

fn reflection_tail(random: &PanelText, leave: &PanelText) -> bool {
    !random.conflicting
        && !leave.conflicting
        && matches!(random.label.as_str(), "被欲望裹挟" | "被欲望里挟")
        && random.body == "随机获得1张欲望卡牌"
        && leave.label == "打起精神"
        && leave.body == "事件结束"
}

fn reflection_reward(first: &PanelText) -> Option<DesireKind> {
    if first.conflicting || first.label != "接纳欲望" {
        return None;
    }
    let kind = first
        .body
        .strip_prefix("随机获得1张欲望:")
        .or_else(|| first.body.strip_prefix("随机获得1张饮望:"))?;
    DesireKind::from_catalog(kind.strip_suffix("卡牌")?)
}

// Reward text can distinguish boards with identical labels. The caller
// still verifies the title, labels and any exact board match.
fn text_variant(panels: &[Option<PanelText>]) -> Option<ChoiceBinding> {
    let (stage, slots): (&str, &[u8]) = match panels {
        [Some(molt)] if molt.body == "赋予1张所选卡牌维托尔闪光" => {
            ("uk_403_s01_99a", &[3])
        }
        [Some(note), Some(chest), Some(leave)]
            if note.body == "触发事件[一半解答]"
                && chest.body == "信用点增加160"
                && leave.body == "随机获得1张欲望:生存卡牌,所有主战员压力减少3" =>
        {
            ("uk_403_s01_14b", &[1, 2, 3])
        }
        _ => return None,
    };
    Some(ChoiceBinding {
        event: stage.into(),
        options: slots.iter().map(|id| format!("{stage}_s{id}")).collect(),
    })
}

fn prefer_context(
    catalog: &Events,
    candidates: &mut Vec<ChoiceBinding>,
    map: Option<&str>,
    element: Option<u8>,
) {
    let season = element.filter(|&n| n > 0).map(|n| format!("S{n}_"));
    let relevance = |candidate: &ChoiceBinding| {
        let row = catalog
            .events
            .iter()
            .find(|row| row["id"] == candidate.event.as_str());
        if map.is_some_and(|map| row.is_some_and(|row| row["map"] == map)) {
            2
        } else if season.as_ref().is_some_and(|season| {
            row.is_some_and(|row| {
                row["category"]
                    .as_str()
                    .is_some_and(|category| category.starts_with(season))
            })
        }) {
            1
        } else {
            0
        }
    };
    if let Some(best) = candidates.iter().map(relevance).max() {
        candidates.retain(|candidate| relevance(candidate) == best);
    }
}

fn similar_label(option: &Value, observed: &str) -> bool {
    option["text"]
        .as_str()
        .is_some_and(|expected| single_difference(&option_label(expected), observed).is_some())
}

fn single_difference(expected: &str, observed: &str) -> Option<(char, char)> {
    let length = expected.chars().count();
    if length < 4 || observed.chars().count() != length {
        return None;
    }
    let mut differences = expected
        .chars()
        .zip(observed.chars())
        .filter(|(a, b)| a != b);
    let pair = differences.next()?;
    differences.next().is_none().then_some(pair)
}

fn exit_label(label: &str) -> bool {
    matches!(
        label,
        "离开"
            | "离开这里"
            | "返回"
            | "结束对话"
            | "结束事件"
            | "忽略"
            | "放弃"
            | "放弃调查"
            | "继续前进"
    )
}

fn exit_body(body: &str) -> bool {
    matches!(
        body.trim_end_matches(['。', '！', '!', '.', '…']),
        "事件结束" | "结束事件" | "结束对话" | "返回路线" | "离开这里" | "继续探索"
    )
}

fn dialogue_without_body(option: &Value) -> bool {
    option["text"]
        .as_str()
        .is_some_and(|label| exit_label(&option_label(label)))
        || option["outcomes"].as_array().is_some_and(Vec::is_empty)
            && option["conditions"].as_array().is_some_and(|conditions| {
                conditions
                    .iter()
                    .all(|row| row.as_object().is_some_and(serde_json::Map::is_empty))
            })
}

/// A fourth line can extend below the normal panel by four pixels. Require
/// strokes on two rows so a single highlight cannot resize the whole panel.
fn option_text_crop(pixels: Pixels<'_>, panel: Rect) -> Rect {
    let extended = Rect {
        h: panel.h + 4,
        ..panel
    };
    let Some(crop) = pixels.crop(extended) else {
        return panel;
    };
    let has_strokes = |&y: &i32| {
        (8..panel.w - 9)
            .filter(|&x| {
                let rgb = crop.rgb(x, y);
                rgb.iter().any(|&v| v >= 146) && rgb.into_iter().filter(|&v| v >= 110).count() >= 2
            })
            .take(5)
            .count()
            == 5
    };
    if (panel.h..panel.h + 4).filter(has_strokes).nth(1).is_some() {
        extended
    } else {
        panel
    }
}

fn uncovered_text_rows(pixels: Pixels<'_>, area: Rect, lines: &[OcrLine]) -> usize {
    // The body uses bright neutral/gold text. Check its interior, outside the
    // OCR boxes, before treating missing boxes as an actually empty panel.
    (35..area.h - 3)
        .filter(|&y| {
            (8..area.w - 9)
                .filter(|&x| {
                    let Some([r, g, b]) = pixels.absolute(area.x + x, area.y + y) else {
                        return false;
                    };
                    let low = r.min(g).min(b);
                    let high = r.max(g).max(b);
                    let ink = (low >= 155 && high - low < 35)
                        || (r >= 230 && g >= 200 && (55..=170).contains(&b));
                    ink && !lines.iter().any(|line| {
                        line.rect.is_some_and(|[left, top, right, bottom]| {
                            f64::from(x) >= left - 3.0
                                && f64::from(x) <= right + 3.0
                                && f64::from(y) >= top - 2.0
                                && f64::from(y) <= bottom + 2.0
                        })
                    })
                })
                .take(5)
                .count()
                == 5
        })
        .take(3)
        .count()
}

fn panel_safety(
    pixels: Pixels<'_>,
    area: Rect,
    rows: &[OcrLine],
    panel: Option<&PanelText>,
) -> EventPanelRead {
    let lines = rows
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>();
    let safety = if let Some(panel) =
        panel.filter(|panel| !panel.conflicting && !panel.label.is_empty())
    {
        let complete = !panel.body.is_empty()
            && rows
                .last()
                .and_then(|row| row.rect)
                .is_some_and(|[left, _, right, bottom]| {
                    left >= 1.0 && right < f64::from(area.w - 3) && bottom < f64::from(area.h - 5)
                })
            && uncovered_text_rows(pixels, area, rows) < 3;
        if exit_label(&panel.label) && (panel.blank_body || complete && exit_body(&panel.body)) {
            EventPanelSafety::Exit
        } else if complete {
            EventPanelSafety::Ordinary
        } else {
            EventPanelSafety::Unread
        }
    } else {
        EventPanelSafety::Unread
    };
    EventPanelRead { lines, safety }
}

fn conditional_visibility(option: &Value) -> bool {
    option["conditions"].as_array().is_some_and(|variants| {
        !variants.is_empty()
            && variants.iter().all(|variant| {
                variant["显示条件"]
                    .as_array()
                    .is_some_and(|conditions| !conditions.is_empty())
            })
    })
}

fn missing_unconditional_option(declared: &[Value], visible: &[String]) -> bool {
    declared.iter().any(|option| {
        option["id"]
            .as_str()
            .is_some_and(|id| !visible.iter().any(|observed| observed == id))
            && !conditional_visibility(option)
    })
}

fn same_anchors(a: &Value, b: &Value) -> bool {
    a["options"]
        .as_array()
        .zip(b["options"].as_array())
        .is_some_and(|(a, b)| {
            a.iter()
                .map(|r| (&r["x"], &r["y"]))
                .eq(b.iter().map(|r| (&r["x"], &r["y"])))
        })
}

fn messenger_binding(catalog: &Events, labels: &[String]) -> Option<ChoiceBinding> {
    let event = "uk_sys_s02_01a";
    let row = catalog.events.iter().find(|row| row["id"] == event)?;
    if labels.len() != 3 || labels.iter().collect::<BTreeSet<_>>().len() != labels.len() {
        return None;
    }
    let choices = row["options"].as_array()?;
    let options = labels
        .iter()
        .map(|label| {
            let mut exact = choices.iter().filter(|option| {
                option["text"]
                    .as_str()
                    .is_some_and(|text| option_label(text) == *label)
            });
            let id = exact.next()?["id"].as_str()?;
            exact.next().is_none().then(|| id.to_owned())
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ChoiceBinding {
        event: event.to_owned(),
        options,
    })
}

fn exact_board(objects: &Objects, full: &[Option<Glyph>]) -> Option<ChoiceBinding> {
    let glyphs = full
        .iter()
        .map(Option::as_ref)
        .collect::<Option<Vec<_>>>()?;
    let digest = format!("{:x}", Output::<Sha256>::from(event_digest(glyphs)));
    let row = &objects.collection_coverage["eventOptionFingerprints"][&digest];
    if !uses_locale(row, Some("zh-CN")) {
        return None;
    }
    let [binding] = row["bindings"].as_array()?.as_slice() else {
        return None;
    };
    Some(ChoiceBinding {
        event: binding["event"].as_str()?.to_owned(),
        options: binding["options"]
            .as_array()?
            .iter()
            .map(|id| id.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?,
    })
}

fn match_panels(
    catalog: &Events,
    binding: &ChoiceBinding,
    panels: &[Option<PanelText>],
    matches: impl Fn(&Value, &PanelText) -> bool,
) -> bool {
    let Some(row) = catalog.events.iter().find(|row| row["id"] == binding.event) else {
        return false;
    };
    binding.options.len() == panels.len()
        && binding.options.iter().zip(panels).all(|(id, observed)| {
            observed.as_ref().is_none_or(|panel| {
                row["options"]
                    .as_array()
                    .and_then(|options| options.iter().find(|row| row["id"] == *id))
                    .is_some_and(|option| matches(option, panel))
            })
        })
}

fn labels_match(catalog: &Events, binding: &ChoiceBinding, panels: &[Option<PanelText>]) -> bool {
    match_panels(catalog, binding, panels, |option, panel| {
        option_label_matches(option, &panel.label)
    })
}

// The CN client has shown both wordings. A label such as 让他回去
// also belongs to a different event, so keep aliases local to the option ID.
fn cn_option_variant(id: &str, label: &str) -> Option<&'static str> {
    match (id, label) {
        ("uk_404_s01_02b-1_s2", "祈愿平安") => Some("祝贺平安"),
        ("uk_404_s01_07a_s3", "让他们返回") => Some("让他回去"),
        ("uk_404_s01_02b-1_s2", "祝贺平安") => Some("祈愿平安"),
        ("uk_404_s01_07a_s3", "让他回去") => Some("让他们返回"),
        ("uk_404_s01_08b_s1", "宽恕他") => Some("原谅他"),
        ("uk_404_s01_08b_s1", "原谅他") => Some("宽恕他"),
        _ => None,
    }
}

fn option_label_matches(option: &Value, observed: &str) -> bool {
    option["text"].as_str().is_some_and(|expected| {
        let expected = option_label(expected);
        expected == observed
            || option["id"]
                .as_str()
                .and_then(|id| cn_option_variant(id, &expected))
                == Some(observed)
    })
}

fn gallery_appraisal_branches(
    catalog: &Events,
    title: Option<&str>,
    folded: bool,
    labels: &[String],
    panels: &[Option<PanelText>],
) -> Option<Vec<ChoiceBinding>> {
    let expected = [
        "这是将被永恒封存的杰作",
        "这是扭曲的神话",
        "这是辉煌崩落的残片",
    ];
    if !matches!((title, folded), (Some("渴望的品鉴"), _) | (None, true))
        || labels != expected
        || panels.len() != 3
        || !panels.iter().all(|panel| {
            panel
                .as_ref()
                .is_some_and(|panel| !panel.conflicting && panel.body == "无法预测结果")
        })
    {
        return None;
    }
    let branches = catalog.events.iter().filter(|row| {
        row["options"].as_array().is_some_and(|options| {
            options.len() == 3
                && expected.iter().all(|label| {
                    options.iter().any(|option| {
                        option["text"]
                            .as_str()
                            .is_some_and(|text| option_label(text) == *label)
                    })
                })
        })
    });
    let mut known = BTreeSet::new();
    let mut choices = Vec::new();
    for branch in branches {
        let id = branch["id"].as_str()?;
        if branch["name"] != "渴望的品鉴"
            || !matches!(
                id,
                "uk_402_s01_13b-1" | "uk_402_s01_13b-2" | "uk_402_s01_13b-3"
            )
        {
            return None;
        }
        if !known.insert(id) {
            return None;
        }
        let options = branch["options"].as_array()?;
        let ordered = expected
            .iter()
            .map(|label| {
                let mut matches = options.iter().filter(|option| {
                    option["text"]
                        .as_str()
                        .is_some_and(|text| option_label(text) == *label)
                });
                let option = matches.next()?;
                if matches.next().is_some() {
                    return None;
                }
                Some(option["id"].as_str()?.to_owned())
            })
            .collect::<Option<Vec<_>>>()?;
        choices.push(ChoiceBinding {
            event: id.to_owned(),
            options: ordered,
        });
    }
    (known.len() == 3).then_some(choices)
}

fn bodies_match(
    catalog: &Events,
    binding: &ChoiceBinding,
    panels: &[Option<PanelText>],
    exact_board: bool,
) -> bool {
    match_panels(catalog, binding, panels, |option, panel| {
        body_matches_option(option, panel, exact_board)
    })
}

fn body_matches_option(option: &Value, panel: &PanelText, exact_board: bool) -> bool {
    if panel.conflicting {
        return false;
    }
    let explicit_card = option["outcomes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|text| {
            text.strip_prefix("执行：获得指定卡牌：")?
                .split_once('；')
                .map(|(name, _)| name)
        })
        .collect::<Vec<_>>();
    if let [name] = explicit_card.as_slice() {
        let rendered = panel
            .body
            .split_once("卡牌[")
            .and_then(|(_, text)| text.split_once(']'))
            .map(|(name, _)| name);
        if !rendered.map_or(exact_board, |rendered| {
            normalized_chinese(rendered) == normalized_chinese(name)
        }) {
            return false;
        }
    }
    if let Some(count) = option["removeCount"].as_u64().filter(|count| *count > 0)
        && let Some((visible, _)) = panel
            .body
            .split_once("移除")
            .and_then(|(_, text)| text.split_once('张'))
        && let Ok(number) = visible.parse::<u64>()
        && number != count
    {
        return false;
    }
    true
}

/// Look for light strokes beyond the folded icon before reading a short header.
fn map_text_visible(pixels: Pixels<'_>) -> bool {
    let mut edges = 0;
    for y in 170..189 {
        let mut left = 255;
        for x in 112..220 {
            let [r, g, b] = pixels.absolute(x, y).unwrap_or([255; 3]);
            let low = r.min(g).min(b);
            if low >= 96 && r.max(g).max(b) - low <= 54 && low.saturating_sub(left) > 40 {
                edges += 1;
                if edges >= 64 {
                    return true;
                }
            }
            left = low;
        }
    }
    false
}

/// The short title pill ends at a diamond. Match its edge contrast independent of map tint.
fn folded_outline(pixels: Pixels<'_>) -> bool {
    let contrast = |y: i32, bright: &[i32], trough: i32, delta: u8| {
        pixels.absolute(trough, y).is_some_and(|rgb| {
            let dark = rgb.into_iter().max().unwrap_or(0);
            bright.iter().all(|&x| {
                pixels.absolute(x, y).is_some_and(|rgb| {
                    rgb.into_iter().max().unwrap_or(0).saturating_sub(dark) >= delta
                })
            })
        })
    };
    contrast(163, &[97, 100], 98, 32) && contrast(165, &[94, 103], 99, 29)
}

// The CN model sometimes emits orthodox character variants for these exact glyphs.
pub(super) fn normalized_chinese(text: &str) -> String {
    entry_ocr::normalize(text)
        .chars()
        .filter(|ch| !matches!(ch, '\u{200b}'..='\u{200f}'))
        .map(|ch| match ch {
            '帯' => '带',
            '説' => '说',
            ch => crate::item_ocr::simplified_char(ch),
        })
        .collect()
}

const SKILLS: &[&str] = &[
    "分析", "巧手", "欺诈", "谈判", "探索", "探察", "观察", "说服", "威吓", "交涉", "调查",
];
fn legacy_option_label(text: &str) -> String {
    let text = option_label(text);
    // Older object tables store the separate game skill badge without brackets.
    SKILLS
        .iter()
        .find_map(|tag| text.strip_prefix(tag))
        .filter(|label| !label.is_empty())
        .map_or(text.clone(), str::to_owned)
}
fn option_label(text: &str) -> String {
    let normalized = normalized_chinese(text)
        .replace('【', "[")
        .replace('】', "]");
    // Ignore a terminal full stop, while preserving ellipses and inline punctuation.
    let normalized = normalized
        .strip_suffix(['。', '.'])
        .filter(|name| !name.ends_with(['。', '.']))
        .unwrap_or(&normalized);
    // A known badge may lose one bracket in OCR. Leave bare words intact.
    for tag in SKILLS {
        let without_open = normalized.strip_prefix('[');
        if let Some(rest) = without_open.and_then(|text| text.strip_prefix(tag)) {
            let rest = rest.strip_prefix(']').unwrap_or(rest);
            if !rest.is_empty() {
                return rest.trim_matches([':', '：']).to_owned();
            }
        }
        if let Some(rest) = normalized
            .strip_prefix(tag)
            .and_then(|text| text.strip_prefix(']'))
            && !rest.is_empty()
        {
            return rest.trim_start_matches([':', '：']).to_owned();
        }
    }
    normalized.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cn_ship_wording_changes_do_not_rename_the_other_ship_stage() {
        for (id, latest, previous) in [
            ("uk_404_s01_02b-1_s2", "祈愿平安", "祝贺平安"),
            ("uk_404_s01_07a_s3", "让他们返回", "让他回去"),
            ("uk_404_s01_08b_s1", "宽恕他", "原谅他"),
        ] {
            for (stored, visible) in [(latest, previous), (previous, latest)] {
                let option = serde_json::json!({"id": id, "text": stored});
                assert!(option_label_matches(&option, visible));
            }
        }
        let other = serde_json::json!({"id":"uk_404_s01_02a_s2","text":"让他回去"});
        assert!(!option_label_matches(&other, "让他们返回"));
        let pardon = json!({"id":"uk_404_s01_08b_s1","text":"寬 恕 他。"});
        assert!(option_label_matches(&pardon, &option_label("原諒\n他.")));
        assert!(!option_label_matches(&pardon, &option_label("不原谅他。")));
        assert!(!option_label_matches(&pardon, &option_label("原谅他...")));
    }

    #[test]
    fn mural_accepts_both_party_wordings_only_with_unchanged_rewards() {
        let mut index = EventOcrCatalog::default();
        let order = ["收殓破碎神性", "任身躯沉入执念", "将身体托付于思念。"].map(option_label);
        index.boards.insert(
            order.to_vec(),
            vec![ChoiceBinding {
                event: "uk_402_s01_18a".into(),
                options: vec!["a".into(), "b".into(), "c".into()],
            }],
        );
        let mut seen = order;
        seen[0] = "收验破碎神性".into();
        for (body, expected) in [
            ("所有主战员压力减少6,生命值恢复100%", true),
            ("己方压力减少6,生命值恢复100%", true),
            ("己方压力减少9,生命值恢复100%", false),
            ("己方压力增加6,生命值恢复100%", false),
            ("己方压力减少6,生命值恢复10%", false),
        ] {
            let panels = [
                "获得装备[粉碎的使者之翼]",
                "在所选主战员3张稀有及以上卡牌中选择1张复制",
                body,
            ]
            .map(|text| {
                Some(PanelText {
                    body: text.into(),
                    ..Default::default()
                })
            });
            assert_eq!(
                index.corrected_order(&seen, &panels).is_some(),
                expected,
                "{body}"
            );
        }
    }

    #[test]
    fn a_misread_label_needs_unique_neighbors_and_unchanged_rewards() {
        let mut index = EventOcrCatalog::default();
        let order = ["认同侵蚀美学", "追忆往昔荣光", "向纪念碑泼洒赤色液体"].map(str::to_owned);
        index.boards.insert(
            order.to_vec(),
            vec![ChoiceBinding {
                event: "critic".into(),
                options: vec!["a".into(), "b".into(), "c".into()],
            }],
        );
        let mut seen = order.clone();
        seen[2] = "向纪念碑泼酒赤色液体".into();
        let mut panels = [
            "赋予选择装备刻印效果",
            "信用点增加200",
            "生命值减少20%,赋予1张随机卡牌卡利戈闪光",
        ]
        .map(|body| {
            Some(PanelText {
                body: body.into(),
                ..Default::default()
            })
        });
        assert!(index.corrected_order(&seen, &panels).is_some());
        seen.swap(0, 1);
        assert!(index.corrected_order(&seen, &panels).is_none());
        seen.swap(0, 1);
        for body in ["信用点减少200", "信用点增加20", "获得卡牌[拦截]", ""] {
            panels[1].as_mut().unwrap().body = body.into();
            assert!(index.corrected_order(&seen, &panels).is_none());
        }
        panels[1].as_mut().unwrap().body = "信用点增加200".into();
        for (expected, observed) in [
            ("选择左侧卡牌", "选择右侧卡牌"),
            ("移除1张牌", "移除2张牌"),
            ("确认要购买", "确认不购买"),
            ("消耗100点", "消耗200点"),
            ("获得卡牌[拦截]", "获得卡牌[拦击]"),
        ] {
            let mut candidate = order.to_vec();
            candidate[2] = expected.into();
            let mut altered = seen.clone();
            altered[2] = observed.into();
            let mut other = EventOcrCatalog::default();
            other
                .boards
                .insert(candidate, index.boards[order.as_slice()].clone());
            assert!(other.corrected_order(&altered, &panels).is_none());
        }
        let mut peer = order.to_vec();
        peer[2] = "返回".into();
        index.blocked.insert(peer, BTreeSet::from(["other".into()]));
        assert!(index.corrected_order(&seen, &panels).is_none());
    }

    #[test]
    fn beast_tracks_needs_both_reward_lines_to_disambiguate() {
        use event_reward_text::Match;
        let normal = [
            json!({"outcomes":["执行：随机重新闪光：卡牌；数量/强度 1"]}),
            json!({"outcomes":["执行：随机获得装备：稀有~传说装备；数量/强度 1"]}),
        ];
        let pool = [
            json!({"outcomes":["执行：增加随机重新闪光机会（神话类别）：卡牌；数量/强度 1；opt2=SECRED"]}),
            json!({"outcomes":["执行：从预选池随机获得装备：传说装备；数量/强度 1","执行：信用点 +40"]}),
        ];
        let options = [normal.iter().collect(), pool.iter().collect()];
        let panel = |body: &str| {
            Some(PanelText {
                body: body.into(),
                ..Default::default()
            })
        };
        let match_rewards = |left: &str, right: &str| {
            event_reward_text::discriminate(&options, &[panel(left), panel(right)], |name| {
                matches!(name, "RFS-17" | "云端漫游者")
            })
        };
        assert_eq!(
            match_rewards("随机1张卡牌闪光", "随机获得稀有~传说装备"),
            Match::Unique(0)
        );
        for name in ["RFS-17", "云端漫游者"] {
            assert_eq!(
                match_rewards(
                    "赋予1张随机卡牌瑟克洛斯闪光",
                    &format!("获得装备[{name}],信用点增加40")
                ),
                Match::Unique(1)
            );
        }
        for (right, expected) in [
            ("获得装备[RFS-17]", Match::Incomplete(vec![1])),
            ("获得装备[RFS-17],信用点减少40", Match::Conflict),
            ("获得装备[RFS-17],信用点增加140", Match::Conflict),
            ("获得装备[RFS-17],信用点不足40", Match::Conflict),
            ("获得装备[未收录OCR名称],信用点增加40", Match::Conflict),
            ("随机获得稀有~传说装备", Match::Conflict),
        ] {
            assert_eq!(
                match_rewards("赋予1张随机卡牌瑟克洛斯闪光", right),
                expected,
                "{right}"
            );
        }
        assert_eq!(
            match_rewards("", "获得装备[RFS-17],信用点增加40"),
            Match::Incomplete(vec![1])
        );
        assert_eq!(
            match_rewards("随机1张卡牌闪光", "获得装备[RFS-17]"),
            Match::Conflict
        );
    }

    #[test]
    fn reflection_is_recognized_by_rewards_without_a_reference_image() {
        let read = |label: &str, body: &str| {
            Some(PanelText {
                label: label.into(),
                body: body.into(),
                ..Default::default()
            })
        };
        for (name, kind) in [
            ("占有", DesireKind::Possession),
            ("探寻", DesireKind::Explore),
            ("控制", DesireKind::Control),
            ("生存", DesireKind::Survival),
        ] {
            let mut panels = [
                read("接纳欲望", &format!("随机获得1张欲望:{name}卡牌")),
                read("被欲望裹挟", "随机获得1张欲望卡牌"),
                read("打起精神", "事件结束"),
            ];
            assert_eq!(reflected_kind(&panels), Some(kind));
            panels.swap(1, 2);
            assert_eq!(reflected_kind(&panels), None);
            panels.swap(1, 2);
            panels[1] = read("索取想要的东西", "滚动骰子10");
            assert_eq!(reflected_kind(&panels), None);
            panels[1] = None;
            assert_eq!(reflected_kind(&panels), None);
        }
    }

    #[test]
    fn overlapping_skill_and_label_boxes_still_require_a_catalog_label_on_the_same_line() {
        let mut catalog = EventOcrCatalog::default();
        catalog.labels.insert("查看错误答案".into());
        let area = Rect {
            x: 495,
            y: 556,
            w: 297,
            h: 98,
        };
        let mut lines = [
            ("[分析]", [6., 7., 78., 30.]),
            ("查看错误答案", [70., 10., 205., 32.]),
            ("滚动骰子9", [6., 37., 100., 56.]),
        ]
        .map(|(text, rect)| OcrLine {
            text: text.into(),
            rect: Some(rect),
        });
        let panel = catalog.read_panel(&lines, area).unwrap();
        assert_eq!(panel.label, "查看错误答案");
        assert_eq!(panel.body, "滚动骰子9");
        lines[1].rect = Some([70., 35., 205., 58.]);
        assert_ne!(
            catalog.read_panel(&lines, area).unwrap().label,
            "查看错误答案"
        );
    }

    #[test]
    fn split_body_reads_left_to_right_without_widening_panel_safety() {
        use crate::{FRAME_BYTES, RgbaFrame, Rotation};
        let area = Rect {
            x: 495,
            y: 556,
            w: 297,
            h: 98,
        };
        // A split third line: the right box starts 1.5 crop pixels higher.
        let lines = [
            ("[欺诈]威胁他退下", [7.5, 8.5, 152.5, 29.5]),
            ("滚动骰子6", [8.0, 36.0, 101.0, 58.0]),
            ("成功时，", [9.0, 60.0, 93.5, 80.5]),
            ("获得装备[泰坦型战斗", [82.0, 58.5, 271.0, 81.0]),
            ("强化服]，信用点增加40", [6.0, 80.5, 218.5, 102.0]),
        ]
        .map(|(text, rect)| OcrLine {
            text: text.into(),
            rect: Some(rect),
        });
        let panel = EventOcrCatalog::default().read_panel(&lines, area).unwrap();
        assert_eq!(panel.label, "威胁他退下");
        assert_eq!(
            panel.body,
            "滚动骰子6成功时,获得装备[泰坦型战斗强化服],信用点增加40"
        );
        let frame = RgbaFrame::new(vec![0; FRAME_BYTES]).unwrap();
        let pixels = frame.view(Rotation::Normal, None);
        assert_eq!(
            panel_safety(pixels, area, &lines, Some(&panel)).safety,
            EventPanelSafety::Unread
        );
    }

    #[test]
    fn fourth_line_uses_the_same_origin_even_when_lifted_and_respects_exclusion() {
        use crate::{FRAME_BYTES, RgbaFrame, Rotation, WIDTH};
        for y in [556, 511] {
            let panel = Rect {
                x: 495,
                y,
                w: 297,
                h: 98,
            };
            let extended = Rect { h: 102, ..panel };
            let mut bytes = vec![0; FRAME_BYTES];
            for row in 0..2 {
                let start = ((y + 98 + row) * WIDTH + panel.x + 15) as usize * 4;
                bytes[start..start + 24].fill(205);
                let frame = RgbaFrame::new(bytes.clone()).unwrap();
                let expected = if row == 0 { panel } else { extended };
                assert_eq!(
                    option_text_crop(frame.view(Rotation::Normal, None), panel),
                    expected
                );
                assert_eq!(
                    option_text_crop(frame.reversed().view(Rotation::Reversed, None), panel),
                    expected
                );
                let blocked = Rect {
                    x: panel.x + 15,
                    y: y + 99,
                    w: 9,
                    h: 2,
                };
                assert_eq!(
                    option_text_crop(frame.view(Rotation::Normal, Some(blocked)), panel),
                    panel
                );
            }
        }
    }

    #[test]
    fn appraisal_fixed_choice_rejects_changed_order_or_an_unrelated_branch() {
        let labels = [
            "这是将被永恒封存的傑作",
            "这是扭曲的神话",
            "这是辉煌崩落的残片",
        ]
        .map(option_label);
        let panels = labels.clone().map(|label| {
            Some(PanelText {
                label,
                body: "无法预测结果".into(),
                conflicting: false,
                ..Default::default()
            })
        });
        let events = [1, 2, 3].map(|i| json!({
            "id":format!("uk_402_s01_13b-{i}"), "name":"渴望的品鉴", "options":labels.iter().enumerate().map(|(index, label)| json!({"id":format!("option-{i}-{index}"), "text":label,"outcomes":["获得奖励"],"conditions":[{}]})).collect::<Vec<_>>()
        }));
        let mut catalog: Events = serde_json::from_value(json!({
            "version": 1, "categories": [], "bindings": {}, "legacyPreferences": {},
            "retiredPreferences": {}, "chains": [], "nextStages": {}, "transitions": [],
            "equipmentLabels": {}, "titleCalibration": {},
            "events": events
        }))
        .unwrap();
        assert_eq!(
            gallery_appraisal_branches(&catalog, Some("渴望的品鉴"), false, &labels, &panels)
                .map(|branches| branches.len()),
            Some(3)
        );
        let mut reordered = labels.clone();
        reordered.swap(0, 1);
        assert_eq!(
            gallery_appraisal_branches(&catalog, Some("渴望的品鉴"), false, &reordered, &panels),
            None
        );
        assert_eq!(
            gallery_appraisal_branches(&catalog, None, false, &labels, &panels),
            None
        );
        assert_eq!(
            gallery_appraisal_branches(&catalog, None, true, &labels, &panels)
                .map(|branches| branches.len()),
            Some(3)
        );
        let mut unrelated = catalog.events[2].clone();
        unrelated["id"] = json!("other-event");
        unrelated["name"] = json!("不相同的事件");
        catalog.events.push(unrelated);
        assert_eq!(
            gallery_appraisal_branches(&catalog, None, true, &labels, &panels),
            None
        );
    }

    #[test]
    fn a_full_screen_order_and_unique_stage_are_required() {
        let options = ["探索周围".to_owned(), "走进里面".to_owned()];
        let mut catalog = EventOcrCatalog::default();
        catalog.boards.insert(
            options.to_vec(),
            vec![
                ChoiceBinding {
                    event: "first".to_owned(),
                    options: vec!["a".to_owned(), "b".to_owned()],
                },
                ChoiceBinding {
                    event: "second".to_owned(),
                    options: vec!["c".to_owned(), "d".to_owned()],
                },
            ],
        );
        assert_eq!(
            catalog.unique(&options, |_| true).err(),
            Some(EventIdentity::Ambiguous)
        );
        assert_eq!(
            catalog.unique(&options, |id| id == "first").unwrap().event,
            "first"
        );
        assert_eq!(
            catalog.unique(&options[..1], |_| true).err(),
            Some(EventIdentity::Unknown)
        );
        let reversed = [options[1].clone(), options[0].clone()];
        assert_eq!(
            catalog.unique(&reversed, |_| true).err(),
            Some(EventIdentity::Unknown)
        );
        assert_eq!(option_label(" ［ 分析 ］ 查看错误答案 "), "查看错误答案");
        assert_eq!(
            option_label("[陌生标签]查看错误答案"),
            "[陌生标签]查看错误答案"
        );
    }

    #[test]
    fn a_replaced_card_or_removal_quantity_cannot_unlock_a_choice() {
        let card = json!({"outcomes":["执行：获得指定卡牌：无脸女；数量/强度 1"]});
        let mut panel = PanelText {
            label: "无脸女".into(),
            body: "获得卡牌[无脸女]".into(),
            conflicting: false,
            ..Default::default()
        };
        assert!(body_matches_option(&card, &panel, false));
        panel.body = "获得卡牌[倒挂的天选者]".into();
        assert!(!body_matches_option(&card, &panel, false));
        panel.body = "信用点增加80".into();
        assert!(!body_matches_option(&card, &panel, false));
        let remove = json!({"removeCount": 2});
        panel.body = "移除2张所选卡牌".into();
        assert!(body_matches_option(&remove, &panel, false));
        panel.body = "移除1张所选卡牌".into();
        assert!(!body_matches_option(&remove, &panel, false));
    }

    #[test]
    fn catalog_uses_visible_slots_and_requires_a_unique_complete_safe_board() {
        use EventReviewIssue::{AmbiguousOrder, IncompleteOptions, UnknownOrder, UnverifiedBody};

        let mut catalog: Events = serde_json::from_value(json!({
            "version": 1, "categories": [], "bindings": {}, "legacyPreferences": {},
            "retiredPreferences": {}, "chains": [], "nextStages": {}, "transitions": [],
            "equipmentLabels": {}, "titleCalibration": {},
            "events": [{"id":"first", "name":"新事件", "options":[
                {"id":"a", "text":"调查"}, {"id":"b", "text":"返回"}
            ]}]
        }))
        .unwrap();
        let mut index = EventOcrCatalog::default();
        index.by_title.insert("新事件".into(), vec![0]);
        let labels = ["返回".to_owned(), "调查".to_owned()];
        let mut panels = labels.clone().map(|label| {
            Some(PanelText {
                label,
                body: "取得奖励".into(),
                conflicting: false,
                ..Default::default()
            })
        });
        let read = |index: &EventOcrCatalog, panels: &[Option<PanelText>]| {
            index.catalog_bindings(&catalog, "新事件", panels)
        };
        assert_eq!(read(&index, &panels).unwrap()[0].options, ["b", "a"]);
        let unread_neighbor = [
            None,
            panels[1].as_ref().map(|panel| PanelText {
                label: panel.label.clone(),
                body: panel.body.clone(),
                ..Default::default()
            }),
        ];
        assert_eq!(
            read(&index, &unread_neighbor).unwrap()[0].options,
            ["", "a"]
        );
        assert_eq!(read(&index, &panels[..1]), Err(IncompleteOptions));
        assert_eq!(
            index.catalog_bindings(&catalog, "同选项的其他事件", &panels),
            Err(UnknownOrder)
        );
        index.collection_only.insert("first".into());
        assert_eq!(read(&index, &panels), Err(UnknownOrder));
        index.collection_only.clear();
        panels[0].as_mut().unwrap().conflicting = true;
        assert_eq!(read(&index, &panels), Err(UnverifiedBody));
        panels[0].as_mut().unwrap().conflicting = false;
        panels[0].as_mut().unwrap().body = "返回路线".into();
        let mut competing = catalog.events[0].clone();
        competing["id"] = json!("second");
        competing["options"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"c", "text":"领赏"}));
        catalog.events.push(competing);
        index.by_title.get_mut("新事件").unwrap().push(1);
        assert_eq!(
            index.catalog_bindings(&catalog, "新事件", &panels),
            Err(AmbiguousOrder)
        );
        catalog.events[0]["options"][1]["text"] = json!("调查");
        assert_eq!(
            index.catalog_bindings(&catalog, "新事件", &unread_neighbor),
            Err(AmbiguousOrder)
        );
    }
}
