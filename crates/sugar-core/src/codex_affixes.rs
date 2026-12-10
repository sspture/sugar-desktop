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
pub struct AffixExclusions([u8; 10]);

impl AffixExclusions {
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
    pub fn has_unread(&self, rules: &AffixExclusions, full_rows: bool) -> bool {
        let rows = if full_rows {
            self.unread_full_rows
        } else {
            self.unread_rows
        };
        rows > self
            .unread_tiers
            .iter()
            .filter(|family| rules.threshold(**family).is_none())
            .count()
    }

    pub fn hits(&self, rules: &AffixExclusions) -> impl Iterator<Item = VisibleAffix> + '_ {
        let rules = rules.clone();
        self.visible.iter().copied().filter(move |entry| {
            rules
                .threshold(entry.family)
                .is_some_and(|tier| entry.tier >= tier)
        })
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
    Rejected,
    Eligible,
}

#[derive(Clone, Copy)]
pub(crate) struct AffixCard<'a> {
    pub signature: Option<AffixSignature>,
    pub affixes: Option<&'a AffixEvidence>,
    pub base: CandidateBase,
    pub ordinary: bool,
    pub no_storage: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ScanStep {
    Wait,
    Hold,
    Scroll(usize),
    Choose { index: usize, fallback: bool },
    Rejected,
}

const ORDER: [usize; 3] = [1, 0, 2];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Status {
    Unread,
    Rejected,
    NoStorage,
    Excluded,
    Eligible,
}

#[derive(Clone, Debug)]
struct ScanRecord {
    status: Status,
    top_unread: bool,
    visible: Vec<VisibleAffix>,
    complete: bool,
    scrolled: bool,
    storage_confirmed: bool,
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
    rules: Option<AffixExclusions>,
    records: [Option<ScanRecord>; 3],
    scroll: Option<Scroll>,
    unread_since: Option<u64>,
}

#[derive(Clone, Copy)]
pub(crate) struct ScanContext {
    pub now: u64,
    pub sequence: u64,
    pub free: bool,
    pub debug: bool,
    pub provisional_god: bool,
}

impl AffixScan {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn excluded_on_candidate(
        &self,
        index: usize,
        current: Option<AffixSignature>,
    ) -> bool {
        let Some(current) = current else { return false };
        self.signatures
            .is_some_and(|previous| previous[index].header == current.header)
            && self.records[index]
                .as_ref()
                .is_some_and(|record| record.status == Status::Excluded)
    }

    pub(crate) fn scan(
        &mut self,
        cards: [AffixCard<'_>; 3],
        rules: &AffixExclusions,
        ctx: ScanContext,
    ) -> ScanStep {
        let [Some(a), Some(b), Some(c)] = cards.map(|card| card.signature) else {
            return self.wait_unread(ctx);
        };
        let signatures = [a, b, c];
        if self.rules.as_ref() != Some(rules) {
            self.reset();
            self.rules = Some(rules.clone());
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
            if !stable && !(ctx.free && !ctx.debug && elapsed >= 2500) {
                if pending
                    .stable
                    .is_none_or(|(signature, _, _)| signature != current)
                {
                    pending.stable = Some((current, ctx.sequence, ctx.now));
                }
                self.scroll = Some(pending);
                return if !ctx.free && !ctx.debug && elapsed >= 2500 {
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
            if self.records[index].is_none() {
                match card.base {
                    CandidateBase::Unread => continue,
                    CandidateBase::Rejected | CandidateBase::NoStorage => {
                        self.records[index] = Some(ScanRecord {
                            status: if card.base == CandidateBase::NoStorage {
                                Status::NoStorage
                            } else {
                                Status::Rejected
                            },
                            top_unread: false,
                            visible: Vec::new(),
                            complete: false,
                            scrolled: false,
                            storage_confirmed: false,
                            read_sequence: ctx.sequence,
                        });
                        continue;
                    }
                    CandidateBase::Eligible => {}
                }
                let Some(observed) = card.affixes else {
                    continue;
                };
                let excluded = observed.hits(rules).next().is_some();
                let top_unread = observed.has_unread(rules, true);
                if !ctx.free && !excluded && top_unread {
                    continue;
                }
                self.records[index] = Some(ScanRecord {
                    status: if excluded {
                        Status::Excluded
                    } else {
                        Status::Unread
                    },
                    top_unread,
                    visible: observed.visible.clone(),
                    complete: false,
                    scrolled: false,
                    storage_confirmed: false,
                    read_sequence: ctx.sequence,
                });
                if !excluded {
                    return self.start_scroll(index, ctx);
                }
            }
            let record = self.records[index].as_mut().expect("existing record");
            if !ctx.free
                && record.scrolled
                && record.status == Status::Unread
                && record.read_sequence != ctx.sequence
            {
                read_bottom(record, card, rules, ctx.sequence, true);
            }
            if record.status == Status::Eligible {
                self.unread_since = None;
                return ScanStep::Choose {
                    index,
                    fallback: false,
                };
            }
        }

        let unknown = self
            .records
            .iter()
            .any(|record| record.as_ref().is_none_or(|r| r.status == Status::Unread));
        if !ctx.free {
            return if unknown {
                self.wait_unread(ctx)
            } else {
                ScanStep::Rejected
            };
        }
        if unknown && ctx.debug {
            return ScanStep::Wait;
        }
        let excluded = ORDER
            .into_iter()
            .filter(|i| {
                self.records[*i]
                    .as_ref()
                    .is_some_and(|r| r.status == Status::Excluded)
            })
            .collect::<Vec<_>>();
        if !unknown && excluded.is_empty() {
            return if ctx.provisional_god
                && self
                    .records
                    .iter()
                    .all(|r| r.as_ref().is_some_and(|r| r.status == Status::NoStorage))
            {
                ScanStep::Choose {
                    index: 1,
                    fallback: true,
                }
            } else {
                ScanStep::Hold
            };
        }
        for &index in &excluded {
            if self.records[index].as_ref().is_some_and(|r| !r.scrolled) {
                return self.start_scroll(index, ctx);
            }
        }
        let partial = unknown
            || excluded
                .iter()
                .any(|i| self.records[*i].as_ref().is_none_or(|r| !r.complete));
        let eligible = if partial {
            let since = *self.unread_since.get_or_insert(ctx.now);
            if ctx.now.saturating_sub(since) < 2500 {
                return ScanStep::Wait;
            }
            ORDER
                .into_iter()
                .filter(|i| {
                    self.records[*i]
                        .as_ref()
                        .is_some_and(|r| r.storage_confirmed)
                })
                .collect()
        } else {
            excluded
        };
        eligible
            .into_iter()
            .min_by_key(|i| {
                let visible = &self.records[*i].as_ref().expect("ranked record").visible;
                let mut hits = (0, 0);
                for entry in visible {
                    if rules
                        .threshold(entry.family)
                        .is_some_and(|t| entry.tier >= t)
                    {
                        hits.0 += 1;
                        hits.1 = hits.1.max(entry.tier);
                    }
                }
                hits
            })
            .map_or(ScanStep::Wait, |index| ScanStep::Choose {
                index,
                fallback: true,
            })
    }

    fn wait_unread(&mut self, ctx: ScanContext) -> ScanStep {
        let since = *self.unread_since.get_or_insert(ctx.now);
        if !ctx.debug && !ctx.free && ctx.now.saturating_sub(since) >= 2500 {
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
    rules: &AffixExclusions,
    sequence: u64,
    stable: bool,
) {
    record.scrolled = true;
    record.read_sequence = sequence;
    record.storage_confirmed = stable && card.ordinary;
    if stable && card.no_storage {
        record.status = Status::NoStorage;
        record.complete = false;
        return;
    }
    let Some(affixes) = card.affixes.filter(|_| stable) else {
        record.status = Status::Unread;
        record.complete = false;
        return;
    };
    for affix in &affixes.visible {
        if !record.visible.contains(affix) {
            record.visible.push(*affix);
        }
    }
    let excluded = record.visible.iter().any(|entry| {
        rules
            .threshold(entry.family)
            .is_some_and(|t| entry.tier >= t)
    });
    record.complete =
        affixes.bottom_clear && !affixes.has_unread(rules, false) && !record.top_unread;
    record.status = if excluded {
        Status::Excluded
    } else if record.complete {
        Status::Eligible
    } else {
        Status::Unread
    };
}
