# memvault

Local-first AI memory workbench built on top of an Obsidian vault.

## Architecture

- **Canonical store (Obsidian Markdown):**
  - `raw/sessions/YYYY/MM/<id>.md` — immutable raw session dumps (never loaded by default).
  - `lessons/<id>.md` — short, atomic distilled lessons with YAML frontmatter (`project`, `tags`, `supersedes`, `contradicts`, `sources`) and `[[wikilinks]]`.
  - `_views/*.md` — auto-generated read-only Obsidian Markdown tables mirroring the Datalog materialized views.
- **Disposable local indexes (`.mem/`, gitignored):**
  - `.mem/tantivy/` — Tantivy BM25 + fuzzy + snippet full-text index.
  - `.mem/views.db` — SQLite storing EDB facts, an FTS5 fallback index (`notes_fts`), and materialized Datalog IDB views (`active_lessons`, `superseded_lessons`, `project_context`, `ungrounded_lessons`, `conflict_pairs`).
- **Interfaces:**
  - **CLI:** `memvault init | rebuild | search | log-session | add-lesson | views | mcp | serve`
  - **MCP (stdio):** JSON-RPC 2.0 server (`memvault --vault /path/to/vault mcp`) exposing `search_lessons`, `search_sessions`, `get_note`, `record_lesson`, `archive_session`, and `query_views`.
  - **HTTP API:** `memvault --vault /path/to/vault serve --bind 127.0.0.1:7777` (for Tailscale/multi-machine access).

## Quickstart

```bash
# Build
cargo build --release

# Index the included sample vault and export Obsidian _views/
cargo run -- --vault ./sample-vault rebuild

# Search active lessons (Tantivy BM25 filtered through Datalog active_lessons view)
cargo run -- --vault ./sample-vault search "sqlite busy timeout"

# Search using SQLite FTS5 backend instead of Tantivy
cargo run -- --vault ./sample-vault search --engine fts5 "sqlite"

# Search raw sessions explicitly
cargo run -- --vault ./sample-vault search --tier session "WAL"

# Inspect materialized Datalog views
cargo run -- --vault ./sample-vault views --kind active
cargo run -- --vault ./sample-vault views --kind conflicts
cargo run -- --vault ./sample-vault views --kind ungrounded

# Record a new lesson superseding an older one
cargo run -- --vault ./sample-vault add-lesson \
  --id "sqlite-wal-v2" \
  --title "Use WAL + busy_timeout=5000 + synchronous=NORMAL" \
  --project "memvault" \
  --tags "sqlite,concurrency" \
  --supersedes "sqlite-wal-and-busy-timeout" \
  --sources "2026-12-25-sqlite-wal" \
  --body "Always set PRAGMA journal_mode=WAL, synchronous=NORMAL, and busy_timeout=5000 on every connection."
```

## MCP Configuration (Claude Code / Cursor / etc.)

```json
{
  "mcpServers": {
    "memvault": {
      "command": "/path/to/memvault/target/release/memvault",
      "args": ["--vault", "/path/to/your/obsidian-vault", "mcp"]
    }
  }
}
```
