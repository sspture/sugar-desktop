export function bindDiagnosticRecords({ invoke, errorText, prepareLogClear, announce, refreshStatistics }) {
  const byId = (id) => document.getElementById(id);
  const dialog = byId("diagnostic-records");
  const list = byId("diagnostic-list");
  const listStatus = byId("diagnostic-list-status");
  const layout = byId("diagnostic-layout");
  const evidence = byId("diagnostic-evidence");
  const unavailable = byId("diagnostic-unavailable");
  const image = byId("diagnostic-image");
  const imageStatus = byId("diagnostic-image-status");
  const frameControls = byId("diagnostic-frame-controls");
  const technical = byId("diagnostic-technical");
  const screenshotRoles = { before: "异常前", intermediate: "中间画面", loopOtherSide: "往返画面", failure: "异常现场", after: "恢复后" };
  const previous = byId("diagnostic-previous");
  const next = byId("diagnostic-next");
  const exportButton = byId("diagnostic-export");
  const runExport = byId("diagnostic-run-export");
  const exportStatus = byId("diagnostic-export-status");
  const path = byId("diagnostic-path");
  const copyButton = byId("copy-diagnostic-path");
  const logExport = byId("log-export");
  const logClear = byId("log-clear");
  const confirmClear = byId("log-clear-dialog");
  const samples = byId("scope-collection");
  const category = byId("collection-category");
  const toggle = byId("collection-toggle");
  const time = new Intl.DateTimeFormat("zh-CN", { timeStyle: "medium", dateStyle: "short", hour12: false });
  const outcomeTones = {
    "已恢复原局": "outcome-good",
    "已重新开局": "outcome-good",
    "重启游戏后已恢复刷档": "outcome-good",
    "已暂停，等待接管": "outcome-warn",
  };
  const outcomeText = (record) => record.summary?.recovering ? "恢复结果待核实" : record.recoveryOutcome || "";
  const timestamp = (value) => Number.isFinite(value) && value > 0 && value <= 8.64e15 ? time.format(value) : "—";
  let entries = [];
  let records = [];
  let currentId; // Undefined on entry, null after the selected record was lost.
  let linkedId;
  let index = 0;
  let request = 0;
  let timer;
  let loading = false;
  let revision = 0;
  let refreshPending = false;
  let working = false;
  let settingCollection = false;
  let frameDetails = null;

  function renderDetails(record) {
    byId("diagnostic-technical-text").textContent = JSON.stringify(
      { ...record.summary?.technical, screenshot: frameDetails }, null, 2,
    );
  }

  function labelScreenshot(record) {
    if (!record.imageCount) return;
    const roles = Object.entries(record.summary?.roles || {})
      .filter(([role, item]) => screenshotRoles[role] && item?.index === index)
      .map(([role]) => screenshotRoles[role]);
    const label = roles.join(" / ");
    byId("diagnostic-image-number").textContent = [label, `${index + 1} / ${record.imageCount}`].filter(Boolean).join(" · ");
    image.alt = label || (samples.checked ? "采集原图" : "故障诊断原图");
  }

  function feedback(message, file = "", error = false) {
    byId("diagnostic-result").textContent = message;
    path.textContent = file;
    exportStatus.classList.toggle("is-error", error);
    copyButton.hidden = !file;
    copyButton.textContent = "复制路径";
    exportStatus.hidden = false;
    if (dialog.open) exportStatus.scrollIntoView({ block: "nearest" });
    else announce([message, file].filter(Boolean).join(" "), error);
  }

  async function runFileAction(command, args) {
    if (working) return;
    const clearing = command === "runtime_log_clear";
    const subject = args?.id ? byId("diagnostic-case-title").textContent : "";
    const exportLabel = command === "runtime_diagnostic_run_export" ? "该次运行" : subject ? "" : "全部日志";
    const clearScreenLog = clearing && args.scope.logs ? prepareLogClear() : null;
    working = true;
    logExport.disabled = logClear.disabled = exportButton.disabled = runExport.disabled = true;
    feedback(clearing ? "正在清理记录…" : "正在导出…");
    try {
      const result = await invoke(command, args);
      if (clearing) {
        if (result.logsCleared) clearScreenLog?.();
        revision++;
        await refresh(true);
        refreshStatistics();
        const failed = result.failures || [];
        const message = `已清理 ${result.removedFiles} 个文件。`;
        feedback(failed.length ? message + `${failed.length} 项失败。 ${failed[0]}` : message, "", !!failed.length);
      } else {
        feedback(["已导出", exportLabel, subject].filter(Boolean).join(" · "), result.path);
      }
    } catch (error) {
      feedback((clearing ? "清理失败。" : "导出失败。") + errorText(error), "", true);
    } finally {
      working = false;
      logExport.disabled = logClear.disabled = false;
      exportButton.disabled = runExport.disabled = !currentId;
    }
  }

  async function syncCollection(enabled) {
    if (settingCollection) return;
    settingCollection = true;
    toggle.disabled = true;
    try {
      const state = enabled == null
        ? await invoke("runtime_collection_status")
        : await invoke("runtime_collection_set", { enabled });
      toggle.setAttribute("aria-checked", String(state.enabled));
      toggle.textContent = state.enabled ? "暂停采集" : "开启采集";
      toggle.disabled = false;
    } catch (error) {
      feedback("采集状态未更新，请刷新后重试。" + errorText(error), "", true);
    } finally {
      settingCollection = false;
    }
  }

  async function showFrame(record) {
    const expectedRequest = ++request;
    image.removeAttribute("src");
    image.hidden = true;
    imageStatus.hidden = false;
    frameControls.hidden = !record.imageCount;
    previous.hidden = next.hidden = record.imageCount < 2;
    previous.disabled = index === 0;
    next.disabled = index + 1 >= record.imageCount;
    frameDetails = null;
    renderDetails(record);
    labelScreenshot(record);
    imageStatus.textContent = record.imageCount ? "正在读取截图…" : "这条记录没有现场截图。";
    if (!record.imageCount) return;
    try {
      const frame = await invoke("runtime_diagnostic_preview", { id: record.id, index });
      if (!dialog.open || expectedRequest !== request) return;
      if (!/^data:image\/png;base64,[a-zA-Z0-9+/=]+$/.test(frame?.image || "")) {
        throw new Error("无法读取诊断截图。");
      }
      image.src = frame.image;
      image.hidden = false;
      imageStatus.hidden = true;
      frameDetails = frame.details;
      if (technical.open) renderDetails(record);
    } catch (error) {
      if (dialog.open && expectedRequest === request) imageStatus.textContent = errorText(error);
    }
  }

  function select(record, loadFrame) {
    if (currentId !== record.id) {
      technical.open = false;
      if (!working) exportStatus.hidden = true;
      const failure = record.summary?.roles?.failure?.index;
      index = Number.isInteger(failure) && failure >= 0 && failure < record.imageCount ? failure : 0;
    } else {
      index = Math.min(index, Math.max(0, record.imageCount - 1));
    }
    currentId = record.id;
    unavailable.hidden = true;
    evidence.hidden = false;
    for (const button of list.querySelectorAll("button")) {
      if (button.dataset.id === currentId) button.setAttribute("aria-current", "true");
      else button.removeAttribute("aria-current");
    }
    const summary = record.summary;
    byId("diagnostic-case-title").textContent = summary?.problem || record.title;
    const times = [record.count > 1 ? `出现 ${record.count} 次` : "", record.count > 1 ? `最近 ${timestamp(record.lastAt)}` : timestamp(record.lastAt)];
    const first = record.count > 1 && record.firstAt !== record.lastAt ? `首次 ${timestamp(record.firstAt)}` : "";
    byId("diagnostic-case-meta").textContent = [...times, first].filter(Boolean).join(" · ");
    const context = byId("diagnostic-context");
    const cultivation = summary?.cultivation;
    context.textContent = [summary?.season, summary?.map, summary?.page, summary?.operation,
      cultivation?.character && `培养角色：${cultivation.character}`,
      cultivation?.formationSlot && `编队位置：${cultivation.formationSlot}`,
      cultivation?.position && `实际培养位：${cultivation.position}`,
      cultivation?.source && `定位依据：${cultivation.source}`,
    ].filter(Boolean).join(" · ");
    context.hidden = !context.textContent;
    byId("diagnostic-overview").hidden = !summary;
    const outcome = byId("diagnostic-outcome");
    const result = outcomeText(record);
    outcome.className = outcomeTones[result] || "";
    const label = result || "未记录恢复结果";
    if (outcome.textContent !== label) outcome.textContent = label;
    const attempts = summary?.attempts || [];
    byId("diagnostic-no-attempts").hidden = attempts.length > 0;
    byId("diagnostic-attempts").replaceChildren(...attempts.map(([label, count]) => {
      const step = document.createElement("li");
      step.textContent = count > 1 ? `${label} ×${count}` : label;
      return step;
    }));
    technical.hidden = !summary;
    if (technical.open) renderDetails(record);
    exportButton.disabled = working;
    runExport.hidden = !record.canExportRun;
    runExport.disabled = working;
    if (loadFrame) void showFrame(record);
    else labelScreenshot(record);
  }

  function visibleRecords() {
    if (!samples.checked) return entries.filter((record) => record.kind !== "collection");
    const collected = entries.filter((record) => record.kind === "collection");
    const kind = (record) => record.category || "其他";
    const options = [...new Set(collected.map(kind))].sort();
    const previous = category.value;
    category.replaceChildren(new Option("全部类别", ""), ...options.map((value) => new Option(value, value)));
    if (options.includes(previous)) category.value = previous;
    category.disabled = options.length === 0;
    const filtered = category.value ? collected.filter((record) => kind(record) === category.value) : collected;
    const pages = new Set(filtered.map((record) => record.pageId).filter(Number.isInteger));
    byId("collection-coverage").textContent = `共 ${filtered.length} 份 · 覆盖 ${pages.size} 个页面`;
    return filtered;
  }

  function renderRecords(retryFrame = false, targetId) {
    const old = records.find((record) => record.id === currentId);
    records = visibleRecords();
    const focusId = list.contains(document.activeElement) ? document.activeElement.dataset.id : null;
    const scrollTop = list.scrollTop;
    const buttons = records.map((record) => {
      const item = document.createElement("li");
      const button = document.createElement("button");
      const title = document.createElement("strong");
      const meta = document.createElement("span");
      button.type = "button";
      button.dataset.id = record.id;
      title.textContent = record.summary?.problem || record.title;
      button.append(title);
      if (samples.checked) {
        const label = document.createElement("span");
        label.textContent = [record.category || "其他", record.pageId == null ? "" : `第 ${record.pageId} 页`].filter(Boolean).join(" · ");
        button.append(label);
      } else {
        const outcome = outcomeText(record);
        if (outcome) {
          const label = document.createElement("span");
          label.className = outcomeTones[outcome] || "";
          label.textContent = outcome;
          button.append(label);
        }
      }
      meta.textContent = [record.count > 1 ? `${record.count} 次` : "", timestamp(record.lastAt)].filter(Boolean).join(" · ");
      button.append(meta);
      button.addEventListener("click", () => {
        select(record, currentId !== record.id);
        byId("diagnostic-case-title").scrollIntoView({ block: "nearest" });
      });
      item.append(button);
      return item;
    });
    list.replaceChildren(...buttons);
    const desiredId = targetId === undefined ? currentId : targetId;
    const record = desiredId === undefined ? records[0] : records.find((entry) => entry.id === desiredId);
    const lost = desiredId !== undefined && !record;
    list.hidden = !records.length;
    layout.hidden = !records.length && !lost;
    listStatus.hidden = !layout.hidden;
    listStatus.classList.remove("is-error");
    if (!record) {
      currentId = lost ? null : undefined;
      evidence.hidden = true;
      unavailable.hidden = !lost;
      exportButton.disabled = runExport.disabled = true;
      if (!working) exportStatus.hidden = true;
      frameDetails = null;
      technical.open = false;
      byId("diagnostic-technical-text").textContent = "";
      ++request;
      image.removeAttribute("src");
      image.hidden = true;
      if (!lost) {
        listStatus.textContent = samples.checked ? "暂无采集样本。开启采集后，保存的样本会出现在这里。"
          : "暂无自动留证。运行中保存的卡点现场和处理结果会出现在这里。";
      }
      return;
    }
    select(record, currentId !== record.id || old?.imageCount !== record.imageCount || (retryFrame && image.hidden && record.imageCount > 0));
    list.scrollTop = scrollTop;
    if (targetId !== undefined) {
      const selected = list.querySelector('[aria-current="true"]').getBoundingClientRect();
      const top = list.getBoundingClientRect().top + list.clientTop;
      const bottom = top + list.clientHeight;
      if (selected.top < top) list.scrollTop += selected.top - top;
      else if (selected.bottom > bottom) list.scrollTop += selected.bottom - bottom;
    }
    if (focusId) [...list.querySelectorAll("button")].find((button) => button.dataset.id === focusId)?.focus({ preventScroll: true });
  }

  async function refresh(retryFrame = false) {
    if (!dialog.open) return;
    if (loading) {
      refreshPending = true;
      return;
    }
    loading = true;
    const expected = revision;
    if (!records.length) {
      listStatus.classList.remove("is-error");
      listStatus.textContent = "正在读取诊断记录…";
    }
    try {
      const updated = await invoke("runtime_diagnostic_list");
      if (!dialog.open || expected !== revision) return;
      entries = updated;
      const targetId = linkedId;
      linkedId = undefined;
      if (targetId !== undefined) {
        const target = entries.find((entry) => entry.id === targetId);
        byId(target?.kind === "collection" ? "scope-collection" : "scope-diagnostics").checked = true;
        category.value = "";
        updateScope();
      }
      renderRecords(retryFrame, targetId);
    } catch (error) {
      if (dialog.open) {
        listStatus.hidden = false;
        listStatus.textContent = `读取诊断记录失败。${errorText(error)}`;
      }
    } finally {
      loading = false;
      if (refreshPending) {
        refreshPending = false;
        scheduleRefresh();
      }
    }
  }

  function scheduleRefresh() {
    if (!dialog.open || timer !== undefined) return;
    timer = window.setTimeout(() => {
      timer = undefined;
      void refresh();
    }, 250);
  }

  function changeFrame(delta) {
    const record = records.find((entry) => entry.id === currentId);
    if (!record || index + delta < 0 || index + delta >= record.imageCount) return;
    index += delta;
    void showFrame(record);
  }

  function openRecords(id) {
    if (dialog.open) return;
    ++request;
    ++revision;
    linkedId = id;
    currentId = undefined;
    layout.hidden = true;
    listStatus.hidden = false;
    listStatus.classList.remove("is-error");
    listStatus.textContent = id ? "正在定位对应现场…" : "正在读取诊断记录…";
    dialog.showModal();
    void refresh();
    if (!id && samples.checked) void syncCollection();
  }

  function updateScope() {
    byId("collection-tools").hidden = byId("collection-note").hidden = !samples.checked;
    exportButton.textContent = samples.checked ? "导出这份样本" : "导出这次诊断";
    list.setAttribute("aria-label", samples.checked ? "采集样本列表" : "自动留证记录");
    if (samples.checked) void syncCollection();
  }

  byId("open-diagnostic-records").addEventListener("click", () => openRecords());
  byId("diagnostic-refresh").addEventListener("click", () => {
    void refresh(true);
    if (samples.checked) void syncCollection();
  });
  byId("diagnostic-scope").addEventListener("change", () => {
    linkedId = undefined;
    if (currentId !== null) currentId = undefined;
    updateScope();
    renderRecords();
  });
  category.addEventListener("change", () => {
    const active = records.find((record) => record.id === currentId);
    if (active && category.value && (active.category || "其他") !== category.value) currentId = undefined;
    renderRecords();
  });
  toggle.addEventListener("click", () => void syncCollection(toggle.getAttribute("aria-checked") !== "true"));
  dialog.addEventListener("close", () => {
    if (dialog.open) return;
    image.removeAttribute("src");
    image.hidden = true;
    if (!working) exportStatus.hidden = true;
  });
  previous.addEventListener("click", () => changeFrame(-1));
  next.addEventListener("click", () => changeFrame(1));
  technical.addEventListener("toggle", () => {
    const record = records.find((entry) => entry.id === currentId);
    if (record && technical.open) renderDetails(record);
  });
  exportButton.addEventListener("click", () => {
    if (currentId) void runFileAction("runtime_diagnostic_export", { id: currentId });
  });
  runExport.addEventListener("click", () => {
    if (currentId) void runFileAction("runtime_diagnostic_run_export", { id: currentId });
  });
  logExport.addEventListener("click", () => void runFileAction("runtime_log_export"));
  const options = [...confirmClear.querySelectorAll("input")];
  logClear.addEventListener("click", () => {
    for (const option of options) option.checked = option.defaultChecked;
    byId("log-clear-confirm").disabled = false;
    confirmClear.showModal();
  });
  confirmClear.onchange = () => {
    byId("log-clear-confirm").disabled = !options.some(option => option.checked);
  };
  byId("log-clear-confirm").addEventListener("click", () => {
    if (!confirmClear.open) return;
    confirmClear.close();
    const scope = Object.fromEntries(options.map(option => [option.name, option.checked]));
    void runFileAction("runtime_log_clear", { scope });
  });
  copyButton.addEventListener("click", async () => {
    const file = path.textContent;
    try {
      await navigator.clipboard.writeText(file);
      if (path.textContent === file) copyButton.textContent = "已复制";
    } catch {
      if (!dialog.open || path.textContent !== file) return;
      window.getSelection().selectAllChildren(path);
      copyButton.textContent = "请按 Ctrl+C 复制";
    }
  });
  return { openRecords, scheduleRefresh };
}
