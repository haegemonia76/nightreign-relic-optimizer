"use strict";

// Load state of the build results: debounce, request sequence and the
// "show a skeleton only when it is slow" rule. Pure logic, no DOM: the page
// gives it timers, an abort factory and two callbacks. Tested with
// `node app/tests/js/loadstate.test.js`.
//
// A *pending episode* starts with the first request after a quiet period and
// ends when the latest request's response is handed to the page (done) or on
// reset(). During an episode the page keeps the previous builds on screen
// (dimmed, onPending(true)); if the episode is still open after
// `skeletonDelay` ms, or when nothing is on screen to keep, onSkeleton(true)
// swaps in skeleton placeholders. The response is rendered once, by the page,
// right after done(id) returned true; an older response never is.
(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory();
  else root.LoadState = factory();
})(typeof self !== "undefined" ? self : this, function () {
  const DEBOUNCE_MS = 160;
  const SKELETON_DELAY_MS = 150;

  function create(opts = {}) {
    const debounceMs = opts.debounce ?? DEBOUNCE_MS;
    const skeletonDelay = opts.skeletonDelay ?? SKELETON_DELAY_MS;
    const setTimer = opts.setTimeout || ((fn, ms) => setTimeout(fn, ms));
    const clearTimer = opts.clearTimeout || ((t) => clearTimeout(t));
    const newAbort = opts.newAbort || (() => (typeof AbortController === "function" ? new AbortController() : null));
    const onPending = opts.onPending || (() => {});
    const onSkeleton = opts.onSkeleton || (() => {});

    const st = { seq: 0, abort: null, debounce: null, skeletonTimer: null, pending: false, skeleton: false };

    function showSkeleton() {
      if (st.skeletonTimer !== null) clearTimer(st.skeletonTimer);
      st.skeletonTimer = null;
      if (!st.skeleton) {
        st.skeleton = true;
        onSkeleton(true);
      }
    }

    // Supersedes the request in flight: its response can no longer render.
    function supersede() {
      st.seq++;
      if (st.abort) st.abort.abort();
      st.abort = null;
    }

    function endEpisode() {
      if (st.skeletonTimer !== null) clearTimer(st.skeletonTimer);
      st.skeletonTimer = null;
      const wasSkeleton = st.skeleton;
      const wasPending = st.pending;
      st.pending = false;
      st.skeleton = false;
      if (wasSkeleton) onSkeleton(false);
      if (wasPending) onPending(false);
    }

    return {
      // Runs fn once, `debounce` ms after the last call. The request in
      // flight is superseded at once so that its response cannot render a
      // result for a value the user has already moved away from.
      debounce(fn) {
        if (st.debounce !== null) clearTimer(st.debounce);
        supersede();
        st.debounce = setTimer(() => {
          st.debounce = null;
          fn();
        }, debounceMs);
      },

      // Starts a request: returns { id, signal }. `hasContent` tells whether
      // builds are on screen to keep while waiting.
      start(hasContent = true) {
        if (st.debounce !== null) {
          clearTimer(st.debounce);
          st.debounce = null;
        }
        supersede();
        const abort = newAbort();
        st.abort = abort;
        if (!st.pending) {
          st.pending = true;
          onPending(true);
        }
        if (!hasContent) showSkeleton();
        else if (!st.skeleton && st.skeletonTimer === null) st.skeletonTimer = setTimer(showSkeleton, skeletonDelay);
        return { id: st.seq, signal: abort ? abort.signal : undefined };
      },

      // Whether `id` is still the latest request.
      isLatest(id) {
        return id === st.seq;
      },

      // The response of `id` arrived: true when it is the latest, in which case
      // the episode ends and the caller renders it now. False: drop it.
      done(id) {
        if (id !== st.seq) return false;
        endEpisode();
        st.abort = null;
        return true;
      },

      // The data behind the shown builds changed (new save): supersedes any
      // request without touching what is on screen.
      invalidate() {
        if (st.debounce !== null) clearTimer(st.debounce);
        st.debounce = null;
        supersede();
      },

      // Ends the episode without a response (nothing to load, results hidden).
      reset() {
        this.invalidate();
        endEpisode();
      },

      get pending() { return st.pending; },
      get skeleton() { return st.skeleton; },
      get debouncing() { return st.debounce !== null; },
    };
  }

  return { create, DEBOUNCE_MS, SKELETON_DELAY_MS };
});
