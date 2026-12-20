const byId = (id) => document.getElementById(id);
const phaseNames = { waiting: "等待中", playing: "战斗中", finished: "已结束", manual: "待接管", observing: "观察中" };
const count = (value) => value ?? "—";
const autoLabel = (auto) => auto == null ? "未读" : auto ? "已开" : "已关";

function write(id, value) {
  const element = byId(id);
  if (element.textContent !== String(value)) element.textContent = value;
}

export function clock(ms) {
  if (!Number.isFinite(ms)) return "—";
  const seconds = Math.floor(ms / 1000);
  const pad = (value) => String(value).padStart(2, "0");
  return (seconds >= 3600 ? Math.floor(seconds / 3600) + ":" : "") +
    pad(Math.floor(seconds / 60) % 60) + ":" + pad(seconds % 60);
}

// Catalog attribution describes a unique card definition. A portrait pin is
// independent evidence and cannot identify the character holding this copy.
export function cardIdentity(card, width = 1280, height = 720) {
  const text = value => typeof value === "string" ? value.trim() : "";
  const name = text(card.name);
  const owner = name && text(card.catalogOwner);
  const point = card.ownerMarker;
  const marked = Array.isArray(point) && point.length === 2 && point.every(Number.isInteger)
    && point[0] >= 0 && point[0] < width && point[1] >= 0 && point[1] < height;
  const portrait = marked && text(card.portraitOwner);
  const catalogLabel = owner && "牌表归属 · " + owner;
  const portraitLabel = portrait && "头像 · " + portrait;
  const labels = [portraitLabel, portrait !== owner && catalogLabel].filter(Boolean);
  if (!labels.length && marked) labels.push("有角色标记");
  const note = portrait && owner && portrait !== owner ? "头像和牌表的来源不同，请分别核对"
    : owner ? "牌表来源不代表当前持牌人" : marked && !portrait ? "没看清头像" : "";
  const evidence = [portraitLabel || marked && "有角色标记", catalogLabel, note].filter(Boolean).join(" · ");
  return { name, labels, evidence, marker: marked ? point : null, identified: Boolean(portrait || owner) };
}

export function appendAttribution(tile, identity) {
  for (const text of identity.labels) {
    const label = document.createElement("span");
    label.className = "card-attribution";
    label.textContent = text;
    tile.append(label);
  }
}

function handView(cards) {
  byId("battle-hand-view").hidden = !cards.length;
  const rail = byId("battle-hand");
  const signature = JSON.stringify(cards);
  if (rail.dataset.content === signature) return;
  rail.dataset.content = signature;
  const selected = cards.find((card) => card.selected);
  write("battle-hand-remark", selected ? `选中第 ${selected.slot} 张` : "");
  rail.replaceChildren(...cards.map(card => {
    const { slot, cost, kind, selected, tactic } = card;
    const identity = cardIdentity(card);
    const tile = document.createElement("li");
    if (selected) tile.className = "battle-selected";
    const index = document.createElement("span");
    const price = document.createElement("span");
    const type = document.createElement("strong");
    index.textContent = "#" + slot;
    price.textContent = cost == null ? "? 费" : cost + " 费";
    type.textContent = identity.name || kind || "未识别";
    if (identity.name) type.className = "card-name";
    tile.title = [index.textContent, identity.name, kind, price.textContent, tactic,
      identity.evidence].filter(Boolean).join(" · ");
    tile.setAttribute("aria-label", tile.title);
    tile.append(index, price, type);
    // Keep uncertain markers and the full evidence in the tooltip and replay.
    if (identity.identified) appendAttribution(tile, identity);
    if (tactic) {
      const note = document.createElement("small");
      note.textContent = tactic;
      tile.append(note);
    }
    return tile;
  }));
  const chosen = rail.querySelector(".battle-selected");
  rail.scrollTop = chosen ? chosen.offsetTop - (rail.clientHeight - chosen.clientHeight) / 2 : 0;
}

function counters(report, { mode, strategy, roundLimit }) {
  const rows = [
    ["运行时长", clock(report?.elapsedMs)],
    ["战斗场次", count(report?.battles), "含当前战斗"],
  ];
  write("battle-completion", mode === "sortie" ? `出击结算 ${count(report?.sorties)} / ${roundLimit} 次` : "");
  if (mode === "sortie") rows.push(["出击胜利", count(report?.wins), "出击获胜的次数"]);
  if (strategy === "yuki") {
    rows.push(["友纪出牌", count(report?.cardsPlayed), "只统计确实打出的手牌"],
      ["结束回合", count(report?.turns), "只统计友纪结束的回合"]);
  }
  if (report?.rejectedInputs) rows.push(["拦下的操作", count(report?.rejectedInputs)]);
  const target = byId("battle-counters");
  const layout = rows.map(([label]) => label).join("|");
  if (target.dataset.layout !== layout) {
    target.dataset.layout = layout;
    target.replaceChildren(...rows.map(([label, , title]) => {
      const cell = document.createElement("div");
      const name = document.createElement("dt");
      name.textContent = label;
      if (title) cell.title = title;
      cell.append(name, document.createElement("dd"));
      return cell;
    }));
  }
  rows.forEach(([, value], index) => {
    const field = target.children[index].lastElementChild;
    if (field.textContent !== String(value)) field.textContent = value;
  });
}

// Preview and live results use the same left-to-right enemy positions.
// A missing count can mean infinity or unreadable, never zero.
export function tacticalReadings(report, readySlots = report?.egoReady) {
  const lines = [];
  const hp = report?.teamVitals?.hpPercent == null && report?.hp != null ? "我方生命约 " + report.hp + "%" : "";
  if (report?.enemyCounts?.length) {
    const values = report.enemyCounts.map(count).join(" / ");
    lines.push("敌方行动倒数 " + values);
  }
  if (report?.ep != null) {
    const ready = readySlots?.length ? " · EGO " + readySlots.join("、") + " 亮起" : "";
    lines.push(["EP " + report.ep + ready, hp].filter(Boolean).join(" · "));
  } else if (hp) lines.push(hp);
  return lines;
}

// Keep enemy slots tied to the same left-to-right order as the countdown.
// Selecting a health bar only inspects that position. It never changes aim.
export function renderVitals(root, report) {
  const rows = [report?.teamVitals, ...(report?.enemyVitals ?? [])];
  const visible = rows.some(vital => vital && Object.values(vital).some(Number.isFinite));
  const signature = visible ? JSON.stringify(rows) : "";
  if (root.dataset.rows === signature) return;
  root.dataset.rows = signature;
  root.hidden = !visible;
  if (!visible) {
    root.replaceChildren();
    return;
  }
  let strip = root.firstElementChild;
  if (strip?.childElementCount !== rows.length) {
    strip = document.createElement("div");
    const detail = document.createElement("p");
    const select = button => {
      for (const item of strip.children) item.setAttribute("aria-pressed", String(item === button));
      detail.textContent = button.dataset.detail;
      detail.title = button.title;
    };
    rows.forEach((_, index) => {
      const button = document.createElement("button");
      button.type = "button";
      const name = document.createElement("span");
      name.textContent = index ? "敌" + index : "我方";
      const bar = document.createElement("meter");
      bar.max = 100;
      bar.setAttribute("aria-hidden", "true");
      button.append(name, document.createElement("strong"), bar);
      button.addEventListener("click", () => select(button));
      strip.append(button);
    });
    root.replaceChildren(strip, detail);
    strip.firstElementChild.setAttribute("aria-pressed","true");
  }
  const percent = number => number == null ? "—" : number + "%";
  rows.forEach((vital, index) => {
    const button = strip.children[index];
    const [name, value, bar] = button.children;
    const {hp, maxHp, hpPercent, shield, tenacityPercent, statusIcons} = vital ?? {};
    const detail = [
      "生命 " + count(hp) + (index ? "" : " / " + count(maxHp)),
      "护盾 " + count(shield),
      index ? "韧性 " + percent(tenacityPercent) : "",
      "状态图标 " + count(statusIcons),
    ].filter(Boolean).join(" · ");
    value.textContent = percent(hpPercent);
    bar.hidden = hpPercent == null;
    if (!bar.hidden) bar.value = hpPercent;
    button.dataset.detail = detail;
    button.title = name.textContent + "　" + detail + "。图标只计可见的状态图标。敌人按已定位的位置从左到右排列。";
    button.setAttribute("aria-label", name.textContent + " " + value.textContent + " " + detail);
    if (button.getAttribute("aria-pressed") === "true") {
      root.lastElementChild.textContent = detail;
      root.lastElementChild.title = button.title;
    }
  });
}

function battleReadout(report, config, snapshot, pill) {
  const phase = report?.phase;
  const paused = snapshot.state === "paused" && phase !== "finished";
  const label = paused ? "已暂停" : phaseNames[phase] || "等待中";
  pill(byId("battle-phase"), label, paused || phase === "manual" ? "warn" : phase === "playing" ? "good" : "neutral");
  write("battle-live-title", config.mode === "sortie" ? "独立出击" : config.mode === "assist" ? "智能辅助" : "刷档");
  write("battle-decision", report?.decision || snapshot.decision?.text || "等待战斗画面");
  write("battle-reason", report?.reason || "");
  const inBattle = report && (report.ap != null || report.handCount != null || report.auto != null || report.manualLock);
  const auto = report?.manualLock ? "仅可手动" : "自律" + autoLabel(report?.auto);
  write("battle-readings", inBattle
    ? `行动点 ${count(report.ap)}　手牌 ${count(report.handCount)}　${auto}` : "");
  const tactical = tacticalReadings(report).join("　");
  write("battle-tactical", tactical);
  byId("battle-tactical").hidden = !tactical;
  renderVitals(byId("battle-vitals"), report);
  handView(report?.hand ?? []);
  counters(report, config);
}

export function bindBattle({ changePage, pill }) {
  const fields = byId("battle-config");
  const storageKey = "sugar.battle";
  try {
    const saved = JSON.parse(localStorage.getItem(storageKey));
    if (saved && (saved.mode !== "farm" || saved.strategy !== "auto")) {
      localStorage.setItem(storageKey, JSON.stringify({ ...saved, mode: "farm", strategy: "auto" }));
    }
  } catch { /* use defaults */ }

  function config() {
    return {
      mode: "farm", strategy: "auto", priority: "balanced", target: "center",
      autoEndTurn: false, speedUp: false, acceptEntryCost: false, difficulty: null, roundLimit: 1,
    };
  }

  const render = ({ snapshot, connected, enabled, busy }) => {
    const running = ["running", "paused"].includes(snapshot?.state);
    const report = running ? snapshot.battle : null;
    const task = report?.config ?? config();
    fields.disabled = busy || running;
    byId("battle-preview-open").disabled = busy || running;
    const visible = !byId("page-battle").hidden;
    write("run-start", "开始运行");
    const manual = visible && task.strategy === "yuki";
    write("run-pause", manual ? "手动接管" : "暂停");
    byId("run-pause").title = manual ? "暂停友纪操作" : "暂停";
    if (report?.phase === "finished") byId("run-resume").hidden = true;
    byId("battle-connect").hidden = connected;
    const state = !connected ? "未连接" : !enabled ? "只读连接"
      : snapshot?.state === "paused" ? snapshot.pause || "已暂停"
      : running ? "运行中" : "已连接";
    write("battle-state", state);
    fields.hidden = running;
    byId("battle-live").hidden = !running;
    if (running && visible) battleReadout(report, task, snapshot, pill);
  };
  byId("battle-connect").addEventListener("click", () => changePage("console"));
  return { render, config };
}
