"""Gruppenbild für Gruppen ohne eigenes Bild: die Mitglieder als runde Bilder bzw. Buchstaben, dicht in einen großen Kreis gepackt
(wie der Kreis-Collage-Generator). Die Anordnung passt sich der Anzahl an und ist je Gruppe fest (gleicher Seed = gleiches Bild)."""
from __future__ import annotations

import base64
import hashlib
import math
import random
from functools import lru_cache
from xml.sax.saxutils import escape

SIZE = 100            # viewBox 100×100, großer Kreis r=50
MAX_PEOPLE = 8        # mehr wird im kleinen Profilbild unlesbar
BG = "#242629"
GAP = 0.97            # kleiner Abstand zwischen den Kreisen, damit sie sich auf dem dunklen Grund abheben
WEIGHTS = (0.8, 1.1, 1.45)   # S / M / L
COLORS = ("#6366f1", "#8b5cf6", "#ec4899", "#f43f5e", "#f97316", "#f59e0b", "#10b981", "#14b8a6", "#06b6d4", "#3b82f6", "#84cc16", "#a855f7")


def _rng(seed: str) -> random.Random:
    return random.Random(int(hashlib.sha1(seed.encode()).hexdigest()[:12], 16))


@lru_cache(maxsize=256)
def pack(weights: tuple[float, ...], seed: str = "") -> tuple[tuple[float, float, float], ...]:
    """Kreise (x, y, r) im Einheitskreis, ohne Überlappung. Die Physik schiebt Überlappungen auseinander und vergrößert die Kreise,
    solange Platz ist; am Ende wird so skaliert, dass garantiert nichts überlappt oder über den Rand ragt."""
    n = len(weights)
    if n == 0:
        return ()
    if n == 1:
        return ((0.0, 0.0, 1.0),)
    rnd = _rng(seed)
    order = sorted(range(n), key=lambda i: -weights[i])   # große Kreise innen anfangen
    ang0 = rnd.random() * math.tau
    pos = [[0.0, 0.0] for _ in range(n)]
    for k, i in enumerate(order):
        a, d = ang0 + k * 2.39996, 0.6 * math.sqrt((k + 0.5) / n)   # Sonnenblumen-Spirale
        pos[i] = [d * math.cos(a), d * math.sin(a)]
    s = math.sqrt(0.75 / sum(w * w for w in weights))
    for _ in range(600):
        worst = 0.0
        for i in range(n):
            for j in range(i + 1, n):
                dx, dy = pos[j][0] - pos[i][0], pos[j][1] - pos[i][1]
                d = math.hypot(dx, dy) or 1e-6
                m = (weights[i] + weights[j]) * s - d
                if m > 0:
                    worst = max(worst, m)
                    ux, uy = dx / d, dy / d
                    wi = weights[j] / (weights[i] + weights[j])   # der kleinere Kreis weicht mehr aus
                    pos[i][0] -= ux * m * wi
                    pos[i][1] -= uy * m * wi
                    pos[j][0] += ux * m * (1 - wi)
                    pos[j][1] += uy * m * (1 - wi)
        for i in range(n):
            d = math.hypot(*pos[i])
            m = d + weights[i] * s - 1
            if m > 0:
                worst = max(worst, m)
                f = (d - m) / d if d > 1e-9 else 0
                pos[i][0] *= f
                pos[i][1] *= f
            else:   # leicht zur Mitte ziehen, damit der Haufen kompakt bleibt
                pos[i][0] *= 0.995
                pos[i][1] *= 0.995
        s *= 0.997 if worst > 1e-4 else 1.004
    # sicherer Maßstab aus den Endpositionen
    best = min((1 - math.hypot(*pos[i])) / weights[i] for i in range(n))
    for i in range(n):
        for j in range(i + 1, n):
            best = min(best, math.hypot(pos[j][0] - pos[i][0], pos[j][1] - pos[i][1]) / (weights[i] + weights[j]))
    best = max(best, 0.01)
    # Haufen in die Mitte rücken und so weit vergrößern, wie der große Kreis es erlaubt
    cx = sum(p[0] for p in pos) / n
    cy = sum(p[1] for p in pos) / n
    reach = max(math.hypot(pos[i][0] - cx, pos[i][1] - cy) + weights[i] * best for i in range(n))
    k = 1 / reach if reach > 0 else 1
    if any(math.hypot(pos[i][0] - cx, pos[i][1] - cy) * k + weights[i] * best * k > 1 + 1e-9 for i in range(n)):
        cx = cy = 0.0
        k = 1.0
    return tuple(((pos[i][0] - cx) * k, (pos[i][1] - cy) * k, weights[i] * best * k) for i in range(n))


def initial(name: str) -> str:
    for ch in (name or "").strip():
        if ch.isalnum():
            return ch.upper()
    return "?"


def color(key: str) -> str:
    return COLORS[int(hashlib.sha1(key.encode()).hexdigest()[:8], 16) % len(COLORS)]


def render(members: list[dict], seed: str = "") -> bytes:
    """members: [{"key", "name", "img": (bytes, mime) | None}] → SVG. Mitglieder ohne Bild bekommen ihren Buchstaben auf Farbe."""
    members = members[:MAX_PEOPLE]
    rnd = _rng(seed + "|w")
    weights = tuple(rnd.choice(WEIGHTS) for _ in members) if len(members) > 1 else (1.0,) * len(members)
    circles = pack(weights, seed)
    defs, body = [], []
    half = SIZE / 2
    for k, ((x, y, r), m) in enumerate(zip(circles, members)):
        cx, cy, rr = half + x * half, half + y * half, r * half * (GAP if len(members) > 1 else 1)
        defs.append(f'<clipPath id="c{k}"><circle cx="{cx:.2f}" cy="{cy:.2f}" r="{rr:.2f}"/></clipPath>')
        if m.get("img"):
            data, mime = m["img"]
            href = f"data:{mime};base64,{base64.b64encode(data).decode()}"
            body.append(f'<image x="{cx - rr:.2f}" y="{cy - rr:.2f}" width="{2 * rr:.2f}" height="{2 * rr:.2f}" '
                        f'preserveAspectRatio="xMidYMid slice" clip-path="url(#c{k})" href="{href}"/>')
        else:
            body.append(f'<circle cx="{cx:.2f}" cy="{cy:.2f}" r="{rr:.2f}" fill="{color(m.get("key") or m.get("name") or str(k))}"/>'
                        f'<text x="{cx:.2f}" y="{cy:.2f}" font-size="{rr * 1.05:.2f}" text-anchor="middle" dominant-baseline="central" '
                        f'fill="#fff" font-weight="700" font-family="Fredoka, Nunito, \'Arial Rounded MT Bold\', system-ui, sans-serif">'
                        f'{escape(initial(m.get("name", "")))}</text>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIZE} {SIZE}" width="{SIZE}" height="{SIZE}">'
            f'<defs><clipPath id="o"><circle cx="{half}" cy="{half}" r="{half}"/></clipPath>{"".join(defs)}</defs>'
            f'<g clip-path="url(#o)"><rect width="{SIZE}" height="{SIZE}" fill="{BG}"/>{"".join(body)}</g></svg>').encode()
