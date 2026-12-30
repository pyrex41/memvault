use crate::context::VaultContext;
use crate::datalog::{evaluate_pending_compactions, MaterializedViews};
use crate::invariants::{check_invariants, InvariantsResult};
use crate::model::{
    ParsedNote, PendingCompaction, RebuildStats, SearchEngine, SearchHit, SearchQuery,
    TimelineEntry, TreeNode,
};
use crate::parser::parse_markdown_file;
use crate::prolly::{
    build_prolly_tree, collect_all_entries, diff_roots, hash_to_hex, hex_to_hash, ChunkConfig,
    ChunkStore, FsChunkStore, Hash32, ProllyEntry, ProllyKey, ProllyNode,
};
use crate::rank::compute_activation;
use crate::search::TantivyIndex;
use crate::slice::{slice_session_text, SessionSlice};
use crate::store::SqliteStore;
use crate::tree::{
    compute_session_slots, make_tree_node, recompute_tree_measures, render_timeline,
    seed_frontmatter_leaves, zoom_budget, zoom_node,
};
use crate::triage::{triage_lesson, TriageCandidate, TriageInput};
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordLessonOutput {
    pub id: String,
    pub path: PathBuf,
    pub possible_supersedes: Vec<TriageCandidate>,
    pub possible_conflicts: Vec<TriageCandidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineSlice {
    pub body: String,
    pub total_lines: usize,
    pub from_line: usize,
    pub to_line: usize,
    pub truncated: bool,
}

/// Parse optional `:from` or `:from:count` (1-indexed) suffixes without
/// misparsing Windows drive letters such as `C:\notes\a.md` or `C:/notes/a.md`.
pub fn parse_path_range(input: &str) -> (&str, Option<usize>, Option<usize>) {
    let bytes = input.as_bytes();
    let is_windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let min_colon_pos = if is_windows_drive { 3 } else { 1 };

    let parse_pos = |s: &str| -> Option<usize> {
        if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<usize>().ok()
        } else {
            None
        }
    };

    if let Some(last_colon) = input.rfind(':') {
        if last_colon >= min_colon_pos {
            let tail = &input[last_colon + 1..];
            if let Some(last_num) = parse_pos(tail) {
                let before_last = &input[..last_colon];
                if let Some(prev_colon) = before_last.rfind(':') {
                    if prev_colon >= min_colon_pos {
                        let mid = &before_last[prev_colon + 1..];
                        if let Some(first_num) = parse_pos(mid) {
                            return (&before_last[..prev_colon], Some(first_num), Some(last_num));
                        }
                    }
                }
                return (before_last, Some(last_num), None);
            }
        }
    }
    (input, None, None)
}

/// Return a 1-indexed line window over `body`, optionally prefixed with line numbers.
pub fn slice_lines(
    body: &str,
    from_line: Option<usize>,
    max_lines: Option<usize>,
    line_numbers: bool,
) -> LineSlice {
    let lines: Vec<&str> = body.lines().collect();
    let total_lines = lines.len();
    let start = from_line.unwrap_or(1).max(1);

    if total_lines == 0 || start > total_lines {
        return LineSlice {
            body: String::new(),
            total_lines,
            from_line: start,
            to_line: 0,
            truncated: false,
        };
    }

    if max_lines == Some(0) {
        return LineSlice {
            body: String::new(),
            total_lines,
            from_line: start,
            to_line: 0,
            truncated: true,
        };
    }

    let end = match max_lines {
        Some(count) => start.saturating_add(count).saturating_sub(1).min(total_lines),
        None => total_lines,
    };
    let width = end.to_string().len();
    let formatted: Vec<String> = lines[(start - 1)..end]
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let line_no = start + i;
            if line_numbers {
                format!("{line_no:>width$}: {line}")
            } else {
                (*line).to_string()
            }
        })
        .collect();

    LineSlice {
        body: formatted.join("\n"),
        total_lines,
        from_line: start,
        to_line: end,
        truncated: end < total_lines,
    }
}

pub struct VaultEngine {
    pub root: PathBuf,
}

impl VaultEngine {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn mem_dir(&self) -> PathBuf {
        self.root.join(".mem")
    }

    fn db_path(&self) -> PathBuf {
        self.mem_dir().join("views.db")
    }

    fn tantivy_dir(&self) -> PathBuf {
        self.mem_dir().join("tantivy")
    }

    fn prolly_dir(&self) -> PathBuf {
        self.mem_dir().join("prolly")
    }

    pub fn init_layout(&self) -> Result<()> {
        fs::create_dir_all(self.root.join("raw").join("sessions"))?;
        fs::create_dir_all(self.root.join("lessons"))?;
        fs::create_dir_all(self.root.join("_assumptions"))?;
        fs::create_dir_all(self.root.join("_views"))?;
        fs::create_dir_all(self.root.join(crate::feedback::FEEDBACK_DIR))?;
        fs::create_dir_all(self.mem_dir())?;
        Ok(())
    }

    pub fn scan_notes(&self) -> Result<Vec<ParsedNote>> {
        let mut notes = Vec::new();
        for entry in WalkDir::new(&self.root)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                name != ".mem"
                    && name != ".git"
                    && name != ".obsidian"
                    && name != "_views"
                    && name != crate::feedback::FEEDBACK_DIR
            })
            .filter_map(|e| e.ok())
        {
            if entry.file_type().is_file()
                && entry.path().extension().and_then(|s| s.to_str()) == Some("md")
            {
                notes.push(parse_markdown_file(&self.root, entry.path())?);
            }
        }
        notes.extend(crate::archive::scan(&self.root)?);
        Ok(notes)
    }

    pub fn rebuild(&self) -> Result<RebuildStats> {
        self.init_layout()?;
        self.index_notes(&self.scan_notes()?, true)
    }

    pub(crate) fn indexes_exist(&self) -> bool {
        self.db_path().is_file() && self.tantivy_dir().join("meta.json").is_file()
    }

    pub(crate) fn index_notes(&self, notes: &[ParsedNote], replace: bool) -> Result<RebuildStats> {
        let mut store = SqliteStore::open(&self.db_path())?;
        let slots = if replace {
            store.replace_notes(notes, None)?;
            compute_session_slots(notes)
        } else {
            store.append_sessions(notes)?;
            crate::tree::ordered_slots(store.ordered_sessions()?)
        };
        let (atms, views) = store.refresh_current()?;
        store.replace_session_slots(&slots)?;
        seed_frontmatter_leaves(&store, notes, &slots)?;

        let existing_keys = store.existing_tree_keys()?;
        let pending = evaluate_pending_compactions(&slots, &existing_keys);
        store.replace_pending_compactions(&pending)?;

        recompute_tree_measures(&mut store)?;

        let tantivy = TantivyIndex::open_or_create(&self.tantivy_dir())?;
        tantivy.index_notes(notes, replace)?;

        self.export_obsidian_views(&store, &views)?;

        // Keep Prolly tree snapshot in sync when tree nodes exist.
        let _ = self.snapshot_prolly_with_store(&store);

        Ok(RebuildStats {
            notes_indexed: notes.len(),
            active_lessons: views.active_lessons.len(),
            superseded_lessons: views.superseded_lessons.len(),
            ungrounded_lessons: views.ungrounded_lessons.len(),
            conflict_pairs: views.conflict_pairs.len(),
            pending_compactions: pending.len(),
            live_facts: atms.live_facts.len(),
            atms_conflicts: atms.conflicts.len(),
        })
    }

    fn export_obsidian_views(
        &self,
        store: &SqliteStore,
        views: &MaterializedViews,
    ) -> Result<()> {
        let views_dir = self.root.join("_views");
        fs::create_dir_all(&views_dir)?;

        let mut active_md = String::from(
            "# Active Lessons (Materialized View)\n\n| Lesson | Project | Updated |\n| :--- | :--- | :--- |\n",
        );
        for n in store.list_view("active", None)? {
            active_md.push_str(&format!(
                "| [[{}]] — {} | {} | {} |\n",
                n["id"].as_str().unwrap_or_default(),
                n["title"].as_str().unwrap_or_default().replace('|', "\\|"),
                n["project"].as_str().unwrap_or("—"),
                n["updated_at"].as_str().unwrap_or_default()
            ));
        }
        fs::write(views_dir.join("active-lessons.md"), active_md)?;

        self.write_conflicts_md(store)?;

        let mut ungrounded_md =
            String::from("# Ungrounded Lessons (Missing Session Provenance)\n\n");
        for id in &views.ungrounded_lessons {
            ungrounded_md.push_str(&format!("- [[{}]]\n", id));
        }
        fs::write(views_dir.join("ungrounded.md"), ungrounded_md)?;

        // Export chronological zoom timelines per scope
        for scope in store.list_scopes()? {
            self.export_scope_timeline(store, &scope)?;
        }

        Ok(())
    }

    fn write_conflicts_md(&self, store: &SqliteStore) -> Result<()> {
        let views_dir = self.root.join("_views");
        fs::create_dir_all(&views_dir)?;
        let blame_map = store.list_conflict_blame_map()?;
        let mut conflict_md = String::from(
            "# Active Conflicts (Materialized View)\n\n| Scope | Lesson A | Lesson B | Blamed Assumptions |\n| :--- | :--- | :--- | :--- |\n",
        );
        for (scope, a, b) in store.list_atms_conflicts()? {
            let blamed = blame_map
                .get(&(scope.clone(), a.clone(), b.clone()))
                .map(|v| v.join(", "))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "—".into());
            conflict_md.push_str(&format!(
                "| `{}` | [[{}]] | [[{}]] | {} |\n",
                scope, a, b, blamed
            ));
        }
        fs::write(views_dir.join("conflicts.md"), conflict_md)?;
        Ok(())
    }

    fn export_scope_timeline(&self, store: &SqliteStore, scope: &str) -> Result<()> {
        let views_dir = self.root.join("_views");
        fs::create_dir_all(&views_dir)?;
        let entries = render_timeline(store, scope, 8, None)?;
        let safe_name = scope.replace(':', "-").replace('/', "_");
        let mut md = format!("# Timeline: `{scope}` (Materialized Zoom Tree)\n\n");
        for e in entries {
            let link = e
                .session_id
                .as_deref()
                .map(|id| format!(" ([[{id}]])"))
                .unwrap_or_default();
            md.push_str(&format!(
                "- `{}+{}`{}: {}\n",
                e.start_seq, e.span, link, e.text
            ));
        }
        fs::write(views_dir.join(format!("timeline-{safe_name}.md")), md)?;
        Ok(())
    }

    pub fn search(&self, q: &SearchQuery) -> Result<Vec<SearchHit>> {
        let store = SqliteStore::open(&self.db_path())?;
        let ctx = VaultContext::load(&self.root).unwrap_or_default();
        if q.query.trim().is_empty() {
            let mut hits = store.list_recent(q.tier, q.project.as_deref(), q.limit)?;
            for hit in &mut hits {
                hit.context = ctx.resolve(&hit.rel_path);
            }
            return Ok(hits);
        }
        let fetch_limit = (q.limit * 4).max(20);

        let mut fts_rows = HashMap::new();
        let mut ranked_fts = || -> Result<Vec<_>> {
            let rows = store.fts5_candidates(&q.query, q.tier, fetch_limit)?;
            Ok(rows.into_iter().map(|(id, score, row)| {
                fts_rows.insert(id.clone(), row);
                (id, score, String::new())
            }).collect())
        };
        let candidates = match q.engine {
            SearchEngine::Tantivy => {
                let tantivy = TantivyIndex::open_or_create(&self.tantivy_dir())?;
                tantivy.search(&q.query, fetch_limit)?
            }
            SearchEngine::Fts5 => ranked_fts()?,
            SearchEngine::Hybrid => {
                let tantivy = TantivyIndex::open_or_create(&self.tantivy_dir())?;
                let t_hits = tantivy.search(&q.query, fetch_limit).unwrap_or_default();
                let f_hits = ranked_fts().unwrap_or_default();

                let mut scores: HashMap<String, (f32, String)> = HashMap::new();
                for (rank, (id, _, snip)) in t_hits.into_iter().enumerate() {
                    let rrf = 1.0 / (60.0 + rank as f32 + 1.0);
                    scores
                        .entry(id)
                        .and_modify(|(s, _)| *s += rrf)
                        .or_insert((rrf, snip));
                }
                for (rank, (id, _, snip)) in f_hits.into_iter().enumerate() {
                    let rrf = 1.0 / (60.0 + rank as f32 + 1.0);
                    scores
                        .entry(id)
                        .and_modify(|(s, _)| *s += rrf)
                        .or_insert((rrf, snip));
                }
                let mut merged: Vec<(String, f32, String)> = scores
                    .into_iter()
                    .map(|(id, (s, snip))| (id, s, snip))
                    .collect();
                merged.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                merged
            }
        };

        let activation = compute_activation(&store)?;
        let mut hits = store.enrich_hits(
            candidates,
            q.tier,
            q.project.as_deref(),
            q.include_superseded,
            &activation,
            q.limit,
        )?;
        for hit in &mut hits {
            if hit.snippet.is_empty() {
                if let Some(&row) = fts_rows.get(&hit.id) {
                    hit.snippet = store.fts5_snippet(&q.query, row, &hit.id)?;
                }
            }
            hit.context = ctx.resolve(&hit.rel_path);
        }
        Ok(hits)
    }

    /// Fetch a note by ID, automatically recording ACT-R access. When `target`
    /// is provided on a session note, attaches a backward causal slice under `slice`.
    pub fn get_note(
        &self,
        id: &str,
        target: Option<&str>,
        max_tokens: Option<u32>,
    ) -> Result<Option<Value>> {
        self.get_note_opts(id, target, max_tokens, None, None, None)
    }

    /// Fetch a note by ID with optional line-range slicing (`:from[:count]` suffix
    /// or explicit `from_line`/`max_lines`), optional line numbers, folder context
    /// resolution (`_context.yaml`), and causal session slicing when no line range
    /// is active.
    pub fn get_note_opts(
        &self,
        id: &str,
        target: Option<&str>,
        max_tokens: Option<u32>,
        from_line: Option<usize>,
        max_lines: Option<usize>,
        line_numbers: Option<bool>,
    ) -> Result<Option<Value>> {
        let (clean_id, parsed_from, parsed_count) = parse_path_range(id);
        let eff_from = from_line.or(parsed_from);
        let eff_max = max_lines.or(parsed_count);
        let line_slice_active = eff_from.is_some() || eff_max.is_some();
        let eff_line_numbers = line_numbers.unwrap_or(line_slice_active);

        let mut store = SqliteStore::open(&self.db_path())?;
        let Some(mut note) = store.get_note_full(clean_id)? else {
            return Ok(None);
        };
        let _ = store.record_access(&[clean_id.to_string()]);

        if let Some(rel_path) = note.get("rel_path").and_then(|v| v.as_str()).map(String::from) {
            if let Some(ctx_str) = VaultContext::load(&self.root)
                .unwrap_or_default()
                .resolve(&rel_path)
            {
                if let Some(obj) = note.as_object_mut() {
                    obj.insert("context".into(), Value::String(ctx_str));
                }
            }
        }

        if line_slice_active {
            let body = note.get("body").and_then(|v| v.as_str()).unwrap_or("");
            let ls = slice_lines(body, eff_from, eff_max, eff_line_numbers);
            if let Some(obj) = note.as_object_mut() {
                obj.insert("body".into(), Value::String(ls.body));
                obj.insert("total_lines".into(), json!(ls.total_lines));
                obj.insert("from_line".into(), json!(ls.from_line));
                obj.insert("to_line".into(), json!(ls.to_line));
                obj.insert("truncated".into(), json!(ls.truncated));
            }
            return Ok(Some(note));
        }

        if eff_line_numbers {
            let body = note.get("body").and_then(|v| v.as_str()).unwrap_or("");
            let ls = slice_lines(body, None, None, true);
            if let Some(obj) = note.as_object_mut() {
                obj.insert("body".into(), Value::String(ls.body));
            }
        }

        if let Some(t) = target.map(str::trim).filter(|s| !s.is_empty()) {
            let is_session = note.get("tier").and_then(|v| v.as_str()) == Some("session");
            if is_session {
                let body = note.get("body").and_then(|v| v.as_str()).unwrap_or("");
                let canon = store.load_canonicalizer()?;
                let slice =
                    slice_session_text(clean_id, body, t, max_tokens.unwrap_or(1200), 2, &canon);
                if let Some(obj) = note.as_object_mut() {
                    // Avoid returning the entire transcript alongside a targeted read.
                    obj.insert("body".into(), Value::String(slice.assembled.clone()));
                    obj.insert("slice".into(), serde_json::to_value(slice)?);
                }
            }
        }
        Ok(Some(note))
    }

    pub fn context_list(&self) -> Result<std::collections::BTreeMap<String, String>> {
        Ok(VaultContext::load(&self.root)?.entries)
    }

    pub fn context_add(&self, prefix: &str, description: &str) -> Result<PathBuf> {
        let mut ctx = VaultContext::load(&self.root)?;
        ctx.add(prefix, description);
        ctx.save(&self.root)
    }

    pub fn list_view(&self, kind: &str, project: Option<&str>) -> Result<Vec<Value>> {
        let store = SqliteStore::open(&self.db_path())?;
        store.list_view(kind, project)
    }

    pub fn timeline(
        &self,
        scope: &str,
        recent_leaves: u32,
        max_chars: Option<usize>,
    ) -> Result<Vec<TimelineEntry>> {
        let store = SqliteStore::open(&self.db_path())?;
        render_timeline(&store, scope, recent_leaves, max_chars)
    }

    pub fn zoom(
        &self,
        scope: &str,
        start_seq: u32,
        span: u32,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        let store = SqliteStore::open(&self.db_path())?;
        zoom_node(&store, scope, start_seq, span, offset, limit)
    }

    pub fn zoom_filtered(
        &self,
        scope: &str,
        start_seq: u32,
        span: u32,
        offset: usize,
        limit: usize,
        filter_path: Option<&str>,
    ) -> Result<Value> {
        let mut res = self.zoom(scope, start_seq, span, offset, limit)?;
        if span == 1 {
            if let Some(fp) = filter_path.map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(sid) = res.get("session_id").and_then(|v| v.as_str()).map(String::from) {
                    let max_tokens = if limit == 0 {
                        4000
                    } else {
                        limit.div_ceil(4).max(200) as u32
                    };
                    let slice = self.slice_session(&sid, fp, max_tokens, 2)?;
                    if let Some(obj) = res.as_object_mut() {
                        obj.insert("slice".into(), serde_json::to_value(slice)?);
                    }
                }
            }
        }
        Ok(res)
    }

    pub fn put_tree_node(
        &self,
        scope: &str,
        level: u32,
        start_seq: u32,
        summary: &str,
    ) -> Result<TreeNode> {
        let node = make_tree_node(scope, level, start_seq, summary)?;
        let mut store = SqliteStore::open(&self.db_path())?;
        store.upsert_tree_node(&node)?;

        // Refresh Datalog pending compactions and Obsidian timeline mirror
        let slots = store.list_session_slots(None)?;
        let existing_keys = store.existing_tree_keys()?;
        let pending = evaluate_pending_compactions(&slots, &existing_keys);
        store.replace_pending_compactions(&pending)?;
        recompute_tree_measures(&mut store)?;
        self.export_scope_timeline(&store, scope)?;
        let _ = self.snapshot_prolly_with_store(&store);
        Ok(node)
    }

    pub fn pending_compactions(&self, scope: Option<&str>) -> Result<Vec<PendingCompaction>> {
        let store = SqliteStore::open(&self.db_path())?;
        store.list_pending_compactions(scope)
    }

    pub fn archive_session(
        &self,
        id: &str,
        title: &str,
        project: Option<&str>,
        tags: &[String],
        summary: Option<&str>,
        body: &str,
    ) -> Result<PathBuf> {
        let now = Utc::now();
        let dir = self
            .root
            .join("raw")
            .join("sessions")
            .join(now.format("%Y").to_string())
            .join(now.format("%m").to_string());
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{id}.md"));

        let mut md = format!(
            "---\nid: {id}\ntier: session\ntitle: \"{}\"\nupdated_at: \"{}\"\n",
            title.replace('"', "\\\""),
            now.to_rfc3339()
        );
        if let Some(p) = project {
            md.push_str(&format!("project: {p}\n"));
        }
        if let Some(s) = summary {
            md.push_str(&format!(
                "summary: \"{}\"\n",
                s.replace('"', "\\\"").replace('\n', " ")
            ));
        }
        if !tags.is_empty() {
            md.push_str(&format!("tags: [{}]\n", tags.join(", ")));
        }
        md.push_str("---\n\n");
        md.push_str(body);
        md.push('\n');

        fs::write(&path, md)?;
        self.rebuild()?;
        Ok(path)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_lesson(
        &self,
        id: &str,
        title: &str,
        project: Option<&str>,
        tags: &[String],
        aliases: &[String],
        paths: &[String],
        symbols: &[String],
        sources: &[String],
        supersedes: &[String],
        contradicts: &[String],
        assumptions: &[String],
        body: &str,
    ) -> Result<RecordLessonOutput> {
        // Phase 2: zero-LLM triage against existing ATMS-live lessons before write.
        let report = if self.db_path().exists() {
            let store = SqliteStore::open(&self.db_path())?;
            let tantivy = TantivyIndex::open_or_create(&self.tantivy_dir()).ok();
            triage_lesson(
                &store,
                tantivy.as_ref(),
                &TriageInput {
                    id,
                    title,
                    project,
                    tags,
                    aliases,
                    paths,
                    symbols,
                    assumptions,
                    body,
                },
            )
            .unwrap_or_default()
        } else {
            Default::default()
        };

        let dir = self.root.join("lessons");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{id}.md"));
        let now = Utc::now().to_rfc3339();

        let mut md = format!(
            "---\nid: {id}\ntier: lesson\ntitle: \"{}\"\nupdated_at: \"{}\"\n",
            title.replace('"', "\\\""),
            now
        );
        if let Some(p) = project {
            md.push_str(&format!("project: {p}\n"));
        }
        if !tags.is_empty() {
            md.push_str(&format!("tags: [{}]\n", tags.join(", ")));
        }
        if !aliases.is_empty() {
            let quoted: Vec<String> = aliases
                .iter()
                .map(|a| format!("\"{}\"", a.replace('"', "\\\"")))
                .collect();
            md.push_str(&format!("aliases: [{}]\n", quoted.join(", ")));
        }
        if !paths.is_empty() {
            let quoted: Vec<String> = paths
                .iter()
                .map(|p| format!("\"{}\"", p.replace('"', "\\\"")))
                .collect();
            md.push_str(&format!("paths: [{}]\n", quoted.join(", ")));
        }
        if !symbols.is_empty() {
            let quoted: Vec<String> = symbols
                .iter()
                .map(|s| format!("\"{}\"", s.replace('"', "\\\"")))
                .collect();
            md.push_str(&format!("symbols: [{}]\n", quoted.join(", ")));
        }
        if !sources.is_empty() {
            let quoted: Vec<String> = sources.iter().map(|s| format!("\"[[{s}]]\"")).collect();
            md.push_str(&format!("sources: [{}]\n", quoted.join(", ")));
        }
        if !supersedes.is_empty() {
            let quoted: Vec<String> = supersedes.iter().map(|s| format!("\"[[{s}]]\"")).collect();
            md.push_str(&format!("supersedes: [{}]\n", quoted.join(", ")));
        }
        if !contradicts.is_empty() {
            let quoted: Vec<String> = contradicts.iter().map(|s| format!("\"[[{s}]]\"")).collect();
            md.push_str(&format!("contradicts: [{}]\n", quoted.join(", ")));
        }
        if !assumptions.is_empty() {
            let quoted: Vec<String> = assumptions.iter().map(|s| format!("\"[[{s}]]\"")).collect();
            md.push_str(&format!("assumptions: [{}]\n", quoted.join(", ")));
        }
        md.push_str("---\n\n");
        md.push_str(body);
        md.push('\n');

        fs::write(&path, md)?;
        self.rebuild()?;
        Ok(RecordLessonOutput {
            id: id.to_string(),
            path,
            possible_supersedes: report.possible_supersedes,
            possible_conflicts: report.possible_conflicts,
        })
    }

    /// Retract an assumption and cascade staleness through ATMS + reaching
    /// definitions. Markdown is never deleted; the assumption's status becomes
    /// `retracted` in both SQLite and `_assumptions/<id>.md`, and derived
    /// views are refreshed without reindexing transcript bodies.
    pub fn retract_assumption(&self, assumption_id: &str, reason: &str) -> Result<Value> {
        let mut store = SqliteStore::open(&self.db_path())?;
        let before = store.live_fact_set()?;
        let meta = store.get_assumption_meta(assumption_id)?;
        let Some((prev_status, valid_to)) = store.retract_assumption(assumption_id, reason)? else {
            anyhow::bail!("unknown assumption: {assumption_id}");
        };

        // Persist retraction in Markdown so deleting .mem/ preserves ATMS state.
        let (scope, statement) = meta.unwrap_or_else(|| ("global".into(), assumption_id.into()));
        let dir = self.root.join("_assumptions");
        fs::create_dir_all(&dir)?;
        let md_path = dir.join(format!("{assumption_id}.md"));
        let md = format!(
            "---\nid: {assumption_id}\ntier: assumption\nscope: \"{}\"\nstatement: \"{}\"\nstatus: retracted\nvalid_to: {valid_to}\nretract_reason: \"{}\"\nupdated_at: \"{}\"\n---\n\nRetracted: {}\n",
            scope.replace('"', "\\\""),
            statement.replace('"', "\\\""),
            reason.replace('"', "\\\""),
            Utc::now().to_rfc3339(),
            reason
        );
        fs::write(&md_path, md)?;

        if prev_status == "active" {
            let (_, views) = store.refresh_current()?;
            recompute_tree_measures(&mut store)?;
            self.export_obsidian_views(&store, &views)?;
        }

        let after = store.live_fact_set()?;
        let remaining_conflicts = store.list_atms_conflicts()?.len();
        let mut invalidated: Vec<String> = before.difference(&after).cloned().collect();
        let mut activated: Vec<String> = after.difference(&before).cloned().collect();
        invalidated.sort();
        activated.sort();

        Ok(json!({
            "assumption_id": assumption_id,
            "previous_status": prev_status,
            "status": "retracted",
            "valid_to": valid_to,
            "reason": reason,
            "saved": md_path.display().to_string(),
            "invalidated_facts": invalidated,
            "activated_facts": activated,
            "remaining_conflicts": remaining_conflicts,
            "live_facts": after.len(),
        }))
    }

    pub fn explain_fact(&self, fact_id: &str) -> Result<Value> {
        let store = SqliteStore::open(&self.db_path())?;
        store.explain_fact(fact_id)
    }

    pub fn zoom_to_budget(&self, scope: &str, query: &str, max_tokens: u32) -> Result<Value> {
        let store = SqliteStore::open(&self.db_path())?;
        zoom_budget(&store, scope, query, max_tokens)
    }

    pub fn record_access(&self, item_ids: &[String]) -> Result<usize> {
        let mut store = SqliteStore::open(&self.db_path())?;
        store.record_access(item_ids)
    }

    // --- Phase 0.3: Prolly tree snapshot / diff / chunk sync ---

    pub fn prolly_head(&self) -> Result<Option<String>> {
        let chunk_store = FsChunkStore::new(self.prolly_dir());
        if let Some(h) = chunk_store.read_head() {
            return Ok(Some(hash_to_hex(&h)));
        }
        if self.db_path().exists() {
            let store = SqliteStore::open(&self.db_path())?;
            return store.get_prolly_head("global");
        }
        Ok(None)
    }

    fn snapshot_prolly_with_store(&self, store: &SqliteStore) -> Result<Value> {
        let measured = store.list_all_measured_nodes()?;
        let node_count = measured.len();
        let total_tokens: u32 = measured.iter().map(|m| m.measure.token_count).sum();
        let entries: Vec<ProllyEntry> = measured
            .into_iter()
            .map(|m| ProllyEntry {
                key: ProllyKey {
                    scope: m.node.scope,
                    level: m.node.level,
                    start_seq: m.node.start_seq,
                },
                span: m.node.span,
                summary: m.node.summary,
                updated_at: m.node.updated_at,
                measure: m.measure,
            })
            .collect();

        let mut chunk_store = FsChunkStore::new(self.prolly_dir());
        let root = build_prolly_tree(entries, ChunkConfig::default(), &mut chunk_store);
        let root_hex = root.map(|h| hash_to_hex(&h));
        if let Some(ref h) = root {
            chunk_store.write_head(h)?;
            let now = Utc::now().to_rfc3339();
            let _ = store.upsert_prolly_head("global", &hash_to_hex(h), &now);
        }

        Ok(json!({
            "root_hash": root_hex,
            "chunk_count": chunk_store.chunk_count(),
            "node_count": node_count,
            "total_tokens": total_tokens,
            "chunks_dir": self.prolly_dir().display().to_string(),
        }))
    }

    pub fn prolly_snapshot(&self) -> Result<Value> {
        let store = SqliteStore::open(&self.db_path())?;
        self.snapshot_prolly_with_store(&store)
    }

    pub fn prolly_diff(&self, remote_root_hex: &str) -> Result<Value> {
        let remote_root: Hash32 = hex_to_hash(remote_root_hex)
            .ok_or_else(|| anyhow::anyhow!("invalid 64-char hex root hash: {remote_root_hex}"))?;
        let chunk_store = FsChunkStore::new(self.prolly_dir());
        let local_root = chunk_store.read_head();
        let diff = diff_roots(local_root, Some(remote_root), &chunk_store);
        Ok(serde_json::to_value(diff)?)
    }

    pub fn prolly_get_chunk(&self, hash_hex: &str) -> Result<Option<Vec<u8>>> {
        let hash: Hash32 = hex_to_hash(hash_hex)
            .ok_or_else(|| anyhow::anyhow!("invalid 64-char hex chunk hash: {hash_hex}"))?;
        let chunk_store = FsChunkStore::new(self.prolly_dir());
        Ok(chunk_store.get_raw(&hash))
    }

    pub fn prolly_put_chunk(&self, bytes: &[u8]) -> Result<String> {
        let mut chunk_store = FsChunkStore::new(self.prolly_dir());
        let hash = chunk_store
            .put_raw(bytes)
            .context("verifying and storing prolly chunk")?;
        Ok(hash_to_hex(&hash))
    }

    pub fn prolly_put_chunk_checked(&self, expected_hex: &str, bytes: &[u8]) -> Result<String> {
        let expected = hex_to_hash(expected_hex)
            .ok_or_else(|| anyhow::anyhow!("invalid 64-char hex chunk hash: {expected_hex}"))?;
        let actual: Hash32 = *blake3::hash(bytes).as_bytes();
        if actual != expected {
            anyhow::bail!(
                "BLAKE3 hash mismatch: expected {expected_hex}, got {}",
                hash_to_hex(&actual)
            );
        }
        self.prolly_put_chunk(bytes)
    }

    /// Pull missing Prolly chunks from a peer HTTP server (`http://host:port`),
    /// skipping any subtrees whose BLAKE3 hashes already exist locally, and
    /// upsert changed `TreeNode`s into SQLite.
    pub async fn prolly_pull_from_peer(&self, peer_url: &str) -> Result<Value> {
        let head_json = http_get_bytes(peer_url, "/sync/head").await?;
        let head_val: Value = serde_json::from_slice(&head_json)?;
        let Some(remote_hex) = head_val.get("root_hash").and_then(|v| v.as_str()) else {
            return Ok(json!({
                "pulled": false,
                "reason": "remote vault has no prolly HEAD",
                "chunks_fetched": 0,
                "nodes_imported": 0,
            }));
        };
        let remote_root = hex_to_hash(remote_hex)
            .ok_or_else(|| anyhow::anyhow!("invalid remote root hash: {remote_hex}"))?;

        let mut chunk_store = FsChunkStore::new(self.prolly_dir());
        let local_root = chunk_store.read_head();
        if local_root == Some(remote_root) {
            return Ok(json!({
                "pulled": true,
                "root_hash": remote_hex,
                "chunks_fetched": 0,
                "nodes_imported": 0,
                "up_to_date": true,
            }));
        }

        // BFS from remote_root, fetching only chunks missing locally.
        let mut queue = vec![remote_root];
        let mut visited = HashSet::new();
        let mut chunks_fetched = 0usize;
        let mut bytes_transferred = 0usize;

        while let Some(hash) = queue.pop() {
            if !visited.insert(hash) {
                continue;
            }
            if !chunk_store.has_chunk(&hash) {
                let hex = hash_to_hex(&hash);
                let body = http_get_bytes(peer_url, &format!("/sync/chunks/{hex}")).await?;
                let actual: Hash32 = *blake3::hash(&body).as_bytes();
                if actual != hash {
                    anyhow::bail!("corrupt chunk received from peer for {hex}");
                }
                chunk_store.put_raw(&body)?;
                chunks_fetched += 1;
                bytes_transferred += body.len();
            }
            if let Some(ProllyNode::Internal { children, .. }) = chunk_store.get(&hash) {
                for c in children {
                    if !chunk_store.has_chunk(&c.hash) {
                        queue.push(c.hash);
                    }
                }
            }
        }

        let diff = diff_roots(local_root, Some(remote_root), &chunk_store);
        let to_import = if local_root.is_some() {
            diff.added_or_updated.clone()
        } else {
            collect_all_entries(&remote_root, &chunk_store)
        };

        let mut store = SqliteStore::open(&self.db_path())?;
        let mut nodes_imported = 0usize;
        for entry in &to_import {
            store.upsert_tree_node(&TreeNode {
                scope: entry.key.scope.clone(),
                level: entry.key.level,
                start_seq: entry.key.start_seq,
                span: entry.span,
                summary: entry.summary.clone(),
                char_len: entry.summary.chars().count(),
                updated_at: entry.updated_at.clone(),
            })?;
            nodes_imported += 1;
        }
        recompute_tree_measures(&mut store)?;
        chunk_store.write_head(&remote_root)?;
        store.upsert_prolly_head("global", remote_hex, &Utc::now().to_rfc3339())?;

        Ok(json!({
            "pulled": true,
            "root_hash": remote_hex,
            "chunks_fetched": chunks_fetched,
            "bytes_transferred": bytes_transferred,
            "chunks_skipped": diff.chunks_skipped,
            "nodes_imported": nodes_imported,
        }))
    }

    // --- Phase 1: Rete-style push invariants ---

    pub fn check_invariants(
        &self,
        path: Option<&str>,
        symbols: &[String],
        scope: Option<&str>,
        max_tokens: u32,
    ) -> Result<InvariantsResult> {
        let store = SqliteStore::open(&self.db_path())?;
        let activation = compute_activation(&store)?;
        check_invariants(&store, path, symbols, scope, max_tokens, &activation)
    }

    // --- Phase 3: Weiser-style causal session slicing ---

    pub fn slice_session(
        &self,
        session_id: &str,
        target: &str,
        max_tokens: u32,
        max_hops: usize,
    ) -> Result<SessionSlice> {
        let store = SqliteStore::open(&self.db_path())?;
        let (_, _, body) = store
            .get_note_body(session_id)?
            .ok_or_else(|| anyhow::anyhow!("unknown session/note id: {session_id}"))?;
        let canon = store.load_canonicalizer()?;
        Ok(slice_session_text(
            session_id,
            &body,
            target,
            max_tokens,
            max_hops,
            &canon,
        ))
    }
}

/// Minimal zero-dependency HTTP/1.0 GET helper for localhost/LAN Prolly sync
/// (HTTP/1.0 forbids chunked transfer-encoding, so the raw body is always contiguous).
async fn http_get_bytes(base_url: &str, path: &str) -> Result<Vec<u8>> {
    let stripped = base_url
        .trim_end_matches('/')
        .strip_prefix("http://")
        .ok_or_else(|| anyhow::anyhow!("only http:// peer URLs are supported: {base_url}"))?;
    let (host_port, base_path) = match stripped.find('/') {
        Some(i) => (&stripped[..i], &stripped[i..]),
        None => (stripped, ""),
    };
    let full_path = format!("{base_path}{path}");
    let mut stream = TcpStream::connect(host_port)
        .await
        .with_context(|| format!("connecting to peer {host_port}"))?;
    let req = format!(
        "GET {full_path} HTTP/1.0\r\nHost: {host_port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await?;

    let split_pos = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| anyhow::anyhow!("malformed HTTP response from {host_port}{full_path}"))?;
    let headers = String::from_utf8_lossy(&buf[..split_pos]);
    let status_line = headers.lines().next().unwrap_or("");
    if !status_line.contains(" 200 ") {
        anyhow::bail!("HTTP error from {host_port}{full_path}: {status_line}");
    }
    Ok(buf[split_pos + 4..].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_path_range_handles_plain_from_from_count_and_windows_paths() {
        assert_eq!(parse_path_range("lessons/foo"), ("lessons/foo", None, None));
        assert_eq!(parse_path_range("lessons/foo:10"), ("lessons/foo", Some(10), None));
        assert_eq!(
            parse_path_range("lessons/foo:10:25"),
            ("lessons/foo", Some(10), Some(25))
        );
        assert_eq!(
            parse_path_range(r"C:\notes\foo.md"),
            (r"C:\notes\foo.md", None, None)
        );
        assert_eq!(
            parse_path_range(r"C:\notes\foo.md:3:5"),
            (r"C:\notes\foo.md", Some(3), Some(5))
        );
        assert_eq!(
            parse_path_range("C:/notes/foo.md:7"),
            ("C:/notes/foo.md", Some(7), None)
        );
    }

    #[test]
    fn slice_lines_clamps_bounds_and_toggles_line_numbers() {
        let body = "alpha\nbeta\ngamma\ndelta";

        let s1 = slice_lines(body, Some(0), Some(2), true);
        assert_eq!(s1.from_line, 1);
        assert_eq!(s1.to_line, 2);
        assert_eq!(s1.total_lines, 4);
        assert!(s1.truncated);
        assert_eq!(s1.body, "1: alpha\n2: beta");

        let s2 = slice_lines(body, Some(3), Some(10), false);
        assert_eq!(s2.from_line, 3);
        assert_eq!(s2.to_line, 4);
        assert_eq!(s2.total_lines, 4);
        assert!(!s2.truncated);
        assert_eq!(s2.body, "gamma\ndelta");

        let s3 = slice_lines(body, Some(99), Some(5), true);
        assert_eq!(s3.body, "");
        assert_eq!(s3.total_lines, 4);
        assert!(!s3.truncated);
        assert_eq!(s3.to_line, 0);
    }
}
