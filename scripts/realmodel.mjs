#!/usr/bin/env node
// Try Loom with a real model on OpenRouter: the same read-only task twice through Loom, once in
// Observe mode (nothing changed) and once in Enforce mode under a token budget, then compare.
//
//   1. cp .env.example .env        and fill in OPENROUTER_API_KEY and MODEL
//   2. node scripts/realmodel.mjs  (add --keep to leave Loom running so you can look at the UI)
//
// Settings live in .env (git-ignored) so they are easy to change; real environment variables win.
// The key is passed to the agent and to Loom's upstream only for this run and is never printed or saved.
// Prompts and tool output (this repository's source) go to OpenRouter and are saved in a temporary
// local Loom database, which is deleted at the end.

import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const keep = process.argv.includes("--keep");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---- settings: .env, overridden by real environment variables
function readEnvFile(path) {
  const out = {};
  if (!existsSync(path)) return out;
  for (const raw of readFileSync(path, "utf8").split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;
    const eq = line.indexOf("=");
    if (eq < 1) continue;
    let v = line.slice(eq + 1).trim();
    if ((v.startsWith('"') && v.endsWith('"')) || (v.startsWith("'") && v.endsWith("'"))) v = v.slice(1, -1);
    out[line.slice(0, eq).trim()] = v;
  }
  return out;
}
const file = readEnvFile(join(root, ".env"));
const setting = (k, d = "") => (process.env[k] ?? file[k] ?? d).toString().trim();

const KEY = setting("OPENROUTER_API_KEY");
const MODEL = setting("MODEL");
const BUDGET = Number(setting("BUDGET_TOKENS", "6000"));
const STEPS = Number(setting("MAX_STEPS", "12"));
const SUMMARIZER = setting("SUMMARIZER_MODEL");
const PORT = Number(setting("PORT", "7071"));
const MAX_TOKENS = Number(setting("MAX_OUTPUT_TOKENS", "1200"));

const problems = [];
if (!existsSync(join(root, ".env")) && !process.env.OPENROUTER_API_KEY) problems.push("There is no .env file. Run: cp .env.example .env");
if (!KEY || KEY.includes("...")) problems.push("OPENROUTER_API_KEY is empty in .env");
if (!MODEL) problems.push("MODEL is empty in .env (pick a tool-calling model id from https://openrouter.ai/models)");
if (!(BUDGET >= 500)) problems.push("BUDGET_TOKENS must be a number, at least 500");
if (!(MAX_TOKENS >= 100)) problems.push("MAX_OUTPUT_TOKENS must be at least 100");
if (!(STEPS >= 2 && STEPS <= 40)) problems.push("MAX_STEPS must be between 2 and 40");
if (problems.length) {
  console.error("Cannot start:\n" + problems.map((p) => "  - " + p).join("\n"));
  process.exit(1);
}
const redact = (s) => String(s).split(KEY).join("[key]");

// ---- find the newest loom binary (an old release build next to a fresh debug build is common)
const exe = process.platform === "win32" ? "loom.exe" : "loom";
const built = [join(root, "target", "release", exe), join(root, "target", "debug", exe)].filter(existsSync);
const bin = built.sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];
if (!bin) {
  console.error("No loom binary found. Build it first:  (cd ui && npm install && npm run build) && cargo build --release");
  process.exit(1);
}

const BASE = `http://127.0.0.1:${PORT}`;
const dataDir = mkdtempSync(join(tmpdir(), "loom-real-"));
const loomEnv = {
  ...process.env,
  LOOM_LISTEN: `127.0.0.1:${PORT}`,
  LOOM_OPENAI_UPSTREAM: "https://openrouter.ai/api",
  LOOM_DB: join(dataDir, "real.db"),
  RUST_LOG: "loom_server=warn",
};
if (SUMMARIZER) {
  Object.assign(loomEnv, {
    LOOM_SUMMARIZER_PROVIDER: "openai",
    LOOM_SUMMARIZER_URL: "https://openrouter.ai/api",
    LOOM_SUMMARIZER_MODEL: SUMMARIZER,
    LOOM_SUMMARIZER_API_KEY: KEY,
    // A remote summarizer is slower than a local one; this is a test, not a latency run.
    LOOM_SUMMARIZER_TIMEOUT_MS: "4000",
  });
}
console.log(`Using ${bin}\nModel: ${MODEL}   budget (enforce run): ${BUDGET} tokens   max steps per run: ${STEPS}   summaries: ${SUMMARIZER || "none"}\n`);
const loom = spawn(bin, [], { env: loomEnv, stdio: "inherit" });

let done = false;
function cleanup(code) {
  if (done) return;
  done = true;
  loom.kill();
  setTimeout(() => {
    try { rmSync(dataDir, { recursive: true, force: true }); } catch { /* temp folder; fine */ }
    process.exit(code);
  }, 300);
}
process.on("SIGINT", () => cleanup(130));
loom.on("exit", () => { if (!done) { console.error(`loom exited early. Is port ${PORT} in use? Change PORT in .env.`); cleanup(1); } });

let up = false;
for (let i = 0; i < 60 && !up; i++) {
  try { up = (await fetch(`${BASE}/api/sessions`)).ok; } catch { await sleep(250); }
}
if (!up) { console.error("Loom did not start."); cleanup(1); }

const json = { "content-type": "application/json" };
const api = async (path, init) => { const r = await fetch(BASE + path, init); const t = await r.text(); return t ? JSON.parse(t) : null; };

const TASK = "Explain how Loom resolves a session id for an incoming request. Read the relevant source files and be specific about the header and the fallback.";

function runAgent(session) {
  return new Promise((resolveRun) => {
    const py = process.platform === "win32" ? "python" : "python3";
    const child = spawn(py, ["examples/agent.py", "--base-url", `${BASE}/v1`, "--model", MODEL, "--session", session, "--max-steps", String(STEPS), "--max-tokens", String(MAX_TOKENS), "--root", ".", TASK], {
      cwd: root,
      env: { ...process.env, OPENAI_API_KEY: KEY },
    });
    let out = "";
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (out += d));
    const timer = setTimeout(() => child.kill(), 10 * 60 * 1000);
    child.on("close", (code) => { clearTimeout(timer); resolveRun({ code, out: redact(out) }); });
  });
}

async function measure(session) {
  const turns = await api(`/api/sessions/${encodeURIComponent(session)}/turns`);
  const sum = (k) => turns.reduce((s, t) => s + t[k], 0);
  return { calls: turns.length, asked: sum("request_tokens"), sent: sum("sent_tokens"), rewritten: turns.filter((t) => t.rewritten).length };
}

const results = [];
for (const [label, mode, budget] of [["observe", "Observe", 0], ["enforce", "Enforce", BUDGET]]) {
  const session = `real-${label}`;
  await api("/api/sessions", { method: "POST", headers: json, body: JSON.stringify({ id: session, mode, budget_tokens: budget }) });
  process.stdout.write(`Running the ${label} run (this calls the real model)... `);
  const t0 = Date.now();
  const run = await runAgent(session);
  const secs = ((Date.now() - t0) / 1000).toFixed(0);
  const m = await measure(session);
  const answer = (run.out.split("== answer")[1] ?? "").toLowerCase();
  const finished = answer.length > 0;
  results.push({ label, session, secs, ...m, finished, header: answer.includes("x-loom-session"), fallback: answer.includes("auto-") || answer.includes("hash"), tail: run.out.split("\n").slice(-12).join("\n") });
  console.log(`done in ${secs}s (${m.calls} model calls)`);
  if (!finished) console.log("  The agent did not produce an answer. Last output:\n" + run.out.split("\n").slice(-8).map((l) => "    " + l).join("\n"));
}

const [obs, enf] = results;
const pct = (a, b) => (b ? `${Math.round((1 - a / b) * 100)}%` : "n/a");
console.log(`
| | observe | enforce |
|---|---:|---:|
| model calls | ${obs.calls} | ${enf.calls} |
| tokens the agent asked to send | ${obs.asked} | ${enf.asked} |
| tokens the model actually received | ${obs.sent} | ${enf.sent} |
| calls Loom rewrote | ${obs.rewritten} | ${enf.rewritten} |
| finished with an answer | ${obs.finished ? "yes" : "no"} | ${enf.finished ? "yes" : "no"} |
| answer names the x-loom-session header | ${obs.header ? "yes" : "no"} | ${enf.header ? "yes" : "no"} |
| answer mentions the hash fallback | ${obs.fallback ? "yes" : "no"} | ${enf.fallback ? "yes" : "no"} |
| wall time (s) | ${obs.secs} | ${enf.secs} |

Enforce sent ${pct(enf.sent, enf.asked)} fewer tokens than the agent asked for${enf.rewritten ? "" : " (it never had to rewrite: the budget was not tight enough; lower BUDGET_TOKENS)"}.
Compare the two answers yourself in the Loom UI: ${BASE}/#/s/real-observe  and  ${BASE}/#/s/real-enforce
One run each is an anecdote, not a benchmark: models vary from run to run.
`);

if (keep) {
  console.log("Loom is still running so you can look around. Press Ctrl+C to stop and delete the temporary data.");
  setInterval(() => {}, 1 << 30);
} else {
  cleanup(0);
}
