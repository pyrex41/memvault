use crate::egraph::Canonicalizer;
use crate::model::{NoteTier, ParsedNote, TimelineEntry, TreeNode};
use crate::store::SqliteStore;
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BinaryHeap, HashMap};
use std::cmp::Ordering;

/// Compute deterministic monotonic sequence slots for `global` and every `project:<name>` scope.
pub fn compute_session_slots(notes: &[ParsedNote]) -> Vec<(String, u32, String)> {
    let mut sessions: Vec<&ParsedNote> = notes
        .iter()
        .filter(|n| n.tier == NoteTier::Session)
        .collect();
    sessions.sort_by(|a, b| a.updated_at.cmp(&b.updated_at).then(a.id.cmp(&b.id)));

    ordered_slots(sessions.into_iter().map(|n| (n.id.clone(), n.project.clone())))
}

pub(crate) fn ordered_slots(
    sessions: impl IntoIterator<Item = (String, Option<String>)>,
) -> Vec<(String, u32, String)> {
    let mut slots = Vec::new();
    let mut project_counters: HashMap<String, u32> = HashMap::new();

    for (global_seq, (id, project)) in sessions.into_iter().enumerate() {
        slots.push(("global".to_string(), global_seq as u32, id.clone()));
        if let Some(ref proj) = project {
            let scope = format!("project:{proj}");
            let counter = project_counters.entry(scope.clone()).or_insert(0);
            slots.push((scope, *counter, id.clone()));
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
                if cursor.is_multiple_of(span) && cursor + span <= detailed_start {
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
    if !start_seq.is_multiple_of(span) {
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
    if !start_seq.is_multiple_of(span) {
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

// ---------------------------------------------------------------------------
// Monoidal summary tree (v0.3): TreeMeasure cached on tree_nodes + budget zoom
// ---------------------------------------------------------------------------

/// Associative measure over a span of the temporal tree. Combined bottom-up on
/// `put_tree_node`, `rebuild`, and `retract_assumption`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeMeasure {
    pub token_count: u32,
    pub min_ts: i64,
    pub max_ts: i64,
    pub live_fact_count: u32,
    pub tag_bloom: u64,
}

impl TreeMeasure {
    pub fn combine(self, other: Self) -> Self {
        let min_ts = match (self.min_ts, other.min_ts) {
            (0, b) => b,
            (a, 0) => a,
            (a, b) => a.min(b),
        };
        Self {
            token_count: self.token_count.saturating_add(other.token_count),
            min_ts,
            max_ts: self.max_ts.max(other.max_ts),
            live_fact_count: self.live_fact_count.saturating_add(other.live_fact_count),
            tag_bloom: self.tag_bloom | other.tag_bloom,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MeasuredNode {
    pub node: TreeNode,
    pub measure: TreeMeasure,
}

/// Estimate token count from characters (~4 chars/token, ceil, minimum 1 for non-empty text).
pub fn tokens_from_chars(chars: usize) -> u32 {
    if chars == 0 {
        0
    } else {
        chars.div_ceil(4) as u32
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3u64);
    }
    h
}

/// Add a token to a 64-bit Bloom filter using 3 double-hashed bit positions.
pub fn bloom_add(bloom: &mut u64, token: &str) {
    let token = token.trim().to_lowercase();
    if token.is_empty() {
        return;
    }
    let h1 = fnv1a64(token.as_bytes());
    let h2 = fnv1a64(format!("memvault:{token}").as_bytes()) | 1;
    for i in 0..3u64 {
        let bit = h1.wrapping_add(i.wrapping_mul(h2)) % 64;
        *bloom |= 1u64 << bit;
    }
}

pub fn bloom_for_terms<I, S>(terms: I) -> u64
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut bloom = 0u64;
    for t in terms {
        bloom_add(&mut bloom, t.as_ref());
    }
    bloom
}

pub fn query_bloom(query: &str) -> u64 {
    let mut bloom = 0u64;
    let full = query.trim();
    if !full.is_empty() {
        bloom_add(&mut bloom, full);
    }
    for word in full.split(|c: char| !c.is_alphanumeric()) {
        if word.len() >= 2 {
            bloom_add(&mut bloom, word);
        }
    }
    bloom
}

/// Canonicalized variant of `query_bloom` so aliased terms hash to the same bits.
pub fn query_bloom_canonical(query: &str, canon: &Canonicalizer) -> u64 {
    let mut bloom = 0u64;
    let full = query.trim();
    if !full.is_empty() {
        bloom_add(&mut bloom, &canon.canonical(full));
    }
    for word in full.split(|c: char| !c.is_alphanumeric()) {
        if word.len() >= 2 {
            bloom_add(&mut bloom, &canon.canonical(word));
        }
    }
    bloom
}

/// Recompute cached `TreeMeasure` columns bottom-up for every scope after any
/// change to notes, tree nodes, or ATMS liveness.
pub fn recompute_tree_measures(store: &mut SqliteStore) -> Result<()> {
    let scopes = store.list_scopes()?;
    let live = store.live_fact_set()?;
    let canon = store.load_canonicalizer()?;
    for scope in scopes {
        let slots = store.list_session_slots(Some(&scope))?;
        if slots.is_empty() {
            continue;
        }
        let total = slots.len() as u32;
        let mut leaves: HashMap<u32, TreeMeasure> = HashMap::new();
        for (_, seq, sid) in &slots {
            leaves.insert(*seq, store.session_measure_with_live(sid, &live, &canon)?);
        }

        let mut node_map: HashMap<(u32, u32), TreeNode> = HashMap::new();
        for n in store.list_tree_nodes_for_scope(&scope)? {
            node_map.insert((n.level, n.start_seq), n);
        }

        let mut max_level = 0u32;
        for (lvl, _) in node_map.keys() {
            if *lvl > max_level {
                max_level = *lvl;
            }
        }

        // Bottom-up combine: each level's measure is the monoid sum of its two
        // immediate children (falling back to leaf measures when a child is absent).
        let mut measures: HashMap<(u32, u32), TreeMeasure> = HashMap::new();
        for lvl in 0..=max_level {
            let span = 1u32 << lvl;
            for start in (0..total).step_by(span as usize) {
                if start % span != 0 || start + span > total {
                    continue;
                }
                let measure = if lvl == 0 {
                    let mut m = leaves.get(&start).copied().unwrap_or_default();
                    if let Some(n) = node_map.get(&(0, start)) {
                        m.token_count = tokens_from_chars(n.summary.chars().count());
                    }
                    m
                } else {
                    let child_span = span / 2;
                    let left = measures
                        .get(&(lvl - 1, start))
                        .copied()
                        .or_else(|| span_leaf_measure(&leaves, start, child_span))
                        .unwrap_or_default();
                    let right = measures
                        .get(&(lvl - 1, start + child_span))
                        .copied()
                        .or_else(|| span_leaf_measure(&leaves, start + child_span, child_span))
                        .unwrap_or_default();
                    let mut m = left.combine(right);
                    if let Some(n) = node_map.get(&(lvl, start)) {
                        // Emission cost of this node's summary, not the sum of its children.
                        m.token_count = tokens_from_chars(n.summary.chars().count());
                    }
                    m
                };
                if node_map.contains_key(&(lvl, start)) {
                    store.update_tree_measure(&scope, lvl, start, &measure)?;
                }
                measures.insert((lvl, start), measure);
            }
        }
    }
    Ok(())
}

fn span_leaf_measure(leaves: &HashMap<u32, TreeMeasure>, start: u32, span: u32) -> Option<TreeMeasure> {
    let mut acc = TreeMeasure::default();
    let mut found = false;
    for seq in start..start.saturating_add(span) {
        if let Some(m) = leaves.get(&seq) {
            acc = acc.combine(*m);
            found = true;
        }
    }
    if found { Some(acc) } else { None }
}

#[derive(Debug, Clone)]
struct FrontierNode {
    level: u32,
    start_seq: u32,
    span: u32,
    session_id: Option<String>,
    text: String,
    measure: TreeMeasure,
    kind: &'static str,
    relevance: i64,
}

#[derive(Debug, Clone, Copy)]
struct ScoredNode {
    score: i64,
    key: (u32, u32),
    token_count: u32,
}

impl PartialEq for ScoredNode {
    fn eq(&self, other: &Self) -> bool {
        self.score == other.score && self.key == other.key
    }
}
impl Eq for ScoredNode {}
impl PartialOrd for ScoredNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for ScoredNode {
    fn cmp(&self, other: &Self) -> Ordering {
        self.score
            .cmp(&other.score)
            .then_with(|| self.start_seq_cmp(other))
    }
}

impl ScoredNode {
    fn start_seq_cmp(&self, other: &Self) -> Ordering {
        // Older nodes first on tie so expansion is deterministic.
        other.key.1.cmp(&self.key.1).then_with(|| other.key.0.cmp(&self.key.0))
    }
}

fn score_node(m: &TreeMeasure, start_seq: u32, q_bloom: u64) -> i64 {
    let overlap = (m.tag_bloom & q_bloom).count_ones() as i64;
    1000 * overlap
        + 10 * (start_seq as i64).min(1000)
        + (m.live_fact_count as i64).min(50)
}

/// Deterministic monoidal frontier expansion under a hard token budget.
/// Starts from the coarsest aligned cover, then repeatedly expands the most
/// relevant node whose children fit in the remaining budget.
pub fn zoom_budget(
    store: &SqliteStore,
    scope: &str,
    query: &str,
    max_tokens: u32,
) -> Result<Value> {
    if max_tokens == 0 {
        anyhow::bail!("max_tokens must be > 0");
    }
    let slots = store.list_session_slots(Some(scope))?;
    if slots.is_empty() {
        return Ok(json!({
            "scope": scope,
            "query": query,
            "max_tokens": max_tokens,
            "tokens_used": 0,
            "expansions": 0,
            "truncated": false,
            "query_bloom": format!("{:016x}", query_bloom(query)),
            "frontier": []
        }));
    }
    let total = slots.len() as u32;
    let slot_map: HashMap<u32, String> = slots.into_iter().map(|(_, seq, sid)| (seq, sid)).collect();
    let canon = store.load_canonicalizer()?;
    let q_bloom = query_bloom_canonical(query, &canon);

    let mut cover_index: HashMap<(u32, u32), FrontierNode> = HashMap::new();
    for measured in store.load_measured_nodes(scope)? {
        let m = measured.measure;
        let relevance = score_node(&m, measured.node.start_seq, q_bloom);
        cover_index.insert(
            (measured.node.level, measured.node.start_seq),
            FrontierNode {
                level: measured.node.level,
                start_seq: measured.node.start_seq,
                span: measured.node.span,
                session_id: slot_map.get(&measured.node.start_seq).cloned(),
                text: measured.node.summary,
                measure: m,
                kind: "summary",
                relevance,
            },
        );
    }
    // Synthetic level-0 leaves for uncompacted sessions.
    let live = store.live_fact_set()?;
    for (seq, sid) in &slot_map {
        if let std::collections::hash_map::Entry::Vacant(e) = cover_index.entry((0, *seq)) {
            let m = store.session_measure_with_live(sid, &live, &canon)?;
            let text = match store.get_note_meta(sid)? {
                Some((_, title, _, _)) => format!("[uncompacted] {sid}: {title}"),
                None => format!("[uncompacted] {sid}"),
            };
            let mut m = m;
            m.token_count = tokens_from_chars(text.chars().count());
            let relevance = score_node(&m, *seq, q_bloom);
            e.insert(FrontierNode {
                level: 0,
                start_seq: *seq,
                span: 1,
                session_id: Some(sid.clone()),
                text,
                measure: m,
                kind: "uncompacted",
                relevance,
            });
        }
    }

    let mut initial = cover_range(0, total, &cover_index);
    let mut used_tokens: i64 = initial.iter().map(|n| n.measure.token_count as i64).sum();
    let mut truncated = false;

    while used_tokens > max_tokens as i64 && initial.len() > 1 {
        if let Some((drop_idx, _)) = initial
            .iter()
            .enumerate()
            .min_by_key(|(_, n)| (n.relevance, n.start_seq))
        {
            let removed = initial.remove(drop_idx);
            used_tokens -= removed.measure.token_count as i64;
            truncated = true;
        } else {
            break;
        }
    }

    let mut frontier: HashMap<(u32, u32), FrontierNode> = initial
        .into_iter()
        .map(|n| ((n.level, n.start_seq), n))
        .collect();
    let mut heap: BinaryHeap<ScoredNode> = frontier
        .values()
        .map(|n| ScoredNode {
            score: n.relevance,
            key: (n.level, n.start_seq),
            token_count: n.measure.token_count,
        })
        .collect();

    let mut expansions = 0usize;
    while let Some(top) = heap.pop() {
        if expansions >= 10_000 {
            break;
        }
        let Some(current) = frontier.get(&top.key).cloned() else { continue };
        if current.measure.token_count != top.token_count || current.kind == "transcript" {
            continue;
        }
        let slack = max_tokens as i64 - used_tokens;
        if current.level > 0 {
            let mid = current.start_seq + current.span / 2;
            let mut children = cover_range(current.start_seq, mid, &cover_index);
            children.extend(cover_range(mid, current.start_seq + current.span, &cover_index));
            if children.len() <= 1 {
                continue;
            }
            let child_tokens: i64 = children.iter().map(|c| c.measure.token_count as i64).sum();
            let delta = child_tokens - current.measure.token_count as i64;
            if delta > slack {
                continue;
            }
            frontier.remove(&top.key);
            for child in children {
                let key = (child.level, child.start_seq);
                heap.push(ScoredNode {
                    score: child.relevance,
                    key,
                    token_count: child.measure.token_count,
                });
                used_tokens += child.measure.token_count as i64;
                frontier.insert(key, child);
            }
            used_tokens -= current.measure.token_count as i64;
            expansions += 1;
        } else if let Some(ref sid) = current.session_id {
            let Some((_, _, body)) = store.get_note_body(sid)? else { continue };
            let full_tokens = tokens_from_chars(body.chars().count()) as i64;
            let delta = full_tokens - current.measure.token_count as i64;
            if delta <= slack {
                if let Some(node) = frontier.get_mut(&top.key) {
                    node.text = body;
                    node.measure.token_count = full_tokens as u32;
                    node.kind = "transcript";
                }
                used_tokens += delta;
                expansions += 1;
            }
        }
    }

    let mut out: Vec<FrontierNode> = frontier.into_values().collect();
    out.sort_by_key(|n| (n.start_seq, n.level));
    let entries: Vec<Value> = out
        .into_iter()
        .map(|n| {
            let (level, start_seq, span, session_id, text, relevance, kind, measure) = (
                n.level,
                n.start_seq,
                n.span,
                n.session_id,
                n.text,
                n.relevance,
                n.kind,
                n.measure,
            );
            json!({
                "kind": kind,
                "level": level,
                "start_seq": start_seq,
                "span": span,
                "session_id": session_id,
                "token_count": measure.token_count,
                "live_fact_count": measure.live_fact_count,
                "min_ts": measure.min_ts,
                "max_ts": measure.max_ts,
                "tag_bloom": format!("{:016x}", measure.tag_bloom),
                "relevance": relevance,
                "text": text
            })
        })
        .collect();

    Ok(json!({
        "scope": scope,
        "query": query,
        "max_tokens": max_tokens,
        "tokens_used": used_tokens as u32,
        "expansions": expansions,
        "truncated": truncated,
        "query_bloom": format!("{:016x}", q_bloom),
        "frontier": entries
    }))
}

/// Cover `[start, end)` with the coarsest available aligned nodes from `index`.
fn cover_range(start: u32, end: u32, index: &HashMap<(u32, u32), FrontierNode>) -> Vec<FrontierNode> {
    if start >= end {
        return Vec::new();
    }
    let span = end - start;
    let alignment = if start == 0 {
        largest_pow2_le(span)
    } else {
        start & start.wrapping_neg()
    };
    let max_span = largest_pow2_le(span.min(alignment.max(1)));
    let max_level = max_span.trailing_zeros();

    for lvl in (0..=max_level).rev() {
        if let Some(n) = index.get(&(lvl, start)) {
            return vec![n.clone()];
        }
    }
    let mid = if max_span > 1 {
        (start + max_span / 2).min(end)
    } else {
        (start + 1).min(end)
    };
    let mut out = cover_range(start, mid, index);
    out.extend(cover_range(mid, end, index));
    out
}

fn largest_pow2_le(x: u32) -> u32 {
    if x <= 1 {
        1
    } else if x.is_power_of_two() {
        x
    } else {
        x.next_power_of_two() / 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datalog::evaluate_views;
    use crate::model::{NoteTier, ParsedNote};
    use std::path::{Path, PathBuf};

    fn sample_note(id: &str, tier: NoteTier, title: &str, tags: &[&str], body: &str) -> ParsedNote {
        ParsedNote {
            id: id.into(),
            tier,
            title: title.into(),
            project: Some("demo".into()),
            summary: None,
            tags: tags.iter().map(|s| s.to_string()).collect(),
            sources: vec![],
            supersedes: vec![],
            contradicts: vec![],
            assumptions: vec![],
            aliases: vec![],
            paths: vec![],
            symbols: vec![],
            scope: Some("demo".into()),
            statement: None,
            status: None,
            valid_to: None,
            retract_reason: None,
            tier_raw: None,
            wikilinks: vec![],
            updated_at: "2026-12-25T10:00:00Z".into(),
            rel_path: format!("raw/sessions/{id}.md"),
            abs_path: PathBuf::from(format!("raw/sessions/{id}.md")),
            body: body.into(),
        }
    }

    #[test]
    fn tree_measure_combine_is_associative() {
        let a = TreeMeasure {
            token_count: 10,
            min_ts: 100,
            max_ts: 150,
            live_fact_count: 1,
            tag_bloom: 0b0011,
        };
        let b = TreeMeasure {
            token_count: 20,
            min_ts: 80,
            max_ts: 200,
            live_fact_count: 2,
            tag_bloom: 0b0110,
        };
        let c = TreeMeasure {
            token_count: 5,
            min_ts: 0,
            max_ts: 120,
            live_fact_count: 3,
            tag_bloom: 0b1000,
        };
        assert_eq!(a.combine(b).combine(c), a.combine(b.combine(c)));
        let all = a.combine(b).combine(c);
        assert_eq!(all.token_count, 35);
        assert_eq!(all.min_ts, 80);
        assert_eq!(all.max_ts, 200);
        assert_eq!(all.live_fact_count, 6);
        assert_eq!(all.tag_bloom, 0b1111);
    }

    #[test]
    fn zoom_budget_expands_branch_nodes_within_budget() {
        let mut store = SqliteStore::open(Path::new(":memory:")).unwrap();
        let notes = vec![
            sample_note("s0", NoteTier::Session, "Alpha sqlite", &["sqlite"], "short sqlite body"),
            sample_note("s1", NoteTier::Session, "Beta tantivy", &["tantivy"], "short tantivy body"),
        ];
        let views = evaluate_views(&notes);
        store.replace_semantic_all(&notes, &views).unwrap();
        store
            .replace_session_slots(&[
                ("demo".into(), 0, "s0".into()),
                ("demo".into(), 1, "s1".into()),
            ])
            .unwrap();
        store.refresh_atms().unwrap();

        let l0_a = make_tree_node("demo", 0, 0, "summary zero sqlite").unwrap();
        let l0_b = make_tree_node("demo", 0, 1, "summary one tantivy").unwrap();
        let l1 = make_tree_node("demo", 1, 0, "root").unwrap();
        store.upsert_tree_node(&l0_a).unwrap();
        store.upsert_tree_node(&l0_b).unwrap();
        store.upsert_tree_node(&l1).unwrap();
        recompute_tree_measures(&mut store).unwrap();

        let res = zoom_budget(&store, "demo", "sqlite", 200).unwrap();
        let expansions = res["expansions"].as_u64().unwrap();
        assert!(expansions >= 1, "expected root branch node to expand: {res}");
        let tokens_used = res["tokens_used"].as_u64().unwrap();
        assert!(tokens_used <= 200);
        let frontier = res["frontier"].as_array().unwrap();
        assert_eq!(frontier.len(), 2);
        assert_eq!(frontier[0]["start_seq"], 0);
        assert_eq!(frontier[1]["start_seq"], 1);
    }
}
