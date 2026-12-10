//! Card decisions from frame-local evidence and visit-bound selections.
use crate::{
    ActionSpec, ActionTag, Completion, DestinyName, DestinyScoring, DestinySelection, GoalActor,
    GoalFact, GoalKind, GoalLedger, GoalName, InputCommand, LogicalPoint, OpeningDestiny, PageId,
    PageVisit, PauseReason, RuleContext, RuleDecision, TransactionId, is_interrupt_page,
    opening_neutral::{NeutralCatalog, NeutralRarity},
    reward_flow::{RemovalModal, RewardPlan, RewardProof, RewardReadback},
    route_events::NeutralTransition,
};

const SKIP: LogicalPoint = LogicalPoint::new(915, 669);
const CONFIRM: LogicalPoint = LogicalPoint::new(1130, 669);
const CONFIRM_LIST: LogicalPoint = LogicalPoint::new(1150, 669);
const ESCAPE_MENU: LogicalPoint = LogicalPoint::new(1220, 41);
const COPY_CHOICES: [LogicalPoint; 5] = [
    LogicalPoint::new(646, 333),
    LogicalPoint::new(324, 333),
    LogicalPoint::new(968, 333),
    LogicalPoint::new(485, 333),
    LogicalPoint::new(807, 333),
];
const COPY_RETURN: &[PageId] = &[
    PageId::Route,
    PageId::Battle,
    PageId::Event,
    PageId::Safety,
    PageId::Shop,
    PageId::Settlement,
    PageId::CheckpointNotice,
    PageId::ExplorationResult,
];

#[derive(Clone, Debug)]
pub struct CardsConfig {
    pub enabled: bool,
    pub debug: bool,
    pub actor: Option<GoalActor>,
    pub destiny_scoring: Option<DestinyScoring>,
    pub destiny_priority: Vec<DestinyName>,
    pub skip_after_no_removal_preset: bool,
    pub taboo: Option<GoalName>,
}

impl Default for CardsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            debug: false,
            actor: None,
            destiny_scoring: None,
            destiny_priority: Vec::new(),
            skip_after_no_removal_preset: false,
            taboo: None,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum DestinySlot {
    #[default]
    Unread,
    Empty,
    Present(Option<DestinyName>),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum CardIdentity {
    #[default]
    Unread,
    Unmatched,
    Named(GoalName),
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DeckCardId {
    pub row: i16,
    pub column: u8,
    pub preset: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeckCard {
    pub id: DeckCardId,
    pub pin: LogicalPoint,
    pub selected: Option<bool>,
    pub title: Option<GoalName>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeckEvidence {
    pub offset: i32,
    pub bottom: bool,
    pub scrollbar: bool,
    pub presets: Vec<DeckCard>,
    pub ordinary: Option<Vec<DeckCard>>,
    pub loaded: Option<bool>,
    pub removal_required: Option<u8>,
    pub removal_selected: Option<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemovalSource {
    Event,
    Shop,
    Page,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RemovalRequest {
    pub source: RemovalSource,
    pub required: Option<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct CardsEvidence {
    pub readback: RewardReadback,
    pub linked_page: Option<PageId>,
    pub opening_card_expected: bool,
    pub escaping: bool,
    pub other_transaction: bool,
    pub removal_request: Option<RemovalRequest>,
    pub destiny: [DestinySlot; 3],
    pub offered: [CardIdentity; 3],
    /// Alternate titles used only to prove a full opening-card miss; not a source for choosing.
    pub opening_other_titles: [Option<GoalName>; 3],
    pub deck: Option<DeckEvidence>,
    pub confirm_ready: Option<bool>,
    pub actor_selected: [Option<bool>; 3],
    pub recommendations: [Option<bool>; 6],
    pub copy_titles: [Option<GoalName>; 5],
    pub copy_preview_title: Option<GoalName>,
    pub taboo_offer: [Option<GoalName>; 2],
    pub reserved_taboo_copy: bool,
    pub flash_visible: [Option<bool>; 3],
    pub flash_blank_candidate: bool,
    pub flash_exit_visible: Option<bool>,
    pub skip_ready: Option<bool>,
    pub meditation: bool,
    pub meditation_skip_ready: Option<bool>,
    pub flash_unique_warning: bool,
}

#[derive(Clone, Debug)]
struct Selection {
    page: PageId,
    visit: PageVisit,
    at: u64,
    actor: Option<usize>,
    ready_before: bool,
    card: Option<GoalName>,
    taboo_slot: Option<(usize, bool)>,
    submitted: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum RemovalStage {
    #[default]
    Choosing,
    Submitted(u8),
    PartialSubmitted(u8),
    MemoryCanceled,
    ManuallyCanceled,
    Skipped,
}

#[derive(Clone, Debug)]
struct Removal {
    request: RemovalRequest,
    stage: RemovalStage,
    interrupted: bool,
    selected: Vec<DeckCardId>,
    awaiting: Option<(DeckCardId, u64)>,
    preview_sent: bool,
    retried: bool,
    mismatch_since: Option<u64>,
    missing_confirm_since: Option<u64>,
    unread_since: Option<u64>,
    submitted_at: Option<u64>,
}

impl Removal {
    fn new(request: RemovalRequest) -> Self {
        Self {
            request,
            stage: RemovalStage::Choosing,
            interrupted: false,
            selected: Vec::new(),
            awaiting: None,
            preview_sent: false,
            retried: false,
            mismatch_since: None,
            missing_confirm_since: None,
            unread_since: None,
            submitted_at: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct ListState {
    owner: Option<PageId>,
    anchor: Option<(DeckEvidence, u64)>,
    selected: Option<(DeckCardId, u64)>,
    ready_at: u64,
    scrolled_from: Option<i32>,
    scrolls: u8,
    scans: u8,
    stalls: u8,
    top_seen: bool,
    submitted: bool,
    unread_since: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct FlashScan {
    first: u64,
    sequence: u64,
    frames: u8,
    empty: bool,
    ambiguous: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OpeningCardPhase {
    Seek,
    Offer,
    Restart,
    Done,
}

#[derive(Clone, Debug)]
struct OpeningCard {
    target: GoalName,
    rarity: NeutralRarity,
    phase: OpeningCardPhase,
    miss: Option<([GoalName; 3], u64, u64)>,
}

#[derive(Clone, Debug, Default)]
pub struct CardsState {
    opening: OpeningDestiny,
    opening_card: Option<OpeningCard>,
    held_card: Option<GoalName>,
    seen: Option<(PageId, PageVisit)>,
    entered_at: u64,
    choice: Option<Selection>,
    removal: Option<Removal>,
    no_removal_preset: bool,
    list: ListState,
    actor_attempts: u8,
    taboo_fallback: Option<PageVisit>,
    borrowed: bool,
    flash_scan: Option<FlashScan>,
    blank_skip_sent: bool,
    flash_selected: Option<(PageId, usize)>,
    flash_denied: [bool; 3],
}

impl CardsState {
    pub fn start_round(&mut self) {
        *self = Self {
            opening: OpeningDestiny::started(),
            ..Self::default()
        };
    }

    pub fn held_card(&self) -> Option<GoalName> {
        self.held_card.clone()
    }

    pub(crate) fn arm_opening_card(
        &mut self,
        goals: &GoalLedger,
        catalog: &NeutralCatalog,
        season: Option<u8>,
    ) {
        let Some(goal) = goals.live(GoalKind::Card) else {
            return;
        };
        let Some(&target) = goal.accepted.first() else {
            return;
        };
        let Some(card) = catalog.configured.get(target.as_str()) else {
            return;
        };
        if card.rarity.opening_drop() && card.available_in(season) {
            self.opening_card = Some(OpeningCard {
                target: target.clone(),
                rarity: card.rarity,
                phase: OpeningCardPhase::Seek,
                miss: None,
            });
        }
    }

    pub(crate) fn opening_card_rarity(&self) -> Option<NeutralRarity> {
        self.opening_card
            .as_ref()
            .filter(|card| card.phase == OpeningCardPhase::Seek)
            .map(|card| card.rarity)
    }

    pub(crate) fn observe_opening_card(&mut self, transition: NeutralTransition) {
        if let Some(card) = self
            .opening_card
            .as_mut()
            .filter(|card| card.phase == OpeningCardPhase::Seek)
        {
            card.phase = match transition {
                NeutralTransition::Offer => OpeningCardPhase::Offer,
                NeutralTransition::Restart => OpeningCardPhase::Restart,
            };
        }
    }

    pub(crate) fn restart_opening_card(&self) -> bool {
        self.opening_card.as_ref().is_some_and(|card| {
            matches!(
                card.phase,
                OpeningCardPhase::Offer | OpeningCardPhase::Restart
            )
        })
    }

    pub(crate) fn opening_card_held(&self, held: &GoalName) -> bool {
        self.opening_card
            .as_ref()
            .is_some_and(|card| card.phase == OpeningCardPhase::Offer && &card.target == held)
    }

    pub(crate) fn confirm_opening_card(&mut self, name: &GoalName) {
        if let Some(card) = self
            .opening_card
            .as_mut()
            .filter(|card| card.phase == OpeningCardPhase::Offer && &card.target == name)
        {
            card.phase = OpeningCardPhase::Done;
        }
    }

    pub fn protect_modal(&self) -> bool {
        self.removal.is_some()
    }

    pub fn removal_submitted(&self) -> bool {
        self.removal.as_ref().is_some_and(|request| {
            matches!(
                request.stage,
                RemovalStage::Submitted(_) | RemovalStage::PartialSubmitted(_)
            )
        })
    }

    pub fn interrupt_removal(&mut self) {
        if let Some(removal) = &mut self.removal {
            removal.interrupted = true;
        }
    }

    pub fn verified_cancel(&mut self, tag: ActionTag) {
        if matches!(
            tag,
            ActionTag::RemovalConfirm | ActionTag::RemovalPartialConfirm
        ) && let Some(removal) = &mut self.removal
        {
            removal.stage = RemovalStage::ManuallyCanceled;
            removal.selected.clear();
            removal.awaiting = None;
            self.list = ListState::default();
        } else if tag == ActionTag::EventCopyReceipt {
            self.list.submitted = true;
        }
    }

    pub fn expire_transaction(&mut self, tag: ActionTag) {
        self.verified_cancel(tag);
    }

    pub fn observe_confirmed(&mut self, ctx: &RuleContext, obs: &CardsEvidence) {
        if !ctx.frame.is_complete() || ctx.frame.flags.network_retry {
            return;
        }
        let page = ctx.frame.page;
        if self.seen == Some((page, ctx.visit)) {
            return;
        }
        let previous = self.seen.map(|(page, _)| page);
        self.opening
            .observe_entry(page, ctx.frame.quality, obs.linked_page.or(previous));
        self.seen = Some((page, ctx.visit));
        self.entered_at = ctx.now_ms;
        let on_list = matches!(page, PageId::FlashList | PageId::CopyList | PageId::Removal);
        let same_list =
            previous == Some(page) && page == PageId::CopyList && ctx.frame.subtype == Some(2);
        if on_list
            && (self.list.owner != Some(page)
                || !same_list && !previous.is_some_and(is_interrupt_page))
        {
            self.list = ListState {
                owner: Some(page),
                ..Default::default()
            };
        }
        if !is_interrupt_page(page) {
            if page != PageId::CardRecipient
                && !matches!(page, PageId::CardOffer | PageId::TrainingCard)
            {
                self.held_card = None;
            }
            if page != PageId::Removal
                && self.removal.as_ref().is_some_and(|r| {
                    matches!(
                        r.stage,
                        RemovalStage::Skipped | RemovalStage::ManuallyCanceled
                    )
                })
            {
                self.removal = None;
            }
            if !matches!(page, PageId::CharacterFlash | PageId::CharacterCopy) {
                self.actor_attempts = 0;
            }
            if !matches!(
                page,
                PageId::FlashList
                    | PageId::CopyList
                    | PageId::CharacterFlash
                    | PageId::CharacterCopy
            ) {
                self.borrowed = false;
            }
        }
        if !matches!(
            page,
            PageId::FlashEffect
                | PageId::FlashEffectNext
                | PageId::Confirmation
                | PageId::CardDetail
        ) {
            self.flash_scan = None;
            self.blank_skip_sent = false;
            self.flash_selected = None;
            self.flash_denied = [false; 3];
        }
    }

    pub fn acknowledge_receipt(&mut self, evidence: &RewardReadback) {
        if evidence.removal_complete || evidence.removal_count.is_some() {
            self.removal = None;
            self.list = ListState::default();
        }
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        evidence: &CardsEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        self.observe_confirmed(ctx, evidence);
        if !ctx.frame.is_complete() {
            return None;
        }
        use PageId::*;
        let page = ctx.frame.page;
        Some(match page {
            Confirmation => return self.modal(ctx, cfg, evidence, ledger, tx),
            CardDetail => return self.preview(ctx),
            OpeningDestiny => self.destiny(ctx, cfg, evidence, ledger),
            CharacterFlash | CharacterCopy => self.character(ctx, cfg, evidence),
            CardOffer | TrainingCard => self.offer(ctx, cfg, evidence, ledger),
            FlashList | CopyList => self.list(ctx, cfg, evidence, ledger, tx),
            Conversion => skip(SKIP),
            Removal => self.remove(ctx, cfg, evidence, ledger, tx),
            FlashEffect | FlashEffectNext => self.flash(ctx, cfg, evidence),
            TabooOffer => self.taboo_offer(ctx, cfg, evidence, ledger),
            _ => return None,
        })
    }
}

fn idle() -> RewardPlan {
    RewardPlan::plain(RuleDecision::Idle)
}

fn hold() -> RewardPlan {
    RewardPlan::plain(RuleDecision::Hold(PauseReason::ActionNeedsUser))
}

fn tap(tag: ActionTag, point: LogicalPoint, completion: Completion) -> RewardPlan {
    RewardPlan::plain(RuleDecision::Offer(
        ActionSpec::input(tag, point, completion).expect("known card tap"),
    ))
}

fn consume(mut plan: RewardPlan) -> RewardPlan {
    plan.commit.consume_opening = true;
    plan
}

fn skip(point: LogicalPoint) -> RewardPlan {
    consume(tap(ActionTag::SkipReward, point, Completion::Advanced))
}

fn escape_menu() -> RewardPlan {
    tap(
        ActionTag::EscapeMenu,
        ESCAPE_MENU,
        Completion::Page(PageId::Escape),
    )
}

fn tracked(
    tag: ActionTag,
    point: LogicalPoint,
    tx: Option<TransactionId>,
    fact: Option<GoalFact>,
    proof: RewardProof,
) -> RewardPlan {
    tx.map_or_else(hold, |tx| {
        RewardPlan::tracked(
            ActionSpec::transaction(tag, point, tx).expect("known card transaction"),
            fact,
            proof,
        )
    })
}

fn actor_index(actor: GoalActor) -> usize {
    match actor {
        GoalActor::Top => 0,
        GoalActor::Middle => 1,
        GoalActor::Bottom => 2,
    }
}

impl CardsState {
    fn choice_for(&self, ctx: &RuleContext) -> Option<&Selection> {
        self.choice
            .as_ref()
            .filter(|choice| choice.page == ctx.frame.page && choice.visit == ctx.visit)
    }

    fn choose(
        &mut self,
        ctx: &RuleContext,
        point: LogicalPoint,
        card: Option<GoalName>,
    ) -> RewardPlan {
        self.choice = Some(Selection {
            page: ctx.frame.page,
            visit: ctx.visit,
            at: ctx.now_ms,
            actor: None,
            ready_before: false,
            card,
            taboo_slot: None,
            submitted: false,
        });
        tap(ActionTag::SelectCard, point, Completion::SamePage)
    }

    fn destiny(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        obs: &CardsEvidence,
        ledger: &GoalLedger,
    ) -> RewardPlan {
        if !cfg.enabled || obs.escaping || obs.opening_card_expected {
            return skip(LogicalPoint::new(975, 669));
        }
        if let Some(choice) = self.choice_for(ctx)
            && !choice.submitted
        {
            if ctx.now_ms.saturating_sub(choice.at) < 500 {
                return idle();
            }
            self.choice
                .as_mut()
                .expect("current destiny selection")
                .submitted = true;
            return tap(
                ActionTag::SimpleRewardConfirm,
                CONFIRM,
                Completion::Advanced,
            );
        }
        if ctx.now_ms.saturating_sub(self.entered_at) < 1000
            || obs.destiny.contains(&DestinySlot::Unread)
        {
            return idle();
        }
        let visible: Vec<_> = obs
            .destiny
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| match slot {
                DestinySlot::Present(name) => Some((index, name.clone())),
                _ => None,
            })
            .collect();
        let points = [639, 325, 953];
        if visible.len() == 1 {
            if self.choice_for(ctx).is_none() {
                self.choose(ctx, CONFIRM, None);
                self.choice
                    .as_mut()
                    .expect("single destiny state")
                    .submitted = true;
                return tap(
                    ActionTag::SimpleRewardConfirm,
                    CONFIRM,
                    Completion::Advanced,
                );
            }
            return self.choose(ctx, LogicalPoint::new(points[visible[0].0], 420), None);
        }
        let Some(scoring) = &cfg.destiny_scoring else {
            return idle();
        };
        let priorities = self
            .opening
            .priorities(&cfg.destiny_priority, ledger.checkpoint() > 0.0);
        let names = visible
            .iter()
            .map(|(_, name)| name.clone())
            .collect::<Vec<_>>();
        match scoring.choose(ledger, &names, priorities, cfg.debug) {
            DestinySelection::Wait | DestinySelection::Single => idle(),
            DestinySelection::StopUnknown => hold(),
            DestinySelection::Skip { .. } => skip(LogicalPoint::new(975, 669)),
            DestinySelection::Choose { index, .. } => {
                self.choose(ctx, LogicalPoint::new(points[visible[index].0], 420), None)
            }
        }
    }

    fn offer(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        obs: &CardsEvidence,
        ledger: &GoalLedger,
    ) -> RewardPlan {
        let training = ctx.frame.page == PageId::TrainingCard;
        let skip_point = if training { CONFIRM } else { SKIP };
        if cfg.enabled && (obs.escaping || training && obs.opening_card_expected) {
            return if training {
                skip(skip_point)
            } else {
                escape_menu()
            };
        }
        if cfg.enabled
            && !training
            && self
                .opening_card
                .as_ref()
                .is_some_and(|card| card.phase == OpeningCardPhase::Restart)
        {
            return if obs.other_transaction {
                idle()
            } else {
                skip(skip_point)
            };
        }
        let opening = cfg.enabled
            && !training
            && self
                .opening_card
                .as_ref()
                .is_some_and(|card| card.phase == OpeningCardPhase::Offer);
        if let Some(choice) = self.choice_for(ctx)
            && !training
            && !choice.submitted
        {
            if obs.other_transaction
                || self.removal.is_some()
                || ctx.now_ms.saturating_sub(choice.at) < 500
            {
                return idle();
            }
            self.held_card = choice.card.clone();
            self.choice
                .as_mut()
                .expect("current card selection")
                .submitted = true;
            return tap(
                ActionTag::SimpleRewardConfirm,
                CONFIRM,
                Completion::Page(PageId::CardRecipient),
            );
        }
        if opening {
            return self.opening_card_offer(ctx, obs, skip_point);
        }
        let mut unknown = false;
        if let Some(need) = cfg.enabled.then(|| ledger.need(GoalKind::Card)).flatten() {
            for (index, candidate) in obs.offered.iter().enumerate() {
                match candidate {
                    CardIdentity::Unread => return idle(),
                    CardIdentity::Unmatched => unknown = true,
                    CardIdentity::Named(name) if need.item.pending().contains(name) => {
                        if training {
                            if obs.other_transaction {
                                return idle();
                            }
                            self.held_card = Some(name.clone());
                            let point = LogicalPoint::new([317, 639, 961][index], 333);
                            return tap(
                                ActionTag::SelectCard,
                                point,
                                Completion::Page(PageId::CardRecipient),
                            );
                        }
                        let point = LogicalPoint::new([345, 639, 933][index], 348);
                        return self.choose(ctx, point, Some(name.clone()));
                    }
                    CardIdentity::Named(_) => {}
                }
            }
        }
        if unknown && cfg.debug {
            return hold();
        }
        self.held_card = None;
        if cfg.enabled && !training && obs.opening_card_expected {
            escape_menu()
        } else {
            skip(skip_point)
        }
    }

    fn opening_card_offer(
        &mut self,
        ctx: &RuleContext,
        obs: &CardsEvidence,
        skip_point: LogicalPoint,
    ) -> RewardPlan {
        if obs.other_transaction || self.choice_for(ctx).is_some_and(|choice| choice.submitted) {
            return idle();
        }
        let card = self.opening_card.as_mut().expect("active opening card");
        if let Some(index) = obs
            .offered
            .iter()
            .position(|candidate| *candidate == CardIdentity::Named(card.target.clone()))
        {
            card.miss = None;
            let name = card.target.clone();
            return self.choose(
                ctx,
                LogicalPoint::new([345, 639, 933][index], 348),
                Some(name),
            );
        }
        let titles = std::array::from_fn(|index| match &obs.offered[index] {
            CardIdentity::Named(name) => Some(name.clone()),
            CardIdentity::Unmatched => obs.opening_other_titles[index].clone(),
            CardIdentity::Unread => None,
        });
        let [Some(left), Some(center), Some(right)] = titles else {
            card.miss = None;
            return idle();
        };
        let observed = [left, center, right];
        if observed.contains(&card.target) {
            card.miss = None;
            return idle();
        }
        if card.miss.as_ref().is_some_and(|(prior, sequence, at)| {
            *prior == observed
                && *sequence != ctx.frame.sequence
                && ctx.now_ms.saturating_sub(*at) >= 250
        }) {
            card.phase = OpeningCardPhase::Restart;
            self.held_card = None;
            return skip(skip_point);
        }
        if card
            .miss
            .as_ref()
            .is_none_or(|(prior, _, _)| *prior != observed)
        {
            card.miss = Some((observed, ctx.frame.sequence, ctx.now_ms));
        }
        idle()
    }

    fn character(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        obs: &CardsEvidence,
    ) -> RewardPlan {
        let flash = ctx.frame.page == PageId::CharacterFlash;
        let child = if flash {
            PageId::FlashList
        } else {
            PageId::CopyList
        };
        let target = actor_index(cfg.actor.unwrap_or(GoalActor::Top));
        if ctx.now_ms.saturating_sub(self.entered_at) < 1000 {
            return idle();
        }
        if let Some(choice) = self.choice_for(ctx)
            && !choice.submitted
        {
            let age = ctx.now_ms.saturating_sub(choice.at);
            if age < 500 {
                return idle();
            }
            let verified = !flash
                || obs.confirm_ready == Some(true)
                    && (!choice.ready_before
                        || choice
                            .actor
                            .is_some_and(|index| obs.actor_selected[index] == Some(true)));
            if verified {
                self.choice
                    .as_mut()
                    .expect("current actor selection")
                    .submitted = true;
                return tap(
                    ActionTag::SimpleRewardConfirm,
                    CONFIRM,
                    Completion::Page(child),
                );
            }
            if age < 2000 {
                return idle();
            }
        }
        if self.actor_attempts >= 4 {
            if cfg.debug {
                return hold();
            }
            if obs.other_transaction || obs.confirm_ready != Some(true) {
                return idle();
            }
            self.borrowed = true;
            return consume(tap(
                ActionTag::SimpleRewardConfirm,
                CONFIRM,
                Completion::Page(child),
            ));
        }
        let selected = if self.actor_attempts < 2 {
            target
        } else if flash {
            (0..3)
                .filter(|i| *i != target)
                .nth(usize::from(self.actor_attempts - 2))
                .expect("actor fallback")
        } else {
            (target + usize::from(self.actor_attempts) - 1) % 3
        };
        self.actor_attempts += 1;
        self.borrowed = selected != target;
        let plan = self.choose(ctx, LogicalPoint::new([313, 640, 967][selected], 359), None);
        let choice = self.choice.as_mut().expect("new actor selection");
        choice.actor = Some(selected);
        choice.ready_before = obs.confirm_ready != Some(false);
        if cfg.enabled { consume(plan) } else { plan }
    }

    fn taboo_offer(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        obs: &CardsEvidence,
        ledger: &GoalLedger,
    ) -> RewardPlan {
        if let Some(choice) = self.choice_for(ctx)
            && !choice.submitted
        {
            let age = ctx.now_ms.saturating_sub(choice.at);
            if age < 500 {
                return idle();
            }
            if let Some((slot, retried)) = choice.taboo_slot
                && (obs.taboo_offer[slot] != choice.card || obs.confirm_ready != Some(true))
            {
                if age < 1500 {
                    return idle();
                }
                if !retried
                    && obs.confirm_ready == Some(false)
                    && obs.taboo_offer[slot] == choice.card
                {
                    let plan = self.choose(
                        ctx,
                        LogicalPoint::new([224, 819][slot], 364),
                        choice.card.clone(),
                    );
                    self.choice.as_mut().expect("known taboo retry").taboo_slot =
                        Some((slot, true));
                    return consume(plan);
                }
                self.taboo_fallback = Some(ctx.visit);
            } else {
                self.choice
                    .as_mut()
                    .expect("current taboo selection")
                    .submitted = true;
                return tap(
                    ActionTag::SimpleRewardConfirm,
                    CONFIRM,
                    Completion::Page(PageId::CardRecipient),
                );
            }
        }
        if cfg.enabled
            && !obs.escaping
            && self.taboo_fallback != Some(ctx.visit)
            && let Some(target) = cfg
                .taboo
                .as_ref()
                .filter(|name| ledger.wants(GoalKind::Taboo, Some(name)))
            && obs.confirm_ready == Some(false)
        {
            if let Some(index) = obs
                .taboo_offer
                .iter()
                .position(|name| name.as_ref() == Some(target))
            {
                let plan = self.choose(
                    ctx,
                    LogicalPoint::new([224, 819][index], 364),
                    Some(target.clone()),
                );
                self.choice.as_mut().expect("new taboo choice").taboo_slot = Some((index, false));
                return consume(plan);
            }
            if obs.taboo_offer.iter().any(Option::is_none)
                && ctx.now_ms.saturating_sub(self.entered_at) < 1200
            {
                return idle();
            }
        }
        let plan = self.choose(ctx, LogicalPoint::new(224, 364), None);
        if cfg.enabled { consume(plan) } else { plan }
    }
}

impl ListState {
    fn stable(&mut self, view: &DeckEvidence, now: u64, jitter: u16) -> bool {
        let same = |old: &DeckEvidence| {
            old.offset.abs_diff(view.offset) <= u32::from(jitter)
                && old.bottom == view.bottom
                && old.removal_required == view.removal_required
                && old.presets.len() == view.presets.len()
                && old.presets.iter().zip(&view.presets).all(|(a, b)| {
                    a.id == b.id
                        && a.pin
                            .0
                            .iter()
                            .zip(b.pin.0)
                            .all(|(a, b)| a.abs_diff(b) <= jitter)
                })
        };
        if let Some((old, since)) = &self.anchor
            && same(old)
        {
            return now.saturating_sub(*since) >= 500;
        }
        self.anchor = Some((view.clone(), now));
        false
    }

    fn scroll(
        &mut self,
        ctx: &RuleContext,
        view: &DeckEvidence,
        up: bool,
        shop: bool,
    ) -> RewardPlan {
        let (from, to) = if up { (260, 560) } else { (560, 260) };
        self.ready_at = ctx.now_ms.saturating_add(2000);
        self.anchor = None;
        self.scrolled_from = Some(view.offset);
        self.scrolls += 1;
        self.scans += u8::from(!up);
        let command = InputCommand::Swipe {
            from: LogicalPoint::new(1210, from),
            to: LogicalPoint::new(1210, to),
            path: Box::new([]),
            duration_ms: if shop { 350 } else { 500 },
            end_hold_ms: if shop { 250 } else { 500 },
        };
        RewardPlan::plain(RuleDecision::Offer(
            ActionSpec::with_input(ActionTag::Scroll, command, Completion::SamePage)
                .expect("known card scroll"),
        ))
    }

    fn settle_scroll(&mut self, view: &DeckEvidence, now: u64) -> bool {
        if let Some(before) = self.scrolled_from {
            let still = before.abs_diff(view.offset) <= 2;
            if still && now < self.ready_at {
                return false;
            }
            self.stalls = if still {
                self.stalls.saturating_add(1)
            } else {
                0
            };
            self.scrolled_from = None;
        }
        true
    }
}

fn list_card_point(card: &DeckCard) -> Option<LogicalPoint> {
    let [x, y] = card.pin.0;
    Some(LogicalPoint::new(x.checked_sub(50)?, y.checked_add(50)?)).filter(|p| p.in_bounds())
}

impl CardsState {
    fn modal(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        obs: &CardsEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        if obs.flash_unique_warning
            && let Some((page, picked)) = self.flash_selected
        {
            self.flash_denied[picked % 3] = true;
            return Some(tap(
                ActionTag::DismissModal,
                LogicalPoint::new(435, 454),
                Completion::Page(page),
            ));
        }
        let request = self.removal.as_mut()?;
        let modal = obs.readback.removal_modal;
        Some(match (request.stage, modal) {
            (RemovalStage::Submitted(count), Some(RemovalModal::Partial))
                if count == 1
                    && request.request.required == Some(2)
                    && !request.interrupted
                    && tx.is_some() =>
            {
                request.stage = RemovalStage::PartialSubmitted(count);
                request.submitted_at = Some(ctx.now_ms);
                tracked(
                    ActionTag::RemovalPartialConfirm,
                    LogicalPoint::new(843, 454),
                    tx,
                    removal_fact(ledger, count),
                    RewardProof::Removal { count },
                )
            }
            (
                RemovalStage::Submitted(_)
                | RemovalStage::PartialSubmitted(_)
                | RemovalStage::MemoryCanceled,
                Some(RemovalModal::MemoryLimit),
            ) if matches!(
                request.request.source,
                RemovalSource::Event | RemovalSource::Page
            ) =>
            {
                request.stage = RemovalStage::MemoryCanceled;
                tap(
                    ActionTag::RemovalMemoryLimitCancel,
                    LogicalPoint::new(435, 454),
                    Completion::Page(PageId::Removal),
                )
            }
            (RemovalStage::Skipped, Some(RemovalModal::Skip))
                if !request.interrupted || !cfg.debug =>
            {
                tap(
                    ActionTag::DismissModal,
                    LogicalPoint::new(843, 454),
                    Completion::Advanced,
                )
            }
            (RemovalStage::PartialSubmitted(_), Some(RemovalModal::Partial))
                if cfg.debug || obs.other_transaction =>
            {
                idle()
            }
            (_, Some(RemovalModal::Partial)) if cfg.debug => idle(),
            (_, Some(RemovalModal::Partial | RemovalModal::MemoryLimit)) if !cfg.debug => {
                request.stage = RemovalStage::MemoryCanceled;
                tap(
                    ActionTag::RemovalMemoryLimitCancel,
                    LogicalPoint::new(435, 454),
                    Completion::Page(PageId::Removal),
                )
            }
            _ => hold(),
        })
    }

    fn preview(&mut self, ctx: &RuleContext) -> Option<RewardPlan> {
        let subtype = ctx.frame.subtype.unwrap_or_default();
        if matches!(subtype, 0 | 2) && self.removal.is_none() {
            self.list.selected = None;
            self.list.anchor = None;
            return None;
        }
        let request = self.removal.as_mut()?;
        if subtype == 1 && request.stage == RemovalStage::Choosing {
            request.awaiting = None;
            request.preview_sent = false;
            self.list.anchor = None;
        }
        if subtype != 3
            || request.stage != RemovalStage::Choosing
            || request.interrupted
            || request.awaiting.is_none()
        {
            return None;
        }
        if request.preview_sent {
            return Some(idle());
        }
        request.preview_sent = true;
        Some(tap(
            ActionTag::RemovalPreviewSelect,
            LogicalPoint::new(815, 670),
            Completion::Page(PageId::Removal),
        ))
    }

    fn remove(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        obs: &CardsEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        use RemovalStage::*;
        if !cfg.enabled || obs.escaping || obs.opening_card_expected {
            return skip(SKIP);
        }
        if self.removal.is_none() {
            let request = match obs.removal_request {
                Some(request) => request,
                None if obs.linked_page.is_none() || obs.linked_page == Some(PageId::Shop) => {
                    return skip(SKIP);
                }
                None => RemovalRequest {
                    source: RemovalSource::Page,
                    required: None,
                },
            };
            self.removal = Some(Removal::new(request));
        }
        let request = self.removal.as_mut().expect("removal request");
        if matches!(request.stage, MemoryCanceled | ManuallyCanceled) {
            return safe_remove_skip(request);
        }
        if request.interrupted {
            return if cfg.debug {
                hold()
            } else if obs.other_transaction {
                idle()
            } else {
                leave_removal(request, obs)
            };
        }
        if !cfg.debug
            && !obs.other_transaction
            && (matches!(request.stage, Submitted(_) | PartialSubmitted(_))
                && request
                    .submitted_at
                    .is_some_and(|sent| ctx.now_ms.saturating_sub(sent) >= 6000)
                || request.stage == Choosing
                    && ctx.now_ms.saturating_sub(self.entered_at) >= 90_000)
        {
            return leave_removal(request, obs);
        }
        if request.stage != Choosing || ctx.now_ms.saturating_sub(self.entered_at) < 1000 {
            return idle();
        }
        if cfg.skip_after_no_removal_preset && self.no_removal_preset {
            return safe_remove_skip(request);
        }
        let Some((view, required)) = obs.deck.as_ref().and_then(|view| {
            view.removal_required
                .filter(|required| (1..=2).contains(required))
                .map(|required| (view, required))
        }) else {
            let since = *request.unread_since.get_or_insert(ctx.now_ms);
            return if !cfg.debug && ctx.now_ms.saturating_sub(since) >= 3000 {
                leave_removal(request, obs)
            } else {
                idle()
            };
        };
        request.unread_since = None;
        let mismatched = request
            .request
            .required
            .is_some_and(|expected| expected != required);
        let unowned_shop =
            request.request.required.is_none() && request.request.source == RemovalSource::Shop;
        if mismatched || unowned_shop {
            return if cfg.debug {
                hold()
            } else {
                leave_removal(request, obs)
            };
        }
        request.request.required = Some(required);
        if !self.list.settle_scroll(view, ctx.now_ms)
            || !self
                .list
                .stable(view, ctx.now_ms, if cfg.debug { 0 } else { 2 })
        {
            return idle();
        }
        let shop = request.request.source == RemovalSource::Shop;
        if !self.list.top_seen && view.offset > 1 {
            if self.list.scrolls >= 36 || self.list.stalls >= 2 {
                return removal_unselected_recovery(request, view, obs, cfg);
            }
            return self.list.scroll(ctx, view, true, shop);
        }
        self.list.top_seen = true;
        if let Some((wanted, sent_at)) = request.awaiting {
            if ctx.now_ms.saturating_sub(sent_at) < 1000 {
                return idle();
            }
            let card = view.presets.iter().find(|candidate| candidate.id == wanted);
            match card.and_then(|c| c.selected) {
                Some(true) => {
                    request.selected.push(wanted);
                    request.awaiting = None;
                    request.retried = false;
                    request.preview_sent = false;
                }
                Some(false)
                    if !request.preview_sent
                        && ctx.now_ms.saturating_sub(sent_at)
                            >= if cfg.debug { 3000 } else { 2500 }
                        && view.removal_selected == u8::try_from(request.selected.len()).ok() =>
                {
                    if request.retried {
                        return if obs.skip_ready == Some(true) {
                            safe_remove_skip(request)
                        } else {
                            idle()
                        };
                    }
                    request.retried = true;
                    if let Some(point) = card.and_then(list_card_point) {
                        request.awaiting = Some((wanted, ctx.now_ms));
                        return tap(ActionTag::SelectCard, point, Completion::SamePage);
                    }
                    return idle();
                }
                _ => return idle(),
            }
        }
        let count = request.selected.len() as u8;
        if count < required {
            if let Some(card) = view
                .presets
                .iter()
                .find(|c| !request.selected.contains(&c.id))
            {
                if card.selected == Some(false)
                    && let Some(point) = list_card_point(card)
                {
                    request.awaiting = Some((card.id, ctx.now_ms));
                    self.list.anchor = None;
                    return tap(ActionTag::SelectCard, point, Completion::SamePage);
                }
                return idle();
            }
            if !view.bottom
                && self.list.scrolls < 36
                && self.list.scans < 12
                && self.list.stalls < 2
            {
                return self.list.scroll(ctx, view, false, shop);
            }
            if !view.bottom {
                return removal_unselected_recovery(request, view, obs, cfg);
            }
            if count == 0 {
                if view.loaded != Some(true) {
                    return idle();
                }
                self.no_removal_preset |= cfg.skip_after_no_removal_preset;
                return safe_remove_skip(request);
            }
        }
        let visible_matches = view
            .presets
            .iter()
            .all(|c| c.selected == Some(request.selected.contains(&c.id)));
        let single_footer_absent = count == 1
            && required == 1
            && view.removal_selected == Some(0)
            && view
                .presets
                .iter()
                .any(|c| request.selected.contains(&c.id));
        if !visible_matches || !(view.removal_selected == Some(count) || single_footer_absent) {
            let since = *request.mismatch_since.get_or_insert(ctx.now_ms);
            return if ctx.now_ms.saturating_sub(since) >= 1000 {
                safe_remove_skip(request)
            } else {
                idle()
            };
        }
        request.mismatch_since = None;
        if obs.confirm_ready != Some(true) {
            let since = *request.missing_confirm_since.get_or_insert(ctx.now_ms);
            return if !cfg.debug
                && obs.skip_ready == Some(true)
                && ctx.now_ms.saturating_sub(since) >= 2500
            {
                safe_remove_skip(request)
            } else {
                idle()
            };
        }
        if tx.is_none() || obs.other_transaction {
            return hold();
        }
        request.stage = Submitted(count);
        request.submitted_at = Some(ctx.now_ms);
        tracked(
            ActionTag::RemovalConfirm,
            CONFIRM_LIST,
            tx,
            removal_fact(ledger, count),
            RewardProof::Removal { count },
        )
    }
}

fn removal_fact(ledger: &GoalLedger, count: u8) -> Option<GoalFact> {
    (ledger.quota_remaining().remove > 0).then_some(GoalFact::Remove(u32::from(count)))
}

fn leave_removal(request: &mut Removal, obs: &CardsEvidence) -> RewardPlan {
    if obs.skip_ready == Some(false) {
        request.stage = RemovalStage::Skipped;
        return consume(back());
    }
    safe_remove_skip(request)
}

fn back() -> RewardPlan {
    RewardPlan::plain(RuleDecision::Offer(
        ActionSpec::with_input(
            ActionTag::RecoveryBack,
            InputCommand::Back,
            Completion::Departed,
        )
        .expect("known reward back action"),
    ))
}

fn safe_remove_skip(request: &mut Removal) -> RewardPlan {
    request.stage = RemovalStage::Skipped;
    consume(tap(
        ActionTag::RemovalSafeSkip,
        SKIP,
        Completion::OneOf(&[
            PageId::Route,
            PageId::Event,
            PageId::Safety,
            PageId::Shop,
            PageId::Settlement,
            PageId::ExplorationResult,
            PageId::EquipmentRecipient,
            PageId::Confirmation,
        ]),
    ))
}

fn removal_unselected_recovery(
    request: &mut Removal,
    view: &DeckEvidence,
    obs: &CardsEvidence,
    cfg: &CardsConfig,
) -> RewardPlan {
    if cfg.debug {
        hold()
    } else if request.selected.is_empty()
        && view.removal_selected == Some(0)
        && obs.confirm_ready == Some(false)
    {
        safe_remove_skip(request)
    } else {
        idle()
    }
}

impl CardsState {
    fn list(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        obs: &CardsEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> RewardPlan {
        let copy = ctx.frame.page == PageId::CopyList;
        let subtype = ctx.frame.subtype.unwrap_or_default();
        let reserved = obs
            .reserved_taboo_copy
            .then_some(cfg.taboo.as_ref())
            .flatten()
            .filter(|name| ledger.wants(GoalKind::Taboo, Some(name)));
        if copy && subtype == 1 {
            return self.copy_choices(ctx, cfg, obs, ledger, tx, reserved);
        }
        if copy && subtype == 2 {
            let Some((_, selected_at)) = self.list.selected else {
                return tap(
                    ActionTag::CopyPresetConfirm,
                    LogicalPoint::new(465, 670),
                    Completion::Advanced,
                );
            };
            let age = ctx.now_ms.saturating_sub(selected_at);
            if obs.reserved_taboo_copy && reserved.is_none()
                || reserved.is_some_and(|name| obs.copy_preview_title.as_ref() != Some(name))
            {
                return if age < 1500 {
                    idle()
                } else {
                    tap(
                        ActionTag::CopyPresetConfirm,
                        LogicalPoint::new(465, 670),
                        Completion::Advanced,
                    )
                };
            }
            if age < 1000 || self.list.submitted {
                return idle();
            }
            self.list.submitted = true;
            return copy_confirm(LogicalPoint::new(815, 670), tx, ledger, reserved);
        }
        if copy && subtype != 0 {
            return idle();
        }
        let reflash = !copy && subtype == 1;
        if copy
            && (!cfg.enabled
                || obs.escaping
                || obs.opening_card_expected
                || self.borrowed
                || obs.reserved_taboo_copy && reserved.is_none())
        {
            return skip(SKIP);
        }
        if self.list.submitted || ctx.now_ms.saturating_sub(self.entered_at) < 1000 {
            return idle();
        }
        if self.borrowed && !copy && obs.skip_ready == Some(true) && !obs.other_transaction {
            return tap(ActionTag::BorrowedFlashSkip, SKIP, Completion::Advanced);
        }
        let Some(view) = obs.deck.as_ref() else {
            return self.list_unread(ctx, cfg, obs, None, copy, reflash);
        };
        if !self.list.settle_scroll(view, ctx.now_ms) {
            return idle();
        }
        if let Some((target, at)) = self.list.selected {
            if ctx.now_ms.saturating_sub(at) < 1000 {
                return idle();
            }
            let listed = view
                .presets
                .iter()
                .chain(view.ordinary.iter().flatten())
                .any(|c| {
                    c.id == target
                        && c.selected == Some(true)
                        && reserved.is_none_or(|name| c.title.as_ref() == Some(name))
                });
            if obs.confirm_ready == Some(true) && listed {
                if obs.other_transaction {
                    return idle();
                }
                self.list.submitted = true;
                return if copy {
                    copy_confirm(CONFIRM_LIST, tx, ledger, reserved)
                } else {
                    consume(tap(
                        ActionTag::FlashPresetConfirm,
                        CONFIRM_LIST,
                        Completion::OneOf(&[PageId::FlashEffect, PageId::FlashEffectNext]),
                    ))
                };
            }
            if ctx.now_ms.saturating_sub(at) < 3000 {
                return idle();
            }
            return if copy || reflash {
                skip(SKIP)
            } else {
                self.list_unread(ctx, cfg, obs, Some(view), copy, reflash)
            };
        }
        if (copy || reflash)
            && !view.scrollbar
            && view.presets.is_empty()
            && view.loaded != Some(true)
        {
            self.list.anchor = None;
            return idle();
        }
        if !self.list.stable(view, ctx.now_ms, 0) {
            return idle();
        }
        if obs.confirm_ready != Some(false) {
            return if copy || reflash {
                skip(SKIP)
            } else {
                self.list_unread(ctx, cfg, obs, Some(view), copy, reflash)
            };
        }
        let finite = self.list.scrolls >= 36 || self.list.scans >= 12;
        if !self.list.top_seen
            && view.offset > 1
            && !self.borrowed
            && self.list.stalls < 2
            && !finite
        {
            return self.list.scroll(ctx, view, true, false);
        }
        self.list.top_seen = true;
        if !self.borrowed
            && let Some(card) = view
                .presets
                .iter()
                .find(|c| reserved.is_none_or(|name| c.title.as_ref() == Some(name)))
        {
            return self.preset_select(ctx, card);
        }
        if reserved.is_some()
            && view.presets.iter().any(|card| card.title.is_none())
            && self
                .list
                .anchor
                .as_ref()
                .is_some_and(|(_, since)| ctx.now_ms.saturating_sub(*since) < 1400)
        {
            return idle();
        }
        if !view.bottom && !self.borrowed && self.list.stalls < 2 && !finite {
            return self.list.scroll(ctx, view, false, false);
        }
        if copy || reflash {
            return skip(SKIP);
        }
        match obs.flash_exit_visible {
            Some(true) => skip(SKIP),
            Some(false) if !obs.other_transaction => {
                if let Some(card) = view.ordinary.as_ref().and_then(|cards| cards.first()) {
                    self.preset_select(ctx, card)
                } else {
                    self.list_unread(ctx, cfg, obs, Some(view), copy, reflash)
                }
            }
            _ => self.list_unread(ctx, cfg, obs, Some(view), copy, reflash),
        }
    }

    fn preset_select(&mut self, ctx: &RuleContext, card: &DeckCard) -> RewardPlan {
        if card.selected != Some(false) {
            return idle();
        }
        let Some(point) = list_card_point(card) else {
            return idle();
        };
        self.list.selected = Some((card.id, ctx.now_ms));
        self.list.anchor = None;
        self.list.unread_since = None;
        tap(ActionTag::PresetListSelect, point, Completion::SamePage)
    }

    fn list_unread(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        obs: &CardsEvidence,
        view: Option<&DeckEvidence>,
        copy: bool,
        reflash: bool,
    ) -> RewardPlan {
        if copy || reflash || obs.other_transaction || self.flash_denied.contains(&true) {
            return idle();
        }
        let since = *self.list.unread_since.get_or_insert(ctx.now_ms);
        if ctx.now_ms.saturating_sub(since) < 2500 {
            return idle();
        }
        if cfg.debug {
            return hold();
        }
        if obs.skip_ready == Some(true) {
            return consume(tap(
                ActionTag::FlashListRecovery,
                SKIP,
                Completion::Advanced,
            ));
        }
        if self.list.selected.is_none()
            && obs.confirm_ready == Some(false)
            && let Some(card) = view
                .and_then(|v| v.ordinary.as_ref())
                .into_iter()
                .flatten()
                .min_by_key(|c| c.pin.0[0].abs_diff(690))
        {
            return self.preset_select(ctx, card);
        }
        idle()
    }

    fn copy_choices(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        obs: &CardsEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
        reserved: Option<&GoalName>,
    ) -> RewardPlan {
        if self.borrowed
            || !cfg.enabled
            || obs.reserved_taboo_copy && (reserved.is_none() || obs.escaping)
        {
            return skip(CONFIRM);
        }
        if self.list.submitted {
            return idle();
        }
        if let Some((_, point)) = COPY_CHOICES.into_iter().enumerate().find(|(index, _)| {
            obs.recommendations[*index] == Some(true)
                && reserved.is_none_or(|name| obs.copy_titles[*index].as_ref() == Some(name))
        }) {
            if obs.other_transaction {
                return idle();
            }
            self.list.submitted = true;
            return copy_confirm(point, tx, ledger, reserved);
        }
        let unread = obs.recommendations[..5].iter().any(Option::is_none);
        let grace = if reserved.is_some() {
            2000
        } else if unread {
            3000
        } else {
            1000
        };
        if ctx.now_ms.saturating_sub(self.entered_at) < grace {
            return idle();
        }
        skip(CONFIRM)
    }
}

fn copy_confirm(
    point: LogicalPoint,
    tx: Option<TransactionId>,
    ledger: &GoalLedger,
    reserved: Option<&GoalName>,
) -> RewardPlan {
    let mut facts = Vec::new();
    if let Some(name) = reserved {
        facts.push(GoalFact::Taboo(name.clone()));
    }
    if ledger.quota_remaining().copy > 0 {
        facts.push(GoalFact::Copy(1));
    }
    if facts.is_empty() {
        return consume(tap(
            ActionTag::CopyPresetConfirm,
            point,
            Completion::Advanced,
        ));
    }
    let proof = if reserved.is_some() {
        RewardProof::NamedReward
    } else {
        RewardProof::CopyReward(COPY_RETURN)
    };
    tx.map_or_else(hold, |tx| {
        consume(RewardPlan::tracked_many(
            ActionSpec::transaction(ActionTag::EventCopyReceipt, point, tx)
                .expect("known copy transaction"),
            facts,
            proof,
        ))
    })
}

impl CardsState {
    fn flash(&mut self, ctx: &RuleContext, cfg: &CardsConfig, obs: &CardsEvidence) -> RewardPlan {
        let divine = ctx.frame.page == PageId::FlashEffectNext;
        let count = if divine { 6 } else { 3 };
        if self.borrowed && obs.other_transaction {
            return idle();
        }
        if self.borrowed && obs.skip_ready == Some(true) {
            return tap(ActionTag::FlashEffectSkip, SKIP, Completion::Advanced);
        }
        let allowed = |index: usize| !self.flash_denied[index % 3];
        let available: Vec<_> = (0..count).filter(|i| allowed(*i)).collect();
        if available.is_empty() {
            return if cfg.debug {
                hold()
            } else if obs.skip_ready == Some(true) {
                tap(ActionTag::FlashEffectSkip, SKIP, Completion::Advanced)
            } else if obs.meditation && obs.meditation_skip_ready == Some(true) {
                tap(
                    ActionTag::FlashEffectSkip,
                    LogicalPoint::new(1160, 669),
                    Completion::OneOf(&[PageId::Confirmation, PageId::Safety, PageId::Route]),
                )
            } else if obs.other_transaction {
                idle()
            } else {
                back()
            };
        }
        if cfg.enabled
            && !self.borrowed
            && let Some(index) = available
                .iter()
                .copied()
                .find(|i| obs.recommendations[*i] == Some(true))
        {
            return self.pick_flash(ctx, index, true);
        }
        if self.flash_denied.contains(&true)
            && let Some(index) = available
                .iter()
                .copied()
                .find(|i| *i < 3 && obs.flash_visible[*i] == Some(true))
        {
            return self.pick_flash(ctx, index, cfg.enabled);
        }
        let visible = obs.flash_visible.contains(&Some(true));
        let unknown_art = !visible && obs.flash_visible.iter().any(Option::is_none);
        let uncertain = cfg.enabled
            && !self.borrowed
            && available.iter().any(|i| obs.recommendations[*i].is_none());
        let ambiguous = uncertain && !divine && obs.flash_visible.iter().all(|v| *v == Some(true));
        if (unknown_art || uncertain && visible && !ambiguous)
            && (!divine || uncertain)
            && !obs.meditation
            && !self.borrowed
        {
            self.flash_scan = None;
            return idle();
        }
        let empty = (!divine || uncertain) && !visible && !unknown_art;
        if cfg.enabled || empty || self.borrowed {
            let now = ctx.now_ms;
            let scan = self.flash_scan.get_or_insert(FlashScan {
                first: now,
                sequence: 0,
                frames: 0,
                empty,
                ambiguous,
            });
            if scan.empty != empty || scan.ambiguous != ambiguous {
                *scan = FlashScan {
                    first: now,
                    sequence: 0,
                    frames: 0,
                    empty,
                    ambiguous,
                };
            }
            if scan.frames == 0 || scan.sequence != ctx.frame.sequence {
                scan.sequence = ctx.frame.sequence;
                scan.frames = scan.frames.saturating_add(1);
            }
            let age = now.saturating_sub(self.entered_at);
            let grace = if divine { 1750 } else { 1500 };
            if age < grace || now.saturating_sub(scan.first) < 600 || scan.frames < 3 {
                return idle();
            }
            if self.borrowed && cfg.debug {
                return hold();
            }
            if obs.meditation && cfg.enabled && !divine {
                let loaded = obs.flash_visible.iter().all(|v| *v == Some(true));
                if age < 3000 && (!loaded || uncertain || obs.meditation_skip_ready != Some(true)) {
                    return idle();
                }
                return tap(
                    ActionTag::FlashEffectSkip,
                    LogicalPoint::new(1160, 669),
                    Completion::OneOf(&[PageId::Confirmation, PageId::Safety, PageId::Route]),
                );
            }
            if cfg.enabled && !uncertain && !empty && !self.borrowed {
                match obs.skip_ready {
                    Some(true) => {
                        return consume(tap(
                            ActionTag::FlashEffectSkip,
                            SKIP,
                            Completion::Advanced,
                        ));
                    }
                    Some(false) => {}
                    None => return idle(),
                }
            }
            if empty && divine && cfg.debug {
                return hold();
            }
            if empty && !divine && !self.borrowed && !self.blank_skip_sent {
                match obs.skip_ready {
                    Some(true) => {
                        self.blank_skip_sent = true;
                        return tap(ActionTag::FlashEffectSkip, SKIP, Completion::Advanced);
                    }
                    Some(false) => {}
                    None => return idle(),
                }
            }
        }
        let pick = if self.borrowed {
            [1, 0, 2]
                .into_iter()
                .find(|i| allowed(*i) && obs.flash_visible[*i] == Some(true))
                .or_else(|| [1, 0, 2].into_iter().find(|i| allowed(*i)))
        } else if allowed(1) {
            Some(1)
        } else {
            available.first().copied()
        };
        pick.map_or_else(hold, |index| self.pick_flash(ctx, index, cfg.enabled))
    }

    fn pick_flash(&mut self, ctx: &RuleContext, index: usize, consume_opening: bool) -> RewardPlan {
        let divine = ctx.frame.page == PageId::FlashEffectNext;
        self.flash_scan = None;
        self.flash_selected = Some((ctx.frame.page, index));
        let point = if divine {
            LogicalPoint::new(
                [321, 645, 969][index % 3],
                if index < 3 { 299 } else { 319 },
            )
        } else {
            LogicalPoint::new([323, 646, 969][index], 333)
        };
        let plan = tap(
            ActionTag::FlashEffectChoose,
            point,
            Completion::OneOf(&[PageId::Confirmation]),
        );
        if consume_opening { consume(plan) } else { plan }
    }
}

#[cfg(test)]
mod opening_card_tests {
    use super::*;
    use crate::{
        EventQuotas, FrameSnapshot, GoalConfig, GoalSection, GoalTarget,
        opening_neutral::NeutralMetadata,
    };

    #[test]
    fn opening_card_miss_waits_for_complete_distinct_frames_and_target_needs_glyph() {
        let target = GoalName::from("情绪爆发");
        let goals = GoalLedger::new(GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            quotas: EventQuotas::default(),
            targets: vec![GoalTarget::cards(&[(target.clone(), 1, true)]).unwrap()],
        });
        let catalog = NeutralCatalog {
            configured: [(
                target.as_str().to_owned(),
                NeutralMetadata {
                    id: "test".to_owned(),
                    rarity: NeutralRarity::Rare,
                    tag: "ds03".to_owned(),
                },
            )]
            .into(),
            ..Default::default()
        };
        let mut state = CardsState::default();
        state.arm_opening_card(&goals, &catalog, Some(5));
        assert_eq!(state.opening_card_rarity(), None);
        state.arm_opening_card(&goals, &catalog, Some(3));
        assert_eq!(state.opening_card_rarity(), Some(NeutralRarity::Rare));
        state.observe_opening_card(NeutralTransition::Offer);
        let mut evidence = CardsEvidence {
            offered: [
                CardIdentity::Unread,
                CardIdentity::Named("环绕之光".into()),
                CardIdentity::Named("重整旗鼓".into()),
            ],
            ..Default::default()
        };
        let cfg = CardsConfig::default();
        let frame = |state: &mut CardsState, obs: &CardsEvidence, now_ms, seq| {
            state
                .decide(
                    &RuleContext {
                        frame: FrameSnapshot::known(seq, PageId::CardOffer),
                        visit: PageVisit(1),
                        now_ms,
                        has_suspended: false,
                    },
                    &cfg,
                    obs,
                    &goals,
                    None,
                )
                .unwrap()
                .into_decision()
        };
        assert_eq!(frame(&mut state, &evidence, 1000, 10), RuleDecision::Idle);
        evidence.offered[0] = CardIdentity::Unmatched;
        evidence.opening_other_titles[0] = Some(target.clone());
        assert_eq!(frame(&mut state, &evidence, 5000, 11), RuleDecision::Idle);
        evidence.offered[0] = CardIdentity::Named("原子分解".into());
        assert_eq!(frame(&mut state, &evidence, 5500, 12), RuleDecision::Idle);
        assert_eq!(frame(&mut state, &evidence, 6000, 12), RuleDecision::Idle);
        assert!(
            matches!(frame(&mut state, &evidence, 6200, 13), RuleDecision::Offer(spec) if spec.tag()==ActionTag::SkipReward)
        );
        assert!(state.restart_opening_card());

        let mut state = CardsState::default();
        state.arm_opening_card(&goals, &catalog, Some(3));
        state.observe_opening_card(NeutralTransition::Offer);
        evidence.offered = [
            CardIdentity::Unread,
            CardIdentity::Named(target),
            CardIdentity::Unmatched,
        ];
        assert!(
            matches!(frame(&mut state, &evidence, 1000, 10), RuleDecision::Offer(spec)
            if spec.input_command()==&InputCommand::Tap(LogicalPoint::new(639,348)))
        );
    }
}
