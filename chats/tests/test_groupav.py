import math

from app import groupav


def test_pack_fits_without_overlap():
    for n in range(1, groupav.MAX_PEOPLE + 1):
        for seed in ("a", "b", "!grp:x"):
            ws = tuple(groupav._rng(seed).choice(groupav.WEIGHTS) for _ in range(n))
            c = groupav.pack(ws, seed)
            assert len(c) == n
            for x, y, r in c:
                assert math.hypot(x, y) + r <= 1 + 1e-6
            for i in range(n):
                for j in range(i + 1, n):
                    assert math.hypot(c[i][0] - c[j][0], c[i][1] - c[j][1]) >= c[i][2] + c[j][2] - 1e-6
            assert sum(r * r for _, _, r in c) > 0.35   # füllt den Kreis ordentlich


def test_render_letters_and_images():
    svg = groupav.render([{"key": "1", "name": "luka"}, {"key": "2", "name": "<x>", "img": (b"\x89PNG", "image/png")}], "g").decode()
    assert ">L</text>" in svg and "data:image/png;base64," in svg and "<x>" not in svg
    assert groupav.render([{"key": "1", "name": "A"}], "g") == groupav.render([{"key": "1", "name": "A"}], "g")
