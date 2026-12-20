//! S5 boss selection, child event, and memory route preferences.
use crate::{
    ActionTag, BoardFingerprint, Completion, GoalKind, GoalLedger, LogicalPoint, PageId, PageVisit,
    RuleContext, TransactionId,
    reward_flow::RewardPlan,
    route_handlers::{RouteConfig, RouteObservation},
    seasons::{Season, SeasonConfig, SeasonEvidence, SeasonPlugin, idle, tap},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BossId {
    JudgmentSeraph,
    Valteloti,
}

impl BossId {
    pub fn from_catalog(name: &str) -> Option<Self> {
        match name {
            "nb_en_00734" | "裁决之炽天使" => Some(Self::JudgmentSeraph),
            "nb_en_00735" | "瓦尔特洛缇" => Some(Self::Valteloti),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BossPreference {
    #[default]
    Auto,
    Named(BossId),
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct S5Config {
    pub boss: BossPreference,
    pub pause_qualified_final_shop: bool,
}

#[derive(Clone, Debug, Default)]
pub struct S5Evidence {
    pub boss_ready: Option<bool>,
    pub boss_selected: Option<usize>,
    pub bosses: [Option<BossId>; 2],
    pub child_title: bool,
    pub event_bonus: Option<EventBonus>,
    pub child_heal: bool,
    pub child_option_available: bool,
    pub workshop_event: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventBonus {
    Fragment(LogicalPoint),
    DivineFlash(LogicalPoint),
}

impl EventBonus {
    pub(crate) fn point(self) -> LogicalPoint {
        match self {
            Self::Fragment(point) | Self::DivineFlash(point) => point,
        }
    }
}

impl S5Evidence {
    pub fn source_board(&self) -> Option<BoardFingerprint> {
        let ready = match self.boss_ready {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        };
        let selected = self
            .boss_selected
            .filter(|slot| *slot < 2)
            .map_or(0, |slot| slot + 1);
        let candidate = |boss| match boss {
            None => 0,
            Some(BossId::JudgmentSeraph) => 1,
            Some(BossId::Valteloti) => 2,
        };
        Some(BoardFingerprint(
            ready
                + (selected as u64) * 3
                + candidate(self.bosses[0]) * 9
                + candidate(self.bosses[1]) * 27,
        ))
    }
}

#[derive(Clone, Copy, Debug)]
struct BossChoicePress {
    slot: usize,
    sequence: u64,
    candidate: BossId,
    sent: bool,
}

#[derive(Clone, Debug, Default)]
pub struct S5 {
    boss_visit: Option<PageVisit>,
    boss_press: Option<BossChoicePress>,
    name_unread: Option<u64>,
    highlight_unread: Option<u64>,
    child_selected: Option<(u16, u64, u64)>,
}

impl S5 {
    pub(crate) fn child_selection_active(&self) -> bool {
        self.child_selected.is_some()
    }

    pub(crate) fn boss_choice_sent(&mut self, previous: &Self) {
        if let Some(press) = &mut self.boss_press
            && previous
                .boss_press
                .is_none_or(|old| old.sequence != press.sequence)
        {
            press.sent = true;
        }
    }

    pub fn observe(&mut self, ctx: &RuleContext, ev: &SeasonEvidence) {
        if ctx.frame.page == PageId::BossChoice {
            if self.boss_visit.is_none() {
                self.boss_visit = Some(ctx.visit);
            }
        } else {
            self.boss_visit = None;
            self.boss_press = None;
            self.name_unread = None;
            self.highlight_unread = None;
        }
        if ctx.frame.page != PageId::Event || !ev.s5.child_title {
            self.child_selected = None;
        }
    }

    fn boss(&mut self, ctx: &RuleContext, cfg: &SeasonConfig, ev: &SeasonEvidence) -> RewardPlan {
        let boss = &ev.s5;
        if cfg.s5.boss == BossPreference::Auto && boss.boss_ready == Some(true) {
            return confirm_boss(ActionTag::BossSelect);
        }
        let target = match cfg.s5.boss {
            BossPreference::Auto => None,
            BossPreference::Named(wanted) => {
                let mut matches = boss
                    .bosses
                    .iter()
                    .enumerate()
                    .filter(|(_, name)| **name == Some(wanted));
                let first = matches.next().map(|(slot, _)| slot);
                if matches.next().is_none() {
                    first
                } else {
                    None
                }
            }
        };
        let missing = matches!(cfg.s5.boss, BossPreference::Named(_)) && target.is_none();
        // A fallback selection is provisional. Use the current names until confirmation.
        let fallback = expired(&mut self.name_unread, missing, ctx.now_ms, cfg.debug);
        let tag = ActionTag::BossSelect;
        if let Some(press) = self.boss_press {
            if boss.boss_selected.is_some_and(|slot| slot != press.slot)
                || target.is_some_and(|slot| slot != press.slot)
                || boss.bosses[press.slot].is_some_and(|candidate| candidate != press.candidate)
            {
                self.boss_press = None;
            } else if press.sent
                && boss.boss_ready == Some(true)
                && ctx.frame.sequence > press.sequence
            {
                // The button changed from disabled to enabled after selecting this slot.
                // Round restores the previous season state on a NotSent report.
                return confirm_boss(tag);
            }
        }
        let highlight_unread = boss.boss_ready.is_none()
            || boss.boss_ready == Some(true) && boss.boss_selected.is_none();
        let reselect = expired(
            &mut self.highlight_unread,
            highlight_unread,
            ctx.now_ms,
            cfg.debug,
        );
        if !fallback && highlight_unread && (!reselect || missing) {
            return idle();
        }
        let slot = if fallback {
            0
        } else {
            match cfg.s5.boss {
                BossPreference::Auto => {
                    usize::from(reselect && boss.bosses[0].is_none() && boss.bosses[1].is_some())
                }
                BossPreference::Named(_) => {
                    let Some(target) = target else {
                        return idle();
                    };
                    target
                }
            }
        };
        if slot >= 2 {
            return idle();
        }
        if boss.boss_ready == Some(true) && boss.boss_selected == Some(slot) {
            confirm_boss(tag)
        } else {
            if boss.boss_ready == Some(false)
                && target == Some(slot)
                && let BossPreference::Named(candidate) = cfg.s5.boss
            {
                self.boss_press = Some(BossChoicePress {
                    slot,
                    sequence: ctx.frame.sequence,
                    candidate,
                    sent: false,
                });
            } else {
                // A new tap supersedes the old slot's disabled-to-enabled evidence.
                self.boss_press = None;
            }
            tap(
                tag,
                [463 + 360 * slot as u16, 324],
                Completion::BoardChanged,
            )
        }
    }

    fn child(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
    ) -> Option<RewardPlan> {
        if cfg.season != Season::S5
            || cfg.collecting
            || ev.escaping
            || ev.blocked_transaction
            || !matches!(cfg.event_season, Season::Unspecified | Season::S5)
            || !ev.s5.child_title
        {
            return None;
        }
        let layout = ctx
            .frame
            .subtype
            .filter(|layout| (2..=3).contains(layout))?;
        if !ev.s5.child_heal || !ev.s5.child_option_available {
            self.child_selected = None;
            return None;
        }
        let point = if layout == 2 { [890, 664] } else { [723, 664] };
        if let Some((before, at, sequence)) = self.child_selected {
            if before != layout {
                self.child_selected = None;
                return Some(idle());
            }
            if ctx.now_ms.saturating_sub(at) < 500 || ctx.frame.sequence <= sequence {
                return Some(idle());
            }
            self.child_selected = None;
            return Some(tap(ActionTag::EventConfirm, point, Completion::Advanced));
        }
        self.child_selected = Some((layout, ctx.now_ms, ctx.frame.sequence));
        Some(tap(ActionTag::EventChoice, point, Completion::SamePage))
    }
}

impl SeasonPlugin for S5 {
    fn configure_route(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
        rules: &mut RouteConfig,
        route: &mut RouteObservation,
    ) {
        if ctx.frame.page != PageId::Event || !cfg.farming || cfg.collecting {
            return;
        }
        if ev.s5.workshop_event && route.event.options.len() == 2 {
            route.event.fixed = Some(
                if ledger.memory_upgrade_pending() && !ledger.memory_upgrade_unavailable() {
                    1
                } else {
                    2
                },
            );
        }
        if !rules.event.smart || !ledger.wants(GoalKind::Memory, None) {
            return;
        }
        let available = |index| {
            route
                .event
                .options
                .get(index)
                .is_some_and(|o: &crate::route_events::EventOption| o.available == Some(true))
        };
        let direct = ev
            .event
            .iter()
            .enumerate()
            .filter_map(|(i, tag)| (available(i) && tag.memory_direct).then_some(i + 1));
        let later = ev.event.iter().enumerate().filter_map(|(i, tag)| {
            (available(i) && !tag.memory_direct && tag.memory_later).then_some(i + 1)
        });
        route.event.seasonal.extend(direct.chain(later));
    }

    fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        _ledger: &GoalLedger,
        _tx: Option<TransactionId>,
    ) -> Option<RewardPlan> {
        match ctx.frame.page {
            PageId::BossChoice => Some(self.boss(ctx, cfg, ev)),
            PageId::Event => self.child(ctx, cfg, ev),
            _ => None,
        }
    }
}

fn confirm_boss(tag: ActionTag) -> RewardPlan {
    tap(
        tag,
        [1163, 671],
        Completion::OneOf(&[PageId::Route, PageId::Battle, PageId::Settlement]),
    )
}

fn expired(timer: &mut Option<u64>, missing: bool, at: u64, debug: bool) -> bool {
    if !missing {
        *timer = None;
        return false;
    }
    let started = *timer.get_or_insert(at);
    !debug && at.saturating_sub(started) >= 3_000
}
