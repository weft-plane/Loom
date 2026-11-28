"""Loom: control what an agent's context holds, from Python.

    import anthropic, loom

    client = loom.wrap(anthropic.Anthropic(), session="refactor-auth")   # sends requests through Loom
    loom.set_budget("refactor-auth", 60_000)
    loom.pin("refactor-auth", match="architecture decision")
    loom.add_rule(kind="tool_result", older_than_turns=5, action="summarize")

``wrap`` works with the Anthropic and OpenAI clients (and anything else with ``with_options`` or
``copy`` that takes ``base_url`` and ``default_headers``). Everything else talks to Loom's control
API on ``LOOM_URL`` (default ``http://127.0.0.1:7070``) and needs no other packages.
"""

from __future__ import annotations

from typing import Any, Dict, List, Optional

from .client import (
    AGENT_HEADER,
    DEFAULT_URL,
    PARENT_HEADER,
    SESSION_HEADER,
    TOKEN_HEADER,
    Loom,
    LoomError,
    NoMatch,
    default_token,
    default_url,
)

__version__ = "0.1.0"

__all__ = [
    "Loom",
    "LoomError",
    "NoMatch",
    "DEFAULT_URL",
    "SESSION_HEADER",
    "PARENT_HEADER",
    "AGENT_HEADER",
    "TOKEN_HEADER",
    "wrap",
    "client_kwargs",
    "sessions",
    "ensure_session",
    "family",
    "set_budget",
    "set_mode",
    "plan",
    "nodes",
    "find",
    "pin",
    "unpin",
    "set_importance",
    "force",
    "restore",
    "rules",
    "add_rule",
    "delete_rule",
    "knowledge",
    "remember",
    "forget",
]


def _is_openai(client: Any) -> bool:
    return type(client).__module__.split(".")[0] == "openai"


def client_kwargs(
    session: str,
    *,
    provider: str = "anthropic",
    url: Optional[str] = None,
    parent: Optional[str] = None,
    agent: Optional[str] = None,
    token: Optional[str] = None,
) -> Dict[str, Any]:
    """Keyword arguments that point an SDK client at Loom and name the session:

        anthropic.Anthropic(**loom.client_kwargs("refactor-auth"))
        openai.OpenAI(**loom.client_kwargs("refactor-auth", provider="openai"))

    A sub-agent names its parent session (and optionally itself), and Loom shows them as one tree:

        loom.client_kwargs("refactor-auth/search", parent="refactor-auth", agent="researcher")
    """
    if not session or not str(session).strip():
        raise ValueError("session must be a non-empty name")
    if parent is not None and (not str(parent).strip() or str(parent).strip() == str(session).strip()):
        raise ValueError("parent must be a different, non-empty session name")
    base = (url or default_url()).rstrip("/")
    base_url = base + "/v1" if provider.lower() == "openai" else base
    headers = {SESSION_HEADER: session}
    # Only checked by a Loom started with LOOM_PROTECT_PROXY; otherwise it is ignored and never forwarded.
    if token or default_token():
        headers[TOKEN_HEADER] = token or default_token() or ""
    if parent:
        headers[PARENT_HEADER] = parent
    if agent:
        headers[AGENT_HEADER] = agent
    return {"base_url": base_url, "default_headers": headers}


def wrap(
    client: Any,
    session: str,
    *,
    url: Optional[str] = None,
    parent: Optional[str] = None,
    agent: Optional[str] = None,
    token: Optional[str] = None,
) -> Any:
    """Return a copy of an Anthropic or OpenAI client whose requests go through Loom under ``session``.
    The original client is not changed, and its API key and other settings carry over. Give ``parent``
    (and optionally ``agent``) for a sub-agent so Loom links its context to the parent's."""
    copy = getattr(client, "with_options", None) or getattr(client, "copy", None)
    if copy is None:
        raise TypeError(
            "this client has no with_options() or copy(); create it with "
            "loom.client_kwargs(session) instead"
        )
    provider = "openai" if _is_openai(client) else "anthropic"
    return copy(**client_kwargs(session, provider=provider, url=url, parent=parent, agent=agent, token=token))


# Module-level shortcuts use a client for the default URL; create a ``Loom(url=...)`` for another one.
def _loom() -> Loom:
    return Loom()


def sessions() -> List[dict]:
    return _loom().sessions()


def ensure_session(session: str, **settings: Any) -> dict:
    return _loom().ensure_session(session, **settings)


def family(session: str) -> dict:
    return _loom().family(session)


def set_budget(session: str, tokens: int) -> None:
    return _loom().set_budget(session, tokens)


def set_mode(session: str, mode: str) -> None:
    return _loom().set_mode(session, mode)


def plan(session: str) -> dict:
    return _loom().plan(session)


def nodes(session: str) -> List[dict]:
    return _loom().nodes(session)


def find(session: str, match: Optional[str] = None, **kw: Any) -> List[dict]:
    return _loom().find(session, match, **kw)


def pin(session: str, match: Optional[str] = None, **kw: Any) -> List[str]:
    return _loom().pin(session, match, **kw)


def unpin(session: str, match: Optional[str] = None, **kw: Any) -> List[str]:
    return _loom().unpin(session, match, **kw)


def set_importance(node_id: str, importance: float) -> None:
    return _loom().set_importance(node_id, importance)


def force(node_id: str, action: Optional[str]) -> None:
    return _loom().force(node_id, action)


def restore(node_id: str) -> None:
    return _loom().restore(node_id)


def rules(session: Optional[str] = None) -> List[dict]:
    return _loom().rules(session)


def add_rule(**kw: Any) -> dict:
    return _loom().add_rule(**kw)


def delete_rule(rule_id: str) -> None:
    return _loom().delete_rule(rule_id)


def knowledge(session: str) -> dict:
    return _loom().knowledge(session)


def remember(session: str, text: str, **kw: Any) -> dict:
    return _loom().remember(session, text, **kw)


def forget(fact_id: str) -> None:
    return _loom().forget(fact_id)
