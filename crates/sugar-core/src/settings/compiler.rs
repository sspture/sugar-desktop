use serde_json::Value;
use sugar_assets::Asset;

use crate::{
    DestinyEntry, DestinyName, DestinyScoring, EngineConfig, EventQuotas, GearChoice, GearQuality,
    GearSlot, GoalActor, GoalConfig, GoalKind, GoalName, GoalSection, GoalTarget, MarkKind,
    MemoryIdentity, Performance, RunMode, Watchdog,
    codex_affixes::{AffixExclusions, AffixFamily as RuntimeAffix},
    codex_entry::{CodexConfig, CodexCurrency, CodexMap, CodexSlot, CodexTarget},
    entry::{
        Chapter, EntryConfig, ReconnectPolicy, RegisteredFormation, SeasonDifficulty, TeamMode,
    },
    power_handlers::PowerConfig,
    reward_cards::CardsConfig,
    reward_equipment::EquipmentConfig,
    reward_handlers::RecipientConfig,
    round::{RoundConfig, SeasonRunCohort},
    route_events::{EventConfig, EventOptionId, EventStageId, OpeningPolicy, RewardKind},
    route_handlers::{GearRouteProfile, GearRouteProfiles, RouteConfig},
    route_map::{FloorProgress, MapConfig, RouteNode, RouteOrderMode},
    route_safety::SafetyConfig,
    route_shop::ShopConfig,
    rules_common::{ClinicMode, CommonConfig},
    season_s1::S1Config,
    season_s3::{
        S3Config, S3Gate, S3RouteStyle, S3ServiceTiming, S3ShopOrder, S3Stage as RuntimeStage,
    },
    season_s4::{DesireKind, DesireTarget, S4Config},
    season_s5::{BossId, BossPreference, S5Config},
    seasons::{Season, SeasonConfig},
};

use super::{
    AffixFamily, CollectionTarget, ControlValues, DesireType, EQUIP, EventPriority, GoalAction,
    Locale, OpeningEvent, Result, RewardOrder, S3RouteMode, S3Stage, SavedBoss, ServiceTiming,
    SettingsCatalog, SettingsError, ShopOrder, StageStyle, SugarSettings, desire_type, row_name,
    table,
};

#[derive(Clone, Debug)]
pub struct CompiledSettings {
    pub engine: EngineConfig,
    pub round: RoundConfig,
    pub goals: GoalConfig,
    pub effective_season: Option<u8>,
    pub event_season: Option<u8>,
    pub locale: Locale,
    pub collecting: bool,
    pub map: Option<String>,
    pub precision_index: u8,
    pub detect_rotation_live: bool,
    pub save_cleared_runs: bool,
}

struct ChapterSettings<'a> {
    season_chapter: bool,
    effective: Option<u8>,
    event_season: Option<u8>,
    map: Option<&'a str>,
}

impl SugarSettings {
    pub fn compile(
        &self,
        catalog: &SettingsCatalog<'_>,
        allow_collection: bool,
    ) -> Result<CompiledSettings> {
        let controls = self.controls();
        let run = self.run();
        let chapter = self.chapter(catalog);
        let (mode, minimum) = if chapter.season_chapter {
            ("赛季", run.season_entry_minimum_pt)
        } else {
            ("零式法典", run.codex_entry_minimum_pt)
        };
        if !matches!(minimum, 0 | 130 | 140 | 150 | 160 | 170) {
            return Err(SettingsError::MinimumPt(mode, minimum));
        }
        let collecting = allow_collection && run.collection_mode;
        let auto_character = run.auto_character.filter(|_| !collecting);
        let registered_formation = auto_character
            .and_then(|target| RegisteredFormation::new(run.formation_members, target));
        let actor =
            registered_formation.map_or_else(|| actor(controls), RegisteredFormation::actor);
        let collect_events =
            collecting && run.collection_targets.contains(&CollectionTarget::Events);
        let collect_equipment = collecting
            && run
                .collection_targets
                .contains(&CollectionTarget::Equipment);
        let mut targets = Vec::new();

        if !collecting && controls.flag(3) {
            let name = catalog.primary_card(controls)?;
            let count = u32::from(controls.index(6)) + 1;
            let required = controls.index(4) == 1;
            if run.neutral_card_goals.is_empty() {
                targets.push(GoalTarget::collection(
                    GoalKind::Card,
                    name,
                    vec![name.into()],
                    count,
                    required,
                ));
            } else {
                let mut cards = vec![(name.into(), count, required)];
                cards.extend(run.neutral_card_goals.iter().map(|card| {
                    (
                        card.name.as_str().into(),
                        u32::from(card.count),
                        card.required,
                    )
                }));
                if let Some(target) = GoalTarget::cards(&cards) {
                    targets.push(target);
                }
            }
        }
        let mut strict_octopus = false;
        let mut any_octopus = false;
        for (index, (slot, fields)) in GearSlot::ALL.into_iter().zip(EQUIP).enumerate() {
            if collecting || !controls.flag(fields.enabled) {
                continue;
            }
            let required = controls.index(fields.strict) == 1;
            let choices = gear_choices(catalog, index, self.equipment().by_slot(slot))?;
            let has_octopus = choices.iter().any(|choice| octopus(choice.name.as_str()));
            strict_octopus |= required && has_octopus;
            any_octopus |= has_octopus;
            targets.push(
                GoalTarget::gear_priorities(slot, required, choices)
                    .map_err(|_| SettingsError::Invalid("gear targets"))?,
            );
        }
        let active = self.season_run_cohort(
            catalog,
            chapter.effective,
            collecting,
            any_octopus,
            strict_octopus,
        )?;
        targets.extend(active.targets.iter().cloned());
        let season_cohorts = if chapter.season_chapter {
            Vec::new()
        } else {
            [None, Some(1), Some(3), Some(4), Some(5)]
                .into_iter()
                .map(|element| {
                    if element == chapter.effective {
                        Ok(active.clone())
                    } else {
                        self.season_run_cohort(
                            catalog,
                            element,
                            collecting,
                            any_octopus,
                            strict_octopus,
                        )
                    }
                })
                .collect::<Result<_>>()?
        };
        let continue_after = collecting || run.continue_after_qualified;
        let common = CommonConfig {
            debug: run.debug,
            reconnect: true,
            clinic: if controls.index(27) == 2 {
                ClinicMode::Gold
            } else {
                ClinicMode::Disabled
            },
            extra_reward: run.claim_extra_rewards && !collecting,
            save_cleared_runs: run.save_cleared_runs && !collecting,
            ..Default::default()
        };
        let entry = EntryConfig {
            auto_character,
            formation_slot: run.cultivation_slot(),
            registered_formation,
            enabled: true,
            chapter: if chapter.season_chapter {
                Chapter::Season
            } else {
                Chapter::Zero
            },
            mode: if controls.index(24) == 0 {
                TeamMode::Normal
            } else {
                TeamMode::Nightmare
            },
            reconnect: ReconnectPolicy::Immediate,
            difficulty: if self.season.use_current_difficulty {
                SeasonDifficulty::Current
            } else {
                SeasonDifficulty::Index(controls.index(23))
            },
            continue_after_goal: continue_after,
            ..Default::default()
        };
        let profiles = route_profiles(catalog);
        let aliases = profiles.aliases.clone();
        let general_priority = if collecting {
            if collect_events {
                routes(&[7, 2, 4, 3, 0, 5, 1, 6])
            } else {
                routes(&[4, 7, 2, 3, 0, 5, 1, 6])
            }
        } else {
            routes(&run.route_priority)
        };
        let reward_order = if collecting {
            [
                EventPriority::Credits,
                EventPriority::Flash,
                EventPriority::Copy,
                EventPriority::Reflash,
                EventPriority::Remove,
            ]
        } else {
            self.event_reward_priority
        };
        let route_config = RouteConfig {
            map: MapConfig {
                farming: true,
                route_order: general_priority,
                general_weights: run.route_weights,
                season_weights: std::array::from_fn(|index| {
                    self.season.route_weights.get(&(index as u8 + 1)).copied()
                }),
                route_element: chapter.event_season,
                use_saved_order: true,
                collection: collecting,
                capture_event_titles: collect_events
                    || run.action_evidence && run.event_evidence.unwrap_or(true),
                debug: run.debug,
                ..Default::default()
            },
            event: EventConfig {
                enabled: true,
                debug: run.debug,
                collecting: collect_events,
                declare_battle: self.event_combat && !collecting,
                opening_policy: match run.opening_event {
                    OpeningEvent::Auto => OpeningPolicy::Auto,
                    OpeningEvent::First => OpeningPolicy::First,
                    OpeningEvent::RemoveTwo => OpeningPolicy::RemoveTwo,
                    OpeningEvent::NeutralCard => OpeningPolicy::NeutralCard,
                },
                smart: run.event_remove_goal != 0 || run.event_copy_goal != 0,
                remove_remaining: run.event_remove_goal.min(u16::MAX.into()) as u16,
                copy_remaining: run.event_copy_goal.min(u16::MAX.into()) as u16,
                preferred: if collecting {
                    Default::default()
                } else {
                    self.event_preferences
                        .iter()
                        .map(|(event, options)| {
                            (
                                EventStageId::from(event.as_str()),
                                options
                                    .iter()
                                    .map(|id| EventOptionId::from(id.as_str()))
                                    .collect(),
                            )
                        })
                        .collect()
                },
                reward_order: Some(reward_order.into_iter().map(reward).collect()),
                ..Default::default()
            },
            shop: ShopConfig {
                enabled: true,
                debug: run.debug,
                removal_allowed: true,
                skip_removal_without_preset: run.skip_removal_when_no_preset,
                removal_minimum: run
                    .shop_removal_limit
                    .then_some(saturating_currency(run.shop_removal_minimum)),
                refresh_minimum: run
                    .shop_refresh_limit
                    .then_some(saturating_currency(run.shop_refresh_minimum)),
                neutral_target: !collecting && controls.flag(3),
                gear_target: !collecting && EQUIP.iter().any(|slot| controls.flag(slot.enabled)),
                ..Default::default()
            },
            safety: SafetyConfig {
                enabled: true,
                debug: run.debug,
                collecting,
                collect_equipment,
                prefer_meditation: run.safe_meditation,
                meditation_minimum: saturating_currency(run.meditation_minimum),
                train: !collecting && controls.flag(3),
            },
            gear_profiles: profiles,
            ..Default::default()
        };
        let cards = CardsConfig {
            enabled: true,
            debug: run.debug,
            actor: Some(actor),
            destiny_scoring: Some(destiny(catalog)?),
            destiny_priority: run
                .destiny_priority
                .iter()
                .map(|name| DestinyName::from(name.as_str()))
                .collect(),
            skip_after_no_removal_preset: run.skip_removal_when_no_preset,
            taboo: None,
        };
        let equipment = EquipmentConfig {
            actor,
            enabled: true,
            debug: run.debug,
            supplemental: controls.index(44) == 1,
            octopus_retry: run.octopus_retry && !collecting,
            aliases,
            ..Default::default()
        };
        let recipient = RecipientConfig {
            actor,
            enabled: true,
            debug: run.debug,
            taboo: None,
            desire_target: None,
        };
        let power = PowerConfig {
            collecting,
            debug: run.debug,
            actor: Some(actor),
            ..Default::default()
        };
        let goals = GoalConfig {
            actor,
            section: active.section,
            opening_chapter: chapter.season_chapter,
            linked_s3: active.s3_linked,
            targets,
            quotas: EventQuotas {
                remove: run.event_remove_goal,
                copy: run.event_copy_goal,
            },
        };
        let engine = EngineConfig {
            mode: if run.debug {
                RunMode::Debug
            } else {
                RunMode::Formal
            },
            performance: match controls.index(37) {
                0 => Performance::Fast,
                1 => Performance::Normal,
                _ => Performance::Slow,
            },
            watchdog: if !controls.flag(28) {
                Watchdog::Disabled
            } else if controls.index(29) == 2 {
                Watchdog::ObserveOnly
            } else {
                Watchdog::Recover
            },
            delay_multiplier: controls.index(33),
        };
        let mut round = RoundConfig {
            combat: Default::default(),
            entered_codex: None,
            disable_route_survey: false,
            neutral: catalog.neutral.clone(),
            neutral_event_map: chapter.map.map(str::to_owned),
            neutral_event_season: chapter.event_season,
            neutral_season: chapter.effective,
            common,
            routes: route_config,
            cards,
            equipment,
            recipient,
            power,
            entry,
            codex: self.codex(catalog, &chapter),
            season: self.season_config(&chapter, actor, collecting),
            octopus: crate::octopus::OctopusConfig {
                retry_missed_target: run.octopus_retry && !collecting,
                retry_missing_first_floor: run.octopus_missing_first_floor && !collecting,
                pause_on_target: run.octopus_pause_on_target && !collecting,
                exit: run.octopus_exit_mode,
            },
            season_cohorts,
        };
        active.apply(&mut round);
        Ok(CompiledSettings {
            engine,
            round,
            goals,
            effective_season: chapter.effective,
            event_season: chapter.event_season,
            locale: run.recognition_locale,
            collecting,
            map: chapter.map.map(str::to_owned),
            precision_index: controls.index(32),
            detect_rotation_live: controls.index(36) == 1,
            save_cleared_runs: run.save_cleared_runs && !collecting,
        })
    }

    fn season_run_cohort(
        &self,
        catalog: &SettingsCatalog<'_>,
        element: Option<u8>,
        collecting: bool,
        any_octopus: bool,
        strict_octopus: bool,
    ) -> Result<SeasonRunCohort> {
        let controls = self.controls();
        let run = self.run();
        let season = self.season();
        let mut targets = Vec::new();
        let targets_for_season = season.target_enabled.as_ref();
        let active_power = |enabled: fn(&super::TargetEnabled) -> bool| {
            targets_for_season.map_or(element == Some(season.season) && controls.flag(20), enabled)
        };
        let engraving = !collecting
            && element == Some(3)
            && targets_for_season.map_or(season.season == 3 && controls.flag(17), |targets| {
                targets.engraving
            })
            && season.s3.gear.iter().any(|name| !name.is_empty());
        let mask = !collecting
            && element == Some(3)
            && active_power(|targets| targets.mask)
            && !season.s3.mask.is_empty();
        let memory = !collecting && element == Some(5) && active_power(|targets| targets.memory);
        let strict_marks = engraving
            && add_marks(
                &mut targets,
                MarkKind::Equipment,
                "装备刻印",
                &season.s3.gear,
                season.s3.gear_strict,
            );
        let mask_has_marks = mask && season.s3.marks.iter().any(|mark| !mark.is_empty());
        let strict_mask_marks = if mask {
            let name = season.s3.mask.as_str();
            targets.push(GoalTarget::collection(
                GoalKind::Mask,
                name,
                vec![name.into()],
                1,
                season.mask_strict,
            ));
            add_marks(
                &mut targets,
                MarkKind::Mask,
                "面具刻印",
                &season.s3.marks,
                season.s3.mark_strict,
            )
        } else {
            false
        };
        if memory {
            let name = table(catalog.reference, "卡厄思赛季力量集")?
                .get(usize::from(season.memory))
                .and_then(row_name)
                .ok_or(SettingsError::Asset("season memory target"))?;
            let identity = match season.memory {
                17 | 18 => MemoryIdentity::Target,
                19 => MemoryIdentity::AnyOf(vec!["约定".into()]),
                6..=13 => MemoryIdentity::AnyOf(vec![
                    [
                        "压抑",
                        "王国",
                        "金色",
                        "渴望",
                        "女子",
                        "贪婪",
                        "万花筒",
                        "埋怨",
                    ][usize::from(season.memory - 6)]
                    .into(),
                ]),
                _ => MemoryIdentity::Unrestricted,
            };
            targets.push(GoalTarget::memory(name, season.memory_strict, identity));
        }
        let desire = if collecting || element != Some(4) {
            None
        } else {
            season.desire_cards.first().and_then(|name| {
                let base = desire_type(name)?;
                let display = if season.desire_inheritance.is_empty() {
                    name.clone()
                } else {
                    let attributes = std::iter::once(base)
                        .chain(season.desire_inheritance.iter().copied())
                        .map(|kind| kind.label())
                        .collect::<Vec<_>>()
                        .join(" / ");
                    format!("{name} · {attributes}")
                };
                let name: GoalName = name.as_str().into();
                targets.push(GoalTarget::collection(
                    GoalKind::Desire,
                    display,
                    vec![name.clone()],
                    1,
                    false,
                ));
                Some(name)
            })
        };

        let season3 = element == Some(3);
        let linked_s3 = season3 && !collecting && (engraving || mask || any_octopus);
        let configured_section = section(controls.index(25));
        let full_s3 = linked_s3
            && (strict_marks
                || mask && (season.mask_strict || strict_mask_marks)
                || strict_octopus);
        let end = if collecting || full_s3 {
            GoalSection::FullFlow
        } else {
            configured_section
        };
        let route_end = end
            .checkpoint()
            .and_then(|point| floor_from_tenths((point * 10.0).round() as u8));
        Ok(SeasonRunCohort {
            season: element.map_or(Season::Unspecified, Season::from_element),
            filter_free_map: full_s3
                && (!run.codex_affix_exclusions.is_empty()
                    || !run.codex_affix_requirements.is_empty()
                    || run.codex_entry_minimum_pt != 0),
            section: end,
            targets,
            s3_linked: linked_s3,
            engraving,
            mask,
            mask_marks: mask_has_marks,
            memory,
            collect_masks: collecting
                && season3
                && run
                    .collection_targets
                    .contains(&CollectionTarget::Equipment),
            prefer_engraving: season3 && !collecting && season.engraving_events_first,
            shop_gear_first: linked_s3
                && (season.s3.simple_mode
                    || season.s3.route_mode == S3RouteMode::Efficiency
                    || season.s3.policy.shop_order == ShopOrder::Gear
                    || season.s3.policy.shop_order == ShopOrder::Strict && strict_marks),
            desire,
            route_order: element
                .and_then(|season| self.season.route_priority.get(&season))
                .map_or_else(Vec::new, |order| routes(order)),
            route_order_mode: if collecting {
                RouteOrderMode::General
            } else if season3
                && (season.s3.simple_mode || season.s3.route_mode == S3RouteMode::Custom)
            {
                RouteOrderMode::SeasonCustom
            } else {
                RouteOrderMode::GeneralOrSeasonal
            },
            route_end,
            requires_storage: end == GoalSection::FullFlow
                && (controls.index(26) == 0 || run.auto_character.is_some())
                && !collecting,
        })
    }

    fn chapter<'a>(&self, catalog: &'a SettingsCatalog<'_>) -> ChapterSettings<'a> {
        let values = self.controls();
        let settings = self.season();
        if values.index(22) == 0 {
            return ChapterSettings {
                season_chapter: true,
                effective: Some(5),
                event_season: Some(5),
                map: None,
            };
        }
        let target = values.index(40);
        let entry = catalog.assets.entry();
        let map = target
            .checked_sub(1)
            .and_then(|index| entry.maps.get(usize::from(index)));
        let user_element = values.index(42);
        let element = if let Some(map) = map {
            if map["season"].as_bool() == Some(true) {
                map["element"].as_u64().map(|value| value as u8)
            } else {
                Some(user_element)
            }
        } else if target == 10 && !settings.use_remembered_attribute {
            Some(user_element)
        } else {
            None
        };
        let effective = match element {
            Some(index) => Some(index).filter(|value| (3..=5).contains(value)),
            None => Some(settings.codex_season.unwrap_or(settings.season)),
        };
        ChapterSettings {
            season_chapter: false,
            effective,
            event_season: element.filter(|&element| element != 0).or(effective),
            map: map.and_then(|map| map["name"].as_str()),
        }
    }

    fn codex(&self, catalog: &SettingsCatalog<'_>, chapter: &ChapterSettings<'_>) -> CodexConfig {
        let values = self.controls();
        let run = self.run();
        let maps = catalog
            .assets
            .entry()
            .maps
            .iter()
            .filter_map(|row| {
                Some(CodexMap {
                    name: row["name"].as_str()?.to_owned(),
                    fixed_element: row["element"].as_u64().map(|value| value as u8),
                })
            })
            .collect();
        let zero_chapter = !chapter.season_chapter;
        let target = match values.index(40) {
            0 => CodexTarget::Unconfigured,
            10 => CodexTarget::Remembered {
                element: (!self.season.use_remembered_attribute).then(|| values.index(42)),
            },
            index => CodexTarget::Map(index),
        };
        let affix_thresholds = |values: &std::collections::BTreeMap<AffixFamily, u8>| {
            AffixExclusions::new(values.iter().map(|(&family, &level)| {
                let kind = match family {
                    AffixFamily::Tyrant => RuntimeAffix::Tyrant,
                    AffixFamily::Elite => RuntimeAffix::Elite,
                    AffixFamily::Disease => RuntimeAffix::Disease,
                    AffixFamily::Loss => RuntimeAffix::Loss,
                    AffixFamily::Decay => RuntimeAffix::Decay,
                    AffixFamily::Rage => RuntimeAffix::Rage,
                    AffixFamily::Armor => RuntimeAffix::Armor,
                    AffixFamily::Revenge => RuntimeAffix::Revenge,
                    AffixFamily::Careless => RuntimeAffix::Careless,
                    AffixFamily::Anxiety => RuntimeAffix::Anxiety,
                };
                (kind, level)
            }))
        };
        CodexConfig {
            enabled: true,
            zero_chapter,
            debug: run.debug,
            currency: if values.index(43) == 0 {
                CodexCurrency::Gold
            } else {
                CodexCurrency::Orb
            },
            slot: match (zero_chapter, values.index(23)) {
                (true, slot @ 0..=2) => CodexSlot::Fixed(slot),
                _ => CodexSlot::Current,
            },
            target,
            regular_element: values.index(42),
            maps,
            filter_free_map: false, // Applied with the active season cohort.
            codex_exclusions: affix_thresholds(&run.codex_affix_exclusions),
            codex_minimum_pt: run.codex_entry_minimum_pt,
            season_minimum_pt: run.season_entry_minimum_pt,
            codex_requirements: affix_thresholds(&run.codex_affix_requirements),
            season_exclusions: affix_thresholds(&run.season_affix_exclusions),
            season_requirements: affix_thresholds(&run.season_affix_requirements),
        }
    }

    fn season_config(
        &self,
        chapter: &ChapterSettings<'_>,
        actor: GoalActor,
        collecting: bool,
    ) -> SeasonConfig {
        let options = self.season();
        let run = self.run();
        let saved = &options.s3;
        let policy = &saved.policy;
        let simple = saved.simple_mode;
        let efficiency = !simple && saved.route_mode == S3RouteMode::Efficiency;
        let runtime_stage = |stage| match stage {
            S3Stage::PrepareOctopus => RuntimeStage::PrepareOctopus,
            S3Stage::HuntOctopus => RuntimeStage::HuntOctopus,
            S3Stage::ShopAndHunt => RuntimeStage::ShopAndHunt,
            S3Stage::Engraving => RuntimeStage::Engraving,
            S3Stage::Mask => RuntimeStage::Mask,
            S3Stage::Finish => RuntimeStage::Finish,
        };
        let timing = |timing| match timing {
            ServiceTiming::Normal => S3ServiceTiming::Always,
            ServiceTiming::AfterWaypoint => S3ServiceTiming::AfterSecondWaypoint,
            ServiceTiming::Off => S3ServiceTiming::Disabled,
        };
        let gate = |minimum: i8| match minimum {
            -1 => S3Gate::Automatic,
            0 => S3Gate::Disabled,
            value => S3Gate::Minimum(value as u8),
        };
        let kind = |saved: DesireType| {
            DesireKind::from_catalog(saved.label()).expect("pinned desire type")
        };
        let target = match options
            .desire_cards
            .first()
            .and_then(|name| Some((name, desire_type(name)?)))
        {
            Some((name, base)) if !options.desire_inheritance.is_empty() => {
                DesireTarget::Composition {
                    name: name.as_str().into(),
                    attributes: std::iter::once(base)
                        .chain(options.desire_inheritance.iter().copied())
                        .map(kind)
                        .collect(),
                    base_first: options.desire_base_first,
                }
            }
            Some((name, base)) => DesireTarget::Named {
                name: name.as_str().into(),
                kind: kind(base),
            },
            None if options.desire_types.is_empty() => DesireTarget::None,
            None => DesireTarget::Types(options.desire_types.iter().copied().map(kind).collect()),
        };
        SeasonConfig {
            season: chapter
                .effective
                .map_or(Season::Unspecified, Season::from_element),
            event_season: chapter
                .event_season
                .map_or(Season::Unspecified, Season::from_element),
            farming: true,
            debug: run.debug,
            collecting,
            // v3-111 retained S1 target settings for the development build only.
            s1: S1Config::default(),
            s3: S3Config {
                route_style: if simple {
                    S3RouteStyle::Fixed
                } else if efficiency {
                    S3RouteStyle::Efficiency
                } else if policy.route_style == StageStyle::Stages {
                    S3RouteStyle::Stages
                } else {
                    S3RouteStyle::Fixed
                },
                route_order: options
                    .route_priority
                    .get(&3)
                    .map_or_else(Vec::new, |order| routes(order)),
                stage_routes: if simple {
                    Default::default()
                } else {
                    policy
                        .stage_routes
                        .iter()
                        .map(|(&stage, order)| (runtime_stage(stage), routes(order)))
                        .collect()
                },
                stage_weights: if simple {
                    Default::default()
                } else {
                    policy
                        .stage_weights
                        .iter()
                        .map(|(&stage, weights)| (runtime_stage(stage), *weights))
                        .collect()
                },
                target_reward_priority: !simple && policy.reward_priority == RewardOrder::Target,
                gear_first: if simple || efficiency {
                    S3ShopOrder::Equipment
                } else {
                    match policy.shop_order {
                        ShopOrder::Removal => S3ShopOrder::Removal,
                        ShopOrder::Strict => S3ShopOrder::Strict,
                        ShopOrder::Gear => S3ShopOrder::Equipment,
                    }
                },
                removal: if simple || efficiency {
                    S3ServiceTiming::AfterSecondWaypoint
                } else {
                    timing(policy.shop_removal_timing)
                },
                meditation: if simple || efficiency {
                    S3ServiceTiming::AfterSecondWaypoint
                } else {
                    timing(policy.meditation_timing)
                },
                first_floor_gate: if simple || efficiency {
                    S3Gate::Automatic
                } else {
                    gate(policy.floor1_minimum)
                },
                waypoint_gate: if simple || efficiency {
                    S3Gate::Automatic
                } else {
                    gate(policy.waypoint2_minimum)
                },
                waypoint_octopus_exception: simple || policy.waypoint2_octopus_exception,
                pause_after_qualified: saved.on_goal == GoalAction::Pause,
                prefer_engraving_events: options.engraving_events_first && !collecting,
                opening_messenger_first: simple || efficiency || policy.opening_messenger_first,
            },
            s4: S4Config {
                actor: Some(actor),
                target,
                survival_collection: collecting,
                slow_frames: self.controls.index(37) == 2,
            },
            s5: S5Config {
                pause_qualified_final_shop: options.s5_pause_qualified_final_shop && !collecting,
                boss: match options.s5_boss {
                    SavedBoss::Auto => BossPreference::Auto,
                    SavedBoss::JudgmentSeraph => BossPreference::Named(BossId::JudgmentSeraph),
                    SavedBoss::Valteloti => BossPreference::Named(BossId::Valteloti),
                },
            },
        }
    }
}

fn actor(values: &ControlValues) -> GoalActor {
    [GoalActor::Top, GoalActor::Middle, GoalActor::Bottom][usize::from(values.index(2))]
}
fn section(value: u8) -> GoalSection {
    [
        GoalSection::FirstWaypoint,
        GoalSection::FirstFloorShop,
        GoalSection::FirstBoss,
        GoalSection::SecondWaypoint,
        GoalSection::SecondFloorShop,
        GoalSection::SecondBoss,
        GoalSection::FullFlow,
    ][usize::from(value)]
}
fn floor_from_tenths(value: u8) -> Option<FloorProgress> {
    Some(match value {
        10 => FloorProgress::First,
        19 => FloorProgress::BeforeFirstBoss,
        20 => FloorProgress::Second,
        30 => FloorProgress::Third,
        39 => FloorProgress::BeforeFinalBoss,
        40 => FloorProgress::Finished,
        _ => return None,
    })
}
fn routes(order: &[u8]) -> Vec<RouteNode> {
    order
        .iter()
        .filter_map(|index| RouteNode::from_value(index + 1))
        .collect()
}
fn saturating_currency(amount: u64) -> u32 {
    amount.min(u32::MAX.into()) as u32
}
fn reward(priority: EventPriority) -> RewardKind {
    match priority {
        EventPriority::Copy => RewardKind::Copy,
        EventPriority::Remove => RewardKind::Remove,
        EventPriority::Credits => RewardKind::Credits,
        EventPriority::Flash => RewardKind::Flash,
        EventPriority::Reflash => RewardKind::Reflash,
    }
}
fn octopus(name: &str) -> bool {
    matches!(
        name,
        "混沌之识" | "乱世之触" | "怪异之壳" | "灾难之像" | "随机之球" | "乱数球体" | "错乱之骰"
    )
}

fn add_marks<const N: usize>(
    targets: &mut Vec<GoalTarget>,
    kind: MarkKind,
    label: &str,
    names: &[String; N],
    flags: [bool; N],
) -> bool {
    let mut strict = Vec::new();
    let mut preferred = Vec::new();
    for (name, required) in names.iter().zip(flags).filter(|(name, _)| !name.is_empty()) {
        if required {
            strict.push(GoalName::from(name.as_str()));
        } else {
            preferred.push(GoalName::from(name.as_str()));
        }
    }
    let required = !strict.is_empty();
    if let Some(goal) = GoalTarget::strict_marks(kind, label, strict, preferred) {
        targets.push(goal);
    }
    required
}

fn gear_choices(
    catalog: &SettingsCatalog<'_>,
    slot: usize,
    names: &[String],
) -> Result<Vec<GearChoice>> {
    let items = catalog.equipment(slot)?["items"]
        .as_array()
        .ok_or(SettingsError::Asset("equipment choices"))?;
    names
        .iter()
        .map(|name| {
            let row = items
                .iter()
                .find(|row| row["id"] == *name)
                .ok_or(SettingsError::Asset("equipment choice"))?;
            let quality = match row["rarity"].as_str() {
                Some("普通") => Some(GearQuality::Common),
                Some("稀有") => Some(GearQuality::Rare),
                Some("传说") => Some(GearQuality::Legendary),
                Some("神话") => Some(GearQuality::Mythic),
                Some(_) => Some(GearQuality::Other),
                None => None,
            };
            Ok(GearChoice {
                name: name.as_str().into(),
                display_name: row["name"].as_str().unwrap_or(name).to_owned(),
                quality,
            })
        })
        .collect()
}

fn route_profiles(catalog: &SettingsCatalog<'_>) -> GearRouteProfiles {
    let mut profiles = GearRouteProfiles::default();
    if let Some(Asset::Objects(objects)) = catalog.assets.entries.get("object_data.json") {
        profiles.aliases.extend(
            objects
                .aliases
                .iter()
                .filter_map(|(name, alias)| Some((name.as_str().into(), alias.as_str()?.into()))),
        );
    }
    let floor = |value: &Value| {
        value
            .as_f64()
            .and_then(|floor| floor_from_tenths((floor * 10.0).round() as u8))
    };
    for (name, slot) in ["weapon", "armor", "accessory"]
        .into_iter()
        .zip(GearSlot::ALL)
    {
        if let Some(items) = catalog
            .assets
            .routes()
            .profiles
            .get(name)
            .and_then(Value::as_object)
        {
            profiles.items.extend(items.iter().map(|(name, row)| {
                (
                    (slot, name.as_str().into()),
                    GearRouteProfile {
                        start: floor(&row["start"]),
                        finish: floor(&row["finish"]),
                        battle: row["battle"] == true,
                        event: row["event"] == true,
                        legend: row["legend"] == true,
                        event_only: row["eventOnly"] == true,
                    },
                )
            }));
        }
    }
    profiles
}

fn destiny(catalog: &SettingsCatalog<'_>) -> Result<DestinyScoring> {
    let prices = table(catalog.reference, "命运价矩阵")?;
    let names = table(catalog.reference, "命运项矩阵")?;
    let quantities = table(catalog.reference, "命运量矩阵")?;
    if prices.len() < 2 || names.len() != quantities.len() {
        return Err(SettingsError::Asset("destiny weights"));
    }
    let row = |source: &Value| std::array::from_fn(|i| source[i].as_f64().unwrap_or(0.0));
    let entries = names
        .iter()
        .zip(quantities)
        .map(|(name, qty)| {
            Ok(DestinyEntry {
                name: row_name(name)
                    .ok_or(SettingsError::Asset("destiny name"))?
                    .into(),
                quantities: row(qty),
            })
        })
        .collect::<Result<_>>()?;
    Ok(DestinyScoring {
        prices: [row(&prices[0]), row(&prices[1])],
        entries,
    })
}
