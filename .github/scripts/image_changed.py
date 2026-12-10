"""Muss dieses Image neu gebaut werden? (Schritt „Geändert?“ im Job image von docker-publish.yml)

Gebaut wird nur, wenn sich seit dem veröffentlichten `:latest` etwas geändert hat, das im Image landet. Sonst behält das Image
seine Prüfsumme und Watchtower / das Update-Tool startet den Dienst nicht neu.

  * Vergleichsstand: der Commit im Label org.opencontainers.image.revision des veröffentlichten `:latest` (nicht der letzte Push).
    So holt ein Push auch nach, was ein fehlgeschlagener oder abgebrochener Lauf davor nicht gebaut hat.
  * Was ins Image kommt, steht in den COPY/ADD-Zeilen des Dockerfiles (plus das Dockerfile selbst). Ändert man das Dockerfile,
    gilt die neue Liste automatisch, hier muss man nichts nachtragen.
  * Im Zweifel wird gebaut: kein Push auf main (manuell „Run workflow“, Tag), kein Image, kein Label, Commit nicht ladbar,
    Fehler beim Lesen (der Grund steht im Log), oder Änderung an .dockerignore.

Aufruf: image_changed.py <dockerfile> <image>   – schreibt build=true|false nach $GITHUB_OUTPUT.
Lokal testen: image_changed.py <dockerfile> - <alter-commit>   (vergleicht <alter-commit> mit HEAD, ohne Registry).
"""
import fnmatch
import json
import os
import shlex
import subprocess
import sys

ALWAYS = (".dockerignore",)   # ändert sich das, werden alle Images gebaut (dieses Skript ändert nichts am Inhalt der Images)
LABEL = "org.opencontainers.image.revision"


def run(*cmd: str) -> str:
    return subprocess.run(cmd, check=True, capture_output=True, text=True).stdout


def sources(dockerfile: str) -> list[str]:
    """Alle Pfade aus dem Build-Kontext, die COPY/ADD ins Image holen (ohne --from=, ohne URLs), plus das Dockerfile."""
    with open(dockerfile, encoding="utf-8") as f:
        text = f.read().replace("\\\r\n", " ").replace("\\\n", " ")
    out = [dockerfile]
    for line in text.splitlines():
        parts = line.strip().split(None, 1)
        if len(parts) < 2 or parts[0].upper() not in ("COPY", "ADD"):
            continue
        args = shlex.split(parts[1])
        if args and args[0].startswith("["):                       # JSON-Form: COPY ["a", "b"]
            args = json.loads(parts[1])
        if any(a.startswith("--from") for a in args):
            continue
        args = [a for a in args if not a.startswith("--")]
        for src in args[:-1]:
            if "://" in src:
                continue
            src = src.strip()
            while src.startswith("./"):
                src = src[2:]
            out.append(src.rstrip("/") or ".")
    return out


def hits(changed: list[str], srcs: list[str]) -> list[str]:
    found = []
    for path in changed:
        for src in srcs:
            if src == "." or path == src or path.startswith(src + "/") or fnmatch.fnmatch(path, src):
                found.append(path)
                break
    return found


def published_revision(image: str) -> str | None:
    """Commit, aus dem das veröffentlichte :latest gebaut wurde (Label von docker/metadata-action)."""
    # Docker will Kleinbuchstaben (das Repo heißt L8teNever/IDA-PA, metadata-action macht es beim Pushen auch klein)
    raw = run("docker", "buildx", "imagetools", "inspect", f"{image.lower()}:latest", "--format", "{{json .Image}}")
    data = json.loads(raw)
    configs = [data] if "config" in data else [v for v in data.values() if isinstance(v, dict)]   # Index: je Plattform eins
    for cfg in configs:
        rev = ((cfg.get("config") or {}).get("Labels") or {}).get(LABEL)
        if rev:
            return rev
    return None


def decide(dockerfile: str, image: str, old: str | None) -> tuple[bool, str]:
    if old is None:
        if os.environ.get("GITHUB_EVENT_NAME") != "push" or not os.environ.get("GITHUB_REF", "").startswith("refs/heads/"):
            return True, f"kein Branch-Push ({os.environ.get('GITHUB_EVENT_NAME')}, {os.environ.get('GITHUB_REF')}) – alles bauen"
        try:
            old = published_revision(image)
        except Exception as e:                                       # noch kein Image, keine Rechte, anderes Format …
            detail = (getattr(e, "stderr", "") or str(e)).strip().splitlines()
            return True, f"veröffentlichtes Image nicht lesbar ({e.__class__.__name__}: {detail[-1] if detail else ''}) – bauen"
        if not old:
            return True, f"kein Label {LABEL} am veröffentlichten Image – bauen"
        try:
            run("git", "fetch", "--quiet", "--depth=1", "origin", old)
        except subprocess.CalledProcessError:
            return True, f"Commit {old[:7]} nicht ladbar (Force-Push?) – bauen"
    try:
        changed = run("git", "diff", "--name-only", old, "HEAD").split()
    except subprocess.CalledProcessError:
        return True, f"Diff gegen {old[:7]} fehlgeschlagen – bauen"
    if always := [p for p in changed if p in ALWAYS]:
        return True, f"seit {old[:7]}: {', '.join(always)} geändert – alles bauen"
    found = hits(changed, sources(dockerfile))
    if found:
        more = f" (+{len(found) - 5})" if len(found) > 5 else ""
        return True, f"seit {old[:7]} geändert: {', '.join(found[:5])}{more} – bauen"
    return False, f"seit {old[:7]} nichts geändert, was ins Image kommt ({len(changed)} Dateien anderswo) – überspringen"


def main() -> None:
    dockerfile, image = sys.argv[1], sys.argv[2]
    old = sys.argv[3] if len(sys.argv) > 3 else None
    build, why = decide(dockerfile, image, old)
    print(f"{dockerfile}: {why}")
    if out := os.environ.get("GITHUB_OUTPUT"):
        with open(out, "a", encoding="utf-8") as f:
            f.write(f"build={'true' if build else 'false'}\n")


if __name__ == "__main__":
    main()
