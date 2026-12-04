"use strict";

// "Tune weights" panel under the builds. Loaded after app.js and reuses its
// globals (S, el, api, fmt, showBuilds). All text from the game is inserted
// with textContent only.

const W = { token: 0, showAll: false, objective: null }; // objective: picked by the user, else the largest share of the mix
const WEIGHT_ROWS_SHOWN = 20;

// The objective whose weights are shown and edited.
function weightsObjective() {
  return W.objective || Mix.dominant(S.mix);
}

function weightsPanel() {
  return document.getElementById("weights-panel");
}

function weightsMessage(kind, text) {
  document.getElementById("weights-body").replaceChildren(el("p", { class: kind, text }));
}

async function refreshWeights() {
  const panel = weightsPanel();
  if (!panel || panel.hidden || S.profile === null || !S.hero) return;
  const token = ++W.token;
  let data;
  try {
    data = await api(`/api/weights/contributions?profile=${S.profile}&hero=${S.hero}&objective=${weightsObjective()}&mix=${encodeURIComponent(Mix.toQuery(S.mix))}`);
  } catch (e) {
    if (token === W.token && panel.open) weightsMessage("error", e.message);
    return;
  }
  if (token !== W.token) return;
  const cats = data.rows.filter((r) => r.kind === "category").length;
  const changed = data.rows.filter((r) => r.overridden).length;
  document.getElementById("weights-sub").textContent =
    `${cats} categories \u00b7 ${changed === 0 ? "all at default" : `${changed} changed`}`;
  if (panel.open) renderWeights(data);
}

async function sendWeight(row, weight) {
  await api("/api/weights/override", {
    hero: S.hero, objective: weightsObjective(), kind: row.kind, key: row.key, weight,
  });
}

// Four compact buttons: which objective's weights are shown and edited.
function objectiveSelector() {
  const current = weightsObjective();
  const bar = el("div", { class: "seg w-objectives", role: "group", "aria-label": "Objective whose weights are edited" },
    Mix.OBJECTIVES.map((o, i) => {
      const b = el("button", {
        type: "button", "aria-pressed": String(o === current), "aria-selected": String(o === current),
        text: Mix.SHORT[o], title: `${Mix.LABELS[o]} weights${S.mix.on[i] ? ` (${S.mix.values[i]}% of the mix)` : " (off in the mix)"}`,
      });
      b.onclick = () => { W.objective = o; W.showAll = false; refreshWeights(); };
      return b;
    }));
  return bar;
}

function renderWeights(data) {
  const body = document.getElementById("weights-body");
  body.replaceChildren(objectiveSelector());
  const where = data.weights.path
    ? `Saved to ${data.weights.path}. Changes apply to ${S.hero} and ${weightsObjective()} only.`
    : "No config directory was found, so weights cannot be saved. Start the app with --weights FILE.";
  body.append(el("p", { class: "muted w-intro", text: where }));
  if (data.weights.error) body.append(el("p", { class: "error", text: data.weights.error }));
  if (data.rows.length === 0) {
    body.append(el("p", { text: "The shown builds have no effects to tune." }));
    return;
  }
  const overridden = data.rows.filter((r) => r.overridden);
  const resetAll = el("button", { type: "button", text: "Reset all", title: "Back to the base weights" });
  resetAll.disabled = !data.editable || overridden.length === 0;
  resetAll.onclick = async () => {
    resetAll.disabled = true;
    try {
      for (const row of overridden) await sendWeight(row, null);
    } catch (e) {
      const err = document.getElementById("weights-error");
      err.textContent = e.message;
      err.hidden = false;
    }
    showBuilds();
  };
  body.append(resetAll);
  // Overridden rows are always listed so they can be reset.
  const shown = W.showAll ? data.rows : data.rows.filter((r, i) => i < WEIGHT_ROWS_SHOWN || r.overridden);
  const list = el("div", { class: "w-list" });
  for (const row of shown) list.append(weightRow(row, data.editable));
  body.append(list);
  if (data.rows.length > shown.length || W.showAll) {
    const toggle = el("button", {
      type: "button",
      text: W.showAll ? "Show fewer" : `Show all ${data.rows.length}`,
    });
    toggle.onclick = () => { W.showAll = !W.showAll; renderWeights(data); };
    body.append(toggle);
  }
  body.append(el("p", { id: "weights-error", class: "error", hidden: "" }));
}

function weightRow(row, editable) {
  const isEffect = row.kind === "effect";
  const detail = isEffect
    ? `effect ${row.key}`
    : row.effects.length === 0
      ? "category (not used by the shown builds)"
      : `category, ${row.effects.length} effect(s): ${row.effects.map((e) => e.name).join(", ")}`;
  const label = el("div", { class: "w-text", title: detail }, [
    el("div", { class: "w-label", text: row.label }),
    el("div", { class: "w-sub", text: `Contribution ${fmt(row.contribution)} \u00b7 Base ${fmt(row.base_weight)}` }),
  ]);
  const input = el("input", {
    type: "number", step: "0.1", min: "-1000", max: "1000",
    value: String(row.weight), "aria-label": `Weight of ${row.label}`,
  });
  input.disabled = !editable;
  const reset = el("button", { type: "button", class: "w-reset", text: "\u21ba", title: "Back to the base weight", "aria-label": `Reset ${row.label}` });
  reset.disabled = !editable || !row.overridden;
  const send = async (weight) => {
    const err = document.getElementById("weights-error");
    try {
      await sendWeight(row, weight);
    } catch (e) {
      err.textContent = e.message;
      err.hidden = false;
      input.value = String(row.weight);
      return;
    }
    showBuilds();
  };
  input.onchange = () => {
    const n = Number(input.value);
    if (input.value.trim() === "" || !Number.isFinite(n)) {
      const err = document.getElementById("weights-error");
      err.textContent = "Enter a number between -1000 and 1000.";
      err.hidden = false;
      input.value = String(row.weight);
      return;
    }
    send(n);
  };
  reset.onclick = () => send(null);
  return el("div", { class: `w-row${row.overridden ? " overridden" : ""}` }, [label, input, reset]);
}

// Refresh the panel whenever app.js re-optimises (hero, profile, objective,
// load) and when the panel is opened.
const showBuildsWithoutWeights = showBuilds;
showBuilds = async function () {
  await showBuildsWithoutWeights();
  refreshWeights();
};
weightsPanel().addEventListener("toggle", refreshWeights);
