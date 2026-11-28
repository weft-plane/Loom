//! A small, deterministic run of the detail-loss benchmark (see `examples/detail_loss`), so the
//! properties it demonstrates cannot quietly regress.

#[allow(dead_code)]
#[path = "../examples/detail_loss/harness.rs"]
mod harness;

use harness::{evaluate, pinned_facts, scenario, survival, Config, Fate, Strategy, Summarizer};

fn config() -> Config {
    Config { turns: 36, facts: 9, budget: 3000, seed: 7 }
}

#[tokio::test]
async fn loom_keeps_the_facts_that_matter_where_blunt_strategies_lose_them() {
    let cfg = config();
    let sc = scenario(&cfg);
    let full = harness::tokens(&sc.history);
    assert!(full > cfg.budget * 2, "the task really is far bigger than the budget ({full} vs {})", cfg.budget);

    let truncate = evaluate(Strategy::Truncate, &sc, &cfg).await;
    let compact_head = evaluate(Strategy::Compact(Summarizer::Head), &sc, &cfg).await;
    let compact_keys = evaluate(Strategy::Compact(Summarizer::KeyLines), &sc, &cfg).await;
    let loom_head = evaluate(Strategy::Loom(Summarizer::Head), &sc, &cfg).await;
    let loom_keys = evaluate(Strategy::Loom(Summarizer::KeyLines), &sc, &cfg).await;
    let loom_pins = evaluate(Strategy::LoomPinned(Summarizer::KeyLines), &sc, &cfg).await;

    let s = |o: &harness::Outcome| survival(&o.fates);
    eprintln!(
        "truncate {:.2}  compact(head) {:.2}  compact(keys) {:.2}  loom(head) {:.2}  loom(keys) {:.2}  loom+pins {:.2}",
        s(&truncate),
        s(&compact_head),
        s(&compact_keys),
        s(&loom_head),
        s(&loom_keys),
        s(&loom_pins)
    );

    for (f, fate) in sc.facts.iter().zip(&loom_keys.fates) {
        if *fate == Fate::Lost {
            eprintln!(
                "  lost: turn {:>2} {:<17} -> {}",
                f.turn,
                f.kind.label(),
                harness::explain_loom(&sc, &cfg, Summarizer::KeyLines, f).await
            );
        }
    }

    // Same ruler, same budget: nobody wins by sending more.
    for (name, o) in [("truncate", &truncate), ("compact", &compact_keys), ("loom", &loom_keys), ("pins", &loom_pins)] {
        assert!(
            o.avg_tokens <= cfg.budget + cfg.budget / 10,
            "{name} stayed within the budget: {} > {}",
            o.avg_tokens,
            cfg.budget
        );
    }

    // A sliding window loses almost everything that is not recent.
    assert!(s(&truncate) <= 0.5, "the window drops old facts: {}", s(&truncate));
    // Loom, asked about a fact, brings it back even from the oldest part of the task. It does not get
    // every one: a question that shares only a few words with a node is a modest relevance signal, and
    // when the budget is this tight a node scoring 0.75 can still lose to newer, busier ones.
    assert!(s(&loom_keys) >= 0.6, "loom keeps most facts: {}", s(&loom_keys));
    assert!(s(&loom_keys) >= s(&truncate) + 0.3, "and far more than a window: {} vs {}", s(&loom_keys), s(&truncate));
    assert!(
        s(&loom_head) >= s(&compact_head),
        "even careless summaries do not make loom worse than compaction with them"
    );

    // How good the summaries are matters to compaction, which has nothing but them.
    assert!(
        s(&compact_keys) > s(&compact_head),
        "better summaries help compaction: {} vs {}",
        s(&compact_keys),
        s(&compact_head)
    );

    // What the user pins is guaranteed.
    let pinned: Vec<usize> =
        pinned_facts(&sc).iter().map(|p| sc.facts.iter().position(|f| f.code == p.code).unwrap()).collect();
    assert!(!pinned.is_empty());
    for i in pinned {
        assert_ne!(loom_pins.fates[i], Fate::Lost, "pinned fact {} survives", sc.facts[i].code);
    }
}

#[test]
fn the_scenario_is_deterministic_and_well_formed() {
    let cfg = config();
    let (a, b) = (scenario(&cfg), scenario(&cfg));
    assert_eq!(serde_json::to_string(&a.history).unwrap(), serde_json::to_string(&b.history).unwrap());
    assert_eq!(a.facts.len(), cfg.facts);
    let mut codes: Vec<_> = a.facts.iter().map(|f| &f.code).collect();
    codes.sort();
    codes.dedup();
    assert_eq!(codes.len(), cfg.facts, "every fact has its own code");
    for f in &a.facts {
        let body = serde_json::to_string(&a.history).unwrap();
        assert_eq!(body.matches(&f.code).count(), 1, "the value of {} appears once in the whole task", f.topic);
        assert_eq!(harness::fate(&body, f), Fate::Kept, "and the check recognises it as written");
    }
    // A different seed gives a different task.
    let other = scenario(&Config { seed: cfg.seed + 1, ..cfg.clone() });
    assert_ne!(serde_json::to_string(&a.history).unwrap(), serde_json::to_string(&other.history).unwrap());
    // The summarizers do what they say.
    let text = format!("{}\nbuild id: ABCD-1234\n{}", "x".repeat(300), "y".repeat(300));
    assert!(!Summarizer::Head.summarize(&text).contains("ABCD-1234"));
    assert!(Summarizer::KeyLines.summarize(&text).contains("ABCD-1234"));
}
