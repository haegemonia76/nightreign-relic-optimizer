"use strict";

// Loadouts tab: read-only view of what the save holds per vessel and the
// saved presets of one hero (GET /api/loadouts). Loaded after app.js and
// reuses its globals (S, el, api, colourChip, showBuilds, ...). All text from
// the game and from the save is inserted with textContent only.

const L = {
  hero: null,      // hero key shown in the list
  sub: "vessels",  // "vessels" | "presets"
  data: null,      // last /api/loadouts response
  token: 0,
  showAll: false,
};
const LOADOUT_VESSELS_SHOWN = { desktop: 4, mobile: 3 };

function setTab(tab) {
  S.tab = tab;
  $("view-optimize").hidden = tab !== "optimize";
  $("view-loadouts").hidden = tab !== "loadouts";
  for (const b of document.querySelectorAll("#nav button")) {
    b.setAttribute("aria-selected", String(b.dataset.tab === tab));
  }
  if (tab === "loadouts") showLoadouts();
}

function loMessage(text) {
  $("lo-body").replaceChildren(el("p", { class: "muted lo-msg", text }));
}

function loHeroName() {
  const h = S.heroes.find((x) => x.key === L.hero);
  return h ? h.name : "";
}

function plural(n, word) {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

// Vessels that hold relics first; the API order otherwise.
function vesselsByUse(vessels) {
  const held = (v) => v.slots.some((s) => !s.empty);
  return [...vessels.filter(held), ...vessels.filter((v) => !held(v))];
}

function renderLoHeroes() {
  const box = $("lo-heroes");
  box.replaceChildren();
  for (const h of S.heroes) {
    const sel = h.key === L.hero;
    const sub = sel && L.data && L.data.hero.key === h.key
      ? el("span", { class: "sub", text: `${plural(L.data.vessels.length, "vessel")} \u00b7 ${plural(L.data.presets.length, "preset")}` })
      : null;
    const b = el("button", { type: "button", "aria-pressed": String(sel) }, [
      el("span", { text: h.in_profile === false ? `${h.name} (not in this profile)` : h.name }),
      sub,
    ]);
    b.onclick = () => {
      L.hero = h.key;
      L.showAll = false;
      showLoadouts();
    };
    box.append(b);
  }
}

async function showLoadouts() {
  if (S.tab !== "loadouts") return;
  if (!S.loaded || S.profile === null || S.heroes.length === 0) {
    $("lo-heroes").replaceChildren();
    $("lo-title").textContent = "Existing configurations";
    loMessage(S.loaded ? "Loading..." : "Load a save file first (Optimize tab) to see its loadouts.");
    renderLoTabs();
    return;
  }
  if (!S.heroes.some((h) => h.key === L.hero)) L.hero = S.hero || S.heroes[0].key;
  const token = ++L.token;
  L.data = null;
  renderLoHeroes();
  $("lo-title").textContent = `${loHeroName()} \u00b7 existing configurations`;
  renderLoTabs();
  loMessage("Loading...");
  let data;
  try {
    data = await api(`/api/loadouts?profile=${S.profile}&hero=${L.hero}`);
  } catch (e) {
    if (token === L.token) loMessage(e.message);
    return;
  }
  if (token !== L.token) return;
  L.data = data;
  renderLoHeroes();
  renderLoTabs();
  renderLoBody();
}

function renderLoTabs() {
  const counts = { vessels: L.data ? L.data.vessels.length : null, presets: L.data ? L.data.presets.length : null };
  for (const b of document.querySelectorAll("#lo-tabs button")) {
    const k = b.dataset.lo;
    const base = k === "vessels" ? "Vessels" : "Saved presets";
    b.textContent = counts[k] === null ? base : `${base} (${counts[k]})`;
    b.setAttribute("aria-selected", String(k === L.sub));
  }
}

function slotMarker(s) {
  const colour = s.empty || !s.colour ? s.slot_colour : s.colour;
  return el("span", { class: `dot c-${colour ? colour.name : "unknown"}${s.deep ? " deep" : ""}` });
}

function slotList(slots) {
  return el("ul", { class: "lo-slots" }, slots.map((s) => {
    const cls = [s.empty ? "empty" : s.missing ? "missing" : "", s.deep ? "deep" : ""].join(" ").trim();
    const text = s.empty ? "Empty slot" : s.missing ? "Relic no longer in the save" : s.name;
    return el("li", { class: cls }, [slotMarker(s), el("span", { text })]);
  }));
}

function slotChips(slots) {
  return el("span", { class: "chips" }, slots.map((s) => colourChip(s.slot_colour || { name: "unknown", label: "Unknown" }, s.deep)));
}

function vesselCard(v) {
  const optimize = el("button", { type: "button", text: "Optimize this vessel" });
  if (v.ownership !== "owned") {
    optimize.disabled = true;
    optimize.title = "The save does not show that you own this vessel";
  }
  optimize.onclick = () => optimizeVessel(v);
  return el("article", { class: "lo-card" }, [
    el("div", { class: "lo-card-head" }, [el("h3", { text: v.label }), slotChips(v.slots)]),
    slotList(v.slots),
    el("div", { class: "lo-foot" }, [optimize]),
  ]);
}

function presetCard(p) {
  return el("article", { class: "lo-card" }, [
    el("div", { class: "lo-card-head" }, [
      el("h3", { text: p.name || "(unnamed preset)" }),
      p.vessel_label ? el("span", { class: "muted small", text: p.vessel_label }) : null,
      p.vessel_label ? slotChips(p.slots) : null,
    ]),
    slotList(p.slots),
  ]);
}

function renderLoBody() {
  const d = L.data;
  const body = $("lo-body");
  body.replaceChildren();
  if (!d.hero_in_profile) {
    loMessage(`${d.hero.name} has no loadout in this profile.`);
    return;
  }
  if (L.sub === "presets") {
    if (d.presets.length === 0) {
      loMessage("This save has no preset for this hero.");
      return;
    }
    body.append(el("div", { class: "lo-grid" }, d.presets.map(presetCard)));
    return;
  }
  if (d.vessels.length === 0) {
    loMessage("No vessel known for this hero in this profile.");
    return;
  }
  const limit = window.matchMedia("(max-width: 700px)").matches ? LOADOUT_VESSELS_SHOWN.mobile : LOADOUT_VESSELS_SHOWN.desktop;
  const ordered = vesselsByUse(d.vessels);
  const shown = L.showAll ? ordered : ordered.slice(0, limit);
  body.append(el("div", { class: "lo-grid" }, shown.map(vesselCard)));
  if (d.vessels.length > limit) {
    const more = el("button", {
      type: "button",
      class: "lo-more",
      text: L.showAll ? "Show fewer \u25b4" : `Show all ${d.vessels.length} vessels \u25be`,
    });
    more.onclick = () => { L.showAll = !L.showAll; renderLoBody(); };
    body.append(more);
  }
}

// Switches to the Optimize tab with this hero and vessel selected.
function optimizeVessel(v) {
  S.hero = L.hero;
  S.heroSource = "manual";
  S.gameHeroPending = false;
  S.vesselScope = `${S.profile}/${S.hero}`;
  S.vessel = String(v.vessel_id);
  $("hero-select").value = S.hero;
  renderHeroSource();
  setTab("optimize");
  showBuilds();
}

for (const b of document.querySelectorAll("#nav button")) b.onclick = () => setTab(b.dataset.tab);
for (const b of document.querySelectorAll("#lo-tabs button")) {
  b.onclick = () => {
    L.sub = b.dataset.lo;
    renderLoTabs();
    if (L.data) renderLoBody();
  };
}
