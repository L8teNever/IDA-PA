// IDA Info – Oberfläche: Jetzt, Zeitleiste, Verlauf, Karte, Bereiche, Geräte. API: /api/v1 (docs/INFO.md).
import { $, esc, toast, openModal, sheetHead, confirmDialog } from "/dashboard/js/ui.js";

// ---------------- API ----------------
async function api(method, path, body, query) {
  const q = query ? "?" + new URLSearchParams(Object.entries(query).filter(([, v]) => v != null && v !== "")) : "";
  const init = { method, credentials: "same-origin", headers: {} };
  if (body !== undefined) { init.body = JSON.stringify(body); init.headers["content-type"] = "application/json"; }
  let r;
  try { r = await fetch("/api/v1" + path + q, init); } catch { throw new Error("Keine Verbindung"); }
  const data = await r.json().catch(() => null);
  if (!r.ok) throw new Error(data?.detail || `Fehler ${r.status}`);
  return data;
}
const get = (p, q) => api("GET", p, undefined, q);

// ---------------- Formate ----------------
const ACT = {
  auto: { ic: "directions_car", c: "#8ab4f8", t: "Auto" },
  fahrrad: { ic: "directions_bike", c: "#81c995", t: "Fahrrad" },
  gehen: { ic: "directions_walk", c: "#fde293", t: "Zu Fuß" },
  laufen: { ic: "directions_run", c: "#fbbc6e", t: "Laufen" },
  still: { ic: "self_improvement", c: "#b4b8c0", t: "Ruhig" },
  schlafen: { ic: "bedtime", c: "#c3b9f5", t: "Schlafen" },
  unterwegs: { ic: "route", c: "#78d9ec", t: "Unterwegs" },
  unbekannt: { ic: "help", c: "#9a9ca3", t: "Unbekannt" },
};
const act = (a) => ACT[a] || ACT.unbekannt;
const KEYS = {
  activity: { ic: "directions_walk", t: "Aktivität" }, zone: { ic: "location_on", t: "Bereich" }, battery: { ic: "battery_5_bar", t: "Akku" },
  charging: { ic: "power", t: "Laden" }, screen: { ic: "smartphone", t: "Bildschirm" }, wifi: { ic: "wifi", t: "WLAN" }, bt: { ic: "bluetooth", t: "Bluetooth" },
  power_save: { ic: "energy_savings_leaf", t: "Energiesparen" }, network: { ic: "signal_cellular_alt", t: "Netz" }, headphones: { ic: "headphones", t: "Kopfhörer" },
  dnd: { ic: "do_not_disturb_on", t: "Nicht stören" },
};
const DND = { aus: "aus", wichtig: "an – nur Wichtiges", wecker: "an – nur Wecker", still: "an – komplett still" };
const keyInfo = (k) => KEYS[k] || { ic: "sensors", t: k };
const COLORS = ["#8ab4f8", "#81c995", "#fde293", "#fbbc6e", "#f28b82", "#c3b9f5", "#78d9ec", "#d7aefb", "#b5d6a7", "#f6aea9"];
const colorOf = (s) => { let h = 0; for (const ch of String(s)) h = (h * 31 + ch.charCodeAt(0)) >>> 0; return COLORS[h % COLORS.length]; };
const pad = (n) => String(n).padStart(2, "0");
const hm = (t) => { const d = new Date(t); return `${pad(d.getHours())}:${pad(d.getMinutes())}`; };
const dmhm = (t) => { const d = new Date(t); return `${pad(d.getDate())}.${pad(d.getMonth() + 1)}. ${hm(t)}`; };
const isoDay = (d) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
function ago(t) {
  if (!t) return "nie";
  const s = Math.max(0, (Date.now() - t) / 1000);
  if (s < 60) return "gerade eben";
  if (s < 3600) return `vor ${Math.floor(s / 60)} Min`;
  if (s < 86400) return `vor ${Math.floor(s / 3600)} Std`;
  return `vor ${Math.floor(s / 86400)} Tagen`;
}
function dur(min) {
  if (min < 60) return `${min} Min`;
  const h = Math.floor(min / 60), m = min % 60;
  return m ? `${h} Std ${m} Min` : `${h} Std`;
}
const stateText = (k, v) => {
  if (k === "activity") return act(v).t;
  if (k === "battery") return `${v} %`;
  if (k === "dnd") return DND[v] || v || "–";
  if (["charging", "screen", "power_save", "headphones"].includes(k)) return v === "on" ? "an" : "aus";
  return v || "–";
};

// ---------------- Zustand ----------------
const TABS = [["jetzt", "my_location", "Jetzt"], ["zeitleiste", "timeline", "Zeitleiste"], ["verlauf", "monitoring", "Verlauf"],
  ["karte", "map", "Karte"], ["bereiche", "fence", "Bereiche"], ["geraete", "smartphone", "Geräte"]];
const S = { tab: (location.hash.slice(1) || "jetzt"), device: localStorage.getItem("info.device") || "", day: isoDay(new Date()), me: null, devices: [], zones: [] };
let map = null, layers = null, cleanup = null;

function newMap(el, opts = {}) {
  if (map) { map.remove(); map = null; }
  map = L.map(el, { zoomControl: true, attributionControl: true, ...opts }).setView([48.85, 9.6], 9);
  // Karte komplett lokal: eine PMTiles-Datei auf dem eigenen Server, gezeichnet im Browser (keine fremden Kachel-Server)
  const mi = S.me?.map;
  if (mi && window.protomapsL) {
    protomapsL.leafletLayer({ url: "/api/v1/map.pmtiles", flavor: "dark", lang: "de", maxDataZoom: mi.maxzoom || 15, maxZoom: 19,
      attribution: "© OpenStreetMap · Protomaps" }).addTo(map);
  } else {
    const hint = L.control({ position: "topright" });
    hint.onAdd = () => { const d = L.DomUtil.create("div", "if-maphint"); d.innerHTML = `<span class="ms sm">map</span> Noch keine Offline-Karte – unter <a href="#geraete">Geräte</a> laden`; return d; };
    hint.addTo(map);
  }
  layers = L.layerGroup().addTo(map);
  const ro = new ResizeObserver(() => map?.invalidateSize());
  ro.observe(el);
  map.on("unload", () => ro.disconnect());
  return map;
}
function zoneLayer(z, opts = {}) {
  const style = { color: z.color || "#7fd3ff", weight: 2, fillOpacity: .12, ...opts };
  const l = z.kind === "polygon" ? L.polygon(z.points, style) : L.circle([z.lat, z.lon], { radius: z.radius, ...style });
  l.bindTooltip(esc(z.name), { direction: "center", className: "", permanent: false });
  return l;
}
const zoneBounds = (z) => z.kind === "polygon" ? L.latLngBounds(z.points) : L.latLng(z.lat, z.lon).toBounds(z.radius * 2);
const meIcon = () => L.divIcon({ className: "", html: '<div class="if-me"></div>', iconSize: [18, 18], iconAnchor: [9, 9] });
const pinIcon = (ic, c) => L.divIcon({ className: "", html: `<div class="if-pin" style="color:${c}"><span class="ms">${ic}</span></div>`, iconSize: [30, 30], iconAnchor: [15, 15] });

// ---------------- Gerüst ----------------
async function boot() {
  try {
    S.me = await get("/me");
  } catch (e) {
    $("app").innerHTML = `<div class="if-empty"><span class="ms">lock</span><div>${esc(e.message)}</div></div>`;
    return;
  }
  await loadDevices();
  S.zones = (await get("/zones").catch(() => ({ zones: [] }))).zones;
  render();
  live();
  addEventListener("hashchange", () => { const t = location.hash.slice(1); if (t && t !== S.tab) { S.tab = t; render(); } });
}
async function loadDevices() {
  S.devices = (await get("/devices").catch(() => ({ devices: [] }))).devices;
  if (S.device && !S.devices.some((d) => d.id === S.device)) S.device = "";
}

function render() {
  cleanup?.(); cleanup = null;
  if (map) { map.remove(); map = null; }
  const dev = S.devices.find((d) => d.id === S.device) || S.devices[0];
  const online = dev?.last_seen && Date.now() - dev.last_seen < 3 * 3600e3;
  $("app").innerHTML = `<div class="if-shell">
    <nav class="if-nav">
      <div class="if-brand"><img src="/info/icons/icon-192.png" alt=""><span class="if-brand-t">IDA Info</span></div>
      <div class="if-tabs">${TABS.map(([id, ic, t]) => `<button data-tab="${id}" class="${S.tab === id ? "on" : ""}" title="${t}"><span class="ms">${ic}</span><span class="if-tab-t">${t}</span></button>`).join("")}</div>
      ${dev ? `<button class="if-dev" id="pickDev" ${S.devices.length > 1 ? "" : "disabled"} title="${S.devices.length > 1 ? "Gerät wechseln" : esc(dev.name)}">
        <span class="if-dev-dot ${online ? "on" : ""}"></span><span class="if-dev-t"><b>${esc(dev.name)}</b><small>${ago(dev.last_seen)}</small></span>
        ${S.devices.length > 1 ? `<span class="ms">unfold_more</span>` : ""}</button>` : ""}
    </nav>
    <main id="view" class="if-main if-v-${S.tab}"></main></div>`;
  $("app").querySelectorAll("[data-tab]").forEach((b) => (b.onclick = () => { S.tab = b.dataset.tab; history.replaceState(null, "", "#" + S.tab); render(); }));
  $("pickDev")?.addEventListener("click", () => {
    const i = S.devices.findIndex((d) => d.id === (dev?.id));
    S.device = S.devices[(i + 1) % S.devices.length].id;
    localStorage.setItem("info.device", S.device);
    render();
  });
  const v = $("view");
  if (!S.devices.length && S.tab !== "geraete" && S.tab !== "bereiche") {
    v.innerHTML = `<div class="card"><div class="if-empty"><span class="ms">smartphone</span><div>Noch kein Handy gekoppelt.</div>
      <button class="btn-primary" id="goPair"><span class="ms">qr_code_2</span>Handy koppeln</button></div></div>`;
    $("goPair").onclick = () => { S.tab = "geraete"; render(); pairDialog(); };
    return;
  }
  ({ jetzt: viewNow, zeitleiste: viewTimeline, verlauf: viewHistory, karte: viewTrack, bereiche: viewZones, geraete: viewDevices }[S.tab] || viewNow)(v);
}
const devQ = () => ({ device: S.device });

// Live: neue Meldungen vom Handy → aktuelle Ansicht neu laden (gebremst)
function live() {
  let es, timer;
  const open = () => {
    es = new EventSource("/api/v1/events");
    es.onmessage = (m) => {
      let d = {}; try { d = JSON.parse(m.data); } catch { /* egal */ }
      clearTimeout(timer);
      timer = setTimeout(async () => {
        if (d.type === "zones") S.zones = (await get("/zones")).zones;
        if (d.type === "devices") await loadDevices();
        if (["jetzt", "geraete"].includes(S.tab) || d.type === "devices") refresh?.();
      }, 600);
    };
    es.onerror = () => { es.close(); setTimeout(open, 5000); };
  };
  open();
}
let refresh = null;

// ---------------- Jetzt ----------------
function viewNow(v) {
  v.innerHTML = `<div class="if-split">
    <div class="if-side">
      <div class="card"><div class="if-satz"><span class="ms">info</span><span id="satz" class="muted">Lade …</span></div>
        <div class="if-ask"><div class="seg-mini" id="lvl">${["grob", "normal", "genau"].map((l, i) => `<button data-l="${l}" class="${i === 0 ? "on" : ""}">${l}</button>`).join("")}</div>
        <button class="btn-primary" id="ask"><span class="ms">refresh</span>Jetzt abfragen</button></div><span class="muted small" id="askNote"></span></div>
      <div class="tiles if-tiles" id="tiles"></div>
    </div>
    <div id="nowMap" class="if-map"></div></div>`;
  newMap($("nowMap"));
  let level = "grob";
  v.querySelectorAll("#lvl button").forEach((b) => (b.onclick = () => { level = b.dataset.l; v.querySelectorAll("#lvl button").forEach((x) => x.classList.toggle("on", x === b)); }));
  let first = true;
  const show = (n) => {
    $("satz").textContent = n.satz; $("satz").classList.remove("muted");
    layers.clearLayers();
    S.zones.forEach((z) => layers.addLayer(zoneLayer(z)));
    const p = n.pos;
    if (p?.lat != null) {
      if (p.acc) layers.addLayer(L.circle([p.lat, p.lon], { radius: p.acc, color: "#7fd3ff", weight: 1, fillOpacity: .08 }));
      layers.addLayer(L.marker([p.lat, p.lon], { icon: meIcon() }).bindPopup(`<b>${esc(n.place || "Hier")}</b><br>${dmhm(p.t)} · ±${Math.round(p.acc || 0)} m`));
      if (first) map.setView([p.lat, p.lon], 15);
      first = false;
    }
    const st = n.states || {};
    const tile = (ic, label, val, sub) => `<div class="tile"><div class="tile-top"><span class="ms">${ic}</span>${esc(label)}</div><div class="tile-val">${esc(val)}</div><div class="tile-sub">${esc(sub)}</div></div>`;
    const a = st.activity ? act(st.activity.v) : null;
    const tiles = [
      tile("location_on", "Ort", n.place || (p ? `${p.lat.toFixed(4)}, ${p.lon.toFixed(4)}` : "–"), n.zones?.length ? `Bereich seit ${n.zones[0].since ? hm(n.zones[0].since) : "?"}` : p ? `Position ${ago(p.t)}` : "noch keine Position"),
      tile(a?.ic || "directions_walk", "Aktivität", a?.t || "–", st.activity ? `seit ${dmhm(st.activity.t)}` : ""),
      tile(st.charging?.v === "on" ? "battery_charging_full" : "battery_5_bar", "Akku", st.battery ? `${st.battery.v} %` : "–", st.charging ? (st.charging.v === "on" ? "lädt" : "lädt nicht") : ""),
    ];
    for (const [k, x] of Object.entries(st)) {
      if (["activity", "battery", "charging"].includes(k)) continue;
      const ki = keyInfo(k);
      tiles.push(tile(ki.ic, ki.t, stateText(k, x.v), `seit ${dmhm(x.t)}`));
    }
    tiles.push(tile("sync", "Letzte Meldung", ago(n.device.last_seen), `${n.device.app_version ? "App " + n.device.app_version + " · " : ""}${n.device.push ? "Push bereit" : "ohne Push"}`));
    $("tiles").innerHTML = tiles.join("");
  };
  refresh = async () => { try { show(await get("/now", devQ())); } catch (e) { $("satz").textContent = e.message; } };
  refresh();
  $("ask").onclick = async () => {
    const b = $("ask"); b.disabled = true; $("askNote").textContent = "frage das Handy …";
    try {
      const r = await api("POST", "/request", { device: S.device, level });
      show(r.now);
      $("askNote").textContent = r.fresh ? (r.woke ? "frisch vom Handy" : "Daten waren schon frisch") : (r.note || "letzter bekannter Stand");
      if (r.note && r.fresh) $("askNote").textContent += " · " + r.note;
    } catch (e) { $("askNote").textContent = e.message; }
    b.disabled = false;
  };
  const t = setInterval(() => refresh?.(), 60_000);
  cleanup = () => { clearInterval(t); refresh = null; };
}

// ---------------- Zeitleiste ----------------
function dayBar(onChange) {
  return `<div class="if-day"><button class="icon-btn sm" data-d="-1"><span class="ms">chevron_left</span></button>
    <input type="date" id="dayIn" value="${S.day}" max="${isoDay(new Date())}">
    <button class="icon-btn sm" data-d="1"><span class="ms">chevron_right</span></button>
    <button class="btn-tonal sm" data-d="0">Heute</button></div>`;
}
function wireDay(v, onChange) {
  v.querySelector("#dayIn").onchange = (e) => { S.day = e.target.value || isoDay(new Date()); onChange(); };
  v.querySelectorAll("[data-d]").forEach((b) => (b.onclick = () => {
    const d = +b.dataset.d;
    const x = d === 0 ? new Date() : new Date(S.day + "T12:00"); if (d) x.setDate(x.getDate() + d);
    if (x > new Date()) return;
    S.day = isoDay(x); v.querySelector("#dayIn").value = S.day; onChange();
  }));
}
function viewTimeline(v) {
  v.innerHTML = `<div class="if-split">
    <div class="if-side"><div class="card"><div class="card-head wrap"><h3><span class="ms">timeline</span>Zeitleiste</h3>${dayBar()}</div><div id="tl" class="if-tl"><div class="muted pad">Lade …</div></div></div></div>
    <div id="tlMap" class="if-map"></div></div>`;
  newMap($("tlMap"));
  let track = [], segs = [], hi = null;
  const load = async () => {
    const q = { ...devQ(), day: S.day };
    const [tl, tr] = await Promise.all([get("/timeline", q), get("/track", q)]).catch((e) => { $("tl").innerHTML = `<div class="muted pad">${esc(e.message)}</div>`; return [null, null]; });
    if (!tl) return;
    segs = tl.segments; track = tr.points;
    // kurze Wege (quer über das Schulgelände) in Metern statt „0,1 km“
    const dist = (s) => (s.meter >= 1000 ? ` · ${String(s.km).replace(".", ",")} km` : s.meter >= 10 ? ` · ${Math.round(s.meter / 10) * 10} m` : "");
    // Fahrten, die schon auf die Straße gelegt sind (route), ersetzen dort die rohen Punkte
    drawTrack(withRoutes(track, segs));
    S.zones.forEach((z) => layers.addLayer(zoneLayer(z, { fillOpacity: .06 })));
    if (!segs.length) { $("tl").innerHTML = `<div class="if-empty"><span class="ms">event_busy</span><div>Keine Daten an diesem Tag</div></div>`; return; }
    $("tl").innerHTML = segs.map((s, i) => {
      if (s.kind === "stay") {
        return `<div class="if-seg stay" data-i="${i}" style="--c:var(--accent)"><div class="tm">${hm(s.start)}</div><div class="rail"><div class="dot"><span class="ms">${s.zone_id ? "home_pin" : "location_on"}</span></div></div>
          <div class="body"><b>${esc(s.ort)}</b><small>${hm(s.start)} – ${s.open ? "jetzt" : hm(s.end)} · ${dur(s.minuten)}</small></div></div>`;
      }
      const a = act(s.aktivitaet);
      return `<div class="if-seg trip" data-i="${i}" style="--c:${a.c}"><div class="tm">${hm(s.start)}</div><div class="rail"><div class="dot"><span class="ms">${a.ic}</span></div></div>
        <div class="body"><b>${esc(a.t)}${dist(s)} · ${dur(s.minuten)}</b>${
          s.von_ort && s.von_ort === s.nach_ort
            ? `<small>in ${esc(s.von_ort)}${s.open ? " · läuft" : ""}</small>`
            // Fahrten und Wege von A nach B: wann und wo los, wann und wo angekommen
            : `<small class="if-leg"><span class="ms">trip_origin</span>${s.aktivitaet === "auto" || s.aktivitaet === "fahrrad" ? "losgefahren" : "los"} ${hm(s.start)} · ${esc(s.von_ort || "?")}</small>
               <small class="if-leg"><span class="ms">${s.open ? "more_horiz" : "flag"}</span>${s.open ? "unterwegs seit " + dur(s.minuten) : `angekommen ${hm(s.end)} · ${esc(s.nach_ort || "?")}`}</small>`
        }</div></div>`;
    }).join("");
    $("tl").querySelectorAll(".if-seg").forEach((el) => (el.onclick = () => {
      $("tl").querySelectorAll(".if-seg").forEach((x) => x.classList.toggle("sel", x === el));
      const s = segs[+el.dataset.i];
      if (hi) { map.removeLayer(hi); hi = null; }
      if (s.kind === "stay") { map.setView([s.lat, s.lon], 16); hi = L.marker([s.lat, s.lon], { icon: pinIcon("location_on", "var(--accent)") }).addTo(map); }
      else {
        const pts = s.route ? s.route.slice() : track.filter((p) => p.t >= s.start && p.t <= s.end).map((p) => [p.lat, p.lon]);
        if (!s.route) { if (s.from) pts.unshift(s.from); if (s.to) pts.push(s.to); }
        if (pts.length > 1) { hi = L.polyline(pts, { color: "#fff", weight: 6, opacity: .9 }).addTo(map); map.fitBounds(hi.getBounds(), { padding: [30, 30] }); }
      }
    }));
  };
  wireDay(v, load);
  load();
}
// Punkte einer Fahrt mit Straßen-Linie (route) durch die Linie ersetzen; Linienpunkte haben keine Zeit und kein Pünktchen
function withRoutes(track, segs) {
  const routed = segs.filter((s) => s.kind === "trip" && s.route?.length > 1);
  if (!routed.length) return track;
  const out = [];
  let r = 0;
  for (const p of track) {
    while (r < routed.length && routed[r].end < p.t) r++;
    const s = routed[r];
    if (s && p.t > s.start && p.t < s.end) {
      if (!s.done) { s.done = true; s.route.forEach(([lat, lon]) => out.push({ lat, lon, a: s.aktivitaet, line: true })); }
      continue;
    }
    out.push(p);
  }
  return out;
}
function drawTrack(pts) {
  layers.clearLayers();
  if (!pts.length) return;
  // Strecke in Stücke gleicher Aktivität, jedes in seiner Farbe. Das Stück von Punkt i-1 zu i gehört zur
  // Bewegung, mit der man bei i ankommt – sonst wäre der erste gelaufene Abschnitt noch „Ruhig“ gefärbt.
  let run = [[pts[0].lat, pts[0].lon]], cur = null;
  const flush = () => { if (run.length > 1) layers.addLayer(L.polyline(run, { color: act(cur).c, weight: 4, opacity: .85 })); };
  for (let i = 1; i < pts.length; i++) {
    const p = pts[i], a = p.a || "unbekannt", prev = pts[i - 1];
    if (cur !== null && a !== cur) { flush(); run = [[prev.lat, prev.lon]]; }
    cur = a;
    run.push([p.lat, p.lon]);
  }
  flush();
  const dots = pts.filter((p) => !p.line);
  dots.forEach((p, i) => { if (i % Math.max(1, Math.floor(dots.length / 300)) === 0) layers.addLayer(L.circleMarker([p.lat, p.lon], { radius: 2.5, color: act(p.a).c, weight: 1, fillOpacity: .9 }).bindTooltip(`${hm(p.t)}${p.a ? " · " + act(p.a).t : ""}${p.geschaetzt ? " (nach Tempo)" : ""}`)); });
  const last = pts[pts.length - 1];
  layers.addLayer(L.marker([last.lat, last.lon], { icon: meIcon() }));
  map.fitBounds(L.latLngBounds(pts.map((p) => [p.lat, p.lon])), { padding: [30, 30], maxZoom: 16 });
}

// ---------------- Verlauf ----------------
function viewHistory(v) {
  const RANGES = [["6h", 6], ["24h", 24], ["3 Tage", 72], ["7 Tage", 168], ["30 Tage", 720]];
  let hours = 24;
  v.innerHTML = `<div class="card"><div class="card-head wrap"><h3><span class="ms">monitoring</span>Verlauf</h3>
    <div class="seg-mini" id="rng">${RANGES.map(([t, h]) => `<button data-h="${h}" class="${h === hours ? "on" : ""}">${t}</button>`).join("")}</div></div>
    <div id="hist" class="if-hist"><div class="muted pad">Lade …</div></div></div>`;
  const tip = document.createElement("div"); tip.className = "if-tip"; tip.hidden = true; document.body.appendChild(tip);
  const load = async () => {
    const to = Date.now(), from = to - hours * 3600e3;
    let h;
    try { h = await get("/history", { ...devQ(), from, to }); } catch (e) { $("hist").innerHTML = `<div class="muted pad">${esc(e.message)}</div>`; return; }
    const order = ["activity", "zone", "battery", "charging", "screen", "wifi", "bt"];
    const keys = Object.keys(h.series).sort((a, b) => (order.indexOf(a) + 1 || 99) - (order.indexOf(b) + 1 || 99));
    if (!keys.length) { $("hist").innerHTML = `<div class="if-empty"><span class="ms">monitoring</span><div>Noch keine Werte</div></div>`; return; }
    const W = to - from, x = (t) => Math.max(0, Math.min(100, ((t - from) / W) * 100));
    const rows = keys.map((k) => {
      const s = h.series[k], ki = keyInfo(k);
      if (k === "battery") {
        const pts = s.map((p) => [x(Math.max(p.t, from)), 100 - (+p.v)]);
        if (pts.length) pts.push([100, pts[pts.length - 1][1]]);
        const d = pts.map((p, i) => `${i ? "L" : "M"}${p[0].toFixed(2)},${p[1].toFixed(1)}`).join(" ");
        return `<div class="if-hrow"><span class="lbl"><span class="ms">${ki.ic}</span>${ki.t}</span>
          <svg class="if-line" viewBox="0 0 100 100" preserveAspectRatio="none"><path d="${d}" fill="none" stroke="#81c995" stroke-width="2" vector-effect="non-scaling-stroke"/></svg></div>`;
      }
      const blocks = s.map((p, i) => {
        const st = Math.max(p.t, from), en = i + 1 < s.length ? s[i + 1].t : to;
        if (en <= from) return "";
        const label = k === "zone" ? p.label : stateText(k, p.v);
        const c = k === "activity" ? act(p.v).c : (k === "zone" && p.label === "unterwegs") || p.v === "off" || p.v === "" ? "#3f4146" : colorOf(label);
        return `<i style="left:${x(st)}%;width:${x(en) - x(st)}%;background:${c};${c === "#3f4146" ? "color:#9a9ca3" : ""}" data-tip="${esc(label)} · ${dmhm(st)} – ${dmhm(en)}">${esc(label)}</i>`;
      }).join("");
      return `<div class="if-hrow"><span class="lbl"><span class="ms">${ki.ic}</span>${ki.t}</span><div class="if-bar">${blocks}</div></div>`;
    });
    const ticks = Array.from({ length: 5 }, (_, i) => from + (W * i) / 4).map((t) => `<span>${hours > 24 ? dmhm(t) : hm(t)}</span>`).join("");
    $("hist").innerHTML = rows.join("") + `<div class="if-axis">${ticks}</div>`;
    $("hist").querySelectorAll("[data-tip]").forEach((el) => {
      el.onmousemove = (e) => { tip.hidden = false; tip.textContent = el.dataset.tip; tip.style.left = e.clientX + 12 + "px"; tip.style.top = e.clientY + 12 + "px"; };
      el.onmouseleave = () => (tip.hidden = true);
      el.onclick = () => toast(el.dataset.tip);
    });
  };
  v.querySelectorAll("#rng button").forEach((b) => (b.onclick = () => { hours = +b.dataset.h; v.querySelectorAll("#rng button").forEach((x) => x.classList.toggle("on", x === b)); load(); }));
  load();
  cleanup = () => tip.remove();
}

// ---------------- Karte (Strecke über Zeitraum) ----------------
function viewTrack(v) {
  const now = new Date(), start = new Date(); start.setHours(0, 0, 0, 0);
  const loc = (d) => `${isoDay(d)}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
  v.innerHTML = `<div class="if-split">
    <div class="if-side"><div class="card"><div class="card-head"><h3><span class="ms">map</span>Strecke</h3></div>
      <div class="if-form"><label>Von<input type="datetime-local" class="cd-input" id="from" value="${loc(start)}"></label>
      <label>Bis<input type="datetime-local" class="cd-input" id="to" value="${loc(now)}"></label>
      <div class="btn-row"><div class="seg-mini" id="quick"><button data-q="0">Heute</button><button data-q="1">Gestern</button><button data-q="7">7 Tage</button></div>
      <span class="spacer"></span><button class="btn-primary" id="show"><span class="ms">search</span>Zeigen</button></div></div>
      <div class="filter-row">${Object.entries(ACT).filter(([k]) => k !== "unterwegs").map(([, a]) => `<span class="pill" style="background:transparent;color:${a.c}"><span class="ms sm">${a.ic}</span>${a.t}</span>`).join("")}</div>
      <div class="muted small" id="trInfo"></div></div></div>
    <div id="trMap" class="if-map"></div></div>`;
  newMap($("trMap"));
  const load = async () => {
    const from = new Date($("from").value).getTime(), to = new Date($("to").value).getTime();
    try {
      const r = await get("/track", { ...devQ(), from, to, limit: 8000 });
      drawTrack(r.points);
      $("trInfo").textContent = `${r.points.length} Punkte`;
    } catch (e) { toast(e.message); }
  };
  $("show").onclick = load;
  v.querySelectorAll("#quick button").forEach((b) => (b.onclick = () => {
    const q = +b.dataset.q, a = new Date(), e = new Date();
    a.setHours(0, 0, 0, 0);
    if (q === 1) { a.setDate(a.getDate() - 1); e.setTime(a.getTime()); e.setHours(23, 59, 0, 0); }
    if (q === 7) a.setDate(a.getDate() - 6);
    $("from").value = loc(a); $("to").value = loc(e); load();
  }));
  load();
}

// ---------------- Bereiche ----------------
const ZCOLORS = ["#7fd3ff", "#81c995", "#fde293", "#fbbc6e", "#f28b82", "#c3b9f5", "#d7aefb", "#78d9ec"];
function viewZones(v) {
  v.innerHTML = `<div class="if-split">
    <div class="if-side"><div class="card"><div class="card-head"><h3><span class="ms">fence</span>Bereiche</h3></div>
      <div class="if-newz">
        <button class="if-newb main" id="newH" ${S.devices.length ? "" : "disabled"}><span class="ms">my_location</span><span><b>Am Handy-Standort</b><small>Kreis um die aktuelle Position</small></span></button>
        <button class="if-newb" id="newC"><span class="ms">radio_button_unchecked</span><span><b>Kreis</b><small>Mitte auf der Karte</small></span></button>
        <button class="if-newb" id="newP"><span class="ms">pentagon</span><span><b>Fläche</b><small>Ecken antippen</small></span></button>
      </div>
      <div id="draw" class="if-draw" hidden></div>
      <div id="zl" class="if-zones"></div></div></div>
    <div class="if-mapbox"><div id="zMap" class="if-map"></div>
      ${S.devices.length ? `<button class="if-fab" id="goMe" title="Zum Handy"><span class="ms">my_location</span></button>` : ""}</div></div>`;
  newMap($("zMap"));
  let mode = null, poly = [], tmp = null, fit = true, mePos = null, meLayer = null;
  // Handy-Position auf der Karte (Punkt + Genauigkeit); frisch = vorher das Handy fragen
  const showMe = (p) => {
    if (!p || p.lat == null) return;
    mePos = p;
    if (meLayer) map.removeLayer(meLayer);
    meLayer = L.layerGroup([
      ...(p.acc ? [L.circle([p.lat, p.lon], { radius: p.acc, color: "#7fd3ff", weight: 1, fillOpacity: .08, interactive: false })] : []),
      L.marker([p.lat, p.lon], { icon: meIcon(), interactive: false }),
    ]).addTo(map);
  };
  const phonePos = async (fresh) => {
    if (fresh) {
      toast("Frage das Handy nach dem Standort …");
      try { const r = await api("POST", "/request", { device: S.device, level: "genau", by: "website: bereich" }); if (r.note) toast(r.note); showMe(r.now?.pos); return mePos; }
      catch (e) { toast(e.message); }
    }
    try { showMe((await get("/now", devQ())).pos); } catch { /* kein Handy */ }
    return mePos;
  };
  if (S.devices.length) phonePos(false);
  const list = () => {
    $("zl").innerHTML = S.zones.length ? S.zones.map((z) => `<div class="if-zone" data-id="${z.id}"><span class="sw-c" style="background:${z.color || "#7fd3ff"}"></span>
      <div class="grow"><div>${esc(z.name)}</div><small>${z.kind === "polygon" ? `Fläche · ${z.points.length} Punkte` : `Kreis · ${Math.round(z.radius)} m`}</small></div>
      <button class="icon-btn sm" data-edit="${z.id}" aria-label="Bearbeiten"><span class="ms">edit</span></button></div>`).join("")
      : `<div class="muted pad small">Noch keine Bereiche. Lege einen Kreis oder eine Fläche an – oder sag Ida z. B. „Mach einen Bereich um die Schule“.</div>`;
    layers.clearLayers();
    S.zones.forEach((z) => {
      const l = zoneLayer(z).addTo(layers);
      l.on("click", () => editZone(z));
      if (z.kind !== "polygon") {
        // Mitte verschieben: Punkt ziehen
        const m = L.marker([z.lat, z.lon], { draggable: true, icon: L.divIcon({ className: "", html: '<div class="if-vertex"></div>', iconSize: [12, 12], iconAnchor: [6, 6] }) }).addTo(layers);
        m.on("drag", (e) => l.setLatLng(e.target.getLatLng()));
        m.on("dragend", async (e) => { const p = e.target.getLatLng(); await save(z.id, { lat: p.lat, lon: p.lng }, "Verschoben"); });
      }
    });
    if (S.zones.length && !mode && fit) { map.fitBounds(S.zones.map(zoneBounds).reduce((a, b) => a.extend(b)), { padding: [30, 30], maxZoom: 16 }); fit = false; }
    $("zl").querySelectorAll(".if-zone").forEach((el) => (el.onclick = (e) => {
      const z = S.zones.find((x) => x.id === el.dataset.id);
      if (e.target.closest("[data-edit]")) return editZone(z);
      map.fitBounds(zoneBounds(z), { padding: [40, 40] });
    }));
  };
  const reload = async () => { S.zones = (await get("/zones")).zones; list(); };
  const save = async (id, body, ok) => {
    try { await api(id ? "PATCH" : "POST", id ? `/zones/${encodeURIComponent(id)}` : "/zones", body); toast(ok); await reload(); return true; }
    catch (e) { toast(e.message); return false; }
  };
  const stopDraw = () => { mode = null; poly = []; if (tmp) { map.removeLayer(tmp); tmp = null; } $("draw").hidden = true; map.getContainer().style.cursor = ""; };
  const startDraw = (m) => {
    stopDraw(); mode = m; map.getContainer().style.cursor = "crosshair";
    $("draw").hidden = false;
    $("draw").innerHTML = m === "circle" ? `<span class="ms">touch_app</span>Tippe auf die Karte für die Mitte. <button class="btn-tonal sm" id="dX">Abbrechen</button>`
      : `<span class="ms">touch_app</span>Tippe die Ecken an (mind. 3). <button class="btn-primary sm" id="dOk" style="height:32px">Fertig</button><button class="btn-tonal sm" id="dX">Abbrechen</button>`;
    $("dX").onclick = stopDraw;
    $("dOk")?.addEventListener("click", () => { if (poly.length < 3) return toast("Mindestens 3 Ecken"); const pts = poly.slice(); stopDraw(); newZone({ kind: "polygon", points: pts }); });
  };
  map.on("click", (e) => {
    if (mode === "circle") { const c = [e.latlng.lat, e.latlng.lng]; stopDraw(); newZone({ kind: "circle", lat: c[0], lon: c[1], radius: 100 }); }
    else if (mode === "polygon") {
      poly.push([e.latlng.lat, e.latlng.lng]);
      if (tmp) map.removeLayer(tmp);
      tmp = (poly.length > 2 ? L.polygon(poly, { color: "#fff", dashArray: "6 6", weight: 2 }) : L.polyline(poly, { color: "#fff", dashArray: "6 6" })).addTo(map);
    }
  });
  $("newC").onclick = () => startDraw("circle");
  $("newH").onclick = async () => {
    const b = $("newH"); b.disabled = true;
    const p = await phonePos(true);
    b.disabled = false;
    if (!p) return toast("Vom Handy ist noch keine Position da");
    stopDraw();
    map.setView([p.lat, p.lon], 16);
    newZone({ kind: "circle", lat: p.lat, lon: p.lon, radius: Math.max(80, Math.min(500, Math.round((p.acc || 0) * 2 / 10) * 10 || 100)) }, p);
  };
  $("goMe")?.addEventListener("click", async () => { const p = mePos || (await phonePos(false)); if (p) map.setView([p.lat, p.lon], 16); else toast("Vom Handy ist noch keine Position da"); });
  $("newP").onclick = () => startDraw("polygon");

  const form = (z) => `<div class="if-form">
    <label>Name<input class="cd-input" id="zName" value="${esc(z.name || "")}" placeholder="z. B. Schule" maxlength="60"></label>
    ${z.kind !== "polygon" ? `<label>Radius: <b id="zRv">${Math.round(z.radius || 100)} m</b><input type="range" class="if-range" id="zR" min="20" max="2000" step="10" value="${Math.round(z.radius || 100)}"></label>
      ${S.devices.length ? `<div class="btn-row"><button type="button" class="btn-tonal sm" id="zHere"><span class="ms">my_location</span>Mitte auf Handy-Standort</button><span class="muted small" id="zHereN"></span></div>` : ""}` : ""}
    <label>Farbe<div class="if-colors" id="zCol">${ZCOLORS.map((c) => `<button type="button" data-c="${c}" style="background:${c}" class="${(z.color || ZCOLORS[0]) === c ? "on" : ""}"></button>`).join("")}</div></label></div>`;
  const wireForm = (el, z, preview) => {
    let color = z.color || ZCOLORS[0];
    el.querySelectorAll("#zCol button").forEach((b) => (b.onclick = () => { color = b.dataset.c; el.querySelectorAll("#zCol button").forEach((x) => x.classList.toggle("on", x === b)); preview?.setStyle({ color }); }));
    const r = el.querySelector("#zR");
    if (r) r.oninput = () => { el.querySelector("#zRv").textContent = r.value + " m"; preview?.setRadius?.(+r.value); };
    let center = null;
    const here = el.querySelector("#zHere");
    if (here) here.onclick = async () => {
      here.disabled = true;
      const p = await phonePos(true);
      here.disabled = false;
      if (!p) return toast("Vom Handy ist noch keine Position da");
      center = { lat: p.lat, lon: p.lon };
      preview?.setLatLng([p.lat, p.lon]);
      map.setView([p.lat, p.lon], Math.max(map.getZoom(), 15));
      el.querySelector("#zHereN").textContent = `Position ${ago(p.t)} · ±${Math.round(p.acc || 0)} m`;
    };
    return () => ({ name: el.querySelector("#zName").value.trim(), color, ...(r ? { radius: +r.value } : {}), ...(center || {}) });
  };
  function newZone(z, p) {
    const preview = (z.kind === "polygon" ? L.polygon(z.points, { color: ZCOLORS[0] }) : L.circle([z.lat, z.lon], { radius: z.radius, color: ZCOLORS[0] })).addTo(map);
    const m = openModal(`${sheetHead("Neuer Bereich", "add_location")}${form(z)}<div class="sheet-actions"><button class="btn-tonal" data-close>Abbrechen</button><button class="btn-primary" id="zSave">Speichern</button></div>`,
      { onClose: () => map?.removeLayer(preview) });
    const vals = wireForm(m.el, z, preview);
    if (p) m.el.querySelector("#zHereN").textContent = `Position ${ago(p.t)} · ±${Math.round(p.acc || 0)} m`;
    m.el.querySelector("#zName").focus();
    m.el.querySelector("#zSave").onclick = async () => { if (await save(null, { ...z, ...vals() }, "Bereich angelegt")) m.close(); };
  }
  function editZone(z) {
    let preview = null;
    if (z.kind !== "polygon") preview = L.circle([z.lat, z.lon], { radius: z.radius, color: "#fff", dashArray: "6 6", weight: 2, fillOpacity: 0 }).addTo(map);
    const m = openModal(`${sheetHead(z.name, "edit_location")}${form(z)}
      <div class="sheet-actions"><button class="btn-danger" id="zDel"><span class="ms">delete</span>Löschen</button><span class="spacer"></span><button class="btn-tonal" data-close>Abbrechen</button><button class="btn-primary" id="zSave">Speichern</button></div>`,
      { onClose: () => preview && map?.removeLayer(preview) });
    const vals = wireForm(m.el, z, preview);
    m.el.querySelector("#zSave").onclick = async () => { if (await save(z.id, vals(), "Gespeichert")) m.close(); };
    m.el.querySelector("#zDel").onclick = async () => {
      m.close();
      if (!(await confirmDialog("Bereich löschen?", `„${z.name}“ wird gelöscht. Routinen, die darauf warten, lösen dann nicht mehr aus.`, { ok: "Löschen", danger: true }))) return;
      try { await api("DELETE", `/zones/${encodeURIComponent(z.id)}`); toast("Gelöscht"); await reload(); } catch (e) { toast(e.message); }
    };
  }
  list();
  cleanup = stopDraw;
}

// ---------------- Geräte ----------------
function viewDevices(v) {
  v.innerHTML = `<div class="if-grid">
    <div class="card"><div class="card-head"><h3><span class="ms">smartphone</span>Geräte</h3><button class="btn-primary" id="pair"><span class="ms">qr_code_2</span>Koppeln</button></div><div id="devs"></div></div>
    <div class="card"><div class="card-head"><h3><span class="ms">notifications</span>Push (Jetzt abfragen)</h3></div><div id="push" class="small"></div></div>
    <div class="card"><div class="card-head"><h3><span class="ms">cloud_off</span>Offline-Daten</h3></div><div id="offline" class="small"></div></div>
    <div class="card" style="grid-column:1/-1"><div class="card-head"><h3><span class="ms">history</span>Abfrage-Protokoll</h3></div><div id="proto" class="if-scroll"></div></div></div>`;
  $("pair").onclick = pairDialog;
  refresh = async () => {
    await loadDevices();
    $("devs").innerHTML = S.devices.length ? S.devices.map((d) => `<div class="if-zone" data-id="${d.id}"><span class="hp-dot ${d.last_seen && Date.now() - d.last_seen < 3 * 3600e3 ? "ok" : ""}" style="width:9px;height:9px;border-radius:50%;background:${d.last_seen && Date.now() - d.last_seen < 3 * 3600e3 ? "var(--ok)" : "#5f6368"}"></span>
      <div class="grow"><div>${esc(d.name)}</div><small>Letzte Meldung ${ago(d.last_seen)}${d.app_version ? " · App " + esc(d.app_version) : ""} · ${d.push ? "Push bereit" : "ohne Push"}</small></div>
      <button class="icon-btn sm" data-ren="${d.id}" aria-label="Umbenennen"><span class="ms">edit</span></button>
      <button class="icon-btn sm" data-del="${d.id}" aria-label="Entfernen"><span class="ms">delete</span></button></div>`).join("")
      : `<div class="muted pad small">Noch kein Handy. „Koppeln“ zeigt einen QR-Code für die App.</div>`;
    $("devs").querySelectorAll("[data-ren]").forEach((b) => (b.onclick = () => {
      const d = S.devices.find((x) => x.id === b.dataset.ren);
      const m = openModal(`${sheetHead("Umbenennen", "edit")}<input class="cd-input" id="dn" value="${esc(d.name)}" maxlength="60"><div class="sheet-actions"><button class="btn-tonal" data-close>Abbrechen</button><button class="btn-primary" id="dnOk">Speichern</button></div>`);
      m.el.querySelector("#dnOk").onclick = async () => { try { await api("PATCH", `/devices/${d.id}`, { name: m.el.querySelector("#dn").value }); m.close(); refresh(); render(); } catch (e) { toast(e.message); } };
    }));
    $("devs").querySelectorAll("[data-del]").forEach((b) => (b.onclick = async () => {
      const d = S.devices.find((x) => x.id === b.dataset.del);
      if (!(await confirmDialog("Gerät entfernen?", `„${d.name}“ und alle seine Daten (Positionen, Verlauf, Zeitleiste) werden gelöscht.`, { ok: "Entfernen", danger: true }))) return;
      try { await api("DELETE", `/devices/${d.id}`); toast("Entfernt"); await loadDevices(); render(); } catch (e) { toast(e.message); }
    }));
    const s = await get("/settings").catch(() => null);
    if (s) {
      const row = (ok, label, id, del) => `<div class="btn-row" style="margin-top:6px"><span class="grow">${label}</span>${ok ? `<span class="pill ok"><span class="ms sm">check</span>${esc(ok)}</span>` : `<span class="pill warn">fehlt</span>`}
        <label class="btn-tonal sm" style="cursor:pointer"><span class="ms">upload</span>Datei<input type="file" accept=".json,application/json" id="${id}" hidden></label>
        ${ok ? `<button class="btn-tonal sm" data-fdel="${del}">Entfernen</button>` : ""}</div>`;
      $("push").innerHTML = `<p class="sheet-hint">Für „Jetzt abfragen“ und neue Bereiche schickt Info eine stille Push-Nachricht über Firebase (gern dasselbe Projekt wie IDA Chats).
        Beide Dateien gibt es unter Firebase → Projekteinstellungen: die Schlüssel-Datei unter „Dienstkonten“ → „Neuen privaten Schlüssel generieren“,
        die google-services.json unter „Meine Apps“ (Android-App mit dem Paketnamen von IDA Info, endet auf <code>.info</code>). Neu gekoppelte Handys bekommen die Verbindungsdaten automatisch.</p>
        ${row(s.fcm_account?.project_id, "Dienstkonto (Server sendet)", "fcmF", "fcm_account")}
        ${row(s.fcm_client ? `${s.fcm_client.project_id} · ${s.fcm_client.package}` : "", "google-services.json (App empfängt)", "fcmC", "fcm_client")}
        <p class="sheet-hint" style="margin-top:10px">Positionen genau: ${s.keep_exact_days} Tage · Wechsel an IDA: ${s.webhook ? "an" : "aus"}</p>`;
      const upload = (id, key, msg) => ($(id).onchange = async (e) => {
        const f = e.target.files[0]; if (!f) return;
        try { await api("PUT", "/settings", { [key]: JSON.parse(await f.text()) }); toast(msg); refresh(); } catch (err) { toast(err.message); }
      });
      upload("fcmF", "fcm_account", "Dienstkonto gespeichert");
      upload("fcmC", "fcm_client", "Verbindungsdaten für die App gespeichert");
      $("push").querySelectorAll("[data-fdel]").forEach((b) => (b.onclick = async () => { await api("PUT", "/settings", { [b.dataset.fdel]: null }); refresh(); }));
    }
    await offlineCard();
    const p = await get("/requests").catch(() => ({ requests: [] }));
    $("proto").innerHTML = p.requests.length ? `<table class="if-proto"><tr><th>Wann</th><th>Wer</th><th>Gerät</th><th>Stufe</th><th>Ergebnis</th></tr>
      ${p.requests.map((r) => `<tr><td>${dmhm(r.t)}</td><td>${esc(r.by)}</td><td>${esc(r.device_name || r.device)}</td><td>${esc(r.level)}</td><td>${esc(r.status)}${r.answered ? ` (${((r.answered - r.t) / 1000).toFixed(1)} s)` : ""}${r.note ? ` · ${esc(r.note)}` : ""}</td></tr>`).join("")}</table>`
      : `<div class="muted pad small">Noch keine Abfragen. Abfragen, die mit frischen Daten beantwortet werden, wecken das Handy nicht und stehen hier nicht.</div>`;
  };
  refresh();
  cleanup = () => { refresh = null; clearTimeout(offlineTimer); };
}

// Karte und Ortsnamen werden einmal geladen und liegen dann auf dem Server – danach fragt Info keinen fremden Dienst mehr.
let offlineTimer = null;
async function offlineCard() {
  const el = $("offline"); if (!el) return;
  const o = await get("/offline").catch(() => null); if (!o) return;
  const gb = (b) => (b / 1e9).toFixed(1).replace(".", ",") + " GB";
  const j = o.job || {};
  el.innerHTML = `<p class="sheet-hint">Karte und Ortsnamen liegen komplett auf dem eigenen Server. Nur das einmalige Laden holt sie aus dem Netz (OpenStreetMap über Protomaps, Ortsnamen von GeoNames).</p>
    <div class="if-zone"><span class="ms">map</span><div class="grow"><div>Karte</div><small>${o.map ? `${esc(o.map.name)} · ${gb(o.map.size)} · Stand ${esc(String(o.map.build).replace(".pmtiles", ""))}` : "noch nicht geladen"}</small></div></div>
    <div class="btn-row" style="margin:6px 0 10px">${o.regions.map((r) => `<button class="btn-tonal sm" data-off="${r.id}" ${j.running ? "disabled" : ""}>${esc(r.name)} <span class="muted">${esc(r.size)}</span></button>`).join("")}</div>
    <div class="if-zone"><span class="ms">location_city</span><div class="grow"><div>Ortsnamen</div><small>${o.places ? `${o.places.count.toLocaleString("de-DE")} Orte und Gebäude · ${dmhm(o.places.at)}` : "noch nicht geladen"}</small></div>
      <button class="btn-tonal sm" data-off="places" ${j.running ? "disabled" : ""}>${o.places ? "Neu laden" : "Laden"}</button></div>
    ${j.running || j.error || j.log?.length ? `<div class="if-log">${j.running ? `<b>Läuft: ${esc(j.what)}</b><br>` : ""}${j.error ? `<span style="color:var(--danger,#f28b82)">${esc(j.error)}</span><br>` : ""}${(j.log || []).slice(-6).map(esc).join("<br>")}</div>` : ""}`;
  el.querySelectorAll("[data-off]").forEach((b) => (b.onclick = async () => {
    if (b.dataset.off !== "places" && o.map && !(await confirmDialog("Karte neu laden?", "Die bisherige Karte bleibt nutzbar, bis die neue fertig ist.", { ok: "Laden" }))) return;
    try { await api("POST", `/offline/${b.dataset.off}`, {}); toast("Download läuft"); offlineCard(); } catch (e) { toast(e.message); }
  }));
  clearTimeout(offlineTimer);
  if (j.running) offlineTimer = setTimeout(async () => { await offlineCard(); if (!(await get("/offline").catch(() => ({}))).job?.running) S.me = await get("/me").catch(() => S.me); }, 3000);
}

async function pairDialog() {
  let r;
  try { r = await api("POST", "/pair-codes", {}); } catch (e) { return toast(e.message); }
  let svg = "";
  try { const q = qrcode(0, "M"); q.addData(r.qr); q.make(); svg = q.createSvgTag({ cellSize: 4, margin: 0, scalable: true }); } catch { /* ohne QR geht es mit Code */ }
  const m = openModal(`${sheetHead("Handy koppeln", "qr_code_2")}
    <p class="sheet-hint">In der App „IDA Info“ auf <b>Koppeln</b> tippen und den Code scannen – oder Adresse und Code eintippen. Gilt 10 Minuten.</p>
    <div class="if-qr">${svg}</div><div class="if-code">${esc(r.code)}</div><div class="muted small" style="text-align:center">${esc(r.url || location.origin)}</div>
    <div class="sheet-actions"><button class="btn-primary" data-close>Fertig</button></div>`, { onClose: async () => { await loadDevices(); render(); } });
  void m;
}

boot();
