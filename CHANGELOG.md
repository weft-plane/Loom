# Changelog

## 0.1.2

- Release assets are now named without the version (`loom-<os>.zip`/`.tar.gz`), so `releases/latest/download/...` links stay valid across releases.

## 0.1.1

- Prebuilt binaries for Linux (x86_64) and macOS (arm64, x86_64), alongside Windows.
- Multi-agent view: sub-agent sessions linked to a parent (`x-loom-parent-session`, `x-loom-agent`), shown as a tree in the session list and an Agents tab.
- Learns the scoring weights from your pins, restores and forced actions (suggest, then apply to a session or as the default).
- Relevance by meaning with an optional embeddings model (`LOOM_EMBEDDINGS_MODEL`), and `Similar` edges between nodes that say the same thing.
- Detail-loss benchmark (`--example detail_loss`) and write-up in `docs/detail-loss.md`.
- Access control: `LOOM_API_TOKEN`, optional `LOOM_PROTECT_PROXY`, a token prompt in the UI, and a refusal to listen beyond loopback without a token.
- Show more / Show less on cut-off content in the Context list.
- Guided tutorial: a 49-step spotlight tour of every feature, available any time from the header, with a built-in demo session and a model-free Enforce demonstration.

## 0.1.0

First release.

- Transparent proxy for Anthropic and OpenAI-style APIs; streaming responses are forwarded byte for byte.
- Every request is recorded as deduplicated context nodes with a relation graph, in SQLite.
- Policy engine with token budget, scoring, hard constraints, rules, pins, and a reason for every decision.
- Observe, Suggest and Enforce modes. Enforce rewrites requests (drop, summarize, edited text, notes), validates them, and falls back to the original on any failure.
- Background summaries from a model you configure, cached by content hash.
- Editable knowledge graph of what the agent has seen and done; facts marked "send to the model" are added to requests in Enforce mode, and the text of any context node can be replaced.
- Web UI: sessions, context list, plan preview, context graph, knowledge graph, rules, turn diff, live updates.
- `GET /metrics` (Prometheus) and OpenTelemetry trace export with GenAI semantic conventions.
- Python SDK (`sdk/python`), `POST /api/sessions`, Docker image, prebuilt binaries, `cargo install` support.
