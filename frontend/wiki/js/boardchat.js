// Board-Chat: ein Chat mit Ida direkt am Smart Board. Ida kennt das Board in seinem aktuellen Stand (holt es bei jeder Antwort frisch).
// Der Chat liegt in IDA (auch dort in der Chat-Liste); das Wiki reicht nur durch: GET/POST /api/v1/boards/<id>/chat (+ /live, /stop).
// Modell lässt sich oben wechseln (gilt ab der nächsten Nachricht), „Live“ öffnet das Sprach-Gespräch in IDA mit demselben Wissen.

import * as api from "./api.js";
import { esc, renderMarkdown } from "./markdown.js";

let panel = null; // { el, board, ctrl, busy }

const md = (text) => renderMarkdown(text || "", { space: "memory", pageIndex: null, attachments: [], prefixUrl: api.apiUrl });
const time = (iso) => (iso ? new Date(iso).toLocaleString("de-DE", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" }) : "");

export function closeBoardChat() {
  if (!panel) return;
  panel.ctrl?.abort();
  panel.el.remove();
  document.body.classList.remove("bchat-open");
  panel = null;
}

export async function openBoardChat(board, { models = null, modelName = (m) => m, onAnswer = null } = {}) {
  if (panel?.board.id === board.id) return panel.el.querySelector("textarea")?.focus();
  closeBoardChat();
  const el = document.createElement("aside");
  el.className = "bchat";
  el.setAttribute("aria-label", `Chat zum Board ${board.title}`);
  el.innerHTML = `
    <header class="bchat-head">
      <span class="ms">forum</span>
      <div class="bchat-title"><b>${esc(board.title)}</b><small>Chat mit Ida · kennt das Board</small></div>
      <a class="icon-btn" data-live hidden target="_blank" rel="noopener" title="Live sprechen (in IDA)" aria-label="Live sprechen"><span class="ms">graphic_eq</span></a>
      <a class="icon-btn" data-ida hidden target="_blank" rel="noopener" title="In IDA öffnen" aria-label="In IDA öffnen"><span class="ms">open_in_new</span></a>
      <button type="button" class="icon-btn" data-close title="Schließen" aria-label="Schließen"><span class="ms">close</span></button>
    </header>
    <div class="bchat-model"><span class="ms">smart_toy</span><select class="wk-input" data-model aria-label="KI-Modell"><option value="">Lade …</option></select></div>
    <div class="bchat-msgs" data-msgs><div class="board-loading"><span class="ms spin">progress_activity</span> Chat wird geladen …</div></div>
    <form class="bchat-input" data-form>
      <textarea rows="1" placeholder="Frag Ida zum Board …" maxlength="20000"></textarea>
      <button type="submit" class="btn-primary sm" data-send title="Senden" aria-label="Senden"><span class="ms">send</span></button>
    </form>`;
  document.body.appendChild(el);
  document.body.classList.add("bchat-open");
  panel = { el, board, ctrl: null, busy: false, model: "", onAnswer };
  const me = panel;
  el.querySelector("[data-close]").onclick = closeBoardChat;
  const ta = el.querySelector("textarea");
  ta.addEventListener("input", () => { ta.style.height = "auto"; ta.style.height = `${Math.min(160, ta.scrollHeight)}px`; });
  ta.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey && matchMedia("(hover: hover)").matches) { e.preventDefault(); el.querySelector("[data-form]").requestSubmit(); }
  });
  el.querySelector("[data-form]").onsubmit = (e) => {
    e.preventDefault();
    if (me.busy) return stop(me);
    const text = ta.value.trim();
    if (!text) return;
    ta.value = "";
    ta.style.height = "auto";
    send(me, text);
  };
  el.querySelector("[data-model]").onchange = (e) => { me.model = e.target.value; };

  let chat;
  try {
    chat = await api.get(`/api/v1/boards/${board.id}/chat`);
  } catch (err) {
    if (panel === me) el.querySelector("[data-msgs]").innerHTML = `<div class="empty-hint">${esc(err.message)}</div>`;
    return;
  }
  if (panel !== me) return;
  me.model = chat.model || "";
  const ids = [...new Set([...(models?.models || []), ...(me.model ? [me.model] : [])])];
  el.querySelector("[data-model]").innerHTML = ids.length
    ? ids.map((m) => `<option value="${esc(m)}" ${m === me.model ? "selected" : ""}>${esc(modelName(m))}</option>`).join("")
    : `<option value="">Standard</option>`;
  for (const [sel, url] of [["[data-ida]", chat.url], ["[data-live]", chat.live_url]]) {
    const a = el.querySelector(sel);
    if (url) { a.href = url; a.hidden = false; }
  }
  const box = el.querySelector("[data-msgs]");
  box.innerHTML = chat.messages.some((m) => m.role !== "system") ? "" : `<div class="bchat-hello"><span class="ms">auto_awesome</span>
    Frag Ida alles zu diesem Board – sie kennt seinen aktuellen Stand und sucht bei Bedarf weiter. Sie kann das Board auch für dich ändern oder neu laden.</div>`;
  for (const m of chat.messages) {
    if (m.role === "system") addSys(box, m.text);
    else addMsg(box, m);
  }
  scroll(box);
  if (chat.running) stream(me, `/api/v1/boards/${board.id}/chat/live`, null, addMsg(box, { role: "assistant", text: "", tools: [] }));
  else ta.focus();
}

function addSys(box, text) {
  const d = document.createElement("div");
  d.className = "bchat-sys";
  d.textContent = text;
  box.appendChild(d);
}

function addMsg(box, m) {
  const d = document.createElement("div");
  d.className = `bchat-msg ${m.role === "user" ? "me" : "ida"}`;
  d.innerHTML = `${m.tools?.length ? `<div class="bchat-tools">${m.tools.map((t) => `<span>${esc(t)}</span>`).join("")}</div>` : ""}
    <div class="bchat-body ${m.role === "user" ? "" : "md-prose"}"></div>${m.at ? `<small>${m.voice ? "🎙 " : ""}${time(m.at)}</small>` : ""}`;
  const body = d.querySelector(".bchat-body");
  if (m.role === "user") body.textContent = m.text;
  else body.innerHTML = md(m.text);
  box.appendChild(d);
  return d;
}

const scroll = (box, soft = false) => {
  if (!soft || box.scrollHeight - box.scrollTop - box.clientHeight < 140) box.scrollTop = box.scrollHeight;
};

function setBusy(me, on) {
  me.busy = on;
  const b = me.el.querySelector("[data-send]");
  if (b) { b.innerHTML = `<span class="ms">${on ? "stop" : "send"}</span>`; b.title = on ? "Stoppen" : "Senden"; }
}

async function stop(me) {
  try { await api.post(`/api/v1/boards/${me.board.id}/chat/stop`); } catch { /* Antwort läuft dann eben zu Ende */ }
}

function send(me, text) {
  const box = me.el.querySelector("[data-msgs]");
  box.querySelector(".bchat-hello")?.remove();
  addMsg(box, { role: "user", text, at: new Date().toISOString() });
  const bot = addMsg(box, { role: "assistant", text: "", tools: [] });
  scroll(box);
  stream(me, `/api/v1/boards/${me.board.id}/chat`, { text, model: me.model || null }, bot);
}

// NDJSON wie in IDA: {text}, {tool}, {sys}, {done}
async function stream(me, path, body, bot) {
  const box = me.el.querySelector("[data-msgs]");
  const out = bot.querySelector(".bchat-body");
  out.innerHTML = `<span class="bchat-dots"><i></i><i></i><i></i></span>`;
  let text = "";
  let tools = bot.querySelector(".bchat-tools");
  let raf = 0;
  const paint = () => { raf = 0; out.innerHTML = md(text); scroll(box, true); };
  setBusy(me, true);
  me.ctrl = new AbortController();
  try {
    const r = await fetch(api.apiUrl(path), {
      method: body ? "POST" : "GET", credentials: "same-origin", signal: me.ctrl.signal,
      ...(body ? { headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) } : {}),
    });
    if (!r.ok) throw new Error((await r.json().catch(() => ({}))).detail || `Fehler ${r.status}`);
    const reader = r.body.getReader();
    const dec = new TextDecoder();
    let buf = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      let i;
      while ((i = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, i).trim();
        buf = buf.slice(i + 1);
        if (!line) continue;
        const ev = JSON.parse(line);
        if (typeof ev.text === "string") {
          text += ev.text;
          if (!raf) raf = requestAnimationFrame(paint);
        } else if (ev.tool) {
          if (!tools) {
            tools = document.createElement("div");
            tools.className = "bchat-tools";
            bot.prepend(tools);
          }
          tools.insertAdjacentHTML("beforeend", `<span>${esc(ev.tool.name || "Werkzeug")}</span>`);
          if (!text) out.innerHTML = `<span class="bchat-dots"><i></i><i></i><i></i></span>`;
          scroll(box, true);
        } else if (ev.sys) {
          addSys(box, ev.sys);
        } else if (ev.done && !ev.done.ok && !text.trim()) {
          text = `*${ev.done.error || "Ida konnte nicht antworten"}*`;
        }
      }
    }
  } catch (err) {
    if (err.name === "AbortError") return;
    text += `${text ? "\n\n" : ""}*${err.message || "Verbindung unterbrochen"}*`;
  } finally {
    if (panel === me) setBusy(me, false);
  }
  if (raf) cancelAnimationFrame(raf);
  if (!text.trim()) text = "*Keine Antwort*";
  paint();
  bot.insertAdjacentHTML("beforeend", `<small>${time(new Date().toISOString())}</small>`);
  if (tools) me.onAnswer?.(); // Ida hat Werkzeuge benutzt – vielleicht das Board geändert: Ansicht auffrischen
}
