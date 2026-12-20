const byId = (id) => document.getElementById(id);
const rendered = new WeakMap();

function label(text, className) {
  const node = document.createElement("span");
  node.className = className;
  node.textContent = text;
  return node;
}

export function goalProgress(groups, required) {
  const goals = groups.filter((goal) => goal.required === required);
  if (!goals.length) return { done: 0, text: required ? "无必达门槛" : "" };
  if (goals.some((goal) => goal.remaining == null)) {
    return { done: null, text: required ? "必达进度待核实" : "优先进度待核实" };
  }
  const total = goals.reduce((n, goal) => n + goal.total, 0);
  const done = goals.reduce((n, goal) => n + goal.total - goal.remaining, 0);
  return { done, text: `${required ? "必达" : "优先完成"} ${done}/${total}` };
}

export function requiredProgress(goals) {
  const required = goals.filter((g) => g.required);
  const total = required.length;
  if (required.some((g) => g.remaining == null)) return { text: "必达进度待核实", total, done: null };
  const done = required.filter((g) => g.remaining === 0).length;
  return { total, done, text: done === total ? "必达已齐" : `必达 ${done} / ${total} 项` };
}

export function renderGoals(goals = [], container, live = true, art, graduation = false) {
  const key = JSON.stringify([goals, live, graduation]);
  if (rendered.get(container) === key) return;
  rendered.set(container, key);
  const rows = goals.map((g) => {
    const row = document.createElement("li");
    const tag = g.required ? "必达" : "优先";
    const name = label(g.label, "goal-label");
    if (art && g.equipment?.length) {
      const worn = graduation && live && g.remaining === 0
        && g.equipment.find(item => item.id === g.wornEquipmentId);
      if (graduation) {
        row.classList.add("gear-goal");
        name.replaceChildren(...(worn ? [worn] : g.equipment).map(item => art.equipment(item.slot, item, true)));
      } else {
        name.replaceChildren(art.equipmentSummary(g.equipment, " / "));
      }
    }
    if (g.owned && live && !graduation) name.append(label(`已穿戴 · ${g.owned}`, "goal-owned"));
    const type = label(g.category || "目标", "goal-category");
    const priority = label(tag, "goal-priority");
    if (g.required) priority.classList.add("required");
    const completed = live && g.remaining === 0;
    const gear = graduation && g.equipment?.length;
    const count = !live ? (graduation && g.total === 1 ? "待获取" : `× ${g.total}`)
      : g.remaining == null ? "待核实"
      : g.unavailable && g.remaining > 0 ? "当前不可获取"
      : completed ? (gear && g.owned ? "已穿戴" : g.total > 1 ? `已齐 ${g.total}` : "已获取")
      : gear ? "待获取" : `${g.acquired} / ${g.total}`;
    const result = label(count, "goal-values");
    result.classList.toggle("goal-done", live && g.remaining === 0);
    result.title = !live ? `本轮目标数量 ${g.total}` : g.remaining == null
      ? "暂时没有可靠的到账信息" : `已获取 ${g.acquired} · 剩余 ${g.remaining}`;
    if (graduation) {
      if (!g.required) name.append(priority);
      if (!gear) name.append(type);
      row.append(name, result);
    } else {
      row.append(priority, type, name, result);
    }
    return row;
  });
  if (!rows.length) {
    const row = document.createElement("li");
    row.className = "plain";
    row.textContent = live ? "本局未设目标" : "还没设置目标";
    rows.push(row);
  }
  const top = container.scrollTop;
  container.replaceChildren(...rows);
  container.scrollTop = top;
}

export function planTitle(plan) {
  return [plan.season, plan.map].filter(Boolean).join(" · ");
}

export function plannedStopText(view, prefs) {
  if (!view?.plan) return "";
  const n = prefs?.complete_rounds || 0;
  if (!n) return !view.continueAfterGoal && view.goals.some((g) => g.required)
    ? "达标后停止" : "不限轮数";
  if (!view.plan.fullFlow) return "请先切换到完整通关，或更换停止条件";
  if (prefs?.stop_basis !== "qualified_saves") return `连续通关 ${n} 轮后停止`;
  if (!view.goals.some((g) => g.required)) return "请先指定必达目标，或更换停止条件";
  return `达标留档 ${n} 份后停止`;
}

function countedStop(label, count, total, unit) {
  return {
    text: count == null ? `${label}待核实` : `${label} ${count}/${total} ${unit}`,
    count,
    total,
  };
}

export function stopDisplay(run, draft, prefs, task, required) {
  if (task?.mode === "assist") return { text: "" };
  if (task?.mode === "sortie") {
    const total = task.roundLimit;
    return run ? countedStop("出击结算", run.battle?.sorties, total, "次")
      : { text: `结算 ${total} 次后停止` };
  }
  if (!run) return { text: plannedStopText(draft, prefs) };
  if (run.qualifiedLimit) return countedStop("达标留档", run.qualifiedSaves, run.qualifiedLimit, "份");
  if (run.consecutiveLimit) return countedStop("连续通关", run.consecutiveRounds, run.consecutiveLimit, "轮");
  if (run.continueAfterGoal === false && run.plan?.fullFlow && required.total) {
    const goal = required.done == null ? "本轮必达待核实" : `本轮必达 ${required.done}/${required.total}`;
    return { text: "达标后停止", miniText: `${goal} · 达标后停止`, count: required.done, total: required.total };
  }
  return { text: "不限轮数" };
}

function storageText(view) {
  if (!view.plan.fullFlow) return "到指定阶段就结束";
  if (!view.goals.some((g) => g.required)) return "按通关设置留档";
  return view.saveCleared ? "未达标也保存，单独统计" : "必达目标齐了就保存";
}

export function bindPlan({ invoke, openStopSettings, errorText, art }) {
  let draft = null;
  let generation = 0;
  let priorKey = "";
  let error = "";
  const panel = byId("round-plan");
  const update = (id, value) => {
    const node = byId(id);
    if (node.textContent !== value) node.textContent = value;
  };

  function render(snapshot, task) {
    const live = ["paused", "running"].includes(snapshot?.state);
    const battle = live ? snapshot.battle : null;
    const config = battle?.config ?? task;
    const standalone = config && config.mode !== "farm";
    const view = live ? snapshot : draft;
    const plan = view?.plan;
    const goals = view?.goals || [];
    const key = JSON.stringify([live, plan, goals, view?.saveCleared, error, config, battle?.sorties, battle?.wins]);
    if (priorKey === key) return;
    priorKey = key;
    const bar = byId("goals-bar");
    bar.hidden = true;
    byId("page-console").classList.toggle("is-planning", !live && !!plan);
    byId("route-panel").hidden = !!standalone;
    byId("adjust-plan").hidden = live;
    byId("plan-keep-row").closest("dl").hidden = live || !!standalone || !plan;
    update("adjust-plan", standalone ? "调整入口" : "调整目标");
    if (standalone) {
      const sortie = config.mode === "sortie";
      const limit = Number.isInteger(config.roundLimit) ? config.roundLimit : "—";
      update("decision-title", live ? "当前决策" : "本次任务");
      update("goals-title", sortie ? "出击进度" : "智能辅助");
      update("goal-summary", sortie ? (battle?.sorties ?? 0) + " / " + limit : "");
      const detail = sortie ? (live ? "已获胜 " + (battle?.wins ?? 0) + " 次" : "结算 " + limit + " 次后停止") : "只在战斗中自动出牌";
      const list = byId("goals");
      rendered.delete(list);
      const item = document.createElement("li");
      item.className = "plain";
      item.textContent = detail;
      list.replaceChildren(item);
      panel.hidden = live;
      update("plan-focus", sortie ? "出击" : "智能辅助");
      update("plan-context", config.strategy === "yuki" ? "友纪出牌" : "自律");
      update("plan-next", detail);
      update("plan-reason", sortie ? "选路沿用常规路线权重" : "");
      byId("plan-upgrades").hidden = true;
      return;
    }
    update("decision-title", live ? "当前决策" : "留档计划");
    const required = requiredProgress(goals);
    update("goals-title", required.total ? "毕业目标" : "目标清单");
    const optionalSummary = live ? goalProgress(goals, false).text : goals.length ? "只有优先目标" : "";
    update("goal-summary", !plan ? "" : !required.total ? optionalSummary
      : !live ? `必达 ${required.total} 项`
      : required.done == null ? "进度待核实" : `已完成 ${required.done}/${required.total}`);
    if (live && required.total && required.done != null) {
      bar.max = required.total;
      bar.value = required.done;
      bar.hidden = false;
    }
    renderGoals(goals, byId("goals"), live, art, true);
    panel.hidden = !plan;
    if (!plan) {
      if (!live) update("decision-value", error || "正在读取运行参数…");
      return;
    }
    update("plan-focus", plan.focus);
    update("plan-context", "");
    update("plan-next", plan.next);
    update("plan-reason", plan.reason);
    const upgrades = byId("plan-upgrades");
    upgrades.hidden = !plan.upgrades.length;
    upgrades.replaceChildren(...plan.upgrades.map((upgrade) => {
      const row = document.createElement("li");
      row.textContent = `${upgrade.slot} · 已有${upgrade.current}，可换${upgrade.target}`;
      return row;
    }));
    if (!live) update("plan-keep", storageText(view));
  }

  async function refresh(draw) {
    const request = ++generation;
    try {
      const view = await invoke("settings_action", { action: "preview_plan", payload: null });
      if (request !== generation) return;
      draft = view;
      error = "";
    } catch (failure) {
      if (request !== generation) return;
      draft = null;
      error = `无法预览 · ${errorText(failure)}`;
    }
    draw();
  }
  byId("plan-limit").addEventListener("click", openStopSettings);
  return { render, refresh, preview: () => draft };
}
