//! Postconditions owned by Engine transactions and checked on confirmed new frames.
use crate::{
    ActionSpec, BoardFingerprint, FrameSnapshot, GoalActor, GoalFact, GoalName, PageId,
    RuleDecision, frame::FrameKey,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemovalModal {
    Partial,
    MemoryLimit,
    Skip,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TreasuryLayout {
    Live,
    Legacy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TreasuryWitness {
    pub layout: TreasuryLayout,
    pub visible: [Option<bool>; 3],
}

/// Post-purchase art in the selected actor's slot matches the detail icon.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShopWear {
    pub actor: GoalActor,
    pub slot: crate::GearSlot,
    pub name: GoalName,
    pub mark: Option<GoalName>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EquipmentReceiptText {
    UnreadAward,
    Unmatched,
}

#[derive(Clone, Debug)]
pub struct FreeGearSelection {
    pub slot: Option<crate::GearSlot>,
    pub name: Option<GoalName>,
    pub actor: Option<GoalActor>,
}

#[derive(Clone, Debug, Default)]
pub struct RewardReadback {
    pub fact: Option<GoalFact>,
    /// A same-wearer engraving board may precede the body notice. This only
    /// keeps its receipt alive; an unread card does not grant a mask.
    pub unread_equipped_mask_actor: Option<GoalActor>,
    pub notice_name: Option<GoalName>,
    pub purchase_gear: Option<(crate::GearSlot, GoalName)>,
    pub equipment_receipt_text: Option<EquipmentReceiptText>,
    pub free_gear_selection: Option<FreeGearSelection>,
    pub shop_wear: Option<ShopWear>,
    pub removal_count: Option<u8>,
    pub removal_complete: bool,
    pub copy_notice: bool,
    pub confirmed_copy: bool,
    pub removal_modal: Option<RemovalModal>,
    pub desire_stage_verified: bool,
    pub desire_receipt: Option<DesireReceipt>,
    pub treasury: Option<TreasuryWitness>,
    pub codex_modal: Option<crate::codex_entry::CodexModal>,
}

/// Evidence on this frame only. A fading or incomplete receipt gives neither.
#[derive(Clone, Debug)]
pub enum DesireReceipt {
    Complete(GoalName),
    Conflict,
}

impl RewardReadback {
    pub fn merge(&mut self, evidence: &Self) {
        self.shop_wear = self.shop_wear.take().or_else(|| evidence.shop_wear.clone());
        self.fact = self.fact.take().or_else(|| evidence.fact.clone());
        self.unread_equipped_mask_actor = self
            .unread_equipped_mask_actor
            .or(evidence.unread_equipped_mask_actor);
        self.notice_name = self
            .notice_name
            .take()
            .or_else(|| evidence.notice_name.clone());
        self.purchase_gear = self
            .purchase_gear
            .take()
            .or_else(|| evidence.purchase_gear.clone());
        self.equipment_receipt_text = self
            .equipment_receipt_text
            .or(evidence.equipment_receipt_text);
        if self.free_gear_selection.is_none() {
            self.free_gear_selection
                .clone_from(&evidence.free_gear_selection);
        }
        self.removal_count = self.removal_count.or(evidence.removal_count);
        self.removal_complete |= evidence.removal_complete;
        self.copy_notice |= evidence.copy_notice;
        self.confirmed_copy |= evidence.confirmed_copy;
        self.removal_modal = self.removal_modal.or(evidence.removal_modal);
        self.desire_stage_verified |= evidence.desire_stage_verified;
        if self.desire_receipt.is_none() {
            self.desire_receipt.clone_from(&evidence.desire_receipt);
        }
        self.treasury = self.treasury.or(evidence.treasury);
        self.codex_modal = self.codex_modal.or(evidence.codex_modal);
    }
}

pub(crate) const GATE_RECHECK_MS: u64 = 2_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RewardProof {
    Pages(&'static [PageId]),
    /// An unnamed notice interrupted a sent, named memory assignment.
    MemoryNotice(&'static [PageId]),
    BoardChanged,
    NamedReward,
    NamedRewardOrPages(&'static [PageId]),
    MaskBody,
    CopyReward(&'static [PageId]),
    Removal {
        count: u8,
    },
    RemovalPartialPrompt,
    RemovalMemoryLimit,
    PaidPurchase,
    /// The same marked item and the intended wearer were both verified at checkout.
    PaidEngravedGear,
    /// A verified free card and recipient can outlive the close button's input timeout.
    AssignedDesireReceipt {
        pages: &'static [PageId],
        incomplete: bool,
    },
    OwnedDesireReceipt,
    PaidDesire,
    CodexTransition {
        pages: &'static [PageId],
        modal: Option<crate::codex_entry::CodexModal>,
        board_changed: bool,
        changed_from: Option<(PageId, BoardFingerprint)>,
    },
    Treasury {
        slot: u8,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RewardCommit {
    pub clear_queued_event_removal: bool,
    pub reject_wrong_shop_engraving: bool,
    pub consume_opening: bool,
    pub shop_purchase: bool,
    pub gear_mark: Option<(crate::GearSlot, crate::TransactionId)>,
    pub assignment: Option<(crate::GoalKind, crate::TransactionId)>,
    /// Index in the configured targets for the pending card or equipment assignment.
    pub assignment_target: Option<usize>,
    pub replaces_free_card: Option<crate::TransactionId>,
    pub memory_exhausted: bool,
    pub workshop_finished: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RewardPlan {
    decision: RuleDecision,
    pub commit: RewardCommit,
}

impl RewardPlan {
    pub fn plain(decision: RuleDecision) -> Self {
        Self {
            decision,
            commit: RewardCommit::default(),
        }
    }

    pub fn tracked(spec: ActionSpec, fact: Option<GoalFact>, proof: RewardProof) -> Self {
        Self::tracked_many(spec, fact.into_iter().collect(), proof)
    }

    pub fn tracked_many(mut spec: ActionSpec, facts: Vec<GoalFact>, proof: RewardProof) -> Self {
        assert!(
            spec.transaction_id().is_some(),
            "reward postcondition needs a transaction"
        );
        spec.reward = Some(RewardFollowup::new(facts, proof));
        Self::plain(RuleDecision::Offer(spec))
    }

    pub fn with_desire_target(mut self, name: GoalName) -> Self {
        if let RuleDecision::Offer(spec) = &mut self.decision
            && let Some(followup) = spec.reward.as_mut()
        {
            followup.paid_desire_target = Some(name);
        }
        self
    }

    pub(crate) fn with_shop_preview(mut self) -> Self {
        if let RuleDecision::Offer(spec) = &mut self.decision
            && let Some(followup) = spec.reward.as_mut()
        {
            followup.fitting = ShopFitting::Preview;
        }
        self
    }

    pub fn with_actor(mut self, actor: GoalActor) -> Self {
        if let RuleDecision::Offer(spec) = &mut self.decision
            && let Some(followup) = spec.reward.as_mut()
        {
            followup.actor = Some(actor);
        }
        self
    }

    pub fn decision(&self) -> &RuleDecision {
        &self.decision
    }

    pub fn into_decision(self) -> RuleDecision {
        self.decision
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ShopFitting {
    None,
    Preview,
    Worn { mark_verified: bool },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FreeGearNotice {
    AwaitingTitle(crate::PageVisit),
    UnnamedAward(crate::PageVisit),
    Conflict,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RewardFollowup {
    proof: RewardProof,
    pub(crate) facts: Vec<GoalFact>,
    pub(crate) actor: Option<GoalActor>,
    pub(crate) paid_desire_target: Option<GoalName>,
    treasury_absence: Option<(TreasuryWitness, u64)>,
    fitting: ShopFitting,
    pub(crate) confirmed_checkout: Option<crate::PageVisit>,
}

/// Acknowledging an intermediate step (e.g. a partial removal prompt)
/// must not apply the proposed goal changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReceiptMatch {
    Acknowledge,
    Credit,
    EquipmentBody,
}

/// A single confirmed observation. No action or timer is owned by the reward rule.
pub(crate) struct ReceiptCheck<'a> {
    pub frame: FrameSnapshot,
    pub origin: FrameKey,
    pub readback: &'a RewardReadback,
    pub visit: crate::PageVisit,
    pub released: bool,
    pub sent: bool,
}

impl RewardFollowup {
    pub(crate) fn assigned_memory(&self) -> bool {
        self.actor.is_some()
            && matches!(
                self.facts.as_slice(),
                [GoalFact::Memory {
                    card_name: Some(_),
                    ..
                }]
            )
    }

    pub(crate) fn needs_desire_page(&self) -> bool {
        self.proof == RewardProof::PaidDesire
    }

    pub(crate) fn assigned_desire(&self) -> bool {
        matches!(self.proof, RewardProof::AssignedDesireReceipt { .. })
    }

    pub(crate) fn repeats_desire(&self, previous: &Self) -> bool {
        self.assigned_desire()
            && previous.assigned_desire()
            && self.actor == previous.actor
            && !previous.facts.is_empty()
            && (self.facts.is_empty() || self.facts == previous.facts)
    }

    pub(crate) fn awaits_shop_mark(&self) -> bool {
        self.proof == RewardProof::PaidEngravedGear
    }

    fn new(facts: Vec<GoalFact>, proof: RewardProof) -> Self {
        Self {
            proof,
            facts,
            actor: None,
            paid_desire_target: None,
            treasury_absence: None,
            fitting: ShopFitting::None,
            confirmed_checkout: None,
        }
    }

    pub(crate) fn result(
        &self,
        outcome: ReceiptMatch,
        page: PageId,
        readback: &RewardReadback,
    ) -> VerifiedReward {
        let inferred_copy = matches!(self.proof, RewardProof::CopyReward(_))
            && !(page == PageId::Notice
                && readback.confirmed_copy
                && readback.removal_count.is_none()
                && !readback.removal_complete
                && readback.purchase_gear.is_none()
                && readback.fact.is_none()
                && readback
                    .notice_name
                    .as_ref()
                    .and_then(memory_card_name)
                    .is_none());
        let facts = match outcome {
            ReceiptMatch::Acknowledge => Vec::new(),
            ReceiptMatch::Credit | ReceiptMatch::EquipmentBody => self
                .facts
                .iter()
                .filter(|fact| {
                    if outcome == ReceiptMatch::EquipmentBody {
                        matches!(fact, GoalFact::WornEquipment { unknown: false, .. })
                    } else {
                        self.proof_variant_allows_fact(fact, readback)
                    }
                })
                .map(|fact| match fact {
                    GoalFact::Copy(_) if inferred_copy => GoalFact::CopyQuota,
                    _ => fact.clone(),
                })
                .collect(),
        };
        VerifiedReward {
            facts,
            actor: self.actor,
            desire_target: if page == PageId::DesireReward {
                self.paid_desire_target.clone()
            } else {
                None
            },
        }
    }

    fn proof_variant_allows_fact(&self, fact: &GoalFact, readback: &RewardReadback) -> bool {
        if let ShopFitting::Worn { mark_verified } = self.fitting {
            return match fact {
                GoalFact::Gear { .. } | GoalFact::WornEquipment { .. } => true,
                GoalFact::Engraving { .. } => mark_verified,
                _ => false,
            };
        }
        if self.proof == RewardProof::PaidPurchase {
            return purchase_supports(fact, readback);
        }
        !matches!(self.proof, RewardProof::CopyReward(_))
            || matches!(fact, GoalFact::Copy(_))
            || readback.fact.as_ref() == Some(fact)
            || fact_name(fact)
                .zip(readback.notice_name.as_ref())
                .is_some_and(|(expected, actual)| expected == actual)
    }

    pub(crate) fn verify(
        &mut self,
        check: &ReceiptCheck<'_>,
        free_gear_notice: &mut Option<FreeGearNotice>,
    ) -> Option<ReceiptMatch> {
        use PageId::*;
        use ReceiptMatch::{Acknowledge, Credit};
        let ReceiptCheck {
            frame,
            origin,
            readback,
            released,
            sent,
            ..
        } = *check;
        let page = frame.page;
        if self.checkout_completed(check) {
            return Some(Credit);
        }
        let reached = |pages: &[PageId]| page != origin.page && pages.contains(&page);
        let named = || {
            readback
                .fact
                .as_ref()
                .is_some_and(|fact| self.facts.contains(fact))
                || page == Notice
                    && readback.notice_name.as_ref().is_some_and(|name| {
                        self.facts.iter().any(|fact| fact_name(fact) == Some(name))
                    })
        };
        let verified = match self.proof {
            RewardProof::Pages(pages) if origin.page == EquipmentRecipient => {
                return self.free_equipment_completed(check, pages, free_gear_notice);
            }
            RewardProof::Pages(pages) | RewardProof::MemoryNotice(pages) => {
                self.assignment_completed(check, pages)
            }
            RewardProof::BoardChanged => !released && origin.board_changed(frame.key()),
            RewardProof::NamedReward => named(),
            RewardProof::NamedRewardOrPages(pages) => {
                named() || sent && !released && page != Notice && reached(pages)
            }
            // After a notice the input has already been released. Only a
            // matching mask receipt, never a generic same-name card, can pay it.
            RewardProof::MaskBody => {
                if page == Notice {
                    matches!(
                        self.facts.as_slice(),
                        [expected @ GoalFact::Mask(_)] if readback.fact.as_ref() == Some(expected)
                    )
                } else {
                    // A direct, confirmed successor is useful when the game skips
                    // the banner. An escape menu, crash or failed delivery is not.
                    !released && sent && reached(&[Settlement, CheckpointNotice, Route])
                }
            }
            RewardProof::CopyReward(pages) => {
                page == Notice && readback.copy_notice || !released && reached(pages)
            }
            RewardProof::Removal { count } => {
                if frame.is_confirmation_dialog()
                    && (readback.removal_modal == Some(RemovalModal::MemoryLimit)
                        || count == 1
                            && !matches!(origin.page, Confirmation | NetworkDialog)
                            && readback.removal_modal == Some(RemovalModal::Partial))
                {
                    return Some(Acknowledge);
                }
                matches!(page, Notice | ItemReceipt | Removal)
                    && (readback.removal_count == Some(count)
                        || readback.removal_count.is_none() && readback.removal_complete)
            }
            RewardProof::RemovalPartialPrompt => {
                return (frame.is_confirmation_dialog()
                    && readback.removal_modal == Some(RemovalModal::Partial))
                .then_some(Acknowledge);
            }
            RewardProof::RemovalMemoryLimit => {
                return (frame.is_confirmation_dialog()
                    && readback.removal_modal == Some(RemovalModal::MemoryLimit))
                .then_some(Acknowledge);
            }
            RewardProof::PaidPurchase => {
                matches!(page, Notice | ItemReceipt)
                    && self
                        .facts
                        .iter()
                        .any(|fact| purchase_supports(fact, readback))
            }
            RewardProof::PaidEngravedGear => {
                matches!(page, Notice | ItemReceipt)
                    && self.facts.iter().any(|fact| {
                        let GoalFact::WornEquipment {
                            slot,
                            name,
                            unknown: false,
                            ..
                        } = fact
                        else {
                            return false;
                        };
                        let named = readback
                            .purchase_gear
                            .as_ref()
                            .map(|(s, n)| s == slot && n == name);
                        match &readback.fact {
                            Some(GoalFact::WornEquipment {
                                slot: seen,
                                name: title,
                                unknown: false,
                                ..
                            }) => named != Some(false) && seen == slot && title == name,
                            None => sent && named == Some(true) && readback.notice_name.is_none(),
                            _ => false,
                        }
                    })
            }
            RewardProof::AssignedDesireReceipt { pages, incomplete } => {
                // The attributes may finish rendering after the close was sent.
                // Complete only the active receipt; credit still requires leaving it.
                if incomplete && sent && !released && origin == frame.key() {
                    match &readback.desire_receipt {
                        Some(DesireReceipt::Complete(name)) if self.facts.is_empty() => {
                            self.facts.push(GoalFact::Desire(name.clone()));
                        }
                        Some(DesireReceipt::Conflict) => self.facts.clear(),
                        _ => {}
                    }
                }
                reached(pages) && (!released || sent && !self.facts.is_empty())
            }
            // A purchased card still requires the return to the shop.
            RewardProof::OwnedDesireReceipt => page == Shop,
            RewardProof::PaidDesire => {
                return (page == DesireReward && readback.desire_stage_verified)
                    .then_some(Acknowledge);
            }
            RewardProof::CodexTransition {
                pages,
                modal,
                board_changed,
                changed_from,
            } => {
                let expected_modal = modal.is_some()
                    && modal == readback.codex_modal
                    && matches!(page, Confirmation | NetworkDialog)
                    && !origin.same_screen(frame.key());
                let changed = match changed_from {
                    Some((expected, before)) => {
                        page == expected && frame.board.is_some_and(|board| board != before)
                    }
                    None => origin.board_changed(frame.key()),
                };
                !released
                    && (expected_modal
                        || if board_changed {
                            changed && (pages.is_empty() || pages.contains(&page))
                        } else {
                            reached(pages)
                        })
            }
            RewardProof::Treasury { slot } => {
                if !released && matches!(page.raw(), 23 | 25..=38 | 56..=60) {
                    true
                } else if origin.same_screen(frame.key())
                    && origin.board == frame.board
                    && let Some(witness) = readback.treasury
                    && witness.visible.get(usize::from(slot)) == Some(&Some(false))
                    && witness.visible.iter().all(Option::is_some)
                {
                    let settled = self.treasury_absence.is_some_and(|(previous, seq)| {
                        seq.saturating_add(1) == frame.sequence && previous == witness
                    });
                    self.treasury_absence = Some((witness, frame.sequence));
                    settled
                } else {
                    self.treasury_absence = None;
                    false
                }
            }
        };
        verified.then_some(Credit)
    }

    fn free_equipment_completed(
        &self,
        check: &ReceiptCheck<'_>,
        pages: &[PageId],
        notice: &mut Option<FreeGearNotice>,
    ) -> Option<ReceiptMatch> {
        use FreeGearNotice::*;
        use PageId::*;
        let ReceiptCheck {
            frame,
            origin,
            readback,
            visit,
            released,
            sent,
        } = *check;
        if !sent || *notice == Some(Conflict) {
            return None;
        }
        let expected = self.facts.iter().find_map(|fact| match fact {
            GoalFact::WornEquipment {
                slot,
                name,
                unknown: false,
                ..
            } => Some((*slot, name)),
            _ => None,
        });
        if frame.page == EquipmentRecipient {
            if frame.subtype == Some(1)
                || readback.free_gear_selection.as_ref().is_some_and(|seen| {
                    seen.actor
                        .zip(self.actor)
                        .is_some_and(|(seen, target)| seen != target)
                        || expected.is_some_and(|(slot, name)| {
                            seen.slot.is_some_and(|seen| seen != slot)
                                || seen.name.as_ref().is_some_and(|seen| seen != name)
                        })
                })
            {
                *notice = Some(Conflict);
            } else {
                // Returning to the assignment page breaks the banner-to-settlement link.
                *notice = None;
            }
            return None;
        }
        if matches!(frame.page, Notice | ItemReceipt) {
            let (slot, name) = expected?;
            if let Some((seen_slot, seen_name)) = &readback.purchase_gear
                && *seen_slot == slot
                && seen_name == name
            {
                return Some(ReceiptMatch::Credit);
            }
            if readback.purchase_gear.is_some()
                || readback.notice_name.is_some()
                || readback.fact.is_some()
                || readback.removal_complete
                || readback.removal_count.is_some()
                || readback.copy_notice
            {
                *notice = Some(Conflict);
            } else if readback.equipment_receipt_text == Some(EquipmentReceiptText::Unmatched) {
                // A fuzzy title cannot support the weaker link, but a later
                // exact title is still valid receipt evidence.
                *notice = None;
            } else if !released || *notice == Some(AwaitingTitle(visit)) {
                // A plain notification cannot prove wear. Only a positive
                // equipment banner on this input's notice can bridge it.
                *notice = Some(
                    if self.actor.is_some()
                        && readback.equipment_receipt_text
                            == Some(EquipmentReceiptText::UnreadAward)
                    {
                        UnnamedAward(visit)
                    } else {
                        AwaitingTitle(visit)
                    },
                );
            } else if *notice != Some(UnnamedAward(visit)) {
                *notice = None;
            }
            return None;
        }
        if !released && frame.page != origin.page && pages.contains(&frame.page) {
            return Some(ReceiptMatch::Credit);
        }
        let unnamed = matches!(*notice, Some(UnnamedAward(_)));
        if frame.page != Loading {
            *notice = None;
        }
        (unnamed && frame.page == Settlement && pages.contains(&Settlement))
            .then_some(ReceiptMatch::EquipmentBody)
    }

    fn checkout_completed(&mut self, check: &ReceiptCheck<'_>) -> bool {
        use PageId::*;
        let ReceiptCheck {
            frame,
            readback,
            visit,
            released,
            sent,
            ..
        } = *check;
        let page = frame.page;
        // The shop can equip directly without a notice. Observe only the original
        // checkout, never a later visit, and let the existing return end the action.
        if self.fitting != ShopFitting::None && sent {
            if (!released || self.confirmed_checkout == Some(visit))
                && page == EquipmentRecipient
                && frame.subtype == Some(1)
                && let Some(worn) = &readback.shop_wear
                && self.actor == Some(worn.actor)
                && self.facts.iter().any(|fact| {
                    matches!(fact, GoalFact::WornEquipment { slot, name, unknown: false, .. }
                        if *slot == worn.slot && *name == worn.name)
                })
                && (worn.mark.is_some() || self.fitting == ShopFitting::Preview)
            {
                let mark_verified = self.awaits_shop_mark()
                    && self.facts.iter().any(|fact| {
                        matches!(fact, GoalFact::Engraving { slot, name, .. }
                        if *slot == worn.slot && worn.mark.as_ref() == Some(name))
                    });
                self.fitting = ShopFitting::Worn { mark_verified };
            }
            if page == Shop && matches!(self.fitting, ShopFitting::Worn { .. }) {
                return true;
            }
        }
        false
    }

    fn assignment_completed(&mut self, check: &ReceiptCheck<'_>, pages: &'static [PageId]) -> bool {
        let ReceiptCheck {
            frame,
            origin,
            readback,
            released,
            sent,
            ..
        } = *check;
        let reached = frame.page != origin.page && pages.contains(&frame.page);
        let [
            GoalFact::Memory {
                card_name: Some(card),
                ..
            },
        ] = self.facts.as_slice()
        else {
            return !released
                && reached
                && (sent
                    || !self
                        .facts
                        .iter()
                        .any(|f| matches!(f, GoalFact::Memory { .. })));
        };
        if !sent {
            return false;
        }
        if frame.page == PageId::Notice {
            // Copied cards share the banner. A conflict breaks the assignment;
            // an unread title can still be followed by a normal transition.
            if readback.notice_name.as_ref().and_then(memory_card_name) == Some(card.as_str()) {
                return true;
            }
            if readback.notice_name.is_some()
                || readback.fact.is_some()
                || readback.purchase_gear.is_some()
            {
                self.facts.clear();
            } else if !released && origin.page == PageId::CardRecipient && self.actor.is_some() {
                self.proof = RewardProof::MemoryNotice(pages);
            }
            return false;
        }
        if matches!(self.proof, RewardProof::MemoryNotice(_)) {
            if !reached {
                self.facts.clear();
            }
            return reached;
        }
        !released && reached
    }
}

fn purchase_supports(fact: &GoalFact, readback: &RewardReadback) -> bool {
    use GoalFact::*;
    // A bare mark has no item identity. Only the verified assignment above
    // can carry a proposed mark across checkout.
    if matches!(fact, Engraving { .. }) {
        return false;
    }
    if readback.fact.as_ref() == Some(fact) {
        return true;
    }
    match fact {
        Card(name) => readback.notice_name.as_ref() == Some(name),
        Gear { slot, name, .. } => {
            readback
                .purchase_gear
                .as_ref()
                .is_some_and(|(seen_slot, seen)| seen_slot == slot && seen == name)
                || matches!(
                    &readback.fact,
                    Some(WornEquipment { slot: seen_slot, name: seen, .. })
                    if seen_slot == slot && seen == name
                )
        }
        // An item receipt is not evidence of who wore it or of its engraving.
        _ => false,
    }
}

pub(crate) struct VerifiedReward {
    pub facts: Vec<GoalFact>,
    pub actor: Option<GoalActor>,
    pub desire_target: Option<GoalName>,
}

pub(crate) fn memory_card_name(card: &GoalName) -> Option<&str> {
    let title = card.as_str();
    title
        .strip_prefix("记忆：")
        .or_else(|| title.strip_prefix("记忆:"))
}

fn fact_name(fact: &GoalFact) -> Option<&GoalName> {
    use GoalFact::*;
    match fact {
        Gear { name, .. }
        | WornEquipment { name, .. }
        | Engraving { name, .. }
        | Memory { name, .. }
        | MaskEngraving { name, .. }
        | Card(name)
        | Mask(name)
        | Desire(name)
        | Taboo(name) => Some(name),
        Remove(_) | Copy(_) | CopyQuota => None,
    }
}
