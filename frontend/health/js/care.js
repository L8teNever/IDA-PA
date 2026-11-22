// IDA Health – Tab „Wartung“ eines Geräts: Gesundheit (SMART, SD-Karte, Dateisystem, Strom), Lüfter (fest/Kurve), Selbstheilung (Regeln).
// Gegenstück zu den Operationen health, fan_*, heal_* von ida-connect (docs/HEALTH-PROTOKOLL.md).
import { api } from "/static/shared/dashboard/api.js";
import { $, attempt, bar, confirmDialog, esc, fmtAgo, fmtBytes, openModal, sheetHead, toast } from "/static/shared/dashboard/ui.js";

const ST = { ok: ["check_circle", "ok", "In Ordnung"], warn: ["warning", "warn", "Achtung"], fail: ["error", "err", "Problem"] };
const stIcon = (s) => { const [ic, cls] = ST[s] || ["help", "off"]; return `<span class="ms st-${cls}">${ic}</span>`; };
const NEW_AGENT = "Dieser Agent kennt die Funktion noch nicht – ida-connect unter System aktualisieren.";
const msg = (e) => (/unbekannte Operation/.test(e.message || "") ? NEW_AGENT : e.message || "Fehler");
const errBox = (e) => `<div class="hint"><span class="ms">error</span>${esc(msg(e))}</div>`;
const when = (ts) => (ts ? fmtAgo(ts) : "–");
const busy = async (btn, fn) => { btn.disabled = true; btn.querySelector(".ms")?.classList.add("spin"); try { return await attempt(fn); } finally { btn.disabled = false; btn.querySelector(".ms")?.classList.remove("spin"); } };

export async function careTab(d, body) {
  body.innerHTML = `<div class="hp-cols">
    <section class="card" style="grid-column:1/-1"><div class="card-head"><h3><span class="ms">health_and_safety</span>Gesundheit</h3><button class="btn-tonal sm" id="chGo"><span class="ms">refresh</span>Prüfen</button></div><div id="chBody" class="muted small pad">Prüfe …</div></section>
    <section class="card"><div class="card-head"><h3><span class="ms">mode_fan</span>Lüfter</h3><span class="muted small" id="fnNow"></span></div><div id="fnBody" class="muted small pad">Lade …</div></section>
    <section class="card"><div class="card-head"><h3><span class="ms">healing</span>Selbstheilung</h3><button class="btn-tonal sm" id="hlAdd"><span class="ms">add</span>Regel</button></div><div id="hlBody" class="muted small pad">Lade …</div></section></div>`;
  const fan = fanCard(d);
  const heal = healCard(d);
  $("chGo").onclick = (e) => busy(e.currentTarget, () => healthCard(d));
  $("hlAdd").onclick = () => ruleDialog(d, null, heal.reload);
  healthCard(d);
  fan.load();
  heal.reload();
  return {
    onLive: (dd, m) => {
      if (m.t === "heal") heal.reload();
      else if (m.t === "m") fan.now(m.m);
    },
  };
}

// ---------------- Gesundheit ----------------
async function healthCard(d) {
  const el = $("chBody");
  if (!el) return;
  let r;
  try { r = await api.get(`/devices/${d.id}/care`); } catch (e) { el.innerHTML = errBox(e); return; }
  const sec = (ic, title, inner) => `<div class="hp-sub-head"><span class="ms">${ic}</span> <b>${title}</b></div>${inner}`;
  const row = (st, name, sub, extra = "") => `<div class="hp-row">${stIcon(st)}<span class="grow"><b>${esc(name)}</b> <span class="muted small">${esc(sub)}</span></span>${extra}</div>`;
  const p = r.power;
  const power = p ? sec("bolt", "Stromversorgung (Raspberry Pi)", [
    row(p.undervoltage ? "fail" : p.undervoltage_seen ? "warn" : "ok", "Spannung", p.undervoltage ? "gerade zu niedrig – Netzteil/Kabel tauschen" : p.undervoltage_seen ? "war seit dem Start zu niedrig (Netzteil/Kabel prüfen)" : "stabil"),
    row(p.throttled ? "warn" : p.throttled_seen ? "warn" : "ok", "Drosselung", p.throttled ? "CPU wird gerade gedrosselt" : p.throttled_seen ? "CPU wurde seit dem Start gedrosselt" : p.soft_temp_limit_seen ? "Temperaturlimit wurde erreicht" : "keine"),
  ].join("")) : "";
  const cards = r.cards?.length ? sec("sd_card", "SD-/eMMC-Karte", r.cards.map((c) => row(c.status, `${c.name} · ${c.kind}${c.model ? ` ${c.model}` : ""}`,
    `${fmtBytes(c.size)} · seit Start ${fmtBytes(c.written_since_boot)} geschrieben${c.wear_known ? "" : " · meldet keinen Verschleiß"}`,
    c.wear_known ? `<span class="num">${c.wear_used} % ${bar(c.wear_used / 100)}</span>` : "")).join("")) : "";
  const sm = r.smart || {};
  const smart = sec("hard_drive", "SMART (SSD/HDD)", !sm.available ? `<div class="hint"><span class="ms">info</span>${esc(sm.hint || "smartctl nicht verfügbar")}</div>`
    : sm.devices.length ? sm.devices.map((v) => row(v.status, v.model || v.name, v.standby ? "schläft (nicht geweckt)" : [v.name, v.temp != null ? `${v.temp} °C` : "", v.power_on_hours != null ? `${v.power_on_hours} h` : "", v.size ? fmtBytes(v.size) : ""].filter(Boolean).join(" · "),
      v.wear_used != null ? `<span class="num">${v.wear_used} % verbraucht ${bar(v.wear_used / 100)}</span>` : "")).join("") : `<div class="muted small pad">Keine SMART-fähigen Laufwerke gefunden.</div>`);
  const fs = r.filesystems || {};
  const mounts = sec("folder_managed", "Dateisysteme", (fs.mounts || []).map((m) => row(m.status, m.mount, `${m.device} · ${m.type}${m.read_only ? " · nur lesbar" : ""}${m.errors ? ` · ${m.errors} Fehler` : ""}`)).join("") || `<div class="muted small pad">–</div>`);
  const log = fs.kernel_log?.length ? sec("terminal", "Kernel-Meldungen", `<pre class="log" style="max-height:220px;overflow:auto">${esc(fs.kernel_log.join("\n"))}</pre>`) : "";
  const [, , lbl] = ST[r.status] || ST.ok;
  el.className = "";
  el.innerHTML = `<div class="hp-row">${stIcon(r.status)}<span class="grow"><b>${lbl}</b> <span class="muted small">${r.problems.length ? `${r.problems.length} Hinweis${r.problems.length > 1 ? "e" : ""}` : "alles unauffällig"}</span></span></div>
    ${r.problems.length ? `<ul class="hp-probs">${r.problems.map((x) => `<li>${esc(x)}</li>`).join("")}</ul>` : ""}${power}${cards}${smart}${mounts}${log}`;
}

// ---------------- Lüfter ----------------
const T_MIN = 20, T_MAX = 100;
const DEF_CURVE = [[45, 30], [60, 50], [75, 100]];

function fanCard(d) {
  let latest = d.latest;
  const now = (m) => {
    latest = m;
    const t = Math.max(...(m?.temps || []).map((x) => x[1]), -Infinity);
    $("fnNow") && ($("fnNow").textContent = Number.isFinite(t) ? `heißester Fühler: ${Math.round(t)} °C` : "");
  };
  async function load() {
    const el = $("fnBody");
    let r;
    try { r = await api.get(`/devices/${d.id}/fans`); } catch (e) { el.innerHTML = errBox(e); return; }
    now(latest);
    if (!r.fans.length) { el.innerHTML = `<div class="hint"><span class="ms">info</span>Kein steuerbarer Lüfter gefunden. Nötig ist ein Lüfter mit PWM-Regelung (z. B. am Lüfteranschluss des Raspberry Pi 5 oder am Mainboard), den der Kernel als <code>pwm</code> anbietet.</div>`; return; }
    el.className = "";
    el.innerHTML = r.fans.map((f, i) => `<div class="hp-fan" data-i="${i}"></div>`).join("");
    r.fans.forEach((f, i) => fanView(d, el.querySelector(`[data-i="${i}"]`), f, r.sensors, load));
  }
  return { load, now };
}

function fanView(d, el, f, sensors, reload) {
  const c = f.config || {};
  const S = { mode: c.mode || "auto", percent: c.percent ?? Math.max(30, f.percent), curve: (c.curve?.length ? c.curve : DEF_CURVE).map((p) => [...p]), sensor: c.sensor || "" };
  const draw = () => {
    el.innerHTML = `<div class="hp-row"><span class="ms">mode_fan</span><span class="grow"><b>${esc(f.name)}</b></span><span class="num">${f.rpm != null ? `${f.rpm} U/min · ` : ""}${f.percent} %</span></div>
      <div class="seg-mini big" id="fm">${[["auto", "Auto"], ["fixed", "Fest"], ["curve", "Kurve"]].map(([k, l]) => `<button data-m="${k}" class="${S.mode === k ? "on" : ""}">${l}</button>`).join("")}</div>
      ${S.mode === "auto" ? `<p class="muted small">Das Gerät regelt den Lüfter selbst.</p>` : ""}
      ${S.mode === "fixed" ? `<div class="hp-row"><input type="range" id="fx" min="0" max="100" step="1" value="${S.percent}" class="grow" style="accent-color:var(--accent)"><b class="num" id="fxv">${S.percent} %</b></div>
        ${S.percent === 0 ? `<small class="muted">0 % schaltet den Lüfter aus – bei Last nicht empfehlenswert.</small>` : ""}` : ""}
      ${S.mode === "curve" ? `<label class="hp-form"><label>Temperaturfühler<select class="cd-input" id="fs"><option value="">Heißester Fühler</option>${sensors.map((s) => `<option ${s === S.sensor ? "selected" : ""}>${esc(s)}</option>`).join("")}</select></label></label>
        <div id="fc"></div><small class="muted">Linie ziehen oder im Diagramm tippen, um einen Punkt zu setzen. Dazwischen regelt der Lüfter gleitend; unter dem ersten und über dem letzten Punkt bleibt der Wert. Ohne lesbare Temperatur läuft er mit 100 %.</small>
        <div id="fr"></div>` : ""}
      <div class="btn-row"><button class="btn-primary" id="fsv"><span class="ms">save</span>Übernehmen</button></div>`;
    el.querySelectorAll("#fm button").forEach((b) => { b.onclick = () => { S.mode = b.dataset.m; draw(); }; });
    if (S.mode === "fixed") el.querySelector("#fx").oninput = (e) => { S.percent = +e.target.value; el.querySelector("#fxv").textContent = `${S.percent} %`; };
    if (S.mode === "curve") {
      el.querySelector("#fs").onchange = (e) => { S.sensor = e.target.value; };
      curveEditor(el.querySelector("#fc"), el.querySelector("#fr"), S.curve);
    }
    el.querySelector("#fsv").onclick = (e) => busy(e.currentTarget, async () => {
      const body = { id: f.id, mode: S.mode, percent: S.percent, curve: S.mode === "curve" ? S.curve : [], sensor: S.sensor };
      await api.post(`/devices/${d.id}/fans`, body);
      toast("Lüfter eingestellt");
      reload();
    });
  };
  draw();
}

/** Kurve [[°C, %], …] bearbeiten: Diagramm (ziehen/antippen) und Tabelle. Ändert `pts` an Ort und Stelle. */
function curveEditor(chart, rows, pts) {
  const W = 320, H = 170, L = 34, R = 10, T = 10, B = 24;
  const x = (t) => L + ((t - T_MIN) / (T_MAX - T_MIN)) * (W - L - R);
  const y = (p) => T + (1 - p / 100) * (H - T - B);
  const inv = (px, py) => [Math.round(T_MIN + ((px - L) / (W - L - R)) * (T_MAX - T_MIN)), Math.round((1 - (py - T) / (H - T - B)) * 100)];
  const clamp = (v, a, b) => Math.max(a, Math.min(b, v));
  const sort = () => pts.sort((a, b) => a[0] - b[0]);
  const lineOf = () => {
    const q = [...pts].sort((a, b) => a[0] - b[0]);
    return q.length ? `${L},${y(q[0][1])} ${q.map((p) => `${x(p[0])},${y(p[1])}`).join(" ")} ${W - R},${y(q[q.length - 1][1])}` : "";
  };
  function svg() {
    chart.innerHTML = `<svg viewBox="0 0 ${W} ${H}" style="width:100%;max-width:420px;touch-action:none;user-select:none">
      ${[0, 25, 50, 75, 100].map((p) => `<line x1="${L}" x2="${W - R}" y1="${y(p)}" y2="${y(p)}" stroke="currentColor" opacity=".12"/><text x="${L - 5}" y="${y(p) + 4}" text-anchor="end" font-size="10" fill="currentColor" opacity=".6">${p}</text>`).join("")}
      ${[20, 40, 60, 80, 100].map((t) => `<text x="${x(t)}" y="${H - 8}" text-anchor="middle" font-size="10" fill="currentColor" opacity=".6">${t}°</text>`).join("")}
      <rect id="bg" x="${L}" y="${T}" width="${W - L - R}" height="${H - T - B}" fill="transparent"/>
      <polyline points="${lineOf()}" fill="none" stroke="var(--accent)" stroke-width="2.5" stroke-linejoin="round"/>
      ${pts.map((p, i) => `<circle data-i="${i}" cx="${x(p[0])}" cy="${y(p[1])}" r="9" fill="var(--accent)" stroke="var(--surface)" stroke-width="2" style="cursor:grab"/>`).join("")}</svg>`;
    const s = chart.querySelector("svg");
    const pos = (e) => { const r = s.getBoundingClientRect(); return [((e.clientX - r.left) / r.width) * W, ((e.clientY - r.top) / r.height) * H]; };
    s.querySelector("#bg").onpointerdown = (e) => {
      if (pts.length >= 20) return;
      const [t, p] = inv(...pos(e));
      pts.push([clamp(t, T_MIN, T_MAX), clamp(p, 0, 100)]);
      sort(); svg(); table();
    };
    s.querySelectorAll("circle").forEach((c) => {
      c.onpointerdown = (e) => {
        e.preventDefault(); e.stopPropagation();
        c.setPointerCapture(e.pointerId);
        const i = +c.dataset.i;
        c.onpointermove = (ev) => { // nur diesen Punkt bewegen, nicht neu zeichnen (sonst reißt das Ziehen ab)
          const [t, p] = inv(...pos(ev));
          pts[i][0] = clamp(t, T_MIN, T_MAX); pts[i][1] = clamp(p, 0, 100);
          c.setAttribute("cx", x(pts[i][0])); c.setAttribute("cy", y(pts[i][1]));
          s.querySelector("polyline").setAttribute("points", lineOf());
          rows.querySelectorAll(`input[data-i="${i}"]`).forEach((inp) => { inp.value = pts[i][+inp.dataset.k]; });
        };
        c.onpointerup = () => { c.onpointermove = null; sort(); svg(); table(); };
      };
    });
  }
  function table() {
    rows.innerHTML = pts.map((p, i) => `<div class="hp-row"><span class="muted small">ab</span><input class="cd-input" style="width:84px" type="number" min="${T_MIN}" max="${T_MAX}" data-i="${i}" data-k="0" value="${p[0]}"><span class="muted small">°C →</span>
      <input class="cd-input" style="width:84px" type="number" min="0" max="100" data-i="${i}" data-k="1" value="${p[1]}"><span class="muted small">%</span><span class="grow"></span>
      <button class="icon-btn" data-del="${i}" title="Punkt entfernen" ${pts.length <= 2 ? "disabled" : ""}><span class="ms">close</span></button></div>`).join("");
    rows.querySelectorAll("input").forEach((inp) => {
      inp.oninput = () => { const v = +inp.value; if (Number.isFinite(v)) { pts[+inp.dataset.i][+inp.dataset.k] = clamp(Math.round(v), +inp.dataset.k ? 0 : T_MIN, +inp.dataset.k ? 100 : T_MAX); svg(); } };
      inp.onchange = () => { sort(); svg(); table(); };
    });
    rows.querySelectorAll("[data-del]").forEach((b) => { b.onclick = () => { pts.splice(+b.dataset.del, 1); svg(); table(); }; });
  }
  sort(); svg(); table();
}

// ---------------- Selbstheilung ----------------
const CHECKS = { container: "Container", service: "Dienst (systemd)", http: "Webadresse", tcp: "Port", command: "Eigener Befehl" };
const HINT = { container: "Name, z. B. nginx", service: "Dienst, z. B. ssh", http: "https://…", tcp: "host:port, z. B. 127.0.0.1:8080", command: "Befehl, Exit-Code 0 = gesund" };
const HSTATE = { ok: ["check_circle", "ok", "läuft"], failing: ["error", "err", "Fehler"], healing: ["build_circle", "warn", "wird repariert"], gave_up: ["block", "err", "aufgegeben"], unknown: ["help", "off", "noch nicht geprüft"], disabled: ["pause_circle", "off", "aus"] };
const EVENT = { action: ["build", "Aktion"], recovered: ["check_circle", "Wieder da"], gave_up: ["block", "Aufgegeben"] };

function healCard(d) {
  let last = null;
  async function reload() {
    const el = $("hlBody");
    if (!el) return;
    try { last = await api.get(`/devices/${d.id}/heal`); } catch (e) { el.innerHTML = errBox(e); return; }
    el.className = "";
    const rules = last.rules.map((r) => {
      const [ic, cls, lbl] = HSTATE[r.state?.status] || HSTATE.unknown;
      const what = r.action === "restart" ? "Neustart" : "Befehl";
      return `<div class="hp-rule"><div class="hp-row"><span class="ms st-${cls}">${ic}</span><span class="grow"><b>${esc(r.name)}</b>
        <span class="muted small">wenn ${esc(CHECKS[r.check] || r.check)} ${esc(r.target.slice(0, 60))} ausfällt → ${what} · ${lbl}${r.state?.fails ? ` (${r.state.fails}/${r.fails})` : ""}</span></span>
        <button class="icon-btn" data-a="check" data-id="${esc(r.id)}" title="Jetzt prüfen"><span class="ms">play_arrow</span></button>
        <button class="icon-btn" data-a="edit" data-id="${esc(r.id)}" title="Bearbeiten"><span class="ms">edit</span></button>
        <button class="icon-btn" data-a="del" data-id="${esc(r.id)}" title="Löschen"><span class="ms">delete</span></button></div>
        ${r.state?.error && r.state.status !== "ok" ? `<small class="muted pad">${esc(r.state.error)}</small>` : ""}
        ${r.state?.actions_last_hour ? `<small class="muted pad">${r.state.actions_last_hour} von ${r.max_per_hour} Aktionen in der letzten Stunde${r.state.last_action ? ` · zuletzt ${esc(when(r.state.last_action))}` : ""}</small>` : ""}</div>`;
    }).join("");
    const evs = last.events.slice(-8).reverse().map((e) => { const [i2, l2] = EVENT[e.kind] || ["info", e.kind]; return `<div class="hp-row"><span class="ms ${e.ok ? "" : "st-err"}">${i2}</span><span class="grow"><b>${esc(e.name)}</b> <span class="muted small">${l2} · ${esc(e.msg)}</span></span><span class="num">${esc(when(e.ts))}</span></div>`; }).join("");
    el.innerHTML = (rules || `<div class="muted small pad">Noch keine Regeln. Beispiel: „Container nginx läuft nicht → neu starten“. Der Agent prüft das selbst auf dem Gerät, auch wenn Health nicht erreichbar ist.</div>`) +
      (evs ? `<div class="hp-sub-head"><b>Zuletzt</b></div>${evs}` : "");
  }
  $("hlBody").onclick = async (e) => {
    const b = e.target.closest("[data-a]");
    if (!b) return;
    const r = last?.rules.find((x) => x.id === b.dataset.id);
    if (!r) return;
    if (b.dataset.a === "edit") return ruleDialog(d, r, reload);
    if (b.dataset.a === "del") {
      if (await confirmDialog("Regel löschen?", `„${r.name}“ wird entfernt.`, { ok: "Löschen", danger: true })) await attempt(() => api.del(`/devices/${d.id}/heal/${r.id}`), "Gelöscht");
      return reload();
    }
    const res = await busy(b, () => api.post(`/devices/${d.id}/heal/${r.id}/check`));
    if (res) toast(res.ok ? "Prüfung bestanden – alles in Ordnung" : `Prüfung fehlgeschlagen: ${res.error}`);
  };
  return { reload };
}

async function ruleDialog(d, rule, done) {
  const r = rule || { name: "", enabled: true, check: "container", target: "", action: "restart", cmd: "", interval: 30, fails: 3, cooldown: 300, max_per_hour: 3 };
  let names = [];
  api.get(`/devices/${d.id}/docker`).then((x) => { names = (x.containers || []).map((c) => c.name); const dl = document.getElementById("hrNames"); if (dl) dl.innerHTML = names.map((n) => `<option value="${esc(n)}">`).join(""); }).catch(() => {});
  const m = openModal(`${sheetHead(rule ? "Regel bearbeiten" : "Neue Regel", "healing")}<div class="hp-form">
    <label>Name (optional)<input class="cd-input" id="hrName" maxlength="80" value="${esc(r.name)}" placeholder="z. B. nginx neu starten"></label>
    <label>Wenn …<select class="cd-input" id="hrCheck">${Object.entries(CHECKS).map(([k, l]) => `<option value="${k}" ${k === r.check ? "selected" : ""}>${l}</option>`).join("")}</select></label>
    <label><span id="hrTl">Ziel</span><input class="cd-input" id="hrTarget" list="hrNames" value="${esc(r.target)}"><datalist id="hrNames"></datalist></label>
    <label>… ausfällt, dann<select class="cd-input" id="hrAct"><option value="restart" ${r.action === "restart" ? "selected" : ""}>neu starten</option><option value="command" ${r.action === "command" ? "selected" : ""}>eigenen Befehl ausführen</option></select></label>
    <label id="hrCmdL">Befehl (als root auf dem Gerät)<textarea class="cd-input" id="hrCmd" rows="2" placeholder="z. B. systemctl restart nginx">${esc(r.cmd)}</textarea></label>
    <details><summary class="muted small" style="cursor:pointer">Schutz vor Dauerschleifen</summary><div class="hp-form" style="margin-top:10px">
      <label>Prüfen alle … Sekunden<input class="cd-input" id="hrInt" type="number" min="5" max="3600" value="${r.interval}"></label>
      <label>Aktion erst nach … Fehlschlägen in Folge<input class="cd-input" id="hrFails" type="number" min="1" max="20" value="${r.fails}"></label>
      <label>Mindestens … Sekunden zwischen zwei Aktionen<input class="cd-input" id="hrCool" type="number" min="10" max="86400" value="${r.cooldown}"></label>
      <label>Höchstens … Aktionen pro Stunde (danach gibt die Regel auf)<input class="cd-input" id="hrMax" type="number" min="1" max="20" value="${r.max_per_hour}"></label></div></details>
    <label class="hp-check"><input type="checkbox" id="hrOn" ${r.enabled ? "checked" : ""}> Regel aktiv</label>
    <div class="sheet-actions"><button type="button" class="btn-tonal" data-close>Abbrechen</button><button type="button" class="btn-primary" id="hrSave"><span class="ms">save</span>Speichern</button></div></div>`, {});
  const q = (s) => m.el.querySelector(s);
  const sync = () => {
    const c = q("#hrCheck").value;
    q("#hrTarget").placeholder = HINT[c];
    q("#hrTl").textContent = { container: "Container", service: "Dienst", http: "Adresse", tcp: "Adresse und Port", command: "Prüfbefehl" }[c];
    const canRestart = c === "container" || c === "service";
    q("#hrAct").querySelector('[value="restart"]').disabled = !canRestart;
    if (!canRestart) q("#hrAct").value = "command";
    q("#hrCmdL").hidden = q("#hrAct").value !== "command";
  };
  q("#hrCheck").onchange = sync; q("#hrAct").onchange = sync; sync();
  q("#hrSave").onclick = async (e) => {
    const body = { id: rule?.id || "", name: q("#hrName").value, enabled: q("#hrOn").checked, check: q("#hrCheck").value, target: q("#hrTarget").value, action: q("#hrAct").value, cmd: q("#hrCmd").value,
      interval: +q("#hrInt").value, fails: +q("#hrFails").value, cooldown: +q("#hrCool").value, max_per_hour: +q("#hrMax").value };
    const res = await busy(e.currentTarget, () => api.post(`/devices/${d.id}/heal`, body));
    if (res) { toast("Gespeichert"); m.close(); done(); }
  };
}
