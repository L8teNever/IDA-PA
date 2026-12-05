"""Sprachnachrichten als Text: Beeper oder lokal (Whisper), gesichert in chats.db, automatisch umwandeln."""
import time
from datetime import datetime, timezone

import pytest

from .conftest import MSGS

API = "/api/v1"


def transcribed(fake) -> list[str]:
    return [a["srcURL"] for n, a in fake.calls if n == "transcribe_voice_message"]


def restart_db():
    """Wie ein Neustart des Containers: die Verbindung zu chats.db zu, die Datei im Volume bleibt."""
    from app import store
    with store._lock:
        store._db.close()
        store._db = None


def voice_msg(mid: str, src: str, mine: bool = False, at: str | None = None, transcript: str = "") -> dict:
    att = {"srcURL": src, "type": "audio", "mimeType": "audio/ogg", "isVoiceNote": True, "duration": 5}
    if transcript:
        att["transcription"] = {"transcription": transcript}
    return {"id": mid, "timestamp": at or datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"), "senderID": "@me:x" if mine else "@luka:x",
            "senderName": "me" if mine else "Luka", "type": "VOICE", "text": "", "isSender": mine, "attachments": [att]}


def set_pref(client, **kw):
    r = client.put(f"{API}/prefs", json=kw)
    assert r.status_code == 200, r.text
    return r.json()


def test_umwandlung_bleibt_in_der_datenbank(client, fake):
    from app import store
    assert client.get(f"{API}/transcript", params={"src": "mxc://x/voice3?encryptedFileInfoJSON=abc"}).json() == {"text": "Hallo Welt"}
    assert store.transcripts(["mxc://x/voice3"]) == {"mxc://x/voice3": "Hallo Welt"}
    restart_db()   # Neustart: der Text ist noch da und Beeper wird nicht noch einmal gefragt
    n = len(transcribed(fake))
    # dieselbe Datei mit anderen Verschlüsselungsangaben ist dieselbe Sprachnachricht
    assert client.get(f"{API}/transcript", params={"src": "mxc://x/voice3?encryptedFileInfoJSON=zzz"}).json() == {"text": "Hallo Welt"}
    assert len(transcribed(fake)) == n
    assert client.get(f"{API}/transcript", params={"src": "untis:x:y"}).status_code == 400
    assert client.get(f"{API}/transcript", params={"src": "http://böse"}).status_code == 400


def test_gespeicherter_text_steht_in_den_nachrichten(client, fake):
    from app import store
    store.save_transcript("mxc://x/voice4", "Aus der Datenbank", "lokal", "de")
    store.save_transcript("mxc://x/voice4stille", "", "lokal")
    fake.msgs = {**MSGS, "items": [voice_msg("20", "mxc://x/voice4?encryptedFileInfoJSON=q"), voice_msg("21", "mxc://x/voice4stille?x=1"), *MSGS["items"]]}
    try:
        items = client.get(f"{API}/chats/1/messages").json()["items"]
    finally:
        fake.msgs = MSGS
    by = {m["id"]: m["files"][0] for m in items if m["files"] and m["files"][0]["kind"] == "audio"}
    assert by["20"]["transcript"] == "Aus der Datenbank" and by["21"]["transcript"] == ""
    # Beepers eigener Text wird dabei gesichert (Beeper schaltet die Umwandlung bald ab)
    assert by["9"]["transcript"] == "Hallo Mama"
    assert store.transcripts(["mxc://x/voice"]) == {"mxc://x/voice": "Hallo Mama"}


def test_beeper_text_ersetzt_nur_leeren(client):
    from app import store
    store.save_transcript("mxc://x/voice7", "", "lokal")
    store.save_transcript("mxc://x/voice7", "Später nachgeliefert", "beeper")
    store.save_transcript("mxc://x/voice7", "Anderer Text", "lokal")
    assert store.transcripts(["mxc://x/voice7"]) == {"mxc://x/voice7": "Später nachgeliefert"}


def test_lokal_mit_whisper(client, fake, whisper):
    from app import store
    assert set_pref(client, stt_local=True)["stt_local"] is True
    try:
        r = client.get(f"{API}/transcript", params={"src": "mxc://x/voice5?encryptedFileInfoJSON=abc", "mime": "audio/ogg"})
        assert r.json() == {"text": "Hallo aus Whisper"}
        assert whisper.calls[-1] == {"path": "/api/v1/transkribieren", "size": 200, "ct": "audio/ogg"}   # die Audiodatei selbst, roh
        assert "mxc://x/voice5?encryptedFileInfoJSON=abc" not in transcribed(fake)   # Beeper wandelt nicht um
        assert store.transcripts(["mxc://x/voice5"]) == {"mxc://x/voice5": "Hallo aus Whisper"}
        n = len(whisper.calls)
        restart_db()
        assert client.get(f"{API}/transcript", params={"src": "mxc://x/voice5"}).json() == {"text": "Hallo aus Whisper"}
        assert len(whisper.calls) == n   # aus der Datenbank

        # Modell lädt noch (503): Fehlermeldung, nichts gespeichert – später klappt es
        whisper.status = 503
        r = client.get(f"{API}/transcript", params={"src": "mxc://x/voice6"})
        assert r.status_code == 503 and "lädt" in r.json()["detail"]
        assert store.transcripts(["mxc://x/voice6"]) == {}
        whisper.status = 200
        assert client.get(f"{API}/transcript", params={"src": "mxc://x/voice6"}).json() == {"text": "Hallo aus Whisper"}

        # Stille: Whisper findet nichts – das ist ein Ergebnis und wird gesichert
        whisper.text = ""
        assert client.get(f"{API}/transcript", params={"src": "mxc://x/voicestill"}).json() == {"text": ""}
        n = len(whisper.calls)
        assert client.get(f"{API}/transcript", params={"src": "mxc://x/voicestill"}).json() == {"text": ""}
        assert len(whisper.calls) == n and store.transcripts(["mxc://x/voicestill"]) == {"mxc://x/voicestill": ""}
    finally:
        whisper.status, whisper.text = 200, "Hallo aus Whisper"
        set_pref(client, stt_local=False)


@pytest.mark.python_only
def test_dauert_es_laenger_heisst_es_noch_in_arbeit(client, whisper, monkeypatch):
    """Cloudflare bricht Anfragen nach ~100 s ab: nach WAIT_S kommt „pending“, die Umwandlung läuft weiter und wird gesichert."""
    from app import stt
    monkeypatch.setattr(stt, "WAIT_S", 0.3)
    set_pref(client, stt_local=True)
    whisper.delay = 1.0
    try:
        n = len(whisper.calls)
        src = {"src": "mxc://x/voiceslow"}
        assert client.get(f"{API}/transcript", params=src).json() == {"text": "", "pending": True}
        assert client.get(f"{API}/transcript", params=src).json() == {"text": "", "pending": True}   # hängt sich an dieselbe Arbeit
        time.sleep(1.2)
        assert client.get(f"{API}/transcript", params=src).json() == {"text": "Hallo aus Whisper"}
        assert len(whisper.calls) == n + 1   # nur einmal gerechnet
    finally:
        whisper.delay = 0.0
        set_pref(client, stt_local=False)


@pytest.mark.python_only
def test_umwandeln_laeuft_nach_verlassen_des_chats_weiter(client, fake, whisper, monkeypatch):
    """Chat verlassen, während umgewandelt wird: der Dienst rechnet weiter, die Nachrichten zeigen „busy“, am Ende kommt „stt“ für den Chat."""
    from app import bus, stt, store
    monkeypatch.setattr(stt, "WAIT_S", 0.2)
    set_pref(client, stt_local=True)
    whisper.delay = 1.0
    fake.msgs = {**MSGS, "items": [voice_msg("40", "mxc://x/voiceleave?encryptedFileInfoJSON=a", at="2026-01-01T10:00:00Z"), *MSGS["items"]]}
    q = bus.subscribe()
    try:
        src = {"src": "mxc://x/voiceleave?encryptedFileInfoJSON=a", "chat": "1"}
        assert client.get(f"{API}/transcript", params=src).json() == {"text": "", "pending": True}
        # die Seite fragt nicht mehr nach (Chat verlassen); beim Wiederöffnen steht die Nachricht als „wird umgewandelt“ da
        f = next(m for m in client.get(f"{API}/chats/1/messages").json()["items"] if m["id"] == "40")["files"][0]
        assert f.get("busy") is True and not f["transcript"]
        deadline, evt = time.time() + 5, None
        while time.time() < deadline and not evt:
            try:
                e = q.get_nowait()
                evt = e if e["type"] == "stt" else None
            except Exception:
                time.sleep(0.1)
        assert evt == {"type": "stt", "id": "1"}
        assert store.transcripts(["mxc://x/voiceleave"]) == {"mxc://x/voiceleave": "Hallo aus Whisper"}
        f = next(m for m in client.get(f"{API}/chats/1/messages").json()["items"] if m["id"] == "40")["files"][0]
        assert f["transcript"] == "Hallo aus Whisper" and "busy" not in f
    finally:
        bus.unsubscribe(q)
        fake.msgs = MSGS
        whisper.delay = 0.0
        set_pref(client, stt_local=False)


def test_lokal_ohne_dienst_nicht_waehlbar(client, monkeypatch):
    import contextlib
    import os
    if os.environ.get("CHATS_RS_BIN"):   # Rust: eigener Server ohne WHISPER_URL
        from tests.conftest import rust_with_env
        cm = rust_with_env(client, whisper_url="")
    else:
        from app.config import get_settings
        monkeypatch.setattr(get_settings(), "whisper_url", "")
        cm = contextlib.nullcontext()
    with cm:
        r = client.put(f"{API}/prefs", json={"stt_local": True})
        assert r.status_code == 409 and "WHISPER_URL" in r.json()["detail"]
        assert client.get(f"{API}/prefs").json()["stt_local"] is False
        d = client.get(f"{API}/stt/local").json()
        assert (d["configured"], d["status"], d["model"]) == (False, "aus", "")


def test_status_des_whisper_dienstes(client):
    d = client.get(f"{API}/stt/local").json()
    assert (d["configured"], d["status"], d["model"]) == (True, "bereit", "large-v3-turbo") and d["saved"] >= 1


def test_automatisch_nur_neue_sprachnachrichten_anderer(client, fake):
    from app import store
    old = voice_msg("30", "mxc://x/voiceold", at="2026-01-01T10:00:00Z")
    later = datetime.fromtimestamp(time.time() + 30, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")   # kommt „nach dem Einschalten“
    mine = voice_msg("31", "mxc://x/voicemine", mine=True, at=later)
    long = voice_msg("33", "mxc://x/voicelong", at=later)
    long["attachments"][0]["duration"] = 3600
    new = voice_msg("32", "mxc://x/voiceauto?encryptedFileInfoJSON=a", at=later)
    before = voice_msg("34", "mxc://x/voicebefore", at=datetime.fromtimestamp(time.time() - 5, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"))   # kam, bevor „Automatisch“ an war
    fake.msgs = {**MSGS, "items": [new, old, mine, long, before, *MSGS["items"]]}

    def load():
        return client.get(f"{API}/chats/1/messages").json()["items"]

    try:
        # aus (Standard): nichts passiert von selbst
        load(); time.sleep(0.5)
        assert not any("voiceauto" in s for s in transcribed(fake))

        from tests.conftest import BusTap
        tap = BusTap(client)
        try:
            set_pref(client, stt_auto=True)
            load()
            deadline = time.time() + 5
            while time.time() < deadline and not store.transcripts(["mxc://x/voiceauto"]):
                time.sleep(0.1)
            assert store.transcripts(["mxc://x/voiceauto"]) == {"mxc://x/voiceauto": "Hallo Welt"}
            assert tap.get("stt") == {"type": "stt", "id": "1"}   # offene Fenster laden den Chat neu
        finally:
            tap.close()

        time.sleep(0.3)
        got = [s for s in transcribed(fake) if any(w in s for w in ("voiceauto", "voiceold", "voicemine", "voicelong", "voicebefore"))]
        assert got == ["mxc://x/voiceauto?encryptedFileInfoJSON=a"]   # nicht: alt, eigene, zu lang, vor dem Einschalten – und nur einmal
        load()
        time.sleep(0.3)
        assert [s for s in transcribed(fake) if "voiceauto" in s] == got   # schon umgewandelt: nicht noch einmal
        assert next(m for m in load() if m["id"] == "32")["files"][0]["transcript"] == "Hallo Welt"
        # nicht rückwirkend: Alte, eigene und zu lange Sprachnachrichten bleiben ohne Text, bis jemand sie antippt
        assert store.transcripts(["mxc://x/voiceold", "mxc://x/voicemine", "mxc://x/voicelong", "mxc://x/voicebefore"]) == {}
    finally:
        fake.msgs = MSGS
        set_pref(client, stt_auto=False)


def test_automatisch_fehler_wird_nicht_gesichert_und_nicht_gehaemmert(client, fake, whisper):
    from app import store
    new = voice_msg("40", "mxc://x/voicefail")
    fake.msgs = {**MSGS, "items": [new, *MSGS["items"]]}
    whisper.status = 503
    try:
        set_pref(client, stt_local=True, stt_auto=True)
        client.get(f"{API}/chats/1/messages")
        deadline = time.time() + 5
        while time.time() < deadline and not any(c["path"] == "/api/v1/transkribieren" for c in whisper.calls):
            time.sleep(0.1)
        time.sleep(0.5)
        n = len(whisper.calls)
        assert n >= 1 and store.transcripts(["mxc://x/voicefail"]) == {}
        client.get(f"{API}/chats/1/messages"); client.get(f"{API}/chats/1/messages")
        time.sleep(0.5)
        assert len(whisper.calls) == n   # Pause nach Fehlschlag: der nächste Versuch kommt erst nach einiger Zeit
    finally:
        whisper.status = 200
        fake.msgs = MSGS
        set_pref(client, stt_local=False, stt_auto=False)


def test_stt_prefs_standard(client):
    assert client.get(f"{API}/prefs").json() == {"snaps_quiet": False, "snap_join": True, "stt_local": False, "stt_auto": False, "mail_codes": False, "stt_cf": "", "snap_seen": "open", "snap_open": True, "mail_ok": False, "auto_keep": False, "wa_typing_push": True, "keys": ""}


def test_neu_umwandeln_ersetzt_den_alten_text(client, fake):
    """Text-Knopf lange drücken: redo=true wandelt noch einmal um (mit der Einstellung von jetzt), der neue Text ersetzt den alten."""
    from app import store
    store.save_transcript("mxc://x/voice9", "alter Text", "beeper")
    n = len(transcribed(fake))
    assert client.get(f"{API}/transcript", params={"src": "mxc://x/voice9"}).json() == {"text": "alter Text"}
    assert len(transcribed(fake)) == n   # ohne redo: aus der Datenbank
    assert client.get(f"{API}/transcript", params={"src": "mxc://x/voice9", "redo": "true"}).json() == {"text": "Hallo Welt"}
    assert len(transcribed(fake)) == n + 1
    assert store.transcripts(["mxc://x/voice9"]) == {"mxc://x/voice9": "Hallo Welt"}


def test_woerter_mit_zeitpunkten(client):
    """Cloudflare liefert Wörter mit Zeitpunkten: sie werden mit dem Text gesichert, kommen bei /transcript und beim Laden der Nachrichten mit
    und werden bei „Neu umwandeln“ zusammen mit dem Text ersetzt. Ältere chats.db ohne Spalte „words“ bekommt sie beim Start."""
    import sqlite3
    from app import store
    restart_db()
    path = store.get_settings().data_dir / "chats.db"
    with sqlite3.connect(path) as c:   # Stand vor diesem Update: Tabelle ohne „words“
        c.execute("DROP TABLE IF EXISTS transcripts")
        c.execute("CREATE TABLE transcripts (src TEXT PRIMARY KEY, text TEXT NOT NULL, engine TEXT DEFAULT '', lang TEXT DEFAULT '', at REAL)")
        c.execute("INSERT INTO transcripts VALUES ('mxc://x/alt', 'alter Text', 'beeper', '', 0)")
    assert store.transcripts(["mxc://x/alt"]) == {"mxc://x/alt": "alter Text"} and store.transcript_words(["mxc://x/alt"]) == {}

    words = [[0, 0.38, "Hallo"], [0.38, 0.76, "Simon,"], ["kaputt"], [1.06, 1.24, "  "], [1.06, "x", "wie"], [1.24, 1.38, "gehts?"]]
    store.save_transcript("mxc://x/w1", "Hallo Simon, gehts?", "cloudflare", "de", words=words)
    want = [[0, 0.38, "Hallo"], [0.38, 0.76, "Simon,"], [1.24, 1.38, "gehts?"]]
    assert store.transcript_words(["mxc://x/w1?encryptedFileInfoJSON=a"]) == {"mxc://x/w1": want}
    assert client.get(f"{API}/transcript", params={"src": "mxc://x/w1"}).json() == {"text": "Hallo Simon, gehts?", "words": want}
    items = [{"files": [{"kind": "audio", "src": "mxc://x/w1"}, {"kind": "audio", "src": "mxc://x/alt"}]}]
    store.sync_transcripts(items)
    assert items[0]["files"][0]["words"] == want and "words" not in items[0]["files"][1]

    store.save_transcript("mxc://x/w1", "anderer Text", "beeper")   # ohne force: der alte bleibt, mit seinen Wörtern
    assert store.transcript_words(["mxc://x/w1"]) == {"mxc://x/w1": want}
    store.save_transcript("mxc://x/w1", "neu von Beeper", "beeper", force=True)   # neu umwandeln ohne Zeitpunkte: alte Wörter weg
    assert store.transcript_words(["mxc://x/w1"]) == {}
    restart_db()
