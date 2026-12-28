# memvault

**v0.5.0 — lean local-first AI memory over Obsidian Markdown.** Your Markdown is the single source of truth; `.mem/` indexes can always be thrown away and rebuilt.

`memvault` pairs **raw session transcripts** (`raw/sessions/YYYY/MM/*.md`) with **atomic distilled lessons** (`lessons/*.md`), indexed by **Tantivy + SQLite FTS5** (hybrid RRF) and **SQLite `WITH RECURSIVE` CTE views** for transitive `supersedes:` chains, project context, ungrounded lessons, and conflicts.

- **5-tool MCP surface** — `search`, `get`, `remember`, `log_session`, and `leave_feedback` — keeping agent context windows small.
- **Passive guardrails & synthesis** — zero-LLM triage runs inside `remember`, backward causal session slicing runs inside `get(id, target=...)`, ACT-R access reinforcement updates automatically inside `get`, and `check-invariants` pushes active file/symbol rules via CLI/hook/HTTP with zero MCP tool slots.
- **Git/Syncthing friendly** — plain Obsidian Markdown files, zero distributed-sync machinery required.

## Quick Start

```bash
cargo build --release
memvault --vault ~/Obsidian/Vault init
memvault --vault ~/Obsidian/Vault rebuild
```

## MCP Server (5 Tools)

Every harness runs the same stdio MCP command:

```bash
memvault --vault /absolute/path/to/vault mcp
```

MCP exposes five tools:

| Tool | What it does |
| :--- | :--- |
| `search` | Hybrid Tantivy + FTS5 search across lessons and sessions (hides superseded lessons by default; empty query returns recent sessions and active lessons) |
| `get` | Read a lesson or session by ID (auto-records ACT-R access; when `target` is passed on a session, attaches a backward causal slice within `max_tokens`) |
| `remember` | Save a distilled lesson to `lessons/<id>.md` (with optional `paths:` globs, `sources:`, `supersedes:`) and return `possible_supersedes` / `possible_conflicts` triage candidates |
| `log_session` | Archive a raw session transcript to `raw/sessions/YYYY/MM/<id>.md` (with optional `summary`) and re-index |
| `leave_feedback` | Append a comment, issue, frustration, or idea to `_feedback/usage-log.md` (excluded from search; MCP errors are logged automatically) |

### Suggested Memory Protocol

```markdown
## Shared Memory (`memvault`)
- **Look up first:** Call `search(query, project?)` before non-trivial work. Pass `query: ""` to browse recent sessions and active lessons.
- **Read & slice:** Call `get(id)` to read a note. For long sessions, pass `target: "<path|symbol>"` and `max_tokens` to get a backward causal slice instead of reading everything.
- **Distill lessons:** Call `remember(...)` with `sources: ["<session-id>"]` for durable facts. Review `possible_supersedes` and `possible_conflicts` in the response and add `supersedes:` when replacing an older lesson.
- **Archive transcripts:** Call `log_session(...)` with a concise `summary` at the end of a meaningful session.
- **Leave breadcrumbs:** Call `leave_feedback(...)` whenever a tool is confusing, slow, or broken.
```

## CLI Commands

- `memvault init` — initialize `raw/sessions`, `lessons`, `_views`, `_feedback`, `.mem`
- `memvault rebuild` — rebuild Tantivy, SQLite FTS5, recursive CTE views, and `_views/*.md`
- `memvault search [query] [--tier lesson|session] [--project <name>] [--include-superseded] [--limit 10]`
- `memvault get <id> [--target <path|symbol>] [--max-tokens 1200]`
- `memvault views --kind <active|superseded|ungrounded|conflicts|project> [--project <name>]`
- `memvault remember --id <id> --title <t> --body <b> [--project <p>] [--tags a,b] [--path glob] [--symbol sym] [--sources s] [--supersedes old] [--contradicts other]` (alias: `add-lesson`)
- `memvault log-session --id <id> --title <t> --body <b> [--summary <s>] [--project <p>] [--tags a,b]`
- `memvault import-claude <path> [--project <name>]`
- `memvault check-invariants [--path <file>] [--symbol <sym>...] [--scope <repo>] [--max-tokens 400] [--format json|hook]`
- `memvault feedback "<msg>" [--kind feedback|issue|frustration|idea|praise] [--project <p>] [--agent <a>] [--context <c>]` (or `--list`)
- `memvault mcp` — run stdio JSON-RPC 2.0 MCP server (5 tools)
- `memvault serve [--bind 127.0.0.1:7777]` — run HTTP API server

## HTTP API

- `GET /health`
- `POST /rebuild`
- `GET /search?q=&tier=&project=&include_superseded=&engine=&limit=`
- `GET /notes/:id?target=&max_tokens=`
- `GET /views/:kind?project=`
- `POST /lessons`
- `POST /sessions`
- `POST /invariants/check`
- `POST /feedback` and `GET /feedback?limit=`

## Claude Code Hook

To push active file-scoped invariants on `Edit`/`Write` without spending MCP tool slots, wire `hooks/claude-pre-edit.sh` as a `PreToolUse` hook (it derives the repo name via `git rev-parse --show-toplevel` and passes `--scope "$REPO"`):

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Edit|Write",
        "hooks": [
          {
            "type": "command",
            "command": "MEMVAULT_DIR=/abs/path/to/vault /abs/path/to/memvault/hooks/claude-pre-edit.sh"
          }
        ]
      }
    ]
  }
}
```

## Upgrading from `v0.4.0`

Opening an older `.mem/views.db` automatically drops legacy v0.3/v0.4 tables (`assumptions`, `tree_nodes`, `mv_prolly_heads`, etc.) — run `memvault rebuild` to refresh FTS5 and recursive CTE views. The full pre-simplification research architecture remains available at git tag `v0.4.0-research`.
