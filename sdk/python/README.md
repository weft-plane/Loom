# loom-sdk

Python client for [Loom](https://github.com/AdityaShome/Loom), the control plane for agent context. No dependencies beyond the standard library (Python 3.9 or newer).

```sh
pip install ./sdk/python        # from a checkout of the repository
```

## Route an agent through Loom

```python
import anthropic, loom

client = loom.wrap(anthropic.Anthropic(), session="refactor-auth")
client.messages.create(model="claude-sonnet-4-5", max_tokens=1024, messages=[...])
```

`wrap` returns a copy of the client with its base URL pointed at Loom and the session name set (it adds the `x-loom-session` header). Your API key and other settings carry over, and the original client is untouched. It works with the OpenAI client too, and with any client that has `with_options()` or `copy()`.

For clients you build yourself:

```python
anthropic.Anthropic(**loom.client_kwargs("refactor-auth"))
openai.OpenAI(**loom.client_kwargs("refactor-auth", provider="openai"))
```

For a sub-agent, name its parent so Loom shows the agents as one tree:

```python
helper = loom.wrap(anthropic.Anthropic(), session="refactor-auth/search", parent="refactor-auth", agent="researcher")
loom.family("refactor-auth")      # every agent in the tree, with the context each one holds
```

Loom is expected at `http://127.0.0.1:7070`. Set `LOOM_URL` or pass `url=` to use another address. If it was started with `LOOM_API_TOKEN`, set `LOOM_TOKEN` (or pass `token=`): control calls send it as a bearer token, and `wrap` adds it as `x-loom-token` for a Loom that also protects the proxy (`LOOM_PROTECT_PROXY=1`).

## Control the context

```python
loom.set_budget("refactor-auth", 60_000)                    # tokens per request; 0 = the model's default
loom.set_mode("refactor-auth", "enforce")                   # observe | suggest | enforce
loom.pin("refactor-auth", match="architecture decision")    # Enforce always keeps these
loom.add_rule(kind="tool_result", older_than_turns=5, action="summarize")
loom.remember("refactor-auth", "keep the parser streaming")  # sent to the model in Enforce mode
```

Sessions are created on first use, so you can configure one before the agent sends anything.

| Call | What it does |
|---|---|
| `wrap(client, session, parent=, agent=)` / `client_kwargs(...)` | Send requests through Loom under a session name; `parent` and `agent` link a sub-agent to its parent |
| `family(session)` | The agent tree the session belongs to |
| `set_budget(session, tokens)` | Token budget for requests in the session |
| `set_mode(session, mode)` | `observe` records only, `suggest` also plans, `enforce` rewrites requests |
| `pin(session, match=, kind=, source=, deep=)` | Pin matching nodes; returns their ids. Raises `NoMatch` if nothing matches. `unpin` reverses it |
| `find(session, match=, kind=, source=, deep=)` | The matching nodes, without changing them |
| `set_importance(node_id, 0..1)` | Higher scores are kept first when the budget is tight |
| `force(node_id, "keep" \| "summarize" \| "drop" \| None)` | Override the plan for one node |
| `restore(node_id)` | Bring back a node that was dropped or summarized |
| `add_rule(action=, kind=, source_glob=, min_tokens=, older_than_turns=, session=, priority=)` | A standing rule; conditions are ANDed; without `session` it applies everywhere |
| `rules()`, `delete_rule(id)` | List and remove rules |
| `plan(session)` | What Loom would keep, summarize and drop next |
| `knowledge(session)`, `remember(...)`, `forget(fact_id)` | The extracted entities and facts, and your own notes |

`match` is case-insensitive and looks at the text shown in the context list (the first 200 characters of each node) and its source. Pass `deep=True` to search the full text of every candidate instead.

Everything is also available on a `Loom(url=..., timeout=...)` object, and errors raise `loom.LoomError` (with `.status` for HTTP errors).

## Tests

```sh
python sdk/python/tests/test_unit.py                       # against a fake Loom
LOOM_BIN=target/debug/loom python sdk/python/tests/test_e2e.py   # against a real binary (and the real
                                                           # anthropic and openai clients, if installed)
```
