"""Rechnet die reinen Funktionen aus api.py, org.py, groupav.py, html für tests/diff_py.rs: liest {"cases": [{"fn", "args"}]} von stdin und schreibt
die Ergebnisse als JSON-Liste auf stdout. Dasselbe rechnet Rust; der Test vergleicht (Plan 6.1: gleichwertige Rust-Tests)."""
import base64
import difflib
import html
import json
import math
import os
import sys
import tempfile
from urllib.parse import quote

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", ".."))
os.environ.setdefault("DATA_DIR", tempfile.mkdtemp())
from app import api, groupav, org  # noqa: E402


def members(ms):
    return [{"key": m.get("key"), "name": m.get("name"), "img": (base64.b64decode(m["img"][0]), m["img"][1]) if m.get("img") else None} for m in ms]


def run(fn, a):
    if fn == "parse_chats":
        items, nxt = api.parse_chats(a[0])
        return {"items": items, "next": nxt}
    if fn == "plain":
        return api.plain(a[0])
    if fn == "emoticons":
        return api.emoticons(a[0])
    if fn == "media_src":
        return api.media_src(a[0])
    if fn == "is_system":
        return api.is_system(a[0])
    if fn == "is_member_noise":
        return api.is_member_noise(a[0])
    if fn == "is_poll":
        return api.is_poll(a[0])
    if fn == "is_snap":
        return api.is_snap(a[0])
    if fn == "real_edit":
        return api.real_edit(a[0])
    if fn == "caps_edit":
        return api.caps_edit(a[0])
    if fn == "edit_rule":
        return api.edit_rule(a[0])
    if fn == "ro_kind":
        return api.ro_kind(a[0])
    if fn == "kind":
        return api.kind(a[0])
    if fn == "reactions":
        return api.reactions(a[0], set(a[1]))
    if fn == "seen_by":
        return api.seen_by(a[0], set(a[1]), a[2])
    if fn == "message":
        return api.message(a[0], set(a[1]), a[2])
    if fn == "preview":
        return api.preview(a[0], a[1])
    if fn == "last_shown":
        return api.last_shown(a[0], set(a[1]), a[2])
    if fn == "uniq_links":
        return api.uniq_links(a[0])
    if fn == "norm_name":
        return org.norm_name(a[0])
    if fn == "net_key":
        return org.net_key(a[0])
    if fn == "score":
        s, why = org._score({"norm": a[0], "type": a[1]}, {"norm": a[2], "type": a[3]})
        return [s, why]
    if fn == "suggest":
        return org.suggest(a[0], set(a[1]), {tuple(x) for x in a[2]})
    if fn == "ratio":
        return difflib.SequenceMatcher(None, a[0], a[1]).ratio()
    if fn == "unescape":
        return html.unescape(a[0])
    if fn == "quote":
        return quote(a[0], safe="")
    if fn == "render":
        return groupav.render(members(a[0]), a[1]).decode()
    if fn == "pack":
        return [list(x) for x in groupav.pack(tuple(a[0]), a[1])]
    if fn == "hypot":
        return math.hypot(*a[0])
    if fn == "sum":
        return sum(a[0])
    if fn == "looks_ok":
        return api.looks_ok(a[0])
    if fn == "is_question":
        return api.is_question(a[0])
    if fn == "word_parts":
        return api.word_parts(a[0], a[1])
    if fn == "with_qmark":
        return api.with_qmark(a[0], a[1])
    if fn == "skip_words":
        return api.WORD.findall(api.SKIP.sub(" ", a[0]))
    if fn == "ratio_nojunk":
        return difflib.SequenceMatcher(None, a[0], a[1], autojunk=False).ratio()
    if fn == "repr":
        return str(a[0])
    if fn == "with_mentions":
        return api.with_mentions(a[0], [api.Mention(**m) for m in a[1]])
    if fn == "what":
        from app import live
        return live._what(a[0])
    if fn == "enc_dec":
        return api._dec(api._enc(a[0]))
    raise SystemExit(f"unbekannte Funktion {fn}")


out = []
for c in json.load(sys.stdin)["cases"]:
    try:
        out.append({"ok": run(c["fn"], c["args"])})
    except Exception as e:  # noqa: BLE001
        out.append({"err": e.__class__.__name__})
json.dump(out, sys.stdout, ensure_ascii=False)
