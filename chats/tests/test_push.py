"""Push-Schnittstelle (läuft gegen Python und Rust): VAPID-Schlüssel, Abos, Stummschalten, Android-Einrichtung (FCM)."""
import json
import os
import time

import pytest

API = "/api/v1"


def test_schluessel_abo_und_stumm(client):
    key = client.get(f"{API}/push").json()["key"]
    assert len(key) > 80 and key == client.get(f"{API}/push").json()["key"]   # einmal erzeugt, bleibt gleich
    assert client.post(f"{API}/push/subscribe", json={"endpoint": "http://x", "keys": {"p256dh": "a", "auth": "b"}}).status_code == 400
    assert client.post(f"{API}/push/subscribe", json={"endpoint": "https://push.example/1", "keys": {"p256dh": "a"}}).status_code == 400
    assert client.post(f"{API}/push/subscribe", json={"endpoint": "https://push.example/1"}).status_code == 422
    assert client.post(f"{API}/push/subscribe", json={"endpoint": "https://push.example/1", "keys": {"p256dh": "a", "auth": "b"}}).json() == {"ok": True}
    assert client.post(f"{API}/push/unsubscribe", json={"endpoint": "https://push.example/1"}).json() == {"ok": True}
    r = client.put(f"{API}/chats/1/mute", json={"hours": 8}).json()
    assert r["id"] == "1" and r["until"] > time.time() + 7.9 * 3600
    assert client.put(f"{API}/chats/2/mute", json={"hours": 0}).json() == {"id": "2", "until": 0}
    assert client.put(f"{API}/chats/1/mute", json={"hours": -1}).status_code == 422
    assert client.put(f"{API}/chats/1/mute", json={"hours": 9000}).status_code == 422
    assert client.put(f"{API}/chats/a%20b/mute", json={"hours": 1}).status_code == 400
    items = {m["id"]: m["until"] for m in client.get(f"{API}/mutes").json()["items"]}
    assert items["1"] > time.time() and items["2"] == 0
    assert client.delete(f"{API}/chats/1/mute").json() == {"ok": True} and client.delete(f"{API}/chats/2/mute").json() == {"ok": True}
    assert client.get(f"{API}/mutes").json() == {"items": []}
    p = client.get(f"{API}/prefs").json()
    assert p["snap_join"] is True and p["snap_seen"] == "open" and "mail_ok" in p and "snap_open" in p
    assert client.put(f"{API}/prefs", json={"snap_seen": "nie"}).status_code == 422
    assert p["mail_ok"] is False and client.put(f"{API}/prefs", json={"mail_codes": True}).status_code == 409   # ohne MAIL_URL
    assert client.put(f"{API}/prefs", json={"snaps_quiet": "yes"}).json()["snaps_quiet"] is True
    assert client.put(f"{API}/prefs", json={"snaps_quiet": False}).json()["snaps_quiet"] is False


@pytest.fixture()
def android(client, monkeypatch):
    if os.environ.get("CHATS_RS_BIN"):
        from tests.conftest import rust_with_env
        with rust_with_env(client, android_package="com.example.chats"):
            yield
        return
    from app.config import get_settings
    monkeypatch.setattr(get_settings(), "android_package", "com.example.chats")
    yield


def test_android_einrichten(client, android):
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.asymmetric import rsa
    assert client.get(f"{API}/fcm").json() == {"client": False, "account": False, "project": "", "account_project": "", "package": "", "devices": 0}
    assert client.get(f"{API}/fcm/client").status_code == 404
    assert client.put(f"{API}/fcm/client", json={"foo": 1}).status_code == 400
    assert client.put(f"{API}/fcm/client", content=b"kein json").status_code == 400
    services = {"project_info": {"project_number": "123", "project_id": "ida-x"}, "client": [
        {"client_info": {"mobilesdk_app_id": "1:123:android:zzz", "android_client_info": {"package_name": "other.app"}}, "api_key": [{"current_key": "KEY-OTHER"}]},
        {"client_info": {"mobilesdk_app_id": "1:123:android:abc", "android_client_info": {"package_name": "com.example.chats"}}, "api_key": [{"current_key": "KEY"}]}]}
    assert client.put(f"{API}/fcm/client", json=services).json()["client"] is True
    assert client.get(f"{API}/fcm/client").json() == {"project_id": "ida-x", "sender_id": "123", "app_id": "1:123:android:abc", "api_key": "KEY", "package": "com.example.chats"}
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    pem = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()).decode()
    assert client.put(f"{API}/fcm/account", json={"type": "service_account", "project_id": "ida-x"}).status_code == 400
    assert client.put(f"{API}/fcm/account", json={"type": "service_account", "project_id": "ida-x", "private_key": "kaputt", "client_email": "a@b"}).status_code == 400
    st = client.put(f"{API}/fcm/account", json={"type": "service_account", "project_id": "ida-x", "private_key": pem, "client_email": "a@ida-x.iam.gserviceaccount.com"}).json()
    assert st["account"] is True and st["account_project"] == "ida-x" and "private_key" not in json.dumps(st)
    assert client.post(f"{API}/fcm/register", json={"token": "zu kurz"}).status_code == 422
    tok = "t" * 40
    assert client.post(f"{API}/fcm/register", json={"token": tok}).json() == {"ok": True}
    assert client.get(f"{API}/fcm").json()["devices"] == 1
    assert client.post(f"{API}/fcm/unregister", json={"token": tok}).json() == {"ok": True}
    assert client.get(f"{API}/fcm").json()["devices"] == 0
    d = client.delete(f"{API}/fcm").json()
    assert d["client"] is False and d["account"] is False
    assert client.post(f"{API}/fcm/test", json={"token": tok}).status_code == 400   # ohne Dienstkonto
