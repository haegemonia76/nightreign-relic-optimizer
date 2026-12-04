"use strict";
// Run with: node app/tests/js/mix.test.js   (cargo test does not need it)
const assert = require("node:assert/strict");
const Mix = require("../../assets/mix.js");

let n = 0;
const test = (name, fn) => { fn(); n++; console.log("ok -", name); };

const sumOn = (m) => m.values.reduce((a, v, i) => a + (m.on[i] ? v : 0), 0);
function valid(m, ctx) {
  assert.ok(m.on.some(Boolean), `${ctx}: one row on`);
  assert.equal(sumOn(m), 100, `${ctx}: sum ${JSON.stringify(m)}`);
  m.values.forEach((v, i) => {
    assert.ok(Number.isInteger(v) && v >= 0 && v <= 100, `${ctx}: integer ${JSON.stringify(m)}`);
    if (!m.on[i]) assert.equal(v, 0, `${ctx}: off row is 0`);
  });
}

// Deterministic generator.
let seed = 12345;
const rnd = (k) => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed % k; };

test("default and presets", () => {
  const d = Mix.defaultMix();
  assert.deepEqual(d.values, [40, 20, 20, 20]);
  assert.deepEqual(d.on, [true, true, true, true]);
  valid(d, "default");
  const p = Object.fromEntries(Mix.PRESETS.map((x) => [x.id, Mix.fromPreset(x)]));
  assert.deepEqual(p.balanced, { values: [25, 25, 25, 25], on: [true, true, true, true] });
  assert.deepEqual(p["damage-focus"], { values: [70, 30, 0, 0], on: [true, true, false, false] });
  assert.deepEqual(p.exploration, { values: [0, 20, 0, 80], on: [false, true, false, true] });
  Object.values(p).forEach((m) => valid(m, "preset"));
  assert.ok(Mix.PRESETS.length >= 10, "more presets");
  assert.equal(new Set(Mix.PRESETS.map((x) => x.id)).size, Mix.PRESETS.length, "unique ids");
  for (const x of Mix.PRESETS) {
    const vals = Object.values(x.mix);
    assert.equal(vals.reduce((a, b) => a + b, 0), 100, x.id);
    assert.ok(vals.length >= 1 && vals.every(Number.isInteger), x.id);
  }
});

test("distribute is exact, proportional and never rounds a share to zero", () => {
  assert.deepEqual(Mix.distribute(100, [1, 1, 1]), [34, 33, 33]);
  assert.deepEqual(Mix.distribute(60, [20, 20, 20]), [20, 20, 20]);
  assert.deepEqual(Mix.distribute(100, [0, 0, 0, 0]), [25, 25, 25, 25]);
  assert.deepEqual(Mix.distribute(0, [5, 7]), [0, 0]);
  assert.deepEqual(Mix.distribute(100, [200, 1]), [99, 1]);
  assert.deepEqual(Mix.distribute(100, [0, 5]), [0, 100]);
  assert.deepEqual(Mix.distribute(5, [1000, 1, 1]), [3, 1, 1]);
  assert.deepEqual(Mix.distribute(7, []), []);
});

test("moving a gauge scales the other active rows proportionally", () => {
  const m = Mix.setValue(Mix.defaultMix(), 0, 70);
  assert.deepEqual(m.values, [70, 10, 10, 10]);
  const k = Mix.setValue(Mix.defaultMix(), 1, 50); // others 40/20/20 -> 50 over 2:1:1
  assert.equal(k.values[1], 50);
  assert.equal(k.values[0], 25);
  assert.equal(k.values[2] + k.values[3], 25);
  valid(k, "moved");
  assert.deepEqual(Mix.setValue(Mix.defaultMix(), 2, 100).values, [0, 0, 100, 0]);
  assert.deepEqual(Mix.setValue(Mix.defaultMix(), 2, 250).values, [0, 0, 100, 0]);
  assert.deepEqual(Mix.setValue(Mix.defaultMix(), 2, -5).values[2], 0);
  assert.equal(Mix.setValue(Mix.defaultMix(), 2, 33.6).values[2], 34);
});

test("if all the others are 0 the remainder is split equally", () => {
  const m = { values: [100, 0, 0, 0], on: [true, true, true, true] };
  assert.deepEqual(Mix.setValue(m, 0, 40).values, [40, 20, 20, 20]);
  const two = { values: [0, 100, 0, 0], on: [true, true, false, false] };
  assert.deepEqual(Mix.setValue(two, 0, 30).values, [30, 70, 0, 0]);
  assert.deepEqual(Mix.setValue({ values: [100, 0, 0, 0], on: [true, true, true, false] }, 0, 1).values, [1, 50, 49, 0]);
});

test("a row at 0 stays 0 under proportional moves (user set it to 0)", () => {
  let m = Mix.setValue(Mix.defaultMix(), 3, 0);
  assert.equal(m.values[3], 0);
  valid(m, "zeroed");
  m = Mix.setValue(m, 0, 10);
  assert.equal(m.values[3], 0);
  assert.equal(sumOn(m), 100);
});

test("a switch off redistributes proportionally and zeroes the row", () => {
  const m = Mix.toggle(Mix.defaultMix(), 0); // 40 over 20/20/20 -> 34/33/33
  assert.equal(m.values[0], 0);
  assert.equal(m.on[0], false);
  assert.deepEqual(m.values.slice(1).sort(), [33, 33, 34]);
  valid(m, "off");
  const skewed = Mix.toggle({ values: [10, 60, 30, 0], on: [true, true, true, false] }, 0);
  assert.deepEqual(skewed.values, [0, 67, 33, 0]);
  // The others being all 0, the share is split equally.
  const z = Mix.toggle({ values: [100, 0, 0, 0], on: [true, true, true, false] }, 0);
  assert.deepEqual(z.values, [0, 50, 50, 0]);
});

test("a switch on gives an equal share taken proportionally from the others", () => {
  const off = { values: [0, 50, 50, 0], on: [false, true, true, false] };
  const m = Mix.toggle(off, 0); // 100/3 -> 33, others 67 over 50:50
  assert.equal(m.on[0], true);
  assert.equal(m.values[0], 33);
  assert.deepEqual(m.values.slice(1, 3).sort(), [33, 34]);
  valid(m, "on");
  const four = Mix.toggle({ values: [100, 0, 0, 0], on: [true, false, false, false] }, 1);
  assert.deepEqual(four.values, [50, 50, 0, 0]);
  const skewed = Mix.toggle({ values: [80, 20, 0, 0], on: [true, true, false, false] }, 2); // 33, others 67 over 80:20
  assert.equal(skewed.values[2], 33);
  assert.deepEqual(skewed.values.slice(0, 2), [54, 13]);
});

test("at most 3 of 4 can be switched off; the last switch is disabled with a reason", () => {
  let m = Mix.defaultMix();
  for (const i of [0, 1, 2]) {
    assert.ok(Mix.canSwitchOff(m, i));
    assert.equal(Mix.lockReason(m, i), "");
    m = Mix.toggle(m, i);
    valid(m, `off ${i}`);
  }
  assert.deepEqual(m.values, [0, 0, 0, 100]);
  assert.equal(Mix.canSwitchOff(m, 3), false);
  assert.match(Mix.lockReason(m, 3), /at least one/i);
  assert.deepEqual(Mix.toggle(m, 3), m, "switching the last one off does nothing");
  // An off row can always be switched on; its own lock reason is empty.
  assert.equal(Mix.canSwitchOff(m, 0), true);
  assert.equal(Mix.lockReason(m, 0), "");
  // The last ON row is always 100 and cannot be dragged elsewhere.
  assert.deepEqual(Mix.setValue(m, 3, 10).values, [0, 0, 0, 100]);
  // Dragging an OFF row does nothing.
  assert.deepEqual(Mix.setValue(m, 0, 10), m);
});

test("random walks keep every invariant", () => {
  let m = Mix.defaultMix();
  for (let step = 0; step < 20000; step++) {
    const i = rnd(4);
    const before = JSON.stringify(m);
    if (rnd(3) === 0) {
      const wasOn = m.on[i];
      const last = wasOn && m.on.filter(Boolean).length === 1;
      const next = Mix.toggle(m, i);
      if (last) assert.equal(JSON.stringify(next), before);
      else assert.equal(next.on[i], !wasOn);
      m = next;
    } else {
      const v = rnd(101);
      const next = Mix.setValue(m, i, v);
      if (m.on[i] && m.on.filter(Boolean).length > 1) assert.equal(next.values[i], v);
      m = next;
    }
    valid(m, `step ${step}`);
    // An ON row with a share before a toggle-off keeps a positive share when
    // the remaining total allows it (no row rounded to 0 by redistribution).
  }
});

test("no row with a share is rounded to zero by a redistribution", () => {
  for (let k = 0; k < 2000; k++) {
    const values = [0, 0, 0, 0];
    let left = 100;
    const on = [true, true, true, true];
    for (let i = 0; i < 3; i++) { values[i] = 1 + rnd(Math.max(1, left - (3 - i))); left -= values[i]; if (left < 3 - i) break; }
    values[3] = 100 - values.slice(0, 3).reduce((a, b) => a + b, 0);
    if (values.some((v) => v < 1)) continue;
    const m = { values, on };
    const i = rnd(4);
    const moved = Mix.setValue(m, i, rnd(95));
    moved.values.forEach((v, j) => { if (j !== i) assert.ok(v >= 1, `${JSON.stringify(m)} -> ${JSON.stringify(moved)}`); });
    const j = rnd(4);
    const off = Mix.toggle(m, j);
    off.values.forEach((v, q) => { if (q !== j) assert.ok(v >= 1, `${JSON.stringify(m)} off ${j} -> ${JSON.stringify(off)}`); });
  }
});

test("query, damage and dominant helpers", () => {
  assert.equal(Mix.toQuery(Mix.defaultMix()), "damage:40,survivability:20,support:20,exploration:20");
  const explo = Mix.PRESETS.find((x) => x.id === "exploration");
  assert.equal(Mix.toQuery(Mix.fromPreset(explo)), "survivability:20,exploration:80");
  const zeroed = { values: [0, 100, 0, 0], on: [true, true, false, false] };
  assert.equal(Mix.toQuery(zeroed), "survivability:100");
  assert.equal(Mix.damageActive(zeroed), false, "on but at 0");
  assert.equal(Mix.damageActive(Mix.defaultMix()), true);
  assert.equal(Mix.damageActive(Mix.toggle(Mix.defaultMix(), 0)), false);
  assert.equal(Mix.dominant(Mix.defaultMix()), "damage");
  assert.equal(Mix.dominant(Mix.fromPreset(explo)), "exploration");
  assert.equal(Mix.dominant({ values: [25, 25, 25, 25], on: [true, true, true, true] }), "damage");
  assert.equal(Mix.total(Mix.defaultMix()), 100);
});

console.log(`${n} tests passed`);
