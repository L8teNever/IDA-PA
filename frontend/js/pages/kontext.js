// /k/<token>: Kontext-Link öffnen (z. B. aus einem Termin) – führt in den Chat mit Ida, der alles zum Thema weiß.
import { api } from "../api.js";
import { navigate } from "../router.js";
import { $, esc } from "../ui/dom.js";
import { setView } from "../ui/shell.js";

export async function kontextPage({ token }) {
  setView("page");
  $("page").innerHTML = `<div class="soon-box" style="margin-top:40px"><span class="ms">link</span>Chat wird geöffnet …</div>`;
  try {
    const r = await api.post(`/kontext/${encodeURIComponent(token)}/open`);
    return navigate(`/chat/${r.chat_id}`, { replace: true });
  } catch (err) {
    const gone = err.status === 410;
    // abgelaufen: der Link öffnet nichts mehr, der Chat dahinter bleibt aber in der Chat-Liste
    $("page").innerHTML = `<div class="soon-box" style="margin-top:40px"><span class="ms">${gone ? "link_off" : "error"}</span>
      ${gone ? "Dieser Kontext-Link ist abgelaufen." : esc(err.message)}<br><br>
      ${gone && err.chatId ? `<a class="es-btn" href="/chat/${esc(err.chatId)}">Zum Chat von damals</a> ` : ""}<a class="es-btn" href="/">Zur Startseite</a></div>`;
  }
}
