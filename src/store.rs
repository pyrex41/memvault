use crate::model::{NoteTier, ParsedNote, RebuildStats, SearchHit};
use crate::rank::Activation;
use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct ActiveLessonMeta {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub rel_path: String,
    pub body: String,
    pub tags: Vec<String>,
    pub paths: Vec<String>,
    pub symbols: Vec<String>,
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

            -- Base tables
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

            CREATE TABLE IF NOT EXISTS note_links (
                from_id TEXT NOT NULL,
                to_id TEXT NOT NULL,
                PRIMARY KEY (from_id, to_id)
            );

            CREATE TABLE IF NOT EXISTS note_supersedes (
                new_id TEXT NOT NULL,
                old_id TEXT NOT NULL,
                PRIMARY KEY (new_id, old_id)
            );

            CREATE TABLE IF NOT EXISTS note_contradicts (
                note_a TEXT NOT NULL,
                note_b TEXT NOT NULL,
                PRIMARY KEY (note_a, note_b)
            );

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

            -- SQLite FTS5 full-text index
            CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(
                id UNINDEXED,
                title,
                body,
                tags,
                tokenize = 'porter unicode61'
            );

            -- Materialized semantic views (computed with SQLite WITH RECURSIVE CTEs)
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

            -- ACT-R access log (updated automatically inside get)
            CREATE TABLE IF NOT EXISTS access_log (
                item_id TEXT NOT NULL,
                accessed_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_access_item ON access_log(item_id, accessed_at DESC);
            "#,
        )?;

        // Drop legacy v0.3/v0.4 tables if opening an older views.db.
        conn.execute_batch(
            r#"
            DROP TABLE IF EXISTS assumptions;
            DROP TABLE IF EXISTS justifications;
            DROP TABLE IF EXISTS fact_supersedes;
            DROP TABLE IF EXISTS nogoods;
            DROP TABLE IF EXISTS mv_live_facts;
            DROP TABLE IF EXISTS mv_killed_facts;
            DROP TABLE IF EXISTS mv_unsupported_facts;
            DROP TABLE IF EXISTS mv_atms_conflicts;
            DROP TABLE IF EXISTS mv_conflict_blame;
            DROP TABLE IF EXISTS note_aliases;
            DROP TABLE IF EXISTS session_seq;
            DROP TABLE IF EXISTS tree_nodes;
            DROP TABLE IF EXISTS mv_pending_compactions;
            DROP TABLE IF EXISTS mv_prolly_heads;
            "#,
        )?;

        // Ensure summary column exists if upgrading a pre-v0.5 notes table.
        let cols: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(notes)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !cols.iter().any(|c| c == "summary") {
            conn.execute("ALTER TABLE notes ADD COLUMN summary TEXT", [])?;
        }

        Ok(Self { conn })
    }

    pub fn replace_semantic_all(&mut self, notes: &[ParsedNote]) -> Result<RebuildStats> {
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            r#"
            DELETE FROM notes;
            DELETE FROM note_tags;
            DELETE FROM note_sources;
            DELETE FROM note_links;
            DELETE FROM note_supersedes;
            DELETE FROM note_contradicts;
            DELETE FROM note_paths;
            DELETE FROM note_symbols;
            DELETE FROM notes_fts;
            DELETE FROM mv_active_lessons;
            DELETE FROM mv_superseded_lessons;
            DELETE FROM mv_project_context;
            DELETE FROM mv_ungrounded_lessons;
            DELETE FROM mv_conflict_pairs;
            "#,
        )?;

        {
            let mut ins_note = tx.prepare(
                "INSERT INTO notes (id, tier, title, project, summary, updated_at, rel_path, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            let mut ins_tag =
                tx.prepare("INSERT OR IGNORE INTO note_tags (note_id, tag) VALUES (?1, ?2)")?;
            let mut ins_src = tx.prepare(
                "INSERT OR IGNORE INTO note_sources (lesson_id, session_id) VALUES (?1, ?2)",
            )?;
            let mut ins_link =
                tx.prepare("INSERT OR IGNORE INTO note_links (from_id, to_id) VALUES (?1, ?2)")?;
            let mut ins_sup = tx.prepare(
                "INSERT OR IGNORE INTO note_supersedes (new_id, old_id) VALUES (?1, ?2)",
            )?;
            let mut ins_con = tx.prepare(
                "INSERT OR IGNORE INTO note_contradicts (note_a, note_b) VALUES (?1, ?2)",
            )?;
            let mut ins_path =
                tx.prepare("INSERT OR IGNORE INTO note_paths (note_id, pattern) VALUES (?1, ?2)")?;
            let mut ins_sym =
                tx.prepare("INSERT OR IGNORE INTO note_symbols (note_id, symbol) VALUES (?1, ?2)")?;
            let mut ins_fts =
                tx.prepare("INSERT INTO notes_fts (id, title, body, tags) VALUES (?1, ?2, ?3, ?4)")?;

            for n in notes {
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
                for old in &n.supersedes {
                    if *old != n.id {
                        ins_sup.execute(params![n.id, old])?;
                    }
                }
                for other in &n.contradicts {
                    if *other != n.id {
                        let (a, b) = if n.id < *other {
                            (&n.id, other)
                        } else {
                            (other, &n.id)
                        };
                        ins_con.execute(params![a, b])?;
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
            }
        }

        // Compute materialized views with SQLite WITH RECURSIVE CTEs.
        tx.execute_batch(
            r#"
            -- 1. Transitive closure of note_supersedes(new_id, old_id)
            WITH RECURSIVE sup(note_id) AS (
                SELECT ns.old_id
                FROM note_supersedes ns
                JOIN notes n ON n.id = ns.new_id AND n.tier = 'lesson'
                UNION
                SELECT ns.old_id
                FROM note_supersedes ns
                JOIN sup s ON ns.new_id = s.note_id
            )
            INSERT OR IGNORE INTO mv_superseded_lessons (note_id)
            SELECT DISTINCT s.note_id
            FROM sup s
            JOIN notes n ON n.id = s.note_id AND n.tier = 'lesson';

            -- 2. Active lessons = lesson notes not in mv_superseded_lessons
            INSERT INTO mv_active_lessons (note_id)
            SELECT id
            FROM notes
            WHERE tier = 'lesson'
              AND id NOT IN (SELECT note_id FROM mv_superseded_lessons);

            -- 3. Project context = active lessons with project = p plus active lessons
            --    transitively reachable via wikilinks (note_links)
            WITH RECURSIVE ctx(note_id, project) AS (
                SELECT n.id, n.project
                FROM mv_active_lessons m
                JOIN notes n ON n.id = m.note_id
                WHERE n.project IS NOT NULL AND n.project != ''
                UNION
                SELECT l.to_id, c.project
                FROM ctx c
                JOIN note_links l ON l.from_id = c.note_id
                JOIN mv_active_lessons m ON m.note_id = l.to_id
            )
            INSERT OR IGNORE INTO mv_project_context (note_id, project)
            SELECT note_id, project FROM ctx;

            -- 4. Ungrounded lessons = active lessons lacking any note_sources row
            --    pointing to an existing session note
            INSERT INTO mv_ungrounded_lessons (note_id)
            SELECT m.note_id
            FROM mv_active_lessons m
            WHERE NOT EXISTS (
                SELECT 1
                FROM note_sources s
                JOIN notes n ON n.id = s.session_id AND n.tier = 'session'
                WHERE s.lesson_id = m.note_id
            );

            -- 5. Conflict pairs = canonical (a < b) pairs where both are active lessons
            INSERT OR IGNORE INTO mv_conflict_pairs (note_a, note_b)
            SELECT CASE WHEN c.note_a < c.note_b THEN c.note_a ELSE c.note_b END,
                   CASE WHEN c.note_a < c.note_b THEN c.note_b ELSE c.note_a END
            FROM note_contradicts c
            JOIN mv_active_lessons a ON a.note_id = c.note_a
            JOIN mv_active_lessons b ON b.note_id = c.note_b
            WHERE c.note_a != c.note_b;
            "#,
        )?;

        let active_lessons: usize =
            tx.query_row("SELECT COUNT(*) FROM mv_active_lessons", [], |r| r.get(0))?;
        let superseded_lessons: usize =
            tx.query_row("SELECT COUNT(*) FROM mv_superseded_lessons", [], |r| r.get(0))?;
        let ungrounded_lessons: usize =
            tx.query_row("SELECT COUNT(*) FROM mv_ungrounded_lessons", [], |r| r.get(0))?;
        let conflict_pairs: usize =
            tx.query_row("SELECT COUNT(*) FROM mv_conflict_pairs", [], |r| r.get(0))?;

        tx.commit()?;

        Ok(RebuildStats {
            notes_indexed: notes.len(),
            active_lessons,
            superseded_lessons,
            ungrounded_lessons,
            conflict_pairs,
        })
    }

    pub fn active_lesson_set(&self) -> Result<HashSet<String>> {
        Ok(self
            .query_strings("SELECT note_id FROM mv_active_lessons")?
            .into_iter()
            .collect())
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
            .prepare("SELECT lesson_id, session_id FROM note_sources ORDER BY lesson_id, session_id")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for r in rows {
            let (l, s) = r?;
            map.entry(l).or_default().push(s);
        }
        Ok(map)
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

    pub fn fts5_search(
        &self,
        query: &str,
        tier: Option<NoteTier>,
        limit: usize,
    ) -> Result<Vec<(String, f32, String)>> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT f.id, -bm25(notes_fts) AS score, snippet(notes_fts, 2, '[', ']', '...', 24) AS snip
            FROM notes_fts f
            JOIN notes n ON n.id = f.id
            WHERE notes_fts MATCH ?1
              AND (?2 IS NULL OR n.tier = ?2)
            ORDER BY bm25(notes_fts)
            LIMIT ?3
            "#,
        )?;
        let tier_str = tier.map(|t| t.as_str().to_string());
        let rows = stmt.query_map(params![query, tier_str, limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, f64>(1)? as f32,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Return recent session notes (with summary) and active lessons ordered by `updated_at DESC`.
    pub fn list_recent(
        &self,
        tier_filter: Option<NoteTier>,
        project: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let project_set = match project {
            Some(p) => Some(self.project_context_set(p)?),
            None => None,
        };
        let sources_map = self.sources_map()?;

        let mut stmt = self.conn.prepare(
            r#"
            SELECT n.id, n.tier, n.title, n.project, n.rel_path, n.summary, n.body, n.updated_at
            FROM notes n
            WHERE (n.tier = 'session')
               OR (n.tier = 'lesson' AND n.id IN (SELECT note_id FROM mv_active_lessons))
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
            out.push(SearchHit {
                id: id.clone(),
                tier,
                title,
                project: proj,
                rel_path,
                score: 0.0,
                lexical_score: 0.0,
                activation: 0.0,
                active: true,
                sources: sources_map.get(&id).cloned().unwrap_or_default(),
                snippet,
            });
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    pub fn get_note_meta(
        &self,
        id: &str,
    ) -> Result<Option<NoteMeta>> {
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

    pub fn get_note_full(&self, id: &str) -> Result<Option<Value>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, tier, title, project, summary, updated_at, rel_path, body FROM notes WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(r) = rows.next()? {
            let tier: String = r.get(1)?;
            let sources = self.sources_map()?.remove(id).unwrap_or_default();
            let active = if tier == "lesson" {
                self.active_lesson_set()?.contains(id)
            } else {
                true
            };
            let tags = self.list_note_tags(id)?;
            let paths = self.list_note_paths(id)?;
            let symbols = self.list_note_symbols(id)?;
            Ok(Some(json!({
                "id": r.get::<_, String>(0)?,
                "tier": tier,
                "title": r.get::<_, String>(2)?,
                "project": r.get::<_, Option<String>>(3)?,
                "summary": r.get::<_, Option<String>>(4)?,
                "updated_at": r.get::<_, String>(5)?,
                "rel_path": r.get::<_, String>(6)?,
                "active": active,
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
            if tier == "lesson" && !include_superseded && !is_active {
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
            // Small tie-break boost so distilled lessons rank slightly ahead of raw sessions.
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
                sources: sources_map.get(&id).cloned().unwrap_or_default(),
                snippet,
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

    pub fn list_view(&self, kind: &str, project: Option<&str>) -> Result<Vec<Value>> {
        match kind {
            "active" => {
                let mut stmt = self.conn.prepare(
                    r#"
                    SELECT n.id, n.title, n.project, n.rel_path, n.updated_at
                    FROM mv_active_lessons m
                    JOIN notes n ON n.id = m.note_id
                    ORDER BY n.updated_at DESC, n.id ASC
                    "#,
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok(json!({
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
                    Ok(json!({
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
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "title": r.get::<_, String>(1)?,
                        "project": r.get::<_, Option<String>>(2)?,
                        "rel_path": r.get::<_, String>(3)?,
                    }))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            "conflicts" => {
                let mut stmt = self
                    .conn
                    .prepare("SELECT note_a, note_b FROM mv_conflict_pairs ORDER BY note_a, note_b")?;
                let rows = stmt.query_map([], |r| {
                    Ok(json!({
                        "note_a": r.get::<_, String>(0)?,
                        "note_b": r.get::<_, String>(1)?,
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
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "title": r.get::<_, String>(1)?,
                        "project": r.get::<_, Option<String>>(2)?,
                        "rel_path": r.get::<_, String>(3)?,
                    }))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            _ => anyhow::bail!(
                "unknown view kind: {kind} (expected active|superseded|ungrounded|conflicts|project)"
            ),
        }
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

    /// Fetch all active lessons along with tags, paths, and symbols.
    pub fn list_active_lessons_meta(&self) -> Result<Vec<ActiveLessonMeta>> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT n.id, n.title, n.project, n.rel_path, n.body
            FROM mv_active_lessons m
            JOIN notes n ON n.id = m.note_id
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
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (id, title, project, rel_path, body) = r?;
            let tags = self.list_note_tags(&id)?;
            let paths = self.list_note_paths(&id)?;
            let symbols = self.list_note_symbols(&id)?;
            out.push(ActiveLessonMeta {
                id,
                title,
                project,
                rel_path,
                body,
                tags,
                paths,
                symbols,
            });
        }
        Ok(out)
    }

    pub fn record_access(&mut self, item_ids: &[String]) -> Result<usize> {
        let now = Utc::now().timestamp();
        let tx = self.conn.transaction()?;
        let mut count = 0usize;
        {
            let mut stmt =
                tx.prepare("INSERT INTO access_log (item_id, accessed_at) VALUES (?1, ?2)")?;
            for id in item_ids {
                let trimmed = id.trim();
                if !trimmed.is_empty() {
                    stmt.execute(params![trimmed, now])?;
                    count += 1;
                }
            }
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn all_access_log(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT item_id, accessed_at FROM access_log ORDER BY item_id, accessed_at ASC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn mk_note(
        id: &str,
        tier: NoteTier,
        project: Option<&str>,
        sources: Vec<&str>,
        supersedes: Vec<&str>,
        contradicts: Vec<&str>,
        wikilinks: Vec<&str>,
    ) -> ParsedNote {
        ParsedNote {
            id: id.into(),
            tier,
            title: id.into(),
            project: project.map(String::from),
            summary: None,
            tags: vec![],
            sources: sources.into_iter().map(String::from).collect(),
            supersedes: supersedes.into_iter().map(String::from).collect(),
            contradicts: contradicts.into_iter().map(String::from).collect(),
            paths: vec![],
            symbols: vec![],
            wikilinks: wikilinks.into_iter().map(String::from).collect(),
            updated_at: "2026-12-27T12:00:00Z".into(),
            rel_path: format!("notes/{id}.md"),
            abs_path: PathBuf::from(format!("notes/{id}.md")),
            body: format!("body of {id}"),
        }
    }

    #[test]
    fn recursive_cte_computes_transitive_supersedes_project_context_ungrounded_and_conflicts() {
        let mut store = SqliteStore::open(Path::new(":memory:")).unwrap();
        let notes = [
            mk_note("s1", NoteTier::Session, Some("proj"), vec![], vec![], vec![], vec![]),
            mk_note("l1", NoteTier::Lesson, Some("proj"), vec!["s1"], vec![], vec![], vec![]),
            mk_note("l2", NoteTier::Lesson, Some("proj"), vec!["s1"], vec!["l1"], vec![], vec![]),
            mk_note("l3", NoteTier::Lesson, Some("proj"), vec!["s1"], vec!["l2"], vec!["l4"], vec!["l5"]),
            mk_note("l4", NoteTier::Lesson, Some("proj"), vec![], vec![], vec![], vec![]),
            mk_note("l5", NoteTier::Lesson, None, vec!["s1"], vec![], vec![], vec![]),
        ];

        let stats = store.replace_semantic_all(&notes).unwrap();
        assert_eq!(stats.notes_indexed, 6);
        assert_eq!(stats.superseded_lessons, 2); // l1 and l2
        assert_eq!(stats.active_lessons, 3); // l3, l4, l5
        assert_eq!(stats.ungrounded_lessons, 1); // l4
        assert_eq!(stats.conflict_pairs, 1); // (l3, l4)

        let sup: Vec<String> = store
            .list_view("superseded", None)
            .unwrap()
            .into_iter()
            .map(|v| v["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(sup, vec!["l1", "l2"]);

        let proj: Vec<String> = store
            .list_view("project", Some("proj"))
            .unwrap()
            .into_iter()
            .map(|v| v["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(proj, vec!["l3", "l4", "l5"]);
    }
}
