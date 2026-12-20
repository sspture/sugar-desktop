//! Attribute a visible result to an input. Releasing the input leaves a short
//! observation window, never a second action lock.
use super::*;
use crate::reward_flow::{ReceiptCheck, ReceiptMatch};

const RESULT_LIMIT: usize = 16;

pub(super) struct ReceiptFrame<'a> {
    pub(super) evidence: &'a RewardReadback,
    verified: Option<(ReceiptEvidence, VerifiedReward)>,
}

impl Pending {
    fn reward(&self) -> Option<&RewardFollowup> {
        self.transaction.as_ref()?.reward.as_ref()
    }

    pub(super) fn receipt(&self) -> Option<ReceiptEvidence> {
        self.transaction.as_ref().map(|tx| tx.token)
    }

    pub(super) fn awaiting_direct_assignment(&self, now: u64) -> bool {
        self.action == ActionTag::FreeRewardConfirm
            && self.delivery == DeliveryState::Sent
            && now < self.result_until
            && (self.origin.page == PageId::EquipmentRecipient
                || self.origin.page == PageId::CardRecipient
                    && self.reward().is_some_and(RewardFollowup::assigned_memory))
    }

    fn result_can_follow(
        &mut self,
        frame: FrameSnapshot,
        evidence: Option<&RewardReadback>,
        now: u64,
        visit: PageVisit,
    ) -> bool {
        use PageId::*;
        // A banner may arrive after returning to the shelf. A new removal
        // list, however, must not compete with the previous submission.
        if matches!(
            self.action,
            ActionTag::RemovalConfirm | ActionTag::RemovalPartialConfirm
        ) {
            return frame.is_interrupt()
                || matches!(frame.page, Shop | PowerNotice)
                || frame.page == Removal && self.visit == visit;
        }
        // S4 offers and receipts share a page, but a new offer ends the previous claim.
        if self.action == ActionTag::DesireReceiptClose
            && self.origin.board_changed(frame.key())
            && self.reward().is_some_and(RewardFollowup::assigned_desire)
        {
            return false;
        }
        if self.origin.same_screen(frame.key()) || frame.is_interrupt() {
            return true;
        }
        match self.action {
            ActionTag::PaidRewardConfirm
                if matches!(frame.page, Safety | Route)
                    && self.reward().is_some_and(RewardFollowup::awaits_shop_mark) =>
            {
                // A late notice may arrive during the gate check. Never extend
                // the deadline on repeated frames or retain the input itself.
                self.result_until = self
                    .result_until
                    .min(now.saturating_add(crate::reward_flow::GATE_RECHECK_MS));
                true
            }
            ActionTag::PaidRewardConfirm => matches!(frame.page, Shop | DesireReward),
            // Paid receipts are verified on return to Shop before cleanup.
            // A free receipt must not survive that visit to match a later route.
            ActionTag::DesireReceiptClose => frame.page == DesireReward,
            ActionTag::ShopRefreshConfirm => frame.page == Shop,
            ActionTag::MaskConfirm if frame.page == MaskEngraving => {
                let wearer = evidence.and_then(|info| info.unread_equipped_mask_actor);
                wearer.is_some() && self.reward().is_some_and(|reward| reward.actor == wearer)
            }
            ActionTag::ClinicConfirm => matches!(frame.page, Waypoint50 | ClinicReport),
            _ => frame.page == PowerNotice,
        }
    }
}

impl RuleFeedback<'_> {
    /// Only live operations that can actually complete on a notice may hold it open.
    pub(crate) fn notice_owner(
        self,
        removal_submitted: bool,
    ) -> Option<crate::notice::NoticeReceipt> {
        use crate::notice::NoticeReceipt;
        self.engine.receipt_candidates().find_map(|pending| {
            let claim = pending.transaction.as_ref()?;
            if claim.inference_conflicted
                || pending.delivery == DeliveryState::AwaitingReport
                || self.engine.now >= pending.result_until
                || claim
                    .reward
                    .as_ref()
                    .is_some_and(RewardFollowup::needs_desire_page)
            {
                return None;
            }
            NoticeReceipt::from_action(claim.token.action)
                .filter(|&kind| kind != NoticeReceipt::Removal || removal_submitted)
        })
    }
}

impl Engine {
    /// Evaluate reward proofs only after the engine confirms the frame.
    pub(crate) fn on_reward_frame(
        &mut self,
        now_ms: u64,
        frame: FrameSnapshot,
        evidence: &RewardReadback,
        rule: impl FnOnce(RuleContext, RuleFeedback<'_>) -> RuleDecision,
    ) -> (EngineStep, Option<VerifiedReward>) {
        if now_ms < self.now {
            return (EngineStep::Wait(WaitReason::StaleInput), None);
        }
        self.now = now_ms;
        let mut readback = ReceiptFrame {
            evidence,
            verified: None,
        };
        let step = self.frame(frame, Some(&mut readback), rule);
        let facts = match (&step, readback.verified) {
            (EngineStep::Collected(token), Some((verified, facts))) if *token == verified => {
                Some(facts)
            }
            _ => None,
        };
        (step, facts)
    }

    fn receipt_candidates(&self) -> impl Iterator<Item = &Pending> {
        self.pending
            .iter()
            .chain(self.suspended.iter())
            .chain(self.observing.iter())
    }

    pub fn active_receipts(&self) -> impl Iterator<Item = ReceiptEvidence> + '_ {
        self.receipt_candidates().filter_map(Pending::receipt)
    }

    pub(crate) fn receipt_owner(
        &self,
        transaction: TransactionId,
    ) -> Option<(ReceiptEvidence, PageVisit)> {
        self.receipt_candidates().find_map(|pending| {
            let token = pending.receipt()?;
            (token.transaction == transaction).then_some((token, pending.visit))
        })
    }

    pub(crate) fn transaction_spent(&self, transaction: TransactionId) -> bool {
        self.spent.contains(&transaction)
    }

    pub fn active_receipt_count(&self) -> usize {
        self.active_receipts().count()
    }

    pub(crate) fn take_released_inputs(&mut self) -> Vec<(ReceiptEvidence, PageVisit)> {
        std::mem::take(&mut self.released_inputs)
    }

    pub(crate) fn clear_results(&mut self) {
        for action in std::mem::take(&mut self.observing) {
            self.expire_result(&action);
        }
    }

    pub(crate) fn take_expired_receipts(&mut self) -> Vec<(ReceiptEvidence, PageVisit)> {
        std::mem::take(&mut self.expired_receipts)
    }

    pub(crate) fn confirm_shop_preview(&mut self, purchase: AttemptId) {
        if let Some(pending) = self.observing.iter_mut().find(|p| p.attempt == purchase)
            && let Some(reward) = pending
                .transaction
                .as_mut()
                .and_then(|tx| tx.reward.as_mut())
        {
            reward.confirmed_checkout = Some(pending.visit);
        }
    }

    pub fn expects_free_equipment(&self) -> bool {
        self.pending.iter().chain(&self.observing).any(|p| {
            p.action == ActionTag::FreeRewardConfirm
                && p.origin.page == PageId::EquipmentRecipient
                && p.delivery == DeliveryState::Sent
                && self.now < p.result_until
        })
    }

    pub(super) fn cancel(&mut self, id: TransactionId) -> EngineStep {
        self.spent.insert(id);
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.receipt().is_some_and(|token| token.transaction == id))
        {
            self.pending = None;
        }
        self.observing
            .retain(|p| p.receipt().is_none_or(|token| token.transaction != id));
        self.paused
            .map_or(EngineStep::Wait(WaitReason::Idle), EngineStep::HoldForUser)
    }

    pub(super) fn start_transaction(&mut self, spec: &mut ActionSpec) -> Option<ActiveTransaction> {
        if spec.tag == ActionTag::DesireReceiptClose {
            self.observing.retain(|p| {
                if p.action != spec.tag {
                    return true;
                }
                let same_visit = p.visit == self.visit;
                if let (Some(reward), Some(previous)) = (&spec.reward, p.reward())
                    && reward.repeats_desire(previous)
                {
                    // Only the same visit can retry a sent close without replacing its
                    // receipt or extending its deadline. A new visit owns its own claim.
                    if !same_visit || p.delivery != DeliveryState::Sent {
                        return false;
                    }
                    spec.transaction = None;
                    return true;
                }
                !same_visit
            });
        }

        let id = spec.transaction?;
        self.spent.insert(id);
        Some(ActiveTransaction {
            token: ReceiptEvidence {
                transaction: id,
                action: spec.tag,
            },
            reward: spec.reward.take(),
            inference_conflicted: false,
            free_gear_notice: None,
        })
    }

    pub(super) fn settle_feedback(
        &mut self,
        frame: &mut FrameSnapshot,
        readback: Option<&mut ReceiptFrame<'_>>,
    ) -> Option<EngineStep> {
        let evidence = readback.as_ref().map(|result| result.evidence);
        self.verify_reward(frame, readback);
        self.discard_unrelated_results(*frame, evidence);
        if let Some(receipt) = frame.receipt
            && let Some(index) = self
                .observing
                .iter()
                .position(|p| p.receipt() == Some(receipt))
        {
            self.observing.remove(index);
            if !frame.is_confirmation_dialog() {
                self.page_loop = PageLoop::default();
            }
            self.note_progress();
            return Some(EngineStep::Collected(receipt));
        }

        None
    }

    // A single pass suffices. Verify every eligible input, but only clone
    // goal facts when the receipt has exactly one owner.
    fn verify_reward(
        &mut self,
        frame: &mut FrameSnapshot,
        readback: Option<&mut ReceiptFrame<'_>>,
    ) {
        let explicit = frame.receipt.take();
        if frame.flags.network_retry {
            return;
        }

        let mut first: Option<(&mut ActiveTransaction, ReceiptMatch)> = None;
        let mut ambiguous = false;
        for (pending, released) in self
            .pending
            .iter_mut()
            .map(|pending| (pending, false))
            .chain(self.observing.iter_mut().map(|pending| (pending, true)))
        {
            if frame.sequence <= pending.origin_sequence
                || pending.delivery == DeliveryState::AwaitingReport
                || self.now >= pending.result_until
            {
                continue;
            }
            let Some(transaction) = pending.transaction.as_mut() else {
                continue;
            };
            if explicit.is_some_and(|token| token != transaction.token) {
                if transaction.free_gear_notice.is_some() {
                    transaction.free_gear_notice =
                        Some(crate::reward_flow::FreeGearNotice::Conflict);
                }
                continue;
            }
            if explicit.is_none() && transaction.inference_conflicted {
                continue;
            }

            let outcome = if let Some(reward) = transaction.reward.as_mut() {
                let Some(view) = readback.as_ref() else {
                    continue;
                };
                let Some(outcome) = reward.verify(
                    &ReceiptCheck {
                        frame: *frame,
                        origin: pending.origin,
                        readback: view.evidence,
                        visit: self.visit,
                        released,
                        sent: pending.delivery == DeliveryState::Sent,
                    },
                    &mut transaction.free_gear_notice,
                ) else {
                    continue;
                };
                outcome
            } else if explicit == Some(transaction.token) {
                ReceiptMatch::Acknowledge
            } else {
                continue;
            };
            if let Some((owner, _)) = &mut first {
                // Once ambiguous, the same banner can't claim the survivor
                // after a competing action expires. Explicit IDs still work.
                owner.inference_conflicted = true;
                transaction.inference_conflicted = true;
                ambiguous = true;
            } else {
                first = Some((transaction, outcome));
            }
        }
        if ambiguous {
            return;
        }
        let Some((owner, outcome)) = first else {
            return;
        };
        frame.receipt = Some(owner.token);
        if let (Some(reward), Some(view)) = (&owner.reward, readback) {
            view.verified = Some((
                owner.token,
                reward.result(outcome, frame.page, view.evidence),
            ));
        }
    }

    // A consumed button and a late accounting result have different lifetimes.
    // Keep the original proof while the next page is free to choose its own input.
    pub(super) fn release_receipt(
        &mut self,
        mut pending: Pending,
        frame: FrameSnapshot,
        evidence: Option<&RewardReadback>,
        on_origin: bool,
    ) -> Option<EngineStep> {
        if on_origin
            && (pending.action == ActionTag::DesireReceiptClose
                || pending.action == ActionTag::FreeRewardConfirm
                    && pending.delivery == DeliveryState::Sent)
        {
            if pending.action == ActionTag::FreeRewardConfirm
                && let Some(state) = self.retries.get_mut(&(pending.visit, pending.action))
            {
                state.fallback_ready = state.exhausted(pending.action.policy().retry);
            }
            if pending.transaction.is_some() {
                self.observe_result(pending);
            }
            return Some(EngineStep::Wait(WaitReason::Idle));
        }
        if pending.result_can_follow(frame, evidence, self.now, self.visit) {
            self.release_input(pending, on_origin);
        } else {
            self.expire_result(&pending);
        }

        on_origin.then(|| Self::recheck(Recovery::RecheckFrame))
    }

    pub(super) fn release_input(&mut self, pending: Pending, still_on_origin: bool) {
        if let Some(receipt) = pending.receipt() {
            // The treasury rule limits retries per visible chest.
            if pending.action != ActionTag::TreasuryPickup {
                self.quarantined.insert((pending.visit, pending.action));
            }
            if still_on_origin {
                self.released_inputs.push((receipt, pending.visit));
            }
            self.observe_result(pending);
        }
    }

    fn observe_result(&mut self, pending: Pending) {
        if self.observing.len() == RESULT_LIMIT {
            let oldest = self.observing.remove(0);
            self.expire_result(&oldest);
        }
        self.observing.push(pending);
    }

    pub(super) fn expire_result(&mut self, pending: &Pending) {
        if let Some(receipt) = pending.receipt() {
            self.expired_receipts.push((receipt, pending.visit));
        }
    }

    fn discard_unrelated_results(
        &mut self,
        frame: FrameSnapshot,
        evidence: Option<&RewardReadback>,
    ) {
        for index in (0..self.observing.len()).rev() {
            let action = &mut self.observing[index];
            if action.receipt() != frame.receipt
                && !action.result_can_follow(frame, evidence, self.now, self.visit)
            {
                let pending = self.observing.remove(index);
                self.expire_result(&pending);
            }
        }
    }

    pub(super) fn expire_results(&mut self) {
        for index in (0..self.observing.len()).rev() {
            if self.now >= self.observing[index].result_until {
                let pending = self.observing.remove(index);
                self.expire_result(&pending);
            }
        }
    }
}
