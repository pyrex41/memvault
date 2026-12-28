use anyhow::Result;
use clap::{Parser, Subcommand};
use memvault::feedback::FeedbackEntry;
use memvault::http;
use memvault::import::import_claude_jsonl;
use memvault::invariants::format_hook_output;
use memvault::mcp;
use memvault::model::{NoteTier, SearchEngine, SearchQuery};
use memvault::vault::VaultEngine;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "memvault",
    about = "Obsidian + Tantivy + SQLite FTS5 local-first AI memory workbench"
)]
struct Cli {
    /// Path to the Obsidian vault directory
    #[arg(long, env = "MEMVAULT_DIR", default_value = ".")]
    vault: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize vault folders (raw/sessions, lessons, _views, _feedback, .mem)
    Init,
    /// Rebuild Tantivy, SQLite FTS5, recursive CTE views, and Obsidian _views/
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
    /// Read a note by ID (auto-records ACT-R access; optionally slices a session with --target)
    Get {
        id: String,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        max_tokens: Option<u32>,
    },
    /// Inspect a materialized view (active|superseded|ungrounded|conflicts|project)
    Views {
        #[arg(long, default_value = "active")]
        kind: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Save an atomic distilled lesson and run silent triage
    #[command(alias = "add-lesson")]
    Remember {
        #[arg(long)]
        id: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        /// File paths or globs that trigger this invariant in check-invariants
        #[arg(long = "path", alias = "paths", value_delimiter = ',')]
        paths: Vec<String>,
        /// Code symbols that trigger this invariant in check-invariants
        #[arg(long = "symbol", alias = "symbols", value_delimiter = ',')]
        symbols: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        sources: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        supersedes: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        contradicts: Vec<String>,
        #[arg(long)]
        body: String,
    },
    /// Archive a full raw session transcript (with optional summary) and refresh indexes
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
    /// Import Claude Code JSONL transcripts (file or directory) into raw/sessions/
    ImportClaude {
        path: PathBuf,
        #[arg(long)]
        project: Option<String>,
    },
    /// Passive push-memory check: return active invariants matching a file path or symbol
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
    /// Run JSON-RPC 2.0 MCP server over stdio (5 tools)
    Mcp,
    /// Run HTTP API server
    Serve {
        #[arg(long, default_value = "127.0.0.1:7777")]
        bind: String,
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
        } => {
            let note = engine.get_note(&id, target.as_deref(), max_tokens)?;
            println!("{}", serde_json::to_string_pretty(&note)?);
        }
        Commands::Views { kind, project } => {
            let rows = engine.list_view(&kind, project.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&rows)?);
        }
        Commands::Remember {
            id,
            title,
            project,
            tags,
            paths,
            symbols,
            sources,
            supersedes,
            contradicts,
            body,
        } => {
            let out = engine.record_lesson(
                &id,
                &title,
                project.as_deref(),
                &tags,
                &paths,
                &symbols,
                &sources,
                &supersedes,
                &contradicts,
                &body,
            )?;
            if out.possible_supersedes.is_empty() && out.possible_conflicts.is_empty() {
                println!("Saved lesson to {}", out.path.display());
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "id": out.id,
                        "saved": out.path.display().to_string(),
                        "possible_supersedes": out.possible_supersedes,
                        "possible_conflicts": out.possible_conflicts,
                    }))?
                );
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
        Commands::ImportClaude { path, project } => {
            let ids = import_claude_jsonl(&engine, &path, project.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&ids)?);
        }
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
        Commands::Mcp => {
            mcp::run_stdio_server(&engine)?;
        }
        Commands::Serve { bind } => {
            http::serve(engine, &bind).await?;
        }
    }

    Ok(())
}
