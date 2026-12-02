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
