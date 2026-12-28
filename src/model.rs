use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteTier {
    Lesson,
    Session,
    Other,
}

impl NoteTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            NoteTier::Lesson => "lesson",
            NoteTier::Session => "session",
            NoteTier::Other => "other",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "lesson" => NoteTier::Lesson,
            "session" => NoteTier::Session,
            _ => NoteTier::Other,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Frontmatter {
    pub id: Option<String>,
    pub title: Option<String>,
    pub tier: Option<String>,
    pub project: Option<String>,
    pub summary: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default)]
    pub contradicts: Vec<String>,
    #[serde(default)]
    pub assumptions: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub symbols: Vec<String>,
    pub scope: Option<String>,
    pub statement: Option<String>,
    pub status: Option<String>,
    pub valid_to: Option<i64>,
    pub retract_reason: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedNote {
    pub id: String,
    pub tier: NoteTier,
    pub title: String,
    pub project: Option<String>,
    pub summary: Option<String>,
    pub tags: Vec<String>,
    pub sources: Vec<String>,
    pub supersedes: Vec<String>,
    pub contradicts: Vec<String>,
    pub assumptions: Vec<String>,
    pub aliases: Vec<String>,
    pub paths: Vec<String>,
    pub symbols: Vec<String>,
    pub scope: Option<String>,
    pub statement: Option<String>,
    pub status: Option<String>,
    pub valid_to: Option<i64>,
    pub retract_reason: Option<String>,
    pub tier_raw: Option<String>,
    pub wikilinks: Vec<String>,
    pub updated_at: String,
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchEngine {
    Tantivy,
    Fts5,
    Hybrid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchQuery {
    pub query: String,
    pub tier: Option<NoteTier>,
    pub project: Option<String>,
    pub include_superseded: bool,
    pub engine: SearchEngine,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    pub tier: String,
    pub title: String,
    pub project: Option<String>,
    pub rel_path: String,
    pub score: f32,
    pub lexical_score: f32,
    pub activation: f32,
    pub active: bool,
    pub live: bool,
    pub sources: Vec<String>,
    pub snippet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeNode {
    pub scope: String,
    pub level: u32,
    pub start_seq: u32,
    pub span: u32,
    pub summary: String,
    pub char_len: usize,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingCompaction {
    pub scope: String,
    pub kind: String, // "leaf" | "merge"
    pub level: u32,
    pub start_seq: u32,
    pub span: u32,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEntry {
    pub scope: String,
    pub level: u32,
    pub start_seq: u32,
    pub span: u32,
    pub session_id: Option<String>,
    pub has_summary: bool,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RebuildStats {
    pub notes_indexed: usize,
    pub active_lessons: usize,
    pub superseded_lessons: usize,
    pub ungrounded_lessons: usize,
    pub conflict_pairs: usize,
    pub pending_compactions: usize,
    pub live_facts: usize,
    pub atms_conflicts: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum VaultMode {
    Raw,
    #[default]
    Simple,
    Full,
}

impl VaultMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            VaultMode::Raw => "raw",
            VaultMode::Simple => "simple",
            VaultMode::Full => "full",
        }
    }
}
