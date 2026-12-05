import unittest

from app.services.contacts import besondere_tage


class BesondereTage(unittest.TestCase):
    def test_geburtstag_und_jahrestag(self):
        p = {"resourceName": "people/c1", "names": [{"displayName": "Paskal Muster", "givenName": "Paskal"}],
             "nicknames": [{"value": "Pasi"}], "phoneNumbers": [{"value": "0176 123"}],
             "birthdays": [{"text": "irgendwas"}, {"date": {"year": 2008, "month": 12, "day": 9}}],
             "events": [{"date": {"month": 8, "day": 11}, "type": "anniversary"}, {"date": {"year": 2024, "month": 9, "day": 27}, "type": "Zusammengekommen"}]}
        x = besondere_tage(p)
        self.assertEqual(x["geburtstag"], {"tag": 9, "monat": 12, "jahr": 2008})
        self.assertEqual(x["besondere_tage"], [{"tag": 11, "monat": 8, "art": "Jahrestag"}, {"tag": 27, "monat": 9, "jahr": 2024, "art": "Zusammengekommen"}])
        self.assertEqual((x["name"], x["vorname"], x["spitznamen"], x["telefonnummern"]), ("Paskal Muster", "Paskal", ["Pasi"], ["0176 123"]))

    def test_ohne_tage_none(self):
        self.assertIsNone(besondere_tage({"names": [{"displayName": "X"}], "birthdays": [{"text": "kein Datum"}]}))

    def test_ohne_jahr(self):
        self.assertEqual(besondere_tage({"birthdays": [{"date": {"month": 2, "day": 29}}]})["geburtstag"], {"tag": 29, "monat": 2})


if __name__ == "__main__":
    unittest.main()
