use crate::model::{Frontmatter, NoteTier, ParsedNote};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use regex::Regex;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

fn wikilink_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\[([^\[\]|#]+)(?:[#|][^\[\]]*)?\]\]").unwrap())
}

pub fn normalize_ref(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("[[")
        .and_then(|s| s.strip_suffix("]]"))
        .unwrap_or(trimmed);
    let base = stripped.split('|').next().unwrap_or(stripped);
    let base = base.split('#').next().unwrap_or(base);
    let stem = Path::new(base)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(base);
    stem.trim().to_string()
}

pub fn split_frontmatter(content: &str) -> (Option<&str>, &str) {
    let trimmed = content.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---\n") {
            return (Some(&rest[..end]), &rest[end + 5..]);
        }
        if let Some(end) = rest.find("\n---") {
            let after = &rest[end + 4..];
            if after.trim().is_empty() {
                return (Some(&rest[..end]), "");
            }
        }
    } else if let Some(rest) = trimmed.strip_prefix("---\r\n") {
        if let Some(end) = rest.find("\r\n---\r\n") {
            return (Some(&rest[..end]), &rest[end + 7..]);
        }
    }
    (None, trimmed)
}

pub fn infer_tier(rel_path: &str, fm_tier: Option<&str>) -> NoteTier {
    if let Some(t) = fm_tier {
        return NoteTier::from_str(t);
    }
    let norm = rel_path.replace('\\', "/");
    if norm.starts_with("lessons/") {
        NoteTier::Lesson
    } else if norm.starts_with("raw/sessions/") || norm.starts_with("sessions/") {
        NoteTier::Session
    } else {
        NoteTier::Other
    }
}

pub fn parse_markdown_file(vault_root: &Path, abs_path: &Path) -> Result<ParsedNote> {
    let content = fs::read_to_string(abs_path)
        .with_context(|| format!("reading {}", abs_path.display()))?;
    let rel_path = abs_path
        .strip_prefix(vault_root)
        .unwrap_or(abs_path)
        .to_string_lossy()
        .replace('\\', "/");

    let (fm_str, body) = split_frontmatter(&content);
    let fm: Frontmatter = match fm_str {
        Some(yaml) => serde_yaml::from_str(yaml)
            .with_context(|| format!("parsing YAML frontmatter in {}", rel_path))?,
        None => Frontmatter::default(),
    };

    build_note(abs_path, rel_path, fm, body)
}

pub(crate) fn build_note(
    abs_path: &Path,
    rel_path: String,
    fm: Frontmatter,
    body: &str,
) -> Result<ParsedNote> {
    let stem = abs_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("untitled")
        .to_string();

    let id = fm.id.unwrap_or_else(|| stem.clone());
    let tier = infer_tier(&rel_path, fm.tier.as_deref());

    let title = fm.title.unwrap_or_else(|| {
        body.lines()
            .find_map(|l| l.trim().strip_prefix("# ").map(|t| t.trim().to_string()))
            .unwrap_or_else(|| id.clone())
    });

    let updated_at = fm.updated_at.unwrap_or_else(|| {
        fs::metadata(abs_path)
            .and_then(|m| m.modified())
            .map(|t| DateTime::<Utc>::from(t).to_rfc3339())
            .unwrap_or_else(|_| Utc::now().to_rfc3339())
    });

    let mut wikilinks: Vec<String> = wikilink_re()
        .captures_iter(body)
        .filter_map(|cap| cap.get(1).map(|m| normalize_ref(m.as_str())))
        .filter(|s| !s.is_empty() && s != &id)
        .collect();
    wikilinks.sort();
    wikilinks.dedup();

    let sources = fm.sources.into_iter().map(|s| normalize_ref(&s)).collect();
    let supersedes = fm.supersedes.into_iter().map(|s| normalize_ref(&s)).collect();
    let contradicts = fm.contradicts.into_iter().map(|s| normalize_ref(&s)).collect();
    let assumptions = fm.assumptions.into_iter().map(|s| normalize_ref(&s)).collect();
    let aliases = fm.aliases.into_iter().map(|s| normalize_ref(&s)).collect();
    let paths: Vec<String> = fm
        .paths
        .into_iter()
        .map(|s| {
            let s = s.trim().replace('\\', "/");
            s.strip_prefix("./").unwrap_or(&s).to_string()
        })
        .filter(|s| !s.is_empty())
        .collect();
    let symbols: Vec<String> = fm
        .symbols
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    Ok(ParsedNote {
        id,
        tier,
        title,
        project: fm.project,
        summary: fm.summary,
        tags: fm.tags,
        sources,
        supersedes,
        contradicts,
        assumptions,
        aliases,
        paths,
        symbols,
        scope: fm.scope,
        statement: fm.statement,
        status: fm.status,
        valid_to: fm.valid_to,
        retract_reason: fm.retract_reason,
        tier_raw: fm.tier,
        wikilinks,
        updated_at,
        rel_path,
        abs_path: abs_path.to_path_buf(),
        body: body.trim().to_string(),
    })
}
