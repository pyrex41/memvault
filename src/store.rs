use crate::datalog::MaterializedViews;
use crate::model::{NoteTier, ParsedNote, PendingCompaction, SearchHit, TreeNode};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::path::Path;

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
            "#,
        )?;
        Ok(Self { conn })
    }

    pub fn replace_semantic_all(
        &mut self,
        notes: &[ParsedNote],
        views: &MaterializedViews,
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
            "#,
        )?;

        {
            let mut ins_note = tx.prepare(
                "INSERT INTO notes (id, tier, title, project, updated_at, rel_path, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            let mut ins_tag = tx.prepare("INSERT OR IGNORE INTO note_tags (note_id, tag) VALUES (?1, ?2)")?;
            let mut ins_src = tx.prepare("INSERT OR IGNORE INTO note_sources (lesson_id, session_id) VALUES (?1, ?2)")?;
            let mut ins_fts = tx.prepare("INSERT INTO notes_fts (id, title, body, tags) VALUES (?1, ?2, ?3, ?4)")?;

            for n in notes {
                ins_note.execute(params![
                    n.id,
                    n.tier.as_str(),
                    n.title,
                    n.project,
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
                let tags_joined = n.tags.join(" ");
                ins_fts.execute(params![n.id, n.title, n.body, tags_joined])?;
            }
        }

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

        tx.commit()?;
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

    pub fn get_note_meta(&self, id: &str) -> Result<Option<(String, String, Option<String>, String)>> {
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
            "SELECT id, tier, title, project, updated_at, rel_path, body FROM notes WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(r) = rows.next()? {
            let sources = self.sources_map()?.remove(id).unwrap_or_default();
            let active = self.active_lesson_set()?.contains(id);
            Ok(Some(serde_json::json!({
                "id": r.get::<_, String>(0)?,
                "tier": r.get::<_, String>(1)?,
                "title": r.get::<_, String>(2)?,
                "project": r.get::<_, Option<String>>(3)?,
                "updated_at": r.get::<_, String>(4)?,
                "rel_path": r.get::<_, String>(5)?,
                "active": active,
                "sources": sources,
                "body": r.get::<_, String>(6)?,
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
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let active_set = self.active_lesson_set()?;
        let project_set = match project_filter {
            Some(p) => Some(self.project_context_set(p)?),
            None => None,
        };
        let sources_map = self.sources_map()?;

        let mut hits = Vec::new();
        for (id, score, snippet) in candidates {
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
            if let Some(ref pset) = project_set {
                if tier == "lesson" && !pset.contains(&id) {
                    continue;
                }
            }
            hits.push(SearchHit {
                id: id.clone(),
                tier,
                title,
                project,
                rel_path,
                score,
                active: is_active,
                sources: sources_map.get(&id).cloned().unwrap_or_default(),
                snippet,
            });
            if hits.len() >= limit {
                break;
            }
        }
        Ok(hits)
    }

    pub fn list_view(&self, kind: &str, project: Option<&str>) -> Result<Vec<serde_json::Value>> {
        match kind {
            "active" => {
                let mut stmt = self.conn.prepare(
                    r#"
                    SELECT n.id, n.title, n.project, n.rel_path, n.updated_at
                    FROM mv_active_lessons m
                    JOIN notes n ON n.id = m.note_id
                    ORDER BY n.updated_at DESC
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
                let mut stmt = self
                    .conn
                    .prepare("SELECT note_a, note_b FROM mv_conflict_pairs ORDER BY note_a, note_b")?;
                let rows = stmt.query_map([], |r| {
                    Ok(serde_json::json!({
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
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "title": r.get::<_, String>(1)?,
                        "project": r.get::<_, Option<String>>(2)?,
                        "rel_path": r.get::<_, String>(3)?,
                    }))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            _ => anyhow::bail!("unknown view kind: {kind} (expected active|superseded|ungrounded|conflicts|project)"),
        }
    }
}
