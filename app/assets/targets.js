"use strict";

// Nightlord target picker (issue #41). Loaded after app.js and reuses its
// helpers. The choice lives in this page only (T.selected); it re-scores the
// Damage builds and is ignored by the other objectives.

const T = {
  list: [],          // /api/targets .targets
  selected: "",      // target id, "" for none
  open: false,       // the card picker is shown
};

const TARGET_OFF_TITLE = "Targets re-score Damage builds only. Switch to the Damage tab to pick one.";
const MINUS = "\u2212";
const DAMAGE_LABELS = {
  standard: "Standard", slash: "Slash", strike: "Strike", pierce: "Pierce",
  magic: "Magic", fire: "Fire", lightning: "Lightning", holy: "Holy",
};
const STATUS_LABELS = {
  poison: "Poison", rot: "Rot", bleed: "Bleed", frostbite: "Frostbite", sleep: "Sleep", madness: "Madness",
};
const mobileTargets = window.matchMedia("(max-width: 700px)");

function targetActive() {
  return S.objective === "damage";
}

// Query suffix of /api/builds.
function targetQuery() {
  return T.selected && targetActive() ? `&target=${encodeURIComponent(T.selected)}` : "";
}

function targetById(id) {
  return T.list.find((t) => t.id === id) || null;
}

function targetName(t) {
  return t.phase ? `${t.name} \u00b7 Phase ${t.phase}` : t.name;
}

function weakText(t) {
  return t.weakness.join(" / ");
}

function pct(v) {
  if (!v) return "\u2013";
  const n = Math.abs(v);
  const txt = Number.isInteger(n) ? String(n) : n.toFixed(1);
  return `${v > 0 ? "+" : MINUS}${txt}%`;
}

function targetOptionText(t) {
  if (mobileTargets.matches) {
    return `Target: ${targetName(t)}${t.weakness.length ? ` \u00b7 Weak to ${weakText(t)}` : ""}`;
  }
  return `${targetName(t)} \u00b7 ${t.subtitle}`;
}

// A "Weak to X" pill.
function weakPill(label, text) {
  return el("span", { class: "weak-chip" }, [el("span", { class: "weak-label", text: label }), el("b", { text })]);
}

function targetChip(build) {
  const t = build && build.target ? targetById(build.target) : null;
  return t ? el("span", { class: "target-chip", text: `Optimized for ${targetName(t)}` }) : null;
}

// The modifiers a card lists: the four strongest, boosts first.
function cardModifiers(t) {
  const rows = Object.keys(DAMAGE_LABELS).map((k) => [k, t.damage[k] || 0]).filter(([, v]) => v !== 0);
  rows.sort((a, b) => Math.abs(b[1]) - Math.abs(a[1]));
  const top = rows.slice(0, 4);
  const boosts = top.filter(([, v]) => v > 0).sort((a, b) => b[1] - a[1]);
  const cuts = top.filter(([, v]) => v < 0).sort((a, b) => a[1] - b[1]);
  return [...boosts, ...cuts];
}

// One line about the statuses: all alike, a single immunity, or the highest group.
function statusNote(t) {
  const entries = Object.entries(t.status);
  const phases = T.list.filter((o) => o.group === t.group).length;
  const lead = phases > 1 ? `${phases} phases \u00b7 ` : "";
  const immune = entries.filter(([, s]) => s.level === "immune").map(([k]) => STATUS_LABELS[k]);
  const rest = entries.filter(([, s]) => s.level !== "immune");
  if (rest.length === 0) return `${lead}Immune to all`;
  const top = Math.max(...rest.map(([, s]) => s.resistance));
  const topNames = rest.filter(([, s]) => s.resistance === top).map(([k]) => STATUS_LABELS[k]);
  if (topNames.length === rest.length && rest.length >= 4) return `${lead}Statuses ${top}`;
  if (immune.length >= 1 && immune.length <= 2) return `${lead}Immune: ${immune.join(", ")}`;
  return `${lead}${topNames.join(" / ")} ${top}`;
}

function targetCard(t) {
  const mods = cardModifiers(t).map(([k, v]) =>
    el("div", { class: `tc-mod ${v > 0 ? "up" : "down"}` }, [
      el("span", { text: DAMAGE_LABELS[k] }),
      el("b", { text: pct(v) }),
    ]));
  const selected = targetById(T.selected);
  const isSelected = !!selected && selected.group === t.group;
  const card = el("button", {
    type: "button", class: "target-card", "aria-pressed": String(isSelected), "data-target": t.id,
  }, [
    el("span", { class: "tc-name", text: t.name }),
    el("span", { class: "tc-sub", text: t.subtitle }),
    t.weakness.length ? weakPill("Weak to", weakText(t)) : null,
    el("span", { class: "tc-mods" }, mods),
    el("span", { class: "tc-note", text: statusNote(t) }),
  ]);
  card.onclick = () => {
    // Keep the phase when the card of the selected boss is pressed again.
    chooseTarget(isSelected ? selected.id : t.id, true);
  };
  return card;
}

function renderPicker() {
  const box = document.getElementById("target-picker");
  const seen = new Set();
  const cards = [];
  for (const t of T.list) {
    if (seen.has(t.group)) continue;
    seen.add(t.group);
    cards.push(targetCard(t));
  }
  const none = el("button", { type: "button", class: "target-none", text: "No specific target" });
  none.onclick = () => chooseTarget("", true);
  box.replaceChildren(
    el("div", { class: "tp-head" }, [
      el("div", {}, [
        el("h3", { text: "Choose a target" }),
        el("p", { class: "muted", text: "Builds are re-scored against the boss\u2019s weaknesses and resistances." }),
      ]),
      none,
    ]),
    el("div", { class: "tp-grid" }, cards),
    el("p", { class: "tp-source muted", text: `Source: ${T.source.split(" (")[0]}. Percentages are relative to neutral.` }),
  );
}

function damageChip(key, v) {
  const cls = v > 0 ? "pos" : v < 0 ? "neg" : "";
  return el("div", { class: `tchip ${cls}` }, [el("span", { text: DAMAGE_LABELS[key] }), el("b", { text: pct(v) })]);
}

function statusChip(key, s) {
  return el("div", { class: `tchip st-${s.level}` }, [
    el("span", { text: STATUS_LABELS[key] }),
    el("b", { text: s.level === "immune" ? "Immune" : String(s.resistance) }),
  ]);
}

function renderDetail(t) {
  const box = document.getElementById("target-detail");
  if (!t) {
    box.hidden = true;
    box.replaceChildren();
    return;
  }
  box.hidden = false;
  const parts = [];
  const phases = T.list.filter((o) => o.group === t.group);
  if (phases.length > 1) {
    const seg = el("div", { class: "seg phase-seg", role: "tablist", "aria-label": "Phase" }, phases.map((p) => {
      const b = el("button", { type: "button", role: "tab", "aria-selected": String(p.id === t.id), text: `Phase ${p.phase}` });
      b.onclick = () => chooseTarget(p.id, false);
      return b;
    }));
    parts.push(seg);
  }
  parts.push(
    el("h4", { text: "Damage taken" }),
    el("div", { class: "tchips" }, Object.keys(DAMAGE_LABELS).map((k) => damageChip(k, t.damage[k] || 0))),
    el("h4", { text: "Status resistance" }),
    el("div", { class: "tchips" }, Object.keys(STATUS_LABELS).map((k) => statusChip(k, t.status[k]))),
    el("p", {
      class: "muted small",
      text: "Green: more effective or low resistance \u00b7 Red: resisted or immune \u00b7 Amber / pink: medium / high resistance",
    }),
  );
  box.replaceChildren(...parts);
}

function renderOptions() {
  const sel = document.getElementById("target-select");
  const none = mobileTargets.matches ? "Target: none (general purpose)" : "No specific target (general purpose)";
  sel.replaceChildren(
    el("option", { value: "", text: none }),
    ...T.list.map((t) => el("option", { value: t.id, text: targetOptionText(t) })),
  );
}

// Brings the row, the picker and the detail in line with T and the objective.
function syncTarget() {
  const sel = document.getElementById("target-select");
  const on = targetActive() && T.list.length > 0;
  const t = on ? targetById(T.selected) : null;
  sel.disabled = !on;
  sel.title = targetActive() ? "" : TARGET_OFF_TITLE;
  sel.value = t ? t.id : "";
  const browse = document.getElementById("target-browse");
  browse.disabled = !on;
  browse.title = targetActive() ? "" : TARGET_OFF_TITLE;
  const open = on && T.open;
  browse.setAttribute("aria-expanded", String(open));
  browse.textContent = open ? "Hide targets" : "Browse targets";
  document.getElementById("target-picker").hidden = !open;
  const weak = document.getElementById("target-weak");
  if (t && t.weakness.length) {
    weak.hidden = false;
    weak.replaceChildren(el("span", { class: "weak-label", text: "Weakness" }), el("b", { text: weakText(t) }));
  } else {
    weak.hidden = true;
  }
  renderDetail(t);
  for (const card of document.querySelectorAll(".target-card")) {
    const o = targetById(card.dataset.target);
    card.setAttribute("aria-pressed", String(!!t && !!o && o.group === t.group));
  }
}

function chooseTarget(id, closePicker) {
  if (id === T.selected && !closePicker) return;
  const changed = id !== T.selected;
  T.selected = id;
  if (closePicker) T.open = false;
  syncTarget();
  if (changed && S.loaded) showBuilds();
}

async function loadTargets() {
  try {
    const data = await api("/api/targets");
    T.list = data.targets;
    T.source = data.source;
  } catch (e) {
    document.getElementById("target-select").title = e.message;
    return;
  }
  renderOptions();
  renderPicker();
  syncTarget();
}

function wireTargets() {
  document.getElementById("target-select").onchange = (ev) => chooseTarget(ev.target.value, false);
  document.getElementById("target-browse").onclick = () => { T.open = !T.open; syncTarget(); };
  // Runs after app.js' own handler, which has already set S.objective.
  for (const tab of document.querySelectorAll("#tabs button")) {
    tab.addEventListener("click", syncTarget);
  }
  mobileTargets.addEventListener("change", () => { renderOptions(); syncTarget(); });
}

wireTargets();
loadTargets();
