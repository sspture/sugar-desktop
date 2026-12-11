//! Bounded opening map capture and verified execution through the normal route selector.

use std::{collections::BTreeSet, sync::Arc};

use crate::{
    ActionIntent, ActionSpec, ActionTag, AttemptId, Completion, InputCommand, LogicalPoint, PageId,
    PageVisit, RuleContext, RuleDecision,
    route_map::{
        MapEvidence, MapSignals, MapTile, NodePosition, RouteNode, RoutePick, RouteWeights,
        route_tile_score,
    },
    route_survey::{MapView, SurveyPoint},
    seasons::Season,
};

const SCAN_LIMIT_MS: u64 = 18_000;
const MAX_SWIPES: u8 = 11;
const PAN_FROM: u16 = 850;
const PAN_WIDTH: u16 = 320;
const SHORT_PAN_WIDTH: u16 = 164;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteDecisionState {
    Scanning,
    Following,
    Fallback,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteDecision {
    pub state: RouteDecisionState,
    pub reason: String,
    pub pick: Option<RoutePick>,
    pub next: Vec<MapTile>,
    pub season: Season,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteChart {
    pub board: Arc<MapView>,
    pub current: Option<SurveyPoint>,
    pub planned: Arc<[SurveyPoint]>,
    pub season: Season,
    pub partial: bool,
}

#[derive(Default)]
pub(crate) struct SurveyRuntime {
    attempted: bool,
    left_start: bool,
    preview_wait: Option<(PageVisit, u64)>,
    scan: Option<Scan>,
    guide: Option<Guide>,
    proposed: Option<(SurveyPoint, RoutePick)>,
    decision: Option<RouteDecision>,
    verified_prefix: Option<Arc<MapView>>,
    detail_dismiss: Option<(u64, bool)>,
}

struct Scan {
    start_row: u8,
    started: u64,
    last_open: u64,
    ready: u64,
    stable: Option<(MapView, u64, u64)>,
    board: Option<Arc<MapView>>,
    terminal: Option<Arc<MapView>>,
    swipes: u8,
    rescans: usize,
    last_advance: u16,
    opens: u8,
    open_attempt: Option<AttemptId>,
    pan: Option<Pan>,
    pan_retry: bool,
    opened: bool,
    closing: bool,
}

struct Pan {
    from: u16,
    to: u16,
    attempt: Option<AttemptId>,
}

impl Scan {
    fn advance(&mut self, now_ms: u64, distance: u16) -> RuleDecision {
        self.last_advance = distance;
        self.swipe(now_ms, PAN_FROM, PAN_FROM - distance)
    }

    fn swipe(&mut self, now_ms: u64, from: u16, to: u16) -> RuleDecision {
        self.ready = now_ms.saturating_add(1_100);
        self.stable = None;
        self.pan = Some(Pan {
            from,
            to,
            attempt: None,
        });
        self.pan_retry = false;
        let swipe = InputCommand::Swipe {
            from: LogicalPoint::new(from, 423),
            to: LogicalPoint::new(to, 423),
            path: Box::new([]),
            duration_ms: 650,
            end_hold_ms: 130,
        };
        RuleDecision::Offer(
            ActionSpec::with_input(ActionTag::Scroll, swipe, Completion::SamePage)
                .expect("fixed map swipe coordinates"),
        )
    }
}

struct Guide {
    board: Arc<MapView>,
    current: SurveyPoint,
    partial: bool,
    // Rows reachable from the last verified position after a confirmed departure.
    // Keep the graph while local decisions advance through temporarily unreadable views.
    candidates: Option<BTreeSet<SurveyPoint>>,
    crossing: Option<Crossing>,
    planned: Arc<[SurveyPoint]>,
}

impl Guide {
    fn from_board(board: Arc<MapView>, partial: bool) -> Option<Self> {
        Some(Self {
            current: board.start?,
            board,
            partial,
            candidates: None,
            crossing: None,
            planned: Arc::default(),
        })
    }

    fn chart_current(&self) -> Option<SurveyPoint> {
        let current = self.candidates.is_none().then_some(self.current);
        let Some(crossing) = self
            .crossing
            .as_ref()
            .filter(|crossing| crossing.left_route)
        else {
            return current;
        };
        crossing.target.or_else(|| {
            current
                .filter(|point| self.board.boss_from.contains(point))
                .and_then(|_| self.board.boss_point())
        })
    }

    fn depart(&mut self) {
        let origins = self
            .candidates
            .take()
            .unwrap_or_else(|| BTreeSet::from([self.current]));
        self.candidates = Some(
            origins
                .iter()
                .filter_map(|origin| self.board.links.get(origin))
                .flatten()
                .copied()
                .collect(),
        );
        self.planned = Arc::default();
    }
}

struct Crossing {
    attempt: AttemptId,
    visit: PageVisit,
    target: Option<SurveyPoint>,
    pick: RoutePick,
    left_route: bool,
}

impl SurveyRuntime {
    pub fn disable(&mut self) {
        let scan = self.scan.take().map(|mut scan| {
            // If the survey owns an open map, return via the verified close control.
            scan.closing = true;
            scan.terminal = None;
            scan
        });
        *self = Self {
            scan,
            detail_dismiss: self.detail_dismiss,
            ..Self::default()
        };
    }

    pub fn chart(&self) -> Option<RouteChart> {
        if let Some(guide) = &self.guide {
            return Some(RouteChart {
                board: Arc::clone(&guide.board),
                current: guide.chart_current(),
                planned: Arc::clone(&guide.planned),
                season: Season::Unspecified,
                partial: guide.partial,
            });
        }
        let board = self.verified_prefix.as_ref()?;
        Some(RouteChart {
            board: Arc::clone(board),
            current: self.scan.as_ref().and(board.start),
            planned: Arc::default(),
            season: Season::Unspecified,
            partial: false,
        })
    }

    pub fn observes_expanded(&self) -> bool {
        self.scan.is_some()
    }

    pub fn release_if_unclassified(&mut self, now_ms: u64, disabled: bool) -> bool {
        let Some(scan) = self
            .scan
            .take_if(|scan| disabled || now_ms.saturating_sub(scan.started) >= SCAN_LIMIT_MS)
        else {
            return false;
        };
        if disabled {
            self.guide = None;
        } else if self.guide.is_none() {
            self.guide = scan
                .terminal
                .and_then(|board| Guide::from_board(board, true));
        }
        let reason = if self.guide.is_some() {
            "关闭位置未核实，先安全返回，保留已核实的路线"
        } else {
            "扫图结束，关闭位置未核实；交还当前画面的安全恢复"
        };
        self.status(RouteDecisionState::Fallback, reason);
        scan.opened
    }

    pub fn observe(&mut self, page: PageId) {
        if page == PageId::Route {
            self.detail_dismiss = None;
        }
        if matches!(
            page,
            PageId::Formation
                | PageId::Home
                | PageId::HomeAlternate
                | PageId::Login
                | PageId::ExplorationResult
        ) {
            *self = Self::default();
        }
        if (matches!(
            page,
            PageId::Battle
                | PageId::Event
                | PageId::Safety
                | PageId::Story
                | PageId::Shop
                | PageId::Settlement
        ) || (44..=50).contains(&page.raw()))
            && let Some(guide) = self.guide.as_mut()
            && let Some(crossing) = guide.crossing.as_mut()
            && !crossing.left_route
        {
            crossing.left_route = true;
            // Move the chart immediately. Keep the actual routing anchor until the next
            // compact map supplies the row and confirmed outgoing links.
            if let Some(&first) = guide.planned.first()
                && crossing.target == Some(first)
            {
                guide.planned = Arc::from(&guide.planned[1..]);
            }
        }
    }

    pub fn decision(&self, page: PageId) -> Option<RouteDecision> {
        matches!(page, PageId::Route | PageId::ExpandedMap)
            .then(|| self.decision.clone())
            .flatten()
    }

    pub fn compact(
        &mut self,
        ctx: &RuleContext,
        evidence: &MapEvidence,
        preview: Option<bool>,
        weights: RouteWeights,
        signals: &mut MapSignals,
        prefer_event: bool,
    ) -> Option<RuleDecision> {
        self.proposed = None;
        let origin = evidence.origin()?;
        if signals.must_leave
            || signals.expect_opening_card
            || signals.blocked_transaction
            // A missing engraving is an exit condition only on the approach to the boss.
            || (signals.abort_first_floor && origin.column() == 4)
            || signals.planned_row.is_some()
        {
            self.decision = None;
            return None;
        }
        if let Some(scan) = &mut self.scan {
            if !scan.closing && !scan.opened {
                let elapsed = ctx.now_ms.saturating_sub(scan.last_open);
                if scan.opens < 2
                    && elapsed >= 1_200
                    && ctx.now_ms.saturating_sub(scan.started) < SCAN_LIMIT_MS
                    && origin.column() == 1
                    && origin.row() == scan.start_row
                    && preview == Some(true)
                {
                    scan.last_open = ctx.now_ms;
                    scan.ready = ctx.now_ms.saturating_add(600);
                    self.status(
                        RouteDecisionState::Scanning,
                        "仍在起点分路，地图按钮已核实，重试打开一次",
                    );
                    return Some(map_tap([505, 472], PageId::ExpandedMap));
                }
                if elapsed < 4_000 && ctx.now_ms.saturating_sub(scan.started) < SCAN_LIMIT_MS {
                    return Some(RuleDecision::Idle);
                }
            }
            if !scan.closing {
                let reason = if scan.opened {
                    "扫图期间地图已关闭，继续按当前分路选择"
                } else if scan.opens >= 2 {
                    "重试后仍未识别到展开地图，继续按当前分路选择"
                } else {
                    "未识别到展开地图，继续按当前分路选择"
                };
                self.status(RouteDecisionState::Fallback, reason);
            }
            self.scan = None;
        }
        if origin.column() == 1 && self.left_start {
            *self = Self::default();
        } else if origin.column() > 1 {
            self.left_start = true;
        }
        if origin.column() == 1 && !self.attempted {
            if preview != Some(true) {
                let (visit, since) = self.preview_wait.get_or_insert((ctx.visit, ctx.now_ms));
                if *visit != ctx.visit {
                    (*visit, *since) = (ctx.visit, ctx.now_ms);
                }
                if ctx.now_ms.saturating_sub(*since) < 1_500 {
                    self.status(
                        RouteDecisionState::Scanning,
                        "已核实起点，正在核实展开地图按钮",
                    );
                    return Some(RuleDecision::Idle);
                }
                self.status(
                    RouteDecisionState::Fallback,
                    "展开地图按钮未核实，继续按当前分路选择",
                );
                return None;
            }
            self.preview_wait = None;
            self.attempted = true;
            self.scan = Some(Scan {
                start_row: origin.row(),
                started: ctx.now_ms,
                last_open: ctx.now_ms,
                ready: ctx.now_ms.saturating_add(600),
                stable: None,
                board: None,
                terminal: None,
                swipes: 0,
                rescans: 0,
                last_advance: PAN_WIDTH,
                opens: 0,
                open_attempt: None,
                pan: None,
                pan_retry: false,
                opened: false,
                closing: false,
            });
            self.status(
                RouteDecisionState::Scanning,
                "展开地图，读取起点与首领之间的连线",
            );
            return Some(map_tap([505, 472], PageId::ExpandedMap));
        }
        let guide = self.guide.as_mut()?;
        let expected = guide
            .crossing
            .take_if(|crossing| crossing.left_route && crossing.visit != ctx.visit)
            .and_then(|crossing| {
                guide.depart();
                crossing.target
            });
        let mut rerouted = false;
        if let Some(candidates) = &guide.candidates {
            let mut located = candidates.iter().copied().filter(|&point| {
                matches_position(&guide.board, point, evidence, origin, guide.partial)
                    || (point.1 == origin.row() && guide.board.boss_from.contains(&point))
            });
            let Some(actual) = located.next().filter(|_| located.next().is_none()) else {
                self.status(
                    RouteDecisionState::Fallback,
                    "当前位置尚未与全图对上，保留地图并按当前分路选择",
                );
                return None;
            };
            rerouted = expected != Some(actual);
            guide.current = actual;
            guide.candidates = None;
        }
        if guide.board.boss_from.contains(&guide.current) {
            self.status(
                RouteDecisionState::Fallback,
                "已到首领前的最后一站，核对当前首领入口",
            );
            return None;
        }
        if !matches_position(&guide.board, guide.current, evidence, origin, guide.partial) {
            // Keep the reference point while the compact-map animation is settling.
            guide.planned = Arc::default();
            self.status(
                RouteDecisionState::Fallback,
                "当前分路与全图暂未对上，按现场连线核实",
            );
            return None;
        }
        // The compact map verifies season rewards that are not readable in the wider view.
        for row in 1..=5 {
            let target = (guide.current.0 + 1, row);
            if !guide.board.links[&guide.current].contains(&target) {
                continue;
            }
            let next = NodePosition::new(row, origin.column() + 1).expect("compact map rows");
            if let Some(mut tile) = evidence.graph.tile(next) {
                let recorded = guide.board.tile(target);
                if let Some(recorded) = recorded {
                    tile.reward.mask_body |= recorded.reward.mask_body;
                    tile.reward.desire |= recorded.reward.desire;
                }
                if recorded != Some(tile) {
                    Arc::make_mut(&mut guide.board).columns[target.0][usize::from(row - 1)] =
                        Some(tile);
                }
            }
        }
        let target_rewards_first = signals
            .reward_weights
            .and_then(|weights| weights.s3)
            .is_some_and(|s3| s3.mask_needed || s3.gear_needed);
        let node_order = signals
            .node_order
            .as_ref()
            .filter(|_| !target_rewards_first)
            .map_or(&[][..], |order| order.as_slice());
        let Some(plan) = guide.board.plan_by_node_order(
            guide.current,
            weights,
            signals.reward_weights,
            prefer_event && signals.node_order.is_none(),
            node_order,
        ) else {
            guide.planned = Arc::default();
            self.status(
                RouteDecisionState::Fallback,
                "当前位置到首领的连线不足，继续按当前分路选择",
            );
            return None;
        };
        let first = plan.steps.first()?;
        let Some(pick) = live_pick(evidence, origin, first.point.1) else {
            guide.planned = Arc::default();
            self.status(
                RouteDecisionState::Fallback,
                "下一步的按钮位置尚未核实，按当前分路选择",
            );
            return None;
        };
        signals.planned_row = Some(first.point.1);
        self.proposed = Some((first.point, pick));
        if !guide
            .planned
            .iter()
            .copied()
            .eq(plan.steps.iter().map(|step| step.point))
        {
            guide.planned = plan.steps.iter().map(|step| step.point).collect();
        }
        let mut ranked = [0.0_f64; 9];
        let mut counts = [0_usize; 9];
        for step in &plan.steps {
            let kind = step.tile.kind as usize;
            ranked[kind] += route_tile_score(step.tile, weights, signals.reward_weights);
            counts[kind] += 1;
        }
        let reason = (1..=8)
            .filter(|&kind| counts[kind] > 0)
            .max_by(|&a, &b| ranked[a].total_cmp(&ranked[b]))
            .and_then(|kind| RouteNode::from_value(kind as u8).map(|node| (node, counts[kind])))
            .map_or_else(
                || "按当前优先级选取通往首领的路线".to_owned(),
                |(node, count)| {
                    format!(
                        "按当前优先级选取到首领得分最高的路线，主要贡献为 {} 处{}",
                        count,
                        node_name(node)
                    )
                },
            );
        let mut reason = reason;
        if let Some(&first) = node_order.first() {
            let count = counts[first as usize];
            reason = format!(
                "先比较{}数量，本路线经过 {count} 处{}。",
                node_name(first),
                node_name(first)
            );
            if let Some(alternative) = plan
                .first_choice_counts
                .iter()
                .enumerate()
                .filter(|(index, _)| *index + 1 != usize::from(plan.steps[0].point.1))
                .filter_map(|(_, count)| *count)
                .max()
            {
                reason.push_str(&format!("其他已核实分支最多 {alternative} 处。"));
            }
        } else if signals.node_order.is_some() && target_rewards_first {
            reason = format!("已启用目标奖励优先。{reason}");
        }
        if let Some(rewards) = signals.reward_weights {
            if rewards.s3.is_some_and(|policy| policy.mask_needed) {
                let count = plan
                    .steps
                    .iter()
                    .filter(|step| step.tile.reward.mask_body)
                    .count();
                if count > 0 {
                    reason =
                        format!("仍缺面具或面具刻印，本路线经过 {count} 个面具奖励节点。{reason}");
                }
            }
            if rewards.desire > 0.0 {
                let count = plan
                    .steps
                    .iter()
                    .filter(|step| step.tile.reward.desire)
                    .count();
                if count > 0 {
                    reason =
                        format!("按欲望目标加权，本路线经过 {count} 个欲望卡奖励节点。{reason}");
                }
            }
        }
        if guide.partial {
            reason = format!("仅在已核实通往首领的分支中规划。{reason}");
        }
        self.decision = Some(RouteDecision {
            state: RouteDecisionState::Following,
            reason: if rerouted {
                format!("从实际到达的位置重算。{reason}")
            } else {
                reason
            },
            pick: Some(pick),
            next: plan.steps.iter().map(|step| step.tile).collect(),
            season: Season::Unspecified,
        });
        None
    }

    pub(super) fn node_details(&mut self, ctx: &RuleContext) -> Option<RuleDecision> {
        if let Some(scan) = &mut self.scan {
            scan.opened = true;
            scan.stable = None;
            if ctx.now_ms.saturating_sub(scan.started) >= SCAN_LIMIT_MS {
                return self.expanded(ctx, None, false);
            }
        }
        let (input, action, reason) = match self.detail_dismiss {
            None => {
                self.detail_dismiss = Some((ctx.now_ms, false));
                (
                    InputCommand::Tap(LogicalPoint::new(1210, 665)),
                    ActionTag::Navigate,
                    "发现地图节点详情，点击右下空白处收起",
                )
            }
            Some((at, false)) if ctx.now_ms.saturating_sub(at) >= 1_200 => {
                self.detail_dismiss = Some((ctx.now_ms, true));
                (
                    InputCommand::Back,
                    ActionTag::RecoveryBack,
                    "节点详情未收起，核实游戏前台后尝试返回",
                )
            }
            _ => return Some(RuleDecision::Idle),
        };
        self.status(RouteDecisionState::Scanning, reason);
        Some(RuleDecision::Offer(
            ActionSpec::with_input(action, input, Completion::SamePage)
                .expect("verified map details dismissal"),
        ))
    }

    pub fn expanded(
        &mut self,
        ctx: &RuleContext,
        view: Option<&MapView>,
        close_verified: bool,
    ) -> Option<RuleDecision> {
        if close_verified {
            self.detail_dismiss = None;
        }
        let scan = self.scan.as_mut()?;
        scan.opened = true;
        let expired = ctx.now_ms.saturating_sub(scan.started) >= SCAN_LIMIT_MS;
        if scan.closing || expired {
            if self.guide.is_none() {
                self.guide = scan
                    .terminal
                    .take()
                    .and_then(|board| Guide::from_board(board, true));
            }
            let reason = if expired && !scan.closing {
                let verified = scan.board.as_ref().map_or(0, |board| board.columns.len());
                if self.guide.is_some() {
                    "扫图超时，保留已核实通往首领的路线".to_owned()
                } else {
                    format!("扫图超时，已核实 {verified} 列，继续按当前分路选择")
                }
            } else {
                "结束扫图，继续按当前分路选择".to_owned()
            };
            if !close_verified {
                self.release_unread_close(&reason);
                return Some(map_back());
            }
            self.scan = None;
            if self.guide.is_none() {
                self.status(RouteDecisionState::Fallback, &reason);
            }
            return Some(map_tap([104, 670], PageId::Route));
        }
        if !close_verified || ctx.now_ms < scan.ready {
            return Some(RuleDecision::Idle);
        }
        if scan.pan_retry
            && let Some(pan) = &scan.pan
        {
            return Some(scan.swipe(ctx.now_ms, pan.from, pan.to));
        }
        let settled = view.is_some_and(|view| {
            scan.stable.as_ref().is_some_and(|(old, since, sequence)| {
                old == view
                    && *sequence != ctx.frame.sequence
                    && ctx.now_ms.saturating_sub(*since) >= 200
            })
        });
        if !settled {
            if let Some(view) = view {
                if scan.stable.as_ref().is_none_or(|(old, _, _)| old != view) {
                    scan.stable = Some((view.clone(), ctx.now_ms, ctx.frame.sequence));
                }
            } else {
                scan.stable = None;
            }
            return Some(RuleDecision::Idle);
        }
        let joined = view.and_then(|view| match &scan.board {
            Some(board) => board.append(view),
            None => (view.start == Some((0, scan.start_row))).then(|| view.clone()),
        });
        let anchored = scan.rescans == 1
            && scan
                .board
                .as_ref()
                .zip(view)
                .is_some_and(|(prefix, view)| prefix.contains_view(view));
        if let Some(board) = joined.as_ref()
            && let Some(start) = board.start
            && connected_region(board, start)
        {
            self.guide = Guide::from_board(Arc::new(joined.expect("joined board")), false);
            scan.closing = true;
            self.verified_prefix = None;
            self.status(
                RouteDecisionState::Scanning,
                "已核实起点到首领的全图连线，收图后计算分路",
            );
        } else {
            let verified = scan.board.as_ref().map_or(0, |board| board.columns.len());
            let exhausted = scan.swipes >= MAX_SWIPES;
            let problem = if let Some(board) = joined {
                let columns = board.columns.len();
                if !board.boss_from.is_empty() {
                    let reaches_boss = board.start.is_some_and(|start| {
                        board
                            .plan(start, RouteWeights([0.0; 8]), None, false)
                            .is_some()
                    });
                    scan.terminal = reaches_boss.then(|| Arc::new(board));
                    format!("已读到首领和 {columns} 列，但有分支未验证连通")
                } else if exhausted {
                    format!("已核实 {columns} 列，滑动次数用完，仍未读到首领")
                } else {
                    let resumed = if scan.rescans > 0 {
                        "补读接上，"
                    } else {
                        ""
                    };
                    let board = Arc::new(board);
                    scan.board = Some(Arc::clone(&board));
                    self.verified_prefix = Some(board);
                    scan.rescans = 0;
                    let decision = scan.advance(ctx.now_ms, PAN_WIDTH);
                    self.status(
                        RouteDecisionState::Scanning,
                        &format!("{resumed}已核实 {columns} 列节点，继续向首领方向读图"),
                    );
                    return Some(decision);
                }
            } else if scan.board.is_none() {
                "大地图起点没有核实".into()
            } else {
                let visible = view.map_or(0, |board| board.columns.len());
                format!("已核实 {verified} 列，当前画面读出 {visible} 列，重叠节点和连线未能接续")
            };
            if !exhausted && scan.board.is_some() && scan.rescans < 2 {
                scan.rescans += 1;
                let (decision, next) = if scan.rescans == 1 {
                    (
                        scan.swipe(ctx.now_ms, PAN_FROM - scan.last_advance, PAN_FROM),
                        "回拖寻找上一个已核实位置",
                    )
                } else {
                    let next = if anchored {
                        "已回到已核实的地图段，改为短距离向前扫"
                    } else {
                        "回拖后还未重新核实位置，短滑复核一次"
                    };
                    (scan.advance(ctx.now_ms, SHORT_PAN_WIDTH), next)
                };
                self.status(RouteDecisionState::Scanning, &format!("{problem}，{next}"));
                return Some(decision);
            }
            scan.closing = true;
            self.guide = scan
                .terminal
                .take()
                .and_then(|board| Guide::from_board(board, true));
            if self.guide.is_some() {
                self.verified_prefix = None;
                self.status(
                    RouteDecisionState::Scanning,
                    "保留已核实通往首领的路线，其他分支未读全",
                );
            } else {
                self.status(
                    RouteDecisionState::Fallback,
                    &format!("{problem}，继续按当前分路选择"),
                );
            }
        }
        Some(map_tap([104, 670], PageId::Route))
    }

    pub fn dispatched(&mut self, intent: &ActionIntent) {
        if let Some(scan) = &mut self.scan {
            if !scan.opened
                && intent.action == ActionTag::Navigate
                && intent.input == InputCommand::Tap(LogicalPoint::new(505, 472))
            {
                scan.opens += 1;
                scan.open_attempt = Some(intent.attempt);
            }
            if intent.action == ActionTag::Scroll
                && let Some(pan) = scan.pan.as_mut().filter(|pan| pan.attempt.is_none())
                && matches!(&intent.input, InputCommand::Swipe {from, to, ..}
                    if *from == LogicalPoint::new(pan.from, 423)
                        && *to == LogicalPoint::new(pan.to, 423))
            {
                scan.swipes += 1;
                pan.attempt = Some(intent.attempt);
            }
        }
        if intent.action != ActionTag::RouteSelect {
            return;
        }
        let Some(guide) = self.guide.as_mut() else {
            return;
        };
        let Some(pick) = [RoutePick::Upper, RoutePick::Middle, RoutePick::Lower]
            .into_iter()
            .find(|pick| intent.input == InputCommand::Tap(pick.point()))
        else {
            return;
        };
        let target = self
            .proposed
            .take()
            .filter(|&(_, proposed_pick)| proposed_pick == pick)
            .map(|(target, _)| target);
        if let Some(crossing) = guide.crossing.as_mut()
            && crossing.visit == intent.visit
            && crossing.pick == pick
        {
            crossing.attempt = intent.attempt;
            crossing.target = target.or(crossing.target);
            return;
        }
        guide.crossing = Some(Crossing {
            attempt: intent.attempt,
            visit: intent.visit,
            target,
            pick,
            left_route: false,
        });
        if target.is_none() {
            guide.planned = Arc::default();
            if self
                .decision
                .as_ref()
                .is_none_or(|decision| decision.state != RouteDecisionState::Fallback)
            {
                self.status(
                    RouteDecisionState::Fallback,
                    "按当前分路选择，保留已核实的地图",
                );
            }
        }
    }

    pub fn not_sent(&mut self, id: AttemptId) {
        if let Some(scan) = &mut self.scan {
            if scan.open_attempt == Some(id) {
                scan.open_attempt = None;
                scan.opens = scan.opens.saturating_sub(1);
            }
            if let Some(pan) = scan.pan.as_mut().filter(|pan| pan.attempt == Some(id)) {
                scan.swipes = scan.swipes.saturating_sub(1);
                pan.attempt = None;
                scan.ready = 0;
                scan.pan_retry = true;
            }
        }
        if let Some(guide) = &mut self.guide
            && guide
                .crossing
                .as_ref()
                .is_some_and(|attempt| attempt.attempt == id)
        {
            guide.crossing = None;
        }
    }

    fn release_unread_close(&mut self, reason: &str) {
        self.scan = None;
        self.status(
            RouteDecisionState::Fallback,
            &format!("{reason}；关闭按钮未核实，交由国服前台核验返回"),
        );
    }

    fn status(&mut self, state: RouteDecisionState, reason: &str) {
        self.decision = Some(RouteDecision {
            state,
            reason: reason.into(),
            pick: None,
            next: Vec::new(),
            season: Season::Unspecified,
        });
    }
}

fn connected_region(board: &MapView, start: SurveyPoint) -> bool {
    let mut forward = std::collections::BTreeSet::from([start]);
    let mut backward = board.boss_from.clone();
    for (from, to) in &board.links {
        if forward.contains(from) {
            forward.extend(to);
        }
    }
    for (from, to) in board.links.iter().rev() {
        if to.iter().any(|point| backward.contains(point)) {
            backward.insert(*from);
        }
    }
    !board.boss_from.is_empty()
        && (0..board.columns.len()).all(|col| {
            (1..=5).all(|row| {
                let point = (col, row);
                board.tile(point).is_none() || forward.contains(&point) && backward.contains(&point)
            })
        })
}

fn map_tap(point: [u16; 2], destination: PageId) -> RuleDecision {
    RuleDecision::Offer(
        ActionSpec::input(ActionTag::Navigate, point, Completion::Page(destination))
            .expect("fixed map control point"),
    )
}

fn map_back() -> RuleDecision {
    RuleDecision::Offer(
        ActionSpec::with_input(
            ActionTag::RecoveryBack,
            InputCommand::Back,
            Completion::Page(PageId::Route),
        )
        .expect("verified foreground back from the expanded route map"),
    )
}

fn matches_position(
    board: &MapView,
    point: SurveyPoint,
    live: &MapEvidence,
    origin: NodePosition,
    partial: bool,
) -> bool {
    point.1 == origin.row()
        && board.links.get(&point).is_some_and(|expected| {
            (!partial || !expected.is_empty())
                && (1..=5).all(|row| {
                    let next =
                        NodePosition::new(row, origin.column() + 1).expect("compact map rows");
                    let target = (point.0 + 1, row);
                    let linked = expected.contains(&target);
                    (if partial && !linked {
                        live.graph.link(origin, next).is_some()
                    } else {
                        live.graph.link(origin, next) == Some(linked)
                    }) && (!linked
                        || board
                            .tile(target)
                            .zip(live.graph.tile(next))
                            .is_some_and(|(a, b)| a.kind.base_kind() == b.kind.base_kind()))
                })
        })
}

fn live_pick(live: &MapEvidence, origin: NodePosition, row: u8) -> Option<RoutePick> {
    let upper = live.upper?;
    let ordinal = (1..=row)
        .filter(|&row| {
            NodePosition::new(row, origin.column() + 1)
                .is_some_and(|next| live.graph.link(origin, next) == Some(true))
        })
        .count()
        + usize::from(!upper);
    match ordinal {
        1 => Some(RoutePick::Upper),
        2 => Some(RoutePick::Middle),
        3 => Some(RoutePick::Lower),
        _ => None,
    }
}

fn node_name(kind: RouteNode) -> &'static str {
    match kind {
        RouteNode::Empty => "航点",
        RouteNode::Battle => "战斗",
        RouteNode::Elite => "精英战斗",
        RouteNode::Event => "未知区",
        RouteNode::Safety => "安全区",
        RouteNode::Shop => "商店",
        RouteNode::BattleReward => "奖励战斗",
        RouteNode::EliteReward => "精英奖励战斗",
        RouteNode::EventReward => "奖励事件",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FrameSnapshot, route_map::MapTile};

    fn guide_at_start() -> SurveyRuntime {
        let start = (0, 2);
        let tile = |kind| {
            Some(MapTile {
                kind,
                reward: Default::default(),
            })
        };
        let board = MapView {
            start: Some(start),
            columns: vec![
                [None, tile(RouteNode::Empty), None, None, None],
                [
                    tile(RouteNode::Battle),
                    None,
                    None,
                    None,
                    tile(RouteNode::Battle),
                ],
                [
                    None,
                    tile(RouteNode::Event),
                    None,
                    tile(RouteNode::Safety),
                    None,
                ],
                [None, None, tile(RouteNode::Shop), None, None],
            ],
            links: [
                (start, [(1, 1), (1, 5)].into()),
                ((1, 1), [(2, 2)].into()),
                ((1, 5), [(2, 4)].into()),
                ((2, 2), [(3, 3)].into()),
                ((2, 4), [(3, 3)].into()),
            ]
            .into(),
            boss_from: [(3, 3)].into(),
        };
        SurveyRuntime {
            attempted: true,
            guide: Some(Guide {
                board: Arc::new(board),
                current: start,
                partial: false,
                candidates: None,
                crossing: None,
                planned: Arc::default(),
            }),
            ..Default::default()
        }
    }

    fn compact_at(visit: u64, row: u8, exits: &[(u8, RouteNode)]) -> (RuleContext, MapEvidence) {
        let column = if visit == 1 { 1 } else { 2 };
        let origin = NodePosition::new(row, column).unwrap();
        let mut evidence = MapEvidence::default();
        evidence.upper = Some(true);
        evidence.set_origin(origin, Some(true));
        for row in 1..=5 {
            let to = NodePosition::new(row, column + 1).unwrap();
            let tile = exits
                .iter()
                .find(|&&(exit, _)| exit == row)
                .map(|&(_, kind)| MapTile {
                    kind,
                    reward: Default::default(),
                });
            evidence.graph.set_link(origin, to, Some(tile.is_some()));
            evidence.graph.set_tile(to, tile);
        }
        (
            RuleContext {
                frame: FrameSnapshot::known(visit, PageId::Route),
                visit: PageVisit(visit),
                now_ms: visit * 1_000,
                has_suspended: false,
            },
            evidence,
        )
    }

    fn route_tap(visit: u64, pick: RoutePick) -> ActionIntent {
        ActionIntent {
            attempt: AttemptId(visit),
            action: ActionTag::RouteSelect,
            input: InputCommand::Tap(pick.point()),
            visit: PageVisit(visit),
            transaction: None,
        }
    }

    fn select_on_chart(
        runtime: &mut SurveyRuntime,
        screen: &(RuleContext, MapEvidence),
    ) -> Option<u8> {
        let mut signals = MapSignals::default();
        assert!(
            runtime
                .compact(
                    &screen.0,
                    &screen.1,
                    None,
                    RouteWeights([1.0; 8]),
                    &mut signals,
                    false
                )
                .is_none()
        );
        signals.planned_row
    }

    #[test]
    fn survey_keeps_a_proven_route_to_the_boss_when_one_other_branch_is_unread() {
        let start = compact_at(1, 2, &[(1, RouteNode::Battle), (5, RouteNode::Battle)]);
        let mut terminal = (*guide_at_start().guide.take().unwrap().board).clone();
        terminal.columns[1][2] = Some(MapTile {
            kind: RouteNode::Elite,
            reward: Default::default(),
        });
        for (reachable, exhausted) in [(true, true), (false, true), (true, false)] {
            let mut terminal = terminal.clone();
            if !reachable {
                terminal.links.remove(&(2, 2));
                terminal.links.remove(&(2, 4));
            }
            let mut prefix = terminal.clone();
            prefix.boss_from.clear();
            let mut runtime = SurveyRuntime::default();
            assert!(
                runtime
                    .compact(
                        &start.0,
                        &start.1,
                        Some(true),
                        RouteWeights([1.0; 8]),
                        &mut MapSignals::default(),
                        false
                    )
                    .is_some()
            );
            let scan = runtime.scan.as_mut().unwrap();
            scan.swipes = if exhausted { MAX_SWIPES } else { 2 };
            scan.board = Some(Arc::new(prefix));
            let expanded = |sequence, now_ms| RuleContext {
                frame: FrameSnapshot::known(sequence, PageId::ExpandedMap),
                now_ms,
                ..start.0
            };
            runtime.expanded(&expanded(2, 1_700), Some(&terminal), true);
            runtime.expanded(&expanded(3, 2_000), Some(&terminal), true);
            let return_at = if exhausted {
                2_250
            } else {
                SCAN_LIMIT_MS + 1_000
            };
            assert!(
                matches!(runtime.expanded(&expanded(4, return_at), None, false),
                Some(RuleDecision::Offer(spec)) if spec.input_command() == &InputCommand::Back)
            );
            assert_eq!(
                runtime
                    .chart()
                    .is_some_and(|chart| chart.partial && chart.board.boss_point().is_some()),
                reachable
            );

            let mut live = compact_at(
                1,
                2,
                &[
                    (1, RouteNode::Battle),
                    (3, RouteNode::Elite),
                    (5, RouteNode::Battle),
                ],
            );
            assert_eq!(select_on_chart(&mut runtime, &live), reachable.then_some(1));
            if reachable {
                assert!(
                    runtime
                        .decision(PageId::Route)
                        .unwrap()
                        .reason
                        .contains("仅在已核实")
                );
                let origin = live.1.origin().unwrap();
                live.1
                    .graph
                    .set_link(origin, NodePosition::new(1, 2).unwrap(), Some(false));
                assert_eq!(select_on_chart(&mut runtime, &live), None);
                runtime.dispatched(&route_tap(1, RoutePick::Middle));
                assert!(
                    runtime
                        .decision(PageId::Route)
                        .unwrap()
                        .reason
                        .contains("暂未对上")
                );
            }
        }
    }

    #[test]
    fn s3_node_order_prefers_more_shops_over_a_longer_sum_and_event_evidence() {
        use crate::{
            GoalActor, GoalConfig, GoalLedger, GoalSection,
            route_handlers::{RouteConfig, RouteObservation},
            route_map::{RouteOrderMode, route_weights},
            season_s3::{S3RouteStyle, S3Stage},
            seasons::{Season, SeasonConfig, SeasonEvidence, SeasonState},
        };
        use RouteNode::*;
        let (ctx, compact) = compact_at(1, 2, &[(1, Event), (5, Battle)]);
        for (style, record_events) in [S3RouteStyle::Fixed, S3RouteStyle::Stages]
            .into_iter()
            .flat_map(|style| [false, true].map(|record_events| (style, record_events)))
        {
            let mut runtime = guide_at_start();
            let start = (0, 2);
            let tile = |kind| {
                Some(MapTile {
                    kind,
                    reward: Default::default(),
                })
            };
            let board = MapView {
                start: Some(start),
                columns: std::iter::once([None, tile(Empty), None, None, None])
                    .chain((1..=14).map(|col| {
                        [
                            tile(match col {
                                1 => Event,
                                14 => Shop,
                                _ => Battle,
                            }),
                            None,
                            None,
                            None,
                            tile(match col {
                                1 => Battle,
                                13 | 14 => Shop,
                                _ => Safety,
                            }),
                        ]
                    }))
                    .collect(),
                links: std::iter::once((start, [(1, 1), (1, 5)].into()))
                    .chain((1..14).flat_map(|col| {
                        [1, 5].map(move |row| ((col, row), [(col + 1, row)].into()))
                    }))
                    .collect(),
                boss_from: [(14, 1), (14, 5)].into(),
            };
            runtime.guide.as_mut().unwrap().board = Arc::new(board);
            let mut cfg = SeasonConfig {
                season: Season::S3,
                farming: true,
                ..Default::default()
            };
            cfg.s3.route_style = style;
            cfg.s3.target_reward_priority = false;
            let mut routes = RouteConfig::default();
            routes.map.order_mode = RouteOrderMode::SeasonCustom;
            routes.map.capture_event_titles = record_events;
            if style == S3RouteStyle::Fixed {
                cfg.s3.route_order = vec![Shop, Battle];
                routes.map.season_order = vec![Event, Battle];
            } else {
                cfg.s3
                    .stage_routes
                    .insert(S3Stage::Finish, vec![Shop, Battle]);
            }
            let goals = GoalLedger::new(GoalConfig {
                actor: GoalActor::Middle,
                section: GoalSection::FullFlow,
                opening_chapter: false,
                linked_s3: true,
                targets: Vec::new(),
                quotas: Default::default(),
            });
            let mut observation = RouteObservation::default();
            SeasonState::default().configure_route(
                &ctx,
                &cfg,
                &SeasonEvidence::default(),
                &goals,
                &mut routes,
                &mut observation,
            );
            let weights = observation
                .map_signals
                .override_weights
                .unwrap_or_else(|| route_weights(&Default::default(), &routes.map, true));
            let old_score_only = runtime
                .guide
                .as_ref()
                .unwrap()
                .board
                .plan(start, weights, None, record_events)
                .unwrap();
            assert_eq!(
                old_score_only
                    .steps
                    .iter()
                    .filter(|step| step.tile.kind == Shop)
                    .count(),
                1,
                "{style:?}, {record_events}"
            );
            runtime.compact(
                &ctx,
                &compact,
                None,
                weights,
                &mut observation.map_signals,
                routes.map.capture_event_titles,
            );
            assert_eq!(observation.map_signals.planned_row, Some(5), "{style:?}");
            let decision = runtime.decision(PageId::Route).unwrap();
            assert_eq!(
                decision
                    .next
                    .iter()
                    .filter(|tile| tile.kind == Shop)
                    .count(),
                2
            );
            assert!(decision.reason.contains("2 处商店"));
            assert!(decision.reason.contains("其他已核实分支最多 1 处"));
        }
    }

    #[test]
    fn distant_s3_badge_changes_the_plan_until_the_mask_receipt_arrives() {
        use crate::{
            GoalActor, GoalConfig, GoalFact, GoalKind, GoalLedger, GoalReceipt, GoalSection,
            GoalTarget,
            route_handlers::{RouteConfig, RouteObservation},
            seasons::{Season, SeasonConfig, SeasonEvidence, SeasonState},
        };
        let mut runtime = guide_at_start();
        let guide = runtime.guide.as_mut().unwrap();
        let distant = Arc::make_mut(&mut guide.board).columns[2][3]
            .as_mut()
            .unwrap();
        distant.kind = RouteNode::Battle;
        distant.reward.mask_body = true;

        let (ctx, compact_map) =
            compact_at(1, 2, &[(1, RouteNode::Battle), (5, RouteNode::Battle)]);
        let mut goals = GoalLedger::new(GoalConfig {
            actor: GoalActor::Middle,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: true,
            targets: vec![GoalTarget::collection(
                GoalKind::Mask,
                "面具",
                vec!["目标面具".into()],
                1,
                false,
            )],
            quotas: Default::default(),
        });
        let mut cfg = SeasonConfig {
            season: Season::S3,
            farming: true,
            ..Default::default()
        };
        cfg.s3.route_style = crate::season_s3::S3RouteStyle::Fixed;
        cfg.s3.route_order = vec![RouteNode::Event, RouteNode::Battle, RouteNode::Shop];
        cfg.s3.target_reward_priority = true;
        let mut season = SeasonState::default();
        for (complete, expected_row) in [(false, 5), (true, 1)] {
            if complete {
                assert!(
                    goals
                        .receive(GoalReceipt {
                            id: "mask-confirmed".into(),
                            confirmed: true,
                            actor: Some(GoalActor::Middle),
                            fact: GoalFact::Mask("目标面具".into()),
                        })
                        .unwrap()
                );
            }
            let mut route = RouteObservation::default();
            season.configure_route(
                &ctx,
                &cfg,
                &SeasonEvidence::default(),
                &goals,
                &mut RouteConfig::default(),
                &mut route,
            );
            runtime.compact(
                &ctx,
                &compact_map,
                None,
                RouteWeights([1.0, 1.0, 5.0, 1.0, 1.0, 1.0, 1.0, 1.0]),
                &mut route.map_signals,
                false,
            );
            assert_eq!(route.map_signals.planned_row, Some(expected_row));
            assert_eq!(
                runtime
                    .decision(PageId::Route)
                    .unwrap()
                    .reason
                    .contains("仍缺面具"),
                !complete
            );
            assert!(
                runtime
                    .chart()
                    .unwrap()
                    .board
                    .tile((2, 4))
                    .unwrap()
                    .reward
                    .mask_body
            );
        }
    }

    #[test]
    fn s4_desire_goal_changes_the_plan_and_keeps_badges_after_compact_read() {
        use crate::{
            GoalActor, GoalConfig, GoalLedger, GoalSection,
            route_handlers::{RouteConfig, RouteObservation},
            season_s4::{DesireKind, DesireTarget, S4Config},
            seasons::{Season, SeasonConfig, SeasonEvidence, SeasonState},
        };
        let (ctx, compact_map) =
            compact_at(1, 2, &[(1, RouteNode::Battle), (5, RouteNode::Battle)]);
        let goals = GoalLedger::new(GoalConfig {
            actor: GoalActor::Middle,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            targets: Vec::new(),
            quotas: Default::default(),
        });
        for target in [(1, 5), (2, 4)] {
            let mut runtime = guide_at_start();
            let guide = runtime.guide.as_mut().unwrap();
            let board = Arc::make_mut(&mut guide.board);
            let tile = board.columns[target.0][usize::from(target.1 - 1)]
                .as_mut()
                .unwrap();
            tile.kind = RouteNode::Battle;
            tile.reward.desire = true;
            let mut season = SeasonState::default();
            for (target_enabled, expected_row) in [(true, 5), (false, 1)] {
                let cfg = SeasonConfig {
                    season: Season::S4,
                    farming: true,
                    s4: S4Config {
                        target: if target_enabled {
                            DesireTarget::Types(vec![DesireKind::Explore])
                        } else {
                            DesireTarget::None
                        },
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut route = RouteObservation::default();
                season.configure_route(
                    &ctx,
                    &cfg,
                    &SeasonEvidence::default(),
                    &goals,
                    &mut RouteConfig::default(),
                    &mut route,
                );
                runtime.compact(
                    &ctx,
                    &compact_map,
                    None,
                    RouteWeights([1.0, 1.0, 5.0, 1.0, 1.0, 1.0, 1.0, 1.0]),
                    &mut route.map_signals,
                    false,
                );
                assert_eq!(route.map_signals.planned_row, Some(expected_row));
                let decision = runtime.decision(PageId::Route).unwrap();
                assert_eq!(decision.reason.contains("按欲望目标加权"), target_enabled);
                assert!(
                    runtime
                        .chart()
                        .unwrap()
                        .board
                        .tile(target)
                        .unwrap()
                        .reward
                        .desire
                );
            }
        }
    }

    #[test]
    fn local_route_tap_not_sent_does_not_clear_the_verified_map() {
        let mut runtime = guide_at_start();
        let start = compact_at(1, 2, &[(1, RouteNode::Battle), (5, RouteNode::Battle)]);
        let mut unread = start.clone();
        unread.1.graph.set_link(
            NodePosition::new(2, 1).unwrap(),
            NodePosition::new(3, 2).unwrap(),
            None,
        );
        assert_eq!(select_on_chart(&mut runtime, &unread), None);
        let tap = route_tap(1, RoutePick::Middle);
        runtime.dispatched(&tap);
        runtime.not_sent(tap.attempt);
        assert_eq!(runtime.chart().unwrap().current, Some((0, 2)));
        assert_eq!(select_on_chart(&mut runtime, &start), Some(1));
    }

    #[test]
    fn chart_moves_on_confirmed_entry_before_the_next_compact_map() {
        let mut runtime = guide_at_start();
        let start = compact_at(1, 2, &[(1, RouteNode::Battle), (5, RouteNode::Battle)]);
        assert_eq!(select_on_chart(&mut runtime, &start), Some(1));
        runtime.dispatched(&route_tap(1, RoutePick::Upper));
        runtime.observe(PageId::Unknown);
        assert_eq!(runtime.chart().unwrap().current, Some((0, 2)));
        runtime.observe(PageId::Battle);
        let entered = runtime.chart().unwrap();
        assert_eq!(entered.current, Some((1, 1)));
        assert_eq!(entered.planned.first(), Some(&(2, 2)));
        runtime.observe(PageId::Settlement);
        assert_eq!(runtime.chart().as_ref(), Some(&entered));
        let next = compact_at(2, 1, &[(2, RouteNode::Event)]);
        assert_eq!(select_on_chart(&mut runtime, &next), Some(2));
        assert_eq!(runtime.chart().unwrap().current, Some((1, 1)));
    }

    #[test]
    fn chart_moves_to_boss_when_the_entry_battle_is_confirmed() {
        let mut runtime = guide_at_start();
        runtime.guide.as_mut().unwrap().current = (3, 3);
        runtime.dispatched(&route_tap(3, RoutePick::Middle));
        assert_eq!(runtime.chart().unwrap().current, Some((3, 3)));
        runtime.observe(PageId::Battle);
        assert_eq!(runtime.chart().unwrap().current, Some((4, 3)));
    }

    #[test]
    fn confirms_arrival_from_settlement_even_without_a_recognized_battle_frame() {
        let mut runtime = guide_at_start();
        let start = compact_at(1, 2, &[(1, RouteNode::Battle), (5, RouteNode::Battle)]);
        assert_eq!(select_on_chart(&mut runtime, &start), Some(1));
        runtime.dispatched(&route_tap(1, RoutePick::Upper));
        runtime.observe(PageId::Settlement);
        assert_eq!(runtime.chart().unwrap().current, Some((1, 1)));
        let next = compact_at(2, 1, &[(2, RouteNode::Event)]);
        assert_eq!(select_on_chart(&mut runtime, &next), Some(2));
        assert_eq!(runtime.chart().unwrap().current, Some((1, 1)));
    }

    #[test]
    fn a_local_choice_can_rejoin_the_verified_map_after_the_destination_is_read() {
        let mut runtime = guide_at_start();
        let mut unread = compact_at(1, 2, &[(1, RouteNode::Battle), (5, RouteNode::Battle)]);
        unread.1.upper = None;
        assert_eq!(select_on_chart(&mut runtime, &unread), None);
        runtime.dispatched(&route_tap(1, RoutePick::Middle));
        runtime.observe(PageId::Event);
        assert!(runtime.chart().unwrap().current.is_none());
        let arrival = compact_at(2, 5, &[(4, RouteNode::Safety)]);
        assert_eq!(select_on_chart(&mut runtime, &arrival), Some(4));
        assert_eq!(runtime.chart().unwrap().current, Some((1, 5)));
    }

    #[test]
    fn plan_matches_a_live_next_branch_only_when_all_connections_agree() {
        let mut board = MapView {
            start: Some((0, 2)),
            ..MapView::default()
        };
        let tile = MapTile {
            kind: RouteNode::Battle,
            reward: Default::default(),
        };
        board.columns = vec![
            [None, Some(tile), None, None, None],
            [Some(tile), None, None, None, Some(tile)],
        ];
        board.links.insert((0, 2), [(1, 1), (1, 5)].into());
        board.boss_from = [(1, 1), (1, 5)].into();
        let origin = NodePosition::new(2, 1).unwrap();
        let top = NodePosition::new(1, 2).unwrap();
        let bottom = NodePosition::new(5, 2).unwrap();
        let mut live = MapEvidence::default();
        live.upper = Some(true);
        live.set_origin(origin, Some(true));
        for row in 1..=5 {
            let to = NodePosition::new(row, 2).unwrap();
            live.graph.set_link(origin, to, Some(row == 1 || row == 5));
        }
        live.graph.set_tile(top, Some(tile));
        live.graph.set_tile(bottom, Some(tile));
        assert!(matches_position(&board, (0, 2), &live, origin, false));
        assert_eq!(live_pick(&live, origin, 5), Some(RoutePick::Middle));
        live.graph.set_link(origin, bottom, None);
        assert!(!matches_position(&board, (0, 2), &live, origin, false));
    }
}
