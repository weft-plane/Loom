#!/usr/bin/env node
// Run Loom with a ready-made demo: an agent team, recorded choices for the learning card, long
// content for "Show more", a remembered fact, and metrics. The "model" is a tiny fake server, so
// nothing leaves your machine and no API key is needed. Ctrl+C stops everything.
//
//   node scripts/demo.mjs                 # http://127.0.0.1:7070, fresh database
//   node scripts/demo.mjs --port 8080 --open
//   node scripts/demo.mjs --bin path/to/loom
//
// Needs Node 18+ and a built binary:  (cd ui && npm install && npm run build) && cargo build --release

import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, rmSync, statSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const args = process.argv.slice(2);
const flag = (name) => args.includes(name);
const value = (name, fallback) => (args.includes(name) ? args[args.indexOf(name) + 1] : fallback);

if (flag("--help") || flag("-h")) {
  console.log("usage: node scripts/demo.mjs [--port 7070] [--bin path/to/loom] [--open]");
  process.exit(0);
}

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const exe = process.platform === "win32" ? "loom.exe" : "loom";
const mtime = (p) => statSync(p).mtimeMs;

// An explicit choice wins; otherwise the most recently built binary (an old release build next to a
// fresh debug build is easy to end up with, and would quietly demo old behaviour).
const explicit = value("--bin") ?? process.env.LOOM_BIN;
const built = [join(root, "target", "release", exe), join(root, "target", "debug", exe)].filter(existsSync);
const bin = explicit ?? built.sort((a, b) => mtime(b) - mtime(a))[0];
if (!bin || !existsSync(bin)) {
  console.error(
    ["Could not find the loom binary. Build it first:", "  (cd ui && npm install && npm run build)", "  cargo build --release", "or pass --bin <path>."].join("\n"),
  );
  process.exit(1);
}

/** Newest modification time under a folder, for the source files that end up in the binary. */
function newest(dir, ext) {
  let t = 0;
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) t = Math.max(t, e.name === "target" || e.name === "node_modules" ? 0 : newest(p, ext));
    else if (ext.some((x) => e.name.endsWith(x))) t = Math.max(t, mtime(p));
  }
  return t;
}
try {
  if (newest(join(root, "crates"), [".rs", ".sql"]) > mtime(bin) + 1000) {
    console.warn(`Warning: ${bin} is older than the Rust source, so the demo may show old behaviour. Rebuild with: cargo build --release\n`);
  }
} catch {
  /* not a checkout (for example the script was copied out): skip the check */
}
console.log(`Using ${bin}`);

const port = Number(value("--port", "7070"));
const BASE = `http://127.0.0.1:${port}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// A stand-in for the model: replies with a streamed message that reports token usage, so the
// metrics (including provider cache reads) have something to show.
const upstream = http
  .createServer((q, r) => {
    q.resume();
    q.on("end", () => {
      r.setHeader("content-type", "text/event-stream");
      r.end(
        'event: message_start\ndata: {"type":"message_start","message":{"usage":{"input_tokens":420,"cache_read_input_tokens":1800,"output_tokens":1}}}\n\n' +
          'event: message_delta\ndata: {"type":"message_delta","usage":{"output_tokens":64}}\n\n',
      );
    });
  })
  .listen(0, "127.0.0.1");
await new Promise((r) => upstream.once("listening", r));

const dataDir = mkdtempSync(join(tmpdir(), "loom-demo-"));
const loom = spawn(bin, [], {
  env: {
    ...process.env,
    LOOM_LISTEN: `127.0.0.1:${port}`,
    LOOM_ANTHROPIC_UPSTREAM: `http://127.0.0.1:${upstream.address().port}`,
    LOOM_DB: join(dataDir, "demo.db"),
    RUST_LOG: "loom_server=warn",
  },
  stdio: "inherit",
});

let stopping = false;
function stop(code = 0) {
  if (stopping) return;
  stopping = true;
  loom.kill();
  upstream.close();
  setTimeout(() => {
    try {
      rmSync(dataDir, { recursive: true, force: true });
    } catch {
      /* Windows may still hold the file for a moment; it is in the temp folder anyway */
    }
    process.exit(code);
  }, 300);
}
process.on("SIGINT", () => stop(0));
process.on("SIGTERM", () => stop(0));
loom.on("exit", (code) => {
  if (!stopping) {
    console.error(`loom exited early (code ${code}). Is port ${port} already in use? Try --port.`);
    stop(1);
  }
});

// wait until it answers
let up = false;
for (let i = 0; i < 60 && !up; i++) {
  try {
    up = (await fetch(`${BASE}/api/sessions`)).ok;
  } catch {
    await sleep(250);
  }
}
if (!up) {
  console.error("Loom did not start in time.");
  stop(1);
}

const json = { "content-type": "application/json" };
const chat = (session, messages, headers = {}) =>
  fetch(`${BASE}/v1/messages`, {
    method: "POST",
    headers: { "x-loom-session": session, ...json, ...headers },
    body: JSON.stringify({ model: "claude-demo", system: "You are a careful coding agent.", messages }),
  }).then((r) => r.text());
const api = async (path, init) => {
  const r = await fetch(BASE + path, init);
  const t = await r.text();
  return t ? JSON.parse(t) : null;
};
const patch = (id, body) => fetch(`${BASE}/api/nodes/${id}`, { method: "PATCH", headers: json, body: JSON.stringify(body) });

// The lead agent: some turns about the parser, some chatter, one long tool output.
const log = Array.from({ length: 40 }, (_, i) => `2024-03-0${1 + (i % 9)} 12:0${i % 10}:${10 + i} info worker-${i % 7} processed ${100 + i * 3} items in ${20 + i} ms`).join("\n");
const m = [{ role: "user", content: "Refactor the auth parser and keep notes as you go." }];
m.push({ role: "assistant", content: [{ type: "text", text: "Reading the module." }, { type: "tool_use", id: "t1", name: "read_file", input: { path: "src/auth/parser.rs" } }] });
m.push({ role: "user", content: [{ type: "tool_result", tool_use_id: "t1", content: "fn parse_token(input: &str) -> Token {\n    // BUG: off by one when the header has a trailing space\n    let end = input.len() - 1;\n    Token::new(&input[..end])\n}\n\nfn parse_claims(body: &str) -> Claims {\n    serde_json::from_str(body).unwrap()\n}\n" }] });
m.push({ role: "assistant", content: [{ type: "tool_use", id: "t2", name: "run_command", input: { command: "cargo test auth" } }] });
m.push({ role: "user", content: [{ type: "tool_result", tool_use_id: "t2", content: `${log}\nFAILED: parser tokenizer rejects trailing space (ticket AUTH-4417)` }] });
for (let i = 0; i < 6; i++) {
  m.push({ role: "assistant", content: `The parser tokenizer splits the header wrongly in case ${i}.` });
  m.push({ role: "user", content: `weather lunch holiday banana ${i}` });
}
m.push({ role: "assistant", content: "Looking at it now." });
m.push({ role: "user", content: "parser tokenizer: fix the trailing space bug please" });
await chat("refactor-auth", m);

// Sub-agents, linked to their parents.
await chat("refactor-auth/search", [{ role: "user", content: `Find every caller of parse_token and list them. ${"context ".repeat(300)}` }], { "x-loom-parent-session": "refactor-auth", "x-loom-agent": "researcher" });
await chat("refactor-auth/search/grep", [{ role: "user", content: "grep -rn parse_token src/" }], { "x-loom-parent-session": "refactor-auth/search", "x-loom-agent": "grep" });
await chat("refactor-auth/tests", [{ role: "user", content: `Write regression tests for the trailing space case. ${"details ".repeat(120)}` }], { "x-loom-parent-session": "refactor-auth", "x-loom-agent": "tests" });
await sleep(900);

// Choices for the "Learn from my choices" card: pin what is about the task, drop the chatter.
const nodes = await api("/api/sessions/refactor-auth/nodes");
for (const n of nodes.filter((n) => n.preview.includes("splits the header")).slice(0, 6)) await patch(n.id, { pinned: true });
for (const n of nodes.filter((n) => n.preview.includes("weather lunch")).slice(0, 6)) await patch(n.id, { user_action: "Drop" });

// A fact the user wants remembered (sent to the model in Enforce mode).
const entity = await api("/api/sessions/refactor-auth/knowledge/entities", { method: "POST", headers: json, body: JSON.stringify({ kind: "Note", name: "auth ticket" }) });
await api("/api/sessions/refactor-auth/knowledge/facts", {
  method: "POST",
  headers: json,
  body: JSON.stringify({ subject_id: entity.id, predicate: "note", text: "the trailing space bug is ticket AUTH-4417", inject: true }),
});

const url = `${BASE}/#/s/refactor-auth`;
console.log(`
Loom demo is running.

  Open        ${url}
  Agents tab  ${url}?tab=agents        (a team of 4 agents)
  Plan tab    ${url}?tab=plan          (open "Learn from my choices")
  Knowledge   ${url}?tab=knowledge     (a fact marked to send to the model)
  Metrics     ${BASE}/metrics

Context tab: look for "Show more" on the long tool output, and "Edit text" on any message.
The model is a fake, so nothing leaves your machine. Press Ctrl+C to stop.
`);

if (flag("--open")) {
  const [cmd, cmdArgs] = process.platform === "win32" ? ["cmd", ["/c", "start", "", url]] : process.platform === "darwin" ? ["open", [url]] : ["xdg-open", [url]];
  spawnSync(cmd, cmdArgs, { stdio: "ignore" });
}
setInterval(() => {}, 1 << 30);
