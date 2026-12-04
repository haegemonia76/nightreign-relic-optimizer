"use strict";

// All text from the game and from the save is inserted with textContent only.

const S = {
  state: null,      // /api/state
  loaded: null,     // /api/load summary
  loadError: null,  // message of the last failed load
  notice: null,     // one-off success message
  profile: null,    // selected profile index
  hero: null,       // selected hero key
  mix: Mix.defaultMix(), // build mix (mix.js), moved by the gauges of mixpanel.js
  vessel: "best",   // selected vessel id (string) or "best" for the best of all vessels
  vesselScope: null, // "profile/hero" the selection belongs to
  heroes: [],
  heroSource: "manual", // "game" while the hero was taken from the mod, else "manual"
  gameHeroPending: false, // take the game hero when the hero list is next built (first connect)
  dryTouched: false,      // the user toggled Dry run: their choice wins over the default
  wasConnected: false,    // mod connection seen by the last state poll
  tab: "optimize",  // "optimize" | "loadouts"
  data: null,       // last /api/builds response
  buildIdx: 0,      // selected build tab
  current: null,    // {build, hero} behind the Apply in game / Add preset buttons
};

const $ = (id) => document.getElementById(id);

// Sequence, debounce and skeleton timing of the /api/builds requests
// (loadstate.js). The builds on screen are dimmed while a request is pending
// and replaced by skeletons only when it is slow; see setBuildsPending.
const Loader = LoadState.create({ onPending: setBuildsPending, onSkeleton: setBuildsSkeleton });

// The Apply in game / Add preset buttons live inside the shown build card and
// are parked in the page while no card is shown, so that they stay reachable.
function parkActions() {
  $("view-optimize").append($("actions"));
}

function el(tag, props = {}, children = []) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === "class") node.className = v;
    else if (k === "text") node.textContent = v;
    else node.setAttribute(k, v);
  }
  for (const c of [].concat(children)) if (c) node.append(c);
  return node;
}

async function api(path, body, signal) {
  const opts = body === undefined
    ? {}
    : { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) };
  if (signal) opts.signal = signal;
  let resp;
  try {
    resp = await fetch(path, opts);
  } catch (e) {
    throw Object.assign(new Error("Cannot reach the local app. Is nr-app still running?"), { code: "network" });
  }
  const data = await resp.json().catch(() => ({}));
  if (!resp.ok) {
    const err = data.error || {};
    throw Object.assign(new Error(err.message || `HTTP ${resp.status}`), { code: err.code || "http" });
  }
  return data;
}

function fmt(n) {
  return (Math.round(n * 100) / 100).toString();
}

function when(secs) {
  return secs ? new Date(secs * 1000).toLocaleString() : "unknown time";
}

function banner(kind, text) {
  return el("div", { class: `banner ${kind}`, text });
}

function renderBanners() {
  const box = $("banners");
  box.replaceChildren();
  const st = S.state;
  $("game-banner").replaceChildren(...(st && st.game_running
    ? [banner("warn", "Nightreign appears to be running. Close the game before applying a build; the game may overwrite changes.")]
    : []));
  if (S.notice) box.append(banner("info", S.notice));
  if (!st) return;
  if (!st.install) {
    box.append(banner("error", "No Nightreign install found. Start nr-app with --game-dir pointing at the Game folder."));
  } else if (!st.game_data.ready) {
    box.append(banner("error", `Game data could not be read: ${st.game_data.error}`));
  }
  if (st.saves.length === 0) {
    box.append(banner("info", "No save file found automatically. Enter the path of NR0000.sl2 or NR0000.co2 below."));
  }
  if (st.weights.error) box.append(banner("warn", st.weights.error));
  if (st.mod && st.mod.eac.status === "running") {
    box.append(banner("warn", "Easy Anti-Cheat is running. Apply in game is disabled: this tool is for offline play and Seamless Co-op only."));
  }
  if (S.loadError) box.append(banner("error", `Save unreadable: ${S.loadError}`));
  const l = S.loaded;
  if (l) {
    if (l.profiles.length === 0) {
      box.append(banner("warn", "This save has no populated profile."));
    }
    for (const e of l.errors) box.append(banner("warn", `Skipped an unreadable entry (${e}).`));
  }
}

function shortSteamId(id) {
  return id.length > 9 ? `${id.slice(0, 4)}\u2026${id.slice(-4)}` : id;
}

function renderSaves() {
  const sel = $("save-select");
  sel.replaceChildren();
  for (const s of S.state.saves) {
    const id = s.steam_id ? `Steam ${shortSteamId(String(s.steam_id))}` : "Steam ?";
    const day = s.modified ? new Date(s.modified * 1000).toLocaleDateString() : "unknown date";
    const label = `${s.kind.toUpperCase()}${s.needs_risk_acceptance ? " (online)" : ""} \u00b7 ${id} \u00b7 ${day}`;
    sel.append(el("option", { value: s.path, text: label, title: s.path }));
  }
  sel.onchange = () => { $("save-path").value = sel.value; updateSaveNote(); };
  if (S.state.saves.length) $("save-path").value = sel.value;
  updateSaveNote();
}

// Grey warning under the save selector while an online save (.sl2) is chosen.
function updateSaveNote() {
  $("save-note").hidden = !/\.sl2$/i.test(chosenPath());
}

function chosenPath() {
  const typed = $("save-path").value.trim();
  return typed || $("save-select").value || "";
}

async function loadSave(keepSelection) {
  const path = chosenPath();
  if (!path) {
    S.loadError = "enter or pick a save file first";
    renderBanners();
    return;
  }
  const prev = { profile: S.profile, hero: S.hero };
  updateSaveNote();
  Loader.invalidate();
  S.notice = null;
  try {
    S.loaded = await api("/api/load", { path });
    S.loadError = null;
  } catch (e) {
    S.loaded = null;
    S.loadError = e.message;
  }
  try { S.state = await api("/api/state"); } catch (e) { /* keep the old state */ }
  renderBanners();
  renderLoaded(keepSelection ? prev : {});
}

function renderLoaded(prev) {
  const l = S.loaded;
  $("refresh-btn").disabled = !l;
  $("save-info").textContent = l
    ? `${l.kind.toUpperCase()} \u00b7 modified ${when(l.modified)} \u00b7 ${l.profiles.length} profile${l.profiles.length === 1 ? "" : "s"}`
    : "";
  $("profile-section").hidden = !l || l.profiles.length === 0;
  $("results-section").hidden = $("profile-section").hidden;
  $("weights-panel").hidden = $("profile-section").hidden;
  if ($("profile-section").hidden) {
    Loader.reset();
    $("profile-counts").textContent = "";
    updateSetupSummary();
    showLoadouts();
    return;
  }

  const sel = $("profile-select");
  sel.replaceChildren();
  for (const p of l.profiles) {
    sel.append(el("option", {
      value: String(p.index),
      text: `Profile ${p.index + 1}: ${p.player_name || "(unnamed)"}`,
    }));
  }
  const keep = l.profiles.find((p) => p.index === prev.profile);
  S.profile = keep ? keep.index : l.profiles[0].index;
  sel.value = String(S.profile);
  renderProfileCounts();
  loadHeroes(prev.hero);
}

function renderProfileCounts() {
  const p = S.loaded && S.loaded.profiles.find((x) => x.index === S.profile);
  $("profile-counts").textContent = p
    ? `${p.relics} relics: ${p.normal_relics} normal \u00b7 ${p.deep_relics} Deep of Night \u00b7 ${p.presets_used} presets`
    : "";
}

// One line for the collapsed setup section on small screens.
function updateSetupSummary() {
  const parts = [];
  if (S.loaded) {
    parts.push(S.loaded.kind.toUpperCase());
    if (S.profile !== null) parts.push(`Profile ${S.profile + 1}`);
    const h = S.heroes.find((x) => x.key === S.hero);
    if (h) parts.push(h.name);
    const v = $("vessel-select");
    if (v.selectedOptions.length && S.vessel !== "best") parts.push(v.selectedOptions[0].dataset.name || "");
  }
  $("setup-summary").textContent = parts.filter(Boolean).join(" \u00b7 ");
}

async function loadHeroes(preferred) {
  try {
    S.heroes = (await api(`/api/heroes?profile=${S.profile}`)).heroes;
  } catch (e) {
    S.heroes = [];
    $("results").replaceChildren(banner("error", e.message));
    return;
  }
  const sel = $("hero-select");
  sel.replaceChildren();
  for (const h of S.heroes) {
    const note = h.in_profile === false ? " (not in this profile)" : "";
    sel.append(el("option", { value: h.key, text: `${h.name}${note}` }));
  }
  const usable = S.heroes.filter((h) => h.in_profile !== false);
  const game = gameHero();
  let pick;
  if (S.gameHeroPending && game && usable.some((h) => h.key === game.key)) {
    pick = usable.find((h) => h.key === game.key);
    S.gameHeroPending = false;
    S.heroSource = "game";
  } else {
    pick = S.heroes.find((h) => h.key === preferred) || usable[0] || S.heroes[0];
  }
  S.hero = pick.key;
  sel.value = S.hero;
  renderHeroSource();
  showBuilds();
}

async function showBuilds() {
  const box = $("results");
  const info = S.heroes.find((h) => h.key === S.hero);
  $("hero-info").textContent = info && info.vessels !== undefined ? `${info.vessels} usable vessel(s)` : "";
  const scope = `${S.profile}/${S.hero}`;
  if (S.vesselScope !== scope) {
    S.vesselScope = scope;
    S.vessel = "best";
  }
  if (S.state && !S.state.game_data.ready) {
    Loader.reset();
    S.current = null;
    S.data = null;
    parkActions();
    clearBuildChrome();
    updateGameButtons();
    box.replaceChildren(banner("error", "Builds need the game data, which could not be loaded (see above)."));
    return;
  }
  const pins = pinsForRequest();
  // The previous builds stay on screen (dimmed) until the answer arrives or
  // the wait gets long enough for the skeleton; a newer request supersedes
  // the one in flight and only the latest answer is rendered.
  const req = Loader.start(Boolean(S.data) || box.childElementCount > 0);
  let data;
  try {
    data = await api(`/api/builds?profile=${S.profile}&hero=${S.hero}&mix=${encodeURIComponent(Mix.toQuery(S.mix))}&vessel=${S.vessel}${targetQuery()}${pins}`, undefined, req.signal);
  } catch (e) {
    if (!Loader.isLatest(req.id)) return;
    if (S.vessel !== "best") {
      // The chosen vessel is no longer usable (for instance after reloading the save).
      S.vessel = "best";
      showBuilds();
      return;
    }
    Loader.done(req.id);
    S.current = null;
    S.data = null;
    parkActions();
    clearBuildChrome();
    updateGameButtons();
    box.replaceChildren(banner("error", e.message));
    return;
  }
  if (!Loader.done(req.id)) return;
  S.data = data;
  S.buildIdx = 0;
  pinsApplied(data);
  renderVessels(data.vessels);
  renderBuilds();
}

// While builds are being recomputed the shown ones are dimmed and cannot be
// used (inert: no focus, no clicks, so no apply of a stale build).
function setBuildsPending(on) {
  for (const id of ["results", "build-tabs"]) {
    const node = $(id);
    node.classList.toggle("is-loading", on);
    node.toggleAttribute("inert", on);
    node.setAttribute("aria-busy", String(on));
  }
  if (!on) $("results").style.minHeight = "";
}

// Skeleton placeholders with the layout of the real tabs and card; the
// results box keeps its height so that the page does not jump.
function setBuildsSkeleton(on) {
  const box = $("results");
  const tabs = $("build-tabs");
  for (const node of [box, tabs]) node.classList.toggle("is-skeleton", on);
  if (!on) return;
  box.style.minHeight = `${box.offsetHeight}px`;
  S.current = null;
  S.data = null;
  parkActions();
  clearBuildChrome();
  updateGameButtons();
  tabs.replaceChildren(...[0, 1, 2, 3, 4].map(() => el("button", { type: "button", class: "skel skel-tab", tabindex: "-1", "aria-hidden": "true" })));
  box.replaceChildren(skeletonCard());
}

function skeletonCard() {
  const bar = (cls) => el("span", { class: `skel ${cls}` });
  const slot = (deep) => el("div", { class: deep ? "slot deep" : "slot" }, [
    el("div", { class: "slot-head" }, [bar("skel-name"), bar("skel-pts")]),
    el("ul", {}, [0, 1, 2].map(() => el("li", {}, [bar("skel-line")]))),
  ]);
  const head = el("div", { class: "build-head" }, [bar("skel-rank"), bar("skel-vessel"), bar("skel-chips"), bar("skel-score")]);
  const slots = el("div", { class: "slots" }, [slot(false), slot(false), slot(false), slot(true), slot(true), slot(true)]);
  return el("div", { class: "build skeleton", "aria-hidden": "true" }, [head, slots]);
}

function clearBuildChrome() {
  $("build-tabs").replaceChildren();
  $("legend").replaceChildren();
  $("apply-result").replaceChildren();
}

// The notices, build tabs, selected build and legend of S.data.
function renderBuilds() {
  const data = S.data;
  const box = $("results");
  parkActions();
  box.replaceChildren();
  clearBuildChrome();
  S.current = null;
  if (!data.hero_in_profile) {
    box.append(banner("warn", `${data.hero.name} has no loadout in this profile, so no vessels are known for it.`));
  }
  if (data.ownership_note) box.append(banner("warn", data.ownership_note));
  if (data.builds.length === 0 && data.pin_message) {
    // The locked relics fit no vessel: the reason replaces the builds; the
    // bar above keeps Clear locks within reach.
    box.append(banner("warn", data.pin_message));
    updateGameButtons();
    return;
  }
  if (data.builds.length === 0) {
    box.append(el("p", {
      text: data.vessel
        ? "No builds: none of your relics can be placed in this vessel for this build mix."
        : "No builds: no usable vessel and relic combination was found for this hero and build mix.",
    }));
    updateGameButtons();
    return;
  }
  if (data.vessel && data.builds.some((b) => b.slots.some((s) => s.empty))) {
    box.append(banner("warn", "This vessel has fewer matching relics than slots, so the builds below leave some slots empty."));
  }
  const tabs = $("build-tabs");
  data.builds.forEach((b, i) => {
    const t = el("button", { type: "button", role: "tab", "aria-selected": String(i === S.buildIdx) }, [
      el("span", { text: `Build #${b.rank}` }),
      el("b", { text: fmt(b.score) }),
    ]);
    t.onclick = () => { S.buildIdx = i; renderBuilds(); };
    tabs.append(t);
  });
  const build = data.builds[S.buildIdx];
  S.current = { build, hero: data.hero };
  box.append(card(build));
  syncPinButtons();
  $("legend").replaceChildren(legend(data.colour_legend || []));
  $("preset-btn").disabled = !(S.loaded && S.loaded.writable);
  updateGameButtons();
}

// Fills the Vessel select from the builds response: "Best of all vessels",
// then the hero's vessels grouped into hero and universal ones.
function renderVessels(vessels) {
  const sel = $("vessel-select");
  sel.replaceChildren(el("option", { value: "best", text: "Best of all vessels", "data-name": "Best vessel" }));
  for (const [label, universal] of [["Hero vessels", false], ["Universal vessels", true]]) {
    const list = vessels.filter((v) => v.universal === universal);
    if (list.length === 0) continue;
    sel.append(el("optgroup", { label }, list.map((v) => {
      const owned = v.ownership === "owned";
      return el("option", {
        value: String(v.vessel_id),
        text: `${v.label}${owned ? "" : " (ownership unknown)"}`,
        "data-name": v.label,
        ...(owned ? {} : { disabled: "" }),
      });
    })));
  }
  sel.value = S.vessel;
  const chosen = vessels.find((v) => String(v.vessel_id) === S.vessel);
  $("vessel-chips").replaceChildren(...(chosen
    ? [...chosen.slot_colours.normal.map((c) => colourChip(c, false)), ...chosen.slot_colours.deep.map((c) => colourChip(c, true))]
    : []));
  $("vessel-info").textContent = chosen
    ? `${chosen.equipped} of 6 slots equipped in the save`
    : `Builds are optimized for one vessel at a time. \u201cBest of all vessels\u201d lets the tool pick the best of ${vessels.filter((v) => v.ownership === "owned").length} usable vessels.`;
  updateSetupSummary();
}

function colourChip(c, deep) {
  return el("span", { class: `chip c-${c.name}${deep ? " deep" : ""}`, title: `${c.label} ${deep ? "deep" : "normal"} slot` });
}

// Colour legend: circles are normal slots, rounded squares deep slots.
function legend(colours) {
  const items = colours.map((c) => el("span", { class: "legend-item" }, [
    el("span", { class: `chip c-${c.name}` }),
    el("span", { text: c.label }),
  ]));
  const hint = "A relic fits a slot of its own colour; Any slots accept every colour. Circles are normal slots, squares deep slots.";
  return el("div", { class: "legend muted", title: hint }, [el("span", { text: "Slot colours" }), ...items]);
}

function card(b) {
  const chips = el("span", { class: "chips" }, [
    ...b.slot_colours.normal.map((c) => colourChip(c, false)),
    ...b.slot_colours.deep.map((c) => colourChip(c, true)),
  ]);
  const head = el("div", { class: "build-head" }, [
    el("span", { class: "rank", text: `#${b.rank}` }),
    el("span", { class: "vessel", text: b.vessel_label }),
    chips,
    targetChip(b),
    objectiveScores(b),
    el("span", { class: "score" }, [el("span", { text: "Score" }), el("b", { text: fmt(b.score) })]),
  ]);
  const slots = el("div", { class: "slots" }, b.slots.map(slotView));
  return el("div", { class: "build" }, [head, slots, $("actions")]);
}

// Small chips "Damage 8.2 · Surv 5.1": the build's score under each active
// objective alone (only when the mix has several).
function objectiveScores(b) {
  const entries = Object.entries(b.objective_scores || {});
  if (entries.length < 2) return null;
  return el("span", { class: "obj-scores", title: "Score of this build under each objective alone" },
    entries.map(([o, v]) => el("span", { class: `obj-chip o-${o}`, text: `${Mix.SHORT[o]} ${fmt(v)}` })));
}

function slotView(s) {
  const kind = s.deep ? "Deep" : "Normal";
  if (s.empty) {
    return el("div", { class: `slot empty${s.deep ? " deep" : ""}` }, [el("div", { class: "slot-head", text: `${kind} slot: empty` })]);
  }
  const dot = el("span", { class: `dot c-${s.colour ? s.colour.name : "unknown"}${s.deep ? " deep" : ""}` });
  const head = el("div", { class: "slot-head" }, [
    dot,
    el("span", { class: s.caption ? "name has-tip" : "name", text: s.name, title: s.caption || "" }),
    el("span", { class: "score", text: fmt(s.score) }),
    pinButton(s.ga_handle),
  ]);
  const list = el("ul", {}, s.effects.map((e) => {
    const cls = [e.curse ? "curse" : "", e.stacked && !e.inert ? "stacked" : "", e.inert ? "inert" : ""].join(" ").trim();
    const pts = e.inert ? "\u2014" : e.stacked ? `${fmt(e.counted)} (base ${fmt(e.score)}, does not stack)` : fmt(e.counted);
    return el("li", { class: cls }, [
      el("span", {
        class: e.description ? "label has-tip" : "label",
        text: `${e.curse ? "Curse: " : ""}${e.name}`,
        title: e.inert ? "Restricted to another hero; the relic can still be equipped but this effect is not counted." : (e.description || ""),
      }),
      el("span", { class: "pts", text: pts }),
      e.inert ? el("span", { class: "sub", text: "Inactive for this hero" }) : null,
    ]);
  }));
  const also = (s.also_on || []).length
    ? el("div", { class: "also-on", text: `Also equipped on: ${s.also_on.map((h) => h.name).join(", ")}` })
    : null;
  return el("div", { class: s.deep ? "slot deep" : "slot" }, [head, list, also]);
}

async function openApply(build, hero) {
  try { S.state = await api("/api/state"); } catch (e) { /* ignore */ }
  renderBanners();
  if (S.state && S.state.game_running) {
    window.scrollTo(0, 0);
    return;
  }
  const single = S.mix.values.filter((v, i) => S.mix.on[i] && v > 0).length === 1;
  const obj = single ? Mix.dominant(S.mix).slice(0, 3) : "mix";
  const online = !!S.loaded.needs_risk_acceptance;
  let nameInput;
  let accept;
  const summary = el("p", { text: `${hero.name}, ${build.vessel_label}, score ${fmt(build.score)}, in profile ${S.profile + 1} of ${S.loaded.path}` });
  const nameField = () => {
    nameInput = el("input", { type: "text", id: "preset-name", maxlength: "18", required: "" });
    nameInput.value = `NR ${hero.name} ${obj}${build.rank}`.slice(0, 18);
    return el("div", { class: "field" }, [el("label", { for: "preset-name", text: "Preset name" }), nameInput]);
  };
  const body = online
    ? () => [
      summary,
      el("p", {}, ["This changes ", el("code", { text: "NR0000.sl2" }), ", the save used by the online game, which is protected by Easy Anti-Cheat. FromSoftware / Bandai Namco may treat a modified save as cheating and can suspend or ban your account. The safer way is to edit the ", el("code", { text: ".co2" }), " and play offline with me3."]),
      el("p", { text: "This tool is not affiliated with FromSoftware or Bandai Namco. It is provided \u201cas is\u201d, without warranty. By continuing you accept the risk of a ban or of a lost save, and you agree that the author and contributors are not responsible or liable for any ban, suspension, loss or damage. A backup of the file is written next to it first. Close the game first." }),
      nameField(),
      el("label", { class: "check" }, [
        (accept = el("input", { type: "checkbox" })),
        el("span", { class: "box", "aria-hidden": "true" }),
        el("span", { text: "I understand and accept the risk of a ban, and that the author is not responsible" }),
      ]),
    ]
    : () => [
      summary,
      el("ul", { class: "warnings" }, [
        el("li", {}, [el("strong", { text: "Close the game first." }), " The save is rewritten and the game must not be running."]),
        el("li", { text: "A backup of the save is made next to it before anything is written." }),
        el("li", {}, ["This edits the ", el("code", { text: ".co2" }), " (Seamless Co-op). The ", el("code", { text: ".sl2" }), " is only edited after an explicit risk acceptance."]),
        el("li", { text: "Use offline or Seamless Co-op only, never with Easy Anti-Cheat enabled. Editing saves can get an online account banned." }),
        el("li", { text: "Existing vessel loadouts are left alone; a new preset is added." }),
      ]),
      nameField(),
    ];
  const r = await Dialog.custom({
    title: online ? "Edit the online save (.sl2)?" : "Add this build as a preset?",
    role: online ? "alertdialog" : "dialog",
    danger: true,
    dismissable: false,
    confirmText: online ? "Edit the .sl2" : "Add preset",
    initialFocus: online ? "cancel" : "first",
    body,
    canConfirm: online ? () => accept.checked : undefined,
    // The .sl2 request carries accept_ban_risk only because the user ticked
    // the acceptance for this very action.
    onConfirm: async () => {
      const req = {
        path: S.loaded.path,
        profile: S.profile,
        hero: hero.key,
        vessel_id: build.vessel_id,
        relics: build.handles,
        name: nameInput.value,
      };
      if (online) req.accept_ban_risk = true;
      try {
        return await api("/api/apply", req);
      } catch (e) {
        throw new Error(online ? `The .sl2 was not edited: ${e.message}` : e.message);
      }
    },
  });
  if (!r.confirmed) return;
  S.loaded = r.value.loaded;
  S.notice = `Preset added${online ? " to the .sl2" : ""}. Backup written to ${r.value.backup}`;
  try { S.state = await api("/api/state"); } catch (e) { /* ignore */ }
  renderBanners();
  renderLoaded({ profile: S.profile, hero: S.hero });
  window.scrollTo(0, 0);
}

// The mod as the game reported it, from the last /api/state poll.
function modState() {
  return (S.state && S.state.mod) || null;
}

// The hero the connected mod reports, or null.
function gameHero() {
  const m = modState();
  return m && m.connected && m.hero ? m.hero : null;
}

function renderModStatus() {
  const m = modState();
  const box = $("mod-status");
  if (!m) { box.textContent = ""; return; }
  let kind = "muted";
  const parts = [];
  if (m.status === "unavailable") {
    kind = "warn";
    parts.push(`Mod: link not running${m.link.error ? ` (${m.link.error})` : ""}`);
  } else if (m.status === "eac") {
    kind = "warn";
    parts.push(`Mod: Easy Anti-Cheat detected (${m.eac.components.join(", ")}); Apply in game is disabled`);
  } else if (m.connected) {
    kind = "ok";
    parts.push("Mod connected", `mod ${m.mod_version}`);
    parts.push(el("span", { class: "hide-sm", text: `game ${m.game_version}` }));
    if (m.hero) parts.push(`game hero ${m.hero.name}`);
    if (m.character_loaded === true) parts.push("character loaded");
    else if (m.character_loaded === false) parts.push("no character loaded yet");
  } else {
    parts.push(`Mod: waiting for the game (link file ${m.link.file || "?"})`);
  }
  if (m.eac.status === "unknown") {
    kind = kind === "ok" ? "warn" : kind;
    parts.push("could not check for Easy Anti-Cheat");
  }
  box.className = `mod-status ${kind}`;
  box.replaceChildren(el("span", { class: "mod-text" }, parts.map((p) => (typeof p === "string" ? el("span", { text: p }) : p))));
  if (m.build_hash) box.title = `build ${m.build_hash}`;
  else box.removeAttribute("title");
}

function renderHeroSource() {
  const g = gameHero();
  $("hero-source").textContent = S.heroSource === "game" ? "(from game)" : "";
  const btn = $("game-hero-btn");
  btn.hidden = !g;
  if (g) btn.textContent = `Use game hero (${g.name})`;
}

// Takes the game's hero into the picker. Only on first connect and on the
// button: the selection is never overridden otherwise.
function useGameHero() {
  const g = gameHero();
  const note = $("hero-info");
  if (!g || !S.heroes.length) return;
  const h = S.heroes.find((x) => x.key === g.key);
  if (!h || h.in_profile === false) {
    S.gameHeroPending = false;
    note.textContent = `${g.name} (the game's hero) is not in this profile`;
    return;
  }
  S.gameHeroPending = false;
  S.heroSource = "game";
  S.hero = h.key;
  $("hero-select").value = h.key;
  renderHeroSource();
  showBuilds();
}

// Whether Apply in game is possible for `hero` (a {key, name, id} object):
// `block` is the reason it is not, `warn` something to be aware of.
function gameApplyState(hero) {
  const m = modState();
  const dry = dryRun();
  if (!m || m.status === "unavailable") return { block: "The mod link is not running." };
  // The header pill already says the mod is not connected; only the tooltip repeats it.
  if (!m.connected) return { block: "The mod is not connected: start the game through me3 with the mod.", quiet: true };
  if (m.eac.status === "running") return { block: "Easy Anti-Cheat detected: Apply in game is disabled." };
  if (m.eac.status === "unknown" && !dry) return { block: "Could not check for Easy Anti-Cheat." };
  if (m.character_loaded === null || m.character_loaded === undefined) {
    return { block: "Waiting for the mod to report the game's state." };
  }
  if (!m.character_loaded) return { block: "No character is loaded in the game: load it and stay in the Hold." };
  return {};
}

function dryRun() {
  return $("dry-run").checked;
}

function applyConfirmed() {
  const m = modState();
  return !!(m && m.apply_confirmed);
}

// Dry run is checked until the user acknowledged the mod; an explicit toggle
// in this session wins over that default.
function syncDryDefault() {
  if (S.dryTouched) return;
  const want = !applyConfirmed();
  $("dry-run").checked = want;
  $("dry-run-bar").checked = want;
}

const PERMISSION_TEXT = "Apply in game writes the chosen relics into the memory of the running game (seven small checked writes, with undo). It is limited to the one game build the mod knows, is refused otherwise, and never touches your save file directly. Nothing is written for a dry run. You only confirm once.";

// Stores the permission (POST /api/mod/ack); throws a user-facing error.
async function storeAck() {
  try {
    await api("/api/mod/ack", { accept: true });
  } catch (e) {
    throw new Error(e.code === "no_config_dir"
      ? "The app has no configuration folder, so the permission cannot be stored. Nothing was allowed."
      : `${e.message} Nothing was allowed.`);
  }
  await refreshState(true);
}

// Opens the one-time permission dialog; resolves true once the
// acknowledgement was stored, false when cancelled.
async function askAck() {
  const r = await Dialog.custom({
    title: "Allow the mod to edit the running game?",
    role: "alertdialog",
    danger: true,
    dismissable: false,
    confirmText: "I understand, allow",
    initialFocus: "confirm",
    body: [PERMISSION_TEXT],
    onConfirm: storeAck,
  });
  return r.confirmed;
}

async function requestApply() {
  if (!S.current) return;
  applyInGame(S.current.build, S.current.hero, $("apply-btn"), $("apply-result"));
}

// Apply in game works on the build shown in the selected build tab.
function updateGameButtons() {
  const btn = $("apply-btn");
  const why = $("game-why");
  if (!S.current) {
    btn.disabled = true;
    btn.title = "";
    why.textContent = "";
    return;
  }
  const { block, warn, quiet } = gameApplyState(S.current.hero);
  btn.disabled = !!block;
  btn.title = block || warn || "Apply this build through the in-game mod";
  why.textContent = quiet ? "" : block || warn || "";
}

// Shows an apply plan: hero, vessel and the old -> new relic per slot.
function planView(r, hero, build) {
  const rows = (r.slots || []).map((sl) => {
    const label = `${sl.deep ? "Deep" : "Normal"} slot ${(sl.deep ? sl.slot - 3 : sl.slot) + 1}`;
    const nm = (x) => (x.empty ? "(empty)" : x.name);
    return el("li", {}, [
      el("span", { class: "label", text: `${label}: ` }),
      el("span", { text: `${nm(sl.old)} \u2192 ${nm(sl.new)}` }),
    ]);
  });
  const cur = r.plan && r.plan.old_current_vessel !== null && r.plan.old_current_vessel !== r.plan.new_current_vessel
    ? ` The hero's current vessel changes from ${r.plan.old_current_vessel} to ${r.plan.new_current_vessel}.`
    : "";
  return el("div", { class: "plan" }, [
    el("div", { class: "muted", text: `${hero.name}, ${build.vessel_label} (vessel ${r.vessel_id}):${cur}` }),
    el("ul", {}, rows),
  ]);
}

// "Changed: a; b." from the server's plain-language list (empty -> "").
function changesSentence(r, label) {
  const list = r && Array.isArray(r.changes) ? r.changes : [];
  if (!list.length) return "";
  const text = list.join("; ");
  return ` ${label} ${text.charAt(0).toUpperCase()}${text.slice(1)}.`;
}

async function applyInGame(build, hero, btn, out) {
  const dry = dryRun();
  // One dialog per real apply: effect, plus the permission while it is not
  // given yet, plus the replace notice while an earlier apply is undoable.
  const m = modState();
  const plan = ApplyPlan.applyDialogPlan({ confirmed: applyConfirmed(), undoAvailable: !!(m && m.undo_available) });
  if (!dry) {
    const text = {
      effect: "This REPLACES the relics currently in that vessel in the game's memory and makes it the hero's current vessel. " +
        "You must be in the Hold with the Relic Rites screen closed. " +
        "The game keeps the change and writes it at its next save; the save file is not modified by this tool. " +
        "You can undo it in this session.",
      permission: PERMISSION_TEXT,
      replace: "An earlier in-game apply can still be undone. Applying this build replaces it: the earlier apply stays in the game but can no longer be undone from here. " +
        "To keep the ability to undo it, cancel and press 'Undo last in-game apply' first.",
    };
    const r = await Dialog.custom({
      title: `Apply ${hero.name}, ${build.vessel_label} in the running game?`,
      role: "alertdialog",
      danger: true,
      dismissable: !plan.storePermission,
      confirmText: plan.storePermission ? "I understand, apply in game" : "Apply in game",
      body: plan.paragraphs.map((k) => text[k]),
      onConfirm: plan.storePermission ? storeAck : undefined,
    });
    if (!r.confirmed) return;
  }
  btn.disabled = true;
  out.className = "game-result";
  out.replaceChildren(document.createTextNode("Waiting for the game..."));
  const tail = " The save file (.sl2 or .co2) was not modified.";
  const say = (cls, text, extra) => {
    out.className = `game-result ${cls}`;
    out.replaceChildren(document.createTextNode(text), ...(extra ? [extra] : []));
  };
  try {
    const send = (replace) => api("/api/mod/apply", {
      profile: S.profile,
      hero: hero.key,
      vessel_id: build.vessel_id,
      relics: build.handles,
      dry_run: dry,
      replace,
    });
    const r = await send(plan.replace && !dry);
    if (!r.ok && !dry && /can still be undone/.test(r.error || "")) {
      // Stale state: no second dialog, ask for a fresh press instead.
      await refreshState(true);
      say("error", `An earlier in-game apply can still be undone and the app did not know. Nothing was applied. Press Apply in game again.${tail}`);
      return;
    }
    const warn = r.warnings && r.warnings.length ? ` ${r.warnings.join(" ")}` : "";
    if (r.ok) {
      say("ok", (dry
        ? "Dry run succeeded: nothing was written." + changesSentence(r, "The mod would change:")
        : "Applied in the running game. Open the Relic Rites screen to check it." + changesSentence(r, "Changed:")) + warn + tail,
      planView(r, hero, build));
    } else {
      say("error", `The mod refused or failed: ${r.error || "unknown"}. ${dry ? "" : "Nothing was applied unless stated above."}${warn}${tail}`);
    }
  } catch (e) {
    if (e.code === "confirmation_required") {
      say("error", `Confirmation needed: ${e.message} Nothing was applied.${tail}`);
      refreshState(true);
      return;
    }
    if (e.code === "mod_timeout") {
      say("error", `${e.message[0].toUpperCase()}${e.message.slice(1)}. The mod may be busy scanning relics. Waiting up to 2 minutes for its answer...${dry ? "" : " Look at the game before applying again."}${tail}`);
      const late = await lateAnswer();
      say(late && late.ok ? "ok" : "error", `${lateAnswerText(late, dry ? "dry run" : "apply")}${tail}`);
      refreshState(true);
    } else {
      say("error", `${e.message} Nothing was applied.${tail}`);
    }
  } finally {
    updateGameButtons();
  }
}

// After a mod_timeout the mod may still answer. Asks the app for that late
// answer every 2 s for up to 120 s; resolves with `{state: "answered", ...}`
// or null when none came.
async function lateAnswer() {
  const end = Date.now() + 120000;
  while (Date.now() < end) {
    await new Promise((resolve) => setTimeout(resolve, 2000));
    let v;
    try { v = await api("/api/mod/last-apply"); } catch (e) { return null; }
    if (v.state === "answered") return v;
    if (v.state === "none") return null;
  }
  return null;
}

// What the user reads once the late answer (or its absence) is known.
function lateAnswerText(late, what) {
  if (!late) return "The mod did not answer within 2 minutes. Look at the game before trying again.";
  const secs = fmt((late.answered_after_ms || 0) / 1000);
  if (!late.ok) return `The mod answered after ${secs} s: refused: ${late.error || "unknown"}.`;
  if (what === "dry run") return `The mod answered after ${secs} s: dry run succeeded, nothing was written.`;
  if (what === "undo") return `The mod answered after ${secs} s: restored the previous relics in the game.`;
  return `The mod answered after ${secs} s: applied in the running game. Open the Relic Rites screen to check it.`;
}

async function undoInGame() {
  const out = $("apply-result");
  if (!applyConfirmed() && !(await askAck())) return;
  $("undo-btn").disabled = true;
  out.className = "game-result";
  out.textContent = "Waiting for the game...";
  try {
    const r = await api("/api/mod/undo", {});
    out.className = `game-result ${r.ok ? "ok" : "error"}`;
    out.textContent = r.ok ? `Restored the previous relics in the game.${changesSentence(r, "Restored:")} The save file (.sl2 or .co2) was not modified.` : `Undo refused or failed: ${r.error || "unknown"}.`;
  } catch (e) {
    out.className = "game-result error";
    if (e.code === "mod_timeout") {
      out.textContent = `${e.message[0].toUpperCase()}${e.message.slice(1)}. Waiting up to 2 minutes for its answer...`;
      const late = await lateAnswer();
      out.className = `game-result ${late && late.ok ? "ok" : "error"}`;
      out.textContent = lateAnswerText(late, "undo");
    } else {
      out.textContent = e.code === "confirmation_required"
        ? `Confirmation needed: ${e.message} Nothing was changed.`
        : `${e.message} Nothing was changed.`;
    }
  } finally {
    await refreshState(true);
  }
}

function updateUndoButton() {
  const m = modState();
  const off = !(m && m.connected && m.undo_available && m.eac.status === "not_running");
  const why = !m || !m.connected ? "The mod is not connected"
    : m.eac.status !== "not_running" ? "Easy Anti-Cheat is running"
    : !m.undo_available ? "Nothing to undo: no in-game apply from this session can be undone"
    : "";
  const btn = $("undo-btn");
  btn.disabled = off;
  btn.title = off ? why : "Restore the vessel as it was before the last in-game apply";
}

// Polls the state so the Mod line, the game hero and the Apply in game
// buttons follow the game. The hero is only taken on first connect.
async function refreshState(force) {
  if (document.hidden && force !== true) return;
  let st;
  try { st = await api("/api/state"); } catch (e) { return; }
  S.state = st;
  const connected = !!(st.mod && st.mod.connected);
  if (connected && !S.wasConnected) S.gameHeroPending = true;
  if (!connected) S.gameHeroPending = false;
  S.wasConnected = connected;
  if (S.gameHeroPending && gameHero() && S.heroes.length) useGameHero();
  renderModStatus();
  renderBanners();
  renderHeroSource();
  syncDryDefault();
  updateGameButtons();
  updateUndoButton();
}

function wire() {
  $("load-btn").onclick = () => loadSave(false);
  $("refresh-btn").onclick = () => loadSave(true);
  $("profile-select").onchange = (ev) => { S.profile = Number(ev.target.value); renderProfileCounts(); loadHeroes(S.hero); };
  $("hero-select").onchange = (ev) => {
    S.hero = ev.target.value;
    S.heroSource = "manual";
    S.gameHeroPending = false;
    renderHeroSource();
    showBuilds();
  };
  $("vessel-select").onchange = (ev) => {
    S.vessel = ev.target.value;
    showBuilds();
  };
  $("game-hero-btn").onclick = useGameHero;
  for (const [id, other] of [["dry-run", "dry-run-bar"], ["dry-run-bar", "dry-run"]]) {
    $(id).onchange = () => { S.dryTouched = true; $(other).checked = $(id).checked; updateGameButtons(); };
  }
  $("undo-btn").onclick = undoInGame;
  $("apply-btn").onclick = requestApply;
  $("preset-btn").onclick = () => {
    if (S.current) openApply(S.current.build, S.current.hero);
  };
  const setup = window.matchMedia("(max-width: 700px)");
  const syncSetup = () => { $("setup").open = !setup.matches; };
  syncSetup();
  setup.addEventListener("change", syncSetup);
  $("save-path").addEventListener("input", updateSaveNote);
}

async function init() {
  wire();
  try {
    S.state = await api("/api/state");
  } catch (e) {
    $("banners").replaceChildren(banner("error", e.message));
    return;
  }
  renderSaves();
  renderModStatus();
  syncDryDefault();
  S.wasConnected = !!(S.state.mod && S.state.mod.connected);
  S.gameHeroPending = S.wasConnected;
  renderHeroSource();
  renderBanners();
  setInterval(refreshState, 2000);
  if (S.state.loaded) {
    S.loaded = S.state.loaded;
    $("save-path").value = S.loaded.path;
    renderLoaded({});
  } else if (S.state.saves.length) {
    loadSave(false);
  }
}

init();
