//! Shelf scan, removal-service entry, and paid refresh confirmation.
use crate::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, LogicalPoint, PageId, PageVisit,
    ReceiptEvidence, RuleContext, RuleDecision, TransactionId,
};

const GOODS_POINTS: [LogicalPoint; 5] = [
    LogicalPoint::new(80, 579),
    LogicalPoint::new(330, 599),
    LogicalPoint::new(580, 611),
    LogicalPoint::new(830, 599),
    LogicalPoint::new(1080, 579),
];
const LEAVE: LogicalPoint = LogicalPoint::new(1150, 674);
const REMOVAL: LogicalPoint = LogicalPoint::new(890, 221);
const REFRESH: LogicalPoint = LogicalPoint::new(150, 674);
const CONFIRM: LogicalPoint = LogicalPoint::new(843, 454);
const LOAD_MS: u64 = 2_000;

pub fn shelf_position(point: LogicalPoint) -> Option<usize> {
    GOODS_POINTS
        .iter()
        .position(|slot| *slot == point)
        .map(|index| index + 1)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShopConfig {
    pub enabled: bool,
    pub debug: bool,
    pub gear_first: bool,
    pub removal_allowed: bool,
    pub skip_removal_without_preset: bool,
    pub removal_minimum: Option<u32>,
    pub refresh_minimum: Option<u32>,
    pub neutral_target: bool,
    pub desire_target: bool,
    pub gear_target: bool,
    pub engraving_target: bool,
    pub gear_complete: bool,
    pub farming_needs_engraving: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShelfCategory {
    Card,
    Gear,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShelfMargin {
    Available,
    Unaffordable,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Match {
    No,
    Yes,
    Unread,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshPrice {
    Free,
    Paid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShopItemKind {
    Card,
    Gear,
    Desire,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShopItem {
    pub category: Option<ShelfCategory>,
    pub margin: Option<ShelfMargin>,
    pub card: Option<Match>,
    pub desire: Option<Match>,
    pub gear: Option<Match>,
    pub engraving: Option<Match>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShopChoice {
    pub item: ShopItemKind,
    pub index: usize,
    pub engraving_only: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShopEvidence {
    pub items: [ShopItem; 5],
    pub escaping: bool,
    pub blocked: bool,
    pub removal_unavailable: bool,
    pub no_removal_preset: bool,
    pub retry_at_exit: bool,
    pub guarded_exit: bool,
    pub credits: Option<u32>,
    pub refresh_price: Option<RefreshPrice>,
    pub refresh_available: Option<bool>,
    // Recognition alone does not identify which action owns a generic confirmation.
    pub refresh_dialog_candidate: bool,
    // The caller supplies this only after recognizing the linked shop payment dialog.
    pub refresh_confirmation: Option<TransactionId>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Cursor {
    stage: u8,
    index: usize,
    unaffordable: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ShelfKey {
    Board(BoardFingerprint),
    Visit(PageVisit),
}

impl ShelfKey {
    fn read(ctx: &RuleContext) -> Self {
        ctx.frame.board.map_or(Self::Visit(ctx.visit), Self::Board)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Probe {
    Category,
    Margin,
    RefreshButton,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PaidRefresh {
    shelf: ShelfKey,
    origin_sequence: u64,
    retry_at: u64,
    confirmation: Option<(TransactionId, u64)>,
}

#[derive(Clone, Debug, Default)]
pub struct RouteShop {
    cursor: Cursor,
    committed_cursor: Cursor,
    shelf: Option<ShelfKey>,
    wrong_mark_items: [bool; 5],
    skipped: [bool; 5],
    unread_slot: Option<(usize, u64)>,
    unread_probe: Option<(Probe, u64)>,
    credit_retry: Option<u64>,
    credit_blocked: bool,
    removal_attempts: u8,
    removal_done: bool,
    removal_requested: bool,
    goods_done: bool,
    choice: Option<ShopChoice>,
    refresh_at: u64,
    paid_refresh: Option<PaidRefresh>,
}

impl RouteShop {
    pub fn choice(&self) -> Option<ShopChoice> {
        self.choice
    }

    pub fn reject_wrong_engraving(&mut self, index: usize) {
        if let Some(skip) = self.wrong_mark_items.get_mut(index) {
            *skip = true;
        }
    }

    pub fn removal_requested(&self) -> bool {
        self.removal_requested
    }

    pub fn clear_removal_request(&mut self) {
        self.removal_requested = false;
    }

    pub fn forget_shelf(&mut self) {
        *self = Self::default();
    }

    pub fn payment_pending(&self) -> bool {
        self.paid_refresh.is_some()
    }

    // Called before Engine::on_frame. The engine still requires a matching live transaction.
    pub fn refresh_receipt(&self, frame: crate::FrameSnapshot) -> Option<ReceiptEvidence> {
        let (transaction, sequence) = self.paid_refresh?.confirmation?;
        (frame.is_complete()
            && !frame.flags.network_retry
            && frame.page == PageId::Shop
            && frame.sequence > sequence)
            .then_some(ReceiptEvidence {
                transaction,
                action: ActionTag::ShopRefreshConfirm,
            })
    }

    pub fn acknowledge_refresh(&mut self, receipt: ReceiptEvidence) {
        if receipt.action == ActionTag::ShopRefreshConfirm
            && self
                .paid_refresh
                .and_then(|payment| payment.confirmation)
                .map(|entry| entry.0)
                == Some(receipt.transaction)
        {
            self.paid_refresh = None;
        }
    }

    pub(crate) fn cancel_transaction(&mut self, id: TransactionId) {
        if self
            .paid_refresh
            .and_then(|payment| payment.confirmation)
            .is_some_and(|(transaction, _)| transaction == id)
        {
            self.paid_refresh = None;
        }
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &ShopConfig,
        view: &ShopEvidence,
    ) -> RuleDecision {
        if !ctx.frame.is_complete() {
            return RuleDecision::Idle;
        }
        if ctx.frame.page == PageId::Confirmation {
            return self.confirm_refresh(ctx, view);
        }
        if ctx.frame.page != PageId::Shop {
            return RuleDecision::Idle;
        }
        if !ctx.has_suspended {
            // The engine has finished the navigation. The shelf is still visible or has returned.
            self.clear_removal_request();
        }
        if self.paid_refresh.is_some_and(|payment| {
            payment.confirmation.is_none()
                && ctx.frame.sequence > payment.origin_sequence
                && ctx.now_ms >= payment.retry_at
                && !ctx.has_suspended
        }) {
            self.paid_refresh = None;
        }
        if view.escaping || !cfg.enabled {
            return self.depart(view);
        }
        if ctx.now_ms < self.refresh_at {
            return RuleDecision::Idle;
        }
        if !cfg.gear_first
            && !view.blocked
            && let Some(action) = self.removal(cfg, view)
        {
            return action;
        }
        let want_gear_or_card = cfg.gear_target || cfg.engraving_target || cfg.neutral_target;
        let browse = (want_gear_or_card || cfg.desire_target) && !self.goods_done;
        if !browse {
            return self.depart_after_goods(cfg, view, true);
        }
        let shelf = ShelfKey::read(ctx);
        if self.shelf != Some(shelf) {
            if self.shelf.is_some() {
                self.choice = None;
            }
            self.shelf = Some(shelf);
            self.cursor = self.committed_cursor;
            self.skipped = [false; 5];
            self.unread_slot = None;
            self.unread_probe = None;
        }
        if let Some(action) = self.scan(ctx, cfg, view) {
            return action;
        }
        self.refresh(ctx, cfg, view, want_gear_or_card, shelf)
    }

    fn removal(&mut self, cfg: &ShopConfig, view: &ShopEvidence) -> Option<RuleDecision> {
        if cfg.debug
            || !cfg.removal_allowed
            || self.removal_done
            || (cfg.skip_removal_without_preset && view.no_removal_preset)
        {
            return None;
        }
        if view.removal_unavailable
            || cfg
                .removal_minimum
                .filter(|minimum| *minimum > 0)
                .is_some_and(|minimum| view.credits.is_none_or(|balance| balance < minimum))
        {
            self.removal_done = true;
            return None;
        }
        self.removal_attempts += 1;
        self.removal_done = self.removal_attempts >= 2;
        self.removal_requested = true;
        self.goods_done |= cfg.gear_first;
        Some(offer(
            ActionTag::Navigate,
            REMOVAL,
            Completion::Page(PageId::Removal),
        ))
    }

    fn depart(&self, view: &ShopEvidence) -> RuleDecision {
        if view.guarded_exit && view.blocked {
            return RuleDecision::Idle;
        }
        offer(ActionTag::LeaveShop, LEAVE, Completion::Departed)
    }

    fn depart_after_goods(
        &mut self,
        cfg: &ShopConfig,
        view: &ShopEvidence,
        allow_removal: bool,
    ) -> RuleDecision {
        if allow_removal
            && cfg.gear_first
            && !view.retry_at_exit
            && !view.blocked
            && let Some(action) = self.removal(cfg, view)
        {
            return action;
        }
        self.depart(view)
    }

    fn scan(
        &mut self,
        ctx: &RuleContext,
        cfg: &ShopConfig,
        view: &ShopEvidence,
    ) -> Option<RuleDecision> {
        let engraving_first = cfg.engraving_target && cfg.gear_target;
        if !engraving_first && self.cursor.stage == 0 {
            self.cursor.stage = 1;
        }
        while self.cursor.stage < 2 {
            let index = self.cursor.index;
            if self.skipped[index] || self.wrong_mark_items[index] {
                self.next_item();
                continue;
            }
            let item = view.items[index];
            let engraving_only = self.cursor.stage == 0;
            let Some(category) = item.category else {
                return Some(self.unread_shelf(ctx, cfg, view, Probe::Category));
            };
            self.clear_probe(Probe::Category);
            let relevant = match category {
                ShelfCategory::Card => !engraving_only && (cfg.neutral_target || cfg.desire_target),
                ShelfCategory::Gear => cfg.engraving_target || cfg.gear_target,
                ShelfCategory::Other => false,
            };
            if !relevant {
                self.next_item();
                continue;
            }
            let Some(margin) = item.margin else {
                return Some(self.unread_shelf(ctx, cfg, view, Probe::Margin));
            };
            self.clear_probe(Probe::Margin);
            if margin == ShelfMargin::Unaffordable
                && (category != ShelfCategory::Card || cfg.neutral_target)
            {
                self.cursor.unaffordable = true;
            }
            if margin == ShelfMargin::Available {
                let result = match category {
                    ShelfCategory::Card => self.card(cfg, item),
                    ShelfCategory::Gear => self.gear(cfg, item, engraving_first),
                    ShelfCategory::Other => unreachable!(),
                };
                match result {
                    Err(()) => {
                        let previous = self.unread_slot.replace((index, ctx.frame.sequence));
                        if cfg.debug
                            || previous.is_none_or(|(slot, seq)| {
                                slot != index || seq == ctx.frame.sequence
                            })
                        {
                            return Some(RuleDecision::Idle);
                        }
                        self.skipped[index] = true;
                    }
                    Ok(Some(item)) => {
                        self.choice = Some(ShopChoice {
                            index,
                            item,
                            engraving_only,
                        });
                        self.next_item();
                        self.committed_cursor = self.cursor;
                        self.unread_slot = None;
                        self.skipped = [false; 5];
                        return Some(offer(
                            ActionTag::ShopOpen,
                            GOODS_POINTS[index],
                            Completion::Departed,
                        ));
                    }
                    Ok(None) => self.unread_slot = None,
                }
            }
            self.next_item();
        }
        None
    }

    fn next_item(&mut self) {
        self.cursor.index += 1;
        if self.cursor.index == GOODS_POINTS.len() {
            self.cursor.stage += 1;
            self.cursor.index = 0;
        }
    }

    fn card(&self, cfg: &ShopConfig, item: ShopItem) -> Result<Option<ShopItemKind>, ()> {
        if cfg.desire_target && matched(item.desire)? {
            return Ok(Some(ShopItemKind::Desire));
        }
        Ok((cfg.neutral_target && matched(item.card)?).then_some(ShopItemKind::Card))
    }

    fn gear(
        &self,
        cfg: &ShopConfig,
        item: ShopItem,
        engraving_first: bool,
    ) -> Result<Option<ShopItemKind>, ()> {
        let take = if self.cursor.stage == 0 {
            matched(item.engraving)?
        } else if cfg.engraving_target && !engraving_first {
            matched(item.engraving)? || (cfg.gear_target && matched(item.gear)?)
        } else {
            cfg.gear_target && matched(item.gear)?
        };
        Ok(take.then_some(ShopItemKind::Gear))
    }

    fn refresh(
        &mut self,
        ctx: &RuleContext,
        cfg: &ShopConfig,
        view: &ShopEvidence,
        want_gear_or_card: bool,
        shelf: ShelfKey,
    ) -> RuleDecision {
        let free = view.refresh_price == Some(RefreshPrice::Free);
        if (!want_gear_or_card && !free)
            || (!free && self.cursor.unaffordable && !view.retry_at_exit)
        {
            return self.depart_after_goods(cfg, view, true);
        }
        if !free
            && self
                .paid_refresh
                .is_some_and(|payment| payment.shelf == shelf && ctx.now_ms < payment.retry_at)
        {
            return RuleDecision::Idle;
        }
        if cfg.gear_complete
            && !cfg.neutral_target
            && !cfg.farming_needs_engraving
            && !(cfg.desire_target && free)
        {
            return self.depart_after_goods(cfg, view, true);
        }
        let minimum = (!free)
            .then_some(cfg.refresh_minimum)
            .flatten()
            .filter(|minimum| *minimum > 0);
        if minimum.is_some() && self.credit_blocked {
            return self.depart_after_goods(cfg, view, true);
        }
        let Some(available) = view.refresh_available else {
            return self.unread_shelf(ctx, cfg, view, Probe::RefreshButton);
        };
        self.clear_probe(Probe::RefreshButton);
        if !available || view.refresh_price.is_none() {
            return self.depart_after_goods(cfg, view, true);
        }
        if let Some(minimum) = minimum {
            if self.credit_retry == Some(ctx.frame.sequence) {
                return RuleDecision::Idle;
            }
            match view.credits {
                None if self.credit_retry.is_none() => {
                    self.credit_retry = Some(ctx.frame.sequence);
                    return RuleDecision::Idle;
                }
                None => {
                    self.credit_blocked = true;
                    self.credit_retry = None;
                    return self.depart_after_goods(cfg, view, true);
                }
                Some(balance) if balance < minimum => {
                    self.credit_retry = None;
                    return self.depart_after_goods(cfg, view, true);
                }
                Some(_) => {}
            }
        }
        self.refresh_at = ctx.now_ms.saturating_add(LOAD_MS);
        self.paid_refresh = (!free).then_some(PaidRefresh {
            shelf,
            origin_sequence: ctx.frame.sequence,
            retry_at: self.refresh_at.saturating_add(1_000),
            confirmation: None,
        });
        self.shelf = None;
        self.cursor = Cursor::default();
        self.committed_cursor = Cursor::default();
        self.choice = None;
        self.credit_retry = None;
        offer(ActionTag::Navigate, REFRESH, Completion::SamePage)
    }

    fn confirm_refresh(&mut self, ctx: &RuleContext, view: &ShopEvidence) -> RuleDecision {
        let (Some(payment), Some(id)) = (self.paid_refresh.as_mut(), view.refresh_confirmation)
        else {
            return RuleDecision::Idle;
        };
        if ctx.frame.flags.network_retry
            || view.blocked
            || ctx.frame.sequence <= payment.origin_sequence
            || payment.confirmation.is_some()
        {
            return RuleDecision::Idle;
        }
        payment.confirmation = Some((id, ctx.frame.sequence));
        self.refresh_at = ctx.now_ms.saturating_add(LOAD_MS);
        RuleDecision::Offer(
            ActionSpec::transaction(ActionTag::ShopRefreshConfirm, CONFIRM, id)
                .expect("valid paid shop refresh"),
        )
    }

    fn unread_shelf(
        &mut self,
        ctx: &RuleContext,
        cfg: &ShopConfig,
        view: &ShopEvidence,
        probe: Probe,
    ) -> RuleDecision {
        let since = self
            .unread_probe
            .filter(|(key, _)| *key == probe)
            .map_or(ctx.now_ms, |(_, since)| since);
        self.unread_probe = Some((probe, since));
        if !cfg.debug && ctx.now_ms.saturating_sub(since) >= 2_000 {
            return self.depart_after_goods(cfg, view, false);
        }
        RuleDecision::Idle
    }

    fn clear_probe(&mut self, probe: Probe) {
        if self.unread_probe.is_some_and(|(key, _)| key == probe) {
            self.unread_probe = None;
        }
    }
}

fn matched(result: Option<Match>) -> Result<bool, ()> {
    match result {
        Some(Match::Yes) => Ok(true),
        Some(Match::No) => Ok(false),
        _ => Err(()),
    }
}

fn offer(tag: ActionTag, point: LogicalPoint, completion: Completion) -> RuleDecision {
    RuleDecision::Offer(ActionSpec::input(tag, point, completion).expect("valid shop action"))
}
