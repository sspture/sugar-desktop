const rarityStyles = new Map([["神话", "mythic"], ["传说", "legend"], ["稀有", "rare"]]);

export function catalogArt(invoke) {
  const groups = new Map();

  function draw(container, group, key, className, fallback) {
    if (!groups.has(group)) {
      groups.set(group, invoke("settings_action", { action: "ui_preview_icons", payload: group })
        .catch(() => ({})));
    }
    void groups.get(group).then(icons => {
      const source = icons?.[key];
      if (typeof source !== "string") return;
      const format = source.startsWith("iVBORw0KGgo") ? "png" : source.startsWith("UklGR") ? "webp" : null;
      if (!format) return;
      const image = document.createElement("img");
      image.className = className;
      image.alt = "";
      image.decoding = "async";
      image.loading = "lazy";
      if (fallback) image.addEventListener("load", () => { fallback.hidden = true; }, { once: true });
      image.addEventListener("error", () => image.remove(), { once: true });
      image.src = `data:image/${format};base64,${source}`;
      container.append(image);
    });
  }

  function avatar(name) {
    const portrait = document.createElement("span");
    portrait.className = "catalog-avatar";
    portrait.setAttribute("aria-hidden", "true");
    const letter = document.createElement("span");
    letter.textContent = name ? Array.from(name)[0] : "—";
    portrait.append(letter);
    if (name) draw(portrait, "character", name, "catalog-portrait", letter);
    return portrait;
  }

  function renderAvatar(container, name) {
    const character = name || "";
    if (container.dataset.character === character) return;
    container.dataset.character = character;
    container.hidden = !character;
    container.replaceChildren(...(character ? [avatar(character)] : []));
  }

  function equipment(slot, item, showRarity = true) {
    const label = document.createElement("span");
    label.className = "catalog-entry";
    const icon = document.createElement("span");
    const rarity = rarityStyles.get(item.rarity);
    icon.className = `catalog-gear-icon ${rarity || "neutral"}`;
    icon.setAttribute("aria-hidden", "true");
    if (rarity) draw(icon, "rarity", item.rarity, "catalog-gear-background");
    draw(icon, slot, item.id, "catalog-gear-art");
    const text = document.createElement("span");
    text.textContent = item.name;
    label.append(icon, text);
    if (showRarity) {
      const quality = document.createElement("small");
      quality.className = "catalog-rarity";
      quality.textContent = rarity ? item.rarity : "品质未知";
      label.append(quality);
    }
    return label;
  }

  function equipmentSummary(items, separator) {
    const summary = document.createElement("span");
    summary.className = "catalog-summary";
    items.forEach((item, index) => {
      if (index) summary.append(separator);
      summary.append(equipment(item.slot, item, false));
    });
    return summary;
  }

  return { avatar, renderAvatar, equipment, equipmentSummary };
}
