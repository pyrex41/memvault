use crate::datalog::{evaluate_pending_compactions, evaluate_views, MaterializedViews};
use crate::model::{
    ParsedNote, PendingCompaction, RebuildStats, SearchEngine, SearchHit, SearchQuery,
    TimelineEntry, TreeNode,
};
use crate::parser::parse_markdown_file;
use crate::rank::compute_activation;
use crate::search::TantivyIndex;
use crate::store::SqliteStore;
use crate::tree::{
    compute_session_slots, make_tree_node, recompute_tree_measures, render_timeline,
    seed_frontmatter_leaves, zoom_budget, zoom_node,
};
use anyhow::Result;
use chrono::Utc;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub struct VaultEngine {
    pub root: PathBuf,
}

impl VaultEngine {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    fn db_path(&self) -> PathBuf {
        self.root.join(".mem").join("views.db")
    }

    fn tantivy_dir(&self) -> PathBuf {
        self.root.join(".mem").join("tantivy")
    }

    pub fn init_layout(&self) -> Result<()> {
        fs::create_dir_all(self.root.join("raw").join("sessions"))?;
        fs::create_dir_all(self.root.join("lessons"))?;
        fs::create_dir_all(self.root.join("_assumptions"))?;
        fs::create_dir_all(self.root.join("_views"))?;
        fs::create_dir_all(self.root.join(crate::feedback::FEEDBACK_DIR))?;
        fs::create_dir_all(self.root.join(".mem"))?;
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
        Ok(notes)
    }

    pub fn rebuild(&self) -> Result<RebuildStats> {
        self.init_layout()?;
        let notes = self.scan_notes()?;
        let views = evaluate_views(&notes);
        let slots = compute_session_slots(&notes);

        let mut store = SqliteStore::open(&self.db_path())?;
        store.replace_semantic_all(&notes, &views)?;
        store.replace_session_slots(&slots)?;
        seed_frontmatter_leaves(&store, &notes, &slots)?;

        let existing_keys = store.existing_tree_keys()?;
        let pending = evaluate_pending_compactions(&slots, &existing_keys);
        store.replace_pending_compactions(&pending)?;

        let atms = store.refresh_atms()?;
        recompute_tree_measures(&mut store)?;

        let tantivy = TantivyIndex::open_or_create(&self.tantivy_dir())?;
        tantivy.rebuild(&notes)?;

        self.export_obsidian_views(&store, &notes, &views)?;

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
        notes: &[ParsedNote],
        views: &MaterializedViews,
    ) -> Result<()> {
        let by_id: HashMap<&str, &ParsedNote> = notes.iter().map(|n| (n.id.as_str(), n)).collect();
        let views_dir = self.root.join("_views");
        fs::create_dir_all(&views_dir)?;

        let mut active_md = String::from(
            "# Active Lessons (Materialized View)\n\n| Lesson | Project | Updated |\n| :--- | :--- | :--- |\n",
        );
        for id in &views.active_lessons {
            if let Some(n) = by_id.get(id.as_str()) {
                active_md.push_str(&format!(
                    "| [[{}]] — {} | {} | {} |\n",
                    n.id,
                    n.title.replace('|', "\\|"),
                    n.project.as_deref().unwrap_or("—"),
                    n.updated_at
                ));
            }
        }
        fs::write(views_dir.join("active-lessons.md"), active_md)?;

        let mut conflict_md = String::from(
            "# Active Conflicts (Materialized View)\n\n| Lesson A | Lesson B |\n| :--- | :--- |\n",
        );
        for (a, b) in &views.conflict_pairs {
            conflict_md.push_str(&format!("| [[{}]] | [[{}]] |\n", a, b));
        }
        fs::write(views_dir.join("conflicts.md"), conflict_md)?;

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
        let fetch_limit = (q.limit * 4).max(20);

        let candidates = match q.engine {
            SearchEngine::Tantivy => {
                let tantivy = TantivyIndex::open_or_create(&self.tantivy_dir())?;
                tantivy.search(&q.query, fetch_limit)?
            }
            SearchEngine::Fts5 => store.fts5_search(&q.query, q.tier, fetch_limit)?,
            SearchEngine::Hybrid => {
                let tantivy = TantivyIndex::open_or_create(&self.tantivy_dir())?;
                let t_hits = tantivy.search(&q.query, fetch_limit).unwrap_or_default();
                let f_hits = store
                    .fts5_search(&q.query, q.tier, fetch_limit)
                    .unwrap_or_default();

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
                merged.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                merged
            }
        };

        let activation = compute_activation(&store)?;
        store.enrich_hits(
            candidates,
            q.tier,
            q.project.as_deref(),
            q.include_superseded,
            &activation,
            q.limit,
        )
    }

    pub fn get_note(&self, id: &str) -> Result<Option<Value>> {
        let store = SqliteStore::open(&self.db_path())?;
        store.get_note_full(id)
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
            md.push_str(&format!("summary: \"{}\"\n", s.replace('"', "\\\"").replace('\n', " ")));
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
        sources: &[String],
        supersedes: &[String],
        contradicts: &[String],
        assumptions: &[String],
        body: &str,
    ) -> Result<PathBuf> {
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
        Ok(path)
    }

    /// Retract an assumption and cascade staleness through ATMS + reaching
    /// definitions. Markdown is never deleted; the assumption's status becomes
    /// `retracted` in SQLite and rebuild preserves it.
    pub fn retract_assumption(&self, assumption_id: &str, reason: &str) -> Result<Value> {
        let mut store = SqliteStore::open(&self.db_path())?;
        let before = store.live_fact_set()?;
        let Some((prev_status, valid_to)) = store.retract_assumption(assumption_id, reason)? else {
            anyhow::bail!("unknown assumption: {assumption_id}");
        };
        if prev_status == "active" {
            drop(store);
            self.rebuild()?;
        }
        let store = SqliteStore::open(&self.db_path())?;
        let after = store.live_fact_set()?;
        let mut invalidated: Vec<String> = before.difference(&after).cloned().collect();
        let mut activated: Vec<String> = after.difference(&before).cloned().collect();
        invalidated.sort();
        activated.sort();

        Ok(serde_json::json!({
            "assumption_id": assumption_id,
            "previous_status": prev_status,
            "status": "retracted",
            "valid_to": valid_to,
            "reason": reason,
            "invalidated_facts": invalidated,
            "activated_facts": activated,
            "live_facts": after.len(),
            "explain": store.explain_fact(assumption_id)?,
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
}
