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

test("locks are cleared when the hero, the vessel, the profile or the save changes", () => {
  const st = lock(fresh(), 1, 2);
  for (const over of [{ hero: "wylder" }, { vessel: "3000" }, { profile: 3 }, { save: "/other/NR0000.sl2" }]) {
    const next = P.sync(st, scope(over));
    assert.deepEqual(next.pins, [], JSON.stringify(over));
    assert.deepEqual(next.applied, []);
    assert.equal(next.scope, scope(over));
  }
});

test("locks stay while only the mix or the target changes, and are sent again", () => {
  const st = lock(fresh(), 7, 9);
  // The scope has no mix and no target: the same scope comes out.
  const again = P.sync(st, scope());
  assert.equal(again, st);
  assert.equal(P.query(again), "&pin=7,9");
  assert.equal(P.query(P.sync(again, scope())), "&pin=7,9");
});

test("query is empty without locks", () => {
  assert.equal(P.query(fresh()), "");
  assert.equal(P.query(lock(fresh(), 5)), "&pin=5");
});

test("the bar shows only with locks or a locked result, and says what is shown", () => {
  let st = fresh();
  assert.equal(P.bar(st).visible, false);
  st = lock(st, 1, 2);
  let b = P.bar(st);
  assert.deepEqual([b.visible, b.count, b.note, b.canRerun], [true, "2 relics locked", "", true]);
  assert.equal(P.bar(lock(fresh(), 1)).count, "1 relic locked");
  st = P.setApplied(st, [1, 2]);
  assert.equal(P.bar(st).note, "Showing builds that keep 2 locked relics");
  assert.equal(P.bar(P.setApplied(lock(fresh(), 1), [1])).note, "Showing builds that keep 1 locked relic");
  // Unlock everything by hand: the locked result is still announced.
  const unlocked = P.toggle(P.toggle(st, 1).state, 2).state;
  b = P.bar(unlocked);
  assert.deepEqual([b.visible, b.count, b.canRerun], [true, "No relics locked", false]);
});

test("Clear locks re-runs only when the shown results used locks", () => {
  let st = lock(fresh(), 1, 2);
  let r = P.clear(st);
  assert.deepEqual([r.state.pins, r.rerun], [[], false]);
  st = P.setApplied(st, [1, 2]);
  r = P.clear(st);
  assert.deepEqual([r.state.pins, r.rerun], [[], true]);
  // After the plain run the response echoes no pins and the bar goes away.
  assert.equal(P.bar(P.setApplied(r.state, [])).visible, false);
});

test("a pin conflict is announced instead of a locked result", () => {
  const st = P.setApplied(lock(fresh(), 1, 2), [1, 2], true);
  assert.equal(P.bar(st).note, "No build can keep these locked relics");
  assert.equal(P.clear(st).rerun, true, "Clear locks still re-runs a plain search");
  assert.equal(P.setApplied(st, [1, 2]).conflict, false);
  assert.equal(P.sync(st, scope({ hero: "wylder" })).conflict, false);
});

test("applied locks follow the server's answer", () => {
  const st = P.setApplied(lock(fresh(), 4, 8), [4, 8]);
  assert.deepEqual(st.applied, [4, 8]);
  assert.deepEqual(P.setApplied(st, undefined).applied, []);
});

console.log(`${n} tests passed`);
