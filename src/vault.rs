use crate::invariants::{check_invariants, InvariantsResult};
use crate::model::{
    ParsedNote, RebuildStats, SearchEngine, SearchHit, SearchQuery,
};
use crate::parser::parse_markdown_file;
use crate::rank::compute_activation;
use crate::search::TantivyIndex;
use crate::slice::slice_session_text;
use crate::store::SqliteStore;
use crate::triage::{triage_lesson, TriageCandidate, TriageInput};
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordLessonOutput {
    pub id: String,
    pub path: PathBuf,
    pub possible_supersedes: Vec<TriageCandidate>,
    pub possible_conflicts: Vec<TriageCandidate>,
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

    pub fn init_layout(&self) -> Result<()> {
        fs::create_dir_all(self.root.join("raw").join("sessions"))?;
        fs::create_dir_all(self.root.join("lessons"))?;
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
        Ok(notes)
    }

    pub fn rebuild(&self) -> Result<RebuildStats> {
        self.init_layout()?;
        let notes = self.scan_notes()?;

        let mut store = SqliteStore::open(&self.db_path())?;
        let stats = store.replace_semantic_all(&notes)?;

        let tantivy = TantivyIndex::open_or_create(&self.tantivy_dir())?;
        tantivy.rebuild(&notes)?;

        self.export_obsidian_views(&store, &notes)?;
        Ok(stats)
    }

    fn export_obsidian_views(&self, store: &SqliteStore, notes: &[ParsedNote]) -> Result<()> {
        let views_dir = self.root.join("_views");
        fs::create_dir_all(&views_dir)?;

        let active_set = store.active_lesson_set()?;
        let mut active_lessons: Vec<&ParsedNote> = notes
            .iter()
            .filter(|n| n.tier == crate::model::NoteTier::Lesson && active_set.contains(&n.id))
            .collect();
        active_lessons.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));

        let mut active_md = String::from(
            "# Active Lessons (Materialized View)\n\n| Lesson | Project | Updated |\n| :--- | :--- | :--- |\n",
        );
        for n in active_lessons {
            active_md.push_str(&format!(
                "| [[{}]] — {} | {} | {} |\n",
                n.id,
                n.title.replace('|', "\\|"),
                n.project.as_deref().unwrap_or("—"),
                n.updated_at
            ));
        }
        fs::write(views_dir.join("active-lessons.md"), active_md)?;

        let mut conflict_md = String::from(
            "# Active Conflicts (Materialized View)\n\n| Lesson A | Lesson B |\n| :--- | :--- |\n",
        );
        for row in store.list_view("conflicts", None)? {
            let a = row["note_a"].as_str().unwrap_or("");
            let b = row["note_b"].as_str().unwrap_or("");
            conflict_md.push_str(&format!("| [[{a}]] | [[{b}]] |\n"));
        }
        fs::write(views_dir.join("conflicts.md"), conflict_md)?;

        let mut ungrounded_md =
            String::from("# Ungrounded Lessons (Missing Session Provenance)\n\n");
        for row in store.list_view("ungrounded", None)? {
            let id = row["id"].as_str().unwrap_or("");
            ungrounded_md.push_str(&format!("- [[{id}]]\n"));
        }
        fs::write(views_dir.join("ungrounded.md"), ungrounded_md)?;

        Ok(())
    }

    pub fn search(&self, q: &SearchQuery) -> Result<Vec<SearchHit>> {
        let store = SqliteStore::open(&self.db_path())?;
        if q.query.trim().is_empty() {
            return store.list_recent(q.tier, q.project.as_deref(), q.limit);
        }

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
                merged.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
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

    /// Fetch a note by ID, automatically recording ACT-R access. When `target`
    /// is provided on a session note, attaches a backward causal slice under `slice`.
    pub fn get_note(
        &self,
        id: &str,
        target: Option<&str>,
        max_tokens: Option<u32>,
    ) -> Result<Option<Value>> {
        let mut store = SqliteStore::open(&self.db_path())?;
        let Some(mut note) = store.get_note_full(id)? else {
            return Ok(None);
        };

        // Passive ACT-R reinforcement on every read.
        let _ = store.record_access(&[id.to_string()]);

        if let Some(t) = target.map(str::trim).filter(|s| !s.is_empty()) {
            let is_session = note.get("tier").and_then(|v| v.as_str()) == Some("session");
            if is_session {
                let body = note.get("body").and_then(|v| v.as_str()).unwrap_or("");
                let slice = slice_session_text(id, body, t, max_tokens.unwrap_or(1200), 2);
                if let Some(obj) = note.as_object_mut() {
                    obj.insert("slice".into(), serde_json::to_value(slice)?);
                }
            }
        }

        Ok(Some(note))
    }

    pub fn list_view(&self, kind: &str, project: Option<&str>) -> Result<Vec<Value>> {
        let store = SqliteStore::open(&self.db_path())?;
        store.list_view(kind, project)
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
        paths: &[String],
        symbols: &[String],
        sources: &[String],
        supersedes: &[String],
        contradicts: &[String],
        body: &str,
    ) -> Result<RecordLessonOutput> {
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
                    paths,
                    symbols,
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
}
