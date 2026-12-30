//! Poll an explicit source tree. A checkpoint certifies both indexes committed.
use crate::{archive, vault::VaultEngine};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::SystemTime,
};
use walkdir::WalkDir;

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    bytes: u64,
    modified: SystemTime,
    id: String,
    project: Option<String>,
    jsonl: bool,
}

#[derive(Default, Serialize)]
pub struct Report {
    pub unchanged: usize,
    pub processed: usize,
    pub indexed: usize,
    pub failed: usize,
    pub rebuilt: bool,
}

pub fn ingest(
    vault: &VaultEngine,
    source: &Path,
    project: Option<&str>,
    rescan: bool,
) -> Result<Report> {
    let source = source.canonicalize().context("opening source directory")?;
    ensure!(source.is_dir(), "expected a source directory");
    vault.init_layout()?;
    let root = vault.root.canonicalize()?;
    ensure!(
        !root.starts_with(&source),
        "choose a source directory separate from the vault root"
    );
    for reserved in [archive::ARCHIVE, ".mem", "_views", ".git"] {
        ensure!(
            !source.starts_with(root.join(reserved)),
            "cannot ingest vault internals"
        );
    }
    let cache = vault.mem_dir();
    let lock = fs::File::options()
        .create(true)
        .append(true)
        .open(cache.join("ingest.lock"))?;
    lock.try_lock().context("another ingestion is running")?;
    let state = cache.join("ingest.json");
    // If interrupted after publishing a snapshot, recover it even if the
    // source has since rotated out of the watched folder.
    let pending = cache.join("ingest.pending");
    let bootstrap = pending.try_exists()? || !state.try_exists()? || !vault.indexes_exist();
    let mut started = false;
    let mut done: BTreeMap<String, Checkpoint> = if bootstrap {
        BTreeMap::new()
    } else {
        serde_json::from_reader(fs::File::open(&state)?)?
    };
    let mut report = Report::default();
    let mut changed = BTreeSet::new();
    let archive_dir = root.join(archive::ARCHIVE);
    let entries = WalkDir::new(&source)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| e.path() != archive_dir && e.file_name() != ".git");
    for item in entries {
        let entry = match item {
            Err(error) => {
                report.failed += 1;
                eprintln!("{error}");
                continue;
            }
            Ok(e) => e,
        };
        let path = entry.path();
        if !entry.file_type().is_file()
            || !matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("json" | "jsonl")
            )
        {
            continue;
        }
        let result = (|| -> Result<()> {
            let meta = entry.metadata()?;
            let modified = meta.modified()?;
            let key = blake3::hash(path.as_os_str().as_encoded_bytes())
                .to_hex()
                .to_string();
            let previous = done.get(&key);
            if !rescan
                && previous.is_some_and(|p| {
                    p.bytes == meta.len()
                        && p.modified == modified
                        && p.project.as_deref() == project
                        && archive_dir.join(&p.id).join("manifest.json").is_file()
                        && archive_dir
                            .join(&p.id)
                            .join(if p.jsonl {
                                "session.jsonl"
                            } else {
                                "session.json"
                            })
                            .is_file()
                })
            {
                report.unchanged += 1;
                return Ok(());
            }
            if !started {
                fs::File::create(&pending)?.sync_all()?;
                started = true;
            }
            let saved = archive::save(&root, path, project.map(str::to_owned))?;
            if previous.is_none_or(|p| p.id != saved.id) || rescan {
                changed.insert(saved.id.clone());
            }
            done.insert(
                key,
                Checkpoint {
                    bytes: saved.bytes as u64,
                    modified,
                    id: saved.id,
                    project: project.map(str::to_owned),
                    jsonl: saved.jsonl,
                },
            );
            report.processed += 1;
            Ok(())
        })();
        if let Err(error) = result {
            report.failed += 1;
            eprintln!("{}: {error:#}", path.display());
        }
    }

    if bootstrap {
        vault.rebuild()?;
        report.rebuilt = true;
    } else if !changed.is_empty() {
        let notes = changed
            .iter()
            .map(|id| archive::load_note(&root, id.clone()))
            .collect::<Result<Vec<_>>>()?;
        vault.index_notes(&notes, false)?;
    }
    report.indexed = changed.len();
    if bootstrap || report.processed > 0 {
        let mut temp = tempfile::NamedTempFile::new_in(cache)?;
        serde_json::to_writer(&mut temp, &done)?;
        temp.as_file().sync_all()?;
        temp.persist(state)?;
    }
    if pending.try_exists()? {
        fs::remove_file(pending)?;
    }
    Ok(report)
}
