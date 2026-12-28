//! Hierarchical folder context strings loaded from `<vault>/_context.yaml`.
//!
//! Maps vault-relative folder prefixes to short descriptions and resolves the
//! matching ancestor chain (shallowest -> deepest, joined by `" · "`) for any
//! note path without mutating Markdown or `.mem/views.db`.

use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const CONTEXT_FILE: &str = "_context.yaml";

#[derive(Debug, Clone, Default)]
pub struct VaultContext {
    pub entries: BTreeMap<String, String>,
}

fn normalize_prefix(raw: &str) -> String {
    let norm = raw.trim().replace('\\', "/");
    let norm = norm.strip_prefix("./").unwrap_or(&norm);
    norm.trim_matches('/').to_string()
}

fn normalize_rel_path(raw: &str) -> String {
    let norm = raw.trim().replace('\\', "/");
    let norm = norm.strip_prefix("./").unwrap_or(&norm);
    norm.trim_start_matches('/').to_string()
}

impl VaultContext {
    pub fn file_path(vault_root: &Path) -> PathBuf {
        vault_root.join(CONTEXT_FILE)
    }

    /// Load `<vault>/_context.yaml`. Missing file returns an empty context map.
    pub fn load(vault_root: &Path) -> Result<Self> {
        let path = Self::file_path(vault_root);
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        if raw.trim().is_empty() {
            return Ok(Self::default());
        }
        let parsed: BTreeMap<String, String> = serde_yaml::from_str(&raw)
            .with_context(|| format!("parsing YAML in {}", path.display()))?;
        let mut entries = BTreeMap::new();
        for (k, v) in parsed {
            let desc = v.trim().to_string();
            if !desc.is_empty() {
                entries.insert(normalize_prefix(&k), desc);
            }
        }
        Ok(Self { entries })
    }

    /// Save context entries back to `<vault>/_context.yaml`.
    pub fn save(&self, vault_root: &Path) -> Result<PathBuf> {
        let path = Self::file_path(vault_root);
        let yaml = serde_yaml::to_string(&self.entries)
            .context("serializing _context.yaml")?;
        fs::write(&path, yaml).with_context(|| format!("writing {}", path.display()))?;
        Ok(path)
    }

    /// Upsert a normalized folder prefix description.
    pub fn add(&mut self, prefix: &str, description: &str) {
        let key = normalize_prefix(prefix);
        self.entries.insert(key, description.trim().to_string());
    }

    /// Resolve all ancestor prefix descriptions matching `rel_path` on segment
    /// boundaries, ordered shallowest -> deepest and joined with `" · "`.
    pub fn resolve(&self, rel_path: &str) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let norm_path = normalize_rel_path(rel_path);
        let mut matched: Vec<(usize, &str, &str)> = Vec::new();
        for (prefix, desc) in &self.entries {
            let is_match = if prefix.is_empty() || prefix == "." {
                true
            } else {
                norm_path == *prefix || norm_path.starts_with(&format!("{prefix}/"))
            };
            if is_match {
                let depth = if prefix.is_empty() || prefix == "." {
                    0
                } else {
                    prefix.split('/').filter(|s| !s.is_empty()).count()
                };
                matched.push((depth, prefix.as_str(), desc.as_str()));
            }
        }
        if matched.is_empty() {
            return None;
        }
        matched.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
        let parts: Vec<&str> = matched.into_iter().map(|(_, _, d)| d).collect();
        Some(parts.join(" · "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_inherits_nested_prefixes_and_respects_segment_boundaries() {
        let mut ctx = VaultContext::default();
        ctx.add("", "Vault root");
        ctx.add("lessons", "Distilled notes");
        ctx.add("lessons/rust", "Rust systems rules");
        ctx.add("lessons/rust/ffi", "C ABI safety");

        assert_eq!(
            ctx.resolve("lessons/rust/ffi.md").as_deref(),
            Some("Vault root · Distilled notes · Rust systems rules")
        );
        assert_eq!(
            ctx.resolve("./lessons\\rust\\ffi\\ptr.md").as_deref(),
            Some("Vault root · Distilled notes · Rust systems rules · C ABI safety")
        );
        // Must NOT match `lessons` for `lessons-old/a.md`.
        assert_eq!(
            ctx.resolve("lessons-old/a.md").as_deref(),
            Some("Vault root")
        );
    }

    #[test]
    fn resolve_returns_none_when_empty_or_unmatched() {
        let mut ctx = VaultContext::default();
        assert_eq!(ctx.resolve("lessons/a.md"), None);
        ctx.add("lessons", "Distilled notes");
        assert_eq!(ctx.resolve("lessons-old/a.md"), None);
    }
}
