//! Embedding-based relevance and similarity. Pure maths on vectors; getting the vectors from a
//! model is the server's job.

/// Cosine similarity, or 0 when the vectors differ in length or either has no length.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0f64, 0.0f64, 0.0f64);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (*x as f64, *y as f64);
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na <= 0.0 || nb <= 0.0 {
        return 0.0;
    }
    let c = (dot / (na.sqrt() * nb.sqrt())) as f32;
    if c.is_finite() {
        c.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Below this cosine, two texts count as unrelated. Embedding models give related and unrelated
/// text very different ranges, but 0.3 is a conservative floor for the common ones.
pub const RELEVANCE_FLOOR: f32 = 0.3;

/// Map a cosine similarity to a 0..=1 relevance, so that unrelated text scores exactly 0.
pub fn semantic_relevance(cos: f32) -> f32 {
    if !cos.is_finite() {
        return 0.0;
    }
    ((cos - RELEVANCE_FLOOR) / (1.0 - RELEVANCE_FLOOR)).clamp(0.0, 1.0)
}

/// Vectors are stored as little-endian f32s.
pub fn to_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// The inverse of [`to_bytes`]; `None` if the length is not a whole number of floats or any value is
/// not finite (a corrupt row must not poison scores).
pub fn from_bytes(b: &[u8]) -> Option<Vec<f32>> {
    if b.is_empty() || !b.len().is_multiple_of(4) {
        return None;
    }
    let v: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    v.iter().all(|x| x.is_finite()).then_some(v)
}

/// Pairs of items whose vectors are at least `threshold` similar. Each item keeps at most
/// `max_per_item` of its closest neighbours, and each pair appears once, as `(first, second, cosine)`
/// with `first` earlier in `items`. Quadratic, so callers bound the number of items.
pub fn similar_pairs(items: &[(String, Vec<f32>)], threshold: f32, max_per_item: usize) -> Vec<(String, String, f32)> {
    let mut near: Vec<Vec<(usize, f32)>> = vec![Vec::new(); items.len()];
    for i in 0..items.len() {
        for j in (i + 1)..items.len() {
            let c = cosine(&items[i].1, &items[j].1);
            if c >= threshold {
                near[i].push((j, c));
                near[j].push((i, c));
            }
        }
    }
    let mut keep = std::collections::BTreeSet::new();
    for (i, list) in near.iter_mut().enumerate() {
        list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        for (j, _) in list.iter().take(max_per_item) {
            keep.insert((i.min(*j), i.max(*j)));
        }
    }
    keep.into_iter().map(|(i, j)| (items[i].0.clone(), items[j].0.clone(), cosine(&items[i].1, &items[j].1))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn cosine_of_known_vectors() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
        assert!((cosine(&[1.0, 0.0], &[-1.0, 0.0]) + 1.0).abs() < 1e-6);
        assert!((cosine(&[3.0, 4.0], &[6.0, 8.0]) - 1.0).abs() < 1e-6, "length does not matter");
    }

    #[test]
    fn cosine_is_zero_for_unusable_input() {
        assert_eq!(cosine(&[], &[]), 0.0);
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 1.0]), 0.0);
        assert_eq!(cosine(&[f32::NAN, 1.0], &[1.0, 1.0]), 0.0);
        assert_eq!(cosine(&[f32::INFINITY, 1.0], &[1.0, 1.0]), 0.0);
    }

    #[test]
    fn relevance_is_zero_below_the_floor_and_one_at_identity() {
        assert_eq!(semantic_relevance(0.1), 0.0);
        assert_eq!(semantic_relevance(RELEVANCE_FLOOR), 0.0);
        assert_eq!(semantic_relevance(1.0), 1.0);
        assert!((semantic_relevance(0.65) - 0.5).abs() < 1e-6);
        assert_eq!(semantic_relevance(f32::NAN), 0.0);
        assert_eq!(semantic_relevance(-1.0), 0.0);
    }

    #[test]
    fn bytes_round_trip_and_reject_damage() {
        let v = vec![0.5, -1.25, 3.0e-3, 0.0];
        assert_eq!(from_bytes(&to_bytes(&v)), Some(v));
        assert_eq!(from_bytes(&[]), None);
        assert_eq!(from_bytes(&[1, 2, 3]), None, "not a whole number of floats");
        assert_eq!(from_bytes(&to_bytes(&[1.0, f32::NAN])), None, "a corrupt value would poison scores");
    }

    fn item(name: &str, v: &[f32]) -> (String, Vec<f32>) {
        (name.to_string(), v.to_vec())
    }

    #[test]
    fn similar_pairs_finds_near_duplicates_once_each() {
        let items = [item("a", &[1.0, 0.0]), item("b", &[0.99, 0.1]), item("c", &[0.0, 1.0]), item("d", &[1.0, 0.01])];
        let pairs = similar_pairs(&items, 0.95, 10);
        let names: Vec<_> = pairs.iter().map(|(a, b, _)| (a.as_str(), b.as_str())).collect();
        assert_eq!(names, vec![("a", "b"), ("a", "d"), ("b", "d")], "c is unrelated and nothing repeats");
        assert!(pairs.iter().all(|p| p.2 >= 0.95));
    }

    #[test]
    fn each_item_keeps_only_its_closest_neighbours() {
        let items = [item("a", &[1.0, 0.0]), item("b", &[1.0, 0.01]), item("c", &[1.0, 0.05]), item("d", &[1.0, 0.1])];
        let pairs = similar_pairs(&items, 0.9, 1);
        // Every item keeps its single nearest neighbour; a pair kept by either side stays.
        assert!(pairs.len() <= items.len());
        assert!(pairs.iter().any(|(a, b, _)| (a.as_str(), b.as_str()) == ("a", "b")));
        assert!(!pairs.iter().any(|(a, b, _)| (a.as_str(), b.as_str()) == ("a", "d")), "the far pair is dropped");
    }

    #[test]
    fn nothing_is_similar_to_everything_or_to_nothing() {
        assert!(similar_pairs(&[], 0.5, 3).is_empty());
        assert!(similar_pairs(&[item("a", &[1.0])], 0.5, 3).is_empty());
        let zero = [item("a", &[0.0, 0.0]), item("b", &[0.0, 0.0])];
        assert!(similar_pairs(&zero, 0.0, 3).iter().all(|p| p.2 == 0.0), "zero vectors have no direction");
    }

    proptest! {
        #[test]
        fn cosine_is_symmetric_bounded_and_scale_free(
            a in proptest::collection::vec(-100.0f32..100.0, 1..16),
            k in 0.01f32..50.0,
        ) {
            let b: Vec<f32> = a.iter().rev().cloned().collect();
            let (ab, ba) = (cosine(&a, &b), cosine(&b, &a));
            prop_assert!((ab - ba).abs() < 1e-5);
            prop_assert!((-1.0..=1.0).contains(&ab));
            let scaled: Vec<f32> = a.iter().map(|x| x * k).collect();
            prop_assert!((cosine(&a, &b) - cosine(&scaled, &b)).abs() < 1e-3);
        }

        #[test]
        fn pairs_are_unique_ordered_and_bounded(
            vs in proptest::collection::vec(proptest::collection::vec(-1.0f32..1.0, 3), 0..14),
            t in 0.0f32..1.0, per in 1usize..4,
        ) {
            let items: Vec<_> = vs.into_iter().enumerate().map(|(i, v)| (format!("n{i}"), v)).collect();
            let pairs = similar_pairs(&items, t, per);
            let mut seen = std::collections::HashSet::new();
            for (a, b, c) in &pairs {
                prop_assert!(a < b || a.len() < b.len(), "first is earlier: {a} {b}");
                prop_assert!(seen.insert((a.clone(), b.clone())), "pair repeated");
                prop_assert!(*c >= t - 1e-6);
            }
            // Nobody has more than `per` kept neighbours of their own choosing, so the total is bounded.
            prop_assert!(pairs.len() <= items.len() * per);
        }
    }
}
