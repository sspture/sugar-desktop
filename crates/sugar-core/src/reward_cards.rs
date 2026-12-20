//! Card decisions from frame-local evidence and visit-bound selections.
use crate::{
    ActionSpec, ActionTag, Completion, DestinyName, DestinyScoring, DestinySelection, GoalActor,
    GoalFact, GoalKind, GoalLedger, GoalName, InputCommand, LogicalPoint, OpeningDestiny, PageId,
    PageVisit, PauseReason, Recovery, RuleContext, RuleDecision, TransactionId,
    engine::RuleFeedback,
    is_interrupt_page,
    opening_neutral::{NeutralCatalog, NeutralRarity},
    reward_flow::{RemovalModal, RewardPlan, RewardProof, RewardReadback},
    route_events::NeutralTransition,
};

const SKIP: LogicalPoint = LogicalPoint::new(915, 669);
const FLASH_RIGHT_SKIP: LogicalPoint = LogicalPoint::new(1160, 669);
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
    Unavailable,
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
    pub offer_exhausted: Option<ActionTag>,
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
    pub flash_actor_dimmed: [bool; 3],
    pub recommendations: [Option<bool>; 6],
    pub copy_titles: [Option<GoalName>; 5],
    pub copy_preview_title: Option<GoalName>,
    pub taboo_offer: [Option<GoalName>; 2],
    pub reserved_taboo_copy: bool,
    pub flash_visible: [Option<bool>; 3],
    pub flash_badges: [Option<FlashBadge>; 3],
    pub flash_blank_candidate: bool,
    pub flash_exit_visible: Option<bool>,
    pub skip_ready: Option<bool>,
    pub meditation: bool,
    pub flash_right_skip_ready: Option<bool>,
    pub flash_unique_warning: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlashBadge {
    Ordinary,
    Divine,
}

impl FlashBadge {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ordinary => "普通闪光",
            Self::Divine => "神闪",
        }
    }
}

#[derive(Clone, Debug)]
struct Selection {
    page: PageId,
    visit: PageVisit,
    at: u64,
    slot: Option<usize>,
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
    Leaving,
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
    owner: Option<(PageId, PageVisit)>,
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
    ordinary: Option<usize>,
    all_divine: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OpeningCardPhase {
    Seek,
    Offer,
    Restart,
    Failed(&'static str),
    Done,
}

#[derive(Clone, Debug)]
struct OpeningCard {
    target: GoalName,
    rarity: NeutralRarity,
    phase: OpeningCardPhase,
    review_since: Option<u64>,
    miss: Option<([Option<GoalName>; 3], u64, u64)>,
}

#[derive(Clone, Copy, Debug)]
struct FlashSelection {
    page: PageId,
    visit: PageVisit,
    index: usize,
    backdrop: bool,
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
    flash_pin: Option<(u64, usize)>,
    flash_revealing: bool,
    flash_selected: Option<FlashSelection>,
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
        if self.opening_card.is_some() {
            return;
        }
        if let Some((target, rarity)) = catalog.opening_target(goals, season) {
            self.opening_card = Some(OpeningCard {
                target: target.clone(),
                rarity,
                phase: OpeningCardPhase::Seek,
                review_since: None,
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

    pub(crate) fn opening_restart_reason(&self) -> Option<&'static str> {
        match self.opening_card.as_ref()?.phase {
            OpeningCardPhase::Offer => Some("开局未取得指定中立卡"),
            OpeningCardPhase::Restart => Some("开局未刷到指定中立卡"),
            OpeningCardPhase::Failed(reason) => Some(reason),
            _ => None,
        }
    }

    pub(crate) fn opening_card_held(&self, held: &GoalName) -> bool {
        self.held_card.as_ref() == Some(held)
            && self.opening_restart_reason().is_some()
            && self
                .opening_card
                .as_ref()
                .is_some_and(|card| &card.target == held)
    }

    pub(crate) fn confirm_opening_card(&mut self, name: &GoalName) {
        if let Some(card) = self
            .opening_card
            .as_mut()
            .filter(|card| &card.target == name)
        {
            card.phase = OpeningCardPhase::Done;
        }
    }

    pub fn removal_in_progress(&self) -> bool {
        self.removal.is_some()
    }

    pub(crate) fn no_removal_preset(&self) -> bool {
        self.no_removal_preset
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
        if !ctx.frame.is_complete() || ctx.frame.is_reconnect() {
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
        self.flash_pin = None;
        self.flash_scan = None;
        self.flash_revealing = false;
        self.entered_at = ctx.now_ms;
        let on_list = matches!(page, PageId::FlashList | PageId::CopyList | PageId::Removal);
        let same_list = if page == PageId::FlashList {
            self.list.owner == self.seen
        } else {
            self.list.owner.map(|(owner, _)| owner) == Some(page)
                && (previous.is_some_and(is_interrupt_page)
                    || previous == Some(page)
                        && page == PageId::CopyList
                        && ctx.frame.subtype == Some(2))
        };
        if on_list && !same_list {
            self.list = ListState {
                owner: self.seen,
                ..Default::default()
            };
        }
        // A flash effect completes the list confirmation even though it is an engine interrupt.
        if matches!(page, PageId::FlashEffect | PageId::FlashEffectNext)
            && matches!(self.list.owner, Some((PageId::FlashList, _)))
        {
            self.list = ListState::default();
        }
        if !is_interrupt_page(page) {
            if !on_list {
                self.list = ListState::default();
            }
            // Ending a pick (even by trying Skip) does not revoke a sent confirm.
            // An interrupt can return to the same offer before free assignment.
            let keep_card = if self.opening_restart_reason().is_some() {
                page == PageId::CardRecipient && ctx.frame.subtype != Some(2)
                    || page == PageId::CardOffer && self.choice_for(ctx).is_some()
            } else {
                matches!(
                    page,
                    PageId::CardRecipient | PageId::CardOffer | PageId::TrainingCard
                )
            };
            if !keep_card {
                self.held_card = None;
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
        if !ctx.frame.is_confirmation_dialog()
            && !matches!(
                page,
                PageId::FlashEffect | PageId::FlashEffectNext | PageId::CardDetail
            )
        {
            self.flash_selected = None;
            self.flash_denied = [false; 3];
        }
    }

    pub(crate) fn finish_removal(&mut self) {
        self.removal = None;
        if matches!(self.list.owner, Some((PageId::Removal, _))) {
            self.list = ListState::default();
        }
    }

    pub(crate) fn finish_departed_removal(&mut self, ctx: &RuleContext) -> Option<RemovalSource> {
        if !ctx.frame.is_complete()
            || ctx.frame.is_interrupt()
            || ctx.frame.page == PageId::Removal
            || ctx.has_suspended
        {
            return None;
        }
        let removal = self.removal.as_ref()?;
        match removal.stage {
            RemovalStage::Leaving
            | RemovalStage::ManuallyCanceled
            | RemovalStage::MemoryCanceled => {}
            RemovalStage::Choosing if removal.interrupted => {}
            // Submitted deletions keep their existing receipt path.
            _ => return None,
        }
        let source = removal.request.source;
        self.finish_removal();
        Some(source)
    }

    pub(crate) fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        evidence: &CardsEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
        feedback: RuleFeedback<'_>,
    ) -> Option<RewardPlan> {
        self.observe_confirmed(ctx, evidence);
        if !ctx.frame.is_complete() {
            return None;
        }
        use PageId::*;
        let page = ctx.frame.page;
        Some(match page {
            Confirmation | NetworkDialog if ctx.frame.is_confirmation_dialog() => {
                return self.modal(ctx, cfg, evidence, tx);
            }
            CardDetail => return self.preview(ctx),
            OpeningDestiny => self.destiny(ctx, cfg, evidence, ledger),
            CharacterFlash | CharacterCopy => self.character(ctx, cfg, evidence),
            CardOffer | TrainingCard => self.offer(ctx, cfg, evidence, ledger),
            FlashList | CopyList => self.list(ctx, cfg, evidence, ledger, tx),
            Conversion => skip(SKIP),
            Removal => self.remove(ctx, cfg, evidence, tx, feedback),
            FlashEffect | FlashEffectNext => self.flash(ctx, cfg, evidence, feedback),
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
            slot: None,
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
        use DestinySlot::{Empty, Present, Unread};
        let leave = || skip(LogicalPoint::new(975, 669));
        let point = |index: usize| LogicalPoint::new([639, 325, 953][index], 420);
        if obs.offer_exhausted == Some(ActionTag::SkipReward) {
            return hold();
        }
        if !cfg.enabled
            || obs.escaping
            || obs.opening_card_expected
            || obs.offer_exhausted.is_some()
        {
            return leave();
        }
        let confirm = || {
            tap(
                ActionTag::SimpleRewardConfirm,
                CONFIRM,
                Completion::Advanced,
            )
        };
        if let Some(choice) = self.choice_for(ctx)
            && (!choice.submitted || obs.confirm_ready == Some(true))
        {
            let age = ctx.now_ms.saturating_sub(choice.at);
            if age < 500 {
                return idle();
            }
            if obs.confirm_ready == Some(false) {
                // A disabled button means the selection did not land. The
                // original slot permits one retry, consumed by choose().
                let timeout = ActionTag::SelectCard.policy().timeout_ms;
                if let Some(index) = choice.slot
                    && age >= timeout / 2
                    && matches!(obs.destiny[index], Present(_))
                {
                    return self.choose(ctx, point(index), None);
                }
                return if age < timeout { idle() } else { leave() };
            }
            self.choice
                .as_mut()
                .expect("current destiny selection")
                .submitted = true;
            return confirm();
        }
        let elapsed = ctx.now_ms.saturating_sub(self.entered_at);
        if elapsed < 1000 {
            return idle();
        }
        let slots = &obs.destiny;
        let select = |state: &mut Self, index| {
            let plan = state.choose(ctx, point(index), None);
            state.choice.as_mut().expect("destiny selection").slot = Some(index);
            plan
        };
        // Only a complete single-card layout can be preselected by the game.
        let single = match slots {
            [Present(_), Empty, Empty] => Some(0),
            [Empty, Present(_), Empty] => Some(1),
            [Empty, Empty, Present(_)] => Some(2),
            _ => None,
        };
        if let Some(index) = single {
            return if obs.confirm_ready != Some(false) {
                confirm()
            } else {
                select(self, index)
            };
        }

        let priorities = self
            .opening
            .priorities(&cfg.destiny_priority, ledger.checkpoint() > 0.0);
        let names = slots.iter().map(|slot| match slot {
            DestinySlot::Present(name) => name.as_ref(),
            _ => None,
        });
        if elapsed < 2_500
            && slots.iter().any(|s| matches!(s, Unread | Present(None)))
            && !priorities
                .first()
                .is_some_and(|top| names.clone().flatten().any(|name| name == top))
        {
            return idle();
        }
        match cfg
            .destiny_scoring
            .as_ref()
            .map(|s| s.best_known(ledger, names, priorities, cfg.debug))
        {
            Some(DestinySelection::Choose { index, .. }) => select(self, index),
            Some(DestinySelection::StopUnknown) => hold(),
            _ => leave(),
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
        if cfg.enabled && !training && self.opening_restart_reason().is_some() {
            return self.opening_card_offer(ctx, obs, skip_point);
        }
        if let Some(exhausted) = obs.offer_exhausted {
            return if exhausted == ActionTag::SkipReward {
                hold()
            } else {
                self.skip_offer(ctx, skip_point)
            };
        }
        if !training
            && let Some(choice) = self.choice_for(ctx)
            && let Some(slot) = choice.slot
        {
            // Selection can darken or obscure a title. A different identified card,
            // or the same desired card now visible elsewhere, is a new decision.
            let same = |id: &CardIdentity| matches!(id, CardIdentity::Named(name) if Some(name) == choice.card.as_ref());
            let selection_unavailable =
                obs.offered[slot] == CardIdentity::Unavailable && obs.confirm_ready == Some(false);
            if selection_unavailable
                || !same(&obs.offered[slot])
                    && (matches!(obs.offered[slot], CardIdentity::Named(_))
                        || obs.offered.iter().any(same))
            {
                self.choice = None;
                self.held_card = None;
            } else if !choice.submitted
                || obs.confirm_ready == Some(true) && same(&obs.offered[slot])
            {
                return self.confirm_offer(ctx, obs);
            }
        }
        let mut unknown = false;
        let mut unread = false;
        if let Some(need) = cfg.enabled.then(|| ledger.need(GoalKind::Card)).flatten() {
            for (index, candidate) in obs.offered.iter().enumerate() {
                match candidate {
                    CardIdentity::Unavailable => {}
                    CardIdentity::Unread => unread = true,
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
                        return self.choose_offer(ctx, index, name.clone());
                    }
                    CardIdentity::Named(_) => {}
                }
            }
        }
        // A missing title cannot veto another slot. Only recheck a miss.
        if unread && ctx.now_ms.saturating_sub(self.entered_at) < 2_500 {
            return idle();
        }
        if (unknown || unread) && cfg.debug {
            return hold();
        }
        self.held_card = None;
        if cfg.enabled && !training && obs.opening_card_expected {
            escape_menu()
        } else {
            self.skip_offer(ctx, skip_point)
        }
    }

    fn skip_offer(&self, ctx: &RuleContext, point: LogicalPoint) -> RewardPlan {
        if ctx.frame.page == PageId::CardOffer && ctx.now_ms.saturating_sub(self.entered_at) < 650 {
            idle()
        } else {
            skip(point)
        }
    }

    fn choose_offer(&mut self, ctx: &RuleContext, index: usize, name: GoalName) -> RewardPlan {
        let point = LogicalPoint::new([345, 639, 933][index], 348);
        let plan = self.choose(ctx, point, Some(name));
        self.choice.as_mut().expect("card selection").slot = Some(index);
        plan
    }

    fn confirm_offer(&mut self, ctx: &RuleContext, obs: &CardsEvidence) -> RewardPlan {
        let choice = self.choice.as_mut().expect("current card selection");
        if obs.other_transaction
            || self.removal.is_some()
            || ctx.now_ms.saturating_sub(choice.at) < 500
        {
            return idle();
        }
        self.held_card = choice.card.clone();
        choice.submitted = true;
        tap(
            ActionTag::SimpleRewardConfirm,
            CONFIRM,
            Completion::Page(PageId::CardRecipient),
        )
    }

    fn opening_card_offer(
        &mut self,
        ctx: &RuleContext,
        obs: &CardsEvidence,
        skip_point: LogicalPoint,
    ) -> RewardPlan {
        if obs.other_transaction {
            return idle();
        }
        let choice = self
            .choice_for(ctx)
            .and_then(|c| Some((c.slot?, c.submitted)));
        let card = self.opening_card.as_mut().expect("active opening card");
        if card.phase != OpeningCardPhase::Offer {
            return if obs.offer_exhausted == Some(ActionTag::SkipReward) {
                hold()
            } else {
                self.skip_offer(ctx, skip_point)
            };
        }
        let target = |candidate: &CardIdentity| matches!(candidate, CardIdentity::Named(name) if name == &card.target);
        if let Some(index) = choice
            .map(|(slot, _)| slot)
            .filter(|&slot| target(&obs.offered[slot]))
            .or_else(|| obs.offered.iter().position(target))
        {
            card.miss = None;
            card.review_since = None;
            if obs.offer_exhausted == Some(ActionTag::SimpleRewardConfirm) {
                card.phase = OpeningCardPhase::Failed("开局中立卡确认后未进入分配");
                return self.skip_offer(ctx, skip_point);
            }
            // Only a timed-out confirmation reaches the rule again on this offer.
            // The initial confirm keeps its usual timing even if the button is dim.
            if let Some((slot, submitted)) = choice
                && slot == index
                && (!submitted || obs.confirm_ready == Some(true))
            {
                return self.confirm_offer(ctx, obs);
            }
            let name = card.target.clone();
            return self.choose_offer(ctx, index, name);
        }
        let observed = std::array::from_fn(|index| match &obs.offered[index] {
            CardIdentity::Named(name) => Some(name.clone()),
            CardIdentity::Unmatched => obs.opening_other_titles[index].clone(),
            CardIdentity::Unread | CardIdentity::Unavailable => None,
        });
        // A dim frame cannot authorize a click or prove the slot changed.
        if let Some((slot, _)) = choice
            && observed[slot]
                .as_ref()
                .is_some_and(|name| name != &card.target)
        {
            self.choice = None;
        }
        let unread = observed.iter().zip(&obs.offered).any(|(name, slot)| {
            *slot != CardIdentity::Unavailable
                && name.as_ref().is_none_or(|name| name == &card.target)
        });
        if unread {
            card.miss = None;
        } else if let Some((prior, sequence, at)) = &card.miss
            && *prior == observed
        {
            if *sequence == ctx.frame.sequence {
                return idle();
            }
            if ctx.now_ms.saturating_sub(*at) >= 250 {
                card.phase = OpeningCardPhase::Restart;
                return self.skip_offer(ctx, skip_point);
            }
        } else {
            card.miss = Some((observed, ctx.frame.sequence, ctx.now_ms));
        }
        // An unstable offer and an unread title share one review window.
        let since = *card.review_since.get_or_insert(ctx.now_ms);
        if ctx.now_ms.saturating_sub(since) >= 5_000 {
            let plan = self.skip_offer(ctx, skip_point);
            if matches!(plan.decision(), RuleDecision::Offer(_)) {
                let card = self.opening_card.as_mut().expect("active opening card");
                card.phase = OpeningCardPhase::Failed(if unread {
                    "开局中立卡名称未读清"
                } else {
                    "开局中立卡候选未稳定"
                });
            }
            return plan;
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
        let confirm = if flash {
            ActionTag::SimpleRewardConfirm
        } else {
            ActionTag::CopyActorConfirm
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
            let verified = obs.confirm_ready == Some(true)
                && (!flash
                    || !choice.ready_before
                    || choice
                        .slot
                        .is_some_and(|index| obs.actor_selected[index] == Some(true)));
            if verified {
                self.choice
                    .as_mut()
                    .expect("current actor selection")
                    .submitted = true;
                return tap(confirm, CONFIRM, Completion::Page(child));
            }
            if age < 2000 {
                return idle();
            }
        }
        // The first two attempts belong to the configured actor. Skip exhausted
        // portraits in that same order, including in the fallback positions.
        let order = match (flash, target) {
            (true, 1) => [1, 1, 0, 2],
            _ => [target, target, (target + 1) % 3, (target + 2) % 3],
        };
        while self.actor_attempts < 4
            && flash
            && obs.flash_actor_dimmed[order[usize::from(self.actor_attempts)]]
        {
            self.actor_attempts += 1;
        }
        if self.actor_attempts >= 4 {
            if cfg.debug {
                return hold();
            }
            if obs.other_transaction || obs.confirm_ready != Some(true) {
                return idle();
            }
            self.borrowed = true;
            return consume(tap(confirm, CONFIRM, Completion::Page(child)));
        }
        let selected = order[usize::from(self.actor_attempts)];
        self.actor_attempts += 1;
        self.borrowed = selected != target;
        let plan = self.choose(ctx, LogicalPoint::new([313, 640, 967][selected], 359), None);
        let choice = self.choice.as_mut().expect("new actor selection");
        choice.slot = Some(selected);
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
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        if obs.flash_unique_warning
            && let Some(picked) = self.flash_selected
        {
            let cancel = crate::modal::cancel_point(ctx, &Default::default())?;
            self.flash_denied[picked.index % 3] = true;
            return Some(tap(
                ActionTag::DismissModal,
                cancel,
                Completion::Page(picked.page),
            ));
        }
        let request = self.removal.as_mut()?;
        let modal = Some(obs.readback.removal_modal?);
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
                    crate::modal::confirm_point(ctx)?,
                    tx,
                    Some(GoalFact::Remove(u32::from(count))),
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
                    crate::modal::cancel_point(ctx, &Default::default())?,
                    Completion::Page(PageId::Removal),
                )
            }
            (RemovalStage::Leaving, Some(RemovalModal::Skip))
                if !request.interrupted || !cfg.debug =>
            {
                tap(
                    ActionTag::DismissModal,
                    crate::modal::confirm_point(ctx)?,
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
                    crate::modal::cancel_point(ctx, &Default::default())?,
                    Completion::Page(PageId::Removal),
                )
            }
            _ => hold(),
        })
    }

    fn preview(&mut self, ctx: &RuleContext) -> Option<RewardPlan> {
        let subtype = ctx.frame.subtype.unwrap_or_default();
        if matches!(subtype, 0 | 2) && self.removal.is_none() {
            if !(self.list.submitted && matches!(self.list.owner, Some((PageId::FlashList, _)))) {
                self.list.selected = None;
            }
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
        tx: Option<TransactionId>,
        feedback: RuleFeedback<'_>,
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
        if request.stage == Leaving {
            let tried_back = feedback.action_sends(ActionTag::RecoveryBack) != 0;
            let tried_skip = feedback.action_sends(ActionTag::RemovalSafeSkip) != 0;
            if !tried_back && !tried_skip {
                return idle();
            }
            // The original input has cleared its feedback window. Let one
            // more frame distinguish a missing button from a transition.
            if obs.skip_ready != Some(true) && request.unread_since.replace(ctx.now_ms).is_none() {
                return RewardPlan::plain(RuleDecision::Recover(Recovery::RecheckFrame));
            }
            if obs.skip_ready == Some(true)
                && !feedback.fast_retries_exhausted(ActionTag::RemovalSafeSkip)
            {
                return safe_remove_skip(request);
            }
            return if tried_back {
                RewardPlan::plain(RuleDecision::Hold(PauseReason::RecoveryExhausted))
            } else {
                hold()
            };
        }
        if matches!(request.stage, MemoryCanceled | ManuallyCanceled) {
            return safe_remove_skip(request);
        }
        if request.interrupted {
            return leave_removal(request, obs);
        }
        if matches!(request.stage, Submitted(_) | PartialSubmitted(_))
            && request
                .submitted_at
                .is_some_and(|sent| ctx.now_ms.saturating_sub(sent) >= 3000)
            || request.stage == Choosing && ctx.now_ms.saturating_sub(self.entered_at) >= 90_000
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
            return if ctx.now_ms.saturating_sub(since) >= 3000 {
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
            return if ctx.now_ms.saturating_sub(since) >= 2500 {
                leave_removal(request, obs)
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
            Some(GoalFact::Remove(u32::from(count))),
            RewardProof::Removal { count },
        )
    }
}

fn leave_removal(request: &mut Removal, obs: &CardsEvidence) -> RewardPlan {
    if obs.skip_ready != Some(true) {
        request.stage = RemovalStage::Leaving;
        request.unread_since = None;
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
    request.stage = RemovalStage::Leaving;
    request.unread_since = None;
    consume(tap(
        ActionTag::RemovalSafeSkip,
        SKIP,
        // The dialog interrupts the same list. Its close can return to a list
        // that never accepted the skip, so preserve the original feedback window.
        Completion::Departed,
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
            return self.copy_choices(ctx, cfg, obs, tx, reserved);
        }
        if copy && subtype == 2 {
            let Some((_, selected_at)) = self.list.selected else {
                return tap(
                    ActionTag::CopyPreviewClose,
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
                        ActionTag::CopyPreviewClose,
                        LogicalPoint::new(465, 670),
                        Completion::Advanced,
                    )
                };
            }
            if age < 1000 || self.list.submitted {
                return idle();
            }
            self.list.submitted = true;
            return copy_confirm(LogicalPoint::new(815, 670), tx, reserved);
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
        if copy && self.list.submitted {
            return if obs.other_transaction || cfg.debug {
                idle()
            } else {
                skip(SKIP)
            };
        }
        if !self.list.submitted && ctx.now_ms.saturating_sub(self.entered_at) < 1000 {
            return idle();
        }
        if self.borrowed
            && !self.list.submitted
            && !copy
            && obs.skip_ready == Some(true)
            && !obs.other_transaction
        {
            return tap(ActionTag::BorrowedFlashSkip, SKIP, Completion::Advanced);
        }
        let Some(view) = obs.deck.as_ref() else {
            if self.list.submitted {
                return hold();
            }
            return self.list_unread(ctx, cfg, obs, None, copy, reflash);
        };
        if !self.list.settle_scroll(view, ctx.now_ms) {
            return idle();
        }
        if let Some((target, at)) = self.list.selected {
            if ctx.now_ms.saturating_sub(at) < 1000 {
                return idle();
            }
            let mut selected = view
                .presets
                .iter()
                .chain(view.ordinary.iter().flatten())
                .filter(|c| c.selected == Some(true));
            let matches_target = |c: &DeckCard| {
                c.id == target && reserved.is_none_or(|name| c.title.as_ref() == Some(name))
            };
            let listed = if self.list.submitted {
                // The preset and ordinary scans can report the same highlighted slot.
                selected.clone().any(matches_target)
                    && selected.all(|c| c.id.row == target.row && c.id.column == target.column)
            } else {
                selected.any(matches_target)
            };
            if obs.confirm_ready == Some(true) && listed {
                if obs.other_transaction {
                    return idle();
                }
                self.list.submitted = true;
                return if copy {
                    copy_confirm(CONFIRM_LIST, tx, reserved)
                } else {
                    consume(tap(
                        ActionTag::FlashPresetConfirm,
                        CONFIRM_LIST,
                        Completion::OneOf(&[PageId::FlashEffect, PageId::FlashEffectNext]),
                    ))
                };
            }
            // A sent confirmation may only retry the same selection, never reverse to Skip.
            if self.list.submitted {
                return hold();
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
        // Compare against the original scroll anchor so small drift cannot accumulate.
        if !self.list.stable(view, ctx.now_ms, u16::from(!cfg.debug)) {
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
            return copy_confirm(point, tx, reserved);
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
    reserved: Option<&GoalName>,
) -> RewardPlan {
    let mut facts = Vec::new();
    if let Some(name) = reserved {
        facts.push(GoalFact::Taboo(name.clone()));
    }
    facts.push(GoalFact::Copy(1));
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

impl CardsEvidence {
    fn flash_skip_point(&self) -> Option<LogicalPoint> {
        if self.skip_ready == Some(true) {
            Some(SKIP)
        } else {
            (self.flash_right_skip_ready == Some(true)).then_some(FLASH_RIGHT_SKIP)
        }
    }

    pub(crate) fn flash_exit(&self, allow_skip: bool) -> RewardPlan {
        if allow_skip
            && !self.other_transaction
            && let Some(point) = self.flash_skip_point()
        {
            return tap(ActionTag::FlashEffectSkip, point, Completion::Advanced);
        }
        hold()
    }
}

impl CardsState {
    pub(crate) fn flash_backdrop(&self, page: PageId, obs: &CardsEvidence) -> bool {
        page == PageId::FlashEffect
            && !self.borrowed
            && obs.flash_blank_candidate
            && obs.flash_badges == [None; 3]
    }

    fn flash(
        &mut self,
        ctx: &RuleContext,
        cfg: &CardsConfig,
        obs: &CardsEvidence,
        feedback: RuleFeedback<'_>,
    ) -> RewardPlan {
        let divine = ctx.frame.page == PageId::FlashEffectNext;
        let backdrop = self.flash_backdrop(ctx.frame.page, obs);
        let age = ctx.now_ms.saturating_sub(self.entered_at);
        if obs.flash_visible.iter().any(Option::is_none) {
            self.flash_pin = None;
            self.flash_revealing = true;
            return idle();
        }
        let count = if divine { 6 } else { 3 };
        let verified_skip = obs.flash_skip_point();
        if self.borrowed && obs.other_transaction {
            return idle();
        }
        if self.borrowed
            && let Some(point) = verified_skip
        {
            return tap(ActionTag::FlashEffectSkip, point, Completion::Advanced);
        }
        let visible = obs.flash_visible.contains(&Some(true));
        let allowed = |index: usize| {
            !self.flash_denied[index % 3]
                && (backdrop || !visible || obs.flash_visible[index % 3] == Some(true))
        };
        let available: Vec<_> = (0..count).filter(|i| allowed(*i)).collect();
        if available.is_empty() {
            return if cfg.debug {
                hold()
            } else if obs.skip_ready == Some(true) {
                tap(ActionTag::FlashEffectSkip, SKIP, Completion::Advanced)
            } else if obs.meditation && obs.flash_right_skip_ready == Some(true) {
                tap(
                    ActionTag::FlashEffectSkip,
                    FLASH_RIGHT_SKIP,
                    Completion::OneOf(&[PageId::Confirmation, PageId::Safety, PageId::Route]),
                )
            } else if obs.other_transaction {
                idle()
            } else {
                back()
            };
        }
        if cfg.enabled && !self.borrowed {
            let pin = available.iter().copied().find(|i| {
                obs.recommendations[*i] == Some(true) && obs.flash_visible[*i % 3] == Some(true)
            });
            // A moving gold edge can pass the pin template for one frame after the whiteout.
            let previous = self.flash_pin;
            self.flash_pin = pin.map(|i| (ctx.frame.sequence, i));
            if let Some(index) = pin {
                // On a whiteout the pin can return before the cards accept input.
                if self.flash_revealing && age < 1000 {
                    return idle();
                }
                if self.flash_denied.contains(&true)
                    || previous == Some((ctx.frame.sequence.saturating_sub(1), index))
                {
                    return self.pick_flash(ctx, index, true, false);
                }
                if previous.is_none() || age < 1500 {
                    return idle();
                }
            }
        }
        // A new pin above wins. Losing the pin alone is not a reason to move the retry.
        let selected = self.flash_selected.filter(|selection| {
            !selection.backdrop
                && selection.page == ctx.frame.page
                && selection.visit == ctx.visit
                && allowed(selection.index)
        });
        if backdrop {
            if feedback.action_sends(ActionTag::FlashEffectChoose) >= 2 {
                return if obs.other_transaction {
                    idle()
                } else {
                    obs.flash_exit(!cfg.debug)
                };
            }
            if let Some(selection) = selected {
                return self.pick_flash(ctx, selection.index, cfg.enabled, false);
            }
            // Leave time for a late preset before trying an unidentified slot.
            if age < 8_000 {
                return idle();
            }
            return [1, 0, 2]
                .into_iter()
                .find(|&i| allowed(i))
                .map_or_else(idle, |index| self.pick_flash(ctx, index, cfg.enabled, true));
        }
        if let Some(FlashSelection { index, .. }) = selected
            && obs.flash_visible[index % 3] == Some(true)
        {
            return self.pick_flash(ctx, index, cfg.enabled, false);
        }
        let ordinary = (!self.borrowed)
            .then(|| {
                [1, 0, 2]
                    .into_iter()
                    .find(|&i| allowed(i) && obs.flash_badges[i] == Some(FlashBadge::Ordinary))
            })
            .flatten();
        let all_divine = obs.flash_badges == [Some(FlashBadge::Divine); 3];
        let has_badge_rule = ordinary.is_some() || !self.borrowed && all_divine;
        if !has_badge_rule
            && self.flash_denied.contains(&true)
            && let Some(index) = available
                .iter()
                .copied()
                .find(|i| *i < 3 && obs.flash_visible[*i] == Some(true))
        {
            return self.pick_flash(ctx, index, cfg.enabled, false);
        }
        let uncertain = cfg.enabled
            && !self.borrowed
            && available.iter().any(|i| obs.recommendations[*i].is_none());
        let loaded = obs.flash_visible == [Some(true); 3];
        if !has_badge_rule && uncertain && visible && !loaded && !obs.meditation && !self.borrowed {
            self.flash_scan = None;
            return idle();
        }
        let empty = (!divine || uncertain) && !visible;
        if cfg.enabled || empty || self.borrowed || has_badge_rule {
            let now = ctx.now_ms;
            // Only a different choice should restart the scan, not particles on other cards.
            if self.flash_scan.is_some_and(|s| {
                s.empty != empty || s.ordinary != ordinary || s.all_divine != all_divine
            }) {
                self.flash_scan = None;
            }
            let scan = self.flash_scan.get_or_insert(FlashScan {
                first: now,
                sequence: 0,
                frames: 0,
                empty,
                ordinary,
                all_divine,
            });
            if scan.frames == 0 || scan.sequence != ctx.frame.sequence {
                scan.sequence = ctx.frame.sequence;
                scan.frames = scan.frames.saturating_add(1);
            }
            let grace = if divine { 1750 } else { 1500 };
            let loaded_ordinary = ordinary.is_some() && loaded;
            if age < grace
                || ((age < 3000 || !loaded_ordinary)
                    && (now.saturating_sub(scan.first) < 600 || scan.frames < 3))
            {
                return idle();
            }
            if self.borrowed && cfg.debug {
                return hold();
            }
            if has_badge_rule {
                if uncertain && age < 3000 {
                    return idle();
                }
                if let Some(index) = ordinary {
                    return self.pick_flash(ctx, index, cfg.enabled, false);
                }
                if let Some(point) = verified_skip {
                    let plan = tap(ActionTag::FlashEffectSkip, point, Completion::Advanced);
                    return if cfg.enabled { consume(plan) } else { plan };
                }
            }
            if !has_badge_rule && obs.meditation && cfg.enabled && !divine {
                if age < 3000 && (!loaded || uncertain || obs.flash_right_skip_ready != Some(true))
                {
                    return idle();
                }
                return tap(
                    ActionTag::FlashEffectSkip,
                    FLASH_RIGHT_SKIP,
                    Completion::OneOf(&[PageId::Confirmation, PageId::Safety, PageId::Route]),
                );
            }
            if !has_badge_rule && cfg.enabled && !uncertain && !empty && !self.borrowed {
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
        pick.map_or_else(hold, |index| {
            self.pick_flash(ctx, index, cfg.enabled, false)
        })
    }

    fn pick_flash(
        &mut self,
        ctx: &RuleContext,
        index: usize,
        consume_opening: bool,
        backdrop: bool,
    ) -> RewardPlan {
        let divine = ctx.frame.page == PageId::FlashEffectNext;
        self.flash_pin = None;
        self.flash_scan = None;
        self.flash_selected = Some(FlashSelection {
            page: ctx.frame.page,
            visit: ctx.visit,
            index,
            backdrop,
        });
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
            Completion::OneOf(&[PageId::Confirmation, PageId::NetworkDialog]),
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
        let engine = crate::Engine::new(crate::EngineConfig::default(), 0);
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
                    engine.feedback(PageVisit(1)),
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
        assert_eq!(state.opening_restart_reason(), Some("开局未刷到指定中立卡"));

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
