"use strict";

// Relic locks (ADR 0019): the player locks single relics of the shown build
// and re-runs the optimiser; every new build keeps them. Page state only.
//
// RelicPins (pure, no DOM, tested with `node app/tests/js/relicpins.test.js`)
// holds the locked handles; the glue below draws the padlock on the relic
// cards and the bar above the build tabs. It is loaded before app.js and uses
// the page globals (S, el, $, showBuilds, lockIcon) only when called. Text is
// inserted with textContent only.
(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory();
  else root.RelicPins = factory();
})(typeof self !== "undefined" ? self : this, function () {
  // At least one slot of the build stays free for the optimiser.
  const MAX = 5;
  const FULL_MESSAGE = `At most ${MAX} relics can be locked. Unlock one first.`;

  // State: pins (locked handles, in the order they were locked), scope (what
  // the pins belong to) and applied (the pins the shown results were computed
  // with, as the server echoed them) and conflict (those results are a
  // pin_conflict: no build keeps the locks).
  function empty() {
    return { pins: [], scope: null, applied: [], conflict: false };
  }

  // What the pins belong to: the loaded save, its profile, the hero and the
  // vessel selection. The mix and the target are not part of it: changing
  // them keeps the locks, and they are sent again with the next request.
  function scopeOf({ save, profile, hero, vessel }) {
    return [save, profile, hero, vessel].join("|");
  }

  // Locks follow their scope: another one clears them.
  function sync(st, scope) {
    if (st.scope === null) return { ...st, scope };
    return st.scope === scope ? st : { pins: [], scope, applied: [], conflict: false };
  }

  const has = (st, handle) => st.pins.includes(handle);

  // Locks or unlocks a relic. { state, refused, message }: a 6th lock is
  // refused with a message and changes nothing.
  function toggle(st, handle) {
    if (has(st, handle)) return { state: { ...st, pins: st.pins.filter((h) => h !== handle) }, refused: false, message: "" };
    if (st.pins.length >= MAX) return { state: st, refused: true, message: FULL_MESSAGE };
    return { state: { ...st, pins: [...st.pins, handle] }, refused: false, message: "" };
  }

  // Records what the last response was computed with.
  function setApplied(st, handles, conflict = false) {
    return { ...st, applied: [...(handles || [])], conflict };
  }

  // Removes every lock. `rerun` tells whether the shown results were computed
  // with locks, so that a plain run must replace them.
  function clear(st) {
    return { state: { ...st, pins: [] }, rerun: st.applied.length > 0 };
  }

  // The `pin` parameter of /api/builds ("" without locks).
  function query(st) {
    return st.pins.length ? `&pin=${st.pins.join(",")}` : "";
  }

  const relics = (n) => `${n} relic${n === 1 ? "" : "s"}`;

  // What the bar shows. Hidden without locks unless the shown results still
  // are a locked run (their note and Clear locks stay reachable).
  function bar(st) {
    const n = st.pins.length;
    const a = st.applied.length;
    return {
      visible: n > 0 || a > 0,
      count: n > 0 ? `${relics(n)} locked` : "No relics locked",
      note: a > 0 && st.conflict ? "No build can keep these locked relics" : a > 0 ? `Showing builds that keep ${a} locked relic${a === 1 ? "" : "s"}` : "",
      canRerun: n > 0,
    };
  }

  return { MAX, FULL_MESSAGE, empty, scopeOf, sync, has, toggle, setApplied, clear, query, bar };
});

// ---------------------------------------------------------------------------
// Page glue (browser only)
// ---------------------------------------------------------------------------

const RP = { st: typeof RelicPins === "undefined" ? null : RelicPins.empty(), msg: "" };

function pinScope() {
  return RelicPins.scopeOf({
    save: S.loaded ? S.loaded.path : "",
    profile: S.profile,
    hero: S.hero,
    vessel: S.vessel,
  });
}

// Called by showBuilds before it requests builds: locks of another hero,
// profile, save or vessel selection are dropped. Returns the query part.
function pinsForRequest() {
  const before = RP.st.pins.length;
  RP.st = RelicPins.sync(RP.st, pinScope());
  if (RP.st.pins.length !== before) RP.msg = "";
  syncPinButtons();
  renderPinBar();
  return RelicPins.query(RP.st);
}

// Called with every /api/builds answer: the locks it was computed with.
function pinsApplied(data) {
  RP.st = RelicPins.setApplied(RP.st, data.pins, data.builds.length === 0 && Boolean(data.pin_message));
  renderPinBar();
}

function syncPinButtons() {
  for (const b of document.querySelectorAll(".pin-lock")) {
    const on = RelicPins.has(RP.st, Number(b.dataset.handle));
    b.setAttribute("aria-pressed", String(on));
    b.setAttribute("aria-label", on ? "Unlock this relic" : "Lock this relic");
    b.title = on ? "Locked: new builds keep this relic. Click to unlock." : "Lock this relic: new builds keep it";
    b.replaceChildren(lockIcon(on));
    const slot = b.closest(".slot");
    if (slot) slot.classList.toggle("pinned", on);
  }
}

// The padlock of one relic card.
function pinButton(handle) {
  const b = el("button", { type: "button", class: "pin-lock", "data-handle": String(handle), "aria-pressed": "false" });
  b.addEventListener("click", () => {
    const r = RelicPins.toggle(RP.st, handle);
    RP.st = r.state;
    RP.msg = r.message;
    syncPinButtons();
    renderPinBar();
  });
  return b;
}

function renderPinBar() {
  const bar = $("pin-bar");
  if (!bar) return;
  const m = RelicPins.bar(RP.st);
  bar.hidden = !m.visible;
  if (!m.visible) return;
  if (!bar.firstChild) {
    bar.append(
      el("span", { class: "pin-icon", "aria-hidden": "true" }),
      el("strong", { class: "pin-count" }),
      el("span", { class: "pin-note muted" }),
      el("span", { class: "pin-msg", role: "status" }),
      el("span", { class: "pin-btns" }, [
        el("button", { type: "button", id: "pin-rerun", class: "primary" }),
        el("button", { type: "button", id: "pin-clear" }),
      ]),
    );
    $("pin-rerun").textContent = "Re-run with locked relics";
    $("pin-clear").textContent = "Clear locks";
    $("pin-rerun").addEventListener("click", () => {
      RP.msg = "";
      showBuilds();
    });
    $("pin-clear").addEventListener("click", () => {
      const r = RelicPins.clear(RP.st);
      RP.st = r.state;
      RP.msg = "";
      syncPinButtons();
      renderPinBar();
      if (r.rerun) showBuilds();
    });
    bar.querySelector(".pin-icon").replaceChildren(lockIcon(true));
  }
  bar.querySelector(".pin-count").textContent = m.count;
  bar.querySelector(".pin-note").textContent = m.note;
  bar.querySelector(".pin-msg").textContent = RP.msg;
  $("pin-rerun").disabled = !m.canRerun;
}
