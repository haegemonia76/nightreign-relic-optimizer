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

test("default mix", () => {
  const d = Mix.defaultMix();
  assert.deepEqual(d.values, [40, 20, 20, 20]);
  assert.deepEqual(d.on, [true, true, true, true]);
  valid(d, "default");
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
  const explo = { values: [0, 20, 0, 80], on: [false, true, false, true] };
  assert.equal(Mix.toQuery(explo), "survivability:20,exploration:80");
  const zeroed = { values: [0, 100, 0, 0], on: [true, true, false, false] };
  assert.equal(Mix.toQuery(zeroed), "survivability:100");
  assert.equal(Mix.damageActive(zeroed), false, "on but at 0");
  assert.equal(Mix.damageActive(Mix.defaultMix()), true);
  assert.equal(Mix.damageActive(Mix.toggle(Mix.defaultMix(), 0)), false);
  assert.equal(Mix.dominant(Mix.defaultMix()), "damage");
  assert.equal(Mix.dominant(explo), "exploration");
  assert.equal(Mix.dominant({ values: [25, 25, 25, 25], on: [true, true, true, true] }), "damage");
  assert.equal(Mix.total(Mix.defaultMix()), 100);
});

// ---- Locks ----
const nLocked = (m) => m.locked.filter(Boolean).length;
function validLocks(m, ctx) {
  valid(m, ctx);
  assert.ok(nLocked(m) <= 2, `${ctx}: at most 2 locked ${JSON.stringify(m)}`);
  m.locked.forEach((l, i) => { if (l) assert.ok(m.on[i], `${ctx}: locked row is on`); });
}

test("default has nothing locked and every function keeps locked", () => {
  const d = Mix.defaultMix();
  assert.deepEqual(d.locked, [false, false, false, false]);
  const l = Mix.toggleLock(d, 0);
  assert.deepEqual(l.locked, [true, false, false, false]);
  assert.deepEqual(Mix.setValue(l, 1, 50).locked, l.locked);
  assert.deepEqual(Mix.toggle(l, 2).locked, l.locked);
  assert.deepEqual(d.locked, [false, false, false, false], "input not mutated");
  assert.deepEqual(Mix.toggleLock(l, 0).locked, d.locked, "unlock");
});

test("a locked row never changes; the free rows share the rest", () => {
  let m = Mix.toggleLock(Mix.defaultMix(), 0); // damage 40 locked
  m = Mix.setValue(m, 1, 50);
  assert.deepEqual(m.values, [40, 50, 5, 5]);
  m = Mix.setValue(m, 1, 0);
  assert.deepEqual(m.values, [40, 0, 30, 30]);
  validLocks(m, "locked");
  assert.deepEqual(Mix.setValue(m, 0, 10), m, "a locked row cannot be moved");
  assert.equal(Mix.moveReason(m, 0), "Unlock to change it");
});

test("a value is clamped to what the locked rows leave", () => {
  const m = Mix.toggleLock(Mix.defaultMix(), 0);
  const r = Mix.setValue(m, 2, 100);
  assert.deepEqual(r.values, [40, 0, 60, 0]);
  validLocks(r, "clamp");
  assert.equal(Mix.setValue(m, 2, 61).values[2], 60);
});

test("only the free rows are redistributed, equally when they are all 0", () => {
  let m = Mix.toggleLock(Mix.defaultMix(), 0);
  m = Mix.setValue(m, 1, 60);
  assert.deepEqual(m.values, [40, 60, 0, 0]);
  m = Mix.setValue(m, 1, 20);
  assert.deepEqual(m.values, [40, 20, 20, 20]);
  m = Mix.setValue(Mix.setValue(m, 1, 60), 2, 0);
  assert.deepEqual(m.values, [40, 60, 0, 0]);
  assert.deepEqual(Mix.setValue(m, 1, 20).values, [40, 20, 20, 20].map((v, i) => i === 0 ? 40 : v));
});

test("drag-start proportions are kept with locked rows", () => {
  const start = Mix.setValue(Mix.toggleLock(Mix.defaultMix(), 0), 2, 30);
  assert.deepEqual(start.values, [40, 15, 30, 15]);
  const down = Mix.setValue(start, 1, 0);
  assert.deepEqual(down.values, [40, 0, 40, 20]);
  assert.deepEqual(Mix.setValue(start, 1, 15).values, start.values);
});

test("a free row without a free partner cannot change", () => {
  let m = Mix.toggleLock(Mix.toggleLock(Mix.defaultMix(), 0), 1);
  m = Mix.toggle(m, 3); // exploration off: its share goes to support
  assert.deepEqual(m.values, [40, 20, 40, 0]);
  assert.equal(Mix.canMove(m, 2), false);
  assert.equal(Mix.moveReason(m, 2), "Unlock another row to change this one");
  assert.deepEqual(Mix.setValue(m, 2, 10), m);
  validLocks(m, "no partner");
  assert.equal(Mix.canMove(Mix.toggleLock(m, 1), 2), true);
});

test("lock refusal: at least two free rows must remain", () => {
  let m = Mix.toggle(Mix.defaultMix(), 3); // 3 rows on
  assert.equal(Mix.canLock(m, 0), true);
  m = Mix.toggleLock(m, 0);
  assert.equal(Mix.canLock(m, 1), false);
  assert.match(Mix.lockTitle(m, 1), /at least two unlocked/i);
  assert.deepEqual(Mix.toggleLock(m, 1), m, "refused");
  let two = Mix.toggle(Mix.toggle(Mix.defaultMix(), 3), 2); // 2 rows on
  assert.equal(Mix.canLock(two, 0), false);
  assert.equal(Mix.canLock(Mix.toggle(two, 1), 0), false, "single row");
  assert.equal(Mix.canLock(Mix.defaultMix(), 0), true);
});

test("at most 2 rows can be locked at once", () => {
  let m = Mix.toggleLock(Mix.toggleLock(Mix.defaultMix(), 0), 1);
  assert.deepEqual(m.locked, [true, true, false, false]);
  for (const i of [2, 3]) {
    assert.equal(Mix.canLock(m, i), false);
    assert.equal(Mix.lockTitle(m, i), "At most 2 rows can be locked at once");
    assert.deepEqual(Mix.toggleLock(m, i), m);
  }
  assert.equal(Mix.lockTitle(m, 0), "Locked: click to unlock");
  m = Mix.toggleLock(m, 0); // unlocking is always allowed
  assert.deepEqual(m.locked, [false, true, false, false]);
  assert.equal(Mix.canLock(m, 3), true);
  assert.equal(Mix.lockTitle(Mix.toggle(Mix.defaultMix(), 3), 3), "Switch it on to lock it");
});

test("switch off: blocked while locked, spreads over the free rows only", () => {
  let m = Mix.toggleLock(Mix.defaultMix(), 0);
  assert.equal(Mix.canSwitchOff(m, 0), false);
  assert.equal(Mix.lockReason(m, 0), "Unlock to switch it off");
  assert.deepEqual(Mix.toggle(m, 0), m);
  m = Mix.setValue(m, 1, 40); // [40,40,10,10]
  m = Mix.toggle(m, 2);
  assert.deepEqual(m.values, [40, 48, 0, 12]);
  validLocks(m, "off");
  const lockedAll = Mix.toggleLock(Mix.toggle(Mix.defaultMix(), 3), 0);
  assert.equal(Mix.lockReason(lockedAll, 1), "", "another free row remains");
  const two = Mix.toggleLock(Mix.toggleLock(Mix.defaultMix(), 0), 1);
  assert.equal(Mix.lockReason(two, 2), "");
  const frozen = Mix.toggle(two, 3);
  assert.equal(Mix.lockReason(frozen, 2), "Unlock a row to take this share");
  assert.equal(Mix.canSwitchOff(frozen, 2), false);
  assert.match(Mix.lockReason(Mix.toggle(Mix.toggle(Mix.toggle(Mix.defaultMix(), 0), 1), 2), 3), /at least one/i);
});

test("switch on takes from the free rows only", () => {
  let m = Mix.toggle(Mix.defaultMix(), 3); // [50,25,25,0]
  m = Mix.toggleLock(m, 0);
  const on = Mix.toggle(m, 3);
  assert.equal(on.values[0], 50);
  assert.equal(on.values[3], 25); // round(100/4) of a pool of 50
  validLocks(on, "on");
  assert.equal(on.locked[3], false);
  // Equal share of three rows, taken proportionally from the free rows.
  let big = Mix.toggle(Mix.toggle(Mix.defaultMix(), 2), 3); // 2 rows on
  big = Mix.setValue(big, 0, 90);
  assert.deepEqual(big.values, [90, 10, 0, 0]);
  const t = Mix.toggle(big, 2);
  assert.equal(t.values[2], 33);
  validLocks(t, "pool");
  // No free row with a share: the switch is disabled.
  let z = Mix.toggleLock(Mix.defaultMix(), 0);
  z = Mix.toggleLock(Mix.setValue(z, 1, 60), 1);
  z = Mix.toggle(z, 3);
  assert.deepEqual(z.values, [40, 60, 0, 0]);
  assert.equal(Mix.canSwitchOff(z, 3), false);
  assert.equal(Mix.lockReason(z, 3), "Unlock a row to give this one a share");
  assert.deepEqual(Mix.toggle(z, 3), z);
});

test("an off row is unlocked; queries ignore locked", () => {
  let m = Mix.toggleLock(Mix.defaultMix(), 1);
  m = Mix.toggleLock(m, 1);
  m = Mix.toggle(m, 1);
  assert.equal(m.on[1], false);
  assert.equal(m.locked[1], false);
  const l = Mix.toggleLock(Mix.defaultMix(), 0);
  assert.equal(Mix.toQuery(l), Mix.toQuery(Mix.defaultMix()));
  assert.equal(Mix.damageActive(l), true);
  assert.equal(Mix.dominant(l), "damage");
  assert.equal(Mix.total(l), 100);
});

test("random operations with locks keep every invariant", () => {
  let m = Mix.defaultMix();
  for (let step = 0; step < 20000; step++) {
    const i = rnd(4);
    const op = rnd(4);
    const before = m;
    if (op === 0) m = Mix.setValue(m, i, rnd(101));
    else if (op === 1) m = Mix.toggle(m, i);
    else m = Mix.toggleLock(m, i); // two of four ops: lock and unlock mix
    validLocks(m, `step ${step}`);
    before.locked.forEach((l, j) => {
      if (l && m.locked[j]) assert.equal(m.values[j], before.values[j], `step ${step}: locked ${j} unchanged`);
      if (l && !m.on[j]) assert.fail(`step ${step}: locked row switched off`);
    });
    m.on.forEach((on, j) => { if (!on) assert.equal(m.locked[j], false); });
  }
});

console.log(`${n} tests passed`);
