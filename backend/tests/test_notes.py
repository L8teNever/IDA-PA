"""Sofia Notes → IDA: KI im Heft mit den Modellen der IDA-Accounts (/api/v1/ext/notes, Bearer NOTES_IDA_TOKEN)."""
import base64

import pytest

TOKEN = "test-notes-token-123456"
AUTH = {"authorization": f"Bearer {TOKEN}"}
PNG = "data:image/png;base64," + base64.b64encode(b"\x89PNG\r\n\x1a\nfake").decode()


@pytest.fixture()
def notes(monkeypatch):
    from app.config import get_settings
    from app.services import providers
    monkeypatch.setattr(get_settings(), "notes_ida_token", TOKEN)
    state = {"angemeldet": True}

    async def frei(acc):
        return False
    monkeypatch.setattr(providers, "logged_in", lambda acc: state["angemeldet"])
    monkeypatch.setattr(providers, "exhausted", frei)
    return state


def test_ohne_token_kein_zugang(client, notes):
    assert client.get("/api/v1/ext/notes/models").status_code == 401
    assert client.get("/api/v1/ext/notes/models", headers={"authorization": "Bearer falsch"}).status_code == 401
    r = client.post("/api/v1/ext/notes/ask", json={"model": "claude-haiku-5-5", "turns": [{"text": "hi"}]})
    assert r.status_code == 401


def test_modelle(client, notes):
    d = client.get("/api/v1/ext/notes/models", headers=AUTH).json()
    ids = [m["id"] for m in d["models"]]
    assert ids and all(m["label"] for m in d["models"]) and d["default"]


def test_frage_mit_bild_und_verlauf(client, notes):
    body = {"model": "claude-haiku-5-5", "system": "Du hilfst im Heft.", "turns": [
        {"role": "user", "text": "Was steht da?", "image": PNG},
        {"role": "model", "text": "Eine Formel."},
        {"role": "user", "text": "Fülle auch Aufgabe 3 aus"},
    ]}
    d = client.post("/api/v1/ext/notes/ask", json=body, headers=AUTH).json()
    assert d["ok"] and d["model"] == "claude-haiku-5-5" and d["account"]
    assert "Fülle auch Aufgabe 3 aus" in d["text"] and "KI: Eine Formel." in d["text"]   # der Ersatz gibt den Prompt zurück
    assert "[BILDER:1" in d["text"]   # das Bild der Markierung geht als Anhang mit


def test_unbekanntes_modell_und_ohne_account(client, notes):
    d = client.post("/api/v1/ext/notes/ask", json={"model": "gibts-nicht", "turns": [{"text": "x"}]}, headers=AUTH).json()
    assert d == {"ok": False, "error": "unknown_model"}
    notes["angemeldet"] = False
    d = client.post("/api/v1/ext/notes/ask", json={"model": "claude-haiku-5-5", "turns": [{"text": "x"}]}, headers=AUTH).json()
    assert d == {"ok": False, "error": "no_account"}
