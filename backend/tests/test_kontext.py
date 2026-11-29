"""Kontext-Chats: Kontext-Links (/k/…), Board-Chats (Smart Board im Wiki) und Idas board_*-Tools."""
import json

from .conftest import chat
from .test_voice import SECRET

API = "/api/v1"


def said(ev) -> str:
    return "".join(e.get("text", "") for e in ev)


def _tool(client, name: str, args: dict) -> dict:
    out = said(chat(client, text=f"TOOL {name} {json.dumps(args, ensure_ascii=False)}"))
    return json.loads(out[out.index("{"):out.rindex("}") + 1])


def test_kontext_link_oeffnen_und_kontext_im_prompt(client):
    made = _tool(client, "kontext_link_erstellen", {"titel": "Zahnarzt 12.12.", "kontext": "Dr. Weber, Raum 3, Röntgenbild mitbringen"})
    assert made["ok"] and made["link"]["url"].endswith(made["link"]["url"].rsplit("/k/", 1)[1])
    token = made["link"]["url"].rsplit("/k/", 1)[1]
    first = client.post(f"{API}/kontext/{token}/open").json()
    again = client.post(f"{API}/kontext/{token}/open").json()
    assert first["chat_id"] == again["chat_id"]
    c = client.get(f"{API}/chats/{first['chat_id']}").json()
    assert c["context"] is True and c["context_board"] is None
    out = said(chat(client, chat_id=first["chat_id"], text="SHOWSYS wann?"))
    assert "Röntgenbild mitbringen" in out and "KONTEXT DIESES CHATS" in out
    links = client.get(f"{API}/kontext").json()["links"]
    l = next(x for x in links if x["token"] == token)
    assert l["geoeffnet"] == 2 and not l["abgelaufen"] and l["ablauf"]
    assert client.patch(f"{API}/kontext/{l['id']}", json={"ablauf": "nie"}).json()["ablauf"] is None
    assert client.delete(f"{API}/kontext/{l['id']}").json()["ok"]
    assert client.post(f"{API}/kontext/{token}/open").status_code == 404


def test_board_chat_kennt_das_board(client, wiki):
    a = client.post(f"{API}/kontext/board/b1", json={"title": "Projektarbeit"}).json()
    b = client.post(f"{API}/kontext/board/b1", json={"title": "Projektarbeit"}).json()
    assert a["chat_id"] == b["chat_id"] and a["live_url"] in (None, f"/live?k={a['chat_id']}")   # ohne IDA_PUBLIC_URL: keine Links
    assert client.post(f"{API}/kontext/board/b%20x!", json={}).status_code == 400
    c = client.get(f"{API}/chats/{a['chat_id']}").json()
    assert c["context"] is True and c["context_board"] == "b1" and c["title"] == "Board: Projektarbeit"
    wiki.clear()
    out = said(chat(client, chat_id=a["chat_id"], text="SHOWSYS was ist dringend?"))
    assert "SMART BOARD (id b1)" in out and "Themenblatt" in out and "plan.pdf" in out
    assert wiki.last("/boards/b1")["method"] == "GET"   # bei jeder Antwort frisch geholt


def test_live_gespraech_aus_kontext_chat(client, wiki):
    cid = client.post(f"{API}/kontext/board/b1", json={"title": "Projektarbeit"}).json()["chat_id"]
    r = client.post(f"{API}/voice/internal/start", headers=SECRET,
                    json={"call_id": "ckontext1", "direction": "web", "owner": True, "resume": f"k-{cid}"}).json()
    assert "Themenblatt" in r["context"] and "live mit dir" in r["context"]
    client.post(f"{API}/voice/internal/finish", headers=SECRET, json={
        "call_id": "ckontext1", "direction": "web", "transcript": [{"who": "user", "text": "Was ist mit dem Themenblatt?"},
                                                                  {"who": "stella", "text": "Das muss bis zum 12.12. fertig sein."}]})
    msgs = client.get(f"{API}/chats/{cid}").json()["messages"]
    assert any(m["text"] == "Das muss bis zum 12.12. fertig sein." for m in msgs)   # Mitschrift landet im Board-Chat


def test_board_tools(client, wiki):
    wiki.clear()
    assert _tool(client, "board_liste", {})["boards"][0]["id"] == "b1"
    assert wiki.last("/boards")["headers"]["x-wiki-by"] == "ida"
    got = _tool(client, "board_lesen", {"id": "b1"})
    assert got["files"] == ["plan.pdf"] and "Themenblatt" in got["content"]
    made = _tool(client, "board_erstellen", {"auftrag": "Alles zum Umzug", "titel": "Umzug"})
    assert made["ok"] and made["id"] == "b2"
    assert wiki.last("/boards")["body"] == {"title": "Umzug", "prompt": "Alles zum Umzug", "model": None}
    ch = _tool(client, "board_aendern", {"id": "b1", "ergaenzen": "## Neu\n- Punkt"})
    assert ch["ok"] and ch["geaendert"] == ["content"]
    patch = wiki.last("/boards/b1")["body"]
    assert patch["content"].startswith("## Fristen") and patch["content"].rstrip().endswith("- Punkt")
    assert "error" in _tool(client, "board_aendern", {"id": "b1"})
    assert _tool(client, "board_aktualisieren", {"id": "b1"})["gestartet"] is True
    assert _tool(client, "board_loeschen", {"id": "b1"})["ok"]
    assert "error" in _tool(client, "board_lesen", {"id": "nix"})
