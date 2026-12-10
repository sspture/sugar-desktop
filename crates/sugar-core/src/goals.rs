use std::collections::{BTreeMap, BTreeSet};

use crate::{FrameQuality, PageId, is_interrupt_page};

macro_rules! name_type {
    ($name:ident) => {
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }
    };
}

name_type!(GoalName);
name_type!(GoalReceiptId);
name_type!(DestinyName);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum GearSlot {
    Weapon,
    Armor,
    Accessory,
}

impl GearSlot {
    pub const ALL: [Self; 3] = [Self::Weapon, Self::Armor, Self::Accessory];
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum MaskSlot {
    First,
    Second,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GoalActor {
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum GoalKind {
    Gear(GearSlot),
    Engraving,
    Card,
    Memory,
    Mask,
    MaskEngraving,
    Desire,
    Taboo,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MarkKind {
    Equipment,
    Mask,
}

impl MarkKind {
    fn goal(self) -> GoalKind {
        match self {
            Self::Equipment => GoalKind::Engraving,
            Self::Mask => GoalKind::MaskEngraving,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GearQuality {
    Mythic,
    Legendary,
    Rare,
    Common,
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GearChoice {
    pub name: GoalName,
    pub display_name: String,
    pub quality: Option<GearQuality>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GearWear {
    pub name: GoalName,
    pub quality: Option<GearQuality>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum MemoryIdentity {
    #[default]
    Unrestricted,
    Target,
    AnyOf(Vec<GoalName>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct NamedTargets {
    pending: Vec<GoalName>,
    strict: Vec<GoalName>,
    strict_pending: Option<Vec<GoalName>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalItem {
    label: String,
    accepted: Vec<GoalName>,
    remaining: u32,
    total: u32,
    required: bool,
    unavailable: bool,
    named_targets: Option<NamedTargets>,
    priorities: Option<BTreeMap<GoalName, GearChoice>>,
    owned: Option<GearWear>,
    memory_identity: MemoryIdentity,
}

impl GoalItem {
    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn accepted(&self) -> &[GoalName] {
        &self.accepted
    }

    pub fn pending(&self) -> &[GoalName] {
        self.named_targets
            .as_ref()
            .map_or(&self.accepted, |marks| &marks.pending)
    }

    pub fn remaining(&self) -> u32 {
        self.remaining
    }

    pub fn total(&self) -> u32 {
        self.total
    }

    pub fn required(&self) -> bool {
        self.required
    }

    pub fn strict_targets(&self) -> &[GoalName] {
        if let Some(marks) = &self.named_targets {
            &marks.strict
        } else if self.required {
            &self.accepted
        } else {
            &[]
        }
    }

    pub fn strict_pending(&self) -> Option<&[GoalName]> {
        self.named_targets.as_ref()?.strict_pending.as_deref()
    }

    pub fn required_remaining(&self) -> u32 {
        if !self.required {
            return 0;
        }
        self.named_targets
            .as_ref()
            .and_then(|marks| marks.strict_pending.as_ref())
            .map_or(self.remaining, |strict| strict.len() as u32)
    }

    pub fn unavailable(&self) -> bool {
        self.unavailable
    }

    pub fn has_priorities(&self) -> bool {
        self.priorities.is_some()
    }

    pub fn owned_gear(&self) -> Option<&GearWear> {
        self.owned.as_ref()
    }

    pub fn memory_identity(&self) -> &MemoryIdentity {
        &self.memory_identity
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalTarget {
    kind: GoalKind,
    item: GoalItem,
}

impl GoalTarget {
    pub fn cards(targets: &[(GoalName, u32, bool)]) -> Option<Self> {
        let (primary, _, _) = targets.first()?;
        let mut pending = Vec::new();
        let mut strict = Vec::new();
        for (name, count, required) in targets {
            pending.extend(std::iter::repeat_n(name.clone(), *count as usize));
            if *required {
                strict.extend(std::iter::repeat_n(name.clone(), *count as usize));
            }
        }
        let mut target = Self::collection(
            GoalKind::Card,
            primary.as_str(),
            targets.iter().map(|(name, _, _)| name.clone()).collect(),
            pending.len() as u32,
            !strict.is_empty(),
        );
        target.item.named_targets = Some(NamedTargets {
            pending,
            strict_pending: Some(strict.clone()),
            strict,
        });
        Some(target)
    }

    pub fn collection(
        kind: GoalKind,
        label: impl Into<String>,
        accepted: Vec<GoalName>,
        count: u32,
        required: bool,
    ) -> Self {
        Self {
            kind,
            item: GoalItem {
                label: label.into(),
                accepted,
                remaining: count,
                total: count,
                required,
                unavailable: false,
                named_targets: None,
                priorities: None,
                owned: None,
                memory_identity: MemoryIdentity::Unrestricted,
            },
        }
    }

    pub fn gear_priorities(
        slot: GearSlot,
        required: bool,
        choices: Vec<GearChoice>,
    ) -> Result<Self, GoalError> {
        let accepted: Vec<_> = choices.iter().map(|choice| choice.name.clone()).collect();
        if !(1..=3).contains(&accepted.len())
            || accepted.iter().any(|name| name.as_str().is_empty())
            || accepted.iter().collect::<BTreeSet<_>>().len() != accepted.len()
        {
            return Err(GoalError::InvalidGearPriorities);
        }
        let label = choices
            .iter()
            .map(|choice| choice.display_name.as_str())
            .collect::<Vec<_>>()
            .join(" / ");
        let mut target = Self::collection(GoalKind::Gear(slot), label, accepted, 1, required);
        target.item.priorities = Some(
            choices
                .into_iter()
                .map(|choice| (choice.name.clone(), choice))
                .collect(),
        );
        Ok(target)
    }

    pub fn legacy_marks(
        kind: MarkKind,
        label: &str,
        accepted: Option<Vec<GoalName>>,
        count: u32,
        required: bool,
    ) -> Self {
        let accepted = accepted
            .filter(|names| !names.is_empty())
            .unwrap_or_else(|| vec![label.into(); count as usize]);
        let mut target = Self::collection(kind.goal(), label, accepted.clone(), count, required);
        target.item.named_targets = Some(NamedTargets {
            pending: accepted,
            strict: Vec::new(),
            strict_pending: None,
        });
        target
    }

    pub fn strict_marks(
        kind: MarkKind,
        label: &str,
        strict: Vec<GoalName>,
        preferred: Vec<GoalName>,
    ) -> Option<Self> {
        let strict: Vec<_> = strict
            .into_iter()
            .filter(|name| !name.as_str().is_empty())
            .collect();
        let accepted: Vec<_> = strict
            .iter()
            .cloned()
            .chain(
                preferred
                    .into_iter()
                    .filter(|name| !name.as_str().is_empty()),
            )
            .collect();
        if accepted.is_empty() {
            return None;
        }
        let count = accepted.len() as u32;
        let mut target = Self::collection(
            kind.goal(),
            label,
            accepted.clone(),
            count,
            !strict.is_empty(),
        );
        target.item.named_targets = Some(NamedTargets {
            pending: accepted,
            strict_pending: Some(strict.clone()),
            strict,
        });
        Some(target)
    }

    pub fn memory(name: impl Into<GoalName>, required: bool, identity: MemoryIdentity) -> Self {
        let name = name.into();
        let mut target = Self::collection(
            GoalKind::Memory,
            name.as_str(),
            vec![name.clone()],
            1,
            required,
        );
        target.item.memory_identity = identity;
        target
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GoalSection {
    FirstWaypoint,
    FirstFloorShop,
    FirstBoss,
    SecondWaypoint,
    SecondFloorShop,
    SecondBoss,
    #[default]
    FullFlow,
}

impl GoalSection {
    pub fn checkpoint(self) -> Option<f64> {
        match self {
            Self::FirstWaypoint => Some(1.0),
            Self::FirstFloorShop => Some(1.9),
            Self::FirstBoss => Some(2.0),
            Self::SecondWaypoint => Some(3.0),
            Self::SecondFloorShop => Some(3.9),
            Self::SecondBoss => Some(4.0),
            Self::FullFlow => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EventQuotas {
    pub remove: u64,
    pub copy: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalConfig {
    pub actor: GoalActor,
    pub section: GoalSection,
    pub opening_chapter: bool,
    pub linked_s3: bool,
    pub targets: Vec<GoalTarget>,
    pub quotas: EventQuotas,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GoalStatus {
    Running,
    Collected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GoalError {
    EmptyReceiptId,
    EmptyReceivedName,
    InvalidGearPriorities,
    InvalidCheckpoint,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GoalFact {
    Gear {
        slot: GearSlot,
        name: GoalName,
        quality: Option<GearQuality>,
        unknown: bool,
    },
    WornEquipment {
        slot: GearSlot,
        name: GoalName,
        quality: Option<GearQuality>,
        unknown: bool,
    },
    Engraving {
        slot: GearSlot,
        name: GoalName,
        in_place: bool,
    },
    Card(GoalName),
    Memory {
        name: GoalName,
        card_name: Option<GoalName>,
    },
    Mask(GoalName),
    MaskEngraving {
        slot: Option<MaskSlot>,
        name: GoalName,
    },
    Desire(GoalName),
    Taboo(GoalName),
    Remove(u32),
    Copy(u32),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalReceipt {
    pub id: GoalReceiptId,
    pub confirmed: bool,
    pub actor: Option<GoalActor>,
    pub fact: GoalFact,
}

#[derive(Debug)]
pub struct GoalNeed<'a> {
    pub item: &'a GoalItem,
    pub accepted: Vec<&'a GoalName>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GoalLedger {
    config: GoalConfig,
    items: BTreeMap<GoalKind, GoalItem>,
    receipts: BTreeSet<GoalReceiptId>,
    quotas: EventQuotas,
    worn: BTreeMap<GearSlot, GearWear>,
    slot_engravings: BTreeMap<GearSlot, GoalName>,
    cancelled_mythics: BTreeMap<GearSlot, Vec<GoalName>>,
    mask: Option<GoalName>,
    mask_engravings: BTreeMap<MaskSlot, GoalName>,
    progress_unknown: bool,
    mask_progress_unknown: bool,
    memory_upgrade_pending: bool,
    memory_upgrade_unavailable: bool,
    checkpoint: f64,
    round: u64,
}

impl GoalLedger {
    pub fn actor(&self) -> GoalActor {
        self.config.actor
    }

    pub fn new(config: GoalConfig) -> Self {
        let items: BTreeMap<_, _> = config
            .targets
            .iter()
            .map(|target| (target.kind, target.item.clone()))
            .collect();
        let memory_upgrade_pending = items.contains_key(&GoalKind::Memory);
        Self {
            quotas: config.quotas,
            config,
            items,
            receipts: BTreeSet::new(),
            worn: BTreeMap::new(),
            slot_engravings: BTreeMap::new(),
            cancelled_mythics: BTreeMap::new(),
            mask: None,
            mask_engravings: BTreeMap::new(),
            progress_unknown: false,
            mask_progress_unknown: false,
            memory_upgrade_pending,
            memory_upgrade_unavailable: false,
            checkpoint: 0.0,
            round: 1,
        }
    }

    pub fn item(&self, kind: GoalKind) -> Option<&GoalItem> {
        self.items.get(&kind)
    }

    pub fn need(&self, kind: GoalKind) -> Option<GoalNeed<'_>> {
        let item = self.item(kind)?;
        let accepted = match kind {
            GoalKind::Gear(slot) if item.has_priorities() => {
                let targets = self.gear_targets(slot);
                if targets.is_empty() {
                    return None;
                }
                targets
            }
            GoalKind::Card if item.remaining > 0 => item
                .accepted
                .iter()
                .filter(|name| item.pending().contains(name))
                .collect(),
            _ if item.remaining > 0 => item.accepted.iter().collect(),
            _ => return None,
        };
        Some(GoalNeed { item, accepted })
    }

    pub fn live(&self, kind: GoalKind) -> Option<GoalNeed<'_>> {
        self.need(kind).filter(|need| !need.item.unavailable)
    }

    pub fn card_progress(&self) -> Vec<(&GoalName, u32, u32)> {
        let Some(current) = self.item(GoalKind::Card) else {
            return Vec::new();
        };
        let Some(initial) = self
            .config
            .targets
            .iter()
            .find(|target| target.kind == GoalKind::Card)
        else {
            return Vec::new();
        };
        if initial.item.named_targets.is_none() && current.accepted.len() != 1 {
            return Vec::new();
        }
        current
            .accepted
            .iter()
            .map(|name| {
                let (total, remaining) = if initial.item.named_targets.is_some() {
                    let count = |item: &GoalItem| {
                        item.pending().iter().filter(|value| *value == name).count() as u32
                    };
                    (count(&initial.item), count(current))
                } else {
                    (current.total, current.remaining)
                };
                (name, total, remaining)
            })
            .collect()
    }

    pub fn wants(&self, kind: GoalKind, name: Option<&GoalName>) -> bool {
        self.item(kind).is_some_and(|item| {
            item.remaining > 0
                && !item.unavailable
                && name.is_none_or(|name| item.pending().contains(name))
        })
    }

    pub fn mark_unavailable(&mut self, kind: GoalKind) {
        if let Some(item) = self.items.get_mut(&kind) {
            item.unavailable = true;
        }
    }

    pub fn has_receipt(&self, id: &GoalReceiptId) -> bool {
        self.receipts.contains(id)
    }

    pub fn quota_remaining(&self) -> EventQuotas {
        self.quotas
    }

    pub fn slot_engraving(&self, slot: GearSlot) -> Option<&GoalName> {
        self.slot_engravings.get(&slot)
    }

    pub fn worn_gear(&self, slot: GearSlot) -> Option<&GearWear> {
        self.worn.get(&slot)
    }

    pub fn cancelled_mythics(&self, slot: GearSlot) -> &[GoalName] {
        self.cancelled_mythics.get(&slot).map_or(&[], Vec::as_slice)
    }

    pub fn mask(&self) -> Option<&GoalName> {
        self.mask.as_ref()
    }

    pub fn mask_engraving(&self, slot: MaskSlot) -> Option<&GoalName> {
        self.mask_engravings.get(&slot)
    }

    pub fn progress_unknown(&self) -> bool {
        self.progress_unknown
    }

    pub fn mask_progress_unknown(&self) -> bool {
        self.mask_progress_unknown
    }

    pub fn memory_upgrade_pending(&self) -> bool {
        self.memory_upgrade_pending
    }

    pub fn set_memory_upgrade_pending(&mut self, pending: bool) {
        self.memory_upgrade_pending = pending;
    }

    pub fn memory_upgrade_unavailable(&self) -> bool {
        self.memory_upgrade_unavailable
    }

    pub fn set_memory_upgrade_unavailable(&mut self, unavailable: bool) {
        self.memory_upgrade_unavailable = unavailable;
    }

    pub fn set_progress_unknown(&mut self, unknown: bool) {
        self.progress_unknown = unknown;
    }

    pub fn set_mask_progress_unknown(&mut self, unknown: bool) {
        self.mask_progress_unknown = unknown;
    }

    pub fn gear_targets(&self, slot: GearSlot) -> Vec<&GoalName> {
        let Some(item) = self
            .item(GoalKind::Gear(slot))
            .filter(|item| !item.unavailable)
        else {
            return Vec::new();
        };
        let Some(priorities) = &item.priorities else {
            return if item.remaining > 0 {
                item.accepted.iter().collect()
            } else {
                Vec::new()
            };
        };
        let owned_rank = item
            .owned
            .as_ref()
            .and_then(|gear| item.accepted.iter().position(|name| *name == gear.name));
        let count = if item.remaining > 0 {
            owned_rank.map_or(item.accepted.len(), |index| index + 1)
        } else if GearSlot::ALL.into_iter().any(|slot| {
            self.item(GoalKind::Gear(slot))
                .is_some_and(|goal| goal.remaining > 0)
        }) {
            0
        } else {
            owned_rank.unwrap_or(0)
        };
        item.accepted[..count]
            .iter()
            .filter(|name| {
                priorities[*name].quality != Some(GearQuality::Mythic) || self.mythic_allowed(slot)
            })
            .collect()
    }

    pub fn gear_priority(&self, slot: GearSlot, name: &GoalName) -> Option<(u8, usize)> {
        let item = self.item(GoalKind::Gear(slot))?;
        if !self.gear_targets(slot).contains(&name) {
            return None;
        }
        let index = item.accepted.iter().position(|wanted| wanted == name)?;
        Some((u8::from(item.remaining == 0), index))
    }

    pub fn mythic_allowed(&self, slot: GearSlot) -> bool {
        let mythic = Some(GearQuality::Mythic);
        GearSlot::ALL
            .into_iter()
            .filter(|other| *other != slot)
            .all(|other| {
                !self
                    .worn
                    .get(&other)
                    .is_some_and(|gear| gear.quality == mythic)
                    && !self.item(GoalKind::Gear(other)).is_some_and(|item| {
                        item.has_priorities()
                            && item
                                .owned
                                .as_ref()
                                .is_some_and(|gear| gear.quality == mythic)
                    })
            })
    }

    pub fn receive(&mut self, receipt: GoalReceipt) -> Result<bool, GoalError> {
        if receipt.id.as_str().is_empty() {
            return Err(GoalError::EmptyReceiptId);
        }
        if !receipt.confirmed || self.has_receipt(&receipt.id) {
            return Ok(false);
        }
        let accepted = match receipt.fact {
            GoalFact::Remove(count) => apply_quota(&mut self.quotas.remove, count, 2),
            GoalFact::Copy(count) => apply_quota(&mut self.quotas.copy, count, 1),
            GoalFact::Taboo(name) => {
                receipt.actor == Some(self.config.actor) && self.collect(GoalKind::Taboo, &name)
            }
            fact if self.config.linked_s3 && fact.is_linked_equipment() => {
                receipt.actor == Some(self.config.actor) && self.receive_linked(fact)?
            }
            GoalFact::WornEquipment {
                slot,
                name,
                quality,
                ..
            } => {
                self.equip(slot, GearWear { name, quality });
                true
            }
            GoalFact::Gear {
                slot,
                name,
                quality,
                ..
            } => self.receive_gear(slot, name, quality),
            GoalFact::Engraving {
                slot,
                name,
                in_place,
            } => self.receive_engraving(slot, name, in_place),
            GoalFact::Card(name) => self.collect(GoalKind::Card, &name),
            GoalFact::Memory { name, card_name } => {
                let matches_identity =
                    match self.item(GoalKind::Memory).map(GoalItem::memory_identity) {
                        Some(MemoryIdentity::AnyOf(names)) if !names.is_empty() => {
                            card_name.is_some_and(|card| names.contains(&card))
                        }
                        _ => true,
                    };
                matches_identity && self.collect(GoalKind::Memory, &name)
            }
            GoalFact::Mask(name) => self.collect(GoalKind::Mask, &name),
            GoalFact::MaskEngraving { name, .. } => self.collect(GoalKind::MaskEngraving, &name),
            GoalFact::Desire(name) => self.collect(GoalKind::Desire, &name),
        };
        if accepted {
            self.receipts.insert(receipt.id);
        }
        Ok(accepted)
    }

    fn collect(&mut self, kind: GoalKind, name: &GoalName) -> bool {
        let Some(item) = self
            .items
            .get_mut(&kind)
            .filter(|item| item.remaining > 0 && item.pending().contains(name))
        else {
            return false;
        };
        if let Some(marks) = &mut item.named_targets {
            remove_one(&mut marks.pending, name);
            if let Some(strict) = &mut marks.strict_pending {
                remove_one(strict, name);
            }
        }
        item.remaining -= 1;
        item.unavailable = false;
        true
    }

    fn receive_gear(
        &mut self,
        slot: GearSlot,
        name: GoalName,
        quality: Option<GearQuality>,
    ) -> bool {
        let kind = GoalKind::Gear(slot);
        let Some(priorities) = self.item(kind).and_then(|item| item.priorities.as_ref()) else {
            return self.collect(kind, &name);
        };
        if !self.gear_targets(slot).contains(&&name) {
            return false;
        }
        let quality = quality.or(priorities[&name].quality);
        if quality == Some(GearQuality::Mythic) && !self.mythic_allowed(slot) {
            return false;
        }
        let wear = GearWear {
            name: name.clone(),
            quality,
        };
        let item = self.items.get_mut(&kind).expect("priority gear exists");
        item.remaining = 0;
        item.unavailable = false;
        item.owned = Some(wear.clone());
        self.equip(slot, wear);
        if quality == Some(GearQuality::Mythic) {
            self.cancel_other_mythics(slot, &name);
        }
        true
    }

    fn receive_engraving(&mut self, slot: GearSlot, name: GoalName, in_place: bool) -> bool {
        if self.slot_engravings.contains_key(&slot) || !self.collect(GoalKind::Engraving, &name) {
            return false;
        }
        self.slot_engravings.insert(slot, name);
        if !in_place
            && let Some(gear) = self.items.get_mut(&GoalKind::Gear(slot))
            && gear.remaining == 0
        {
            gear.remaining = 1;
            gear.owned = None;
        }
        true
    }

    fn receive_linked(&mut self, fact: GoalFact) -> Result<bool, GoalError> {
        let name = match &fact {
            GoalFact::Gear { name, .. }
            | GoalFact::WornEquipment { name, .. }
            | GoalFact::Engraving { name, .. }
            | GoalFact::MaskEngraving { name, .. }
            | GoalFact::Mask(name) => name,
            _ => return Ok(false),
        };
        if name.as_str().is_empty() {
            return Err(GoalError::EmptyReceivedName);
        }
        match fact {
            GoalFact::Gear {
                slot,
                name,
                quality,
                unknown,
            }
            | GoalFact::WornEquipment {
                slot,
                name,
                quality,
                unknown,
            } => {
                let quality = if is_special_mythic(&name) {
                    Some(GearQuality::Mythic)
                } else {
                    quality
                };
                self.equip(slot, GearWear { name, quality });
                self.progress_unknown |= unknown;
            }
            GoalFact::Engraving {
                slot,
                name,
                in_place,
            } => {
                self.slot_engravings.insert(slot, name);
                if !in_place {
                    self.worn.remove(&slot);
                }
            }
            GoalFact::Mask(name) => {
                self.mask = Some(name);
                self.mask_engravings.clear();
                self.mask_progress_unknown = false;
            }
            GoalFact::MaskEngraving {
                slot: Some(slot),
                name,
            } => {
                self.mask_engravings.insert(slot, name);
                if self.mask_engravings.len() == 2 {
                    self.mask_progress_unknown = false;
                }
            }
            _ => return Ok(false),
        }
        self.reconcile();
        Ok(true)
    }

    fn equip(&mut self, slot: GearSlot, wear: GearWear) {
        if let Some(item) = self.items.get_mut(&GoalKind::Gear(slot))
            && item.owned.as_ref().is_some_and(|old| old.name != wear.name)
        {
            item.remaining = 1;
            item.owned = None;
        }
        self.worn.insert(slot, wear);
    }

    fn cancel_other_mythics(&mut self, chosen_slot: GearSlot, chosen_name: &GoalName) {
        for slot in GearSlot::ALL {
            let kind = GoalKind::Gear(slot);
            let Some(item) = self.items.get_mut(&kind) else {
                continue;
            };
            let Some(priorities) = &item.priorities else {
                continue;
            };
            let before = item.accepted.len();
            item.accepted.retain(|name| {
                if (slot != chosen_slot || name != chosen_name)
                    && (priorities[name].quality == Some(GearQuality::Mythic)
                        || is_special_mythic(name))
                {
                    self.cancelled_mythics
                        .entry(slot)
                        .or_default()
                        .push(name.clone());
                    false
                } else {
                    true
                }
            });
            if item.accepted.is_empty() {
                self.items.remove(&kind);
            } else if item.accepted.len() != before {
                item.label = item
                    .accepted
                    .iter()
                    .map(|name| priorities[name].display_name.as_str())
                    .collect::<Vec<_>>()
                    .join(" / ");
            }
        }
    }

    fn reconcile(&mut self) {
        for slot in GearSlot::ALL {
            let Some(item) = self.items.get_mut(&GoalKind::Gear(slot)) else {
                continue;
            };
            item.owned = self
                .worn
                .get(&slot)
                .filter(|gear| item.accepted.contains(&gear.name))
                .cloned();
            item.remaining = u32::from(item.owned.is_none());
            if let Some(gear) = &item.owned
                && gear.quality == Some(GearQuality::Mythic)
            {
                let name = gear.name.clone();
                self.cancel_other_mythics(slot, &name);
            }
        }
        let mask_matches = if let Some(item) = self.items.get_mut(&GoalKind::Mask) {
            let matches = self
                .mask
                .as_ref()
                .is_some_and(|name| item.accepted.contains(name));
            item.remaining = u32::from(!matches);
            matches
        } else {
            false
        };
        if let Some(item) = self.items.get_mut(&GoalKind::Engraving) {
            reconcile_marks(item, self.slot_engravings.values());
        }
        if let Some(item) = self.items.get_mut(&GoalKind::MaskEngraving) {
            reconcile_marks(item, self.mask_engravings.values().filter(|_| mask_matches));
        }
        if !self.required_pending() {
            self.progress_unknown = false;
        }
    }

    pub fn required_pending(&self) -> bool {
        self.items
            .values()
            .any(|item| item.required_remaining() > 0)
    }

    pub fn required_complete(&self) -> bool {
        !self.required_pending() && !self.progress_unknown
    }

    pub fn status(&self) -> GoalStatus {
        if self.items.is_empty() || self.required_pending() {
            GoalStatus::Running
        } else {
            GoalStatus::Collected
        }
    }

    pub fn section(&self) -> GoalSection {
        self.config.section
    }

    pub fn full_flow(&self) -> bool {
        self.section() == GoalSection::FullFlow
    }

    pub fn checkpoint(&self) -> f64 {
        self.checkpoint
    }

    pub fn observe_checkpoint(&mut self, value: f64) -> Result<bool, GoalError> {
        if value < 0.0 {
            return Err(GoalError::InvalidCheckpoint);
        }
        self.checkpoint = self.checkpoint.max(value);
        Ok(self.at_checkpoint())
    }

    fn at_checkpoint(&self) -> bool {
        self.section()
            .checkpoint()
            .is_some_and(|threshold| self.checkpoint >= threshold)
    }

    pub fn ready_to_stop(&self) -> bool {
        self.status() == GoalStatus::Collected && self.at_checkpoint()
    }

    pub fn round(&self) -> u64 {
        self.round
    }

    pub fn restarted(&self) -> Self {
        let mut next = Self::new(self.config.clone());
        next.round = self.round.saturating_add(1);
        next
    }

    pub fn need_opening(&self) -> bool {
        !self.full_flow()
            && self.config.opening_chapter
            && self.item(GoalKind::Card).is_some_and(|card| {
                card.required_remaining() > 0
                    && card
                        .strict_pending()
                        .unwrap_or(card.accepted())
                        .iter()
                        .any(|name| matches!(name.as_str(), "环绕之光" | "梦之边境"))
            })
    }
}

impl GoalFact {
    fn is_linked_equipment(&self) -> bool {
        matches!(
            self,
            Self::Gear { .. }
                | Self::WornEquipment { .. }
                | Self::Engraving { .. }
                | Self::Mask(_)
                | Self::MaskEngraving { .. }
        )
    }
}

fn apply_quota(remaining: &mut u64, count: u32, max_submission: u32) -> bool {
    if *remaining == 0 || !(1..=max_submission).contains(&count) {
        return false;
    }
    *remaining = remaining.saturating_sub(u64::from(count));
    true
}

fn is_special_mythic(name: &GoalName) -> bool {
    matches!(
        name.as_str(),
        "混沌之识"
            | "乱世之触"
            | "怪异之壳"
            | "灾难之像"
            | "随机之球"
            | "乱数球体"
            | "错乱之骰"
            | "混沌骰子"
    )
}

fn remove_one(values: &mut Vec<GoalName>, name: &GoalName) {
    if let Some(index) = values.iter().position(|target| target == name) {
        values.remove(index);
    }
}

fn reconcile_marks<'a>(item: &mut GoalItem, confirmed: impl Iterator<Item = &'a GoalName>) {
    let mut pending = item.accepted.clone();
    let mut strict = item
        .named_targets
        .as_ref()
        .map_or_else(Vec::new, |marks| marks.strict.clone());
    for name in confirmed {
        remove_one(&mut pending, name);
        remove_one(&mut strict, name);
    }
    item.remaining = pending.len() as u32;
    if let Some(marks) = &mut item.named_targets {
        marks.pending = pending;
        if marks.strict_pending.is_some() {
            marks.strict_pending = Some(strict);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OpeningDestiny {
    active: bool,
}

impl OpeningDestiny {
    pub const fn started() -> Self {
        Self { active: true }
    }

    pub fn is_active(self) -> bool {
        self.active
    }

    pub fn observe_entry(&mut self, page: PageId, quality: FrameQuality, linked: Option<PageId>) {
        if quality == FrameQuality::Known
            && page != PageId::OpeningDestiny
            && !is_interrupt_page(page)
            && (linked == Some(PageId::OpeningDestiny)
                || matches!(
                    page,
                    PageId::Battle
                        | PageId::Safety
                        | PageId::Shop
                        | PageId::Settlement
                        | PageId::CheckpointNotice
                        | PageId::ExplorationResult
                        | PageId::StorageList
                        | PageId::CollapseNotice
                ))
        {
            self.active = false;
        }
    }

    pub fn priorities(self, saved: &[DestinyName], has_progress: bool) -> &[DestinyName] {
        if self.active && !has_progress {
            saved
        } else {
            &[]
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DestinyEntry {
    pub name: DestinyName,
    pub quantities: [f64; 10],
}

#[derive(Clone, Debug, PartialEq)]
pub struct DestinyScoring {
    pub prices: [[f64; 10]; 2],
    pub entries: Vec<DestinyEntry>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DestinySelection {
    Wait,
    Single,
    Skip { unknown: bool },
    Choose { index: usize, unknown: bool },
    StopUnknown,
}

impl DestinyScoring {
    pub fn weights(&self, ledger: &GoalLedger) -> [f64; 10] {
        use GearSlot::{Accessory, Armor, Weapon};

        let mut weights = self.prices[0];
        weights[0] = 1.0;

        let card = ledger.live(GoalKind::Card);
        let card = card.as_ref().map(|goal| goal.item.label());
        let accepts = |slot, wanted: &[&str]| {
            ledger.live(GoalKind::Gear(slot)).is_some_and(|goal| {
                goal.accepted
                    .into_iter()
                    .any(|name| wanted.contains(&name.as_str()))
            })
        };
        let configured = |kind, wanted: &[&str]| {
            ledger.item(kind).is_some_and(|item| {
                item.accepted()
                    .iter()
                    .any(|name| wanted.contains(&name.as_str()))
            })
        };
        let blue = configured(GoalKind::Gear(Accessory), &["鲜艳赤石"]);
        let sky = configured(GoalKind::Card, &["环绕之光"])
            || configured(GoalKind::Gear(Weapon), &["符…样锤"])
            || configured(GoalKind::Gear(Armor), &["堕落之冠", "模仿之手"])
            || configured(
                GoalKind::Gear(Accessory),
                &["过…机关", "破碎核心", "终极指令"],
            );
        let opening_card = matches!(card, Some("环绕之光" | "梦之边境"));
        let engraving = ledger.need(GoalKind::Engraving).is_some();
        let sky_gear = accepts(Weapon, &["符…样锤", "讥笑匕首", "欺…匕首"])
            || accepts(Accessory, &["过…机关"])
            || accepts(Armor, &["堕落之冠"])
            || (!sky && accepts(Armor, &["精…金冠"]))
            || (!blue && accepts(Armor, &["拷…具箱"]));
        let octopus_gear =
            accepts(Weapon, &["混沌之识", "乱世之触"]) || accepts(Accessory, &["随机之球"]);

        for (index, active) in [
            (1, card == Some("急救包")),
            (3, opening_card || card == Some("装备包")),
            (5, opening_card),
            (6, engraving),
            (7, sky_gear || engraving),
            (8, octopus_gear),
        ] {
            if active {
                weights[index] = self.prices[1][index];
            }
        }
        weights
    }

    pub fn score(&self, name: &DestinyName, weights: &[f64; 10]) -> Option<f64> {
        let entry = self.entries.iter().find(|entry| &entry.name == name)?;
        let total: f64 = entry
            .quantities
            .iter()
            .zip(weights)
            .map(|(amount, weight)| amount * weight)
            .sum();
        Some((total * 100.0 + 0.5).floor() / 100.0)
    }

    pub fn choose(
        &self,
        ledger: &GoalLedger,
        visible: &[Option<DestinyName>],
        priorities: &[DestinyName],
        debug: bool,
    ) -> DestinySelection {
        if visible.len() == 1 {
            return DestinySelection::Single;
        }
        if !visible.is_empty() && self.entries.is_empty() {
            return DestinySelection::Wait;
        }
        let weights = self.weights(ledger);
        let mut best = -10.0;
        let mut selected = None;
        let mut preferred = None;
        let mut best_rank = priorities.len();
        let mut unknown = false;
        for (index, name) in visible.iter().enumerate() {
            let Some(name) = name else {
                return DestinySelection::Wait;
            };
            let Some(score) = self.score(name, &weights) else {
                unknown = true;
                continue;
            };
            if let Some(rank) = priorities
                .iter()
                .position(|prioritized| prioritized == name)
                && rank <= best_rank
            {
                preferred = Some(index);
                best_rank = rank;
            }
            if best <= score {
                best = score;
                selected = Some(index);
            }
        }
        if unknown && debug {
            DestinySelection::StopUnknown
        } else if let Some(index) = preferred.or(selected) {
            DestinySelection::Choose { index, unknown }
        } else {
            DestinySelection::Skip { unknown }
        }
    }
}
