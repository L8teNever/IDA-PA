// IDA Chats: deine Beeper-Chats lesen und schreiben. Live per Server-Sent Events – nur solange die Seite sichtbar ist (Akku).
import { esc, autolink } from "./shared/js/dom.js";

const API = "/api/v1";
const $ = (s) => document.querySelector(s);
const BASE = "/";
const COLORS = ["rot", "orange", "gelb", "salbei", "gruen", "tuerkis", "blau", "lavendel", "lila", "koralle"];
let AUTOREAD = new Map();   // automatisch gelesen: ID → "open" (beim Öffnen), "always" (sofort, ohne Öffnen) oder "off" (trotz App-Regel aus)
let ARNET = {};             // dasselbe pro App (z. B. gmessages = SMS): Netzwerk → "open" oder "always"
let NEXT_ONLY = null;   // openDm: Filter, der beim nächsten Öffnen dieses Chats gilt
let PREFS = { keys: "", snaps_quiet: false, snap_join: true, stt_local: false, stt_auto: false, stt_cf: "", snap_seen: "open", snap_open: false, mail_codes: false, mail_ok: false, auto_keep: false, wa_typing_push: true, auto_tidy: true };   // Einstellungen für alle Geräte (im Dienst gespeichert)
let IG_TRAY = { enabled: false, items: [], loaded: false };   // Instagram-Liste (igTrayLoad) – früh, weil Liste und Ring sie beim Start lesen
let MUTES = new Map();   // stummgeschaltete Chats: ID → bis (ms, 0 = bis du es aufhebst)
// „Später antworten“ / „Warte auf Antwort“ (flagsSet weiter unten) und die gerade gewischte Zeile – früh, weil drawList sie beim Start liest
let FLAGS = (() => { try { const v = JSON.parse(localStorage.getItem("chats-flags") || "[]"); return Array.isArray(v) ? v : []; } catch { return []; } })();
let SWP = null;
// Privat-Modus (Einstellungen pro Gerät, siehe pvApply weiter unten) – früh, weil Liste und Verlauf schon beim Start pvReapply() rufen
const PV_KEY = "chats-privacy";
const PV = (() => { const d = { on: false, secs: 5, media: true, names: false, start: false, btn: false, chats: {}, nopres: {} };   // nopres: Chat → 1 = Online-Status nicht zeigen   // chats: Chat → 1 immer / 0 nie unscharf
  try { return { ...d, ...JSON.parse(localStorage.getItem(PV_KEY) || "{}") }; } catch { return d; } })();
if (PV.start) PV.on = true;   // „Beim Öffnen der App an“
const PEEK = new Map();   // Schlüssel → Timer (0 = solange die Maus drauf ist)
const TRAY = [];   // Ablage im Eingabefeld: { file, key, url } (siehe trayAdd)
let KEEP_META = false;   // Knopf über dem Senden-Knopf: Fotos dieses Mal MIT Standort/Kamera-Daten senden (sonst entfernt der Server sie); nach dem Senden wieder aus
const S = { chats: [], primary: [], next: null, q: "", f: "all", id: null, only: "", pins: [], pinI: 0, pinNote: "", msgs: [], more: false, oldest: null, seq: 0, sending: false, reply: null, edit: null, voice: {}, vwords: {}, vopen: {}, vbusy: {} };

const fmtDay = new Intl.DateTimeFormat("de-DE", { weekday: "long", day: "2-digit", month: "long" });
const fmtDayY = new Intl.DateTimeFormat("de-DE", { weekday: "short", day: "2-digit", month: "long", year: "numeric" });
const fmtShort = new Intl.DateTimeFormat("de-DE", { day: "2-digit", month: "2-digit" });
const fmtTime = new Intl.DateTimeFormat("de-DE", { hour: "2-digit", minute: "2-digit" });
const fmtNum = (n) => new Intl.NumberFormat("de-DE").format(Math.round(n || 0));
const fmtPct = (p) => `${String(Number(p || 0).toFixed(1)).replace(/\.0$/, "").replace(".", ",")} %`;
function fmtDur(sec, exact = false) {
  if (!Number.isFinite(sec) || sec < 0) return "—";
  if (sec < 1) return exact ? "unter 1 Sek." : "< 1 Sek.";
  if (sec < 60) return `${Math.round(sec)} Sek.`;
  if (sec < 3600) {
    let m = Math.floor(sec / 60), s = Math.round(sec % 60);
    if (s === 60) { m += 1; s = 0; }
    if (m < 60) return exact && m < 10 && s > 0 ? `${m} Min. ${s} Sek.` : `${Math.round(sec / 60)} Min.`;
  }
  if (sec < 86400) {
    let h = Math.floor(sec / 3600), m = Math.round((sec % 3600) / 60);
    if (m === 60) { h += 1; m = 0; }
    if (h < 24) return `${h} Std.${m > 0 ? ` ${m} Min.` : ""}`;
  }
  let d = Math.floor(sec / 86400), h = Math.round((sec % 86400) / 3600);
  if (h === 24) { d += 1; h = 0; }
  return d >= 3 || h === 0 ? `${d} Tag${d === 1 ? "" : "e"}` : `${d} Tag${d === 1 ? "" : "e"} ${h} Std.`;
}
const dayKey = (iso) => new Date(iso).toDateString();
function when(iso) {
  if (!iso) return "";
  const d = new Date(iso), days = Math.round((new Date(new Date().toDateString()) - new Date(d.toDateString())) / 864e5);
  return days === 0 ? fmtTime.format(d) : days === 1 ? "gestern" : days < 7 ? d.toLocaleDateString("de-DE", { weekday: "short" }) : fmtShort.format(d);
}
function color(key) {
  let h = 0;
  for (const c of String(key || "?")) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  const c = COLORS[h % COLORS.length];
  return `background:var(--evc-${c});color:var(--ev-${c})`;
}
const letter = (t) => (String(t || "?").replace(/[^\p{L}\p{N}]/gu, "")[0] || "?");
// Profilbild aus Beeper; fehlt es (404), bleibt der farbige Anfangsbuchstabe darunter stehen
// Profilbilder: einmal geladen (oder fehlend) merken, damit sie beim Neuzeichnen sofort da sind statt neu einzublenden
const AV_OK = new Set(), AV_NO = new Set();
let avV = 3;
// Eigene Profilbilder (Person, Gruppe, zusammengeführter Chat): Chat → Version; mit eigener Adresse, damit ein neues Bild sofort kommt
let OWN_AV = (() => { try { return JSON.parse(localStorage.getItem("chats-avatars") || "{}"); } catch { return {}; } })();
const avSrc = (id, user) => `${API}/avatar/${encodeURIComponent(id)}${user ? `?user=${encodeURIComponent(user)}` : OWN_AV[id] ? `?a=${OWN_AV[id]}` : `?v=${avV}`}`;   // v=3: Gruppen ohne Bild: Mitglieder als Kreise im Kreis (groupav)
const avatar = (t, id, user = "") => { const u = id && avSrc(id, user), ok = AV_OK.has(u);
  return `<span class="av" style="${color(user || id || t)}">${esc(letter(t))}${u && !AV_NO.has(u) ? `<img class="avimg${ok ? " ok" : ""}" alt="" ${ok ? "" : 'loading="lazy" '}decoding="${ok ? "sync" : "async"}" src="${u}">` : ""}</span>`; };
document.addEventListener("error", (e) => { if (e.target.classList?.contains("avimg")) { AV_NO.add(e.target.getAttribute("src")); e.target.remove(); } }, true);
document.addEventListener("load", (e) => { if (e.target.classList?.contains("avimg")) { AV_OK.add(e.target.getAttribute("src")); e.target.classList.add("ok"); } }, true);
const clean = (t) => String(t || "").replace(/[­​-‏‪-‮⁠]/g, "");   // unsichtbare Zeichen in Namen

// Meldungen der App ins Server-Log (api.py /clientlog): langsame/fehlgeschlagene Anfragen, Sprachaufnahme, JS-Fehler – mit Version und Gerät
function diag(what, info = {}) {
  try {
    fetch(`${API}/clientlog`, { method: "POST", headers: { "content-type": "application/json" }, keepalive: true,
      body: JSON.stringify({ what, info: { ...info, app: !!window.IDAChatsNative, v: (/\/s\/([^/]+)\//.exec(import.meta.url) || [])[1], ua: navigator.userAgent.slice(0, 120) } }) }).catch(() => {});
  } catch { /* egal */ }
}
async function api(path, opts = {}) {
  const t0 = performance.now(), where = String(path).split("?")[0].replace(/\/\d{3,}|\/kept:[^/]+|\/![^/]+/g, "/…").slice(0, 80);
  let r;
  try { r = await fetch(API + path, { credentials: "same-origin", cache: "no-store", redirect: "manual", ...opts, headers: { "content-type": "application/json", ...(opts.headers || {}) } }); }
  catch (e) { if (!/clientlog/.test(path)) diag("api-fehler", { where, ms: Math.round(performance.now() - t0), e: String(e?.name || e) }); throw e; }
  const ms = Math.round(performance.now() - t0);
  if ((ms > 2500 || r.status >= 500) && !/clientlog|stream/.test(path)) diag("api-langsam", { where, ms, status: r.status, vis: document.visibilityState });
  if (r.type === "opaqueredirect" || r.status === 401 || r.status === 403) throw Object.assign(new Error("Anmeldung abgelaufen"), { login: true });
  if (!r.ok) {
    let m = `HTTP ${r.status}`;
    try { m = (await r.json()).detail || m; } catch { /* egal */ }
    throw Object.assign(new Error(m), { status: r.status });
  }
  return r.json();
}
function toast(t, run) {
  const el = $("#toast"); el.textContent = t; el.hidden = false; el.style.cursor = run ? "pointer" : ""; el.onclick = run ? () => { el.hidden = true; run(); } : null;
  clearTimeout(toast.t); toast.t = setTimeout(() => (el.hidden = true), 4500);
}
const errBox = (e) => `<div class="empty"><span class="ms">${e.login ? "lock" : e.status === 409 ? "link_off" : "cloud_off"}</span>${esc(e.message)}<br><button class="btn" onclick="location.reload()">Nochmal versuchen</button></div>`;

// ---------------- Adresse ----------------
// Neue Ansicht in den Verlauf. Liegt oben noch der Eintrag eines gerade geschlossenen Menüs, wird der ersetzt statt einen draufzulegen.
function pushView(state, title, path) {
  if (history.state?.ctx) { const { ctx, ...rest } = state || {}; history.replaceState(rest, title, path); }
  else history.pushState(state, title, path);
}
const urlFor = (id) => BASE + (id ? `chat/${encodeURIComponent(id)}` : S.f && S.f !== "all" ? `filter/${encodeURIComponent(S.f)}` : "");   // Übersicht: mit gesetztem Filter dessen Adresse
// Listen-Filter (Ungelesen, Archiv, Listen …) hat eine eigene Adresse (…/filter/<Filter>): Zurück führt zum vorigen Filter
const readFilter = () => { const m = /^filter\/([^/]+)/.exec(location.pathname.slice(BASE.length)); return m ? decodeURIComponent(m[1]) : "all"; };
const onListUrl = () => /^(filter\/[^/]+)?\/?(menue(\/[a-z]+){0,2})?$/.test(location.pathname.slice(BASE.length));   // Übersicht (ohne Suche/Einstellungen/Chat)
// Plus-Menü (Galerie, Kamera, Dateien, Sticker) offen: …/chat/<id>/anhang – Zurück schließt es
const readAtt = () => /^chat\/[^/]+\/anhang(?:\/|$)/.test(location.pathname.slice(BASE.length));
function readUrl() {
  const m = /^chat\/([^/]+)/.exec(location.pathname.slice(BASE.length));
  return m ? decodeURIComponent(m[1]) : null;
}
// Verlauf bleibt immer flach: Übersicht → ein Chat. Chat-Wechsel ersetzt den Eintrag, Zurück führt direkt zur Übersicht
// (auch die Zurück-Taste am Handy), statt alle vorher geöffneten Chats nacheinander zu zeigen.
function go(id, push = true) {
  if (urlFor(id) !== location.pathname) {
    const fromList = !readUrl();
    if (id && fromList && push) pushView({ fromList: true }, "", urlFor(id));
    else history.replaceState(id ? history.state : null, "", urlFor(id));
  }
  route();
}
function back() {
  if (history.state?.fromList) history.back();   // davor liegt die Übersicht
  else go(null, false);
}
const WA_CHATS = new Map();   // Liste „Status“ (waChats weiter unten) – früh, weil drawList sie braucht
const WA_PRES = new Map();    // Live-Online-Status (nur im Speicher, nie aus localStorage) – früh, weil drawList ihn liest
const WA_TYPE = new Map();    // WhatsApp „schreibt …“ / „nimmt Audio auf …“: Chat → { state: "typing" | "audio", until } (nur im Speicher)
S.f = readFilter();   // per Link oder Neuladen mit Filter geöffnet
window.addEventListener("popstate", () => {
  if ($("#attpanel") && !readAtt()) closeAtt(true);           // Zurück-Taste schließt das Plus-Menü
  if (onListUrl() && readFilter() !== S.f) setFilter(readFilter(), false);   // … und springt zum vorigen Filter
  if ($("#ctx") && !readMenu()) closeMenu();                 // Zurück-Taste schließt das offene Menü
  else if ($("#ctx") && ROWM && $("#ctx").dataset.rowm !== (menuParts()[0] || "-")) rowMenu(ROWM.c, ROWM_CATS[menuParts()[0]] ? menuParts()[0] : "");   // Chat-Menü: eine Ebene zurück (auch aus einem Blatt wie „Listen“)
  else if (!$("#ctx") && readMenu()) history.replaceState(history.state, "", menuBase());   // Menü-Adresse ohne Menü (Vorwärts)
  if (OV && !readOv()) { const c = OV; OV = null; c(); }   // Zurück-Taste schließt Bild/Video
  if ($("#srch") && !readSrch()) dropSrch();                // … die Suche
  if ($("#info") && !readInfo() && !readSrch()) dropInfo();   // … und die Info-Seite
  else if ($("#info") && readInfo()) redrawInfo();   // … oder deren Unterseite gewechselt
  if (!$("#tools").hidden !== readLsrch()) showLsrch(readLsrch());
  if (!!$("#sett") !== readSett()) { if (readSett()) openSett(false); else dropSett(); }
  else if ($("#sett")) redrawSett();   // Unterseite der Einstellungen gewechselt   // … und die Einstellungen   // … und die Chat-Suche in der Übersicht
  route();
  if (!OV) openFromUrl();
});
// Bild- und Video-Vollbild haben eine eigene Adresse (…/foto/<Nachricht>[/<Nr>], …/video/<Nachricht>, …/bild):
// Zurück schließt sie, ein Neuladen oder ein geteilter Link öffnet sie wieder.
let OV = null;   // Schließen-Funktion des offenen Vollbilds (ohne Verlauf anzufassen)
const ovBase = () => urlFor(readUrl());
const readOv = () => /^chat\/[^/]+\/(foto|video|bild|album|loeschen|story)(?:\/|$)/.test(location.pathname.slice(BASE.length)) || /^(?:filter\/[^/]+\/)?(bild|story)$/.test(location.pathname.slice(BASE.length));
function ovPath(sub) { const b = ovBase(); return `${b}${b.endsWith("/") ? "" : "/"}${sub}`; }
function ovOpen(sub, close) {
  const path = ovPath(sub), was = OV;
  OV = close;
  if (was) return history.replaceState(history.state, "", path);   // Vollbild ersetzt Vollbild
  if (location.pathname === path) history.replaceState(history.state, "", ovBase());   // per Link geöffnet: davor liegt der Chat
  pushView({ ...(history.state || {}), ov: true }, "", path);
}
function ovSet(sub) { if (OV) history.replaceState(history.state, "", ovPath(sub)); }
function ovClosed() {   // über den eigenen Knopf, Wischen oder Esc geschlossen
  if (!OV) return;
  OV = null;
  if (history.state?.ov) history.back(); else history.replaceState(history.state, "", ovBase());
}
function openFromUrl() {
  if (readAtt() && !$("#attpanel")) return history.replaceState(history.state, "", urlFor(readUrl()));   // Plus-Menü-Adresse ohne Menü (Neuladen)
  const m = /^chat\/[^/]+\/(foto|video|bild|album|info|suche|loeschen)(?:\/([^/]+))?(?:\/(\d+))?/.exec(location.pathname.slice(BASE.length));
  if (!m && readOv()) return history.replaceState(history.state, "", ovBase());
  if (!m || !S.id) return;
  if (m[1] === "info") return $("#info") ? undefined : openInfo();
  if (m[1] === "suche") return $("#srch") ? undefined : openSearch();
  const msg = m[2] && S.msgs.find((x) => x.id === decodeURIComponent(m[2]));
  if (m[1] === "album" && msg && albumView(msg.id)) return;
  if (m[1] === "loeschen" && msg && !msg.pending) return $("#ctx") ? undefined : delSheet(msg);
  if (m[1] === "foto" && msg) {
    const f = msg.files.filter((x) => x.kind === "image" && !x.sticker && x.src)[(+m[3] || 1) - 1];
    if (f) return gallery(f.src);
  }
  if (m[1] === "video" && msg) { const el = document.getElementById(`m-${msg.id}`)?.querySelector(".vid, [data-a=igvideo], [data-a=embed]"); if (el) return el.dataset.a === "embed" ? playEmbed(el) : playVideo(el); }
  history.replaceState(history.state, "", ovBase());   // nicht (mehr) im geladenen Verlauf: einfach den Chat zeigen
}
// Übergang Übersicht ⇄ Chat (nur am Handy, wo immer nur eins von beiden zu sehen ist): Das Profilbild wandert aus der Zeile in den
// Kopf, die Leiste unten wird zur Eingabe (links → Plus, Mitte → Textfeld, rechts → Senden) – und zurück. Die Namen dafür stehen in app.css.
const VT_OK = !!document.startViewTransition, VT_PHONE = matchMedia("(max-width: 860px)"), VT_CALM = matchMedia("(prefers-reduced-motion: reduce)");
// Kleine Bewegungen per Skript (nur transform/opacity); wer im System „weniger Bewegung“ gewählt hat, bekommt keine
const EASE = "cubic-bezier(.2, .9, .3, 1)";
const ani = (el, frames, ms = 220, opt = {}) => el?.animate && !VT_CALM.matches && !document.hidden ? el.animate(frames, { duration: ms, easing: EASE, ...opt }) : null;
// Element sanft weggehen lassen: gilt sofort als weg (ohne id, nicht mehr antippbar) und verschwindet nach der Animation (.leave in app.css)
function leave(el, ms = 160) {
  if (!el) return;
  if (VT_CALM.matches) return el.remove();
  for (const x of [el, ...el.querySelectorAll("[id]")]) x.removeAttribute("id");
  el.inert = true; el.classList.add("leave"); setTimeout(() => el.remove(), ms);
}
// Eingabezeile gleitet mit, wenn darunter das Plus-Menü auf- oder zugeht (statt zu springen)
function dockGlide(change) {
  const f = $("#form"), y = f?.offsetHeight ? f.getBoundingClientRect().top : null;
  change();
  if (y === null || !f.isConnected || !f.offsetHeight) return;
  const dy = y - f.getBoundingClientRect().top;
  if (Math.abs(dy) > 1) for (const el of $("#dock")?.children || []) if (!el.matches(".attpanel")) ani(el, [{ transform: `translateY(${dy}px)` }, { transform: "none" }], 240);
}
// Blase wächst oder schrumpft weich, wenn in ihr etwas auf- oder zugeklappt wird (Text der Sprachnachricht, frühere Fassungen, Beschreibung)
function bubbleGlide(id, change) {
  const box = () => document.getElementById(id)?.querySelector(".b:not(.media)") || document.getElementById(id)?.querySelector(".b"), h0 = box()?.offsetHeight;
  change();
  const b = box(), h1 = b?.offsetHeight; if (!h0 || !h1 || Math.abs(h1 - h0) < 4) return;
  const clip = h1 > h0 && !b.querySelector(":scope > .rx") ? { overflow: "clip" } : {};   // Reaktionen ragen unten über den Rand: dann nicht abschneiden
  ani(b, [{ height: `${h0}px`, ...clip }, { height: `${h1}px`, ...clip }], 240);
}
let vtReady = false;   // erst nach dem ersten Aufbau: beim Laden der Seite gibt es keinen Übergang
function route() {
  const to = readUrl(), from = S.id, plain = /^(chat\/[^/]+|filter\/[^/]+)?$/.test(location.pathname.slice(BASE.length));
  const same = !!to === document.body.classList.contains("reading");
  if (!vtReady || !VT_OK || !VT_PHONE.matches || VT_CALM.matches || !plain || same || $("#ctx") || $("#sett") || $("#info")) { vtReady = true; if (!same) document.documentElement.classList.remove("vt"); return routeNow(); }
  const mark = (id) => {   // genau ein Profilbild in der Liste trägt den Namen: das des Chats, der auf- oder zugeht
    document.querySelectorAll("#list .vt-av").forEach((x) => x.classList.remove("vt-av"));
    if (id) document.querySelector(`#list [data-id="${CSS.escape(id)}"] .av`)?.classList.add("vt-av");
  };
  mark(to || from);
  document.documentElement.classList.add("vt", "vt-run");
  const t = document.startViewTransition(() => { routeNow(); mark(to || from); });
  // "vt" bleibt bis zum nächsten Wechsel ohne Übergang stehen: Nähme man es hier weg, liefe das Reinschieben (pagein/pageback) nach dem
  // Übergang noch einmal los – die Seite wackelt dann kurz. "vt-run" schaltet nur backdrop-filter während der Animation ab (Pixelrauschen).
  t.finished.finally(() => { document.documentElement.classList.remove("vt-run"); mark(null); });
}
function routeNow() {
  let id = readUrl();
  const want = id && new URLSearchParams(location.search).get("m");   // …/chat/<id>?m=<Nachricht>: dorthin springen (einmal)
  if (want) { history.replaceState(history.state, "", location.pathname); setTimeout(() => gotoMsg(id, want), 0); }
  const g = id && grpOf(id); if (g && g.id !== id) { history.replaceState(history.state, "", urlFor(g.id)); id = g.id; }
  document.body.classList.toggle("reading", !!id);
  if (id === S.id) return drawList();
  const c = id && MC.get(id);
  TS.open = false; TS.sx = 0;
  const was = S.id, hadDraft = !!was && (drDirty.has(was) || !!draftOf(was));
  if (was) flushDrafts();
  const cm = c ? fitMsgs(c.msgs, isGrp(id)) : [], cOk = c && cm.length === c.msgs.length;   // passt der Speicher nicht mehr, gilt auch sein „Ältere laden“ nicht
  let oq = []; try { oq = OUTBOX.filter((m) => m.oq && m.chatId === id); } catch { /* beim Start noch nicht da */ }   // offline Abgeschicktes gleich wieder zeigen
  S.id = id; S.msgs = oq.length ? cm.concat(oq).sort((a, b) => (a.at || "").localeCompare(b.at || "")) : cm; S.more = cOk ? c.more : false; S.oldest = cOk ? c.oldest : null; S.reply = null; S.edit = null; S.to = null;
  S.pins = []; S.pinI = 0; S.pinNote = ""; $("#conv")?.classList.remove("haspin");
  S.only = id && filterKeep() ? FILT[id] || "" : "";   // Filter: gemerkt oder – beim Verlassen des Chats – zurückgesetzt
  if (NEXT_ONLY && NEXT_ONLY.chat === id) { S.only = NEXT_ONLY.only; if (filterKeep()) { FILT[id] = S.only; saveFilt(); } }   // aus der Gruppeninfo: gleich die richtige App
  NEXT_ONLY = null;
  document.querySelectorAll("#list .row").forEach((r) => r.classList.toggle("sel", r.dataset.id === id));
  if (!$("#list .row") || hadDraft) drawList();
  if (!id) discardRec();   // Chat verlassen: laufende Aufnahme verwerfen, Mikrofon frei
  if (id) { openChat(); clearNotes(id); if (was) ani($(".chead .cinfo"), [{ opacity: 0, transform: "translateY(-6px)" }, { opacity: 1, transform: "none" }]); } else { $("#conv").innerHTML = `<div class="conv-empty"><span class="ms">forum</span><p>Wähle einen Chat aus.</p></div>`; bgApply(); }
  if (cur$) miniSoon();
}

// ---------------- Nachrichten-Zwischenspeicher ----------------
// Pro Chat die zuletzt gesehenen Nachrichten (im Speicher und im Browser), damit ein Chat sofort da ist; danach kommt Frisches nach.
const MC_KEY = "chats-msgs", MC_CHATS = 40, MC_MSGS = 150;
const MC = (() => { try { return new Map(Object.entries(JSON.parse(localStorage.getItem(MC_KEY) || "{}"))); } catch { return new Map(); } })();
let mcT;
// Zusammenführen/Aufheben ändert die Form der IDs: im gemeinsamen Verlauf heißt jede Nachricht „chat~id“, im einzelnen Chat nur „id“.
// Die Gruppe trägt die ID ihres ersten Chats – ohne diesen Abgleich stünde der alte Speicher neben dem neuen Verlauf, also alles doppelt.
const grpShaped = (m) => !!m.mid && String(m.id).includes("~");
const fitMsgs = (msgs, grp) => msgs.filter((m) => grp ? m.pending || m.typing || grpShaped(m) : !grpShaped(m));
const grpMode = (id, items) => items.length ? items.some(grpShaped) : isGrp(id);   // was der Dienst schickt, zählt mehr als der Stand am Gerät
const mcJson = () => JSON.stringify(Object.fromEntries(MC), (k, v) => k === "words" ? undefined : v);   // Wort-Zeitpunkte der Sprachnachrichten nicht im Browser: zu groß, kommen beim Laden frisch
function cacheMsgs() {
  if (!S.id) return;
  const msgs = S.msgs.filter((m) => !m.pending).slice(-MC_MSGS);
  MC.delete(S.id); MC.set(S.id, { msgs, more: S.more || msgs.length < S.msgs.length, oldest: msgs.length < S.msgs.length ? null : S.oldest });
  while (MC.size > MC_CHATS) MC.delete(MC.keys().next().value);
  clearTimeout(mcT);
  mcT = setTimeout(() => { try { localStorage.setItem(MC_KEY, mcJson()); } catch { /* voll: dann nur im Speicher */ } }, 800);
}
// Neue Nachrichten schon vorher holen: Kommt etwas Neues (Live-Meldung, Liste zeigt eine neuere Vorschau als der Speicher), lädt die App
// die neueste Seite dieses Chats im Hintergrund in den Speicher – tippt man dann auf die Meldung oder den Chat, ist alles schon da.
const PF = new Map(); let pfRun = 0; const pfQ = [];
function prefetchChat(id) {
  if (!id || id === S.id || ownChat(id) || document.hidden) return;
  if (PF.has(id)) { PF.set(id, "again"); return; }   // lädt schon: danach noch einmal, damit auch das Allerneueste drin ist
  PF.set(id, true); pfQ.push(id); pfPump();
}
function pfPump() {
  while (pfRun < 2 && pfQ.length) {
    const id = pfQ.shift(); pfRun++;
    api(`/chats/${encodeURIComponent(id)}/messages`).then((d) => {
      if (id === S.id || !Array.isArray(d?.items)) return;   // inzwischen offen: loadMsgs kümmert sich
      const old0 = MC.get(id), om = old0 ? fitMsgs(old0.msgs || [], grpMode(id, d.items)) : [], old = old0 && om.length === (old0.msgs || []).length ? old0 : null;
      const stale = staleTest(d.items, false), keep = new Map(om.filter((m) => !m.pending && !stale(m)).map((m) => [m.id, m]));
      for (const m of d.items) keep.set(m.id, m);
      const all = [...keep.values()].sort((a, b) => (a.at || "").localeCompare(b.at || "")), msgs = all.slice(-MC_MSGS);
      const deep = old && deeper(old.msgs, d.items);   // im Speicher liegt schon Älteres: dessen Stand für „Ältere laden“ behalten
      MC.delete(id); MC.set(id, { msgs, more: deep ? old.more || msgs.length < all.length : d.more || msgs.length < all.length, oldest: msgs.length < all.length ? null : deep ? old.oldest : d.oldest });
      while (MC.size > MC_CHATS) MC.delete(MC.keys().next().value);
      clearTimeout(mcT);
      mcT = setTimeout(() => { try { localStorage.setItem(MC_KEY, mcJson()); } catch { /* voll */ } }, 800);
    }).catch(() => {}).finally(() => { pfRun--; const again = PF.get(id) === "again"; PF.delete(id); if (again) prefetchChat(id); pfPump(); });
  }
}
function prefetchFresh(items) {   // nach dem Laden der Liste: Chats, deren Vorschau neuer ist als der Speicher (oder ungelesen, noch nie offen)
  let n = 0;
  for (const c of items) {
    if (n >= 8) break;
    const id = grpOf(c.id)?.id || c.id, last = MC.get(id)?.msgs?.at(-1)?.at || "";
    if ((last && (c.at || "") > last) || (!last && left(c))) { prefetchChat(id); n++; }
  }
}
// Die nächste ältere Seite schon im Hintergrund holen, damit "Ältere laden" sofort geht
const PRE = new Map();
function prefetchOlder() {
  if (!S.id || !S.more || !S.oldest) return;
  const k = `${S.id}|${S.oldest}`;
  if (PRE.has(k)) return;
  if (PRE.size > 30) PRE.clear();
  const p = api(`/chats/${encodeURIComponent(S.id)}/messages?cursor=${encodeURIComponent(S.oldest)}&direction=before`);
  p.catch(() => PRE.delete(k));
  PRE.set(k, p);
}

// ---------------- Liste ----------------
let listSeq = 0;
// keep: stilles Auffrischen (live) lässt schon nachgeladene ältere Chats stehen, statt die Liste wieder auf die erste Seite zu kürzen
let moreBusy = false;
async function loadChats({ more = false, quiet = false, keep = quiet, merge = false } = {}) {
  if (more) { if (moreBusy || !S.next) return; moreBusy = true; }
  const seq = ++listSeq;
  merge ||= !more && !S.q && S.f === "unread" && !!S.full;   // in „Ungelesen“ auf der vollen Liste: auch Auffrischungen nur einmischen
  if (!more && !quiet && !S.chats.length) $("#list").innerHTML = '<div class="skel"></div>'.repeat(7);
  try {
    const p = new URLSearchParams({ q: S.q, unread: S.f === "unread" && !S.q, inbox: S.f === "archive" ? "archive" : "primary" });
    if (more && S.next) p.set("cursor", S.next);
    const d = await api(`/chats?${p}`);
    if (seq !== listSeq) return;
    if (S.q && !more) {   // Suche: Beepers Treffer zuerst, dahinter, was nur das Gerät kennt (z. B. ältere Chats)
      const ids = new Set(d.items.map((c) => c.id)), same = new Set(d.items.map(dupKey));
      // Was nur das Gerät kennt und wie ein Treffer von Beeper heißt (gleicher Name, gleiche App), ist ein alter, ersetzter Chat – weg damit
      const local = localFind(S.q).filter((c) => !ids.has(c.id));
      d.items = d.items.concat(local.filter((c) => !same.has(dupKey(c))));
      dropDead(local.map((c) => c.id));
      SQ.set(`${S.f}|${S.q}`, { items: d.items }); if (SQ.size > 100) SQ.delete(SQ.keys().next().value);
    }
    S.busyQ = false;
    const had = new Set(S.chats.map((c) => c.id)), got = new Set(d.items.map((c) => c.id));
    let tidy = false; for (const c of d.items) if (!c.unread && c.id in seen) { delete seen[c.id]; tidy = true; }   // Beeper sieht es jetzt auch so
    if (tidy) saveSeen();
    dirAdd(d.items);
    waSyncList(d.items);
    if (merge) {   // Ungelesene einmischen; ist die Antwort vollständig, sind alle anderen gelesen
      const byId = new Map(d.items.map((c) => [c.id, c]));
      S.chats = S.chats.map((c) => byId.get(c.id) || (!d.next && c.unread ? { ...c, unread: 0 } : c)).concat(d.items.filter((c) => !had.has(c.id)));
    }
    else if (more) { S.chats = S.chats.concat(d.items.filter((c) => !had.has(c.id))); S.next = d.next; S.edge = d.edge || null; S.paged = true; }
    else if (keep && S.paged) S.chats = d.items.concat(S.chats.filter((c) => !got.has(c.id)));   // ältere Seiten bleiben, S.next auch
    else { S.chats = d.items; S.next = d.next; S.edge = d.edge || null; S.paged = false; S.full = !(S.f === "unread" && !S.q) && S.f !== "archive" && !S.q; }
    if (S.full && !S.q && S.f !== "archive") S.primary = S.chats;
    const before = SHOWN;
    drawList(); cacheList();
    if (!more && !S.q) { loadIda(); loadUntis(); prefetchFresh(d.items); }
    if (more) {   // die neu dazugekommenen Zeilen tauchen nacheinander auf (nur unten, siehe S.edge)
      const els = [...document.querySelectorAll("#list .row")].filter((el) => !before.has(el.dataset.id)).slice(0, 14);
      els.forEach((el, i) => { el.style.animationDelay = `${i * 28}ms`; el.classList.add("rin"); });
    }
  } catch (e) {
    if (seq === listSeq) { S.busyQ = false; if (S.q) drawList(); }
    if (seq === listSeq && !quiet) $("#list").innerHTML = errBox(e);
  } finally { if (more) { moreBusy = false; if (seq !== listSeq && $("#more")) { moreObs.disconnect(); moreObs.observe($("#more")); } } }   // überholt: noch einmal prüfen
}
// Gelesen-Markierung: Öffnen allein ändert in Beeper nichts. "Als gelesen markieren" markiert den Chat in Beeper als gelesen (und beim Absender, wenn das Netzwerk das kann).
// Der lokale Merker hält den Chat gelesen, bis Beeper selbst 0 meldet – Beeper braucht dafür ein paar Sekunden (Snapchat länger).
// Gemerkt wird die Zeit der letzten Nachricht beim Markieren: Kommt danach etwas Neues, gilt der Chat wieder als ungelesen.
// (Früher wurde der Merker nach der Antwort des Dienstes gelöscht – lieferte Beeper kurz danach noch die alte Zahl, sprang der Chat zurück auf ungelesen.)
const SEEN_KEY = "chats-seen";
const seen = (() => { try { const o = JSON.parse(localStorage.getItem(SEEN_KEY) || "{}"); for (const k in o) o[k] = String(o[k]).replace(/^\d+\|/, ""); return o; } catch { return {}; } })();
const saveSeen = () => { try { localStorage.setItem(SEEN_KEY, JSON.stringify(seen)); } catch {} };
const left = (c) => (c && c.unread && !(c.id in seen && (c.at || "") <= seen[c.id]) ? c.unread : 0);   // ungelesen, bis markiert (oder Neues kommt)
let SUM_OK = null;   // „Zusammenfassen“: bietet der Server das an? (null = noch nicht gefragt, sumCheck)
const SUM_BTN = '<button class="chip sumb" data-a="sum"><span class="ms">summarize</span>Zusammenfassen</button>';
const sumWant = (c) => SUM_OK === true && !!c && !ownChat(c.id) && left(c) > 3;
function markSeen(c) { if (c) seen[c.id] = c.at || ""; }
function unSeen(c) { for (const x of [c, ...(c.merged || [])]) delete seen[x.id]; saveSeen(); }
async function markRead(c, snaps = false) {   // snaps: Knopf „Als gesehen markieren“ – öffnet Snaps auch bei „Nur per Knopf“
  if (!c || c.marking) return;
  const id = c.id, mem = (c.merged || []).map((x) => known(x.id) || x);
  mem.forEach(markSeen); markSeen(c); saveSeen(); refreshReadBar(); drawList();
  c.marking = true;
  try {
    await api(`/chats/${encodeURIComponent(id)}/read`, { method: "POST", body: JSON.stringify({ snaps: !!snaps, at: c.at || "" }) });
    if (isUntis(id)) loadUntis(); if (isIda(id)) loadIda();
  } catch (e) {
    unSeen(c); refreshReadBar(); drawList(); toast(`Als gelesen markieren ging nicht: ${e.message}`);
  } finally { c.marking = false; }
}
// Snaps öffnen: „gelesen“ öffnet den Snapchat-Chat in Beeper Desktop (nur solange ungelesen). Danach hat Beeper die Bilder – nachladen,
// sobald der Dienst sie gesichert hat (er holt sie sofort nach dem Öffnen und noch einmal nach 20 s).
// Neue Snaps bei „Snaps nicht als neue Nachricht“: zählen dann nicht als ungelesen (c.unread), sondern extra (c.snaps)
const snapsLeft = (c) => (c && c.snaps && !(c.id in seen && (c.at || "") <= seen[c.id]) ? c.snaps : 0);
// Ungeöffneter Snap von jemand anderem: Beeper liefert ihn ohne Bild und Text
const snapClosed = (m) => !m.mine && !m.deleted && !m.text && !m.files.length && !m.pending && (m.type === "IMAGE" || m.type === "VIDEO") && msgNet(m) === "snapchat";
// Snap mit Bild (kommt aus Beepers Datenbank), in Snapchat aber noch nicht geöffnet: in Beeper ungelesen (m.unseen)
const snapUnseen = (m) => !!m && !m.mine && !m.deleted && !!m.unseen && (m.type === "IMAGE" || m.type === "VIDEO") && msgNet(m) === "snapchat";
function openSnaps(auto = false, byButton = false) {
  const c = cur(); if (!c) return;
  if (Date.now() - (c.snapAt || 0) < 40000) return auto ? undefined : toast("Snap wird schon geöffnet – einen Moment");
  const unseen = S.msgs.some(snapUnseen);
  if (!left(c) && !snapsLeft(c) && !unseen) return auto ? undefined : toast("Beeper hat diesen Snap nicht – wurde er schon in Snapchat geöffnet?");
  c.snapAt = Date.now();
  navigator.vibrate?.(15);
  toast(unseen && !S.msgs.some(snapClosed) ? "Snap wird in Snapchat als geöffnet markiert" : "Snap wird geöffnet – das Bild kommt in ein paar Sekunden");
  for (const m of S.msgs) if (snapUnseen(m)) m.unseen = false;   // Knopf gleich weg; der Dienst bestätigt es beim nächsten Laden
  markRead(c, byButton);
  const id = c.id;
  for (const ms of [7000, 15000, 27000]) setTimeout(() => { if (S.id === id) loadMsgs({ quiet: true }); }, ms);
  const box = S.id === id && $("#msgs");
  if (box) drawMsgs({ stick: box.scrollHeight - box.scrollTop - box.clientHeight < 120 });   // Hinweis „wird geöffnet …“ statt „antippen“
}
// Snaps direkt öffnen: Liegt im offenen Chat ein ungeöffneter Snap, gleich öffnen statt auf Antippen zu warten (nur bei SNAP_OPEN, sichtbarer App, noch ungelesen)
function autoSnaps() {   // „Nur per Knopf“: Snaps mit Bild bleiben ungeöffnet, bis du den Knopf am Snap drückst
  if (!PREFS.snap_open || document.visibilityState !== "visible") return;
  if (S.msgs.some(snapClosed) || (PREFS.snap_seen !== "button" && S.msgs.some(snapUnseen))) openSnaps(true);
}
// Bearbeitung, die das Netzwerk nicht kann (z. B. Snapchat): Beeper zeigt „Message Not Sent“, hier steht es genauso unter der Blase –
// mit dem, was die anderen weiterhin sehen (die Fassung vor der Bearbeitung, falls gemerkt). Wo es nicht geht, gibt es „Bearbeiten“ gar nicht.
// WhatsApp-Kanäle und Chats ohne Schreibrecht (api.py: ro_kind): aus der Liste (channel/read_only) und aus /messages.
// Kanal: kein Absender je Nachricht, „Kanal“ statt „Gruppe“; beide: statt Eingabe eine Leiste „nur lesen“, kein Antworten, Reagieren geht.
const RO = new Map();   // Chat → { channel, ro }
const roHit = (id) => RO.get(id) || (cur()?.id === id ? { channel: !!cur()?.channel, ro: !!cur()?.read_only } : null);
const isChan = (id = S.id) => !!roHit(id)?.channel;
const isRO = (id = S.id) => !!roHit(id)?.ro;
function roBar() {
  const form = $("#form"), dock = $("#dock"); if (!form || !dock || isKept(S.id) || ownChat(S.id)) return;
  const on = isRO(), chan = isChan();
  form.hidden = on;
  $("#robar")?.remove();
  if (on) dock.insertAdjacentHTML("beforeend", `<div class="keptbar robar" id="robar"><span class="ms">${chan ? "campaign" : "block"}</span>${chan ? "Kanal · nur lesen, Reagieren geht" : "Antworten ist in diesem Chat nicht möglich"}</div>`);
  const sub = $(".chead .t small"); if (sub && cur()?.type === "group") sub.textContent = chan ? "Kanal" : "Gruppe";
}
const CANEDIT = new Map();   // Chat → false, wenn das Netzwerk nicht bearbeiten kann (aus /messages: can_edit)
const EDITR = new Map();     // Chat → {ok, age, count}: ob, wie lange nach dem Senden (s) und wie oft das Netzwerk Bearbeiten erlaubt (aus /messages)
// „Bearbeiten“ nur, wenn es wirklich noch geht: Netzwerk kann es (Snapchat nie), Frist nicht vorbei (Instagram 15 min; WhatsApp ohne Frist), nicht zu oft bearbeitet
function canEdit(m) {
  if (!m?.mine || !m.text || m.files?.length || m.pending || m.deleted || m.edit_failed) return false;
  if (CANEDIT.get(cid(m)) === false || CANEDIT.get(S.id) === false || msgNet(m) === "snapchat") return false;
  const r = EDITR.get(cid(m)); if (!r) return true;   // unbekannt: anbieten, das Netzwerk entscheidet
  if (!r.ok) return false;
  // Frist nur, wo sie wirklich greift: WhatsApp meldet 15 min, über Beeper ging Bearbeiten aber auch deutlich später noch (Simon, 02.12.2026)
  if (r.age && m.at && msgNet(m) !== "whatsapp" && Date.now() - Date.parse(m.at) > r.age * 1000) return false;
  return !(r.count && (m.prev?.length || 0) >= r.count);
}
function editFail(m) {
  if (!m.edit_failed) return "";
  const orig = (m.prev || [])[0], c = cur(), net = netName(m.chat ? known(m.chat)?.network : c?.network);
  return `<div class="efail"><span class="ms">error</span><span>Bearbeitung nicht gesendet – ${esc(net)} kann keine Nachrichten bearbeiten.${orig ? ` Die anderen sehen noch: „${esc(orig.length > 140 ? orig.slice(0, 140) + "…" : orig)}“` : ""}</span></div>`;
}
const seenBtn = (m) => PREFS.snap_open && PREFS.snap_seen === "button" && snapUnseen(m)
  ? `<button type="button" class="snapseen" data-a="snapseen"><span class="ms">visibility</span>Als gesehen markieren</button>` : "";
async function markUnread(c, msgId) {   // in Beeper wieder ungelesen – auf Wunsch ab einer bestimmten Nachricht
  if (!c) return;
  const before = c.unread;
  unSeen(c);
  c.unread = Math.max(1, c.unread || 0); refreshReadBar(); drawList();
  try {
    const r = await api(`/chats/${encodeURIComponent(c.id)}/unread`, { method: "POST", body: JSON.stringify(msgId ? { message_id: msgId } : {}) });
    if (r.unread) c.unread = r.unread;
    refreshReadBar(); drawList(); toast("Als ungelesen markiert");
  } catch (e) {
    c.unread = before; markSeen(c); saveSeen(); refreshReadBar(); drawList(); toast(`Als ungelesen markieren ging nicht: ${e.message}`);
  }
}
// ---------------- Angepinnte Chats (echte Beeper-Pins, höchstens 3 – stehen immer oben) ----------------
let PINS = (() => { try { return JSON.parse(localStorage.getItem("chats-pins") || "[]"); } catch { return []; } })(), PIN_MAX = 3;
async function loadPins() {
  try {
    const d = await api("/pins");
    PINS = d.items; PIN_MAX = d.max || 3;
    waSyncList(PINS);
    try { localStorage.setItem("chats-pins", JSON.stringify(PINS)); } catch {}
    drawList();
  } catch { /* dann bleibt der letzte Stand */ }
}
// ---------------- Geburtstage und besondere Tage (Google Kontakte, chats/app/birthdays.py) ----------------
// Am Tag selbst steht die Person oben bei den angepinnten Chats (mit Kuchen), eine Woche vorher zeigt der Chat-Kopf einen Kuchen-Knopf,
// die Kontaktinfo nennt Geburtstag und besondere Tage. Der Dienst ordnet die Kontakte den Chats zu (Nummer, E-Mail, eindeutiger Name).
let BDAY = (() => { try { return JSON.parse(localStorage.getItem("chats-bday") || "[]"); } catch { return []; } })(), bdayT = 0;
let BDAY_ALL = (() => { try { const a = JSON.parse(localStorage.getItem("chats-bday-all") || "null"); return Array.isArray(a) ? a : BDAY; } catch { return BDAY; } })();
let bdayOn = true, bdayLoaded = false;
async function loadBdays() {
  try {
    const d = await api("/birthdays"); BDAY = d.items || []; BDAY_ALL = d.all || d.items || []; bdayOn = d.on !== false; bdayLoaded = true; bdayT = Date.now();
    try { localStorage.setItem("chats-bday", JSON.stringify(BDAY)); localStorage.setItem("chats-bday-all", JSON.stringify(BDAY_ALL)); } catch {}
    drawList(); if (S.id && $(".chead")) { $(".chead").outerHTML = head(); toChip(); }
    if ($("#info")) redrawInfo();
  } catch { /* dann bleibt der letzte Stand */ }
}
const bdayToday = () => { const n = new Date(); return new Date(n.getFullYear(), n.getMonth(), n.getDate()); };
function bdayIn(day) {   // Tage bis zum nächsten Mal, ab heute (lokal) – der Dienst rechnet „date“ für sein Heute, das kann über Mitternacht veralten
  const t = bdayToday(), at = (y) => { const d = new Date(y, day.month - 1, day.day); return d.getMonth() !== day.month - 1 ? new Date(y, 1, 28) : d; };
  let d = at(t.getFullYear()); if (d < t) d = at(t.getFullYear() + 1);
  return { at: d, n: Math.round((d - t) / 864e5), years: day.year ? d.getFullYear() - day.year : 0 };
}
function bdayOf(c) {   // Eintrag für einen Chat (auch zusammengeführt: ein Treffer in einem Chat der Gruppe gilt für die Gruppe)
  if (!c) return null;
  const ids = new Set([c.id, ...(c.merged || []).map((x) => x.id), ...(grpOf(c.id)?.chats || []).map((x) => x.id)]);
  return BDAY.find((b) => b.chats.some((id) => ids.has(id))) || null;
}
function bdayDays(b, max = 400) { return (b?.days || []).map((d) => ({ ...d, ...bdayIn(d) })).filter((d) => d.n <= max).sort((x, y) => x.n - y.n); }
const bdayWhen = (n) => n === 0 ? "heute" : n === 1 ? "morgen" : n === 2 ? "übermorgen" : `in ${n} Tagen`;
const fmtBday = new Intl.DateTimeFormat("de-DE", { weekday: "short", day: "numeric", month: "long" });
const BDAY_MONTHS = ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November", "Dezember"];
function bdayLine(d, name) {   // [Titel, Hinweis]
  const bd = d.art === "Geburtstag";
  return [bd ? `${d.n === 0 ? "Hat heute" : `Hat ${bdayWhen(d.n)}`} Geburtstag` : `${d.art} ${bdayWhen(d.n)}`,
    [fmtBday.format(d.at), d.years ? (bd ? `wird ${d.years}` : `${d.years} Jahre`) : "", name].filter(Boolean).join(" · ")];
}
function bdayTiles(pinned) {   // heute: Personen mit Geburtstag/besonderem Tag als Kacheln oben (wer schon angepinnt ist, bekommt nur den Kuchen)
  const have = new Set(pinned.flatMap((c) => [c.id, ...(c.merged || []).map((m) => m.id)])), out = [];
  for (const b of BDAY) {
    if (!bdayDays(b, 0).length || b.chats.some((id) => have.has(id))) continue;
    const id = b.chats[0], c = rowChat(grpOf(id)?.id || id) || known(id);
    if (!c || out.some((x) => x.id === c.id)) continue;
    out.push({ ...c, title: c.title && !/^(Chat|Unbekannt)$/.test(c.title) ? c.title : b.name, bday: true });
  }
  return out;
}
function bdayChatOf(b) {   // passender Chat für Profilbild und Klick (zusammengeführte Gruppe zuerst)
  const ids = b?.chats || []; if (!ids.length) return null;
  for (const id of ids) { const g = grpOf(id); if (g) { const c = rowChat(g.id); return { id: g.id, avId: c?.av || g.id, chat: c }; } }
  for (const id of ids) { const c = known(id); if (c) return { id: c.id, avId: c.av || c.id, chat: c }; }
  return { id: ids[0], avId: ids[0], chat: null };
}
function bdayEntries() {   // alle Personen mit eingetragenem Geburtstag (für die Unterseite „Geburtstage“ & Zähler)
  const out = [];
  for (const b of BDAY_ALL) {
    const raw = (b.days || []).find((x) => x.art === "Geburtstag"); if (!raw) continue;
    const chat = bdayChatOf(b), name = clean(b.name || chat?.chat?.title || "Unbekannt");
    out.push({ name, day: { ...raw, ...bdayIn(raw) }, chat });
  }
  return out;
}
const bdayTodayCount = () => bdayEntries().filter((e) => e.day.n === 0).length;
const bdaySoonCount = () => bdayEntries().filter((e) => e.day.n <= 7).length;
function drawBdayList() {
  const L = $("#list");
  fbtnState();
  if (bdayLoaded && !bdayOn) {
    listHtml(L, '<div class="empty"><span class="ms">cake</span>Google-Kontakte sind nicht verbunden.</div>');
    return;
  }
  const all = bdayEntries(), q = S.q.trim(), nq = norm(q);
  if (!all.length) {
    listHtml(L, `<div class="empty"><span class="ms">cake</span>${bdayLoaded ? "Keine Geburtstage in deinen Google-Kontakten eingetragen." : "Lädt …"}</div>`);
    return;
  }
  const hit = (e) => {
    const mName = BDAY_MONTHS[e.day.month - 1] || "", dd = String(e.day.day).padStart(2, "0"), mm = String(e.day.month).padStart(2, "0");
    const extra = e.chat?.chat ? `${e.chat.chat.title || ""} ${nameOf(e.chat.id)}` : "";
    return norm(`${e.name} ${extra} ${mName} ${e.day.day}.${e.day.month}.${e.day.year || ""} ${dd}.${mm}.${e.day.year || ""}`).includes(nq);
  };
  const items = nq ? all.filter(hit) : all;
  if (nq && !items.length) {
    listHtml(L, `<div class="empty"><span class="ms">search_off</span>Kein Geburtstag zu „${esc(q)}“ gefunden.</div>`);
    return;
  }
  const avOf = (e) => `<span class="bdav">${avatar(e.name, e.chat ? e.chat.avId : "")}${e.day.n === 0 ? '<span class="bdcake" title="Hat heute Geburtstag"><span class="ms">cake</span></span>' : ""}</span>`;
  const pill = (d, always = false) => d.n === 0 ? '<span class="bdpill now">Heute</span>' : d.n === 1 ? '<span class="bdpill soon">Morgen</span>' : d.n === 2 ? '<span class="bdpill soon">Übermorgen</span>' : d.n <= 14 ? `<span class="bdpill soon">In ${d.n} T.</span>` : always ? `<span class="bdpill">In ${d.n} T.</span>` : "";
  let html = "";
  if (!nq) {
    html += `<div class="bdhead"><span class="bdhic"><span class="ms">cake</span></span><div class="bdht"><b>Geburtstage</b><small>${all.length} ${all.length === 1 ? "Person" : "Personen"}</small></div></div>`;
    const byNext = [...all].sort((a, b) => a.day.n - b.day.n || a.name.localeCompare(b.name, "de"));
    const upcoming = [];
    for (const e of byNext) {
      if (e.day.n === 0 || upcoming.length < 3 || (upcoming.length < 6 && e.day.n === upcoming[upcoming.length - 1].day.n)) upcoming.push(e);
      else break;
    }
    if (upcoming.length) {
      const card = (e) => {
        const d = e.day, sub = [fmtBday.format(d.at), d.years ? `wird ${d.years}` : ""].filter(Boolean).join(" · ");
        return `<div class="bdcard${d.n === 0 ? " today" : ""}${e.chat ? " tap" : ""}"${e.chat ? ` data-bchat="${esc(e.chat.id)}" role="button" tabindex="0"` : ""}>${avOf(e)}<div class="bdinfo"><div class="rtitle">${esc(e.name)}</div><div class="bdsub">${esc(sub)}</div></div><div class="bdend">${pill(d, true)}${e.chat ? '<span class="ms bdgo" aria-hidden="true">chat</span>' : ""}</div></div>`;
      };
      html += `<div class="bdsec"><div class="bdst">Als Nächstes</div><div class="bdnext">${upcoming.map(card).join("")}</div></div>`;
    }
  }
  const curMonth = bdayToday().getMonth() + 1;
  const byMonth = new Map();
  for (const e of items) { const list = byMonth.get(e.day.month) || []; list.push(e); byMonth.set(e.day.month, list); }
  const row = (e) => {
    const d = e.day, born = `${d.day}. ${BDAY_MONTHS[d.month - 1]}${d.year ? ` ${d.year}` : ""}`, sub = [born, d.years ? `wird ${d.years}` : ""].filter(Boolean).join(" · ");
    const right = pill(d, false) || `<span class="bdday">${d.day}.</span>`;
    return `<div class="bdp${d.n === 0 ? " today" : ""}${e.chat ? " tap" : ""}"${e.chat ? ` data-bchat="${esc(e.chat.id)}" role="button" tabindex="0"` : ""}>${avOf(e)}<div class="bdinfo"><div class="rtitle">${esc(e.name)}</div><div class="bdsub">${esc(sub)}</div></div><div class="bdend">${right}${e.chat ? '<span class="ms bdgo" aria-hidden="true">chat</span>' : ""}</div></div>`;
  };
  for (let m = 1; m <= 12; m++) {
    const list = byMonth.get(m); if (!list?.length) continue;
    list.sort((a, b) => a.day.day - b.day.day || a.name.localeCompare(b.name, "de"));
    html += `<div class="bdm"><div class="bdmh${!nq && m === curMonth ? " cur" : ""}"><span>${BDAY_MONTHS[m - 1]}</span>${!nq && m === curMonth ? '<span class="bdcur">aktuell</span>' : ""}<span class="bdmc">${list.length}</span></div><div class="bdmlist">${list.map(row).join("")}</div></div>`;
  }
  listHtml(L, `<div class="bdpage">${html}</div>`);
  pvReapply();
}
function bdayBtn() {
  const d = bdayDays(bdayOf(cur()), 7)[0]; if (!d) return "";
  const t = bdayLine(d, "")[0];
  return `<button class="icon-btn bday float${d.n === 0 ? " now" : ""}" data-a="bday" aria-label="${esc(t)}" title="${esc(t)}"><span class="ms">cake</span>${d.n ? `<i>${d.n}</i>` : ""}</button>`;
}
function bdayCard(c) {   // Kontaktinfo: Geburtstag und besondere Tage aus Google Kontakte
  const b = bdayOf(c); if (!b) return "";
  const row = (d) => { const bd = d.art === "Geburtstag", born = d.year ? `${d.day}.${d.month}.${d.year}` : `${d.day}.${d.month}.`;
    return `<div class="irow bdrow${d.n <= 7 ? " soon" : ""}"><span class="ms">${bd ? "cake" : "celebration"}</span><span class="it"><b>${esc(bd ? `Geburtstag am ${born}` : `${d.art} · ${born}`)}</b><small>${esc(`${d.n === 0 ? "Heute" : `Nächstes Mal ${bdayWhen(d.n)}`}, ${fmtBday.format(d.at)}${d.years ? ` · ${bd ? "wird" : ""} ${d.years}${bd ? "" : " Jahre"}` : ""}`)}</small></span></div>`; };
  return `<div class="iitem" style="--o:2"><div class="icard"><small>Geburtstag & besondere Tage</small>${bdayDays(b).map(row).join("")}<p class="ihint">Aus deinen Google-Kontakten · ${esc(b.name)}</p></div></div>`;
}
function bdaySheet() {
  const c = cur(), b = bdayOf(c); if (!b) return;
  const items = bdayDays(b).map((d, i) => { const [t, sm] = bdayLine(d, ""); return [`d${i}`, d.art === "Geburtstag" ? "cake" : "celebration", t, sm]; });
  sheetPick([...items, ["info", "contact_page", "Kontaktinfo", `Aus deinen Google-Kontakten · ${b.name}`]], "", () => openInfo());
}
async function togglePin(c) {
  const on = !PINS.some((p) => p.id === c.id), before = PINS;
  if (on && PINS.length >= PIN_MAX) return toast(`Höchstens ${PIN_MAX} Chats anpinnen – löse erst einen.`);
  PINS = on ? [...PINS, { ...c, pinned: true }] : PINS.filter((p) => p.id !== c.id);
  drawList();
  try { await api(`/chats/${encodeURIComponent(c.id)}/pin`, { method: "POST", body: JSON.stringify({ pinned: on }) }); loadPins(); }
  catch (e) { PINS = before; drawList(); toast(`${on ? "Anpinnen" : "Lösen"} ging nicht: ${e.message}`); }
}
// ---------------- Zusammengeführte Chats (nur hier, Beeper bleibt unberührt) ----------------
// Eine Gruppe heißt nach ihrem ersten Chat; ihre ID ist dessen ID. In der Liste steht sie als eine Zeile, im Chat als ein gemeinsamer Verlauf.
let MERGES = (() => { try { return JSON.parse(localStorage.getItem("chats-merges") || "[]"); } catch { return []; } })();
const grpOf = (id) => MERGES.find((g) => g.chats.some((c) => c.id === id));
// In einer Zusammenführung auf „nur mitlesen“ gestellt: Nachrichten stehen im Verlauf, darüber wird aber nie geantwortet (auch nicht automatisch)
const noReply = (id) => MERGES.some((g) => (g.noreply || []).includes(id));
const replyable = (c) => (c?.merged || []).filter((x) => !noReply(x.id));
const isGrp = (id) => MERGES.some((g) => g.id === id);
// Vorschläge zum Zusammenführen (Einstellungen): dieselbe Person in mehreren Apps – der Dienst sucht, du entscheidest (org.py)
let SUGG = null;
async function loadSugg() { try { SUGG = (await api("/merges/suggestions")).items; redrawSett(); } catch { /* ohne Vorschläge */ } }
function suggSheet(sg, picked = null, nameVal = "") {
  closeMenu();
  const all = [...sg.chats], on = picked || new Set(all.map((x) => x.id));
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  const draw = () => {
    const n = all.filter((x) => on.has(x.id)).length;
    d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd gset"><div class="fwd-top"><b>Zusammenführen?</b><button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    <div class="fwd-list">
      <div class="gset-h">${esc(sg.reason || "Vorschlag")} – stimmt das? Abwählen, was nicht dazugehört.</div>
      ${all.map((x) => `<button class="fwd-row ${on.has(x.id) ? "on" : ""}" data-m="${esc(x.id)}">${netAv(x)}<span class="fwd-t">${esc(clean(x.title))}<small>${esc(netName(x.network))}</small></span>${tick(on.has(x.id))}</button>`).join("")}
      <button class="fwd-row" data-add="1"><span class="av"><span class="ms">add</span></span><span class="fwd-t">Weitere Chats dazunehmen</span></button>
      <div class="gset-h">Name (frei lassen = ${esc(clean(all.find((x) => on.has(x.id))?.title || all[0].title))})</div>
      <label class="search"><span class="ms">edit</span><input id="sgname" maxlength="100" value="${esc(nameVal)}" autocomplete="off"></label>
    </div>
    <div class="sugg-btns"><button class="btn ghost" data-no="1">Nicht vorschlagen</button><button class="btn fwd-go" ${n < 2 ? "disabled" : ""}>Zusammenführen${n > 2 ? ` · ${n}` : ""}</button></div></div>`;
  };
  draw();
  d.addEventListener("click", async (e) => {
    if (e.target.closest("[data-x=close]") || e.target.classList.contains("ctx-back")) return closeMenu();
    nameVal = d.querySelector("#sgname")?.value || "";
    const m = e.target.closest("[data-m]");
    if (m) { const id = m.dataset.m; if (on.has(id)) on.delete(id); else on.add(id); draw(); return; }
    if (e.target.closest("[data-add]")) {
      const first = all.find((x) => on.has(x.id)) || all[0];
      return chatPick({ title: "Dazunehmen …", verb: "Dazunehmen", multi: true, from: first, skip: new Set(all.map((x) => x.id)) }, (to) => {
        for (const c of to.flatMap((c) => c.merged || [c])) if (!all.some((x) => x.id === c.id)) { all.push({ id: c.id, title: c.title, network: c.network || "" }); on.add(c.id); }
        suggSheet({ ...sg, chats: all }, on, nameVal);
      });
    }
    if (e.target.closest("[data-no]")) {
      closeMenu();
      try { await api("/merges/suggestions/dismiss", { method: "POST", body: JSON.stringify({ chats: sg.chats.map((x) => x.id) }) }); } catch (err) { return toast(`Ging nicht: ${err.message}`); }
      SUGG = (SUGG || []).filter((x) => x.id !== sg.id); redrawSett(); return toast("Wird nicht mehr vorgeschlagen");
    }
    if (!e.target.closest(".fwd-go")) return;
    const pick = all.filter((x) => on.has(x.id)), name = nameVal.trim();
    if (pick.length < 2) return;
    closeMenu();
    try {
      const r = await api("/merges", { method: "POST", body: JSON.stringify({ chats: pick.map((x) => ({ id: x.id, title: clean(x.title || ""), network: x.network || "" })) }) });
      if (name && r.id) await api(`/merges/${encodeURIComponent(r.id)}`, { method: "PATCH", body: JSON.stringify({ name }) });
      // Abgewählte: genau diese Paarungen nicht wieder vorschlagen
      const off = sg.chats.filter((x) => !on.has(x.id)).map((x) => x.id);
      if (off.length) for (const o of off) api("/merges/suggestions/dismiss", { method: "POST", body: JSON.stringify({ chats: [o, ...pick.map((x) => x.id)] }) }).catch(() => {});
      await loadMerges(); SUGG = (SUGG || []).filter((x) => x.id !== sg.id); redrawSett();
      toast(`${name || clean(pick[0].title)}: ${pick.length} Chats zusammengeführt`);
    } catch (err) { toast(`Zusammenführen ging nicht: ${err.message}`); }
  });
  document.body.append(d);
}
let NAMES = (() => { try { return JSON.parse(localStorage.getItem("chats-names") || "{}"); } catch { return {}; } })();
const nameOf = (id) => NAMES[id] || "";
const withName = (c) => {
  if (!c) return c;
  const orig = c.orig_title ?? c.title ?? "";
  const custom = !c.merged ? nameOf(c.id) || (isKept(c.id) ? nameOf(c.id.slice(5)) : "") : "";
  return custom ? { ...c, orig_title: orig, title: custom } : c.orig_title !== undefined ? c : { ...c, orig_title: orig };
};
function refreshTitles() {
  drawList(); redrawInfo();
  if (S.id && $(".chead")) { $(".chead").outerHTML = head(); toChip(); }
}
async function loadNames() {
  try {
    NAMES = (await api("/names")).names || {};
    try { localStorage.setItem("chats-names", JSON.stringify(NAMES)); } catch {}
    refreshTitles();
  } catch { /* letzter Stand bleibt */ }
}
function setOwnAv(a) {
  OWN_AV = a || {};
  try { localStorage.setItem("chats-avatars", JSON.stringify(OWN_AV)); } catch {}
  if ($(".chead")) $(".chead").outerHTML = head();
  drawList(); redrawInfo(); toChip();
}
async function loadOwnAv() { try { setOwnAv((await api("/avatars")).avatars); } catch { /* letzter Stand bleibt */ } }
async function loadMerges() {
  try {
    MERGES = (await api("/merges")).items;
    DEAD = null;
    STATS.clear();
    try { localStorage.setItem("chats-merges", JSON.stringify(MERGES)); } catch {}
    refreshTitles();
  } catch { /* letzter Stand bleibt */ }
}
let DEAD = null;   // null = noch nicht geprüft, sonst [{grp, group_name, old, best, candidates, already}]
async function loadDead() {
  toast("Prüfe zusammengeführte Chats …");
  try {
    DEAD = (await api("/merges/dead?fresh=1")).items || [];
    redrawSett();
    if (!DEAD.length) return toast("Alle zusammengeführten Chats sind aktiv");
    deadSheet(DEAD);
  } catch (e) { toast(`Prüfung ging nicht: ${e.message}`); }
}
function deadSheet(items, picks = null) {
  closeMenu();
  const key = (it) => `${it.grp}|${it.old.id}`;
  const state = picks || new Map(items.map((it) => [key(it), { on: !!(it.best || it.already), cand: it.best || null }]));
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  const draw = () => {
    const cnt = items.filter((it) => state.get(key(it))?.on).length;
    d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd gset"><div class="fwd-top"><b>Tote Chats (${items.length})</b><button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
      <div class="fwd-list">
        <div class="gset-h">Diese Chats kennt Beeper nicht mehr (z. B. nach Konto-Neuverbindung). Haken an = ersetzen bzw. entfernen.</div>
        ${items.map((it) => {
          const st = state.get(key(it)), net = netName(it.old.network), gtitle = clean(it.group_name || it.old.title);
          const sub = st.cand ? `→ Ersetzen durch ${clean(st.cand.title)} (${Math.round(st.cand.score * 100)} %)`
            : it.already ? `→ ${net || "App"} schon in der Gruppe · alten entfernen`
            : "→ Kein passender Ersatz · aus Gruppe entfernen";
          return `<div class="fwd-row ${st.on ? "on" : ""}" data-dk="${esc(key(it))}">${netAv(it.old)}<span class="fwd-t">${esc(gtitle)} · ${esc(clean(it.old.title))}${net ? ` (${esc(net)})` : ""}<small>${esc(sub)}</small></span>${it.candidates?.length ? `<button type="button" class="icon-btn" data-dch="${esc(key(it))}" title="Ersatz wählen" aria-label="Ersatz wählen"><span class="ms">swap_horiz</span></button>` : ""}${tick(st.on)}</div>`;
        }).join("")}
      </div>
      <div class="sugg-btns"><button class="btn ghost" data-x="close">Abbrechen</button><button class="btn fwd-go" ${cnt ? "" : "disabled"}>Anwenden (${cnt})</button></div></div>`;
  };
  draw();
  d.addEventListener("click", async (e) => {
    if (e.target.closest("[data-x=close]") || e.target.classList.contains("ctx-back")) return closeMenu();
    const ch = e.target.closest("[data-dch]");
    if (ch) {
      const k = ch.dataset.dch, it = items.find((x) => key(x) === k), st = state.get(k);
      const opts = [...(it.candidates || []).map((c) => [c.id, "sync_alt", clean(c.title), `${netName(c.network)} · ${Math.round(c.score * 100)} % Ähnlichkeit`]),
        ["", "delete_outline", "Nur entfernen", it.already ? "Diese App ist schon mit einem lebenden Chat in der Gruppe" : "Toten Chat ohne Ersatz aus der Gruppe nehmen"]];
      return sheetPick(opts, st.cand?.id || "", (id) => {
        st.cand = id ? it.candidates.find((c) => c.id === id) || null : null;
        st.on = true;
        deadSheet(items, state);
      });
    }
    const row = e.target.closest("[data-dk]");
    if (row) { const st = state.get(row.dataset.dk); st.on = !st.on; draw(); return; }
    if (!e.target.closest(".fwd-go")) return;
    const ops = items.filter((it) => state.get(key(it))?.on).map((it) => {
      const c = state.get(key(it)).cand;
      return { grp: it.grp, old: it.old.id, new: c ? { id: c.id, title: clean(c.title || ""), network: c.network || "" } : null };
    });
    if (!ops.length) return;
    closeMenu();
    try {
      const r = await api("/merges/replace", { method: "POST", body: JSON.stringify({ ops }) });
      if (r?.items) { MERGES = r.items; try { localStorage.setItem("chats-merges", JSON.stringify(MERGES)); } catch {} }
      DEAD = items.filter((it) => !state.get(key(it))?.on);
      drawList(); redrawSett(); loadChats({ quiet: true }); loadOrg(); loadFlags(); loadAutoRead(); loadMutes(); uiLoad();
      toast(`${ops.length} ${ops.length === 1 ? "Eintrag" : "Einträge"} aktualisiert`);
    } catch (err) { toast(`Ging nicht: ${err.message}`); }
  });
  document.body.append(d);
}
// Chat „Ida“ (chats/app/ida.py): direkt mit Ida schreiben, ihre Benachrichtigungen kommen auch hier an. Steht wie ein Chat in der Liste.
let IDA = (() => { try { return JSON.parse(localStorage.getItem("chats-ida") || "null"); } catch { return null; } })();
const isIda = (id) => id === "ida";
async function loadIda() {
  try {
    const d = await api("/ida");
    IDA = d.on ? d.chat || IDA : null;
    try { localStorage.setItem("chats-ida", JSON.stringify(IDA)); } catch { /* egal */ }
    drawList(); if (isIda(S.id) && $(".chead")) refreshReadBar();
  } catch { /* letzter Stand bleibt */ }
}
// WebUntis-Nachrichten (chats/app/untis.py): pro Lehrkraft ein Chat „untis:<name>“; alle Lehrkräfte findet die Suche (neuer Chat)
// Entwürfe: Was im Eingabefeld steht und nicht gesendet ist, bleibt pro Chat liegen. Sparsam: Beim Tippen geht nichts übers Netz, nur einmal
// kurz nach der letzten Taste in den Gerätespeicher. Zum Server (für andere Geräte) gehen die geänderten Entwürfe gesammelt in einer Anfrage,
// wenn man den Chat verlässt oder die App in den Hintergrund geht. Abgeholt wird beim Start und beim Zurückholen der App – kein Timer, kein Live.
const DR_KEY = "chats-drafts";
const DRAFTS = (() => { try { return new Map(Object.entries(JSON.parse(localStorage.getItem(DR_KEY) || "{}"))); } catch { return new Map(); } })();
const drDirty = new Set();
let drT = null;
const draftOf = (id) => (id && DRAFTS.get(id)?.t) || "";
function drStore() { clearTimeout(drT); drT = null; try { localStorage.setItem(DR_KEY, JSON.stringify(Object.fromEntries(DRAFTS))); } catch { /* voll: nur im Speicher */ } }
function setDraft(id, text) {
  if (!id) return;
  const t = String(text || "").trim() ? String(text) : "";   // nur Leerzeichen = kein Entwurf
  const old = DRAFTS.get(id);
  if (old ? old.t === t : !t) return;   // unverändert (oder schon leer)
  DRAFTS.set(id, { t, at: Date.now() }); drDirty.add(id);   // leer bleibt als „gelöscht“ stehen, bis der Server es kennt
  clearTimeout(drT); drT = setTimeout(drStore, 1500);
}
function flushDrafts() {
  if (drT) drStore();
  if (!drDirty.size) return;
  const items = Object.fromEntries([...drDirty].map((id) => [id, DRAFTS.get(id)]).filter(([, v]) => v));
  drDirty.clear();
  // keepalive: kommt auch noch an, wenn die Seite gerade zugeht
  fetch(`${API}/drafts`, { method: "POST", credentials: "same-origin", keepalive: true, headers: { "content-type": "application/json" }, body: JSON.stringify({ items }) })
    .then((r) => {
      if (!r.ok) throw new Error();
      let gone = false;   // gelöschte, die der Server jetzt kennt, brauchen wir hier nicht mehr
      for (const [id, v] of Object.entries(items)) if (!v.t && DRAFTS.get(id) === v) { DRAFTS.delete(id); gone = true; }
      if (gone) drStore();
    })
    .catch(() => { for (const id in items) drDirty.add(id); });   // nicht angekommen: beim nächsten Mal noch einmal
}
async function loadDrafts() {
  let d; try { d = await api("/drafts"); } catch { return; }
  const ta = $("#txt"), open = S.id, before = draftOf(open);
  let changed = false;
  for (const [id, v] of Object.entries(d.items || {})) {
    const mine = DRAFTS.get(id);
    if (mine && mine.at >= v.at) continue;   // hier neuer (oder gleich)
    if (!v.t) { if (mine) { DRAFTS.delete(id); drDirty.delete(id); changed = true; } continue; }
    DRAFTS.set(id, { t: v.t, at: v.at }); drDirty.delete(id); changed = true;
  }
  if (!changed) return;
  drStore(); drawList();
  // offener Chat: nur übernehmen, wenn hier seitdem nichts getippt wurde
  if (ta && open && S.id === open && !S.edit && ta.value === before && document.activeElement !== ta) { ta.value = draftOf(open); fitTxt(ta); sendMode(); }
}
// Gemerkte Nachrichten (Lesezeichen, wie „Markieren“ bei WhatsApp): lange drücken → Merken, dazu eine eigene Notiz, über die die Suche die
// Nachricht auch findet. Der Dienst hebt eine Kopie der Nachricht auf (Liste auf der Info-Seite ohne Beeper-Abfrage). Am Gerät liegt nur, was
// gemerkt ist (Chat|ID → Notiz). Sparsam wie die Entwürfe: abgeholt beim Start und beim Zurückholen der App, kein Timer, kein Live.
const BM_KEY = "chats-bm";
const BM = (() => { try { return new Map(Object.entries(JSON.parse(localStorage.getItem(BM_KEY) || "{}"))); } catch { return new Map(); } })();
const BMP = new Map();   // Info-Seite: Chat → gemerkte Nachrichten mit Kopie (kurz gemerkt)
const bmKey = (m) => `${cid(m)}|${mid(m)}`;
const isBm = (m) => !!m && BM.has(bmKey(m));
const bmIds = (c) => (c?.merged || (c ? [c] : [])).map((x) => x.id);
const bmCount = (c) => { const ids = new Set(bmIds(c)); let n = 0; for (const k of BM.keys()) if (ids.has(k.slice(0, k.indexOf("|")))) n++; return n; };
function bmStore() { try { localStorage.setItem(BM_KEY, JSON.stringify(Object.fromEntries(BM))); } catch { /* voll: nur im Speicher */ } }
async function loadBm() {
  let d; try { d = await api("/bookmarks"); } catch { return; }
  const next = new Map((d.items || []).map((x) => [`${x.chat}|${x.id}`, { note: x.note || "" }]));
  if (JSON.stringify([...next]) === JSON.stringify([...BM])) return;
  BM.clear(); for (const [k, v] of next) BM.set(k, v);
  bmStore(); BMP.clear();
  if ($("#msgs") && S.msgs.length) drawMsgs();
  if ($("#info")) redrawInfo();
}
function bmCopy(m) {   // was der Dienst aufhebt: die Nachricht so, wie die Suche sie liefert (echte ID, Chat daneben)
  const x = { ...m, id: mid(m), chat: cid(m) };
  for (const k of ["mid", "pending", "pendingFile", "pendingFwd", "progress", "typing", "options"]) delete x[k];
  if (x.reply_to) x.reply_to = String(x.reply_to).split("~").pop();
  return x;
}
async function toggleBm(m) {
  const k = bmKey(m), had = BM.get(k);
  if (had) BM.delete(k); else BM.set(k, { note: "" });
  bmStore(); BMP.delete(S.id); drawMsgs(); buzz(10);
  const path = `/bookmarks/${encodeURIComponent(cid(m))}/${encodeURIComponent(mid(m))}`;
  try {
    if (had) { await api(path, { method: "DELETE" }); toast("Nicht mehr gemerkt", () => toggleBm(m)); }
    else { await api(path, { method: "PUT", body: JSON.stringify({ msg: bmCopy(m) }) }); toast("Gemerkt – tippen für eine Notiz", () => bmNote(m)); }
  } catch (e) {
    if (had) BM.set(k, had); else BM.delete(k);
    bmStore(); drawMsgs(); toast(`${had ? "Entfernen" : "Merken"} ging nicht: ${e.message}`);
  }
}
function bmNote(m, done = null) {   // Notiz zur gemerkten Nachricht (z. B. „Arbeitszeiten“) – die Suche findet die Nachricht dann auch darüber
  closeMenu();
  const k = bmKey(m), old = BM.get(k)?.note || "";
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><form class="sheet namesheet bmsheet"><b>Notiz zur Nachricht</b>
    <p class="bmq">${esc((m.text || (m.files[0] ? (m.files[0].name || "Datei") : "Nachricht")).slice(0, 140))}</p>
    <textarea maxlength="2000" rows="3" placeholder="z. B. Arbeitszeiten – darüber findest du sie in der Suche">${esc(old)}</textarea>
    <div class="sure-btns">${old ? '<button class="btn ghost" data-n="del" type="button">Notiz löschen</button>' : ""}<button class="btn" type="submit">Speichern</button></div></form>`;
  const ta = d.querySelector("textarea");
  const save = async (note) => {
    closeMenu();
    const before = BM.get(k);
    BM.set(k, { note }); bmStore(); BMP.delete(S.id);
    try {
      await api(`/bookmarks/${encodeURIComponent(cid(m))}/${encodeURIComponent(mid(m))}`, { method: "PUT", body: JSON.stringify(before ? { note } : { note, msg: bmCopy(m) }) });
      toast(note ? "Notiz gespeichert" : "Notiz gelöscht");
    } catch (e) { if (before) BM.set(k, before); else BM.delete(k); bmStore(); toast(`Notiz ging nicht: ${e.message}`); }
    if ($("#msgs")) drawMsgs();
    if ($("#info")) redrawInfo();
    done?.();
  };
  d.querySelector("form").onsubmit = (e) => { e.preventDefault(); save(ta.value.trim()); };
  d.querySelector("[data-n=del]")?.addEventListener("click", () => save(""));
  d.querySelector(".ctx-back").onclick = closeMenu;
  document.body.append(d); setTimeout(() => { ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); }, 60);
}
async function loadBmFull(c) {   // Info-Seite: die gemerkten Nachrichten dieses Chats mit Kopie
  if (!c || !bmCount(c)) { BMP.delete(c?.id); return; }
  try { BMP.set(c.id, (await api(`/chats/${encodeURIComponent(c.id)}/bookmarks`)).items || []); if ($("#info") && cur()?.id === c.id) redrawInfo(); } catch { /* ohne Vorschau */ }
}
// Eingabefeld so hoch wie der Text, höchstens gut die Hälfte des sichtbaren Chats. Ab 3 Zeilen das breite Feld (.long): ohne Plus, der KI-Knopf steht über Senden.
// Zurück erst, wenn der Text deutlich kürzer ist als beim Umschalten: im breiten Feld braucht er weniger Zeilen, sonst spränge es hin und her.
const TXT_LINE = 22, TXT_PAD = 26;
let longAt = 0;
function fitTxt(ta) {
  const form = ta.closest("#form"), top = ta.scrollTop, end = ta.selectionEnd === ta.value.length;
  const size = () => { ta.style.height = "auto"; return ta.value ? ta.scrollHeight : 0; };
  let h = size();
  if (form) {
    const was = form.classList.contains("long"), n = ta.value.length, on = was ? n > longAt * .75 : h >= TXT_PAD + 3 * TXT_LINE - 4;
    if (on !== was) {
      longAt = on ? n : 0; form.classList.toggle("long", on);
      const ai = $("#aiBtn"), col = form.querySelector(".sendcol");
      if (ai && col) { if (on) col.prepend(ai); else form.querySelector(".inwrap").append(ai); ani(ai, [{ opacity: 0, transform: "scale(.6)" }, { opacity: 1, transform: "none" }]); }
      if (!on) ani($("#attachBtn"), [{ opacity: 0, transform: "scale(.6)" }, { opacity: 1, transform: "none" }]);
      h = size();
    }
  }
  if (!h) return;
  const max = Math.max(140, Math.round(($("#conv")?.clientHeight || innerHeight) * .55));
  ta.style.height = `${Math.min(h, max)}px`;
  ta.scrollTop = end ? ta.scrollHeight : top;   // „auto“ setzt die Stelle zurück: wer mitten im Text schreibt, bleibt dort
}
addEventListener("resize", () => { const ta = $("#txt"); if (ta?.value) fitTxt(ta); });   // Tastatur auf/zu, Handy gedreht: andere Höhe frei
let UNTIS = (() => { try { return { on: false, items: [], teachers: [], ...JSON.parse(localStorage.getItem("chats-untis") || "{}") }; } catch { return { on: false, items: [], teachers: [] }; } })();
const isUntis = (id) => String(id || "").startsWith("untis:");
const saveUntis = () => { try { localStorage.setItem("chats-untis", JSON.stringify(UNTIS)); } catch { /* egal */ } };
async function loadUntis() {
  try {
    const d = await api("/untis/chats");
    UNTIS = { ...UNTIS, on: d.on, items: d.on ? d.error && UNTIS.items.length ? UNTIS.items : d.items : [], error: d.error || "" };
    if (!d.on) UNTIS.teachers = [];
    saveUntis(); drawList(); if (isUntis(S.id) && $(".chead")) refreshReadBar();
    if (d.on && !UNTIS.teachers.length) { UNTIS.teachers = (await api("/untis/teachers")).items; saveUntis(); }
  } catch { /* letzter Stand bleibt */ }
}
const untisChat = (id) => UNTIS.items.find((x) => x.id === id) || UNTIS.teachers.find((x) => x.id === id) || (isUntis(id) ? { id, title: id.slice(6).replace(/-/g, " "), network: "untis", type: "single", untis: true, unread: 0 } : null);
// Gesicherte Chats (chats/app/keep.py): „kept:<Chat-ID>“, nur lesen. In der Liste stehen sie, sobald Beeper den Chat nicht mehr kennt
// (z. B. Signal nach Nummernwechsel neu verbunden) – bis man die Sicherung selbst löscht.
const isKept = (id) => String(id || "").startsWith("kept:");
let KEPT = (() => { try { return JSON.parse(localStorage.getItem("chats-kept") || "[]"); } catch { return []; } })();
const KEEPJOB = new Map(), KEEPPOLL = new Set();
const saveKept = () => { try { localStorage.setItem("chats-kept", JSON.stringify(KEPT)); } catch { /* egal */ } };
const keptOf = (id) => KEPT.find((k) => k.id === id || k.orig === id);
const keptRows = () => KEPT.filter((k) => k.gone);
const ownChat = (id) => isIda(id) || isUntis(id) || isKept(id);   // nicht aus Beeper: nur Text, keine Reaktionen/Anhänge/Bearbeiten
const extraRows = () => [...(IDA ? [IDA] : []), ...UNTIS.items, ...keptRows()];   // eigene Chats neben denen aus Beeper
const known = (id) => withName(isIda(id) ? IDA : isUntis(id) ? untisChat(id) : isKept(id) ? keptOf(id) || { id, title: "Gesicherter Chat", network: "", type: "single", kept: true, unread: 0, av: id } : S.chats.find((x) => x.id === id) || PINS.find((x) => x.id === id) || DIR.get(id) || orgStub(id));

// ---------------- Verzeichnis: jeder Chat, der einmal geladen war (Name, Netzwerk), im Browser gemerkt ----------------
// Damit findet die Suche Leute sofort beim Tippen (Beepers Antwort kommt danach dazu), und Chats, die nicht mehr in der
// geladenen Liste stehen (Listen, Ausgeblendet, aus einer Meldung geöffnet), haben trotzdem gleich Namen und Bild.
const DIR_KEY = "chats-dir", DIR_MAX = 1500;
// Beeper-Sammelchats (Netzwerk „a|b“) zeigt die App nicht mehr – sie stehen als die Chats dahinter in der Liste. Alte Einträge fliegen raus,
// sonst fände die Suche sie noch und man könnte sie (doppelt zu den Chats dahinter) zusammenführen.
const beeperMerged = (c) => String(c?.network || "").includes("|");
const DIR = (() => { try { return new Map(JSON.parse(localStorage.getItem(DIR_KEY) || "[]").filter((c) => !beeperMerged(c)).map((c) => [c.id, c])); } catch { return new Map(); } })();
let dirT;
function dirAdd(items) {
  let changed = false;
  for (const c of items) {
    if (!c?.id || isGrp(c.id)) continue;
    if (beeperMerged(c)) { if (DIR.delete(c.id)) changed = true; continue; }
    const o = DIR.get(c.id), n = { id: c.id, title: c.title || o?.title || "", network: c.network || o?.network || "", type: c.type || o?.type || "single", at: c.at || o?.at || "" };
    if (!o || o.title !== n.title || o.at !== n.at || o.network !== n.network) { DIR.set(c.id, n); changed = true; }
  }
  if (!changed) return;
  clearTimeout(dirT);
  dirT = setTimeout(() => {
    const all = [...DIR.values()].sort((a, b) => (b.at || "").localeCompare(a.at || "")).slice(0, DIR_MAX);
    if (all.length < DIR.size) { DIR.clear(); all.forEach((c) => DIR.set(c.id, c)); }
    try { localStorage.setItem(DIR_KEY, JSON.stringify(all)); } catch { /* voll: dann nur im Speicher */ }
  }, 1500);
}
// Vergleich ohne Groß/klein, Akzente und Schnörkel (꧁☬…, unsichtbare Zeichen) – „moro“ findet „꧁ঔৣ☬Moro☬ঔৣ꧂“
const norm = (t) => clean(t).normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase();
function localFind(q) {
  const words = norm(q).split(/\s+/).filter(Boolean); if (!words.length) return [];
  const hit = (t) => { const h = norm(t); return words.every((w) => h.includes(w)); };
  const ids = new Set();
  for (const g of MERGES) if (hit(`${g.name || ""} ${g.chats.map((c) => `${c.title} ${nameOf(c.id)}`).join(" ")}`)) g.chats.forEach((c) => ids.add(c.id));
  for (const c of [...DIR.values(), ...S.chats]) if (hit(`${c.title} ${nameOf(c.id)} ${netName(c.network)}`)) ids.add(c.id);
  return [...ids].map((id) => S.chats.find((x) => x.id === id) || DIR.get(id)).filter(Boolean).map(withName).sort((a, b) => (b.at || "").localeCompare(a.at || "")).slice(0, 60);
}
// Suche sortieren: Name beginnt mit der Suche (0) > ein Wort im Namen beginnt so (1) > steht irgendwo im Namen (2) > eigener Name,
// Chats eines Zusammenschlusses oder App (3) > was Beeper nur ungefähr findet (4, unter „Weitere Treffer“); je Stufe das Neueste oben
function qRanker(q) {
  const words = norm(q).split(/\s+/).filter(Boolean), whole = words.join(" "), memo = new Map();
  const rank = (c) => {
    const t = norm(c.title || ""), ws = t.split(/[^\p{L}\p{N}]+/u).filter(Boolean);
    if (!words.length) return 0;
    if (t.startsWith(whole)) return 0;
    if (words.every((w) => ws.some((x) => x.startsWith(w)))) return 1;
    if (words.every((w) => t.includes(w))) return 2;
    const more = norm(`${nameOf(c.id)} ${c.orig_title || ""} ${(c.merged || []).map((m) => `${m.title || ""} ${nameOf(m.id)}`).join(" ")} ${netName(c.network)}`);
    return words.every((w) => `${t} ${more}`.includes(w)) ? 3 : 4;
  };
  return (c) => { if (!memo.has(c.id)) memo.set(c.id, rank(c)); return memo.get(c.id); };
}
const dupKey = (c) => `${norm(c.orig_title || c.title || "").replace(/[\u2066-\u2069\s]/g, "")}|${String(c.network || "").toLowerCase().split("|")[0].split(".")[0]}`;
// Tote Chats: Was das Gerät sich gemerkt hat, Beeper aber nicht mehr kennt (gelöscht, Konto neu verbunden), fliegt aus dem
// Verzeichnis – sonst steht es bei der Suche doppelt da und lässt sich nicht öffnen. Pro Chat höchstens einmal je Sitzung gefragt.
const ALIVE = new Set();
async function dropDead(ids) {
  ids = ids.filter((id) => id && !ALIVE.has(id) && !isGrp(id) && !isIda(id) && !isUntis(id) && !isKept(id) && !PINS.some((p) => p.id === id)).slice(0, 100);
  if (!ids.length) return;
  ids.forEach((id) => ALIVE.add(id));
  let gone = [];
  try { gone = (await api("/chats/alive", { method: "POST", body: JSON.stringify({ ids }) })).gone || []; } catch { ids.forEach((id) => ALIVE.delete(id)); return; }
  if (!gone.length) return;
  const g = new Set(gone);
  gone.forEach((id) => DIR.delete(id));
  try { localStorage.setItem(DIR_KEY, JSON.stringify([...DIR.values()])); } catch { /* egal */ }
  for (const [k, v] of SQ) SQ.set(k, { ...v, items: v.items.filter((c) => !g.has(c.id)) });
  const n = S.chats.length; S.chats = S.chats.filter((c) => !g.has(c.id));
  if (S.chats.length !== n) drawList();
}
// Zuletzt geladene Startseite: beim Öffnen der App sofort da, Frisches kommt gleich danach
const LIST_KEY = "chats-list";
function cacheList() { if (!S.q && S.f === "all") try { localStorage.setItem(LIST_KEY, JSON.stringify(S.chats.slice(0, 80))); } catch { /* egal */ } }
const SQ = new Map();   // Suchergebnisse der Sitzung: Tippen, Löschen, wieder Tippen ist sofort da
function restoreList() {   // Suche zu: gleich wieder die gemerkte Startseite, Frisches kommt dahinter
  S.q = ""; S.busyQ = false; S.next = null;
  let c = []; if (S.f !== "unread" && S.f !== "archive") try { c = JSON.parse(localStorage.getItem(LIST_KEY) || "[]"); } catch { /* egal */ }
  S.chats = c; if (c.length) drawList();
  loadChats(c.length ? { quiet: true, keep: false } : {});
}

// ---------------- Ordnung: Startseite (immer / nur bei Neuem / ausgeblendet), Netzwerke, eigene Listen – im Dienst, für alle Geräte ----------------
let ORG = (() => { try { return { chats: [], nets: {}, labels: [], ...JSON.parse(localStorage.getItem("chats-org") || "{}") }; } catch { return { chats: [], nets: {}, labels: [] }; } })();
let VIS = new Map(ORG.chats.map((x) => [x.id, x]));
function orgSet(o) {
  ORG = { chats: o.chats || [], nets: o.nets || {}, labels: o.labels || [] }; VIS = new Map(ORG.chats.map((x) => [x.id, x]));
  try { localStorage.setItem("chats-org", JSON.stringify(ORG)); } catch { /* egal */ }
  if (S.f.startsWith("l:") && !ORG.labels.some((l) => `l:${l.id}` === S.f)) setFilter("all");
  drawList(); redrawSett(); redrawInfo(); fbtnState();
}
async function loadOrg() { try { orgSet(await api("/org")); } catch { /* letzter Stand bleibt */ } }
function orgStub(id) {
  const x = VIS.get(id) || ORG.labels.flatMap((l) => l.chats).find((c) => c.id === id);
  return x && x.title ? { id, title: x.title, network: x.network, type: "single", at: "", unread: 0 } : undefined;
}
const VIS_TEXT = { "": "Immer", show: "Immer", new: "Nur bei neuen Nachrichten", hidden: "Ausgeblendet" };
const netVis = (c) => c.merged || grpOf(c.id) || String(c.network).includes("|") ? "" : ORG.nets[netKey(c.network)] || "";   // Netzwerk-Regel gilt nicht für Zusammengeführte
const ownVis = (c) => VIS.get(c.id)?.mode || VIS.get(grpOf(c.id)?.id)?.mode || "";
// Code-/Paket-Chats (Server: autotidy.rs setzt c.auto = { kind: code|paket|dienst, until }): nach Ablauf wie ausgeblendet – „Immer zeigen“ geht vor.
// Vor Ablauf ganz normal sichtbar (sonst fehlte der Code-Chip oben). Zusammengeführte Chats nie (der Server markiert sie nicht; grpRow erbt Felder vom ersten).
const autoOf = (c) => (c && !c.merged && !c.community && c.auto?.until ? c.auto : null);
const autoGone = (c) => { const a = autoOf(c); return !!a && Date.now() >= a.until && (a.kind !== "dienst" || !left(c)); };   // „dienst“ (ohne Code) erst, wenn gelesen
const visOf = (c) => { if (!c) return ""; const v = ownVis(c); return v === "show" ? "" : v || netVis(c) || (autoGone(c) ? "hidden" : ""); };
const labelOf = () => S.f.startsWith("l:") ? ORG.labels.find((l) => l.id === S.f.slice(2)) : null;
const inLabel = (l, c) => l.chats.some((x) => x.id === c.id || (c.merged || []).some((m) => m.id === x.id));
// Liste „Snapchat“: nur Snapchat-Chats (auch zusammengeführte mit Snapchat drin); oben, wer neue, noch nicht angesehene Snaps hat
const snapNet = (c) => /snapchat/i.test(String(c?.network || ""));
const isSnapChat = (c) => !!c && (snapNet(c) || (c.merged || []).some(snapNet));
const snapNew = (c) => (c?.merged ? c.merged.filter(snapNet) : snapNet(c) ? [c] : []).some((m) => left(m) || snapsLeft(m));
// Liste „Unbeantwortet“: Einzelchats, in denen zuletzt jemand anderes geschrieben hat (keine Reaktion) und du noch nicht geantwortet hast –
// höchstens 30 Tage zurück, ohne eigene Chats (Ida, Untis, gesicherte) und ohne Ausgeblendete; Gruppen nicht, dort ist nicht alles an dich
const OPEN_DAYS = 30;
function unanswered(c) {
  const l = c?.last;
  if (!l || l.mine || l.kind === "reaction" || c.type === "group" || ownChat(c.id) || autoOf(c) || visOf(c) === "hidden") return false;   // Code-/Paket-Chats: da gibt es nichts zu antworten
  const at = Date.parse(l.at || c.at || "");
  return !at || Date.now() - at < OPEN_DAYS * 864e5;
}
function shown(c) {
  if (S.q || S.f === "archive") return true;
  if (S.f === "open") return unanswered(c);
  if (S.f === "later" || S.f === "wait") return flagOf(c)?.kind === S.f;
  if (S.f === "snap") return isSnapChat(c);
  if (S.f === "wast") return [c, ...(c.merged || [])].some((m) => waSt(m)?.n || WA_CHATS.get(m.id)?.n);
  const l = labelOf(); if (l) return inLabel(l, c);
  const v = visOf(c);
  if (S.f === "hidden") return !!v;
  return !v || (v === "new" && !!left(c));
}
// ---------------- Später antworten / Warte auf Antwort (chats/server/src/flags.rs) – im Dienst, für alle Geräte ----------------
// Auf der Startseite eine Zeile nach rechts wischen = „Später antworten“, nach links = „Warte auf Antwort“ (noch einmal = wieder heraus); auch im Chat-Menü.
// Der Chat bleibt dabei ganz normal auf der Startseite. Ausgerechnet wird hier, am Zeitpunkt des Eintrags (f.at, Sekunden) gegen die letzte Nachricht:
// - Später: kommt danach eine eigene Nachricht (auch direkt in WhatsApp & Co. geschrieben), fliegt der Chat aus der Liste.
// - Warte: kommt danach eine fremde Nachricht, ist die Antwort da. Der Chat steht dann ganz oben (auch in „Alle“) mit „Antwort da“,
//   bis du ihn öffnest – erst dann fliegt er heraus. In Gruppen zählt jede Nachricht von jemand anderem.
//   Wird deine letzte Nachricht nur gelesen, meldet das der Dienst (auch aufs Handy); in der Zeile stehen dann zwei Häkchen vor der Sanduhr.
const FLAG = { later: ["bookmark", "Später antworten"], wait: ["hourglass_top", "Warte auf Antwort"] };
function flagsSet(items) {
  FLAGS = Array.isArray(items) ? items : [];
  try { localStorage.setItem("chats-flags", JSON.stringify(FLAGS)); } catch { /* egal */ }
  drawList(); fbtnState();
}
async function loadFlags() { try { flagsSet((await api("/flags")).items); } catch { /* letzter Stand bleibt */ } }
const flagOf = (c) => (c ? FLAGS.find((x) => x.id === c.id || (c.merged || []).some((m) => m.id === x.id)) : undefined);
const flagAfter = (c, f) => { const l = c?.last; if (!l || l.kind === "reaction") return null; const t = Date.parse(l.at || c.at || ""); return t && t > f.at * 1000 ? l : null; };
const answered = (c) => { const f = flagOf(c); if (f?.kind !== "wait") return false; const l = flagAfter(c, f); return !!l && !l.mine; };
const FLAG_BUSY = new Set(), FLAG_FAIL = new Set();   // FLAG_FAIL: stilles Aufräumen ging schief – in dieser Sitzung nicht immer wieder versuchen
async function setFlag(c, kind, { quiet = false } = {}) {
  const old = flagOf(c), id = old && !kind ? old.id : c.id;
  if (FLAG_BUSY.has(id)) return;
  FLAG_BUSY.add(id);
  const prev = FLAGS, l = c.last;
  const text = kind === "wait" && l?.mine && l.text ? clean(callText(l.text)).slice(0, 300) : "";
  FLAGS = [...FLAGS.filter((x) => x !== old), ...(kind ? [{ id, kind, at: Date.now() / 1000, title: clean(c.title || ""), network: c.network || "", text }] : [])];
  drawList(); fbtnState();
  try {
    flagsSet((await api(`/chats/${encodeURIComponent(id)}/flag`, { method: "PUT", body: JSON.stringify({ kind, title: clean(c.title || "").slice(0, 200), network: String(c.network || "").slice(0, 60), text }) })).items);
    if (!quiet) toast(kind ? `${FLAG[kind][1]} · Tippen zum Rückgängigmachen` : `Aus „${FLAG[old.kind][1]}“ genommen · Tippen zum Rückgängigmachen`, () => setFlag({ ...c, id }, old?.kind || "", { quiet: true }));
  } catch (e) {
    if (quiet) { FLAG_FAIL.add(id); return; }   // stilles Aufräumen: lokal bleibt es weg, kein Fehler bei jedem Neuzeichnen; loadFlags gleicht später ab
    FLAGS = prev; drawList(); fbtnState(); toast(`Ging nicht: ${e.message}`);
  } finally { FLAG_BUSY.delete(id); }
}
function flagSweep(chats) {   // still, ohne Meldung heraus: „Später“, wenn du inzwischen geantwortet hast; „Warte“, wenn die Antwort im offenen Chat ankam
  for (const c of chats) {
    const f = flagOf(c); if (!f || FLAG_BUSY.has(f.id) || FLAG_FAIL.has(f.id)) continue;
    if ((f.kind === "later" && flagAfter(c, f)?.mine) || (c.id === S.id && $(".chead") && answered(c))) queueMicrotask(() => setFlag(c, "", { quiet: true }));
  }
}
function flagOpened(id) {   // Chat geöffnet: eine angekommene Antwort hast du jetzt gesehen
  const c = rowChat(id); if (c && answered(c)) setFlag(c, "", { quiet: true });
}
const flagMark = (c) => { const f = flagOf(c); if (!f) return ""; if (answered(c)) return '<span class="ansd"><span class="ms">mark_chat_unread</span>Antwort da</span>';
  const read = f.kind === "wait" && f.read_msg && c.last?.mine && Date.parse(c.last.at || "") <= f.read_msg * 1000 + 999;   // gelesen, aber noch keine Antwort
  return `${read ? '<span class="ms flg read" title="Gelesen">done_all</span>' : ""}<span class="ms flg ${f.kind}" title="${FLAG[f.kind][1]}">${FLAG[f.kind][0]}</span>`; };
let autoT = 0;
function autoTimer() {   // beim nächsten Ablauf eines Code-/Paket-Chats neu zeichnen (sonst verschwände er erst beim nächsten Laden)
  clearTimeout(autoT);
  const now = Date.now(), next = Math.min(...(S.chats || []).map((c) => autoOf(c)?.until || Infinity).filter((u) => u > now));
  if (Number.isFinite(next)) autoT = setTimeout(drawList, Math.min(next - now + 500, 2 ** 31 - 1));
}
function grpRow(g) {   // Gruppe als eine Zeile: Titel vom ersten Chat, neueste Zeit, Ungelesene zusammengezählt
  const live = g.chats.map((m) => ({ ...m, ...(known(m.id) || {}) })), head = live[0];
  const orig = head.orig_title || head.title || g.chats[0].title;
  const av = OWN_AV[g.id] ? g.id : g.avatar && g.chats.some((x) => x.id === g.avatar) ? g.avatar : g.id;   // eigenes Bild der Gruppe geht vor
  const was = live.map((c) => c.wa).filter(Boolean), wp = was.find((w) => w.online) || was.find((w) => "online" in w);
  const wa = was.length ? { n: was.reduce((a, w) => a + (w.n || 0), 0), seen: was.filter((w) => w.n).every((w) => w.seen), ...(wp ? { online: !!wp.online, last_seen: wp.last_seen ?? null } : {}) } : undefined;
  return { ...head, id: g.id, av, orig_title: orig, title: g.name || orig, wa, at: live.map((c) => c.at || "").sort().at(-1), unread: live.reduce((a, c) => a + (left(c) ? c.unread : 0), 0), snaps: live.reduce((a, c) => a + snapsLeft(c), 0),
    network: [...new Set(live.map((c) => c.network).filter(Boolean))].join(" + "), last: live.map((c) => c.last).filter(Boolean).sort((a, b) => (a.at || "").localeCompare(b.at || "")).at(-1) || null, type: live.length && live.every((c) => c.type === "group") ? "group" : "single", merged: live };
}
// ---------------- WhatsApp-Communities (chats/app/communities.py) ----------------
// Die Gruppen einer Community stehen in der Liste als eine Zeile (an der Stelle der neuesten Gruppe): Name der Community, Bild der
// Ankündigungsgruppe, neueste Nachricht mit Gruppenname davor, ungelesen zusammengezählt. Antippen öffnet eine Seite mit allen Gruppen.
let COMMS = (() => { try { return JSON.parse(localStorage.getItem("chats-comms") || "[]"); } catch { return []; } })();
let COMM_IDX = null;
const isComm = (id) => typeof id === "string" && id.startsWith("comm:");
function commOf(id) {
  if (!COMM_IDX) { COMM_IDX = new Map(); for (const cm of COMMS) for (const x of cm.chats || []) COMM_IDX.set(x.id, cm); }
  return COMM_IDX.get(id) || null;
}
async function loadComms() {
  try {
    COMMS = (await api("/communities")).items || []; COMM_IDX = null;
    try { localStorage.setItem("chats-comms", JSON.stringify(COMMS)); } catch {}
    drawList();
  } catch { /* letzter Stand bleibt */ }
}
const commChat = (x) => { const c = known(x.id); return c && c.title ? c : { id: x.id, title: x.title, network: "whatsapp", type: "group", unread: 0 }; };
function commRow(cm, members) {
  const list = [...members].sort((a, b) => (b.at || "").localeCompare(a.at || "")), top = list[0];
  const l = top?.last, grp = clean(top?.title || "");
  return { id: cm.id, title: cm.title, community: true, type: "community", network: top?.network || "whatsapp", av: cm.announce || top?.id,
    at: top?.at || "", unread: list.reduce((n, c) => n + left(c), 0),
    last: l ? { ...l, sender: l.mine ? "" : `${grp}${l.sender ? ` · ${clean(l.sender).split(" ")[0]}` : ""}` } : null };
}
function commCollapse(list) {   // Gruppen einer Community → eine Zeile; Rest unverändert
  if (!COMMS.length) return list;
  const groups = new Map(), out = [];
  for (const c of list) {
    const cm = !c.merged && commOf(c.id);
    if (!cm) { out.push(c); continue; }
    if (!groups.has(cm.id)) { groups.set(cm.id, { cm, members: [] }); out.push(cm.id); }
    groups.get(cm.id).members.push(c);
  }
  return out.map((x) => (typeof x === "string" ? commRow(groups.get(x).cm, groups.get(x).members) : x));
}
function commSheet(id) {   // Seite einer Community: alle Gruppen, neueste zuerst; Antippen öffnet den Chat
  const cm = COMMS.find((x) => x.id === id); if (!cm) return;
  closeMenu();
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  const chats = cm.chats.map(commChat).sort((a, b) => (b.at || "").localeCompare(a.at || ""));
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd gset comm"><div class="fwd-top"><span class="comm-av">${pickAv({ title: cm.title, av: cm.announce || chats[0]?.id, id: cm.id, network: "whatsapp" })}</span><b>${esc(cm.title)}<small>Community · ${chats.length} Gruppen</small></b><button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    <div class="fwd-list">${chats.map((c) => `<button class="fwd-row comm-row ${left(c) ? "unread" : ""}" data-id="${esc(c.id)}">${pickAv(c)}<span class="fwd-t"><span class="comm-t"><b>${esc(clean(c.title))}</b>${c.at ? `<span class="rtime">${when(c.at)}</span>` : ""}</span><small>${c.last ? lastLine(c) : c.id === cm.announce ? "Ankündigungen" : ""}</small></span>${left(c) ? `<span class="cnt">${left(c)}</span>` : ""}</button>`).join("")}</div></div>`;
  d.addEventListener("click", (e) => {
    const r = e.target.closest("[data-id]");
    if (r) { closeMenu(); return go(r.dataset.id); }
    if (e.target.closest("[data-x=close]") || e.target.classList.contains("ctx-back")) closeMenu();
  });
  document.body.append(d);
}
function collapse(list) {   // Mitglieder einer Gruppe verschwinden hinter der Gruppenzeile (an der Stelle des neuesten Mitglieds)
  const done = new Set(), out = [];
  for (const c of list) {
    const g = grpOf(c.id);
    if (!g) { out.push(withName(c)); continue; }
    if (done.has(g.id)) continue;
    done.add(g.id); out.push(grpRow(g));
  }
  return out;
}
async function doMerge(a, list) {
  const one = (c) => (c.merged ? c.merged : [c]).map((x) => ({ id: x.id, title: clean(x.orig_title || x.title || ""), network: x.network || "" }));
  const all = [...one(a), ...list.flatMap(one)].filter((x, i, l) => l.findIndex((y) => y.id === x.id) === i);
  if (all.length > 10) return toast("Höchstens 10 Chats zusammenführen");
  try {
    await api("/merges", { method: "POST", body: JSON.stringify({ chats: all }) });
    await loadMerges(); toast(list.length === 1 ? `${clean(a.title)} und ${clean(list[0].title)} zusammengeführt` : `${list.length + 1} Chats zusammengeführt`);
    const g = grpOf(a.id); if (S.id && g && g.chats.some((c) => c.id === S.id)) go(g.id, false);
  } catch (e) { toast(`Zusammenführen ging nicht: ${e.message}`); }
}
async function unMerge(g, chat = "") {
  if (!g) return;
  const m = g.chats.find((x) => x.id === chat), name = clean(g.name || g.chats[0]?.title || "Chat"), last = chat && g.chats.length <= 2;
  const rest = g.chats.filter((x) => x.id !== chat);
  const ok = await sure(chat ? `${netName(m?.network)} herausnehmen?` : "Zusammenführung aufheben?",
    chat ? (last ? `Dann bleibt nur ${netName(rest[0]?.network)} übrig – die Zusammenführung wird aufgehoben, beide Chats stehen wieder einzeln in der Liste.`
      : `„${clean(m?.title || "Chat")}“ (${netName(m?.network)}) steht danach wieder einzeln in der Liste. ${rest.map((x) => netName(x.network)).join(", ")} bleiben zusammengeführt.`)
      : `„${name}“ wird wieder zu ${g.chats.length} einzelnen Chats (${g.chats.map((x) => netName(x.network)).join(", ")}). Eigener Name und Einstellungen der Gruppe gehen verloren.`,
    chat ? "Herausnehmen" : "Aufheben", true);
  if (!ok) return;
  try {
    const r = await api(`/merges/${encodeURIComponent(g.id)}${chat ? `?chat=${encodeURIComponent(chat)}` : ""}`, { method: "DELETE" });
    await loadMerges(); toast(chat && r.id ? `${netName(m?.network)} herausgenommen` : "Zusammenführung aufgehoben");
    if (S.id !== g.id) return;
    MC.delete(g.id); S.to = null;
    const next = () => { if (r.id) { MC.delete(r.id); S.id = null; go(r.id, false); } else { S.id = null; route(); } };   // r.id ≠ g.id: der erste Chat war's, die Gruppe heißt jetzt nach dem nächsten
    if ($("#info") && history.state?.info) { addEventListener("popstate", () => setTimeout(next), { once: true }); closeInfo(); }   // erst zurück, sonst überholt das Zurück den neuen Chat
    else { if ($("#info")) closeInfo(); next(); }
  } catch (e) { toast(`Ging nicht: ${e.message}`); }
}
// Einen Chat aus der Zusammenführung herausnehmen – die anderen bleiben zusammen
function unMergeOne(c) {
  const g = grpOf(c.id); if (!g) return;
  sheetPick(g.chats.map((x) => [x.id, "link_off", `${netName(x.network)} herausnehmen`, clean(x.title || "")]), null, (id) => unMerge(g, id));
}
// Eigenen Namen vergeben (für jeden Chat – einzeln, Gruppe, gesichert oder zusammengeführt; leer = Originalname)
function renameSheet(c) {
  if (!c || isIda(c.id)) return;
  closeMenu();
  const g = grpOf(c.id);
  const id = g ? g.id : c.id;
  const orig = clean(c.orig_title || (g ? g.chats[0]?.title : "") || c.title || "Chat");
  const curName = g ? (g.name || "") : (nameOf(id) || (isKept(id) ? nameOf(id.slice(5)) : ""));
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd gset"><div class="fwd-top"><b>Namen ändern</b><button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    <div class="fwd-list">
      <div class="gset-h">Eigener Name</div>
      <label class="search"><span class="ms">edit</span><input id="cname" maxlength="100" placeholder="${esc(orig)}" value="${esc(curName)}" autocomplete="off"></label>
      <p class="ihint">Originalname: ${esc(orig)} · Leer lassen für Originalname.</p>
    </div>
    <button class="btn fwd-go">Speichern</button></div>`;
  const inp = d.querySelector("#cname");
  const save = async () => {
    const name = inp.value.trim();
    closeMenu();
    try {
      const r = await api(`/chats/${encodeURIComponent(id)}/name`, { method: "PUT", body: JSON.stringify({ name }) });
      STATS.delete(id); STATS.delete(c.id); STATS_OVERVIEW = null;
      if (r.merged) {
        await loadMerges();
      } else {
        if (r.names) NAMES = r.names;
        else if (name) NAMES[id] = name;
        else delete NAMES[id];
        try { localStorage.setItem("chats-names", JSON.stringify(NAMES)); } catch {}
        refreshTitles();
      }
      redrawInfo();   // Name & Profilbild in der Chat-Info sofort aktualisieren
      toast(name ? "Name gespeichert" : "Originalname wiederhergestellt");
    } catch (err) { toast(`Speichern ging nicht: ${err.message}`); }
  };
  d.addEventListener("click", (e) => {
    if (e.target.closest("[data-x=close]") || e.target.classList.contains("ctx-back")) return closeMenu();
    if (e.target.closest(".fwd-go")) return save();
  });
  inp.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); save(); } });
  document.body.append(d);
  requestAnimationFrame(() => { inp.focus(); inp.select(); });
}
// Kurztexte für die Chat-Einstellungen eines zusammengeführten Chats: woher das Profilbild kommt, worüber gesendet wird
function grpAvText(c) { const g = grpOf(c.id), id = g && (g.avatar || g.id), x = c.merged?.find((y) => y.id === id) || c.merged?.[0]; return x ? `${clean(x.orig_title || x.title)} (${netName(x.network)})` : ""; }
function grpROText(c) { const ro = (c.merged || []).filter((x) => noReply(x.id)); return ro.length ? `${ro.map((x) => netName(x.network)).join(", ")} – darüber wird nicht geantwortet` : "Aus – über alle Chats antworten"; }
function grpSendText(c) { const g = grpOf(c.id), x = g?.send && c.merged?.find((y) => y.id === g.send); return x ? `${netName(x.network)} · ${clean(x.orig_title || x.title)}` : "Automatisch – Chat der letzten Nachricht"; }
// Ein Punkt der Gruppen-Einstellungen direkt aus der Chat-Info wählen (Profilbild von / Standardmäßig senden über), sofort gespeichert
function grpPick(c, key) {
  const g = grpOf(c.id); if (!g) return;
  closeMenu();
  const mem = grpRow(g).merged, now = key === "avatar" ? g.avatar || g.id : g.send || "";
  const label = (x) => `${esc(clean(x.orig_title || x.title))}<small>${esc(netName(x.network))}</small>`;
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd gset"><div class="fwd-top"><b>${key === "avatar" ? "Profilbild von" : "Standardmäßig senden über"}</b><button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    <div class="fwd-list">
      ${key === "send" ? `<button class="fwd-row ${now ? "" : "on"}" data-v=""><span class="av"><span class="ms">auto_mode</span></span><span class="fwd-t">Automatisch<small>Chat der letzten Nachricht</small></span>${tick(!now)}</button>` : ""}
      ${mem.filter((x) => key === "avatar" || !noReply(x.id)).map((x) => `<button class="fwd-row ${x.id === now ? "on" : ""}" data-v="${esc(x.id)}">${netAv(x)}<span class="fwd-t">${label(x)}</span>${tick(x.id === now)}</button>`).join("")}
    </div></div>`;
  d.addEventListener("click", async (e) => {
    if (e.target.closest("[data-x=close]") || e.target.classList.contains("ctx-back")) return closeMenu();
    const b = e.target.closest("[data-v]"); if (!b) return;
    const v = b.dataset.v; closeMenu(); if (v === now) return;
    const body = { name: g.name || "", avatar: g.avatar && g.avatar !== g.id ? g.avatar : "", send: g.send || "" };
    if (key === "avatar") body.avatar = v === g.id ? "" : v; else body.send = v;
    try {
      await api(`/merges/${encodeURIComponent(g.id)}`, { method: "PATCH", body: JSON.stringify(body) });
      S.to = null; await loadMerges();
      if (S.id === g.id && $(".chead")) { $(".chead").outerHTML = head(); refreshReadBar(); toChip(); }
      redrawInfo(); toast("Gespeichert");
    } catch (err) { toast(`Speichern ging nicht: ${err.message}`); }
  });
  document.body.append(d);
}
// „Nur mitlesen“: pro Chat der Zusammenführung ein Schalter, sofort gespeichert. Mindestens ein Chat bleibt zum Antworten.
function grpROPick(c) {
  const g = grpOf(c.id); if (!g) return;
  closeMenu();
  const mem = grpRow(g).merged, ro = new Set(g.noreply || []);
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  const draw = () => { d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd gset"><div class="fwd-top"><b>Nur mitlesen</b><button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    <p class="ihint">Nachrichten aus diesen Chats stehen weiter im Verlauf. Antworten geht nur über die anderen – von Hand, automatisch und bei Ida.</p>
    <div class="fwd-list">${mem.map((x) => `<button class="fwd-row ${ro.has(x.id) ? "on" : ""}" data-v="${esc(x.id)}">${netAv(x)}<span class="fwd-t">${esc(clean(x.orig_title || x.title))}<small>${esc(netName(x.network))} · ${ro.has(x.id) ? "nur mitlesen" : "antworten möglich"}</small></span><span class="sw${ro.has(x.id) ? " on" : ""}" aria-hidden="true"></span></button>`).join("")}
    </div></div>`; };
  draw();
  d.addEventListener("click", async (e) => {
    if (e.target.closest("[data-x=close]") || e.target.classList.contains("ctx-back")) return closeMenu();
    const b = e.target.closest("[data-v]"); if (!b) return;
    const v = b.dataset.v, next = new Set(ro); if (next.has(v)) next.delete(v); else next.add(v);
    if (mem.every((x) => next.has(x.id))) return toast("Über mindestens einen Chat musst du antworten können");
    try {
      await api(`/merges/${encodeURIComponent(g.id)}`, { method: "PATCH", body: JSON.stringify({ noreply: [...next] }) });
      ro.clear(); next.forEach((x) => ro.add(x)); buzz(10); draw();
      S.to = null; await loadMerges();
      if (S.id === g.id) { if (S.reply?.chat && noReply(S.reply.chat)) setReply(null); toChip(); }
      redrawInfo();
    } catch (err) { toast(`Speichern ging nicht: ${err.message}`); }
  });
  document.body.append(d);
}
// Einstellungen einer Gruppe: eigener Name, von welchem Chat das Profilbild kommt, über welchen standardmäßig gesendet wird
function groupSettings(c) {
  const g = grpOf(c.id); if (!g) return;
  closeMenu();
  const d = document.createElement("div"), mem = grpRow(g).merged, av = g.avatar || g.id;
  const label = (x) => `${esc(clean(x.orig_title || x.title))}<small>${esc(netName(x.network))}</small>`;
  d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd gset"><div class="fwd-top"><b>Zusammengeführter Chat</b><button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    <div class="fwd-list">
      <div class="gset-h">Name</div><label class="search"><span class="ms">edit</span><input id="gname" maxlength="100" placeholder="${esc(clean(mem[0].orig_title || mem[0].title))}" value="${esc(g.name || "")}" autocomplete="off"></label>
      <div class="gset-h">Profilbild</div>${mem.map((x) => `<button class="fwd-row ${x.id === av ? "on" : ""}" data-av="${esc(x.id)}">${netAv(x)}<span class="fwd-t">${label(x)}</span>${tick(x.id === av)}</button>`).join("")}
      <div class="gset-h">Standardmäßig senden über</div>
      <button class="fwd-row ${g.send ? "" : "on"}" data-send=""><span class="av"><span class="ms">auto_mode</span></span><span class="fwd-t">Automatisch<small>Chat der letzten Nachricht</small></span>${tick(!g.send)}</button>
      ${mem.filter((x) => !noReply(x.id)).map((x) => `<button class="fwd-row ${x.id === g.send ? "on" : ""}" data-send="${esc(x.id)}" >${netAv(x)}<span class="fwd-t">${label(x)}</span>${tick(x.id === g.send)}</button>`).join("")}
    </div><button class="btn fwd-go">Speichern</button></div>`;
  let pAv = av, pSend = g.send || "";
  const mark = (attr, v) => d.querySelectorAll(`[${attr}]`).forEach((b) => { const on = b.getAttribute(attr) === v; b.classList.toggle("on", on); b.lastElementChild.classList.toggle("on", on); });
  d.addEventListener("click", async (e) => {
    if (e.target.closest("[data-x=close]") || e.target.classList.contains("ctx-back")) return closeMenu();
    const a = e.target.closest("[data-av]"), sn = e.target.closest("[data-send]");
    if (a) { pAv = a.dataset.av; return mark("data-av", pAv); }
    if (sn) { pSend = sn.dataset.send; return mark("data-send", pSend); }
    if (!e.target.closest(".fwd-go")) return;
    const name = d.querySelector("#gname").value.trim();
    closeMenu();
    try {
      await api(`/merges/${encodeURIComponent(g.id)}`, { method: "PATCH", body: JSON.stringify({ name, avatar: pAv === g.id ? "" : pAv, send: pSend }) });
      S.to = null; await loadMerges();
      if (S.id === g.id && $(".chead")) { $(".chead").outerHTML = head(); refreshReadBar(); toChip(); drawMsgs(); }
      toast("Gespeichert");
    } catch (err) { toast(`Speichern ging nicht: ${err.message}`); }
  });
  document.body.append(d);
}
// ---------------- Info-Seite: Tipp auf den Chat-Kopf (wie "Kontaktinfo" bei WhatsApp) ----------------
const ABOUT = new Map();   // pro Chat kurz gemerkt, damit die Seite beim zweiten Öffnen sofort da ist
function igsCode() {   // Bestätigungscode von Instagram (Mail/SMS) – eigenes Blatt statt prompt() (geht in der Android-App nicht)
  return new Promise((res) => {
    closeMenu();
    const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
    d.innerHTML = `<div class="ctx-back"></div><form class="sheet namesheet"><b>Bestätigungscode von Instagram</b><p class="ihint">Kam per Mail oder SMS.</p><label class="search"><span class="ms">pin</span><input name="code" inputmode="numeric" autocomplete="one-time-code" maxlength="8" placeholder="Code"></label><button class="btn" type="submit">Senden</button></form>`;
    const f = d.querySelector("form");
    f.onsubmit = async (e) => {
      e.preventDefault();
      const code = f.code.value.replace(/\D/g, ""); if (!code) return f.code.focus();
      closeMenu(); res();
      try { await api("/igstories/challenge", { method: "POST", body: JSON.stringify({ code }) }); toast("Code gesendet"); }
      catch (er) { toast(`Ging nicht: ${er.message}`); }
    };
    d.querySelector(".ctx-back").onclick = () => { closeMenu(); res(); };
    document.body.append(d); setTimeout(() => f.code.focus(), 60);
  });
}
const STATS = new Map();   // Chat-Statistiken vom Server (Antwortzeiten, Anteil, Gesprächsanfänge)
let STATS_OVERVIEW = null;   // Gesamt-Statistiken über alle Chats (für Einstellungen)
let statsTimer = 0;
const statsSupported = (c) => !!c && !isIda(c.id) && !isUntis(c.id);
let statsOvTimer = 0;
async function loadStatsOverview(force = false) {
  clearTimeout(statsOvTimer);
  if (force) { STATS_OVERVIEW = null; redrawSett(); }
  try {
    STATS_OVERVIEW = await api(force ? "/stats/overview?sync=1" : "/stats/overview");
    redrawSett();
    if (STATS_OVERVIEW.syncing && $("#sett")) statsOvTimer = setTimeout(() => { if ($("#sett")) loadStatsOverview(); }, 10000);
  } catch (e) {
    if (!STATS_OVERVIEW) { STATS_OVERVIEW = { error: e.message }; redrawSett(); }
    else if (force) toast(`Statistiken gingen nicht: ${e.message}`);
  }
}
async function loadStats(c, force = false) {
  if (!statsSupported(c)) return;
  const hit = STATS.get(c.id);
  if (!force && hit && hit.at === (c.at || "") && hit.d?.sync?.complete) return;
  if (force && hit?.d) { hit.d = { ...hit.d, sync: { ...(hit.d.sync || {}), syncing: true, error: "" } }; redrawInfo(); }
  try {
    const atQ = c.at ? `&at=${encodeURIComponent(c.at)}` : "";
    const d = await api(force ? `/chats/${encodeURIComponent(c.id)}/stats/sync` : `/chats/${encodeURIComponent(c.id)}/stats?sync=1${atQ}`, force ? { method: "POST" } : {});
    STATS.set(c.id, { t: Date.now(), at: c.at || "", d });
    redrawInfo();
    if (!d?.sync?.syncing && d?.total && !isKept(c.id) && !keptOf(c.id) && PREFS.auto_keep) loadKept();
    scheduleStatsPoll(c.id, d);
  } catch (e) {
    if (!hit) { STATS.set(c.id, { t: Date.now(), at: c.at || "", d: { error: e.message } }); redrawInfo(); }
    else if (force) toast(`Statistiken gingen nicht: ${e.message}`);
  }
}
function scheduleStatsPoll(id, d) {
  clearTimeout(statsTimer);
  if (!d?.sync?.syncing || !$("#info") || S.id !== id) return;
  statsTimer = setTimeout(async () => {
    if (!$("#info") || S.id !== id) return;
    try {
      const next = await api(`/chats/${encodeURIComponent(id)}/stats?sync=0`);
      const prev = STATS.get(id);
      STATS.set(id, { t: Date.now(), at: prev?.at ?? (cur()?.at || ""), d: next });
      redrawInfo();
      if (!next?.sync?.syncing && PREFS.auto_keep) loadKept();
      scheduleStatsPoll(id, next);
    } catch { /* beim nächsten Öffnen erneut */ }
  }, 4000);   // während des Abgleichs rechnet jede Abfrage den Verlauf neu – nicht zu oft
}
// Die Info-Seite hat eine eigene Adresse (…/chat/<id>/info): die Zurück-Taste am Handy schließt sie.
// Gruppeninfo → Mitglied antippen: den Einzelchat mit ihm öffnen (gleiche App wie die Gruppe). Steckt er in einem zusammengeführten
// Chat, öffnet der – mit dem Filter auf genau diesen Chat, damit Schreiben über dieselbe App geht (z. B. WhatsApp-Gruppe → WhatsApp).
async function openDm(from, user, name) {
  let id;
  try { id = (await api(`/chats/${encodeURIComponent(from)}/dm?user=${encodeURIComponent(user)}`)).id; }
  catch (e) { return toast(/404|kein/i.test(e.message) ? `Noch kein Einzelchat mit ${name}` : `Ging nicht: ${e.message}`); }
  if (!id) return;
  const g = grpOf(id), to = g?.id || id;
  NEXT_ONLY = g && g.id !== id ? { chat: to, only: id } : null;
  buzz(10); dropInfo(); go(to);
}
function dropInfo() {
  clearTimeout(statsTimer);
  const el = $("#info"); if (!el) return;
  el.classList.add("out"); setTimeout(() => el.remove(), 200);
}
// Unterseiten, die direkt an der Info hängen (nicht unter „Einstellungen“)
const INFO_TOP = ["einstellungen", "online", "statistik"];
const readInfo = () => /^chat\/[^/]+\/info(?:\/(?!menue$)[a-z]+)?$/.test(location.pathname.slice(BASE.length));
// Unterseiten der Info (…/info/<seite>): eigener Verlaufseintrag, die Zurück-Taste führt zur Info zurück
const infoPage = () => { const m = /^chat\/[^/]+\/info\/([a-z]+)/.exec(location.pathname.slice(BASE.length)); return m && m[1] !== "menue" ? m[1] : ""; };
// ip = Tiefe unter der Info (Info → Einstellungen → Benachrichtigungen = 2), damit „ganz zu“ alle Ebenen auf einmal zurücknimmt
function infoOpen(p) { const { mdepth, ...st } = history.state || {}; pushView({ ...st, ip: (+st.ip || 0) + 1 }, "", `${urlFor(S.id)}/info/${p}`); redrawInfo(); }
function infoBack() {
  if (history.state?.ip) return history.back();
  history.replaceState(history.state, "", `${urlFor(S.id)}/info${INFO_TOP.includes(infoPage()) ? "" : "/einstellungen"}`); redrawInfo();   // Online-Zeiten hängen direkt an der Info
}
// Drei Punkte oben rechts in der Kontaktinfo: Anpinnen und Einstellungen. Das Menü hat wie alle Menüs die Adresse …/info/menue,
// „Einstellungen“ ersetzt diesen Eintrag durch …/info/einstellungen – Zurück führt von dort zur Info, nicht ins Menü.
// Google-Kontakt je Chat (für ⋮ → „Kontakt bearbeiten“) – beim Öffnen der Kontaktinfo vorgeladen, damit der Klick das Fenster direkt öffnen darf
let CLINKS = null, clinksT = 0, clinksOn = true;
async function loadClinks() {
  if (CLINKS && Date.now() - clinksT < 600e3) return;
  try { const d = await api("/contacts/links"); CLINKS = d.items || []; clinksOn = d.on !== false; clinksT = Date.now(); } catch { /* ohne Google: nur Suche */ }
}
const contactOk = (c) => !!c && c.type !== "group" && !isIda(c.id) && !isUntis(c.id);
function contactOf(c) {   // wie bdayOf: ein Treffer in einem Chat der Gruppe gilt für die Gruppe
  if (!c || !CLINKS) return null;
  const ids = new Set([c.id, ...(c.merged || []).map((x) => x.id), ...(grpOf(c.id)?.chats || []).map((x) => x.id)]);
  return CLINKS.find((k) => k.chats.some((id) => ids.has(id))) || null;
}
function contactUrl(c) {
  const k = contactOf(c);
  if (k) return "https://contacts.google.com/person/" + encodeURIComponent(k.resource.replace(/^people\//, ""));
  return "https://contacts.google.com/search/" + encodeURIComponent(c.orig_title || c.title || "");
}
function infoMore(c, btn) {
  closeMenu();
  const ct = contactOk(c) && clinksOn, ck = ct && contactOf(c);
  const r = btn.getBoundingClientRect(), pinned = PINS.some((p) => p.id === c.id), d = document.createElement("div");
  d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back clear"></div><div class="idrop" role="menu" style="top:${Math.round(r.bottom + 4)}px;right:${Math.max(8, Math.round(innerWidth - r.right))}px">
    <button data-v="pin" role="menuitem"><span class="ms">push_pin</span>${pinned ? "Lösen" : "Anpinnen"}</button>
    ${statsSupported(c) && STATS.get(c.id)?.d?.supported !== false ? '<button data-v="stats" role="menuitem"><span class="ms">bar_chart</span>Statistiken</button>' : ""}
    ${waOnlId(c) ? '<button data-v="onl" role="menuitem"><span class="ms">schedule</span>Online-Zeiten</button>' : ""}
    ${ct ? `<button data-v="contact" role="menuitem"><span class="ms">${ck ? "contact_page" : "person_search"}</span>${ck ? "Kontakt bearbeiten" : "In Google Kontakte suchen"}</button>` : ""}
    <button data-v="sett" role="menuitem"><span class="ms">settings</span>Einstellungen</button></div>`;
  d.addEventListener("click", (e) => {
    const v = e.target.closest("[data-v]")?.dataset.v;
    if (v === "sett") { infoOpen("einstellungen"); return closeMenu(); }
    if (v === "contact") { window.open(contactUrl(c), "_blank", "noopener"); return closeMenu(); }
    if (v === "stats") { infoOpen("statistik"); return closeMenu(); }
    if (v === "onl") { infoOpen("online"); waOnlLoad(c); return closeMenu(); }   // eigene Seite (stand früher direkt in der Kontaktinfo)   // erst die neue Adresse (ersetzt …/menue), dann zu: sonst nimmt das Schließen sie zurück
    closeMenu();
    if (v === "pin") { togglePin(c); setTimeout(redrawInfo, 50); }
  });
  document.body.append(d);
}
function closeInfo() {   // auch von einer Unterseite aus ganz zu
  if (readInfo()) { const st = history.state; if (st?.info) history.go(-1 - (+st.ip || 0)); else history.replaceState(history.state, "", urlFor(S.id)); }
  dropInfo();
}
async function openInfo() {
  const c = cur(); if (!c || $("#info")) return;
  const el = document.createElement("div");
  el.className = "info"; el.id = "info";
  $("#conv").append(el);
  if (contactOk(c)) loadClinks();
  const path = `${urlFor(c.id)}/info`, sub = infoPage();
  if (location.pathname === path || sub) history.replaceState(history.state, "", urlFor(c.id));   // per Link geöffnet: davor liegt der Chat
  pushView({ ...(history.state || {}), info: true }, "", path);
  // Link auf eine Unterseite: davor liegen Info und Einstellungen, Zurück führt Ebene für Ebene zurück
  if (sub && !INFO_TOP.includes(sub)) pushView({ ...(history.state || {}), ip: 1 }, "", `${path}/einstellungen`);
  if (sub && sub !== "einstellungen") pushView({ ...(history.state || {}), ip: INFO_TOP.includes(sub) ? 1 : 2 }, "", `${path}/${sub}`);
  const draw = (d) => { if (el.isConnected) { morphHtml(el, infoHtml(c, d)); pageTop(el, infoPage()); bgInfoApply(); } };   // nur ändern, was anders ist: kein Flackern, Bilder laden nicht neu, Stelle bleibt
  const hit = ABOUT.get(c.id);
  draw(hit?.d || null);
  loadBmFull(c);
  loadStats(c);
  if (waChat(c)) waLoad(c.id).then(() => { if (el.isConnected) redrawInfo(); }).catch(() => {});   // WhatsApp-Status für den Bereich „Status“
  if (waOnlId(c)) waOnlLoad(c);   // Online-Zeiten (Grafik)
  if (hit && Date.now() - hit.t < 60000) return;
  try { const d = await api(`/chats/${encodeURIComponent(c.id)}/about`); ABOUT.set(c.id, { t: Date.now(), d }); draw(d); }
  catch (e) { if (!hit) draw({ error: e.message }); }
}
// Kurzfassung auf der Kontaktinfo: Anteil und die wichtigsten Zahlen, Tipp öffnet alles (…/info/statistik, auch über ⋮)
function statsMini(c, st) {
  if (!statsSupported(c) || st?.supported === false) return "";
  const head = (r) => `<div class="ich"><small>Statistiken</small><span class="ist-head-r">${r}<span class="ms ichev" aria-hidden="true">chevron_right</span></span></div>`;
  const wrap = (inner) => `<button type="button" class="icard istat ist-mini" data-i="stats-open" aria-label="Statistiken öffnen">${inner}</button>`;
  if (!st) return wrap(head('<small class="ist-sync"><span class="ms spin">progress_activity</span>Lädt …</small>'));
  if (st.error) return wrap(`${head("")}<p class="ihint">${esc(st.error)}</p>`);
  const total = st.total || 0, syncing = !!st.sync?.syncing;
  const r = syncing ? `<small class="ist-sync"><span class="ms spin">progress_activity</span>${fmtNum(total)} …</small>` : `<small>${fmtNum(total)} Nachrichten</small>`;
  if (!total) return wrap(`${head(r)}<p class="ihint">${syncing ? "Verlauf wird geladen …" : "Noch keine Nachrichten gespeichert."}</p>`);
  const partner = c.type === "group" ? "Andere" : (clean(c.title || "").split(/\s+/)[0] || "Kontakt");
  const sg = st.starters || {}, grp = c.type === "group", me1 = (sg.mine || 0) >= (sg.other || 0);
  const cell = (val, label) => `<span class="ist-cell"><b>${val}</b><small>${esc(label)}</small></span>`;
  return wrap(`${head(r)}
    <div class="ist-sec">
      <div class="ist-split-h"><span><b>Du</b> ${fmtPct(st.mine_pct)}</span><span><b>${esc(partner)}</b> ${fmtPct(st.other_pct)}</span></div>
      <div class="ist-bar sm"><span class="ist-me" style="width:${st.mine_pct}%"></span><span class="ist-ot" style="width:${st.other_pct}%"></span></div>
    </div>
    <div class="ist-cells">
      ${cell(st.reply_mine ? `Ø ${fmtDur(st.reply_mine.avg_s)}` : "—", "Deine Antwortzeit")}
      ${cell(st.reply_other ? `Ø ${fmtDur(st.reply_other.avg_s)}` : "—", grp ? "Antwortzeit der anderen" : `Antwortzeit ${partner}`)}
      ${sg.mine || sg.other ? cell(fmtPct((me1 ? sg.mine_pct : sg.other_pct) || 0), me1 ? "Du schreibst zuerst" : grp ? "Andere schreiben zuerst" : `${partner} schreibt zuerst`) : ""}
    </div>`);
}
function statsCard(c, st) {
  if (!statsSupported(c)) return "";
  if (st?.supported === false) return "";
  if (!st) return `<div class="icard istat"><div class="ich"><small>Statistiken</small><small class="ist-sync"><span class="ms spin">progress_activity</span>Lädt …</small></div></div>`;
  if (st.error) return `<div class="icard istat"><div class="ich"><small>Statistiken</small><span class="ist-head-r"><button class="icon-btn ist-ref" data-i="stats-sync" title="Erneut laden" aria-label="Aktualisieren"><span class="ms">refresh</span></button></span></div><p class="ihint">${esc(st.error)}</p></div>`;
  const partner = c.type === "group" ? "Andere" : (clean(c.title || "").split(/\s+/)[0] || "Kontakt");
  const total = st.total || 0, syncing = !!st.sync?.syncing, complete = !!st.sync?.complete;
  const headR = syncing
    ? `<span class="ist-head-r"><small class="ist-sync"><span class="ms spin">progress_activity</span>${fmtNum(total)} erfasst …</small></span>`
    : `<span class="ist-head-r"><small>${fmtNum(total)} Nachrichten${complete ? "" : " · Teilstand"}</small><button class="icon-btn ist-ref" data-i="stats-sync" title="${complete ? "Aktualisieren" : "Ganzen Verlauf laden"}" aria-label="Statistiken aktualisieren"><span class="ms">refresh</span></button></span>`;
  if (!total) return `<div class="icard istat"><div class="ich"><small>Statistiken</small>${headR}</div><p class="ihint">${syncing ? "Verlauf wird vom Server geladen …" : "Noch keine echten Nachrichten gespeichert."}</p></div>`;
  const rMe = st.reply_mine, rOt = st.reply_other, sg = st.starters || {};
  const replySub = (r) => r ? `Median ${fmtDur(r.median_s)} · ${fmtNum(r.n)}×${r.slow ? " (> 6 Std.)" : ""}` : "Noch keine Daten";
  const appRep = (label, r) => `<span class="ist-ar"${r ? ` title="Median ${esc(fmtDur(r.median_s))}${r.slow ? " (> 6 Std.)" : ""}"` : ""}><small>${esc(label)}</small> <b>${r ? `Ø ${fmtDur(r.avg_s)}` : "—"}</b>${r ? ` <small>(${fmtNum(r.n)}×)</small>` : ""}</span>`;
  const apps = c.merged && (st.by_chat || []).length > 1 ? `<div class="ist-apps">${st.by_chat.map((b) => {
    const m = c.merged.find((x) => x.id === b.chat);
    const nk = netKey(m?.network), nn = netName(m?.network) || "Chat";
    const hasRep = b.reply_mine || b.reply_other;
    return `<div class="ist-app" data-net="${esc(nk)}"><div class="ist-app-top"><span class="ist-dot"></span><b>${esc(nn)}</b><span class="ist-app-m">${fmtNum(b.total)} (${fmtPct(b.share_pct)})</span><small>Du ${fmtPct(b.mine_pct)}</small></div>${hasRep ? `<div class="ist-app-rep">${appRep("Du", b.reply_mine)}${appRep(partner, b.reply_other)}</div>` : ""}</div>`;
  }).join("")}</div>` : "";
  const foot = !complete && !syncing
    ? "Teilstand – Tipp auf ↻ lädt den ganzen Verlauf auf den Server"
    : st.first_at ? `Einmalig gespeichert · Erweitert bei neuen Nachrichten · Seit ${fmtShort.format(new Date(st.first_at))}${new Date(st.first_at).getFullYear()}` : "Einmalig gespeichert · Erweitert bei neuen Nachrichten";
  return `<div class="icard istat"><div class="ich"><small>Statistiken</small>${headR}</div>
    <div class="ist-sec">
      <div class="ist-split-h"><span><b>Du</b> ${fmtPct(st.mine_pct)} <small>(${fmtNum(st.mine)})</small></span><span><b>${esc(partner)}</b> ${fmtPct(st.other_pct)} <small>(${fmtNum(st.other)})</small></span></div>
      <div class="ist-bar" role="img" aria-label="Nachrichtenanteil: Du ${fmtPct(st.mine_pct)}, ${esc(partner)} ${fmtPct(st.other_pct)}"><span class="ist-me" style="width:${st.mine_pct}%"></span><span class="ist-ot" style="width:${st.other_pct}%"></span></div>
    </div>
    <div class="ist-grid">
      <div class="ist-box"><small>Du antwortest</small><b>${rMe ? `Ø ${fmtDur(rMe.avg_s)}` : "—"}</b><span>${esc(replySub(rMe))}</span></div>
      <div class="ist-box"><small>${c.type === "group" ? "Andere antworten" : `${esc(partner)} antwortet`}</small><b>${rOt ? `Ø ${fmtDur(rOt.avg_s)}` : "—"}</b><span>${esc(replySub(rOt))}</span></div>
    </div>
    <div class="ist-box wide">
      <div class="ist-wh"><small>Gespräche gestartet</small><small class="ist-sub">nach ≥ ${sg.gap_hours || 6} Std. Pause</small></div>
      <div class="ist-split-h"><span><b>Du</b> ${fmtNum(sg.mine || 0)}× <small>(${fmtPct(sg.mine_pct || 0)})</small></span><span><b>${esc(partner)}</b> ${fmtNum(sg.other || 0)}× <small>(${fmtPct(sg.other_pct || 0)})</small></span></div>
      <div class="ist-bar sm"><span class="ist-me" style="width:${sg.mine_pct || 0}%"></span><span class="ist-ot" style="width:${sg.other_pct || 0}%"></span></div>
    </div>
    ${apps}
    ${st.sync?.error && !syncing ? `<p class="ihint ist-err">${esc(st.sync.error)}</p>` : ""}
    <p class="ihint">${esc(foot)}</p>
  </div>`;
}
function infoHtml(c, d) {
  const title = clean(c.title || "Chat"), chats = d?.chats || [], one = chats[0];
  const other = (x) => (x?.people || []).find((p) => !p.self && !p.bot);
  const isGroup = c.type === "group", ida = isIda(c.id), untis = isUntis(c.id);
  const phone = !isGroup && !c.merged ? other(one)?.phone : "";
  const media = S.msgs.flatMap((m) => m.deleted ? [] : m.files.filter((f) => f.kind === "image" || f.kind === "video")).slice(-60).reverse();
  const nLinks = S.msgs.reduce((a, m) => a + (m.deleted ? 0 : (m.links?.length || (/https?:\/\//.test(m.text || "") ? 1 : 0))), 0);
  const nFiles = S.msgs.reduce((a, m) => a + (m.deleted ? 0 : m.files.filter((f) => f.kind === "file" || f.kind === "audio").length), 0);
  const untisCh = chats.find((x) => x.untis);
  const sub = c.merged ? c.merged.map((x) => netName(x.network)).join(" · ") : ida ? "Deine persönliche Assistentin" : untis ? [untisCh?.class_teacher ? "Klassenlehrkraft" : "Lehrkraft", untisCh?.school || "WebUntis"].filter(Boolean).join(" · ") : isGroup ? `Gruppe · ${one ? one.total : "…"} Mitglieder` : phone || netName(c.network);
  const row = (icon, main, small = "", attrs = "") => `<button class="irow" ${attrs}><span class="ms">${icon}</span><span class="it"><b>${main}</b>${small ? `<small>${small}</small>` : ""}</span></button>`;
  const desc = chats.map((x) => x.description || x.about).find(Boolean);
  const expiry = chats.map((x) => x.expiry).find(Boolean);
  const per = (sec) => sec >= 86400 ? `${Math.round(sec / 86400)} Tag${sec >= 172800 ? "e" : ""}` : sec >= 3600 ? `${Math.round(sec / 3600)} Std.` : `${Math.round(sec / 60)} Min.`;
  // Einstellungen des Chats: auf der Hauptseite nur Kategorien mit kurzer Zusammenfassung, jede öffnet eine Unterseite (…/info/<seite>)
  const g = c.merged ? grpOf(c.id) : null, nameNow = g ? g.name : !ida && (nameOf(c.id) || (isKept(c.id) ? nameOf(c.id.slice(5)) : ""));
  const pages = [
    ["profil", "badge", "Name & Profilbild", [ida ? "" : nameNow ? `Eigener Name: ${nameNow}` : "Originalname", OWN_AV[c.id] || one?.custom_avatar ? "Eigenes Profilbild" : c.merged && `Bild von ${grpAvText(c)}`].filter(Boolean).join(" · "),
      `${!ida ? `<div class="icard"><small>Name</small>
      ${row("edit", "Namen ändern", esc(nameNow ? `${nameNow} · Original: ${clean(c.orig_title || (g ? g.chats[0]?.title : "") || c.title)}` : "Originalname aus der App"), 'data-i="rename"')}
      </div>` : ""}
      ${!ownChat(c.id) ? `<div class="iitem" style="--o:5"><div class="icard"><small>Profilbild</small>
      ${c.merged ? row("account_circle", "Profilbild von", esc(grpAvText(c)), 'data-i="gav"') : ""}
      ${row("add_a_photo", "Eigenes Profilbild wählen", OWN_AV[c.id] ? "Eigenes Bild aktiv – antippen zum Ändern" : `Nur hier in IDA Chats – ${c.merged ? "ersetzt das Bild des zusammengeführten Chats" : c.type === "group" ? "ersetzt das Gruppenbild" : "ersetzt das Profilbild"}`, 'data-i="own-av-up"')}
      ${OWN_AV[c.id] ? row("delete", "Eigenes Bild entfernen", c.merged ? "Zurück zum gewählten Bild" : "Zurück zum Bild aus der App", 'data-i="own-av-del"') : ""}
    </div></div>` : ""}
    ${ida ? `<div class="iitem" style="--o:5"><div class="icard"><small>Profilbild</small>
      ${row("add_a_photo", "Eigenes Profilbild wählen", one?.custom_avatar ? "Eigenes Bild aktiv – antippen zum Ändern" : "Standard-Symbol durch ein eigenes Bild ersetzen", 'data-i="av-up"')}
      ${one?.custom_avatar ? row("delete", "Eigenes Bild entfernen", "Zurück zum Standard-Symbol", 'data-i="av-del"') : ""}
    </div></div>` : ""}
`],
    ["benach", "notifications", "Benachrichtigungen & Lesen", [isMuted(c.id) ? `Stumm – ${muteText(c.id)}` : "Benachrichtigungen an", !ownChat(c.id) && AR_TEXT[arOf(c.id)]].filter(Boolean).join(" · "),
      `<div class="icard">
      ${expiry ? row("timer", "Selbstlöschende Nachrichten", `Nach ${per(expiry)}`) : ""}
      ${isKept(c.id) ? "" : row(isMuted(c.id) ? "notifications_off" : "notifications", isMuted(c.id) ? "Stummgeschaltet" : "Stummschalten", isMuted(c.id) ? muteText(c.id) : "Keine Benachrichtigungen aufs Handy", 'data-i="mute"')}
      ${!ownChat(c.id) ? row("mark_chat_read", "Automatisch als gelesen", esc(AR_TEXT[arOf(c.id)] + (!arOwn(c.id) && arNet(c.id) ? ` (wie alle ${netName(c.network)}-Chats)` : "")), 'data-i="autoread"') : ""}
      ${chats.some((x) => x.muted) ? row("notifications_off", "In Beeper stummgeschaltet", "Auch hier keine Benachrichtigungen") : ""}
      ${left(c) ? row("done_all", "Als gelesen markieren", "", 'data-i="read"') : !ownChat(c.id) ? row("mark_chat_unread", "Als ungelesen markieren", "", 'data-i="unread"') : ""}
      </div>`],
    ["look", "wallpaper", "Hintergrund & Privat-Modus", [`Hintergrund: ${bgText(c.id)}`, pvChat(c.id) && pvChatText(c.id)].filter(Boolean).join(" · "),
      `      <div class="icard"><small>Hintergrund</small>
      ${row("wallpaper", "Hintergrund", esc(bgText(c.id)), 'data-i="bg"')}
      ${bgOf(c) || c.id in BG_DIMS_OF ? row("contrast", "Hintergrund abdunkeln", esc((c.id in BG_DIMS_OF ? dimName(BG_DIMS_OF[c.id]) : `Wie alle Chats (${dimName(BG_DIM)})`) + (bgDimOf(c.id) < 0 && bgOf(c) ? ` – gerade ${bgAutoDim(bgDimOf(c.id), bgOf(c).url)} %` : "")), 'data-i="bgdim"') : ""}
      ${bgOf(c) || c.id in BG_BLURS_OF ? row("blur_on", "Hintergrund weichzeichnen", esc(c.id in BG_BLURS_OF ? blurName(BG_BLURS_OF[c.id]) : `Wie alle Chats (${blurName(BG_BLUR)})`), 'data-i="bgblur"') : ""}
      ${bgOf(c) || c.id in BG_POSS_OF ? row("crop", "Hintergrund-Ausschnitt", esc(c.id in BG_POSS_OF ? posName(BG_POSS_OF[c.id]) : `Wie alle Chats (${posName(BG_POS)})`), 'data-i="bgpos"') : ""}
      ${c.merged ? row("filter_list", "Hintergrund folgt dem Filter", BG_FOLLOW[c.id] ? "An – „nur WhatsApp“ zeigt das WhatsApp-Profilbild" : "Aus – immer der Hintergrund, den du gewählt hast", 'data-i="bgfollow"') : ""}
      ${bgOf(c) || c.id in BG_INFOS_OF ? row("contact_page", "Hintergrund in Kontaktinfo", esc(bgInfoText(c.id)), 'data-i="bginfo"') : ""}
      ${bgOf(c) && (bgInfoOn(c.id) || c.id in BG_INFO_DIMS_OF) ? row("brightness_medium", "Kontaktinfo abdunkeln", esc((c.id in BG_INFO_DIMS_OF ? dimName(BG_INFO_DIMS_OF[c.id]) : BG_INFO_DIM == null ? `Wie alle (${dimName(bgDimOf(c.id))})` : `Wie alle (${dimName(BG_INFO_DIM)})`) + (bgInfoDimOf(c.id) < 0 && bgOf(c) ? ` – gerade ${bgAutoDim(bgInfoDimOf(c.id), bgOf(c).url)} %` : "")), 'data-i="bginfodim"') : ""}
      </div>
      <div class="icard"><small>Privat-Modus</small>
      ${row(pvChat(c.id) ? "visibility_off" : "visibility", "Privat-Modus", esc(pvChatText(c.id)), 'data-i="pv"')}
      </div>`],
    ["ordnen", "folder_open", "Startseite & Listen", [`Startseite: ${VIS_TEXT[visOf(c)]}`, ORG.labels.filter((l) => inLabel(l, c)).map((l) => l.name).join(", ")].filter(Boolean).join(" · "),
      `<div class="icard">
      ${row(visOf(c) ? "visibility_off" : "visibility", "Auf der Startseite", esc(VIS_TEXT[visOf(c)] + (!ownVis(c) && netVis(c) ? ` (wie alle ${netName(c.network)}-Chats)` : "")), 'data-i="vis"')}
      ${row("label", "Listen", esc(ORG.labels.filter((l) => inLabel(l, c)).map((l) => l.name).join(", ") || "In keiner Liste"), 'data-i="lists"')}
      ${!ownChat(c.id) ? row("archive", "Archivieren", "In Beeper archivieren – taucht bei einer neuen Nachricht wieder auf", 'data-i="arch"') : ""}
      </div>`],
    ["zusammen", "call_merge", "Zusammenführen", c.merged ? c.merged.map((x) => netName(x.network)).join(" · ") : "Dieselbe Person aus mehreren Apps in einem Chat",
      ida || isKept(c.id) ? "" : `${c.merged ? `<div class="icard"><small>Chats darin</small>${c.merged.map((x) => { const a = chats.find((y) => y.id === x.id), p = other(a);
        return `<div class="iperson">${netAv(x, true)}<span class="it"><b>${esc(clean(x.orig_title || x.title))}</b><small>${esc([netName(x.network), noReply(x.id) && "nur mitlesen", a?.untis && (a.subjects || []).join(", "), p?.phone, p?.username && "@" + p.username].filter(Boolean).join(" · "))}</small></span><button class="icon-btn iout" data-i="unone" data-chat="${esc(x.id)}" aria-label="${esc(netName(x.network))} herausnehmen" title="Herausnehmen"><span class="ms">link_off</span></button></div>`; }).join("")}

      </div>
      <div class="icard"><small>Senden</small>${row("send", "Standardmäßig senden über", esc(grpSendText(c)), 'data-i="gsend"')}
      ${row("visibility", "Nur mitlesen", esc(grpROText(c)), 'data-i="gro"')}</div>` : ""}
      <div class="icard">${row(c.merged ? "add_link" : "call_merge", c.merged ? "Weiteren Chat dazunehmen" : "Mit anderem Chat zusammenführen", c.merged ? "" : "Zum Beispiel dieselbe Person bei WhatsApp und Instagram", 'data-i="merge"')}
      ${c.merged ? '<button class="irow danger" data-i="split"><span class="ms">call_split</span><span class="it"><b>Zusammenführung aufheben</b></span></button>' : ""}</div>`],
  ].filter((x) => x[4].replace(/<[^>]*>|\s/g, ""));   // leere Seiten (z. B. keine Storys) gar nicht anbieten
  const pg = infoPage(), P = pages.find((x) => x[0] === pg);
  const setCard = `<div class="icard"><small>Einstellungen</small>${pages.map(([k, ic, t, sm]) => `<button class="irow" data-i="ipage" data-p="${k}"><span class="ms">${ic}</span><span class="it"><b>${t}</b>${sm ? `<small>${esc(sm)}</small>` : ""}</span><span class="ms ichev" aria-hidden="true">chevron_right</span></button>`).join("")}</div>`;
  if (pg === "online" && waOnlId(c)) return `<div class="ihead"><button class="icon-btn" data-i="close" aria-label="Zurück"><span class="ms">arrow_back</span></button><b>Online-Zeiten</b></div>
  <div class="ibody"><div class="isub"><div class="icard">
      <button class="irow" data-i="nopres"><span class="ms">${presHidden(c) ? "visibility_off" : "visibility"}</span><span class="it"><b>Online-Status im Chat zeigen</b><small>${presHidden(c) ? "Aus – kein grüner Punkt, kein „online“ oder „zuletzt …“. Die Zeiten hier werden weiter mitgeschrieben" : "An – grüner Punkt und „zuletzt online“ in Liste und Chat"}</small></span><span class="sw${presHidden(c) ? "" : " on"}" aria-hidden="true"></span></button>
    </div>${waOnlCard(c)}</div></div>`;
  if (pg === "statistik" && statsSupported(c)) return `<div class="ihead"><button class="icon-btn" data-i="close" aria-label="Zurück"><span class="ms">arrow_back</span></button><b>Statistiken</b></div>
  <div class="ibody"><div class="isub">${statsCard(c, STATS.get(c.id)?.d)}</div></div>`;
  if (pg === "einstellungen") return `<div class="ihead"><button class="icon-btn" data-i="close" aria-label="Zurück"><span class="ms">arrow_back</span></button><b>Einstellungen</b></div>
  <div class="ibody"><div class="isub">${setCard}</div></div>`;
  if (P) return `<div class="ihead"><button class="icon-btn" data-i="close" aria-label="Zurück"><span class="ms">arrow_back</span></button><b>${esc(P[2])}</b></div>
  <div class="ibody"><div class="isub">${P[4]}</div></div>`;
  return `<div class="ihead"><button class="icon-btn" data-i="close" aria-label="Zurück"><span class="ms">arrow_back</span></button><b>${isGroup ? "Gruppeninfo" : "Kontaktinfo"}</b><button class="icon-btn imore" data-i="more" aria-label="Mehr" title="Mehr"><span class="ms">more_vert</span></button></div>
  <div class="ibody"><div class="icols"><div class="icol l">
    <div class="iitem" style="--o:1"><div class="ihero">${waRing(c, avatar(title, c.av || c.id), 'data-i="wast" data-k="0"')}<div class="iname-row"><h2>${esc(title)}</h2>${!ida ? '<button type="button" class="icon-btn iname-btn" data-i="rename" aria-label="Namen ändern" title="Namen ändern"><span class="ms">edit</span></button>' : ""}</div><p>${esc(sub)}</p>
      <div class="iacts">
        <button data-i="chat"><span class="ms">chat</span>Chat</button>
        <button data-i="search"><span class="ms">search</span>Suchen</button>
        ${phone ? `<a href="tel:${esc(phone.replace(/[^\d+]/g, ""))}"><span class="ms">call</span>Anrufen</a>` : ""}
        ${(() => {   // mehrere Apps (zusammengeführt): ein Knopf „Öffnen“ mit Auswahl – sonst wird die Reihe zu eng und die Namen laufen ineinander
          const apps = ida || untis ? [] : (c.merged || [c]).filter((x) => canOpenApp(netKey(x.network)));
          if (apps.length > 1) return `<button data-i="openapps"><span class="ms">open_in_new</span>Öffnen</button>`;
          return apps.map((x) => `<button data-i="openapp" data-chat="${esc(x.id)}"><span class="ms">open_in_new</span>${esc(NET_NAME[netKey(x.network)] || "App")}</button>`).join("");
        })()}
        ${ida && one?.ida_url ? `<a href="${esc(one.ida_url)}" target="_blank" rel="noopener"><span class="ms">open_in_new</span>IDA</a>` : ""}
        ${untis && untisCh?.web_url ? `<a href="${esc(untisCh.web_url)}" target="_blank" rel="noopener"><span class="ms">open_in_new</span>WebUntis</a>` : ""}
      </div></div></div>
    ${waStCard(c)}
    ${!isGroup ? bdayCard(c) : ""}
    ${d?.error ? `<div class="iitem" style="--o:2"><div class="icard ierr"><span class="ms">cloud_off</span>${esc(d.error)}</div></div>` : ""}
    ${desc ? `<div class="iitem" style="--o:3"><div class="icard"><small>${isGroup ? "Beschreibung" : "Info"}</small><div class="idesc">${autolink(esc(desc))}</div></div></div>` : ""}
    ${untisCh ? `<div class="iitem" style="--o:4"><div class="icard"><small>Unterricht bei dir</small>
      ${untisCh.class_teacher ? row("verified", "Klassenlehrkraft", untisCh.school || "Deine Klasse") : ""}
      ${(untisCh.subjects || []).length ? `<div class="ufachs">${untisCh.subjects.map((s) => `<span class="ufach">${esc(s)}</span>`).join("")}</div>` : '<p class="ihint">Keine Fächer in WebUntis hinterlegt.</p>'}
    </div></div>` : ""}
    <div class="iitem" style="--o:10">${isGroup && one ? `<div class="icard"><div class="ich"><small>${one.total} Mitglieder</small></div>${one.people.filter((p) => !p.bot).sort((a, b) => (b.self - a.self) || (b.admin - a.admin) || a.name.localeCompare(b.name)).map((p) =>
        `<div class="iperson${p.self ? "" : " dm"}"${p.self ? "" : ` data-i="dm" data-user="${esc(p.id)}" data-from="${esc(one.id || c.id)}" data-name="${esc(clean(p.name) || "Unbekannt")}" role="button" tabindex="0" title="Chat öffnen"`}>${avatar(clean(p.name), c.id, p.id)}<span class="it"><b>${p.self ? "Du" : esc(clean(p.name) || "Unbekannt")}</b><small>${esc([p.phone, p.username && "@" + p.username].filter(Boolean).join(" · "))}</small></span>${p.admin ? '<span class="iadm">Admin</span>' : ""}</div>`).join("")}</div>` : ""}</div>
    <div class="iitem" style="--o:13">${keepCard(c)}</div>
    </div><div class="icol r">
    <div class="iitem" style="--o:6">${media.length || nLinks || nFiles ? `<div class="icard"><div class="ich"><small>Medien, Links und Dateien</small><small>${media.length} · ${nLinks} · ${nFiles}</small></div>
      ${media.length ? `<div class="igrid">${mediaGroups(media).slice(0, 9).map(({ f, n }) => `<button class="ithumb" data-i="media" data-src="${esc(f.src || "")}" data-kind="${f.kind}"${n > 1 ? ` title="${n}-mal hintereinander geschickt"` : ""}>${f.kind === "image" ? `<img loading="lazy" alt="" src="${mediaUrl(f)}">` : f.poster ? `<img loading="lazy" alt="" src="${mediaUrl({ src: f.poster })}">` : ""}${f.kind === "video" ? '<span class="ms">play_circle</span>' : ""}${n > 1 ? `<span class="ithn">${n}×</span>` : ""}</button>`).join("")}</div>` : ""}
      <p class="ihint">Aus den geladenen Nachrichten</p></div>` : ""}</div>
    <div class="iitem" style="--o:7">${statsMini(c, STATS.get(c.id)?.d)}</div>
    <div class="iitem" style="--o:8">${bmCard(c)}</div>
    ${!isGroup && !c.merged && other(one) && (other(one).username || other(one).email) ? `<div class="iitem" style="--o:11"><div class="icard">${other(one).username ? row("alternate_email", esc(other(one).username), "Benutzername") : ""}${other(one).email ? row("mail", esc(other(one).email), "E-Mail") : ""}</div></div>` : ""}
  </div></div></div>`;
}
function bmLine(m) {   // eine Zeile für gemerkte Nachrichten (Info-Seite, Suche): Text oder Art der Datei
  const f = m.files?.[0];
  const t = callText(m.text || "");
  return t ? esc(t.length > 160 ? `${t.slice(0, 160)}…` : t) : f ? `<i>${f.kind === "image" ? "📷 Foto" : f.kind === "video" ? "🎥 Video" : f.kind === "audio" ? "🎤 Sprachnachricht" : `📎 ${esc(f.name || "Datei")}`}</i>` : "<i>Nachricht</i>";
}
function bmCard(c) {
  const n = bmCount(c); if (!n) return "";
  const items = (BMP.get(c.id) || []).slice(0, 3);
  return `<div class="icard"><div class="ich"><small>Gemerkte Nachrichten</small><small>${n}</small></div>
    ${items.map((m, i) => `<button class="shit bmrow" data-i="bm-hit" data-k="${i}"><span class="it"><b>${m.mine ? "Du" : esc(clean(m.sender) || clean(c.title || ""))}<small>${m.at ? `${fmtShort.format(new Date(m.at))} ${fmtTime.format(new Date(m.at))}` : ""}</small></b><span class="stx">${bmLine(m)}</span>${m.bookmark?.note ? `<span class="snote"><span class="ms">sticky_note_2</span>${esc(m.bookmark.note)}</span>` : ""}</span></button>`).join("")}
    ${(() => { const r = (icon, main, small, attrs) => `<button class="irow" ${attrs}><span class="ms">${icon}</span><span class="it"><b>${main}</b>${small ? `<small>${small}</small>` : ""}</span></button>`; return r("bookmarks", n > items.length ? `Alle ${n} ansehen` : "In der Suche öffnen", "Suchen und filtern, auch nach Notizen", 'data-i="bm-all"'); })()}
  </div>`;
}
function refreshAv(id) {
  avV++; AV_OK.clear(); AV_NO.clear(); ABOUT.delete(id);
  if ($(".chead")) $(".chead").outerHTML = head();
  drawList();
  api(`/chats/${encodeURIComponent(id)}/about`).then((d) => { ABOUT.set(id, { t: Date.now(), d }); redrawInfo(); }).catch(() => redrawInfo());
}
function uploadIdaAvatar() {
  const inp = document.createElement("input"); inp.type = "file"; inp.accept = "image/*";
  inp.onchange = async () => {
    const f = inp.files?.[0]; if (!f) return;
    const fd = new FormData(); fd.append("file", f, f.name || "avatar.png");
    try {
      const r = await fetch(`${API}/avatar/ida`, { method: "PUT", credentials: "same-origin", body: fd });
      if (!r.ok) throw new Error((await r.json().catch(() => ({}))).detail || `HTTP ${r.status}`);
      toast("Profilbild gespeichert"); refreshAv("ida");
    } catch (e) { toast(`Ging nicht: ${e.message}`); }
  };
  inp.click();
}
// Bild fürs Profil: mittig quadratisch zugeschnitten und auf 512 px verkleinert (GIFs bleiben, wie sie sind – sonst steht die Animation)
async function avSquare(f) {
  if (f.type === "image/gif") return f;
  const img = await createImageBitmap(f).catch(() => null); if (!img) return f;
  const s = Math.min(img.width, img.height), n = Math.min(512, s), cv = document.createElement("canvas");
  cv.width = cv.height = n;
  cv.getContext("2d").drawImage(img, (img.width - s) / 2, (img.height - s) / 2, s, s, 0, 0, n, n);
  return await new Promise((ok) => cv.toBlob((b) => ok(b || f), "image/jpeg", 0.9));
}
function uploadOwnAv(id) {
  const inp = document.createElement("input"); inp.type = "file"; inp.accept = "image/*";
  inp.onchange = async () => {
    const f = inp.files?.[0]; if (!f) return;
    const fd = new FormData(), b = await avSquare(f); fd.append("file", b, b.type === "image/gif" ? "avatar.gif" : "avatar.jpg");
    try {
      const r = await fetch(`${API}/avatar/${encodeURIComponent(id)}`, { method: "PUT", credentials: "same-origin", body: fd });
      if (!r.ok) throw new Error((await r.json().catch(() => ({}))).detail || `HTTP ${r.status}`);
      setOwnAv((await r.json()).avatars); toast("Profilbild gespeichert");
    } catch (e) { toast(`Ging nicht: ${e.message}`); }
  };
  inp.click();
}
async function deleteOwnAv(id) {
  try { setOwnAv((await api(`/avatar/${encodeURIComponent(id)}`, { method: "DELETE" })).avatars); toast("Eigenes Profilbild entfernt"); }
  catch (e) { toast(`Ging nicht: ${e.message}`); }
}
async function deleteIdaAvatar() {
  try { await api("/avatar/ida", { method: "DELETE" }); toast("Standard-Profilbild wiederhergestellt"); refreshAv("ida"); }
  catch (e) { toast(`Ging nicht: ${e.message}`); }
}
document.addEventListener("click", (e) => {
  const av = e.target.closest("#info .ihero > .av, #info .iperson .av, #msgs .bw > .av"); if (av && avatarBig(av)) return;
  const a = e.target.closest("#info [data-i]")?.dataset.i; if (!a) return;
  const c = cur(); if (!c) return;
  if (a === "close") return infoPage() ? infoBack() : closeInfo();
  if (a === "chat") return closeInfo();
  if (a === "more") return infoMore(c, e.target.closest("[data-i]"));
  if (a === "ipage") return infoOpen(e.target.closest("[data-p]").dataset.p);
  if (a === "rename") return renameSheet(c);
  if (a === "stats-sync") return loadStats(c, true);
  if (a === "stats-open") return infoOpen("statistik");
  if (a === "nopres") return presHide(c, !presHidden(c));
  if (a === "onl") { const st = waOnlSt(c); st.r = e.target.closest("[data-r]").dataset.r; if (st.r === "custom" && !st.a) { st.a = waOnlDay(-6); st.b = waOnlDay(0); } return waOnlLoad(c); }
  if (a === "dm") { const t = e.target.closest("[data-i=dm]"); return openDm(t.dataset.from, t.dataset.user, t.dataset.name); }
  if (a === "pin") { togglePin(c); setTimeout(() => { const el = $("#info"); if (el) morphHtml(el, infoHtml(cur(), ABOUT.get(c.id)?.d)); }, 50); return; }
  if (a === "search") return openSearch();
  if (a === "bm-all") return openSearch({ bm: true });
  if (a === "bm-hit") return openHit((BMP.get(c.id) || [])[+e.target.closest("[data-k]").dataset.k], e.target.closest("[data-k]"));
  if (a === "openapp") return openApp(e.target.closest("[data-chat]")?.dataset.chat, true);
  if (a === "openapps") return sheetPick((c.merged || [c]).filter((x) => canOpenApp(netKey(x.network))).map((x) => [x.id, "open_in_new", `In ${NET_NAME[netKey(x.network)] || "der App"} öffnen`, ""]), null, (id) => openApp(id, true));
  if (a === "av-up") return uploadIdaAvatar();
  if (a === "own-av-up") return uploadOwnAv(c.id);
  if (a === "own-av-del") return deleteOwnAv(c.id);
  if (a === "av-del") return deleteIdaAvatar();
  if (a === "media") { const t = e.target.closest("[data-src]"); if (t.dataset.kind === "image") return gallery(t.dataset.src); closeInfo(); const el = [...document.querySelectorAll("#msgs .vid")].find((v) => v.dataset.src === t.dataset.src); el?.scrollIntoView({ block: "center" }); return; }
  if (a === "gset") return groupSettings(c);
  if (a === "gav") return grpPick(c, "avatar");
  if (a === "gsend") return grpPick(c, "send");
  if (a === "gro") return grpROPick(c);
  if (a === "mute") return muteMenu(c);
  if (a === "autoread") return autoReadMenu(c);
  if (a === "wast") return waView(c.id, +e.target.closest("[data-k]").dataset.k);
  if (a === "vis") return visMenu(c);
  if (a === "pv") return pvChatMenu(c);
  if (a === "bg") return bgMenu(c.id);
  if (a === "bgdim") return bgDimMenu(c.id);
  if (a === "bgblur") return bgBlurMenu(c.id);
  if (a === "bgpos") return bgPosMenu(c.id);
  if (a === "bgfollow") return bgFollow(c.id);
  if (a === "bginfo") return bgInfoMenu(c.id);
  if (a === "bginfodim") return bgInfoDimMenu(c.id);
  if (a === "lists") return labelPick(c);
  if (a === "arch") { closeInfo(); return archiveChat(c, true); }
  if (a === "keep") return keepChat(c);
  if (a === "del") return deleteChat(c);
  if (a === "kdel") return deleteKept(keptOf(c.id));
  if (a === "read") { markRead(c); return closeInfo(); }
  if (a === "unread") { markUnread(c); return closeInfo(); }
  if (a === "merge") return chatPick({ title: "Zusammenführen mit …", verb: "Zusammenführen", multi: true, from: c, skip: new Set(["ida", ...(c.merged || [c]).map((x) => x.id)]) }, (to) => { closeInfo(); doMerge(c, to); });
  if (a === "split") { closeInfo(); return unMerge(grpOf(c.id)); }
  if (a === "unone") return unMerge(grpOf(c.id), e.target.closest("[data-chat]").dataset.chat);
});
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !$("#ctx") && !$(".lightbox")) { if ($("#srch")) closeSrch(); else if ($("#info")) closeInfo(); } });

// ---------------- Suche im Chat (…/chat/<id>/suche): Text, Medienart, ein Tag; bei Zusammenführung auch nur eine App ----------------
const readSrch = () => /^chat\/[^/]+\/suche$/.test(location.pathname.slice(BASE.length));
function dropSrch() { const el = $("#srch"); if (!el) return; el.classList.add("out"); setTimeout(() => el.remove(), 200); }
function closeSrch() {
  if (readSrch()) { if (history.state?.srch) history.back(); else history.replaceState(history.state, "", $("#info") ? `${urlFor(S.id)}/info` : urlFor(S.id)); }
  dropSrch();
}
const SR = { q: "", media: "", day: "", only: "", bm: false, items: [], next: "", busy: false, seq: 0 };
const SR_KINDS = [["", "Alles", "chat"], ["image", "Fotos", "image"], ["video", "Videos", "movie"], ["link", "Links", "link"], ["file", "Dateien", "description"]];
function openSearch({ bm = false } = {}) {
  const c = cur(); if (!c || $("#srch")) return;
  Object.assign(SR, { q: "", media: "", day: "", only: "", bm, items: [], next: "", busy: false });
  const el = document.createElement("div");
  el.className = "info srch"; el.id = "srch";
  const nets = c.merged ? `<div class="schips">${[{ id: "", network: "" }, ...c.merged].map((x) => `<button class="chip ${x.id === "" ? "on" : ""}" data-only="${esc(x.id)}"${x.id ? ` data-net="${netKey(x.network)}"` : ""}>${x.id ? esc(netName(x.network)) : "Alle Apps"}</button>`).join("")}</div>` : "";
  el.innerHTML = `<div class="ihead"><button class="icon-btn" data-s="close" aria-label="Zurück"><span class="ms">arrow_back</span></button>
      <label class="sfield"><span class="ms">search</span><input id="sq" type="search" placeholder="In ${esc(clean(c.title || "Chat"))} suchen" enterkeyhint="search" autocomplete="off"></label></div>
    <div class="sfilters"><div class="schips">${SR_KINDS.map(([k, t, ic]) => `<button class="chip ${k === "" ? "on" : ""}" data-kind="${k}"><span class="ms">${ic}</span>${t}</button>`).join("")}</div>${nets}
      <div class="schips"><button class="chip ${bm ? "on" : ""}" data-s="bm"><span class="ms">bookmark</span>Gemerkt</button><label class="chip sday"><span class="ms">calendar_today</span><span id="sdayt">Datum</span><input id="sday" type="date" max="${new Date().toLocaleDateString("sv")}"></label>
      <button class="chip" data-s="noday" hidden><span class="ms">close</span>Tag entfernen</button>
      <label class="chip sday sjump" title="Im Verlauf an den Anfang dieses Tages springen"><span class="ms">history</span>Zu Datum springen<input id="sjump" type="date" max="${new Date().toLocaleDateString("sv")}"></label></div></div>
    <div class="ibody" id="sres"><div class="empty sempty"><span class="ms">manage_search</span>Suchbegriff eingeben, Medienart oder Tag wählen</div></div>`;
  $("#conv").append(el);
  const path = `${urlFor(c.id)}/suche`;
  if (location.pathname === path) history.replaceState(history.state, "", urlFor(c.id));
  pushView({ ...(history.state || {}), srch: true }, "", path);
  const q = el.querySelector("#sq");
  let t = null;
  q.addEventListener("input", () => { clearTimeout(t); t = setTimeout(() => { SR.q = q.value.trim(); runSearch(); }, 350); });
  q.addEventListener("keydown", (e) => { if (e.key === "Enter") { clearTimeout(t); SR.q = q.value.trim(); runSearch(); q.blur(); } });
  el.querySelector("#sday").addEventListener("change", (e) => { SR.day = e.target.value; runSearch(); });
  el.querySelector("#sjump").addEventListener("change", (e) => { const v = e.target.value; e.target.value = ""; if (v) jumpDay(v); });
  el.addEventListener("click", (e) => {
    const k = e.target.closest("[data-kind]"), o = e.target.closest("[data-only]"), a = e.target.closest("[data-s]")?.dataset.s;
    if (k) { SR.media = k.dataset.kind; el.querySelectorAll("[data-kind]").forEach((b) => b.classList.toggle("on", b === k)); return runSearch(); }
    if (o) { SR.only = o.dataset.only; el.querySelectorAll("[data-only]").forEach((b) => b.classList.toggle("on", b === o)); return runSearch(); }
    if (a === "close") return closeSrch();
    if (a === "noday") { SR.day = ""; el.querySelector("#sday").value = ""; return runSearch(); }
    if (a === "bm") { SR.bm = !SR.bm; e.target.closest("[data-s=bm]").classList.toggle("on", SR.bm); return runSearch(); }
    if (a === "more") return runSearch(true);
    if (a === "jumpday") return SR.day && jumpDay(SR.day);
    const hit = e.target.closest("[data-hit]"); if (hit) return openHit(SR.items[+hit.dataset.hit], hit);
  });
  if (bm) runSearch();
  else if (matchMedia("(pointer: fine)").matches) q.focus();
}
async function runSearch(more = false) {
  const el = $("#srch"), c = cur(); if (!el || !c) return;
  const dl = SR.day ? new Date(`${SR.day}T00:00:00`) : null;
  el.querySelector("#sdayt").textContent = dl ? fmtShort.format(dl) + (dl.getFullYear() !== new Date().getFullYear() ? `.${dl.getFullYear()}` : "") : "Datum";
  el.querySelector(".sday").classList.toggle("on", !!dl);
  el.querySelector("[data-s=noday]").hidden = !dl;
  if (!SR.q && !SR.media && !dl && !SR.bm) { SR.items = []; SR.next = ""; return drawSearch(); }
  const seq = ++SR.seq;
  const p = new URLSearchParams();
  if (SR.q) p.set("q", SR.q);
  if (SR.media) p.set("media", SR.media);
  if (dl) { p.set("start", new Date(dl.getTime() - 1).toISOString()); p.set("end", new Date(dl.getTime() + 864e5).toISOString()); }
  if (SR.only) p.set("only", SR.only);
  if (SR.bm) p.set("bm", "1");
  if (more && SR.next) p.set("cursor", SR.next);
  SR.busy = true; if (!more) { SR.items = []; drawSearch(); }
  try {
    const d = await api(`/chats/${encodeURIComponent(c.id)}/search?${p}`);
    if (seq !== SR.seq) return;
    SR.items = more ? [...SR.items, ...d.items] : d.items; SR.next = d.next || "";
  } catch (e) { if (seq === SR.seq) { SR.busy = false; return drawSearch(e.message); } }
  SR.busy = false; drawSearch();
}
function drawSearch(err = "") {
  const box = $("#sres"); if (!box) return;
  if (err) { box.innerHTML = `<div class="empty"><span class="ms">cloud_off</span>${esc(err)}</div>`; return; }
  const any = SR.q || SR.media || SR.day || SR.bm;
  if (!SR.items.length) { box.innerHTML = SR.busy ? '<div class="skel"></div><div class="skel"></div>' : `<div class="empty sempty"><span class="ms">${any ? (SR.bm && !SR.q && !SR.media && !SR.day ? "bookmark" : "search_off") : "manage_search"}</span>${any ? (SR.bm && !SR.q && !SR.media && !SR.day ? "Noch nichts gemerkt – lange auf eine Nachricht drücken und „Merken“ wählen" : "Nichts gefunden") : "Suchbegriff eingeben, Medienart oder Tag wählen"}</div>`; return; }
  const c = cur(), netOf = (m) => c?.merged ? netKey((c.merged.find((x) => x.id === m.chat) || {}).network) : null;
  const visual = SR.media === "image" || SR.media === "video";
  const hl = (t) => { let h = esc(t.length > 220 ? `${t.slice(0, 220)}…` : t); for (const w of SR.q.split(/\s+/).filter((x) => x.length > 1)) h = h.replace(new RegExp(`(${esc(w).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")})`, "gi"), "<mark>$1</mark>"); return h; };
  let html = "";
  if (visual) {
    const tiles = SR.items.flatMap((m, i) => m.files.filter((f) => f.kind === "image" || f.kind === "video").map((f) => ({ f, i })));
    html = `<div class="igrid">${tiles.map(({ f, i }) => `<button class="ithumb" data-hit="${i}" data-src="${esc(f.src || "")}">${f.kind === "image" ? `<img loading="lazy" alt="" src="${mediaUrl(f)}">` : f.poster ? `<img loading="lazy" alt="" src="${mediaUrl({ src: f.poster })}">` : ""}${f.kind === "video" ? '<span class="ms">play_circle</span>' : ""}</button>`).join("")}</div>`;
  } else {
    let last = "";
    html = SR.items.map((m, i) => {
      const day = m.at ? (new Date(m.at).getFullYear() === new Date().getFullYear() ? fmtDay : fmtDayY).format(new Date(m.at)) : "", head = day !== last ? `<div class="sday-h">${esc(day)}</div>` : ""; last = day;
      const f = m.files[0], net = netOf(m);
      const note = m.bookmark?.note || (isBm(m) ? BM.get(bmKey(m))?.note : "");
      const what = m.text ? hl(callText(m.text)) : f ? `<i>${f.kind === "image" ? "📷 Foto" : f.kind === "video" ? "🎥 Video" : f.kind === "audio" ? "🎤 Sprachnachricht" : `📎 ${esc(f.name || "Datei")}`}</i>` : "<i>Nachricht</i>";
      const thumb = f && (f.kind === "image" || f.poster) ? `<img class="sthumb" loading="lazy" alt="" src="${mediaUrl(f.kind === "image" ? f : { src: f.poster })}">` : "";
      return `${head}<button class="shit" data-hit="${i}"${net !== null ? ` data-net="${net}"` : ""}><span class="it"><b>${m.mine ? "Du" : esc(clean(m.sender) || clean(c?.title || ""))}${net ? ` <span class="snet">${esc(netName((c.merged.find((x) => x.id === m.chat) || {}).network))}</span>` : ""}<small>${m.at ? fmtTime.format(new Date(m.at)) : ""}</small></b><span class="stx">${what}</span>${note ? `<span class="snote"><span class="ms">sticky_note_2</span>${hl(note)}</span>` : m.bookmark || isBm(m) ? '<span class="snote"><span class="ms">bookmark</span>Gemerkt</span>' : ""}</span>${thumb}</button>`;
    }).join("");
  }
  if (SR.day) html = `<button class="btn sjumpb" data-s="jumpday"><span class="ms">history</span>Im Verlauf zu diesem Tag springen</button>${html}`;
  box.innerHTML = html + (SR.next ? `<button class="btn smore" data-s="more">${SR.busy ? "Lädt …" : "Mehr laden"}</button>` : "");
}
async function openHit(m, el) {
  if (!m) return;
  const f = el.dataset.src ? m.files.find((x) => x.src === el.dataset.src) : null;
  if (f && f.kind === "image") {   // Fotos aus den Treffern als Galerie
    const pics = SR.items.flatMap((x) => x.files.filter((y) => y.kind === "image" && !y.sticker && y.src).map((y) => ({ src: y.src, url: mediaUrl(y), at: x.at, sub: "bild", m: { ...x, chat: x.chat || S.id }, name: y.name, who: x.mine ? "Du" : clean(x.sender) || clean(cur()?.title || "") })));
    return lightbox(null, pics, Math.max(0, pics.findIndex((p) => p.src === f.src)));
  }
  // sonst: zur Nachricht im Verlauf springen (ältere Seiten nachladen, bis sie da ist).
  // Im zusammengeführten Verlauf heißt jede Nachricht „chat~id“ (siehe group_messages), in den Treffern nur „id“ mit „chat“ daneben.
  const id = S.id, key = cur()?.merged && m.chat && !String(m.id).includes("~") ? `${m.chat}~${m.id}` : m.id;
  const have = () => S.msgs.some((x) => x.id === key), find = () => document.getElementById(`m-${key}`);
  const wait = (ms) => new Promise((ok) => setTimeout(ok, ms));
  if (!have() && S.more) toast("Suche die Nachricht im Verlauf …");
  let n = 0, still = 0;
  while (!have() && S.more && S.id === id && n++ < 200 && still < 6) {
    while (olderBusy) await wait(80);   // läuft schon ein Nachladen (z. B. beim Scrollen), erst das abwarten – sonst kehrt loadMsgs sofort zurück
    const before = S.oldest;
    await loadMsgs({ older: true });
    still = S.oldest === before ? still + 1 : 0;   // Seite verworfen (Hintergrund-Abgleich dazwischen) → nochmal, aber nicht endlos
    if (n % 10 === 0 && !have() && S.more) toast(`Suche die Nachricht im Verlauf … (${S.msgs.length} Nachrichten geladen)`);
  }
  if (S.id !== id) return;
  if (!have()) return toast(S.more ? "Die Nachricht liegt zu weit zurück" : "Die Nachricht ist im Verlauf nicht mehr da");
  if (history.state?.srch && history.state?.info && $("#info")) { history.go(-2); dropSrch(); dropInfo(); }   // Suche kam aus der Info-Seite: beide zu
  else { closeSrch(); if ($("#info")) closeInfo(); }
  setTimeout(() => { const b = find(); if (!b) return; b.scrollIntoView({ block: "center" }); b.classList.add("flash"); setTimeout(() => b.classList.remove("flash"), 1600); }, 260);
}
// Zu einem Datum springen („Was war am 14.10.?“): ältere Seiten nachladen, bis der Verlauf vor diesem Tag beginnt, dann zum Tag scrollen.
// Nur mit dem, was /messages ohnehin liefert – kein eigener Server-Endpunkt (läuft so mit Python und Rust gleich).
let JUMPING = false;
async function jumpDay(day) {
  const id = S.id, t0 = new Date(`${day}T00:00:00`).getTime(), t1 = t0 + 864e5; if (!id || isNaN(t0) || JUMPING) return;
  const wait = (ms) => new Promise((ok) => setTimeout(ok, ms));
  const label = fmtDay.format(new Date(t0)) + (new Date(t0).getFullYear() !== new Date().getFullYear() ? ` ${new Date(t0).getFullYear()}` : "");
  const first = () => { const m = S.msgs.find((x) => x.at); return m ? new Date(m.at).getTime() : Infinity; };
  JUMPING = true;
  try {
    if (first() >= t0 && S.more) toast(`Lade den Verlauf bis ${label} …`);
    let n = 0, still = 0;
    while (first() >= t0 && S.more && S.id === id && n++ < 400 && still < 6) {
      while (olderBusy) await wait(80);
      const before = S.oldest;
      await loadMsgs({ older: true });
      still = S.oldest === before ? still + 1 : 0;
      if (n % 10 === 0 && first() >= t0 && S.more) toast(`Lade den Verlauf bis ${label} … (${S.msgs.length} Nachrichten geladen)`);
    }
  } finally { JUMPING = false; }
  if (S.id !== id) return;
  if (first() >= t0 && S.more) return toast(`${label} liegt zu weit zurück`);
  const hit = S.msgs.find((x) => x.at && new Date(x.at).getTime() >= t0);
  if (!hit) return toast(`Seit ${label} gibt es hier keine Nachrichten`);
  const ht = new Date(hit.at).getTime();
  if (history.state?.srch && history.state?.info && $("#info")) { history.go(-2); dropSrch(); dropInfo(); }
  else { closeSrch(); if ($("#info")) closeInfo(); }
  if (ht >= t1) toast(first() >= t0 ? `Der Chat beginnt erst am ${fmtDay.format(new Date(ht))}` : `Am ${label} gab es keine Nachrichten – hier geht es danach weiter`);
  setTimeout(() => {
    const d = [...document.querySelectorAll("#msgs .day[data-at]")].find((x) => new Date(x.dataset.at).getTime() >= t0);
    const b = d || document.getElementById(`m-${hit.id}`); if (!b) return;
    b.scrollIntoView({ block: "start" }); b.classList.add("flash"); setTimeout(() => b.classList.remove("flash"), 1600);
  }, 260);
}
// Nachricht, auf die Ida verweist (chats_zeigen): Zitat-Karte im Ida-Chat, Antippen springt dorthin. Gleiche Felder wie in der IDA-App.
let NET_OF_NAME = null;   // „Snapchat“ → snapchat (erst beim ersten Zeichnen: NET_NAME steht weiter unten)
function refHtml(r) {
  const who = r.von === "Simon" ? "Du" : clean(r.von || r.name || ""), where = r.name && r.name !== r.von ? clean(r.name) : "";
  const icon = { Bild: "image", Video: "movie", "Sprachnachricht/Audio": "mic", Datei: "description", Sticker: "sticky_note_2", GIF: "gif_box" }[r.anhang] || "";
  NET_OF_NAME ||= Object.fromEntries(Object.entries(NET_NAME).map(([k, v]) => [v, k]));
  const body = r.geloescht ? "<i>Nachricht gelöscht</i>" : `${icon ? `<span class="ms">${icon}</span>` : ""}${esc(r.text || r.anhang || "")}`;
  return `<button type="button" class="iref" data-a="iref" data-chat="${esc(r.chat)}" data-m="${esc(r.nachricht)}" data-net="${esc(NET_OF_NAME[r.app] || "")}" title="Zur Nachricht springen">
    ${r.titel ? `<span class="iref-title">${esc(r.titel)}</span>` : ""}<span class="iref-head"><b>${esc(who)}</b>${where ? `<span class="iref-where">${esc(where)}</span>` : ""}${r.app ? `<span class="iref-app">${esc(r.app)}</span>` : ""}<small>${esc(r.zeit || "")}</small></span>
    <span class="iref-text">${body}</span></button>`;
}
// Zu einer Nachricht springen, auch in einem anderen Chat (Karte von Ida, Link …/chat/<id>?m=<Nachricht>): Chat öffnen, Verlauf nachladen, bis sie da ist.
async function gotoMsg(chat, mid) {
  if (!chat || !mid) return;
  const g = grpOf(chat), view = g?.id || chat, wait = (ms) => new Promise((ok) => setTimeout(ok, ms));
  if (S.id !== view) go(view);
  for (let i = 0; i < 100 && (S.id !== view || !S.msgs.length); i++) await wait(100);   // bis die erste Seite da ist
  if (S.id !== view) return;
  const key = cur()?.merged && !String(mid).includes("~") ? `${chat}~${mid}` : mid;
  const have = () => S.msgs.some((x) => x.id === key);
  if (!have() && S.more) toast("Suche die Nachricht im Verlauf …");
  let n = 0, still = 0;
  while (!have() && S.more && S.id === view && n++ < 200 && still < 6) {
    while (olderBusy) await wait(80);
    const before = S.oldest;
    await loadMsgs({ older: true });
    still = S.oldest === before ? still + 1 : 0;
  }
  if (S.id !== view) return;
  if (!have()) return toast(S.more ? "Die Nachricht liegt zu weit zurück" : "Die Nachricht ist im Verlauf nicht mehr da");
  setTimeout(() => { const b = document.getElementById(`m-${key}`); if (!b) return; b.scrollIntoView({ block: "center" }); b.classList.add("flash"); setTimeout(() => b.classList.remove("flash"), 1600); }, 260);
}
// Langes Drücken auf einen Chat: oben Bild + Name und die häufigsten Aktionen als Knöpfe, darunter Kategorien mit eigener Unterseite.
// Jede Ebene hat eine eigene Adresse (…/menue → …/menue/ordnen → …/menue/ordnen/listen), die Zurück-Taste am Handy geht eine Ebene zurück.
let ROWM = null;   // { c } solange das Menü (oder ein daraus geöffnetes Blatt) offen ist
const MENU_SUBS = /^(?:filter\/[^/]+|chat\/[^/]+)?$/;   // Unterseiten-Adressen nur über Übersicht/Chat, nicht über Info/Einstellungen/Suche
const menuParts = () => { const m = /(?:^|\/)menue((?:\/[a-z]+){0,2})$/.exec(location.pathname.slice(BASE.length)); return m ? m[1].split("/").filter(Boolean) : []; };
function menuStep(sub) {   // eine Ebene tiefer (eigene Adresse); false, wenn hier keine Unterseiten-Adressen gehen
  const b = menuBase(); if (!readMenu() || !MENU_SUBS.test(b.slice(BASE.length).replace(/\/$/, ""))) return false;
  const parts = [...menuParts(), sub];
  history.pushState({ ...(history.state || {}), ctx: true, mdepth: parts.length + 1 }, "", `${b}${b.endsWith("/") ? "" : "/"}${MENU}/${parts.join("/")}`);
  return true;
}
const ROWM_CATS = {
  ordnen: ["folder_open", "Startseite & Listen"],
  zusammen: ["call_merge", "Zusammenführen"],
};
function rowMenu(c, cat = "") {
  closeMenu();
  ROWM = { c };
  const on = PINS.some((p) => p.id === c.id), own = ownChat(c.id), ida = isIda(c.id), d = document.createElement("div");
  const b = (p, icon, t, small = "", cls = "") => `<button data-p="${p}"${cls ? ` class="${cls}"` : ""}><span class="ms">${icon}</span><span class="rmt">${t}${small ? `<small>${esc(small)}</small>` : ""}</span></button>`;
  const go = (k, small) => `<button data-c="${k}"><span class="ms">${ROWM_CATS[k][0]}</span><span class="rmt">${ROWM_CATS[k][1]}${small ? `<small>${esc(small)}</small>` : ""}</span><span class="ms rmchev">chevron_right</span></button>`;
  const lists = ORG.labels.filter((l) => inLabel(l, c)).map((l) => l.name).join(", ");
  const canMerge = !ida && !isKept(c.id);
  let body;
  if (cat === "ordnen") body = `
    ${b("vis", visOf(c) ? "visibility_off" : "visibility", "Auf der Startseite", VIS_TEXT[visOf(c)])}
    ${b("lists", "label", "Listen", lists || "In keiner Liste")}
    ${b("pv", pvChat(c.id) ? "visibility_off" : "visibility", "Privat-Modus", pvChatText(c.id))}`;
  else if (cat === "zusammen") body = `
    ${canMerge ? b("merge", "call_merge", "Mit anderem Chat zusammenführen") : ""}
    ${c.merged ? b("gset", "tune", "Name, Profilbild, Standard") : ""}
    ${c.merged ? b("unone", "link_off", "Einen Chat herausnehmen") : ""}
    ${c.merged ? b("split", "call_split", "Zusammenführung aufheben", "", "danger") : ""}`;
  else body = `
    <div class="rmq">
      <button data-p="pin"><span class="ms">push_pin</span>${on ? "Lösen" : "Anpinnen"}</button>
      <button data-p="mute"><span class="ms">${isMuted(c.id) ? "notifications" : "notifications_off"}</span>${isMuted(c.id) ? "Ton an" : "Stumm"}</button>
      ${left(c) ? '<button data-p="read"><span class="ms">done_all</span>Gelesen</button>' : !own ? '<button data-p="unread"><span class="ms">mark_chat_unread</span>Ungelesen</button>' : ""}
      ${!own ? `<button data-p="arch"><span class="ms">${S.f === "archive" ? "unarchive" : "archive"}</span>${S.f === "archive" ? "Zurückholen" : "Archivieren"}</button>` : ""}
    </div>
    ${!own ? `<div class="rmq rmfl">${["later", "wait"].map((k) => `<button data-p="${k}" class="${flagOf(c)?.kind === k ? "on" : ""}"><span class="ms">${FLAG[k][0]}</span>${FLAG[k][1]}</button>`).join("")}</div>` : ""}
    ${!ida ? b("rename", "edit", "Namen ändern") : ""}
    ${go("ordnen", [VIS_TEXT[visOf(c)], lists, pvChat(c.id) && "Privat"].filter(Boolean).join(" · "))}
    ${canMerge || c.merged ? go("zusammen", c.merged ? c.merged.map((x) => netName(x.network)).join(" · ") : "") : ""}
    ${!own || isKept(c.id) ? '<div class="rmsep"></div>' : ""}
    ${!own ? b("del", "delete", "Chat löschen", "", "danger") : ""}
    ${isKept(c.id) ? b("kdel", "delete_forever", "Sicherung löschen", "", "danger") : ""}`;
  d.className = "ctx"; d.id = "ctx"; d.dataset.rowm = cat || "-";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet rowm">
    <div class="rmh">${cat ? '<button class="icon-btn" data-c="" aria-label="Zurück"><span class="ms">arrow_back</span></button>' : `<span class="rmav">${avatar(clean(c.title || "Chat"), c.av || c.id)}</span>`}
      <span class="rmn"><b>${esc(cat ? ROWM_CATS[cat][1] : clean(c.title || "Chat"))}</b>${cat ? `<small>${esc(clean(c.title || "Chat"))}</small>` : c.merged ? `<small>${esc(c.merged.map((x) => netName(x.network)).join(" · "))}</small>` : ""}</span></div>
    ${body}</div>`;
  d.addEventListener("click", (e) => {
    const k = e.target.closest("[data-c]");
    if (k) {
      if (k.dataset.c === "") return history.state?.ctx && menuParts().length ? history.back() : rowMenu(c);
      menuStep(k.dataset.c); return rowMenu(c, k.dataset.c);
    }
    const p = e.target.closest("[data-p]")?.dataset.p;
    if (!p && !e.target.closest(".ctx-back")) return;
    closeMenu();
    // Blätter, die aus dem Menü kommen, liegen eine Ebene tiefer: Zurück führt wieder ins Menü
    const sub = (fn) => { menuStep(p) ? (ROWM = { c, cat }) : (ROWM = null); fn(); };
    if (p === "vis") return sub(() => visMenu(c));
    if (p === "pv") return sub(() => pvChatMenu(c));
    if (p === "lists") return sub(() => labelPick(c));
    if (p === "mute") return sub(() => muteMenu(c));
    if (p === "merge") return sub(() => chatPick({ title: "Zusammenführen mit …", verb: "Zusammenführen", multi: true, from: c, skip: new Set(["ida", ...(c.merged || [c]).map((x) => x.id)]) }, (to) => doMerge(c, to)));
    if (p === "split") return sub(() => unMerge(grpOf(c.id)));
    if (p === "unone") return sub(() => unMergeOne(c));
    if (p === "gset") return sub(() => groupSettings(c));
    ROWM = null;
    if (p === "later" || p === "wait") return setFlag(c, flagOf(c)?.kind === p ? "" : p);
    if (p === "arch") return archiveChat(c, S.f !== "archive");
    if (p === "del") return deleteChat(c);
    if (p === "kdel") return deleteKept(keptOf(c.id) || c);
    if (p === "pin") togglePin(c);
    if (p === "read") markRead(c);
    if (p === "unread") markUnread(c);
    if (p === "rename") renameSheet(c);
  });
  document.body.append(d);
}
const rowChat = (id) => { const g = MERGES.find((x) => x.id === id); return g ? grpRow(g) : known(id); };
let rowT, rowHeld = false;
$("#list").addEventListener("pointerdown", (e) => {
  const r = e.target.closest(".row, .ptile"); rowHeld = false;
  if (!r || e.pointerType === "mouse") return;
  const x = e.clientX, y = e.clientY;
  const stop = () => { clearTimeout(rowT); removeEventListener("pointermove", mv); removeEventListener("pointerup", stop); removeEventListener("pointercancel", stop); };
  const mv = (m) => { if (Math.abs(m.clientX - x) > 10 || Math.abs(m.clientY - y) > 10) stop(); };
  addEventListener("pointermove", mv); addEventListener("pointerup", stop); addEventListener("pointercancel", stop);
  rowT = setTimeout(() => { stop(); const c = !isComm(r.dataset.id) && rowChat(r.dataset.id); if (c) { rowHeld = true; navigator.vibrate?.(10); rowMenu(c); } }, 480);
});
// Zeile waagerecht wischen (nur Finger): nach rechts = „Später antworten“, nach links = „Warte auf Antwort“, ab gut einem Viertel der Breite.
// Hinter der Zeile erscheint Farbe und Symbol; ab der Schwelle rastet es (kurzes Vibrieren). Senkrecht bleibt Scrollen, der Rand bleibt
// für die Zurück-Geste des Handys frei. Während des Wischens wartet drawList, sonst tauschte eine Live-Meldung die Zeile unter dem Finger aus.
$("#list").addEventListener("pointerdown", (e) => {
  const r = e.target.closest(".row");
  if (!r || e.pointerType === "mouse" || !e.isPrimary || SWP || S.q || isComm(r.dataset.id) || ownChat(r.dataset.id)) return;
  if (e.clientX < 24 || e.clientX > innerWidth - 24) return;
  const x0 = e.clientX, y0 = e.clientY, W = r.offsetWidth, LIM = Math.min(120, W * .28);
  let dx = 0, past = false;
  const own = rowChat(r.dataset.id), kind = own && flagOf(own)?.kind;
  const sw = { on: false, redraw: false }; SWP = sw;
  const off = () => { removeEventListener("pointermove", mv); removeEventListener("pointerup", up); removeEventListener("pointercancel", cancel); };
  const done = () => { off(); if (SWP === sw) SWP = null; if (sw.redraw) drawList(); };
  const settle = (then) => {
    r.classList.add("swend"); r.style.setProperty("--dx", "0px"); r.style.setProperty("--sa", "0");
    setTimeout(() => { r.classList.remove("swp", "swr", "swl", "swend", "past"); r.style.removeProperty("--dx"); r.style.removeProperty("--sa"); delete r.dataset.swt; done(); then?.(); }, 200);
  };
  const mv = (m) => {
    if (m.pointerId !== e.pointerId) return;
    const ddx = m.clientX - x0, ddy = m.clientY - y0;
    if (!sw.on) {
      if (Math.abs(ddy) > 10 && Math.abs(ddy) > Math.abs(ddx)) { off(); if (SWP === sw) SWP = null; return; }   // senkrecht: scrollen
      if (Math.abs(ddx) < 14 || Math.abs(ddx) < Math.abs(ddy) * 1.5) return;
      sw.on = true; clearTimeout(rowT); rowHeld = true; r.classList.add("swp");   // langes Drücken und das Öffnen beim Loslassen fallen weg
    }
    dx = Math.max(-W * .6, Math.min(W * .6, ddx));
    r.classList.toggle("swr", dx > 0); r.classList.toggle("swl", dx < 0);
    r.style.setProperty("--dx", `${dx}px`);
    // Text neben dem Symbol: erscheint, sobald zwischen Rand und Profilbild Platz ist. Steht der Chat schon auf der Liste, nimmt Wischen ihn herunter.
    const k = dx > 0 ? "later" : "wait";
    r.dataset.swt = kind === k ? "Von Liste\nnehmen" : FLAG[k][1].replace(/ (?=\S+$)/, "\n");
    r.style.setProperty("--sa", Math.max(0, Math.min(1, (Math.abs(dx) - 88) / 22)).toFixed(2));
    const p = Math.abs(dx) >= LIM; if (p !== past) { past = p; r.classList.toggle("past", p); if (p) navigator.vibrate?.(8); }
  };
  const up = (m) => {
    if (m.pointerId !== e.pointerId) return;
    if (!sw.on) { off(); if (SWP === sw) SWP = null; return; }
    const c = past && rowChat(r.dataset.id), k = dx > 0 ? "later" : "wait";
    settle(c ? () => setFlag(c, flagOf(c)?.kind === k ? "" : k) : null);
  };
  const cancel = (m) => { if (m.pointerId !== e.pointerId) return; if (sw.on) settle(); else { off(); if (SWP === sw) SWP = null; } };
  addEventListener("pointermove", mv); addEventListener("pointerup", up); addEventListener("pointercancel", cancel);
});
$("#list").addEventListener("contextmenu", (e) => {
  const r = e.target.closest(".row, .ptile"); if (!r) return;
  e.preventDefault();
  const c = rowChat(r.dataset.id); if (c && !$("#ctx")) rowMenu(c);
});
function lastLine(c) {   // "Du: …" / in Gruppen "Name: …" / sonst nur der Text; ohne Text ein Hinweis aufs Netzwerk
  const dt = c.id !== S.id && draftOf(c.id);   // Entwurf (wie bei WhatsApp), außer im gerade offenen Chat
  if (dt) return `<b class="drft">Entwurf: </b>${esc(clean(dt).replace(/\s+/g, " ").slice(0, 120))}`;
  const l = c.last;
  if (!l) return `<i>${esc(c.merged ? c.merged.map((x) => netName(x.network)).join(" · ") : netName(c.network))}</i>`;
  if (!l.text && l.kind === "reaction") {   // „Du hast auf „Hi“ mit 👍 reagiert“
    const to = l.to ? ` auf „${esc(clean(l.to))}“` : "", emo = l.emoji ? ` mit ${esc(l.emoji)}` : "";
    const nm = l.sender || (c.type === "group" ? "" : clean(nameOf(c.id) || c.title).replace(/^[!\s]+/, "").split(" ")[0]);   // Einzelchat: Vorname statt „Hat“
    const who = l.mine ? "Du hast" : nm ? `${esc(clean(nm))} hat` : "Hat";
    return `<i>${who}${to}${emo} reagiert</i>`;
  }
  const who = l.mine ? "Du: " : l.sender ? `${clean(l.sender)}: ` : "";
  return `${who ? `<b>${esc(who)}</b>` : ""}${l.text ? esc(clean(callText(l.text))) : `<i>${esc(l.kind || "Anhang")}</i>`}`;
}
// früh nachladen (gut eine Bildschirmhöhe vor dem Ende), damit beim Scrollen nichts ruckt oder wartet
const moreObs = new IntersectionObserver((es) => { if (es.some((x) => x.isIntersecting)) { moreObs.disconnect(); loadChats({ more: true }); } }, { root: $("#list"), rootMargin: "0px 0px 1200px 0px" });
let SHOWN = new Set();   // Zeilen der Liste beim letzten Zeichnen (für das Einblenden neu nachgeladener)
// Liste neu zeichnen, ohne dass sie springt: drawList läuft oft (online/offline, „schreibt …“, neue Nachricht, Storys). Gleiches wird nicht
// angefasst; bleibt die Reihenfolge, werden nur die geänderten Zeilen ersetzt. Sonst (Chat rückt nach oben, Karte oben kommt/geht, nächste Seite)
// bleibt die Stelle, die man gerade sieht, stehen – gemessen an mehreren Zeilen, gewählt wird die Verschiebung, die die meisten teilen.
function listHtml(L, html) {
  if (L._html === html && L.firstChild === L._first) return;
  const t = document.createElement("template"); t.innerHTML = html;
  const nu = [...t.content.children], old = [...L.children];
  const key = (el) => el.dataset.id ? `r${el.dataset.id}` : el.id ? `#${el.id}` : el.className;
  if (L._html !== undefined && L.firstChild === L._first && old.length === nu.length && old.every((o, i) => key(o) === key(nu[i]))) {
    old.forEach((o, i) => { const src = nu[i].outerHTML; if (o._src !== src) { nu[i]._src = src; o.replaceWith(nu[i]); } });
  } else {
    // gemessen mit offsetTop: unabhängig von Animationen und vom Eindrücken (transform) einer Zeile
    const y = (el) => el.offsetTop - (el.offsetParent === L ? 0 : L.offsetTop);
    const st = L.scrollTop, at = st > 0 ? [...L.children].filter((el) => el.dataset.id && y(el) + el.offsetHeight > st).slice(0, 6).map((el) => [el.dataset.id, y(el)]) : [];
    // Ganz oben und dieselbe Ansicht: Rückt ein Chat hoch, gleiten die Zeilen an ihren neuen Platz
    const ctx = `${S.f}|${S.q}`, H = L.clientHeight, glide = st === 0 && H && L._ctx === ctx && L.firstChild === L._first && !S.q && !document.documentElement.classList.contains("vt-run");
    const from = glide ? new Map(old.filter((el) => el.dataset.id).map((el) => [el.dataset.id, y(el)])) : null;
    for (const el of nu) el._src = el.outerHTML;
    L.replaceChildren(...nu);
    if (from) {
      const mv = []; for (const el of nu) { const y0 = from.get(el.dataset.id), y1 = y(el); if (y1 > H) break; if (y0 !== undefined && y0 !== y1) mv.push([el, Math.min(y0, H) - y1]); }
      for (const [el, d] of mv) ani(el, [{ transform: `translateY(${d}px)` }, { transform: "none" }], 280);
    }
    L.scrollTop = st;   // beim Austauschen ist die Liste kurz leer – der Browser setzt die Position dabei zurück
    if (at.length) {   // nur verschieben, wenn sich mehr als die Hälfte der gemessenen Zeilen einig ist
      const n = new Map(), by = new Map([...L.children].filter((el) => el.dataset.id).map((el) => [el.dataset.id, el]));
      for (const [id, y0] of at) { const el = by.get(id); if (el) { const d = y(el) - y0; n.set(d, (n.get(d) || 0) + 1); } }
      const best = [...n].sort((a, b) => b[1] - a[1])[0];
      if (best && best[0] && best[1] * 2 > at.length) L.scrollTop += best[0];
    }
  }
  L._html = html; L._first = L.firstChild; L._ctx = `${S.f}|${S.q}`;
}
function drawList() {
  if (SWP?.on) { SWP.redraw = true; return; }   // eine Zeile wird gerade gewischt: nicht unter dem Finger austauschen
  autoTimer();
  if (S.f === "igst" && !S.q) return drawIgList();
  if (S.f === "bday") return drawBdayList();
  const pinIds = new Set(PINS.map((p) => p.id)), showPins = S.f === "all" && !S.q;
  const pinned = showPins ? collapse(PINS.map((p) => { const c = known(p.id); return c ? { ...c, pinned: true } : p; })) : [];
  const pinGrp = new Set(pinned.map((c) => c.id));
  const raw = S.q ? [...S.chats, ...(IDA ? [IDA] : []), ...UNTIS.items, ...UNTIS.teachers.filter((t) => !UNTIS.items.some((x) => x.id === t.id)).filter((c) => norm(`${c.title} ${nameOf(c.id)}`).includes(norm(S.q))), ...keptRows().filter((c) => norm(`${c.title} ${nameOf(c.id)} ${nameOf(c.orig || "")}`).includes(norm(S.q)))]
    : S.f === "archive" ? S.chats : [...S.chats, ...extraRows().filter((x) => !S.chats.some((c) => c.id === x.id))];
  const all0 = collapse(showPins ? raw.filter((c) => !pinIds.has(c.id)) : raw).filter((c) => !pinGrp.has(c.id));
  const all = S.q || S.f === "hidden" ? all0 : commCollapse(all0);   // Suche und „Ausgeblendet“ zeigen die Gruppen einzeln
  const qr = S.q ? qRanker(S.q) : null;
  // Nachladen: Chats älter als das, was Beeper bisher geliefert hat (S.edge), warten auf die nächste Seite – sonst tauchen neue mitten in
  // der Liste auf (Snapchat nur mit Snaps und Chats mit gelöschter letzter Nachricht stehen weiter unten, als Beeper sie liefert)
  const cut = !S.q && S.next && S.edge && (S.f === "all" || S.f === "archive") ? S.edge : "";
  const rest = (S.f === "unread" && !S.q ? all.filter(left) : all.filter(shown)).filter((c) => !cut || (c.at || "") >= cut || c.id === S.id).sort((a, b) => qr ? qr(a) - qr(b) || (b.at || "").localeCompare(a.at || "") : (S.f === "snap" && snapNew(b) - snapNew(a)) || (S.f === "wast" && waOrd(a) - waOrd(b)) || (b.at || "").localeCompare(a.at || ""));
  // Listen und „Ausgeblendet“: Chats, die (noch) nicht geladen sind, kommen aus dem Gemerkten dazu
  const lb = labelOf(), fl = S.f === "later" || S.f === "wait";
  if (!S.q && (lb || fl || S.f === "hidden")) {
    const have = new Set(all.flatMap((c) => [c.id, ...(c.merged || []).map((m) => m.id)]));
    const want = lb ? lb.chats : fl ? FLAGS.filter((x) => x.kind === S.f) : ORG.chats.filter((x) => x.mode === "new" || x.mode === "hidden");
    for (const x of want) if (!have.has(x.id)) { const c = rowChat(grpOf(x.id)?.id || x.id) || withName({ id: x.id, title: x.title, network: x.network, unread: 0 }); if (!rest.some((r) => r.id === c.id)) rest.push(c); }
  }
  if (!S.q && S.f === "snap") {   // Snapchat-Chats, die weiter unten (nicht geladen) liegen, kommen aus dem Verzeichnis dazu – hinten, weil älter
    const have = new Set(rest.flatMap((c) => [c.id, ...(c.merged || []).map((m) => m.id)]));
    for (const x of DIR.values()) if (snapNet(x) && !have.has(x.id)) { const c = rowChat(grpOf(x.id)?.id || x.id); if (c && !have.has(c.id)) { have.add(c.id); rest.push(c); } }
  }
  if (!S.q && S.f === "wast") {   // Status-Chats, die (noch) nicht geladen sind (ältere Chats), kommen aus der Liste des Dienstes dazu
    const have = new Set(rest.flatMap((c) => [c.id, ...(c.merged || []).map((m) => m.id)]));
    for (const x of WA_CHATS.values()) if (!have.has(x.id)) {
      const c = rowChat(grpOf(x.id)?.id || x.id) || withName({ id: x.id, title: x.title || "WhatsApp-Kontakt", network: x.network || "whatsapp", type: "single", unread: 0 });
      if (c && !have.has(c.id)) { have.add(c.id); rest.push(c); }
    }
    rest.sort((a, b) => waOrd(a) - waOrd(b));
  }
  if (!S.q && (S.f === "all" || S.f === "wait")) {   // angekommene Antworten ganz oben, damit sie nicht zwischen anderen Chats untergehen
    const top = rest.filter(answered); if (top.length) { const t = new Set(top); rest.splice(0, rest.length, ...top, ...rest.filter((c) => !t.has(c))); }
  }
  if (!S.q) flagSweep(rest);
  // Zähler (Titel, App-Symbol): ausgeblendete Chats zählen nicht mit
  const n = [...pinned, ...collapse([...S.chats, ...extraRows()].filter((c) => !pinIds.has(c.id))).filter((c) => visOf(c) !== "hidden")].reduce((a, c) => a + left(c), 0);
  document.title = n ? `(${n}) Chats` : "Chats";
  const ib = $("#idabtn"); if (ib) ib.classList.toggle("unread", !!(IDA && left(IDA)));
  if (navigator.setAppBadge) (n ? navigator.setAppBadge(n) : navigator.clearAppBadge()).catch(() => {});
  fbtnState();
  if (!rest.length && !pinned.length && !S.next) {
    const [ic, t] = S.q ? ["search_off", S.busyQ ? "Suche …" : "Nichts gefunden."] : lb ? ["label", `Noch niemand in „${esc(lb.name)}“. Chat lange drücken → Listen.`]
      : S.f === "hidden" ? ["visibility", "Nichts ausgeblendet."] : S.f === "unread" ? ["done_all", "Alles gelesen."] : S.f === "open" ? ["mark_chat_read", "Alles beantwortet."] : S.f === "later" ? ["bookmark", "Nichts für später. Chat auf der Startseite nach rechts wischen."] : S.f === "wait" ? ["hourglass_top", "Du wartest auf nichts. Chat auf der Startseite nach links wischen."] : S.f === "snap" ? ["photo_camera", "Keine Snapchat-Chats."] : S.f === "wast" ? ["motion_photos_on", WA.state && WA.state !== "verbunden" ? "WhatsApp ist nicht verbunden (Einstellungen → Konten & Dienste)." : "Gerade hat niemand einen Status."] : ["forum", "Keine Chats."];
    $("#list").innerHTML = `<div class="empty"><span class="ms">${ic}</span>${t}</div>`; return;
  }
  const row = (c, pin) => `<div class="row ${left(c) ? "unread" : ""} ${c.id === S.id ? "sel" : ""} ${answered(c) ? "answ" : ""}" data-id="${esc(c.id)}">
      ${igRing(c, pickAv(c))}<div class="rmain"><div class="rtop"><span class="rtn"><span class="rtitle">${esc(clean(c.title))}</span>${waTag(waPres(c))}</span><span class="rtime">${when(c.at)}</span></div>
      <div class="rsub"><span class="last${waTyping(c) ? " watype" : ""}">${waTyping(c) ? waTypeLine(waTyping(c)) : lastLine(c)}</span>${flagMark(c)}${schedPending(c.id) ? '<span class="ms sch" title="Geplante Nachricht">schedule_send</span>' : ""}${isMuted(c.id) ? '<span class="ms mute">notifications_off</span>' : ""}${pin ? '<span class="ms pin">push_pin</span>' : ""}${left(c) ? `<span class="cnt">${c.unread}</span>` : c.snaps && !(c.id in seen && (c.at || "") <= seen[c.id]) ? `<span class="snapchip" title="Neue Snaps (ohne Meldung)"><span class="ms">photo_camera</span>${c.snaps > 1 ? c.snaps : ""}</span>` : ""}</div></div></div>`;
  // Angepinnte Chats: große runde Bilder nebeneinander ganz oben (wie in Beeper), darunter die übrige Liste
  const tile = (c) => `<button type="button" class="ptile ${left(c) ? "unread" : ""} ${c.id === S.id ? "sel" : ""}" data-id="${esc(c.id)}">
      <span class="pav">${igRing(c, pickAv(c))}${left(c) ? `<span class="cnt">${c.unread}</span>` : ""}${bdayDays(bdayOf(c), 0).length ? '<span class="bdcake" title="Hat heute Geburtstag"><span class="ms">cake</span></span>' : ""}</span>
      <span class="pname"><span>${esc(clean(c.title))}</span>${isMuted(c.id) ? '<span class="ms">notifications_off</span>' : ""}</span></button>`;
  const tiles = showPins ? [...pinned, ...bdayTiles(pinned)] : pinned;   // heute Geburtstag: zusätzlich oben, bleibt aber auch in der Liste
  listHtml($("#list"), (tiles.length ? `<div class="pins">${tiles.map(tile).join("")}</div>` : "") + (showPins ? codeCard() : "") + rest.map((c, i) => (qr && i && qr(c) === 4 && qr(rest[i - 1]) < 4 ? '<div class="qsep">Weitere Treffer</div>' : "") + row(c, false)).join("")
    + (S.q && S.busyQ ? '<div class="more" id="qbusy"><span class="ms">refresh</span></div>' : "")
    + (S.next ? '<button class="more" id="more" aria-label="Mehr laden"><span class="ms">refresh</span></button>' : ""));
  SHOWN = new Set(rest.map((c) => c.id));
  moreObs.disconnect(); if ($("#more")) moreObs.observe($("#more"));   // kommt das Ende in Sicht, lädt die nächste Seite von selbst
  pvReapply();
  if (S.id && $(".chead")) refreshReadBar();
}
$("#list").addEventListener("click", (e) => {
  if (e.target.closest("#more")) return loadChats({ more: true });
  const bdav = e.target.closest(".bdav .av"); if (bdav && avatarBig(bdav)) return;
  const bdc = e.target.closest("[data-bchat]"); if (bdc) return go(bdc.dataset.bchat);
  const igc = e.target.closest("[data-igchat]"); if (igc) return go(igc.dataset.igchat);
  const igt = e.target.closest("[data-igt]"); if (igt) return igtView(igt.dataset.igt, igt);
  const lc = e.target.closest(".lcode");
  if (lc) {
    const a = e.target.closest("[data-a]")?.dataset.a;
    if (a === "lcoff") { LCODE_OFF.add(e.target.closest("[data-k]").dataset.k); lcodeI = 0; lc.classList.add("gone"); setTimeout(drawList, 260); return; }
    if (a === "lcnext") { lcodeI++; return drawList(); }
    if (a === "lcopen") return go(e.target.closest("[data-id]").dataset.id);
    // Rückmeldung am Knopf: drückt sich ein, federt zurück, eine Welle läuft raus, das Symbol wird kurz zum Haken
    const ic = lc.querySelector(".lccp .ms");
    lc.classList.remove("ok"); void lc.offsetWidth; lc.classList.add("ok");
    if (ic) ic.textContent = "check";
    clearTimeout(lc._ok); lc._ok = setTimeout(() => { lc.classList.remove("ok"); if (ic) ic.textContent = "content_copy"; }, 1400);
    return copyText(lc.dataset.v);
  }
  if (rowHeld) { rowHeld = false; return; }
  const ring = e.target.closest(".row .igring"); if (ring) return (ring.classList.contains("waring") ? waView : storyView)(ring.closest(".row").dataset.id);
  const av = e.target.closest(".row .av"); if (av && avatarBig(av)) return;
  const r = e.target.closest(".row, .ptile");
  if (!r) return;
  if (isComm(r.dataset.id)) return commSheet(r.dataset.id);
  go(r.dataset.id);
});
$("#list").addEventListener("keydown", (e) => {
  if (e.key !== "Enter" && e.key !== " ") return;
  const bdc = e.target.closest("[data-bchat]");
  if (bdc) { e.preventDefault(); go(bdc.dataset.bchat); }
});
// Filter (Alle / Ungelesen / Unbeantwortet / Ausgeblendet / Archiv / eigene Listen) hinter dem Filter-Knopf links in der Leiste unten; das Menü klappt nach oben auf
const FILTERS = [["all", "forum", "Alle"], ["unread", "mark_chat_unread", "Ungelesen"], ["open", "reply", "Unbeantwortet"], ["later", "bookmark", "Später antworten"], ["wait", "hourglass_top", "Warte auf Antwort"], ["snap", "photo_camera", "Snapchat"], ["wast", "motion_photos_on", "Status"], ["igst", "auto_stories", "Instagram"], ["bday", "cake", "Geburtstage"], ["hidden", "visibility_off", "Ausgeblendet"], ["archive", "archive", "Archiv"]];
const filters = () => [...FILTERS, ...ORG.labels.map((l) => [`l:${l.id}`, "label", l.name])];
// Ausgangsliste für Zähler im Filter-Menü: auch im Archiv oder in der Suche gilt die normale Hauptliste (S.primary)
function filterBase() {
  const main = !S.q && S.f !== "archive" && (S.full || S.f !== "unread") ? S.chats : (S.primary || []);
  const src = !S.q && S.f === "unread" && !S.full ? [...S.chats, ...main.filter((c) => !S.chats.some((x) => x.id === c.id))] : main;
  const ids = new Set(src.map((c) => c.id));
  const pins = PINS.map((p) => known(p.id) || p).filter((c) => c && !ids.has(c.id));
  for (const c of pins) ids.add(c.id);
  const extra = extraRows().filter((c) => !ids.has(c.id));
  return commCollapse(collapse([...src, ...pins, ...extra]));
}
const waUnseenCount = () => [...WA_CHATS.values()].filter((x) => { const it = WA_INFO.get(x.id)?.items; return it ? !it.every((s) => s.seen) : !x.seen; }).length;
const igUnseenCount = () => IG_TRAY.enabled ? (IG_TRAY.items || []).filter((it) => igtLive(it) && !igtSeen(it)).length : 0;
function filterCounts() {
  const base = filterBase(), byId = new Map();
  for (const c of base) { byId.set(c.id, c); for (const m of c.merged || []) byId.set(m.id, c); }
  const out = new Map(), put = (k, n, cls = "") => { if (n > 0) out.set(k, { n, cls }); };
  put("unread", base.filter(left).length);
  put("open", base.filter(unanswered).length);
  const flagCount = (kind) => {
    const seenIds = new Set();
    for (const f of FLAGS) {
      if (f.kind !== kind) continue;
      const c = byId.get(f.id);
      if (kind === "later" && c && flagAfter(c, f)?.mine) continue;
      seenIds.add(c?.id || grpOf(f.id)?.id || f.id);
    }
    return seenIds.size;
  };
  put("later", flagCount("later"));
  const waitN = flagCount("wait"), waitAns = base.filter(answered).length;
  put("wait", waitN, waitAns > 0 ? "" : "muted");
  put("snap", base.filter((c) => isSnapChat(c) && snapNew(c)).length, "snap");
  put("wast", waUnseenCount(), "wast");
  put("igst", igUnseenCount(), "igst");
  const bdToday = bdayTodayCount(), bdSoon = bdaySoonCount();
  if (bdToday > 0) put("bday", bdToday, "bday now");
  else if (bdSoon > 0) put("bday", bdSoon, "bday");
  for (const l of ORG.labels) put(`l:${l.id}`, base.filter((c) => inLabel(l, c) && left(c)).length);
  return out;
}
// Punkt am Filter-Knopf: jemand hat eine Story (Instagram), einen Status (WhatsApp), Geburtstag heute oder auf „Warte auf Antwort“ geantwortet
const storyNew = (f) => f === "wait" ? filterBase().some(answered) : f === "igst" ? igUnseenCount() > 0 : f === "wast" ? waUnseenCount() > 0 : f === "bday" && bdayTodayCount() > 0;
// Snapchat, Status, Instagram und Geburtstage stehen nicht im Filter-Menü, sondern im Menü-Knopf daneben (mmenuHtml)
const MENU_F = new Set(["snap", "wast", "igst", "bday"]);
function fbtnHtml() {
  const counts = filterCounts();
  const badge = (f) => { const b = counts.get(f); return b ? `<span class="fcnt${b.cls ? ` ${b.cls}` : ""}" aria-label="${b.n}">${b.n > 99 ? "99+" : b.n}</span>` : ""; };
  return ([f, ic, t]) => `<button data-f="${esc(f)}" class="${S.f === f ? "on" : ""}"><span class="ms">${ic}</span><span class="fl">${esc(t)}</span>${badge(f)}${S.f === f ? '<span class="ms tick">check</span>' : ""}</button>`;
}
function fmenuHtml() {
  const fs = filters().filter((x) => !MENU_F.has(x[0])), btn = fbtnHtml(), n = FILTERS.length - MENU_F.size;
  return `${fs.slice(0, n).map(btn).join("")}${fs.length > n ? `<div class="fsep"></div>${fs.slice(n).map(btn).join("")}` : ""}`;
}
function mmenuHtml() {
  const btn = fbtnHtml(), n = ORG.labels.length;
  return `${FILTERS.filter((x) => MENU_F.has(x[0])).map(btn).join("")}<div class="fsep"></div>
    <button data-m="new" role="menuitem"><span class="ms">new_label</span><span class="fl">Neue Liste …</span></button>
    ${n ? `<button data-m="labels" role="menuitem"><span class="ms">label</span><span class="fl">Listen verwalten</span><span class="fcnt muted">${n}</span></button>` : ""}
    <div class="fsep"></div>
    <button data-m="sett" role="menuitem"><span class="ms">settings</span><span class="fl">Einstellungen</span></button>`;
}
function fbtnState() {
  const b = $("#fbtn"), m = $("#setbtn"); if (!b) return;
  const f = filters().find((x) => x[0] === S.f), inM = MENU_F.has(S.f), neu = storyNew("wait"), mneu = storyNew("igst") || storyNew("wast") || storyNew("bday");
  b.classList.toggle("on", S.f !== "all" && !inM); b.classList.toggle("neu", neu);
  b.setAttribute("aria-label", `Filter: ${f && !inM ? f[2] : "Alle"}${neu ? " (Neues)" : ""}`);
  if (m) { m.classList.toggle("on", inM); m.classList.toggle("neu", mneu); m.setAttribute("aria-label", `Menü${inM ? `: ${f[2]}` : ""}${mneu ? " (Neues)" : ""}`); }
  const fm = $("#ctx .fmenu:not(.mmenu)"); if (fm) { const h = fmenuHtml(); if (fm.innerHTML !== h) fm.innerHTML = h; }
  const mm = $("#ctx .mmenu"); if (mm) { const h = mmenuHtml(); if (mm.innerHTML !== h) mm.innerHTML = h; }
}
function setFilter(f, push = true) {
  if (f === S.f) return;
  const wasLsrch = document.body.classList.contains("lsrch");
  if (wasLsrch) {
    clearTimeout(qT); $("#tools").hidden = true; document.body.classList.remove("lsrch"); $("#sbtn").classList.remove("on");
    $("#q").blur(); $("#q").value = ""; S.q = ""; S.busyQ = false;
    if (S.f !== "bday" && S.primary.length) S.chats = S.primary;
  }
  if (push && (onListUrl() || wasLsrch)) pushView({ ...(history.state || {}), filt: true }, "", f === "all" ? BASE : `${BASE}filter/${encodeURIComponent(f)}`);
  // Listen und „Ausgeblendet“ brauchen dieselbe Liste wie „Alle“ – dann nicht neu laden, nur anders filtern
  // „Ungelesen“ ebenso: die Zahlen stehen schon in der geladenen Liste, also sofort filtern; im Hintergrund holt der Dienst ungelesene Chats
  // dazu, die weiter unten (nicht geladen) liegen, und mischt sie ein – die volle Liste bleibt dabei erhalten (S.full)
  const same = (x) => x === "all" || x === "open" || x === "later" || x === "wait" || x === "hidden" || x === "snap" || x === "wast" || x === "igst" || x === "bday" || x.startsWith("l:") || (x === "unread" && S.full);
  const reuse = (same(f) && same(S.f) && S.chats.length) || f === "bday";
  S.f = f; fbtnState();
  if (f === "wast") waChats();
  if (f === "igst" || f === "all") igTrayLoad();
  if (f === "bday" && (!bdayLoaded || Date.now() - bdayT > 300e3)) loadBdays();
  if (reuse) { drawList(); listIn(); $("#list").scrollTop = 0; if (f === "unread") loadChats({ quiet: true, merge: true }); }
  else { S.chats = []; loadChats().then(() => { if (S.f === f && !S.q) listIn(); }); }
}
$("#fbtn").onclick = (e) => {
  e.preventDefault(); closeMenu();
  const r = e.currentTarget.getBoundingClientRect(), d = document.createElement("div");
  d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back clear"></div><div class="ctx-box fmenu" style="bottom:${innerHeight - r.top + 8}px;left:${Math.max(8, r.left)}px">${fmenuHtml()}</div>`;
  d.addEventListener("click", (ev) => {
    const f = ev.target.closest("[data-f]")?.dataset.f; closeMenu();
    if (f) setFilter(f);
  });
  document.body.append(d);
};
let qT;
$("#q").addEventListener("input", () => {
  clearTimeout(qT);
  const q = $("#q").value.trim();
  if (S.f === "bday") { S.q = q; drawBdayList(); $("#list").scrollTop = 0; return; }
  if (!q) { qT = setTimeout(restoreList, 120); return; }
  // Sofort: was das Gerät schon kennt (und frühere Antworten dieser Sitzung); Beeper sucht kurz danach im Hintergrund weiter
  S.q = q; S.next = null; S.busyQ = true; S.chats = SQ.get(`${S.f}|${q}`)?.items || localFind(q); drawList(); $("#list").scrollTop = 0;
  qT = setTimeout(() => loadChats({ quiet: true, keep: false }), 220);
});
// Chat-Suche: hinter dem Such-Knopf rechts unten, mit eigener Adresse (…/suche bzw. …/filter/bday/suche), damit die Zurück-Taste sie wieder schließt
const readLsrch = () => /^(?:filter\/[^/]+\/)?suche$/.test(location.pathname.slice(BASE.length));
function showLsrch(on) {
  const L = $("#list"), top = () => L.getBoundingClientRect().top + parseFloat(getComputedStyle(L).paddingTop), y = top();
  $("#q").placeholder = S.f === "bday" ? "Geburtstage suchen" : "Chats suchen";
  $("#tools").hidden = !on; document.body.classList.toggle("lsrch", on); $("#sbtn").classList.toggle("on", on);
  const dy = y - top(); if (dy && L.offsetHeight) ani(L, [{ transform: `translateY(${dy}px)` }, { transform: "none" }]);   // die Liste gleitet mit
  if (on) { $("#q").focus(); return; }
  clearTimeout(qT); $("#q").blur();
  if ($("#q").value || S.q) {
    $("#q").value = "";
    if (S.f === "bday") { S.q = ""; drawBdayList(); }
    else restoreList();
  }
}
$("#sbtn").onclick = () => { if (document.body.classList.contains("lsrch")) return $("#qback").click(); if (!readLsrch()) pushView({ lsrch: true }, "", S.f === "bday" ? `${BASE}filter/bday/suche` : `${BASE}suche`); showLsrch(true); };
$("#qback").onclick = () => { if (history.state?.lsrch) history.back(); else { history.replaceState(null, "", urlFor(null)); showLsrch(false); } };
$("#q").addEventListener("keydown", (e) => { if (e.key === "Escape") $("#qback").click(); });
// Menü-Knopf in der Leiste unten: Snapchat/Status/Instagram/Geburtstage, Listen anlegen/verwalten, ganz unten die Einstellungen (wie das Filter-Menü als Popup)
$("#setbtn").onclick = (e) => {
  e.preventDefault(); closeMenu();
  const r = e.currentTarget.getBoundingClientRect(), d = document.createElement("div");
  d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back clear"></div><div class="ctx-box fmenu mmenu" role="menu" style="bottom:${innerHeight - r.top + 8}px;left:${Math.max(8, r.left - 8)}px">${mmenuHtml()}</div>`;
  d.addEventListener("click", (ev) => {
    const f = ev.target.closest("[data-f]")?.dataset.f, m = ev.target.closest("[data-m]")?.dataset.m; closeMenu();
    if (f) return setFilter(f);
    if (m === "new") return labelNew();
    if (m === "labels") { openSett(); return settOpen("chats"); }
    if (m === "sett") openSett();
  });
  document.body.append(d);
};
if ($("#idabtn")) $("#idabtn").onclick = () => go("ida");

// ---------------- Nach unten ziehen lädt die Chats neu; danach tauchen die Zeilen schnell nacheinander auf ----------------
function listIn() {   // Auftritt der Liste: Zeile für Zeile, leicht versetzt
  const els = [...document.querySelectorAll("#list .ptile, #list .row, #list .bdcard, #list .bdp")].slice(0, 16);
  els.forEach((el, i) => { el.style.animationDelay = `${i * 28}ms`; el.classList.add("rin"); });
  setTimeout(() => els.forEach((el) => { el.classList.remove("rin"); el.style.animationDelay = ""; }), 16 * 28 + 400);
}
async function pullReload() {
  if (S.f === "bday") { await loadBdays(); drawList(); listIn(); return; }
  await Promise.all([loadChats({ quiet: true, keep: false }), loadPins()]);
  if (S.id) loadMsgs({ quiet: true });
  drawList(); listIn();
}
{
  const list = $("#list"), PULL = 72, MAX = 120;
  const ptr = document.createElement("div"); ptr.className = "ptr"; ptr.innerHTML = '<span class="ms">refresh</span>'; list.before(ptr);
  let y0 = null, x0 = 0, dy = 0, on = false, busy = false;
  const set = (v, anim) => {
    list.style.transition = ptr.style.transition = anim ? "transform .28s cubic-bezier(.2,0,0,1), opacity .2s" : "none";
    list.style.transform = v ? `translateY(${v}px)` : "";
    ptr.style.transform = `translateY(${v - 48}px) rotate(${v * 3}deg)`; ptr.style.opacity = Math.min(1, v / PULL);
    ptr.classList.toggle("go", v >= PULL);
  };
  list.addEventListener("touchstart", (e) => { y0 = !busy && e.touches.length === 1 && list.scrollTop <= 0 ? e.touches[0].clientY : null; x0 = e.touches[0].clientX; dy = 0; on = false; }, { passive: true });
  list.addEventListener("touchmove", (e) => {
    if (y0 === null) return;
    const d = e.touches[0].clientY - y0, dx = Math.abs(e.touches[0].clientX - x0);
    if (!on) { if (d < 10 || dx > d || list.scrollTop > 0) { if (d < -6 || dx > 14) y0 = null; return; } on = true; rowHeld = false; }
    dy = Math.min(MAX, (d - 10) * .5); set(Math.max(0, dy), false);
    if (dy >= PULL && !ptr.dataset.buzz) { ptr.dataset.buzz = "1"; buzz(8); } else if (dy < PULL) delete ptr.dataset.buzz;
  }, { passive: true });
  const end = async () => {
    if (y0 === null || !on) { y0 = null; return; }
    y0 = null; on = false; delete ptr.dataset.buzz;
    if (dy < PULL) return set(0, true);
    busy = true; set(56, true); ptr.classList.add("spin");
    try { await pullReload(); } finally { busy = false; ptr.classList.remove("spin"); set(0, true); }
  };
  list.addEventListener("touchend", end); list.addEventListener("touchcancel", end);
}

// ---------------- Unterhaltung ----------------
const cur = () => S.id && rowChat(S.id);
// In zusammengeführten Chats: zu welchem echten Chat gehört eine Nachricht, wie heißt sie dort, und wohin geht, was ich schreibe?
const cid = (m) => m?.chat || S.id, mid = (m) => m?.mid || m?.id;
function target() {
  const c = cur(); if (!c?.merged) return S.id;
  const ok = (id) => !!id && c.merged.some((x) => x.id === id) && !noReply(id);   // „nur mitlesen“ kommt nie in Frage
  if (ok(S.to)) return S.to;
  if (activeOnly() && ok(S.only)) return S.only;   // nur WhatsApp gezeigt → auch darüber schreiben
  const g = grpOf(c.id); if (ok(g?.send)) return g.send;
  const last = [...S.msgs].reverse().find((m) => ok(m.chat) && !m.mine) || [...S.msgs].reverse().find((m) => ok(m.chat));
  return last?.chat || (replyable(c)[0] || c.merged[0]).id;
}
const NET_NAME = { snapchat: "Snapchat", instagram: "Instagram", whatsapp: "WhatsApp", signal: "Signal", telegram: "Telegram", discord: "Discord", messenger: "Messenger",
  ida: "Ida", untis: "WebUntis", gmessages: "SMS", googlechat: "Google Chat", slack: "Slack", linkedin: "LinkedIn", x: "X", imessage: "iMessage" };
// „In App öffnen“: die echte App (WhatsApp, Instagram …), wenn möglich gleich im Chat bzw. Profil der Person.
// Am Handy als intent:// mit Paketname – das öffnet genau diese App (geht ohne Antippen-Geste, also auch nach dem Laden der Kontaktinfo);
// klappt der Link nicht, startet die App-Hülle die App einfach so (Links.kt). Am PC die Webseite bzw. Web-Version.
const ANDROID = /Android/i.test(navigator.userAgent);
const APP_PKG = { whatsapp: "com.whatsapp", signal: "org.thoughtcrime.securesms", instagram: "com.instagram.android", telegram: "org.telegram.messenger",
  snapchat: "com.snapchat.android", messenger: "com.facebook.orca", discord: "com.discord", gmessages: "com.google.android.apps.messaging",
  googlechat: "com.google.android.apps.dynamite", slack: "com.Slack", linkedin: "com.linkedin.android", x: "com.twitter.android" };
const APP_WEB = { whatsapp: "https://web.whatsapp.com/", signal: "https://signal.org/download/", instagram: "https://www.instagram.com/direct/inbox/",
  telegram: "https://web.telegram.org/", snapchat: "https://web.snapchat.com/", messenger: "https://www.messenger.com/", discord: "https://discord.com/channels/@me",
  gmessages: "https://messages.google.com/web/", googlechat: "https://chat.google.com/", slack: "https://app.slack.com/", linkedin: "https://www.linkedin.com/messaging/", x: "https://x.com/messages" };
function appUrl(net, p, profile = false) {
  const tel = (p?.phone || "").replace(/\D/g, ""), u = encodeURIComponent((p?.username || "").replace(/^@/, ""));
  const deep = net === "whatsapp" && tel ? `https://wa.me/${tel}` : net === "signal" && tel ? `https://signal.me/#p/+${tel}`
    : net === "instagram" && u ? (profile ? `https://www.instagram.com/${u}/` : `https://ig.me/m/${u}`) : net === "telegram" && u ? `https://t.me/${u}`
    : net === "snapchat" && u ? `https://www.snapchat.com/add/${u}` : net === "messenger" && u ? `https://m.me/${u}` : net === "x" && u ? `https://x.com/${u}` : "";
  const web = deep || APP_WEB[net] || "", pkg = APP_PKG[net];
  if (!ANDROID || !pkg) return web;
  const fb = web ? `S.browser_fallback_url=${encodeURIComponent(web)};` : "";
  return deep ? `intent://${deep.slice(8)}#Intent;scheme=https;package=${pkg};${fb}end` : `intent://open#Intent;scheme=idaopen;package=${pkg};${fb}end`;
}
const canOpenApp = (net) => !!(APP_PKG[net] || APP_WEB[net]);
async function openApp(chatId, profile = false) {
  const c = cur(), id = chatId || S.id;
  const net = netKey((c?.merged ? c.merged.find((x) => x.id === id) : c)?.network);
  let p = null;
  if (c && c.type !== "group" && !isIda(id) && !isUntis(id)) {
    let d = ABOUT.get(c.id)?.d;
    if (!d) try { d = await api(`/chats/${encodeURIComponent(c.id)}/about`); ABOUT.set(c.id, { t: Date.now(), d }); } catch { /* ohne Kontakt: dann nur die App */ }
    const one = (d?.chats || []).find((x) => x.id === id) || d?.chats?.[0];
    p = (one?.people || []).find((x) => !x.self && !x.bot) || null;
  }
  const url = appUrl(net, p, profile);
  if (!url) return toast?.("Für diese App gibt es keinen Link");
  if (url.startsWith("intent:")) location.href = url; else window.open(url, "_blank", "noopener");
}
const netName = (n) => [...new Set(String(n || "").split("|").map((p) => NET_NAME[netKey(p)] || p || "Chat"))].join(" + ");
// Kleine Logos der Apps fürs Abzeichen (eigene vereinfachte Zeichnungen, Farbe kommt aus [data-net] in app.css)
const BUBBLE = "M12 3a9 9 0 0 0-7.8 13.5L3 21l4.6-1.2A9 9 0 1 0 12 3z";
const NET_SVG = {
  whatsapp: `<path d="${BUBBLE}" fill="none" stroke="currentColor" stroke-width="2"/><path d="M9.2 7.3c-.7 0-1.6.8-1.6 1.9 0 2.8 4 7 7.3 7.2 1 0 1.8-.8 1.8-1.5l-.1-.5-2-1-1 .9c-1.1-.5-2.4-1.8-2.9-2.9l.9-1-.9-2.1z" fill="currentColor"/>`,
  instagram: '<rect x="3.5" y="3.5" width="17" height="17" rx="5" fill="none" stroke="currentColor" stroke-width="2.2"/><circle cx="12" cy="12" r="3.9" fill="none" stroke="currentColor" stroke-width="2.2"/><circle cx="17.2" cy="6.8" r="1.3" fill="currentColor"/>',
  snapchat: '<path d="M12 2.8c3.1 0 5.2 2.3 5.2 5.2v2.2l1.5-.5c.6 0 .9.7.3 1l-1.8 1c.6 2 2.1 3.4 3.7 3.8-.2.8-1.3 1.1-2.5 1.2l-.4 1.3c-1.4-.3-2.4.1-3.5.9-.8.6-1.5.9-2.5.9s-1.7-.3-2.5-.9c-1.1-.8-2.1-1.2-3.5-.9l-.4-1.3c-1.2-.1-2.3-.4-2.5-1.2 1.6-.4 3.1-1.8 3.7-3.8l-1.8-1c-.6-.3-.3-1 .3-1l1.5.5V8c0-2.9 2.1-5.2 5.2-5.2z" fill="currentColor"/>',
  telegram: '<path d="M2.8 11.3 20.3 4.4c.8-.3 1.6.4 1.4 1.3l-3 14.1c-.2.9-1.2 1.2-1.9.7l-4.7-3.5-2.3 2.3c-.3.3-.9.1-.9-.4v-3.6l8.4-7.6-10.4 6.5-3.9-1.3c-.9-.3-.9-1.5-.2-1.6z" fill="currentColor"/>',
  signal: `<path d="${BUBBLE}" fill="currentColor"/>`,
  messenger: `<path d="${BUBBLE}" fill="currentColor"/><path d="m6.5 14.5 4-4.3 2.3 2.1 4.7-2.8-4 4.3-2.3-2.1z" fill="#7a3cff"/>`,
  discord: '<path d="M6.8 6.2c3.3-1.4 7.1-1.4 10.4 0 1.8 2.7 2.7 5.6 2.5 9.1-1.5 1.2-3.1 1.9-4.7 2.3l-1-1.6c-2.7.7-5.3.7-8 0l-1 1.6c-1.6-.4-3.2-1.1-4.7-2.3-.2-3.5.7-6.4 2.5-9.1z" fill="currentColor"/><circle cx="9.2" cy="12.3" r="1.6" fill="#5865f2"/><circle cx="14.8" cy="12.3" r="1.6" fill="#5865f2"/>',
  gmessages: '<path d="M4 4h16a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1H8l-4 4V5a1 1 0 0 1 1-1z" fill="currentColor"/>',
  imessage: `<path d="${BUBBLE}" fill="currentColor"/>`,
  untis: '<path d="M12 3 1.5 8.5 12 14l8.5-4.45V16h2V8.5z" fill="currentColor"/><path d="M5.5 12.6v3.9C7.3 18.4 9.5 19.5 12 19.5s4.7-1.1 6.5-3V12.6L12 16z" fill="currentColor"/>',
  ida: '<path d="M12 2.5l2.3 6.2 6.2 2.3-6.2 2.3L12 19.5l-2.3-6.2L3.5 11l6.2-2.3z" fill="currentColor"/><path d="M19 15.5l.9 2.1 2.1.9-2.1.9-.9 2.1-.9-2.1-2.1-.9 2.1-.9z" fill="currentColor"/>',
};
const netMark = (n) => { const k = netKey(n); return NET_SVG[k] ? `<svg viewBox="0 0 24 24" aria-hidden="true">${NET_SVG[k]}</svg>` : esc(netName(n)[0]); };
// Profilbild mit kleinem Abzeichen unten rechts (wie in Beeper): Logo der App – bei zusammengeführten Chats ein eigenes Zeichen
const netAv = (x, big = false) => `<span class="avw ${big ? "big" : ""}">${avatar(clean(x.title), x.id)}${x.merged
  ? `<i class="nbadge merged" title="Zusammengeführt: ${esc(x.merged.map((m) => netName(m.network)).join(", "))}"><span class="ms">merge</span></i>`
  : `<i class="nbadge" data-net="${netKey(x.network)}" title="${esc(netName(x.network))}">${netMark(x.network)}</i>`}</span>`;
function toChip() {
  const b = $("#toBtn"), c = cur(), ta = $("#txt"); if (!b) return;
  b.hidden = !c?.merged;
  $("#conv").dataset.net = c?.merged ? "" : netKey(c?.network);   // gemeinsamer Verlauf: Farbe pro Nachricht statt für den ganzen Chat
  const t = c?.merged ? c.merged.find((x) => x.id === (S.edit?.chat || target())) || c.merged[0] : c;
  const form = $("#form");   // Eingabe in der Farbe des Netzwerks, über das gesendet bzw. in dem bearbeitet wird
  if (form) form.dataset.net = netKey(t?.network);
  if (!c?.merged) { if (ta) ta.placeholder = S.edit ? "Nachricht bearbeiten" : "Nachricht"; return closeTo(); }
  const app = netName(String(t.network || "").split("|")[0]);   // Beeper-Sammelchat: nur die App des Abzeichens, nicht alle aufgezählt
  b.innerHTML = netAv(t);
  b.title = S.edit ? `${app}-Nachricht wird bearbeitet` : `Senden über ${app} an ${clean(t.title)}`;
  if (ta) ta.placeholder = S.edit ? `${app}-Nachricht bearbeiten` : `${app}-Nachricht`;
  if ($("#topanel")) drawTo();
}
// "Senden an …": klappt über dem Eingabefeld auf, eine Karte pro Chat
const closeTo = () => { leave($("#topanel")); $("#toBtn")?.classList.remove("open"); };
function drawTo() {
  const c = cur(), p = $("#topanel"); if (!c?.merged || !p) return;
  const on = target();
  const ro = c.merged.filter((x) => noReply(x.id));
  p.innerHTML = `<div class="to-h">Senden an …</div>${replyable(c).map((x) => `<button class="to-card ${x.id === on ? "on" : ""}" data-to="${esc(x.id)}">${netAv(x, true)}
    <span class="to-t"><b>${esc(clean(x.title))}</b><small>über ${esc(netName(x.network))}</small></span>${x.id === on ? '<span class="ms to-ok">check_circle</span>' : ""}</button>`).join("")}
    ${ro.length ? `<div class="to-h to-ro"><span class="ms">visibility</span>Nur mitlesen: ${esc(ro.map((x) => netName(x.network)).join(", "))}</div>` : ""}
    <button class="to-set" data-set="1"><span class="ms">tune</span>Name, Profilbild, Standard</button>`;
}
function toMenu() {
  const c = cur(); if (!c?.merged) return;
  if (S.edit) return toast("Beim Bearbeiten bleibt die App der Nachricht");
  if ($("#topanel")) return closeTo();
  closeMenu();
  const p = document.createElement("div");
  p.className = "topanel"; p.id = "topanel";
  $("#form").before(p); $("#toBtn").classList.add("open");
  drawTo();
  p.addEventListener("click", (e) => {
    const t = e.target.closest("[data-to]")?.dataset.to;
    if (t) {
      S.to = t; buzz(10); if (S.reply?.chat && S.reply.chat !== t) setReply(null);
      if (activeOnly() && t !== S.only) setOnly(t); else toChip();   // nur Snapchat gezeigt, WhatsApp zum Senden gewählt → der Filter wechselt auf WhatsApp mit
      setTimeout(closeTo, 160); $("#txt")?.focus();
    }
    if (e.target.closest("[data-set]")) { closeTo(); groupSettings(c); }
  });
}
document.addEventListener("pointerdown", (e) => { if ($("#topanel") && !e.target.closest("#topanel, #toBtn")) closeTo(); }, true);
// Angepinnte Nachrichten: Leiste unter dem Kopf (wie WhatsApp), Antippen springt zur Nachricht, bei mehreren der Reihe nach.
// Beeper meldet nur „Pinned a message“ – Aufheben und Ablaufen sieht der Dienst nicht, deshalb zählen nur Pins der letzten 7 Tage.
const isPinNote = (m) => !!m && (m.sys || m.type === "NOTICE") && /^pinned a message\.?$/i.test((m.text || "").trim());
const pinText = (p) => (p.text || "").replace(/\s+/g, " ").trim() || ({ image: "Foto", video: "Video", audio: "Sprachnachricht" }[p.files?.[0]?.kind] || (p.files?.length ? "Datei" : "Nachricht"));
async function loadMsgPins() {
  const id = S.id; if (!id || ownChat(id)) return;
  try {
    const d = await api(`/chats/${encodeURIComponent(id)}/pins`);
    if (id !== S.id) return;
    S.pins = d.items || []; S.pinI = 0; pinBar();
  } catch { /* dann eben ohne Leiste */ }
}
function pinBar() {
  const old = $("#pinbar"), conv = $("#conv"), pins = S.pins || [];
  if (conv) conv.classList.toggle("haspin", !!pins.length);
  if (!pins.length) return leave(old);
  const p = pins[S.pinI % pins.length], n = pins.length;
  const html = `<button class="pinbar float" id="pinbar" type="button" data-a="pin" aria-label="Angepinnte Nachricht anzeigen"><span class="ms">push_pin</span><span class="pt">${esc(pinText(p).slice(0, 140))}</span>${n > 1 ? `<span class="pn">${S.pinI % n + 1}/${n}</span>` : ""}</button>`;
  if (old) old.outerHTML = html; else { $(".chead")?.insertAdjacentHTML("afterend", html); barIn($("#pinbar")); }
}
const barIn = (el) => ani(el, [{ opacity: 0, transform: "translateY(-8px)" }, { opacity: 1, transform: "none" }]);   // Leiste unter dem Kopf kommt
// Code-Banner: kam in den letzten 3 Minuten eine Nachricht mit Bestätigungscode, steht der Code oben zum Kopieren da. Reine Regel-Erkennung (wie chats/app/smartcopy.py), keine KI.
const CODE_KEY = "(?:\\w*code|\\w*kode|pin|tan|otp|kennwort|passwort|password|token|verifizierung\\w*|bestätigung\\w*|verification|confirmation)", CODE_VAL = "(?:[A-Z]-\\d{4,8}|\\d{3}[ -]\\d{3}|\\d{4,8})";
const CODE_AFTER = new RegExp(`\\b${CODE_KEY}\\b[^\\d\\n]{0,30}?(?<![\\w-])(${CODE_VAL})(?![\\w])`, "i"), CODE_BEFORE = new RegExp(`(?<![\\w-])(${CODE_VAL})(?![\\w])[^\\n\\d]{0,40}?\\b${CODE_KEY}\\b`, "i");
const CODE_MS = 3 * 60 * 1000;
let codeTimer = 0;
function findCode() {
  const only = typeof activeOnly === "function" ? activeOnly() : null, now = Date.now();
  for (let i = S.msgs.length - 1; i >= 0; i--) {
    const m = S.msgs[i], t = m.at ? Date.parse(m.at) : NaN;
    if (isNaN(t) || now - t > CODE_MS) { if (!isNaN(t) && now - t > CODE_MS) break; continue; }
    if (m.mine || m.pending || m.typing || m.deleted || !m.text || (only && m.chat && m.chat !== only)) continue;
    const code = codeIn(m.text);
    if (code) return { id: m.id, code, left: CODE_MS - (now - t) };
  }
  return null;
}
function codeBar() {
  clearTimeout(codeTimer);
  const old = $("#codebar"), conv = $("#conv"), f = S.id && S.id !== "ida" && !ownChat(S.id) ? findCode() : null;
  if (conv) conv.classList.toggle("hascode", !!f);
  if (!f) return leave(old);
  const html = `<button class="codebar float" id="codebar" type="button" data-a="code" data-v="${esc(f.code)}" aria-label="Code kopieren"><span class="ms">key</span><span class="cl">Code</span><b class="pt">${esc(f.code)}</b><span class="cc">Antippen zum Kopieren</span><span class="ms">content_copy</span></button>`;
  if (old && old.dataset.v === f.code) { /* bleibt */ } else if (old) old.outerHTML = html; else { $(".chead")?.insertAdjacentHTML("afterend", html); barIn($("#codebar")); }
  codeTimer = setTimeout(codeBar, Math.min(f.left + 200, 30000));
}
const codeIn = (t) => { const x = CODE_AFTER.exec(t || "") || CODE_BEFORE.exec(t || ""); return x ? x[1].trim() : ""; };
// Dasselbe auf der Startseite: kam in einem Chat ein Code (gleiche Erkennung, gleiche 3 Minuten), steht er als Karte unter den
// angepinnten Chats. Erkannt wird an der letzten Nachricht der Chatliste und gemerkt, damit er bleibt, auch wenn danach noch etwas kommt.
// Immer nur der neueste Code; gibt es mehrere, schaltet „1/2“ weiter. ✕ blendet ihn aus.
const LCODES = new Map(), LCODE_OFF = new Set();
let lcodeI = 0, lcodeShown = "", lcodeTimer = 0;
function listCodes() {
  const now = Date.now();
  for (const c of [...S.chats, ...PINS]) {
    const l = c.last, t = l && Date.parse(l.at || c.at || "");
    if (!l || l.mine || !l.text || isNaN(t) || now - t > CODE_MS || ownChat(c.id) || visOf(c) === "hidden") continue;
    const code = codeIn(l.text), k = `${c.id}|${code}`;
    if (code && !LCODES.has(k)) LCODES.set(k, { k, chat: c.id, code, at: t });
  }
  for (const [k, x] of LCODES) if (now - x.at > CODE_MS || LCODE_OFF.has(k)) LCODES.delete(k);
  return [...LCODES.values()].sort((a, b) => b.at - a.at);
}
function codeCard() {
  clearTimeout(lcodeTimer);
  const all = listCodes();
  if (!all.length) { lcodeShown = ""; return ""; }
  const f = all[lcodeI % all.length], c = f.mail ? null : known(f.chat) || { id: f.chat, title: "", network: "" }, n = all.length, left = CODE_MS - (Date.now() - f.at);
  const fresh = f.k !== lcodeShown; lcodeShown = f.k;
  lcodeTimer = setTimeout(drawList, Math.min(left + 200, 60000));
  return `<div class="lcode ${fresh ? "new" : ""}" data-a="lcode" data-v="${esc(f.code)}" role="button" tabindex="0" aria-label="Code ${esc(f.code)} kopieren">
    ${f.mail ? `<span class="lcav lcmail" title="${esc(f.subject || "Mail")}"><span class="ms">mail</span></span>` : `<span class="lcav" data-a="lcopen" data-id="${esc(f.chat)}" title="Chat öffnen">${pickAv(c)}</span>`}
    <span class="lctx"><span class="lcl">${f.mail ? `Mail · ${esc(clean(f.from || f.subject || ""))}` : `Code · ${esc(clean(c.title || ""))}`}</span><b class="lcv">${esc(f.code)}</b><span class="lch">Antippen zum Kopieren${n > 1 ? ` · <button type="button" class="lcn" data-a="lcnext">${lcodeI % n + 1}/${n}</button>` : ""}</span></span>
    <span class="lccp"><svg viewBox="0 0 54 54" aria-hidden="true" shape-rendering="geometricPrecision"><circle class="trk" cx="27" cy="27" r="25.5"/><circle class="prg" cx="27" cy="27" r="25.5" transform="rotate(-90 27 27)" style="animation-duration:${CODE_MS}ms;animation-delay:-${CODE_MS - left}ms"/></svg><span class="ms">content_copy</span></span>
    <button type="button" class="lcx" data-a="lcoff" data-k="${esc(f.k)}" aria-label="Ausblenden"><span class="ms">close</span></button></div>`;
}
// Codes vom Server: Er prüft auch bei geschlossener App jede neue Chat-Nachricht (SMS, WhatsApp, …) und – eingeschaltet – jede neue Mail.
// Funde kommen als Live-Ereignis „code“/„mailcode“ und beim Start/Zurückholen über /codes; sie landen in derselben Karte.
function addCode(x) {
  if (!x?.code) return;
  if (x.chat) {   // gleicher Schlüssel wie die Erkennung in der Liste: kein doppelter Eintrag
    const k = `${x.chat}|${x.code}`, c = known(x.chat);
    if (!LCODES.has(k) && !LCODE_OFF.has(k) && !(c && visOf(c) === "hidden")) LCODES.set(k, { k, chat: x.chat, code: x.code, at: x.at || Date.now() });
    return;
  }
  if (!x.id || !PREFS.mail_codes) return;
  const k = `mail:${x.id}|${x.code}`;
  if (!LCODES.has(k) && !LCODE_OFF.has(k)) LCODES.set(k, { k, mail: true, code: x.code, from: x.from || "", subject: x.subject || "", at: x.at || Date.now() });
}
async function loadCodes() {
  try {
    const items = (await api("/codes")).items || [];
    for (const [k, x] of LCODES) if (x.mail) LCODES.delete(k);
    for (const x of items) addCode(x);
  } catch { /* nächstes Mal */ }
  drawList();
}
async function jumpPin() {
  const pins = S.pins || []; if (!pins.length) return;
  const p = pins[S.pinI % pins.length], id = S.id;
  S.pinI = (S.pinI + 1) % pins.length; pinBar();
  for (let i = 0; i < 8 && id === S.id; i++) {   // ist die Nachricht älter als das Geladene: Verlauf Stück für Stück nachladen
    const el = document.getElementById(`m-${p.id}`);
    if (el) { el.scrollIntoView({ block: "center", behavior: "smooth" }); el.classList.add("flash"); setTimeout(() => el.classList.remove("flash"), 1200); return; }
    if (!S.more) break;
    await loadMsgs({ older: true });
  }
  if (id === S.id) toast("Die angepinnte Nachricht ist nicht mehr im Verlauf zu finden");
}
function head() {
  const c = cur(), title = clean(c?.title || "Chat");
  const sub = [c?.ida ? "Deine Assistentin" : c?.untis ? "WebUntis" : "", c?.type === "group" ? (isChan(c.id) ? "Kanal" : "Gruppe") : ""].filter(Boolean).join(" · ");   // kein App-Name unter dem Namen (WhatsApp, Snapchat …)
  return `<div class="chead"><button class="icon-btn back float" data-a="back" aria-label="Zurück"><span class="ms">arrow_back</span></button><div class="cinfo float" data-a="info" role="button" title="Info anzeigen">${c ? igRing(c, avatar(title, c?.av || S.id)) : avatar(title, S.id)}${c ? waDot(waPres(c)) : ""}
    <div class="t"><div class="tn"><b>${esc(title)}</b></div>${c ? waSub(c) : ""}${sub ? `<small>${esc(sub)}</small>` : ""}</div></div>${c ? bdayBtn() : ""}${c?.merged ? filterBtn() : ""}${callBtn()}</div>`;
}
// ---------------- Anrufen (Knopf ganz rechts im Kopf): bei Einzelchats, deren Gegenüber eine Telefonnummer hat ----------------
// Fragt „WhatsApp oder Telefon“. In der Android-App ruft beides direkt an (Calls.kt): Telefon mit Recht „Anrufe“ sofort, sonst Telefon-App mit Nummer;
// WhatsApp über den Kontakt-Eintrag „Sprachanruf“, den WhatsApp anlegt (braucht Kontakte-Zugriff, Nummer muss in den Kontakten stehen).
// Ohne die Brücke (Browser, ältere App): tel: bzw. der WhatsApp-Chat (wa.me), dort tippt man selbst auf Anrufen.
function callPeer(id = S.id) {
  const c = known(id) || cur();
  if (!c || c.type === "group" || isIda(id) || isUntis(id) || isKept(id)) return null;
  const chats = ABOUT.get(c.id)?.d?.chats || [];
  for (const x of chats) for (const p of x.people || []) if (!p.self && !p.bot && (p.phone || "").replace(/\D/g, "").length >= 6) return { phone: p.phone, name: p.name, wa: chats.some((y) => netKey(y.network) === "whatsapp") };
  return null;
}
function callBtn() { return callPeer() ? '<button class="icon-btn callb float" data-a="call" aria-label="Anrufen" title="Anrufen"><span class="ms">call</span></button>' : ""; }
function callSheet() {
  const p = callPeer(); if (!p) return;
  const num = p.phone.replace(/[^\d+]/g, "");
  sheetPick([["wa", "videocam", "Per WhatsApp anrufen", p.wa ? "Öffnet WhatsApp und ruft an" : "Falls die Nummer WhatsApp hat"], ["tel", "call", "Per Telefon anrufen", p.phone]], "", (v) => {
    // Sofort, noch im Antippen: ohne Fingertipp lassen Android und Browser keine andere App starten (intent:, tel:, whatsapp:).
    // Damit das Schließen des Blatts das Öffnen nicht per history.back() abbricht, wird dessen Adresse (…/menue) vorher ersetzt statt zurückgenommen.
    if (readMenu()) history.replaceState(history.state, "", menuBase());
    if (v === "tel") callTel(num); else if (v === "wa") callWa(num);
  });
}
function callTel(num) {
  if (NATIVE?.callPhone) { const r = NATIVE.callPhone(num); if (r === "dial") toast("Tipp auf Anrufen – erlaubst du „Anrufe“, geht es nächstes Mal direkt"); if (r !== "error" && r !== "bad") return; }
  location.href = `tel:${num}`;
}
function callWa(num, again = false) {
  const chat = () => {
    const u = appUrl("whatsapp", { phone: num });
    if (u.startsWith("intent:")) return void (location.href = u);
    // PC: gleich die WhatsApp-App (whatsapp://); ist keine installiert (Seite verliert den Fokus nicht), die Webseite wa.me
    let left = false; const blur = () => { left = true; }; addEventListener("blur", blur, { once: true });
    location.href = `whatsapp://send?phone=${num.replace(/\D/g, "")}`;
    setTimeout(() => { removeEventListener("blur", blur); if (!left && !document.hidden) window.open(u, "_blank", "noopener"); }, 1500);
  };
  if (!NATIVE?.callWhatsApp) { toast(ANDROID ? "WhatsApp-Chat geöffnet – dort auf Anrufen tippen" : "WhatsApp wird geöffnet – dort auf Anrufen klicken"); return chat(); }
  const r = NATIVE.callWhatsApp(num);
  if (r === "ok") return toast("WhatsApp ruft an …");
  if (r === "ask" && !again) {   // erst Kontakte erlauben: die Antwort kommt nicht als Ereignis, also kurz nachfragen und dann anrufen
    toast("Erlaube den Zugriff auf Kontakte, dann ruft WhatsApp an");
    // Kommt das Recht nicht (abgelehnt, „nicht mehr fragen“, ältere App ohne das Recht im Manifest – dann fragt Android gar nicht):
    // nach 12 s wenigstens den WhatsApp-Chat öffnen, statt still aufzugeben
    let n = 0; const t = setInterval(() => {
      if (NATIVE.contactsState?.() === "yes") { clearInterval(t); return callWa(num, true); }
      if (++n >= 16) { clearInterval(t); toast("Ohne Zugriff auf Kontakte geht kein direkter WhatsApp-Anruf – Chat geöffnet"); chat(); }
    }, 750);
    return;
  }
  toast(r === "nocontact" ? "Für einen direkten WhatsApp-Anruf muss die Nummer in deinen Kontakten stehen – Chat geöffnet" : r === "nowa" ? "WhatsApp ließ sich nicht starten – Chat geöffnet" : "WhatsApp-Chat geöffnet – dort auf Anrufen tippen");
  chat();
}
// Filter oben rechts (nur bei zusammengeführten Chats): zeigt nur die Nachrichten einer App. Ob er beim Verlassen des Chats zurückgesetzt wird,
// stellt man in den Einstellungen ein („Filter merken“, nur auf diesem Gerät; aus = zurücksetzen).
const FK_KEEP = "chats-filter-keep", FK_MAP = "chats-filter";
const filterKeep = () => { try { return localStorage.getItem(FK_KEEP) === "1"; } catch { return false; } };
const FILT = (() => { try { return JSON.parse(localStorage.getItem(FK_MAP) || "{}"); } catch { return {}; } })();   // Chat → gewähltes Netzwerk (nur bei „Filter merken“)
const saveFilt = () => { try { localStorage.setItem(FK_MAP, JSON.stringify(filterKeep() ? FILT : {})); } catch { /* egal */ } };
function activeOnly() { const c = cur(); return c?.merged && S.only && c.merged.some((x) => x.id === S.only) ? S.only : ""; }
function filterBtn() {
  const o = activeOnly(), x = o && cur().merged.find((m) => m.id === o);
  return `<button class="icon-btn filt float${o ? " on" : ""}" data-a="filter" aria-label="Filter" title="${o ? `Nur ${esc(netName(x.network))}` : "Filter"}"><span class="ms">filter_list</span>${o ? "<i></i>" : ""}</button>`;
}
function setOnly(id) {
  S.only = id || ""; S.to = null;
  if (S.id && filterKeep()) { if (S.only) FILT[S.id] = S.only; else delete FILT[S.id]; saveFilt(); }   // ohne „Filter merken“ gilt er nur, bis man den Chat verlässt
  const h = $(".chead"); if (h) h.outerHTML = head();
  drawMsgs({ stick: true }); toChip(); bgApply();   // Hintergrund kann dem Filter folgen
  ani($("#msgs"), [{ opacity: 0 }, { opacity: 1 }], 240);
}
function filterMenu() {
  const c = cur(); if (!c?.merged) return;
  const same = (n) => c.merged.filter((x) => netName(x.network) === n).length > 1;   // zwei Chats derselben App: den Namen dazuschreiben
  sheetPick([["", "forum", "Alle Apps", "Alle Nachrichten zusammen"],
    ...c.merged.map((x) => [x.id, "chat", netName(x.network), same(netName(x.network)) ? clean(x.title) : "Nur diese Nachrichten"])], activeOnly(), (v) => setOnly(v));
}
function setFilterKeep(on) {
  try { localStorage.setItem(FK_KEEP, on ? "1" : "0"); } catch { /* egal */ }
  if (!on) for (const k in FILT) delete FILT[k];
  else if (S.id && S.only) FILT[S.id] = S.only;
  saveFilt(); redrawSett();
}
// Erste neue Nachricht in L (älteste zuerst) bei nu ungelesenen: vom Ende zurück, höchstens bis zur letzten eigenen. -1 = keine
function newFrom(L, nu) {
  let x = L.length;
  for (let k = 0; k < nu && x > 0 && !L[x - 1].mine; k++) x--;
  return x < L.length ? x : -1;
}
function readBar(c) {
  return left(c) ? `<div class="readbar" id="readbar"><button class="chip" data-a="seen">Als gelesen markieren</button>${sumWant(c) ? SUM_BTN : ""}</div>` : "";
}
function refreshReadBar() {   // nur bei echtem Wechsel anfassen – sonst flackert die Leiste bei jedem Neuzeichnen der Liste
  const c = cur(), old = $("#readbar:not(.out)"), want = !!left(c);
  if (old && !want) { old.classList.add("out"); setTimeout(() => old.remove(), 200); }
  if (!want) { const u = $("#unsep:not(.out)"); if (u) { u.classList.add("out"); setTimeout(() => u.remove(), 260); } }
  const d = $("#dock"); if (d && want && !old) d.insertAdjacentHTML("afterbegin", readBar(c));
  if (old && want) {   // die Leiste steht schon: nur den Knopf „Zusammenfassen“ nachziehen, wenn mehr (oder weniger) neu ist
    const b = old.querySelector("[data-a=sum]");
    if (sumWant(c) && !b) old.insertAdjacentHTML("beforeend", SUM_BTN); else if (!sumWant(c) && b) b.remove();
  }
  const ub = $("#unseenBtn"); if (ub) ub.hidden = want;
}
async function openChat() {
  flagOpened(S.id);
  discardRec();   // eine laufende Aufnahme gehört zum alten Chat: verwerfen, sonst bleibt R.rec hängen und das Mikrofon reagiert nicht mehr
  drawn = { id: null, ids: new Set() };   // auch derselbe Chat noch einmal: Auftritt von vorn
  $("#conv").innerHTML = `${head()}<div class="msgs" id="msgs"><div class="skel"></div><div class="skel"></div></div>
    <div class="dock" id="dock">${readBar(cur())}<div class="fixbar float" id="fixbar" hidden></div><div class="replybar float" id="replybar" hidden></div><form class="composer" id="form">
    <button class="icon-btn attach" id="attachBtn" type="button" aria-label="Anhängen" title="Foto, Video oder Datei"><span class="ms">add</span></button>
    <div class="inwrap"><div class="tray" id="tray" hidden></div><button class="tochip" id="toBtn" type="button" aria-label="Senden an …" hidden></button>
    <textarea id="txt" rows="1" placeholder="Nachricht" enterkeyhint="send"></textarea>
    <button class="aibtn" id="aiBtn" type="button" aria-label="Mit KI umschreiben" title="Mit KI umschreiben" hidden><span class="ms">rate_review</span></button></div>
    <div class="sendcol"><button class="metabtn" id="metaBtn" type="button" hidden></button>
    <button class="send mic" id="sendBtn" type="submit" aria-label="Sprachnachricht aufnehmen"><span class="ms">mic</span></button></div></form>
    <div class="recbar" id="recbar" hidden><button class="icon-btn" type="button" data-rec="cancel" aria-label="Verwerfen"><span class="ms">delete</span></button>
      <span class="recdot"></span><span class="rectime" id="rectime">0:00</span><div class="recwave" id="recwave"></div>
      <button class="icon-btn" type="button" data-rec="listen" aria-label="Anhören"><span class="ms">play_arrow</span></button>
      <button class="icon-btn" type="button" data-rec="pause" aria-label="Pause"><span class="ms">pause</span></button>
      <button class="send" type="button" data-rec="send" aria-label="Sprachnachricht senden"><span class="ms">send</span></button></div></div>`;
  sumCheck();
  if (waChat(cur())) waLoad(S.id).catch(() => {});   // Online-Punkt am Profilbild und „zuletzt online“ unter dem Namen
  pvScope();   // Privat-Modus: gilt ab jetzt für diesen Chat (oder nicht)
  bgApply();   // Hintergrund dieses Chats (liegt im Gerät, sofort da)
  // Kopf und Eingabe schweben über dem Verlauf: der Verlauf bekommt oben/unten so viel Platz, wie sie gerade hoch sind
  const ro = new ResizeObserver(() => { const cv = $("#conv"), d = $("#dock"); if (cv && d) { cv.style.setProperty("--dockh", `${d.offsetHeight}px`); const b = $("#msgs"); if (b && atBottom) b.scrollTop = b.scrollHeight; } });
  ro.observe($("#dock"));
  const ta = $("#txt");
  ta.addEventListener("input", () => { fitTxt(ta); sendMode(); fixLater(); mentionPick(); if (!S.edit) setDraft(S.id, ta.value); });
  { const dt = draftOf(S.id); if (dt) { ta.value = dt; requestAnimationFrame(() => fitTxt(ta)); } }   // Entwurf wieder da
  ta.addEventListener("paste", (e) => { const f = [...(e.clipboardData?.files || [])]; if (f.length) { e.preventDefault(); pickFiles(f); } });
  $("#fixbar").addEventListener("click", (e) => {
    const t = S.fix?.text; if (!t) return;
    if (e.target.closest("[data-fix=send]")) return send(t);
    ta.value = t; ta.dispatchEvent(new Event("input")); hideFix(); ta.focus();   // Text antippen: Vorschlag ins Feld übernehmen
  });
  $("#attachBtn").onclick = attachMenu;
  $("#aiBtn").onclick = aiSheet;
  if (isKept(S.id)) { $("#form").hidden = true; $("#dock").insertAdjacentHTML("beforeend", `<div class="keptbar"><span class="ms">inventory_2</span>Gesicherter Chat${keptOf(S.id)?.saved ? ` vom ${new Date(keptOf(S.id).saved * 1000).toLocaleDateString("de-DE")}` : ""} · nur lesen</div>`); }
  roBar();
  if (ownChat(S.id)) { ta.placeholder = isIda(S.id) ? "Nachricht an Ida" : `Nachricht an ${clean(cur()?.title || "")} (WebUntis)`; sendMode(); }
  $("#toBtn").onclick = toMenu; toChip(); sendMode();
  $("#recbar").addEventListener("click", (e) => { const a = e.target.closest("[data-rec]")?.dataset.rec; if (a) recAction(a); });
  const conv = $("#conv");
  conv.ondragover = (e) => { if (e.dataTransfer?.types?.includes("Files")) { e.preventDefault(); conv.classList.add("drop"); } };
  conv.ondragleave = (e) => { if (e.target === conv || !conv.contains(e.relatedTarget)) conv.classList.remove("drop"); };
  conv.ondrop = (e) => { conv.classList.remove("drop"); const f = [...(e.dataTransfer?.files || [])]; if (f.length) { e.preventDefault(); pickFiles(f); } };
  ta.addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey && !matchMedia("(pointer: coarse)").matches) { e.preventDefault(); $("#form").requestSubmit(); } });
  $("#form").addEventListener("submit", (e) => { e.preventDefault(); if (TRAY.length && !S.edit) sendTray(); else if (ta.value.trim()) send(); else if (!S.edit && !ownChat(S.id)) startRec(); });
  trayClear(); trayBind();
  bindSchedPress();
  $("#conv").dataset.net = cur()?.merged ? "" : netKey(cur()?.network);
  if (S.msgs.length) drawMsgs({ stick: true });   // sofort aus dem Speicher, Frisches kommt gleich
  if (!cur()) loadChats({ quiet: true }).then(() => { if (S.id && $(".chead")) { $(".chead").outerHTML = head(); refreshReadBar(); } });
  await loadMsgs({ first: true });
  S.pinNote = S.msgs.filter(isPinNote).at(-1)?.id || ""; loadMsgPins();
  autoRead(); autoSnaps();
  if (cur() && cur().type !== "group" && !ownChat(S.id) && !isKept(S.id) && !callPeer()) {   // Telefonnummer fürs Anrufen holen, dann den Knopf zeigen
    const id = S.id; loadPeople(id).then(() => { if (S.id === id && callPeer() && $(".chead") && !$(".chead .callb")) $(".chead").outerHTML = head(); });
  }
  if (cur()?.type === "group" && !ABOUT.get(S.id)) { const id = S.id; loadPeople(id).then(() => { if (S.id === id && $("#msgs")) drawMsgs({ stick: atBottom }); }); }
  if (!OV) openFromUrl();
  if (matchMedia("(pointer: fine)").matches) ta.focus();
}
// Was im Zeitraum der geladenen Seite liegt, dort aber fehlt, gibt es nicht mehr (z. B. für mich gelöscht) – nicht aus dem Speicher zurückholen.
// Der Zeitraum gilt je Chat: Ein zusammengeführter Chat lädt von jedem seiner Chats die neueste Seite, und die reichen verschieden weit zurück (ein reger Chat
// nur ein paar Tage, ein ruhiger ein Jahr). Mit einem gemeinsamen Zeitraum hielte die Seite alles Ältere des regen Chats für gelöscht und warf es raus –
// der Verlauf wurde kürzer und man wurde beim Hochwischen nach unten geschoben. Beim Nachladen älterer Seiten wird nie etwas entfernt.
// Reicht der geladene Verlauf (bei einem der Chats) weiter zurück als die neueste Seite? Dann bleibt der Stand für „Ältere laden“, statt beim Abgleich zurückzuspringen.
// Je Chat verglichen, aus demselben Grund wie oben: In zusammengeführten Chats hat jeder Chat seine eigene älteste Nachricht.
function deeper(msgs, items) {
  const oldest = (l) => { const o = new Map(); for (const m of l) { if (!m.at || m.pending) continue; const c = m.chat || ""; if (!o.has(c) || m.at < o.get(c)) o.set(c, m.at); } return o; };
  const a = oldest(msgs);
  return [...oldest(items)].some(([c, at]) => a.has(c) && a.get(c) < at);
}
function staleTest(items, older) {
  const rng = new Map(), got = new Set(items.map((m) => m.id));
  for (const m of items) {
    if (!m.at) continue;
    const r = rng.get(m.chat || "");
    if (!r) rng.set(m.chat || "", [m.at, m.at]); else { if (m.at < r[0]) r[0] = m.at; if (m.at > r[1]) r[1] = m.at; }
  }
  // Gespeicherte Story: kann auch die allerneueste Zeile sein – woanders aus dem Chat entfernt, fehlt sie dann hinter der letzten Nachricht
  return (m) => {
    if (older || m.pending || !m.at || got.has(m.id)) return false;
    const r = rng.get(m.chat || "");
    return r ? m.at >= r[0] && (m.at <= r[1] || !!m.story) : !!m.story && !items.length;
  };
}
// Welche wartenden Blasen sind angekommen? Jede echte Nachricht löst genau eine ab (zweimal „ok“ bleibt zweimal „ok“), und keine, die beim Abschicken
// schon da war. Die echte tritt nicht noch einmal auf, sie nimmt still den Platz der wartenden ein.
const CLAIMED = new Set();
const knownNow = () => new Set(S.msgs.filter((x) => x.mine && !x.pending).map((x) => x.id));
function landedIn(items) {
  const out = new Set();
  for (const m of new Set([...S.msgs, ...OUTBOX.filter((x) => x.chatId === S.id)])) {
    if (!m.pending || m.cancelled || m.oq || !(m.sentAt || m.pendingFwd || (m.fly && m.known))) continue;
    const since = Date.parse(m.at) - (m.pendingFwd ? 15000 : 120000);
    const x = items.find((x) => x.mine && !x.pending && !CLAIMED.has(x.id) && !m.known?.has(x.id) && Date.parse(x.at) >= since
      && (m.pendingFwd ? x.ida_kind === "forward" : m.pendingFile ? x.files.length > 0 : x.text === m.text));
    if (!x) continue;
    CLAIMED.add(x.id); m.landed = true; out.add(m);
    // Der Server stempelt erst beim Ankommen: was du danach geschrieben hast, bleibt trotzdem darunter (sonst tauschen sie kurz die Plätze)
    for (const p of S.msgs) if (p.pending && p !== m && !out.has(p) && p.at > m.at && p.at <= x.at) p.at = new Date(Date.parse(x.at) + 1 + S.msgs.indexOf(p)).toISOString();
    if (drawn.id === S.id) drawn.ids.add(x.id);
  }
  return out;
}
async function loadMsgs({ first = false, quiet = false, older = false } = {}) {
  if (older) { if (olderBusy) return; olderBusy = true; }
  const id = S.id, seq = ++S.seq;
  try {
    const pk = older && S.oldest ? `${id}|${S.oldest}` : "";
    if (older && !S.oldest) return;
    const d = await (PRE.get(pk) || api(`/chats/${encodeURIComponent(id)}/messages${pk ? `?cursor=${encodeURIComponent(S.oldest)}&direction=before` : ""}`));
    if (pk) PRE.delete(pk);
    if (id !== S.id || seq !== S.seq) return;
    d.items = optApply(d.items);
    if (!older && typeof d.can_edit === "boolean") CANEDIT.set(id, d.can_edit);
    if (d.edit) EDITR.set(id, d.edit);
    for (const [c, r] of Object.entries(d.edit_by || {})) EDITR.set(c, r);
    let roNew = false;
    if (!older && !cur()?.merged) { const was = isRO(id), wc = isChan(id); RO.set(id, { channel: !!d.channel, ro: !!d.read_only }); if (was !== !!d.read_only || wc !== !!d.channel) { roBar(); roNew = true; } }
    let refit = false;
    if (!older) { const n = S.msgs.length; S.msgs = fitMsgs(S.msgs, grpMode(id, d.items)); if ((refit = S.msgs.length < n)) { S.oldest = null; S.more = d.more; } }   // gerade zusammengeführt oder aufgehoben
    // Liegen aus dem Speicher schon ältere Nachrichten vor als die neueste Seite, bleibt deren Stand für "Ältere laden"
    const keepOld = !older && S.oldest && deeper(S.msgs, d.items);
    const box = $("#msgs"), atEnd = !box || box.scrollHeight - box.scrollTop - box.clientHeight < 120;
    const keep = new Map(S.msgs.map((m) => [m.id, m]));
    for (const m of d.items) keep.set(m.id, m);
    for (const m of OUTBOX) if (m.chatId === S.id && !m.cancelled) keep.set(m.id, m);   // nach Chatwechsel wieder da
    const sig = (l) => l.map((m) => `${m.id}|${m.text}|${m.edited ? 1 : 0}${m.edit_failed ? 1 : 0}${(m.prev || []).length}|${(m.read_by || []).map((r) => `${r.at || ""}:${r.via || ""}`).join(",")}|${(m.reactions || []).map((r) => r.key + r.n).join()}|${m.deleted}${m.was ? 1 : 0}|${m.pending ? 1 : 0}|${(m.options || []).join(",")}|${(m.refs || []).length}`).join(";");
    const before = refit || roNew ? "" : sig(S.msgs);   // Speicher passte nicht / Kanal erst jetzt erkannt: auf jeden Fall neu zeichnen
    const here = older ? new Set() : landedIn(d.items), landed = (m) => here.has(m);
    const stale = staleTest(d.items, older);
    for (const m of OUTBOX.filter((m) => landed(m) || (m.sentAt && Date.now() - m.sentAt > 60000))) unhold(m);
    S.msgs = [...keep.values()].filter((m) => !stale(m) && (!m.pending || !landed(m)) && (!m.typing || got.has(m.id))).sort((a, b) => (a.at || "").localeCompare(b.at || ""));
    if (!keepOld) { S.more = d.more; S.oldest = d.oldest; }
    cacheMsgs();
    if (!older && !first) setTimeout(autoSnaps, 0);   // neuer Snap, während der Chat offen ist
    { const pn = S.msgs.filter(isPinNote).at(-1)?.id || ""; if (pn && pn !== S.pinNote && !first) { S.pinNote = pn; loadMsgPins(); } }   // neuer Pin, während der Chat offen ist
    setTimeout(prefetchOlder, 300);
    if (quiet && !first && !older && before === sig(S.msgs) && $("#msgs")?.children.length) return;   // nichts Neues: nicht neu zeichnen (Scrollstand, Player)
    if (first && !older && before === sig(S.msgs) && $("#msgs .bw")) return;   // aus dem Speicher schon richtig gezeichnet
    drawMsgs({ stick: first || atEnd, keepTop: older }); toChip();
  } catch (e) {
    diag("msgs-fehler", { e: String(e?.stack || e?.message || e).slice(0, 300), older });
    if (older) toast(`Ältere Nachrichten: ${e.message}`);
    else if (!quiet && id === S.id) { const b = $("#msgs"); if (b) b.innerHTML = errBox(e); }
  } finally { if (older) olderBusy = false; }
}
const mmss = (s) => `${Math.floor(s / 60)}:${String(Math.round(s % 60)).padStart(2, "0")}`;
function mediaUrl(f) {
  if (f.local) return f.local;
  const s = String(f.src || "");
  if (s.startsWith("untis:")) return `${API}/untis/file?src=${encodeURIComponent(s)}${f.mime ? `&mime=${encodeURIComponent(f.mime)}` : ""}${f.name ? `&name=${encodeURIComponent(f.name)}` : ""}`;
  if (s.startsWith("ida:")) return `${API}/ida/file?src=${encodeURIComponent(s)}${f.mime ? `&mime=${encodeURIComponent(f.mime)}` : ""}${f.name ? `&name=${encodeURIComponent(f.name)}` : ""}`;
  return `${API}/media?src=${encodeURIComponent(s)}${f.mime ? `&mime=${encodeURIComponent(f.mime)}` : ""}`;
}
function bars(key) {   // Wellenform: aus der Adresse abgeleitet, damit sie pro Nachricht gleich bleibt
  let h = 7;
  for (const c of String(key)) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return Array.from({ length: 34 }, (_, i) => { h = (h * 1103515245 + 12345) >>> 0; return 18 + ((h >>> 16) % 70) * (0.55 + 0.45 * Math.sin((i / 34) * Math.PI)); });
}
function fileHtml(f, clips = null) {
  const src = esc(f.src || "");
  if (f.kind === "image") {
    // Größe steht vor dem Laden fest (sonst wächst das Bild beim Laden und schiebt den Verlauf); Sticker höchstens 160 × 160
    const url = mediaUrl(f), a = mediaAr(f.local ? "" : url, f.w, f.h, f.sticker ? [1, 1] : [4, 5]), r = arStyle(a);
    const sz = f.sticker ? (() => { const k = 160 / Math.max(a.w, a.h); return ` style="width:${Math.round(a.w * k)}px;height:${Math.round(a.h * k)}px;object-fit:contain"`; })() : r;
    const img = `<img class="pic ${f.sticker ? "stk" : ""}" loading="lazy" data-a="zoom" data-src="${src}" alt="${esc(f.name || "Bild")}"${sz} src="${url}">`;
    return f.sticker || LOADED.has(url) ? img : `<span class="pl ld">${img}${loadOv(f)}</span>`;
  }
  if (f.kind === "audio") {
    const t = S.vredo?.[f.src] ? "" : S.voice[f.src] || f.transcript, busy = !t && (S.vbusy[f.src] || f.busy), open = S.vopen[f.src] ?? ((PREFS.stt_auto || f.busy) && !!t);   // f.busy: der Dienst rechnet noch (auch nach Verlassen des Chats oder Neustart)   // bei „Automatisch umwandeln“ steht der Text gleich da, bis man ihn zuklappt
    const vs = vState(f.src, f.duration || 0), bs = bars(f.src);   // Zustand gleich mitzeichnen: beim Neuzeichnen springt und blinkt nichts
    return `<div class="voice ${vs.cls}" data-src="${src}" data-mime="${esc(f.mime)}" data-dur="${f.duration || 0}"><button class="play" data-a="play" aria-label="${vs.playing ? "Pause" : "Abspielen"}"><span class="ms">${vs.playing ? "pause" : "play_arrow"}</span></button>
      <div class="wave" role="slider" aria-label="Position in der Sprachnachricht" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${Math.round(vs.p * 100)}">${bs.map((h, i) => `<i${barOn(i, bs.length, vs.p) ? ' class="on"' : ""} style="height:${h.toFixed(0)}%"></i>`).join("")}<b class="knob" style="left:${(vs.p * 100).toFixed(2)}%"></b></div>
      <span class="dur">${vs.time}</span><button class="spd" data-a="speed" aria-label="Tempo">${speedTxt()}</button>
      <button class="vtbtn ${t ? "has" : ""} ${busy ? "busy" : ""}" data-a="vtext" data-src="${src}" aria-label="Als Text" title="Als Text anzeigen – gedrückt halten: neu umwandeln"${busy ? " disabled" : ""}><span class="ms">${busy ? "progress_activity" : "notes"}</span></button></div>${open && t ? `<div class="vtext" data-src="${src}">${vtextHtml(f, t)}</div>` : busy ? `<div class="vtext vwait"><span class="ms" aria-hidden="true">progress_activity</span>${!PREFS.stt_cf && PREFS.stt_local ? "Wird lokal umgewandelt – kann etwa eine Minute dauern …" : "Wird umgewandelt …"}</div>` : ""}`;
  }
  if (f.kind === "video" && f.gif && (f.src || f.local) && !clips) {
    // GIF (kommt als kurzes Video oder als image/gif): läuft gleich stumm in Schleife, wie in WhatsApp; Tippen öffnet es groß
    const url = mediaUrl(f), a = mediaAr(url, f.w, f.h, [1, 1]), r = ` style="aspect-ratio:${a.w}/${a.h}"`, pic = (f.mime || "").startsWith("image/");
    const inner = pic ? `<img class="poster gifp" loading="lazy" alt="" src="${esc(url)}">`
      : `<video class="poster gifp" muted loop playsinline autoplay preload="auto" tabindex="-1" aria-hidden="true" src="${esc(url)}"></video>`;
    return `<div class="vid gif ${LOADED.has(url) ? "" : "ld"}"${r}${pic ? "" : ` data-a="video" data-src="${src}" data-mime="${esc(f.mime)}"`}>${LOADED.has(url) ? "" : loadOv(f)}${inner}${pic ? "" : '<span class="ms gifplay">play_arrow</span>'}<i class="giftag">GIF</i></div>`;
  }
  if (f.kind === "video") {
    const r = f.w && f.h ? ` style="aspect-ratio:${f.w}/${f.h}"` : "";
    const total = clips ? clips.reduce((a, c) => a + (c.duration || 0), 0) : f.duration;
    const pk = vidPosterKey(f);
    return `<div class="vid ${f.round ? "round" : ""} ${pk && !LOADED.has(pk) ? "ld" : ""}"${f.round ? "" : r} data-a="video" data-src="${src}" data-mime="${esc(f.mime)}">${pk && !LOADED.has(pk) ? loadOv(f) : ""}${vidPoster(f)}<span class="ms">play_arrow</span>${total ? `<small>${mmss(total)}</small>` : ""}${clips ? `<i class="vparts">${clips.length} Teile</i>` : ""}</div>`;
  }
  return `<a class="file" href="${mediaUrl(f)}" download="${esc(f.name || "Datei")}"><span class="ms">attach_file</span><span>${esc(f.name || "Datei")}${f.size ? ` <small>${f.size > 1e6 ? (f.size / 1e6).toFixed(1) + " MB" : Math.round(f.size / 1e3) + " KB"}</small>` : ""}</span></a>`;
}
// Lesebestätigung wie in Beeper: ein Häkchen = gesendet, zwei (mint) = gelesen. Wer wann gelesen hat, steht unter Halten → Info.
// In der Blase nur noch die Uhr beim Senden; Gesendet/Gesehen steht einmal unter meiner letzten Nachricht (seenRow).
const ticks = (m) => m.mine && !m.deleted && m.pending && !m.sentAt ? `<span class="ms tick">${failed(m) ? "error" : "schedule"}</span>` : "";
// Gelesen gilt rückwirkend: WhatsApp & Co. hängen die Bestätigung nur an die neueste Nachricht. Ist die gelöscht (oder sonst
// nicht die letzte sichtbare), stünde sonst „Gesendet“ unter einer längst gelesenen Nachricht. Daher: eigene Bestätigung, sonst die
// einer späteren eigenen Nachricht aus demselben Chat (auch gelöscht); sonst gilt sie als gesehen, wenn die Person darauf reagiert,
// danach im selben Chat geschrieben oder (WhatsApp, auch bei abgeschalteter Lesebestätigung) zu tippen begonnen hat.
const WA_TYPED = new Map();   // Chat-ID → Unix-Sekunden: zuletzt „schreibt …“ / „nimmt Audio auf …“
function waTypedSeen(m) {
  if (!m?.mine || m.deleted || m.pending || !m.at) return null;
  const t = Date.parse(m.at);
  if (!t) return null;
  const c = cur();
  if (c?.type === "group" && !m.chat) return null;
  const sub = m.chat && c?.merged?.find((x) => x.id === m.chat);
  if (sub && !/whatsapp/i.test(sub.network || "")) return null;
  const at = WA_TYPED.get(m.chat || S.id) || (sub ? WA_TYPED.get(S.id) || 0 : 0);
  if (!at || Math.floor(t / 1000) > at) return null;
  return { name: c?.type === "group" ? "" : clean(c?.title || ""), at: new Date(at * 1000).toISOString(), via: "typing" };
}
function seenOf(L, id) {
  const i = L.findIndex((x) => x.id === id), m = L[i];
  if (!m || m.read_by?.length) return m;
  const later = L.slice(i + 1).filter((x) => !isSys(x) && (x.chat || "") === (m.chat || ""));
  const by = later.find((x) => x.mine && x.read_by?.length)?.read_by;
  if (by) return { ...m, read_by: by };
  if ((m.reactions || []).some((r) => !r.mine) || later.some((x) => !x.mine)) return { ...m, read_by: [{ name: "" }] };
  const ty = waTypedSeen(m);
  if (ty) return { ...m, read_by: [ty] };
  return m;
}
// Status jeder eigenen Nachricht neben der Uhrzeit (Wischen nach links), wie im Beeper-Bild: gestrichelter Kreis = gesendet, aber noch
// nicht angekommen; voller Kreis = angekommen (bzw. gesendet, wo das Netzwerk „angekommen“ nicht meldet); ausgefüllt in Akzentfarbe = gelesen.
// „Angekommen“ kennt nur WhatsApp (Zustellbestätigungen über den WhatsApp-Dienst, WA_DLV); gelesen gilt wie bei seenOf rückwirkend.
const WA_DLV = new Map();   // Chat-ID → { at, since } (Unix-Sekunden): angekommen bis at; seit since zählt der Dienst mit
let RC = null;
function rcRead() {   // je Chat: bis wann meine Nachrichten als gelesen gelten (einmal pro Zeichnen, nicht pro Blase)
  if (RC) return RC;
  RC = new Map(); queueMicrotask(() => { RC = null; });
  for (const x of S.msgs) {
    if (isSys(x) || x.pending || !x.at || !(x.mine ? x.read_by?.length : true)) continue;
    const k = x.chat || "", t = Date.parse(x.at) || 0;
    if (t > (RC.get(k) || 0)) RC.set(k, t);
  }
  return RC;
}
function rcState(m) {
  if (!m.mine || m.deleted || m.pending || !m.at) return "";
  const t = Date.parse(m.at) || 0;
  if (m.read_by?.length || (m.reactions || []).some((r) => !r.mine) || t <= (rcRead().get(m.chat || "") || 0) || waTypedSeen(m)) return "read";
  const d = WA_DLV.get(m.chat || S.id) || (m.chat ? null : cur()?.merged?.map((x) => WA_DLV.get(x.id)).find(Boolean));
  if (!d) return "ok";
  if (d.at && t / 1e3 <= d.at + 2) return "dlv";
  return t / 1e3 >= d.since ? "sent" : "ok";
}
const RC_T = { sent: "Gesendet, noch nicht angekommen", dlv: "Angekommen", read: "Gelesen", ok: "Gesendet" };
function rcIcon(m) {
  const k = rcState(m); if (!k) return "";
  const ring = k === "sent" ? '<circle cx="8" cy="8" r="6.6" fill="none" stroke="currentColor" stroke-width="1.4" stroke-dasharray="2.4 2.05" stroke-linecap="round"/>'
    : k === "read" ? '<circle cx="8" cy="8" r="7.3" fill="currentColor"/>' : '<circle cx="8" cy="8" r="6.6" fill="none" stroke="currentColor" stroke-width="1.4"/>';
  return `<svg class="rc rc-${k}" viewBox="0 0 16 16" role="img" aria-label="${RC_T[k]}"><title>${RC_T[k]}</title>${ring}<path d="M5.1 8.3l2 2 3.9-4.1" fill="none" stroke="${k === "read" ? "var(--on-accent)" : "currentColor"}" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>`;
}
// Neue Bestätigung (Live-Kanal) oder neu geladene Liste: nur die Symbole tauschen, nicht den Chat neu zeichnen
function rcRefresh() {
  for (const w of document.querySelectorAll("#msgs .bw.me")) {
    const st = w.querySelector(":scope > .st"), m = st && bubbleMsg(w); if (!m) continue;
    const old = st.querySelector(".rc"), html = rcIcon(m);
    if ((old?.outerHTML || "") === html) continue;
    if (old) old.remove();
    if (html) st.insertAdjacentHTML("afterbegin", html);
  }
}
function seenRefresh() {
  const el = document.querySelector("#msgs .seenrow[data-id]");
  if (!el) return;
  const only = activeOnly(), L = S.msgs.filter((m) => (!only || !m.chat || m.chat === only) && !memberNoise(m));
  const m = seenOf(L, el.dataset.id); if (!m) return;
  const html = seenRow(m);
  if (el.outerHTML !== html) el.outerHTML = html;
}
function waDlvSet(items) {
  let hit = false;
  for (const [id, v] of Object.entries(items || {})) {
    if (v && v.since) WA_DLV.set(id, v); else WA_DLV.delete(id);
    if (id === S.id || cur()?.merged?.some((x) => x.id === id)) hit = true;
  }
  if (hit) rcRefresh();
}
function waTypedSet(items) {
  let hit = false;
  for (const [id, v] of Object.entries(items || {})) {
    const at = Number(v) || 0;
    if (at > (WA_TYPED.get(id) || 0)) {
      WA_TYPED.set(id, at);
      if (id === S.id || cur()?.merged?.some((x) => x.id === id)) hit = true;
    }
  }
  if (hit) { rcRefresh(); seenRefresh(); }
}
function seenRow(m) {
  const r = (m.read_by || []).map((x) => clean(x.name)).filter(Boolean);
  const grp = cur()?.type === "group";
  const t = !m.read_by?.length ? "Gesendet" : grp && r.length ? `Gesehen von ${esc(r.length > 4 ? `${r.slice(0, 4).join(", ")} +${r.length - 4}` : r.join(", "))}` : "Gesehen";
  const via = m.read_by?.length && m.read_by.every((x) => x.via === "typing") ? ' title="Über „schreibt …“ erkannt"' : "";
  return `<div class="seenrow ${m.read_by?.length ? "read" : ""}" data-id="${esc(m.id || "")}"${via}><span class="ms">${m.read_by?.length ? "done_all" : "check"}</span>${t}</div>`;
}
// Antworten wie in Beeper: über der Blase wer wem geantwortet hat, darunter die zitierte Nachricht gedimmt als kleine Blase,
// an der Seite eine dünne Linie, die beides verbindet. Antippen springt zur Nachricht.
function replyHead(m, net = null, adj = false) {   // net: im gemeinsamen Verlauf die Farbe des Netzwerks dieser Nachricht
  const dn = net !== null ? ` data-net="${net}"` : "";
  const q = S.msgs.find((x) => x.id === m.reply_to);
  // Zitierte Nachricht steht direkt darüber: kein zweites Zitat, nur ein kurzer Bogen von ihr nach unten (wie in Beeper)
  if (adj && q) return `<div class="rqrow adj ${adj === "adjx" ? "x" : ""} ${q.mine ? "r" : "l"} ${m.mine ? "me" : "them"} ${cur()?.type === "group" && !q.mine ? "grp" : ""}"${dn} data-a="jump" data-id="${esc(m.reply_to)}" aria-label="Antwort auf die Nachricht darüber"><span class="rqline"></span></div>`;
  const f = q && !q.deleted && q.files[0];
  const th = !q?.text && f && !f.sticker && f.src && (f.kind === "image" || f.kind === "video")
    ? (f.kind === "image" || f.poster ? `<img class="rq-th" loading="lazy" alt="" src="${mediaUrl(f.kind === "image" ? f : { src: f.poster })}">`
      : `<video class="rq-th" preload="metadata" muted playsinline src="${mediaUrl(f)}#t=0.1"></video>`) + (f.kind === "video" ? '<span class="ms">play_arrow</span>' : "") : "";
  if (th) return `<div class="rqrow ${q.mine ? "r" : "l"} ${m.mine ? "me" : "them"} ${cur()?.type === "group" && !m.mine ? "grp" : ""}"${dn} data-a="jump" data-id="${esc(m.reply_to)}"><span class="rqline"></span><span class="rq-b th">${th}</span></div>`;
  const what = !q ? "Nachricht" : q.deleted ? "Gelöschte Nachricht" : q.text ? esc(quoteText(q).replace(/\s+/g, " ").slice(0, 200))
    : f ? ({ audio: "🎤 Sprachnachricht", video: "🎬 Video", image: f.sticker ? "Sticker" : "📷 Foto" }[f.kind] || `📎 ${esc(f.name || "Datei")}`) : "Nachricht";
  const side = q ? (q.mine ? "r" : "l") : (m.mine ? "r" : "l");   // die Pille steht dort, wo die zitierte Nachricht steht
  const grp = cur()?.type === "group" && !m.mine;
  return `<div class="rqrow ${side} ${m.mine ? "me" : "them"} ${grp ? "grp" : ""}"${dn} data-a="jump" data-id="${esc(m.reply_to)}"><span class="rqline"></span><span class="rq-b">${what}</span></div>`;
}
// Gesicherte Snaps (Server: snapkeep.rs): m.snapkeep = { saved, until }. Gespeichert = Schloss, bleibt; gelesen = Sanduhr mit Resttagen,
// danach ist der Snap ganz weg (Bild und Nachricht); ungelesen = nichts (läuft erst ab „gelesen“).
const snapDays = (m) => Math.max(0, Math.ceil((m.snapkeep.until - Date.now()) / 864e5));
function snapMk(m) {
  const k = m.snapkeep; if (!k) return "";
  if (k.saved) return '<span class="ms snapk on" title="Snap gespeichert – bleibt im Chat">lock</span>';
  if (!k.until) return "";
  const d = snapDays(m);
  return `<span class="snapk" title="Snap wird am ${fmtShort.format(new Date(k.until))} entfernt – lange drücken → „Snap speichern“"><span class="ms">hourglass_bottom</span>${d} T</span>`;
}
async function snapKeep(m, saved) {
  try {
    const r = await api(`/chats/${encodeURIComponent(cid(m))}/snaps/${encodeURIComponent(mid(m))}/keep`, { method: "POST", body: JSON.stringify({ saved }) });
    m.snapkeep = { saved: r.saved, until: r.until };
    drawMsgs();
    toast(saved ? "Snap gespeichert – bleibt im Chat" : "Nicht mehr gespeichert – wird in 30 Tagen entfernt");
  } catch (e) { toast(`Ging nicht: ${e.message}`); }
}
function tmLine(m) {   // klein in der Blase: Stift für „bearbeitet“ (Tippen auf die Blase zeigt den alten Text), Häkchen – das Netzwerk zeigt die Farbe, die Uhrzeit kommt beim Wischen nach links
  const bits = m.edit_failed && !m.deleted ? '<span class="efl">nicht bearbeitet</span>' : m.edited && !m.deleted ? `<span class="ms edi${S.openEdits?.has(m.id) ? " on" : ""}" title="Bearbeitet" aria-label="bearbeitet">edit</span>` : "";
  const t = ticks(m), bk = (isBm(m) ? `<span class="ms bmk" title="${esc(BM.get(bmKey(m))?.note || "Gemerkt")}">bookmark</span>` : "") + snapMk(m);
  return bits || t || bk ? `<span class="tm">${bk}${bits}${t}</span>` : "";
}
const edTap = (m) => m.edited && !m.deleted && !m.pending && !!m.prev?.length;   // bearbeitet und frühere Fassung bekannt: Tippen auf die Blase klappt sie auf
// Mehrere Bilder hintereinander (Album) als Stapel wie in Beeper: oben das erste, dahinter leicht verdreht die nächsten
// Snapchat teilt Videos in ~10-Sekunden-Stücke: aufeinanderfolgende reine Videos vom selben Absender werden ein Video
const vidOnly = (m) => m && !m.deleted && !m.pending && !m.text && !m.reply_to && m.files.length === 1 && m.files[0].kind === "video" && m.files[0].src;
const CLIPS = new Map();   // ID der ersten Nachricht → alle Stücke
// … aber nur bei Snapchat und nur, solange es in den Einstellungen an ist. Alles andere (z. B. mehrere WhatsApp-Videos) bleibt einzeln bzw. wird ein Album.
const msgNet = (m) => { const c = cur(); return netKey((c?.merged ? c.merged.find((x) => x.id === (m.chat || target())) : c)?.network); };
const snapClip = (m) => PREFS.snap_join && vidOnly(m) && msgNet(m) === "snapchat";
// Album: mehrere Bilder und/oder Videos hintereinander vom selben Absender
const stkOnly = (m) => !!m && !m.deleted && !m.text && m.files.length > 0 && m.files.every((f) => f.kind === "image" && f.sticker);   // nur Sticker: ohne Blase, wie bei WhatsApp
const picOnly = (m) => m && !m.deleted && !m.pending && !m.text && !m.reply_to && m.files.length && m.files.every((f) => (f.kind === "image" || f.kind === "video") && !f.sticker && !f.round && f.src) && !snapClip(m);   // Videokreise bleiben einzeln
const ALBUMS = new Map();   // ID der ersten Nachricht → alle Dateien des Albums (für die Übersicht)
// Vorschau im Chat: Vorschaubild von Beeper, sonst (z. B. Snapchat-Videos) das erste Bild des Videos selbst – nur die Metadaten und ein Bild werden geladen
// Ladeanzeige für Bilder und Videos: ein Lichtbogen in der Netzwerkfarbe läuft um die Kachel, in der Mitte Symbol und „… lädt“;
// dahinter das Bild selbst unscharf (es baut sich beim Laden auf) über einem weichen Farbschein. Ist es da, wird es scharf und die
// Anzeige blendet aus. Einmal Geladenes merkt LOADED – beim Neuzeichnen blinkt so nichts erneut auf.
const LOADED = new Set();
// Bildmaße, die Beeper nicht mitliefert: beim ersten Laden gemerkt. Beim Neuzeichnen steht das Bild so gleich in der richtigen Höhe da,
// statt erst als 180-px-Platzhalter zu kommen und dann zu wachsen (das schob den Verlauf beim Hochscrollen weg).
const DIMS_KEY = "chats-dims", DIMS = (() => { try { return new Map(JSON.parse(localStorage.getItem(DIMS_KEY) || "[]")); } catch { return new Map(); } })();
let dimsT = 0;
// Seitenverhältnis fürs Zeichnen: aus der Nachricht, sonst gemerkt (frühere Sitzung), sonst geschätzt (def). Geschätzt heißt: das Bild füllt
// den Rahmen (object-fit: cover) und der Rahmen bleibt so, bis die App neu startet – ein später erkanntes echtes Maß würde sonst beim
// nächsten Neuzeichnen den Verlauf verschieben.
const GUESS = new Set();
function mediaAr(url, w, h, def) {
  if (w && h) return { w, h, guess: false };
  const d = url && !GUESS.has(url) ? DIMS.get(url) : null;
  if (d) return { w: d[0], h: d[1], guess: false };
  if (url) GUESS.add(url);
  return { w: def[0], h: def[1], guess: true };
}
const arStyle = (a) => ` style="aspect-ratio:${a.w}/${a.h}${a.guess ? ";object-fit:cover" : ""}"`;
function dimsSet(url, w, h) {
  if (!url || url.startsWith("blob:") || DIMS.get(url)?.[0] === w) return;
  DIMS.delete(url); DIMS.set(url, [w, h]);
  // höchstens 200 (die Adressen sind lang) – localStorage teilt sich den Platz mit dem Nachrichten-Speicher
  clearTimeout(dimsT); dimsT = setTimeout(() => { try { localStorage.setItem(DIMS_KEY, JSON.stringify([...DIMS].slice(-200))); } catch { /* voll */ } }, 1500);
}
document.addEventListener("load", (e) => { const t = e.target; if (t.tagName === "IMG" && (t.classList.contains("pic") || t.parentElement?.classList.contains("lp-pic")) && t.naturalWidth && t.naturalHeight) dimsSet(t.getAttribute("src"), t.naturalWidth, t.naturalHeight); }, true);
const isSnapFile = (f) => /^SNAP-/i.test(f.name || "");
const loadOv = (f) => `<span class="plov" aria-hidden="true"><span class="ms">${isSnapFile(f) ? "photo_camera" : f.kind === "video" ? "videocam" : "image"}</span><span class="plt">${isSnapFile(f) ? "Snap" : f.kind === "video" ? "Video" : "Bild"} lädt …</span></span>`;
const vidPosterKey = (f) => f.poster ? mediaUrl({ src: f.poster }) : f.src || f.local ? `${mediaUrl(f)}#t=0.1` : "";
function loadedMedia(el, ok = true) {
  const box = el.closest(".pl, .vid"); if (!box?.classList.contains("ld")) return;
  if (ok) LOADED.add(el.tagName === "VIDEO" ? el.getAttribute("src") : el.getAttribute("src"));
  box.classList.remove("ld"); if (!ok) box.classList.add("lderr");
}
document.addEventListener("load", (e) => { const t = e.target; if (t.matches?.(".pl > img, .vid > img.poster")) loadedMedia(t); }, true);
document.addEventListener("loadeddata", (e) => { const t = e.target; if (t.matches?.(".vid > video.poster")) loadedMedia(t); if (t.matches?.("video.gifp")) GIF_OBS.observe(t); }, true);
// Darf die Seite nicht von selbst abspielen (ältere App: WebView verlangt ein Tippen), steht wieder der Play-Knopf da – Tippen öffnet das GIF
const gifNo = (v) => v.closest(".vid.gif")?.classList.add("nogo");
const GIF_OBS = new IntersectionObserver((es) => { for (const x of es) { if (!x.target.isConnected) GIF_OBS.unobserve(x.target); else if (x.isIntersecting) x.target.play().catch(() => gifNo(x.target)); else x.target.pause(); } });
document.addEventListener("error", (e) => { const t = e.target; if (t.matches?.(".pl > img, .vid > .poster")) loadedMedia(t, false); }, true);
const vidPoster = (f) => f.poster ? `<img class="poster" loading="lazy" alt="" src="${mediaUrl({ src: f.poster })}">`
  : f.src || f.local ? `<video class="poster" muted playsinline preload="metadata" tabindex="-1" aria-hidden="true" src="${esc(mediaUrl(f))}#t=0.1"></video>` : "";
const thumbOf = (f) => f.kind === "image" ? mediaUrl(f) : f.poster ? mediaUrl({ src: f.poster }) : "";
function stackHtml(fs) {   // Tipp aufs oberste Bild/Video öffnet es; Tipp daneben (Rand, Zahl, Knopf) die Übersicht des Albums
  const top = fs[0], r = top.w && top.h ? ` style="aspect-ratio:${top.w}/${top.h}"` : "";
  const front = top.kind === "video"
    ? `<div class="vid sk-top"${r} data-a="video" data-src="${esc(top.src)}" data-mime="${esc(top.mime)}">${vidPoster(top)}<span class="ms">play_arrow</span></div>`
    : `<img class="pic sk-top" loading="lazy" alt="Bild" data-a="zoom" data-src="${esc(top.src)}"${r} src="${mediaUrl(top)}">`;
  return `<div class="stackw" data-a="album"><div class="stack">${fs.slice(1, 3).reverse().map((f, i) => thumbOf(f) ? `<img class="sk sk${i}" loading="lazy" alt="" src="${thumbOf(f)}">` : `<i class="sk sk${i} skv"></i>`).join("")}
    ${front}<span class="skn">${fs.length}</span></div><button class="skgrid" type="button" aria-label="Alle ${fs.length} ansehen" title="Alle ansehen"><span class="ms">grid_view</span></button></div>`;
}
// Übersicht eines Albums: alle Bilder und Videos als Kacheln, mit eigener Adresse (…/album/<Nachricht>) – Zurück schließt sie
function albumView(id) {
  const fs = ALBUMS.get(id); if (!fs) return false;
  document.querySelector(".album")?.remove();
  const m = S.msgs.find((x) => x.id === id), who = m ? (m.mine ? "Du" : clean(m.sender) || clean(cur()?.title || "")) : "";
  const d = document.createElement("div"); d.className = "album";
  d.innerHTML = `<div class="al-top"><button class="icon-btn" data-al="close" aria-label="Zurück"><span class="ms">arrow_back</span></button><div class="lb-info"><b>${esc(who)}</b><small>${fs.length} Medien${m?.at ? ` · ${fmtDay.format(new Date(m.at))}, ${fmtTime.format(new Date(m.at))}` : ""}</small></div></div>
    <div class="al-grid">${fs.map((f, i) => `<button type="button" class="al-tile" data-i="${i}">${thumbOf(f) ? `<img loading="lazy" alt="" src="${thumbOf(f)}">` : ""}${f.kind === "video" ? `<span class="ms">play_arrow</span>${f.duration ? `<small>${mmss(f.duration)}</small>` : ""}` : ""}</button>`).join("")}</div>`;
  const close = (fromHistory) => { if (fromHistory !== true) ovClosed(); d.classList.add("out"); setTimeout(() => d.remove(), 180); };
  d.addEventListener("click", (e) => {
    if (e.target.closest("[data-al=close]")) return close();
    const t = e.target.closest(".al-tile"); if (!t) return;
    const f = fs[+t.dataset.i];
    d.remove();   // das Bild/Video übernimmt die Adresse; Zurück führt von dort in den Chat
    if (f.kind === "video") { t.dataset.src = f.src; t.dataset.mime = f.mime || ""; playVideo(t); } else gallery(f.src);
  });
  addEventListener("keydown", function k(e) { if (!d.isConnected) return removeEventListener("keydown", k); if (e.key === "Escape" && !document.querySelector(".lightbox, .vp")) close(); });
  document.body.append(d);
  ovOpen(`album/${encodeURIComponent(id)}`, () => close(true));
  return true;
}
// Gruppen: Name steht wie bei Signal frei über der ersten Blase einer Folge, jede Person mit eigener Farbe
const WHO_COLORS = ["#f28b82", "#fbbc04", "#81c995", "#78d9ec", "#8ab4f8", "#c58af9", "#ff8bcb", "#fcad70", "#a8dab5", "#d7aefb"];
const whoColor = (k) => { let h = 0; for (const ch of String(k || "")) h = (h * 31 + ch.charCodeAt(0)) | 0; return WHO_COLORS[Math.abs(h) % WHO_COLORS.length]; };
// Videos von Instagram, YouTube und TikTok direkt hier abspielen (Instagram direkt im Video-Player, sonst eingebetteter Player)
function embedOf(u) {
  let m;
  if ((m = /instagram\.com\/(?:[\w.]+\/)?(reels?|p|tv)\/([\w-]+)/i.exec(u || ""))) return { src: `https://www.instagram.com/${m[1] === "p" ? "p" : "reel"}/${m[2]}/embed/`, name: "Instagram", play: m[1] !== "p", videoUrl: m[1] !== "p" ? u : "" };
  if ((m = /(?:youtube\.com\/(?:watch\?(?:[^#]*&)?v=|shorts\/|embed\/|live\/)|youtu\.be\/)([\w-]{11})/i.exec(u || ""))) return { src: `https://www.youtube-nocookie.com/embed/${m[1]}?autoplay=1&playsinline=1&rel=0`, name: "YouTube", play: true };
  if ((m = /tiktok\.com\/@[\w.-]+\/video\/(\d+)/i.exec(u || ""))) return { src: `https://www.tiktok.com/embed/v2/${m[1]}`, name: "TikTok", play: true };
  return null;
}
const URL_RE = /https?:\/\/[^\s<>"')\]]+/g;
const lk = (u) => String(u || "").trim().toLowerCase().replace(/^https?:\/\/(www\.)?/, "").replace(/[?#].*$/, "").replace(/\/+$/, "");
// Besteht der Text nur aus einem Link (Instagram schickt ihn doppelt: „url (url?id=…)“)? → die Adresse, sonst ""
function soleLink(m) {
  const us = (m.text || "").match(URL_RE) || [];
  if (!us.length || (m.text || "").replace(URL_RE, "").replace(/[\s()]/g, "") || new Set(us.map(lk)).size !== 1) return "";
  return us.sort((a, b) => a.length - b.length)[0].replace(/[.,!?:;]+$/, "");
}
const host = (u) => { try { return new URL(u).hostname.replace(/^www\./, ""); } catch { return ""; } };
// Geteilter Instagram-Beitrag: Beeper schickt ihn als EINE Nachricht – das Bild des Beitrags als Datei und als Text „Benutzername Beschreibung“, direkt dahinter (ohne Leerzeichen)
// der Link und gleich noch einmal „(Link?…)“. Daran erkennt man das Teilen (getippte Links haben die Klammer nicht). Reine Links (Reels) macht soleLink().
// Instagram-Story (Erwähnung, Antwort, Reaktion): Beeper liefert Bild/Video + „https://instagram.com/stories/<name>/<id>?… Mentioned you in their story“.
// Daraus wird eine Karte wie bei geteilten Beiträgen: Story-Bild hochkant, darunter wer was gemacht hat – ohne den rohen Link.
const IG_STORY = /(https?:\/\/(?:www\.)?instagram\.com\/stories\/([a-z0-9._]{1,30})\/(\d+)[^\s)]*)/i;
const IG_STORY_ALL = /\(\s*https?:\/\/(?:www\.)?instagram\.com\/stories\/[^\s)]*\s*\)|https?:\/\/(?:www\.)?instagram\.com\/stories\/[^\s)]*/gi;
function igStory(m) {
  if (m?.story) return { feed: true, url: `https://www.instagram.com/stories/${m.story.user}/${m.story.pk}/`, user: m.story.user, what: "feed", note: m.story.caption || "",
    name: m.story.name || m.story.user, close: !!m.story.close, state: m.story.state || "live", expires: m.story.expires || "", liked: !!m.story.liked, pk: m.story.pk, saved: !!m.story.saved };
  if (!m || m.deleted || m.pending || !m.text) return null;
  const x = IG_STORY.exec(m.text); if (!x) return null;
  let rest = m.text.replace(IG_STORY_ALL, " ").trim(), what = "story";   // der Link kommt oft doppelt: „Link (Link?reel_id=…)“
  const phr = [[/mentioned you in (?:their|his|her) story/i, "mention"], [/replied to (?:your|their) story/i, "reply"], [/reacted (?:with \S+ )?to (?:your|their) story/i, "react"]];
  for (const [re, k] of phr) if (re.test(rest)) { what = k; rest = rest.replace(re, "").trim(); break; }
  return { url: x[1], user: x[2], what, note: rest.replace(/^[:\s–-]+/, "").trim() };
}
function storyHtml(m, st) {
  const f = m.files.find((x) => (x.kind === "image" || x.kind === "video") && x.src && !x.sticker);
  const title = clean(cur()?.title || "");
  const label = st.what === "mention" ? (m.mine ? `Du hast ${title ? esc(title) : "jemanden"} in deiner Story erwähnt` : "Hat dich in der Story erwähnt")
    : st.what === "reply" ? (m.mine ? "Du hast auf die Story geantwortet" : "Hat auf deine Story geantwortet")
    : st.what === "react" ? (m.mine ? "Du hast auf die Story reagiert" : "Hat auf deine Story reagiert")
    : st.feed ? `📖 Story von ${esc(clean(st.name))}` : "Story";
  const r = f?.w && f?.h ? ` style="aspect-ratio:${f.w}/${f.h}"` : ' style="aspect-ratio:9/16"';
  const pic = !f ? "" : f.kind === "video" ? fileHtml(f)
    : `<button type="button" class="lp-pic" data-a="zoom" data-src="${esc(f.src)}"><img loading="lazy" alt=""${r} src="${mediaUrl(f)}"></button>`;
  // Eigene Storys (im Betrachter gespeichert): grün bei Enge Freunde, gelöscht/abgelaufen bleibt sichtbar mit Hinweis
  const stTag = !st.feed ? "" : st.state === "deleted" ? '<span class="ig-state del"><span class="ms">delete</span>Story gelöscht</span>'
    : st.state === "expired" ? '<span class="ig-state"><span class="ms">history</span>Abgelaufen</span>'
    : st.expires ? `<span class="ig-state live"><span class="ms">schedule</span>Noch bis ${fmtTime.format(new Date(st.expires))}</span>` : "";
  const cf = st.feed && st.close ? '<span class="ig-close"><span class="ms">star</span>Enge Freunde</span>' : "";
  const like = st.feed && st.state === "live" && storyLive(m) ? likeBtn(m.id, st.pk, st.liked) : "";
  const small = st.feed ? `@${esc(st.user)}${cf ? "" : " · Story"}${st.saved ? " · gespeichert" : ""}` : `@${esc(st.user)} · Story`;
  return `<div class="lp share igcard igstory${st.feed ? " feed" : ""}${st.close ? " close" : ""}${st.feed && st.state !== "live" ? " over" : ""}">${pic}<div class="ig-txt"><a class="ig-head" href="${esc(st.url)}" target="_blank" rel="noopener noreferrer"><span class="ig-ic" aria-hidden="true">${netMark("instagram")}</span><span class="st-t"><b>${label}</b><small>${small}</small></span><span class="ms">open_in_new</span></a>${cf || stTag || like ? `<div class="ig-tags">${cf}${stTag}${like}</div>` : ""}${st.note ? `<p class="ig-cap">${autolink(esc(st.note))}</p>` : ""}</div></div>`;
}
// Geteiltes Instagram-Profil: „Shared Kati's profile: @justkati2024 (https://www.instagram.com/justkati2024)“ + Link-Vorschau der Seite.
// Daraus eine Profil-Karte: rundes Bild, Name, @Name, Follower/gefolgt/Beiträge und „Profil ansehen“.
const IG_PROFILE = /^\s*shared\s+(.+?)['’]s?\s+profile:?\s*@([a-z0-9._]{1,30})\s*\(\s*(https?:\/\/(?:www\.)?instagram\.com\/[^\s)]+)\s*\)\s*$/i;
function igProfile(m) {
  if (!m || m.deleted || m.pending || !m.text) return null;
  const x = IG_PROFILE.exec(m.text); if (!x) return null;
  const l = (m.links || []).find((y) => lk(y.url) === lk(x[3])) || (m.links || []).find((y) => /instagram\.com/i.test(y.url));
  const name = (l?.title && /^(.+?)\s*\(@/.exec(l.title)?.[1]) || x[1];
  const stats = (l?.summary || "").split(/\s[–-]\s/)[0].replace(/,\s*/g, " · ").trim();
  return { name: name.trim(), user: x[2], url: x[3], img: l?.img ? (l.ext || mediaUrl({ src: l.img })) : "", stats: /\d/.test(stats) ? stats : "" };
}
function profileHtml(m, p) {
  const av = p.img ? `<img loading="lazy" alt="" src="${p.img}">` : `<span>${esc((p.name || p.user).slice(0, 1).toUpperCase())}</span>`;
  return `<div class="lp share igprof"><small class="pf-h">${netMark("instagram")}${m.mine ? "Du hast ein Profil geteilt" : "Hat ein Profil geteilt"}</small>
    <a class="pf" href="${esc(p.url)}" target="_blank" rel="noopener noreferrer"><span class="pf-av">${av}</span><span class="pf-t"><b>${esc(clean(p.name))}</b><small>@${esc(p.user)}</small>${p.stats ? `<small class="pf-st">${esc(p.stats)}</small>` : ""}</span></a>
    <a class="pf-btn" href="${esc(p.url)}" target="_blank" rel="noopener noreferrer">Profil ansehen</a></div>`;
}
const IG_SHARE = /^([\s\S]*?)(https?:\/\/(?:www\.)?instagram\.com\/(p|reels?|tv)\/([\w-]+)\/?)(?:\?[^\s)]*)?\s*\(\s*https?:\/\/(?:www\.)?instagram\.com\/[^\s)]+\s*\)\s*$/i;
function igShare(m) {
  if (!m || m.deleted || m.pending || !m.text) return null;
  const x = IG_SHARE.exec(m.text), pre = x && x[1].trim();
  if (!pre) return null;
  const who = /^([a-z0-9._]{1,30})(?:\s+([\s\S]*))?$/.exec(pre);   // der Benutzername steht vorn (Instagram: nur Kleinbuchstaben, Ziffern, Punkt, Unterstrich)
  return { url: x[2].replace(/\/?$/, "/"), kind: x[3].toLowerCase(), author: who ? who[1] : "", caption: (who ? who[2] || "" : pre).trim() };
}
// Text einer Nachricht für Zitate und die Antwortleiste: bei einem geteilten Beitrag „Name · Beschreibung“ statt zwei roher Links
const quoteText = (m) => { if (m?.story) return `📖 Story von ${clean(m.story.name || m.story.user)}`; if (igStory(m)) return "📷 Instagram-Story"; const pf = igProfile(m); if (pf) return `👤 ${pf.name} (@${pf.user})`; const g = igShare(m); return g ? [g.author, g.caption].filter(Boolean).join(" · ") || "Instagram-Beitrag" : callText(m.text || ""); };
const igPic = (m) => igShare(m) && m.files.length === 1 && m.files[0].kind === "image" && !m.files[0].sticker && m.files[0].src ? m.files[0] : null;   // das echte Bild des Beitrags
const IGOPEN = new Set();   // Beschreibungen, die aufgeklappt sind (Nachrichten-IDs)
function igHtml(m, ig, pic) {   // eine Karte: Bild in echtem Seitenverhältnis, darunter Name und Beschreibung (nicht das zugeschnittene Vorschaubild der Seite und nicht die Link-Zeilen)
  const e = embedOf(ig.url), l = !pic && (m.links || []).find((x) => lk(x.url) === lk(ig.url) && (x.img || x.title));
  const img = pic ? mediaUrl(pic) : l?.img ? (l.ext || mediaUrl({ src: l.img })) : "";
  const w = pic ? pic.w : l?.w, h = pic ? pic.h : l?.h, r = img ? arStyle(mediaAr(img, w, h, [4, 5])) : "";
  const shot = !img ? "" : pic ? (e?.videoUrl
    ? `<button type="button" class="lp-pic" data-a="igvideo" data-url="${esc(ig.url)}"><img loading="lazy" alt=""${r} src="${img}"><span class="ms">play_arrow</span></button>`
    : `<button type="button" class="lp-pic" data-a="zoom" data-src="${esc(pic.src)}"><img loading="lazy" alt=""${r} src="${img}"></button>`)
    : `<a class="lp-pic" href="${esc(ig.url)}" target="_blank" rel="noopener noreferrer"><img loading="lazy" alt=""${r} src="${img}"></a>`;
  const cap = ig.caption ? `<p class="ig-cap${IGOPEN.has(m.id) ? " open" : ""}" data-a="igcap" data-id="${esc(m.id)}">${autolink(esc(ig.caption))}</p>` : "";
  return `<div class="lp share igcard">${shot}<div class="ig-txt"><a class="ig-head" href="${esc(ig.url)}" target="_blank" rel="noopener noreferrer"><span class="ig-ic" aria-hidden="true">${netMark("instagram")}</span><b>${esc(ig.author || "Instagram")}</b><span class="ms" aria-label="Auf Instagram öffnen">open_in_new</span></a>${cap}<small>Instagram-${e?.play ? "Video" : "Beitrag"}</small></div></div>`;
}
function lpHtml(l, pic = null) {   // pic: Vorschaubild aus dem Anhang (schärfer als das der Webseite)
  const e = embedOf(l.url), img = pic ? mediaUrl(pic) : l.img ? (l.ext || mediaUrl({ src: l.img })) : "";
  const w = pic ? pic.w : l.w, h = pic ? pic.h : l.h, r = img ? arStyle(mediaAr(img, w, h, [191, 100])) : "";   // ohne Maß: übliches Vorschaubild 1,91 : 1
  const shot = img ? (e ? `<button type="button" class="lp-pic" data-a="${e.videoUrl ? "igvideo" : "embed"}" data-url="${esc(l.url)}"><img loading="lazy" alt=""${r} src="${img}"><span class="ms">${e.play ? "play_arrow" : "open_in_full"}</span></button>`
    : pic ? `<button type="button" class="lp-pic" data-a="zoom" data-src="${esc(pic.src)}"><img loading="lazy" alt=""${r} src="${img}"></button>`
    : `<a class="lp-pic" href="${esc(l.url)}" target="_blank" rel="noopener noreferrer"><img loading="lazy" alt=""${r} src="${img}"></a>`) : "";
  const title = l.title || (e ? `${e.name}-${e.play ? "Video" : "Beitrag"}` : host(l.url));
  return `<div class="lp${pic ? " share" : ""}">${shot}<a class="lp-txt" href="${esc(l.url)}" target="_blank" rel="noopener noreferrer"><b>${esc(title)}</b>${l.summary ? `<i>${esc(l.summary)}</i>` : ""}<small>${esc(host(l.url))}</small></a></div>`;
}
// Systemhinweis („X left the chat“, „You and Y started a Snapstreak“ – der Dienst setzt m.sys): keine Blase, nur eine kleine graue Zeile in der Mitte
const isSys = (m) => !!m && (m.sys || m.type === "NOTICE") && !m.deleted && !!m.text && !m.pending && !ownChat(S.id) && !callOf(m) && !onceOf(m) && !otpOf(m) && !inviteOf(m);
// Anruf: Die Brücken liefern ihn nur als englischen Hinweis („Incoming call. Use the WhatsApp app to answer.“, „Incoming video call …“,
// „Missed call“). Daraus wird eine eigene Karte im Chat (Antippen öffnet den Chat in der App) und deutscher Text in Vorschau und Zitat.
const CALL_RE = /^(incoming|missed)\s+(group\s+)?(video\s+|voice\s+|audio\s+)?call\b\.?(\s+use the [\w ]{1,20} app to (answer|join)\.?)?$/i;
function callOf(m) {
  const t = typeof m === "string" ? m : m && !m.deleted && !m.files?.length ? m.text : "";
  const x = CALL_RE.exec(String(t || "").trim());
  return x ? { missed: /^missed/i.test(x[1]), group: !!x[2], video: /video/i.test(x[3] || "") } : null;
}
// Einmalansicht (WhatsApp & Instagram): „You received a view once …“ bzw. „This photo can only be viewed once. Use the Instagram app to view.“
// – daraus wird eine richtige Blase (Karte wie beim Anruf), Antippen öffnet den Chat direkt in WhatsApp bzw. Instagram
const ONCE_WA = /^you (received|sent) a view once (message|photo|video|voice message)\b[^]{0,160}$/i;
const ONCE_IG = /^this (photo|video|voice message|audio|media|message) can only be (?:viewed|replayed) once\b[^]{0,200}$/i;
function onceOf(m) {
  const t = typeof m === "string" ? m : m && !m.deleted && !m.files?.length ? m.text : "";
  const s = String(t || "").trim();
  let x = ONCE_WA.exec(s);
  if (x) return { once: true, sent: /^sent/i.test(x[1]), kind: x[2].toLowerCase() };
  x = ONCE_IG.exec(s);
  if (x) return { once: true, sent: typeof m === "object" && !!m?.mine, kind: x[1].toLowerCase() };
  return null;
}
// Einmalcode (WhatsApp): „You received a one-time passcode. For added security, you can only see it on your primary device for WhatsApp. Learn more (…)“
const OTP_RE = /^you received a one-time (?:pass)?code\b[^]{0,300}$/i;
function otpOf(m) {
  const t = typeof m === "string" ? m : m && !m.deleted && !m.files?.length ? m.text : "";
  return OTP_RE.test(String(t || "").trim()) ? { otp: true } : null;
}
// Gruppeneinladung (WhatsApp): „Einladung zu meiner WhatsApp-Gruppe<hr>This invitation to join "Name" expires at … Reply to this message with !wa accept…“
const INVITE_RE = /^(?:([\s\S]*?)(?:<hr\s*\/?>|\n+|\s+))?This invitation to join "([^"\n]+)"(?:\s+expires at (\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}:\d{2}(?:\s*[+-]\d{4}\s*UTC|\s*UTC|Z)?))?\.?(?:\s+Reply to this message[\s\S]{0,80})?\s*$/i;
function inviteOf(m) {
  const t = typeof m === "string" ? m : m && !m.deleted && !m.files?.length ? m.text : "";
  const s = String(t || "").trim();
  const x = INVITE_RE.exec(s);
  if (!x || (!x[3] && !/reply to this message with\s+!\S+\s+accept/i.test(s))) return null;
  let exp = null;
  if (x[3]) {
    const iso = x[3].trim().replace(/\s+\+0000\s*UTC$/i, "Z").replace(/\s+UTC$/i, "Z").replace(/^(\d{4}-\d{2}-\d{2})\s+/, "$1T").replace(/\s+([+-]\d{2})(\d{2})$/, "$1:$2");
    const d = new Date(iso);
    if (!Number.isNaN(d.getTime())) exp = d;
  }
  return { group: x[2].trim(), caption: (x[1] || "").trim(), exp, expired: exp ? exp.getTime() < Date.now() : false };
}
// Weitergeleitet (Telegram u. a.): „Forwarded message from @Name\n…“ → kleine Kopfzeile „Weitergeleitet von …“ statt englischer Textzeile
const FWD_NL = /^Forwarded(?: message)? from ([^\n]{1,120})\n([\s\S]*)$/;
const FWD_AT = /^Forwarded(?: message)? from (@\S+)\s+([\s\S]+)$/;
const FWD_ONLY = /^Forwarded(?: message)? from ([^\n]{1,120})$/;
const FWD_ANON = /^Forwarded(?: message)?:?\n([\s\S]+)$/;
function fwdOf(text) {
  const s = String(text || "");
  let x = FWD_NL.exec(s); if (x) return { from: x[1].trim(), rest: x[2] };
  x = FWD_AT.exec(s); if (x) return { from: x[1].trim(), rest: x[2] };
  x = FWD_ONLY.exec(s); if (x) return { from: x[1].trim(), rest: "" };
  x = FWD_ANON.exec(s); if (x) return { from: "", rest: x[1] };
  return null;
}
const fwdHead = (f) => `<span class="fwd-h"><span class="ms" aria-hidden="true">forward</span>Weitergeleitet${f.from ? ` von ${esc(f.from)}` : ""}</span>`;
const onceName = (k) => k.kind === "photo" ? "Foto zur einmaligen Ansicht" : k.kind === "video" ? "Video zur einmaligen Ansicht" : k.kind === "voice message" || k.kind === "audio" ? "Sprachnachricht zur einmaligen Ansicht" : "Einmalansicht";
const callName = (k) => `${k.missed ? "Verpasster " : ""}${k.group ? "Gruppenanruf" : k.video ? "Videoanruf" : k.missed ? "Anruf" : "Sprachanruf"}`;
function callText(t) {   // für Vorschau, Zitat, Suche
  const k = callOf(t); if (k) return `${k.video ? "📹" : "📞"} ${callName(k)}`;
  const o = onceOf(t); if (o) return `① ${onceName(o)}`;
  const p = otpOf(t); if (p) return "🔑 Einmalcode";
  const inv = inviteOf(t); if (inv) return `👥 Gruppeneinladung: „${inv.group}“`;
  const fwd = fwdOf(t); if (fwd) {
    const r = fwd.rest.replace(/\s+/g, " ").trim(), h = fwd.from ? `↪ Weitergeleitet von ${fwd.from}` : "↪ Weitergeleitet";
    return r ? `${h}: ${r}` : h;
  }
  return sysText(t);
}
function callHtml(m, k) {
  const net = msgNet(m), appN = NET_NAME[net] || "der App", mc = cur()?.merged;
  // im gemeinsamen Verlauf: der Teil-Chat dieser Nachricht (sonst der WhatsApp-/Instagram-Teil), damit genau dieser Chat in der App aufgeht
  const chat = m.chat || (mc ? (mc.find((x) => netKey(x.network) === net) || {}).id || "" : "");
  const tm = m.at ? fmtTime.format(new Date(m.at)) : "";   // die Uhrzeit ist beim Anruf das Wichtigste: gleich auf der Karte
  const name = k.otp ? "Einmalcode" : k.once ? onceName(k) : callName(k);
  const sub = [tm, canOpenApp(net) ? `In ${appN} öffnen` : k.otp ? `Nur in ${appN} sichtbar` : k.once ? (k.sent ? "Von einem anderen Gerät gesendet" : `Nur in ${appN} zu öffnen`) : ""].filter(Boolean).join(" · ");
  const ic = k.otp ? "key" : k.once ? "counter_1" : k.video ? "videocam" : k.missed ? "phone_missed" : "call";
  const inner = `<span class="cc-ic${k.missed ? " miss" : ""}${k.once ? " once" : ""}"><span class="ms">${ic}</span></span><span class="cc-t"><b>${esc(name)}</b><small>${esc(sub)}</small></span>`;
  return canOpenApp(net) ? `<button type="button" class="callcard" data-a="openapp" data-chat="${esc(chat)}" aria-label="${esc(`${name} – in ${appN} öffnen`)}">${inner}<span class="ms cc-go" aria-hidden="true">chevron_right</span></button>`
    : `<span class="callcard">${inner}</span>`;
}
const fmtInvExp = new Intl.DateTimeFormat("de-DE", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
function inviteHtml(m, inv, delMk = "") {
  const net = msgNet(m), appN = NET_NAME[net] || "der App", mc = cur()?.merged;
  const chat = m.chat || (mc ? (mc.find((x) => netKey(x.network) === net) || {}).id || "" : "");
  const expTxt = inv.exp ? `${fmtInvExp.format(inv.exp)} Uhr` : "";
  const st = inv.expired ? '<span class="inv-st exp">Einladung abgelaufen</span>'
    : !delMk && canOpenApp(net) ? `<button type="button" class="inv-st act" data-a="openapp" data-chat="${esc(chat)}" aria-label="${esc(`Gruppeneinladung „${inv.group}“ in ${appN} öffnen`)}"><span>In ${esc(appN)} öffnen${expTxt ? ` · bis ${esc(expTxt)}` : ""}</span><span class="ms" aria-hidden="true">chevron_right</span></button>`
    : `<span class="inv-st">${expTxt ? `Gültig bis ${esc(expTxt)}` : "Einladung aktiv"}</span>`;
  const cap = inv.caption ? `<span class="inv-cap">${autolink(esc(inv.caption))}${delMk}</span>` : delMk ? `<span class="inv-cap">${delMk}</span>` : "";
  return `<div class="invcard"><div class="inv-h"><span class="cc-ic inv"><span class="ms">groups</span></span><span class="cc-t"><b>${esc(inv.group)}</b><small>${esc(`${appN}-Gruppeneinladung`)}</small></span></div>${st}${cap}</div>`;
}
// Umfrage mit Ergebnissen (WhatsApp/Signal): Antworten, Stimmen und Namen kommen aus Beepers Datenbank (snapdb.polls, BEEPER_SSH).
// Balken wie in WhatsApp: Anteil an allen, die abgestimmt haben. Eigene Wahl mit gefülltem Haken. Abstimmen geht nur in der App.
function pollHtml(m, p, appN, openBtn) {
  const tot = p.total || 0, multi = p.max > 1;
  const opts = p.opts.map((o) => {
    const pct = tot ? Math.round((o.n / tot) * 100) : 0;
    const who = o.who?.length ? `<small class="po-who">${esc(o.who.slice(0, 4).join(", "))}${o.who.length > 4 ? ` +${o.who.length - 4}` : ""}</small>` : "";
    return `<div class="po${o.me ? " me" : ""}"><span class="ms po-ck" aria-hidden="true">${o.me ? (multi ? "check_box" : "check_circle") : (multi ? "check_box_outline_blank" : "radio_button_unchecked")}</span>`
      + `<span class="po-b"><span class="po-r"><span class="po-t">${mentionHtml(autolink(esc(o.t)))}</span><b class="po-n">${o.n}</b></span>`
      + `<span class="po-bar"><i style="width:${pct}%"></i></span>${who}</span></div>`;
  }).join("");
  const head = `${p.final ? "Beendete Umfrage" : "Umfrage"}${multi ? " · Mehrfachauswahl" : ""}`;
  return `<div class="poll rich"><span class="poll-h"><span class="ms">ballot</span>${head}</span><span class="poll-q">${mentionHtml(autolink(esc(p.q || m.text)))}</span>`
    + `<div class="po-list">${opts}</div><span class="poll-n">${tot === 1 ? "1 Stimme" : `${tot} Stimmen`} · Abstimmen in ${esc(appN)}</span>${openBtn}</div>`;
}
function fmtDurEn(raw) {
  return String(raw || "").trim()
    .replace(/\b(\d+)\s*seconds?\b/gi, (_, n) => `${n} ${n === "1" ? "Sekunde" : "Sekunden"}`)
    .replace(/\b(\d+)\s*minutes?\b/gi, (_, n) => `${n} ${n === "1" ? "Minute" : "Minuten"}`)
    .replace(/\b(\d+)\s*hours?\b/gi, (_, n) => `${n} ${n === "1" ? "Stunde" : "Stunden"}`)
    .replace(/\b(\d+)\s*days?\b/gi, (_, n) => `${n} ${n === "1" ? "Tag" : "Tage"}`)
    .replace(/\b(\d+)\s*weeks?\b/gi, (_, n) => `${n} ${n === "1" ? "Woche" : "Wochen"}`);
}
// Englische Systemhinweise der Brücken (WhatsApp, Instagram, Signal, Snapchat) sauber auf Deutsch anzeigen
function sysText(t) {
  const s = String(t || "").trim();
  if (!s) return s;
  let x;
  if ((x = /^Automatically enabled disappearing message timer \(([^)]+)\)(?: because .*)?\.?$/i.exec(s))) return `Nachrichtendauer automatisch aktiviert (${fmtDurEn(x[1])})`;
  if (/^Automatically disabled disappearing message timer(?: because .*)?\.?$/i.test(s)) return "Nachrichtendauer automatisch deaktiviert";
  if ((x = /^(.+?) (?:set|updated|changed) (?:the )?disappearing messages? timer to ([^.]+)\.?$/i.exec(s))) return `${x[1]} hat die Nachrichtendauer auf ${fmtDurEn(x[2])} eingestellt`;
  if ((x = /^(.+?) (?:turned off|disabled) disappearing messages?\.?$/i.exec(s))) return `${x[1]} hat verschwindende Nachrichten deaktiviert`;
  if ((x = /^(.+?) (?:turned on|enabled) disappearing messages?(?: \(([^)]+)\))?\.?$/i.exec(s))) return `${x[1]} hat verschwindende Nachrichten aktiviert${x[2] ? ` (${fmtDurEn(x[2])})` : ""}`;
  if (/^Disappearing messages? (?:were |was )?(?:turned off|disabled)\.?$/i.test(s)) return "Verschwindende Nachrichten wurden deaktiviert";
  if ((x = /^Disappearing messages? (?:were |was )?(?:turned on|enabled)(?: \(([^)]+)\))?\.?$/i.exec(s))) return `Verschwindende Nachrichten wurden aktiviert${x[1] ? ` (${fmtDurEn(x[1])})` : ""}`;
  if (/^Pinned a message\.?$/i.test(s)) return "Hat eine Nachricht angepinnt";
  if ((x = /^(.+?) pinned a message\.?$/i.exec(s))) return `${x[1]} hat eine Nachricht angepinnt`;
  if ((x = /^(.+?) unpinned a message\.?$/i.exec(s))) return `${x[1]} hat eine Nachricht losgelöst`;
  if ((x = /^(.+?) joined the (?:chat|group)\.?$/i.exec(s))) return `${x[1]} ist dem Chat beigetreten`;
  if ((x = /^(.+?) left the (?:chat|group)\.?$/i.exec(s))) return `${x[1]} hat den Chat verlassen`;
  if ((x = /^(.+?) was invited to the (?:chat|group)\.?$/i.exec(s))) return `${x[1]} wurde in den Chat eingeladen`;
  if ((x = /^(.+?) invited (.+?) to the (?:chat|group)\.?$/i.exec(s))) return `${x[1]} hat ${x[2]} eingeladen`;
  if ((x = /^(.+?) added (.+?) to the (?:chat|group)\.?$/i.exec(s))) return `${x[1]} hat ${x[2]} hinzugefügt`;
  if ((x = /^(.+?) removed (.+?) from the (?:chat|group)\.?$/i.exec(s))) return `${x[1]} hat ${x[2]} entfernt`;
  if ((x = /^(.+?) was removed from the (?:chat|group)\.?$/i.exec(s))) return `${x[1]} wurde aus dem Chat entfernt`;
  if ((x = /^(.+?) changed the (?:chat|group) name to (.+?)\.?$/i.exec(s))) return `${x[1]} hat den Gruppennamen geändert: ${x[2]}`;
  if ((x = /^(.+?) changed the (?:chat|group) (?:photo|picture|icon|avatar)\.?$/i.exec(s))) return `${x[1]} hat das Gruppenbild geändert`;
  if ((x = /^(.+?) removed the (?:chat|group) (?:photo|picture|icon|avatar)\.?$/i.exec(s))) return `${x[1]} hat das Gruppenbild entfernt`;
  if ((x = /^(.+?) changed the (?:chat|group) description\.?$/i.exec(s))) return `${x[1]} hat die Gruppenbeschreibung geändert`;
  if ((x = /^(.+?) took a screenshot\.?$/i.exec(s))) return `${x[1]} hat einen Screenshot gemacht`;
  if ((x = /^(.+?) saved a chat\.?$/i.exec(s))) return `${x[1]} hat eine Nachricht gespeichert`;
  if ((x = /^You and (.+?) started a Snapstreak!?$/i.exec(s))) return `Du und ${x[1]} habt eine Snapstreak gestartet`;
  return t;
}
function sysIcon(t) {
  t = String(t).toLowerCase();
  return /disappearing|nachrichtendauer|verschwindend|\btimer\b/.test(t) ? "timer"
    : /\bpinned\b|angepinnt|losgelöst/.test(t) ? "push_pin"
    : /streak/.test(t) ? "local_fire_department"
    : /screenshot/.test(t) ? "screenshot"
    : /encrypt|security|verschlüssel|sicher/.test(t) ? "lock"
    : /\b(left|removed|kicked)\b|verlassen|entfernt/.test(t) ? "logout"
    : /\b(joined|invited)\b|\badded\b.*\b(to|chat|group)\b|beigetreten|hinzugefügt|eingeladen/.test(t) ? "person_add"
    : /\bcall\b|anruf/.test(t) ? "call"
    : /\b(name|photo|picture|icon|description|avatar)\b|bild|beschreibung|gruppenname/.test(t) ? "edit" : "info";
}
// ---------------- Gleiche Nachrichten hintereinander zusammenfassen („3×“) ----------------
// Schickt jemand dieselbe Nachricht mehrmals direkt hintereinander (gleicher Text, exakt gleiche Bilder/Sticker/Dateien), steht sie nur
// einmal da – die neueste, mit „3×“ daneben. „Exakt gleich“ bei Dateien: dieselbe Quelle oder gleiche Art, Bytes und Pixelmaße (ein
// zweites Mal hochgeladen hat sie eine neue Adresse, bleibt aber Byte für Byte gleich groß). Antippen des „3×“ zeigt alle einzeln.
// Einstellung nur auf diesem Gerät (localStorage), Standard an.
// Design: Hell, Dunkel oder wie das System (pro Gerät). Hell = body.light (Farben in app.css, „Helles Design“).
const THEME_KEY = "chats-theme";
const THEMES = { system: ["brightness_auto", "Wie das System", "Folgt der Einstellung von Handy bzw. PC"], light: ["light_mode", "Hell", "Weißer Hintergrund"], dark: ["dark_mode", "Dunkel", "Schwarzer Hintergrund"] };
const themeOf = () => { try { const t = localStorage.getItem(THEME_KEY); return THEMES[t] ? t : "dark"; } catch { return "dark"; } };
const themeMq = matchMedia("(prefers-color-scheme: light)");
function applyTheme() {
  const t = themeOf(), light = t === "light" || (t === "system" && themeMq.matches);
  document.body.classList.toggle("light", light);
  document.documentElement.style.colorScheme = light ? "light" : "dark";
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", light ? "#ffffff" : "#000000");
  document.querySelector('meta[name="color-scheme"]')?.setAttribute("content", light ? "light" : "dark");
}
themeMq.addEventListener?.("change", applyTheme);
applyTheme();
const DEDUPE_KEY = "chats-dedupe";
const dedupeOn = () => { try { return localStorage.getItem(DEDUPE_KEY) !== "0"; } catch { return true; } };
const DUPS = new Map();   // ID der angezeigten Nachricht → { n, first }
const DUP_OPEN = new Set();   // aufgeklappte Folgen (IDs aller Nachrichten darin), gilt bis zum Neuladen
const fileSig = (f) => `${f.kind}|${f.mime}|${f.size}|${f.w || ""}x${f.h || ""}|${f.sticker ? 1 : 0}`;
const sameFile = (a, b) => (!!a.src && a.src === b.src) || (a.size > 0 && fileSig(a) === fileSig(b));
const sameMsg = (a, b) => !!(a && b && !a.deleted && !b.deleted && !a.pending && !b.pending && !a.typing && !b.typing && !isSys(a) && !isSys(b) && !callOf(a) && !callOf(b) && !onceOf(a) && !onceOf(b) && !otpOf(a) && !otpOf(b) && !inviteOf(a) && !inviteOf(b) && !a.poll && !b.poll
  && a.mine === b.mine && a.sender_id === b.sender_id && (a.chat || "") === (b.chat || "") && (a.reply_to || "") === (b.reply_to || "")
  && (a.text || "") === (b.text || "") && (a.text || a.files.length) && a.files.length === b.files.length
  && a.files.every((f, i) => sameFile(f, b.files[i])) && !snapClip(a) && !snapClip(b));
// Kontaktinfo „Medien“: dasselbe Bild/derselbe Sticker mehrmals direkt hintereinander steht nur einmal da, mit „3×“ (wie im Chat)
const mediaGroups = (list) => list.reduce((out, f) => { const l = out[out.length - 1]; if (dedupeOn() && l && sameFile(l.f, f)) l.n++; else out.push({ f, n: 1 }); return out; }, []);
const dupBadge = (m) => { const d = DUPS.get(m.id); return d ? `<button type="button" class="dupn" data-a="dupopen" data-id="${esc(m.id)}" title="${d.n}-mal hintereinander geschickt – antippen zeigt alle" aria-label="${d.n}-mal geschickt, alle zeigen">${d.n}×</button>` : ""; };

// Von einer Routine oder Ida gesendet: der Empfänger sieht eine ganz normale Nachricht, hier steht darüber mittig, wer sie geschickt hat
// („Lena hat Arne geschrieben“), die Blase ist warm rot getönt (.b.me.agent)
// Herkunft einer Agent-Nachricht (by_src): Menü „Zur Routine“ / „Zur Aufgabe“ / „Zum Chat“ öffnet sie in IDA
const IDA_URL = (document.querySelector('meta[name="ida-url"]')?.content || "").replace(/\/+$/, "");
function agentSrc(m) {
  const x = /^(routine|reminder|chat):([\w-]{1,60})$/.exec((m.mine && m.by && m.by_src) || "");
  if (!x || !IDA_URL) return null;
  const [, kind, id] = x;
  return kind === "routine" ? { url: `${IDA_URL}/routinen/${id}`, icon: "event_repeat", label: "Zur Routine" }
    : kind === "reminder" ? { url: `${IDA_URL}/erinnerungen/${id}`, icon: "task_alt", label: "Zur Aufgabe" }
    : { url: `${IDA_URL}/chat/${id}`, icon: "forum", label: `Zum Chat mit ${m.by}` };
}
function agentRow(m) {
  if (!m.mine || !m.by || m.deleted || isSys(m)) return "";
  const c = cur(), to = c?.type === "group" ? "in die Gruppe" : clean(c?.title || "");
  return `<div class="sysrow agentrow"><span class="ms" aria-hidden="true">smart_toy</span><span><b>${esc(m.by)}</b> hat ${to ? (c?.type === "group" ? `${to} ` : `${esc(to)} `) : ""}geschrieben</span></div>`;
}
function wasHtml(m, delMk) {
  const w = m.was, files = (w.files || []).map((f) => fileHtml(f)).join("");
  if (!w.text) return `<div class="was solo">${files}${delMk}</div>`;
  const inv = !w.files?.length ? inviteOf(w.text) : null;
  if (inv) return `<div class="was solo">${inviteHtml(m, inv, delMk)}</div>`;
  const fwd = fwdOf(w.text);
  if (fwd) return `<div class="was solo">${files}${fwdHead(fwd)}${fwd.rest ? `<span class="tx">${autolink(esc(fwd.rest))}${delMk}</span>` : delMk}</div>`;
  return `<div class="was solo">${files}<span class="tx">${autolink(esc(w.text))}${delMk}</span></div>`;
}

function bubble(m, tail = true, stack = null, head = true, rmode = "") {   // rmode: "adj" = Zitierte steht direkt darüber, "cont" = wie die Nachricht davor
  if (isSys(m)) { const txt = sysText(m.text); return `<div class="sysrow" id="m-${esc(m.id)}" data-id="${esc(m.id)}"><span class="ms" aria-hidden="true">${sysIcon(txt)}</span><span>${esc(txt)}</span></div>`; }
  if (m.typing) return `<div class="bw" id="m-typing" data-id="typing"><div class="bcol"><div class="b typing" aria-label="Ida schreibt"><span class="dots"><i></i><i></i><i></i></span></div></div></div>`;
  // Geteilter Beitrag: nur der Link als Text und genau ein Bild (sein Vorschaubild) → eine Karte statt Bild + Link + zweitem Bild
  const sole = !m.deleted && soleLink(m);
  const share = sole && !stack && m.files.length === 1 && m.files[0].kind === "image" && !m.files[0].sticker && m.files[0].src && !m.pending ? m.files[0] : null;
  const hasVid = !m.deleted && m.files.some((f) => f.kind === "video");
  const hideSoleVid = !!(sole && hasVid && embedOf(sole));
  const story = !m.deleted && !stack ? igStory(m) : null, prof = !m.deleted && !stack && !story && !m.files.length ? igProfile(m) : null;
  const ig = !m.deleted && !stack && !story && !prof ? igShare(m) : null, igFile = ig ? igPic(m) : null;
  const igOn = (!!ig && (!!igFile || !m.files.length)) || !!story || !!prof;   // Beitragskarte: mit dem Bild des Beitrags, sonst (ganz ohne Datei) mit dem Vorschaubild der Seite
  const visual = !share && !igOn && !m.deleted && m.files.length && m.files.every((f) => (f.kind === "image" || f.kind === "video") && !f.sticker);
  const files = share || igOn ? "" : stack ? stackHtml(stack) : visual && !m.pending ? `<div class="mwrap"><div class="mcol">${m.files.map((f) => fileHtml(f, CLIPS.get(m.id) || null)).join("")}</div></div>` : m.files.map((f) => fileHtml(f)).join("");
  const prev = hideSoleVid || igOn ? [] : (m.links || []).filter((l) => l.title || l.img);
  const onlyLink = igOn || (!!sole && (share || hideSoleVid || prev.some((l) => lk(l.url) === lk(sole))));
  const split = visual && !stack && ((m.text && !onlyLink) || prev.length > 0);   // Bild/Video und Text: zwei Blasen
  // Gelöscht: Hinweis – und darunter, was drinstand, wenn der Dienst die Nachricht vorher schon gesehen hatte
  // Frühere Fassungen als Verlauf: Original, 2. Fassung, … (älteste oben), darunter steht schon die Nachricht selbst als „Jetzt“
  const prevHtml = !m.deleted && m.prev?.length && S.openEdits?.has(m.id) ? `<div class="was prevs"><span class="pv-h"><span class="ms">history</span>${m.prev.length === 1 ? "Vorher" : `${m.prev.length}× bearbeitet`}</span><ol class="pv-l">${m.prev.map((t, i) => `<li><span class="pv-n">${i ? `${i + 1}. Fassung` : "Original"}</span><span class="tx old">${autolink(esc(t))}</span></li>`).join("")}</ol></div>` : "";
  // Gelöscht mit gesichertem Inhalt: nur der alte Text (ausgegraut) und dahinter ein kleines Symbol – kein Hinweis-Satz darüber
  const delMk = m.deleted ? `<span class="ms delmk" title="${m.mine ? "Du hast diese Nachricht gelöscht" : "Diese Nachricht wurde gelöscht"}" aria-label="gelöscht">block</span>` : "";
  const was = m.deleted && m.was ? wasHtml(m, delMk) : "";
  const wasInv = !!(m.deleted && m.was?.text && !m.was?.files?.length && inviteOf(m.was.text));
  // Ungeöffneter Snap: Beeper liefert ihn ohne Bild und Text – statt einer leeren Blase ein Hinweis
  const snapBusy = !m.mine && Date.now() - (cur()?.snapAt || 0) < 40000;   // wird gerade in Beeper geöffnet
  // Chat schon gelesen: dann gilt der Snap als geöffnet (am Handy oder früher), Beeper bekommt das Bild nicht mehr – ehrlich sagen statt „antippen“
  const snapGone = !m.mine && !snapBusy && cur() && !left(cur()) && !snapsLeft(cur());
  const snapPh = !m.deleted && !m.text && !m.files.length && !m.pending && (m.type === "IMAGE" || m.type === "VIDEO") && msgNet(m) === "snapchat"
    ? m.mine || !PREFS.snap_open || snapBusy || snapGone ? `<span class="snapph"><span class="ms">${m.type === "VIDEO" ? "videocam" : "photo_camera"}</span>${m.mine ? "Snap gesendet" : snapBusy ? `Snap wird geöffnet …` : snapGone ? `Snap${m.type === "VIDEO" ? " (Video)" : ""} – schon geöffnet, nur in Snapchat zu sehen` : `Neuer Snap${m.type === "VIDEO" ? " (Video)" : ""} – öffnen in Snapchat`}</span>`
      // fremder Snap: Antippen öffnet ihn in Beeper Desktop (über „gelesen“) – erst dann liefert Beeper das Bild, der Dienst sichert es
      : `<button type="button" class="snapph" data-a="snapopen"><span class="ms">${m.type === "VIDEO" ? "videocam" : "photo_camera"}</span>Neuer Snap${m.type === "VIDEO" ? " (Video)" : ""} – antippen zum Öffnen</button>` : "";
  // Umfrage: Beeper liefert nur die Frage (keine Antworten, keine Stimmen) – Karte mit Hinweis auf die App
  const appN = NET_NAME[msgNet(m)] || "der App";
  const openBtn = canOpenApp(msgNet(m)) ? `<button type="button" class="openapp" data-a="openapp" data-chat="${esc(m.chat || "")}"><span class="ms">open_in_new</span>In ${esc(appN)} öffnen</button>` : "";
  const poll = !m.deleted && m.poll && typeof m.poll === "object" ? pollHtml(m, m.poll, appN, openBtn) : !m.deleted && m.poll ? `<div class="poll"><span class="poll-h"><span class="ms">ballot</span>Umfrage</span><span class="poll-q">${mentionHtml(autolink(esc(m.text)))}</span><span class="poll-n">Kann hier nicht richtig angezeigt werden. Antworten und Abstimmen in ${esc(appN)}.</span>${openBtn}</div>` : "";
  // Leer angekommen (Standort, Kontakt, neue Nachrichtenart …): wie bei WhatsApp Web ein Hinweis statt einer leeren Blase
  const nodisp = !snapPh && !m.deleted && !m.pending && !m.pendingFile && !m.text && !m.files.length && !(m.links || []).length && !ownChat(S.id)
    ? `<span class="nodisp-w"><span class="nodisp"><span class="ms">info</span>Diese Nachricht kann hier nicht angezeigt werden. Öffne ${esc(appN)}, um sie zu sehen.</span>${openBtn}</span>` : "";
  const call = callOf(m) || onceOf(m) || otpOf(m);
  const inv = !call && !m.deleted && !m.files?.length ? inviteOf(m) : null;
  const fwd = !snapPh && !poll && !call && !inv && !nodisp && !m.deleted && m.text && !onlyLink ? fwdOf(m.text) : null;
  const txtBody = fwd ? `${fwdHead(fwd)}${fwd.rest ? `<span class="tx">${txHtml({ ...m, text: fwd.rest })}</span>` : ""}` : `<span class="tx">${txHtml(m)}</span>`;
  const body = snapPh ? snapPh : poll ? poll : call ? callHtml(m, call) : inv ? inviteHtml(m, inv) : nodisp ? nodisp : m.deleted ? was || `<span class="gone"><span class="ms">block</span>${m.mine ? "Du hast diese Nachricht gelöscht" : "Diese Nachricht wurde gelöscht"}</span>` : m.text && !onlyLink ? `${txtBody}${prevHtml}` : "";
  const links = m.deleted ? "" : story ? storyHtml(m, story) : prof ? profileHtml(m, prof) : igOn ? igHtml(m, ig, igFile) : share ? lpHtml(prev.find((l) => lk(l.url) === lk(sole)) || { url: sole }, share) : prev.map((l) => lpHtml(l)).join("");
  const ikind = isIda(S.id) ? (m.ida_kind || (m.notice ? "notice" : "chat")) : "";
  const itag = ikind === "notice" ? `<span class="ikind-tag"><span class="ms">notifications</span>${esc(m.sender && m.sender !== "Ida" ? `Mitteilung · ${clean(m.sender)}` : "Mitteilung von Ida")}</span>`
    : ikind === "forward" ? `<span class="ikind-tag"><span class="ms">forward</span>${m.mine ? "Weitergeleitet an Ida" : "Antwort zur Weiterleitung"}</span>`
    : "";   // von einer Routine oder Ida gesendet: Zeile darüber (agentRow), Blase rot getönt
  const fwdLoad = m.pendingFwd ? `<div class="fwd-wait"><span class="ms spin">progress_activity</span>Wird an Ida geschickt …</div>` : "";
  const refs = !m.mine && m.refs?.length ? m.refs.map(refHtml).join("") : "";
  const opts = !m.mine && m.options?.length ? `<div class="ida-opts">${m.options.map((o) => `<button type="button" class="ida-opt" data-a="ida-opt" data-opt="${esc(o)}">${esc(o)}</button>`).join("")}</div>` : "";
  const group = "";
  const name = head && cur()?.type === "group" && !isChan() && !m.mine && clean(m.sender) ? `<div class="gname" style="color:${whoColor(m.sender_id || m.sender)}">${esc(clean(m.sender))}</div>` : "";
  const quote = "";
  const more = refs + opts;
  const rx = m.reactions?.length ? `<div class="rx">${m.reactions.map((r) => `<span class="${r.mine ? "mine" : ""}${rxAnim(m.id, r.key) ? " rxin" : ""}"${rxAnim(m.id, r.key)} data-a="rx" data-id="${esc(m.id)}" data-k="${esc(r.key)}">${esc(r.key)}${r.n > 1 ? ` ${r.n}` : ""}</span>`).join("")}</div>` : "";
  const tools = m.pending || m.deleted || (m.story && !storyLive(m)) || isRO() ? "" : `<button class="rep" data-a="reply" data-id="${esc(m.id)}" aria-label="Antworten" title="Antworten"><span class="ms">reply</span></button>`;
  const face = cur()?.type === "group" && !isChan() && !m.mine ? (tail ? avatar(clean(m.sender), cid(m), m.sender_id) : '<span class="av gap"></span>') : "";
  const prog = m.pendingFile && !m.upfail && !m.sentAt ? `<div class="prog"><i style="width:${Math.round((m.progress || 0) * 100)}%"></i></div>` : "";
  const mc = cur()?.merged, net = mc ? netKey((mc.find((x) => x.id === (m.chat || target())) || {}).network) : null;
  const rh = m.reply_to && !m.deleted && rmode !== "cont";
  return `${name}${rh ? replyHead(m, net, rmode === "adj" || rmode === "adjx" ? rmode : "") : ""}<div class="bw ${m.mine ? "me" : ""} ${face ? "grp" : ""} ${rh ? "isrep" : ""} ${failed(m) && Date.now() - (m.failAt || 0) < 450 ? "shake" : ""}"${net !== null ? ` data-net="${net}"` : ""}${ikind ? ` data-ikind="${esc(ikind)}"` : ""} id="m-${esc(m.id)}" data-id="${esc(m.id)}"><span class="swipe ms">reply</span>${face}${tools}${dupBadge(m)}<div class="bcol">${quote}${split ? `<div class="b media ${m.mine ? "me" : ""} ${holdB(m, true)}"${m.abort ? ` style="--hd:-${holdT(m)}ms"` : ""}>${group}${files}</div>` : ""}<div class="b ${m.mine ? "me" : ""} ${share || igOn ? "sharebub" : ""} ${!m.mine && atMe(m) ? "atme" : ""} ${m.pending && !m.sentAt ? "pending" : ""} ${failed(m) ? "bad" : ""} ${m.pendingFwd ? "pfwd" : ""} ${m.deleted ? "del" : ""} ${edTap(m) ? "edc" : ""} ${call ? "callbub" : ""} ${inv || wasInv ? "invbub" : ""} ${m.mine && m.by && !m.deleted ? "agent" : ""} ${!split && visual && (!m.text || onlyLink) ? "media" : ""} ${stkOnly(m) ? "stkb" : ""} ${holdB(m, (visual && !split) || stkOnly(m))}"${ikind ? ` data-ikind="${esc(ikind)}"` : ""}${m.abort ? ` data-a="undo" data-id="${esc(m.id)}" style="--hd:-${holdT(m)}ms"` : m.oq || m.upfail ? ` data-a="oq" data-id="${esc(m.id)}"` : edTap(m) ? ` data-a="edits" data-id="${esc(m.id)}"` : ""}>${itag}${split ? "" : group}${split ? "" : files}${prog}${body}${fwdLoad}${links}${rx}${tmLine(m)}</div>${editFail(m)}${oqLine(m)}${seenBtn(m)}${more}</div>${undoBtn(m)}<span class="st">${m.at && !m.pending ? `${m.mine ? rcIcon(m) : ""}${fmtTime.format(new Date(m.at))}` : ""}</span></div>`;
}
const NETS = [["ida", "ida"], ["untis", "untis"], ["snapchat", "snapchat"], ["instagram", "instagram"], ["whatsapp", "whatsapp"], ["signal", "signal"], ["telegram", "telegram"], ["discord", "discord"],
  ["messenger", "messenger"], ["facebook", "messenger"], ["gmessages", "gmessages"], ["google messages", "gmessages"], ["googlechat", "googlechat"], ["google chat", "googlechat"],
  ["slack", "slack"], ["linkedin", "linkedin"], ["twitter", "x"], ["imessage", "imessage"], ["sms", "gmessages"]];
// Beeper-Sammelchat: „konto1|konto2“ (siehe beeper_nets im Dienst) – fürs Abzeichen zählt das erste Konto, der Name nennt alle
const netKey = (n) => { n = String(n || "").toLowerCase().split("|")[0]; return (NETS.find(([k]) => n.includes(k)) || [, ""])[1]; };
// Steht der Chat am Ende? Nur dann darf nachladendes (Bilder, Tastatur) ans Ende schieben – wer hochgescrollt hat, bleibt dort.
let atBottom = true;
document.addEventListener("scroll", (e) => { const b = e.target; if (b.id === "msgs") { atBottom = b.scrollHeight - b.scrollTop - b.clientHeight < 150; setAnchor(); } }, { capture: true, passive: true });
// Nachladendes (Bilder, Video-Vorschauen, Link-Vorschauen, Schrift) ändert die Höhe erst nach dem Zeichnen.
// Solange der Chat am Ende steht, hält ihn das am Ende – sonst landet man beim Öffnen irgendwo darüber.
const pinEnd = () => { const b = $("#msgs"); if (b && atBottom) b.scrollTop = b.scrollHeight; };
// Wer hochgescrollt hat, bleibt an seiner Nachricht: Wächst darüber etwas (Bild, Video-Vorschau, Link-Vorschau lädt nach) oder wird der
// Verlauf neu gezeichnet, rückt der Verlauf um genau so viel nach, dass die oberste sichtbare Nachricht still steht. Von Hand statt mit
// overflow-anchor, weil drawMsgs beim Nachladen älterer Nachrichten selbst korrigiert (sonst doppelt) und iOS das nicht sauber kann.
// Gemerkt wird die Nachricht über ihre id – nach dem Neuzeichnen ist das Element ein anderes.
let anchor = null;   // [{ id, off }]: oberste sichtbare Nachrichten und ihr Abstand zur Oberkante des Verlaufs
const ANCH = ".bw[id^='m-'], .sysrow[id^='m-']";
function setAnchor() {
  const b = $("#msgs"); anchor = null;
  if (!b || atBottom) return;
  const top = b.getBoundingClientRect().top, els = b.querySelectorAll(ANCH);
  let lo = 0, hi = els.length - 1, hit = -1;   // binär suchen: lange Verläufe haben Hunderte Nachrichten, das läuft bei jedem Scrollen
  while (lo <= hi) { const mid = (lo + hi) >> 1; if (els[mid].getBoundingClientRect().bottom > top + 1) { hit = mid; hi = mid - 1; } else lo = mid + 1; }
  // Mehrere Kandidaten: Wird die oberste beim Neuzeichnen Teil eines Stapels (Album, „3×“), hält die nächste die Stelle
  // Lädt beim Hochscrollen ein Bild in der oben angeschnittenen Nachricht, wächst die nach unten – gehalten wird daher zuerst die erste,
  // die ganz im Bild anfängt; die angeschnittene bleibt als Ersatz dahinter
  if (hit >= 0 && hit + 1 < els.length && els[hit].getBoundingClientRect().top < top - 1 && els[hit + 1].getBoundingClientRect().top < top + b.clientHeight) hit = [hit + 1, hit];
  else if (hit >= 0) hit = [hit];
  if (hit !== -1) { const [h0, alt] = hit; anchor = [...Array(Math.min(4, els.length - h0)).keys()].map((k) => els[h0 + k]).concat(alt !== undefined ? [els[alt]] : []).map((el) => ({ id: el.id, off: el.getBoundingClientRect().top - top })); }
}
function holdAnchor() {   // true: Stelle gehalten
  const b = $("#msgs"); if (!b || !anchor) return false;
  let a = null, el = null;
  for (const x of anchor) { el = document.getElementById(x.id); if (el && b.contains(el)) { a = x; break; } }
  if (!a) return false;
  const d = el.getBoundingClientRect().top - b.getBoundingClientRect().top - a.off;
  if (Math.abs(d) >= 0.5) b.scrollTop += d;
  setAnchor();
  return true;
}
const keepPlace = () => { if (atBottom) pinEnd(); else holdAnchor(); };
// Messpunkt „verschoben“: wächst oder schrumpft eine sichtbare Nachricht, während man liest (nicht ganz unten, nicht gleich nach dem Zeichnen),
// meldet die App, was darin steckt – damit sich findet, was den Verlauf noch verschiebt. Höchstens 8 Meldungen pro Sitzung.
const GH = new WeakMap();
let ghN = 0, drawnAt = 0;
function growthSeen(es) {
  const b = $("#msgs"); if (!b || ghN >= 8) return;
  const top = b.getBoundingClientRect().top, bot = top + b.clientHeight;
  for (const x of es) {
    const el = x.target, h = Math.round(x.contentRect.height), was = GH.get(el); GH.set(el, h);
    if (was === undefined || Math.abs(h - was) < 24 || atBottom || performance.now() - drawnAt < 1500 || !el.id?.startsWith("m-")) continue;
    const r = el.getBoundingClientRect(); if (r.bottom < top || r.top > bot) continue;
    const inner = el.querySelector(".pl, .pic, .vid, .lp, .stack, .voice, .vtext, .poll, .rq, .was, .igcard");
    diag("verschoben", { dh: h - was, h, net: el.dataset.net || "", what: inner ? inner.className.slice(0, 60) : (el.querySelector(".b")?.className || "").replace(/\s+/g, " ").slice(0, 60), img: !!el.querySelector("img:not([style*=aspect-ratio])") });
    if (++ghN >= 8) return;
  }
}
const growth = new ResizeObserver((es) => { growthSeen(es); keepPlace(); });
document.fonts?.ready.then(keepPlace);
let drawn = { id: null, ids: new Set() };
let olderObs = null, olderBusy = false;
const keepBusy = () => olderBusy || !!cascade;   // nicht während des Auftritts beim Öffnen (dann steht der Chat noch nicht unten)
let cascade = null;   // läuft gerade der Auftritt eines frisch geöffneten Chats? { id, t0 }
const CAS_N = 16, CAS_STEP = 22;
// „X was invited to / joined / was removed from the chat“ im Einzelchat: nur die Brücke (Snapchat, SMS), die intern das Konto austauscht
const memberNoise = (m) => !!m.sys && !!cur() && (cur().merged?.find((x) => x.id === m.chat) || cur()).type !== "group" && /^.{1,120} (joined|was invited to|was removed from) the chat\.?$/is.test((m.text || "").trim());
function drawMsgs({ stick = false, keepTop = false } = {}) {
  if (cur$) miniSoon();   // Player neu gezeichnet oder anderer Chat: Mini-Player prüfen
  const box = $("#msgs"); if (!box) return;
  ogApply();
  const only = activeOnly(), L = S.msgs.filter((m) => (!only || !m.chat || m.chat === only) && !memberNoise(m));   // Filter oben rechts: nur ein Netzwerk eines zusammengeführten Chats
  const fresh = drawn.id === S.id && !keepTop ? L.slice(-6).filter((m) => !drawn.ids.has(m.id)) : [];
  const prevH = box.scrollHeight, prevTop = box.scrollTop;
  if (!atBottom && drawn.id === S.id) setAnchor();
  const prevAnchor = !atBottom && drawn.id === S.id ? anchor : null;
  S.replies = new Map();
  for (const m of S.msgs) if (m.reply_to) S.replies.set(m.reply_to, [...(S.replies.get(m.reply_to) || []), m.id]);
  let last = "", html = S.more ? '<button class="older" id="older" data-a="older" aria-label="Ältere laden"><span class="ms">refresh</span></button>' : "";
  if (!L.length) html += `<div class="empty">${only ? `Keine Nachrichten über ${esc(netName((cur().merged.find((x) => x.id === only) || {}).network))} – oben rechts den Filter ändern.` : "Noch keine Nachrichten."}</div>`;
  const lastMine = [...L].reverse().find((m) => m.mine && !m.deleted && !m.pending && !isSys(m))?.id;
  // Trennlinie über der ersten ungelesenen Nachricht (wie in Beeper), solange der Chat nicht als gelesen markiert ist
  let unFrom = only ? -1 : newFrom(L, left(cur()));
  const dedupe = dedupeOn(); DUPS.clear();
  const emptyDel = (x) => !!x && x.deleted && !x.was && !x.pending;
  let gap = false;   // zwischen dieser Blase und der davor steht etwas (Tag, „ungelesen“, „Gesehen“): die zitierte ist dann nicht „direkt darüber“
  for (let i = 0; i < L.length; i++) {
    const m = L[i];
    if (unFrom >= 0 && i >= unFrom) { html += `<div class="unsep" id="unsep"><span>${left(cur())} ungelesen</span></div>`; unFrom = -1; gap = true; }
    const k = m.at ? dayKey(m.at) : last;
    if (k !== last) { last = k; gap = true; html += `<div class="day" data-at="${esc(m.at)}">${esc(fmtDay.format(new Date(m.at)))}</div>`; }
    // Mehrere leere „Diese Nachricht wurde gelöscht“ hintereinander (z. B. abgelaufene verschwindende Nachrichten) als eine Zeile – Antippen klappt alle auf
    if (emptyDel(m) && !DUP_OPEN.has(m.id)) {
      let d = i;
      while (emptyDel(L[d + 1]) && !DUP_OPEN.has(L[d + 1].id) && !(unFrom >= 0 && d + 1 >= unFrom) && (!L[d + 1].at || dayKey(L[d + 1].at) === k)) d++;
      if (d > i) {
        const chunk = L.slice(i, d + 1), allMine = chunk.every((x) => x.mine);
        DUPS.set(m.id, { n: chunk.length, ids: chunk.map((x) => x.id) });
        html += `<button type="button" class="sysrow delgrp" id="m-${esc(m.id)}" data-id="${esc(m.id)}" data-a="dupopen" title="Antippen zeigt alle einzeln"><span class="ms" aria-hidden="true">block</span><span>${allMine ? `Du hast ${chunk.length} Nachrichten gelöscht` : `${chunk.length} gelöschte Nachrichten`}</span></button>`;
        gap = true; i = d; continue;
      }
    }
    let j = i, files = null;   // Bilder-/Video-Folge vom selben Absender innerhalb von 3 Minuten → ein Stapel
    CLIPS.delete(m.id); ALBUMS.delete(m.id);
    // Gleiche Nachricht mehrmals hintereinander: nur die neueste zeigen, mit „n×“ (vor dem Album, sonst würden gleiche Bilder ein Stapel)
    // Einmal aufgeklappt bleibt die ganze Folge offen: alle ihre IDs stehen in DUP_OPEN, keine davon wird wieder zusammengefasst
    if (dedupe && !DUP_OPEN.has(m.id)) while (sameMsg(m, L[j + 1]) && !DUP_OPEN.has(L[j + 1].id) && (!L[j + 1].at || dayKey(L[j + 1].at) === k)) j++;
    const show = j > i ? L[j] : m;
    if (j > i) DUPS.set(show.id, { n: j - i + 1, ids: L.slice(i, j + 1).map((x) => x.id) });
    else if (snapClip(m)) {   // nur Snapchat: Stücke desselben Absenders (im zusammengeführten Chat: desselben Netzwerks) werden ein Video
      while (snapClip(L[j + 1]) && L[j + 1].sender_id === m.sender_id && L[j + 1].mine === m.mine && Date.parse(L[j + 1].at) - Date.parse(L[j].at) < 90000 && dayKey(L[j + 1].at) === k) j++;
      if (j > i) CLIPS.set(m.id, L.slice(i, j + 1).map((x) => x.files[0]));
    } else if (picOnly(m)) {
      while (picOnly(L[j + 1]) && L[j + 1].sender_id === m.sender_id && L[j + 1].mine === m.mine && Date.parse(L[j + 1].at) - Date.parse(L[j].at) < 180000 && dayKey(L[j + 1].at) === k) j++;
      files = L.slice(i, j + 1).flatMap((x) => x.files);
      if (files.length < 2) files = null; else ALBUMS.set(m.id, files);
    }
    const n = L[j + 1];   // Bild nur an der letzten Nachricht einer Folge vom selben Absender (wie in Beeper)
    const p = L[i - 1];   // Name nur an der ersten Nachricht einer Folge vom selben Absender
    const lm = L.slice(i, j + 1).some((x) => x.id === lastMine);
    // Antworten: mehrere hintereinander auf dieselbe Nachricht zeigen das Zitat nur einmal; steht die zitierte direkt darüber, gar nicht
    const who = agentRow(show); if (who) gap = true;
    const rmode = gap || !m.reply_to || m.deleted || !p || isSys(p) ? "" : p.reply_to === m.reply_to && !p.deleted && p.mine === m.mine && p.sender_id === m.sender_id ? "cont" : p.id === m.reply_to ? (p.mine === m.mine ? "adj" : "adjx") : "";   // adjx: Zitierte steht direkt darüber, aber auf der anderen Seite – nur ein kurzer Haken zur Mitte (kein Strich quer über den Chat)
    html += who;
    html += bubble(show, !n || isSys(n) || n.mine || n.sender_id !== m.sender_id || (n.at && dayKey(n.at) !== k), files, !p || isSys(p) || p.mine || p.sender_id !== m.sender_id || (p.at && dayKey(p.at) !== k), rmode);
    if (lm) html += seenRow(seenOf(L, lastMine));
    gap = lm;
    i = j;
  }
  html += schedHtml();   // Später senden: Geplantes steht als gestrichelte Blase ganz unten
  box.innerHTML = html;
  waTypeBubble();   // WhatsApp „schreibt …“ bleibt nach dem Neuzeichnen ganz unten stehen
  pvReapply();   // Privat-Modus: aufgedeckte Nachrichten bleiben nach dem Neuzeichnen aufgedeckt
  // Chat geht auf: die Nachrichten tauchen von unten nach oben nacheinander auf. Kommt währenddessen Frisches und der Verlauf wird
  // neu gezeichnet, läuft der Auftritt an derselben Stelle weiter (negative Verzögerung) statt neu zu starten oder zu springen.
  if (drawn.id !== S.id && L.length && !keepTop) cascade = { id: S.id, t0: performance.now() };
  drawn = { id: S.id, ids: new Set(L.map((m) => m.id)) };
  for (const m of fresh) document.getElementById(`m-${m.id}`)?.classList.add("in");
  if (cascade && cascade.id === S.id && performance.now() - cascade.t0 < CAS_N * CAS_STEP + 300) {
    const gone = performance.now() - cascade.t0;
    [...box.querySelectorAll(".bw:not(.watyping), .sysrow, .day, .unsep, .seenrow")].slice(-CAS_N).reverse().forEach((el, i) => { if (!el.classList.contains("in")) { el.style.animationDelay = `${Math.round(i * CAS_STEP - gone)}ms`; el.classList.add("cin"); } });
  } else cascade = null;
  if (cascade) { const c0 = cascade; setTimeout(() => { if (cascade === c0) { cascade = null; const o = $("#older"); if (o && olderObs) { olderObs.unobserve(o); olderObs.observe(o); } } }, CAS_N * CAS_STEP + 320); }
  $("#conv").dataset.net = cur()?.merged ? "" : netKey(cur()?.network);   // eigene Nachrichten in Netzwerkfarbe, eingehende mit Akzenten in Netzwerkfarbe
  paint();
  // Ältere geladen: an derselben Nachricht bleiben statt nur die Höhe oben draufzurechnen – greift auch, wenn sich oben ein Album oder
  // „3×“-Stapel neu bildet oder darüber Bilder in anderer Höhe gezeichnet werden. Messpunkt „anker-weg“, falls die Stelle verloren geht.
  if (keepTop) { if (!(prevAnchor && (anchor = prevAnchor) && holdAnchor())) { if (prevAnchor) diag("anker-weg", { older: true, merged: !!cur()?.merged }); box.scrollTop = box.scrollHeight - prevH + prevTop; } }
  else if (stick) { atBottom = true; box.scrollTop = box.scrollHeight; requestAnimationFrame(pinEnd); }
  else if (!(prevAnchor && (anchor = prevAnchor) && holdAnchor())) { if (prevAnchor) diag("anker-weg", { older: false, merged: !!cur()?.merged }); box.scrollTop = prevTop; }   // an derselben Nachricht bleiben, nicht nur an denselben Pixeln
  setAnchor();
  growth.disconnect(); growth.observe(box); for (const c of box.children) growth.observe(c);
  drawnAt = performance.now();
  olderObs?.disconnect(); olderObs = null;
  if ($("#older")) { olderObs = new IntersectionObserver((es) => { if (es.some((x) => x.isIntersecting) && !keepBusy()) loadMsgs({ older: true }); }, { root: box, rootMargin: "400px 0px 0px 0px" }); olderObs.observe($("#older")); }
  if (!box.dataset.pin) { box.dataset.pin = 1; for (const ev of ["load", "loadedmetadata", "error"]) box.addEventListener(ev, keepPlace, true); }
  ogFetch();
  codeBar();
}
// Link-Vorschau selbst holen, wenn Beeper keine mitliefert (z. B. bei Snapchat): Bild, Titel, Text der Seite.
// Einmal pro Adresse, gemerkt für die Sitzung; nur die letzten 40 Nachrichten, damit beim Hochscrollen nicht alles auf einmal lädt.
const OG = new Map();
const urlOf = (m) => !m || m.deleted || (m.links || []).some((l) => l.title || l.img) || igPic(m) ? "" : soleLink(m) || ((m.text || "").match(/https?:\/\/[^\s<>"')\]]+/) || [""])[0].replace(/[.,!?:;]+$/, "");
function ogApply() {
  for (const m of S.msgs) {
    const u = urlOf(m), c = u && OG.get(u);
    if (c && c !== 1 && (c.title || c.img)) m.links = [{ url: u, title: c.title, summary: c.summary, img: c.img ? "x" : "", ext: c.img ? `${API}/link/img?u=${encodeURIComponent(c.img)}` : "", w: c.w, h: c.h }];
  }
}
function ogFetch() {
  const id = S.id, todo = [...new Set(S.msgs.slice(-40).map(urlOf).filter((u) => u && !OG.has(u)))].slice(0, 6);
  if (!todo.length) return;
  for (const u of todo) OG.set(u, 1);
  Promise.all(todo.map((u) => api(`/link?url=${encodeURIComponent(u)}`).then((r) => OG.set(u, r), () => OG.set(u, {}))))
    .then(() => { if (S.id === id && todo.some((u) => OG.get(u)?.title || OG.get(u)?.img)) drawMsgs({ stick: atBottom }); });
}
$("#conv").addEventListener("click", (e) => {
  const a = e.target.closest("[data-a]");
  if (!a) return;
  if (a.dataset.a === "back") return back();
  if (a.dataset.a === "gset") return groupSettings(cur());
  if (a.dataset.a === "igsview") return igtView(a.dataset.igt, a);
  if (a.dataset.a === "wasview") return waView(S.id);
  if (a.dataset.a === "info") return openInfo();
  if (a.dataset.a === "filter") return filterMenu();
  if (a.dataset.a === "call") return callSheet();
  if (a.dataset.a === "bday") return bdaySheet();
  if (a.dataset.a === "pin") return jumpPin();
  if (a.dataset.a === "code") return copyText(a.dataset.v);
  if (a.dataset.a === "sched") return schedMenu(a.dataset.id);
  if (a.dataset.a === "older") return loadMsgs({ older: true });
  if (a.dataset.a === "snapopen") return openSnaps();
  if (a.dataset.a === "dupopen") { (DUPS.get(a.dataset.id)?.ids || []).forEach((id) => DUP_OPEN.add(id)); const ids = DUPS.get(a.dataset.id)?.ids || [], had = new Set(ids.filter((id) => document.getElementById(`m-${id}`)));
    drawMsgs({ keepTop: true }); ids.forEach((id) => { if (!had.has(id)) document.getElementById(`m-${id}`)?.classList.add("in"); }); return; }
  if (a.dataset.a === "snapseen") return openSnaps(false, true);
  if (a.dataset.a === "openapp") return openApp(a.dataset.chat || null);
  if (a.dataset.a === "reply") return setReply(S.msgs.find((m) => m.id === a.dataset.id));
  if (a.dataset.a === "undo") return OUTBOX.find((m) => m.id === a.dataset.id)?.abort?.();
  if (a.dataset.a === "oq") return oqMenu(a.dataset.id);
  if (a.dataset.a === "iref") return gotoMsg(a.dataset.chat, a.dataset.m);
  if (a.dataset.a === "ida-opt") {
    const m = bubbleMsg(a); if (m) m.options = [];
    return send(a.dataset.opt);
  }
  if (a.dataset.a === "igslike") { const m = S.msgs.find((x) => x.id === a.dataset.id); return m && storyLike(m); }
  if (a.dataset.a === "seen") return markRead(cur());
  if (a.dataset.a === "sum") return sumSheet();
  if (a.dataset.a === "unseen") return markUnread(cur());
  if (a.dataset.a === "rx") { const m = S.msgs.find((x) => x.id === a.dataset.id); return m && toggleReaction(m, a.dataset.k); }
  if (a.dataset.a === "cancel") return S.edit ? setEdit(null) : setReply(null);
  if (a.dataset.a === "replies") {
    const ids = S.replies?.get(a.dataset.id) || []; if (!ids.length) return;
    const i = ((+a.dataset.n || 0)) % ids.length; a.dataset.n = i + 1;
    const el = document.getElementById(`m-${ids[i]}`);
    if (el) { el.scrollIntoView({ block: "center", behavior: "smooth" }); el.classList.add("flash"); setTimeout(() => el.classList.remove("flash"), 1200); }
    return;
  }
  if (a.dataset.a === "edits") { if (e.target.closest("a[href]") || getSelection()?.toString()) return; (S.openEdits ||= new Set()); const i = a.dataset.id; S.openEdits.has(i) ? S.openEdits.delete(i) : S.openEdits.add(i); bubbleGlide(`m-${i}`, () => drawMsgs()); return; }
  if (a.dataset.a === "jump") { const el = document.getElementById(`m-${a.dataset.id}`); if (el) { el.scrollIntoView({ block: "center", behavior: "smooth" }); el.classList.add("flash"); setTimeout(() => el.classList.remove("flash"), 1200); } return; }
  if (a.dataset.a === "play") return togglePlay(a.closest(".voice"));
  if (a.dataset.a === "igvideo") return playVideo(a);
  if (a.dataset.a === "embed") return playEmbed(a);
  if (a.dataset.a === "speed") return cycleSpeed(a);
  if (a.dataset.a === "vtext") return voiceText(a);
  if (a.dataset.a === "vword") return seekWord(a);
  if (a.dataset.a === "album") { const m = bubbleMsg(a); return m && albumView(m.id); }
  if (a.dataset.a === "igcap") { if (e.target.closest("a")) return; const id = a.dataset.id; IGOPEN.has(id) ? IGOPEN.delete(id) : IGOPEN.add(id); return bubbleGlide(`m-${id}`, () => drawMsgs()); }   // Tipp auf die Beschreibung: ganz/gekürzt (Links darin öffnen sich normal)
  if (a.dataset.a === "zoom") return a.dataset.src ? gallery(a.dataset.src) : lightbox(a.src);
  if (a.dataset.a === "video") return playVideo(a);
});
// ---------------- Sprachnachrichten ----------------
const audio = new Audio();
audio.preload = "none";
let cur$ = null, speed = 1;   // cur$ = Adresse der laufenden Nachricht
let MINI = { src: null, chat: "", mid: "", net: "", who: "", title: "", dur: 0, mime: "", text: "", words: null, sub: false, busy: false };   // sub: Untertitel an (bleibt für die nächste Nachricht)   // laufende Sprachnachricht für den Mini-Player (miniDraw)
const voiceEl = (src) => [...document.querySelectorAll(".voice")].find((v) => v.dataset.src === src);
// Mitlesen beim Abhören: Der Text steht als einzelne Wörter da, das gerade gesprochene leuchtet (hiWords). Zeitpunkte kommen von Cloudflare (f.words /
// S.vwords: [[Start s, Ende s, "Wort"], …]); ohne sie (Beeper, ältere Umwandlungen) wird geschätzt: die Länge der Nachricht nach Buchstaben auf die
// Wörter verteilt (data-p = Anteil). Ein Wort antippen springt dorthin.
function vtextHtml(f, t) {
  if (/^\(.*\)$/.test(t)) return esc(t);   // „(kein Text erkannt)“
  const words = f.src in S.voice ? S.vwords[f.src] : S.vwords[f.src] || f.words;   // in dieser Sitzung (neu) umgewandelt: nur dessen Wörter
  if (words?.length) return words.map(([a, b, w]) => `<span class="w" data-a="vword" data-s="${+a}" data-e="${+b}">${esc(w)}</span>`).join(" ");
  const parts = t.split(/(\s+)/), total = parts.reduce((n, x) => n + (x.trim() ? x.length + 1 : 0), 0) || 1;
  let at = 0;
  return parts.map((x) => { if (!x.trim()) return esc(x); const p = at / total; at += x.length + 1; return `<span class="w" data-a="vword" data-p="${p.toFixed(4)}">${esc(x)}</span>`; }).join("");
}
// Ohne echte Zeitpunkte: Pausen aus der Aufnahme selbst. Die Datei wird einmal dekodiert (Web Audio), die Lautstärke in 20-ms-Stücken gemessen;
// leise Stellen ab 0,3 s gelten als Pause. Die geschätzten Anteile (data-p) verteilen sich dann nur auf die gesprochene Zeit – macht jemand eine Pause,
// bleibt die Markierung stehen. Geht das Dekodieren nicht (alter Browser, Format), bleibt es bei der gleichmäßigen Schätzung.
const VAD = new Map();   // src → {segs: [[Start s, Ende s], …], speech: Summe s, dur} | "wait" | "fail"
function speechSegs(buf) {
  const ch = buf.getChannelData(0), rate = buf.sampleRate, hop = Math.max(1, Math.round(rate * 0.02)), rms = [];
  for (let i = 0; i + hop <= ch.length; i += hop) { let q = 0; for (let j = i; j < i + hop; j++) q += ch[j] * ch[j]; rms.push(Math.sqrt(q / hop)); }
  if (rms.length < 5) return null;
  const sorted = [...rms].sort((a, b) => a - b), lo = sorted[Math.floor(sorted.length * 0.1)], hi = sorted[Math.floor(sorted.length * 0.95)];
  if (!(hi > lo * 1.5)) return null;   // kein Unterschied zwischen leise und laut (Rauschen, Musik): lieber nichts erkennen
  const thr = lo + (hi - lo) * 0.15, fr = hop / rate, segs = [];
  let a = -1, quiet = 0;
  rms.forEach((v, i) => {
    if (v > thr) { if (a < 0) a = i; quiet = 0; }
    else if (a >= 0 && ++quiet * fr >= 0.3) { segs.push([a * fr, (i - quiet + 1) * fr]); a = -1; quiet = 0; }
  });
  if (a >= 0) segs.push([a * fr, rms.length * fr]);
  const out = segs.filter(([x, y]) => y - x >= 0.08);   // Knackser sind kein Sprechen
  const speech = out.reduce((n, [x, y]) => n + y - x, 0);
  return out.length && speech > 0.3 ? { segs: out, speech, dur: buf.duration } : null;
}
function vadLoad(src, mime) {
  if (VAD.has(src)) return;
  const AC = window.OfflineAudioContext || window.webkitOfflineAudioContext; if (!AC) { VAD.set(src, "fail"); return; }
  VAD.set(src, "wait");
  fetch(mediaUrl({ src, mime }), { credentials: "same-origin" }).then((r) => { if (!r.ok) throw new Error(r.status); return r.arrayBuffer(); })
    .then((ab) => new AC(1, 2, 16000).decodeAudioData(ab))
    .then((buf) => { VAD.set(src, speechSegs(buf) || "fail"); hiWords(); })
    .catch(() => VAD.set(src, "fail"));
}
function vadTime(v, p) {   // Anteil am Text (0…1) → Zeitpunkt in der Aufnahme, Pausen übersprungen
  let left = p * v.speech;
  for (const [a, b] of v.segs) { if (left <= b - a) return a + left; left -= b - a; }
  return v.segs[v.segs.length - 1][1];
}
// Ein Wort beginnt nie in einer Pause: liegt der Beginn in der Stille, gilt der Anfang des nächsten Sprechstücks. Geschätzte Wörter, die
// in den letzten 0,25 s vor einer Pause beginnen würden, gehören auch schon hinter die Pause (sonst leuchtet nach „Hallo …“ das nächste
// Wort, obwohl es erst nach der Pause kommt). Echte Zeiten (Whisper) rechnen die Stille davor oft mit ein – deshalb auch für sie.
const VAD_SNAP = 0.25;
function snapStart(v, t, est) {
  for (let i = 0; i < v.segs.length; i++) {
    const [a, b] = v.segs[i];
    if (t < a) return a;
    if (t <= b) return est && i + 1 < v.segs.length && b - t < VAD_SNAP ? v.segs[i + 1][0] : t;
  }
  return t;
}
function wordStart(w, d, src) {   // Beginn eines Worts in s: echt (data-s), nach Pausen verteilt oder gleichmäßig geschätzt
  const v = VAD.get(src), ok = v && typeof v === "object", k = ok && d && v.dur ? d / v.dur : 1;
  if (w.dataset.s !== undefined) return ok ? snapStart(v, +w.dataset.s / k, false) * k : +w.dataset.s;
  return ok ? snapStart(v, vadTime(v, +w.dataset.p), true) * k : +w.dataset.p * d;
}
const HI = { el: null, raf: 0 };
function hiWords() {   // das gerade gesprochene Wort der laufenden (oder pausierten) Sprachnachricht markieren – nur das eine Element ändert sich
  const v = cur$ && voiceEl(cur$), box = v?.nextElementSibling?.classList.contains("vtext") ? v.nextElementSibling : null;
  let hit = null;
  if (box) {
    const d = isFinite(audio.duration) && audio.duration > 0 ? audio.duration : +v.dataset.dur || 0;
    const t = SCRUB.src === cur$ ? SCRUB.p * d : audio.currentTime || 0;
    if (box.querySelector(".w")) vadLoad(cur$, v.dataset.mime || "");   // Pausen aus der Aufnahme holen (einmal) – für geschätzte und echte Zeiten
    if (!audio.ended && (t > 0 || !audio.paused)) {
      for (const w of box.querySelectorAll(".w")) {
        const start = wordStart(w, d, cur$);
        if (start > t + 0.03) break;
        hit = w;
      }
      if (hit?.dataset.e !== undefined && t > +hit.dataset.e + 1.5) hit = null;   // längere Pause nach dem Wort: nichts leuchtet
    }
  }
  if (hit === HI.el) return;
  HI.el?.classList.remove("now");
  hit?.classList.add("now");
  HI.el = hit;
}
function hiLoop() { hiWords(); if (MINI.sub) miniSubDraw(); HI.raf = audio.paused ? 0 : requestAnimationFrame(hiLoop); }   // timeupdate kommt nur ~4× pro Sekunde – zu grob fürs Mitlesen
function seekWord(w) {   // Wort im Text antippen: Sprachnachricht springt dorthin und spielt
  const box = w.closest(".vtext"), v = box && voiceEl(box.dataset.src); if (!v) return;
  const d = v.dataset.src === cur$ && isFinite(audio.duration) && audio.duration > 0 ? audio.duration : +v.dataset.dur || 0;
  const p = d ? wordStart(w, d, v.dataset.src) / d : +w.dataset.p || 0;
  if (getSelection?.().toString()) return;   // Text wird gerade markiert (kopieren): nicht springen
  const wasOther = v.dataset.src !== cur$;
  seekTo(v, Math.min(0.999, Math.max(0, p)));
  if (!wasOther && audio.paused) audio.play().catch(() => {});
}
// Verschieben: Wellenbild antippen oder ziehen (wie in WhatsApp). Beim Ziehen zeigen Balken, Griff und Zeit die Stelle, losgelassen wird dorthin gesprungen –
// läuft die Nachricht, spielt sie von dort weiter. Senkrechtes Wischen scrollt weiter den Chat (touch-action: pan-y), das bricht das Verschieben ab.
// SCRUB merkt sich die Adresse (nicht das Element): wird der Chat währenddessen neu gezeichnet, zieht man am neuen Player weiter.
const SCRUB = { src: null, id: 0, p: 0 };
const speedTxt = () => `${speed}×`.replace("1.5", "1,5");
const barOn = (i, n, p) => p > 0 && (i + 0.5) / n <= p;   // Balken gilt als gespielt, sobald der Griff über seiner Mitte steht – Farbe und Strich passen zusammen
function vState(src, dur) {   // {p, time, playing, cls} eines Players – für fileHtml (beim Zeichnen) und paint (bei jedem Tick)
  // Ohne Adresse (Sprachnachricht wartet noch aufs Hochladen): nichts läuft. Sonst galt undefined === undefined als Treffer, SCRUB.hold
  // fehlte – Absturz beim Zeichnen, und die Aufnahme wurde nie hochgeladen.
  if (!src) return { p: 0, time: +dur ? mmss(+dur) : "", playing: false, cls: "" };
  const on = src === cur$, scrub = src === SCRUB.src, d = on && isFinite(audio.duration) && audio.duration > 0 ? audio.duration : +dur || 0;
  const hold = SCRUB.hold?.src === src ? SCRUB.hold.p : null;
  const t = on ? audio.currentTime || 0 : 0, p = scrub ? SCRUB.p : hold !== null ? hold : on && d ? Math.min(1, t / d) : 0, playing = on && !audio.paused && !audio.ended;
  const time = d ? mmss(scrub || hold !== null ? p * d : on && t > 0 ? t : d) : on && t > 0 ? mmss(t) : "";
  return { p, time, playing, cls: [playing && "playing", scrub && "scrub", p > 0 && "pos"].filter(Boolean).join(" ") };
}
function paint() {   // Zustand der Player bei jedem Tick (nur was sich ändert, damit nichts flackert)
  document.querySelectorAll(".voice").forEach((v) => {
    const s = vState(v.dataset.src, v.dataset.dur);
    for (const c of ["playing", "scrub", "pos"]) v.classList.toggle(c, s.cls.split(" ").includes(c));
    const ic = v.querySelector(".play .ms"), icon = s.playing ? "pause" : "play_arrow"; if (ic && ic.textContent !== icon) { ic.textContent = icon; ic.parentElement.setAttribute("aria-label", s.playing ? "Pause" : "Abspielen"); }
    const all = v.querySelectorAll(".wave i"); all.forEach((b, i) => b.classList.toggle("on", barOn(i, all.length, s.p)));
    const kn = v.querySelector(".knob"); if (kn) kn.style.left = `${(s.p * 100).toFixed(2)}%`;
    v.querySelector(".wave")?.setAttribute("aria-valuenow", Math.round(s.p * 100));
    const du = v.querySelector(".dur"); if (du && du.textContent !== s.time) du.textContent = s.time;
    const sp = v.querySelector(".spd"); if (sp && sp.textContent !== speedTxt()) sp.textContent = speedTxt();
  });
  hiWords(); miniDraw();
}
// ---------------- Mini-Player oben: die laufende Sprachnachricht weiterhören, wenn ihr Player nicht zu sehen ist ----------------
// (hochgescrollt, anderer Chat, Chatliste). Zeigt Absender und Chat, Fortschritt, Pause/Weiter, Tempo und ✕ (beenden). Tipp auf den Text
// springt zur Nachricht (auch in einen anderen Chat, gotoMsg). Läuft über dasselbe audio wie die Player im Chat – nichts doppelt.
function miniOnScreen() {   // Player der laufenden Nachricht sichtbar im Verlauf (nicht unter Kopf oder Eingabe)?
  const v = cur$ && voiceEl(cur$); if (!v || !v.closest("#msgs") || !document.body.contains(v)) return false;
  const r = v.getBoundingClientRect(), top = $(".chead")?.getBoundingClientRect().bottom ?? 0, bot = $("#dock")?.getBoundingClientRect().top ?? innerHeight;
  return r.height > 0 && r.bottom > top + 8 && r.top < bot - 8;
}
function miniDraw() {
  const on = !!cur$ && MINI.src === cur$ && !audio.ended && (!audio.paused || audio.currentTime > 0 || !!SCRUB.hold) && !miniOnScreen();
  let el = $("#mini");
  document.body.classList.toggle("minitop", on && !S.id);   // Chatliste: Platz oben frei halten
  if (!on) { if (el && !el.classList.contains("out")) { el.classList.add("out"); setTimeout(() => { if (el.classList.contains("out")) el.hidden = true; }, 180); } return; }
  if (!el) {
    el = document.createElement("div"); el.id = "mini"; el.className = "mini";
    el.innerHTML = `<button class="icon-btn" data-m="play" aria-label="Pause"><span class="ms">pause</span></button>
      <div class="mtxt" data-m="go" role="button" title="Zur Nachricht"><b></b><small></small><span class="mbar"><i></i></span></div>
      <button class="mspd" data-m="speed" aria-label="Tempo"></button><button class="icon-btn msubbtn" data-m="sub" aria-label="Untertitel" title="Mitlesen (Text der Sprachnachricht)"><span class="ms">subtitles</span></button><button class="icon-btn" data-m="close" aria-label="Beenden"><span class="ms">close</span></button>
      <div class="msub" hidden><div class="msubin"></div></div>`;
    el.addEventListener("click", (e) => {
      const a = e.target.closest("[data-m]")?.dataset.m;
      if (a === "play") { if (audio.paused) audio.play().catch(() => {}); else audio.pause(); }
      else if (a === "speed") cycleSpeed();
      else if (a === "sub") miniSubToggle();
      else if (a === "close") { audio.pause(); cur$ = null; MINI.src = null; audio.removeAttribute("src"); paint(); }
      else if (a === "go" && MINI.mid) gotoMsg(MINI.chat, MINI.mid);
      else if (a === "go" && MINI.chat) go(grpOf(MINI.chat)?.id || MINI.chat);
    });
    document.body.append(el);
  }
  // Platz: über dem Verlauf unter dem Kopf des Chats; ohne offenen Chat oben über der Liste (am PC in der jeweiligen Spalte)
  const host = (S.id ? $("#conv") : $(".side"))?.getBoundingClientRect();
  const below = S.id ? Math.max(0, ...["#conv .chead", "#conv .pinbar", "#conv .codebar"].map((q) => { const x = $(q); if (!x || x.hidden) return 0; const r = x.getBoundingClientRect(); return r.height ? r.bottom : 0; })) : 0;   // unter Kopf, angehefteten Nachrichten und Code-Leiste
  if (host?.width) { el.style.left = `${host.left + 10}px`; el.style.width = `${host.width - 20}px`; }
  const tl = !S.id && document.body.classList.contains("lsrch") ? $("#tools") : null;   // Suche offen: unter das Suchfeld
  const tb = tl && !tl.hidden ? tl.getBoundingClientRect().bottom : 0;
  el.style.top = below ? `${below + 4}px` : tb ? `${tb + 4}px` : "";
  el.hidden = false; el.classList.remove("out");
  if (MINI.net) el.dataset.net = MINI.net; else delete el.dataset.net;
  const d = isFinite(audio.duration) && audio.duration > 0 ? audio.duration : MINI.dur, t = audio.currentTime || 0, playing = !audio.paused;
  const here = MINI.chat && (MINI.chat === S.id || grpOf(MINI.chat)?.id === S.id);
  el.querySelector("b").textContent = MINI.who;
  el.querySelector("small").textContent = [here ? "" : MINI.title, d ? `${mmss(t)} / ${mmss(d)}` : mmss(t)].filter(Boolean).join(" · ");
  el.querySelector(".mbar i").style.width = `${d ? Math.min(100, (t / d) * 100).toFixed(1) : 0}%`;
  const ic = el.querySelector("[data-m=play] .ms"), icon = playing ? "pause" : "play_arrow";
  if (ic.textContent !== icon) { ic.textContent = icon; ic.parentElement.setAttribute("aria-label", playing ? "Pause" : "Weiter"); }
  const sp = el.querySelector(".mspd"); if (sp.textContent !== speedTxt()) sp.textContent = speedTxt();
  miniSubDraw();
  document.documentElement.style.setProperty("--minih", `${el.offsetHeight}px`);
}
// ---------------- Untertitel im Mini-Player: drei Zeilen Text, das gerade gesprochene Wort leuchtet, die Zeilen laufen mit ----------------
// Text und Wort-Zeiten wie beim Mitlesen im Chat (S.voice/S.vwords, f.transcript/f.words). Ohne Zeiten: nach Buchstaben auf die Länge verteilt.
// Noch kein Text: beim Einschalten umwandeln lassen (wie der Text-Knopf an der Sprachnachricht).
function miniSubToggle() {
  MINI.sub = !MINI.sub; MINI.subKey = "";
  miniSubFetch(); miniDraw();
}
function miniSubFetch() {
  if (MINI.sub && !MINI.text && !MINI.busy && MINI.src) {
    const src = MINI.src; MINI.busy = true;
    transcript(src, MINI.mime, S.id === MINI.chat ? MINI.chat : null).then((t) => {
      if (MINI.src !== src) return;
      MINI.text = t || ""; MINI.words = S.vwords[src] || null; if (t) S.voice[src] = t;
    }).catch((e) => toast(`Umwandeln ging nicht: ${e.message}`)).finally(() => { if (MINI.src === src) { MINI.busy = false; MINI.subKey = ""; miniDraw(); } });
  }
}
function miniWordList() {   // [[Start s, Wort], …]
  if (MINI.words?.length) return MINI.words.map(([a, , w]) => [+a, String(w)]);
  const parts = (MINI.text || "").split(/\s+/).filter(Boolean), total = parts.reduce((n, x) => n + x.length + 1, 0) || 1;
  const d = isFinite(audio.duration) && audio.duration > 0 ? audio.duration : MINI.dur || 0;
  let at = 0;
  return parts.map((w) => { const s0 = (at / total) * d; at += w.length + 1; return [s0, w]; });
}
function miniSubDraw() {
  const el = $("#mini"), box = el?.querySelector(".msub"); if (!box) return;
  el.querySelector(".msubbtn")?.classList.toggle("on", !!MINI.sub);
  box.hidden = !MINI.sub; if (!MINI.sub) return;
  if (!MINI.text && S.voice[MINI.src]) { MINI.text = S.voice[MINI.src]; MINI.words = S.vwords[MINI.src] || MINI.words; }   // inzwischen im Chat umgewandelt
  const inner = box.firstElementChild;
  const key = `${MINI.src}|${MINI.text.length}|${MINI.busy}|${MINI.words?.length || 0}`;
  if (MINI.subKey !== key) {   // Text neu aufbauen (nur wenn sich etwas geändert hat)
    MINI.subKey = key; MINI.subW = miniWordList(); MINI.subI = -1;
    inner.style.transform = "";
    inner.innerHTML = MINI.busy ? '<span class="msubwait">Wird umgewandelt …</span>' : !MINI.text ? '<span class="msubwait">Kein Text zu dieser Sprachnachricht</span>'
      : /^\(.*\)$/.test(MINI.text) ? `<span class="msubwait">${esc(MINI.text)}</span>` : MINI.subW.map(([, w], i) => `<span data-i="${i}">${esc(w)}</span>`).join(" ");
  }
  if (!MINI.subW?.length || !MINI.text) return;
  const t = audio.currentTime || 0;
  let i = -1; for (let k = 0; k < MINI.subW.length && MINI.subW[k][0] <= t + 0.03; k++) i = k;
  if (i === MINI.subI) return;
  inner.querySelector(".now")?.classList.remove("now");
  MINI.subI = i;
  const w = i >= 0 ? inner.querySelector(`[data-i="${i}"]`) : null;
  w?.classList.add("now");
  const lh = parseFloat(getComputedStyle(box).lineHeight) || 21;
  const y = w ? Math.max(0, Math.min(w.offsetTop - lh, inner.scrollHeight - 3 * lh)) : 0;   // aktuelle Zeile in der Mitte (am Anfang oben, am Ende unten)
  inner.style.transform = `translateY(${-Math.max(0, y)}px)`;
}
let miniRaf = 0;
const miniSoon = () => { if (!miniRaf) miniRaf = requestAnimationFrame(() => { miniRaf = 0; miniDraw(); }); };
document.addEventListener("scroll", () => { if (cur$) miniSoon(); }, true);   // Verlauf scrollt: Player raus aus dem Bild → Mini-Player
addEventListener("resize", () => { if (cur$) miniSoon(); });
audio.addEventListener("timeupdate", paint);
audio.addEventListener("play", () => { paint(); if (!HI.raf) HI.raf = requestAnimationFrame(hiLoop); });
audio.addEventListener("pause", paint);
audio.addEventListener("ended", () => { audio.pause(); audio.currentTime = 0; paint(); });
audio.addEventListener("seeked", paint);
audio.addEventListener("loadedmetadata", paint);
audio.addEventListener("error", () => { SCRUB.hold = null; toast("Sprachnachricht konnte nicht geladen werden"); paint(); });
function togglePlay(v) {
  const src = v.dataset.src;
  if (cur$ !== src) {
    const m = bubbleMsg(v), c = known(cid(m)) || cur();
    const f = m?.files?.find((x) => x.src === src);
    const net = (m ? msgNet(m) : "") || netKey(c?.network);
    MINI = { src, chat: m ? cid(m) : S.id || "", mid: m ? mid(m) : "", net, who: m ? (m.mine ? "Du" : clean(m.sender) || clean(c?.title || "")) : "Sprachnachricht", title: clean(cur()?.title || ""), dur: +v.dataset.dur || 0,
      mime: v.dataset.mime || "", text: S.voice[src] || f?.transcript || "", words: S.vwords[src] || f?.words || null, sub: MINI.sub, busy: false };
    miniSubFetch();   // Untertitel sind an: Text gleich holen
    audio.pause(); cur$ = src;
    audio.src = mediaUrl({ src, mime: v.dataset.mime || "" });
    audio.playbackRate = speed;
  }
  if (audio.paused) audio.play().catch(() => {}); else audio.pause();
  paint();
}
function cycleSpeed(btn) {
  speed = speed === 1 ? 1.5 : speed === 1.5 ? 2 : 1;
  audio.playbackRate = speed; paint();
}
function seekTo(v, p) {   // zu einem Anteil (0–1) springen; eine andere Nachricht wird geladen und gespielt, die laufende/pausierte bleibt wie sie ist
  const src = v.dataset.src;
  if (src !== cur$) togglePlay(v);
  SCRUB.hold = { src, p };   // bis das Audio dort steht, zeigt der Player die Zielstelle (kein Zurückspringen auf 0 beim Laden)
  const go = () => { if (cur$ !== src) return; if (isFinite(audio.duration) && audio.duration > 0) audio.currentTime = Math.min(audio.duration * p, Math.max(0, audio.duration - 0.05)); SCRUB.hold = null; paint(); };
  isFinite(audio.duration) && audio.duration > 0 && audio.readyState >= 1 ? go() : audio.addEventListener("loadedmetadata", go, { once: true });
}
const wavePos = (v, e) => { const r = v?.querySelector(".wave")?.getBoundingClientRect(); return r?.width ? Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)) : SCRUB.p; };
document.addEventListener("pointerdown", (e) => {
  const w = e.target.closest?.("#msgs .voice .wave"); if (!w || e.button) return;
  const v = w.closest(".voice");
  Object.assign(SCRUB, { src: v.dataset.src, id: e.pointerId, p: 0 }); SCRUB.p = wavePos(v, e);
  try { w.setPointerCapture(e.pointerId); } catch { /* ältere WebView */ }
  buzz(8); paint();
});
document.addEventListener("pointermove", (e) => { if (SCRUB.src && e.pointerId === SCRUB.id) { SCRUB.p = wavePos(voiceEl(SCRUB.src), e); paint(); } });
function scrubEnd(e, commit) {
  if (!SCRUB.src || e.pointerId !== SCRUB.id) return;
  const src = SCRUB.src, p = SCRUB.p, v = voiceEl(src);
  SCRUB.src = null;
  try { v?.querySelector(".wave")?.releasePointerCapture(e.pointerId); } catch { /* egal */ }
  if (commit && v) seekTo(v, p);
  paint();
}
document.addEventListener("pointerup", (e) => scrubEnd(e, true));
document.addEventListener("pointercancel", (e) => scrubEnd(e, false));   // z. B. wenn der Chat zu scrollen beginnt
// Lokal auf dem Prozessor dauert eine Nachricht eine Weile: der Dienst antwortet nach ~50 s mit „pending“ (sonst bricht Cloudflare bei ~100 s ab) – dann einfach noch einmal fragen
// Der Dienst rechnet auch weiter, wenn man den Chat verlässt oder die App zugeht; ist er fertig, meldet er „stt“ und der Chat lädt den Text.
// Nachgefragt wird nur, solange der Chat offen ist und die App vorne – sonst kostet das Warten nichts.
async function transcript(src, mime, chat, redo = false) {
  const until = Date.now() + 10 * 60000;
  for (let first = true; ; first = false) {
    let r;
    try { r = await api(`/transcript?src=${encodeURIComponent(src)}&mime=${encodeURIComponent(mime)}${first && chat ? `&chat=${encodeURIComponent(chat)}` : ""}${first && redo ? "&redo=true" : ""}`); }
    catch (e) { if (first) throw e; r = { pending: true }; }   // Netz kurz weg (App im Hintergrund): weiter warten, der Dienst rechnet ja
    if (!r.pending) { if (r.words?.length) S.vwords[src] = r.words; else delete S.vwords[src]; return r.text; }
    if (Date.now() > until) throw new Error("Das Umwandeln dauert gerade zu lange – gleich noch einmal versuchen");
    await new Promise((ok) => setTimeout(ok, 3000));
    if (S.id !== chat || document.hidden) return null;   // Chat verlassen: nicht weiter nachfragen, das Ende kommt als Ereignis
  }
}
async function voiceText(btn) {
  const bw = btn.closest(".bw")?.id, draw = () => bubbleGlide(bw, () => drawMsgs());
  const src = btn.dataset.src, f = S.msgs.flatMap((m) => m.files).find((x) => x.src === src), have = f?.transcript || S.voice[src];
  S.vopen[src] = !(S.vopen[src] ?? (PREFS.stt_auto && !!have));
  if (S.vopen[src] && !have) {
    if (S.vbusy[src]) return;   // läuft schon
    S.vbusy[src] = true; buzz(10); draw();   // sofort zeigen, dass der Tipp angekommen ist und gerade umgewandelt wird
    toast(PREFS.stt_cf ? "Sprachnachricht wird mit Cloudflare umgewandelt …" : PREFS.stt_local ? "Sprachnachricht wird lokal umgewandelt …" : "Sprachnachricht wird umgewandelt …");
    try { const t = await transcript(src, f?.mime || "", S.id); if (t !== null) S.voice[src] = t || "(kein Text erkannt)"; } catch (e) { S.vopen[src] = false; toast(e.message); }
    finally { delete S.vbusy[src]; }
  }
  draw();
}
// Text-Knopf lange drücken (am PC Rechtsklick): neu umwandeln – mit dem Modell, das gerade in den Einstellungen gewählt ist; der neue Text ersetzt den alten
async function voiceRedo(src) {
  if (!src || S.vbusy[src]) return;
  const f = S.msgs.flatMap((m) => m.files).find((x) => x.src === src);
  S.vredo ||= {}; S.vredo[src] = true; S.vbusy[src] = true; S.vopen[src] = true; buzz(15); drawMsgs();
  toast(PREFS.stt_cf ? "Wird neu umgewandelt (Cloudflare) …" : PREFS.stt_local ? "Wird neu lokal umgewandelt …" : "Wird neu umgewandelt (Beeper) …");
  try { const t = await transcript(src, f?.mime || "", S.id, true); if (t !== null) S.voice[src] = t || "(kein Text erkannt)"; }
  catch (e) { toast(e.message); }
  finally { delete S.vbusy[src]; delete S.vredo[src]; }
  drawMsgs();
}
{ let t = 0, fired = false;
  const stop = () => clearTimeout(t);
  document.addEventListener("pointerdown", (e) => { const b = e.target.closest?.("#msgs .vtbtn"); if (!b || e.button) return; fired = false; stop();
    t = setTimeout(() => { fired = true; voiceRedo(b.dataset.src); }, 500); });
  for (const ev of ["pointerup", "pointercancel"]) document.addEventListener(ev, stop, true);
  document.addEventListener("click", (e) => { if (fired && e.target.closest?.(".vtbtn")) { fired = false; e.preventDefault(); e.stopPropagation(); } }, true);   // Loslassen danach klappt nicht zu
  document.addEventListener("contextmenu", (e) => { const b = e.target.closest?.("#msgs .vtbtn"); if (!b) return; e.preventDefault(); stop(); voiceRedo(b.dataset.src); });
}
// Video-Player wie in Beeper: oben "Video · MP4 Video", groß in der Mitte, dicker Spulbalken, Text der Nachricht, unten Pause, Reaktion, Antworten, Download
function playVideo(el) {
  document.querySelector(".vp")?.remove();
  const m = bubbleMsg(el), mime = el.dataset.mime || "video/mp4", igUrl = el.dataset.url || "";
  // Abspielliste: bei zusammengefügten Snapchat-Stücken alle, sonst nur das eine Video
  const clips = igUrl ? [{ url: igUrl, duration: 0 }] : (m && CLIPS.get(m.id)) || [{ src: el.dataset.src, mime: el.dataset.mime, duration: 0 }];
  const urlOf = (c) => c.url ? `${API}/video?url=${encodeURIComponent(c.url)}` : mediaUrl(c);
  const dur = clips.map((c) => c.duration || 0);
  const kindName = igUrl ? "Instagram Video" : `${(mime.split("/")[1] || "mp4").split(";")[0].replace("quicktime", "mov").toUpperCase()} Video`;
  const d = document.createElement("div");
  d.className = el.classList.contains("round") ? "vp round" : "vp";   // Videokreis: auch im Player rund
  d.innerHTML = `<div class="vp-top"><button class="icon-btn" data-v="close" aria-label="Zurück"><span class="ms">arrow_back</span></button><div><b>Video</b><small>${esc(kindName)}${clips.length > 1 ? ` · ${clips.length} Teile` : ""}${m && !m.mine && m.sender ? ` · ${esc(clean(m.sender))}` : ""}</small></div></div>
    <div class="vp-stage"><video playsinline preload="auto"></video><video playsinline preload="auto" class="next"></video><button class="vp-big" data-v="play" aria-label="Pause"><span class="ms">pause</span></button></div>
    <div class="vp-bar"><div class="vp-track" data-v="seek">${clips.length > 1 ? '<span class="vp-cuts"></span>' : ""}<i class="vp-fill"></i><b class="vp-thumb"></b><i class="vp-end"></i></div><span class="vp-time">0:00</span></div>
    ${m?.text ? `<div class="vp-cap">${autolink(esc(m.text))}</div>` : ""}
    <div class="vp-rx" hidden>${QUICK.map((k) => `<button data-r="${esc(k)}">${esc(k)}</button>`).join("")}</div>
    <div class="vp-acts"><button data-v="play" aria-label="Pause"><span class="ms">pause</span></button>${m ? '<button data-v="emo" aria-label="Reagieren"><span class="ms">add_reaction</span></button><button data-v="reply" aria-label="Antworten"><span class="ms">reply</span></button>' : ""}
      <a data-v="dl" href="${urlOf(clips[0])}" download="video.mp4" aria-label="Herunterladen"><span class="ms">download</span></a></div>`;
  const [vA, vB] = d.querySelectorAll("video"), fill = d.querySelector(".vp-fill"), thumb = d.querySelector(".vp-thumb"), time = d.querySelector(".vp-time"), big = d.querySelector(".vp-big");
  const cuts = d.querySelector(".vp-cuts"), dl = d.querySelector("[data-v=dl]");
  // Zwei Video-Elemente: eins spielt, das andere lädt schon das nächste Stück – beim Ende wird nur umgeschaltet (kein Ruckler)
  let act = vA, idle = vB, i = 0, raf = 0, hideT, wantPlay = true;
  const load = (v, k) => { v.dataset.k = k; v.src = urlOf(clips[k]); v.load(); };
  const before = (k) => dur.slice(0, k).reduce((a, x) => a + x, 0);
  const total = () => dur.reduce((a, x) => a + x, 0);
  const paintBar = () => {
    const t = before(i) + (act.currentTime || 0), T = total(), p = T ? Math.min(1, t / T) : 0;
    fill.style.width = `${p * 100}%`; thumb.style.left = `${p * 100}%`;
    time.textContent = `${mmss(t)} / ${T ? mmss(T) : "–:–"}`;
    if (cuts && T) cuts.innerHTML = dur.slice(0, -1).map((_, k) => `<i style="left:${(before(k + 1) / T) * 100}%"></i>`).join("");
  };
  const icons = () => { const ic = act.paused && !wantPlay ? "play_arrow" : "pause"; d.querySelectorAll("[data-v=play] .ms").forEach((x) => (x.textContent = ic)); };
  const loop = () => { paintBar(); if (!act.paused) raf = requestAnimationFrame(loop); };   // nur solange es läuft
  const flash = () => { big.classList.add("show"); clearTimeout(hideT); if (wantPlay) hideT = setTimeout(() => big.classList.remove("show"), 900); };
  const show = () => { act.classList.remove("next"); idle.classList.add("next"); dl.href = urlOf(clips[i]); };
  const preloadNext = () => { if (i + 1 < clips.length) { if (idle.dataset.k !== String(i + 1)) load(idle, i + 1); } };
  function go(k, at = 0) {   // zu Stück k springen (at = Sekunde darin)
    if (k === +idle.dataset.k && idle.readyState >= 1) { [act, idle] = [idle, act]; act.pause(); }
    else if (k !== i || !act.src) load(act, k);
    i = k; show();
    const start = () => { try { act.currentTime = at; } catch { /* noch nicht bereit */ } if (wantPlay) act.play().catch(() => {}); paintBar(); };
    act.readyState >= 1 ? start() : act.addEventListener("loadedmetadata", start, { once: true });
    idle.pause(); preloadNext();
  }
  for (const v of [vA, vB]) {
    v.addEventListener("loadedmetadata", () => { const k = +v.dataset.k; if (isFinite(v.duration)) dur[k] = v.duration; paintBar(); });
    v.addEventListener("play", () => { if (v !== act) return; icons(); flash(); cancelAnimationFrame(raf); loop(); });
    v.addEventListener("pause", () => { if (v !== act) return; icons(); cancelAnimationFrame(raf); paintBar(); });
    v.addEventListener("ended", () => { if (v !== act) return; if (i + 1 < clips.length) go(i + 1); else { wantPlay = false; icons(); flash(); } });
    v.addEventListener("error", () => {
      if (v !== act) return;
      if (igUrl) { vA.removeAttribute("src"); d.remove(); playEmbed(el); return; }
      toast("Video konnte nicht geladen werden");
    });
  }
  const toggle = () => { if (act.ended && i === clips.length - 1) { wantPlay = true; return go(0); } wantPlay = act.paused; wantPlay ? act.play() : act.pause(); icons(); flash(); };
  const track = d.querySelector(".vp-track");
  const seekTo = (x) => {   // Position auf dem gemeinsamen Balken → Stück + Sekunde darin
    const r = track.getBoundingClientRect(), T = total(); if (!T) return;
    let t = Math.min(1, Math.max(0, (x - r.left) / r.width)) * T, k = 0;
    while (k < clips.length - 1 && t >= dur[k]) { t -= dur[k]; k++; }
    if (k === i) { act.currentTime = t; paintBar(); } else go(k, t);
  };
  track.addEventListener("pointerdown", (e) => { track.setPointerCapture(e.pointerId); track.classList.add("drag"); seekTo(e.clientX); });
  track.addEventListener("pointermove", (e) => { if (track.hasPointerCapture(e.pointerId)) seekTo(e.clientX); });
  track.addEventListener("pointerup", () => track.classList.remove("drag"));
  const close = (fromHistory) => { if (fromHistory !== true) ovClosed(); wantPlay = false; vA.pause(); vB.pause(); cancelAnimationFrame(raf); d.classList.add("out"); setTimeout(() => { vA.removeAttribute("src"); vB.removeAttribute("src"); d.remove(); }, 180); };
  d.addEventListener("click", (e) => {
    const r = e.target.closest("[data-r]"); if (r && m) { toggleReaction(m, r.dataset.r); d.querySelector(".vp-rx").hidden = true; return toast(`${r.dataset.r} gesendet`); }
    const a = e.target.closest("[data-v]")?.dataset.v;
    if (a === "close") return close();
    if (a === "play" || (!a && e.target.closest(".vp-stage"))) return toggle();
    if (a === "emo") { const x = d.querySelector(".vp-rx"); x.hidden = !x.hidden; return; }
    if (a === "reply") { close(); return setReply(m); }
  });
  addEventListener("keydown", function k(e) { if (!d.isConnected) return removeEventListener("keydown", k); if (e.key === "Escape") close(); if (e.key === " ") { e.preventDefault(); toggle(); } });
  document.body.append(d);
  ovOpen(m ? `video/${encodeURIComponent(m.id)}` : "bild", () => close(true));
  go(0);
}
// Geteiltes Video (Instagram, YouTube, TikTok) im eingebetteten Player der Seite; oben rechts öffnet es in deren App
function playEmbed(el) {
  const e = embedOf(el.dataset.url); if (!e) return;
  document.querySelector(".vp")?.remove();
  const m = bubbleMsg(el), d = document.createElement("div");
  d.className = "vp emb";
  d.innerHTML = `<div class="vp-top"><button class="icon-btn" data-v="close" aria-label="Zurück"><span class="ms">arrow_back</span></button><div><b>${esc(e.name)}</b><small>${m && !m.mine && m.sender ? esc(clean(m.sender)) : esc(host(el.dataset.url))}</small></div>
    <a class="icon-btn" href="${esc(el.dataset.url)}" target="_blank" rel="noopener noreferrer" aria-label="In ${esc(e.name)} öffnen" title="In ${esc(e.name)} öffnen"><span class="ms">open_in_new</span></a></div>
    <div class="vp-stage emb-stage"><div class="emb-wait"><span class="ms">refresh</span></div><iframe src="${esc(e.src)}" allow="autoplay; encrypted-media; fullscreen; picture-in-picture" allowfullscreen referrerpolicy="strict-origin-when-cross-origin"></iframe></div>`;
  d.querySelector("iframe").addEventListener("load", () => d.querySelector(".emb-wait")?.remove(), { once: true });
  const close = (fromHistory) => { if (fromHistory !== true) ovClosed(); d.classList.add("out"); setTimeout(() => d.remove(), 180); };
  d.addEventListener("click", (ev) => { if (ev.target.closest("[data-v=close]")) close(); });
  addEventListener("keydown", function k(ev) { if (!d.isConnected) return removeEventListener("keydown", k); if (ev.key === "Escape") close(); });
  document.body.append(d);
  ovOpen(m ? `video/${encodeURIComponent(m.id)}` : "bild", () => close(true));
}
// Wo das Bild gerade klein zu sehen ist (Kontaktinfo oder Verlauf) – von dort wächst es ins Vollbild und geht beim Schließen dorthin zurück
function thumbRect(src) {
  const box = $("#info") || $("#msgs"); if (!src || !box) return null;
  const v = box.getBoundingClientRect();
  for (const el of box.querySelectorAll("[data-src]")) {
    if (el.dataset.src !== src) continue;
    const r = (el.matches("img") ? el : el.querySelector("img") || el).getBoundingClientRect();
    if (r.width > 8 && r.height > 8 && r.bottom > v.top + 40 && r.top < v.bottom - 40) return r;
  }
  return null;
}
function thumbShift(img, r) {   // transform, mit dem das große Bild genau über der Vorschau liegt
  const b = img.getBoundingClientRect(); if (!r || !b.width || !b.height) return null;
  return `translate(${r.left + r.width / 2 - b.left - b.width / 2}px, ${r.top + r.height / 2 - b.top - b.height / 2}px) scale(${Math.max(r.width / b.width, r.height / b.height)})`;
}
// Vollbild wie in Beeper: alle Bilder des Chats, durchwischen nach links/rechts, nach unten wischen schließt
function lightbox(src, items = null, start = 0) {
  document.querySelector(".lightbox")?.remove();
  const list = items || [{ url: src }];
  const d = document.createElement("div");
  d.className = `lightbox${list.every((x) => x.av) ? " lb-av" : ""}`;   // Profilbilder: immer gleich groß, egal wie klein die Datei ist
  d.innerHTML = `<div class="lb-top"><button class="icon-btn" data-lb="close" aria-label="Schließen"><span class="ms">close</span></button><div class="lb-info"></div></div>
    <div class="lb-track">${list.map((x) => `<div class="lb-slide"><img alt="" decoding="async" ${Math.abs(list.indexOf(x) - start) < 2 ? "" : 'loading="lazy" '}src="${x.url}"></div>`).join("")}</div>
    <div class="lb-bot"><div class="vp-rx" hidden>${QUICK.map((k) => `<button data-r="${esc(k)}">${esc(k)}</button>`).join("")}</div>
    <div class="vp-acts"><button data-lb="emo" aria-label="Reagieren"><span class="ms">add_reaction</span></button><button data-lb="reply" aria-label="Antworten"><span class="ms">reply</span></button>
      <button data-lb="fwd" aria-label="Weiterleiten"><span class="ms">forward</span></button><button data-lb="stk" aria-label="Zu Sticker-Favoriten" title="Zu Sticker-Favoriten"><span class="ms">favorite</span></button><a data-lb="dl" aria-label="Herunterladen" download><span class="ms">download</span></a></div></div>`;
  const track = d.querySelector(".lb-track"), info = d.querySelector(".lb-info"), dl = d.querySelector("[data-lb=dl]"), rx = d.querySelector(".vp-rx"), stk = d.querySelector("[data-lb=stk]");
  const stkBtn = () => { const x = list[cur_] || {}, on = stkHas(x); stk.hidden = !x.src || !!x.av; stk.classList.toggle("on", on);   // Bild oder Sticker als Sticker-Favorit merken
    stk.querySelector(".ms").textContent = on ? "heart_minus" : "favorite"; stk.title = on ? "Aus Sticker-Favoriten" : "Zu Sticker-Favoriten"; stk.setAttribute("aria-label", stk.title); };
  let cur_ = start;
  const show = () => { const x = list[cur_] || {}; ovSet(x.sub || "bild"); info.innerHTML = `<b>${esc(x.who || "")}</b><small>${x.at ? `${fmtDay.format(new Date(x.at))}, ${fmtTime.format(new Date(x.at))}` : ""}${list.length > 1 ? ` · ${cur_ + 1} von ${list.length}` : ""}</small>`; dl.href = x.url; dl.download = x.name || "bild.jpg";
    for (const b of d.querySelectorAll("[data-lb=emo], [data-lb=reply], [data-lb=fwd]")) b.hidden = !x.m; rx.hidden = true; stkBtn();
    if (x.src && !x.av && !stkKnows(x)) Promise.all([stkLoad(), stkCheck(x)]).then(() => { if (d.isConnected && list[cur_] === x) stkBtn(); }); };
  track.addEventListener("scroll", () => { const i = Math.round(track.scrollLeft / track.clientWidth); if (i !== cur_) { zReset(); cur_ = i; show(); } }, { passive: true });
  const close = (fromHistory) => {
    if (d.classList.contains("out")) return;
    if (fromHistory !== true) ovClosed();
    const img = track.children[cur_]?.querySelector("img"), to = img && Z.s === 1 ? thumbShift(img, thumbRect(list[cur_]?.src)) : null;
    if (to && ani(img, [{ transform: "none", opacity: 1 }, { opacity: 1, offset: .7 }, { transform: to, opacity: 0 }], 220, { fill: "forwards" })) d.classList.add("toThumb");
    d.classList.add("out"); setTimeout(() => d.remove(), 220);
  };
  d.addEventListener("click", (e) => {
    const m = list[cur_]?.m, r = e.target.closest("[data-r]");
    if (r && m) { toggleReaction(m, r.dataset.r); rx.hidden = true; return toast(`${r.dataset.r} gesendet`); }
    const a = e.target.closest("[data-lb]")?.dataset.lb;
    if (a === "emo") { rx.hidden = !rx.hidden; return; }
    if (a === "reply" && m) { close(); return setReply(m); }
    if (a === "fwd" && m) { close(); return forwardPick(m); }
    if (a === "stk") { const x = list[cur_]; if (!x?.src || stk.disabled) return; stk.disabled = true;
      return Promise.all([stkLoad(), stkCheck(x)]).then(() => { const fid = stkFavId(x); return fid ? stkRemove(fid) : stkAdd(x); }).finally(() => { stk.disabled = false; if (d.isConnected) stkBtn(); }); }
    if (a === "close" || e.target.classList.contains("lb-slide")) close();
  });
  // Zoomen nur im Bild (nicht die ganze Seite): zwei Finger, Doppeltippen, am PC Mausrad/Doppelklick.
  // Ist das Bild vergrößert, verschiebt ein Finger das Bild und wechselt nicht zum nächsten – erst nach dem Herauszoomen wieder.
  const Z = { s: 1, x: 0, y: 0, img: null };
  const zImg = () => track.children[cur_]?.querySelector("img");
  const zBase = (img) => { const r = track.getBoundingClientRect();   // Lage ohne Zoom (offset* ignoriert transform, auch mitten in der Animation)
    return { cx: r.left + img.offsetLeft - track.scrollLeft + img.offsetWidth / 2, cy: r.top + img.offsetTop + img.offsetHeight / 2, w: img.offsetWidth, h: img.offsetHeight }; };
  const zApply = (anim) => { const img = Z.img; if (!img) return;
    img.style.transition = anim ? "transform .22s ease" : ""; img.style.transform = Z.s > 1 ? `translate(${Z.x}px, ${Z.y}px) scale(${Z.s})` : "";
    d.classList.toggle("zoomed", Z.s > 1); };
  const zClamp = (b) => { const W = d.clientWidth, H = d.clientHeight, lim = (c, size, V, t) => size * Z.s <= V ? 0 : Math.min(size * Z.s / 2 - c, Math.max(V - c - size * Z.s / 2, t));
    Z.x = lim(b.cx, b.w, W, Z.x); Z.y = lim(b.cy, b.h, H, Z.y); };
  const zTo = (s, px, py, anim) => { const img = Z.img || zImg(); if (!img) return; Z.img = img; const b = zBase(img);   // Punkt (px|py) bleibt unter dem Finger
    s = Math.min(5, Math.max(1, s)); const ux = (px - b.cx - Z.x) / Z.s, uy = (py - b.cy - Z.y) / Z.s;
    Z.s = s; Z.x = px - b.cx - ux * s; Z.y = py - b.cy - uy * s; if (s <= 1.01) { Z.s = 1; Z.x = Z.y = 0; } zClamp(b); zApply(anim); };
  const zReset = (anim) => { if (Z.img) { Z.s = 1; Z.x = Z.y = 0; zApply(anim); } Z.img = null; d.classList.remove("zoomed"); };
  const dist = (t) => Math.hypot(t[0].clientX - t[1].clientX, t[0].clientY - t[1].clientY), mid = (t) => [(t[0].clientX + t[1].clientX) / 2, (t[0].clientY + t[1].clientY) / 2];
  let pinch = null, pan = null, tap = 0, tapXY = [0, 0], y0 = null, dy = 0;   // y0: nach unten wischen schließt (nur ohne Zoom)
  d.addEventListener("touchstart", (e) => {
    if (e.target.closest(".lb-top, .lb-bot")) { y0 = null; return; }
    if (e.touches.length === 2) { e.preventDefault(); y0 = null; pan = null; track.style.transform = ""; d.style.removeProperty("--lbo");
      Z.img = Z.img || zImg(); if (!Z.img) return; const [mx, my] = mid(e.touches); pinch = { d0: dist(e.touches), s0: Z.s, mx, my, x0: Z.x, y0: Z.y }; return; }
    if (e.touches.length !== 1) return;
    const t = e.touches[0];
    if (Z.s > 1) { pan = { x: t.clientX, y: t.clientY, x0: Z.x, y0: Z.y }; y0 = null; } else { y0 = t.clientY; dy = 0; }
  }, { passive: false });
  d.addEventListener("touchmove", (e) => {
    if (pinch && e.touches.length === 2) { e.preventDefault(); const b = zBase(Z.img), [mx, my] = mid(e.touches), s = Math.min(5, Math.max(1, pinch.s0 * dist(e.touches) / pinch.d0));
      const ux = (pinch.mx - b.cx - pinch.x0) / pinch.s0, uy = (pinch.my - b.cy - pinch.y0) / pinch.s0;   // der Punkt unter den Fingern wandert mit
      Z.s = s; Z.x = mx - b.cx - ux * s; Z.y = my - b.cy - uy * s; zClamp(b); zApply(); return; }
    if (pan && e.touches.length === 1) { e.preventDefault(); const t = e.touches[0]; Z.x = pan.x0 + t.clientX - pan.x; Z.y = pan.y0 + t.clientY - pan.y; zClamp(zBase(Z.img)); zApply(); return; }
    if (y0 === null || e.touches.length !== 1) return; dy = e.touches[0].clientY - y0; if (dy > 0) { track.style.transform = `translateY(${dy}px)`; d.style.setProperty("--lbo", Math.max(.3, 1 - dy / 400)); }
  }, { passive: false });
  d.addEventListener("touchend", (e) => {
    if (pinch) { if (e.touches.length < 2) { pinch = null; if (Z.s < 1.05) zReset(true);
      else if (e.touches.length === 1) { const t = e.touches[0]; pan = { x: t.clientX, y: t.clientY, x0: Z.x, y0: Z.y }; } } tap = 0; return; }
    if (e.touches.length) return;
    const t = e.changedTouches[0], moved = pan ? Math.hypot(t.clientX - pan.x, t.clientY - pan.y) > 10 : Math.abs(dy) > 10;
    pan = null;
    if (!moved && !e.target.closest(".lb-top, .lb-bot")) {   // Doppeltippen: hinein- bzw. wieder herauszoomen
      const now = Date.now();
      if (now - tap < 300 && Math.hypot(t.clientX - tapXY[0], t.clientY - tapXY[1]) < 40) { tap = 0; e.preventDefault(); y0 = null; track.style.transform = ""; d.style.removeProperty("--lbo");
        return Z.s > 1 ? zReset(true) : zTo(2.5, t.clientX, t.clientY, true); }
      tap = now; tapXY = [t.clientX, t.clientY];
    } else tap = 0;
    if (y0 === null) return; y0 = null; if (dy > 110) return close(); track.style.transform = ""; d.style.removeProperty("--lbo");
  });
  d.addEventListener("gesturestart", (e) => e.preventDefault());   // iOS: Seite nicht mitzoomen
  d.addEventListener("wheel", (e) => { if (!e.target.closest(".lb-slide") || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return; e.preventDefault();
    zTo(Z.s * Math.exp(-e.deltaY * (e.ctrlKey ? .01 : .002)), e.clientX, e.clientY); }, { passive: false });
  d.addEventListener("dblclick", (e) => { if (!e.target.closest(".lb-slide img")) return; Z.s > 1 ? zReset(true) : zTo(2.5, e.clientX, e.clientY, true); });
  let drag = null, dragged = false;   // Maus: vergrößertes Bild ziehen
  d.addEventListener("pointerdown", (e) => { dragged = false; if (e.pointerType !== "mouse" || Z.s <= 1 || !e.target.closest(".lb-slide")) return; e.preventDefault(); drag = { x: e.clientX, y: e.clientY, x0: Z.x, y0: Z.y }; });
  addEventListener("pointermove", function pm(e) { if (!d.isConnected) return removeEventListener("pointermove", pm); if (!drag) return;
    Z.x = drag.x0 + e.clientX - drag.x; Z.y = drag.y0 + e.clientY - drag.y; if (Math.hypot(e.clientX - drag.x, e.clientY - drag.y) > 4) dragged = true; zClamp(zBase(Z.img)); zApply(); });
  addEventListener("pointerup", function pu() { if (!d.isConnected) return removeEventListener("pointerup", pu); drag = null; });
  d.addEventListener("click", (e) => { if ((dragged || Z.s > 1) && e.target.classList.contains("lb-slide")) e.stopImmediatePropagation(); }, true);   // Ziehen/Zoom schließt nicht
  addEventListener("keydown", function k(e) { if (!d.isConnected) return removeEventListener("keydown", k);
    if (e.key === "Escape") close(); if (e.key === "ArrowRight" || e.key === "ArrowLeft") { zReset(); track.scrollBy({ left: (e.key === "ArrowRight" ? 1 : -1) * track.clientWidth, behavior: "smooth" }); } });
  const r0 = thumbRect(list[start]?.src);
  document.body.append(d);
  ovOpen(list[start]?.sub || "bild", () => close(true));
  track.scrollLeft = start * track.clientWidth; show();
  const big = track.children[start]?.querySelector("img");
  if (r0 && big?.complete && big.naturalWidth) { big.style.animation = "none"; const t = thumbShift(big, r0); if (t) ani(big, [{ transform: t }, { transform: "none" }], 280); }   // noch nicht geladen: ploppt wie bisher auf
}
function gallery(src) {   // alle Bilder des geladenen Chats, beim angetippten anfangen
  const who = (m) => m.mine ? "Du" : clean(m.sender) || clean(cur()?.title || "");
  const pics = S.msgs.flatMap((m) => m.deleted ? [] : m.files.filter((f) => f.kind === "image" && !f.sticker && f.src).map((f, n) => ({ src: f.src, mime: f.mime, hash: f.hash, url: mediaUrl(f), at: m.at, sub: `foto/${encodeURIComponent(m.id)}${n ? `/${n + 1}` : ""}`, m, name: f.name, who: who(m) })));
  const i = pics.findIndex((p) => p.src === src);
  if (i < 0) {   // z. B. ein Sticker: einzeln zeigen, aber mit Absender, Reaktion und „Zu Sticker-Favoriten“
    const m = S.msgs.find((x) => !x.deleted && x.files.some((f) => f.src === src)), f = m?.files.find((y) => y.src === src);
    return lightbox(null, [{ src, mime: f?.mime, hash: f?.hash, url: mediaUrl(f || { src }), at: m?.at, m, name: f?.name, who: m ? who(m) : "" }], 0);
  }
  lightbox(null, pics, i);
}
// ---------------- Instagram-Storys: Ring ums Profilbild + Betrachter wie in der App (igstories.py) ----------------
// Bunter Ring = noch nicht angeschaut (gilt auf allen Geräten, ig_viewed), grau = alle gesehen, grün = Enge Freunde dabei.
// Die Person sieht nichts davon – Instagram erfährt nur von Antworten und Likes.
const IGS_SEEN_KEY = "chats-igs-seen";
const IGS_SEEN = (() => { try { return new Set(JSON.parse(localStorage.getItem(IGS_SEEN_KEY) || "[]")); } catch { return new Set(); } })();
function igsSeenAdd(pks) {   // true = etwas davon war hier noch nicht als angesehen gemerkt
  const neu = pks.filter((pk) => !IGS_SEEN.has(pk)); if (!neu.length) return false;
  for (const pk of neu) IGS_SEEN.add(pk);
  try { localStorage.setItem(IGS_SEEN_KEY, JSON.stringify([...IGS_SEEN].slice(-400))); } catch { /* voll */ }
  return true;
}
// Dem Server sagen, damit es auf den anderen Geräten auch grau wird. Geht das schief, holt igTrayLoad es nach.
const igsSeenSend = (pks) => api("/igstories/viewed", { method: "POST", body: JSON.stringify({ pks }) }).catch(() => {});
function igRing(c, av) {   // Ring ums Profilbild, solange die Person laut Instagram-Liste eine Story hat
  const it = c && igtFor(c.id); if (!it) return waRing(c, av);
  return `<span class="igring ${igtSeen(it) ? "seen" : ""} ${it.close ? "close" : ""}" data-a="igsview" data-igt="${esc(it.user_pk)}" role="button" aria-label="Story ansehen" title="Story ansehen">${av}</span>`;
}
// ---------------- Instagram-Liste (Filter „Instagram“) (igstories.py /igstories/tray) ----------------
// Wie der Status bei WhatsApp: alle, die gerade eine Story haben, mit Ring ums Profilbild (auch in der Chatliste und im Chat-Kopf).
// Die Storys landen dabei NICHT im Chat – nur, was du im Betrachter speicherst.
async function igTrayLoad() {
  let d; try { d = await api("/igstories/tray"); } catch { return; }
  const was = JSON.stringify(IG_TRAY.items);
  IG_TRAY = { ...d, loaded: true };
  const its = d.items || [];
  igsSeenAdd(its.flatMap((it) => it.viewed || []));   // auf einem anderen Gerät angesehen
  const open = its.flatMap((it) => it.pks.filter((pk) => IGS_SEEN.has(pk) && !it.viewed?.includes(pk)));   // nur hier gemerkt: nachreichen
  if (open.length) igsSeenSend(open);
  fbtnState();
  if (was !== JSON.stringify(d.items)) { drawList(); igHeadRing(); }
  else if (S.f === "igst" && !$("#list .igtlist")) drawList();
}
setInterval(() => { if (!document.hidden) igTrayLoad(); }, 60000);
// Eintrag der Instagram-Liste zu einem Chat (Listen-ID, bei zusammengeführten Chats die Gruppe) – nur mit laufender Story
function igtFor(id) { return (IG_TRAY.items || []).find((it) => it.list_id && it.list_id === id && igtLive(it)); }
function igHeadRing() {   // Ring im Kopf des offenen Chats nachziehen
  const c = cur(), old = $(".chead .cinfo")?.firstElementChild; if (!c || !old) return;
  const html = igRing(c, avatar(clean(c.title || "Chat"), c.av || S.id));
  if (old.outerHTML !== html) old.outerHTML = html;
}
setTimeout(igTrayLoad, 800);
// gesehen: alle gemerkten Storys hier angeschaut (und keine neuere bekannt) oder schon in der Instagram-App angesehen
function igtSeen(it) { return it.seen_ig || (it.pks.length > 0 && it.known >= it.latest && it.pks.every((pk) => IGS_SEEN.has(pk))); }
function igtLive(it) { return it.pks.length > 0 || it.latest * 1000 > Date.now() - 864e5; }
function igtAv(it) {
  if (!it.av) return it.list_id || it.chat ? avatar(clean(it.name), it.list_id || it.chat) : avatar(clean(it.name), "", it.username);
  const ok = AV_OK.has(it.av);
  return `<span class="av" style="${color(it.username)}">${esc(letter(clean(it.name)))}${AV_NO.has(it.av) ? "" : `<img class="avimg${ok ? " ok" : ""}" alt="" loading="lazy" src="${esc(it.av)}">`}</span>`;
}
const igtRing = (it) => `<span class="igring ${igtSeen(it) ? "seen" : ""} ${it.close ? "close" : ""}">${igtAv(it)}</span>`;
function drawIgList() {
  const L = $("#list");
  if (IG_TRAY.loaded && !IG_TRAY.enabled) { L.innerHTML = '<div class="empty igtlist"><span class="ms">auto_stories</span>Instagram-Storys sind nicht eingerichtet (Dienst igstories).</div>'; return; }
  const xs = (IG_TRAY.items || []).filter(igtLive).sort((a, b) => igtSeen(a) - igtSeen(b) || b.latest - a.latest);
  const row = (it, i) => `${i && igtSeen(it) && !igtSeen(xs[i - 1]) ? '<div class="qsep">Angesehen</div>' : ""}<div class="igtrow" role="button" tabindex="0" data-igt="${esc(it.user_pk)}">${igtRing(it)}<div class="rmain"><div class="rtop"><span class="rtn"><span class="rtitle">${esc(clean(it.name))}</span></span><span class="rtime">${it.latest ? igAgo(it.latest) : ""}</span></div>
    <div class="rsub"><span class="last">@${esc(it.username)}${it.close ? " · Enge Freunde" : ""}</span></div></div>${it.list_id ? `<button type="button" class="icon-btn igtchat" data-igchat="${esc(it.list_id)}" aria-label="Chat öffnen" title="Chat öffnen"><span class="ms">chat</span></button>` : ""}</div>`;
  L.innerHTML = `<div class="igtlist">${xs.length ? xs.map(row).join("") : `<div class="empty"><span class="ms">auto_stories</span>${IG_TRAY.loaded ? !IG_TRAY.at ? "Die Liste füllt sich beim nächsten Abruf (ein paar Minuten)." : "Gerade hat niemand eine Story." : "Lädt …"}</div>`}</div>`;
  pvReapply();
}
let svTap = 0;   // zuletzt angetippte Story (Instagram und WhatsApp): nur die öffnet sich, auch wenn mehrere gleichzeitig laden
async function igtView(upk, el) {
  const it = (IG_TRAY.items || []).find((x) => x.user_pk === upk); if (!it || el?.classList.contains("load")) return;
  const tap = ++svTap;
  for (const x of document.querySelectorAll("[data-igt].load")) x.classList.remove("load");
  el?.classList.add("load");
  let d;
  try { d = await api(`/igstories/user/${encodeURIComponent(upk)}?username=${encodeURIComponent(it.username)}&latest=${it.latest || 0}`); }
  catch (e) { if (tap === svTap) toast(`Storys: ${e.message}`); return; }
  finally { if (tap === svTap) el?.classList.remove("load"); }
  if (tap !== svTap) return;
  const items = (d.items || []).map((m) => ({ ...m, chat: d.chat || "", story: { ...m.story, tray: true } }));
  igTrayLoad();
  if (!items.length) return toast("Gerade keine Story online");
  storyView(`igt:${upk}`, items);
}
// ---------------- WhatsApp: Status als Ring ums Profilbild, „online“ neben dem Namen (whatsapp.py, Dienst whatsapp) ----------------
// Ring: durchgehender Kreis in WhatsApp-Grün, solange die Person einen Status hat; grau, wenn du alle gesehen hast. Antippen zeigt ihn
// (gleicher Betrachter wie Instagram). „Gesehen“ merkt sich nur IDA Chats – WhatsApp und die Person erfahren davon nichts.
const WA_INFO = new Map();   // Chat → { items, presence } (frisch beim Öffnen des Chats)
// Frisch geladene Status (WA_INFO, beim Öffnen von Chat/Kontaktinfo) gehen vor den Angaben aus der Chatliste (c.wa) – die kennt
// ältere Chats außerhalb der neuesten 200 nicht und ist bis zu 10 Minuten alt.
function waSt(c) {
  const items = c && WA_INFO.get(c.id)?.items;
  if (items) return { n: items.length, seen: items.every((x) => x.seen) };
  return c?.wa;
}
function waRing(c, av, attr = 'data-a="wasview"') {
  const w = waSt(c); if (!w?.n) return av;
  return `<span class="igring waring ${w.seen ? "seen" : ""}" ${attr} role="button" aria-label="Status ansehen" title="Status ansehen">${av}</span>`;
}
// Liste „Status“ (Filter): alle Chats mit aktuellem WhatsApp-Status, auch ältere, die nicht geladen sind. Kommt von /whatsapp/chats;
// ist der Status abgelaufen (24 Std.), fehlt der Chat dort und fällt aus der Liste. Neue (ungesehene) oben, dann der neueste Status.
async function waChats() {
  let d; try { d = await api("/whatsapp/chats"); } catch { return; }
  WA_CHATS.clear(); for (const x of d.items || []) WA_CHATS.set(x.id, x);
  fbtnState();
  if (S.f === "wast") drawList();
}
setInterval(() => { if (!document.hidden) waChats(); }, 60000);   // auch außerhalb von „Status“: für den Punkt am Filter-Knopf
setTimeout(waChats, S.f === "wast" ? 0 : 800);
document.addEventListener("visibilitychange", () => { if (!document.hidden) { waChats(); igTrayLoad(); } });   // App wieder offen: Punkt sofort aktuell
function waOrd(c) {   // kleiner = weiter oben
  const xs = [c, ...(c.merged || [])].map((m) => WA_CHATS.get(m.id) || (waSt(m)?.n ? { seen: waSt(m).seen, at: 0 } : null)).filter(Boolean);
  if (!xs.length) return 9e12;
  return (xs.every((x) => x.seen) ? 4e12 : 0) - Math.max(...xs.map((x) => x.at || 0));
}
// Ring im Kopf des offenen Chats nachziehen, wenn neue Status-Daten da sind
function waHeadRing() {
  const c = cur(), box = $(".chead .cinfo"), old = box?.firstElementChild; if (!c || !old || igtFor(c.id)) return;
  const html = waRing(c, avatar(clean(c.title || "Chat"), c.av || S.id));
  if (old.outerHTML !== html) old.outerHTML = html;
}
function waWhen(ts, kurz) {
  const d = new Date(ts * 1000), days = Math.round((new Date(new Date().toDateString()) - new Date(d.toDateString())) / 864e5), t = fmtTime.format(d);
  if (kurz) return days === 0 ? `heute ${t}` : days === 1 ? `gestern ${t}` : `${d.toLocaleDateString("de-DE", { day: "2-digit", month: "2-digit" })}. ${t}`;
  return days === 0 ? `heute um ${t}` : days === 1 ? `gestern um ${t}` : `am ${d.toLocaleDateString("de-DE", { day: "2-digit", month: "2-digit" })} um ${t}`;
}
// In der Liste nur „online“ neben dem Namen
function waTag(p) {
  return p?.online ? '<span class="waon">online</span>' : "";
}
// Live-Online-Status: nur im Speicher (WA_PRES, nie aus localStorage), gespeist aus Chatliste, waLoad und dem Live-Kanal („presence“).
// Bei Zusammenführungen tragen Gruppen-ID und Teil-Chats denselben Stand, damit sie nie auseinanderlaufen.
function waPresSet(id, p) {
  if (!id || !p || !("online" in p)) return;
  const val = { online: !!p.online, last_seen: p.last_seen ?? null };
  WA_PRES.set(id, val);
  if (WA_INFO.has(id)) WA_INFO.get(id).presence = val;
  const g = grpOf(id) || MERGES.find((x) => x.id === id);
  if (g) {
    WA_PRES.set(g.id, val);
    if (WA_INFO.has(g.id)) WA_INFO.get(g.id).presence = val;
    for (const m of g.chats) {
      if (WA_PRES.has(m.id)) WA_PRES.set(m.id, val);
      if (WA_INFO.has(m.id)) WA_INFO.get(m.id).presence = val;
    }
  }
}
function waSyncList(items) {
  const dl = {}, ty = {};
  for (const c of items || []) {
    if (c?.id && (c.wa_dlv || WA_DLV.has(c.id))) dl[c.id] = c.wa_dlv || null;
    if (c?.id && c.wa_typed) ty[c.id] = c.wa_typed;
  }
  waDlvSet(dl);
  if (Object.keys(ty).length) waTypedSet(ty);
  for (const c of items || []) {
    if (c?.wa && "online" in c.wa) waPresSet(c.id, c.wa);
    else if (c?.id && WA_PRES.has(c.id)) WA_PRES.delete(c.id);
  }
}
// Im Chat: ein Punkt am Profilbild – grün = online, grau = offline – und nur offline klein unter dem Namen
// „zuletzt heute 13:50“ (früher stand das neben dem Namen und hat ihn abgeschnitten).
// Nur, wenn der WhatsApp-Dienst die Person verfolgt („online“ ist dann immer mitgeliefert).
// Online-Status für einzelne Kontakte ausblenden (Online-Zeiten → Schalter): nirgends Punkt, „online“ oder „zuletzt …“ – mitgeschrieben wird weiter
const presHidden = (c) => !!c && [c.id, waOnlId(c), ...(c.merged || []).map((m) => m.id)].some((id) => id && PV.nopres?.[id]);
function presHide(c, on) {
  const id = waOnlId(c) || c.id, nopres = { ...(PV.nopres || {}) };
  if (on) nopres[id] = 1; else for (const k of [id, c.id, ...(c.merged || []).map((m) => m.id)]) delete nopres[k];
  pvSet({ nopres }); waPresDraw(); drawList(); redrawInfo();
}
function waPres(c) {
  if (!c || presHidden(c)) return null;
  for (const id of [c.id, ...(c.merged || []).map((m) => m.id)]) {
    const p = WA_PRES.get(id);
    if (p) return p;
  }
  const wi = WA_INFO.get(c.id)?.presence;
  return wi && "online" in wi ? wi : null;
}
// Online-Status in den Zeilen der Startseite und im offenen Chat-Kopf direkt nachziehen, ohne die Liste neu zu zeichnen
function waApplyPres(items) {
  if (!items) return;
  for (const [id, p] of Object.entries(items)) {
    waPresSet(id, p);
    const val = { online: !!p.online, last_seen: p.last_seen ?? null };
    for (const x of [...S.chats, ...PINS]) if (x.id === id) x.wa = { ...(x.wa || { n: 0, seen: true }), ...val };
  }
  for (const el of document.querySelectorAll("#list .row[data-id]")) {
    const c = rowChat(el.dataset.id);
    const on = !!waPres(c)?.online;
    const rtn = el.querySelector(".rtn"), tag = rtn?.querySelector(".waon");
    if (on && rtn && !tag) rtn.insertAdjacentHTML("beforeend", '<span class="waon">online</span>');
    else if (!on && tag) tag.remove();
  }
  if (S.id && (S.id in items || (cur()?.merged || []).some((m) => m.id in items))) waPresDraw();
}
function waDot(p) {
  if (!p) return "";
  const t = p.online ? "online" : p.last_seen ? `zuletzt online ${waWhen(p.last_seen)}` : "offline";
  return `<i class="wadot${p.online ? " on" : ""}" title="${esc(t)}" aria-label="${esc(t)}"></i>`;
}
function waSub(c) {
  const ty = waTyping(c);
  if (ty) return `<small class="wasub watype" id="wasub">${ty.state === "audio" ? "nimmt Audio auf …" : "schreibt …"}</small>`;
  const p = waPres(c); if (!p || p.online || !p.last_seen) return "";   // online: nur der Name, der grüne Punkt sagt es schon
  // kurz, damit es in die Pille passt: „zuletzt heute 13:50“; der lange Text steht im Tooltip
  return `<small class="wasub" id="wasub" title="${esc(`zuletzt online ${waWhen(p.last_seen)}`)}">zuletzt ${esc(waWhen(p.last_seen, true))}</small>`;
}
// Punkt und Zeile unter dem Namen nachziehen, ohne den Kopf neu zu zeichnen
function waPresDraw() {
  const c = cur(); if (!c) return;
  const box = $(".chead .cinfo"); if (!box) return;
  const dot = waDot(waPres(c)), od = box.querySelector(":scope > .wadot");
  if (od) { if (dot) { if (od.outerHTML !== dot) od.outerHTML = dot; } else od.remove(); } else if (dot) box.firstElementChild?.insertAdjacentHTML("afterend", dot);
  const sub = waSub(c), os = box.querySelector("#wasub");
  if (os) { if (sub) { if (os.outerHTML !== sub) os.outerHTML = sub; } else os.remove(); } else if (sub) box.querySelector(".t .tn")?.insertAdjacentHTML("afterend", sub);
}
// „schreibt …“ / „nimmt Audio auf …“ (live vom WhatsApp-Dienst, nur Einzelchats). Verfällt von selbst nach ttl Sekunden,
// falls WhatsApp das „aufgehört“ verschluckt. Zusammengeführte Chats tragen es unter Gruppen-ID und Teil-Chat.
function waTyping(c) {
  if (!c) return null;
  const now = Date.now();
  for (const id of [c.id, ...(c.merged || []).map((m) => m.id)]) { const t = WA_TYPE.get(id); if (t && t.until > now) return t; }
  return null;
}
const waTypeLine = (t) => t.state === "audio" ? '<span class="ms">mic</span>nimmt Audio auf …' : "schreibt …";
let waTypeT = 0;
function waTypeSet(id, t, ttl = 25) {
  const g = grpOf(id) || MERGES.find((x) => x.id === id);
  const ids = [id, ...(g ? [g.id] : [])];
  // Zeitpunkt vom Dienst (Unix-Sekunden); eine falsch gehende Uhr am Handy darf es nicht sofort verfallen lassen → höchstens ttl ab jetzt
  const val = t?.state ? { state: t.state, until: Date.now() + Math.max(3, Math.min(ttl, ttl - (Date.now() / 1000 - (t.at || 0)))) * 1000 } : null;
  for (const x of ids) { if (val) WA_TYPE.set(x, val); else WA_TYPE.delete(x); }
}
function waApplyTyping(items, ttl) {
  if (!items) return;
  const typed = {};
  for (const [id, t] of Object.entries(items)) {
    waTypeSet(id, t, ttl || 25);
    if (t?.state) typed[id] = Number(t.at) || Math.floor(Date.now() / 1000);
  }
  if (Object.keys(typed).length) waTypedSet(typed);
  waTypeDraw();
}
// Liste, Kopf und Tipp-Blase nachziehen, ohne neu zu zeichnen; plant das Ausblenden beim Verfallen
function waTypeDraw() {
  const now = Date.now();
  for (const [k, t] of WA_TYPE) if (t.until <= now) WA_TYPE.delete(k);
  for (const el of document.querySelectorAll("#list .row[data-id]")) {
    const c = rowChat(el.dataset.id), last = el.querySelector(".rsub .last"); if (!c || !last) continue;
    const ty = waTyping(c), html = ty ? waTypeLine(ty) : null;
    if (html) { if (!last.classList.contains("watype") || last.innerHTML !== html) { last.classList.add("watype"); last.innerHTML = html; } }
    else if (last.classList.contains("watype")) { last.classList.remove("watype"); last.innerHTML = lastLine(c); }
  }
  if (S.id && $(".chead")) waPresDraw();
  waTypeBubble();
  clearTimeout(waTypeT);
  const next = Math.min(...[...WA_TYPE.values()].map((t) => t.until));
  if (Number.isFinite(next)) waTypeT = setTimeout(waTypeDraw, Math.max(250, next - Date.now() + 50));
}
// Unten im offenen Chat: Blase mit springenden Punkten (schreibt) bzw. Mikrofon (nimmt Audio auf), wie in WhatsApp
let waTypeShown = "";   // Chat, in dem die Blase schon steht: nach dem Neuzeichnen nicht noch mal reinspringen lassen
function waTypeBubble() {
  const box = $("#msgs"); if (!box) return;
  const ty = S.id ? waTyping(cur()) : null, old = box.querySelector("#m-watyping");
  const want = ty ? (ty.state === "audio" ? "audio" : "typing") : "";
  if (old && old.dataset.state === want) { if (old !== box.lastElementChild) box.append(old); return; }
  const stick = atBottom;
  if (!want) { old?.remove(); waTypeShown = ""; return; }
  const again = waTypeShown === S.id; waTypeShown = S.id;
  const inner = want === "audio" ? '<span class="ms wamic">mic</span><span class="dots"><i></i><i></i><i></i></span>' : '<span class="dots"><i></i><i></i><i></i></span>';
  const html = `<div class="bw watyping${old || again ? "" : " in"}" id="m-watyping" data-id="watyping" data-state="${want}"><div class="bcol"><div class="b typing" role="status" aria-label="${want === "audio" ? "nimmt Audio auf" : "schreibt"}">${inner}</div></div></div>`;
  if (old) old.outerHTML = html; else box.insertAdjacentHTML("beforeend", html);
  if (stick) { box.scrollTop = box.scrollHeight; requestAnimationFrame(pinEnd); }
}
async function waLoad(id) {
  const d = await api(`/chats/${encodeURIComponent(id)}/whatsapp`);
  WA_INFO.set(id, d);
  if (d.presence) waApplyPres({ [id]: d.presence });
  if ("typing" in d) waApplyTyping({ [id]: d.typing });
  if ("delivered" in d) waDlvSet({ [id]: d.delivered });
  if (d.typed) waTypedSet({ [id]: d.typed });
  if (id === S.id) { waPresDraw(); waHeadRing(); }
  return d;
}
const waChat = (c) => !!c && (c.wa || /whatsapp/i.test(String(c.network || "")));
setInterval(() => { if (S.id && WA_INFO.has(S.id) && !document.hidden) waLoad(S.id).catch(() => {}); }, 30000);   // „online“ im offenen Chat aktuell halten
// Kontaktinfo: Bereich „Status“ mit den aktuellen Status als Vorschau – nur, wenn die Person gerade einen hat
function waStCard(c) {
  const items = WA_INFO.get(c.id)?.items || [];
  if (!items.length) return "";
  const n = items.filter((x) => !x.seen).length;
  const ago = (ts) => { const m = Math.max(0, Math.round((Date.now() / 1000 - ts) / 60)); return m < 60 ? `vor ${m} Min.` : `vor ${Math.round(m / 60)} Std.`; };
  const thumb = (x, k) => `<button class="ithumb wast${x.seen ? " seen" : ""}" data-i="wast" data-k="${k}" title="Status ansehen">${
    x.kind === "image" && x.url ? `<img loading="lazy" alt="" src="${esc(x.url)}">`
    : x.kind === "video" && x.url ? `<video muted playsinline preload="metadata" tabindex="-1" aria-hidden="true" src="${esc(x.url)}#t=0.1"></video><span class="ms">play_circle</span>`
    : `<span class="wast-t">${esc(x.text || "Status")}</span>`}<small class="wast-ago">${ago(x.at)}</small></button>`;
  return `<div class="iitem" style="--o:2"><div class="icard"><div class="ich"><small>Status</small><small>${items.length} aktuell${n ? ` · ${n} neu` : ""}</small></div>
    <div class="igrid">${items.map(thumb).join("")}</div>
    <p class="ihint">Aus WhatsApp · nur IDA Chats merkt sich, was du gesehen hast</p></div></div>`;
}
// ---------------- Kontaktinfo: Online-Zeiten (whatsapp.py /chats/{id}/whatsapp/online) ----------------
// Der WhatsApp-Dienst schreibt jeden Wechsel online/offline mit; hier als Balken über 24 Stunden (ein Tag) bzw. eine Zeile pro Tag.
// Grau schraffiert = nicht mitverfolgt (Dienst neu gestartet oder getrennt, vor Beginn der Aufzeichnung).
const WA_ONL = new Map();   // Chat → { r: today|yesterday|7|30|custom, a, b: "JJJJ-MM-TT", d, err, busy }
const WA_ONL_R = [["today", "Heute"], ["yesterday", "Gestern"], ["7", "7 Tage"], ["30", "30 Tage"], ["custom", "Zeitraum"]];
function waOnlId(c) {   // Chat-ID für den Dienst: bei zusammengeführten Chats der WhatsApp-Teil
  if (!c || c.type === "group") return "";
  const m = (c.merged || []).find((x) => /whatsapp/i.test(String(x.network || "")));
  return m ? m.id : waChat(c) ? c.id : "";
}
function waOnlSt(c) { const id = c.id; if (!WA_ONL.has(id)) WA_ONL.set(id, { r: "today" }); return WA_ONL.get(id); }
function waOnlDay(off) { const d = new Date(); d.setHours(12, 0, 0, 0); d.setDate(d.getDate() + off); return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`; }
function waOnlRange(st) {   // [Beginn, Ende] in ms, ganze Tage in Ortszeit
  const day = (s) => { const [y, m, d] = s.split("-").map(Number); return new Date(y, m - 1, d).getTime(); };
  const t0 = day(waOnlDay(0));
  if (st.r === "today") return [t0, day(waOnlDay(1))];
  if (st.r === "yesterday") return [day(waOnlDay(-1)), t0];
  if (st.r === "7" || st.r === "30") return [day(waOnlDay(1 - Number(st.r))), day(waOnlDay(1))];
  let a = day(st.a || waOnlDay(-6)), b = day(st.b || waOnlDay(0));
  if (b < a) [a, b] = [b, a];
  const end = new Date(b); end.setDate(end.getDate() + 1);
  return [Math.max(a, end.getTime() - 92 * 864e5), end.getTime()];
}
async function waOnlLoad(c) {
  const id = waOnlId(c); if (!id) return;
  const st = waOnlSt(c), [a, b] = waOnlRange(st), key = `${a}-${b}`;
  st.busy = key; st.err = ""; redrawInfo();
  try {
    const d = await api(`/chats/${encodeURIComponent(id)}/whatsapp/online?from=${a / 1000}&to=${b / 1000}`);
    if (st.busy !== key) return;
    st.d = { ...d, a, b }; st.busy = "";
  } catch (e) { if (st.busy !== key) return; st.err = e.message; st.busy = ""; }
  redrawInfo();
}
function waOnlDur(sec) {
  const m = Math.round(sec / 60);
  if (m < 1) return sec > 0 ? "< 1 Min." : "0 Min.";
  return m < 60 ? `${m} Min.` : `${Math.floor(m / 60)} Std.${m % 60 ? ` ${m % 60} Min.` : ""}`;
}
// Ein Balken für den Tag [t0, t1) (ms): grüne Abschnitte = online, schraffiert = nicht mitverfolgt, Zukunft leer
function waOnlBar(d, t0, t1) {
  const span = t1 - t0, now = Date.now();
  const seg = (xs, cls) => xs.map(([a, b]) => [Math.max(a * 1000, t0), Math.min(b * 1000, t1)]).filter(([a, b]) => b > a)
    .map(([a, b]) => `<i class="${cls}" style="left:${((a - t0) / span * 100).toFixed(3)}%;width:${Math.max(.35, (b - a) / span * 100).toFixed(3)}%"></i>`).join("");
  const fut = now < t1 ? `<i class="onl-fut" style="left:${(Math.max(0, now - t0) / span * 100).toFixed(3)}%;right:0"></i>` : "";
  return `<div class="onl-bar">${seg(d.untracked || [], "onl-gap")}${seg(d.online || [], "onl-on")}${fut}</div>`;
}
function waOnlCard(c) {
  if (!waOnlId(c)) return "";
  const st = waOnlSt(c), d = st.d;
  const chips = WA_ONL_R.map(([k, t]) => `<button type="button" class="onl-chip${st.r === k ? " on" : ""}" data-i="onl" data-r="${k}">${t}</button>`).join("");
  const custom = st.r === "custom" ? `<div class="onl-dates"><input type="date" class="onl-date" data-k="a" value="${esc(st.a || "")}" max="${waOnlDay(0)}" aria-label="Von"><span>bis</span><input type="date" class="onl-date" data-k="b" value="${esc(st.b || "")}" max="${waOnlDay(0)}" aria-label="Bis"></div>` : "";
  let body;
  if (st.err) body = `<p class="ihint">${esc(st.err)}</p>`;
  else if (!d) body = '<p class="ihint"><span class="ms spin">progress_activity</span> Lädt …</p>';
  else {
    const days = [];
    for (let t = d.a; t < d.b;) { const n = new Date(t); n.setDate(n.getDate() + 1); days.push([t, n.getTime()]); t = n.getTime(); }
    const inDay = (t0, t1) => (d.online || []).reduce((s, [a, b]) => s + Math.max(0, Math.min(b * 1000, t1) - Math.max(a * 1000, t0)), 0) / 1000;
    const ticks = '<div class="onl-ticks"><span>0</span><span>6</span><span>12</span><span>18</span><span>24</span></div>';
    if (days.length === 1) {
      const [t0, t1] = days[0];
      const ses = (d.online || []).slice().reverse();
      const hm = (x) => fmtTime.format(new Date(x * 1000));
      body = `${waOnlBar(d, t0, t1)}${ticks}
        ${ses.length ? `<div class="onl-list">${ses.slice(0, 40).map(([a, b]) => `<div><span>${hm(a)}–${b * 1000 >= Date.now() - 5000 ? "jetzt" : hm(b)}</span><small>${waOnlDur(b - a)}</small></div>`).join("")}${ses.length > 40 ? `<div><small>… und ${ses.length - 40} weitere</small></div>` : ""}</div>` : '<p class="ihint">An diesem Tag nicht online gesehen.</p>'}`;
    } else {
      const wd = new Intl.DateTimeFormat("de-DE", { weekday: "short", day: "2-digit", month: "2-digit" });
      body = `<div class="onl-days">${days.slice().reverse().map(([t0, t1]) => `<div class="onl-day"><small class="onl-dl">${esc(wd.format(new Date(t0)))}</small>${waOnlBar(d, t0, t1)}<small class="onl-dt">${waOnlDur(inDay(t0, t1))}</small></div>`).join("")}
        <div class="onl-day"><small class="onl-dl"></small>${ticks}<small class="onl-dt"></small></div></div>`;
    }
  }
  const since = d?.first ? `Mitgeschrieben seit ${new Intl.DateTimeFormat("de-DE", { day: "2-digit", month: "2-digit", year: "numeric" }).format(new Date(d.first * 1000))}` : "Wird ab jetzt mitgeschrieben";
  return `<div class="iitem" style="--o:2"><div class="icard onl"><div class="ich"><small>Online-Zeiten</small><small>${d && !st.err ? `${waOnlDur(d.total || 0)} online${st.busy ? " · lädt …" : ""}` : ""}</small></div>
    <div class="onl-chips">${chips}</div>${custom}${body}
    <p class="ihint">${since} · Schraffiert = nicht mitverfolgt · Wer „online“ in WhatsApp verbirgt, taucht hier nie auf</p></div></div>`;
}
document.addEventListener("change", (e) => {
  const inp = e.target.closest?.("#info .onl-date"); if (!inp) return;
  const c = cur(); if (!c) return;
  const st = waOnlSt(c); st[inp.dataset.k] = inp.value; st.r = "custom";
  if (st.a && st.b) waOnlLoad(c);
});
async function waView(id, start = null) {
  const tap = ++svTap;
  let d; try { d = await waLoad(id); } catch (e) { if (tap === svTap) toast(`Status: ${e.message}`); return; }
  if (tap !== svTap) return;
  if (!d.items?.length) { toast("Gerade kein Status"); loadChats({ quiet: true }); return; }
  const c = chatOf(id);
  storyView(id, d.items.map((x) => ({ at: new Date(x.at * 1000).toISOString(), chat: id,
    files: [{ kind: x.kind, local: x.url, mime: x.kind === "video" ? "video/mp4" : "image/jpeg", text: x.text }],
    story: { pk: `wa:${x.id}`, wa: x.id, seen: x.seen, name: clean(c.title !== "Chat" ? c.title : x.name), user: "", caption: x.kind === "text" ? "" : x.text, state: "wa" } })), start);
}
// Anmeldung (Einstellungen → Konten & Dienste → WhatsApp): QR-Code mit dem Handy scannen. Die Sitzung bleibt auf dem Server, auch bei Updates.
let WA = { state: "", configured: true };
const WA_TEXT = { start: "Startet …", verbinde: "Verbinde …", verbunden: "Verbunden", getrennt: "Verbindung kurz weg – verbindet sich neu",
  abgemeldet: "Abgemeldet", qr_abgelaufen: "QR-Code abgelaufen", qr: "Warte auf den QR-Scan", fehler: "Fehler", aus: "Nicht eingerichtet" };
async function loadWa() {
  if (!$("#sett")) return;
  let d; try { d = await api("/whatsapp/status"); } catch { return; }
  const changed = JSON.stringify(d) !== JSON.stringify(WA);
  WA = d;
  if (changed) redrawSett();
  if (["start", "verbinde", "qr", "getrennt"].includes(d.state)) setTimeout(loadWa, 3000);   // bis verbunden: neuen QR-Code bzw. Erfolg zeigen
}
function waCard(row) {
  const st = WA.state;
  let body;
  if (WA.configured === false || st === "aus") body = '<p class="ihint">Nicht eingerichtet – der Dienst whatsapp fehlt (WHATSAPP_URL).</p>';
  else if (st === "verbunden") body = row("check_circle", WA.me ? `Verbunden als +${esc(WA.me)}` : "Verbunden", `${WA.statuses || 0} Status gerade · ${WA.watching || 0} Kontakte im Blick`, 'data-s="none"')
    + row("logout", "Abmelden", "Entfernt IDA auch am Handy aus „Verknüpfte Geräte“", 'data-s="waoff"');
  else if (st === "qr" && WA.qr) body = `<div class="waqr"><img alt="QR-Code für WhatsApp" src="${API}/whatsapp/qr.svg?e=${WA.qr_expires || 0}"></div>
      <p class="ihint">Am Handy: WhatsApp → Einstellungen → Verknüpfte Geräte → Gerät hinzufügen, dann diesen Code scannen. Er erneuert sich von selbst.</p>`;
  else if (["start", "verbinde"].includes(st)) body = row("hourglass_top", WA_TEXT[st], "", 'data-s="none"');
  else body = row("qr_code_2", "Mit WhatsApp verbinden", esc([WA_TEXT[st] || "", WA.error || ""].filter(Boolean).join(" · ")) || "QR-Code anzeigen und mit dem Handy scannen", 'data-s="walogin"');
  return `<div class="icard"><small>WhatsApp</small>${body}
      <p class="ihint">Für den Ring ums Profilbild, wenn jemand einen Status hat, und „online“ neben dem Namen. IDA hängt sich dafür wie WhatsApp Web als verknüpftes Gerät an, liest nur mit und schickt kein „Gesehen“. Du giltst dabei dauerhaft als online. Die Anmeldung bleibt auf dem Server, auch bei Updates und Neustarts.</p></div>`;
}
// ---------------- Instagram (Dienst igstories): Anmelden nur von Hand, VPN-Profil nach Hause ----------------
// Der Dienst meldet sich nie von selbst neu an (auch nicht nach Update/Neustart) – nur über „Anmelden“ hier. Mit WireGuard-Profil
// (z. B. aus der FRITZ!Box) laufen alle Anfragen an Instagram über dein Zuhause; steht der Tunnel nicht, geht nichts raus.
let IGST = null, IG_VPN_BUSY = false, IG_VPN_ERR = "";
const IG_ST_TEXT = { ok: "Angemeldet", anmelden: "Meldet sich an …", abgemeldet: "Abgemeldet", "bestätigung nötig": "Code nötig", pause: "Pause (Instagram bremst)", "vpn getrennt": "VPN getrennt", fehler: "Fehler", aus: "Nicht eingerichtet", "nicht erreichbar": "Dienst nicht erreichbar" };
const igAgo = (ts) => {
  if (!ts) return "";
  const m = Math.max(0, Math.round((Date.now() / 1000 - ts) / 60));
  if (m < 1) return "gerade eben";
  return m < 60 ? `vor ${m} Min.` : `vor ${Math.round(m / 60)} Std.`;
};
async function loadIgSt() {
  if (!$("#sett")) return;
  let d; try { d = await api("/igstories/status"); } catch { return; }
  const changed = JSON.stringify(d) !== JSON.stringify(IGST);
  IGST = d;
  if (d?.vpn?.configured && d.vpn.ok) IG_VPN_ERR = "";
  if (changed) redrawSett();
  if (["anmelden", "bestätigung nötig"].includes(d.status)) setTimeout(loadIgSt, 3000);
}
function igCard(row) {
  const d = IGST;
  if (!d) return `<div class="icard"><small>Instagram</small>${row("hourglass_top", "Lädt …", "", 'data-s="none"')}</div>`;
  if (d.status === "nicht erreichbar" || (d.status === "aus" && /IGSTORIES_URL/.test(d.error || ""))) return `<div class="icard"><small>Instagram</small><p class="ihint">Der Dienst igstories ist nicht erreichbar (IGSTORIES_URL im Stack).</p></div>`;
  const v = d.vpn || {}, st = d.status, busy = st === "anmelden" || st === "bestätigung nötig";
  const stTone = st === "ok" ? "ok" : busy || st === "pause" ? "warn" : st === "aus" ? "off" : "err";
  const stIcon = st === "ok" ? "check_circle" : st === "anmelden" ? "sync" : st === "bestätigung nötig" ? "pin" : st === "abgemeldet" ? "logout" : "error";
  const vpnTone = IG_VPN_BUSY ? "warn" : v.configured ? (v.ok ? "ok" : "err") : "off";
  const vpnLabel = IG_VPN_BUSY ? "Wird getestet …" : v.configured ? (v.ok ? "Aktiv" : "Getrennt") : "Aus";
  const vpnIcon = IG_VPN_BUSY ? "sync" : v.configured ? (v.ok ? "vpn_lock" : "vpn_key_off") : "vpn_key";
  const vpnErr = !IG_VPN_BUSY ? (IG_VPN_ERR || v.last_error || "") : "";
  const cookieTip = st === "abgemeldet" && /App veraltet|Passwort-Login|sessionid/i.test(d.error || "");
  return `<div class="icard ig-card">
    <small>Instagram</small>
    <div class="ig-box">
      <div class="ig-box-h">
        <span class="ms${st === "anmelden" ? " spin" : ""}">${stIcon}</span>
        <b>Konto &amp; Anmeldung</b>
        <span class="ig-pill ${stTone}">${esc(IG_ST_TEXT[st] || st)}</span>
      </div>
      <div class="ig-kv">
        <div><span>Konto</span><b>${d.username ? esc(d.username) : "Noch keins hinterlegt"}</b></div>
        ${st === "ok" ? `<div><span>Story-Leiste</span><b>${d.last_poll ? `Abruf ${igAgo(d.last_poll)}` : "noch kein Abruf"}</b></div>` : ""}
      </div>
      ${st === "anmelden" ? `<div class="ig-alert warn"><span class="ms spin">sync</span><div><b>Anmeldung läuft …</b><p>Das dauert meist 10–30 Sekunden.</p></div></div>` : ""}
      ${st === "bestätigung nötig" ? `<div class="ig-alert warn"><span class="ms">pin</span><div><b>Bestätigungscode nötig</b><p>Instagram hat dir einen Code per Mail oder SMS geschickt.</p></div></div>` : ""}
      ${d.error && st !== "anmelden" ? `<div class="ig-alert ${st === "pause" ? "warn" : "err"}"><span class="ms">${st === "pause" ? "schedule" : "error"}</span><div><b>${st === "abgemeldet" ? "Nicht eingeloggt" : "Hinweis"}</b><p>${esc(d.error)}</p></div></div>` : ""}
      <div class="ig-acts">
        ${st === "bestätigung nötig" ? `<button type="button" class="ig-btn prim" data-s="igcode"><span class="ms">pin</span>Code eingeben</button>` : ""}
        ${!busy ? `<button type="button" class="ig-btn ${cookieTip ? "" : "prim"}" data-s="iglogin"><span class="ms">login</span>${st === "ok" ? "Konto / Neu anmelden" : "Anmelden"}</button>` : ""}
        ${!busy && cookieTip ? `<button type="button" class="ig-btn prim" data-s="igcookie"><span class="ms">cookie</span>Mit Browser-Cookie</button>` : ""}
      </div>
    </div>
    <div class="ig-box">
      <div class="ig-box-h">
        <span class="ms${IG_VPN_BUSY ? " spin" : ""}">${vpnIcon}</span>
        <b>VPN nach Hause (WireGuard)</b>
        <span class="ig-pill ${vpnTone}">${esc(vpnLabel)}</span>
      </div>
      <div class="ig-kv">
        ${v.configured && v.ok
          ? `<div><span>Instagram sieht</span><b>${esc(v.exit_ip || "deine Heim-IP")} (Heimnetz)</b></div>
             <div><span>Endpunkt</span><b>${esc(v.endpoint || "–")}</b></div>`
          : v.configured
          ? `<div><span>Instagram sieht</span><b>Nichts – Kill-Switch aktiv</b></div>
             <div><span>Endpunkt</span><b>${esc(v.endpoint || "–")}</b></div>`
          : `<div><span>Instagram sieht</span><b>Server-IP (Rechenzentrum – kein VPN)</b></div>`}
      </div>
      ${IG_VPN_BUSY ? `<div class="ig-alert warn"><span class="ms spin">sync</span><div><b>Teste VPN-Verbindung …</b><p>Prüft Tunnel und Heim-IP. Das kann bis zu 20 Sekunden dauern.</p></div></div>` : ""}
      ${v.configured && !v.ok && !IG_VPN_BUSY ? `<div class="ig-alert err"><span class="ms">vpn_key_off</span><div><b>Tunnel getrennt</b><p>${esc(v.error || "Tunnel steht nicht – es geht nichts an Instagram raus.")}</p></div></div>` : ""}
      ${vpnErr ? `<div class="ig-alert err"><span class="ms">error</span><div><b>Profil nicht übernommen${v.last_endpoint ? ` (${esc(v.last_endpoint)})` : ""}</b><p>${esc(vpnErr)}</p></div></div>` : ""}
      ${v.configured && v.warn ? `<div class="ig-alert warn"><span class="ms">warning</span><div><b>Hinweis zum Profil</b><p>${esc(v.warn)}</p></div></div>` : ""}
      <div class="ig-acts">
        <button type="button" class="ig-btn prim" data-s="igvpn"${IG_VPN_BUSY ? " disabled" : ""}><span class="ms">upload_file</span>${v.configured ? "Anderes Profil (.conf)" : ".conf-Datei laden"}</button>
        <button type="button" class="ig-btn" data-s="igvpnpaste"${IG_VPN_BUSY ? " disabled" : ""}><span class="ms">content_paste</span>Text einfügen</button>
        ${v.configured ? `<button type="button" class="ig-btn danger" data-s="igvpnoff"${IG_VPN_BUSY ? " disabled" : ""}><span class="ms">delete</span>Entfernen</button>` : ""}
      </div>
    </div>
    <details class="ig-help">
      <summary>Anleitung &amp; Tipps (FRITZ!Box, Reihenfolge, Cookie)</summary>
      <ul>
        <li><b>Reihenfolge:</b> Erst das VPN einrichten, danach anmelden – so kommt schon der Login von deiner Heim-IP.</li>
        <li><b>FRITZ!Box-Profil:</b> Internet → Freigaben → VPN (WireGuard) → Gerät hinzufügen → <b>„Gesamten Netzwerkverkehr über VPN senden“</b> aktivieren → <code>.conf</code> laden. Wichtig: Der Anschluss muss per IPv4 erreichbar sein (bei reinem IPv6 / DS-Lite erreicht der Docker-Server ihn nicht).</li>
        <li><b>Keine Auto-Logins:</b> Der Dienst meldet sich nie von selbst neu an – auch nicht nach Updates oder Neustarts.</li>
      </ul>
    </details>
  </div>`;
}
// Anmelden: Benutzername + Passwort (merkt sich der Dienst, Passwort kommt nie zurück) oder der Cookie „sessionid“ aus dem Browser.
// Sind schon Zugangsdaten gemerkt, reicht ein Tipp auf „Anmelden“ mit leerem Passwort. Kein prompt(): das kann die WebView der Android-App nicht.
function igLogin(openCookie = false) {
  closeMenu();
  const known = IGST?.username || "";
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><form class="sheet namesheet igsheet"><b>Bei Instagram anmelden</b>
    <label class="search"><span class="ms">person</span><input name="user" placeholder="Benutzername oder E-Mail" autocomplete="username" autocapitalize="off" autocorrect="off" spellcheck="false" value="${esc(known)}"></label>
    <label class="search"><span class="ms">key</span><input name="pw" type="password" placeholder="${known ? "Passwort (leer = gemerktes)" : "Passwort"}" autocomplete="current-password"></label>
    <details class="igsid"${openCookie ? " open" : ""}><summary>Stattdessen mit Browser-Cookie</summary>
      <label class="search"><span class="ms">cookie</span><input name="sid" placeholder="Cookie „sessionid“" autocomplete="off" autocapitalize="off" spellcheck="false"></label>
      <p class="ihint">instagram.com im Browser öffnen → Entwicklertools (F12) → Cookies → „sessionid“ kopieren. Danach im Browser nicht abmelden, Tab einfach schließen.</p></details>
    <p class="ihint">Benutzername und Passwort bleiben nur auf deinem Server. Lädst du vorher ein VPN-Profil hoch, kommt auch die Anmeldung von zu Hause.</p>
    <button class="btn" type="submit">Anmelden</button></form>`;
  const f = d.querySelector("form");
  f.onsubmit = async (e) => {
    e.preventDefault();
    const user = f.user.value.trim(), pw = f.pw.value, sid = f.sid.value.trim();
    if (!sid && (!user || (!pw && user !== known))) return (user ? f.pw : f.user).focus();   // ohne Passwort nur mit dem gemerkten Konto
    const body = sid ? { sessionid: sid } : pw ? { username: user, password: pw } : {};
    const btn = f.querySelector("button[type=submit]"); btn.disabled = true;
    try { await api("/igstories/login", { method: "POST", body: JSON.stringify(body) }); }
    catch (er) { btn.disabled = false; return toast(`Instagram: ${er.message}`); }
    closeMenu(); toast("Meldet sich bei Instagram an …");
    IGST = { ...IGST, status: "anmelden", error: "", username: pw ? user : IGST?.username }; redrawSett(); setTimeout(loadIgSt, 2500);
  };
  d.querySelector(".ctx-back").onclick = closeMenu;
  document.body.append(d); setTimeout(() => (openCookie ? f.sid : known ? f.pw : f.user).focus(), 60);
}
async function igVpnSubmit(confText) {
  if (IG_VPN_BUSY) return;
  const conf = (confText || "").trim();
  if (conf.length < 20) { IG_VPN_ERR = "Profil ist leer oder zu kurz – bitte eine vollständige WireGuard-.conf wählen."; redrawSett(); return; }
  if (conf.length > 20000) { IG_VPN_ERR = "Datei zu groß für ein WireGuard-Profil (max. 20 KB)."; redrawSett(); return; }
  IG_VPN_BUSY = true; IG_VPN_ERR = ""; redrawSett();
  try {
    const v = await api("/igstories/vpn", { method: "PUT", body: JSON.stringify({ conf }) });
    IG_VPN_BUSY = false; IG_VPN_ERR = "";
    IGST = { ...IGST, vpn: v }; redrawSett();
    toast(`VPN aktiv – Instagram sieht jetzt ${v.exit_ip}`);
  } catch (e) {
    IG_VPN_BUSY = false;
    IG_VPN_ERR = e.message || "Unbekannter Fehler beim Testen des Profils";
    redrawSett();
  }
  loadIgSt();
}
function igVpnUp() {
  if (IG_VPN_BUSY) return;
  const inp = document.createElement("input"); inp.type = "file";
  inp.onchange = async () => {
    const f = inp.files?.[0]; if (!f) return;
    if (f.size > 20000) { IG_VPN_ERR = `„${f.name}“ ist zu groß für ein WireGuard-Profil (max. 20 KB).`; redrawSett(); return; }
    await igVpnSubmit(await f.text());
  };
  inp.click();
}
function igVpnPaste() {
  if (IG_VPN_BUSY) return;
  closeMenu();
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><form class="sheet namesheet igsheet"><b>WireGuard-Profil einfügen</b>
    <textarea class="ig-ta" name="conf" rows="8" placeholder="[Interface]\nPrivateKey = …\nAddress = …\n\n[Peer]\nPublicKey = …\nAllowedIPs = 0.0.0.0/0\nEndpoint = …:51820" spellcheck="false" autocomplete="off"></textarea>
    <p class="ihint">Inhalt deiner WireGuard-.conf hier einfügen (kein OpenVPN). Bleibt nur auf deinem Server.</p>
    <button class="btn" type="submit">Testen &amp; aktivieren</button></form>`;
  const f = d.querySelector("form");
  f.onsubmit = (e) => {
    e.preventDefault();
    const conf = f.conf.value.trim();
    if (!conf) return f.conf.focus();
    closeMenu();
    igVpnSubmit(conf);
  };
  d.querySelector(".ctx-back").onclick = closeMenu;
  document.body.append(d); setTimeout(() => f.conf.focus(), 60);
}
async function igVpnOff() {
  try { const v = await api("/igstories/vpn", { method: "DELETE" }); IG_VPN_ERR = ""; IGST = { ...IGST, vpn: v }; redrawSett(); toast("VPN-Profil entfernt"); }
  catch (e) { toast(`Ging nicht: ${e.message}`); }
}
async function waLogin() {
  try { await api("/whatsapp/login", { method: "POST" }); } catch (e) { if (!/angemeldet/i.test(e.message)) return toast(`WhatsApp: ${e.message}`); }
  WA = { ...WA, state: "start" }; redrawSett(); setTimeout(loadWa, 1500);
}
async function waOff() {
  try { await api("/whatsapp/logout", { method: "POST" }); toast("Von WhatsApp abgemeldet"); } catch (e) { toast(`Nicht abgemeldet: ${e.message}`); }
  WA_PRES.clear(); WA_INFO.clear();
  WA = { ...WA, state: "start" }; drawList(); waPresDraw(); redrawSett(); setTimeout(loadWa, 2000);
}
// Bilder und Videos der Storys liegen auf dem Server (chats.db, vom Dienst igstories einmal bei Instagram geholt) und kommen immer
// von dort (/api/v1/media?src=igstory:…), nie direkt von Instagram. Den Betrachter füllen igtView (Instagram) und waView (WhatsApp).
// Story liken: echtes Story-Herz bei Instagram (wie in der App). Gilt dabei als gesehen – sonst zeigt Instagram das Herz nicht.
const likeBtn = (id, pk, on) => `<button type="button" class="ig-like ${on ? "on" : ""}" data-a="igslike" data-id="${esc(id)}" data-pk="${esc(pk)}" aria-pressed="${on}" aria-label="Gefällt mir" title="Gefällt mir"><span class="ms">favorite</span></button>`;
function likeSync(pk, on) {
  for (const x of S.msgs) if (x.story?.pk === pk) x.story.liked = on;
  for (const b of document.querySelectorAll(`.ig-like[data-pk="${CSS.escape(pk)}"], .sv-like[data-pk="${CSS.escape(pk)}"]`)) { b.classList.toggle("on", on); b.setAttribute("aria-pressed", on); }
}
async function storyLike(m, listId = S.id) {
  const st = m.story; if (!st || st.likeBusy) return;
  const on = !st.liked;
  st.likeBusy = true; st.liked = on; likeSync(st.pk, on); if (on) buzz(15);
  try {
    await api(st.tray ? `/igstories/story/${encodeURIComponent(st.pk)}/like` : `/chats/${encodeURIComponent(m.chat || listId)}/igstories/${encodeURIComponent(st.pk)}/like`, { method: "POST", body: JSON.stringify({ on }) });
  } catch (e) { st.liked = !on; likeSync(st.pk, !on); toast(`${on ? "Like" : "Like zurücknehmen"} ging nicht: ${e.message}`); }
  finally { st.likeBusy = false; }
}
// Speichern (nur aus der Instagram-Liste): legt die Story in den Chat mit der Person – nur hier in IDA Chats, bleibt auch nach Ablauf
async function storySave(m) {
  const st = m.story; if (!st || st.saveBusy) return;
  const on = !st.saved; st.saveBusy = true;
  try {
    const r = await api(`/igstories/story/${encodeURIComponent(st.pk)}/save`, { method: "POST", body: JSON.stringify({ on, chat: m.chat || "" }) });
    st.saved = !!r.saved; if (on) buzz(15);
    toast(on ? `In den Chat mit ${clean(st.name || st.user)} gelegt` : "Aus dem Chat genommen");
  } catch (e) { toast(`Speichern ging nicht: ${e.message}`); }
  finally { st.saveBusy = false; }
}
// Als gesehen markieren: Instagram erfährt es wie beim Anschauen in der App – die Person sieht dich bei den Zuschauern
async function storyIgSeen(m) {
  const st = m.story; if (!st || st.seenBusy || st.igSeen) return;
  st.seenBusy = true;
  try {
    await api("/igstories/seen", { method: "POST", body: JSON.stringify({ pks: [st.pk] }) });
    st.igSeen = true; buzz(15);
    const t = (IG_TRAY.items || []).find((x) => x.username === st.user);
    if (t && (t.pks || []).every((p) => p === st.pk)) t.seen_ig = true;
    toast(`Bei Instagram als gesehen markiert${st.user ? ` – @${st.user} sieht dich jetzt bei den Zuschauern` : ""}`);
  } catch (e) { toast(`Als gesehen markieren ging nicht: ${e.message}`); }
  finally { st.seenBusy = false; }
}
// Gespeicherte Story im Chat (gedrückt halten → „Aus dem Chat entfernen“); Antippen der Meldung legt sie wieder hinein
async function storyDrop(m) {
  const id = S.id, chat = cid(m), path = `/igstories/story/${encodeURIComponent(m.story.pk)}/save`;
  const save = (on) => api(path, { method: "POST", body: JSON.stringify({ on, chat }) });
  try {
    await save(false);
    if (id === S.id) { S.msgs = S.msgs.filter((x) => x.id !== m.id); cacheMsgs(); drawMsgs({ keepTop: true }); }
    toast("Aus dem Chat entfernt – tippen macht es rückgängig", () => save(true).then(() => { if (id === S.id) loadMsgs({ quiet: true }); }, (e) => toast(`Speichern ging nicht: ${e.message}`)));
  } catch (e) { toast(`Entfernen ging nicht: ${e.message}`); }
}
function tagRow(t) {   // markierte Person im Betrachter; Antippen öffnet ihr Instagram-Profil
  const av = (IG_TRAY.items || []).find((x) => x.username === t.username)?.av || "", name = clean(t.name || t.username);
  return `<a href="https://www.instagram.com/${encodeURIComponent(t.username)}/" target="_blank" rel="noopener noreferrer">${igtAv({ av, name, username: t.username })}<span><b>${esc(name)}</b><small>@${esc(t.username)}</small></span><span class="ms">open_in_new</span></a>`;
}
async function storyView(id, given, start = null) {
  const items = given || [];
  if (!items.length) { toast("Gerade keine Story online"); return; }
  let i = start != null && items[start] ? start : Math.max(0, items.findIndex((m) => !IGS_SEEN.has(m.story.pk) && !m.story.seen));   // aus der Kontaktinfo: der angetippte Status
  const IMG_MS = 5000;
  const d = document.createElement("div");
  d.className = "sview";
  d.innerHTML = `<button class="sv-nav l" data-sv="prev" aria-label="Vorherige Story"><span class="ms">chevron_left</span></button><div class="sv-frame"><div class="sv-bars">${items.map(() => "<i><b></b></i>").join("")}</div>
    <div class="sv-top"><span class="sv-who"><b></b><small></small></span><span class="sv-cf" hidden>Enge Freunde</span>
      <button class="icon-btn" data-sv="igseen" aria-label="Bei Instagram als gesehen markieren" title="Bei Instagram als gesehen markieren" hidden><span class="ms">visibility</span></button>
      <button class="icon-btn" data-sv="save" aria-label="In den Chat speichern" title="In den Chat speichern" hidden><span class="ms">bookmark_add</span></button>
      <button class="icon-btn" data-sv="tags" aria-label="Markierte Personen" title="Markierte Personen"><span class="ms">info</span></button>
      <button class="icon-btn" data-sv="stop"><span class="ms"></span></button>
      <button class="icon-btn" data-sv="mute" aria-label="Ton"><span class="ms">volume_up</span></button><button class="icon-btn" data-sv="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    <div class="sv-media"></div><p class="sv-cap" hidden></p>
    <button class="sv-tap l" data-sv="prev" aria-label="Zurück"></button><button class="sv-tap r" data-sv="next" aria-label="Weiter"></button>
    <form class="sv-reply"><input maxlength="2000" enterkeyhint="send" autocomplete="off" placeholder="Antworten …"><button type="button" class="sv-like" data-sv="like" aria-label="Gefällt mir" title="Gefällt mir"><span class="ms">favorite</span></button><button type="submit" aria-label="Senden"><span class="ms">send</span></button></form><div class="sv-tags" hidden></div></div>
    <button class="sv-nav r" data-sv="next" aria-label="Nächste Story"><span class="ms">chevron_right</span></button>`;
  const bars = [...d.querySelectorAll(".sv-bars b")], media = d.querySelector(".sv-media"), inp = d.querySelector(".sv-reply input"), tagBox = d.querySelector(".sv-tags");
  let t0 = 0, done = 0, paused = false, stop = false, raf = 0, vid = null, muted = false;   // stop = mit dem Pause-Knopf angehalten
  const setBars = (p) => bars.forEach((b, n) => { b.style.width = `${n < i ? 100 : n > i ? 0 : Math.min(100, p * 100)}%`; });
  const tickFn = () => {
    if (!d.isConnected) return;
    if (!paused) {
      const p = vid ? (vid.duration ? vid.currentTime / vid.duration : 0) : (done + performance.now() - t0) / IMG_MS;
      setBars(p);
      if (!vid && p >= 1) return next();
    }
    raf = requestAnimationFrame(tickFn);
  };
  const show = () => {
    cancelAnimationFrame(raf);
    const m = items[i], f = m.files[0], st = m.story;
    tagBox.hidden = true; d.querySelector("[data-sv=tags]").hidden = !!st.wa;
    if (igsSeenAdd([st.pk]) && !st.wa) { igsSeenSend([st.pk]); fbtnState(); }
    if (st.wa && !st.seen) { st.seen = true; api("/whatsapp/seen", { method: "POST", body: JSON.stringify({ ids: [st.wa] }) }).then(waChats).catch(() => {}); }   // nur IDA Chats merkt sich das, WhatsApp erfährt nichts
    d.querySelector(".sv-who b").textContent = clean(st.name || st.user);
    const mins = Math.max(1, Math.round((Date.now() - new Date(m.at)) / 60000));
    d.querySelector(".sv-who small").textContent = `${st.user ? `@${st.user} · ` : st.wa ? "WhatsApp · " : ""}${mins < 60 ? `${mins} Min.` : `${Math.round(mins / 60)} Std.`}`;
    d.querySelector(".sv-cf").hidden = !st.close; d.classList.toggle("close", !!st.close);
    const cap = d.querySelector(".sv-cap"); cap.hidden = !st.caption; cap.textContent = st.caption || "";
    d.querySelector("[data-sv=mute]").hidden = f.kind !== "video";
    vid = null;
    const got = (x) => mediaUrl(x);   // vom eigenen Server
    if (f.kind === "video") {
      media.innerHTML = `<video playsinline autoplay preload="auto" ${f.poster ? `poster="${got({ src: f.poster, mime: "image/jpeg" })}"` : ""} src="${got(f)}"></video>`;
      vid = media.querySelector("video"); vid.muted = muted;
      vid.onended = () => next();
      const v = vid;
      v.play().catch(() => { if (paused || vid !== v) return; v.muted = muted = true; syncMute(); v.play().catch(() => {}); });   // pausiert, bevor es lief: kein Autoplay-Problem
    } else if (f.kind === "text") media.innerHTML = `<div class="sv-text">${esc(f.text || "")}</div>`;
    else media.innerHTML = `<img alt="" src="${got(f)}">`;
    t0 = performance.now(); done = 0; paused = stop = false; syncStop();
    d.querySelector(".sv-reply").hidden = st.state !== "live";
    syncSave(); syncSeen();
    const lk = d.querySelector(".sv-like"); lk.hidden = !!st.wa; lk.dataset.pk = st.pk; lk.classList.toggle("on", !!st.liked); lk.setAttribute("aria-pressed", !!st.liked);
    setBars(0); raf = requestAnimationFrame(tickFn);
  };
  const syncSave = () => {   // nur Storys aus der Instagram-Liste, die nicht ohnehin im Chat stehen
    const st = items[i].story, b = d.querySelector("[data-sv=save]");
    b.hidden = !st.tray; b.classList.toggle("on", !!st.saved);
    b.querySelector(".ms").textContent = st.saved ? "bookmark_added" : "bookmark_add";
    b.setAttribute("aria-label", st.saved ? "Gespeichert – antippen nimmt sie wieder aus dem Chat" : "In den Chat speichern"); b.title = b.getAttribute("aria-label");
  };
  const syncSeen = () => {   // nur Instagram-Storys, die noch online sind
    const st = items[i].story, b = d.querySelector("[data-sv=igseen]");
    b.hidden = !!st.wa || st.state !== "live"; b.classList.toggle("on", !!st.igSeen);
    b.querySelector(".ms").textContent = st.igSeen ? "check_circle" : "visibility";
    b.setAttribute("aria-label", st.igSeen ? "Bei Instagram als gesehen markiert" : "Bei Instagram als gesehen markieren"); b.title = b.getAttribute("aria-label");
  };
  const syncMute = () => { d.querySelector("[data-sv=mute] .ms").textContent = muted ? "volume_off" : "volume_up"; };
  const pause = (on) => {
    if (on === paused || (!on && (stop || !tagBox.hidden))) return;   // Pause-Knopf an oder Markierte offen: die Story steht
    paused = on;
    if (on) done += performance.now() - t0; else t0 = performance.now();
    if (vid) on ? vid.pause() : vid.play().catch(() => {});
  };
  const syncStop = () => {
    const b = d.querySelector("[data-sv=stop]");
    b.querySelector(".ms").textContent = stop ? "play_arrow" : "pause";
    b.title = stop ? "Weiter" : "Pause"; b.setAttribute("aria-label", b.title);
  };
  const stopSet = (on) => { stop = on; syncStop(); pause(on); };   // bleibt stehen, bis man wieder drückt oder selbst weitertippt
  const tagsOpen = (on) => {   // i oben rechts: alle Markierten, auch die im Bild unsichtbaren (tags fehlt = vor dieser Funktion geholt)
    if (on) { const l = items[i].story.tags; inp.blur(); tagBox.innerHTML = `<b>Markiert${l?.length ? ` (${l.length})` : ""}</b>${l?.length ? l.map(tagRow).join("") : `<p>${l ? "Niemand markiert" : "Bei dieser Story noch nicht bekannt"}</p>`}`; }
    tagBox.hidden = !on; pause(on);
  };
  const next = () => { if (i < items.length - 1) { i++; show(); } else close(); };
  const prev = () => { if (i > 0) i--; show(); };
  const close = (fromHistory) => {
    if (!d.isConnected) return;
    cancelAnimationFrame(raf); vid?.pause();
    if (fromHistory !== true) ovClosed();
    d.classList.add("out"); setTimeout(() => d.remove(), 180);
    drawList();
    igHeadRing();
    if (given) {
      const all = items.every((m) => m.story.seen); for (const x of [chatOf(id), cur()]) if (x?.id === id && x.wa) x.wa.seen = all;
      const wi = WA_INFO.get(id); if (wi?.items) { const seen = new Set(items.filter((m) => m.story.seen).map((m) => m.story.wa)); for (const x of wi.items) if (seen.has(x.id)) x.seen = true; }
      drawList();
      if ($("#info") && cur()?.id === id) redrawInfo();
    }
  };
  let held = 0, hT = 0;
  d.addEventListener("pointerdown", (e) => { if (!e.target.closest(".sv-tap")) return; held = 0; hT = setTimeout(() => { held = 1; pause(true); }, 220); });
  d.addEventListener("pointerup", () => { clearTimeout(hT); if (held && document.activeElement !== inp) pause(false); });
  d.addEventListener("click", (e) => {
    const a = e.target.closest("[data-sv]")?.dataset.sv;
    if ((a === "next" || a === "prev") && held) { held = 0; return; }
    if (document.activeElement === inp && (a === "next" || a === "prev")) { inp.blur(); return; }
    if (e.target.closest(".sv-tags")) return;
    if (a === "tags") return tagsOpen(tagBox.hidden);
    if (!tagBox.hidden && a !== "close") return tagsOpen(false);   // daneben tippen schließt nur die Liste
    if (!a && e.target === d) return close();   // PC: Klick neben die Story schließt
    if (a === "close") close();
    else if (a === "next") next();
    else if (a === "prev") prev();
    else if (a === "stop") stopSet(!stop);
    else if (a === "mute") { muted = !muted; if (vid) vid.muted = muted; syncMute(); }
    else if (a === "like") storyLike(items[i], id);
    else if (a === "igseen") { const m = items[i]; storyIgSeen(m).then(() => { if (items[i] === m) syncSeen(); }); }
    else if (a === "save") { const m = items[i]; storySave(m).then(() => { if (items[i] === m) syncSave(); }); }
  });
  inp.addEventListener("focus", () => pause(true));
  inp.addEventListener("blur", () => setTimeout(() => { if (d.isConnected && document.activeElement !== inp) pause(false); }, 150));
  d.querySelector(".sv-reply").addEventListener("submit", async (e) => {
    e.preventDefault();
    const text = inp.value.trim(), m = items[i]; if (!text) return;
    inp.value = ""; inp.blur();
    try {
      if (m.story.tray) await api(`/igstories/story/${encodeURIComponent(m.story.pk)}/reply`, { method: "POST", body: JSON.stringify({ text }) });
      else await api(`/chats/${encodeURIComponent(m.chat)}/send`, { method: "POST", body: JSON.stringify({ text, reply_to: `igs:${m.story.pk}` }) });
      toast("Antwort auf die Story gesendet");
    } catch (err) { inp.value = text; toast(`Nicht gesendet: ${err.message}`); }
  });
  let y0 = null, dy = 0;   // nach unten wischen schließt
  d.addEventListener("touchstart", (e) => { y0 = e.touches.length === 1 && !e.target.closest(".sv-reply, .sv-tags") ? e.touches[0].clientY : null; dy = 0; }, { passive: true });
  d.addEventListener("touchmove", (e) => { if (y0 === null) return; dy = e.touches[0].clientY - y0; if (dy > 0) { clearTimeout(hT); pause(true); d.style.transform = `translateY(${dy}px)`; } }, { passive: true });
  d.addEventListener("touchend", () => { if (y0 === null) return; y0 = null; if (dy > 110) return close(); if (dy > 0) { d.style.transform = ""; pause(false); } });
  addEventListener("keydown", function k(e) {
    if (!d.isConnected) return removeEventListener("keydown", k);
    if (document.activeElement === inp) return;
    if (e.key === "Escape" && !tagBox.hidden) return tagsOpen(false);
    if (e.key === "Escape") close(); else if (e.key === "ArrowRight") next(); else if (e.key === "ArrowLeft") prev(); else if (e.key === " ") { e.preventDefault(); stopSet(!stop); }
  });
  document.body.append(d);
  ovOpen("story", () => close(true));
  syncMute(); show();
}
function avatarBig(el) {   // Profilbild groß ansehen
  const img = el.querySelector?.(".avimg.ok"); if (!img) return false;
  lightbox(null, [{ av: true, url: img.getAttribute("src"), who: el.closest(".row, .bdcard, .bdp, .iperson, .ihero, .bw")?.querySelector(".rtitle, .it b, h2")?.textContent || "" }], 0);
  return true;
}

// ---------------- Wischen, langes Drücken, Menü ----------------
const buzz = (ms = 12) => navigator.vibrate?.(ms);
function bubbleMsg(el) { const w = el.closest(".bw"); return w ? S.msgs.find((m) => m.id === w.dataset.id) : null; }
// Langes Drücken (oder Rechtsklick): die Nachricht kommt nach vorne, der Chat dahinter wird unscharf;
// darüber die Reaktionen, darunter die Aktionen – wie in Beeper am Handy.
const QUICK = ["❤️", "👍", "😂", "😮", "😢", "🙏"];
const MORE = ["🔥", "👏", "🥰", "😍", "🤣", "😅", "😭", "😡", "🤔", "👀", "🎉", "💯", "✅", "❌", "🙈", "😎", "🤝", "💀"];
// Sicherheitsabstand oben (Statusleiste) und unten (Gestenleiste) in Pixeln. env() gibt es nur im CSS – ein unsichtbarer Messfühler liest es aus.
// (Früher stand hier eine nie gesetzte Variable --sat: der Abstand war immer 0 und die Reaktionsleiste rutschte unter die Statusleiste, wo man nicht tippen kann.)
function inset(side) {
  const p = document.createElement("div");
  p.style.cssText = `position:fixed;left:0;top:0;visibility:hidden;pointer-events:none;padding-${side}:env(safe-area-inset-${side})`;
  document.body.append(p);
  const v = parseFloat(getComputedStyle(p)[side === "top" ? "paddingTop" : "paddingBottom"]) || 0;
  p.remove();
  return v;
}
function menu(m) {
  closeMenu();
  const sf = stkFile(m), sfKnown = !sf || stkKnows(sf);
  const stkBtnHtml = (f) => stkHas(f)
    ? '<button data-c="stkdel" class="stk-on"><span class="ms">heart_minus</span>Aus Sticker-Favoriten<span class="stk-tag">Favorit</span></button>'
    : '<button data-c="stkfav"><span class="ms">favorite</span>Zu Sticker-Favoriten</button>';
  if (matchMedia("(pointer: coarse)").matches) getSelection()?.removeAllRanges();   // langes Drücken: keine Markierung stehen lassen
  const src = document.getElementById(`m-${m.id}`)?.querySelector(".b");
  if (!src) return;
  const r = src.getBoundingClientRect(), mine = new Set((m.reactions || []).filter((x) => x.mine).map((x) => x.key));
  const d = document.createElement("div");
  d.className = "ctx"; d.id = "ctx";
  const emo = (k) => `<button class="emo ${mine.has(k) ? "on" : ""}" data-r="${esc(k)}" aria-label="${esc(k)}">${esc(k)}</button>`;
  if (m.typing) return;
  if (unsent(m)) {   // ging nicht raus: nochmal versuchen, bearbeiten, verwerfen
    d.innerHTML = `<div class="ctx-back"></div><div class="ctx-stack me"><div class="ctx-msg"></div><div class="ctx-box">
      ${outActs(m).map(([k, ic, t]) => `<button data-o="${k}"${k === "del" ? ' class="danger"' : ""}><span class="ms">${ic}</span>${t}</button>`).join("")}
      ${m.text ? '<button data-c="copy" title="Gedrückt halten: Smart Copy"><span class="ms">content_copy</span>Text kopieren<span class="ms sc-hint" aria-hidden="true">touch_app</span></button>' : ""}</div></div>`;
  } else if (ownChat(S.id) || m.story) {   // Ida / WebUntis / Instagram-Story: keine Reaktionen, kein Bearbeiten oder Löschen; bei Untis Antworten (auf genau diese Nachricht), Weiterleiten und An Ida schicken
    const un = isUntis(S.id) && !m.pending && !m.story;
    d.innerHTML = `<div class="ctx-back"></div><div class="ctx-stack ${m.mine ? "me" : ""}"><div class="ctx-msg"></div><div class="ctx-box">
      ${(un && !m.mine && m.can_reply !== false) || storyLive(m) ? '<button data-c="reply"><span class="ms">reply</span>Antworten</button>' : ""}
      ${!m.pending && (m.text || m.files.length) ? '<button data-c="fwd"><span class="ms">forward</span>Weiterleiten</button>' : ""}
      ${m.text ? '<button data-c="copy" title="Gedrückt halten: Smart Copy"><span class="ms">content_copy</span>Text kopieren<span class="ms sc-hint" aria-hidden="true">touch_app</span></button>' : ""}
      ${!m.pending && !m.typing ? (isBm(m) ? '<button data-c="bmnote"><span class="ms">edit_note</span>' + (BM.get(bmKey(m))?.note ? "Notiz bearbeiten" : "Notiz hinzufügen") + '</button><button data-c="bm"><span class="ms">bookmark_remove</span>Nicht mehr merken</button>' : '<button data-c="bm"><span class="ms">bookmark_add</span>Merken</button>') : ""}
      ${un && IDA ? '<button data-c="ida"><span class="ms">forward</span>An Ida schicken</button>' : ""}
      ${m.files[0] ? '<button data-c="open"><span class="ms">open_in_new</span>Datei öffnen</button>' : ""}
      ${m.story?.saved ? '<button class="danger" data-c="igdrop"><span class="ms">delete</span>Aus dem Chat entfernen</button>' : ""}</div></div>`;
  } else d.innerHTML = `<div class="ctx-back"></div><div class="ctx-stack ${m.mine ? "me" : ""}">
    ${m.pending || m.deleted ? "" : `<div class="ctx-rx">${QUICK.map(emo).join("")}<button class="emo plus" data-c="more" aria-label="Mehr"><span class="ms">add</span></button></div>
    <div class="ctx-more" hidden>${MORE.map(emo).join("")}</div>`}
    <div class="ctx-msg"></div>
    <div class="ctx-box">
      ${agentSrc(m) ? `<button data-c="src"><span class="ms">${agentSrc(m).icon}</span>${esc(agentSrc(m).label)}</button>` : ""}
      ${isRO() ? "" : '<button data-c="reply"><span class="ms">reply</span>Antworten</button>'}
      ${!m.pending && !m.deleted && (m.text || m.files.length) ? '<button data-c="fwd"><span class="ms">forward</span>Weiterleiten</button>' : ""}
      ${m.pending ? "" : '<button data-c="info"><span class="ms">info</span>Info</button>'}
      ${m.text ? '<button data-c="copy" title="Gedrückt halten: Smart Copy"><span class="ms">content_copy</span>Text kopieren<span class="ms sc-hint" aria-hidden="true">touch_app</span></button>' : ""}
      ${canEdit(m) ? '<button data-c="edit"><span class="ms">edit</span>Bearbeiten</button>' : ""}
      ${!m.pending && !m.typing ? (isBm(m) ? '<button data-c="bmnote"><span class="ms">edit_note</span>' + (BM.get(bmKey(m))?.note ? "Notiz bearbeiten" : "Notiz hinzufügen") + '</button><button data-c="bm"><span class="ms">bookmark_remove</span>Nicht mehr merken</button>' : '<button data-c="bm"><span class="ms">bookmark_add</span>Merken</button>') : ""}
      ${m.snapkeep ? (m.snapkeep.saved ? '<button data-c="snapunkeep"><span class="ms">lock_open</span>Snap nicht mehr speichern</button>' : '<button data-c="snapkeep"><span class="ms">lock</span>Snap speichern</button>') : ""}
      ${IDA && !m.pending && (m.text || m.files.length || m.was) ? '<button data-c="ida"><span class="ms">forward</span>An Ida schicken</button>' : ""}
      ${sf ? (sfKnown ? stkBtnHtml(sf) : '<button data-c="stkwait" disabled><span class="ms spin">progress_activity</span>Sticker-Favoriten …</button>') : ""}
      ${m.files[0] ? '<button data-c="open"><span class="ms">open_in_new</span>Datei öffnen</button>' : ""}
      ${m.mine || m.pending ? "" : '<button data-c="unread"><span class="ms">mark_chat_unread</span>Ab hier ungelesen</button>'}
      ${m.deleted && m.was?.text ? '<button data-c="copywas"><span class="ms">content_copy</span>Text kopieren</button>' : ""}
      ${m.pending ? "" : '<button class="danger" data-c="del"><span class="ms">delete</span>Löschen</button>'}
    </div></div>`;
  const clone = src.cloneNode(true);
  clone.removeAttribute("id"); clone.querySelectorAll("[id]").forEach((x) => x.removeAttribute("id"));
  clone.style.width = `${r.width}px`;
  d.querySelector(".ctx-msg").append(clone);
  d.querySelector(".ctx-msg").dataset.net = document.getElementById(`m-${m.id}`)?.dataset.net ?? netKey(cur()?.network);
  if (sf && !sfKnown && !unsent(m)) Promise.all([stkLoad(), stkCheck(sf)]).then(() => {
    const b = d.querySelector('[data-c="stkwait"]');
    if (d.isConnected && b) b.outerHTML = stkBtnHtml(sf);
  });
  d.addEventListener("click", (e) => {
    const rb = e.target.closest("[data-r]");
    if (rb) { closeMenu(); return toggleReaction(m, rb.dataset.r); }
    const o = e.target.closest("[data-o]")?.dataset.o;
    if (o) { closeMenu(); return outDo(m, o); }
    const c = e.target.closest("[data-c]")?.dataset.c;
    if (c === "stkwait") return;
    if (c === "more") {   // alle Emojis: klappen auf, der Rest des Menüs gleitet an seinen neuen Platz
      const more = d.querySelector(".ctx-more"), kids = [...d.querySelector(".ctx-stack").children].filter((x) => x !== more), y0 = kids.map((x) => x.getBoundingClientRect().top);
      more.hidden = false; e.target.closest(".plus").remove(); place();
      kids.forEach((x, i) => { const dy = y0[i] - x.getBoundingClientRect().top; if (Math.abs(dy) > 1) ani(x, [{ transform: `translateY(${dy}px)` }, { transform: "none" }]); });
      return ani(more, [{ opacity: 0, transform: "scale(.92)" }, { opacity: 1, transform: "none" }]);
    }
    if (e.target.closest(".ctx-msg")) return;
    closeMenu();
    if (c === "reply") setReply(m);
    if (c === "src") window.open(agentSrc(m).url, "_blank", "noopener");
    if (c === "info") msgInfo(m);
    if (c === "edit") setEdit(m);
    if (c === "fwd") forwardPick(m);
    if (c === "bm") toggleBm(m);
    if (c === "bmnote") bmNote(m);
    if (c === "snapkeep") snapKeep(m, true);
    if (c === "snapunkeep") snapKeep(m, false);
    if (c === "ida") toIda(m);
    if (c === "copy") navigator.clipboard?.writeText(m.text).then(() => toast("Kopiert"), () => toast("Kopieren nicht möglich"));
    if (c === "unread") markUnread(m.chat ? { ...(known(m.chat) || { id: m.chat }), id: m.chat } : cur(), mid(m));
    if (c === "copywas") navigator.clipboard?.writeText(m.was.text).then(() => toast("Kopiert"), () => toast("Kopieren nicht möglich"));
    if (c === "del") delSheet(m);
    if (c === "igdrop") storyDrop(m);
    if (c === "open") window.open(mediaUrl(m.files[0]), "_blank", "noopener");
    if (c === "stkfav") stkAdd(sf);
    if (c === "stkdel") stkRemove(stkFavId(sf));
  });
  // „Text kopieren“ gedrückt halten (am PC Rechtsklick) → Smart Copy. Das Blatt ignoriert Klicks, solange der Finger noch unten ist und kurz danach – sonst schließt das Loslassen es gleich wieder.
  const copyBtn = d.querySelector('[data-c="copy"]');
  if (copyBtn) {
    let t = 0, fired = false;
    const fire = () => { fired = true; buzz(15); scGuard = Infinity; for (const ev of ["pointerup", "pointercancel"]) addEventListener(ev, () => { scGuard = performance.now() + 450; }, { once: true, capture: true }); smartCopy(m); };
    copyBtn.addEventListener("pointerdown", (e) => { if (e.button) return; fired = false; clearTimeout(t); t = setTimeout(fire, 450); });
    for (const ev of ["pointerup", "pointercancel", "pointerleave"]) copyBtn.addEventListener(ev, () => clearTimeout(t));
    copyBtn.addEventListener("contextmenu", (e) => { e.preventDefault(); clearTimeout(t); if (!fired) { fired = true; smartCopy(m); } });
    copyBtn.addEventListener("click", (e) => { if (fired) { fired = false; e.stopImmediatePropagation(); e.preventDefault(); } });   // nach langem Drücken nicht auch noch normal kopieren
  }
  document.body.append(d);
  src.closest(".bw").classList.add("lifted");
  const stack = d.querySelector(".ctx-stack");
  const box = stack.querySelector(".ctx-msg");
  // Lange Nachrichten: die Blase bekommt so viel Höhe wie neben Reaktionen und Aktionen frei ist und scrollt darin
  const fade = () => box.classList.toggle("more", box.scrollHeight - box.scrollTop - box.clientHeight > 4);
  box.addEventListener("scroll", fade, { passive: true });
  function place() {   // so nah wie möglich an der echten Stelle, aber ganz im Bild
    // Oben mindestens die Statusleiste (in der Android-App notfalls 28 px, falls das Handy keinen Wert meldet) – sonst liegt die Reaktionsleiste darunter und lässt sich nicht antippen
    const sat = Math.max(inset("top"), NATIVE ? 28 : 0), sab = inset("bottom");
    // Platz = Bildschirm minus Reaktionsleiste, Menü und Abstände (direkt gemessen, nicht über die Stapelhöhe)
    const rest = [...stack.children].filter((x) => x !== box && x.offsetParent).reduce((a, x) => a + x.offsetHeight + 8, 0);
    // feste Höhe statt max-height: natürliche Höhe der Blase, höchstens so viel wie frei ist (nichts kann sie mehr zusammendrücken)
    box.style.height = "auto";
    box.style.height = `${Math.min(box.scrollHeight, Math.max(160, innerHeight - 24 - sat - sab - rest))}px`;
    box.scrollTop = 0;
    fade();
    const h = stack.offsetHeight, w = stack.offsetWidth, top0 = r.top - (stack.querySelector(".ctx-msg").offsetTop);
    const top = Math.max(12 + sat, Math.min(top0, innerHeight - sab - h - 12));
    const left = m.mine ? Math.min(r.right, innerWidth - 8) - w : Math.max(8, r.left);
    stack.style.top = `${top}px`; stack.style.left = `${Math.max(8, Math.min(left, innerWidth - w - 8))}px`;
  }
  place();
  const onRs = () => (d.isConnected ? place() : removeEventListener("resize", onRs));
  addEventListener("resize", onRs);
  buzz(20);
}
// ---------------- Smart Copy ----------------
// „Text kopieren“ im Menü gedrückt halten: die Nachricht wird in alles zerlegt, was man einzeln kopieren könnte – Code, E-Mail, Telefon, Adresse, Link, IBAN, Datum, Uhrzeit, Betrag, Nummer –, jedes mit einem Tipp kopierbar.
// Sofort zeigt die einfache Erkennung des Dienstes, was sie findet; währenddessen liest Claude Haiku die Nachricht (Dienst → IDA) und liefert mehr, mit Namen („Bestätigungscode von Epic Games“).
const SC_ICON = { code: "pin", email: "mail", phone: "call", address: "location_on", link: "link", iban: "account_balance", date: "event", time: "schedule", amount: "payments", number: "numbers", other: "tag" };
const SC = new Map();   // Text → fertiges Ergebnis (zweites Öffnen sofort)
let scGuard = 0;
function copyText(v, shown = v) {
  navigator.clipboard?.writeText(v).then(() => toast(`Kopiert: ${shown.length > 36 ? `${shown.slice(0, 34)}…` : shown}`), () => toast("Kopieren nicht möglich"));
  buzz(10);
}
function smartCopy(m) {
  closeMenu();
  const text = (m.text || "").trim(); if (!text) return;
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet sc-sheet"><b class="sc-title">Smart Copy</b>
    <button class="sc-row all" data-i="-1"><span class="ms sc-ic" aria-hidden="true">notes</span><span class="sc-tx"><small>Ganze Nachricht</small><b>${esc(text)}</b></span><span class="ms">content_copy</span></button>
    <div class="sc-list"></div><small class="sc-by"></small></div>`;
  let items = [], res = null, fail = false;
  const draw = () => {
    const rows = items.map((x, i) => `<button class="sc-row" data-i="${i}"><span class="ms sc-ic" aria-hidden="true">${SC_ICON[x.type] || "tag"}</span><span class="sc-tx"><small>${esc(x.label)}</small><b>${esc(x.value)}</b></span><span class="ms">content_copy</span></button>`).join("");
    const wait = !res && !fail ? '<div class="sc-wait"><span class="ms spin" aria-hidden="true">progress_activity</span>Claude Haiku liest die Nachricht …</div>' : "";
    const none = (res || fail) && !items.length ? `<p class="sc-none">${fail ? "Konnte die Nachricht nicht auswerten." : "Nichts Einzelnes zum Kopieren gefunden."}</p>` : "";
    d.querySelector(".sc-list").innerHTML = rows + wait + none;
    d.querySelector(".sc-by").textContent = res?.engine === "haiku" ? `Ausgewertet mit ${res.model || "Haiku"}` : res ? "Einfache Erkennung – Haiku war gerade nicht erreichbar" : "";
  };
  d.addEventListener("click", (e) => {
    if (performance.now() < scGuard) return;
    const b = e.target.closest("[data-i]");
    if (!b) { if (e.target.classList.contains("ctx-back")) closeMenu(); return; }
    const i = +b.dataset.i, x = items[i];
    closeMenu();
    if (i < 0) copyText(text, text.replace(/\s+/g, " ")); else if (x) copyText(x.value);
  });
  document.body.append(d);
  const hit = SC.get(text);
  if (hit) { res = hit; items = hit.items; return draw(); }
  draw();
  const ask = (fast) => api("/smartcopy", { method: "POST", body: JSON.stringify({ text: text.slice(0, 4000), fast }) });
  ask(true).then((r) => { if (!res && d.isConnected) { items = r.items; draw(); } }, () => {});
  ask(false).then((r) => { if (r.engine === "haiku") { SC.set(text, r); if (SC.size > 100) SC.delete(SC.keys().next().value); } if (d.isConnected) { res = r; items = r.items; draw(); } },
    () => { if (d.isConnected) { fail = true; draw(); } });
}
// „An Ida schicken“: sofort in den Ida-Chat wechseln, Platzhalter mit Lade-Animation zeigen, dann Nachricht + Verlauf schicken (chats/app/ida.py → /ida/forward)
function lineOf(x) {
  const f = x.deleted ? x.was : x, files = (f?.files || []).map((a) => a.transcript ? `[Sprachnachricht: ${a.transcript}]` : `[${{ image: "Bild", video: "Video", audio: "Audio" }[a.kind] || "Datei"}${a.name ? ` ${a.name}` : ""}]`);
  const links = (x.links || []).filter((l) => l.title).map((l) => `[Link: ${l.title}]`);
  return { who: clean(x.sender), mine: !!x.mine, at: x.at || "", text: [x.deleted ? "(gelöscht)" : "", f?.text || "", ...files, ...links].filter(Boolean).join(" ").slice(0, 3900) };
}
async function toIda(m) {
  const c = cur(), src = m.chat ? known(m.chat) || { id: m.chat } : c, i = S.msgs.indexOf(m);
  const before = S.msgs.slice(Math.max(0, i - 8), Math.max(0, i)).filter((x) => !x.pending && !x.typing && (!m.chat || x.chat === m.chat)).map(lineOf);
  const msg = lineOf(m), chatTitle = clean(c?.title || src?.title || ""), net = netName(src?.network || c?.network);
  const body = { chat_id: m.chat || cid(m), title: chatTitle, network: net, group: c?.type === "group", message: msg, before };
  const headTxt = `↪ Aus dem Chat „${chatTitle || "Chat"}“${net ? ` (${net}` + (c?.type === "group" ? ", Gruppe" : "") + ")" : ""}`;
  const whoTxt = msg.mine ? "Ich" : msg.who || chatTitle || "Jemand";
  const tmp = { id: `tmp-fwd-${Date.now()}`, text: `${headTxt} – ${whoTxt}:\n\n${msg.text || "(ohne Text)"}`, mine: true, pending: true, pendingFwd: true, ida_kind: "forward", at: new Date().toISOString(), files: [], type: "TEXT", sender: "" };
  go("ida");
  if (!S.msgs.some((x) => x.id === tmp.id)) { S.msgs.push(tmp); drawMsgs({ stick: true }); }
  try {
    await api("/ida/forward", { method: "POST", body: JSON.stringify(body) });
    tmp.pendingFwd = false;
    loadMsgs({ quiet: true }); loadIda();
  } catch (e) {
    S.msgs = S.msgs.filter((x) => x !== tmp);
    if (S.id === "ida") drawMsgs();
    toast(`Ging nicht an Ida: ${e.message}`);
  }
}
// Nachrichten-Info: wann gesendet, über welches Netzwerk, Antwortzeit und wer sie wann gelesen hat.
// Antwortzeiten nur innerhalb desselben Netzwerk-Chats: im zusammengeführten Chat ist eine Instagram-Nachricht keine Antwort auf einen Snap.
const isSnapMsg = (m) => !!m && (!!m.snap || !!m.story || m.type === "NOTICE" || ((m.type === "IMAGE" || m.type === "VIDEO") && !(m.text || "").trim() && (m.files || []).every((f) => String(f?.name || "").toUpperCase().startsWith("SNAP-"))));
function msgTiming(m, at) {
  const tM = m.at ? Date.parse(m.at) : NaN;
  if (!Number.isFinite(tM) || m.sys || isSnapMsg(m)) return "";
  const mc = cur()?.merged;
  const viaOf = (x) => { const v = mc ? mc.find((k) => k.id === x.chat)?.network : cur()?.network; return v ? netName(v) : ""; };
  const whoOf = (x) => x.mine ? "Du" : (clean(x.sender) || (cur()?.type === "group" ? "Jemand" : (clean(cur()?.title || "").split(/\s+/)[0] || "Kontakt")));
  const row = (icon, t, sub) => `<div class="fwd-row inf"><span class="av"><span class="ms">${icon}</span></span><span class="fwd-t">${t}<small>${sub}</small></span></div>`;
  const sub = (x) => (mc ? x.chat : "") || "";
  const list = S.msgs.filter((x) => !x.pending && !x.typing && !x.sys && !x.deleted && !isSnapMsg(x) && x.at && sub(x) === sub(m))
    .map((x) => ({ x, ts: Date.parse(x.at) }))
    .filter((o) => Number.isFinite(o.ts))
    .sort((a, b) => a.ts - b.ts);
  const idx = list.findIndex((o) => o.x === m || (o.x.id && o.x.id === m.id));
  const rows = [];

  // 1) Antwortzeit auf die vorherige Nachricht der Gegenseite (Zitat bevorzugt)
  let prev = m.reply_to ? list.find((o) => o.x.id === m.reply_to && !!o.x.mine !== !!m.mine && o.ts <= tM)?.x : null;
  if (!prev) {
    const start = idx >= 0 ? idx - 1 : list.length - 1;
    for (let i = start; i >= 0; i--) {
      if (list[i].ts > tM) continue;
      if (!!list[i].x.mine !== !!m.mine) { prev = list[i].x; break; }
    }
  }
  if (prev) {
    const dt = (tM - Date.parse(prev.at)) / 1000;
    if (dt >= 0 && dt <= 48 * 3600) {
      const sameNet = !viaOf(m) || !viaOf(prev) || viaOf(m) === viaOf(prev);
      const netTxt = sameNet ? (viaOf(m) ? ` · ${viaOf(m)}` : "") : ` · ${viaOf(prev)} → ${viaOf(m)}`;
      rows.push(row("schedule",
        m.mine ? `Nach ${esc(fmtDur(dt, true))} geantwortet` : `${esc(whoOf(m))} antwortete nach ${esc(fmtDur(dt, true))}`,
        `Auf ${m.mine ? `${esc(whoOf(prev))}s` : "deine"} Nachricht vom ${esc(at(prev.at))}${esc(netTxt)}`));
    }
  }

  // 2) Antwort der Gegenseite auf diese Nachricht (über alle zusammengeführten Chats)
  let rep = list.find((o) => o.ts >= tM && o.x.reply_to === m.id && !!o.x.mine !== !!m.mine)?.x;
  const firstNext = list.find((o, i) => (idx >= 0 ? i > idx : o.ts > tM) && o.ts >= tM && !!o.x.mine !== !!m.mine)?.x;
  if (!rep || (firstNext && Date.parse(firstNext.at) < Date.parse(rep.at))) rep = firstNext;
  if (rep) {
    const dt = (Date.parse(rep.at) - tM) / 1000;
    const sameNet = !viaOf(m) || !viaOf(rep) || viaOf(m) === viaOf(rep);
    const netTxt = sameNet ? (viaOf(rep) ? ` · ${viaOf(rep)}` : "") : ` · über ${viaOf(rep)}`;
    rows.push(row("reply",
      m.mine ? `Antwort erhalten nach ${esc(fmtDur(dt, true))}` : `Du hast nach ${esc(fmtDur(dt, true))} geantwortet`,
      `${m.mine ? `${esc(whoOf(rep))} · ` : ""}${esc(at(rep.at))}${esc(netTxt)}`));
  } else if (m.mine) {
    const waitS = (Date.now() - tM) / 1000;
    rows.push(row("hourglass_empty", "Noch keine Antwort",
      waitS >= 0 && waitS < 7 * 86400 ? `Seit ${esc(fmtDur(waitS))}` : "Im geladenen Verlauf keine Antwort danach"));
  } else if (!list.some((o) => o.ts > tM && o.x.mine)) {
    rows.push(row("mark_chat_unread", "Noch nicht geantwortet",
      `Vor ${esc(fmtDur(Math.max(0, (Date.now() - tM) / 1000)))} gesendet`));
  }

  return rows.length ? `<div class="gset-h">Antwortzeit</div>${rows.join("")}` : "";
}
function msgInfo(m) {
  closeMenu();
  const at = (iso) => { const d = new Date(iso); return `${fmtDay.format(d)}, ${fmtTime.format(d)}`; };
  const mc = cur()?.merged, via = mc ? (mc.find((x) => x.id === m.chat) || {}).network : cur()?.network;
  const row = (av, t, sub, icon = "") => `<div class="fwd-row inf">${av}<span class="fwd-t">${t}<small>${sub}</small></span>${icon}</div>`;
  const seen = (m.read_by?.length ? m.read_by : seenOf(S.msgs, m.id)?.read_by) || [];
  const d = document.createElement("div");
  d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd gset"><div class="fwd-top"><b>Nachrichteninfo</b><button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    <div class="fwd-list">
      ${row('<span class="av"><span class="ms">' + (m.mine ? "send" : "call_received") + "</span></span>", m.mine ? "Gesendet" : `Von ${esc(clean(m.sender) || "Unbekannt")}`, `${m.at ? esc(at(m.at)) : ""}${via ? ` · ${esc(netName(via))}` : ""}`)}
      ${m.edited ? row('<span class="av"><span class="ms">edit</span></span>', "Bearbeitet", "") : ""}
      ${statsSupported(cur()) ? msgTiming(m, at) : ""}
      ${m.mine ? `<div class="gset-h">Gelesen von${seen.length ? ` (${seen.length})` : ""}</div>
      ${seen.length ? seen.map((r) => {
        const who = clean(r.name) || (cur()?.type !== "group" ? clean(cur()?.title || "") : "") || "Jemand";
        const sub = `${r.at ? esc(at(r.at)) : "Zeit unbekannt"}${r.via === "typing" ? " · über „schreibt …“" : ""}`;
        return row(avatar(who, cid(m), r.id), esc(who), sub, '<span class="ms inf-ok">done_all</span>');
      }).join("")
        : `<div class="inf-none">${cur()?.type === "group" ? "Noch hat niemand die Nachricht gelesen." : "Noch nicht gelesen."}</div>`}` : ""}
    </div></div>`;
  d.addEventListener("click", (e) => { if (e.target.closest("[data-x=close]") || e.target.classList.contains("ctx-back")) closeMenu(); });
  document.body.append(d);
}
// ---------------- Sofort anzeigen: Reagieren, Löschen und Bearbeiten gelten in der Anzeige gleich, der Dienst arbeitet im Hintergrund ----------------
// OPT merkt je Nachricht, was noch unterwegs ist. Lädt der Chat mittendrin neu, kommt es auf den frischen Stand wieder drauf (optApply), sonst würde
// die Reaktion kurz verschwinden. Nach der Bestätigung gilt es noch OPT_MS weiter, weil Beeper den neuen Stand etwas später liefert. Fehler: zurücknehmen.
const OPT = new Map(), OPT_MS = 8000;
const liveMsg = (id) => S.msgs.find((x) => x.id === id);
function optSet(id, kind, op) { if (!OPT.has(id)) OPT.set(id, new Map()); OPT.get(id).set(kind, op); return op; }
function optDrop(id, kind, op) { const o = OPT.get(id); if (o?.get(kind) !== op) return false; o.delete(kind); if (!o.size) OPT.delete(id); return true; }
function optApply(items) {
  if (!OPT.size) return items;
  return items.filter((m) => {
    for (const [kind, op] of [...(OPT.get(m.id) || [])]) {
      if (op.ok && Date.now() - op.ok > OPT_MS) optDrop(m.id, kind, op);
      else if (op.apply(m) === false) return false;   // für mich gelöscht
    }
    return true;
  });
}
// Element erst ausblenden, dann neu zeichnen
function leaveThen(el, cls, done) {
  if (!el || VT_CALM.matches) return done();
  el.classList.add(cls); setTimeout(done, 160);
}
const RXA = new Map(), RX_MS = 420;   // Auftritt einer Reaktion: läuft nach einem Neuzeichnen an derselben Stelle weiter
const rxAnim = (id, key) => { const t = performance.now() - (RXA.get(`${id}|${key}`) ?? -1e9); return t < RX_MS ? ` style="animation-delay:-${Math.round(t)}ms"` : ""; };
const rxMine = (m, key) => (m.reactions || []).some((x) => x.key === key && x.mine);
function rxSet(m, key, on) {
  if (rxMine(m, key) === on) return;
  const r = (m.reactions || []).map((x) => ({ ...x })), e = r.find((x) => x.key === key);
  if (on) { if (e) { e.n += 1; e.mine = true; } else r.push({ key, n: 1, mine: true }); }
  else { e.n -= 1; e.mine = false; }
  m.reactions = r.filter((x) => x.n > 0);
}
function rxShow(id, key, on) {
  const m = liveMsg(id); if (!m || rxMine(m, key) === on) return;
  const el = on ? null : document.querySelector(`#m-${CSS.escape(id)} .rx [data-k="${CSS.escape(key)}"]`);
  rxSet(m, key, on);
  if (on) RXA.set(`${id}|${key}`, performance.now()); else RXA.delete(`${id}|${key}`);
  leaveThen(el && !m.reactions.some((x) => x.key === key) ? (m.reactions.length ? el : el.parentElement) : null, "rxout", () => { if (liveMsg(id)) drawMsgs(); });
}
const RXQ = new Map();   // je Nachricht und Emoji nacheinander: schnelles An/Aus kommt in der richtigen Reihenfolge an
function toggleReaction(m, key) {
  const id = m.id, chat = S.id, kind = `rx:${key}`, qk = `${id}|${key}`, on = !rxMine(liveMsg(id) || m, key);
  const path = `/chats/${encodeURIComponent(cid(m))}/messages/${encodeURIComponent(mid(m))}/react`;
  const op = optSet(id, kind, { apply: (x) => rxSet(x, key, on) });
  if (liveMsg(id)) rxShow(id, key, on); else rxSet(m, key, on);
  buzz(10);
  const q = RXQ.get(qk) || { run: Promise.resolve(), sent: !on, n: 0 };   // sent: was der Dienst zuletzt bekommen hat
  RXQ.set(qk, q); q.n++;
  q.run = q.run.then(async () => {
    if (OPT.get(id)?.get(kind) !== op) return;   // inzwischen wieder umentschieden
    try {
      if (q.sent !== on) { await (on ? api(path, { method: "POST", body: JSON.stringify({ key }) }) : api(`${path}?key=${encodeURIComponent(key)}`, { method: "DELETE" })); q.sent = on; }
      op.ok = Date.now();
      setTimeout(() => { if (chat === S.id) loadMsgs({ quiet: true }); }, 1200);
    } catch (e) {
      if (!optDrop(id, kind, op)) return;
      if (liveMsg(id)) { rxShow(id, key, q.sent); cacheMsgs(); } else rxSet(m, key, q.sent);
      toast(`${on ? `Reaktion ${key}` : "Reaktion entfernen"} ging nicht: ${e.message}`);
    }
  }).finally(() => { if (!--q.n) RXQ.delete(qk); });
}
// Löschen: ein Knopf im Menü, dann ein Blatt mit eigener Adresse (…/loeschen/<Nachricht>, Zurück schließt es): für alle (nur eigene) oder nur für mich
function delSheet(m) {
  closeMenu();
  const all = m.mine && !m.deleted && !ownChat(S.id);
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx"; d.dataset.ov = "1";
  const prev = m.text ? esc(m.text.slice(0, 120)) + (m.text.length > 120 ? "…" : "") : m.files?.length ? "Anhang" : "";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet picksheet delsheet"><div class="del-h"><b>Nachricht löschen?</b>${prev ? `<small>${prev}</small>` : ""}</div>
    ${all ? '<button class="danger" data-v="all"><span class="ms">delete_forever</span><span class="pk-t"><b>Für alle löschen</b><small>Verschwindet bei allen im Chat, lässt sich nicht rückgängig machen</small></span></button>' : ""}
    <button class="danger" data-v="me"><span class="ms">delete</span><span class="pk-t"><b>${all ? "Nur für mich löschen" : "Für mich löschen"}</b><small>${m.mine ? "Die anderen sehen sie weiterhin" : "Nur bei dir weg, die anderen sehen sie weiterhin"}</small></span></button>
    <button data-v="no"><span class="ms">close</span><span class="pk-t"><b>Abbrechen</b></span></button></div>`;
  const close = (fromHistory) => { if (!d.isConnected) return; delete d.dataset.ov; if (fromHistory !== true) ovClosed(); d.remove(); };
  d.addEventListener("click", (e) => {
    const v = e.target.closest("[data-v]")?.dataset.v;
    if (!v && !e.target.classList.contains("ctx-back")) return;
    close();
    if (v === "all" || v === "me") deleteMsg(m, v === "all", false);
  });
  document.body.append(d);
  ovOpen(`loeschen/${encodeURIComponent(m.id)}`, () => close(true));
}
// War die gelöschte Nachricht die neueste, steht der Chat in der Liste gleich wieder dort, wo er ohne sie stünde (Zeit und Vorschau der
// Nachricht davor). Der Dienst macht dasselbe (skip_deleted), solange Beeper noch die gelöschte als neueste meldet.
function listAfterDelete(m) {
  const c = known(cid(m)) || cur(); if (!c) return;
  const rest = S.msgs.filter((x) => !x.deleted && !x.pending && x !== m && x.at && (!m.chat || x.chat === m.chat));
  const prev = rest.at(-1); if (!prev || !m.at || (c.at && Date.parse(c.at) > Date.parse(m.at) + 1000)) return;   // es kam schon etwas Neueres
  c.at = prev.at;
  c.last = { text: prev.text || "", mine: !!prev.mine, sender: prev.mine || c.type !== "group" ? "" : (prev.sender || "").split(" ")[0], at: prev.at,
    ...(prev.text ? {} : { kind: prev.files?.[0]?.sticker ? "Sticker" : { image: "Foto", video: "Video", audio: "Sprachnachricht" }[prev.files?.[0]?.kind] || "" }) };
  S.chats.sort((a, b) => (b.at || "").localeCompare(a.at || ""));
  drawList();
}
async function deleteMsg(m, everyone, ask = true) {
  if (ask && !await sure(everyone ? "Für alle löschen?" : "Nur bei dir löschen?", everyone ? "Das lässt sich nicht rückgängig machen." : "", "Löschen", true)) return;
  const id = S.id, path = `/chats/${encodeURIComponent(cid(m))}/messages/${encodeURIComponent(mid(m))}${everyone ? "?everyone=true" : ""}`;
  m = liveMsg(m.id) || m;
  const orig = { ...m };
  const gone = (x) => { if (x.deleted) return; if (x.text || x.files.length) x.was = { text: x.text, files: x.files }; x.deleted = true; x.text = ""; x.files = []; x.reactions = []; };
  const op = optSet(m.id, "del", { apply: everyone ? gone : () => false });
  const el = document.getElementById(`m-${m.id}`);
  if (everyone) gone(m); else S.msgs = S.msgs.filter((x) => x.id !== m.id);
  leaveThen(everyone ? null : el, "out", () => { if (id === S.id) drawMsgs({ keepTop: true }); });
  try {
    await api(path, { method: "DELETE" });
    op.ok = Date.now();
    toast(everyone ? "Für alle gelöscht" : "Bei dir gelöscht");
    if (id !== S.id) return;
    cacheMsgs(); listAfterDelete(m);
    setTimeout(() => { if (id === S.id) loadMsgs({ quiet: true }); }, 1500);
  } catch (e) {
    optDrop(m.id, "del", op);
    if (id === S.id) {   // wieder hinstellen, wie sie war
      S.msgs = [...S.msgs.filter((x) => x.id !== orig.id), orig].sort((a, b) => (a.at || "").localeCompare(b.at || ""));
      drawMsgs(); cacheMsgs();
    }
    toast(`Löschen ging nicht: ${e.message}`);
  }
}
const closeMenu = () => { const c = document.getElementById("ctx"); if (c?.dataset.ov && OV) ovClosed(); c?.remove(); document.querySelectorAll(".bw.lifted").forEach((x) => x.classList.remove("lifted")); };
// Jedes Menü/Sheet (#ctx, z. B. das Long-Press-Menü) bekommt eine eigene Adresse (…/menue): die Zurück-Taste am Handy schließt es.
// Ein Beobachter erledigt das für alle Menüs an einer Stelle; ersetzt ein Menü direkt das nächste, bleibt es bei einem Eintrag.
// Menüs und Blätter (.ctx) weich wechseln: Schließen blendet aus statt hart zu verschwinden (gilt auch für d.remove() in den einzelnen Menüs).
// Kommt gleich danach ein neues Menü (z. B. Menü → „Löschen“-Blatt), bleibt der abgedunkelte Hintergrund einfach stehen und nur der Inhalt
// wechselt. Nach dem Auftritt laufen die Einblend-Animationen nicht mehr: zeichnet ein Blatt sich neu (Auswahl geändert), flackert nichts.
const CTX_OUT = 170;
// Untermenü: Folgt ein Blatt auf ein Blatt an derselben Stelle, bleibt das Blatt stehen, wächst oder schrumpft auf die neue Höhe, und der Inhalt
// schiebt sich herein – tiefer von rechts, zurück von links. Liegen die beiden anders (andere Breite, Mitte statt unten), wird nur übergeblendet.
function sheetTurn(from, to) {
  const a = from.querySelector(":scope > .sheet"), b = to.querySelector(":scope > .sheet"); if (!a || !b || VT_CALM.matches) return;
  b.style.animation = "none";
  const ra = a.getBoundingClientRect(), h0 = a.offsetHeight, h1 = b.offsetHeight, rb = b.getBoundingClientRect();
  if (!h0 || !h1 || Math.abs(ra.width - rb.width) > 2 || Math.abs(ra.bottom - rb.bottom) > 2) { b.style.animation = ""; return; }
  const back = to._depth < from._depth || (to._depth === from._depth && to.dataset.rowm === "-" && !!from.dataset.rowm), x = back ? -32 : 32;
  from.style.display = "none";
  if (Math.abs(h1 - h0) > 1) ani(b, [{ height: `${h0}px`, minHeight: 0, overflow: "hidden" }, { height: `${h1}px`, minHeight: 0, overflow: "hidden" }], 240);
  for (const el of b.children) ani(el, [{ opacity: 0, transform: `translateX(${x}px)` }, { opacity: 1, transform: "none" }], 240);
}
function ctxLeave(c) {
  if (c.classList.contains("leaving")) return;
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return Element.prototype.remove.call(c);
  if (c.id === "ctx") c.removeAttribute("id");
  const sh = c.querySelector(":scope > .sheet"); if (sh) sh.style.animation = "";   // sheetTurn hat den Auftritt abgeschaltet – der Abgang soll laufen
  c.classList.add("leaving");
  setTimeout(() => Element.prototype.remove.call(c), CTX_OUT);
}
new MutationObserver((rs) => {
  for (const r of rs) for (const n of r.addedNodes) {
    if (!n.classList?.contains("ctx") || n.classList.contains("leaving")) continue;
    n.remove = () => ctxLeave(n);
    const old = [...document.querySelectorAll(".ctx.leaving")];
    n._depth = menuParts().length;
    if (old.length) { n.classList.add("swap"); old.forEach((o) => o.classList.add("swapped")); sheetTurn(old.at(-1), n); }   // Hintergrund bleibt, nur der Inhalt wechselt
    setTimeout(() => n.classList.add("shown"), 320);
  }
}).observe(document.body, { childList: true });
const MENU = "menue";
const readMenu = () => /(?:^|\/)menue(?:\/[a-z]+){0,2}$/.test(location.pathname.slice(BASE.length));   // auch Unterseiten (…/menue/ordnen/listen)
const menuBase = () => { const p = location.pathname.replace(/menue(?:\/[a-z]+){0,2}$/, ""); return p === BASE ? p : p.replace(/\/$/, ""); };
let menuOn = false;
new MutationObserver(() => {
  const on = !!document.getElementById("ctx");
  if (on === menuOn) return;
  menuOn = on;
  if (on) { if (!readMenu()) { const b = location.pathname; history.pushState({ ...(history.state || {}), ctx: true }, "", `${b}${b.endsWith("/") ? "" : "/"}${MENU}`); } }
  else { ROWM = null; if (readMenu()) { if (history.state?.ctx) history.go(-(history.state.mdepth || 1)); else history.replaceState(history.state, "", menuBase()); } }   // ganz zu: alle Menü-Ebenen auf einmal zurück
}).observe(document.body, { childList: true });
document.addEventListener("keydown", (e) => { if (e.key === "Escape") closeMenu(); });
// Langes Drücken öffnet ein Menü (#ctx) genau unter dem Finger: das Loslassen löst sonst einen Klick auf den Knopf aus, der jetzt dort liegt
// (z. B. „Info“). Geht das Menü auf, während noch ein Finger liegt, wird der erste Klick darin kurz nach dem Loslassen geschluckt.
let fingers = 0, liftBlock = false, liftT = 0;
document.addEventListener("touchstart", (e) => { fingers = e.touches.length; }, { capture: true, passive: true });
for (const ev of ["touchend", "touchcancel"]) document.addEventListener(ev, (e) => {
  fingers = e.touches.length;
  if (liftBlock && !fingers) { clearTimeout(liftT); liftT = setTimeout(() => { liftBlock = false; }, 400); }
}, { capture: true, passive: true });
document.addEventListener("click", (e) => { if (liftBlock && e.target.closest?.("#ctx")) { liftBlock = false; clearTimeout(liftT); e.preventDefault(); e.stopPropagation(); } }, true);
new MutationObserver((rs) => { if (fingers && rs.some((r) => [...r.addedNodes].some((n) => n.id === "ctx"))) { liftBlock = true; clearTimeout(liftT); } })
  .observe(document.body, { childList: true });
const gest = { w: null, x: 0, y: 0, dx: 0, t: 0, lock: false, armed: false, dir: 1 };
function gestEnd() {
  clearTimeout(gest.t);
  if (gest.w) { gest.w.style.transform = ""; gest.w.classList.remove("armed", "drag"); }
  gest.w = null;
}
const msgsEl = () => document.getElementById("msgs");
document.addEventListener("pointerdown", (e) => {
  const w = e.target.closest?.("#msgs .bw");
  const sf = w && stkFile(bubbleMsg(w));
  if (sf && !stkKnows(sf)) { stkLoad(); stkCheck(sf); }
}, { passive: true });
document.addEventListener("touchstart", (e) => {
  const w = e.target.closest?.("#msgs .bw");
  if (!w || e.touches.length !== 1 || e.target.closest(".voice,video,.vid,a")) return;
  if (TS.open) return;
  const t = e.touches[0];
  // Fremde Nachrichten nach rechts ziehen, eigene (rechts stehend) nach links
  Object.assign(gest, { w, x: t.clientX, y: t.clientY, dx: 0, lock: false, armed: false, dir: w.classList.contains("me") ? -1 : 1 });
  gest.t = setTimeout(() => { const m = bubbleMsg(w); if (m && !gest.lock) { gest.w = null; menu(m); } }, 450);
}, { passive: true });
document.addEventListener("touchmove", (e) => {
  if (!gest.w) return;
  const t = e.touches[0], dx = t.clientX - gest.x, dy = t.clientY - gest.y;
  if (!gest.lock && (Math.abs(dy) > 10 || Math.abs(dx) > 10)) {
    clearTimeout(gest.t);
    if (Math.abs(dx) > Math.abs(dy) * 1.4 && dx * gest.dir > 0) gest.lock = true; else return gestEnd();
  }
  if (!gest.lock) return;
  if (e.cancelable) e.preventDefault();   // nur die eine Nachricht bewegt sich, der Chat bleibt stehen
  gest.dx = Math.max(0, Math.min(dx * gest.dir, 90));
  gest.w.classList.add("drag");
  gest.w.style.transform = `translateX(${gest.dx * 0.8 * gest.dir}px)`;
  const armed = gest.dx > 60;
  if (armed && !gest.armed) buzz(15);
  gest.armed = armed; gest.w.classList.toggle("armed", armed);
}, { passive: false });
document.addEventListener("touchend", () => {
  if (gest.w && gest.armed) { const m = bubbleMsg(gest.w); if (m && !m.pending) setReply(m); }
  gestEnd();
});
document.addEventListener("touchcancel", gestEnd);
// Uhrzeiten: nach links ziehen. Weit genug gezogen rastet es ein (kurzes Ruckeln) und bleibt offen; zurück nach rechts schieben schließt es.
const TS = { x: 0, y: 0, on: false, dead: false, open: false, sx: 0, snap: false };
const TS_MAX = 80, TS_SNAP = 48;   // 80: Platz für Status-Kreis + Uhrzeit neben eigenen Nachrichten
function tsSet(b, sx) { TS.sx = sx; b.style.setProperty("--sx", `${sx}px`); }
document.addEventListener("touchstart", (e) => {
  // Auf eigenen Nachrichten ist Nach-links-Ziehen „Antworten“; Uhrzeiten dort nur schließen, nicht öffnen
  const b = e.target.closest?.("#msgs"); TS.dead = !b || e.touches.length !== 1 || !!e.target.closest(".voice,video,.vid,.rq") || (!TS.open && !!e.target.closest(".bw.me"));
  if (TS.dead) return;
  TS.x = e.touches[0].clientX; TS.y = e.touches[0].clientY; TS.on = false; TS.snap = TS.open;
}, { passive: true });
document.addEventListener("touchmove", (e) => {
  if (TS.dead) return;
  const dx = e.touches[0].clientX - TS.x, dy = e.touches[0].clientY - TS.y, b = msgsEl(); if (!b) return;
  if (!TS.on) {
    if (Math.abs(dy) > 10 && Math.abs(dy) > Math.abs(dx)) { TS.dead = true; return; }
    if (Math.abs(dx) > 10 && Math.abs(dx) > Math.abs(dy) * 1.4 && (dx < 0 || TS.open)) { TS.on = true; b.classList.add("ts"); } else return;
  }
  if (e.cancelable) e.preventDefault();
  const base = TS.open ? TS_MAX : 0, sx = Math.min(TS_MAX, Math.max(0, base - dx * .7));
  const past = sx >= TS_SNAP;
  if (past !== TS.snap) { TS.snap = past; buzz(8); }   // Raste spürbar
  tsSet(b, sx);
}, { passive: false });
const tsEnd = () => {
  if (!TS.on) return; TS.on = false;
  const b = msgsEl(); if (!b) return;
  b.classList.remove("ts");
  TS.open = TS.sx >= TS_SNAP;
  b.classList.toggle("tsopen", TS.open);
  if (TS.open) tsSet(b, TS_MAX); else { TS.sx = 0; b.style.removeProperty("--sx"); }
};
document.addEventListener("touchend", tsEnd); document.addEventListener("touchcancel", tsEnd);
document.addEventListener("contextmenu", (e) => {   // Rechtsklick am PC, langes Drücken am Handy (falls der Browser es meldet)
  const w = e.target.closest?.("#msgs .bw");
  if (!w || e.target.closest("video")) return;
  if (e.target.closest(".wave")) return e.preventDefault();   // Halten und Ziehen im Wellenbild: kein Menü
  const m = bubbleMsg(w);
  if (m && (!m.pending || unsent(m))) { e.preventDefault(); menu(m); }
});

// Bearbeiten: der Text steht im Eingabefeld, Senden speichert die Änderung (nur eigene Textnachrichten; ob es geht, entscheidet das Netzwerk)
function setEdit(m) {
  const ta = $("#txt"), bar = $("#replybar"); if (!ta || !bar) return;
  if (m) { S.reply = null; closeTo(); }
  S.edit = m || null;
  bar.hidden = !m;
  const mc = cur()?.merged;   // gemeinsamer Verlauf: Leiste und Eingabefeld in der Farbe des Netzwerks der Nachricht
  if (m && mc) bar.dataset.net = netKey((mc.find((x) => x.id === (m.chat || target())) || {}).network); else delete bar.dataset.net;
  toChip();
  ta.value = m ? m.text : draftOf(S.id); ta.dispatchEvent(new Event("input"));
  if (m) { bar.innerHTML = `<span class="ms">edit</span><div><b>Bearbeiten</b>${esc(m.text.slice(0, 100))}</div><button class="icon-btn" data-a="cancel" aria-label="Abbrechen"><span class="ms">close</span></button>`; ta.focus(); }
}
async function saveEdit() {
  const m = S.edit, ta = $("#txt"), text = cleanLinks(ta.value.trim()), id = S.id;
  if (!m || !text || S.sending) return;
  if (text === m.text) return setEdit(null);
  const old = m.text, was = m.edited;
  S.sending = true;
  m.text = text; m.edited = true; m.prev = [...(m.prev || []), old]; setEdit(null); drawMsgs();
  const prev = m.prev, op = optSet(m.id, "edit", { apply: (x) => { if (x.text !== text) { x.text = text; x.edited = true; x.prev = prev; } } });
  try {
    await api(`/chats/${encodeURIComponent(cid(m))}/messages/${encodeURIComponent(mid(m))}`, { method: "PUT", body: JSON.stringify({ text }) });
    optDrop(m.id, "edit", op); if (id === S.id) cacheMsgs();
  } catch (e) {
    optDrop(m.id, "edit", op);
    const x = (id === S.id && liveMsg(m.id)) || m;   // inzwischen neu geladen: die jetzige Nachricht zurücksetzen
    x.text = old; x.edited = was; x.prev = prev.slice(0, -1);
    if (id === S.id) { drawMsgs(); setEdit(x); $("#txt").value = text; $("#txt").dispatchEvent(new Event("input")); }
    toast(`Bearbeiten ging nicht: ${e.message}`);
  }
  S.sending = false;
}
// Weiterleiten: Chat aussuchen, dann schickt der Server Text und Anhänge dorthin (Beeper hat kein echtes Weiterleiten – es kommt als neue Nachricht an)
function forwardPick(m) {
  chatPick({ title: "Weiterleiten an", verb: "An", tail: " senden" }, async (to) => {
    toast(`Wird an ${clean(to.title)} weitergeleitet …`);
    try {
      await api(`/chats/${encodeURIComponent(to.merged ? (replyable(to)[0] || to.merged[0]).id : to.id)}/forward`, { method: "POST", body: JSON.stringify({ text: m.text || "",
        files: m.files.filter((f) => f.src).map((f) => ({ src: f.src, mime: f.mime || "", name: f.name || "", kind: f.kind, duration: f.duration || 0, sticker: !!f.sticker, gif: !!f.gif })) }) });
      toast(`Weitergeleitet an ${clean(to.title)}`, () => go(to.id));
      loadChats({ quiet: true }); if (S.id === to.id) loadMsgs({ quiet: true });
    } catch (err) { toast(`Weiterleiten ging nicht: ${err.message}`); }
  });
}
// Ein Chat als Zeile in Auswahl-Fenstern: Profilbild mit Netzwerk-Abzeichen, Name, darunter Netzwerk(e); rechts ein runder Haken
const pickAv = (c) => netAv({ title: c.title, id: c.av || c.id, network: c.network, merged: c.merged });
const pickSub = (c) => c.merged ? `Zusammengeführt · ${c.merged.map((x) => netName(x.network)).join(", ")}` : netName(c.network);
const tick = (on) => `<span class="pk ${on ? "on" : ""}"><span class="ms">check</span></span>`;
// preview: HTML über der Liste (was geteilt wird) · note: Feld „Nachricht dazu“ · recent: oben die letzten Chats als Kreise zum schnellen Antippen
// named: Knopf nennt bei Mehrfachauswahl den Namen (1 Chat) bzw. die Anzahl · alt: zweiter Knopf, nur bei genau einem gewählten Chat
function chatPick({ title, verb, tail = "", skip = new Set(), multi = false, from = null, preview = "", note = false, recent = false, named = false, alt = null }, done) {
  closeMenu();
  const d = document.createElement("div");
  d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd"><div class="fwd-top"><b>${esc(title)}</b><button class="icon-btn" data-x="close" aria-label="Abbrechen"><span class="ms">close</span></button></div>
    ${preview ? `<div class="fwd-prev">${preview}</div>` : ""}
    ${multi ? '<div class="fwd-chips" hidden></div>' : ""}
    <label class="search"><span class="ms">search</span><input type="search" placeholder="Chat suchen" autocomplete="off"></label>${recent ? '<div class="fwd-recent"></div><div class="fwd-sec">Alle Chats</div>' : ""}<div class="fwd-list"></div>
    ${note ? '<label class="fwd-note"><span class="ms">edit_note</span><input type="text" placeholder="Nachricht dazu (optional)" autocomplete="off" enterkeyhint="send"></label>' : ""}
    <div class="fwd-btns">${alt ? `<button class="btn fwd-alt" hidden>${esc(alt)}</button>` : ""}<button class="btn fwd-go" disabled>${esc(verb)}</button></div></div>`;
  const list = d.querySelector(".fwd-list"), inp = d.querySelector(".search input"), goBtn = d.querySelector(".fwd-go"), altBtn = d.querySelector(".fwd-alt"), noteIn = d.querySelector(".fwd-note input");
  const recBox = d.querySelector(".fwd-recent"), recSec = d.querySelector(".fwd-sec");
  let items = [], pick = null, t, seq = 0;
  const picks = new Map();   // Mehrfachauswahl (Zusammenführen): bleibt auch beim Suchen erhalten
  const on = (c) => (multi ? picks.has(c.id) : pick?.id === c.id);
  const keep = (l) => collapse(l).filter((c) => !skip.has(c.id) && !(c.merged || []).some((x) => skip.has(x.id)));
  const base = () => {
    const raw = [...PINS.map((p) => known(p.id) || p), ...S.chats, ...extraRows(), ...UNTIS.teachers];
    const seenIds = new Set(), uniq = [];
    for (const c of raw) if (c && !seenIds.has(c.id)) { seenIds.add(c.id); uniq.push(c); }
    return keep(uniq);
  };
  const draw = () => {
    list.innerHTML = items.length ? items.map((c) => `<button class="fwd-row ${on(c) ? "on" : ""}" data-id="${esc(c.id)}">${pickAv(c)}
      <span class="fwd-t">${esc(clean(c.title))}<small>${esc(pickSub(c))}</small></span>${tick(on(c))}</button>`).join("")
      : '<div class="empty">Nichts gefunden.</div>';
    if (recBox) {   // Zuletzt: die ersten Chats der Liste als Kreise, nur ohne Suche
      const rec = inp.value.trim() ? [] : base().slice(0, 8);
      recBox.hidden = recSec.hidden = !rec.length;
      recBox.innerHTML = rec.map((c) => `<button class="fwd-rc ${on(c) ? "on" : ""}" data-id="${esc(c.id)}" title="${esc(clean(c.title))}"><span class="fwd-rav">${pickAv(c)}${tick(on(c))}</span><small>${esc(clean(c.title).split(/\s+/)[0])}</small></button>`).join("");
    }
    if (altBtn) altBtn.hidden = !(multi ? picks.size === 1 : pick);
    if (multi && named) {
      const n = picks.size, one = [...picks.values()][0];
      goBtn.disabled = !n; goBtn.textContent = !n ? "Chats auswählen" : n === 1 ? `${verb} ${clean(one.title)}${tail}` : `${verb} ${n} Chats${tail}`;
      const chips = d.querySelector(".fwd-chips");
      chips.innerHTML = [...picks.values()].map((c) => `<button class="fchip" data-un="${esc(c.id)}">${pickAv(c)}<span>${esc(clean(c.title))}</span><span class="ms">close</span></button>`).join("");
      chips.hidden = !n; return;
    }
    if (multi) {   // oben die Auswahl als Chips: der Ausgangschat fest, die gewählten zum Wieder-Abwählen
      const chips = d.querySelector(".fwd-chips");
      chips.innerHTML = (from ? `<span class="fchip base">${pickAv(from)}<span>${esc(clean(from.title))}</span></span>` : "")
        + [...picks.values()].map((c) => `<button class="fchip" data-un="${esc(c.id)}">${pickAv(c)}<span>${esc(clean(c.title))}</span><span class="ms">close</span></button>`).join("");
      chips.hidden = !picks.size && !from;
      goBtn.disabled = !picks.size; const n = picks.size + (from ? 1 : 0); goBtn.textContent = picks.size ? `${verb} · ${n} ${n === 1 ? "Chat" : "Chats"}` : "Chats auswählen"; return;
    }
    goBtn.disabled = !pick; goBtn.textContent = pick ? `${verb} ${clean(pick.title)}${tail}` : verb;
  };
  items = base(); draw();
  inp.addEventListener("input", () => {
    clearTimeout(t);
    const q = inp.value.trim(), nq = norm(q), n = ++seq;
    const hit = (c) => norm(`${c.title} ${c.orig_title || ""}`).includes(nq);
    items = nq ? base().filter(hit) : base(); draw();
    if (q) t = setTimeout(async () => {   // auch Chats finden, die gerade nicht in der Liste stehen
      try {
        const r = await api(`/chats?${new URLSearchParams({ q, inbox: "" })}`);
        if (n === seq && $("#ctx") === d) {
          const loc = base().filter(hit);
          const ids = new Set(r.items.map((x) => x.id));
          items = keep([...r.items, ...loc.filter((x) => !ids.has(x.id))]);
          draw();
        }
      } catch { /* dann bleibt der lokale Treffer */ }
    }, 350);
  });
  d.addEventListener("click", async (e) => {
    if (e.target.closest("[data-x=close]") || e.target.classList.contains("ctx-back")) return closeMenu();
    const un = e.target.closest("[data-un]");
    if (un) { picks.delete(un.dataset.un); return draw(); }
    const r = e.target.closest(".fwd-row, .fwd-rc");
    if (r) {
      const c = items.find((x) => x.id === r.dataset.id) || base().find((x) => x.id === r.dataset.id) || null;
      if (multi && c) { if (picks.has(c.id)) picks.delete(c.id); else picks.set(c.id, c); } else pick = c;
      return draw();
    }
    const useAlt = !!e.target.closest(".fwd-alt");
    if ((!e.target.closest(".fwd-go") && !useAlt) || (multi ? !picks.size : !pick)) return;
    const to = multi ? [...picks.values()] : pick;
    closeMenu(); done(to, { note: noteIn?.value.trim() || "", alt: useAlt });
  });
  noteIn?.addEventListener("keydown", (e) => { if (e.key === "Enter" && !goBtn.disabled) { e.preventDefault(); goBtn.click(); } });
  document.body.append(d);
  if (matchMedia("(pointer: fine)").matches) inp.focus();
}
// Laufende Instagram-Story (nur hier in IDA Chats): Antworten geht als echte Story-Antwort an Instagram (igstories.py), nur mit Text
const storyLive = (m) => !!m?.story && !m.pending && (m.story.state || "live") === "live" && (!m.story.expires || new Date(m.story.expires) > new Date());
function setReply(m) {
  if (m && isRO()) return;   // Kanal / nur lesen: Antworten geht nicht
  if (m?.story && !storyLive(m)) return;   // gelöscht/abgelaufen: Instagram nimmt keine Antwort mehr an
  if (m?.chat && noReply(m.chat)) return toast(`Über ${netName((cur()?.merged || []).find((x) => x.id === m.chat)?.network)} wird hier nur mitgelesen`);
  if (m && S.edit) setEdit(null);
  S.reply = m || null;
  if (m?.chat && cur()?.merged?.some((x) => x.id === m.chat) && S.to !== m.chat) { S.to = m.chat; toChip(); }
  const bar = $("#replybar"); if (!bar) return;
  bar.hidden = !m;
  const mc = cur()?.merged;
  if (m && mc) bar.dataset.net = netKey((mc.find((x) => x.id === (m.chat || target())) || {}).network); else delete bar.dataset.net;
  if (m) { bar.innerHTML = `<span class="ms">reply</span><div><b>${esc(m.mine ? "Du" : clean(m.sender))}</b>${esc((quoteText(m) || (m.files[0] ? "Anhang" : "")).slice(0, 100))}</div><button class="icon-btn" data-a="cancel" aria-label="Abbrechen"><span class="ms">close</span></button>`; $("#txt").focus(); }
}
// ---------------- Erwähnungen (@): beim Tippen Mitglieder vorschlagen, in Blasen hervorheben ----------------
// Gesendet wird "@Name" plus die Liste der Gewählten; der Dienst macht daraus die echte Erwähnung im Netzwerk.
const people = (id) => (ABOUT.get(id)?.d?.chats || []).flatMap((x) => x.people || []).filter((p) => !p.bot && p.name);
async function loadPeople(id) {
  const hit = ABOUT.get(id); if (hit && Date.now() - hit.t < 600000) return;
  try { ABOUT.set(id, { t: Date.now(), d: await api(`/chats/${encodeURIComponent(id)}/about`) }); } catch { /* ohne Vorschläge */ }
}
const myNames = () => people(S.id).filter((p) => p.self).map((p) => clean(p.name)).filter(Boolean);
function atMe(m) {
  if (m.at_me) return true;
  const t = (m.text || "").toLowerCase();
  return t.includes("@") && (t.includes("@room") || t.includes("@alle") || t.includes("@everyone") || myNames().some((n) => t.includes(`@${n.toLowerCase()}`)));
}
// Eigene Emojis (Discord): im Text steht :Name:, m.emo kennt das Bild dazu. Früher Gesichertes hat noch den rohen <img>-Code im Text.
const EMO_RAW = /<img\s[^<>]*\bdata-mx-emoticon\b[^<>]*>/gi;
function emoText(m) {   // → [Text mit :Name:, { ":Name:": Adresse }]
  const emo = { ...(m.emo || {}) };
  const text = (m.text || "").replace(EMO_RAW, (t) => {
    const at = (k) => (new RegExp(`\\b${k}="([^"]*)"`, "i").exec(t) || [])[1] || "", n = `:${at("alt").replace(/[\s:<>]+/g, "") || "emoji"}:`;
    if (/^(mxc|localmxc):\/\//.test(at("src"))) emo[n] = at("src");
    return n;
  });
  return [text, emo];
}
function txHtml(m) {
  const [text, emo] = emoText(m), names = Object.keys(emo), h = mentionHtml(autolink(esc(text)));
  if (!names.length) return h;
  const only = !names.reduce((t, n) => t.split(n).join(""), text).trim();   // nur Emojis: größer, wie in Discord
  const by = new Map(names.map((n) => [esc(n), n]));
  const re = new RegExp([...by.keys()].map((n) => n.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|"), "g");
  return h.split(/(<[^>]*>)/).map((p, i) => i % 2 ? p : p.replace(re, (n) =>
    `<img class="emo${only ? " big" : ""}" loading="lazy" draggable="false" alt="${n}" title="${n}" src="${esc(mediaUrl({ src: emo[by.get(n)], mime: "image/png" }))}">`)).join("");
}
function mentionHtml(h) {   // h ist schon escaped; bekannte Namen zuerst (auch mit Leerzeichen), sonst ein Wort nach dem @
  if (!h.includes("@")) return h;
  const names = [...new Set(people(S.id).map((p) => esc(clean(p.name))))].filter(Boolean).sort((a, b) => b.length - a.length);
  const alt = names.map((n) => n.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|");
  const re = new RegExp(`(^|[\\s(>])@(${alt ? `${alt}|` : ""}[\\p{L}\\p{N}_.-]+)`, "gu");
  const mine = new Set(myNames().map((n) => esc(n).toLowerCase()));
  return h.replace(re, (all, pre, n) => `${pre}<span class="ment${mine.has(n.toLowerCase()) || /^(room|alle|everyone)$/i.test(n) ? " me" : ""}">@${n}</span>`);
}
function mentionPick() {
  const ta = $("#txt"), box = $("#mentbox"), c = cur();
  const hide = () => { if (box) box.hidden = true; };
  if (!ta || !c || c.type !== "group") return hide();
  const pre = ta.value.slice(0, ta.selectionStart), m = pre.match(/(?:^|\s)@([\p{L}\p{N}_.-]{0,30})$/u);
  if (!m) return hide();
  const id = target(); if (!ABOUT.get(id)) { loadPeople(id).then(() => { if ($("#txt") === ta) mentionPick(); }); return hide(); }
  const q = m[1].toLowerCase();
  const list = people(id).filter((p) => !p.self && clean(p.name).toLowerCase().split(/\s+/).some((w) => w.startsWith(q)) || (!p.self && !q)).slice(0, 6);
  if (!list.length) return hide();
  const el = box || (() => { const d = document.createElement("div"); d.className = "mentbox float"; d.id = "mentbox"; $("#dock").prepend(d);
    d.addEventListener("pointerdown", (e) => e.preventDefault());   // Tastatur bleibt offen
    d.addEventListener("click", (e) => { const b = e.target.closest("[data-pid]"); if (b) mentionTake(b.dataset.pid, b.dataset.n); }); return d; })();
  el.innerHTML = list.map((p) => `<button type="button" data-pid="${esc(p.id)}" data-n="${esc(clean(p.name))}">${avatar(clean(p.name), id, p.id)}<span><b>${esc(clean(p.name))}</b>${p.username ? `<small>@${esc(p.username)}</small>` : ""}</span></button>`).join("");
  el.hidden = false;
}
function mentionTake(pid, name) {
  const ta = $("#txt"), pos = ta.selectionStart, pre = ta.value.slice(0, pos).replace(/@[\p{L}\p{N}_.-]{0,30}$/u, `@${name} `);
  ta.value = pre + ta.value.slice(pos); ta.selectionStart = ta.selectionEnd = pre.length;
  S.ments = [...(S.ments || []).filter((x) => x.id !== pid), { id: pid, name }];
  ta.dispatchEvent(new Event("input")); ta.focus();
}

// ---------------- Tippfehler-Vorschlag (Dienst "korrektur"): 1 s nach dem letzten Tippen, über dem Eingabefeld ----------------
function hideFix() { clearTimeout(S.fixT); S.fix = null; S.fixSeq = (S.fixSeq || 0) + 1; think(false); const b = $("#fixbar"); if (b) b.hidden = true; }
function think(on) { $("#sendBtn")?.classList.toggle("think", on); }   // Ring um den Senden-Knopf, solange die Korrektur läuft
// Kontext für Haiku: die letzten Nachrichten mit Text (der Dienst kürzt auf die eingestellte Zahl, Standard 5)
const fixCtx = () => (S.msgs || []).filter((m) => m.text && !m.deleted && !m.pending).slice(-20).map((m) => ({ who: m.mine ? "Ich" : clean(m.sender || "") || "Andere", text: m.text.slice(0, 1000) }));
function fixLater() {
  hideFix();
  const ta = $("#txt"), text = ta?.value || "";
  if (!text.trim() || S.edit || S.fixOff) return;
  const seq = S.fixSeq;
  S.fixT = setTimeout(async () => {
    think(true);
    let d; try { d = await api("/korrektur", { method: "POST", body: JSON.stringify({ text, context: fixCtx() }) }); } catch { if (seq === S.fixSeq) think(false); return; }
    if (seq !== S.fixSeq) return;
    think(false);
    const bar = $("#fixbar");
    if (seq !== S.fixSeq || !bar || $("#txt")?.value !== text || !d.changed) return;
    S.fix = d;
    bar.innerHTML = `<span class="ms">spellcheck</span><div class="fixt" title="Antippen zum Übernehmen">${d.parts.map((p) => p.neu ? `<mark>${esc(p.t)}</mark>` : esc(p.t)).join("")}</div>
      <button class="send" type="button" data-fix="send" aria-label="Korrigiert senden"><span class="ms">send</span></button>`;
    bar.hidden = false;
  }, 1000);
}
// ---------------- Links ohne Tracking: ?igsh=… (Instagram), ?si=… (YouTube/Spotify), utm_… usw. fliegen vor dem Senden raus ----------------
// Gleiche Regeln wie privacy::clean_links im Server (der bereinigt auch Bildunterschriften, „Später senden“ und Agenten) –
// hier nur, damit die wartende Blase schon den Text hat, der wirklich ankommt (landed() vergleicht den Text).
const TRACK_ALL = new Set(["fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "yclid", "igsh", "igshid", "mc_cid", "mc_eid", "_hsenc", "_hsmi", "mkt_tok", "ttclid", "twclid", "srsltid"]);
const hostIs = (h, d) => h === d || h.endsWith(`.${d}`);
function tracking(host, key) {
  const k = key.toLowerCase();
  if (k.startsWith("utm_") || TRACK_ALL.has(k)) return true;
  const yt = hostIs(host, "youtube.com") || hostIs(host, "youtu.be");
  if (k === "si") return yt || hostIs(host, "spotify.com");
  if (k === "pp") return yt;
  if (k === "s" || k === "t") return hostIs(host, "x.com") || hostIs(host, "twitter.com");
  if (["is_from_webapp", "sender_device", "_r", "_t"].includes(k)) return hostIs(host, "tiktok.com");
  return false;
}
function cleanUrl(url) {
  const hi = url.indexOf("#"), pre = hi < 0 ? url : url.slice(0, hi), frag = hi < 0 ? null : url.slice(hi + 1);
  const qi = pre.indexOf("?"); if (qi < 0) return url;
  const base = pre.slice(0, qi), parts = pre.slice(qi + 1).split("&").filter(Boolean);
  const auth = base.replace(/^[a-z]+:\/\//i, "").split(/[/?#]/)[0], host = auth.slice(auth.lastIndexOf("@") + 1).split(":")[0].toLowerCase();
  const keep = parts.filter((p) => !tracking(host, p.split("=")[0]));
  if (keep.length === parts.length) return url;
  return base + (keep.length ? `?${keep.join("&")}` : "") + (frag === null ? "" : `#${frag}`);
}
function urlEnd(m) {   // Satzzeichen am Ende gehören nicht zur URL; ) ] } nur, wenn sie in der URL nicht geöffnet wurden
  const n = (s, c) => s.split(c).length - 1, pair = { ")": "(", "]": "[", "}": "{" };
  while (m) {
    const c = m.at(-1);
    if (".,;:!?*_~".includes(c) || (pair[c] && n(m, pair[c]) < n(m, c))) m = m.slice(0, -1); else break;
  }
  return m;
}
const cleanLinks = (t) => !t.includes("://") ? t : t.replace(/\bhttps?:\/\/[^\s<>"'`]+/gi, (m) => { const u = urlEnd(m); return cleanUrl(u) + m.slice(u.length); });
async function send(override) {
  const ta = $("#txt"), text = cleanLinks((typeof override === "string" ? override : ta.value).trim());
  hideFix();
  if (S.edit) return saveEdit();
  if (!text) return;
  const tmp = { id: `tmp${Date.now()}${Math.random()}`, text, reply_to: S.reply?.id || null, reactions: [], mine: true, pending: true, at: new Date().toISOString(), files: [], type: "TEXT", sender: "", known: knownNow() };
  const id = S.id, rep = S.reply, to = rep?.chat || target();
  const body = JSON.stringify({ text, reply_to: rep ? mid(rep) : null, mentions: (S.ments || []).filter((x) => text.includes(`@${x.name}`)) });
  S.ments = [];
  const go = hold(tmp, id, outQ, () => { if (!ta.value.trim() && id === S.id) { ta.value = text; ta.dispatchEvent(new Event("input")); setReply(rep); ta.focus(); } });
  S.msgs.push(tmp); drawMsgs({ stick: true });
  ta.value = ""; fitTxt(ta); sendMode(); if ($("#mentbox")) $("#mentbox").hidden = true; setDraft(id, "");
  setReply(null); ta.focus();
  const run = (async () => {   // go wartet auch auf die Texte davor: so gehen sie in der Reihenfolge raus, in der du sie abgeschickt hast
    if (!(await go)) return;
    if (navigator.onLine === false || oqWaiting()) return oqAdd(tmp, to, body, false);   // offline oder schon etwas in der Warteschlange: hinten anstellen
    try {
      tmp.fly = true;
      await api(`/chats/${encodeURIComponent(to)}/send`, { method: "POST", body });
      sentNow(tmp);
      STATS.delete(id); STATS.delete(to); STATS_OVERVIEW = null;
      setTimeout(() => { if (id === S.id) loadMsgs({ quiet: true }); }, 600);
      const c = id === S.id ? cur() : null; if (c) { c.at = new Date().toISOString(); c.unread = 0; unSeen(c); refreshReadBar(); drawList(); }
      loadChats({ quiet: true });
    } catch (e) {
      if (tmp.landed) return;   // steht schon im Chat, nur die Antwort ging verloren
      tmp.fly = false;
      if (oqNet(e)) return oqAdd(tmp, to, body, true);   // kein Netz: Blase bleibt und geht raus, sobald wieder Internet da ist
      tmp.oq = { to, body, tried: true, failed: e.message || "Fehler" };   // Blase bleibt mit dem Fehler stehen: antippen → nochmal, bearbeiten, verwerfen
      sendFail(tmp, tmp.oq.failed); oqSave();
    }
  })();
  outQ = run.catch(() => {});
}
// Senden mit Rückgängig: jede Nachricht wartet erst HOLD ms und lässt sich so lange abbrechen (Dateien zusätzlich, bis sie hochgeladen sind).
// Im Ida-Chat geht es sofort raus. Wartende Nachrichten stehen in OUTBOX und bleiben beim Chatwechsel sichtbar.
const HOLD = 3000, OUTBOX = [];
let outQ = Promise.resolve();
function hold(tmp, chatId, after, onUndo) {   // → Promise: true = jetzt senden, false = abgebrochen; after = was vorher raus muss
  tmp.chatId = chatId; tmp.holdAt = Date.now(); OUTBOX.push(tmp);
  if (ownChat(chatId)) return after.then(() => true);
  return new Promise((ok) => {
    tmp.abort = () => { tmp.abort = null; tmp.cancelled = true; unhold(tmp); S.msgs = S.msgs.filter((m) => m !== tmp); if (chatId === S.id) drawMsgs(); onUndo?.(); ok(false); };
    // erst nach der Wartezeit UND wenn die Nachrichten davor raus sind, ist es zu spät (bis dahin bleibt Rückgängig)
    setTimeout(() => after.then(() => { if (tmp.cancelled) return; tmp.abort = null; if (chatId === S.id) drawMsgs(); ok(true); }), HOLD);
  });
}
const failed = (m) => !!(m.upfail || m.oq?.failed);
function sentNow(tmp) {   // der Dienst hat sie: Uhr und Blässe weg, ohne neu zu zeichnen
  tmp.sentAt = Date.now();
  const el = document.getElementById(`m-${tmp.id}`); if (!el) return;
  el.querySelector(".b.pending")?.classList.remove("pending"); el.querySelector(".tick")?.remove(); el.querySelector(".prog")?.remove();
}
function sendFail(tmp, msg) {   // bleibt in ihrem Chat stehen, auch wenn du gerade woanders bist
  tmp.abort = null; tmp.failAt = Date.now();
  if (!OUTBOX.includes(tmp)) OUTBOX.push(tmp);
  const id = tmp.chatId, here = id === S.id;
  if (here) { if (!S.msgs.includes(tmp)) S.msgs.push(tmp); drawMsgs({ stick: atBottom }); }
  buzz(30);
  toast(`Nicht gesendet: ${msg}`, here ? undefined : () => go(id));
}
function unhold(tmp) { const i = OUTBOX.indexOf(tmp); if (i >= 0) OUTBOX.splice(i, 1); }
// Offline senden: Texte, die ohne Internet abgeschickt werden, warten in OUTBOX (m.oq) und in localStorage (übersteht Neuladen und
// Schließen der App). Sobald wieder Netz da ist (online, App wieder offen, sonst alle 20 s), gehen sie der Reihe nach raus.
// Kam eine Anfrage evtl. schon an (Antwort verloren), wird vor dem nächsten Versuch nachgesehen, ob die Nachricht im Chat steht – sonst käme sie doppelt.
// Nur Text (mit Antwort und Erwähnungen); Dateien, Sprachnachrichten, Bearbeiten und Reaktionen brauchen weiter Netz.
const OQ_KEY = "chats-outbox", OQ_GONE = new Set();
let oqT = 0, oqBusy = false;
const oqNet = (e) => !e?.login && (!e?.status || [502, 503, 504, 520, 521, 522, 523, 524, 530].includes(e.status));
const oqWaiting = () => OUTBOX.some((m) => m.oq && !m.oq.failed);
const oqRead = () => { try { const x = JSON.parse(localStorage.getItem(OQ_KEY) || "[]"); return Array.isArray(x) ? x : []; } catch { return []; } };
function oqSave() {   // Einträge anderer Tabs bleiben stehen
  const stored = oqRead(), had = new Set(stored.map((x) => x.id));
  const ids = new Set(OUTBOX.map((m) => m.id)), other = stored.filter((x) => !ids.has(x.id) && !OQ_GONE.has(x.id));
  // aus dem Speicher geholte nur zurückschreiben, solange sie dort noch stehen (sonst hat ein anderer Tab sie schon geschickt)
  const mine = OUTBOX.filter((m) => m.oq && (m.oq.mine !== false || had.has(m.id))).map((m) => ({ id: m.id, chatId: m.chatId, text: m.text, reply_to: m.reply_to, at: m.at, to: m.oq.to, body: m.oq.body, tried: !!m.oq.tried, failed: m.oq.failed || "" }));
  try { localStorage.setItem(OQ_KEY, JSON.stringify([...other, ...mine])); } catch { /* voll: nur im Speicher */ }
}
const oqDraw = (m) => { if (m.chatId === S.id && $("#msgs")) drawMsgs(); };
function oqAdd(tmp, to, body, tried) {
  tmp.oq = { to, body, tried }; tmp.abort = null; if (!OUTBOX.includes(tmp)) OUTBOX.push(tmp);
  oqSave(); oqDraw(tmp);
  if (!oqAdd.told) { oqAdd.told = true; toast("Kein Internet – wird gesendet, sobald du wieder online bist"); }
  oqLater(navigator.onLine === false ? 20000 : 3000);
}
function oqLater(ms = 20000) { clearTimeout(oqT); oqT = OUTBOX.some((m) => m.oq) ? setTimeout(oqFlush, ms) : 0; }
function oqDrop(m) { OQ_GONE.add(m.id); delete m.oq; unhold(m); S.msgs = S.msgs.filter((x) => x !== m); oqSave(); oqDraw(m); }
async function oqLanded(m) {   // schon angekommen? (gleicher Text, eigene Nachricht, frühestens 10 s vor dem Abschicken)
  const d = await api(`/chats/${encodeURIComponent(m.oq.to)}/messages`);
  return (d.items || []).some((x) => x.mine && x.text === m.text && Date.parse(x.at) >= Date.parse(m.at) - 10000);
}
function oqFlush() {
  clearTimeout(oqT); oqT = 0;
  if (oqBusy || !oqWaiting()) return;
  const run = async () => {
    oqBusy = true;
    try {
      for (const m of OUTBOX.filter((x) => x.oq && !x.oq.failed).sort((a, b) => a.at.localeCompare(b.at))) {
        if (!m.oq) continue;
        if (m.oq.mine === false && !oqRead().some((x) => x.id === m.id)) { delete m.oq; m.sentAt = Date.now(); OQ_GONE.add(m.id); continue; }   // ein anderer Tab hat sie schon geschickt
        try {
          if (!(m.oq.tried && await oqLanded(m))) {
            m.oq.tried = true; oqSave();
            await api(`/chats/${encodeURIComponent(m.oq.to)}/send`, { method: "POST", body: m.oq.body });
          }
        } catch (e) {
          if (oqNet(e)) return oqLater();
          if (e.login) { toast("Anmeldung abgelaufen – deine Nachrichten warten weiter. Antippen zum Neuladen", () => location.reload()); return; }
          m.oq.failed = e.message || "Fehler"; oqSave(); sendFail(m, m.oq.failed); continue;
        }
        const to = m.oq.to; OQ_GONE.add(m.id); delete m.oq; m.sentAt = Date.now(); oqSave();
        STATS.delete(m.chatId); STATS.delete(to); STATS_OVERVIEW = null;
        if (m.chatId === S.id) { drawMsgs(); setTimeout(() => { if (m.chatId === S.id) loadMsgs({ quiet: true }); }, 600); }
      }
      if (OUTBOX.some((m) => m.sentAt && !m.oq)) loadChats({ quiet: true });
      if (oqWaiting()) oqLater(300);   // währenddessen dazugekommen (z. B. „Erneut versuchen“)
    } finally { oqBusy = false; }
  };
  return navigator.locks ? navigator.locks.request(OQ_KEY, run) : run();   // zwei Tabs schicken nicht gleichzeitig
}
// Nicht gesendete (oder auf Internet wartende) Nachricht: Antippen des Hinweises öffnet oqMenu, langes Drücken das normale Menü – beide mit diesen Aktionen.
// Dateien, Sprachnachrichten und Sticker (upfail) sind nur bis zum Schließen der App gemerkt, Texte (oq) auch danach.
const unsent = (m) => !!(m.upfail || m.oq);
function outActs(m) {
  const why = m.upfail?.msg || m.oq?.failed;
  return [["now", "refresh", why ? "Erneut versuchen" : "Jetzt senden", why ? `Ging nicht: ${why}` : "Wartet auf Internet"],
    ...(m.oq ? [["edit", "edit", "Zurück ins Eingabefeld", "Wird nicht gesendet, du bearbeitest den Text"]] : []), ["del", "delete", "Nicht senden", ""]];
}
function outDo(m, a) {
  const f = m.upfail;
  if (f) {
    delete m.upfail;
    if (a === "now") { m.progress = 0; return f.retry(); }
    unhold(m); S.msgs = S.msgs.filter((x) => x !== m); f.drop(); if (m.chatId === S.id) drawMsgs();
    return;
  }
  if (!m.oq) return;   // inzwischen doch rausgegangen
  if (a === "now") { m.oq.failed = ""; oqSave(); oqDraw(m); return oqFlush(); }
  const ta = $("#txt"), here = m.chatId === S.id;
  oqDrop(m);
  if (a === "edit") { if (here && ta) { ta.value = ta.value.trim() ? `${m.text}\n${ta.value}` : m.text; ta.dispatchEvent(new Event("input")); ta.focus(); } else setDraft(m.chatId, m.text); }
}
function oqMenu(id) {
  const m = OUTBOX.find((x) => x.id === id && unsent(x));
  if (m) sheetPick(outActs(m), "", (a) => outDo(m, a));
}
const oqLine = (m) => failed(m) ? `<button type="button" class="efail" data-a="oq" data-id="${esc(m.id)}"><span class="ms">error</span><span>Nicht gesendet: ${esc(m.upfail?.msg || m.oq.failed)} – antippen</span></button>` : !m.oq ? ""
  : '<div class="efail oqw"><span class="ms">cloud_off</span><span>Wird gesendet, sobald du online bist</span></div>';
for (const x of oqRead()) {   // nach Neuladen: wartende Nachrichten wieder in ihren Chat
  if (!x?.id || !x.to || !x.body || OUTBOX.some((m) => m.id === x.id)) continue;
  OUTBOX.push({ id: x.id, chatId: x.chatId, text: x.text || "", reply_to: x.reply_to || null, reactions: [], mine: true, pending: true, at: x.at || new Date().toISOString(), files: [], type: "TEXT", sender: "",
    holdAt: 0, oq: { to: x.to, body: x.body, tried: !!x.tried, failed: x.failed || "", mine: false } });
}
window.addEventListener("online", () => oqFlush());
document.addEventListener("visibilitychange", () => { if (!document.hidden) oqFlush(); });
setTimeout(oqFlush, 1500);
// Solange man zurückholen kann: Textblase ist erst nur ein Umriss und füllt sich von rechts nach links mit ihrer Farbe (HOLD ms); links daneben ein ✕
// mit ablaufendem Ring. ✕ oder die Blase antippen holt sie zurück (Text wieder ins Eingabefeld).
const holdT = (m) => Math.min(HOLD, Date.now() - (m.holdAt || 0));
const holdB = (m, media) => !m.abort ? "" : media ? "holdm" : "hold";   // Text: Farbe füllt sich; Bild/Video/Sticker: Farbe kommt von rechts ins graue Bild
const undoBtn = (m) => m.abort ? `<button class="undo" data-a="undo" data-id="${esc(m.id)}" aria-label="Zurückholen" title="Zurückholen"><span class="ms">close</span><svg viewBox="0 0 36 36" aria-hidden="true"><circle cx="18" cy="18" r="16" pathLength="100" style="animation-delay:-${holdT(m)}ms"/></svg></button>` : "";
function sendMode() {   // leeres Feld: Mikrofon (wie in Beeper), sonst Senden
  const b = $("#sendBtn"), ta = $("#txt"); if (!b || !ta) return;
  const txt = !!ta.value.trim() || ownChat(S.id) || TRAY.length > 0;   // Ida: immer Senden (keine Sprachnachrichten); Anhänge in der Ablage: Senden
  b.classList.toggle("mic", !txt); b.querySelector(".ms").textContent = txt ? "send" : "mic";
  b.setAttribute("aria-label", txt ? "Senden" : "Sprachnachricht aufnehmen");
  b.title = txt && !ownChat(S.id) ? "Senden – gedrückt halten für „Später senden“" : "";
  const ai = $("#aiBtn"); if (ai) { ai.hidden = isIda(S.id) || isKept(S.id); ai.title = ta.value.trim() ? "KI: umschreiben oder Antwort vorschlagen" : "KI: Antwort vorschlagen"; }
}

// ---------------- KI-Knopf: Nachricht umschreiben oder Antwort vorschlagen ----------------
// Ein Blatt mit zwei Reitern, gebaut wie ein kleiner Chat mit der KI: oben worauf du antwortest bzw. dein Text, darunter die Runden –
// deine Wünsche rechts, die Vorschläge der KI links. Wünsche („kürzer“, „mach das höflicher“, „ich würde eher sagen, dass …“) gehen mit
// allem Bisherigen an die KI; ist ein Vorschlag ausgewählt, bezieht sich der Wunsch auf genau diesen. Unten Schnell-Wünsche als Chips.
// Umschreiben: drei Stile (Rechtschreibung, Verbessern, Förmlich) gleich beim Öffnen; eigene Wünsche schreiben den gerade gezeigten Text um.
const STILE = [["rechtschreibung", "spellcheck", "Rechtschreibung"], ["besser", "edit", "Verbessern"], ["formell", "mail", "Förmlich"]];
const KAI_REPLY_CHIPS = ["Kürzer", "Ausführlicher", "Lockerer", "Höflicher", "Mit Emoji", "Zusagen", "Absagen", "Nachfragen"];
const KAI_REWRITE_CHIPS = ["Kürzer", "Höflicher", "Lockerer", "Freundlicher", "Mit Emoji", "Ohne Emojis"];
const aiTabs = (on, can) => `<div class="aitabs"><button class="aitab ${on === "reply" ? "on" : ""}" data-tab="reply"><span class="ms">reply</span>Antworten</button>${can ? `<button class="aitab ${on === "rewrite" ? "on" : ""}" data-tab="rewrite"><span class="ms">edit_note</span>Umschreiben</button>` : ""}</div>`;
const kaiShort = (t, n = 70) => { const x = String(t || "").replace(/\s+/g, " ").trim(); return x.length > n ? `${x.slice(0, n - 1)}…` : x; };
function kaiShell(tab, can, sub, chips, ph) {
  return `<div class="ctx-back"></div><div class="sheet fwd aish kai">
    <div class="kai-top"><div class="kai-tt"><b>KI-Assistent</b><small>${esc(sub)}</small></div>
      <button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    ${aiTabs(tab, can)}
    <div class="kai-body"></div>
    <div class="kai-dock">
      <div class="kai-chips">${chips.map((c) => `<button type="button" class="kai-chip" data-w="${esc(c)}">${esc(c)}</button>`).join("")}</div>
      <form class="kai-in"><div class="kai-ref" hidden></div><div class="kai-row"><input type="text" enterkeyhint="send" autocomplete="off" maxlength="500" placeholder="${esc(ph)}" aria-label="Wunsch an die KI">
        <button type="submit" class="kai-send" aria-label="An die KI schicken"><span class="ms">arrow_upward</span></button></div></form>
      <div class="kai-foot"><button type="button" class="kai-btn ghost" data-x="take" disabled><span class="ms">input</span>Übernehmen</button><button type="button" class="kai-btn" data-x="send" disabled><span class="ms">send</span>Senden</button></div>
    </div></div>`;
}
const kaiTyping = '<div class="kai-typing" aria-label="Die KI schreibt"><i></i><i></i><i></i></div>';
function kaiFinish(d, ta, chatId, v, how) {   // Übernehmen (ins Eingabefeld) oder Senden
  closeMenu();
  if (!v || chatId !== S.id || !$("#txt")) return;
  if (how === "send") { ta.value = ""; return send(v); }
  ta.value = v; ta.dispatchEvent(new Event("input")); ta.focus();
}

function aiSheet(tab) {
  const ta = $("#txt"), text = ta?.value.trim();
  if (tab === "reply" || !text) return aiReply();
  closeMenu(); hideFix();
  const chatId = S.id, name = clean(cur()?.title || ""), context = fixCtx();
  const res = {}, own = []; let pick = "besser", base = "";
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = kaiShell("rewrite", true, name ? `Deine Nachricht an ${name}` : "Deine Nachricht umschreiben", KAI_REWRITE_CHIPS, "Wie soll ich es ändern? z. B. „etwas höflicher“");
  const body = d.querySelector(".kai-body"), inp = d.querySelector(".kai-in input");
  body.innerHTML = `<div class="kai-ctx mine"><small>Dein Text</small><p>${esc(text)}</p><button type="button" class="kai-mini" data-x="more" aria-expanded="false" hidden>Ganz anzeigen</button></div>
    <div class="kai-styles"></div>
    <div class="kai-prev"><textarea class="kai-edit" rows="3" aria-label="Vorschau – du kannst sie noch ändern"></textarea><div class="kai-wait"></div></div>`;
  const out = body.querySelector(".kai-edit"), wait = body.querySelector(".kai-wait"), styles = body.querySelector(".kai-styles");
  // Das Feld ist so hoch wie sein Text, gescrollt wird nur das Fenster (beim Messen fällt es kurz zusammen: Stelle halten)
  const fit = () => { const y = body.scrollTop; out.style.height = "auto"; out.style.height = `${out.scrollHeight}px`; body.scrollTo({ top: y, behavior: "instant" }); };
  const draw = () => {
    styles.innerHTML = STILE.map(([k, ic, t]) => `<button type="button" class="kai-style ${pick === k ? "on" : ""}" data-st="${k}"><span class="ms">${ic}</span>${t}</button>`).join("")
      + own.map((w, i) => `<button type="button" class="kai-style own ${pick === `w${i}` ? "on" : ""}" data-st="w${i}" title="${esc(w)}"><span class="ms">bookmark</span>${esc(kaiShort(w, 22))}</button>`).join("");
    const r = res[pick];
    wait.hidden = !!r && !r.err;
    wait.innerHTML = r?.err ? `<span class="ms">error</span>${esc(r.err)}` : kaiTyping;
    out.hidden = !r || !!r.err;
    if (r && !r.err && out.dataset.st !== pick) { out.value = r.text; out.dataset.st = pick; requestAnimationFrame(fit); }
    d.querySelectorAll("[data-x=take], [data-x=send]").forEach((b) => (b.disabled = !r || !!r.err || !out.value.trim()));
  };
  const run = (k, payload) => api("/korrektur/stil", { method: "POST", body: JSON.stringify({ name, context, ...payload }) })
    .then((r) => { res[k] = { text: r.text }; }, (e) => { res[k] = { err: e.message || "Ging nicht" }; })
    .then(() => { if (d.isConnected) draw(); });
  for (const [k] of STILE) run(k, { text, stil: k });
  const wish = (w) => {
    w = w.trim(); if (!w) return;
    base = (res[pick] && !res[pick].err && out.value.trim()) || text;   // gilt für den gerade gezeigten Text
    own.push(w); const k = `w${own.length - 1}`; pick = k; out.dataset.st = ""; draw();
    run(k, { text: base, stil: "wunsch", wunsch: w });
  };
  out.addEventListener("input", () => { if (res[pick] && !res[pick].err) res[pick].text = out.value; fit(); d.querySelectorAll("[data-x=take], [data-x=send]").forEach((b) => (b.disabled = !out.value.trim())); });
  d.querySelector(".kai-in").addEventListener("submit", (e) => { e.preventDefault(); wish(inp.value); inp.value = ""; });
  d.addEventListener("click", (e) => {
    if (e.target.closest("[data-tab=reply]")) return aiReply();
    const st = e.target.closest("[data-st]")?.dataset.st; if (st) { pick = st; return draw(); }
    const w = e.target.closest("[data-w]")?.dataset.w; if (w) return wish(w);
    const x = e.target.closest("[data-x]")?.dataset.x;
    if (x === "close" || e.target.classList.contains("ctx-back")) return closeMenu();
    if (x === "more") { const all = mine.classList.toggle("all"); more.textContent = all ? "Weniger" : "Ganz anzeigen"; more.setAttribute("aria-expanded", all); return; }
    if (x === "take" || x === "send") return kaiFinish(d, ta, chatId, out.value.trim(), x);
  });
  document.body.append(d); draw();
  const mine = body.querySelector(".kai-ctx.mine"), more = mine.querySelector("[data-x=more]"), p = mine.querySelector("p");
  more.hidden = p.scrollHeight <= p.clientHeight + 2;   // nur, wenn der eigene Text wirklich gekürzt ist
  let w = out.clientWidth;   // andere Breite (Drehen, Fenstergröße): der Text bricht anders um
  new ResizeObserver(() => { if (out.clientWidth && out.clientWidth !== w) { w = out.clientWidth; fit(); } }).observe(out);
}

// Antwort vorschlagen: Verlauf (mit Sprachnachrichten als Text, Hinweisen auf Fotos) → drei Vorschläge. Jeder Wunsch ist eine neue Runde,
// alle früheren Runden gehen mit (die KI weiß, was schon vorgeschlagen war und was dir daran nicht gepasst hat).
// Wie viel Verlauf die KI für Antwortvorschläge bekommt: Auswahl im Fenster (gemerkt pro Gerät). Fehlen geladene Nachrichten, holt ctxMsgs ältere
// Seiten nach (ohne den Chat selbst zu ändern).
const AI_CTX_KEY = "chats-ai-ctx", AI_CTX = [[1, "Nur letzte"], [10, "10"], [30, "30"], [100, "100"]];
const aiCtxN = () => { try { const n = +localStorage.getItem(AI_CTX_KEY); return AI_CTX.some(([k]) => k === n) ? n : 30; } catch { return 30; } };
const ctxOk = (m) => !m.deleted && !m.pending && !m.sys;
async function ctxMsgs(n, ok = ctxOk) {
  const id = S.id;
  let list = (S.msgs || []).filter(ok), cursor = S.oldest, more = S.more;
  for (let i = 0; list.length < n && more && cursor && i < 8; i++) {
    try {
      const d = await api(`/chats/${encodeURIComponent(id)}/messages?cursor=${encodeURIComponent(cursor)}&direction=before`);
      const have = new Set(list.map((m) => m.id));
      list = [...(d.items || []).filter((m) => ok(m) && !have.has(m.id)), ...list];
      cursor = d.oldest; more = d.more;
    } catch { break; }
  }
  return list;
}
const ctxLine = (m) => {   // eine Nachricht für die KI: wer und was (Sprachnachrichten als Text, Bilder als Hinweis)
  const f = m.files?.[0], tr = f?.kind === "audio" ? (S.voice[f.src] || f.transcript || "") : "";
  const media = !f ? "" : f.kind === "audio" ? `[Sprachnachricht${tr ? `: ${tr}` : ""}]` : f.sticker ? "[Sticker]" : f.kind === "image" ? "[Foto]" : f.kind === "video" ? "[Video]" : "[Datei]";
  const text = [media, m.text || ""].filter(Boolean).join(" ").trim();
  return { who: m.mine ? "Ich" : clean(m.sender || "") || clean(cur()?.title || "") || "Andere", text: text.slice(0, 1000) };
};
const replyCtx = (n = 30, src = S.msgs || []) => src.filter(ctxOk).slice(-n).map(ctxLine).filter((x) => x.text);
function aiReply() {
  const ta = $("#txt"); if (!ta) return;
  closeMenu(); hideFix();
  const chatId = S.id, name = clean(cur()?.title || ""), draft = ta.value.trim();
  let ctxN = aiCtxN(), context = replyCtx(ctxN), ctxBusy = false;
  const last = [...replyCtx(30)].reverse().find((c) => c.who !== "Ich");
  const rounds = [{ wish: "", base: "", list: null, err: "" }];
  let sel = null, seq = 0;   // sel: { r, i } – gewählter Vorschlag
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = kaiShell("reply", !!draft, name ? `Antwort an ${name}` : "Antwort vorschlagen", KAI_REPLY_CHIPS, "Wie soll die Antwort sein? z. B. „sag zu, aber erst ab 18 Uhr“");
  const body = d.querySelector(".kai-body"), inp = d.querySelector(".kai-in input"), ref = d.querySelector(".kai-ref");
  const pickText = () => (sel ? rounds[sel.r]?.list?.[sel.i] || "" : "");
  const draw = (scroll = false) => {
    const lr = rounds.length - 1;
    body.innerHTML = `<div class="kai-ctxn"><small><span class="ms">history</span>Verlauf für die KI${ctxBusy ? " · lädt …" : ` · ${context.length} ${context.length === 1 ? "Nachricht" : "Nachrichten"}`}</small><div class="kai-styles">${
      AI_CTX.map(([k, t]) => `<button type="button" class="kai-style ${ctxN === k ? "on" : ""}" data-ctx="${k}">${esc(t)}</button>`).join("")}</div></div>`
      + (last ? `<div class="kai-ctx"><small>${esc(last.who)} schrieb</small><p>${esc(kaiShort(last.text, 260))}</p></div>` : "")
      + (draft ? `<div class="kai-ctx draft"><small>Dein Entwurf</small><p>${esc(draft)}</p></div>` : "")
      + rounds.map((r, ri) => (r.wish ? `<div class="kai-me">${r.base ? `<span class="kai-q">„${esc(kaiShort(r.base, 60))}“</span>` : ""}${esc(r.wish)}</div>` : "")
        + `<div class="kai-ai${ri < lr ? " old" : ""}"><div class="kai-cards">${
          r.list === null ? kaiTyping
          : r.err ? `<div class="kai-err"><span class="ms">error</span>${esc(r.err)}<button type="button" class="kai-mini" data-x="again">Nochmal</button></div>`
          : r.list.map((t, i) => `<button type="button" class="kai-card${sel && sel.r === ri && sel.i === i ? " on" : ""}" data-r="${ri}" data-i="${i}"><span class="kai-tx">${esc(t)}</span><span class="ms kai-ok" aria-hidden="true">check_circle</span></button>`).join("")
            + (ri === lr ? '<button type="button" class="kai-mini" data-x="again"><span class="ms">refresh</span>Andere Vorschläge</button>' : "")
        }</div></div>`).join("");
    const t = pickText();
    ref.hidden = !t;
    ref.innerHTML = t ? `<span class="ms">subdirectory_arrow_right</span><span>Bezieht sich auf: „${esc(kaiShort(t, 60))}“</span><button type="button" class="kai-x" data-x="unref" aria-label="Auswahl aufheben"><span class="ms">close</span></button>` : "";
    d.querySelectorAll("[data-x=take], [data-x=send]").forEach((b) => (b.disabled = !t));
    if (scroll) requestAnimationFrame(() => { body.scrollTop = body.scrollHeight; });
  };
  const ask = () => {
    const my = ++seq, r = rounds[rounds.length - 1];
    r.list = null; r.err = ""; draw(true);
    const runden = rounds.map((x) => ({ wunsch: x.wish, gewaehlt: x.base, vorschlaege: x === r ? [] : (x.list || []).slice(0, 3) }));
    api("/korrektur/antwort", { method: "POST", body: JSON.stringify({ name, context, entwurf: draft, wuensche: rounds.map((x) => x.wish).filter(Boolean), runden }) })
      .then((res) => { if (my === seq) r.list = res.vorschlaege || []; }, (e) => { if (my === seq) { r.list = []; r.err = e.message || "Ging nicht"; } })
      .then(() => { if (my === seq && d.isConnected) draw(true); });
  };
  const wish = (w) => {
    w = w.trim(); if (!w || rounds.length >= 12) return;
    rounds.push({ wish: w, base: pickText(), list: null, err: "" }); sel = null; ask();
  };
  d.querySelector(".kai-in").addEventListener("submit", (e) => { e.preventDefault(); wish(inp.value); inp.value = ""; });
  d.addEventListener("click", (e) => {
    if (e.target.closest("[data-tab=rewrite]")) return aiSheet("rewrite");
    const cn = e.target.closest("[data-ctx]");
    if (cn) {   // mehr oder weniger Verlauf: neu vorschlagen lassen
      const n = +cn.dataset.ctx; if (n === ctxN || ctxBusy) return;
      ctxN = n; try { localStorage.setItem(AI_CTX_KEY, String(n)); } catch {}
      ctxBusy = true; draw();
      return ctxMsgs(n).then((list) => { ctxBusy = false; context = replyCtx(n, list); if (d.isConnected) { sel = null; ask(); } });
    }
    const c = e.target.closest(".kai-card");
    if (c) { const r = +c.dataset.r, i = +c.dataset.i; sel = sel && sel.r === r && sel.i === i ? null : { r, i }; return draw(); }
    const w = e.target.closest("[data-w]")?.dataset.w; if (w) return wish(w);
    const x = e.target.closest("[data-x]")?.dataset.x;
    if (x === "again") { sel = null; return ask(); }
    if (x === "unref") { sel = null; return draw(); }
    if (x === "close" || e.target.classList.contains("ctx-back")) return closeMenu();
    if (x === "take" || x === "send") return kaiFinish(d, ta, chatId, pickText().trim(), x);
  });
  document.body.append(d);
  if (ctxN > context.length && S.more) { ctxBusy = true; draw(); ctxMsgs(ctxN).then((list) => { ctxBusy = false; context = replyCtx(ctxN, list); if (d.isConnected) ask(); }); }
  else ask();
}

// ---------------- Neue Nachrichten zusammenfassen ----------------
// Bei mehr als 3 neuen Nachrichten (sumWant) steht neben „Als gelesen markieren“ der Knopf „Zusammenfassen“: das neueste Haiku (über IDA) nennt das Wichtigste und offene
// Fragen. Die KI gibt nur Nummern an, Absender und Zeit kommen aus den echten Nachrichten; Antippen springt hin. Als gelesen gilt dadurch nichts.
const SUM_MAX = 200, SUMS = new Map();   // SUMS: Chat → { key, res } – erneutes Öffnen fragt nicht noch einmal
const fmtSum = new Intl.DateTimeFormat("de-DE", { weekday: "short", day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
async function sumCheck() {   // kann der Server das? (der alte Python-Server nicht) – offline beim Start: beim nächsten Chat noch einmal
  if (SUM_OK !== null) return;
  try { SUM_OK = (await api("/korrektur/zusammenfassung")).zusammenfassung === true; } catch (e) { if (e.status === 404) SUM_OK = false; }
  if (SUM_OK && S.id && $(".chead")) refreshReadBar();
}
async function sumMsgs(nu) {   // die neuen Nachrichten und ein paar davor; was nicht geladen ist, wird geholt (ohne den Chat zu ändern)
  const ok = (m) => !m.pending && !m.typing && !memberNoise(m), want = Math.min(nu, SUM_MAX);
  let L = (S.msgs || []).filter(ok);
  if (L.length < want && !L.some((m) => m.mine)) L = await ctxMsgs(want, ok);
  const from = newFrom(L, want); if (from < 0) return { neu: [], davor: [] };
  const use = (m) => ctxOk(m) && ctxLine(m).text;
  return { neu: L.slice(from).filter(use), davor: L.slice(0, from).filter(use).slice(-8) };
}
// „morgen“ in einer Nachricht von gestern ist heute: das rechnet die App aus, die KI verrechnet sich dabei
const SUM_DAYS = [["vorgestern", -2], ["gestern", -1], ["heute", 0], ["morgen", 1], ["übermorgen", 2]], fmtSumDay = new Intl.DateTimeFormat("de-DE", { weekday: "long", day: "2-digit", month: "2-digit" });
function sumDays(m) {
  const at = m.at ? new Date(m.at) : null, now = new Date(); if (!at || dayKey(at) === dayKey(now)) return "";
  const words = new Set(ctxLine(m).text.toLowerCase().match(/\p{L}+/gu) || []), plus = (d, n) => new Date(d.getFullYear(), d.getMonth(), d.getDate() + n, 12);
  const out = SUM_DAYS.filter(([w]) => words.has(w)).map(([w, n]) => {
    const t = plus(at, n), rel = SUM_DAYS.find(([, k]) => dayKey(plus(now, k)) === dayKey(t))?.[0];
    return `„${w}“ = ${fmtSumDay.format(t)}${rel ? `, von jetzt aus ${rel}` : ""}`;
  });
  return out.length ? ` {${out.join("; ")}}` : "";
}
const sumText = (m) => {   // wie ctxLine, Umfragen mit ihren Antworten
  const l = ctxLine(m), p = m.poll && typeof m.poll === "object" ? m.poll : null;
  const hint = sumDays(m);
  return { who: l.who.slice(0, 80), text: (p ? `[Umfrage] ${p.q || m.text || ""} – ${(p.opts || []).map((o) => `${o.t} (${o.n})`).join(", ")}` : m.poll ? `[Umfrage] ${l.text}` : l.text).slice(0, 1000 - hint.length) + hint };
};
function sumGo(m) {   // zur Nachricht springen; steckt sie in einem Stapel, zu dessen Blase
  if (activeOnly() && m.chat !== activeOnly()) setOnly("");
  const i = S.msgs.findIndex((x) => x.id === m.id), at = (k) => S.msgs[k] && document.getElementById(`m-${S.msgs[k].id}`);
  if (i < 0) return gotoMsg(S.id, m.id);
  let el = at(i); for (let k = 1; !el && k < 12; k++) el = at(i - k) || at(i + k);
  if (el) { el.scrollIntoView({ block: "center", behavior: "smooth" }); el.classList.add("flash"); setTimeout(() => el.classList.remove("flash"), 1600); }
}
function sumSheet() {
  const c = cur(), id = S.id, nu = left(c); if (!nu) return;
  closeMenu(); hideFix();
  const name = clean(c.title || "");
  let neu = [], res = null, err = "", seq = 0;
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd aish kai sum">
    <div class="kai-top"><div class="kai-tt"><b>Zusammenfassung</b><small></small></div>
      <button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    <div class="kai-body" aria-live="polite"></div>
    <div class="kai-foot"><button type="button" class="kai-btn ghost" data-x="again" disabled><span class="ms">refresh</span>Neu</button><button type="button" class="kai-btn" data-x="seen"><span class="ms">done_all</span>Als gelesen markieren</button></div></div>`;
  const body = d.querySelector(".kai-body"), sub = d.querySelector(".kai-tt small");
  const meta = (nr) => {   // wer und wann, aus den echten Nachrichten
    const ms = nr.map((n) => neu[n - 1]).filter(Boolean); if (!ms.length) return "";
    const who = [...new Set(ms.map((m) => ctxLine(m).who))], at = ms[0].at ? new Date(ms[0].at) : null;
    const t = !at ? "" : dayKey(at) === dayKey(new Date()) ? fmtTime.format(at) : fmtSum.format(at);
    return [who.slice(0, 3).join(", ") + (who.length > 3 ? ` +${who.length - 3}` : ""), t].filter(Boolean).join(" · ");
  };
  const row = (p) => { const m = meta(p.nr || []);
    return `<button type="button" class="sum-row" ${m ? `data-n="${p.nr[0]}"` : "disabled"}><span class="sum-t">${esc(p.text)}</span>${m ? `<small>${esc(m)}</small>` : ""}</button>`; };
  const part = (icon, title, list) => (list.length ? `<div class="sum-h"><span class="ms">${icon}</span>${title}</div>${list.map(row).join("")}` : "");
  const draw = () => {
    sub.textContent = [name, neu.length ? `${neu.length} neue ${neu.length === 1 ? "Nachricht" : "Nachrichten"}${nu > SUM_MAX ? ` von ${nu}` : ""}` : "", res?.model].filter(Boolean).join(" · ");
    d.querySelector("[data-x=again]").disabled = !res && !err;
    body.innerHTML = err ? `<div class="kai-err"><span class="ms">error</span>${esc(err)}</div>` : !res ? kaiTyping
      : `${res.kurz ? `<p class="sum-k">${esc(res.kurz)}</p>` : ""}${part("help", "Offen für dich", res.fragen)}${part("star", "Das Wichtigste", res.punkte)}`;
  };
  const ask = async (again) => {
    const my = ++seq; res = null; err = ""; draw();
    try {
      const l = await sumMsgs(nu); if (my !== seq || !d.isConnected) return;
      neu = l.neu; if (!neu.length) throw new Error("Keine neuen Nachrichten mit Text gefunden");
      draw();
      const items = neu.map((m) => ({ ...sumText(m), at: m.at ? fmtSum.format(new Date(m.at)) : "" })), key = JSON.stringify(items), old = SUMS.get(id);
      const r = !again && old?.key === key ? old.res : await api("/korrektur/zusammenfassung", { method: "POST", body: JSON.stringify({ name: name.slice(0, 120), me: [...new Set(["Simon", ...myNames()])].join(", ").slice(0, 80), jetzt: fmtSum.format(new Date()),
        context: l.davor.map(sumText), neu: items }) });
      SUMS.set(id, { key, res: r });
      if (my === seq) res = r;
    } catch (e) { if (my === seq) err = navigator.onLine === false ? "Kein Internet" : e.message || "Ging nicht"; }
    if (my === seq && d.isConnected) draw();
  };
  d.addEventListener("click", (e) => {
    const n = e.target.closest("[data-n]")?.dataset.n, x = e.target.closest("[data-x]")?.dataset.x;
    if (n) { const m = neu[n - 1]; closeMenu(); return void setTimeout(() => { if (S.id === id) sumGo(m); }, 60); }
    if (x === "again") return ask(true);
    if (x === "seen") { closeMenu(); return markRead(c); }
    if (x === "close" || e.target.classList.contains("ctx-back")) closeMenu();
  });
  document.body.append(d);
  ask();
}

// ---------------- Später senden ----------------
// Beeper kann das nicht – der Dienst (schedule.py) schickt die Nachricht zur Zeit ab, auch bei geschlossener App. Langes Drücken auf Senden: Zeit wählen und auf Wunsch
// „nur senden, wenn ich bis dahin nichts geschrieben habe“. Geplantes steht unten im Chat als gestrichelte Blase (Antippen: jetzt senden, Zeit ändern, zurück ins
// Eingabefeld, abbrechen), in der Liste als Symbol und in den Einstellungen als Übersicht.
let SCHED = [];
const fmtWhen = new Intl.DateTimeFormat("de-DE", { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
const whenText = (iso) => fmtWhen.format(new Date(iso));
const SILENT_KEY = "chats-sched-silent";
const schedSilent = () => { try { return localStorage.getItem(SILENT_KEY) === "1"; } catch { return false; } };
async function loadSched() {
  try {
    const items = (await api("/scheduled")).items || [];
    const sig = (l) => JSON.stringify(l.map((x) => [x.id, x.at, x.status, x.silent, x.text, x.note]));
    if (sig(items) === sig(SCHED)) return;
    SCHED = items;
    if ($("#msgs") && S.id) drawMsgs({ stick: false });
    drawList(); if ($("#sett")) redrawSett();
  } catch { /* bleibt */ }
}
const schedHere = () => { const o = activeOnly(); return SCHED.filter((x) => x.chat === S.id && (!o || x.target === o)); };
const schedPending = (id) => SCHED.some((x) => x.chat === id && x.status === "pending");
function schedHtml() {
  return schedHere().map((x) => {
    const st = x.status;
    const head = st === "pending" ? `<span class="ms">schedule</span>Geplant · ${esc(whenText(x.at))}`
      : `<span class="ms">${st === "skipped" ? "block" : "error"}</span>${esc(x.note || (st === "skipped" ? "Nicht gesendet" : st === "missed" ? "Verpasst" : "Fehlgeschlagen"))}`;
    const cond = st === "pending" ? (x.silent ? '<span class="sc"><span class="ms">person_off</span>Nur, wenn du bis dahin nichts schreibst</span>' : "")
      : `<span class="sc">Eigentlich ${esc(whenText(x.at))} · Antippen: senden oder neu planen</span>`;
    return `<div class="schedrow st-${st}" id="s-${esc(x.id)}" data-a="sched" data-id="${esc(x.id)}" role="button"><div class="b me sched"><span class="sh">${head}</span><span class="tx">${esc(x.text)}</span>${cond}</div></div>`;
  }).join("");
}
// Drehrad zum Wischen (statt der Auswahl von Android): opts = Beschriftungen, i = gewählte Stelle. Mit loop läuft es endlos herum (59 → 00).
// Antippen, Mausrad und Pfeiltasten gehen auch. change() kommt, sobald eine andere Stelle in der Mitte steht.
const WHEEL_H = 44;
function wheel(label, opts, i, { loop = false, change }) {
  const el = document.createElement("div"); el.className = "whl"; el.tabIndex = 0;
  el.setAttribute("role", "spinbutton"); el.setAttribute("aria-label", label);
  let n = 0, reps = 1, pos = 0, idle = 0;
  const mark = () => { el.querySelector(".on")?.classList.remove("on"); el.children[pos + 1]?.classList.add("on"); el.setAttribute("aria-valuetext", w.opts[w.i]); el.setAttribute("aria-valuenow", w.i); };
  const jump = (p) => { pos = p; el.scrollTop = p * WHEEL_H; mark(); };
  const mid = () => Math.floor(reps / 2) * n + w.i;
  const w = { el, i, opts,
    set(list, at) {   // neue Liste (z. B. Monat mit weniger Tagen)
      w.opts = list; w.i = Math.min(at, list.length - 1); n = list.length; reps = loop ? Math.max(3, Math.ceil(180 / n) | 1) : 1;
      el.innerHTML = `<i></i>${list.map((t) => `<span>${esc(t)}</span>`).join("").repeat(reps)}<i></i>`;
      jump(mid());
    },
    go(p, smooth = true) { el.scrollTo({ top: Math.max(0, Math.min(n * reps - 1, p)) * WHEEL_H, behavior: smooth && !VT_CALM.matches ? "smooth" : "instant" }); },
  };
  el.addEventListener("scroll", () => {
    const p = Math.max(0, Math.min(n * reps - 1, Math.round(el.scrollTop / WHEEL_H)));
    if (p !== pos) { pos = p; w.i = p % n; mark(); buzz(3); change(w); }
    clearTimeout(idle); idle = setTimeout(() => { if (loop && el.isConnected && !el.dataset.down && pos !== mid()) jump(mid()); }, 160);   // steht still: unbemerkt zurück in die Mitte
  }, { passive: true });
  el.addEventListener("touchstart", () => { el.dataset.down = "1"; }, { passive: true });
  for (const ev of ["touchend", "touchcancel"]) el.addEventListener(ev, () => { delete el.dataset.down; }, { passive: true });
  el.addEventListener("click", (e) => { const k = [...el.children].indexOf(e.target.closest("span")); if (k > 0) w.go(k - 1); });
  el.addEventListener("keydown", (e) => { const k = { ArrowUp: -1, ArrowDown: 1, PageUp: -5, PageDown: 5 }[e.key]; if (k) { e.preventDefault(); w.go(pos + k, false); } });
  w.start = () => w.set(w.opts, w.i);   // erst wenn es im Dokument steht und sichtbar ist
  return w;
}
// Datum und Uhrzeit mit Drehrädern in box; changed(Date) bei jeder Änderung
function whenWheels(box, start, changed) {
  const p2 = (n) => String(n).padStart(2, "0"), seq = (n, f) => Array.from({ length: n }, (_, k) => f(k)), y0 = new Date().getFullYear();   // höchstens ein Jahr im Voraus (schedule.rs)
  const days = () => new Date(y0 + Y.i, M.i + 1, 0).getDate(), dayList = (n) => seq(n, (k) => p2(k + 1));
  const tell = () => changed(new Date(y0 + Y.i, M.i, D.i + 1, H.i, Mi.i));
  let want = start.getDate() - 1;   // gewünschter Tag: 31. → Februar → März bleibt der 31.
  const fit = () => { const n = days(); if (n !== D.opts.length) D.set(dayList(n), want); tell(); };
  const M = wheel("Monat", seq(12, (k) => new Date(2026, k, 1).toLocaleDateString("de-DE", { month: "short" })), start.getMonth(), { loop: true, change: fit });
  const Y = wheel("Jahr", seq(2, (k) => String(y0 + k)), start.getFullYear() - y0, { change: fit });
  const D = wheel("Tag", dayList(days()), want, { loop: true, change: () => { want = D.i; tell(); } });
  const H = wheel("Stunde", seq(24, p2), start.getHours(), { loop: true, change: tell });
  const Mi = wheel("Minute", seq(60, p2), start.getMinutes(), { loop: true, change: tell });
  const row = (...els) => { const r = document.createElement("div"); r.className = "whls"; r.append(...els); box.append(r); };
  const sep = document.createElement("b"); sep.textContent = ":";
  row(D.el, M.el, Y.el); row(H.el, sep, Mi.el);
  for (const w of [D, M, Y, H, Mi]) w.start();
  tell();
}
// Zeit wählen: Schnellwahl, eigene Zeit (Drehräder), „nur wenn ich nichts schreibe“. done({ at, silent }); start = bisherige Zeit beim Ändern
function pickWhen({ silent = false, title = "Später senden", start = "" }, done) {
  closeMenu();
  const now = new Date();
  const at = (days, h) => { const d = new Date(now); d.setDate(d.getDate() + days); d.setHours(h, 0, 0, 0); return d; };
  const opts = [["hourglass_top", "In 1 Stunde", new Date(now.getTime() + 3600e3)]];
  if (at(0, 20) - now > 30 * 60e3) opts.push(["wb_twilight", "Heute Abend", at(0, 20)]);
  opts.push(["light_mode", "Morgen früh", at(1, 8)]);
  if (now.getDay() === 5 || now.getDay() === 6) opts.push(["event", "Montag früh", at(now.getDay() === 5 ? 3 : 2, 8)]);
  const nextHour = new Date(now); nextHour.setMinutes(0, 0, 0); nextHour.setHours(nextHour.getHours() + 1);
  const was = new Date(start), first = was > now ? was : nextHour;
  let sil = silent, own = null;
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet sched-sheet"><div class="sh-quick">
    <div class="sh-title"><span class="ms">schedule_send</span>${esc(title)}</div>
    <button type="button" class="sw-row" data-w="silent"><span class="ms">person_off</span><span class="it"><b>Nur, wenn ich nichts schreibe</b><small>Nicht senden, falls du bis dahin selbst in den Chat schreibst</small></span><span class="sw${sil ? " on" : ""}" aria-hidden="true"></span></button>
    ${opts.map(([ic, t, dt], i) => `<button type="button" data-w="q" data-i="${i}"><span class="ms">${ic}</span>${esc(t)}<small>${esc(fmtWhen.format(dt))}</small></button>`).join("")}
    <button type="button" data-w="custom"><span class="ms">edit_calendar</span>Datum und Uhrzeit wählen …</button>
    </div><div class="sh-own" hidden><div class="sh-title"><span class="ms">edit_calendar</span>Datum und Uhrzeit festlegen</div>
    <div class="whl-box"></div><div class="whl-sum" aria-live="polite"></div>
    <div class="sugg-btns"><button type="button" class="btn ghost" data-w="back">Zurück</button><button type="button" class="btn whl-ok" data-w="ok">Planen</button></div></div></div>`;
  const swap = (toOwn) => {   // Schnellwahl ↔ Drehräder im selben Blatt
    const sh = d.querySelector(".sheet"), q = d.querySelector(".sh-quick"), o = d.querySelector(".sh-own"), h0 = sh.offsetHeight;
    q.hidden = toOwn; o.hidden = !toOwn;
    if (toOwn && !own) whenWheels(d.querySelector(".whl-box"), first, (t) => { own = t; check(); });
    ani(sh, [{ height: `${h0}px`, overflow: "hidden" }, { height: `${sh.offsetHeight}px`, overflow: "hidden" }], 240);
    ani(toOwn ? o : q, [{ opacity: 0, transform: `translateX(${toOwn ? 32 : -32}px)` }, { opacity: 1, transform: "none" }], 240);
  };
  const check = () => {
    const ms = own.getTime() - Date.now(), far = ms > 365 * 864e5, ok = ms > 5000 && !far, s = d.querySelector(".whl-sum");
    s.textContent = ok ? `${own.toLocaleDateString("de-DE", { weekday: "long", day: "numeric", month: "long", year: "numeric" })}, ${own.toLocaleTimeString("de-DE", { hour: "2-digit", minute: "2-digit" })} Uhr` : far ? "Höchstens ein Jahr im Voraus" : "Diese Zeit ist schon vorbei";
    s.classList.toggle("bad", !ok); d.querySelector(".whl-ok").disabled = !ok;
    return ok;
  };
  d.addEventListener("click", (e) => {
    if (e.target.closest(".ctx-back")) return closeMenu();
    const b = e.target.closest("[data-w]"), w = b?.dataset.w; if (!w) return;
    if (w === "silent") { sil = !sil; d.querySelector(".sw").classList.toggle("on", sil); return; }
    if (w === "custom" || w === "back") return swap(w === "custom");
    let t;
    if (w === "q") t = opts[+b.dataset.i][2];
    else { if (!check()) return; t = own; }
    try { localStorage.setItem(SILENT_KEY, sil ? "1" : "0"); } catch { /* egal */ }
    closeMenu(); done({ at: t.toISOString(), silent: sil });
  });
  document.body.append(d);
}
async function scheduleText(w) {   // den Text im Eingabefeld für später vormerken
  const ta = $("#txt"), text = cleanLinks(ta?.value.trim() || ""); if (!text || ownChat(S.id)) return;
  const rep = S.reply;
  try {
    const x = await api(`/chats/${encodeURIComponent(S.id)}/schedule`, { method: "POST", body: JSON.stringify({ text, at: w.at, silent: w.silent, target: rep?.chat || target(), reply_to: rep ? mid(rep) : null,
      mentions: (S.ments || []).filter((m) => text.includes(`@${m.name}`)) }) });
    SCHED = [...SCHED.filter((s) => s.id !== x.id), x];
    ta.value = ""; fitTxt(ta); sendMode(); hideFix(); if ($("#mentbox")) $("#mentbox").hidden = true; S.ments = []; setReply(null); setDraft(S.id, "");
    drawMsgs({ stick: true }); drawList();
    toast(`Geplant für ${whenText(x.at)}${x.silent ? " – falls du nichts schreibst" : ""}`);
  } catch (e) { toast(`Planen ging nicht: ${e.message}`); }
}
function schedMenu(id) {   // Antippen einer geplanten Nachricht
  const x = SCHED.find((s) => s.id === id); if (!x) return;
  const pending = x.status === "pending";
  sheetPick([["now", "send", "Jetzt senden", ""], ["when", "edit_calendar", pending ? "Zeit ändern" : "Neu planen", whenText(x.at)],
    ...(pending ? [["silent", "person_off", x.silent ? "Auch senden, wenn ich schreibe" : "Nur senden, wenn ich nichts schreibe", x.silent ? "Gerade: nur wenn du nichts schreibst" : "Gerade: wird immer gesendet"]] : []),
    ["edit", "edit", "Zurück ins Eingabefeld", "Der Plan wird gelöscht, du bearbeitest den Text"], ["del", "delete", pending ? "Abbrechen" : "Verwerfen", pending ? "Wird nicht gesendet" : ""]], "", async (a) => {
    const call = (path, opt) => api(path, opt).then(() => loadSched()).catch((e) => toast(`Ging nicht: ${e.message}`));
    if (a === "now") { await call(`/scheduled/${encodeURIComponent(id)}/send`, { method: "POST" }); setTimeout(() => loadMsgs({ quiet: true }), 600); }
    else if (a === "when") pickWhen({ silent: x.silent, title: pending ? "Zeit ändern" : "Neu planen", start: x.at }, (w) => call(`/scheduled/${encodeURIComponent(id)}`, { method: "PATCH", body: JSON.stringify(w) }).then(() => toast(`Geplant für ${whenText(w.at)}`)));
    else if (a === "silent") call(`/scheduled/${encodeURIComponent(id)}`, { method: "PATCH", body: JSON.stringify({ silent: !x.silent }) });
    else if (a === "del") call(`/scheduled/${encodeURIComponent(id)}`, { method: "DELETE" });
    else if (a === "edit") {
      const ta = $("#txt");
      if (ta?.value.trim()) return toast("Das Eingabefeld ist nicht leer");
      await call(`/scheduled/${encodeURIComponent(id)}`, { method: "DELETE" });
      if (ta) { ta.value = x.text; ta.dispatchEvent(new Event("input")); ta.focus(); }
    }
  });
}
function bindSchedPress() {   // Senden-Knopf lange drücken (oder Rechtsklick) → Zeit wählen
  const sb = $("#sendBtn"); if (!sb) return;
  let t = null, fired = false;
  const can = () => !!$("#txt")?.value.trim() && !ownChat(S.id) && !S.edit;
  const stop = () => { clearTimeout(t); t = null; };
  const fire = () => { fired = true; stop(); buzz(15); pickWhen({ silent: schedSilent() }, scheduleText); };
  sb.addEventListener("pointerdown", () => { fired = false; stop(); if (can()) t = setTimeout(fire, 450); });
  for (const ev of ["pointerup", "pointerleave", "pointercancel"]) sb.addEventListener(ev, stop);
  sb.addEventListener("click", (e) => { if (fired) { e.preventDefault(); e.stopImmediatePropagation(); fired = false; } }, true);   // das Loslassen nach dem langen Drücken sendet nicht
  sb.addEventListener("contextmenu", (e) => { if (can()) { e.preventDefault(); if (!fired) fire(); } });
}

// ---------------- Anhänge senden ----------------
// ---------------- Plus-Menü: unter dem Eingabefeld eine Leiste (Galerie, Kamera, Dateien); in der Android-App darunter die letzten Fotos ----------------
// Das Plus wird zum Kreuz. Die Fotos kommen über die Brücke der App (window.IDAChatsNative.media…, Media.kt) – eine Webseite darf die Galerie nicht lesen.
// Ohne die Brücke (Browser, ältere App) gibt es nur die Leiste.
function attachMenu() { return $("#attpanel") ? closeAtt() : openAtt(); }
function closeAtt(fromHistory) {
  const was = !!$("#attpanel");
  if (was && fromHistory !== true && readAtt()) { if (history.state?.att) history.back(); else history.replaceState(history.state, "", urlFor(S.id)); }
  if (was) dockGlide(() => leave($("#attpanel"), 200));
  attIO?.disconnect(); attQ.length = 0; NFILE.clear();
  const b = $("#attachBtn");
  if (b) { b.classList.remove("open"); const i = b.querySelector(".ms"); if (i) i.textContent = "add"; b.setAttribute("aria-label", "Anhängen"); }
}
function openAtt() {
  closeMenu();
  const dock = $("#dock"), b = $("#attachBtn"); if (!dock || !b) return;
  $("#txt")?.blur();
  const native = !!NATIVE?.mediaList;
  const p = document.createElement("div"); p.className = "attpanel"; p.id = "attpanel";
  p.innerHTML = `<div class="attchips">
    <button type="button" class="attchip" data-p="media"><span class="ms" style="color:var(--ev-violet, #c6a0ff)">photo_library</span>Galerie</button>
    <button type="button" class="attchip" data-p="camera"><span class="ms" style="color:var(--ev-pink, #ff9ecf)">photo_camera</span>Kamera</button>
    <button type="button" class="attchip" data-p="file"><span class="ms" style="color:var(--ev-blue, #8ab4ff)">folder_open</span>Dateien</button>
    ${ownChat(S.id) ? "" : '<button type="button" class="attchip" data-p="sticker"><span class="ms" style="color:var(--ev-yellow, #ffd479)">sentiment_satisfied</span>Sticker</button>'}</div>${native ? '<div class="attgrid" id="attgrid"></div>' : ""}`;
  dockGlide(() => dock.append(p));
  if (!readAtt() && S.id) pushView({ ...(history.state || {}), att: true }, "", `${urlFor(S.id)}/anhang`);
  b.classList.add("open"); b.querySelector(".ms").textContent = "close"; b.setAttribute("aria-label", "Schließen");
  $("#txt")?.addEventListener("focus", closeAtt, { once: true });   // wer zu tippen anfängt, braucht das Menü nicht mehr
  p.addEventListener("click", (e) => {
    if (e.target.closest("#stkgrid")) return;   // die Sticker-Ansicht hat eigene Klicks
    const t = e.target.closest("[data-p], [data-id]"); if (!t) return;
    if (t.dataset.id) { if (performance.now() - attHeld < 700) return; return pickNative(t); }   // antippen: in die Ablage (nochmal: wieder raus)
    const k = t.dataset.p;
    if (k === "allow") return attAllow();
    if (k === "sticker") return stkPanel(t);
    const inp = document.createElement("input");
    inp.type = "file"; inp.multiple = k !== "camera";
    if (k === "media") inp.accept = "image/*,video/*";
    if (k === "camera") { inp.accept = "image/*"; inp.capture = "environment"; }
    inp.onchange = () => { if (inp.files.length) pickFiles([...inp.files]); };
    inp.click();
  });
  if (native) {
    attGrid();
    // lange drücken (am PC Rechtsklick): erst groß ansehen, mit „Hinzufügen“
    let tm = 0;
    const stop = () => clearTimeout(tm);
    p.addEventListener("pointerdown", (e) => { const t = e.target.closest(".atile[data-id]"); if (!t || e.button) return; stop();
      tm = setTimeout(() => { attHeld = performance.now(); buzz(15); pickNative(t, { peek: true }); }, 450); });
    for (const ev of ["pointerup", "pointercancel"]) p.addEventListener(ev, stop);
    p.addEventListener("scroll", stop, true);
    p.addEventListener("contextmenu", (e) => { const t = e.target.closest(".atile[data-id]"); if (!t) return; e.preventDefault(); stop(); attHeld = performance.now(); pickNative(t, { peek: true }); });
  }
}
let attHeld = 0;   // Zeitpunkt des letzten langen Drückens: das Loslassen danach legt nichts in die Ablage
let attIO = null; const attQ = []; let attBusy = false;
function attGrid() {
  const g = $("#attgrid"); if (!g || !NATIVE?.mediaList) return;
  if (NATIVE.mediaState() !== "yes") {   // noch keine Erlaubnis: einmal fragen
    g.classList.add("ask");
    g.innerHTML = '<div class="attask"><span class="ms">photo_library</span><b>Deine letzten Fotos hier zeigen</b><small>Dafür braucht die App Zugriff auf deine Fotos und Videos.</small><button type="button" class="chip" data-p="allow">Zugriff erlauben</button></div>';
    return;
  }
  g.classList.remove("ask");
  let list = []; try { list = JSON.parse(NATIVE.mediaList(60) || "[]"); } catch { /* dann leer */ }
  g.innerHTML = '<button type="button" class="atile cam" data-p="camera" aria-label="Foto aufnehmen"><span class="ms">photo_camera</span></button>'
    + list.map((x) => `<button type="button" class="atile" data-id="${esc(x.id)}" data-v="${x.video ? 1 : 0}" aria-label="${x.video ? "Video" : "Foto"} auswählen – gedrückt halten: ansehen"><img alt="" hidden><span class="asel" aria-hidden="true"></span>${x.video ? `<span class="dur"><span class="ms">play_arrow</span>${x.dur ? mmss(x.dur) : ""}</span>` : ""}</button>`).join("");
  attIO?.disconnect();
  attIO = new IntersectionObserver((es) => { for (const e of es) if (e.isIntersecting) { attIO.unobserve(e.target); attQ.push(e.target); } attPump(); }, { root: g, rootMargin: "240px" });
  g.querySelectorAll(".atile[data-id]").forEach((t) => attIO.observe(t));
  attMark();
}
document.addEventListener("visibilitychange", () => { if (!document.hidden && $("#attgrid") && !$("#attgrid").classList.contains("ask")) { NFILE.clear(); attGrid(); } });   // zurück in der App (z. B. neues Foto gemacht): Galerie frisch
function attPump() {   // Vorschaubilder nacheinander holen, damit die Oberfläche flüssig bleibt
  if (attBusy) return; attBusy = true;
  const step = () => {
    const t = attQ.shift();
    if (!t) { attBusy = false; return; }
    if (t.isConnected) {
      try { const s = NATIVE.mediaThumb(t.dataset.id, t.dataset.v === "1"), im = t.querySelector("img"); if (s && im) { im.src = `data:image/jpeg;base64,${s}`; im.hidden = false; } }
      catch { /* Kachel bleibt leer */ }
    }
    setTimeout(step, 0);
  };
  step();
}
function attAllow() {
  NATIVE.mediaAsk();
  let n = 0;
  const t = setInterval(() => {   // die Erlaubnis kommt nicht als Ereignis zurück: ein paar Sekunden nachfragen
    if (!$("#attpanel") || ++n > 75) return clearInterval(t);
    if (NATIVE.mediaState() === "yes") { clearInterval(t); attGrid(); }
  }, 800);
}
const NFILE = new Map();   // Galerie-Dateien, die schon geholt sind (Vorschau und Ablage brauchen dieselbe)
async function nativeFile(id, video) {   // Foto/Video aus der Galerie der App holen (in Stücken über die Brücke)
  const k = `${video ? "v" : "i"}${id}`;
  if (NFILE.has(k)) return NFILE.get(k);
  const info = JSON.parse(NATIVE.mediaInfo(id, video) || "{}");
  if (!info.size) throw new Error("leer");
  if (info.size > MAX_UP) throw new Error(`${info.name || "Datei"} zu groß (höchstens 95 MB)`);
  const parts = [], CH = 1048576;
  for (let off = 0, i = 0; off < info.size; off += CH, i++) {
    const b64 = NATIVE.mediaChunk(id, video, off, Math.min(CH, info.size - off));
    if (!b64) throw new Error("abgebrochen");
    const bin = atob(b64), u = new Uint8Array(bin.length);
    for (let j = 0; j < bin.length; j++) u[j] = bin.charCodeAt(j);
    parts.push(u);
    if (i % 4 === 3) await new Promise((r) => setTimeout(r));   // bei Videos zwischendurch Luft für die Oberfläche
  }
  const f = new File(parts, info.name || "datei", { type: info.mime || "" });
  NFILE.set(k, f);
  return f;
}
async function pickNative(t, { peek = false } = {}) {   // antippen: in die Ablage (nochmal: wieder raus); lange drücken: erst groß ansehen
  const key = `n${t.dataset.v === "1" ? "v" : "i"}${t.dataset.id}`;
  if (!peek && TRAY.some((x) => x.key === key)) return trayRemove(key);
  if (t.classList.contains("busy")) return;
  t.classList.add("busy");
  try {
    const f = await nativeFile(t.dataset.id, t.dataset.v === "1");
    if (peek) trayPeek([{ file: f, key }], 0, { pick: true });
    else trayAdd([f], key);
  } catch (e) { toast(/zu groß/.test(e.message) ? e.message : "Das ließ sich nicht aus der Galerie lesen"); }
  finally { t.classList.remove("busy"); }
}
function attMark() {   // in der Galerie zeigen, was schon in der Ablage liegt (mit Nummer)
  for (const t of document.querySelectorAll("#attgrid .atile[data-id]")) {
    const i = TRAY.findIndex((x) => x.key === `n${t.dataset.v === "1" ? "v" : "i"}${t.dataset.id}`);
    t.classList.toggle("sel", i >= 0);
    const c = t.querySelector(".asel"); if (c) c.textContent = i >= 0 ? String(i + 1) : "";
  }
}
// ---------------- Ablage im Eingabefeld (wie Beeper): ausgewählte Fotos/Dateien als kleine Kacheln über dem Text, ✕ nimmt sie raus,
// antippen zeigt sie groß; Senden schickt alle auf einmal (der Text geht mit dem ersten mit) ----------------
function trayAdd(files, key = "") {
  files = files.filter((f) => f.size > 0);
  const big = files.filter((f) => f.size > MAX_UP);
  if (big.length) toast(`${big.length > 1 ? "Dateien" : big[0].name} zu groß (höchstens 95 MB)`);
  files = files.filter((f) => f.size <= MAX_UP);
  const room = 10 - TRAY.length;
  if (files.length > room) toast("Höchstens 10 Anhänge auf einmal");
  for (const f of files.slice(0, Math.max(0, room))) {
    if (key && TRAY.some((x) => x.key === key)) continue;
    TRAY.push({ file: f, key: key || `f${Date.now()}${Math.random()}`, url: /^(image|video)\//.test(f.type) ? URL.createObjectURL(f) : "" });
  }
  trayDraw();
}
function trayRemove(key) {
  const i = TRAY.findIndex((x) => x.key === key); if (i < 0) return;
  const [x] = TRAY.splice(i, 1); if (x.url) setTimeout(() => URL.revokeObjectURL(x.url), 1000);
  trayDraw();
}
function trayClear() { for (const x of TRAY.splice(0)) if (x.url) URL.revokeObjectURL(x.url); trayDraw(); }
function trayDraw() {
  const t = $("#tray");
  if (t) {
    const keep = new Map([...t.querySelectorAll(".tthumb")].map((el) => [el.dataset.k, el]));   // Vorschaubilder nicht neu laden
    t.hidden = !TRAY.length;
    t.replaceChildren(...TRAY.map((x) => {
      let el = keep.get(x.key);
      if (!el) {
        el = document.createElement("div"); el.className = "tthumb"; el.dataset.k = x.key;
        const ty = x.file.type || "";
        el.innerHTML = `<button type="button" class="tview" data-t="view" aria-label="Ansehen">${ty.startsWith("image/") ? `<img alt="" src="${x.url}">`
          : ty.startsWith("video/") ? `<video src="${x.url}#t=0.1" muted playsinline preload="metadata"></video><span class="ms tplay">play_arrow</span>`
          : `<span class="ms">description</span><small>${esc(x.file.name)}</small>`}</button><button type="button" class="trx" data-t="del" aria-label="Entfernen"><span class="ms">close</span></button>`;
      }
      return el;
    }));
    $("#form")?.classList.toggle("hastray", TRAY.length > 0);
  }
  metaDraw(); attMark(); sendMode();
}
function metaDraw() {   // nur sichtbar, wenn ein Foto in der Ablage liegt
  const b = $("#metaBtn"); if (!b) return;
  const img = TRAY.some((x) => /^image\/(jpeg|png|webp)$/.test(x.file.type || ""));
  if (!img) KEEP_META = false;
  b.hidden = !img || ownChat(S.id);
  b.classList.toggle("keep", KEEP_META);
  b.innerHTML = `<span class="ms">${KEEP_META ? "location_on" : "location_off"}</span>`;
  const t = KEEP_META ? "Metadaten bleiben drin (Standort, Kamera, Zeit) – tippen zum Entfernen" : "Standort & Kamera-Daten werden entfernt – tippen, um sie mitzuschicken";
  b.title = t; b.setAttribute("aria-label", t); b.setAttribute("aria-pressed", String(KEEP_META));
}
function trayBind() {
  $("#metaBtn")?.addEventListener("click", () => { KEEP_META = !KEEP_META; buzz(10); metaDraw(); toast(KEEP_META ? "Fotos gehen mit Standort & Kamera-Daten raus" : "Standort & Kamera-Daten werden entfernt"); });
  $("#tray")?.addEventListener("click", (e) => {
    const b = e.target.closest("[data-t]"); if (!b) return;
    const k = b.closest(".tthumb")?.dataset.k;
    if (b.dataset.t === "del") return trayRemove(k);
    trayPeek(TRAY, Math.max(0, TRAY.findIndex((x) => x.key === k)));
  });
}
function trayPeek(list, i, { pick = false } = {}) {   // groß ansehen: Ablage (mit Entfernen, wischen/Pfeile) oder ein Galeriebild (mit Hinzufügen)
  document.querySelector(".tpeek")?.remove();
  const own = list.map((x) => x.url ? null : (/^(image|video)\//.test(x.file.type) ? URL.createObjectURL(x.file) : ""));
  const src = (j) => list[j].url || own[j];
  const d = document.createElement("div"); d.className = "ctx tpeek";
  const draw = () => {
    const x = list[i], ty = x.file.type || "", inTray = TRAY.some((y) => y.key === x.key);
    d.innerHTML = `<div class="ctx-back"></div><div class="preview">
      <div class="ptop"><button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button><b>${pick ? "Vorschau" : `${i + 1} von ${list.length}`}</b></div>
      <div class="pitems">${ty.startsWith("image/") ? `<img src="${src(i)}" alt="">` : ty.startsWith("video/") ? `<video src="${src(i)}" controls autoplay playsinline></video>`
        : `<div class="pfile"><span class="ms">description</span><b>${esc(x.file.name)}</b><small>${size(x.file.size)}</small></div>`}</div>
      <div class="tpbar">${list.length > 1 ? `<button class="icon-btn" data-x="prev" aria-label="Zurück" ${i ? "" : "disabled"}><span class="ms">chevron_left</span></button>` : ""}
        ${pick && !inTray ? '<button class="tpbtn on" data-x="add"><span class="ms">add</span>Hinzufügen</button>' : `<button class="tpbtn" data-x="del"><span class="ms">delete</span>Entfernen</button>`}
        ${list.length > 1 ? `<button class="icon-btn" data-x="next" aria-label="Weiter" ${i < list.length - 1 ? "" : "disabled"}><span class="ms">chevron_right</span></button>` : ""}</div></div>`;
  };
  const close = (fromHistory) => { if (fromHistory !== true) ovClosed(); own.forEach((u) => u && URL.revokeObjectURL(u)); d.remove(); };
  d.addEventListener("click", (e) => {
    const a = e.target.closest("[data-x]")?.dataset.x;
    if (a === "close" || e.target.classList.contains("ctx-back")) return close();
    const step = (n) => { i += n; draw(); ani(d.querySelector(".pitems"), [{ opacity: 0, transform: `translateX(${n * 32}px)` }, { opacity: 1, transform: "none" }]); };
    if (a === "prev" && i > 0) return step(-1);
    if (a === "next" && i < list.length - 1) return step(1);
    if (a === "add") { trayAdd([list[i].file], list[i].key); return close(); }
    if (a === "del") { trayRemove(list[i].key); if (pick || !TRAY.length) return close(); list = TRAY; i = Math.min(i, list.length - 1); return draw(); }
  });
  let x0 = null;   // wischen blättert
  d.addEventListener("touchstart", (e) => { x0 = e.touches.length === 1 ? e.touches[0].clientX : null; }, { passive: true });
  d.addEventListener("touchend", (e) => { if (x0 === null) return; const dx = e.changedTouches[0].clientX - x0; x0 = null;
    if (Math.abs(dx) > 60) { const j = i + (dx < 0 ? 1 : -1); if (j >= 0 && j < list.length) { i = j; draw(); } } });
  draw();
  document.body.append(d);
  ovOpen("bild", () => close(true));
}
function sendTray() {
  const keepMeta = KEEP_META; KEEP_META = false;
  const ta = $("#txt"), text = cleanLinks(ta?.value.trim() || ""), files = TRAY.splice(0).map((x) => { if (x.url) setTimeout(() => URL.revokeObjectURL(x.url), 1000); return x.file; });
  trayDraw(); closeAtt();
  if (ta) { ta.value = ""; fitTxt(ta); sendMode(); setDraft(S.id, ""); }
  const runs = files.map((f, i) => prepFile(f, { text: i === 0 ? text : "", keepMeta }));   // alle gleich als wartend zeigen, dann nacheinander hochladen
  runs.reduce((p, r) => p.then(r), Promise.resolve());
}
// ---------------- Sticker-Favoriten: lange auf einen Sticker drücken → „Zu Sticker-Favoriten“; im Plus-Menü unter „Sticker“ alle Favoriten ----------------
// Die Datei liegt im Dienst (Volume), der Favorit bleibt also, auch wenn die Nachricht weg ist. Gesendet wird als echter Sticker (Beeper-Typ „sticker“).
const STK = { items: null, ids: new Set(), busy: null, hashes: new Map(), checking: new Map(), edit: false, held: 0 };
const stkFile = (m) => (m && !m.pending && !m.deleted ? m.files.find((f) => f.kind === "image" && f.sticker && f.src) : null) || null;
const stkSync = (items) => { STK.items = items || []; STK.ids = new Set(STK.items.map((x) => x.id)); return STK.items; };
function stkFavId(f) {
  if (!f?.src || !STK.items) return null;
  const bySrc = STK.items.find((x) => x.src === f.src);
  if (bySrc) return bySrc.id;
  const h = f.hash || STK.hashes.get(f.src);
  return h && STK.ids.has(h) ? h : null;
}
const stkHas = (f) => !!stkFavId(f);
const stkKnows = (f) => !!STK.items && (stkHas(f) || !f?.src || !!f.hash || STK.hashes.has(f.src));
function stkLoad(force = false) {
  if (STK.items && !force) return Promise.resolve(STK.items);
  if (!force && STK.busy) return STK.busy;
  return STK.busy = api("/stickers").then((d) => stkSync(d.items)).catch(() => STK.items || stkSync([])).finally(() => { STK.busy = null; });
}
function stkCheck(f) {
  if (!f?.src) return Promise.resolve(null);
  if (f.hash) { STK.hashes.set(f.src, f.hash); return Promise.resolve(f.hash); }
  if (STK.hashes.has(f.src)) return Promise.resolve(STK.hashes.get(f.src));
  const bySrc = STK.items?.find((x) => x.src === f.src);
  if (bySrc) { STK.hashes.set(f.src, bySrc.id); return Promise.resolve(bySrc.id); }
  if (STK.checking.has(f.src)) return STK.checking.get(f.src);
  const p = api(`/stickers/check?src=${encodeURIComponent(f.src)}${f.mime ? `&mime=${encodeURIComponent(f.mime)}` : ""}`)
    .then((d) => {
      const id = d?.id || null;
      STK.hashes.set(f.src, id);
      if (d?.favorite && id && STK.items && !STK.ids.has(id)) stkSync([{ id, ct: f.mime || "image/webp", src: f.src }, ...STK.items]);
      return id;
    })
    .catch(() => null)
    .finally(() => STK.checking.delete(f.src));
  STK.checking.set(f.src, p);
  return p;
}
async function stkAdd(f) {
  if (!f) return;
  try {
    const had = stkFavId(f);
    const d = await api("/stickers", { method: "POST", body: JSON.stringify({ src: f.src, mime: f.mime || "" }) });
    if (d?.id) STK.hashes.set(f.src, d.id);
    await stkLoad(true);
    if (d?.id && !STK.ids.has(d.id)) stkSync([{ id: d.id, ct: f.mime || "", src: f.src }, ...STK.items]);
    toast(had || d?.already ? "Schon in den Sticker-Favoriten" : "Zu den Sticker-Favoriten hinzugefügt");
    stkDraw();
  } catch (e) { toast(`Ging nicht: ${e.message}`); }
}
async function stkRemove(sid) {
  if (!sid) return;
  try {
    await api(`/stickers/${sid}`, { method: "DELETE" });
    stkSync((STK.items || []).filter((x) => x.id !== sid));
    toast("Aus den Sticker-Favoriten entfernt");
    stkDraw();
  } catch (e) { toast(`Ging nicht: ${e.message}`); }
}
async function stkSend(sid) {
  const it = STK.items?.find((x) => x.id === sid); if (!it || !S.id || ownChat(S.id)) return;
  closeAtt();
  try {
    const r = await fetch(`${API}/stickers/${sid}`, { credentials: "same-origin" });
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    const b = await r.blob(), type = b.type || it.ct || "image/webp";
    sendFile(new File([b], `sticker.${(type.split("/")[1] || "webp").replace("jpeg", "jpg")}`, { type }), { sticker: true });   // wie ein Foto: wartend, mit Rückgängig
  } catch (e) { toast(`Sticker ließ sich nicht senden: ${e.message}`); }
}
function stkPanel(chip) {   // Sticker-Chip im Plus-Menü: statt der Fotos die Favoriten zeigen (nochmal antippen = wieder weg)
  const p = $("#attpanel"); if (!p) return;
  const on = !chip.classList.contains("on");
  chip.classList.toggle("on", on);
  $("#stkgrid")?.remove();
  const ag = $("#attgrid"); if (ag) ag.hidden = on;
  if (!on) return;
  STK.edit = false;
  const g = document.createElement("div"); g.className = "stkgrid"; g.id = "stkgrid";
  p.append(g);
  stkDraw();
  stkLoad(true).then(stkDraw);
  g.addEventListener("click", (e) => {
    if (e.target.closest("[data-s=edit]")) { STK.edit = !STK.edit; return stkDraw(); }
    const t = e.target.closest(".stile"); if (!t) return;
    if (performance.now() - STK.held < 700) return;   // das Loslassen nach langem Drücken sendet oder entfernt nichts
    if (STK.edit) return stkRemove(t.dataset.sid);
    stkSend(t.dataset.sid);
  });
  // gedrückt halten (am PC Rechtsklick): Bearbeiten an, dann entfernt ein Klick den Sticker
  let tm = 0;
  g.addEventListener("pointerdown", (e) => { const t = e.target.closest(".stile"); if (!t || e.button) return; clearTimeout(tm); tm = setTimeout(() => { STK.held = performance.now(); buzz(15); STK.edit = true; stkDraw(); }, 450); });
  for (const ev of ["pointerup", "pointercancel", "pointerleave"]) g.addEventListener(ev, () => clearTimeout(tm));
  g.addEventListener("contextmenu", (e) => { if (!e.target.closest(".stile")) return; e.preventDefault(); clearTimeout(tm); STK.edit = true; stkDraw(); });
}
function stkDraw() {
  const g = $("#stkgrid"); if (!g) return;
  const items = STK.items;
  const head = `<div class="stkhead"><b>Sticker-Favoriten</b>${items?.length ? `<button type="button" class="stkedit${STK.edit ? " on" : ""}" data-s="edit"><span class="ms">${STK.edit ? "check" : "edit"}</span>${STK.edit ? "Fertig" : "Bearbeiten"}</button>` : ""}</div>`;
  if (!items) { g.innerHTML = `${head}<div class="stknone"><span class="ms spin">progress_activity</span></div>`; return; }
  if (!items.length) { g.innerHTML = `${head}<div class="stknone"><span class="ms">sentiment_satisfied</span><b>Noch keine Lieblings-Sticker</b><small>Halte im Chat einen Sticker gedrückt (am PC Rechtsklick) oder öffne ihn bzw. ein Bild groß und tippe auf das Herz.</small></div>`; return; }
  const keep = new Map([...g.querySelectorAll(".stile")].map((t) => [t.dataset.sid, t.querySelector("img")]));   // Bilder nicht neu laden
  g.innerHTML = `${head}<div class="stkitems ${STK.edit ? "edit" : ""}">${items.map((x) => `<button type="button" class="stile" data-sid="${esc(x.id)}" aria-label="${STK.edit ? "Sticker entfernen" : "Sticker senden"}" title="${STK.edit ? "Entfernen" : "Senden"}"><img alt="" loading="lazy" draggable="false" src="${API}/stickers/${esc(x.id)}">${STK.edit ? '<span class="ms stkx">close</span>' : ""}</button>`).join("")}</div>`;
  for (const t of g.querySelectorAll(".stile")) { const im = keep.get(t.dataset.sid); if (im) t.querySelector("img").replaceWith(im); }
}
setTimeout(() => stkLoad(), 1500);   // einmal vorab: dann weiß das Menü gleich, ob ein Sticker schon Favorit ist
const MAX_UP = 95 * 1024 * 1024;
function pickFiles(files) {   // Galerie/Dateien/Einfügen/Ziehen: alles landet in der Ablage im Eingabefeld
  if (!$("#tray")) return;
  trayAdd(files);
}
const size = (n) => (n > 1048576 ? `${(n / 1048576).toFixed(1).replace(".", ",")} MB` : `${Math.max(1, Math.round(n / 1024))} KB`);
function kindOf(t) { return t.startsWith("image/") ? "image" : t.startsWith("video/") ? "video" : t.startsWith("audio/") ? "audio" : "file"; }
const sendFile = (file, o) => prepFile(file, o)();
function prepFile(file, { text = "", voice = false, duration = 0, sticker = false, keepMeta = false } = {}) {   // zeigt die Datei sofort als wartend; der Rückgabewert lädt hoch
  const id = S.id, rep = S.reply; setReply(null);
  const local = URL.createObjectURL(file);
  const tmp = { id: `tmp${Date.now()}${Math.random()}`, text, reply_to: rep?.id || null, reactions: [], mine: true, pending: true, pendingFile: true, at: new Date().toISOString(),
    type: voice ? "VOICE" : "MEDIA", sender: "", progress: 0, files: [{ local, kind: voice ? "audio" : kindOf(file.type), mime: file.type, name: file.name, size: file.size, duration, sticker }], known: knownNow() };
  const to = rep?.chat || target(), go = hold(tmp, id, Promise.resolve(), () => URL.revokeObjectURL(local));
  S.msgs.push(tmp); drawMsgs({ stick: true });
  return () => go.then((ok) => { if (voice) recLog("rec-warten-fertig", { ok, to, cancelled: !!tmp.cancelled }); return ok && upload(file, { text, voice, duration, sticker, keepMeta, id, rep, to, local, tmp }); },
    (e) => { if (voice) recLog("rec-warten-fehler", { e: String(e?.message || e) }); });
}
function upload(file, { text, voice, duration, sticker, keepMeta, id, rep, to, local, tmp }) {
  const fd = new FormData();
  fd.append("file", file, file.name || (voice ? "Sprachnachricht.webm" : "datei"));
  if (text) fd.append("text", text);
  if (rep?.id) fd.append("reply_to", mid(rep));
  if (voice) { fd.append("voice", "true"); fd.append("duration", String(duration)); }
  if (sticker) fd.append("sticker", "true");
  if (keepMeta) fd.append("keep_meta", "true");   // sonst nimmt der Server Standort, Kamera usw. aus dem Foto
  return new Promise((ok) => {   // XHR statt fetch: so gibt es einen Fortschrittsbalken
    const x = new XMLHttpRequest();
    // auch beim Hochladen lässt sie sich noch abbrechen – bis die Datei ganz beim Server ist
    tmp.abort = () => { tmp.abort = null; tmp.cancelled = true; x.abort(); unhold(tmp); S.msgs = S.msgs.filter((m) => m !== tmp); URL.revokeObjectURL(local); if (id === S.id) drawMsgs(); ok(); };
    tmp.holdAt = Date.now() - HOLD; if (id === S.id) drawMsgs();   // Knopf bleibt (ohne ablaufenden Strich), bis hochgeladen ist
    x.upload.onload = () => { tmp.fly = true; if (tmp.abort) { tmp.abort = null; if (id === S.id) drawMsgs(); } };
    x.open("POST", `${API}/chats/${encodeURIComponent(to)}/upload`);
    x.upload.onprogress = (e) => { if (e.lengthComputable) { tmp.progress = e.loaded / e.total; const bar = document.querySelector(`#m-${CSS.escape(tmp.id)} .prog i`); if (bar) bar.style.width = `${Math.round(tmp.progress * 100)}%`; } };
    x.onload = () => {
      if (x.status >= 200 && x.status < 300) {
        if (voice) recLog("rec-upload-ok", { status: x.status });
        if (voice) {   // die wartende Blase spielt ab jetzt die gefilterte Fassung (wie beim Empfänger) statt der rohen Aufnahme
          try {
            const pre = JSON.parse(x.responseText).preview, f = tmp.files?.[0];
            if (pre && f) { delete f.local; f.src = pre; f.mime = "audio/ogg"; if (id === S.id) drawMsgs(); }
          } catch { /* dann bleibt es bei der Aufnahme, bis die echte Nachricht da ist */ }
        }
        sentNow(tmp);
        STATS.delete(id); STATS.delete(to); STATS_OVERVIEW = null;
        setTimeout(() => loadMsgs({ quiet: true }), 1500); setTimeout(() => loadMsgs({ quiet: true }), 5000);
        loadChats({ quiet: true });
      } else {
        let msg = `Fehler ${x.status}`; try { msg = JSON.parse(x.responseText).detail || msg; } catch {}
        if (voice) recLog("rec-upload-antwort", { status: x.status, msg: String(msg).slice(0, 200), body: String(x.responseText || "").slice(0, 120) });
        fail(msg);
      }
      ok();
    };
    x.onerror = () => { if (voice) recLog("rec-upload-fehler", { size: file.size }); fail("Keine Verbindung"); ok(); };
    if (voice) recLog("rec-upload-start", { size: file.size, type: file.type, to });
    x.send(fd);
    function fail(msg) {
      if (tmp.landed) return;
      tmp.fly = false;
      tmp.upfail = { msg, retry: () => upload(file, { text, voice, duration, sticker, keepMeta, id, rep, to, local, tmp }), drop: () => URL.revokeObjectURL(local) };
      sendFail(tmp, msg);
    }
  });
}

// ---------------- Sprachnachricht aufnehmen ----------------
const R = { rec: null, chunks: [], start: 0, paused: 0, pauseAt: 0, t: 0, stream: null, ana: null, ctx: null, levels: [] };
function recMime() {
  for (const t of ["audio/ogg;codecs=opus", "audio/webm;codecs=opus", "audio/mp4", "audio/webm"]) if (window.MediaRecorder?.isTypeSupported?.(t)) return t;
  return "";
}
// Schritte der Aufnahme ins Server-Log (api.py /clientlog): so sieht man, woran es am Handy hängt
const recLog = diag;
let jsErrs = 0;   // JavaScript-Fehler der App mitloggen (höchstens 20 je Sitzung)
window.addEventListener("error", (e) => { if (e.message && jsErrs++ < 20) recLog("js-fehler", { m: String(e.message).slice(0, 200), at: `${e.filename || ""}:${e.lineno}:${e.colno}` }); });
window.addEventListener("unhandledrejection", (e) => { if (jsErrs++ < 20) recLog("js-promise", { m: String(e.reason?.stack || e.reason).slice(0, 300) }); });
let recBusy = false;
async function startRec() {
  // Hängt noch eine alte Aufnahme (Recorder vom System beendet, Leiste weg), wird sie verworfen. Vorher kam man hier nie weiter,
  // und das Mikrofon reagierte bis zum Neuladen der App gar nicht mehr.
  if (R.rec && (R.rec.state === "inactive" || !$("#recbar") || $("#recbar").hidden)) discardRec();
  if (R.rec || recBusy) return;
  if (!navigator.mediaDevices?.getUserMedia || !window.MediaRecorder) return toast("Aufnehmen geht hier nicht");
  recBusy = true;
  try {
    try {
      // Echounterdrückung aus: beim Aufnehmen läuft nichts, und sie macht die Stimme dumpf und blechern. Rauschfilter und Pegel bleiben.
      R.stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, sampleRate: 48000, echoCancellation: false, noiseSuppression: true, autoGainControl: true } });
    } catch (e) {
      try { R.stream = await navigator.mediaDevices.getUserMedia({ audio: true }); }   // manche WebViews mögen die Wünsche oben nicht
      catch (e2) { recLog("rec-mic-fehler", { e: String(e?.name), e2: String(e2?.name) }); return toast(micError(e2 || e)); }
    }
    const mime = recMime();
    try { R.rec = new MediaRecorder(R.stream, mime ? { mimeType: mime, audioBitsPerSecond: 128000 } : undefined); }
    catch { try { R.rec = new MediaRecorder(R.stream); } catch (e) { R.stream.getTracks().forEach((t) => t.stop()); R.stream = null; R.rec = null; return toast(`Aufnehmen geht nicht (${e?.name || "Fehler"})`); } }
  } finally { recBusy = false; }
  R.chunks = []; R.levels = []; R.start = Date.now(); R.paused = 0; R.pauseAt = 0;
  R.rec.ondataavailable = (e) => e.data.size && R.chunks.push(e.data);
  R.rec.onerror = (e) => { recLog("rec-fehler", { e: String(e?.error?.name || e?.type) }); toast("Aufnahme abgebrochen"); discardRec(); };
  try { R.rec.start(250); } catch (e) { recLog("rec-start-fehler", { e: String(e?.name), mime }); toast(`Aufnehmen geht nicht (${e?.name || "Fehler"})`); return discardRec(); }
  recLog("rec-start", { mime: R.rec.mimeType || mime, state: R.rec.state });
  try {
    R.ctx = new (window.AudioContext || window.webkitAudioContext)();
    R.ana = R.ctx.createAnalyser(); R.ana.fftSize = 512;
    R.ctx.createMediaStreamSource(R.stream).connect(R.ana);
  } catch { R.ana = null; }
  $("#form").hidden = true; $("#recbar").hidden = false; $("#recwave").innerHTML = "";
  buzz(25);
  const buf = new Uint8Array(256);
  R.t = setInterval(() => {
    if (!R.rec) return;
    const el = recElapsed();
    $("#rectime").textContent = mmss(el);
    if (R.rec.state !== "recording") return;
    let lvl = 0.15;
    if (R.ana) { R.ana.getByteTimeDomainData(buf); let sum = 0; for (const v of buf) sum += (v - 128) ** 2; lvl = Math.min(1, Math.sqrt(sum / buf.length) / 40 + 0.08); }
    R.levels.push(lvl);
    const w = $("#recwave"), n = Math.max(10, Math.floor(w.clientWidth / 5));
    w.innerHTML = R.levels.slice(-n).map((l) => `<i style="height:${Math.round(l * 100)}%"></i>`).join("");
    if (el > 15 * 60) recAction("send");   // höchstens 15 Minuten
  }, 100);
}
function micError(e) {
  const n = e?.name || "";
  if (n === "NotAllowedError" || n === "SecurityError") return window.IDAChatsNative ? "Mikrofon nicht erlaubt – in den Android-Einstellungen bei IDA Chats unter Berechtigungen erlauben" : "Mikrofon nicht erlaubt – in den Browser-Einstellungen erlauben";
  if (n === "NotFoundError") return "Kein Mikrofon gefunden";
  if (n === "NotReadableError" || n === "AbortError") return "Mikrofon ist gerade belegt (Anruf oder andere App?)";
  return `Kein Zugriff aufs Mikrofon (${n || "Fehler"})`;
}
function discardRec() {   // Aufnahme ohne Senden verwerfen und Mikrofon freigeben
  const r = R.rec; R.rec = null;
  if (r) { r.onstop = null; r.onerror = null; r.ondataavailable = null; try { if (r.state !== "inactive") r.stop(); } catch { /* egal */ } }
  R.chunks = []; stopRec(); R.stream = null; R.ctx = null; R.ana = null;
  document.getElementById("recbar")?.classList.remove("paused");
  const pb = document.querySelector('[data-rec="pause"] .ms'); if (pb) pb.textContent = "pause";
}
const recElapsed = () => (((R.pauseAt || Date.now()) - R.start - R.paused) / 1000);
function stopRec() {
  clearInterval(R.t);
  R.stream?.getTracks().forEach((t) => t.stop());
  R.ctx?.close().catch(() => {});
  const f = $("#form"), b = $("#recbar"); if (f?.hidden) { f.hidden = false; ani(f, [{ opacity: 0 }, { opacity: 1 }], 180); } if (b) b.hidden = true;
}
// Pausierte Aufnahme anhören: der Server filtert wie beim Senden, damit man genau das hört, was ankommt (lokal als Ersatz).
async function recListen() {
  const r = R.rec; if (!r) return;
  const btn = document.querySelector('[data-rec="listen"] .ms');
  if (R.pre) { R.pre.pause(); R.pre = null; if (btn) btn.textContent = "play_arrow"; return; }
  if (r.state === "recording") return;
  try { r.requestData(); } catch {}
  await new Promise((ok) => setTimeout(ok, 120));
  const type = (r.mimeType || "audio/webm").split(";")[0];
  const blob = new Blob(R.chunks.slice(), { type });
  if (!blob.size) return toast("Noch nichts aufgenommen");
  let url = "";
  if (btn) btn.textContent = "hourglass_empty";
  try {
    const fd = new FormData(); fd.append("file", blob, "Vorschau");
    const res = await fetch(`${API}/voice/preview`, { method: "POST", credentials: "same-origin", body: fd });
    if (!res.ok) throw new Error(res.status);
    url = URL.createObjectURL(await res.blob());
  } catch { url = URL.createObjectURL(blob); }
  const a = new Audio(url); R.pre = a;
  const end = () => { if (R.pre === a) R.pre = null; if (btn) btn.textContent = "play_arrow"; URL.revokeObjectURL(url); };
  a.onended = end; a.onerror = end;
  if (btn) btn.textContent = "stop";
  a.play().catch(end);
}
function recAction(a) {
  if (a === "listen") return recListen();
  const r = R.rec; if (!r) return;
  if (R.pre && a !== "pause") { R.pre.pause(); R.pre = null; }
  if (a === "pause") {
    const btn = document.querySelector('[data-rec="pause"] .ms');
    if (r.state === "recording") { r.pause(); R.pauseAt = Date.now(); btn.textContent = "mic"; document.getElementById("recbar").classList.add("paused"); }
    else { if (R.pre) { R.pre.pause(); R.pre = null; const lb = document.querySelector('[data-rec="listen"] .ms'); if (lb) lb.textContent = "play_arrow"; } r.resume(); R.paused += Date.now() - R.pauseAt; R.pauseAt = 0; btn.textContent = "pause"; document.getElementById("recbar").classList.remove("paused"); }
    return;
  }
  const dur = recElapsed();
  R.rec = null;
  // Fertig machen genau einmal: normal über onstop. Hat Android die Aufnahme schon selbst beendet (Recorder „inactive“), kommt kein
  // onstop mehr – dann sofort; und falls onstop ausbleibt, nach 2 s mit dem, was da ist. Vorher passierte beim Senden dann gar nichts.
  let done = false, guard = 0, why = "";
  const finish = (how) => {
    if (done) return; done = true; why = typeof how === "string" ? how : "onstop"; clearTimeout(guard);
    stopRec();
    if (a !== "send") return;
    if (dur < 0.7) return toast("Zu kurz – zum Aufnehmen antippen, dann sprechen");
    const chunks = R.chunks.slice();
    recLog("rec-senden", { state: r.state, chunks: chunks.length, bytes: chunks.reduce((n, c) => n + c.size, 0), dur, mime: r.mimeType, via: why });
    if (!chunks.length || !chunks.reduce((n, c) => n + c.size, 0)) return toast("Aufnahme ist leer – das Mikrofon hat nichts geliefert. Nochmal versuchen");
    const type = (r.mimeType || chunks[0].type || "audio/webm").split(";")[0] || "audio/webm";
    const ext = type.includes("ogg") ? "ogg" : type.includes("mp4") ? "m4a" : "webm";
    recLog("rec-sendfile", { type });
    try { sendFile(new File(chunks, `Sprachnachricht.${ext}`, { type }), { voice: true, duration: Math.round(dur * 10) / 10 }); }
    catch (e) { recLog("rec-sendfile-fehler", { e: String(e?.stack || e).slice(0, 300) }); toast(`Nicht gesendet: ${e?.message || e}`); }
  };
  r.onstop = finish;
  r.onerror = null;
  if (r.state === "inactive") finish("schon-beendet");
  else {
    guard = setTimeout(() => finish("zeitlimit"), 2000);
    try { r.stop(); } catch { finish("stop-fehler"); }
  }
  if (a === "cancel") buzz(10);
}

// ---------------- Live (nur sichtbar) ----------------
let es = null, esOpened = false, rT, rNeedMsgs = false;
function live(on) {
  if (!on) { es?.close(); es = null; esOpened = false; return; }
  if (es) return;
  es = new EventSource(`${API}/stream`);
  es.onopen = () => {
    if (!esOpened) { esOpened = true; return; }
    loadChats({ quiet: true }); loadPins(); loadNames(); loadOwnAv(); loadMerges(); loadComms();
    if (S.id) loadMsgs({ quiet: true });
  };
  es.onmessage = (e) => {
    let d = {};
    try { d = JSON.parse(e.data); } catch { return; }
    if (d.type === "code" || d.type === "mailcode") { addCode(d); drawList(); return; }   // Bestätigungscode in einer neuen Nachricht/Mail
    if (d.type === "merges") { STATS.clear(); STATS_OVERVIEW = null; loadMerges(); if ($("#sett")) loadStatsOverview(); return; }   // Beeper-Sammelchat wurde als Gruppe übernommen
    if (d.type === "avatars") { loadOwnAv(); return; }
    if (d.type === "names") { STATS.clear(); STATS_OVERVIEW = null; loadNames(); if ($("#sett")) loadStatsOverview(); return; }
    if (d.type === "org") { loadOrg(); return; }
    if (d.type === "flags") { loadFlags(); return; }
    if (d.type === "waitread") {   // „Warte auf Antwort“: letzte eigene Nachricht wurde gelesen (flags.rs)
      const t = clean(rowChat(d.id)?.title || d.title);
      if (d.id !== S.id) toast(d.group ? `${clean(d.who) || "Jemand"} hat deine Nachricht in ${t} gelesen` : `${t} hat deine Nachricht gelesen`, () => go(d.id));
      return;
    }
    if (d.type === "ui") { uiLoad(); return; }   // Privat-Modus / Hintergrund auf anderem Gerät geändert
    if (d.type === "presence" && d.items) { waApplyPres(d.items); return; }   // WhatsApp „online“/offline live nachziehen
    if (d.type === "delivered" && d.items) { waDlvSet(d.items); return; }   // WhatsApp: Nachricht angekommen → Kreis neben der Uhrzeit
    if (d.type === "wa_typed" && d.items) { waTypedSet(d.items); return; }  // WhatsApp: „schreibt …“ → auch ohne Lesebestätigung als gelesen zeigen
    if (d.type === "typing" && d.items) { waApplyTyping(d.items, d.ttl); return; }
    if (d.type === "igtray") { igTrayLoad(); return; }   // Instagram-Liste: neue Storys (Ring, Filter „Instagram“)
    if (d.type === "sched") { loadSched(); setTimeout(() => { if (S.id) loadMsgs({ quiet: true }); }, 500); return; }   // Geplantes wurde gesendet/geändert
    const gid = d.id && (grpOf(d.id)?.id || d.id);
    if (d.type === "stt") { if (S.id && gid === S.id) loadMsgs({ quiet: true }); return; }   // eine Sprachnachricht wurde umgewandelt: Text laden
    if (d.type === "read") {
      const ids = new Set([d.id, ...(d.ids || [])].filter(Boolean));
      for (const id of ids) {
        const curItem = S.chats.find((x) => x.id === id) || PINS.find((x) => x.id === id) || DIR.get(id);
        seen[id] = d.at || curItem?.at || "";
        clearNotes(id);
      }
      for (const x of new Set([...S.chats, ...(S.primary || []), ...PINS])) if (ids.has(x.id)) { x.unread = 0; if (d.snaps && "snaps" in x) x.snaps = 0; }
      if (gid) clearNotes(gid);
      saveSeen(); refreshReadBar(); drawList();
      if (d.snaps && gid === S.id) rNeedMsgs = true;
      clearTimeout(rT);
      rT = setTimeout(() => { const wantMsgs = rNeedMsgs; rNeedMsgs = false; loadChats({ quiet: true }); loadPins(); if (S.id && wantMsgs) loadMsgs({ quiet: true }).then(autoRead); }, 180);
      return;
    }
    if (d.type === "unread") {
      const ids = new Set([d.id, ...(d.ids || [])].filter(Boolean));
      for (const id of ids) delete seen[id];
      saveSeen();
      const cnt = Math.max(1, d.unread || 1);
      for (const x of new Set([...S.chats, ...(S.primary || []), ...PINS])) if (ids.has(x.id)) x.unread = cnt;
      refreshReadBar(); drawList();
      clearTimeout(rT);
      rT = setTimeout(() => { const wantMsgs = rNeedMsgs; rNeedMsgs = false; loadChats({ quiet: true }); loadPins(); if (S.id && wantMsgs) loadMsgs({ quiet: true }).then(autoRead); }, 180);
      return;
    }
    if (d.type === "chat" && d.id) {
      for (const x of new Set([...S.chats, ...(S.primary || []), ...PINS])) {
        if (x.id !== d.id) continue;
        if (d.at) x.at = d.at;
        if (typeof d.unread === "number") x.unread = d.unread;
        if (typeof d.snaps === "number") x.snaps = d.snaps;
      }
      if (d.unread === 0) {
        delete seen[d.id];
        saveSeen();
        clearNotes(d.id);
        if (gid) clearNotes(gid);
      }
      refreshReadBar(); drawList();
      if (!d.story) {   // neue Instagram-Story: zählt nicht in die Statistik
        STATS.delete(d.id);
        if (gid) STATS.delete(gid);
        STATS_OVERVIEW = null;
        if (gid === S.id && $("#info")) { const c = cur(); if (c) { if (d.at) c.at = d.at; loadStats(c); } }
        if ($("#sett")) loadStatsOverview();
      }
    }
    if (d.type === "chat" && gid !== S.id) prefetchChat(gid);   // Neues in einem anderen Chat: gleich in den Speicher, dann ist es beim Antippen da
    if (d.type === "chat" && d.new && gid !== S.id) toast(`${d.story ? "Neue Story von" : "Neue Nachricht von"} ${clean(rowChat(gid)?.title || d.title)}`, () => go(gid));
    if (!d.id || gid === S.id) rNeedMsgs = true;
    clearTimeout(rT);
    rT = setTimeout(() => { const wantMsgs = rNeedMsgs; rNeedMsgs = false; loadChats({ quiet: true }); loadPins(); if (S.id && wantMsgs) loadMsgs({ quiet: true }).then(autoRead); }, 180);
  };
}
// Gelesen-Häkchen und Reaktionen im offenen Chat: ändern den Chat in der Liste nicht, darum fragt die Seite den offenen Chat alle paar Sekunden
// Im Hintergrund (App zu, Bildschirm aus) läuft nichts: kein Timer, keine offene Verbindung – das spart Akku.
let pollT = null;
function poll(on) {
  clearInterval(pollT); pollT = null;
  if (on) pollT = setInterval(() => { if (S.id && !S.sending) loadMsgs({ quiet: true }); }, 5000);
}
poll(!document.hidden);
document.addEventListener("visibilitychange", () => {
  poll(!document.hidden);
  if (document.hidden) { flushDrafts(); return live(false); }
  loadChats({ quiet: true }); loadPins(); if (S.id) { loadMsgs({ quiet: true }); clearNotes(S.id); }
  loadMutes(); loadOrg(); loadFlags(); loadNames(); loadOwnAv(); loadMerges(); loadComms(); loadSched(); loadDrafts(); loadBm(); loadCodes(); igTrayLoad(); uiLoad(); live(true); checkVersion();
});
// Nach einem Update: ein offener Tab hätte sonst noch den alten Code im Speicher. Beim Zurückholen (höchstens einmal pro Minute)
// kurz die Version abfragen und neu laden, wenn sie sich geändert hat und gerade nichts getippt wird.
const MYVER = /\/s\/([^/]+)\//.exec(import.meta.url)?.[1];
let verAt = 0;
async function checkVersion() {
  if (!MYVER || Date.now() - verAt < 60000) return;
  verAt = Date.now();
  try {
    const { v } = await (await fetch("/version", { cache: "no-store" })).json();
    if (v && v !== MYVER && !$("#txt")?.value && !document.querySelector(".ctx")) location.reload();
  } catch {}
}

if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js", { scope: "/" }).catch(() => {});

// ---------------- Benachrichtigungen aufs Handy (Web Push) ----------------
// Die Glocke oben meldet dieses Gerät an. Danach weckt der Server das Handy nur, wenn eine Nachricht kommt – die App selbst
// läuft dafür nicht (kein Timer, keine offene Verbindung), das kostet praktisch keinen Akku.
// In der Android-App (android/, docs/CHATS-ANDROID.md) gibt es kein Web Push: dort meldet sich das Gerät über die App bei Googles FCM an.
// Die App stellt dafür window.IDAChatsNative bereit; die Firebase-Verbindungsdaten holt sie sich hier vom Dienst (nichts davon steckt in der APK).
const NATIVE = window.IDAChatsNative || null;
const FCM_KEY = "chats-fcm-token";
const canPush = !!NATIVE || ("serviceWorker" in navigator && "PushManager" in window && "Notification" in window);
async function nativePushOn(quiet = false) {
  try { NATIVE.pushSetup(JSON.stringify(await api("/fcm/client"))); }   // Antwort kommt als Ereignis "ida-fcm"
  catch (e) { if (!quiet) toast(e.status === 404 ? "Firebase ist noch nicht eingerichtet – unten unter „Android-App“ die beiden Dateien hochladen" : `Anmelden ging nicht: ${e.message}`); }
}
addEventListener("ida-fcm", async (e) => {
  const { token, error } = e.detail || {};
  if (error || !token) { toast(`Benachrichtigungen gingen nicht an: ${error || "kein Token"}`); return pushState(true); }
  try {
    const was = localStorage.getItem(FCM_KEY);
    if (was && was !== token) api("/fcm/unregister", { method: "POST", body: JSON.stringify({ token: was }) }).catch(() => {});
    await api("/fcm/register", { method: "POST", body: JSON.stringify({ token }) });
    localStorage.setItem(FCM_KEY, token);
    if (was !== token) toast("Benachrichtigungen an");
  } catch (err) { toast(`Anmelden ging nicht: ${err.message}`); }
  pushState(true); loadFcm();
});
addEventListener("ida-open", (e) => { if (e.detail?.chat) go(e.detail.chat); });
// ---------------- Teilen an IDA Chats (Android, Share.kt): aus einer anderen App „Teilen“ → Chat wählen → Fotos/Dateien liegen in der Ablage,
// Text/Link steht im Eingabefeld; abschicken wie immer ----------------
async function shareFile(i, f) {
  if (f.size > MAX_UP) { toast(`${f.name || "Datei"} zu groß (höchstens 95 MB)`); return null; }
  const parts = [], CH = 1048576;
  for (let off = 0, n = 0; ; off += CH, n++) {
    const b64 = NATIVE.shareChunk(i, off, CH);
    if (!b64) break;
    const bin = atob(b64), u = new Uint8Array(bin.length);
    for (let k = 0; k < bin.length; k++) u[k] = bin.charCodeAt(k);
    parts.push(u);
    if (u.length < CH) break;
    if (off + u.length > MAX_UP) { toast(`${f.name || "Datei"} zu groß (höchstens 95 MB)`); return null; }
    if (n % 4 === 3) await new Promise((r) => setTimeout(r));
  }
  return parts.length ? new File(parts, f.name || "datei", { type: f.mime || "" }) : null;
}
// Ziel beim direkten Senden an einen Chat ohne ihn zu öffnen: zusammengeführt → eingestellte App, sonst die zuletzt aktive (nie „nur mitlesen“)
function shareTo(c) {
  if (!c.merged) return c.id;
  const ok = replyable(c), g = grpOf(c.id);
  if (g?.send && ok.some((x) => x.id === g.send)) return g.send;
  return ([...ok].sort((a, b) => String(b.at || "").localeCompare(String(a.at || "")))[0] || c.merged[0]).id;
}
async function shareSend(c, text, files) {
  const to = shareTo(c);
  if (!files.length) return api(`/chats/${encodeURIComponent(to)}/send`, { method: "POST", body: JSON.stringify({ text }) });
  for (let i = 0; i < files.length; i++) {   // der Text kommt als Beschriftung an die erste Datei
    const fd = new FormData(); fd.append("file", files[i], files[i].name || "datei");
    if (i === 0 && text) fd.append("text", text);
    const r = await fetch(`${API}/chats/${encodeURIComponent(to)}/upload`, { method: "POST", body: fd, credentials: "same-origin" });
    if (!r.ok) { let m = `Fehler ${r.status}`; try { m = (await r.json()).detail || m; } catch {} throw new Error(m); }
  }
}
function sharePreview(files, text) {
  const thumbs = files.slice(0, 4).map((f, i) => {
    const img = f.mime?.startsWith("image/") && NATIVE.shareChunk && f.size < 6e6 ? (() => { try { const b = NATIVE.shareChunk(i, 0, f.size); return b ? `<img alt="" src="data:${esc(f.mime)};base64,${b}">` : ""; } catch { return ""; } })() : "";
    return `<span class="sp-th">${img || `<span class="ms">${f.mime?.startsWith("video/") ? "movie" : f.mime?.startsWith("audio/") ? "music_note" : f.mime?.startsWith("image/") ? "image" : "description"}</span>`}</span>`;
  }).join("") + (files.length > 4 ? `<span class="sp-th sp-more">+${files.length - 4}</span>` : "");
  const label = files.length ? (files.length === 1 ? files[0].name || "Datei" : `${files.length} Dateien`) : "";
  return `${thumbs}<span class="sp-t">${label ? `<b>${esc(label)}</b>` : ""}${text ? `<small>${esc(text.length > 140 ? text.slice(0, 140) + "…" : text)}</small>` : ""}</span>`;
}
function shareCheck() {
  if (!NATIVE?.shareInfo) return;
  let d; try { d = JSON.parse(NATIVE.shareInfo() || "{}"); } catch { return; }
  const files = d.files || [], text = (d.text || "").trim();
  if (!files.length && !text) return;
  const what = files.length ? `${files.length} ${files.length > 1 ? "Dateien" : files[0].mime?.startsWith("image/") ? "Foto" : files[0].mime?.startsWith("video/") ? "Video" : "Datei"}` : "Link";
  const readAll = async () => { const got = []; for (let i = 0; i < files.length; i++) { const f = await shareFile(i, files[i]); if (f) got.push(f); } return got; };
  chatPick({ title: `Teilen (${what})`, verb: "Senden an", multi: true, named: true, recent: true, note: true, alt: "Im Chat öffnen", preview: sharePreview(files, text) }, async (tos, { note, alt }) => {
    const msg = [note, text].filter(Boolean).join("\n");
    if (alt) {   // ein Chat, erst ansehen: Chat öffnen, Text ins Eingabefeld, Dateien in die Ablage
      const to = tos[0];
      go(to.id);
      for (let n = 0; n < 60 && !(S.id === to.id && $("#tray")); n++) await new Promise((r) => setTimeout(r, 100));   // bis der Chat offen ist
      if (S.id !== to.id || !$("#tray")) return toast("Teilen ging nicht");
      if (msg) { const ta = $("#txt"); ta.value = ta.value.trim() ? `${ta.value.trim()} ${msg}` : msg; ta.dispatchEvent(new Event("input")); }
      if (files.length) {
        toast(files.length > 1 ? "Dateien werden geladen …" : "Wird geladen …");
        const got = await readAll();
        if (got.length) trayAdd(got); else toast("Die geteilte Datei ließ sich nicht lesen");
      }
      return NATIVE.shareClear?.();
    }
    const who = tos.length === 1 ? clean(tos[0].title) : `${tos.length} Chats`;
    toast(`Wird an ${who} geschickt …`);
    const got = files.length ? await readAll() : [];
    if (files.length && !got.length) { NATIVE.shareClear?.(); return toast("Die geteilte Datei ließ sich nicht lesen"); }
    const res = await Promise.allSettled(tos.map((c) => shareSend(c, msg, got)));
    NATIVE.shareClear?.();
    const bad = tos.filter((_, i) => res[i].status === "rejected");
    loadChats({ quiet: true });
    if (!bad.length) toast(`An ${who} geschickt`, tos.length === 1 ? () => go(tos[0].id) : undefined);
    else toast(`Nicht geschickt an ${bad.map((c) => clean(c.title)).join(", ")}: ${res.find((r) => r.status === "rejected").reason?.message || "Fehler"}`);
  });
}
addEventListener("ida-share", () => shareCheck());   // App lief schon: „Teilen“ kommt als Ereignis
setTimeout(shareCheck, 900);                          // per „Teilen“ gestartet   // Tipp auf eine Meldung der Android-App
const b64key = (k) => { const s = atob((k + "=".repeat((4 - k.length % 4) % 4)).replace(/-/g, "+").replace(/_/g, "/")); return Uint8Array.from(s, (c) => c.charCodeAt(0)); };
async function pushSub() { try { return await (await navigator.serviceWorker.ready).pushManager.getSubscription(); } catch { return null; } }
async function pushOn() {
  if (NATIVE) return nativePushOn();
  if (Notification.permission === "denied") return toast("Benachrichtigungen sind blockiert – in den Browser-Einstellungen für diese Seite erlauben");
  if (await Notification.requestPermission() !== "granted") return toast("Ohne Erlaubnis keine Benachrichtigungen");
  try {
    const { key } = await api("/push");
    const reg = await navigator.serviceWorker.ready;
    const sub = await reg.pushManager.getSubscription() || await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: b64key(key) });
    await api("/push/subscribe", { method: "POST", body: JSON.stringify(sub.toJSON()) });
    toast("Benachrichtigungen an");
  } catch (e) { toast(`Anmelden ging nicht: ${e.message}`); }
  pushState(true);
}
async function pushOff() {
  if (NATIVE) {
    const token = localStorage.getItem(FCM_KEY);
    if (token) await api("/fcm/unregister", { method: "POST", body: JSON.stringify({ token }) }).catch(() => {});
    localStorage.removeItem(FCM_KEY); NATIVE.pushOff();
    toast("Benachrichtigungen aus"); loadFcm(); return pushState(true);
  }
  const sub = await pushSub();
  if (sub) { await api("/push/unsubscribe", { method: "POST", body: JSON.stringify({ endpoint: sub.endpoint }) }).catch(() => {}); await sub.unsubscribe().catch(() => {}); }
  toast("Benachrichtigungen aus"); pushState(true);
}
// Stand auf diesem Gerät: "on" | "off" | "denied" | "none" (Browser kann kein Push). Beim Start einmal: Abo beim Server frisch halten.
let PUSH = canPush ? "off" : "none";
async function pushState(redraw) {
  if (NATIVE) { const st = NATIVE.pushState(); PUSH = st === "on" && !localStorage.getItem(FCM_KEY) ? "off" : st; }
  else if (canPush) PUSH = Notification.permission === "denied" ? "denied" : Notification.permission === "granted" && await pushSub() ? "on" : "off";
  if (redraw) redrawSett();
  return PUSH;
}
pushState().then((st) => { if (NATIVE) { if (st === "on") nativePushOn(true); return; } if (st === "on") pushSub().then((s) => s && api("/push/subscribe", { method: "POST", body: JSON.stringify(s.toJSON()) }).catch(() => {})); });
async function pushTest() {
  if (NATIVE) {
    try { await api("/fcm/test", { method: "POST", body: JSON.stringify({ token: localStorage.getItem(FCM_KEY) || "" }) }); toast("Probemeldung ist unterwegs"); }
    catch (e) { toast(`Ging nicht: ${e.message}`); }
    return;
  }
  try { (await navigator.serviceWorker.ready).showNotification("Chats", { body: "So sieht eine Benachrichtigung aus.", icon: "/icons/icon-192.png", badge: "/icons/badge-96.png", tag: "test" }); }
  catch (e) { toast(`Ging nicht: ${e.message}`); }
}

// ---------------- Einstellungen (Menü-Knopf in der Leiste unten → Einstellungen, eigene Adresse …/einstellungen) ----------------
const readSett = () => /^einstellungen(?:\/(?!menue$)[a-z]+)?(?:\/menue)?$/.test(location.pathname.slice(BASE.length));
// ---------------- Privat-Modus (wie „Obscure messages“ bei Beeper Desktop) ----------------
// Nachrichten, Vorschauen in der Liste und – je nach Einstellung – Medien, Namen und Profilbilder sind unscharf. Antippen (Touch) deckt
// eine Nachricht bzw. Zeile auf, ohne sie zu öffnen; nach PV.secs Sekunden wird sie wieder unscharf. Am PC deckt die Maus beim Drüberfahren auf.
// Nur Klassen: body.privacy (+ .pv-media, .pv-names), aufgedeckt = .peek an .bw / .row. Weil Liste und Verlauf per innerHTML neu
// gezeichnet werden, merkt sich PEEK die aufgedeckten Schlüssel (m:<Nachricht>, c:<Chat>) und pvReapply() setzt .peek danach wieder.
// Eingabefeld und Entwürfe bleiben lesbar. Gespeichert nur auf diesem Gerät (localStorage), Handy und PC getrennt.
// Pro Chat (Kontaktinfo → Privat-Modus): „immer unscharf“ gilt auch bei ausgeschaltetem Modus, „nie unscharf“ nimmt den Chat aus.
// Unscharf ist nur, was in einem .pvc steckt: Listenzeilen und Kacheln der privaten Chats und #conv, wenn der offene Chat privat ist.
const PV_SECS = [[3, "3 s"], [5, "5 s"], [10, "10 s"], [30, "30 s"], [0, "Nie"]];
const pvSave = () => {
  try { localStorage.setItem(PV_KEY, JSON.stringify(PV)); } catch { /* egal */ }
  // Benachrichtigungen ohne Text: der Service Worker liest das aus dem Cache (er kennt kein localStorage), die Android-App über die Brücke
  const flag = JSON.stringify({ hide: PV.on || PV.start, names: !!PV.names, chats: PV.chats || {} });
  caches?.open("chats-flags").then((c) => c.put("/__privacy", new Response(flag))).catch(() => {});
  try { NATIVE?.setPrivacy?.(flag); } catch { /* ältere App */ }
};
// Was unscharf ist (gleiche Liste wie in app.css): nur Elemente, die so etwas enthalten, schluckt das erste Antippen
const pvSel = () => [".tx", ".was", ".poll", ".vtext", ".lp", ".file", ".last:not(:has(.drft))", ...(PV.media ? [".pic", ".vid", ".mwrap", ".stack", ".pl"] : []), ...(PV.names ? [".av", ".gname", ".rtitle"] : [])].join(",");
// Als function (nicht const): Liste und Verlauf rufen pvReapply() schon beim Start, bevor dieser Teil durchgelaufen ist
function pvOwn(id) { return id != null && PV.chats && id in PV.chats ? PV.chats[id] : null; }   // eigene Wahl des Chats oder null
function pvChat(id) { const o = pvOwn(id); return o == null ? PV.on : !!o; }
function pvAny() { return PV.on || Object.values(PV.chats || {}).some(Boolean); }
function pvScope() {   // .pvc an die Zeilen/Kacheln der privaten Chats und an #conv (offener Chat)
  document.querySelectorAll("#list .row[data-id], #list .ptile[data-id]").forEach((el) => el.classList.toggle("pvc", pvChat(el.dataset.id)));
  $("#conv")?.classList.toggle("pvc", !!S.id && pvChat(S.id));
}
function pvApply() {
  const b = document.body.classList, any = pvAny();
  b.toggle("privacy", any); b.toggle("pv-media", any && PV.media); b.toggle("pv-names", any && PV.names);
  pvScope();
  const btn = $("#pvbtn");
  if (btn) { btn.hidden = !PV.btn; btn.classList.toggle("on", PV.on); btn.querySelector(".ms").textContent = PV.on ? "visibility_off" : "visibility"; const t = PV.on ? "Privat-Modus aus (Strg+Umschalt+P)" : "Privat-Modus an (Strg+Umschalt+P)"; btn.title = t; btn.setAttribute("aria-label", t); }
  if (!any) pvHideAll();
}
function pvSet(patch, { sync = true } = {}) { Object.assign(PV, patch); pvSave(); pvApply(); redrawSett(); if (sync) uiPush({ pv: patch }); }
// Pro Chat: wie überall / immer / nie unscharf (Kontaktinfo und langes Drücken in der Liste)
const PV_CHAT_TEXT = { "": "Wie überall", 1: "Immer unscharf", 0: "Nie unscharf" };
const pvChatText = (id) => { const o = pvOwn(id); return o == null ? `Wie überall (${PV.on ? "gerade unscharf" : "gerade aus"})` : PV_CHAT_TEXT[o ? 1 : 0]; };
function pvChatMenu(c) {
  const o = pvOwn(c.id), now = o == null ? "" : o ? "1" : "0";
  sheetPick([["", "visibility", "Wie überall", "Folgt der Einstellung bzw. Strg+Umschalt+P"], ["1", "visibility_off", "Immer unscharf", "Auch wenn der Privat-Modus aus ist"], ["0", "lock_open", "Nie unscharf", "Auch wenn der Privat-Modus an ist"]], now, (v) => {
    const chats = { ...PV.chats }; if (v === "") delete chats[c.id]; else chats[c.id] = v === "1" ? 1 : 0;
    pvSet({ chats }); redrawInfo();
    toast(v === "" ? "Privat-Modus: wie überall" : v === "1" ? "Chat ist jetzt immer unscharf" : "Chat ist nie unscharf");
  });
}
const pvToggle = () => { pvSet({ on: !PV.on }); toast(PV.on ? "Privat-Modus an – antippen zeigt eine Nachricht" : "Privat-Modus aus"); };
// Schlüssel und Element: Blase im Verlauf (.bw) oder Zeile bzw. angepinnte Kachel in der Liste (.row, .ptile)
const pvKey = (el) => el.classList.contains("bw") ? `m:${el.dataset.id}` : `c:${el.dataset.id}`;
const pvEl = (k) => document.querySelector(k.startsWith("m:") ? `#msgs .bw[data-id="${CSS.escape(k.slice(2))}"]` : `#list :is(.row, .ptile)[data-id="${CSS.escape(k.slice(2))}"]`);
function pvMark(el, on) {   // die Blase samt Zitat und Absendername darüber (stehen als eigene Zeilen davor)
  el?.classList.toggle("peek", on);
  if (el?.classList.contains("bw")) for (let p = el.previousElementSibling; p && (p.classList.contains("rqrow") || p.classList.contains("gname")); p = p.previousElementSibling) p.classList.toggle("peek", on);
}
function pvPeek(el, secs = PV.secs) {
  const k = pvKey(el);
  clearTimeout(PEEK.get(k));
  PEEK.set(k, secs > 0 ? setTimeout(() => pvHide(k), secs * 1000) : 0);
  pvMark(el, true);
}
function pvHide(k) { clearTimeout(PEEK.get(k)); PEEK.delete(k); pvMark(pvEl(k), false); }
function pvHideAll() { for (const k of [...PEEK.keys()]) pvHide(k); document.querySelectorAll(".peek").forEach((x) => x.classList.remove("peek")); }
function pvReapply() { pvScope(); if (!pvAny()) return; for (const k of PEEK.keys()) pvMark(pvEl(k), true); }
const pvTarget = (t) => {   // wozu gehört das Angetippte? Zitat/Name vor einer Blase zählen zur Blase
  let el = t.closest?.("#msgs .bw, #list .row, #list .ptile, #list .bdcard, #list .bdp");
  if (!el) { const r = t.closest?.("#msgs .rqrow, #msgs .gname"); for (let n = r?.nextElementSibling; n && !el; n = n.nextElementSibling) if (n.classList.contains("bw")) el = n; }
  return el;
};
// Touch: das erste Antippen deckt nur auf (schluckt den Klick: kein Chat, kein Bild, kein Menü), erst das nächste wirkt normal.
// Läuft vor allen anderen Klick-Handlern (Capture am document). Langes Drücken (Menü) kommt über touchstart und bleibt unberührt.
const PV_HOVER = matchMedia("(hover: hover) and (pointer: fine)");
document.addEventListener("click", (e) => {
  if (!pvAny() || $("#ctx")) return;
  const el = pvTarget(e.target);
  if (!el || !el.closest(".pvc") || el.classList.contains("peek") || !el.querySelector(pvSel())) return;
  e.preventDefault(); e.stopPropagation();
  pvPeek(el);
}, true);
// Maus: drüberfahren deckt auf, wegfahren macht nach kurzer Zeit wieder unscharf
document.addEventListener("mouseover", (e) => {
  if (!pvAny() || !PV_HOVER.matches) return;
  const el = pvTarget(e.target); if (el?.closest(".pvc")) pvPeek(el, 0);
});
document.addEventListener("mouseout", (e) => {
  if (!pvAny() || !PV_HOVER.matches) return;
  const el = pvTarget(e.target); if (!el || (e.relatedTarget && pvTarget(e.relatedTarget) === el)) return;
  const k = pvKey(el); clearTimeout(PEEK.get(k)); PEEK.set(k, setTimeout(() => pvHide(k), 600));
});
document.addEventListener("visibilitychange", () => { if (document.hidden) pvHideAll(); });   // App in den Hintergrund: sofort alles unscharf
$("#pvbtn")?.addEventListener("click", pvToggle);
pvSave(); pvApply();

// ---------------- Chat-Hintergrund (synchron auf allen Geräten über /ui + /bg/image, lokal in IndexedDB „chats-bg“ gepuffert) ----------------
// Für alle Chats (Schlüssel "*") und pro Chat: eigenes Bild, "avatar" (Profilbild des Chats, weich gezeichnet) oder pro Chat "none"
// (dann ohne Bild, auch wenn es eins für alle gibt). Eigene Bilder liegen verkleinert (max. 2000 px, JPEG) im Gerät und auf dem Server –
// sie stehen beim Öffnen sofort da und gelten auf Handy wie PC. Angezeigt hinter #conv (und optional #info), abgedunkelt um BG_DIM %.
const BG = new Map();   // Schlüssel → Objekt-URL, "avatar" oder "none"
const lsJson = (k, d) => { try { return JSON.parse(localStorage.getItem(k) || "null") ?? d; } catch { return d; } };
const lsPut = (k, v) => { try { localStorage.setItem(k, JSON.stringify(v)); } catch { /* egal */ } };
const BG_META = lsJson("chats-bg-meta", {});   // Schlüssel → "avatar" | "none" | "img:<id>"
let UI_REV = lsJson("chats-ui-rev", 0);
let BG_DIM = lsJson("chats-bg-dim", 40);   // für alle
const BG_DIMS_OF = lsJson("chats-bg-dims", {});   // Chat → eigene Stufe
const BG_FOLLOW = lsJson("chats-bg-follow", {});   // zusammengeführter Chat → 1 = Hintergrund folgt dem Filter
let BG_INFO = lsJson("chats-bg-info", false);   // Hintergrund auch auf der Kontakt-/Gruppeninfo (#info)
const BG_INFOS_OF = lsJson("chats-bg-infos", {});   // Chat → 1 an / 0 aus
let BG_INFO_DIM = lsJson("chats-bg-info-dim", null);   // null = wie im Chat, sonst -60…80
const BG_INFO_DIMS_OF = lsJson("chats-bg-info-dims", {});   // Chat → eigene Info-Abdunklung
const BG_DIMS = [[0, "Nicht"], [20, "Leicht"], [40, "Mittel"], [60, "Stark"], [80, "Sehr stark"]];
// Automatisch (negative Werte): misst, wie hell das Bild ist, und dunkelt es auf eine Ziel-Helligkeit ab – ein helles Bild stärker,
// ein dunkles kaum. Die Stufe legt das Ziel fest (Leicht = darf heller bleiben). Gemessen wird verkleinert auf 32 × 32 Pixel.
const BG_AUTO = [[-20, "Automatisch · Leicht", .5], [-40, "Automatisch · Mittel", .34], [-60, "Automatisch · Stark", .22]];
const LUM = new Map();   // Bild-URL → Helligkeit 0…1 (null = nicht messbar)
function bgLum(url) {
  if (LUM.has(url)) return LUM.get(url);
  LUM.set(url, undefined);
  const img = new Image();
  img.onload = () => {
    let v = null;
    try {
      const cv = document.createElement("canvas"); cv.width = cv.height = 32;
      const cx = cv.getContext("2d", { willReadFrequently: true }); cx.drawImage(img, 0, 0, 32, 32);
      const d = cx.getImageData(0, 0, 32, 32).data, l = [];
      for (let i = 0; i < d.length; i += 4) l.push((.2126 * d[i] + .7152 * d[i + 1] + .0722 * d[i + 2]) / 255);
      l.sort((a, b) => a - b);
      // Mittelwert und helle Stellen (75 %-Grenze) zusammen: ein heller Fleck hinter den Blasen stört auch, wenn der Rest dunkel ist
      v = (l.reduce((a, b) => a + b, 0) / l.length + l[Math.floor(l.length * .75)]) / 2;
    } catch { /* fremdes Bild ohne Freigabe: nicht messbar */ }
    LUM.set(url, v); bgApply(); bgInfoApply();
  };
  img.onerror = () => LUM.set(url, null);
  img.src = url;
  return undefined;
}
function bgAutoDim(v, url) {   // v < 0 → wirksame Abdunklung in % (bis gemessen ist bzw. wenn nicht messbar: Betrag der Stufe)
  const a = BG_AUTO.find(([x]) => x === v) || BG_AUTO[1], l = bgLum(url);
  if (l == null) return -a[0];
  return Math.round(Math.min(85, Math.max(0, (1 - a[2] / Math.max(l, .01)) * 100)));
}
// Weichzeichnen (wie stark der Hintergrund verschwimmt): -1 = automatisch (Profilbild stark, eigenes Bild scharf)
let BG_BLUR = lsJson("chats-bg-blur", -1);   // für alle
const BG_BLURS_OF = lsJson("chats-bg-blurs", {});   // Chat → eigene Stufe
const BG_BLURS = [[-1, "Automatisch"], [0, "Nicht"], [8, "Leicht"], [20, "Mittel"], [40, "Stark"], [80, "Sehr stark"]];
const blurName = (v) => BG_BLURS.find(([x]) => x === v)?.[1] || `${v} px`;
// Ausschnitt: wo das Bild am Chat anliegt (Rest wird abgeschnitten) – Wert ist CSS background-position
let BG_POS = lsJson("chats-bg-pos", "center");   // für alle
const BG_POSS_OF = lsJson("chats-bg-poss", {});   // Chat → eigener Ausschnitt
const BG_POSS = [["center", "filter_center_focus", "Mitte", "Mittig in Höhe und Breite"], ["top", "vertical_align_top", "Oben", "Oberkante bündig, mittig in der Breite – unten wird abgeschnitten"],
  ["bottom", "vertical_align_bottom", "Unten", "Unterkante bündig, mittig in der Breite – oben wird abgeschnitten"],
  ["left", "align_horizontal_left", "Links", "Linke Kante bündig, mittig in der Höhe"], ["right", "align_horizontal_right", "Rechts", "Rechte Kante bündig, mittig in der Höhe"],
  ["left top", "north_west", "Oben links", "Ecke oben links bündig"], ["right top", "north_east", "Oben rechts", "Ecke oben rechts bündig"],
  ["left bottom", "south_west", "Unten links", "Ecke unten links bündig"], ["right bottom", "south_east", "Unten rechts", "Ecke unten rechts bündig"]];
const posName = (v) => BG_POSS.find(([x]) => x === v)?.[2] || v;
const dimName = (v) => [...BG_DIMS, ...BG_AUTO].find(([x]) => x === v)?.[1] || `${v} %`;
const bgDb = () => new Promise((ok, no) => { const r = indexedDB.open("chats-bg", 1); r.onupgradeneeded = () => r.result.createObjectStore("bg"); r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error); });
const idbReq = (r) => new Promise((ok, no) => { r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error); });
const bgVal = (v) => v instanceof Blob ? URL.createObjectURL(v) : v === "avatar" ? "avatar" : "none";
const BG_WARM = new Set();
function bgWarm(url) { if (!url || BG_WARM.has(url)) return; if (BG_WARM.size > 80) BG_WARM.clear(); BG_WARM.add(url); const i = new Image(); i.src = url; i.decode?.().catch(() => {}); }
async function bgLoad() {
  try {
    const db = await bgDb(), st = db.transaction("bg").objectStore("bg");
    const [keys, vals] = await Promise.all([idbReq(st.getAllKeys()), idbReq(st.getAll())]);
    db.close();
    keys.forEach((k, i) => BG.set(k, bgVal(vals[i])));
  } catch { /* ohne IndexedDB (z. B. privates Fenster): kein Hintergrund */ }
  bgApply(); redrawSett();
}
const bgSyncChats = () => Object.fromEntries(Object.entries(BG_META).filter(([k, v]) => k !== "*" && (v === "avatar" || v === "none" || /^img:[0-9a-f]{32}$/.test(v))));
async function bgUpload(blob) {
  const fd = new FormData(); fd.append("file", blob, "bg.jpg");
  const r = await fetch(`${API}/bg/image`, { method: "PUT", credentials: "same-origin", body: fd });
  if (!r.ok) throw new Error((await r.json().catch(() => ({}))).detail || `HTTP ${r.status}`);
  return `img:${(await r.json()).id}`;
}
async function bgPut(key, val, { sync = true } = {}) {   // val: Blob, "avatar", "none" oder null (= wieder wie alle bzw. für alle entfernen)
  const db = await bgDb();
  await new Promise((ok, no) => { const t = db.transaction("bg", "readwrite"), st = t.objectStore("bg"); if (val == null) st.delete(key); else st.put(val, key); t.oncomplete = ok; t.onerror = () => no(t.error); });
  db.close();
  const old = BG.get(key); if (old?.startsWith("blob:")) URL.revokeObjectURL(old);
  if (val == null) BG.delete(key); else BG.set(key, bgVal(val));
  bgApply(); redrawInfo(); redrawSett();
  if (!sync) return;
  if (val instanceof Blob) BG_META[key] = await bgUpload(val);
  else if (val == null) delete BG_META[key];
  else BG_META[key] = val;
  lsPut("chats-bg-meta", BG_META);
  await uiPush({ bg: key === "*" ? { all: BG_META["*"] || "" } : { chats: bgSyncChats() } });
}
const bgOwnImg = (k) => !!BG.get(k)?.startsWith("blob:");
// Was hinter dem Chat steht: { url, soft } (soft = Profilbild, weich gezeichnet) oder null
function bgOf(c) {
  const m = BG.get(c.id) || BG.get("*");
  if (!m || m === "none") return null;
  const o = c.id === S.id && BG_FOLLOW[c.id] && activeOnly();
  if (o) return { url: avSrc(o), soft: true };   // Filter „nur WhatsApp“: Profilbild dieses Chats
  if (m === "avatar") return { url: avSrc(c.av || c.id), soft: true };
  return { url: m, soft: false };
}
const bgDimOf = (id) => id in BG_DIMS_OF ? BG_DIMS_OF[id] : BG_DIM;
const bgPosOf = (id) => BG_POSS.some(([x]) => x === (BG_POSS_OF[id] ?? BG_POS)) ? BG_POSS_OF[id] ?? BG_POS : "center";
const bgBlurOf = (id, soft) => { const v = id in BG_BLURS_OF ? BG_BLURS_OF[id] : BG_BLUR; return v < 0 ? (soft ? 40 : 0) : v; };
const bgInfoOn = (id) => id in BG_INFOS_OF ? !!BG_INFOS_OF[id] : !!BG_INFO;
const bgInfoDimOf = (id) => id in BG_INFO_DIMS_OF ? BG_INFO_DIMS_OF[id] : BG_INFO_DIM != null ? BG_INFO_DIM : bgDimOf(id);
const bgInfoText = (id) => id in BG_INFOS_OF ? (BG_INFOS_OF[id] ? "Immer zeigen" : "Ausblenden") : (BG_INFO ? "An (wie alle Chats)" : "Aus (wie alle Chats)");
function bgApply() {   // als function: openChat ruft das schon beim Start
  const el = $("#conv"); if (!el) return;
  const c = S.id && cur(), b = c ? bgOf(c) : null, ok = b && !AV_NO.has(b.url);
  const blur = ok ? bgBlurOf(c.id, b.soft) : 0;
  // Profilbilder sind klein: ohne Weichzeichnen werden sie groß gezogen pixelig – das ist dann gewollt
  el.classList.toggle("hasbg", !!ok); el.classList.toggle("bgsoft", !!ok && blur > 0); el.classList.toggle("bgpf", !!ok && b.soft);
  if (ok) { bgWarm(b.url); el.style.setProperty("--chatbg", `url("${b.url}")`); const dv = bgDimOf(c.id); el.style.setProperty("--bgdim", (dv < 0 ? bgAutoDim(dv, b.url) : dv) / 100); el.style.setProperty("--bgblur", `${blur}px`); el.style.setProperty("--bgpos", bgPosOf(c.id)); } else el.style.removeProperty("--chatbg");
  bgInfoApply();
}
function bgInfoApply() {
  const el = $("#info"); if (!el) return;
  const c = S.id && cur(), b = c && bgInfoOn(c.id) ? bgOf(c) : null, ok = b && !AV_NO.has(b.url);
  const blur = ok ? bgBlurOf(c.id, b.soft) : 0;
  el.classList.toggle("hasbg", !!ok); el.classList.toggle("bgsoft", !!ok && blur > 0); el.classList.toggle("bgpf", !!ok && b.soft);
  if (ok) { const dv = bgInfoDimOf(c.id); el.style.setProperty("--infobg", `url("${b.url}")`); el.style.setProperty("--infodim", (dv < 0 ? bgAutoDim(dv, b.url) : dv) / 100); el.style.setProperty("--infoblur", `${blur}px`); el.style.setProperty("--infopos", bgPosOf(c.id)); } else el.style.removeProperty("--infobg");
}
async function bgShrink(f) {   // verkleinern, damit IndexedDB klein bleibt und das Bild schnell da ist
  const img = await createImageBitmap(f), k = Math.min(1, 2000 / Math.max(img.width, img.height));
  const c = document.createElement("canvas"); c.width = Math.round(img.width * k); c.height = Math.round(img.height * k);
  c.getContext("2d").drawImage(img, 0, 0, c.width, c.height); img.close?.();
  return new Promise((ok, no) => c.toBlob((b) => b ? ok(b) : no(new Error("Bild nicht lesbar")), "image/jpeg", .86));
}
function bgPick(key) {   // direkt aus dem Antippen heraus (sonst öffnet der Browser die Dateiauswahl nicht)
  const inp = document.createElement("input"); inp.type = "file"; inp.accept = "image/*";
  inp.onchange = async () => {
    const f = inp.files?.[0]; if (!f) return;
    try { await bgPut(key, await bgShrink(f)); toast(key === "*" ? "Hintergrund für alle Chats gesetzt" : "Eigener Hintergrund für diesen Chat gesetzt"); }
    catch (e) { toast(`Ging nicht: ${e.message}`); }
  };
  inp.click();
}
const BG_NAME = { avatar: "Profilbild des Chats", none: "Keiner" };
const bgAllText = () => bgOwnImg("*") ? "Eigenes Bild" : BG_NAME[BG.get("*")] || "Keiner";
const bgText = (id) => { const o = BG.get(id); return bgOwnImg(id) ? "Eigenes Bild" : o === "avatar" ? "Profilbild" : o === "none" ? "Keiner" : `Wie alle Chats (${bgAllText()})`; };
// Auswahl-Blatt für „alle“ (key "*") oder einen Chat: wie alle / Profilbild / eigenes Bild / keiner
function bgMenu(key) {
  const all = key === "*", o = BG.get(key), own = bgOwnImg(key);
  const items = all ? [] : [["", "wallpaper", "Wie alle Chats", bgAllText()]];
  items.push(["avatar", "account_circle", "Profilbild", all ? "Das Profilbild des jeweiligen Chats, weich gezeichnet" : "Das Profilbild dieses Chats, weich gezeichnet"]);
  if (own) items.push(["cur", "image", "Eigenes Bild", "Ist gerade gesetzt"]);
  items.push(["own", "add_photo_alternate", own ? "Anderes Bild wählen" : "Eigenes Bild wählen", all ? "Ein Bild für alle Chats" : "Nur für diesen Chat"],
    [all ? "off" : "none", "hide_image", "Keiner", all ? "Chats mit eigener Einstellung behalten sie" : "Auch wenn es einen für alle Chats gibt"]);
  sheetPick(items, own ? "cur" : o === "avatar" ? "avatar" : o === "none" ? "none" : all ? "off" : "", (v) => {
    if (v === "own") return bgPick(key);
    bgPut(key, v === "avatar" || v === "none" ? v : null).catch((e) => toast(`Ging nicht: ${e.message}`));
  });
}
function bgDimMenu(id) {   // id = null: für alle
  const items = [...(id ? [["", "contrast", `Wie alle Chats (${dimName(BG_DIM)})`, "Folgt der Einstellung für alle"]] : []),
    ...BG_AUTO.map(([v, t]) => [String(v), "brightness_auto", t, v === -20 ? "Helle Bilder dunkler, dunkle kaum – bleibt eher hell" : v === -40 ? "Helle Bilder dunkler, dunkle kaum" : "Helle Bilder deutlich dunkler, dunkle kaum – Nachrichten am besten lesbar"]),
    ...BG_DIMS.map(([v, t]) => [String(v), "contrast", t, v ? `Bild immer um ${v} % dunkler` : "Bild in voller Helligkeit"])];
  sheetPick(items, id ? (id in BG_DIMS_OF ? String(BG_DIMS_OF[id]) : "") : String(BG_DIM), (v) => {
    if (!id) { BG_DIM = +v; lsPut("chats-bg-dim", BG_DIM); uiPush({ bg: { dim: BG_DIM } }); }
    else { if (v === "") delete BG_DIMS_OF[id]; else BG_DIMS_OF[id] = +v; lsPut("chats-bg-dims", BG_DIMS_OF); uiPush({ bg: { dims: BG_DIMS_OF } }); }
    bgApply(); redrawInfo(); redrawSett();
  });
}
function bgBlurMenu(id) {   // id = null: für alle
  const items = [...(id ? [["", "blur_on", `Wie alle Chats (${blurName(BG_BLUR)})`, "Folgt der Einstellung für alle"]] : []),
    ...BG_BLURS.map(([v, t]) => [String(v), v ? "blur_on" : "blur_off", t, v < 0 ? "Profilbild stark verschwommen, eigenes Bild scharf" : v ? `${v} px weichgezeichnet` : "Bild gestochen scharf (Profilbilder werden pixelig)"])];
  sheetPick(items, id ? (id in BG_BLURS_OF ? String(BG_BLURS_OF[id]) : "") : String(BG_BLUR), (v) => {
    if (!id) { BG_BLUR = +v; lsPut("chats-bg-blur", BG_BLUR); uiPush({ bg: { blur: BG_BLUR } }); }
    else { if (v === "") delete BG_BLURS_OF[id]; else BG_BLURS_OF[id] = +v; lsPut("chats-bg-blurs", BG_BLURS_OF); uiPush({ bg: { blurs: BG_BLURS_OF } }); }
    bgApply(); redrawInfo(); redrawSett();
  });
}
function bgPosMenu(id) {   // id = null: für alle
  const items = [...(id ? [["", "crop", `Wie alle Chats (${posName(BG_POS)})`, "Folgt der Einstellung für alle"]] : []), ...BG_POSS.map(([v, ic, t, d]) => [v, ic, t, d])];
  sheetPick(items, id ? BG_POSS_OF[id] ?? "" : BG_POS, (v) => {
    if (!id) { BG_POS = v; lsPut("chats-bg-pos", BG_POS); uiPush({ bg: { pos: BG_POS } }); }
    else { if (v === "") delete BG_POSS_OF[id]; else BG_POSS_OF[id] = v; lsPut("chats-bg-poss", BG_POSS_OF); uiPush({ bg: { poss: BG_POSS_OF } }); }
    bgApply(); redrawInfo(); redrawSett();
  });
}
function bgInfoMenu(id) {
  const now = id in BG_INFOS_OF ? (BG_INFOS_OF[id] ? "1" : "0") : "";
  sheetPick([["", "contact_page", `Wie alle Chats (${BG_INFO ? "An" : "Aus"})`, "Folgt der Einstellung in den Einstellungen"],
    ["1", "visibility", "Immer zeigen", "Hintergrund auch auf dieser Info-Seite zeigen"],
    ["0", "visibility_off", "Ausblenden", "Info-Seite ohne Hintergrundbild"]], now, (v) => {
    if (v === "") delete BG_INFOS_OF[id]; else BG_INFOS_OF[id] = v === "1" ? 1 : 0;
    lsPut("chats-bg-infos", BG_INFOS_OF); uiPush({ bg: { infos: BG_INFOS_OF } });
    bgApply(); redrawInfo();
  });
}
function bgInfoDimMenu(id) {   // id = null: für alle
  const items = [
    ["", "brightness_medium", id ? `Wie alle (${BG_INFO_DIM == null ? "wie im Chat" : dimName(BG_INFO_DIM)})` : "Wie im Chat", id ? "Folgt der Info-Einstellung für alle" : "Übernimmt die Abdunklung des jeweiligen Chats"],
    ...BG_AUTO.map(([v, t]) => [String(v), "brightness_auto", t, v === -20 ? "Helle Bilder dunkler, dunkle kaum" : v === -40 ? "Helle Bilder dunkler, dunkle kaum" : "Helle Bilder deutlich dunkler"]),
    ...BG_DIMS.map(([v, t]) => [String(v), "contrast", t, v ? `Bild in Info-Seite um ${v} % dunkler` : "Bild in voller Helligkeit"]),
  ];
  sheetPick(items, id ? (id in BG_INFO_DIMS_OF ? String(BG_INFO_DIMS_OF[id]) : "") : (BG_INFO_DIM == null ? "" : String(BG_INFO_DIM)), (v) => {
    if (!id) { BG_INFO_DIM = v === "" ? null : +v; lsPut("chats-bg-info-dim", BG_INFO_DIM); uiPush({ bg: { info_dim: BG_INFO_DIM } }); }
    else { if (v === "") delete BG_INFO_DIMS_OF[id]; else BG_INFO_DIMS_OF[id] = +v; lsPut("chats-bg-info-dims", BG_INFO_DIMS_OF); uiPush({ bg: { info_dims: BG_INFO_DIMS_OF } }); }
    bgApply(); redrawInfo(); redrawSett();
  });
}
function bgResetPoss() { for (const k of Object.keys(BG_POSS_OF)) delete BG_POSS_OF[k]; lsPut("chats-bg-poss", BG_POSS_OF); uiPush({ bg: { poss: BG_POSS_OF } }); bgApply(); redrawInfo(); redrawSett(); toast("Alle Chats nutzen jetzt denselben Ausschnitt"); }
function bgResetBlurs() { for (const k of Object.keys(BG_BLURS_OF)) delete BG_BLURS_OF[k]; lsPut("chats-bg-blurs", BG_BLURS_OF); uiPush({ bg: { blurs: BG_BLURS_OF } }); bgApply(); redrawInfo(); redrawSett(); toast("Alle Chats nutzen jetzt dasselbe Weichzeichnen"); }
function bgResetInfoDims() { for (const k of Object.keys(BG_INFO_DIMS_OF)) delete BG_INFO_DIMS_OF[k]; lsPut("chats-bg-info-dims", BG_INFO_DIMS_OF); uiPush({ bg: { info_dims: BG_INFO_DIMS_OF } }); bgApply(); redrawInfo(); redrawSett(); toast("Alle Info-Seiten nutzen jetzt dieselbe Abdunklung"); }
function bgFollow(id) { if (BG_FOLLOW[id]) delete BG_FOLLOW[id]; else BG_FOLLOW[id] = 1; lsPut("chats-bg-follow", BG_FOLLOW); uiPush({ bg: { follow: BG_FOLLOW } }); bgApply(); redrawInfo(); }
const bgChats = () => [...new Set([...BG.keys(), ...Object.keys(BG_DIMS_OF), ...Object.keys(BG_BLURS_OF), ...Object.keys(BG_POSS_OF), ...Object.keys(BG_FOLLOW), ...Object.keys(BG_INFOS_OF), ...Object.keys(BG_INFO_DIMS_OF)])].filter((k) => k !== "*");
async function bgReset(id) {   // alles Eigene des Chats weg: Bild, Abdunkeln, Info, Filter-Folgen
  delete BG_DIMS_OF[id]; delete BG_BLURS_OF[id]; delete BG_POSS_OF[id]; delete BG_FOLLOW[id]; delete BG_INFOS_OF[id]; delete BG_INFO_DIMS_OF[id];
  lsPut("chats-bg-poss", BG_POSS_OF); lsPut("chats-bg-dims", BG_DIMS_OF); lsPut("chats-bg-blurs", BG_BLURS_OF); lsPut("chats-bg-follow", BG_FOLLOW); lsPut("chats-bg-infos", BG_INFOS_OF); lsPut("chats-bg-info-dims", BG_INFO_DIMS_OF);
  if (BG.has(id)) { await bgPut(id, null, { sync: false }); delete BG_META[id]; lsPut("chats-bg-meta", BG_META); }
  else { bgApply(); redrawInfo(); redrawSett(); }
  uiPush({ bg: { chats: bgSyncChats(), dims: BG_DIMS_OF, blurs: BG_BLURS_OF, poss: BG_POSS_OF, follow: BG_FOLLOW, infos: BG_INFOS_OF, info_dims: BG_INFO_DIMS_OF } });
}
function bgResetDims() { for (const k of Object.keys(BG_DIMS_OF)) delete BG_DIMS_OF[k]; lsPut("chats-bg-dims", BG_DIMS_OF); uiPush({ bg: { dims: BG_DIMS_OF } }); bgApply(); redrawInfo(); redrawSett(); toast("Alle Chats nutzen jetzt dieselbe Abdunklung"); }
const bgReady = bgLoad();
const replaceObj = (dst, src) => { for (const k of Object.keys(dst)) delete dst[k]; if (src && typeof src === "object") Object.assign(dst, src); };
let uiPushSeq = 0, uiBoot = true;
async function uiPush(patch) {
  const seq = ++uiPushSeq;
  try {
    const d = await api("/ui", { method: "PUT", body: JSON.stringify(patch) });
    if (seq >= uiPushSeq && d?.rev) { UI_REV = d.rev; lsPut("chats-ui-rev", UI_REV); }
  } catch { /* bleibt lokal; nächster Abgleich holt bzw. korrigiert */ }
}
async function uiApply(d, { boot = false } = {}) {
  const npv = d.pv || {};
  Object.assign(PV, { ...npv, on: boot && npv.start ? true : !!npv.on });
  pvSave(); pvApply();
  const nbg = d.bg || {};
  BG_DIM = nbg.dim ?? 40; lsPut("chats-bg-dim", BG_DIM);
  replaceObj(BG_DIMS_OF, nbg.dims); lsPut("chats-bg-dims", BG_DIMS_OF);
  BG_BLUR = nbg.blur ?? -1; lsPut("chats-bg-blur", BG_BLUR);
  replaceObj(BG_BLURS_OF, nbg.blurs); lsPut("chats-bg-blurs", BG_BLURS_OF);
  BG_POS = nbg.pos || "center"; lsPut("chats-bg-pos", BG_POS);
  replaceObj(BG_POSS_OF, nbg.poss); lsPut("chats-bg-poss", BG_POSS_OF);
  replaceObj(BG_FOLLOW, nbg.follow); lsPut("chats-bg-follow", BG_FOLLOW);
  BG_INFO = !!nbg.info; lsPut("chats-bg-info", BG_INFO);
  replaceObj(BG_INFOS_OF, nbg.infos); lsPut("chats-bg-infos", BG_INFOS_OF);
  BG_INFO_DIM = nbg.info_dim ?? null; lsPut("chats-bg-info-dim", BG_INFO_DIM);
  replaceObj(BG_INFO_DIMS_OF, nbg.info_dims); lsPut("chats-bg-info-dims", BG_INFO_DIMS_OF);
  const want = { ...(nbg.chats || {}) };
  if (nbg.all) want["*"] = nbg.all;
  for (const k of [...BG.keys()]) if (!(k in want)) { await bgPut(k, null, { sync: false }); delete BG_META[k]; }
  for (const [k, ref] of Object.entries(want)) {
    if (ref === "avatar" || ref === "none") {
      if (BG.get(k) !== ref) await bgPut(k, ref, { sync: false });
      BG_META[k] = ref;
    } else if (ref.startsWith("img:")) {
      if (BG_META[k] !== ref || !bgOwnImg(k)) {
        try {
          const r = await fetch(`${API}/bg/image/${encodeURIComponent(ref.slice(4))}`, { credentials: "same-origin" });
          if (r.ok) { await bgPut(k, await r.blob(), { sync: false }); BG_META[k] = ref; }
        } catch { /* nächstes Mal erneut */ }
      }
    }
  }
  lsPut("chats-bg-meta", BG_META);
  UI_REV = d.rev; lsPut("chats-ui-rev", UI_REV);
  bgApply(); redrawInfo(); redrawSett();
}
async function uiMigrateLocal() {
  const has = PV.on || !PV.media || PV.names || PV.start || PV.btn || PV.secs !== 5 || Object.keys(PV.chats || {}).length || BG.size > 0
    || BG_DIM !== 40 || Object.keys(BG_DIMS_OF).length || BG_BLUR !== -1 || Object.keys(BG_BLURS_OF).length || BG_POS !== "center"
    || Object.keys(BG_POSS_OF).length || Object.keys(BG_FOLLOW).length || BG_INFO || Object.keys(BG_INFOS_OF).length || BG_INFO_DIM != null || Object.keys(BG_INFO_DIMS_OF).length;
  if (!has) return;
  try {
    const db = await bgDb(), st = db.transaction("bg").objectStore("bg");
    const [keys, vals] = await Promise.all([idbReq(st.getAllKeys()), idbReq(st.getAll())]);
    db.close();
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i], v = vals[i];
      if (v instanceof Blob) { if (!BG_META[k]?.startsWith("img:")) BG_META[k] = await bgUpload(v); }
      else if (v === "avatar" || v === "none") BG_META[k] = v;
    }
    lsPut("chats-bg-meta", BG_META);
  } catch { /* ohne IndexedDB */ }
  await uiPush({
    pv: { ...PV, on: PV.start ? false : PV.on },
    bg: { all: BG_META["*"] || "", chats: bgSyncChats(), dim: BG_DIM, dims: BG_DIMS_OF, blur: BG_BLUR, blurs: BG_BLURS_OF, pos: BG_POS, poss: BG_POSS_OF, follow: BG_FOLLOW, info: BG_INFO, infos: BG_INFOS_OF, info_dim: BG_INFO_DIM, info_dims: BG_INFO_DIMS_OF },
  });
}
async function uiLoad() {
  await bgReady;
  try {
    const d = await api("/ui");
    if (!d || typeof d.rev !== "number") return;
    if (d.rev === 0) { if (uiBoot) await uiMigrateLocal(); uiBoot = false; return; }
    await uiApply(d, { boot: uiBoot });
    uiBoot = false;
  } catch { /* letzter Stand bleibt */ }
}

function openSett(push = true) {
  if ($("#sett")) return;
  if (push && !readSett()) pushView({ sett: true }, "", `${BASE}einstellungen`);
  const el = document.createElement("div"); el.className = "info sett"; el.id = "sett";
  $(".side").append(el); document.body.classList.add("setts");
  redrawSett(); pushState(true); loadFcm(); loadSugg(); loadUntisStatus(); loadWa(); loadIgSt(); loadStt(); loadStatsOverview();
}
function dropSett() {
  clearTimeout(statsOvTimer);
  const el = $("#sett"); if (!el) return;
  document.body.classList.remove("setts");
  el.id = ""; el.classList.add("out"); setTimeout(() => el.remove(), 200);
}
function closeSett() {   // auch von einer Unterseite aus ganz zu (sie hat einen eigenen Verlaufseintrag)
  if (readSett()) { const st = history.state; if (st?.sett) history.go(st.sp ? -2 : -1); else history.replaceState(null, "", urlFor(null)); }
  dropSett();
}
const chatOf = (id) => rowChat(id) || { id, title: "Chat" };
// Nur ändern, was sich geändert hat: Schalter gleiten um, Bilder laden nicht neu, die Seite springt nicht nach oben.
// (Vorher wurde bei jedem Umschalten alles neu gezeichnet – oft mehrmals hintereinander, das sah nach doppeltem Laden aus.)
function morphHtml(el, html) {
  if (el._html === html) return;   // nichts Neues
  el._html = html;
  const t = document.createElement("template"); t.innerHTML = html;
  const box = el.querySelector(".ibody"), y = box?.scrollTop;   // Stelle halten: nie nach oben springen, auch wenn sich Zeilen ändern
  morphKids(el, t.content);
  const nb = el.querySelector(".ibody"); if (nb && y != null && nb.scrollTop !== y) nb.scrollTop = y;
}
function morphKids(a, b) {
  // Elemente mit data-key/data-src (z. B. Bilder in „Medien“) werden über diesen Schlüssel wiedergefunden und nur verschoben –
  // rutscht die Liste durch eine neue Nachricht weiter, lädt so kein Bild neu
  const keyOf = (n) => n.nodeType === 1 ? n.getAttribute("data-key") || n.getAttribute("data-src") : null;
  const keyed = new Map();
  for (const o of a.childNodes) { const k = keyOf(o); if (k && !keyed.has(k)) keyed.set(k, o); }
  const bn = [...b.childNodes];   // Kopie: append/replaceWith nehmen die Knoten aus b heraus
  const want = new Set(bn.map(keyOf).filter(Boolean));
  bn.forEach((n, i) => {
    let o = a.childNodes[i];
    const k = keyOf(n), m = k && keyed.get(k);
    if (m) { if (m !== o) a.insertBefore(m, o || null); o = m; keyed.delete(k); }
    else if (o && keyOf(o) && want.has(keyOf(o)) && keyed.get(keyOf(o)) === o) return a.insertBefore(n, o);   // o wird weiter hinten gebraucht: Neues davor
    else if (o && keyOf(o)) keyed.delete(keyOf(o));
    if (!o) return a.append(n);
    if (o.nodeType !== n.nodeType || o.nodeName !== n.nodeName) return o.replaceWith(n);
    if (n.nodeType !== 1) { if (o.nodeValue !== n.nodeValue) o.nodeValue = n.nodeValue; return; }
    for (const { name } of [...o.attributes]) if (!n.hasAttribute(name)) o.removeAttribute(name);
    for (const { name, value } of n.attributes) if (o.getAttribute(name) !== value) o.setAttribute(name, value);
    if (o.tagName === "INPUT" && o !== document.activeElement) { o.value = n.value; o.checked = n.checked; }
    morphKids(o, n);
  });
  while (a.childNodes.length > bn.length) a.lastChild.remove();
}
function statsOverviewCard(row) {
  const ov = STATS_OVERVIEW;
  if (!ov) return `<div class="icard istat"><div class="ich"><small>Gesamt-Statistiken</small><small class="ist-sync"><span class="ms spin">progress_activity</span>Lädt …</small></div></div>`;
  if (ov.error) return `<div class="icard istat"><div class="ich"><small>Gesamt-Statistiken</small><button class="icon-btn ist-ref" data-s="statsref" title="Erneut laden" aria-label="Aktualisieren"><span class="ms">refresh</span></button></div><p class="ihint ist-err">${esc(ov.error)}</p></div>`;
  const syncing = !!ov.syncing, total = ov.total || 0, totalChats = ov.total_chats || ov.chats || 0;
  if (!ov.chats && !syncing) {
    return `<div class="icard istat"><div class="ich"><small>Gesamt-Statistiken</small><button class="icon-btn ist-ref" data-s="statsref" title="Aktualisieren" aria-label="Aktualisieren"><span class="ms">refresh</span></button></div>
      <p class="ihint">Noch keine echten Nachrichten erfasst. Alle Chats werden automatisch einmalig gespeichert und nur bei neuen Nachrichten aktualisiert.</p></div>`;
  }
  const headR = syncing
    ? `<small class="ist-sync"><span class="ms spin">progress_activity</span>${totalChats ? `${ov.chats}/${totalChats} Chats · ` : ""}${fmtNum(total)} erfasst …</small>`
    : `<span class="ist-head-r"><small>${ov.chats} ${ov.chats === 1 ? "Chat" : "Chats"} · ${fmtNum(total)} Nachrichten</small><button class="icon-btn ist-ref" data-s="statsref" title="Aktualisieren" aria-label="Gesamt-Statistiken aktualisieren"><span class="ms">refresh</span></button></span>`;
  const rMe = ov.reply_mine, rOt = ov.reply_other, sg = ov.starters || {};
  const replySub = (r) => r ? `Median ${fmtDur(r.median_s)} · ${fmtNum(r.n)}×${r.slow ? " (> 6 Std.)" : ""}` : "Noch keine Daten";
  const appRep = (label, r) => `<span class="ist-ar"${r ? ` title="Median ${esc(fmtDur(r.median_s))}${r.slow ? " (> 6 Std.)" : ""}"` : ""}><small>${esc(label)}</small> <b>${r ? `Ø ${fmtDur(r.avg_s)}` : "—"}</b>${r ? ` <small>(${fmtNum(r.n)}×)</small>` : ""}</span>`;
  const nets = (ov.by_network || []).length > 1 ? `<div class="ist-apps">${ov.by_network.map((b) => {
    const hasRep = b.reply_mine || b.reply_other;
    return `<div class="ist-app" data-net="${esc(b.network)}"><div class="ist-app-top"><span class="ist-dot"></span><b>${esc(netName(b.network) || b.network)}</b><span class="ist-app-m">${fmtNum(b.total)} (${fmtPct(b.share_pct)})</span><small>Du ${fmtPct(b.mine_pct)}</small></div>${hasRep ? `<div class="ist-app-rep">${appRep("Du", b.reply_mine)}${appRep("Andere", b.reply_other)}</div>` : ""}</div>`;
  }).join("")}</div>` : "";
  const previewNames = (ov.chat_list || []).slice(0, 3).map((x) => clean(x.title || "Chat")).join(", ") + ((ov.chat_list || []).length > 3 ? ` + ${ov.chat_list.length - 3} weitere` : "");
  const body = total ? `
    <div class="ist-sec">
      <div class="ist-split-h"><span><b>Du</b> ${fmtPct(ov.mine_pct)} <small>(${fmtNum(ov.mine)})</small></span><span><b>Andere</b> ${fmtPct(ov.other_pct)} <small>(${fmtNum(ov.other)})</small></span></div>
      <div class="ist-bar" role="img" aria-label="Nachrichtenanteil gesamt: Du ${fmtPct(ov.mine_pct)}, Andere ${fmtPct(ov.other_pct)}"><span class="ist-me" style="width:${ov.mine_pct}%"></span><span class="ist-ot" style="width:${ov.other_pct}%"></span></div>
    </div>
    <div class="ist-grid">
      <div class="ist-box"><small>Du antwortest</small><b>${rMe ? `Ø ${fmtDur(rMe.avg_s)}` : "—"}</b><span>${esc(replySub(rMe))}</span></div>
      <div class="ist-box"><small>Andere antworten</small><b>${rOt ? `Ø ${fmtDur(rOt.avg_s)}` : "—"}</b><span>${esc(replySub(rOt))}</span></div>
    </div>
    <div class="ist-box wide">
      <div class="ist-wh"><small>Gespräche gestartet</small><small class="ist-sub">nach ≥ ${sg.gap_hours || 6} Std. Pause</small></div>
      <div class="ist-split-h"><span><b>Du</b> ${fmtNum(sg.mine || 0)}× <small>(${fmtPct(sg.mine_pct || 0)})</small></span><span><b>Andere</b> ${fmtNum(sg.other || 0)}× <small>(${fmtPct(sg.other_pct || 0)})</small></span></div>
      <div class="ist-bar sm"><span class="ist-me" style="width:${sg.mine_pct || 0}%"></span><span class="ist-ot" style="width:${sg.other_pct || 0}%"></span></div>
    </div>
    ${nets}` : `<p class="ihint">${syncing ? "Verläufe werden im Hintergrund erfasst …" : "Noch keine echten Nachrichten gespeichert."}</p>`;
  const foot = ov.first_at
    ? `Alle Chats (ohne Snaps) · Seit ${fmtShort.format(new Date(ov.first_at))}${new Date(ov.first_at).getFullYear()}`
    : "Alle Chats (ohne Snaps) · Aktualisiert sich nur bei echten neuen Nachrichten";
  return `<div class="icard istat"><div class="ich"><small>Gesamt-Statistiken</small>${headR}</div>
    ${body}
    ${ov.chats ? row("leaderboard", `Erfasste Chats (${ov.chats})`, esc(previewNames), 'data-s="statslist"', '<span class="ms" aria-hidden="true">chevron_right</span>') : ""}
    <p class="ihint">${esc(foot)}</p></div>`;
}
// Einstellungen: Übersicht → Kategorie-Seiten
const SETT_PAGES = [
  ["benach", "notifications", "Benachrichtigungen", ["push", "muted", "auto"]],
  ["look", "palette", "Darstellung", ["theme", "bg", "pv", "dedupe", "fkeep"]],
  ["chats", "forum", "Chats & Startseite", ["home", "perchat", "labels", "sugg"]],
  ["msgs", "chat", "Nachrichten", ["sched", "stt", "codes"]],
  ["snap", "photo_camera", "Snapchat", ["snap"]],
  ["konten", "hub", "Konten & Dienste", ["untis", "wa", "ig", "fcm"]],
  ["daten", "database", "Daten & Statistiken", ["stats", "keep", "export"]],
  ["tasten", "keyboard", "Tastenkürzel", ["keys"]],
];
const settPage = () => { const m = /^einstellungen\/([a-z]+)/.exec(location.pathname.slice(BASE.length)); return m && m[1] !== "menue" ? m[1] : ""; };
function settOpen(p) { pushView({ ...(history.state || {}), sp: true }, "", `${BASE}einstellungen/${p}`); redrawSett(); }
function settBack() {
  if (history.state?.sp) return history.back();
  history.replaceState(history.state, "", `${BASE}einstellungen`); redrawSett();
}
// Neue Seite (Unterseite auf oder zurück): nach oben, statt die Stelle der vorigen Seite zu halten
// und in die passende Richtung hereinschieben: tiefer von rechts, zurück von links
const pageDepth = (pg) => !pg ? 0 : $("#info") && infoPage() === pg && !INFO_TOP.includes(pg) ? 2 : 1;
function pageTop(el, pg) {
  if (el._pg === pg) return;
  const first = el._pg === undefined, d = pageDepth(pg), dir = d >= (el._pd || 0) ? 1 : -1;
  el._pg = pg; el._pd = d;
  const b = el.querySelector(".ibody"); if (b) b.scrollTop = 0;
  if (first) return;
  el.classList.add("nav");   // ab jetzt kommt die Seite als Ganzes, die Karten nicht noch einzeln
  for (const x of [b, el.querySelector(".ihead > b")]) ani(x, [{ opacity: 0, transform: `translateX(${dir * 32}px)` }, { opacity: 1, transform: "none" }], 260);
}
function redrawSett() {
  const el = $("#sett"); if (!el) return;
  const row = (icon, main, small = "", attrs = "", end = "") => `<button class="irow" ${attrs}><span class="ms">${icon}</span><span class="it"><b>${main}</b>${small ? `<small>${small}</small>` : ""}</span>${end}</button>`;
  const person = (c, small, attrs) => `<button class="irow iperson" ${attrs}>${avatar(clean(c.title || "Chat"), c.av || c.id)}<span class="it"><b>${esc(clean(c.title || "Chat"))}</b><small>${esc(small)}</small></span></button>`;
  const muted = [...MUTES.keys()].filter(isMuted).map(chatOf);
  const auto = [...AUTOREAD.keys()].map(chatOf);
  const pushTxt = { on: "An – neue Nachrichten melden sich auf diesem Gerät", off: "Aus auf diesem Gerät", denied: NATIVE ? "In Android blockiert – in den App-Einstellungen Benachrichtigungen erlauben" : "Im Browser blockiert – dort für diese Seite erlauben", none: "Dieser Browser kann keine Benachrichtigungen" }[PUSH];
  const C = {
    push: `<div class="icard"><small>Benachrichtigungen</small>
      ${row(PUSH === "on" ? "notifications_active" : "notifications_off", "Benachrichtigungen", pushTxt, `data-s="push"${PUSH === "none" ? " disabled" : ""}`, `<span class="sw${PUSH === "on" ? " on" : ""}" aria-hidden="true"></span>`)}
      ${PUSH === "on" ? row("science", "Probemeldung", "Zeigt eine Benachrichtigung auf diesem Gerät", 'data-s="test"') : ""}
      ${PUSH === "on" ? row("edit_note", "„schreibt …“ melden", PREFS.wa_typing_push ? "An – Meldung, sobald jemand in WhatsApp schreibt oder eine Sprachnachricht aufnimmt (nur Einzelchats)" : "Aus – nur echte Nachrichten melden sich", 'data-s="watyping"', `<span class="sw${PREFS.wa_typing_push ? " on" : ""}" aria-hidden="true"></span>`) : ""}
      <p class="ihint">Kostet keinen Akku: Der Server weckt das Handy nur, wenn eine Nachricht kommt.</p></div>`,
    stats: `${statsOverviewCard(row)}`,
    keys: keysCard(row),
    theme: `<div class="icard"><small>Design</small>
      ${row(THEMES[themeOf()][0], "Hell oder dunkel", esc(THEMES[themeOf()][1]), 'data-s="theme"', '<span class="ms" aria-hidden="true">chevron_right</span>')}
      <p class="ihint">Gilt auf diesem Gerät.</p></div>`,
    bg: `<div class="icard"><small>Hintergrund</small>
      ${row("wallpaper", "Für alle Chats", esc(bgAllText()) + (bgOwnImg("*") ? " – antippen zum Ändern" : ""), 'data-s="bgall"', bgOwnImg("*") ? `<span class="bgthumb" style="background-image:url('${esc(BG.get("*"))}')" aria-hidden="true"></span>` : '<span class="ms" aria-hidden="true">chevron_right</span>')}
      ${row("contrast", "Abdunkeln für alle", esc(dimName(BG_DIM)) + (Object.keys(BG_DIMS_OF).length ? ` – ${Object.keys(BG_DIMS_OF).length} Chat(s) mit eigener Stufe` : " – damit die Nachrichten lesbar bleiben"), 'data-s="bgdim"', '<span class="ms" aria-hidden="true">chevron_right</span>')}
      ${Object.keys(BG_DIMS_OF).length ? row("restart_alt", "Eigene Abdunklung überall zurücksetzen", "Dann gilt für alle Chats dieselbe Stufe", 'data-s="bgdimreset"') : ""}
      ${row("blur_on", "Weichzeichnen für alle", esc(blurName(BG_BLUR)) + (Object.keys(BG_BLURS_OF).length ? ` – ${Object.keys(BG_BLURS_OF).length} Chat(s) mit eigener Stufe` : " – wie stark das Bild verschwimmt"), 'data-s="bgblur"', '<span class="ms" aria-hidden="true">chevron_right</span>')}
      ${Object.keys(BG_BLURS_OF).length ? row("restart_alt", "Eigenes Weichzeichnen überall zurücksetzen", "Dann gilt für alle Chats dieselbe Stufe", 'data-s="bgblurreset"') : ""}
      ${row("crop", "Ausschnitt für alle", esc(posName(BG_POS)) + (Object.keys(BG_POSS_OF).length ? ` – ${Object.keys(BG_POSS_OF).length} Chat(s) mit eigenem` : " – wo das Bild am Rand anliegt"), 'data-s="bgpos"', '<span class="ms" aria-hidden="true">chevron_right</span>')}
      ${Object.keys(BG_POSS_OF).length ? row("restart_alt", "Eigenen Ausschnitt überall zurücksetzen", "Dann gilt für alle Chats derselbe", 'data-s="bgposreset"') : ""}
      ${row("contact_page", "Auch in Kontaktinfo", BG_INFO ? "An – der Hintergrund erscheint auch auf der Info-Seite" : "Aus – Info-Seite bleibt schlicht", 'data-s="bginfo"', `<span class="sw${BG_INFO ? " on" : ""}" aria-hidden="true"></span>`)}
      ${row("contrast", "Kontaktinfo abdunkeln", (BG_INFO_DIM == null ? "Wie im Chat" : esc(dimName(BG_INFO_DIM))) + (Object.keys(BG_INFO_DIMS_OF).length ? ` – ${Object.keys(BG_INFO_DIMS_OF).length} Chat(s) mit eigener Stufe` : " – Lesbarkeit auf der Info-Seite"), 'data-s="bginfodim"', '<span class="ms" aria-hidden="true">chevron_right</span>')}
      ${Object.keys(BG_INFO_DIMS_OF).length ? row("restart_alt", "Eigene Info-Abdunklung überall zurücksetzen", "Dann gilt für alle Info-Seiten dieselbe Stufe", 'data-s="bginfodimreset"') : ""}
      ${(() => { const ids = bgChats(); return ids.length ? row("tune", "Einzelne Chats", `${ids.length} mit eigener Einstellung`, 'data-s="bgchats"', '<span class="ms" aria-hidden="true">chevron_right</span>') : ""; })()}
      <p class="ihint">Pro Chat (eigenes Bild, Profilbild, keins, eigene Abdunklung, Info-Hintergrund, bei Zusammenführungen „folgt dem Filter“): oben im Chat auf den Namen → ⋮ → Einstellungen → „Hintergrund &amp; Privat-Modus“. Eigene Bilder und Einstellungen werden über alle Geräte abgeglichen und auf diesem Gerät für den Schnellstart gepuffert.</p></div>`,
    pv: `<div class="icard"><small>Privat-Modus</small>
      ${row(PV.on ? "visibility_off" : "visibility", "Nachrichten unscharf", PV.on ? `An – auch über Strg+Umschalt+P${PV.btn ? " oder das Auge unten" : ""}` : "Aus", 'data-s="pvon"', `<span class="sw${PV.on ? " on" : ""}" aria-hidden="true"></span>`)}
      ${row(PV.btn ? "visibility" : "visibility_off", "Auge in der Leiste unten", PV.btn ? "An – Schnellschalter in der Leiste unten sichtbar" : "Aus – schaltest du hier oder mit Strg+Umschalt+P um", 'data-s="pvbtn"', `<span class="sw${PV.btn ? " on" : ""}" aria-hidden="true"></span>`)}
      ${row("timer", "Wieder unscharf nach", PV.secs ? `${PV.secs} Sekunden` : "Nie – bleibt aufgedeckt, bis die App in den Hintergrund geht", 'data-s="pvsecs"', '<span class="ms" aria-hidden="true">chevron_right</span>')}
      ${row("photo", "Medien unscharf", PV.media ? "An – Fotos, Videos, Sticker und Link-Vorschauen" : "Aus – nur Text", 'data-s="pvmedia"', `<span class="sw${PV.media ? " on" : ""}" aria-hidden="true"></span>`)}
      ${row("account_circle", "Namen und Bilder unscharf", PV.names ? "An – auch Namen und Profilbilder" : "Aus", 'data-s="pvnames"', `<span class="sw${PV.names ? " on" : ""}" aria-hidden="true"></span>`)}
      ${row("power_settings_new", "Beim Öffnen an", PV.start ? "An – nach jedem Start und Neuladen ist der Modus an" : "Aus", 'data-s="pvstart"', `<span class="sw${PV.start ? " on" : ""}" aria-hidden="true"></span>`)}
      ${(() => { const ids = Object.keys(PV.chats || {}), on = ids.filter((id) => PV.chats[id]).length; return ids.length ? row("tune", "Einzelne Chats", esc([on && `${on} immer unscharf`, ids.length - on && `${ids.length - on} nie unscharf`].filter(Boolean).join(" · ")), 'data-s="pvchats"', '<span class="ms" aria-hidden="true">chevron_right</span>') : ""; })()}
      <p class="ihint">Antippen zeigt eine Nachricht kurz (öffnet dabei nichts), am PC reicht die Maus drüber. Wechselst du die App oder den Tab, ist sofort alles wieder unscharf. Benachrichtigungen zeigen dann nur „Neue Nachricht von …“. Eingabefeld und Entwürfe bleiben lesbar. Einzelne Chats stellst du über den Namen oben im Chat → ⋮ → Einstellungen → „Hintergrund &amp; Privat-Modus“ auf immer oder nie unscharf. Gilt auf allen deinen Geräten, in der App wie auf der Webseite.</p></div>`,
    untis: `<div class="icard"><small>WebUntis</small>
      ${UNTIS.on ? row("school", `Verbunden als ${esc(UNTIS.user || "")}`, esc([UNTIS.school, UNTIS.error ? `Gerade nicht erreichbar: ${UNTIS.error}` : `${UNTIS.items.length} ${UNTIS.items.length === 1 ? "Chat" : "Chats"}, ${UNTIS.teachers.length} Lehrkräfte`].filter(Boolean).join(" · ")), 'data-s="untis"')
        + row("logout", "Abmelden", "Die Lehrer-Chats verschwinden aus der Liste", 'data-s="untisoff"')
        : row("login", "Mit WebUntis anmelden", "Nachrichten deiner Lehrkräfte als Chats – lesen, antworten, neu schreiben", 'data-s="untis"')}
      <p class="ihint">Pro Lehrkraft ein Chat. Schreiben antwortet auf ihre letzte Nachricht, gibt es keine, geht eine neue an sie (Betreff = Anfang des Textes). Lehrkräfte ohne Nachrichten findest du über die Suche. Die Anmeldedaten bleiben auf deinem Server.</p></div>`,
    wa: waCard(row),
    ig: igCard(row),
    fcm: `<div class="icard"><small>Android-App</small>
      ${row(FCM.client ? "check_circle" : "upload_file", "google-services.json", FCM.client ? `Hochgeladen – Projekt ${esc(FCM.project)}${FCM.package ? `, App ${esc(FCM.package)}` : ""}` : "Aus Firebase: App hinzufügen → Datei herunterladen", 'data-s="fcmfile" data-k="client"')}
      ${row(FCM.account ? "check_circle" : "key", "Schlüssel des Dienstkontos", FCM.account ? `Hochgeladen – Projekt ${esc(FCM.account_project)}` : "Aus Firebase: Projekteinstellungen → Dienstkonten → Neuen privaten Schlüssel generieren", 'data-s="fcmfile" data-k="account"')}
      ${FCM.client || FCM.account ? row("delete", "Firebase-Dateien entfernen", `${FCM.devices} ${FCM.devices === 1 ? "Gerät" : "Geräte"} angemeldet – werden mit abgemeldet`, 'data-s="fcmdel"') : ""}
      <p class="ihint">${FCM.client && FCM.account && FCM.project !== FCM.account_project ? "Achtung: Die beiden Dateien gehören zu verschiedenen Firebase-Projekten. " : ""}Für Benachrichtigungen in der Android-App. Beide Dateien bleiben auf deinem Server – sie stehen weder im Repo noch in der APK, der Schlüssel wird nie wieder ausgegeben.</p></div>`,
    stt: `<div class="icard"><small>Sprachnachrichten als Text</small>
      ${row("graphic_eq", "Umwandeln mit", PREFS.stt_cf ? `Cloudflare – ${esc(cfName(PREFS.stt_cf))}` : PREFS.stt_local ? `Lokal – ${esc(sttLocal())}` : "Beeper – die Umwandlung von Beeper Desktop", 'data-s="sttengine"', '<span class="ms" aria-hidden="true">chevron_right</span>')}
      ${row("bolt", "Automatisch umwandeln", PREFS.stt_auto ? "An – neue Sprachnachrichten werden von selbst umgewandelt, auch wenn die App zu ist" : "Aus – erst, wenn du auf das Text-Symbol an der Sprachnachricht tippst", 'data-s="sttauto"', `<span class="sw${PREFS.stt_auto ? " on" : ""}" aria-hidden="true"></span>`)}
      <p class="ihint">Jeder Text wird nur einmal umwandandelt und dann auf dem Server gespeichert${STT.saved ? ` (bisher ${STT.saved})` : ""} – er bleibt bei Updates erhalten und steht auf allen Geräten. Automatisch gilt für neue Sprachnachrichten anderer, die nach dem Einschalten kommen (bis 10 Minuten Länge); ältere wandelst du per Antippen um. Lokal läuft auf dem Prozessor und braucht für eine Nachricht einen Moment. Gilt auf allen Geräten.</p></div>`,
    codes: `<div class="icard"><small>Bestätigungscodes</small>
      ${row("mail", "Codes aus Mails", !PREFS.mail_ok ? "Nicht verfügbar – der Mail-Dienst ist nicht eingerichtet (MAIL_URL)" : PREFS.mail_codes ? "An – neue Mails werden nach Codes durchsucht und oben auf der Startseite gezeigt" : "Aus – nur Codes aus Chats erscheinen oben", 'data-s="mailcodes"', `<span class="sw${PREFS.mail_codes ? " on" : ""}" aria-hidden="true"></span>`)}
      ${row("cleaning_services", "Code- & Paket-Chats aufräumen", PREFS.auto_tidy ? "An – Chats, die nur Codes oder Lieferinfos schicken, nie unter „Unbeantwortet“ und nach Ablauf ausgeblendet (unter „Ausgeblendet“)" : "Aus – solche Chats bleiben wie alle anderen", 'data-s="autotidy"', `<span class="sw${PREFS.auto_tidy ? " on" : ""}" aria-hidden="true"></span>`)}
      <p class="ihint">Kommt ein Code per Chat (auch SMS) oder Mail, steht er 3 Minuten oben auf der Startseite zum Kopieren – der Server prüft das auch, wenn die App zu ist. Der Server prüft jede neue Mail, auch wenn die App zu ist, mit derselben einfachen Regel wie im Chat (keine KI). Gilt auf allen Geräten.</p></div>`,
    snap: `<div class="icard"><small>Snapchat</small>
      ${row("photo_camera", "Snaps nicht als neue Nachricht", PREFS.snaps_quiet ? "An – nur Textnachrichten melden sich und schieben den Chat nach oben" : "Aus – jeder Snap zählt wie eine Nachricht", 'data-s="snaps"', `<span class="sw${PREFS.snaps_quiet ? " on" : ""}" aria-hidden="true"></span>`)}
      ${PREFS.snap_open ? row("visibility", "Snaps als gesehen markieren", PREFS.snap_seen === "button" ? "Nur per Knopf – du siehst das Bild, in Snapchat gilt er erst als geöffnet, wenn du am Snap auf „Als gesehen markieren“ tippst" : "Beim Öffnen des Chats – sobald du den Chat öffnest, gilt der Snap in Snapchat als geöffnet", 'data-s="snapseen"', '<span class="ms" aria-hidden="true">chevron_right</span>') : ""}
      ${row("movie", "Video-Stücke zusammenfügen", PREFS.snap_join ? "An – Snapchat teilt lange Videos in Stücke, hier werden sie ein Video" : "Aus – jedes Stück steht einzeln da", 'data-s="snapjoin"', `<span class="sw${PREFS.snap_join ? " on" : ""}" aria-hidden="true"></span>`)}
      <p class="ihint">Gilt auf allen Geräten. Snaps siehst du weiter: im Chat und in der Liste als kleines gelbes Kamera-Zeichen, nur ohne Meldung und ohne Hochrutschen.</p></div>`,
    sched: `<div class="icard"><small>Geplante Nachrichten</small>
      ${SCHED.length ? SCHED.map((x) => person(chatOf(x.chat), `${x.status === "pending" ? "" : "Nicht gesendet · "}${whenText(x.at)}${x.silent && x.status === "pending" ? " · nur wenn du nichts schreibst" : ""} – ${x.text.replace(/\s+/g, " ").slice(0, 60)}`, `data-s="schedgo" data-id="${esc(x.chat)}"`)).join("") : '<p class="ihint">Nichts geplant. Zum Planen im Chat den Senden-Knopf gedrückt halten.</p>'}
      <p class="ihint">Der Dienst schickt sie zur Zeit ab, auch wenn die App zu ist. Bei „nur wenn ich nichts schreibe“ bleibt sie liegen, sobald du bis dahin selbst in den Chat schreibst.</p></div>`,
    dedupe: `<div class="icard"><small>Gleiche Nachrichten</small>
      ${row("filter_none", "Gleiche hintereinander zusammenfassen", dedupeOn() ? "An – z. B. 3-mal derselbe Sticker steht einmal da, mit „3×“" : "Aus – jede Nachricht steht einzeln da", 'data-s="dedupe"', `<span class="sw${dedupeOn() ? " on" : ""}" aria-hidden="true"></span>`)}
      <p class="ihint">Nur wenn dieselbe Person exakt dasselbe direkt hintereinander schickt: gleicher Text, gleiche Bilder, Sticker oder Dateien. Antippen von „3×“ zeigt alle einzeln. Gilt auf diesem Gerät.</p></div>`,
    fkeep: `<div class="icard"><small>Filter im Chat</small>
      ${row("filter_list", "Filter merken", filterKeep() ? "An – der Filter bleibt pro Chat, bis du ihn änderst" : "Aus – der Filter springt auf „Alle Apps“ zurück, sobald du den Chat verlässt", 'data-s="fkeep"', `<span class="sw${filterKeep() ? " on" : ""}" aria-hidden="true"></span>`)}
      <p class="ihint">Den Filter findest du oben rechts in zusammengeführten Chats: Er zeigt dort nur die Nachrichten einer App, zum Beispiel nur WhatsApp. Geschrieben wird dann auch darüber. Gilt auf diesem Gerät.</p></div>`,
    home: `<div class="icard"><small>Startseite</small>
      ${nets().map((n) => row(ORG.nets[n] ? "visibility_off" : "visibility", `${esc(netName(n))}-Chats`, VIS_TEXT[ORG.nets[n] || ""], `data-s="netvis" data-net="${n}"`)).join("")}
      <p class="ihint">Ausgeblendete Chats findest du über den Filter „Ausgeblendet“ und die Suche. Zusammengeführte Chats bleiben immer auf der Startseite – darin schreibst du weiter auch über ein ausgeblendetes Netzwerk. Benachrichtigungen ändert das nicht, dafür gibt es Stummschalten.</p></div>`,
    perchat: `${ORG.chats.length ? `<div class="icard"><small>Eigene Einstellung pro Chat</small>${ORG.chats.map((x) => person(chatOf(x.id).title === "Chat" ? x : chatOf(x.id), VIS_TEXT[x.mode], `data-s="vis" data-id="${esc(x.id)}"`)).join("")}</div>` : ""}`,
    sugg: `<div class="icard"><small>Zusammenführen – Vorschläge</small>
      ${SUGG === null ? '<p class="ihint">Suche …</p>' : SUGG.length ? SUGG.map((sg, i) => `<button class="irow iperson sugg" data-s="sugg" data-n="${i}"><span class="savs">${sg.chats.slice(0, 3).map((x) => netAv(x)).join("")}</span>
        <span class="it"><b>${esc(sg.chats.map((x) => clean(x.title)).filter((t, j, l) => l.indexOf(t) === j).join(" · "))}</b><small>${esc(`${sg.reason} · ${sg.chats.map((x) => netName(x.network)).join(", ")}`)}</small></span><span class="ms">chevron_right</span></button>`).join("")
        : '<p class="ihint">Gerade nichts – dieselbe Person in mehreren Apps findet sich hier, sobald es passt.</p>'}
      ${row("troubleshoot", "Tote Chats prüfen", "Findet nicht mehr erreichbare Konten in zusammengeführten Chats", 'data-s="deadcheck"', '<span class="ms" aria-hidden="true">chevron_right</span>')}
      <p class="ihint">Nach Namen über verschiedene Apps hinweg. Antippen zum Prüfen: abwählen, weitere dazunehmen, Namen geben und speichern.</p></div>`,
    labels: `<div class="icard"><small>Listen</small>
      ${ORG.labels.map((l) => row("label", esc(l.name), `${l.chats.length} ${l.chats.length === 1 ? "Chat" : "Chats"}`, `data-s="label" data-l="${l.id}"`)).join("")}
      ${row("new_label", "Neue Liste", "Zum Beispiel „Tagesmutter“ – erscheint im Filter unten links", 'data-s="labelnew"')}</div>`,
    muted: `<div class="icard"><small>Stummgeschaltet</small>
      ${muted.length ? muted.map((c) => person(c, muteText(c.id), `data-s="mute" data-id="${esc(c.id)}"`)).join("") : '<p class="ihint">Kein Chat stumm. Stummschalten: Chat öffnen, oben auf den Namen → Benachrichtigungen & Lesen.</p>'}</div>`,
    auto: `<div class="icard"><small>Automatisch als gelesen</small>
      ${nets().filter((n) => n !== "ida" && n !== "untis").map((n) => row(ARNET[n] ? "mark_chat_read" : "block", `${esc(netName(n))}-Chats`, esc(AR_TEXT[ARNET[n] || ""]), `data-s="netauto" data-net="${n}"`)).join("")}
      ${auto.map((c) => person(c, `${AR_TEXT[AUTOREAD.get(c.id)]}${AUTOREAD.get(c.id) === "off" && arNet(c.id) ? ` (trotz „${netName(c.network)}-Chats“)` : ""}`, `data-s="auto" data-id="${esc(c.id)}"`)).join("")}
      <p class="ihint">Pro App: alle Chats der App gelten beim Öffnen oder sofort als gelesen – in Beeper und beim Absender, soweit die App das kann. „Sofort“ meldet sich nicht aufs Handy. Einen einzelnen Chat nimmst du über Chat öffnen → oben auf den Namen → Benachrichtigungen & Lesen → „Automatisch als gelesen“ aus oder stellst ihn anders. Zusammengeführte Chats folgen der App-Regel nicht. Gilt auf allen Geräten.</p></div>`,
    keep: `<div class="icard"><small>Chats sichern</small>
      ${row("save", "Chats automatisch sichern", PREFS.auto_keep ? "An – aktive Chats (samt Fotos & Dateien) werden automatisch auf dem Server gesichert und direkt für Statistiken genutzt" : "Aus – Chats werden nur manuell über die Chat-Info gesichert", 'data-s="autokeep"', `<span class="sw${PREFS.auto_keep ? " on" : ""}" aria-hidden="true"></span>`)}
      <p class="ihint">Gesicherte Verläufe bleiben erhalten, auch wenn du ein Konto neu verbindest. Gilt auf allen Geräten.</p></div>`,
    export: `<div class="icard"><small>Export</small>
      ${row("ios_share", "Chats exportieren (anonym)", "Ganzer Verlauf als Datei – User 1, User 2 … statt Namen", 'data-s="export"', '<span class="ms" aria-hidden="true">chevron_right</span>')}
      ${EXPORT?.state === "running" ? row("hourglass_top", "Export läuft …", `Chat ${EXPORT.chat || 1} von ${EXPORT.chats} · ${EXPORT.msgs.toLocaleString("de-DE")} Nachrichten geladen`, "disabled") : ""}
      ${EXPORT?.state === "error" ? row("error", "Export ging nicht", esc(EXPORT.error || ""), 'data-s="export"') : ""}
      ${EXPORT?.state === "done" ? row("download", "Herunterladen", `${esc(EXPORT.name)} · ${EXPORT.total.toLocaleString("de-DE")} Nachrichten · ${EXPORT.size > 1e6 ? (EXPORT.size / 1e6).toFixed(1) + " MB" : Math.max(1, Math.round(EXPORT.size / 1e3)) + " KB"}`, 'data-s="exdl"')
        + row("content_copy", "Als Text kopieren", "Zum Einfügen, zum Beispiel in eine KI", 'data-s="excopy"') + row("open_in_new", "Öffnen", "Im Browser ansehen", 'data-s="exopen"') : ""}
      <p class="ihint">Du wählst die Chats und den Zeitraum. Personen heißen User 1, User 2 … – dieselbe Person hat in allen Chats dieselbe Nummer; Namen im Text, Telefonnummern, E-Mail-Adressen und Links (bis auf die Domain) werden ersetzt. Antworten zeigen, auf welche Nachricht sie sich beziehen (↩ #12), dazu Reaktionen und Sprachnachrichten als Text, soweit umgewandelt. Ein langer Verlauf braucht ein paar Minuten; die Datei bleibt eine Stunde abrufbar.</p></div>`,
  };
  // Übersicht: Kategorien mit kurzer Zusammenfassung; jede öffnet eine eigene Unterseite (…/einstellungen/<seite>, Zurück-Taste führt zurück)
  const pg = settPage(), P = SETT_PAGES.find((x) => x[0] === pg);
  const sum = {
    benach: [PUSH === "on" ? "An" : "Aus", muted.length && `${muted.length} stumm`, auto.length && `${auto.length} automatisch gelesen`].filter(Boolean).join(" · "),
    look: [THEMES[themeOf()][1], bgAllText(), PV.on ? "Privat-Modus an" : "", dedupeOn() ? "Gleiche zusammengefasst" : ""].filter(Boolean).join(" · "),
    chats: [`${ORG.labels.length} ${ORG.labels.length === 1 ? "Liste" : "Listen"}`, SUGG?.length ? `${SUGG.length} Vorschläge zum Zusammenführen` : "", ORG.chats.length ? `${ORG.chats.length} mit eigener Einstellung` : ""].filter(Boolean).join(" · "),
    msgs: [SCHED.length ? `${SCHED.length} geplant` : "Nichts geplant", PREFS.stt_auto ? "Sprachnachrichten automatisch als Text" : "", PREFS.mail_codes ? "Codes aus Mails" : ""].filter(Boolean).join(" · "),
    snap: [PREFS.snaps_quiet ? "Snaps still" : "Snaps wie Nachrichten", PREFS.snap_join ? "Videos zusammengefügt" : ""].filter(Boolean).join(" · "),
    tasten: (() => { const n = Object.keys(keyOverrides()).length; return `${KEY_ACTIONS.length} Kürzel${n ? ` · ${n} angepasst` : ""} · Strg+Leertaste: Suche`; })(),
    konten: [UNTIS.on ? "WebUntis verbunden" : "WebUntis aus", IGST && IGST.status !== "aus" ? `Instagram: ${IG_ST_TEXT[IGST.status] || IGST.status}${IGST.vpn?.configured ? " (VPN)" : ""}` : "", FCM.client && FCM.account ? "Android-Push eingerichtet" : "Android-Push nicht eingerichtet"].filter(Boolean).join(" · "),
    daten: [STATS_OVERVIEW?.chats ? `${STATS_OVERVIEW.chats} Chats in den Statistiken` : "Statistiken", PREFS.auto_keep ? "Automatisch sichern an" : "", EXPORT?.state === "running" ? "Export läuft …" : "Export"].filter(Boolean).join(" · "),
  };
  const view = P ? P[3].map((k) => C[k]).join("\n") : `<div class="icard">${SETT_PAGES.map(([k, ic, t]) => row(ic, t, esc(sum[k] || ""), `data-s="page" data-p="${k}"`, '<span class="ms" aria-hidden="true">chevron_right</span>')).join("")}</div>`;
  morphHtml(el, `<div class="ihead"><button class="icon-btn" data-s="close" aria-label="Zurück"><span class="ms">arrow_back</span></button><b>${P ? esc(P[2]) : "Einstellungen"}</b></div>
  <div class="ibody">
    ${view}
  </div>`);
  pageTop(el, pg);
}
document.addEventListener("click", (e) => {
  const t = e.target.closest("#sett [data-s]"); if (!t) return;
  const a = t.dataset.s, c = t.dataset.id && chatOf(t.dataset.id);
  if (a === "close") return settPage() ? settBack() : closeSett();
  if (a === "page") return settOpen(t.dataset.p);
  if (a === "push") return PUSH === "on" ? pushOff() : pushOn();
  if (a === "test") return pushTest();
  if (a === "statsref") return loadStatsOverview(true);
  if (a === "statslist") {
    const list = STATS_OVERVIEW?.chat_list || [];
    if (!list.length) return;
    return sheetPick(
      list.map((x) => [
        x.id,
        "chat",
        clean(x.title || "Chat"),
        [
          x.network ? x.network.split("|").map(netName).join(", ") : "",
          `${fmtNum(x.total)} Nachrichten`,
          x.reply_mine ? `Du Ø ${fmtDur(x.reply_mine.avg_s)}` : "",
          x.reply_other ? `Ø ${fmtDur(x.reply_other.avg_s)}` : "",
        ].filter(Boolean).join(" · "),
      ]),
      null,
      (id) => { closeSett(); go(id); }
    );
  }
  if (a === "theme") return sheetPick(Object.entries(THEMES).map(([k, [ic, t, sub]]) => [k, ic, t, sub]), themeOf(), (v) => {
    try { localStorage.setItem(THEME_KEY, v); } catch { /* egal */ }
    applyTheme(); redrawSett();
  });
  if (a === "key") return keyRecord(t.dataset.k);
  if (a === "keysreset") return setPrefs({ keys: "" }).then(() => toast("Alle Tastenkürzel auf Standard"));
  if (a === "snaps") return setPref("snaps_quiet", !PREFS.snaps_quiet);
  if (a === "autokeep") return setPref("auto_keep", !PREFS.auto_keep);
  if (a === "watyping") return setPref("wa_typing_push", !PREFS.wa_typing_push);
  if (a === "autotidy") return setPref("auto_tidy", !PREFS.auto_tidy);
  if (a === "mailcodes") { if (!PREFS.mail_ok) return toast("Der Mail-Dienst ist nicht eingerichtet (MAIL_URL)"); return setPref("mail_codes", !PREFS.mail_codes).then(loadCodes); }
  if (a === "fcmfile") return fcmUpload(t.dataset.k);
  if (a === "fcmdel") return fcmRemove();
  if (a === "snapjoin") return setPref("snap_join", !PREFS.snap_join);
  if (a === "snapseen") return sheetPick([["open", "visibility", "Beim Öffnen des Chats", "Wie in Snapchat: Chat auf, Snap gilt als geöffnet"],
    ["button", "touch_app", "Nur per Knopf", "Du siehst das Bild sofort; der Absender sieht „geöffnet“ erst, wenn du am Snap auf „Als gesehen markieren“ tippst"]],
    PREFS.snap_seen || "open", (v) => setPrefs({ snap_seen: v }));
  if (a === "sttengine") { loadStt(); return sttMenu(); }
  if (a === "sttauto") return setPref("stt_auto", !PREFS.stt_auto);
  if (a === "fkeep") return setFilterKeep(!filterKeep());
  if (a === "dedupe") { try { localStorage.setItem(DEDUPE_KEY, dedupeOn() ? "0" : "1"); } catch { /* egal */ } DUP_OPEN.clear(); drawMsgs({ keepTop: true }); return redrawSett(); }
  if (a === "bgall") return bgMenu("*");
  if (a === "bgdim") return bgDimMenu(null);
  if (a === "bgdimreset") return bgResetDims();
  if (a === "bgblur") return bgBlurMenu(null);
  if (a === "bgblurreset") return bgResetBlurs();
  if (a === "bgpos") return bgPosMenu(null);
  if (a === "bgposreset") return bgResetPoss();
  if (a === "bginfo") { BG_INFO = !BG_INFO; lsPut("chats-bg-info", BG_INFO); uiPush({ bg: { info: BG_INFO } }); bgApply(); redrawInfo(); return redrawSett(); }
  if (a === "bginfodim") return bgInfoDimMenu(null);
  if (a === "bginfodimreset") return bgResetInfoDims();
  if (a === "bgchats") return sheetPick(bgChats().map((id) => [id, "wallpaper", clean(chatOf(id).title || "Chat"), [bgText(id), id in BG_DIMS_OF && `abgedunkelt: ${dimName(BG_DIMS_OF[id])}`, id in BG_BLURS_OF && `weichgezeichnet: ${blurName(BG_BLURS_OF[id])}`, id in BG_POSS_OF && `Ausschnitt: ${posName(BG_POSS_OF[id])}`, id in BG_INFOS_OF && `Kontaktinfo: ${BG_INFOS_OF[id] ? "an" : "aus"}`, id in BG_INFO_DIMS_OF && `Info-Abdunklung: ${dimName(BG_INFO_DIMS_OF[id])}`, BG_FOLLOW[id] && "folgt dem Filter"].filter(Boolean).join(" · ") + " – antippen setzt zurück"]), null, (id) => bgReset(id));
  if (a === "pvon") return pvSet({ on: !PV.on });
  if (a === "pvbtn") return pvSet({ btn: !PV.btn });
  if (a === "pvmedia") return pvSet({ media: !PV.media });
  if (a === "pvnames") return pvSet({ names: !PV.names });
  if (a === "pvstart") return pvSet({ start: !PV.start });
  if (a === "pvchats") return sheetPick(Object.keys(PV.chats).map((id) => [id, PV.chats[id] ? "visibility_off" : "lock_open", clean(chatOf(id).title || "Chat"), `${PV_CHAT_TEXT[PV.chats[id] ? 1 : 0]} – antippen setzt auf „Wie überall“`]), null, (id) => { const chats = { ...PV.chats }; delete chats[id]; pvSet({ chats }); });
  if (a === "pvsecs") return sheetPick(PV_SECS.map(([v, t]) => [String(v), "timer", t, v ? `Nach ${v} Sekunden wieder unscharf` : "Bis die App in den Hintergrund geht"]), String(PV.secs), (v) => pvSet({ secs: +v }));
  if (a === "schedgo") { closeSett(); return go(t.dataset.id); }
  if (a === "untis") return untisLogin();
  if (a === "walogin") return waLogin();
  if (a === "iglogin") return igLogin();
  if (a === "igcookie") return igLogin(true);
  if (a === "igcode") return igsCode().then(() => setTimeout(loadIgSt, 4000));
  if (a === "igvpn") return igVpnUp();
  if (a === "igvpnpaste") return igVpnPaste();
  if (a === "igvpnoff") return sure("VPN-Profil entfernen?", "Instagram sieht dann wieder die IP des Servers. Ein Wechsel der IP kann Instagram auffallen.", "Entfernen", true).then((ok) => ok && igVpnOff());
  if (a === "waoff") return sure("Von WhatsApp abmelden?", "IDA Chats zeigt dann keine Status und kein „online“ mehr. Das Gerät verschwindet auch am Handy unter „Verknüpfte Geräte“. Deine Chats in Beeper bleiben.", "Abmelden", true).then((ok) => ok && waOff());
  if (a === "untisoff") return sure("Von WebUntis abmelden?", "Die Lehrer-Chats verschwinden aus der Liste. In WebUntis selbst bleibt alles.", "Abmelden", true).then((ok) => ok && untisOff());
  if (a === "mute") return muteMenu(c);
  if (a === "auto") return autoReadMenu(c);
  if (a === "netauto") return netAutoReadMenu(t.dataset.net);
  if (a === "netvis") return netVisMenu(t.dataset.net);
  if (a === "vis") return visMenu(c);
  if (a === "label") return labelMenu(ORG.labels.find((l) => l.id === t.dataset.l));
  if (a === "labelnew") return labelNew();
  if (a === "sugg") { const sg = SUGG?.[+t.dataset.n]; if (sg) suggSheet(sg); }
  if (a === "deadcheck") return loadDead();
  if (a === "export") return EXPORT?.state === "running" ? toast("Der Export läuft noch") : chatPick({ title: "Welche Chats exportieren?", verb: "Weiter", multi: true }, exportSheet);
  if (a === "exdl") return exportGet("dl");
  if (a === "excopy") return exportGet("copy");
  if (a === "exopen") return exportGet("open");
});
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && $("#sett") && !$("#ctx")) closeSett(); });
// Tipp auf eine Meldung bei offener App: den Chat öffnen
navigator.serviceWorker?.addEventListener("message", (e) => {
  if (e.data?.type !== "open") return;
  const m = /^\/chat\/([^/]+)/.exec(e.data.url || ""); go(m ? decodeURIComponent(m[1]) : null);
});
// Chat geöffnet: seine Meldungen in der Leiste wegräumen
// In der Android-App über die Brücke; gelesen auf einem anderen Gerät oder in Beeper nimmt der Server sie dort weg (push.py → dismiss).
async function clearNotes(id) {
  try { window.IDAChatsNative?.dismiss?.(id); } catch { /* ältere App */ }
  try { for (const n of await (await navigator.serviceWorker.ready).getNotifications({ tag: `chat-${id}` })) n.close(); } catch { /* egal */ }
}

// Firebase-Dateien für die Android-App: Stand anzeigen, hochladen, entfernen
let FCM = { client: false, account: false, project: "", account_project: "", package: "", devices: 0 };
async function loadFcm() { try { FCM = await api("/fcm"); redrawSett(); } catch { /* bleibt */ } }
// Sprachnachrichten als Text: Zustand des lokalen Whisper-Dienstes (Modell bereit/lädt) und wie viele Texte gespeichert sind
let STT = { configured: false, status: "", model: "", error: "", saved: 0 };
const STT_STATE = { bereit: "bereit", "lädt": "lädt noch das Modell", fehler: "Fehler beim Modell", offline: "gerade nicht erreichbar", aus: "nicht eingerichtet" };
const sttLocal = () => `Whisper ${STT.model || "large-v3-turbo"} auf deinem Server${STT.status ? ` · ${STT_STATE[STT.status] || STT.status}` : ""}`;
// Cloudflare Workers AI (wie bei IDA Voice): die Modelle kommen aus IDA, dort liegen auch die Zugangsdaten
let STTCF = { available: false, models: [] };
const cfName = (id) => (STTCF.models.find((m) => m.id === id) || {}).name || id.replace(/^@cf\/[^/]+\//, "");
async function loadStt() {
  const [l, c] = await Promise.allSettled([api("/stt/local"), api("/stt/cloud")]);
  if (l.status === "fulfilled") STT = l.value;
  if (c.status === "fulfilled") STTCF = c.value;
  redrawSett();
}
function sttMenu() {
  const cf = STTCF.models.map((m) => [m.id, "cloud_sync", `Cloudflare · ${m.name}`, STTCF.available ? `${m.description || ""}${m.cost ? ` · ${m.cost}` : ""}` : "Nicht eingerichtet (Cloudflare-Zugang in IDA fehlt)"]);
  sheetPick([["beeper", "cloud", "Beeper", "Die Umwandlung von Beeper Desktop – Beeper schaltet sie bald ab"],
    ["local", "memory", "Lokal mit Whisper", STT.configured ? sttLocal() : "Nicht eingerichtet (WHISPER_URL im Dienst fehlt)"], ...cf],
  PREFS.stt_cf || (PREFS.stt_local ? "local" : "beeper"), (v) => {
    if (v.startsWith("@cf/") && !STTCF.available) return toast("Cloudflare ist in IDA nicht eingerichtet");
    setPrefs(v.startsWith("@cf/") ? { stt_cf: v } : { stt_cf: "", stt_local: v === "local" });
  });
}
function fcmUpload(kind) {
  const inp = document.createElement("input"); inp.type = "file"; inp.accept = "application/json,.json";
  inp.onchange = async () => {
    const f = inp.files?.[0]; if (!f) return;
    if (f.size > 20000) return toast("Die Datei ist zu groß – das ist nicht die richtige");
    try {
      FCM = await api(`/fcm/${kind}`, { method: "PUT", body: await f.text() }); redrawSett();
      toast(kind === "client" ? "google-services.json gespeichert" : "Schlüssel gespeichert");
      if (NATIVE && FCM.client && PUSH === "on") nativePushOn(true);
    } catch (e) { toast(`Ging nicht: ${e.message}`); }
  };
  inp.click();
}
async function fcmRemove() {
  try { FCM = await api("/fcm", { method: "DELETE" }); localStorage.removeItem(FCM_KEY); NATIVE?.pushOff(); redrawSett(); pushState(true); toast("Firebase-Dateien entfernt"); }
  catch (e) { toast(`Ging nicht: ${e.message}`); }
}
// WebUntis: Schule suchen, Benutzername und Passwort – der Server prüft die Anmeldung sofort (chats/app/untis.py)
async function loadUntisStatus() { try { const d = await api("/untis"); UNTIS = { ...UNTIS, ...d }; saveUntis(); redrawSett(); } catch { /* bleibt */ } }
function untisLogin() {
  closeMenu();
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  let pick = UNTIS.on ? { name: UNTIS.school, school: "", server: UNTIS.server } : null, qT;
  d.innerHTML = `<div class="ctx-back"></div><form class="sheet namesheet untissheet"><b>Mit WebUntis anmelden</b>
    <label class="search"><span class="ms">search</span><input name="q" placeholder="Schule suchen (Name oder Ort)" autocomplete="off" enterkeyhint="search"></label>
    <div class="uschools" id="uschools"></div>
    <label class="search"><span class="ms">person</span><input name="user" placeholder="Benutzername" autocomplete="username" autocapitalize="off" value="${esc(UNTIS.user || "")}"></label>
    <label class="search"><span class="ms">key</span><input name="pw" type="password" placeholder="Passwort" autocomplete="current-password"></label>
    <button class="btn" type="submit">Anmelden</button></form>`;
  const f = d.querySelector("form"), box = d.querySelector("#uschools"), q = f.q;
  const drawPick = () => { box.innerHTML = pick ? `<button type="button" class="irow on" data-u="re"><span class="ms">check_circle</span><span class="it"><b>${esc(pick.name)}</b><small>${esc(pick.address || pick.server)}</small></span></button>` : ""; };
  drawPick();
  q.oninput = () => { clearTimeout(qT); qT = setTimeout(async () => {
    const v = q.value.trim(); if (v.length < 3) return drawPick();
    try {
      const r = await api(`/untis/schools?q=${encodeURIComponent(v)}`); if (q.value.trim() !== v) return;
      box.innerHTML = r.items.length ? r.items.map((x, i) => `<button type="button" class="irow" data-u="${i}"><span class="ms">school</span><span class="it"><b>${esc(x.name)}</b><small>${esc(x.address || x.server)}</small></span></button>`).join("")
        : `<p class="ihint">${esc(r.hint || "Keine Schule gefunden – anders schreiben oder den Ort dazu")}</p>`;
      box.onclick = (e) => { const b = e.target.closest("[data-u]"); if (!b || b.dataset.u === "re") return; pick = r.items[+b.dataset.u]; q.value = ""; drawPick(); f.user.focus(); };
    } catch (e) { box.innerHTML = `<p class="ihint">${esc(e.message)}</p>`; }
  }, 300); };
  f.onsubmit = async (e) => {
    e.preventDefault();
    if (!pick?.school && !(UNTIS.on && pick)) { toast("Erst die Schule suchen und antippen"); return q.focus(); }
    if (!f.user.value.trim() || !f.pw.value) { toast("Benutzername und Passwort fehlen"); return; }
    const btn = f.querySelector("button[type=submit]"); btn.disabled = true; btn.textContent = "Melde an …";
    try {
      const r = await api("/untis", { method: "PUT", body: JSON.stringify({ server: pick.server, school: pick.school || UNTIS.school_login || "", school_name: pick.name || "", user: f.user.value.trim(), password: f.pw.value }) });
      UNTIS = { ...UNTIS, ...r, teachers: [] }; saveUntis(); closeMenu(); toast("Mit WebUntis verbunden"); loadUntis(); redrawSett();
    } catch (err) { btn.disabled = false; btn.textContent = "Anmelden"; toast(err.message); }
  };
  d.querySelector(".ctx-back").onclick = closeMenu;
  document.body.append(d); setTimeout(() => (pick ? f.user : q).focus(), 60);
}
async function untisOff() {
  try { await api("/untis", { method: "DELETE" }); UNTIS = { on: false, items: [], teachers: [] }; saveUntis(); drawList(); redrawSett(); toast("Von WebUntis abgemeldet"); }
  catch (e) { toast(`Ging nicht: ${e.message}`); }
}
async function loadPrefs() {
  try { await loadPrefs0(); } finally { loadCodes(); }
}
async function loadPrefs0() {
  try { const was = [PREFS.snap_join, PREFS.stt_auto]; PREFS = { ...PREFS, ...(await api("/prefs")) }; redrawSett(); if ((was[0] !== PREFS.snap_join || was[1] !== PREFS.stt_auto) && $("#msgs") && S.msgs.length) drawMsgs(); } catch { /* bleibt */ }
}
async function setPrefs(obj) {   // mehrere auf einmal (z. B. Umwandeln mit: Cloudflare-Modell und lokal aus)
  const was = PREFS; PREFS = { ...PREFS, ...obj }; redrawSett();
  try { PREFS = { ...PREFS, ...(await api("/prefs", { method: "PUT", body: JSON.stringify(obj) })) }; }   // redrawSett danach ändert nur, was der Dienst anders sieht
  catch (e) { PREFS = was; toast(`Ging nicht: ${e.message}`); }
  redrawSett();
}
async function setPref(k, v) {
  const was = PREFS[k]; PREFS = { ...PREFS, [k]: v }; redrawSett();
  try { PREFS = { ...PREFS, ...(await api("/prefs", { method: "PUT", body: JSON.stringify({ [k]: v }) })) }; loadChats({ quiet: true }); }
  catch (e) { PREFS = { ...PREFS, [k]: was }; toast(`Ging nicht: ${e.message}`); }
  redrawSett(); if ((k === "snap_join" || k === "stt_auto") && $("#msgs") && S.msgs.length) drawMsgs();
}

// ---------------- Stummschalten (nur Benachrichtigungen; Beeper bleibt unberührt) ----------------
function isMuted(id) { const u = MUTES.get(id); return u !== undefined && (u === 0 || u > Date.now()); }
function muteText(id) {
  const u = MUTES.get(id); if (!u) return "Bis du es aufhebst";
  const d = new Date(u); return `Bis ${d.toDateString() === new Date().toDateString() ? "" : `${fmtShort.format(d)}, `}${fmtTime.format(d)} Uhr`;
}
async function loadMutes() {
  try { const r = await api("/mutes"); MUTES = new Map(r.items.map((x) => [x.id, x.until * 1000])); drawList(); redrawSett(); } catch { /* bleibt */ }
}
function redrawInfo() { const el = $("#info"), c = cur(); if (el && c) { morphHtml(el, infoHtml(c, ABOUT.get(c.id)?.d)); pageTop(el, infoPage()); bgInfoApply(); } redrawSett(); }
async function setMute(c, hours) {
  const was = MUTES.get(c.id);
  if (hours === null) MUTES.delete(c.id); else MUTES.set(c.id, hours ? Date.now() + hours * 36e5 : 0);
  drawList(); redrawInfo();
  try {
    if (hours === null) await api(`/chats/${encodeURIComponent(c.id)}/mute`, { method: "DELETE" });
    else { const r = await api(`/chats/${encodeURIComponent(c.id)}/mute`, { method: "PUT", body: JSON.stringify({ hours }) }); MUTES.set(c.id, r.until * 1000); }
    toast(hours === null ? "Stummschaltung aufgehoben" : `Stumm ${hours === 1 ? "für 1 Stunde" : hours ? `für ${hours} Stunden` : "bis du es aufhebst"}`);
  } catch (e) { if (was === undefined) MUTES.delete(c.id); else MUTES.set(c.id, was); toast(`Ging nicht: ${e.message}`); }
  drawList(); redrawInfo();
}
function muteMenu(c) {
  closeMenu();
  const on = isMuted(c.id), d = document.createElement("div");
  d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet">
    ${on ? `<button data-m="off"><span class="ms">notifications</span>Stummschaltung aufheben<small>${esc(muteText(c.id))}</small></button>` : ""}
    <button data-m="1"><span class="ms">schedule</span>1 Stunde</button>
    <button data-m="8"><span class="ms">bedtime</span>8 Stunden</button>
    <button data-m="0"><span class="ms">notifications_off</span>Bis ich es aufhebe</button></div>`;
  d.addEventListener("click", (e) => {
    const m = e.target.closest("[data-m]")?.dataset.m; closeMenu();
    if (m === "off") setMute(c, null); else if (m !== undefined) setMute(c, +m);
  });
  document.body.append(d);
}
// ---------------- Automatisch als gelesen (pro Chat; "Sofort" erledigt der Dienst, auch ohne offene App) ----------------
const AR_TEXT = { "": "Aus – du markierst selbst", off: "Aus – du markierst selbst", open: "Beim Öffnen des Chats", always: "Sofort, auch ohne Öffnen (keine Benachrichtigung)" };
const arOwn = (id) => AUTOREAD.get(id) || AUTOREAD.get(grpOf(id)?.id) || "";   // eigene Einstellung des Chats ("off" zählt mit)
const arNet = (id) => { const c = known(id); return !c || c.merged || grpOf(id) || ownChat(id) || String(c.network).includes("|") ? "" : ARNET[netKey(c.network)] || ""; };   // wie alle Chats der App (Zusammengeführte folgen ihr nicht)
const arOf = (id) => { const o = arOwn(id); return o ? (o === "off" ? "" : o) : arNet(id); };   // wirksam: "", "open" oder "always"
function autoRead() { const c = cur(); if (c && (arOf(c.id) || ownChat(c.id)) && left(c) && document.visibilityState === "visible") markRead(c); }
async function loadAutoRead() {
  try { const r = await api("/autoread"); AUTOREAD = new Map(r.items.map((x) => [x.id, x.mode])); ARNET = r.nets || {}; autoRead(); redrawSett(); } catch { /* bleibt */ }
}
async function setAutoRead(c, mode) {
  const was = arOwn(c.id);
  if (mode) AUTOREAD.set(c.id, mode); else AUTOREAD.delete(c.id);
  redrawInfo();
  try {
    await api(`/chats/${encodeURIComponent(c.id)}/autoread`, { method: "PUT", body: JSON.stringify({ mode }) });
    toast(mode === "open" ? "Automatisch gelesen: beim Öffnen" : mode === "always" ? "Automatisch gelesen: sofort" : !mode && arNet(c.id) ? `Wie alle ${netName(c.network)}-Chats` : "Automatisch gelesen aus");
    if (arOf(c.id)) autoRead();
  } catch (e) { if (was) AUTOREAD.set(c.id, was); else AUTOREAD.delete(c.id); toast(`Ging nicht: ${e.message}`); }
  redrawInfo();
}
function autoReadMenu(c) {
  closeMenu();
  const own = arOwn(c.id), net = arNet(c.id), d = document.createElement("div");
  d.className = "ctx"; d.id = "ctx";
  // Gibt es eine Regel für die ganze App, heißt „keine eigene Einstellung“ = „wie alle“ und „Aus“ nimmt den Chat davon aus
  const items = [...(net ? [["", "settings", `Wie alle ${netName(c.network)}-Chats`, AR_TEXT[net]]] : []), [net ? "off" : "", "block", "Aus", AR_TEXT[""]],
    ["open", "visibility", "Beim Öffnen", AR_TEXT.open], ["always", "bolt", "Sofort", AR_TEXT.always]];
  const on = own === "off" && !net ? "" : own;
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet">${items.map(([k, ic, t, sm]) =>
    `<button data-r="${k}"${k === on ? ' class="on"' : ""}><span class="ms">${k === on ? "check" : ic}</span>${t}<small>${esc(sm)}</small></button>`).join("")}</div>`;
  d.addEventListener("click", (e) => {
    const r = e.target.closest("[data-r]")?.dataset.r; closeMenu();
    if (r !== undefined && r !== own) setAutoRead(c, r);
  });
  document.body.append(d);
}
// Ganze App (z. B. alle SMS-Chats): gilt auf allen Geräten, Zusammengeführte folgen ihr nicht; ein Chat kann sich mit „Aus“ ausnehmen
async function setNetAutoRead(net, mode) {
  const was = ARNET[net] || "";
  if (mode) ARNET[net] = mode; else delete ARNET[net];
  redrawSett(); redrawInfo();
  try {
    await api(`/nets/${net}/autoread`, { method: "PUT", body: JSON.stringify({ mode }) });
    toast(mode ? `${netName(net)}: automatisch gelesen – ${mode === "open" ? "beim Öffnen" : "sofort"}` : `${netName(net)}: automatisch gelesen aus`);
    autoRead();
  } catch (e) { if (was) ARNET[net] = was; else delete ARNET[net]; toast(`Ging nicht: ${e.message}`); }
  redrawSett(); redrawInfo();
}
function netAutoReadMenu(n) {
  sheetPick([["", "block", "Aus", AR_TEXT[""]], ["open", "visibility", "Beim Öffnen", `Jeder ${netName(n)}-Chat gilt beim Öffnen als gelesen`],
    ["always", "bolt", "Sofort", `Neue ${netName(n)}-Nachrichten gelten gleich als gelesen – ohne Benachrichtigung`]], ARNET[n] || "", (mode) => setNetAutoRead(n, mode));
}
// ---------------- Startseite, Listen, Archiv ----------------
// Netzwerke für die Einstellungen: alle, die in geladenen oder gemerkten Chats vorkommen, plus die schon eingestellten
const nets = () => [...new Set([...[...DIR.values(), ...S.chats].map((c) => netKey(c.network)), ...Object.keys(ORG.nets)].filter(Boolean))].sort((a, b) => netName(a).localeCompare(netName(b)));
async function orgCall(path, body, method = "PUT") {
  try { const r = await api(path, { method, body: body ? JSON.stringify(body) : undefined }); orgSet(r); return r; }
  catch (e) { toast(`Ging nicht: ${e.message}`); loadOrg(); return null; }
}
function sheetPick(items, now, done) {   // kleines Auswahl-Blatt: [[Wert, Symbol, Titel, Hinweis], …]
  closeMenu();
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  // Symbol links, Titel und Erklärung untereinander, das Gewählte grün hinterlegt mit Häkchen rechts
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet picksheet">${items.map(([k, ic, t, sm]) =>
    `<button data-v="${esc(k)}"${k === now ? ' class="on" aria-current="true"' : ""}><span class="ms">${ic}</span><span class="pk-t"><b>${esc(t)}</b>${sm ? `<small>${esc(sm)}</small>` : ""}</span>${k === now ? '<span class="ms pk-ok">check</span>' : ""}</button>`).join("")}</div>`;
  d.addEventListener("click", (e) => { const v = e.target.closest("[data-v]")?.dataset.v; closeMenu(); if (v !== undefined && v !== now) done(v); });
  document.body.append(d);
}
// Chats anonym exportieren (chats/app/export.py): Chats gewählt → Zeitraum, Format, „Ich“ → Auftrag im Dienst, Fortschritt in den Einstellungen
let EXPORT = null;
function exportSheet(chats, opt = { days: 0, format: "txt", me: false }) {
  closeMenu();
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  const opts = (key, list) => list.map(([v, ic, t, sm]) => `<button class="fwd-row ${opt[key] === v ? "on" : ""}" data-k="${key}" data-v="${v}"><span class="av"><span class="ms">${ic}</span></span><span class="fwd-t">${esc(t)}${sm ? `<small>${esc(sm)}</small>` : ""}</span>${tick(opt[key] === v)}</button>`).join("");
  const draw = () => {
    d.innerHTML = `<div class="ctx-back"></div><div class="sheet fwd gset"><div class="fwd-top"><b>Anonym exportieren · ${chats.length} ${chats.length === 1 ? "Chat" : "Chats"}</b><button class="icon-btn" data-x="close" aria-label="Schließen"><span class="ms">close</span></button></div>
    <div class="fwd-list">
      <div class="gset-h">Wie weit zurück?</div>
      ${opts("days", [[0, "history", "Alles", "So weit Beeper den Verlauf hat"], [365, "calendar_month", "Letztes Jahr", ""], [90, "date_range", "Letzte 3 Monate", ""], [30, "today", "Letzte 30 Tage", ""]])}
      <div class="gset-h">Format</div>
      ${opts("format", [["txt", "description", "Text", "Gut lesbar, eine Zeile pro Nachricht"], ["json", "data_object", "JSON", "Zum Weiterverarbeiten"]])}
      <div class="gset-h">Du selbst</div>
      ${opts("me", [[false, "person", "Auch anonym", "Du bist „User 1“"], [true, "face", "Als „Ich“", "Alle anderen bleiben anonym"]])}
    </div>
    <div class="sugg-btns"><button class="btn fwd-go">Exportieren</button></div></div>`;
  };
  draw();
  d.addEventListener("click", async (e) => {
    if (e.target.closest("[data-x=close]") || e.target.classList.contains("ctx-back")) return closeMenu();
    const o = e.target.closest("[data-k]");
    if (o) { const k = o.dataset.k, v = o.dataset.v; opt = { ...opt, [k]: k === "days" ? +v : k === "me" ? v === "true" : v }; return draw(); }
    if (!e.target.closest(".fwd-go")) return;
    closeMenu();
    const ids = [...new Set(chats.map((c) => c.id))];
    try { EXPORT = await api("/export", { method: "POST", body: JSON.stringify({ chats: ids, ...opt }) }); }
    catch (err) { return toast(`Export ging nicht: ${err.message}`); }
    redrawSett(); toast("Export läuft – den Fortschritt siehst du in den Einstellungen"); exportPoll();
  });
  document.body.append(d);
}
async function exportPoll() {
  if (!EXPORT || EXPORT.state !== "running") return;
  await new Promise((r) => setTimeout(r, 1000));
  try { EXPORT = await api(`/export/${EXPORT.id}`); } catch (e) { EXPORT = { ...EXPORT, state: "error", error: e.message }; }
  redrawSett();
  if (EXPORT.state === "done") toast(`Export fertig: ${EXPORT.total.toLocaleString("de-DE")} Nachrichten`, () => { if (!$("#sett")) openSett(); });
  else if (EXPORT.state === "error") toast(`Export ging nicht: ${EXPORT.error}`);
  else exportPoll();
}
async function exportGet(how) {
  if (EXPORT?.state !== "done") return;
  const url = `${API}/export/${EXPORT.id}/file`;
  if (how === "open") return window.open(`${url}?inline=1`, "_blank");
  if (how === "dl") { const a = document.createElement("a"); a.href = url; a.download = EXPORT.name; document.body.append(a); a.click(); a.remove(); return; }
  try {
    const r = await fetch(url, { credentials: "same-origin", cache: "no-store" });
    if (!r.ok) throw new Error(r.status === 404 ? "abgelaufen – bitte neu exportieren" : `HTTP ${r.status}`);
    await navigator.clipboard.writeText(await r.text()); toast("Export kopiert");
  } catch (e) { toast(`Kopieren ging nicht: ${e.message}`); }
}
function visMenu(c) {
  const net = netVis(c), own = ownVis(c);
  const items = [
    ...(net ? [["", "settings", `Wie alle ${netName(c.network)}-Chats`, VIS_TEXT[net]]] : []),
    [net ? "show" : "", "visibility", "Immer zeigen", ""],
    ["new", "mark_chat_unread", "Nur bei neuen Nachrichten", "Sonst nur über den Filter „Ausgeblendet“"],
    ["hidden", "visibility_off", "Ausblenden", "Nie auf der Startseite"]];
  sheetPick(items, net ? own : own === "show" ? "" : own, async (mode) => {
    const r = await orgCall(`/chats/${encodeURIComponent(c.id)}/vis`, { mode, title: clean(c.title || ""), network: c.merged ? "" : c.network || "" });
    if (r) toast(mode === "hidden" ? `${clean(c.title)} ausgeblendet – zu finden unter „Ausgeblendet“` : mode === "new" ? `${clean(c.title)} erscheint nur noch bei neuen Nachrichten` : `${clean(c.title)} wieder auf der Startseite`);
  });
}
function netVisMenu(n) {
  sheetPick([["", "visibility", "Immer zeigen", ""], ["new", "mark_chat_unread", "Nur bei neuen Nachrichten", ""], ["hidden", "visibility_off", "Ausblenden", "Nie auf der Startseite"]],
    ORG.nets[n] || "", (mode) => orgCall(`/nets/${n}/vis`, { mode }));
}
// Rückfrage im Stil der App (kein confirm(): das zeigt die WebView der Android-App nicht zuverlässig) → Promise<true|false>
function sure(title, text, yes, danger = false) {
  closeMenu();
  return new Promise((res) => {
    const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
    d.innerHTML = `<div class="ctx-back"></div><div class="sheet namesheet sure"><b>${esc(title)}</b>${text ? `<p>${esc(text)}</p>` : ""}
      <div class="sure-btns"><button class="btn ghost" data-s="0" type="button">Abbrechen</button><button class="btn ${danger ? "danger" : ""}" data-s="1" type="button">${esc(yes)}</button></div></div>`;
    d.addEventListener("click", (e) => {
      const b = e.target.closest("[data-s]");
      if (!b && !e.target.classList.contains("ctx-back")) return;
      if (b?.dataset.s === "1" && danger && !b.dataset.armed) {   // Gefährlich: zweite Bestätigung, erst der zweite Tipp führt es aus
        b.dataset.armed = "1"; b.disabled = true; setTimeout(() => (b.disabled = false), 600);
        b.textContent = `Wirklich ${yes.toLowerCase()}?`;
        const p = d.querySelector(".sure p") || d.querySelector(".sure b").insertAdjacentElement("afterend", document.createElement("p"));
        p.textContent = "Bist du sicher? Das lässt sich nicht rückgängig machen. Zum Bestätigen nochmal tippen.";
        return;
      }
      closeMenu(); res(b?.dataset.s === "1");
    });
    document.body.append(d);
  });
}
function nameSheet(title, value, done) {   // Eingabe für einen Namen (kein prompt(): das kann die WebView der Android-App nicht)
  closeMenu();
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><form class="sheet namesheet"><b>${esc(title)}</b><label class="search"><span class="ms">label</span><input maxlength="40" value="${esc(value)}" placeholder="Name, z. B. Tagesmutter" autocomplete="off" enterkeyhint="done"></label><button class="btn" type="submit">Speichern</button></form>`;
  const inp = d.querySelector("input");
  d.querySelector("form").onsubmit = (e) => { e.preventDefault(); const v = inp.value.trim(); if (!v) return inp.focus(); closeMenu(); done(v); };
  d.querySelector(".ctx-back").onclick = closeMenu;
  document.body.append(d); setTimeout(() => inp.focus(), 60);
}
function labelNew(c = null) {
  nameSheet("Neue Liste", "", async (name) => {
    const r = await orgCall("/labels", { name }, "POST"); if (!r) return;
    if (c) await orgCall(`/labels/${r.created}/chats/${encodeURIComponent(c.id)}`, { on: true, title: clean(c.title || ""), network: c.merged ? "" : c.network || "" });
    toast(c ? `${clean(c.title)} ist jetzt in „${name}“` : `Liste „${name}“ angelegt – lange auf einen Chat drücken, um ihn hinzuzufügen`);
  });
}
function labelPick(c) {   // Chat in Listen an- und abhaken
  closeMenu();
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  const draw = () => `<div class="ctx-back"></div><div class="sheet">${ORG.labels.map((l) => { const on = inLabel(l, c);
      return `<button data-l="${l.id}" class="${on ? "on" : ""}"><span class="ms">${on ? "check_box" : "check_box_outline_blank"}</span>${esc(l.name)}<small>${l.chats.length}</small></button>`; }).join("")}
    <button data-l="+"><span class="ms">new_label</span>Neue Liste …</button></div>`;
  d.innerHTML = draw();
  d.addEventListener("click", async (e) => {
    if (e.target.classList.contains("ctx-back")) return closeMenu();
    const id = e.target.closest("[data-l]")?.dataset.l; if (!id) return;
    if (id === "+") return labelNew(c);
    const l = ORG.labels.find((x) => x.id === id); if (!l) return;
    const on = !inLabel(l, c), ids = on ? [c.id] : [c.id, ...(c.merged || []).map((m) => m.id)].filter((x) => l.chats.some((y) => y.id === x));
    for (const x of ids) await orgCall(`/labels/${id}/chats/${encodeURIComponent(x)}`, { on, title: clean(c.title || ""), network: c.merged ? "" : c.network || "" });
    if (d.isConnected) d.innerHTML = draw();
  });
  document.body.append(d);
}
function labelMenu(l) {
  if (!l) return;
  sheetPick([["open", "filter_list", "Anzeigen", "Als Filter in der Liste"], ["rename", "edit", "Umbenennen", ""], ["del", "delete", "Liste löschen", "Die Chats bleiben, nur die Liste geht"]], "", (a) => {
    if (a === "open") { closeSett(); return setFilter(`l:${l.id}`); }
    if (a === "rename") return nameSheet("Liste umbenennen", l.name, (name) => orgCall(`/labels/${l.id}`, { name }));
    if (a === "del") orgCall(`/labels/${l.id}`, null, "DELETE").then((r) => r && toast(`Liste „${l.name}“ gelöscht`));
  });
}
async function archiveChat(c, on) {
  const ids = new Set([c.id, ...(c.merged || []).map((m) => m.id)]), before = S.chats;
  S.chats = S.chats.filter((x) => !ids.has(x.id)); drawList();
  try {
    await api(`/chats/${encodeURIComponent(c.id)}/archive`, { method: "POST", body: JSON.stringify({ archived: on }) });
    toast(on ? `${clean(c.title)} archiviert · Tippen macht es rückgängig` : `${clean(c.title)} zurück im Posteingang`, on ? () => archiveChat(c, false) : null);
    if (!on) loadChats({ quiet: true });
    if (S.id === c.id && on) back();
  } catch (e) { S.chats = before; drawList(); toast(`Ging nicht: ${e.message}`); }
}
// ---------------- Chat löschen und Chats sichern (chats/app/keep.py) ----------------
async function deleteChat(c) {
  const k = keptOf(c.id);
  if (!await sure(`${clean(c.title || "Chat")} löschen?`, `Der Chat verschwindet aus der Liste und wird in Beeper archiviert. Schreibt jemand neu, ist er wieder da.${k ? " Die Sicherung bleibt." : ""}`, "Löschen", true)) return;
  const ids = new Set([c.id, ...(c.merged || []).map((m) => m.id)]), before = S.chats;
  S.chats = S.chats.filter((x) => !ids.has(x.id)); drawList(); cacheList();
  try {
    await api(`/chats/${encodeURIComponent(c.id)}/hide`, { method: "POST", body: JSON.stringify({ at: c.at || "" }) });
    toast(`${clean(c.title || "Chat")} gelöscht`);
    if (S.id === c.id) { if ($("#info")) closeInfo(); back(); }
  } catch (e) { S.chats = before; drawList(); toast(`Löschen ging nicht: ${e.message}`); }
}
async function deleteKept(k) {
  if (!k) return;
  if (!await sure("Sicherung löschen?", `Der gesicherte Verlauf von ${clean(k.title || "Chat")} (${k.n || 0} Nachrichten) samt Bildern, Videos und Sprachnachrichten ist dann weg. Das lässt sich nicht rückgängig machen.`, "Endgültig löschen", true)) return;
  try {
    await api(`/kept/${encodeURIComponent(k.id)}`, { method: "DELETE" });
    KEPT = KEPT.filter((x) => x.id !== k.id); KEEPJOB.delete(k.orig); saveKept();
    toast("Sicherung gelöscht"); drawList(); redrawInfo();
    if (S.id === k.id) { if ($("#info")) closeInfo(); back(); }
  } catch (e) { toast(`Löschen ging nicht: ${e.message}`); }
}
async function loadKept() {
  try {
    const d = await api("/kept");
    KEPT = d.items || []; saveKept();
    for (const [id, j] of Object.entries(d.jobs || {})) { KEEPJOB.set(id, j); if (j.state === "running" || j.state === "files") pollKeep(id); }
    drawList(); redrawInfo();
  } catch { /* letzter Stand bleibt */ }
}
async function keepChat(c) {
  const id = c.id, j = KEEPJOB.get(id);
  if (j && (j.state === "running" || j.state === "files")) return;
  try { KEEPJOB.set(id, await api(`/kept/${encodeURIComponent(id)}`, { method: "POST" })); redrawInfo(); toast("Chat wird gesichert – das läuft im Hintergrund weiter"); pollKeep(id); }
  catch (e) { toast(`Sichern ging nicht: ${e.message}`); }
}
async function pollKeep(id) {
  if (KEEPPOLL.has(id)) return; KEEPPOLL.add(id);
  try {
    for (let n = 0, miss = 0; n < 1800 && miss < 20; n++) {   // höchstens eine Stunde
      await new Promise((ok) => setTimeout(ok, document.hidden ? 10000 : 2000));
      let j; try { j = await api(`/kept/${encodeURIComponent(id)}/job`); miss = 0; } catch { miss++; continue; }
      KEEPJOB.set(id, j);
      if (j.kept) { KEPT = [...KEPT.filter((x) => x.orig !== id), { ...j.kept, gone: keptOf(id)?.gone || false }]; saveKept(); }
      redrawInfo();
      if (j.state === "done") { toast(`${clean(j.kept?.title || "Chat")} gesichert: ${j.msgs} Nachrichten`); return; }
      if (j.state === "error") { toast(`Sichern ging nicht: ${j.error || "Fehler"}`); return; }
      if (j.state === "none") return;
    }
  } finally { KEEPPOLL.delete(id); }
}
function keepCard(c) {
  const row = (icon, main, small, attrs, cls = "") => `<button class="irow ${cls}" ${attrs}><span class="ms">${icon}</span><span class="it"><b>${main}</b>${small ? `<small>${small}</small>` : ""}</span></button>`;
  const when = (k) => k?.saved ? `${new Date(k.saved * 1000).toLocaleDateString("de-DE")} ${fmtTime.format(new Date(k.saved * 1000))}` : "";
  if (isKept(c.id)) {
    const k = keptOf(c.id) || c;
    return `<div class="icard"><small>Gesicherter Chat</small>
      ${row("inventory_2", `${k.n || 0} Nachrichten · ${k.files || 0} Dateien`, `Gesichert am ${when(k)} – nur lesen. Beeper kennt den Chat nicht mehr.`, "")}
      ${row("delete_forever", "Sicherung löschen", "Verlauf und Dateien endgültig löschen", 'data-i="kdel"', "danger")}</div>`;
  }
  if (ownChat(c.id)) return "";
  const k = keptOf(c.id), j = KEEPJOB.get(c.id), busy = j && (j.state === "running" || j.state === "files");
  const sub = busy ? (j.state === "files" ? `Dateien ${j.files_done || 0} von ${j.files_total || 0} …` : `${j.msgs || 0} Nachrichten gelesen …`)
    : j?.state === "error" ? `Ging nicht: ${esc(j.error || "Fehler")} – tippen zum Wiederholen`
    : k ? `${k.n} Nachrichten, gesichert am ${when(k)} – tippen für Neues` : "Ganzen Verlauf samt Bildern hier speichern. Bleibt, auch wenn du das Konto neu verbindest.";
  return `<div class="icard"><small>Sichern und löschen</small>
    ${row(busy ? "hourglass_top" : k ? "inventory_2" : "save", busy ? "Wird gesichert …" : k ? "Sicherung aktualisieren" : "Chat sichern", sub, busy ? "" : 'data-i="keep"')}
    ${k && !busy ? row("delete_forever", "Sicherung löschen", "", 'data-i="kdel"', "danger") : ""}
    ${row("delete", "Chat löschen", "Aus der Liste nehmen, bis eine neue Nachricht kommt", 'data-i="del"', "danger")}</div>`;
}
loadAutoRead();
loadMutes();
loadPrefs();
uiLoad();
if (readMenu()) history.replaceState(history.state, "", menuBase());   // Neuladen mit offenem Menü: das Menü ist weg, die Adresse auch
route();
if (readLsrch()) showLsrch(true);
if (readSett()) openSett(false);
try { const c = JSON.parse(localStorage.getItem(LIST_KEY) || "[]"); if (c.length) { S.primary = c; if (!S.chats.length && !S.q && S.f !== "archive") { S.chats = c; S.next = null; drawList(); } } } catch { /* egal */ }
if (S.f !== "all") try { fbtnState(); } catch { /* Filter-Knopf fehlt */ }
loadChats(S.chats.length ? { quiet: true, keep: false } : {});
loadOrg(); loadFlags(); loadNames(); loadOwnAv(); loadDrafts(); loadBm(); loadKept();
addEventListener("pagehide", flushDrafts);
live(!document.hidden);

// ---------------- Tastatur am Handy ----------------
// Ohne das schiebt die Tastatur (vor allem am iPhone) die ganze Seite samt Kopfzeile nach oben. Die Seite wird stattdessen auf den sichtbaren Bereich gesetzt.
if (window.visualViewport && matchMedia("(pointer: coarse)").matches) {
  const vv = visualViewport;
  const fit = () => {
    const open = innerHeight - vv.height > 120 || vv.offsetTop > 0;
    document.body.style.setProperty("--vvh", `${vv.height}px`);
    document.body.style.setProperty("--vvt", `${vv.offsetTop}px`);
    const was = document.body.classList.contains("kb");
    document.body.classList.toggle("kb", open);
    { const ta = $("#txt"); if (ta?.value) fitTxt(ta); }   // iPhone: nur der sichtbare Bereich ändert sich, kein „resize“ am Fenster
    if (open) { scrollTo(0, 0); if (!was && atBottom) { const b = $("#msgs"); if (b) requestAnimationFrame(() => { b.scrollTop = b.scrollHeight; }); } }
  };
  vv.addEventListener("resize", fit); vv.addEventListener("scroll", fit);
}
loadPins();
loadSched();
loadMerges();
loadBdays();
setInterval(() => { if (!document.hidden) loadBdays(); }, 3600e3);   // stündlich: neue Einträge in Google und der Tageswechsel
document.addEventListener("visibilitychange", () => { if (!document.hidden && Date.now() - bdayT > 3600e3) loadBdays(); });
if (NATIVE) { const p = NATIVE.pendingChat(); if (p) go(p); }   // App über eine Meldung gestartet: gleich in den Chat

// ---------------- Tastenkürzel ----------------
// Feste Standards, jede Aktion lässt sich unter Einstellungen → Tastenkürzel neu belegen oder abschalten. Die Abweichungen liegen im Dienst
// (Einstellung „keys“, JSON {aktion: "Ctrl+Shift+KeyX" | ""}) und gelten so auf allen Geräten. Strg = Cmd auf dem Mac.
// Jedes Kürzel braucht Strg oder Alt (sonst würde es beim Tippen stören) – außer F1–F12.
const KEY_ACTIONS = [
  ["search", "search", "Chats durchsuchen", "Ctrl+Space", () => { if (S.id && matchMedia("(max-width: 860px)").matches) back(); $("#sbtn").click(); setTimeout(() => $("#q")?.focus(), 30); }],
  ["chatsearch", "manage_search", "Im Chat suchen", "Ctrl+Shift+KeyF", () => S.id && openSearch()],
  ["input", "edit", "Ins Eingabefeld", "Ctrl+KeyI", () => { const ta = $("#txt"); if (ta) { ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); } }],
  ["ai", "rate_review", "KI-Assistent", "Ctrl+KeyJ", () => $("#aiBtn") && !$("#aiBtn").hidden && aiSheet()],
  ["next", "keyboard_arrow_down", "Nächster Chat", "Alt+ArrowDown", () => keyStep(1)],
  ["prev", "keyboard_arrow_up", "Vorheriger Chat", "Alt+ArrowUp", () => keyStep(-1)],
  ["unread", "mark_chat_unread", "Nächster ungelesener Chat", "Alt+Shift+ArrowDown", () => keyStep(1, true)],
  ["read", "done_all", "Chat als gelesen markieren", "Alt+KeyR", () => S.id && cur() && markRead(cur())],
  ["info", "info", "Chat-Info", "Alt+KeyI", () => S.id && openInfo()],
  ["close", "close", "Chat schließen", "Alt+KeyW", () => S.id && back()],
  ["ida", "smart_toy", "Chat mit Ida", "Ctrl+Shift+KeyA", () => $("#idabtn")?.click()],
  ["filter", "filter_list", "Filter", "Ctrl+Shift+KeyL", () => $("#fbtn")?.click()],
  ["privat", "visibility_off", "Privat-Modus an/aus", "Ctrl+Shift+KeyP", () => pvToggle()],
  ["theme", "contrast", "Hell/Dunkel umschalten", "Ctrl+Shift+KeyD", () => { const l = document.body.classList.contains("light"); try { localStorage.setItem(THEME_KEY, l ? "dark" : "light"); } catch { /* egal */ } applyTheme(); if ($("#sett")) redrawSett(); }],
  ["settings", "settings", "Einstellungen", "Ctrl+Comma", () => openSett()],
  ["help", "keyboard", "Tastenkürzel anzeigen", "Ctrl+Slash", () => { openSett(); settOpen("tasten"); }],
];
const keyOverrides = () => { try { const o = JSON.parse(PREFS.keys || "{}"); return o && typeof o === "object" ? o : {}; } catch { return {}; } };
const keyOf = (k) => { const o = keyOverrides(), a = KEY_ACTIONS.find((x) => x[0] === k); return k in o ? o[k] : a?.[3] || ""; };
const KEY_NAMES = { Space: "Leertaste", Comma: ",", Period: ".", Slash: "/", Minus: "-", Equal: "=", Backquote: "^", Semicolon: "Ö", Quote: "Ä", BracketLeft: "Ü",
  BracketRight: "+", Backslash: "#", IntlBackslash: "<", ArrowUp: "↑", ArrowDown: "↓", ArrowLeft: "←", ArrowRight: "→", Enter: "Enter", Backspace: "⌫", Delete: "Entf",
  Tab: "Tab", Home: "Pos1", End: "Ende", PageUp: "Bild↑", PageDown: "Bild↓", Escape: "Esc" };
const IS_MAC = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
const keyParts = (c) => (c ? c.split("+") : []).map((p) => p === "Ctrl" ? (IS_MAC ? "⌘" : "Strg") : p === "Shift" ? (IS_MAC ? "⇧" : "Umschalt") : p === "Alt" ? (IS_MAC ? "⌥" : "Alt")
  : KEY_NAMES[p] || p.replace(/^Key/, "").replace(/^Digit/, "").replace(/^Numpad/, "Num "));
const keyLabel = (c) => keyParts(c).join(IS_MAC ? "" : "+");
const keyChips = (c) => c ? `<span class="kbd">${keyParts(c).map((x) => `<kbd>${esc(x)}</kbd>`).join("")}</span>` : '<span class="kbd off">Aus</span>';
function comboOf(e) {
  if (["ControlLeft", "ControlRight", "ShiftLeft", "ShiftRight", "AltLeft", "AltRight", "MetaLeft", "MetaRight", "AltGraph"].includes(e.code) || !e.code) return "";
  const mods = [(e.ctrlKey || e.metaKey) && "Ctrl", e.shiftKey && "Shift", e.altKey && "Alt"].filter(Boolean);
  if (!mods.some((m) => m === "Ctrl" || m === "Alt") && !/^F\d{1,2}$/.test(e.code)) return "";   // nur Umschalt + Taste: würde beim Tippen stören
  return [...mods, e.code].join("+");
}
function keyStep(dir, unreadOnly = false) {
  const rows = [...document.querySelectorAll("#list .ptile, #list .row")].filter((r) => !unreadOnly || r.classList.contains("unread"));
  if (!rows.length) return unreadOnly && toast("Keine ungelesenen Chats");
  const all = [...document.querySelectorAll("#list .ptile, #list .row")], i = all.findIndex((r) => r.dataset.id === S.id);
  const next = unreadOnly ? rows.find((r) => all.indexOf(r) > i) || rows[0] : all[Math.max(0, Math.min(all.length - 1, i < 0 ? 0 : i + dir))];
  if (next && next.dataset.id !== S.id) { go(next.dataset.id); next.scrollIntoView({ block: "nearest" }); }
}
let keyRec = null;   // offenes Aufnahme-Blatt: dann keine Kürzel auslösen
document.addEventListener("keydown", (e) => {
  if (keyRec || e.repeat || e.isComposing) return;
  const c = comboOf(e); if (!c) return;
  const a = KEY_ACTIONS.find((x) => keyOf(x[0]) === c); if (!a) return;
  if ($("#ctx") && a[0] !== "search") return;   // Menü/Blatt offen: nicht dazwischenfunken
  e.preventDefault(); e.stopPropagation();
  a[4]();
}, true);
function keysCard(row) {
  const o = keyOverrides();
  return `<div class="icard"><small>Tastenkürzel</small>
    ${KEY_ACTIONS.map(([k, ic, t, def]) => row(ic, esc(t), k in o ? `Angepasst · Standard: ${esc(keyLabel(def))}` : "", `data-s="key" data-k="${k}"`, keyChips(keyOf(k)))).join("")}
    ${Object.keys(o).length ? row("restart_alt", "Alle auf Standard", "Deine Anpassungen löschen", 'data-s="keysreset"') : ""}
    <p class="ihint">Antippen und die neue Kombination drücken. Sie braucht Strg${IS_MAC ? " (⌘)" : ""} oder Alt, oder eine F-Taste. Gilt auf allen deinen Geräten.</p></div>`;
}
function keyRecord(k) {
  const a = KEY_ACTIONS.find((x) => x[0] === k); if (!a) return;
  closeMenu();
  let got = "";
  const d = document.createElement("div"); d.className = "ctx"; d.id = "ctx";
  d.innerHTML = `<div class="ctx-back"></div><div class="sheet keyrec"><div class="kr-t"><span class="ms">${a[1]}</span><b>${esc(a[2])}</b></div>
    <div class="kr-box" aria-live="polite">${keyChips(keyOf(k))}<small>Drück jetzt die neue Tastenkombination …</small></div>
    <div class="kr-btns"><button data-r="def">Standard</button><button data-r="off">Aus</button><button data-r="cancel">Abbrechen</button><button data-r="ok" class="kr-ok" disabled>Speichern</button></div></div>`;
  const box = d.querySelector(".kr-box"), ok = d.querySelector(".kr-ok");
  const save = (v) => {
    const o = { ...keyOverrides() };
    const clash = v && KEY_ACTIONS.find((x) => x[0] !== k && keyOf(x[0]) === v);
    if (clash) o[clash[0]] = "";   // doppelt geht nicht: die andere Aktion ist dann aus
    if (v === a[3]) delete o[k]; else o[k] = v;
    close();
    setPrefs({ keys: JSON.stringify(o) }).then(() => toast(clash ? `${a[2]}: ${keyLabel(v)} – „${clash[2]}“ ist jetzt aus` : v ? `${a[2]}: ${keyLabel(v)}` : `${a[2]}: aus`));
  };
  const onKey = (e) => {
    if (e.key === "Escape" && !e.ctrlKey && !e.altKey && !e.metaKey) { e.preventDefault(); e.stopPropagation(); return close(); }
    e.preventDefault(); e.stopPropagation();
    const c = comboOf(e); if (!c) { box.querySelector("small").textContent = "Strg oder Alt dazu drücken (oder eine F-Taste)"; return; }
    got = c; ok.disabled = false;
    const clash = KEY_ACTIONS.find((x) => x[0] !== k && keyOf(x[0]) === c);
    box.innerHTML = `${keyChips(c)}<small>${clash ? `Ist schon „${esc(clash[2])}“ – Speichern schaltet es dort aus` : "Speichern oder nochmal drücken"}</small>`;
  };
  const close = () => { removeEventListener("keydown", onKey, true); keyRec = null; d.remove(); };
  keyRec = d;
  addEventListener("keydown", onKey, true);
  d.addEventListener("click", (e) => {
    const r = e.target.closest("[data-r]")?.dataset.r;
    if (e.target.classList.contains("ctx-back") || r === "cancel") return close();
    if (r === "def") return save(a[3]);
    if (r === "off") return save("");
    if (r === "ok" && got) return save(got);
  });
  document.body.append(d);
}
