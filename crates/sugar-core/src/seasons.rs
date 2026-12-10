//! A season supplies its own choices and preferences to the shared round engine.
use crate::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, GoalLedger, LogicalPoint, PageId,
    RuleContext, RuleDecision, TransactionId,
    reward_flow::RewardPlan,
    route_handlers::{RouteConfig, RouteObservation},
    route_map::FloorProgress,
};
use crate::{
    season_s1::{S1, S1Config, S1Evidence},
    season_s3::{S3, S3Config, S3Evidence},
    season_s4::{S4, S4Config, S4Evidence},
    season_s5::{S5, S5Config, S5Evidence},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Season {
    #[default]
    Unspecified,
    S1,
    S3,
    S4,
    S5,
}

impl Season {
    pub const fn from_element(element: u8) -> Self {
        match element {
            1 => Self::S1,
            3 => Self::S3,
            4 => Self::S4,
            5 => Self::S5,
            _ => Self::Unspecified,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SeasonConfig {
    pub season: Season,
    pub event_season: Season,
    pub farming: bool,
    pub debug: bool,
    pub collecting: bool,
    pub s1: S1Config,
    pub s3: S3Config,
    pub s4: S4Config,
    pub s5: S5Config,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SeasonOption {
    pub engraving_direct: bool,
    pub engraving_later: bool,
    pub survival_direct: bool,
    pub survival_later: bool,
    pub memory_direct: bool,
    pub memory_later: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SeasonEvidence {
    pub s1: S1Evidence,
    pub s3: S3Evidence,
    pub s4: S4Evidence,
    pub s5: S5Evidence,
    // Same ordering as the verified EventEvidence options, from their pinned catalog rows.
    pub event: Vec<SeasonOption>,
    pub floor: Option<FloorProgress>,
    pub blocked_transaction: bool,
    pub escaping: bool,
}

impl SeasonEvidence {
    pub fn normalize(&self, mut frame: crate::FrameSnapshot) -> crate::FrameSnapshot {
        if frame.page == PageId::Unknown
            && !frame.flags.network_retry
            && !frame.flags.overlay_incomplete
            && self.s1.expanded_controls_verified
            && self.s1.expanded.is_some()
        {
            frame.page = PageId::ExpandedMap;
            frame.quality = crate::FrameQuality::Known;
            frame.subtype = None;
        }
        if self.s4.foreground_verified
            && matches!(
                frame.page,
                PageId::Unknown | PageId::Notice | PageId::CardRecipient | PageId::DesireReward
            )
            && !frame.flags.network_retry
            && !frame.flags.overlay_incomplete
        {
            frame.page = PageId::DesireReward;
            frame.quality = crate::FrameQuality::Known;
            frame.subtype = None;
            frame.rotation = self.s4.rotation.or(frame.rotation);
        }
        if frame.page == PageId::ExpandedMap {
            frame.rotation = self.s1.expanded_rotation.or(frame.rotation);
        }
        frame.board = self.source_board(frame.page).or(frame.board);
        frame
    }

    pub fn source_board(&self, page: PageId) -> Option<BoardFingerprint> {
        match page {
            PageId::BossChoice => self.s5.source_board(),
            PageId::DesireReward => self.s4.source_board(),
            PageId::ExpandedMap => self.s1.expanded.as_ref().map(|board| board.fingerprint()),
            _ => None,
        }
    }
}

pub trait SeasonPlugin {
    fn configure_route(
        &mut self,
        _ctx: &RuleContext,
        _cfg: &SeasonConfig,
        _ev: &SeasonEvidence,
        _ledger: &GoalLedger,
        _rules: &mut RouteConfig,
        _route: &mut RouteObservation,
    ) {
    }

    fn decide(
        &mut self,
        _ctx: &RuleContext,
        _cfg: &SeasonConfig,
        _ev: &SeasonEvidence,
        _ledger: &GoalLedger,
        _tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        None
    }
}

#[derive(Clone, Debug, Default)]
pub struct SeasonState {
    pub s1: S1,
    pub s3: S3,
    pub s4: S4,
    pub s5: S5,
    active: Season,
}

impl SeasonState {
    pub fn observe(&mut self, ctx: &RuleContext, cfg: &SeasonConfig, ev: &SeasonEvidence) {
        if !ctx.frame.is_complete()
            || ctx.frame.flags.network_retry
            || crate::is_interrupt_page(ctx.frame.page)
        {
            return;
        }
        if self.active != cfg.season || ctx.frame.page == PageId::Formation {
            *self = Self {
                active: cfg.season,
                ..Self::default()
            };
        }
        self.s1.observe(ctx, ev);
        self.s3.observe(ctx, ev);
        self.s4.observe(ctx, ev);
        self.s5.observe(ctx, ev);
    }

    pub fn configure_route(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
        rules: &mut RouteConfig,
        route: &mut RouteObservation,
    ) {
        match cfg.season {
            Season::S1 => self.s1.configure_route(ctx, cfg, ev, ledger, rules, route),
            Season::S3 => self.s3.configure_route(ctx, cfg, ev, ledger, rules, route),
            Season::S4 => self.s4.configure_route(ctx, cfg, ev, ledger, rules, route),
            Season::S5 => self.s5.configure_route(ctx, cfg, ev, ledger, rules, route),
            Season::Unspecified => {}
        }
        // Taboo tunnels can belong to the map's event pack rather than the equipped season.
        if cfg.event_season == Season::S1 && cfg.season != Season::S1 {
            self.s1.configure_route(ctx, cfg, ev, ledger, rules, route);
        }
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
        tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        if !ctx.frame.is_complete() || ctx.frame.flags.network_retry {
            return None;
        }
        match ctx.frame.page {
            PageId::ExpandedMap => return self.s1.decide(ctx, cfg, ev, ledger, tx),
            PageId::BossChoice => return self.s5.decide(ctx, cfg, ev, ledger, tx),
            PageId::DesireReward => return self.s4.decide(ctx, cfg, ev, ledger, tx),
            _ => {}
        }
        if ctx.frame.page == PageId::Route
            && cfg.event_season == Season::S1
            && cfg.season != Season::S1
            && let Some(decision) = self.s1.decide(ctx, cfg, ev, ledger, tx)
        {
            return Some(decision);
        }
        match cfg.season {
            Season::S1 => self.s1.decide(ctx, cfg, ev, ledger, tx),
            Season::S3 => self.s3.decide(ctx, cfg, ev, ledger, tx),
            Season::S4 => self.s4.decide(ctx, cfg, ev, ledger, tx),
            Season::S5 => self.s5.decide(ctx, cfg, ev, ledger, tx),
            Season::Unspecified if cfg.event_season == Season::S1 => {
                self.s1.decide(ctx, cfg, ev, ledger, tx)
            }
            Season::Unspecified => None,
        }
    }

    pub fn acknowledge(&mut self, action: ActionTag) {
        self.s4.acknowledge(action);
    }

    pub fn desire_shop_target<'a>(&self, cfg: &'a SeasonConfig) -> Option<&'a crate::GoalName> {
        self.s4.shop_target(cfg)
    }

    pub fn accept_paid_desire(&mut self, ev: &S4Evidence, cfg: &SeasonConfig) {
        self.s4.accept_paid_desire(ev, cfg);
    }
}

pub(crate) fn tap(
    tag: ActionTag,
    point: impl Into<LogicalPoint>,
    completion: Completion,
) -> RewardPlan {
    RewardPlan::plain(
        ActionSpec::input(tag, point, completion).map_or(RuleDecision::Idle, RuleDecision::Offer),
    )
}

pub(crate) fn idle() -> RewardPlan {
    RewardPlan::plain(RuleDecision::Idle)
}
