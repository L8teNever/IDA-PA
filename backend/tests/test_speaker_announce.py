from app.services.speaker_announce import MAX_AGE_S, distance_m, pick_room

ZIMMER = {"id": "zimmer", "name": "Zimmer", "lat": 48.8386, "lon": 9.8590, "radius_m": 100, "connected": True, "state": "idle", "last_call_at": 0}
KUECHE = {**ZIMMER, "id": "kueche", "name": "Küche", "lat": 48.8386, "lon": 9.85905}  # ~4 m daneben
WINNENDEN = {**ZIMMER, "id": "wn", "name": "Winnenden", "lat": 48.8751, "lon": 9.3978}
HANDY = {"lat": 48.8386, "lon": 9.8590, "acc": 10}


def test_distanz():
    assert distance_m(48.0, 9.0, 48.0, 9.0) == 0
    assert 110_000 < distance_m(48.0, 9.0, 49.0, 9.0) < 112_000  # ein Breitengrad


def test_handy_im_umkreis():
    room, why, d = pick_room(HANDY, 30, [ZIMMER])
    assert room and room["id"] == "zimmer" and why == "" and d < 5


def test_handy_woanders_dann_nichts():
    room, why, _ = pick_room({"lat": 48.9, "lon": 9.9, "acc": 5}, 30, [ZIMMER])
    assert room is None and "bei keinem" in why


def test_zwei_standorte_nimmt_den_beim_handy():
    room, _, _ = pick_room(HANDY, 30, [WINNENDEN, ZIMMER])
    assert room["id"] == "zimmer"
    room, _, _ = pick_room({"lat": 48.8751, "lon": 9.3978, "acc": 5}, 30, [WINNENDEN, ZIMMER])
    assert room["id"] == "wn"


def test_gleicher_ort_der_zuletzt_benutzte_gewinnt():
    zimmer = {**ZIMMER, "last_call_at": 100}
    kueche = {**KUECHE, "last_call_at": 500}
    room, _, _ = pick_room(HANDY, 30, [zimmer, kueche])
    assert room["id"] == "kueche"


def test_nur_freie_verbundene_raeume():
    room, why, _ = pick_room(HANDY, 30, [{**ZIMMER, "state": "talking"}])
    assert room is None and "belegt" in why
    room, _, _ = pick_room(HANDY, 30, [{**ZIMMER, "connected": False}, {**KUECHE, "last_call_at": 1}])
    assert room["id"] == "kueche"


def test_standort_zu_alt_oder_unbekannt():
    assert pick_room(HANDY, MAX_AGE_S + 1, [ZIMMER])[0] is None
    assert pick_room(HANDY, None, [ZIMMER])[0] is None
    assert pick_room(None, 5, [ZIMMER])[0] is None
    assert pick_room({"lat": None, "lon": None}, 5, [ZIMMER])[0] is None


def test_raum_ohne_standort_wird_nie_genommen():
    room, why, _ = pick_room(HANDY, 30, [{**ZIMMER, "lat": 0, "lon": 0}])
    assert room is None and "Standort" in why


def test_bestimmter_raum_gewuenscht():
    room, _, _ = pick_room(HANDY, 30, [ZIMMER, KUECHE], want="Küche")
    assert room["id"] == "kueche"
