// Einstellungen → Lautsprecher: der Lautsprecher-Server (ida-speaker) mit seinen Räumen (ein ESP32-Board = ein Raum).
// IDA reicht dessen Schnittstelle unter /api/v1/speaker durch; die Seite fragt alle 2 s den Zustand ab, solange sie offen ist.
import { api } from "../../api.js";
import { $, esc, toast } from "../../ui/dom.js";
import { subHead } from "./index.js";

const STATE = { idle: "bereit", muted: "stumm", connecting: "verbindet", listening: "hört zu", talking: "spricht" };
const time = (s) => new Date(s * 1000).toLocaleTimeString("de-DE", { hour: "2-digit", minute: "2-digit", second: "2-digit" });

function roomHtml(r) {
  return `<div class="pcard" data-room="${esc(r.id)}">
    <div class="kv"><span>Raum</span><b data-f="title"></b></div>
    <div class="kv"><span>Board</span><b data-f="conn"></b></div>
    <div class="kv"><span>Zustand</span><b data-f="state"></b></div>
    <div class="kv"><span>Zuletzt</span><b data-f="last"></b></div>
    <div class="kv" data-f="timersRow"><span>Timer</span><b data-f="timers"></b></div>
    <div class="kv" data-f="levelsRow"><span>Pegel</span><b class="mono" data-f="levels"></b></div>
    <div class="btn-row">
      <button class="es-btn primary" data-act="start"><span class="ms">mic</span>Gespräch testen</button>
      <button class="es-btn" data-act="stop"><span class="ms">stop</span>Beenden</button>
      <button class="es-btn" data-act="mute"><span class="ms">mic_off</span><span data-f="muteLabel">Stumm</span></button>
    </div>
    <div data-f="said" class="sub-intro" style="margin:0"></div>
    <details><summary class="sub-intro" style="cursor:pointer">Protokoll</summary><pre class="mono" data-f="log" style="white-space:pre-wrap;max-height:220px;overflow:auto;font-size:12px"></pre></details>
    <details><summary class="sub-intro" style="cursor:pointer">Einstellungen</summary>
      <div class="fld-row">
        <label class="fld"><span>Name</span><input data-in="name" autocomplete="off"></label>
        <label class="fld"><span>Gerätename bei IDA (VOICE_DEVICES)</span><input data-in="device_name" autocomplete="off"></label>
        <label class="fld"><span>Eigener Schlüssel (optional)</span><input data-in="device_key" type="password" placeholder="wie allgemein" autocomplete="off"></label>
        <label class="fld"><span>Lautstärke (%)</span><input data-in="volume" type="number" min="0" max="100"></label>
      </div>
      <label class="fld"><span>Anweisungen an Stella nur für diesen Raum</span><textarea data-in="prompt" rows="3"></textarea></label>
      <div class="btn-row">
        <button class="es-btn primary" data-act="save"><span class="ms">save</span>Speichern</button>
        <button class="es-btn danger" data-act="del"><span class="ms">delete</span>Raum löschen</button>
      </div>
    </details>
  </div>`;
}

function fillRoomInputs(card, r) {
  for (const k of ["name", "device_name", "volume", "prompt"]) card.querySelector(`[data-in="${k}"]`).value = r[k] ?? "";
}

function updateRoom(card, r) {
  const f = (k) => card.querySelector(`[data-f="${k}"]`);
  f("title").textContent = r.name + (r.ringing ? " · klingelt" : "");
  f("conn").innerHTML = `<span class="sdot inline" style="background:${r.connected ? "var(--mint-accent, #81c995)" : "#f28b82"}"></span>${r.connected ? "verbunden" : "offline"}`;
  f("state").textContent = STATE[r.state] || r.state;
  f("last").textContent = r.last_result || "Noch kein Gespräch";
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

function settingsHtml(s) {
  return `<div class="pcard">
    <div class="sgrp" style="margin-top:0">Alle Räume</div>
    <div class="fld-row">
      <label class="fld"><span>Adresse des Voice-Dienstes</span><input id="spUrl" value="${esc(s.ida_url)}" autocomplete="off"></label>
      <label class="fld"><span>Schlüssel für alle Räume ${s.device_key_set ? "(gesetzt)" : "(fehlt)"}</span><input id="spKey" type="password" placeholder="unverändert" autocomplete="off"></label>
      <label class="fld"><span>Access Client-ID (optional)</span><input id="spAid" value="${esc(s.access_client_id)}" autocomplete="off"></label>
      <label class="fld"><span>Access Client-Secret ${s.access_secret_set ? "(gesetzt)" : ""}</span><input id="spAsec" type="password" placeholder="unverändert" autocomplete="off"></label>
    </div>
    <label class="fld"><span>Anweisungen an Stella (alle Räume)</span><textarea id="spPrompt" rows="3">${esc(s.prompt)}</textarea></label>
    <div class="fld-row">
      <label class="fld"><span>Auflegen nach Stille (s)</span><input id="spSilence" type="number" min="3" max="120" value="${s.silence_end_s}"></label>
      <label class="fld"><span>Längstes Gespräch (min)</span><input id="spMax" type="number" min="1" max="120" value="${s.max_minutes}"></label>
      <label class="fld"><span>Sprach-Pegel (RMS)</span><input id="spRms" type="number" min="50" max="20000" value="${s.speech_rms}"></label>
    </div>
    <label class="srow"><span class="smain"><b>Smart Home ohne Nachfrage</b><small>Licht & Co. direkt schalten</small></span><input type="checkbox" id="spHome" ${s.smart_home ? "checked" : ""}></label>
    <label class="srow"><span class="smain"><b>Signaltöne</b><small>Zuhören, Ende, Fehler</small></span><input type="checkbox" id="spTones" ${s.tones ? "checked" : ""}></label>
    <div class="btn-row"><button class="es-btn primary" id="spSave"><span class="ms">save</span>Speichern</button></div>
    <p class="sub-intro" style="margin:0">Der Sprach-Pegel entscheidet, was als Sprechen zählt. Leuchtet der Ring weiß, obwohl niemand spricht, den Wert erhöhen.</p>
  </div>`;
}

export async function render(el) {
  el.innerHTML = subHead("Lautsprecher", "/einstellungen") + `
    <p class="sub-intro">Jedes Board ist ein Raum. Es meldet sich beim Lautsprecher-Server an und spricht über ihn mit Stella.</p>
    <div id="spRooms"><div class="sub-intro">Lade …</div></div>
    <div id="spSettings"></div>`;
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
      await api.put(path, { name: v("name"), device_name: v("device_name"), device_key: v("device_key"), prompt: v("prompt"), volume: Number(v("volume")) });
      card.querySelector('[data-in="device_key"]').value = "";
      toast("Gespeichert");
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
            ida_url: $("spUrl").value, device_key: $("spKey").value, access_client_id: $("spAid").value, access_client_secret: $("spAsec").value,
            prompt: $("spPrompt").value, smart_home: $("spHome").checked, tones: $("spTones").checked,
            silence_end_s: Number($("spSilence").value), max_minutes: Number($("spMax").value), speech_rms: Number($("spRms").value),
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
