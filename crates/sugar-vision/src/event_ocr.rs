//! OCR verifies a complete board and maps catalog options to their visible slots.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use sha2::{Sha256, digest::Output};
use sugar_assets::{Asset, Assets, Events, Objects};
use sugar_core::route_events::{
    EventCandidate, EventEvidence, EventIdentity, EventPanelRead, EventPanelSafety,
    EventReviewIssue, EventStageId, EventTextReview, EventTitle,
};

use crate::{Glyph, OcrLine, OcrProvider, OcrSite, Pixels, Rect, entry_ocr};

use super::{apply_event_binding, collapsed, event_digest, read_rect, uses_locale};

#[derive(Clone, Debug, Eq, PartialEq)]
struct ChoiceBinding {
    event: String,
    options: Vec<String>,
}

#[derive(Default)]
pub(crate) struct EventOcrCatalog {
    boards: BTreeMap<Vec<String>, Vec<ChoiceBinding>>,
    blocked: BTreeMap<Vec<String>, BTreeSet<String>>,
    labels: BTreeSet<String>,
    legacy: BTreeMap<Vec<String>, Vec<usize>>,
    by_title: BTreeMap<String, Vec<usize>>,
    collection_only: BTreeSet<String>,
}

pub(super) struct EventTextFrame<'a> {
    pub pixels: Pixels<'a>,
    pub columns: &'a [i32],
    pub full: &'a [Option<Glyph>],
    pub map: Option<&'a str>,
    pub element: Option<u8>,
}

impl EventOcrCatalog {
    pub(crate) fn new(assets: &Assets) -> Self {
        let mut out = Self::default();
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
                            current_option_alias(option["id"].as_str()?, option["text"].as_str()?)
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
                if choice.event == "uk_404_s01_08b"
                    && text.first().is_some_and(|name| name == "宽恕他")
                {
                    let mut visible = text.clone();
                    visible[0] = "原谅他".to_owned();
                    let variants = out.boards.entry(visible).or_default();
                    if !variants.contains(&choice) {
                        variants.push(choice.clone());
                    }
                }
                let choices = out.boards.entry(text).or_default();
                if !choices.contains(&choice) {
                    choices.push(choice);
                }
            }
        };
        for bound in catalog.bindings.values() {
            register(bound);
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
        } = frame;
        evidence.require_verified_options = true;
        let folded = collapsed(pixels, &catalog.title_calibration) || folded_outline(pixels);
        evidence.title_folded = folded;
        let title = if folded {
            evidence.title = EventTitle::Collapsed;
            None
        } else {
            evidence.title = EventTitle::OcrAttempted;
            catalog
                .title_calibration
                .get("box")
                .and_then(read_rect)
                .and_then(|[x, y, w, h]| {
                    entry_ocr::line(pixels, provider, OcrSite::EventHeader, Rect { x, y, w, h })
                })
                .map(|read| normalized_chinese(self.normalize_title(catalog, &read)))
                .map(|title| {
                    if title == "子然业火" {
                        "孑然业火".to_owned()
                    } else {
                        title
                    }
                })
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
        let (panels, panel_text): (Vec<_>, Vec<_>) = columns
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
                let read = |area| {
                    let rows = entry_ocr::lines(pixels, provider, OcrSite::EventChoiceText, area)
                        .unwrap_or_default();
                    let mut panel = self.read_panel(&rows, area);
                    if let Some(panel) = &mut panel {
                        panel.blank_body =
                            panel.body.is_empty() && uncovered_text_rows(pixels, area, &rows) == 0;
                    }
                    let proof = panel_safety(pixels, area, &rows, panel.as_ref());
                    (panel, proof)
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
        evidence.panel_text = panel_text;
        review.options = panels
            .iter()
            .map(|panel| panel.as_ref().map(|read| read.label.clone()))
            .collect();
        let labels = review.options.iter().cloned().collect::<Option<Vec<_>>>();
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
        let verified = if let Some(labels) = &labels {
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
            (evidence.identity != EventIdentity::Ambiguous
                && (title.as_deref() == Some("基尔肯的传令兵")
                    || title.is_none() && evidence.messenger))
                .then(|| messenger_binding(catalog, labels.as_deref()?))
                .flatten()
        });
        let verified = verified.or_else(|| {
            let labels = labels.as_deref()?;
            let title = title.as_deref()?;
            if exact.is_some() {
                return None;
            }
            let mut eligible = self.catalog_bindings(catalog, title, labels, &panels);
            if let Ok(matches) = &mut eligible {
                prefer_context(catalog, matches, map, element);
            }
            match eligible {
                Ok(matches) if matches.len() == 1 => matches.into_iter().next(),
                Ok(matches) => {
                    evidence.identity = EventIdentity::Ambiguous;
                    review.issue = Some(EventReviewIssue::AmbiguousOrder);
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
        let Some(bound) = verified else {
            if let Some(labels) = labels.as_deref()
                && let Some(ordinal) =
                    gallery_appraisal_choice(catalog, title.as_deref(), folded, labels, &panels)
                && evidence
                    .options
                    .get(ordinal - 1)
                    .is_some_and(|option| option.available == Some(true))
            {
                // The three reward branches share this board. Keep their reward
                // identities unbound and let the actual reward page drive accounting.
                evidence.identity = EventIdentity::Ambiguous;
                evidence.verified_fixed_choice = Some(ordinal);
                evidence.title = EventTitle::Verified;
                evidence.name = Some("渴望的品鉴".into());
                evidence.options[ordinal - 1].label = Some(labels[ordinal - 1].clone());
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
                if super::apply_legacy_options(row, false, &mut candidate).is_some() {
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
            .is_some_and(|options| {
                !options
                    .iter()
                    .filter_map(|option| option["id"].as_str())
                    .eq(bound.options.iter().map(String::as_str))
            });
        for (option, panel) in evidence.options.iter_mut().zip(&panels) {
            option.repeats |= option.next_stages.contains(&stage)
                && panel
                    .as_ref()
                    .is_some_and(|panel| panel.body.contains("事件重复"));
            if let Some(panel) = panel
                && option
                    .label
                    .as_deref()
                    .and_then(|previous| current_option_alias(option.key.as_str(), previous))
                    == Some(panel.label.as_str())
            {
                option.label = Some(panel.label.clone());
                evidence.option_variant = true;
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
            if super::apply_legacy_options(row, true, &mut candidate).is_some() {
                candidate.title = evidence.title;
                *evidence = candidate;
            }
        }
        // During a folded, multi-stage entry the first readable text can precede the old
        // board's stable frame. Preserve the existing one-time title reveal before acting.
        if folded
            && !anchored
            && !evidence.messenger
            && let Some(row) = catalog.events.iter().find(|row| row["id"] == bound.event)
        {
            evidence.reveal_title_before_choice = catalog
                .events
                .iter()
                .any(|other| other["id"] != row["id"] && other["name"] == row["name"]);
        }
        for option in &mut evidence.options {
            option.opening_remove_two = evidence.messenger && option.direct.remove == 2;
        }
    }

    fn normalize_title<'a>(&self, catalog: &'a Events, title: &'a str) -> &'a str {
        catalog.title_calibration["aliases"]
            .get(title)
            .and_then(Value::as_str)
            .unwrap_or(title)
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

    fn catalog_bindings(
        &self,
        catalog: &Events,
        title: &str,
        labels: &[String],
        panels: &[Option<PanelText>],
    ) -> Result<Vec<ChoiceBinding>, EventReviewIssue> {
        use EventReviewIssue::{AmbiguousOrder, IncompleteOptions, UnknownOrder, UnverifiedBody};

        let candidates = self
            .by_title
            .get(title)
            .into_iter()
            .flatten()
            .filter_map(|&index| {
                let row = &catalog.events[index];
                let options = row["options"].as_array()?;
                let mut repeated = false;
                let visible = labels
                    .iter()
                    .map(|label| {
                        let mut matches = options
                            .iter()
                            .filter(|option| option_label_matches(option, label));
                        let mut similar;
                        if matches.clone().next().is_none() {
                            similar = options.iter().filter(|option| similar_label(option, label));
                            let option = similar.next()?;
                            repeated |= similar.next().is_some();
                            return Some(option);
                        }
                        let option = matches.next()?;
                        repeated |= matches.next().is_some();
                        Some(option)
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
                    .any(|(index, option)| visible[..index].contains(option))
            {
                return Err(AmbiguousOrder);
            }
            let event = row["id"].as_str().ok_or(UnknownOrder)?;
            if self.collection_only.contains(event) {
                continue;
            }
            if declared
                .iter()
                .any(|option| !visible.contains(&option) && !conditional_visibility(option))
            {
                issue = IncompleteOptions;
                continue;
            }
            let options = visible
                .into_iter()
                .zip(panels)
                .map(|(option, panel)| {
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
        let (([left, top, right, bottom], text), rest) = rows.split_first()?;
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
        let mut rest = rest;
        if !self.labels.contains(&label)
            && let Some(([_, next_top, _, next_bottom], continuation)) = rest.first()
            && *next_top <= *bottom + 5.0
            && *next_bottom <= 63.0
        {
            let joined = format!("{label}{}", option_label(continuation));
            if self.labels.contains(&joined) {
                label = joined;
                rest = &rest[1..];
            }
        }
        // A second candidate in the header band is ambiguous. The description can legitimately
        // contain the same words as another catalog choice, including "事件结束".
        let conflicting = rest.iter().any(|([_, other_top, _, _], row)| {
            let text = option_label(row);
            *other_top <= 23.0 && text != label && self.labels.contains(&text)
        });
        let body: String = rest
            .iter()
            .map(|(_, row)| normalized_chinese(row))
            .collect();
        Some(PanelText {
            label,
            body,
            conflicting,
            blank_body: false,
        })
    }
}

#[derive(Default)]
struct PanelText {
    label: String,
    body: String,
    conflicting: bool,
    blank_body: bool,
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
    option["text"].as_str().is_some_and(|expected| {
        let expected = option_label(expected);
        let length = expected.chars().count();
        length >= 4
            && observed.chars().count() == length
            && expected
                .chars()
                .zip(observed.chars())
                .filter(|(a, b)| a != b)
                .count()
                == 1
    })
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

fn uncovered_text_rows(pixels: Pixels<'_>, area: Rect, lines: &[OcrLine]) -> usize {
    // The body uses bright neutral/gold text. Check its interior, outside the
    // OCR boxes, before treating missing boxes as an actually empty panel.
    (35..area.h - 3)
        .filter(|&y| {
            (8..area.w - 9)
                .filter(|&x| {
                    let Some([r, g, b]) = pixels.pixel(area.x + x, area.y + y) else {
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

fn current_option_alias(id: &str, previous: &str) -> Option<&'static str> {
    match (id, previous) {
        ("uk_404_s01_02b-1_s2", "祝贺平安") => Some("祈愿平安"),
        ("uk_404_s01_07a_s3", "让他回去") => Some("让他们返回"),
        _ => None,
    }
}

fn option_label_matches(option: &Value, observed: &str) -> bool {
    option["text"].as_str().is_some_and(|expected| {
        option_label(expected) == observed
            || option["id"]
                .as_str()
                .and_then(|id| current_option_alias(id, expected))
                == Some(observed)
    })
}

fn gallery_appraisal_choice(
    catalog: &Events,
    title: Option<&str>,
    folded: bool,
    labels: &[String],
    panels: &[Option<PanelText>],
) -> Option<usize> {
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
    }
    (known.len() == 3).then_some(3)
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
fn normalized_chinese(text: &str) -> String {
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
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "id":format!("uk_402_s01_13b-{i}"), "name":"渴望的品鉴", "options":labels.iter().map(|label| json!({"text":label,"outcomes":["获得奖励"],"conditions":[{}]})).collect::<Vec<_>>()
        }));
        let mut catalog: Events = serde_json::from_value(json!({
            "version": 1, "categories": [], "bindings": {}, "legacyPreferences": {},
            "retiredPreferences": {}, "chains": [], "nextStages": {}, "transitions": [],
            "equipmentLabels": {}, "titleCalibration": {},
            "events": events
        }))
        .unwrap();
        assert_eq!(
            gallery_appraisal_choice(&catalog, Some("渴望的品鉴"), false, &labels, &panels),
            Some(3)
        );
        let mut reordered = labels.clone();
        reordered.swap(0, 1);
        assert_eq!(
            gallery_appraisal_choice(&catalog, Some("渴望的品鉴"), false, &reordered, &panels),
            None
        );
        assert_eq!(
            gallery_appraisal_choice(&catalog, None, false, &labels, &panels),
            None
        );
        assert_eq!(
            gallery_appraisal_choice(&catalog, None, true, &labels, &panels),
            Some(3)
        );
        let mut unrelated = catalog.events[2].clone();
        unrelated["id"] = json!("other-event");
        unrelated["name"] = json!("不相同的事件");
        catalog.events.push(unrelated);
        assert_eq!(
            gallery_appraisal_choice(&catalog, None, true, &labels, &panels),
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
            index.catalog_bindings(&catalog, "新事件", &labels, panels)
        };
        assert_eq!(read(&index, &panels).unwrap()[0].options, ["b", "a"]);
        assert_eq!(
            index.catalog_bindings(&catalog, "新事件", &labels[..1], &panels[..1]),
            Err(IncompleteOptions)
        );
        assert_eq!(
            index.catalog_bindings(&catalog, "同选项的其他事件", &labels, &panels),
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
            index.catalog_bindings(&catalog, "新事件", &labels, &panels),
            Err(AmbiguousOrder)
        );
    }
}
