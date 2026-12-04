"use strict";

// The one place that builds modal dialogs. Replaces window.alert / confirm /
// prompt and hosts the richer permission and risk dialogs. Text is only ever
// inserted as text nodes.
//
//   await Dialog.confirm({ title, body, confirmText, cancelText, danger })   -> boolean
//   await Dialog.alert({ title, body, okText })                              -> undefined
//   await Dialog.prompt({ title, body, label, value, placeholder, maxLength,
//                         validate(value) -> "" | error text })              -> string | null
//   await Dialog.custom({ ... })                                             -> { confirmed, value }
//
// custom options: title; body (string | Node | Node[] | (ctx) => Node[]);
// confirmText, cancelText (null = no cancel button); danger; role ("dialog" |
// "alertdialog"); dismissable (backdrop click cancels; Esc always cancels);
// initialFocus ("cancel" | "confirm" | "first" | Node | (ctx) => Node; default
// Cancel for danger, else the first field, else Confirm); canConfirm(ctx) ->
// bool, re-evaluated on every input/change; onConfirm(ctx) -> value, may be
// async: a thrown error is shown inline and the dialog stays open.
// ctx = { form, setError(text), update() }.
// Dialogs queue: a second one opens when the first one has closed.
const Dialog = (() => {
  let queue = Promise.resolve();
  let seq = 0;
  let locks = 0;

  const FOCUSABLE = "a[href], button, input, select, textarea, [tabindex]";

  function make(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined) n.textContent = text;
    return n;
  }

  function lockScroll(on) {
    locks += on ? 1 : -1;
    document.documentElement.classList.toggle("dlg-open", locks > 0);
  }

  function bodyNodes(body, ctx) {
    const b = typeof body === "function" ? body(ctx) : body;
    return [].concat(b === undefined || b === null ? [] : b).map((x) => {
      if (typeof x !== "string") return x;
      const p = make("p", "", x);
      return p;
    });
  }

  function tabbables(root) {
    return [...root.querySelectorAll(FOCUSABLE)].filter(
      (n) => !n.disabled && !n.hidden && n.tabIndex >= 0 && n.getClientRects().length > 0 && !n.closest("[hidden]"));
  }

  function run(opts) {
    return new Promise((resolve) => {
      const id = `dlg-${++seq}`;
      const opener = document.activeElement;
      const dlg = make("dialog", "dlg");
      dlg.setAttribute("role", opts.role || "dialog");
      dlg.setAttribute("aria-modal", "true");
      dlg.setAttribute("aria-labelledby", `${id}-title`);
      const form = make("form", "dlg-form");
      form.noValidate = false;
      const title = make("h2", "", opts.title || "");
      title.id = `${id}-title`;
      const err = make("p", "error", "");
      err.hidden = true;
      err.setAttribute("role", "alert");
      const cancelBtn = opts.cancelText === null ? null : make("button", "", opts.cancelText || "Cancel");
      if (cancelBtn) cancelBtn.type = "button";
      const okBtn = make("button", opts.danger ? "danger" : "primary", opts.confirmText || "OK");
      okBtn.type = "submit";
      const buttons = make("div", "btns buttons");
      if (cancelBtn) buttons.append(cancelBtn);
      buttons.append(okBtn);

      let busy = false;
      let done = false;
      const ctx = {
        form,
        setError(text) {
          err.textContent = text || "";
          err.hidden = !text;
        },
        update() {
          okBtn.disabled = busy || (opts.canConfirm ? !opts.canConfirm(ctx) : false);
        },
      };
      const nodes = bodyNodes(opts.body, ctx);
      const desc = nodes.length && nodes[0].tagName === "P" ? nodes[0] : null;
      if (desc) {
        desc.id = `${id}-desc`;
        dlg.setAttribute("aria-describedby", desc.id);
      }
      form.append(title, ...nodes, err, buttons);
      dlg.append(form);

      const finish = (confirmed, value) => {
        if (done) return;
        done = true;
        dlg.close();
        dlg.remove();
        lockScroll(false);
        if (opener && opener.isConnected && typeof opener.focus === "function") opener.focus();
        resolve({ confirmed, value });
      };

      form.addEventListener("submit", async (ev) => {
        ev.preventDefault();
        if (busy || okBtn.disabled) return;
        ctx.setError("");
        busy = true;
        ctx.update();
        let value;
        try {
          value = opts.onConfirm ? await opts.onConfirm(ctx) : true;
        } catch (e) {
          busy = false;
          ctx.setError(e && e.message ? e.message : String(e));
          ctx.update();
          return;
        }
        busy = false;
        finish(true, value);
      });
      if (cancelBtn) cancelBtn.addEventListener("click", () => finish(false));
      form.addEventListener("input", () => ctx.update());
      form.addEventListener("change", () => ctx.update());
      dlg.addEventListener("cancel", (ev) => {
        ev.preventDefault();
        if (!busy) finish(false);
      });
      // Backdrop click: only when both press and release hit the backdrop.
      let downOnBackdrop = false;
      dlg.addEventListener("mousedown", (ev) => { downOnBackdrop = ev.target === dlg; });
      dlg.addEventListener("click", (ev) => {
        if (opts.dismissable && ev.target === dlg && downOnBackdrop && !busy) finish(false);
      });
      dlg.addEventListener("keydown", (ev) => {
        if (ev.key !== "Tab") return;
        const list = tabbables(dlg);
        if (!list.length) { ev.preventDefault(); return; }
        const first = list[0];
        const last = list[list.length - 1];
        const at = document.activeElement;
        if (ev.shiftKey && (at === first || !dlg.contains(at))) { ev.preventDefault(); last.focus(); }
        else if (!ev.shiftKey && (at === last || !dlg.contains(at))) { ev.preventDefault(); first.focus(); }
      });

      document.body.append(dlg);
      lockScroll(true);
      ctx.update();
      dlg.showModal();
      let target = opts.initialFocus;
      if (typeof target === "function") target = target(ctx);
      if (target === "cancel") target = cancelBtn || okBtn;
      else if (target === "confirm") target = okBtn;
      else if (target === "first" || !target) {
        const field = form.querySelector("input:not([type=checkbox]):not([type=hidden]), textarea, select");
        target = opts.danger && target !== "first" ? (cancelBtn || okBtn) : (field || okBtn);
      }
      if (target.disabled) target = cancelBtn || okBtn;
      target.focus();
      if (target.select && target.type === "text") target.select();
    });
  }

  function custom(opts) {
    const job = queue.then(() => run(opts));
    queue = job.catch(() => {});
    return job;
  }

  async function confirm(o = {}) {
    const r = await custom({
      title: o.title, body: o.body, danger: o.danger,
      confirmText: o.confirmText || "OK", cancelText: o.cancelText || "Cancel",
      role: o.danger ? "alertdialog" : "dialog",
      dismissable: o.dismissable !== false,
      initialFocus: o.initialFocus,
    });
    return r.confirmed;
  }

  async function alert(o = {}) {
    await custom({
      title: o.title, body: o.body, confirmText: o.okText || "OK", cancelText: null,
      role: "alertdialog", dismissable: o.dismissable !== false, initialFocus: "confirm",
    });
  }

  async function prompt(o = {}) {
    let input;
    let field;
    const r = await custom({
      title: o.title,
      confirmText: o.confirmText || "OK", cancelText: o.cancelText || "Cancel",
      dismissable: o.dismissable !== false,
      body: (ctx) => {
        input = make("input");
        input.type = "text";
        input.value = o.value || "";
        if (o.placeholder) input.placeholder = o.placeholder;
        if (o.maxLength) input.maxLength = o.maxLength;
        const lab = make("label", "", o.label || "");
        lab.htmlFor = input.id = `dlg-in-${++seq}`;
        field = make("div", "field", "");
        field.append(lab, input);
        return [...(o.body ? bodyNodes(o.body, ctx) : []), field];
      },
      onConfirm: () => {
        const msg = o.validate ? o.validate(input.value) : "";
        if (msg) throw new Error(msg);
        return input.value;
      },
    });
    return r.confirmed ? r.value : null;
  }

  return { custom, confirm, alert, prompt };
})();
