"use strict";
// Run with: node app/tests/js/loadstate.test.js   (cargo test does not need it)
const assert = require("node:assert/strict");
const LoadState = require("../../assets/loadstate.js");

let n = 0;
const test = (name, fn) => { fn(); n++; console.log("ok -", name); };

// Fake clock: timers fire in time order when time advances.
function harness() {
  let now = 0;
  let nextId = 1;
  const timers = new Map();
  const log = [];
  const aborts = [];
  const ls = LoadState.create({
    setTimeout: (fn, ms) => { const id = nextId++; timers.set(id, { at: now + ms, fn }); return id; },
    clearTimeout: (id) => { timers.delete(id); },
    newAbort: () => {
      const a = { aborted: false, signal: { n: aborts.length }, abort() { this.aborted = true; } };
      aborts.push(a);
      return a;
    },
    onPending: (v) => log.push(`pending:${v}`),
    onSkeleton: (v) => log.push(`skeleton:${v}`),
  });
  const advance = (ms) => {
    const end = now + ms;
    for (;;) {
      const due = [...timers.entries()].filter(([, t]) => t.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) break;
      timers.delete(due[0]);
      now = due[1].at;
      due[1].fn();
    }
    now = end;
  };
  return { ls, advance, log, aborts, timers: () => timers.size };
}

test("a fast response never shows the skeleton and renders once", () => {
  const h = harness();
  const r = h.ls.start(true);
  assert.deepEqual(h.log, ["pending:true"]);
  h.advance(149);
  assert.equal(h.ls.skeleton, false);
  assert.equal(h.ls.done(r.id), true);
  assert.deepEqual(h.log, ["pending:true", "pending:false"]);
  h.advance(1000);
  assert.deepEqual(h.log, ["pending:true", "pending:false"], "the skeleton timer was cancelled");
  assert.equal(h.timers(), 0);
});

test("a slow response shows the skeleton after 150 ms, then swaps once", () => {
  const h = harness();
  const r = h.ls.start(true);
  h.advance(150);
  assert.deepEqual(h.log, ["pending:true", "skeleton:true"]);
  assert.equal(h.ls.done(r.id), true);
  assert.deepEqual(h.log, ["pending:true", "skeleton:true", "skeleton:false", "pending:false"]);
});

test("with nothing on screen the skeleton shows at once", () => {
  const h = harness();
  h.ls.start(false);
  assert.deepEqual(h.log, ["pending:true", "skeleton:true"]);
});

test("debounce: only the last call runs, 160 ms after it", () => {
  const h = harness();
  const calls = [];
  h.ls.debounce(() => calls.push("a"));
  h.advance(100);
  h.ls.debounce(() => calls.push("b"));
  h.advance(100);
  h.ls.debounce(() => calls.push("c"));
  h.advance(159);
  assert.deepEqual(calls, []);
  assert.equal(h.ls.debouncing, true);
  h.advance(1);
  assert.deepEqual(calls, ["c"]);
  assert.equal(h.ls.debouncing, false);
});

test("an older response is dropped once a newer request started", () => {
  const h = harness();
  const first = h.ls.start(true);
  const second = h.ls.start(true);
  assert.equal(h.aborts[0].aborted, true, "the first request is aborted");
  assert.equal(h.ls.isLatest(first.id), false);
  assert.equal(h.ls.done(first.id), false, "stale response ignored");
  assert.equal(h.ls.pending, true, "still waiting for the second");
  assert.equal(h.ls.done(second.id), true);
  assert.equal(h.ls.pending, false);
  // The older one arriving after the newer one has rendered is still dropped.
  assert.equal(h.ls.done(first.id), false);
});

test("a debounced change supersedes the request in flight right away", () => {
  const h = harness();
  const r = h.ls.start(true);
  h.advance(60);
  h.ls.debounce(() => {});
  assert.equal(h.aborts[0].aborted, true);
  assert.equal(h.ls.done(r.id), false, "its response must not render a stale mix");
  assert.equal(h.ls.pending, true, "the dimmed state stays until the new result");
});

test("the pending episode and its skeleton timer span restarts", () => {
  const h = harness();
  h.ls.start(true);
  h.advance(100);
  h.ls.debounce(() => {});
  h.advance(60); // debounce fires nothing here (callback is a no-op)
  h.ls.start(true);
  h.advance(50);
  // 150 ms since the first request: the skeleton came up once, not twice.
  assert.deepEqual(h.log, ["pending:true", "skeleton:true"]);
});

test("a skeleton already showing stays across superseding requests", () => {
  const h = harness();
  const a = h.ls.start(true);
  h.advance(150);
  const b = h.ls.start(true);
  assert.equal(h.ls.done(a.id), false);
  assert.deepEqual(h.log, ["pending:true", "skeleton:true"], "no flash back to builds");
  assert.equal(h.ls.done(b.id), true);
});

test("invalidate and reset", () => {
  const h = harness();
  const r = h.ls.start(true);
  h.ls.invalidate();
  assert.equal(h.ls.done(r.id), false);
  assert.equal(h.ls.pending, true, "invalidate leaves the screen alone");
  h.ls.reset();
  assert.deepEqual(h.log, ["pending:true", "pending:false"]);
  assert.equal(h.timers(), 0);
});

test("start cancels a waiting debounce", () => {
  const h = harness();
  const calls = [];
  h.ls.debounce(() => calls.push("late"));
  h.ls.start(true);
  h.advance(500);
  assert.deepEqual(calls, []);
});

console.log(`${n} tests passed`);
