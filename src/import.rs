use crate::vault::VaultEngine;
use anyhow::{Context, Result};
use chrono::Utc;
use serde_json::Value;
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

/// Import Claude Code JSONL session logs (single `.jsonl` file or directory tree)
/// into `raw/sessions/YYYY/MM/<id>.md` as readable Markdown transcripts.
pub fn import_claude_jsonl(
    engine: &VaultEngine,
    source_path: &Path,
    project: Option<&str>,
) -> Result<Vec<String>> {
    let mut files = Vec::new();
    if source_path.is_file() {
        files.push(source_path.to_path_buf());
    } else {
        for entry in WalkDir::new(source_path).into_iter().filter_map(|e| e.ok()) {
            if entry.file_type().is_file()
                && entry.path().extension().and_then(|s| s.to_str()) == Some("jsonl")
            {
                files.push(entry.path().to_path_buf());
            }
        }
    }

    let mut imported_ids = Vec::new();
    for file in files {
        let raw = fs::read_to_string(&file)
            .with_context(|| format!("reading Claude JSONL {}", file.display()))?;
        let mut turns = Vec::new();
        let mut first_ts: Option<String> = None;

        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if first_ts.is_none() {
                first_ts = v
                    .get("timestamp")
                    .and_then(|t| t.as_str())
                    .map(|s| s.to_string());
            }
            let role = v
                .get("message")
                .and_then(|m| m.get("role"))
                .and_then(|r| r.as_str())
                .or_else(|| v.get("type").and_then(|r| r.as_str()))
                .unwrap_or("");

            if role != "user" && role != "assistant" {
                continue;
            }

            let content = v
                .get("message")
                .and_then(|m| m.get("content"))
                .or_else(|| v.get("content"));

            let text = extract_text(content);
            if !text.trim().is_empty() {
                turns.push(format!("### {}\n\n{}\n", role.to_uppercase(), text.trim()));
            }
        }

        if turns.is_empty() {
            continue;
        }

        let stem = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("imported-session");
        let id = format!("claude-{stem}");
        let ts = first_ts.unwrap_or_else(|| Utc::now().to_rfc3339());
        let year = ts.get(0..4).unwrap_or("2026");
        let month = ts.get(5..7).unwrap_or("01");

        let dir = engine
            .root
            .join("raw")
            .join("sessions")
            .join(year)
            .join(month);
        fs::create_dir_all(&dir)?;
        let target = dir.join(format!("{id}.md"));

        let mut md = format!(
            "---\nid: {id}\ntier: session\ntitle: \"Imported Claude session {stem}\"\nupdated_at: \"{ts}\"\n"
        );
        if let Some(p) = project {
            md.push_str(&format!("project: {p}\n"));
        }
        md.push_str("tags: [imported, claude-code]\n---\n\n");
        md.push_str(&turns.join("\n"));

        fs::write(&target, md)?;
        imported_ids.push(id);
    }

    if !imported_ids.is_empty() {
        engine.rebuild()?;
    }

    Ok(imported_ids)
}

pub(crate) fn extract_text(content: Option<&Value>) -> String {
    let Some(c) = content else {
        return String::new();
    };
    if let Some(s) = c.as_str() {
        return s.to_string();
    }
    if let Some(arr) = c.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                parts.push(t.to_string());
            } else if let Some(name) = item.get("name").and_then(|v| v.as_str()) {
                parts.push(format!("[tool_use: {name}]"));
            }
        }
        return parts.join("\n");
    }
    String::new()
}
