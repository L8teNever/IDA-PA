// Einstellungen → Lautsprecher → Routinen: Wenn dein Handy an einer IDA Station kommt oder geht, schaltet der
// Lautsprecher-Server Geräte, Musik oder Displays. Das Handy koppelt man am Display der Station (Einstellungen →
// Handy in der Nähe). Gespeichert wird immer die ganze Liste (/api/v1/speaker/routines).
import { api } from "../../api.js";
import { $, esc, toast } from "../../ui/dom.js";
import { subHead } from "./index.js";

const WHAT = [
  ["on", "Gerät einschalten"], ["off", "Gerät ausschalten"], ["toggle", "Gerät umschalten"],
  ["pause", "Musik pausieren"], ["play", "Musik weiterspielen"],
  ["display_off", "Display aus"], ["display_on", "Display an"], ["volume", "Lautstärke setzen"],
  ["ai", "Stella beauftragen"],
];
const DEVICE = new Set(["on", "off", "toggle"]);
const WHAT_ICON = { on: "toggle_on", off: "toggle_off", toggle: "sync_alt", pause: "pause", play: "play_arrow", display_off: "tv_off", display_on: "tv", volume: "volume_up", ai: "smart_toy" };

// Vorlagen: ein Tipp, fertig
const TEMPLATES = [
  { name: "Gute Nacht, Rollläden runter", when: "said", scope: "here", phrases: ["gute Nacht"], condition: "es draußen dunkel ist", actions: [{ what: "ai", target: "here", text: "Fahre nur die zwei Rollläden in Simons Zimmer herunter (Fenster und Tür), keine anderen." }] },
  { name: "Guten Morgen, Rollläden hoch", when: "said", scope: "here", phrases: ["guten Morgen"], condition: "es draußen schon hell ist", actions: [{ what: "ai", target: "here", text: "Fahre nur die zwei Rollläden in Simons Zimmer hoch (Fenster und Tür), keine anderen." }] },
  { name: "Gehe ich, Display aus", when: "went", scope: "here", actions: [{ what: "display_off", target: "here" }] },
  { name: "Gehe ich, Musik aus", when: "went", scope: "here", actions: [{ what: "pause", target: "here" }] },
  { name: "Komme ich, Display an", when: "came", scope: "here", actions: [{ what: "display_on", target: "here" }] },
  { name: "Komme ich, Stella sagt, was ansteht", when: "came", scope: "here", actions: [{ what: "ai", target: "here", text: "Sag mir kurz, was heute noch ansteht: Termine und offene Aufgaben." }] },
  { name: "Bin ich nirgends mehr, alles aus", when: "went", scope: "all", actions: [{ what: "pause", target: "all" }, { what: "display_off", target: "all" }] },
];

const opt = (list, cur) => list.map(([v, l]) => `<option value="${esc(v)}" ${v === cur ? "selected" : ""}>${esc(l)}</option>`).join("");
const hours = (cur) => opt(Array.from({ length: 24 }, (_, h) => [String(h), `${String(h).padStart(2, "0")}:00`]), String(cur));

function summary(r, rooms, devices) {
  const where = r.when === "said" ? (r.rooms.length ? r.rooms.map((id) => rooms.find((x) => x.id === id)?.name || id).join(", ") : "an jeder Station")
    : r.scope === "all" ? (r.when === "came" ? "an der ersten Station" : "an keiner Station mehr")
    : r.rooms.length ? r.rooms.map((id) => rooms.find((x) => x.id === id)?.name || id).join(", ") : "an jeder Station";
  const time = r.timed && r.from !== r.to ? ` · ${String(r.from).padStart(2, "0")}–${String(r.to).padStart(2, "0")} Uhr` : "";
  const acts = r.actions.map((a) => {
    const label = WHAT.find(([w]) => w === a.what)?.[1] || a.what;
    if (DEVICE.has(a.what)) return `${label.replace("Gerät ", "")}: ${devices.find((d) => d.id === a.entity)?.name || a.entity}`;
    if (a.what === "volume") return `Lautstärke ${a.value} %`;
    if (a.what === "ai") return `Stella: „${(a.text || "").length > 40 ? `${a.text.slice(0, 40)}…` : a.text || ""}“`;
    return label + (a.target === "all" ? " (alle)" : "");
  }).join(", ");
  if (r.when === "said") {
    const ph = (r.phrases || []).map((p) => `„${p}“`).join(", ") || "noch kein Satz";
    return `Ich sage ${ph}${r.condition ? ` · nur wenn ${r.condition}` : ""} · ${where}${time} → ${acts || "noch nichts"}`;
  }
  return `${r.when === "came" ? "Komme ich" : "Gehe ich"} · ${where}${time} → ${acts || "noch nichts"}`;
}

function actionHtml(a, i, devices) {
  const dev = DEVICE.has(a.what);
  const known = devices.some((d) => d.id === a.entity);
  return `<div class="rt-act" data-ai="${i}">
    <div class="rt-act-head"><span class="ms">${WHAT_ICON[a.what] || "bolt"}</span><b>Aktion ${i + 1}</b>
      <button class="icon-btn" data-act="rm-action" data-i="${i}" aria-label="Aktion entfernen" title="Aktion entfernen"><span class="ms">close</span></button></div>
    <div class="fld-row">
      <label class="fld"><span>Was</span><select data-a="what">${opt(WHAT, a.what)}</select></label>
      ${dev ? `<label class="fld"><span>Gerät</span><select data-a="entity">
          <option value="">– auswählen –</option>
          ${!known && a.entity ? `<option value="${esc(a.entity)}" selected>${esc(a.entity)}</option>` : ""}
          ${devices.map((d) => `<option value="${esc(d.id)}" ${d.id === a.entity ? "selected" : ""}>${esc(d.name)}</option>`).join("")}
        </select></label>`
        : `<label class="fld"><span>Wo</span><select data-a="target">${opt([["here", "an dieser Station"], ["all", "an allen Stationen"]], a.target)}</select></label>`}
      ${a.what === "volume" ? `<label class="fld"><span>Lautstärke (%)</span><input data-a="value" type="number" min="0" max="100" step="5" value="${a.value ?? 30}"></label>` : ""}
    </div>
    ${a.what === "ai" ? `<label class="fld"><span>Auftrag an Stella</span>
      <textarea data-a="text" rows="3" maxlength="500" placeholder="z. B. Sag mir, was heute noch ansteht. Oder: Mach das Licht im Flur an und sag mir, ob ich Post habe.">${esc(a.text || "")}</textarea></label>
      <p class="sub-intro" style="margin:0">Stella meldet sich damit am Lautsprecher, darf dabei Tools nutzen (Kalender, Aufgaben, Smart Home …) und sagt dir kurz, was du wissen musst. Danach hört sie noch kurz zu.</p>` : ""}
  </div>`;
}

function editorHtml(r, rooms, devices) {
  const said = r.when === "said";
  const where = r._where || (r.scope === "all" ? "all" : r.rooms.length ? "some" : "each");
  return `<div class="pcard" id="rtEdit">
    <label class="fld"><span>Name</span><input data-r="name" value="${esc(r.name)}" placeholder="z. B. Gehe ich, Display aus" autocomplete="off"></label>
    <div class="fld-row">
      <label class="fld"><span>Wann</span><select data-r="when">${opt([["came", "Wenn ich komme"], ["went", "Wenn ich gehe"], ["said", "Wenn ich etwas sage"]], r.when)}</select></label>
      <label class="fld"><span>Wo</span><select data-r="where">${opt([["each", "an jeder Station einzeln"], ["some", "nur an bestimmten Stationen"],
        ...(said ? [] : [["all", r.when === "came" ? "überall: erste Station, die mich sieht" : "überall: wenn mich keine Station mehr sieht"]])], said && where === "all" ? "each" : where)}</select></label>
    </div>
    ${said ? `<label class="fld"><span>Was ich sage (ein Satz pro Zeile)</span>
      <textarea data-r="phrases" rows="3" maxlength="900" placeholder="gute Nacht&#10;ich gehe schlafen">${esc((r.phrases || []).join("\n"))}</textarea></label>
      <label class="fld"><span>Bedingung (optional, in Worten)</span>
      <textarea data-r="condition" rows="2" maxlength="300" placeholder="z. B. es draußen dunkel ist, oder ich zuhause bin">${esc(r.condition || "")}</textarea></label>
      <p class="sub-intro" style="margin:0">Du sagst es nach „Hey Stella“. Stella versteht auch ähnliche Sätze und prüft die Bedingung mit ihren Tools (Smart Home, Wetter, Kalender …). Ist sie nicht erfüllt, startet nichts und sie sagt dir kurz warum.</p>` : ""}
    ${where === "some" ? `<div class="btn-row" style="flex-wrap:wrap">${rooms.map((x) => `<label class="es-btn" style="cursor:pointer"><input type="checkbox" data-room="${esc(x.id)}" ${r.rooms.includes(x.id) ? "checked" : ""}> ${esc(x.name)}</label>`).join("") || `<span class="sub-intro">Noch keine Station verbunden.</span>`}</div>` : ""}
    ${said ? "" : `<p class="sub-intro" style="margin:0">${where === "all"
      ? (r.when === "came" ? "Läuft einmal, sobald die erste Station dein Handy sieht (vorher keine)." : "Läuft erst, wenn keine Station dein Handy mehr sieht. Gehst du nur in einen anderen Raum mit Station, passiert nichts.")
      : "Läuft an der Station, an der du kommst oder gehst. „Diese Station“ in den Aktionen ist dann genau die."}</p>`}
    <div class="srow rt-sw"><span class="smain"><b>Nur zu bestimmter Uhrzeit</b><small>z. B. nur abends</small></span><button class="sw ${r.timed ? "on" : ""}" data-r="timed" role="switch" aria-checked="${!!r.timed}" aria-label="Nur zu bestimmter Uhrzeit"></button></div>
    ${r.timed ? `<div class="fld-row">
      <label class="fld"><span>Von</span><select data-r="from">${hours(r.from)}</select></label>
      <label class="fld"><span>Bis</span><select data-r="to">${hours(r.to)}</select></label></div>` : ""}
    <div class="sgrp">Dann</div>
    ${r.actions.map((a, i) => actionHtml(a, i, devices)).join("") || `<p class="sub-intro" style="margin:0">Noch keine Aktion.</p>`}
    <div class="btn-row"><button class="es-btn" data-act="add-action"><span class="ms">add</span>Aktion hinzufügen</button></div>
    <div class="srow rt-sw"><span class="smain"><b>Aktiv</b><small>Aus = bleibt gespeichert, läuft aber nicht</small></span><button class="sw ${r.enabled ? "on" : ""}" data-r="enabled" role="switch" aria-checked="${!!r.enabled}" aria-label="Aktiv"></button></div>
    <div class="btn-row">
      <button class="es-btn primary" data-act="save"><span class="ms">save</span>Speichern</button>
      <button class="es-btn" data-act="try"><span class="ms">play_arrow</span>Jetzt ausprobieren</button>
      <button class="es-btn" data-act="cancel">Abbrechen</button>
      ${r.id ? `<button class="es-btn danger" data-act="del"><span class="ms">delete</span>Löschen</button>` : ""}
    </div>
  </div>`;
}

function phoneLine(x) {
  const p = x.phone || {};
  if (!x.screen) return `<div class="kv"><span>${esc(x.name)}</span><b>ohne Display (kein Handy möglich)</b></div>`;
  if (!x.connected) return `<div class="kv"><span>${esc(x.name)}</span><b>offline</b></div>`;
  const s = p.present === true ? "da" : p.present === false ? "weg" : "kein Handy gekoppelt";
  return `<div class="kv"><span>${esc(x.name)}</span><b>${p.name ? `${esc(p.name)}: ` : ""}${s}</b></div>`;
}

export async function render(el) {
  el.innerHTML = subHead("Routinen", "/einstellungen/lautsprecher") + `<div id="rtPage">
    <p class="sub-intro">Wenn dein Handy an einer IDA Station ankommt oder weggeht, kann sie Geräte schalten, Musik anhalten, das Display ausmachen oder Stella etwas erledigen lassen.
      Dein Handy koppelst du einmal am Display der Station: Einstellungen → Handy in der Nähe. Dort stellst du auch die Reichweite ein.</p>
    <div class="pcard" id="rtPhones"><div class="sub-intro">Lade …</div></div>
    <div class="sgrp">Deine Routinen</div>
    <div id="rtList"></div>
    <div id="rtEditBox"></div>
    <div class="btn-row"><button class="es-btn primary" id="rtNew"><span class="ms">add</span>Neue Routine</button></div>
    <div class="sgrp">Vorlagen</div>
    <div id="rtTpl"></div>
    <p class="sub-intro">Solange dein Handy da ist, fragt die Station alle 12 Sekunden mit zwei winzigen Paketen nach. Das kostet kaum Akku.
      „Weg“ gilt erst, wenn es gut eine Minute lang gar nicht mehr antwortet (kurze Aussetzer im Stromsparen lösen nichts aus), „wieder da“ nach wenigen Sekunden. Ist Bluetooth am Handy aus, gilt es als weg.</p></div>`;
  const page = $("rtPage");

  let list = [], rooms = [], devices = [], edit = null, editIdx = -1;

  const draw = () => {
    $("rtPhones").innerHTML = `<div class="sgrp" style="margin-top:0">Handy an den Stationen</div>` + (rooms.map(phoneLine).join("") || `<p class="sub-intro" style="margin:0">Noch keine Station verbunden.</p>`);
    $("rtList").innerHTML = list.map((r, i) => `<div class="srow ${r.enabled ? "" : "off-row"}" data-act="open" data-i="${i}" style="cursor:pointer">
        <span class="sic"><span class="ms">${r.when === "said" ? "record_voice_over" : r.when === "came" ? "login" : "logout"}</span></span>
        <span class="smain"><b>${esc(r.name || "Routine")}</b><small>${esc(summary(r, rooms, devices))}</small></span>
        <button class="sw ${r.enabled ? "on" : ""}" data-act="toggle" data-i="${i}" role="switch" aria-checked="${r.enabled}" aria-label="Aktiv"></button></div>`).join("")
      || `<div class="soon-box"><span class="ms">bolt</span>Noch keine Routine. Nimm eine Vorlage oder leg eine neue an.</div>`;
    $("rtTpl").innerHTML = TEMPLATES.map((t, i) => `<div class="srow" data-act="tpl" data-i="${i}" style="cursor:pointer">
        <span class="sic"><span class="ms">${WHAT_ICON[t.actions[0].what]}</span></span>
        <span class="smain"><b>${esc(t.name)}</b><small>${esc(summary({ ...t, rooms: [], timed: false }, rooms, devices))}</small></span>
        <span class="ms schev">add</span></div>`).join("");
    $("rtEditBox").innerHTML = edit ? editorHtml(edit, rooms, devices) : "";
    $("rtNew").hidden = !!edit;
  };

  // Formular in `edit` übernehmen (vor jedem Neuzeichnen, damit nichts Getipptes verloren geht)
  const readForm = () => {
    const box = $("rtEdit");
    if (!box || !edit) return;
    const g = (k) => box.querySelector(`[data-r="${k}"]`);
    edit.name = g("name").value;
    edit.when = g("when").value;
    const where = g("where").value;
    edit.scope = where === "all" && edit.when !== "said" ? "all" : "here";
    if (g("phrases")) edit.phrases = g("phrases").value.split("\n").map((x) => x.trim()).filter(Boolean).slice(0, 10);
    if (g("condition")) edit.condition = g("condition").value.trim();
    // „nur an bestimmten“: Auswahl merken (auch leer, dann meldet Speichern es), sonst gilt jede Station
    edit._where = where;
    const boxes = [...box.querySelectorAll("[data-room]")];
    edit.rooms = where !== "some" ? [] : boxes.length ? boxes.filter((c) => c.checked).map((c) => c.dataset.room) : edit.rooms;
    edit.timed = g("timed").classList.contains("on");
    if (g("from")) { edit.from = Number(g("from").value); edit.to = Number(g("to").value); }
    edit.enabled = g("enabled").classList.contains("on");
    box.querySelectorAll("[data-ai]").forEach((row) => {
      const a = edit.actions[Number(row.dataset.ai)];
      const q = (k) => row.querySelector(`[data-a="${k}"]`);
      a.what = q("what").value;
      if (q("entity")) a.entity = q("entity").value;
      if (q("target")) a.target = q("target").value;
      if (q("value")) a.value = Math.max(0, Math.min(100, Number(q("value").value) || 0));
      if (q("text")) a.text = q("text").value;
    });
  };

  const save = async (next) => {
    const r = await api.put("/speaker/routines", { routines: next });
    list = r.routines;
  };

  const open = (r, i) => { edit = JSON.parse(JSON.stringify(r)); editIdx = i; draw(); $("rtEdit")?.scrollIntoView({ behavior: "smooth", block: "start" }); };

  page.addEventListener("change", (e) => {
    // Auswahl ändert, was sichtbar ist (Gerät/Wo, Stationen, Uhrzeit): neu zeichnen
    if (e.target.closest("#rtEdit") && e.target.matches("select")) { readForm(); draw(); }
  });

  page.addEventListener("click", async (e) => {
    // Schalter im Formular: umlegen; „Uhrzeit“ blendet die Zeiten ein oder aus
    const sw = e.target.closest('#rtEdit .sw[data-r]');
    if (sw) {
      const on = !sw.classList.contains("on");
      sw.classList.toggle("on", on);
      sw.setAttribute("aria-checked", on);
      if (sw.dataset.r === "timed") { readForm(); draw(); }
      return;
    }
    const b = e.target.closest("[data-act]");
    if (!b) return;
    const a = b.dataset.act, i = Number(b.dataset.i);
    try {
      if (a === "toggle") {
        e.stopPropagation();
        readForm(); // offenes Formular nicht verlieren
        const on = !list[i].enabled;
        if (edit && editIdx === i) edit.enabled = on;
        const next = list.map((r, j) => (j === i ? { ...r, enabled: on } : r));
        await save(next);
        toast(on ? "Routine an" : "Routine aus");
        draw();
      } else if (a === "open") {
        if (e.target.matches("input")) return;
        open(list[i], i);
      } else if (a === "tpl") {
        open({ ...TEMPLATES[i], id: "", enabled: true, rooms: [], timed: false, from: 22, to: 7, actions: TEMPLATES[i].actions.map((x) => ({ entity: "", value: 30, text: "", ...x })) }, -1);
      } else if (a === "add-action") {
        readForm();
        edit.actions.push({ what: devices.length ? "off" : "display_off", entity: "", target: "here", value: 30, text: "" });
        draw();
      } else if (a === "rm-action") {
        readForm();
        edit.actions.splice(i, 1);
        draw();
      } else if (a === "cancel") {
        edit = null; draw();
      } else if (a === "save" || a === "try") {
        readForm();
        if (!edit.actions.length) { toast("Erst eine Aktion hinzufügen"); return; }
        if (edit.actions.some((x) => DEVICE.has(x.what) && !x.entity)) { toast("Bei jeder Geräte-Aktion ein Gerät auswählen"); return; }
        if (edit.actions.some((x) => x.what === "ai" && !(x.text || "").trim())) { toast("Schreib Stella einen Auftrag"); return; }
        if (edit._where === "some" && !edit.rooms.length) { toast("Mindestens eine Station auswählen"); return; }
        if (edit.when === "said" && !(edit.phrases || []).length) { toast("Schreib mindestens einen Satz, bei dem die Routine starten soll"); return; }
        const next = list.slice();
        const { _where, ...clean } = edit;
        if (editIdx >= 0) next[editIdx] = clean; else next.push(clean);
        await save(next);
        const saved = list[editIdx >= 0 ? editIdx : list.length - 1];
        if (a === "try") {
          const here = edit.scope === "here" && edit.rooms.length ? edit.rooms[0] : (rooms.find((x) => x.connected)?.id || "");
          await api.post(`/speaker/routines/${encodeURIComponent(saved.id)}/run`, { room: here });
          toast("Gespeichert und ausgeführt");
          edit = JSON.parse(JSON.stringify(saved)); editIdx = list.indexOf(saved);
        } else {
          toast("Gespeichert");
          edit = null;
        }
        draw();
      } else if (a === "del") {
        if (!confirm(`Routine „${edit.name || "Routine"}“ löschen?`)) return;
        await save(list.filter((_, j) => j !== editIdx));
        edit = null; draw();
        toast("Gelöscht");
      }
    } catch (err) { toast(err.message); }
  });

  $("rtNew").onclick = () => open({ id: "", name: "", enabled: true, when: "went", scope: "here", rooms: [], timed: false, from: 22, to: 7, phrases: [], condition: "", actions: [] }, -1);

  const loadState = async () => {
    try { rooms = (await api.get("/speaker/state")).rooms; } catch (err) { $("rtPhones").innerHTML = `<div class="sub-intro">${esc(err.message)}</div>`; return false; }
    return true;
  };
  try { list = (await api.get("/speaker/routines")).routines; } catch (err) { $("rtList").innerHTML = `<div class="sub-intro">${esc(err.message)}</div>`; }
  await loadState();
  draw();
  // Geräte aus Home Assistant (dauert etwas): danach Namen und Auswahl nachziehen
  api.get("/speaker/home").then((h) => { devices = h.devices || []; if (h.error) toast(`Smart Home: ${h.error}`); readForm(); draw(); }).catch(() => {});
  // Handy-Stand alle 5 s auffrischen, solange die Seite offen ist (Formular bleibt unberührt)
  const timer = setInterval(async () => {
    if (!page.isConnected) { clearInterval(timer); return; }
    if (await loadState()) $("rtPhones").innerHTML = `<div class="sgrp" style="margin-top:0">Handy an den Stationen</div>` + (rooms.map(phoneLine).join("") || `<p class="sub-intro" style="margin:0">Noch keine Station verbunden.</p>`);
  }, 5000);
}
