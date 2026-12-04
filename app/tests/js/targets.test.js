"use strict";
// Run with: node app/tests/js/targets.test.js   (cargo test does not need it)
const assert = require("node:assert/strict");
const { groupEntries, groupOptions, optionValueFor } = require("../../assets/targets.js");

let n = 0;
const test = (name, fn) => { fn(); n++; console.log("ok -", name); };

const entry = (id, group, phase) => ({ id, name: id, subtitle: "", group, phase, weakness: [] });
// Phases listed out of order on purpose.
const LIST = [
  entry("a", "a", null),
  entry("n-2", "n", 2),
  entry("b", "b", null),
  entry("n-1", "n", 1),
];

test("the select has one option per boss, a two-phase boss is not split", () => {
  assert.deepEqual(groupOptions(LIST).map((t) => t.id), ["a", "n-1", "b"]);
});

test("choosing a group picks its first phase", () => {
  assert.equal(groupOptions(LIST).find((t) => t.group === "n").id, "n-1");
});

test("a restored phase id selects the group option", () => {
  assert.equal(optionValueFor(LIST, "n-2"), "n-1");
  assert.equal(optionValueFor(LIST, "n-1"), "n-1");
  assert.equal(optionValueFor(LIST, "a"), "a");
  assert.equal(optionValueFor(LIST, ""), "");
  assert.equal(optionValueFor(LIST, "nobody"), "");
});

test("the toggle lists the phases in order", () => {
  assert.deepEqual(groupEntries(LIST, LIST[1]).map((t) => t.id), ["n-1", "n-2"]);
  assert.deepEqual(groupEntries(LIST, LIST[0]).map((t) => t.id), ["a"]);
});

console.log(`${n} tests passed`);
