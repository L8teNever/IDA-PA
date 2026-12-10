// Chat view: shows a conversation and streams new answers. Used by "/", "/a/:id" (new chat) and "/chat/:id",
// and for the threads of the code area ("/code/:project/:thread"): same view with the code bar on top.
import { api, followChat, streamChat } from "../api.js";
import { setUrl } from "../router.js";
import { agentById, agentOf, colors, face, mainAgent, modelInfo, state } from "../store.js";
import { askHtml, isAsk, watchAsks } from "../ui/askcard.js";
import { approvalHtml, bindCodeBar, codeBar, refreshBar } from "../ui/codebar.js";
import { mountCodePanes } from "../ui/codepanes.js";
import { $, esc, fmtDateTime, md, toast } from "../ui/dom.js";
import { userHtml } from "../ui/quote.js";
import { liveFor } from "../ui/live.js";
import { flashMood, moodForTool, setLive } from "../ui/mascot.js";
import { setAgent, setView } from "../ui/shell.js";

// current conversation: { id|null, agentId, model, accountId }; code threads also: project (from /code/projects/:id), mode (rights)
export const ctx = { id: null, agentId: null, model: null, accountId: null, busy: false, project: null, mode: "ask" };

const stageOf = (a) => (a.home === "timeline" ? "home" : "agent");

// the answer this page is following right now (the answer itself runs on the server and goes on without us)
let following = null; // AbortController

function detach() {
  if (following) { following.abort(); following = null; }
}

// the composer still shows "answering" from a stream we left: back to normal
function idle() {
  if (document.body.classList.contains("answering")) document.dispatchEvent(new CustomEvent("chat:done", { detail: { stopped: false, ok: true } }));
}

export function newChat(agent) {
  detach();
  Object.assign(ctx, { id: null, agentId: agent.id, busy: false, project: null });
  document.dispatchEvent(new CustomEvent("chat:switch"));
  document.dispatchEvent(new CustomEvent("chat:opened"));
  idle();
  $("messages").innerHTML = "";
}

// the bar above a code thread: project, branch, rights, changes
function showCodeBar() {
  $("messages").insertAdjacentHTML("afterbegin", codeBar(ctx.project, ctx.mode));
  bindBar();
  mountCodePanes(ctx.project, () => ctx.id);
}
function bindBar() {
  bindCodeBar(async (mode) => {
    if (ctx.id) {
      try { await api.patch(`/code/threads/${ctx.id}`, { permission_mode: mode }); } catch (e) { return toast(e.message); }
    }
    ctx.mode = mode;
    refreshBar(ctx.project.id, mode);
  });
}
document.addEventListener("code:bar", () => { if (ctx.project) bindBar(); });
document.addEventListener("code:changed", () => { if (ctx.project) refreshBar(ctx.project.id, ctx.mode); });

// "/code/:project/neu": a new thread of a code project (always the main agent)
export function newCodeThread(project, mode = "ask") {
  detach();
  const a = mainAgent();
  setAgent(a);
  document.dispatchEvent(new CustomEvent("chat:switch"));
  Object.assign(ctx, { id: null, agentId: a.id, busy: false, project, mode });
  document.dispatchEvent(new CustomEvent("chat:opened"));
  idle();
  setView("chat", { agentStage: "code" });
  $("messages").innerHTML = `<div class="code-intro"><span class="ms">terminal</span><b>Neuer Thread in ${esc(project.name)}</b>
    <small>${esc(a.name)} arbeitet direkt im Projekt – liest Code, ändert Dateien, führt Befehle aus. Was soll gemacht werden?</small></div>`;
  showCodeBar();
  $("input").placeholder = `Was soll ${a.name} in ${project.name} machen?`;
  $("input").focus();
}

export async function openChat(id) {
  detach();
  const c = await api.get(`/chats/${encodeURIComponent(id)}`);
  const a = agentOf(c.agent_id);
  const project = c.kind === "code" ? await api.get(`/code/projects/${c.project_id}`) : null;
  setAgent(a);
  if (c.id !== ctx.id) document.dispatchEvent(new CustomEvent("chat:switch")); // waiting messages belong to the old chat
  Object.assign(ctx, { id: c.id, agentId: a.id, model: c.model, accountId: c.account_id, busy: false, project, mode: c.permission_mode || "ask" });
  document.dispatchEvent(new CustomEvent("chat:opened"));
  document.dispatchEvent(new CustomEvent("chat:model", { detail: { model: c.model, account: c.account_id } }));
  setView("chat", { agentStage: project ? "code" : stageOf(a) });
  const box = $("messages");
  box.innerHTML = `<div class="chat-day">${esc(c.title)} · ${fmtDateTime(c.created_at)}</div>`;
  if (c.context) { // Kontext-Chat (Kontext-Link /k/… oder Smart Board): Hinweis + Live-Gespräch mit demselben Wissen
    const bar = document.createElement("div");
    bar.className = "ctx-bar";
    bar.innerHTML = `<span class="ms">${c.context_board ? "dashboard" : "link"}</span><span>${c.context_board ? "Ida kennt hier das Smart Board in seinem aktuellen Stand." : "Ida kennt hier alles zu diesem Thema."}</span>
      ${state.boot?.voice ? `<button type="button" class="es-btn" data-ctx-live><span class="ms">graphic_eq</span>Live sprechen</button>` : ""}`;
    bar.querySelector("[data-ctx-live]")?.addEventListener("click", () => liveFor(c.id));
    box.appendChild(bar);
  }
  if (project) { showCodeBar(); $("input").placeholder = `Was soll ${a.name} in ${project.name} machen?`; }
  for (const m of c.messages) {
    if (m.role === "user") addUser(m.text, m.meta?.skill, m.meta?.files, m.meta?.from_agent);
    else if (m.role === "assistant") renderBot(addBot(), m.parts, m.text, { ...m.meta, id: m.id });
    else addSys(m.text);
  }
  scroll(true);
  // the answer is still being written (page was switched or the app closed meanwhile): follow it again
  if (c.running) follow((onEvent, signal) => followChat(c.id, onEvent, signal), c.running_since);
  else idle();
}

function row(role) {
  const r = document.createElement("div");
  r.className = "row " + role;
  if (role === "bot") r.innerHTML = `<span class="mini"></span>`;
  $("messages").appendChild(r);
  return r;
}

const FILE_ICON = { pdf: "picture_as_pdf", text: "description", image: "image" };
function filesHtml(files) {
  if (!files?.length) return "";
  return `<div class="msg-files">${files.map((f) => f.kind === "image"
    ? `<a class="mf-pic" href="/api/v1/files/${f.id}" target="_blank" rel="noopener" title="${esc(f.name)}"><img src="/api/v1/files/${f.id}" alt="${esc(f.name)}" loading="lazy"></a>`
    : `<a class="mf-file" href="/api/v1/files/${f.id}" target="_blank" rel="noopener"><span class="ms">${FILE_ICON[f.kind] || "description"}</span><span>${esc(f.name)}</span></a>`).join("")}</div>`;
}

// fromAgent: die Nachricht kam von einem anderen Agenten (z. B. Stella fragt Ida im Gespräch) – in dessen Farbe, mit Namen
function addUser(text, skill, files, fromAgent) {
  const r = row("me");
  const by = fromAgent ? agentById(fromAgent) : null;
  const c = by ? colors(by) : null;
  if (by) r.classList.add("by-agent");
  const style = c ? ` style="--accent:${c["--accent"]};--on-accent:${c["--on-accent"]}"` : "";
  const who = by ? `<div class="msg-by"${style}><span class="msg-by-dot">${face(by)}</span>${esc(by.name)}</div>` : "";
  r.innerHTML = who + filesHtml(files) + (text || skill ? `<div class="msg me"${style}>${skill ? `<span class="skill-tag"><span class="ms">auto_fix_high</span>/${esc(skill)}</span> ` : ""}${userHtml(text)}</div>` : "");
  r.querySelectorAll("img").forEach((i) => i.addEventListener("load", () => scroll(), { once: true }));
  scroll(true); // eigene Nachricht: immer ans Ende
}

function addBot() {
  const r = row("bot");
  const m = document.createElement("div");
  m.className = "msg bot md";
  r.appendChild(m);
  return m;
}

export function addSys(text, icon = "swap_horiz") {
  const d = document.createElement("div");
  d.className = "sysline";
  d.innerHTML = `<span class="ms">${icon}</span>${esc(text)}`;
  $("messages").appendChild(d);
  scroll();
}

function toolHtml(p) {
  const status = p.out === undefined ? "progress_activity" : p.error ? "error" : "check_circle";
  return `<details class="toolcall ${p.error ? "err" : ""}"><summary><span class="ms ${p.out === undefined ? "spin" : ""}">${status}</span>
    ${esc(p.server ? p.server + " › " : "")}<b>${esc(p.name)}</b></summary>
    <pre>${esc(JSON.stringify(p.input ?? {}, null, 2))}</pre>${p.out !== undefined ? `<pre>${esc(p.out)}</pre>` : ""}</details>`;
}

// Was die KI mit chat_zeigen (oder browser_zeigen: Screenshot) zeigt: Bild, Live-Vorschau (HTML/SVG, isoliert) oder Datei. Die Vorschau lädt erst, wenn die Antwort fertig ist,
// sonst würde sie bei jedem neuen Textstück neu laden.
function shownFile(p) {
  if (!/(^|_)(chat|browser)_zeigen$/.test(p.name || "") || p.error || p.out === undefined) return null;
  try { return JSON.parse(p.out).datei || null; } catch { return null; }
}
function shownHtml(f, ready) {
  const url = `/api/v1/files/${esc(f.id)}`, open = f.vorschau ? `${url}/preview` : url;
  const body = f.kind === "image" ? `<a href="${url}" target="_blank" rel="noopener"><img src="${url}" alt="${esc(f.name)}" loading="lazy"></a>`
    : f.vorschau ? (ready ? `<iframe src="${url}/preview" sandbox="allow-scripts allow-forms allow-popups" loading="lazy" title="${esc(f.name)}"></iframe>` : `<div class="shown-wait">Vorschau lädt, sobald die Antwort fertig ist …</div>`)
    : "";
  return `<div class="shown"><div class="shown-head"><span class="ms">${f.kind === "image" ? "image" : f.vorschau ? "web" : "description"}</span><b>${esc(f.titel || f.name)}</b>
    <a href="${open}" target="_blank" rel="noopener" title="Groß öffnen" aria-label="Groß öffnen"><span class="ms">open_in_new</span></a>
    <a href="${url}" download="${esc(f.name)}" title="Herunterladen" aria-label="Herunterladen"><span class="ms">download</span></a></div>${body}</div>`;
}

// Was die KI mit chats_zeigen zeigt: eine Nachricht aus IDA Chats als Zitat-Karte (Absender, App, Zeit, Text) – an der Stelle der Antwort, an der sie
// darauf verweist. Antippen öffnet die Nachricht in IDA Chats (…/chat/<id>?m=<Nachricht>, dort springt der Verlauf hin).
const NET_COLOR = { WhatsApp: "#25d366", Instagram: "#e1306c", Snapchat: "#fffc00", Telegram: "#2aabee", Signal: "#3a76f0", Discord: "#5865f2",
  SMS: "#1a73e8", Messenger: "#0084ff", WebUntis: "#f39200", iMessage: "#34c759", Slack: "#e01e5a", LinkedIn: "#0a66c2" };
function shownRef(p) {
  if (!/(^|_)chats_zeigen$/.test(p.name || "") || p.error || p.out === undefined) return null;
  try { return JSON.parse(p.out).verweis || null; } catch { return null; }
}
export function refHtml(r) {
  const who = r.von === "Simon" ? "Du" : r.von || r.name || "", where = r.name && r.name !== r.von ? r.name : "";
  const icon = { Bild: "image", Video: "movie", "Sprachnachricht/Audio": "mic", Datei: "description", Sticker: "sticky_note_2", GIF: "gif_box" }[r.anhang] || "";
  const body = r.geloescht ? `<i>Nachricht gelöscht</i>` : `${icon ? `<span class="ms">${icon}</span>` : ""}${esc(r.text || r.anhang || "")}`;
  const tag = r.link ? "a" : "div", attrs = r.link ? ` href="${esc(r.link)}" target="_blank" rel="noopener" title="In IDA Chats öffnen"` : "";
  return `<${tag} class="chatref" style="--net:${NET_COLOR[r.app] || "var(--accent)"}"${attrs}>${r.titel ? `<span class="chatref-title">${esc(r.titel)}</span>` : ""}
    <span class="chatref-head"><b>${esc(who)}</b>${where ? `<span>${esc(where)}</span>` : ""}${r.app ? `<span class="chatref-app">${esc(r.app)}</span>` : ""}<small>${esc(r.zeit || "")}</small>${r.link ? '<span class="ms">open_in_new</span>' : ""}</span>
    <span class="chatref-text">${body}</span></${tag}>`;
}

// "12 s" / "1 Min 05 s"
export function fmtDur(ms) {
  const s = Math.max(0, Math.round(ms / 1000));
  return s < 1 ? "<1 s" : s < 60 ? `${s} s` : `${Math.floor(s / 60)} Min ${String(s % 60).padStart(2, "0")} s`;
}

// rating of an Auto choice – Auto learns from it (Einstellungen → Auto)
const RATINGS = [["ok", "thumb_up", "Modell passte"], ["weak", "arrow_upward", "Zu schwach – ein stärkeres wäre besser gewesen"], ["strong", "arrow_downward", "Zu stark – ein kleineres hätte gereicht"]];
async function sendRating(box, body) {
  try {
    const { route } = await api.post("/autoroute/rate", { message_id: box.dataset.mid, ...body });
    box.querySelectorAll("[data-rate]").forEach((x) => x.classList.toggle("on", x.dataset.rate === route.rating));
    box.querySelector("[data-better]").classList.toggle("on", !!route.better);
    box.querySelector(".route-better").innerHTML = route.better ? `→ ${esc(modelInfo(route.better).name)}` : "";
    toast("Danke – Auto merkt sich das");
  } catch (err) { toast(err.message); }
}
document.addEventListener("click", (e) => {
  const b = e.target.closest(".route-rate [data-rate]");
  if (b) return sendRating(b.closest(".route-rate"), { rating: b.dataset.rate });
  const pick = e.target.closest(".route-rate [data-better]");
  if (!pick) return;
  // which model would have been better: a small list of all models right next to the buttons
  const box = pick.closest(".route-rate"), slot = box.querySelector(".route-better");
  if (slot.querySelector("select")) return;
  slot.innerHTML = `<select aria-label="Besseres Modell"><option value="">Welches wäre besser gewesen?</option>${(state.boot?.models || [])
    .map((m) => `<option value="${esc(m)}">${esc(modelInfo(m).name)}${m.startsWith("agy:") ? " (Antigravity)" : ""}</option>`).join("")}</select>`;
  const sel = slot.querySelector("select");
  sel.focus();
  sel.onchange = () => sel.value && sendRating(box, { better_model: sel.value });
});
const EFFORT_NAMES = { low: "Niedrig", medium: "Mittel", high: "Hoch", xhigh: "Extra", max: "Max" };
function renderBot(el, parts, text, meta) {
  const html = (parts || []).map((p) => (p.t === "text" ? `<div class="md-text">${md(p.text)}</div>` : p.t === "approval" ? approvalHtml(p) : isAsk(p) ? askHtml(p, ctx.agentId) : shownFile(p) ? shownHtml(shownFile(p), !!meta?.id) : shownRef(p) ? refHtml(shownRef(p)) : toolHtml(p))).join("");
  el.innerHTML = html || (text ? `<div class="md-text">${md(text)}</div>` : "");
  watchAsks();
  if (meta?.stopped) el.insertAdjacentHTML("beforeend", `<div class="msg-stopped"><span class="ms">stop_circle</span>Gestoppt</div>`);
  if (meta?.error) el.insertAdjacentHTML("beforeend", `<div class="msg-err"><span class="ms">error</span>${esc(meta.error)}</div>`);
  if (!el.innerHTML) el.innerHTML = `<div class="typing"><i></i><i></i><i></i></div>`;
  // how long the answer took; with "Auto" also which model it picked (and why, on hover)
  const r = meta?.route;
  const rate = r && meta.id ? `<span class="route-rate" data-mid="${esc(meta.id)}">${RATINGS.map(([k, ic, t]) =>
    `<button type="button" data-rate="${k}" class="${r.rating === k ? "on" : ""}" title="${t}" aria-label="${t}"><span class="ms">${ic}</span></button>`).join("")}
    <button type="button" data-better class="${r.better ? "on" : ""}" title="Ein bestimmtes anderes Modell wäre besser gewesen" aria-label="Besseres Modell angeben"><span class="ms">swap_horiz</span></button>
    <span class="route-better">${r.better ? `→ ${esc(modelInfo(r.better).name)}` : ""}</span></span>` : "";
  const routed = r ? `<span class="msg-route" title="${esc(r.reason || "")}"><span class="ms">auto_awesome</span>Auto → ${esc(modelInfo(r.model).name)}${r.effort ? ` · ${EFFORT_NAMES[r.effort] || r.effort}` : ""}</span>${rate}` : "";
  if (meta?.ms != null || routed)
    el.insertAdjacentHTML("beforeend", `<div class="msg-meta">${routed}${meta?.ms != null ? `<span title="So lange hat die Antwort gedauert"><span class="ms">timer</span>${fmtDur(meta.ms)}</span>` : ""}</div>`);
}

// Unten kleben: entschieden wird nach dem Scrollen des Nutzers, nicht nach der Lage nach dem Neuzeichnen – sonst bleibt
// ein geöffneter Chat, dessen laufende Antwort auf einen Schlag nachkommt, mitten im Verlauf stehen.
let stuck = true, lastTop = 0;
const nearEnd = (b) => b.scrollHeight - b.scrollTop - b.clientHeight < 160;
document.addEventListener("scroll", (e) => {
  const b = e.target;
  if (b?.id !== "messages") return;
  if (nearEnd(b)) stuck = true;
  else if (b.scrollTop < lastTop - 4) stuck = false;  // nur echtes Hochscrollen löst – wachsender Inhalt nicht
  lastTop = b.scrollTop;
}, true);
function scroll(force = false) {
  const b = $("messages");
  if (!b) return;
  if (force) stuck = true;
  if (stuck) { b.scrollTop = b.scrollHeight; lastTop = b.scrollTop; }
}

// stop button: ends the answer that is running (the text so far stays)
export async function stopAnswer() {
  if (!ctx.busy || !ctx.id) return;
  try { await api.post(`/chats/${ctx.id}/stop`); } catch (e) { toast(e.message); }
}

// Shows an answer while it streams in. start(onEvent, signal) opens the stream (new message or following a running one).
const RENDER_MS = 150;
async function follow(start, since = null) {
  const el = addBot();
  // runs for … (counts on while the answer is written; from the server's start time when we come back later)
  const t0 = since ? new Date(since).getTime() : Date.now();
  const clock = document.createElement("div");
  clock.className = "msg-meta live";
  el.closest(".row").after(clock);
  const tick = () => { if (!document.hidden) clock.innerHTML = `<span class="ms">timer</span>läuft seit ${fmtDur(Date.now() - t0)}`; };
  tick();
  const timer = setInterval(tick, 1000);
  const parts = [];
  const tools = {};
  const meta = {};
  let ok = false;
  const ctrl = new AbortController();
  following = ctrl;
  ctx.busy = true;
  document.dispatchEvent(new CustomEvent("chat:busy"));
  renderBot(el, parts);
  setLive("thinking");
  // Akku: höchstens alle RENDER_MS neu zeichnen statt bei jedem Wortschnipsel (das ganze Markdown neu aufzubauen
  // kostet viel), im Hintergrund gar nicht – beim Zurückkommen einmal nachzeichnen.
  let drawTimer = null, dirty = false;
  const draw = () => {
    clearTimeout(drawTimer);
    drawTimer = null;
    if (!dirty || document.hidden) return;
    dirty = false;
    renderBot(el, parts, "", meta);
    scroll();
  };
  const later = () => { dirty = true; if (!drawTimer) drawTimer = setTimeout(draw, RENDER_MS); };
  const onVisible = () => { if (!document.hidden) { tick(); draw(); } };
  document.addEventListener("visibilitychange", onVisible);
  const onEvent = (ev) => {
    if (ev.chat) {
      if (!ctx.id) {
        ctx.id = ev.chat.id;
        document.dispatchEvent(new CustomEvent("chat:id"));
        if (ctx.project) setUrl(`/code/${ctx.project.id}/${ev.chat.id}`); // replaces /code/:project/neu
        else setUrl(`/chat/${ev.chat.id}`, { push: !location.pathname.startsWith("/chat/") });
      }
      return;
    }
    if (ev.text !== undefined) {
      const last = parts[parts.length - 1];
      if (last?.t === "text") last.text += ev.text; else parts.push({ t: "text", text: ev.text });
    } else if (ev.tool) {
      const p = { t: "tool", ...ev.tool };
      tools[p.id] = p; parts.push(p);
      setLive(moodForTool(p.name));
    } else if (ev.tool_result) {
      const p = tools[ev.tool_result.id];
      if (p) { p.out = ev.tool_result.content; p.error = ev.tool_result.error; }
    } else if (ev.approval) {
      parts.push({ t: "approval", ...ev.approval });
      setLive(null);
    } else if (ev.approval_done) {
      const p = parts.find((x) => x.t === "approval" && x.id === ev.approval_done.id);
      if (p) p.decision = ev.approval_done.decision;
      setLive("thinking");
    } else if (ev.route) {
      meta.route = ev.route;
    } else if (ev.sys) {
      addSys(ev.sys);
    } else if (ev.done) {
      ok = ev.done.ok;
      if (ev.done.ms != null) meta.ms = ev.done.ms;
      if (ev.done.message_id) meta.id = ev.done.message_id;
      if (ev.done.stopped) meta.stopped = true;
      else if (!ok) meta.error = ev.done.error;
    }
    // Freigaben, Rückfragen und das Ende sofort zeigen, alles andere gebündelt
    if (ev.approval || ev.approval_done || ev.done || (ev.tool && isAsk(ev.tool))) { dirty = true; draw(); } else later();
  };
  try {
    await start(onEvent, ctrl.signal);
  } catch (e) {
    if (ctrl.signal.aborted) return; // left the chat: the answer goes on on the server, nothing to do here
    if (ctx.id && (e.status === undefined || (e.status === 404 && /läuft keine/.test(e.message)))) {
      // connection lost (phone asleep, network): the answer goes on – show the chat again and follow it
      el.closest(".row")?.remove();
      following = null;
      setTimeout(() => { if (!following && ctx.id) openChat(ctx.id).catch(() => {}); }, 1500);
      return;
    }
    meta.error = e.message;
    dirty = false;
    renderBot(el, parts, "", meta);
  } finally {
    clearInterval(timer);
    clearTimeout(drawTimer);
    document.removeEventListener("visibilitychange", onVisible);
    if (dirty && !ctrl.signal.aborted && el.isConnected) { dirty = false; renderBot(el, parts, "", meta); }
    clock.remove();
    if (following === ctrl) {
      following = null;
      ctx.busy = false;
      setLive(null);
      if (!meta.stopped && !ctrl.signal.aborted) flashMood(ok ? "happy" : "sad");
      document.dispatchEvent(new CustomEvent("chat:done", { detail: { stopped: !!meta.stopped, ok } }));
      if (ctx.project) refreshBar(ctx.project.id, ctx.mode); // the agent may have changed files
    }
  }
}

export async function send(text, { skill = null, model, accountId, effort, files = [] } = {}) {
  if (ctx.busy) return toast("Die Antwort läuft noch …");
  const agent = agentById(ctx.agentId) || state.agent;
  if (!document.body.classList.contains("chatting")) {
    setView("chat", { agentStage: ctx.project ? "code" : stageOf(agent) });
    $("messages").innerHTML = `<div class="chat-day">${new Date().toLocaleString("de-DE", { weekday: "long", hour: "2-digit", minute: "2-digit" })}</div>`;
    if (ctx.project) showCodeBar();
  }
  $("messages").querySelector(".code-intro")?.remove();
  addUser(text, skill, files);
  const body = { chat_id: ctx.id, agent_id: agent.id, text, skill, model, account_id: accountId, effort, files: files.map((f) => f.id) };
  if (ctx.project) Object.assign(body, { project_id: ctx.id ? null : ctx.project.id, permission_mode: ctx.mode });
  await follow((onEvent, signal) => streamChat(body, onEvent, signal));
}
