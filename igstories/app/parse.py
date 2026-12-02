"""Instagram-Antworten (Story-Leiste, reels_media) in schlichte Daten umwandeln – ohne Netz, damit es sich testen lässt."""
from typing import Any


def _best(cands: list[dict]) -> dict:
    """Größte Fassung (Instagram liefert mehrere Auflösungen, meist die größte zuerst)."""
    cands = [c for c in cands or [] if isinstance(c, dict) and c.get("url")]
    return max(cands, key=lambda c: int(c.get("width") or 0) * int(c.get("height") or 0), default={})


def tray(data: Any) -> list[dict]:
    """Story-Leiste: wer gerade Storys hat (Benutzername, pk, neueste Story, Enge-Freunde-Story dabei)."""
    out = []
    reels = (data.get("tray") or []) if isinstance(data, dict) else []
    for reel in reels:
        if not isinstance(reel, dict):
            continue
        u = reel.get("user") or {}
        name = str(u.get("username") or "").lower()
        pk = str(u.get("pk") or u.get("pk_id") or reel.get("id") or "")
        if not name or not pk.isdigit():
            continue
        latest = int(reel.get("latest_reel_media") or 0)
        out.append({"username": name, "pk": pk, "full_name": u.get("full_name") or "", "latest": latest,
                    "pic": str(u.get("profile_pic_url") or ""),
                    # in der Instagram-App (oder sonstwo) schon bis zur neuesten Story angesehen – IDA selbst meldet nie „gesehen“
                    "seen": bool(latest) and int(reel.get("seen") or 0) >= latest,
                    "close": bool(reel.get("has_besties_media") or reel.get("contains_viewable_close_friends_media"))})
    return out


def item(itm: dict, user: dict) -> dict | None:
    """Eine Story (Bild oder Video) mit allem, was IDA Chats zeigt."""
    if not isinstance(itm, dict):
        return None
    pk = str(itm.get("pk") or str(itm.get("id") or "").split("_")[0] or "")
    taken = int(itm.get("taken_at") or 0)
    if not pk.isdigit() or not taken:
        return None
    img = _best((itm.get("image_versions2") or {}).get("candidates") or [])
    vid = _best(itm.get("video_versions") or []) if int(itm.get("media_type") or 1) == 2 else {}
    if not img.get("url") and not vid.get("url"):
        return None
    cap = itm.get("caption") or {}
    return {
        "pk": pk,
        "username": str(user.get("username") or "").lower(),
        "user_pk": str(user.get("pk") or user.get("pk_id") or ""),
        "full_name": user.get("full_name") or "",
        "taken_at": taken,
        "expires_at": int(itm.get("expiring_at") or 0) or taken + 24 * 3600,
        "kind": "video" if vid.get("url") else "image",
        "close": itm.get("audience") == "besties" or bool(itm.get("is_bestie")) or bool(itm.get("close_friend_badge")),
        "caption": (cap.get("text") if isinstance(cap, dict) else "") or "",
        "img_url": img.get("url") or "",
        "vid_url": vid.get("url") or "",
        "w": int(itm.get("original_width") or img.get("width") or 0),
        "h": int(itm.get("original_height") or img.get("height") or 0),
        "duration": float(itm.get("video_duration") or 0),
    }


def reels(data: Any) -> dict[str, list[dict]]:
    """Antwort von feed/reels_media: pro Nutzer-pk seine aktuellen Storys (fehlt ein Nutzer, hat er gerade keine)."""
    raw = (data or {}).get("reels") if isinstance(data, dict) else None
    if isinstance(raw, list):
        raw = {str((r.get("user") or {}).get("pk") or r.get("id")): r for r in raw if isinstance(r, dict)}
    out: dict[str, list[dict]] = {}
    for key, reel in (raw or {}).items():
        if not isinstance(reel, dict):
            continue
        user = reel.get("user") or {}
        pk = str(user.get("pk") or user.get("pk_id") or key)
        out[pk] = [s for s in (item(i, user) for i in reel.get("items") or []) if s]
    return out
