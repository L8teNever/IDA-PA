#!/usr/bin/env python3
"""Setzt vor dem Bauen den Paketnamen ein (Platzhalter @PKG@). Er kommt aus der GitHub-Variable INFO_ANDROID_PACKAGE – fehlt sie,
aus ANDROID_PACKAGE (IDA Chats) mit „.info“ dahinter. Die Server-Adresse steht nicht in der App: sie kommt beim Koppeln aus dem QR-Code.

  INFO_ANDROID_PACKAGE=com.example.chats.info python3 scripts/configure.py
"""
import os
import pathlib
import re
import sys

pkg = os.environ.get("INFO_ANDROID_PACKAGE", "").strip()
if not pkg and os.environ.get("ANDROID_PACKAGE", "").strip():
    pkg = os.environ["ANDROID_PACKAGE"].strip() + ".info"
if not re.fullmatch(r"[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+", pkg):
    sys.exit("configure: INFO_ANDROID_PACKAGE (oder ANDROID_PACKAGE) fehlt oder ist kein Paketname (z. B. com.example.info)")
for p in [pathlib.Path("src-tauri/tauri.conf.json"), *pathlib.Path("kotlin").glob("*.kt")]:
    p.write_text(p.read_text().replace("@PKG@", pkg))
print(f"configure: {pkg}")
