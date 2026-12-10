export function bindDiagnosticRecords(invoke, errorText) {
  const byId = (id) => document.getElementById(id);
  const dialog = byId("diagnostic-records");
  const list = byId("diagnostic-list");
  const listStatus = byId("diagnostic-list-status");
  const layout = byId("diagnostic-layout");
  const image = byId("diagnostic-image");
  const imageStatus = byId("diagnostic-image-status");
  const frameControls = byId("diagnostic-frame-controls");
  const previous = byId("diagnostic-previous");
  const next = byId("diagnostic-next");
  const exportButton = byId("diagnostic-export");
  const exportStatus = byId("diagnostic-export-status");
  const time = new Intl.DateTimeFormat("zh-CN", { timeStyle: "medium", dateStyle: "short", hour12: false });
  const timestamp = (value) => Number.isFinite(value) && value > 0 ? time.format(value) : "—";
  let records = [];
  let currentId;
  let index = 0;
  let request = 0;
  let timer;
  let loading = false;
  let refreshPending = false;
  let exporting = false;

  async function showFrame(record) {
    const expectedRequest = ++request;
    image.removeAttribute("src");
    image.hidden = true;
    imageStatus.hidden = false;
    frameControls.hidden = record.imageCount < 2;
    previous.disabled = index === 0;
    next.disabled = index + 1 >= record.imageCount;
    byId("diagnostic-image-number").textContent = `${index + 1} / ${record.imageCount}`;
    imageStatus.textContent = record.imageCount ? "正在读取截图…" : "这条记录只有运行日志。";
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
    } catch (error) {
      if (dialog.open && expectedRequest === request) imageStatus.textContent = errorText(error);
    }
  }

  function select(record, loadFrame) {
    currentId = record.id;
    for (const button of list.querySelectorAll("button")) {
      if (button.dataset.id === currentId) button.setAttribute("aria-current", "true");
      else button.removeAttribute("aria-current");
    }
    byId("diagnostic-case-title").textContent = record.title;
    byId("diagnostic-case-meta").textContent = `出现 ${record.count} 次 · 首次 ${timestamp(record.firstAt)} · 最近 ${timestamp(record.lastAt)}`;
    exportButton.disabled = exporting;
    if (loadFrame) {
      index = 0;
      exportStatus.hidden = true;
      void showFrame(record);
    }
  }

  async function refresh(retryFrame = false) {
    if (!dialog.open) return;
    if (loading) {
      refreshPending = true;
      return;
    }
    loading = true;
    if (!records.length) listStatus.textContent = "正在读取诊断记录…";
    try {
      const updated = await invoke("runtime_diagnostic_list");
      if (!dialog.open) return;
      const old = records.find((record) => record.id === currentId);
      records = updated;
      const focusId = list.contains(document.activeElement) ? document.activeElement.dataset.id : null;
      const buttons = records.map((record) => {
        const item = document.createElement("li");
        const button = document.createElement("button");
        const title = document.createElement("strong");
        const meta = document.createElement("span");
        button.type = "button";
        button.dataset.id = record.id;
        title.textContent = record.title;
        meta.textContent = `${record.count} 次 · ${timestamp(record.lastAt)}`;
        button.append(title, meta);
        button.addEventListener("click", () => select(record, currentId !== record.id));
        item.append(button);
        return item;
      });
      list.replaceChildren(...buttons);
      layout.hidden = !records.length;
      listStatus.hidden = !!records.length;
      if (records.length) {
        const record = records.find((entry) => entry.id === currentId) || records[0];
        select(record, currentId !== record.id || old?.imageCount !== record.imageCount || (retryFrame && image.hidden && record.imageCount > 0));
        if (focusId) [...list.querySelectorAll("button")].find((button) => button.dataset.id === focusId)?.focus({ preventScroll: true });
      } else {
        currentId = undefined;
        listStatus.textContent = "暂无自动诊断记录。";
      }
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

  byId("open-diagnostic-records").addEventListener("click", () => {
    if (!dialog.open) {
      dialog.showModal();
      void refresh();
    }
  });
  byId("diagnostic-refresh").addEventListener("click", () => void refresh(true));
  dialog.addEventListener("close", () => {
    ++request;
    currentId = undefined;
    image.removeAttribute("src");
    image.hidden = true;
    exportStatus.hidden = true;
  });
  previous.addEventListener("click", () => changeFrame(-1));
  next.addEventListener("click", () => changeFrame(1));
  exportButton.addEventListener("click", async () => {
    if (!currentId || exporting) return;
    const id = currentId;
    exporting = true;
    exportButton.disabled = true;
    exportStatus.textContent = "正在导出…";
    exportStatus.hidden = false;
    try {
      const { path } = await invoke("runtime_diagnostic_export", { id });
      if (dialog.open && currentId === id) exportStatus.textContent = `已导出到 ${path}`;
    } catch (error) {
      if (dialog.open && currentId === id) exportStatus.textContent = `导出失败。${errorText(error)}`;
    } finally {
      exporting = false;
      exportButton.disabled = false;
    }
  });
  return scheduleRefresh;
}
