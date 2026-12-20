import { planTitle, renderGoals } from "./plan.js";

const byId = (id) => document.getElementById(id);

const operations = {
  recommended: { title: "载入推荐方案", submit: "载入方案",
    message: (name) => `载入「${name}」会替换当前刷取入口、培养角色、目标、路线及事件偏好，以及留档和停止条件。个人方案会保留。达标留档 1 份后停止。` },
  save: { title: "保存当前方案", submit: "保存", name: true,
    message: () => "保存当前运行参数，未载入的预览不会写入。" },
  load: { title: "载入方案", submit: "载入", message: (name) => `用「${name}」替换当前运行参数？` },
  overwrite: { title: "覆盖方案", submit: "覆盖", message: (name) => `用当前设置覆盖「${name}」？` },
  rename: { title: "重命名方案", submit: "保存", name: true },
  delete: { title: "删除方案", submit: "删除", message: (name) => `删除「${name}」？` },
  import: { title: "导入友纪设置码", submit: "导入", code: true },
  export: { title: "导出友纪设置码", submit: "复制", code: true },
};

export function bindProfiles({ invoke, errorText, flushParameters, profileLoaded, art }) {
  const list = byId("profiles-list");
  const status = byId("profiles-status");
  const personalCopyStatus = byId("personal-copy-status");
  const dialog = byId("profile-dialog");
  const name = byId("profile-name");
  const code = byId("profile-code");
  const character = byId("profile-character");
  const gameCode = byId("profile-game-code");
  const filter = byId("recommended-filter");
  const roster = byId("recommended-characters");
  const styles = byId("recommended-styles");
  const detail = byId("recommended-detail");
  const empty = byId("recommended-empty");
  const recover = byId("recommended-recover");
  const recommendedTab = byId("show-recommendations");
  const personalTab = byId("show-personal-profiles");
  const actions = byId("recommended-actions");
  const submit = byId("profile-submit");
  const cancel = byId("profile-cancel");
  const error = byId("profile-dialog-error");
  const save = byId("profiles-save");
  const importCode = byId("profiles-import");
  const call = (operation, payload = null) =>
    invoke("settings_action", { action: `profile_${operation}`, payload });

  let recommendations = null;
  let loadingRecommendations = false;
  let selectedPlanId = null;
  const roleButtons = new Map();
  const styleButtons = new Map();
  let profiles = [];
  let action = null;
  let loading = false;
  let busy = false;
  let activeCopy = null;

  function button(text, handler, extraClass = "") {
    const node = document.createElement("button");
    node.type = "button";
    node.className = `action ${extraClass}`.trim();
    node.textContent = text;
    node.addEventListener("click", handler);
    return node;
  }

  function showPersonal(personal) {
    const personalPanel = byId("personal-profiles");
    if (personalPanel.hidden === personal) clearCopyFeedback();
    recommendedTab.setAttribute("aria-pressed", String(!personal));
    personalTab.setAttribute("aria-pressed", String(personal));
    byId("recommended-panel").hidden = personal;
    personalPanel.hidden = !personal;
  }

  function element(tag, text, className = "") {
    const node = document.createElement(tag);
    node.textContent = text;
    node.className = className;
    return node;
  }

  function clearCopyFeedback() {
    if (!activeCopy) return;
    activeCopy.notice.classList.remove("is-error");
    activeCopy.notice.textContent = "";
    activeCopy = null;
  }

  function beginCopy(notice, trigger) {
    clearCopyFeedback();
    activeCopy = { notice, trigger };
    return activeCopy;
  }

  function isCurrentCopy(copy) {
    return activeCopy === copy && copy.trigger?.isConnected && !copy.trigger.closest("[hidden]");
  }

  function finishCopy(copy, message, failed = false) {
    if (!isCurrentCopy(copy)) return;
    copy.notice.classList.toggle("is-error", failed);
    copy.notice.textContent = message;
  }

  async function copyGameCode(readCode, notice, trigger) {
    if (trigger.getAttribute("aria-disabled") === "true") return;
    trigger.setAttribute("aria-disabled", "true");
    const copy = beginCopy(notice, trigger);
    try {
      const value = await readCode();
      if (!isCurrentCopy(copy)) return;
      await navigator.clipboard.writeText(value);
      finishCopy(copy, "游戏预设码已复制，请在游戏内导入。");
    } catch (failure) {
      finishCopy(copy, `复制失败。${errorText(failure)} 可再次点击「复制游戏预设码」。`, true);
    } finally {
      trigger.removeAttribute("aria-disabled");
    }
  }

  function showEmpty(message, action = "") {
    detail.hidden = true;
    empty.hidden = false;
    byId("recommended-state").textContent = message;
    recover.textContent = action;
    recover.hidden = !action;
  }

  function gearRow(slot, slotLabel, id) {
    const row = document.createElement("li");
    const gear = recommendations.items.find(item => item.slot === slot && item.id === id);
    if (!gear) {
      row.append(element("div", `${slotLabel} · 装备资料缺失（${id}）`, "recommended-gear-missing"));
      return row;
    }
    const disclosure = document.createElement("details");
    const summary = document.createElement("summary");
    const identity = element("span", "", "recommended-gear-identity");
    identity.append(element("span", slotLabel, "recommended-slot"), art.equipment(slot, gear));
    if (gear.unlock) {
      const exploration = gear.unlock.match(/^(.+?)\s+(\d+)$/);
      const condition = exploration ? `${exploration[1]}探索度 ${exploration[2]}` : gear.unlock;
      identity.append(element("span", `需${condition}`, "recommended-unlock"));
    }
    const toggle = element("span", "", "recommended-source-toggle");
    toggle.append(element("span", "获取途径", "source-open"), element("span", "收起", "source-close"));
    summary.append(identity, toggle);
    disclosure.append(summary, element("p", gear.source || "暂无已核实的获取途径。", "recommended-gear-source"));
    row.append(disclosure);
    return row;
  }

  function renderRecommendation(item) {
    detail.hidden = false;
    empty.hidden = true;
    art.renderAvatar(byId("recommended-avatar"), item.character);
    byId("recommended-name").textContent = item.character;
    const aliases = byId("recommended-aliases");
    aliases.textContent = item.aliases.join("、");
    aliases.hidden = !aliases.textContent;
    byId("recommended-location").textContent = [item.season, item.mode,
      item.map + (item.flexibleMap ? "（可换图）" : ""), item.mode === "零式" ? item.seasonFeature : ""]
      .filter(Boolean).join(" · ");
    const equipment = [["weapon", "武器"], ["armor", "防具"], ["accessory", "饰品"]].flatMap(([slot, label]) =>
      (item.equipmentChoices[slot] || []).map(id => gearRow(slot, label, id)));
    byId("recommended-gear-count").textContent = !equipment.length ? ""
      : equipment.length < 3 ? `仅指定 ${equipment.length} 件` : `共 ${equipment.length} 件`;
    byId("recommended-gear").replaceChildren(...(equipment.length ? equipment
      : [element("li", "本方案未指定装备。", "plain recommended-gear-empty")]));
    byId("recommended-memory").textContent = `S5 记忆 · ${item.memoryName} · 必达`;
    const notice = element("span", "", "recommended-copy-status");
    notice.setAttribute("role", "status");
    const copy = button("复制游戏预设码", ({ currentTarget }) =>
      void copyGameCode(() => item.gamePresetCode, notice, currentTarget));
    copy.disabled = !item.gamePresetCode;
    const load = button("载入方案", ({ currentTarget }) =>
      void open("recommended", { id: item.id, name: `${item.character} · ${item.style}` }, currentTarget), "primary");
    actions.replaceChildren(copy, load, notice);
  }

  function matchingBuilds() {
    const words = filter.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    return recommendations.builds.filter(plan => {
      const label = [plan.character, ...plan.aliases, plan.style].join(" ").toLowerCase();
      return words.every(word => label.includes(word));
    });
  }

  function renderRecommendations(preferred = selectedPlanId) {
    const matches = matchingBuilds();
    const item = matches.find(plan => plan.id === preferred) || matches[0];
    const people = new Set(matches.map(plan => plan.character));
    byId("recommended-count").textContent = `${people.size} 位 · ${matches.length} 套`;
    for (const [role, control] of roleButtons) {
      control.hidden = !people.has(role);
      control.setAttribute("aria-pressed", String(role === item?.character));
    }
    const prev = selectedPlanId;
    selectedPlanId = item?.id ?? null;
    if (prev !== selectedPlanId && activeCopy && actions.contains(activeCopy.notice)) clearCopyFeedback();
    if (!item) {
      styles.replaceChildren();
      actions.replaceChildren();
      byId("recommended-gear").replaceChildren();
      showEmpty("没找到匹配的方案。可试试角色名、别名或流派。", "清空搜索");
      return;
    }

    const visibleStyles = matches.filter(plan => plan.character === item.character).map(plan => {
      const control = styleButtons.get(plan.id);
      control.setAttribute("aria-pressed", String(plan.id === selectedPlanId));
      return control;
    });
    if (styles.children.length !== visibleStyles.length ||
        visibleStyles.some((control, index) => styles.children[index] !== control)) {
      styles.replaceChildren(...visibleStyles);
    }
    if (prev !== selectedPlanId) renderRecommendation(item);
  }

  async function loadRecommendations() {
    if (recommendations || loadingRecommendations) return;
    loadingRecommendations = true;
    showEmpty("正在读取推荐方案…");
    try {
      const catalog = await call("recommendations");
      for (const plan of catalog.builds) {
        if (!roleButtons.has(plan.character)) {
          const control = button("", () => {
            const matches = matchingBuilds();
            if (matches.some(item => item.id === selectedPlanId && item.character === plan.character)) return;
            const first = matches.find(item => item.character === plan.character);
            if (first) renderRecommendations(first.id);
          }, "recommended-character");
          control.classList.remove("action");
          control.append(art.avatar(plan.character), element("span", plan.character));
          roleButtons.set(plan.character, control);
        }
        const control = button(plan.style, () => {
          if (plan.id !== selectedPlanId) renderRecommendations(plan.id);
        });
        styleButtons.set(plan.id, control);
      }
      roster.replaceChildren(...roleButtons.values());
      recommendations = catalog;
      renderRecommendations();
    } catch (failure) {
      showEmpty(`推荐方案读取失败。${errorText(failure)}`, "重试");
    } finally {
      loadingRecommendations = false;
    }
  }

  function render() {
    if (activeCopy?.notice === personalCopyStatus) clearCopyFeedback();
    const rows = profiles.map((item, index) => {
      const row = document.createElement("li");
      row.dataset.profileId = item.id;
      const header = document.createElement("div");
      header.className = "profile-row";
      const label = document.createElement("span");
      label.className = "profile-name";
      label.textContent = item.name;
      const load = button("载入", () => void open("load", item));
      load.setAttribute("aria-label", `载入 ${item.name}`);
      const plan = document.createElement("section");
      plan.className = "profile-preview";
      plan.id = `profile-preview-${index}`;
      plan.hidden = true;
      let previewPending = false;
      const preview = button("预览", async () => {
        plan.hidden = !plan.hidden;
        preview.setAttribute("aria-expanded", String(!plan.hidden));
        if (plan.hidden || previewPending || plan.querySelector("ul")) return;
        previewPending = true;
        plan.textContent = "正在读取目标…";
        try {
          const view = await invoke("settings_action", { action: "preview_plan", payload: { id: item.id } });
          const heading = document.createElement("strong");
          heading.textContent = `${planTitle(view.plan)} · ${view.plan.cultivation || view.plan.actor} · ${view.plan.focus}`;
          const text = document.createElement("p");
          text.className = "plain";
          text.textContent = [view.plan.next, view.plan.reason].filter(Boolean).join(" · ");
          const goals = document.createElement("ul");
          goals.className = "goals";
          renderGoals(view.goals, goals, false, art);
          plan.replaceChildren(heading, text, goals);
        } catch (failure) {
          plan.textContent = errorText(failure);
        } finally {
          previewPending = false;
        }
      }, "quiet");
      preview.setAttribute("aria-label", `预览 ${item.name} 的目标`);
      preview.setAttribute("aria-expanded", "false");
      preview.setAttribute("aria-controls", plan.id);
      const actions = document.createElement("div");
      actions.className = "profile-more";
      actions.id = `profile-actions-${index}`;
      actions.hidden = true;
      const more = button("更多", () => {
        if (activeCopy?.notice === personalCopyStatus) clearCopyFeedback();
        const open = actions.hidden;
        for (const visible of list.querySelectorAll(".profile-more:not([hidden])")) visible.hidden = true;
        for (const expanded of list.querySelectorAll('[aria-controls^="profile-actions-"][aria-expanded="true"]')) expanded.setAttribute("aria-expanded", "false");
        actions.hidden = !open;
        more.setAttribute("aria-expanded", String(open));
      }, "quiet");
      more.setAttribute("aria-expanded", "false");
      more.setAttribute("aria-controls", actions.id);
      more.setAttribute("aria-label", `${item.name} 的更多操作`);
      actions.append(
        button("覆盖", () => void open("overwrite", item)),
        button("改名", () => void open("rename", item)),
        button("导出友纪设置码", ({ currentTarget }) => void open("export", item, currentTarget)),
        button("删除", () => void open("delete", item), "danger"),
      );
      if (item.hasGamePreset) {
        actions.prepend(button("复制游戏预设码", ({ currentTarget }) => void copyGameCode(async () =>
          (await call("game_code", { id: item.id })).code, personalCopyStatus, currentTarget)));
      }
      header.append(label, preview, load, more);
      row.append(header, actions, plan);
      return row;
    });
    if (!rows.length) {
      const empty = document.createElement("li");
      empty.className = "plain";
      empty.textContent = "暂无个人方案。可保存当前方案，或导入友纪设置码。";
      rows.push(empty);
    }
    list.replaceChildren(...rows);
  }

  function setBusy(value) {
    busy = value;
    submit.disabled = value;
    cancel.disabled = value;
    name.readOnly = value;
    character.disabled = value;
    gameCode.readOnly = value;
    code.readOnly = value || action?.kind === "export";
  }

  function close() {
    const trigger = action?.trigger;
    action = null;
    dialog.close();
    if (trigger?.isConnected && !trigger.closest("[hidden]")) trigger.focus({ preventScroll: true });
  }

  async function open(kind, item = null, trigger = document.activeElement) {
    if (dialog.open || (loading && kind !== "recommended")) return;
    action = { kind, item, trigger };
    const operation = operations[kind];
    byId("profile-dialog-title").textContent = operation.title;
    const message = byId("profile-dialog-message");
    message.textContent = operation.message?.(item?.name) || "";
    message.hidden = !message.textContent;
    byId("profile-name-field").hidden = !operation.name;
    byId("profile-code-field").hidden = !operation.code;
    name.required = Boolean(operation.name);
    code.required = kind === "import";
    name.value = kind === "rename" ? item.name : "";
    code.value = "";
    error.hidden = true;
    submit.textContent = operation.submit;
    submit.classList.toggle("primary", kind !== "delete");
    submit.classList.toggle("danger", kind === "delete");
    cancel.textContent = kind === "export" ? "关闭" : "取消";
    const personal = kind === "save" || kind === "overwrite";
    byId("profile-details").hidden = !personal;
    character.textContent = "";
    gameCode.value = "";
    setBusy(personal || kind === "export");
    dialog.showModal();
    (operation.name ? name : operation.code ? code : cancel).focus();
    if (personal) {
      try {
        if (!await flushParameters()) throw new Error("请先保存运行参数。");
        const fields = await call("details");
        character.textContent = fields.character ? `培养角色 · ${fields.character}` : "沿用原设培养位";
        gameCode.value = fields.gamePresetCode || "";
        setBusy(false);
        name.focus();
      } catch (failure) {
        error.textContent = errorText(failure);
        error.hidden = false;
        setBusy(false);
        submit.disabled = true;
      }
    }
    if (kind === "export") {
      try {
        code.value = (await call("export", { id: item.id })).code;
      } catch (failure) {
        error.textContent = errorText(failure);
        error.hidden = false;
      } finally {
        setBusy(false);
        submit.disabled = !code.value;
      }
    }
  }

  byId("profile-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    if (!dialog.open || !action || busy) return;
    const { kind, item, trigger } = action;
    status.classList.remove("is-error");
    error.hidden = true;
    setBusy(true);
    try {
      let result;
      if (kind === "export") {
        const copy = beginCopy(personalCopyStatus, trigger);
        try {
          await navigator.clipboard.writeText(code.value);
        } catch {
          code.focus();
          code.select();
          if (!document.execCommand("copy")) throw new Error("可按 Ctrl+C 复制已选中的设置码。");
        }
        finishCopy(copy, "友纪设置码已复制");
      } else {
        if (["save", "overwrite", "load", "recommended"].includes(kind)) {
          const saved = await flushParameters();
          if (!saved && kind !== "load") throw new Error("请先在运行参数页修正未保存的设置。");
        }
        if (kind === "save" || kind === "overwrite") {
          result = await call("save", {
            ...(item && { id: item.id, confirmed: true }),
            name: item?.name ?? name.value.trim(),
            useActiveSettings: true,
            details: { gamePresetCode: gameCode.value || null },
          });
        } else if (kind === "import") {
          result = await call("import", { code: code.value.trim() });
        } else if (kind === "rename") {
          result = await call("rename", { id: item.id, name: name.value.trim() });
        } else {
          result = await call(kind, { id: item.id, confirmed: true });
        }
        if (kind === "load" || kind === "recommended") await profileLoaded(kind, result.limit);
        status.textContent = result.message;
      }
      close();
      if (kind === "recommended") document.querySelector('.navigation [data-page="console"]').focus();
      if (result?.profiles) {
        profiles = result.profiles;
        if (kind === "save" || kind === "import") showPersonal(true);
        render();
        const changed = [...list.children].find(row => row.dataset.profileId === String(result.selected));
        (changed?.querySelector("button") || save).focus();
      }
    } catch (failure) {
      error.textContent = errorText(failure);
      error.hidden = false;
    } finally {
      setBusy(false);
    }
  });

  cancel.addEventListener("click", close);
  dialog.addEventListener("cancel", (event) => {
    event.preventDefault();
    if (!busy) close();
  });
  recommendedTab.addEventListener("click", () => showPersonal(false));
  personalTab.addEventListener("click", () => showPersonal(true));
  filter.addEventListener("input", () => { if (recommendations) renderRecommendations(); });
  recover.addEventListener("click", () => {
    if (!recommendations) {
      void loadRecommendations();
      return;
    }
    filter.value = "";
    renderRecommendations();
    filter.focus();
  });
  save.addEventListener("click", () => void open("save"));
  importCode.addEventListener("click", () => void open("import"));

  async function refreshProfiles() {
    if (loading || dialog.open) return;
    loading = true;
    save.disabled = true;
    importCode.disabled = true;
    for (const button of list.querySelectorAll("button")) button.disabled = true;
    status.classList.remove("is-error");
    status.textContent = "正在读取方案…";
    void loadRecommendations();
    try {
      profiles = await call("list");
      status.textContent = "";
      render();
    } catch (failure) {
      list.replaceChildren();
      status.textContent = errorText(failure);
    } finally {
      loading = false;
      save.disabled = false;
      importCode.disabled = false;
    }
  }

  return { refresh: refreshProfiles, clearCopyFeedback };
}
