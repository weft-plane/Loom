# Changelog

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
