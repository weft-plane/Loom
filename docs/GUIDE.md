# Loom: how everything works

A map of the whole project. Read top to bottom once, then use it as a reference. For install and quick start see the [README](../README.md); for the benchmark see [detail-loss.md](detail-loss.md).

## 1. What Loom is

A proxy that sits between an AI agent and its model API (Anthropic or OpenAI-style). It **records** what the agent's context holds, **plans** what should stay within a token budget, shows it in a **web UI**, and, in Enforce mode, **rewrites** requests to match the plan. The agent changes one setting: its base URL.

```
agent ──► Loom :7070 ──► model API
            │  record nodes, graph, plan
            │  (Enforce) rewrite the request
            ▼
         SQLite ◄── web UI + control API + live events
```

Rule that governs everything: **fail open**. If Loom cannot do something (store down, bad plan, invalid rewrite, slow summarizer), the agent's original request goes through unchanged.

## 2. Core concepts

| Concept | Meaning |
|---|---|
| **Session** | One agent's conversation. Named by the `x-loom-session` header, else `auto-<hash>` of the system prompt + first user message. |
| **Turn** | One request in a session. The agent resends the whole history every turn; Loom diffs it. |
| **Node** | One context item: System, User, Assistant, ToolCall, ToolResult, File, Memory or Summary. Identified by blake3 hash of its content plus an occurrence counter, so the same text across turns is one node. |
| **Edge** | A relation between nodes: `ToolPair` (call ↔ result), `Follows` (order), `RefersTo` (mentions a file), `Supersedes` (newer read of the same file replaces older), `Similar` (embeddings). |
| **Plan** | For the next request, a decision per node: **Keep**, **Summarize** or **Drop**, with a reason and score. |
| **Budget** | Token limit for a request (estimate: 1 token ≈ 4 characters + 4 per message). Per session; 0 = model default. |
| **Pin / importance / forced action** | Your per-node controls. Pinned nodes are always kept; a forced Keep/Summarize/Drop overrides the algorithm. |
| **Rule** | A standing instruction: `kind`, `source_glob`, `min_tokens`, `older_than_turns` (ANDed) → action. |

Node statuses: `Full`, `Summarized`, `Dropped` (by Loom), `DroppedByAgent` (the agent stopped sending it). Originals are never deleted; **Restore** brings a node back.

## 3. Modes

| Mode | Records | Plans | Changes the request |
|---|---|---|---|
| **Observe** (default) | yes | on demand (preview) | never |
| **Suggest** | yes | yes, and prepares summaries in the background | never |
| **Enforce** | yes | yes | yes, then validates; falls back to the original on any failure |

## 4. Life of a request

1. `POST /v1/messages` (or `/v1/chat/completions`) arrives at the gateway.
2. Session is resolved (header or hash). Sub-agent headers link it to a parent.
3. The body is **normalized** into canonical nodes (both providers look the same afterwards).
4. **Ingest** (background in Observe/Suggest): match against stored nodes, store new ones, build edges, extract knowledge, update the turn snapshot.
5. **Enforce only**: load nodes, overrides, rules, summaries, notes → **plan** → get missing summaries (≤ timeout) → **rewrite** the JSON → **validate** → forward the rewritten body. Anything wrong → forward the original.
6. The request is forwarded; the response streams back **byte for byte**. A bounded copy of the response is read to extract token usage (cache reads) for metrics.
7. A WebSocket event tells open UI pages to refresh.

Loom records the agent's *own* request, never the rewritten one, so notes and edits never snowball.

## 5. The policy engine (`loom-core/src/policy.rs`)

Pure and deterministic. Precedence: **hard constraints > your forced action > rule > algorithm**.

**Hard constraints (always hold):** system prompt; pinned nodes; the latest user message; the newest `protect_tail` (4) nodes; a tool call and its result stay together; the first message must be a user message; locked blocks (thinking, images) are kept untouched.

**Score** per node = `w_imp·importance + w_rec·exp(−age/τ) + w_ref·references + w_task·relevance − w_sup·superseded`. Defaults: 1.0, 1.0, 0.5, 1.0, 1.5; τ = 8 turns.

- *relevance* = word overlap with the latest user message; with embeddings, the larger of that and embedding similarity.
- Greedy fill by score within the budget. Nodes scoring ≥ `summarize_threshold` (0.8) are summarized when they don't fit; others are dropped.
- **Prompt-cache friendly:** decisions for the part of the request sent last time are repeated, so the provider's cache stays valid (unless the budget forces changes).

## 6. Enforce details

- **Rewriter** (`rewrite.rs`): applies Drop (removes node and its tool pair), Summarize (replaces result/message text with a short summary), edited text, and the notes block. Tool-call arguments are never summarized. Valid for both providers; `validate_request` checks role order and tool pairing.
- **Summaries** (`summarizer.rs`): produced by a model you configure (`LOOM_SUMMARIZER_*`), cached by content hash, generated in the background. A request waits at most `LOOM_SUMMARIZER_TIMEOUT_MS` (300 ms); a summary that isn't ready is skipped now and used next call. Summaries not smaller than the original are discarded.
- **Notes** (`[loom notes]`): facts you marked "send" are appended to the end of the last user message (preserves the cached prefix); their tokens are taken from the budget.
- **Edited text:** replaces a node's text in the request; edited nodes are never summarized; original kept, "Use the original again" restores it. System prompt, tool calls, summaries and locked blocks can't be edited.

## 7. Features

### Knowledge graph (editable)
Rule-based extractor (`knowledge.rs`) turns tool calls and results into **entities** (Goal, File, Symbol, Command, Error, Concept, Note) and **facts** (`subject —predicate→ object`, with text, source `auto|model|user`, origin node, `inject` flag). Re-extraction is idempotent; deleting an extracted item leaves a tombstone so it doesn't return. You can add, rename, link, edit, delete. Only facts with `inject` reach the model, and only in Enforce.

### Multi-agent view
Sub-agents send `x-loom-parent-session` (+ `x-loom-agent` label). Loom links sessions into a tree (loops and depth > 16 refused; the request still goes through). Session list nests agents; **Agents** tab compares each agent's context.

### Learning your preferences
Every pin, restore and forced Keep/Summarize/Drop is logged with the node's score features (taken *before* the change), once per node+kind. A logistic regression (balanced classes, pulled toward current weights, bounded, rescaled) proposes new weights; it refuses ones that rank your choices worse. Nothing applies until you click: to one session or as the default.

### Relevance by meaning (optional)
`LOOM_EMBEDDINGS_MODEL` + an OpenAI-style `/v1/embeddings` server. Node text (first 2000 chars) is embedded in the background, cached by hash+model. Cosine below 0.3 counts as unrelated. Pairs ≥ 0.88 get `Similar` edges (≤ 3 per node, newest 400 nodes). Enforce waits ≤ 400 ms to embed the latest question; any failure → word overlap.

### Telemetry
`GET /metrics` (Prometheus): `loom_requests_total`, `loom_enforced_requests_total`, `loom_tokens_saved_total`, `loom_fail_open_total`, `loom_cache_read_tokens_total`, histograms `loom_request_tokens_original/sent`, `loom_proxy_overhead_ms`. `LOOM_OTLP_ENDPOINT` exports one OpenTelemetry span per chat request (GenAI conventions + `loom.*` attributes); spans never carry prompts.

### Access control
Default: loopback only, no auth. `LOOM_API_TOKEN` (`secret` or `alice:secret,bob:secret`, ≥ 8 chars) protects `/api/*`, `/ws/*`, `/metrics`; UI files stay public and the UI prompts for the token. `LOOM_PROTECT_PROXY=1` also requires `x-loom-token` on `/v1/*` (never the `Authorization` header: that's the provider key). Loom refuses to listen beyond loopback without a token unless `LOOM_ALLOW_INSECURE=1`. Plain HTTP: use a TLS proxy across untrusted networks.

### Python SDK (`sdk/python`)
No dependencies. `loom.wrap(client, session, parent=, agent=)`, `set_budget`, `set_mode`, `pin`, `add_rule`, `remember`, `family`, … Reads `LOOM_URL` and `LOOM_TOKEN`.

## 8. Code map

```
crates/
  loom-core/     pure logic, no IO
    normalize  provider JSON → canonical nodes     matching   hashing, token estimate
    graph      edges                               policy     features, scoring, plan, validate
    rewrite    apply plan → request JSON           knowledge  entity/fact extraction, notes text
    learn      weight fitting                      embed      cosine, similar pairs
    agents     parent/child links, family tree     session    session id resolution
  loom-store/    SQLite (sqlx) + migrations 0001–0007
    lib        ingest, nodes, turns, rules, policy data   knowledge / learning / embeddings
  loom-server/   axum
    gateway    proxy, headers, streaming tee       enforce    the Enforce pipeline
    api        control API + WebSocket             summarizer background summaries
    knowledge_api, learning_api                    embeddings embedder + similarity
    telemetry  metrics, OTLP                       auth       tokens, bind rule
    ui         embedded web UI (rust-embed)        main       env config, CLI
ui/              React + Vite + TypeScript (Cytoscape for graphs)
sdk/python/      client library          examples/   example agent, sandbox
docs/            this guide, detail-loss  .github/    CI + release workflows
```

**Tables:** `sessions`, `nodes`, `edges`, `turns`, `snapshots` (what was sent per turn), `rules`, `summaries_cache`, `kg_entities`, `kg_facts`, `user_choices`, `settings`, `embeddings`.

## 9. Control API

All JSON under `/api`; `WS /ws/sessions/{id}` pushes `turn_completed`, `plan_updated`, `knowledge_updated`.

| Area | Endpoints |
|---|---|
| Sessions | `GET/POST /api/sessions` · `PUT /api/sessions/{id}` (budget, mode, weights) · `GET …/nodes` `…/graph` `…/turns` `…/plan` `…/diff/{a}/{b}` `…/family` · `POST …/match` |
| Nodes | `GET/PATCH /api/nodes/{id}` · `POST …/restore` · `PUT/DELETE …/content` |
| Rules | `GET/POST /api/rules` · `PUT/DELETE /api/rules/{id}` |
| Knowledge | `GET /api/sessions/{id}/knowledge` · `POST …/knowledge/entities` `…/facts` · `PATCH/DELETE /api/knowledge/entities/{id}` `…/facts/{id}` |
| Learning | `GET/DELETE /api/learning` · `POST /api/learning/apply` · `DELETE /api/learning/default` |
| Other | `GET /metrics` |

## 10. Configuration (environment)

| Variable | Default | Purpose |
|---|---|---|
| `LOOM_LISTEN` | `127.0.0.1:7070` | listen address |
| `LOOM_ANTHROPIC_UPSTREAM` / `LOOM_OPENAI_UPSTREAM` | official APIs | where to forward |
| `LOOM_DB` | `loom.db` | SQLite file |
| `LOOM_SUMMARIZER_MODEL` (+ `_PROVIDER`, `_URL`, `_API_KEY`, `_TIMEOUT_MS`, `_EXTRA`) | unset | enables summaries |
| `LOOM_EMBEDDINGS_MODEL` (+ `_URL`, `_API_KEY`, `_TIMEOUT_MS`, `_QUERY_TIMEOUT_MS`) | unset | relevance by meaning |
| `LOOM_API_TOKEN`, `LOOM_PROTECT_PROXY`, `LOOM_ALLOW_INSECURE` | unset | access control |
| `LOOM_OTLP_ENDPOINT` | unset | trace export |
| `RUST_LOG` | `loom_server=info` | logging |

## 11. The web UI

Sessions list (agents nested) → session page with tabs: **Context** (every node: pin, importance, forced action, restore, Edit text, Show more) · **Plan** (preview, mode, budget, weights, Learn card) · **Graph** (context map, timeline with edge toggles) · **Knowledge** (entities/facts editor, "what the model will be told") · **Agents** (when a team exists) · **Rules** · **Turn diff**. Updates arrive live; "pending changes" shows edits that apply on the next call.

## 11b. The guided tutorial

`Tutorial` in the header opens a spotlight tour (`ui/src/Tour.tsx`, steps in `tourSteps.ts`, pure helpers in `tourModel.ts`). It needs data to point at, so `POST /api/tutorial/demo` (`loom-server/src/tutorial.rs`) seeds sessions named `tutorial-demo…` without calling any model, `…/replay` runs one more request through the real Enforce pipeline under a 600-token budget, and `DELETE` removes the lot. Steps that say "click" advance when you click the highlighted element (Skip is always there); progress is kept in `localStorage`. A unit test fails if any feature in `FEATURES` is not taught by some step, so adding a feature means adding a step.

## 12. Testing

| What | Command |
|---|---|
| Rust (unit, property, integration through the real proxy) | `cargo test` |
| Lints | `cargo fmt --check && cargo clippy --all-targets -- -D warnings` |
| UI | `cd ui && npm run typecheck && npm test && npm run build` |
| SDK | `python sdk/python/tests/test_unit.py` (+ `LOOM_BIN=target/debug/loom` for end-to-end) |
| Example agent | `python examples/test_agent.py` |
| Latency | `cargo run --release -p loom-server --example bench` |
| Detail loss | `cargo run --release -p loom-server --example detail_loss` |

Property tests cover plans (pairs, pins, validity, budget), rewrites, agent trees, embeddings maths and weight learning. Proxy fidelity (byte-identical streams) and fail-open paths have their own tests.

## 12b. Development workflow

`cd ui && npm run build` before `cargo build` (the UI is embedded; debug builds read `ui/dist` from disk). Stop a running `loom` before rebuilding on Windows. Schema changes are new files in `loom-store/migrations/`; never edit a shipped one. Keep `loom-core` free of IO.

## 13. Known limits (honest list)

- Token counts are estimates; Enforce has been tried on small local models and fakes, not on Anthropic/OpenAI.
- Knowledge extraction is rule-based; it misses facts that only appear in prose (add them yourself).
- Relevance is word overlap (+ optional embeddings), measured against the **latest user message only**.
- Learned weights come from your clicks (a linear model); not from task success.
- Access control is shared tokens over plain HTTP: no users, roles or per-session permissions.
- **Not built:** Postgres backend and a real multi-user team mode; reinforcement learning on task success.
- The CI, Docker image and release workflows are written but have not run on GitHub yet.

## 14. "How do I…?"

| Goal | Do this |
|---|---|
| Point an agent at Loom | `ANTHROPIC_BASE_URL=http://localhost:7070` or `OPENAI_BASE_URL=http://localhost:7070/v1` |
| Name a session | send `x-loom-session` (or `loom.wrap(client, "name")`) |
| Keep something forever | Pin it (Context tab) or `loom.pin(session, match="…")` |
| Remove noise automatically | Rules tab, or `loom.add_rule(kind="tool_result", older_than_turns=5, action="summarize")` |
| Make the model remember a fact | Knowledge tab → add fact → tick the bolt → Enforce mode |
| Change what the model sees for a message | Context tab → Edit text (Enforce) |
| Try Enforce safely | set mode on the Plan tab; check the preview first; originals are never deleted |
| See what was actually sent | Turn diff tab; `/api/sessions/{id}/turns` shows tokens sent vs received |
| Share one Loom | set `LOOM_API_TOKEN`, put TLS in front |
| Use a local model | see README "Trying it with a local model" |
