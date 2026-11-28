# Detail loss: which facts survive a long task?

An agent that works longer than its context budget has to forget something. This benchmark measures
*what* each way of forgetting costs: planted facts go in, a question about each comes out, and we check
whether the fact is still in the request the model would receive.

Run it yourself:

```sh
cargo run --release -p loom-server --example detail_loss
cargo run --release -p loom-server --example detail_loss -- --turns 80 --facts 16 --budget 5000 --seed 3
```

A smaller version of the same run is a test (`cargo test -p loom-server --test detail_loss`), so the
properties below cannot quietly regress.

## Method

A scripted agent works through 60 turns of a billing-service refactor. Each turn is a tool call and its
(mostly boring) output. Twelve **facts**, each with a unique code like `QXJM-4107`, appear along the way in
four forms: a user note, an assistant finding, a line in a tool output, a line in a file. At the end the
agent is asked about each fact in turn (*"what was the refund webhook retry ticket we noted earlier? Give
the exact value."*), and the request each strategy would send is checked for the code.

All strategies get the same 4000-token budget, measured with the same counter (Loom's: one token per four
characters of message text plus framing):

- **sliding window**: keep the newest exchanges that fit, as simple agents do.
- **compaction**: when full, fold the oldest half into a fixed-size running summary. Repeated, so older
  summaries get squeezed out by newer ones.
- **loom**: the agent keeps its whole history; Loom in Enforce mode decides per request what to keep,
  summarize or drop, scoring nodes against the latest question.
- **loom + pins**: the same, where the user pinned the nodes of every fourth fact.

A fact **survives** if its value is in the request: *kept as written*, or *only in a summary*. Summaries
come from a deterministic extractive summarizer in two flavours, so the results are repeatable:
**head-only** keeps the first 160 characters (a careless summary) and **identifier-keeping** also keeps
lines that contain codes (roughly what a good summarizer is told to do).

## Results

60 turns, 12 facts, budget 4000 tokens (about 74% of the task has to go), seed 1.

| strategy | survive | kept as written | only in a summary | lost | avg tokens sent |
|---|---:|---:|---:|---:|---:|
| sliding window | **8%** | 8% | 0% | 92% | 4005 |
| compaction (head-only summaries) | **8%** | 8% | 0% | 92% | 3411 |
| compaction (identifier-keeping summaries) | **50%** | 50% | 0% | 50% | 3162 |
| loom (head-only summaries) | **83%** | 83% | 0% | 17% | 3847 |
| loom (identifier-keeping summaries) | **100%** | 100% | 0% | 0% | 3845 |
| loom + pins (identifier-keeping summaries) | **100%** | 100% | 0% | 0% | 3845 |

## By kind of fact

| strategy | user note | assistant finding | tool output | file content |
|---|---:|---:|---:|---:|
| sliding window | 0% | 0% | 0% | 33% |
| compaction (head-only summaries) | 0% | 33% | 0% | 0% |
| compaction (identifier-keeping summaries) | 33% | 33% | 67% | 67% |
| loom (head-only summaries) | 100% | 100% | 67% | 67% |
| loom (identifier-keeping summaries) | 100% | 100% | 100% | 100% |
| loom + pins (identifier-keeping summaries) | 100% | 100% | 100% | 100% |

## By age of the fact

| strategy | oldest third | middle third | newest third |
|---|---:|---:|---:|
| sliding window | 0% | 0% | 50% |
| compaction (head-only summaries) | 0% | 20% | 0% |
| compaction (identifier-keeping summaries) | 0% | 80% | 100% |
| loom (head-only summaries) | 80% | 100% | 50% |
| loom (identifier-keeping summaries) | 100% | 100% | 100% |
| loom + pins (identifier-keeping summaries) | 100% | 100% | 100% |

In the "loom + pins" row the user pinned the nodes of every fourth fact (3 of 12); those are guaranteed, so compare the others.

## What to take from it

- **A sliding window loses nearly everything that is not recent** (8%). Only the newest facts survive.
- **Compaction is only as good as its summaries**: with careless ones it does no better than a window
  (8%); with summaries that keep identifiers it reaches 50%, and the oldest facts are the first to be
  squeezed out as later compactions crowd the running summary.
- **Loom keeps what the current question needs**, because it selects per request from the full history
  instead of committing to one compaction: 83% with careless summaries, 100% with good ones, including the
  oldest third of the task.
- Pins are a guarantee, not a result: the pinned row only shows that they hold.

## Limits of this benchmark

Read these before quoting a number.

- **The questions share words with the facts.** Loom's relevance is word overlap with the latest user
  message (plus embedding similarity when an embeddings model is configured), so a question that names the
  topic helps it. A vague or paraphrased question would help it less. The sliding window and compaction
  cannot use the question at all, which is a real difference between the approaches but also a thing this
  setup rewards.
- **It does not always get everything.** In the smaller run used by the test (36 turns, 9 facts, budget
  3000), Loom loses two tool outputs: their scores (0.75 and 0.87) were not enough for the room left. With
  a tighter budget or a vaguer question that grows.
- **No model is involved.** Summaries are extractive and deterministic. A real summarizer may keep or
  lose details differently, and a real model may fail to use a fact that is present. This measures what the
  *selection* costs, not task success.
- **One synthetic task and one seed.** The task is a regular sequence of tool calls; real sessions are
  messier. Change `--seed`, `--turns`, `--facts` and `--budget` to see how stable a result is.
- **Replays, not live runs.** For each question Loom replays the whole task in a fresh session in Enforce
  mode, so its decisions for earlier turns (which Loom repeats to keep the provider's prompt cache valid)
  come from the same history a real run would have had, but the agent never reacts to what it was shown.
