//! State, context assembly, and delivery effects for reward pages.
use crate::{
    ActionTag, AttemptId, DeliveryReport, Engine, GoalLedger, GoalName, PageId, RuleContext,
    RuleDecision, TransactionId,
    desire_shop::DesireShopState,
    power_handlers::{MemoryAssignment, PowerState},
    reward_cards::{CardsEvidence, CardsState, RemovalRequest, RemovalSource},
    reward_equipment::EquipmentState,
    reward_flow::{RemovalModal, RewardCommit},
    reward_handlers::{
        RecipientShop, RecipientState, RecipientTarget, RecipientTitle, RemovalLock,
    },
    round::{RoundConfig, RoundObservation},
    route_handlers::Routes,
    route_shop::ShopItemKind,
    rules_common::CommonState,
    season_s4::{DesireTarget, S4Evidence},
};
use std::collections::BTreeMap;

pub struct RewardDomain {
    pub cards: CardsState,
    pub equipment: EquipmentState,
    pub recipient: RecipientState,
    pub power: PowerState,
    pub desire_shop: DesireShopState,
    memory_assignment: Option<MemoryAssignment>,
    undo: BTreeMap<AttemptId, RewardChange>,
    commits: BTreeMap<AttemptId, RewardCommit>,
}

impl Default for RewardDomain {
    fn default() -> Self {
        let mut cards = CardsState::default();
        cards.start_round();
        Self {
            cards,
            equipment: EquipmentState::default(),
            recipient: RecipientState::default(),
            power: PowerState::default(),
            desire_shop: DesireShopState::default(),
            memory_assignment: None,
            undo: BTreeMap::new(),
            commits: BTreeMap::new(),
        }
    }
}

enum RewardChange {
    Cards(Box<CardsState>),
    Gear(Box<EquipmentState>),
    Recipient(Box<RecipientState>),
    Power(Box<PowerState>),
    Desire(Box<DesireShopState>),
}

#[derive(Default)]
pub(crate) struct RewardEffects {
    undo: Option<RewardChange>,
    pub(crate) commit: Option<RewardCommit>,
}

pub(crate) struct RewardFrame<'a> {
    pub(crate) ctx: &'a RuleContext,
    pub(crate) original: &'a RoundObservation,
    pub(crate) config: &'a RoundConfig,
    pub(crate) goals: &'a GoalLedger,
    pub(crate) routes: &'a Routes,
    pub(crate) common: &'a CommonState,
    pub(crate) transaction: Option<TransactionId>,
    pub(crate) feedback: crate::engine::RuleFeedback<'a>,
    pub(crate) watch_octopus: bool,
}

impl RewardDomain {
    pub(crate) fn start_round(&mut self) {
        self.cards.start_round();
        self.power = PowerState::default();
        self.equipment = EquipmentState::default();
        self.recipient = RecipientState::default();
        self.desire_shop.clear();
        self.memory_assignment = None;
    }

    pub(crate) fn prepare_cards(
        &mut self,
        frame: &RewardFrame<'_>,
        linked: Option<PageId>,
        removal_modal: Option<RemovalModal>,
        reserved_copies: u8,
        effects: &mut RewardEffects,
    ) -> (CardsEvidence, Option<RuleDecision>) {
        let cards = self.cards_evidence(frame, linked, removal_modal, reserved_copies);
        let page = frame.ctx.frame.page;
        if page == PageId::Formation && linked != Some(PageId::Formation) {
            self.start_round();
        }
        self.power.observe(frame.ctx);
        let detail = if page == PageId::CardDetail {
            self.decide_cards(frame, &cards, effects)
        } else {
            None
        };
        (cards, detail)
    }

    fn cards_evidence(
        &self,
        frame: &RewardFrame<'_>,
        linked: Option<PageId>,
        removal_modal: Option<RemovalModal>,
        reserved_copies: u8,
    ) -> CardsEvidence {
        let RewardFrame {
            ctx,
            original,
            routes,
            goals,
            common,
            ..
        } = frame;
        let evidence = &original.cards;
        let mut cards = evidence.clone();

        if matches!(
            ctx.frame.page,
            PageId::CardOffer | PageId::TrainingCard | PageId::OpeningDestiny
        ) {
            let submit = if ctx.frame.page == PageId::TrainingCard {
                ActionTag::SelectCard
            } else {
                ActionTag::SimpleRewardConfirm
            };
            cards.offer_exhausted = [ActionTag::SkipReward, submit]
                .into_iter()
                .find(|&tag| frame.feedback.fast_retries_exhausted(tag));
        }
        cards.linked_page = linked;
        cards.readback.removal_modal = removal_modal;
        cards.reserved_taboo_copy |= reserved_copies == 2
            && routes.events.confirmed_taboo_copy()
            && goals
                .item(crate::GoalKind::Taboo)
                .is_some_and(|item| item.remaining() == 1);
        cards.meditation |= ctx.frame.page == PageId::FlashList
            && ctx.frame.subtype == Some(1)
            && matches!(linked, Some(PageId::Safety | PageId::FlashList))
            && routes.safety.meditation_attempted();
        cards.escaping |= common.escape_requested;
        cards.opening_card_expected |= common.expect_opening_card;
        cards.removal_request = cards
            .removal_request
            .or_else(|| {
                routes.events.removal().map(|request| RemovalRequest {
                    source: RemovalSource::Event,
                    required: request.required,
                })
            })
            .or_else(|| {
                routes.shop.removal_requested().then_some(RemovalRequest {
                    source: RemovalSource::Shop,
                    required: Some(1),
                })
            });
        cards
    }

    pub(crate) fn decide_cards(
        &mut self,
        frame: &RewardFrame<'_>,
        cards: &CardsEvidence,
        effects: &mut RewardEffects,
    ) -> Option<RuleDecision> {
        let flash_actions: &[ActionTag] = match frame.ctx.frame.page {
            PageId::FlashList => &[
                ActionTag::SkipReward,
                ActionTag::FlashPresetConfirm,
                ActionTag::FlashListRecovery,
                ActionTag::BorrowedFlashSkip,
            ],
            PageId::FlashEffect if self.cards.flash_backdrop(frame.ctx.frame.page, cards) => {
                &[ActionTag::FlashEffectSkip]
            }
            PageId::FlashEffect | PageId::FlashEffectNext => {
                &[ActionTag::FlashEffectSkip, ActionTag::FlashEffectChoose]
            }
            _ => &[],
        };
        if let Some(&tag) = flash_actions
            .iter()
            .find(|&&tag| frame.feedback.fast_retries_exhausted(tag))
        {
            return Some(
                cards
                    .flash_exit(tag == ActionTag::FlashEffectChoose)
                    .into_decision(),
            );
        }
        let prior = self.cards.clone();
        let plan = self.cards.decide(
            frame.ctx,
            &frame.config.cards,
            cards,
            frame.goals,
            frame.transaction,
            frame.feedback,
        )?;
        if matches!(plan.decision(), RuleDecision::Offer(_)) {
            effects.undo = Some(RewardChange::Cards(Box::new(prior)));
        }
        effects.commit = Some(plan.commit);
        Some(plan.into_decision())
    }

    pub(crate) fn decide_desire(
        &mut self,
        frame: &RewardFrame<'_>,
        season_policy: Option<(&S4Evidence, &DesireTarget, bool)>,
        effects: &mut RewardEffects,
    ) -> Option<RuleDecision> {
        if frame.ctx.frame.page == PageId::DesireReward {
            let before = self.desire_shop.clone();
            if let Some(plan) = self.desire_shop.decide_with_season(
                frame.ctx,
                &frame.original.desire_shop,
                frame.transaction,
                season_policy,
            ) {
                if matches!(plan.decision(), RuleDecision::Offer(_)) {
                    effects.undo = Some(RewardChange::Desire(Box::new(before)));
                    effects.commit = Some(plan.commit);
                }
                return Some(plan.into_decision());
            }
        } else if !frame.ctx.frame.is_interrupt() {
            self.desire_shop.clear();
        }
        None
    }

    pub(crate) fn decide_power(
        &mut self,
        frame: &RewardFrame<'_>,
        effects: &mut RewardEffects,
    ) -> Option<RuleDecision> {
        let owns_power = PowerState::owns(frame.ctx.frame.page);
        let prior_power = owns_power.then(|| self.power.clone());
        let mut power = frame.original.power.clone();
        power.escaping |= frame.common.escape_requested || frame.common.expect_opening_card;
        if let Some(plan) = self.power.decide(
            frame.ctx,
            &frame.config.power,
            &power,
            frame.goals,
            frame.transaction,
        ) {
            if matches!(plan.decision(), RuleDecision::Offer(_))
                && let Some(prior) = prior_power
            {
                effects.undo = Some(RewardChange::Power(Box::new(prior)));
            }
            let mut commit = plan.commit;
            commit.workshop_finished =
                frame.ctx.frame.page == PageId::Workshop && self.power.workshop_finished();
            effects.commit = Some(commit);
            return Some(plan.into_decision());
        }
        None
    }

    pub(crate) fn decide_assignment(
        &mut self,
        view: &RewardFrame<'_>,
        desire_shop_target: Option<&GoalName>,
        effects: &mut RewardEffects,
    ) -> Option<RuleDecision> {
        let frame = view.ctx.frame;
        let original = view.original;
        if frame.page != PageId::CardRecipient && !frame.is_interrupt() {
            self.memory_assignment = None;
        }
        if matches!(
            frame.page,
            PageId::CardRecipient
                | PageId::EquipmentRecipient
                | PageId::EquipmentOffer
                | PageId::GearEngraving
        ) {
            let mut recipient = original.recipient.clone();
            let mut recipient_config = view.config.recipient.clone();
            recipient_config.desire_target = desire_shop_target.cloned();
            let mut gear = original.equipment.clone();
            gear.s3_event_gear_first = view.config.prioritize_s3_event_gear();
            if frame.page == PageId::EquipmentRecipient {
                recipient.gear_detail = Some(gear.recipient.clone());
            }
            let prior = view.routes.prior_business();
            recipient.prior_page = recipient.prior_page.or(prior);
            gear.prior_page = gear.prior_page.or(prior);
            gear.watch_first_floor |= view.watch_octopus;
            recipient.escaping |= view.common.escape_requested;
            gear.escaping |= recipient.escaping;
            recipient.expect_opening_card |= view.common.expect_opening_card;
            recipient.free_confirm_failed |=
                view.feedback.fallback_ready(ActionTag::FreeRewardConfirm);
            recipient.route_removal_pending |= view.routes.shop.removal_requested();
            if recipient.event_removal == RemovalLock::None {
                recipient.event_removal =
                    view.routes
                        .events
                        .removal()
                        .map_or(RemovalLock::None, |request| {
                            if request.entered {
                                RemovalLock::Entered
                            } else {
                                RemovalLock::QueuedEvent
                            }
                        });
            }
            recipient.free_gear_fixed_through_removal |= view
                .routes
                .fixed_equipment
                .as_ref()
                .is_some_and(|item| item.through_removal);
            gear.transaction_pending |= recipient.payment_pending
                || recipient.route_removal_pending
                || recipient.event_removal != RemovalLock::None
                    && !recipient.permits_queued_removal(true, frame.subtype == Some(1));
            let choice = view.routes.shop.choice();
            gear.engraving_only_shop |= choice.is_some_and(|choice| choice.engraving_only);
            if frame.page == PageId::CardRecipient
                && frame.subtype == Some(2)
                && recipient.prior_page == Some(PageId::Shop)
            {
                recipient.shop =
                    recipient
                        .shop
                        .or_else(|| match choice.map(|choice| choice.item)? {
                            ShopItemKind::Card => Some(RecipientShop::Card {
                                planned: view.routes.shop.planned_name().cloned(),
                            }),
                            ShopItemKind::Desire => desire_shop_target
                                .cloned()
                                .map(|planned| RecipientShop::Desire { planned }),
                            ShopItemKind::UnreadCard => desire_shop_target
                                .cloned()
                                .filter(|name| recipient.desire_title.as_ref() == Some(name))
                                .map(|planned| RecipientShop::Desire { planned })
                                .or(Some(RecipientShop::Card { planned: None })),
                            ShopItemKind::Gear => None,
                        });
            }
            if frame.page == PageId::CardRecipient && frame.subtype != Some(2) {
                if self.memory_assignment.is_none()
                    && recipient.prior_page == Some(PageId::MemoryOffer)
                {
                    self.memory_assignment = self.power.take_memory_assignment();
                }
                if let Some(memory) = &self.memory_assignment {
                    let target = RecipientTarget::card(
                        memory.actor,
                        memory.fact.clone().into_iter().collect(),
                    );
                    recipient.held_card = Some(match (&memory.fact, &memory.title) {
                        (None, _) => target.with_title(RecipientTitle::PendingMemory),
                        (_, Some(name)) => target.with_title(RecipientTitle::Memory {
                            expected: name.clone(),
                            allow_unread: memory.preset,
                        }),
                        _ => target,
                    });
                } else if let Some(name) = self.cards.held_card()
                    && (self.cards.opening_restart_reason().is_none()
                        || recipient.prior_page == Some(PageId::CardOffer))
                {
                    let target = RecipientTarget::card(
                        view.config.recipient.actor,
                        vec![crate::GoalFact::Card(name.clone())],
                    );
                    recipient.held_card = Some(if self.cards.opening_card_held(&name) {
                        target.with_title(RecipientTitle::OpeningNeutral(name))
                    } else {
                        target
                    });
                }
                if recipient_config.enabled && !recipient.escaping && recipient.held_card.is_none()
                {
                    let catalog = &view.config.neutral.event_cards;
                    let recognized = recipient.event_card_title.as_ref().or_else(|| {
                        recipient
                            .card_title
                            .as_ref()
                            .filter(|name| name.as_str() != "■")
                    });
                    if let Some(title) =
                        recognized.filter(|title| catalog.contains_key(title.as_str()))
                    {
                        let wanted = view.goals.wants(crate::GoalKind::Card, Some(title));
                        if wanted || !view.routes.events.automatically_granted(title) {
                            let facts = if wanted {
                                vec![crate::GoalFact::Card(title.clone())]
                            } else {
                                Vec::new()
                            };
                            recipient.event_card = Some(
                                RecipientTarget::card(recipient_config.actor, facts)
                                    .with_title(RecipientTitle::EventCard(title.clone())),
                            );
                        }
                    }
                    recipient.event_card_expected |= !catalog.is_empty()
                        && (matches!(prior, Some(PageId::Story | PageId::Event))
                            || view.goals.live(crate::GoalKind::Card).is_some_and(|goal| {
                                goal.accepted
                                    .iter()
                                    .any(|name| catalog.contains_key(name.as_str()))
                            }));
                }
            }
            let original_recipient = self.recipient.clone();
            if let Some(plan) = self.recipient.decide(
                view.ctx,
                &recipient_config,
                &recipient,
                view.goals,
                view.transaction,
            ) {
                if matches!(plan.decision(), RuleDecision::Offer(_)) {
                    effects.undo = Some(RewardChange::Recipient(Box::new(original_recipient)));
                }
                effects.commit = Some(plan.commit);
                return Some(plan.into_decision());
            }
            let original_gear = self.equipment.clone();
            if let Some(plan) = self.equipment.decide(
                view.ctx,
                &view.config.equipment,
                &gear,
                view.goals,
                view.transaction,
            ) {
                if matches!(plan.decision(), RuleDecision::Offer(_)) {
                    effects.undo = Some(RewardChange::Gear(Box::new(original_gear)));
                }
                effects.commit = Some(plan.commit);
                return Some(plan.into_decision());
            }
            if frame.page == PageId::EquipmentRecipient {
                recipient.gear_target = self.equipment.recipient_target().cloned();
                if let Some(plan) = self.recipient.decide(
                    view.ctx,
                    &recipient_config,
                    &recipient,
                    view.goals,
                    view.transaction,
                ) {
                    if matches!(plan.decision(), RuleDecision::Offer(_)) {
                        effects.undo = Some(RewardChange::Recipient(Box::new(original_recipient)));
                    }
                    effects.commit = Some(plan.commit);
                    return Some(plan.into_decision());
                }
            }
        }
        None
    }

    pub(crate) fn dispatched(&mut self, attempt: AttemptId, effects: RewardEffects) {
        if let Some(change) = effects.undo {
            self.undo.insert(attempt, change);
        }
        if let Some(commit) = effects
            .commit
            .filter(|commit| *commit != RewardCommit::default())
        {
            self.commits.insert(attempt, commit);
        }
    }

    pub(crate) fn retain_live_attempts(&mut self, engine: &Engine) {
        self.undo.retain(|id, _| engine.owns_attempt(*id));
        self.commits.retain(|id, _| engine.owns_attempt(*id));
    }

    pub(crate) fn rollback(&mut self, effects: RewardEffects) {
        if let Some(change) = effects.undo {
            self.restore(change);
        }
    }

    fn restore(&mut self, change: RewardChange) {
        match change {
            RewardChange::Cards(state) => self.cards = *state,
            RewardChange::Gear(state) => self.equipment = *state,
            RewardChange::Recipient(state) => self.recipient = *state,
            RewardChange::Power(state) => self.power = *state,
            RewardChange::Desire(state) => self.desire_shop = *state,
        }
    }

    pub(crate) fn delivered(
        &mut self,
        id: AttemptId,
        report: DeliveryReport,
        routes: &mut Routes,
        common: &mut CommonState,
        goals: &mut GoalLedger,
    ) {
        if let Some(change) = self.undo.remove(&id)
            && report == DeliveryReport::NotSent
        {
            self.restore(change);
        }
        if let Some(commit) = self.commits.remove(&id)
            && report != DeliveryReport::NotSent
        {
            if commit.shop_purchase {
                routes.shop.record_purchase_attempt();
            }
            if let Some((slot, tx)) = commit.gear_mark {
                goals.await_gear_mark(slot, tx);
            }
            if let Some((kind, tx)) = commit.assignment {
                if kind == crate::GoalKind::MaskEngraving && report != DeliveryReport::Sent {
                    self.power.disable_mark_retry(tx);
                }
                // Mirror the engine's replacement of the previous receipt owner.
                if let Some(previous) = commit.replaces_free_card {
                    goals.resolve_assignment(previous);
                }
                goals.await_assignment(kind, tx, commit.assignment_target);
            }
            if commit.reject_wrong_shop_engraving
                && let Some(choice) = routes.shop.choice()
            {
                routes.shop.reject_wrong_engraving(choice.index);
            }
            if commit.clear_queued_event_removal {
                routes.events.clear_removal();
            }
            if commit.consume_opening && common.expect_opening_card {
                common.expect_opening_card = false;
                common.escape_requested |= !goals.full_flow();
            }
            if commit.workshop_finished {
                goals.set_memory_upgrade_pending(false);
            }
            if commit.memory_exhausted && report == DeliveryReport::Sent {
                let required = goals
                    .item(crate::GoalKind::Memory)
                    .is_some_and(|item| item.required_remaining() != 0);
                goals.mark_unavailable(crate::GoalKind::Memory);
                if required {
                    common.escape_requested = true;
                    common.withdrawal_reason.get_or_insert("S5 未刷到指定记忆");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FrameSnapshot, GoalActor, GoalConfig, GoalSection, desire_shop::DesireShopStage};

    #[test]
    fn delivery_restores_a_refused_reward_or_commits_once_after_possible_send() {
        for report in [
            DeliveryReport::NotSent,
            DeliveryReport::Sent,
            DeliveryReport::DeliveryUnknown,
            DeliveryReport::TimedOut,
        ] {
            let mut domain = RewardDomain::default();
            let mut common = CommonState::default();
            common.expect_opening_card = true;
            let mut routes = Routes::default();
            let mut goals = GoalLedger::new(GoalConfig {
                actor: GoalActor::Middle,
                section: GoalSection::FirstBoss,
                opening_chapter: false,
                linked_s3: false,
                targets: Vec::new(),
                quotas: Default::default(),
            });
            let config = RoundConfig::default();
            let context = RuleContext {
                frame: FrameSnapshot::known(1, PageId::DesireReward),
                visit: crate::PageVisit(1),
                now_ms: 100,
                has_suspended: false,
            };
            let mut observed = RoundObservation::default();
            observed.desire_shop.stage = Some(DesireShopStage::Receipt);
            observed.desire_shop.receipt_name = Some("黄金之巢".into());
            observed.desire_shop.close_ready = true;
            domain.desire_shop.begin("黄金之巢".into());
            let mut effects = RewardEffects::default();
            let engine = Engine::new(Default::default(), 0);
            let frame = RewardFrame {
                ctx: &context,
                original: &observed,
                config: &config,
                goals: &goals,
                routes: &routes,
                common: &common,
                transaction: Some(TransactionId(1)),
                feedback: engine.feedback(context.visit),
                watch_octopus: false,
            };
            assert!(matches!(
                domain.decide_desire(&frame, None, &mut effects),
                Some(RuleDecision::Offer(spec)) if spec.tag() == ActionTag::DesireReceiptClose,
            ));
            assert!(domain.desire_shop.verified_receipt());
            effects.commit = Some(RewardCommit {
                consume_opening: true,
                ..RewardCommit::default()
            });
            let attempt = AttemptId(4);
            domain.dispatched(attempt, effects);
            assert!(common.expect_opening_card);
            domain.delivered(attempt, report, &mut routes, &mut common, &mut goals);
            let sent = report != DeliveryReport::NotSent;
            assert_eq!(domain.desire_shop.verified_receipt(), sent);
            assert_eq!(common.expect_opening_card, !sent);
            assert_eq!(common.escape_requested, sent);

            common.expect_opening_card = true;
            common.escape_requested = false;
            domain.delivered(
                attempt,
                DeliveryReport::Sent,
                &mut routes,
                &mut common,
                &mut goals,
            );
            assert!(common.expect_opening_card);
            assert!(!common.escape_requested);
        }
    }
}
