"""ida-tool: Skript-Zugang zu den IDA-Tools in Code-Threads (Idee wie Cloudflares Code Mode).

Statt jedes Tool-Ergebnis durch den Verlauf des Modells zu schicken, ruft ein kurzes Skript in der Shell mehrere Tools auf,
filtert und gibt nur das Ergebnis aus. Die Datei ist zugleich das Kommando (Python, nur Standardbibliothek):
  ida-tool --list [Filter]            Tool-Namen mit einer Zeile Beschreibung
  ida-tool --schema NAME              Parameter eines Tools
  ida-tool NAME ['{"param": "x"}']    Tool aufrufen (Ausgabe = Ergebnis, Exit-Code 1 bei Fehler)
Tools anderer MCP-Server: server:NAME (z. B. google:google_mails_suchen). Die Adresse steht in IDA_TOOL_URL
(gilt nur für diesen Lauf); Zugangsdaten der Server sieht das Skript nie, der IDA-Server ruft sie selbst auf.
"""
import json
import os
import sys
import urllib.request


def command() -> str:
    """Kommando für den Systemprompt."""
    return f"{sys.executable} {os.path.abspath(__file__)}"


def _post(body: dict) -> dict:
    req = urllib.request.Request(os.environ["IDA_TOOL_URL"], data=json.dumps(body).encode(), headers={"content-type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=3700) as r:  # Freigabe durch den Nutzer kann dauern
            return json.loads(r.read())
    except Exception as e:  # noqa: BLE001
        return {"error": f"ida-tool: {e}"}


def main(argv: list[str]) -> int:
    if not os.environ.get("IDA_TOOL_URL"):
        print("ida-tool: gibt es nur in Code-Threads (IDA_TOOL_URL fehlt)", file=sys.stderr)
        return 2
    if argv and argv[0] in ("--list", "--schema"):
        res = _post({"op": argv[0][2:], "arg": argv[1] if len(argv) > 1 else ""})
    elif argv:
        try:
            args = json.loads(argv[1]) if len(argv) > 1 else {}
        except ValueError:
            print("ida-tool: Parameter müssen JSON sein", file=sys.stderr)
            return 2
        res = _post({"op": "call", "tool": argv[0], "args": args})
    else:
        print(__doc__)
        return 2
    if res.get("error"):
        print(res["error"], file=sys.stderr)
        return 1
    print(res.get("text", ""))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
