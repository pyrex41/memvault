use anyhow::Result;
use memvault::{
    archive,
    ingest::ingest,
    model::{SearchEngine, SearchQuery},
    vault::VaultEngine,
};
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

const FIRST: &str = "{\"role\":\"user\",\"content\":\"lunar orbit\"}\n";
const NEXT: &str = "{\"role\":\"assistant\",\"content\":\"telemetry\"}\n";

fn hits(vault: &VaultEngine, query: &str, engine: SearchEngine) -> Result<usize> {
    Ok(vault
        .search(&SearchQuery {
            query: query.into(),
            tier: None,
            project: Some("space".into()),
            include_superseded: false,
            engine,
            limit: 20,
        })?
        .len())
}

#[test]
fn recursive_ingest_skips_unchanged_retries_partial_files_and_updates_both_indexes() -> Result<()> {
    let dir = tempdir()?;
    let source = dir.path().join("incoming");
    let vault = VaultEngine::new(dir.path().join("vault"));
    fs::create_dir_all(source.join("sub"))?;
    let log = source.join("sub/chat.jsonl");
    fs::write(&log, FIRST)?;
    fs::write(source.join("duplicate.jsonl"), FIRST)?;
    fs::write(source.join("ignore.txt"), "not json")?;
    let scan = || ingest(&vault, &source, Some("space"), false);
    let first = scan()?;
    assert!(first.rebuilt);
    assert_eq!((first.processed, first.indexed), (2, 1));
    let before = fs::read(vault.mem_dir().join("ingest.json"))?;
    let idle = scan()?;
    assert_eq!((idle.unchanged, idle.indexed, idle.rebuilt), (2, 0, false));
    assert_eq!(before, fs::read(vault.mem_dir().join("ingest.json"))?);
    fs::write(&log, format!("{FIRST}{{"))?;
    fs::write(
        source.join("other.json"),
        r#"{"role":"user","content":"beacon"}"#,
    )?;
    let partial = scan()?;
    assert_eq!(
        (partial.failed, partial.indexed, partial.rebuilt),
        (1, 1, false)
    );
    assert_eq!(hits(&vault, "beacon", SearchEngine::Hybrid)?, 1);
    assert_eq!(scan()?.failed, 1);
    fs::write(&log, format!("{FIRST}{NEXT}"))?;
    let resumed = scan()?;
    assert_eq!(
        (
            resumed.failed,
            resumed.unchanged,
            resumed.indexed,
            resumed.rebuilt
        ),
        (0, 2, 1, false)
    );
    assert_eq!(archive::verify(&vault.root)?.len(), 3);
    ingest(&vault, &source, Some("space"), true)?;
    for backend in [
        SearchEngine::Fts5,
        SearchEngine::Tantivy,
        SearchEngine::Hybrid,
    ] {
        assert_eq!(hits(&vault, "telemetry", backend)?, 1);
    }
    fs::remove_file(log)?;
    assert_eq!(scan()?.indexed, 0);
    fs::remove_dir_all(vault.mem_dir())?;
    assert!(scan()?.rebuilt);
    assert_eq!(hits(&vault, "telemetry", SearchEngine::Hybrid)?, 1);
    assert!(ingest(&vault, &vault.root, None, false).is_err());
    Ok(())
}

#[test]
fn interrupted_index_recovers_even_after_source_rotation() -> Result<()> {
    let dir = tempdir()?;
    let vault = VaultEngine::new(dir.path().join("vault"));
    let source = dir.path().join("source");
    fs::create_dir(&source)?;
    ingest(&vault, &source, Some("space"), false)?;
    fs::write(source.join("log.jsonl"), NEXT)?;
    // Corrupt the disposable search metadata to simulate an index failure.
    let meta = vault.mem_dir().join("tantivy/meta.json");
    let saved = fs::read(&meta)?;
    fs::write(&meta, "{")?;
    assert!(ingest(&vault, &source, Some("space"), false).is_err());
    assert!(vault.mem_dir().join("ingest.pending").exists());
    fs::remove_file(source.join("log.jsonl"))?;
    fs::write(&meta, saved)?;
    assert!(ingest(&vault, &source, Some("space"), false)?.rebuilt);
    assert_eq!(hits(&vault, "telemetry", SearchEngine::Hybrid)?, 1);
    assert!(!vault.mem_dir().join("ingest.pending").exists());
    Ok(())
}

fn plan(vault: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_memvault"));
    command.arg("--vault").arg(vault).arg("backup-plan");
    command
}

#[test]
fn backup_inventory_round_trip_detects_missing_snapshots_and_metadata_edits() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path().join("original");
    let other = dir.path().join("recovered");
    let log = dir.path().join("input.jsonl");
    assert!(!plan(&root).output()?.status.success());
    for body in [FIRST, NEXT] {
        fs::write(&log, body)?;
        archive::save(&root, &log, Some("space".into()))?;
    }
    let output = plan(&root).output()?;
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(json["files"].as_array().unwrap().len(), 4);
    assert!(!json.to_string().contains("telemetry"));
    let inventory = dir.path().join("inventory.json");
    fs::write(&inventory, &output.stdout)?;
    let check = || {
        plan(&other)
            .arg("--check")
            .arg(&inventory)
            .output()
            .map(|o| o.status.success())
    };
    for file in json["files"].as_array().unwrap() {
        let rel = file["path"].as_str().unwrap();
        let dest = other.join(rel);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::copy(root.join(rel), dest)?;
    }
    assert!(check()?);
    let manifest = &json["files"][0]["path"].as_str().unwrap();
    let dest = other.join(manifest);
    fs::write(&dest, fs::read_to_string(&dest)?.replace("space", "other"))?;
    assert!(!check()?);
    fs::remove_dir_all(dest.parent().unwrap())?;
    assert_eq!(archive::verify(&other)?.len(), 1);
    assert!(!check()?);
    Ok(())
}

#[test]
#[cfg(unix)]
fn backup_rejects_symlinked_files() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let source = root.join("input.jsonl");
    fs::write(&source, FIRST)?;
    let entry = archive::save(root, &source, None)?;
    let path = root
        .join("raw/sessions/archive")
        .join(entry.id)
        .join("session.jsonl");
    fs::remove_file(&path)?;
    std::os::unix::fs::symlink(source, path)?;
    assert!(archive::backup_plan(root).is_err());
    Ok(())
}
