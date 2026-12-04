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
  vessel: "best",   // selected vessel id (string) or "best" for the best of all vessels
  vesselScope: null, // "profile/hero" the selection belongs to
  heroes: [],
  buildToken: 0,
  pending: null,    // build waiting for confirmation
  heroSource: "manual", // "game" while the hero was taken from the mod, else "manual"
  gameHeroPending: false, // take the game hero when the hero list is next built (first connect)
  wasConnected: false,    // mod connection seen by the last state poll
  gameUpdaters: [],       // one per rendered build card: refreshes its Apply in game button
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
  if (st.mod && st.mod.eac.status === "running") {
    box.append(banner("warn", "Easy Anti-Cheat is running. Apply in game is disabled: this tool is for offline play and Seamless Co-op only."));
  }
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
  const token = ++S.buildToken;
  const box = $("results");
  const info = S.heroes.find((h) => h.key === S.hero);
  $("hero-info").textContent = info && info.vessels !== undefined ? `${info.vessels} usable vessel(s)` : "";
  const scope = `${S.profile}/${S.hero}`;
  if (S.vesselScope !== scope) {
    S.vesselScope = scope;
    S.vessel = "best";
  }
  S.gameUpdaters = [];
  if (S.state && !S.state.game_data.ready) {
    box.replaceChildren(banner("error", "Builds need the game data, which could not be loaded (see above)."));
    return;
  }
  box.replaceChildren(el("p", { class: "muted", text: "Optimising..." }));
  let data;
  try {
    data = await api(`/api/builds?profile=${S.profile}&hero=${S.hero}&objective=${S.objective}&vessel=${S.vessel}`);
  } catch (e) {
    if (token !== S.buildToken) return;
    if (S.vessel !== "best") {
      // The chosen vessel is no longer usable (for instance after reloading the save).
      S.vessel = "best";
      showBuilds();
      return;
    }
    box.replaceChildren(banner("error", e.message));
    return;
  }
  if (token !== S.buildToken) return;
  renderVessels(data.vessels);
  box.replaceChildren();
  const result = data.results[0];
  if (!data.hero_in_profile) {
    box.append(banner("warn", `${data.hero.name} has no loadout in this profile, so no vessels are known for it.`));
  }
  if (data.ownership_note) box.append(banner("warn", data.ownership_note));
  box.append(legend(data.colour_legend || []));
  if (result.builds.length === 0) {
    box.append(el("p", {
      text: data.vessel
        ? "No builds: none of your relics can be placed in this vessel for this objective."
        : "No builds: no usable vessel and relic combination was found for this hero and objective.",
    }));
    return;
  }
  if (data.vessel && result.builds.some((b) => b.slots.some((s) => s.empty))) {
    box.append(banner("warn", "This vessel has fewer matching relics than slots, so the builds below leave some slots empty."));
  }
  for (const b of result.builds) box.append(card(b, data.hero));
}

// Fills the Vessel select from the builds response: "Best of all vessels",
// then the hero's vessels grouped into hero and universal ones.
function renderVessels(vessels) {
  const sel = $("vessel-select");
  sel.replaceChildren(el("option", { value: "best", text: "Best of all vessels" }));
  for (const [label, universal] of [["Hero vessels", false], ["Universal vessels", true]]) {
    const list = vessels.filter((v) => v.universal === universal);
    if (list.length === 0) continue;
    sel.append(el("optgroup", { label }, list.map((v) => {
      const owned = v.ownership === "owned";
      const equipped = v.equipped > 0 ? ` - ${v.equipped} relic(s) equipped` : "";
      return el("option", {
        value: String(v.vessel_id),
        text: `${v.label}${owned ? equipped : " (ownership unknown)"}`,
        ...(owned ? {} : { disabled: "" }),
      });
    })));
  }
  sel.value = S.vessel;
  const chosen = vessels.find((v) => String(v.vessel_id) === S.vessel);
  $("vessel-chips").replaceChildren(...(chosen
    ? [...chosen.slot_colours.normal.map((c) => colourChip(c, false)), ...chosen.slot_colours.deep.map((c) => colourChip(c, true))]
    : []));
  $("vessel-info").textContent = chosen ? `${chosen.equipped} of 6 slots equipped in the save` : "";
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
  const save = el("button", { type: "button", text: "Add preset to save..." });
  const writable = S.loaded && S.loaded.writable;
  save.disabled = !writable;
  if (!writable) save.title = "Read-only save (.sl2): builds can only be added to .co2";
  save.onclick = () => openApply(b, hero);
  const game = el("button", { type: "button", text: "Apply in game" });
  const why = el("span", { class: "muted game-why" });
  const result = el("div", { class: "game-result", role: "status" });
  game.onclick = () => applyInGame(b, hero, game, result);
  S.gameUpdaters.push(() => {
    const { block, warn } = gameApplyState(hero);
    game.disabled = !!block;
    game.title = block || warn || "Apply this build through the in-game mod";
    why.textContent = block || warn || "";
  });
  const foot = el("div", { class: "card-foot" }, [save, game, why]);
  S.gameUpdaters[S.gameUpdaters.length - 1]();
  return el("div", { class: "card" }, [head, slots, foot, result]);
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
    const cls = [e.curse ? "curse" : "", e.stacked && !e.inert ? "stacked" : "", e.inert ? "inert" : ""].join(" ").trim();
    const pts = e.inert ? "inactive for this hero" : e.stacked ? `${fmt(e.counted)} (base ${fmt(e.score)}, does not stack)` : fmt(e.counted);
    return el("li", { class: cls }, [
      el("span", {
        class: e.description ? "label has-tip" : "label",
        text: `${e.curse ? "Curse: " : ""}${e.name}`,
        title: e.inert ? "Restricted to another hero; the relic can still be equipped but this effect is not counted." : (e.description || ""),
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
  let text;
  if (m.status === "unavailable") {
    kind = "warn";
    text = `Mod: link not running${m.link.error ? ` (${m.link.error})` : ""}`;
  } else if (m.status === "eac") {
    kind = "warn";
    text = `Mod: Easy Anti-Cheat detected (${m.eac.components.join(", ")}); Apply in game is disabled`;
  } else if (m.connected) {
    kind = "ok";
    text = `Mod: connected (mod ${m.mod_version}, game ${m.game_version})`;
    if (m.hero) text += `; selected hero (game): ${m.hero.name}`;
    if (m.character_loaded === true) text += "; character loaded";
    else if (m.character_loaded === false) text += "; no character loaded yet";
  } else {
    text = `Mod: waiting for the game (link file ${m.link.file || "?"})`;
  }
  if (m.eac.status === "unknown") {
    kind = kind === "ok" ? "warn" : kind;
    text += "; could not check for Easy Anti-Cheat";
  }
  box.className = `mod-status ${kind}`;
  box.textContent = text;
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
  const dry = $("dry-run").checked;
  if (!m || m.status === "unavailable") return { block: "The mod link is not running." };
  if (!m.connected) return { block: "The mod is not connected: start the game through me3 with the mod." };
  if (m.eac.status === "running") return { block: "Easy Anti-Cheat detected: Apply in game is disabled." };
  if (m.eac.status === "unknown" && !dry) return { block: "Could not check for Easy Anti-Cheat." };
  if (m.character_loaded === null || m.character_loaded === undefined) {
    return { block: "Waiting for the mod to report the game's state." };
  }
  if (!m.character_loaded) return { block: "No character is loaded in the game: load it and stay in the Hold." };
  return {};
}

function updateGameButtons() {
  for (const f of S.gameUpdaters) f();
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
  const dry = $("dry-run").checked;
  if (!dry && !window.confirm(
    `Apply ${hero.name}, ${build.vessel_label} in the running game?\n\n` +
    "This REPLACES the relics currently in that vessel in the game's memory and makes it the hero's current vessel. " +
    "You must be in the Hold with the Relic Rites screen closed. " +
    "The game keeps the change and writes it at its next save; the save file is not modified by this tool. " +
    "You can undo it in this session.\n\n" +
    "It only works if nr-mod.toml next to nr_mod.dll contains allow_apply = true; otherwise the mod refuses and tells you.")) {
    return;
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
    const r = await api("/api/mod/apply", {
      profile: S.profile,
      hero: hero.key,
      vessel_id: build.vessel_id,
      relics: build.handles,
      dry_run: dry,
    });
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
    say("error", e.code === "mod_timeout"
      ? `${e.message[0].toUpperCase()}${e.message.slice(1)}. The in-game apply may not be available in this mod version. Nothing was applied.${tail}`
      : `${e.message} Nothing was applied.${tail}`);
  } finally {
    updateGameButtons();
  }
}

async function undoInGame() {
  const out = $("undo-result");
  if (!window.confirm("Restore what the last in-game apply changed? (Only works while the game has not changed that vessel since.)")) return;
  $("undo-btn").disabled = true;
  out.className = "game-result";
  out.textContent = "Waiting for the game...";
  try {
    const r = await api("/api/mod/undo", {});
    out.className = `game-result ${r.ok ? "ok" : "error"}`;
    out.textContent = r.ok ? `Restored the previous relics in the game.${changesSentence(r, "Restored:")} The save file (.sl2 or .co2) was not modified.` : `Undo refused or failed: ${r.error || "unknown"}.`;
  } catch (e) {
    out.className = "game-result error";
    out.textContent = `${e.message} Nothing was changed.`;
  } finally {
    await refreshState();
  }
}

function updateUndoButton() {
  const m = modState();
  const btn = $("undo-btn");
  btn.disabled = !(m && m.connected && m.undo_available && m.eac.status === "not_running");
  btn.title = btn.disabled ? "Nothing to undo (or the mod is not connected)" : "Restore the vessel as it was before the last in-game apply";
}

// Polls the state so the Mod line, the game hero and the Apply in game
// buttons follow the game. The hero is only taken on first connect.
async function refreshState() {
  if (document.hidden) return;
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
  updateGameButtons();
  updateUndoButton();
}

function wire() {
  $("load-btn").onclick = () => loadSave(false);
  $("refresh-btn").onclick = () => loadSave(true);
  $("profile-select").onchange = (ev) => { S.profile = Number(ev.target.value); loadHeroes(S.hero); };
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
  $("dry-run").onchange = updateGameButtons;
  $("undo-btn").onclick = undoInGame;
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
  renderModStatus();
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
