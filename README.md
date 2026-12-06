# Loom

A control plane for agent context. Loom sits between an agent and its model API, shows what the agent's context holds right now, and lets you pin, weight, summarize or drop items before each call.

It works with any agent framework without code changes: point the agent's base URL at Loom.

**Download (Windows):** [loom.zip](https://github.com/weft-plane/Loom/releases/latest/download/loom.zip) from the [latest release](https://github.com/weft-plane/Loom/releases/latest). Unzip it, double-click `loom.exe`, and open http://localhost:7070. macOS and Linux: build from source (see Install).

**Try it without installing anything:** the [interactive demo](https://weft-plane.github.io/Loom-guide/demo/) runs Loom's real web UI and planner in your browser with a sample session (for illustration only). The [setup guide](https://weft-plane.github.io/Loom-guide/) walks through installing the real thing.

> **Status: early.** Loom records and visualizes context, plans what to keep, summarize or drop, and (in **Enforce** mode) rewrites requests to match the plan before they are sent. Every session starts in **Observe** mode, where the model always receives the original request. Enforce has only been tried against small local models so far.

## Functions

- **Transparent proxy** for Anthropic (`/v1/messages`) and OpenAI-style (`/v1/chat/completions`, `/v1/responses`, ...) APIs. Streaming responses are forwarded byte for byte. API keys pass straight through and are never stored.
- **Context tracking.** Every request is split into nodes (system, user, assistant, tool call, tool result, file, memory), deduplicated across turns, and stored in SQLite with token estimates.
- **Relation graph.** Tool call/result pairs, turn order, newer reads superseding older ones, and mentions of earlier files.
- **Policy engine.** Scores every node and plans keep / summarize / drop within a token budget, with a reason per node. Hard constraints always hold: system prompt, pinned nodes, latest user message, recent context, tool pairs, and blocks that cannot be edited safely (thinking, images).
- **Modes.** `Observe` records only. `Suggest` also shows the plan and prepares summaries, but still sends the original request. `Enforce` rewrites the request: dropped nodes are removed, summarized tool results and messages are replaced by short summaries, and the result is validated (role order, tool call/result pairing) before sending. If anything fails, or the plan changes nothing, the original request is sent unchanged.
- **Summaries.** Produced by a model you configure, cached by content hash, and generated in the background: a request never waits longer than `LOOM_SUMMARIZER_TIMEOUT_MS` (default 300 ms). A summary that is not ready is skipped for that call (the node is kept if it fits, else dropped) and used on the next one.
- **Prompt-cache friendly.** Decisions for the part of the request that was already sent are repeated, so the provider's prompt cache stays valid, unless the budget forces changes.
- **Knowledge graph you can edit.** Loom extracts what an agent has seen and done into entities (goal, files, symbols, commands, errors) and facts about them ("this file defines these functions", "this command failed with this error"), each linked to the context node it came from. In the Knowledge tab you can add, change, link and delete things and facts. Tick a fact to **send it to the model**: in Enforce mode it is appended as a `[loom notes]` block to the end of the last user message, so the provider's prompt cache for everything before it is untouched, and its tokens are taken from the budget. You can also **replace the text of a context node** (Context tab, "Edit text"); the original is kept and "Use the original again" restores it. Nothing you add or edit reaches the model outside Enforce mode.
- **Guided tutorial.** The **Tutorial** button in the top bar (always there) starts a 49-step walkthrough of every feature, with the next step unlocked by clicking the thing it points at. It works on an empty Loom: it creates a demo session (with sub-agents, a long tool output, a knowledge graph) and can run a sample request through the real Enforce pipeline with no model, so you can see a request being trimmed. You can leave and resume, jump via a contents menu, and remove the demo data at the end. Nothing you do in the demo is recorded for learning.
- **Access control for sharing one Loom.** Set `LOOM_API_TOKEN` (one secret, or `alice:secret,bob:secret` for one per person) and the control API, live events and metrics need that token; the web UI asks for it. Loom refuses to listen beyond loopback without one. The model proxy stays open unless you set `LOOM_PROTECT_PROXY=1`, then agents send `x-loom-token`. See Privacy and security for what this does and does not give you.
- **Detail-loss benchmark.** `cargo run --release -p loom-server --example detail_loss` plants facts in a long scripted task and measures which survive a sliding window, repeated compaction, and Loom under the same token budget. Results, method and limits are in [docs/detail-loss.md](docs/detail-loss.md).
- **Relevance by meaning (optional).** Set `LOOM_EMBEDDINGS_MODEL` (any OpenAI-style `/v1/embeddings` server: OpenAI, Ollama, vLLM, llama.cpp) and Loom embeds each node in the background, cached by content hash, so a node about the "automobile engine" scores as relevant to a question about a "car" even though they share no words. Meaning only ever adds to word-overlap relevance, never lowers it. Nodes that say nearly the same thing get `Similar` edges (shown, and toggleable, in the Graph tab). If the embeddings server is missing, slow or wrong, scoring quietly uses word overlap, and Enforce never waits more than `LOOM_EMBEDDINGS_QUERY_TIMEOUT_MS` (default 400) for it.
- **Learns your preferences.** Every pin, restore and forced Keep, Summarize or Drop is recorded with the node's score features at that moment. The Plan tab's "Learn from my choices" card fits the five scoring weights to them (a small logistic regression pulled towards the current weights, so a few clicks cannot swing anything), shows how well the old and new weights rank your choices, and changes nothing until you apply it to a session or as the default. It refuses weights that rank your choices worse than the current ones.
- **Multi-agent view.** An agent that starts helpers can name the parent session on their requests (`x-loom-parent-session`, plus `x-loom-agent` for a label). Loom links the sessions into a tree: the session list nests sub-agents under their parent, and an Agents tab shows every agent in the team with how much context each holds. Each agent keeps its own context, plan and settings. Links that would make a loop are refused.
- **Metrics and traces.** `GET /metrics` serves Prometheus metrics (tokens requested and sent, tokens saved, proxy overhead, fail-open count, provider cache reads). Set `LOOM_OTLP_ENDPOINT` to export one OpenTelemetry span per chat request, using the GenAI semantic conventions, to Jaeger, Langfuse, Grafana Tempo or any OTLP collector.
- **Python SDK** (`sdk/python`, no dependencies): `loom.wrap(anthropic.Anthropic(), session="refactor-auth")`, then `loom.set_budget`, `loom.pin`, `loom.add_rule`, `loom.remember`.
- **Web UI** served by the same binary: sessions, context list with per-node controls (pin, importance, forced action, restore), plan preview, a context graph (a hub-and-spoke map of what the model sees, with blocks for your pins and rules, the prompt-cache prefix, the token budget, and older reads a newer read has replaced; plus a per-layer token breakdown and a per-turn timeline), rules editor, and a turn-to-turn diff. Updates arrive live over a WebSocket.

Token counts are estimates (about 1 token per 4 characters). Plans use real summary sizes once a summary exists and estimates before that.

## Install

**Prebuilt binary.** Download the archive for your system from the [releases page](https://github.com/AdityaShome/Loom/releases) (Linux x86-64, macOS Intel and Apple silicon, Windows x86-64), check it against the `.sha256` file, unpack it and run `loom`.

**Container.**

```sh
docker run -d --name loom -p 127.0.0.1:7070:7070 -v loom-data:/data \
  -e LOOM_API_TOKEN=pick-a-long-random-secret ghcr.io/adityashome/loom:latest
```

Inside a container Loom listens on all interfaces, so it will not start without `LOOM_API_TOKEN` (or `LOOM_ALLOW_INSECURE=1` if you accept that). Publish the port on `127.0.0.1` as shown unless you want other machines to reach it, and put a TLS-terminating proxy in front if you do: tokens travel in clear text over plain HTTP. Settings are the usual `LOOM_*` environment variables (`-e LOOM_ANTHROPIC_UPSTREAM=...`), and the database lives in the `/data` volume. From inside a container, an agent or an Ollama on the host is reached at `host.docker.internal`.

**With Cargo.**

```sh
cargo install --git https://github.com/AdityaShome/Loom loom-server --locked
```

This builds the web UI too when Node.js is installed (without it you get a working binary with no UI and a build warning). `loom --version` and `loom --help` work; everything else is configured through environment variables.

## Quick start

From a checkout; requires a recent Rust toolchain and Node.js.

```sh
# 1. Build the web UI (it is embedded into the binary)
cd ui
npm install
npm run build
cd ..

# 2. Run Loom
cargo run --release
```

Open <http://localhost:7070> for the UI, then point your agent at Loom.

**Anthropic**

```sh
export ANTHROPIC_BASE_URL=http://localhost:7070
```

**OpenAI-compatible**

```sh
export OPENAI_BASE_URL=http://localhost:7070/v1
```

Requests appear in the UI as sessions. To name a session explicitly, send an `x-loom-session` header; otherwise Loom derives one from the system prompt and first user message. For a sub-agent, also send `x-loom-parent-session` (the parent's session name) and optionally `x-loom-agent` (a label such as `researcher`). Loom's headers are removed before the request is forwarded.

## Configuration

| Variable | Default | Purpose |
|---|---|---|
| `LOOM_LISTEN` | `127.0.0.1:7070` | Address to listen on |
| `LOOM_ANTHROPIC_UPSTREAM` | `https://api.anthropic.com` | Upstream for Anthropic-style paths (`LOOM_UPSTREAM` also works) |
| `LOOM_OPENAI_UPSTREAM` | `https://api.openai.com` | Upstream for OpenAI-style paths |
| `LOOM_DB` | `loom.db` | SQLite file for recorded sessions |
| `LOOM_SUMMARIZER_MODEL` | unset | Model used for summaries. Without it, Enforce can only keep or drop |
| `LOOM_SUMMARIZER_PROVIDER` | `openai` | `openai` (also Ollama, vLLM, llama.cpp) or `anthropic` |
| `LOOM_SUMMARIZER_URL` | the provider's upstream | Base URL of the summarizer |
| `LOOM_SUMMARIZER_API_KEY` | unset | Key for the summarizer. If unset, the triggering request's own credentials are reused when the provider matches (held in memory only) |
| `LOOM_SUMMARIZER_TIMEOUT_MS` | `300` | How long a request may wait for summaries |
| `LOOM_SUMMARIZER_EXTRA` | unset | JSON merged into the summarizer request body (default for Qwen3 models: `{"reasoning_effort":"none"}`) |
| `LOOM_API_TOKEN` | unset | Token required for the control API, live events and metrics: `secret`, or `alice:secret,bob:secret` (each at least 8 characters). Needed to listen beyond loopback |
| `LOOM_PROTECT_PROXY` | unset | `1` to also require `x-loom-token` on proxied model requests (needs `LOOM_API_TOKEN`) |
| `LOOM_ALLOW_INSECURE` | unset | `1` to listen beyond loopback without a token, on a network you trust |
| `LOOM_EMBEDDINGS_MODEL` | unset | Embeddings model for relevance by meaning and similarity edges. Without it, relevance is word overlap |
| `LOOM_EMBEDDINGS_URL` | the OpenAI upstream | Base URL of an OpenAI-style server (`/v1/embeddings` is appended), e.g. `http://localhost:11434` for Ollama |
| `LOOM_EMBEDDINGS_API_KEY` | unset | Key for that server (not needed for a local one) |
| `LOOM_EMBEDDINGS_TIMEOUT_MS`, `LOOM_EMBEDDINGS_QUERY_TIMEOUT_MS` | `10000`, `400` | Background batch timeout, and how long Enforce waits to embed the latest user message |
| `LOOM_OTLP_ENDPOINT` | unset | OTLP/HTTP collector base URL (for example `http://localhost:4318`); spans go to `/v1/traces`. The standard `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, `OTEL_EXPORTER_OTLP_HEADERS` and `OTEL_SERVICE_NAME` also work |
| `RUST_LOG` | `loom_server=info` | Log filter |

### Trying it with a local model

Point the OpenAI upstream at a local server (Ollama, vLLM, llama.cpp), and optionally use a local model for summaries too:

```sh
ollama pull qwen3:8b
export LOOM_OPENAI_UPSTREAM=http://localhost:11434
export LOOM_SUMMARIZER_MODEL=qwen3:8b
export LOOM_SUMMARIZER_URL=http://localhost:11434
cargo run --release

# in another terminal: a small tool-using agent that talks to Loom (read-only by default)
python examples/agent.py --model qwen3:8b "Explain how session ids are resolved"
```

The example agent has `list_dir`, `read_file` and `search`. Add `--allow-write` for `write_file` and `edit_file`, and `--allow-run` for `run_command` (only `git` read-only subcommands, and `cargo` / `npm` test, check and build commands, with no shell). Both ask before every write or command unless you pass `--yes`, and both stay inside `--root`. Try write tasks on a throwaway copy or branch: the allowlist limits what runs, but it is not a sandbox (`cargo test` runs the project's tests).

Try write tasks in a disposable project outside this repo. `examples/sandbox.py` creates one next to it (`../loom-sandbox`): a tiny Node project with a git history and one failing test. `--reset` recreates it, and it will only ever delete a folder it created itself.

```sh
python examples/sandbox.py
python examples/agent.py --model qwen3:8b --root ../loom-sandbox --allow-write --allow-run "Run the tests, fix the failing one, run them again"
```

Then open the session in the UI, set the mode to `Enforce` and a small budget in the Plan tab, and compare what the agent sent with what the model received in the Turn diff tab. A local summarizer can be slow (tens of seconds on a small GPU), so the first call after a change falls back and later calls use the summaries. Set `OLLAMA_CONTEXT_LENGTH` high enough for your prompts, or Ollama silently truncates them.

If the database cannot be opened, Loom logs an error and keeps proxying without recording. Internal errors in recording never affect the agent's request.

### Choosing a local model

What I have actually run: Qwen3 4B, which is fine for short read-only tasks but repeats calls, rambles in its replies even with thinking turned off, and is not reliable for edits; and Qwen3 8B, which completed a two-step edit-and-run task (edit a file, then `git diff`) correctly in two model calls. The rest are rules of thumb, not measurements:

| Size | Good for | Memory at 4-bit |
|---|---|---|
| 3-4B | one or two tool calls, demos | about 2.5 GB |
| 7-8B | reading and explaining code, small edits; tool calling is usually dependable from here | about 5 GB |
| 14B | multi-file changes and following a plan | about 9 GB |
| 30B+ | long, sustained agent work | 20 GB or more |

Prefer an instruct or coder model that does not "think" at length (for example `qwen2.5-coder:7b`): thinking models can spend thousands of tokens per step, which is slow on a small GPU. Give the model at least an 8k context (`OLLAMA_CONTEXT_LENGTH=8192`). For real coding work, a hosted model through Loom is the better choice.

## Control API

| Endpoint | Purpose |
|---|---|
| `GET /api/sessions` | List sessions |
| `POST /api/sessions` | Create a session before its first request (idempotent), optionally with `mode`, `budget_tokens`, `parent` and `agent` |
| `GET /api/sessions/{id}/family` | The agent tree this session belongs to, with each agent's token use |
| `GET /metrics` | Prometheus metrics |
| `POST /api/tutorial/demo`, `…/demo/replay`, `DELETE /api/tutorial/demo` | Create the tutorial's demo session, run a sample request through Enforce (no model), remove the demo |
| `GET /api/learning`, `POST /api/learning/apply`, `DELETE /api/learning`, `DELETE /api/learning/default` | Recorded choices and the weights they suggest; apply them to a session (`{"session": id}`) or as the default; forget the choices; reset the default |
| `GET /api/sessions/{id}/nodes` | Nodes with status, score, tokens, controls |
| `GET /api/sessions/{id}/graph` | Nodes and edges |
| `GET /api/sessions/{id}/turns` | Request history: tokens the agent sent vs what the model received |
| `GET /api/sessions/{id}/diff/{a}/{b}` | Nodes added and removed between two turns |
| `GET /api/sessions/{id}/plan` | Plan for the next request |
| `PUT /api/sessions/{id}` | Set budget, mode (`Observe`, `Suggest` or `Enforce`), scoring weights |
| `PATCH /api/nodes/{id}` | Set `importance`, `pinned`, `user_action` |
| `POST /api/nodes/{id}/restore` | Force a node to be kept |
| `GET /api/sessions/{id}/knowledge` | Entities, facts, and a preview of exactly what would be sent to the model |
| `POST /api/sessions/{id}/knowledge/entities`, `PATCH/DELETE /api/knowledge/entities/{id}` | Add, change or delete a thing |
| `POST /api/sessions/{id}/knowledge/facts`, `PATCH/DELETE /api/knowledge/facts/{id}` | Add, change, link, delete a fact; `inject: true` sends it to the model |
| `GET /api/nodes/{id}`, `PUT/DELETE /api/nodes/{id}/content` | Read a node's full text; replace it, or restore the original |
| `GET/POST /api/rules`, `PUT/DELETE /api/rules/{id}` | Policy rules |
| `POST /api/sessions/{id}/match` | Live match count for a rule matcher |
| `WS /ws/sessions/{id}` | Live events: `turn_completed`, `plan_updated`, `knowledge_updated` |

## Repository layout

```
crates/
  loom-core/     data model, normalization, graph, policy, rewriter (no IO)
  loom-store/    SQLite persistence and migrations
  loom-server/   gateway, enforce pipeline, summarizer, control API, embedded UI, main binary
ui/              React + Vite web UI
sdk/python/      Python client (loom-sdk)
examples/        agent.py: a small tool-using agent for trying Loom with any OpenAI-compatible model; sandbox.py: a disposable project to try it on; test_agent.py: tests for both
```

`loom-core` does no IO, so the policy logic is unit- and property-tested in isolation.

## Development

```sh
cargo test                 # Rust unit, property and integration tests
python sdk/python/tests/test_unit.py   # SDK tests (LOOM_BIN=target/debug/loom adds the end-to-end ones)
cd ui && npm run dev       # UI dev server on :5173, proxies /api and /ws to :7070
cd ui && npm run typecheck && npm test   # UI type check and unit tests
cargo clippy --all-targets -- -D warnings && cargo fmt --check   # what CI runs
```

Run `loom` on `:7070` first when using the UI dev server. In debug builds the binary serves `ui/dist` from disk, so rebuild the UI with `npm run build` to see changes there. Release builds embed `ui/dist`, so build the UI before `cargo build --release`.

## Performance

Measured with `cargo run --release -p loom-server --example bench` on a laptop (Windows, SQLite file on local disk), against an upstream that answers instantly, so the numbers are what Loom itself adds. Each request carries N messages, the last two new, like an agent turn. Median added latency:

| messages | Observe | Enforce, nothing to change | Enforce, rewriting about half |
|---:|---:|---:|---:|
| 10 | +0.1 ms | +3.3 ms | +3.6 ms |
| 100 | +0.2 ms | +5.8 ms | +7.0 ms |
| 1000 | +0.8 ms | +41 ms | +52 ms |

Observe records in the background, so it barely touches the request. Enforce does its work before forwarding (record, plan, rewrite, validate), so its cost scales with the number of nodes. Summarizing never adds to this: summaries are generated in the background and applied on a later call. Run the benchmark yourself for your hardware; `RUST_LOG=loom_server::enforce=debug` logs a per-phase breakdown.

## Privacy and security

- The store holds **full prompts and tool outputs** in plain text in `loom.db`. Treat it as sensitive.
- In Enforce mode Loom changes what the model sees. Dropped or summarized context can make an agent lose details; originals are never deleted from the store, and `Restore` or a pin brings a node back on the next call.
- Facts you mark "send to the model" and text you replace are sent to the model provider in Enforce mode, like any other part of the request. Loom records the agent's own request, never the one it rewrote, so notes do not pile up in the history.
- With an embeddings model configured, the first 2000 characters of every node's text are sent to that model's server, so it leaves the machine if that server is remote.
- Exported traces carry the session name, model, token counts and the HTTP status, never prompts or replies.
- Summaries are sent to the summarizer model, so they leave the machine if that model is remote.
- Loom binds to `127.0.0.1` by default, where only you can reach it. To share it, set `LOOM_API_TOKEN`: the control API, live events and metrics then need the token, and Loom will not listen beyond loopback without one. Tokens are shared secrets compared in constant time, not user accounts: anyone with one can do everything the UI can, and everyone sees every session. Loom serves plain HTTP, so put a TLS-terminating reverse proxy in front before using it across a network you do not trust. The web UI keeps the token in the browser tab's session storage only; live updates carry it in the WebSocket URL, which a proxy may log.
- API keys are passed through to the upstream and never written to disk.

## Limitations

- Enforce has only been exercised against small local models and fake upstreams, not against the Anthropic or OpenAI APIs.
- Tool-call arguments are never summarized (only results and messages are), and no marker is left where nodes were dropped.
- Enforce adds latency that grows with context size (see Performance). It is small next to model latency, but it is real.
- Token counts are rough estimates.
- Access control is a token, not a team feature: no users, roles or per-session permissions, and the store is SQLite on one machine. A Postgres backend and a real multi-user mode are not built.
- Relevance scoring is keyword overlap with the latest user message, plus embedding similarity when an embeddings model is configured. Embedding relevance is measured against the latest user message only, and the 0.3 cosine floor below which text counts as unrelated suits common models but is not tuned per model. Similarity edges are computed over the newest 400 nodes.
- Learned weights come from a person's own clicks: a linear model on five features, useful once you have a few dozen choices and no more than that. It learns what you keep, not whether the task then succeeded.
- The knowledge graph is extracted by fixed rules (tool calls, file contents, command results, error lines), not by a model, so it will miss facts that only appear in prose. You can add those yourself. System prompts, tool calls and locked blocks (thinking, images) cannot be edited.
- Relation detection links file paths and tool pairs only; URLs and error codes are not matched yet.

## License

AGPL-3.0-only. See [LICENSE](LICENSE).
