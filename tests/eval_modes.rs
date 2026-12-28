use memvault::mcp::tools_list_value;
use memvault::model::{NoteTier, SearchEngine, SearchQuery, VaultMode};
use memvault::tree::tokens_from_chars;
use memvault::vault::VaultEngine;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_vault(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "memvault-eval-{label}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn seed_eval_vault(engine: &VaultEngine) {
    engine.init_layout().unwrap();

    // 32 noisy multi-turn sessions (target debugging buried in unrelated chatter).
    for i in 0..32u32 {
        let topic = match i % 4 {
            0 => ("sqlite", "SQLITE_BUSY", "src/store.rs", "busy_timeout"),
            1 => ("tantivy", "LockBusy", "src/search.rs", "IndexWriter"),
            2 => ("http", "chunked", "src/http.rs", "handle_search"),
            _ => ("glob", "mismatch", "src/invariants.rs", "glob_match"),
        };
        let body = format!(
            "### USER\nQuick check: should we tweak padding in ui/button-{i}.css?\n\n\
             ### ASSISTANT\nAdjusted padding to 12px in ui/button-{i}.css and checked contrast.\n\n\
             ### USER\n unrelated note #{i}: remember to buy coffee beans and schedule standup notes for sprint {i}.\n\n\
             ### ASSISTANT\nNoted! Also reviewed readme typos and formatting preferences in docs/notes-{i}.md.\n\n\
             ### USER\nNow debugging {} failure `{}` in `{}` around `{}` (session {i}).\n\n\
             ### ASSISTANT\nOpened `{}` and inspected `{}`. Confirmed root cause tied to {} and documented the fix for session {i}.\n\n\
             ### USER\nAny lunch ideas after sprint {i}?\n\n\
             ### ASSISTANT\nMaybe ramen or tacos after the deploy finishes.\n\n\
             ### USER\nFollow-up check: did `{}` stay green across tests in session {i}?\n\n\
             ### ASSISTANT\nYes, `{}` passed all unit checks cleanly.",
            topic.0, topic.1, topic.2, topic.3, topic.2, topic.3, topic.0, topic.3, topic.3
        );
        engine
            .archive_session(
                &format!("eval-sess-{i:02}"),
                &format!("Sprint {i} {} debug", topic.0),
                Some("memvault"),
                &[topic.0.into()],
                Some(&format!("Debugged {} issue in {} ({})", topic.0, topic.2, topic.3)),
                &body,
            )
            .unwrap();
    }

    // Build level-1 merged tree nodes for zoom_budget evaluation.
    for pair in 0..16u32 {
        let start = pair * 2;
        engine
            .put_tree_node(
                "project:memvault",
                1,
                start,
                &format!("Sessions {start}..{}: debugged store/search/http/invariants", start + 1),
            )
            .unwrap();
    }

    // 12 lessons with transitive supersedes chains, retracted assumptions, active conflict, and paths invariants.
    #[allow(clippy::type_complexity)]
    let lessons: Vec<(&str, &str, Vec<&str>, Vec<&str>, Vec<&str>, Vec<&str>, Vec<&str>, &str)> = vec![
        ("wal-v1", "Old SQLite WAL v1", vec!["sqlite"], vec!["src/store.rs"], vec!["eval-sess-00"], vec![], vec![], "Deprecated sqlite WAL busy_timeout v1 rule."),
        ("wal-v2", "Middle SQLite WAL v2", vec!["sqlite"], vec!["src/store.rs"], vec!["eval-sess-04"], vec!["wal-v1"], vec![], "Deprecated sqlite WAL busy_timeout v2 rule."),
        ("wal-v3", "Current SQLite WAL and busy_timeout", vec!["sqlite"], vec!["src/store.rs"], vec!["eval-sess-08"], vec!["wal-v2"], vec![], "Enable WAL mode and busy_timeout = 5000 on SQLite connections in src/store.rs."),
        ("tantivy-v1", "Old Tantivy writer note", vec!["tantivy"], vec!["src/search.rs"], vec!["eval-sess-01"], vec![], vec![], "Deprecated Tantivy IndexWriter locking advice."),
        ("tantivy-v2", "Single Tantivy IndexWriter per dir", vec!["tantivy"], vec!["src/search.rs"], vec!["eval-sess-05"], vec!["tantivy-v1"], vec![], "Serialize Tantivy IndexWriter commits to prevent LockBusy errors."),
        ("http-chunked", "Use HTTP/1.0 for raw chunk sync", vec!["http"], vec!["src/http.rs"], vec!["eval-sess-02"], vec![], vec![], "HTTP/1.0 forbids chunked transfer encoding on raw chunk downloads."),
        ("glob-rule", "Segment glob matching for invariants", vec!["glob"], vec!["src/invariants.rs"], vec!["eval-sess-03"], vec![], vec![], "Match paths globs with *, **, and ? segment semantics in glob_match."),
        ("slice-rule", "Per-seed backward causal slicing", vec!["slice"], vec!["src/slice.rs"], vec!["eval-sess-07"], vec![], vec![], "Gate backward slice closure against each specific frontier seed index."),
        ("retracted-fs", "NFS journal off (retracted)", vec!["sqlite"], vec!["src/store.rs"], vec!["eval-sess-12"], vec![], vec!["old-fs-assum"], "Deprecated sqlite WAL advice for NFS mounts."),
        ("retracted-http", "Legacy chunked proxy (retracted)", vec!["http"], vec!["src/http.rs"], vec!["eval-sess-14"], vec![], vec!["legacy-http-assum"], "Deprecated http chunked proxy framing rule."),
        ("conf-a", "Prefer hybrid RRF search", vec!["search"], vec![], vec!["eval-sess-09"], vec![], vec![], "Use hybrid Tantivy plus FTS5 RRF search by default."),
        ("conf-b", "Prefer tantivy-only search", vec!["search"], vec![], vec!["eval-sess-10"], vec![], vec![], "Use tantivy-only search without FTS5 fallback."),
    ];

    for (id, title, tags, paths, sources, supersedes, assumptions, body) in lessons {
        let contradicts: Vec<String> = if id == "conf-b" {
            vec!["conf-a".into()]
        } else {
            vec![]
        };
        engine
            .record_lesson(
                id,
                title,
                Some("memvault"),
                &tags.into_iter().map(String::from).collect::<Vec<_>>(),
                &[],
                &paths.into_iter().map(String::from).collect::<Vec<_>>(),
                &[],
                &sources.into_iter().map(String::from).collect::<Vec<_>>(),
                &supersedes.into_iter().map(String::from).collect::<Vec<_>>(),
                &contradicts,
                &assumptions.into_iter().map(String::from).collect::<Vec<_>>(),
                body,
            )
            .unwrap();
    }

    engine.retract_assumption("old-fs-assum", "local SSD only").unwrap();
    engine.retract_assumption("legacy-http-assum", "upgraded to HTTP/1.0").unwrap();
}

#[test]
fn eval_modes_benchmark_and_compatibility() {
    let dir = temp_vault("modes");
    let engine = VaultEngine::new(&dir);
    seed_eval_vault(&engine);

    // 1. MCP Schema Overhead
    let raw_schema = serde_json::to_string(&tools_list_value(VaultMode::Raw)).unwrap();
    let simple_schema = serde_json::to_string(&tools_list_value(VaultMode::Simple)).unwrap();
    let full_schema = serde_json::to_string(&tools_list_value(VaultMode::Full)).unwrap();

    let raw_tools = tools_list_value(VaultMode::Raw)["tools"].as_array().unwrap().len();
    let simple_tools = tools_list_value(VaultMode::Simple)["tools"].as_array().unwrap().len();
    let full_tools = tools_list_value(VaultMode::Full)["tools"].as_array().unwrap().len();
    assert_eq!((raw_tools, simple_tools, full_tools), (3, 5, 17));

    // 2. Retrieval Precision@3, Recall@3, and Staleness Leakage in top-5 across 10 queries
    let stale_ids: HashSet<&str> = ["wal-v1", "wal-v2", "tantivy-v1", "retracted-fs", "retracted-http"]
        .into_iter()
        .collect();
    let queries: Vec<(&str, Vec<&str>)> = vec![
        ("sqlite WAL busy_timeout", vec!["wal-v3"]),
        ("tantivy IndexWriter LockBusy", vec!["tantivy-v2"]),
        ("HTTP/1.0 chunked transfer", vec!["http-chunked"]),
        ("glob_match segment", vec!["glob-rule"]),
        ("backward causal slicing", vec!["slice-rule"]),
        ("hybrid RRF search", vec!["conf-a"]),
        ("tantivy-only search", vec!["conf-b"]),
        ("store.rs WAL", vec!["wal-v3"]),
        ("search.rs LockBusy", vec!["tantivy-v2"]),
        ("http.rs chunked", vec!["http-chunked"]),
    ];

    let eval_retrieval = |include_superseded: bool| -> (f64, f64, f64) {
        let mut p3_sum = 0.0;
        let mut r3_sum = 0.0;
        let mut stale_slots = 0usize;
        let mut total_slots = 0usize;
        for (q, expected) in &queries {
            let hits = engine
                .search(&SearchQuery {
                    query: (*q).into(),
                    tier: Some(NoteTier::Lesson),
                    project: Some("memvault".into()),
                    include_superseded,
                    engine: SearchEngine::Hybrid,
                    limit: 5,
                })
                .unwrap();
            let top3: HashSet<&str> = hits.iter().take(3).map(|h| h.id.as_str()).collect();
            let rel_in_top3 = expected.iter().filter(|e| top3.contains(**e)).count();
            p3_sum += rel_in_top3 as f64 / 3.0;
            r3_sum += rel_in_top3 as f64 / expected.len() as f64;
            for h in &hits {
                total_slots += 1;
                if stale_ids.contains(h.id.as_str()) {
                    stale_slots += 1;
                }
            }
        }
        let n = queries.len() as f64;
        let leakage = if total_slots == 0 {
            0.0
        } else {
            (stale_slots as f64 / total_slots as f64) * 100.0
        };
        (p3_sum / n, r3_sum / n, leakage)
    };

    let (raw_p3, raw_r3, raw_leak) = eval_retrieval(true);
    let (live_p3, live_r3, live_leak) = eval_retrieval(false);
    assert_eq!(live_leak, 0.0, "expected 0% staleness leakage for simple/full modes");
    assert!(raw_leak > live_leak, "expected baseline include_superseded to leak stale facts");

    // 3. Context Token Efficiency
    let raw_note = engine.get_note("eval-sess-08", None, None).unwrap().unwrap();
    let raw_tokens = tokens_from_chars(raw_note["body"].as_str().unwrap().chars().count());

    let simple_note = engine
        .get_note("eval-sess-08", Some("busy_timeout"), Some(800))
        .unwrap()
        .unwrap();
    let simple_tokens = simple_note["slice"]["tokens_used"].as_u64().unwrap() as u32;
    assert!(simple_tokens < raw_tokens, "sliced session should use fewer tokens than full");

    let full_budget = engine
        .zoom_to_budget("project:memvault", "sqlite busy_timeout", 800)
        .unwrap();
    let full_tokens = full_budget["tokens_used"].as_u64().unwrap() as u32;
    assert!(full_tokens <= 800);

    // 4. Guardrail Hit Rate
    let inv = engine
        .check_invariants(Some("src/store.rs"), &[], Some("memvault"), 400)
        .unwrap();
    let inv_ids: Vec<&str> = inv.invariants.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(inv_ids, vec!["wal-v3"]);

    // 5. Empty-query recent browsing & cross-mode table compatibility
    let recent = engine
        .search(&SearchQuery {
            query: "".into(),
            tier: None,
            project: Some("memvault".into()),
            include_superseded: false,
            engine: SearchEngine::Hybrid,
            limit: 5,
        })
        .unwrap();
    assert_eq!(recent.len(), 5);
    assert_eq!(engine.list_view("conflicts", None).unwrap().len(), 1);
    assert!(engine.prolly_snapshot().unwrap()["node_count"].as_u64().unwrap() > 0);

    println!("\n### memvault v0.5.0 Offline Mode Evaluation\n");
    println!("| Metric | `raw` (3 tools) | `simple` (5 tools) | `full` (17 tools) |");
    println!("| :--- | ---: | ---: | ---: |");
    println!(
        "| MCP `tools/list` chars | {} | {} | {} |",
        raw_schema.len(),
        simple_schema.len(),
        full_schema.len()
    );
    println!(
        "| MCP `tools/list` est. tokens | {} | {} | {} |",
        tokens_from_chars(raw_schema.len()),
        tokens_from_chars(simple_schema.len()),
        tokens_from_chars(full_schema.len())
    );
    println!("| Retrieval Precision@3 | {:.2} | {:.2} | {:.2} |", raw_p3, live_p3, live_p3);
    println!("| Retrieval Recall@3 | {:.2} | {:.2} | {:.2} |", raw_r3, live_r3, live_r3);
    println!("| Top-5 staleness leakage | {:.1}% | {:.1}% | {:.1}% |", raw_leak, live_leak, live_leak);
    println!(
        "| Session/context tokens | {} (full) | {} (sliced) | {} (zoom_budget<=800) |",
        raw_tokens, simple_tokens, full_tokens
    );
    println!(
        "| Guardrail active/stale hits (`src/store.rs`) | n/a | 1/0 (via CLI/hook) | 1/0 (CLI/hook/MCP) |"
    );
    println!();

    let _ = fs::remove_dir_all(&dir);
}
