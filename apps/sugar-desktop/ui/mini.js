import { clock } from "./battle.js";

const el = id => document.getElementById(id);
const panel = el("mini");
const text = (id, value) => {
  if (el(id).textContent !== value) el(id).textContent = value;
};

function duration(ms) {
  const value = clock(ms ?? 0);
  return value.length === 5 ? "00:" + value : value.padStart(8, "0");
}

export function renderClocks({ run, stop, task, cultivation, action, stateName, style, chooseCultivation, deviceLabel = "" }, pill, art) {
  const elapsed = duration(run?.elapsedMs);
  text("run-elapsed", elapsed);
  text("round-elapsed", duration(run?.roundElapsedMs));
  if (panel.hidden) return;

  pill(el("mini-state"), stateName, style);
  text("mini-elapsed", elapsed);
  const sortie = task?.mode === "sortie";
  const assist = task?.mode === "assist";
  const standalone = assist || sortie;
  const { title, portrait, character, position, map, required } = cultivation;
  const context = standalone ? "" : [character && position, map].filter(Boolean).join(" · ");
  art.renderAvatar(el("mini-avatar"), standalone ? null : portrait);
  text("mini-character", title);
  text("mini-map", context);
  el("mini-map").title = context;
  el("mini-map").hidden = !context;
  text("mini-device", deviceLabel);
  el("mini-device").title = deviceLabel;
  el("mini-device").hidden = !deviceLabel;
  el("mini-count").hidden = standalone;
  el("mini-required").hidden = standalone || !required.total || !!stop.miniText;
  const goalText = run ? (required.done == null ? "必达待核实" : `必达 ${required.done}/${required.total}`) : `必达 ${required.total} 项`;
  text("mini-required", goalText);
  const alert = run?.pause || run?.error;
  text("mini-action", alert || action);
  panel.classList.toggle("attention", !!alert);

  el("mini-choose-cultivation").hidden = !chooseCultivation;
  text("mini-count", `达标 ${run?.qualifiedSaves ?? 0} 份`);
  const label = stop.miniText || stop.text;
  el("mini-limit").hidden = !label;
  text("mini-limit", label);
  const bar = el("mini-bar");
  bar.hidden = !stop.total || stop.count == null;
  if (!bar.hidden) {
    bar.max = stop.total;
    bar.value = stop.count;
  }
}

const positionKey = "sugar.mini.position";
export async function rememberMiniPosition() {
  if (panel.hidden) return;
  try {
    const { x, y } = await window.__TAURI__.window.getCurrentWindow().outerPosition();
    localStorage.setItem(positionKey, JSON.stringify({ x, y }));
  } catch { /* Position is optional, including during shutdown. */ }
}

// Positions use physical desktop coordinates, including negative monitor origins.
async function place(win, size, point, compact) {
  const { window: api, dpi } = window.__TAURI__;
  const monitors = await api.availableMonitors();
  const monitor = monitors.find(({ position: p, size: s }) =>
    point.x >= p.x && point.x < p.x + s.width && point.y >= p.y && point.y < p.y + s.height);
  const screen = monitor || await api.currentMonitor() || monitors[0];
  if (screen) {
    const { position: p, size: s } = screen.workArea;
    const fit = (v, min, available, length) =>
      Math.max(min, Math.min(v, min + available - Math.ceil(length * screen.scaleFactor)));
    const x = fit(point.x, p.x, s.width, size.width);
    const y = fit(point.y, p.y, s.height, size.height);
    // Keep the exact original window bounds if its monitor is still present.
    const target = !compact && monitor ? point : { x, y };
    await win.setPosition(new dpi.PhysicalPosition(target.x, target.y));
  }
  await win.setSize(size);
}

export function bindMini(refresh, report) {
  const api = window.__TAURI__;
  const win = api?.window?.getCurrentWindow();
  const open = el("mini-open"), expand = el("mini-expand"), pin = el("mini-pin");
  open.disabled = !win;
  if (!win) return;
  const { LogicalSize } = api.dpi;
  const controls = document.querySelector(".run-controls");
  const workspace = document.querySelector(".workspace");
  let normal, changing = false;

  function show(compact, focusCultivation = false) {
    workspace.hidden = compact;
    panel.hidden = !compact;
    (compact ? el("mini-footer") : document.querySelector(".top-controls")).append(controls);
    refresh();
    const choices = el("cultivation-choice");
    const firstChoice = focusCultivation && !choices.closest("[hidden]")
      && choices.querySelector("button:enabled");
    if (firstChoice) {
      firstChoice.scrollIntoView({ block: "nearest" });
      firstChoice.focus({ preventScroll: true });
    } else {
      (compact ? expand : open).focus({ preventScroll: true });
    }
  }

  async function restore(focusCultivation = false) {
    await win.setAlwaysOnTop(false);
    await win.setResizable(true);
    await win.setDecorations(true);
    await win.setMinSize(new LogicalSize(800, 600));
    await place(win, normal.size, normal.position, false);
    if (normal.maximized) await win.maximize();
    show(false, focusCultivation);
  }

  async function toggle(focusCultivation = false) {
    if (changing) return;
    changing = true;
    try {
      if (!panel.hidden) {
        await rememberMiniPosition();
        await restore(focusCultivation);
        return;
      }
      const maximized = await win.isMaximized();
      if (maximized) await win.unmaximize();
      const position = await win.outerPosition();
      const size = (await win.innerSize()).toLogical(await win.scaleFactor());
      normal = { position, size, maximized };
      try {
        let last = position;
        try {
          const saved = JSON.parse(localStorage.getItem(positionKey));
          if (Number.isFinite(saved?.x) && Number.isFinite(saved?.y)) last = saved;
        } catch { /* Fall back to the current monitor. */ }
        await win.setMinSize(null);
        await win.setResizable(false);
        await win.setDecorations(false);
        await place(win, new LogicalSize(368, 186), last, true);
        if (pin.ariaPressed === "true") await win.setAlwaysOnTop(true);
        show(true);
      } catch (error) {
        await restore();
        throw error;
      }
    } catch (error) {
      report(error);
    } finally {
      changing = false;
    }
  }

  open.onclick = expand.onclick = () => void toggle();
  el("mini-choose-cultivation").onclick = () => void toggle(true);
  pin.onclick = async () => {
    if (changing) return;
    const pinned = pin.ariaPressed !== "true";
    pin.disabled = true;
    try {
      await win.setAlwaysOnTop(pinned);
      pin.ariaPressed = String(pinned);
      pin.title = pinned ? "取消置顶" : "置顶";
    } catch (error) {
      report(error);
    } finally {
      pin.disabled = false;
    }
  };
  panel.ondblclick = event => {
    if (!event.target.closest("button")) void toggle();
  };
  let origin;
  panel.onmousedown = event => {
    origin = event.button === 0 && !event.target.closest("button") ? event : null;
  };
  panel.onmousemove = event => {
    if (!origin || event.buttons !== 1 || changing) return;
    if (Math.hypot(event.clientX - origin.clientX, event.clientY - origin.clientY) < 4) return;
    origin = null;
    void win.startDragging().catch(report);
  };
}
