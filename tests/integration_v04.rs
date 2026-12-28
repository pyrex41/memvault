use memvault::http;
use memvault::vault::VaultEngine;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_vault(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("memvault-v04-{label}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn phase0_conflict_blame_and_aliases_end_to_end() {
    let dir = temp_vault("blame-aliases");
    let engine = VaultEngine::new(&dir);
    engine.init_layout().unwrap();

    // Record lesson A depending on assumption alias "sqlite-wal-mode"
    engine
        .record_lesson(
            "lesson-a",
            "Always enable WAL",
            Some("proj"),
            &["sqlite".into()],
            &["sqlite-wal-mode".into()],
            &[],
            &[],
            &[],
            &[],
            &[],
            &["rusqlite-wal".into()],
            "Always enable WAL mode on SQLite connections.",
        )
        .unwrap();

    // Record lesson B contradicting lesson-a with opposite polarity -> Phase 2 triage!
    let out_b = engine
        .record_lesson(
            "lesson-b",
            "Disable WAL on NFS",
            Some("proj"),
            &["sqlite".into()],
            &[],
            &[],
            &[],
            &[],
            &[],
            &["lesson-a".into()],
            &["nfs-mount".into()],
            "Never enable WAL mode on networked filesystems; disable WAL.",
        )
        .unwrap();

    assert!(
        out_b.possible_conflicts.iter().any(|c| c.id == "lesson-a"),
        "expected triage to flag lesson-a in possible_conflicts, got: {:?}",
        out_b.possible_conflicts
    );

    // Phase 0.1: conflicts view and explain_fact expose blamed assumptions
    let conflicts = engine.list_view("conflicts", None).unwrap();
    assert_eq!(conflicts.len(), 1);
    let blamed = conflicts[0]["blamed_assumptions"].as_array().unwrap();
    assert!(!blamed.is_empty());

    let explained = engine.explain_fact("lesson-a").unwrap();
    let explain_blame = explained["conflict_blame"].as_array().unwrap();
    assert!(!explain_blame.is_empty());

    // Retracting the blamed assumption clears the conflict
    let retract = engine.retract_assumption("nfs-mount", "local ssd only").unwrap();
    assert_eq!(retract["remaining_conflicts"], 0);
    assert!(engine.list_view("conflicts", None).unwrap().is_empty());

    // Phase 0.2: aliases persisted in frontmatter of lesson-a
    let md = fs::read_to_string(dir.join("lessons/lesson-a.md")).unwrap();
    assert!(md.contains("aliases: [\"sqlite-wal-mode\"]"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn phase1_invariants_and_phase3_session_slicing_end_to_end() {
    let dir = temp_vault("invariants-slice");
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
Checked src/store.rs and fixed `enrich_hits` to skip killed facts.

### USER
Any dinner plans?

### ASSISTANT
Maybe pasta."#,
        )
        .unwrap();

    engine
        .record_lesson(
            "store-invariant",
            "Keep busy_timeout set in store.rs",
            Some("memvault"),
            &["sqlite".into()],
            &[],
            &["src/store.rs".into()],
            &["enrich_hits".into()],
            &["sess-1".into()],
            &[],
            &[],
            &["wal-enabled".into()],
            "Always set PRAGMA busy_timeout = 5000 when opening views.db.",
        )
        .unwrap();

    let hits = engine
        .check_invariants(Some("src/store.rs"), &[], Some("memvault"), 400)
        .unwrap();
    assert_eq!(hits.invariants.len(), 1);
    assert_eq!(hits.invariants[0].id, "store-invariant");

    // Retract assumption -> invariant is suppressed
    engine.retract_assumption("wal-enabled", "switched backend").unwrap();
    let hits_after = engine
        .check_invariants(Some("src/store.rs"), &[], Some("memvault"), 400)
        .unwrap();
    assert!(hits_after.invariants.is_empty());

    // Phase 3: causal session slice
    let slice = engine.slice_session("sess-1", "enrich_hits", 1200, 2).unwrap();
    assert!(slice.assembled.contains("enrich_hits"));
    assert!(slice.assembled.contains("omitted"));
    assert!(!slice.assembled.contains("pasta"));
    assert!(!slice.assembled.contains("ui/styles.css"));
    assert!(slice.tokens_used <= 1200);

    // zoom_filtered with span=1 attaches causal slice
    let zoomed = engine
        .zoom_filtered("project:memvault", 0, 1, 0, 4000, Some("enrich_hits"))
        .unwrap();
    assert!(zoomed["slice"]["assembled"]
        .as_str()
        .unwrap()
        .contains("enrich_hits"));

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn phase0_prolly_http_sync_transfers_only_changed_chunks() {
    let dir_a = temp_vault("prolly-a");
    let dir_b = temp_vault("prolly-b");
    let engine_a = VaultEngine::new(&dir_a);
    let engine_b = VaultEngine::new(&dir_b);
    engine_a.init_layout().unwrap();
    engine_b.init_layout().unwrap();

    // Seed enough sessions & tree nodes in A to span multiple Prolly chunks.
    for i in 0..48u32 {
        engine_a
            .put_tree_node("global", 0, i, &format!("Summary leaf {i}"))
            .unwrap();
    }
    let snap_a1 = engine_a.prolly_snapshot().unwrap();
    let root_a1 = snap_a1["root_hash"].as_str().unwrap().to_string();
    let total_chunks_a1 = snap_a1["chunk_count"].as_u64().unwrap() as usize;
    assert!(total_chunks_a1 >= 2, "expected multiple chunks, got {total_chunks_a1}");

    // Start HTTP server for vault A on an ephemeral port.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    drop(listener);

    let server_engine = VaultEngine::new(&dir_a);
    let bind = addr.to_string();
    let server = tokio::spawn(async move {
        let _ = http::serve(server_engine, &bind).await;
    });
    // Wait briefly until server accepts connections.
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    // Initial full pull into B.
    let pull1 = engine_b.prolly_pull_from_peer(&url).await.unwrap();
    assert_eq!(pull1["pulled"], true);
    assert_eq!(pull1["root_hash"], root_a1);
    assert_eq!(pull1["nodes_imported"], 48);
    assert_eq!(engine_b.prolly_head().unwrap().as_deref(), Some(root_a1.as_str()));

    // Edit 1 node in A and snapshot.
    engine_a
        .put_tree_node("global", 0, 17, "Updated summary leaf 17")
        .unwrap();
    let snap_a2 = engine_a.prolly_snapshot().unwrap();
    let root_a2 = snap_a2["root_hash"].as_str().unwrap().to_string();
    assert_ne!(root_a1, root_a2);

    // Diff on B reports missing chunks without full scan.
    let diff = engine_b.prolly_diff(&root_a2).unwrap();
    assert!(!diff["missing_chunk_hashes"].as_array().unwrap().is_empty());

    // Incremental pull on B should fetch strictly fewer chunks than total tree chunks!
    let pull2 = engine_b.prolly_pull_from_peer(&url).await.unwrap();
    let fetched2 = pull2["chunks_fetched"].as_u64().unwrap() as usize;
    assert!(
        fetched2 >= 1 && fetched2 < total_chunks_a1,
        "expected incremental pull to fetch O(log N) chunks: fetched {fetched2} vs total {total_chunks_a1}"
    );
    assert_eq!(pull2["nodes_imported"], 1);
    assert_eq!(engine_b.prolly_head().unwrap().as_deref(), Some(root_a2.as_str()));

    // Third pull is a no-op.
    let pull3 = engine_b.prolly_pull_from_peer(&url).await.unwrap();
    assert_eq!(pull3["up_to_date"], true);
    assert_eq!(pull3["chunks_fetched"], 0);

    server.abort();
    let _ = fs::remove_dir_all(&dir_a);
    let _ = fs::remove_dir_all(&dir_b);
}
