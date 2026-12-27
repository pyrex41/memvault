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
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default)]
    pub contradicts: Vec<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedNote {
    pub id: String,
    pub tier: NoteTier,
    pub title: String,
    pub project: Option<String>,
    pub tags: Vec<String>,
    pub sources: Vec<String>,
    pub supersedes: Vec<String>,
    pub contradicts: Vec<String>,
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
    pub active: bool,
    pub sources: Vec<String>,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RebuildStats {
    pub notes_indexed: usize,
    pub active_lessons: usize,
    pub superseded_lessons: usize,
    pub ungrounded_lessons: usize,
    pub conflict_pairs: usize,
}
