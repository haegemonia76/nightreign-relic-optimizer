"use strict";

// Relic locks and replacements (ADR 0019): the player locks the relics of the
// shown build he likes and re-runs the optimiser. Every re-run keeps the
// locked relics, and replaces every other relic of the shown build by the best
// compatible alternative that was not already rejected. Page state only.
//
// RelicPins (pure, no DOM, tested with `node app/tests/js/relicpins.test.js`)
// holds the locked handles and the rejected ones (sent as `exclude`); the glue
// below draws the padlock on the relic cards and the bar above the build. It
// is loaded before app.js and uses the page globals (S, el, $, showBuilds,
// lockIcon) only when called. Text is inserted with textContent only.
(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory();
  else root.RelicPins = factory();
})(typeof self !== "undefined" ? self : this, function () {
  // At least one slot of the build stays free for the optimiser.
  const MAX = 5;
  // The server refuses more exclusions than this (MAX_EXCLUDED in api.rs).
  const MAX_EXCLUDED = 300;
  const FULL_MESSAGE = `At most ${MAX} relics can be locked. Unlock one first.`;
  const EXHAUSTED_MESSAGE = "Too many relics were replaced already. Clear the locks to start over.";

  // State: pins (locked handles, in the order they were locked), excluded
  // (relics rejected by earlier re-runs of this session), scope (what both
  // belong to), applied ({pins, excluded}: what the shown results were
  // computed with, as the server echoed them) and conflict (those results are
  // a pin_conflict: no build keeps the locks).
  const none = () => ({ pins: [], excluded: [] });
  function empty() {
    return { pins: [], excluded: [], scope: null, applied: none(), conflict: false };
  }

  // What the locks belong to: the loaded save, its profile, the hero and the
  // vessel selection. The mix and the target are not part of it: changing
  // them keeps the locks and the rejected relics, and they are sent again with
  // the next request.
  function scopeOf({ save, profile, hero, vessel }) {
    return [save, profile, hero, vessel].join("|");
  }

  // Locks and rejections follow their scope: another one clears them.
  function sync(st, scope) {
    if (st.scope === null) return { ...st, scope };
    return st.scope === scope ? st : { ...empty(), scope };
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
  function setApplied(st, pins, excluded, conflict = false) {
    return { ...st, applied: { pins: [...(pins || [])], excluded: [...(excluded || [])] }, conflict };
  }

  // Re-run: the relics of the shown build that are not locked join the
  // rejected ones, so that none of them comes back. `shown` is the handles of
  // the shown build. { state, refused, message }: refused (nothing changes)
  // when the server could not take that many exclusions.
  function rerun(st, shown) {
    const next = [...st.excluded];
    for (const h of shown || []) if (!st.pins.includes(h) && !next.includes(h)) next.push(h);
    if (next.length > MAX_EXCLUDED) return { state: st, refused: true, message: EXHAUSTED_MESSAGE };
    return { state: { ...st, excluded: next }, refused: false, message: "" };
  }

  // Removes every lock and every rejection. `rerun` tells whether the shown
  // results were computed with any, so that a plain run must replace them.
  function clear(st) {
    const used = st.applied.pins.length > 0 || st.applied.excluded.length > 0;
    return { state: { ...st, pins: [], excluded: [] }, rerun: used };
  }

  // The `pin` and `exclude` parameters of /api/builds ("" without any).
  function query(st) {
    return (st.pins.length ? `&pin=${st.pins.join(",")}` : "") + (st.excluded.length ? `&exclude=${st.excluded.join(",")}` : "");
  }

  // What the bar shows. Hidden without locks unless the shown results still
  // used locks or rejections (their note and Clear locks stay reachable).
  function bar(st) {
    const n = st.pins.length;
    const m = st.excluded.length;
    const used = st.applied.pins.length > 0 || st.applied.excluded.length > 0;
    return {
      visible: n > 0 || m > 0 || used,
      count: `${n} locked, ${m} replaced so far`,
      note: used && st.conflict ? "No build can keep these locked relics" : "",
      canRerun: n > 0,
    };
  }

  return { MAX, MAX_EXCLUDED, FULL_MESSAGE, EXHAUSTED_MESSAGE, empty, scopeOf, sync, has, toggle, setApplied, rerun, clear, query, bar };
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

// Called by showBuilds before it requests builds: locks and rejected relics
// of another hero, profile, save or vessel selection are dropped. Returns the query part.
function pinsForRequest() {
  const before = RP.st;
  RP.st = RelicPins.sync(RP.st, pinScope());
  if (RP.st !== before) RP.msg = "";
  syncPinButtons();
  renderPinBar();
  return RelicPins.query(RP.st);
}

// Called with every /api/builds answer: the locks and exclusions it was
// computed with.
function pinsApplied(data) {
  RP.st = RelicPins.setApplied(RP.st, data.pins, data.excluded, data.builds.length === 0 && Boolean(data.pin_message));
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
    $("pin-rerun").textContent = "Re-run";
    $("pin-clear").textContent = "Clear locks";
    $("pin-rerun").addEventListener("click", () => {
      const shown = S.current ? S.current.build.slots.filter((s) => !s.empty).map((s) => s.ga_handle) : [];
      const r = RelicPins.rerun(RP.st, shown);
      RP.st = r.state;
      RP.msg = r.message;
      if (r.refused) return renderPinBar();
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
