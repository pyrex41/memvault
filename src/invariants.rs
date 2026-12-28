//! Phase 1: Rete-style push memory (`check-invariants`).
//!
//! Matches edited file paths and symbols strictly against ATMS-live lessons
//! carrying `paths:` globs or `symbols:` triggers, ranking by specificity and
//! ACT-R activation within a tight token budget.

use crate::egraph::Canonicalizer;
use crate::rank::Activation;
use crate::store::SqliteStore;
use crate::tree::tokens_from_chars;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvariantHit {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub rel_path: String,
    pub match_kind: String, // "exact_path" | "glob_path" | "symbol"
    pub matched_on: Vec<String>,
    pub activation: f32,
    pub tokens: u32,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvariantsResult {
    pub path: Option<String>,
    pub symbols: Vec<String>,
    pub scope: Option<String>,
    pub max_tokens: u32,
    pub tokens_used: u32,
    pub omitted_count: usize,
    pub invariants: Vec<InvariantHit>,
}

/// Normalize a path for glob matching (`\` -> `/`, strip leading `./`).
pub fn normalize_path(raw: &str) -> String {
    let s = raw.trim().replace('\\', "/");
    s.strip_prefix("./").unwrap_or(&s).to_string()
}

/// Lightweight glob matcher supporting `*` (within segment), `**` (zero or more segments),
/// and `?` (single non-`/` char). Zero external dependencies.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pat = normalize_path(pattern);
    let txt = normalize_path(path);
    if pat == txt {
        return true;
    }
    let pat_segs: Vec<&str> = pat.split('/').filter(|s| !s.is_empty()).collect();
    let txt_segs: Vec<&str> = txt.split('/').filter(|s| !s.is_empty()).collect();
    match_segments(&pat_segs, &txt_segs)
}

fn match_segments(pat: &[&str], txt: &[&str]) -> bool {
    match (pat.first(), txt.first()) {
        (None, None) => true,
        (Some(&"**"), _) => {
            // `**` matches zero segments OR consumes one text segment and stays.
            match_segments(&pat[1..], txt)
                || (!txt.is_empty() && match_segments(pat, &txt[1..]))
        }
        (Some(p), Some(t)) => segment_match(p, t) && match_segments(&pat[1..], &txt[1..]),
        _ => false,
    }
}

fn segment_match(pat: &str, txt: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = txt.chars().collect();
    let mut dp = vec![vec![false; t.len() + 1]; p.len() + 1];
    dp[0][0] = true;
    for i in 1..=p.len() {
        if p[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
        }
        for j in 1..=t.len() {
            dp[i][j] = match p[i - 1] {
                '*' => dp[i - 1][j] || dp[i][j - 1],
                '?' => dp[i - 1][j - 1],
                ch => dp[i - 1][j - 1] && ch == t[j - 1],
            };
        }
    }
    dp[p.len()][t.len()]
}

fn is_glob(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?')
}

/// Higher specificity score wins among glob matches.
fn glob_specificity(pattern: &str) -> usize {
    let segs = pattern.split('/').filter(|s| !s.is_empty()).count();
    let literals = pattern
        .chars()
        .filter(|c| *c != '*' && *c != '?')
        .count();
    segs * 100 + literals
}

fn scope_matches(lesson_scope: &str, lesson_project: Option<&str>, filter: Option<&str>) -> bool {
    let Some(f) = filter.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let f_clean = f.strip_prefix("project:").unwrap_or(f);
    lesson_scope == "global"
        || lesson_scope == f
        || lesson_scope == f_clean
        || lesson_project == Some(f)
        || lesson_project == Some(f_clean)
}

/// Match `(path, symbols, scope)` against strictly ATMS-live lessons and pack
/// top hits into `max_tokens`.
pub fn check_invariants(
    store: &SqliteStore,
    path: Option<&str>,
    symbols: &[String],
    scope: Option<&str>,
    max_tokens: u32,
    activation: &Activation,
) -> Result<InvariantsResult> {
    let norm_path = path.map(normalize_path).filter(|s| !s.is_empty());
    let canon: Canonicalizer = store.load_canonicalizer()?;
    let live_lessons = store.list_live_lessons_meta()?;

    let query_syms_canon: Vec<(String, String)> = symbols
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| (s.to_string(), canon.canonical(s)))
        .collect();

    // (priority_tier, specificity, activation, InvariantHit)
    let mut scored: Vec<(u8, usize, f32, InvariantHit)> = Vec::new();

    for lesson in live_lessons {
        if !scope_matches(&lesson.scope, lesson.project.as_deref(), scope) {
            continue;
        }
        if lesson.paths.is_empty() && lesson.symbols.is_empty() {
            continue;
        }

        let mut best_tier = 0u8;
        let mut best_spec = 0usize;
        let mut matched_on = Vec::new();
        let mut match_kind = String::new();

        if let Some(ref target_path) = norm_path {
            for pat in &lesson.paths {
                let np = normalize_path(pat);
                let exact = np == *target_path || target_path.ends_with(&format!("/{np}"));
                if exact && !is_glob(&np) {
                    if best_tier < 3 {
                        best_tier = 3;
                        best_spec = np.len();
                        match_kind = "exact_path".into();
                    }
                    matched_on.push(format!("path:{pat}"));
                } else if glob_match(&np, target_path)
                    || (!np.starts_with("**/") && glob_match(&format!("**/{np}"), target_path))
                {
                    let spec = glob_specificity(&np);
                    if best_tier < 2 || (best_tier == 2 && spec > best_spec) {
                        best_tier = 2;
                        best_spec = spec;
                        match_kind = "glob_path".into();
                    }
                    matched_on.push(format!("path:{pat}"));
                }
            }
        }

        if !query_syms_canon.is_empty() && !lesson.symbols.is_empty() {
            for lsym in &lesson.symbols {
                let lc = canon.canonical(lsym);
                for (raw_q, qc) in &query_syms_canon {
                    if lc == *qc || lsym.eq_ignore_ascii_case(raw_q) {
                        if best_tier < 1 {
                            best_tier = 1;
                            best_spec = lsym.len();
                            match_kind = "symbol".into();
                        }
                        matched_on.push(format!("symbol:{lsym}"));
                    }
                }
            }
        }

        if best_tier == 0 {
            continue;
        }
        matched_on.sort();
        matched_on.dedup();

        let act = activation.boost(&lesson.id) as f32;
        let body_trimmed = lesson.body.trim().to_string();
        let header = format!("[{}] {} — ", lesson.id, lesson.title);
        let tokens = tokens_from_chars(header.chars().count() + body_trimmed.chars().count());

        scored.push((
            best_tier,
            best_spec,
            act,
            InvariantHit {
                id: lesson.id,
                title: lesson.title,
                project: lesson.project,
                rel_path: lesson.rel_path,
                match_kind,
                matched_on,
                activation: act,
                tokens,
                body: body_trimmed,
            },
        ));
    }

    // Rank: exact path > glob specificity > symbol match > ACT-R activation > id.
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.total_cmp(&a.2))
            .then_with(|| a.3.id.cmp(&b.3.id))
    });

    let mut invariants = Vec::new();
    let mut tokens_used = 0u32;
    let mut omitted_count = 0usize;

    for (_, _, _, hit) in scored {
        if tokens_used + hit.tokens <= max_tokens || (invariants.is_empty() && max_tokens > 0) {
            tokens_used += hit.tokens;
            invariants.push(hit);
        } else {
            omitted_count += 1;
        }
    }

    Ok(InvariantsResult {
        path: norm_path,
        symbols: symbols.to_vec(),
        scope: scope.map(|s| s.to_string()),
        max_tokens,
        tokens_used,
        omitted_count,
        invariants,
    })
}

/// Format matching invariants as Claude Code `PreToolUse` hook JSON.
pub fn format_hook_output(result: &InvariantsResult) -> Value {
    if result.invariants.is_empty() {
        return json!({});
    }
    let mut lines = Vec::new();
    let target = result.path.as_deref().unwrap_or("current edit");
    lines.push(format!("memvault live invariants for `{target}`:"));
    for inv in &result.invariants {
        let on = inv.matched_on.join(", ");
        let body_one_line = inv.body.lines().next().unwrap_or("").trim();
        let snippet = if inv.body.chars().count() > 260 {
            let s: String = inv.body.chars().take(260).collect();
            format!("{}...", s.trim_end())
        } else if inv.body.contains('\n') {
            inv.body.replace('\n', " ")
        } else {
            body_one_line.to_string()
        };
        lines.push(format!("- [{}] {} ({on}): {snippet}", inv.id, inv.title));
    }
    if result.omitted_count > 0 {
        lines.push(format!(
            "({} more matching invariant(s) omitted by {} token budget)",
            result.omitted_count, result.max_tokens
        ));
    }
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "additionalContext": lines.join("\n"),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datalog::evaluate_views;
    use crate::model::{NoteTier, ParsedNote};
    use std::path::{Path, PathBuf};

    #[test]
    fn glob_matcher_handles_stars_double_stars_and_question() {
        assert!(glob_match("src/store.rs", "src/store.rs"));
        assert!(glob_match("src/*.rs", "src/store.rs"));
        assert!(!glob_match("src/*.rs", "src/sub/store.rs"));
        assert!(glob_match("src/**/*.rs", "src/store.rs"));
        assert!(glob_match("src/**/*.rs", "src/sub/deep/store.rs"));
        assert!(glob_match("src/atms/**", "src/atms/mod.rs"));
        assert!(glob_match("src/stor?.rs", "src/store.rs"));
        assert!(!glob_match("src/stor?.rs", "src/stores.rs"));
    }

    fn mk_lesson(
        id: &str,
        paths: Vec<&str>,
        symbols: Vec<&str>,
        assumptions: Vec<&str>,
        aliases: Vec<&str>,
    ) -> ParsedNote {
        ParsedNote {
            id: id.into(),
            tier: NoteTier::Lesson,
            title: format!("Title {id}"),
            project: Some("memvault".into()),
            summary: None,
            tags: vec![],
            sources: vec![],
            supersedes: vec![],
            contradicts: vec![],
            assumptions: assumptions.into_iter().map(String::from).collect(),
            aliases: aliases.into_iter().map(String::from).collect(),
            paths: paths.into_iter().map(String::from).collect(),
            symbols: symbols.into_iter().map(String::from).collect(),
            scope: Some("memvault".into()),
            statement: None,
            status: None,
            valid_to: None,
            retract_reason: None,
            tier_raw: None,
            wikilinks: vec![],
            updated_at: "2026-12-27T12:00:00Z".into(),
            rel_path: format!("lessons/{id}.md"),
            abs_path: PathBuf::from(format!("lessons/{id}.md")),
            body: format!("Invariant body for {id}."),
        }
    }

    #[test]
    fn check_invariants_filters_retracted_and_ranks_exact_over_glob_over_symbol() {
        let mut store = SqliteStore::open(Path::new(":memory:")).unwrap();
        let notes = [
            mk_lesson("glob-rule", vec!["src/*.rs"], vec![], vec![], vec![]),
            mk_lesson("exact-rule", vec!["src/store.rs"], vec![], vec![], vec![]),
            mk_lesson("sym-rule", vec![], vec!["enrich_hits"], vec![], vec![]),
            mk_lesson(
                "retracted-rule",
                vec!["src/store.rs"],
                vec![],
                vec!["old-assum"],
                vec![],
            ),
        ];
        let views = evaluate_views(&notes);
        store.replace_semantic_all(&notes, &views).unwrap();
        store.retract_assumption("old-assum", "obsolete").unwrap();
        store.refresh_atms().unwrap();

        let res = check_invariants(
            &store,
            Some("src/store.rs"),
            &["enrich_hits".into()],
            Some("memvault"),
            400,
            &Activation::default(),
        )
        .unwrap();

        let ids: Vec<&str> = res.invariants.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["exact-rule", "glob-rule", "sym-rule"]);

        let hook = format_hook_output(&res);
        let ctx = hook["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(ctx.contains("exact-rule"));
        assert!(!ctx.contains("retracted-rule"));
    }
}
