// Einstellungen → Lautsprecher: der Lautsprecher-Server (ida-speaker) mit seinen Räumen (ein ESP32-Board = ein Raum).
// IDA reicht dessen Schnittstelle unter /api/v1/speaker durch; die Seite fragt alle 2 s den Zustand ab, solange sie offen ist.
import { api } from "../../api.js";
import { $, esc, toast } from "../../ui/dom.js";
import { subHead } from "./index.js";
import * as flashPage from "./speaker-flash.js";
import * as photosPage from "./speaker-photos.js";
import * as routinesPage from "./speaker-routines.js";
import * as sdPage from "./speaker-sd.js";

const STATE = { idle: "bereit", muted: "stumm", connecting: "verbindet", listening: "hört zu", talking: "spricht" };
let latestFw = "";   // Firmware, die zum Installieren bereitliegt (Flash-Container)
const time = (s) => new Date(s * 1000).toLocaleTimeString("de-DE", { hour: "2-digit", minute: "2-digit", second: "2-digit" });

function roomHtml(r) {
  return `<div class="pcard" data-room="${esc(r.id)}">
    <div class="kv"><span>Raum</span><b data-f="title"></b></div>
    <div class="kv"><span>Board</span><b data-f="conn"></b></div>
    <div class="kv"><span>Firmware</span><b data-f="fw"></b></div>
    <div class="kv"><span>Zustand</span><b data-f="state"></b></div>
    <div class="kv"><span>Zuletzt</span><b data-f="last"></b></div>
    <div class="kv"><span>Spotify</span><b data-f="spotify"></b></div>
    <div class="kv" data-f="phoneRow"><span>Handy</span><b data-f="phone"></b></div>
    <div class="kv" data-f="timersRow"><span>Timer</span><b data-f="timers"></b></div>
    <div class="kv" data-f="levelsRow"><span>Pegel</span><b class="mono" data-f="levels"></b></div>
    <div class="btn-row">
      <button class="es-btn primary" data-act="start"><span class="ms">mic</span>Gespräch testen</button>
      <button class="es-btn" data-act="stop"><span class="ms">stop</span>Beenden</button>
      <button class="es-btn" data-act="mute"><span class="ms">mic_off</span><span data-f="muteLabel">Stumm</span></button>
    </div>
    <label class="fld" style="margin:0"><span><span class="ms" style="vertical-align:-5px">volume_up</span> Lautstärke <b data-f="volVal"></b> %</span>
      <input data-vol type="range" min="0" max="100" step="5"></label>
    <div data-f="said" class="sub-intro" style="margin:0"></div>
    <details><summary class="sub-intro" style="cursor:pointer">Protokoll</summary><pre class="mono" data-f="log" style="white-space:pre-wrap;max-height:220px;overflow:auto;font-size:12px"></pre></details>
    <details><summary class="sub-intro" style="cursor:pointer">Einstellungen</summary>
      <div class="fld-row">
        <label class="fld"><span>Name</span><input data-in="name" autocomplete="off"></label>
        <label class="fld"><span>Gerätename bei IDA (VOICE_DEVICES)</span><input data-in="device_name" autocomplete="off"></label>
        <label class="fld"><span>Eigener Schlüssel (optional)</span><input data-in="device_key" type="password" placeholder="wie allgemein" autocomplete="new-password" data-lpignore="true"></label>
      </div>
      <label class="fld"><span>Anweisungen an Stella nur für diesen Raum</span><textarea data-in="prompt" rows="3"></textarea></label>
      <div class="sgrp" style="margin-top:0">Standort (damit IDA sich hier von sich aus melden kann)</div>
      <div class="fld-row">
        <label class="fld"><span>Breitengrad</span><input data-in="lat" inputmode="decimal" autocomplete="off" placeholder="48.838600"></label>
        <label class="fld"><span>Längengrad</span><input data-in="lon" inputmode="decimal" autocomplete="off" placeholder="9.859000"></label>
        <label class="fld"><span>Umkreis (m)</span><input data-in="radius_m" type="number" min="20" max="5000" step="10"></label>
      </div>
      <div class="btn-row"><button class="es-btn" data-act="here"><span class="ms">my_location</span>Standort des Handys übernehmen</button></div>
      <p class="sub-intro" style="margin:0" data-f="geoHint"></p>
      <div class="btn-row">
        <button class="es-btn primary" data-act="save"><span class="ms">save</span>Speichern</button>
        <button class="es-btn danger" data-act="del"><span class="ms">delete</span>Raum löschen</button>
      </div>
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
    : "Ohne Standort meldet sich IDA hier nie von sich aus. Stell dich an den Lautsprecher und tippe auf „Standort des Handys übernehmen“.";
}

function updateRoom(card, r) {
  const f = (k) => card.querySelector(`[data-f="${k}"]`);
  f("title").textContent = r.name + (r.ringing ? " · klingelt" : "");
  f("conn").innerHTML = `<span class="sdot inline" style="background:${r.connected ? "var(--mint-accent, #81c995)" : "#f28b82"}"></span>${r.connected ? "verbunden" : "offline"}`;
  const old = r.firmware && latestFw && flashPage.cmpVersion(r.firmware, latestFw) < 0;
  f("fw").innerHTML = `${esc(r.firmware || "unbekannt")}${old ? ` · <a href="/einstellungen/lautsprecher/flash">Update auf ${esc(latestFw)} per USB</a>` : ""}`;
  f("state").textContent = STATE[r.state] || r.state;
  // Lautstärke: nicht überschreiben, solange jemand den Regler bewegt (oder gerade losgelassen hat)
  const vol = card.querySelector("[data-vol]");
  if (!vol.dataset.busy) { vol.value = r.volume; f("volVal").textContent = r.volume; }
  f("last").textContent = r.last_result || "Noch kein Gespräch";
  const sp = r.spotify || {};
  f("spotify").textContent = sp.error || (!sp.running ? "noch nicht verbunden"
    : sp.playing ? `${sp.track}${sp.artist ? ` – ${sp.artist}` : ""}` : `bereit als „${sp.name}“`);
  const ph = r.phone || {};
  f("phoneRow").hidden = !r.screen;
  f("phone").textContent = ph.present == null ? "kein Handy gekoppelt (am Display: Einstellungen → Handy in der Nähe)"
    : `${ph.name ? `${ph.name}: ` : ""}${ph.present ? "da" : "weg"}`;
  f("timersRow").hidden = !r.timers.length;
  f("timers").textContent = r.timers.map((t) => `${t.label} (${time(t.due)})`).join(", ");
  const st = r.stats || {};
  f("levelsRow").hidden = !Array.isArray(st.rms);
  if (Array.isArray(st.rms)) f("levels").textContent = `RMS ${st.rms.join(" / ")} · Spitze ${(st.peak || []).join(" / ")}${st.wakes != null ? ` · Wake ${st.wakes}` : ""}`;
  f("muteLabel").textContent = r.muted ? "Nicht mehr stumm" : "Stumm";
  f("said").innerHTML = r.texts.map((t) => `<div><b>${esc(t.who)}:</b> ${esc(t.text)}</div>`).join("");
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

function settingsHtml(s) {
  return `<div class="pcard">
    <div class="sgrp" style="margin-top:0">Alle Räume</div>
    <div class="fld-row">
      <label class="fld"><span>Adresse des Voice-Dienstes</span><input id="spUrl" value="${esc(s.ida_url)}" autocomplete="off"></label>
      <label class="fld"><span>Schlüssel für alle Räume ${s.device_key_set ? "(gesetzt)" : "(fehlt)"}</span><input id="spKey" type="password" placeholder="unverändert" autocomplete="new-password" data-lpignore="true"></label>
      <label class="fld"><span>Access Client-ID (optional)</span><input id="spAid" value="${esc(s.access_client_id)}" autocomplete="off"></label>
      <label class="fld"><span>Access Client-Secret ${s.access_secret_set ? "(gesetzt)" : ""}</span><input id="spAsec" type="password" placeholder="unverändert" autocomplete="new-password" data-lpignore="true"></label>
    </div>
    <label class="fld"><span>Anweisungen an Stella (alle Räume)</span><textarea id="spPrompt" rows="3">${esc(s.prompt)}</textarea></label>
    <div class="fld-row">
      <label class="fld"><span>Auflegen nach Stille (s)</span><input id="spSilence" type="number" min="3" max="120" value="${s.silence_end_s}"></label>
      <label class="fld"><span>Längstes Gespräch (min)</span><input id="spMax" type="number" min="1" max="120" value="${s.max_minutes}"></label>
      <label class="fld"><span>Sprach-Pegel (RMS)</span><input id="spRms" type="number" min="50" max="20000" value="${s.speech_rms}"></label>
    </div>
    <label class="fld"><span>Empfindlichkeit für „Computer“: <b id="spWakeVal">${s.wake_level ? s.wake_level : "Standard"}</b></span>
      <input id="spWake" type="range" min="0" max="10" step="1" value="${s.wake_level ?? 0}"
        oninput="document.getElementById('spWakeVal').textContent = this.value === '0' ? 'Standard' : this.value"></label>
    <p class="sub-intro" style="margin:0">Höher = hört dich auch von weiter weg, springt aber leichter aus Versehen an. Wirkt sofort nach dem Speichern (ab Firmware 0.4.0).</p>
    <label class="srow"><span class="smain"><b>Nachtmodus</b><small>LED-Ring nachts dunkler (ab Firmware mit Nachtmodus)</small></span><input type="checkbox" id="spNight" ${s.night_led ? "checked" : ""}></label>
    <div class="fld-row">
      <label class="fld"><span>Nacht ab (Uhr)</span><input id="spNightFrom" type="number" min="0" max="23" value="${s.night_from ?? 22}"></label>
      <label class="fld"><span>Nacht bis (Uhr)</span><input id="spNightTo" type="number" min="0" max="23" value="${s.night_to ?? 7}"></label>
      <label class="fld"><span>Helligkeit nachts (%)</span><input id="spNightLevel" type="number" min="1" max="100" value="${s.night_level ?? 10}"></label>
    </div>
    <label class="srow"><span class="smain"><b>Smart Home ohne Nachfrage</b><small>Licht & Co. direkt schalten</small></span><input type="checkbox" id="spHome" ${s.smart_home ? "checked" : ""}></label>
    <label class="srow"><span class="smain"><b>Signaltöne</b><small>Zuhören, Ende, Fehler</small></span><input type="checkbox" id="spTones" ${s.tones ? "checked" : ""}></label>
    <div class="btn-row"><button class="es-btn primary" id="spSave"><span class="ms">save</span>Speichern</button></div>
    <p class="sub-intro" style="margin:0">Der Sprach-Pegel entscheidet, was als Sprechen zählt. Leuchtet der Ring blau, obwohl niemand spricht, den Wert erhöhen.</p>
  </div>`;
}

export async function render(el, id) {
  if (id === "flash") return flashPage.render(el);
  if (id === "sd") return sdPage.render(el);
  if (id === "fotos") return photosPage.render(el);
  if (id === "routinen") return routinesPage.render(el);
  flashPage.latestFirmware().then((v) => { latestFw = v; });
  el.innerHTML = subHead("Lautsprecher & Spotify", "/einstellungen") + `
    <div class="pcard" id="spMusic"><div class="sub-intro">Lade …</div></div>
    <div class="sgrp">Räume</div>
    <p class="sub-intro">Jedes Board ist ein Raum. Es verbindet sich über IDA mit dem Lautsprecher-Server und spricht über ihn mit Stella.</p>
    <a class="srow" href="/einstellungen/lautsprecher/flash"><span class="sic"><span class="ms">usb</span></span>
      <span class="smain"><b>Board per USB</b><small>Firmware installieren, WLAN und Raum einrichten</small></span><span class="ms schev">chevron_right</span></a>
    <a class="srow" href="/einstellungen/lautsprecher/sd"><span class="sic"><span class="ms">sd_card</span></span>
      <span class="smain"><b>SD-Karte für die Station</b><small>Raspberry Pi mit Display: Karte beschreiben (über deinen PC)</small></span><span class="ms schev">chevron_right</span></a>
    <a class="srow" href="/einstellungen/lautsprecher/fotos"><span class="sic"><span class="ms">photo_library</span></span>
      <span class="smain"><b>Fotorahmen</b><small>Bilder für das Display der Station hochladen</small></span><span class="ms schev">chevron_right</span></a>
    <a class="srow" href="/einstellungen/lautsprecher/routinen"><span class="sic"><span class="ms">bolt</span></span>
      <span class="smain"><b>Routinen</b><small>Wenn dein Handy kommt oder geht: Geräte, Musik, Display</small></span><span class="ms schev">chevron_right</span></a>
    <div id="spRooms"><div class="sub-intro">Lade …</div></div>
    <details class="pcard"><summary class="sub-intro" style="cursor:pointer;margin:0"><span class="ms" style="vertical-align:-5px">emergency_home</span> Was das Licht am Board bedeutet</summary>
      ${[["aus", "wartet auf „Computer“"], ["blau", "hört dich gerade sprechen"], ["grün pulsierend", "Stella spricht"], ["rot, dauerhaft", "stumm"], ["türkis, schnell blinkend", "Wecker oder Timer klingelt, „Computer“ macht ihn aus (ab 0.4.3)"],
         ["lila", "Setup-Hotspot IDA-Board-…"], ["weiße Balken", "Lautstärke"],
         ["rot, langsam blinkend", "WLAN nicht gefunden (Name falsch, zu weit weg, Router aus)"], ["rot, schnell blinkend", "WLAN-Passwort falsch"],
         ["orange, langsam blinkend", "WLAN verbindet gerade oder ist weg"], ["gelb, langsam blinkend", "verbindet sich mit dem Server"],
         ["gelb, schnell blinkend", "Server oder Internet nicht erreichbar"], ["gelb, zweimal kurz", "Server lässt das Board nicht rein (Adresse oder Schlüssel falsch)"],
         ["weiß, langsam blinkend", "Board-Speicher voll, Verbindung startet nicht"]]
        .map(([k, v]) => `<div class="kv"><span>${k}</span><b>${v}</b></div>`).join("")}
      <p class="sub-intro" style="margin:0">Blink-Fehler gibt es ab Firmware 0.3.9, vorher blinkt jeder Fehler orange.</p>
    </details>
    <div id="spSettings"></div>`;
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
        vol.oninput = () => { vol.dataset.busy = "1"; card.querySelector('[data-f="volVal"]').textContent = vol.value; };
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
      $("spSettings").innerHTML = settingsHtml(s.settings);
      $("spSave").onclick = async () => {
        try {
          await api.put("/speaker/settings", {
            ida_url: $("spUrl").value, device_key: typed($("spKey")), access_client_id: $("spAid").value, access_client_secret: typed($("spAsec")),
            prompt: $("spPrompt").value, smart_home: $("spHome").checked, tones: $("spTones").checked,
            silence_end_s: Number($("spSilence").value), max_minutes: Number($("spMax").value), speech_rms: Number($("spRms").value), wake_level: Number($("spWake").value),
            night_led: $("spNight").checked, night_from: Number($("spNightFrom").value), night_to: Number($("spNightTo").value), night_level: Number($("spNightLevel").value),
          });
          toast("Gespeichert");
          settingsDrawn = false;
        } catch (err) { toast(`Nicht gespeichert: ${err.message}`); }
      };
    }
    return true;
  };

  await refresh();
  const timer = setInterval(async () => { if (!(await refresh())) clearInterval(timer); }, 2000);
}
