// Einstellungen → Lautsprecher → Board per USB: Firmware installieren und WLAN/Server/Raum einstellen,
// direkt in IDA statt auf der eigenen Flash-Seite. Die Dateien (Firmware, esptool-js) reicht IDA vom Flash-Container
// durch (/api/v1/speaker/flash/…). Am PC über Web Serial, auf Android über WebUSB (web-serial-polyfill).
import { esc, toast } from "../../ui/dom.js";
import { subHead } from "./index.js";

const BASE = "/api/v1/speaker/flash/";
const ESPRESSIF_VID = 0x303a;
const STORE = "ida-board-cfg";   // WLAN-Name und Raum fürs nächste Board (nie Passwort/Schlüssel)

/** Firmware-Version, die gerade zum Installieren bereitliegt ("" = unbekannt). */
export async function latestFirmware() {
  try {
    const r = await fetch(`${BASE}fw/version.txt`, { cache: "no-store" });
    return r.ok ? (await r.text()).trim() : "";
  } catch { return ""; }
}

/** Versionen teilweise als Zahlen vergleichen (0.3.10 > 0.3.9). <0: a älter als b. */
export function cmpVersion(a, b) {
  const pa = String(a).split(/[.-]/).map((x) => parseInt(x, 10) || 0);
  const pb = String(b).split(/[.-]/).map((x) => parseInt(x, 10) || 0);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const d = (pa[i] || 0) - (pb[i] || 0);
    if (d) return d;
  }
  return 0;
}

const html = () => subHead("Board per USB", "/einstellungen/lautsprecher") + `
  <p class="sub-intro">Firmware <b id="flVersion">…</b> fürs Waveshare ESP32-S3-AUDIO-Board. Board per USB-C ans Handy (Android, Chrome) oder an den PC (Chrome/Edge) stecken.</p>
  <div class="pcard">
    <div class="kv"><span>Browser</span><b id="flCheck">prüfe …</b></div>
    <p class="sub-intro" id="flCheckHint" style="margin:0"></p>
  </div>

  <div class="pcard" id="flCfgCard">
    <div class="sgrp" style="margin-top:0">Einstellungen</div>
    <p class="sub-intro" style="margin:0">WLAN, Server und Raum übers Kabel. Ein schon freigegebenes Board öffnet sich beim Anstecken von selbst.</p>
    <div class="btn-row"><button class="es-btn" id="flCfgConnect" disabled><span class="ms">usb</span>Einstellungen vom Board lesen</button></div>
    <p class="sub-intro" id="flCfgAuto" style="margin:0"></p>
    <div id="flCfgStatus"></div>
    <form id="flCfgForm" hidden>
      <p class="sub-intro" id="flMove" hidden style="margin:0"></p>
      <div class="fld-row">
        <label class="fld"><span>WLAN-Name</span><input id="flSsid" list="flNets" autocomplete="off" required></label>
        <label class="fld"><span>WLAN-Passwort</span><input id="flPass" type="password" autocomplete="off"></label>
      </div>
      <datalist id="flNets"></datalist>
      <div class="btn-row"><button type="button" class="es-btn" id="flScan"><span class="ms">wifi_find</span><span>WLAN suchen</span></button></div>
      <label class="fld"><span>Server</span><input id="flServer" required autocomplete="off"></label>
      <div class="fld-row">
        <label class="fld"><span>Schlüssel</span><input id="flToken" type="password" autocomplete="off"></label>
        <label class="fld"><span>Raum (nur für neue Boards)</span><input id="flRoom" placeholder="z. B. Küche" autocomplete="off"></label>
      </div>
      <div class="btn-row"><button class="es-btn primary" id="flCfgSave" type="submit"><span class="ms">save</span>Speichern und neu starten</button></div>
    </form>
    <p class="sub-intro" id="flCfgResult" style="margin:0"></p>
  </div>

  <div class="pcard" id="flFlashCard">
    <div class="sgrp" style="margin-top:0">Firmware installieren</div>
    <p class="sub-intro" style="margin:0">Auf <b>Verbinden</b> tippen und das Board wählen („USB JTAG/serial debug unit“ oder „Espressif“). Klappt das nicht: <b>BOOT</b> halten, kurz <b>RESET</b> drücken, BOOT loslassen, nochmal.</p>
    <div class="btn-row">
      <button class="es-btn" id="flConnect" disabled><span class="ms">usb</span>Verbinden</button>
      <button class="es-btn primary" id="flFlash" disabled><span class="ms">system_update</span>Installieren</button>
    </div>
    <p class="sub-intro" id="flChip" style="margin:0"></p>
    <label class="srow"><span class="smain"><b>Alles neu</b><small>Löscht auch WLAN, Server und Raum. Nur für ein neues Board oder wenn etwas klemmt.</small></span><input type="checkbox" id="flEraseAll"></label>
    <progress id="flProgress" max="100" value="0" hidden style="width:100%"></progress>
    <p class="sub-intro" id="flResult" style="margin:0"></p>
  </div>

  <details class="pcard"><summary class="sub-intro" style="cursor:pointer">Protokoll</summary>
    <pre class="mono" id="flLog" style="white-space:pre-wrap;word-break:break-all;max-height:240px;overflow:auto;font-size:12px"></pre></details>`;

export async function render(el) {
  el.innerHTML = html();
  const $ = (id) => el.querySelector(`#${id}`);
  const alive = () => el.isConnected && $("flLog");
  const logEl = $("flLog");
  const log = (t) => { logEl.textContent += `${t}\n`; logEl.scrollTop = logEl.scrollHeight; };
  const say = (id, text, bad) => { const e = $(id); e.textContent = text; e.style.color = bad ? "#f28b82" : ""; };
  const terminal = { clean() {}, writeLine: log, write(d) { logEl.textContent += d; } };

  let serialApi = null, ESPLoader = null, Transport = null;
  let transport = null, loader = null, flashArgs = null, flashing = false;
  let defaults = { server: "", token: "" };
  let cfgPort = null, cfgReader = null, cfgWaiters = [], cfgBoard = null, cfgBusy = false, watchTimer = null;

  // ---------- Browser und Dateien ----------
  if (!window.isSecureContext) {
    say("flCheck", "nur über https", true);
  } else if ("serial" in navigator) {
    serialApi = navigator.serial;
    say("flCheck", "USB bereit (Web Serial)");
  } else if ("usb" in navigator) {
    say("flCheck", "USB bereit (WebUSB)");
  } else {
    say("flCheck", "kann kein USB", true);
    say("flCheckHint", "Nimm Chrome auf Android oder Chrome/Edge am PC. iPhone/Safari geht nicht.");
  }
  try {
    ({ ESPLoader, Transport } = await import(`${BASE}vendor/esptool-0.7.1.js`));
    if (!serialApi && "usb" in navigator) serialApi = (await import(`${BASE}vendor/web-serial-polyfill-1.0.15.js`)).serial;
  } catch (e) {
    say("flCheck", "Flash-Werkzeug nicht geladen", true);
    say("flCheckHint", e.message);
    serialApi = null;
  }
  if (!alive()) return;
  if (serialApi) { $("flConnect").disabled = false; $("flCfgConnect").disabled = false; }

  const [version] = await Promise.all([
    latestFirmware(),
    fetch(`${BASE}fw/flasher_args.json`, { cache: "no-store" }).then((r) => (r.ok ? r.json() : null)).then((j) => { flashArgs = j; }).catch(() => {}),
    fetch(`${BASE}board-config.json`, { cache: "no-store" }).then((r) => (r.ok ? r.json() : {})).then((j) => { defaults = { ...defaults, ...j }; }).catch(() => {}),
  ]);
  $("flVersion").textContent = version || "fehlt";
  if (!flashArgs) say("flResult", "Firmware-Dateien fehlen (Flash-Container, FLASHER_URL).", true);

  // ---------- Installieren ----------
  const dropTransport = async () => {
    if (transport) await transport.disconnect().catch(() => {});
    transport = null;
  };

  $("flConnect").onclick = async () => {
    $("flConnect").disabled = true;
    flashing = true;   // kein Auto-Öffnen der Einstellungen, solange installiert wird
    try {
      await closeCfg();
      await dropTransport();
      const port = await serialApi.requestPort({ filters: [{ usbVendorId: ESPRESSIF_VID }] });
      transport = new Transport(port, false);
      loader = new ESPLoader({ transport, baudrate: 921600, terminal, debugLogging: false });
      say("flChip", "Verbinde …");
      const chip = await loader.main();
      if (!/ESP32-S3/i.test(chip)) {
        say("flChip", `Falscher Chip: ${chip}. Diese Firmware ist nur für ESP32-S3.`, true);
        await dropTransport();
        return;
      }
      say("flChip", `Verbunden: ${chip}`);
      $("flFlash").disabled = !flashArgs;
    } catch (e) {
      log(`Fehler: ${e?.message || e}`);
      say("flChip", e?.name === "NotFoundError" ? "Kein Board gewählt."
        : "Verbindung klappt nicht. BOOT halten, RESET drücken, BOOT loslassen, dann nochmal.", true);
      await dropTransport();
    } finally {
      $("flConnect").disabled = false;
      if (!transport) flashing = false;
    }
  };

  $("flFlash").onclick = async () => {
    const progress = $("flProgress");
    $("flFlash").disabled = $("flConnect").disabled = true;
    try {
      say("flResult", "Lade Firmware …");
      const fileArray = [];
      for (const [addr, path] of Object.entries(flashArgs.flash_files).sort((a, b) => parseInt(a[0], 16) - parseInt(b[0], 16))) {
        const r = await fetch(`${BASE}fw/${path}`, { cache: "no-store" });
        if (!r.ok) throw new Error(`${path}: HTTP ${r.status}`);
        const data = new Uint8Array(await r.arrayBuffer());
        fileArray.push({ data, address: parseInt(addr, 16) });
        log(`${path} → ${addr} (${data.length} Bytes)`);
      }
      const sizes = fileArray.map((f) => f.data.length);
      const total = sizes.reduce((s, n) => s + n, 0);
      const eraseAll = $("flEraseAll").checked;
      say("flResult", eraseAll ? "Lösche alles und installiere … (dauert etwas)" : "Installiere …");
      progress.hidden = false;
      progress.value = 0;
      await loader.writeFlash({
        fileArray, flashMode: "keep", flashFreq: "keep", flashSize: "keep", eraseAll, compress: true,
        reportProgress: (i, written, size) => {
          const before = sizes.slice(0, i).reduce((s, n) => s + n, 0);
          progress.value = Math.min(100, Math.round(((before + (written / size) * sizes[i]) / total) * 100));
        },
      });
      progress.value = 100;
      try { await loader.after("hard_reset"); } catch { /* beim Neustart trennt sich USB: normal */ }
      await dropTransport();
      say("flResult", `Fertig, Firmware ${version} ist drauf. Startet das Board nicht von selbst neu: RESET drücken.${eraseAll ? " Danach oben einrichten." : ""}`);
      say("flChip", "");
      toast("Firmware installiert");
      setTimeout(autoConnect, 4000);   // danach die Einstellungen öffnen
    } catch (e) {
      log(`Fehler: ${e?.message || e}`);
      say("flResult", `Installation fehlgeschlagen: ${e?.message || e}. Kabel prüfen, neu verbinden und nochmal.`, true);
    } finally {
      $("flConnect").disabled = false;
      $("flFlash").disabled = !transport || !flashArgs;
      flashing = false;
    }
  };

  // ---------- Einstellungen per USB ----------
  // Die Firmware hört auf JSON-Zeilen ({"cmd":"get"|"scan"|"set"}) und antwortet mit "IDA:{json}" (firmware/main/usbcfg.c).
  const onBoardMessage = (msg) => {
    const waiting = cfgWaiters;
    cfgWaiters = [];
    for (const w of waiting) if (w.types.includes(msg.type)) w.resolve(msg); else cfgWaiters.push(w);
  };
  const waitFor = (types, ms) => new Promise((resolve, reject) => {
    const w = { types, resolve };
    cfgWaiters.push(w);
    setTimeout(() => { cfgWaiters = cfgWaiters.filter((x) => x !== w); reject(new Error("Board antwortet nicht")); }, ms);
  });

  async function readLoop(port) {
    const decoder = new TextDecoder();
    let buf = "";
    try {
      cfgReader = port.readable.getReader();
      for (;;) {
        const { value, done } = await cfgReader.read();
        if (done) break;
        buf += decoder.decode(value, { stream: true });
        let nl;
        while ((nl = buf.search(/[\r\n]/)) >= 0) {
          const line = buf.slice(0, nl);
          buf = buf.slice(nl + 1);
          const at = line.indexOf("IDA:{");
          if (at >= 0) { try { onBoardMessage(JSON.parse(line.slice(at + 4))); } catch { log(`? ${line}`); } }
          else if (line.trim()) log(line.replace(/\x1b\[[0-9;]*m/g, ""));   // eslint-disable-line no-control-regex
        }
        if (buf.length > 4096) buf = "";
      }
    } catch { /* Board neu gestartet oder abgesteckt */ } finally {
      try { cfgReader.releaseLock(); } catch { /* schon frei */ }
      cfgReader = null;
    }
  }

  async function send(obj) {
    const writer = cfgPort.writable.getWriter();
    try { await writer.write(new TextEncoder().encode(`\n${JSON.stringify(obj)}\n`)); } finally { writer.releaseLock(); }
  }

  async function closeCfg() {
    if (!cfgPort) return;
    const port = cfgPort;
    cfgPort = null;
    if (cfgReader) await cfgReader.cancel().catch(() => {});
    await port.close().catch(() => {});
  }

  async function askInfo() {
    for (let i = 0; i < 3; i++) {   // beim Öffnen startet das Board evtl. neu
      const p = waitFor(["info"], 2500);
      await send({ cmd: "get" });
      try { return await p; } catch { /* nochmal */ }
    }
    throw new Error("Board antwortet nicht");
  }

  const dot = (ok, warn) => `<span class="sdot inline" style="background:${ok ? "var(--mint-accent, #81c995)" : warn ? "#f0b85a" : "#f28b82"}"></span>`;
  function showStatus(info) {
    const behind = version && info.fw && cmpVersion(info.fw, version) < 0;
    let h = `<div class="kv"><span>Board</span><b>${esc(info.id)}</b></div>
      <div class="kv"><span>Firmware</span><b>${esc(info.fw)}${behind ? ` · Update auf ${esc(version)} unten` : ""}</b></div>
      <div class="kv"><span>WLAN</span><b>${dot(info.wifi, info.complete)}${info.wifi ? `verbunden${info.ip ? ` (${esc(info.ip)})` : ""}` : esc(info.wifi_state && info.wifi_state !== "ok" ? info.wifi_state : "nicht verbunden")}</b></div>
      <div class="kv"><span>Server</span><b>${dot(info.server_ok, info.complete)}${info.server_ok ? "verbunden" : esc(info.server_state && info.server_state !== "ok" ? info.server_state : "nicht verbunden")}</b></div>`;
    if (info.wifi && !info.server_ok && info.ram) h += `<p class="sub-intro mono" style="margin:0;font-size:12px">${esc(`${info.server}: ${info.server_error || "verbindet noch …"} · RAM ${info.ram}/${info.ram_block}${info.ram_min != null ? ` (min ${info.ram_min})` : ""}`)}</p>`;
    if (!info.complete) h += `<p class="sub-intro" style="margin:0">Noch nicht eingerichtet.</p>`;
    $("flCfgStatus").innerHTML = h;
  }

  function fillForm(info) {
    const mem = (() => { try { return JSON.parse(localStorage.getItem(STORE)) || {}; } catch { return {}; } })();
    $("flSsid").value = info.ssid || mem.ssid || "";
    $("flPass").value = "";
    $("flPass").placeholder = info.has_pass ? "gespeichert, leer = unverändert" : "";
    // Die Adresse von IDA gewinnt: so ziehen auch schon eingerichtete Boards auf ida.kulbarts.com um
    $("flServer").value = defaults.server || info.server || "";
    const moving = defaults.server && info.server && info.server !== defaults.server;
    $("flMove").hidden = !moving;
    if (moving) $("flMove").innerHTML = `Das Board nutzt noch <b>${esc(info.server)}</b>. Speichern stellt es auf IDA um.`;
    $("flToken").value = defaults.token || "";   // Schlüssel vom Server immer mitschicken, falls er sich geändert hat
    $("flToken").placeholder = info.has_token ? "gespeichert, leer = unverändert" : "";
    $("flRoom").value = info.room || mem.room || "";
    $("flCfgForm").hidden = false;
  }

  async function openPort(port) {
    if (!port) {
      const known = (await serialApi.getPorts().catch(() => [])) || [];
      port = known.find((p) => (p.getInfo ? p.getInfo().usbVendorId : ESPRESSIF_VID) === ESPRESSIF_VID)
        || await serialApi.requestPort({ filters: [{ usbVendorId: ESPRESSIF_VID }] });
    }
    await port.open({ baudRate: 115200 });
    return port;
  }

  async function cfgConnect(opts = {}) {
    if (cfgBusy || !alive()) return;
    cfgBusy = true;
    say("flCfgResult", "");
    $("flCfgConnect").disabled = true;
    try {
      if (transport && !opts.auto) {   // hängt noch im Flash-Modus: freigeben und neu starten
        try { await loader.after("hard_reset"); } catch { /* egal */ }
        await dropTransport();
        flashing = false;
        $("flFlash").disabled = true;
        say("flChip", "");
        await new Promise((r) => setTimeout(r, 1500));
      }
      await closeCfg();
      $("flCfgStatus").textContent = "Verbinde …";
      try { cfgPort = await openPort(opts.port); } catch (e) {
        if (e?.name === "NotFoundError") throw new Error("Kein Board gewählt");
        if (opts.auto) throw e;
        cfgPort = await openPort(await serialApi.requestPort({ filters: [{ usbVendorId: ESPRESSIF_VID }] }));   // alter Port nach Neustart ungültig
      }
      readLoop(cfgPort);
      $("flCfgStatus").textContent = "Frage das Board …";
      cfgBoard = await askInfo();
      showStatus(cfgBoard);
      fillForm(cfgBoard);
      say("flCfgAuto", "");
      if (!cfgBoard.wifi) scanNets();
      watchStatus();
    } catch (e) {
      log(`Einstellungen: ${e?.message || e}`);
      $("flCfgStatus").textContent = "";
      if (opts.auto) say("flCfgAuto", "Board gefunden, antwortet aber nicht. Neue Firmware unten installieren oder kurz RESET drücken.");
      else say("flCfgResult", e?.message === "Kein Board gewählt" ? "Kein Board gewählt."
        : "Keine Antwort vom Board. Kurz RESET drücken (oder neu anstecken) und nochmal. Hat es noch eine alte Firmware, erst unten installieren.", true);
      await closeCfg();
    } finally {
      if (alive()) $("flCfgConnect").disabled = false;
      cfgBusy = false;
    }
  }

  // Nach dem Neustart verbindet sich das Board erst: Status noch eine Weile nachfragen
  function watchStatus() {
    clearTimeout(watchTimer);
    let rounds = 0;
    const tick = async () => {
      if (!alive() || !cfgPort || !cfgBoard?.complete || (cfgBoard.wifi && cfgBoard.server_ok) || ++rounds > 15) return;
      try {
        const p = waitFor(["info"], 2500);
        await send({ cmd: "get" });
        cfgBoard = await p;
        showStatus(cfgBoard);
      } catch { /* nächste Runde */ }
      watchTimer = setTimeout(tick, 3000);
    };
    watchTimer = setTimeout(tick, 3000);
  }

  async function autoConnect() {
    if (!alive() || !serialApi || flashing || transport || cfgPort || cfgBusy) return;
    const ports = (await serialApi.getPorts().catch(() => [])) || [];
    const port = ports.find((p) => !p.getInfo || p.getInfo().usbVendorId === ESPRESSIF_VID);
    if (!port) {
      say("flCfgAuto", "Board anstecken. Beim ersten Mal „Einstellungen vom Board lesen“ antippen und das Board freigeben, danach öffnet es sich beim Anstecken von selbst.");
      return;
    }
    await cfgConnect({ auto: true, port });
  }

  async function scanNets() {
    if (!cfgPort) return;
    const btn = $("flScan");
    const label = btn.lastElementChild;
    btn.disabled = true;
    label.textContent = "Suche …";
    try {
      const p = waitFor(["scan"], 15000);
      await send({ cmd: "scan" });
      const r = await p;
      if (!r.ok) throw new Error(r.error || "Suche fehlgeschlagen");
      const seen = new Set();
      const list = $("flNets");
      list.innerHTML = "";
      for (const n of r.nets.sort((a, b) => b.rssi - a.rssi)) {
        if (seen.has(n.ssid)) continue;
        seen.add(n.ssid);
        const o = document.createElement("option");
        o.value = n.ssid;
        o.label = n.rssi > -60 ? "stark" : n.rssi > -75 ? "mittel" : "schwach";
        list.appendChild(o);
      }
      label.textContent = `${seen.size} gefunden`;
    } catch (e) {
      log(`WLAN-Suche: ${e.message}`);
      label.textContent = "WLAN suchen";
    } finally {
      btn.disabled = false;
    }
  }

  $("flCfgConnect").onclick = () => cfgConnect();
  $("flScan").onclick = scanNets;
  $("flCfgForm").onsubmit = async (ev) => {
    ev.preventDefault();
    if (!cfgPort) { say("flCfgResult", "Erst „Einstellungen vom Board lesen“.", true); return; }
    const v = (id) => $(id).value.trim();
    const msg = { cmd: "set", ssid: v("flSsid"), pass: $("flPass").value, server: v("flServer"), token: v("flToken"), room: v("flRoom") };
    if (!msg.ssid || !msg.server) { say("flCfgResult", "WLAN-Name und Server ausfüllen.", true); return; }
    if (!cfgBoard.has_pass && !msg.pass) {
      if (!confirm("Kein WLAN-Passwort eingetragen. Ist das WLAN offen?")) return;
      msg.open = true;
    }
    $("flCfgSave").disabled = true;
    try {
      say("flCfgResult", "Speichere …");
      const p = waitFor(["set"], 5000);
      await send(msg);
      const r = await p;
      if (!r.ok) throw new Error(r.error || "Speichern fehlgeschlagen");
      localStorage.setItem(STORE, JSON.stringify({ ssid: msg.ssid, room: msg.room }));
      say("flCfgResult", "Gespeichert. Das Board startet neu und verbindet sich, der Status erscheint gleich von selbst.");
      $("flCfgForm").hidden = true;
      $("flCfgStatus").textContent = "";
      await closeCfg();
    } catch (e) {
      say("flCfgResult", `Nicht gespeichert: ${e.message}`, true);
    } finally {
      $("flCfgSave").disabled = false;
    }
  };

  // Anstecken/Abstecken beobachten; beim Verlassen der Seite alles wieder abbauen
  const target = serialApi && ("serial" in navigator ? navigator.serial : navigator.usb);
  const onPlug = () => setTimeout(autoConnect, 1500);   // Firmware erst hochfahren lassen
  const onUnplug = async () => {
    if (!cfgPort) return;
    await closeCfg();
    clearTimeout(watchTimer);
    if (alive()) $("flCfgStatus").textContent = "Board abgesteckt oder startet neu …";
  };
  target?.addEventListener?.("connect", onPlug);
  target?.addEventListener?.("disconnect", onUnplug);
  const leave = setInterval(async () => {
    if (alive()) return;
    clearInterval(leave);
    clearTimeout(watchTimer);
    target?.removeEventListener?.("connect", onPlug);
    target?.removeEventListener?.("disconnect", onUnplug);
    await closeCfg();
    await dropTransport();
  }, 1000);
  if (serialApi) autoConnect();
}
