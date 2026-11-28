//! Detail-loss benchmark: which facts survive when an agent works longer than its context budget?
//!
//! A scripted agent works through a long task. Along the way a handful of facts (a ticket number, a
//! build id, a key id, a finding) show up in different places: a user note, an assistant finding, a
//! tool output, a file. At the end the agent is asked about each fact in turn, and we look at the
//! request each strategy would send to the model: is the fact still there, only in a summary, or gone?
//!
//! Strategies, all under the same token budget:
//! - **truncate**: a sliding window, as simple agents do. Old exchanges fall off the front.
//! - **compact**: when full, the oldest half of the conversation is folded into a fixed-size running
//!   summary (repeatedly, so old summaries are squeezed again), like an agent's auto-compaction.
//! - **loom**: the agent keeps its full history and Loom (Enforce mode) decides per request what to
//!   keep, summarize or drop, scoring nodes against the latest question.
//! - **loom + pins**: the same, where the user pinned some of the facts' nodes.
//!
//! Nothing here calls a real model: summaries come from a deterministic extractive summarizer, so the
//! results are repeatable and say what the *selection* costs, not how good any model is.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{body::Bytes, extract::State, routing::post, Json, Router};
use loom_server::{gateway, summarizer::SummarizerConfig};
use serde_json::{json, Value};

#[derive(Clone, Debug)]
pub struct Config {
    pub turns: usize,
    pub facts: usize,
    /// Token budget for every request.
    pub budget: u32,
    pub seed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    UserNote,
    Finding,
    ToolOutput,
    FileContent,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::UserNote, Kind::Finding, Kind::ToolOutput, Kind::FileContent];
    pub fn label(self) -> &'static str {
        match self {
            Kind::UserNote => "user note",
            Kind::Finding => "assistant finding",
            Kind::ToolOutput => "tool output",
            Kind::FileContent => "file content",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Fact {
    pub code: String,
    pub topic: String,
    pub kind: Kind,
    /// Turn (0-based) in which the fact appeared.
    pub turn: usize,
    /// The exact line that carries the fact.
    pub line: String,
}

pub struct Scenario {
    /// The whole conversation as an agent that never forgets would hold it.
    pub history: Vec<Value>,
    /// How many messages `history` had after each turn.
    pub ends: Vec<usize>,
    pub facts: Vec<Fact>,
    pub closing: Value,
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const TOPICS: [&str; 16] = [
    "refund webhook retry ticket",
    "flaky checkout test cause",
    "staging database snapshot",
    "payment sandbox key",
    "invoice export job",
    "tax rounding bug report",
    "customer migration batch",
    "currency rate cache build",
    "audit log retention policy",
    "email template release",
    "subscription renewal incident",
    "coupon stacking defect",
    "ledger reconciliation run",
    "shipping label vendor",
    "fraud score threshold review",
    "session timeout change request",
];

fn code(r: &mut Lcg) -> String {
    let letters: String = (0..4).map(|_| (b'A' + r.below(26) as u8) as char).collect();
    format!("{letters}-{:04}", r.below(10_000))
}

fn filler(r: &mut Lcg, lines: usize) -> String {
    const WORDS: [&str; 8] = ["worker", "batch", "queue", "shard", "cache", "handler", "stream", "task"];
    (0..lines)
        .map(|i| {
            format!(
                "2024-03-{:02} 12:{:02}:{:02} info {}-{} processed {} items in {} ms, nothing unusual",
                1 + r.below(27),
                r.below(60),
                r.below(60),
                WORDS[r.below(8)],
                r.below(40),
                r.below(900),
                i * 3 + r.below(40)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn scenario(cfg: &Config) -> Scenario {
    let mut r = Lcg(cfg.seed.wrapping_add(0x9e37_79b9));
    // Facts are spread over the first ~85% of the task, so some are old and some are recent.
    let last_fact_turn = (cfg.turns * 85 / 100).max(cfg.facts);
    let fact_turns: Vec<usize> = (0..cfg.facts).map(|i| i * last_fact_turn / cfg.facts.max(1)).collect();
    let mut codes = std::collections::HashSet::new();
    let mut facts: Vec<Fact> = Vec::new();
    for (i, &turn) in fact_turns.iter().enumerate() {
        let mut c = code(&mut r);
        while !codes.insert(c.clone()) {
            c = code(&mut r);
        }
        let topic = TOPICS[i % TOPICS.len()].to_string();
        let kind = Kind::ALL[i % 4];
        let line = match kind {
            Kind::UserNote => format!("Note for later: the {topic} is {c}."),
            Kind::Finding => format!("Finding: the {topic} is {c}."),
            Kind::ToolOutput => format!("{topic}: {c}"),
            Kind::FileContent => format!("const VALUE = \"{c}\"; // {topic}"),
        };
        facts.push(Fact { code: c, topic, kind, turn, line });
    }

    let mut history =
        vec![json!({"role": "user", "content": "Task: refactor the billing service and keep notes as you go."})];
    let mut ends = Vec::new();
    for t in 0..cfg.turns {
        let here: Vec<&Fact> = facts.iter().filter(|f| f.turn == t).collect();
        let finding = here.iter().find(|f| f.kind == Kind::Finding).map(|f| format!(" {}", f.line)).unwrap_or_default();
        let id = format!("tool_{t}");
        let read = here.iter().any(|f| f.kind == Kind::FileContent);
        let tool = if read { "read_file" } else { "run_command" };
        let input = if read {
            json!({"path": format!("src/module_{t}.rs")})
        } else {
            json!({"command": format!("cargo test module_{t}")})
        };
        history.push(json!({"role": "assistant", "content": [
            {"type": "text", "text": format!("Working on module {t}.{finding}")},
            {"type": "tool_use", "id": id, "name": tool, "input": input},
        ]}));

        let lines = 9 + r.below(6);
        let mut body = filler(&mut r, lines);
        for f in here.iter().filter(|f| matches!(f.kind, Kind::ToolOutput | Kind::FileContent)) {
            // The fact sits somewhere in the middle of an otherwise ordinary output.
            let at = body.lines().count() / 2;
            let mut lines: Vec<&str> = body.lines().collect();
            lines.insert(at, &f.line);
            body = lines.join("\n");
        }
        let mut user = vec![json!({"type": "tool_result", "tool_use_id": id, "content": body})];
        if let Some(n) = here.iter().find(|f| f.kind == Kind::UserNote) {
            user.push(json!({"type": "text", "text": n.line}));
        }
        history.push(json!({"role": "user", "content": user}));
        ends.push(history.len());
    }
    Scenario {
        history,
        ends,
        facts,
        closing: json!({"role": "assistant", "content": "That step is done. What would you like next?"}),
    }
}

/// The question that asks for one fact, without giving its value away.
pub fn probe(f: &Fact) -> Value {
    json!({"role": "user", "content": format!("Quick check: what was the {} we noted earlier? Give the exact value.", f.topic)})
}

pub fn request(messages: &[Value]) -> Value {
    json!({"model": "bench", "system": "You are a careful coding agent.", "messages": messages})
}

// ------------------------------------------------------------------ summarizers

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Summarizer {
    /// Keeps the first 160 characters: what a careless summary looks like.
    Head,
    /// Keeps lines that look like identifiers (WORD-1234), then the first 100 characters: roughly what a
    /// good summarizer is asked to do ("keep identifiers and numbers exactly").
    KeyLines,
}

fn has_code(line: &str) -> bool {
    let b = line.as_bytes();
    (0..b.len().saturating_sub(8)).any(|i| {
        b[i..i + 4].iter().all(u8::is_ascii_uppercase)
            && b[i + 4] == b'-'
            && b[i + 5..i + 9].iter().all(u8::is_ascii_digit)
    })
}

impl Summarizer {
    pub fn summarize(self, text: &str) -> String {
        let head: String = text.chars().take(if self == Summarizer::Head { 160 } else { 100 }).collect();
        match self {
            Summarizer::Head => head,
            Summarizer::KeyLines => {
                let keep: Vec<&str> = text.lines().filter(|l| has_code(l)).take(3).collect();
                if keep.is_empty() {
                    head
                } else {
                    format!("{head} … {}", keep.join(" | "))
                }
            }
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Summarizer::Head => "head-only summaries",
            Summarizer::KeyLines => "identifier-keeping summaries",
        }
    }
}

// ------------------------------------------------------------------ fates

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// The line that carries the fact is in the request as written.
    Kept,
    /// The value survives, but only inside a summary.
    Summarized,
    Lost,
}

pub fn fate(body: &str, f: &Fact) -> Fate {
    // JSON escapes quotes, so compare with the escaped form of the line too.
    let escaped = serde_json::to_string(&f.line).unwrap_or_default();
    let escaped = escaped.trim_matches('"');
    if body.contains(&f.line) || body.contains(escaped) {
        Fate::Kept
    } else if body.contains(&f.code) {
        Fate::Summarized
    } else {
        Fate::Lost
    }
}

/// Tokens of a request body, counted the way Loom counts them (one per four characters of each
/// message, plus framing), so every strategy is held to the same budget by the same ruler.
pub fn body_tokens(body: &str) -> u32 {
    use loom_core::{
        matching::{count_tokens, message_overhead},
        model::Provider,
        normalize::normalize,
    };
    normalize(Provider::Anthropic, body.as_bytes())
        .map(|n| n.msgs.iter().map(|m| count_tokens(&m.content) + message_overhead(Provider::Anthropic)).sum())
        .unwrap_or(0)
}

/// Tokens of some messages, counted the same way (the system prompt not included).
pub fn tokens(msgs: &[Value]) -> u32 {
    body_tokens(&json!({"messages": msgs}).to_string())
}

fn text_of(m: &Value) -> String {
    match &m["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|b| match b["type"].as_str() {
                Some("text") => b["text"].as_str().unwrap_or("").to_string(),
                Some("tool_result") => b["content"].as_str().unwrap_or("").to_string(),
                Some("tool_use") => b["input"].to_string(),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

// ------------------------------------------------------------------ agent-side strategies

/// What the agent sends after `turns` turns when it only ever keeps what fits.
fn agent_history(sc: &Scenario, cfg: &Config, compact: Option<Summarizer>) -> Vec<Value> {
    let mut summary = String::new();
    let mut pairs: Vec<[Value; 2]> = Vec::new();
    for &end in &sc.ends {
        pairs.push([sc.history[end - 2].clone(), sc.history[end - 1].clone()]);
        // The system prompt, the task, the running summary and the pairs kept so far.
        let size = |pairs: &Vec<[Value; 2]>, summary: &str| {
            12 + tokens(&sc.history[..1]) + (summary.len() / 4) as u32 + pairs.iter().map(|p| tokens(p)).sum::<u32>()
        };
        while size(&pairs, &summary) > cfg.budget && pairs.len() > 1 {
            match compact {
                None => {
                    pairs.remove(0);
                }
                Some(s) => {
                    // Fold the oldest half into the running summary, which keeps a fixed size: the newest
                    // part survives, so older material is squeezed out by later compactions.
                    let fold = (pairs.len() / 2).max(1);
                    for p in pairs.drain(..fold) {
                        for m in p {
                            summary.push('\n');
                            summary.push_str(&s.summarize(&text_of(&m)));
                        }
                    }
                    let keep = (cfg.budget as usize * 4 / 3).max(400);
                    if summary.len() > keep {
                        let cut = summary.len() - keep;
                        let cut = (cut..summary.len()).find(|i| summary.is_char_boundary(*i)).unwrap_or(summary.len());
                        summary = summary[cut..].to_string();
                    }
                }
            }
        }
    }
    let mut first = sc.history[0].clone();
    if !summary.is_empty() {
        first["content"] =
            json!(format!("{}\n\n[summary of earlier work]{summary}", sc.history[0]["content"].as_str().unwrap_or("")));
    }
    let mut out = vec![first];
    out.extend(pairs.into_iter().flatten());
    out
}

// ------------------------------------------------------------------ Loom

type Seen = Arc<Mutex<Vec<Bytes>>>;

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

/// Everything needed to run Loom in-process: a recording model, an extractive summarizer, a store.
pub struct Rig {
    proxy: String,
    c: reqwest::Client,
    seen: Seen,
    n: usize,
}

impl Rig {
    pub async fn new(summarizer: Summarizer) -> Self {
        let seen: Seen = Default::default();
        async fn model(State(seen): State<Seen>, b: Bytes) -> &'static str {
            seen.lock().unwrap().push(b);
            "{}"
        }
        let upstream = serve(Router::new().fallback(post(model)).with_state(seen.clone())).await;
        let sum = serve(Router::new().route(
            "/v1/chat/completions",
            post(move |Json(b): Json<Value>| async move {
                let text = b["messages"][1]["content"].as_str().unwrap_or("");
                Json(json!({"choices": [{"message": {"content": summarizer.summarize(text)}}]}))
            }),
        ))
        .await;
        let store = Arc::new(loom_store::Store::open(":memory:").await.unwrap());
        let state =
            gateway::State::new(upstream.clone(), upstream).with_store(store).with_summarizer(SummarizerConfig {
                provider: loom_core::model::Provider::OpenAi,
                url: sum,
                model: "extractive".into(),
                api_key: None,
                // Generous: the benchmark is about what is selected, not about how fast a summarizer is.
                timeout: Duration::from_secs(10),
                extra: Default::default(),
            });
        Self { proxy: serve(gateway::router(Arc::new(state))).await, c: reqwest::Client::new(), seen, n: 0 }
    }

    async fn send(&self, session: &str, messages: &[Value]) -> String {
        let before = self.seen.lock().unwrap().len();
        self.c
            .post(format!("{}/v1/messages", self.proxy))
            .header("x-loom-session", session)
            .body(request(messages).to_string())
            .send()
            .await
            .unwrap();
        let seen = self.seen.lock().unwrap();
        assert_eq!(seen.len(), before + 1, "the model was called exactly once");
        String::from_utf8_lossy(&seen[before]).into_owned()
    }

    /// Replay the whole task through Loom in Enforce mode, then ask about `ask`; returns what the
    /// model would have received for that last question. `pin` lists facts whose nodes the user pinned.
    pub async fn run(&mut self, sc: &Scenario, cfg: &Config, ask: &Fact, pin: &[&Fact]) -> String {
        self.n += 1;
        let session = format!("run-{}", self.n);
        let r = self
            .c
            .post(format!("{}/api/sessions", self.proxy))
            .json(&json!({"id": session, "mode": "Enforce", "budget_tokens": cfg.budget}))
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
        for &end in &sc.ends {
            self.send(&session, &sc.history[..end]).await;
            // Pins are placed as soon as the user could have seen the fact.
            for f in pin.iter().filter(|f| sc.ends[f.turn] == end) {
                self.pin(&session, f).await;
            }
        }
        let mut last = sc.history.clone();
        last.push(sc.closing.clone());
        last.push(probe(ask));
        self.send(&session, &last).await
    }

    /// Why Loom did what it did with the node that carries `f`, for the most recent run.
    pub async fn explain(&self, f: &Fact) -> String {
        let session = format!("run-{}", self.n);
        let nodes: Value = self
            .c
            .get(format!("{}/api/sessions/{session}/nodes", self.proxy))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let plan: Value = self
            .c
            .get(format!("{}/api/sessions/{session}/plan", self.proxy))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        for n in nodes.as_array().unwrap() {
            let id = n["id"].as_str().unwrap();
            let detail: Value =
                self.c.get(format!("{}/api/nodes/{id}", self.proxy)).send().await.unwrap().json().await.unwrap();
            if detail["content"].as_str().is_some_and(|c| c.contains(&f.code)) {
                let item = plan["plan"]["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|i| i["id"] == id)
                    .cloned()
                    .unwrap_or(Value::Null);
                return format!(
                    "{} node, {} tokens: {} ({}), score {:.2}",
                    n["kind"].as_str().unwrap_or("?"),
                    n["tokens"],
                    item["decision"].as_str().unwrap_or("?"),
                    item["reason"].as_str().unwrap_or("?"),
                    item["score"].as_f64().unwrap_or(0.0)
                );
            }
        }
        "no node carries it".into()
    }

    async fn pin(&self, session: &str, f: &Fact) {
        let nodes: Value = self
            .c
            .get(format!("{}/api/sessions/{session}/nodes", self.proxy))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        for n in nodes.as_array().unwrap() {
            let id = n["id"].as_str().unwrap();
            let detail: Value =
                self.c.get(format!("{}/api/nodes/{id}", self.proxy)).send().await.unwrap().json().await.unwrap();
            if detail["content"].as_str().is_some_and(|c| c.contains(&f.code)) {
                self.c
                    .patch(format!("{}/api/nodes/{id}", self.proxy))
                    .json(&json!({"pinned": true}))
                    .send()
                    .await
                    .unwrap();
            }
        }
    }
}

// ------------------------------------------------------------------ results

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Strategy {
    Truncate,
    Compact(Summarizer),
    Loom(Summarizer),
    LoomPinned(Summarizer),
}

impl Strategy {
    pub fn name(self) -> String {
        match self {
            Strategy::Truncate => "sliding window".into(),
            Strategy::Compact(s) => format!("compaction ({})", s.label()),
            Strategy::Loom(s) => format!("loom ({})", s.label()),
            Strategy::LoomPinned(s) => format!("loom + pins ({})", s.label()),
        }
    }
}

pub struct Outcome {
    pub fates: Vec<Fate>,
    /// Average tokens of the final requests.
    pub avg_tokens: u32,
}

/// Which facts the user pins in the "loom + pins" run: every fourth one.
pub fn pinned_facts(sc: &Scenario) -> Vec<&Fact> {
    sc.facts.iter().enumerate().filter(|(i, _)| i % 4 == 0).map(|(_, f)| f).collect()
}

pub async fn evaluate(strategy: Strategy, sc: &Scenario, cfg: &Config) -> Outcome {
    let mut fates = Vec::new();
    let mut total = 0u64;
    match strategy {
        Strategy::Truncate | Strategy::Compact(_) => {
            let compact = match strategy {
                Strategy::Compact(s) => Some(s),
                _ => None,
            };
            let h = agent_history(sc, cfg, compact);
            for f in &sc.facts {
                let mut m = h.clone();
                m.push(sc.closing.clone());
                m.push(probe(f));
                let body = request(&m).to_string();
                total += body_tokens(&body) as u64;
                fates.push(fate(&body, f));
            }
        }
        Strategy::Loom(s) | Strategy::LoomPinned(s) => {
            let mut rig = Rig::new(s).await;
            let pins = if matches!(strategy, Strategy::LoomPinned(_)) { pinned_facts(sc) } else { vec![] };
            for f in &sc.facts {
                let body = rig.run(sc, cfg, f, &pins).await;
                total += body_tokens(&body) as u64;
                fates.push(fate(&body, f));
            }
        }
    }
    Outcome { fates, avg_tokens: (total / sc.facts.len().max(1) as u64) as u32 }
}

/// Share of facts whose value reached the model at all (kept or summarized), 0 to 1.
pub fn survival(fates: &[Fate]) -> f32 {
    if fates.is_empty() {
        return 0.0;
    }
    fates.iter().filter(|f| **f != Fate::Lost).count() as f32 / fates.len() as f32
}

/// Survival per kind of fact and per age third (0 = oldest).
pub fn breakdown(sc: &Scenario, fates: &[Fate]) -> (HashMap<Kind, f32>, [f32; 3]) {
    let by_kind = Kind::ALL
        .iter()
        .map(|k| {
            let f: Vec<Fate> = sc.facts.iter().zip(fates).filter(|(x, _)| x.kind == *k).map(|(_, f)| *f).collect();
            (*k, survival(&f))
        })
        .collect();
    let max_turn = sc.ends.len().max(1);
    let mut by_age = [0.0; 3];
    for (i, slot) in by_age.iter_mut().enumerate() {
        let f: Vec<Fate> =
            sc.facts.iter().zip(fates).filter(|(x, _)| x.turn * 3 / max_turn == i).map(|(_, f)| *f).collect();
        *slot = survival(&f);
    }
    (by_kind, by_age)
}

/// Run Loom for one fact and say what it decided about that fact's node (diagnostics).
pub async fn explain_loom(sc: &Scenario, cfg: &Config, summarizer: Summarizer, f: &Fact) -> String {
    let mut rig = Rig::new(summarizer).await;
    let body = rig.run(sc, cfg, f, &[]).await;
    format!("{:?}: {}", fate(&body, f), rig.explain(f).await)
}
