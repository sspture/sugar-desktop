use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sugar_core::route_events::{EventDecision, EventIdentity, EventReviewIssue, EventTitle};
use sugar_core::route_map::{RouteNode, RoutePick};
use sugar_core::route_survey::SurveyPoint;
use sugar_core::route_survey_runtime::{RouteChart, RouteDecision, RouteDecisionState};
use sugar_core::{
    ActionTag, DeliveryReport, EngineStep, GearSlot, GoalKind, PageId, PauseReason,
    ReceiptEvidence, Recovery, RunMode, WaitReason,
};
use sugar_driver::InstanceInfo;
use sugar_runner::{Diagnosis, RunEvent, RunState, RunStatus};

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
    pub adb_serial: Option<String>,
    pub adb_path: Option<String>,
    #[serde(default)]
    pub approved: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WatchdogPolicy {
    Pause,
    #[default]
    AdbRestart,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlAction {
    Start,
    Pause,
    Resume,
    Stop,
    ConfirmResume,
    VerifiedCancel,
}

impl ControlAction {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Start => "开始运行",
            Self::Pause => "暂停运行",
            Self::Resume => "继续运行",
            Self::Stop => "停止运行",
            Self::ConfirmResume => "人工核实后继续",
            Self::VerifiedCancel => "人工取消待核交易",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlRequest {
    pub action: ControlAction,
    pub transaction_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceRow {
    pub id: u32,
    pub name: String,
    pub running: bool,
    pub adb_port: Option<u16>,
    pub adb_serial: Option<String>,
}

impl From<InstanceInfo> for InstanceRow {
    fn from(info: InstanceInfo) -> Self {
        let adb_serial = info.adb_serial();
        Self {
            id: info.id,
            name: info.name,
            running: info.running,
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

fn action_label(action: ActionTag) -> &'static str {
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
        HomeOpen => "打开游戏入口",
        BranchEntry => "进入分支",
        LoginEnter => "登录游戏",
        CodexReturn => "返回法典槽位",
        FormationExit => "退出编队",
        NightmareConfirm => "确认噩梦模式",
        EscapeClose => "关闭撤离菜单",
        OpenSafetyShop => "进入安全区商店",
        LeaveShop => "离开商店",
        SafetySkip => "离开安全区",
        CheckpointConfirm => "继续检查点结算",
        SkipReward => "跳过奖励",
        RefineFreeEquipment => "提炼装备",
        WaypointReturn => "返回航点",
        ClinicReportConfirm => "确认治疗结果",
        EnterSeason => "进入赛季",
        WorkshopLeave => "离开记忆工作台",
        GearEngravingSkip => "跳过装备刻印",
        Reconnect => "断线重连",
        CloseNotice => "关闭提示",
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
        TeamModeSwitch => "切换编队模式",
        TeamEnter => "确认编队",
        CodexEnter => "进入零式探索",
        SeasonEnter => "进入赛季挑战",
        SeasonSelectionReturn => "返回赛季列表",
        BossSelect => "选择首领",
        EventTitleReveal => "展开事件标题",
        EventChoice => "选择事件选项",
        EventFallbackConfirm => "确认当前事件选项",
        EventBadge => "选择事件奖励",
        SafetyShopProbe => "查看安全区商店",
        SafetyMeditation => "开始冥想",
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
        SimpleRewardConfirm => "确认奖励",
        FreeRewardConfirm => "领取免费奖励",
        MemoryConfirm => "确认记忆奖励",
        CodexRewardSelect => "选择法典",
        CodexOpen => "打开法典界面",
        CodexReplace => "替换法典",
        FlashPresetConfirm => "确认预设闪光",
        CopyPresetConfirm => "确认复制",
        CopyPresetSelect => "选择要复制的卡牌",
        FlashListRecovery => "重新打开闪光列表",
        BorrowedFlashSkip => "跳过借位闪光",
        ClinicCancel => "取消金币治疗",
        DesireReceiptClose => "关闭欲望卡领取提示",
        DesireInheritSkip => "跳过欲望卡继承",
        DesireLeave => "离开欲望奖励",
        DesireConfirm => "确认欲望卡",
        DesireActor => "选择欲望卡角色",
        DismissModal => "处理确认弹窗",
        PopupPreference => "勾选不再显示",
        ClinicOpen => "打开治疗界面",
        ClinicSelectPatient => "选择治疗角色",
        BattleCardChoice => "选择战斗卡牌",
        ExplorationResultContinue => "继续探索结算",
        CollapseTreat => "治疗崩溃角色",
        CollapseContinue => "继续处理崩溃提示",
        BattleStart => "开始战斗",
        EnemyInfoClose => "关闭怪物简介",
        ResetRound => "重置本轮",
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
        ReleaseTouch => "释放触点",
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalRow {
    label: String,
    kind: String,
    total: u32,
    remaining: u32,
    acquired: u32,
    unavailable: bool,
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
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeEventReview {
    title: Option<String>,
    options: Vec<Option<String>>,
    issue: Option<&'static str>,
    safe_exits: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RuntimeEventChoice {
    ordinal: usize,
    label: Option<String>,
    confirming: bool,
    fallback: bool,
}

impl From<&EventDecision> for RuntimeEventDecision {
    fn from(event: &EventDecision) -> Self {
        let status = match (event.identity, event.title) {
            (EventIdentity::Verified, _) => "事件选项已核实",
            (EventIdentity::Ambiguous, EventTitle::Verified) if event.name.is_some() => {
                "已核实固定选项"
            }
            (EventIdentity::Ambiguous, _) => "事件身份有歧义",
            (_, EventTitle::Collapsed) => "标题处于折叠状态",
            (EventIdentity::Pending, _) => "等待识别事件",
            _ => "事件与选项未核实",
        };
        Self {
            name: event.name.clone(),
            status,
            recovery_reason: event.recovery_reason,
            choice: event.choice.as_ref().map(|choice| RuntimeEventChoice {
                ordinal: choice.ordinal,
                label: choice.label.clone(),
                confirming: choice.confirming,
                fallback: choice.fallback,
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
    pub text: &'static str,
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
                    text: action_label(intent.action),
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
            },
        };
        Self {
            text,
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
    pub state: &'static str,
    pub session_id: Option<String>,
    pub session_start_unix_us: Option<u64>,
    pub resource_sha256: Option<String>,
    pub mode: Option<ConnectionMode>,
    pub driver_source: Option<DeviceSource>,
    pub ocr_backend: Option<&'static str>,
    pub engine_mode: Option<String>,
    pub capture_cadence: Option<String>,
    pub delay_multiplier: Option<u8>,
    pub page_id: Option<u16>,
    pub page_name: Option<&'static str>,
    pub proof: Option<String>,
    pub frame_ms: Option<f64>,
    pub checkpoint: f64,
    pub quotas: Quotas,
    pub goals: Vec<GoalRow>,
    pub pause: Option<&'static str>,
    pub pending: Vec<PendingReceipt>,
    pub receipt: Option<PendingReceipt>,
    pub ocr_available: bool,
    pub preview_sequence: Option<u64>,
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
            session_id: None,
            session_start_unix_us: None,
            resource_sha256: None,
            mode: None,
            driver_source: None,
            ocr_backend: None,
            engine_mode: None,
            capture_cadence: None,
            delay_multiplier: None,
            page_id: None,
            page_name: None,
            proof: None,
            frame_ms: None,
            checkpoint: 0.0,
            quotas: Quotas::default(),
            goals: Vec::new(),
            pause: None,
            pending: Vec::new(),
            receipt: None,
            ocr_available: false,
            preview_sequence: None,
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
        self.page_name = Some(match diagnosis.proof.as_deref() {
            Some("crystal-recharge-fixed-icons") => "时之发条充能",
            Some("extra-reward-disabled") => "战利品验证卡已用完",
            _ => page_name(page),
        });
        self.proof.clone_from(&diagnosis.proof);
        self.frame_ms = elapsed_ms;
        self.preview_sequence = Some(diagnosis.frame.sequence);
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
        self.checkpoint = status.checkpoint;
        self.quotas = Quotas {
            remove: status.quotas.remove,
            copy: status.quotas.copy,
        };
        self.goals = goal_rows(status);
        self.pause = status.pause.map(pause_label);
        self.pending = status.pending.iter().copied().map(Into::into).collect();
        self.receipt = if status.state == RunState::Paused && status.mode == RunMode::Debug {
            let paused_on = match status.pause {
                Some(PauseReason::ReceiptUnverified(receipt)) => Some(receipt.transaction),
                _ => None,
            };
            status
                .pending
                .iter()
                .find(|receipt| Some(receipt.transaction) == paused_on)
                .or_else(|| status.pending.first())
                .copied()
                .map(Into::into)
        } else {
            None
        };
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

fn goal_rows(status: &RunStatus) -> Vec<GoalRow> {
    [
        GoalKind::Gear(GearSlot::Weapon),
        GoalKind::Gear(GearSlot::Armor),
        GoalKind::Gear(GearSlot::Accessory),
        GoalKind::Engraving,
        GoalKind::Card,
        GoalKind::Memory,
        GoalKind::Mask,
        GoalKind::MaskEngraving,
        GoalKind::Desire,
        GoalKind::Taboo,
    ]
    .into_iter()
    .flat_map(|kind| {
        let Some(item) = status.ledger.item(kind) else {
            return Vec::new();
        };
        if kind == GoalKind::Card {
            let cards = status.ledger.card_progress();
            if !cards.is_empty() {
                return cards
                    .into_iter()
                    .map(|(name, total, remaining)| GoalRow {
                        label: name.as_str().to_owned(),
                        kind: "Card".into(),
                        total,
                        remaining,
                        acquired: total.saturating_sub(remaining),
                        unavailable: item.unavailable(),
                    })
                    .collect();
            }
        }
        vec![GoalRow {
            label: item.label().to_owned(),
            kind: format!("{kind:?}"),
            total: item.total(),
            remaining: item.remaining(),
            acquired: item.total().saturating_sub(item.remaining()),
            unavailable: item.unavailable(),
        }]
    })
    .collect()
}

pub(super) fn pause_label(reason: PauseReason) -> &'static str {
    match reason {
        PauseReason::User => "手动暂停",
        PauseReason::ReceiptUnverified(_) => "交易结果待核实",
        PauseReason::CrystalSpendGuard => "水晶消费确认无法安全关闭，请人工取消后恢复",
        PauseReason::CrystalSpendGuardBlocked => {
            "水晶消费确认仍在，ADB 前台核验或发送持续受阻，请人工取消后恢复"
        }
        PauseReason::UnknownInDebug => "调试画面未识别",
        PauseReason::StalledInDebug => "调试流程超时",
        PauseReason::ActionNeedsUser => "需要人工确认",
        PauseReason::RecoveryExhausted => "恢复次数已用尽",
        PauseReason::CounterExhausted => "操作计数达到上限",
        PauseReason::RunComplete => "已完成目标",
    }
}

fn page_name(page: PageId) -> &'static str {
    const NAMES: [&str; 74] = [
        "加载",
        "确认弹窗",
        "网络提示",
        "剧情",
        "未知画面",
        "主页",
        "主页入口",
        "公告",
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
        "传送点",
        "传送点",
        "传送点",
        "传送点",
        "传送点",
        "传送点",
        "传送点",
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
    ];
    NAMES[usize::from(page.raw() - 1)]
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
                format!("识别到 {}", page_name(diagnosis.frame.page)),
                json!({
                    "pageId": diagnosis.frame.page.raw(),
                    "subtype": diagnosis.frame.subtype,
                    "sequence": diagnosis.frame.sequence,
                    "quality": format!("{:?}", diagnosis.frame.quality),
                    "rotation": diagnosis.input_rotation.map(|rotation| format!("{rotation:?}")),
                    "proof": diagnosis.proof,
                    "frameMs": frame_ms,
                    "maskEvidence": if matches!(diagnosis.frame.page, PageId::MaskOffer | PageId::MaskEngraving) { diagnosis.evidence.as_deref() } else { None },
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
                "动作送达前被拦截".into(),
                json!({"attemptId": attempt.0.to_string(), "reason": format!("{reason:?}")}),
            ),
            RunEvent::Decision(EngineStep::Act(intent), event, route) => {
                let action = format!("{:?}", intent.action);
                let action_name = action_label(intent.action);
                (
                    "action",
                    action_name.into(),
                    json!({
                        "attemptId": intent.attempt.0.to_string(),
                        "transactionId": intent.transaction.map(|id| id.0.to_string()),
                        "action": action, "actionName": action_name, "input": format!("{:?}", intent.input),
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
            RunEvent::Decision(EngineStep::HoldForUser(reason), ..) => (
                "pause",
                pause_label(reason).into(),
                json!({"reason": format!("{reason:?}")}),
            ),
            RunEvent::Decision(EngineStep::Collected(evidence), ..) => (
                "receipt",
                "交易已核实".into(),
                json!(PendingReceipt::from(evidence)),
            ),
            RunEvent::Cancelled(id) => (
                "cancelled",
                "人工确认取消".into(),
                json!({"transactionId": id.0.to_string()}),
            ),
            RunEvent::Decision(EngineStep::Recover(intent), event, _)
                if matches!(intent.reason, Recovery::Watchdog | Recovery::StaticUnknown) =>
            {
                let event_reason = event.as_ref().and_then(|event| event.recovery_reason);
                (
                    "watchdog",
                    event_reason.unwrap_or("检测到流程停滞").into(),
                    json!({"reason": format!("{:?}", intent.reason), "eventReason": event_reason}),
                )
            }
            RunEvent::RecoveryFinished {
                ticket,
                succeeded,
                retry_scheduled,
            } => (
                "watchdog",
                if succeeded {
                    "游戏恢复已提交，等待新画面".into()
                } else if retry_scheduled {
                    "本次恢复未完成，进入退避后继续重试".into()
                } else {
                    "恢复已中止，等待人工操作".into()
                },
                json!({"ticket": ticket.0.to_string(), "succeeded": succeeded, "retryScheduled": retry_scheduled}),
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
