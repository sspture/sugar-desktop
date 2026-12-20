import { bindDiagnosticRecords } from "./diagnostic-records.js";
import { bindProfiles } from "./profiles.js";
import { bindStatistics, duration as statisticsDuration, showLastReview } from "./statistics.js";
import { bindPlan, planTitle, renderGoals, requiredProgress, stopDisplay } from "./plan.js";
import { bindBattle, clock } from "./battle.js";
import { bindPreview } from "./battle-preview.js";
import { bindMini, renderClocks, rememberMiniPosition } from "./mini.js";
import { bindPush } from "./push.js";
import { catalogArt } from "./catalog-art.js";

const byId = (id) => document.getElementById(id);
const tauri = window.__TAURI__;
const productName = document.title;
const invoke = (command, args) => {
  if (!tauri?.core?.invoke) return Promise.reject(new Error(`请在「${productName}」桌面程序中使用此页面。`));
  return tauri.core.invoke(command, args);
};

const loadPush = bindPush(byId, invoke);
const art = catalogArt(invoke);
let consoleFormation = "";
const runStates = {
  idle: "空闲", running: "运行中", paused: "已暂停", stopped: "已停止",
  preview: "预览中", disconnected: "未连接", connecting: "连接中",
};
const actionNames = {
  CodexEnter: "进入零式探索", CodexOpen: "打开法典界面", CodexReturn: "返回法典槽位",
  CodexRewardSelect: "选择法典", CodexFreeClaim: "领取免费法典", CodexReplace: "替换法典",
  ShopRefreshConfirm: "商店付费刷新", ClinicConfirm: "金币治疗", ShopOrderConfirm: "商店购买",
  PaidRewardConfirm: "奖励付费确认", PaidRewardExchange: "奖励付费兑换", RemovalConfirm: "删卡确认",
  RemovalPartialConfirm: "部分删卡确认", ExtraRewardOpen: "额外奖励开启", ExtraRewardConfirm: "额外奖励确认",
  CodexSynthesis: "法典合成", CodexReroll: "法典重试", CodexStore: "法典保存",
  CodexGodConfirm: "神之介入确认", SeasonObservation: "赛季观测",
  RewardCodexProvisional: "过渡法典领取", MaskConfirm: "面具确认",
  Navigate: "页面操作", HomeOpen: "打开游戏入口", BranchEntry: "进入分支",
  LoginEnter: "进入游戏", TeamEnter: "确认编队", TeamModeSwitch: "切换编队模式",
  SeasonEnter: "进入赛季", EnterSeason: "进入赛季", RouteSelect: "选择路线",
  EventChoice: "选择事件选项", EventTitleReveal: "展开事件标题",
  EventConfirm: "确认当前事件选项", EventFallbackConfirm: "确认当前事件选项", EventBadge: "选择事件奖励",
  BattleStart: "开始战斗", BattleCardChoice: "选择战斗卡牌", EnemyInfoClose: "关闭怪物简介",
  BattleAuto: "切换游戏自律", BattleSpeed: "开启战斗加速", BattlePlay: "打出手牌", BattleEndTurn: "结束回合",
  SortieOpen: "进入出击", SortieDifficulty: "选择出击难度", SortieStart: "开始出击", SortieContinue: "继续出击",
  StoryContinue: "继续剧情", OpenSafetyShop: "进入安全区商店", ShopOpen: "查看货架商品",
  LeaveShop: "离开商店", SafetySkip: "离开安全区", SafetyMeditation: "冥想",
  CloseNotice: "关闭提示", CloseAnnouncement: "关闭公告", CloseCardDetail: "关闭卡牌详情",
  CloseInterrupt: "关闭游戏错误提示",
  DismissModal: "处理确认弹窗", PopupPreference: "设置不再显示",
  SelectCard: "选择卡牌", PresetListSelect: "选择预设卡牌",
  SkipReward: "跳过奖励", RefineFreeEquipment: "提炼装备", FreeRewardConfirm: "领取免费奖励",
  FreeEquipmentRefresh: "刷新免费装备", SimpleRewardConfirm: "确认奖励",
  FlashEffectChoose: "选择闪光效果", CopyPresetConfirm: "确认复制",
  ExtraRewardCancel: "取消额外奖励", ClinicCancel: "取消金币治疗",
  CrystalCancel: "取消水晶消费", DiceCancel: "取消重掷", DiceContinue: "继续骰子结果",
  SettlementContinue: "继续结算", CheckpointConfirm: "继续检查点结算",
  ExplorationResultContinue: "继续探索结果", StorageContinue: "处理存储数据", StorageDelete: "删除本轮未保留存档",
  Scroll: "滚动列表", HoldSwipe: "滑动列表", Reconnect: "断线重连", RecoveryBack: "尝试返回",
};
const deliveryNames = {
  Sent: "已送达", NotSent: "未发出", DeliveryUnknown: "送达情况未知", TimedOut: "送达超时",
};
const eventNames = {
  action: "动作", decision: "决策", delivery: "送达回报", paused: "暂停", pause: "暂停",
  error: "错误", captureFailed: "采帧失败", observationFailed: "识别失败",
  recovery: "恢复", watchdog: "恢复", release: "释放触点", status: "状态",
  receipt: "结果", control: "控制", connection: "连接", diagnostic: "诊断",
};
const eventTones = {
  action: "info", decision: "info", delivery: "info", release: "info",
  paused: "warn", pause: "warn", watchdog: "warn", recovery: "good",
  error: "error", captureFailed: "error", observationFailed: "error",
};
const fileKeys = ["detector", "recognizer", "dictionary", "runtime"];
const routePreference = "sugar.routeNavigation";

let connection = null;
let snapshot = null;
let preferences = null;
let acceptanceReadOnly = false;
let busy = false;
let routeNavigation = localStorage.getItem(routePreference) !== "off";
const connectionPreference = "sugar.connection.source";
const ldInstancePreference = "sugar.connection.ldPlayer.instance";
const emulators = {
  mumu: { name: "MuMu", directory: "mumu", list: "runtime_list_instances" },
  ldPlayer: { name: "雷电", directory: "ld", list: "runtime_list_ld_instances" },
};
const instanceSearch = { mumu: {}, ldPlayer: {} };
const instanceIssues = {
  missingInstallation: name => "未找到" + name + "模拟器，请选择安装目录。",
  invalidDirectory: name => name + " 安装目录已失效，请重新选择或恢复自动查找。",
  missingManager: name => "未找到 " + name + " 管理工具，请检查安装目录。",
  ambiguousInstallation: name => "发现多个 " + name + " 安装，请指定要使用的安装目录。",
  queryFailed: name => "无法读取 " + name + " 实例，请刷新重试，或使用手动 ADB。",
  timeout: name => name + " 响应超时，请稍后刷新。",
  unsupportedResponse: name => "无法读取当前 " + name + " 版本的实例信息。",
};
const installationIssues = new Set(["missingInstallation", "invalidDirectory", "missingManager", "ambiguousInstallation"]);
let pendingPreview = false;
let savingDiagnostic = false;
let pendingSnapshot = false;
let lastError = null;
let latestAction = null;
let followLog = true;
const pages = ["console", "battle", "settings", "statistics", "profiles", "resources"];
let runControlsLoaded = false;
let loadingRunControls = null;
let profileRevision = 0;
let settingsEditorReady = false;
let pendingSettingsEntry = null;

function errorText(error) {
  if (typeof error === "string") return error;
  return error?.message || JSON.stringify(error) || "未知错误";
}

function announce(message, error = false, page = "") {
  const notice = byId("notice");
  notice.dataset.page = page;
  notice.textContent = message;
  notice.classList.toggle("is-error", error);
  notice.hidden = !message;
  if (error && !byId("mini").hidden && !snapshot?.pause) {
    byId("mini-action").textContent = message;
  }
}

function pill(element, label, style = "neutral") {
  if (element.dataset.label === label && element.dataset.style === style) return;
  element.dataset.label = label;
  element.dataset.style = style;
  element.className = "pill " + style;
  const dot = document.createElement("i");
  dot.setAttribute("aria-hidden", "true");
  element.replaceChildren(dot, document.createTextNode(label));
}

function resetPreview() {
  const image = byId("preview-image");
  image.removeAttribute("src");
  image.hidden = true;
  byId("preview-empty").hidden = false;
  byId("preview-empty").textContent = "正在获取画面…";
  byId("preview-meta").textContent = "";
}

function changePage(page) {
  if (!pages.includes(page)) return;
  const noticePage = byId("notice").dataset.page;
  if (noticePage && noticePage !== page) announce("");
  if (page !== "profiles" && !byId("page-profiles").hidden) clearProfileCopyFeedback();
  if (page !== "settings") pendingSettingsEntry = null;
  if (page !== "settings" && !byId("page-settings").hidden) {
    void Promise.resolve(flushParameters()).then(() => refreshPlan());
  }
  for (const name of pages) byId(`page-${name}`).hidden = name !== page;
  for (const nav of document.querySelectorAll(".navigation [data-page]")) {
    if (nav.dataset.page === page) nav.setAttribute("aria-current", "page");
    else nav.removeAttribute("aria-current");
  }
  if (page === "console") renderStatus(snapshot);
  if (page === "settings") {
    const frame = byId("settings-frame");
    if (!frame.hasAttribute("src")) frame.src = "settings.html";
    else frame.contentWindow?.refreshSugarSettingsContext?.();
  } else if (page === "profiles") {
    void refreshProfiles();
  } else if (page === "statistics") {
    renderStatistics(true);
  } else if (page === "console" && followLog) {
    const scroll = byId("log-scroll");
    scroll.scrollTop = scroll.scrollHeight;
  } else if (page === "resources" && tauri) {
    void loadPush();
    if (!preferences) void loadPreferences();
    if (!runControlsLoaded) void loadRunControls();
  }
  controls();
}

function inputConnected() {
  return connection?.mode === "inputEnabled" && !acceptanceReadOnly;
}

function sourceSelection() {
  const source = byId("connection-source").value;
  if (emulators[source]) {
    const option = byId("mumu-instance").selectedOptions[0];
    if (!option?.value || option.disabled) return null;
    return { source, instanceId: Number(option.value), instanceListId: Number(option.dataset.listId),
      label: option.dataset.label || option.textContent };
  }
  const adbSerial = byId("adb-serial").value.trim();
  if (!adbSerial) return null;
  return { source, adbSerial, label: adbSerial };
}

function canChooseCultivation() {
  return inputConnected() && snapshot?.state === "paused" && !!snapshot.chooseCultivation;
}

function controls() {
  const source = byId("connection-source").value;
  const emulator = emulators[source];
  const search = instanceSearch[source];
  const refreshing = !!search?.pending;
  byId("mumu-picker").hidden = !emulator;
  byId("adb-picker").hidden = !byId("mumu-picker").hidden;
  const mumuHint = byId("mumu-hint");
  const selected = byId("mumu-instance").selectedOptions[0];
  const missingPort = selected?.value && selected.dataset.adbAvailable === "false";
  const issue = search?.result?.issue;
  const hint = byId("mumu-picker").hidden || connection ? ""
    : refreshing ? "正在查找 " + emulator.name + " 实例…"
    : search.error || (missingPort ? "未获取到 ADB 端口，请检查模拟器设置。" : instanceStatus(source).hint);
  mumuHint.hidden = !hint;
  mumuHint.classList.toggle("is-error", !refreshing && !!(issue || search?.error));
  if (mumuHint.textContent !== hint) mumuHint.textContent = hint;
  const disabled = busy || connection !== null;
  const directoryIssue = installationIssues.has(issue);
  byId("mumu-help-actions").hidden = !hint || refreshing || !(directoryIssue || (source === "ldPlayer" && (search.error || issue)));
  byId("open-mumu-directory").hidden = !directoryIssue;
  byId("open-mumu-directory").disabled = disabled || !preferences;
  byId("use-manual-adb").disabled = disabled;
  byId("connection-source").disabled = disabled;
  byId("mumu-instance").disabled = disabled || refreshing;
  byId("adb-serial").disabled = disabled;
  const gameControls = inputConnected();
  const state = snapshot?.state || "idle";
  const hasFrame = snapshot?.previewSequence != null;

  const connect = byId("connect");
  const connectionSlot = byId(connection ? "disconnect-slot" : "connect-slot");
  if (connect.parentElement !== connectionSlot) {
    const restoreFocus = document.activeElement === connect;
    connectionSlot.append(connect);
    if (restoreFocus) connect.focus();
  }
  byId("connection-panel").hidden = !!connection;
  byId("connection-capsule").hidden = !connection;
  byId("connection-label").textContent = connection?.label || "";
  byId("connection-label").title = connection?.label || "";
  byId("mode-pill").hidden = connection?.mode !== "readOnly";
  connect.disabled = busy || (!connection && (!sourceSelection() || !preferences || refreshing));
  connect.textContent = connection ? "断开" : "连接";
  connect.classList.toggle("primary", !connection);
  connect.classList.toggle("quiet", !!connection);
  byId("refresh-devices").disabled = busy || refreshing || connection !== null;
  byId("refresh-devices").title = refreshing ? "正在查找…" : "刷新实例";
  for (const [key, { directory }] of Object.entries(emulators)) {
    const editingDisabled = busy || instanceSearch[key].pending || !preferences;
    byId("choose-" + directory + "-directory").disabled = editingDisabled;
    byId("save-" + directory + "-directory").disabled = editingDisabled || !byId(directory + "-directory").value.trim();
    byId("reset-" + directory + "-directory").disabled = editingDisabled;
  }
  for (const [name, show] of Object.entries({
    start: state === "idle", pause: state === "running", resume: state === "paused",
    stop: state === "running" || state === "paused",
  })) {
    const button = byId(`run-${name}`);
    button.hidden = !(gameControls && show);
    button.disabled = button.hidden || busy;
  }
  byId("console-edit-formation").disabled = busy;
  const choices = byId("cultivation-choice");
  choices.hidden = !canChooseCultivation();
  for (const button of choices.querySelectorAll("button")) button.disabled = choices.hidden || busy;
  byId("refresh-preview").hidden = !connection;
  byId("refresh-preview").disabled = !connection || !hasFrame || busy || pendingPreview;
  byId("save-diagnostics").hidden = !connection;
  byId("save-diagnostics").disabled = !connection || !hasFrame || busy || savingDiagnostic;
  byId("route-navigation").disabled = busy;
  byId("save-resources").disabled = busy || !preferences;
  byId("reload-resources").disabled = busy;
  battle.render({ snapshot, connected: !!connection, enabled: gameControls, busy });
}

function renderStatistics(force = false) {
  if (!byId("statistics-live").hidden) renderGoals(snapshot?.goals, byId("statistics-goals"), true, art);
  updateStatistics(snapshot, force);
}

function eventChoiceText(choice) {
  if (!choice) return "";
  const verb = choice.fallback
    ? (choice.confirming ? "兜底确认" : "兜底选择")
    : (choice.confirming ? "确认" : "选择");
  return `${verb}第 ${choice.ordinal} 项${choice.label ? `「${choice.label}」` : ""}${choice.reason ? ` · ${choice.reason}` : ""}`;
}

function renderEventReview(review) {
  byId("review-event").hidden = !review;
  if (!review) return;
  const issue = review.issue || "";
  byId("review-title").textContent = review.title || "未读到";
  const options = byId("review-options");
  const labels = review.options.map((label) => label || "未读到");
  if (options.childElementCount !== labels.length || labels.some((label, index) => options.children[index]?.textContent !== label)) {
    options.replaceChildren(...labels.map((label) => {
      const item = document.createElement("li");
      item.textContent = label;
      return item;
    }));
  }
  byId("review-result").textContent = issue || "选项已核实";
  byId("review-fallback-row").hidden = review.safeExits == null;
  byId("review-fallback").textContent = review.safeExits
    ? `核实到 ${review.safeExits} 个安全退出项`
    : "没有核实到安全退出项";
}

function sceneRows(scene) {
  if (!scene) return [];
  const read = (value) => value || "未看清";
  const flags = (value) => value == null ? "未看清" : value ? "可用" : "不可用";
  const indexed = (rows, name) =>
    rows.map((row, index) => [`第 ${index + 1} 项`, read(name(row))]);
  const affixes = (data) => {
    if (!data) return "词条未看清";
    const tags = data.tags.map((tag) => `${tag.label || tag.family} ${tag.tier}`);
    if (data.unreadRows) tags.push(`${data.unreadRows} 行未读`);
    if (!data.bottomClear) tags.push("下方未看清");
    return tags.join(" · ") || "未见词条";
  };
  switch (scene.kind) {
    case "shop": {
      const typeNames = { Card: "卡牌", Gear: "装备", Other: "其他商品" };
      const rows = [];
      if (scene.credits != null) rows.push(["信用点", String(scene.credits)]);
      for (const shelf of scene.shelves) {
        const label = shelf.name || (shelf.category ? `${typeNames[shelf.category] || "商品"}名未看清` : "未看清");
        const suffix = { Unaffordable: " · 信用点不足", Unavailable: " · 不可用" }[shelf.margin] || "";
        rows.push([`货架 ${shelf.position}`, label + suffix]);
      }
      if (scene.openingPosition) rows.push(["当前判断", `查看货架 ${scene.openingPosition}`]);
      return rows;
    }
    case "openingDestiny":
      return scene.slotsLeftToRight.map((slot, i) =>
        [["左侧命运", "中间命运", "右侧命运"][i], slot.name || (slot.state === "empty" ? "空槽" : "名称未看清")]);
    case "route": {
      const labels = { Battle: "战斗", Elite: "精英", Event: "事件", Safety: "安全区",
        Shop: "商店", BattleReward: "战斗奖励", EliteReward: "精英奖励", EventReward: "事件奖励" };
      const rows = scene.origin ? [["当前位置", `第 ${scene.origin.column} 列 · 第 ${scene.origin.row} 行`]] : [];
      if (scene.reachable.length) rows.push(["已核实可达", scene.reachable.map((node) =>
        `第 ${node.row} 行 ${labels[node.kind] || "节点"}${node.seasonReward ? `（${node.seasonReward}）` : ""}`).join(" · ")]);
      if (scene.routePick) rows.push(["当前选择", scene.routePick]);
      return rows;
    }
    case "cardOffer":
      return indexed(scene.names, (name) => name);
    case "deck":
      return [["选中卡牌", read(scene.selected)], ["确认按钮", flags(scene.confirmReady)]];
    case "equipment":
      return (scene.equipmentReason ? [['选择理由', scene.equipmentReason]] : []).concat(indexed(scene.items, (item) => item.name && item.engraving ? `${item.name} · ${item.engraving}` : item.name));
    case "cardRecipient":
      return [["分配奖励", read(scene.name)], ["选中角色", scene.selected ? `第 ${scene.selected} 位` : "未看清"]];
    case "memory":
      if (scene.workshopTitle) return [["当前记忆", scene.workshopTitle]];
      return indexed(scene.candidates, (item) => item.title
        ? [item.title, item.effect, item.refreshRemaining == null ? null : `剩 ${item.refreshRemaining} 次刷新`].filter(Boolean).join(" · ")
        : null);
    case "maskBodyNotice":
      return [["面具通知", read(scene.bodyRead)], ["到账核对", scene.maskCredited ? "已计入目标" : "未新增计数"]];
    case "mask": {
      const rows = [];
      const actor = { Top: "上位", Middle: "中位", Bottom: "下位" }[scene.targetActor];
      if (scene.pairOwner) {
        const position = scene.otherVisibleCandidates?.findIndex((card) => card.center === scene.ownerCenter);
        const match = { absent: "本次没有该角色的面具", unresolved: "缺少同局头像参照或头像不清" }[scene.pairOwner];
        const owner = match ? (scene.maskReason || match) : (position === 0 ? "左侧面具" : "右侧面具");
        rows.push([actor || "目标角色", owner]);
        rows.push(["左右选项", scene.otherVisibleCandidates.map((card) => read(card.name)).join(" / ")]);
      } else {
        if (scene.equippedBody) rows.push(["已穿戴", scene.equippedBody]);
        rows.push([scene.maskPart === "engraving" || scene.equippedBody ? "当前刻印" : "面具本体", read(scene.name)]);
      }
      rows.push(["目标", scene.targetRemaining === 0 ? "已齐" : read(scene.targetNames?.join("、"))],
        ["剩余刷新", scene.refreshRemaining == null ? flags(scene.refreshAvailable) : `${scene.refreshRemaining} 次`]);
      return rows;
    }
    case "codex":
      return indexed(scene.candidates, (item) => {
        const storage = { Ordinary: "可存档", GodNoStorage: "无法存档", Unread: "存档条件未核实" }[item.storage];
        return [item.selected ? "已选中" : null, storage, affixes(item.affixes)].filter(Boolean).join(" · ");
      });
    case "seasonAffixes":
      return [["赛季词条", affixes(scene.affixes)]];
    case "dialog": {
      if (scene.crystalGuard) return [["水晶保护", scene.crystalGuard === "cancelOnly" ? "只取消" : "找不到取消键"]];
      const meaning = {
        Ordinary: "普通确认", MemorySkip: "跳过并消耗本次加工机会", PaidShopRefresh: "信用点刷新",
        FreeShopRefresh: "免费刷新商品", FreeCardSkip: "跳过卡牌奖励", FreeEquipmentRefine: "提炼装备",
        CodexGod: "领取神之介入法典", CodexObservation: "重新观测", Removal: "确认删卡", RemovalSkip: "跳过删卡",
        RewardMemoryLimit: "奖励触及记忆上限", SettlementSkipValidation: "不使用验证卡继续", Risky: "费用或操作条件待核实",
      }[scene.ocrMeaning];
      if (meaning) return [["弹窗正文", meaning]];
      return scene.safeCancelPoint ? [["弹窗依据", "已读到取消键，确认条件待核实"]] : [];
    }
    case "settlement": {
      const state = { Offer: "可领取", Claimed: "已领取", Absent: "无额外奖励", Unread: "未看清" };
      return [["验证卡", scene.extraRewardCards == null ? "未看清" : `${scene.extraRewardCards} 张`],
        ["额外奖励", state[scene.extraRewardState] || "未看清"]];
    }
    case "bossChoice":
      return [["左侧首领", read(scene.candidates[0])], ["右侧首领", read(scene.candidates[1])],
        ["选中位置", ["左侧", "右侧"][scene.selectedSlot] || "—"], ["确认按钮", flags(scene.confirmReady)]];
    default:
      return [];
  }
}

const routeKindLabels = {
  start: "起点", boss: "首领", Empty: "航点", Battle: "战斗", Elite: "精英战斗",
  Event: "未知区", Safety: "安全区", Shop: "商店", BattleReward: "奖励战斗",
  EliteReward: "精英奖励战斗", EventReward: "奖励未知区",
};

function renderRouteChart(chart, route) {
  const toggle = byId("route-navigation");
  toggle.setAttribute("aria-checked", String(routeNavigation));
  toggle.textContent = routeNavigation ? "已开启" : "已关闭";
  const container = byId("route-chart");
  const empty = byId("route-empty");
  const caption = byId("route-caption");
  const legend = byId("route-legend");
  const visible = routeNavigation && Boolean(chart?.nodes.length);
  container.hidden = !visible;
  legend.hidden = !visible;
  empty.hidden = visible;
  if (!visible) {
    caption.textContent = "";
    empty.textContent = !routeNavigation ? "按当前分路选路"
      : route?.status === "正在读取大地图" ? "正在读取大地图"
      : route?.status === "按当前位置选路" ? "本次按小地图选路" : "赛雷妮尔待命中";
    container.replaceChildren();
    delete container.dataset.content;
    return;
  }
  caption.textContent = chart.partial ? "部分路线未看清" : chart.complete ? "已连通首领" : "已核实 " + chart.columns + " 列";
  const signature = JSON.stringify(chart);
  if (container.dataset.content === signature) return;
  container.dataset.content = signature;
  const key = (point) => point.join(":");
  const current = chart.current && key(chart.current);
  const planned = chart.planned.map(key);
  if (current && planned.length && planned[0] !== current) planned.unshift(current);
  const plannedNodes = new Set(planned);
  const plannedEdges = new Set(planned.slice(1).map((node, index) => planned[index] + ">" + node));
  legend.querySelector(".legend-path").hidden = !plannedEdges.size;
  legend.querySelector(".legend-current").hidden = !current;
  const seasonLegend = legend.querySelector(".legend-season-reward");
  const rewards = new Set(chart.nodes.map((node) => node.seasonReward).filter(Boolean));
  seasonLegend.hidden = rewards.size === 0;
  seasonLegend.textContent = rewards.size === 1 ? rewards.values().next().value : "赛季奖励";
  const size = Math.max(1, chart.columns);
  const width = Math.max(224, 28 * size + 16);
  const xy = ([column, row]) => [18 + (size === 1 ? 0 : column * (width - 36) / (size - 1)), 12 + (row - 1) * 18];
  const svgNode = (tag, attributes, label) => {
    const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
    if (label) node.textContent = label;
    return node;
  };
  const chartSvg = svgNode("svg", { width, height: 96, viewBox: "0 0 " + width + " 96",
    preserveAspectRatio: "xMinYMid meet", role: "img", "aria-labelledby": "route-chart-description" });
  chartSvg.append(svgNode("title", { id: "route-chart-description" },
    chart.partial ? "通往首领的已核实分支" : chart.complete ? "起点至首领的路线" : "已读取的路线图"));
  const nodesByPoint = new Set(chart.nodes.map((node) => key(node.point)));
  const highlighted = [];
  for (const [a, b] of chart.links) {
    if (!nodesByPoint.has(key(a)) || !nodesByPoint.has(key(b))) continue;
    const [x1, y1] = xy(a);
    const [x2, y2] = xy(b);
    const selected = plannedEdges.has(key(a) + ">" + key(b));
    const line = svgNode("line", { x1, y1, x2, y2, class: selected ? "route-link is-planned" : "route-link" });
    if (selected) highlighted.push(line);
    else chartSvg.append(line);
  }
  chartSvg.append(...highlighted);
  for (const { point, kind, seasonReward } of chart.nodes) {
    const [x, y] = xy(point);
    const isCurrent = current === key(point);
    const active = plannedNodes.has(key(point));
    const group = svgNode("g", { transform: "translate(" + x + " " + y + ")",
      class: active ? "route-node is-planned" : "route-node", "data-kind": kind });
    const name = routeKindLabels[kind] || "节点";
    group.append(svgNode("title", {}, name + (seasonReward ? ` · ${seasonReward}` : "") + (isCurrent ? " · 当前位置" : "")));
    if (isCurrent) group.append(svgNode("circle", { class: "node-ring", r: 8 }));
    group.append(kind === "start" || kind === "boss"
      ? svgNode("path", { class: "node-symbol", d: "M0 -5 L5 0 L0 5 L-5 0 Z" })
      : svgNode("circle", { class: "node-symbol", r: 4.1 }));
    if (seasonReward) group.append(svgNode("path", { class: "node-season-reward", d: "M6 -8 L9 -5 L6 -2 L3 -5 Z" }));
    chartSvg.append(group);
  }
  container.replaceChildren(chartSvg);
}

function renderScene(scene, route, chart) {
  const target = byId("decision-scene");
  const rows = [];
  if (route) {
    rows.push(["路线规划", route.status]);
    if (route.next) rows.push(["下一步", route.next]);
    rows.push(["选路理由", route.reason]);
    if (!chart && route.path.length) rows.push(["剩余路线", route.path.join(" → ")]);
  }
  rows.push(...sceneRows(scene).filter(([label]) => label !== "当前选择" || !route?.next));
  target.hidden = rows.length === 0;
  const signature = JSON.stringify(rows);
  if (target.dataset.content === signature) return;
  target.dataset.content = signature;
  target.replaceChildren(...rows.map(([title, text]) => {
    const row = document.createElement("div");
    const label = document.createElement("dt");
    const value = document.createElement("dd");
    label.textContent = title;
    value.textContent = text;
    row.append(label, value);
    return row;
  }));
}

function renderDecision() {
  const decision = snapshot?.decision;
  const state = snapshot?.state;
  const thinking = "友纪思考中";
  const standalone = snapshot?.battle?.config?.mode && snapshot.battle.config.mode !== "farm";
  const text = !connection ? thinking
    : connection.mode === "readOnly" ? "只读预览"
    : state === "paused" ? snapshot.pause || "已暂停"
    : state === "running" && standalone && snapshot.battle.decision ? snapshot.battle.decision
    : state === "running" ? decision?.text || actionNames[decision?.action] || thinking
    : state === "stopped" ? "已停止" : thinking;
  const active = connection && (state === "running" || state === "paused");
  const value = byId("decision-value");
  if (active || !dashboard.preview()?.plan && !tauri) value.textContent = text;
  const domain = active && decision?.domain;
  const timed = connection && Number.isFinite(snapshot?.frameMs);
  const details = byId("decision-review");
  details.hidden = !domain && !timed && !latestAction && !(active && decision?.event?.review);
  if (details.hidden) details.open = false;
  byId("decision-domain").hidden = !domain;
  if (domain) byId("domain-name").textContent = domain;
  byId("frame-timing").hidden = !timed;
  if (timed) byId("frame-time").textContent = snapshot.frameMs.toFixed(2) + " ms";
  const event = active ? decision?.event : null;
  const route = active && routeNavigation ? decision?.route : null;
  const chart = active && routeNavigation ? snapshot?.routeChart : null;
  renderScene(connection ? snapshot?.scene : null, route, chart);
  renderRouteChart(chart, route);
  byId("decision-event").hidden = !event;
  if (event) {
    byId("decision-event-name").textContent = event.recoveryReason
      ? [event.name, event.recoveryReason].filter(Boolean).join(" · ")
      : event.name || event.status;
    byId("decision-event-option").hidden = !event.choice;
    byId("decision-event-choice").textContent = eventChoiceText(event.choice);
  }
  renderEventReview(event?.review);
  byId("decision-action").hidden = !latestAction;
  if (latestAction) {
    const label = byId("decision-action-name");
    label.textContent = !event?.choice && latestAction.event?.choice
      ? eventChoiceText(latestAction.event.choice)
      : latestAction.name;
    byId("decision-delivery").textContent = latestAction.delivery || thinking;
  }
  return text;
}

function sceneTitle(view) {
  if (view?.previewSequence == null) return "当前场景";
  if (!view.capturedAtUnixUs) return "上次画面 · 采集时间未知";
  const captured = Math.floor(view.capturedAtUnixUs / 1000);
  const label = Date.now() - captured >= 2000 ? "暂无新画面" : "当前场景";
  return `${label} · ${new Date(captured).toTimeString().slice(0, 8)} 采集`;
}

function renderCultivation(task, draft, run) {
  const farm = task?.mode === "farm";
  const view = run || draft;
  const plan = view?.plan;
  const profile = view?.cultivationProfile;
  const character = farm ? plan?.character : null;
  const actor = plan?.cultivationPending ? null : plan?.actor;
  const position = actor ? (character && draft ? "预计培养" : "培养") + actor
    : character ? "培养位待定位" : "";
  const members = farm ? profile?.formationMembers || draft?.formationMembers || [] : [];
  const slot = character && ["左侧", "中间", "右侧"][members.indexOf(character)];
  const runPlacement = run && actor && character && plan.cultivation?.replace(`${character} · `, "");
  const placement = runPlacement || (slot ? `编队${slot}${actor ? " → " : " · "}${position}` : position);
  const title = character || (farm && position) || (task?.mode === "sortie" ? "独立出击"
    : task?.mode === "assist" ? "智能辅助" : snapshot?.pageName || "等待识别");
  const map = farm && plan ? planTitle(plan) : "";
  const style = character ? profile?.recommendedStyle : null;
  const required = requiredProgress(view?.goals || []);
  byId("status-title").textContent = draft ? "下次刷取" : plan && farm ? "培养角色" : sceneTitle(snapshot);
  byId("page-name").textContent = title;
  byId("page-name").title = title;
  byId("cultivation-style").hidden = !style;
  byId("cultivation-style").textContent = style || "";
  const context = [map, character ? placement : "", !farm && run ? run.pageName : ""].filter(Boolean).join(" · ");
  byId("cultivation-context").hidden = !context;
  byId("cultivation-context").textContent = context;
  const portrait = character || (farm && actor ? actor[0] : null);
  art.renderAvatar(byId("cultivation-portrait"), portrait);
  byId("cultivation-metrics").hidden = !farm;
  byId("cultivation-rounds").textContent = (run?.completedRounds ?? 0) + " 轮";
  byId("cultivation-saves").textContent = (run?.qualifiedSaves ?? 0) + " 份";
  const editable = farm && !!draft;
  const hasMembers = members.some(Boolean);
  byId("formation-slot-panel").hidden = !editable && !hasMembers;
  byId("console-edit-formation").hidden = !editable;
  byId("console-recommendations").hidden = !editable || hasMembers || !!character;
  const label = byId("formation-slot-label");
  label.textContent = hasMembers ? "编队" : character ? "请登记游戏中的编队位置" : "未登记编队";
  label.title = draft?.formationSummary || plan?.cultivation || "";
  const key = JSON.stringify([members, character]);
  if (consoleFormation !== key) {
    consoleFormation = key;
    byId("console-formation-portraits").replaceChildren(...(hasMembers ? members.map(name => {
      const chip = document.createElement("span");
      chip.className = "formation-chip";
      if (name && name === character) {
        chip.classList.add("is-cultivation");
        chip.title = "培养角色";
      }
      const text = document.createElement("span");
      text.textContent = name || "未登记";
      chip.append(art.avatar(name), text);
      return chip;
    }) : []));
  }
  return { title, portrait, character, position, map, required };
}

const isActiveRun = (view) => view?.state === "running" || view?.state === "paused";
window.sugarSettingsContext = () => ({
  preferences: preferences && { complete_rounds: preferences.complete_rounds, stop_basis: preferences.stop_basis },
  active: isActiveRun(snapshot),
});

function renderStatus(value) {
  const wasActive = isActiveRun(snapshot);
  snapshot = value || null;
  if (wasActive !== isActiveRun(snapshot) && !byId("page-settings").hidden) {
    byId("settings-frame").contentWindow?.refreshSugarSettingsContext?.();
  }
  const state = snapshot?.state || "idle";
  const previewing = connection?.mode === "readOnly" && snapshot?.previewSequence != null;
  const collecting = Boolean(connection && snapshot?.collectionEnabled && state === "idle");
  const stateName = collecting ? "采集中" : previewing ? "只读中"
    : state === "idle" && snapshot?.elapsedMs != null ? "已停止" : runStates[state] || state;
  const style = state === "paused" ? "warn" : state === "running" || state === "preview" || previewing || collecting ? "good" : "neutral";
  pill(byId("run-state"), stateName, style);
  const run = ["running", "paused"].includes(state) ? snapshot : null;
  const task = run?.battle?.config || battle.config();
  const pendingPlan = run ? null : dashboard.preview();
  const draft = !previewing && !collecting ? pendingPlan : null;
  const cultivation = renderCultivation(task, draft, run);
  byId("preset-reminder").hidden = !!run;
  if (!run) {
    const name = pendingPlan?.plan?.character || "当前培养角色";
    const reminderCharacter = byId("preset-reminder-character");
    if (reminderCharacter.textContent !== name) reminderCharacter.textContent = name;
  }
  const stop = stopDisplay(run, draft, preferences, task, cultivation.required);
  const liveFarm = Boolean(run && task?.mode === "farm");
  byId("statistics-live").hidden = !liveFarm;
  if (liveFarm) {
    art.renderAvatar(byId("statistics-portrait"), cultivation.character);
    byId("statistics-character").textContent = cultivation.character || cultivation.position || "培养位待核实";
    byId("statistics-context").textContent =
      [cultivation.character ? cultivation.position : "", cultivation.map].filter(Boolean).join(" · ");
    const time = statisticsDuration(run.elapsedMs);
    byId("statistics-elapsed").textContent = "本次用时 " + time;
    const { required } = cultivation;
    byId("statistics-required").textContent = !required.total ? "" : required.done == null
      ? "本轮必达待核实" : "本轮必达 " + required.done + " / " + required.total;
    byId("statistics-consecutive").textContent = stop.text;
    byId("statistics-pause").textContent = run.pause || (state === "paused" ? "已暂停" : "");
    byId("statistics-pause").hidden = !byId("statistics-pause").textContent;
  }
  const stopButton = byId("plan-limit");
  if (stopButton.textContent !== (stop.text || "—")) stopButton.textContent = stop.text || "—";
  if (!connection) latestAction = null;
  const action = renderDecision();
  const waiting = collecting ? "正在采集手动画面" : previewing || run ? action : "等待开始运行";
  renderClocks({ run, stop, task, cultivation, action: waiting, stateName, style,
    chooseCultivation: canChooseCultivation(), deviceLabel: connection?.label || "" }, pill, art);
  byId("task-metric").hidden = task?.mode === "farm" || !task;
  byId("progress-label").textContent = "状态";
  byId("progress-value").textContent = "—";
  byId("checkpoint-label").textContent = "当前楼层";
  byId("checkpoint-label").parentElement.hidden = !run && task?.mode === "farm";
  byId("checkpoint").textContent = run?.checkpoint > 0 ? run.checkpoint + " 层" : "—";
  byId("remove-label").textContent = draft ? "删卡配额" : "删卡剩额";
  byId("copy-label").textContent = draft ? "复制配额" : "复制剩额";
  byId("remove-quota").textContent = (draft || run)?.quotas?.remove ?? "—";
  byId("copy-quota").textContent = (draft || run)?.quotas?.copy ?? "—";
  if (task && task.mode !== "farm" && (draft || run)) {
    const reports = run?.battle;

    const sortie = task.mode === "sortie";
    byId("checkpoint-label").textContent = "战斗方式";
    byId("checkpoint").textContent = task.strategy === "auto" ? "自律" : "友纪出牌";
    byId("remove-label").textContent = draft ? "难度" : "战斗场次";
    byId("remove-quota").textContent = draft ? task.difficulty ?? "当前" : reports?.battles ?? 0;
    const limit = Number.isInteger(task.roundLimit) ? task.roundLimit : "—";
    byId("copy-label").textContent = draft && sortie ? "结算次数" : "运行时长";
    byId("copy-quota").textContent = draft && sortie ? limit : clock(reports?.elapsedMs);
    if (draft && sortie) {
      byId("progress-label").textContent = "以太";
      byId("progress-value").textContent = task.acceptEntryCost ? "10 × 1" : "不使用";
    } else {
      const auto = task.strategy === "auto";
      byId("progress-label").textContent = auto ? "出击难度" : "出牌次数";
      byId("progress-value").textContent = auto ? task.difficulty ?? "当前" : reports?.cardsPlayed ?? "—";
    }
  }
  byId("runtime-alerts").hidden = !run?.pause;
  byId("pause-reason").textContent = run?.pause || "";
  dashboard.render(snapshot, battle.config());
  if (!byId("page-statistics").hidden) renderStatistics();
  if (snapshot?.error && snapshot.error !== lastError) {
    announce(snapshot.error, true);
  }
  lastError = snapshot?.error || null;
  controls();
}

function instanceStatus(source) {
  const search = instanceSearch[source];
  const emulator = emulators[source];
  if (!search?.result) return { hint: "", prompt: "等待查找实例" };
  const { instances = [], issue } = search.result;
  const name = emulator.name;
  if (issue) return {
    hint: (instanceIssues[issue] || instanceIssues.queryFailed)(name),
    prompt: installationIssues.has(issue) ? "需要检查安装目录" : "实例查询失败",
  };
  if (instances.some(item => item.running)) return { hint: "", prompt: "请选择运行中的实例" };
  if (instances.some(item => item.processStarted)) return { hint: "模拟器正在启动，请稍后刷新。", prompt: "模拟器正在启动" };
  if (instances.length) return { hint: "请启动一个 " + name + " 实例后刷新。", prompt: "没有运行中的实例" };
  return { hint: "未发现 " + name + " 实例，请检查多开器。", prompt: "未发现 " + name + " 实例" };
}

function renderInstances() {
  const source = byId("connection-source").value;
  const search = instanceSearch[source];
  if (!search) return;

  const select = byId("mumu-instance");
  select.setAttribute("aria-label", emulators[source].name + " 实例");
  select.replaceChildren(new Option(instanceStatus(source).prompt, ""));
  const { instances = [], listId } = search.result || {};
  for (const item of instances) {
    const port = item.adbPort ?? item.adb_port;
    const status = item.running ? "运行中" : item.processStarted ? "启动中" : "已停止";
    const label = "#" + item.id + " " + item.name;
    const summary = label + " · " + status + (source === "mumu" ? " · " + (port ? "ADB " + port : "ADB 未知") : "");
    const option = new Option(summary, item.id);
    option.dataset.label = label;
    option.dataset.listId = listId;
    if (source === "mumu") option.dataset.adbAvailable = !!item.adbSerial;
    option.disabled = !item.running;
    select.add(option);
  }
  const running = instances.filter(item => item.running);
  if (running.some(item => String(item.id) === search.selected)) {
    select.value = search.selected;
  } else if (running.length === 1) {
    select.value = String(running[0].id);
  }
  search.selected = select.value;
}

async function refreshDevices(source = byId("connection-source").value) {
  const search = instanceSearch[source];
  if (!tauri || !search || search.pending || connection) return;
  search.pending = true;
  search.error = "";
  controls();
  try {
    search.result = await invoke(emulators[source].list) || {};
    if (!search.result.sameInstallation) search.selected = "";
    if (!search.selected && source === "ldPlayer" && search.result.installationKey) {
      let remembered;
      try { remembered = JSON.parse(localStorage.getItem(ldInstancePreference)); } catch { /* Optional local preference. */ }
      if (remembered?.installation === search.result.installationKey
          && search.result.instances?.some(row => row.id === remembered.id && row.name === remembered.name && row.running)) {
        search.selected = String(remembered.id);
      }
    }
  } catch {
    search.result = { issue: "queryFailed" };
    search.selected = "";
  } finally {
    search.pending = false;
    if (byId("connection-source").value === source) renderInstances();
    controls();
  }
}


async function protectedAction(callback) {
  if (busy) return;
  busy = true;
  controls();
  try {
    announce("");
    await callback();
  } catch (error) {
    announce(errorText(error), true);
  } finally {
    busy = false;
    controls();
  }
}

async function changeConnection() {
  if (connection) {
    await invoke("runtime_disconnect");
    connection = null;
    lastError = null;
    resetPreview();
    renderStatus(null);
    if (!instanceSearch[byId("connection-source").value]?.result) void refreshDevices();
    return;
  }
  const source = sourceSelection();
  if (!source) return;
  const mode = acceptanceReadOnly ? "readOnly" : "inputEnabled";
  const { label, ...request } = source;
  let next;
  try {
    next = await invoke("runtime_connect", {
      request: { ...request, mode, routeNavigation, approved: mode === "inputEnabled" },
    });
  } catch (error) {
    if (source.source !== "ldPlayer") throw error;
    instanceSearch.ldPlayer.error = errorText(error);
    return;
  }
  if (instanceSearch[source.source]) instanceSearch[source.source].error = "";
  if (!acceptanceReadOnly) {
    localStorage.setItem(connectionPreference, source.source);
    if (source.source === "ldPlayer") {
      const { installationKey, instances } = instanceSearch.ldPlayer.result;
      const instance = instances.find(row => row.id === source.instanceId);
      if (installationKey && instance) localStorage.setItem(ldInstancePreference, JSON.stringify({
        installation: installationKey, id: instance.id, name: instance.name,
      }));
    }
  }
  connection = { label: next?.deviceLabel || label, mode };
  resetPreview();
  if (next?.state) renderStatus(next);
  await refreshSnapshot();
}

async function refreshSnapshot() {
  if (pendingSnapshot) return;
  pendingSnapshot = true;
  try {
    const source = connection;
    const value = await invoke("runtime_snapshot");
    if (connection !== source) return;
    if (value?.mode && !connection) {
      connection = { mode: value.mode, label: value.deviceLabel || value.label || "已连接实例" };
      resetPreview();
    } else if (!value?.mode && connection) {
      connection = null;
      resetPreview();
    }
    renderStatus(value);
  } catch (error) {
    const message = errorText(error);
    if (lastError !== message) {
      lastError = message;
      announce(message, true);
    }
  } finally {
    pendingSnapshot = false;
  }
}

async function refreshPreview() {
  const dialog = byId("preview-dialog");
  if (pendingPreview || !connection || dialog.open) return;
  resetPreview();
  dialog.showModal();
  pendingPreview = true;
  controls();
  const source = connection;
  try {
    const preview = await invoke("runtime_preview");
    if (connection !== source || !dialog.open) return;
    if (!preview) throw new Error("暂未取得画面。");
    if (!/^data:image\/(png|jpeg|webp);base64,[a-zA-Z0-9+/=]+$/.test(preview.dataUrl || "")) {
      throw new Error("预览格式无效。");
    }
    byId("preview-image").src = preview.dataUrl;
    byId("preview-image").hidden = false;
    byId("preview-empty").hidden = true;
    const [width, height] = snapshot?.sourceSize || [preview.width, preview.height];
    byId("preview-meta").textContent = `${width} × ${height}`;
  } catch (error) {
    byId("preview-empty").textContent = errorText(error);
  } finally {
    pendingPreview = false;
    controls();
  }
}

async function control(action) {
  if (!inputConnected()) return;
  const request = { action };
  if (action === "start") {
    request.battle = battle.config();
    if (!await flushParameters(() => changePage("settings"))) {
      throw new Error("运行参数尚未保存，请在运行参数页修正输入或重试保存后再开始。");
    }
    latestAction = null;
    renderDecision();
  }
  const value = await invoke("runtime_control", { request });
  if (value?.state) renderStatus(value);
  else await refreshSnapshot();
}

const emptyLog = byId("log-empty");
function prepareLogClear() {
  const log = byId("log-entries");
  const prior = Array.from(log.children);
  return () => {
    // Keep events delivered while the disk operation was in flight.
    for (const row of prior) row.remove();
    if (!log.childElementCount) log.append(emptyLog);
    followLog = true;
    byId("log-latest").hidden = true;
  };
}

function appendLog(event) {
  if (event.kind === "diagnostic") refreshDiagnosticRecords();
  const container = byId("log-entries");
  if (!byId("last-review").hidden) {
    byId("last-review").hidden = true;
    byId("log-scroll").hidden = false;
    byId("logs-title").textContent = "运行日志";
  }
  byId("log-empty")?.remove();
  const scroll = byId("log-scroll");
  const actionName = event.data?.actionName || actionNames[event.data?.action] || "页面操作";
  if (connection && event.kind === "action" && event.data?.attemptId != null) {
    latestAction = { id: event.data.attemptId, action: event.data.action, name: actionName, event: event.data.event, delivery: null };
    renderDecision();
  } else if (event.kind === "delivery" && latestAction && latestAction.id === event.data?.attemptId) {
    latestAction.delivery = deliveryNames[event.data.report] || event.detail;
    renderDecision();
    // A successful delivery already has an action row. Keep failures visible.
    if (event.data.report === "Sent") return;
  }
  const row = document.createElement("tr");
  const timestamp = document.createElement("td");
  const kind = document.createElement("td");
  const detail = document.createElement("td");
  const millis = event.timeMs ?? event.time_ms;
  timestamp.textContent = Number.isFinite(millis) && millis > 0
    ? new Date(millis).toLocaleTimeString("zh-CN", { hour12: false })
    : "—";
  const tag = document.createElement("span");
  const failed = event.kind === "delivery" && event.data?.report !== "Sent";
  tag.className = "log-tag " + (failed ? "warn" : eventTones[event.kind] || "neutral");
  tag.textContent = eventNames[event.kind] || "状态";
  kind.append(tag);
  const context = event.data?.event;
  const label = event.kind === "action"
    ? (event.data?.gatewayReason || event.data?.maskDetail || (context?.choice || context?.declarationReason
      ? [context.name || context.status, eventChoiceText(context.choice), context.declarationReason].filter(Boolean).join(" · ")
      : [actionName, event.data?.route?.next].filter(Boolean).join(" · ")))
    : event.kind === "delivery" ? deliveryNames[event.data?.report] : null;
  detail.textContent = label || (typeof event.detail === "string" ? event.detail : JSON.stringify(event.detail ?? ""));
  const incident = event.data?.incidentId;
  if (event.kind === "diagnostic" && typeof incident === "string" && incident) {
    const link = document.createElement("button");
    link.type = "button";
    link.className = "action quiet log-case";
    link.textContent = "查看现场";
    link.addEventListener("click", () => openDiagnosticRecord(incident));
    detail.append(link);
  }
  row.append(timestamp, kind, detail);
  container.append(row);
  while (container.childElementCount > 240) container.firstElementChild.remove();
  if (followLog && scroll.clientHeight) scroll.scrollTop = scroll.scrollHeight;
  if (["paused", "status", "recovery", "watchdog"].includes(event.kind)) void refreshSnapshot();
}

function setTextControl(id, value) {
  byId(id).value = value ?? "";
}

function renderEmulatorDirectory(directory, message = "") {
  const path = preferences?.[directory + "_home"];
  const displayPath = path?.replace(/^\\\\\?\\(UNC\\)?/i, (_, unc) => unc ? "\\\\" : "");
  setTextControl(directory + "-directory", displayPath);
  byId("reset-" + directory + "-directory").hidden = !path;
  byId(directory + "-directory-hint").textContent = message || (path
    ? "已指定安装目录。"
    : "通常无需设置。自动查找失败时，可选择或粘贴安装目录。");
}

async function saveEmulatorDirectory(source, path) {
  const { directory, name } = emulators[source];
  const saved = await invoke("save_" + directory + "_directory", { path });
  preferences[directory + "_home"] = saved;
  const search = instanceSearch[source];
  search.result = null;
  search.selected = "";
  search.error = "";
  const message = saved ? "已找到 " + name + " 管理工具。" : "已恢复自动查找。";
  renderEmulatorDirectory(directory, message + (connection ? "下次连接时生效。" : ""));
  if (byId("connection-source").value === source) {
    renderInstances();
    if (!connection) await refreshDevices(source);
  }
}

function renderPreferences(state) {
  preferences = state.preferences;
  if (!byId("page-settings").hidden) {
    byId("settings-frame").contentWindow?.refreshSugarSettingsContext?.();
  }
  acceptanceReadOnly = !!state.acceptance_read_only;
  setTextControl("asset-path", preferences.assets_path);
  setTextControl("adb-path", preferences.adb_path);
  for (const { directory } of Object.values(emulators)) renderEmulatorDirectory(directory);
  setTextControl("diagnostics-directory", preferences.diagnostics_directory);
  byId("diagnostics-directory").title = state.effective_diagnostics || "";
  setTextControl("ocr-directory", preferences.ocr_directory);
  setTextControl("complete-rounds", preferences.complete_rounds ?? 0);
  setTextControl("stop-basis", preferences.stop_basis || "consecutive");
  updateStopHint();
  for (const key of fileKeys) setTextControl("ocr-" + key, preferences.ocr_hashes?.[key]);
  const watchdog = ["pause", "adb_restart"].includes(preferences.watchdog)
    ? preferences.watchdog : "restart_round";
  document.querySelector(`input[name="watchdog"][value="${watchdog}"]`).checked = true;
  byId("protect-qualified").checked = preferences.protect_qualified_on_stall !== false;
  const activeAssets = state.effective_assets && !state.asset_error;
  pill(byId("asset-status"), activeAssets ? "可用" : state.asset_error ? "校验未通过" : "尚未定位", activeAssets ? "good" : "warn");
  byId("asset-resolved").textContent = state.asset_error || "";
  byId("asset-resolved").hidden = !state.asset_error;
  byId("asset-status").title = state.effective_assets || "";
  const ocr = state.ocr;
  const ocrLabel = ocr?.state === "ready" ? "已就绪"
    : ocr?.state === "restartRequired" ? "OCR 待重启" : "纯视觉模式";
  pill(byId("ocr-status"), ocrLabel,
    ocr?.state === "ready" ? "good" : ["invalid", "restartRequired"].includes(ocr?.state) ? "warn" : "neutral");
  byId("ocr-status").title = ocr?.detail || "";
  byId("ocr-note").textContent = ocr?.detail || "";
  byId("ocr-note").hidden = ocr?.state === "ready" || !ocr?.detail;
  for (const key of fileKeys) {
    const file = ocr?.files?.find((item) => item.key === key);
    const label = byId(`ocr-${key}-status`);
    label.textContent = ocrFileLabel(file);
    label.dataset.check = file?.status || "unconfigured";
    label.title = [file?.path, file?.sha256].filter(Boolean).join("\n");
  }
  renderStatus(snapshot);
}

function ocrFileLabel(file) {
  if (!file) return "未配置";
  const labels = {
    unconfigured: "未配置", missing: "文件缺失", invalid: "无效", hash_missing: "缺少校验值",
    ready: "SHA-256 已通过", verified: "SHA-256 已通过", mismatch: "SHA-256 不匹配",
    error: "校验失败", unchecked: "尚未校验",
  };
  return labels[file.status] || file.status || "未配置";
}

async function loadPreferences(recheck = false) {
  try {
    const command = recheck ? "refresh_desktop_preferences" : "desktop_preferences";
    renderPreferences(await invoke(command));
  } catch (error) {
    announce(errorText(error), true);
  }
}

function updateDebugRecovery() {
  byId("run-debug-recovery-row").hidden = !byId("run-debug").checked;
  byId("debug-status").hidden = !byId("run-debug").checked;
}

function loadRunControls() {
  if (loadingRunControls) return loadingRunControls;
  const request = readRunControls().finally(() => {
    if (loadingRunControls === request) loadingRunControls = null;
  });
  loadingRunControls = request;
  return request;
}

async function readRunControls() {
  const revision = profileRevision;
  try {
    const { controls, delayOptions } = await invoke("settings_action", {
      action: "read_run_controls", payload: null,
    });
    if (revision !== profileRevision) return;
    byId("run-cadence").value = String(controls.cadence);
    const delay = byId("run-delay");
    delay.replaceChildren(...delayOptions.map((label, index) => new Option(label, String(index))));
    delay.value = String(controls.delay);
    byId("run-debug").checked = controls.debug;
    byId("run-debug-recovery").checked = controls.debugRecovery;
    updateDebugRecovery();
    byId("advanced-run-fields").disabled = false;
    byId("advanced-debug-fields").disabled = false;
    runControlsLoaded = true;
  } catch (error) {
    if (byId("advanced-run-settings").open || byId("advanced-diagnostics").open) announce(errorText(error), true);
  }
}

async function savePreferences() {
  const rounds = byId("complete-rounds");
  if (!rounds.validity.valid) {
    rounds.focus();
    throw new Error(rounds.validity.valueMissing
      ? "请填写停止数量。填 0 按运行参数执行。"
      : "停止数量须为 0 至 65535 的整数。");
  }
  const read = (id) => byId(id).value.trim();
  const directory = read("ocr-directory");
  const hashes = {};
  for (const key of fileKeys) {
    const value = read("ocr-" + key).toLowerCase();
    if (value && !/^[\da-f]{64}$/.test(value)) {
      byId("advanced-paths").open = true;
      byId("ocr-" + key).focus();
      throw new Error("SHA-256 校验值需为 64 位十六进制字符。");
    }
    hashes[key] = value;
  }
  const watchdog = document.querySelector('input[name="watchdog"]:checked')?.value || "restart_round";
  const newValues = {
    assets_path: read("asset-path") || null,
    adb_path: read("adb-path") || "adb",
    diagnostics_directory: read("diagnostics-directory") || null,
    ocr_directory: directory || null,
    ocr_hashes: hashes,
    watchdog,
    protect_qualified_on_stall: byId("protect-qualified").checked,
    stop_basis: read("stop-basis"),
    complete_rounds: rounds.valueAsNumber,
  };
  const runControls = runControlsLoaded ? {
    cadence: Number(byId("run-cadence").value),
    delay: Number(byId("run-delay").value),
    debug: byId("run-debug").checked,
    debugRecovery: byId("run-debug-recovery").checked,
  } : null;
  const updated = await invoke("save_desktop_preferences", { preferences: newValues });
  renderPreferences(updated);
  if (runControls) {
    try {
      await invoke("settings_action", { action: "save_run_controls", payload: runControls });
    } catch (error) {
      throw new Error("本地配置已保存，高级运行设置未保存。" + errorText(error));
    }
  } else {
    await loadRunControls();
  }
  await refreshPlan();
  announce(connection
    ? "已保存。停止条件和高级运行参数下次开始生效，资源和连接设置重新连接后生效。"
    : "已保存并检查本地配置。");
}

document.querySelectorAll(".navigation [data-page]").forEach((button) =>
  button.addEventListener("click", () => changePage(button.dataset.page)));
byId("connection-source").addEventListener("change", () => {
  renderInstances();
  controls();
  const source = byId("connection-source").value;
  if (!instanceSearch[source]?.result) void refreshDevices(source);
});
byId("mumu-instance").addEventListener("change", () => {
  const search = instanceSearch[byId("connection-source").value];
  if (search) {
    search.selected = byId("mumu-instance").value;
    search.error = "";
  }
  controls();
});
byId("adb-serial").addEventListener("input", controls);
byId("refresh-devices").addEventListener("click", () => void refreshDevices());
byId("open-mumu-directory").addEventListener("click", () => {
  const directory = emulators[byId("connection-source").value]?.directory;
  if (!directory) return;
  changePage("resources");
  byId("choose-" + directory + "-directory").focus();
});
byId("use-manual-adb").addEventListener("click", () => {
  byId("connection-source").value = "adb";
  controls();
  byId("adb-serial").focus();
});
for (const [source, { directory }] of Object.entries(emulators)) {
  const input = byId(directory + "-directory");
  input.addEventListener("input", controls);
  byId("choose-" + directory + "-directory").addEventListener("click", () => void protectedAction(async () => {
    const path = await invoke("choose_" + directory + "_directory");
    if (path) await saveEmulatorDirectory(source, path);
  }));
  byId("save-" + directory + "-directory").addEventListener("click", () => void protectedAction(() =>
    saveEmulatorDirectory(source, input.value.trim().replace(/^"(.*)"$/, "$1"))));
  byId("reset-" + directory + "-directory").addEventListener("click", () => void protectedAction(() =>
    saveEmulatorDirectory(source, null)));
}
byId("connect").addEventListener("click", () => void protectedAction(changeConnection));
byId("route-navigation").addEventListener("click", () => void protectedAction(async () => {
  const enabled = !routeNavigation;
  const next = inputConnected() ? await invoke("runtime_route_navigation", { enabled }) : snapshot;
  routeNavigation = enabled;
  localStorage.setItem(routePreference, enabled ? "on" : "off");
  renderStatus(next);
}));
byId("log-scroll").addEventListener("scroll", (event) => {
  const scroll = event.currentTarget;
  if (!scroll.clientHeight) return;
  followLog = scroll.scrollTop + scroll.clientHeight >= scroll.scrollHeight - 15;
  byId("log-latest").hidden = followLog;
});
byId("log-latest").addEventListener("click", () => {
  const scroll = byId("log-scroll");
  followLog = true;
  scroll.scrollTop = scroll.scrollHeight;
  scroll.focus({ preventScroll: true });
  byId("log-latest").hidden = true;
});
byId("refresh-preview").addEventListener("click", () => void refreshPreview());
// Waiting for a fresh screenshot must never disable Pause, Stop or Disconnect.
byId("save-diagnostics").addEventListener("click", async () => {
  if (!connection || savingDiagnostic || busy) return;
  const source = connection;
  savingDiagnostic = true;
  controls();
  announce("正在保存截图诊断…");
  try {
    const paths = await invoke("runtime_save_diagnostics");
    const age = paths.frame_age_ms == null ? "帧龄未知" : `帧龄 ${paths.frame_age_ms} ms`;
    const detail = paths.stale ? `未取到新画面，已保存最后一帧（${age}）。` : "已保存点击后的新帧。";
    const message = `${detail}原图 ${paths.image}，诊断 ${paths.diagnosis}`;
    if (connection === source && !byId("notice").classList.contains("is-error")) {
      announce(message, paths.stale);
    }
  } catch (error) {
    if (connection === source) announce("截图诊断保存失败。" + errorText(error), true);
  } finally {
    savingDiagnostic = false;
    controls();
  }
});
const actions = {
  "cultivate-top": "cultivateTop", "cultivate-middle": "cultivateMiddle", "cultivate-bottom": "cultivateBottom",
  "run-start": "start", "run-pause": "pause", "run-resume": "resume", "run-stop": "stop",
};
for (const [id, command] of Object.entries(actions)) {
  byId(id).addEventListener("click", () => void protectedAction(() => control(command)));
}
function openSettingsEditor(method) {
  changePage("settings");
  if (settingsEditorReady) byId("settings-frame").contentWindow[method]();
  else pendingSettingsEntry = method;
}

byId("console-recommendations").addEventListener("click", () => {
  changePage("profiles");
  const recommended = byId("show-recommendations");
  recommended.click();
  recommended.focus();
});
byId("console-edit-formation").addEventListener("click", () => {
  void protectedAction(async () => {
    if (!await flushParameters()) throw new Error("请先保存运行参数。");
    openSettingsEditor("openSugarFormation");
  });
});
byId("adjust-plan").addEventListener("click", () => openSettingsEditor("openSugarGoals"));
byId("run-debug").addEventListener("change", updateDebugRecovery);
function updateStopHint() {
  const saves = byId("stop-basis").value === "qualified_saves";
  byId("limit-unit").textContent = saves ? "份" : "轮";
  byId("rounds-hint").textContent = saves
    ? "需设置必达目标。填 0 按运行参数执行，下次开始生效。"
    : "填 0 按运行参数执行，下次开始生效。";
}
byId("stop-basis").addEventListener("change", updateStopHint);
for (const id of ["advanced-run-settings", "advanced-diagnostics"]) {
  byId(id).addEventListener("toggle", () => {
    if (byId(id).open && !runControlsLoaded) void loadRunControls();
  });
}
byId("open-connection-controls").addEventListener("click", () => {
  changePage("console");
  if (connection) byId("page-console").scrollTop = 0;
  else byId("connection-source").focus();
});
byId("reload-resources").addEventListener("click", () => void protectedAction(async () => {
  await loadPreferences(true);
  await loadRunControls();
}));
byId("save-resources").addEventListener("click", () => void protectedAction(savePreferences));
function flushParameters(showEditor) {
  return byId("settings-frame").contentWindow?.flushSugarSettings?.(showEditor) ?? true;
}

async function flushOnClose() {
  try {
    const editor = byId("settings-frame").contentWindow;
    if (editor?.hasPendingSugarSettings?.()) await flushParameters();
    await rememberMiniPosition();
  } finally {
    await invoke("settings_close_ready");
  }
}

const { refresh: refreshProfiles, clearCopyFeedback: clearProfileCopyFeedback } = bindProfiles({
  invoke, errorText, flushParameters, art,
  async profileLoaded(kind, limit) {
    setTextControl("complete-rounds", limit.count);
    setTextControl("stop-basis", limit.basis);
    preferences = { ...preferences, complete_rounds: limit.count, stop_basis: limit.basis };
    updateStopHint();
    await refreshPlan();
    const editor = byId("settings-frame");
    if (editor.hasAttribute("src")) {
      settingsEditorReady = false;
      editor.src = "settings.html";
    }
    profileRevision++;
    loadingRunControls = null;
    runControlsLoaded = false;
    byId("advanced-run-fields").disabled = true;
    byId("advanced-debug-fields").disabled = true;
    byId("debug-status").hidden = true;
    if (kind === "recommended") changePage("console");
    announce(connection ? "方案已载入，下次开始运行时生效。" : "方案已载入。",
      false, kind === "recommended" ? "console" : "profiles");
  },
});

window.addEventListener("message", (event) => {
  if (event.origin !== location.origin || event.source !== byId("settings-frame").contentWindow) return;
  if (event.data?.type === "sugar-settings-ready") {
    settingsEditorReady = true;
    const method = pendingSettingsEntry;
    pendingSettingsEntry = null;
    if (method && !byId("page-settings").hidden) event.source[method]();
  }
  if (event.data?.type === "sugar-open-stop-settings") openStopSettings();
  if (event.data?.type === "sugar-settings-changed") {
    if (byId("page-settings").hidden) void refreshPlan();
    if (connection) announce("运行参数已保存，下次开始运行时生效。");
  }
});

const updateStatistics = bindStatistics({ invoke, errorText, refreshSnapshot, announce, art });
function openStopSettings() {
  changePage("resources");
  byId("stop-basis").focus();
}
const dashboard = bindPlan({ invoke, openStopSettings, errorText, art });
function refreshPlan() {
  return dashboard.refresh(() => renderStatus(snapshot));
}
byId("review-link").addEventListener("click", () => changePage("statistics"));
const { openRecords: openDiagnosticRecord, scheduleRefresh: refreshDiagnosticRecords } = bindDiagnosticRecords({
  invoke, errorText, prepareLogClear, announce, refreshStatistics: () => renderStatistics(true),
});
const battle = bindBattle({ changePage, pill });
bindPreview(invoke);
bindMini(() => renderStatus(snapshot), error => announce(errorText(error), true));
const savedConnectionSource = localStorage.getItem(connectionPreference);
if (["mumu", "ldPlayer", "adb"].includes(savedConnectionSource)) {
  byId("connection-source").value = savedConnectionSource;
  renderInstances();
}
renderStatus(null);
if (tauri) {
  void tauri.event?.listen("sugar://closing", flushOnClose)
    ?.catch((error) => announce(errorText(error), true));
  changePage("console");
  void refreshPlan();
  void showLastReview(invoke);
  void loadPreferences();
  void refreshDevices();
  void refreshSnapshot();
  void tauri.event?.listen("sugar://runtime-event", ({ payload }) => appendLog(payload))
    ?.catch((error) => announce(errorText(error), true));
  window.setInterval(() => {
    if (!connection) return;
    void refreshSnapshot();
  }, 300);
}
