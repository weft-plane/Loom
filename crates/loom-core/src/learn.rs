//! Learning the scoring weights from the user's own choices.
//!
//! Every time someone pins a node, restores one, or forces Keep, Summarize or Drop, Loom records
//! the node's score features at that moment together with what they wanted: keep it, or reduce
//! it. This module fits the five scoring weights to those choices with a small logistic
//! regression, pulled towards the current weights so a handful of clicks cannot swing anything.
//!
//! It is deliberately modest: a linear model on five features, trained on a person's clicks. It
//! reports how well the old and the new weights rank those choices, and changes nothing unless the
//! new ones do at least as well.

use serde::{Deserialize, Serialize};

use crate::policy::{Features, Weights};

/// One recorded choice.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub features: Features,
    /// The user wanted this node kept (pinned, restored, forced Keep) rather than reduced.
    pub keep: bool,
}

#[derive(Debug, Clone)]
pub struct LearnConfig {
    /// Fewer samples than this, or fewer than `min_per_class` of either kind, changes nothing.
    pub min_samples: usize,
    pub min_per_class: usize,
    pub steps: usize,
    pub learning_rate: f32,
    /// How many samples' worth of belief the current weights carry. Larger means slower to move.
    pub prior_strength: f32,
    /// Only the newest this-many samples are used.
    pub max_samples: usize,
    /// No weight leaves `0..=max_weight`.
    pub max_weight: f32,
}

impl Default for LearnConfig {
    fn default() -> Self {
        Self {
            min_samples: 10,
            min_per_class: 3,
            steps: 1000,
            learning_rate: 0.5,
            prior_strength: 6.0,
            max_samples: 5000,
            max_weight: 4.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Learned {
    /// The weights to use: the learned ones, or the current ones when nothing was learned.
    pub weights: Weights,
    /// Whether `weights` differ from the current ones.
    pub changed: bool,
    /// Why the weights did or did not change, in a sentence.
    pub reason: String,
    pub samples: usize,
    pub keep: usize,
    pub reduce: usize,
    /// Chance that a node the user wanted kept scores higher than one they wanted reduced.
    /// 0.5 is no better than a coin flip, 1.0 is perfect. `None` when a side has no samples.
    pub auc_before: Option<f32>,
    pub auc_after: Option<f32>,
}

fn x(f: &Features) -> [f32; 5] {
    // The score subtracts `superseded`, so it enters the model negated and every weight is >= 0.
    [f.importance, f.recency, f.refs, f.relevance, -f.superseded]
}

fn vec(w: &Weights) -> [f32; 5] {
    [w.w_imp, w.w_rec, w.w_ref, w.w_task, w.w_sup]
}

fn with_vec(base: &Weights, v: [f32; 5]) -> Weights {
    Weights { w_imp: v[0], w_rec: v[1], w_ref: v[2], w_task: v[3], w_sup: v[4], ..base.clone() }
}

/// Probability that a random "keep" sample outscores a random "reduce" sample (ties count half).
pub fn auc(samples: &[Sample], w: &Weights) -> Option<f32> {
    let score = |s: &Sample| s.features.score(w);
    let keep: Vec<f32> = samples.iter().filter(|s| s.keep).map(score).collect();
    let reduce: Vec<f32> = samples.iter().filter(|s| !s.keep).map(score).collect();
    if keep.is_empty() || reduce.is_empty() {
        return None;
    }
    let mut wins = 0.0f64;
    for k in &keep {
        for r in &reduce {
            wins += match k.partial_cmp(r) {
                Some(std::cmp::Ordering::Greater) => 1.0,
                Some(std::cmp::Ordering::Equal) => 0.5,
                _ => 0.0,
            };
        }
    }
    Some((wins / (keep.len() * reduce.len()) as f64) as f32)
}

fn sigmoid(z: f32) -> f32 {
    1.0 / (1.0 + (-z.clamp(-30.0, 30.0)).exp())
}

fn unchanged(current: &Weights, reason: impl Into<String>, samples: &[Sample]) -> Learned {
    let keep = samples.iter().filter(|s| s.keep).count();
    let a = auc(samples, current);
    Learned {
        weights: current.clone(),
        changed: false,
        reason: reason.into(),
        samples: samples.len(),
        keep,
        reduce: samples.len() - keep,
        auc_before: a,
        auc_after: a,
    }
}

/// Fit weights to `samples` (oldest first), starting from and staying close to `current`.
pub fn learn(samples: &[Sample], current: &Weights, cfg: &LearnConfig) -> Learned {
    let start = samples.len().saturating_sub(cfg.max_samples);
    let samples: Vec<Sample> =
        samples[start..].iter().copied().filter(|s| x(&s.features).iter().all(|v| v.is_finite())).collect();
    let keep = samples.iter().filter(|s| s.keep).count();
    let reduce = samples.len() - keep;
    if samples.len() < cfg.min_samples || keep < cfg.min_per_class || reduce < cfg.min_per_class {
        return unchanged(
            current,
            format!(
                "not enough choices yet: {} recorded ({keep} keep, {reduce} reduce); needs at least {} with {} of each kind",
                samples.len(),
                cfg.min_samples,
                cfg.min_per_class
            ),
            &samples,
        );
    }

    // Balanced classes: people pin far more often than they force a drop, and the model should not
    // simply learn "keep everything".
    let (w_keep, w_reduce) = (0.5 / keep as f32, 0.5 / reduce as f32);
    let prior = vec(current);
    let mut w = prior;
    let mut b = 0.0f32;
    let strength = cfg.prior_strength / samples.len() as f32;
    for _ in 0..cfg.steps {
        let mut grad = [0.0f32; 5];
        let mut grad_b = 0.0f32;
        for s in &samples {
            let xs = x(&s.features);
            let z = b + w.iter().zip(xs).map(|(w, x)| w * x).sum::<f32>();
            let cw = if s.keep { w_keep } else { w_reduce };
            let err = (sigmoid(z) - if s.keep { 1.0 } else { 0.0 }) * cw;
            for i in 0..5 {
                grad[i] += err * xs[i];
            }
            grad_b += err;
        }
        for i in 0..5 {
            // Pull towards the current weights, in proportion to how little data there is.
            let pull = 2.0 * strength * (w[i] - prior[i]) / 2.0;
            w[i] = (w[i] - cfg.learning_rate * (grad[i] + pull)).clamp(0.0, cfg.max_weight);
        }
        b -= cfg.learning_rate * grad_b;
    }

    // Ranking does not depend on the overall scale, but the summarize threshold does: keep the
    // scores in the range they are in today.
    let sum = |v: &[f32; 5]| v[0] + v[1] + v[2] + v[3];
    let (ps, ls) = (sum(&prior), sum(&w));
    if ls > 1e-3 {
        let k = ps / ls;
        w.iter_mut().for_each(|v| *v = (*v * k).clamp(0.0, cfg.max_weight));
    } else {
        return unchanged(current, "the choices recorded do not favour any of the scoring signals", &samples);
    }

    let learned = with_vec(current, w);
    let (before, after) = (auc(&samples, current), auc(&samples, &learned));
    let moved = prior.iter().zip(w).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    // The numbers reported are those of the weights returned.
    let result = |weights: Weights, changed: bool, reason: String, auc_after: Option<f32>| Learned {
        weights,
        changed,
        reason,
        samples: samples.len(),
        keep,
        reduce,
        auc_before: before,
        auc_after,
    };
    match (before, after) {
        (Some(b), Some(a)) if a + 1e-6 < b => result(
            current.clone(),
            false,
            "the weights that fit your choices do not rank them better than the current ones, so nothing changes"
                .into(),
            before,
        ),
        _ if moved < 0.02 => {
            result(current.clone(), false, "the current weights already match your choices".into(), before)
        }
        _ => {
            result(learned, true, format!("fitted to {} choices ({keep} keep, {reduce} reduce)", samples.len()), after)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A small deterministic generator, so tests do not depend on a random crate.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as f32) / (1u64 << 31) as f32
        }
    }

    fn features(r: &mut Lcg) -> Features {
        Features {
            importance: r.next(),
            recency: r.next(),
            refs: r.next(),
            relevance: r.next(),
            superseded: if r.next() < 0.2 { 1.0 } else { 0.0 },
        }
    }

    /// People who care about relevance and hardly at all about recency.
    fn relevance_person(n: usize, seed: u64) -> Vec<Sample> {
        let truth = Weights { w_imp: 0.3, w_rec: 0.1, w_ref: 0.2, w_task: 3.0, w_sup: 1.0, ..Weights::default() };
        let mut r = Lcg(seed);
        (0..n)
            .map(|_| {
                let f = features(&mut r);
                let noise = (r.next() - 0.5) * 0.4;
                Sample { features: f, keep: f.score(&truth) + noise > 1.0 }
            })
            .collect()
    }

    #[test]
    fn recovers_what_the_user_cares_about() {
        let samples = relevance_person(400, 7);
        let cur = Weights::default();
        let out = learn(&samples, &cur, &LearnConfig::default());
        assert!(out.changed, "{}", out.reason);
        assert!(
            out.weights.w_task > out.weights.w_rec * 2.0,
            "relevance now matters far more than recency: {:?}",
            out.weights
        );
        assert!(out.weights.w_task > cur.w_task, "and more than before");
        assert!(out.weights.w_rec < cur.w_rec);
        assert!(out.auc_after.unwrap() > out.auc_before.unwrap() + 0.02, "{:?} -> {:?}", out.auc_before, out.auc_after);
        assert!(out.auc_after.unwrap() > 0.9);
        // Everything else about the policy is left alone.
        assert_eq!((out.weights.tau, out.weights.protect_tail), (cur.tau, cur.protect_tail));
    }

    #[test]
    fn keeps_the_overall_scale_so_thresholds_still_mean_something() {
        let out = learn(&relevance_person(400, 3), &Weights::default(), &LearnConfig::default());
        let w = &out.weights;
        let (before, after) = (1.0 + 1.0 + 0.5 + 1.0, w.w_imp + w.w_rec + w.w_ref + w.w_task);
        assert!((before - after).abs() < 0.05, "{before} vs {after}");
    }

    #[test]
    fn a_few_clicks_do_not_swing_the_weights() {
        let cur = Weights::default();
        let few = learn(&relevance_person(12, 5), &cur, &LearnConfig::default());
        let many = learn(&relevance_person(400, 5), &cur, &LearnConfig::default());
        let dist = |w: &Weights| (w.w_task - cur.w_task).abs() + (w.w_rec - cur.w_rec).abs();
        assert!(
            dist(&few.weights) < dist(&many.weights),
            "12 choices move less than 400: {} vs {}",
            dist(&few.weights),
            dist(&many.weights)
        );
    }

    #[test]
    fn too_little_data_changes_nothing_and_says_why() {
        let cur = Weights::default();
        let out = learn(&relevance_person(6, 1), &cur, &LearnConfig::default());
        assert!(!out.changed && out.weights == cur);
        assert!(out.reason.contains("not enough"), "{}", out.reason);

        // Plenty of samples, but the user only ever kept things.
        let all_keep: Vec<_> = relevance_person(50, 2).into_iter().map(|s| Sample { keep: true, ..s }).collect();
        let out = learn(&all_keep, &cur, &LearnConfig::default());
        assert!(!out.changed && out.weights == cur);
        assert_eq!((out.keep, out.reduce), (50, 0));
        assert_eq!(out.auc_before, None, "there is nothing to compare a keep against");
        assert!(learn(&[], &cur, &LearnConfig::default()).reason.contains("0 recorded"));
    }

    #[test]
    fn choices_the_current_weights_already_explain_change_nothing() {
        let cur = Weights::default();
        let mut r = Lcg(11);
        let samples: Vec<_> = (0..300)
            .map(|_| {
                let f = features(&mut r);
                Sample { features: f, keep: f.score(&cur) > 1.4 }
            })
            .collect();
        let out = learn(&samples, &cur, &LearnConfig::default());
        assert!(out.auc_before.unwrap() > 0.99);
        // Either nothing moves, or what moved is not worse.
        assert!(out.auc_after.unwrap() + 1e-6 >= out.auc_before.unwrap());
    }

    #[test]
    fn it_never_makes_the_ranking_of_the_users_choices_worse() {
        for seed in 0..12 {
            let samples = relevance_person(60, seed);
            let out = learn(&samples, &Weights::default(), &LearnConfig::default());
            if let (Some(b), Some(a)) = (out.auc_before, out.auc_after) {
                assert!(a + 1e-6 >= b, "seed {seed}: {b} -> {a}");
            }
        }
    }

    #[test]
    fn auc_counts_ties_as_half() {
        let f = Features::default();
        let s = [Sample { features: f, keep: true }, Sample { features: f, keep: false }];
        assert_eq!(auc(&s, &Weights::default()), Some(0.5));
        let hi = Features { importance: 1.0, ..f };
        let s = [Sample { features: hi, keep: true }, Sample { features: f, keep: false }];
        assert_eq!(auc(&s, &Weights::default()), Some(1.0));
        assert_eq!(auc(&s[..1], &Weights::default()), None);
    }

    #[test]
    fn the_same_choices_always_give_the_same_weights() {
        let s = relevance_person(100, 9);
        assert_eq!(
            learn(&s, &Weights::default(), &LearnConfig::default()),
            learn(&s, &Weights::default(), &LearnConfig::default())
        );
    }

    proptest! {
        /// Whatever it is fed, even garbage, the result is finite and inside the allowed range.
        #[test]
        fn weights_always_stay_finite_and_bounded(
            rows in proptest::collection::vec((0.0f32..=1.0, 0.0f32..=1.0, 0.0f32..=1.0, 0.0f32..=1.0, any::<bool>(), any::<bool>()), 0..80),
            w_imp in 0.0f32..4.0, w_task in 0.0f32..4.0,
        ) {
            let samples: Vec<Sample> = rows
                .into_iter()
                .map(|(a, b, c, d, sup, keep)| Sample {
                    features: Features { importance: a, recency: b, refs: c, relevance: d, superseded: if sup { 1.0 } else { 0.0 } },
                    keep,
                })
                .collect();
            let cur = Weights { w_imp, w_task, ..Weights::default() };
            let cfg = LearnConfig { steps: 200, ..LearnConfig::default() };
            let out = learn(&samples, &cur, &cfg);
            for v in [out.weights.w_imp, out.weights.w_rec, out.weights.w_ref, out.weights.w_task, out.weights.w_sup] {
                prop_assert!(v.is_finite() && (0.0..=cfg.max_weight).contains(&v), "weight {v}");
            }
            prop_assert_eq!(out.samples, samples.len());
            if !out.changed {
                prop_assert_eq!(out.weights, cur.clone());
            }
            if let (Some(b), Some(a)) = (out.auc_before, out.auc_after) {
                prop_assert!(a + 1e-5 >= b, "{} -> {}", b, a);
            }
        }
    }
}
