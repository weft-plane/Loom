# Loom reference

Details moved out of the README: container, every setting, trying a local model, the control API, performance numbers, the repository layout and development. Back to the [README](../README.md).

## Container

The release workflow in `.github/workflows` is meant to publish an image to `ghcr.io/adityashome/loom`; check that it exists before relying on this.

```sh
docker run -d --name loom -p 127.0.0.1:7070:7070 -v loom-data:/data \
  -e LOOM_API_TOKEN=pick-a-long-random-secret ghcr.io/adityashome/loom:latest
```

Inside a container Loom listens on all interfaces, so it will not start without `LOOM_API_TOKEN` (or `LOOM_ALLOW_INSECURE=1` if you accept that). Publish the port on `127.0.0.1` as shown unless you want other machines to reach it, and put a TLS-terminating proxy in front if you do: tokens travel in clear text over plain HTTP. Settings are the usual `LOOM_*` environment variables (`-e LOOM_ANTHROPIC_UPSTREAM=...`), and the database lives in the `/data` volume. From inside a container, an agent or an Ollama on the host is reached at `host.docker.internal`.

## With Cargo

```sh
cargo install --git https://github.com/weft-plane/Loom loom-server --locked
```

This builds the web UI too when Node.js is installed (without it you get a working binary with no UI and a build warning). `loom --version` and `loom --help` work; everything else is configured through environment variables.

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

## Performance

Measured with `cargo run --release -p loom-server --example bench` on a laptop (Windows, SQLite file on local disk), against an upstream that answers instantly, so the numbers are what Loom itself adds. Each request carries N messages, the last two new, like an agent turn. Median added latency:

| messages | Observe | Enforce, nothing to change | Enforce, rewriting about half |
|---:|---:|---:|---:|
| 10 | +0.1 ms | +3.3 ms | +3.6 ms |
| 100 | +0.2 ms | +5.8 ms | +7.0 ms |
| 1000 | +0.8 ms | +41 ms | +52 ms |

Observe records in the background, so it barely touches the request. Enforce does its work before forwarding (record, plan, rewrite, validate), so its cost scales with the number of nodes. Summarizing never adds to this: summaries are generated in the background and applied on a later call. Run the benchmark yourself for your hardware; `RUST_LOG=loom_server::enforce=debug` logs a per-phase breakdown.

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

