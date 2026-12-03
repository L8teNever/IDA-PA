// "/einstellungen[/:section[/:id]]" – list on the left, details on the right (one column on phones).
import { api } from "../../api.js";
import { colors, mainAgent, PALETTE, state } from "../../store.js";
import { $, esc } from "../../ui/dom.js";
import { setAgent, setView } from "../../ui/shell.js";
import * as accounts from "./accounts.js";
import * as agentsSec from "./agents.js";
import * as autoSec from "./auto.js";
import * as codeSec from "./code.js";
import * as github from "./github.js";
import * as googleSec from "./google.js";
import * as homeSec from "./home.js";
import * as korrekturSec from "./korrektur.js";
import * as kontextSec from "./kontext.js";
import * as mcp from "./mcp.js";
import * as memory from "./memory.js";
import * as skills from "./skills.js";
import * as speakerSec from "./speaker.js";
import * as stellaSec from "./stella.js";

// id, icon, title, subtitle(), palette, module
const SECTIONS = [
  ["KI", [
    ["agents", "groups", "Agents", () => state.boot.agents.map((a) => a.name).join(", "), "blau", agentsSec],
    ["auto", "auto_awesome", "Auto", () => "Modell automatisch wählen lassen", "lila", autoSec],
    ["mcp", "extension", "MCP-Server", () => "Verbindungen und Tools", "mint", mcp],
    ["skills", "auto_fix_high", "Skills", () => `${state.boot.skills.length} aktiv`, "gelb", skills],
    ["gedaechtnis", "psychology", "Gedächtnis", () => "Was die Agents sich merken", "lila", memory],
  ]],
  ["Geräte", [
    ["lautsprecher", "speaker", "Lautsprecher & Spotify", () => "Musik, Räume und Boards", "blau", speakerSec],
  ]],
  ["App", [
    ["startseite", "today", "Startseite", () => "Kalender im Tagesplan", "pink", homeSec],
    ["stella", "record_voice_over", "Stella", () => ({ pipeline: "Eigene Kette · Cloudflare, Claude, Piper", fast: "Schnell · smart-turn, Workers AI, Piper" }[state.boot.voice_engine] || `Gemini Live · ${state.boot.voice_name || "Aoede"}`), "pink", stellaSec],
    ["kontext", "link", "Kontext-Links", () => "Chats zu Terminen und Themen", "lila", kontextSec],
    ["korrektur", "spellcheck", "Tippfehler", () => ({ t5: "Lokal (T5)", aus: "Aus" }[state.boot.korrektur] || "Claude Haiku 5.5"), "mint", korrekturSec],
    ["google", "cloud_sync", "Google", () => "Anmelden und alles erlauben (Kalender, Mail, Drive, …)", "blau", googleSec],
    ["accounts", "person", "Accounts", () => `${state.boot.accounts.length} verbunden · Claude & Antigravity`, "orange", accounts],
  ]],
  ["Code", [
    ["code", "code", "Code-Bereich", () => (state.boot.code_enabled ? "An – Projekte & Threads" : "Aus"), "mint", codeSec],
    ["github", "hub", "GitHub", () => "Anmelden für Repos, Push & Pull Requests", "blau", github],
  ]],
];
const flat = SECTIONS.flatMap((g) => g[1]);
const isWide = () => matchMedia("(min-width: 900px)").matches;

export function subHead(title, back) {
  return `<div class="sub-head"><a class="icon-btn back" href="${back}" aria-label="Zurück"><span class="ms">arrow_back</span></a><h1>${esc(title)}</h1></div>`;
}

export async function settingsPage({ section, id } = {}) {
  setAgent(mainAgent());
  setView("page");
  $("page").classList.add("page-wide");
  if (!section && isWide()) section = "agents";
  $("page").innerHTML = `<div class="set-wrap ${section ? "insub" : ""}" id="setWrap">
      <div class="set-list"><div class="page-head"><h1>Einstellungen</h1></div><div id="setList"></div></div>
      <div class="set-detail" id="setDetail"></div></div>`;
  $("setList").innerHTML = SECTIONS.map(([g, rows]) => `<div class="sgrp">${g}</div><div class="slist">${rows.map(([sid, ic, t, sub, col]) => {
    const c = PALETTE[col];
    return `<a class="srow ${section === sid ? "sel" : ""}" href="/einstellungen/${sid}">
      <span class="sic" style="background:${c["--container"]};color:${c["--accent"]}"><span class="ms">${ic}</span></span>
      <span class="smain"><b>${t}</b><small>${esc(sub())}</small></span><span class="ms schev">chevron_right</span></a>`;
  }).join("")}</div>`).join("");
  const sec = flat.find((x) => x[0] === section);
  if (sec) await sec[5].render($("setDetail"), id);
}

