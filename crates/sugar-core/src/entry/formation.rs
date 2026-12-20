use super::{EntryConfig, FORMATION_EVIDENCE_TIMEOUT_MS, PauseReason, RuleDecision};
use crate::GoalActor;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FormationSlot {
    Left,
    Middle,
    Right,
}

impl FormationSlot {
    pub const ALL: [Self; 3] = [Self::Left, Self::Middle, Self::Right];

    pub fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
        }
    }

    pub fn label(self) -> &'static str {
        ["左侧", "中间", "右侧"][self.index()]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormationJob {
    Vanguard,
    Guardian,
    Ranger,
    Hunter,
    Mystic,
    Controller,
}

impl FormationJob {
    pub fn label(self) -> &'static str {
        match self {
            Self::Vanguard => "前锋",
            Self::Guardian => "守卫",
            Self::Ranger => "游侠",
            Self::Hunter => "猎人",
            Self::Mystic => "奥义师",
            Self::Controller => "操控师",
        }
    }

    fn row(self) -> u8 {
        match self {
            Self::Vanguard | Self::Guardian => 0,
            Self::Ranger | Self::Hunter => 1,
            Self::Mystic | Self::Controller => 2,
        }
    }
}

/// The three entries are game formation slots, ordered from top to bottom in combat.
pub fn formation_order(jobs: [FormationJob; 3]) -> [FormationSlot; 3] {
    let mut order = FormationSlot::ALL;
    order.sort_by_key(|slot| jobs[slot.index()].row());
    order
}

fn actor_for_slot(jobs: [FormationJob; 3], slot: FormationSlot) -> GoalActor {
    let rank = formation_order(jobs)
        .iter()
        .position(|&i| i == slot)
        .unwrap();
    [GoalActor::Top, GoalActor::Middle, GoalActor::Bottom][rank]
}

/// A national client character selected by name in the saved plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CultivationTarget(usize);

const ROSTER: &[(&str, FormationJob)] = &[
    ("安妮卡", FormationJob::Vanguard),
    ("凛", FormationJob::Vanguard),
    ("梅铃", FormationJob::Vanguard),
    ("欧文", FormationJob::Vanguard),
    ("友纪", FormationJob::Vanguard),
    ("小春", FormationJob::Vanguard),
    ("阿拉贝拉", FormationJob::Vanguard),
    ("罗丝薇瑟", FormationJob::Vanguard),
    ("卡利佩", FormationJob::Guardian),
    ("麦格纳", FormationJob::Guardian),
    ("艾米尔", FormationJob::Guardian),
    ("玛丽贝儿", FormationJob::Guardian),
    ("阿黛尔海特", FormationJob::Guardian),
    ("九", FormationJob::Guardian),
    ("赛琳娜", FormationJob::Ranger),
    ("维罗妮卡", FormationJob::Ranger),
    ("贝丽尔", FormationJob::Ranger),
    ("雨果", FormationJob::Ranger),
    ("绯", FormationJob::Ranger),
    ("希露德", FormationJob::Ranger),
    ("海德玛丽", FormationJob::Ranger),
    ("卢克", FormationJob::Hunter),
    ("卢卡斯", FormationJob::Hunter),
    ("蕾诺娅", FormationJob::Hunter),
    ("黛安娜", FormationJob::Hunter),
    ("赛雷妮尔", FormationJob::Hunter),
    ("达莉安", FormationJob::Hunter),
    ("特莱莎", FormationJob::Mystic),
    ("千鹤", FormationJob::Mystic),
    ("凯隆", FormationJob::Mystic),
    ("泰妮布里雅", FormationJob::Mystic),
    ("莉妲", FormationJob::Mystic),
    ("奥尔加", FormationJob::Mystic),
    ("尼娅", FormationJob::Controller),
    ("奥莱娅", FormationJob::Controller),
    ("米卡", FormationJob::Controller),
    ("卡修斯", FormationJob::Controller),
    ("娜嘉", FormationJob::Controller),
    ("蕾伊", FormationJob::Controller),
    ("蒂菲拉", FormationJob::Controller),
    ("布蕾兹贝尔", FormationJob::Controller),
];

impl CultivationTarget {
    pub fn names() -> impl Iterator<Item = &'static str> {
        ROSTER.iter().map(|&(name, _)| name)
    }

    pub fn from_name(name: &str) -> Option<Self> {
        ROSTER
            .iter()
            .position(|&(label, _)| name == label)
            .map(Self)
    }

    pub fn name(self) -> &'static str {
        ROSTER[self.0].0
    }

    pub fn job(self) -> FormationJob {
        ROSTER[self.0].1
    }
}

impl serde::Serialize for CultivationTarget {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

impl<'de> serde::Deserialize<'de> for CultivationTarget {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::from_name(&name).ok_or_else(|| serde::de::Error::custom("未知主战员"))
    }
}

fn complete_members(members: [Option<CultivationTarget>; 3]) -> Option<[CultivationTarget; 3]> {
    let [Some(left), Some(middle), Some(right)] = members else {
        return None;
    };
    (left != middle && middle != right && left != right).then_some([left, middle, right])
}

pub fn ordered_formation(
    members: [Option<CultivationTarget>; 3],
) -> Option<[CultivationTarget; 3]> {
    let members = complete_members(members)?;
    Some(formation_order(members.map(CultivationTarget::job)).map(|slot| members[slot.index()]))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegisteredFormation {
    jobs: [FormationJob; 3],
    actor: GoalActor,
}

impl RegisteredFormation {
    pub fn new(members: [Option<CultivationTarget>; 3], target: CultivationTarget) -> Option<Self> {
        let members = complete_members(members)?;
        let slot = FormationSlot::ALL
            .into_iter()
            .find(|slot| members[slot.index()] == target)?;
        let jobs = members.map(CultivationTarget::job);
        Some(Self {
            jobs,
            actor: actor_for_slot(jobs, slot),
        })
    }

    pub fn actor(self) -> GoalActor {
        self.actor
    }

    pub(super) fn conflicts(self, observed: [Option<FormationJob>; 3]) -> bool {
        observed
            .into_iter()
            .zip(self.jobs)
            .any(|(seen, registered)| seen.is_some_and(|seen| seen != registered))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CultivationSource {
    TemporaryManual,
    RegisteredFormation,
    JobIcons,
    LegacyManual,
}

impl CultivationSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::TemporaryManual => "本次手选",
            Self::RegisteredFormation => "已登记编队",
            Self::JobIcons => "游戏编队职业图标",
            Self::LegacyManual => "手动培养位设置",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CultivationPosition {
    pub actor: GoalActor,
    pub source: CultivationSource,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Formation {
    jobs: Option<[FormationJob; 3]>,
    manual: Option<GoalActor>,
    observed: Option<GoalActor>,
}

impl Formation {
    pub(crate) fn position(&self, cfg: &EntryConfig) -> Option<CultivationPosition> {
        let (actor, source) = if let Some(actor) = self.manual {
            (actor, CultivationSource::TemporaryManual)
        } else if let Some(registered) = cfg.registered_formation {
            (registered.actor(), CultivationSource::RegisteredFormation)
        } else {
            (self.observed?, CultivationSource::JobIcons)
        };
        Some(CultivationPosition { actor, source })
    }

    pub(crate) fn choose_for_run(&mut self, actor: GoalActor) {
        self.manual = Some(actor);
    }

    pub(super) fn new_entry(&mut self) {
        self.observed = None;
    }

    pub(super) fn check(
        &mut self,
        target: CultivationTarget,
        slot: Option<FormationSlot>,
        jobs: [Option<FormationJob>; 3],
        elapsed: u64,
    ) -> Option<RuleDecision> {
        let Some(slot) = slot else {
            return Some(RuleDecision::Hold(PauseReason::FormationBlocked(
                "请先指定方案角色在编队中的左、中或右格",
            )));
        };
        if self.jobs.is_some_and(|old| {
            jobs.iter()
                .zip(old)
                .any(|(job, old)| job.is_some_and(|job| job != old))
        }) {
            self.jobs = None;
            self.manual = None;
            self.observed = None;
        }
        let expected = target.job();
        if let Some(actual) = jobs[slot.index()].filter(|&job| job != expected) {
            self.observed = None;
            self.manual = None;
            return Some(RuleDecision::Hold(PauseReason::FormationBlocked(
                job_conflict(slot, actual),
            )));
        }
        if let [Some(left), Some(middle), Some(right)] = jobs {
            let jobs = [left, middle, right];
            self.jobs = Some(jobs);
            self.observed = Some(actor_for_slot(jobs, slot));
            return None;
        }
        if self.manual.is_some() || self.observed.is_some() {
            None
        } else if elapsed < FORMATION_EVIDENCE_TIMEOUT_MS {
            Some(RuleDecision::Idle)
        } else {
            Some(manual_position())
        }
    }
}

fn job_conflict(slot: FormationSlot, actual: FormationJob) -> &'static str {
    macro_rules! label {
        ($slot:literal) => {
            match actual {
                FormationJob::Vanguard => concat!("编队", $slot, "读到前锋，请核对培养角色"),
                FormationJob::Guardian => concat!("编队", $slot, "读到守卫，请核对培养角色"),
                FormationJob::Ranger => concat!("编队", $slot, "读到游侠，请核对培养角色"),
                FormationJob::Hunter => concat!("编队", $slot, "读到猎人，请核对培养角色"),
                FormationJob::Mystic => concat!("编队", $slot, "读到奥义师，请核对培养角色"),
                FormationJob::Controller => concat!("编队", $slot, "读到操控师，请核对培养角色"),
            }
        };
    }
    match slot {
        FormationSlot::Left => label!("左侧"),
        FormationSlot::Middle => label!("中间"),
        FormationSlot::Right => label!("右侧"),
    }
}

pub(crate) fn manual_position() -> RuleDecision {
    RuleDecision::Hold(PauseReason::FormationPosition)
}

#[cfg(test)]
mod tests {
    use super::*;
    use FormationJob::*;

    #[test]
    fn a_changed_formation_replaces_the_manual_position_and_validates_the_selected_job() {
        let mut formation = Formation::default();
        let cfg = EntryConfig::default();
        let target = CultivationTarget::from_name("海德玛丽").unwrap();
        let slot = Some(FormationSlot::Middle);
        let initial = [Guardian, Ranger, Controller].map(Some);
        assert!(formation.check(target, slot, initial, 650).is_none());
        assert_eq!(formation.position(&cfg).unwrap().actor, GoalActor::Middle);
        assert!(
            formation
                .check(target, slot, [None; 3], FORMATION_EVIDENCE_TIMEOUT_MS)
                .is_none()
        );
        assert_eq!(formation.position(&cfg).unwrap().actor, GoalActor::Middle);
        formation.new_entry();
        assert!(matches!(
            formation.check(target, slot, [None; 3], FORMATION_EVIDENCE_TIMEOUT_MS),
            Some(RuleDecision::Hold(PauseReason::FormationPosition))
        ));
        formation.choose_for_run(GoalActor::Bottom);
        assert!(formation.check(target, slot, initial, 650).is_none());
        assert_eq!(formation.position(&cfg).unwrap().actor, GoalActor::Bottom);
        assert!(
            formation
                .check(target, slot, [Mystic, Ranger, Ranger].map(Some), 650)
                .is_none()
        );
        assert_eq!(formation.position(&cfg).unwrap().actor, GoalActor::Top);
        assert_eq!(formation.manual, None);
        assert!(matches!(
            formation.check(target, slot, [None, Some(Guardian), Some(Ranger)], 650),
            Some(RuleDecision::Hold(PauseReason::FormationBlocked(_)))
        ));
        assert_eq!(formation.position(&cfg), None);
    }

    #[test]
    fn registered_positions_preserve_formation_order_within_each_job_group() {
        let mayor = CultivationTarget::from_name("海德玛丽").unwrap();
        for (names, actor) in [
            (["米卡", "海德玛丽", "罗丝薇瑟"], GoalActor::Middle),
            (["九", "海德玛丽", "罗丝薇瑟"], GoalActor::Bottom),
            (["海德玛丽", "米卡", "特莱莎"], GoalActor::Top),
            (["九", "绯", "海德玛丽"], GoalActor::Bottom),
            (["九", "海德玛丽", "绯"], GoalActor::Middle),
        ] {
            let members = names.map(CultivationTarget::from_name);
            let registered = RegisteredFormation::new(members, mayor).unwrap();
            let ordered = ordered_formation(members).unwrap();
            assert_eq!(registered.actor(), actor);
            assert_eq!(
                ordered[match actor {
                    GoalActor::Top => 0,
                    GoalActor::Middle => 1,
                    GoalActor::Bottom => 2,
                }],
                mayor
            );
        }
        for names in [
            ["九", "九", "海德玛丽"],
            ["九", "不存在", "海德玛丽"],
            ["九", "罗丝薇瑟", "米卡"],
        ] {
            assert!(
                RegisteredFormation::new(names.map(CultivationTarget::from_name), mayor).is_none()
            );
        }
    }
}
