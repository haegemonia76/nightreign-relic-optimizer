"use strict";

// Nightlord target select (issue #41). Loaded after app.js and reuses its
// helpers. The choice lives in this page only (T.selected); it re-scores the
// Damage part of the build mix and is enabled only while Damage is on.

// The select lists one option per boss (a group); the phases of a boss are
// switched only by the Phase toggle of the detail panel. The API value is
// always the id of one entry (a phase for a two-phase boss).

const T = {
  list: [],          // /api/targets .targets
  selected: "",      // target id, "" for none
};

// Entries of the group of `t`, by phase.
function groupEntries(list, t) {
  return list.filter((o) => o.group === t.group).sort((a, b) => (a.phase || 0) - (b.phase || 0));
}

// One entry per group, in list order: the one picked when the group is chosen
// (its first phase).
function groupOptions(list) {
  const seen = new Set();
  const out = [];
  for (const t of list) {
    if (seen.has(t.group)) continue;
    seen.add(t.group);
    out.push(groupEntries(list, t)[0]);
  }
  return out;
}

// Value of the select option that stands for target `id` ("" when unknown).
function optionValueFor(list, id) {
  const t = list.find((o) => o.id === id);
  return t ? groupEntries(list, t)[0].id : "";
}

const TARGET_OFF_TITLE = "A target re-scores the Damage part of the build mix. Switch Damage on, above 0%, to pick one.";
const MINUS = "\u2212";
const DAMAGE_LABELS = {
  standard: "Standard", slash: "Slash", strike: "Strike", pierce: "Pierce",
  magic: "Magic", fire: "Fire", lightning: "Lightning", holy: "Holy",
};
const STATUS_LABELS = {
  poison: "Poison", rot: "Rot", bleed: "Bleed", frostbite: "Frostbite", sleep: "Sleep", madness: "Madness",
};
const mobileTargets = typeof window !== "undefined" ? window.matchMedia("(max-width: 700px)") : { matches: false };

function targetActive() {
  return Mix.damageActive(S.mix);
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

// Option text of a group (a boss): its name, never one of its phases.
function targetOptionText(t) {
  if (mobileTargets.matches) {
    return `Target: ${t.name}${t.weakness.length ? ` \u00b7 Weak to ${weakText(t)}` : ""}`;
  }
  return `${t.name} \u00b7 ${t.subtitle}`;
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
  const phases = groupEntries(T.list, t);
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
    ...groupOptions(T.list).map((t) => el("option", { value: t.id, text: targetOptionText(t) })),
  );
}

// Brings the select and the detail in line with T and the objective.
function syncTarget() {
  const sel = document.getElementById("target-select");
  const on = targetActive() && T.list.length > 0;
  const t = on ? targetById(T.selected) : null;
  sel.disabled = !on;
  sel.title = targetActive() ? "" : TARGET_OFF_TITLE;
  sel.value = t ? optionValueFor(T.list, t.id) : "";
  const weak = document.getElementById("target-weak");
  if (t && t.weakness.length) {
    weak.hidden = false;
    weak.replaceChildren(el("span", { class: "weak-label", text: "Weakness" }), el("b", { text: weakText(t) }));
  } else {
    weak.hidden = true;
  }
  renderDetail(t);
}

// Badge of a relic card from `target_fit` of /api/builds ({kind, labels, others}),
// or null for a neutral relic or no target. Pure: {text, title, cls}.
const FIT_PREFIX = {
  weak: "Weak", resisted: "Resisted", status_low: "Low resistance", status_resisted: "Resists",
};
const FIT_CLASS = { weak: "fit-weak", resisted: "fit-resisted", status_low: "fit-weak", status_resisted: "fit-resisted" };

function fitBadge(fit) {
  if (!fit || !FIT_PREFIX[fit.kind] || !(fit.labels || []).length) return null;
  const text = `${FIT_PREFIX[fit.kind]}: ${fit.labels.join(", ")}`;
  const others = (fit.others || []).filter((o) => FIT_PREFIX[o.kind]).map((o) => `${FIT_PREFIX[o.kind]}: ${o.label}`);
  const title = others.length ? `${text}. Also: ${others.join("; ")}` : text;
  return { text, title, cls: FIT_CLASS[fit.kind] };
}

// The badge element of a relic card (`s` is a slot of /api/builds), or null.
function targetFitBadge(s) {
  const b = fitBadge(s.target_fit);
  return b ? el("div", { class: `fit-badge ${b.cls}`, text: b.text, title: b.title }) : null;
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
  mobileTargets.addEventListener("change", () => { renderOptions(); syncTarget(); });
}

if (typeof module === "object" && module.exports) {
  module.exports = { groupEntries, groupOptions, optionValueFor, fitBadge };
} else {
  wireTargets();
  loadTargets();
}
