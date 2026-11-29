// Smart Boards: Thema/Prompt + KI-Modell eingeben, Ida holt die Infos aus Chats, Wiki & Co. und zeigt sie geordnet an.
// „Neu laden“ lässt Ida nach Neuem und Geändertem suchen und das Board anpassen.

import * as api from "./api.js";
import { esc, renderMarkdown } from "./markdown.js";
import { openModal } from "./sheets.js";
import { closeBoardChat, openBoardChat } from "./boardchat.js";

const bs = { list: [], cache: new Map(), loading: false, current: null, sel: localStorage.getItem("wiki.board") || "", models: null, connected: true, timer: 0 };

const ago = (iso) => {
  if (!iso) return "noch nie";
  const s = Math.max(0, (Date.now() - new Date(iso)) / 1000);
  if (s < 60) return "gerade eben";
  if (s < 3600) return `vor ${Math.floor(s / 60)} Min.`;
  if (s < 86400) return `vor ${Math.floor(s / 3600)} Std.`;
  return new Date(iso).toLocaleString("de-DE", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
};
const modelName = (id) => (id ? bs.models?.model_names?.[id] || id : "Standard");

// Knöpfe oben rechts: „Neu laden“ für das gewählte Board und „Neues Board“
function topActions(b) {
  const running = b?.status === "running";
  const refresh = b
    ? `<button type="button" class="btn-tonal sm board-top-refresh" data-board-refresh ${running ? "disabled" : ""} title="Ida nach Neuem und Geändertem suchen lassen"><span class="ms ${running ? "spin" : ""}">${running ? "progress_activity" : "refresh"}</span><span class="lbl">Neu laden</span></button>`
    : "";
  return `${refresh}<button type="button" class="btn-primary sm" data-board-top-new title="Neues Board erstellen"><span class="ms">add</span><span class="lbl">Neues Board</span></button>`;
}

export function renderBoardsStage() {
  return `
    <main class="wk-stage boards-stage">
      <header class="stage-topbar">
        <div class="topbar-left">
          <button type="button" class="icon-btn mobile-only" id="wkOpenDrawer"><span class="ms">menu</span></button>
          <h2><span class="ms">dashboard</span> <span class="tb-title">Smart Boards</span></h2>
        </div>
        <div class="topbar-actions" id="wkBoardTop">${topActions(null)}</div>
      </header>
      <div class="board-view" id="wkBoards"><div class="empty-hint">Lade Boards …</div></div>
    </main>`;
}

// Liste der Boards für die Hauptseitenleiste
export function renderBoardList() {
  const items = bs.list.length
    ? bs.list.map((x) => `
        <div class="board-row ${x.id === bs.sel ? "active" : ""}">
          <button type="button" class="tree-page board-item ${x.id === bs.sel ? "active" : ""}" data-board="${x.id}">
            <span class="ms page-ic board-st ${x.status}">${x.status === "running" ? "progress_activity" : x.status === "error" ? "error" : "dashboard"}</span>
            <span class="tree-label">${esc(x.title)}</span>
          </button>
          <button type="button" class="icon-btn sm board-row-act" data-board-row-edit="${x.id}" title="Board bearbeiten" aria-label="Board bearbeiten"><span class="ms">edit</span></button>
          <button type="button" class="icon-btn sm board-row-act" data-board-row-del="${x.id}" title="Board löschen" aria-label="Board löschen"><span class="ms">delete</span></button>
        </div>`).join("")
    : `<div class="empty-hint">Noch kein Board.</div>`;
  return `<div id="wkBoardList"><div class="space-caption">Deine Smart Boards</div>${items}
    <button type="button" class="tree-page board-item" data-board-new><span class="ms page-ic">add</span><span class="tree-label">Neues Board</span></button></div>`;
}

function drawList(root) {
  const el = root.querySelector("#wkBoardList");
  if (el) el.outerHTML = renderBoardList();
}

export async function mountBoards(root) {
  const host = root.querySelector("#wkBoards");
  if (!host) return;
  clearTimeout(bs.timer);
  root.querySelector("#wkBoardTop").addEventListener("click", (e) => {
    if (e.target.closest("[data-board-top-new]")) openForm(root);
    else onClick(e, root);
  });
  host.addEventListener("click", (e) => onClick(e, root));
  host.addEventListener("change", (e) => onChange(e, root));
  bindDrop(host, root);
  if (!root._boardsBound) {
    root._boardsBound = true;
    // Die Board-Liste steht in der Hauptseitenleiste (außerhalb von #wkBoards)
    root.addEventListener("click", (e) => {
      if (!root.querySelector("#wkBoards")) return;
      const side = e.target.closest("#wkBoardList");
      if (!side) return;
      if (e.target.closest("[data-board-new]")) return openForm(root);
      const act = e.target.closest("[data-board-row-edit], [data-board-row-del]");
      if (act) {
        const row = bs.list.find((x) => x.id === (act.dataset.boardRowEdit || act.dataset.boardRowDel));
        if (!row) return;
        return act.dataset.boardRowEdit ? openForm(root, row) : remove(root, row);
      }
      const card = e.target.closest("[data-board]");
      if (card) {
        root.querySelector(".wk-sidebar")?.classList.remove("open");
        select(root, card.dataset.board);
      }
    });
  }
  try {
    const r = await api.get("/api/v1/boards");
    bs.list = r.boards;
    bs.connected = r.connected;
  } catch (e) {
    host.innerHTML = `<div class="empty-hint">${esc(e.message)}</div>`;
    return;
  }
  if (!bs.list.some((b) => b.id === bs.sel)) bs.sel = bs.list[0]?.id || "";
  const first = select(root, bs.sel);
  // Die übrigen Boards schon im Hintergrund laden, damit das Wechseln sofort geht
  for (const x of bs.list) {
    if (x.id !== bs.sel && !bs.cache.has(x.id)) {
      api.get(`/api/v1/boards/${x.id}`).then((b) => { if (!bs.cache.has(b.id)) bs.cache.set(b.id, b); }).catch(() => {});
    }
  }
  await first;
}

// Board wählen: ein schon geladenes Board erscheint sofort und wird im Hintergrund aufgefrischt;
// ein noch nicht geladenes zeigt gleich eine Ladeanimation.
async function select(root, id) {
  if (id !== bs.sel) closeBoardChat();
  bs.sel = id;
  localStorage.setItem("wiki.board", id);
  const cached = id ? bs.cache.get(id) : null;
  bs.current = cached || null;
  bs.loading = !!id && !cached;
  draw(root);
  poll(root);
  if (!id) return;
  try {
    const fresh = await api.get(`/api/v1/boards/${id}`);
    if (bs.sel !== id) return;
    const changed = !cached || JSON.stringify(cached) !== JSON.stringify(fresh);
    bs.cache.set(id, fresh);
    bs.current = fresh;
    bs.loading = false;
    if (changed) {
      draw(root);
      poll(root);
    }
  } catch {
    if (bs.sel !== id || cached) return;
    bs.sel = "";
    bs.loading = false;
    draw(root);
  }
}

// Läuft gerade ein Lauf, fragt die Ansicht alle paar Sekunden nach, bis er fertig ist
function poll(root) {
  clearTimeout(bs.timer);
  if (bs.current?.status !== "running") return;
  bs.timer = setTimeout(async () => {
    if (!root.querySelector("#wkBoards")?.isConnected) return;
    try {
      const b = await api.get(`/api/v1/boards/${bs.sel}`);
      if (b.id !== bs.sel) return;
      bs.current = b;
      const row = bs.list.find((x) => x.id === b.id);
      if (row) Object.assign(row, b);
      draw(root);
    } catch { /* nächster Versuch */ }
    poll(root);
  }, 2500);
}

function draw(root) {
  const host = root.querySelector("#wkBoards");
  if (!host) return;
  const b = bs.current;
  drawList(root);
  if (b) bs.cache.set(b.id, b);
  const top = root.querySelector("#wkBoardTop");
  if (top) top.innerHTML = topActions(b);
  host.innerHTML = b ? view(b) : bs.loading ? `<div class="board-loading"><span class="ms spin">progress_activity</span> Board wird geladen …</div>` : `<div class="empty-hint">${bs.list.length ? "Wähle links ein Board." : "Noch kein Board.<br>Lege mit <strong>Neues Board</strong> eins an: Thema eingeben, Modell wählen, Ida erledigt den Rest."}</div>`;
  if (b) fillBody(host, b);
}

const WIDTH = { schmal: "1", normal: "1", mittel: "2", breit: "2", "sehr breit": "3", voll: "full", ganz: "full", 1: "1", 2: "2", 3: "3", 4: "4" };

const COLORS = new Set(["rot", "orange", "gelb", "gruen", "grün", "blau", "lila", "tuerkis", "türkis", "rosa", "grau"]);

// Markdown rendern und jeden Abschnitt („## …“) als eigene Karte legen (mehrere nebeneinander, wie in einer Zeitung).
// Ohne Überschriften bleibt es ein einziger Text.
function fillBody(host, b) {
  const prose = host.querySelector(".board-prose");
  if (!prose) return;
  prose.innerHTML = renderMarkdown(b.content, { space: "memory", pageIndex: null, attachments: [], prefixUrl: api.apiUrl });
  const kids = [...prose.children];
  if (!kids.some((k) => k.tagName === "H2")) {
    prose.classList.add("single");
    return;
  }
  const cards = [];
  let cur = null;
  for (const k of kids) {
    if (k.tagName === "H2" || !cur) {
      cur = document.createElement("section");
      cur.className = "bcard" + (k.tagName === "H2" ? "" : " intro");
      cards.push(cur);
      if (k.tagName === "H2") {
        // Ida legt die Breite fest: „## Termine {breit}“ (schmal, normal, breit, voll oder eine Zahl 1–4)
        const m = k.innerHTML.match(/\s*\{\s*([^{}]*?)\s*\}\s*$/);
        if (m) {
          k.innerHTML = k.innerHTML.slice(0, m.index);
          for (const t of m[1].toLowerCase().split(/[,;|]/).map((x) => x.trim())) {
            if (WIDTH[t]) cur.dataset.w = WIDTH[t];
            else if (COLORS.has(t)) cur.dataset.c = t;
          }
        }
      }
    }
    cur.appendChild(k);
  }
  for (const c of cards) {
    if (c.dataset.w) continue;
    const cols = c.querySelector("table thead tr")?.children.length || 0;
    if (cols >= 5) c.dataset.w = "full";
    else if (cols >= 3) c.dataset.w = "2";
  }
  prose.replaceChildren(...cards);
  masonry(prose, cards);
}

function view(b) {
  const running = b.status === "running";
  const body = b.content.trim()
    ? `<div class="md-prose board-prose"></div>`
    : `<div class="empty-hint">${running ? "Ida sucht gerade alles dazu zusammen. Das kann eine Weile dauern." : "Noch kein Inhalt. Mit „Neu laden“ startest du die Suche."}</div>`;
  return `
    <div class="board-head">
      <div class="board-title"><h3>${esc(b.title)}</h3>
        <small>${esc(modelName(b.model))} · aktualisiert ${esc(ago(b.last_run_at))}${running ? " · läuft …" : ""}</small></div>
      <div class="board-actions">
        <button type="button" class="btn-tonal sm" data-board-chat title="Mit Ida über dieses Board schreiben"><span class="ms">forum</span> Chat</button>
        <button type="button" class="icon-btn" data-board-edit title="Thema oder Modell ändern"><span class="ms">edit</span></button>
        <button type="button" class="icon-btn" data-board-del title="Board löschen"><span class="ms">delete</span></button>
      </div>
    </div>
    ${b.status === "error" ? `<div class="board-err"><span class="ms">error</span> ${esc(b.error || "Das hat nicht geklappt")}</div>` : ""}
    <details class="board-prompt"><summary>Auftrag an Ida</summary><p>${esc(b.prompt)}</p></details>
    ${body}
    ${filesHtml(b)}`;
}

function filesHtml(b) {
  const files = b.files || [];
  const imgs = files.filter((f) => f.image);
  const other = files.filter((f) => !f.image);
  return `<section class="board-files">
    <div class="board-files-head"><h4><span class="ms">attach_file</span> Bilder &amp; Dateien</h4>
      <button type="button" class="btn-ghost sm" data-board-upload><span class="ms">upload</span> Hinzufügen</button>
      <input type="file" id="wkBoardFile" multiple hidden></div>
    ${files.length ? "" : `<div class="board-drop-hint">Bilder oder Dateien hierher ziehen oder auf „Hinzufügen“ tippen.</div>`}
    ${imgs.length ? `<div class="board-gallery">${imgs.map((f) => `
      <figure><a href="${esc(api.apiUrl(f.url))}" target="_blank" rel="noopener"><img loading="lazy" src="${esc(api.apiUrl(f.url))}" alt="${esc(f.name)}"></a>
        <button type="button" class="icon-btn" data-file-del="${esc(f.name)}" title="Entfernen"><span class="ms">close</span></button></figure>`).join("")}</div>` : ""}
    ${other.length ? `<div class="board-filelist">${other.map((f) => `
      <div class="board-file"><span class="ms">description</span><a href="${esc(api.apiUrl(f.url))}" target="_blank" rel="noopener">${esc(f.name)}</a>
        <small>${Math.max(1, Math.round(f.size / 1024))} KB</small>
        <button type="button" class="icon-btn" data-file-del="${esc(f.name)}" title="Entfernen"><span class="ms">close</span></button></div>`).join("")}</div>` : ""}
  </section>`;
}

async function upload(root, fileList) {
  const b = bs.current;
  if (!b) return;
  for (const f of fileList) {
    const fd = new FormData();
    fd.append("file", f);
    try {
      const r = await fetch(api.apiUrl(`/api/v1/boards/${b.id}/files`), { method: "POST", body: fd, credentials: "include" });
      if (!r.ok) throw new Error((await r.json().catch(() => ({}))).detail || `Upload fehlgeschlagen (${r.status})`);
      b.files = (await r.json()).files;
    } catch (err) {
      alert(err.message);
    }
  }
  draw(root);
}

function bindDrop(host, root) {
  host.addEventListener("dragover", (e) => { if (bs.current) { e.preventDefault(); host.classList.add("drop"); } });
  host.addEventListener("dragleave", () => host.classList.remove("drop"));
  host.addEventListener("drop", (e) => {
    host.classList.remove("drop");
    if (!bs.current || !e.dataTransfer?.files?.length) return;
    e.preventDefault();
    upload(root, [...e.dataTransfer.files]);
  });
  host.addEventListener("paste", (e) => {
    const fs = [...(e.clipboardData?.files || [])];
    if (fs.length && bs.current) upload(root, fs);
  });
}

// Aufgabe abhaken: Zeile im Board-Text umschalten und speichern
async function onChange(e, root) {
  const cb = e.target.closest("[data-task-line]");
  const b = bs.current;
  if (cb && b) {
    const lines = b.content.replace(/\r\n/g, "\n").split("\n");
    const i = Number(cb.dataset.taskLine);
    if (!/\[[ xX]\]/.test(lines[i] || "")) return;
    lines[i] = lines[i].replace(/\[[ xX]\]/, cb.checked ? "[x]" : "[ ]");
    const old = b.content;
    b.content = lines.join("\n");
    cb.closest(".md-task")?.classList.toggle("done", cb.checked);
    try {
      await api.patch(`/api/v1/boards/${b.id}`, { content: b.content });
    } catch (err) {
      b.content = old;
      alert(err.message);
      draw(root);
    }
  } else if (e.target.id === "wkBoardFile" && e.target.files?.length) {
    upload(root, [...e.target.files]);
  }
}

const host_input = (root) => root.querySelector("#wkBoardFile")?.click();

async function onClick(e, root) {
  const card = e.target.closest("[data-board]");
  if (card) return select(root, card.dataset.board);
  if (e.target.closest("[data-board-back]")) {
    bs.current = null;
    return draw(root);
  }
  const b = bs.current;
  if (!b) return;
  if (e.target.closest("[data-board-upload]")) return host_input(root);
  const fd = e.target.closest("[data-file-del]");
  if (fd) {
    const r = await api.del(`/api/v1/boards/${b.id}/files/${encodeURIComponent(fd.dataset.fileDel)}`).catch((err) => alert(err.message));
    if (r) { b.files = r.files; draw(root); }
    return;
  }
  if (e.target.closest("[data-board-refresh]")) {
    try {
      await api.post(`/api/v1/boards/${b.id}/refresh`);
      b.status = "running";
      b.error = "";
      const row = bs.list.find((x) => x.id === b.id);
      if (row) row.status = "running";
      draw(root);
      poll(root);
    } catch (err) {
      alert(err.message);
    }
  } else if (e.target.closest("[data-board-chat]")) openChat(root, b);
  else if (e.target.closest("[data-board-edit]")) openForm(root, b);
  else if (e.target.closest("[data-board-del]")) remove(root, b);
}

// Chat mit Ida zum Board (Seitenleiste rechts, am Handy ganzer Bildschirm)
async function openChat(root, b) {
  if (!bs.models) {
    try { bs.models = await api.get("/api/v1/boards/models"); } catch { bs.models = { models: [], model_names: {} }; }
  }
  openBoardChat(b, {
    models: bs.models,
    modelName,
    // Ida hat im Chat Werkzeuge benutzt (z. B. board_aendern / board_aktualisieren): Board neu holen
    onAnswer: () => { if (bs.sel === b.id) select(root, b.id); },
  });
}

// Board löschen (aus der Kopfzeile oder direkt aus der Liste); bleibt bei einem Fehler stehen
async function remove(root, b) {
  if (!(confirm(`Board „${b.title}“ wirklich löschen?`) && confirm("Wirklich sicher? Das lässt sich nicht rückgängig machen."))) return;
  try {
    await api.del(`/api/v1/boards/${b.id}`);
  } catch (err) {
    return alert(err.message);
  }
  bs.list = bs.list.filter((x) => x.id !== b.id);
  bs.cache.delete(b.id);
  closeBoardChat();
  if (bs.sel === b.id) await select(root, bs.list[0]?.id || "");
  else drawList(root);
}

async function openForm(root, edit = null) {
  if (!bs.models) {
    try {
      bs.models = await api.get("/api/v1/boards/models");
    } catch {
      bs.models = { models: [], model_names: {} };
    }
  }
  const ids = bs.models.models || [];
  const cur = edit ? edit.model || "" : localStorage.getItem("wiki.board.model") || "";
  const { el, close } = openModal(`
    <div class="sheet-head"><h2><span class="ms">dashboard</span> ${edit ? "Board ändern" : "Neues Smart Board"}</h2>
      <button type="button" class="icon-btn" data-close-sheet><span class="ms">close</span></button></div>
    <form class="sheet-form" id="wkBoardForm">
      <label class="field-row">Titel (optional)<input class="wk-input" id="wkBoardTitle" maxlength="120" placeholder="z. B. Projektarbeit" value="${esc(edit?.title || "")}"></label>
      <label class="field-row">Thema oder Prompt
        <textarea class="wk-input" id="wkBoardPrompt" rows="5" required maxlength="4000" placeholder="z. B. Alles zur Projektarbeit: Termine, Absprachen mit Lehrern, offene Aufgaben">${esc(edit?.prompt || "")}</textarea></label>
      <label class="field-row">KI-Modell
        <select class="wk-input" id="wkBoardModel"><option value="">Standard</option>${ids.map((m) => `<option value="${esc(m)}" ${m === cur ? "selected" : ""}>${esc(modelName(m))}</option>`).join("")}</select></label>
      ${!bs.connected ? `<p class="sheet-hint">Die Verbindung zu Ida ist hier noch nicht eingerichtet (IDA_CHAT_URL).</p>` : ""}
      <div class="sheet-actions"><button type="submit" class="btn-primary"><span class="ms">${edit ? "save" : "auto_awesome"}</span> ${edit ? "Speichern" : "Erstellen & befüllen"}</button></div>
    </form>`, { wide: true });
  el.querySelector("#wkBoardPrompt").focus();
  el.querySelector("#wkBoardForm").onsubmit = async (ev) => {
    ev.preventDefault();
    const body = { title: el.querySelector("#wkBoardTitle").value, prompt: el.querySelector("#wkBoardPrompt").value, model: el.querySelector("#wkBoardModel").value || null };
    try {
      if (edit) {
        const r = await api.patch(`/api/v1/boards/${edit.id}`, body);
        Object.assign(bs.list.find((x) => x.id === edit.id) || {}, r);
        if (bs.current?.id === edit.id) Object.assign(bs.current, r);
        draw(root);
      } else {
        localStorage.setItem("wiki.board.model", body.model || "");
        const r = await api.post("/api/v1/boards", body);
        bs.list.unshift(r);
        await select(root, r.id);
      }
      close();
    } catch (err) {
      alert(err.message);
    }
  };
}


// Masonry: Karten rutschen nach oben in freie Lücken; Breite je Karte in Spalten (1, 2, 3, … oder ganze Zeile)
function masonry(prose, cards) {
  bs.ro?.disconnect();
  const GAP = 14, MIN = 280;
  const layout = () => {
    const W = prose.clientWidth;
    if (!W) return;
    const n = Math.max(1, Math.floor((W + GAP) / (MIN + GAP)));
    const colW = (W - (n - 1) * GAP) / n;
    const h = new Array(n).fill(0);
    for (const c of cards) {
      const w = c.dataset.w;
      const span = c.classList.contains("intro") || w === "full" ? n : Math.min(n, Number(w) || 1);
      c.style.width = `${span * colW + (span - 1) * GAP}px`;
      let best = 0, bestTop = Infinity;
      for (let i = 0; i + span <= n; i++) {
        const top = Math.max(...h.slice(i, i + span));
        if (top < bestTop - 0.5) { bestTop = top; best = i; }
      }
      c.style.left = `${best * (colW + GAP)}px`;
      c.style.top = `${bestTop}px`;
      const bottom = bestTop + c.offsetHeight + GAP;
      for (let i = best; i < best + span; i++) h[i] = bottom;
    }
    prose.style.height = `${Math.max(...h) - GAP}px`;
  };
  layout();
  bs.ro = new ResizeObserver(() => layout());
  bs.ro.observe(prose);
  cards.forEach((c) => bs.ro.observe(c));
}
