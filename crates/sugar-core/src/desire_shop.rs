use crate::{
    ActionSpec, ActionTag, Completion, GoalFact, GoalName, PageId, RuleContext, RuleDecision,
    TransactionId,
    reward_flow::{RewardPlan, RewardProof},
    season_s4::{
        DesireCard, DesireStage, DesireTarget, S4Evidence, paid_inheritance_matches,
        unique_highlight,
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesireShopStage {
    Inherit,
    Receipt,
}

#[derive(Clone, Debug, Default)]
pub struct DesireShopEvidence {
    pub stage: Option<DesireShopStage>,
    pub receipt_name: Option<GoalName>,
    pub close_ready: bool,
    pub candidates: [Option<GoalName>; 2],
    pub highlighted: [Option<bool>; 2],
    pub confirm_ready: Option<bool>,
    pub skip_ready: bool,
}

impl DesireShopEvidence {
    pub fn from_season(view: &S4Evidence) -> Option<Self> {
        let stage = match view.stage {
            Some(DesireStage::Inherit) => DesireShopStage::Inherit,
            Some(DesireStage::Receipt) => DesireShopStage::Receipt,
            _ => return None,
        };
        Some(Self {
            stage: Some(stage),
            receipt_name: view.receipt.as_ref().and_then(|card| card.name.clone()),
            close_ready: view.close_ready,
            candidates: [0, 1]
                .map(|slot| view.cards[slot].as_ref().and_then(|card| card.name.clone())),
            highlighted: [view.highlighted[0], view.highlighted[1]],
            confirm_ready: view.confirm_ready,
            skip_ready: view.skip_ready,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct DesireShopState {
    target: Option<GoalName>,
    began: Option<u64>,
    selected: Option<(usize, u64, u64)>,
    inherit_seen: bool,
    inherit_confirmed: bool,
    verified_receipt: bool,
    verified_card: Option<DesireCard>,
}

impl DesireShopState {
    pub fn begin(&mut self, name: GoalName) {
        *self = Self {
            target: Some(name),
            ..Self::default()
        };
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        view: &DesireShopEvidence,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        self.decide_with_season(ctx, view, tx, None)
    }

    pub fn verified_receipt(&self) -> bool {
        self.verified_receipt
    }

    pub fn verified_card(&self) -> Option<&DesireCard> {
        self.verified_card.as_ref()
    }

    pub fn decide_with_season(
        &mut self,
        ctx: &RuleContext,
        view: &DesireShopEvidence,
        tx: Option<TransactionId>,
        season: Option<(&S4Evidence, &DesireTarget, bool)>,
    ) -> Option<RewardPlan> {
        if !ctx.frame.is_complete() || ctx.frame.flags.network_retry {
            return None;
        }
        let typed = season.and_then(|(evidence, _, _)| DesireShopEvidence::from_season(evidence));
        let view = typed.as_ref().unwrap_or(view);
        if ctx.frame.page != PageId::DesireReward {
            return None;
        }
        let target = self.target.clone()?;
        let began = *self.began.get_or_insert(ctx.now_ms);
        let timeout = ctx.now_ms.saturating_sub(began) >= 2_000;
        let idle = || Some(RewardPlan::plain(RuleDecision::Idle));
        let tap = |tag, point, completion| {
            Some(RewardPlan::plain(RuleDecision::Offer(
                ActionSpec::input(tag, point, completion).expect("pinned desire point"),
            )))
        };
        match view.stage {
            Some(DesireShopStage::Inherit) => {
                self.inherit_seen = true;
                let candidate = if let Some((evidence, policy, _)) = season {
                    (0..2).find(|&slot| {
                        evidence.cards[slot].as_ref().is_some_and(|card| {
                            paid_inheritance_matches(card, &target, policy) == Some(true)
                        })
                    })
                } else {
                    view.candidates
                        .iter()
                        .position(|name| name.as_ref() == Some(&target))
                };
                if !self.inherit_confirmed
                    && let Some(slot) = candidate
                {
                    let x = [398, 883][slot];
                    match self.selected {
                        Some((prior, at, seq)) if prior == slot => {
                            let selected = unique_highlight(&view.highlighted, slot);
                            if selected
                                && view.confirm_ready == Some(true)
                                && ctx.frame.sequence > seq
                                && ctx.now_ms > at
                            {
                                self.inherit_confirmed = true;
                                return tap(
                                    ActionTag::DesireConfirm,
                                    [1130, 669],
                                    Completion::Advanced,
                                );
                            }
                        }
                        Some(_) => {}
                        None => {
                            self.selected = Some((slot, ctx.now_ms, ctx.frame.sequence));
                            return tap(ActionTag::DesireActor, [x, 369], Completion::SamePage);
                        }
                    }
                }
                if timeout && view.skip_ready {
                    return tap(
                        ActionTag::DesireInheritSkip,
                        [915, 669],
                        Completion::Advanced,
                    );
                }
                idle()
            }
            Some(DesireShopStage::Receipt) if view.close_ready => {
                if view.receipt_name.is_none() && !timeout {
                    return idle();
                }
                let Some(id) = tx else {
                    return idle();
                };
                let verified = (!self.inherit_seen || self.inherit_confirmed)
                    && view.receipt_name.as_ref() == Some(&target);
                self.verified_receipt = verified;
                self.verified_card = verified
                    .then(|| season.and_then(|(evidence, _, _)| evidence.receipt.clone()))
                    .flatten();
                let qualified = verified && season.is_none_or(|(_, _, ready)| ready);
                let action = ActionSpec::transaction(ActionTag::DesireReceiptClose, [640, 675], id)
                    .expect("pinned desire receipt");
                Some(RewardPlan::tracked(
                    action,
                    qualified.then_some(GoalFact::Desire(target)),
                    RewardProof::ShopReturn { intermediary: None },
                ))
            }
            _ => idle(),
        }
    }
}
