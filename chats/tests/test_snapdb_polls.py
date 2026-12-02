"""Umfragen aus Beepers Datenbank (snapdb.polls): Zeilen lesen, Stimmen den Antworten zuordnen, „Du“ für die eigene Stimme."""
import json

from app import snapdb

POLL = {"question": "Eine Nacht oder 2 in Barcelona", "maxSelections": 1, "isFinal": False, "kind": "disclosed",
        "answers": [{"id": "6b86", "text": "1"}, {"id": "d473", "text": "2"}],
        "responses": {"6b86": ["@l8tenever:beeper.com"], "d473": ["@whatsapp_lid-1:beeper.local", "@whatsapp_lid-2:beeper.local"]}}


def test_parse_polls_only_p_lines():
    out = f"P:63144\t{json.dumps(POLL)}\n63145\t[]\nP:x\t{{}}\nP:7\tkaputt\n"
    assert list(snapdb.parse_polls(out)) == ["63144"]


def test_shape_poll_names_and_me():
    people = {"@whatsapp_lid-1:beeper.local": {"name": "Lena"}, "@l8tenever:beeper.com": {"name": "Simon", "self": True}}
    p = snapdb.shape_poll(POLL, people)
    assert p["q"] == "Eine Nacht oder 2 in Barcelona" and p["max"] == 1 and p["total"] == 3
    assert p["opts"][0] == {"t": "1", "n": 1, "me": True, "who": ["Du"]}
    assert p["opts"][1]["n"] == 2 and not p["opts"][1]["me"] and p["opts"][1]["who"] == ["Lena", "Jemand"]


def test_shape_poll_without_votes():
    p = snapdb.shape_poll({**POLL, "responses": {}, "maxSelections": 3}, {})
    assert p["total"] == 0 and p["max"] == 3 and all(o["n"] == 0 and o["who"] == [] for o in p["opts"])
