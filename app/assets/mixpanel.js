"use strict";

// "Build mix" panel: one gauge, one percentage, one lock and one switch per objective.
// Loaded after app.js and targets.js; the rules live in mix.js (pure). Builds
// are recomputed after a short debounce (Loader, loadstate.js). Text is inserted with
// textContent only.

const M = { drag: null, rows: [] };

function mixTitle(i) {
  return Mix.lockReason(S.mix, i) || `${Mix.LABELS[Mix.OBJECTIVES[i]]} on or off`;
}

const SVG_NS = "http://www.w3.org/2000/svg";

// Padlock drawn with currentColor: shackle closed when locked, open otherwise.
function lockIcon(locked) {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 16 16");
  svg.setAttribute("width", "16");
  svg.setAttribute("height", "16");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.6");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  const body = document.createElementNS(SVG_NS, "rect");
  for (const [k, v] of Object.entries({ x: "3", y: "7", width: "10", height: "7", rx: "1.5" })) body.setAttribute(k, v);
  const shackle = document.createElementNS(SVG_NS, "path");
  shackle.setAttribute("d", locked ? "M5 7V5a3 3 0 0 1 6 0v2" : "M5 7V5a3 3 0 0 1 5.6-1.5");
  svg.append(body, shackle);
  return svg;
}

// Brings every control in line with S.mix.
function renderMix() {
  M.rows.forEach((r, i) => {
    const on = S.mix.on[i];
    const v = S.mix.values[i];
    r.row.classList.toggle("off", !on);
    r.gauge.value = String(v);
    r.gauge.style.setProperty("--pct", `${v}%`);
    const locked = Boolean(S.mix.locked[i]);
    const movable = Mix.canMove(S.mix, i);
    const reason = Mix.moveReason(S.mix, i);
    r.row.classList.toggle("locked", locked);
    r.gauge.disabled = !movable;
    r.gauge.title = reason;
    r.gauge.setAttribute("aria-valuetext", on ? `${v}%` : "off");
    if (document.activeElement !== r.num) r.num.value = String(v);
    r.num.disabled = !on || (!locked && !movable);
    r.num.readOnly = locked;
    r.num.title = reason;
    r.lock.disabled = !locked && !Mix.canLock(S.mix, i);
    r.lock.setAttribute("aria-pressed", String(locked));
    r.lock.setAttribute("aria-label", `${locked ? "Unlock" : "Lock"} ${Mix.LABELS[Mix.OBJECTIVES[i]]} percentage`);
    r.lock.title = Mix.lockTitle(S.mix, i);
    r.lock.replaceChildren(lockIcon(locked));
    r.sw.checked = on;
    r.sw.disabled = !Mix.canSwitchOff(S.mix, i);
    r.swLabel.title = mixTitle(i);
  });
  document.getElementById("mix-sum").textContent = `Total ${Mix.total(S.mix)}%`;
}

// Recomputes the builds 160 ms after the last change (loadstate.js): the
// gauges follow the input at once, a newer change restarts the wait and
// supersedes the request in flight, so only the latest answer is rendered.
function scheduleBuilds() {
  Loader.debounce(() => {
    if (S.loaded) showBuilds();
    else Loader.reset();
  });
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
  const lock = el("button", { type: "button", class: "mix-lock", "aria-pressed": "false" });
  lock.addEventListener("click", () => mixChanged(Mix.toggleLock(S.mix, i)));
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
    lock,
    swLabel,
  ]);
  M.rows[i] = { row, gauge, num, lock, sw, swLabel };
  return row;
}

function wireMixPanel() {
  document.getElementById("mix-rows").replaceChildren(...Mix.OBJECTIVES.map((_, i) => buildMixRow(i)));
  renderMix();
  syncTarget();
}

wireMixPanel();
