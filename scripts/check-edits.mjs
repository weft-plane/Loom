#!/usr/bin/env node
// Prove that a context edit changes what the model actually receives.
//
// It starts Loom with a logging server standing in for the model's API, plants two facts in a
// conversation, drops one of them the way the web UI does (PATCH /api/nodes/{id}), then sends the
// next request and looks at the body that really left Loom. PASS means the dropped fact is gone from
// the upstream body and the untouched fact is still there. No API key, nothing leaves your machine.
//
//   node scripts/check-edits.mjs                # exit code 0 = edits work, 1 = they did not
//   node scripts/check-edits.mjs --keep         # also leave Loom running afterwards (UI on :7071)
//   node scripts/check-edits.mjs --bin path/to/loom --port 7071
//
// Needs Node 18+ and a built binary (cargo build).

import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, statSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const args = process.argv.slice(2);
const value = (n, d) => (args.includes(n) ? args[args.indexOf(n) + 1] : d);
const keep = args.includes("--keep");
const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const exe = process.platform === "win32" ? "loom.exe" : "loom";
const built = [join(root, "target", "release", exe), join(root, "target", "debug", exe)].filter(existsSync);
const bin = value("--bin") ?? process.env.LOOM_BIN ?? built.sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];
if (!bin || !existsSync(bin)) {
  console.error("Could not find the loom binary. Run `cargo build` first, or pass --bin <path>.");
  process.exit(1);
}
const port = Number(value("--port", "7071"));
const BASE = `http://127.0.0.1:${port}`;
const SESSION = "edit-check";
const DROP_WORD = "PELICAN";
const KEEP_WORD = "MANGO";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// The stand-in model API: records every body Loom forwards, answers with a minimal reply.
const received = [];
const upstream = http
  .createServer((q, r) => {
    const chunks = [];
    q.on("data", (c) => chunks.push(c));
    q.on("end", () => {
      received.push(Buffer.concat(chunks).toString());
      r.setHeader("content-type", "application/json");
      r.end(JSON.stringify({ id: "msg_1", type: "message", role: "assistant", model: "check", content: [{ type: "text", text: "ok" }], usage: { input_tokens: 1, output_tokens: 1 } }));
    });
  })
  .listen(0, "127.0.0.1");
await new Promise((r) => upstream.once("listening", r));

const loom = spawn(bin, [], {
  env: {
    ...process.env,
    LOOM_LISTEN: `127.0.0.1:${port}`,
    LOOM_ANTHROPIC_UPSTREAM: `http://127.0.0.1:${upstream.address().port}`,
    LOOM_DB: join(mkdtempSync(join(tmpdir(), "loom-check-")), "check.db"),
    RUST_LOG: "loom_server=warn",
  },
  stdio: "inherit",
});
const stop = () => {
  loom.kill();
  upstream.close();
};
process.on("SIGINT", () => (stop(), process.exit(130)));

async function up() {
  for (let i = 0; i < 60; i++) {
    try {
      if ((await fetch(`${BASE}/healthz`)).ok || true) return true;
    } catch {
      await sleep(250);
    }
  }
  return false;
}
if (!(await up())) {
  console.error("Loom did not start.");
  stop();
  process.exit(1);
}

const api = async (method, path, body) => {
  const r = await fetch(BASE + path, { method, headers: { "content-type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
  if (!r.ok) throw new Error(`${method} ${path} -> ${r.status} ${await r.text()}`);
  const t = await r.text();
  return t ? JSON.parse(t) : null;
};
const send = (messages) =>
  fetch(`${BASE}/v1/messages`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-api-key": "test", "anthropic-version": "2023-06-01", "x-loom-session": SESSION },
    body: JSON.stringify({ model: "check", max_tokens: 16, system: "You are a careful assistant.", messages }),
  }).then((r) => r.text());

// A conversation with two facts early on and plenty of turns after them, so neither sits in the
// newest few messages that Loom always protects.
const turns = [];
const say = (role, text) => turns.push({ role, content: text });
say("user", "Help me plan a small project. I will tell you things as we go.");
say("assistant", "Sure, go ahead.");
say("user", `Remember this: the code word is ${DROP_WORD}.`);
say("assistant", "Noted.");
say("user", `Also remember: my favourite fruit is ${KEEP_WORD}.`);
say("assistant", "Noted that too.");
for (let i = 1; i <= 5; i++) {
  say("user", `Filler question ${i}: what is a good name for module number ${i}?`);
  say("assistant", `Filler answer ${i}: call it module_${i}.`);
}

let failed = 0;
const check = (ok, label) => {
  console.log(`${ok ? "PASS" : "FAIL"}  ${label}`);
  if (!ok) failed++;
};

try {
  // 1. Observe mode (the default): the model gets the original request.
  await send([...turns, { role: "user", content: "What are my two remembered things?" }]);
  check(received[0]?.includes(DROP_WORD) && received[0]?.includes(KEEP_WORD), `request 1 (Observe): upstream received both ${DROP_WORD} and ${KEEP_WORD}`);

  // 2. Edit in the UI's way: find the node, force Drop. Turn on Enforce with a roomy budget so any
  //    change comes from the edit and not from budget pressure.
  const nodes = await api("GET", `/api/sessions/${SESSION}/nodes`);
  const node = nodes.find((n) => (n.preview ?? "").includes(DROP_WORD));
  check(!!node, `Loom recorded a node containing ${DROP_WORD}`);
  if (!node) throw new Error("nothing to edit");
  await api("PATCH", `/api/nodes/${node.id}`, { user_action: "Drop" });
  await api("PUT", `/api/sessions/${SESSION}`, { mode: "Enforce", budget_tokens: 100000 });

  // 3. The next request is the same conversation plus one new message.
  await send([...turns, { role: "user", content: "Tell me what you remember." }]);
  const body = received[1] ?? "";
  check(received.length >= 2, "request 2 reached the upstream");
  check(!body.includes(DROP_WORD), `request 2 (Enforce, node dropped): ${DROP_WORD} is NOT in what the model received`);
  check(body.includes(KEEP_WORD), `request 2: the untouched fact ${KEEP_WORD} is still there`);
  console.log(`\nmessages sent to the model: request 1 = ${JSON.parse(received[0]).messages.length}, request 2 = ${body ? JSON.parse(body).messages.length : "?"}`);

  // 4. Undo it with Restore (the UI's Restore button). Setting the dropdown back to Auto is not
  //    enough: a node that was dropped stays dropped until it is restored.
  await api("POST", `/api/nodes/${node.id}/restore`);
  await send([...turns, { role: "user", content: "And now?" }]);
  check((received[2] ?? "").includes(DROP_WORD), `request 3 (node restored): ${DROP_WORD} is back`);
} catch (e) {
  console.error("error:", e.message);
  failed++;
}

console.log(failed ? `\n${failed} check(s) failed: the edit did not do what it should.` : "\nAll checks passed: the edit changes what the model receives.");
if (keep && !failed) {
  console.log(`Loom is still running at ${BASE} (session "${SESSION}"). Ctrl+C to stop.`);
  await new Promise(() => {});
}
stop();
process.exit(failed ? 1 : 0);
