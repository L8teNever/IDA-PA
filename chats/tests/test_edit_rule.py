from app.api import edit_rule


def test_edit_rule_networks():
    assert edit_rule(None) is None
    assert edit_rule({"reply": 2, "delete": 2}) == {"ok": False, "age": 0, "count": 0}   # Snapchat: kein „edit“
    assert edit_rule({"edit": 2, "editMaxAge": 900}) == {"ok": True, "age": 900, "count": 0}   # WhatsApp
    assert edit_rule({"edit": 2, "editMaxAge": 900, "editMaxCount": 5}) == {"ok": True, "age": 900, "count": 5}   # Instagram
    assert edit_rule({"edit": 0})["ok"] is False
