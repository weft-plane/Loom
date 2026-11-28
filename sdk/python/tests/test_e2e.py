"""The SDK against a real Loom binary. Skipped unless LOOM_BIN points at one:

    cargo build && LOOM_BIN=target/debug/loom python sdk/python/tests/test_e2e.py
"""

import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import loom  # noqa: E402

BIN = os.path.abspath(os.environ["LOOM_BIN"]) if os.environ.get("LOOM_BIN") else None


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Upstream:
    """A stand-in for the model API that remembers what it was sent."""

    def __init__(self):
        self.bodies = []
        outer = self

        class H(BaseHTTPRequestHandler):
            def do_POST(self):
                n = int(self.headers.get("content-length") or 0)
                outer.bodies.append(json.loads(self.rfile.read(n)))
                if self.path.startswith("/v1/chat/completions"):
                    reply = {
                        "id": "c1", "object": "chat.completion", "created": 1, "model": "m",
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
                    }
                else:
                    reply = {
                        "id": "m1", "type": "message", "role": "assistant", "model": "m", "stop_reason": "end_turn",
                        "content": [{"type": "text", "text": "ok"}], "usage": {"input_tokens": 1, "output_tokens": 1},
                    }
                data = json.dumps(reply).encode()
                self.send_response(200)
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def log_message(self, *a):
                pass

        self.server = HTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


def chat(proxy, session, messages):
    body = json.dumps({"model": "m", "system": "be brief", "messages": messages}).encode()
    req = urllib.request.Request(
        proxy + "/v1/messages", data=body, headers={"x-loom-session": session, "content-type": "application/json"}
    )
    urllib.request.urlopen(req, timeout=10).read()


def history(extra=0):
    m = [{"role": "user", "content": "We made an Architecture Decision: use sqlite. Now fix the parser."}]
    m.append({"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"cmd": "cat build.log"}}]})
    m.append({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "noise line\n" * 3000}]})
    for i in range(6 + extra):
        m.append({"role": "assistant" if i % 2 == 0 else "user", "content": f"step {i}"})
    return m


@unittest.skipUnless(BIN, "set LOOM_BIN to a built loom binary to run the end-to-end test")
class EndToEnd(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.upstream = Upstream()
        port = free_port()
        cls.url = f"http://127.0.0.1:{port}"
        cls.tmp = tempfile.TemporaryDirectory()
        env = dict(
            os.environ,
            LOOM_LISTEN=f"127.0.0.1:{port}",
            LOOM_ANTHROPIC_UPSTREAM=cls.upstream.url,
            LOOM_OPENAI_UPSTREAM=cls.upstream.url,
            LOOM_DB=os.path.join(cls.tmp.name, "e2e.db"),
        )
        cls.proc = subprocess.Popen([BIN], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(100):
            try:
                urllib.request.urlopen(cls.url + "/api/sessions", timeout=1).read()
                break
            except OSError:
                time.sleep(0.1)
        else:
            raise RuntimeError("loom did not start")
        cls.api = loom.Loom(cls.url)

    @classmethod
    def tearDownClass(cls):
        cls.proc.kill()
        cls.proc.wait()
        try:
            cls.tmp.cleanup()
        except OSError:
            pass  # Windows may still hold the database file for a moment

    def wait_nodes(self, session, n):
        for _ in range(100):
            if len(self.api.nodes(session)) >= n:
                return
            time.sleep(0.05)
        self.fail("nodes were not recorded")

    def test_configure_before_the_first_request_then_pin_rule_and_remember(self):
        s = "sdk-e2e"
        # Settings can be chosen before the agent has said anything.
        self.api.set_budget(s, 400)
        self.assertEqual(self.api.sessions()[0]["budget_tokens"], 400)

        chat(self.url, s, history())
        self.wait_nodes(s, 9)

        # Pin the decision by what it says.
        ids = self.api.pin(s, match="architecture decision")
        self.assertEqual(len(ids), 1)
        pinned = [n for n in self.api.nodes(s) if n["pinned"]]
        self.assertEqual([n["id"] for n in pinned], ids)

        # A rule that matches the big log, and a note to keep in mind.
        rule = self.api.add_rule(kind="tool_result", min_tokens=1000, action="drop")
        self.assertEqual(self.api.rules()[0]["id"], rule["id"])
        self.api.remember(s, "the parser must stay streaming")

        # In Enforce mode the model gets: the pin, no log, and the note.
        self.api.set_mode(s, "enforce")
        before = len(self.upstream.bodies)
        chat(self.url, s, history())
        sent = self.upstream.bodies[before]
        text = json.dumps(sent)
        self.assertIn("Architecture Decision", text, "pinned content survives the tight budget")
        self.assertNotIn("noise line", text, "the rule dropped the big log")
        self.assertIn("the parser must stay streaming", text, "the remembered note was sent")
        self.assertIn("[loom notes]", sent["messages"][-1]["content"] if isinstance(sent["messages"][-1]["content"], str) else text)

        plan = self.api.plan(s)
        self.assertEqual(plan["mode"], "Enforce")
        self.assertGreaterEqual(plan["notes_tokens"], 1)

        # Undo: the rule and the note go away, and restoring the dropped log brings it back
        # (a dropped node stays dropped until someone restores it).
        dropped = [n for n in self.api.nodes(s) if n["status"] == "Dropped"]
        self.assertEqual(sorted(n["kind"] for n in dropped), ["ToolCall", "ToolResult"], "a call and its result go together")
        self.api.delete_rule(rule["id"])
        for n in dropped:
            self.api.restore(n["id"])
        self.api.set_budget(s, 100_000)
        for f in self.api.knowledge(s)["facts"]:
            if f["inject"]:
                self.api.forget(f["id"])
        before = len(self.upstream.bodies)
        chat(self.url, s, history())
        text = json.dumps(self.upstream.bodies[before])
        self.assertIn("noise line", text)
        self.assertNotIn("[loom notes]", text)

    def test_wrapped_client_requests_land_in_the_named_session(self):
        class Client:
            def __init__(self, **kw):
                self.kw = kw

            def with_options(self, **kw):
                return Client(**kw)

        c = loom.wrap(Client(), session="wrapped", url=self.url)
        body = json.dumps({"model": "m", "messages": [{"role": "user", "content": "hi"}]}).encode()
        req = urllib.request.Request(
            c.kw["base_url"] + "/v1/messages", data=body, headers=dict(c.kw["default_headers"], **{"content-type": "application/json"})
        )
        urllib.request.urlopen(req, timeout=10).read()
        self.wait_nodes("wrapped", 1)
        self.assertIn("wrapped", [s["id"] for s in self.api.sessions()])

    def test_the_real_anthropic_client_works_through_wrap(self):
        try:
            import anthropic
        except ImportError:
            self.skipTest("anthropic is not installed")
        client = loom.wrap(anthropic.Anthropic(api_key="sk-test"), session="real-anthropic", url=self.url)
        before = len(self.upstream.bodies)
        reply = client.messages.create(model="m", max_tokens=16, messages=[{"role": "user", "content": "hello there"}])
        self.assertEqual(reply.content[0].text, "ok", "the answer comes back through Loom")
        self.assertEqual(self.upstream.bodies[before]["messages"][0]["content"], "hello there")
        self.wait_nodes("real-anthropic", 1)

    def test_the_real_openai_client_works_through_wrap(self):
        try:
            import openai
        except ImportError:
            self.skipTest("openai is not installed")
        client = loom.wrap(openai.OpenAI(api_key="sk-test"), session="real-openai", url=self.url)
        reply = client.chat.completions.create(model="m", messages=[{"role": "user", "content": "hello there"}])
        self.assertEqual(reply.choices[0].message.content, "ok")
        self.wait_nodes("real-openai", 1)
        self.assertEqual([s for s in self.api.sessions() if s["id"] == "real-openai"][0]["provider"], "OpenAi")

    def test_sub_agents_show_up_as_one_tree(self):
        class Client:
            def __init__(self, **kw):
                self.kw = kw

            def with_options(self, **kw):
                return Client(**kw)

        def send(c, text):
            body = json.dumps({"model": "m", "messages": [{"role": "user", "content": text}]}).encode()
            hdrs = dict(c.kw["default_headers"], **{"content-type": "application/json"})
            req = urllib.request.Request(c.kw["base_url"] + "/v1/messages", data=body, headers=hdrs)
            urllib.request.urlopen(req, timeout=10).read()

        base = Client()
        send(loom.wrap(base, "team-lead", url=self.url), "plan it")
        send(loom.wrap(base, "team-search", url=self.url, parent="team-lead", agent="researcher"), "search")
        self.wait_nodes("team-search", 1)
        f = self.api.family("team-search")
        self.assertEqual([m["id"] for m in f["members"]], ["team-lead", "team-search"])
        self.assertEqual(f["members"][1]["agent"], "researcher")
        self.assertEqual(f["totals"]["sessions"], 2)

    def test_errors_from_a_real_loom_are_readable(self):
        with self.assertRaises(loom.LoomError) as cm:
            self.api.plan("no-such-session")
        self.assertEqual(cm.exception.status, 404)


if __name__ == "__main__":
    unittest.main()
