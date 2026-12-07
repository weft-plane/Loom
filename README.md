# Loom

A control plane for agent context. Loom sits between an agent and its model API, shows what the agent's context holds right now, and lets you pin, weight, summarize or drop items before each call. It works with any agent framework without code changes: point the agent's base URL at Loom.

> **Status: early preview.** Every session starts in **Observe** mode, where the model always receives the original request. **Enforce** has only been tried on small local models and `gpt-4o` through OpenRouter.

**Try it:** [interactive demo](https://weft-plane.github.io/Loom-guide/demo/) (in your browser, nothing to install) and the [setup guide](https://weft-plane.github.io/Loom-guide/).
**Download:** prebuilt binaries for [Windows, macOS and Linux](https://github.com/weft-plane/Loom/releases/latest) — grab the archive for your OS, unzip/untar it, run `loom.exe` (Windows) or `./loom` (macOS/Linux), then open <http://localhost:7070>. Or build from source (below).

## What it does

- **Transparent proxy** for Anthropic (`/v1/messages`) and OpenAI-style APIs. Streaming is forwarded as it arrives; API keys pass through and are never stored.
- **Context tracking.** Each request is split into nodes (system, user, assistant, tool call, tool result, file), deduplicated across turns, and stored in SQLite with token estimates.
- **Plan and graph.** Scores every node and plans keep / summarize / drop within a token budget, with a reason per node. The system prompt, pinned nodes, the latest user message, recent context and tool pairs are never dropped.
- **Modes.** `Observe` records only. `Suggest` also shows the plan. `Enforce` rewrites the request, validates it, and falls back to the original if anything fails.
- **Editable.** Pin, weight, force or restore nodes, edit a node's text, and add facts to a knowledge graph that can be sent to the model.
- **Learns your preferences** from your pins and restores (nothing changes until you apply it), and shows **multi-agent** sessions as a tree.
- **Guided tutorial.** The **Tutorial** button runs a 49-step tour on a demo session, with no agent or API key.
- **Metrics and traces** (Prometheus, OpenTelemetry), a **Python SDK** (`sdk/python`), and **token access control** for sharing one Loom.

Token counts are estimates (about 1 token per 4 characters).

## Quick start

From a checkout; needs Rust and Node.js.

```sh
cd ui && npm install && npm run build && cd ..   # the UI is embedded into the binary
cargo run --release
```

Open <http://localhost:7070>, then point your agent at Loom:

```sh
export ANTHROPIC_BASE_URL=http://localhost:7070    # Anthropic
export OPENAI_BASE_URL=http://localhost:7070/v1    # OpenAI-compatible
```

On Windows PowerShell use `$env:ANTHROPIC_BASE_URL = "http://localhost:7070"`. Requests show up as sessions. Name one with an `x-loom-session` header; otherwise Loom derives a name from the system prompt and first user message. Or install with `cargo install --git https://github.com/weft-plane/Loom loom-server --locked`.

## Configuration

Environment variables. The common ones:

| Variable | Default | Purpose |
|---|---|---|
| `LOOM_LISTEN` | `127.0.0.1:7070` | Address to listen on |
| `LOOM_ANTHROPIC_UPSTREAM` | `https://api.anthropic.com` | Upstream for Anthropic-style paths |
| `LOOM_OPENAI_UPSTREAM` | `https://api.openai.com` | Upstream for OpenAI-style paths (OpenRouter: `https://openrouter.ai/api`; Ollama: `http://localhost:11434`) |
| `LOOM_DB` | `loom.db` | SQLite file for recorded sessions |
| `LOOM_SUMMARIZER_MODEL` | unset | Model for summaries. Without it, Enforce can only keep or drop |
| `LOOM_API_TOKEN` | unset | Token for the control API and metrics; required to listen beyond loopback |

Everything else (embeddings, tracing, proxy protection, the container, trying a local model, the control API, performance numbers) is in [docs/REFERENCE.md](docs/REFERENCE.md).

## Privacy and security

- `loom.db` holds **full prompts and tool outputs** in plain text. Treat it as sensitive.
- In Enforce mode Loom changes what the model sees; dropped context can make an agent lose details. Originals stay in the store, and Restore or a pin brings a node back.
- Summaries and embeddings go to the models you configure, so they leave the machine if those are remote. Traces carry names and token counts, never prompts.
- Loom binds to `127.0.0.1` by default. To share it, set `LOOM_API_TOKEN`.

## Limitations

- Enforce is not yet proven on the Anthropic or OpenAI APIs, and real cost savings are not measured. The only benchmark is synthetic ([docs/detail-loss.md](docs/detail-loss.md)).
- Tool-call arguments are never summarized, and no marker is left where nodes were dropped.
- Relevance is keyword overlap (plus embeddings if configured); the knowledge graph comes from fixed rules, not a model.
- One machine, one SQLite file: access control is a single token, not users or roles.

## Development

```sh
cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check
cd ui && npm run typecheck && npm test
```

More in [docs/REFERENCE.md](docs/REFERENCE.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

## License

AGPL-3.0-only. See [LICENSE](LICENSE).
