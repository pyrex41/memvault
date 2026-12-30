use memvault::{
    archive,
    model::{SearchEngine, SearchQuery},
    vault::VaultEngine,
};
use std::fs;
use tempfile::tempdir;

fn query(text: &str, engine: SearchEngine) -> SearchQuery {
    SearchQuery {
        query: text.into(),
        tier: None,
        project: Some("space".into()),
        limit: 10,
        include_superseded: false,
        engine,
    }
}

#[test]
fn json_and_jsonl_round_trip_without_the_index() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let engine = VaultEngine::new(root);
    let json = root.join("chat.json");
    let jsonl = root.join("chat.jsonl");
    let data = r#"{"messages":[{"role":"user","content":"where is lunarprobe?"},{"role":"assistant","content":[{"text":"in orbit"}]}],"unknown":{"vendor":42}}"#;
    let lines =
        "{\"type\":\"meta\"}\r\n{\"message\":{\"role\":\"user\",\"content\":\"telemetry 🌙\"}}\r\n";
    fs::write(&json, data)?;
    fs::write(&jsonl, lines)?;
    let first = archive::save(root, &json, Some("space".into()))?;
    let second = archive::save(root, &jsonl, Some("space".into()))?;
    assert_eq!(archive::save(root, &json, None)?.id, first.id);
    assert!(archive::save(root, &json, Some("other".into())).is_err());
    assert_eq!(archive::verify(root)?.len(), 2);
    fs::remove_file(&json)?;
    fs::remove_file(&jsonl)?;
    assert_eq!(engine.rebuild()?.notes_indexed, 2);
    fs::remove_dir_all(root.join(".mem"))?;
    archive::restore(root, &first.id, &json)?;
    archive::restore(root, &second.id, &jsonl)?;
    assert_eq!(fs::read_to_string(&json)?, data);
    assert_eq!(fs::read_to_string(&jsonl)?, lines);
    assert!(archive::restore(root, &first.id, &jsonl).is_err());
    assert_eq!(fs::read_to_string(&jsonl)?, lines);
    assert!(archive::restore(root, "../outside", &jsonl).is_err());
    engine.rebuild()?;
    for backend in [
        SearchEngine::Fts5,
        SearchEngine::Hybrid,
        SearchEngine::Tantivy,
    ] {
        let hits = engine.search(&query("lunarprobe", backend))?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, first.id);
        assert!(hits[0].rel_path.ends_with(".json"));
    }
    let targeted = engine
        .get_note(&first.id, Some("lunarprobe"), Some(4))?
        .unwrap();
    assert_eq!(targeted["body"], targeted["slice"]["assembled"]);
    assert!(targeted["body"].as_str().unwrap().chars().count() <= 16);
    let slice = engine.slice_session(&second.id, "telemetry", 12, 1)?;
    assert!(slice.assembled.contains("telemetry 🌙"));
    Ok(())
}

#[test]
fn malformed_input_and_corruption_are_visible() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let source = root.join("input.jsonl");
    let event = r#"{"role":"user","content":"hello"}"#;
    fs::write(&source, format!("{event}\n{{"))?;
    assert!(archive::save(root, &source, None).is_err());
    assert!(archive::verify(root)?.is_empty());
    fs::write(&source, event)?;
    let entry = archive::save(root, &source, None)?;
    let raw = root
        .join("raw/sessions/archive")
        .join(&entry.id)
        .join("session.jsonl");
    fs::write(raw, event.replace("hello", "world"))?;
    assert!(archive::verify(root).is_err());
    assert!(archive::save(root, &source, None).is_err());
    assert!(archive::restore(root, &entry.id, &root.join("bad")).is_err());
    assert!(!root.join("bad").exists());
    Ok(())
}

#[test]
fn retractions_restore_the_nearest_supported_revision() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let engine = VaultEngine::new(root);
    engine.init_layout()?;
    for (id, attrs) in [
        ("original", ""),
        ("middle", "supersedes: [original]\nassumptions: [first]\n"),
        ("latest", "supersedes: [middle]\nassumptions: [second]\n"),
    ] {
        fs::write(
            root.join(format!("lessons/{id}.md")),
            format!("---\nid: {id}\nproject: space\n{attrs}---\n\nroutingrule {id}"),
        )?;
    }
    let check = |expected: &str| -> anyhow::Result<()> {
        for kind in ["active", "project", "ungrounded"] {
            let rows = engine.list_view(kind, Some("space"))?;
            assert_eq!(rows.len(), 1, "{kind}: {rows:?}");
            assert_eq!(rows[0]["id"], expected, "{kind}");
        }
        let hits = engine.search(&query("routingrule", SearchEngine::Hybrid))?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, expected);
        assert!(hits[0].active && hits[0].live);
        assert!(fs::read_to_string(root.join("_views/active-lessons.md"))?
            .contains(&format!("[[{expected}]]")));
        Ok(())
    };
    engine.rebuild()?;
    check("latest")?;
    engine.retract_assumption("first", "revised")?;
    check("latest")?;
    engine.retract_assumption("second", "withdrawn")?;
    check("original")?;
    fs::remove_dir_all(root.join(".mem"))?;
    assert_eq!(engine.rebuild()?.active_lessons, 1);
    check("original")?;
    Ok(())
}

#[test]
fn long_fts_snippets_preserve_stemmed_matches() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let engine = VaultEngine::new(dir.path());
    engine.init_layout()?;
    let body = format!("{} landing", "🌒 orbit ".repeat(5000));
    fs::write(
        dir.path().join("raw/sessions/flight.md"),
        format!("---\nproject: space\n---\n{body}"),
    )?;
    engine.rebuild()?;
    let hits = engine.search(&query("land", SearchEngine::Fts5))?;
    assert!(hits[0].snippet.contains("[landing]"));
    assert!(hits[0].snippet.chars().count() < 300);
    Ok(())
}

#[test]
fn batch_archive_keeps_valid_snapshots_and_reports_failures() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    fs::write(root.join("bad.json"), "{")?;
    fs::write(
        root.join("good.json"),
        r#"[{"role":"user","content":"hello"}]"#,
    )?;
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_memvault"))
        .current_dir(root)
        .args([
            "--vault",
            ".",
            "archive-session",
            "bad.json",
            "good.json",
            "--no-rebuild",
        ])
        .output()?;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("bad.json"));
    let saved: Vec<archive::Entry> = serde_json::from_slice(&result.stdout)?;
    assert_eq!(saved.len(), 1);
    assert_eq!(archive::verify(root)?[0].id, saved[0].id);
    assert!(!root.join(".mem").exists());
    Ok(())
}
