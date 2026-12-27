use anyhow::Result;
use clap::{Parser, Subcommand};
use memvault::http;
use memvault::mcp;
use memvault::model::{NoteTier, SearchEngine, SearchQuery};
use memvault::vault::VaultEngine;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "memvault", about = "Obsidian + Tantivy + SQLite FTS5 + Datalog AI memory workbench")]
struct Cli {
    /// Path to the Obsidian vault directory
    #[arg(long, env = "MEMVAULT_DIR", default_value = ".")]
    vault: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize vault folders (raw/sessions, lessons, _views, .mem)
    Init,
    /// Rebuild Tantivy, SQLite FTS5, Datalog materialized views, and Obsidian _views/
    Rebuild,
    /// Search lessons or raw sessions
    Search {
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
    /// Read a single note by ID
    Get { id: String },
    /// Inspect a Datalog materialized view (active|superseded|ungrounded|conflicts|project)
    Views {
        #[arg(long, default_value = "active")]
        kind: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Record an atomic distilled lesson and refresh views
    AddLesson {
        #[arg(long)]
        id: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        sources: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        supersedes: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        contradicts: Vec<String>,
        #[arg(long)]
        body: String,
    },
    /// Archive a raw session log and refresh indexes
    LogSession {
        #[arg(long)]
        id: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        #[arg(long)]
        body: String,
    },
    /// Run JSON-RPC 2.0 MCP server over stdio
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
        Commands::Get { id } => {
            let note = engine.get_note(&id)?;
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
            sources,
            supersedes,
            contradicts,
            body,
        } => {
            let path = engine.record_lesson(
                &id,
                &title,
                project.as_deref(),
                &tags,
                &sources,
                &supersedes,
                &contradicts,
                &body,
            )?;
            println!("Saved lesson to {}", path.display());
        }
        Commands::LogSession {
            id,
            title,
            project,
            tags,
            body,
        } => {
            let path = engine.archive_session(&id, &title, project.as_deref(), &tags, &body)?;
            println!("Archived session to {}", path.display());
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
