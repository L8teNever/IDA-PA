"""Tippfehler-Vorschläge der Chats-App per Claude Haiku. Der Dienst "chats" fragt hier (intern) und fällt bei Fehler/Limit auf das lokale
T5-Modell zurück. Einstellung "korrektur_engine": haiku (Standard), t5 oder aus – die jeweils andere Engine springt ein."""

import re

from fastapi import APIRouter
from pydantic import BaseModel, Field

from ..config import get_settings
from ..db import session_scope
from ..services import providers, settings_store
from ..services.claude import runner
from ..services.claude.runner import RunSpec
from ..services.errors import Invalid
from .deps import DB

router = APIRouter(prefix="/api/v1/korrektur", tags=["korrektur"])
KEY = "korrektur_engine"
ENGINES = {"haiku": "Claude Haiku 5.5", "t5": "Lokal (T5-Modell)", "aus": "Aus"}
SYSTEM = ("Du korrigierst Tippfehler in einer Chat-Nachricht. Behebe nur Tippfehler, vertauschte oder fehlende Buchstaben und falsch erkannte "
          "Wörter (Spracheingabe). Lass Stil, Umgangssprache, Groß-/Kleinschreibung, Satzzeichen, Emojis, Links, Namen und englische Wörter "
          "unverändert. Nichts umformulieren, nichts hinzufügen, nichts weglassen. Antworte nur mit dem korrigierten Text.")
CTX = (" Im <verlauf> stehen die letzten Nachrichten des Chats nur als Kontext, damit du verstehst, was gemeint ist. Korrigiere allein den "
       "Text in <nachricht> und gib nur diesen aus, ohne Tags.")


class Ctx(BaseModel):
    who: str = Field(default="", max_length=80)
    text: str = Field(default="", max_length=1000)


class Text(BaseModel):
    text: str = Field(max_length=8000)
    context: list[Ctx] = Field(default_factory=list, max_length=20)


class Engine(BaseModel):
    engine: str | None = None
    vorfilter: bool | None = None      # erst ein schneller Wörterbuch-Check, Haiku nur wenn ein Wort unbekannt ist
    kontext: bool | None = None        # die letzten Nachrichten des Chats gehen als Kontext mit
    kontext_n: int | None = Field(default=None, ge=1, le=20)


async def engine(db) -> str:
    v = await settings_store.get(db, KEY, "haiku")
    return v if v in ENGINES else "haiku"


async def options(db) -> dict:
    n = await settings_store.get(db, "korrektur_kontext_n", 5)
    return {"engine": await engine(db), "vorfilter": bool(await settings_store.get(db, "korrektur_vorfilter", True)),
            "kontext": bool(await settings_store.get(db, "korrektur_kontext", True)),
            "kontext_n": n if isinstance(n, int) and 1 <= n <= 20 else 5}


@router.get("/settings")
async def get_settings_(db: DB):
    return {**await options(db), "engines": [{"id": k, "name": v} for k, v in ENGINES.items()], "model": get_settings().cheap_model}


@router.patch("/settings")
async def set_settings(body: Engine, db: DB):
    if body.engine is not None:
        if body.engine not in ENGINES:
            raise Invalid("Unbekannte Engine")
        await settings_store.put(db, KEY, body.engine)
    for k in ("vorfilter", "kontext", "kontext_n"):
        if getattr(body, k) is not None:
            await settings_store.put(db, f"korrektur_{k}", getattr(body, k))
    return {"ok": True, **await options(db)}


@router.post("/haiku")
async def haiku(body: Text):
    """{ok, text, account} – bei Limit probiert er den nächsten Claude-Account; ok=false, wenn keiner kann (dann nimmt chats das T5-Modell)."""
    text = body.text.strip()
    if not text:
        return {"ok": False}
    prompt = text
    if body.context:   # Kontext nur zum Verstehen, korrigiert wird allein die neue Nachricht
        lines = "\n".join(f"{c.who or '?'}: {c.text}" for c in body.context if c.text.strip())
        prompt = f"<verlauf>\n{lines}\n</verlauf>\n<nachricht>\n{text}\n</nachricht>"
    model = get_settings().cheap_model
    async with session_scope() as db:
        accs = [a for a in await providers.accounts_for(db, model) if providers.logged_in(a)]
    for acc in accs:
        if await providers.exhausted(acc):
            continue
        out = await runner.run(RunSpec(model=model, account=acc, prompt=prompt, system=SYSTEM + (CTX if body.context else ""), effort="low"))
        if out.ok and out.text.strip():
            new = re.sub(r"</?nachricht>", "", out.text).strip()
            return {"ok": True, "text": new, "account": acc.name}
        if not out.limit_hit:
            break
    return {"ok": False}


# ---------------- KI-Knopf im Eingabefeld der Chats-App: dieselbe Nachricht in einem anderen Stil ----------------
KEEP = ("Inhalt und Sinn bleiben genau gleich: nichts erfinden, nichts weglassen, keine Fakten, Zeiten oder Namen ändern. Die Perspektive bleibt: "
        "wer „ich“, „mein“, „wir“ schreibt, schreibt weiter „ich“, „mein“, „wir“ (aus „meine Freunde“ wird nie „Ihre Freunde“ oder „deine Freunde“). "
        "Emojis und Links bleiben. Antworte nur mit dem fertigen Text, ohne Anführungszeichen, ohne Erklärung.")
STILE = {
    "rechtschreibung": ("Du korrigierst eine Chat-Nachricht: Rechtschreibung, Grammatik, Groß-/Kleinschreibung und Satzzeichen. "
                        "Wortwahl, Ton und Umgangssprache bleiben, nichts umformulieren. " + KEEP),
    "besser": ("Du verbesserst eine Chat-Nachricht: flüssiger, klarer und ohne Fehler, Ton und Anrede bleiben (wer duzt, duzt weiter). "
               "Nur leicht umformulieren, die Nachricht bleibt ungefähr gleich lang und klingt weiter nach dem Absender. " + KEEP),
    "formell": ("Du schreibst eine Chat-Nachricht förmlich um, aufgebaut wie eine kurze, höfliche E-Mail: eine Anrede in der ersten Zeile "
                "(„Hallo <Name>,“ oder „Guten Tag <Name>,“; ohne bekannten Namen „Hallo,“), dann eine Leerzeile, der Inhalt in ganzen, höflichen "
                "Sätzen, eine Leerzeile und ein Gruß („Liebe Grüße“ bei vertrauten Personen, sonst „Freundliche Grüße“), darunter der Name des "
                "Absenders, falls bekannt. Siezen („Sie“, „Ihnen“) bei Anrede mit Herr/Frau, Lehrkräften, Firmen, Ämtern, fremden Personen oder "
                "wenn im Verlauf gesiezt wird; nur bei Freunden und Familie höflich duzen. Das betrifft nur die Anrede des Empfängers, "
                "was der Absender über sich schreibt („ich“, „mein“) bleibt. " + KEEP),
}


class Stil(BaseModel):
    text: str = Field(max_length=8000)
    stil: str
    name: str = Field(default="", max_length=120)    # an wen (Titel des Chats), für die Anrede
    me: str = Field(default="", max_length=80)       # Absender, für den Gruß
    context: list[Ctx] = Field(default_factory=list, max_length=20)


@router.post("/stil")
async def stil(body: Stil):
    """{ok, text} – die Nachricht in einem Stil (rechtschreibung, besser, formell) per günstigem Modell; ok=false, wenn keiner kann."""
    text = body.text.strip()
    if not text or body.stil not in STILE:
        return {"ok": False}
    head = []
    if body.name.strip():
        head.append(f"<empfaenger>{body.name.strip()}</empfaenger>")
    if body.me.strip():
        head.append(f"<absender>{body.me.strip()}</absender>")
    if body.context:
        lines = "\n".join(f"{c.who or '?'}: {c.text}" for c in body.context if c.text.strip())
        head.append(f"<verlauf>\n{lines}\n</verlauf>")
    prompt = "\n".join([*head, f"<nachricht>\n{text}\n</nachricht>"])
    system = STILE[body.stil] + (" Empfänger, Absender und Verlauf stehen nur als Kontext dabei; umschreiben sollst du allein den Text in "
                                 "<nachricht> und nur diesen ausgeben, ohne Tags.")
    model = get_settings().cheap_model
    async with session_scope() as db:
        accs = [a for a in await providers.accounts_for(db, model) if providers.logged_in(a)]
    for acc in accs:
        if await providers.exhausted(acc):
            continue
        out = await runner.run(RunSpec(model=model, account=acc, prompt=prompt, system=system, effort="low"))
        if out.ok and out.text.strip():
            return {"ok": True, "text": re.sub(r"</?nachricht>", "", out.text).strip()}
        if not out.limit_hit:
            break
    return {"ok": False}


# ---------------- KI-Knopf: Antwort vorschlagen (mit Wünschen, wie in einem kleinen Chat) ----------------
ANTWORT = ("Du hilfst beim Antworten in einem privaten Chat (WhatsApp, Instagram, Snapchat …). Im <verlauf> stehen die letzten Nachrichten, "
           "„Ich“ ist die Person, für die du schreibst. Schlage drei verschiedene, passende Antworten vor, die „Ich“ als Nächstes schicken "
           "könnte: kurz und natürlich wie echte Chat-Nachrichten, in der Sprache, im Ton und mit der Anrede des Verlaufs (wer duzt, duzt; "
           "Umgangssprache und Emojis nur, wenn „Ich“ sie auch nutzt). Die drei sollen sich unterscheiden (z. B. zusagen / nachfragen / "
           "locker ablehnen, oder kurz / ausführlicher). Erfinde keine Fakten, Zeiten oder Orte, die nicht aus dem Verlauf oder den Wünschen "
           "hervorgehen. Steht ein <entwurf> dabei, ist das, was „Ich“ schon angefangen hat; baue darauf auf. Stehen <wuensche> dabei, "
           "befolge sie genau, der letzte Wunsch zählt am meisten (z. B. „kürzer“, „sag zu und frag nach der Uhrzeit“, „ich möchte "
           "antworten, dass …“). Antworte NUR mit JSON: {\"vorschlaege\": [\"…\", \"…\", \"…\"]}")


class Antwort(BaseModel):
    name: str = Field(default="", max_length=120)          # Chat/Gegenüber
    me: str = Field(default="", max_length=80)
    context: list[Ctx] = Field(default_factory=list, max_length=40)
    entwurf: str = Field(default="", max_length=4000)      # was schon im Eingabefeld steht
    wuensche: list[str] = Field(default_factory=list, max_length=12)   # „kürzer“, „sag zu“ … (älteste zuerst)


def _vorschlaege(raw: str) -> list[str]:
    import json
    s = raw.strip()
    for cand in (s, s[s.find("{"):s.rfind("}") + 1] if "{" in s else "", s[s.find("["):s.rfind("]") + 1] if "[" in s else ""):
        if not cand:
            continue
        try:
            d = json.loads(cand)
        except ValueError:
            continue
        items = d.get("vorschlaege") if isinstance(d, dict) else d
        if isinstance(items, list):
            out = [str(x).strip().strip('"').strip() for x in items if isinstance(x, (str, int, float)) and str(x).strip()]
            if out:
                return out[:3]
    return []


@router.post("/antwort")
async def antwort(body: Antwort):
    """{ok, vorschlaege: [3 Texte]} – Antwortvorschläge aus dem Verlauf, auf Wunsch angepasst; ok=false, wenn kein Modell kann."""
    head = []
    if body.name.strip():
        head.append(f"<chat>{body.name.strip()}</chat>")
    if body.me.strip():
        head.append(f"<ich>{body.me.strip()}</ich>")
    lines = "\n".join(f"{c.who or '?'}: {c.text}" for c in body.context if c.text.strip())
    head.append(f"<verlauf>\n{lines or '(leer)'}\n</verlauf>")
    if body.entwurf.strip():
        head.append(f"<entwurf>\n{body.entwurf.strip()}\n</entwurf>")
    w = [x.strip()[:500] for x in body.wuensche if x.strip()]
    if w:
        head.append("<wuensche>\n" + "\n".join(f"- {x}" for x in w) + "\n</wuensche>")
    prompt = "\n".join(head)
    model = get_settings().cheap_model
    async with session_scope() as db:
        accs = [a for a in await providers.accounts_for(db, model) if providers.logged_in(a)]
    for acc in accs:
        if await providers.exhausted(acc):
            continue
        out = await runner.run(RunSpec(model=model, account=acc, prompt=prompt, system=ANTWORT, effort="low"))
        if out.ok and (v := _vorschlaege(out.text)):
            return {"ok": True, "vorschlaege": v}
        if not out.limit_hit:
            break
    return {"ok": False}
