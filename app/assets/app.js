"use strict";

// All text from the game and from the save is inserted with textContent only.

const S = {
  state: null,      // /api/state
  loaded: null,     // /api/load summary
  loadError: null,  // message of the last failed load
  notice: null,     // one-off success message
  profile: null,    // selected profile index
  hero: null,       // selected hero key
  objective: "damage",
  heroes: [],
  buildToken: 0,
  pending: null,    // build waiting for confirmation
};

const $ = (id) => document.getElementById(id);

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

async function api(path, body) {
  const opts = body === undefined
    ? {}
    : { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) };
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
  if (S.notice) box.append(banner("info", S.notice));
  if (!st) return;
  if (!st.install) {
    box.append(banner("error", "No Nightreign install found. Start nr-app with --game-dir pointing at the Game folder."));
  } else if (!st.game_data.ready) {
    box.append(banner("error", `Game data could not be read: ${st.game_data.error}`));
  }
  if (st.game_running) {
    box.append(banner("warn", "Nightreign appears to be running. Close the game before applying a build; the game may overwrite changes."));
  }
  if (st.saves.length === 0) {
    box.append(banner("info", "No save file found automatically. Enter the path of NR0000.sl2 or NR0000.co2 below."));
  }
  if (st.weights.error) box.append(banner("warn", st.weights.error));
  if (S.loadError) box.append(banner("error", `Save unreadable: ${S.loadError}`));
  const l = S.loaded;
  if (l) {
    if (!l.writable) {
      box.append(banner("warn", "This is an .sl2 file: it is read-only. You can see proposals, but Apply is disabled. Use the Seamless Co-op .co2 save to add presets."));
    }
    if (l.profiles.length === 0) {
      box.append(banner("warn", "This save has no populated profile."));
    }
    for (const e of l.errors) box.append(banner("warn", `Skipped an unreadable entry (${e}).`));
  }
}

function renderSaves() {
  const sel = $("save-select");
  sel.replaceChildren();
  for (const s of S.state.saves) {
    const id = s.steam_id ? `Steam ${s.steam_id}` : "Steam ?";
    const label = `${s.kind.toUpperCase()}${s.writable ? "" : " (read-only)"} - ${id} - ${when(s.modified)} - ${s.path}`;
    const o = el("option", { value: s.path, text: label });
    sel.append(o);
  }
  sel.onchange = () => { $("save-path").value = sel.value; };
  if (S.state.saves.length) $("save-path").value = sel.value;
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
  S.buildToken++;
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
    ? `${l.kind.toUpperCase()}, modified ${when(l.modified)}, ${l.profiles.length} profile(s)`
    : "";
  $("profile-section").hidden = !l || l.profiles.length === 0;
  $("results-section").hidden = $("profile-section").hidden;
  if ($("profile-section").hidden) return;

  const sel = $("profile-select");
  sel.replaceChildren();
  for (const p of l.profiles) {
    sel.append(el("option", {
      value: String(p.index),
      text: `Profile ${p.index + 1}: ${p.player_name || "(unnamed)"} - ${p.relics} relics (${p.normal_relics} normal, ${p.deep_relics} deep), ${p.presets_used} presets`,
    }));
  }
  const keep = l.profiles.find((p) => p.index === prev.profile);
  S.profile = keep ? keep.index : l.profiles[0].index;
  sel.value = String(S.profile);
  loadHeroes(prev.hero);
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
  const pick = S.heroes.find((h) => h.key === preferred) || usable[0] || S.heroes[0];
  S.hero = pick.key;
  sel.value = S.hero;
  showBuilds();
}

async function showBuilds() {
  const token = ++S.buildToken;
  const box = $("results");
  const info = S.heroes.find((h) => h.key === S.hero);
  $("hero-info").textContent = info && info.vessels !== undefined ? `${info.vessels} usable vessel(s)` : "";
  if (S.state && !S.state.game_data.ready) {
    box.replaceChildren(banner("error", "Builds need the game data, which could not be loaded (see above)."));
    return;
  }
  box.replaceChildren(el("p", { class: "muted", text: "Optimising..." }));
  let data;
  try {
    data = await api(`/api/builds?profile=${S.profile}&hero=${S.hero}&objective=${S.objective}`);
  } catch (e) {
    if (token === S.buildToken) box.replaceChildren(banner("error", e.message));
    return;
  }
  if (token !== S.buildToken) return;
  box.replaceChildren();
  const result = data.results[0];
  if (!data.hero_in_profile) {
    box.append(banner("warn", `${data.hero.name} has no loadout in this profile, so no vessels are known for it.`));
  }
  if (data.ownership_note) box.append(banner("warn", data.ownership_note));
  box.append(legend(data.colour_legend || []));
  if (result.builds.length === 0) {
    box.append(el("p", {
      text: "No builds: no usable vessel and relic combination was found for this hero and objective.",
    }));
    return;
  }
  for (const b of result.builds) box.append(card(b, data.hero));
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
  return el("div", { class: "legend muted", title: hint }, [el("span", { text: "Slot colours:" }), ...items]);
}

function card(b, hero) {
  const chips = el("span", { class: "chips" }, [
    ...b.slot_colours.normal.map((c) => colourChip(c, false)),
    ...b.slot_colours.deep.map((c) => colourChip(c, true)),
  ]);
  const head = el("div", { class: "card-head" }, [
    el("span", { class: "rank", text: `#${b.rank}` }),
    el("span", { class: "vessel", text: b.vessel_label }),
    chips,
    el("span", { class: "score", text: `Score ${fmt(b.score)}` }),
  ]);
  const slots = el("div", { class: "slots" }, b.slots.map(slotView));
  const apply = el("button", { type: "button", text: "Apply..." });
  const writable = S.loaded && S.loaded.writable;
  apply.disabled = !writable;
  if (!writable) apply.title = "Read-only save (.sl2): builds can only be added to .co2";
  apply.onclick = () => openApply(b, hero);
  const foot = el("div", { class: "card-foot" }, [apply]);
  return el("div", { class: "card" }, [head, slots, foot]);
}

function slotView(s) {
  const kind = s.deep ? "Deep" : "Normal";
  if (s.empty) {
    return el("div", { class: "slot empty" }, [el("div", { class: "slot-head", text: `${kind} slot: empty` })]);
  }
  const dot = el("span", { class: `dot c-${s.colour ? s.colour.name : "unknown"}${s.deep ? " deep" : ""}` });
  const head = el("div", { class: "slot-head" }, [
    dot,
    el("span", { class: s.caption ? "name has-tip" : "name", text: s.name, title: s.caption || "" }),
    el("span", { class: "score", text: fmt(s.score) }),
  ]);
  const list = el("ul", {}, s.effects.map((e) => {
    const cls = [e.curse ? "curse" : "", e.stacked ? "stacked" : ""].join(" ").trim();
    const pts = e.stacked ? `${fmt(e.counted)} (base ${fmt(e.score)}, does not stack)` : fmt(e.counted);
    return el("li", { class: cls }, [
      el("span", {
        class: e.description ? "label has-tip" : "label",
        text: `${e.curse ? "Curse: " : ""}${e.name}`,
        title: e.description || "",
      }),
      el("span", { class: "pts", text: pts }),
    ]);
  }));
  const also = (s.also_on || []).length
    ? el("div", { class: "also-on muted", text: `Also equipped on: ${s.also_on.map((h) => h.name).join(", ")}` })
    : null;
  return el("div", { class: "slot" }, [head, list, also]);
}

async function openApply(build, hero) {
  try { S.state = await api("/api/state"); } catch (e) { /* ignore */ }
  renderBanners();
  if (S.state && S.state.game_running) {
    window.scrollTo(0, 0);
    return;
  }
  S.pending = { build, hero };
  const obj = S.objective.slice(0, 3);
  $("preset-name").value = `NR ${hero.name} ${obj}${build.rank}`.slice(0, 18);
  $("apply-summary").textContent =
    `${hero.name}, ${build.vessel_label}, score ${fmt(build.score)}, in profile ${S.profile + 1} of ${S.loaded.path}`;
  $("apply-error").hidden = true;
  $("apply-dialog").showModal();
}

async function confirmApply(ev) {
  ev.preventDefault();
  const { build, hero } = S.pending;
  const btn = $("apply-confirm");
  btn.disabled = true;
  try {
    const r = await api("/api/apply", {
      path: S.loaded.path,
      profile: S.profile,
      hero: hero.key,
      vessel_id: build.vessel_id,
      relics: build.handles,
      name: $("preset-name").value,
    });
    $("apply-dialog").close();
    S.loaded = r.loaded;
    S.notice = `Preset added. Backup written to ${r.backup}`;
    try { S.state = await api("/api/state"); } catch (e) { /* ignore */ }
    renderBanners();
    renderLoaded({ profile: S.profile, hero: S.hero });
  } catch (e) {
    $("apply-error").textContent = e.message;
    $("apply-error").hidden = false;
  } finally {
    btn.disabled = false;
  }
}

function wire() {
  $("load-btn").onclick = () => loadSave(false);
  $("refresh-btn").onclick = () => loadSave(true);
  $("profile-select").onchange = (ev) => { S.profile = Number(ev.target.value); loadHeroes(S.hero); };
  $("hero-select").onchange = (ev) => { S.hero = ev.target.value; showBuilds(); };
  for (const tab of document.querySelectorAll("#tabs button")) {
    tab.onclick = () => {
      S.objective = tab.dataset.objective;
      for (const t of document.querySelectorAll("#tabs button")) {
        t.setAttribute("aria-selected", String(t === tab));
      }
      showBuilds();
    };
  }
  $("apply-cancel").onclick = () => $("apply-dialog").close();
  $("apply-form").onsubmit = confirmApply;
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
  renderBanners();
  if (S.state.loaded) {
    S.loaded = S.state.loaded;
    $("save-path").value = S.loaded.path;
    renderLoaded({});
  } else if (S.state.saves.length) {
    loadSave(false);
  }
}

init();
