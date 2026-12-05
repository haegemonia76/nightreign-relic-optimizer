"use strict";
// Run with: node app/tests/js/relicpins.test.js   (cargo test does not need it)
const assert = require("node:assert/strict");
const P = require("../../assets/relicpins.js");

let n = 0;
const test = (name, fn) => { fn(); n++; console.log("ok -", name); };

const scope = (over = {}) => P.scopeOf({ save: "/s/NR0000.co2", profile: 2, hero: "ironeye", vessel: "best", ...over });
const lock = (st, ...handles) => handles.reduce((s, h) => P.toggle(s, h).state, st);
const fresh = () => P.sync(P.empty(), scope());

test("toggle locks and unlocks a relic", () => {
  let st = fresh();
  let r = P.toggle(st, 11);
  assert.deepEqual(r.state.pins, [11]);
  assert.equal(P.has(r.state, 11), true);
  r = P.toggle(r.state, 11);
  assert.deepEqual(r.state.pins, []);
  assert.equal(r.refused, false);
  assert.deepEqual(st.pins, [], "the input state is untouched");
});

test("at most 5 locks: the 6th is refused with a message", () => {
  let st = lock(fresh(), 1, 2, 3, 4, 5);
  assert.equal(st.pins.length, P.MAX);
  const r = P.toggle(st, 6);
  assert.equal(r.refused, true);
  assert.match(r.message, /At most 5/);
  assert.deepEqual(r.state.pins, [1, 2, 3, 4, 5]);
  // Unlocking one makes room again.
  const freed = P.toggle(r.state, 3).state;
  assert.deepEqual(P.toggle(freed, 6).state.pins, [1, 2, 4, 5, 6]);
});

test("locks and replaced relics are cleared when the hero, the vessel, the profile or the save changes", () => {
  let st = lock(fresh(), 1, 2);
  st = P.setApplied(P.rerun(st, [1, 2, 3]).state, [1, 2], [3]);
  assert.deepEqual(st.excluded, [3]);
  for (const over of [{ hero: "wylder" }, { vessel: "3000" }, { profile: 3 }, { save: "/other/NR0000.sl2" }]) {
    const next = P.sync(st, scope(over));
    assert.deepEqual([next.pins, next.excluded], [[], []], JSON.stringify(over));
    assert.deepEqual(next.applied, { pins: [], excluded: [] });
    assert.equal(next.scope, scope(over));
  }
});

test("locks and replaced relics stay while only the mix or the target changes, and are sent again", () => {
  const st = P.rerun(lock(fresh(), 7, 9), [7, 9, 4, 5]).state;
  // The scope has no mix and no target: the same scope comes out.
  const again = P.sync(st, scope());
  assert.equal(again, st);
  assert.equal(P.query(again), "&pin=7,9&exclude=4,5");
  assert.equal(P.query(P.sync(again, scope())), "&pin=7,9&exclude=4,5");
});

test("query is empty without locks and exclusions", () => {
  assert.equal(P.query(fresh()), "");
  assert.equal(P.query(lock(fresh(), 5)), "&pin=5");
});

test("re-run rejects the unlocked relics of the shown build and accumulates them", () => {
  let st = lock(fresh(), 1, 2);
  let r = P.rerun(st, [1, 2, 3, 4, 5, 6]);
  assert.equal(r.refused, false);
  assert.deepEqual(r.state.excluded, [3, 4, 5, 6]);
  assert.deepEqual(st.excluded, [], "the input state is untouched");
  // Second round: a new build, the old rejections stay, no duplicates.
  r = P.rerun(r.state, [1, 2, 7, 8, 9, 3]);
  assert.deepEqual(r.state.excluded, [3, 4, 5, 6, 7, 8, 9]);
  assert.equal(P.query(r.state), "&pin=1,2&exclude=3,4,5,6,7,8,9");
  // Empty slots and a build without relics add nothing.
  assert.deepEqual(P.rerun(r.state, []).state.excluded, r.state.excluded);
  // Unlocking a relic before re-running rejects it too.
  const unlocked = P.toggle(st, 2).state;
  assert.deepEqual(P.rerun(unlocked, [1, 2, 3]).state.excluded, [2, 3]);
});

test("re-run is refused when the server could not take more exclusions", () => {
  const many = Array.from({ length: P.MAX_EXCLUDED }, (_, i) => 1000 + i);
  const st = lock(fresh(), 1);
  const full = P.rerun(st, many).state;
  assert.equal(full.excluded.length, P.MAX_EXCLUDED);
  const r = P.rerun(full, [1, 5]);
  assert.equal(r.refused, true);
  assert.match(r.message, /Clear the locks/);
  assert.equal(r.state, full);
});

test("the bar shows with locks, replaced relics or a result that used them", () => {
  let st = fresh();
  assert.equal(P.bar(st).visible, false);
  st = lock(st, 1, 2);
  let b = P.bar(st);
  assert.deepEqual([b.visible, b.count, b.note, b.canRerun], [true, "2 locked, 0 replaced so far", "", true]);
  st = P.setApplied(P.rerun(st, [1, 2, 3, 4]).state, [1, 2], [3, 4]);
  assert.equal(P.bar(st).count, "2 locked, 2 replaced so far");
  // Unlock everything by hand: Re-run is off, the replaced count stays.
  const unlocked = P.toggle(P.toggle(st, 1).state, 2).state;
  b = P.bar(unlocked);
  assert.deepEqual([b.visible, b.count, b.canRerun], [true, "0 locked, 2 replaced so far", false]);
});

test("Clear locks resets pins and exclusions and re-runs only when the shown results used them", () => {
  let st = lock(fresh(), 1, 2);
  let r = P.clear(st);
  assert.deepEqual([r.state.pins, r.rerun], [[], false]);
  st = P.setApplied(P.rerun(st, [1, 2, 3]).state, [1, 2], [3]);
  r = P.clear(st);
  assert.deepEqual([r.state.pins, r.state.excluded, r.rerun], [[], [], true]);
  // After the plain run the response echoes none and the bar goes away.
  assert.equal(P.bar(P.setApplied(r.state, [], [])).visible, false);
  // Only exclusions in the shown results still count as used.
  assert.equal(P.clear(P.setApplied(st, [], [3])).rerun, true);
});

test("a pin conflict is announced instead of a locked result", () => {
  const st = P.setApplied(lock(fresh(), 1, 2), [1, 2], [], true);
  assert.equal(P.bar(st).note, "No build can keep these locked relics");
  assert.equal(P.clear(st).rerun, true, "Clear locks still re-runs a plain search");
  assert.equal(P.setApplied(st, [1, 2], []).conflict, false);
  assert.equal(P.sync(st, scope({ hero: "wylder" })).conflict, false);
});

test("applied locks and exclusions follow the server's answer", () => {
  const st = P.setApplied(lock(fresh(), 4, 8), [4, 8], [1]);
  assert.deepEqual(st.applied, { pins: [4, 8], excluded: [1] });
  assert.deepEqual(P.setApplied(st, undefined, undefined).applied, { pins: [], excluded: [] });
});

console.log(`${n} tests passed`);
