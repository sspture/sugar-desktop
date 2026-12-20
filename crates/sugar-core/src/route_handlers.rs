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
use std::collections::{BTreeMap, BTreeSet};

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
    pub opening_declarations: BTreeMap<String, BTreeSet<GoalName>>,
}

impl GearRouteProfiles {
    pub(crate) fn wants_opening_declaration(
        &self,
        map: Option<&str>,
        progress: Option<FloorProgress>,
        ledger: &GoalLedger,
        s3_event_gear_first: bool,
    ) -> bool {
        progress == Some(FloorProgress::First)
            && map
                .and_then(|name| self.opening_declarations.get(name))
                .is_some_and(|names| {
                    ledger
                        .event_equipment_targets(s3_event_gear_first)
                        .any(|(name, _)| names.contains(name))
                })
    }

    fn matches(&self, name: &GoalName, key: &str) -> bool {
        if name.as_str() == key {
            return true;
        }
        let key = GoalName::from(key);
        self.aliases.get(name).unwrap_or(name) == self.aliases.get(&key).unwrap_or(&key)
    }

    pub(crate) fn add_event_source(&mut self, slot: GearSlot, name: GoalName) {
        let profile = self.profile(slot, &name, true);
        self.items.insert(
            (slot, name),
            GearRouteProfile {
                event: true,
                ..profile
            },
        );
    }

    fn profile(&self, slot: GearSlot, name: &GoalName, alias: bool) -> GearRouteProfile {
        if let Some(profile) = self.items.get(&(slot, name.clone())) {
            *profile
        } else if alias {
            let target = self.aliases.get(name).unwrap_or(name);
            self.items
                .iter()
                .find(|((s, k), _)| *s == slot && self.aliases.get(k).unwrap_or(k) == target)
                .map_or_else(GearRouteProfile::default, |(_, value)| *value)
        } else {
            GearRouteProfile::default()
        }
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
    pub declaration_opportunity: bool,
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
        EventQuotas, GearChoice, GoalActor, GoalConfig, GoalFact, GoalReceipt, GoalSection,
        GoalTarget,
        opening_neutral::{EventCardMetadata, NeutralRarity},
    };

    #[test]
    fn opening_declaration_is_local_to_its_map_floor_and_unworn_target() {
        let name = GoalName::from("只剩一只的结婚戒指");
        let mut profiles = GearRouteProfiles::default();
        profiles
            .opening_declarations
            .insert("幻象剧场".into(), [name.clone()].into());
        let slot = GearSlot::Accessory;
        let mut ledger = GoalLedger::new(GoalConfig {
            actor: GoalActor::Middle,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            quotas: EventQuotas::default(),
            targets: vec![
                GoalTarget::gear_priorities(
                    slot,
                    true,
                    vec![GearChoice {
                        name: name.clone(),
                        display_name: name.as_str().to_owned(),
                        quality: None,
                    }],
                )
                .unwrap(),
            ],
        });
        let first = Some(FloorProgress::First);
        let map = Some("幻象剧场");
        assert!(profiles.wants_opening_declaration(map, first, &ledger, false));
        assert!(!profiles.wants_opening_declaration(Some("天幕"), first, &ledger, false));
        assert!(!profiles.wants_opening_declaration(map, None, &ledger, false));
        assert!(!profiles.wants_opening_declaration(
            map,
            Some(FloorProgress::Second),
            &ledger,
            false
        ));

        let weights = |hint, ordinary| {
            let mut needs = RouteNeeds {
                declaration_opportunity: hint,
                ..Default::default()
            };
            needs.gear[2].event.wanted = ordinary;
            crate::route_map::route_weights(&needs, &MapConfig::default(), true).0[2]
        };
        assert!(weights(false, false) < weights(true, false));
        assert!(weights(true, false) < weights(false, true));
        assert_eq!(weights(false, true), weights(true, true));
        assert!(
            ledger
                .receive(GoalReceipt {
                    id: "worn".into(),
                    confirmed: true,
                    actor: Some(GoalActor::Middle),
                    fact: GoalFact::WornEquipment {
                        slot,
                        name,
                        quality: None,
                        unknown: false
                    },
                })
                .unwrap()
        );
        assert!(!profiles.wants_opening_declaration(map, first, &ledger, false));
    }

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
        if !frame.is_complete() || frame.flags.network_retry {
            return;
        }
        self.events.observe_transition(ctx, &observation.event);
        if is_interrupt_page(frame.page) {
            return;
        }
        let page = frame.page;
        let previous = self.last_frame.map(|anchor| anchor.page);
        let changed = previous != Some(page);
        if previous == Some(PageId::Shop) {
            self.shop.observe_detail(frame);
            if page == PageId::Removal {
                self.shop.observe_removal_entry();
            }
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
        needs.declaration_opportunity = observation.declaration_opportunity;
        needs.no_preset_removal = observation.shop.removal_stopped(&cfg.shop);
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
        if self.event_is_ready(ctx) {
            self.events.observe_transition(ctx, &observation.event);
        }
        self.decide_observed(ctx, cfg, observation, ledger)
    }

    /// Main loop entry after observe() has applied transitions on this frame.
    pub(crate) fn decide_observed(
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
            if observation.shop.refresh_modal.is_some() {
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
                config.remove_remaining = if observation.shop.removal_stopped(&cfg.shop) {
                    0
                } else {
                    quotas.remove.min(u64::from(u16::MAX)) as u16
                };
                config.copy_remaining = quotas.copy.min(u64::from(u16::MAX)) as u16;
                config.equipment_targets.extend(
                    ledger
                        .event_equipment_targets(config.s3_event_gear_first)
                        .map(|(name, rank)| (name.clone(), rank)),
                );
                config.s3_declaration_before_engraving = config.s3_event_gear_first && {
                    let required_engraving = ledger
                        .item(GoalKind::Engraving)
                        .is_some_and(|item| item.required_remaining() > 0);
                    observation.event.declaration_equipment.iter().any(|name| {
                        config.equipment_targets.contains_key(name)
                            && GearSlot::ALL.into_iter().any(|slot| {
                                crate::season_s3::event_gear(slot, name)
                                    && (!required_engraving
                                        || ledger
                                            .item(GoalKind::Gear(slot))
                                            .is_some_and(|item| item.required_remaining() > 0))
                            })
                    })
                };
                self.events
                    .decide_observed(ctx, &config, &observation.event)
            }
            PageId::Shop => {
                let mut config = cfg.shop;
                config.neutral_target = observation
                    .card_demand
                    .map_or(ledger.wants(GoalKind::Card, None), |card| {
                        card.ordinary.wanted
                    });
                config.desire_target &= ledger.wants(GoalKind::Desire, None);
                config.gear_target = ledger.needs_gear();
                config.gear_complete = !config.gear_target;
                config.engraving_target = ledger.wants(GoalKind::Engraving, None);
                config.farming_needs_engraving &= config.engraving_target;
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
                // Local route fallback can lose the node type. On an actual shop
                // return, still allow the specific gold template to prove a pickup.
                view.gold_ready |= view.returned_from_shop
                    && self
                        .safety
                        .shop_arrival()
                        .is_none_or(|arrival| arrival.before_boss);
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
    let memory = ledger
        .item(GoalKind::Memory)
        .filter(|item| !item.unavailable());
    let quotas = ledger.quota_remaining();
    let gear = GearSlot::ALL.map(|slot| gear_demand(ledger, profiles, slot, progress));
    RouteNeeds {
        card_train: card,
        card_shop: card,
        gear,
        engraving: if ledger.engraving_route_targets().is_empty() {
            Demand::default()
        } else {
            demand(GoalKind::Engraving)
        },
        mask: demand(GoalKind::Mask),
        mask_engraving: demand(GoalKind::MaskEngraving),
        memory: memory.map_or(Demand::default(), |item| Demand {
            wanted: item.remaining() > 0 || ledger.memory_upgrade_pending(),
            required: item.required_remaining() > 0
                || ledger.memory_upgrade_pending() && item.required(),
        }),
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
            .is_some_and(|item| item.accepted().iter().any(|name| profiles.matches(name, w)))
    };
    let named = |w: &str| need.accepted.iter().any(|name| profiles.matches(name, w));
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
        needs_slot: ledger.mark_reserved(slot),
    }
}

#[test]
fn r09_empty_removal_preset_changes_route_and_event_but_not_the_ledger() {
    use crate::{
        EventQuotas, FrameSnapshot, GoalActor, GoalConfig, GoalSection, InputCommand, LogicalPoint,
        route_events::{EventIdentity, EventOption, RewardKind},
        route_map::route_weights,
    };
    for (enabled, empty, copy) in [
        (true, false, 0),
        (true, true, 0),
        (false, true, 0),
        (true, true, 1),
    ] {
        let quotas = EventQuotas { remove: 1, copy };
        let ledger = GoalLedger::new(GoalConfig {
            actor: GoalActor::Top,
            section: GoalSection::FullFlow,
            opening_chapter: false,
            linked_s3: false,
            quotas,
            targets: vec![],
        });
        let mut routes = Routes::default();
        let mut cfg = RouteConfig::default();
        cfg.shop.skip_removal_without_preset = enabled;
        cfg.event.enabled = true;
        cfg.event.smart = true;
        let mut obs = RouteObservation::default();
        obs.shop.no_removal_preset = empty;
        let stopped = enabled && empty;
        let needs = routes.route_needs(&cfg, &obs, &ledger);
        let weights = route_weights(&needs, &cfg.map, false).0;
        assert_eq!(weights[2] > weights[4], !stopped || copy > 0);
        cfg.map.route_order = vec![RouteNode::Shop, RouteNode::Event];
        let custom = route_weights(&needs, &cfg.map, false).0;
        assert!(custom[4] > custom[2]);
        obs.event.identity = EventIdentity::Verified;
        obs.event.stage = Some("test".into());
        obs.event.event_id = Some("test".into());
        for (key, kind) in [
            ("remove", RewardKind::Remove),
            ("credits", RewardKind::Credits),
        ] {
            let mut option = EventOption {
                key: key.into(),
                available: Some(true),
                ..Default::default()
            };
            option.direct.kinds.push(kind);
            option.direct.remove = u16::from(kind == RewardKind::Remove);
            obs.event.options.push(option);
        }
        let ctx = RuleContext {
            frame: FrameSnapshot {
                subtype: Some(2),
                ..FrameSnapshot::known(1, PageId::Event)
            },
            visit: PageVisit(1),
            now_ms: 1000,
            has_suspended: false,
        };
        let Some(RuleDecision::Offer(a)) = routes.decide(&ctx, &cfg, &obs, &ledger) else {
            panic!("missing event choice")
        };
        assert_eq!(
            a.input_command(),
            &InputCommand::Tap(LogicalPoint::new(if stopped { 807 } else { 472 }, 575))
        );
        assert_eq!(ledger.quota_remaining(), quotas);
    }
}
