#!/usr/bin/env python3
"""Setzt vor dem Bauen Paketname und Chats-Adresse ein (Platzhalter @PKG@, @CHATS_URL@, @OWN_DOMAIN@). So steht keine eigene
Domain im Repo – die Werte kommen aus den GitHub-Variablen ANDROID_PACKAGE und CHATS_URL (Settings → Secrets and variables →
Actions → Variables) oder beim lokalen Bauen aus der Umgebung.

  ANDROID_PACKAGE=com.example.chats CHATS_URL=https://chats.example.com python3 scripts/configure.py
"""
import os
import pathlib
import re
import sys
from urllib.parse import urlsplit

pkg = os.environ.get("ANDROID_PACKAGE", "").strip()
url = os.environ.get("CHATS_URL", "").strip().rstrip("/")
if not re.fullmatch(r"[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+", pkg):
    sys.exit("configure: ANDROID_PACKAGE fehlt oder ist kein Paketname (z. B. com.example.chats)")
host = urlsplit(url).hostname or ""
if not url.startswith("https://") or "." not in host:
    sys.exit("configure: CHATS_URL fehlt oder ist keine https-Adresse (z. B. https://chats.example.com)")
# eigene Seiten = die Domain der Chats-Adresse (chats.example.com -> example.com) samt Subdomains
own = ".".join(host.split(".")[-2:])
values = {"@PKG@": pkg, "@CHATS_URL@": url, "@OWN_DOMAIN@": own}
files = ["src-tauri/tauri.conf.json", "dist/index.html", *map(str, pathlib.Path("kotlin").glob("*.kt"))]
for f in files:
    p = pathlib.Path(f)
    t = p.read_text()
    for k, v in values.items():
        t = t.replace(k, v)
    p.write_text(t)
print(f"configure: {pkg}, {url} (eigene Domain {own})")
