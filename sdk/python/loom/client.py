"""A small client for Loom's control API, using only the standard library."""

from __future__ import annotations

import json
import os
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Dict, List, Optional

DEFAULT_URL = "http://127.0.0.1:7070"
SESSION_HEADER = "x-loom-session"
PARENT_HEADER = "x-loom-parent-session"
AGENT_HEADER = "x-loom-agent"
TOKEN_HEADER = "x-loom-token"

_KINDS = {
    "system": "System",
    "user": "User",
    "assistant": "Assistant",
    "toolcall": "ToolCall",
    "toolresult": "ToolResult",
    "file": "File",
    "memory": "Memory",
    "summary": "Summary",
}
_ACTIONS = {"keep": "Keep", "summarize": "Summarize", "drop": "Drop"}
_MODES = {"observe": "Observe", "suggest": "Suggest", "enforce": "Enforce"}


class LoomError(Exception):
    """Loom could not be reached, or refused a request."""

    def __init__(self, message: str, status: Optional[int] = None):
        super().__init__(message)
        self.status = status


class NoMatch(LoomError):
    """Nothing in the session matched, so nothing was changed."""


def default_url() -> str:
    return os.environ.get("LOOM_URL", DEFAULT_URL).rstrip("/")


def default_token() -> Optional[str]:
    """The access token from ``LOOM_TOKEN``, for a Loom that was started with ``LOOM_API_TOKEN``."""
    return os.environ.get("LOOM_TOKEN", "").strip() or None


def _choose(value: str, table: Dict[str, str], what: str) -> str:
    key = str(value).replace("_", "").replace("-", "").replace(" ", "").lower()
    if key not in table:
        raise ValueError(f"unknown {what} {value!r}; use one of: {', '.join(sorted(set(table.values())))}")
    return table[key]


class Loom:
    """Talks to a running Loom. ``Loom().pin("my-session", match="architecture")``."""

    def __init__(self, url: Optional[str] = None, timeout: float = 10.0, token: Optional[str] = None):
        self.url = (url or default_url()).rstrip("/")
        self.timeout = timeout
        self.token = token or default_token()

    # -- transport ---------------------------------------------------------------------------

    def _call(self, method: str, path: str, body: Any = None, query: Optional[Dict[str, Any]] = None) -> Any:
        url = self.url + path
        if query:
            url += "?" + urllib.parse.urlencode({k: v for k, v in query.items() if v is not None})
        data = None if body is None else json.dumps(body).encode()
        headers = {"content-type": "application/json"}
        if self.token:
            headers["authorization"] = f"Bearer {self.token}"
        req = urllib.request.Request(url, data=data, method=method, headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                raw = resp.read()
        except urllib.error.HTTPError as e:
            detail = e.read().decode("utf-8", "replace").strip()
            e.close()
            if e.code == 401:
                hint = "this Loom needs a token: set LOOM_TOKEN or pass token=" if not self.token else "the token was not accepted"
                raise LoomError(f"{method} {path} failed: 401, {hint}", 401) from None
            raise LoomError(f"{method} {path} failed: {e.code} {detail}".rstrip(), e.code) from None
        except (urllib.error.URLError, OSError) as e:
            raise LoomError(f"cannot reach Loom at {self.url} ({e}); is it running? Set LOOM_URL if it is elsewhere") from None
        return json.loads(raw) if raw else None

    # -- sessions ----------------------------------------------------------------------------

    def sessions(self) -> List[dict]:
        return self._call("GET", "/api/sessions")

    def ensure_session(self, session: str, **settings: Any) -> dict:
        """Create the session if it does not exist yet. Safe to call repeatedly. ``parent="lead"`` makes it
        a sub-agent of another session and ``agent="researcher"`` labels it."""
        return self._call("POST", "/api/sessions", {"id": session, **settings})

    def family(self, session: str) -> dict:
        """Every agent in the tree this session belongs to (parents first), with their token use."""
        return self._call("GET", f"/api/sessions/{_q(session)}/family")

    def set_budget(self, session: str, tokens: int) -> None:
        """Token budget for requests in this session. ``0`` means the model's default."""
        if tokens < 0:
            raise ValueError("tokens must be >= 0")
        self.ensure_session(session, budget_tokens=int(tokens))

    def set_mode(self, session: str, mode: str) -> None:
        """``"observe"`` (record only), ``"suggest"`` (plan, send unchanged) or ``"enforce"`` (rewrite)."""
        self.ensure_session(session, mode=_choose(mode, _MODES, "mode"))

    def plan(self, session: str) -> dict:
        """What Loom would keep, summarize and drop for the next request."""
        return self._call("GET", f"/api/sessions/{_q(session)}/plan")

    # -- nodes -------------------------------------------------------------------------------

    def nodes(self, session: str) -> List[dict]:
        return self._call("GET", f"/api/sessions/{_q(session)}/nodes")

    def find(
        self,
        session: str,
        match: Optional[str] = None,
        *,
        kind: Optional[str] = None,
        source: Optional[str] = None,
        deep: bool = False,
    ) -> List[dict]:
        """Nodes whose text contains ``match`` (case-insensitive), optionally of one ``kind`` or whose
        source (file path or tool name) contains ``source``. The context list only carries the first
        200 characters of each node; ``deep=True`` fetches every candidate's full text instead."""
        if match is None and kind is None and source is None:
            raise ValueError("give at least one of match, kind or source")
        want_kind = _choose(kind, _KINDS, "kind") if kind else None
        found = []
        for n in self.nodes(session):
            if n.get("status") == "DroppedByAgent":
                continue
            if want_kind and n["kind"] != want_kind:
                continue
            if source and source.lower() not in (n.get("source") or "").lower():
                continue
            if match:
                text = n.get("preview", "")
                if deep:
                    detail = self._call("GET", f"/api/nodes/{_q(n['id'])}")
                    text = detail.get("override") or detail.get("content") or text
                if match.lower() not in text.lower() and match.lower() not in (n.get("source") or "").lower():
                    continue
            found.append(n)
        return found

    def patch(self, node_id: str, **fields: Any) -> None:
        self._call("PATCH", f"/api/nodes/{_q(node_id)}", fields)

    def pin(
        self,
        session: str,
        match: Optional[str] = None,
        *,
        kind: Optional[str] = None,
        source: Optional[str] = None,
        deep: bool = False,
        pinned: bool = True,
        allow_empty: bool = False,
    ) -> List[str]:
        """Pin (or unpin) the matching nodes so Enforce always keeps them. Returns their ids."""
        nodes = self.find(session, match, kind=kind, source=source, deep=deep)
        if not nodes and not allow_empty:
            raise NoMatch(f"no node in session {session!r} matches; nothing was {'pinned' if pinned else 'unpinned'}")
        for n in nodes:
            self.patch(n["id"], pinned=pinned)
        return [n["id"] for n in nodes]

    def unpin(self, session: str, match: Optional[str] = None, **kw: Any) -> List[str]:
        return self.pin(session, match, pinned=False, **kw)

    def set_importance(self, node_id: str, importance: float) -> None:
        """0 to 1; higher scores are kept first when the budget is tight."""
        self.patch(node_id, importance=float(importance))

    def force(self, node_id: str, action: Optional[str]) -> None:
        """Always ``"keep"``, ``"summarize"`` or ``"drop"`` this node; ``None`` goes back to automatic."""
        self.patch(node_id, user_action=None if action is None else _choose(action, _ACTIONS, "action"))

    def restore(self, node_id: str) -> None:
        """Bring back a node that was summarized or dropped."""
        self._call("POST", f"/api/nodes/{_q(node_id)}/restore")

    # -- rules -------------------------------------------------------------------------------

    def rules(self, session: Optional[str] = None) -> List[dict]:
        return self._call("GET", "/api/rules", query={"session": session})

    def add_rule(
        self,
        *,
        action: str,
        kind: Optional[str] = None,
        source_glob: Optional[str] = None,
        min_tokens: Optional[int] = None,
        older_than_turns: Optional[int] = None,
        session: Optional[str] = None,
        priority: int = 0,
    ) -> dict:
        """A standing rule, e.g. ``add_rule(kind="tool_result", older_than_turns=5, action="summarize")``.
        Conditions are combined with AND. Without ``session`` it applies to every session."""
        matcher = {
            "kind": _choose(kind, _KINDS, "kind") if kind else None,
            "source_glob": source_glob,
            "min_tokens": min_tokens,
            "older_than_turns": older_than_turns,
        }
        matcher = {k: v for k, v in matcher.items() if v is not None}
        if not matcher:
            raise ValueError("a rule needs at least one condition: kind, source_glob, min_tokens or older_than_turns")
        body = {"session_id": session, "matcher": matcher, "action": _choose(action, _ACTIONS, "action"), "priority": priority}
        return self._call("POST", "/api/rules", body)

    def delete_rule(self, rule_id: str) -> None:
        self._call("DELETE", f"/api/rules/{_q(rule_id)}")

    # -- knowledge graph ---------------------------------------------------------------------

    def knowledge(self, session: str) -> dict:
        """Entities and facts Loom extracted, plus what would be sent to the model."""
        return self._call("GET", f"/api/sessions/{_q(session)}/knowledge")

    def remember(self, session: str, text: str, *, about: str = "notes", kind: str = "Note", send: bool = True) -> dict:
        """Add a fact the model should keep in mind. It reaches the model in Enforce mode (when ``send``)."""
        self.ensure_session(session)
        try:
            entity = self._call("POST", f"/api/sessions/{_q(session)}/knowledge/entities", {"kind": kind, "name": about})
        except LoomError as e:
            if e.status != 409:
                raise
            # Already there from an earlier call: add the fact to it.
            entity = next(x for x in self.knowledge(session)["entities"] if x["name"] == about and x["kind"] == kind)
        fact = {"subject_id": entity["id"], "predicate": "note", "text": text, "inject": bool(send)}
        return self._call("POST", f"/api/sessions/{_q(session)}/knowledge/facts", fact)

    def forget(self, fact_id: str) -> None:
        self._call("DELETE", f"/api/knowledge/facts/{_q(fact_id)}")


def _q(part: str) -> str:
    return urllib.parse.quote(str(part), safe="")
