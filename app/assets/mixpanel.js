"use strict";

// "Build mix" panel: one gauge, one percentage and one switch per objective.
// Loaded after app.js and targets.js; the rules live in mix.js (pure). Builds
// are recomputed MIX_DEBOUNCE_MS after the last change. Text is inserted with
// textContent only.

const MIX_DEBOUNCE_MS = 300;
const M = { timer: null, drag: null, rows: [] };

function mixTitle(i) {
  return Mix.lockReason(S.mix, i) || `${Mix.LABELS[Mix.OBJECTIVES[i]]} on or off`;
}

// Brings every control in line with S.mix.
function renderMix() {
  M.rows.forEach((r, i) => {
    const on = S.mix.on[i];
    const v = S.mix.values[i];
    r.row.classList.toggle("off", !on);
    r.gauge.value = String(v);
    r.gauge.style.setProperty("--pct", `${v}%`);
    r.gauge.disabled = !on;
    r.gauge.setAttribute("aria-valuetext", on ? `${v}%` : "off");
    if (document.activeElement !== r.num) r.num.value = String(v);
    r.num.disabled = !on;
    r.sw.checked = on;
    r.sw.disabled = !Mix.canSwitchOff(S.mix, i);
    r.swLabel.title = mixTitle(i);
  });
  document.getElementById("mix-sum").textContent = `Total ${Mix.total(S.mix)}%`;
}

// Recomputes the builds 300 ms after the last change; a newer change
// restarts the wait, and showBuilds() cancels the request still in flight.
function scheduleBuilds() {
  clearTimeout(M.timer);
  M.timer = setTimeout(() => {
    M.timer = null;
    if (S.loaded) showBuilds();
  }, MIX_DEBOUNCE_MS);
}

function mixChanged(next) {
  S.mix = next;
  renderMix();
  syncTarget();
  scheduleBuilds();
}

function buildMixRow(i) {
  const o = Mix.OBJECTIVES[i];
  const name = Mix.LABELS[o];
  const gauge = el("input", {
    type: "range", min: "0", max: "100", step: "1", class: "mix-gauge", "aria-label": `${name} share`,
  });
  const num = el("input", {
    type: "number", min: "0", max: "100", step: "1", inputmode: "numeric", class: "mix-num", "aria-label": `${name} percentage`,
  });
  const sw = el("input", { type: "checkbox", role: "switch", class: "mix-switch-input", "aria-label": `${name} on or off` });
  const swLabel = el("label", { class: "mix-switch" }, [sw, el("span", { class: "mix-track", "aria-hidden": "true" })]);
  // Proportions are taken from the mix at the start of a drag, so that
  // dragging down and up again restores the other gauges.
  gauge.addEventListener("pointerdown", () => { M.drag = S.mix; });
  const endDrag = () => { M.drag = null; };
  gauge.addEventListener("pointerup", endDrag);
  gauge.addEventListener("pointercancel", endDrag);
  gauge.addEventListener("change", endDrag);
  gauge.addEventListener("input", () => mixChanged(Mix.setValue(M.drag || S.mix, i, Number(gauge.value))));
  num.addEventListener("input", () => {
    if (num.value.trim() !== "" && Number.isFinite(Number(num.value))) mixChanged(Mix.setValue(S.mix, i, Number(num.value)));
  });
  num.addEventListener("blur", () => { num.value = String(S.mix.values[i]); });
  sw.addEventListener("change", () => mixChanged(Mix.toggle(S.mix, i)));
  const row = el("div", { class: `mix-row o-${o}`, "data-objective": o }, [
    el("span", { class: "mix-name", text: name }),
    gauge,
    el("span", { class: "mix-pct" }, [num, el("span", { class: "mix-unit", text: "%" })]),
    swLabel,
  ]);
  M.rows[i] = { row, gauge, num, sw, swLabel };
  return row;
}

function wireMixPanel() {
  document.getElementById("mix-rows").replaceChildren(...Mix.OBJECTIVES.map((_, i) => buildMixRow(i)));
  document.getElementById("mix-presets").replaceChildren(...Mix.PRESETS.map((p) => {
    const title = Mix.OBJECTIVES.filter((o) => p.mix[o] !== undefined).map((o) => `${Mix.LABELS[o]} ${p.mix[o]}`).join(", ");
    const b = el("button", { type: "button", class: "mix-preset", text: p.label, title });
    b.onclick = () => mixChanged(Mix.fromPreset(p));
    return b;
  }));
  renderMix();
  syncTarget();
}

wireMixPanel();
