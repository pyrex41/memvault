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
            "serverInfo": { "name": "memvault", "version": "0.5.0" }
        })),
        "tools/list" => Ok(json!({
            "tools": [
                {
                    "name": "search",
                    "description": "Search lessons and raw sessions with hybrid Tantivy + FTS5 ranking (hiding superseded lessons by default). An empty query returns recent sessions and active lessons.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string", "description": "Search text; empty string returns recent items" },
                            "project": { "type": "string" },
                            "tier": { "type": "string", "enum": ["lesson", "session"] },
                            "include_superseded": { "type": "boolean" },
                            "limit": { "type": "integer", "default": 10 }
                        },
                        "required": ["query"]
                    }
                },
                {
                    "name": "get",
                    "description": "Read a lesson or raw session by ID (automatically records ACT-R access). When target is provided on a session, attaches a backward causal slice within max_tokens.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "target": { "type": "string", "description": "Optional path, symbol, or lesson ID to causally slice a session" },
                            "max_tokens": { "type": "integer", "default": 1200 }
                        },
                        "required": ["id"]
                    }
                },
                {
                    "name": "remember",
                    "description": "Save a distilled atomic lesson to lessons/<id>.md, silently running zero-LLM triage and returning possible_supersedes and possible_conflicts.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "title": { "type": "string" },
                            "body": { "type": "string" },
                            "project": { "type": "string" },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "paths": { "type": "array", "items": { "type": "string" }, "description": "File paths or globs that trigger this invariant in CLI/hook checks" },
                            "sources": { "type": "array", "items": { "type": "string" } },
                            "supersedes": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["id", "title", "body"]
                    }
                },
                {
                    "name": "log_session",
                    "description": "Archive a raw session transcript into raw/sessions/YYYY/MM/<id>.md (with optional summary) and re-index.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "title": { "type": "string" },
                            "body": { "type": "string" },
                            "summary": { "type": "string" },
                            "project": { "type": "string" },
                            "tags": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["id", "title", "body"]
                    }
                },
                {
                    "name": "leave_feedback",
                    "description": "Append a comment, issue, frustration, or idea to _feedback/usage-log.md (excluded from search).",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "message": { "type": "string" },
                            "kind": {
                                "type": "string",
                                "enum": ["feedback", "issue", "frustration", "idea", "praise"],
                                "default": "feedback"
                            },
                            "project": { "type": "string" },
                            "agent": { "type": "string" },
                            "context": { "type": "string" }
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
        "search" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let project = args
                .get("project")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let tier = args
                .get("tier")
                .and_then(|v| v.as_str())
                .map(NoteTier::from_str);
            let include_superseded = args
                .get("include_superseded")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
            let hits = engine.search(&SearchQuery {
                query,
                tier,
                project,
                include_superseded,
                engine: SearchEngine::Hybrid,
                limit,
            })?;
            Ok(json!({ "hits": hits }))
        }
        "get" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() {
                anyhow::bail!("get requires id");
            }
            let target = args.get("target").and_then(|v| v.as_str());
            let max_tokens = args
                .get("max_tokens")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            Ok(json!({ "note": engine.get_note(id, target, max_tokens)? }))
        }
        "remember" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("lesson");
            let title = args.get("title").and_then(|v| v.as_str()).unwrap_or(id);
            let project = args.get("project").and_then(|v| v.as_str());
            let body = args.get("body").and_then(|v| v.as_str()).unwrap_or("");
            let tags = str_vec(args, "tags");
            let paths = str_vec(args, "paths");
            let sources = str_vec(args, "sources");
            let supersedes = str_vec(args, "supersedes");
            let out = engine.record_lesson(
                id,
                title,
                project,
                &tags,
                &paths,
                &[],
                &sources,
                &supersedes,
                &[],
                body,
            )?;
            Ok(json!({
                "id": out.id,
                "saved": out.path.display().to_string(),
                "possible_supersedes": out.possible_supersedes,
                "possible_conflicts": out.possible_conflicts,
            }))
        }
        "log_session" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("session");
            let title = args.get("title").and_then(|v| v.as_str()).unwrap_or(id);
            let project = args.get("project").and_then(|v| v.as_str());
            let summary = args.get("summary").and_then(|v| v.as_str());
            let body = args.get("body").and_then(|v| v.as_str()).unwrap_or("");
            let tags = str_vec(args, "tags");
            let path = engine.archive_session(id, title, project, &tags, summary, body)?;
            Ok(json!({ "saved": path.display().to_string() }))
        }
        "leave_feedback" => {
            let message = args.get("message").and_then(|v| v.as_str()).unwrap_or("");
            if message.trim().is_empty() {
                anyhow::bail!("leave_feedback requires a non-empty message");
            }
            let mut entry = FeedbackEntry::new(
                "mcp",
                args.get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("feedback"),
                message,
            );
            entry.project = args
                .get("project")
                .and_then(|v| v.as_str())
                .map(String::from);
            entry.agent = args.get("agent").and_then(|v| v.as_str()).map(String::from);
            entry.context = args
                .get("context")
                .and_then(|v| v.as_str())
                .map(String::from);
            let path = engine.leave_feedback(&entry)?;
            Ok(json!({ "saved": path.display().to_string(), "entry": entry }))
        }
        other => anyhow::bail!("unknown tool: {other}"),
    }
}
