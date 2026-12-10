"""Code-Threads: feste Grenze fürs Zusammenfassen, Advisor nur wenn stärker, keine Zugänge aus IDAs Umgebung."""
from types import SimpleNamespace

import pytest

from app.services.claude import runner
from app.services.claude.models import stronger


@pytest.fixture
def settings(monkeypatch, tmp_path):
    s = SimpleNamespace(claude_dir=tmp_path, code_compact_tokens=150_000)
    monkeypatch.setattr(runner, "get_settings", lambda: s)
    return s


def test_env_has_no_secrets_and_fixed_limit(settings, monkeypatch):
    for k in ("IG_PASSWORD", "DATABASE_URL", "CLOUDFLARE_API_TOKEN", "SANDBOX_SECRET", "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE"):
        monkeypatch.setenv(k, "geheim")
    monkeypatch.setenv("LC_ALL", "C.UTF-8")
    acc = SimpleNamespace(id="a1", oauth_token="tok")
    env = runner.account_env(acc, code=True)
    assert "geheim" not in env.values()
    assert env["PATH"] and env["LC_ALL"] == "C.UTF-8" and env["CLAUDE_CODE_OAUTH_TOKEN"] == "tok"
    assert env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"] == "183000"
    assert "CLAUDE_CODE_AUTO_COMPACT_WINDOW" not in runner.account_env(acc)  # normale Chats wie bisher
    settings.code_compact_tokens = 0
    assert "CLAUDE_CODE_AUTO_COMPACT_WINDOW" not in runner.account_env(acc, code=True)
    settings.code_compact_tokens = 10
    assert runner.compact_at() == 67_000


@pytest.mark.parametrize("advisor,model,ok", [
    ("claude-opus-5-5", "claude-sonnet-5-5", True), ("claude-opus-5-5", "claude-opus-5-5", False),
    ("claude-opus-5-5", "claude-opus-5-5[1m]", False), ("claude-sonnet-5-5", "claude-opus-5-5", False),
    ("claude-opus-5-5", "claude-opus-4-5-20251101", True), ("claude-opus-5", "claude-opus-5-5", False),
    ("claude-fable-5-1", "claude-opus-5-5", True),
])
def test_stronger(advisor, model, ok):
    assert stronger(advisor, model) is ok
