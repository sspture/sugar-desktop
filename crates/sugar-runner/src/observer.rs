use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    sync::Arc,
};

use serde_json::{Value, json};
use sugar_assets::Assets;
use sugar_core::{
    EngineStep, FrameSnapshot, GoalLedger, LogicalPoint, MotionFingerprint, PageId, Rotation,
    reward_cards::DestinySlot,
    round::{RoundConfig, RoundObservation},
};
use sugar_ocr_onnx::{LocalOcr, ModelConfig, OcrUnavailable};
use sugar_vision::{
    Config, FrameEvidence, OcrProvider, Recognizer, Rect, RgbaFrame, Session,
    m3_evidence::RoundVisionContext,
};

#[derive(Clone, Debug)]
pub struct Diagnosis {
    pub frame: FrameSnapshot,
    pub source_size: [u32; 2],
    pub proof: Option<String>,
    pub missing: Vec<String>,
    pub input_rotation: Option<Rotation>,
    pub ocr_available: bool,
    pub evidence: Option<Arc<Value>>,
    pub last_decision: Option<Arc<FrameDecision>>,
    pub timing: Option<Arc<crate::FrameTiming>>,
}

#[derive(Clone, Debug)]
pub struct FrameDecision {
    pub sequence: u64,
    pub step: EngineStep,
}

pub struct ObservedFrame {
    pub diagnosis: Diagnosis,
    pub rules: RoundObservation,
}

pub trait Observer: Send + 'static {
    fn prepare(&self, _config: &mut RoundConfig) {}
    fn configure_vision(&mut self, _config: Config) {
        self.clear();
    }
    fn observe(
        &mut self,
        image: &RgbaFrame,
        sequence: u64,
        config: &RoundConfig,
        goals: &GoalLedger,
    ) -> anyhow::Result<ObservedFrame>;
    fn clear(&mut self);
    fn safety_gold_focus(&mut self, _point: Option<LogicalPoint>) {}
}

/// The runner keeps this observer on a blocking worker and the engine on the actor.
pub struct LiveObserver<P> {
    assets: Arc<Assets>,
    recognizer: Recognizer<'static>,
    provider: P,
    config: Config,
    session: Session,
    generation: u64,
    source_size: Option<[u32; 2]>,
    gold_focus: Option<LogicalPoint>,
    route_survey: bool,
}

impl<P: OcrProvider> LiveObserver<P> {
    pub fn load(
        path: impl AsRef<Path>,
        config: Config,
        provider: P,
        exclusion: Option<Rect>,
    ) -> anyhow::Result<Self> {
        Self::from_assets(Assets::load_runtime(path)?, config, provider, exclusion)
    }

    pub fn from_assets(
        assets: Assets,
        config: Config,
        provider: P,
        exclusion: Option<Rect>,
    ) -> anyhow::Result<Self> {
        let assets = Arc::new(assets);
        let recognizer = Recognizer::from_shared(Arc::clone(&assets), exclusion)?;
        Ok(Self {
            assets,
            recognizer,
            provider,
            config,
            session: Session::default(),
            generation: 0,
            source_size: None,
            gold_focus: None,
            route_survey: false,
        })
    }

    pub fn with_route_survey(mut self) -> Self {
        self.route_survey = true;
        self
    }

    pub fn set_vision_config(&mut self, config: Config) {
        self.provider.clear_cache();
        self.config = config;
        self.session = Session::default();
        self.generation = self.generation.saturating_add(1);
    }

    pub fn assets(&self) -> &Assets {
        &self.assets
    }

    pub fn shared_assets(&self) -> Arc<Assets> {
        Arc::clone(&self.assets)
    }
}

impl LiveObserver<LocalOcr> {
    /// Desktop defaults to the full emulator frame and an explicitly configured local model bundle.
    pub fn load_local(
        assets: impl AsRef<Path>,
        config: Config,
        models: Option<&ModelConfig>,
    ) -> anyhow::Result<Self> {
        let provider = models.map(LocalOcr::load).unwrap_or_default();
        Self::load(assets, config, provider, None)
    }

    pub fn ocr_backend_name(&self) -> Option<&'static str> {
        self.provider.backend_name()
    }

    pub fn ocr_unavailable_reason(&self) -> Option<&OcrUnavailable> {
        self.provider.unavailable_reason()
    }
}

impl<P: OcrProvider + Send + 'static> Observer for LiveObserver<P> {
    fn prepare(&self, config: &mut RoundConfig) {
        self.recognizer.configure_round(config);
    }

    fn configure_vision(&mut self, config: Config) {
        self.set_vision_config(config);
    }

    fn observe(
        &mut self,
        image: &RgbaFrame,
        sequence: u64,
        config: &RoundConfig,
        goals: &GoalLedger,
    ) -> anyhow::Result<ObservedFrame> {
        if self.source_size != Some(image.source_size()) {
            self.clear();
            self.source_size = Some(image.source_size());
        }
        let actual_vision;
        let vision = if let Some(actual) = config.entered_codex {
            actual_vision = Config {
                season: actual.element.map(i64::from),
                ..self.config.clone()
            };
            &actual_vision
        } else {
            &self.config
        };
        let previous_rotation = self.session.confirmed_rotation();
        let result = self
            .recognizer
            .read_live(image, &mut self.session, vision, &self.provider);
        if previous_rotation.is_some() && previous_rotation != self.session.confirmed_rotation() {
            self.provider.clear_cache();
            self.generation = self.generation.saturating_add(1);
            self.gold_focus = None;
        }
        let mut rules = self.recognizer.round_observation(
            image,
            vision,
            &result,
            RoundVisionContext {
                config,
                goals,
                generation: self.generation,
                ocr: Some(&self.provider),
            },
        );
        if self.route_survey && !config.disable_route_survey {
            rules.route.survey_enabled = true;
            rules.route.survey_view =
                self.recognizer
                    .route_survey_view(image, &result, vision.season);
        }
        rules.route.survey_node_details =
            self.route_survey && self.recognizer.route_node_details(image, &result);
        if let Some(point) = self.gold_focus {
            rules.route.safety.focused_gold =
                self.recognizer.focused_safety_gold(image, &result, point);
        }
        let mut frame = rules.season.normalize(
            result
                .frame
                .to_snapshot(
                    sequence,
                    FrameEvidence {
                        motion: Some(motion(image)),
                        crystal_spend: rules.crystal_spend,
                        ..FrameEvidence::default()
                    },
                )
                .map_err(|error| anyhow::anyhow!("invalid recognition metadata: {error:?}"))?,
        );
        frame.flags.crystal_spend = frame
            .flags
            .crystal_spend
            .or_else(|| rules.dice.crystal_spend(frame));
        if rules.route.survey_node_details
            && !frame.flags.network_retry
            && frame.flags.crystal_spend.is_none()
        {
            frame.page = PageId::ExpandedMap;
            frame.subtype = None;
            frame.quality = sugar_core::FrameQuality::Known;
        }
        let treasury = rules.route.normalize_treasury(&mut frame);
        let input_rotation =
            frame.rotation.or(self
                .session
                .confirmed_rotation()
                .map(|rotation| match rotation {
                    sugar_vision::Rotation::Normal => Rotation::Normal,
                    sugar_vision::Rotation::Reversed => Rotation::Reversed,
                }));
        Ok(ObservedFrame {
            diagnosis: Diagnosis {
                frame,
                source_size: image.source_size(),
                proof: if rules.route.survey_node_details && frame.page == PageId::ExpandedMap {
                    Some("route-map-node-details".into())
                } else if treasury {
                    Some("treasury-chest-foreground".into())
                } else {
                    result.proof
                },
                missing: result.missing.into_iter().collect(),
                input_rotation,
                ocr_available: self.provider.available(),
                evidence: diagnostic_evidence(frame.page, &rules, &self.assets, config, goals)
                    .map(Arc::new),
                last_decision: None,
                timing: None,
            },
            rules,
        })
    }

    fn safety_gold_focus(&mut self, point: Option<LogicalPoint>) {
        self.gold_focus = point;
    }

    fn clear(&mut self) {
        self.provider.clear_cache();
        self.session = Session::default();
        self.generation = self.generation.saturating_add(1);
        self.gold_focus = None;
    }
}

fn diagnostic_evidence(
    page: PageId,
    rules: &RoundObservation,
    assets: &Assets,
    config: &RoundConfig,
    goals: &GoalLedger,
) -> Option<Value> {
    match page {
        PageId::Story => Some(json!({
            "kind": "story",
            "continueArrow": rules.common.story_continue,
            "textFingerprint": rules.common.story_board.map(|board| format!("{:08x}", board.0)),
            "branch": rules.common.story_side.map(|side| format!("{side:?}")),
        })),
        PageId::Route => {
            use sugar_core::route_map::NodePosition;

            let map = rules.route.map.as_ref()?;
            let origin = map.origin();
            let reachable = origin
                .into_iter()
                .flat_map(|from| {
                    (1..=5).filter_map(move |row| {
                        let to = NodePosition::new(row, from.column() + 1)?;
                        let tile = map.graph.tile(to)?;
                        (map.graph.link(from, to) == Some(true)).then(|| {
                            json!({
                                "row": row,
                                "column": to.column(),
                                "kind": format!("{:?}", tile.kind),
                                "seasonReward": tile.season_reward_name(config.run_season()),
                            })
                        })
                    })
                })
                .collect::<Vec<_>>();
            Some(json!({
                "kind": "route",
                "origin": origin.map(|node| json!({"row": node.row(), "column": node.column()})),
                "navigationEnabled": rules.route.survey_enabled,
                "previewVerified": rules.season.s1.preview_control,
                "reachable": reachable,
            }))
        }
        PageId::OpeningDestiny => {
            // The game rules store these as middle, left, right.
            let slots = [1, 0, 2].map(|index| match &rules.cards.destiny[index] {
                DestinySlot::Unread => json!({"state": "unread"}),
                DestinySlot::Empty => json!({"state": "empty"}),
                DestinySlot::Present(None) => json!({"state": "nameUnverified"}),
                DestinySlot::Present(Some(name)) => {
                    json!({"state": "verified", "name": name.as_str()})
                }
            });
            let names_complete = rules
                .cards
                .destiny
                .iter()
                .all(|slot| matches!(slot, DestinySlot::Present(Some(_)) | DestinySlot::Empty));
            Some(json!({
                "kind": "openingDestiny",
                "slotsLeftToRight": slots,
                "namesComplete": names_complete,
                "skipReady": rules.cards.skip_ready,
                "confirmReady": rules.cards.confirm_ready,
            }))
        }
        PageId::Event => {
            let event = &rules.route.event;
            let review = event.text_review.as_ref();
            let options = event
                .options
                .iter()
                .enumerate()
                .map(|(index, panel)| {
                    json!({
                        "position": index + 1,
                        "available": panel.available,
                        "ocrText": review.and_then(|text| text.options.get(index)?.as_deref()),
                        "ocrLines": event.panel_text.get(index).map(|text| &text.lines),
                        "textSafety": event.panel_text.get(index).map(|text| format!("{:?}", text.safety)),
                        "catalogLabel": panel.label,
                        "optionId": (!panel.key.as_str().is_empty()).then(|| panel.key.as_str()),
                        "selectionPoint": panel.target.map(|point| point.0),
                        "safeExit": event.fallback_panels.get(index).map(|panel| panel.safe_exit),
                    })
                })
                .collect::<Vec<_>>();
            Some(json!({
                "kind": "event",
                "identity": format!("{:?}", event.identity),
                "titleState": format!("{:?}", event.title),
                "titleFolded": event.title_folded,
                "optionVariant": event.option_variant,
                "ocrTitle": review.and_then(|text| text.title.as_deref()),
                "catalogName": event.name,
                "stage": event.stage.as_ref().map(|stage| stage.as_str()),
                "verifiedFixedChoice": event.verified_fixed_choice,
                "issue": review.and_then(|text| text.issue.map(|issue| format!("{issue:?}"))),
                "panelCount": options.len(),
                "selectedPosition": event.selected_ordinal,
                "options": options,
            }))
        }
        PageId::Confirmation | PageId::NetworkDialog | PageId::Dice => {
            let modal = &rules.common.modal;
            Some(json!({
                "kind": "dialog",
                "ocrLines": rules.dialog_ocr_lines,
                "verifiedNonCrystal": modal.ocr_non_crystal_verified,
                "safeCancelPoint": modal.safe_cancel.map(|point| point.0),
                "ocrConfirmPoint": modal.ocr_confirm.map(|point| point.0),
                "shopPaidRefreshText": rules.route.shop.refresh_dialog_candidate,
                "memorySkipText": modal.memory_skip_confirm.is_some(),
                "rewardMemoryLimitText": modal.reward_memory_limit_confirm.is_some(),
                "codexModal": rules.codex.modal.map(|modal| format!("{modal:?}")),
                "diceStage": rules.dice.stage.map(|stage| format!("{stage:?}")),
            }))
        }
        PageId::Shop => Some(json!({
            "kind": "shop",
            "credits": rules.route.shop.credits,
            "refreshAvailable": rules.route.shop.refresh_available,
            "refreshPrice": rules.route.shop.refresh_price.map(|price| format!("{price:?}")),
            "freeRefreshRemaining": rules.route.shop.free_remaining,
            "removalUnavailable": rules.route.shop.removal_unavailable,
            "shelves": rules.route.shop.items.iter().zip(&rules.shop_item_names).enumerate().map(
                |(index, (item, name))| json!({
                    "position": index + 1,
                    "name": name.as_ref().map(|name| name.as_str()),
                    "category": item.category.map(|category| format!("{category:?}")),
                    "margin": item.margin.map(|margin| format!("{margin:?}")),
                })
            ).collect::<Vec<_>>(),
        })),
        PageId::CardOffer | PageId::TrainingCard | PageId::FlashList | PageId::CopyList => {
            use sugar_core::reward_cards::CardIdentity;

            let cards = &rules.cards;
            let selected = cards.deck.as_ref().and_then(|deck| {
                deck.presets
                    .iter()
                    .chain(deck.ordinary.iter().flatten())
                    .find(|row| row.selected == Some(true))
                    .and_then(|row| row.title.as_ref().map(|name| name.as_str()))
            });
            Some(json!({
                "kind": if matches!(page, PageId::FlashList | PageId::CopyList) {"deck"} else {"cardOffer"},
                "names": cards.offered.each_ref().map(|choice| match choice {
                    CardIdentity::Named(name) => Some(name.as_str()),
                    _ => None,
                }),
                "selected": selected,
                "confirmReady": cards.confirm_ready,
                "skipReady": cards.skip_ready,
            }))
        }
        PageId::EquipmentOffer | PageId::EquipmentRecipient | PageId::GearEngraving => {
            let equipment = &rules.equipment;
            let offered = if page == PageId::EquipmentOffer {
                equipment.offer.as_slice()
            } else {
                std::slice::from_ref(&equipment.recipient)
            };
            Some(json!({
                "kind": "equipment",
                "items": offered.iter().map(|gear| json!({
                    "name": gear.name.as_ref().map(|name| name.as_str()),
                    "identity": format!("{:?}", gear.identity),
                    "engraving": match &gear.mark {
                        sugar_core::reward_equipment::EngravingRead::Known(name) => Some(name.as_str()),
                        _ => None,
                    },
                })).collect::<Vec<_>>(),
                "refineReady": equipment.refine_ready,
            }))
        }
        PageId::CardRecipient => {
            let card = &rules.recipient;
            Some(json!({
                "kind": "cardRecipient",
                "name": card.card_title.as_ref().or(card.event_card_title.as_ref())
                    .or(card.memory_title.as_ref()).or(card.desire_title.as_ref())
                    .or(card.taboo_title.as_ref()).map(|name| name.as_str()),
                "selected": card.selected.iter().position(|state| *state == Some(true)).map(|i| i + 1),
                "freeReady": card.free_ready,
                "paidReady": card.paid_ready,
            }))
        }
        PageId::CodexChoice | PageId::CodexReward | PageId::SeasonList => {
            let labels = match assets.entries.get("entry_data.json") {
                Some(sugar_assets::Asset::Entry(entry)) => entry.codex_affixes.get("labels"),
                _ => None,
            };
            let affixes = |evidence: &sugar_core::codex_affixes::AffixEvidence| {
                json!({
                    "unreadRows": evidence.unread_rows,
                    "bottomClear": evidence.bottom_clear,
                    "tags": evidence.visible.iter().map(|tag| json!({
                        "family": tag.family.name(),
                        "label": labels.and_then(|labels| labels[tag.family.name()]["name"].as_str()),
                        "tier": tag.tier,
                    })).collect::<Vec<_>>(),
                })
            };
            let codex = &rules.codex;
            Some(json!({
                "kind": if page == PageId::SeasonList {"seasonAffixes"} else {"codex"},
                "candidates": codex.candidates.iter().map(|card| json!({
                    "storage": format!("{:?}", card.storage),
                    "selected": card.highlighted,
                    "affixes": card.affixes.as_ref().map(affixes),
                })).collect::<Vec<_>>(),
                "affixes": codex.season_affixes.as_ref().map(affixes),
                "pt": codex.season_pt,
            }))
        }
        PageId::MemoryOffer
        | PageId::Workshop
        | PageId::MemoryReplacement
        | PageId::MemoryUpgrade => {
            let power = &rules.power;
            Some(json!({
                "kind": "memory",
                "confirmReady": power.confirmation_ready,
                "selectedCenter": power.selected_center,
                "workshopTitle": power.workshop_title.as_ref().map(|title| title.as_str()),
                "upgradeTitles": power.upgrade_titles.each_ref().map(|title| title.as_ref().map(|title| title.as_str())),
                "candidates": power.candidates.iter().map(|item| json!({
                    "title": item.title.as_ref().map(|title| title.as_str()),
                    "effect": item.effect.as_ref().map(|effect| effect.as_str()),
                    "refreshRemaining": item.refresh_remaining,
                })).collect::<Vec<_>>(),
            }))
        }
        PageId::MaskOffer | PageId::MaskEngraving => {
            let mask = &rules.power.mask;
            let kind = if page == PageId::MaskOffer {
                sugar_core::GoalKind::Mask
            } else {
                sugar_core::GoalKind::MaskEngraving
            };
            let goal = goals.item(kind);
            Some(json!({
                "kind": "mask",
                "name": mask.mark_name.as_ref().or(mask.body_name.as_ref()).map(|name| name.as_str()),
                "otherVisibleCandidates": mask.two_card_bodies.as_ref().map(|cards| cards.each_ref().map(|(center, name)| json!({"center": center, "name": name.as_ref().map(|name|name.as_str())}))),
                "targetEnabled": if page == PageId::MaskOffer { config.power.mask_enabled } else { config.power.mask_mark_enabled },
                "targetActor": config.power.actor.map(|actor| format!("{actor:?}")),
                "targetNames": goal.map(|goal|goal.pending().iter().map(|name|name.as_str()).collect::<Vec<_>>()),
                "targetRemaining": goal.map(|goal|goal.remaining()),
                "selectedActor": mask.selected_actor.map(|actor| format!("{actor:?}")),
                "refreshAvailable": mask.refresh_available,
                "refreshRemaining": match mask.refresh_counter { Some(sugar_core::power_handlers::MaskCounter::Count(count)) => Some(count), _ => None },
                "counter": mask.refresh_counter.map(|counter| format!("{counter:?}")),
            }))
        }
        PageId::Settlement | PageId::CheckpointNotice => Some(json!({
            "kind": "settlement",
            "checkpoint": format!("{:?}", rules.common.checkpoint),
            "extraRewardCards": rules.common.extra_reward.count,
            "extraRewardState": format!("{:?}", rules.common.extra_reward.view),
            "unavailable": rules.common.extra_reward.unavailable,
        })),
        _ => None,
    }
}

fn motion(image: &RgbaFrame) -> MotionFingerprint {
    let mut hash = DefaultHasher::new();
    image.source_size().hash(&mut hash);
    let view = image.view(sugar_vision::Rotation::Normal, None);
    for y in (128..641).step_by(64) {
        for x in (208..1233).step_by(64) {
            view.pixel(x, y).hash(&mut hash);
        }
    }
    MotionFingerprint(hash.finish())
}
