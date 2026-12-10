"""Internal MCP server for running agents (reached by the CLI at /mcp/{token}).

Rights depend on the caller (see identity.Identity):
  main agent:  everything; managing agents/skills only in a live chat.
  sub-agents:  messages, notifications, own notes, see all routines, edit/create only their own routines.
  chat_*:      every agent may search and read all chats (also those of other agents) for context.
  memory_*:    only when memory is switched on for the run.
  code_*:      code_projects for the main agent; code_approve / code_commit only inside a code thread.
  server_*:    only inside a code thread whose project has a server stack (Dashboard); commands/actions need approval unless "full".
Triggers and connector access are never settable here – only by the user in the UI.
"""
import base64
import json
import logging

from pathlib import Path

from sqlalchemy import func, or_, select
from sqlalchemy.ext.asyncio import AsyncSession

from ...config import get_settings
from ...db import session_scope
from ...models import USER, Agent, Chat, ChatMessage, CodeProject, Routine, RoutineRun, Skill
from .. import agents as agent_svc
from .. import files as file_svc
from .. import antigravity
from ..claude import models as claude_models
from .. import reminders as reminder_svc
from .. import routines as routine_svc
from .. import trackers as tracker_svc
from .. import skills as skill_svc
from ..claude import prompts
from ..errors import Invalid, NotFound
from ..code import approvals, commit_msg, git, github, projects as code_projects, sandbox
from ..memory import store as memory
from . import browser_tools, chats_tools, device_tools, info_tools, kalender_tools, kontext_tools, music_tools, server_tools, speaker_tools, tasks_tools, voice_tools, web_tools, wiki_tools
from .identity import Identity, get

log = logging.getLogger("ida.mcp")
E = {"type": "string"}
ALL, MAIN, MAIN_LIVE, CODE, VOICE = "all", "main", "main_live", "code", "voice"  # voice: main agent + the voice agent (Stella)


def _spec(ids: list[str]) -> list[tuple[str, str, str, dict]]:
    s = get_settings()
    to = {"type": "string", "description": "Empfänger: user (der Nutzer) oder eine Agent-ID: " + ", ".join(ids)}
    model = {"type": "string", "enum": claude_models.ids() + antigravity.cached_models(),
             "description": "Claude-Modelle laufen auf Claude-Accounts, agy:… auf Antigravity-Accounts"}
    agent_enum = {"type": "string", "enum": ids, "description": "Besitzer-Agent der Routine"}
    on_home = {"type": "boolean", "description": "Im Tagesplan auf der Startseite zeigen? Nur, was der Nutzer dort sehen will (Termine/Aufgaben für ihn) – "
               "Hintergrund-Checks nicht. Standard: Routinen nein, Erinnerungen ja"}
    routine_fields = {"name": E, "prompt": {**E, "description": "Vollständige Aufgabe, die bei jedem Lauf ausgeführt wird (muss allein verständlich sein)"},
                      "interval_min": {"type": "integer", "minimum": 1, "description": "Intervall in Minuten (statt times)"},
                      "times": {"type": "array", "items": E, "description": f"Feste Uhrzeiten HH:MM ({get_settings().timezone}), z. B. [\"07:00\"] – statt interval_min"},
                      "days": {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 6}, "description": "Wochentage zu times: 0=Mo … 6=So, leer = täglich"},
                      "on_demand": {"type": "boolean", "description": "true = ohne Zeitplan: läuft nur, wenn sie per routine_run_now (oder vom Nutzer) gestartet wird – z. B. als fester Ablauf, den du bei Bedarf auslöst"},
                      "model": model,
                      "memory_enabled": {"type": "boolean"}, "fallback": {"type": "boolean"}, "show_on_home": on_home,
                      "trigger": {"type": ["object", "null"], "description": "Nur mit IDA Info: startet die Routine sofort bei einem Wechsel am Handy (statt Zeitplan). "
                                  "{\"type\": \"info\", \"event\": \"zone_enter|zone_leave|activity|charging_on|charging_off|battery_below|any\", "
                                  "\"zone\": \"Bereichsname\", \"activity\": \"auto|fahrrad|gehen|laufen|still|schlafen\", \"from_activity\": \"\", "
                                  "\"in_zone\": \"nur wenn in diesem Bereich\", \"below\": 20, \"cooldown_sec\": 600}. Beispiel „zuhause angekommen“: "
                                  "event zone_enter, zone Zuhause. null entfernt einen Info-Auslöser."}}
    when = {**E, "description": f"Zeitpunkt JJJJ-MM-TTTHH:MM in Ortszeit ({s.timezone}), z. B. 2026-10-26T09:00 – rechne „morgen“, „Freitag“ usw. mit der aktuellen Uhrzeit um"}
    reminder_fields = {"text": {**E, "description": "Worum es geht – bei kind=remind steht genau das in der Benachrichtigung, bei task ist es die Aufgabe (muss allein verständlich sein)"},
                       "when": when,
                       "kind": {"type": "string", "enum": ["remind", "task"], "description": "remind = nur erinnern (Benachrichtigung, keine KI); task = der Agent erledigt es zu dem Zeitpunkt"},
                       "agent_id": {**agent_enum, "description": "wer es erledigt (nur bei task wichtig)"}, "show_on_home": on_home}
    slot = {"type": "object", "properties": {"label": {**E, "description": "z. B. Morgens"}, "time": {**E, "description": f"HH:MM ({s.timezone}) – bis dahin abhaken, sonst wird nachgehakt; weglassen = nur abhaken"},
                                             "key": {**E, "description": "nur beim Ändern: Schlüssel eines vorhandenen Fensters (behält die Haken)"}}}
    tracker_fields = {"name": E, "note": {**E, "description": "kurze Notiz, z. B. Dosis"},
                      "slots": {"type": "array", "items": slot, "description": "Zeitfenster pro Tag, je einmal abzuhaken – z. B. [{\"label\":\"Morgens\",\"time\":\"08:00\"},{\"label\":\"Abends\",\"time\":\"20:00\"}]; Standard: einmal täglich ohne Uhrzeit"},
                      "days": {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 6}, "description": "Wochentage 0=Mo … 6=So, leer = täglich"},
                      "on_missed": {"type": "string", "enum": list(tracker_svc.ACTIONS), "description": "Ist ein Fenster zu seiner Uhrzeit noch offen: none = nichts, notify = Benachrichtigung an den Nutzer (ohne KI), routine = routine_id starten (je Fenster höchstens einmal am Tag)"},
                      "routine_id": {**E, "description": "Routine für on_missed=routine – am besten eine mit on_demand=true (sonst läuft sie zusätzlich nach ihrem Zeitplan)"},
                      "show_on_home": {"type": "boolean", "description": "im Tagesplan auf der Startseite zeigen (Standard ja)"},
                      "duration_s": {"type": "integer", "minimum": 0, "maximum": 7200, "description": "Wie lange es dauert, in Sekunden (z. B. 180 = 3 Minuten Zähne putzen). Dann läuft beim Abhaken per NFC-Link oder Timer-Knopf erst ein Countdown, danach wird abgehakt. 0 = ohne Timer"},
                      "next_id": {**E, "description": "Ablauf: id des Trackers, der direkt danach kommt (z. B. Zähne putzen → Gesicht waschen). Nach dem Abhaken zeigt die Seite ihn sofort an: mit Dauer startet sein Timer, sonst fragt sie „Erledigt?“. Leer = kein Nachfolger"}}
    mem_scope = {"type": "string", "description": "own = dein eigenes, shared = gemeinsames Gedächtnis; der Haupt-Agent zusätzlich eine Agent-ID (fremdes Gedächtnis!)"}
    mem_type = {"type": "string", "enum": ["fact", "preference", "rule", "event"]}
    mem_exp = {"type": "integer", "minimum": 0, "maximum": 3650, "description": "nur so viele Tage gültig (0 = immer)"}
    obj = lambda props, req=(): {"type": "object", "properties": props, **({"required": list(req)} if req else {})}  # noqa: E731
    tools = [
        (ALL, "agent_list", "Listet alle Agenten mit Aufgabe und Modell.", obj({})),
        (CODE, "sandbox_ausfuehren", "Führt einen Shell-Befehl in der Sandbox dieses Threads aus: ein eigener Linux-Container mit Root, Node, Python, git und Internet, "
                                     "2 GB RAM. Nutze sie für Tests, zum Ausprobieren und zum Installieren von Paketen (apt, npm, pip), statt das im Projektordner zu tun. "
                                     "Arbeitsordner /workspace enthält eine Kopie des Projekts ohne .git und .env; Änderungen dort landen nicht im echten Projekt. "
                                     "Zustand und Installationen bleiben erhalten. Nach 15 Minuten ohne Befehl stoppt alles, was darin läuft.",
         obj({"befehl": E, "timeout_s": {"type": "integer", "description": "Abbruch nach so vielen Sekunden, höchstens 600, Standard 120"},
              "projekt_kopieren": {"type": "boolean", "description": "Vorher den aktuellen Stand des Projekts nach /workspace kopieren (Standard ja)"}}, ("befehl",))),
        (CODE, "sandbox_mehr_ram", "Fragt den Nutzer nach mehr RAM für die Sandbox. Nur nutzen, wenn 2 GB wirklich nicht reichen. Der Nutzer muss bestätigen; es gilt bis zum nächsten Stopp der Sandbox.",
         obj({"gb": {"type": "integer", "description": "Gewünschter RAM in GB, 3 bis 6"}, "grund": E}, ("gb", "grund"))),
        (CODE, "sandbox_status", "Zeigt, ob die Sandbox dieses Threads läuft, wie viel RAM sie hat und wann sie stoppt.", obj({}, ())),
        (CODE, "sandbox_stoppen", "Stoppt die Sandbox dieses Threads samt allem, was darin läuft. Ihre Dateien bleiben.", obj({}, ())),
        (ALL, "chat_zeigen", "Zeigt dem Nutzer direkt hier im Chat eine Datei, ein Bild oder eine HTML-Vorschau. Nutze das immer, wenn etwas gezeigt statt "
                             "beschrieben werden soll, z. B. Designs, Grafiken, Berichte. Mehrere Versionen: je Version ein Aufruf. HTML und SVG erscheinen als "
                             "Live-Vorschau in einem isolierten Rahmen: Schreib eine vollständige Datei mit CSS, JS und Bildern inline. Gib genau eins an: inhalt, base64 oder pfad.",
         obj({"titel": {"type": "string", "description": "Überschrift über der Vorschau, z. B. Version 1: Hell und ruhig"},
              "name": {"type": "string", "description": "Dateiname mit Endung, z. B. design-1.html; bei pfad optional"},
              "inhalt": {"type": "string", "description": "Text, HTML oder SVG der Datei"},
              "base64": {"type": "string", "description": "Binärdaten als Base64, z. B. ein Bild"},
              "pfad": {"type": "string", "description": "Vorhandene Datei: im Code-Thread im Projektordner, sonst in deinem Arbeitsordner"}}, ())),
        (ALL, "agent_send", "Schickt eine Nachricht an einen Agenten. Nur senden, was nötig ist; priority=high nur für Wichtiges.", obj({"to": to, "text": E, "priority": {"type": "string", "enum": ["normal", "high"]}}, ("to", "text"))),
        (ALL, "agent_delegate", "Gibt einem Agenten eine Aufgabe. Sein Ergebnis kommt automatisch als Nachricht zurück (asynchron).", obj({"to": to, "task": E}, ("to", "task"))),
        (ALL, "notify_user", "Benachrichtigung an den Nutzer (erscheint in der App unter Infos/Nachrichten). Nur für Wichtiges, kein Spam.", obj({"text": E, "title": {**E, "description": "kurze Überschrift"}, "priority": {"type": "string", "enum": ["normal", "high"]}}, ("text",))),
        (ALL, "inbox_read", "Liest deine ungelesenen Nachrichten und markiert sie als gelesen.", obj({})),
        (ALL, "notes_get", "Liest deine Notizen (Arbeitszettel zwischen Läufen).", obj({})),
        (ALL, "notes_set", "Ersetzt deine Notizen (max. 4000 Zeichen).", obj({"text": E}, ("text",))),
        (ALL, "reminder_create", "Für alles, was EINMAL passieren soll: „erinnere mich morgen um 9 an …“ (kind=remind) oder „mach das am Freitag um 8“ (kind=task). Feuert genau einmal, keine Routine.", obj(reminder_fields, ("text", "when"))),
        (ALL, "reminder_list", "Listet offene und kürzlich erledigte Erinnerungen.", obj({})),
        (ALL, "reminder_update", "Ändert eine Erinnerung (Text, Zeitpunkt, Art).", obj({"id": E, **reminder_fields}, ("id",))),
        (ALL, "reminder_delete", "Löscht eine Erinnerung.", obj({"id": E}, ("id",))),
        (ALL, "tracker_list", "Listet alle Tracker (täglich abzuhakende Dinge wie „Tablette morgens + abends“) mit dem Stand von heute je Zeitfenster und der Serie.", obj({})),
        (ALL, "tracker_create", "Legt einen Tracker an: etwas, das der Nutzer regelmäßig abhakt (Tablette, Vitamine, Pflanzen gießen …), optional mit Nachhaken, wenn es zur Uhrzeit nicht abgehakt ist. Mehrere Schritte nacheinander (Ablauf) = je ein Tracker, verkettet mit next_id.", obj(tracker_fields, ("name",))),
        (ALL, "tracker_update", "Ändert einen Tracker (Name, Zeitfenster, Tage, Nachhaken, Routine, Ablauf: next_id = nächster Schritt, leer = Ablauf endet hier).", obj({"id": E, **tracker_fields, "enabled": {"type": "boolean"}}, ("id",))),
        (MAIN, "tracker_delete", "Löscht einen Tracker samt Verlauf.", obj({"id": E}, ("id",))),
        (ALL, "tracker_check", "Hakt ein Zeitfenster eines Trackers ab (z. B. wenn der Nutzer sagt „hab die Tablette genommen“) – oder mit undo=true wieder zurück. Ohne slot: das Fenster, das zur Uhrzeit passt (z. B. abends das Abend-Fenster; bei Fenstern ohne Uhrzeit das nächste offene).", obj({"id": E, "slot": {**E, "description": "Schlüssel, Name (Morgens) oder Uhrzeit des Fensters"}, "day": {**E, "description": "JJJJ-MM-TT oder gestern; Standard heute"}, "undo": {"type": "boolean"}}, ("id",))),
        (ALL, "tracker_history", "Verlauf eines Trackers: je Tag, welche Fenster abgehakt wurden.", obj({"id": E, "days": {"type": "integer", "minimum": 1, "maximum": 90}}, ("id",))),
        (ALL, "routine_list", "Listet alle Routinen mit Besitzer, Zeitplan/Auslöser und letztem Ergebnis.", obj({})),
        (ALL, "routine_create", "Legt eine Routine an – nur für Dinge, die sich WIEDERHOLEN (Intervall, feste Uhrzeiten, Auslöser oder auf Abruf). Einmaliges -> reminder_create. Sub-Agenten nur für sich selbst.", obj({**routine_fields, "agent_id": agent_enum}, ("name", "prompt"))),
        (ALL, "routine_update", "Ändert eine Routine (Sub-Agenten nur eigene; Zuteilen nur der Haupt-Agent).", obj({"id": E, **routine_fields, "enabled": {"type": "boolean"}, "agent_id": agent_enum}, ("id",))),
        (MAIN, "routine_delete", "Löscht eine Routine.", obj({"id": E}, ("id",))),
        (ALL, "routine_run_now", "Führt eine Routine sofort aus (Sub-Agenten nur eigene). So startest du auch Routinen „nur auf Abruf“. Optional info: zusätzlicher Hinweis für diesen Lauf.", obj({"id": E, "info": E}, ("id",))),
        (ALL, "chat_search", "Durchsucht alle Chats (auch die der anderen Agenten und die Threads im Code-Bereich) nach Wörtern – um Zusammenhang aus früheren Gesprächen zu finden. Ohne query: die neuesten Chats.", obj({"query": {**E, "description": "Suchwörter; alle müssen vorkommen"}, "agent_id": {**E, "description": "nur Chats dieses Agenten (optional): " + ", ".join(ids)}, "bereich": {"type": "string", "enum": ["alle", "chat", "code"], "description": "chat = normale Chats, code = Threads der Code-Projekte, Standard alle"}, "project_id": {**E, "description": "nur Threads dieses Code-Projekts (id aus code_projects)"}, "limit": {"type": "integer", "minimum": 1, "maximum": 30}})),
        (ALL, "chat_read", "Liest die Nachrichten eines Chats (id aus chat_search), neueste zuletzt. Mit offset ältere Teile nachladen.", obj({"chat_id": E, "limit": {"type": "integer", "minimum": 1, "maximum": 100}, "offset": {"type": "integer", "minimum": 0, "description": "so viele der neuesten Nachrichten überspringen"}}, ("chat_id",))),
        (MAIN, "code_projects", "Listet die Projekte im Code-Bereich (Repos, an denen der Nutzer mit dir programmiert) mit ihren Threads (neueste zuerst). Threads liest du mit chat_read(chat_id).", obj({"project_id": {**E, "description": "nur dieses Projekt, mit allen Threads"}})),
        (CODE, "code_approve", "Interne Freigabe-Abfrage des Code-Bereichs (wird von Claude Code selbst aufgerufen).", obj({"tool_name": E, "input": {"type": "object"}, "tool_use_id": E}, ("tool_name",))),
        (CODE, "code_commit", "Committet die aktuellen Änderungen dieses Code-Projekts. Ohne message: ein kleines Modell schreibt die Commit-Nachricht nur aus dem Diff (kein Chat-Kontext, spart Tokens). Mit push=true danach pushen. Nur nutzen, wenn der Nutzer committen (bzw. pushen) möchte – nicht git commit in der Shell.",
         obj({"message": {**E, "description": "Commit-Nachricht; weglassen = automatisch aus dem Diff"}, "push": {"type": "boolean", "description": "nach dem Commit pushen (Standard false)"}, "model": {**E, "description": "optional: Modell nur für die automatische Nachricht (sonst das günstige Standardmodell)"}})),
        (ALL, "skill_list", "Listet alle Skills.", obj({})),
        (ALL, "skill_get", "Lädt die Anleitung eines Skills.", obj({"id": E}, ("id",))),
        (MAIN_LIVE, "skill_create", "Legt einen Skill an (Anleitung, die Agenten bei passenden Aufgaben befolgen; der Nutzer aktiviert ihn mit /id).", obj({"name": E, "description": E, "body": E, "agents": {"type": "array", "items": E}}, ("name", "body"))),
        (MAIN_LIVE, "skill_update", "Ändert einen Skill.", obj({"id": E, "name": E, "description": E, "body": E, "enabled": {"type": "boolean"}, "agents": {"type": "array", "items": E}}, ("id",))),
        (MAIN_LIVE, "skill_delete", "Löscht einen Skill.", obj({"id": E}, ("id",))),
        (MAIN_LIVE, "agent_create", "Legt einen Agenten an (ohne Tool-Zugriff; den gibt der Nutzer in den Einstellungen).", obj({"name": E, "description": E, "role": {**E, "description": "Aufgabe als Prompt"}, "personality": E, "instructions": E, "model": model, "palette": {"type": "string", "enum": list(agent_svc.PALETTES)}}, ("name", "role"))),
        (MAIN_LIVE, "agent_update", "Ändert einen Agenten.", obj({"id": E, "name": E, "description": E, "role": E, "personality": E, "instructions": E, "model": model, "enabled": {"type": "boolean"}, "memory_enabled": {"type": "boolean"}, "fallback": {"type": "boolean"}}, ("id",))),
        (MAIN_LIVE, "agent_delete", "Löscht einen Agenten; seine Routinen gehen pausiert an dich.", obj({"id": E}, ("id",))),
        (ALL, "memory_save", "Merkt sich dauerhaft etwas (ein Fakt pro Eintrag). Ähnliches wird aktualisiert statt doppelt angelegt.", obj({"text": E, "scope": mem_scope, "type": mem_type, "pinned": {"type": "boolean"}, "voice": {"type": "boolean", "description": "true = gehört zu Voice: wichtig für Gespräche (Telefon/Live), kommt dort immer zuerst in den Kontext"}, "importance": {"type": "integer", "minimum": 1, "maximum": 5}, "expiresInDays": mem_exp}, ("text",))),
        (ALL, "memory_search", "Durchsucht das Gedächtnis (eigenes + gemeinsames; ohne query die wichtigsten/neuesten).", obj({"query": E, "scope": mem_scope, "limit": {"type": "integer", "minimum": 1, "maximum": 30}})),
        (ALL, "memory_update", "Ändert einen Gedächtnis-Eintrag (id aus memory_search/Prompt).", obj({"id": E, "scope": mem_scope, "text": E, "type": mem_type, "pinned": {"type": "boolean"}, "voice": {"type": "boolean", "description": "true = gehört zu Voice: wichtig für Gespräche (Telefon/Live), kommt dort immer zuerst in den Kontext"}, "importance": {"type": "integer", "minimum": 1, "maximum": 5}, "expiresInDays": mem_exp}, ("id",))),
        (ALL, "memory_delete", "Löscht einen veralteten oder falschen Eintrag.", obj({"id": E, "scope": mem_scope}, ("id",))),
    ]
    if kalender_tools.enabled():  # Kalender-Dienst eingerichtet (KALENDER_URL): Ida bedient ihn direkt
        tools += kalender_tools.spec()
    tools += web_tools.spec()  # Internet: web_lesen immer, web_suchen mit GEMINI_API_KEY
    if browser_tools.enabled():  # Cloudflare-Token da: echter Browser zum Ansehen, Bedienen und Testen von Webseiten
        tools += browser_tools.spec()
    if tasks_tools.enabled():  # Tasks-Dienst eingerichtet (TASKS_URL): Aufgaben-App
        tools += tasks_tools.spec()
    tools += kontext_tools.spec()  # Kontext-Links (/k/…): Chats, die alles zu einem Thema (z. B. einem Termin) wissen
    if chats_tools.enabled():  # IDA Chats eingerichtet (CHATS_URL): Ida liest Simons Chats (zusammengeführt, mit App je Nachricht), Senden nur mit Ja
        tools += chats_tools.spec()
    if wiki_tools.enabled():  # Wiki-Dienst eingerichtet (WIKI_URL): Gedächtnis, Suche, Privat-Freigaben
        tools += wiki_tools.spec()
    if server_tools.enabled():  # Dashboard eingerichtet (DASHBOARD_URL): Code-Threads bedienen den Server-Stack ihres Projekts
        tools += server_tools.spec()
    if device_tools.enabled():  # IDA Health eingerichtet (HEALTH_URL): Geräte mit ida-connect – Ida und Code-Threads (nur Geräte des Projekts)
        tools += device_tools.spec()
    if info_tools.enabled():  # IDA Info eingerichtet (INFO_URL): Simons Handy – Ort, Aktivität, Zeitleiste, Bereiche (Ida und Stella)
        tools += info_tools.spec()
    if speaker_tools.enabled() and info_tools.enabled():  # Lautsprecher-Server (SPEAKER_URL) und Handy-Standort (IDA Info): IDA meldet sich im Raum
        tools += speaker_tools.spec()
    if voice_tools.enabled():  # Voice-Dienst eingerichtet (VOICE_URL): Stella telefoniert
        tools += [(VOICE, n, d, schema) for n, d, schema in voice_tools.spec()]
    # Spotify: Ida und Stella; am Lautsprecher gehen Pause/Weiter/Lautstärke auch ohne Spotify-Anmeldung
    tools += [(VOICE, n, d, schema) for n, d, schema in music_tools.spec()]
    return tools


def _allowed(who: str, name: str, me: Identity) -> bool:
    if name.startswith("memory_") and not me.memory:
        return False
    if name == "chat_zeigen":
        return bool(me.chat_id)  # nur dort gibt es einen Chat zum Zeigen, nicht im Telefonat oder in Hintergrundläufen
    if who == CODE:
        return me.code and bool(me.chat_id)
    if who == chats_tools.SEND:  # Ida im Gespräch mit Simon; in Routinen/geplanten Aufgaben jeder Agent (der Auftrag ist Simons Ja)
        return (me.is_main and me.interactive and not me.code) or (not me.interactive and not me.code)
    if who == info_tools.INFO:
        return info_tools.allowed(me)
    if who == speaker_tools.SPEAKER:
        return speaker_tools.allowed(me)
    if who == device_tools.DEVICES:
        return (me.code and bool(me.chat_id)) or (me.is_main and not me.code)
    if who == VOICE:
        return me.is_main or me.agent_id == get_settings().voice_agent
    if who == ALL:
        return True
    if who == MAIN:
        return me.is_main
    return me.is_main and me.interactive


async def _ids(db: AsyncSession) -> list[str]:
    return list((await db.scalars(select(Agent.id).order_by(Agent.position))).all())


def _routine_view(r: Routine, last: RoutineRun | None) -> dict:
    t = r.trigger
    return {"id": r.id, "name": r.name, "besitzer": r.agent_id, "aufgabe": r.prompt[:300], "enabled": r.enabled, "show_on_home": r.show_on_home,
            "zeitplan": routine_svc.when_text(r), "naechsterLauf": r.next_run.isoformat() if r.next_run else None,
            "model": r.model, "letzterLauf": r.last_run.isoformat() if r.last_run else None,
            "letztesErgebnis": (last.text[:300] if last else None)}


def _snippet(text: str, words: list[str], width: int = 220) -> str:
    low = text.lower()
    pos = min((low.find(w) for w in words if low.find(w) >= 0), default=0)
    start = max(0, pos - width // 3)
    return ("…" if start else "") + text[start:start + width].replace("\n", " ") + ("…" if start + width < len(text) else "")


async def _where(db: AsyncSession, c: Chat, names: dict) -> dict:
    """Where a chat lives: normal chat or thread of a code project."""
    if c.kind != "code":
        return {}
    if c.project_id not in names:
        p = await db.get(CodeProject, c.project_id) if c.project_id else None
        names[c.project_id] = p.name if p else "?"
    return {"bereich": "code", "projekt": names[c.project_id], "project_id": c.project_id}


def _scope(q, agent_id: str | None, area: str | None, project_id: str | None):
    if agent_id:
        q = q.where(Chat.agent_id == agent_id)
    if area in ("chat", "code"):
        q = q.where(Chat.kind == area)
    if project_id:
        q = q.where(Chat.project_id == project_id)
    return q


async def _chat_search(db: AsyncSession, query: str, agent_id: str | None, limit: int, labels: dict,
                       area: str | None = None, project_id: str | None = None) -> dict:
    limit = max(1, min(limit, 30))
    words = [w.lower() for w in query.split() if w.strip()][:8]
    names: dict = {}
    if not words:  # newest chats
        rows = (await db.scalars(_scope(select(Chat).order_by(Chat.updated_at.desc()).limit(limit), agent_id, area, project_id))).all()
        return {"chats": [{"chat_id": c.id, "titel": c.title, "agent": labels.get(c.agent_id, c.agent_id), "zuletzt": c.updated_at.isoformat(),
                           **await _where(db, c, names)} for c in rows]}
    q = (select(ChatMessage, Chat).join(Chat, Chat.id == ChatMessage.chat_id)
         .where(*[or_(func.lower(ChatMessage.text).contains(w), func.lower(Chat.title).contains(w)) for w in words])
         .where(ChatMessage.role.in_(("user", "assistant")))
         .order_by(ChatMessage.at.desc()).limit(limit * 3))
    hits, per_chat = [], {}
    for m, c in (await db.execute(_scope(q, agent_id, area, project_id))).all():
        if per_chat.get(c.id, 0) >= 3 or len(hits) >= limit:
            continue
        per_chat[c.id] = per_chat.get(c.id, 0) + 1
        hits.append({"chat_id": c.id, "titel": c.title, "agent": labels.get(c.agent_id, c.agent_id), "zeit": m.at.isoformat(),
                     "von": "Nutzer" if m.role == "user" else labels.get(c.agent_id, c.agent_id), "ausschnitt": _snippet(m.text, words),
                     **await _where(db, c, names)})
    return {"treffer": hits, "hinweis": "Mit chat_read(chat_id) den ganzen Zusammenhang lesen." if hits else "Nichts gefunden."}


async def _code_projects(db: AsyncSession, project_id: str | None) -> dict:
    q = select(CodeProject).order_by(CodeProject.updated_at.desc())
    if project_id:
        q = q.where(CodeProject.id == project_id)
    out = []
    for p in (await db.scalars(q)).all():
        threads = (await db.scalars(select(Chat).where(Chat.project_id == p.id).order_by(Chat.updated_at.desc()).limit(100 if project_id else 10))).all()
        out.append({"id": p.id, "name": p.name, "repo": p.repo_url, "branch": p.default_branch, "status": p.status,
                    "threads": [{"chat_id": c.id, "titel": c.title, "zuletzt": c.updated_at.isoformat()} for c in threads]})
    if project_id and not out:
        raise NotFound("Projekt nicht gefunden")
    return {"projekte": out, "hinweis": "Threads mit chat_read(chat_id) lesen, mit chat_search(bereich=\"code\") durchsuchen." if out else "Noch keine Code-Projekte."}


async def _code_commit(db: AsyncSession, me: Identity, a: dict) -> dict:
    """Commit (+ optional push) in the code thread's project. Auto-message from diff only."""
    chat = await db.get(Chat, me.chat_id) if me.chat_id else None
    if not chat or chat.kind != "code" or not chat.project_id:
        raise Invalid("code_commit nur in einem Code-Thread")
    p, d = await code_projects.ready(db, chat.project_id)
    message = str(a.get("message") or "").strip()
    used_model = None
    if not message:
        sug = await commit_msg.suggest(db, d, model=(str(a["model"]).strip() if a.get("model") else None))
        message, used_model = sug["message"], sug["model"]
    env = git.auth_env(await github.account(db))
    out = await git.commit(d, message, env)
    pushed = None
    if a.get("push"):
        await github.need_token(db)
        pushed = (await git.push(d, env))["branch"]
    return {"ok": True, "sha": out["sha"], "files": out["files"], "message": message,
            **({"model": used_model} if used_model else {}),
            **({"pushed": pushed} if pushed else {}),
            "projekt": p.name}


async def _chat_read(db: AsyncSession, chat_id: str, limit: int, offset: int, labels: dict) -> dict:
    c = await db.get(Chat, chat_id)
    if not c:
        raise NotFound("Chat nicht gefunden")
    limit, offset = max(1, min(limit, 100)), max(0, offset)
    total = await db.scalar(select(func.count()).select_from(ChatMessage).where(ChatMessage.chat_id == chat_id))
    rows = (await db.scalars(select(ChatMessage).where(ChatMessage.chat_id == chat_id)
                             .order_by(ChatMessage.at.desc()).offset(offset).limit(limit))).all()
    who = labels.get(c.agent_id, c.agent_id)
    msgs = []
    for m in reversed(rows):
        tools = [p.get("name") for p in (m.parts or []) if p.get("t") == "tool"]
        msgs.append({"zeit": m.at.isoformat(), "von": "Nutzer" if m.role == "user" else who if m.role == "assistant" else m.role,
                     "text": m.text[:3000] + ("…" if len(m.text) > 3000 else ""), **({"tools": tools} if tools else {})})
    return {"chat_id": c.id, "titel": c.title, "agent": who, **await _where(db, c, {}), "nachrichten_gesamt": total,
            "gezeigt": f"{offset + 1}–{offset + len(rows)} von den neuesten", "nachrichten": msgs,
            **({"aelter": f"offset={offset + limit} für ältere"} if offset + limit < (total or 0) else {})}


async def _show(db: AsyncSession, me: Identity, a: dict) -> dict:
    """chat_zeigen: saves the file to this chat; the chat page draws it from the tool's result."""
    given = [k for k in ("inhalt", "base64", "pfad") if a.get(k)]
    if len(given) != 1:
        raise Invalid("Gib genau eins an: inhalt, base64 oder pfad")
    name = str(a.get("name") or "").strip()
    if given[0] == "inhalt":
        data = str(a["inhalt"]).encode("utf-8")
    elif given[0] == "base64":
        try:
            data = base64.b64decode(str(a["base64"]).split(",")[-1], validate=True)
        except ValueError as e:
            raise Invalid("base64 ist nicht lesbar") from e
    else:
        chat = await db.get(Chat, me.chat_id)
        project = await db.get(CodeProject, chat.project_id) if chat and chat.project_id else None
        root = (code_projects.path_of(project) if project else get_settings().sandbox_dir / "work").resolve()
        raw = Path(str(a["pfad"]))
        target = code_projects.resolve_file(root, str(raw.relative_to(root)) if raw.is_absolute() and raw.is_relative_to(root) else str(raw))
        if not target.is_file():
            raise NotFound(f"Datei {a['pfad']} gibt es nicht")
        if target.stat().st_size > file_svc.ANY_LIMIT:
            raise Invalid("Die Datei ist zu groß")
        data, name = target.read_bytes(), name or target.name
    f = await file_svc.save(db, name or "datei.txt", "", data, any_file=True)
    f.chat_id = me.chat_id
    return {"ok": True, "datei": {**file_svc.info(f), "titel": str(a.get("titel") or "")[:200], "vorschau": file_svc.previewable(f)},
            "hinweis": "Der Nutzer sieht das jetzt im Chat. Nicht nochmal beschreiben oder den Inhalt wiederholen."}


async def _call(db: AsyncSession, me: Identity, name: str, a: dict) -> dict:
    spec = {n: who for who, n, _, _ in _spec(await _ids(db))}
    if name not in spec or not _allowed(spec[name], name, me):
        return {"error": f"Keine Berechtigung oder unbekanntes Tool: {name}"}
    labels = await prompts.labels(db)
    if name.startswith("calendar_"):
        return await kalender_tools.call(db, me, name, a)
    if name.startswith(("wiki_", "board_")):
        return await wiki_tools.call(db, me, name, a)
    if name.startswith("tasks_"):
        return await tasks_tools.call(db, me, name, a)
    if name.startswith("chats_"):
        return await chats_tools.call(db, me, name, a)
    if name.startswith("info_"):
        return await info_tools.call(me, name, a)
    if name.startswith("kontext_"):
        return await kontext_tools.call(db, me, name, a)
    if name.startswith("web_"):
        return await web_tools.call(db, me, name, a)
    if name.startswith("stella_"):
        return await voice_tools.call(db, me, name, a)
    if name.startswith("musik_"):
        return await music_tools.call(db, me, name, a)
    if name.startswith("lautsprecher_"):
        return await speaker_tools.call(me, name, a)

    async def own_routine(rid: str) -> Routine:
        r = await db.get(Routine, rid)
        if not r:
            raise NotFound("Routine nicht gefunden")
        if not me.is_main and r.agent_id != me.agent_id:
            raise Invalid("Keine Berechtigung: nur eigene Routinen")
        return r

    if name == "agent_list":
        rows = (await db.scalars(select(Agent).order_by(Agent.position))).all()
        return {"ich": me.agent_id, "agents": [{"id": x.id, "name": x.name, "aufgabe": (x.description or x.role)[:200], "haupt": x.is_main,
                                                "model": x.model, "aktiv": x.enabled} for x in rows]}
    if name == "agent_send":
        m = await agent_svc.send(db, from_id=me.agent_id, to=a.get("to"), text=a.get("text"), priority=a.get("priority", "normal"), depth=me.depth + 1)
        return {"ok": True, "id": m.id, "an": m.to_id}
    if name == "agent_delegate":
        m = await agent_svc.send(db, from_id=me.agent_id, to=a.get("to"), text=a.get("task"), expect_reply=True, depth=me.depth + 1)
        return {"ok": True, "id": m.id, "an": m.to_id, "hinweis": "Das Ergebnis kommt als Nachricht in dein Postfach."}
    if name == "notify_user":
        m = await agent_svc.send(db, from_id=me.agent_id, to=USER, text=a.get("text"), title=a.get("title", ""), priority=a.get("priority", "normal"), kind="notice", depth=me.depth + 1)
        return {"ok": True, "id": m.id}
    if name == "inbox_read":
        msgs = await agent_svc.unread(db, me.agent_id)
        await agent_svc.mark_read(db, [m.id for m in msgs])
        return {"nachrichten": [{"id": m.id, "von": labels.get(m.from_id, m.from_id), "vonId": m.from_id, "art": m.kind, "prioritaet": m.priority,
                                 "zeit": m.at.isoformat(), "text": m.text} for m in msgs]}
    if name == "notes_get":
        return {"notes": (await agent_svc.get(db, me.agent_id)).notes}
    if name == "notes_set":
        return {"ok": True, "notes": await agent_svc.set_notes(db, me.agent_id, a.get("text", ""))}
    if name == "routine_list":
        out = []
        for r in (await db.scalars(select(Routine).order_by(Routine.created_at))).all():
            last = await db.scalar(select(RoutineRun).where(RoutineRun.routine_id == r.id).order_by(RoutineRun.at.desc()).limit(1))
            out.append(_routine_view(r, last))
        return {"routinen": out}
    if name == "routine_create":
        fields = {k: v for k, v in a.items() if k != "trigger"}
        trig = a.get("trigger") if isinstance(a.get("trigger"), dict) and a["trigger"].get("type") == "info" else None
        if trig:  # Info-Auslöser darf auch der Agent setzen (ruft keine fremden Tools auf); andere nur der Nutzer
            fields["trigger"] = trig
        if not me.is_main:
            if fields.get("agent_id") not in (None, me.agent_id):
                raise Invalid("Keine Berechtigung: Sub-Agenten legen Routinen nur für sich selbst an")
            fields["agent_id"] = me.agent_id
        else:
            fields.setdefault("agent_id", me.agent_id)
        r = await routine_svc.create(db, fields, allow_trigger=bool(trig))
        return {"ok": True, "id": r.id, "zeitplan": routine_svc.when_text(r)}
    if name == "routine_update":
        r = await own_routine(str(a.get("id")))
        fields = {k: v for k, v in a.items() if k not in ("id", "trigger")}
        if not me.is_main and fields.get("agent_id") not in (None, me.agent_id):
            raise Invalid("Keine Berechtigung: Zuteilen darf nur der Haupt-Agent")
        allow = False
        if "trigger" in a:
            t = a["trigger"]
            is_info = isinstance(t, dict) and t.get("type") == "info"
            if is_info or (t is None and (r.trigger or {}).get("type") == "info"):
                if (r.trigger or {}).get("type") not in (None, "info"):
                    raise Invalid("Diese Routine hat einen Auslöser, den nur der Nutzer ändern kann")
                fields["trigger"], allow = t, True
        await routine_svc.update(db, r.id, fields, allow_trigger=allow)
        return {"ok": True}
    if name == "routine_delete":
        await routine_svc.remove(db, str(a.get("id")))
        return {"ok": True}
    if name == "routine_run_now":
        r = await own_routine(str(a.get("id")))
        info = str(a.get("info") or "").strip()
        routine_svc.enqueue(r.id, "manual", f"Gestartet von {me.agent_id}." + (f" Hinweis dazu: {info}" if info else ""))
        return {"ok": True, "hinweis": "In die Warteschlange gestellt."}
    if name == "reminder_create":
        f = {k: a.get(k) for k in ("text", "when", "kind", "agent_id", "show_on_home") if a.get(k) is not None}
        if not me.is_main:
            f["agent_id"] = me.agent_id
        f.setdefault("agent_id", me.agent_id)
        r = await reminder_svc.create(db, f, created_by=me.agent_id)
        return {"ok": True, "id": r.id, "wann": reminder_svc.when_text(r),
                "art": "nur Erinnerung (Benachrichtigung)" if r.kind == "remind" else "Aufgabe – wird dann ausgeführt"}
    if name == "reminder_list":
        return {"erinnerungen": [{"id": r.id, "text": r.text[:300], "art": r.kind, "wann": reminder_svc.when_text(r), "status": r.status,
                                  "agent": r.agent_id, "show_on_home": r.show_on_home, "ergebnis": r.result[:200] or None} for r in await reminder_svc.listing(db)][:50]}
    if name == "reminder_update":
        f = {k: a.get(k) for k in ("text", "when", "kind", "agent_id", "show_on_home") if a.get(k) is not None}
        if not me.is_main:
            f.pop("agent_id", None)
        r = await reminder_svc.update(db, str(a.get("id")), f)
        return {"ok": True, "wann": reminder_svc.when_text(r)}
    if name == "reminder_delete":
        await reminder_svc.remove(db, str(a.get("id")))
        return {"ok": True}
    if name.startswith("tracker_"):
        return await _tracker_call(db, me, name, a, labels)
    if name == "chat_search":
        return await _chat_search(db, str(a.get("query") or ""), a.get("agent_id"), int(a.get("limit") or 10), labels,
                                  a.get("bereich"), a.get("project_id"))
    if name == "code_projects":
        return await _code_projects(db, a.get("project_id"))
    if name == "code_commit":
        return await _code_commit(db, me, a)
    if name == "chat_zeigen":
        return await _show(db, me, a)
    if name == "chat_read":
        return await _chat_read(db, str(a.get("chat_id")), int(a.get("limit") or 30), int(a.get("offset") or 0), labels)
    if name == "skill_list":
        rows = (await db.scalars(select(Skill).order_by(Skill.name))).all()
        return {"skills": [{"id": s.id, "name": s.name, "beschreibung": s.description, "aktiv": s.enabled} for s in rows]}
    if name == "skill_get":
        s = await db.get(Skill, str(a.get("id")).lstrip("/"))
        if not s:
            raise NotFound("Skill nicht gefunden")
        return {"id": s.id, "name": s.name, "anleitung": s.body}
    if name == "skill_create":
        s = await skill_svc.create(db, {**a, "agents": a.get("agents") or [me.agent_id]})
        return {"ok": True, "id": s.id}
    if name == "skill_update":
        await skill_svc.update(db, str(a.get("id")), a)
        return {"ok": True}
    if name == "skill_delete":
        await skill_svc.remove(db, str(a.get("id")))
        return {"ok": True}
    if name == "agent_create":
        x = await agent_svc.create(db, a)
        return {"ok": True, "id": x.id, "hinweis": "Tool-Zugriff gibt der Nutzer unter Einstellungen → Agents."}
    if name == "agent_update":
        await agent_svc.update_agent(db, str(a.get("id")), {k: v for k, v in a.items() if k != "id"})
        return {"ok": True}
    if name == "agent_delete":
        await agent_svc.remove(db, str(a.get("id")))
        return {"ok": True}
    if name.startswith("memory_"):
        return await memory.call_tool(db, me.agent_id, me.is_main, name, a, labels)
    return {"error": f"Unbekanntes Tool {name}"}


def _tracker_view(t, st: dict, labels: dict) -> dict:
    today = st["today"]
    return {"id": t.id, "name": t.name, "notiz": t.note or None, "aktiv": t.enabled, "tage": t.days or "täglich",
            "nachhaken": t.on_missed, "routine": t.routine_id, "dauer_s": t.duration_s or None, "danach": t.next_id, "serie": st["streak"], "heuteFaellig": today["due"],
            "heute": [{"slot": x["key"], "name": x["label"], "uhrzeit": x["time"], "abgehakt": x["done"],
                       **({"von": "NFC-Tag/Link" if x["by"] == tracker_svc.LINK_BY else labels.get(x["by"], x["by"])} if x["done"] else {})} for x in today["slots"]]}


async def _tracker_call(db: AsyncSession, me: Identity, name: str, a: dict, labels: dict) -> dict:
    owner = None if me.is_main else me.agent_id  # sub-agents link only their own routines
    fields = {k: v for k, v in a.items() if k in ("name", "note", "slots", "days", "on_missed", "routine_id", "show_on_home", "enabled", "duration_s", "next_id")}
    if name == "tracker_list":
        rows = await tracker_svc.listing(db)
        st = await tracker_svc.overview(db, rows, 1)
        return {"heute": tracker_svc.local_today().isoformat(), "tracker": [_tracker_view(t, st[t.id], labels) for t in rows]}
    if name == "tracker_create":
        t = await tracker_svc.create(db, fields, created_by=me.agent_id, owner=owner)
        return {"ok": True, "id": t.id, "zeitfenster": [tracker_svc.slot_text(x) for x in t.slots], "nachhaken": t.on_missed}
    if name == "tracker_update":
        t = await tracker_svc.update(db, str(a.get("id")), fields, owner=owner)
        return {"ok": True, "zeitfenster": [{"slot": x["key"], "name": tracker_svc.slot_text(x)} for x in t.slots]}
    if name == "tracker_delete":
        await tracker_svc.remove(db, str(a.get("id")))
        return {"ok": True}
    if name == "tracker_check":
        res = await tracker_svc.check(db, str(a.get("id")), a.get("slot"), a.get("day"), by=me.agent_id, undo=bool(a.get("undo")))
        t = res["tracker"]
        st = (await tracker_svc.overview(db, [t], 1))[t.id]
        return {"ok": True, "abgehakt": res["checked"], "tag": res["day"], "fenster": tracker_svc.slot_text(res["slot"]),
                "stand": _tracker_view(t, st, labels)}
    if name == "tracker_history":
        t = await tracker_svc.get(db, str(a.get("id")))
        st = (await tracker_svc.overview(db, [t], max(1, min(int(a.get("days") or 14), 90))))[t.id]
        return {"id": t.id, "name": t.name, "serie": st["streak"],
                "tage": [{"tag": d["day"], "faellig": d["due"], "abgehakt": [x["label"] for x in d["slots"] if x["done"]], "von": d["total"]} for d in st["recent"]]}
    return {"error": f"Unbekanntes Tool {name}"}


async def handle(token: str, msg: dict) -> dict | None | bool:
    """JSON-RPC in, response out. None = notification (202), False = unknown token (404)."""
    me = get(token)
    if not me:
        return False
    if msg.get("id") is None:
        return None
    reply = lambda result: {"jsonrpc": "2.0", "id": msg["id"], "result": result}  # noqa: E731
    method = msg.get("method")
    if method == "initialize":
        return reply({"protocolVersion": (msg.get("params") or {}).get("protocolVersion", "2025-03-26"),
                      "capabilities": {"tools": {}}, "serverInfo": {"name": "ida", "version": "1"}})
    if method == "ping":
        return reply({})
    if method == "tools/list":
        await device_tools.load()
        async with session_scope() as db:
            ids = await _ids(db)
        return reply({"tools": [{"name": n, "description": d, "inputSchema": schema} for who, n, d, schema in _spec(ids) if _allowed(who, n, me)]})
    if method == "tools/call":
        p = msg.get("params") or {}
        if p.get("name") == "code_approve":  # waits for the user – without holding a database session meanwhile
            return reply(await _approve(me, p.get("arguments") or {}))
        if str(p.get("name") or "").startswith("server_"):  # wartet ggf. auf Freigabe/Update – ohne Datenbank-Sitzung
            pname = str(p.get("name"))
            try:
                if not server_tools.enabled() or not _allowed(CODE, pname, me):
                    raise Invalid("server_* gibt es nur in Code-Threads mit eingerichtetem Dashboard")
                out = await server_tools.call(me, pname, p.get("arguments") or {})
            except (Invalid, NotFound) as e:
                out = {"error": str(e)}
            return reply({"content": [{"type": "text", "text": json.dumps(out, ensure_ascii=False, default=str)}], "isError": bool(out.get("error"))})
        if str(p.get("name") or "").startswith("geraet"):  # Geräte über IDA Health: wartet ggf. auf Freigabe/Update – ohne Datenbank-Sitzung
            pname = str(p.get("name"))
            try:
                if not device_tools.enabled() or not _allowed(device_tools.DEVICES, pname, me):
                    raise Invalid("geraet_* gibt es nur für Ida und in Code-Threads (IDA Health eingerichtet)")
                out = await device_tools.call(me, pname, p.get("arguments") or {})
            except (Invalid, NotFound) as e:
                out = {"error": str(e)}
            return reply({"content": [{"type": "text", "text": json.dumps(out, ensure_ascii=False, default=str)}], "isError": bool(out.get("error"))})
        if str(p.get("name") or "").startswith("sandbox_"):  # dauert, auch hier keine Datenbank-Sitzung dabei
            try:
                out = await _sandbox(me, p["name"], p.get("arguments") or {})
            except (Invalid, NotFound) as e:
                out = {"error": str(e)}
            return reply({"content": [{"type": "text", "text": json.dumps(out, ensure_ascii=False, default=str)}], "isError": bool(out.get("error"))})
        if str(p.get("name") or "").startswith("browser_"):  # dauert, ohne Datenbank-Sitzung; das Ergebnis kann Bilder enthalten
            try:
                return reply({"content": await browser_tools.call(me, token, p["name"], p.get("arguments") or {}), "isError": False})
            except (Invalid, NotFound) as e:
                return reply({"content": [{"type": "text", "text": json.dumps({"error": str(e)}, ensure_ascii=False)}], "isError": True})
            except Exception:  # noqa: BLE001 – Unerwartetes vom Browser soll beim Agenten als Fehler ankommen, nicht als HTTP 500
                log.exception("Browser-Tool %s", p["name"])
                return reply({"content": [{"type": "text", "text": '{"error": "Der Browser hat unerwartet geantwortet. Öffne die Seite neu."}'}], "isError": True})
        try:
            async with session_scope() as db:
                out = await _call(db, me, p.get("name", ""), p.get("arguments") or {})
                if out.get("error"):
                    raise _ToolError(out)
        except _ToolError as e:
            out = e.out
        except (Invalid, NotFound) as e:
            out = {"error": str(e)}
        return reply({"content": [{"type": "text", "text": json.dumps(out, ensure_ascii=False, default=str)}], "isError": bool(out.get("error"))})
    return {"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32601, "message": "Method not found"}}


async def _sandbox(me: Identity, name: str, a: dict) -> dict:
    if not _allowed(CODE, name, me):
        raise Invalid("Die Sandbox gibt es nur in Code-Threads")
    thread = me.chat_id
    if name == "sandbox_status":
        return await sandbox.status(thread)
    if name == "sandbox_stoppen":
        return await sandbox.stop(thread)
    if name == "sandbox_mehr_ram":
        gb = int(a.get("gb") or 0)
        decision = await approvals.ask(thread, f"Sandbox: {gb} GB RAM", {"grund": str(a.get("grund") or "")})
        if decision.get("behavior") != "allow":
            return {"error": "Der Nutzer hat mehr RAM abgelehnt."}
        return await sandbox.memory(thread, gb)
    if name == "sandbox_ausfuehren":
        if a.get("projekt_kopieren", True) is not False:
            async with session_scope() as db:
                chat = await db.get(Chat, thread)
                project = await db.get(CodeProject, chat.project_id) if chat and chat.project_id else None
                root = code_projects.path_of(project) if project else None
            if root:
                await sandbox.copy_project(thread, root)
        return await sandbox.run(thread, str(a.get("befehl") or ""), int(a.get("timeout_s") or 120))
    raise NotFound(f"Tool {name} gibt es nicht")


async def _approve(me: Identity, a: dict) -> dict:
    """Permission prompt of the Claude CLI in a code thread (--permission-prompt-tool): the user decides in the thread."""
    if not _allowed(CODE, "code_approve", me):
        out = {"behavior": "deny", "message": "Keine Berechtigung"}
    else:
        out = await approvals.ask(me.chat_id, str(a.get("tool_name") or "?"), a.get("input") if isinstance(a.get("input"), dict) else {})
    return {"content": [{"type": "text", "text": json.dumps(out, ensure_ascii=False)}]}


class _ToolError(Exception):
    """Rolls the session back for tool calls that returned an error."""

    def __init__(self, out: dict):
        super().__init__(out.get("error"))
        self.out = out
