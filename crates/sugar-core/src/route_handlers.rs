//! Shared typed context for map, event, shop and safety policies.
use crate::{
    GearSlot, GoalKind, GoalLedger, GoalName, PageId, PageVisit, ReceiptEvidence, RuleContext,
    RuleDecision, is_interrupt_page,
    opening_neutral::NeutralCatalog,
    route_events::{EventConfig, EventEvidence, RouteEvents},
    route_map::{
        Demand, FloorProgress, GearRouteDemand, MapConfig, MapEvidence, MapSignals, RouteMap,
        RouteNeeds, RouteNode, choose_tunnel,
    },
    route_safety::{RouteSafety, SafetyArrival, SafetyConfig, SafetyEvidence},
    route_shop::{RouteShop, ShopConfig, ShopEvidence},
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default)]
pub struct GearRouteProfile {
    pub start: Option<FloorProgress>,
    pub finish: Option<FloorProgress>,
    pub battle: bool,
    pub event: bool,
    pub legend: bool,
    pub event_only: bool,
}

#[derive(Clone, Debug, Default)]
pub struct GearRouteProfiles {
    pub items: BTreeMap<(GearSlot, GoalName), GearRouteProfile>,
    pub aliases: BTreeMap<GoalName, GoalName>,
}

impl GearRouteProfiles {
    fn profile(&self, slot: GearSlot, name: &GoalName, alias: bool) -> GearRouteProfile {
        if let Some(profile) = self.items.get(&(slot, name.clone())) {
            return *profile;
        }
        if !alias {
            return GearRouteProfile::default();
        }
        let target = self.aliases.get(name).unwrap_or(name);
        self.items
            .iter()
            .find(|((s, k), _)| *s == slot && self.aliases.get(k).unwrap_or(k) == target)
            .map_or_else(GearRouteProfile::default, |(_, value)| *value)
    }
}

#[derive(Clone, Debug, Default)]
pub struct RouteConfig {
    pub map: MapConfig,
    pub event: EventConfig,
    pub shop: ShopConfig,
    pub safety: SafetyConfig,
    pub gear_profiles: GearRouteProfiles,
    pub season3: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RouteObservation {
    pub map: Option<MapEvidence>,
    pub survey_enabled: bool,
    pub survey_view: Option<crate::route_survey::MapView>,
    pub survey_node_details: bool,
    pub map_signals: MapSignals,
    pub event: EventEvidence,
    pub shop: ShopEvidence,
    pub safety: SafetyEvidence,
    pub floor: Option<FloorProgress>,
    pub event_equipment: Option<FixedEquipment>,
    pub treasury_foreground: bool,
    pub treasury_rotation: Option<crate::Rotation>,
    pub card_demand: Option<CardRouteDemand>,
}

impl RouteObservation {
    pub fn normalize_treasury(&self, frame: &mut crate::FrameSnapshot) -> bool {
        if !self.treasury_foreground
            || !matches!(frame.page, PageId::Unknown | PageId::Event)
            || frame.flags.network_retry
            || frame.flags.overlay_incomplete
        {
            return false;
        }
        frame.page = PageId::Event;
        frame.quality = crate::FrameQuality::Known;
        frame.rotation = self.treasury_rotation.or(frame.rotation);
        frame.subtype = frame.subtype.or(Some(1));
        true
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CardRouteDemand {
    pub ordinary: Demand,
    pub event: Demand,
}

impl CardRouteDemand {
    pub(crate) fn from_goals(
        goals: &GoalLedger,
        catalog: &NeutralCatalog,
        map: Option<&str>,
        season: Option<u8>,
    ) -> Option<Self> {
        if catalog.event_cards.is_empty() {
            return None;
        }
        let mut demand = Self::default();
        if let Some(goal) = goals.live(GoalKind::Card) {
            let required = goal
                .item
                .strict_pending()
                .unwrap_or_else(|| goal.item.strict_targets());
            for name in goal.accepted {
                let bucket = match catalog.event_cards.get(name.as_str()) {
                    None => &mut demand.ordinary,
                    Some(card)
                        if map.is_some_and(|map| card.maps.iter().any(|entry| entry == map))
                            || matches!(map, None | Some("当前赛季"))
                                && season.is_some_and(|season| card.seasons.contains(&season)) =>
                    {
                        &mut demand.event
                    }
                    _ => continue,
                };
                bucket.wanted = true;
                bucket.required |= required.contains(name);
            }
        }
        Some(demand)
    }
}

#[cfg(test)]
mod card_demand_tests {
    use super::*;
    use crate::{
        EventQuotas, GoalActor, GoalConfig, GoalSection, GoalTarget,
        opening_neutral::{EventCardMetadata, NeutralRarity},
    };

    #[test]
    fn event_cards_weight_only_a_matching_route_and_exclude_shop_and_training() {
        let event = GoalName::from("可能性画廊目标");
        let ordinary = GoalName::from("原子分解");
        let catalog = NeutralCatalog {
            event_cards: [(
                event.as_str().to_owned(),
                EventCardMetadata {
                    rarity: NeutralRarity::Event,
                    game_rarity: NeutralRarity::Rare,
                    card_id: "test".to_owned(),
                    maps: vec!["指定地图".to_owned()],
                    seasons: vec![3],
                    options: Default::default(),
                    direct_options: Vec::new(),
                    recipient_glyph: None,
                    recipient_source: None,
                },
            )]
            .into(),
            ..Default::default()
        };
        let ledger = |targets| {
            GoalLedger::new(GoalConfig {
                actor: GoalActor::Top,
                section: GoalSection::FullFlow,
                opening_chapter: false,
                linked_s3: false,
                quotas: EventQuotas::default(),
                targets,
            })
        };
        let only_event = ledger(vec![
            GoalTarget::cards(&[(event.clone(), 1, true)]).unwrap(),
        ]);
        let mixed = ledger(vec![
            GoalTarget::cards(&[(event, 1, true), (ordinary, 1, false)]).unwrap(),
        ]);
        let needed = Demand {
            wanted: true,
            required: true,
        };
        let optional = Demand {
            wanted: true,
            required: false,
        };
        assert_eq!(
            CardRouteDemand::from_goals(&only_event, &catalog, None, Some(3)),
            Some(CardRouteDemand {
                event: needed,
                ordinary: Demand::default()
            })
        );
        assert_eq!(
            CardRouteDemand::from_goals(&only_event, &catalog, Some("指定地图"), Some(5))
                .unwrap()
                .event,
            needed
        );
        assert_eq!(
            CardRouteDemand::from_goals(&only_event, &catalog, Some("其他地图"), Some(3)),
            Some(CardRouteDemand::default())
        );
        assert_eq!(
            CardRouteDemand::from_goals(&mixed, &catalog, Some("当前赛季"), Some(3)),
            Some(CardRouteDemand {
                event: needed,
                ordinary: optional
            })
        );
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FixedEquipment {
    pub name: GoalName,
    pub through_removal: bool,
    pub visit: Option<PageVisit>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RouteAnchor {
    pub page: PageId,
    pub visit: PageVisit,
    pub subtype: Option<u16>,
    pub board: Option<crate::BoardFingerprint>,
}

#[derive(Clone, Debug, Default)]
pub struct Routes {
    pub map: RouteMap,
    pub events: RouteEvents,
    pub shop: RouteShop,
    pub safety: RouteSafety,
    pub last_frame: Option<RouteAnchor>,
    pub fixed_equipment: Option<FixedEquipment>,
    route_ready_at: u64,
    entered_from: Option<PageId>,
}

impl Routes {
    /// Receipts and floor readbacks arrive through typed evidence; modal frames never replace route anchors.
    pub fn observe(
        &mut self,
        ctx: &RuleContext,
        observation: &RouteObservation,
        ledger: &mut GoalLedger,
    ) {
        let frame = ctx.frame;
        if !frame.is_complete() || is_interrupt_page(frame.page) || frame.flags.network_retry {
            return;
        }
        let page = frame.page;
        let previous = self.last_frame.map(|anchor| anchor.page);
        let changed = previous != Some(page);
        if previous == Some(PageId::Shop) {
            self.shop.observe_detail(frame);
        }
        if let Some(progress) = observation.floor
            && self.map.progress.is_none_or(|before| progress >= before)
        {
            self.map.progress = Some(progress);
            let _ = ledger.observe_checkpoint(f64::from(progress.tenths()) / 10.0);
        }
        if page == PageId::Event
            && let Some(award) = &observation.event_equipment
        {
            self.fixed_equipment = Some(award.clone());
        }
        if let Some(fixed) = &mut self.fixed_equipment {
            if page == PageId::EquipmentRecipient && frame.subtype.unwrap_or(0) == 0 {
                if fixed.visit.is_none() {
                    fixed.visit = Some(ctx.visit);
                } else if fixed.visit != Some(ctx.visit) {
                    self.fixed_equipment = None;
                }
            } else if page != PageId::Event
                && (fixed.visit.is_some()
                    || !(page == PageId::Dice || fixed.through_removal && page == PageId::Removal))
            {
                self.fixed_equipment = None;
            }
        }
        self.events.observe_transition(ctx, &observation.event);
        if page != PageId::Route {
            self.map.clear_scan();
        }
        if let Some(arrival) = self.map.next_safety.as_mut() {
            if page == PageId::Safety {
                arrival.arrival = Some(ctx.visit);
            } else if page != PageId::Route {
                self.map.next_safety = None;
            }
        }
        if changed {
            self.entered_from = previous;
            let delay = match page {
                PageId::Route => 1250,
                PageId::Event => 500,
                PageId::Safety if previous == Some(PageId::Route) => 1250,
                PageId::Shop
                    if matches!(
                        previous,
                        Some(PageId::CardRecipient | PageId::Removal | PageId::EquipmentRecipient)
                    ) =>
                {
                    250
                }
                PageId::Shop => 750,
                _ => 0,
            };
            self.route_ready_at = ctx.now_ms.saturating_add(delay);
            if page == PageId::Route {
                self.map.enter(ctx.visit, ctx.now_ms);
            }
            if matches!(
                page,
                PageId::Route
                    | PageId::Event
                    | PageId::Battle
                    | PageId::Formation
                    | PageId::Settlement
                    | PageId::ExplorationResult
            ) {
                self.shop.forget_shelf();
                self.safety.forget_visit();
            } else if matches!(page, PageId::Safety | PageId::CheckpointNotice) {
                self.shop.forget_shelf();
            }
        }
        self.last_frame = Some(RouteAnchor {
            page,
            visit: ctx.visit,
            subtype: frame.subtype,
            board: frame.board,
        });
    }

    pub(crate) fn route_needs(
        &self,
        cfg: &RouteConfig,
        observation: &RouteObservation,
        ledger: &GoalLedger,
    ) -> RouteNeeds {
        let mut needs = needs_from_ledger(ledger, &cfg.gear_profiles, self.map.progress);
        if let Some(card) = observation.card_demand {
            needs.card_event = card.event;
            needs.card_train = card.ordinary;
            needs.card_shop = card.ordinary;
        }
        needs
    }

    pub fn decide(
        &mut self,
        ctx: &RuleContext,
        cfg: &RouteConfig,
        observation: &RouteObservation,
        ledger: &GoalLedger,
    ) -> Option<RuleDecision> {
        let page = ctx.frame.page;
        if page == PageId::TunnelMap {
            return Some(choose_tunnel(ctx));
        }
        if matches!(page, PageId::Confirmation | PageId::NetworkDialog) {
            if page == PageId::Confirmation
                && (observation.shop.refresh_confirmation.is_some() && self.shop.payment_pending()
                    || observation.shop.free_refresh_owned && self.shop.free_refresh_pending())
            {
                return Some(self.shop.decide(ctx, &cfg.shop, &observation.shop));
            }
            if page == PageId::NetworkDialog
                && observation.safety.meditation_dialog_verified
                && self.safety.meditation_pending()
            {
                return Some(self.safety.decide(ctx, &cfg.safety, &observation.safety));
            }
            return None;
        }
        if !matches!(
            page,
            PageId::Route | PageId::Event | PageId::Shop | PageId::Safety
        ) {
            return None;
        }
        if page != PageId::Route && ctx.now_ms < self.route_ready_at {
            return Some(RuleDecision::Idle);
        }
        let decision = match page {
            PageId::Route => {
                let Some(map) = &observation.map else {
                    return Some(RuleDecision::Idle);
                };
                let mut config = cfg.map.clone();
                config.full_flow |= ledger.full_flow();
                let mut signals = observation.map_signals;
                let needs = self.route_needs(cfg, observation, ledger);
                signals.required_goal_unavailable |= required_unavailable(ledger);
                self.map.select(ctx, &config, &needs, map, signals)
            }
            PageId::Event => {
                let mut config = cfg.event.clone();
                let quotas = ledger.quota_remaining();
                config.remove_remaining = quotas.remove.min(u64::from(u16::MAX)) as u16;
                config.copy_remaining = quotas.copy.min(u64::from(u16::MAX)) as u16;
                for slot in GearSlot::ALL {
                    for name in ledger.gear_targets(slot) {
                        if let Some(rank) = ledger.gear_priority(slot, name) {
                            config.equipment_targets.insert(name.clone(), rank);
                        }
                    }
                }
                self.events.decide(ctx, &config, &observation.event)
            }
            PageId::Shop => {
                let mut config = cfg.shop;
                config.neutral_target = observation.card_demand.map_or_else(
                    || config.neutral_target || ledger.wants(GoalKind::Card, None),
                    |card| card.ordinary.wanted,
                );
                config.desire_target |= ledger.wants(GoalKind::Desire, None);
                config.gear_target |= GearSlot::ALL
                    .into_iter()
                    .any(|slot| ledger.wants(GoalKind::Gear(slot), None));
                config.engraving_target |= ledger.wants(GoalKind::Engraving, None);
                self.shop.decide(ctx, &config, &observation.shop)
            }
            PageId::Safety => {
                let mut view = observation.safety;
                view.returned_from_shop |= self.entered_from == Some(PageId::Shop);
                view.arrival = view.arrival.or_else(|| {
                    self.map.next_safety.map(|route| SafetyArrival {
                        visit: ctx.visit,
                        has_shop: route.kind == RouteNode::Shop,
                        before_boss: route.before_boss,
                        first_boss: route.first_boss,
                        first_floor_end: route.first_floor_end,
                    })
                });
                view.gold_ready |= view.returned_from_shop
                    && self
                        .safety
                        .shop_arrival()
                        .is_some_and(|arrival| arrival.before_boss);
                let mut config = cfg.safety;
                if let Some(card) = observation.card_demand {
                    config.train &= card.ordinary.wanted;
                }
                self.safety.decide(ctx, &config, &view)
            }
            _ => return None,
        };
        Some(decision)
    }

    pub(crate) fn event_is_ready(&self, ctx: &RuleContext) -> bool {
        ctx.frame.page == PageId::Event && ctx.now_ms >= self.route_ready_at
    }

    pub(crate) fn prior_business(&self) -> Option<PageId> {
        self.entered_from
    }

    pub fn receipt(
        &mut self,
        frame: crate::FrameSnapshot,
        observation: &RouteObservation,
    ) -> Option<ReceiptEvidence> {
        self.shop.refresh_receipt(frame, &observation.shop)
    }

    pub fn acknowledge_receipt(&mut self, receipt: ReceiptEvidence) {
        self.shop.acknowledge_refresh(receipt);
    }
}

pub(crate) fn required_unavailable(ledger: &GoalLedger) -> bool {
    [
        GoalKind::Gear(GearSlot::Weapon),
        GoalKind::Gear(GearSlot::Armor),
        GoalKind::Gear(GearSlot::Accessory),
        GoalKind::Engraving,
        GoalKind::Card,
        GoalKind::Memory,
        GoalKind::Mask,
        GoalKind::MaskEngraving,
    ]
    .into_iter()
    .any(|kind| {
        ledger
            .item(kind)
            .is_some_and(|item| item.required_remaining() > 0 && item.unavailable())
    }) || ledger.memory_upgrade_pending()
        && ledger.memory_upgrade_unavailable()
        && ledger
            .item(GoalKind::Memory)
            .is_some_and(|item| item.required())
}

pub fn needs_from_ledger(
    ledger: &GoalLedger,
    profiles: &GearRouteProfiles,
    progress: Option<FloorProgress>,
) -> RouteNeeds {
    let demand = |kind| {
        ledger.need(kind).map_or(Demand::default(), |need| Demand {
            wanted: true,
            required: need.item.required_remaining() > 0,
        })
    };
    let card = demand(GoalKind::Card);
    let memory = demand(GoalKind::Memory);
    let quotas = ledger.quota_remaining();
    let gear = GearSlot::ALL.map(|slot| gear_demand(ledger, profiles, slot, progress));
    RouteNeeds {
        card_train: card,
        card_shop: card,
        gear,
        engraving: demand(GoalKind::Engraving),
        mask: demand(GoalKind::Mask),
        mask_engraving: demand(GoalKind::MaskEngraving),
        memory: Demand {
            wanted: memory.wanted || ledger.memory_upgrade_pending(),
            required: memory.required
                || ledger.memory_upgrade_pending()
                    && ledger
                        .item(GoalKind::Memory)
                        .is_some_and(|item| item.required()),
        },
        removal_remaining: quotas.remove.min(u64::from(u8::MAX)) as u8,
        copying_remaining: quotas.copy.min(u64::from(u8::MAX)) as u8,
        ..RouteNeeds::default()
    }
}

fn gear_demand(
    ledger: &GoalLedger,
    profiles: &GearRouteProfiles,
    slot: GearSlot,
    progress: Option<FloorProgress>,
) -> GearRouteDemand {
    let Some(need) = ledger.live(GoalKind::Gear(slot)) else {
        return GearRouteDemand::default();
    };
    let targets = need
        .accepted
        .iter()
        .map(|name| profiles.profile(slot, name, need.item.has_priorities()))
        .collect::<Vec<_>>();
    let required = need.item.required();
    let min_start = if need.item.has_priorities() {
        targets
            .iter()
            .map(|item| item.start)
            .collect::<Option<Vec<_>>>()
            .and_then(|values| values.into_iter().min())
    } else {
        targets.iter().filter_map(|item| item.start).next_back()
    };
    let max_finish = if need.item.has_priorities() {
        targets
            .iter()
            .map(|item| item.finish)
            .collect::<Option<Vec<_>>>()
            .and_then(|values| values.into_iter().max())
    } else {
        targets.iter().filter_map(|item| item.finish).next_back()
    };
    let disaster = ledger.item(GoalKind::Memory).is_some() || ledger.memory_upgrade_pending();
    let min_start = if disaster && min_start == Some(FloorProgress::Third) {
        Some(FloorProgress::Second)
    } else {
        min_start
    };
    let max_finish = if disaster && max_finish == Some(FloorProgress::BeforeFinalBoss) {
        Some(FloorProgress::Third)
    } else {
        max_finish
    };
    if min_start.is_some_and(|start| progress.is_none_or(|p| p < start))
        || max_finish
            .zip(progress)
            .is_some_and(|(finish, p)| p >= finish)
    {
        return GearRouteDemand::default();
    }
    let names = |s, w: &str| {
        ledger
            .item(GoalKind::Gear(s))
            .is_some_and(|item| item.accepted().iter().any(|name| name.as_str() == w))
    };
    let named = |w: &str| need.item.accepted().iter().any(|name| name.as_str() == w);
    let blue = names(GearSlot::Accessory, "鲜艳赤石");
    let sky = ledger.item(GoalKind::Card).is_some_and(|item| {
        item.accepted()
            .iter()
            .any(|name| name.as_str() == "环绕之光")
    }) || names(GearSlot::Weapon, "符…样锤")
        || ["堕落之冠", "模仿之手"]
            .into_iter()
            .any(|w| names(GearSlot::Armor, w))
        || ["过…机关", "破碎核心", "终极指令"]
            .into_iter()
            .any(|w| names(GearSlot::Accessory, w));
    let elite =
        slot == GearSlot::Armor && ((blue && named("拷…具箱")) || (sky && named("精…金冠")));
    let demand = |wanted| Demand { wanted, required };
    GearRouteDemand {
        battle: demand(targets.iter().any(|p| p.battle)),
        elite: demand(elite),
        event: demand(targets.iter().any(|p| p.event)),
        shop: demand(
            !elite && targets.iter().any(|p| p.legend)
                || need.item.has_priorities() && targets.iter().any(|p| !p.event_only),
        ),
        needs_slot: ledger.need(GoalKind::Engraving).is_some()
            && ledger.slot_engraving(slot).is_none(),
    }
}
