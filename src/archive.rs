//! Immutable local snapshots. The search index is disposable, the archive is not.
use crate::{
    import::extract_text,
    model::{Frontmatter, ParsedNote},
    parser::build_note,
};
use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, io::Write, path::Path};

pub(crate) const ARCHIVE: &str = "raw/sessions/archive";

#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub project: Option<String>,
    pub updated_at: String,
    pub jsonl: bool,
    pub bytes: usize,
}

impl Entry {
    pub(crate) fn file(&self) -> &'static str {
        if self.jsonl {
            "session.jsonl"
        } else {
            "session.json"
        }
    }
}

fn transcript(raw: &[u8], jsonl: bool) -> Result<(String, Option<String>)> {
    let mut turns = Vec::new();
    let mut timestamp = None;
    let mut add = |event: &Value| {
        let msg = event
            .get("message")
            .or_else(|| event.get("payload"))
            .unwrap_or(event);
        let role = msg["role"].as_str().or_else(|| event["type"].as_str());
        let Some(role @ ("user" | "assistant" | "system" | "tool")) = role else {
            return;
        };
        let text = extract_text(msg.get("content").or_else(|| msg.get("text")));
        if !text.trim().is_empty() {
            if let Some(ts) = event["timestamp"]
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            {
                timestamp = Some(ts.with_timezone(&Utc).to_rfc3339());
            }
            turns.push(format!("### {}\n\n{}", role.to_uppercase(), text.trim()));
        }
    };
    if jsonl {
        for (i, line) in std::str::from_utf8(raw)?.lines().enumerate() {
            if !line.trim().is_empty() {
                let event: Value = serde_json::from_str(line)
                    .with_context(|| format!("invalid JSONL line {}", i + 1))?;
                ensure!(event.is_object(), "expected object on line {}", i + 1);
                add(&event);
            }
        }
    } else {
        let doc: Value = serde_json::from_slice(raw)?;
        let events = doc
            .as_array()
            .or_else(|| doc["messages"].as_array())
            .or_else(|| doc["turns"].as_array());
        if let Some(events) = events {
            for event in events {
                add(event);
            }
        } else {
            add(&doc);
        }
    }
    ensure!(!turns.is_empty(), "no readable session turns");
    Ok((turns.join("\n\n"), timestamp))
}

fn digest(raw: &[u8]) -> String {
    format!("session-{}", blake3::hash(raw).to_hex())
}

struct Snapshot {
    entry: Entry,
    manifest: Vec<u8>,
    raw: Vec<u8>,
}

fn read(root: &Path, id: &str) -> Result<Snapshot> {
    ensure!(
        id.strip_prefix("session-")
            .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())),
        "invalid archive id"
    );
    let dir = root.join(ARCHIVE).join(id);
    ensure!(
        dir.symlink_metadata()?.is_dir(),
        "invalid snapshot directory"
    );
    let read_file = |name: &str| -> Result<Vec<u8>> {
        let file = dir.join(name);
        ensure!(
            file.symlink_metadata()?.is_file(),
            "expected a regular archive file"
        );
        Ok(fs::read(file)?)
    };
    let manifest = read_file("manifest.json")?;
    let entry: Entry = serde_json::from_slice(&manifest)?;
    let raw = read_file(entry.file())?;
    ensure!(
        entry.id == id && digest(&raw) == id && raw.len() == entry.bytes,
        "archive integrity check failed for {id}"
    );
    Ok(Snapshot {
        entry,
        manifest,
        raw,
    })
}

pub fn save(root: &Path, source: &Path, project: Option<String>) -> Result<Entry> {
    let jsonl = match source.extension().and_then(|x| x.to_str()) {
        Some("jsonl") => true,
        Some("json") => false,
        _ => bail!("expected .json or .jsonl"),
    };
    let before = source.metadata()?;
    ensure!(before.is_file(), "expected a regular file");
    let raw = fs::read(source)?;
    let after = source.metadata()?;
    ensure!(
        before.len() == raw.len() as u64
            && after.len() == before.len()
            && before.modified()? == after.modified()?,
        "source changed while reading"
    );
    let id = digest(&raw);
    let parent = root.join(ARCHIVE);
    let dest = parent.join(&id);
    if dest.try_exists()? {
        let existing = read(root, &id)?.entry;
        ensure!(
            project.is_none() || existing.project == project,
            "snapshot already exists with different project metadata"
        );
        return Ok(existing);
    }
    let (_, timestamp) = transcript(&raw, jsonl)?;
    let entry = Entry {
        id,
        project,
        jsonl,
        bytes: raw.len(),
        updated_at: timestamp.unwrap_or_else(|| Utc::now().to_rfc3339()),
    };
    fs::create_dir_all(&parent)?;
    let stage = tempfile::Builder::new()
        .prefix(".pending-")
        .tempdir_in(&parent)?;
    write_file(&stage.path().join(entry.file()), &raw)?;
    write_file(
        &stage.path().join("manifest.json"),
        &serde_json::to_vec_pretty(&entry)?,
    )?;
    fs::rename(stage.path(), dest)?;
    Ok(entry)
}

fn write_file(path: &Path, data: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

pub fn restore(root: &Path, id: &str, output: &Path) -> Result<()> {
    let raw = read(root, id)?.raw;
    let mut temp = tempfile::NamedTempFile::new_in(output.parent().unwrap_or(Path::new(".")))?;
    temp.write_all(&raw)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(output)?;
    Ok(())
}

fn ids(root: &Path) -> Result<Vec<String>> {
    let dir = root.join(ARCHIVE);
    let mut ids = Vec::new();
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("session-") {
                ensure!(
                    entry.file_type()?.is_dir(),
                    "invalid archive directory {name}"
                );
                ids.push(name);
            }
        }
    }
    ids.sort();
    Ok(ids)
}

pub fn verify(root: &Path) -> Result<Vec<Entry>> {
    ids(root)?
        .into_iter()
        .map(|id| {
            read(root, &id)
                .map(|snapshot| snapshot.entry)
                .with_context(|| format!("checking {id}"))
        })
        .collect()
}

pub(crate) fn scan(root: &Path) -> Result<Vec<ParsedNote>> {
    ids(root)?
        .into_iter()
        .map(|id| load_note(root, id))
        .collect()
}

pub(crate) fn load_note(root: &Path, id: String) -> Result<ParsedNote> {
    let Snapshot { entry, raw, .. } = read(root, &id).with_context(|| format!("loading {id}"))?;
    let (body, _) = transcript(&raw, entry.jsonl)?;
    let rel = format!("{ARCHIVE}/{id}/{}", entry.file());
    let fm = Frontmatter {
        title: Some(format!("Session {} ({})", &id[8..20], entry.updated_at)),
        id: Some(id),
        project: entry.project,
        tier: Some("session".into()),
        updated_at: Some(entry.updated_at),
        tags: vec!["archived".into()],
        ..Default::default()
    };
    build_note(&root.join(&rel), rel, fm, &body)
}

/// Describe the exact input for an external backup tool. No secrets or commands
/// are accepted here and no network or encryption operations are performed.
pub fn backup_plan(root: &Path) -> Result<serde_json::Value> {
    ensure!(root.join(ARCHIVE).is_dir(), "no session archive found");
    let mut files = Vec::new();
    for id in ids(root)? {
        let Snapshot {
            entry, manifest, ..
        } = read(root, &id).with_context(|| format!("checking {id}"))?;
        files.push(serde_json::json!({
            "path": format!("{ARCHIVE}/{id}/manifest.json"),
            "bytes": manifest.len(),
            "blake3": blake3::hash(&manifest).to_hex().to_string()
        }));
        // read() already compared the transcript digest with the snapshot ID.
        files.push(serde_json::json!({
            "path": format!("{ARCHIVE}/{id}/{}",entry.file()),
            "bytes": entry.bytes,
            "blake3": id.trim_start_matches("session-")
        }));
    }
    ensure!(!files.is_empty(), "session archive is empty");
    Ok(serde_json::json!({
        "version": 1,
        "scope": "session-archive",
        "encryption": "external-unconfigured",
        "remote_storage": "external-unconfigured",
        "files": files
    }))
}
