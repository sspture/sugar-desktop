//! S1 taboo event choices and bounded expanded-map scan.

pub const TABOO_TITLES_CN: [(&str, &str); 7] = [
    ("card_ta_00001", "禁忌：铭刻恶意"),
    ("card_ta_00002", "禁忌：暴怒之像"),
    ("card_ta_00003", "禁忌：暴虐欢愉"),
    ("card_ta_00004", "禁忌：虚无指引"),
    ("card_ta_00005", "禁忌：即弃之我"),
    ("card_ta_00006", "禁忌：自由之召"),
    ("card_ta_00007", "禁忌：永生饥渴"),
];

pub fn taboo_title_cn(id: &str) -> Option<&'static str> {
    TABOO_TITLES_CN
        .iter()
        .find_map(|(key, title)| (*key == id).then_some(*title))
}
use crate::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, GoalKind, GoalLedger, GoalName,
    InputCommand, LogicalPoint, PageId, PageVisit, RuleContext, RuleDecision, TransactionId,
    reward_flow::RewardPlan,
    route_handlers::{RouteConfig, RouteObservation},
    seasons::{SeasonConfig, SeasonEvidence, SeasonPlugin, idle, tap},
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

const COPY: &[&str] = &["uk_400_s01_17a_s3", "uk_400_s01_17b_s3"];

pub(crate) fn is_taboo_copy_option(option: &crate::route_events::EventOptionId) -> bool {
    COPY.contains(&option.as_str())
}
const TUNNEL: &[&str] = &["uk_400_s01_18a_s1", "uk_400_s01_18b_s1"];

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct S1Config {
    pub taboo_target: Option<GoalName>,
    pub copies: u8,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Terrain {
    Empty,
    Battle,
    Purple,
    Event,
    Amber,
    Start,
}
pub type MapPoint = (usize, u8);

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct ExpandedBoard {
    pub start: Option<MapPoint>,
    pub columns: Vec<[Terrain; 5]>,
    pub entrances: BTreeSet<MapPoint>,
    pub links: BTreeMap<MapPoint, BTreeSet<MapPoint>>,
}

impl ExpandedBoard {
    pub fn fingerprint(&self) -> BoardFingerprint {
        let mut hasher = DefaultHasher::new();
        self.hash(&mut hasher);
        BoardFingerprint(hasher.finish())
    }

    pub fn extend(&self, next: &Self) -> Option<Self> {
        let mut overlaps = (1..self.columns.len().saturating_sub(1)).filter(|&index| {
            let overlap = self.columns.len() - index;
            overlap >= 2
                && overlap < next.columns.len()
                && self.columns[index..] == next.columns[..overlap]
        });
        let offset = overlaps.next()?;
        if overlaps.next().is_some() {
            return None;
        }
        let shift = |(column, row)| (column + offset, row);
        let mut out = self.clone();
        out.columns.truncate(offset);
        out.columns.extend_from_slice(&next.columns);
        out.entrances
            .extend(next.entrances.iter().copied().map(shift));
        out.links.extend(
            next.links
                .iter()
                .map(|(&from, to)| (shift(from), to.iter().copied().map(shift).collect())),
        );
        Some(out)
    }

    pub fn path(&self) -> Vec<u8> {
        let Some(start) = self.start else {
            return Vec::new();
        };
        let mut paths = BTreeMap::from([(start, Vec::new())]);
        for (point, targets) in &self.links {
            let Some(route) = paths.get(point).cloned() else {
                continue;
            };
            if self.entrances.contains(point) {
                return route;
            }
            for target in targets {
                paths
                    .entry(*target)
                    .or_insert_with(|| route.iter().copied().chain([target.1]).collect());
            }
        }
        self.entrances
            .iter()
            .find_map(|point| paths.remove(point))
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default)]
pub struct S1Evidence {
    pub preview_control: Option<bool>,
    pub expanded_controls_verified: bool,
    pub expanded_rotation: Option<crate::Rotation>,
    pub expanded: Option<ExpandedBoard>,
    pub route_origin: Option<(u8, u8)>,
}

#[derive(Clone, Debug)]
struct Scan {
    original_row: u8,
    started: u64,
    ready: u64,
    swipes: u8,
    close_count: u8,
    finished: bool,
    signature: Option<(Option<BoardFingerprint>, u64)>,
    layout: Option<ExpandedBoard>,
}

#[derive(Clone, Debug, Default)]
pub struct S1 {
    scan: Option<Scan>,
    preview_since: Option<(PageVisit, u64)>,
    manual_since: Option<(PageVisit, u64)>,
    searched: bool,
    route: VecDeque<u8>,
    row: Option<u8>,
    departed: bool,
    last: Option<PageId>,
}

impl S1 {
    pub fn can_copy(cfg: &S1Config, ledger: &GoalLedger, option: &str) -> bool {
        COPY.contains(&option)
            && cfg.copies == 2
            && cfg.taboo_target.is_some()
            && ledger
                .item(GoalKind::Taboo)
                .is_some_and(|item| item.remaining() == 1)
    }

    pub fn observe(&mut self, ctx: &RuleContext, _ev: &SeasonEvidence) {
        if ctx.frame.page != PageId::ExpandedMap && self.last == Some(PageId::ExpandedMap) {
            self.scan = None;
            self.manual_since = None;
        }
        if self.last == Some(PageId::Route)
            && !matches!(ctx.frame.page, PageId::ExpandedMap | PageId::Route)
            && !self.route.is_empty()
        {
            self.departed = true;
        }
        self.last = Some(ctx.frame.page);
    }

    fn preview(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
    ) -> Option<RewardPlan> {
        if cfg.s1.taboo_target.is_none() || self.searched || ev.blocked_transaction || ev.escaping {
            return None;
        }
        let (row, column) = ev.s1.route_origin?;
        if column != 1 {
            return None;
        }
        let (_, entered) = self
            .preview_since
            .filter(|(visit, _)| *visit == ctx.visit)
            .unwrap_or_else(|| {
                self.preview_since = Some((ctx.visit, ctx.now_ms));
                (ctx.visit, ctx.now_ms)
            });
        if ev.s1.preview_control != Some(true) {
            if ctx.now_ms.saturating_sub(entered) < 900 {
                return Some(idle());
            }
            self.searched = true;
            return None;
        }
        self.scan = Some(Scan {
            original_row: row,
            started: ctx.now_ms,
            ready: ctx.now_ms.saturating_add(550),
            swipes: 0,
            close_count: 0,
            finished: false,
            signature: None,
            layout: None,
        });
        self.searched = true;
        Some(tap(
            ActionTag::Navigate,
            [505, 472],
            Completion::Page(PageId::ExpandedMap),
        ))
    }

    fn expanded(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
    ) -> RewardPlan {
        let Some(scan) = self.scan.as_mut() else {
            let (_, entered) = self
                .manual_since
                .filter(|(visit, _)| *visit == ctx.visit)
                .unwrap_or_else(|| {
                    self.manual_since = Some((ctx.visit, ctx.now_ms));
                    (ctx.visit, ctx.now_ms)
                });
            return if ev.s1.expanded_controls_verified
                && !cfg.debug
                && ctx.now_ms.saturating_sub(entered) >= 2_500
            {
                tap(
                    ActionTag::Navigate,
                    [104, 670],
                    Completion::Page(PageId::Route),
                )
            } else {
                idle()
            };
        };
        if !ev.s1.expanded_controls_verified || ctx.now_ms < scan.ready {
            return idle();
        }
        if !scan.finished {
            let expired = ctx.now_ms.saturating_sub(scan.started) >= 6_000;
            let signature = ev.s1.expanded.as_ref().map(ExpandedBoard::fingerprint);
            if !expired
                && !scan.signature.is_some_and(|(before, sequence)| {
                    before == signature && ctx.frame.sequence > sequence
                })
            {
                scan.signature = Some((signature, ctx.frame.sequence));
                return idle();
            }
            let next = ev.s1.expanded.as_ref().and_then(|board| {
                if let Some(previous) = &scan.layout {
                    previous.extend(board)
                } else {
                    (board.start == Some((0, scan.original_row))).then(|| board.clone())
                }
            });
            let resolved = next.is_some();
            if let Some(layout) = next {
                let path = layout.path();
                if !path.is_empty() {
                    self.route = path.into();
                    self.row = Some(scan.original_row);
                }
                scan.layout = Some(layout);
            }
            if expired || !resolved || !self.route.is_empty() || scan.swipes >= 4 {
                scan.finished = true;
                scan.layout = None;
            } else {
                scan.swipes += 1;
                scan.ready = ctx.now_ms.saturating_add(650);
                scan.signature = None;
                let swipe = InputCommand::Swipe {
                    from: LogicalPoint::new(960, 402),
                    to: LogicalPoint::new(606, 402),
                    path: Box::new([]),
                    duration_ms: 500,
                    end_hold_ms: 0,
                };
                return RewardPlan::plain(
                    ActionSpec::with_input(ActionTag::Scroll, swipe, Completion::SamePage)
                        .map_or(RuleDecision::Idle, RuleDecision::Offer),
                );
            }
        }
        if cfg.debug && scan.close_count >= 2 {
            return idle();
        }
        scan.close_count = scan.close_count.saturating_add(1);
        scan.ready = ctx.now_ms.saturating_add(500);
        tap(
            ActionTag::Navigate,
            [104, 670],
            Completion::Page(PageId::Route),
        )
    }
}

impl SeasonPlugin for S1 {
    fn configure_route(
        &mut self,
        ctx: &RuleContext,
        cfg: &SeasonConfig,
        ev: &SeasonEvidence,
        ledger: &GoalLedger,
        rules: &mut RouteConfig,
        route: &mut RouteObservation,
    ) {
        if cfg.s1.taboo_target.is_none() {
            return;
        }
        if ctx.frame.page == PageId::Route {
            if let Some((row, _)) = ev.s1.route_origin.or_else(|| {
                route
                    .map
                    .as_ref()
                    .and_then(|map| map.origin())
                    .map(|origin| (origin.row(), origin.column()))
            }) {
                if self.departed {
                    if self.route.pop_front() == Some(row) {
                        self.row = Some(row);
                    } else {
                        self.route.clear();
                    }
                    self.departed = false;
                }
                if self.row == Some(row) {
                    route.map_signals.planned_row = self.route.front().copied();
                }
            }
            return;
        }
        if ctx.frame.page != PageId::Event {
            return;
        }
        let available = |option: usize| route.event.options[option].available == Some(true);
        let mut copies = Vec::new();
        let mut tunnels = Vec::new();
        for (index, option) in route.event.options.iter().enumerate() {
            if !available(index) {
                continue;
            }
            let key = option.key.as_str();
            let ordinal = index + 1;
            if Self::can_copy(&cfg.s1, ledger, key) {
                copies.push(ordinal);
            } else if COPY.contains(&key)
                && (cfg.s1.copies == 2 || rules.event.smart)
                && (rules.event.smart
                    || (0..route.event.options.len())
                        .any(|other| other != index && available(other)))
            {
                route.event.blocked.push(ordinal);
            }
            if TUNNEL.contains(&key)
                && (!rules.event.smart
                    || ledger.wants(GoalKind::Taboo, cfg.s1.taboo_target.as_ref()))
            {
                tunnels.push(ordinal);
            }
        }
        if rules.event.smart {
            route
                .event
                .seasonal
                .extend(copies.into_iter().chain(tunnels));
        } else {
            route.event.outside.extend(copies.last().copied());
            if route.event.stage.is_some() {
                route.event.suggested.extend(tunnels);
            }
        }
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
            PageId::Route => self.preview(ctx, cfg, ev),
            PageId::ExpandedMap => Some(self.expanded(ctx, cfg, ev)),
            _ => None,
        }
    }
}
