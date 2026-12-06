#!/usr/bin/env node
// A model you can play by hand (or by a subagent): everything in Loom is real except the model.
//
//   node scripts/relay.mjs run  --dir D [--task "..."] [--port 7072] [--mode Observe|Suggest|Enforce] [--steps 12]
//        starts a relay "model API", a real Loom pointed at it, and the example agent (real, read-only
//        tools) pointed at Loom. Every request the agent makes goes through Loom (recording, graph,
//        knowledge graph, telemetry) and then waits in D/pending for a reply.
//   node scripts/relay.mjs wait --dir D [--timeout 180]     show the next request that needs a reply
//   node scripts/relay.mjs say  --dir D --n N "final answer text"
//   node scripts/relay.mjs call --dir D --n N --tool read_file --args '{"path":"README.md"}' [--tool ... --args ...]
//        reply with one or more tool calls (the agent runs them for real and sends the results back)
//
// The relay never touches anything but D. The agent's tools are read-only and confined to the repo.

import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const [mode, ...rest] = process.argv.slice(2);
const flags = {};
const lists = { tool: [], args: [] };
const positional = [];
for (let i = 0; i < rest.length; i++) {
  if (rest[i].startsWith("--")) {
    const k = rest[i].slice(2);
    const v = rest[i + 1];
    i++;
    if (k in lists) lists[k].push(v);
    else flags[k] = v;
  } else positional.push(rest[i]);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const dir = flags.dir ? resolve(flags.dir) : null;
if (!mode || !dir) {
  console.error("usage: node scripts/relay.mjs run|wait|say|call --dir <folder> ...  (see the comment at the top of this file)");
  process.exit(2);
}
const P = (name) => join(dir, name);
const num = (n) => String(n).padStart(3, "0");

// ------------------------------------------------------------------ describing a request compactly
const clip = (s, n) => (s.length > n ? s.slice(0, n) + ` ... [${s.length - n} more characters]` : s);
function text(c) {
  if (typeof c === "string") return c;
  if (Array.isArray(c)) return c.map((b) => b.text ?? JSON.stringify(b)).join("\n");
  return c == null ? "" : JSON.stringify(c);
}
function describe(n, body) {
  const msgs = body.messages ?? [];
  const lines = [`REQUEST #${n}  (${msgs.length} messages so far)`];
  lines.push("tools you may call: " + (body.tools ?? []).map((t) => `${t.function.name}(${Object.keys(t.function.parameters?.properties ?? {}).join(", ")})`).join("; "));
  const first = msgs.find((m) => m.role === "user");
  if (first) lines.push("TASK: " + clip(text(first.content), 700));
  lines.push("--- most recent messages ---");
  for (const m of msgs.slice(-4)) {
    if (m.role === "system") continue;
    if (m.role === "assistant" && m.tool_calls?.length) {
      lines.push("[assistant called] " + m.tool_calls.map((c) => `${c.function.name}(${c.function.arguments})`).join("; "));
    } else if (m.role === "tool") {
      lines.push("[tool result] " + clip(text(m.content), 2500));
    } else {
      lines.push(`[${m.role}] ` + clip(text(m.content), 700));
    }
  }
  return lines.join("\n");
}

// ------------------------------------------------------------------ helpers for the replying side
if (mode === "wait") {
  const deadline = Date.now() + Number(flags.timeout ?? 180) * 1000;
  while (Date.now() < deadline) {
    if (existsSync(P("done.json"))) {
      console.log("DONE\n" + readFileSync(P("done.json"), "utf8"));
      process.exit(0);
    }
    if (existsSync(P("pending"))) {
      const next = readdirSync(P("pending")).sort().find((f) => !existsSync(P(`answers/${f}`)));
      if (next) {
        const { n, body } = JSON.parse(readFileSync(P(`pending/${next}`), "utf8"));
        console.log(describe(n, body));
        process.exit(0);
      }
    }
    await sleep(300);
  }
  console.log("TIMEOUT: nothing needs a reply (the run may not have started, or it has stopped)");
  process.exit(1);
}

if (mode === "say" || mode === "call") {
  const n = Number(flags.n);
  if (!n) { console.error("--n <request number> is required"); process.exit(2); }
  mkdirSync(P("answers"), { recursive: true });
  let answer;
  if (mode === "say") {
    answer = { content: positional.join(" ") };
    if (!answer.content.trim()) { console.error("give the answer text"); process.exit(2); }
  } else {
    if (!lists.tool.length) { console.error("give at least one --tool"); process.exit(2); }
    answer = { tool_calls: lists.tool.map((name, i) => { const a = lists.args[i] ?? "{}"; JSON.parse(a); return { name, arguments: a }; }) };
  }
  writeFileSync(P(`answers/${num(n)}.json`), JSON.stringify(answer));
  console.log(`replied to #${n}: ${mode === "say" ? "final answer" : answer.tool_calls.map((c) => c.name).join(", ")}`);
  process.exit(0);
}

if (mode !== "run") { console.error(`unknown mode ${mode}`); process.exit(2); }

// ------------------------------------------------------------------ run: relay + Loom + agent
rmSync(dir, { recursive: true, force: true });
mkdirSync(P("pending"), { recursive: true });
mkdirSync(P("answers"), { recursive: true });

let counter = 0;
const tokens = (s) => Math.ceil(s.length / 4);
const relay = http.createServer((req, res) => {
  const chunks = [];
  req.on("data", (c) => chunks.push(c));
  req.on("end", async () => {
    if (req.method !== "POST" || !req.url.endsWith("/chat/completions")) { res.statusCode = 404; return res.end("relay: only chat completions"); }
    let body;
    try { body = JSON.parse(Buffer.concat(chunks).toString()); } catch { res.statusCode = 400; return res.end("bad json"); }
    const n = ++counter;
    writeFileSync(P(`pending/${num(n)}.json`), JSON.stringify({ n, body }));
    const file = P(`answers/${num(n)}.json`);
    const deadline = Date.now() + 10 * 60 * 1000;
    while (!existsSync(file) && Date.now() < deadline) await sleep(250);
    if (!existsSync(file)) { res.statusCode = 504; return res.end("relay: no reply in time"); }
    await sleep(50); // let the writer finish
    const a = JSON.parse(readFileSync(file, "utf8"));
    const message = a.tool_calls
      ? { role: "assistant", content: null, tool_calls: a.tool_calls.map((c, i) => ({ id: `call_${n}_${i}`, type: "function", function: { name: c.name, arguments: c.arguments } })) }
      : { role: "assistant", content: a.content };
    const prompt = tokens(JSON.stringify(body.messages ?? []));
    const completion = tokens(JSON.stringify(message));
    res.setHeader("content-type", "application/json");
    res.end(JSON.stringify({
      id: `relay-${n}`, object: "chat.completion", created: Math.floor(Date.now() / 1000), model: body.model ?? "relay",
      choices: [{ index: 0, message, finish_reason: a.tool_calls ? "tool_calls" : "stop" }],
      usage: { prompt_tokens: prompt, completion_tokens: completion, total_tokens: prompt + completion, prompt_tokens_details: { cached_tokens: 0 } },
    }));
  });
}).listen(0, "127.0.0.1");
await new Promise((r) => relay.once("listening", r));

const exe = process.platform === "win32" ? "loom.exe" : "loom";
const bins = [join(root, "target", "release", exe), join(root, "target", "debug", exe)].filter(existsSync);
const bin = bins.sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];
if (!bin) { console.error("No loom binary: cargo build first"); process.exit(1); }
const port = Number(flags.port ?? 7072);
const BASE = `http://127.0.0.1:${port}`;
const dbDir = mkdtempSync(join(tmpdir(), "loom-relay-"));
const loom = spawn(bin, [], {
  env: { ...process.env, LOOM_LISTEN: `127.0.0.1:${port}`, LOOM_OPENAI_UPSTREAM: `http://127.0.0.1:${relay.address().port}`, LOOM_DB: join(dbDir, "relay.db"), RUST_LOG: "loom_server=warn" },
  stdio: "inherit",
});
let up = false;
for (let i = 0; i < 60 && !up; i++) { try { up = (await fetch(`${BASE}/api/sessions`)).ok; } catch { await sleep(250); } }
if (!up) { console.error("Loom did not start (port in use? try --port)"); process.exit(1); }

const session = flags.session ?? "relay-demo";
await fetch(`${BASE}/api/sessions`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ id: session, mode: flags.mode ?? "Observe" }) });

const task = flags.task ?? "Explain how Loom turns an agent's tool calls into knowledge-graph entities and facts. Read the relevant source and name the key functions.";
console.log(`Loom: ${BASE}/#/s/${session}\nMetrics: ${BASE}/metrics\nTask: ${task}\nWaiting for replies in ${dir}\n`);
const py = process.platform === "win32" ? "python" : "python3";
const agent = spawn(py, ["examples/agent.py", "--base-url", `${BASE}/v1`, "--model", "claude-subagent", "--session", session, "--max-steps", String(flags.steps ?? 12), "--root", ".", task], { cwd: root });
let out = "";
agent.stdout.on("data", (d) => { out += d; process.stdout.write(d); });
agent.stderr.on("data", (d) => { out += d; process.stderr.write(d); });
agent.on("close", (code) => {
  writeFileSync(P("done.json"), JSON.stringify({ exit: code, output: out.split("\n").slice(-30).join("\n") }));
  console.log(`\nAgent finished (exit ${code}). Loom stays up at ${BASE}  (stop this process to shut it down).`);
});
const stop = () => { loom.kill(); relay.close(); agent.kill(); setTimeout(() => { try { rmSync(dbDir, { recursive: true, force: true }); } catch {} process.exit(0); }, 300); };
process.on("SIGINT", stop);
process.on("SIGTERM", stop);
setInterval(() => {}, 1 << 30);
