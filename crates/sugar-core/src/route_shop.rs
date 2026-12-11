//! Shelf scan, removal-service entry, and free or paid refresh confirmation.
use crate::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, GoalLedger, GoalName, LogicalPoint,
    PageId, PageVisit, ReceiptEvidence, RuleContext, RuleDecision, TransactionId,
    power_handlers::MarkFamily, season_s3::engraving_family,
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
pub(crate) const REFRESH: LogicalPoint = LogicalPoint::new(150, 674);
const CONFIRM: LogicalPoint = LogicalPoint::new(843, 454);
const LOAD_MS: u64 = 2_000;
const PREVIEW_WAIT_MS: u64 = 3_000;
const FREE_REFRESH_ATTEMPTS: u8 = 2;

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
    UnreadCard,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShopItem {
    pub category: Option<ShelfCategory>,
    pub margin: Option<ShelfMargin>,
    pub card: Option<Match>,
    pub desire: Option<Match>,
    pub gear: Option<Match>,
    pub engraving: Option<Match>,
    pub engraving_family: Option<MarkFamily>,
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
    pub stock: Option<BoardFingerprint>,
    pub shelf_art: Option<BoardFingerprint>,
    pub escaping: bool,
    pub blocked: bool,
    pub removal_unavailable: bool,
    pub no_removal_preset: bool,
    pub retry_at_exit: bool,
    pub guarded_exit: bool,
    pub credits: Option<u32>,
    pub refresh_price: Option<RefreshPrice>,
    pub refresh_available: Option<bool>,
    pub free_remaining: Option<u8>,
    pub free_refresh_confirm: Option<LogicalPoint>,
    pub free_refresh_owned: bool,
    // Recognition alone does not identify which action owns a generic confirmation.
    pub refresh_dialog_candidate: bool,
    // The caller supplies this only after recognizing the linked shop payment dialog.
    pub refresh_confirmation: Option<TransactionId>,
}

impl ShopEvidence {
    pub(crate) fn match_names(
        &mut self,
        names: &[Option<GoalName>; 5],
        ledger: &GoalLedger,
        desire: Option<&GoalName>,
        equipment: &crate::reward_equipment::EquipmentConfig,
    ) {
        use crate::{GearSlot, GoalKind};
        let gear = GearSlot::ALL.map(|slot| ledger.gear_targets(slot));
        let pending_marks = ledger
            .item(GoalKind::Engraving)
            .filter(|item| item.remaining() > 0)
            .map_or(&[][..], |item| item.pending());
        let canonical = |name: &GoalName| equipment.aliases.get(name).unwrap_or(name).clone();
        for (item, name) in self.items.iter_mut().zip(names) {
            if let Some(family) = item.engraving_family
                && !pending_marks.is_empty()
                && pending_marks.iter().all(|target| {
                    engraving_family(target.as_str()).is_some_and(|wanted| wanted != family)
                })
            {
                item.engraving = Some(Match::No);
            }
            let Some(name) = name else { continue };
            let as_match = |yes| Some(if yes { Match::Yes } else { Match::No });
            match item.category {
                Some(ShelfCategory::Card) => {
                    item.card = as_match(ledger.wants(GoalKind::Card, Some(name)));
                    item.desire = as_match(desire == Some(name));
                }
                Some(ShelfCategory::Gear) => {
                    let name = canonical(name);
                    item.gear = as_match(
                        gear.iter()
                            .flatten()
                            .any(|target| canonical(target) == name),
                    );
                }
                _ => {}
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Cursor {
    stage: u8,
    index: usize,
    unaffordable: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ShelfKey {
    Names(BoardFingerprint),
    Art(BoardFingerprint),
    Page(BoardFingerprint),
}

impl ShelfKey {
    fn read(view: &ShopEvidence, board: Option<BoardFingerprint>) -> Option<Self> {
        view.stock
            .map(Self::Names)
            .or_else(|| view.shelf_art.map(Self::Art))
            .or_else(|| board.map(Self::Page))
    }

    fn changed(
        self,
        view: &ShopEvidence,
        board: Option<BoardFingerprint>,
    ) -> Option<BoardFingerprint> {
        let (before, after) = match self {
            Self::Names(before) => (before, view.stock),
            Self::Art(before) => (before, view.shelf_art),
            Self::Page(before) => (before, board),
        };
        after.filter(|after| *after != before)
    }
}

#[derive(Clone, Copy, Debug)]
struct Preview {
    visit: PageVisit,
    retry_at: u64,
    retried: bool,
    allow_retry: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Probe {
    Category,
    Margin,
    RefreshButton,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PaidRefresh {
    shelf: Option<ShelfKey>,
    credits: Option<u32>,
    origin_sequence: u64,
    retry_at: u64,
    confirmation: Option<RefreshConfirmation>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FreeRefresh {
    stock: Option<ShelfKey>,
    remaining: Option<u8>,
    attempts: u8,
    origin_sequence: u64,
    confirmed: bool,
    back_sent: bool,
    progress: Option<(u64, FreeProgress)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FreeProgress {
    Stock(BoardFingerprint),
    Remaining(u8),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RefreshConfirmation {
    id: TransactionId,
    until: u64,
    last_sequence: u64,
    changed_stock: Option<BoardFingerprint>,
    lower_credits: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct RouteShop {
    cursor: Cursor,
    wrong_mark_items: [bool; 5],
    attempted_purchases: [bool; 5],
    unread_previews: [bool; 5],
    unread_probe: Option<(Probe, u64)>,
    credit_retry: Option<u64>,
    credit_blocked: bool,
    removal_attempts: u8,
    removal_done: bool,
    removal_requested: bool,
    goods_done: bool,
    choice: Option<ShopChoice>,
    choice_name: Option<GoalName>,
    preview: Option<Preview>,
    refresh_at: u64,
    paid_refresh: Option<PaidRefresh>,
    free_refresh: Option<FreeRefresh>,
    unverified_refresh: bool,
}

impl RouteShop {
    pub fn choice(&self) -> Option<ShopChoice> {
        self.choice
    }

    pub(crate) fn planned_name(&self) -> Option<&GoalName> {
        self.choice_name.as_ref()
    }

    pub(crate) fn record_name(&mut self, names: &[Option<GoalName>; 5]) {
        if let Some(name) = self.choice.and_then(|choice| names[choice.index].clone()) {
            self.choice_name = Some(name);
        }
    }

    pub(crate) fn record_purchase_attempt(&mut self) {
        if let Some(choice) = self.choice {
            self.attempted_purchases[choice.index] = true;
        }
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

    pub(crate) fn free_refresh_pending(&self) -> bool {
        self.free_refresh.is_some()
    }

    // Called before Engine::on_frame. The engine still requires a matching live transaction.
    pub fn refresh_receipt(
        &mut self,
        frame: crate::FrameSnapshot,
        view: &ShopEvidence,
    ) -> Option<ReceiptEvidence> {
        let payment = self.paid_refresh.as_mut()?;
        let confirmation = payment.confirmation.as_mut()?;
        if frame.sequence <= confirmation.last_sequence {
            return None;
        }
        let consecutive = confirmation.last_sequence.checked_add(1) == Some(frame.sequence);
        confirmation.last_sequence = frame.sequence;
        let complete_shelf =
            frame.is_complete() && !frame.flags.network_retry && frame.page == PageId::Shop;
        let stock = payment
            .shelf
            .filter(|_| complete_shelf)
            .and_then(|shelf| shelf.changed(view, frame.board));
        let credits = view.credits.filter(|credits| {
            complete_shelf && payment.credits.is_some_and(|before| *credits < before)
        });
        let verified = consecutive
            && (stock.is_some() && stock == confirmation.changed_stock
                || credits.is_some() && credits == confirmation.lower_credits);
        confirmation.changed_stock = stock;
        confirmation.lower_credits = credits;
        verified.then_some(ReceiptEvidence {
            transaction: confirmation.id,
            action: ActionTag::ShopRefreshConfirm,
        })
    }

    pub fn acknowledge_refresh(&mut self, receipt: ReceiptEvidence) {
        if receipt.action == ActionTag::ShopRefreshConfirm
            && self
                .paid_refresh
                .and_then(|payment| payment.confirmation)
                .map(|entry| entry.id)
                == Some(receipt.transaction)
        {
            self.paid_refresh = None;
            self.reset_stock_scan();
        }
    }

    pub(crate) fn retire_refresh(&mut self, id: TransactionId, expired: bool) {
        if self
            .paid_refresh
            .and_then(|payment| payment.confirmation)
            .is_some_and(|confirmation| confirmation.id == id)
        {
            self.paid_refresh = None;
            self.unverified_refresh |= expired;
        }
    }

    pub(crate) fn observe_detail(&mut self, frame: crate::FrameSnapshot) {
        let Some(choice) = self.choice.filter(|_| self.preview.is_some()) else {
            return;
        };
        let expected = match choice.item {
            ShopItemKind::Gear => (PageId::EquipmentRecipient, Some(1)),
            ShopItemKind::Card | ShopItemKind::Desire | ShopItemKind::UnreadCard => {
                (PageId::CardRecipient, Some(2))
            }
        };
        if (frame.page, frame.subtype) == expected {
            self.finish_preview();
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
            if view.free_refresh_owned {
                return self.confirm_free_refresh(ctx, view);
            }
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
        if view.escaping || !cfg.enabled || self.unverified_refresh {
            return self.depart(view);
        }
        if let Some(confirmation) = self.paid_refresh.and_then(|payment| payment.confirmation) {
            if ctx.now_ms < confirmation.until {
                return RuleDecision::Idle;
            }
            self.retire_refresh(confirmation.id, true);
            return self.depart(view);
        }
        if self.free_refresh.is_some()
            && let Some(decision) = self.advance_free_refresh(ctx, cfg, view)
        {
            return decision;
        }
        if ctx.now_ms < self.refresh_at {
            return RuleDecision::Idle;
        }
        if self.preview.is_none()
            && !cfg.gear_first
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
        if let Some(decision) = self.retry_preview(ctx, view) {
            return decision;
        }
        // Returning from detail can change displayed artwork while the merchandise stays put.
        // Preserve preview decisions until a refresh is verified or the shop is left.
        if let Some(action) = self.scan(ctx, cfg, view) {
            return action;
        }
        self.refresh(ctx, cfg, view, want_gear_or_card)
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
        while self.cursor.stage < 3 {
            let index = self.cursor.index;
            if self.wrong_mark_items[index] || self.attempted_purchases[index] {
                self.next_item();
                continue;
            }
            let item = view.items[index];
            let engraving_pass = self.cursor.stage == 0;
            let unread_pass = self.cursor.stage == 2;
            let Some(category) = item.category else {
                return Some(self.unread_shelf(ctx, cfg, view, Probe::Category));
            };
            self.clear_probe(Probe::Category);
            let relevant = match category {
                ShelfCategory::Card => !engraving_pass && (cfg.neutral_target || cfg.desire_target),
                ShelfCategory::Gear => !unread_pass && (cfg.engraving_target || cfg.gear_target),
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
                let found = match category {
                    ShelfCategory::Card => match self.card(cfg, item) {
                        Ok(found) if !unread_pass => found.map(|kind| (kind, true)),
                        Err(()) if unread_pass => Some((ShopItemKind::UnreadCard, false)),
                        _ => None,
                    },
                    ShelfCategory::Gear => self
                        .gear(cfg, item, engraving_first)
                        .map(|kind| (kind, matches!(item.gear, Some(Match::Yes | Match::No)))),
                    ShelfCategory::Other => unreachable!(),
                };
                if let Some((item, named)) = found {
                    if !named && self.unread_previews[index] {
                        self.next_item();
                        continue;
                    }
                    self.unread_previews[index] |= !named;
                    self.choice = Some(ShopChoice {
                        index,
                        item,
                        engraving_only: item == ShopItemKind::Gear
                            && (engraving_pass || !cfg.gear_target && cfg.engraving_target),
                    });
                    self.preview = Some(Preview {
                        visit: ctx.visit,
                        retry_at: ctx.now_ms.saturating_add(PREVIEW_WAIT_MS),
                        retried: false,
                        allow_retry: named,
                    });
                    self.choice_name = None;
                    return Some(offer(
                        ActionTag::ShopOpen,
                        GOODS_POINTS[index],
                        Completion::SamePage,
                    ));
                }
            }
            self.next_item();
        }
        None
    }

    fn retry_preview(&mut self, ctx: &RuleContext, view: &ShopEvidence) -> Option<RuleDecision> {
        let (preview, choice) = self.preview.as_mut().zip(self.choice)?;
        if preview.visit != ctx.visit {
            self.finish_preview();
            self.choice = None;
            self.choice_name = None;
            return None;
        }
        if ctx.now_ms < preview.retry_at {
            return Some(RuleDecision::Idle);
        }
        let item = view.items[choice.index];
        let category = match choice.item {
            ShopItemKind::Gear => ShelfCategory::Gear,
            ShopItemKind::Card | ShopItemKind::Desire | ShopItemKind::UnreadCard => {
                ShelfCategory::Card
            }
        };
        if preview.allow_retry
            && !preview.retried
            && !view.blocked
            && item.category == Some(category)
            && item.margin == Some(ShelfMargin::Available)
        {
            preview.retried = true;
            preview.retry_at = ctx.now_ms.saturating_add(PREVIEW_WAIT_MS);
            return Some(offer(
                ActionTag::ShopOpen,
                GOODS_POINTS[choice.index],
                Completion::SamePage,
            ));
        }
        self.finish_preview();
        self.choice = None;
        self.choice_name = None;
        None
    }

    fn finish_preview(&mut self) {
        self.preview = None;
        self.next_item();
    }

    fn next_item(&mut self) {
        self.cursor.index += 1;
        if self.cursor.index == GOODS_POINTS.len() {
            self.cursor.stage += 1;
            self.cursor.index = 0;
        }
    }

    fn card(&self, cfg: &ShopConfig, item: ShopItem) -> Result<Option<ShopItemKind>, ()> {
        if cfg.desire_target && item.desire == Some(Match::Yes) {
            return Ok(Some(ShopItemKind::Desire));
        }
        if cfg.neutral_target && item.card == Some(Match::Yes) {
            return Ok(Some(ShopItemKind::Card));
        }
        if cfg.desire_target && matched(item.desire).is_err()
            || cfg.neutral_target && matched(item.card).is_err()
        {
            return Err(());
        }
        Ok(None)
    }

    fn reset_stock_scan(&mut self) {
        self.cursor = Cursor::default();
        self.choice = None;
        self.choice_name = None;
        self.wrong_mark_items = [false; 5];
        self.attempted_purchases = [false; 5];
        self.unread_previews = [false; 5];
        self.credit_retry = None;
    }

    fn gear(
        &self,
        cfg: &ShopConfig,
        item: ShopItem,
        engraving_first: bool,
    ) -> Option<ShopItemKind> {
        // The shelf can rule out a candidate, but the detail page verifies any purchase.
        let check_engraving = self.cursor.stage == 0 || cfg.engraving_target && !engraving_first;
        let check_gear = self.cursor.stage != 0 && cfg.gear_target;
        (check_engraving && item.engraving != Some(Match::No)
            || check_gear && item.gear != Some(Match::No))
        .then_some(ShopItemKind::Gear)
    }

    fn refresh(
        &mut self,
        ctx: &RuleContext,
        cfg: &ShopConfig,
        view: &ShopEvidence,
        want_gear_or_card: bool,
    ) -> RuleDecision {
        let shelf = ShelfKey::read(view, ctx.frame.board);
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
        if free {
            self.begin_free_refresh(ctx, view, 1);
            return offer(ActionTag::Navigate, REFRESH, Completion::SamePage);
        }
        self.refresh_at = ctx.now_ms.saturating_add(LOAD_MS);
        self.paid_refresh = Some(PaidRefresh {
            shelf,
            credits: view.credits,
            origin_sequence: ctx.frame.sequence,
            retry_at: self.refresh_at.saturating_add(1_000),
            confirmation: None,
        });
        offer(ActionTag::Navigate, REFRESH, Completion::SamePage)
    }

    fn begin_free_refresh(&mut self, ctx: &RuleContext, view: &ShopEvidence, attempts: u8) {
        self.free_refresh = Some(FreeRefresh {
            stock: ShelfKey::read(view, ctx.frame.board),
            remaining: view.free_remaining,
            attempts,
            origin_sequence: ctx.frame.sequence,
            confirmed: false,
            back_sent: false,
            progress: None,
        });
        self.refresh_at = ctx.now_ms.saturating_add(LOAD_MS);
    }

    fn advance_free_refresh(
        &mut self,
        ctx: &RuleContext,
        cfg: &ShopConfig,
        view: &ShopEvidence,
    ) -> Option<RuleDecision> {
        let attempt = self.free_refresh.as_mut().expect("pending free refresh");
        if ctx.frame.sequence <= attempt.origin_sequence {
            return Some(RuleDecision::Idle);
        }
        let expired = ctx.now_ms >= self.refresh_at.saturating_add(750);
        if ctx.frame.flags.network_retry || view.blocked {
            return Some(if expired {
                RuleDecision::Recover(crate::Recovery::Watchdog)
            } else {
                RuleDecision::Idle
            });
        }
        let progress = view
            .free_remaining
            .filter(|remaining| attempt.remaining.is_some_and(|before| *remaining < before))
            .map(FreeProgress::Remaining)
            .or_else(|| {
                attempt
                    .stock
                    .and_then(|stock| stock.changed(view, ctx.frame.board))
                    .map(FreeProgress::Stock)
            });
        let verified = progress.is_some_and(|progress| {
            attempt.progress == ctx.frame.sequence.checked_sub(1).map(|seq| (seq, progress))
        });
        attempt.progress = progress.map(|progress| (ctx.frame.sequence, progress));
        if verified {
            self.free_refresh = None;
            self.reset_stock_scan();
            return None;
        }
        if ctx.now_ms < self.refresh_at || progress.is_some() && !expired {
            return Some(RuleDecision::Idle);
        }
        let attempts = attempt.attempts;
        if attempts < FREE_REFRESH_ATTEMPTS
            && view.refresh_price == Some(RefreshPrice::Free)
            && view.refresh_available == Some(true)
        {
            self.begin_free_refresh(ctx, view, attempts + 1);
            return Some(offer(ActionTag::Navigate, REFRESH, Completion::SamePage));
        }
        self.free_refresh = None;
        self.goods_done = true;
        Some(self.depart_after_goods(cfg, view, false))
    }

    fn confirm_free_refresh(&mut self, ctx: &RuleContext, view: &ShopEvidence) -> RuleDecision {
        let Some(attempt) = self.free_refresh.as_mut() else {
            return RuleDecision::Idle;
        };
        let Some(confirm) = view.free_refresh_confirm else {
            return RuleDecision::Idle;
        };
        if ctx.frame.sequence <= attempt.origin_sequence {
            return RuleDecision::Idle;
        }
        if attempt.confirmed {
            if ctx.now_ms < self.refresh_at {
                return RuleDecision::Idle;
            }
            if attempt.back_sent {
                return RuleDecision::Recover(crate::Recovery::Watchdog);
            }
            attempt.back_sent = true;
            self.refresh_at = ctx.now_ms.saturating_add(LOAD_MS);
            return RuleDecision::Offer(
                ActionSpec::with_input(
                    ActionTag::RecoveryBack,
                    crate::InputCommand::Back,
                    Completion::Advanced,
                )
                .expect("valid shop modal exit"),
            );
        }
        attempt.confirmed = true;
        self.refresh_at = ctx.now_ms.saturating_add(LOAD_MS);
        offer(ActionTag::DismissModal, confirm, Completion::Advanced)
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
        payment.confirmation = Some(RefreshConfirmation {
            id,
            until: ctx
                .now_ms
                .saturating_add(ActionTag::ShopRefreshConfirm.policy().timeout_ms),
            last_sequence: ctx.frame.sequence,
            changed_stock: None,
            lower_credits: None,
        });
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
