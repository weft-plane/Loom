//! Detail-loss benchmark. Which planted facts survive a long task under a tight token budget?
//!
//!     cargo run --release -p loom-server --example detail_loss
//!     cargo run --release -p loom-server --example detail_loss -- --turns 80 --facts 16 --budget 5000 --seed 3
//!
//! Prints a markdown report. See `harness.rs` for what is measured and what is not.

mod harness;

use harness::{breakdown, evaluate, scenario, survival, Config, Fate, Kind, Strategy, Summarizer};

fn arg<T: std::str::FromStr>(name: &str, default: T) -> T {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn pct(x: f32) -> String {
    format!("{:.0}%", x * 100.0)
}

#[tokio::main]
async fn main() {
    let cfg = Config {
        turns: arg("--turns", 60),
        facts: arg("--facts", 12),
        budget: arg("--budget", 4000),
        seed: arg("--seed", 1),
    };
    let sc = scenario(&cfg);
    let full: u32 = harness::tokens(&sc.history);
    println!("# Detail loss\n");
    println!(
        "{} turns, {} planted facts, budget {} tokens per request. The whole task is about {} tokens, so about {:.0}% of it has to go.\n",
        cfg.turns,
        cfg.facts,
        cfg.budget,
        full,
        100.0 * (1.0 - cfg.budget as f32 / full as f32).max(0.0)
    );
    println!("Each fact is asked about once at the end (\"what was the X we noted earlier?\"). A fact *survives* if its value is in the request the model would receive: kept as written, or inside a summary. Nothing here calls a real model.\n");

    let strategies = [
        Strategy::Truncate,
        Strategy::Compact(Summarizer::Head),
        Strategy::Compact(Summarizer::KeyLines),
        Strategy::Loom(Summarizer::Head),
        Strategy::Loom(Summarizer::KeyLines),
        Strategy::LoomPinned(Summarizer::KeyLines),
    ];
    let mut rows = Vec::new();
    for s in strategies {
        eprintln!("running {} ...", s.name());
        rows.push((s, evaluate(s, &sc, &cfg).await));
    }

    println!("| strategy | survive | kept as written | only in a summary | lost | avg tokens sent |");
    println!("|---|---:|---:|---:|---:|---:|");
    for (s, o) in &rows {
        let n = o.fates.len().max(1) as f32;
        let count = |f: Fate| o.fates.iter().filter(|x| **x == f).count() as f32 / n;
        println!(
            "| {} | **{}** | {} | {} | {} | {} |",
            s.name(),
            pct(survival(&o.fates)),
            pct(count(Fate::Kept)),
            pct(count(Fate::Summarized)),
            pct(count(Fate::Lost)),
            o.avg_tokens
        );
    }

    println!("\n## By kind of fact\n");
    print!("| strategy |");
    Kind::ALL.iter().for_each(|k| print!(" {} |", k.label()));
    println!("\n|---|{}", "---:|".repeat(Kind::ALL.len()));
    for (s, o) in &rows {
        let (by_kind, _) = breakdown(&sc, &o.fates);
        print!("| {} |", s.name());
        Kind::ALL.iter().for_each(|k| print!(" {} |", pct(by_kind[k])));
        println!();
    }

    println!("\n## By age of the fact\n");
    println!("| strategy | oldest third | middle third | newest third |\n|---|---:|---:|---:|");
    for (s, o) in &rows {
        let (_, age) = breakdown(&sc, &o.fates);
        println!("| {} | {} | {} | {} |", s.name(), pct(age[0]), pct(age[1]), pct(age[2]));
    }
    // Anything Loom lost, and what it decided about that fact's node.
    let loom = rows.iter().find(|(s, _)| *s == Strategy::Loom(Summarizer::KeyLines)).map(|(_, o)| o);
    let lost: Vec<_> = loom
        .map(|o| sc.facts.iter().zip(&o.fates).filter(|(_, f)| **f == Fate::Lost).map(|(f, _)| f).collect())
        .unwrap_or_default();
    if !lost.is_empty() {
        println!("\n## What Loom lost, and why\n");
        for f in lost {
            let why = harness::explain_loom(&sc, &cfg, Summarizer::KeyLines, f).await;
            println!("- turn {} ({}): {}", f.turn, f.kind.label(), why);
        }
    }
    println!(
        "\nIn the \"loom + pins\" row the user pinned the nodes of every fourth fact ({} of {}); those are guaranteed, so compare the others.",
        harness::pinned_facts(&sc).len(),
        cfg.facts
    );
}
