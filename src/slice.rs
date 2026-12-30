//! Phase 3: Weiser-style causal session slicing (`slice_session`).
//!
//! Splits an archived session transcript into turn/block chunks, extracts
//! mentioned file paths, code symbols, and error signatures, computes a
//! backward causal closure from a target (`lesson_id`, `path`, or `symbol`),
//! and packs selected chunks chronologically under `max_tokens`.

use crate::egraph::Canonicalizer;
use crate::tree::tokens_from_chars;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

#[derive(Debug, Clone)]
struct SessionChunk {
    idx: usize,
    text: String,
    chars: usize,
    paths: HashSet<String>,
    symbols: HashSet<String>,
    errors: HashSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlicedSegment {
    pub chunk_idx: Option<usize>,
    pub hop: Option<usize>,
    pub tokens: u32,
    pub omitted_turns: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSlice {
    pub session_id: String,
    pub target: String,
    pub max_tokens: u32,
    pub tokens_used: u32,
    pub total_chunks: usize,
    pub selected_chunks: usize,
    pub omitted_chunks: usize,
    pub max_hops: usize,
    pub segments: Vec<SlicedSegment>,
    pub assembled: String,
}

fn path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:^|[\s`'"\(\[])([A-Za-z0-9_.\-]+(?:/[A-Za-z0-9_.\-]+)+\.[A-Za-z0-9]+)"#)
            .unwrap()
    })
}

fn backtick_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"`([A-Za-z_][A-Za-z0-9_:]{2,60})`").unwrap())
}

fn ident_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\b([a-z][a-z0-9]*_[a-z0-9_]{2,}|[A-Z][a-z0-9]+[A-Z][a-zA-Z0-9]*)\b")
            .unwrap()
    })
}

fn error_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(error(?:\[[A-Z0-9]+\])?:\s*[^\n]{4,60}|panic(?:ked)?[^\n]{0,60}|SQLITE_[A-Z_]+|E[0-9]{4})")
            .unwrap()
    })
}

fn split_chunks(body: &str) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut cur = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim_start();
        let is_heading = trimmed.starts_with("### ") || trimmed.starts_with("## ");
        if is_heading && !cur.is_empty() {
            let text = cur.join("\n").trim().to_string();
            if !text.is_empty() {
                chunks.push(text);
            }
            cur.clear();
        }
        cur.push(line);
    }
    if !cur.is_empty() {
        let text = cur.join("\n").trim().to_string();
        if !text.is_empty() {
            chunks.push(text);
        }
    }
    // Fallback for plain transcripts without Markdown turn headings.
    if chunks.len() <= 1 {
        let paras: Vec<String> = body
            .split("\n\n")
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        if paras.len() > 1 {
            return paras;
        }
    }
    chunks
}

fn extract_chunk(idx: usize, text: String, canon: &Canonicalizer) -> SessionChunk {
    let chars = text.chars().count();
    let mut paths = HashSet::new();
    for cap in path_re().captures_iter(&text) {
        if let Some(m) = cap.get(1) {
            let norm = m.as_str().replace('\\', "/");
            let norm = norm.strip_prefix("./").unwrap_or(&norm).to_lowercase();
            paths.insert(norm);
        }
    }
    let mut symbols = HashSet::new();
    for cap in backtick_re().captures_iter(&text) {
        if let Some(m) = cap.get(1) {
            let s = m.as_str();
            if !s.contains('/') {
                symbols.insert(canon.canonical(s));
            }
        }
    }
    for cap in ident_re().captures_iter(&text) {
        if let Some(m) = cap.get(1) {
            symbols.insert(canon.canonical(m.as_str()));
        }
    }
    let mut errors = HashSet::new();
    for cap in error_re().captures_iter(&text) {
        if let Some(m) = cap.get(1) {
            errors.insert(m.as_str().trim().to_lowercase());
        }
    }
    SessionChunk {
        idx,
        text,
        chars,
        paths,
        symbols,
        errors,
    }
}

fn chunk_matches_target(chunk: &SessionChunk, target_raw: &str, target_members: &[String]) -> bool {
    let t_low = target_raw.trim().replace('\\', "/").to_lowercase();
    let t_low = t_low.strip_prefix("./").unwrap_or(&t_low);
    let body_low = chunk.text.to_lowercase();

    if !t_low.is_empty() && body_low.contains(t_low) {
        return true;
    }
    if chunk.paths.contains(t_low) {
        return true;
    }
    for m in target_members {
        if !m.is_empty() && (chunk.symbols.contains(m) || body_low.contains(m)) {
            return true;
        }
    }
    false
}

fn target_window(text: &str, target: &str, members: &[String], width: usize) -> String {
    let found = std::iter::once(target.trim())
        .chain(members.iter().map(String::as_str))
        .filter(|term| !term.is_empty())
        .find_map(|term| {
            regex::RegexBuilder::new(&regex::escape(term))
                .case_insensitive(true)
                .build().ok()?.find(text)
        });
    let start = found.map_or(0, |m| {
        let padding = width.saturating_sub(m.as_str().chars().count()) / 2;
        text[..m.start()].chars().count().saturating_sub(padding)
    });
    let start = start.min(text.chars().count().saturating_sub(width));
    text.chars().skip(start).take(width).collect()
}

/// Compute a backward Weiser-style causal slice of `session_body` targeting `target`.
pub fn slice_session_text(
    session_id: &str,
    session_body: &str,
    target: &str,
    max_tokens: u32,
    max_hops: usize,
    canon: &Canonicalizer,
) -> SessionSlice {
    let raw_chunks = split_chunks(session_body);
    let chunks: Vec<SessionChunk> = raw_chunks
        .into_iter()
        .enumerate()
        .map(|(i, text)| extract_chunk(i, text, canon))
        .collect();

    let total_chunks = chunks.len();
    let mut target_members = canon.members(target);
    let t_norm = target.trim().to_lowercase();
    if !target_members.contains(&t_norm) {
        target_members.push(t_norm);
    }

    // Seed set S_0: chunks directly mentioning target.
    let mut hop_of: HashMap<usize, usize> = HashMap::new();
    let mut frontier: Vec<usize> = Vec::new();
    for c in &chunks {
        if chunk_matches_target(c, target, &target_members) {
            hop_of.insert(c.idx, 0);
            frontier.push(c.idx);
        }
    }

    // Backward closure S_{k+1}: earlier chunks sharing a path, symbol, or error with a specific seed in S_k.
    for hop in 1..=max_hops {
        if frontier.is_empty() {
            break;
        }
        let mut next_frontier = Vec::new();
        for c in &chunks {
            if hop_of.contains_key(&c.idx) {
                continue;
            }
            let caused_earlier = frontier.iter().any(|&seed_idx| {
                if c.idx >= seed_idx {
                    return false;
                }
                let seed = &chunks[seed_idx];
                !c.paths.is_disjoint(&seed.paths)
                    || !c.symbols.is_disjoint(&seed.symbols)
                    || !c.errors.is_disjoint(&seed.errors)
            });
            if caused_earlier {
                hop_of.insert(c.idx, hop);
                next_frontier.push(c.idx);
            }
        }
        frontier = next_frontier;
    }

    // Budgeted selection: prioritize lower hop, then more recent chunks.
    let mut candidates: Vec<(usize, usize)> = hop_of.into_iter().collect();
    candidates.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)));

    // Reserve separators before adding optional gap markers. The estimate
    // applies to the assembled text, including all formatting.
    let mut remaining = (max_tokens as usize).saturating_mul(4);
    let mut chosen = Vec::new();
    for (idx, hop) in candidates {
        if remaining == 0 {
            break;
        }
        let c = &chunks[idx];
        let cost = c.chars + if chosen.is_empty() { 0 } else { 2 };
        if cost <= remaining {
            remaining -= cost;
            chosen.push((idx, hop, c.text.clone()));
        } else if chosen.is_empty() {
            let text = target_window(&c.text, target, &target_members, remaining);
            chosen.push((idx, hop, text));
            remaining = 0;
        }
    }

    chosen.sort_by_key(|(idx, _, _)| *idx);
    let mut segments = Vec::new();
    let mut next = 0;
    let mut marker = |segments: &mut Vec<SlicedSegment>, omitted: usize| {
        if omitted == 0 {
            return;
        }
        let text = format!("[... {omitted} unrelated turn(s) omitted ...]");
        let chars = text.chars().count();
        if chars + 2 <= remaining {
            remaining -= chars + 2;
            segments.push(SlicedSegment {
                chunk_idx: None,
                hop: None,
                tokens: tokens_from_chars(chars),
                omitted_turns: omitted,
                text,
            });
        }
    };
    let selected_chunks = chosen.len();
    for (idx, hop, text) in chosen {
        marker(&mut segments, idx - next);
        segments.push(SlicedSegment {
            chunk_idx: Some(idx),
            hop: Some(hop),
            tokens: tokens_from_chars(text.chars().count()),
            omitted_turns: 0,
            text,
        });
        next = idx + 1;
    }
    if selected_chunks > 0 {
        marker(&mut segments, total_chunks - next);
    }
    let assembled = segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n\n");
    let tokens_used = tokens_from_chars(assembled.chars().count());
    let omitted_chunks = total_chunks.saturating_sub(selected_chunks);

    SessionSlice {
        session_id: session_id.to_string(),
        target: target.to_string(),
        max_tokens,
        tokens_used,
        total_chunks,
        selected_chunks,
        omitted_chunks,
        max_hops,
        segments,
        assembled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assembled_budget_includes_markers_and_long_unicode_turns() {
        let body = format!("### USER\nignore\n### ASSISTANT\n{}NEEDLE🌙\n### USER\nignore", "🌎".repeat(500));
        for budget in 0..180 {
            let slice = slice_session_text("log", &body, "needle", budget, 2, &Canonicalizer::default());
            assert_eq!(slice.tokens_used, tokens_from_chars(slice.assembled.chars().count()));
            assert!(slice.tokens_used <= budget);
            if budget >= 2 {
                assert!(slice.assembled.contains("NEEDLE"));
            }
        }
    }

    #[test]
    fn causal_slice_keeps_dependency_chain_and_drops_unrelated_turns() {
        let transcript = r#"### USER
Let's tweak the CSS header color in web/theme.css.

### ASSISTANT
Updated web/theme.css with a darker slate tone.

### USER
Now investigate why SQLite fails with SQLITE_BUSY during rebuild.

### ASSISTANT
Opened src/store.rs and checked `enrich_hits` helper. Found missing busy_timeout.

### USER
Also remind me what's for lunch today.

### ASSISTANT
How about tacos?

### USER
Did our fix in `enrich_hits` resolve the slow test?

### ASSISTANT
Yes, `enrich_hits` now skips killed facts cleanly."#;

        let canon = Canonicalizer::default();
        let slice = slice_session_text("s-1", transcript, "enrich_hits", 1200, 2, &canon);

        assert!(slice.assembled.contains("enrich_hits"));
        assert!(slice.assembled.contains("src/store.rs"));
        assert!(slice.assembled.contains("omitted"));
        assert!(!slice.assembled.contains("tacos"));
        assert!(!slice.assembled.contains("web/theme.css"));
        assert!(slice.tokens_used <= 1200);
        assert!(slice.selected_chunks >= 3);
    }

    #[test]
    fn causal_slice_enforces_per_seed_backward_ordering() {
        let transcript = r#"### USER
Seed one references target_sym and `early_helper`.

### ASSISTANT
Unrelated filler turn.

### USER
Later turn mentions `early_helper` after seed one (should NOT be pulled backward).

### ASSISTANT
Seed two references target_sym and `late_helper`.

### USER
Final unrelated turn."#;

        let canon = Canonicalizer::default();
        let slice = slice_session_text("s-2", transcript, "target_sym", 1200, 2, &canon);

        assert!(slice.assembled.contains("Seed one"));
        assert!(slice.assembled.contains("Seed two"));
        assert!(
            !slice.assembled.contains("should NOT be pulled backward"),
            "unexpectedly pulled chunk after seed one via pooled max_seed_idx: {}",
            slice.assembled
        );
        assert_eq!(slice.selected_chunks, 2);
    }
}
