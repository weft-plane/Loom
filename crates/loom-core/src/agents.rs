//! Multi-agent view: sub-agents are sessions linked to a parent session.
//!
//! An agent that spawns helpers tells Loom about the relationship with two headers on the helper's
//! requests; Loom links the sessions and shows them as one tree. This module is the pure part:
//! deciding whether a link is allowed, and laying a tree out.

use std::collections::{HashMap, HashSet};

/// Names the parent session on a sub-agent's requests.
pub const PARENT_HEADER: &str = "x-loom-parent-session";
/// A short label for the agent ("researcher", "tests"), shown in the tree.
pub const AGENT_HEADER: &str = "x-loom-agent";

/// A tree this deep is almost certainly a mistake (or a loop the data should not contain).
pub const MAX_DEPTH: usize = 16;

/// A header value as a clean name, or `None` when it is empty, too long or has control characters.
pub fn clean_name(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let v = raw?.trim();
    (!v.is_empty() && v.chars().count() <= max_chars && !v.chars().any(char::is_control)).then(|| v.to_string())
}

/// Parent of every known session (`None` for roots).
pub type Parents = HashMap<String, Option<String>>;

/// Number of ancestors a session has (0 for a root), stopping at loops.
fn depth_of(parents: &Parents, id: &str) -> usize {
    let mut seen = HashSet::new();
    let mut cur = id;
    let mut depth = 0;
    while let Some(Some(p)) = parents.get(cur) {
        if !seen.insert(p.as_str()) {
            break;
        }
        depth += 1;
        cur = p;
    }
    depth
}

/// Height of the subtree under `id`, in levels below it.
fn height_of(children: &HashMap<&str, Vec<&str>>, id: &str, seen: &mut HashSet<String>) -> usize {
    if !seen.insert(id.to_string()) {
        return 0;
    }
    children.get(id).map(|c| c.iter().map(|k| 1 + height_of(children, k, seen)).max().unwrap_or(0)).unwrap_or(0)
}

/// May `child` become a sub-agent of `parent`? Not of itself, not of one of its own descendants
/// (that would be a loop), and not if the tree would get deeper than [`MAX_DEPTH`].
pub fn can_link(parents: &Parents, child: &str, parent: &str) -> bool {
    if child == parent {
        return false;
    }
    // Walking up from the parent must never meet the child.
    let mut seen = HashSet::new();
    let mut cur = Some(parent);
    while let Some(c) = cur {
        if c == child {
            return false; // the parent sits inside the child's own subtree
        }
        if !seen.insert(c) {
            break; // a loop that is already in the data is not made worse by this link
        }
        cur = parents.get(c).and_then(|p| p.as_deref());
    }
    // Depth after linking: the parent's depth, plus the child, plus everything below the child.
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (id, p) in parents {
        if let Some(p) = p {
            children.entry(p.as_str()).or_default().push(id.as_str());
        }
    }
    let below = height_of(&children, child, &mut HashSet::new());
    depth_of(parents, parent) + 1 + below <= MAX_DEPTH
}

/// One session's place in a tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: String,
    pub parent: Option<String>,
    pub depth: usize,
}

/// The whole tree `target` belongs to: its root first, then everything below it, each parent before
/// its children and siblings in the order given. Loops in bad data cannot make this run forever.
/// A session that is not in `sessions` comes back as a tree of one.
pub fn family(sessions: &[(String, Option<String>)], target: &str) -> Vec<Member> {
    let parents: HashMap<&str, Option<&str>> = sessions.iter().map(|(i, p)| (i.as_str(), p.as_deref())).collect();
    if !parents.contains_key(target) {
        return vec![Member { id: target.to_string(), parent: None, depth: 0 }];
    }
    // Root: walk up while the parent is known and not already visited.
    let mut root = target;
    let mut seen = HashSet::from([target]);
    while let Some(Some(p)) = parents.get(root) {
        if !parents.contains_key(p) || !seen.insert(p) {
            break;
        }
        root = p;
    }
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (id, p) in sessions {
        if let Some(p) = p {
            children.entry(p.as_str()).or_default().push(id.as_str());
        }
    }
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    let mut stack = vec![(root, 0usize)];
    while let Some((id, depth)) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        let parent = if id == root { None } else { parents.get(id).copied().flatten().map(str::to_string) };
        out.push(Member { id: id.to_string(), parent, depth });
        if let Some(kids) = children.get(id) {
            // Reversed so the first child is popped (and listed) first.
            stack.extend(kids.iter().rev().map(|k| (*k, depth + 1)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn parents(pairs: &[(&str, Option<&str>)]) -> Parents {
        pairs.iter().map(|(a, b)| (a.to_string(), b.map(str::to_string))).collect()
    }

    fn list(pairs: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
        pairs.iter().map(|(a, b)| (a.to_string(), b.map(str::to_string))).collect()
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(clean_name(Some("  researcher "), 80).as_deref(), Some("researcher"));
        assert_eq!(clean_name(Some("   "), 80), None);
        assert_eq!(clean_name(None, 80), None);
        assert_eq!(clean_name(Some("a\nb"), 80), None);
        assert_eq!(clean_name(Some(&"x".repeat(81)), 80), None);
        assert!(clean_name(Some(&"x".repeat(80)), 80).is_some());
    }

    #[test]
    fn a_session_cannot_be_its_own_parent_or_its_own_ancestors_child() {
        let p = parents(&[("root", None), ("a", Some("root")), ("b", Some("a")), ("other", None)]);
        assert!(!can_link(&p, "a", "a"));
        assert!(!can_link(&p, "root", "b"), "root under its own grandchild would loop");
        assert!(!can_link(&p, "a", "b"), "a under its own child would loop");
        assert!(can_link(&p, "other", "b"));
        assert!(can_link(&p, "b", "root"), "moving a branch up is fine");
        assert!(can_link(&p, "new", "root"), "an unseen session can be linked");
    }

    #[test]
    fn the_tree_cannot_grow_past_the_depth_limit() {
        let mut pairs: Vec<(String, Option<String>)> = vec![("s0".into(), None)];
        for i in 1..=MAX_DEPTH {
            pairs.push((format!("s{i}"), Some(format!("s{}", i - 1))));
        }
        let p: Parents = pairs.into_iter().collect();
        assert!(!can_link(&p, "new", &format!("s{MAX_DEPTH}")), "one level too deep");
        assert!(can_link(&p, "new", &format!("s{}", MAX_DEPTH - 1)));
        // A whole branch counts, not just the session being moved.
        let mut q = parents(&[("x", None), ("y", Some("x"))]);
        q.extend(p.clone());
        assert!(!can_link(&q, "x", &format!("s{}", MAX_DEPTH - 1)), "x brings y with it");
    }

    #[test]
    fn family_lists_parents_before_children_from_any_member() {
        let s = list(&[("root", None), ("a", Some("root")), ("b", Some("root")), ("a1", Some("a")), ("lone", None)]);
        let ids = |m: Vec<Member>| m.into_iter().map(|m| (m.id, m.depth)).collect::<Vec<_>>();
        let want = vec![("root".to_string(), 0), ("a".into(), 1), ("a1".into(), 2), ("b".into(), 1)];
        assert_eq!(ids(family(&s, "root")), want);
        assert_eq!(ids(family(&s, "a1")), want, "the same tree from a leaf");
        assert_eq!(ids(family(&s, "lone")), vec![("lone".to_string(), 0)]);
        assert_eq!(ids(family(&s, "ghost")), vec![("ghost".to_string(), 0)], "unknown sessions are a tree of one");
    }

    #[test]
    fn a_missing_parent_makes_the_orphan_a_root() {
        let s = list(&[("kid", Some("gone")), ("sib", Some("gone"))]);
        let f = family(&s, "kid");
        assert_eq!(f, vec![Member { id: "kid".into(), parent: None, depth: 0 }]);
    }

    #[test]
    fn bad_data_with_a_loop_still_terminates() {
        let s = list(&[("a", Some("b")), ("b", Some("a")), ("c", Some("b"))]);
        let f = family(&s, "c");
        let mut ids: Vec<_> = f.iter().map(|m| m.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, vec!["a", "b", "c"], "everyone listed exactly once");
    }

    proptest! {
        /// Whatever the data looks like, a family lists each session once, parents before
        /// children, and every link accepted by `can_link` leaves a loop-free tree.
        #[test]
        fn families_are_always_well_formed(links in proptest::collection::vec((0usize..8, 0usize..8), 0..30), target in 0usize..8) {
            let names: Vec<String> = (0..8).map(|i| format!("s{i}")).collect();
            let mut p: Parents = names.iter().map(|n| (n.clone(), None)).collect();
            for (child, parent) in links {
                if can_link(&p, &names[child], &names[parent]) {
                    p.insert(names[child].clone(), Some(names[parent].clone()));
                }
            }
            // Accepted links never create a loop.
            for n in &names {
                let mut seen = HashSet::new();
                let mut cur = n.as_str();
                while let Some(Some(up)) = p.get(cur) {
                    prop_assert!(seen.insert(up.as_str()), "loop through {up}");
                    cur = up;
                }
            }
            let list: Vec<_> = names.iter().map(|n| (n.clone(), p[n].clone())).collect();
            let f = family(&list, &names[target]);
            let ids: HashSet<_> = f.iter().map(|m| m.id.clone()).collect();
            prop_assert_eq!(ids.len(), f.len(), "each session once");
            prop_assert!(ids.contains(&names[target]), "the target is in its own family");
            let mut at = HashMap::new();
            for (i, m) in f.iter().enumerate() {
                if let Some(par) = &m.parent {
                    prop_assert!(at.get(par).is_some_and(|j: &usize| *j < i), "{par} listed before {}", m.id);
                }
                at.insert(m.id.clone(), i);
            }
            prop_assert!(f.iter().all(|m| m.depth <= MAX_DEPTH));
        }
    }
}
