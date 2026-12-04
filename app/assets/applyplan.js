"use strict";

// What the one "Apply in the running game?" dialog says and does (ADR 0017).
// Pure, no DOM. A real apply shows at most one dialog:
//   * the permission paragraph and the stored permission only while the
//     permission has not been given yet;
//   * the replace paragraph, and `replace: true` in the request, only while
//     an earlier in-game apply can still be undone.
(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.ApplyPlan = api;
})(typeof self !== "undefined" ? self : this, () => {
  function applyDialogPlan({ confirmed, undoAvailable }) {
    const replace = !!undoAvailable;
    const storePermission = !confirmed;
    const paragraphs = ["effect"];
    if (storePermission) paragraphs.push("permission");
    if (replace) paragraphs.push("replace");
    return { paragraphs, replace, storePermission };
  }
  return { applyDialogPlan };
});
