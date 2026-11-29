// Einstellungen → Kontext-Links: alle Links /k/…, die Ida angelegt hat (z. B. an Terminen) – öffnen, kopieren, verlängern, löschen.
import { api } from "../../api.js";
import { esc, toast } from "../../ui/dom.js";
import { subHead } from "./index.js";

const date = (iso) => new Date(iso).toLocaleDateString("de-DE", { day: "2-digit", month: "2-digit", year: "numeric" });

function expiry(l) {
  if (l.abgelaufen) return `<span class="kx-bad">abgelaufen am ${date(l.ablauf)}</span>`;
  return l.ablauf ? `läuft ab am ${date(l.ablauf)}` : "läuft nie ab";
}

export async function render(el) {
  const draw = async () => {
    let links;
    try { links = (await api.get("/kontext")).links; } catch (err) { el.innerHTML = subHead("Kontext-Links", "/einstellungen") + `<p class="sub-intro">${esc(err.message)}</p>`; return; }
    el.innerHTML = subHead("Kontext-Links", "/einstellungen") + `
      <p class="sub-intro">Ida legt Kontext-Links an, zum Beispiel an einem Termin. Wer ihn öffnet, landet in einem Chat mit Ida, die schon alles zum Thema weiß, getippt oder per Live-Gespräch. Ein Link läuft nach 30 Tagen ab, außer du sagst Ida etwas anderes. Der Chat dahinter bleibt auch danach.</p>
      ${links.length ? links.map((l) => `
        <div class="srow kx-row" data-id="${esc(l.id)}">
          <span class="smain"><b>${esc(l.titel)}</b>
            <small>${expiry(l)} · ${l.geoeffnet ? `${l.geoeffnet}× geöffnet` : "noch nicht geöffnet"}${l.termin ? " · an einem Termin" : ""}</small>
            <small class="kx-ctx">${esc(l.kontext.slice(0, 160))}${l.kontext.length > 160 ? " …" : ""}</small></span>
          <span class="kx-acts">
            ${l.chat_id ? `<a class="icon-btn" href="/chat/${esc(l.chat_id)}" title="Chat öffnen" aria-label="Chat öffnen"><span class="ms">forum</span></a>` : ""}
            <button type="button" class="icon-btn" data-act="copy" title="Link kopieren" aria-label="Link kopieren"><span class="ms">link</span></button>
            <button type="button" class="icon-btn" data-act="extend" title="Ablauf ändern" aria-label="Ablauf ändern"><span class="ms">event_repeat</span></button>
            <button type="button" class="icon-btn" data-act="del" title="Löschen" aria-label="Löschen"><span class="ms">delete</span></button>
          </span></div>`).join("") : `<div class="soon-box"><span class="ms">link</span>Noch keine Kontext-Links. Sag Ida zum Beispiel: „Mach mir für den Zahnarzt-Termin einen Kontext-Link.“</div>`}`;
    el.querySelectorAll(".kx-row").forEach((row) => {
      const l = links.find((x) => x.id === row.dataset.id);
      row.onclick = async (e) => {
        const act = e.target.closest("[data-act]")?.dataset.act;
        if (!act) return;
        try {
          if (act === "copy") {
            await navigator.clipboard.writeText(l.url);
            toast("Link kopiert");
          } else if (act === "extend") {
            const v = prompt("Wann soll der Link ablaufen?\n„nie“, eine Anzahl Tage (z. B. 30) oder ein Datum (JJJJ-MM-TT)", l.ablauf ? "30" : "nie");
            if (v === null) return;
            await api.patch(`/kontext/${l.id}`, { ablauf: v.trim() });
            draw();
          } else if (act === "del") {
            if (!confirm(`Kontext-Link „${l.titel}“ löschen? Der Chat dahinter bleibt.`)) return;
            await api.del(`/kontext/${l.id}`);
            draw();
          }
        } catch (err) {
          toast(err.message);
        }
      };
    });
  };
  await draw();
}
