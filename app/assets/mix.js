"use strict";

// Build mix (ADR 0017): how much of a build should serve each objective.
//
// Pure functions, no DOM. A mix is { values: [4 integers], on: [4 booleans] }
// in OBJECTIVES order. Invariants kept by every function:
//   * the values of the ON rows sum to exactly 100, OFF rows are 0;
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

  const clone = (m) => ({ values: m.values.slice(), on: m.on.slice() });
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
    return { values: [40, 20, 20, 20], on: [true, true, true, true] };
  }

  // Shown as chips in this order. Each preset's values are integers summing to 100;
  // the objectives it does not list are switched off (at most 3 of the 4).
  const PRESETS = [
    { id: "balanced", label: "Balanced", mix: { damage: 25, survivability: 25, support: 25, exploration: 25 } },
    { id: "damage-focus", label: "Damage focus", mix: { damage: 70, survivability: 30 } },
    { id: "glass-cannon", label: "Glass cannon", mix: { damage: 90, survivability: 10 } },
    { id: "boss-fight", label: "Boss fight", mix: { damage: 60, survivability: 40 } },
    { id: "survivability-focus", label: "Survivability focus", mix: { survivability: 70, damage: 30 } },
    { id: "tank", label: "Tank", mix: { survivability: 80, support: 20 } },
    { id: "support-focus", label: "Support focus", mix: { support: 70, survivability: 30 } },
    { id: "co-op-team", label: "Co-op team", mix: { support: 50, damage: 30, survivability: 20 } },
    { id: "exploration", label: "Exploration", mix: { exploration: 80, survivability: 20 } },
    { id: "expedition", label: "Expedition", mix: { exploration: 40, damage: 30, survivability: 30 } },
  ];

  // A preset: the listed objectives are ON with their values, the rest OFF.
  function fromPreset(preset) {
    const values = OBJECTIVES.map((o) => preset.mix[o] || 0);
    return { values, on: OBJECTIVES.map((o) => preset.mix[o] !== undefined) };
  }

  // Sets row `i` to `value` (clamped to 0..100, rounded) and spreads the rest
  // over the other ON rows proportionally to their current values (equally
  // when they are all 0). A single ON row is always 100. An OFF row is left
  // alone.
  function setValue(mix, i, value) {
    const m = clone(mix);
    if (!m.on[i]) return m;
    const others = activeIdx(m).filter((j) => j !== i);
    const v = others.length === 0 ? 100 : Math.min(100, Math.max(0, Math.round(Number(value) || 0)));
    const shares = distribute(100 - v, others.map((j) => m.values[j]));
    m.values[i] = v;
    others.forEach((j, k) => { m.values[j] = shares[k]; });
    return m;
  }

  // The last ON row cannot be switched off.
  function canSwitchOff(mix, i) {
    return !mix.on[i] || activeIdx(mix).length > 1;
  }

  // Why the switch of row `i` is disabled, or "".
  function lockReason(mix, i) {
    return mix.on[i] && !canSwitchOff(mix, i)
      ? "At least one objective must stay on: switch another one on first."
      : "";
  }

  // Off: the row becomes 0 and its share goes to the other ON rows
  // proportionally. On: the row gets an equal share (100 / ON rows, rounded)
  // taken proportionally from the others.
  function toggle(mix, i) {
    const m = clone(mix);
    if (m.on[i]) {
      if (!canSwitchOff(m, i)) return m;
      m.on[i] = false;
      m.values[i] = 0;
      const rest = activeIdx(m);
      const shares = distribute(100, rest.map((j) => m.values[j]));
      rest.forEach((j, k) => { m.values[j] = shares[k]; });
      return m;
    }
    const others = activeIdx(m);
    m.on[i] = true;
    const mine = Math.round(100 / (others.length + 1));
    const shares = distribute(100 - mine, others.map((j) => m.values[j]));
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
    OBJECTIVES, LABELS, SHORT, PRESETS,
    distribute, defaultMix, fromPreset, setValue, toggle, canSwitchOff, lockReason,
    toQuery, damageActive, dominant, total,
  };
});
