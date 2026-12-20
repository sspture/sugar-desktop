//! Route topology, scoring and stable route selection. No image or device dependencies.
use crate::{
    ActionSpec, ActionTag, BoardFingerprint, Completion, LogicalPoint, PageId, PageVisit,
    RuleContext, RuleDecision,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct NodePosition {
    row: u8,
    column: u8,
}

impl NodePosition {
    pub fn new(row: u8, column: u8) -> Option<Self> {
        ((1..=5).contains(&row) && (1..=6).contains(&column)).then_some(Self { row, column })
    }
    pub const fn row(self) -> u8 {
        self.row
    }
    pub const fn column(self) -> u8 {
        self.column
    }
    pub const fn phase(self) -> u8 {
        if self.column > 1 { 1 } else { 0 }
    }
    fn indexes(self) -> (usize, usize) {
        (usize::from(self.column - 1), usize::from(self.row - 1))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum RouteNode {
    Empty = 0,
    Battle,
    Elite,
    Event,
    Safety,
    Shop,
    BattleReward,
    EliteReward,
    EventReward,
}
impl RouteNode {
    pub const fn from_value(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::Empty,
            1 => Self::Battle,
            2 => Self::Elite,
            3 => Self::Event,
            4 => Self::Safety,
            5 => Self::Shop,
            6 => Self::BattleReward,
            7 => Self::EliteReward,
            8 => Self::EventReward,
            _ => return None,
        })
    }
    pub const fn is_event(self) -> bool {
        matches!(self, Self::Event | Self::EventReward)
    }

    pub const fn is_special(self) -> bool {
        matches!(
            self,
            Self::BattleReward | Self::EliteReward | Self::EventReward
        )
    }

    pub const fn base_kind(self) -> Self {
        match self {
            Self::BattleReward => Self::Battle,
            Self::EliteReward => Self::Elite,
            Self::EventReward => Self::Event,
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RouteReward {
    pub mask_body: bool,
    pub mask_engraving: bool,
    pub memory: bool,
    pub desire: bool,
    pub equipment: bool,
    pub engraving: bool,
    pub light_engraving: bool,
    pub dark_engraving: bool,
    pub mask_only: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MapTile {
    pub kind: RouteNode,
    pub reward: RouteReward,
}

impl MapTile {
    // The expanded map reads terrain and badges separately. Keep the raw kind
    // for stitching, but use the same player weights as the compact map.
    pub(crate) fn scoring_kind(self) -> RouteNode {
        if !self.reward.mask_body && !self.reward.desire {
            return self.kind;
        }
        match self.kind {
            RouteNode::Battle => RouteNode::BattleReward,
            RouteNode::Elite => RouteNode::EliteReward,
            RouteNode::Event => RouteNode::EventReward,
            other => other,
        }
    }

    pub fn season_reward_name(self, season: crate::seasons::Season) -> Option<&'static str> {
        use crate::seasons::Season::*;
        match season {
            S3 if self.reward.mask_body || self.reward.mask_only => Some("面具奖励"),
            S3 if self.reward.mask_engraving => Some("面具刻印奖励"),
            S4 if self.reward.desire || self.kind.is_special() => Some("欲望卡奖励"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct RouteGraph {
    tiles: [[Option<MapTile>; 5]; 6],
    edges: [[[Option<bool>; 5]; 5]; 5],
}

impl RouteGraph {
    pub fn set_tile(&mut self, point: NodePosition, tile: Option<MapTile>) {
        let (col, row) = point.indexes();
        self.tiles[col][row] = tile;
    }
    pub fn set_link(&mut self, from: NodePosition, to: NodePosition, link: Option<bool>) {
        if to.column == from.column + 1 {
            let (col, row) = from.indexes();
            self.edges[col][row][usize::from(to.row - 1)] = link;
        }
    }
    pub fn tile(&self, pos: NodePosition) -> Option<MapTile> {
        let (col, row) = pos.indexes();
        self.tiles[col][row]
    }
    pub fn link(&self, from: NodePosition, to: NodePosition) -> Option<bool> {
        if to.column != from.column + 1 {
            return None;
        }
        let (col, row) = from.indexes();
        self.edges[col][row][usize::from(to.row - 1)]
    }

    fn merge_reads(&mut self, new: &Self, reread: bool) {
        for (stored, current) in self
            .tiles
            .iter_mut()
            .flatten()
            .zip(new.tiles.iter().flatten())
        {
            // Badge evidence can change without a change in the map fingerprint.
            if current.is_some() {
                *stored = *current;
            }
        }
        for (stored, current) in self
            .edges
            .iter_mut()
            .flatten()
            .flatten()
            .zip(new.edges.iter().flatten().flatten())
        {
            if stored.is_none() || reread && *stored == Some(false) {
                *stored = *current;
            }
        }
    }
}

/// Only the next column is visible. A missing read never disproves a survey badge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompactBadge {
    Mask(bool),
    Desire(bool),
}

#[derive(Clone, Debug, Default)]
pub struct MapEvidence {
    origins: [[Option<bool>; 5]; 4],
    badges: [[Option<CompactBadge>; 5]; 6],
    pub graph: RouteGraph,
    pub upper: Option<bool>,
    pub fingerprint: Option<BoardFingerprint>,
    pub generation: u64,
}

impl MapEvidence {
    pub fn set_badge(&mut self, point: NodePosition, badge: Option<CompactBadge>) {
        let (col, row) = point.indexes();
        self.badges[col][row] = badge;
        if let Some(tile) = self.graph.tiles[col][row].as_mut() {
            match badge {
                Some(CompactBadge::Desire(found)) => tile.reward.desire = found,
                Some(CompactBadge::Mask(found)) => tile.reward.mask_body = found,
                None => {}
            }
        }
    }

    pub fn badge(&self, point: NodePosition) -> Option<CompactBadge> {
        let (col, row) = point.indexes();
        self.badges[col][row]
    }

    pub fn set_origin(&mut self, point: NodePosition, signal: Option<bool>) {
        let (col, row) = point.indexes();
        if let Some(col) = self.origins.get_mut(col) {
            col[row] = signal;
        }
    }

    pub fn origin(&self) -> Option<NodePosition> {
        (1..=4)
            .flat_map(|column| (1..=5).map(move |row| NodePosition { row, column }))
            .find(|position| {
                let (col, row) = position.indexes();
                self.origins[col][row] == Some(true)
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteWeights(pub [f64; 8]);

impl RouteWeights {
    pub(crate) fn score(self, kind: RouteNode) -> f64 {
        let i = kind as usize;
        if i == 0 { 0.0 } else { self.0[i - 1] }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RewardWeights {
    pub mask_body: f64,
    pub mask_engraving: f64,
    pub memory: f64,
    pub desire: f64,
    pub s3: Option<S3RewardPriority>,
    pub custom_scale: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct S3RewardPriority {
    pub mask_needed: bool,
    pub mark_needed: bool,
    pub mask_first: bool,
    pub gear_needed: bool,
    pub light_needed: bool,
    pub dark_needed: bool,
}

impl S3RewardPriority {
    pub fn bonus(self, reward: RouteReward, base: f64) -> f64 {
        self.points(reward, base, false)
    }

    fn points(self, reward: RouteReward, base: f64, custom: bool) -> f64 {
        if base == 8_f64.powi(11) {
            return 0.0;
        }
        let mask =
            reward.mask_body && self.mask_needed || reward.mask_engraving && self.mark_needed;
        let tiebreak = base / 8_f64.powi(10) + f64::from(mask);
        let priority = |rank, points| {
            if custom {
                points
            } else {
                8_f64.powi(rank) - base + tiebreak
            }
        };
        if mask && self.mask_first {
            return priority(9, 100.0);
        }
        if self.gear_needed {
            if reward.light_engraving && self.light_needed
                || reward.dark_engraving && self.dark_needed
            {
                return if self.mask_first {
                    priority(8, 80.0)
                } else {
                    priority(10, 100.0)
                };
            }
            if reward.equipment || reward.engraving {
                return priority(8, 80.0);
            }
            if reward.mask_only && !custom {
                return 8_f64.powi(if mask { 5 } else { 3 }) - base;
            }
        }
        f64::from(mask) * if custom { 40.0 } else { 1.0 }
    }
}

impl RewardWeights {
    fn points(self, reward: RouteReward, base: f64) -> f64 {
        let generic = [
            (self.mask_body, reward.mask_body),
            (self.mask_engraving, reward.mask_engraving),
            (self.memory, reward.memory),
            (self.desire, reward.desire),
        ]
        .into_iter()
        .filter_map(|(value, enabled)| {
            enabled.then_some(if self.custom_scale {
                value.min(100.0)
            } else {
                value
            })
        })
        .sum::<f64>();
        generic
            + self
                .s3
                .map_or(0.0, |policy| policy.points(reward, base, self.custom_scale))
    }
}

pub(crate) fn route_tile_score(
    tile: MapTile,
    weights: RouteWeights,
    bonus: Option<RewardWeights>,
) -> f64 {
    let base = weights.score(tile.scoring_kind());
    match bonus {
        Some(bonus) if bonus.custom_scale => base + bonus.points(tile.reward, base),
        Some(bonus) => (base + bonus.points(tile.reward, base)).max(0.001),
        None => base,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoutePath {
    pub total: f64,
    /// 1-based among the visible links, not the row number.
    pub ordinal: u8,
    pub next: Option<NodePosition>,
}

pub fn best_route(
    graph: &RouteGraph,
    origin: NodePosition,
    last_column: u8,
    weights: RouteWeights,
    bonus: Option<RewardWeights>,
    prefer_event: bool,
) -> Option<RoutePath> {
    let mut solver = Solver {
        graph,
        origin,
        last_column,
        weights,
        bonus,
        prefer_event,
        cache: BTreeMap::new(),
    };
    solver.solve(origin)
}

struct Solver<'a> {
    graph: &'a RouteGraph,
    origin: NodePosition,
    last_column: u8,
    weights: RouteWeights,
    bonus: Option<RewardWeights>,
    prefer_event: bool,
    cache: BTreeMap<NodePosition, RoutePath>,
}
impl Solver<'_> {
    fn solve(&mut self, position: NodePosition) -> Option<RoutePath> {
        if !(self.origin.column..=6).contains(&self.last_column)
            || position.column > self.last_column
        {
            return None;
        }
        if let Some(path) = self.cache.get(&position) {
            return Some(*path);
        }
        let own = if position == self.origin {
            0.0
        } else {
            route_tile_score(self.graph.tile(position)?, self.weights, self.bonus)
        };
        let mut path = RoutePath {
            total: own,
            ordinal: 1,
            next: None,
        };
        if position.column < self.last_column {
            let mut best = (false, 0.0);
            let mut ordinal = 0;
            let mut first = None;
            for row in 1..=5 {
                let to = NodePosition {
                    row,
                    column: position.column + 1,
                };
                if !self.graph.link(position, to)? {
                    continue;
                }
                ordinal += 1;
                if first.is_none() {
                    first = Some(to);
                }
                let value = self.solve(to)?.total;
                let event = self.prefer_event
                    && position == self.origin
                    && self.graph.tile(to)?.kind.is_event();
                let score = (event, value);
                if score > best {
                    best = score;
                    path.ordinal = ordinal;
                    path.next = Some(to);
                }
            }
            path.next = path.next.or(first);
            path.next?;
            path.total += best.1;
        }
        self.cache.insert(position, path);
        Some(path)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Demand {
    pub wanted: bool,
    pub required: bool,
}

impl Demand {
    fn bonus(self, strict: f64, optional: f64) -> f64 {
        if !self.wanted {
            0.0
        } else if self.required {
            strict
        } else {
            optional
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GearRouteDemand {
    pub battle: Demand,
    pub elite: Demand,
    pub event: Demand,
    pub shop: Demand,
    pub needs_slot: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RouteNeeds {
    pub card_elite: Demand,
    pub card_event: Demand,
    pub card_train: Demand,
    pub card_shop: Demand,
    pub gear: [GearRouteDemand; 3],
    pub engraving: Demand,
    pub mask: Demand,
    pub mask_engraving: Demand,
    pub memory: Demand,
    pub removal_remaining: u8,
    pub copying_remaining: u8,
    pub no_preset_removal: bool,
    pub declaration_opportunity: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RouteOrderMode {
    #[default]
    GeneralOrSeasonal,
    General,
    SeasonCustom,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum FloorProgress {
    First,
    BeforeFirstBoss,
    Second,
    Third,
    BeforeFinalBoss,
    Finished,
}

impl FloorProgress {
    pub const fn tenths(self) -> u8 {
        match self {
            Self::First => 10,
            Self::BeforeFirstBoss => 19,
            Self::Second => 20,
            Self::Third => 30,
            Self::BeforeFinalBoss => 39,
            Self::Finished => 40,
        }
    }
    pub const fn boss_approach(self) -> Self {
        match self {
            Self::First => Self::BeforeFirstBoss,
            Self::Second | Self::Third => Self::BeforeFinalBoss,
            other => other,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MapConfig {
    pub farming: bool,
    pub full_flow: bool,
    pub finish_at: Option<FloorProgress>,
    pub route_order: Vec<RouteNode>,
    pub season_order: Vec<RouteNode>,
    pub general_weights: Option<[u8; 8]>,
    pub season_weights: [Option<[u8; 8]>; 5],
    pub route_element: Option<u8>,
    pub order_mode: RouteOrderMode,
    pub use_saved_order: bool,
    pub collection: bool,
    pub capture_event_titles: bool,
    pub debug: bool,
}

impl Default for MapConfig {
    fn default() -> Self {
        Self {
            farming: true,
            full_flow: false,
            finish_at: None,
            route_order: Vec::new(),
            season_order: Vec::new(),
            general_weights: None,
            season_weights: [None; 5],
            route_element: None,
            order_mode: RouteOrderMode::default(),
            use_saved_order: true,
            collection: false,
            capture_event_titles: false,
            debug: false,
        }
    }
}

impl MapConfig {
    pub(crate) fn custom_weights(&self) -> Option<(RouteWeightSource, [u8; 8])> {
        if self.collection || !self.use_saved_order {
            return None;
        }
        if self.order_mode != RouteOrderMode::General {
            if let Some(season @ 1..=5) = self.route_element
                && let Some(weights) = self.season_weights[usize::from(season - 1)]
            {
                return Some((RouteWeightSource::Season(season), weights));
            }
            if !self.season_order.is_empty() {
                return None;
            }
        }
        self.general_weights
            .map(|weights| (RouteWeightSource::General, weights))
    }

    pub(crate) fn saved_order(&self) -> &[RouteNode] {
        if !self.use_saved_order {
            return &[];
        }
        if self.collection {
            return &self.route_order;
        }
        match self.order_mode {
            RouteOrderMode::General => &self.route_order,
            RouteOrderMode::SeasonCustom => &self.season_order,
            RouteOrderMode::GeneralOrSeasonal if !self.season_order.is_empty() => {
                &self.season_order
            }
            RouteOrderMode::GeneralOrSeasonal => &self.route_order,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteWeightSource {
    General,
    Season(u8),
    Stage(crate::season_s3::S3Stage),
}

impl std::fmt::Display for RouteWeightSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::General => f.write_str("常规"),
            Self::Season(season) => write!(f, "S{season}"),
            Self::Stage(stage) => write!(f, "S3 · {}", stage.name()),
        }
    }
}

pub fn route_weights(needs: &RouteNeeds, cfg: &MapConfig, opening: bool) -> RouteWeights {
    let mut values = [1.01, 0.0, 1.02, 1.03, 1.04, 1.01, 0.0, 1.02];
    let mut add = |indices: &[usize], value: f64| {
        for &i in indices {
            values[i] += value;
        }
    };
    let union = |field: fn(&GearRouteDemand) -> Demand, exclude_slot: bool| {
        needs
            .gear
            .iter()
            .filter(|p| !exclude_slot || !p.needs_slot)
            .map(field)
            .fold(Demand::default(), |a, b| Demand {
                wanted: a.wanted || b.wanted,
                required: a.required || b.wanted && b.required,
            })
    };
    if opening {
        add(&[1, 6], needs.card_elite.bonus(1800.0, 900.0));
    }
    add(&[2, 7], needs.card_event.bonus(800.0, 400.0));
    add(&[3, 4], needs.card_train.bonus(800.0, 400.0));
    add(&[4], needs.card_shop.bonus(1800.0, 900.0));
    let combat = union(|p| p.battle, true).bonus(200.0, 100.0);
    add(&[0, 5], combat);
    if opening {
        add(&[1, 6], combat);
        add(&[1, 6], union(|p| p.elite, false).bonus(1800.0, 900.0));
    }
    let event_gear = union(|p| p.event, true);
    add(&[2, 7], event_gear.bonus(800.0, 400.0));
    if needs.declaration_opportunity && !event_gear.wanted {
        add(&[2, 7], 60.0);
    }
    let shop = union(|p| p.shop, false);
    let shop = Demand {
        wanted: shop.wanted || needs.card_shop.wanted,
        required: shop.required,
    };
    add(&[4], shop.bonus(800.0, 400.0));
    if opening {
        add(&[1, 6], shop.bonus(100.0, 50.0));
    }
    add(&[4], needs.engraving.bonus(800.0, 400.0));
    if opening {
        add(&[1, 6], needs.engraving.bonus(20.0, 10.0));
    }
    let masks = Demand {
        wanted: needs.mask.wanted || needs.mask_engraving.wanted,
        required: needs.mask.wanted && needs.mask.required
            || needs.mask_engraving.wanted && needs.mask_engraving.required,
    };
    add(&[5], masks.bonus(200.0, 100.0));
    if opening {
        add(&[6], masks.bonus(200.0, 100.0));
    }
    add(&[0, 5], needs.memory.bonus(40.0, 20.0));
    if opening {
        add(&[1, 6], needs.memory.bonus(200.0, 100.0));
    }
    if !cfg.use_saved_order {
        return RouteWeights(values);
    }
    if !cfg.collection
        && !cfg.capture_event_titles
        && (needs.copying_remaining > 0 || needs.removal_remaining > 0 && !needs.no_preset_removal)
    {
        add(&[2, 7], 10.0);
    }
    let order = cfg.saved_order();
    if !order.is_empty() {
        let scale = values.into_iter().fold(1.0_f64, f64::max);
        for value in &mut values {
            *value = *value / scale * 0.01;
        }
        for (rank, kind) in order.iter().take(8).enumerate() {
            if *kind != RouteNode::Empty {
                values[*kind as usize - 1] += 8_f64.powi((order.len().min(8) - rank) as i32);
            }
        }
    }
    RouteWeights(values)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MapSignals {
    pub must_leave: bool,
    pub expect_opening_card: bool,
    pub blocked_transaction: bool,
    pub required_goal_unavailable: bool,
    pub abort_first_floor: bool,
    pub first_floor_engraving_gate: bool,
    pub planned_row: Option<u8>,
    /// Explicit node order for the active S3 strategy. Empty slots are ignored.
    pub node_order: Option<[RouteNode; 8]>,
    pub override_weights: Option<RouteWeights>,
    pub reward_weights: Option<RewardWeights>,
    /// Display only. A missing bonus alone does not imply a completed goal.
    pub fulfilled_reward_note: Option<&'static str>,
    pub custom_weight_source: Option<RouteWeightSource>,
}

impl MapSignals {
    pub(crate) fn set_custom_weights(&mut self, source: RouteWeightSource, values: [u8; 8]) {
        self.custom_weight_source = Some(source);
        self.override_weights = Some(RouteWeights(values.map(f64::from)));
    }

    pub(crate) fn apply_custom_weights(&mut self, cfg: &MapConfig) {
        if self.override_weights.is_none()
            && let Some((source, values)) = cfg.custom_weights()
        {
            self.set_custom_weights(source, values);
        }
        if self.custom_weight_source.is_some() {
            self.node_order = None;
            if let Some(reward) = &mut self.reward_weights {
                reward.custom_scale = true;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SafetyArrival {
    pub kind: RouteNode,
    pub source_visit: PageVisit,
    pub source_sequence: u64,
    pub arrival: Option<PageVisit>,
    pub before_boss: bool,
    pub first_boss: bool,
    pub first_floor_end: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoutePick {
    Upper,
    Middle,
    Lower,
}

impl RoutePick {
    pub const fn point(self) -> LogicalPoint {
        match self {
            Self::Upper => LogicalPoint::new(844, 169),
            Self::Middle => LogicalPoint::new(1026, 381),
            Self::Lower => LogicalPoint::new(844, 594),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Plan {
    origin: NodePosition,
    upper: bool,
    pick: RoutePick,
    selected: Option<NodePosition>,
    weights: RouteWeights,
    generation: u64,
    links: [Option<bool>; 5],
    tiles: [Option<MapTile>; 5],
}
#[derive(Clone, Debug, Default)]
pub struct RouteMap {
    pub progress: Option<FloorProgress>,
    pub(crate) boss_entry: bool,
    pub opening: bool,
    pub next_safety: Option<SafetyArrival>,
    entered: Option<(PageVisit, u64)>,
    scan: Option<(PageVisit, BoardFingerprint, u64, RouteGraph)>,
    unread_since: Option<u64>,
    last_unread_sequence: Option<u64>,
    stable: Option<(Plan, u64, u64)>,
    stable_window: Option<u64>,
}

impl RouteMap {
    pub fn enter(&mut self, visit: PageVisit, now_ms: u64) {
        if self.entered.is_none_or(|(old, _)| old != visit) {
            self.entered = Some((visit, now_ms));
            self.boss_entry = false;
            self.clear_scan();
        }
    }

    pub fn clear_scan(&mut self) {
        self.scan = None;
        self.unread_since = None;
        self.last_unread_sequence = None;
        self.stable = None;
        self.stable_window = None;
    }

    fn fallback(&self, signals: MapSignals) -> RuleDecision {
        if signals.blocked_transaction {
            RuleDecision::Idle
        } else {
            Self::tap(RoutePick::Middle)
        }
    }

    fn tap(pick: RoutePick) -> RuleDecision {
        RuleDecision::Offer(
            ActionSpec::input(ActionTag::RouteSelect, pick.point(), Completion::Advanced)
                .expect("valid route point"),
        )
    }

    fn leave(&mut self, progress: Option<FloorProgress>, opening: bool) -> RuleDecision {
        self.progress = progress;
        self.opening = opening;
        self.clear_scan();
        RuleDecision::Offer(
            ActionSpec::input(
                ActionTag::EscapeMenu,
                [1220, 41],
                Completion::Page(PageId::Escape),
            )
            .expect("valid escape point"),
        )
    }

    fn unread(&mut self, ctx: &RuleContext, signals: MapSignals) -> RuleDecision {
        self.stable = None;
        let start = *self.unread_since.get_or_insert(ctx.now_ms);
        self.last_unread_sequence = Some(ctx.frame.sequence);
        if ctx.now_ms.saturating_sub(start) >= 2500 {
            self.fallback(signals)
        } else {
            RuleDecision::Idle
        }
    }

    pub fn select(
        &mut self,
        ctx: &RuleContext,
        cfg: &MapConfig,
        needs: &RouteNeeds,
        evidence: &MapEvidence,
        signals: MapSignals,
    ) -> RuleDecision {
        if ctx.frame.page != PageId::Route || !ctx.frame.is_complete() {
            return RuleDecision::Idle;
        }
        self.enter(ctx.visit, ctx.now_ms);
        let ready = self
            .entered
            .is_some_and(|(_, start)| ctx.now_ms.saturating_sub(start) >= 1250);
        if !cfg.farming {
            self.clear_scan();
            return if ready {
                Self::tap(RoutePick::Middle)
            } else {
                RuleDecision::Idle
            };
        }
        if signals.must_leave || signals.expect_opening_card {
            if signals.blocked_transaction || !ready {
                return RuleDecision::Idle;
            }
            return self.leave(self.progress, self.opening);
        }
        let Some(origin) = evidence.origin() else {
            if evidence.origins.iter().flatten().any(Option::is_none) {
                return self.unread(ctx, signals);
            }
            self.unread_since = None;
            self.last_unread_sequence = None;
            return if self
                .entered
                .is_some_and(|(_, start)| ctx.now_ms.saturating_sub(start) > 2500)
            {
                self.fallback(signals)
            } else {
                RuleDecision::Idle
            };
        };
        let boss = origin.column == 4;
        let progress = if boss {
            self.progress.map(FloorProgress::boss_approach)
        } else {
            self.progress
        };
        let opening = self.opening || boss;
        if signals.blocked_transaction {
            return RuleDecision::Idle;
        }
        if boss
            && (signals.abort_first_floor
                || !cfg.full_flow
                    && (progress.is_none()
                        || progress
                            .zip(cfg.finish_at)
                            .is_some_and(|(now, finish)| now >= finish)
                        || signals.required_goal_unavailable))
        {
            return if ready {
                self.leave(progress, opening)
            } else {
                RuleDecision::Idle
            };
        }
        if self.last_unread_sequence == Some(ctx.frame.sequence) {
            return RuleDecision::Idle;
        }
        let reread = self.last_unread_sequence.is_some();
        if let Some(fingerprint) = evidence.fingerprint {
            if let Some((visit, old, generation, graph)) = &mut self.scan
                && (*visit, *old, *generation) == (ctx.visit, fingerprint, evidence.generation)
            {
                graph.merge_reads(&evidence.graph, reread);
            } else {
                self.scan = Some((
                    ctx.visit,
                    fingerprint,
                    evidence.generation,
                    evidence.graph.clone(),
                ));
            }
        } else {
            self.scan = None;
            self.stable = None;
        }
        let graph = self
            .scan
            .as_ref()
            .map_or(&evidence.graph, |(_, _, _, graph)| graph);
        let weights = signals
            .override_weights
            .unwrap_or_else(|| route_weights(needs, cfg, opening));
        let Some(path) = best_route(
            graph,
            origin,
            origin.column + 1,
            weights,
            signals.reward_weights,
            cfg.capture_event_titles
                && signals.node_order.is_none()
                && signals.custom_weight_source.is_none(),
        ) else {
            return self.unread(ctx, signals);
        };
        let Some(upper) = evidence.upper else {
            return self.unread(ctx, signals);
        };
        let to = |row| NodePosition {
            row,
            column: origin.column + 1,
        };
        let linked: [Option<bool>; 5] = [1, 2, 3, 4, 5].map(|row| graph.link(origin, to(row)));
        let tiles = [1, 2, 3, 4, 5].map(|row| graph.tile(to(row)));
        let forced = signals
            .planned_row
            .filter(|&row| (1..=5).contains(&row) && graph.link(origin, to(row)) == Some(true));
        let (selected, ordinal) = if let Some(row) = forced {
            (
                Some(to(row)),
                linked[..usize::from(row)]
                    .iter()
                    .filter(|it| **it == Some(true))
                    .count() as u8,
            )
        } else {
            (path.next, path.ordinal)
        };
        let pick = match ordinal + u8::from(!upper) {
            1 => RoutePick::Upper,
            3 => RoutePick::Lower,
            _ => RoutePick::Middle,
        };
        let plan = Plan {
            origin,
            upper,
            pick,
            selected,
            weights,
            generation: evidence.generation,
            links: linked,
            tiles,
        };
        let selected_kind = selected
            .and_then(|pos| graph.tile(pos))
            .map(|tile| tile.kind);
        self.unread_since = None;
        self.last_unread_sequence = None;
        if evidence.fingerprint.is_some() {
            let start = *self.stable_window.get_or_insert(ctx.now_ms);
            if ctx.now_ms.saturating_sub(start) < 2000 {
                // The pixel hash still keys rereads. Only fresh, matching route structure
                // counts toward early dispatch, even when the background is animated.
                let fresh = (1..=5).all(|row| {
                    let next = to(row);
                    let index = usize::from(row - 1);
                    let link = linked[index];
                    evidence.graph.link(origin, next) == link
                        && (link != Some(true) || evidence.graph.tile(next) == tiles[index])
                });
                if !fresh {
                    self.stable = None;
                    return RuleDecision::Idle;
                }
                match self.stable {
                    Some((_, _, seq)) if seq == ctx.frame.sequence => return RuleDecision::Idle,
                    Some((stable, at, seq))
                        if stable == plan && seq.checked_add(1) == Some(ctx.frame.sequence) =>
                    {
                        if ctx.now_ms.saturating_sub(at) < 500 {
                            self.stable = Some((plan, at, ctx.frame.sequence));
                            return RuleDecision::Idle;
                        }
                    }
                    _ => {
                        self.stable = Some((plan, ctx.now_ms, ctx.frame.sequence));
                        return RuleDecision::Idle;
                    }
                }
            }
        } else if !ready {
            self.stable_window = None;
            return RuleDecision::Idle;
        }
        self.progress = progress;
        self.opening = opening;
        self.boss_entry = boss;
        self.next_safety = selected_kind
            .filter(|kind| matches!(kind, RouteNode::Safety | RouteNode::Shop))
            .map(|kind| {
                let before_boss = kind == RouteNode::Shop && origin.column == 3;
                let first_boss = before_boss
                    && matches!(
                        progress,
                        Some(FloorProgress::First | FloorProgress::BeforeFirstBoss)
                    );
                SafetyArrival {
                    kind,
                    source_visit: ctx.visit,
                    source_sequence: ctx.frame.sequence,
                    arrival: None,
                    before_boss,
                    first_boss,
                    first_floor_end: first_boss && signals.first_floor_engraving_gate,
                }
            });
        Self::tap(pick)
    }
}

pub fn choose_tunnel(ctx: &RuleContext) -> RuleDecision {
    let frame = ctx.frame;
    if frame.page != PageId::TunnelMap
        || !frame.is_complete()
        || !matches!(frame.subtype, Some(1..=3))
    {
        return RuleDecision::Idle;
    }
    RuleDecision::Offer(
        ActionSpec::input(
            ActionTag::TunnelNode,
            [1024, 377],
            if frame.subtype == Some(2) {
                Completion::Page(PageId::Battle)
            } else {
                Completion::OneOf(&[PageId::Story, PageId::Battle, PageId::Event])
            },
        )
        .expect("valid tunnel point"),
    )
}

#[cfg(test)]
mod route_stability_tests {
    use super::*;
    use crate::FrameSnapshot;

    #[test]
    fn special_rewards_follow_the_effective_season_and_verified_s3_badges() {
        use crate::seasons::Season::*;
        let mut tile = MapTile {
            kind: RouteNode::BattleReward,
            reward: RouteReward::default(),
        };
        assert_eq!(tile.season_reward_name(Unspecified), None);
        assert_eq!(tile.season_reward_name(S1), None);
        assert_eq!(tile.season_reward_name(S3), None);
        assert_eq!(tile.season_reward_name(S4), Some("欲望卡奖励"));
        assert_eq!(tile.season_reward_name(S5), None);
        tile.kind = RouteNode::Battle;
        assert_eq!(tile.season_reward_name(S4), None);
        assert_eq!(tile.season_reward_name(S5), None);
        tile.reward.mask_engraving = true;
        assert_eq!(tile.season_reward_name(S3), Some("面具刻印奖励"));
        tile.reward.mask_body = true;
        assert_eq!(tile.season_reward_name(S3), Some("面具奖励"));
        assert_eq!(tile.season_reward_name(S5), None);
    }

    fn frame(sequence: u64, now_ms: u64) -> RuleContext {
        RuleContext {
            frame: FrameSnapshot::known(sequence, PageId::Route),
            visit: PageVisit(1),
            now_ms,
            has_suspended: false,
        }
    }

    fn readable(origin: NodePosition, fingerprint: u64) -> MapEvidence {
        let mut evidence = MapEvidence {
            upper: Some(true),
            fingerprint: Some(BoardFingerprint(fingerprint)),
            ..Default::default()
        };
        evidence.set_origin(origin, Some(true));
        for row in 1..=5 {
            let next = NodePosition::new(row, origin.column() + 1).unwrap();
            let linked = matches!(row, 2 | 4);
            evidence.graph.set_link(origin, next, Some(linked));
            if linked {
                evidence.graph.set_tile(
                    next,
                    Some(MapTile {
                        kind: RouteNode::Battle,
                        reward: RouteReward::default(),
                    }),
                );
            }
        }
        evidence
    }

    fn select(map: &mut RouteMap, ctx: RuleContext, evidence: &MapEvidence) -> RuleDecision {
        map.select(
            &ctx,
            &MapConfig {
                farming: true,
                full_flow: true,
                ..Default::default()
            },
            &RouteNeeds::default(),
            evidence,
            MapSignals {
                override_weights: Some(RouteWeights([1.0; 8])),
                ..Default::default()
            },
        )
    }

    fn assert_pick(decision: RuleDecision, pick: RoutePick) {
        assert!(matches!(decision, RuleDecision::Offer(action)
            if *action.input_command() == crate::InputCommand::Tap(pick.point())));
    }

    #[test]
    fn f06_local_fallback_uses_confirmed_desire_until_the_goal_is_met() {
        let mut evidence = readable(NodePosition::new(3, 2).unwrap(), 1);
        let target = NodePosition::new(4, 3).unwrap();
        evidence.set_badge(target, Some(CompactBadge::Desire(true)));
        for (bonus, pick) in [(100., RoutePick::Middle), (0., RoutePick::Upper)] {
            let mut map = RouteMap::default();
            let mut decide = |ctx| {
                map.select(
                    &ctx,
                    &MapConfig {
                        farming: true,
                        full_flow: true,
                        ..Default::default()
                    },
                    &RouteNeeds::default(),
                    &evidence,
                    MapSignals {
                        override_weights: Some(RouteWeights([1.; 8])),
                        reward_weights: Some(RewardWeights {
                            desire: bonus,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )
            };
            assert_eq!(decide(frame(1, 0)), RuleDecision::Idle);
            assert_pick(decide(frame(2, 500)), pick);
        }
    }

    #[test]
    fn stable_route_can_be_selected_even_when_pixels_change() {
        let mut map = RouteMap::default();
        let origin = NodePosition::new(3, 2).unwrap();
        assert!(matches!(
            select(&mut map, frame(1, 0), &readable(origin, 1)),
            RuleDecision::Idle
        ));
        assert_pick(
            select(&mut map, frame(2, 500), &readable(origin, 2)),
            RoutePick::Upper,
        );
    }

    #[test]
    fn changed_origin_links_candidates_or_buttons_restart_confirmation() {
        let origin = NodePosition::new(3, 2).unwrap();
        let first = readable(origin, 1);
        let target = NodePosition::new(4, 3).unwrap();
        let mut moved_origin = readable(NodePosition::new(2, 2).unwrap(), 2);
        moved_origin.upper = first.upper;
        let mut changed_link = readable(origin, 2);
        changed_link.graph.set_link(origin, target, Some(false));
        changed_link.graph.set_tile(target, None);
        let mut changed_tile = readable(origin, 2);
        changed_tile.graph.set_tile(
            target,
            Some(MapTile {
                kind: RouteNode::Event,
                reward: RouteReward::default(),
            }),
        );
        let mut changed_buttons = readable(origin, 2);
        changed_buttons.upper = Some(false);
        for next in [moved_origin, changed_link, changed_tile, changed_buttons] {
            let mut map = RouteMap::default();
            assert!(matches!(
                select(&mut map, frame(1, 0), &first),
                RuleDecision::Idle
            ));
            assert!(matches!(
                select(&mut map, frame(2, 500), &next),
                RuleDecision::Idle
            ));
            assert!(matches!(
                select(&mut map, frame(3, 1000), &next),
                RuleDecision::Offer(_)
            ));
        }
    }

    #[test]
    fn cached_or_nonconsecutive_frames_do_not_count_as_two_fresh_observations() {
        let origin = NodePosition::new(3, 2).unwrap();
        let first = readable(origin, 1);
        let mut unread = first.clone();
        unread
            .graph
            .set_link(origin, NodePosition::new(4, 3).unwrap(), None);
        let mut map = RouteMap::default();
        for (sequence, time, evidence) in [
            (1, 0, &first),
            (1, 500, &first),
            (2, 600, &unread),
            (4, 800, &first),
            (6, 1300, &first),
        ] {
            assert!(matches!(
                select(&mut map, frame(sequence, time), evidence),
                RuleDecision::Idle
            ));
        }
        assert_pick(select(&mut map, frame(7, 1800), &first), RoutePick::Upper);
    }

    #[test]
    fn unread_links_keep_the_existing_bounded_middle_fallback() {
        let origin = NodePosition::new(3, 2).unwrap();
        let mut unread = readable(origin, 1);
        unread
            .graph
            .set_link(origin, NodePosition::new(4, 3).unwrap(), None);
        let mut map = RouteMap::default();
        for (sequence, time) in [(1, 0), (2, 500), (3, 2499)] {
            assert!(matches!(
                select(&mut map, frame(sequence, time), &unread),
                RuleDecision::Idle
            ));
        }
        assert_pick(select(&mut map, frame(4, 2500), &unread), RoutePick::Middle);
    }
}
