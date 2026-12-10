//! Evidence captured from a scrollable map and a route through confirmed links.

use crate::route_map::{MapTile, RewardWeights, RouteNode, RouteWeights, route_tile_score};
use std::collections::{BTreeMap, BTreeSet};

pub type SurveyPoint = (usize, u8);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MapView {
    pub start: Option<SurveyPoint>,
    pub columns: Vec<[Option<MapTile>; 5]>,
    pub links: BTreeMap<SurveyPoint, BTreeSet<SurveyPoint>>,
    pub boss_from: BTreeSet<SurveyPoint>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurveyStep {
    pub point: SurveyPoint,
    pub tile: MapTile,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SurveyPlan {
    /// Regular tiles after the origin. The boss is a verified terminal beyond these steps.
    pub steps: Vec<SurveyStep>,
    pub score: f64,
    pub(crate) first_choice_counts: [Option<usize>; 5],
}

impl MapView {
    pub fn boss_point(&self) -> Option<SurveyPoint> {
        (!self.boss_from.is_empty()).then_some((self.columns.len(), 3))
    }

    /// Join a later view only if the shared tile columns and observed links give one alignment.
    pub fn append(&self, next: &Self) -> Option<Self> {
        if !self.boss_from.is_empty() {
            return None;
        }
        let last_offset = self.columns.len().checked_sub(2)?;
        let terminal = !next.boss_from.is_empty();
        let mut matches = (0..=last_offset).filter(|&offset| {
            let remaining = self.columns.len() - offset;
            let count = remaining.min(next.columns.len());
            count >= 2
                && (next.columns.len() > remaining || terminal)
                && self.matches_overlap(next, offset, count)
                && (next.columns.len() >= remaining || self.matches_terminal_tail(next, offset))
        });
        let offset = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        let shift = |(column, row): SurveyPoint| (column + offset, row);
        let mut merged = self.clone();
        merged.start = merged.start.or(next.start.map(shift));
        for (column, tiles) in next.columns.iter().enumerate() {
            if let Some(previous) = merged.columns.get_mut(column + offset) {
                for (old, new) in previous.iter_mut().zip(tiles) {
                    match (old.as_mut(), new) {
                        (Some(old), Some(new)) => {
                            old.reward.mask_body |= new.reward.mask_body;
                            old.reward.desire |= new.reward.desire;
                        }
                        (None, _) => *old = *new,
                        _ => {}
                    }
                }
            } else {
                merged.columns.push(*tiles);
            }
        }
        for (&from, targets) in &next.links {
            merged
                .links
                .entry(shift(from))
                .or_default()
                .extend(targets.iter().copied().map(shift));
        }
        merged.boss_from = next.boss_from.iter().copied().map(shift).collect();
        if terminal {
            let end = offset + next.columns.len();
            merged.columns.truncate(end);
            merged.links.retain(|&(column, _), _| column < end - 1);
        }
        Some(merged)
    }

    fn matches_terminal_tail(&self, next: &Self, offset: usize) -> bool {
        let end = offset + next.columns.len();
        let final_local_col = next.columns.len() - 1;
        if next
            .boss_from
            .iter()
            .any(|&point| point.0 != final_local_col || next.tile(point).is_none())
        {
            return false;
        }
        // Before the crest is fully visible, its pink base can occupy one normal-grid
        // battle slot. Its apparent inbound lines must agree with the proven boss entries.
        let mut occupants = self.columns[end..]
            .iter()
            .enumerate()
            .flat_map(|(column, rows)| {
                rows.iter().enumerate().filter_map(move |(row, tile)| {
                    tile.map(|tile| ((end + column, row as u8 + 1), tile.kind))
                })
            });
        let alias = match occupants.next() {
            Some((point, RouteNode::Battle)) if point.0 == end && occupants.next().is_none() => {
                Some(point)
            }
            Some(_) => return false,
            None => None,
        };
        self.links.iter().all(|(&(column, row), targets)| {
            targets.iter().all(|&target| {
                column < end
                    && (target.0 < end
                        || (column == end - 1
                            && Some(target) == alias
                            && next.boss_from.contains(&(final_local_col, row))))
            })
        })
    }

    /// A reverse swipe may return completely inside the verified prefix. This confirms
    /// an anchor for the next short forward swipe, without adding any new columns.
    pub(crate) fn contains_view(&self, view: &Self) -> bool {
        let count = view.columns.len();
        let Some(last_offset) = self.columns.len().checked_sub(count) else {
            return false;
        };
        count >= 2
            && view.boss_from.is_empty()
            && (0..=last_offset)
                .filter(|&offset| self.matches_overlap(view, offset, count))
                .take(2)
                .count()
                == 1
    }

    fn matches_overlap(&self, next: &Self, offset: usize, count: usize) -> bool {
        let Some(shared) = next.columns.get(..count) else {
            return false;
        };
        let previous_cols = &self.columns[offset..offset + count];
        if self
            .start
            .zip(next.start)
            .is_some_and(|(a, b)| a != (b.0 + offset, b.1))
        {
            return false;
        }
        for (column, (old, new)) in previous_cols.iter().zip(shared).enumerate() {
            for (before, after) in node_kinds(old).into_iter().zip(node_kinds(new)) {
                if before != after
                    && !(column == 0 && after.is_none() || column == count - 1 && before.is_none())
                {
                    return false;
                }
            }
        }
        let mut confirmed = false;
        for (&(column, row), targets) in &next.links {
            if column >= count - 1 {
                break;
            }
            if let Some(previous) = self.links.get(&(column + offset, row)) {
                // The frame can only contradict a link when it also sees both endpoints.
                let common_old = previous.iter().copied().filter(|&(to, row)| {
                    to.checked_sub(offset)
                        .is_some_and(|to| next.tile((to, row)).is_some())
                });
                let common_new = targets
                    .iter()
                    .map(|&(to, row)| (to + offset, row))
                    .filter(|&target| self.tile(target).is_some());
                if !common_old.eq(common_new) {
                    return false;
                }
                confirmed |= !previous.is_empty()
                    && node_kinds(&shared[column]) == node_kinds(&previous_cols[column])
                    && node_kinds(&shared[column + 1]) == node_kinds(&previous_cols[column + 1]);
            }
        }
        confirmed
    }

    pub fn tile(&self, (column, row): SurveyPoint) -> Option<MapTile> {
        self.columns
            .get(column)?
            .get(usize::from(row.checked_sub(1)?))
            .copied()
            .flatten()
    }

    pub fn plan(
        &self,
        origin: SurveyPoint,
        weights: RouteWeights,
        bonus: Option<RewardWeights>,
        prefer_event: bool,
    ) -> Option<SurveyPlan> {
        self.plan_by_node_order(origin, weights, bonus, prefer_event, &[])
    }

    pub(crate) fn plan_by_node_order(
        &self,
        origin: SurveyPoint,
        weights: RouteWeights,
        bonus: Option<RewardWeights>,
        prefer_event: bool,
        node_order: &[RouteNode],
    ) -> Option<SurveyPlan> {
        let last_column = self
            .columns
            .iter()
            .rposition(|column| column.iter().any(Option::is_some))?;
        if self.boss_from.is_empty()
            || self
                .boss_from
                .iter()
                .any(|&point| point.0 != last_column || self.tile(point).is_none())
        {
            return None;
        }
        self.tile(origin)?;

        // Every link moves one column forward. Only tiles with a confirmed suffix to the
        // boss enter the table, which rules out choosing a high-scoring dead end.
        let mut ranks = [None; 9];
        for (index, &kind) in node_order.iter().take(8).enumerate() {
            if kind != RouteNode::Empty {
                ranks[kind as usize] = Some(index);
            }
        }
        type PathScore = ([usize; 8], f64);
        let mut suffixes = BTreeMap::<SurveyPoint, (PathScore, Option<SurveyPoint>)>::new();
        for column in (origin.0..=last_column).rev() {
            for row in 1..=5 {
                let point = (column, row);
                let Some(tile) = self.tile(point) else {
                    continue;
                };
                let (rank, own) = if point == origin {
                    (None, 0.0)
                } else {
                    (
                        ranks[tile.kind as usize],
                        route_tile_score(tile, weights, bonus),
                    )
                };
                if self.boss_from.contains(&point) {
                    let mut counts = [0; 8];
                    if let Some(rank) = rank {
                        counts[rank] = 1;
                    }
                    suffixes.insert(point, ((counts, own), None));
                    continue;
                }
                let next = self
                    .links
                    .get(&point)
                    .into_iter()
                    .flatten()
                    .filter_map(|&to| {
                        if to.0 != column + 1 {
                            return None;
                        }
                        let &(score, _) = suffixes.get(&to)?;
                        let event =
                            prefer_event && point == origin && self.tile(to)?.kind.is_event();
                        Some(((event, score), to))
                    })
                    .reduce(|best, candidate| {
                        if candidate.0 > best.0 {
                            candidate
                        } else {
                            best
                        }
                    });
                if let Some(((_, (mut counts, score)), to)) = next {
                    if let Some(rank) = rank {
                        counts[rank] += 1;
                    }
                    suffixes.insert(point, ((counts, own + score), Some(to)));
                }
            }
        }
        let mut cursor = origin;
        let first_choice_counts = std::array::from_fn(|index| {
            node_order.first()?;
            let to = (origin.0 + 1, index as u8 + 1);
            self.links.get(&origin)?.contains(&to).then_some(())?;
            let (counts, _) = suffixes.get(&to)?.0;
            Some(counts[0])
        });
        let mut plan = SurveyPlan {
            steps: Vec::new(),
            score: (suffixes.get(&origin)?.0).1,
            first_choice_counts,
        };
        while let Some((_, Some(to))) = suffixes.get(&cursor) {
            plan.steps.push(SurveyStep {
                point: *to,
                tile: self.tile(*to)?,
            });
            cursor = *to;
        }
        Some(plan)
    }
}

fn node_kinds(column: &[Option<MapTile>; 5]) -> [Option<RouteNode>; 5] {
    column.map(|tile| tile.map(|tile| tile.kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route_map::{RouteNode, RouteReward};

    fn tile(kind: RouteNode) -> MapTile {
        MapTile {
            kind,
            reward: RouteReward::default(),
        }
    }

    fn column(kinds: &[RouteNode]) -> [Option<MapTile>; 5] {
        let mut column = [None; 5];
        for (&kind, entry) in kinds.iter().zip(&mut column) {
            *entry = Some(tile(kind));
        }
        column
    }

    fn link(map: &mut MapView, from: SurveyPoint, targets: &[SurveyPoint]) {
        map.links.insert(from, targets.iter().copied().collect());
    }

    #[test]
    fn appends_with_two_overlapping_columns_and_keeps_links_from_both_frames() {
        use RouteNode::{Battle, Empty, Event, Safety, Shop};
        let mut first = MapView {
            start: Some((0, 2)),
            columns: vec![
                [None, Some(tile(Empty)), None, None, None],
                column(&[Battle]),
                column(&[Event, Safety]),
            ],
            ..MapView::default()
        };
        link(&mut first, (0, 2), &[(1, 1)]);
        link(&mut first, (1, 1), &[(2, 1), (2, 2)]);
        let mut next = MapView {
            columns: vec![column(&[Battle]), column(&[Event, Safety]), column(&[Shop])],
            boss_from: BTreeSet::from([(2, 1)]),
            ..MapView::default()
        };
        link(&mut next, (0, 1), &[(1, 1), (1, 2)]);
        link(&mut next, (1, 1), &[(2, 1)]);
        // A badge can be visible in only one of the overlapping views.
        next.columns[0][0].as_mut().unwrap().reward.mask_body = true;
        first.columns[2][0].as_mut().unwrap().reward.desire = true;

        let joined = first.append(&next).expect("one overlap");
        assert_eq!(joined.columns.len(), 4);
        assert_eq!(joined.start, first.start);
        assert_eq!(joined.boss_from, BTreeSet::from([(3, 1)]));
        assert_eq!(joined.links[&(0, 2)], first.links[&(0, 2)]);
        assert_eq!(joined.links[&(1, 1)], first.links[&(1, 1)]);
        assert_eq!(joined.links[&(2, 1)], BTreeSet::from([(3, 1)]));
        assert!(joined.tile((1, 1)).unwrap().reward.mask_body);
        assert!(joined.tile((2, 1)).unwrap().reward.desire);
        first.columns[1][0].as_mut().unwrap().reward.mask_body = true;
        next.columns[0][0].as_mut().unwrap().reward.mask_body = false;
        assert!(
            first
                .append(&next)
                .unwrap()
                .tile((1, 1))
                .unwrap()
                .reward
                .mask_body
        );
        link(&mut next, (0, 1), &[(1, 2)]);
        assert!(first.append(&next).is_none(), "conflicting overlap");
    }

    #[test]
    fn accepts_a_missing_edge_tile_with_two_confirmed_overlap_columns() {
        use RouteNode::{Battle, Elite, Empty, Event, Safety, Shop};
        let mut first = MapView {
            start: Some((0, 1)),
            columns: vec![
                column(&[Empty]),
                column(&[Battle, Event]),
                column(&[Safety]),
                column(&[Elite]),
            ],
            ..MapView::default()
        };
        link(&mut first, (0, 1), &[(1, 1), (1, 2)]);
        link(&mut first, (1, 1), &[(2, 1)]);
        link(&mut first, (1, 2), &[(2, 1)]);
        link(&mut first, (2, 1), &[(3, 1)]);
        let mut next = MapView {
            columns: vec![
                column(&[Battle]),
                column(&[Safety]),
                column(&[Elite]),
                column(&[Shop]),
            ],
            boss_from: BTreeSet::from([(3, 1)]),
            ..MapView::default()
        };
        link(&mut next, (0, 1), &[(1, 1)]);
        link(&mut next, (1, 1), &[(2, 1)]);
        link(&mut next, (2, 1), &[(3, 1)]);
        let joined = first
            .append(&next)
            .expect("the second and third shared columns agree");
        assert_eq!(joined.columns.len(), 5);
        assert_eq!(joined.tile((1, 2)), Some(tile(Event)));
        assert_eq!(joined.links[&(1, 2)], first.links[&(1, 2)]);
        next.columns[0][1] = Some(tile(Shop));
        assert!(first.append(&next).is_none(), "visible type conflict");
    }

    #[test]
    fn refuses_ambiguous_identical_columns_even_if_they_each_link() {
        let mut first = MapView {
            columns: vec![column(&[RouteNode::Battle]); 4],
            ..MapView::default()
        };
        for c in 0..3 {
            link(&mut first, (c, 1), &[(c + 1, 1)]);
        }
        let mut next = first.clone();
        next.columns.push(column(&[RouteNode::Event]));
        link(&mut next, (3, 1), &[(4, 1)]);
        assert!(first.append(&next).is_none());
    }

    #[test]
    fn scores_all_connected_choices_and_ignores_a_high_score_dead_end() {
        use RouteNode::{Battle, Empty, Event, Safety, Shop};
        let mut map = MapView {
            start: Some((0, 1)),
            columns: vec![
                column(&[Empty]),
                column(&[Battle, Event, Shop]),
                column(&[Shop, Safety, Shop]),
                column(&[Safety, Safety, Shop]),
            ],
            boss_from: BTreeSet::from([(3, 1), (3, 2)]),
            ..MapView::default()
        };
        link(&mut map, (0, 1), &[(1, 1), (1, 2), (1, 3)]);
        link(&mut map, (1, 1), &[(2, 1)]);
        link(&mut map, (1, 2), &[(2, 2)]);
        link(&mut map, (1, 3), &[(2, 3)]);
        link(&mut map, (2, 1), &[(3, 1)]);
        link(&mut map, (2, 2), &[(3, 2)]);
        link(&mut map, (2, 3), &[(3, 3)]);
        let weights = RouteWeights([1.0, 0.0, 3.0, 2.0, 10.0, 0.0, 0.0, 0.0]);
        let plan = map.plan((0, 1), weights, None, false).unwrap();
        assert_eq!(plan.score, 13.0);
        assert_eq!(plan.steps[0].point, (1, 1));
        assert_eq!(plan.steps[1].tile.kind, Shop);
        let collect_titles = map.plan((0, 1), weights, None, true).unwrap();
        assert_eq!(collect_titles.steps[0].point, (1, 2));
        assert_eq!(collect_titles.score, 7.0);
        assert!(map.plan((1, 3), weights, None, false).is_none());
        map.boss_from.clear();
        assert!(map.plan((0, 1), weights, None, false).is_none());
    }

    #[test]
    fn reward_bonus_breaks_ties_between_reachable_paths() {
        let mut rewarded = tile(RouteNode::Battle);
        rewarded.reward.mask_body = true;
        let mut map = MapView {
            columns: vec![
                column(&[RouteNode::Empty]),
                [
                    Some(tile(RouteNode::Battle)),
                    Some(rewarded),
                    None,
                    None,
                    None,
                ],
            ],
            boss_from: BTreeSet::from([(1, 1), (1, 2)]),
            ..MapView::default()
        };
        link(&mut map, (0, 1), &[(1, 1), (1, 2)]);
        let weights = RouteWeights([1.0; 8]);
        let plan = map.plan((0, 1), weights, None, false).unwrap();
        assert_eq!(plan.steps[0].point, (1, 1));
        let bonus = RewardWeights {
            mask_body: 2.0,
            ..RewardWeights::default()
        };
        let plan = map.plan((0, 1), weights, Some(bonus), false).unwrap();
        assert_eq!(plan.steps[0].point, (1, 2));
        assert_eq!(plan.score, 3.0);
    }
}
