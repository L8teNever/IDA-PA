// Einstellungen → Lautsprecher: der Lautsprecher-Server (ida-speaker) mit seinen Räumen (ein ESP32-Board = ein Raum).
// IDA reicht dessen Schnittstelle unter /api/v1/speaker durch; die Seite fragt alle 2 s den Zustand ab, solange sie offen ist.
import { api } from "../../api.js";
import { $, esc, toast } from "../../ui/dom.js";
import { PALETTE } from "../../store.js";
import { subHead } from "./index.js";
import * as flashPage from "./speaker-flash.js";
import * as photosPage from "./speaker-photos.js";
import * as routinesPage from "./speaker-routines.js";
import * as sdPage from "./speaker-sd.js";

const STATE = { idle: "bereit", muted: "stumm", connecting: "verbindet", listening: "hört zu", talking: "spricht" };
let latestFw = "";   // Firmware, die zum Installieren bereitliegt (Flash-Container)
const time = (s) => new Date(s * 1000).toLocaleTimeString("de-DE", { hour: "2-digit", minute: "2-digit", second: "2-digit" });

// Ein Raum als Karte: oben Name und Zustand, darunter Lautstärke (mit Stumm), was gerade läuft, die Knöpfe.
// Bearbeiten und Technik (Firmware, Pegel, Protokoll) liegen eingeklappt darunter.
function roomHtml(r) {
  const P = PALETTE.blau;
  return `<div class="pcard sp-room" data-room="${esc(r.id)}">
    <div class="sp-head">
      <span class="sp-ic" style="background:${P["--container"]};color:${P["--accent"]}"><span class="ms" data-f="icon">speaker</span></span>
      <div class="sp-title"><b data-f="title"></b><small data-f="conn"></small></div>
      <span class="sp-state" data-f="state"></span>
    </div>
    <div class="sp-vol">
      <button class="icon-btn" data-act="mute" aria-label="Stumm"><span class="ms" data-f="muteIcon">volume_up</span></button>
      <input data-vol type="range" min="0" max="100" step="5" aria-label="Lautstärke">
      <b data-f="volVal"></b>
    </div>
    <div class="sp-chips" data-f="chips"></div>
    <div class="btn-row" data-f="talk">
      <button class="es-btn primary" data-act="start"><span class="ms">mic</span>Mit Stella sprechen</button>
      <button class="es-btn" data-act="stop"><span class="ms">stop_circle</span>Beenden</button>
    </div>
    <div data-f="said" class="sp-said"></div>
    <details class="sp-more"><summary><span class="ms">edit</span>Raum bearbeiten</summary>
      <div class="fld-row">
        <label class="fld"><span>Name</span><input data-in="name" autocomplete="off"></label>
        <label class="fld"><span>Gerätename bei IDA</span><input data-in="device_name" autocomplete="off"></label>
      </div>
      <label class="fld"><span>Anweisungen an Stella nur für diesen Raum</span><textarea data-in="prompt" rows="3" placeholder="z. B. Ich bin im Wohnzimmer, das Licht heißt Stehlampe."></textarea></label>
      <div class="sgrp" style="margin:6px 0 6px">Standort, damit IDA sich hier von sich aus melden kann</div>
      <div class="fld-row">
        <label class="fld"><span>Breitengrad</span><input data-in="lat" inputmode="decimal" autocomplete="off" placeholder="48.838600"></label>
        <label class="fld"><span>Längengrad</span><input data-in="lon" inputmode="decimal" autocomplete="off" placeholder="9.859000"></label>
        <label class="fld"><span>Umkreis (m)</span><input data-in="radius_m" type="number" min="20" max="5000" step="10"></label>
      </div>
      <p class="sub-intro" style="margin:0 0 8px" data-f="geoHint"></p>
      <label class="fld"><span>Eigener Schlüssel (nur wenn dieser Raum einen anderen braucht)</span><input data-in="device_key" type="password" placeholder="wie alle Räume" autocomplete="new-password" data-lpignore="true"></label>
      <div class="btn-row">
        <button class="es-btn primary" data-act="save"><span class="ms">save</span>Speichern</button>
        <button class="es-btn" data-act="here"><span class="ms">my_location</span>Standort vom Handy</button>
        <button class="es-btn danger" data-act="del"><span class="ms">delete</span>Raum löschen</button>
      </div>
    </details>
    <details class="sp-more"><summary><span class="ms">monitoring</span>Technik & Protokoll</summary>
      <div class="kv"><span>Firmware</span><b data-f="fw"></b></div>
      <div class="kv"><span>Letztes Gespräch</span><b data-f="last"></b></div>
      <div class="kv" data-f="levelsRow"><span>Mikrofon-Pegel</span><b class="mono" data-f="levels"></b></div>
      <pre class="mono sp-log" data-f="log"></pre>
    </details>
  </div>`;
}

function fillRoomInputs(card, r) {
  for (const k of ["name", "device_name", "prompt"]) card.querySelector(`[data-in="${k}"]`).value = r[k] ?? "";
  const has = r.lat || r.lon;
  card.querySelector('[data-in="lat"]').value = has ? r.lat : "";
  card.querySelector('[data-in="lon"]').value = has ? r.lon : "";
  card.querySelector('[data-in="radius_m"]').value = r.radius_m ?? 150;
  card.querySelector('[data-f="geoHint"]').textContent = has
    ? "IDA meldet sich hier nur, wenn dein Handy im Umkreis ist. Mehrere Räume am selben Ort: der zuletzt benutzte gewinnt."
    : "Ohne Standort meldet sich IDA hier nie von sich aus. Stell dich an den Lautsprecher und tippe auf „Standort vom Handy“.";
}

// Zustand als kurzes Wort mit Farbe (wie der Ring am Board)
const STATE_UI = {
  idle: ["bereit", "#81c995"], muted: ["stumm", "#f28b82"], connecting: ["verbindet", "#fdd663"],
  listening: ["hört zu", "#7fd3ff"], talking: ["spricht", "#81c995"],
};

function updateRoom(card, r) {
  const f = (k) => card.querySelector(`[data-f="${k}"]`);
  f("title").textContent = r.name;
  f("icon").textContent = r.screen ? "tv_displays" : "speaker";
  const old = r.firmware && latestFw && flashPage.cmpVersion(r.firmware, latestFw) < 0;
  f("conn").innerHTML = (r.connected ? "verbunden" : "offline") + (r.screen ? " · mit Display" : "")
    + (old ? ` · <a href="/einstellungen/lautsprecher/flash">Update ${esc(latestFw)}</a>` : "");
  const [word, color] = !r.connected ? ["offline", "#8e9099"] : r.ringing ? ["klingelt", "#7fd3ff"] : (STATE_UI[r.state] || [STATE[r.state] || r.state, "#8e9099"]);
  const st = f("state");
  st.textContent = word;
  st.style.setProperty("--c", color);
  // Lautstärke: nicht überschreiben, solange jemand den Regler bewegt (oder gerade losgelassen hat)
  const vol = card.querySelector("[data-vol]");
  if (!vol.dataset.busy) { vol.value = r.volume; f("volVal").textContent = `${r.volume} %`; }
  vol.style.setProperty("--p", `${vol.value}%`);
  f("muteIcon").textContent = r.muted ? "volume_off" : r.volume < 40 ? "volume_down" : "volume_up";
  card.querySelector('[data-act="mute"]').classList.toggle("on", !!r.muted);
  card.querySelector('[data-act="mute"]').setAttribute("aria-label", r.muted ? "Nicht mehr stumm" : "Stumm");
  // Was gerade los ist, als kleine Chips: Musik, Timer, Handy
  const sp = r.spotify || {};
  const chip = (icon, text, title = "") => `<span class="chip-s" title="${esc(title)}"><span class="ms">${icon}</span>${esc(text)}</span>`;
  const chips = [];
  if (sp.error) chips.push(chip("music_off", "Spotify: Fehler", sp.error));
  else if (sp.running && sp.playing) chips.push(chip("music_note", `${sp.track}${sp.artist ? ` – ${sp.artist}` : ""}`));
  else if (sp.running) chips.push(chip("music_note", "Spotify bereit", `als „${sp.name}“`));
  for (const t of r.timers || []) chips.push(chip("timer", `${t.label} · ${time(t.due).slice(0, 5)}`));
  const ph = r.phone || {};
  if (r.screen) chips.push(ph.present == null ? chip("smartphone", "kein Handy gekoppelt", "am Display: Einstellungen → Handy")
    : chip(ph.present ? "smartphone" : "phonelink_off", `${ph.name || "Handy"} ${ph.present ? "da" : "weg"}`));
  f("chips").innerHTML = chips.join("");
  f("talk").hidden = !r.connected;
  f("said").innerHTML = r.texts.map((t) => `<div><b>${esc(t.who)}:</b> ${esc(t.text)}</div>`).join("");
  f("fw").innerHTML = `${esc(r.firmware || "unbekannt")}${old ? ` · <a href="/einstellungen/lautsprecher/flash">Update auf ${esc(latestFw)} per USB</a>` : ""}`;
  f("last").textContent = r.last_result || "noch keins";
  const lv = r.stats || {};
  f("levelsRow").hidden = !Array.isArray(lv.rms);
  if (Array.isArray(lv.rms)) f("levels").textContent = `RMS ${lv.rms.join(" / ")} · Spitze ${(lv.peak || []).join(" / ")}${lv.wakes != null ? ` · Wake ${lv.wakes}` : ""}`;
  f("log").textContent = r.logs.join("\n");
  card._room = r;
}

// ---------------- Spotify: Anmeldung, was läuft, alle Geräte ----------------
const SP_ICON = { Smartphone: "smartphone", Computer: "computer", Speaker: "speaker", TV: "tv", Tablet: "tablet" };

// Schlüssel nur senden, wenn ihn jemand getippt hat: Passwort-Manager füllen sonst ein gespeichertes Passwort ein
// (Autofill löst weder keydown noch paste aus, Tippen und Einfügen schon)
const typed = (el) => (el && el.dataset.typed ? el.value : "");
for (const ev of ["keydown", "paste"]) {
  document.addEventListener(ev, (e) => { if (e.target.matches?.('input[type="password"]')) e.target.dataset.typed = "1"; }, true);
}

function spotifyHtml(s) {
  if (!s.configured) return `<div class="kv"><span>Spotify</span><b>nicht eingerichtet (SPOTIFY_CLIENT_ID in der .env)</b></div>`;
  const login = (text) => `<div class="btn-row"><a class="es-btn primary" href="/api/v1/spotify/login"><span class="ms">login</span>${text}</a></div>`;
  if (!s.logged_in) return `<p class="sub-intro" style="margin:0">Noch nicht angemeldet.</p>${login("Bei Spotify anmelden")}`;
  const n = s.now || {};
  const btn = (a, icon, label) => `<button class="es-btn" data-sp="${a}" aria-label="${label}" title="${label}"><span class="ms">${icon}</span></button>`;
  return `${s.streaming ? "" : `<p class="sub-intro" style="margin:0">${esc(s.error)}</p>${login("Neu anmelden")}`}
    <div class="kv"><span>${n.laeuft ? "Läuft" : "Zuletzt"}</span><b>${n.titel ? esc(`${n.titel}${n.kuenstler ? ` – ${n.kuenstler}` : ""}`) : "nichts"}</b></div>
    ${n.titel ? `<div class="btn-row">${btn("vorheriges", "skip_previous", "Vorheriges Lied")}${n.laeuft ? btn("pause", "pause", "Pause") : btn("weiter", "play_arrow", "Weiter")}${btn("naechstes", "skip_next", "Nächstes Lied")}${btn("leiser", "volume_down", "Leiser")}${btn("lauter", "volume_up", "Lauter")}</div>` : ""}
    <div class="sgrp">Geräte</div>
    ${(n.geraete || []).map((d) => `<div class="kv"><span><span class="ms">${SP_ICON[d.typ] || "speaker"}</span> ${esc(d.name)}</span><b>${d.aktiv ? `aktiv${d.lautstaerke != null ? ` · ${d.lautstaerke} %` : ""}`
      : `<button class="es-btn" data-sp="uebernehmen" data-dev="${esc(d.name)}">Hier spielen</button>`}</b></div>`).join("") || `<p class="sub-intro" style="margin:0">Gerade ist kein Spotify-Gerät an.</p>`}`;
}

async function spotifyCard(box) {
  let last = "";
  const load = async () => {
    let html;
    try { html = spotifyHtml(await api.get("/spotify/status")); } catch (err) { html = `<p class="sub-intro" style="margin:0">${esc(err.message)}</p>`; }
    if (html !== last) box.innerHTML = last = html;
  };
  box.onclick = async (e) => {
    const b = e.target.closest("[data-sp]");
    if (!b) return;
    b.disabled = true;
    try { await api.post("/spotify/control", { aktion: b.dataset.sp, geraet: b.dataset.dev || "" }); } catch (err) { toast(err.message); }
    last = "";
    setTimeout(load, 700);   // Spotify braucht einen Moment, bis der neue Stand da ist
  };
  await load();
  const timer = setInterval(() => { if (box.isConnected) load(); else clearInterval(timer); }, 10000);
}

// Allgemeine Einstellungen: oben die Schalter (wirken sofort), darunter Feinheiten, ganz unten Verbindung/Schlüssel
const sw = (key, on, title, sub, icon, col) => {
  const P = PALETTE[col];
  return `<div class="srow"><span class="sic" style="background:${P["--container"]};color:${P["--accent"]}"><span class="ms">${icon}</span></span>
    <span class="smain"><b>${title}</b><small>${sub}</small></span>
    <button class="sw ${on ? "on" : ""}" data-sw="${key}" role="switch" aria-checked="${!!on}" aria-label="${esc(title)}"></button></div>`;
};

function settingsHtml(s) {
  const wake = s.wake_level ?? 0;
  return `<div class="sgrp">Verhalten</div>
    <div class="slist">
      ${sw("smart_home", s.smart_home, "Smart Home ohne Nachfrage", "„Licht aus“ schaltet sofort", "lightbulb", "gelb")}
      ${sw("tones", s.tones, "Signaltöne", "Ton beim Zuhören, Ende und bei Fehlern", "notifications", "blau")}
      ${sw("night_led", s.night_led, "Nachtmodus", `Ring nachts gedimmt (${s.night_from ?? 22}–${s.night_to ?? 7} Uhr)`, "bedtime", "lila")}
    </div>
    <div class="pcard sp-tune">
      <label class="fld"><span>Empfindlichkeit für „Computer“: <b id="spWakeVal">${wake ? wake : "Standard"}</b></span>
        <input id="spWake" type="range" min="0" max="10" step="1" value="${wake}"></label>
      <p class="sub-intro" style="margin:0 0 10px">Höher = hört dich auch von weiter weg, springt aber leichter aus Versehen an.</p>
      <div class="fld-row" id="spNightRow" ${s.night_led ? "" : "hidden"}>
        <label class="fld"><span>Nacht ab (Uhr)</span><input id="spNightFrom" type="number" min="0" max="23" value="${s.night_from ?? 22}"></label>
        <label class="fld"><span>Nacht bis (Uhr)</span><input id="spNightTo" type="number" min="0" max="23" value="${s.night_to ?? 7}"></label>
        <label class="fld"><span>Helligkeit nachts (%)</span><input id="spNightLevel" type="number" min="1" max="100" value="${s.night_level ?? 10}"></label>
      </div>
      <label class="fld"><span>Anweisungen an Stella (alle Räume)</span><textarea id="spPrompt" rows="3" placeholder="z. B. Antworte am Lautsprecher kurz.">${esc(s.prompt)}</textarea></label>
      <div class="btn-row" style="margin-bottom:0"><button class="es-btn primary" id="spSave"><span class="ms">save</span>Speichern</button></div>
    </div>
    <details class="pcard sp-more"><summary><span class="ms">tune</span>Für Fortgeschrittene</summary>
      <div class="fld-row">
        <label class="fld"><span>Auflegen nach Stille (s)</span><input id="spSilence" type="number" min="3" max="120" value="${s.silence_end_s}"></label>
        <label class="fld"><span>Längstes Gespräch (min)</span><input id="spMax" type="number" min="1" max="120" value="${s.max_minutes}"></label>
        <label class="fld"><span>Sprach-Pegel (RMS)</span><input id="spRms" type="number" min="50" max="20000" value="${s.speech_rms}"></label>
      </div>
      <p class="sub-intro" style="margin:0 0 10px">Der Sprach-Pegel entscheidet, was als Sprechen zählt. Leuchtet der Ring blau, obwohl niemand spricht: höher stellen.</p>
      <div class="fld-row">
        <label class="fld"><span>Adresse des Voice-Dienstes</span><input id="spUrl" value="${esc(s.ida_url)}" autocomplete="off"></label>
        <label class="fld"><span>Schlüssel für alle Räume ${s.device_key_set ? "(gesetzt)" : "(fehlt)"}</span><input id="spKey" type="password" placeholder="unverändert" autocomplete="new-password" data-lpignore="true"></label>
        <label class="fld"><span>Access Client-ID</span><input id="spAid" value="${esc(s.access_client_id)}" autocomplete="off"></label>
        <label class="fld"><span>Access Client-Secret ${s.access_secret_set ? "(gesetzt)" : ""}</span><input id="spAsec" type="password" placeholder="unverändert" autocomplete="new-password" data-lpignore="true"></label>
      </div>
      <div class="btn-row" style="margin-bottom:0"><button class="es-btn primary" id="spSaveAdv"><span class="ms">save</span>Speichern</button></div>
    </details>`;
}

// Unterseiten als Liste mit farbigen Icons (wie die Einstellungen selbst)
function moreHtml() {
  const row = (href, icon, col, title, sub) => {
    const P = PALETTE[col];
    return `<a class="srow" href="/einstellungen/lautsprecher/${href}"><span class="sic" style="background:${P["--container"]};color:${P["--accent"]}"><span class="ms">${icon}</span></span>
      <span class="smain"><b>${title}</b><small>${sub}</small></span><span class="ms schev">chevron_right</span></a>`;
  };
  return `<div class="slist">
    ${row("routinen", "bolt", "gelb", "Routinen", "Wenn dein Handy kommt oder geht: Geräte, Musik, Display, Stella")}
    ${row("fotos", "photo_library", "pink", "Fotorahmen", "Bilder für das Display der Station")}
    ${row("flash", "usb", "mint", "Board einrichten", "Firmware per USB, WLAN und Raum")}
    ${row("sd", "sd_card", "orange", "SD-Karte für die Station", "Raspberry Pi mit Display beschreiben")}
  </div>`;
}

export async function render(el, id) {
  if (id === "flash") return flashPage.render(el);
  if (id === "sd") return sdPage.render(el);
  if (id === "fotos") return photosPage.render(el);
  if (id === "routinen") return routinesPage.render(el);
  flashPage.latestFirmware().then((v) => { latestFw = v; });
  el.innerHTML = subHead("Lautsprecher & Spotify", "/einstellungen") + `
    <div class="sgrp">Räume</div>
    <div id="spRooms"><div class="sub-intro">Lade …</div></div>
    <div class="sgrp">Musik</div>
    <div class="pcard" id="spMusic"><div class="sub-intro">Lade …</div></div>
    <div class="sgrp">Mehr</div>
    ${moreHtml()}
    <div id="spSettings"></div>
    <details class="pcard sp-more"><summary><span class="ms">emergency_home</span>Was das Licht am Board bedeutet</summary>
      ${[["aus", "wartet auf „Computer“"], ["blau", "hört dich gerade sprechen"], ["grün pulsierend", "Stella spricht"], ["rot, dauerhaft", "stumm"], ["türkis, schnell blinkend", "Wecker oder Timer klingelt, „Computer“ macht ihn aus"],
         ["lila", "Setup-Hotspot IDA-Board-…"], ["weiße Balken", "Lautstärke"],
         ["rot, langsam blinkend", "WLAN nicht gefunden (Name falsch, zu weit weg, Router aus)"], ["rot, schnell blinkend", "WLAN-Passwort falsch"],
         ["orange, langsam blinkend", "WLAN verbindet gerade oder ist weg"], ["gelb, langsam blinkend", "verbindet sich mit dem Server"],
         ["gelb, schnell blinkend", "Server oder Internet nicht erreichbar"], ["gelb, zweimal kurz", "Server lässt das Board nicht rein (Adresse oder Schlüssel falsch)"],
         ["weiß, langsam blinkend", "Board-Speicher voll, Verbindung startet nicht"]]
        .map(([k, v]) => `<div class="kv"><span>${k}</span><b>${v}</b></div>`).join("")}
      <p class="sub-intro" style="margin:8px 0 0">An der IDA Station lässt sich das Licht am Board ausschalten (Display → Einstellungen → Board-Licht), dann zeigt der Rand des Displays den Zustand.</p>
    </details>`;
  spotifyCard($("spMusic"));
  const box = $("spRooms");
  const cards = new Map();
  let settingsDrawn = false;

  const act = async (card, a) => {
    const r = card._room;
    const path = `/speaker/rooms/${encodeURIComponent(r.id)}`;
    if (a === "start") await api.post(`${path}/start`);
    else if (a === "stop") await api.post(`${path}/stop`);
    else if (a === "mute") await api.post(`${path}/mute`, { muted: !r.muted });
    else if (a === "save") {
      const v = (k) => card.querySelector(`[data-in="${k}"]`).value;
      const num = (k) => { const x = parseFloat(v(k).replace(",", ".")); return Number.isFinite(x) ? x : 0; };
      await api.put(path, { name: v("name"), device_name: v("device_name"), device_key: typed(card.querySelector('[data-in="device_key"]')), prompt: v("prompt"),
        lat: num("lat"), lon: num("lon"), radius_m: Math.round(num("radius_m")) || 150 });
      card.querySelector('[data-in="device_key"]').value = "";
      toast("Gespeichert");
    } else if (a === "here") {
      try {
        const p = await api.get("/speaker/phone-position");
        card.querySelector('[data-in="lat"]').value = p.lat.toFixed(6);
        card.querySelector('[data-in="lon"]').value = p.lon.toFixed(6);
        toast(`Standort übernommen (Genauigkeit ${p.acc ? Math.round(p.acc) + " m" : "unbekannt"}, ${p.alter_sec != null ? "Stand vor " + Math.round(p.alter_sec / 60) + " Min" : ""}) – jetzt Speichern`);
      } catch (err) { toast(err.message); }
      return;
    } else if (a === "del") {
      if (!confirm(`Raum „${r.name}“ löschen?`)) return;
      await api.del(path);
      card.remove();
      cards.delete(r.id);
    }
    refresh();
  };

  const refresh = async () => {
    if (!box.isConnected) return false;   // Seite verlassen
    let s;
    try { s = await api.get("/speaker/state"); } catch (err) {
      if (!cards.size) box.innerHTML = `<div class="sub-intro">${esc(err.message)}</div>`;
      return true;
    }
    if (!cards.size) box.innerHTML = "";
    for (const r of s.rooms) {
      let card = cards.get(r.id);
      if (!card) {
        box.insertAdjacentHTML("beforeend", roomHtml(r));
        card = box.lastElementChild;
        fillRoomInputs(card, r);
        card.onclick = (e) => {
          const a = e.target.closest("[data-act]")?.dataset.act;
          if (a) act(card, a).catch((err) => toast(err.message));
        };
        // Lautstärke-Regler: wirkt sofort am Board (Stimme und Musik), gespeichert beim Loslassen
        const vol = card.querySelector("[data-vol]");
        vol.oninput = () => { vol.dataset.busy = "1"; card.querySelector('[data-f="volVal"]').textContent = `${vol.value} %`; vol.style.setProperty("--p", `${vol.value}%`); };
        vol.onchange = async () => {
          try { await api.put(`/speaker/rooms/${encodeURIComponent(card._room.id)}`, { volume: Number(vol.value) }); }
          catch (err) { toast(`Lautstärke nicht gesetzt: ${err.message}`); }
          setTimeout(() => { delete vol.dataset.busy; }, 1500);
        };
        cards.set(r.id, card);
      }
      updateRoom(card, r);
    }
    for (const [id, card] of cards) if (!s.rooms.some((r) => r.id === id)) { card.remove(); cards.delete(id); }
    if (!cards.size) box.innerHTML = `<div class="soon-box"><span class="ms">speaker</span>Noch kein Board verbunden.</div>`;
    if (!settingsDrawn) {
      settingsDrawn = true;
      drawSettings(s.settings);
    }
    return true;
  };

  // Allgemein: Schalter speichern sofort, der Rest mit „Speichern“ (nur die Felder des jeweiligen Blocks)
  const put = async (body, msg = "Gespeichert") => {
    try { await api.put("/speaker/settings", body); toast(msg); return true; } catch (err) { toast(`Nicht gespeichert: ${err.message}`); return false; }
  };
  function drawSettings(st) {
    const box = $("spSettings");
    box.innerHTML = settingsHtml(st);
    box.querySelectorAll("[data-sw]").forEach((b) => {
      b.onclick = async () => {
        const on = !b.classList.contains("on");
        b.classList.toggle("on", on);
        b.setAttribute("aria-checked", on);
        if (b.dataset.sw === "night_led") $("spNightRow").hidden = !on;
        if (!(await put({ [b.dataset.sw]: on }, on ? "An" : "Aus"))) { b.classList.toggle("on", !on); b.setAttribute("aria-checked", !on); }
      };
    });
    $("spWake").oninput = () => { $("spWakeVal").textContent = $("spWake").value === "0" ? "Standard" : $("spWake").value; };
    $("spWake").onchange = () => put({ wake_level: Number($("spWake").value) });
    $("spSave").onclick = () => put({
      prompt: $("spPrompt").value, night_from: Number($("spNightFrom").value), night_to: Number($("spNightTo").value), night_level: Number($("spNightLevel").value),
    });
    $("spSaveAdv").onclick = async () => {
      if (await put({ ida_url: $("spUrl").value, device_key: typed($("spKey")), access_client_id: $("spAid").value, access_client_secret: typed($("spAsec")),
        silence_end_s: Number($("spSilence").value), max_minutes: Number($("spMax").value), speech_rms: Number($("spRms").value) })) {
        settingsDrawn = false; // neu zeichnen (gesetzt/fehlt)
      }
    };
  }

  await refresh();
  const timer = setInterval(async () => { if (!(await refresh())) clearInterval(timer); }, 2000);
}
