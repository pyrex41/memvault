use crate::vault::VaultEngine;
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

pub const FEEDBACK_DIR: &str = "_feedback";
pub const FEEDBACK_FILE: &str = "usage-log.md";

const HEADER: &str = "# memvault usage & feedback log\n\n\
    Append-only breadcrumbs from agents and humans. Leave one with \
    `memvault feedback \"...\"`, the `leave_feedback` MCP tool, or \
    `POST /feedback`.\n";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedbackEntry {
    pub ts: String,
    pub kind: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    pub message: String,
}

impl FeedbackEntry {
    pub fn new(source: &str, kind: &str, message: impl Into<String>) -> Self {
        Self {
            ts: Utc::now().to_rfc3339(),
            kind: kind.to_string(),
            source: source.to_string(),
            agent: None,
            project: None,
            context: None,
            message: message.into(),
        }
    }

    fn clean(value: &str) -> String {
        value.replace('\n', " ").replace('\r', " ")
    }

    fn render(&self) -> String {
        let mut md = format!("\n## {} · {} · {}\n", self.ts, self.kind, self.source);
        if let Some(ref agent) = self.agent {
            md.push_str(&format!("- agent: {}\n", Self::clean(agent)));
        }
        if let Some(ref project) = self.project {
            md.push_str(&format!("- project: {}\n", Self::clean(project)));
        }
        if let Some(ref context) = self.context {
            md.push_str(&format!("- context: {}\n", Self::clean(context)));
        }
        md.push_str(&format!("\n{}\n", self.message.trim()));
        md
    }
}

impl VaultEngine {
    pub fn feedback_path(&self) -> PathBuf {
        self.root.join(FEEDBACK_DIR).join(FEEDBACK_FILE)
    }

    pub fn leave_feedback(&self, entry: &FeedbackEntry) -> Result<PathBuf> {
        let path = self.feedback_path();
        let dir = path.parent().expect("feedback path has a parent");
        fs::create_dir_all(dir)?;

        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        if file.metadata()?.len() == 0 {
            file.write_all(HEADER.as_bytes())?;
        }
        file.write_all(entry.render().as_bytes())?;
        Ok(path)
    }

    pub fn read_feedback(&self, limit: Option<usize>) -> Result<Vec<FeedbackEntry>> {
        let path = self.feedback_path();
        let content = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };

        let mut entries = Vec::new();
        for chunk in content.split("\n## ").skip(1) {
            let mut lines = chunk.lines();
            let header = lines.next().unwrap_or("");
            let mut parts = header.split(" · ");
            let ts = parts.next().unwrap_or("").trim().to_string();
            let kind = parts.next().unwrap_or("feedback").trim().to_string();
            let source = parts.next().unwrap_or("unknown").trim().to_string();

            let mut agent = None;
            let mut project = None;
            let mut context = None;
            let mut body = Vec::new();
            for line in lines {
                if let Some(rest) = line.strip_prefix("- agent: ") {
                    agent = Some(rest.to_string());
                } else if let Some(rest) = line.strip_prefix("- project: ") {
                    project = Some(rest.to_string());
                } else if let Some(rest) = line.strip_prefix("- context: ") {
                    context = Some(rest.to_string());
                } else {
                    body.push(line);
                }
            }
            entries.push(FeedbackEntry {
                ts,
                kind,
                source,
                agent,
                project,
                context,
                message: body.join("\n").trim().to_string(),
            });
        }

        if let Some(n) = limit {
            let start = entries.len().saturating_sub(n);
            entries = entries.split_off(start);
        }
        Ok(entries)
    }
}
