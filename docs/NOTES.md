# Sofia Notes → IDA (KI im Heft mit den IDA-Modellen)

Sofia Notes (SOFIA-Repo, `notes/`, eigener Stack `sofia-kulbarts`) darf für die KI im Heft die Modelle der
IDA-Accounts nutzen (Claude, Antigravity). Notes zeigt sie nur Admins, weil sie über Simons Abo laufen.

- **Anmeldung:** `Bearer NOTES_IDA_TOKEN` (in IDA und in Notes dasselbe). Leer = aus (401).
- `GET /api/v1/ext/notes/models` → `{models: [{id, label}], default}`, also dieselbe Liste wie im Chat.
- `POST /api/v1/ext/notes/ask` mit `{model, system, turns: [{role, text, image?}]}` → `{ok, text, model, account}`
  bzw. `{ok: false, error: unknown_model | no_account | limit | failed}`.
  - Der Verlauf wird zu einer Nachricht zusammengefasst. Das Bild (data-URI, jpeg/png/webp) geht als Anhang mit.
  - Wie bei Smart Copy: angemeldeter Account des passenden Anbieters, bei Limit der nächste, Aufwand `low`.
  - Der Lauf hat keine Werkzeuge und ein leeres Arbeitsverzeichnis (`runner.py`).
- **Code:** `backend/app/api/notes.py`, Tests in `backend/tests/test_notes.py`.
- **Notes-Seite:** `IDA_URL` (auf dem Server `http://10.7.0.1:8440`) + `NOTES_IDA_TOKEN`. Die Modelle tragen dort das Präfix `ida:`.
