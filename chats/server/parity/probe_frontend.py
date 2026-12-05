"""Fragt einen laufenden Chats-Server (Python oder Rust) nach der Oberfläche und gibt Status, Header und Körper-Hash aus.
Aufruf: probe_frontend.py http://127.0.0.1:8000 > ausgabe.txt – zwei Ausgaben mit diff vergleichen."""
import hashlib
import sys

import httpx

base = sys.argv[1].rstrip("/")
c = httpx.Client(base_url=base, follow_redirects=False, timeout=10)
ver = c.get("/version").json()["v"]
KEEP = ("content-type", "cache-control", "etag", "last-modified", "allow", "content-range", "accept-ranges", "location", "content-length")


def show(method, path, **kw):
    r = c.request(method, path, **kw)
    h = {k: r.headers[k] for k in KEEP if k in r.headers}
    if "last-modified" in h:
        h["last-modified"] = "<gesetzt>"
    body = hashlib.sha1(r.content).hexdigest()[:10] if r.content else "-"
    snippet = r.content[:80].decode("utf8", "replace").replace("\n", " ") if r.headers.get("content-type", "").startswith(("application/json", "text/plain")) else ""
    print(method, path.replace(ver, "VER"), r.status_code, sorted(h.items()), body, snippet)
    return r


P = []
for p in ("/", "/chat/1", "/chat/ida", "/irgendwas/tief/drin", "/version", "/manifest.webmanifest", "/sw.js", "/api/v1/health", "/api/nope", "/api/", "/s/x", "/s/", f"/s/{ver}", f"/s/{ver}/",
          f"/s/{ver}/app.js", f"/s/{ver}/app.css", f"/s/{ver}/index.html", f"/s/{ver}/sw.js", f"/s/{ver}/nichtda.js", f"/s/{ver}/icons", f"/s/{ver}/icons/", f"/s/{ver}/icons/icon-192.png",
          f"/s/{ver}/shared/css/tokens.css", f"/s/{ver}/shared/css/nichtda.css", f"/s/{ver}/shared/fonts/GoogleSansFlex-latin.woff2", f"/s/{ver}/shared/js/shell.js", f"/s/{ver}/shared/js",
          f"/s/{ver}/shared/x.js", "/s/0000000000/app.js", f"/s/{ver}/../app.js", f"/s/{ver}/%2e%2e/index.html", f"/s/{ver}//app.js", "/icons/icon-192.png", "/icons/nichtda.png", "/icons", "/icons/",
          "/icons/../app.js", "/icons/%2e%2e/app.js", "/icons//icon-192.png", f"/s/{ver}/app%2ejs", f"/s/{ver}/a%00b"):
    P.append(("GET", p, {}))
for p in ("/", "/chat/1", "/sw.js", "/version", f"/s/{ver}/app.js", "/icons/icon-192.png", "/api/v1/health"):
    P.append(("HEAD", p, {}))
for m in ("POST", "PUT", "DELETE", "OPTIONS"):
    for p in ("/", "/chat/1", "/sw.js", "/version", "/api/nope", f"/s/{ver}/app.js", "/icons/icon-192.png", "/api/v1/health"):
        P.append((m, p, {}))
r = c.get(f"/s/{ver}/app.js")
etag, lm = r.headers.get("etag"), r.headers.get("last-modified")
P.append(("GET", f"/s/{ver}/app.js", {"headers": {"if-none-match": etag}}))
P.append(("GET", f"/s/{ver}/app.js", {"headers": {"if-none-match": '"x"'}}))
P.append(("GET", f"/s/{ver}/app.js", {"headers": {"if-modified-since": lm}}))
P.append(("GET", f"/s/{ver}/app.js", {"headers": {"if-none-match": etag, "if-modified-since": "Thu, 01 Jan 1970 00:00:00 GMT"}}))
for rng in ("bytes=0-9", "bytes=5-", "bytes=-5", "bytes=0-0,5-9", "bytes=99999999-", "bytes=9-3", "items=0-3", "bytes=0-9999999999"):
    P.append(("GET", f"/s/{ver}/app.js", {"headers": {"range": rng}}))
    P.append(("GET", "/icons/icon-192.png", {"headers": {"range": rng}}))
P.append(("GET", f"/s/{ver}/app.js", {"headers": {"range": "bytes=0-9", "if-range": etag}}))
P.append(("GET", f"/s/{ver}/app.js", {"headers": {"range": "bytes=0-9", "if-range": '"x"'}}))
P.append(("HEAD", f"/s/{ver}/app.js", {"headers": {"range": "bytes=0-9"}}))
for m, p, kw in P:
    show(m, p, **kw)
