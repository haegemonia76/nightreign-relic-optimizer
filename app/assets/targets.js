"use strict";

// Nightlord target select (issue #41). Loaded after app.js and reuses its
// helpers. The choice lives in this page only (T.selected); it re-scores the
// Damage builds and is ignored by the other objectives.

const T = {
  list: [],          // /api/targets .targets
  selected: "",      // target id, "" for none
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

function targetChip(build) {
  const t = build && build.target ? targetById(build.target) : null;
  return t ? el("span", { class: "target-chip", text: `Optimized for ${targetName(t)}` }) : null;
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
      b.onclick = () => chooseTarget(p.id);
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
      text: `Green: more effective or low resistance \u00b7 Red: resisted or immune \u00b7 Amber / pink: medium / high resistance. Source: ${T.source.split(" (")[0]}. Percentages are relative to neutral.`,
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

// Brings the select and the detail in line with T and the objective.
function syncTarget() {
  const sel = document.getElementById("target-select");
  const on = targetActive() && T.list.length > 0;
  const t = on ? targetById(T.selected) : null;
  sel.disabled = !on;
  sel.title = targetActive() ? "" : TARGET_OFF_TITLE;
  sel.value = t ? t.id : "";
  const weak = document.getElementById("target-weak");
  if (t && t.weakness.length) {
    weak.hidden = false;
    weak.replaceChildren(el("span", { class: "weak-label", text: "Weakness" }), el("b", { text: weakText(t) }));
  } else {
    weak.hidden = true;
  }
  renderDetail(t);
}

function chooseTarget(id) {
  if (id === T.selected) return;
  T.selected = id;
  syncTarget();
  if (S.loaded) showBuilds();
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
  syncTarget();
}

function wireTargets() {
  document.getElementById("target-select").onchange = (ev) => chooseTarget(ev.target.value);
  // Runs after app.js' own handler, which has already set S.objective.
  for (const tab of document.querySelectorAll("#tabs button")) {
    tab.addEventListener("click", syncTarget);
  }
  mobileTargets.addEventListener("change", () => { renderOptions(); syncTarget(); });
}

wireTargets();
loadTargets();
