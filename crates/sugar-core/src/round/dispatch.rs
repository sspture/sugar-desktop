//! Priority order for confirmed frames. Unconfirmed frames never enter this dispatcher.
use super::frame::{FrameInput, FrameOutput};
use super::*;
use crate::RuleContext;

type Decision = (DecisionDomain, RuleDecision);

struct ConfirmedRound<'a> {
    combat: &'a mut crate::combat::CombatState,
    sortie: &'a mut crate::sortie::SortieState,
    common: &'a mut CommonState,
    routes: &'a mut Routes,
    goals: &'a mut GoalLedger,
    rewards: &'a mut RewardDomain,
    entry: &'a mut EntryState,
    codex: &'a mut CodexState,
    season: &'a mut SeasonState,
    octopus: &'a mut OctopusRetry,
    takeovers: &'a mut Takeovers,
    route_survey: &'a mut crate::route_survey_runtime::SurveyRuntime,
    team_start: &'a mut Option<(AttemptId, u64)>,
    codex_entry_pending: &'a mut Option<PendingCodexEntry>,
    modal_tracker: &'a mut ModalTracker,
}

impl Round {
    pub(super) fn drive_confirmed(
        &mut self,
        now_ms: u64,
        input: &FrameInput<'_>,
        output: &mut FrameOutput,
    ) -> (EngineStep, Option<crate::reward_flow::VerifiedReward>) {
        let config = &mut self.config;
        self.engine
            .on_reward_frame(now_ms, input.frame, &input.readback, |context, feedback| {
                let mut round = ConfirmedRound {
                    combat: &mut self.combat,
                    sortie: &mut self.sortie,
                    common: &mut self.common,
                    routes: &mut self.routes,
                    goals: &mut self.goals,
                    rewards: &mut self.rewards,
                    entry: &mut self.entry,
                    codex: &mut self.codex,
                    season: &mut self.season,
                    octopus: &mut self.octopus,
                    takeovers: &mut self.takeovers,
                    route_survey: &mut self.route_survey,
                    team_start: &mut self.team_start,
                    codex_entry_pending: &mut self.codex_entry_pending,
                    modal_tracker: &mut self.modal_tracker,
                };
                // Only confirmed frames reach this point. Crystal and network guards retain priority.
                if matches!(context.frame.page, PageId::Home | PageId::HomeAlternate) {
                    self.remembered_entry = None;
                }
                if round
                    .common
                    .withdrawal_wait(&context, input.original.common.checkpoint)
                {
                    output.domain = DecisionDomain::Common;
                    return RuleDecision::Idle;
                }
                if let Some(decision) =
                    round.sync_entry(context.frame, &input.original.codex, config)
                {
                    output.domain = DecisionDomain::Entry;
                    return decision;
                }
                if config.entry.auto_character.is_some()
                    && round.entry.formation.position(&config.entry).is_none()
                    && (context.frame.indicates_run()
                        || matches!(
                            context.frame.page,
                            PageId::NightmarePrompt | PageId::ExplorationResult
                        )
                        || matches!(
                            context.frame.page,
                            PageId::StorageList | PageId::CollapseNotice
                        ) && round.entry.owns_storage())
                {
                    output.domain = DecisionDomain::Entry;
                    return crate::entry::formation::manual_position();
                }
                let season_config = config.run_season_config();
                output.began_new_run =
                    round.sync_run(context.frame, input.original, config, &season_config);
                if context.frame.page == PageId::MaskEngraving
                    && context.frame.is_complete()
                    && !context.frame.flags.network_retry
                {
                    output.equipped_mask = crate::power_handlers::PowerState::equipped_mask(
                        &config.power,
                        &input.original.power,
                        round.goals,
                        context.frame.sequence,
                    );
                }
                let view = DecisionFrame {
                    feedback,
                    context: &context,
                    input,
                    config,
                    season_config: season_config.as_ref(),
                };
                let mut common = round.common_evidence(&view);
                let (domain, decision) = round.decide(&view, &mut common, output);
                output.prepared = Some((context, common));
                output.domain = domain;
                decision
            })
    }
}

struct DecisionFrame<'a> {
    feedback: crate::engine::RuleFeedback<'a>,
    context: &'a RuleContext,
    input: &'a FrameInput<'a>,
    config: &'a RoundConfig,
    season_config: &'a SeasonConfig,
}

impl DecisionFrame<'_> {
    fn rewards<'a>(
        &'a self,
        goals: &'a GoalLedger,
        routes: &'a Routes,
        common: &'a CommonState,
        watch_octopus: bool,
    ) -> RewardFrame<'a> {
        RewardFrame {
            ctx: self.context,
            feedback: self.feedback,
            original: self.input.original,
            config: self.config,
            goals,
            routes,
            common,
            transaction: self.input.id,
            watch_octopus,
        }
    }
}
impl ConfirmedRound<'_> {
    fn sync_entry(
        &mut self,
        frame: FrameSnapshot,
        codex: &CodexEvidence,
        config: &mut RoundConfig,
    ) -> Option<RuleDecision> {
        if config.disable_route_survey && frame.page == PageId::Route {
            *self.route_survey = Default::default();
        }
        self.route_survey.observe(frame.page);
        if let Some(pending) = *self.codex_entry_pending
            && frame.sequence > pending.sequence
            && !frame.is_interrupt()
        {
            // 请求返回不代表已经离开，迟到的编队仍可能来自这次进入。
            match frame.page {
                PageId::Formation | PageId::NightmarePrompt | PageId::Route | PageId::Battle => {}
                PageId::CodexSlot if !codex.changed_from(pending.slot, pending.details) => {
                    return None;
                }
                _ => {
                    *self.codex_entry_pending = None;
                    self.entry.revoke_verified_team();
                    return None;
                }
            }
            let settling = self.entry.active_run();
            // Formation already settles via common_priority. Prompts or in-run
            // pages may arrive first, so close the old round here before changing
            // its map or targets. The runner archives this frame with the old ledger.
            if frame.page != PageId::Formation {
                if settling {
                    self.entry.settle_round(
                        &config.entry,
                        run_evidence(self.common, self.goals),
                        frame.page,
                    );
                }
                if self.entry.stop.is_some() {
                    return Some(RuleDecision::Hold(crate::PauseReason::RunComplete));
                }
                if settling {
                    return Some(RuleDecision::Idle);
                }
            } else if settling {
                return None;
            }
            config.apply_entered_codex(Some(pending.details), self.goals);
            *self.codex_entry_pending = None;
        }
        None
    }

    fn sync_run(
        &mut self,
        frame: FrameSnapshot,
        original: &RoundObservation,
        config: &RoundConfig,
        season: &SeasonConfig,
    ) -> bool {
        let mut began_new_run = false;
        if let Some((_, starting_sequence)) = *self.team_start
            && frame.sequence > starting_sequence
            && matches!(
                frame.page,
                PageId::OpeningDestiny
                    | PageId::Route
                    | PageId::Battle
                    | PageId::Event
                    | PageId::Story
                    | PageId::Safety
            )
        {
            began_new_run = true;
            self.entry.begin_new_run(starting_sequence);
            *self.team_start = None;
            *self.goals = self.goals.restarted();
            *self.common = CommonState::default();
            *self.routes = Routes::default();
            self.routes.map.progress = (config.octopus.retry_missing_first_floor
                || config.octopus.retry_missed_target
                || season.final_shop_takeover())
            .then_some(FloorProgress::First);
            *self.octopus = OctopusRetry::default();
            *self.takeovers = Takeovers::default();
            *self.route_survey = Default::default();
            self.rewards.start_round();
        } else if matches!(
            frame.page,
            PageId::Login
                | PageId::Home
                | PageId::HomeAlternate
                | PageId::CodexSlot
                | PageId::SeasonActivity
                | PageId::SeasonList
        ) {
            *self.team_start = None;
        }
        if self.rewards.power.exited_workshop_choice(frame) {
            self.goals.set_memory_upgrade_pending(false);
        }
        let attached_at_opening = !self.entry.active_run()
            && self.goals.checkpoint() == 0.0
            && original.route.floor.or(original.season.floor).is_none()
            && matches!(
                frame.page,
                PageId::OpeningDestiny | PageId::Route | PageId::Event
            )
            && self.entry.last_business().is_none_or(|page| {
                matches!(page, PageId::OpeningDestiny | PageId::Route | PageId::Event)
            });
        if (began_new_run || attached_at_opening)
            && config.entry.enabled
            && config.cards.enabled
            && !config.routes.event.collecting
            && config.routes.event.opening_policy == crate::route_events::OpeningPolicy::NeutralCard
        {
            self.rewards
                .cards
                .arm_opening_card(self.goals, &config.neutral, config.run_element());
        }
        began_new_run
    }

    fn common_evidence(&self, view: &DecisionFrame<'_>) -> CommonObservation {
        let DecisionFrame {
            context,
            input,
            config,
            season_config,
            ..
        } = *view;
        let FrameInput {
            original,
            id,
            on_notice,
            ..
        } = *input;
        let frame = context.frame;
        let readback = &input.readback;
        let mut common = original.common.clone();
        common.boss_entry = self.routes.map.boss_entry;
        common.transaction = id;
        if frame.page == PageId::Story
            && frame.subtype.unwrap_or_default() == 0
            && common.story_continue
            && common.story_board.is_some()
            && view.feedback.fallback_ready(ActionTag::StoryContinue)
        {
            common.story_safe_retry = true;
        }
        // A receipt may correct the ledger between Continue and the verified return.
        if frame.page == PageId::StorageList || self.common.storage_disposition().is_some() {
            let status = self.goals.status();
            if self.goals.has_required_goals() {
                common.storage.required_status = Some(status);
                common.storage.qualified = status == GoalStatus::Collected;
            } else {
                common.storage.qualified |= status == GoalStatus::Collected;
            }
        }
        if matches!(
            frame.page,
            PageId::StorageList | PageId::CollapseNotice | PageId::Waypoint50 | PageId::Clinic
        ) {
            common.storage.owned_run = self.entry.owns_storage();
        }
        if frame.page == PageId::StorageList {
            common.storage.season_return |= config.entry.chapter == crate::entry::Chapter::Season
                && config.entry.track_full_flow
                && self.common.flow.result;
            if !common.storage.qualified
                && !self.goals.required_pending()
                && season_config.desire_preferences()
                && self.common.flow.boss
                && self.common.flow.cleared
                && self.common.flow.result
            {
                common.storage.season_preferences_only = true;
            }
        }
        if on_notice {
            let owner = view
                .feedback
                .notice_owner(self.rewards.cards.removal_submitted());
            common.notice.kind = common.notice.kind.classify(readback, owner);
        }
        common
    }

    fn route_evidence(&self, view: &DecisionFrame<'_>) -> RouteObservation {
        let frame = view.context.frame;
        let config = view.config;
        let original = view.input.original;
        let mut route = original.route.clone();
        // Only this frame's modal can authorize a shop refresh.
        route.shop.refresh_modal = None;
        let escaping = self.common.escape_requested;
        route.map_signals.must_leave |= escaping;
        route.safety.escaping |= escaping;
        route.shop.escaping |= escaping;
        route.event.escaping |= escaping;
        route.shop.no_removal_preset |= self.rewards.cards.no_removal_preset();
        if matches!(frame.page, PageId::Route | PageId::Shop | PageId::Safety)
            && !config.routes.event.collecting
        {
            route.card_demand = crate::route_handlers::CardRouteDemand::from_goals(
                self.goals,
                &config.neutral,
                config.run_map(),
                config.run_element(),
            );
        }
        route
    }

    fn decide(
        &mut self,
        view: &DecisionFrame<'_>,
        common: &mut CommonObservation,
        output: &mut FrameOutput,
    ) -> Decision {
        let DecisionFrame {
            context,
            input,
            config,
            season_config,
            ..
        } = *view;
        let original = input.original;
        let frame = context.frame;
        if config.combat.mode.battle_only() {
            // Nothing outside the fight may reach regular game rules. This
            // includes ordinary dialogs, not just the farm entry points.
            let decision = if frame.page == PageId::Battle && !frame.flags.network_retry {
                self.combat
                    .decide(context, config.combat, common.battle, &original.battle_hand)
            } else {
                self.combat
                    .other_page(context, config.combat)
                    .unwrap_or(RuleDecision::Idle)
            };
            return (DecisionDomain::Battle, decision);
        }
        if frame.page != PageId::Battle && self.combat.active() {
            self.combat.other_page(context, config.combat);
        }
        if config.combat.is_sortie()
            && let Some(decision) =
                self.sortie
                    .decide(context, config.combat.sortie(), &original.sortie)
        {
            return (DecisionDomain::Sortie, decision);
        }
        match self.rewards.cards.finish_departed_removal(context) {
            Some(crate::reward_cards::RemovalSource::Event)
                if self
                    .routes
                    .events
                    .removal()
                    .is_some_and(|request| request.entered) =>
            {
                self.routes.events.clear_removal();
            }
            Some(crate::reward_cards::RemovalSource::Shop) => {
                self.routes.shop.clear_removal_request();
            }
            _ => {}
        }
        let linked = self.routes.last_frame.map(|anchor| anchor.page);
        let mut route = self.route_evidence(view);
        let modal_kind = if let Some(prompt) = &mut output.modal_decision {
            if let Some(decision) = self.modal_priority(view, common, &mut route, prompt) {
                return (DecisionDomain::Modal, decision);
            }
            prompt.kind
        } else {
            ModalKind::Waiting
        };

        let boss_shop_arrival = self
            .routes
            .map
            .next_safety
            .is_some_and(|shop| shop.before_boss && !shop.first_boss)
            || self
                .routes
                .safety
                .shop_arrival()
                .is_some_and(|shop| shop.before_boss && !shop.first_boss);
        let (season, watch_octopus, octopus_exit) =
            self.observe_route_and_season(view, common, &mut route, linked);
        let desire_shop_target = if season_config.season == Season::S4 {
            self.season.desire_shop_target(season_config)
        } else {
            config.recipient.desire_target.as_ref()
        };
        let wants_desire = |product: &GoalName| {
            desire_shop_target.is_some_and(|base| {
                self.goals.wants(crate::GoalKind::Desire, Some(base))
                    && (base == product
                        || (season_config.season == Season::S4
                            && self.season.s4.shop_material(base, product)))
            })
        };
        if frame.page == PageId::Shop {
            route.shop.match_names(
                &original.shop_item_names,
                self.goals,
                wants_desire,
                &config.equipment,
            );
        }
        let desire_product = if frame.page == PageId::CardRecipient && frame.subtype == Some(2) {
            self.routes
                .shop
                .planned_name()
                .or(original.recipient.desire_title.as_ref())
                .filter(|name| wants_desire(name))
                .cloned()
        } else {
            None
        };
        let reward_frame = view.rewards(self.goals, self.routes, self.common, watch_octopus);
        let (cards, detail) = self.rewards.prepare_cards(
            &reward_frame,
            linked,
            input.readback.removal_modal,
            season_config.s1.copies,
            &mut output.rewards,
        );
        let detail_owned = detail.is_some();
        if detail_owned {
            common.detail_override = detail;
        }
        if let Some(decision) = self.common_priority(view, common) {
            let domain = if detail_owned {
                DecisionDomain::Reward
            } else if input.modal_page || frame.flags.network_retry {
                DecisionDomain::Modal
            } else {
                DecisionDomain::Common
            };
            return (domain, decision);
        }
        if modal_kind == ModalKind::BusinessBlocked {
            let reward_frame = view.rewards(self.goals, self.routes, self.common, watch_octopus);
            let decision = self
                .rewards
                .decide_cards(&reward_frame, &cards, &mut output.rewards)
                .unwrap_or_else(|| {
                    modal::decide(modal_kind, context, &common.modal, config.common.reconnect)
                });
            return (DecisionDomain::Modal, decision);
        }
        if let Some(decision) = self.decide_escape(view, common, &route, octopus_exit) {
            return (DecisionDomain::Common, decision);
        }
        if let Some(decision) = self.decide_entry(view, output) {
            return decision;
        }
        if let Some(decision) = self.manual_takeover(view, &season, boss_shop_arrival) {
            return decision;
        }

        if let Some(decision) = self.decide_rewards_and_season(
            view,
            &cards,
            &season,
            watch_octopus,
            desire_product.as_ref().or(desire_shop_target),
            output,
        ) {
            return decision;
        }
        if let Some(decision) = self.decide_route(
            view,
            &mut route,
            &season,
            desire_shop_target.is_some(),
            output,
        ) {
            return (DecisionDomain::Route, decision);
        }
        self.finish_decision(view, common, modal_kind, output)
    }

    fn manual_takeover(
        &mut self,
        view: &DecisionFrame<'_>,
        season: &SeasonEvidence,
        boss_shop_arrival: bool,
    ) -> Option<Decision> {
        let frame = view.context.frame;
        let config = view.config;
        let rules = view.input.original;
        // Hand off a verified damaged cultivation save so the player can
        // decide how to keep or treat it.
        if frame.page == PageId::CollapseNotice
            && self.entry.owns_storage()
            && self.common.cultivation_collapsed()
            && self.common.storage_disposition()
                == Some(crate::rules_common::StorageDisposition::Keep)
            && self.goals.all_targets_verified()
        {
            self.common.hand_off_collapse();
            return Some((
                DecisionDomain::Common,
                RuleDecision::Hold(crate::PauseReason::QualifiedCollapse),
            ));
        }
        if frame.page == PageId::Shop {
            self.takeovers.in_s5_final_shop |= rules.route.floor
                == Some(FloorProgress::BeforeFinalBoss)
                || boss_shop_arrival
                    && matches!(
                        season.floor,
                        Some(
                            FloorProgress::Second
                                | FloorProgress::Third
                                | FloorProgress::BeforeFinalBoss
                        )
                    );
        } else if !frame.is_interrupt()
            && !matches!(
                frame.page,
                PageId::CardRecipient | PageId::EquipmentRecipient | PageId::Removal
            )
        {
            self.takeovers.in_s5_final_shop = false;
        }
        if season.escaping
            || season.blocked_transaction
            || view.context.has_suspended
            || view.season_config.collecting
        {
            return None;
        }
        if config.octopus.pause_on_target && !self.takeovers.octopus {
            let rewards = match frame.page {
                PageId::EquipmentOffer => rules.equipment.offer.as_slice(),
                PageId::EquipmentRecipient if frame.subtype.unwrap_or_default() == 0 => {
                    std::slice::from_ref(&rules.equipment.recipient)
                }
                _ => &[],
            };
            if rewards.iter().any(|reward| {
                crate::octopus::target_octopus_reward(reward, self.goals, &config.equipment)
            }) {
                self.takeovers.octopus = true;
                return Some((
                    DecisionDomain::Reward,
                    RuleDecision::Hold(crate::PauseReason::OctopusTargetFound),
                ));
            }
        }
        if frame.page == PageId::Shop
            && view.season_config.final_shop_takeover()
            && !self.takeovers.s5_final_shop
            && self.goals.status() == GoalStatus::Collected
            && self.takeovers.in_s5_final_shop
        {
            self.takeovers.s5_final_shop = true;
            return Some((
                DecisionDomain::Season,
                RuleDecision::Hold(crate::PauseReason::S5QualifiedFinalShop),
            ));
        }
        None
    }

    fn modal_priority(
        &mut self,
        view: &DecisionFrame<'_>,
        common: &CommonObservation,
        route: &mut RouteObservation,
        trace: &mut ModalDecisionTrace,
    ) -> Option<RuleDecision> {
        let DecisionFrame {
            context,
            input,
            config,
            ..
        } = *view;
        let FrameInput {
            original,
            cause,
            codex_modal,
            id,
            ..
        } = *input;
        let readback = &input.readback;
        let frame = context.frame;
        let linked = self.routes.last_frame.map(|anchor| anchor.page);
        let meaning = common.modal.ocr_meaning;
        let shop_refresh_trigger = cause == Some(ModalCause::ShopRefresh);
        let paid_refresh_text = meaning == Some(ModalMeaning::PaidShopRefresh);
        let shop_checks = ShopModalChecks {
            linked_page: linked,
            refresh_trigger: shop_refresh_trigger,
            removal_requested: self.routes.shop.removal_requested(),
            card_removal_active: self.rewards.cards.removal_in_progress(),
            removal_modal: readback.removal_modal.is_some(),
            codex_modal: codex_modal.is_some(),
            suspended_action: context.has_suspended,
            paid_refresh_pending: self.routes.shop.payment_pending(),
            free_refresh_pending: self.routes.shop.free_refresh_pending(),
            credits_before: self.routes.shop.refresh_credits_before(),
            refresh_minimum: config.routes.shop.refresh_minimum,
        };
        let credit_blocked = shop_refresh_trigger
            && shop_checks.paid_refresh_pending
            && shop_checks
                .credits_before
                .zip(shop_checks.refresh_minimum)
                .is_some_and(|(balance, minimum)| balance < minimum);
        let shop_owns_confirmation = !credit_blocked
            && shop_checks.owns_confirmation()
            && (!paid_refresh_text || shop_checks.paid_refresh_pending);
        if paid_refresh_text || linked == Some(PageId::Shop) || shop_refresh_trigger {
            trace.shop = Some(shop_checks);
        }
        let confirm = modal::confirm_point(context);
        if shop_owns_confirmation && confirm.is_some() {
            route.shop.refresh_modal = if shop_checks.paid_refresh_pending {
                id.map(ShopRefreshModal::Paid)
            } else if shop_checks.free_refresh_pending {
                confirm.map(ShopRefreshModal::Free)
            } else {
                None
            };
        }
        // A pending request can outlive its page. Only a real confirmation
        // dialog can be refused; the clinic room and fee page own their steps.
        let modal_refusal = if !input.modal_page {
            None
        } else if credit_blocked {
            Some(modal::BusinessRefusal::CreditFloor)
        } else if shop_refresh_trigger && route.shop.refresh_modal.is_none()
            || self.common.clinic_modal_unowned(&config.common)
            || original.cards.flash_unique_warning
            || readback.removal_modal == Some(crate::reward_flow::RemovalModal::MemoryLimit)
            || cause == Some(ModalCause::Meditation)
                && !(frame.page == PageId::NetworkDialog
                    && frame.subtype == Some(0)
                    && route.safety.meditation_dialog_verified
                    && self.routes.safety.meditation_pending())
        {
            Some(modal::BusinessRefusal::UnownedOperation)
        } else {
            None
        };
        let mut modal_kind = modal::classify(
            context,
            &common.modal,
            cause,
            modal_refusal,
            common.extra_reward.dialog,
            input.ocr_trigger,
        );
        if modal_kind == ModalKind::Unknown
            && cause.is_none()
            && let Some(previous) = self.modal_tracker.retry_prompt(context, &common.modal)
        {
            if previous == ModalKind::Unknown {
                trace.reason = "退出弹窗 · 原因=原确认未推进，不再重复授权";
                return Some(RuleDecision::Hold(crate::PauseReason::ActionNeedsUser));
            }
            modal_kind = previous;
        }
        trace.kind = modal_kind;
        trace.reason = modal_kind.reason();
        if matches!(modal_kind, ModalKind::OcrVerified(_)) {
            trace.causal_confirmation = common.modal.ocr_confirm;
        } else if modal_kind == ModalKind::Unknown
            && trace.trigger.as_ref().is_some_and(|trigger| trigger.valid)
        {
            trace.reason = "保守取消 · 原因=正文未核实或属于费用提示";
        }
        if matches!(modal_kind, ModalKind::Direct(_)) {
            if codex_modal == Some(CodexModal::GodNoStorage) {
                trace.reason = "直通确认(免OCR) · 来源=领取神之介入法典";
            }
            trace.causal_confirmation = confirm;
            self.modal_tracker.bind(context);
        }
        if matches!(
            modal_kind,
            ModalKind::Direct(_) | ModalKind::OcrVerified(_) | ModalKind::KnownSettlementPrompt
        ) && let Some(decision) = modal::preference(
            context,
            &common.modal,
            self.common.popup_preference_set(context.visit),
        ) {
            trace.reason = if modal_kind == ModalKind::Direct(ModalCause::Meditation) {
                "直通确认(免OCR) · 来源=冥想 · 先勾选不再显示"
            } else {
                "确认已获准 · 先勾选不再显示"
            };
            return Some(decision);
        }
        if matches!(
            modal_kind,
            ModalKind::Crystal | ModalKind::Reconnect | ModalKind::CreditFloor
        ) {
            return Some(modal::decide(
                modal_kind,
                context,
                &common.modal,
                config.common.reconnect,
            ));
        }
        None
    }

    fn observe_route_and_season(
        &mut self,
        view: &DecisionFrame<'_>,
        common: &mut CommonObservation,
        route: &mut RouteObservation,
        linked: Option<PageId>,
    ) -> (SeasonEvidence, bool, bool) {
        let DecisionFrame {
            context,
            input,
            config,
            season_config,
            ..
        } = *view;
        let frame = context.frame;
        let original = input.original;
        if frame.page == PageId::Event && !config.routes.event.collecting {
            rank_event_cards(
                &mut route.event,
                &config.neutral,
                self.goals,
                self.routes.events.chain(),
            );
        }
        let arrival = self.routes.map.next_safety;
        let floor_before = self.routes.map.progress;
        self.routes.observe(context, route, self.goals);
        if frame.page == PageId::Route
            && linked != Some(PageId::Route)
            && floor_before == Some(FloorProgress::BeforeFirstBoss)
            && route
                .map
                .as_ref()
                .and_then(|map| map.origin())
                .is_some_and(|origin| origin.column() == 1)
        {
            self.routes.map.progress = self.routes.map.progress.max(Some(FloorProgress::Second));
            let _ = self.goals.observe_checkpoint(2.0);
        }
        if let Some(transition) = self.routes.events.take_opening_neutral() {
            self.rewards.cards.observe_opening_card(transition);
        }
        route.event.neutral_opening = self.rewards.cards.opening_card_rarity();
        let mut season = original.season.clone();
        if self.routes.events.selection_active() {
            season.s4.molt_badge = false;
        }
        if context.frame.page == PageId::DesireReward
            && view.feedback.fallback_ready(ActionTag::DesireReturn)
        {
            season.s4.back_ready = false;
        }
        season.floor = season.floor.max(self.routes.map.progress);
        if let Some((visit, reward)) = self.routes.events.take_waypoint() {
            season.s3.waypoint_started = Some(visit.0);
            season.s3.waypoint_reward_verified = Some(reward);
        }
        let wants_octopus = (config.octopus.retry_missing_first_floor
            || config.octopus.retry_missed_target)
            && crate::octopus::wants_octopus(self.goals, &config.equipment);
        let watch_octopus = config.octopus.retry_missing_first_floor
            && wants_octopus
            && self.entry.active_run()
            && !season_config.collecting
            && matches!(
                season.floor,
                Some(FloorProgress::First | FloorProgress::BeforeFirstBoss)
            );
        if season_config.season == Season::S3 {
            let gear = &self.rewards.equipment;
            season.s3.progress_known |= !self.goals.progress_unknown();
            season.s3.floor1_end_shop |= arrival.is_some_and(|arrival| arrival.first_floor_end);
            season.s3.watch_first_floor_octopus |= watch_octopus;
            if gear.first_floor_octopus_seen || watch_octopus && !gear.first_floor_octopus_unread {
                season
                    .s3
                    .octopus_seen
                    .get_or_insert(gear.first_floor_octopus_seen);
            }
        }
        season.escaping |= self.common.escape_requested;
        let octopus_exit = season_config.farming
            && !season_config.collecting
            && self.octopus.observe(
                context,
                config.octopus,
                OctopusEvidence {
                    chapter: config.entry.chapter,
                    floor: season.floor,
                    reached_second_floor: frame.page == PageId::Route
                        && floor_before.is_some_and(|floor| floor < FloorProgress::Second)
                        && season
                            .floor
                            .is_some_and(|floor| floor >= FloorProgress::Second),
                    before_boss_shop: arrival.is_some_and(|arrival| arrival.before_boss)
                        || self
                            .routes
                            .safety
                            .shop_arrival()
                            .is_some_and(|arrival| arrival.before_boss),
                    first_boss_shop: arrival.is_some_and(|arrival| arrival.first_boss)
                        || self
                            .routes
                            .safety
                            .shop_arrival()
                            .is_some_and(|arrival| arrival.first_boss),
                    prior_page: linked,
                    checkpoint: common.checkpoint,
                    waypoint: season.s3.waypoint_started.is_some(),
                    wanted: wants_octopus,
                    entered_run: self.entry.active_run(),
                    first_floor_seen: self.rewards.equipment.first_floor_octopus_seen,
                    first_floor_unread: self.rewards.equipment.first_floor_octopus_unread,
                    miss_reason: self.rewards.equipment.octopus_retry_reason,
                    blocked: season.escaping || season.blocked_transaction || context.has_suspended,
                },
            );
        if octopus_exit && frame.page == PageId::CheckpointNotice {
            common.checkpoint_retry = Some(opening_escape());
        }
        self.season.observe(context, season_config, &season);
        if season_config.season == Season::S4
            && frame.page == PageId::CardRecipient
            && frame.subtype == Some(2)
            && let Some(actor) = season_config.s4.actor
            && let Some(name) = &original.recipient.desire_title
        {
            self.season
                .s4
                .note_recipient(actor, name, original.recipient.desire_available);
        }
        (season, watch_octopus, octopus_exit)
    }

    fn common_priority(
        &mut self,
        view: &DecisionFrame<'_>,
        common: &mut CommonObservation,
    ) -> Option<RuleDecision> {
        let DecisionFrame {
            context, config, ..
        } = *view;
        common.required_goal_unavailable |= required_unavailable(self.goals);
        if let Some(progress) = self.routes.map.progress {
            let tenths = u16::from(progress.tenths());
            self.common.progress_tenths =
                Some(self.common.progress_tenths.unwrap_or_default().max(tenths));
        }
        let priority = decide_common_priority(context, &config.common, common, self.common);
        self.entry.observe(
            context,
            &config.entry,
            run_evidence(self.common, self.goals),
        );
        priority
    }

    fn decide_escape(
        &mut self,
        view: &DecisionFrame<'_>,
        common: &CommonObservation,
        route: &RouteObservation,
        octopus_exit: bool,
    ) -> Option<RuleDecision> {
        let frame = view.context.frame;
        if octopus_exit && matches!(frame.page, PageId::Route | PageId::Safety) {
            return Some(opening_escape());
        }
        if view.feedback.restarting_round && !frame.ends_run() {
            if frame.page == PageId::Escape {
                return Some(RuleDecision::Offer(
                    ActionSpec::input(
                        ActionTag::EscapeConfirm,
                        ESCAPE_CONFIRM,
                        Completion::Departed,
                    )
                    .expect("known escape confirmation"),
                ));
            } else if frame.indicates_run()
                && !frame.is_interrupt()
                && frame.page != PageId::Dice
                && common.escape_menu_visible
            {
                return Some(RuleDecision::Offer(
                    ActionSpec::input(
                        ActionTag::EscapeMenu,
                        ESCAPE_MENU,
                        Completion::Page(PageId::Escape),
                    )
                    .expect("known escape menu"),
                ));
            }
        }
        if self.rewards.cards.opening_restart_reason().is_some()
            && !self.common.escape_requested
            && matches!(frame.page, PageId::Route | PageId::Event | PageId::Safety)
        {
            if route.event.other_transaction_pending {
                return Some(RuleDecision::Idle);
            }
            return Some(opening_escape());
        }
        None
    }

    fn decide_entry(
        &mut self,
        view: &DecisionFrame<'_>,
        output: &mut FrameOutput,
    ) -> Option<Decision> {
        let DecisionFrame {
            context,
            input,
            config,
            ..
        } = *view;
        let FrameInput {
            original,
            codex_modal,
            id,
            ..
        } = *input;
        let frame = context.frame;
        if frame.page == PageId::Formation
            && self.codex_entry_pending.is_some()
            && self.entry.stop.is_none()
        {
            // The next confirmed frame will apply the pending slot before TeamEnter.
            return Some((DecisionDomain::Entry, RuleDecision::Idle));
        }
        // A cold start on Formation has no evidence for the requested codex.
        if frame.page == PageId::Formation
            && config.entry.auto_character.is_some()
            && config.entry.chapter == crate::entry::Chapter::Zero
            && config.entered_codex.is_none()
        {
            self.entry.require_entry_recheck();
        }
        let mut codex = original.codex.clone();
        codex.modal = codex_modal;
        let checked_difficulty = self
            .entry
            .season_detail(&config.entry, &original.entry, context);
        codex.season_detail_verified |= checked_difficulty.is_some();
        codex.season_selected_at = codex.season_selected_at.or(checked_difficulty);
        self.codex.observe_confirmed(context, &codex);
        let before_codex = self.codex.clone();
        let codex_back = self.entry.requires_home()
            && matches!(frame.page, PageId::CodexSystem | PageId::CodexSlot);
        // Finished runs take precedence over preparing the next codex.
        if !codex_back
            && self.entry.stop.is_none()
            && let Some(plan) = self.codex.decide(context, &config.codex, &codex, id)
        {
            let plan = if view.feedback.fallback_ready(ActionTag::CodexEnter)
                && matches!(plan.decision(), RuleDecision::Offer(action) if action.tag() == ActionTag::CodexEnter)
            {
                self.codex.blocked_slot(
                    &config.codex,
                    true,
                    "点击进入后仍停在法典页，请检查当前法典",
                )
            } else {
                plan
            };
            // 同一次详情复核只尝试一次滑动和返回，拒发也不能抹掉已读到的内容。
            if let RuleDecision::Offer(action) = plan.decision()
                && !(frame.page == PageId::CodexSlot
                    && matches!(action.tag(), ActionTag::RecoveryBack | ActionTag::Scroll))
            {
                output.flow_undo = Some(FlowChange::Codex(Box::new(before_codex), action.tag()));
            }
            output.rewards.commit = Some(plan.commit);
            return Some((DecisionDomain::Codex, plan.into_decision()));
        }
        if self.entry.stop.is_none()
            && config.entered_codex.is_some()
            && matches!(
                frame.page,
                PageId::Formation | PageId::NightmarePrompt | PageId::Route | PageId::Battle
            )
            && config.entry.limit_problem(self.goals).is_some()
        {
            return Some((
                DecisionDomain::Entry,
                RuleDecision::Hold(crate::PauseReason::QualifiedPlanUnavailable),
            ));
        }
        let entry_prior = self.entry.clone();
        if let Some(decision) = self.entry.decide(context, &config.entry, &original.entry) {
            if matches!(decision, RuleDecision::Offer(_)) {
                output.flow_undo = Some(FlowChange::Entry(Box::new(entry_prior)));
            }
            return Some((DecisionDomain::Entry, decision));
        }
        None
    }

    fn decide_rewards_and_season(
        &mut self,
        view: &DecisionFrame<'_>,
        cards: &crate::reward_cards::CardsEvidence,
        season: &SeasonEvidence,
        watch_octopus: bool,
        desire_shop_target: Option<&GoalName>,
        output: &mut FrameOutput,
    ) -> Option<Decision> {
        let DecisionFrame {
            context,
            input,
            season_config,
            ..
        } = *view;
        let reward_frame = view.rewards(self.goals, self.routes, self.common, watch_octopus);
        if let Some(decision) = self
            .rewards
            .decide_cards(&reward_frame, cards, &mut output.rewards)
        {
            return Some((DecisionDomain::Reward, decision));
        }
        if let Some(decision) = crate::dice::decide(context, &input.dice) {
            return Some((DecisionDomain::Common, decision));
        }
        let season_policy = (season_config.season == Season::S4).then(|| {
            (
                &season.s4,
                &season_config.s4.target,
                self.season.s4.paid_goal_ready(season_config, &season.s4),
            )
        });
        if let Some(decision) =
            self.rewards
                .decide_desire(&reward_frame, season_policy, &mut output.rewards)
        {
            return Some((DecisionDomain::Reward, decision));
        }
        if let Some(decision) = self.decide_season(view, season, output) {
            return Some(decision);
        }
        let reward_frame = view.rewards(self.goals, self.routes, self.common, watch_octopus);
        if let Some(decision) = self
            .rewards
            .decide_power(&reward_frame, &mut output.rewards)
        {
            return Some((DecisionDomain::Reward, decision));
        }
        if let Some(decision) =
            self.rewards
                .decide_assignment(&reward_frame, desire_shop_target, &mut output.rewards)
        {
            return Some((DecisionDomain::Reward, decision));
        }
        None
    }

    fn decide_season(
        &mut self,
        view: &DecisionFrame<'_>,
        season: &SeasonEvidence,
        output: &mut FrameOutput,
    ) -> Option<Decision> {
        let DecisionFrame {
            context,
            input,
            season_config,
            ..
        } = *view;
        let FrameInput { original, id, .. } = *input;
        let frame = context.frame;
        let before_season = self.season.clone();
        if frame.page == PageId::ExpandedMap
            && !season.blocked_transaction
            && let Some(decision) = if original.route.survey_node_details {
                self.route_survey.node_details(context)
            } else {
                self.route_survey.expanded(
                    context,
                    original.route.survey_view.as_ref(),
                    season.s1.expanded_controls_verified,
                )
            }
        {
            return Some((DecisionDomain::Route, decision));
        }
        if frame.page == PageId::Event
            && frame.is_complete()
            && let Some(layout @ 1..=3) = frame.subtype
            && season_config.season == Season::S5
            && matches!(season_config.event_season, Season::Unspecified | Season::S5)
            && !season_config.collecting
            && !season.blocked_transaction
            && !season.escaping
            && !self.season.s5.child_selection_active()
        {
            let bonus = season.s5.event_bonus;
            let prior = bonus.map(|_| RouteDomain::Event.capture(self.routes));
            if let Some(decision) =
                self.routes
                    .events
                    .scene_bonus(context, &original.route.event, bonus)
            {
                if matches!(decision, RuleDecision::Offer(_)) {
                    output.route_undo = prior;
                }
                return Some((DecisionDomain::Route, decision));
            }
            if season.s5.child_title
                && self.routes.events.has_pending_or_preferred_choice(
                    &view.config.routes.event,
                    &original.route.event,
                    usize::from(layout),
                )
            {
                // Let the event controller select or confirm the player's verified choice.
                return None;
            }
        }
        if let Some(plan) = self
            .season
            .decide(context, season_config, season, self.goals, id)
        {
            if matches!(plan.decision(), RuleDecision::Offer(_)) {
                output.flow_undo = Some(FlowChange::Season(Box::new(before_season)));
            }
            output.rewards.commit = Some(plan.commit);
            return Some((DecisionDomain::Season, plan.into_decision()));
        }
        None
    }

    fn decide_route(
        &mut self,
        view: &DecisionFrame<'_>,
        route: &mut RouteObservation,
        season: &SeasonEvidence,
        wants_desire: bool,
        output: &mut FrameOutput,
    ) -> Option<RuleDecision> {
        let DecisionFrame {
            context,
            input,
            config,
            season_config,
            ..
        } = *view;
        let frame = context.frame;
        let id = input.id;
        let mut route_cfg = config.routes.clone();
        route_cfg.event.s3_event_gear_first = config.prioritize_s3_event_gear();
        route.declaration_opportunity = frame.page == PageId::Route
            && !route_cfg.event.collecting
            && route_cfg.event.enabled
            && route_cfg.gear_profiles.wants_opening_declaration(
                config.run_map(),
                self.routes.map.progress,
                self.goals,
                route_cfg.event.s3_event_gear_first,
            );
        // S5 的天幕事件「前往更深处」有具名奖励。零式带 S5 要素不等同于天幕。
        if frame.page == PageId::Route
            && config.run_season() == Season::S5
            && config.run_map().map_or(
                config.entry.chapter == crate::entry::Chapter::Season,
                |map| map == "天幕",
            )
        {
            let target = crate::GoalName::from("凝结的光辉残片");
            if self
                .goals
                .gear_priority(crate::GearSlot::Weapon, &target)
                .is_some()
            {
                route_cfg
                    .gear_profiles
                    .add_event_source(crate::GearSlot::Weapon, target);
            }
        }
        route_cfg.shop.desire_target = wants_desire;
        self.season.configure_route(
            context,
            season_config,
            season,
            self.goals,
            &mut route_cfg,
            route,
        );
        if season_config.season == Season::S3
            && !season.escaping
            && matches!(frame.page, PageId::Route | PageId::Safety)
            && matches!(
                self.season.s3.review(),
                Some(crate::season_s3::GateReview::Waiting(..))
            )
        {
            return Some(RuleDecision::Idle);
        }
        route.map_signals.apply_custom_weights(&route_cfg.map);
        let s1_taboo = season_config.s1.taboo_target.is_some() && season_config.s1_events();
        if frame.page == PageId::Route
            && !config.disable_route_survey
            && route.survey_enabled
            && route_cfg.map.farming
            && !route_cfg.event.collecting
            && !s1_taboo
            && !season.escaping
            && !season.blocked_transaction
            && let Some(map) = route.map.as_ref()
        {
            let needs = self.routes.route_needs(&route_cfg, route, self.goals);
            let opening =
                self.routes.map.opening || map.origin().is_some_and(|point| point.column() == 4);
            let weights = route.map_signals.override_weights.unwrap_or_else(|| {
                crate::route_map::route_weights(&needs, &route_cfg.map, opening)
            });
            if let Some(decision) = self.route_survey.compact(
                context,
                map,
                season.s1.preview_control,
                weights,
                &mut route.map_signals,
                route_cfg.map.capture_event_titles,
            ) {
                return Some(decision);
            }
        }
        let prior =
            RouteDomain::from_scene(frame.page, route).map(|domain| domain.capture(self.routes));
        let decision = self
            .routes
            .event_is_ready(context)
            .then(|| {
                self.routes
                    .events
                    .decide_treasury(context, &route_cfg.event, &route.event, id)
            })
            .flatten()
            .map(crate::reward_flow::RewardPlan::into_decision)
            .or_else(|| {
                self.routes
                    .decide_observed(context, &route_cfg, route, self.goals)
            });
        if let Some(decision) = decision {
            if let RuleDecision::Offer(spec) = &decision {
                if spec.tag() == ActionTag::EscapeMenu && frame.page == PageId::Route {
                    output.route_exit = if route.map_signals.abort_first_floor {
                        Some("S3 首层刻印未达标")
                    } else if !route_cfg.map.full_flow
                        && self
                            .routes
                            .map
                            .progress
                            .zip(route_cfg.map.finish_at)
                            .is_some_and(|(now, end)| now >= end)
                    {
                        Some("检查点达限")
                    } else if route.map_signals.required_goal_unavailable
                        || required_unavailable(self.goals)
                    {
                        Some("必达目标已无法取得")
                    } else {
                        None
                    };
                } else if spec.tag() == ActionTag::EscapeMenu
                    && frame.page == PageId::Event
                    && !route.event.escaping
                    && route.event.opening_remove_two(&route_cfg.event)
                {
                    output.route_exit = Some("开局未出现删两张选项");
                }
                output.route_undo = prior;
            }
            return Some(decision);
        }
        None
    }

    fn finish_decision(
        &mut self,
        view: &DecisionFrame<'_>,
        common: &CommonObservation,
        modal_kind: ModalKind,
        output: &mut FrameOutput,
    ) -> Decision {
        let DecisionFrame {
            context,
            input,
            config,
            ..
        } = *view;
        let frame = context.frame;
        if frame.page == PageId::Battle && config.combat.needs_probes() {
            // Preserve the existing opt-in opening-card exit. Otherwise combat
            // is the only domain allowed to act on this confirmed battle frame.
            if config.combat.mode == crate::combat::TaskMode::Farm
                && let Some(RuleDecision::Offer(spec)) =
                    decide_common_after_priority(context, &config.common, common, self.common)
                && spec.tag == ActionTag::EscapeMenu
            {
                return (DecisionDomain::Common, RuleDecision::Offer(spec));
            }
            return (
                DecisionDomain::Battle,
                self.combat.decide(
                    context,
                    config.combat,
                    common.battle,
                    &input.original.battle_hand,
                ),
            );
        }
        if input.modal_page {
            return (
                DecisionDomain::Modal,
                modal::decide(modal_kind, context, &common.modal, config.common.reconnect),
            );
        }
        if input.on_notice {
            let notice = self
                .common
                .notice_decision(context, &common.notice, config.common.debug);
            output.notice_reason = Some(notice.reason());
            return (DecisionDomain::Notice, notice.into_rule());
        }
        let decision = decide_common_after_priority(context, &config.common, common, self.common)
            .unwrap_or(RuleDecision::Idle);
        if frame.page == PageId::CheckpointNotice {
            let tenths = self.common.highest_checkpoint_tenths;
            let progress = match tenths {
                10 => Some(FloorProgress::First),
                20 => Some(FloorProgress::Second),
                30 => Some(FloorProgress::Third),
                40 | 50 => Some(FloorProgress::Finished),
                _ => None,
            };
            if let Some(progress) = progress {
                self.routes.map.progress = self.routes.map.progress.max(Some(progress));
                let _ = self.goals.observe_checkpoint(f64::from(tenths) / 10.0);
            }
        }
        (DecisionDomain::Common, decision)
    }
}
