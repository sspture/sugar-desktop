//! M3-A evidence from the existing RGBA Reader. Business context stays with the caller.
use crate::{
    Config, Glyph, GridModels, OcrProbe, OcrProvider, OcrResult, Pixels, Recognition, Recognizer,
    Rect, RgbaFrame, item_ocr::ItemReader, safety::gold_flash_read,
};
#[path = "event_ocr.rs"]
mod event_ocr;
pub(crate) use event_ocr::EventOcrCatalog;
use event_ocr::EventTextFrame;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use sugar_assets::{Asset, Assets};
use sugar_core::{
    BoardFingerprint, GearSlot, GoalActor, GoalName, LogicalPoint, PageId,
    desire_shop::{DesireShopEvidence, DesireShopStage},
    power_handlers::MarkFamily,
    reward_flow::{TreasuryLayout, TreasuryWitness},
    round::{RoundConfig, RoundObservation},
    route_events::{
        EventEvidence, EventId, EventIdentity, EventOption, EventOptionId, EventRewards,
        EventStageId, EventTitle, FallbackPanel, RewardKind, SelectionProof,
    },
    route_handlers::{GearRouteProfile, GearRouteProfiles},
    route_map::FloorProgress,
    route_safety::GoldFlash,
    route_shop::{Match, RefreshPrice, ShelfCategory, ShelfMargin, ShopItem},
    rules_common::{CheckpointObservation, ExtraRewardView, NoticeKind, ResultOutcome, StorySide},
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
                row,
                "directRewardTypes",
                "directEquipmentNames",
                "directCredits",
            );
            option.downstream = rewards(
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
fn rewards(value: &Value, kinds: &str, gear: &str, credits: &str) -> EventRewards {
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
            .map(GoalName::from)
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
        let event_ocr = context.ocr.filter(|provider| {
            context.config.routes.event.enabled
                && config.locale.as_deref() != Some("zh-TW")
                && provider.supports(crate::OcrSite::EventChoiceText)
        });
        let items = self.item_reader(context.ocr, config);
        let mut out = self.reward_evidence(
            image,
            config,
            result,
            context.generation,
            (
                context.goals.actor(),
                engraving.map_or(&[], |item| item.accepted()),
            ),
            (event_ocr.map(|ocr| (ocr, context.config)), items),
        );
        let modal_page = match PageId::from_raw(result.frame.page_id) {
            Some(PageId::Confirmation | PageId::Notice) => true,
            Some(PageId::NetworkDialog) => result.frame.subtype != Some(3),
            _ => false,
        };
        let dialog_lines = if modal_page
            && result.frame.markers.get("networkRetry") != Some(&Value::Bool(true))
            && out.dice.stage != Some(sugar_core::dice::DiceStage::InsufficientHourglass)
            && let Some(provider) = context.ocr.filter(|provider| provider.available())
        {
            crate::crystal_evidence::read(self.rule_pixels(image, result), provider)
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
        out.common.modal.ocr_non_crystal_verified =
            text.ocr_non_crystal_verified && !god_no_storage;
        out.common.modal.ocr_meaning = if god_no_storage {
            Some(sugar_core::rules_common::ModalMeaning::CodexGod)
        } else {
            text.meaning
        };
        out.common.modal.ocr_body_fingerprint = text.body_fingerprint;
        out.common.modal.free_card_skip_confirm = text.free_card_skip_confirm;
        out.common.modal.free_equipment_refine_confirm = text.free_equipment_refine_confirm;
        out.common.modal.memory_skip_confirm = text.memory_skip_confirm;
        out.common.modal.reward_memory_limit_confirm = text.reward_memory_limit_confirm;
        out.common.modal.settlement_skip_validation_confirm =
            text.settlement_skip_validation_confirm;
        out.route.shop.refresh_dialog_candidate &= text.credit_refresh;
        if modal_page
            && out.dice.stage.is_none()
            && out.cards.readback.removal_modal.is_none()
            && !out.cards.flash_unique_warning
        {
            out.route.shop.free_refresh_confirm = text.free_shop_refresh;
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
            if config.locale.as_deref() != Some("zh-TW") {
                if page == PageId::SeasonList
                    && let Some(provider) =
                        crate::entry_ocr::for_site(context.ocr, crate::OcrSite::Difficulty)
                    && let rows = crate::entry_evidence::ocr_difficulty_rows(pixels, provider)
                    && rows.iter().flatten().any(|row| !row.is_empty())
                {
                    out.entry.season_rows = rows;
                }
                if page == PageId::OpeningDestiny
                    && let Some(provider) =
                        crate::entry_ocr::for_site(context.ocr, crate::OcrSite::DestinyTitle)
                {
                    self.read_opening_destiny_ocr(pixels, config, provider, &mut out.cards.destiny);
                }
            }
            crate::ocr_bridge::supplement(
                self.rule_assets(),
                pixels,
                config,
                &context,
                page,
                result.frame.subtype,
                &mut out,
            );
            if page == PageId::Shop
                && out.route.shop.credits.is_none()
                && let Some(provider) = context.ocr.filter(|provider| provider.available())
                && let Some(OcrResult::Number(credits)) =
                    OcrProbe::ShopCredits(shop_credit_rect(pixels)).read(pixels, provider)
            {
                out.route.shop.credits = Some(credits);
            }
        }
        out.season = self.season_evidence_with_items(image, result, config, &out.route, items);
        let taboo_enabled = items.is_some() && result.frame.page_id == PageId::TabooOffer.raw()
            || context.config.season.s1.taboo_target.is_some()
            || context.config.cards.taboo.is_some()
            || context.config.recipient.taboo.is_some();
        if taboo_enabled
            && result.frame.known
            && !result.frame.incomplete
            && let Some(ocr) = context.ocr
        {
            match PageId::from_raw(result.frame.page_id) {
                Some(PageId::TabooOffer | PageId::CopyList | PageId::Notice) => {
                    let taboo_config = Config {
                        season: Some(1),
                        ..config.clone()
                    };
                    out.cards = self.card_reward_evidence(image, &taboo_config, result, Some(ocr));
                }
                Some(PageId::CardRecipient) => {
                    out.recipient.taboo_title = crate::reward_card_evidence::taboo_title(
                        self.rule_pixels(image, result),
                        ocr,
                        Rect {
                            x: 205,
                            y: 178,
                            w: 213,
                            h: 33,
                        },
                        config.locale.as_deref(),
                        false,
                    );
                }
                _ => {}
            }
        }
        if result.frame.known && !result.frame.incomplete {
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
            (actor, engraving_targets),
            (None, None),
        )
    }

    fn reward_evidence(
        &self,
        image: &RgbaFrame,
        config: &Config,
        result: &Recognition,
        generation: u64,
        (actor, engraving_targets): (GoalActor, &[GoalName]),
        (event_ocr, items): (
            Option<(&dyn OcrProvider, &RoundConfig)>,
            Option<ItemReader<'_>>,
        ),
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
        out.cards = self.card_reward_with_items(image, config, result, None, items);
        (out.equipment, out.recipient) = self.equipment_reward_with_items(
            image,
            config,
            result,
            actor,
            engraving_targets,
            items,
        );
        if let Some(detector) = self.power_detector() {
            out.power = detector.read_with_items(self, image, result, config, Some(actor), items);
            if items.is_none()
                && observation.page_id == PageId::CardRecipient.raw()
                && out.recipient.memory_title.is_none()
            {
                out.recipient.memory_title =
                    detector.read_memory_title(pixels, config.locale.as_deref().unwrap_or("zh-CN"));
            }
        }
        if observation.page_id == PageId::DesireReward.raw() {
            out.desire_shop = desire_shop_evidence(self.rule_assets(), pixels, items);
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
            _ => ResultOutcome::Unread,
        };
        let notice_type = markers
            .get("noticeType")
            .and_then(|parts| parts[1].as_str());
        common.notice.kind = match (result.proof.as_deref(), notice_type) {
            (Some("card-flash-result"), _) => NoticeKind::CardFlashResult,
            (_, Some("exploration-unlock-notice")) => NoticeKind::ExplorationRecordUnlocked,
            (_, Some("difficulty-unlock-notice")) => NoticeKind::DifficultyUnlocked,
            _ => NoticeKind::Other,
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
        let hide_anchor = match (page, observation.subtype.unwrap_or_default()) {
            (Some(PageId::Confirmation), _) => Some([336, 540]),
            (Some(PageId::NetworkDialog), 0) => Some([314, 540]),
            (Some(PageId::NetworkDialog), 1) => Some([299, 570]),
            _ => None,
        };
        common.modal.hide_checked = hide_anchor
            .and_then(|point| eval.probe("判据_弹出窗口不再显示", &point))
            .map(|result| result != 0);
        out.route.shop.refresh_dialog_candidate = page == Some(PageId::Confirmation)
            && common.modal.hide_checked.is_some()
            && out.cards.readback.removal_modal.is_none()
            && out.dice.stage.is_none()
            && !out.cards.flash_unique_warning;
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
                        common.storage.removable[index] = eval
                            .probe("判据_存储数据可删除", &point)
                            .map(|value| value == 1);
                        common.storage.delete_points[index] = storage_delete_point(point);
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
                common.battle.declaration_sample =
                    eval.probe("判据_战斗需宣战", &[]).map(|value| value == 1);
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
                for (index, [x, y]) in [[160, 231], [140, 481], [128, 731], [140, 981], [160, 1231]]
                    .into_iter()
                    .enumerate()
                {
                    shelf.items[index].category =
                        eval.probe("判据_德朗商品类目", &[x, y]).map(|v| match v {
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
                out.route.safety.exit_ready = flag("safetyExitReady");
                out.route.safety.meditation_disabled = flag("safetyMeditationDisabled");
                out.route.safety.hp_at_or_below_half =
                    eval.numeric_probe("判据_HP", &[]).map(|p| p <= 0.5);
                out.route.safety.rest_unavailable =
                    rest_unavailable(pixels, &private.safety_rest_unavailable);
                out.route.safety.shop_present = self.rule_safety_shop(pixels);
                out.route.safety.meditation_credits = read(
                    Rect {
                        x: 855,
                        y: 20,
                        w: 75,
                        h: 36,
                    },
                    false,
                );
                out.route.safety.gold = gold_state(pixels, &json!(private.safety_gold_flash), None);
            }
            Some(PageId::Event) => {
                let event = &mut out.route.event;
                event.tunnel_record_ready = flag("tunnelRecordReady");
                event.can_declare_battle =
                    eval.probe("判据_未知区可宣战", &[]).map(|value| value == 1);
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
                    let ocr = event_ocr.filter(|_| !out.route.treasury_foreground);
                    self.fill_event_panels(pixels, config, layout, event, ocr);
                    if layout == 3 && event.messenger && config.locale.as_deref() != Some("zh-TW") {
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
                    && event.identity != EventIdentity::Verified
                    && collapsed(pixels, &catalog.title_calibration)
                {
                    event.title = EventTitle::Collapsed;
                }
            }
            _ => {}
        }
        out
    }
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
            ..Config::default()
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

fn desire_shop_evidence(
    assets: &Assets,
    pixels: Pixels<'_>,
    items: Option<ItemReader<'_>>,
) -> DesireShopEvidence {
    let Some(Asset::Desire(data)) = assets.entries.get("desire_data.json") else {
        return DesireShopEvidence::default();
    };
    let rect = |x, y, w, h| Rect { x, y, w, h };
    let white =
        |[r, g, b]: [u8; 3]| r.min(g).min(b) >= 210 && r.max(g).max(b) - r.min(g).min(b) < 35;
    let caption = |area, expected: &str| {
        Glyph::sample(pixels, area, white).is_some_and(|sample| {
            sample.ink_count() >= 20
                && data
                    .pages
                    .iter()
                    .filter(|row| row["name"] == expected)
                    .filter_map(|row| Glyph::from_json(&row["glyph"]))
                    .any(|model| crate::similarity(&sample, &model, 0.88, 0.06) >= 0.92)
        })
    };
    let receipt = caption(rect(573, 62, 135, 39), "receipt");
    let inherit = !receipt && caption(rect(511, 91, 260, 28), "inherit");
    if !receipt && !inherit {
        return DesireShopEvidence::default();
    }
    let name = |area| match items {
        Some(items) => items.desire(pixels, area),
        None => desire_card_name(pixels, area, &data.card_names),
    };
    let mut out = DesireShopEvidence {
        stage: Some(if receipt {
            DesireShopStage::Receipt
        } else {
            DesireShopStage::Inherit
        }),
        ..Default::default()
    };
    if receipt {
        out.receipt_name = name(rect(566, 170, 198, 35));
        out.close_ready = Glyph::sample(pixels, rect(560, 659, 160, 32), |[r, g, b]| {
            r.max(g).max(b) >= 175
        })
        .is_some_and(|glyph| {
            glyph.ink_count() >= 20
                && data
                    .receipt_close
                    .iter()
                    .filter_map(|row| Glyph::from_json(&row["glyph"]))
                    .any(|model| crate::similarity(&glyph, &model, 0.88, 0.06) >= 0.92)
        });
    } else {
        out.candidates = [329, 811].map(|x| name(rect(x, 182, 197, 30)));
        out.highlighted = [398, 883].map(|center| match_highlight(pixels, center));
        out.confirm_ready =
            color_button(pixels, [(1050, 650), (1248, 650), (1050, 690), (1248, 690)]);
        out.skip_ready =
            color_button(pixels, [(825, 650), (990, 650), (825, 690), (990, 690)]).unwrap_or(false);
    }
    out
}

fn color_button(pixels: Pixels<'_>, positions: [(i32, i32); 4]) -> Option<bool> {
    let mut hits = 0;
    for (x, y) in positions {
        let [r, g, b] = pixels.absolute(x, y)?;
        hits += u8::from(r > 190 && (75..=190).contains(&g) && b < 100);
    }
    Some(hits >= 3)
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
    !mask.is_empty()
        && (-2..=2).any(|dx| (-2..=2).any(|dy| pixels.mask(mask, 220, x + dx, dy, true)))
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
    fn fill_event_panels(
        &self,
        pixels: Pixels<'_>,
        config: &Config,
        layout: u16,
        event: &mut EventEvidence,
        ocr: Option<(&dyn OcrProvider, &RoundConfig)>,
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
                    map: round.entered_codex.and_then(|_| round.run_map()),
                    element: round.entered_codex.and_then(|details| details.element),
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
    apply_legacy_options(row, binding.is_some(), event)
}

fn apply_legacy_options(row: &Value, catalog_bound: bool, event: &mut EventEvidence) -> Option<()> {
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
        apply_legacy_benefit(&mut panel.direct, benefit);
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

fn apply_legacy_benefit(target: &mut EventRewards, benefit: &Value) {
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
            if !target.equipment.iter().any(|item| item.as_str() == name) {
                target.equipment.push(GoalName::from(name));
            }
        }
    }
}

fn bind_messenger(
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
        apply_legacy_benefit(&mut option.direct, benefit);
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
