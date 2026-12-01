"""Sofia Notes → IDA: die KI im Heft darf die Modelle der IDA-Accounts nutzen (Claude, Antigravity).

Notes läuft in einem eigenen Stack (SOFIA-Repo, notes/) und fragt hier mit `Bearer NOTES_IDA_TOKEN` an.
Ohne Token ist alles aus. Wie bei Smart Copy: passender Account, bei Limit der nächste. Der Lauf hat
keine Werkzeuge und ein leeres Arbeitsverzeichnis (runner.py); das Bild der Markierung geht als Anhang mit.
"""
import base64
import binascii
import hmac
import logging
import tempfile
from pathlib import Path

from fastapi import APIRouter, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel, Field

from ..config import get_settings
from ..db import session_scope
from ..services import providers
from ..services.claude import runner
from ..services.claude.runner import RunSpec

router = APIRouter(prefix="/api/v1/ext/notes", tags=["notes"], include_in_schema=False)
log = logging.getLogger("ida.notes")

MAX_IMAGE = 8_000_000  # Zeichen der data-URI (~6 MB Bild)
MIMES = {"image/jpeg": ".jpg", "image/png": ".png", "image/webp": ".webp"}


def _authorized(request: Request) -> bool:
    tok = get_settings().notes_ida_token
    h = request.headers.get("authorization", "")
    got = h[7:].strip() if h.lower().startswith("bearer ") else ""
    return bool(tok) and hmac.compare_digest(got.encode(), tok.encode())


def _denied() -> JSONResponse:
    return JSONResponse({"detail": "Nicht erlaubt"}, status_code=401)


@router.get("/models")
async def models(request: Request):
    """{models: [{id, label}], default} – alle Modelle, die die Accounts gerade können."""
    if not _authorized(request):
        return _denied()
    async with session_scope() as db:
        ids = await providers.model_list(db)
        names = await providers.model_names(db)
    return {"models": [{"id": m, "label": names.get(m) or m} for m in dict.fromkeys(ids)], "default": get_settings().cheap_model}


class Turn(BaseModel):
    role: str = "user"
    text: str = Field(default="", max_length=30_000)
    image: str | None = Field(default=None, max_length=MAX_IMAGE)


class Ask(BaseModel):
    model: str = Field(min_length=1, max_length=80)
    system: str = Field(default="", max_length=8000)
    turns: list[Turn] = Field(min_length=1, max_length=24)


def _image_file(uri: str, tmp: Path) -> dict | None:
    head, _, b64 = uri.partition(",")
    mime = head[5:].split(";")[0] if head.startswith("data:") else ""
    if mime not in MIMES or not b64:
        return None
    try:
        raw = base64.b64decode(b64, validate=False)
    except (binascii.Error, ValueError):
        return None
    path = tmp / f"markierung{MIMES[mime]}"
    path.write_bytes(raw)
    return {"kind": "image", "mime": mime, "path": str(path), "name": path.name}


def _prompt(turns: list[Turn]) -> str:
    """Der Verlauf als ein Text (ein Lauf = eine Nachricht); die neueste Frage zuletzt."""
    if len(turns) == 1:
        return turns[0].text
    lines = ["Bisheriges Gespräch:"]
    for t in turns[:-1]:
        lines.append(("KI: " if t.role == "model" else "Simon: ") + t.text)
    lines += ["", "Neue Nachricht von Simon:", turns[-1].text]
    return "\n".join(lines)


@router.post("/ask")
async def ask(request: Request, body: Ask):
    """{ok, text, model, account} oder {ok: false, error}. error: unknown_model | no_account | limit | failed"""
    if not _authorized(request):
        return _denied()
    if not providers.known_model(body.model):
        return {"ok": False, "error": "unknown_model"}
    with tempfile.TemporaryDirectory(prefix="ida-notes-") as d:
        img = next((t.image for t in body.turns if t.image), None)
        att = _image_file(img, Path(d)) if img else None
        prompt = _prompt(body.turns)
        async with session_scope() as db:
            accs = [a for a in await providers.accounts_for(db, body.model) if providers.logged_in(a)]
        if not accs:
            return {"ok": False, "error": "no_account"}
        hit_limit = False
        for acc in accs:
            if await providers.exhausted(acc):
                hit_limit = True
                continue
            out = await runner.run(RunSpec(model=body.model, account=acc, prompt=prompt, system=body.system,
                                           attachments=[att] if att else [], effort="low"))
            if out.ok and out.text.strip():
                return {"ok": True, "text": out.text.strip(), "model": body.model, "account": acc.name}
            if not out.limit_hit:
                log.info("Notes-KI ohne Antwort (%s, %s): %s", body.model, acc.name, out.text[:200])
                return {"ok": False, "error": "failed", "detail": out.text[:300]}
            hit_limit = True
    return {"ok": False, "error": "limit" if hit_limit else "failed"}
