use crate::model::{NoteTier, ParsedNote, TimelineEntry, TreeNode};
use crate::store::SqliteStore;
use anyhow::Result;
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::HashMap;

/// Compute deterministic monotonic sequence slots for `global` and every `project:<name>` scope.
pub fn compute_session_slots(notes: &[ParsedNote]) -> Vec<(String, u32, String)> {
    let mut sessions: Vec<&ParsedNote> = notes
        .iter()
        .filter(|n| n.tier == NoteTier::Session)
        .collect();
    sessions.sort_by(|a, b| a.updated_at.cmp(&b.updated_at).then(a.id.cmp(&b.id)));

    let mut slots = Vec::new();
    let mut project_counters: HashMap<String, u32> = HashMap::new();

    for (global_seq, s) in sessions.iter().enumerate() {
        slots.push(("global".to_string(), global_seq as u32, s.id.clone()));
        if let Some(ref proj) = s.project {
            let scope = format!("project:{proj}");
            let counter = project_counters.entry(scope.clone()).or_insert(0);
            slots.push((scope, *counter, s.id.clone()));
            *counter += 1;
        }
    }
    slots
}

/// Seed level-0 leaf nodes from frontmatter `summary:` fields if present and not already stored.
pub fn seed_frontmatter_leaves(
    store: &SqliteStore,
    notes: &[ParsedNote],
    slots: &[(String, u32, String)],
) -> Result<()> {
    let summary_by_id: HashMap<&str, (&str, &str)> = notes
        .iter()
        .filter_map(|n| {
            n.summary
                .as_deref()
                .map(|s| (n.id.as_str(), (s, n.updated_at.as_str())))
        })
        .collect();

    for (scope, seq, sid) in slots {
        if let Some((summary, updated_at)) = summary_by_id.get(sid.as_str()) {
            if store.get_tree_node(scope, 0, *seq)?.is_none() {
                store.upsert_tree_node(&TreeNode {
                    scope: scope.clone(),
                    level: 0,
                    start_seq: *seq,
                    span: 1,
                    summary: (*summary).to_string(),
                    char_len: summary.chars().count(),
                    updated_at: (*updated_at).to_string(),
                })?;
            }
        }
    }
    Ok(())
}

/// Render a prefix-stable chronological frontier (UniiChat-style LOD, without hard byte caps).
/// Keeps the newest `recent_leaves` sessions at span=1 and rolls older history into the
/// coarsest aligned parent nodes available. Optional `max_chars` acts as a soft budget.
pub fn render_timeline(
    store: &SqliteStore,
    scope: &str,
    recent_leaves: u32,
    max_chars: Option<usize>,
) -> Result<Vec<TimelineEntry>> {
    let slots = store.list_session_slots(Some(scope))?;
    if slots.is_empty() {
        return Ok(Vec::new());
    }
    let total = slots.len() as u32;
    let slot_map: HashMap<u32, String> = slots.into_iter().map(|(_, seq, sid)| (seq, sid)).collect();

    let nodes = store.list_tree_nodes_for_scope(scope)?;
    let mut node_map: HashMap<(u32, u32), TreeNode> = HashMap::new();
    let mut max_lvl = 0u32;
    for n in nodes {
        if n.level > max_lvl {
            max_lvl = n.level;
        }
        node_map.insert((n.level, n.start_seq), n);
    }

    let detailed_start = total.saturating_sub(recent_leaves);
    let mut entries = Vec::new();
    let mut cursor = 0u32;

    while cursor < total {
        let mut chosen: Option<TreeNode> = None;
        if cursor < detailed_start {
            // Pick the coarsest aligned parent node that stays within [0, detailed_start)
            for lvl in (1..=max_lvl).rev() {
                let span = 1u32 << lvl;
                if cursor % span == 0 && cursor + span <= detailed_start {
                    if let Some(n) = node_map.get(&(lvl, cursor)) {
                        chosen = Some(n.clone());
                        break;
                    }
                }
            }
        }

        if let Some(n) = chosen {
            cursor += n.span;
            entries.push(TimelineEntry {
                scope: scope.to_string(),
                level: n.level,
                start_seq: n.start_seq,
                span: n.span,
                session_id: None,
                has_summary: true,
                text: n.summary,
            });
        } else {
            let sid = slot_map.get(&cursor).cloned();
            if let Some(leaf) = node_map.get(&(0, cursor)) {
                entries.push(TimelineEntry {
                    scope: scope.to_string(),
                    level: 0,
                    start_seq: cursor,
                    span: 1,
                    session_id: sid,
                    has_summary: true,
                    text: leaf.summary.clone(),
                });
            } else {
                let fallback = match sid.as_deref() {
                    Some(id) => store
                        .get_note_meta(id)?
                        .map(|(_, title, _, _)| format!("[uncompacted] {id}: {title}"))
                        .unwrap_or_else(|| format!("[uncompacted] {id}")),
                    None => format!("[uncompacted] seq={cursor}"),
                };
                entries.push(TimelineEntry {
                    scope: scope.to_string(),
                    level: 0,
                    start_seq: cursor,
                    span: 1,
                    session_id: sid,
                    has_summary: false,
                    text: fallback,
                });
            }
            cursor += 1;
        }
    }

    // Soft budget trimming (keeps newest entries if caller explicitly asks for a tight cap)
    if let Some(budget) = max_chars {
        let mut total_chars: usize = entries.iter().map(|e| e.text.chars().count()).sum();
        while total_chars > budget && entries.len() > 1 {
            let removed = entries.remove(0);
            total_chars = total_chars.saturating_sub(removed.text.chars().count());
        }
    }

    Ok(entries)
}

/// Zoom into a timeline handle `(scope, start_seq, span)`:
/// - `span > 1`: returns the two immediate child summaries (`span / 2`).
/// - `span == 1`: returns the full raw session transcript (UTF-8 char paginated; `limit == 0` for unbounded)
///   plus any Datalog-linked lessons derived from that session.
pub fn zoom_node(
    store: &SqliteStore,
    scope: &str,
    start_seq: u32,
    span: u32,
    offset: usize,
    limit: usize,
) -> Result<Value> {
    if span == 0 || !span.is_power_of_two() {
        anyhow::bail!("span must be a positive power of two (got {span})");
    }
    if start_seq % span != 0 {
        anyhow::bail!("start_seq ({start_seq}) must be aligned to span ({span})");
    }

    if span > 1 {
        let child_span = span / 2;
        let child_level = child_span.trailing_zeros();
        let left_seq = start_seq;
        let right_seq = start_seq + child_span;

        let left = store.get_tree_node(scope, child_level, left_seq)?;
        let right = store.get_tree_node(scope, child_level, right_seq)?;

        return Ok(json!({
            "kind": "branch",
            "scope": scope,
            "start_seq": start_seq,
            "span": span,
            "children": [
                {
                    "start_seq": left_seq,
                    "span": child_span,
                    "level": child_level,
                    "node": left
                },
                {
                    "start_seq": right_seq,
                    "span": child_span,
                    "level": child_level,
                    "node": right
                }
            ]
        }));
    }

    // Leaf zoom: page directly into the full raw transcript + linked lessons
    let slots = store.list_session_slots(Some(scope))?;
    let Some((_, _, session_id)) = slots.into_iter().find(|(_, seq, _)| *seq == start_seq) else {
        anyhow::bail!("no session at scope={scope}, seq={start_seq}");
    };

    let Some((title, rel_path, body)) = store.get_note_body(&session_id)? else {
        anyhow::bail!("raw session note '{session_id}' not found in store");
    };

    let chars: Vec<char> = body.chars().collect();
    let total_chars = chars.len();
    let start = offset.min(total_chars);
    let end = if limit == 0 {
        total_chars
    } else {
        (start + limit).min(total_chars)
    };
    let page: String = chars[start..end].iter().collect();
    let linked_lessons = store.lessons_for_session(&session_id)?;
    let leaf_summary = store.get_tree_node(scope, 0, start_seq)?;

    Ok(json!({
        "kind": "leaf",
        "scope": scope,
        "seq": start_seq,
        "session_id": session_id,
        "title": title,
        "rel_path": rel_path,
        "leaf_summary": leaf_summary,
        "derived_lessons": linked_lessons,
        "offset": start,
        "returned_chars": end - start,
        "total_chars": total_chars,
        "has_more": end < total_chars,
        "transcript": page
    }))
}

pub fn make_tree_node(scope: &str, level: u32, start_seq: u32, summary: &str) -> Result<TreeNode> {
    if level > 16 {
        anyhow::bail!("level {level} exceeds max supported depth 16");
    }
    let span = 1u32 << level;
    if start_seq % span != 0 {
        anyhow::bail!("start_seq ({start_seq}) must be aligned to 2^level ({span})");
    }
    Ok(TreeNode {
        scope: scope.to_string(),
        level,
        start_seq,
        span,
        summary: summary.to_string(),
        char_len: summary.chars().count(),
        updated_at: Utc::now().to_rfc3339(),
    })
}
