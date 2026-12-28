//! Phase 2: Zero-LLM ingest triage for `record_lesson`.
//!
//! Scores existing ATMS-live lessons in the same scope using Tantivy BM25,
//! canonical tag/path/symbol Jaccard overlap, shared assumptions, and a
//! lightweight opposite-polarity heuristic to surface `possible_supersedes`
//! and `possible_conflicts` without calling any LLM or auto-mutating notes.

use crate::egraph::Canonicalizer;
use crate::search::TantivyIndex;
use crate::store::{LiveLessonMeta, SqliteStore};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriageCandidate {
    pub id: String,
    pub title: String,
    pub score: f32,
    pub shared_tags: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TriageReport {
    pub possible_supersedes: Vec<TriageCandidate>,
    pub possible_conflicts: Vec<TriageCandidate>,
}

pub struct TriageInput<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub project: Option<&'a str>,
    pub tags: &'a [String],
    pub aliases: &'a [String],
    pub paths: &'a [String],
    pub symbols: &'a [String],
    pub assumptions: &'a [String],
    pub body: &'a str,
}

const POLARITY_PAIRS: &[(&[&str], &[&str])] = &[
    (&["always", "must", "require", "required"], &["never", "avoid", "forbid", "forbidden", "do not", "don't"]),
    (&["enable", "enabled", "allow", "allowed"], &["disable", "disabled", "disallow", "block", "blocked"]),
    (&["use", "prefer", "include"], &["avoid", "ban", "exclude", "remove", "drop"]),
];

fn tokenize_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|w| w.len() >= 2)
        .map(|w| w.to_string())
        .collect()
}

fn sanitize_tantivy_query(title: &str, body: &str) -> String {
    let mut words = tokenize_words(title);
    for w in tokenize_words(body).into_iter().take(24) {
        if !words.contains(&w) {
            words.push(w);
        }
    }
    words.truncate(20);
    words.join(" ")
}

fn has_directive_polarity(text_lower: &str, terms: &[&str]) -> bool {
    terms.iter().any(|t| {
        if t.contains(' ') {
            text_lower.contains(t)
        } else {
            text_lower
                .split(|c: char| !c.is_alphanumeric() && c != '\'')
                .any(|w| w == *t)
        }
    })
}

fn has_opposite_polarity(text_a: &str, text_b: &str) -> Option<&'static str> {
    let a = text_a.to_lowercase();
    let b = text_b.to_lowercase();
    for (pos, neg) in POLARITY_PAIRS {
        let a_pos = has_directive_polarity(&a, pos);
        let a_neg = has_directive_polarity(&a, neg);
        let b_pos = has_directive_polarity(&b, pos);
        let b_neg = has_directive_polarity(&b, neg);
        if (a_pos && b_neg && !a_neg && !b_pos) || (a_neg && b_pos && !a_pos && !b_neg) {
            return Some("opposite directive polarity");
        }
    }
    None
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> (f32, Vec<String>) {
    if a.is_empty() && b.is_empty() {
        return (0.0, Vec::new());
    }
    let mut shared: Vec<String> = a.intersection(b).cloned().collect();
    shared.sort();
    let union = a.union(b).count();
    let score = if union == 0 {
        0.0
    } else {
        shared.len() as f32 / union as f32
    };
    (score, shared)
}

fn canonical_feature_set(
    tags: &[String],
    paths: &[String],
    symbols: &[String],
    canon: &Canonicalizer,
) -> HashSet<String> {
    let mut out = HashSet::new();
    for t in tags {
        let c = canon.canonical(t);
        if !c.is_empty() {
            out.insert(c);
        }
    }
    for p in paths {
        let np = p.trim().replace('\\', "/").to_lowercase();
        if !np.is_empty() {
            out.insert(np);
        }
    }
    for s in symbols {
        let c = canon.canonical(s);
        if !c.is_empty() {
            out.insert(c);
        }
    }
    out
}

/// Evaluate existing ATMS-live lessons against a candidate new lesson.
pub fn triage_lesson(
    store: &SqliteStore,
    tantivy: Option<&TantivyIndex>,
    input: &TriageInput<'_>,
) -> Result<TriageReport> {
    let mut canon = store.load_canonicalizer()?;
    for alias in input.aliases {
        canon.union(input.id, alias);
        for t in input.tags {
            if t.eq_ignore_ascii_case(alias) {
                canon.union(input.id, t);
            }
        }
    }
    canon.finalize();

    let live_lessons: Vec<LiveLessonMeta> = store.list_live_lessons_meta()?;
    let target_scope = input.project.unwrap_or("global");

    // Lexical top-10 BM25 scores from Tantivy (best effort; query syntax failures don't block writes).
    let mut lexical_scores: HashMap<String, f32> = HashMap::new();
    if let Some(idx) = tantivy {
        let q = sanitize_tantivy_query(input.title, input.body);
        if !q.is_empty() {
            if let Ok(hits) = idx.search(&q, 10) {
                let max_score = hits
                    .iter()
                    .map(|(_, s, _)| *s)
                    .fold(0.0f32, f32::max)
                    .max(1e-6);
                for (id, score, _) in hits {
                    lexical_scores.insert(id, (score / max_score).clamp(0.0, 1.0));
                }
            }
        }
    }

    let new_features = canonical_feature_set(input.tags, input.paths, input.symbols, &canon);
    let new_assumptions: HashSet<String> = input
        .assumptions
        .iter()
        .map(|a| canon.canonical(a))
        .collect();
    let new_text = format!("{} {}", input.title, input.body);
    let new_words: HashSet<String> = tokenize_words(&new_text).into_iter().collect();

    let mut report = TriageReport::default();

    for cand in live_lessons {
        if cand.id == input.id {
            continue;
        }
        // Only triage within the same scope (or when either is global).
        if cand.scope != target_scope && cand.scope != "global" && target_scope != "global" {
            continue;
        }

        let cand_features =
            canonical_feature_set(&cand.tags, &cand.paths, &cand.symbols, &canon);
        let (feat_jaccard, shared_tags) = jaccard(&new_features, &cand_features);

        let cand_assumptions: HashSet<String> = cand
            .assumptions
            .iter()
            .map(|a| canon.canonical(a))
            .collect();
        let shared_assumptions: Vec<String> = new_assumptions
            .intersection(&cand_assumptions)
            .cloned()
            .collect();

        let cand_text = format!("{} {}", cand.title, cand.body);
        let cand_words: HashSet<String> = tokenize_words(&cand_text).into_iter().collect();
        let (word_jaccard, _) = jaccard(&new_words, &cand_words);
        let bm25 = lexical_scores.get(&cand.id).copied().unwrap_or(0.0);
        let lexical = bm25.max(word_jaccard);

        let combined = 0.55 * lexical + 0.35 * feat_jaccard + if !shared_assumptions.is_empty() { 0.15 } else { 0.0 };
        let polarity_reason = has_opposite_polarity(&new_text, &cand_text);

        if let Some(reason) = polarity_reason {
            if !shared_tags.is_empty() || lexical >= 0.25 || !shared_assumptions.is_empty() {
                let mut detail = reason.to_string();
                if !shared_tags.is_empty() {
                    detail.push_str(&format!(" on [{}]", shared_tags.join(", ")));
                } else if !shared_assumptions.is_empty() {
                    detail.push_str(&format!(" sharing assumption [{}]", shared_assumptions.join(", ")));
                }
                report.possible_conflicts.push(TriageCandidate {
                    id: cand.id,
                    title: cand.title,
                    score: (combined + 0.15).min(1.0),
                    shared_tags,
                    reason: detail,
                });
                continue;
            }
        }

        if combined >= 0.35 || (feat_jaccard >= 0.5 && lexical >= 0.15) {
            let reason = if !shared_tags.is_empty() && lexical >= 0.3 {
                format!(
                    "high lexical + tag overlap ({:.2} lexical, {:.2} tags)",
                    lexical, feat_jaccard
                )
            } else if !shared_tags.is_empty() {
                format!("shared canonical tags/paths/symbols ({:.2})", feat_jaccard)
            } else {
                format!("high lexical similarity ({:.2})", lexical)
            };
            report.possible_supersedes.push(TriageCandidate {
                id: cand.id,
                title: cand.title,
                score: combined.min(1.0),
                shared_tags,
                reason,
            });
        }
    }

    report.possible_supersedes.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.id.cmp(&b.id))
    });
    report.possible_conflicts.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.id.cmp(&b.id))
    });
    report.possible_supersedes.truncate(5);
    report.possible_conflicts.truncate(5);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datalog::evaluate_views;
    use crate::model::{NoteTier, ParsedNote};
    use std::path::{Path, PathBuf};

    #[test]
    fn opposite_polarity_surfaces_possible_conflict() {
        let mut store = SqliteStore::open(Path::new(":memory:")).unwrap();
        let existing = ParsedNote {
            id: "always-wal".into(),
            tier: NoteTier::Lesson,
            title: "Always enable WAL mode".into(),
            project: Some("memvault".into()),
            summary: None,
            tags: vec!["sqlite".into(), "wal".into()],
            sources: vec![],
            supersedes: vec![],
            contradicts: vec![],
            assumptions: vec![],
            aliases: vec![],
            paths: vec!["src/store.rs".into()],
            symbols: vec![],
            scope: Some("memvault".into()),
            statement: None,
            status: None,
            valid_to: None,
            retract_reason: None,
            tier_raw: None,
            wikilinks: vec![],
            updated_at: "2026-12-27T12:00:00Z".into(),
            rel_path: "lessons/always-wal.md".into(),
            abs_path: PathBuf::from("lessons/always-wal.md"),
            body: "Always enable WAL mode on SQLite connections.".into(),
        };
        let notes = [existing];
        let views = evaluate_views(&notes);
        store.replace_semantic_all(&notes, &views).unwrap();
        store.refresh_atms().unwrap();

        let conflict_in = TriageInput {
            id: "disable-wal",
            title: "Disable WAL mode".into(),
            project: Some("memvault"),
            tags: &["sqlite".into(), "wal".into()],
            aliases: &[],
            paths: &["src/store.rs".into()],
            symbols: &[],
            assumptions: &[],
            body: "Never enable WAL mode on networked filesystems; disable WAL.",
        };
        let report = triage_lesson(&store, None, &conflict_in).unwrap();
        assert_eq!(report.possible_conflicts.len(), 1);
        assert_eq!(report.possible_conflicts[0].id, "always-wal");
        assert!(report.possible_supersedes.is_empty());

        let super_in = TriageInput {
            id: "wal-busy-timeout",
            title: "Always enable WAL mode with busy_timeout".into(),
            project: Some("memvault"),
            tags: &["sqlite".into(), "wal".into()],
            aliases: &[],
            paths: &["src/store.rs".into()],
            symbols: &[],
            assumptions: &[],
            body: "Always enable WAL mode and set busy_timeout on SQLite connections.",
        };
        let report2 = triage_lesson(&store, None, &super_in).unwrap();
        assert!(report2.possible_conflicts.is_empty());
        assert_eq!(report2.possible_supersedes.len(), 1);
        assert_eq!(report2.possible_supersedes[0].id, "always-wal");
    }
}
