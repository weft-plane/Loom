"""SDK behaviour against a fake Loom: what it sends, how it reads answers, how it fails."""

import json
import os
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import loom  # noqa: E402


class FakeLoom:
    """Records requests; answers from `routes` keyed by (method, path-without-query)."""

    def __init__(self):
        self.seen = []
        self.headers = []
        self.routes = {}
        outer = self

        class H(BaseHTTPRequestHandler):
            def _do(self):
                n = int(self.headers.get("content-length") or 0)
                body = json.loads(self.rfile.read(n)) if n else None
                outer.seen.append((self.command, self.path, body))
                outer.headers.append(dict(self.headers))
                status, payload = outer.routes.get((self.command, self.path.split("?")[0]), (404, "not found"))
                data = b"" if payload is None else (payload if isinstance(payload, str) else json.dumps(payload)).encode()
                self.send_response(status)
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = _do

            def log_message(self, *a):
                pass

        self.server = HTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.server.shutdown()


NODES = [
    {"id": "n1", "kind": "System", "source": None, "preview": "You are an agent", "status": "Full"},
    {"id": "n2", "kind": "User", "source": None, "preview": "We made an Architecture Decision: use sqlite", "status": "Full"},
    {"id": "n3", "kind": "ToolResult", "source": "bash", "preview": "ls output", "status": "Full"},
    {"id": "n4", "kind": "File", "source": "src/auth.rs", "preview": "fn login() {}", "status": "Full"},
    {"id": "n5", "kind": "User", "source": None, "preview": "architecture decision (old)", "status": "DroppedByAgent"},
]


class SdkTests(unittest.TestCase):
    def setUp(self):
        self.fake = FakeLoom()
        self.addCleanup(self.fake.close)
        self.api = loom.Loom(self.fake.url, timeout=3)

    def last(self):
        return self.fake.seen[-1]

    # -- wrapping clients ------------------------------------------------------------------------

    def test_wrap_points_an_anthropic_style_client_at_loom(self):
        class Anthropic:
            def with_options(self, **kw):
                self.kw = kw
                return self

        c = loom.wrap(Anthropic(), session="refactor-auth", url="http://localhost:7070/")
        self.assertEqual(c.kw["base_url"], "http://localhost:7070")
        self.assertEqual(c.kw["default_headers"], {"x-loom-session": "refactor-auth"})

    def test_sub_agents_name_their_parent_and_themselves(self):
        kw = loom.client_kwargs("lead/search", parent="lead", agent="researcher", url="http://x:1")
        self.assertEqual(
            kw["default_headers"],
            {"x-loom-session": "lead/search", "x-loom-parent-session": "lead", "x-loom-agent": "researcher"},
        )
        self.assertNotIn("x-loom-parent-session", loom.client_kwargs("lead")["default_headers"])
        with self.assertRaises(ValueError):
            loom.client_kwargs("a", parent="a")
        with self.assertRaises(ValueError):
            loom.client_kwargs("a", parent="  ")

        class Client:
            def with_options(self, **k):
                self.k = k
                return self

        c = loom.wrap(Client(), "lead/tests", parent="lead", url="http://x:1")
        self.assertEqual(c.k["default_headers"]["x-loom-parent-session"], "lead")

    def test_family_and_linked_sessions(self):
        self.fake.routes[("POST", "/api/sessions")] = (201, {"id": "h", "created": True})
        self.fake.routes[("GET", "/api/sessions/h/family")] = (200, {"root": "lead", "members": []})
        self.api.ensure_session("h", parent="lead", agent="helper")
        self.assertEqual(self.last()[2], {"id": "h", "parent": "lead", "agent": "helper"})
        self.assertEqual(self.api.family("h")["root"], "lead")

    def test_a_token_is_sent_on_control_calls_and_the_proxy_header(self):
        self.fake.routes[("GET", "/api/sessions")] = (200, [])
        loom.Loom(self.fake.url, token="alice-secret-1").sessions()
        sent = {k.lower(): v for k, v in self.fake.headers[-1].items()}
        self.assertEqual(sent.get("authorization"), "Bearer alice-secret-1")
        self.api.sessions()  # no token configured
        self.assertNotIn("authorization", {k.lower() for k in self.fake.headers[-1]})
        self.assertEqual(loom.client_kwargs("s", token="tok-123456")["default_headers"]["x-loom-token"], "tok-123456")
        self.assertNotIn("x-loom-token", loom.client_kwargs("s")["default_headers"])

    def test_the_token_can_come_from_the_environment(self):
        os.environ["LOOM_TOKEN"] = " env-token-1 "
        self.addCleanup(os.environ.pop, "LOOM_TOKEN")
        self.assertEqual(loom.Loom(self.fake.url).token, "env-token-1")
        self.assertEqual(loom.client_kwargs("s")["default_headers"]["x-loom-token"], "env-token-1")
        self.assertEqual(loom.Loom(self.fake.url, token="explicit-1").token, "explicit-1", "an argument wins")

    def test_a_refused_token_says_what_to_do(self):
        self.fake.routes[("GET", "/api/sessions")] = (401, "loom: a valid token is required")
        with self.assertRaises(loom.LoomError) as cm:
            self.api.sessions()
        self.assertEqual(cm.exception.status, 401)
        self.assertIn("LOOM_TOKEN", str(cm.exception))
        with self.assertRaises(loom.LoomError) as cm:
            loom.Loom(self.fake.url, token="wrong-token-1").sessions()
        self.assertIn("not accepted", str(cm.exception))

    def test_wrap_adds_v1_for_openai_clients(self):
        class OpenAI:
            __module__ = "openai._client"

            def copy(self, **kw):
                self.kw = kw
                return self

        c = loom.wrap(OpenAI(), session="s", url="http://localhost:7070")
        self.assertEqual(c.kw["base_url"], "http://localhost:7070/v1")

    def test_wrap_rejects_clients_it_cannot_copy_and_empty_sessions(self):
        with self.assertRaises(TypeError):
            loom.wrap(object(), session="s")
        with self.assertRaises(ValueError):
            loom.client_kwargs("  ")

    def test_client_kwargs_use_loom_url_from_the_environment(self):
        os.environ["LOOM_URL"] = "http://10.0.0.5:9000/"
        self.addCleanup(os.environ.pop, "LOOM_URL")
        self.assertEqual(loom.client_kwargs("s")["base_url"], "http://10.0.0.5:9000")
        self.assertEqual(loom.client_kwargs("s", provider="openai")["base_url"], "http://10.0.0.5:9000/v1")

    # -- sessions ---------------------------------------------------------------------------------

    def test_set_budget_and_mode_create_the_session_first(self):
        self.fake.routes[("POST", "/api/sessions")] = (201, {"id": "s", "created": True})
        self.api.set_budget("s", 60_000)
        self.assertEqual(self.last(), ("POST", "/api/sessions", {"id": "s", "budget_tokens": 60000}))
        self.api.set_mode("s", "enforce")
        self.assertEqual(self.last()[2], {"id": "s", "mode": "Enforce"})
        with self.assertRaises(ValueError):
            self.api.set_mode("s", "yolo")
        with self.assertRaises(ValueError):
            self.api.set_budget("s", -5)

    # -- pinning ----------------------------------------------------------------------------------

    def test_pin_matches_text_case_insensitively_and_skips_dropped_nodes(self):
        self.fake.routes[("GET", "/api/sessions/s/nodes")] = (200, NODES)
        self.fake.routes[("PATCH", "/api/nodes/n2")] = (204, None)
        ids = self.api.pin("s", match="architecture decision")
        self.assertEqual(ids, ["n2"], "the node the agent dropped is not pinned")
        self.assertEqual(self.last(), ("PATCH", "/api/nodes/n2", {"pinned": True}))

    def test_pin_by_kind_and_source_and_unpin(self):
        self.fake.routes[("GET", "/api/sessions/s/nodes")] = (200, NODES)
        self.fake.routes[("PATCH", "/api/nodes/n4")] = (204, None)
        self.assertEqual(self.api.pin("s", kind="file", source="AUTH"), ["n4"])
        self.assertEqual(self.api.unpin("s", source="auth.rs"), ["n4"])
        self.assertEqual(self.last()[2], {"pinned": False})

    def test_pin_with_no_match_says_so_instead_of_silently_doing_nothing(self):
        self.fake.routes[("GET", "/api/sessions/s/nodes")] = (200, NODES)
        with self.assertRaises(loom.NoMatch):
            self.api.pin("s", match="nothing like this")
        self.assertEqual(self.api.pin("s", match="nothing like this", allow_empty=True), [])
        with self.assertRaises(ValueError):
            self.api.pin("s")  # would pin everything

    def test_deep_match_searches_the_full_text(self):
        self.fake.routes[("GET", "/api/sessions/s/nodes")] = (200, NODES[:4])
        for n in NODES[:4]:
            self.fake.routes[("GET", f"/api/nodes/{n['id']}")] = (200, {"content": n["preview"] + " ... the secret word is plover"})
        self.assertEqual(self.api.find("s", "plover"), [])
        self.assertEqual(len(self.api.find("s", "plover", deep=True)), 4)

    def test_importance_force_and_restore(self):
        self.fake.routes[("PATCH", "/api/nodes/n1")] = (204, None)
        self.fake.routes[("POST", "/api/nodes/n1/restore")] = (204, None)
        self.api.set_importance("n1", 1)
        self.assertEqual(self.last()[2], {"importance": 1.0})
        self.api.force("n1", "summarize")
        self.assertEqual(self.last()[2], {"user_action": "Summarize"})
        self.api.force("n1", None)
        self.assertEqual(self.last()[2], {"user_action": None}, "null clears the override")
        self.api.restore("n1")
        self.assertEqual(self.last()[:2], ("POST", "/api/nodes/n1/restore"))

    # -- rules ------------------------------------------------------------------------------------

    def test_add_rule_translates_names_and_drops_unset_conditions(self):
        self.fake.routes[("POST", "/api/rules")] = (200, {"id": "r1"})
        self.api.add_rule(kind="tool_result", older_than_turns=5, action="summarize")
        self.assertEqual(
            self.last()[2],
            {"session_id": None, "matcher": {"kind": "ToolResult", "older_than_turns": 5}, "action": "Summarize", "priority": 0},
        )
        self.api.add_rule(source_glob="*.log", action="drop", session="s", priority=3)
        self.assertEqual(self.last()[2]["session_id"], "s")
        with self.assertRaises(ValueError):
            self.api.add_rule(action="drop")
        with self.assertRaises(ValueError):
            self.api.add_rule(kind="banana", action="drop")
        with self.assertRaises(ValueError):
            self.api.add_rule(kind="file", action="explode")

    def test_rules_filter_by_session_and_delete(self):
        self.fake.routes[("GET", "/api/rules")] = (200, [])
        self.fake.routes[("DELETE", "/api/rules/r1")] = (204, None)
        self.api.rules("my session")
        self.assertEqual(self.last()[1], "/api/rules?session=my+session")
        self.api.delete_rule("r1")

    # -- knowledge --------------------------------------------------------------------------------

    def test_remember_adds_a_fact_that_is_sent_by_default(self):
        self.fake.routes[("POST", "/api/sessions")] = (201, {"id": "s", "created": True})
        self.fake.routes[("POST", "/api/sessions/s/knowledge/entities")] = (201, {"id": "e1"})
        self.fake.routes[("POST", "/api/sessions/s/knowledge/facts")] = (201, {"id": "f1"})
        self.api.remember("s", "rounding is half-up")
        self.assertEqual(
            self.last()[2], {"subject_id": "e1", "predicate": "note", "text": "rounding is half-up", "inject": True}
        )

    def test_remember_reuses_the_notes_entity_when_it_already_exists(self):
        self.fake.routes[("POST", "/api/sessions")] = (200, {"id": "s", "created": False})
        self.fake.routes[("POST", "/api/sessions/s/knowledge/entities")] = (409, "already exists")
        self.fake.routes[("GET", "/api/sessions/s/knowledge")] = (200, {"entities": [{"id": "e9", "kind": "Note", "name": "notes"}]})
        self.fake.routes[("POST", "/api/sessions/s/knowledge/facts")] = (201, {"id": "f2"})
        self.api.remember("s", "second", send=False)
        self.assertEqual(self.last()[2]["subject_id"], "e9")
        self.assertFalse(self.last()[2]["inject"])

    # -- failures ---------------------------------------------------------------------------------

    def test_http_errors_carry_the_status_and_message(self):
        self.fake.routes[("GET", "/api/sessions/zz/plan")] = (404, "loom: unknown session")
        with self.assertRaises(loom.LoomError) as cm:
            self.api.plan("zz")
        self.assertEqual(cm.exception.status, 404)
        self.assertIn("unknown session", str(cm.exception))

    def test_an_unreachable_loom_gives_a_helpful_message(self):
        with self.assertRaises(loom.LoomError) as cm:
            loom.Loom("http://127.0.0.1:9", timeout=1).sessions()
        self.assertIn("is it running", str(cm.exception))
        self.assertIsNone(cm.exception.status)

    def test_session_names_are_escaped_in_paths(self):
        self.fake.routes[("GET", "/api/sessions/a%2Fb%20c/nodes")] = (200, [])
        self.assertEqual(self.api.nodes("a/b c"), [])


if __name__ == "__main__":
    unittest.main()
