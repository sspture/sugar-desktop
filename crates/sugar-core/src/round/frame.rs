//! Normalize before confirmation, then finish the engine's actual step.
use super::*;
use crate::reward_flow::{FreeGearSelection, VerifiedReward};

pub(super) struct FrameInput<'a> {
    pub(super) frame: FrameSnapshot,
    pub(super) original: &'a RoundObservation,
    pub(super) dice: DiceEvidence,
    pub(super) cause: Option<ModalCause>,
    pub(super) ocr_trigger: Option<ActionTag>,
    pub(super) codex_modal: Option<CodexModal>,
    pub(super) modal_page: bool,
    pub(super) on_notice: bool,
    pub(super) readback: RewardReadback,
    pub(super) id: Option<TransactionId>,
}

#[derive(Default)]
pub(super) struct FrameOutput {
    pub(super) prepared: Option<(crate::RuleContext, CommonObservation)>,
    pub(super) route_undo: Option<RouteChange>,
    pub(super) flow_undo: Option<FlowChange>,
    pub(super) rewards: RewardEffects,
    pub(super) equipped_mask: Option<Result<bool, GoalError>>,
    pub(super) began_new_run: bool,
    pub(super) route_exit: Option<&'static str>,
    pub(super) modal_decision: Option<ModalDecisionTrace>,
    pub(super) notice_reason: Option<&'static str>,
    pub(super) domain: DecisionDomain,
}

impl Round {
    /// Only the active survey can supersede a weak, opposite-orientation dialog.
    pub fn correct_survey_dialog(&self, frame: &mut FrameSnapshot, obs: &RoundObservation) -> bool {
        if frame.page != PageId::NetworkDialog
            || frame.subtype != Some(0)
            || !self.route_survey.observes_expanded()
            || obs.route.survey_view.is_none()
            || obs.route.survey_node_details
            || !frame.is_complete()
            || frame.flags.network_retry
            || frame.flags.overlay_incomplete
            || frame.flags.crystal_spend.is_some()
            || obs.crystal_spend.is_some()
            // On an expanded map the weak dialog crop can read a lone node number.
            || obs.dialog_ocr_lines.iter().any(|line| {
                line.chars()
                    .any(|c| !c.is_ascii_digit() && !c.is_whitespace())
            })
            || obs.common.modal.safe_cancel.is_some()
        {
            return false;
        }
        frame.page = PageId::ExpandedMap;
        frame.subtype = None;
        frame.rotation = obs.season.s1.expanded_rotation.or(frame.rotation);
        true
    }

    pub(super) fn prepare_frame<'a>(
        &mut self,
        now_ms: u64,
        mut frame: FrameSnapshot,
        original: &'a RoundObservation,
    ) -> (FrameInput<'a>, FrameOutput) {
        self.correct_survey_dialog(&mut frame, original);
        let mut dice = original.dice;
        dice.linked_dice |= self
            .routes
            .last_frame
            .is_some_and(|anchor| anchor.page == PageId::Dice);
        frame = original.season.normalize(dice.normalize(frame));
        frame.flags.rest_finished = frame.page == PageId::Safety
            && original.route.safety.rest_unavailable == Some(true)
            && original.route.safety.exit_ready;
        frame.flags.nightmare_retry_ready = frame.page == PageId::NightmarePrompt
            && original.entry.nightmare_confirm_ready
            && !frame.flags.blank_flash;
        if frame.page == PageId::Unknown
            && self.route_survey.observes_expanded()
            && original.season.s1.expanded_controls_verified
            && !frame.flags.network_retry
            && !frame.flags.overlay_incomplete
        {
            frame.page = PageId::ExpandedMap;
            frame.quality = crate::FrameQuality::Known;
            frame.rotation = original.season.s1.expanded_rotation.or(frame.rotation);
        }
        if matches!(frame.page, PageId::Unknown | PageId::NetworkDialog) {
            frame.flags.route_survey_exit = self
                .route_survey
                .release_if_unclassified(now_ms, self.config.disable_route_survey)
                && frame.page == PageId::Unknown;
        }
        frame.flags.crystal_spend = frame
            .flags
            .crystal_spend
            .or(original.crystal_spend)
            .or_else(|| dice.crystal_spend(frame));
        if self.config.combat.is_sortie() && frame.flags.crystal_spend.is_none() {
            frame = original.sortie.normalize(frame);
        }
        frame.flags.blank_flash |= original.cards.flash_blank_candidate
            && matches!(frame.page, PageId::FlashEffect | PageId::FlashEffectNext);
        original.route.normalize_treasury(&mut frame);
        let source = self.engine.business_page();
        self.modal_tracker
            .observe_prompt(frame, &mut self.engine, &original.common.modal);
        let mut modal_page = matches!(frame.page, PageId::Confirmation | PageId::NetworkDialog);
        // A recognized codex observation can identify an otherwise unknown panel.
        let cause = if modal_page
            || frame.flags.network_retry
            || original.codex.modal == Some(CodexModal::Observation)
        {
            self.modal_tracker.cause(now_ms, &self.engine)
        } else {
            None
        };
        let meaning = original.common.modal.ocr_meaning;
        let confirmation = frame.is_confirmation_dialog();
        let codex_modal = match (cause, confirmation, original.codex.modal) {
            (Some(ModalCause::CodexObservation), true, _)
            | (Some(ModalCause::CodexObservation), false, Some(CodexModal::Observation)) => {
                Some(CodexModal::Observation)
            }
            (Some(ModalCause::CodexClaim), true, evidence)
                if self.codex.god_claim_pending()
                    || evidence == Some(CodexModal::GodNoStorage)
                    || meaning == Some(modal::ModalMeaning::CodexGod) =>
            {
                Some(CodexModal::GodNoStorage)
            }
            _ => None,
        };
        if codex_modal == Some(CodexModal::Observation)
            && self.codex.observation_pending()
            && frame.page == PageId::Unknown
            && !frame.flags.network_retry
            && !frame.flags.overlay_incomplete
        {
            frame.page = PageId::NetworkDialog;
            frame.quality = crate::FrameQuality::Known;
            modal_page = true;
        }
        let ocr_trigger = if modal_page && cause.is_none() {
            self.modal_tracker.ocr_trigger(now_ms, &self.engine)
        } else {
            None
        };
        let modal_decision =
            (modal_page || frame.flags.crystal_spend.is_some() || frame.flags.network_retry)
                .then(|| self.modal_tracker.trace(now_ms, &self.engine, meaning));
        let on_notice = matches!(frame.page, PageId::Notice | PageId::ItemReceipt);
        let notice_reason = on_notice.then_some("等待通知核对 · 画面或前一个动作尚未核实");
        frame.board = frame
            .board
            .or_else(|| original.codex.source_board(frame.page));
        let shelf_fingerprint = |stock| {
            loop_fingerprint((
                stock,
                original.route.shop.free_remaining,
                original.route.shop.credits,
            ))
        };
        if frame.page == PageId::Shop {
            frame.flags.shop_loop_art = original.route.shop.shelf_art.map(shelf_fingerprint);
        }
        frame.flags.loop_fingerprint = (match frame.page {
            PageId::Confirmation | PageId::NetworkDialog => original
                .common
                .modal
                .ocr_body_fingerprint
                .or_else(|| {
                    cause.map(|cause| loop_fingerprint(("owned confirmation", source, cause)))
                })
                .or(frame.flags.loop_fingerprint)
                .or_else(|| {
                    frame
                        .is_confirmation_dialog()
                        .then(|| crate::page_loop::dialog_fingerprint(frame))
                }),
            PageId::Shop => original.route.shop.stock.map(shelf_fingerprint),
            PageId::CardOffer | PageId::TrainingCard => {
                let titles = original.cards.offered.each_ref().map(|card| match card {
                    crate::reward_cards::CardIdentity::Named(name) => Some(name.as_str()),
                    _ => None,
                });
                titles
                    .iter()
                    .all(Option::is_some)
                    .then(|| loop_fingerprint(titles))
            }
            _ => None,
        })
        .or(frame.flags.loop_fingerprint);
        if frame.page == PageId::ExplorationResult {
            use crate::rules_common::ResultButton;
            match original.common.result_button {
                Some(ResultButton::Obscured) => frame.flags.overlay_incomplete = true,
                Some(button) => frame.board = Some(BoardFingerprint(button as u64)),
                None => {}
            }
        }
        if frame.board.is_none() {
            frame.board = match frame.page {
                // Refresh replaces the candidates without leaving the page. A
                // loading row, price or late engraving is not a new pair.
                PageId::EquipmentOffer if self.config.equipment.octopus_retry => {
                    let previous = self.engine.confirmed_board(frame);
                    let [a, b] = original.equipment.offer.each_ref().map(|row| {
                        row.known_name()
                            .map(|n| crate::reward_equipment::canonical(&self.config.equipment, n))
                    });
                    // Acquiring the first title on a partial board doesn't start a new visit.
                    if previous.is_none() && self.engine.current_page() == Some(frame.page) {
                        None
                    } else {
                        a.zip(b)
                            .map(|pair| BoardFingerprint(loop_fingerprint(pair)))
                            .or(previous)
                    }
                }
                PageId::Story => original.common.story_board,
                PageId::Settlement => original
                    .common
                    .settlement_row
                    .map(|row| BoardFingerprint(u64::from(row))),
                PageId::Event => original.route.event.board.or_else(|| {
                    original.route.event.treasury.map(|treasury| {
                        BoardFingerprint(match treasury.layout {
                            crate::reward_flow::TreasuryLayout::Live => 0x7472656173757279,
                            crate::reward_flow::TreasuryLayout::Legacy => 0x7472656173757278,
                        })
                    })
                }),
                PageId::DesireReward => original
                    .desire_shop
                    .stage
                    .map(|stage| BoardFingerprint(0x4445534952450000 + stage as u64)),
                PageId::Formation => {
                    original
                        .entry
                        .mode
                        .zip(original.entry.mode_phase)
                        .map(|(mode, phase)| {
                            BoardFingerprint(
                                0x7465_616d_0000_0000 + u64::from(phase) * 2 + mode as u64,
                            )
                        })
                }
                PageId::Battle => original.common.battle.enemy_info.map(|info| {
                    let needs_declaration = original
                        .common
                        .battle
                        .declaration_sample
                        .or(original.common.battle.declaration_needed)
                        .unwrap_or(false);
                    BoardFingerprint(if info {
                        1
                    } else if needs_declaration {
                        2
                    } else {
                        0
                    })
                }),
                _ => None,
            };
        }
        let shop_receipt = (now_ms >= self.engine.now_ms())
            .then(|| self.routes.receipt(frame, &original.route))
            .flatten();
        if frame
            .receipt
            .is_some_and(|receipt| receipt.action == crate::ActionTag::ShopRefreshConfirm)
        {
            frame.receipt = None;
        }
        if frame.receipt.is_none() {
            frame.receipt = self
                .common
                .receipt_evidence(frame, &original.common)
                .or(shop_receipt);
        }
        while let Some(next) = self.next_transaction
            && self.engine.transaction_spent(TransactionId(next))
        {
            self.next_transaction = next.checked_add(1);
        }
        let id = self.next_transaction.map(TransactionId);
        let mut readback = original.reward_readback.clone();
        readback.merge(&original.cards.readback);
        readback.merge(&original.recipient.readback);
        let listed_name = |slot, name: &crate::GoalName| {
            self.config
                .equipment
                .listed_gear(&self.goals, name)
                .filter(|(listed_slot, _, _)| Some(*listed_slot) == slot)
                .map_or_else(|| name.clone(), |(_, _, id)| id.clone())
        };
        if self.engine.expects_free_equipment() {
            if let Some((slot, name)) = readback.purchase_gear.as_mut() {
                *name = listed_name(Some(*slot), name);
            }
            if frame.page == PageId::EquipmentRecipient && frame.subtype != Some(1) {
                let detail = &original.equipment.recipient;
                let mut lit = [
                    crate::GoalActor::Top,
                    crate::GoalActor::Middle,
                    crate::GoalActor::Bottom,
                ]
                .into_iter()
                .zip(original.recipient.selected)
                .filter_map(|(actor, selected)| (selected == Some(true)).then_some(actor));
                let actor = lit.next().filter(|_| lit.next().is_none());
                readback.free_gear_selection = Some(FreeGearSelection {
                    slot: detail.slot,
                    name: detail
                        .known_name()
                        .map(|name| listed_name(detail.slot, name)),
                    actor,
                });
            }
        }
        if cause == Some(ModalCause::RemovalSkip) && modal_page {
            readback.removal_modal = Some(crate::reward_flow::RemovalModal::Skip);
        } else if source != Some(PageId::Removal)
            || readback.removal_modal == Some(crate::reward_flow::RemovalModal::Skip)
        {
            readback.removal_modal = None;
        }
        readback.desire_stage_verified |= original.desire_shop.stage.is_some()
            || matches!(
                original.season.s4.stage,
                Some(
                    crate::season_s4::DesireStage::Inherit | crate::season_s4::DesireStage::Receipt
                )
            );
        readback.merge(&self.rewards.power.readback(frame, &original.power));
        if frame.page == PageId::DesireReward
            && original.season.s4.stage == Some(crate::season_s4::DesireStage::Receipt)
            && let Some(card) = &original.season.s4.receipt
        {
            readback.desire_receipt = self.config.season.s4.target.receipt_match(card);
        }
        readback.treasury = original.route.event.treasury;
        readback.codex_modal = codex_modal;
        (
            FrameInput {
                frame,
                original,
                dice,
                cause,
                ocr_trigger,
                codex_modal,
                modal_page,
                on_notice,
                readback,
                id,
            },
            FrameOutput {
                modal_decision,
                notice_reason,
                ..Default::default()
            },
        )
    }

    pub(super) fn recover_in_round(&mut self, frame: FrameSnapshot, step: &mut EngineStep) {
        let EngineStep::Recover(intent) = *step else {
            return;
        };
        let Some(ticket) = intent.ticket else {
            return;
        };
        if !self.restart_round_on_stall || frame.ends_run() {
            return;
        }
        // A missing frame can bypass the escape menu and go straight to the host.
        if self.protect_qualified_on_stall
            && self.engine.mode() == crate::RunMode::Formal
            && self.engine.in_run()
            && self.goals.qualified_for_stall_protection()
        {
            self.modal_tracker.pause();
            *step = self.engine.hold(crate::PauseReason::QualifiedStall);
            return;
        }
        let can_try_back = frame.page == PageId::Unknown
            && frame.motion.is_some()
            && !frame.flags.network_retry
            && !frame.flags.overlay_incomplete
            && !frame.flags.blank_flash;
        let stalled = (!self.common.escape_requested).then_some(frame);
        if (can_try_back
            || frame.is_complete() && (frame.indicates_run() || frame.is_confirmation_dialog()))
            && let Some(local) = self
                .engine
                .begin_round_restart(ticket, can_try_back, stalled)
        {
            self.modal_tracker.pause();
            *step = local;
        }
    }

    pub(super) fn finish_frame(
        &mut self,
        input: FrameInput<'_>,
        output: FrameOutput,
        step: EngineStep,
        facts: Option<VerifiedReward>,
    ) -> RoundStep {
        let FrameInput {
            frame,
            original,
            readback,
            on_notice,
            ..
        } = input;
        let FrameOutput {
            prepared,
            route_undo: undo,
            flow_undo,
            mut rewards,
            equipped_mask,
            began_new_run,
            route_exit,
            mut modal_decision,
            mut notice_reason,
            mut domain,
        } = output;
        // 进入后等待切页时不会再调用选槽规则，但同槽同图仍可补齐首击漏读的要素。
        let codex = &original.codex;
        if frame.page == PageId::CodexSlot
            && let Some(pending) = self.codex_entry_pending.as_mut()
            && frame.sequence > pending.sequence
            && frame.is_complete()
            && !frame.flags.network_retry
            && !frame.flags.blank_flash
            && self.engine.current_page() == Some(frame.page)
            && !matches!(step, EngineStep::Wait(crate::WaitReason::StaleInput))
            && codex.slot_empty == Some(false)
            && pending.slot.is_some()
            && pending.slot == codex.selected_slot
            && pending.details.map.is_some()
            && pending.details.map == codex.slot_details.map
        {
            pending.details.element = pending.details.element.or(codex.slot_details.element);
        }
        let mut grants: Vec<_> = equipped_mask.into_iter().collect();
        match &step {
            EngineStep::Act(intent) => {
                self.route_survey.dispatched(intent);
                if let Some((ctx, common)) = prepared {
                    self.record_dispatch(intent, &ctx, &common, undo);
                    if intent.action == crate::ActionTag::DismissModal
                        && let Some(trace) = &modal_decision
                    {
                        self.modal_tracker.record_confirmation(
                            intent,
                            &ctx,
                            &common.modal,
                            trace.kind,
                        );
                    }
                    if intent.action == crate::ActionTag::ShopOpen {
                        self.routes.shop.record_name(&original.shop_item_names);
                    }
                    if intent.action == crate::ActionTag::TeamEnter {
                        self.remembered_entry = Some(RememberedEntry::from_round(self));
                        self.team_start = Some((intent.attempt, ctx.frame.sequence));
                    }
                    if intent.action == crate::ActionTag::EscapeMenu {
                        if let Some(transition) = self.routes.events.take_opening_neutral() {
                            self.rewards.cards.observe_opening_card(transition);
                        }
                        if let Some(reason) = self.rewards.cards.opening_restart_reason() {
                            self.common.withdrawal_reason.get_or_insert(reason);
                        }
                        self.common.withdrawal_reason =
                            crate::strategy::pending_exit_reason(self).or(route_exit);
                    }
                    if intent.action == crate::ActionTag::DismissModal
                        && modal_decision.as_ref().is_some_and(|trace| {
                            trace.kind == ModalKind::Direct(ModalCause::Continue)
                                && trace.trigger.as_ref().is_some_and(|t| {
                                    t.action == crate::ActionTag::EscapeConfirm && t.valid
                                })
                        })
                    {
                        // The second dialog can be delayed by the preference checkbox.
                        self.common
                            .record_withdrawal_confirm(intent.attempt, ctx.now_ms);
                    }
                    if intent.action == crate::ActionTag::CodexEnter {
                        // 同一法典的补点若被拒发，不能撤销前一次已发送的进入。
                        self.codex_entry_pending
                            .get_or_insert_with(|| PendingCodexEntry {
                                attempt: intent.attempt,
                                sequence: ctx.frame.sequence,
                                slot: original.codex.selected_slot,
                                details: self.codex.entry_details(&original.codex),
                            });
                        self.entry.accept_verified_team();
                    }
                    if let Some(change) = flow_undo {
                        self.flow_undo.insert(intent.attempt, change);
                    }
                    // An input-only close retry owns no new unverified assignment.
                    if intent.action == ActionTag::DesireReceiptClose
                        && intent.transaction.is_none()
                    {
                        rewards.commit = None;
                    }
                    self.rewards.dispatched(intent.attempt, rewards);
                }
            }
            EngineStep::Collected(receipt) => {
                grants = self.observe_receipt(frame, *receipt, facts, &readback, original);
            }
            _ => {
                if let Some(undo) = undo {
                    undo.restore(&mut self.routes);
                }
                if let Some(change) = flow_undo {
                    change.restore(self);
                }
                self.rewards.rollback(rewards);
            }
        }
        if frame.flags.crystal_spend.is_some()
            && matches!(
                step,
                EngineStep::Act(_)
                    | EngineStep::HoldForUser(
                        crate::PauseReason::CrystalSpendGuard
                            | crate::PauseReason::CrystalSpendGuardBlocked
                    )
            )
        {
            domain = DecisionDomain::Modal;
        } else if on_notice && matches!(step, EngineStep::Collected(_)) {
            domain = DecisionDomain::Notice;
        }
        if began_new_run {
            self.engine.clear_results();
        }
        if let Some(trace) = &mut modal_decision {
            trace.finish(frame, &step);
        }
        if on_notice && matches!(step, EngineStep::Collected(_)) {
            notice_reason = Some("到账核对 · 回执已确认");
        }
        // A submitted removal only owns the first prompt. Leaving the list or
        // closing that prompt must not cancel the engine's late receipt.
        if self.rewards.cards.removal_submitted()
            && (matches!(&step, EngineStep::Act(intent) if intent.action == ActionTag::CloseNotice)
                || frame.page != PageId::Removal
                    && !frame.is_interrupt()
                    && self.engine.current_page() == Some(frame.page))
        {
            self.finish_removal();
        }
        for (token, visit) in self.engine.take_released_inputs() {
            self.release_receipt_input(token, visit);
        }
        for (token, visit) in self.engine.take_expired_receipts() {
            self.clear_receipt_owner(token.transaction, Some((token, visit)), true);
        }
        self.retain_live_attempts();
        let route_page = if frame.flags.route_survey_exit {
            PageId::ExpandedMap
        } else {
            frame.page
        };
        RoundStep {
            route_decision: self.route_survey.decision(route_page).map(|mut decision| {
                decision.season = self.config.run_season();
                decision
            }),
            event_decision: self
                .routes
                .events
                .decision(frame, &original.route.event, &step)
                .map(|mut decision| {
                    decision.annotate_declaration(
                        &step,
                        &original.route.event,
                        &self.config.routes.event,
                        &self.goals,
                        self.config.prioritize_s3_event_gear(),
                    );
                    decision
                }),
            modal_decision,
            notice_reason,
            domain,
            engine: step,
            goals: self.goals.status(),
            grant: grants.first().cloned(),
            grants,
            completed_run: self.entry.stop,
        }
    }

    fn finish_removal(&mut self) {
        self.rewards.cards.finish_removal();
        self.routes.events.clear_removal();
        self.routes.shop.clear_removal_request();
    }

    fn observe_receipt(
        &mut self,
        frame: FrameSnapshot,
        token: ReceiptEvidence,
        facts: Option<VerifiedReward>,
        readback: &RewardReadback,
        original: &RoundObservation,
    ) -> Vec<Result<bool, GoalError>> {
        let receipt = &token;
        let mut grants = Vec::new();
        self.common.record_receipt(*receipt);
        self.season.acknowledge(receipt.action);
        if matches!(
            receipt.action,
            crate::ActionTag::CodexFreeClaim
                | crate::ActionTag::RewardCodexProvisional
                | crate::ActionTag::CodexGodConfirm
        ) && matches!(
            frame.page,
            PageId::CodexSystem | PageId::CodexSlot | PageId::Formation | PageId::StorageList
        ) {
            self.entry.confirmed_codex_reward();
            if self.config.codex.zero_chapter && self.config.codex.checks_codex_entry() {
                if self.entry.active_run() {
                    self.entry.revoke_verified_team();
                } else {
                    self.entry.require_entry_recheck();
                }
            }
        }
        self.rewards.power.ack(*receipt);
        self.routes.acknowledge_receipt(*receipt);
        if receipt.action == crate::ActionTag::TreasuryPickup {
            self.routes.events.acknowledge_treasury(frame);
        }
        if matches!(
            receipt.action,
            crate::ActionTag::RemovalConfirm | crate::ActionTag::RemovalPartialConfirm
        ) && (readback.removal_complete || readback.removal_count.is_some())
        {
            self.finish_removal();
        }
        let managed = facts.is_some();
        if let Some(verified) = facts {
            if let Some(target) = verified.desire_target
                && verified.actor == Some(self.goals.actor())
                && self
                    .config
                    .season
                    .s4
                    .actor
                    .is_none_or(|actor| verified.actor == Some(actor))
            {
                self.rewards.desire_shop.begin(target);
            }
            for (ordinal, fact) in verified.facts.into_iter().enumerate() {
                let opening = match &fact {
                    crate::GoalFact::Card(name)
                        if verified.actor == Some(self.config.recipient.actor)
                            && receipt.action == crate::ActionTag::FreeRewardConfirm
                            && self.rewards.cards.opening_card_held(name) =>
                    {
                        Some(name.clone())
                    }
                    _ => None,
                };
                let granted = self.goals.receive(GoalReceipt {
                    id: format!("sugar:{}:{}", receipt.transaction.0, ordinal).into(),
                    actor: verified.actor,
                    confirmed: true,
                    fact,
                });
                if granted == Ok(true) {
                    self.goals.resolve_assignment(receipt.transaction);
                }
                if let Some(name) = opening.filter(|_| granted == Ok(true)) {
                    self.rewards.cards.confirm_opening_card(&name);
                }
                grants.push(granted);
            }
        }
        if let Some(observed) = &original.grant
            && observed.expected == *receipt
            && !managed
        {
            grants.push(self.goals.receive(observed.fact.clone()));
        }
        if receipt.action == crate::ActionTag::DesireReceiptClose {
            self.season.s4.settle_receipt(
                self.config.run_season_config().as_ref(),
                &self.goals,
                self.rewards.desire_shop.verified_card(),
            );
            self.rewards.desire_shop.clear();
        }
        grants
    }
}
