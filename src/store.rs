use crate::atms::{evaluate_atms, AtmsInput, AtmsViews};
use crate::datalog::MaterializedViews;
use crate::egraph::{canonical_active_assumptions, Canonicalizer};
use crate::rank::Activation;
use crate::model::{NoteTier, ParsedNote, PendingCompaction, SearchHit, TreeNode};
use crate::tree::{bloom_add, tokens_from_chars, MeasuredNode, TreeMeasure};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct LiveLessonMeta {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub rel_path: String,
    pub body: String,
    pub scope: String,
    pub tags: Vec<String>,
    pub paths: Vec<String>,
    pub symbols: Vec<String>,
    pub assumptions: Vec<String>,
}

pub type NoteMeta = (String, String, Option<String>, String);

pub struct SqliteStore {
    conn: Connection,
}

impl SqliteStore {
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)
            .with_context(|| format!("opening SQLite DB at {}", db_path.display()))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;

            -- EDB base tables
            CREATE TABLE IF NOT EXISTS notes (
                id TEXT PRIMARY KEY,
                tier TEXT NOT NULL,
                title TEXT NOT NULL,
                project TEXT,
                summary TEXT,
                updated_at TEXT NOT NULL,
                rel_path TEXT NOT NULL,
                body TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS note_tags (
                note_id TEXT NOT NULL,
                tag TEXT NOT NULL,
                PRIMARY KEY (note_id, tag)
            );

            CREATE TABLE IF NOT EXISTS note_sources (
                lesson_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                PRIMARY KEY (lesson_id, session_id)
            );

            -- SQLite FTS5 full-text index
            CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(
                id UNINDEXED,
                title,
                body,
                tags,
                tokenize = 'porter unicode61'
            );

            -- Semantic Datalog materialized view tables
            CREATE TABLE IF NOT EXISTS mv_active_lessons (
                note_id TEXT PRIMARY KEY
            );

            CREATE TABLE IF NOT EXISTS mv_superseded_lessons (
                note_id TEXT PRIMARY KEY
            );

            CREATE TABLE IF NOT EXISTS mv_project_context (
                note_id TEXT NOT NULL,
                project TEXT NOT NULL,
                PRIMARY KEY (note_id, project)
            );

            CREATE TABLE IF NOT EXISTS mv_ungrounded_lessons (
                note_id TEXT PRIMARY KEY
            );

            CREATE TABLE IF NOT EXISTS mv_conflict_pairs (
                note_a TEXT NOT NULL,
                note_b TEXT NOT NULL,
                PRIMARY KEY (note_a, note_b)
            );

            -- UniiChat-style temporal zoom tree tables (persistent across rebuilds)
            CREATE TABLE IF NOT EXISTS session_seq (
                scope TEXT NOT NULL,
                seq INTEGER NOT NULL,
                session_id TEXT NOT NULL,
                PRIMARY KEY (scope, seq)
            );

            CREATE TABLE IF NOT EXISTS tree_nodes (
                scope TEXT NOT NULL,
                level INTEGER NOT NULL,
                start_seq INTEGER NOT NULL,
                span INTEGER NOT NULL,
                summary TEXT NOT NULL,
                char_len INTEGER NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (scope, level, start_seq)
            );

            CREATE TABLE IF NOT EXISTS mv_pending_compactions (
                scope TEXT NOT NULL,
                kind TEXT NOT NULL,
                level INTEGER NOT NULL,
                start_seq INTEGER NOT NULL,
                span INTEGER NOT NULL,
                session_id TEXT,
                PRIMARY KEY (scope, level, start_seq)
            );

            -- v0.3: Obsidian wikilink edges (for spreading activation)
            CREATE TABLE IF NOT EXISTS note_links (
                from_id TEXT NOT NULL,
                to_id TEXT NOT NULL,
                PRIMARY KEY (from_id, to_id)
            );

            -- v0.3: ATMS assumptions + justifications + reaching-definition kill edges
            CREATE TABLE IF NOT EXISTS assumptions (
                id TEXT PRIMARY KEY,
                scope TEXT NOT NULL,
                statement TEXT NOT NULL,
                status TEXT NOT NULL CHECK (status IN ('active', 'retracted')),
                valid_from INTEGER NOT NULL,
                valid_to INTEGER,
                retract_reason TEXT
            );

            CREATE TABLE IF NOT EXISTS justifications (
                fact_id TEXT NOT NULL,
                assumption_id TEXT NOT NULL,
                source_turn_id TEXT NOT NULL,
                origin TEXT NOT NULL DEFAULT 'markdown',
                PRIMARY KEY (fact_id, assumption_id, source_turn_id)
            );

            CREATE TABLE IF NOT EXISTS fact_supersedes (
                new_fact_id TEXT NOT NULL,
                old_fact_id TEXT NOT NULL,
                recorded_at INTEGER NOT NULL,
                origin TEXT NOT NULL DEFAULT 'markdown',
                PRIMARY KEY (new_fact_id, old_fact_id)
            );

            CREATE TABLE IF NOT EXISTS nogoods (
                fact_a TEXT NOT NULL,
                fact_b TEXT NOT NULL,
                origin TEXT NOT NULL DEFAULT 'markdown',
                PRIMARY KEY (fact_a, fact_b)
            );

            -- v0.3: ATMS materialized views
            CREATE TABLE IF NOT EXISTS mv_live_facts (
                fact_id TEXT NOT NULL,
                scope TEXT NOT NULL,
                PRIMARY KEY (fact_id, scope)
            );
            CREATE TABLE IF NOT EXISTS mv_killed_facts (fact_id TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS mv_unsupported_facts (fact_id TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS mv_atms_conflicts (
                scope TEXT NOT NULL,
                fact_a TEXT NOT NULL,
                fact_b TEXT NOT NULL,
                PRIMARY KEY (scope, fact_a, fact_b)
            );

            -- v0.3: ACT-R access log (append-only, tiny)
            CREATE TABLE IF NOT EXISTS access_log (
                item_id TEXT NOT NULL,
                accessed_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_access_item ON access_log(item_id, accessed_at DESC);

            -- v0.4: E-graph alias pairs for deterministic union-find canonicalization
            CREATE TABLE IF NOT EXISTS note_aliases (
                term_a TEXT NOT NULL,
                term_b TEXT NOT NULL,
                PRIMARY KEY (term_a, term_b)
            );

            -- v0.4: ATMS conflict blame materialized view
            CREATE TABLE IF NOT EXISTS mv_conflict_blame (
                scope TEXT NOT NULL,
                fact_a TEXT NOT NULL,
                fact_b TEXT NOT NULL,
                assumption_id TEXT NOT NULL,
                PRIMARY KEY (scope, fact_a, fact_b, assumption_id)
            );
            CREATE INDEX IF NOT EXISTS idx_mv_conflict_blame_a ON mv_conflict_blame(fact_a);
            CREATE INDEX IF NOT EXISTS idx_mv_conflict_blame_b ON mv_conflict_blame(fact_b);

            -- v0.4: Prolly tree root heads per scope
            CREATE TABLE IF NOT EXISTS mv_prolly_heads (
                scope TEXT PRIMARY KEY,
                root_hash TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            -- v0.4: Phase 1 Rete-style invariant triggers
            CREATE TABLE IF NOT EXISTS note_paths (
                note_id TEXT NOT NULL,
                pattern TEXT NOT NULL,
                PRIMARY KEY (note_id, pattern)
            );
            CREATE INDEX IF NOT EXISTS idx_note_paths_pattern ON note_paths(pattern);

            CREATE TABLE IF NOT EXISTS note_symbols (
                note_id TEXT NOT NULL,
                symbol TEXT NOT NULL,
                PRIMARY KEY (note_id, symbol)
            );
            CREATE INDEX IF NOT EXISTS idx_note_symbols_symbol ON note_symbols(symbol);
            "#,
        )?;

        // Add summary column to pre-v0.5 notes tables (preserving all v0.4 tables).
        let note_cols: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(notes)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !note_cols.iter().any(|c| c == "summary") {
            conn.execute("ALTER TABLE notes ADD COLUMN summary TEXT", [])?;
        }

        // Add monoid columns to pre-v0.3 databases.
        let cols: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(tree_nodes)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (col, decl) in [
            ("token_count", "INTEGER NOT NULL DEFAULT 0"),
            ("min_ts", "INTEGER NOT NULL DEFAULT 0"),
            ("max_ts", "INTEGER NOT NULL DEFAULT 0"),
            ("live_fact_count", "INTEGER NOT NULL DEFAULT 0"),
            ("tag_bloom", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            if !cols.iter().any(|c| c == col) {
                conn.execute(&format!("ALTER TABLE tree_nodes ADD COLUMN {col} {decl}"), [])?;
            }
        }
        Ok(Self { conn })
    }

    pub fn replace_semantic_all(
        &mut self,
        notes: &[ParsedNote],
        views: &MaterializedViews,
    ) -> Result<()> {
        self.replace_notes(notes, Some(views))
    }

    pub(crate) fn replace_notes(
        &mut self,
        notes: &[ParsedNote],
        initial_views: Option<&MaterializedViews>,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            r#"
            DELETE FROM notes;
            DELETE FROM note_tags;
            DELETE FROM note_sources;
            DELETE FROM notes_fts;
            DELETE FROM mv_active_lessons;
            DELETE FROM mv_superseded_lessons;
            DELETE FROM mv_project_context;
            DELETE FROM mv_ungrounded_lessons;
            DELETE FROM mv_conflict_pairs;
            DELETE FROM note_links;
            DELETE FROM note_aliases;
            DELETE FROM note_paths;
            DELETE FROM note_symbols;
            DELETE FROM justifications WHERE origin = 'markdown';
            DELETE FROM fact_supersedes WHERE origin = 'markdown';
            DELETE FROM nogoods WHERE origin = 'markdown';
            "#,
        )?;

        Self::insert_notes(&tx, notes.iter())?;
        if let Some(views) = initial_views {
            Self::insert_views(&tx, views)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn append_sessions(&mut self, notes: &[ParsedNote]) -> Result<()> {
        // A previous attempt may have committed SQLite before Tantivy failed.
        let mut missing = Vec::new();
        for note in notes {
            if let Some((tier, _, _, path)) = self.get_note_meta(&note.id)? {
                anyhow::ensure!(tier == "session" && path == note.rel_path, "duplicate note ID {}", note.id);
            } else {
                missing.push(note);
            }
        }
        let tx = self.conn.transaction()?;
        Self::insert_notes(&tx, missing)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn ordered_sessions(&self) -> Result<Vec<(String, Option<String>)>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project FROM notes WHERE tier='session' ORDER BY updated_at, id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn insert_notes<'a>(
        tx: &rusqlite::Transaction<'_>,
        notes: impl IntoIterator<Item = &'a ParsedNote>,
    ) -> Result<()> {
        {
            let mut ins_note = tx.prepare(
                "INSERT INTO notes (id, tier, title, project, summary, updated_at, rel_path, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            let mut ins_tag = tx.prepare("INSERT OR IGNORE INTO note_tags (note_id, tag) VALUES (?1, ?2)")?;
            let mut ins_src = tx.prepare("INSERT OR IGNORE INTO note_sources (lesson_id, session_id) VALUES (?1, ?2)")?;
            let mut ins_fts = tx.prepare("INSERT INTO notes_fts (id, title, body, tags) VALUES (?1, ?2, ?3, ?4)")?;
            let mut ins_link = tx.prepare("INSERT OR IGNORE INTO note_links (from_id, to_id) VALUES (?1, ?2)")?;
            let mut ins_alias = tx.prepare("INSERT OR IGNORE INTO note_aliases (term_a, term_b) VALUES (?1, ?2)")?;
            let mut ins_path = tx.prepare("INSERT OR IGNORE INTO note_paths (note_id, pattern) VALUES (?1, ?2)")?;
            let mut ins_sym = tx.prepare("INSERT OR IGNORE INTO note_symbols (note_id, symbol) VALUES (?1, ?2)")?;
            let mut ins_assumption = tx.prepare(
                "INSERT OR IGNORE INTO assumptions (id, scope, statement, status, valid_from, valid_to, retract_reason) VALUES (?1, ?2, ?3, 'active', ?4, NULL, NULL)",
            )?;
            let mut upsert_assumption = tx.prepare(
                r#"
                INSERT INTO assumptions (id, scope, statement, status, valid_from, valid_to, retract_reason)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                ON CONFLICT(id) DO UPDATE SET
                    scope = excluded.scope,
                    statement = excluded.statement,
                    status = excluded.status,
                    valid_to = excluded.valid_to,
                    retract_reason = excluded.retract_reason
                "#,
            )?;
            let mut ins_just = tx.prepare(
                "INSERT OR IGNORE INTO justifications (fact_id, assumption_id, source_turn_id, origin) VALUES (?1, ?2, ?3, 'markdown')",
            )?;
            let mut ins_super = tx.prepare(
                "INSERT OR IGNORE INTO fact_supersedes (new_fact_id, old_fact_id, recorded_at, origin) VALUES (?1, ?2, ?3, 'markdown')",
            )?;
            let mut ins_nogood = tx.prepare(
                "INSERT OR IGNORE INTO nogoods (fact_a, fact_b, origin) VALUES (?1, ?2, 'markdown')",
            )?;

            for n in notes {
                let ts = parse_ts_seconds(&n.updated_at);
                ins_note.execute(params![
                    n.id,
                    n.tier.as_str(),
                    n.title,
                    n.project,
                    n.summary,
                    n.updated_at,
                    n.rel_path,
                    n.body
                ])?;
                for t in &n.tags {
                    ins_tag.execute(params![n.id, t])?;
                }
                for s in &n.sources {
                    ins_src.execute(params![n.id, s])?;
                }
                for l in &n.wikilinks {
                    ins_link.execute(params![n.id, l])?;
                }
                for alias in &n.aliases {
                    if !alias.is_empty() && *alias != n.id {
                        ins_alias.execute(params![n.id, alias])?;
                    }
                }
                for pat in &n.paths {
                    if !pat.is_empty() {
                        ins_path.execute(params![n.id, pat])?;
                    }
                }
                for sym in &n.symbols {
                    if !sym.is_empty() {
                        ins_sym.execute(params![n.id, sym])?;
                    }
                }
                let tags_joined = n.tags.join(" ");
                ins_fts.execute(params![n.id, n.title, n.body, tags_joined])?;

                let scope = n.scope.clone().or_else(|| n.project.clone()).unwrap_or_else(|| "global".into());
                // Dedicated assumption notes (tier: assumption or _assumptions/*.md)
                // declare world-state anchors and persist retraction status in Markdown.
                if n.tier_raw.as_deref() == Some("assumption")
                    || n.rel_path.replace('\\', "/").starts_with("_assumptions/")
                {
                    let statement = n.statement.clone().unwrap_or_else(|| n.title.clone());
                    let status = n.status.as_deref().unwrap_or("active");
                    upsert_assumption.execute(params![
                        n.id,
                        scope,
                        statement,
                        status,
                        ts,
                        n.valid_to,
                        n.retract_reason
                    ])?;
                }
                for a in &n.assumptions {
                    ins_assumption.execute(params![a, scope.clone(), a.clone(), ts])?;
                    let turn = n.sources.first().cloned().unwrap_or_else(|| n.id.clone());
                    ins_just.execute(params![n.id, a, turn])?;
                }
                for old in &n.supersedes {
                    ins_super.execute(params![n.id, old, ts])?;
                }
                for other in &n.contradicts {
                    if n.id == *other {
                        continue;
                    }
                    let (a, b) = if n.id < *other { (&n.id, other) } else { (other, &n.id) };
                    ins_nogood.execute(params![a, b])?;
                }
            }
        }

        Ok(())
    }

    fn insert_views(tx: &rusqlite::Transaction<'_>, views: &MaterializedViews) -> Result<()> {
        {
            let mut ins_active = tx.prepare("INSERT INTO mv_active_lessons (note_id) VALUES (?1)")?;
            for id in &views.active_lessons {
                ins_active.execute(params![id])?;
            }
            let mut ins_sup = tx.prepare("INSERT INTO mv_superseded_lessons (note_id) VALUES (?1)")?;
            for id in &views.superseded_lessons {
                ins_sup.execute(params![id])?;
            }
            let mut ins_ctx = tx.prepare("INSERT INTO mv_project_context (note_id, project) VALUES (?1, ?2)")?;
            for (id, proj) in &views.project_context {
                ins_ctx.execute(params![id, proj])?;
            }
            let mut ins_ung = tx.prepare("INSERT INTO mv_ungrounded_lessons (note_id) VALUES (?1)")?;
            for id in &views.ungrounded_lessons {
                ins_ung.execute(params![id])?;
            }
            let mut ins_conf = tx.prepare("INSERT INTO mv_conflict_pairs (note_a, note_b) VALUES (?1, ?2)")?;
            for (a, b) in &views.conflict_pairs {
                ins_conf.execute(params![a, b])?;
            }
        }
        Ok(())
    }

    pub fn replace_session_slots(&mut self, slots: &[(String, u32, String)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM session_seq", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO session_seq (scope, seq, session_id) VALUES (?1, ?2, ?3)",
            )?;
            for (scope, seq, sid) in slots {
                stmt.execute(params![scope, *seq as i64, sid])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_tree_node(&self, node: &TreeNode) -> Result<()> {
        self.conn.execute(
            r#"
            INSERT INTO tree_nodes (scope, level, start_seq, span, summary, char_len, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(scope, level, start_seq) DO UPDATE SET
                span = excluded.span,
                summary = excluded.summary,
                char_len = excluded.char_len,
                updated_at = excluded.updated_at
            "#,
            params![
                node.scope,
                node.level as i64,
                node.start_seq as i64,
                node.span as i64,
                node.summary,
                node.char_len as i64,
                node.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn existing_tree_keys(&self) -> Result<Vec<(String, u32, u32)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT scope, level, start_seq FROM tree_nodes")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? as u32,
                r.get::<_, i64>(2)? as u32,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_session_slots(&self, scope: Option<&str>) -> Result<Vec<(String, u32, String)>> {
        let mut out = Vec::new();
        if let Some(sc) = scope {
            let mut stmt = self.conn.prepare(
                "SELECT scope, seq, session_id FROM session_seq WHERE scope = ?1 ORDER BY seq ASC",
            )?;
            let rows = stmt.query_map(params![sc], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u32,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = self
                .conn
                .prepare("SELECT scope, seq, session_id FROM session_seq ORDER BY scope, seq ASC")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u32,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn get_tree_node(&self, scope: &str, level: u32, start_seq: u32) -> Result<Option<TreeNode>> {
        let mut stmt = self.conn.prepare(
            "SELECT scope, level, start_seq, span, summary, char_len, updated_at FROM tree_nodes WHERE scope = ?1 AND level = ?2 AND start_seq = ?3",
        )?;
        let mut rows = stmt.query(params![scope, level as i64, start_seq as i64])?;
        if let Some(r) = rows.next()? {
            Ok(Some(TreeNode {
                scope: r.get(0)?,
                level: r.get::<_, i64>(1)? as u32,
                start_seq: r.get::<_, i64>(2)? as u32,
                span: r.get::<_, i64>(3)? as u32,
                summary: r.get(4)?,
                char_len: r.get::<_, i64>(5)? as usize,
                updated_at: r.get(6)?,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn list_tree_nodes_for_scope(&self, scope: &str) -> Result<Vec<TreeNode>> {
        let mut stmt = self.conn.prepare(
            "SELECT scope, level, start_seq, span, summary, char_len, updated_at FROM tree_nodes WHERE scope = ?1 ORDER BY level DESC, start_seq ASC",
        )?;
        let rows = stmt.query_map(params![scope], |r| {
            Ok(TreeNode {
                scope: r.get(0)?,
                level: r.get::<_, i64>(1)? as u32,
                start_seq: r.get::<_, i64>(2)? as u32,
                span: r.get::<_, i64>(3)? as u32,
                summary: r.get(4)?,
                char_len: r.get::<_, i64>(5)? as usize,
                updated_at: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_scopes(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT scope FROM session_seq ORDER BY scope ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn replace_pending_compactions(&mut self, pending: &[PendingCompaction]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM mv_pending_compactions", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO mv_pending_compactions (scope, kind, level, start_seq, span, session_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for p in pending {
                stmt.execute(params![
                    p.scope,
                    p.kind,
                    p.level as i64,
                    p.start_seq as i64,
                    p.span as i64,
                    p.session_id
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_pending_compactions(&self, scope: Option<&str>) -> Result<Vec<PendingCompaction>> {
        let mut out = Vec::new();
        if let Some(sc) = scope {
            let mut stmt = self.conn.prepare(
                "SELECT scope, kind, level, start_seq, span, session_id FROM mv_pending_compactions WHERE scope = ?1 ORDER BY level ASC, start_seq ASC",
            )?;
            let rows = stmt.query_map(params![sc], |r| {
                Ok(PendingCompaction {
                    scope: r.get(0)?,
                    kind: r.get(1)?,
                    level: r.get::<_, i64>(2)? as u32,
                    start_seq: r.get::<_, i64>(3)? as u32,
                    span: r.get::<_, i64>(4)? as u32,
                    session_id: r.get(5)?,
                })
            })?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT scope, kind, level, start_seq, span, session_id FROM mv_pending_compactions ORDER BY scope ASC, level ASC, start_seq ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(PendingCompaction {
                    scope: r.get(0)?,
                    kind: r.get(1)?,
                    level: r.get::<_, i64>(2)? as u32,
                    start_seq: r.get::<_, i64>(3)? as u32,
                    span: r.get::<_, i64>(4)? as u32,
                    session_id: r.get(5)?,
                })
            })?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn lessons_for_session(&self, session_id: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT lesson_id FROM note_sources WHERE session_id = ?1 ORDER BY lesson_id")?;
        let rows = stmt.query_map(params![session_id], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn active_lesson_set(&self) -> Result<HashSet<String>> {
        let mut stmt = self.conn.prepare("SELECT note_id FROM mv_active_lessons")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = HashSet::new();
        for r in rows {
            out.insert(r?);
        }
        Ok(out)
    }

    pub fn project_context_set(&self, project: &str) -> Result<HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT note_id FROM mv_project_context WHERE project = ?1")?;
        let rows = stmt.query_map(params![project], |r| r.get::<_, String>(0))?;
        let mut out = HashSet::new();
        for r in rows {
            out.insert(r?);
        }
        Ok(out)
    }

    pub fn sources_map(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut stmt = self
            .conn
            .prepare("SELECT lesson_id, session_id FROM note_sources")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for r in rows {
            let (l, s) = r?;
            map.entry(l).or_default().push(s);
        }
        Ok(map)
    }

    pub fn fts5_search(
        &self,
        query: &str,
        tier: Option<NoteTier>,
        limit: usize,
    ) -> Result<Vec<(String, f32, String)>> {
        self.fts5_candidates(query, tier, limit)?
            .into_iter()
            .map(|(id, score, row)| {
                let snippet = self.fts5_snippet(query, row, &id)?;
                Ok((id, score, snippet))
            })
            .collect()
    }

    pub(crate) fn fts5_candidates(
        &self,
        query: &str,
        tier: Option<NoteTier>,
        limit: usize,
    ) -> Result<Vec<(String, f32, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT f.id, -f.rank, f.rowid
             FROM notes_fts f
             JOIN notes n ON n.id = f.id
             WHERE notes_fts MATCH ?1 AND (?2 IS NULL OR n.tier = ?2)
             ORDER BY f.rank, f.id
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![query, tier.map(|t| t.as_str()), limit as i64], |r| {
            Ok((r.get(0)?, r.get::<_, f64>(1)? as f32, r.get(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn fts5_snippet(&self, query: &str, row: i64, id: &str) -> Result<String> {
        // FTS5 snippet scores overlapping windows for every occurrence.
        // For long logs, take context around the first native FTS match instead.
        let mut stmt = self.conn.prepare_cached(
            "SELECT CASE WHEN length(CAST(body AS BLOB)) > 16384
                THEN highlight(notes_fts, 2, char(30), char(31))
                ELSE snippet(notes_fts, 2, '[', ']', '...', 24) END,
                length(CAST(body AS BLOB)) > 16384
             FROM notes_fts WHERE notes_fts MATCH ?1 AND rowid = ?2 AND id = ?3",
        )?;
        let (text, long): (String, bool) =
            stmt.query_row(params![query, row, id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if !long {
            return Ok(text);
        }
        let at = text.find('\x1e').unwrap_or(0);
        let start = text[..at].char_indices().rev().nth(79).map_or(0, |(i, _)| i);
        let end = text[start..].char_indices().nth(256).map_or(text.len(), |(i, _)| start + i);
        let excerpt = text[start..end].replace('\x1e', "[").replace('\x1f', "]");
        Ok(format!("{}{}{}", if start > 0 { "..." } else { "" }, excerpt,
            if end < text.len() { "..." } else { "" }))
    }

    /// Return recent session notes (using summary or body prefix) and live lessons
    /// ordered by `updated_at DESC, id ASC`.
    pub fn list_recent(
        &self,
        tier_filter: Option<NoteTier>,
        project: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let active_set = self.active_lesson_set()?;
        let live_set = self.live_fact_set()?;
        let project_set = match project {
            Some(p) => Some(self.project_context_set(p)?),
            None => None,
        };
        let sources_map = self.sources_map()?;

        let mut stmt = self.conn.prepare(
            r#"
            SELECT n.id, n.tier, n.title, n.project, n.rel_path, n.summary, n.body, n.updated_at
            FROM notes n
            WHERE n.tier = 'session'
               OR (n.tier = 'lesson' AND n.id IN (SELECT fact_id FROM mv_live_facts))
            ORDER BY n.updated_at DESC, n.id ASC
            "#,
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
            ))
        })?;

        let mut out = Vec::new();
        for r in rows {
            let (id, tier, title, proj, rel_path, summary, body, _updated_at) = r?;
            if let Some(tf) = tier_filter {
                if tier != tf.as_str() {
                    continue;
                }
            }
            if let Some(p) = project {
                if tier == "lesson" {
                    if let Some(ref pset) = project_set {
                        if !pset.contains(&id) {
                            continue;
                        }
                    }
                } else if proj.as_deref() != Some(p) {
                    continue;
                }
            }
            let snippet = summary
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    let s: String = body.chars().take(180).collect();
                    s.replace('\n', " ")
                });
            let is_active = if tier == "lesson" {
                active_set.contains(&id)
            } else {
                true
            };
            let is_live = if tier == "lesson" {
                live_set.contains(&id)
            } else {
                true
            };
            out.push(SearchHit {
                id: id.clone(),
                tier,
                title,
                project: proj,
                rel_path,
                score: 0.0,
                lexical_score: 0.0,
                activation: 0.0,
                active: is_active,
                live: is_live,
                sources: sources_map.get(&id).cloned().unwrap_or_default(),
                snippet,
                context: None,
            });
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    pub fn get_note_meta(&self, id: &str) -> Result<Option<NoteMeta>> {
        let mut stmt = self
            .conn
            .prepare("SELECT tier, title, project, rel_path FROM notes WHERE id = ?1")?;
        let mut rows = stmt.query(params![id])?;
        if let Some(r) = rows.next()? {
            Ok(Some((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        } else {
            Ok(None)
        }
    }

    pub fn get_note_body(&self, id: &str) -> Result<Option<(String, String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT title, rel_path, body FROM notes WHERE id = ?1")?;
        let mut rows = stmt.query(params![id])?;
        if let Some(r) = rows.next()? {
            Ok(Some((r.get(0)?, r.get(1)?, r.get(2)?)))
        } else {
            Ok(None)
        }
    }

    pub fn get_note_full(&self, id: &str) -> Result<Option<serde_json::Value>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, tier, title, project, summary, updated_at, rel_path, body FROM notes WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(r) = rows.next()? {
            let sources = self.sources_map()?.remove(id).unwrap_or_default();
            let active = self.active_lesson_set()?.contains(id);
            let tier: String = r.get(1)?;
            let live = if tier == "lesson" {
                self.live_fact_set()?.contains(id)
            } else {
                true
            };
            let tags = self.list_note_tags(id)?;
            let paths = self.list_note_paths(id)?;
            let symbols = self.list_note_symbols(id)?;
            Ok(Some(serde_json::json!({
                "id": r.get::<_, String>(0)?,
                "tier": tier,
                "title": r.get::<_, String>(2)?,
                "project": r.get::<_, Option<String>>(3)?,
                "summary": r.get::<_, Option<String>>(4)?,
                "updated_at": r.get::<_, String>(5)?,
                "rel_path": r.get::<_, String>(6)?,
                "active": active,
                "live": live,
                "sources": sources,
                "tags": tags,
                "paths": paths,
                "symbols": symbols,
                "body": r.get::<_, String>(7)?,
            })))
        } else {
            Ok(None)
        }
    }

    pub fn enrich_hits(
        &self,
        candidates: Vec<(String, f32, String)>,
        tier_filter: Option<NoteTier>,
        project_filter: Option<&str>,
        include_superseded: bool,
        activation: &Activation,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let active_set = self.active_lesson_set()?;
        let live_set = self.live_fact_set()?;
        let project_set = match project_filter {
            Some(p) => Some(self.project_context_set(p)?),
            None => None,
        };
        let sources_map = self.sources_map()?;

        let mut hits = Vec::new();
        for (id, lexical_score, snippet) in candidates {
            let Some((tier, title, project, rel_path)) = self.get_note_meta(&id)? else {
                continue;
            };
            if let Some(tf) = tier_filter {
                if tier != tf.as_str() {
                    continue;
                }
            }
            let is_active = if tier == "lesson" {
                active_set.contains(&id)
            } else {
                true
            };
            let is_live = if tier == "lesson" {
                live_set.contains(&id)
            } else {
                true
            };
            if tier == "lesson" && !include_superseded && !is_live {
                continue;
            }
            if let Some(proj) = project_filter {
                if tier == "lesson" {
                    let in_ctx = project_set.as_ref().is_some_and(|pset| pset.contains(&id));
                    let direct_match = include_superseded && project.as_deref() == Some(proj);
                    if !in_ctx && !direct_match {
                        continue;
                    }
                } else if project.as_deref() != Some(proj) {
                    continue;
                }
            }
            let boost = activation.boost(&id);
            let tier_boost = if tier == "lesson" { 1.05 } else { 1.0 };
            let score = lexical_score * (1.0 + boost as f32) * tier_boost;
            hits.push(SearchHit {
                id: id.clone(),
                tier,
                title,
                project,
                rel_path,
                score,
                lexical_score,
                activation: boost as f32,
                active: is_active,
                live: is_live,
                sources: sources_map.get(&id).cloned().unwrap_or_default(),
                snippet,
                context: None,
            });
        }
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.id.cmp(&b.id))
        });
        hits.truncate(limit);
        Ok(hits)
    }

    pub fn list_view(&self, kind: &str, project: Option<&str>) -> Result<Vec<serde_json::Value>> {
        match kind {
            "assumptions" => {
                let mut stmt = self.conn.prepare(
                    "SELECT id, scope, statement, status, valid_from, valid_to, retract_reason FROM assumptions ORDER BY status, id",
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "scope": r.get::<_, String>(1)?,
                        "statement": r.get::<_, String>(2)?,
                        "status": r.get::<_, String>(3)?,
                        "valid_from": r.get::<_, i64>(4)?,
                        "valid_to": r.get::<_, Option<i64>>(5)?,
                        "retract_reason": r.get::<_, Option<String>>(6)?,
                    }))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            "live" => {
                let rows = self.query_strings("SELECT fact_id FROM mv_live_facts ORDER BY fact_id")?;
                Ok(rows
                    .into_iter()
                    .map(|id| serde_json::json!({ "id": id }))
                    .collect())
            }
            "active" => {
                let mut stmt = self.conn.prepare(
                    r#"
                    SELECT n.id, n.title, n.project, n.rel_path, n.updated_at
                    FROM mv_active_lessons m
                    JOIN notes n ON n.id = m.note_id
                    ORDER BY n.updated_at DESC, n.id
                    "#,
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "title": r.get::<_, String>(1)?,
                        "project": r.get::<_, Option<String>>(2)?,
                        "rel_path": r.get::<_, String>(3)?,
                        "updated_at": r.get::<_, String>(4)?,
                    }))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            "superseded" => {
                let mut stmt = self.conn.prepare(
                    r#"
                    SELECT n.id, n.title, n.project, n.rel_path
                    FROM mv_superseded_lessons m
                    JOIN notes n ON n.id = m.note_id
                    ORDER BY n.id
                    "#,
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "title": r.get::<_, String>(1)?,
                        "project": r.get::<_, Option<String>>(2)?,
                        "rel_path": r.get::<_, String>(3)?,
                    }))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            "ungrounded" => {
                let mut stmt = self.conn.prepare(
                    r#"
                    SELECT n.id, n.title, n.project, n.rel_path
                    FROM mv_ungrounded_lessons m
                    JOIN notes n ON n.id = m.note_id
                    ORDER BY n.id
                    "#,
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "title": r.get::<_, String>(1)?,
                        "project": r.get::<_, Option<String>>(2)?,
                        "rel_path": r.get::<_, String>(3)?,
                    }))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            "conflicts" => {
                let mut stmt = self.conn.prepare(
                    r#"
                    SELECT c.scope, c.fact_a, c.fact_b,
                           COALESCE(GROUP_CONCAT(b.assumption_id, ','), '') AS blamed
                    FROM mv_atms_conflicts c
                    LEFT JOIN mv_conflict_blame b
                      ON b.scope = c.scope AND b.fact_a = c.fact_a AND b.fact_b = c.fact_b
                    GROUP BY c.scope, c.fact_a, c.fact_b
                    ORDER BY c.scope, c.fact_a, c.fact_b
                    "#,
                )?;
                let rows = stmt.query_map([], |r| {
                    let blamed_raw: String = r.get(3)?;
                    let mut blamed: Vec<String> = blamed_raw
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                        .collect();
                    blamed.sort();
                    blamed.dedup();
                    Ok(serde_json::json!({
                        "scope": r.get::<_, String>(0)?,
                        "note_a": r.get::<_, String>(1)?,
                        "note_b": r.get::<_, String>(2)?,
                        "blamed_assumptions": blamed,
                    }))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            "project" => {
                let proj = project.unwrap_or("");
                let mut stmt = self.conn.prepare(
                    r#"
                    SELECT n.id, n.title, n.project, n.rel_path
                    FROM mv_project_context m
                    JOIN notes n ON n.id = m.note_id
                    WHERE m.project = ?1
                    ORDER BY n.id
                    "#,
                )?;
                let rows = stmt.query_map(params![proj], |r| {
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "title": r.get::<_, String>(1)?,
                        "project": r.get::<_, Option<String>>(2)?,
                        "rel_path": r.get::<_, String>(3)?,
                    }))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            _ => anyhow::bail!("unknown view kind: {kind} (expected active|superseded|ungrounded|conflicts|project|assumptions|live)"),
        }
    }

    // --- v0.3: ATMS / reaching definitions ---

    pub fn load_canonicalizer(&self) -> Result<Canonicalizer> {
        let mut stmt = self
            .conn
            .prepare("SELECT term_a, term_b FROM note_aliases ORDER BY term_a, term_b")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let pairs: Vec<(String, String)> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Canonicalizer::from_pairs(pairs))
    }

    pub fn load_atms_input(&self) -> Result<AtmsInput> {
        let canon = self.load_canonicalizer()?;
        let mut facts = Vec::new();
        {
            let mut stmt = self.conn.prepare("SELECT id, project, updated_at FROM notes")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    parse_ts_seconds(&r.get::<_, String>(2)?),
                ))
            })?;
            for r in rows {
                let (id, project, ts) = r?;
                facts.push((id, project.unwrap_or_else(|| "global".into()), ts));
            }
        }
        let all_assumptions = {
            let mut stmt = self
                .conn
                .prepare("SELECT id, status FROM assumptions ORDER BY id")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let active_assumptions = canonical_active_assumptions(&all_assumptions, &canon);
        let justifications = {
            let mut stmt = self.conn.prepare(
                "SELECT fact_id, assumption_id, source_turn_id FROM justifications ORDER BY fact_id, assumption_id, source_turn_id",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    canon.canonical(&r.get::<_, String>(1)?),
                    r.get::<_, String>(2)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let supersedes = {
            let mut stmt = self
                .conn
                .prepare("SELECT new_fact_id, old_fact_id FROM fact_supersedes ORDER BY new_fact_id, old_fact_id")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let nogoods = {
            let mut stmt = self
                .conn
                .prepare("SELECT fact_a, fact_b FROM nogoods ORDER BY fact_a, fact_b")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        Ok(AtmsInput {
            facts,
            active_assumptions,
            justifications,
            supersedes,
            nogoods,
        })
    }

    pub fn refresh_atms(&mut self) -> Result<AtmsViews> {
        Ok(self.refresh_current()?.0)
    }

    pub fn replace_atms_views(&mut self, views: &AtmsViews) -> Result<()> {
        self.persist_current_views(views)?;
        Ok(())
    }

    pub(crate) fn refresh_current(&mut self) -> Result<(AtmsViews, MaterializedViews)> {
        let atms = evaluate_atms(&self.load_atms_input()?);
        let views = self.persist_current_views(&atms)?;
        Ok((atms, views))
    }

    fn persist_current_views(&mut self, views: &AtmsViews) -> Result<MaterializedViews> {
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            r#"
            DELETE FROM mv_live_facts;
            DELETE FROM mv_killed_facts;
            DELETE FROM mv_unsupported_facts;
            DELETE FROM mv_atms_conflicts;
            DELETE FROM mv_conflict_blame;
            "#,
        )?;
        {
            let mut s = tx.prepare("INSERT INTO mv_live_facts (fact_id, scope) VALUES (?1, ?2)")?;
            for (f, scope) in &views.live_facts {
                s.execute(params![f, scope])?;
            }
            let mut s = tx.prepare("INSERT INTO mv_killed_facts (fact_id) VALUES (?1)")?;
            for f in &views.killed_facts {
                s.execute(params![f])?;
            }
            let mut s = tx.prepare("INSERT INTO mv_unsupported_facts (fact_id) VALUES (?1)")?;
            for f in &views.unsupported_facts {
                s.execute(params![f])?;
            }
            let mut s = tx.prepare(
                "INSERT INTO mv_atms_conflicts (scope, fact_a, fact_b) VALUES (?1, ?2, ?3)",
            )?;
            for (scope, a, b) in &views.conflicts {
                s.execute(params![scope, a, b])?;
            }
            let mut s = tx.prepare(
                "INSERT OR IGNORE INTO mv_conflict_blame (scope, fact_a, fact_b, assumption_id) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (scope, a, b, assumption_id) in &views.conflict_blame {
                s.execute(params![scope, a, b, assumption_id])?;
            }
        }
        // Recompute graph reachability from live lessons. A withdrawn bridge
        // must not continue to propagate its project to linked lessons.
        let pairs = |sql: &str| -> rusqlite::Result<Vec<(String, String)>> {
            let mut stmt = tx.prepare(sql)?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect()
        };
        let mut graph = crate::datalog::MemoryDatalog::default();
        for (id, tier) in pairs(
            "SELECT id, tier FROM notes WHERE tier='session'
             OR (tier='lesson' AND id IN (SELECT fact_id FROM mv_live_facts))",
        )? {
            if tier == "session" {
                graph.session.push((id,));
            } else {
                graph.lesson.push((id,));
            }
        }
        graph.project_rel = pairs("SELECT id, project FROM notes WHERE project IS NOT NULL")?;
        graph.links = pairs("SELECT from_id, to_id FROM note_links")?;
        graph.derived_from = pairs("SELECT lesson_id, session_id FROM note_sources")?;
        graph.contradicts = pairs("SELECT fact_a, fact_b FROM nogoods")?;
        let mut current = crate::datalog::materialize(graph);
        current.superseded_lessons.clone_from(&views.killed_facts);
        tx.execute_batch(
            "DELETE FROM mv_active_lessons;
             DELETE FROM mv_superseded_lessons;
             DELETE FROM mv_project_context;
             DELETE FROM mv_ungrounded_lessons;
             DELETE FROM mv_conflict_pairs;",
        )?;
        Self::insert_views(&tx, &current)?;
        tx.commit()?;
        Ok(current)
    }

    pub fn add_nogood(&self, fact_x: &str, fact_y: &str) -> Result<()> {
        if fact_x == fact_y {
            anyhow::bail!("fact cannot conflict with itself ({fact_x})");
        }
        let (a, b) = if fact_x < fact_y {
            (fact_x, fact_y)
        } else {
            (fact_y, fact_x)
        };
        self.conn.execute(
            "INSERT OR IGNORE INTO nogoods (fact_a, fact_b, origin) VALUES (?1, ?2, 'manual')",
            params![a, b],
        )?;
        Ok(())
    }

    pub fn list_atms_conflicts(&self) -> Result<Vec<(String, String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT scope, fact_a, fact_b FROM mv_atms_conflicts ORDER BY scope, fact_a, fact_b")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn live_fact_set(&self) -> Result<HashSet<String>> {
        Ok(self.query_strings("SELECT fact_id FROM mv_live_facts")?.into_iter().collect())
    }

    pub fn justifications_map(&self) -> Result<Vec<(String, String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT fact_id, assumption_id, source_turn_id FROM justifications ORDER BY fact_id, assumption_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn links_map(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut stmt = self.conn.prepare("SELECT from_id, to_id FROM note_links")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for r in rows {
            let (a, b) = r?;
            map.entry(a).or_default().push(b);
        }
        Ok(map)
    }

    pub fn get_assumption_meta(&self, id: &str) -> Result<Option<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT scope, statement FROM assumptions WHERE id = ?1")?;
        let mut rows = stmt.query(params![id])?;
        let Some(r) = rows.next()? else { return Ok(None) };
        Ok(Some((r.get(0)?, r.get(1)?)))
    }

    /// Flip an assumption (and any aliases in its e-class) to retracted.
    /// Returns `(previous_status, valid_to)` or `None` when the assumption does not exist.
    pub fn retract_assumption(&mut self, id: &str, reason: &str) -> Result<Option<(String, i64)>> {
        let now = Utc::now().timestamp();
        let mut stmt = self
            .conn
            .prepare("SELECT status, valid_to FROM assumptions WHERE id = ?1")?;
        let mut rows = stmt.query(params![id])?;
        let Some(r) = rows.next()? else { return Ok(None) };
        let prev_status: String = r.get(0)?;
        let prev_valid_to: Option<i64> = r.get(1)?;
        drop(rows);
        drop(stmt);
        if prev_status == "retracted" {
            return Ok(Some((prev_status, prev_valid_to.unwrap_or(now))));
        }
        let canon = self.load_canonicalizer()?;
        let members = canon.members(id);
        let mut upd = self.conn.prepare(
            "UPDATE assumptions SET status = 'retracted', valid_to = ?2, retract_reason = ?3 WHERE id = ?1",
        )?;
        for m in members {
            upd.execute(params![m, now, reason])?;
        }
        Ok(Some(("active".into(), now)))
    }

    pub fn explain_fact(&self, fact_id: &str) -> Result<Value> {
        let note = self.get_note_meta(fact_id)?;
        let live = self.live_fact_set()?.contains(fact_id);
        let killed: HashSet<String> = self
            .query_strings("SELECT fact_id FROM mv_killed_facts")?
            .into_iter()
            .collect();
        let unsupported: HashSet<String> = self
            .query_strings("SELECT fact_id FROM mv_unsupported_facts")?
            .into_iter()
            .collect();
        let killed = killed.contains(fact_id);
        let unsupported = unsupported.contains(fact_id);

        let mut assumptions = Vec::new();
        let mut source_turns = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                r#"
                SELECT j.assumption_id, j.source_turn_id, a.scope, a.statement, a.status,
                       a.valid_from, a.valid_to, a.retract_reason
                FROM justifications j
                LEFT JOIN assumptions a ON a.id = j.assumption_id
                WHERE j.fact_id = ?1
                ORDER BY j.assumption_id, j.source_turn_id
                "#,
            )?;
            let rows = stmt.query_map(params![fact_id], |r| {
                Ok(serde_json::json!({
                    "assumption_id": r.get::<_, String>(0)?,
                    "source_turn_id": r.get::<_, String>(1)?,
                    "scope": r.get::<_, Option<String>>(2)?,
                    "statement": r.get::<_, Option<String>>(3)?,
                    "status": r.get::<_, Option<String>>(4)?,
                    "valid_from": r.get::<_, Option<i64>>(5)?,
                    "valid_to": r.get::<_, Option<i64>>(6)?,
                    "retract_reason": r.get::<_, Option<String>>(7)?,
                }))
            })?;
            for r in rows {
                let row = r?;
                if let Some(turn) = row.get("source_turn_id").and_then(|v| v.as_str()) {
                    source_turns.push(turn.to_string());
                }
                assumptions.push(row);
            }
        }
        source_turns.sort();
        source_turns.dedup();

        let kills: Vec<String> = self.query_strings_with(
            "SELECT old_fact_id FROM fact_supersedes WHERE new_fact_id = ?1 ORDER BY old_fact_id",
            fact_id,
        )?;
        let killed_by: Vec<String> = self.query_strings_with(
            "SELECT new_fact_id FROM fact_supersedes WHERE old_fact_id = ?1 ORDER BY new_fact_id",
            fact_id,
        )?;
        let nogoods: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT CASE WHEN fact_a = ?1 THEN fact_b ELSE fact_a END FROM nogoods WHERE fact_a = ?1 OR fact_b = ?1 ORDER BY 1",
            )?;
            let rows = stmt.query_map(params![fact_id], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let conflicts: Vec<Value> = {
            let mut stmt = self.conn.prepare(
                "SELECT scope, fact_a, fact_b FROM mv_atms_conflicts WHERE fact_a = ?1 OR fact_b = ?1 ORDER BY scope, fact_a, fact_b",
            )?;
            let rows = stmt.query_map(params![fact_id], |r| {
                Ok(serde_json::json!({
                    "scope": r.get::<_, String>(0)?,
                    "fact_a": r.get::<_, String>(1)?,
                    "fact_b": r.get::<_, String>(2)?,
                }))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let conflict_blame: Vec<Value> = {
            let mut stmt = self.conn.prepare(
                r#"
                SELECT scope,
                       CASE WHEN fact_a = ?1 THEN fact_b ELSE fact_a END AS other_fact,
                       assumption_id
                FROM mv_conflict_blame
                WHERE fact_a = ?1 OR fact_b = ?1
                ORDER BY scope, other_fact, assumption_id
                "#,
            )?;
            let rows = stmt.query_map(params![fact_id], |r| {
                Ok(serde_json::json!({
                    "scope": r.get::<_, String>(0)?,
                    "other_fact": r.get::<_, String>(1)?,
                    "assumption_id": r.get::<_, String>(2)?,
                }))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        Ok(serde_json::json!({
            "fact_id": fact_id,
            "note": note.map(|(tier, title, project, rel_path)| serde_json::json!({
                "tier": tier, "title": title, "project": project, "rel_path": rel_path
            })),
            "live": live,
            "killed": killed,
            "unsupported": unsupported,
            "assumptions": assumptions,
            "source_turn_ids": source_turns,
            "supersedes": kills,
            "killed_by": killed_by,
            "nogoods": nogoods,
            "conflicts": conflicts,
            "conflict_blame": conflict_blame,
        }))
    }

    // --- v0.3: monoidal tree measure ---

    pub fn update_tree_measure(
        &self,
        scope: &str,
        level: u32,
        start_seq: u32,
        m: &TreeMeasure,
    ) -> Result<()> {
        self.conn.execute(
            r#"
            UPDATE tree_nodes
            SET token_count = ?4, min_ts = ?5, max_ts = ?6, live_fact_count = ?7, tag_bloom = ?8
            WHERE scope = ?1 AND level = ?2 AND start_seq = ?3
            "#,
            params![
                scope,
                level as i64,
                start_seq as i64,
                m.token_count as i64,
                m.min_ts,
                m.max_ts,
                m.live_fact_count as i64,
                m.tag_bloom as i64
            ],
        )?;
        Ok(())
    }

    pub fn load_measured_nodes(&self, scope: &str) -> Result<Vec<MeasuredNode>> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT scope, level, start_seq, span, summary, char_len, updated_at,
                   token_count, min_ts, max_ts, live_fact_count, tag_bloom
            FROM tree_nodes WHERE scope = ?1 ORDER BY level DESC, start_seq ASC
            "#,
        )?;
        let rows = stmt.query_map(params![scope], |r| {
            Ok(MeasuredNode {
                node: TreeNode {
                    scope: r.get(0)?,
                    level: r.get::<_, i64>(1)? as u32,
                    start_seq: r.get::<_, i64>(2)? as u32,
                    span: r.get::<_, i64>(3)? as u32,
                    summary: r.get(4)?,
                    char_len: r.get::<_, i64>(5)? as usize,
                    updated_at: r.get(6)?,
                },
                measure: TreeMeasure {
                    token_count: r.get::<_, i64>(7)? as u32,
                    min_ts: r.get::<_, i64>(8)?,
                    max_ts: r.get::<_, i64>(9)?,
                    live_fact_count: r.get::<_, i64>(10)? as u32,
                    tag_bloom: r.get::<_, i64>(11)? as u64,
                },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Monoid measure of one session leaf: timestamp range, tag/path Bloom, and
    /// live ATMS facts whose justification or source lineage touches this turn.
    pub fn session_measure(&self, session_id: &str) -> Result<TreeMeasure> {
        let live = self.live_fact_set()?;
        let canon = self.load_canonicalizer()?;
        self.session_measure_with_live(session_id, &live, &canon)
    }

    pub fn session_measure_with_live(
        &self,
        session_id: &str,
        live: &HashSet<String>,
        canon: &Canonicalizer,
    ) -> Result<TreeMeasure> {
        let mut m = TreeMeasure::default();
        let mut stmt = self
            .conn
            .prepare("SELECT updated_at, rel_path FROM notes WHERE id = ?1")?;
        let mut rows = stmt.query(params![session_id])?;
        if let Some(r) = rows.next()? {
            let ts = parse_ts_seconds(&r.get::<_, String>(0)?);
            m.min_ts = ts;
            m.max_ts = ts;
            bloom_add(&mut m.tag_bloom, &r.get::<_, String>(1)?);
        }
        drop(rows);
        drop(stmt);

        for tag in self.query_strings_with(
            "SELECT tag FROM note_tags WHERE note_id = ?1 ORDER BY tag",
            session_id,
        )? {
            bloom_add(&mut m.tag_bloom, &canon.canonical(&tag));
        }
        let mut facts = HashSet::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT fact_id FROM justifications WHERE source_turn_id = ?1",
            )?;
            let rows = stmt.query_map(params![session_id], |r| r.get::<_, String>(0))?;
            for r in rows {
                let f = r?;
                if live.contains(&f) {
                    facts.insert(f);
                }
            }
        }
        for lesson in self.lessons_for_session(session_id)? {
            if live.contains(&lesson) {
                facts.insert(lesson.clone());
                for tag in self.query_strings_with(
                    "SELECT tag FROM note_tags WHERE note_id = ?1 ORDER BY tag",
                    &lesson,
                )? {
                    bloom_add(&mut m.tag_bloom, &canon.canonical(&tag));
                }
                if let Some((_, _, _, rel_path)) = self.get_note_meta(&lesson)? {
                    bloom_add(&mut m.tag_bloom, &rel_path);
                }
            }
        }
        m.live_fact_count = facts.len() as u32;
        m.token_count = tokens_from_chars(0);
        Ok(m)
    }

    // --- v0.3: ACT-R access log ---

    pub fn record_access(&mut self, item_ids: &[String]) -> Result<usize> {
        let now = Utc::now().timestamp();
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare("INSERT INTO access_log (item_id, accessed_at) VALUES (?1, ?2)")?;
            for id in item_ids {
                if !id.trim().is_empty() {
                    stmt.execute(params![id.trim(), now])?;
                }
            }
        }
        tx.commit()?;
        Ok(item_ids.iter().filter(|s| !s.trim().is_empty()).count())
    }

    pub fn all_access_log(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT item_id, accessed_at FROM access_log ORDER BY item_id, accessed_at ASC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn list_all_measured_nodes(&self) -> Result<Vec<MeasuredNode>> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT scope, level, start_seq, span, summary, char_len, updated_at,
                   token_count, min_ts, max_ts, live_fact_count, tag_bloom
            FROM tree_nodes
            ORDER BY scope ASC, level ASC, start_seq ASC
            "#,
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(MeasuredNode {
                node: TreeNode {
                    scope: r.get(0)?,
                    level: r.get::<_, i64>(1)? as u32,
                    start_seq: r.get::<_, i64>(2)? as u32,
                    span: r.get::<_, i64>(3)? as u32,
                    summary: r.get(4)?,
                    char_len: r.get::<_, i64>(5)? as usize,
                    updated_at: r.get(6)?,
                },
                measure: TreeMeasure {
                    token_count: r.get::<_, i64>(7)? as u32,
                    min_ts: r.get::<_, i64>(8)?,
                    max_ts: r.get::<_, i64>(9)?,
                    live_fact_count: r.get::<_, i64>(10)? as u32,
                    tag_bloom: r.get::<_, i64>(11)? as u64,
                },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn upsert_prolly_head(&self, scope: &str, root_hash: &str, updated_at: &str) -> Result<()> {
        self.conn.execute(
            r#"
            INSERT INTO mv_prolly_heads (scope, root_hash, updated_at)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(scope) DO UPDATE SET
                root_hash = excluded.root_hash,
                updated_at = excluded.updated_at
            "#,
            params![scope, root_hash, updated_at],
        )?;
        Ok(())
    }

    pub fn get_prolly_head(&self, scope: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT root_hash FROM mv_prolly_heads WHERE scope = ?1")?;
        let mut rows = stmt.query(params![scope])?;
        if let Some(r) = rows.next()? {
            Ok(Some(r.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn list_conflict_blame_map(&self) -> Result<HashMap<(String, String, String), Vec<String>>> {
        let mut stmt = self.conn.prepare(
            "SELECT scope, fact_a, fact_b, assumption_id FROM mv_conflict_blame ORDER BY scope, fact_a, fact_b, assumption_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut map: HashMap<(String, String, String), Vec<String>> = HashMap::new();
        for r in rows {
            let (scope, a, b, assum) = r?;
            map.entry((scope, a, b)).or_default().push(assum);
        }
        Ok(map)
    }

    pub fn list_note_tags(&self, note_id: &str) -> Result<Vec<String>> {
        self.query_strings_with(
            "SELECT tag FROM note_tags WHERE note_id = ?1 ORDER BY tag",
            note_id,
        )
    }

    pub fn list_note_paths(&self, note_id: &str) -> Result<Vec<String>> {
        self.query_strings_with(
            "SELECT pattern FROM note_paths WHERE note_id = ?1 ORDER BY pattern",
            note_id,
        )
    }

    pub fn list_note_symbols(&self, note_id: &str) -> Result<Vec<String>> {
        self.query_strings_with(
            "SELECT symbol FROM note_symbols WHERE note_id = ?1 ORDER BY symbol",
            note_id,
        )
    }

    pub fn list_note_assumptions(&self, note_id: &str) -> Result<Vec<String>> {
        self.query_strings_with(
            "SELECT DISTINCT assumption_id FROM justifications WHERE fact_id = ?1 ORDER BY assumption_id",
            note_id,
        )
    }

    /// Fetch all ATMS-live lessons along with their scope, tags, paths, symbols, and assumptions.
    pub fn list_live_lessons_meta(&self) -> Result<Vec<LiveLessonMeta>> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT n.id, n.title, n.project, n.rel_path, n.body, m.scope
            FROM mv_live_facts m
            JOIN notes n ON n.id = m.fact_id
            WHERE n.tier = 'lesson'
            ORDER BY n.id
            "#,
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (id, title, project, rel_path, body, scope) = r?;
            let tags = self.list_note_tags(&id)?;
            let paths = self.list_note_paths(&id)?;
            let symbols = self.list_note_symbols(&id)?;
            let assumptions = self.list_note_assumptions(&id)?;
            out.push(LiveLessonMeta {
                id,
                title,
                project,
                rel_path,
                body,
                scope,
                tags,
                paths,
                symbols,
                assumptions,
            });
        }
        Ok(out)
    }

    fn query_strings(&self, sql: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn query_strings_with(&self, sql: &str, arg: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![arg], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

fn parse_ts_seconds(s: &str) -> i64 {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.timestamp())
        .unwrap_or_else(|_| Utc::now().timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datalog::evaluate_views;
    use std::path::PathBuf;

    #[test]
    fn session_measure_counts_live_derived_lessons() {
        let mut store = SqliteStore::open(Path::new(":memory:")).unwrap();
        let session = ParsedNote {
            id: "2026-12-25-sqlite-wal".into(),
            tier: NoteTier::Session,
            title: "SQLite WAL session".into(),
            project: Some("memvault".into()),
            summary: None,
            tags: vec!["sqlite".into()],
            sources: vec![],
            supersedes: vec![],
            contradicts: vec![],
            assumptions: vec![],
            aliases: vec![],
            paths: vec![],
            symbols: vec![],
            scope: Some("memvault".into()),
            statement: None,
            status: None,
            valid_to: None,
            retract_reason: None,
            tier_raw: None,
            wikilinks: vec![],
            updated_at: "2026-12-25T12:00:00Z".into(),
            rel_path: "raw/sessions/2026-12-25-sqlite-wal.md".into(),
            abs_path: PathBuf::from("raw/sessions/2026-12-25-sqlite-wal.md"),
            body: "Configured WAL and busy_timeout".into(),
        };
        let old_lesson = ParsedNote {
            id: "sqlite-busy-timeout-old".into(),
            tier: NoteTier::Lesson,
            title: "Old busy timeout".into(),
            project: Some("memvault".into()),
            summary: None,
            tags: vec!["sqlite".into()],
            sources: vec!["2026-12-25-sqlite-wal".into()],
            supersedes: vec![],
            contradicts: vec![],
            assumptions: vec![],
            aliases: vec![],
            paths: vec![],
            symbols: vec![],
            scope: Some("memvault".into()),
            statement: None,
            status: None,
            valid_to: None,
            retract_reason: None,
            tier_raw: None,
            wikilinks: vec![],
            updated_at: "2026-12-25T12:05:00Z".into(),
            rel_path: "lessons/sqlite-busy-timeout-old.md".into(),
            abs_path: PathBuf::from("lessons/sqlite-busy-timeout-old.md"),
            body: "Old lesson body".into(),
        };
        let new_lesson = ParsedNote {
            id: "sqlite-wal-and-busy-timeout".into(),
            tier: NoteTier::Lesson,
            title: "WAL and busy timeout".into(),
            project: Some("memvault".into()),
            summary: None,
            tags: vec!["sqlite".into()],
            sources: vec!["2026-12-25-sqlite-wal".into()],
            supersedes: vec!["sqlite-busy-timeout-old".into()],
            contradicts: vec![],
            assumptions: vec![],
            aliases: vec![],
            paths: vec![],
            symbols: vec![],
            scope: Some("memvault".into()),
            statement: None,
            status: None,
            valid_to: None,
            retract_reason: None,
            tier_raw: None,
            wikilinks: vec![],
            updated_at: "2026-12-25T12:10:00Z".into(),
            rel_path: "lessons/sqlite-wal-and-busy-timeout.md".into(),
            abs_path: PathBuf::from("lessons/sqlite-wal-and-busy-timeout.md"),
            body: "New lesson body".into(),
        };

        let notes = [session, old_lesson, new_lesson];
        let views = evaluate_views(&notes);
        store.replace_semantic_all(&notes, &views).unwrap();
        store.refresh_atms().unwrap();

        let m = store.session_measure("2026-12-25-sqlite-wal").unwrap();
        // sqlite-wal-and-busy-timeout is the one live lesson derived from it
        // (the old lesson is killed by supersedes).
        assert_eq!(m.live_fact_count, 1);
        assert!(m.min_ts > 0 && m.tag_bloom != 0);
    }

    #[test]
    fn manual_nogood_surfaces_conflict_and_retraction_clears_it() {
        let mut store = SqliteStore::open(Path::new(":memory:")).unwrap();
        let make_lesson = |id: &str, assumptions: Vec<String>| ParsedNote {
            id: id.into(),
            tier: NoteTier::Lesson,
            title: id.into(),
            project: Some("proj".into()),
            summary: None,
            tags: vec![],
            sources: vec![],
            supersedes: vec![],
            contradicts: vec![],
            assumptions,
            aliases: vec![],
            paths: vec![],
            symbols: vec![],
            scope: Some("proj".into()),
            statement: None,
            status: None,
            valid_to: None,
            retract_reason: None,
            tier_raw: None,
            wikilinks: vec![],
            updated_at: "2026-12-25T12:00:00Z".into(),
            rel_path: format!("lessons/{id}.md"),
            abs_path: PathBuf::from(format!("lessons/{id}.md")),
            body: "body".into(),
        };

        let notes = [
            make_lesson("l1", vec!["a1".into()]),
            make_lesson("l2", vec!["a2".into()]),
        ];
        let views = evaluate_views(&notes);
        store.replace_semantic_all(&notes, &views).unwrap();
        assert!(store.add_nogood("l1", "l1").is_err());
        store.add_nogood("l2", "l1").unwrap();
        store.refresh_atms().unwrap();

        let conflicts = store.list_view("conflicts", None).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0]["scope"], "proj");
        assert_eq!(conflicts[0]["note_a"], "l1");
        assert_eq!(conflicts[0]["note_b"], "l2");
        assert_eq!(
            conflicts[0]["blamed_assumptions"],
            serde_json::json!(["a1", "a2"])
        );
        let explained = store.explain_fact("l1").unwrap();
        assert_eq!(explained["conflict_blame"].as_array().unwrap().len(), 2);

        store.retract_assumption("a2", "no longer valid").unwrap();
        store.refresh_atms().unwrap();
        assert!(store.list_atms_conflicts().unwrap().is_empty());
        assert!(store.list_view("conflicts", None).unwrap().is_empty());
    }
}
