use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    sync::Arc,
};

use serde_json::{Value, json};
use sugar_assets::{Asset, Assets};
use sugar_core::{
    EngineStep, FrameSnapshot, GoalLedger, LogicalPoint, MotionFingerprint, PageId, Rotation,
    reward_cards::DestinySlot,
    round::{DecisionDomain, ModalDecisionTrace, RoundConfig, RoundObservation},
};
use sugar_ocr_onnx::{LocalOcr, ModelConfig, OcrUnavailable};
use sugar_vision::{
    Config, FrameEvidence, OcrProvider, Recognizer, Rect, RgbaFrame, Session,
    m3_evidence::RoundVisionContext,
};

#[derive(Clone, Debug)]
pub struct Diagnosis {
    pub frame: FrameSnapshot,
    pub transition: Option<crate::SceneTransition>,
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
    pub verified_event_board: Option<sugar_core::BoardFingerprint>,
    pub confirmed_receipt: bool,
    pub domain: DecisionDomain,
    pub step: EngineStep,
    pub modal_evidence: Option<Arc<Value>>,
}

impl Diagnosis {
    pub fn combat_reason(&self) -> Option<&str> {
        self.evidence.as_deref()?.get("combatReason")?.as_str()
    }

    pub(crate) fn record_modal_decision(&mut self, trace: &ModalDecisionTrace) {
        let evidence = self.evidence.get_or_insert_with(|| Arc::new(json!({})));
        let mut reason = std::borrow::Cow::Borrowed(trace.reason);
        if let sugar_core::modal::ModalKind::OcrVerified(action) = trace.kind {
            reason = format!("{} · 触发动作={action:?}", trace.reason).into();
        }
        let paid_prompt =
            trace.meaning == Some(sugar_core::rules_common::ModalMeaning::PaidShopRefresh);
        Arc::make_mut(evidence)["modalDecision"] = json!({
            "kind": format!("{:?}", trace.kind),
            "reason": reason,
            "sourcePageId": trace.source_page.map(PageId::raw),
            "bodyMeaning": trace.meaning.map(|meaning| format!("{meaning:?}")),
            "trigger": trace.trigger.as_ref().map(|trigger| json!({
                "pageId": trigger.page.raw(),
                "action": format!("{:?}", trigger.action),
                "attemptId": trigger.attempt.0.to_string(),
                "ageMs": trigger.age_ms,
                "sentOrUncertain": trigger.sent,
                "valid": trigger.valid,
                "shopRefresh": trigger.shop_refresh,
            })),
            "causalConfirmPoint": trace.causal_confirmation.map(|point| point.0),
            "shopOwnership": trace.shop.map(|shop| {
                let blockers = [
                    (shop.linked_page != Some(PageId::Shop), "关联页不是商店"),
                    (!shop.refresh_trigger, "没有有效的刷新触发"),
                    (shop.removal_modal, "删卡弹窗仍占用"),
                    (shop.codex_modal, "法典弹窗仍占用"),
                    (shop.suspended_action, "上一个动作仍挂起"),
                    (paid_prompt && !shop.paid_refresh_pending, "没有待确认的付费刷新"),
                    (!paid_prompt && !shop.paid_refresh_pending && !shop.free_refresh_pending, "没有待确认的刷新"),
                ].into_iter().filter_map(|(blocked, reason)| blocked.then_some(reason)).collect::<Vec<_>>();
                json!({
                    "linkedPageId": shop.linked_page.map(PageId::raw),
                    "paidRefreshPending": shop.paid_refresh_pending,
                    "freeRefreshPending": shop.free_refresh_pending,
                    "removalRequested": shop.removal_requested,
                    "cardRemovalActive": shop.card_removal_active,
                    "creditsBefore": shop.credits_before,
                    "refreshMinimum": shop.refresh_minimum,
                    "blockers": blockers,
                })
            }),
        });
    }

    pub(crate) fn record_notice_decision(&mut self, reason: &'static str) {
        let evidence = self.evidence.get_or_insert_with(|| Arc::new(json!({})));
        Arc::make_mut(evidence)["noticeDecision"] = json!({"reason": reason});
    }

    /// Recognition sees the pictures, but only the current run knows the party
    /// order and whether a mask actually changed the ledger.
    pub(crate) fn record_reward_outcome(
        &mut self,
        round: &sugar_core::round::Round,
        rules: &RoundObservation,
        previous: &GoalLedger,
    ) {
        use sugar_core::power_handlers::ActorMask;
        if matches!(
            self.frame.page,
            PageId::EquipmentOffer | PageId::EquipmentRecipient
        ) && let Some(data) = self.evidence.as_mut()
            && let Some(reason) = round.rewards.equipment.reason(self.frame.sequence)
        {
            Arc::make_mut(data)["equipmentReason"] = json!(reason);
        }
        let mask = &rules.power.mask;
        if matches!(self.frame.page, PageId::MaskOffer | PageId::MaskEngraving)
            && let Some(data) = self.evidence.as_mut()
            && let Some(reason) = round.rewards.power.mask_reason(self.frame.sequence)
        {
            Arc::make_mut(data)["maskReason"] = json!(reason);
        }
        if self.frame.page == PageId::MaskOffer
            && mask.two_card_bodies.is_some()
            && let Some(actor) = round.config.power.actor
            && let Some(data) = self.evidence.as_mut()
        {
            let scene = Arc::make_mut(data);
            scene["pairOwner"] = match round.rewards.power.actor_mask(mask, actor) {
                ActorMask::Visible(point, name) => {
                    scene["name"] = json!(name.map(|n| n.as_str()));
                    scene["ownerCenter"] = json!(point.0[0]);
                    json!("matched")
                }
                ActorMask::Absent => json!("absent"),
                ActorMask::Unresolved => json!("unresolved"),
            };
        }
        if let Some(name) = round.goals.mask()
            && previous.round() == round.goals.round()
            && previous.mask() != Some(name)
            && round
                .goals
                .target_receipt_count(sugar_core::GoalKind::Mask, name)
                > 0
        {
            let data = self.evidence.get_or_insert_with(|| Arc::new(json!({})));
            Arc::make_mut(data)["maskCredited"] = json!(name.as_str());
        }
    }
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
    fn observe_with_confirmation_hint(
        &mut self,
        image: &RgbaFrame,
        sequence: u64,
        config: &RoundConfig,
        goals: &GoalLedger,
        skip_confirmation_ocr: bool,
    ) -> anyhow::Result<ObservedFrame> {
        self.observe_with_hints(image, sequence, config, goals, skip_confirmation_ocr, false)
    }
    fn observe_with_hints(
        &mut self,
        image: &RgbaFrame,
        sequence: u64,
        config: &RoundConfig,
        goals: &GoalLedger,
        _skip_confirmation_ocr: bool,
        _expects_free_equipment: bool,
    ) -> anyhow::Result<ObservedFrame> {
        self.observe(image, sequence, config, goals)
    }
    fn clear(&mut self);
    fn safety_gold_focus(&mut self, _point: Option<LogicalPoint>) {}
}

/// The runner keeps this observer on a blocking worker and the engine on the actor.
pub struct LiveObserver<P> {
    assets: Arc<Assets>,
    gear_labels: BTreeMap<String, String>,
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
        let path = path.as_ref();
        Ok(
            Self::from_assets(Assets::load_runtime(path)?, config, provider, exclusion)?
                .with_combat_guide(sugar_vision::CombatGuide::load(path.parent())),
        )
    }

    pub fn from_assets(
        assets: Assets,
        config: Config,
        provider: P,
        exclusion: Option<Rect>,
    ) -> anyhow::Result<Self> {
        let assets = Arc::new(assets);
        let recognizer = Recognizer::from_shared(Arc::clone(&assets), exclusion)?;
        let gear_labels = equipment_labels(&assets);
        Ok(Self {
            assets,
            gear_labels,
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

    pub fn with_combat_guide(mut self, guide: sugar_vision::CombatGuide) -> Self {
        self.recognizer = self.recognizer.with_combat_guide(guide);
        self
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
        self.observe_with_confirmation_hint(image, sequence, config, goals, false)
    }

    fn observe_with_hints(
        &mut self,
        image: &RgbaFrame,
        sequence: u64,
        config: &RoundConfig,
        goals: &GoalLedger,
        skip_confirmation_ocr: bool,
        expects_free_equipment: bool,
    ) -> anyhow::Result<ObservedFrame> {
        if self.source_size != Some(image.source_size()) {
            self.clear();
            self.source_size = Some(image.source_size());
        }
        // The task owns the season, including a codex with no element.
        // A connection can span several runs and settings changes.
        let season =
            if config.season.farming && config.combat.mode == sugar_core::combat::TaskMode::Farm {
                config.run_element().map(i64::from)
            } else {
                self.config.season
            };
        let actual_vision;
        let vision = if season != self.config.season {
            actual_vision = Config {
                season,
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
                skip_confirmation_ocr,
                expects_free_equipment,
            },
        );
        let survey = self.route_survey && config.combat.mode == sugar_core::combat::TaskMode::Farm;
        if survey && !config.disable_route_survey {
            rules.route.survey_enabled = true;
        }
        // Turning navigation off may leave the survey's last map open.
        if (rules.route.survey_enabled
            || (survey
                && result.frame.page_id == PageId::NetworkDialog.raw()
                && result.frame.subtype == Some(0)))
            && let Some((view, rotation)) =
                self.recognizer
                    .route_survey_view(image, &result, vision.season, &mut self.session)
        {
            rules.route.survey_view = Some(view);
            rules.season.s1.expanded_controls_verified = true;
            rules.season.s1.expanded_rotation = Some(rotation);
        }
        rules.route.survey_node_details =
            survey && self.recognizer.route_node_details(image, &result);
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
        let verified_dialog = frame.page == PageId::Unknown
            && !frame.flags.network_retry
            && !frame.flags.overlay_incomplete
            && frame.flags.crystal_spend.is_none()
            && rules.common.modal.ocr_confirm.is_some();
        let dialog_proof = match rules.common.modal.ocr_meaning.filter(|_| verified_dialog) {
            Some(sugar_core::modal::ModalMeaning::RewardMemoryLimit) => {
                Some("reward-memory-limit-dialog")
            }
            Some(sugar_core::modal::ModalMeaning::FreeEquipmentRefine) => {
                Some("equipment-refine-credit-dialog")
            }
            _ => None,
        };
        if dialog_proof.is_some() {
            frame.page = PageId::Confirmation;
            frame.subtype = None;
            frame.quality = sugar_core::FrameQuality::Known;
        }
        if rules.route.survey_node_details
            && !frame.flags.network_retry
            && frame.flags.crystal_spend.is_none()
        {
            frame.page = PageId::ExpandedMap;
            frame.subtype = None;
            frame.quality = sugar_core::FrameQuality::Known;
        }
        let treasury = rules.route.normalize_treasury(&mut frame);
        if config.combat.is_sortie() && frame.flags.crystal_spend.is_none() {
            frame = rules.sortie.normalize(frame);
        }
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
                transition: None,
                source_size: image.source_size(),
                proof: if frame.page == PageId::Sortie {
                    Some("sortie-evidence".into())
                } else if rules.route.survey_node_details && frame.page == PageId::ExpandedMap {
                    Some("route-map-node-details".into())
                } else if let Some(proof) = dialog_proof {
                    Some(proof.into())
                } else if treasury {
                    Some("treasury-chest-foreground".into())
                } else {
                    result.proof
                },
                missing: result.missing.into_iter().collect(),
                input_rotation,
                ocr_available: self.provider.available(),
                evidence: diagnostic_evidence(
                    frame.page,
                    &rules,
                    &self.assets,
                    config,
                    goals,
                    Some(&self.gear_labels),
                )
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

fn equipment_labels(assets: &Assets) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::new();
    if let Some(Asset::Objects(objects)) = assets.entries.get("object_data.json") {
        for row in &objects.equipment {
            if row["locale"] == "zh-CN"
                && let Some((key, label)) = row["name"].as_str().zip(row["displayName"].as_str())
            {
                labels.insert(key.to_owned(), label.to_owned());
                if let Some(key) = objects.aliases.get(key).and_then(Value::as_str) {
                    labels.insert(key.to_owned(), label.to_owned());
                }
            }
        }
    }
    if let Some(Asset::Controls(controls)) = assets.entries.get("controls.json") {
        for items in controls
            .iter()
            .filter_map(|control| control.equipment.as_ref()?.get("items")?.as_array())
        {
            for item in items {
                if let Some((key, label)) = item["id"].as_str().zip(item["name"].as_str()) {
                    labels.insert(key.to_owned(), label.to_owned());
                }
            }
        }
    }
    labels
}

fn diagnostic_evidence(
    page: PageId,
    rules: &RoundObservation,
    assets: &Assets,
    config: &RoundConfig,
    goals: &GoalLedger,
    gear_labels: Option<&BTreeMap<String, String>>,
) -> Option<Value> {
    let equipment_name = |name: &str| {
        gear_labels
            .and_then(|labels| labels.get(name))
            .cloned()
            .unwrap_or_else(|| name.to_owned())
    };
    let memory_name = |name: &str| {
        if name.starts_with("记忆：") || name.starts_with("記憶：") {
            name.to_owned()
        } else {
            format!("记忆：{name}")
        }
    };
    let taboo_name = |name: &str| sugar_core::season_s1::taboo_title_cn(name).map(str::to_owned);
    match page {
        PageId::Battle if config.combat.needs_probes() => {
            let battle = &rules.common.battle;
            let view = &battle.combat;
            let mut hand = Vec::new();
            for (index, card) in view
                .hand
                .iter()
                .take(view.hand_count.unwrap_or_default().into())
                .enumerate()
            {
                hand.push(json!({
                    "slot": index + 1,
                    "kind": card.map(|value| value.kind.label()),
                    "cost": card.and_then(|value| value.cost),
                    "point": card.map(|value| value.point.0),
                    "tactic": view.tactics[index].label(),
                    "name": rules.battle_hand[index].name,
                    "catalogOwner": rules.battle_hand[index].catalog_owner,
                    "portraitOwner": rules.battle_hand[index].portrait_owner,
                    "ownerMarker": view.owner_markers[index].map(|point| point.0),
                }));
            }
            let enemies: Vec<_> = view
                .enemies
                .iter()
                .zip(view.enemy_counts)
                .zip(view.enemy_vitals)
                .filter_map(|((point, count), vitals)| {
                    point.map(|point| json!({"point": point.0, "count": count, "vitals": vitals}))
                })
                .collect();
            Some(json!({
                "kind": "battle",
                "ap": view.ap,
                "handCount": view.hand_count,
                "hand": hand,
                "auto": view.auto,
                "manualToolbar": view.manual_toolbar,
                "manualLock": view.manual_lock,
                "endTurn": view.end_turn.map(|p| p.0),
                "enemies": enemies,
                "hpPercent": view.team_vitals.hp_percent,
                "teamVitals": view.team_vitals,
                "ep": battle.ego.ep,
                "egoReady": battle.ego.slots.map(|slot| slot.ready),
                "cardChoice": battle.card_choice,
                "declaration": battle.declaration_needed.or(battle.declaration_sample),
                "enemyInfo": battle.enemy_info,
            }))
        }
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
            use sugar_core::modal::ModalMeaning;

            let modal = &rules.common.modal;
            Some(json!({
                "kind": "dialog",
                "ocrLines": rules.dialog_ocr_lines,
                "ocrMeaning": modal.ocr_meaning.map(|meaning| format!("{meaning:?}")),
                "safeCancelPoint": modal.safe_cancel.map(|point| point.0),
                "ocrConfirmPoint": modal.ocr_confirm.map(|point| point.0),
                "shopPaidRefreshText": modal.ocr_meaning == Some(ModalMeaning::PaidShopRefresh),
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
                    "name": name.as_ref().map(|name| {
                        if item.category == Some(sugar_core::route_shop::ShelfCategory::Gear) {
                            equipment_name(name.as_str())
                        } else {
                            taboo_name(name.as_str()).unwrap_or_else(|| name.as_str().to_owned())
                        }
                    }),
                    "category": item.category.map(|category| format!("{category:?}")),
                    "margin": item.margin.map(|margin| format!("{margin:?}")),
                })
            ).collect::<Vec<_>>(),
        })),
        PageId::Removal => {
            let deck = rules.cards.deck.as_ref();
            Some(json!({
                "kind": "removal",
                "cardsRequired": deck.and_then(|deck| deck.removal_required),
                "cardsSelected": deck.and_then(|deck| deck.removal_selected),
                "visiblePresets": deck.map(|deck| deck.presets.len()),
                "listLoaded": deck.and_then(|deck| deck.loaded),
                "atListBottom": deck.map(|deck| deck.bottom),
                "confirmReady": rules.cards.confirm_ready,
                "skipWhenNoPreset": config.cards.skip_after_no_removal_preset,
            }))
        }
        PageId::Safety => {
            let view = &rules.route.safety;
            let gold = match view.gold {
                sugar_core::route_safety::GoldFlash::Present(point) => json!({"position": point.0}),
                sugar_core::route_safety::GoldFlash::Absent => json!({"state": "absent"}),
                sugar_core::route_safety::GoldFlash::Unread => json!({"state": "unread"}),
            };
            Some(json!({"kind": "safety", "shopPresent": view.shop_present, "gold": gold}))
        }
        PageId::FlashEffect | PageId::FlashEffectNext => Some(json!({
            "kind": "flashEffects",
            "badges": rules.cards.flash_badges.map(|badge| badge.map(|badge| badge.label())),
            "presets": rules.cards.recommendations,
            "skipReady": rules.cards.skip_ready,
            "rightSkipReady": rules.cards.flash_right_skip_ready,
        })),
        PageId::CardOffer | PageId::TrainingCard | PageId::FlashList | PageId::CopyList => {
            use sugar_core::reward_cards::CardIdentity;

            let cards = &rules.cards;
            let selected = cards.deck.as_ref().and_then(|deck| {
                deck.presets
                    .iter()
                    .chain(deck.ordinary.iter().flatten())
                    .find(|row| row.selected == Some(true))
                    .and_then(|row| {
                        row.title.as_ref().map(|name| {
                            taboo_name(name.as_str()).unwrap_or_else(|| name.as_str().to_owned())
                        })
                    })
            });
            Some(json!({
                "kind": if matches!(page, PageId::FlashList | PageId::CopyList) {"deck"} else {"cardOffer"},
                "names": cards.offered.each_ref().map(|choice| match choice {
                    CardIdentity::Named(name) => Some(name.as_str()),
                    CardIdentity::Unavailable => Some("不可选"),
                    _ => None,
                }),
                "selected": selected,
                "confirmReady": cards.confirm_ready,
                "skipReady": cards.skip_ready,
            }))
        }
        PageId::DesireReward => {
            let desire = &rules.season.s4;
            let names = desire.cards.each_ref().map(|card| {
                card.as_ref()
                    .and_then(|card| card.name.as_ref())
                    .map(|name| name.as_str())
            });
            let names =
                if let Some(name) = desire.receipt.as_ref().and_then(|card| card.name.as_ref()) {
                    vec![Some(name.as_str())]
                } else {
                    names.to_vec()
                };
            Some(json!({"kind": "cardOffer", "names": names}))
        }
        PageId::TabooOffer => Some(json!({
            "kind": "cardOffer",
            "names": rules.cards.taboo_offer.each_ref().map(|name| name.as_ref()
                .and_then(|name| taboo_name(name.as_str()))),
        })),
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
                    "name": gear.name.as_ref().map(|name| equipment_name(name.as_str())),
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
            let name = card
                .taboo_title
                .as_ref()
                .and_then(|name| taboo_name(name.as_str()))
                .or_else(|| {
                    card.memory_title
                        .as_ref()
                        .map(|name| memory_name(name.as_str()))
                })
                .or_else(|| {
                    card.card_title
                        .as_ref()
                        .or(card.event_card_title.as_ref())
                        .or(card.desire_title.as_ref())
                        .map(|name| name.as_str().to_owned())
                });
            Some(json!({
                "kind": "cardRecipient",
                "name": name,
                "selected": card.selected.iter().position(|state| *state == Some(true)).map(|i| i + 1),
                "freeReady": card.free_ready,
                "paidReady": card.paid_ready,
            }))
        }
        PageId::CodexChoice | PageId::CodexReward | PageId::CodexSlot | PageId::SeasonList => {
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
                    "pt": card.pt,
                    "selected": card.highlighted,
                    "affixes": card.affixes.as_ref().map(affixes),
                })).collect::<Vec<_>>(),
                "affixes": codex.season_affixes.as_ref().map(affixes),
                "pt": codex.season_pt,
                "slotPt": codex.slot_pt,
                "slotAffixes": codex.slot_affixes.as_ref().map(affixes),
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
                "workshopTitle": power.workshop_title.as_ref().map(|title| memory_name(title.as_str())),
                "upgradeTitles": power.upgrade_titles.each_ref().map(|title| title.as_ref().map(|title| memory_name(title.as_str()))),
                "candidates": power.candidates.iter().map(|item| json!({
                    "title": item.title.as_ref().map(|title| memory_name(title.as_str())),
                    "effect": item.effect.as_ref().map(|effect| effect.as_str()),
                    "refreshRemaining": item.refresh_remaining,
                })).collect::<Vec<_>>(),
            }))
        }
        PageId::Notice if rules.power.mask.body_receipt_name.is_some() => Some(json!({
            "kind": "maskBodyNotice",
            "bodyRead": rules.power.mask.body_receipt_name.as_ref().map(|name| name.as_str()),
        })),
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
                "maskPart": if page == PageId::MaskOffer { "body" } else { "engraving" },
                "layout": (page == PageId::MaskOffer).then(|| format!("{:?}",mask.layout)),
                "name": mask.mark_name.as_ref().or(mask.body_name.as_ref()).map(|name| name.as_str()),
                "equippedBody": mask.equipped_body_name.as_ref().map(|name| name.as_str()),
                "otherVisibleCandidates": mask.two_card_bodies.as_ref().map(|cards| cards.each_ref().map(|(center, name)| json!({"center": center, "name": name.as_ref().map(|name|name.as_str())}))),
                "targetEnabled": if page == PageId::MaskOffer { config.power.mask_enabled } else { config.power.mask_mark_enabled },
                "targetActor": config.power.actor.map(|actor| format!("{actor:?}")),
                "targetNames": goal.map(|goal|goal.pending().iter().map(|name|name.as_str()).collect::<Vec<_>>()),
                "targetRemaining": goal.map(|goal|goal.remaining()),
                "selectedActor": mask.selected_actor.map(|actor| format!("{actor:?}")),
                "refreshAvailable": mask.refresh_available,
                "refreshRemaining": match mask.refresh_counter { Some(sugar_core::power_handlers::MaskCounter::Count(count)) => Some(count), _ => mask.engraving_refresh_remaining },
                "counter": mask.refresh_counter.map(|counter| format!("{counter:?}")),
            }))
        }
        PageId::BossChoice => {
            use sugar_core::season_s5::BossId;

            let boss = &rules.season.s5;
            Some(json!({
                "kind": "bossChoice",
                "confirmReady": boss.boss_ready,
                "selectedSlot": boss.boss_selected,
                "candidates": boss.bosses.map(|name| name.map(|name| match name {
                    BossId::JudgmentSeraph => "裁决之炽天使",
                    BossId::Valteloti => "瓦尔特洛缇",
                })),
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

#[cfg(test)]
mod display_tests {
    use super::*;
    use sugar_core::{
        EventQuotas, GoalActor, GoalConfig, GoalSection, route_shop::ShelfCategory,
        season_s4::DesireCard,
    };

    #[test]
    fn diagnostics_use_game_titles_for_gear_memory_and_special_cards() {
        let controls = serde_json::from_value(json!([{
            "kind": "下拉框", "name": "卡厄思需收集的饰品",
            "equipment": {"items": [{"id": "乱数球体", "name": "随机之球"}]}
        }]))
        .unwrap();
        let assets = Assets {
            entries: BTreeMap::from([("controls.json".into(), Asset::Controls(controls))]),
            json_fields: 0,
        };
        let gear_labels = equipment_labels(&assets);
        let config = RoundConfig::default();
        let goals = GoalLedger::new(GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            targets: Vec::new(),
            quotas: EventQuotas::default(),
        });
        let mut evidence = RoundObservation::default();
        evidence.shop_item_names[0] = Some("乱数球体".into());
        evidence.route.shop.items[0].category = Some(ShelfCategory::Gear);
        evidence.power.candidates[0].title = Some("王国".into());
        evidence.season.s4.cards[0] = Some(DesireCard {
            name: Some("斩断尘缘".into()),
            ..DesireCard::default()
        });
        evidence.cards.taboo_offer[0] = Some("card_ta_00001".into());
        let read = |page| {
            diagnostic_evidence(
                page,
                &evidence,
                &assets,
                &config,
                &goals,
                Some(&gear_labels),
            )
            .unwrap()
        };
        assert_eq!(read(PageId::Shop)["shelves"][0]["name"], "随机之球");
        assert_eq!(
            read(PageId::MemoryOffer)["candidates"][0]["title"],
            "记忆：王国"
        );
        assert_eq!(read(PageId::DesireReward)["names"][0], "斩断尘缘");
        assert_eq!(read(PageId::TabooOffer)["names"][0], "禁忌：铭刻恶意");
        assert_eq!(
            evidence.shop_item_names[0].as_ref().unwrap().as_str(),
            "乱数球体"
        );
    }
}
