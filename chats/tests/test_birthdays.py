import datetime as dt

from app import birthdays as b


def k(name, tel=(), geb=None, tage=(), spitz=(), mails=()):
    return {"name": name, "telefonnummern": list(tel), "emails": list(mails), "spitznamen": list(spitz),
            **({"geburtstag": geb} if geb else {}), "besondere_tage": list(tage)}


def chat(cid, title, phone="", name="", email=""):
    return {"id": cid, "title": title, "people": [{"name": name or title, "phone": phone, "email": email}]}


T = dt.date(2026, 12, 5)


def test_phone_key():
    assert b.phone_key("+49 176 1234567") == b.phone_key("0176 1234567") == b.phone_key("0049-176/1234567") == b.phone_key("+49 0176 1234567") == "491761234567"


def test_next_date_jahreswechsel_und_schalttag():
    assert b.next_date(12, 5, T) == T
    assert b.next_date(1, 3, dt.date(2026, 12, 30)) == dt.date(2027, 1, 3)
    assert b.next_date(2, 29, dt.date(2027, 1, 1)) == dt.date(2027, 2, 28)
    assert b.next_date(2, 29, dt.date(2028, 1, 1)) == dt.date(2028, 2, 29)


def test_match_nummer_alter_und_reihenfolge():
    cs = [k("Paskal Muster", ["+49 176 1112223"], {"tag": 9, "monat": 12, "jahr": 2008}),
          k("Oma", ["07361 55555"], {"tag": 5, "monat": 12}, [{"tag": 1, "monat": 1, "art": "Jahrestag"}])]
    out = b.match(cs, [chat("wa1", "Paskal", "01761112223"), chat("wa2", "Oma Erna", "+49736155555"), chat("x", "Fremd", "+491700000000")], T)
    assert [x["name"] for x in out] == ["Oma", "Paskal Muster"]
    oma, pas = out
    assert oma["chats"] == ["wa2"] and oma["days"][0] == {"art": "Geburtstag", "day": 5, "month": 12, "date": "2026-12-05", "in_days": 0}
    assert oma["days"][1]["date"] == "2027-01-01" and oma["days"][1]["art"] == "Jahrestag"
    assert pas["days"][0]["in_days"] == 4 and pas["days"][0]["years"] == 18


def test_match_name_nur_eindeutig():
    cs = [k("Lena Maier", geb={"tag": 1, "monat": 3}), k("Max", geb={"tag": 2, "monat": 3}), k("Max", geb={"tag": 3, "monat": 3}),
          k("Tim Roth", geb={"tag": 4, "monat": 3}, spitz=["timmy"])]
    out = b.match(cs, [chat("ig1", "lena maier"), chat("sc1", "Max"), chat("sc2", "Timmy"), chat("sc3", "Lena")], T)
    assert {x["name"]: x["chats"] for x in out} == {"Lena Maier": ["ig1"], "Tim Roth": ["sc2"]}


def test_jahr_platzhalter_ohne_alter():
    out = b.match([k("A", ["0170 1234567"], {"tag": 6, "monat": 12, "jahr": 1604})], [chat("c", "A", "+491701234567")], T)
    assert "years" not in out[0]["days"][0] and "year" not in out[0]["days"][0]


def test_mehrdeutige_nummer_kein_treffer():
    cs = [k("A", ["0170 1234567"], {"tag": 6, "monat": 12}), k("B", ["0170 1234567"], {"tag": 7, "monat": 12})]
    assert b.match(cs, [chat("c", "X", "+491701234567")], T) == []


def test_doppelter_kontakt_gleiche_tage_zaehlt_einmal():
    cs = [k("Marie", ["+4917650135428"], {"tag": 1, "monat": 1, "jahr": 2009}), k("Marie", ["+49 176 50135428"], {"tag": 1, "monat": 1, "jahr": 2009})]
    out = b.match(cs, [chat("c", "Marie", "+4917650135428")], T)
    assert len(out) == 1 and out[0]["chats"] == ["c"]


def test_juengstes_jahr_ist_eintragsjahr():
    out = b.match([k("A", ["0170 1234567"], {"tag": 6, "monat": 12, "jahr": 2024})], [chat("c", "A", "+491701234567")], T)
    assert "years" not in out[0]["days"][0]
