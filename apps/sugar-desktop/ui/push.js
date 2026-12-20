export function bindPush(byId, invoke) {
  const panel = byId("push-panel");
  const token = byId("push-token");
  const state = byId("push-state");
  const status = byId("push-status");
  const fields = byId("push-fields");
  const test = byId("push-test");
  const keys = ["enabled", "saved", "complete", "takeover"];
  const check = key => byId("push-" + key);
  let stored;
  let busy = false;

  function feedback(message, error = false) {
    status.textContent = message;
    status.classList.toggle("is-error", error);
  }

  function optionsChanged() {
    return keys.some(key => check(key).checked !== stored.options[key]);
  }

  function renderForm() {
    const enabled = check("enabled").checked;
    fields.hidden = !enabled;
    const active = stored.options.enabled;
    state.textContent = active ? "已启用" : enabled ? "尚未启用" : "已关闭";
    state.classList.toggle("good", active);
    state.classList.toggle("neutral", !active);
    test.textContent = token.value.trim() || optionsChanged() ? "保存并发送测试消息" : "发送测试消息";
  }

  function render(view) {
    stored = view;
    for (const key of keys) check(key).checked = view.options[key];
    byId("push-credential").hidden = !view.hasToken;
    token.value = "";
    token.placeholder = view.hasToken ? "已保存，留空沿用" : "填写 PushPlus 消息 Token";
    renderForm();
  }

  async function update(action) {
    if (busy) return;
    if ((action === "save" || action === "test") && !token.value.trim() && !stored.hasToken) {
      feedback("请填写 PushPlus 消息 Token。", true);
      token.focus();
      return;
    }
    busy = panel.disabled = true;
    feedback("");
    try {
      if (action === "load") {
        render(await invoke("push_settings"));
        return;
      }
      const forget = action === "forget";
      const options = forget || action === "disable"
        ? { ...stored.options, enabled: false }
        : Object.fromEntries(keys.map(key => [key, check(key).checked]));
      if (action !== "test" || token.value.trim() || optionsChanged()) {
        render(await invoke("push_save", { options, token: options.enabled ? token.value : "", forget }));
      }
      if (action === "test") {
        feedback("正在提交测试消息…");
        await invoke("push_test");
        feedback("推送请求已提交");
      } else {
        feedback(forget ? "凭据已清除，推送已关闭。" : options.enabled ? "推送设置已保存。" : "推送已关闭。");
      }
    } catch (error) {
      if (stored && !check("enabled").checked) render(stored);
      if (!stored) state.textContent = "读取失败";
      feedback(typeof error === "string" ? error : "推送设置暂不可用", true);
    } finally {
      busy = false;
      panel.disabled = !stored;
    }
  }

  check("enabled").onchange = () => {
    renderForm();
    if (check("enabled").checked) feedback("保存推送设置后启用。");
    else if (stored.options.enabled) void update("disable");
    else {
      render(stored);
      feedback("");
    }
  };
  fields.oninput = () => {
    renderForm();
    feedback(token.value.trim() || optionsChanged() ? "修改尚未保存。" : "");
  };
  for (const action of ["save", "test", "forget"]) {
    byId("push-" + action).onclick = () => void update(action);
  }
  return () => stored ? undefined : update("load");
}
