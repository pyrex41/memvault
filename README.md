# memvault

**v0.5.0 — local-first AI memory workbench over Obsidian Markdown.** Your Markdown is the single source of truth, and every index in `.mem/` can be thrown away and rebuilt.

`memvault` pairs immutable raw session logs (`raw/sessions/YYYY/MM/*.md`) with small, atomic distilled lessons (`lessons/*.md`), indexed by **Tantivy + SQLite FTS5** (hybrid RRF) and **Ascent Datalog + ATMS** views, with a **UniiChat-style temporal zoom tree**, **e-graph aliases**, **content-addressed Prolly tree sync**, **passive file/symbol invariants**, **zero-LLM ingest triage**, and **Weiser-style causal session slicing**.

A single `memvault` binary serves three MCP tool surfaces against the **exact same vault and `.mem/views.db`** (`--mode raw|simple|full` or `MEMVAULT_MODE`), with **`simple` (5 tools)** as the default.

## How it works

- **Markdown is the memory.** `raw/sessions/YYYY/MM/<id>.md` holds immutable session logs; `lessons/<id>.md` holds one distilled lesson per file with YAML frontmatter (`project`, `tags`, `aliases`, `paths`, `symbols`, `sources`, `supersedes`, `contradicts`, `assumptions`, `summary`). `_assumptions/<id>.md` persists retracted ATMS assumptions so deleting `.mem/` never loses state. Links are ordinary `[[wikilinks]]`.
- **Two search engines, one answer.** Tantivy (BM25, fuzzy matching, snippets) and SQLite FTS5 both index every note. Hybrid search fuses rankings with Reciprocal Rank Fusion, applies ACT-R base-level + 1-hop spreading activation, gives lessons a `1.05×` tie-break boost over raw sessions, and hides superseded/retracted lessons by default. An empty query returns recent sessions and live lessons.
- **Datalog, ATMS & conflict blame.** `src/datalog.rs` and `src/atms.rs` derive live/killed/unsupported facts, transitive `supersedes:` chains, ungrounded lessons, active contradiction pairs, and `mv_conflict_blame` (which assumption(s) to retract to resolve a conflict). `src/egraph.rs` unifies aliased terms via deterministic union-find.
- **Temporal zoom tree + Prolly sync.** Sessions receive monotonic `session_seq` slots in `global` and `project:<name>` scopes, fold into power-of-two parent summaries (`timeline`, `zoom`, `zoom_budget`), and snapshot into a BLAKE3 content-addressed Prolly tree (`sync-tree snapshot|diff|pull` and `/sync/*`).
- **Passive guardrails & slicing.** `src/triage.rs` silently scores existing live lessons on write and returns `possible_supersedes` / `possible_conflicts`. `src/invariants.rs` matches `paths:` globs and `symbols:` strictly against live lessons (`check-invariants` / `hooks/claude-pre-edit.sh`). `src/slice.rs` computes per-seed backward causal slices inside `get(id, target=...)` and `slice-session`.
- **Breadcrumbs when agents get stuck.** `_feedback/usage-log.md` is an append-only, human-readable log excluded from search indexing. Tool errors are logged there automatically; MCP capability probes (`ping`, `server/discover`, `resources/list`, `resources/templates/list`, `prompts/list`) are answered cleanly without spamming the log.

Key source files: `src/parser.rs`, `src/store.rs`, `src/vault.rs`, `src/datalog.rs`, `src/atms.rs`, `src/egraph.rs`, `src/tree.rs`, `src/prolly.rs`, `src/rank.rs`, `src/invariants.rs`, `src/triage.rs`, `src/slice.rs`, `src/mcp.rs`, and `src/http.rs`.

## Install and bootstrap your vault

You need Rust (or Nix) and any Obsidian vault folder.

**macOS / Linux, with Cargo:**

```sh
cargo build --release
mkdir -p ~/.local/bin
cp target/release/memvault ~/.local/bin/memvault
```

**macOS / Linux, with Nix:**

```sh
nix develop --command cargo build --release
cp target/release/memvault ~/.local/bin/memvault
```

Point `memvault` at your vault once and ensure `~/.local/bin` is on `PATH`:

```sh
# fish (~/.config/fish/config.fish)
set -gx MEMVAULT_DIR "$HOME/Obsidian/Vault"
fish_add_path "$HOME/.local/bin"

# bash / zsh (~/.bashrc or ~/.zshrc)
export MEMVAULT_DIR="$HOME/Obsidian/Vault"
export PATH="$HOME/.local/bin:$PATH"
```

`--vault <path>` overrides `MEMVAULT_DIR` on any command. Initialize, optionally import Claude Code transcripts, and build the indexes:

```sh
memvault init
memvault import-claude ~/.claude/projects --project myrepo  # optional
memvault rebuild
```

To try the bundled sample vault before installing:

```sh
cargo run -- --vault ./sample-vault rebuild
cargo run -- --vault ./sample-vault search "sqlite busy timeout"
```

Add `.mem/` to your vault's `.gitignore` (or Syncthing's `.stignore`) so indexes stay local and disposable per machine:

```gitignore
.mem/
```

## Modes (`--mode simple|full|raw`)

One `memvault` binary serves three MCP tool surfaces against the **exact same vault and `.mem/views.db`** (no tables are dropped when switching modes):

| Mode | MCP Tools | Purpose |
| :--- | :--- | :--- |
| `raw` | **3** (`search`, `get`, `leave_feedback`) | Minimal "data + search" baseline |
| `simple` *(default)* | **5** (`search`, `get`, `remember`, `log_session`, `leave_feedback`) | Lean daily workflow with passive triage, causal slicing inside `get(id, target=...)`, and automatic ACT-R access reinforcement |
| `full` | **17** | Complete research workbench (ATMS, e-graph aliases, monoidal zoom tree, Prolly tree sync, invariants, slicing) |

Pass `--mode raw|simple|full` globally or set `MEMVAULT_MODE=raw|simple|full`. `tools/call` accepts both simple and full tool names while `tools/list` exposes strictly the active mode's schema.

### `simple` mode tools (default, 5 tools)

| Tool | What it does |
| :--- | :--- |
| `search` | Hybrid Tantivy + FTS5 search across lessons and sessions (hides superseded/retracted lessons by default; empty query returns recent sessions and live lessons) |
| `get` | Read a lesson or session by ID (auto-records ACT-R access; when `target` is passed on a session, attaches a backward causal slice within `max_tokens`) |
| `remember` | Save an atomic distilled lesson to `lessons/<id>.md` (with optional `paths:`, `sources:`, `supersedes:`) and return `possible_supersedes` / `possible_conflicts` triage candidates |
| `log_session` | Archive a raw session transcript to `raw/sessions/YYYY/MM/<id>.md` (with optional `summary`) and re-index |
| `leave_feedback` | Append a comment, issue, frustration, or idea to `_feedback/usage-log.md` (excluded from search) |

### `full` mode tools (`--mode full`, 17 tools)

| Tool | What it does |
| :--- | :--- |
| `search_lessons` | Hybrid search over live distilled lessons filtered through Datalog/ATMS views |
| `search_sessions` | Search raw transcripts for exact symbols, errors, or provenance |
| `get_note` | Read a full lesson or session by ID (auto-records ACT-R access; optional `target` causal slice) |
| `record_lesson` | Write a distilled lesson (with `aliases`, `paths`, `symbols`, `assumptions`, `contradicts`, and zero-LLM triage) |
| `archive_session` | Archive a raw session (with optional leaf summary) and re-index |
| `query_views` | Inspect `active`, `superseded`, `ungrounded`, `conflicts` (with `blamed_assumptions`), `project`, `assumptions`, or `live` |
| `timeline` | Chronological zoom-tree timeline, scoped by project or vault |
| `zoom` | Expand a merged node into its children, or `span=1` for the raw transcript (optional `filter_path` causal slice) |
| `put_tree_node` | Write a leaf or merged summary node and update the Prolly snapshot |
| `pending_compactions` | List uncompacted leaves and sibling pairs ready to merge |
| `zoom_budget` | Monoidal frontier expansion fitting the best context into `max_tokens` |
| `retract_assumption` | Retract an assumption (persisted to `_assumptions/*.md`) and cascade staleness |
| `explain_fact` | Show a fact's ATMS justification chain, kill edges, conflicts, and `conflict_blame` |
| `record_access` | Manually append item IDs to the ACT-R access log |
| `check_invariants` | Return live invariants matching an edited file path or symbol within a token budget |
| `slice_session` | Per-seed backward causal slice of an archived session targeting a lesson, path, or symbol |
| `leave_feedback` | Append a comment, issue, or frustration to `_feedback/usage-log.md` |

## Wire it into your agent

Every harness runs `memvault --vault <vault> [--mode simple|full|raw] mcp` using absolute paths.

### The memory protocol (default `simple` mode)

Paste into your agent's global instructions (`CLAUDE.md`, `AGENTS.md`, `.goosehints`, or Cowork instructions):

```markdown
## Shared Memory (`memvault`)
- **Look up first:** Call `search(query, project?)` before non-trivial work. Pass `query: ""` to browse recent sessions and live lessons.
- **Read & slice:** Call `get(id)` to read a note. For long sessions, pass `target: "<path|symbol>"` and `max_tokens` to get a backward causal slice instead of reading everything.
- **Distill lessons:** Call `remember(...)` with `sources: ["<session-id>"]` for durable facts. Review `possible_supersedes` and `possible_conflicts` in the response and pass `supersedes:` when replacing an older lesson.
- **End of session:** Call `log_session(...)` with a concise `summary` to archive meaningful work.
- **Leave breadcrumbs:** Call `leave_feedback(...)` when a tool is confusing, slow, or broken.
```

*(If running `--mode full`, swap in `search_lessons`, `search_sessions`, `get_note`, `record_lesson`, `archive_session`, `timeline`, `zoom`, `zoom_budget`, `retract_assumption`, `explain_fact`, and `pending_compactions` / `put_tree_node`.)*

### Claude Code

Register the server (defaults to `simple`; add `--mode full` or `--mode raw` if desired):

```sh
claude mcp add --scope user memvault -- \
  "$HOME/.local/bin/memvault" --vault "$HOME/Obsidian/Vault" mcp

claude mcp list
```

Hooks in `~/.claude/settings.json` inject active lessons and the recent timeline on start, push file-scoped invariants before edits via `hooks/claude-pre-edit.sh` (which auto-derives `--scope` from the git repo name), nudge distillation before compaction, and rebuild on direct vault edits:

```json
{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "bash -c 'PROJ=$(basename \"$PWD\"); echo \"=== Active memvault lessons ($PROJ) ===\"; memvault views --kind project --project \"$PROJ\" 2>/dev/null || memvault views --kind active 2>/dev/null | head -n 30; echo \"=== Recent memvault timeline (project:$PROJ) ===\"; memvault timeline --scope \"project:$PROJ\" --recent-leaves 6 --max-chars 6000 2>/dev/null || true'"
          }
        ]
      }
    ],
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
    ],
    "PreCompact": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "echo 'Reminder: Before context compacts, call memvault log_session (with a concise summary) and remember for durable insights.'"
          }
        ]
      }
    ],
    "PostToolUse": [
      {
        "matcher": "Write|Edit",
        "hooks": [
          {
            "type": "command",
            "command": "bash -c 'if echo \"$CLAUDE_TOOL_INPUT\" | grep -q \"Obsidian/Vault\"; then memvault rebuild >/dev/null 2>&1; fi'"
          }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "memvault rebuild >/dev/null 2>&1 || true"
          }
        ]
      }
    ]
  }
}
```

| Hook | Trigger | Behavior |
| :--- | :--- | :--- |
| `SessionStart` | Session opens | Injects active lessons plus the recent timeline for the current repo |
| `PreToolUse` | Before Write or Edit | Runs `hooks/claude-pre-edit.sh` → `check-invariants --path "$FILE" --scope "$REPO" --format hook` |
| `PreCompact` | Before compaction | Nudges Claude to archive the session and record durable lessons |
| `PostToolUse` | After Write or Edit | Rebuilds indexes and `_views/*.md` when vault files are edited directly |
| `Stop` | End of turn/session | Keeps local `.mem/` indexes and Obsidian `_views/` synchronized |

### Claude Cowork (Claude Desktop)

Edit `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS) or `%APPDATA%\Claude\claude_desktop_config.json` (Windows):

```json
{
  "mcpServers": {
    "memvault": {
      "command": "/Users/YOUR_USER/.local/bin/memvault",
      "args": ["--vault", "/Users/YOUR_USER/Obsidian/Vault", "--mode", "simple", "mcp"]
    }
  }
}
```

Restart Claude Desktop and check that the 5 `simple` tools (or 3 for `raw`, 17 for `full`) show up.

### Goose

Edit `~/.config/goose/config.yaml`:

```yaml
extensions:
  memvault:
    name: memvault
    type: stdio
    cmd: /Users/YOUR_USER/.local/bin/memvault
    args:
      - --vault
      - /Users/YOUR_USER/Obsidian/Vault
      - --mode
      - simple
      - mcp
    enabled: true
```

### OpenCode

Add to `~/.config/opencode/opencode.json` or a project-local `opencode.json`:

```json
{
  "mcp": {
    "memvault": {
      "type": "local",
      "command": [
        "/Users/YOUR_USER/.local/bin/memvault",
        "--vault",
        "/Users/YOUR_USER/Obsidian/Vault",
        "--mode",
        "simple",
        "mcp"
      ],
      "enabled": true
    }
  }
}
```

### Pi (CLI)

```markdown
## Shared Memory (`memvault` CLI)
Use `memvault` (vault set via `$MEMVAULT_DIR`):
- Browse recent: `memvault search --project <repo>`
- Search lessons/sessions: `memvault search [--tier lesson|session] [--project <repo>] "<query>"`
- Read (or slice a session): `memvault get <id> [--target <path|symbol>] [--max-tokens 1200]`
- Remember lesson: `memvault remember --id "<slug>" --title "<title>" --project "<repo>" [--alias a] [--path "src/*.rs"] [--symbol fn_name] --sources "<session-id>" --supersedes "<old-id>" --body "<markdown>"` (alias: `add-lesson`)
- Archive session: `memvault log-session --id "<YYYY-MM-DD-slug>" --title "<title>" --project "<repo>" --summary "<leaf-summary>" --body "<markdown>"`
- Check active file invariants: `memvault check-invariants --path <file> --scope <repo> [--format json|hook]`
- Semantic views: `memvault views --kind active|superseded|ungrounded|conflicts|project|assumptions|live`
- Timeline & zoom: `memvault timeline --scope project:<repo>` / `memvault zoom --scope project:<repo> --start-seq <N> --span <S> [--filter-path <target>]` / `memvault zoom-budget --scope project:<repo> --query "<q>" --max-tokens 2000`
- ATMS & slicing: `memvault retract-assumption <id> --reason "..."` / `memvault explain-fact <id>` / `memvault slice-session <session-id> --target <target> --max-tokens 1200`
- Prolly tree sync: `memvault sync-tree snapshot` / `diff --remote-root <hex>` / `pull --url http://<peer>:7777`
- Feedback: `memvault feedback "<msg>" --kind issue --project "<repo>"` (or `--list --limit 50`)
```

## Multiple machines and HTTP mode

**Offline-first.** Sync the Obsidian vault with Git or Syncthing, ignoring `.mem/`. Each machine rebuilds local Tantivy and SQLite indexes from Markdown.

**Live HTTP server (and Prolly peer sync over HTTP/1.0).**

```sh
memvault --vault /path/to/vault serve --bind 127.0.0.1:7777
```

Endpoints:
- Core: `GET /health`, `POST /rebuild`, `GET /search?q=&tier=&project=&include_superseded=&engine=&limit=`, `GET /notes/:id?target=&max_tokens=`, `GET /views/:kind?project=`, `POST /lessons`, `POST /sessions`
- Tree & ATMS: `GET /timeline`, `GET /zoom`, `POST /tree-nodes`, `GET /pending-compactions`, `POST /zoom-budget`, `POST /retract-assumption`, `GET /explain/:id`, `POST /record-access`
- Invariants & slicing: `POST /invariants/check`, `POST /sessions/:id/slice`
- Prolly sync: `GET /sync/head`, `GET /sync/chunks/:hash`, `PUT /sync/chunks/:hash`, `POST /sync/diff`
- Feedback: `GET /feedback?limit=`, `POST /feedback`

## Windows

**Prerequisites.** Install rustup (`x86_64-pc-windows-msvc`) and Visual Studio Build Tools with *Desktop development with C++*.

```powershell
cargo build --release
$BinDir = "$env:USERPROFILE\.local\bin"
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
Copy-Item .\target\release\memvault.exe "$BinDir\memvault.exe"
[Environment]::SetEnvironmentVariable("MEMVAULT_DIR", "$env:USERPROFILE\Obsidian\Vault", "User")
```

Bootstrap and register with Claude Code:

```powershell
memvault init
memvault import-claude "$env:USERPROFILE\.claude\projects" --project myrepo
memvault rebuild
claude mcp add --scope user memvault -- `
  "$env:USERPROFILE\.local\bin\memvault.exe" --vault "$env:USERPROFILE\Obsidian\Vault" mcp
```

Avoid sharing `.mem/` between Windows and WSL2 over `/mnt/c` (SQLite WAL and Tantivy mmap behave poorly over 9P); keep separate `.mem/` directories or use `memvault serve`.

## Leave breadcrumbs for improvement

`_feedback/usage-log.md` is plain Markdown excluded from search indexing:

```sh
memvault feedback "search --tier lesson ignored --project" \
  --kind issue --project memvault --agent claude-code --context "search --tier lesson"
memvault feedback --list --limit 20
```

From MCP, call `leave_feedback`; over HTTP, use `POST /feedback` and `GET /feedback?limit=20`. Real MCP tool errors are logged automatically with `kind: "error"`. Standard capability probes (`ping`, `server/discover`, `resources/list`, `resources/templates/list`, `prompts/list`) are handled cleanly without logging noise.

## Check that it works

Against the bundled `sample-vault`:

1. `memvault --vault ./sample-vault rebuild` indexes sessions/lessons and writes `_views/active-lessons.md`, `conflicts.md`, `ungrounded.md`, and `timeline-project-memvault.md`.
2. `memvault --vault ./sample-vault search "sqlite"` returns `sqlite-wal-and-busy-timeout` and omits the superseded `sqlite-busy-timeout-old`.
3. `memvault --vault ./sample-vault search` (empty query) lists recent sessions and live lessons.
4. `memvault --vault ./sample-vault get 2026-12-26-zoom-tree --target zoom` attaches a backward causal slice.
5. `memvault --vault ./sample-vault timeline --scope project:memvault` shows the chronological leaves.
6. `memvault --vault ./sample-vault sync-tree snapshot` builds `.mem/prolly/HEAD`.

## Evaluating Modes

### Layer A — Deterministic Offline Benchmark

```sh
cargo test --test eval_modes -- --nocapture
```

Seeds a synthetic vault (32 noisy multi-turn sessions, 12 lessons with transitive `supersedes:` chains, 2 retracted ATMS assumptions, 1 active conflict, and file-scoped `paths:` invariants) and prints a Markdown comparison table.

### Layer B — Live Agent A/B Runner

```sh
# Dry run (validates configs & prints commands)
python3 eval/run_live.py --dry-run

# OpenCode with free Nemotron model
python3 eval/run_live.py --harness opencode --model opencode/nemotron-3.5-lightning-free --vault sample-vault

# Claude Code
python3 eval/run_live.py --harness claude --vault sample-vault
```

Writes a side-by-side Markdown report to `eval/results.md`.

### Recorded Eval Results (`v0.5.0`)

**Offline Benchmark (`cargo test --test eval_modes -- --nocapture`)**

| Metric | `raw` (3 tools) | `simple` (5 tools) | `full` (17 tools) |
| :--- | ---: | ---: | ---: |
| MCP `tools/list` chars | 1386 | 2361 | 6665 |
| MCP `tools/list` est. tokens | 347 | 591 | 1667 |
| Retrieval Precision@3 | 0.33 | 0.33 | 0.33 |
| Retrieval Recall@3 | 1.00 | 1.00 | 1.00 |
| Top-5 staleness leakage | 39.1% | 0.0% | 0.0% |
| Session/context tokens | 212 (full) | 99 (sliced) | 423 (zoom_budget<=800) |
| Guardrail active/stale hits (`src/store.rs`) | n/a | 1/0 (via CLI/hook) | 1/0 (CLI/hook/MCP) |

**Live OpenCode Eval (`opencode/nemotron-3.5-lightning-free`, `sample-vault`, 3 tasks × 3 modes, see `eval/results.md`)**

| Mode | Total Time | Total Tool Calls | Total Tokens | Expected Hit | Feedback Errors | Cost |
| :--- | ---: | ---: | ---: | :---: | ---: | ---: |
| `raw` (3 tools) | 72.22s | 22 | 52,726 | 3/3 | 0 | $0.00 |
| `simple` (5 tools) | 61.08s | 12 | 36,380 | 3/3 | 0 | $0.00 |
| `full` (17 tools) | 64.72s | 8 | 29,864 | 3/3 | 0 | $0.00 |

## Branches & Tags

- `master` — unified multi-mode `v0.5.0` (`--mode raw|simple|full`, shared `.mem/views.db`, eval framework)
- `v0.4.0-research` — tag preserving the pre-merge `v0.4.0` research state
- `feat/v0.5-simple` — standalone lean branch (SQLite `WITH RECURSIVE` CTEs, no `ascent`/`blake3`)

## License

No license file is declared yet.
