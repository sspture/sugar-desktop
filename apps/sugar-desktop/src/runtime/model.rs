use std::{
    borrow::Cow,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sugar_core::route_events::{EventDecision, EventIdentity, EventReviewIssue, EventTitle};
use sugar_core::route_map::{RouteNode, RoutePick};
use sugar_core::route_survey::SurveyPoint;
use sugar_core::route_survey_runtime::{RouteChart, RouteDecision, RouteDecisionState};
use sugar_core::{
    ActionTag, DeliveryReport, EngineStep, GoalLedger, PageId, PauseReason, ReceiptEvidence,
    Recovery, WaitReason,
};
use sugar_driver::{DriverError, InstanceInfo};
use sugar_runner::{Diagnosis, InputRejection, RunEvent, RunState, RunStatus, SceneTransition};

use super::plan::{CultivationProfileView, GoalRow, PlanView, goal_rows};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionMode {
    #[default]
    ReadOnly,
    InputEnabled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceSource {
    Mumu,
    LdPlayer,
    Adb,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectRequest {
    pub source: DeviceSource,
    pub route_navigation: Option<bool>,
    #[serde(default)]
    pub mode: ConnectionMode,
    pub instance_id: Option<u32>,
    pub instance_list_id: Option<u64>,
    pub adb_serial: Option<String>,
    pub adb_path: Option<String>,
    #[serde(skip)]
    pub(crate) mumu_home: Option<std::path::PathBuf>,
    #[serde(skip)]
    pub(crate) ld_home: Option<std::path::PathBuf>,
    #[serde(default)]
    pub approved: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WatchdogPolicy {
    Pause,
    RestartRound { protect_qualified: bool },
    AdbRestart,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlAction {
    Start,
    Pause,
    Resume,
    CultivateTop,
    CultivateMiddle,
    CultivateBottom,
    Stop,
}

impl ControlAction {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Start => "开始运行",
            Self::Pause => "暂停运行",
            Self::Resume => "继续运行",
            Self::CultivateTop => "本次培养上位并继续",
            Self::CultivateMiddle => "本次培养中位并继续",
            Self::CultivateBottom => "本次培养下位并继续",
            Self::Stop => "停止运行",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRequest {
    pub action: ControlAction,
    #[serde(default)]
    pub battle: sugar_core::combat::CombatConfig,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceRow {
    pub id: u32,
    pub name: String,
    pub running: bool,
    pub process_started: bool,
    pub adb_port: Option<u16>,
    pub adb_serial: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceList {
    pub list_id: u64,
    pub same_installation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installation_key: Option<String>,
    pub instances: Vec<InstanceRow>,
    pub issue: Option<InstanceIssue>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InstanceIssue {
    MissingInstallation,
    InvalidDirectory,
    MissingManager,
    AmbiguousInstallation,
    QueryFailed,
    Timeout,
    UnsupportedResponse,
}

impl InstanceIssue {
    pub(super) fn discovery(error: DriverError) -> Self {
        match error {
            DriverError::BackendUnavailable("MuMu installation" | "LDPlayer installation") => {
                Self::MissingInstallation
            }
            DriverError::BackendUnavailable(
                "MuMu installation directory" | "LDPlayer installation directory",
            ) => Self::InvalidDirectory,
            DriverError::BackendUnavailable("mumu-cli.exe" | "LDPlayer manager") => {
                Self::MissingManager
            }
            DriverError::BackendUnavailable(
                "multiple MuMu installations" | "multiple LDPlayer installations",
            ) => Self::AmbiguousInstallation,
            _ => Self::QueryFailed,
        }
    }

    pub(super) fn query(error: DriverError) -> Self {
        match error {
            DriverError::DeadlineExceeded => Self::Timeout,
            DriverError::Transport(
                "invalid MuMu instance JSON"
                | "invalid MuMu instance ID"
                | "mismatched MuMu instance ID"
                | "duplicate MuMu instance ID"
                | "invalid LDPlayer instance list",
            ) => Self::UnsupportedResponse,
            _ => Self::QueryFailed,
        }
    }

    pub(super) fn message(self) -> &'static str {
        match self {
            Self::MissingInstallation => "未找到 MuMu，请选择安装目录。",
            Self::InvalidDirectory => "MuMu 安装目录已失效，请重新选择或恢复自动查找。",
            Self::MissingManager => "未找到 MuMu 管理工具，请检查安装目录。",
            Self::AmbiguousInstallation => "发现多个 MuMu 安装，请指定要使用的安装目录。",
            Self::QueryFailed => "无法读取 MuMu 实例，请重试。",
            Self::Timeout => "MuMu 响应超时，请稍后刷新。",
            Self::UnsupportedResponse => "无法读取当前 MuMu 版本的实例信息。",
        }
    }
}

impl From<InstanceInfo> for InstanceRow {
    fn from(info: InstanceInfo) -> Self {
        let adb_serial = info.adb_serial();
        Self {
            id: info.id,
            name: info.name,
            running: info.running,
            process_started: info.process_started,
            adb_port: info.adb_port,
            adb_serial,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PendingReceipt {
    pub id: String,
    pub action: String,
    #[serde(rename = "actionName")]
    pub action_name: &'static str,
}

impl From<ReceiptEvidence> for PendingReceipt {
    fn from(evidence: ReceiptEvidence) -> Self {
        Self {
            id: evidence.transaction.0.to_string(),
            action: format!("{:?}", evidence.action),
            action_name: action_label(evidence.action),
        }
    }
}

pub(super) fn action_label(action: ActionTag) -> &'static str {
    use ActionTag::*;
    match action {
        ClinicConfirm => "金币治疗",
        CodexSynthesis => "合成法典",
        CodexStore => "保存法典",
        ExtraRewardOpen => "打开额外奖励",
        ExtraRewardConfirm => "确认额外奖励",
        ShopRefreshConfirm => "商店付费刷新",
        PaidRewardConfirm => "确认付费购买",
        CodexReroll => "重新合成法典",
        RemovalConfirm => "确认删卡",
        RemovalPartialConfirm => "确认部分删卡",
        SeasonObservation => "赛季再次观测",
        RewardCodexProvisional => "领取过渡法典",
        CodexGodConfirm => "确认神之介入",
        Navigate => "页面操作",
        ShopRefresh => "刷新商店货架",
        HomeOpen => "打开游戏入口",
        BranchEntry => "进入分支",
        LoginEnter => "登录游戏",
        CodexReturn => "返回法典槽位",
        FormationExit => "退出编队",
        NightmareHide => "勾选噩梦模式不再显示",
        NightmareConfirm => "确认噩梦模式",
        EscapeClose => "关闭撤离菜单",
        OpenSafetyShop => "进入安全区商店",
        LeaveShop => "离开商店",
        SafetySkip => "离开安全区",
        CheckpointConfirm => "继续检查点结算",
        SkipReward => "跳过奖励",
        RefineFreeEquipment => "提炼装备",
        WaypointReturn => "返回上一级",
        ClinicReportConfirm => "确认治疗结果",
        EnterSeason => "进入赛季",
        WorkshopLeave => "离开记忆工作台",
        GearEngravingSkip => "跳过装备刻印",
        Reconnect => "断线重连",
        CloseNotice => "关闭提示",
        CloseInterrupt => "关闭游戏错误提示",
        CloseAnnouncement => "关闭公告",
        CloseCardDetail => "关闭卡牌详情",
        FlashEffectSkip => "跳过闪光",
        FlashEffectChoose => "选择闪光效果",
        BottomConfirm => "点击页面底部确认",
        SettlementContinue => "继续结算",
        UnknownSafeTap => "尝试轻点恢复",
        RecoveryBack => "尝试返回",
        CrystalCancel => "取消水晶消费",
        RouteSelect => "选择路线",
        TunnelNode => "选择隧道节点",
        TunnelRecord => "记录隧道路线",
        StoryContinue => "继续剧情",
        StorySafeTap => "剧情未推进，补点继续箭头",
        TeamModeSwitch => "切换编队模式",
        TeamEnter => "确认编队",
        CodexEnter => "进入零式探索",
        SeasonEnter => "进入赛季挑战",
        SeasonSelectionReturn => "返回赛季列表",
        BossSelect => "选择首领",
        EventTitleReveal => "展开事件标题",
        EventChoice => "选择事件选项",
        EventConfirm | EventFallbackConfirm => "确认当前事件选项",
        EventBadge => "选择事件奖励",
        SafetyShopProbe => "查看安全区商店",
        SafetyMeditation => "开始冥想",
        SafetyRest => "安全区休息",
        SafetyTrain => "安全区训练",
        SafetyGoldFlash => "选择金色闪光",
        MeditationConfirm => "确认冥想",
        StorageContinue => "处理存储数据",
        StorageDelete => "删除本轮未保留存档",
        ClinicExitAfterPayment => "治疗后离开",
        ExtraRewardCancel => "取消额外奖励",
        RemovalMemoryLimitCancel => "取消超限删卡",
        RemovalSafeSkip => "安全跳过删卡",
        RemovalPreviewSelect => "选择待删卡牌",
        PresetListSelect => "选择预设卡牌",
        ShopOpen => "查看货架商品",
        EscapeMenu => "打开撤离菜单",
        EscapeConfirm => "确认撤离",
        DiceCancel => "取消重掷",
        DiceContinue => "继续掷骰结果",
        FreeEquipmentRefresh => "刷新免费装备",
        SimpleRewardConfirm => "确认奖励",
        CopyActorConfirm => "确认复制角色",
        FreeRewardConfirm => "领取免费奖励",
        MemoryConfirm => "确认记忆奖励",
        CodexRewardSelect => "选择法典",
        CodexOpen => "打开法典界面",
        CodexReplace => "替换法典",
        FlashPresetConfirm => "确认预设闪光",
        CopyPresetConfirm => "确认复制",
        CopyPreviewClose => "关闭复制预览",
        FlashListRecovery => "重新打开闪光列表",
        BorrowedFlashSkip => "跳过借位闪光",
        ClinicCancel => "取消金币治疗",
        DesireReceiptClose => "关闭欲望卡领取提示",
        DesireInheritSkip => "跳过欲望卡继承",
        DesireReturn => "返回改选欲望卡",
        DesireLeave => "离开欲望奖励",
        DesireConfirm => "确认欲望卡",
        DesireActor => "选择欲望卡角色",
        DismissModal => "处理确认弹窗",
        PopupPreference => "勾选不再显示",
        ClinicOpen => "打开治疗界面",
        ClinicConsult => "免费咨询",
        WorkshopProcess => "加工记忆",
        WorkshopChange => "打开记忆更换",
        MemoryRefresh => "刷新记忆",
        MaskRefresh => "刷新面具或刻印",
        PromiseConfirm => "确认约定",
        ClinicSelectPatient => "选择治疗角色",
        BattleCardChoice => "选择战斗卡牌",
        ExplorationResultContinue => "继续探索结算",
        CollapseTreat => "治疗崩溃角色",
        CollapseContinue => "继续处理崩溃提示",
        BattleStart => "开始战斗",
        BattleAuto => "切换游戏自律",
        BattleSpeed => "开启战斗加速",
        BattlePlay => "打出手牌",
        BattleEndTurn => "结束回合",
        SortieOpen => "进入出击",
        SortieDifficulty => "选择出击难度",
        SortieStart => "开始出击",
        SortieContinue => "继续出击",
        EnemyInfoClose => "关闭怪物简介",
        EventCopyReceipt => "核实事件复制",
        MaskConfirm => "确认面具",
        MaskEngravingConfirm => "确认面具刻印",
        GearEngravingConfirm => "确认装备刻印",
        RewardReceipt => "核实奖励领取",
        CodexFreeClaim => "领取免费法典",
        TreasuryPickup => "领取宝库奖励",
        SelectCard => "选择卡牌",
        Scroll => "滑动列表",
        HoldSwipe => "长按滑动",
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Quotas {
    pub remove: u64,
    pub copy: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct RuntimeEventDecision {
    name: Option<String>,
    status: &'static str,
    choice: Option<RuntimeEventChoice>,
    review: Option<RuntimeEventReview>,
    #[serde(rename = "recoveryReason", skip_serializing_if = "Option::is_none")]
    recovery_reason: Option<&'static str>,
    #[serde(rename = "declarationReason", skip_serializing_if = "Option::is_none")]
    declaration_reason: Option<String>,
    #[serde(rename = "declarationStage", skip_serializing_if = "Option::is_none")]
    declaration_stage: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeEventReview {
    title: Option<String>,
    options: Vec<Option<String>>,
    issue: Option<&'static str>,
    safe_exits: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fallback_ocr_lines: Option<Vec<Vec<String>>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RuntimeEventChoice {
    ordinal: usize,
    label: Option<String>,
    confirming: bool,
    fallback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}

impl From<&EventDecision> for RuntimeEventDecision {
    fn from(event: &EventDecision) -> Self {
        let status = match (event.identity, event.title) {
            (EventIdentity::Verified, _) => "事件选项已核实",
            (_, EventTitle::Verified) if event.name.is_some() => "事件标题已识别",
            (EventIdentity::Ambiguous, _) => "事件身份有歧义",
            (_, EventTitle::Collapsed) => "标题处于折叠状态",
            (EventIdentity::Pending, _) => "等待识别事件",
            _ => "事件与选项未核实",
        };
        Self {
            name: event.name.clone(),
            status,
            recovery_reason: event.recovery_reason,
            declaration_reason: event.declaration_reason.clone(),
            declaration_stage: event
                .declaration_stage
                .as_ref()
                .map(|stage| stage.as_str().to_owned()),
            choice: event.choice.as_ref().map(|choice| RuntimeEventChoice {
                ordinal: choice.ordinal,
                label: choice.label.clone(),
                confirming: choice.confirming,
                fallback: choice.fallback,
                reason: match choice.preference_rank {
                    Some(1) => Some("玩家指定"),
                    Some(2) => Some("首选不可用，选择第二优先项"),
                    Some(_) => Some("前序偏好不可用，选择下一优先项"),
                    None if choice.preference_conflict => {
                        Some("画面无法区分分支，玩家偏好不同，采用默认选项")
                    }
                    None if choice.consensus => Some("各可能分支选择一致"),
                    None if choice.verified_default => Some("默认策略"),
                    None => None,
                },
            }),
            review: event.text_review.as_ref().map(|review| RuntimeEventReview {
                title: review.title.clone(),
                options: review.options.clone(),
                issue: review.issue.map(|issue| match issue {
                    EventReviewIssue::IncompleteOptions => "选项画面或文字未读全",
                    EventReviewIssue::UnknownOrder => "标题或选项未能匹配目录",
                    EventReviewIssue::AmbiguousOrder => "选项对应多个事件分支",
                    EventReviewIssue::ContradictingOrder => "标题、选项顺序或图色证据互相不符",
                    EventReviewIssue::UnverifiedBody => "选项正文未通过核实",
                }),
                safe_exits: event.safe_exits,
                fallback_ocr_lines: event.fallback_ocr_lines.clone(),
            }),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RuntimeRouteDecision {
    status: &'static str,
    next: Option<String>,
    reason: String,
    path: Vec<String>,
}

impl From<&RouteDecision> for RuntimeRouteDecision {
    fn from(route: &RouteDecision) -> Self {
        let status = match route.state {
            RouteDecisionState::Scanning => "正在读取大地图",
            RouteDecisionState::Following => "按开局规划选路",
            RouteDecisionState::Fallback => "按当前位置选路",
        };
        let mut path: Vec<_> = route
            .next
            .iter()
            .map(|tile| {
                if let Some(reward) = tile.season_reward_name(route.season) {
                    format!("{} · {reward}", route_node_name(tile.kind.base_kind()))
                } else {
                    route_node_name(tile.kind).to_owned()
                }
            })
            .collect();
        if route.state == RouteDecisionState::Following {
            path.push("首领".into());
        }
        let next = route.pick.map(|pick| match path.first() {
            Some(node) => format!("{} · {node}", route_pick_name(pick)),
            None => route_pick_name(pick).to_owned(),
        });
        Self {
            status,
            next,
            reason: route.reason.clone(),
            path,
        }
    }
}

fn route_pick_name(pick: RoutePick) -> &'static str {
    match pick {
        RoutePick::Upper => "上路",
        RoutePick::Middle => "中路",
        RoutePick::Lower => "下路",
    }
}

fn route_node_name(node: RouteNode) -> &'static str {
    match node {
        RouteNode::Empty => "航点",
        RouteNode::Battle => "战斗",
        RouteNode::Elite => "精英战斗",
        RouteNode::Event => "未知区",
        RouteNode::Safety => "安全区",
        RouteNode::Shop => "商店",
        RouteNode::BattleReward => "带奖励的战斗",
        RouteNode::EliteReward => "带奖励的精英战斗",
        RouteNode::EventReward => "带奖励的未知区",
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RuntimeRouteChart {
    columns: usize,
    nodes: Vec<RuntimeRoutePoint>,
    links: Vec<[SurveyPoint; 2]>,
    current: Option<SurveyPoint>,
    planned: Vec<SurveyPoint>,
    complete: bool,
    partial: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeRoutePoint {
    point: SurveyPoint,
    kind: String,
    season_reward: Option<&'static str>,
}

impl From<&RouteChart> for RuntimeRouteChart {
    fn from(chart: &RouteChart) -> Self {
        let board = &chart.board;
        let boss = board.boss_point();
        let complete = boss.is_some();
        let mut nodes: Vec<_> = board
            .columns
            .iter()
            .enumerate()
            .flat_map(|(column, rows)| {
                rows.iter().enumerate().filter_map(move |(row, tile)| {
                    let tile = (*tile)?;
                    let point = (column, (row + 1) as u8);
                    let kind = if board.start == Some(point) {
                        "start".into()
                    } else {
                        format!("{:?}", tile.kind)
                    };
                    Some(RuntimeRoutePoint {
                        point,
                        kind,
                        season_reward: tile.season_reward_name(chart.season),
                    })
                })
            })
            .collect();
        let mut links: Vec<_> = board
            .links
            .iter()
            .flat_map(|(&from, to)| to.iter().map(move |&to| [from, to]))
            .collect();
        let mut planned = Vec::new();
        if let Some(boss) = boss {
            nodes.push(RuntimeRoutePoint {
                point: boss,
                kind: "boss".into(),
                season_reward: None,
            });
            links.extend(board.boss_from.iter().map(|&from| [from, boss]));
            if !chart.planned.is_empty()
                || chart
                    .current
                    .is_some_and(|current| board.boss_from.contains(&current))
            {
                planned.extend(chart.current);
                planned.extend(chart.planned.iter().copied());
                planned.push(boss);
            }
        }
        Self {
            columns: board.columns.len() + usize::from(complete),
            nodes,
            links,
            current: chart.current,
            planned,
            complete,
            partial: chart.partial,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RuntimeDecision {
    pub text: Cow<'static, str>,
    pub domain: Option<&'static str>,
    pub waiting: bool,
    pub action: Option<String>,
    pub event: Option<RuntimeEventDecision>,
    pub route: Option<RuntimeRouteDecision>,
}

impl RuntimeDecision {
    pub(super) fn from_step(
        step: &EngineStep,
        event: Option<&EventDecision>,
        route: Option<&RouteDecision>,
    ) -> Self {
        let event = event.map(RuntimeEventDecision::from);
        let route = route.map(RuntimeRouteDecision::from);
        let text = match step {
            EngineStep::Wait(reason) => match reason {
                WaitReason::Confirming => "正在复核当前画面",
                WaitReason::Unknown => "等待可识别的画面",
                WaitReason::Idle => "等待画面变化",
                WaitReason::AwaitingDelivery => "等待操作送达",
                WaitReason::AwaitingEvidence => "核实操作结果",
                WaitReason::BackoffUntil(_) => "等待操作间隔",
                WaitReason::BlockedTransaction => "等待待核交易处理",
                WaitReason::StaleInput => "重新读取最新画面",
                WaitReason::Recovering => "等待流程恢复",
            },
            EngineStep::Act(intent) => {
                return Self {
                    text: action_label(intent.action).into(),
                    domain: None,
                    waiting: false,
                    action: Some(format!("{:?}", intent.action)),
                    event,
                    route,
                };
            }
            EngineStep::HoldForUser(reason) => pause_label(*reason),
            EngineStep::Collected(_) => "已核实操作结果",
            EngineStep::Recover(intent) => match intent.reason {
                Recovery::ClearRecognition | Recovery::RecheckFrame => "重新检查画面",
                Recovery::StaticUnknown | Recovery::Watchdog => "尝试恢复流程",
                Recovery::RepeatedPageLoop => "检测到页面反复往返，尝试脱困",
            },
        };
        Self {
            text: text.into(),
            domain: None,
            waiting: matches!(
                step,
                EngineStep::Wait(_)
                    | EngineStep::Recover(sugar_core::RecoveryIntent {
                        reason: Recovery::ClearRecognition | Recovery::RecheckFrame,
                        ..
                    })
            ),
            action: None,
            event,
            route,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSnapshot {
    pub battle: Option<sugar_runner::BattleReport>,
    pub state: &'static str,
    pub collection_enabled: bool,
    pub session_id: Option<String>,
    pub session_start_unix_us: Option<u64>,
    pub resource_sha256: Option<String>,
    pub mode: Option<ConnectionMode>,
    pub driver_source: Option<DeviceSource>,
    pub device_label: Option<String>,
    pub ocr_backend: Option<&'static str>,
    pub engine_mode: Option<String>,
    pub capture_cadence: Option<String>,
    pub delay_multiplier: Option<u8>,
    pub page_id: Option<u16>,
    pub page_name: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_transition: Option<SceneTransition>,
    pub proof: Option<String>,
    pub frame_ms: Option<f64>,
    pub completed_rounds: u64,
    pub consecutive_rounds: u16,
    pub consecutive_limit: u16,
    pub qualified_saves: u16,
    pub qualified_limit: u16,
    pub continue_after_goal: bool,
    pub elapsed_ms: Option<u64>,
    pub round_elapsed_ms: Option<u64>,
    pub plan: Option<PlanView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cultivation_profile: Option<CultivationProfileView>,
    #[serde(skip)]
    pub(super) goal_source: Option<Arc<GoalLedger>>,
    #[serde(skip)]
    pub statistics: sugar_runner::StatisticsSnapshot,
    pub checkpoint: f64,
    pub quotas: Quotas,
    pub goals: Vec<GoalRow>,
    pub pause: Option<&'static str>,
    pub choose_cultivation: bool,
    pub pending: Vec<PendingReceipt>,
    pub ocr_available: bool,
    pub preview_sequence: Option<u64>,
    pub captured_at_unix_us: Option<u64>,
    pub source_size: Option<[u32; 2]>,
    pub rotation: Option<String>,
    pub quality: Option<String>,
    pub missing: Vec<String>,
    pub error: Option<String>,
    pub decision: Option<RuntimeDecision>,
    pub route_chart: Option<RuntimeRouteChart>,
    #[serde(skip)]
    pub(super) route_chart_source: Option<RouteChart>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene: Option<Value>,
    #[serde(skip)]
    pub(super) frame_diagnostic: Option<Diagnosis>,
}

impl Default for RuntimeSnapshot {
    fn default() -> Self {
        Self {
            state: "idle",
            collection_enabled: false,
            battle: None,
            session_id: None,
            session_start_unix_us: None,
            resource_sha256: None,
            mode: None,
            driver_source: None,
            device_label: None,
            ocr_backend: None,
            engine_mode: None,
            capture_cadence: None,
            delay_multiplier: None,
            page_id: None,
            page_name: None,
            scene_transition: None,
            proof: None,
            frame_ms: None,
            completed_rounds: 0,
            consecutive_rounds: 0,
            consecutive_limit: 0,
            qualified_saves: 0,
            qualified_limit: 0,
            continue_after_goal: false,
            elapsed_ms: None,
            round_elapsed_ms: None,
            plan: None,
            cultivation_profile: None,
            goal_source: None,
            statistics: sugar_runner::StatisticsSnapshot::default(),
            checkpoint: 0.0,
            quotas: Quotas::default(),
            goals: Vec::new(),
            pause: None,
            choose_cultivation: false,
            pending: Vec::new(),
            ocr_available: false,
            preview_sequence: None,
            captured_at_unix_us: None,
            source_size: None,
            rotation: None,
            quality: None,
            missing: Vec::new(),
            error: None,
            decision: None,
            route_chart: None,
            route_chart_source: None,
            scene: None,
            frame_diagnostic: None,
        }
    }
}

impl RuntimeSnapshot {
    pub(super) fn use_diagnosis(&mut self, diagnosis: &Diagnosis, elapsed_ms: Option<f64>) {
        let page = diagnosis.frame.page;
        self.page_id = Some(page.raw());
        self.scene_transition = diagnosis.transition;
        self.page_name = Some(transition_name(diagnosis.transition).unwrap_or(
            match diagnosis.proof.as_deref() {
                Some("crystal-recharge-fixed-icons") => "时之发条充能",
                Some("extra-reward-disabled") => "战利品验证卡已用完",
                _ => page_name(page),
            },
        ));
        self.proof.clone_from(&diagnosis.proof);
        self.frame_ms = elapsed_ms;
        self.preview_sequence = Some(diagnosis.frame.sequence);
        self.captured_at_unix_us = diagnosis.timing.as_ref().and_then(|timing| {
            timing
                .session_start_unix_us
                .checked_add(timing.capture_end_us)
        });
        self.source_size = Some(diagnosis.source_size);
        self.rotation = diagnosis
            .input_rotation
            .map(|rotation| format!("{rotation:?}"));
        self.quality = Some(format!("{:?}", diagnosis.frame.quality));
        self.missing.clone_from(&diagnosis.missing);
        self.ocr_available = diagnosis.ocr_available;
        self.scene = diagnosis
            .evidence
            .as_deref()
            .filter(|evidence| evidence["kind"] != "event")
            .cloned();
        if let Some(scene) = self.scene.as_mut() {
            if let Some(fields) = scene.as_object_mut() {
                fields.remove("ocrLines");
            }
            scene["crystalGuard"] = frame_crystal_state(diagnosis).into();
            if let Some(decision) = diagnosis.last_decision.as_ref()
                && decision.sequence == diagnosis.frame.sequence
                && let EngineStep::Act(intent) = &decision.step
                && let sugar_core::InputCommand::Tap(point) = intent.input
            {
                match intent.action {
                    sugar_core::ActionTag::ShopOpen => {
                        scene["openingPosition"] =
                            json!(sugar_core::route_shop::shelf_position(point));
                    }
                    sugar_core::ActionTag::RouteSelect => {
                        scene["routePick"] = json!(
                            [RoutePick::Upper, RoutePick::Middle, RoutePick::Lower]
                                .into_iter()
                                .find(|pick| pick.point() == point)
                                .map(route_pick_name)
                        );
                    }
                    _ => {}
                }
            }
        }
        self.frame_diagnostic = Some(diagnosis.clone());
        self.error = None;
    }

    pub(super) fn use_runner(&mut self, status: &RunStatus) {
        self.battle.clone_from(&status.battle);
        self.state = match status.state {
            RunState::Idle => "idle",
            RunState::Running => "running",
            RunState::Paused => "paused",
            RunState::Stopped => "stopped",
        };
        if matches!(status.state, RunState::Idle | RunState::Stopped) {
            self.decision = None;
        }
        if self.route_chart_source != status.route_chart {
            self.route_chart = status.route_chart.as_ref().map(RuntimeRouteChart::from);
            self.route_chart_source = status.route_chart.clone();
        }
        self.completed_rounds = status.completed_rounds;
        self.consecutive_rounds = status.consecutive_rounds;
        self.consecutive_limit = status.consecutive_limit;
        self.qualified_saves = status.qualified_saves;
        self.qualified_limit = status.qualified_limit;
        self.continue_after_goal = status.continue_after_goal;
        self.elapsed_ms = status.statistics.elapsed_ms;
        self.round_elapsed_ms = status.statistics.round_elapsed_ms;
        self.plan = Some(PlanView::from_live(&status.plan, &status.ledger));
        self.statistics.clone_from(&status.statistics);
        self.checkpoint = status.checkpoint;
        self.quotas = Quotas {
            remove: status.quotas.remove,
            copy: status.quotas.copy,
        };
        if self
            .goal_source
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, &status.ledger))
        {
            self.goals = goal_rows(&status.ledger);
            self.goal_source = Some(Arc::clone(&status.ledger));
        }
        self.choose_cultivation = status.state == RunState::Paused
            && status.pause == Some(PauseReason::FormationPosition);
        self.pause = match status.pause {
            Some(PauseReason::BattleTakeover)
                if status.battle.as_ref().is_some_and(|report| {
                    report.reason == sugar_core::combat::GAME_AUTO_UNAVAILABLE
                }) =>
            {
                Some(sugar_core::combat::GAME_AUTO_UNAVAILABLE)
            }
            Some(PauseReason::RunComplete)
                if status.qualified_limit > 0
                    && status.qualified_saves >= status.qualified_limit =>
            {
                Some("已留到指定份数的达标存档")
            }
            _ => status.pause.map(pause_label),
        };
        self.pending = status.pending.iter().copied().map(Into::into).collect();
        if let Some(diagnosis) = status.diagnosis.as_ref() {
            self.use_diagnosis(diagnosis, status.frame_ms);
        }
    }
}

fn frame_crystal_state(diagnosis: &Diagnosis) -> Option<&'static str> {
    match diagnosis.frame.flags.crystal_spend {
        Some(sugar_core::CrystalSpend::Cancel(_)) => Some("cancelOnly"),
        Some(sugar_core::CrystalSpend::ConfirmOnly) => Some("noSafeCancel"),
        None => None,
    }
}

pub(super) fn pause_label(reason: PauseReason) -> &'static str {
    match reason {
        PauseReason::User => "手动暂停",
        PauseReason::CrystalSpendGuard => {
            "骰子充能弹窗无法安全关闭，已暂停。继续后将重新核对并尝试取消。"
        }
        PauseReason::CrystalSpendGuardBlocked => {
            "骰子充能弹窗仍在，ADB 前台核验或发送持续受阻。继续后将重新尝试取消。"
        }
        PauseReason::UnknownInDebug => "调试画面未识别",
        PauseReason::StalledInDebug => "调试流程超时",
        PauseReason::ActionNeedsUser => "需要人工确认",
        PauseReason::FormationPosition => "未能从职业图标确认局内培养位",
        PauseReason::CodexSlotBlocked(reason) | PauseReason::FormationBlocked(reason) => reason,
        PauseReason::RecoveryExhausted => "恢复次数已用尽",
        PauseReason::QualifiedStall => "本局已达标，卡住时已暂停保护。请手动处理后继续。",
        PauseReason::QualifiedCollapse => {
            "培养位全部达标，但已精神崩溃。金币治疗会清除存档，已暂停，请手动接管。"
        }
        PauseReason::CounterExhausted => "操作计数达到上限",
        PauseReason::RunComplete => "已完成目标",
        PauseReason::QualifiedPlanUnavailable => {
            "当前法典无法满足停止条件，请检查终点和必达目标，或停止后调整设置"
        }
        PauseReason::BattleTakeover => "需要手动接管，请查看战斗详情",
        PauseReason::BattleComplete => "已离开本场战斗，后续由你操作",
        PauseReason::SortieComplete => "已达到出击次数",
        PauseReason::OctopusTargetFound => "已刷出指定章鱼装备，请手动接管",
        PauseReason::S3Qualified => "S3 本局已达标，已按设置暂停，请手动接管",
        PauseReason::S5QualifiedFinalShop => "S5 存档已达标，已在最终首领前商店暂停，请手动接管",
    }
}

fn transition_name(transition: Option<SceneTransition>) -> Option<&'static str> {
    transition.map(|phase| match phase {
        SceneTransition::Identifying => "正在识别画面",
        SceneTransition::PageChange => "画面切换中",
        SceneTransition::Battle => "战斗画面切换中",
    })
}

pub(super) fn page_name(page: PageId) -> &'static str {
    const NAMES: [&str; 76] = [
        "加载",
        "确认弹窗",
        "网络提示",
        "剧情",
        "未知画面",
        "主页",
        "主页入口",
        "提示",
        "道具回执",
        "探索入口",
        "探索入口",
        "探索入口",
        "零式系统",
        "法典槽位",
        "编队",
        "噩梦难度提示",
        "路径选择",
        "退出探索",
        "战斗",
        "事件",
        "安全区",
        "商店",
        "结算",
        "检查点",
        "开局命运",
        "闪光角色",
        "复制角色",
        "卡牌奖励",
        "训练卡牌",
        "卡牌分配",
        "闪光列表",
        "转换",
        "删卡",
        "复制列表",
        "装备奖励",
        "装备分配",
        "闪光结果",
        "闪光结果",
        "骰子",
        "探索结果",
        "仓库列表",
        "崩溃提示",
        "异能提示",
        "方舟城市",
        "方舟街区",
        "外出",
        "咖啡店",
        "咖啡店点单",
        "创伤中心",
        "治疗室",
        "治疗报告",
        "公告",
        "登录",
        "赛季活动",
        "赛季列表",
        "禁忌卡牌",
        "面具奖励",
        "面具刻印",
        "欲望奖励",
        "记忆奖励",
        "约定奖励",
        "工坊",
        "记忆替换",
        "记忆强化",
        "诊所",
        "法典入口",
        "法典合成",
        "法典候选",
        "法典奖励",
        "装备刻印",
        "卡牌详情",
        "首领选择",
        "隧道地图",
        "展开地图",
        "独立出击",
        "主战员详情",
    ];
    NAMES[usize::from(page.raw() - 1)]
}

#[cfg(test)]
#[test]
fn notices_and_announcements_have_distinct_names() {
    assert_eq!(page_name(PageId::Notice), "提示");
    assert_eq!(page_name(PageId::Announcement), "公告");
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeEvent {
    pub time_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub kind: &'static str,
    pub detail: String,
    pub data: Value,
}

pub(super) fn epoch_ms() -> u64 {
    epoch_us() / 1_000
}

pub(super) fn epoch_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_micros()).ok())
        .unwrap_or_default()
}

fn decision_frame(diagnosis: &Diagnosis) -> Value {
    let timing = diagnosis.timing.as_deref();
    let evidence = diagnosis.evidence.as_deref().filter(|value| {
        value.get("modalDecision").is_some()
            || value.get("noticeDecision").is_some()
            || value.get("equipmentReason").is_some()
            || value.get("combatReason").is_some()
            || value["kind"] == "story"
            || value["kind"] == "mask"
    });
    json!({
        "sequence": diagnosis.frame.sequence,
        "decisionDomain": diagnosis.last_decision.as_ref()
            .filter(|decision| decision.sequence == diagnosis.frame.sequence)
            .map(|decision| decision.domain.label()),
        "pageId": diagnosis.frame.page.raw(),
        "subtype": diagnosis.frame.subtype,
        "proof": diagnosis.proof,
        "frameAgeMs": timing.and_then(|timing| timing.decision_end_us.map(|end| {
            end.saturating_sub(timing.capture_end_us) as f64 / 1_000.0
        })),
        "evidence": evidence,
    })
}

pub(super) fn gateway_reason(diagnosis: Option<&Diagnosis>) -> Option<&str> {
    let evidence = diagnosis?.evidence.as_deref()?;
    evidence["modalDecision"]["reason"]
        .as_str()
        .or_else(|| evidence["noticeDecision"]["reason"].as_str())
        .or_else(|| evidence["equipmentReason"].as_str())
}

pub(super) fn mask_action(
    step: &EngineStep,
    diagnosis: Option<&Diagnosis>,
) -> Option<(&'static str, String)> {
    let EngineStep::Act(intent) = step else {
        return None;
    };
    let frame = diagnosis?;
    let label = match (frame.frame.page, intent.action) {
        (PageId::MaskOffer, ActionTag::MaskRefresh) => "刷新面具本体",
        (PageId::MaskEngraving, ActionTag::MaskRefresh) => "刷新面具刻印",
        (PageId::MaskOffer, ActionTag::SkipReward) => "跳过面具本体",
        (PageId::MaskEngraving, ActionTag::SkipReward) => "跳过面具刻印",
        _ => return None,
    };
    let mut parts = vec![label.to_owned()];
    if let Some(scene) = frame.evidence.as_deref().filter(|s| s["kind"] == "mask") {
        if let Some(actor) = match scene["targetActor"].as_str() {
            Some("Top") => Some("上位"),
            Some("Middle") => Some("中位"),
            Some("Bottom") => Some("下位"),
            _ => None,
        } {
            parts.push(actor.into());
        }
        if let Some(name) = scene["name"].as_str() {
            parts.push(name.into());
        }
        if let Some(reason) = scene["maskReason"].as_str() {
            parts.push(reason.into());
        }
        if let Some(remaining) = scene["refreshRemaining"].as_u64() {
            parts.push(format!("操作前剩{remaining}次"));
        } else if scene["refreshAvailable"].is_boolean() || intent.action == ActionTag::MaskRefresh
        {
            parts.push("剩余次数未看清".into());
        }
    }
    Some((label, parts.join(" · ")))
}

impl RuntimeEvent {
    pub(super) fn new(kind: &'static str, detail: impl Into<String>, data: Value) -> Self {
        Self {
            time_ms: epoch_ms(),
            session_id: None,
            kind,
            detail: detail.into(),
            data,
        }
    }

    pub(super) fn from_runner(event: RunEvent) -> Option<Self> {
        let (kind, detail, data) = match event {
            RunEvent::PageObserved {
                diagnosis,
                frame_ms,
            } => (
                "status",
                if diagnosis.frame.page == PageId::MaskEngraving
                    && let Some(name) = diagnosis
                        .evidence
                        .as_ref()
                        .and_then(|e| e["maskCredited"].as_str())
                {
                    format!("核实穿戴 · 面具「{name}」已到账")
                } else if let Some(name) = transition_name(diagnosis.transition) {
                    name.into()
                } else {
                    format!("识别到 {}", page_name(diagnosis.frame.page))
                },
                json!({
                    "pageId": diagnosis.frame.page.raw(),
                    "subtype": diagnosis.frame.subtype,
                    "sequence": diagnosis.frame.sequence,
                    "quality": format!("{:?}", diagnosis.frame.quality),
                    "sceneTransition": diagnosis.transition,
                    "rotation": diagnosis.input_rotation.map(|rotation| format!("{rotation:?}")),
                    "proof": diagnosis.proof,
                    "frameMs": frame_ms,
                    "maskEvidence": diagnosis.evidence.as_deref().filter(|e| e["kind"] == "maskBodyNotice" || e["kind"] == "mask" || e["maskCredited"].is_string()),
                    "routeEvidence": if diagnosis.frame.page == PageId::Route { diagnosis.evidence.as_deref() } else { None },
                }),
            ),
            RunEvent::StaleFrame { sequence, age_ms } => (
                "decision",
                "跳过已过期的识别帧".into(),
                json!({"sequence": sequence, "ageMs": age_ms}),
            ),
            RunEvent::InputRejected { attempt, reason } => (
                "decision",
                match &reason {
                    InputRejection::ForeignForeground => "前台是其他应用，动作未发出",
                    InputRejection::ForegroundUnavailable => "无法核实游戏前台，动作未发出",
                    InputRejection::ForegroundProbe(
                        sugar_driver::DriverError::DeadlineExceeded,
                    ) => "前台检查超时，请检查模拟器的 ADB 连接",
                    InputRejection::ForegroundProbe(_) => "前台核验失败，动作未发出",
                    InputRejection::StaleFrame => "画面已过期，重新看图",
                    _ => "动作送达前被拦截",
                }
                .into(),
                json!({"attemptId": attempt.0.to_string(), "reason": format!("{reason:?}")}),
            ),
            RunEvent::Decision(ref step @ EngineStep::Act(ref intent), event, route, diagnosis) => {
                let action = format!("{:?}", intent.action);
                let mask = mask_action(step, diagnosis.as_deref());
                let action_name = if let Some((label, _)) = &mask {
                    *label
                } else if intent.action == ActionTag::UnknownSafeTap && intent.visit.0 == 0 {
                    "启动时轻点唤出菜单"
                } else {
                    action_label(intent.action)
                };
                let modal = diagnosis
                    .as_deref()
                    .and_then(|frame| frame.evidence.as_deref());
                let fallback_detail = || {
                    modal
                        .filter(|evidence| evidence["shopPaidRefreshText"] == true)
                        .filter(|evidence| {
                            matches!(&intent.input, sugar_core::InputCommand::Tap(point)
                            if evidence["safeCancelPoint"] == json!(point.0))
                        })
                        .and_then(|evidence| {
                            evidence["modalDecision"]["shopOwnership"]["blockers"]
                                .as_array()
                                .filter(|blockers| !blockers.is_empty())
                        })
                        .map_or_else(
                            || action_name.into(),
                            |blockers| {
                                format!(
                                    "取消付费刷新 · {}",
                                    blockers
                                        .iter()
                                        .filter_map(Value::as_str)
                                        .collect::<Vec<_>>()
                                        .join("、")
                                )
                            },
                        )
                };
                let reason = gateway_reason(diagnosis.as_deref());
                let detail = reason
                    .or_else(|| mask.as_ref().map(|(_, text)| text.as_str()))
                    .map_or_else(fallback_detail, str::to_owned);
                (
                    "action",
                    detail,
                    json!({
                        "attemptId": intent.attempt.0.to_string(),
                        "transactionId": intent.transaction.map(|id| id.0.to_string()),
                        "action": action, "actionName": action_name, "input": format!("{:?}", intent.input),
                        "pageVisit": intent.visit.0,
                        "gatewayReason": reason,
                        "maskDetail": mask.map(|(_,text)|text),
                        "frame": diagnosis.as_deref().map(decision_frame),
                        "event": event.as_deref().map(RuntimeEventDecision::from),
                        "route": route.as_deref().map(RuntimeRouteDecision::from),
                    }),
                )
            }
            RunEvent::Delivery { attempt, report } => {
                let label = match report {
                    DeliveryReport::Sent => "已送达",
                    DeliveryReport::NotSent => "未发出",
                    DeliveryReport::DeliveryUnknown => "送达情况未知",
                    DeliveryReport::TimedOut => "送达超时",
                };
                (
                    "delivery",
                    label.into(),
                    json!({"attemptId": attempt.0.to_string(), "report": format!("{report:?}")}),
                )
            }
            RunEvent::Decision(EngineStep::HoldForUser(reason), _, _, diagnosis) => (
                "pause",
                if matches!(
                    reason,
                    PauseReason::QualifiedStall | PauseReason::QualifiedCollapse
                ) {
                    pause_label(reason).into()
                } else if let Some(detail) = diagnosis.as_deref().and_then(Diagnosis::combat_reason)
                {
                    format!("需要手动接管 · {detail}")
                } else {
                    gateway_reason(diagnosis.as_deref())
                        .unwrap_or_else(|| pause_label(reason))
                        .into()
                },
                json!({"reason": format!("{reason:?}"), "frame": diagnosis.as_deref().map(decision_frame)}),
            ),
            RunEvent::Decision(EngineStep::Collected(evidence), _, _, diagnosis) => {
                let reason = gateway_reason(diagnosis.as_deref());
                let mut data = json!(PendingReceipt::from(evidence));
                if let Some(reason) = reason {
                    data["gatewayReason"] = json!(reason);
                }
                let detail = if let Some(name) = diagnosis
                    .as_ref()
                    .and_then(|d| d.evidence.as_ref())
                    .and_then(|e| e["maskCredited"].as_str())
                {
                    data["maskCredited"] = json!(name);
                    format!("面具到账 · {name}")
                } else {
                    reason.unwrap_or("交易已核实").into()
                };
                ("receipt", detail, data)
            }
            RunEvent::Decision(EngineStep::Recover(intent), event, _, diagnosis)
                if matches!(
                    intent.reason,
                    Recovery::Watchdog | Recovery::StaticUnknown | Recovery::RepeatedPageLoop
                ) =>
            {
                let event_reason = event.as_ref().and_then(|event| event.recovery_reason);
                (
                    "watchdog",
                    event_reason
                        .unwrap_or(match intent.reason {
                            Recovery::RepeatedPageLoop => "检测到页面反复往返，尝试脱困",
                            Recovery::StaticUnknown
                                if diagnosis
                                    .as_ref()
                                    .and_then(|d| d.timing.as_ref())
                                    .is_some_and(|timing| timing.page_visit == Some(0)) =>
                            {
                                "启动后持续未识别到可操作画面，尝试脱困"
                            }
                            Recovery::StaticUnknown => "画面持续无法识别，尝试脱困",
                            _ => "检测到流程停滞，尝试脱困",
                        })
                        .into(),
                    json!({
                        "reason": format!("{:?}", intent.reason),
                        "ticket": intent.ticket.map(|ticket| ticket.0.to_string()),
                        "eventReason": event_reason,
                        "frame": diagnosis.as_deref().map(decision_frame),
                    }),
                )
            }
            RunEvent::RecoveryFinished {
                ticket,
                succeeded,
                retry_scheduled,
                handler_available,
            } => (
                "watchdog",
                if succeeded {
                    "游戏恢复已提交，等待新画面".into()
                } else if retry_scheduled {
                    "本次恢复未完成，进入退避后继续重试".into()
                } else if !handler_available {
                    "没有可用的自动恢复动作，已暂停".into()
                } else {
                    "恢复已中止，等待人工操作".into()
                },
                json!({
                    "ticket": ticket.0.to_string(),
                    "succeeded": succeeded,
                    "retryScheduled": retry_scheduled,
                    "handlerAvailable": handler_available,
                }),
            ),
            RunEvent::CaptureFailed(error) => (
                "error",
                format!("抓帧失败 {error:?}"),
                json!({"stage": "capture"}),
            ),
            RunEvent::ObservationFailed(error) => (
                "error",
                format!("识别失败 {error}"),
                json!({"stage": "observation"}),
            ),
            RunEvent::Release(Err(error)) => (
                "error",
                format!("释放触点失败 {error:?}"),
                json!({"stage": "release"}),
            ),
            _ => return None,
        };
        Some(Self::new(kind, detail, data))
    }
}
