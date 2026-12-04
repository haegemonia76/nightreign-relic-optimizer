"use strict";

// "Tune weights" panel under the builds. Loaded after app.js and reuses its
// globals (S, el, api, fmt, showBuilds). All text from the game is inserted
// with textContent only.

const W = { token: 0, showAll: false };
const WEIGHT_ROWS_SHOWN = 20;

function weightsPanel() {
  return document.getElementById("weights-panel");
}

function weightsMessage(kind, text) {
  document.getElementById("weights-body").replaceChildren(el("p", { class: kind, text }));
}

async function refreshWeights() {
  const panel = weightsPanel();
  if (!panel || !panel.open || S.profile === null || !S.hero) return;
  const token = ++W.token;
  let data;
  try {
    data = await api(`/api/weights/contributions?profile=${S.profile}&hero=${S.hero}&objective=${S.objective}`);
  } catch (e) {
    if (token === W.token) weightsMessage("error", e.message);
    return;
  }
  if (token !== W.token) return;
  renderWeights(data);
}

function renderWeights(data) {
  const body = document.getElementById("weights-body");
  body.replaceChildren();
  const where = data.weights.path
    ? `Saved to ${data.weights.path}. Changes apply to ${S.hero} and ${S.objective} only.`
    : "No config directory was found, so weights cannot be saved. Start the app with --weights FILE.";
  body.append(el("p", { class: "muted", text: where }));
  if (data.weights.error) body.append(el("p", { class: "error", text: data.weights.error }));
  if (data.rows.length === 0) {
    body.append(el("p", { text: "The shown builds have no effects to tune." }));
    return;
  }
  // Overridden rows are always listed so they can be reset.
  const shown = W.showAll ? data.rows : data.rows.filter((r, i) => i < WEIGHT_ROWS_SHOWN || r.overridden);
  const table = el("table", { class: "weights-table" });
  table.append(el("thead", {}, el("tr", {}, [
    el("th", { text: "Category / effect" }),
    el("th", { text: "Contribution" }),
    el("th", { text: "Base" }),
    el("th", { text: "Weight" }),
    el("th", {}),
  ])));
  const tbody = el("tbody");
  for (const row of shown) tbody.append(weightRow(row, data.editable));
  table.append(tbody);
  body.append(table);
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
  const label = el("td", {}, [
    el("div", { class: "w-label", text: row.label }),
    el("div", {
      class: "muted w-sub",
      text: isEffect
        ? `effect ${row.key}`
        : row.effects.length === 0
          ? "category (not used by the shown builds)"
          : `category, ${row.effects.length} effect(s): ${row.effects.map((e) => e.name).join(", ")}`,
    }),
  ]);
  const input = el("input", {
    type: "number", step: "0.1", min: "-1000", max: "1000",
    value: String(row.weight), "aria-label": `Weight of ${row.label}`,
  });
  input.disabled = !editable;
  const reset = el("button", { type: "button", text: "Reset", title: "Back to the base weight" });
  reset.disabled = !editable || !row.overridden;
  const send = async (weight) => {
    const err = document.getElementById("weights-error");
    try {
      await api("/api/weights/override", {
        hero: S.hero, objective: S.objective, kind: row.kind, key: row.key, weight,
      });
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
  const tr = el("tr", { class: row.overridden ? "overridden" : "" }, [
    label,
    el("td", { text: fmt(row.contribution) }),
    el("td", { text: fmt(row.base_weight) }),
    el("td", {}, input),
    el("td", {}, reset),
  ]);
  return tr;
}

// Refresh the panel whenever app.js re-optimises (hero, profile, objective,
// load) and when the panel is opened.
const showBuildsWithoutWeights = showBuilds;
showBuilds = async function () {
  await showBuildsWithoutWeights();
  refreshWeights();
};
weightsPanel().addEventListener("toggle", refreshWeights);
