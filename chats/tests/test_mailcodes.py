"""Codes aus Mails: Erkennung in Betreff/Vorschau, sonst in der ganzen Mail; eigene und alte Mails zählen nicht."""
import asyncio
import time

import httpx

from app import bus, mailcodes


def test_find_and_html():
    assert mailcodes.find("Dein Bestätigungscode: 482913") == "482913"
    assert mailcodes.find("123 456 ist dein Code") == "123 456"
    assert mailcodes.find("Rechnung Nr. 2026 vom Mai") == ""
    assert "Code: 7788" in mailcodes.html_text("<style>.a{color:#123456}</style><p>Code: 7788</p>")


def test_check(monkeypatch):
    monkeypatch.setattr(mailcodes.get_settings(), "mail_url", "http://mail")
    mailcodes._codes.clear(); mailcodes._seen.clear()
    now = int(time.time() * 1000)
    items = [
        {"id": "a", "subject": "Dein Anmeldecode", "snippet": "Hallo &amp; willkommen", "from": ["Epic Games"], "date": now - 5000},
        {"id": "b", "subject": "Code 111222", "snippet": "", "from": ["Ich"], "date": now},
        {"id": "c", "subject": "Code 333444", "snippet": "", "from": ["Alt"], "date": now - 600000},
        {"id": "d", "subject": "Hallo", "snippet": "Treffen um 1500", "from": ["Max"], "date": now},
    ]

    def handler(req: httpx.Request):
        if req.url.path == "/api/v1/threads":
            return httpx.Response(200, json={"items": items})
        if req.url.path == "/api/v1/threads/a":
            return httpx.Response(200, json={"messages": [{"subject": "Dein Anmeldecode", "text": "", "html": "<p>Dein Code lautet:</p><b>905 117</b>"}]})
        return httpx.Response(404)

    q = bus.subscribe()
    try:
        asyncio.run(_run(handler))
        assert [x["code"] for x in mailcodes.current()] == ["905 117"]
        assert q.get_nowait()["type"] == "mailcode"
    finally:
        bus.unsubscribe(q)


async def _run(handler):
    async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as c:
        await mailcodes.check(c)


def test_from_chats():
    mailcodes._codes.clear()
    now = time.time()
    iso = lambda t: time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(t))
    q = bus.subscribe()
    try:
        mailcodes.from_chats([
            {"id": "sms1", "title": "Amazon", "last": {"text": "Dein Amazon-Code: 554433", "mine": False, "at": iso(now - 10)}},
            {"id": "wa1", "title": "Max", "last": {"text": "Code 112233", "mine": True, "at": iso(now)}},
            {"id": "wa2", "title": "Alt", "last": {"text": "PIN 9876", "mine": False, "at": iso(now - 900)}},
        ])
        assert [(x["chat"], x["code"]) for x in mailcodes.current()] == [("sms1", "554433")]
        assert q.get_nowait()["type"] == "code"
        mailcodes.from_chats([{"id": "sms1", "title": "Amazon", "last": {"text": "Dein Amazon-Code: 554433", "at": iso(now - 10)}}])
        assert q.empty()   # schon gemeldet
    finally:
        bus.unsubscribe(q)
