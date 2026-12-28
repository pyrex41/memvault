//! Track A (Option A1): Deterministic Union-Find Canonicalizer for `memvault` v0.4.
//!
//! Unifies aliased assumptions, tags, and concept IDs across harnesses (Claude Code,
//! Goose, OpenCode, Pi) without mutating source Markdown.

use std::collections::{HashMap, HashSet};

/// Deterministic disjoint-set (union-find) canonicalizer.
///
/// Always elects the lexicographically smallest normalized term as the e-class
/// representative, so canonical IDs are stable across rebuilds and machines.
#[derive(Debug, Clone, Default)]
pub struct Canonicalizer {
    parent: HashMap<String, String>,
    members_by_root: HashMap<String, Vec<String>>,
}

impl Canonicalizer {
    /// Build a finalized `Canonicalizer` from `(term_a, term_b)` alias pairs.
    pub fn from_pairs<I, A, B>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (A, B)>,
        A: AsRef<str>,
        B: AsRef<str>,
    {
        let mut c = Self::default();
        for (a, b) in pairs {
            c.union(a.as_ref(), b.as_ref());
        }
        c.finalize();
        c
    }

    fn norm(term: &str) -> String {
        term.trim().to_lowercase()
    }

    fn find_mut(&mut self, x: &str) -> String {
        let mut cur = x.to_string();
        let mut trail = Vec::new();
        while let Some(p) = self.parent.get(&cur) {
            if p == &cur {
                break;
            }
            trail.push(cur.clone());
            cur = p.clone();
        }
        for node in trail {
            self.parent.insert(node, cur.clone());
        }
        cur
    }

    /// Merge `a` and `b` into the same equivalence class.
    pub fn union(&mut self, a: &str, b: &str) {
        let na = Self::norm(a);
        let nb = Self::norm(b);
        if na.is_empty() || nb.is_empty() || na == nb {
            return;
        }
        self.parent.entry(na.clone()).or_insert_with(|| na.clone());
        self.parent.entry(nb.clone()).or_insert_with(|| nb.clone());

        let ra = self.find_mut(&na);
        let rb = self.find_mut(&nb);
        if ra == rb {
            return;
        }
        // Always attach the lexicographically larger root under the smaller one
        // for deterministic, insertion-order-independent canonical IDs.
        if ra < rb {
            self.parent.insert(rb, ra);
        } else {
            self.parent.insert(ra, rb);
        }
    }

    /// Compress all paths and precompute `members_by_root` for O(1) immutable lookups.
    pub fn finalize(&mut self) {
        let keys: Vec<String> = self.parent.keys().cloned().collect();
        let mut groups: HashMap<String, Vec<String>> = HashMap::new();
        for k in keys {
            let root = self.find_mut(&k);
            groups.entry(root).or_default().push(k);
        }
        for members in groups.values_mut() {
            members.sort();
            members.dedup();
        }
        self.members_by_root = groups;
    }

    /// Return the canonical representative for `term` (or its normalized form if unaliased).
    pub fn canonical(&self, term: &str) -> String {
        let n = Self::norm(term);
        let mut cur = n.as_str();
        while let Some(p) = self.parent.get(cur) {
            if p == cur {
                return p.clone();
            }
            cur = p.as_str();
        }
        n
    }

    /// Return all known terms in the same e-class as `term` (including `term` itself).
    pub fn members(&self, term: &str) -> Vec<String> {
        let root = self.canonical(term);
        if let Some(ms) = self.members_by_root.get(&root) {
            ms.clone()
        } else if root.is_empty() {
            Vec::new()
        } else {
            vec![root]
        }
    }
}

/// Returns the set of canonical assumption IDs that are active: an e-class is
/// active only if at least one member is active and *no* member is retracted.
pub fn canonical_active_assumptions(
    all_assumptions: &[(String, String)], // (id, status: "active" | "retracted")
    canon: &Canonicalizer,
) -> Vec<String> {
    let mut retracted_roots = HashSet::new();
    let mut active_roots = HashSet::new();

    for (id, status) in all_assumptions {
        let root = canon.canonical(id);
        if status == "retracted" {
            retracted_roots.insert(root);
        } else {
            active_roots.insert(root);
        }
    }

    let mut out: Vec<String> = active_roots
        .difference(&retracted_roots)
        .cloned()
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_find_is_transitive_and_order_independent() {
        let c1 = Canonicalizer::from_pairs([
            ("sqlite-wal-mode", "rusqlite-wal"),
            ("sqlite3-wal", "sqlite-wal-mode"),
        ]);
        let c2 = Canonicalizer::from_pairs([
            ("sqlite3-wal", "sqlite-wal-mode"),
            ("rusqlite-wal", "sqlite-wal-mode"),
        ]);

        assert_eq!(c1.canonical("sqlite-wal-mode"), "rusqlite-wal");
        assert_eq!(c1.canonical("sqlite3-wal"), "rusqlite-wal");
        assert_eq!(c1.canonical("RUSQLITE-WAL"), "rusqlite-wal");
        assert_eq!(c1.canonical("sqlite3-wal"), c2.canonical("sqlite3-wal"));
        assert_eq!(
            c1.members("sqlite3-wal"),
            vec!["rusqlite-wal", "sqlite-wal-mode", "sqlite3-wal"]
        );
    }

    #[test]
    fn retracting_any_alias_retracts_entire_eclass() {
        let canon = Canonicalizer::from_pairs([("sqlite-wal-mode", "rusqlite-wal")]);
        let active = canonical_active_assumptions(
            &[
                ("rusqlite-wal".into(), "active".into()),
                ("sqlite-wal-mode".into(), "retracted".into()),
                ("tantivy-single-writer".into(), "active".into()),
            ],
            &canon,
        );
        assert_eq!(active, vec!["tantivy-single-writer"]);
    }
}
