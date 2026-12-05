"use strict";
// Run with: node app/tests/js/targets.test.js   (cargo test does not need it)
const assert = require("node:assert/strict");
const { groupEntries, groupOptions, optionValueFor, fitBadge } = require("../../assets/targets.js");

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

test("a relic badge names the strongest fit and lists the others in the title", () => {
  assert.equal(fitBadge({ kind: "weak", labels: ["Holy"], others: [] }).text, "Weak: Holy");
  assert.equal(fitBadge({ kind: "resisted", labels: ["Fire", "Magic"], others: [] }).text, "Resisted: Fire, Magic");
  assert.equal(fitBadge({ kind: "status_low", labels: ["Poison"], others: [] }).text, "Low resistance: Poison");
  assert.equal(fitBadge({ kind: "status_resisted", labels: ["Scarlet Rot"], others: [] }).cls, "fit-resisted");
  const b = fitBadge({ kind: "weak", labels: ["Holy"], others: [{ kind: "resisted", label: "Fire" }, { kind: "status_low", label: "Sleep" }] });
  assert.equal(b.cls, "fit-weak");
  assert.equal(b.title, "Weak: Holy. Also: Resisted: Fire; Low resistance: Sleep");
});

test("a neutral relic or no target shows no badge", () => {
  assert.equal(fitBadge({ kind: "neutral", labels: [], others: [] }), null);
  assert.equal(fitBadge(undefined), null);
  assert.equal(fitBadge({ kind: "weak", labels: [], others: [] }), null);
});

console.log(`${n} tests passed`);
