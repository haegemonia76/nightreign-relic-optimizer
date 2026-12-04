"use strict";

// Build mix (ADR 0017): how much of a build should serve each objective.
//
// Pure functions, no DOM. A mix is { values: [4 integers], on: [4 booleans],
// locked: [4 booleans] } in OBJECTIVES order. Invariants kept by every function:
//   * the values of the ON rows sum to exactly 100, OFF rows are 0;
//   * a locked row is ON and its value never changes while it is locked;
//     OFF rows are unlocked;
//   * at least one row is ON (a switch cannot turn off the last one);
//   * an ON row is only 0 when the user set it to 0 (rounding never zeroes
//     a row that has a share).
// Loaded before app.js in the page, `require`d by the node test.

(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.Mix = api;
})(typeof self !== "undefined" ? self : this, function () {
  const OBJECTIVES = ["damage", "survivability", "support", "exploration"];
  const LABELS = { damage: "Damage", survivability: "Survivability", support: "Support", exploration: "Exploration" };
  const SHORT = { damage: "Damage", survivability: "Surv", support: "Support", exploration: "Explor" };

  const isLocked = (m, i) => !!(m.locked && m.locked[i]);
  const clone = (m) => ({ values: m.values.slice(), on: m.on.slice(), locked: m.on.map((_, i) => isLocked(m, i)) });
  const activeIdx = (m) => m.on.flatMap((on, i) => (on ? [i] : []));

  // Integers summing to exactly `total`, proportional to `weights` (>= 0),
  // by largest remainder. When every weight is 0 the split is equal. An entry
  // with a positive weight never ends at 0 while the total allows it.
  function distribute(total, weights) {
    const n = weights.length;
    if (n === 0) return [];
    const sum = weights.reduce((a, b) => a + b, 0);
    const w = sum > 0 ? weights : weights.map(() => 1);
    const wsum = sum > 0 ? sum : n;
    const exact = w.map((x) => (x * total) / wsum);
    const out = exact.map(Math.floor);
    let left = total - out.reduce((a, b) => a + b, 0);
    const order = exact
      .map((x, i) => [x - Math.floor(x), i])
      .sort((a, b) => b[0] - a[0] || a[1] - b[1]);
    for (let k = 0; left > 0; k = (k + 1) % n, left--) out[order[k][1]]++;
    // A positive share must not be rounded away: take a unit from the largest.
    const positive = w.reduce((c, x) => c + (x > 0 ? 1 : 0), 0);
    if (total >= positive) {
      for (let i = 0; i < n; i++) {
        if (w[i] > 0 && out[i] === 0) {
          let big = 0;
          for (let j = 1; j < n; j++) if (out[j] > out[big]) big = j;
          out[big]--;
          out[i]++;
        }
      }
    }
    return out;
  }

  function defaultMix() {
    return { values: [40, 20, 20, 20], on: [true, true, true, true], locked: [false, false, false, false] };
  }

  // Free rows can move: ON and not locked.
  const freeIdx = (m) => m.on.flatMap((on, i) => (on && !isLocked(m, i) ? [i] : []));
  const lockedSum = (m) => m.values.reduce((a, v, i) => a + (m.on[i] && isLocked(m, i) ? v : 0), 0);

  // A free row can move only while another free row can absorb the change.
  function canMove(mix, i) {
    return mix.on[i] && !isLocked(mix, i) && freeIdx(mix).length > 1;
  }

  // Why the gauge and field of row `i` are disabled, or "".
  function moveReason(mix, i) {
    if (!mix.on[i]) return "";
    if (isLocked(mix, i)) return "Unlock to change it";
    return canMove(mix, i) ? "" : "Unlock another row to change this one";
  }

  // Sets free row `i` to `value` (rounded, clamped to 0..available, where
  // available is 100 minus the locked rows) and spreads the rest over the
  // other FREE rows proportionally to their current values (equally when they
  // are all 0). A locked row, an OFF row, or a row without a free partner is
  // left alone.
  function setValue(mix, i, value) {
    const m = clone(mix);
    if (!canMove(m, i)) return m;
    const others = freeIdx(m).filter((j) => j !== i);
    const available = 100 - lockedSum(m);
    const v = Math.min(available, Math.max(0, Math.round(Number(value) || 0)));
    const shares = distribute(available - v, others.map((j) => m.values[j]));
    m.values[i] = v;
    others.forEach((j, k) => { m.values[j] = shares[k]; });
    return m;
  }

  const MAX_LOCKED = 2;
  const lockedCount = (m) => m.on.filter((on, i) => on && isLocked(m, i)).length;

  // Locking needs an ON, unlocked row, at most MAX_LOCKED locked rows in all
  // and at least two free rows afterwards.
  function canLock(mix, i) {
    return mix.on[i] && !isLocked(mix, i) && lockedCount(mix) < MAX_LOCKED && freeIdx(mix).length - 1 >= 2;
  }

  // Tooltip of the lock button of row `i`.
  function lockTitle(mix, i) {
    if (!mix.on[i]) return "Switch it on to lock it";
    if (isLocked(mix, i)) return "Locked: click to unlock";
    if (lockedCount(mix) >= MAX_LOCKED) return "At most 2 rows can be locked at once";
    return canLock(mix, i)
      ? "Lock this percentage: only the other rows change"
      : "At least two unlocked rows are needed to change the mix";
  }

  // Locks an unlocked row when allowed, unlocks a locked one (always allowed).
  function toggleLock(mix, i) {
    const m = clone(mix);
    if (isLocked(m, i)) m.locked[i] = false;
    else if (canLock(m, i)) m.locked[i] = true;
    return m;
  }

  // The last ON row cannot be switched off, nor a locked row, nor a row when
  // no other free row can take its share. A row can be switched on only when
  // some free row has a share to give.
  function canSwitchOff(mix, i) {
    if (!mix.on[i]) return freeIdx(mix).some((j) => mix.values[j] > 0);
    return !isLocked(mix, i) && activeIdx(mix).length > 1 && freeIdx(mix).length > 1;
  }

  // Why the switch of row `i` is disabled, or "".
  function lockReason(mix, i) {
    if (canSwitchOff(mix, i)) return "";
    if (!mix.on[i]) return "Unlock a row to give this one a share";
    if (isLocked(mix, i)) return "Unlock to switch it off";
    if (activeIdx(mix).length <= 1) return "At least one objective must stay on: switch another one on first.";
    return "Unlock a row to take this share";
  }

  // Off: the row becomes 0 and its share goes to the other FREE rows
  // proportionally. On: the row takes min(round(100 / ON rows), the free
  // rows' total) from the FREE rows proportionally (at least 1).
  function toggle(mix, i) {
    const m = clone(mix);
    if (!canSwitchOff(m, i)) return m;
    if (m.on[i]) {
      m.on[i] = false;
      m.locked[i] = false;
      const rest = freeIdx(m);
      const total = rest.reduce((a, j) => a + m.values[j], 0) + m.values[i];
      const shares = distribute(total, rest.map((j) => m.values[j]));
      m.values[i] = 0;
      rest.forEach((j, k) => { m.values[j] = shares[k]; });
      return m;
    }
    const others = freeIdx(m);
    const pool = others.reduce((a, j) => a + m.values[j], 0);
    const mine = Math.max(1, Math.min(Math.round(100 / (activeIdx(m).length + 1)), pool));
    const shares = distribute(pool - mine, others.map((j) => m.values[j]));
    m.on[i] = true;
    m.locked[i] = false;
    m.values[i] = mine;
    others.forEach((j, k) => { m.values[j] = shares[k]; });
    return m;
  }

  // `/api/builds` parameter: `damage:40,survivability:20,...` for the rows
  // that are ON with a value above 0.
  function toQuery(mix) {
    return OBJECTIVES.flatMap((o, i) => (mix.on[i] && mix.values[i] > 0 ? [`${o}:${mix.values[i]}`] : [])).join(",");
  }

  // The Target applies to the Damage component only.
  function damageActive(mix) {
    return mix.on[0] && mix.values[0] > 0;
  }

  // Objective with the largest share (the first on a tie).
  function dominant(mix) {
    let best = 0;
    mix.values.forEach((v, i) => { if (v > mix.values[best]) best = i; });
    return OBJECTIVES[best];
  }

  // Sum of the ON rows (always 100 for a valid mix).
  function total(mix) {
    return mix.values.reduce((a, b, i) => a + (mix.on[i] ? b : 0), 0);
  }

  return {
    OBJECTIVES, LABELS, SHORT,
    distribute, defaultMix, setValue, toggle, canSwitchOff, lockReason,
    canMove, moveReason, canLock, lockTitle, toggleLock,
    toQuery, damageActive, dominant, total,
  };
});
