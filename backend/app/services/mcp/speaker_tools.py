"""lautsprecher_melden: IDA sagt von sich aus etwas über den Lautsprecher, in dem Raum, in dem Simon nach seinem Handy ist
(siehe services/speaker_announce.py). Ida im Chat, in Routinen und Stella; nicht in Code-Threads."""
from ...config import get_settings
from .. import speaker_announce

SPEAKER = "lautsprecher"
E = {"type": "string"}


def enabled() -> bool:
    return bool(get_settings().speaker_url.strip())


def allowed(me) -> bool:
    return not me.code and (me.is_main or me.agent_id == get_settings().voice_agent)


def spec() -> list[tuple[str, str, str, dict]]:
    return [(SPEAKER, "lautsprecher_melden",
             "Sagt Simon etwas über einen Lautsprecher (ida-speaker) im Raum, ohne dass er etwas auslösen muss – wie ein Anruf, nur im Zimmer. "
             "Nur wenn es zeitnah wichtig ist (Termin gleich, Fahrzeit, dringende Nachricht), nicht für Belanglosigkeiten und nicht nachts ohne Grund. "
             "Geprüft wird automatisch, ob sein Handy wirklich beim Lautsprecher ist; sonst sagt sie NICHTS und du bekommst ok=false mit dem Grund – "
             "dann weich auf eine Nachricht oder notify_user aus, falls es wichtig ist. Bei mehreren Lautsprechern wird der genommen, bei dem das Handy ist. "
             "Danach hört der Lautsprecher kurz auf eine Antwort.",
             {"type": "object", "properties": {
                 "text": {**E, "description": "Worum es geht, wie es gesagt werden soll (Stella formuliert es kurz und gesprochen), z. B. „In 20 Minuten ist dein Zahnarzttermin, du musst bald los.“"},
                 "raum": {**E, "description": "optional: nur dieser Raum (Name oder id); Standard: wo das Handy ist"}},
              "required": ["text"]})]


async def call(me, name: str, a: dict) -> dict:  # noqa: ARG001
    return await speaker_announce.announce(str(a.get("text") or ""), str(a.get("raum") or "").strip())
