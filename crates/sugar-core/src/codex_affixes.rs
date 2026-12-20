//! Stable candidate-level evidence for zero-system and seasonal affix exclusions.
use crate::BoardFingerprint;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum AffixFamily {
    Tyrant,
    Elite,
    Disease,
    Loss,
    Decay,
    Rage,
    Armor,
    Revenge,
    Careless,
    Anxiety,
}

impl AffixFamily {
    pub const ALL: [Self; 10] = [
        Self::Tyrant,
        Self::Elite,
        Self::Disease,
        Self::Loss,
        Self::Decay,
        Self::Rage,
        Self::Armor,
        Self::Revenge,
        Self::Careless,
        Self::Anxiety,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Tyrant => "tyrant",
            Self::Elite => "elite",
            Self::Disease => "disease",
            Self::Loss => "loss",
            Self::Decay => "decay",
            Self::Rage => "rage",
            Self::Armor => "armor",
            Self::Revenge => "revenge",
            Self::Careless => "careless",
            Self::Anxiety => "anxiety",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|family| family.name() == name)
    }

    pub const fn max_tier(self) -> u8 {
        match self {
            Self::Tyrant | Self::Elite | Self::Disease | Self::Loss => 4,
            Self::Decay => 3,
            Self::Rage | Self::Armor | Self::Revenge => 2,
            Self::Careless | Self::Anxiety => 1,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AffixThresholds([u8; 10]);

pub type AffixExclusions = AffixThresholds;

impl AffixThresholds {
    pub fn new(values: impl IntoIterator<Item = (AffixFamily, u8)>) -> Self {
        let mut exclusions = Self::default();
        for (family, tier) in values {
            if (1..=family.max_tier()).contains(&tier) {
                exclusions.0[family as usize] = tier;
            }
        }
        exclusions
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|tier| *tier == 0)
    }

    pub fn threshold(&self, family: AffixFamily) -> Option<u8> {
        let value = self.0[family as usize];
        (value != 0).then_some(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VisibleAffix {
    pub family: AffixFamily,
    pub tier: u8,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AffixEvidence {
    pub visible: Vec<VisibleAffix>,
    pub unread_rows: usize,
    pub unread_full_rows: usize,
    pub unread_tiers: Vec<AffixFamily>,
    pub bottom_clear: bool,
}

impl AffixEvidence {
    pub(crate) fn needs_scroll(&self, rules: AffixRules<'_>) -> bool {
        !self.bottom_clear
            && !self.visible.is_empty()
            && !self.has_unread(rules, true)
            && self.assess(rules) == AffixAssessment::Unread
    }

    pub(crate) fn extend_visible(&self, visible: &mut Vec<VisibleAffix>) {
        for &affix in &self.visible {
            if !visible.contains(&affix) {
                visible.push(affix);
            }
        }
    }

    pub(crate) fn assess(&self, rules: AffixRules<'_>) -> AffixAssessment {
        rules.assess(
            &self.visible,
            self.bottom_clear && !self.has_unread(rules, false),
        )
    }

    fn has_unread(&self, rules: AffixRules<'_>, full_rows: bool) -> bool {
        let rows = if full_rows {
            self.unread_full_rows
        } else {
            self.unread_rows
        };
        rows > self
            .unread_tiers
            .iter()
            .filter(|family| {
                rules.excluded.threshold(**family).is_none()
                    && rules.required.threshold(**family).is_none()
            })
            .count()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct AffixRules<'a> {
    pub excluded: &'a AffixThresholds,
    pub required: &'a AffixThresholds,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AffixAssessment {
    Passed,
    Rejected,
    Unread,
}

impl AffixRules<'_> {
    pub fn active(self) -> bool {
        !self.excluded.is_empty() || !self.required.is_empty()
    }

    pub fn excluded_hit(self, visible: &[VisibleAffix]) -> bool {
        visible.iter().any(|entry| {
            self.excluded
                .threshold(entry.family)
                .is_some_and(|tier| entry.tier >= tier)
        })
    }

    fn assess(self, visible: &[VisibleAffix], complete: bool) -> AffixAssessment {
        let matches = |entry: &VisibleAffix, rules: &AffixThresholds| {
            rules
                .threshold(entry.family)
                .is_some_and(|tier| entry.tier >= tier)
        };
        if self.excluded_hit(visible) {
            return AffixAssessment::Rejected;
        }
        let requirements_met = AffixFamily::ALL.into_iter().all(|family| {
            self.required.threshold(family).is_none()
                || visible
                    .iter()
                    .any(|entry| entry.family == family && matches(entry, self.required))
        });
        if requirements_met && (complete || self.excluded.is_empty()) {
            AffixAssessment::Passed
        } else if complete {
            AffixAssessment::Rejected
        } else {
            AffixAssessment::Unread
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AffixSignature {
    pub header: BoardFingerprint,
    pub body: BoardFingerprint,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CandidateBase {
    Unread,
    NoStorage,
    WrongMap,
    Rejected,
    Eligible,
}

#[derive(Clone, Copy)]
pub(crate) struct AffixCard<'a> {
    pub signature: Option<AffixSignature>,
    pub affixes: Option<&'a AffixEvidence>,
    pub base: CandidateBase,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ScanStep {
    Wait,
    Hold,
    Scroll(usize),
    Choose(usize),
    Rejected,
}

const ORDER: [usize; 3] = [1, 0, 2];

#[derive(Clone, Debug)]
struct ScanRecord {
    status: AffixAssessment,
    top_unread: bool,
    visible: Vec<VisibleAffix>,
    scrolled: bool,
    read_sequence: u64,
}

#[derive(Clone, Copy, Debug)]
struct Scroll {
    index: usize,
    at: u64,
    sequence: u64,
    first_read: Option<u64>,
    stable: Option<(AffixSignature, u64, u64)>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AffixScan {
    signatures: Option<[AffixSignature; 3]>,
    rules: Option<(AffixThresholds, AffixThresholds)>,
    records: [Option<ScanRecord>; 3],
    scroll: Option<Scroll>,
    unread_since: Option<u64>,
}

#[derive(Clone, Copy)]
pub(crate) struct ScanContext {
    pub now: u64,
    pub sequence: u64,
    pub debug: bool,
}

impl AffixScan {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn scan(
        &mut self,
        cards: [AffixCard<'_>; 3],
        rules: AffixRules<'_>,
        ctx: ScanContext,
    ) -> ScanStep {
        let [Some(a), Some(b), Some(c)] = cards.map(|card| card.signature) else {
            return self.wait_unread(ctx);
        };
        let signatures = [a, b, c];
        if self.rules.as_ref().map(|(a, b)| (a, b)) != Some((rules.excluded, rules.required)) {
            self.reset();
            self.rules = Some((rules.excluded.clone(), rules.required.clone()));
        }
        if let Some(before) = self.signatures
            && before
                .iter()
                .zip(signatures)
                .enumerate()
                .any(|(index, (old, new))| {
                    *old != new
                        && !self.scroll.is_some_and(|pending| {
                            pending.index == index && old.header == new.header
                        })
                })
        {
            self.reset();
            return ScanStep::Wait;
        }
        self.signatures = Some(signatures);
        if let Some(mut pending) = self.scroll {
            if ctx.sequence == pending.sequence || ctx.now.saturating_sub(pending.at) < 650 {
                return ScanStep::Wait;
            }
            let current = signatures[pending.index];
            let stable = pending.stable.is_some_and(|(signature, seq, at)| {
                signature == current && seq != ctx.sequence && ctx.now.saturating_sub(at) >= 250
            });
            let elapsed = ctx
                .now
                .saturating_sub(*pending.first_read.get_or_insert(ctx.now));
            if !stable {
                if pending
                    .stable
                    .is_none_or(|(signature, _, _)| signature != current)
                {
                    pending.stable = Some((current, ctx.sequence, ctx.now));
                }
                self.scroll = Some(pending);
                return if !ctx.debug && elapsed >= 2500 {
                    ScanStep::Hold
                } else {
                    ScanStep::Wait
                };
            }
            let record = self.records[pending.index]
                .as_mut()
                .expect("record before scroll");
            read_bottom(record, cards[pending.index], rules, ctx.sequence, stable);
            self.scroll = None;
        }

        for index in ORDER {
            let card = cards[index];
            if matches!(
                card.base,
                CandidateBase::Rejected | CandidateBase::NoStorage | CandidateBase::WrongMap
            ) || card.base == CandidateBase::Unread && self.records[index].is_none()
            {
                continue;
            }
            if self.records[index].is_none() {
                let Some(observed) = card.affixes else {
                    continue;
                };
                let status = rules.assess(&observed.visible, false);
                let top_unread = observed.has_unread(rules, true);
                if status == AffixAssessment::Unread && top_unread {
                    continue;
                }
                self.records[index] = Some(ScanRecord {
                    status,
                    top_unread,
                    visible: observed.visible.clone(),
                    scrolled: false,
                    read_sequence: ctx.sequence,
                });
                if status == AffixAssessment::Unread {
                    return self.start_scroll(index, ctx);
                }
            }
            let record = self.records[index].as_mut().expect("existing record");
            if record.scrolled
                && record.status == AffixAssessment::Unread
                && record.read_sequence != ctx.sequence
            {
                read_bottom(record, card, rules, ctx.sequence, true);
            }
            if record.status == AffixAssessment::Passed {
                self.unread_since = None;
                return ScanStep::Choose(index);
            }
        }
        if cards.iter().zip(&self.records).any(|(card, record)| {
            card.base == CandidateBase::Unread
                || (card.base == CandidateBase::Eligible
                    && record
                        .as_ref()
                        .is_none_or(|r| r.status == AffixAssessment::Unread))
        }) {
            self.wait_unread(ctx)
        } else {
            ScanStep::Rejected
        }
    }

    fn wait_unread(&mut self, ctx: ScanContext) -> ScanStep {
        let since = *self.unread_since.get_or_insert(ctx.now);
        if !ctx.debug && ctx.now.saturating_sub(since) >= 2500 {
            ScanStep::Hold
        } else {
            ScanStep::Wait
        }
    }

    fn start_scroll(&mut self, index: usize, ctx: ScanContext) -> ScanStep {
        self.scroll = Some(Scroll {
            index,
            at: ctx.now,
            sequence: ctx.sequence,
            first_read: None,
            stable: None,
        });
        ScanStep::Scroll(index)
    }
}

fn read_bottom(
    record: &mut ScanRecord,
    card: AffixCard<'_>,
    rules: AffixRules<'_>,
    sequence: u64,
    stable: bool,
) {
    record.scrolled = true;
    record.read_sequence = sequence;
    if !stable
        || matches!(
            card.base,
            CandidateBase::Rejected | CandidateBase::NoStorage | CandidateBase::WrongMap
        )
    {
        return;
    }
    let Some(affixes) = card.affixes else { return };
    affixes.extend_visible(&mut record.visible);
    let complete = affixes.bottom_clear && !affixes.has_unread(rules, false) && !record.top_unread;
    record.status = rules.assess(&record.visible, complete);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_requirements_must_be_seen_and_exclusions_reject_even_a_partial_read() {
        use AffixFamily::{Anxiety, Armor, Elite};
        let required = AffixThresholds::new([(Elite, 2), (Armor, 1)]);
        let excluded = AffixThresholds::new([(Anxiety, 1)]);
        let rules = AffixRules {
            excluded: &excluded,
            required: &required,
        };
        let elite = VisibleAffix {
            family: Elite,
            tier: 2,
        };
        let armor = VisibleAffix {
            family: Armor,
            tier: 1,
        };
        let anxiety = VisibleAffix {
            family: Anxiety,
            tier: 1,
        };
        let mut read = AffixEvidence {
            visible: vec![elite],
            ..Default::default()
        };
        assert_eq!(read.assess(rules), AffixAssessment::Unread);
        read.bottom_clear = true;
        assert_eq!(read.assess(rules), AffixAssessment::Rejected);
        read.visible.push(armor);
        assert_eq!(read.assess(rules), AffixAssessment::Passed);
        read.unread_rows = 1;
        read.unread_tiers.push(Elite);
        assert_eq!(read.assess(rules), AffixAssessment::Unread);
        let no_exclusions = AffixThresholds::default();
        assert_eq!(
            read.assess(AffixRules {
                excluded: &no_exclusions,
                required: &required
            }),
            AffixAssessment::Passed
        );
        read.visible.push(anxiety);
        assert_eq!(read.assess(rules), AffixAssessment::Rejected);
    }
}
