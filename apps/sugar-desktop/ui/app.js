import { bindDiagnosticRecords } from "./diagnostic-records.js";

const byId = (id) => document.getElementById(id);
const tauri = window.__TAURI__;
const productName = document.title;
const invoke = (command, args) => {
  if (!tauri?.core?.invoke) return Promise.reject(new Error(`请在「${productName}」桌面程序中使用此页面。`));
  return tauri.core.invoke(command, args);
};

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
  EventFallbackConfirm: "确认当前事件选项", EventBadge: "选择事件奖励",
  BattleStart: "开始战斗", BattleCardChoice: "选择战斗卡牌", EnemyInfoClose: "关闭怪物简介",
  StoryContinue: "继续剧情", OpenSafetyShop: "进入安全区商店", ShopOpen: "查看货架商品",
  LeaveShop: "离开商店", SafetySkip: "离开安全区", SafetyMeditation: "冥想",
  CloseNotice: "关闭提示", CloseAnnouncement: "关闭公告", CloseCardDetail: "关闭卡牌详情",
  DismissModal: "处理确认弹窗", PopupPreference: "设置不再显示",
  SelectCard: "选择卡牌", PresetListSelect: "选择预设卡牌",
  SkipReward: "跳过奖励", RefineFreeEquipment: "提炼装备", FreeRewardConfirm: "领取免费奖励",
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
  cancelled: "人工取消", recovery: "恢复", watchdog: "恢复", release: "释放触点", status: "状态",
  receipt: "回执", control: "控制", connection: "连接", diagnostic: "诊断",
};
const eventTones = {
  action: "info", decision: "info", delivery: "info", release: "info",
  paused: "warn", pause: "warn", cancelled: "warn", watchdog: "warn", recovery: "good",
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
let refreshingDevices = false;
let pendingPreview = false;
let pendingSnapshot = false;
let lastError = null;
let latestAction = null;
let followLog = true;
const pages = ["console", "settings", "resources"];
let runControlsLoaded = false;

function errorText(error) {
  if (typeof error === "string") return error;
  return error?.message || JSON.stringify(error) || "未知错误";
}

function announce(message, error = false) {
  const notice = byId("notice");
  notice.textContent = message;
  notice.classList.toggle("is-error", error);
  notice.hidden = !message;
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
  if (page !== "settings" && !byId("page-settings").hidden) {
    void byId("settings-frame").contentWindow?.flushSugarSettings?.();
  }
  for (const name of pages) byId(`page-${name}`).hidden = name !== page;
  for (const nav of document.querySelectorAll(".navigation [data-page]")) {
    if (nav.dataset.page === page) nav.setAttribute("aria-current", "page");
    else nav.removeAttribute("aria-current");
  }
  if (page === "settings" && !byId("settings-frame").hasAttribute("src")) {
    byId("settings-frame").src = "settings.html";
  } else if (page === "console" && followLog) {
    const scroll = byId("log-scroll");
    scroll.scrollTop = scroll.scrollHeight;
  } else if (page === "resources" && tauri) {
    if (!preferences) void loadPreferences();
    if (!runControlsLoaded) void loadRunControls();
  }
}

function inputConnected() {
  return connection?.mode === "inputEnabled" && !acceptanceReadOnly;
}

function sourceSelection() {
  const source = byId("connection-source").value;
  if (source === "mumu") {
    const option = byId("mumu-instance").selectedOptions[0];
    if (!option?.value || option.disabled) return null;
    return { source, instanceId: Number(option.value), label: option.dataset.label || option.textContent };
  }
  const adbSerial = byId("adb-serial").value.trim();
  if (!adbSerial) return null;
  return { source, adbSerial, label: adbSerial };
}

function controls() {
  byId("mumu-picker").hidden = byId("connection-source").value !== "mumu";
  byId("adb-picker").hidden = !byId("mumu-picker").hidden;
  const disabled = busy || connection !== null;
  byId("connection-source").disabled = disabled;
  byId("mumu-instance").disabled = disabled || refreshingDevices;
  byId("adb-serial").disabled = disabled;
  const gameControls = inputConnected();
  const state = snapshot?.state || "idle";
  const receipt = snapshot?.receipt || null;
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
  connect.disabled = busy || (!connection && (!sourceSelection() || !preferences));
  connect.textContent = connection ? "断开" : "连接";
  connect.classList.toggle("primary", !connection);
  connect.classList.toggle("quiet", !!connection);
  byId("refresh-devices").disabled = busy || refreshingDevices || connection !== null;
  byId("refresh-devices").title = refreshingDevices ? "正在查找…" : "刷新实例";
  for (const [name, show] of Object.entries({
    start: state === "idle", pause: state === "running", resume: state === "paused" && !receipt,
    stop: state === "running" || state === "paused",
  })) {
    const button = byId(`run-${name}`);
    button.hidden = !(gameControls && show);
    button.disabled = button.hidden || busy;
  }
  byId("refresh-preview").hidden = !connection;
  byId("refresh-preview").disabled = !connection || !hasFrame || busy || pendingPreview;
  byId("save-diagnostics").hidden = !connection;
  byId("save-diagnostics").disabled = !connection || !hasFrame || busy;
  byId("confirm-receipt").disabled = !(receipt && gameControls && !busy);
  byId("cancel-receipt").disabled = !(receipt && gameControls && !busy);
  byId("route-navigation").disabled = busy;
  byId("save-resources").disabled = busy || !preferences;
  byId("reload-resources").disabled = busy;
}

function renderGoals(goals) {
  const container = byId("goals");
  if (!goals?.length) {
    const empty = document.createElement("li");
    empty.className = "plain";
    empty.textContent = "暂无目标进度";
    container.replaceChildren(empty);
    return;
  }
  const rows = goals.map((item) => {
    const row = document.createElement("li");
    const label = document.createElement("span");
    label.textContent = item.unavailable ? item.label + "（当前不可获取）" : item.label;
    const summary = document.createElement("span");
    summary.className = "goal-values";
    const acquired = document.createElement("span");
    const count = document.createElement("b");
    count.textContent = item.acquired ?? "—";
    acquired.append("已获取 ", count);
    const remaining = document.createElement("span");
    remaining.classList.toggle("goal-done", item.remaining === 0);
    remaining.textContent = `剩余 ${item.remaining ?? "—"}`;
    if (item.remaining === 0) remaining.title = "已达成";
    summary.append(acquired, remaining);
    row.append(label, summary);
    return row;
  });
  const scrollTop = container.scrollTop;
  container.replaceChildren(...rows);
  container.scrollTop = scrollTop;
}

function eventChoiceText(choice) {
  if (!choice) return "";
  const verb = choice.fallback
    ? (choice.confirming ? "兜底确认" : "兜底选择")
    : (choice.confirming ? "确认" : "选择");
  return `${verb}第 ${choice.ordinal} 项${choice.label ? `「${choice.label}」` : ""}`;
}

function renderEventReview(review) {
  const details = byId("decision-review");
  details.hidden = !review;
  if (!review) {
    delete details.dataset.issue;
    return;
  }
  const issue = review.issue || "";
  if (details.dataset.issue !== issue) {
    details.open = !!issue;
    details.dataset.issue = issue;
  }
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
  const read = (value) => value || "未核实";
  const flags = (value) => value == null ? "未核实" : value ? "可用" : "不可用";
  const indexed = (rows, name) =>
    rows.map((row, index) => [`第 ${index + 1} 项`, read(name(row))]);
  const affixes = (data) => {
    if (!data) return "词条未核实";
    const tags = data.tags.map((tag) => `${tag.label || tag.family} ${tag.tier}`);
    if (data.unreadRows) tags.push(`${data.unreadRows} 行未读`);
    if (!data.bottomClear) tags.push("下方未核实");
    return tags.join(" · ") || "未见词条";
  };
  switch (scene.kind) {
    case "shop": {
      const typeNames = { Card: "卡牌", Gear: "装备", Other: "其他商品" };
      const rows = [];
      if (scene.credits != null) rows.push(["信用点", String(scene.credits)]);
      for (const shelf of scene.shelves) {
        const label = shelf.name || (shelf.category ? `${typeNames[shelf.category] || "商品"}名未核实` : "未核实");
        const suffix = { Unaffordable: " · 信用点不足", Unavailable: " · 不可用" }[shelf.margin] || "";
        rows.push([`货架 ${shelf.position}`, label + suffix]);
      }
      if (scene.openingPosition) rows.push(["当前判断", `查看货架 ${scene.openingPosition}`]);
      return rows;
    }
    case "openingDestiny":
      return scene.slotsLeftToRight.map((slot, i) =>
        [["左侧命运", "中间命运", "右侧命运"][i], slot.name || (slot.state === "empty" ? "空槽" : "名称未核实")]);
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
      return indexed(scene.items, (item) => item.name && item.engraving ? `${item.name} · ${item.engraving}` : item.name);
    case "cardRecipient":
      return [["分配奖励", read(scene.name)], ["选中角色", scene.selected ? `第 ${scene.selected} 位` : "未核实"]];
    case "memory":
      if (scene.workshopTitle) return [["当前记忆", scene.workshopTitle]];
      return indexed(scene.candidates, (item) => item.title
        ? [item.title, item.effect, item.refreshRemaining == null ? null : `剩 ${item.refreshRemaining} 次刷新`].filter(Boolean).join(" · ")
        : null);
    case "mask":
      return [["面具或刻印", read(scene.name)], ["目标", read(scene.targetNames?.join("、"))],
        ["剩余刷新", scene.refreshRemaining == null ? flags(scene.refreshAvailable) : `${scene.refreshRemaining} 次`]];
    case "codex":
      return indexed(scene.candidates, (item) => {
        const storage = { Ordinary: "可存档", GodNoStorage: "无法存档", Unread: "存档条件未核实" }[item.storage];
        return [item.selected ? "已选中" : null, storage, affixes(item.affixes)].filter(Boolean).join(" · ");
      });
    case "seasonAffixes":
      return [["赛季词条", affixes(scene.affixes)]];
    case "dialog":
      if (scene.crystalGuard) return [["水晶保护", scene.crystalGuard === "cancelOnly" ? "仅执行取消" : "未核实安全取消键"]];
      if (scene.verifiedNonCrystal) return [["弹窗正文", "已核实为普通确认"]];
      if (scene.shopPaidRefreshText) return [["弹窗正文", "信用点刷新"]];
      if (scene.memorySkipText) return [["弹窗正文", "跳过并消耗本次加工机会"]];
      return scene.safeCancelPoint ? [["弹窗依据", "已读到取消键，确认条件待核实"]] : [];
    case "settlement": {
      const state = { Offer: "可领取", Claimed: "已领取", Absent: "无额外奖励", Unread: "未核实" };
      return [["验证卡", scene.extraRewardCards == null ? "未核实" : `${scene.extraRewardCards} 张`],
        ["额外奖励", state[scene.extraRewardState] || "未核实"]];
    }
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
  caption.textContent = chart.partial ? "部分分支未核实" : chart.complete ? "已连通首领" : "已核实 " + chart.columns + " 列";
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
  const text = !connection ? thinking
    : connection.mode === "readOnly" ? "只读预览"
    : state === "paused" ? snapshot.pause || "已暂停"
    : state === "running" && !decision?.waiting ? decision?.text || actionNames[decision?.action] || thinking
    : state === "stopped" ? "已停止" : thinking;
  byId("decision-value").textContent = text;
  const active = connection && (state === "running" || state === "paused");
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
}

function renderStatus(value) {
  snapshot = value || null;
  const state = snapshot?.state || "idle";
  const previewing = connection?.mode === "readOnly" && snapshot?.previewSequence != null;
  const stateName = previewing ? "只读中" : runStates[state] || state;
  const style = state === "paused" ? "warn" : state === "running" || state === "preview" || previewing ? "good" : "neutral";
  pill(byId("run-state"), stateName, style);
  byId("page-name").textContent = snapshot?.pageName || "等待识别";
  if (!connection) latestAction = null;
  renderDecision();
  byId("frame-time").textContent = Number.isFinite(snapshot?.frameMs) ? snapshot.frameMs.toFixed(2) + " ms" : "—";
  byId("checkpoint").textContent = snapshot?.checkpoint > 0 ? snapshot.checkpoint + " 层" : "—";
  byId("remove-quota").textContent = snapshot?.quotas?.remove ?? "—";
  byId("copy-quota").textContent = snapshot?.quotas?.copy ?? "—";
  const pause = byId("pause-reason");
  pause.hidden = !snapshot?.pause;
  pause.textContent = snapshot?.pause || "";
  renderGoals(snapshot?.goals);
  const receipt = snapshot?.receipt;
  byId("runtime-alerts").hidden = !(snapshot?.pause || receipt);
  byId("receipt-warning").hidden = !receipt;
  const detail = byId("receipt-detail");
  detail.textContent = receipt ? `${receipt.actionName || actionNames[receipt.action] || "待核交易"} #${receipt.id}。请先在模拟器核实当前画面，再选择下方操作。` : "";
  if (snapshot?.error && snapshot.error !== lastError) {
    announce(snapshot.error, true);
  }
  lastError = snapshot?.error || null;
  controls();
}

async function refreshDevices() {
  if (refreshingDevices || connection) return;
  refreshingDevices = true;
  controls();
  const select = byId("mumu-instance");
  const selected = select.value;
  try {
    const response = await invoke("runtime_list_instances");
    const instances = Array.isArray(response) ? response : response?.instances || [];
    const prompt = new Option(instances.length ? "请选择运行中的实例" : "未发现 MuMu 实例", "");
    select.replaceChildren(prompt);
    for (const item of instances) {
      const port = item.adbPort ?? item.adb_port;
      const option = new Option(`#${item.id} ${item.name} · ${item.running ? "运行中" : "已停止"} · ${port ? "ADB " + port : "ADB 未知"}`, item.id);
      option.dataset.label = `#${item.id} ${item.name}`;
      option.disabled = !item.running;
      select.add(option);
    }
    if (instances.some((item) => String(item.id) === selected && item.running)) select.value = selected;
    else if (instances.filter((item) => item.running).length === 1) {
      select.value = String(instances.find((item) => item.running).id);
    }
  } catch (error) {
    select.replaceChildren(new Option("无法获取 MuMu 实例，仍可使用 ADB", ""));
    announce(errorText(error), true);
  } finally {
    refreshingDevices = false;
    controls();
  }
}

function confirmChoice(title, message, accept) {
  const dialog = byId("confirm-dialog");
  byId("confirm-title").textContent = title;
  byId("confirm-text").textContent = message;
  byId("confirm-accept").textContent = accept;
  return new Promise((resolve) => {
    dialog.returnValue = "";
    dialog.addEventListener("close", () => resolve(dialog.returnValue === "accept"), { once: true });
    dialog.showModal();
  });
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
    return;
  }
  const source = sourceSelection();
  if (!source) return;
  const flushSettings = byId("settings-frame").contentWindow?.flushSugarSettings;
  if (flushSettings && !await flushSettings()) {
    throw new Error("运行参数尚未保存，请在运行参数页修正输入或重试保存后再连接。");
  }
  const mode = acceptanceReadOnly ? "readOnly" : "inputEnabled";
  const { label, ...request } = source;
  const next = await invoke("runtime_connect", {
    request: { ...request, mode, routeNavigation, approved: mode === "inputEnabled" },
  });
  connection = { label, mode };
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
  const receipt = snapshot?.receipt;
  let transactionId;
  if (action === "start") {
    const flushSettings = byId("settings-frame").contentWindow?.flushSugarSettings;
    if (flushSettings && !await flushSettings()) {
      throw new Error("运行参数尚未保存，请在运行参数页修正输入或重试保存后再开始。");
    }
    latestAction = null;
    renderDecision();
  } else if (action === "confirmResume" || action === "verifiedCancel") {
    if (!receipt) return;
    transactionId = String(receipt.id);
    if (action === "verifiedCancel" && !await confirmChoice("清除已取消的交易",
      `请确认已在模拟器人工取消 #${transactionId}。确认后将清除该笔待核记录。`, "清除该笔交易")) return;
  }
  const value = await invoke("runtime_control", { request: { action, transactionId } });
  if (value?.state) renderStatus(value);
  else await refreshSnapshot();
  if (action === "verifiedCancel") announce(`已清除交易 #${transactionId}`);
}

function appendLog(event) {
  if (event.kind === "diagnostic") refreshDiagnosticRecords();
  const container = byId("log-entries");
  byId("log-empty")?.remove();
  const scroll = byId("log-scroll");
  const actionName = event.data?.actionName || actionNames[event.data?.action] || "页面操作";
  if (connection && event.kind === "action" && event.data?.attemptId != null) {
    latestAction = { id: event.data.attemptId, action: event.data.action, name: actionName, event: event.data.event, delivery: null };
    renderDecision();
  } else if (event.kind === "delivery" && latestAction && latestAction.id === event.data?.attemptId) {
    latestAction.delivery = deliveryNames[event.data.report] || event.detail;
    renderDecision();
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
  tag.className = "log-tag " + (eventTones[event.kind] || "neutral");
  tag.textContent = eventNames[event.kind] || "状态";
  kind.append(tag);
  const context = event.data?.event;
  const label = event.kind === "action"
    ? (context?.choice
      ? `${context.name || context.status} · ${eventChoiceText(context.choice)}`
      : [actionName, event.data?.route?.next].filter(Boolean).join(" · "))
    : event.kind === "delivery" ? deliveryNames[event.data?.report] : null;
  detail.textContent = label || (typeof event.detail === "string" ? event.detail : JSON.stringify(event.detail ?? ""));
  row.append(timestamp, kind, detail);
  container.append(row);
  while (container.childElementCount > 240) container.firstElementChild.remove();
  if (followLog && scroll.clientHeight) scroll.scrollTop = scroll.scrollHeight;
  if (["paused", "status", "cancelled", "recovery", "watchdog"].includes(event.kind)) void refreshSnapshot();
}

function setTextControl(id, value) {
  byId(id).value = value ?? "";
}

function renderPreferences(state) {
  preferences = state.preferences;
  acceptanceReadOnly = !!state.acceptance_read_only;
  setTextControl("asset-path", preferences.assets_path);
  setTextControl("adb-path", preferences.adb_path);
  setTextControl("diagnostics-directory", preferences.diagnostics_directory);
  byId("diagnostics-directory").title = state.effective_diagnostics || "";
  setTextControl("ocr-directory", preferences.ocr_directory);
  setTextControl("complete-rounds", preferences.complete_rounds ?? 0);
  for (const key of fileKeys) setTextControl("ocr-" + key, preferences.ocr_hashes?.[key]);
  const watchdog = preferences.watchdog === "pause" ? "pause" : "adb_restart";
  document.querySelector(`input[name="watchdog"][value="${watchdog}"]`).checked = true;
  const activeAssets = state.effective_assets && !state.asset_error;
  pill(byId("asset-status"), activeAssets ? "资源包可用" : state.asset_error ? "校验未通过" : "尚未定位", activeAssets ? "good" : "warn");
  byId("asset-resolved").textContent = state.asset_error || state.effective_assets || "保存后校验资源包并用于下一次连接。";
  byId("asset-resolved").title = byId("asset-resolved").textContent;
  const ocr = state.ocr;
  const ocrLabel = ocr?.state === "ready" ? "本地 OCR 已就绪"
    : ocr?.state === "restartRequired" ? "OCR 待重启" : "纯视觉模式";
  pill(byId("ocr-status"), ocrLabel,
    ocr?.state === "ready" ? "good" : ["invalid", "restartRequired"].includes(ocr?.state) ? "warn" : "neutral");
  byId("ocr-note").textContent = ocr?.detail || "哈希值来自你信任的模型分发清单。";
  for (const key of fileKeys) {
    const file = ocr?.files?.find((item) => item.key === key);
    const label = byId(`ocr-${key}-status`);
    label.textContent = ocrFileLabel(file);
    label.dataset.check = file?.status || "unconfigured";
    label.title = [file?.path, file?.sha256].filter(Boolean).join("\n");
  }
  if (state.data_directory) {
    byId("log-location").title = state.data_directory + "/logs/";
  }
  controls();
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
}

async function loadRunControls() {
  try {
    const { controls, delayOptions } = await invoke("settings_action", {
      action: "read_run_controls", payload: null,
    });
    byId("run-cadence").value = String(controls.cadence);
    const delay = byId("run-delay");
    delay.replaceChildren(...delayOptions.map((label, index) => new Option(label, String(index))));
    delay.value = String(controls.delay);
    byId("run-debug").checked = controls.debug;
    byId("run-debug-recovery").checked = controls.debugRecovery;
    updateDebugRecovery();
    byId("advanced-run-fields").disabled = false;
    runControlsLoaded = true;
  } catch (error) {
    if (byId("advanced-run-settings").open) announce(errorText(error), true);
  }
}

async function savePreferences() {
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
  const watchdog = document.querySelector('input[name="watchdog"]:checked')?.value || "adb_restart";
  const rounds = byId("complete-rounds");
  if (!rounds.validity.valid) throw new Error("轮数须为 0 至 65535 的整数。");
  const newValues = {
    assets_path: read("asset-path") || null,
    adb_path: read("adb-path") || "adb",
    diagnostics_directory: read("diagnostics-directory") || null,
    ocr_directory: directory || null,
    ocr_hashes: hashes,
    watchdog,
    complete_rounds: Number(rounds.value || 0),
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
  announce(connection
    ? "已保存。高级运行参数下次开始生效，资源和连接设置重新连接后生效。"
    : "已保存并检查本地配置。");
}

document.querySelectorAll(".navigation [data-page]").forEach((button) =>
  button.addEventListener("click", () => changePage(button.dataset.page)));
for (const id of ["connection-source", "mumu-instance"]) byId(id).addEventListener("change", controls);
byId("adb-serial").addEventListener("input", controls);
byId("refresh-devices").addEventListener("click", () => void refreshDevices());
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
  if (scroll.clientHeight) followLog = scroll.scrollTop + scroll.clientHeight >= scroll.scrollHeight - 15;
});
byId("refresh-preview").addEventListener("click", () => void refreshPreview());
byId("save-diagnostics").addEventListener("click", () => void protectedAction(async () => {
  const paths = await invoke("runtime_save_diagnostics");
  const freshness = paths.stale
    ? (paths.frame_age_ms == null ? "帧龄未知" : `帧龄 ${paths.frame_age_ms} ms`)
    : "已保存点击后的新帧";
  const detail = paths.stale ? `未取到新画面，已保存最后一帧（${freshness}）。` : `${freshness}。`;
  announce(`${detail}原图 ${paths.image}，诊断 ${paths.diagnosis}`, paths.stale);
}));
const actions = {
  "run-start": "start", "run-pause": "pause", "run-resume": "resume", "run-stop": "stop",
  "confirm-receipt": "confirmResume", "cancel-receipt": "verifiedCancel",
};
for (const [id, command] of Object.entries(actions)) {
  byId(id).addEventListener("click", () => void protectedAction(() => control(command)));
}
byId("run-debug").addEventListener("change", updateDebugRecovery);
byId("advanced-run-settings").addEventListener("toggle", () => {
  if (byId("advanced-run-settings").open && !runControlsLoaded) void loadRunControls();
});
byId("reload-resources").addEventListener("click", () => void protectedAction(async () => {
  await loadPreferences(true);
  await loadRunControls();
}));
byId("save-resources").addEventListener("click", () => void protectedAction(savePreferences));
window.addEventListener("message", (event) => {
  if (event.origin !== location.origin || event.source !== byId("settings-frame").contentWindow) return;
  if (event.data?.type === "sugar-profile-loaded") {
    runControlsLoaded = false;
    byId("advanced-run-fields").disabled = true;
    announce(connection ? "存档已载入，下次开始运行时生效。" : "存档已载入。");
  } else if (event.data?.type === "sugar-settings-changed") {
    if (connection) announce("运行参数已保存，下次开始运行时生效。");
  }
});

const refreshDiagnosticRecords = bindDiagnosticRecords(invoke, errorText);
renderStatus(null);
if (tauri) {
  changePage("console");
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
