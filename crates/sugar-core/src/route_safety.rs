//! Safety-area rules driven by confirmed page, sign, and service evidence.
use crate::{
    ActionSpec, ActionTag, Completion, LogicalPoint, PageId, PageVisit, RuleContext, RuleDecision,
};

const SHOP: LogicalPoint = LogicalPoint::new(540, 199);
const MEDITATE: LogicalPoint = LogicalPoint::new(1125, 435);
const MEDITATION_DIALOG_WAIT_MS: u64 = 1_800;
const REST: LogicalPoint = LogicalPoint::new(377, 545);
const TRAIN: LogicalPoint = LogicalPoint::new(1118, 151);
const SKIP: LogicalPoint = LogicalPoint::new(1140, 659);
const ESCAPE_MENU: LogicalPoint = LogicalPoint::new(1220, 41);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SafetyConfig {
    pub enabled: bool,
    pub debug: bool,
    pub collecting: bool,
    pub collect_equipment: bool,
    pub prefer_meditation: bool,
    pub meditation_minimum: u32,
    pub train: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SafetyArrival {
    pub visit: PageVisit,
    pub has_shop: bool,
    pub first_floor_end: bool,
    pub before_boss: bool,
    pub first_boss: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GoldFlash {
    #[default]
    Unread,
    Absent,
    Present(LogicalPoint),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SafetyEvidence {
    pub exit_ready: bool,
    pub escaping: bool,
    pub boss_shop_checkpoint_exit: bool,
    pub shop_present: Option<bool>,
    pub arrival: Option<SafetyArrival>,
    pub returned_from_shop: bool,
    pub meditation_allowed: bool,
    pub meditation_disabled: bool,
    pub meditation_credits: Option<u32>,
    pub meditation_dialog_verified: bool,
    // A low HP strip is inclusive of exactly half of maximum HP.
    pub hp_at_or_below_half: Option<bool>,
    pub rest_unavailable: Option<bool>,
    pub gold_ready: bool,
    pub gold: GoldFlash,
    // Evidence at the exact outstanding pickup location. A second gold icon does not prove absence.
    pub focused_gold: GoldFlash,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Stage {
    #[default]
    Shop,
    Services,
    Training,
    FinalRest,
    Exit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Probe {
    sequence: u64,
    at_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct GoldPending {
    location: LogicalPoint,
    started: u64,
    retried: bool,
    absence: Option<(u64, u64)>,
}

#[derive(Clone, Debug, Default)]
pub struct RouteSafety {
    visit: Option<PageVisit>,
    entered_ms: u64,
    stage: Stage,
    shop_probe: Option<Probe>,
    probe_recheck_after: Option<u64>,
    shop_arrival: Option<SafetyArrival>,
    meditation_at: Option<Probe>,
    meditation_confirmation_closed: bool,
    unread_service_at: Option<u64>,
    gold_pending: Option<GoldPending>,
    gold_rescan_at: Option<u64>,
    gold_done: bool,
    gold_handled: Vec<LogicalPoint>,
}

impl RouteSafety {
    pub fn shop_arrival(&self) -> Option<SafetyArrival> {
        self.shop_arrival
    }

    pub fn gold_focus(&self) -> Option<LogicalPoint> {
        self.gold_pending.map(|pending| pending.location)
    }

    pub fn meditation_attempted(&self) -> bool {
        self.meditation_at.is_some()
    }

    pub fn meditation_pending(&self) -> bool {
        self.meditation_at.is_some() && !self.meditation_confirmation_closed
    }

    pub fn forget_visit(&mut self) {
        *self = Self::default();
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &SafetyConfig,
        view: &SafetyEvidence,
    ) -> RuleDecision {
        if !ctx.frame.is_complete() {
            return RuleDecision::Idle;
        }
        if ctx.frame.page == PageId::NetworkDialog {
            return self.meditation_confirm(ctx, view);
        }
        if ctx.frame.page != PageId::Safety {
            return RuleDecision::Idle;
        }
        if self.visit != Some(ctx.visit) {
            // A shop, meditation, or training subpage can advance the page
            // visit without leaving this safety node. Routes clears the
            // encounter when a new route, battle, or other exit is confirmed.
            if view.returned_from_shop && self.stage == Stage::Shop {
                self.stage = Stage::Services;
                self.shop_probe = None;
                self.probe_recheck_after = None;
                self.unread_service_at = None;
            }
            self.visit = Some(ctx.visit);
            self.entered_ms = ctx.now_ms;
        }
        if self.meditation_pending()
            && let Some(attempt) = self.meditation_at
            && ctx.frame.sequence > attempt.sequence
            && ctx.now_ms.saturating_sub(attempt.at_ms) >= MEDITATION_DIALOG_WAIT_MS
        {
            // Keep the attempt history used by the flash list, but release modal ownership.
            self.meditation_confirmation_closed = true;
        }
        if !cfg.enabled {
            return offer(ActionTag::SafetySkip, SKIP, Completion::Departed);
        }
        if view.escaping || view.boss_shop_checkpoint_exit {
            return offer(
                ActionTag::EscapeMenu,
                ESCAPE_MENU,
                Completion::Page(PageId::Escape),
            );
        }
        if view.exit_ready || self.stage == Stage::Exit {
            if let Some(action) = self.gold(ctx, view) {
                return action;
            }
            self.stage = Stage::Exit;
            return offer(ActionTag::SafetySkip, SKIP, Completion::Departed);
        }
        if cfg.collecting && !cfg.collect_equipment && self.stage == Stage::Shop {
            self.stage = Stage::Services;
        }
        if self.stage == Stage::Shop {
            if ctx.now_ms.saturating_sub(self.entered_ms) < 750 {
                return RuleDecision::Idle;
            }
            let arrival = view.arrival.filter(|arrival| arrival.visit == ctx.visit);
            let present = if let Some(probe) = self.shop_probe {
                if ctx.now_ms.saturating_sub(probe.at_ms) < 3_000
                    || ctx.frame.sequence <= probe.sequence
                {
                    return RuleDecision::Idle;
                }
                let timeout_sequence = *self.probe_recheck_after.get_or_insert(ctx.frame.sequence);
                if ctx.frame.sequence <= timeout_sequence {
                    return RuleDecision::Idle;
                }
                view.shop_present
            } else {
                arrival
                    .map(|arrival| arrival.has_shop)
                    .or(view.shop_present)
            };
            if present.is_none() && self.shop_probe.is_none() {
                self.shop_probe = Some(Probe {
                    sequence: ctx.frame.sequence,
                    at_ms: ctx.now_ms,
                });
                return offer(
                    ActionTag::SafetyShopProbe,
                    SHOP,
                    Completion::Page(PageId::Shop),
                );
            }
            self.stage = Stage::Services;
            if present == Some(true) {
                self.shop_arrival = arrival;
                return offer(
                    ActionTag::OpenSafetyShop,
                    SHOP,
                    Completion::Page(PageId::Shop),
                );
            }
        }
        let mut skip_rest = false;
        if self.stage == Stage::Services {
            if let Some(action) = self.gold(ctx, view) {
                return action;
            }
            if cfg.prefer_meditation
                && !cfg.collecting
                && !view.meditation_disabled
                && view.meditation_allowed
            {
                if let Some(attempt) = self.meditation_at {
                    if ctx.now_ms.saturating_sub(attempt.at_ms) < MEDITATION_DIALOG_WAIT_MS {
                        return RuleDecision::Idle;
                    }
                } else if cfg.meditation_minimum == 0
                    || view
                        .meditation_credits
                        .is_some_and(|balance| balance > cfg.meditation_minimum)
                {
                    self.meditation_at = Some(Probe {
                        sequence: ctx.frame.sequence,
                        at_ms: ctx.now_ms,
                    });
                    return offer(
                        ActionTag::SafetyMeditation,
                        MEDITATE,
                        Completion::Page(PageId::NetworkDialog),
                    );
                }
            }
            match view.hp_at_or_below_half {
                None if !self.service_wait_expired(ctx, cfg, true) => return RuleDecision::Idle,
                None => skip_rest = true,
                Some(true) => match self.rest(ctx, cfg, view) {
                    Rest::Tap => {
                        self.stage = Stage::Training;
                        return offer(ActionTag::Navigate, REST, Completion::Advanced);
                    }
                    Rest::Wait => return RuleDecision::Idle,
                    Rest::Skip => skip_rest = view.rest_unavailable.is_none(),
                },
                Some(false) => {
                    self.service_wait_expired(ctx, cfg, false);
                }
            }
            self.stage = Stage::Training;
        }
        if self.stage == Stage::Training {
            self.stage = Stage::FinalRest;
            if cfg.train && !cfg.collecting {
                return offer(ActionTag::Navigate, TRAIN, Completion::Departed);
            }
        }
        if !skip_rest {
            match self.rest(ctx, cfg, view) {
                Rest::Tap => {
                    self.stage = Stage::Exit;
                    return offer(ActionTag::Navigate, REST, Completion::Advanced);
                }
                Rest::Wait => return RuleDecision::Idle,
                Rest::Skip => {}
            }
        }
        self.stage = Stage::Exit;
        offer(ActionTag::SafetySkip, SKIP, Completion::Departed)
    }

    fn service_wait_expired(
        &mut self,
        ctx: &RuleContext,
        cfg: &SafetyConfig,
        waiting: bool,
    ) -> bool {
        if !waiting {
            self.unread_service_at = None;
            return false;
        }
        let since = *self.unread_service_at.get_or_insert(ctx.now_ms);
        !cfg.debug && ctx.now_ms.saturating_sub(since) >= 2_000
    }

    fn rest(&mut self, ctx: &RuleContext, cfg: &SafetyConfig, view: &SafetyEvidence) -> Rest {
        match view.rest_unavailable {
            None if !self.service_wait_expired(ctx, cfg, true) => Rest::Wait,
            None => Rest::Skip,
            Some(unavailable) => {
                self.service_wait_expired(ctx, cfg, false);
                if unavailable { Rest::Skip } else { Rest::Tap }
            }
        }
    }

    fn meditation_confirm(&mut self, ctx: &RuleContext, view: &SafetyEvidence) -> RuleDecision {
        if !self.meditation_pending()
            || !view.meditation_dialog_verified
            || ctx.frame.subtype != Some(0)
            || ctx.frame.flags.network_retry
            || !self
                .meditation_at
                .is_some_and(|started| ctx.frame.sequence > started.sequence)
        {
            return RuleDecision::Idle;
        }
        self.meditation_confirmation_closed = true;
        offer(
            ActionTag::MeditationConfirm,
            LogicalPoint::new(843, 483),
            Completion::Page(PageId::FlashList),
        )
    }

    fn gold(&mut self, ctx: &RuleContext, view: &SafetyEvidence) -> Option<RuleDecision> {
        if !view.gold_ready || self.gold_done {
            return None;
        }
        if let Some(pending) = self.gold_pending.as_mut() {
            if view.focused_gold == GoldFlash::Absent {
                let start = match pending.absence {
                    Some((start, last)) if ctx.frame.sequence == last.saturating_add(1) => start,
                    Some((_, last)) if ctx.frame.sequence == last => {
                        return Some(RuleDecision::Idle);
                    }
                    _ => ctx.now_ms,
                };
                pending.absence = Some((start, ctx.frame.sequence));
                if ctx.now_ms.saturating_sub(start) >= 350 {
                    self.gold_handled.push(pending.location);
                    self.gold_pending = None;
                    self.gold_rescan_at = None;
                } else if ctx.now_ms.saturating_sub(pending.started) >= 3_000 {
                    self.gold_handled.push(pending.location);
                    self.gold_pending = None;
                }
            } else {
                pending.absence = None;
                if ctx.now_ms.saturating_sub(pending.started) >= 3_000 {
                    if !pending.retried
                        && matches!(view.focused_gold, GoldFlash::Present(point)
                        if nearby(point, pending.location))
                    {
                        pending.started = ctx.now_ms;
                        pending.retried = true;
                        return Some(offer(
                            ActionTag::SafetyGoldFlash,
                            pending.location,
                            Completion::SamePage,
                        ));
                    }
                    self.gold_handled.push(pending.location);
                    self.gold_pending = None;
                }
            }
            if self.gold_pending.is_some() {
                return Some(RuleDecision::Idle);
            }
        }
        if self.gold_rescan_at.is_some_and(|at| ctx.now_ms < at) {
            return Some(RuleDecision::Idle);
        }
        if let GoldFlash::Present(location) = view.gold
            && location.in_bounds()
            && !self
                .gold_handled
                .iter()
                .any(|point| nearby(*point, location))
        {
            self.gold_pending = Some(GoldPending {
                location,
                started: ctx.now_ms,
                retried: false,
                absence: None,
            });
            return Some(offer(
                ActionTag::SafetyGoldFlash,
                location,
                Completion::SamePage,
            ));
        }
        if self.gold_rescan_at.is_none() {
            self.gold_rescan_at = Some(ctx.now_ms.saturating_add(350));
            return Some(RuleDecision::Idle);
        }
        self.gold_done = true;
        None
    }
}

enum Rest {
    Tap,
    Wait,
    Skip,
}

fn nearby(a: LogicalPoint, b: LogicalPoint) -> bool {
    let dx = i32::from(a.0[0]) - i32::from(b.0[0]);
    let dy = i32::from(a.0[1]) - i32::from(b.0[1]);
    dx * dx + dy * dy <= 32 * 32
}

fn offer(tag: ActionTag, point: LogicalPoint, completion: Completion) -> RuleDecision {
    RuleDecision::Offer(ActionSpec::input(tag, point, completion).expect("valid safety action"))
}
