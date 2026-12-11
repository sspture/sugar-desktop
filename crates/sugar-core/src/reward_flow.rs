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

#[derive(Clone, Debug, Default)]
pub struct RewardReadback {
    pub fact: Option<GoalFact>,
    pub notice_name: Option<GoalName>,
    pub purchase_gear: Option<(crate::GearSlot, GoalName)>,
    pub removal_count: Option<u8>,
    pub removal_complete: bool,
    pub copy_notice: bool,
    pub removal_modal: Option<RemovalModal>,
    pub desire_stage_verified: bool,
    pub treasury: Option<TreasuryWitness>,
    pub codex_modal: Option<crate::codex_entry::CodexModal>,
}

impl RewardReadback {
    pub fn merge(&mut self, evidence: &Self) {
        self.fact = self.fact.take().or_else(|| evidence.fact.clone());
        self.notice_name = self
            .notice_name
            .take()
            .or_else(|| evidence.notice_name.clone());
        self.purchase_gear = self
            .purchase_gear
            .take()
            .or_else(|| evidence.purchase_gear.clone());
        self.removal_count = self.removal_count.or(evidence.removal_count);
        self.removal_complete |= evidence.removal_complete;
        self.copy_notice |= evidence.copy_notice;
        self.removal_modal = self.removal_modal.or(evidence.removal_modal);
        self.desire_stage_verified |= evidence.desire_stage_verified;
        self.treasury = self.treasury.or(evidence.treasury);
        self.codex_modal = self.codex_modal.or(evidence.codex_modal);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RewardProof {
    Pages(&'static [PageId]),
    BoardChanged,
    NamedReward,
    NamedRewardOrPages(&'static [PageId]),
    CopyReward(&'static [PageId]),
    Removal {
        count: u8,
    },
    RemovalPartialPrompt,
    RemovalMemoryLimit,
    PaidPurchase,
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
    pub desire_purchase: bool,
    pub shop_purchase: bool,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RewardFollowup {
    proof: RewardProof,
    pub(crate) facts: Vec<GoalFact>,
    pub(crate) actor: Option<GoalActor>,
    pub(crate) paid_desire_target: Option<GoalName>,
    treasury_absence: Option<(TreasuryWitness, u64)>,
}

impl RewardFollowup {
    fn new(facts: Vec<GoalFact>, proof: RewardProof) -> Self {
        Self {
            proof,
            facts,
            actor: None,
            paid_desire_target: None,
            treasury_absence: None,
        }
    }

    pub(crate) fn verified_facts(&self, readback: &RewardReadback) -> Vec<GoalFact> {
        self.facts
            .iter()
            .filter(|fact| self.proof_variant_allows_fact(fact, readback))
            .cloned()
            .collect()
    }

    fn proof_variant_allows_fact(&self, fact: &GoalFact, readback: &RewardReadback) -> bool {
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

    // Some(false) acknowledges a cancellation/partial prompt without awarding the proposed facts.
    pub(crate) fn verify(
        &mut self,
        frame: FrameSnapshot,
        origin: FrameKey,
        readback: &RewardReadback,
        released: bool,
    ) -> Option<bool> {
        use PageId::*;
        let page = frame.page;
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
            RewardProof::Pages(pages) => !released && reached(pages),
            RewardProof::BoardChanged => !released && origin.board_changed(frame.key()),
            RewardProof::NamedReward => named(),
            RewardProof::NamedRewardOrPages(pages) => {
                named() || !released && page != Notice && reached(pages)
            }
            RewardProof::CopyReward(pages) => {
                page == Notice && readback.copy_notice || !released && reached(pages)
            }
            RewardProof::Removal { count } => {
                if page == Confirmation
                    && (readback.removal_modal == Some(RemovalModal::MemoryLimit)
                        || count == 1
                            && origin.page != Confirmation
                            && readback.removal_modal == Some(RemovalModal::Partial))
                {
                    return Some(false);
                }
                matches!(page, Notice | ItemReceipt | Removal)
                    && (readback.removal_count == Some(count)
                        || readback.removal_count.is_none() && readback.removal_complete)
            }
            RewardProof::RemovalPartialPrompt => {
                return (page == Confirmation
                    && readback.removal_modal == Some(RemovalModal::Partial))
                .then_some(false);
            }
            RewardProof::RemovalMemoryLimit => {
                return (page == Confirmation
                    && readback.removal_modal == Some(RemovalModal::MemoryLimit))
                .then_some(false);
            }
            RewardProof::PaidPurchase => {
                matches!(page, Notice | ItemReceipt)
                    && self
                        .facts
                        .iter()
                        .any(|fact| purchase_supports(fact, readback))
            }
            // This action closes a result whose card identity was already read on page 59.
            RewardProof::OwnedDesireReceipt => page == Shop,
            RewardProof::PaidDesire => {
                return (page == DesireReward && readback.desire_stage_verified).then_some(false);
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
        verified.then_some(true)
    }
}

fn purchase_supports(fact: &GoalFact, readback: &RewardReadback) -> bool {
    use GoalFact::*;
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
        Remove(_) | Copy(_) => None,
    }
}
