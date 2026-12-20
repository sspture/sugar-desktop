import { goalProgress } from "./plan.js";

const byId = (id) => document.getElementById(id);
const pageSize = 10;
const percent = new Intl.NumberFormat("zh-CN", { style: "percent", maximumFractionDigits: 1 });
const startedAt = new Intl.DateTimeFormat("zh-CN", { dateStyle: "short", timeStyle: "short" });
const results = {
  completed: "通关",
  goalReached: "达标结束",
  failed: "失败",
  restarted: "重开",
  abandoned: "提前退出",
  stopped: "已停止",
  unverified: "未核实",
};
const storageLabels = { qualified: "达标留档", kept: "已保留", discarded: "未留档" };
const outcomes = { qualified: "达标留档", kept: "其他通关", abandoned: "提前退出", restarted: "重开", failed: "失败", other: "其他" };
function outcome(row) {
  if (row.result === "completed") {
    if (row.storage === "qualified" && row.missingGroups === 0) return "qualified";
    if (!row.storage && row.keptUnverified) return "pending";
    return row.storage === "kept" ? "kept" : "other";
  }
  return Object.hasOwn(outcomes, row.result) ? row.result : "other";
}

function storageLabel(round) {
  if (round.result !== "completed") return "";
  if (round.storage == null && round.keptUnverified) return "已留档，目标待核实";
  if (round.storage === "qualified") {
    const required = round.groups?.filter((group) => group.required === true);
    const met = round.missingGroups === 0 || (!Object.hasOwn(round, "missingGroups")
      && required?.length && required.every((group) => group.remaining === 0 && group.requiredRemaining === 0));
    return met ? storageLabels.qualified : storageLabels.kept;
  }
  return storageLabels[round.storage] || (round.streak ? "本轮无需留档" : "留档未核实");
}

function description(row, gearName) {
  const missing = row.missingGroups === 1 && row.missingLabel ? `只差${gearName(null, row.missingLabel)}` : "";
  return [`第 ${row.number} 轮`, row.map || row.mode, duration(row.elapsedMs),
    row.result === "completed" ? `通关 · ${storageLabel(row)}` : results[row.result],
    missing].filter(Boolean).join(" · ");
}

let reviewCleared = false;
export async function showLastReview(invoke) {
  // Once per app launch, only until the first session event arrives.
  let history;
  try {
    history = await invoke("runtime_round_statistics", { offset: 0 });
  } catch {
    return; // The statistics tab will show the read error on demand.
  }
  const recent = history?.insights?.recent;
  if (reviewCleared || !recent?.length || !byId("log-empty") || history.archiveError) return;
  const { requirementsMet, assessedRounds } = history.insights;
  const abandoned = recent.filter((r) => r.result === "abandoned").length;
  byId("last-summary").textContent = assessedRounds
    ? `累计达标留档 ${requirementsMet} 份 · ${percent.format(requirementsMet / assessedRounds)}`
    : "暂无已核实必达目标的通关记录";
  byId("last-outcomes").replaceChildren(...recent.map((r) => {
    const segment = document.createElement("i");
    segment.dataset.outcome = outcome(r);
    return segment;
  }));
  byId("last-caption").textContent = `最近 ${recent.length} 轮 · ${abandoned ? `提前退出 ${abandoned} 轮` : `通关 ${recent.filter((r) => r.result === "completed").length} 轮`}`;
  byId("log-scroll").hidden = true;
  byId("logs-title").textContent = "最近记录";
  byId("last-review").hidden = false;
}

export function duration(ms) {
  if (ms == null || !Number.isFinite(ms)) return "—";
  const seconds = Math.floor(ms / 1000);
  return [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
    .map((n) => String(n).padStart(2, "0")).join(":");
}

function node(tag, text, className = "") {
  const item = document.createElement(tag);
  if (className) item.className = className;
  item.textContent = text;
  return item;
}

function streakLabel(round) {
  const credit = round.streak;
  if (!credit) return round.result === "completed" ? "未记录连续轮数" : "";
  if (credit.status === "counted") return `已连续通关 ${credit.rounds} 轮`;
  if (credit.status === "notFullFlow") return "本模式不统计连续通关";
  const reason = {
    interrupted: "中途暂停或中断",
    notRetained: "有必达目标，本轮未留档",
    untrackedSave: "未核实养成槽留档",
    storageUnverified: "仓库结果未核实",
    resultUnverified: "结算未核实",
    notCleared: "未通关",
  }[credit.status];
  return reason ? `${reason}，不计连续轮数` : "";
}

function roundDetail(round, gearLabel, gearName) {
  const details = document.createElement("details");
  details.className = "statistics-round";
  details.dataset.round = round.number;
  const summary = document.createElement("summary");
  const mode = round.map && round.map !== round.mode ? `${round.mode} · ${round.map}` : round.mode;
  summary.append(
    node("span", `第 ${round.number} 轮`),
    node("span", mode),
    node("span", duration(round.elapsedMs), "plain"),
    node("span", round.result === "completed" && (round.storage || round.keptUnverified) ? storageLabel(round) :
      results[round.result] || "未核实", "statistics-round-result"),
  );
  summary.dataset.outcome = outcome(round);
  const body = document.createElement("div");
  body.className = "statistics-detail";
  const storage = storageLabel(round);
  // An archived u64 can exceed the date range supported by the WebView.
  const timestamp = new Date(round.startedAtMs);
  const date = round.startedAtMs && Number.isFinite(timestamp.getTime()) ? startedAt.format(timestamp) : null;
  const reason = round.streak && round.reason === "结算或留档未核实" ? "" : round.reason;
  const verdict = round.result === "completed" ? results.completed : "";
  const summaryLine = [verdict, storage, reason, streakLabel(round)].filter(Boolean).join(" · ");
  if (summaryLine) body.append(node("p", summaryLine));
  if (verdict && (round.groups.length || round.quality) && round.groups.every((g) => g.required != null)) {
    body.append(node("p", goalSummary(round).join(" · ")));
  }
  if (round.quality) body.append(saveContents({ ...round.quality, groups: round.groups }, gearLabel));
  body.append(node("p", [date, `删卡 ${round.removed}，复制 ${round.copied}`].filter(Boolean).join(" · "), "plain"));
  const missing = Object.entries(round.requirements || {}).filter(([, left]) => left > 0)
    .map(([label, left]) => [gearName(round.groups.find((group) => group.label === label)?.category, label), left]);
  if (missing.length) body.append(node("p", `还差 ${missing.map(([key, n]) => n > 1 ? `${key}（剩 ${n}）` : key).join("、")}`, "round-gap"));
  const unverifiedGearGroup = (group) => gearSlots.some(([, slot]) => group.category === slot)
    && group.remaining == null;
  if (round.groups.length) {
    const progress = document.createElement("ul");
    progress.append(...round.groups.map((group) => {
      const evidence = group.required == null ? "" : group.required ? "含必达" : "优先";
      if (unverifiedGearGroup(group)) {
        const pending = group.pendingWear ? gearName(group.category, group.pendingWear) : "";
        return node("li", [group.category, pending, "穿戴待核实", evidence].filter(Boolean).join(" · "));
      }
      const status = group.remaining == null || (group.required && group.requiredRemaining == null)
        ? "未核实" : group.owned ? `已穿戴 ${gearName(group.category, group.owned)}`
        : `已获取 ${Math.max(0, group.total - group.remaining)} / ${group.total}`;
      return node("li", [gearName(group.category, group.label), status, evidence].filter(Boolean).join(" · "));
    }));
    body.append(progress);
  }
  if (round.targets.length) {
    const targets = document.createElement("ul");
    if (!round.groups.some(unverifiedGearGroup)
        && round.targets.some((goal) => goal.category === "装备" && goal.unverified)) {
      targets.append(node("li", "装备穿戴待核实", "plain"));
    }
    targets.append(...round.targets.map((goal) => {
      const status = goal.received ? `获得 ${goal.received}`
        : goal.unverified && goal.category !== "装备" ? "未核实，不计入统计" : "未确认获得";
      return node("li", `${gearName(goal.category, goal.name)} · ${status}`, goal.received ? "" : "plain");
    }));
    const receipts = document.createElement("details");
    receipts.append(node("summary", "本轮获得记录（含已替换）"), targets);
    body.append(receipts);
  } else {
    body.append(node("p", "本轮未配置刷取目标", "plain"));
  }
  details.append(summary, body);
  return details;
}

function showRecent(recent, jump, gearName) {
  byId("recent-report").hidden = !recent.length;
  if (!recent.length) return;
  byId("recent-heading").textContent = "最近 " + recent.length + " 轮";
  const detail = byId("recent-detail");
  const current = byId("recent-rounds");
  const older = byId("recent-older-rounds");
  const select = (row) => { detail.textContent = description(row, gearName); };
  const buttons = recent.map((row) => {
    const label = description(row, gearName);
    const button = reviewButton("", () => jump(row.number, row.offset));
    button.dataset.outcome = outcome(row);
    button.title = label;
    button.setAttribute("aria-label", label);
    button.append(node("span", "第 " + row.number + " 轮"),
      node("strong", storageLabel(row) || results[row.result] || "未核实"));
    button.addEventListener("mouseenter", () => select(row));
    button.addEventListener("focus", () => select(row));
    return button;
  });
  const remaining = Math.max(0, recent.length - 8);
  byId("recent-older").hidden = !remaining;
  byId("recent-older").querySelector("summary").textContent = "查看更早的 " + remaining + " 轮";
  older.replaceChildren(...buttons.slice(0, remaining));
  current.replaceChildren(...buttons.slice(remaining));
  select(recent.at(-1));
}

function insightLink(title, summary, row, jump, share = null) {
  const item = node("li", "");
  const button = reviewButton("", () => jump(row.lastRound, row.lastOffset));
  button.title = "查看第 " + row.lastRound + " 轮";
  button.append(node("span", title));
  if (share != null) {
    const meter = node("span", "", "gap-meter");
    meter.setAttribute("aria-hidden", "true");
    meter.style.setProperty("--share", percent.format(share));
    button.append(meter);
  }
  button.append(node("span", summary));
  item.append(button);
  return item;
}

function renderGaps(root, insights, jump, gearName) {
  const { assessedRounds, nearMissRounds, bottlenecks, latestNearMiss } = insights;
  root.querySelector("[data-gap-summary]").textContent = assessedRounds
    ? assessedRounds + " 轮有记录，" + nearMissRounds + " 轮只差一项" : "暂无可核算的必达目标";
  root.querySelector("[data-gap-list]").replaceChildren(...bottlenecks.map((g) => insightLink(
    gearName(null, g.label), "缺 " + g.missingRounds + " / " + g.sampleRounds + " 轮", g, jump,
    g.sampleRounds ? g.missingRounds / g.sampleRounds : null,
  )));
  const note = root.querySelector("[data-gap-note]");
  if (latestNearMiss) {
    note.replaceChildren(reviewButton("第 " + latestNearMiss.round + " 轮只差「" + gearName(null, latestNearMiss.label) + "」",
      () => jump(latestNearMiss.round, latestNearMiss.offset)));
  } else {
    note.textContent = assessedRounds && !bottlenecks.length ? "已核实轮次的必达目标均完成" : "";
  }
}

function renderInsights(insights, jump, gearName) {
  byId("statistics-insights").hidden = false;
  showRecent(insights?.recent || [], jump, gearName);
  for (const id of ["review-gap", "analysis-gap"]) renderGaps(byId(id), insights, jump, gearName);
  const { results: times, elapsedMs, earlyExits = [] } = insights;
  const breakdown = times.filter((r) => r.count).sort((a, b) => b.elapsedMs - a.elapsedMs);
  const first = breakdown[0];
  const share = (ms) => elapsedMs ? percent.format(ms / elapsedMs) : "—";
  byId("time-insight").textContent = elapsedMs && first
    ? `${results[first.result]}占局内用时的 ${share(first.elapsedMs)}` : "还没有可统计的局内时长";
  byId("time-distribution").replaceChildren(...breakdown.map((r) => {
    const part = document.createElement("i");
    part.dataset.result = r.result;
    part.style.flexGrow = r.elapsedMs;
    return part;
  }));
  byId("time-results").replaceChildren(...breakdown.map((r) => {
    const item = node("li", "");
    item.dataset.result = r.result;
    item.append(node("span", results[r.result]), node("span", `${r.count} 轮`), node("span", duration(r.elapsedMs)));
    return item;
  }));
  byId("exit-breakdown").hidden = !earlyExits.length;
  byId("exit-reasons").replaceChildren(...earlyExits.map((r) =>
    insightLink(r.reason, r.count + " 轮 · " + duration(r.elapsedMs), r, jump)));
}

function goalSummary({ groups }) {
  const required = groups.map((group) => group.required === true
    ? { ...group, remaining: group.remaining == null ? null : group.requiredRemaining }
    : group);
  return [goalProgress(required, true).text, goalProgress(groups, false).text].filter(Boolean);
}

function saveType(row) {
  return row.groups.some((g) => g.required) ? "达标存档" : "存档";
}

function saveReason({ best, others, offset, qualified, tied, count }, gearName) {
  if (!qualified) {
    const gaps = best.groups.filter((g) => g.required && g.remaining != null && g.requiredRemaining > 0)
      .map((g) => gearName(g.category, g.label) + (g.requiredRemaining > 1 ? ` ×${g.requiredRemaining}` : ""));
    return storageLabel({ result: "completed", ...best }) + (gaps.length ? "，还差" + gaps.join("、") + "。" : "。");
  }
  if (tied > 1) return `有 ${tied} 份存档并列，优先目标完成数和各档装备件数都相同，下面可以逐份对比。`;
  if (count === 1) return `这是同一方案下唯一可核实的${saveType(best)}。`;
  const done = goalProgress(best.groups, false).done;
  const next = others[0];
  if (!offset && next) {
    const diff = done - goalProgress(next.groups, false).done;
    if (diff > 0) {
      const extra = best.groups.find((g) => !g.required && g.category === "装备刻印"
        && next.groups.some((other) => !other.required && other.category === g.category
          && other.label === g.label && other.remaining > g.remaining));
      const detail = extra ? `，多保留了「${extra.label}」刻印` : "";
      return `比第 ${next.number} 轮多完成 ${diff} 项优先目标${detail}。`;
    }
    for (const tier of [1, 2, 3]) {
      const pieces = (row) => row.equipment.filter((item) => item.tier === tier).length;
      if (pieces(best) > pieces(next)) {
        return `优先目标完成数相同，比第 ${next.number} 轮多穿了 ${pieces(best) - pieces(next)} 件第${"一二三"[tier - 1]}档装备。`;
      }
    }
  }
  return "先比较优先目标完成数，再依次比较第一、二、三档装备的件数。";
}

function reviewButton(text, click) {
  const button = node("button", text);
  button.type = "button";
  button.addEventListener("click", click);
  return button;
}

function saveLine(row, jump) {
  const line = node("div", "", "save-line");
  const name = reviewButton(`第 ${row.number} 轮`, () => jump(row.number, row.offset));
  name.title = "查看本轮详情";
  line.append(name, node("span", [row.mode, row.map, duration(row.elapsedMs)].filter(Boolean).join(" · "), "save-location"),
    node("span", storageLabel({ result: "completed", ...row })),
    ...goalSummary(row).map((text) => node("span", text)));
  return line;
}

const gearSlots = [["weapon", "武器", 8], ["armor", "防具", 11], ["accessory", "饰品", 14]];

function saveContents(row, gearLabel) {
  const contents = node("div", "", "save-contents");
  function item(label, value, note) {
    const part = node("div", "", "save-item");
    part.append(value instanceof Node ? value : node("strong", value));
    part.append(node("small", [label, note].filter(Boolean).join(" · ")));
    contents.append(part);
  }
  for (const [slot, label] of gearSlots) {
    const gear = row.equipment.find((entry) => entry.slot === label);
    if (!gear) continue;
    const tier = [1, 2, 3].includes(gear.tier) ? "第" + "一二三"[gear.tier - 1] + "档" : "";
    item(label, gearLabel(slot, gear.name), [tier, gear.mark].filter(Boolean).join(" · "));
  }
  if (row.mask || row.marks.length) item("面具", row.mask || "名称未核实", row.marks.join(" · "));
  for (const group of row.groups) {
    if (group.remaining == null || (group.required && group.requiredRemaining == null)) continue;
    const got = group.total - group.remaining;
    if (got <= 0 || ["武器", "防具", "饰品"].includes(group.category)) continue;
    if (group.category === "面具" && row.mask === group.label) continue;
    if (group.category === "面具刻印" && row.marks.filter((m) => m === group.label).length >= got) continue;
    if (group.category === "装备刻印" && row.equipment.filter((g) => g.mark === group.label).length >= got) continue;
    const label = group.label.replace(/^记忆：/, "");
    item(group.category, label + (got > 1 ? ` ×${got}` : ""), group.required ? "" : "优先");
  }
  return contents;
}

function renderComparison(data, jump, turn, gearLabel, gearName) {
  const root = byId("save-review");
  const open = root.querySelector("details")?.open;
  root.replaceChildren();
  if (!data) {
    root.classList.remove("near");
    root.append(node("h3", "同方案最佳存档"),
      node("p", "当前范围暂无可核实的同方案比较。", "plain"),
      reviewButton("查看每轮记录", () => jump(null, 0, true)));
    return;
  }
  const { best, count, others, offset, qualified } = data;
  root.classList.toggle("near", !qualified);
  const title = !qualified ? "最接近达标的一轮" :
    best.groups.some((g) => g.required) ? "同方案最佳存档" : "同方案最佳存档 · 未设必达";
  const header = node("div", "", "save-heading");
  header.append(node("h3", title), node("span", "按最近有仓库结果的通关方案比较"));
  root.append(header, saveLine(best, jump), saveContents(best, gearLabel),
    node("p", saveReason(data, gearName), "save-reason"));
  const missing = best.groups.filter((g) => g.required === false && g.remaining > 0)
    .map((g) => gearName(g.category, g.label) + (g.remaining > 1 ? ` ×${g.remaining}` : ""));
  if (missing.length) root.append(node("p", `优先目标还差 ${missing.join("、")}`, "save-gap"));
  if (!others.length) return;
  const panel = node("details", "");
  panel.open = Boolean(open);
  panel.append(node("summary", `对比其他 ${count - 1} 份${saveType(best)}`));
  for (const row of others) panel.append(saveLine(row, jump), saveContents(row, gearLabel));
  if (others.length < count - 1) {
    const pager = node("div", "", "save-pager");
    const back = reviewButton("上一组", () => turn(-data.pageSize));
    const more = reviewButton("下一组", () => turn(others.length));
    back.dataset.compare = "back";
    more.dataset.compare = "more";
    back.disabled = offset === 0;
    more.disabled = offset + others.length >= count - 1;
    pager.append(back, node("span", `${offset + 1}–${offset + others.length} / ${count - 1}`), more);
    panel.append(pager);
  }
  root.append(panel);
}

export function renderStability(stability, error) {
  byId("statistics-stability").hidden = !stability && !error;
  const count = stability?.episodes || 0;
  byId("stability-results").hidden = !count;
  byId("stability-scope").textContent = error || (count
    ? `按仍保留的 ${count} 次异常诊断统计`
    : "暂无已留证的运行异常");
  if (!count) return;
  for (const [id, value] of Object.entries({
    automatic: stability.automatic,
    resumed: stability.resumed,
    round: stability.roundRestarts,
    game: stability.gameRestarts,
    manual: stability.manualTakeovers,
    unknown: stability.unknown,
    elapsed: duration(stability.elapsedMs),
    rate: stability.automaticVerified ? percent.format(stability.automaticResolved / stability.automaticVerified) : "—",
  })) {
    byId(`stability-${id}`).textContent = value;
  }
  byId("stability-basis").textContent =
    `${stability.automaticResolved} 次自动恢复 / ${stability.automaticVerified} 次结果已核实的自动处理（含重开、重启） · 耗时覆盖 ${stability.elapsedCount} 次`;
  const hotspot = stability.hotspot;
  byId("stability-hotspot").hidden = !hotspot;
  byId("stability-hotspot").textContent = hotspot ? `最多卡点 · ${hotspot.page} · ${hotspot.reason}（${hotspot.count} 次）` : "";
}

export function bindStatistics({ invoke, errorText, refreshSnapshot, announce, art }) {
  let catalogRequest;
  let equipmentItems = [];
  function findGear(slot, name) {
    if (!slot || !name) return null;
    const matches = equipmentItems.filter((item) => item.slot === slot && (item.name === name || item.id === name));
    return matches.length === 1 ? matches[0] : null;
  }
  function gearLabel(slot, name) {
    const item = findGear(slot, name);
    return item ? art.equipment(slot, item) : node("strong", name || "名称未核实");
  }
  function gearName(category, name) {
    const tagged = gearSlots.find(([, label]) => name?.startsWith(label + " · "));
    if (tagged) {
      const [slot, label] = tagged;
      const item = findGear(slot, name.slice(label.length + 3));
      return item ? label + " · " + item.name : name;
    }
    const slot = gearSlots.find(([, label]) => label === category)?.[0];
    return findGear(slot, name)?.name ?? name;
  }
  const list = byId("statistics-rounds");
  const table = byId("statistics-rate-table");
  const rates = byId("statistics-rates");
  const older = byId("statistics-older");
  const newer = byId("statistics-newer");
  const scope = byId("statistics-scope");
  const latest = byId("scope-latest");
  const error = byId("statistics-error");
  const loading = byId("statistics-loading");
  const history = byId("statistics-history");
  const clear = byId("statistics-clear");
  let offset = 0;
  let totalRounds = 0;
  let cachedRows = "";
  let renderedPage = null;
  let pagerWindow = null;
  let cachedRates = "";
  let cachedInsights = "";
  let cachedComparison = "";
  let compareOffset = 0;
  let selected = null;
  let lastRead = -Infinity;
  let snapshot = null;
  let reading = false;
  let refreshAfterRead = false;
  let generation = 0;
  let lastRunStart = null;
  const viewButtons = [...document.querySelectorAll("[data-statistics-view]")];
  function showView(view, focus = false) {
    byId("statistics-stability-view").hidden = view !== "review";
    for (const button of viewButtons) {
      const selected = button.dataset.statisticsView === view;
      byId("statistics-view-" + button.dataset.statisticsView).hidden = !selected;
      button.setAttribute("aria-pressed", String(selected));
      if (selected && focus) button.focus({ preventScroll: true });
    }
  }
  for (const button of viewButtons) button.onclick = () => showView(button.dataset.statisticsView);
  for (const button of document.querySelectorAll("[data-open-statistics]")) {
    button.onclick = () => showView(button.dataset.openStatistics, true);
  }
  const dialog = byId("statistics-clear-dialog");
  const confirm = byId("statistics-clear-confirm");
  clear.onclick = () => {
    if (confirm.disabled) return;
    if (["running", "paused"].includes(snapshot?.state)) {
      announce("请先停止任务，再清空统计。");
      return;
    }
    dialog.showModal();
  };
  confirm.onclick = async () => {
    if (confirm.disabled) return;
    confirm.disabled = true;
    try {
      await invoke("runtime_statistics_clear");
      reviewCleared = true;
      byId("last-review").hidden = true;
      byId("log-scroll").hidden = false;
      byId("logs-title").textContent = "运行日志";
      byId("last-outcomes").replaceChildren();
      byId("last-caption").textContent = byId("last-summary").textContent = "";
      cachedRates = cachedInsights = "";
      latest.checked = true;
      resetHistory();
      await refreshSnapshot();
      announce("已清空刷取统计。诊断记录已保留。");
    } catch (failure) {
      announce(errorText(failure), true);
    } finally {
      confirm.disabled = false;
      dialog.close();
    }
  };

  function render(page, force) {
    renderStability(page.stability, page.stabilityError);
    // Old archives have no Start markers. Keep their totals intact rather
    // than guessing where a batch of runs started from a timestamp gap.
    scope.hidden = page.latestRunStart == null;
    if (page.latestOnly && lastRunStart !== page.latestRunStart) {
      if (page.offset || compareOffset) {
        lastRunStart = page.latestRunStart;
        resetHistory();
        return;
      }
      clearReviewPosition();
    }
    lastRunStart = page.latestRunStart;
    if (page.latestRunStart != null) byId(page.latestOnly ? "scope-latest" : "scope-all").checked = true;
    if (page.totalRounds < totalRounds) list.replaceChildren();
    totalRounds = page.totalRounds;
    offset = page.offset;
    byId("statistics-active").textContent = page.activeRound == null ? "" :
      "第 " + page.activeRound + (snapshot?.state === "paused" ? " 轮已暂停" : " 轮进行中");
    const { requirementsMet, assessedRounds, elapsedMs } = page.insights;
    const { retainedRounds, retainedPendingRounds } = page;
    const retentionKnown = page.storageRate.verifiedRounds || retainedPendingRounds;
    byId("statistics-title").textContent = page.latestOnly ? "最近一次运行" : "全部记录";
    byId("statistics-completed").textContent = `${page.completedRounds} 轮`;
    byId("statistics-average").textContent = page.averageRoundMs == null ? "暂无通关用时" : `平均 ${duration(page.averageRoundMs)}`;
    byId("statistics-duration").textContent = totalRounds ? duration(elapsedMs) : "—";
    byId("statistics-qualified").textContent = assessedRounds ? `${requirementsMet} 份` : "—";
    byId("statistics-assessed").textContent = assessedRounds ? `${assessedRounds} 轮可核算` : "暂无可核算轮次";
    byId("statistics-retained").textContent = retentionKnown ? `${retainedRounds} 份` : "—";
    byId("statistics-pending").textContent = retainedPendingRounds ? `含 ${retainedPendingRounds} 份目标待核实` :
      (retentionKnown ? "按当时结算结果" : "暂无仓库去向证据");
    byId("statistics-overall").textContent = assessedRounds ? percent.format(requirementsMet / assessedRounds) : "—";
    byId("statistics-sample").textContent = assessedRounds ? `${requirementsMet} / ${assessedRounds} 轮` : "暂无可核算轮次";
    const perHour = assessedRounds && elapsedMs > 0 ? requirementsMet * 3600000 / elapsedMs : null;
    byId("statistics-yield").textContent = perHour == null ? "—" :
      perHour > 0 && perHour < 0.01 ? "< 0.01 份" : `${perHour.toFixed(2)} 份`;
    const range = page.latestOnly ? `从第 ${page.latestRunStart} 轮起 · ` : "";
    byId("statistics-recorded").textContent = totalRounds
      ? `${range}共 ${totalRounds} 轮` : page.latestOnly && ["running", "paused"].includes(snapshot?.state)
        ? "本次运行首轮尚未结束"
        : reviewCleared ? "已清空统计，暂无新记录" : "完成第一轮后自动记录";
    const comparison = page.comparison;
    const comparisonKey = JSON.stringify([page.latestOnly, comparison]);
    const compareRoot = byId("save-review");
    const focused = document.activeElement;
    if (comparisonKey !== cachedComparison && (force || !compareRoot.contains(focused))) {
      cachedComparison = comparisonKey;
      compareOffset = comparison?.offset ?? 0;
      const compareButton = focused?.dataset.compare;
      renderComparison(comparison, jump, (delta) => {
        compareOffset += delta;
        generation++;
        void refresh(true);
      }, gearLabel, gearName);
      if (compareButton) {
        (compareRoot.querySelector("[data-compare=" + compareButton + "]:not(:disabled)") ||
          compareRoot.querySelector("[data-compare]:not(:disabled)"))?.focus({ preventScroll: true });
      }
    }
    const insightKey = JSON.stringify(page.insights);
    const inspecting = ["recent-report", "review-gap", "statistics-insights"].some((id) => byId(id).contains(focused));
    if (insightKey !== cachedInsights && (force || !inspecting)) {
      cachedInsights = insightKey;
      renderInsights(page.insights, jump, gearName);
    }

    const targetKey = JSON.stringify(page.targets);
    if (targetKey !== cachedRates) {
      cachedRates = targetKey;
      rates.replaceChildren(...page.targets.map((target) => {
        const tr = document.createElement("tr");
        tr.append(
          node("td", `${gearName(target.category, target.name)} · ${target.category}`),
          node("td", `${target.hitRounds} / ${target.sampleRounds}`),
          node("td", target.received),
        );
        return tr;
      }));
      table.hidden = !page.targets.length;
      byId("statistics-no-targets").hidden = !!page.targets.length;
    }
    renderRounds(page, focused);
  }

  function displayedStart() {
    if (!renderedPage) return 0;
    // New records are prepended. A held page still contains the same rounds,
    // but its position within the enlarged archive has shifted.
    return renderedPage.offset + Math.max(0, totalRounds - renderedPage.total);
  }

  function renderRounds(page, focused) {
    const start = pagerWindow ? Math.max(0, totalRounds - pagerWindow.fromEnd) : offset;
    const skip = Math.max(0, start - offset);
    const count = pagerWindow?.count ?? pageSize;
    const rounds = page.rounds.slice(skip, skip + count);
    if (pagerWindow && !pagerWindow.adjusted && rounds.length < Math.min(count, totalRounds - start)) {
      // A round settled while the turn request was in flight. The backend
      // may also clamp the final offset, so slice any overlap after the retry.
      pagerWindow.adjusted = true;
      requestPage(start);
      return;
    }
    const roundKey = JSON.stringify(rounds);
    const readingRound = !byId("statistics-view-rounds").hidden &&
      (list.contains(focused) || list.querySelector(".statistics-round[open]"));
    const changedPage = pagerWindow?.pending || !renderedPage ||
      (start !== displayedStart() && page.offset !== renderedPage.request);
    if ((changedPage || selected != null || !readingRound) && (roundKey !== cachedRows || !list.childElementCount)) {
      cachedRows = roundKey;
      const existing = new Map([...list.children].map((row) => [row.dataset.round, row]));
      let next = list.firstElementChild;
      for (const round of rounds) {
        const id = String(round.number);
        const row = existing.get(id) || roundDetail(round, gearLabel, gearName);
        existing.delete(id);
        if (row === next) next = next.nextElementSibling;
        else list.insertBefore(row, next);
      }
      for (const stale of existing.values()) stale.remove();
      if (!list.childElementCount) list.append(node("p", "暂无已结束轮次", "plain"));
      renderedPage = { offset: start, request: page.offset, count: rounds.length, total: totalRounds };
    }
    if (pagerWindow) pagerWindow.pending = false;

    const visibleStart = displayedStart();
    const visibleCount = renderedPage?.count ?? 0;
    byId("statistics-range").textContent = visibleCount && (visibleStart > 0 || totalRounds > pageSize)
      ? `${visibleStart + 1}–${visibleStart + visibleCount} / ${totalRounds}` : "共 " + totalRounds + " 轮";
    newer.disabled = !visibleCount || visibleStart === 0;
    older.disabled = !visibleCount || visibleStart + visibleCount >= totalRounds;
    if (selected == null) return;

    if (page.rounds.some((row) => row.number === selected.number)) {
      const row = list.querySelector("[data-round='" + selected.number + "']");
      row.open = true;
      row.querySelector("summary").focus({ preventScroll: true });
      row.scrollIntoView({ block: "nearest" });
      selected = null;
      return;
    }
    // A stale link can point to either neighbouring page. Narrow the search
    // using the actual returned round numbers so an absent round cannot bounce.
    const first = page.rounds[0]?.number;
    const last = page.rounds.at(-1)?.number;
    const lastPage = Math.floor(Math.max(0, totalRounds - 1) / pageSize) * pageSize;
    selected.max = Math.min(selected.max ?? lastPage, lastPage);
    let nextOffset;
    if (selected.number < last) {
      selected.min = offset + pageSize;
      nextOffset = selected.min;
    } else if (selected.number > first) {
      selected.max = offset - pageSize;
      nextOffset = selected.max;
    }
    if (nextOffset >= selected.min && nextOffset <= selected.max) {
      requestPage(nextOffset);
    } else {
      selected = null;
    }
  }

  function requestPage(pageOffset) {
    offset = pageOffset;
    generation++;
    void refresh(true);
  }

  function jump(number, pageOffset, openView = number != null) {
    if (openView) showView("rounds", number == null);
    pagerWindow = null;
    selected = number == null ? null : { number, min: 0, max: null };
    requestPage(pageOffset);
  }

  function turnHistory(direction) {
    const start = displayedStart();
    const next = direction < 0 ? Math.max(0, start - pageSize) : start + renderedPage.count;
    selected = null;
    pagerWindow = {
      fromEnd: totalRounds - next,
      count: direction < 0 ? Math.min(pageSize, start) : pageSize,
      adjusted: false,
      pending: true,
    };
    requestPage(next);
  }

  function clearReviewPosition() {
    compareOffset = 0;
    renderedPage = null;
    pagerWindow = null;
    list.replaceChildren();
    cachedRows = cachedComparison = "";
    byId("save-review").replaceChildren();
    byId("recent-older").open = false;
  }

  function resetHistory() {
    clearReviewPosition();
    history.hidden = true;
    loading.hidden = false;
    error.hidden = true;
    jump(null, 0);
  }

  async function refresh(force = false) {
    if (byId("page-statistics").hidden) return;
    if (reading) {
      refreshAfterRead ||= force;
      return;
    }
    if (!force && performance.now() - lastRead < 1000) return;
    const requestedGeneration = generation;
    reading = true;
    lastRead = performance.now();
    try {
      const requestedOffset = pagerWindow ? Math.max(0, totalRounds - pagerWindow.fromEnd) : offset;
      const page = await invoke("runtime_round_statistics", { offset: requestedOffset, latestOnly: latest.checked, compareOffset });
      if (!catalogRequest && page.totalRounds) {
        catalogRequest = invoke("settings_boot").then(({ controls }) => {
          equipmentItems = gearSlots.flatMap(([slot, , index]) =>
            (controls[index]?.equipment?.items || []).map((item) => ({ ...item, slot })));
        }).catch(() => {});
      }
      await catalogRequest;
      if (requestedGeneration === generation && !refreshAfterRead) {
        error.textContent = page.archiveError || "";
        error.hidden = !page.archiveError;
        loading.hidden = true;
        history.hidden = !!page.archiveError && !page.totalRounds;
        render(page, force);
      }
    } catch (failure) {
      if (requestedGeneration === generation) {
        loading.hidden = true;
        error.textContent = "暂时无法读取统计 · " + errorText(failure);
        error.hidden = false;
      }
    } finally {
      reading = false;
      if (refreshAfterRead) {
        refreshAfterRead = false;
        void refresh(true);
      }
    }
  }

  newer.addEventListener("click", () => turnHistory(-1));
  older.addEventListener("click", () => turnHistory(1));
  scope.addEventListener("change", resetHistory);
  return (current, force = false) => {
    if (snapshot?.sessionId !== current?.sessionId
        || (snapshot?.completedRounds ?? 0) > (current?.completedRounds ?? 0)) {
      byId("statistics-active").textContent = "";
      force = true;
    }
    snapshot = current;
    clear.disabled = ["running", "paused"].includes(snapshot?.state);
    void refresh(force);
  };
}
