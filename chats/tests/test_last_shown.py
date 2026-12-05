from app.api import last_shown


def m(i, ts, **kw):
    return {"id": i, "timestamp": ts, "type": kw.pop("type", "TEXT"), **kw}


def test_skips_deleted_and_shows_reaction():
    items = [m("1", "2026-12-02T08:45:05Z", text="Alles klar"), m("2", "2026-12-02T08:45:36Z", text="kein Stress", isDeleted=True),
             m("3", "2026-12-02T09:58:11Z", type="REACTION", linkedMessageID="1")]
    assert last_shown(items)["id"] == "3"


def test_reaction_on_deleted_or_unknown_is_skipped():
    items = [m("1", "2026-12-02T08:00:00Z", text="Hi"), m("2", "2026-12-02T08:01:00Z", text="weg", isDeleted=True),
             m("3", "2026-12-02T08:02:00Z", type="REACTION", linkedMessageID="2"), m("4", "2026-12-02T08:03:00Z", type="REACTION", linkedMessageID="99")]
    assert last_shown(items)["id"] == "1"


def test_locally_gone():
    items = [m("1", "2026-12-02T08:00:00Z", text="Hi"), m("2", "2026-12-02T08:01:00Z", text="Sticker")]
    assert last_shown(items, {"2"})["id"] == "1"
    assert last_shown([]) is None


def test_bruecken_hinweise_im_einzelchat_zaehlen_nicht():
    """Snapchat/SMS: „invited / joined / removed“ im Einzelchat ist nur die Brücke – in Gruppen sind die Hinweise echt."""
    noise = [{"id": str(i + 2), "timestamp": f"2026-12-03T18:34:0{i}Z", "text": f"Nils {t} the chat"} for i, t in enumerate(("was invited to", "joined", "was removed from"))]
    items = [{"id": "1", "timestamp": "2026-12-01T10:00:00Z", "type": "TEXT", "text": "Hi", "isDeleted": False}, *noise]
    assert last_shown(items, single=True)["id"] == "1" and last_shown(items)["id"] == "4"
    said = {"id": "9", "timestamp": "2026-12-04T10:00:00Z", "type": "TEXT", "text": "Tom joined the chat", "isDeleted": False}   # selbst geschrieben
    assert last_shown([*items, said], single=True)["id"] == "9"
