// Eingabe unten im Thread: wachsendes Textfeld, Dateien anhängen, Modell/Account/Denktiefe wählen (wie in IDA), Senden/Stoppen.
// Während die KI arbeitet, kommen neue Nachrichten in die Warteschlange (queue.js); der Text im Feld ist ein Entwurf
// auf dem Server (draft.js) und auf jedem Gerät derselbe.
import { api } from "./api.js";
import { ctx, send, stopAnswer } from "./chat.js";
import { loadUsage, mainAgent, modelInfo, state } from "./store.js";
import { initQuote, withQuote } from "./quote.js";
import { bindQueue, enqueue } from "./queue.js";
import { bindDraft, draftSent } from "./draft.js";
import { $, esc, popMenu, toast } from "./ui.js";

let sel = JSON.parse(localStorage.getItem("code-model") || "null"); // { model, account, effort, advisor }
let files = []; // { key, name, kind, url, id?, state: "up"|"ok" }
let seq = 0;

const accounts = () => state.boot?.accounts || [];
const limColor = (p) => (p >= 90 ? "#ff8f8f" : p >= 75 ? "#ffb86b" : "var(--accent)");
const EFFORTS = { low: "Niedrig", medium: "Mittel", high: "Hoch", xhigh: "Extra", max: "Max" };
const LEVELS = { low: "Niedrig", medium: "Mittel", high: "Hoch" };
function effortsOf(id) {
  if (/haiku-4-5|sonnet-4-5|-3-|-4-1|-4-0|-4$/.test(id)) return [];
  if (/opus-4-5/.test(id)) return ["low", "medium", "high"];
  if (/-4-6/.test(id)) return ["low", "medium", "high", "max"];
  return Object.keys(EFFORTS);
}
const effortDefault = (id) => (/opus-5-5|haiku-5-5/.test(id) ? "medium" : "high");
// Advisor: ein stärkeres Claude-Modell, das Claude während der Aufgabe um Rat fragen darf (--advisor)
// Nur Modelle, die stärker sind als das gewählte (wie stronger() in services/claude/models.py): jede Frage kostet den ganzen Verlauf
const FAMILIES = ["haiku", "sonnet", "opus", "fable"];
const rank = (id) => [FAMILIES.findIndex((f) => id.includes(f)), ...(id.split("[")[0].match(/(?<!\d)\d{1,2}(?!\d)/g) || []).map(Number)];
const stronger = (a, b) => {
  const x = rank(a), y = rank(b);
  for (let i = 0; i < Math.max(x.length, y.length); i++) if ((x[i] ?? -1) !== (y[i] ?? -1)) return (x[i] ?? -1) > (y[i] ?? -1);
  return false;
};
const advisorModels = (model) => (state.boot?.models || []).filter((x) => !x.startsWith("agy:") && x !== "auto" && !/haiku/.test(x)
  && (!model || model === "auto" || stronger(x, model)));
const levelOf = (name) => { const m = /^(.*) \((low|medium|high)\)$/i.exec(name); return m ? [m[1], m[2].toLowerCase()] : [name, null]; };

// gewählt: Modell, Account (muss das Modell können) und Denktiefe
export function current() {
  const models = state.boot?.models || [];
  const accs = accounts();
  const a = mainAgent();
  const advisorFor = (m) => (advisorModels(m).includes(sel?.advisor) ? sel.advisor : null); // die Wahl bleibt gemerkt, falls wieder ein kleineres Modell kommt
  if (sel?.model === "auto") return { model: "auto", account: null, effort: null, advisor: advisorFor("auto") }; // der Server wählt Modell, Account und Stärke
  const model = models.includes(sel?.model) ? sel.model : a?.model || state.boot?.default_model;
  const fits = (x) => x && (x.provider === "antigravity") === String(model || "").startsWith("agy:");
  const wanted = accs.find((x) => x.id === sel?.account) || accs.find((x) => x.id === a?.account_id);
  const account = fits(wanted) ? wanted : accs.find(fits) || wanted || accs[0];
  const effort = effortsOf(model || "").includes(sel?.effort) && !String(model).startsWith("agy:") ? sel.effort : null;
  return { model, account, effort, advisor: String(model).startsWith("agy:") ? null : advisorFor(model) };
}

export function composerHtml(placeholder) {
  return `<form class="composer" id="composer" autocomplete="off">
    <div class="slash-menu" id="slashList" role="listbox"></div>
    <div class="queue" id="queue" hidden></div>
    <div class="att-list" id="attList" hidden></div>
    <textarea id="input" rows="1" placeholder="${esc(placeholder)}" aria-label="Nachricht"></textarea>
    <div class="comp-row">
      <button type="button" class="icon-btn sm" id="attachBtn" title="Datei oder Bild anhängen" aria-label="Datei anhängen"><span class="ms">attach_file</span></button>
      <input type="file" id="fileInput" multiple hidden>
      <input type="file" id="photoInput" accept="image/*" multiple hidden>
      <input type="file" id="cameraInput" accept="image/*" capture="environment" hidden>
      <button type="button" class="model-chip" id="modelBtn" aria-haspopup="menu"><span class="ms" id="modelIcon">psychology</span><span id="modelName">Modell</span><span id="limNow" class="lim-now"></span><span class="ms dd-chev">expand_more</span></button>
      <span id="ctxNow" class="lim-now ctx-now"></span>
      <span class="comp-space"></span>
      <button class="send" id="send" type="submit" disabled aria-label="Senden"><span class="ms">arrow_upward</span></button>
    </div>
  </form>`;
}

function renderChip() {
  const { model, account, effort, advisor } = current();
  if (!$("modelBtn")) return;
  const m = modelInfo(model);
  $("modelIcon").textContent = m.icon;
  $("modelName").textContent = (model ? m.name : "Modell") + (effort ? ` · ${EFFORTS[effort]}` : "") + (advisor ? ` + ${modelInfo(advisor).name}` : "") + (account && accounts().length > 1 ? ` · ${account.name.split("@")[0]}` : "");
  const p = account ? state.usage[account.id] : null;
  $("limNow").innerHTML = p == null ? "" : `<i style="--p:${p};--c:${limColor(p)}"></i>${p} %`;
}

function updateSend() {
  const input = $("input"), b = $("send");
  if (!input || !b) return;
  const content = !!input.value.trim() || files.some((x) => x.state === "ok");
  const mode = ctx.busy ? (content ? "queue" : "stop") : "send";
  b.disabled = !content && !ctx.busy;
  b.dataset.mode = mode;
  b.querySelector(".ms").textContent = { send: "arrow_upward", queue: "playlist_add", stop: "stop" }[mode];
  b.setAttribute("aria-label", { send: "Senden", queue: "In die Warteschlange", stop: "Antwort stoppen" }[mode]);
  b.title = { send: "Senden (Enter)", queue: "In die Warteschlange – geht raus, sobald die Antwort fertig ist", stop: "Antwort stoppen" }[mode];
}

// ---- Modell-Menü ----
let menuTab = null;
function openModelMenu() {
  const old = document.querySelector(".mm");
  if (old) { old.remove(); return; }
  const m = document.createElement("div");
  m.className = "mm pop show";
  document.body.appendChild(m);
  const place = () => {
    const r = $("modelBtn").getBoundingClientRect();
    m.style.left = `${Math.max(8, Math.min(r.left, innerWidth - m.offsetWidth - 8))}px`;
    m.style.bottom = `${innerHeight - r.top + 8}px`;
    m.style.maxHeight = `${r.top - 20}px`;
  };
  const draw = () => {
    const accs = accounts();
    const { model, account, effort, advisor } = current();
    if (!menuTab || !accs.some((a) => a.id === menuTab)) menuTab = account?.id || accs[0]?.id;
    const tabAcc = accs.find((a) => a.id === menuTab);
    const agyTab = tabAcc?.provider === "antigravity";
    const groups = [];
    for (const id of (state.boot?.models || []).filter((x) => x.startsWith("agy:") === agyTab)) {
      const info = modelInfo(id), [base, lvl] = levelOf(info.name);
      let g = groups.find((x) => x.base === base);
      if (!g) groups.push(g = { base, info, ids: {} });
      g.ids[lvl || "-"] = id;
    }
    m.innerHTML = `${accs.length > 1 ? `<div class="pop-head">Account</div><div class="mm-accs">${accs.map((a) => {
      const p = state.usage[a.id];
      return `<button type="button" class="mm-acc ${a.id === menuTab ? "on" : ""}" data-tab="${esc(a.id)}"><span class="ms">${a.provider === "antigravity" ? "rocket_launch" : "account_circle"}</span>
        <span class="mm-acc-txt"><b>${esc(a.name.split("@")[0])}${a.logged_in ? "" : " ⚠"}</b><small>${a.provider === "antigravity" ? "Antigravity" : "Claude"}${p == null ? "" : ` · ${p} %`}</small></span>
        ${p == null ? "" : `<span class="mm-bar"><i style="width:${Math.min(100, p)}%;background:${limColor(p)}"></i></span>`}</button>`;
    }).join("")}</div>` : ""}
      <div class="pop-head">Modell</div>
      <div class="mm-item ${model === "auto" ? "sel" : ""}" data-m="auto" role="menuitem" tabindex="0" title="Auto wählt pro Nachricht Anbieter, Modell und Stärke">
        <span class="ms mm-ic">auto_awesome</span><span class="pop-txt"><b>Auto</b><small>Wählt pro Nachricht Modell und Stärke – unter der Antwort steht, was es wurde</small></span>
        ${model === "auto" ? `<span class="ms pop-check">check</span>` : ""}</div>
      ${groups.length ? groups.map((g) => {
        const ids = Object.values(g.ids);
        const on = model !== "auto" && menuTab === account?.id && ids.includes(model);
        const pick = on ? model : g.ids.medium || ids[0];
        const lv = Object.keys(LEVELS).filter((k) => g.ids[k]);
        const ef = agyTab ? [] : effortsOf(pick);
        const cur = on ? effort || effortDefault(pick) : null;
        return `<div class="mm-item ${on ? "sel" : ""}" data-m="${esc(pick)}" role="menuitem" tabindex="0">
          <span class="ms mm-ic">${g.info.icon}</span><span class="pop-txt"><b>${esc(g.base)}</b><small>${esc(g.info.desc)}</small></span>
          ${lv.length ? `<span class="mm-lvl">${lv.map((k) => `<button type="button" data-m="${esc(g.ids[k])}" class="${on && model === g.ids[k] ? "on" : ""}">${LEVELS[k]}</button>`).join("")}</span>`
            : ef.length ? `<span class="mm-lvl">${ef.map((k) => `<button type="button" data-m="${esc(pick)}" data-eff="${k}" class="${cur === k ? "on" : ""}">${EFFORTS[k]}</button>`).join("")}</span>`
            : on ? `<span class="ms pop-check">check</span>` : ""}</div>`;
      }).join("") : `<div class="pane-empty">${agyTab ? "Noch keine Modelle – den Antigravity-Account in IDA anmelden." : "Keine Modelle."}</div>`}
      ${agyTab || !advisorModels(model).length ? "" : `<div class="pop-head">Advisor</div>
      <div class="mm-item mm-adv ${advisor ? "sel" : ""}" title="Claude darf an kniffligen Stellen ein stärkeres Modell um Rat fragen. Zur Wahl stehen nur Modelle, die stärker sind als das gewählte.">
        <span class="ms mm-ic">school</span><span class="pop-txt"><b>${advisor ? esc(modelInfo(advisor).name) : "Aus"}</b><small>Stärkeres Modell, das Claude bei der Aufgabe um Rat fragt</small></span>
        <span class="mm-lvl"><button type="button" data-adv="" class="${advisor ? "" : "on"}">Aus</button>${advisorModels(model).map((id) =>
          `<button type="button" data-adv="${esc(id)}" class="${advisor === id ? "on" : ""}">${esc(modelInfo(id).name)}</button>`).join("")}</span></div>`}`;
    place();
  };
  draw();
  loadUsage().then(() => m.isConnected && draw());
  m.onclick = (e) => {
    const t = e.target.closest("[data-tab]");
    if (t) { menuTab = t.dataset.tab; draw(); return; }
    const a = e.target.closest("[data-adv]");
    if (a) { // Advisor an/aus: Menü bleibt offen
      sel = { ...(sel || {}), advisor: a.dataset.adv || null };
      localStorage.setItem("code-model", JSON.stringify(sel));
      draw();
      renderChip();
      return;
    }
    const b = e.target.closest("[data-m]");
    if (!b) return;
    sel = { model: b.dataset.m, account: b.dataset.m === "auto" ? null : menuTab, effort: b.dataset.eff || null, advisor: sel?.advisor || null };
    localStorage.setItem("code-model", JSON.stringify(sel));
    close();
    renderChip();
    $("input")?.focus();
  };
  const close = () => { m.remove(); document.removeEventListener("mousedown", outside, true); removeEventListener("keydown", esc_, true); };
  const outside = (e) => { if (!m.contains(e.target) && !$("modelBtn")?.contains(e.target)) close(); };
  const esc_ = (e) => { if (e.key === "Escape") { e.stopPropagation(); close(); } };
  setTimeout(() => document.addEventListener("mousedown", outside, true));
  addEventListener("keydown", esc_, true);
}

// ---- Dateien anhängen (hochladen sofort, beim Senden gehen nur die IDs mit) ----
async function shrink(file) {
  if (!/^image\/(png|jpeg|webp)$/.test(file.type)) return file;
  const bmp = await createImageBitmap(file).catch(() => null);
  if (!bmp) return file;
  const scale = Math.min(1, 2048 / Math.max(bmp.width, bmp.height));
  if (scale === 1 && file.size < 1.5 * 1024 * 1024) return file;
  const c = document.createElement("canvas");
  c.width = Math.round(bmp.width * scale);
  c.height = Math.round(bmp.height * scale);
  c.getContext("2d").drawImage(bmp, 0, 0, c.width, c.height);
  const blob = await new Promise((res) => c.toBlob(res, "image/jpeg", 0.85));
  return blob ? new File([blob], file.name.replace(/\.\w+$/, "") + ".jpg", { type: "image/jpeg" }) : file;
}
const MAX_FILE = 100 * 1024 * 1024; // so viel nimmt Ida (und Cloudflare) pro Datei
const FILE_ICON = { pdf: "picture_as_pdf", text: "description", file: "draft" };
const ATTACH = [{ value: "camera", icon: "photo_camera", label: "Foto aufnehmen" }, { value: "photo", icon: "image", label: "Bild auswählen" },
                { value: "file", icon: "attach_file", label: "Datei auswählen" }, { value: "clip", icon: "content_paste", label: "Bild aus Zwischenablage" }];
// für Handys: dort gibt es oft kein Einfügen von Bildern ins Textfeld
async function pasteImages() {
  try {
    const out = [];
    for (const item of await navigator.clipboard.read()) {
      const type = item.types.find((t) => t.startsWith("image/"));
      if (type) out.push(new File([await item.getType(type)], `bild.${type.split("/")[1]}`, { type }));
    }
    if (out.length) addFiles(out); else toast("In der Zwischenablage ist kein Bild");
  } catch { toast("Kein Zugriff auf die Zwischenablage"); }
}
async function addFiles(list) {
  for (const raw of [...list]) {
    if (files.length >= 10) { toast("Höchstens 10 Dateien pro Nachricht"); break; }
    if (raw.size > MAX_FILE) { toast(`„${raw.name}“ ist zu groß (höchstens 100 MB)`); continue; }
    const image = raw.type.startsWith("image/");
    const it = { key: ++seq, name: raw.name || (image ? "bild.png" : "datei"), kind: image ? "image" : /pdf/.test(raw.type) ? "pdf" : "file", url: image ? URL.createObjectURL(raw) : null, state: "up" };
    files.push(it);
    renderFiles();
    try {
      const f = await shrink(raw);
      const fd = new FormData();
      fd.append("file", f, f.name || it.name);
      const r = await api.post("/uploads?any=true", fd); // jedes Format: Ida legt es Claude in den Projektordner
      if (!files.includes(it)) { api.del(`/uploads/${r.id}`).catch(() => {}); continue; }
      Object.assign(it, { id: r.id, name: r.name, kind: r.kind, state: "ok" });
    } catch (e) {
      toast(e.message || "Hochladen fehlgeschlagen");
      files = files.filter((x) => x !== it);
    }
    renderFiles();
  }
}
function renderFiles() {
  const box = $("attList");
  if (!box) return;
  box.hidden = !files.length;
  box.innerHTML = files.map((x) => `<span class="att ${x.state === "up" ? "up" : ""}" title="${esc(x.name)}">
    ${x.url ? `<img src="${x.url}" alt="">` : `<span class="ms">${FILE_ICON[x.kind] || "draft"}</span><span class="att-name">${esc(x.name)}</span>`}
    <button type="button" data-rm="${x.key}" aria-label="${esc(x.name)} entfernen"><span class="ms">close</span></button></span>`).join("");
  updateSend();
  document.dispatchEvent(new CustomEvent("code:attach")); // der Entwurf merkt sich die Dateien
}
// was fertig hochgeladen ist (für den Entwurf)
export const draftFiles = () => files.filter((x) => x.state === "ok").map(({ id, name, kind }) => ({ id, name, kind }));
// Dateien aus Entwurf oder Warteschlange: sie liegen schon auf dem Server
export function restoreFiles(list = []) {
  for (const f of list) {
    if (files.some((x) => x.id === f.id)) continue;
    if (files.length >= 10) { toast("Höchstens 10 Dateien pro Nachricht"); break; }
    files.push({ key: ++seq, id: f.id, name: f.name, kind: f.kind, url: f.kind === "image" ? `/api/v1/files/${encodeURIComponent(f.id)}` : null, state: "ok" });
  }
  renderFiles();
}
// Thread verlassen: die Dateien bleiben auf dem Server im Entwurf, nur das Feld wird frei (kein renderFiles: das wäre eine Änderung am Entwurf)
export function forgetFiles() {
  files.forEach((x) => { if (x.url?.startsWith("blob:")) URL.revokeObjectURL(x.url); });
  files = [];
}
// der Entwurf kam von einem anderen Gerät
export function setFiles(list) {
  forgetFiles();
  restoreFiles(list);
}

// "/" am Anfang: Skills aus IDA (z. B. /humanizer) zur Auswahl; die Nachricht geht mit diesem Skill raus
let slashItems = [], slashIdx = 0;
function renderSlash() {
  const m = /^\/([a-z0-9-]*)$/.exec($("input").value), list = $("slashList");
  slashItems = m ? (state.boot?.skills || []).filter((s) => s.id.startsWith(m[1]) || s.name.toLowerCase().startsWith(m[1])) : [];
  list.classList.toggle("open", slashItems.length > 0);
  if (!slashItems.length) return;
  slashIdx = Math.min(slashIdx, slashItems.length - 1);
  list.innerHTML = slashItems.map((s, i) => `<button type="button" data-skill="${esc(s.id)}" class="${i === slashIdx ? "on" : ""}"><span class="ms">${esc(s.icon || "auto_fix_high")}</span><span><b>/${esc(s.id)}</b><small>${esc(s.description || s.name)}</small></span></button>`).join("");
}
function pickSlash(id) {
  $("input").value = `/${id} `;
  $("slashList").classList.remove("open");
  $("input").focus();
  updateSend();
}

// nach dem Zeichnen der Thread-Ansicht aufrufen
export function bindComposer() {
  initQuote();
  const input = $("input"), form = $("composer");
  $("slashList").addEventListener("mousedown", (e) => { const b = e.target.closest("[data-skill]"); if (b) { e.preventDefault(); pickSlash(b.dataset.skill); } });
  const grow = () => { input.style.height = "auto"; input.style.height = `${Math.min(input.scrollHeight, innerHeight * 0.4)}px`; };
  input.addEventListener("input", () => { grow(); updateSend(); slashIdx = 0; renderSlash(); });
  input.addEventListener("keydown", (e) => {
    if (slashItems.length && $("slashList").classList.contains("open")) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); slashIdx = (slashIdx + (e.key === "ArrowDown" ? 1 : -1) + slashItems.length) % slashItems.length; renderSlash(); return; }
      if (e.key === "Enter" || e.key === "Tab") { e.preventDefault(); pickSlash(slashItems[slashIdx].id); return; }
      if (e.key === "Escape") { e.preventDefault(); $("slashList").classList.remove("open"); slashItems = []; return; }
    }
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing && !matchMedia("(pointer: coarse)").matches) { e.preventDefault(); form.requestSubmit(); }
  });
  input.addEventListener("paste", (e) => { // manche Handys liefern Bilder nur in items, nicht in files
    const d = e.clipboardData;
    const fs = d?.files?.length ? [...d.files] : [...(d?.items || [])].filter((i) => i.kind === "file").map((i) => i.getAsFile()).filter(Boolean);
    if (fs.length) { e.preventDefault(); addFiles(fs); }
  });
  form.addEventListener("dragover", (e) => { if ([...e.dataTransfer.types].includes("Files")) { e.preventDefault(); form.classList.add("drop"); } });
  form.addEventListener("dragleave", () => form.classList.remove("drop"));
  form.addEventListener("drop", (e) => { if (e.dataTransfer.files.length) { e.preventDefault(); addFiles(e.dataTransfer.files); } form.classList.remove("drop"); });
  $("attachBtn").onclick = () => popMenu($("attachBtn"), ATTACH.filter((x) => x.value !== "clip" || navigator.clipboard?.read), (v) => {
    if (v === "clip") pasteImages();
    else $({ camera: "cameraInput", photo: "photoInput", file: "fileInput" }[v]).click();
  });
  for (const id of ["fileInput", "photoInput", "cameraInput"]) $(id).onchange = (e) => { addFiles(e.target.files); e.target.value = ""; };
  $("attList").onclick = (e) => {
    const b = e.target.closest("[data-rm]");
    if (!b) return;
    const it = files.find((x) => x.key === +b.dataset.rm);
    files = files.filter((x) => x !== it);
    if (it?.id) api.del(`/uploads/${it.id}`).catch(() => {});
    if (it?.url?.startsWith("blob:")) URL.revokeObjectURL(it.url);
    renderFiles();
  };
  $("modelBtn").onclick = openModelMenu;
  form.onsubmit = (e) => {
    e.preventDefault();
    if (ctx.busy && $("send").dataset.mode === "stop") return e.submitter ? stopAnswer() : undefined; // leeres Feld: der Knopf stoppt
    if (files.some((x) => x.state === "up")) return toast("Moment – die Dateien werden noch hochgeladen");
    let text = input.value.trim(), skill = null;
    const sm = /^\/([a-z0-9-]+)(?:\s+([\s\S]*))?$/.exec(text);
    if (sm && (state.boot?.skills || []).some((x) => x.id === sm[1])) { skill = sm[1]; text = (sm[2] || "").trim(); }
    const ready = draftFiles();
    if (!text && !ready.length && !skill) return;
    forgetFiles();
    renderFiles();
    input.value = "";
    grow();
    draftSent();
    renderSlash();
    const { model, account, effort, advisor } = current();
    const body = text ? withQuote(text) : text, opts = { model, accountId: account?.id, effort, advisor, skill, files: ready };
    if (ctx.busy) { enqueue(body, opts); updateSend(); } // die KI arbeitet noch: die Nachricht wartet in der Schlange
    else send(body, opts);
  };
  bindQueue();
  bindDraft();
  renderFiles();
  renderChip();
  updateSend();
}

document.addEventListener("code:busy", updateSend);
document.addEventListener("code:done", updateSend);

// Kontext-Anzeige: wie voll Claudes Kontext im Thread ist (bei „limit“ Tokens = 100 % fasst Claude ihn selbst zusammen)
const kTok = (n) => (n >= 1000 ? `${Math.round(n / 1000)}k` : String(n));
document.addEventListener("code:context", (e) => {
  const el = $("ctxNow"), c = e.detail;
  if (!el) return;
  if (!c?.used || !c.window) { el.innerHTML = ""; el.removeAttribute("title"); return; }
  const max = c.limit ? Math.min(c.limit, c.window) : c.window;
  const p = Math.min(100, Math.round((c.used / max) * 100));
  const col = limColor(p);
  el.innerHTML = `<i style="--p:${p};--c:${col}"></i>Kontext ${p} %`;
  el.title = `Kontext: ${kTok(c.used)} von ${kTok(max)} Tokens${c.limit ? " · bei 100 % wird automatisch zusammengefasst" : ""}`;
});
// ein geöffneter Thread bringt sein Modell/seinen Account mit
document.addEventListener("code:model", (e) => {
  if (e.detail?.model === "auto") sel = { model: "auto", account: null, effort: null, advisor: sel?.advisor || null };
  else if (e.detail?.model) sel = { model: e.detail.model, account: e.detail.account, effort: sel?.effort || null, advisor: sel?.advisor || null };
  renderChip();
});
export const refreshChip = renderChip;
