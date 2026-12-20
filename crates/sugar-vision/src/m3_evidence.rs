//! M3-A evidence from the existing RGBA Reader. Business context stays with the caller.
use crate::{
    Config, Glyph, GridModels, OcrProbe, OcrProvider, OcrResult, Pixels, Recognition, Recognizer,
    Rect, RgbaFrame,
    item_ocr::{EquipmentReceiptReading, ItemReader},
    safety::gold_flash_read,
};
#[path = "event_ocr.rs"]
mod event_ocr;
#[path = "event_reward_text.rs"]
mod event_reward_text;
pub(crate) use event_ocr::EventOcrCatalog;
use event_ocr::EventTextFrame;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use sugar_assets::{Asset, Assets};
use sugar_core::{
    BoardFingerprint, GearSlot, GoalActor, GoalName, LogicalPoint, PageId,
    desire_shop::DesireShopEvidence,
    modal::ModalMeaning,
    notice::{NoticeKind, NoticePrompt},
    power_handlers::MarkFamily,
    reward_flow::{EquipmentReceiptText, TreasuryLayout, TreasuryWitness},
    round::{RoundConfig, RoundObservation},
    route_events::{
        EventEvidence, EventId, EventIdentity, EventOption, EventOptionId, EventRewards,
        EventStageId, EventTitle, FallbackPanel, RewardKind, SelectionProof,
    },
    route_handlers::{GearRouteProfile, GearRouteProfiles},
    route_map::FloorProgress,
    route_safety::GoldFlash,
    route_shop::{Match, RefreshPrice, ShelfCategory, ShelfMargin, ShopItem},
    rules_common::{
        CheckpointObservation, ExtraRewardView, ResultButton, ResultOutcome, StorySide,
    },
};

pub fn gear_route_profiles(assets: &Assets) -> GearRouteProfiles {
    let mut table = GearRouteProfiles::default();
    if let Some(Asset::Objects(objects)) = assets.entries.get("object_data.json") {
        table
            .aliases
            .extend(objects.aliases.iter().filter_map(|(label, name)| {
                Some((
                    GoalName::from(label.as_str()),
                    GoalName::from(name.as_str()?),
                ))
            }));
    }
    let progress = |value: &Value| match (value.as_f64()? * 10.0).round() as u8 {
        10 => Some(FloorProgress::First),
        19 => Some(FloorProgress::BeforeFirstBoss),
        20 => Some(FloorProgress::Second),
        30 => Some(FloorProgress::Third),
        39 => Some(FloorProgress::BeforeFinalBoss),
        40 => Some(FloorProgress::Finished),
        _ => None,
    };
    for (name, slot) in [
        ("weapon", GearSlot::Weapon),
        ("armor", GearSlot::Armor),
        ("accessory", GearSlot::Accessory),
    ] {
        if let Some(items) = assets
            .routes()
            .profiles
            .get(name)
            .and_then(Value::as_object)
        {
            for (name, item) in items {
                table.items.insert(
                    (slot, GoalName::from(name.as_str())),
                    GearRouteProfile {
                        start: progress(&item["start"]),
                        finish: progress(&item["finish"]),
                        battle: item["battle"].as_bool() == Some(true),
                        event: item["event"].as_bool() == Some(true),
                        legend: item["legend"].as_bool() == Some(true),
                        event_only: item["eventOnly"].as_bool() == Some(true),
                    },
                );
            }
        }
    }
    if let Some(Asset::Events(catalog)) = assets.entries.get("event_catalog.json") {
        for event in &catalog.events {
            if event["declarationFirstFloor"].as_bool() == Some(true)
                && let Some(map) = event["map"].as_str()
                && let Some(rewards) = event["id"]
                    .as_str()
                    .and_then(|stage| catalog.declaration_rewards.get(stage))
            {
                table
                    .opening_declarations
                    .entry(map.to_owned())
                    .or_default()
                    .extend(rewards.iter().map(|name| GoalName::from(name.as_str())));
            }
        }
    }
    table
}

/// Resolve a verified visual binding to catalog choices in actual screen order.
/// The binding key must come from recognition, never from matching human-readable titles alone.
pub fn bind_event_options(
    assets: &Assets,
    key: &str,
    stage: &EventStageId,
    observed: &mut EventEvidence,
) -> Option<()> {
    let Asset::Events(catalog) = assets.entries.get("event_catalog.json")? else {
        return None;
    };
    let bound = catalog.bindings.get(key)?;
    apply_event_binding(catalog, bound, stage, observed)
}

fn apply_event_binding(
    catalog: &sugar_assets::Events,
    bound: &Value,
    stage: &EventStageId,
    observed: &mut EventEvidence,
) -> Option<()> {
    let event = bound["event"].as_str()?;
    let entry = catalog
        .events
        .iter()
        .find(|row| row["id"].as_str() == Some(event))?;
    if entry["id"].as_str() != Some(stage.as_str())
        && !entry["stages"]
            .as_array()?
            .iter()
            .any(|item| item.as_str() == Some(stage.as_str()))
    {
        return None;
    }
    let order = bound["options"].as_array()?;
    if order.is_empty() || order.len() != observed.options.len() {
        return None;
    }
    let options = order
        .iter()
        .zip(&observed.options)
        .map(|(id, panel)| {
            let id = id.as_str()?;
            let row = entry["options"]
                .as_array()?
                .iter()
                .find(|option| option["id"].as_str() == Some(id))?;
            let mut option = panel.clone();
            option.key = EventOptionId::from(id);
            option.label = row["text"].as_str().map(str::to_owned);
            option.risk = row["eventRisk"]
                .as_u64()
                .and_then(|v| u8::try_from(v).ok())
                .unwrap_or(0);
            option.direct = rewards(
                catalog,
                row,
                "directRewardTypes",
                "directEquipmentNames",
                "directCredits",
            );
            option.conditional_equipment = row["conditionalEquipmentNames"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|name| GoalName::from(event_equipment_id(catalog, name)))
                .collect();
            option.downstream = rewards(
                catalog,
                &row["downstream"],
                "rewardTypes",
                "equipmentNames",
                "credits",
            );
            option.removes_now = option.direct.remove > 0;
            if let Some(stages) = catalog
                .next_stages
                .get(stage.as_str())
                .and_then(|choices| choices[id].as_array())
            {
                option.next_stages = stages
                    .iter()
                    .filter_map(Value::as_str)
                    .map(EventStageId::from)
                    .collect();
            }
            Some(option)
        })
        .collect::<Option<Vec<_>>>()?;
    observed.event_id = Some(EventId::from(event));
    observed.name = entry["name"].as_str().map(str::to_owned);
    observed.stage = Some(stage.clone());
    observed.identity = EventIdentity::Verified;
    let mut board = Sha256::new();
    board.update(stage.as_str());
    for option in &options {
        board.update(b"|");
        board.update(option.key.as_str());
    }
    observed.board = Some(fingerprint(board.finalize().into()));
    observed.options = options;
    Some(())
}
fn event_equipment_id<'a>(catalog: &'a sugar_assets::Events, name: &'a str) -> &'a str {
    if catalog.equipment_labels.contains_key(name) {
        return name;
    }
    let mut matches = catalog
        .equipment_labels
        .iter()
        .filter(|(_, label)| label.as_str() == Some(name))
        .map(|(id, _)| id.as_str());
    match (matches.next(), matches.next()) {
        (Some(id), None) => id,
        _ => name,
    }
}

fn declaration_equipment<'a>(
    catalog: &'a sugar_assets::Events,
    event: &EventEvidence,
) -> Option<&'a [String]> {
    let rewards = |stage: &EventStageId| {
        catalog
            .declaration_rewards
            .get(stage.as_str())
            .map(Vec::as_slice)
    };
    if event.identity == EventIdentity::Verified {
        return rewards(event.stage.as_ref()?);
    }
    if event.identity == EventIdentity::Ambiguous
        && event.text_review.as_ref().and_then(|review| review.issue)
            == Some(sugar_core::route_events::EventReviewIssue::AmbiguousOrder)
        && let [first, second, rest @ ..] = event.catalog_candidates.as_slice()
    {
        let shared = rewards(&first.stage)?;
        // Require agreement across stages, including stages without a reward.
        if rewards(&second.stage) == Some(shared)
            && rest.iter().all(|row| rewards(&row.stage) == Some(shared))
        {
            return Some(shared);
        }
    }
    None
}

fn rewards(
    catalog: &sugar_assets::Events,
    value: &Value,
    kinds: &str,
    gear: &str,
    credits: &str,
) -> EventRewards {
    let kinds = value[kinds]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|v| {
            Some(match v {
                "copy" => RewardKind::Copy,
                "remove" => RewardKind::Remove,
                "credits" => RewardKind::Credits,
                "flash" => RewardKind::Flash,
                "reflash" => RewardKind::Reflash,
                "equipment" => RewardKind::Equipment,
                "equipmentEngraving" => RewardKind::Engraving,
                "leave" => RewardKind::Leave,
                _ => return None,
            })
        })
        .collect::<Vec<_>>();
    EventRewards {
        remove: if kinds.contains(&RewardKind::Remove) {
            value["removeCount"]
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .unwrap_or(0)
        } else {
            0
        },
        copy: if kinds.contains(&RewardKind::Copy) {
            value["copyCount"]
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .unwrap_or(0)
        } else {
            0
        },
        credits: value[credits]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0),
        equipment: value[gear]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|name| GoalName::from(event_equipment_id(catalog, name)))
            .collect(),
        kinds,
    }
}

/// Configuration and tracked player state used to interpret a single round frame.
pub struct RoundVisionContext<'a> {
    pub config: &'a RoundConfig,
    pub goals: &'a sugar_core::GoalLedger,
    pub generation: u64,
    pub ocr: Option<&'a dyn crate::OcrProvider>,
    pub skip_confirmation_ocr: bool,
    pub expects_free_equipment: bool,
}

impl Recognizer<'_> {
    /// Verify a previously selected safety-area gold flash at the same logical point.
    pub fn focused_safety_gold(
        &self,
        image: &RgbaFrame,
        result: &Recognition,
        point: LogicalPoint,
    ) -> GoldFlash {
        if result.frame.page_id != PageId::Safety.raw()
            || !result.frame.known
            || result.frame.incomplete
        {
            return GoldFlash::Unread;
        }
        gold_state(
            self.rule_pixels(image, result),
            &json!(self.rule_assets().private().safety_gold_flash),
            Some(point),
        )
    }

    /// Apply the pinned rule assets to the supplied runtime settings.
    pub fn configure_round(&self, settings: &mut RoundConfig) {
        settings.cards.destiny_scoring =
            crate::reward_card_evidence::destiny_scoring(self.rule_assets());
        settings.routes.gear_profiles = gear_route_profiles(self.rule_assets());
        settings.codex.maps = crate::codex_evidence::codex_maps(self.rule_assets());
        settings
            .equipment
            .aliases
            .clone_from(&settings.routes.gear_profiles.aliases);
    }

    /// Build typed rule evidence while keeping the frozen page-recognition output unchanged.
    pub fn round_observation(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        context: RoundVisionContext<'_>,
    ) -> RoundObservation {
        let engraving = context.goals.item(sugar_core::GoalKind::Engraving);
        let items = self.item_reader(context.ocr, config);
        let mut out = self.reward_evidence(
            image,
            config,
            result,
            context.generation,
            (
                context.goals.actor(),
                engraving.map_or(&[], |item| item.accepted()),
                context.goals.mask().is_some() && !context.config.power.collect_masks,
            ),
            (Some(&context), items),
        );
        let page = PageId::from_raw(result.frame.page_id);
        let modal_page = match page {
            Some(PageId::Confirmation) => true,
            Some(PageId::NetworkDialog) => result.frame.subtype != Some(3),
            _ => false,
        };
        let pixels = self.rule_pixels(image, result);
        if matches!(page, Some(PageId::Notice | PageId::ItemReceipt))
            && !out.season.s4.foreground_verified
            && result.frame.known
            && !result.frame.incomplete
            && out.recipient.readback.notice_name.is_none()
            && let Some(items) = items
            && (context.expects_free_equipment && engraving.is_some()
                || !context
                    .goals
                    .progress_known(sugar_core::GoalKind::Engraving)
                || sugar_core::GearSlot::ALL.into_iter().any(|slot| {
                    context
                        .goals
                        .item(sugar_core::GoalKind::Gear(slot))
                        .is_some()
                }))
        {
            let readback = &mut out.recipient.readback;
            match items.equipment_receipt(pixels) {
                Some(EquipmentReceiptReading::Named(gear)) => {
                    readback.purchase_gear = Some((gear.slot, gear.name));
                }
                Some(EquipmentReceiptReading::UnreadAward) => {
                    readback.equipment_receipt_text = Some(EquipmentReceiptText::UnreadAward);
                }
                Some(EquipmentReceiptReading::Unmatched) => {
                    readback.equipment_receipt_text = Some(EquipmentReceiptText::Unmatched);
                }
                None => {}
            }
        }
        if page == Some(PageId::Battle)
            && context.config.combat.needs_probes()
            && result.frame.known
            && !result.frame.incomplete
            && out.common.battle.enemy_info == Some(false)
        {
            out.common.battle.combat =
                crate::battle_evidence::read(pixels, out.common.battle.card_choice);
            if out.common.battle.combat.end_turn.is_some() {
                out.common.battle.ego = crate::ego_evidence::read(pixels);
                let combat = context.config.combat;
                let tactical = combat.priority == sugar_core::combat::Priority::Tactical
                    && matches!(
                        combat.strategy,
                        sugar_core::combat::Strategy::Yuki | sugar_core::combat::Strategy::Suggest
                    );
                let view = &mut out.common.battle.combat;
                if tactical && let Some(ocr) = context.ocr {
                    crate::battle_evidence::team::annotate_numbers(
                        pixels,
                        &mut view.team_vitals,
                        ocr,
                    );
                }
                if tactical || (combat.is_sortie() && self.combat_guide.has_owners()) {
                    out.battle_hand =
                        self.combat_guide
                            .annotate(pixels, view, context.ocr, tactical);
                }
            }
        }
        if context.config.combat.is_sortie() {
            out.sortie = crate::sortie_evidence::read(
                pixels,
                page.unwrap_or(PageId::Unknown),
                context.ocr,
                context.config.combat.sortie(),
            );
        }
        // The hint applies only to an ordinary shell. Recharge is identified
        // independently in read_live before this generic popup OCR.
        let skip_confirmation_ocr = context.skip_confirmation_ocr
            && result.frame.known
            && !result.frame.incomplete
            && match page {
                Some(PageId::Confirmation) => true,
                Some(PageId::NetworkDialog) => matches!(result.frame.subtype, Some(0..=2)),
                _ => false,
            }
            && result.crystal_spend.is_none()
            && out.dice.stage.is_none()
            && !out.common.extra_reward.dialog
            && !out.common.extra_reward.unavailable
            && !crate::dice_evidence::recharge_dialog_visible(pixels);
        let unread_dialog = page == Some(PageId::Unknown)
            && (standard_confirmation_footer(pixels) || credit_refine_footer(pixels));
        let dialog_lines = if (modal_page || unread_dialog)
            && !skip_confirmation_ocr
            && result.frame.markers.get("networkRetry") != Some(&Value::Bool(true))
            && out.dice.stage != Some(sugar_core::dice::DiceStage::InsufficientHourglass)
            && let Some(provider) = context.ocr.filter(|provider| provider.available())
        {
            crate::crystal_evidence::read(pixels, provider)
        } else {
            None
        };
        let text = crate::crystal_evidence::classify(dialog_lines.as_deref().unwrap_or_default());
        let god_no_storage = text.crystal.is_none()
            && dialog_lines
                .as_deref()
                .is_some_and(crate::codex_evidence::god_modal_from_dialog);
        out.dialog_ocr_lines = dialog_lines
            .iter()
            .flatten()
            .take(20)
            .map(|line| line.text.clone())
            .collect();
        out.crystal_spend = result.crystal_spend.or(text.crystal);
        out.common.extra_reward.existing_card_text = text.crystal.is_none()
            && !text.mentions_premium_currency
            && out.dialog_ocr_lines.iter().any(|line| {
                let line: String = line.chars().filter(|ch| !ch.is_whitespace()).collect();
                line.contains("验证卡")
                    && ["消耗", "使用"].iter().any(|word| line.contains(word))
                    && !line.contains("不使用")
                    && !["不足", "购买", "兑换"]
                        .iter()
                        .any(|word| line.contains(word))
            });
        out.common.modal.safe_cancel = text.cancel;
        out.common.modal.ocr_confirm = text.confirm;
        out.common.modal.ocr_meaning = if god_no_storage {
            Some(ModalMeaning::CodexGod)
        } else {
            text.meaning
        };
        out.common.modal.ocr_body_fingerprint = text.body_fingerprint;
        if modal_page {
            // Only the text strip shared by both layouts, above the checkbox.
            // The surrounding scene keeps animating even on a static prompt.
            let body = Rect {
                y: 250,
                h: 120,
                ..crate::crystal_evidence::DIALOG
            };
            out.common.modal.body_glyph =
                crate::glyph::fingerprint(pixels, body, |[r, g, b]| r.max(g).max(b) >= 175);
        }
        if result.frame.page_id == PageId::Shop.raw()
            && out.route.shop.refresh_price == Some(RefreshPrice::Free)
            && let Some(provider) =
                crate::entry_ocr::for_site(context.ocr, crate::OcrSite::ShopFreeRefreshCount)
        {
            out.route.shop.free_remaining =
                shop_free_remaining(self.rule_pixels(image, result), provider);
        }
        out.codex = self.codex_evidence_with_confirmation(
            image,
            config,
            result,
            &context.config.codex,
            context.ocr,
            |_| god_no_storage,
        );
        if result.frame.known && !result.frame.incomplete {
            out.route.safety.meditation_allowed = context.config.routes.safety.prefer_meditation
                && !context.config.routes.safety.collecting;
            out.route.safety.meditation_dialog_verified = result.frame.page_id
                == PageId::NetworkDialog.raw()
                && result.frame.subtype == Some(0)
                && out.codex.modal.is_none()
                && result.frame.markers.get("networkRetry") != Some(&Value::Bool(true));
        }
        if result.frame.known
            && !result.frame.incomplete
            && let Some(page) = PageId::from_raw(result.frame.page_id)
            && result.frame.markers.get("networkRetry") != Some(&Value::Bool(true))
        {
            let pixels = self.rule_pixels(image, result);
            if page == PageId::Safety && out.route.safety.meditation_allowed {
                out.route.safety.meditation_allowed = !service_price_red(pixels, 1040, 436, 64);
            }
            if page == PageId::SeasonList
                && let Some(provider) =
                    crate::entry_ocr::for_site(context.ocr, crate::OcrSite::Difficulty)
                && let rows = crate::entry_evidence::ocr_difficulty_rows(pixels, provider)
                && rows.iter().flatten().any(|row| !row.is_empty())
            {
                out.entry.season_rows = rows;
            }
            crate::ocr_bridge::supplement(pixels, &context, page, result.frame.subtype, &mut out);
            let credits = match page {
                PageId::Shop => Some(&mut out.route.shop.credits),
                PageId::Safety
                    if out.route.safety.meditation_allowed
                        && !out.route.safety.meditation_disabled
                        && context.config.routes.safety.meditation_minimum > 0 =>
                {
                    Some(&mut out.route.safety.meditation_credits)
                }
                _ => None,
            };
            if let Some(credits) = credits
                && credits.is_none()
                && let Some(provider) = context.ocr.filter(|provider| provider.available())
                && let Some(OcrResult::Number(balance)) =
                    OcrProbe::ShopCredits(shop_credit_rect(pixels)).read(pixels, provider)
            {
                *credits = Some(balance);
            }
        }
        if result.frame.known && !result.frame.incomplete && !out.season.s4.foreground_verified {
            let catalog = &context.config.neutral;
            let pixels = self.rule_pixels(image, result);
            let ocr = context.ocr.filter(|provider| provider.available());
            if result.frame.page_id == PageId::CardOffer.raw()
                && context.config.routes.event.opening_policy
                    == sugar_core::route_events::OpeningPolicy::NeutralCard
                && !catalog.pool_titles.is_empty()
                && let Some(provider) = ocr
            {
                out.cards.opening_other_titles = crate::reward_card_evidence::opening_other_titles(
                    pixels,
                    catalog,
                    &out.cards.offered,
                    provider,
                );
            } else if result.frame.page_id == PageId::CardRecipient.raw()
                && result.frame.subtype != Some(2)
                && !catalog.event_cards.is_empty()
            {
                if items.is_some() {
                    out.recipient.event_card_title = out
                        .recipient
                        .card_title
                        .as_ref()
                        .filter(|name| catalog.event_cards.contains_key(name.as_str()))
                        .cloned();
                } else if out.recipient.card_title.is_none() {
                    out.recipient.event_card_title =
                        crate::reward_card_evidence::event_card_recipient(pixels, catalog, ocr);
                }
            }
        }
        out
    }

    /// Pixel-backed evidence for M3-A. A caller may add rule-specific identity, authorization and receipts.
    pub fn round_evidence(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        generation: u64,
    ) -> RoundObservation {
        self.round_reward_evidence(image, config, result, generation, GoalActor::Top, &[])
    }

    pub fn round_reward_evidence(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        generation: u64,
        actor: GoalActor,
        engraving_targets: &[GoalName],
    ) -> RoundObservation {
        self.reward_evidence(
            image,
            config,
            result,
            generation,
            (actor, engraving_targets, false),
            (None, None),
        )
    }

    fn reward_evidence(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        generation: u64,
        (actor, engraving_targets, mask_claimed): (GoalActor, &[GoalName], bool),
        (context, items): (Option<&RoundVisionContext<'_>>, Option<ItemReader<'_>>),
    ) -> RoundObservation {
        let mut out =
            self.base_evidence(image, config, result, generation, actor, (context, items));
        let observation = &result.frame;
        let page = PageId::from_raw(observation.page_id);
        if context.is_some() || page == Some(PageId::DesireReward) {
            out.season = self.season_evidence_with_items(image, result, config, &out.route, items);
            if out.season.s5.workshop_event
                && let Some(review) = &mut out.route.event.text_review
            {
                event_ocr::accept_workshop_review(review);
            }
        }
        // An S4 panel can first look like a notice or a card recipient. Once
        // identified, its title and buttons belong to the same panel in both flows.
        if out.season.s4.foreground_verified || page == Some(PageId::DesireReward) {
            if let Some(shop) = DesireShopEvidence::from_season(&out.season.s4) {
                out.desire_shop = shop;
                out.recipient.readback.desire_stage_verified = true;
            }
            return out;
        }
        if !observation.known || observation.incomplete {
            return out;
        }
        let pixels = self.rule_pixels(image, result);
        let card_ocr = context.and_then(|view| {
            view.ocr.filter(|_| {
                observation.page_id == PageId::OpeningDestiny.raw()
                    || (items.is_some() && observation.page_id == PageId::TabooOffer.raw())
                    || view.config.cards.taboo.is_some()
                    || view.config.recipient.taboo.is_some()
            })
        });
        out.cards = self.card_reward_with_items(image, config, result, card_ocr, items);
        (out.equipment, out.recipient) = self.equipment_reward_with_items(
            image,
            config,
            result,
            actor,
            engraving_targets,
            items,
        );
        if observation.page_id == PageId::CardRecipient.raw()
            && let Some(ocr) = card_ocr
        {
            out.recipient.taboo_title = crate::reward_card_evidence::taboo_title(
                pixels,
                ocr,
                Rect {
                    x: 205,
                    y: 178,
                    w: 213,
                    h: 33,
                },
                false,
            );
        }
        // Unrelated receipts do not need the S3 mask title or effect.
        let skip_power = match page {
            Some(PageId::MaskOffer) => mask_claimed,
            Some(PageId::Notice) => config.season != Some(3),
            _ => false,
        };
        if !skip_power && let Some(detector) = self.power_detector() {
            out.power = detector.read_with_items(self, image, result, config, Some(actor), items);
            if config.season == Some(5)
                && items.is_none()
                && observation.page_id == PageId::CardRecipient.raw()
                && out.recipient.memory_title.is_none()
            {
                out.recipient.memory_title =
                    detector.read_memory_title(pixels, config.locale.as_deref().unwrap_or("zh-CN"));
            }
        }
        out
    }

    fn base_evidence(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        generation: u64,
        actor: GoalActor,
        (context, items): (Option<&RoundVisionContext<'_>>, Option<ItemReader<'_>>),
    ) -> RoundObservation {
        let mut out = RoundObservation::default();
        let observation = &result.frame;
        let pixels = self.rule_pixels(image, result);
        let mut eval = self.rule_eval(pixels, config);
        if let Some(page) = PageId::from_raw(observation.page_id)
            && matches!(
                page,
                PageId::Confirmation
                    | PageId::NetworkDialog
                    | PageId::Dice
                    | PageId::Story
                    | PageId::Unknown
                    | PageId::Notice
            )
            && let Some(dice) = self.dice_detector()
        {
            out.dice = dice.read(
                pixels,
                page,
                true,
                observation
                    .markers
                    .get("networkRetry")
                    .and_then(Value::as_bool)
                    == Some(true),
            );
            out.dice.linked_dice = false;
        }
        if !observation.incomplete
            && matches!(
                PageId::from_raw(observation.page_id),
                Some(PageId::Unknown | PageId::Event)
            )
        {
            let (mut witness, mut foreground) =
                treasury_readback(self.rule_assets(), pixels, &mut eval);
            let mut rotation = pixels.rotation;
            if !foreground && observation.page_id == PageId::Unknown.raw() {
                let reverse = self.opposite_pixels(image, result);
                let mut eval = self.rule_eval(reverse, config);
                let (other, found) = treasury_readback(self.rule_assets(), reverse, &mut eval);
                if found {
                    witness = other;
                    foreground = found;
                    rotation = reverse.rotation;
                }
            }
            out.route.event.treasury = witness;
            out.route.treasury_foreground = foreground;
            if foreground {
                out.route.treasury_rotation = Some(if rotation == crate::Rotation::Normal {
                    sugar_core::Rotation::Normal
                } else {
                    sugar_core::Rotation::Reversed
                });
                out.route.event.fixed = Some(1);
            }
        }
        if !observation.known || observation.incomplete {
            return out;
        }
        out.entry = self.entry_evidence(image, config, result);
        if observation.page_id == PageId::Formation.raw()
            && context.is_some_and(|ctx| ctx.config.entry.auto_character.is_some())
        {
            out.entry.jobs = crate::formation::jobs(pixels);
        }
        let read = |rect, ratio| {
            fixed_number(
                pixels,
                rect,
                &self.rule_assets().entry().workshop_digits,
                ratio,
            )
        };
        let markers = &observation.markers;
        let flag = |key: &str| markers.get(key).and_then(Value::as_bool).unwrap_or(false);
        let common = &mut out.common;
        common.escape_menu_visible =
            observation.known && !observation.incomplete && escape_menu_visible(pixels);
        common.story_board = markers
            .get("storyContinue")
            .and_then(Value::as_str)
            .map(|text| BoardFingerprint(u64::from(crate::crc32(text.bytes()))));
        common.story_continue = common.story_board.is_some();
        common.result = match markers.get("resultOutcome").and_then(Value::as_str) {
            Some("normal") => ResultOutcome::Normal,
            Some("failure") => ResultOutcome::Failure,
            // During the transition the title and 最佳 badge can fade separately.
            // Recheck the same full pattern only on an identified result page.
            None if observation.page_id == PageId::ExplorationResult.raw()
                && self.rule_mask(pixels, "resultNormalBestLive", 200, false) =>
            {
                ResultOutcome::Normal
            }
            _ => ResultOutcome::Unread,
        };
        if observation.page_id == PageId::ExplorationResult.raw() {
            common.result_button = Some(result_button(pixels));
        } else if observation.page_id == PageId::Settlement.raw() {
            common.settlement_row = settlement_row(pixels);
        }
        let notice_type = markers
            .get("noticeType")
            .and_then(|parts| parts[1].as_str());
        common.notice.kind = match (result.proof.as_deref(), notice_type) {
            (Some("interrupt-tap"), _) => NoticeKind::Prompt(NoticePrompt::GameInterrupt),
            (Some("card-flash-result"), _) => NoticeKind::Prompt(NoticePrompt::CardFlashResult),
            (_, Some("exploration-unlock-notice")) => {
                NoticeKind::Prompt(NoticePrompt::ExplorationRecordUnlocked)
            }
            (_, Some("difficulty-unlock-notice")) => {
                NoticeKind::Prompt(NoticePrompt::DifficultyUnlocked)
            }
            _ => NoticeKind::Prompt(NoticePrompt::Other),
        };
        common.extra_reward.dialog = flag("extraReward");
        common.extra_reward.unavailable = flag("extraRewardUnavailable");
        common.extra_reward.ready = common.extra_reward.dialog
            && !common.extra_reward.unavailable
            && [(700, 490), (900, 490), (700, 532), (900, 532)]
                .into_iter()
                .all(|(x, y)| {
                    pixels
                        .absolute(x, y)
                        .is_some_and(|[r, g, b]| r > 190 && (75..=190).contains(&g) && b < 100)
                })
            && self.rule_mask(pixels, "extraRewardDialogLive", 220, true);
        let marker = |name, cut, strict| self.rule_mask(pixels, name, cut, strict);
        let page = PageId::from_raw(observation.page_id);
        let centers: &[(i32, i32)] = match (page, observation.subtype.unwrap_or_default()) {
            (Some(PageId::Confirmation), _) => &[(540, 383)],
            (Some(PageId::NetworkDialog), 0) => &[(540, 405)],
            (Some(PageId::NetworkDialog), 1) => &[(570, 420), (540, 420)],
            (Some(PageId::NetworkDialog), 2) => &[(540, 443), (570, 443)],
            _ => &[],
        };
        for &(x, y) in centers {
            let old_probe = eval.probe("判据_弹出窗口不再显示", &[719 - y, x]);
            if let Some(checked) =
                modal_checkbox(pixels, x, y).or_else(|| (old_probe == Some(0)).then_some(false))
            {
                common.modal.hide_checked = Some(checked);
                common.modal.hide_checkbox = Some(LogicalPoint::new(x as u16, y as u16));
                break;
            }
        }
        if matches!(page, Some(PageId::Settlement | PageId::CheckpointNotice)) {
            common.extra_reward.view = if marker("extraRewardClaimedLive", 220, true) {
                ExtraRewardView::Claimed
            } else if marker("extraRewardOfferLive", 220, true) {
                ExtraRewardView::Offer
            } else {
                ExtraRewardView::Unread
            };
            common.extra_reward.count = read(
                Rect {
                    x: 1098,
                    y: 22,
                    w: 52,
                    h: 32,
                },
                true,
            )
            .and_then(|n| u16::try_from(n).ok());
        }
        match page {
            Some(PageId::StorageList) => {
                common.storage.cultivation_slot = match actor {
                    GoalActor::Top => 0,
                    GoalActor::Middle => 1,
                    GoalActor::Bottom => 2,
                };
                if let Some(Asset::Reference(reference)) =
                    self.rule_assets().entries.get("reference.json")
                    && let Some(rows) = reference
                        .data
                        .get("存储数据项判XY")
                        .and_then(Value::as_array)
                {
                    for (index, row) in rows.iter().take(common.storage.removable.len()).enumerate()
                    {
                        let Ok(point) = serde_json::from_value::<[i32; 2]>(row.clone()) else {
                            continue;
                        };
                        let delete = storage_delete_point(point);
                        common.storage.delete_points[index] = delete;
                        if delete.is_some_and(|p| storage_collapse_visible(pixels, p)) {
                            common.storage.removable[index] = Some(false);
                            if index == usize::from(common.storage.cultivation_slot) {
                                common.storage.cultivation_collapsed = true;
                            }
                            continue;
                        }
                        common.storage.removable[index] =
                            match eval.probe("判据_存储数据可删除", &point) {
                                Some(1) => delete
                                    .filter(|&p| storage_bin_visible(pixels, p))
                                    .map(|_| true),
                                Some(0) => Some(false),
                                _ => None,
                            };
                    }
                }
            }
            Some(PageId::Story) if observation.subtype.unwrap_or_default() != 0 => {
                common.story_side = match eval.probe("判据_剧情新分支", &[]) {
                    Some(0) => Some(StorySide::Left),
                    Some(1) => Some(StorySide::Right),
                    _ => None,
                };
            }
            Some(PageId::Route) => {
                out.route.map = self.route_evidence(image, config, result, generation)
            }
            Some(PageId::Battle) => {
                common.battle.card_choice = flag("battleCardChoice");
                common.battle.enemy_info = Some(marker("enemyInfoWeakspotLive", 145, false));
                common.battle.declaration_sample = eval
                    .probe("判据_战斗需宣战", &[])
                    .map(|value| value == 1 && declaration_caption(pixels));
            }
            Some(PageId::Waypoint50) => {
                common.clinic.patient_present = eval
                    .probe("判据_治疗室角色存在", &[424, 367])
                    .map(|v| v == 1);
                common.clinic.patient_focused = eval
                    .probe("判据_治疗室角色聚焦", &[424, 367])
                    .map(|v| v == 1);
                common.clinic.consultation_available =
                    eval.probe("判据_治疗室可咨询", &[]).map(|v| v == 1);
            }
            Some(PageId::CheckpointNotice) => {
                common.final_checkpoint_exit = final_checkpoint_exit(pixels);
                common.checkpoint = match self.rule_checkpoint(pixels, &mut eval) {
                    Some(value) if (1..=5).contains(&value) => {
                        CheckpointObservation::Reached(value as u8)
                    }
                    Some(_) => CheckpointObservation::Unrecognized,
                    None => CheckpointObservation::Unread,
                };
            }
            Some(PageId::ItemReceipt) => {
                common.extra_reward.receipt = marker("extraRewardReceiptLive", 220, true)
            }
            Some(PageId::Confirmation) if common.extra_reward.dialog => {
                common.extra_reward.count = read(
                    Rect {
                        x: 1200,
                        y: 185,
                        w: 53,
                        h: 34,
                    },
                    true,
                )
                .and_then(|n| u16::try_from(n).ok());
            }
            Some(PageId::Shop) => {
                let shelf = &mut out.route.shop;
                shelf.removal_unavailable = service_price_red(pixels, 914, 218, 46);
                for (index, [x, y]) in [[160, 231], [140, 481], [128, 731], [140, 981], [160, 1231]]
                    .into_iter()
                    .enumerate()
                {
                    let category = "判据_德朗商品类目";
                    shelf.items[index].category = eval.probe(category, &[x, y]).map(|v| match v {
                        // 竖屏坐标 x 减一只下移商品下沿的五个判定点。
                        0 if eval.probe(category, &[x - 1, y]) == Some(1) => ShelfCategory::Gear,
                        0 => ShelfCategory::Card,
                        1 => ShelfCategory::Gear,
                        _ => ShelfCategory::Other,
                    });
                    shelf.items[index].margin =
                        eval.probe("判据_德朗商品余裕", &[x, y]).map(|v| match v {
                            1 => ShelfMargin::Available,
                            2 => ShelfMargin::Unaffordable,
                            _ => ShelfMargin::Unavailable,
                        });
                }
                if config.season == Some(3)
                    && let Some(Asset::Reference(reference)) =
                        self.rule_assets().entries.get("reference.json")
                    && let Some(rune_areas) =
                        reference.data.get("德朗刻符渲区").and_then(Value::as_array)
                {
                    for (item, area) in shelf.items.iter_mut().zip(rune_areas) {
                        if item.category == Some(ShelfCategory::Gear)
                            && item.margin == Some(ShelfMargin::Available)
                            && let Ok([[top, bottom], [left, right]]) =
                                serde_json::from_value::<[[i32; 2]; 2]>(area.clone())
                        {
                            let (hint, family) = shop_engraving(
                                pixels,
                                self.rule_models(),
                                [top, bottom, left, right],
                                config.locale.as_deref(),
                            );
                            item.engraving = Some(hint);
                            item.engraving_family = family;
                        }
                    }
                }
                if let Some(items) = items {
                    let centers = [145, 395, 645, 895, 1145];
                    let heights = [464, 484, 496, 484, 464];
                    out.shop_item_names = std::array::from_fn(|index| {
                        let area = Rect {
                            x: centers[index] - 91,
                            y: heights[index],
                            w: 182,
                            h: 31,
                        };
                        let item = shelf.items[index];
                        match item.category? {
                            ShelfCategory::Card => items.shop_card(pixels, area),
                            ShelfCategory::Gear => items.shop_gear(pixels, area),
                            ShelfCategory::Other => None,
                        }
                    });
                    if observation.known && !observation.incomplete && !flag("networkRetry") {
                        shelf.stock = shop_stock(&shelf.items, &out.shop_item_names);
                    }
                }
                if observation.known && !observation.incomplete && !flag("networkRetry") {
                    shelf.shelf_art = shop_shelf_art(pixels, &shelf.items);
                }
                shelf.refresh_available = pixels
                    .crop(Rect {
                        x: 220,
                        y: 662,
                        w: 30,
                        h: 19,
                    })
                    .map(|area| {
                        (0..19)
                            .flat_map(|y| (0..30).map(move |x| (x, y)))
                            .filter(|&(x, y)| bright(area.rgb(x, y), 212))
                            .count()
                            >= 20
                    });
                shelf.refresh_price = eval.probe("判据_德朗刷新余裕", &[]).map(|n| {
                    if n == 2 {
                        RefreshPrice::Free
                    } else {
                        RefreshPrice::Paid
                    }
                });
                shelf.credits = read(shop_credit_rect(pixels), false);
            }
            Some(PageId::Safety) => {
                let private = self.rule_assets().private();
                // 白色跳过的安全区可由普通规则认页，不一定带有专用禁用标记。
                out.route.safety.meditation_disabled = flag("safetyMeditationDisabled")
                    || crate::recognizer::meditation_disabled(pixels, 15);
                out.route.safety.hp_at_or_below_half =
                    eval.numeric_probe("判据_HP", &[]).map(|p| p <= 0.5);
                out.route.safety.rest_unavailable =
                    rest_unavailable(pixels, &private.safety_rest_unavailable);
                // The shop sign can stay lit after meditation. Both proofs require
                // the orange exit, unlike an unused safety area with a white skip.
                let after_meditation = flag("safetyMeditationDisabled")
                    || (result.proof.as_deref() == Some("safety-shop-title")
                        && out.route.safety.meditation_disabled);
                let needs_unlock =
                    after_meditation || out.route.safety.rest_unavailable == Some(true);
                out.route.safety.exit_ready = (flag("safetyExitReady") || after_meditation)
                    && (!needs_unlock || safety_controls_ready(pixels));
                out.route.safety.shop_present = self.rule_safety_shop(pixels);
                out.route.safety.meditation_credits = read(shop_credit_rect(pixels), false);
                out.route.safety.gold = gold_state(pixels, &json!(private.safety_gold_flash), None);
            }
            Some(PageId::Event) => {
                let event = &mut out.route.event;
                event.tunnel_record_ready = flag("tunnelRecordReady");
                event.can_declare_battle = event_declaration(&mut eval);
                event.messenger =
                    eval.text_probe("判据_未知区事件").as_deref() == Some("基尔肯的传令兵");
                if let Some(layout @ 1..=3) = observation.subtype {
                    let ids: &[i32] = match layout {
                        1 => &[55],
                        2 => &[54, 56],
                        _ => &[54, 55, 56],
                    };
                    event.options = ids
                        .iter()
                        .map(|id| EventOption {
                            available: eval
                                .probe("判据_未知区可选项", &[i32::from(layout), *id])
                                .map(|v| v == 1),
                            ..Default::default()
                        })
                        .collect();
                }
                if let Some(layout @ 1..=3) = observation.subtype {
                    let ocr = context.and_then(|view| {
                        let provider = view.ocr?;
                        (!out.route.treasury_foreground
                            && view.config.routes.event.enabled
                            && provider.supports(crate::OcrSite::EventChoiceText))
                        .then_some((provider, view))
                    });
                    self.fill_event_panels(pixels, config, layout, event, ocr);
                    if layout == 3 && event.messenger {
                        let patterns = &self.rule_assets().private().removal_patterns["opening"];
                        let masks = patterns
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(event_mask)
                            .collect::<Vec<_>>();
                        for (offset, option) in [-669, -334, 0].into_iter().zip(&mut event.options)
                        {
                            if pixels
                                .crop(Rect {
                                    x: 835 + offset,
                                    y: 565,
                                    w: 89,
                                    h: 25,
                                })
                                .is_some()
                                && masks.iter().any(|mask| {
                                    !mask.is_empty() && pixels.mask(mask, 220, offset, 0, false)
                                })
                            {
                                option.opening_remove_two = true;
                            }
                        }
                    }
                }
                if let Some(Asset::Events(catalog)) =
                    self.rule_assets().entries.get("event_catalog.json")
                {
                    if event.identity != EventIdentity::Verified
                        && event.title == EventTitle::Unread
                        && collapsed(pixels, &catalog.title_calibration)
                    {
                        event.title = EventTitle::Collapsed;
                    }
                    if let Some(gear) = declaration_equipment(catalog, event) {
                        event.declaration_equipment = gear
                            .iter()
                            .map(|name| event_equipment_id(catalog, name).into())
                            .collect();
                    }
                }
            }
            _ => {}
        }
        out
    }
}

fn event_declaration(eval: &mut crate::program::Eval<'_>) -> Option<bool> {
    const PROBE: &str = "判据_未知区可宣战";
    match eval.probe(PROBE, &[])? {
        1 => Some(true),
        _ => {
            // Keep the original color groups intact when the button shifts left.
            let original = eval.pixels;
            eval.pixels = original.aligned([-2, 0]);
            let available = eval.probe(PROBE, &[]) == Some(1);
            eval.pixels = original;
            Some(available)
        }
    }
}

// Attack cards can put the same crossed swords under the declaration probe.
// Both halves of the actual button have white lettering on a dark plate.
fn declaration_caption(pixels: Pixels<'_>) -> bool {
    [608, 656].into_iter().all(|left| {
        let mut ink = 0;
        let mut dark = 0;
        for y in (578..602).step_by(3) {
            for x in (left..left + 48).step_by(3) {
                let Some([r, g, b]) = pixels.absolute(x, y) else {
                    return false;
                };
                ink += usize::from(r.min(g).min(b) >= 208);
                dark += usize::from(r.max(g).max(b) < 128);
            }
        }
        ink >= 8 && dark >= 24
    })
}

// A collapsed save has a pink slashed circle instead of the normal points
// label. Its action column is absent, just like an empty slot.
fn storage_collapse_visible(pixels: Pixels<'_>, LogicalPoint([x, y]): LogicalPoint) -> bool {
    let red = |dx, dy| {
        pixels
            .absolute(i32::from(x) - 322 + dx, i32::from(y) - 110 + dy)
            .is_some_and(|[r, g, b]| r > 160 && r.saturating_sub(g) > 90 && b > g)
    };
    [0, -1, 1]
        .into_iter()
        .flat_map(|dy| (-2..=2).map(move |dx| (dx, dy)))
        .any(|(sx, sy)| {
            [
                (0, -11),
                (0, 11),
                (-11, 0),
                (11, 0),
                (-5, 5),
                (0, 0),
                (5, -5),
            ]
            .into_iter()
            .all(|(dx, dy)| red(dx + sx, dy + sy))
                && !red(sx - 5, sy - 5)
                && !red(sx + 5, sy + 5)
        })
}

// The legacy probe samples the padlock above the actual button. Check the
// bright lid and separated ribs of the bin too, so a blank/fading row is unread.
fn storage_bin_visible(pixels: Pixels<'_>, LogicalPoint([x, y]): LogicalPoint) -> bool {
    let white = |dx, dy| {
        pixels
            .absolute(i32::from(x) + dx, i32::from(y) + dy)
            .is_some_and(|rgb| bright(rgb, 205))
    };
    (-10..=-7).any(|dy| (-5..=5).filter(|&dx| white(dx, dy)).count() >= 9)
        && [-2, 4].into_iter().all(|dy| {
            let mut previous = false;
            let mut bars = 0;
            for dx in -10..=10 {
                let lit = white(dx, dy);
                bars += usize::from(lit && !previous);
                previous = lit;
            }
            bars >= 3
        })
}

fn storage_delete_point([y, x]: [i32; 2]) -> Option<LogicalPoint> {
    if !(0..709).contains(&y) || !(0..1238).contains(&x) {
        return None;
    }
    // The reference stores portrait coordinates; output a logical landscape tap.
    Some(LogicalPoint::new((x + 42) as u16, (719 - (y + 11)) as u16))
}

fn shop_shelf_art(pixels: Pixels<'_>, items: &[ShopItem; 5]) -> Option<BoardFingerprint> {
    let mut hash = Sha256::new();
    for (item, center) in items.iter().zip([145, 395, 645, 895, 1145]) {
        let is_card = match item.category? {
            ShelfCategory::Card => true,
            ShelfCategory::Gear => false,
            ShelfCategory::Other => return None,
        };
        hash.update([u8::from(is_card)]);
        // Interior artwork, excluding labels, price and borders.
        for y in [375, 398, 421] {
            for x in [center - 26, center, center + 26] {
                hash.update(pixels.absolute(x, y)?.map(|channel| channel >> 4));
            }
        }
    }
    Some(fingerprint(hash.finalize().into()))
}

// The orange Claim button stays put when a shard is followed by another reward.
// Only the selected row identifies a new step, never the moving reward art.
fn settlement_row(pixels: Pixels<'_>) -> Option<u8> {
    if !pixels
        .absolute(1030, 661)
        .is_some_and(|[r, g, b]| r > 220 && g > 110 && g < 195 && b < 100)
        || !pixels
            .absolute(948, 661)
            .is_some_and(|rgb| rgb.iter().all(|v| *v > 215))
    {
        return None;
    }
    let mut rows = (0u8..5).filter(|row| {
        let y = 160 + 84 * i32::from(*row);
        // A selected equipment row expands on both sides like the blue
        // shard row, but only its gold outline persists between pulses.
        if [927, 1264].iter().all(|&x| {
            pixels
                .absolute(x, y)
                .is_some_and(|[r, g, b]| r >= 200 && g >= 100 && r > g && g.saturating_sub(b) >= 65)
        }) && pixels
            .absolute(1232, y)
            .is_some_and(|rgb| rgb.into_iter().all(|v| v >= 200))
        {
            return true;
        }
        [948, 967, 993].iter().all(|&x| {
            pixels
                .absolute(x, y)
                .is_some_and(|[_, g, b]| b >= 165 && b.saturating_sub(g) >= 38)
        }) && pixels
            .absolute(1211, y)
            .is_some_and(|[r, g, b]| (g >= 175 && b >= 220) || (r >= 220 && b >= 180))
    });
    let row = rows.next()?;
    rows.next().is_none().then_some(row)
}

fn final_checkpoint_exit(pixels: Pixels<'_>) -> bool {
    // Only on a recognized checkpoint: no white 临时返回 button, and the
    // white strokes and orange gaps of 离开, distinct from 继续 and 前往记忆之末.
    [690, 857].into_iter().all(|x| {
        pixels
            .absolute(x, 659)
            .is_some_and(|[r, g, b]| r.max(g).max(b) < 100)
    }) && [
        (1195, 652),
        (1195, 659),
        (1195, 662),
        (1201, 666),
        (1221, 651),
        (1228, 655),
        (1225, 659),
        (1228, 665),
    ]
    .into_iter()
    .all(|(x, y)| {
        pixels
            .absolute(x, y)
            .is_some_and(|[r, g, b]| r.min(g).min(b) > 195)
    }) && [(1215, 666), (1231, 667), (1212, 657), (1242, 660)]
        .into_iter()
        .all(|(x, y)| {
            pixels
                .absolute(x, y)
                .is_some_and(|[r, g, b]| r > 200 && (85..=188).contains(&g) && b < 110)
        })
}

fn result_button(pixels: Pixels<'_>) -> ResultButton {
    // Ignore the moving character and reward particles. Both buttons have a
    // purple fill, but Next has a triangle and Confirm a white centre dot.
    let purple = |x| {
        pixels
            .absolute(x, 660)
            .is_some_and(|[r, g, b]| b >= 190 && b.saturating_sub(g) >= 85 && r > g && b > r)
    };
    let white = |x| {
        (x - 1..=x + 1).any(|i| {
            pixels
                .absolute(i, 660)
                .is_some_and(|[r, g, b]| r >= 205 && g >= 200 && b >= 205)
        })
    };
    if purple(1080) && purple(1225) {
        if white(1020) && purple(1027) && white(1037) {
            return ResultButton::Next;
        }
        if purple(1020) && white(1027) && purple(1034) {
            return ResultButton::Confirm;
        }
    }
    ResultButton::Obscured
}

fn shop_free_remaining(pixels: Pixels<'_>, provider: &dyn crate::OcrProvider) -> Option<u8> {
    let text = crate::entry_ocr::line(
        pixels,
        provider,
        crate::OcrSite::ShopFreeRefreshCount,
        Rect {
            x: 267,
            y: 652,
            w: 158,
            h: 37,
        },
    )?;
    text.strip_prefix("剩余次数:")?
        .strip_suffix('次')?
        .parse()
        .ok()
}

fn shop_stock(items: &[ShopItem; 5], names: &[Option<GoalName>; 5]) -> Option<BoardFingerprint> {
    let mut hash = Sha256::new();
    for (item, name) in items.iter().zip(names) {
        let category = match item.category? {
            ShelfCategory::Card => 0,
            ShelfCategory::Gear => 1,
            ShelfCategory::Other => return None,
        };
        // Partial reads can lose or recover slots without a real stock change.
        let name = name.as_ref()?.as_str();
        if name.is_empty() {
            return None;
        }
        hash.update([category]);
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
    }
    Some(fingerprint(hash.finalize().into()))
}

#[cfg(test)]
mod shop_storage_tests {
    use super::*;

    #[test]
    fn storage_preference_needs_a_box_and_distinguishes_the_checked_fill() {
        for (fill, expected) in [
            ([195, 195, 195], Some(false)),
            ([239, 121, 41], Some(true)),
            ([239, 239, 239], None),
        ] {
            let mut bytes = vec![239; crate::FRAME_BYTES];
            for y in 389..421_usize {
                for x in 524..556_usize {
                    let i = (y * 1280 + x) * 4;
                    let inside = x.abs_diff(540) < 12 && y.abs_diff(405) < 12;
                    bytes[i..i + 3].copy_from_slice(if inside { &fill } else { &[99; 3] });
                }
            }
            let image = RgbaFrame::new(bytes).unwrap();
            let pixels = image.view(crate::Rotation::Normal, None);
            assert_eq!(modal_checkbox(pixels, 580, 405), None);
            for dx in -2..=2 {
                for dy in -2..=2 {
                    assert_eq!(
                        modal_checkbox(pixels, 540 + dx, 405 + dy),
                        expected,
                        "{dx},{dy}"
                    );
                }
            }
        }
    }

    #[test]
    fn stock_identity_requires_every_ordered_slot_and_ignores_affordability() {
        let mut items = [ShopItem {
            category: Some(ShelfCategory::Gear),
            margin: Some(ShelfMargin::Available),
            ..ShopItem::default()
        }; 5];
        let mut names = ["ab", "c", "d", "e", "f"].map(|name| Some(GoalName::from(name)));
        let stock = shop_stock(&items, &names).unwrap();

        items[0].margin = Some(ShelfMargin::Unaffordable);
        assert_eq!(shop_stock(&items, &names), Some(stock));

        names.swap(0, 1);
        assert_ne!(shop_stock(&items, &names), Some(stock));
        names.swap(0, 1);
        items[0].category = Some(ShelfCategory::Card);
        assert_ne!(shop_stock(&items, &names), Some(stock));

        items[0].category = Some(ShelfCategory::Other);
        assert_eq!(shop_stock(&items, &names), None);
        items[0].category = Some(ShelfCategory::Gear);
        names[1] = None;
        assert_eq!(shop_stock(&items, &names), None);
    }

    #[test]
    fn storage_delete_coordinates_stay_in_their_three_slots() {
        assert_eq!(
            [[125, 385], [125, 792], [125, 1196]].map(storage_delete_point),
            [427, 834, 1238].map(|x| Some(LogicalPoint::new(x, 583)))
        );
        assert_eq!(storage_delete_point([125, 1280]), None);
    }

    #[test]
    #[ignore = "requires a local runtime ZIP, catalogs, and the original S3 shop frame"]
    fn original_s3_shop_feeds_the_marked_slot_to_the_preview_rule() {
        use sugar_core::{
            ActionTag, FrameSnapshot, PageVisit, RuleContext, RuleDecision,
            route_shop::{RouteShop, ShopConfig},
        };

        let local = |name| std::env::var_os(name).expect("local replay input is required");
        let assets = Assets::load_runtime(local("SUGAR_REPLAY_RUNTIME")).unwrap();
        let reader = Recognizer::new(&assets, None).unwrap();
        let png = image::open(local("SUGAR_REPLAY_SHOP"))
            .unwrap()
            .into_rgba8();
        let (width, height) = png.dimensions();
        let frame = RgbaFrame::from_capture(png.into_raw(), width, height).unwrap();
        let config = Config {
            locale: Some("zh-CN".into()),
            season: Some(3),
            farming_mode: true,
        };
        let seen = reader.read(
            &frame,
            &mut crate::Session::default(),
            &config,
            &crate::StubOcr::default(),
        );
        assert_eq!(seen.frame.page_id, PageId::Shop.raw());
        let shelf = reader.round_evidence(&frame, &config, &seen, 0).route.shop;
        assert_eq!(shelf.items[0].engraving, Some(Match::No));
        assert_eq!(shelf.items[2].engraving, Some(Match::Yes));

        let context = RuleContext {
            frame: FrameSnapshot::known(2, PageId::Shop),
            visit: PageVisit(1),
            now_ms: 1_000,
            has_suspended: false,
        };
        let mut shop = RouteShop::default();
        let settings = ShopConfig {
            enabled: true,
            engraving_target: true,
            ..ShopConfig::default()
        };
        assert!(
            matches!(shop.decide(&context, &settings, &shelf), RuleDecision::Offer(action) if action.tag() == ActionTag::ShopOpen)
        );
        assert_eq!(shop.choice().unwrap().index, 2);
    }
}

fn shop_engraving(
    pixels: Pixels<'_>,
    models: &GridModels,
    area @ [top, bottom, left, right]: [i32; 4],
    locale: Option<&str>,
) -> (Match, Option<MarkFamily>) {
    match models.identify("判据_装备刻符", pixels, area, locale) {
        Some(("光刻", _)) => (Match::Yes, Some(MarkFamily::Light)),
        Some(("暗刻", _)) => (Match::Yes, Some(MarkFamily::Dark)),
        Some(("■", _)) => {
            let rect = Rect {
                x: left,
                y: 719 - bottom,
                w: right - left + 1,
                h: bottom - top + 1,
            };
            if let Some(crop) = pixels.crop(rect)
                && (0..rect.h).all(|y| {
                    (0..rect.w).all(|x| {
                        let [r, g, b] = crop.rgb(x, y);
                        (20..170).contains(&r.max(g).max(b))
                    })
                })
            {
                (Match::No, None)
            } else {
                (Match::Unread, None)
            }
        }
        _ => (Match::Unread, None),
    }
}

// Unaffordable services show crimson digits. Require several strokes across
// the price so the edge of the red credit icon alone cannot disable a service.
fn service_price_red(pixels: Pixels<'_>, x: i32, y: i32, width: i32) -> bool {
    let red = |col, row| {
        pixels.absolute(col, row).is_some_and(|rgb| {
            let [r, g, b] = rgb.map(i16::from);
            r > 155 && r - g > 90 && r - b > 65 && b - g > 12
        })
    };
    (x..x + width)
        .filter(|&col| (y..y + 25).filter(|&row| red(col, row)).count() >= 2)
        .count()
        >= 12
}

fn shop_credit_rect(pixels: Pixels<'_>) -> Rect {
    // Anchor to the gold icon and keep each crop within its numeric field.
    for (icon_x, number_x, width) in [(900, 938, 66), (863, 901, 75)] {
        let shift = [0, -1, 1, -2, 2].into_iter().find(|offset| {
            [(0, 25), (-1, 30), (4, 38)].into_iter().all(|(dx, y)| {
                pixels.absolute(icon_x + dx + offset, y).is_some_and(|rgb| {
                    let [r, g, b] = rgb.map(i16::from);
                    r >= 215 && g >= 152 && r - b >= 65 && g - b >= 37
                })
            })
        });
        if let Some(offset) = shift {
            return Rect {
                x: number_x + offset,
                y: 20,
                w: width,
                h: 36,
            };
        }
    }
    Rect {
        x: 855,
        y: 20,
        w: 75,
        h: 36,
    }
}

fn escape_menu_visible(pixels: Pixels<'_>) -> bool {
    // Verify all three strokes of the upper-right in-game menu against their gaps.
    [25, 37, 49].into_iter().all(|center| {
        (center - 1..=center + 1).any(|y| {
            [1217, 1222, 1228, 1234, 1239].into_iter().all(|x| {
                pixels
                    .pixel(x, y)
                    .zip(pixels.pixel(x, center + 5))
                    .is_some_and(|(stroke, gap)| {
                        let light = stroke.into_iter().min().unwrap_or_default();
                        light >= 75
                            && light >= gap.into_iter().max().unwrap_or_default().saturating_add(35)
                    })
            })
        })
    })
}

// The long credit label and coin cover the standard orange probes. Sample
// the margins instead. This only requests a text read, never a confirmation.
fn credit_refine_footer(pixels: Pixels<'_>) -> bool {
    confirmation_footer_at(pixels, &[434, 476], &[320, 574], &[712, 850, 970])
}

pub(crate) fn standard_confirmation_footer(pixels: Pixels<'_>) -> bool {
    confirmation_footer_at(pixels, &[445, 454, 470], &[370, 510, 580], &[738, 910, 975])
}

fn confirmation_footer_at(
    pixels: Pixels<'_>,
    rows: &[i32],
    cancel: &[i32],
    confirm: &[i32],
) -> bool {
    rows.iter().all(|&y| {
        cancel.iter().all(|&x| {
            pixels.absolute(x, y).is_some_and(|[r, g, b]| {
                (27..=68).contains(&r) && r.abs_diff(g) < 8 && r.abs_diff(b) < 8
            })
        }) && confirm.iter().all(|&x| {
            pixels
                .absolute(x, y)
                .is_some_and(|[r, g, b]| r >= 190 && (70..=170).contains(&g) && b < 90)
        })
    })
}

fn modal_checkbox(pixels: Pixels<'_>, x: i32, y: i32) -> Option<bool> {
    let sides = |distance: i32| [(-distance, 0), (distance, 0), (0, -distance), (0, distance)];
    let neutral = |[r, g, b]: [u8; 3], min, max| {
        (min..=max).contains(&r) && r.abs_diff(g) <= 12 && r.abs_diff(b) <= 12
    };
    let matches = |distance, min, max| {
        sides(distance)
            .into_iter()
            .filter(|&(dx, dy)| {
                pixels
                    .absolute(x + dx, y + dy)
                    .is_some_and(|rgb| neutral(rgb, min, max))
            })
            .count()
    };
    // The storage prompt has a light background. Check all four border strokes
    // within the two-pixel alignment tolerance, keeping the fill samples inside.
    let inset = if matches(19, 0, 65) >= 3 && matches(14, 63, 149) >= 3 {
        10
    } else if matches(19, 220, 255) >= 3
        && sides(1).into_iter().all(|(dx, dy)| {
            [14, 12, 16].into_iter().any(|d| {
                pixels
                    .absolute(x + dx * d, y + dy * d)
                    .is_some_and(|rgb| neutral(rgb, 63, 149))
            })
        })
    {
        9
    } else {
        return None;
    };
    if matches(inset, 155, 230) == 4 {
        return Some(false);
    }
    let orange = sides(inset)
        .into_iter()
        .filter(|&(dx, dy)| {
            pixels
                .absolute(x + dx, y + dy)
                .is_some_and(|[r, g, b]| r > 190 && (75..=180).contains(&g) && b < 90 && r > g + 40)
        })
        .count();
    (orange >= 3).then_some(true)
}

pub(crate) fn match_highlight(pixels: Pixels<'_>, center: i32) -> Option<bool> {
    let mut picked = true;
    for (edge, dir) in [(162, -1), (579, 1)] {
        for x in [center - 70, center + 70] {
            let points = (-1..5)
                .map(|off| pixels.absolute(x, edge + dir * off))
                .collect::<Option<Vec<_>>>()?;
            picked &= points[..4]
                .iter()
                .any(|&[r, g, b]| r >= 238 && g >= 215 && r.saturating_sub(b) >= 20)
                && points[2..].iter().any(|&[r, g, b]| {
                    r >= 180 && g >= 90 && r.saturating_sub(g) >= 45 && r.saturating_sub(b) >= 100
                });
        }
    }
    Some(picked)
}

pub(crate) fn desire_card_name(
    pixels: Pixels<'_>,
    rect: Rect,
    names: &[Value],
) -> Option<GoalName> {
    let crop = pixels.crop(rect)?;
    let mut scores = BTreeMap::<&str, f64>::new();
    for gold in [true, false] {
        let ink = |x, y| {
            let [r, g, b] = crop.rgb(x, y).map(i16::from);
            if gold {
                r >= 240 && g >= 190 && r - b >= 45 && g - b >= 15
            } else {
                b >= 231 && g >= 170 && b - r >= 36 && g - r >= 16
            }
        };
        let samples = (0..rect.h)
            .flat_map(|y| (0..rect.w).map(move |x| (x, y)))
            .filter(|&(x, y)| ink(x, y))
            .collect::<Vec<_>>();
        let Some(left) = samples.iter().map(|i| i.0).min() else {
            continue;
        };
        let right = samples.iter().map(|i| i.0).max()?;
        let top = samples.iter().map(|i| i.1).min()?;
        let bottom = samples.iter().map(|i| i.1).max()?;
        let (w, h) = (right - left + 1, bottom - top + 1);
        if left > 12 || right == rect.w - 1 || !(21..=27).contains(&h) {
            continue;
        }
        let Some(width) = [
            (44..=54, 48),
            (68..=82, 72),
            (94..=111, 96),
            (116..=137, 120),
            (140..=164, 144),
        ]
        .into_iter()
        .find_map(|(range, width)| range.contains(&w).then_some(width)) else {
            continue;
        };
        let normalized = Glyph::from_mask(width, 24, |x, y| {
            let fx =
                ((x as f64 + 0.5) * f64::from(w) / width as f64 - 0.5).clamp(0.0, f64::from(w - 1));
            let fy = ((y as f64 + 0.5) * f64::from(h) / 24.0 - 0.5).clamp(0.0, f64::from(h - 1));
            let (ix, iy) = (fx.floor() as i32, fy.floor() as i32);
            let (dx, dy) = (fx.fract(), fy.fract());
            let bit = |xx, yy| f64::from(u8::from(ink(left + xx, top + yy)));
            bit(ix, iy) * (1.0 - dx) * (1.0 - dy)
                + bit((ix + 1).min(w - 1), iy) * dx * (1.0 - dy)
                + bit(ix, (iy + 1).min(h - 1)) * (1.0 - dx) * dy
                + bit((ix + 1).min(w - 1), (iy + 1).min(h - 1)) * dx * dy
                >= 0.5
        });
        for row in names {
            let Some((name, model)) = row["name"].as_str().zip(Glyph::from_json(&row["glyph"]))
            else {
                continue;
            };
            let score = crate::similarity(&normalized, &model, 0.72, 0.18);
            scores
                .entry(name)
                .and_modify(|old| *old = old.max(score))
                .or_insert(score);
        }
    }
    let mut candidates = scores.into_iter().collect::<Vec<_>>();
    candidates.sort_by(|left, right| right.1.total_cmp(&left.1));
    let &(name, score) = candidates.first()?;
    (score >= 0.80 && score - candidates.get(1).map_or(0.0, |other| other.1) >= 0.08)
        .then(|| GoalName::from(name))
}

fn treasury_readback(
    assets: &Assets,
    pixels: Pixels<'_>,
    eval: &mut crate::program::Eval<'_>,
) -> (Option<TreasuryWitness>, bool) {
    let patterns = &assets.entry().patterns;
    let Some(template) = patterns.get("treasuryChestLive") else {
        return (None, false);
    };
    let template = event_mask(&json!(template));
    let prompt = patterns.get("treasuryPromptCN").map_or_else(
        || {
            event_mask(
                &serde_json::from_str(include_str!(concat!(
                    env!("OUT_DIR"),
                    "/treasury-prompt-v3-111.json"
                )))
                .expect("pinned treasury prompt"),
            )
        },
        |prompt| event_mask(&json!(prompt)),
    );
    if template.is_empty() || prompt.is_empty() {
        return (None, false);
    }
    let live = [(670, 355), (874, 273), (1024, 344)].map(|(x, y)| {
        let mut pixels_seen = template
            .iter()
            .map(|point| pixels.absolute(x + point.x, y + point.y));
        let first = pixels_seen.next().flatten()?;
        let mut distinct = false;
        for pixel in pixels_seen {
            distinct |= pixel? != first;
        }
        if !distinct {
            return None;
        }
        Some(pixels.mask(&template, 190, x, y, false))
    });
    let title = pixels.mask(&prompt, 205, 0, 0, false);
    let foreground = title && live.contains(&Some(true));
    let kind = eval.text_probe("判据_未知区事件");
    if title && (foreground || kind.as_deref() == Some("以太吞食者的宝库")) {
        return (
            Some(TreasuryWitness {
                layout: TreasuryLayout::Live,
                visible: live,
            }),
            foreground,
        );
    }
    if kind.as_deref() != Some("以太吞食者的宝库") {
        return (None, false);
    }
    let visible = [(412, 669), (377, 824), (408, 1024)].map(|(x, y)| {
        eval.probe("判据_未知区可收集", &[x, y])
            .map(|value| value == 1)
    });
    (
        Some(TreasuryWitness {
            layout: TreasuryLayout::Legacy,
            visible,
        }),
        false,
    )
}

fn gold_state(pixels: Pixels<'_>, spec: &Value, focus: Option<LogicalPoint>) -> GoldFlash {
    match gold_flash_read(pixels, spec, focus.map(|point| point.0.map(i32::from))) {
        Some((Some([x, y]), _)) => GoldFlash::Present(LogicalPoint::new(x as u16, y as u16)),
        Some((None, true)) => GoldFlash::Absent,
        _ => GoldFlash::Unread,
    }
}

fn event_glyph(pixels: Pixels<'_>, x: i32, shift: i32, height: i32) -> Option<Glyph> {
    Glyph::sample(
        pixels,
        Rect {
            x,
            y: 556 + shift,
            w: 285,
            h: height,
        },
        |[r, g, b]| {
            let low = r.min(g).min(b);
            let high = r.max(g).max(b);
            (low >= 140 && high - low < 35) || (r >= 230 && g >= 200 && (55..=170).contains(&b))
        },
    )
    .filter(|glyph| glyph.ink_count() != 0)
}

fn fingerprint(hash: [u8; 32]) -> BoardFingerprint {
    BoardFingerprint(u64::from_be_bytes(
        hash[..8].try_into().expect("SHA-256 prefix"),
    ))
}

fn event_digest<'a>(glyphs: impl IntoIterator<Item = &'a Glyph>) -> [u8; 32] {
    let mut sha = Sha256::new();
    for (index, glyph) in glyphs.into_iter().enumerate() {
        if index > 0 {
            sha.update(b"|");
        }
        sha.update(format!("{}:{}:", glyph.w, glyph.h).as_bytes());
        sha.update(glyph.bits());
    }
    sha.finalize().into()
}

fn event_mask(value: &Value) -> Vec<crate::MaskPoint> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some(crate::MaskPoint {
                x: i32::try_from(row[0].as_i64()?).ok()?,
                y: i32::try_from(row[1].as_i64()?).ok()?,
                on: row[2].as_i64()? == 1,
                cut: row[3].as_u64().and_then(|n| u8::try_from(n).ok()),
            })
        })
        .collect()
}

fn event_mark_active(pixels: Pixels<'_>, mask: &[crate::MaskPoint], x: i32) -> bool {
    if mask.is_empty() {
        return false;
    }
    (-3..=3).any(|dx| {
        (-2..=2).any(|dy| {
            if pixels.mask(mask, 220, x + dx, dy, true) {
                return true;
            }
            // On a bright panel the background can bleed into one shadow.
            // Keep the full white stroke and sample all points at one offset.
            let mut bright = true;
            let mut shadows = 0;
            for p in mask {
                let Some([r, g, b]) = pixels.absolute(x + dx + p.x, dy + p.y) else {
                    return false;
                };
                let level = r.min(g).min(b);
                if p.on {
                    if level < p.cut.unwrap_or(220) {
                        return false;
                    }
                    bright &= level >= 230;
                } else {
                    if level >= 210 {
                        return false;
                    }
                    shadows += usize::from(level < p.cut.unwrap_or(220));
                }
            }
            bright || shadows >= 3
        })
    })
}

fn event_selection(
    pixels: Pixels<'_>,
    mask: &[crate::MaskPoint],
    centers: &[i32],
    alternates: impl IntoIterator<Item = Option<i32>>,
) -> Option<usize> {
    let mut centered = centers
        .iter()
        .enumerate()
        .filter(|&(_, x)| event_mark_active(pixels, mask, *x));
    if let Some((index, _)) = centered.next() {
        return centered.next().is_none().then_some(index);
    }
    let mut alternates = alternates
        .into_iter()
        .enumerate()
        .filter(|(_, x)| x.is_some_and(|x| event_mark_active(pixels, mask, x)));
    let (index, _) = alternates.next()?;
    alternates.next().is_none().then_some(index)
}

fn event_selection_proof(event: &mut EventEvidence, index: Option<usize>) {
    event.selected_ordinal = index.map(|index| index + 1);
    event.selected = if index.is_some() {
        SelectionProof::Selected
    } else {
        SelectionProof::SameBoard
    };
}

fn board_binding<'a>(
    rows: &'a Value,
    glyphs: &[&Glyph],
    locale: Option<&str>,
) -> Option<&'a Value> {
    let digest = format!(
        "{:x}",
        sha2::digest::Output::<Sha256>::from(event_digest(glyphs.iter().copied()))
    );
    let exact = &rows[&digest];
    if !exact.is_null() && uses_locale(exact, locale) {
        let [binding] = exact["bindings"].as_array()?.as_slice() else {
            return None;
        };
        return Some(binding);
    }
    let mut comparisons = 0;
    let mut confirmed = None;
    for entry in rows
        .as_object()?
        .values()
        .filter(|entry| uses_locale(entry, locale))
    {
        let Some([binding]) = entry["bindings"].as_array().map(Vec::as_slice) else {
            continue;
        };
        if binding["event"] == "uk_905_s02_16c" {
            continue;
        }
        let Some(models) = entry["shapes"].as_array() else {
            continue;
        };
        if models.len() != glyphs.len()
            || !glyphs.iter().zip(models).all(|(shape, model)| {
                let Some((w, h, ink)) = model["w"]
                    .as_u64()
                    .zip(model["h"].as_u64())
                    .zip(model["count"].as_u64())
                    .map(|((w, h), ink)| (w as usize, h as usize, ink as usize))
                else {
                    return false;
                };
                shape.w.abs_diff(w) <= 2
                    && shape.h.abs_diff(h) <= 2
                    && shape.ink_count().abs_diff(ink) * 100 <= shape.ink_count().max(ink) * 7
            })
        {
            continue;
        }
        let mut matches = true;
        for (shape, model) in glyphs.iter().zip(models) {
            if comparisons >= 12 {
                return None;
            }
            comparisons += 1;
            if !Glyph::from_json(model)
                .is_some_and(|model| crate::glyph::similarity(shape, &model, 0.88, 0.06) >= 0.97)
            {
                matches = false;
                break;
            }
        }
        if matches {
            if confirmed.is_some_and(|old| old != binding) {
                return None;
            }
            confirmed = Some(binding);
        }
    }
    confirmed
}

impl Recognizer<'_> {
    pub(crate) fn lifted_event_layout(&self, pixels: Pixels<'_>) -> Option<u16> {
        let pattern = self
            .rule_assets()
            .private()
            .event_selection
            .get("pattern")?;
        let mask = event_mask(pattern);
        // A raised outer choice can hide the edge used to count panels.
        // Only a unique checkmark at a standard centre can correct the count.
        match event_selection(pixels, &mask, &[305, 472, 640, 807, 975], [])? {
            0 | 4 => Some(3),
            1 | 3 => Some(2),
            _ => None,
        }
    }

    fn fill_event_panels(
        &self,
        pixels: Pixels<'_>,
        config: &Config,
        layout: u16,
        event: &mut EventEvidence,
        ocr: Option<(&dyn OcrProvider, &RoundVisionContext<'_>)>,
    ) {
        let assets = self.rule_assets();
        let (Some(Asset::Objects(objects)), Some(Asset::Events(catalog))) = (
            assets.entries.get("object_data.json"),
            assets.entries.get("event_catalog.json"),
        ) else {
            return;
        };
        let columns: &[i32] = match layout {
            1 => &[501],
            2 => &[333, 668],
            _ => &[166, 501, 836],
        };
        let centers: &[i32] = match layout {
            1 => &[640],
            2 => &[472, 807],
            _ => &[305, 640, 975],
        };
        let click_fallback: &[i32] = match layout {
            1 => &[723],
            2 => &[388, 890],
            _ => &[388, 723, 890],
        };
        let patterns = &assets.private().event_selection;
        let active = patterns.get("pattern").map(event_mask).unwrap_or_default();
        let disabled = patterns.get("disabled").map(event_mask).unwrap_or_default();
        let lifted = event_selection(
            pixels,
            &active,
            centers,
            click_fallback.iter().copied().map(Some),
        );
        event_selection_proof(event, lifted);

        let locale = config.locale.as_deref().unwrap_or("zh-CN");
        let exits = &objects.collection_coverage["eventExitFingerprints"];
        let mut full = Vec::with_capacity(columns.len());
        for (index, (x, option)) in columns.iter().zip(&mut event.options).enumerate() {
            if layout == 3
                && !disabled.is_empty()
                && [0, -44]
                    .into_iter()
                    .any(|dy| pixels.mask(&disabled, 155, index as i32 * 334, dy, true))
            {
                option.available = Some(false);
            }
            let shift = if lifted == Some(index) { -45 } else { 0 };
            let title =
                event_glyph(pixels, *x, shift, 33).map(|glyph| fingerprint(event_digest([&glyph])));
            let glyph = event_glyph(pixels, *x, shift, 88);
            let safe_exit = glyph.as_ref().is_some_and(|glyph| {
                let digest = format!(
                    "{:x}",
                    sha2::digest::Output::<Sha256>::from(event_digest([glyph]))
                );
                exits[&digest]
                    .as_array()
                    .is_some_and(|values| values.iter().any(|value| value.as_str() == Some(locale)))
            });
            full.push(glyph);
            event.fallback_panels.push(FallbackPanel {
                title,
                safe_exit,
                available: option.available == Some(true),
            });
        }
        // Fallback stays availability-gated. A catalog choice additionally needs a unique full-board binding.
        event.identity = EventIdentity::Unknown;
        if let Some((provider, round)) = ocr {
            event.panel_boards = full
                .iter()
                .map(|glyph| {
                    glyph
                        .as_ref()
                        .map(|glyph| fingerprint(event_digest([glyph])))
                })
                .collect();
            self.event_ocr_catalog().bind(
                catalog,
                objects,
                provider,
                EventTextFrame {
                    pixels,
                    columns,
                    full: &full,
                    map: round
                        .config
                        .entered_codex
                        .and_then(|_| round.config.run_map()),
                    element: round
                        .config
                        .entered_codex
                        .and_then(|details| details.element),
                    round,
                },
                event,
            );
            let selected = event_selection(
                pixels,
                &active,
                centers,
                event
                    .options
                    .iter()
                    .zip(click_fallback)
                    .map(|(option, fallback)| {
                        option
                            .target
                            .map(|point| i32::from(point.0[0]))
                            .or(Some(*fallback))
                    }),
            );
            event_selection_proof(event, selected.or(lifted));
            return;
        }
        if let Some(glyphs) = full.iter().map(Option::as_ref).collect::<Option<Vec<_>>>()
            && let Some(binding) = board_binding(
                &objects.collection_coverage["eventOptionFingerprints"],
                &glyphs,
                config.locale.as_deref(),
            )
            && let Some(id) = binding["event"].as_str()
            && apply_event_binding(catalog, binding, &EventStageId::from(id), event).is_some()
        {
            event.title = EventTitle::Verified;
            return;
        }
        if bind_legacy_event(objects, catalog, pixels, config, layout, event).is_some() {
            let selected = event_selection(
                pixels,
                &active,
                centers,
                event
                    .options
                    .iter()
                    .zip(click_fallback)
                    .map(|(option, fallback)| {
                        option
                            .target
                            .map(|point| i32::from(point.0[0]))
                            .or(Some(*fallback))
                    }),
            );
            event_selection_proof(event, selected.or(lifted));
            return;
        }
        if layout == 3 {
            bind_messenger(
                catalog,
                &objects.messenger_options,
                pixels,
                config.locale.as_deref(),
                event,
            );
        }
    }
}
fn uses_locale(row: &Value, locale: Option<&str>) -> bool {
    let Some(locale) = locale else {
        return true;
    };
    row["locales"]
        .as_array()
        .filter(|list| !list.is_empty())
        .map_or_else(
            || row["locale"].as_str().unwrap_or("zh-CN") == locale,
            |values| {
                values.iter().any(|value| {
                    value.is_null()
                        || matches!(value.as_str(), Some("common"))
                        || value.as_str() == Some(locale)
                })
            },
        )
}

fn bind_legacy_event(
    objects: &sugar_assets::Objects,
    catalog: &sugar_assets::Events,
    pixels: Pixels<'_>,
    config: &Config,
    layout: u16,
    event: &mut EventEvidence,
) -> Option<()> {
    let mut samples = BTreeMap::<[i32; 4], Option<Glyph>>::new();
    let mut scores = BTreeMap::<(&str, &str), (f64, &Value)>::new();
    for row in objects
        .events
        .iter()
        .filter(|row| uses_locale(row, config.locale.as_deref()))
    {
        let options = row["options"].as_array()?;
        if options.len() != usize::from(layout) {
            continue;
        }
        let id = row["id"].as_str()?;
        let policy = row["policy"].as_str().unwrap_or_default();
        let mut lowest: f64 = 1.0;
        for option in options {
            let glyph_data = &option["glyph"];
            let Some(glyph) = Glyph::from_json(glyph_data) else {
                lowest = 0.0;
                break;
            };
            let boxes = glyph_data["anchors"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(&glyph_data["box"]));
            let mut highest: f64 = 0.0;
            for item in boxes {
                let Some(rect) = read_rect(item) else {
                    continue;
                };
                let sample = samples
                    .entry(rect)
                    .or_insert_with(|| sample_title(pixels, rect));
                if let Some(sample) = sample.as_ref().filter(|shape| shape.ink_count() >= 20) {
                    highest = highest.max(crate::glyph::similarity(sample, &glyph, 0.88, 0.06));
                }
                if highest == 1.0 {
                    break;
                }
            }
            lowest = lowest.min(highest);
            if lowest == 0.0 {
                break;
            }
        }
        let best = scores.entry((id, policy)).or_insert((lowest, row));
        if lowest > best.0 {
            *best = (lowest, row);
        }
    }
    let mut scores = scores.into_iter().collect::<Vec<_>>();
    scores.sort_by(|left, right| right.1.0.total_cmp(&left.1.0));
    let &((id, policy), (score, row)) = scores.first()?;
    if score - scores.get(1).map_or(0.0, |entry| entry.1.0) < 0.05 {
        if score > 0.0 {
            event.identity = EventIdentity::Ambiguous;
        }
        return None;
    }
    let key = format!("{id}|{policy}");
    let binding = catalog.bindings.get(&key);
    if let Some((bound, stage)) =
        binding.and_then(|bound| Some((bound, EventStageId::from(bound["event"].as_str()?))))
    {
        apply_event_binding(catalog, bound, &stage, event)?;
    }
    apply_legacy_options(catalog, row, binding.is_some(), event)
}

fn apply_legacy_options(
    catalog: &sugar_assets::Events,
    row: &Value,
    catalog_bound: bool,
    event: &mut EventEvidence,
) -> Option<()> {
    let id = row["id"].as_str()?;
    let key = format!("{id}|{}", row["policy"].as_str().unwrap_or_default());
    for ((panel, option), benefit) in event
        .options
        .iter_mut()
        .zip(row["options"].as_array()?)
        .zip(row["benefits"].as_array()?)
    {
        panel.target = Some(LogicalPoint::new(
            u16::try_from(option["x"].as_u64()?).ok()?,
            u16::try_from(option["y"].as_u64()?).ok()?,
        ));
        if !catalog_bound {
            let label = option["text"].as_str()?;
            panel.key = EventOptionId::from(label);
            panel.label = Some(label.to_owned());
        }
        apply_legacy_benefit(catalog, &mut panel.direct, benefit);
        panel.repeats |= benefit["repeat"].as_bool() == Some(true);
        panel.removes_now = panel.direct.remove != 0;
        panel.opening_remove_two = panel.direct.remove == 2;
    }
    if !catalog_bound {
        event.event_id = Some(EventId::from(id));
    }
    event
        .board
        .get_or_insert_with(|| fingerprint(Sha256::digest(key.as_bytes()).into()));
    event.messenger |= id.starts_with("messenger-");
    if event.messenger && event.name.is_none() {
        event.name = Some("基尔肯的传令兵".into());
    }
    event.needs_waypoint = row["routeContext"].as_bool() == Some(true);
    event.identity = EventIdentity::Verified;
    event.title = EventTitle::Verified;
    Some(())
}

fn sample_title(pixels: Pixels<'_>, [x, y, w, h]: [i32; 4]) -> Option<Glyph> {
    Glyph::sample(pixels, Rect { x, y, w, h }, |[r, g, b]| {
        let low = r.min(g).min(b);
        low >= 210 && r.max(g).max(b) - low < 35
    })
}

fn read_rect(value: &Value) -> Option<[i32; 4]> {
    if value.as_array()?.len() != 4 {
        return None;
    }
    Some([
        i32::try_from(value[0].as_i64()?).ok()?,
        i32::try_from(value[1].as_i64()?).ok()?,
        i32::try_from(value[2].as_i64()?).ok()?,
        i32::try_from(value[3].as_i64()?).ok()?,
    ])
}

fn apply_legacy_benefit(
    catalog: &sugar_assets::Events,
    target: &mut EventRewards,
    benefit: &Value,
) {
    for (key, kind) in [
        ("remove", RewardKind::Remove),
        ("copy", RewardKind::Copy),
        ("equipment", RewardKind::Equipment),
        ("flash", RewardKind::Flash),
        ("reflash", RewardKind::Reflash),
    ] {
        if benefit[key] == true && !target.kinds.contains(&kind) {
            target.kinds.push(kind);
        }
    }
    if benefit["remove"] == true && target.remove == 0 {
        target.remove = benefit["removeCount"]
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .unwrap_or(1);
    }
    if benefit["copy"] == true && target.copy == 0 {
        target.copy = benefit["copyCount"]
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .unwrap_or(1);
    }
    if target.credits == 0 {
        target.credits = benefit["credits"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
    }
    if target.credits != 0 && !target.kinds.contains(&RewardKind::Credits) {
        target.kinds.push(RewardKind::Credits);
    }
    if let Some(names) = benefit["equipmentNames"].as_array() {
        for name in names.iter().filter_map(Value::as_str) {
            let name = event_equipment_id(catalog, name);
            if !target.equipment.iter().any(|item| item.as_str() == name) {
                target.equipment.push(GoalName::from(name));
            }
        }
    }
}

fn bind_messenger(
    catalog: &sugar_assets::Events,
    rows: &[Value],
    pixels: Pixels<'_>,
    locale: Option<&str>,
    event: &mut EventEvidence,
) {
    let models = rows
        .iter()
        .filter(|row| uses_locale(row, locale))
        .filter_map(|row| {
            Some((
                row["text"].as_str()?,
                &row["benefit"],
                Glyph::from_json(&row["glyph"])?,
            ))
        })
        .collect::<Vec<_>>();
    let mut options = event.options.clone();
    for (index, option) in options.iter_mut().enumerate() {
        let samples = [558, 514, 540].map(|y| {
            Glyph::sample(
                pixels,
                Rect {
                    x: 160 + 335 * index as i32,
                    y,
                    w: 290,
                    h: 34,
                },
                |[r, g, b]| r.min(g).min(b) >= 210 && r.max(g).max(b) - r.min(g).min(b) < 35,
            )
        });
        if samples.iter().any(Option::is_none) {
            return;
        }
        let mut best_by_title = BTreeMap::<&str, (f64, &Value)>::new();
        for (title, benefit, glyph) in &models {
            let score = samples
                .iter()
                .flatten()
                .filter(|g| g.ink_count() >= 20)
                .map(|sample| crate::glyph::similarity(sample, glyph, 0.88, 0.06))
                .fold(0.0, f64::max);
            let entry = best_by_title.entry(title).or_insert((score, benefit));
            if score > entry.0 {
                *entry = (score, benefit);
            }
        }
        let mut scores = best_by_title.into_iter().collect::<Vec<_>>();
        scores.sort_by(|left, right| right.1.0.total_cmp(&left.1.0));
        let Some(&(title, (score, benefit))) = scores.first() else {
            return;
        };
        if score - scores.get(1).map_or(0.0, |entry| entry.1.0) < 0.05 {
            return;
        }
        option.key = EventOptionId::from(title);
        option.label = Some(title.to_owned());
        apply_legacy_benefit(catalog, &mut option.direct, benefit);
        option.removes_now = option.direct.remove != 0;
        option.opening_remove_two = option.direct.remove == 2;
    }
    let id = options
        .iter()
        .map(|option| option.key.as_str())
        .collect::<Vec<_>>()
        .join("|");
    event.board = Some(fingerprint(Sha256::digest(id.as_bytes()).into()));
    event.event_id = Some(EventId::from(format!("messenger-options:{id}")));
    event.options = options;
    event.messenger = true;
    event.name = Some("基尔肯的传令兵".into());
    event.identity = EventIdentity::Verified;
    event.title = EventTitle::Verified;
}

fn bright(rgb: [u8; 3], cut: u8) -> bool {
    rgb.into_iter().all(|v| v >= cut)
}

fn collapsed(pixels: Pixels<'_>, value: &sugar_assets::DataMap) -> bool {
    let matched = |points: &Value, tolerance: &Value| {
        let Some(points) = points.as_array().filter(|list| !list.is_empty()) else {
            return false;
        };
        let Some(t) = tolerance.as_u64() else {
            return false;
        };
        points.iter().all(|point| {
            let get = |key| point[key].as_i64().and_then(|n| i32::try_from(n).ok());
            let expected = point["rgb"].as_array();
            match (get("x"), get("y"), expected) {
                (Some(x), Some(y), Some(expected)) => pixels.absolute(x, y).is_some_and(|rgb| {
                    expected.len() == 3
                        && rgb
                            .into_iter()
                            .zip(expected)
                            .all(|(a, b)| b.as_u64().is_some_and(|b| u64::from(a).abs_diff(b) <= t))
                }),
                _ => false,
            }
        })
    };
    value
        .get("collapsed")
        .zip(value.get("tolerance"))
        .is_some_and(|(p, t)| matched(p, t))
        || value
            .get("collapsedVariants")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|v| matched(&v["points"], &v["tolerance"]))
}

fn safety_controls_ready(pixels: Pixels<'_>) -> bool {
    [(1061, 37), (1063, 38), (1064, 39), (1061, 39), (1064, 37)]
        .into_iter()
        .filter(|&(x, y)| {
            pixels
                .absolute(x, y)
                .is_some_and(|[r, g, b]| r >= 197 && g >= 161 && r.saturating_sub(b) > 27)
        })
        .count()
        >= 3
}

pub(crate) fn rest_unavailable(pixels: Pixels<'_>, spec: &sugar_assets::DataMap) -> Option<bool> {
    let [x, y, w, h]: [i32; 4] = serde_json::from_value(spec.get("rect")?.clone()).ok()?;
    let [width, height]: [i32; 2] = serde_json::from_value(spec.get("searchSize")?.clone()).ok()?;
    let crop = pixels.crop(Rect { x, y, w, h })?;
    let edges: Vec<[i32; 3]> = serde_json::from_value(spec.get("edges")?.clone()).ok()?;
    let contrast = spec.get("minimumContrast")?.as_i64()? as i32;
    let hits = spec.get("minimumHits")?.as_u64()? as usize;
    let light = |x, y| crop.rgb(x, y).map(i32::from).into_iter().sum::<i32>();
    Some((0..height).any(|dy| {
        (0..width).any(|dx| {
            edges
                .iter()
                .filter(|&&[x, y, sign]| {
                    sign * (light(x + dx + 2, y + dy) - light(x + dx, y + dy)) >= contrast
                })
                .count()
                >= hits
        })
    }))
}

fn fixed_number(pixels: Pixels<'_>, rect: Rect, models: &[Value], ratio: bool) -> Option<u32> {
    let glyph = Glyph::sample(pixels, rect, |rgb| bright(rgb, 220))?;
    let mut digits = String::new();
    for (start, end) in glyph.columns() {
        let part = glyph.slice_columns(start, end)?;
        if !(3..=18).contains(&part.w) || !(12..=22).contains(&part.h) {
            return None;
        }
        let mut scores = BTreeMap::<char, usize>::new();
        for model in models {
            if model["w"].as_u64() != Some(part.w as u64)
                || model["h"].as_u64() != Some(part.h as u64)
            {
                continue;
            }
            let bits = model["mask"].as_str()?.as_bytes();
            if bits.len() != part.bits().len() {
                return None;
            }
            let error = bits
                .iter()
                .zip(part.bits())
                .filter(|(left, right)| left != right)
                .count();
            let digit = model["digit"]
                .as_str()
                .and_then(|s| s.chars().next())
                .or_else(|| {
                    model["digit"]
                        .as_u64()
                        .and_then(|n| char::from_digit(n as u32, 10))
                })?;
            scores
                .entry(digit)
                .and_modify(|old| *old = (*old).min(error))
                .or_insert(error);
        }
        let mut ranks = scores.into_iter().collect::<Vec<_>>();
        ranks.sort_by_key(|&(_, error)| error);
        let &(digit, error) = ranks.first()?;
        if error > (part.w * part.h * 6) / 100
            || ranks.get(1).is_some_and(|&(_, other)| other - error < 2)
        {
            return None;
        }
        digits.push(digit);
        if digits.len() > if ratio { 5 } else { 4 } {
            return None;
        }
    }
    if !ratio {
        return digits.parse().ok();
    }
    let (left, right) = digits.split_once('/')?;
    if left.is_empty()
        || left.len() > 2
        || right.is_empty()
        || right.len() > 2
        || right.starts_with('0')
    {
        return None;
    }
    let (used, total) = (left.parse::<u32>().ok()?, right.parse::<u32>().ok()?);
    (used <= total).then_some(used)
}

#[cfg(test)]
mod event_tests {
    use super::*;
    use crate::{FRAME_BYTES, MaskPoint, Rotation};

    #[test]
    fn declarations_require_verified_stages_or_a_shared_reward() {
        use sugar_core::route_events::{EventCandidate, EventReviewIssue, EventTextReview};

        let catalog: sugar_assets::Events = serde_json::from_value(json!({
            "version": 1, "categories": [], "events": [], "bindings": {}, "legacyPreferences": {},
            "retiredPreferences": {}, "chains": [], "nextStages": {}, "transitions": [],
            "equipmentLabels": {}, "titleCalibration": {},
            "declarationRewards": {"a": ["quill"], "b": ["quill"], "c": ["ring"]}
        }))
        .unwrap();
        let mut evidence = EventEvidence {
            identity: EventIdentity::Ambiguous,
            text_review: Some(EventTextReview {
                issue: Some(EventReviewIssue::AmbiguousOrder),
                ..Default::default()
            }),
            catalog_candidates: ["a", "b"]
                .into_iter()
                .map(|stage| EventCandidate {
                    stage: stage.into(),
                    options: Vec::new(),
                })
                .collect(),
            ..Default::default()
        };
        assert_eq!(
            declaration_equipment(&catalog, &evidence).unwrap(),
            &["quill"]
        );
        for stage in ["c", "missing"] {
            evidence.catalog_candidates[1].stage = stage.into();
            assert!(declaration_equipment(&catalog, &evidence).is_none());
        }
        evidence.catalog_candidates.pop();
        assert!(declaration_equipment(&catalog, &evidence).is_none());
        evidence.catalog_candidates.push(EventCandidate {
            stage: "b".into(),
            options: Vec::new(),
        });
        evidence.text_review.as_mut().unwrap().issue = Some(EventReviewIssue::UnverifiedBody);
        assert!(declaration_equipment(&catalog, &evidence).is_none());
        evidence.identity = EventIdentity::Verified;
        evidence.stage = Some("c".into());
        assert_eq!(
            declaration_equipment(&catalog, &evidence).unwrap(),
            &["ring"]
        );
    }

    #[test]
    fn equipment_labels_do_not_guess_between_duplicate_display_names() {
        let mut catalog: sugar_assets::Events = serde_json::from_value(json!({
            "version": 1, "categories": [], "events": [], "bindings": {}, "legacyPreferences": {},
            "retiredPreferences": {}, "chains": [], "nextStages": {}, "transitions": [],
            "equipmentLabels": {"id-a": "same label", "id-b": "same label", "id-c": "unique label"},
            "titleCalibration": {}
        }))
        .unwrap();
        assert_eq!(event_equipment_id(&catalog, "same label"), "same label");
        assert_eq!(event_equipment_id(&catalog, "unique label"), "id-c");
        catalog
            .equipment_labels
            .insert("unique label".into(), json!("another label"));
        assert_eq!(event_equipment_id(&catalog, "unique label"), "unique label");
        let mut reward = EventRewards::default();
        apply_legacy_benefit(
            &catalog,
            &mut reward,
            &json!({"equipment": true, "equipmentNames": ["another label", "unique label"]}),
        );
        assert_eq!(reward.equipment, [GoalName::from("unique label")]);
    }

    #[test]
    #[ignore = "requires the mainland runtime and the local 14-option audit table"]
    fn event_equipment_audit_uses_canonical_ids_for_direct_and_later_rewards() {
        let root = std::env::var_os("SUGAR_TEST_ROOT").unwrap();
        let assets =
            Assets::load_runtime(std::path::PathBuf::from(root).join("resources/runtime-data.zip"))
                .unwrap();
        let Asset::Events(catalog) = &assets.entries["event_catalog.json"] else {
            panic!("missing event catalog");
        };
        let tsv =
            std::fs::read_to_string(std::env::var_os("SUGAR_EVENT_GEAR_AUDIT").unwrap()).unwrap();
        let mut counts = (0, 0);
        for line in tsv.trim_start_matches('\u{feff}').lines().skip(1) {
            let columns: Vec<_> = line.split('\t').collect();
            let (stage, id, later, display, canonical) = (
                columns[0],
                columns[2],
                columns[4] == "后续",
                columns[5],
                columns[6],
            );
            let row = catalog
                .events
                .iter()
                .find(|event| event["id"] == stage)
                .unwrap();
            let source = row["options"]
                .as_array()
                .unwrap()
                .iter()
                .find(|option| option["id"] == id)
                .unwrap();
            let names = if later {
                &source["downstream"]["equipmentNames"]
            } else {
                &source["directEquipmentNames"]
            };
            assert!(
                names.as_array().unwrap().iter().any(|name| name == display),
                "{stage} {id}"
            );
            let mut evidence = EventEvidence {
                options: vec![EventOption::default()],
                ..Default::default()
            };
            apply_event_binding(
                catalog,
                &json!({"event": stage, "options": [id]}),
                &stage.into(),
                &mut evidence,
            )
            .unwrap();
            let option = &evidence.options[0];
            let reward = if later {
                counts.1 += 1;
                &option.downstream
            } else {
                counts.0 += 1;
                &option.direct
            };
            assert!(
                reward
                    .equipment
                    .iter()
                    .any(|name| name.as_str() == canonical),
                "{stage} {id}"
            );
            assert!(
                reward.equipment.iter().all(|name| name.as_str() != display),
                "{stage} {id}"
            );
        }
        assert_eq!(counts, (12, 2));
    }

    #[test]
    fn lifted_checkmark_requires_all_strokes_and_limits_background_bleed() {
        let mask: Vec<_> = (0..16)
            .map(|i| MaskPoint {
                x: i * 8,
                y: 675,
                on: i < 12,
                cut: Some(180),
            })
            .collect();
        let seen = |dx: i32, white: u8, dark: [u8; 4]| {
            let mut bytes = vec![0; FRAME_BYTES];
            for (point, level) in mask.iter().zip([white; 12].into_iter().chain(dark)) {
                let i = (675 * 1280 + (975 + dx + point.x) as usize) * 4;
                bytes[i..i + 3].fill(level);
            }
            let frame = RgbaFrame::new(bytes).unwrap();
            event_mark_active(frame.view(Rotation::Normal, None), &mask, 975)
        };
        assert!(seen(0, 180, [179; 4]));
        assert!(seen(0, 230, [209; 4]));
        assert!(seen(0, 180, [179, 179, 188, 179]));
        assert!(seen(-3, 240, [176, 181, 207, 179]));
        assert!(!seen(0, 179, [100; 4]));
        assert!(!seen(0, 220, [179, 180, 188, 179]));
        assert!(!seen(0, 230, [179, 179, 210, 179]));
        assert!(!seen(0, 255, [255; 4]));
    }

    #[test]
    fn event_selection_prefers_centers_and_requires_a_unique_alternate() {
        let mask = [MaskPoint {
            x: 0,
            y: 665,
            on: true,
            cut: None,
        }];
        let observe = |marks: &[usize]| {
            let mut bytes = vec![0; FRAME_BYTES];
            for &x in marks {
                let index = (665 * 1280 + x) * 4;
                bytes[index..index + 3].fill(255);
            }
            let frame = RgbaFrame::new(bytes).unwrap();
            event_selection(
                frame.view(Rotation::Normal, None),
                &mask,
                &[305, 640, 975],
                [Some(388), Some(723), Some(890)],
            )
        };
        assert_eq!(observe(&[640, 890]), Some(1));
        assert_eq!(observe(&[890]), Some(2));
        assert_eq!(observe(&[388, 890]), None);
        assert_eq!(observe(&[305, 640, 890]), None);
    }

    #[test]
    fn near_full_board_binding_preserves_stage_and_requires_unique_option_order() {
        let sample = Glyph::from_mask(10, 6, |x, y| (x, y) != (4, 3));
        let board = json!({"w":10, "h":6, "mask":"1".repeat(60), "count":60});
        let one = json!({"event":"gallery", "options":["first", "second"]});
        let two = json!({"event":"gallery", "options":["second", "first"]});
        let row = |binding: &Value| {
            json!({
                "shapes":[board, board], "locales":["zh-CN"], "bindings":[binding]
            })
        };
        assert_eq!(
            board_binding(
                &json!({"first":row(&one)}),
                &[&sample, &sample],
                Some("zh-CN")
            ),
            Some(&one)
        );
        assert_eq!(
            board_binding(
                &json!({"first":row(&one), "other":row(&two)}),
                &[&sample, &sample],
                Some("zh-CN")
            ),
            None
        );
    }
}
