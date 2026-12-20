const positions = ["左侧", "中间", "右侧"];
const slots = ["left", "middle", "right"];
const actors = ["上位", "中位", "下位"];

function button(label, onClick) {
  const node = document.createElement("button");
  node.className = "btn";
  node.type = "button";
  node.textContent = label;
  node.addEventListener("click", onClick);
  return node;
}

export function bindFormation({ host, dialog, roster, options, legacyActor, preview, save, avatar }) {
  const byId = (id) => document.getElementById(id);
  const summary = byId("formation-settings-summary");
  const edit = byId("formation-edit");
  const grid = byId("formation-members");
  const picker = byId("formation-picker");
  const search = byId("formation-search");
  const choices = byId("formation-choices");
  const order = byId("formation-order");
  const notice = byId("formation-notice");
  const hint = byId("formation-hint");
  const apply = byId("formation-apply");
  const people = new Map((roster || []).map(person => [person.name, person]));
  let members, target, choosing, renderId = 0;

  function current() {
    if (options.formationMembers?.some(Boolean)) return options.formationMembers.slice();
    const known = [null, null, null];
    const slot = slots.indexOf(options.formationSlot);
    if (slot >= 0) known[slot] = options.autoCharacter || null;
    return known;
  }

  function describe(team, member, ranked = null) {
    if (!member) return "按原有设置使用该培养位";
    const position = team.indexOf(member);
    if (position < 0) return "待定位 · 请登记游戏编队位置";
    const rank = ranked?.indexOf(member) ?? -1;
    return `编队${positions[position]}${rank < 0 ? " · 待定位" : ` → 预计培养${actors[rank]}`}`;
  }

  async function renderOrder(team, member, output) {
    const revision = ++renderId;
    let ranked = null;
    if (team.every(Boolean)) {
      try {
        ranked = await preview(team);
      } catch {
        // The stored formation remains editable if the preview is unavailable.
      }
    }
    if (revision !== renderId) return;
    if (output === order && ranked) {
      output.textContent = `预计局内顺序 · ${ranked.join(" → ")}`;
    } else if (output === order && member && !team.includes(member)) {
      output.textContent = "";
    } else {
      output.textContent = describe(team, member, ranked);
    }
  }

  function renderSummary() {
    const team = current();
    const member = options.autoCharacter;
    byId("formation-settings-name").textContent = member || "培养" + actors[legacyActor()];
    byId("formation-settings-avatar").replaceChildren(avatar(member));
    byId("formation-settings-portraits").replaceChildren(...(team.some(Boolean) ? team.map((name, index) => {
      const item = document.createElement("span");
      item.className = "settings-party-member";
      item.classList.toggle("is-target", Boolean(name && name === member));
      item.title = positions[index] + " · " + (name || "未登记");
      item.append(avatar(name), name || "未登记");
      return item;
    }) : []));
    summary.textContent = describe(team, options.autoCharacter);
    void renderOrder(team, options.autoCharacter, summary);
  }

  function renderChoices() {
    const query = search.value.trim().toLowerCase().split(/\s+/);
    const matches = [...people.values()].filter(person => {
      const keywords = [person.name, person.job, ...person.aliases].join(" ").toLowerCase();
      return query.every(word => keywords.includes(word));
    });
    choices.replaceChildren(...matches.map(person => {
      const existing = members.indexOf(person.name);
      const detail = existing >= 0 && existing !== choosing ? ` · 与${positions[existing]}互换` : "";
      const option = button(`${person.name} · ${person.job}${detail}`, () => {
        const index = choosing;
        if (existing >= 0 && existing !== index) members[existing] = members[index];
        members[index] = person.name;
        closePicker();
        grid.querySelectorAll(".formation-member-name")[index].focus();
      });
      option.classList.add("formation-option");
      option.prepend(avatar(person.name));
      option.dataset.member = person.name;
      option.setAttribute("aria-pressed", String(existing === choosing));
      return option;
    }));
    if (!matches.length) choices.textContent = "没有符合条件的主战员";
  }

  function openPicker(index) {
    choosing = index;
    picker.hidden = false;
    grid.hidden = true;
    byId("formation-picker-title").textContent = `选择${positions[index]}主战员`;
    search.value = "";
    renderChoices();
    search.focus();
  }

  function closePicker() {
    picker.hidden = true;
    grid.hidden = false;
    render();
  }

  function render() {
    grid.replaceChildren(...members.map((member, index) => {
      const row = document.createElement("section");
      row.className = "formation-member";
      const selected = Boolean(member) && member === target;
      row.classList.toggle("is-target", selected);
      const heading = document.createElement("strong");
      heading.textContent = positions[index];
      const select = button(member || "未登记", () => openPicker(index));
      select.classList.add("formation-member-name");
      select.prepend(avatar(member));
      select.setAttribute("aria-label", `${positions[index]} · ${member || "未登记"} · 换人`);
      const job = document.createElement("span");
      job.textContent = people.get(member)?.job || "";
      const change = button(member ? "换人" : "登记主战员", () => openPicker(index));
      const cultivate = button(selected ? "✓ 培养目标" : "选为培养目标", () => {
        target = member;
        render();
        grid.querySelectorAll(".formation-cultivate")[index].focus();
      });
      cultivate.classList.add("formation-cultivate");
      cultivate.setAttribute("aria-pressed", String(selected));
      cultivate.disabled = !member;
      const actions = document.createElement("div");
      actions.className = "formation-member-actions";
      actions.append(change);
      if (member) actions.append(button("移除", () => {
        members[index] = null;
        render();
        grid.querySelectorAll(".formation-member-name")[index].focus();
      }));
      row.append(heading, select, job, cultivate, actions);
      return row;
    }));
    const missing = target && !members.includes(target);
    apply.disabled = !target && members.some(Boolean);
    let warning = "";
    if (apply.disabled) {
      warning = "请从已登记的角色中选择培养目标。";
    } else if (missing) {
      warning = current().includes(target)
        ? "原培养角色已离队，请从当前三人中重新选择。"
        : `请将${target}登记到游戏里对应的一格。`;
    }
    notice.textContent = warning;
    hint.hidden = Boolean(warning);
    void renderOrder(members.slice(), target, order);
  }

  function open() {
    if (dialog.open || host.closest("[hidden]")) return;
    members = current();
    target = options.autoCharacter || null;
    closePicker();
    dialog.showModal();
    grid.querySelector("button")?.focus();
  }

  edit.addEventListener("click", open);
  search.addEventListener("input", renderChoices);
  byId("formation-picker-back").addEventListener("click", () => {
    closePicker();
    grid.querySelectorAll(".formation-member-name")[choosing].focus();
  });
  byId("formation-cancel").addEventListener("click", () => dialog.close());
  dialog.addEventListener("cancel", (event) => {
    if (picker.hidden) return;
    event.preventDefault();
    byId("formation-picker-back").click();
  });
  dialog.addEventListener("close", () => {
    renderSummary();
    edit.focus();
  });
  apply.addEventListener("click", () => {
    if (members.some(Boolean)) options.formationMembers = members.slice();
    else delete options.formationMembers;
    if (target) options.autoCharacter = target;
    else delete options.autoCharacter;
    const index = target ? members.indexOf(target) : -1;
    if (index >= 0) options.formationSlot = slots[index];
    else delete options.formationSlot;
    save();
    dialog.close();
  });
  renderSummary();
  return open;
}
