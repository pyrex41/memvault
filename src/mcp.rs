use crate::feedback::FeedbackEntry;
use crate::model::{NoteTier, SearchEngine, SearchQuery};
use crate::vault::VaultEngine;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

pub fn run_stdio_server(engine: &VaultEngine) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                writeln!(stdout, "{err}")?;
                stdout.flush()?;
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        if id.is_none() {
            continue;
        }

        let response = match handle_method(engine, method, &params) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(e) => {
                // Leave a breadcrumb whenever an agent hits friction, so the
                // usage log records what confused or broke it.
                let mut entry = FeedbackEntry::new("mcp", "error", e.to_string());
                entry.context = Some(match params.get("name").and_then(|v| v.as_str()) {
                    Some(tool) => format!("{method}: {tool}"),
                    None => method.to_string(),
                });
                let _ = engine.leave_feedback(&entry);
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32000, "message": e.to_string() }
                })
            }
        };

        writeln!(stdout, "{response}")?;
        stdout.flush()?;
    }

    Ok(())
}

fn handle_method(engine: &VaultEngine, method: &str, params: &Value) -> Result<Value> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "memvault", "version": "0.4.0" }
        })),
        "tools/list" => Ok(json!({
            "tools": [
                {
                    "name": "search_lessons",
                    "description": "Search active distilled lessons using Tantivy/FTS5 filtered through Datalog materialized views.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string" },
                            "project": { "type": "string" },
                            "include_superseded": { "type": "boolean" },
                            "engine": { "type": "string", "enum": ["tantivy", "fts5", "hybrid"] },
                            "limit": { "type": "integer" }
                        },
                        "required": ["query"]
                    }
                },
                {
                    "name": "search_sessions",
                    "description": "Search immutable raw session transcripts for deep provenance or older details.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string" },
                            "limit": { "type": "integer" }
                        },
                        "required": ["query"]
                    }
                },
                {
                    "name": "get_note",
                    "description": "Read a full lesson or raw session note by ID.",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "id": { "type": "string" } },
                        "required": ["id"]
                    }
                },
                {
                    "name": "record_lesson",
                    "description": "Write an atomic distilled lesson to the Obsidian vault and refresh Datalog materialized views.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "title": { "type": "string" },
                            "project": { "type": "string" },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "aliases": { "type": "array", "items": { "type": "string" }, "description": "Concept/tag aliases merged by the e-graph canonicalizer" },
                            "paths": { "type": "array", "items": { "type": "string" }, "description": "File paths or globs that trigger this invariant on edit" },
                            "symbols": { "type": "array", "items": { "type": "string" }, "description": "Code symbol names that trigger this invariant on edit" },
                            "sources": { "type": "array", "items": { "type": "string" } },
                            "supersedes": { "type": "array", "items": { "type": "string" } },
                            "contradicts": { "type": "array", "items": { "type": "string" } },
                            "assumptions": { "type": "array", "items": { "type": "string" }, "description": "Assumption IDs this lesson depends on (ATMS justifications)" },
                            "body": { "type": "string" }
                        },
                        "required": ["id", "title", "body"]
                    }
                },
                {
                    "name": "archive_session",
                    "description": "Dump a full raw session transcript into raw/sessions/YYYY/MM/ (with optional leaf summary) and re-index.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "title": { "type": "string" },
                            "project": { "type": "string" },
                            "summary": { "type": "string" },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "body": { "type": "string" }
                        },
                        "required": ["id", "title", "body"]
                    }
                },
                {
                    "name": "query_views",
                    "description": "Query semantic Datalog materialized views (active, superseded, ungrounded, conflicts, project).",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "kind": { "type": "string", "enum": ["active", "superseded", "ungrounded", "conflicts", "project", "assumptions", "live"] },
                            "project": { "type": "string" }
                        },
                        "required": ["kind"]
                    }
                },
                {
                    "name": "timeline",
                    "description": "Render the chronological UniiChat-style zoom tree frontier for a scope ('global' or 'project:<name>').",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "scope": { "type": "string" },
                            "recent_leaves": { "type": "integer" },
                            "max_chars": { "type": "integer" }
                        }
                    }
                },
                {
                    "name": "zoom",
                    "description": "Zoom into a timeline node: span>1 returns two child summaries (span/2); span==1 pages into the full raw transcript plus linked lessons.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "scope": { "type": "string" },
                            "start_seq": { "type": "integer" },
                            "span": { "type": "integer" },
                            "offset": { "type": "integer" },
                            "limit": { "type": "integer" },
                            "filter_path": { "type": "string", "description": "Optional path/symbol target to run causal slicing when span == 1" }
                        },
                        "required": ["start_seq", "span"]
                    }
                },
                {
                    "name": "put_tree_node",
                    "description": "Write a leaf (level=0) or merged (level>=1) summary node to the temporal zoom tree (no hard byte cap).",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "scope": { "type": "string" },
                            "level": { "type": "integer" },
                            "start_seq": { "type": "integer" },
                            "summary": { "type": "string" }
                        },
                        "required": ["scope", "level", "start_seq", "summary"]
                    }
                },
                {
                    "name": "pending_compactions",
                    "description": "List Datalog-computed uncompacted leaf sessions and ready-to-merge aligned sibling pairs.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "scope": { "type": "string" }
                        }
                    }
                },
                {
                    "name": "zoom_budget",
                    "description": "Deterministic monoidal budget zoom: fit the best context for a scope ('global' or 'project:<name>') into max_tokens, expanding the most relevant nodes first and returning a chronological frontier.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "scope": { "type": "string", "default": "global" },
                            "query": { "type": "string", "description": "Terms used to score the tag/path Bloom filters" },
                            "max_tokens": { "type": "integer", "default": 2000 }
                        },
                        "required": ["max_tokens"]
                    }
                },
                {
                    "name": "retract_assumption",
                    "description": "Flip an ATMS assumption to retracted, cascade staleness through justifications and kill edges, and return the newly invalidated facts (Markdown is preserved).",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "assumption_id": { "type": "string" },
                            "reason": { "type": "string" }
                        },
                        "required": ["assumption_id"]
                    }
                },
                {
                    "name": "explain_fact",
                    "description": "Explain why a fact is live, killed, or unsupported: ATMS justification chain (assumptions + source_turn_ids), supersedes edges, and contradictions.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "fact_id": { "type": "string" }
                        },
                        "required": ["fact_id"]
                    }
                },
                {
                    "name": "record_access",
                    "description": "Append accessed note/fact IDs to the ACT-R access log so frequently recalled items get a base-level activation boost in hybrid search.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "item_ids": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["item_ids"]
                    }
                },
                {
                    "name": "check_invariants",
                    "description": "Rete-style push memory: return ATMS-live lessons bound to the given file path or symbols within a token budget.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "symbols": { "type": "array", "items": { "type": "string" } },
                            "scope": { "type": "string" },
                            "max_tokens": { "type": "integer", "default": 400 }
                        }
                    }
                },
                {
                    "name": "slice_session",
                    "description": "Weiser-style backward causal slice of an archived session transcript targeting a lesson_id, path, or symbol within max_tokens.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "session_id": { "type": "string" },
                            "target": { "type": "string" },
                            "max_tokens": { "type": "integer", "default": 1200 },
                            "max_hops": { "type": "integer", "default": 2 }
                        },
                        "required": ["session_id", "target"]
                    }
                },
                {
                    "name": "leave_feedback",
                    "description": "Append a comment, issue, frustration, or idea to the vault's append-only usage feedback log (_feedback/usage-log.md) so memvault can be improved.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "message": { "type": "string", "description": "What happened or what should be improved" },
                            "kind": {
                                "type": "string",
                                "enum": ["feedback", "issue", "frustration", "idea", "praise"],
                                "default": "feedback"
                            },
                            "project": { "type": "string" },
                            "agent": { "type": "string", "description": "Which agent or harness left this note, e.g. claude-code" },
                            "context": { "type": "string", "description": "Tool name, query, or error that prompted the note" }
                        },
                        "required": ["message"]
                    }
                }
            ]
        })),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let payload = dispatch_tool(engine, name, &args)?;
            Ok(json!({
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&payload)?
                }]
            }))
        }
        other => anyhow::bail!("unsupported MCP method: {other}"),
    }
}

fn str_vec(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn dispatch_tool(engine: &VaultEngine, name: &str, args: &Value) -> Result<Value> {
    match name {
        "search_lessons" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let project = args.get("project").and_then(|v| v.as_str()).map(|s| s.to_string());
            let include_superseded = args
                .get("include_superseded")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
            let search_engine = match args.get("engine").and_then(|v| v.as_str()).unwrap_or("hybrid") {
                "tantivy" => SearchEngine::Tantivy,
                "fts5" => SearchEngine::Fts5,
                _ => SearchEngine::Hybrid,
            };
            let hits = engine.search(&SearchQuery {
                query,
                tier: Some(NoteTier::Lesson),
                project,
                include_superseded,
                engine: search_engine,
                limit,
            })?;
            Ok(json!({ "hits": hits }))
        }
        "search_sessions" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
            let hits = engine.search(&SearchQuery {
                query,
                tier: Some(NoteTier::Session),
                project: None,
                include_superseded: true,
                engine: SearchEngine::Hybrid,
                limit,
            })?;
            Ok(json!({ "hits": hits }))
        }
        "get_note" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
            Ok(json!({ "note": engine.get_note(id)? }))
        }
        "record_lesson" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("lesson");
            let title = args.get("title").and_then(|v| v.as_str()).unwrap_or(id);
            let project = args.get("project").and_then(|v| v.as_str());
            let body = args.get("body").and_then(|v| v.as_str()).unwrap_or("");
            let aliases = str_vec(args, "aliases");
            let paths = str_vec(args, "paths");
            let symbols = str_vec(args, "symbols");
            let out = engine.record_lesson(
                id,
                title,
                project,
                &str_vec(args, "tags"),
                &aliases,
                &paths,
                &symbols,
                &str_vec(args, "sources"),
                &str_vec(args, "supersedes"),
                &str_vec(args, "contradicts"),
                &str_vec(args, "assumptions"),
                body,
            )?;
            Ok(json!({
                "id": out.id,
                "saved": out.path.display().to_string(),
                "possible_supersedes": out.possible_supersedes,
                "possible_conflicts": out.possible_conflicts,
            }))
        }
        "archive_session" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("session");
            let title = args.get("title").and_then(|v| v.as_str()).unwrap_or(id);
            let project = args.get("project").and_then(|v| v.as_str());
            let summary = args.get("summary").and_then(|v| v.as_str());
            let body = args.get("body").and_then(|v| v.as_str()).unwrap_or("");
            let path = engine.archive_session(
                id,
                title,
                project,
                &str_vec(&args, "tags"),
                summary,
                body,
            )?;
            Ok(json!({ "saved": path.display().to_string() }))
        }
        "query_views" => {
            let kind = args.get("kind").and_then(|v| v.as_str()).unwrap_or("active");
            let project = args.get("project").and_then(|v| v.as_str());
            let rows = engine.list_view(kind, project)?;
            Ok(json!({ "view": kind, "rows": rows }))
        }
        "timeline" => {
            let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or("global");
            let recent_leaves = args.get("recent_leaves").and_then(|v| v.as_u64()).unwrap_or(8) as u32;
            let max_chars = args.get("max_chars").and_then(|v| v.as_u64()).map(|n| n as usize);
            let entries = engine.timeline(scope, recent_leaves, max_chars)?;
            Ok(json!({ "scope": scope, "entries": entries }))
        }
        "zoom" => {
            let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or("global");
            let start_seq = args.get("start_seq").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let span = args.get("span").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(16000) as usize;
            let filter_path = args.get("filter_path").and_then(|v| v.as_str());
            engine.zoom_filtered(scope, start_seq, span, offset, limit, filter_path)
        }
        "put_tree_node" => {
            let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or("global");
            let level = args.get("level").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let start_seq = args.get("start_seq").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let summary = args.get("summary").and_then(|v| v.as_str()).unwrap_or("");
            let node = engine.put_tree_node(scope, level, start_seq, summary)?;
            Ok(json!({ "node": node }))
        }
        "pending_compactions" => {
            let scope = args.get("scope").and_then(|v| v.as_str());
            let pending = engine.pending_compactions(scope)?;
            Ok(json!({ "pending": pending }))
        }
        "zoom_budget" => {
            let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or("global");
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let max_tokens = args.get("max_tokens").and_then(|v| v.as_u64()).unwrap_or(2000) as u32;
            engine.zoom_to_budget(scope, query, max_tokens)
        }
        "retract_assumption" => {
            let id = args.get("assumption_id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() {
                anyhow::bail!("retract_assumption requires assumption_id");
            }
            let reason = args.get("reason").and_then(|v| v.as_str()).unwrap_or("retracted via MCP");
            engine.retract_assumption(id, reason)
        }
        "explain_fact" => {
            let id = args.get("fact_id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() {
                anyhow::bail!("explain_fact requires fact_id");
            }
            engine.explain_fact(id)
        }
        "record_access" => {
            let ids = str_vec(args, "item_ids");
            let n = engine.record_access(&ids)?;
            Ok(json!({ "recorded": n }))
        }
        "check_invariants" => {
            let path = args.get("path").and_then(|v| v.as_str());
            let symbols = str_vec(args, "symbols");
            let scope = args.get("scope").and_then(|v| v.as_str());
            let max_tokens = args.get("max_tokens").and_then(|v| v.as_u64()).unwrap_or(400) as u32;
            let res = engine.check_invariants(path, &symbols, scope, max_tokens)?;
            Ok(serde_json::to_value(res)?)
        }
        "slice_session" => {
            let session_id = args.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
            let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("");
            if session_id.is_empty() || target.is_empty() {
                anyhow::bail!("slice_session requires session_id and target");
            }
            let max_tokens = args.get("max_tokens").and_then(|v| v.as_u64()).unwrap_or(1200) as u32;
            let max_hops = args.get("max_hops").and_then(|v| v.as_u64()).unwrap_or(2) as usize;
            let res = engine.slice_session(session_id, target, max_tokens, max_hops)?;
            Ok(serde_json::to_value(res)?)
        }
        "leave_feedback" => {
            let message = args.get("message").and_then(|v| v.as_str()).unwrap_or("");
            if message.trim().is_empty() {
                anyhow::bail!("leave_feedback requires a non-empty message");
            }
            let mut entry = FeedbackEntry::new(
                "mcp",
                args.get("kind").and_then(|v| v.as_str()).unwrap_or("feedback"),
                message,
            );
            entry.project = args.get("project").and_then(|v| v.as_str()).map(String::from);
            entry.agent = args.get("agent").and_then(|v| v.as_str()).map(String::from);
            entry.context = args.get("context").and_then(|v| v.as_str()).map(String::from);
            let path = engine.leave_feedback(&entry)?;
            Ok(json!({ "saved": path.display().to_string(), "entry": entry }))
        }
        other => anyhow::bail!("unknown tool: {other}"),
    }
}
