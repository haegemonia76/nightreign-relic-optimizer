"use strict";
// Run with: node app/tests/js/applyplan.test.js   (cargo test does not need it)
const assert = require("node:assert/strict");
const { applyDialogPlan } = require("../../assets/applyplan.js");

const t = (name, fn) => { fn(); console.log("ok -", name); };

t("permission given, nothing to replace: effect only, no replace, nothing stored", () => {
  assert.deepEqual(applyDialogPlan({ confirmed: true, undoAvailable: false }),
    { paragraphs: ["effect"], replace: false, storePermission: false });
});
t("first use: the same dialog carries the permission and stores it", () => {
  assert.deepEqual(applyDialogPlan({ confirmed: false, undoAvailable: false }),
    { paragraphs: ["effect", "permission"], replace: false, storePermission: true });
});
t("earlier apply undoable: the same dialog says it is replaced and sends replace", () => {
  assert.deepEqual(applyDialogPlan({ confirmed: true, undoAvailable: true }),
    { paragraphs: ["effect", "replace"], replace: true, storePermission: false });
});
t("first use with an undoable apply: all three in one dialog", () => {
  assert.deepEqual(applyDialogPlan({ confirmed: false, undoAvailable: true }),
    { paragraphs: ["effect", "permission", "replace"], replace: true, storePermission: true });
});
t("missing state fields behave as not confirmed / not undoable", () => {
  assert.deepEqual(applyDialogPlan({}),
    { paragraphs: ["effect", "permission"], replace: false, storePermission: true });
});
