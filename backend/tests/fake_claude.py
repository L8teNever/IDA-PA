"""Stand-in for the Claude Code CLI in tests: speaks the same stream-json protocol.

Behaviour (decided by the prompt text):
  LIMIT     -> account a1 answers with a usage-limit error (fallback tests)
  TOOL x y  -> calls tool x of the internal MCP with JSON args y, answers with the tool result
  SLOW      -> pauses a few seconds per step (to watch the mascot in the browser)
  code threads (--permission-mode set):
    PWD          -> answers with cwd, permission mode and what the environment brings (git identity, GitHub token)
    WRITE f text -> writes f in the cwd like the Write tool – in mode "default" only after asking code_approve
  otherwise -> echoes the prompt; the system prompt is appended after "SYSTEM:" when the prompt contains SHOWSYS
"""
import json
import os
import sys
import time
import urllib.request

args = sys.argv[1:]
if args[:2] == ["auth", "login"]:  # browser login: print URL, wait for the code, store credentials
    print("Opening browser to sign in…", flush=True)
    print("If the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&state=abc", flush=True)
    print("Paste code here if prompted > ", end="", flush=True)
    code = sys.stdin.readline().strip()
    if code != "goodcode1234#abc":
        print("OAuth error: invalid code", flush=True)
        sys.exit(1)
    path = os.path.join(os.environ["CLAUDE_CONFIG_DIR"], ".credentials.json")
    with open(path, "w", encoding="utf8") as f:
        json.dump({"claudeAiOauth": {"accessToken": "sk-ant-oat-test", "refreshToken": "r", "expiresAt": 0}}, f)
    print("Login successful.", flush=True)
    sys.exit(0)
if args[:1] == ["auth"]:
    print("{}")
    sys.exit(0)


def arg(name):
    return args[args.index(name) + 1] if name in args else None


def _conversation():
    """Stellas eigene Kette: ein Prozess, viele Nachrichten (eine JSON-Zeile pro Nachricht auf stdin).
    TOOLS -> nennt die Tools des stella-MCP · AUFLEGEN -> ruft auflegen auf · sonst „Verstanden: <Text>. Noch ein Satz.“"""
    url = json.load(open(arg("--mcp-config"), encoding="utf8"))["mcpServers"]["stella"]["url"]

    def out(ev):
        print(json.dumps(ev), flush=True)

    def rpc(method, params=None):
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}).encode()
        return json.loads(urllib.request.urlopen(urllib.request.Request(url, data=body, headers={"content-type": "application/json"})).read())["result"]

    for line in sys.stdin:
        if not line.strip():
            continue
        text = "".join(b["text"] for b in json.loads(line)["message"]["content"] if b["type"] == "text")
        if "TOOLS" in text:
            answer = "Tools: " + ", ".join(t["name"] for t in rpc("tools/list")["tools"]) + "."
        elif "AUFLEGEN" in text:
            out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "h1", "name": "mcp__stella__auflegen", "input": {"ergebnis": "Alles erledigt."}}]}})
            res = rpc("tools/call", {"name": "auflegen", "arguments": {"ergebnis": "Alles erledigt."}})
            out({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "h1", "content": res["content"]}]}})
            answer = "Tschüss, bis bald!"
        else:
            answer = f"Verstanden: {text.splitlines()[-1][:80]}. Noch ein Satz am 3. Mai."
        for i in range(0, len(answer), 7):
            out({"type": "stream_event", "event": {"delta": {"type": "text_delta", "text": answer[i:i + 7]}}})
        out({"type": "result", "is_error": False, "result": answer, "session_id": "conv", "modelUsage": {arg("--model"): {}}})
    sys.exit(0)


if arg("--input-format") == "stream-json" and "stella" in open(arg("--mcp-config"), encoding="utf8").read():
    _conversation()
prompt = sys.stdin.read()
if arg("--input-format") == "stream-json":  # message with pictures/PDFs: answer with what arrived
    blocks = json.loads(prompt.splitlines()[0])["message"]["content"]
    prompt = "".join(b["text"] for b in blocks if b["type"] == "text")
    prompt += f" [BILDER:{sum(b['type'] == 'image' for b in blocks)} PDFS:{sum(b['type'] == 'document' for b in blocks)}]"
system = open(arg("--system-prompt-file"), encoding="utf8").read()
mcp = json.load(open(arg("--mcp-config"), encoding="utf8"))["mcpServers"]
account = os.path.basename(os.environ.get("CLAUDE_CONFIG_DIR", ""))
session = arg("--resume") or "sess-" + account
if "--fork-session" in args:  # branched thread: a new session that knows the old one
    session = f"{session}-fork"
    prompt = f"FORK({arg('--resume')}) {prompt}"


def out(ev):
    print(json.dumps(ev), flush=True)



def hub(name, a):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": a}}).encode()
    req = urllib.request.Request(mcp["ida"]["url"], data=body, headers={"content-type": "application/json"})
    return json.loads(urllib.request.urlopen(req).read())["result"]["content"][0]["text"]


if arg("--permission-mode"):  # code thread: works in the project folder (cwd) with its own tools
    mode = arg("--permission-mode")
    if "PWD" in prompt:
        text = (f"[code] cwd={os.getcwd()} mode={mode} tools={'--tools' in args} prompt_tool={arg('--permission-prompt-tool')} "
                f"git_name={os.environ.get('GIT_AUTHOR_NAME')} gh={'GH_TOKEN' in os.environ} timeout={os.environ.get('MCP_TOOL_TIMEOUT')} "
                f"compact={os.environ.get('CLAUDE_CODE_AUTO_COMPACT_WINDOW')} secret={'IG_PASSWORD' in os.environ or 'DATABASE_URL' in os.environ}")
        for i in range(0, len(text), 40):
            out({"type": "stream_event", "event": {"delta": {"type": "text_delta", "text": text[i:i + 40]}}})
        out({"type": "result", "is_error": False, "result": text, "session_id": session})
        sys.exit(0)
    if "WRITE " in prompt:  # WRITE <file> <text>: like Claude's Write tool, asking the permission tool first unless allowed
        _, name, content = prompt[prompt.index("WRITE "):].splitlines()[0].split(" ", 2)
        inp = {"file_path": os.path.join(os.getcwd(), name), "content": content}
        out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "w1", "name": "Write", "input": inp}]}})
        allowed = mode in ("acceptEdits", "bypassPermissions")
        reason = ""
        if not allowed:
            res = json.loads(hub("code_approve", {"tool_name": "Write", "input": inp, "tool_use_id": "w1"}))
            allowed, reason = res["behavior"] == "allow", res.get("message", "")
        if allowed:
            with open(inp["file_path"], "w", encoding="utf8") as f:
                f.write(content + "\n")
        out({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "w1", "is_error": not allowed,
                                                      "content": [{"type": "text", "text": "geschrieben" if allowed else reason}]}]}})
        text = f"[code] {name} {'geschrieben' if allowed else 'abgelehnt: ' + reason}"
        for i in range(0, len(text), 40):
            out({"type": "stream_event", "event": {"delta": {"type": "text_delta", "text": text[i:i + 40]}}})
        out({"type": "result", "is_error": False, "result": text, "session_id": session})
        sys.exit(0)

if "LIMIT" in prompt and account == "a1":
    out({"type": "result", "is_error": True, "result": "You've hit your session limit · resets 3pm", "session_id": session})
    sys.exit(1)

if arg("--advisor"):  # the advisor is asked once (server tool, its advice comes encrypted) and both models are in the usage
    out({"type": "assistant", "message": {"content": [{"type": "server_tool_use", "id": "srv1", "name": "advisor", "input": {}}]}})
    out({"type": "assistant", "message": {"content": [{"type": "advisor_tool_result", "tool_use_id": "srv1",
                                                       "content": {"type": "advisor_redacted_result", "encrypted_content": "x"}}]}})

if "TOOL " in prompt:
    line = prompt[prompt.index("TOOL "):].splitlines()[0]
    _, name, raw = line.split(" ", 2)
    out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": f"mcp__ida__{name}", "input": json.loads(raw)}]}})
    if "SLOW" in prompt:
        time.sleep(5)
    res = hub(name, json.loads(raw))
    out({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": res}]}]}})
    text = f"[{account}] {res}"
else:
    text = f"[{account}|{arg('--model')}{'|' + arg('--effort') if arg('--effort') else ''}] {prompt}" + (f"\nSYSTEM:{system}" if "SHOWSYS" in prompt else "")

if "SLOW" in prompt:
    time.sleep(4)
for i in range(0, len(text), 40):
    out({"type": "stream_event", "event": {"delta": {"type": "text_delta", "text": text[i:i + 40]}}})
usage = {arg("--model") or "fake": {}, **({arg("--advisor"): {}} if arg("--advisor") else {})}
out({"type": "result", "is_error": False, "result": text, "session_id": session, "modelUsage": usage})
