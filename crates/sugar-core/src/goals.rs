use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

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

impl GoalActor {
    pub fn label(self) -> &'static str {
        match self {
            Self::Top => "上位",
            Self::Middle => "中位",
            Self::Bottom => "下位",
        }
    }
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

    pub fn display_label(&self, kind: GoalKind) -> Cow<'_, str> {
        match kind {
            GoalKind::Memory | GoalKind::Taboo => self.display_target(kind, self.label()),
            _ => Cow::Borrowed(self.label()),
        }
    }

    pub fn display_target<'a>(&'a self, kind: GoalKind, name: &'a str) -> Cow<'a, str> {
        match kind {
            GoalKind::Gear(_) => Cow::Borrowed(
                self.priorities
                    .as_ref()
                    .and_then(|choices| {
                        choices.iter().find_map(|(key, choice)| {
                            (key.as_str() == name).then_some(choice.display_name.as_str())
                        })
                    })
                    .unwrap_or(name),
            ),
            GoalKind::Memory => match &self.memory_identity {
                MemoryIdentity::AnyOf(names) if names.len() == 1 => {
                    Cow::Owned(format!("记忆：{}", names[0].as_str()))
                }
                MemoryIdentity::Target => Cow::Owned(format!("记忆：{name}")),
                _ => Cow::Borrowed(name),
            },
            GoalKind::Taboo => {
                Cow::Borrowed(crate::season_s1::taboo_title_cn(name).unwrap_or(name))
            }
            _ => Cow::Borrowed(name),
        }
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

    pub fn gear_choices(&self) -> impl Iterator<Item = &GearChoice> {
        self.accepted
            .iter()
            .filter_map(|name| self.priorities.as_ref()?.get(name))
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

/// One independent quota. Equipment alternatives share a slot, while named
/// cards and engravings can mix required copies and optional copies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalProgress {
    pub kind: GoalKind,
    pub label: String,
    pub required: bool,
    pub total: u32,
    pub remaining: Option<u32>,
    pub unavailable: bool,
    pub owned: Option<String>,
}

impl GoalProgress {
    pub fn category(&self) -> &'static str {
        match self.kind {
            GoalKind::Gear(GearSlot::Weapon) => "武器",
            GoalKind::Gear(GearSlot::Armor) => "防具",
            GoalKind::Gear(GearSlot::Accessory) => "饰品",
            GoalKind::Engraving => "装备刻印",
            GoalKind::Card => "卡牌",
            GoalKind::Memory => "记忆",
            GoalKind::Mask => "面具",
            GoalKind::MaskEngraving => "面具刻印",
            GoalKind::Desire => "欲望卡",
            GoalKind::Taboo => "禁忌卡",
        }
    }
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
    /// No confirmed shortfall, but at least one required result is unresolved.
    Unverified,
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
    /// The copy screen advanced without a confirmed copy receipt.
    CopyQuota,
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
    target_receipts: BTreeMap<(GoalKind, GoalName), u32>,
    quotas: EventQuotas,
    confirmed_card_operations: EventQuotas,
    worn: BTreeMap<GearSlot, GearWear>,
    slot_engravings: BTreeMap<GearSlot, GoalName>,
    // Missing wear evidence affects the mark count, never input ownership.
    unverified_marks: BTreeMap<GearSlot, crate::TransactionId>,
    // Several different cards can be outstanding in the same goal group.
    unverified_assignments: BTreeMap<crate::TransactionId, (GoalKind, Option<GoalName>)>,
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
    pub(crate) fn set_actor(&mut self, actor: GoalActor) {
        self.config.actor = actor;
    }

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
            confirmed_card_operations: EventQuotas::default(),
            config,
            items,
            receipts: BTreeSet::new(),
            target_receipts: BTreeMap::new(),
            worn: BTreeMap::new(),
            slot_engravings: BTreeMap::new(),
            unverified_marks: BTreeMap::new(),
            unverified_assignments: BTreeMap::new(),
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

    pub fn configured_goals(&self) -> impl Iterator<Item = (GoalKind, &GoalItem)> {
        self.config
            .targets
            .iter()
            .map(|target| (target.kind, &target.item))
    }

    pub fn target_receipt_count(&self, kind: GoalKind, name: &GoalName) -> u32 {
        self.target_receipts
            .get(&(kind, name.clone()))
            .copied()
            .unwrap_or(0)
    }

    pub fn configured_quotas(&self) -> EventQuotas {
        self.config.quotas
    }

    pub fn progress_known(&self, kind: GoalKind) -> bool {
        !(self.progress_unknown
            || self
                .unverified_assignments
                .values()
                .any(|(pending, _)| *pending == kind)
            || kind == GoalKind::Engraving && self.unverified_engraving()
            || (matches!(kind, GoalKind::Mask | GoalKind::MaskEngraving)
                && self.mask_progress_unknown))
    }

    /// Name the pending item only when every unresolved assignment in this
    /// slot identifies the same target. Slot qualification remains independent.
    pub fn pending_gear_assignment(&self, slot: GearSlot) -> Option<&GoalName> {
        if self.progress_unknown {
            return None;
        }
        let mut candidates = self
            .unverified_assignments
            .values()
            .filter(|(kind, _)| *kind == GoalKind::Gear(slot))
            .map(|(_, name)| name.as_ref());
        let name = candidates.next()??;
        candidates.all(|other| other == Some(name)).then_some(name)
    }

    /// Shared by the live plan and the end-of-round missing-goal analysis.
    /// A missing receipt must never be presented as proof of success or failure.
    pub fn progress_rows(&self) -> Vec<GoalProgress> {
        let mut rows = Vec::new();
        for (kind, initial) in self.configured_goals() {
            let item = self.item(kind);
            // Once a mythic is worn the mutually exclusive options no longer
            // participate in this round. Do not report them as missed rewards.
            if item.is_none()
                && matches!(kind, GoalKind::Gear(slot) if !self.cancelled_mythics(slot).is_empty())
            {
                continue;
            }
            let known = self.progress_known(kind) && item.is_some();
            let mut add =
                |label: String, required: bool, total: u32, remaining: u32, known: bool| {
                    if total > 0 {
                        rows.push(GoalProgress {
                            kind,
                            label,
                            required,
                            total,
                            remaining: known.then_some(remaining),
                            unavailable: item.is_some_and(GoalItem::unavailable),
                            owned: item.and_then(GoalItem::owned_gear).map(|wear| {
                                initial
                                    .display_target(kind, wear.name.as_str())
                                    .into_owned()
                            }),
                        });
                    }
                };
            if initial.strict_pending().is_none() {
                add(
                    item.unwrap_or(initial).display_label(kind).into_owned(),
                    initial.required(),
                    initial.total(),
                    item.map_or(initial.total(), GoalItem::remaining),
                    known,
                );
                continue;
            }
            let current = item.unwrap_or(initial);
            let mut seen = BTreeSet::new();
            for name in initial.accepted().iter().filter(|name| seen.insert(*name)) {
                let count = |names: &[GoalName]| names.iter().filter(|n| n == &name).count() as u32;
                let strict = count(initial.strict_targets());
                let left = count(current.strict_pending().unwrap_or_default());
                let label = || initial.display_target(kind, name.as_str()).into_owned();
                if strict > 0 {
                    let known = if kind == GoalKind::Card {
                        !self.progress_unknown && (left == 0 || self.unresolved_cards(name) == 0)
                    } else {
                        known
                    };
                    add(label(), true, strict, left, known);
                }
                let optional = count(initial.pending()).saturating_sub(strict);
                if optional > 0 {
                    add(
                        label(),
                        false,
                        optional,
                        count(current.pending()).saturating_sub(left),
                        if kind == GoalKind::Card {
                            !self.progress_unknown
                        } else {
                            known
                        },
                    );
                }
            }
        }
        rows
    }

    pub fn need(&self, kind: GoalKind) -> Option<GoalNeed<'_>> {
        let item = self.item(kind)?;
        let accepted = match kind {
            GoalKind::Gear(slot) => {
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

    pub fn confirmed_card_operations(&self) -> EventQuotas {
        self.confirmed_card_operations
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

    /// Called before reconciling a newly verified equipped mask. A slot seen
    /// empty on that card cannot inherit an earlier award's engraving.
    pub(crate) fn forget_empty_mask_slots(&mut self, occupied: [bool; 2]) {
        for (slot, occupied) in [MaskSlot::First, MaskSlot::Second]
            .into_iter()
            .zip(occupied)
        {
            if !occupied {
                self.mask_engravings.remove(&slot);
            }
        }
    }

    pub fn progress_unknown(&self) -> bool {
        self.progress_unknown || self.unverified_engraving()
    }

    fn unverified_engraving(&self) -> bool {
        !self.unverified_marks.is_empty()
            && self
                .item(GoalKind::Engraving)
                .is_some_and(|item| item.remaining() > 0)
    }

    pub(crate) fn await_gear_mark(&mut self, slot: GearSlot, tx: crate::TransactionId) {
        self.unverified_marks.insert(slot, tx);
    }

    pub(crate) fn await_assignment(
        &mut self,
        kind: GoalKind,
        tx: crate::TransactionId,
        assignment_target: Option<usize>,
    ) {
        if let Some(item) = self.item(kind) {
            let name = assignment_target
                .and_then(|i| item.accepted().get(i))
                .cloned();
            self.unverified_assignments.insert(tx, (kind, name));
        }
    }

    fn unresolved_cards(&self, name: &GoalName) -> usize {
        self.unverified_assignments
            .values()
            .filter(|(kind, card)| *kind == GoalKind::Card && card.as_ref() == Some(name))
            .count()
    }

    pub(crate) fn resolve_assignment(&mut self, tx: crate::TransactionId) {
        self.unverified_assignments.remove(&tx);
    }

    fn resolve_kind(&mut self, kind: GoalKind) {
        self.unverified_assignments
            .retain(|_, (pending, _)| *pending != kind);
    }

    pub(crate) fn cancel_assignment(&mut self, tx: crate::TransactionId) {
        self.resolve_assignment(tx);
        self.unverified_marks.retain(|_, id| *id != tx);
    }

    pub fn mask_progress_unknown(&self) -> bool {
        self.mask_progress_unknown
    }

    pub fn memory_upgrade_pending(&self) -> bool {
        self.memory_upgrade_pending
            && !self
                .item(GoalKind::Memory)
                .is_some_and(GoalItem::unavailable)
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

    pub(crate) fn acquired_gear(&self, slot: GearSlot, name: &GoalName) -> bool {
        self.target_receipt_count(GoalKind::Gear(slot), name) > 0
    }

    // Preferences still apply to offers. In a mixed plan they need not
    // detour the route after every mandatory mark is in place.
    pub(crate) fn engraving_route_targets(&self) -> &[GoalName] {
        let Some(need) = self.live(GoalKind::Engraving) else {
            return &[];
        };
        if need.item.strict_targets().is_empty() {
            need.item.pending()
        } else {
            need.item.strict_pending().unwrap_or_default()
        }
    }

    pub(crate) fn unmarked_event_gear(&self, slot: GearSlot) -> bool {
        self.slot_engraving(slot).is_none()
            && self
                .item(GoalKind::Gear(slot))
                .and_then(GoalItem::owned_gear)
                .is_some_and(|gear| crate::season_s3::event_gear(slot, &gear.name))
    }

    pub fn needs_event_gear_engraving(&self) -> bool {
        !self.engraving_route_targets().is_empty()
            && GearSlot::ALL
                .into_iter()
                .any(|slot| self.unmarked_event_gear(slot))
    }

    // Only protect a copy whose loss would reduce required progress.
    // The same name may occur in both the strict and preferred lists.
    pub(crate) fn required_slot_mark(&self, slot: GearSlot) -> Option<&GoalName> {
        let name = self.slot_engraving(slot)?;
        let goal = self.item(GoalKind::Engraving)?;
        if !goal.required() || !goal.accepted().contains(name) {
            return None;
        }
        if goal.strict_pending().is_none() {
            return Some(name);
        }
        let required = goal.strict_targets().iter().filter(|n| *n == name).count();
        let worn = self.slot_engravings.values().filter(|n| *n == name).count();
        (worn <= required).then_some(name)
    }

    pub(crate) fn has_target_mark(&self, slot: GearSlot) -> bool {
        self.config.linked_s3
            && self.slot_engraving(slot).is_some_and(|name| {
                self.item(GoalKind::Engraving)
                    .is_some_and(|m| m.accepted().contains(name))
            })
    }

    // An unmarked final piece costs an opportunity, not just an empty slot.
    // Count other slots that can still be prepared without losing a finished item.
    pub(crate) fn mark_reserved(&self, slot: GearSlot) -> bool {
        let Some(marks) = self.item(GoalKind::Engraving) else {
            return false;
        };
        let needed = marks.required_remaining();
        // A preference is still usable space for a required mark, even on
        // the slot we're about to finish. Only required copies are settled.
        if !self.config.linked_s3 || needed == 0 || self.required_slot_mark(slot).is_some() {
            return false;
        }
        let other_slots = GearSlot::ALL
            .into_iter()
            .filter(|&s| {
                if s == slot || self.required_slot_mark(s).is_some() {
                    return false;
                }
                let Some(body) = self.item(GoalKind::Gear(s)) else {
                    return true;
                };
                if body.unavailable() {
                    return false;
                }
                // A lower tier can still be upgraded. A spent first tier can't.
                body.accepted()
                    .iter()
                    .take_while(|n| body.owned_gear().is_none_or(|w| w.name != **n))
                    .any(|n| {
                        !self.acquired_gear(s, n)
                            && (self.mythic_allowed(s)
                                || !is_special_mythic(n)
                                    && body.priorities.as_ref().and_then(|p| p[n].quality)
                                        != Some(GearQuality::Mythic))
                    })
            })
            .count();
        needed as usize > other_slots
    }

    pub(crate) fn needs_gear(&self) -> bool {
        GearSlot::ALL
            .into_iter()
            .any(|slot| !self.gear_targets(slot).is_empty())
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
                item.accepted
                    .iter()
                    .filter(|n| !self.acquired_gear(slot, n))
                    .collect()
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
        } else if !self.has_target_mark(slot)
            && GearSlot::ALL.into_iter().any(|slot| {
                self.item(GoalKind::Gear(slot))
                    .is_some_and(|goal| goal.remaining > 0)
            })
        {
            0
        } else {
            owned_rank.unwrap_or(0)
        };
        item.accepted[..count]
            .iter()
            .filter(|name| {
                !self.acquired_gear(slot, name)
                    && (priorities[*name].quality != Some(GearQuality::Mythic)
                        || self.mythic_allowed(slot))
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

    pub fn event_equipment_targets(
        &self,
        s3_event_gear_first: bool,
    ) -> impl Iterator<Item = (&GoalName, (u8, usize))> {
        GearSlot::ALL.into_iter().flat_map(move |slot| {
            let reserved = self.mark_reserved(slot);
            self.gear_targets(slot)
                .into_iter()
                .filter(move |name| {
                    !reserved || s3_event_gear_first && crate::season_s3::event_gear(slot, name)
                })
                .filter_map(move |name| self.gear_priority(slot, name).map(|rank| (name, rank)))
        })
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

    pub fn receive(&mut self, mut receipt: GoalReceipt) -> Result<bool, GoalError> {
        if receipt.id.as_str().is_empty() {
            return Err(GoalError::EmptyReceiptId);
        }
        if !receipt.confirmed || self.has_receipt(&receipt.id) {
            return Ok(false);
        }
        if let GoalFact::Gear {
            slot,
            name,
            quality,
            ..
        }
        | GoalFact::WornEquipment {
            slot,
            name,
            quality,
            ..
        } = &mut receipt.fact
        {
            if receipt.actor != Some(self.config.actor) {
                return Ok(false);
            }
            // An out-of-order second receipt must not put an old item back on.
            if self.acquired_gear(*slot, name)
                && self.worn_gear(*slot).is_none_or(|gear| gear.name != *name)
            {
                return Ok(false);
            }
            if is_special_mythic(name) {
                *quality = Some(GearQuality::Mythic);
            } else if quality.is_none() {
                *quality = self
                    .item(GoalKind::Gear(*slot))
                    .and_then(|item| item.priorities.as_ref()?.get(name)?.quality)
                    .or_else(|| self.worn.get(slot).filter(|old| old.name == *name)?.quality);
            }
            if *quality == Some(GearQuality::Mythic) && !self.mythic_allowed(*slot) {
                return Ok(false);
            }
        }
        let target = self.receipt_target(&receipt.fact);
        let verified_slot = match &receipt.fact {
            GoalFact::Engraving { slot, .. } => Some(*slot),
            _ => None,
        };
        let accepted = match receipt.fact {
            GoalFact::Remove(count) => confirm_card_operation(
                &mut self.confirmed_card_operations.remove,
                &mut self.quotas.remove,
                count,
                2,
            ),
            GoalFact::Copy(count) => confirm_card_operation(
                &mut self.confirmed_card_operations.copy,
                &mut self.quotas.copy,
                count,
                1,
            ),
            GoalFact::CopyQuota => {
                let remaining = self.quotas.copy;
                self.quotas.copy = remaining.saturating_sub(1);
                remaining != 0
            }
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
            GoalFact::Card(name) => {
                receipt.actor == Some(self.config.actor) && self.collect(GoalKind::Card, &name)
            }
            GoalFact::Memory { name, card_name } => {
                let matches_identity =
                    match self.item(GoalKind::Memory).map(GoalItem::memory_identity) {
                        Some(MemoryIdentity::AnyOf(names)) if !names.is_empty() => {
                            card_name.is_some_and(|card| names.contains(&card))
                        }
                        Some(MemoryIdentity::Target) => card_name.as_ref() == Some(&name),
                        _ => true,
                    };
                receipt.actor == Some(self.config.actor)
                    && matches_identity
                    && self.collect(GoalKind::Memory, &name)
            }
            GoalFact::Mask(name) => self.collect(GoalKind::Mask, &name),
            GoalFact::MaskEngraving { name, .. } => self.collect(GoalKind::MaskEngraving, &name),
            GoalFact::Desire(name) => self.collect(GoalKind::Desire, &name),
        };
        if accepted {
            if let Some(slot) = verified_slot {
                self.unverified_marks.remove(&slot);
            }
            self.receipts.insert(receipt.id);
            if let Some((kind, name)) = target {
                if self
                    .item(kind)
                    .is_some_and(|item| item.required_remaining() == 0)
                {
                    self.resolve_kind(kind);
                }
                let count = self.target_receipts.entry((kind, name)).or_default();
                *count = if matches!(kind, GoalKind::Gear(_) | GoalKind::Mask) {
                    // An equipment award and its wear confirmation can describe the same item.
                    1
                } else {
                    count.saturating_add(1)
                };
            }
        }
        Ok(accepted)
    }

    fn receipt_target(&self, fact: &GoalFact) -> Option<(GoalKind, GoalName)> {
        let (kind, name) = match fact {
            GoalFact::Gear {
                slot,
                name,
                unknown: false,
                ..
            }
            | GoalFact::WornEquipment {
                slot,
                name,
                unknown: false,
                ..
            } => return Some((GoalKind::Gear(*slot), name.clone())),
            GoalFact::Engraving { slot, name, .. }
                if self.slot_engravings.get(slot) != Some(name) =>
            {
                (GoalKind::Engraving, name)
            }
            GoalFact::MaskEngraving { slot, name }
                if slot.and_then(|slot| self.mask_engravings.get(&slot)) != Some(name) =>
            {
                (GoalKind::MaskEngraving, name)
            }
            GoalFact::Card(name) => (GoalKind::Card, name),
            GoalFact::Memory { name, .. } => (GoalKind::Memory, name),
            GoalFact::Mask(name) => (GoalKind::Mask, name),
            GoalFact::Desire(name) => (GoalKind::Desire, name),
            GoalFact::Taboo(name) => (GoalKind::Taboo, name),
            _ => return None,
        };
        self.item(kind)
            .filter(|item| item.accepted().contains(name))
            .map(|_| (kind, name.clone()))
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
        if !self.gear_targets(slot).contains(&&name) {
            return false;
        }
        self.equip(slot, GearWear { name, quality });
        true
    }

    fn receive_engraving(&mut self, slot: GearSlot, name: GoalName, in_place: bool) -> bool {
        if self.slot_engravings.contains_key(&slot) || !self.collect(GoalKind::Engraving, &name) {
            return false;
        }
        self.slot_engravings.insert(slot, name);
        if !in_place {
            self.remove_gear(slot);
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
                    self.remove_gear(slot);
                }
            }
            GoalFact::Mask(name) => {
                // A later equipped-card check and a delayed award can prove the
                // same mask. Only a real change of body invalidates its marks.
                if self.mask.as_ref() == Some(&name) {
                    return Ok(false);
                }
                if self.mask.replace(name).is_some() {
                    self.mask_engravings.clear();
                }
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
        self.resolve_kind(GoalKind::Gear(slot));
        if self.worn.get(&slot) == Some(&wear) {
            return;
        }
        self.worn.insert(slot, wear);
        self.reconcile_gear();
    }

    fn remove_gear(&mut self, slot: GearSlot) {
        if self.worn.remove(&slot).is_some() {
            self.reconcile_gear();
        }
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

    fn reconcile_gear(&mut self) {
        // Exclusivity follows the currently worn mythic. A replacement can
        // restore even a whole slot that had no compatible alternatives.
        if !self.cancelled_mythics.is_empty() {
            for goal in &self.config.targets {
                if let GoalKind::Gear(slot) = goal.kind
                    && self.cancelled_mythics.contains_key(&slot)
                {
                    let mut initial = goal.item.clone();
                    initial.unavailable = self
                        .items
                        .get(&goal.kind)
                        .is_some_and(GoalItem::unavailable);
                    self.items.insert(goal.kind, initial);
                }
            }
            self.cancelled_mythics.clear();
        }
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
            if item.owned.is_some() {
                item.unavailable = false;
            }
            if let Some(gear) = &item.owned
                && gear.quality == Some(GearQuality::Mythic)
            {
                let name = gear.name.clone();
                self.cancel_other_mythics(slot, &name);
            }
        }
    }

    fn reconcile(&mut self) {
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

    pub(crate) fn has_required_goals(&self) -> bool {
        self.config
            .targets
            .iter()
            .any(|target| target.item.required)
    }

    pub fn required_complete(&self) -> bool {
        self.required_status() == GoalStatus::Collected
    }

    pub(crate) fn qualified_for_stall_protection(&self) -> bool {
        if self.items.values().any(GoalItem::required) {
            return self.required_complete();
        }
        // No mandatory threshold: only a fully verified, nonempty plan is worth protecting.
        self.all_targets_verified()
    }

    pub(crate) fn all_targets_verified(&self) -> bool {
        self.items.values().any(|item| item.total() > 0)
            && self
                .items
                .iter()
                .all(|(&kind, item)| self.progress_known(kind) && item.remaining() == 0)
    }

    fn required_status(&self) -> GoalStatus {
        let mut status = GoalStatus::Collected;
        for (&kind, item) in &self.items {
            if !item.required {
                continue;
            }
            if !self.progress_known(kind) {
                // One unresolved assignment can cover at most one copy of that exact card.
                if kind == GoalKind::Card
                    && !self.progress_unknown
                    && let Some(missing) = item.strict_pending()
                    && missing.iter().any(|name| {
                        missing.iter().filter(|n| *n == name).count() > self.unresolved_cards(name)
                    })
                {
                    return GoalStatus::Running;
                }
                status = GoalStatus::Unverified;
            } else if item.required_remaining() > 0 {
                return GoalStatus::Running;
            }
        }
        status
    }

    pub fn status(&self) -> GoalStatus {
        if self.items.is_empty() {
            GoalStatus::Running
        } else {
            self.required_status()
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

    pub(crate) fn set_season_targets(
        &mut self,
        section: GoalSection,
        linked_s3: bool,
        targets: &[GoalTarget],
    ) {
        self.config.section = section;
        self.config.linked_s3 = linked_s3;
        for kind in [
            GoalKind::Engraving,
            GoalKind::Mask,
            GoalKind::MaskEngraving,
            GoalKind::Memory,
            GoalKind::Desire,
        ] {
            let next = targets.iter().find(|target| target.kind == kind);
            if self
                .config
                .targets
                .iter()
                .find(|target| target.kind == kind)
                == next
            {
                continue;
            }
            self.config.targets.retain(|target| target.kind != kind);
            self.resolve_kind(kind);
            if let Some(target) = next {
                self.config.targets.push(target.clone());
                self.items.insert(kind, target.item.clone());
            } else {
                self.items.remove(&kind);
            }
            match kind {
                GoalKind::Mask => self.mask = None,
                GoalKind::MaskEngraving => {
                    self.mask_engravings.clear();
                    self.mask_progress_unknown = false;
                }
                GoalKind::Engraving => {
                    self.slot_engravings.clear();
                    self.unverified_marks.clear();
                }
                GoalKind::Memory => {
                    self.memory_upgrade_pending = next.is_some();
                    self.memory_upgrade_unavailable = false;
                }
                _ => {}
            }
        }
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

fn confirm_card_operation(
    total: &mut u64,
    remaining: &mut u64,
    count: u32,
    max_submission: u32,
) -> bool {
    if !(1..=max_submission).contains(&count) {
        return false;
    }
    *total = total.saturating_add(u64::from(count));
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

        let pending_cards = ledger.live(GoalKind::Card);
        let accepts_card = |wanted: &str| {
            pending_cards
                .as_ref()
                .is_some_and(|goal| goal.accepted.iter().any(|name| name.as_str() == wanted))
        };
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
        let opening_card = accepts_card("环绕之光") || accepts_card("梦之边境");
        let engraving = ledger.need(GoalKind::Engraving).is_some();
        let sky_gear = accepts(Weapon, &["符…样锤", "讥笑匕首", "欺…匕首"])
            || accepts(Accessory, &["过…机关"])
            || accepts(Armor, &["堕落之冠"])
            || (!sky && accepts(Armor, &["精…金冠"]))
            || (!blue && accepts(Armor, &["拷…具箱"]));
        let octopus_gear =
            accepts(Weapon, &["混沌之识", "乱世之触"]) || accepts(Accessory, &["随机之球"]);

        for (index, active) in [
            (1, accepts_card("急救包")),
            (3, opening_card || accepts_card("装备包")),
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
        if (!visible.is_empty() && self.entries.is_empty()) || visible.iter().any(Option::is_none) {
            return DestinySelection::Wait;
        }
        self.best_known(
            ledger,
            visible.iter().map(Option::as_ref),
            priorities,
            debug,
        )
    }

    /// Keep physical indices even when the board contains empty or unread slots.
    pub(crate) fn best_known<'a>(
        &self,
        ledger: &GoalLedger,
        slots: impl Iterator<Item = Option<&'a DestinyName>>,
        priorities: &[DestinyName],
        debug: bool,
    ) -> DestinySelection {
        let weights = self.weights(ledger);
        let mut best = -10.0;
        let mut selected = None;
        let mut preferred = None;
        let mut best_rank = priorities.len();
        let mut unknown = false;
        for (index, name) in slots.enumerate() {
            let Some(name) = name else { continue };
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
