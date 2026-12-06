// Einstellungen → Lautsprecher → SD-Karte für die IDA Station (Raspberry Pi).
// Ein Browser darf keine SD-Karte beschreiben: IDA zeigt einen Befehl für das Terminal des eigenen PCs.
import { api } from "../../api.js";
import { esc, toast } from "../../ui/dom.js";
import { subHead } from "./index.js";

const STORE = "ida-sd-cfg";   // WLAN-Name, Land, Name, Raum fürs nächste Mal (das Passwort fragt das Terminal selbst)

const html = () => subHead("SD-Karte für die Station", "/einstellungen/lautsprecher") + `
  <p class="sub-intro">Beschreibt eine SD-Karte mit dem fertigen Image der IDA Station (Raspberry Pi 3B+ und neuer, mit Display).
    Du fügst einen Befehl im Terminal deines PCs ein. Der lädt das Image, du wählst dort die Karte aus, und es wird direkt auf deinem PC geschrieben.</p>

  <div class="pcard">
    <div class="kv"><span>Image</span><b id="sdImage">prüfe …</b></div>
    <div class="fld-row">
      <label class="fld"><span>WLAN-Name</span><input id="sdSsid" autocomplete="off"></label>
      <label class="fld"><span>Gerätename</span><input id="sdHost" value="ida-station" autocomplete="off"></label>
    </div>
    <div class="fld-row">
      <label class="fld"><span>Raum</span><input id="sdRoom" placeholder="z. B. Wohnzimmer" autocomplete="off"></label>
      <label class="fld"><span>Land (WLAN)</span><input id="sdCountry" value="DE" maxlength="2" autocomplete="off"></label>
    </div>
    <p class="sub-intro" style="margin:0">Das WLAN-Passwort steht nicht im Befehl. Das Terminal fragt dich danach.</p>
  </div>

  <div class="pcard">
    <div class="sgrp" style="margin-top:0">Windows <small>(PowerShell als Administrator)</small></div>
    <pre class="code" id="sdWin" style="white-space:pre-wrap;word-break:break-all;user-select:all"></pre>
    <div class="btn-row"><button class="es-btn" data-copy="sdWin"><span class="ms">content_copy</span>Kopieren</button></div>
    <div class="sgrp">Linux / macOS</div>
    <pre class="code" id="sdUnix" style="white-space:pre-wrap;word-break:break-all;user-select:all"></pre>
    <div class="btn-row"><button class="es-btn" data-copy="sdUnix"><span class="ms">content_copy</span>Kopieren</button></div>
  </div>

  <details class="pcard" open><summary class="sub-intro" style="cursor:pointer">So geht es</summary>
    <ol class="sub-intro" style="margin:8px 0 0 18px">
      <li>SD-Karte in den Kartenleser deines PCs stecken.</li>
      <li>Windows: Startmenü → „PowerShell“ → Rechtsklick → <b>Als Administrator ausführen</b>. Befehl einfügen.</li>
      <li>Im Terminal die Nummer der SD-Karte eintippen (es werden nur USB-/SD-Laufwerke angeboten, nie die Systemplatte), WLAN-Passwort eingeben, mit <b>JA</b> bestätigen.</li>
      <li>Karte in den Pi, Display und Strom anschließen. Nach 1–2 Minuten erscheint die Uhr, darunter die Adresse der Verwaltungsseite (<code>http://&lt;Gerätename&gt;.local:8081</code>).</li>
      <li>Pi in IDA Health koppeln: in Health <b>„Gerät hinzufügen“</b>, Code kopieren, auf der Verwaltungsseite bei „IDA Health“ einfügen.</li>
    </ol></details>`;

export async function render(el) {
  el.innerHTML = html();
  const $ = (id) => el.querySelector(`#${id}`);
  let timer = 0;

  try {
    const s = JSON.parse(localStorage.getItem(STORE) || "{}");
    for (const [k, id] of [["ssid", "sdSsid"], ["host", "sdHost"], ["room", "sdRoom"], ["country", "sdCountry"]]) if (s[k]) $(id).value = s[k];
  } catch { /* egal */ }

  api.get("/speaker-sd/image")
    .then((i) => { $("sdImage").textContent = `bereit (${(i.size / 1024 ** 2).toFixed(0)} MB, ${String(i.date || "").slice(0, 10)})`; })
    .catch((e) => { $("sdImage").textContent = e.message; });

  const update = async () => {
    const v = { ssid: $("sdSsid").value.trim(), host: $("sdHost").value.trim() || "ida-station", room: $("sdRoom").value.trim(), country: $("sdCountry").value.trim() || "DE" };
    localStorage.setItem(STORE, JSON.stringify(v));
    try {
      const q = new URLSearchParams(v).toString();
      const c = await api.get(`/speaker-sd/command?${q}`);
      if (!el.isConnected) return;
      $("sdWin").textContent = c.windows;
      $("sdUnix").textContent = c.unix;
    } catch (e) { $("sdWin").textContent = e.message; $("sdUnix").textContent = ""; }
  };
  const later = () => { clearTimeout(timer); timer = setTimeout(update, 300); };
  for (const id of ["sdSsid", "sdHost", "sdRoom", "sdCountry"]) $(id).oninput = later;

  el.querySelectorAll("[data-copy]").forEach((b) => {
    b.onclick = async () => {
      try { await navigator.clipboard.writeText($(b.dataset.copy).textContent); toast("Befehl kopiert"); }
      catch { toast("Kopieren nicht möglich, markiere den Befehl von Hand"); }
    };
  });
  await update();
}
