use anyhow::Result;
use clap::{Parser, Subcommand};
use memvault::feedback::FeedbackEntry;
use memvault::http;
use memvault::import::import_claude_jsonl;
use memvault::invariants::format_hook_output;
use memvault::mcp;
use memvault::model::{NoteTier, SearchEngine, SearchQuery, VaultMode};
use memvault::vault::VaultEngine;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "memvault", about = "Obsidian + Tantivy + SQLite FTS5 + Datalog + Temporal Zoom Tree AI memory workbench")]
struct Cli {
    /// Path to the Obsidian vault directory
    #[arg(long, env = "MEMVAULT_DIR", default_value = ".")]
    vault: PathBuf,

    /// MCP tool surface mode: raw (3 tools) | simple (5 tools) | full (17 tools)
    #[arg(long, env = "MEMVAULT_MODE", default_value = "simple", value_enum)]
    mode: VaultMode,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize vault folders (raw/sessions, lessons, _assumptions, _views, .mem)
    Init,
    /// Rebuild Tantivy, SQLite FTS5, Datalog semantic + tree views, and Obsidian _views/
    Rebuild,
    /// Search lessons and raw sessions (empty query returns recent items)
    Search {
        #[arg(default_value = "")]
        query: String,
        #[arg(long)]
        tier: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        include_superseded: bool,
        #[arg(long, default_value = "hybrid")]
        engine: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Read a single note by ID (auto-records ACT-R access; optionally slices a session with --target)
    Get {
        id: String,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        max_tokens: Option<u32>,
        /// Optional 1-indexed start line (also supports id:from[:count] suffix)
        #[arg(long)]
        from_line: Option<usize>,
        /// Optional maximum number of lines to return
        #[arg(long)]
        max_lines: Option<usize>,
        /// Prefix lines with 1-indexed line numbers (defaults true when slicing lines)
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        line_numbers: Option<bool>,
    },
    /// Inspect a semantic Datalog view (active|superseded|ungrounded|conflicts|project|assumptions|live)
    Views {
        #[arg(long, default_value = "active")]
        kind: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Record an atomic distilled lesson and refresh views
    #[command(alias = "remember")]
    AddLesson {
        #[arg(long)]
        id: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        /// Concept/tag aliases merged by the e-graph canonicalizer
        #[arg(long = "alias", alias = "aliases", value_delimiter = ',')]
        aliases: Vec<String>,
        /// File paths or globs that trigger this invariant on edit
        #[arg(long = "path", alias = "paths", value_delimiter = ',')]
        paths: Vec<String>,
        /// Code symbols that trigger this invariant on edit
        #[arg(long = "symbol", alias = "symbols", value_delimiter = ',')]
        symbols: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        sources: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        supersedes: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        contradicts: Vec<String>,
        /// Assumption IDs this lesson depends on (ATMS justifications)
        #[arg(long, value_delimiter = ',')]
        assumptions: Vec<String>,
        #[arg(long)]
        body: String,
    },
    /// Archive a full raw session transcript (with optional leaf summary) and refresh indexes
    LogSession {
        #[arg(long)]
        id: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        #[arg(long)]
        body: String,
    },
    /// Render the chronological UniiChat-style zoom tree frontier
    Timeline {
        #[arg(long, default_value = "global")]
        scope: String,
        #[arg(long, default_value_t = 8)]
        recent_leaves: u32,
        #[arg(long)]
        max_chars: Option<usize>,
    },
    /// Zoom into a timeline node (span>1 -> two children; span==1 -> raw transcript + derived lessons)
    Zoom {
        #[arg(long, default_value = "global")]
        scope: String,
        #[arg(long)]
        start_seq: u32,
        #[arg(long, default_value_t = 1)]
        span: u32,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Max characters to return (0 = unbounded full transcript)
        #[arg(long, default_value_t = 16000)]
        limit: usize,
        /// Optional path/symbol target to run causal slicing when span == 1
        #[arg(long)]
        filter_path: Option<String>,
    },
    /// Write a leaf (level=0) or merged (level>=1) summary node into the temporal tree
    PutNode {
        #[arg(long)]
        scope: String,
        #[arg(long)]
        level: u32,
        #[arg(long)]
        start_seq: u32,
        #[arg(long)]
        summary: String,
    },
    /// List Datalog-computed uncompacted leaves and ready-to-merge sibling pairs
    PendingCompactions {
        #[arg(long)]
        scope: Option<String>,
    },
    /// Deterministic monoidal budget zoom: fit the best context for a scope into N tokens
    ZoomBudget {
        #[arg(long, default_value = "global")]
        scope: String,
        #[arg(long, default_value = "")]
        query: String,
        #[arg(long, default_value_t = 2000)]
        max_tokens: u32,
    },
    /// Retract an assumption and cascade staleness through ATMS + reaching definitions
    RetractAssumption {
        id: String,
        #[arg(long, default_value = "retracted by user")]
        reason: String,
    },
    /// Explain a fact's ATMS justification chain, kill edges, and conflicts
    ExplainFact { id: String },
    /// Record item IDs accessed by an agent to reinforce ACT-R activation
    RecordAccess {
        #[arg(required = true)]
        ids: Vec<String>,
    },
    /// Preserve a JSON or JSONL transcript and index its readable turns
    ArchiveSession {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[arg(long)]
        project: Option<String>,
        /// Save snapshots now and run rebuild separately
        #[arg(long)]
        no_rebuild: bool,
    },
    /// Ingest new or changed JSON and JSONL files recursively
    Ingest {
        source: PathBuf,
        #[arg(long)]
        project: Option<String>,
        /// Repeat in the foreground every N seconds
        #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..))]
        watch: Option<u64>,
        /// Read all source bytes even if size and modification time match
        #[arg(long)]
        rescan: bool,
    },
    /// Print a verified inventory for external encryption and remote backup
    BackupPlan {
        /// Require an exact match with a previously exported inventory
        #[arg(long, value_name = "FILE")]
        check: Option<PathBuf>,
    },
    /// Verify the original bytes of every archived session
    VerifyArchive,
    /// Recover an archived transcript without overwriting an existing file
    RestoreSession { id: String, output: PathBuf },
    /// Import Claude Code JSONL transcripts (file or directory) into raw/sessions/
    ImportClaude {
        path: PathBuf,
        #[arg(long)]
        project: Option<String>,
    },
    /// Leave a feedback/issue breadcrumb, or read recent ones with --list
    Feedback {
        #[arg(required_unless_present = "list")]
        message: Option<String>,
        #[arg(long, default_value = "feedback")]
        kind: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        context: Option<String>,
        #[arg(long)]
        list: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Snapshot, diff, or pull the BLAKE3 Prolly tree across peers
    SyncTree {
        #[command(subcommand)]
        action: SyncTreeAction,
    },
    /// Push-memory check: return ATMS-live invariants matching a file path or symbol
    CheckInvariants {
        #[arg(long)]
        path: Option<String>,
        #[arg(long = "symbol")]
        symbols: Vec<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, default_value_t = 400)]
        max_tokens: u32,
        /// Output format: json | hook
        #[arg(long, default_value = "json")]
        format: String,
    },
    /// Compute a backward causal slice of an archived session transcript
    SliceSession {
        session_id: String,
        #[arg(long)]
        target: String,
        #[arg(long, default_value_t = 1200)]
        max_tokens: u32,
        #[arg(long, default_value_t = 2)]
        max_hops: usize,
    },
    /// Manage hierarchical folder context strings in _context.yaml
    Context {
        #[command(subcommand)]
        action: ContextAction,
    },
    /// Run JSON-RPC 2.0 MCP server over stdio
    Mcp,
    /// Run HTTP API server
    Serve {
        #[arg(long, default_value = "127.0.0.1:7777")]
        bind: String,
    },
}

#[derive(Subcommand)]
enum ContextAction {
    /// List folder prefix descriptions from _context.yaml
    List,
    /// Add or update a folder prefix description in _context.yaml
    Add {
        prefix: String,
        description: String,
    },
}

#[derive(Subcommand)]
enum SyncTreeAction {
    /// Build a BLAKE3 Prolly tree snapshot of tree_nodes and update .mem/prolly/HEAD
    Snapshot,
    /// Compute the Merkle diff between local HEAD and a remote root hash
    Diff {
        #[arg(long)]
        remote_root: String,
    },
    /// Pull missing Prolly chunks from a peer HTTP server and import changed tree nodes
    Pull {
        #[arg(long)]
        url: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let engine = VaultEngine::new(&cli.vault);

    match cli.command {
        Commands::Init => {
            engine.init_layout()?;
            println!("Initialized memvault layout at {}", cli.vault.display());
        }
        Commands::Rebuild => {
            let stats = engine.rebuild()?;
            println!("{}", serde_json::to_string_pretty(&stats)?);
        }
        Commands::Search {
            query,
            tier,
            project,
            include_superseded,
            engine: eng,
            limit,
        } => {
            let search_engine = match eng.as_str() {
                "tantivy" => SearchEngine::Tantivy,
                "fts5" => SearchEngine::Fts5,
                _ => SearchEngine::Hybrid,
            };
            let hits = engine.search(&SearchQuery {
                query,
                tier: tier.as_deref().map(NoteTier::from_str),
                project,
                include_superseded,
                engine: search_engine,
                limit,
            })?;
            println!("{}", serde_json::to_string_pretty(&hits)?);
        }
        Commands::Get {
            id,
            target,
            max_tokens,
            from_line,
            max_lines,
            line_numbers,
        } => {
            let note = engine.get_note_opts(
                &id,
                target.as_deref(),
                max_tokens,
                from_line,
                max_lines,
                line_numbers,
            )?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Commands::Views { kind, project } => {
            let rows = engine.list_view(&kind, project.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&rows)?);
        }
        Commands::AddLesson {
            id,
            title,
            project,
            tags,
            aliases,
            paths,
            symbols,
            sources,
            supersedes,
            contradicts,
            assumptions,
            body,
        } => {
            let out = engine.record_lesson(
                &id,
                &title,
                project.as_deref(),
                &tags,
                &aliases,
                &paths,
                &symbols,
                &sources,
                &supersedes,
                &contradicts,
                &assumptions,
                &body,
            )?;
            if out.possible_supersedes.is_empty() && out.possible_conflicts.is_empty() {
                println!("Saved lesson to {}", out.path.display());
            } else {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                    "id": out.id,
                    "saved": out.path.display().to_string(),
                    "possible_supersedes": out.possible_supersedes,
                    "possible_conflicts": out.possible_conflicts,
                }))?);
            }
        }
        Commands::LogSession {
            id,
            title,
            project,
            summary,
            tags,
            body,
        } => {
            let path = engine.archive_session(
                &id,
                &title,
                project.as_deref(),
                &tags,
                summary.as_deref(),
                &body,
            )?;
            println!("Archived session to {}", path.display());
        }
        Commands::Timeline {
            scope,
            recent_leaves,
            max_chars,
        } => {
            let entries = engine.timeline(&scope, recent_leaves, max_chars)?;
            println!("{}", serde_json::to_string_pretty(&entries)?);
        }
        Commands::Zoom {
            scope,
            start_seq,
            span,
            offset,
            limit,
            filter_path,
        } => {
            let res = engine.zoom_filtered(
                &scope,
                start_seq,
                span,
                offset,
                limit,
                filter_path.as_deref(),
            )?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::PutNode {
            scope,
            level,
            start_seq,
            summary,
        } => {
            let node = engine.put_tree_node(&scope, level, start_seq, &summary)?;
            println!("{}", serde_json::to_string_pretty(&node)?);
        }
        Commands::PendingCompactions { scope } => {
            let pending = engine.pending_compactions(scope.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&pending)?);
        }
        Commands::ZoomBudget {
            scope,
            query,
            max_tokens,
        } => {
            let res = engine.zoom_to_budget(&scope, &query, max_tokens)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::RetractAssumption { id, reason } => {
            let res = engine.retract_assumption(&id, &reason)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::ExplainFact { id } => {
            let res = engine.explain_fact(&id)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::RecordAccess { ids } => {
            let n = engine.record_access(&ids)?;
            println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "recorded": n }))?);
        }
        Commands::ArchiveSession { paths, project, no_rebuild } => {
            let mut saved = Vec::new();
            let mut failed = 0;
            for path in paths {
                match memvault::archive::save(&engine.root, &path, project.clone()) {
                    Ok(entry) => saved.push(entry),
                    Err(error) => {
                        eprintln!("{}: {error:#}", path.display());
                        failed += 1;
                    }
                }
            }
            println!("{}", serde_json::to_string_pretty(&saved)?);
            if !no_rebuild && !saved.is_empty() {
                engine.rebuild()?;
            }
            anyhow::ensure!(failed == 0, "{failed} session file(s) failed to archive");
        }
        Commands::BackupPlan { check } => {
            let plan = memvault::archive::backup_plan(&engine.root)?;
            if let Some(path) = check {
                let expected: serde_json::Value = serde_json::from_reader(std::fs::File::open(path)?)?;
                anyhow::ensure!(plan == expected, "archive differs from the supplied backup plan");
                println!("Archive matches the supplied backup plan");
            } else {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            }
        }
        Commands::Ingest { source, project, watch, rescan } => {
            let mut force = rescan;
            loop {
                match memvault::ingest::ingest(&engine, &source, project.as_deref(), force) {
                    Ok(report) => {
                        force = false;
                        println!("{}", serde_json::to_string(&report)?);
                        if watch.is_none() {
                            anyhow::ensure!(report.failed == 0, "some inputs failed to ingest");
                            break;
                        }
                    }
                    Err(error) if watch.is_some() => eprintln!("ingest failed: {error:#}"),
                    Err(error) => return Err(error),
                }
                if let Some(seconds) = watch {
                    tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
                }
            }
        }
        Commands::VerifyArchive => {
            let entries = memvault::archive::verify(&engine.root)?;
            println!("{}", serde_json::to_string_pretty(&entries)?);
        }
        Commands::RestoreSession { id, output } => {
            memvault::archive::restore(&engine.root, &id, &output)?;
            println!("Restored {id} to {}", output.display());
        }
        Commands::ImportClaude { path, project } => {
            let ids = import_claude_jsonl(&engine, &path, project.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&ids)?);
        }
        Commands::Feedback {
            message,
            kind,
            project,
            agent,
            context,
            list,
            limit,
        } => {
            if list {
                let entries = engine.read_feedback(Some(limit))?;
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else {
                let mut entry = FeedbackEntry::new("cli", &kind, message.unwrap_or_default());
                entry.project = project;
                entry.agent = agent;
                entry.context = context;
                let path = engine.leave_feedback(&entry)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "saved": path.display().to_string(),
                        "entry": entry,
                    }))?
                );
            }
        }
        Commands::SyncTree { action } => match action {
            SyncTreeAction::Snapshot => {
                let res = engine.prolly_snapshot()?;
                println!("{}", serde_json::to_string_pretty(&res)?);
            }
            SyncTreeAction::Diff { remote_root } => {
                let res = engine.prolly_diff(&remote_root)?;
                println!("{}", serde_json::to_string_pretty(&res)?);
            }
            SyncTreeAction::Pull { url } => {
                let res = engine.prolly_pull_from_peer(&url).await?;
                println!("{}", serde_json::to_string_pretty(&res)?);
            }
        },
        Commands::CheckInvariants {
            path,
            symbols,
            scope,
            max_tokens,
            format,
        } => {
            let res = engine.check_invariants(
                path.as_deref(),
                &symbols,
                scope.as_deref(),
                max_tokens,
            )?;
            if format == "hook" {
                let hook = format_hook_output(&res);
                if hook.as_object().is_some_and(|m| !m.is_empty()) {
                    println!("{}", serde_json::to_string(&hook)?);
                }
            } else {
                println!("{}", serde_json::to_string_pretty(&res)?);
            }
        }
        Commands::SliceSession {
            session_id,
            target,
            max_tokens,
            max_hops,
        } => {
            let res = engine.slice_session(&session_id, &target, max_tokens, max_hops)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Commands::Context { action } => match action {
            ContextAction::List => {
                let entries = engine.context_list()?;
                println!("{}", serde_json::to_string_pretty(&entries)?);
            }
            ContextAction::Add {
                prefix,
                description,
            } => {
                let path = engine.context_add(&prefix, &description)?;
                println!("Saved context to {}", path.display());
            }
        },
        Commands::Mcp => {
            mcp::run_stdio_server(&engine, cli.mode)?;
        }
        Commands::Serve { bind } => {
            http::serve(engine, &bind).await?;
        }
    }

    Ok(())
}
