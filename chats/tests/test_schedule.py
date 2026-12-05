"""Später senden (läuft gegen Python und Rust): „Jetzt senden“ und der Takt schicken über den Ersatz-Beeper."""
import time
from datetime import datetime, timedelta, timezone

API = "/api/v1"


def _soon(s: float) -> str:
    return (datetime.now(timezone.utc) + timedelta(seconds=s)).isoformat()


def test_jetzt_senden(client, fake):
    x = client.post(f"{API}/chats/1/schedule", json={"text": "Bis gleich", "at": _soon(3600)}).json()
    assert client.post(f"{API}/scheduled/{x['id']}/send").json() == {"ok": True}
    assert fake.last("send_message") == {"chatID": "1", "text": "Bis gleich"}
    assert client.post(f"{API}/scheduled/{x['id']}/send").status_code == 409            # schon gesendet
    assert client.patch(f"{API}/scheduled/{x['id']}", json={"silent": True}).status_code == 409
    assert not any(i["id"] == x["id"] for i in client.get(f"{API}/scheduled").json()["items"])   # Gesendetes ist jetzt eine normale Nachricht
    assert client.post(f"{API}/scheduled/nichtda/send").status_code == 404
    assert client.post(f"{API}/chats/1/schedule", json={"text": "x"}).status_code == 422


def test_takt_sendet_zur_zeit(client, fake):
    x = client.post(f"{API}/chats/1/schedule", json={"text": "Pünktlich", "at": _soon(6)}).json()
    assert x["status"] == "pending"
    for _ in range(60):   # der Takt schaut alle 10 s
        if not any(i["id"] == x["id"] for i in client.get(f"{API}/scheduled").json()["items"]):
            break
        time.sleep(0.5)
    else:
        raise AssertionError("nicht gesendet")
    assert fake.last("send_message")["text"] == "Pünktlich"
