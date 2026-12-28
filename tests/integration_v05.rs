use memvault::feedback::FeedbackEntry;
use memvault::model::{NoteTier, SearchEngine, SearchQuery};
use memvault::vault::VaultEngine;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_vault(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "memvault-v05-{label}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn unified_search_hides_transitively_superseded_and_lists_recent_when_empty() {
    let dir = temp_vault("search");
    let engine = VaultEngine::new(&dir);
    engine.init_layout().unwrap();

    engine
        .archive_session(
            "s-wal",
            "WAL session",
            Some("memvault"),
            &["sqlite".into()],
            Some("Enabled sqlite WAL mode and busy_timeout."),
            "### USER\nWe fixed SQLITE_BUSY by turning on WAL mode in sqlite.",
        )
        .unwrap();

    engine
        .record_lesson(
            "l1",
            "Old sqlite note",
            Some("memvault"),
            &["sqlite".into()],
            &[],
            &[],
            &["s-wal".into()],
            &[],
            &[],
            "Early sqlite WAL guidance.",
        )
        .unwrap();
    engine
        .record_lesson(
            "l2",
            "Middle sqlite note",
            Some("memvault"),
            &["sqlite".into()],
            &[],
            &[],
            &["s-wal".into()],
            &["l1".into()],
            &[],
            "Updated sqlite WAL guidance.",
        )
        .unwrap();
    engine
        .record_lesson(
            "l3",
            "Current sqlite note",
            Some("memvault"),
            &["sqlite".into()],
            &[],
            &[],
            &["s-wal".into()],
            &["l2".into()],
            &[],
            "Current sqlite WAL guidance with busy_timeout.",
        )
        .unwrap();

    // Empty query returns recent session + active lesson (not superseded l1/l2).
    let recent = engine
        .search(&SearchQuery {
            query: "".into(),
            tier: None,
            project: Some("memvault".into()),
            include_superseded: false,
            engine: SearchEngine::Hybrid,
            limit: 10,
        })
        .unwrap();
    let recent_ids: Vec<&str> = recent.iter().map(|h| h.id.as_str()).collect();
    assert!(recent_ids.contains(&"s-wal"));
    assert!(recent_ids.contains(&"l3"));
    assert!(!recent_ids.contains(&"l1"));
    assert!(!recent_ids.contains(&"l2"));

    // Unified keyword search returns both l3 (lesson) and s-wal (session), hides l1 & l2.
    let hits = engine
        .search(&SearchQuery {
            query: "sqlite WAL".into(),
            tier: None,
            project: Some("memvault".into()),
            include_superseded: false,
            engine: SearchEngine::Hybrid,
            limit: 10,
        })
        .unwrap();
    let hit_ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert!(hit_ids.contains(&"l3"));
    assert!(hit_ids.contains(&"s-wal"));
    assert!(!hit_ids.contains(&"l1"));
    assert!(!hit_ids.contains(&"l2"));

    // include_superseded surfaces l1 and l2.
    let all_hits = engine
        .search(&SearchQuery {
            query: "sqlite WAL".into(),
            tier: Some(NoteTier::Lesson),
            project: Some("memvault".into()),
            include_superseded: true,
            engine: SearchEngine::Hybrid,
            limit: 10,
        })
        .unwrap();
    let all_ids: Vec<&str> = all_hits.iter().map(|h| h.id.as_str()).collect();
    assert!(all_ids.contains(&"l1"));
    assert!(all_ids.contains(&"l2"));
    assert!(all_ids.contains(&"l3"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn get_auto_records_access_and_slices_session_when_target_given() {
    let dir = temp_vault("get-slice");
    let engine = VaultEngine::new(&dir);
    engine.init_layout().unwrap();

    engine
        .archive_session(
            "sess-1",
            "Debug SQLite lock",
            Some("memvault"),
            &["sqlite".into()],
            Some("Fixed busy_timeout in store.rs"),
            r#"### USER
Change button padding in ui/styles.css.

### ASSISTANT
Updated ui/styles.css.

### USER
We hit SQLITE_BUSY in `enrich_hits`.

### ASSISTANT
Checked src/store.rs and fixed `enrich_hits` cleanly.

### USER
What's for dinner?

### ASSISTANT
Maybe pasta."#,
        )
        .unwrap();

    // First get without target -> no slice, but records ACT-R access.
    let raw = engine.get_note("sess-1", None, None).unwrap().unwrap();
    assert!(raw.get("slice").is_none());

    // Subsequent search sees non-zero ACT-R activation boost automatically.
    let hits = engine
        .search(&SearchQuery {
            query: "enrich_hits".into(),
            tier: Some(NoteTier::Session),
            project: None,
            include_superseded: false,
            engine: SearchEngine::Hybrid,
            limit: 5,
        })
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(
        hits[0].activation > 0.0,
        "expected automatic ACT-R access reinforcement from get"
    );

    // Get with target runs causal slicing automatically.
    let sliced = engine
        .get_note("sess-1", Some("enrich_hits"), Some(1200))
        .unwrap()
        .unwrap();
    let assembled = sliced["slice"]["assembled"].as_str().unwrap();
    assert!(assembled.contains("enrich_hits"));
    assert!(assembled.contains("omitted"));
    assert!(!assembled.contains("pasta"));
    assert!(!assembled.contains("ui/styles.css"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn remember_runs_zero_llm_triage_for_supersedes_and_conflicts() {
    let dir = temp_vault("triage");
    let engine = VaultEngine::new(&dir);
    engine.init_layout().unwrap();

    engine
        .record_lesson(
            "always-wal",
            "Always enable WAL mode",
            Some("memvault"),
            &["sqlite".into(), "wal".into()],
            &["src/store.rs".into()],
            &[],
            &[],
            &[],
            &[],
            "Always enable WAL mode on SQLite connections.",
        )
        .unwrap();

    let conflict_out = engine
        .record_lesson(
            "disable-wal",
            "Disable WAL mode",
            Some("memvault"),
            &["sqlite".into(), "wal".into()],
            &["src/store.rs".into()],
            &[],
            &[],
            &[],
            &[],
            "Never enable WAL mode on networked filesystems; disable WAL.",
        )
        .unwrap();
    assert!(conflict_out
        .possible_conflicts
        .iter()
        .any(|c| c.id == "always-wal"));

    let super_out = engine
        .record_lesson(
            "wal-with-timeout",
            "Always enable WAL mode with busy_timeout",
            Some("memvault"),
            &["sqlite".into(), "wal".into()],
            &["src/store.rs".into()],
            &[],
            &[],
            &[],
            &[],
            "Always enable WAL mode and set busy_timeout on SQLite connections.",
        )
        .unwrap();
    assert!(super_out
        .possible_supersedes
        .iter()
        .any(|c| c.id == "always-wal"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn check_invariants_matches_globs_and_excludes_superseded() {
    let dir = temp_vault("invariants");
    let engine = VaultEngine::new(&dir);
    engine.init_layout().unwrap();

    engine
        .record_lesson(
            "old-store-rule",
            "Old store rule",
            Some("memvault"),
            &[],
            &["src/store.rs".into()],
            &[],
            &[],
            &[],
            &[],
            "Old rule for store.rs.",
        )
        .unwrap();
    engine
        .record_lesson(
            "new-store-rule",
            "New store rule",
            Some("memvault"),
            &[],
            &["src/*.rs".into()],
            &[],
            &[],
            &["old-store-rule".into()],
            &[],
            "Use WITH RECURSIVE CTEs in store.rs.",
        )
        .unwrap();

    let res = engine
        .check_invariants(Some("src/store.rs"), &[], Some("memvault"), 400)
        .unwrap();
    let ids: Vec<&str> = res.invariants.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["new-store-rule"]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn leave_feedback_appends_log_and_is_excluded_from_search() {
    let dir = temp_vault("feedback");
    let engine = VaultEngine::new(&dir);
    engine.init_layout().unwrap();

    let entry = FeedbackEntry::new("mcp", "idea", "unique-feedback-needle-xyz");
    let path = engine.leave_feedback(&entry).unwrap();
    assert!(path.ends_with("_feedback/usage-log.md"));
    let log = fs::read_to_string(&path).unwrap();
    assert!(log.contains("unique-feedback-needle-xyz"));

    engine.rebuild().unwrap();
    let hits = engine
        .search(&SearchQuery {
            query: "unique-feedback-needle-xyz".into(),
            tier: None,
            project: None,
            include_superseded: true,
            engine: SearchEngine::Hybrid,
            limit: 10,
        })
        .unwrap();
    assert!(hits.is_empty());

    let _ = fs::remove_dir_all(&dir);
}
