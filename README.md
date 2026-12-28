# memvault

**v0.5.0 — early software.** Expect rough edges. The Markdown is yours, and every index can be thrown away and rebuilt.

memvault is a local-first memory workbench for AI agents, built on an Obsidian vault. Raw sessions are archived as Markdown and distilled into small, atomic lessons. Two search engines index the text, and a Datalog program works out which lessons are still true. A chronological zoom tree — inspired by UniiChat, without a hard byte cap — lets an agent pick up days or weeks of work without throwing the past away.

Your agent can reach it from the CLI, over MCP (Claude Code, Cowork, Goose, OpenCode), or through a small HTTP API. Open the same folder in Obsidian and it is just a vault of linked notes. No hosted service, no account, no proprietary database.

## How it works

- **Markdown is the memory.** `raw/sessions/YYYY/MM/<id>.md` holds immutable session logs; `lessons/<id>.md` holds one distilled lesson per file, with YAML frontmatter for `project`, `tags`, `sources` (the sessions it came from), `supersedes`, `contradicts`, and `summary`. Links are ordinary `[[wikilinks]]`, so Obsidian's graph works with no plugin. Delete every derived file and `memvault rebuild` recreates them from the Markdown.
- **Two search engines, one answer.** Tantivy (BM25, fuzzy matching, snippets) and SQLite FTS5 both index every note. Hybrid search fuses their rankings with Reciprocal Rank Fusion and then filters through the materialized views, so a superseded lesson doesn't silently contradict the current one. `--include-superseded` and `--engine tantivy|fts5` let you look under the hood.
- **Datalog decides what's current.** Ascent rules in `src/datalog.rs` derive the semantic views — active lessons, everything superseded (transitively), ungrounded lessons with no session provenance, active contradiction pairs, and project context followed across wikilinks — plus the tree's pending compactions. The results land in SQLite and as readable Markdown mirrors in `_views/` alongside the chronological timelines.
- **A zoom tree over time.** Each session gets a monotonic `session_seq` in `global` and `project:<name>` scopes, starts as a leaf with a one-line summary, and neighboring leaves fold into aligned power-of-two parent summaries. There is no hard byte cap on the view: `timeline` shows the prefix-stable recent past, `zoom` opens any merged node back into its two children or the full transcript plus derived lessons, `pending_compactions` lists ready sibling pairs, and `put_tree_node` folds them. No LLM API key is needed inside memvault — your agent writes the summaries. Detail fades with age, nothing is lost.
- **Three ways in.** The CLI for you, MCP over stdio for agents, and HTTP on localhost for everything else. They all read the same indexes, and writes through MCP or HTTP refresh the views immediately.
- **Breadcrumbs when agents get stuck.** `_feedback/usage-log.md` is an append-only, human-readable log of comments, issues, ideas, and frustrations left from any surface. MCP tool errors are logged there automatically too. It is excluded from search indexing, synced with your vault, and easy to read when deciding what to fix next.

The design is in the source. Start with `src/datalog.rs` (the rules), `src/tree.rs` (the zoom tree), `src/parser.rs` (what frontmatter means), and `src/vault.rs` (how scanning, indexing, and views fit together); `src/mcp.rs` and `src/http.rs` are the two server surfaces.

## Install and bootstrap your vault

You need Rust (or Nix) and a vault folder — any Obsidian vault will do.

**macOS / Linux, with Cargo:**

```sh
unzip memvault.zip
cd memvault
cargo build --release
mkdir -p ~/.local/bin
cp target/release/memvault ~/.local/bin/memvault
```

**macOS / Linux, with Nix:**

```sh
cd memvault
nix develop --command cargo build --release
cp target/release/memvault ~/.local/bin/memvault
```

Point `memvault` at your vault once, and make sure `~/.local/bin` is on `PATH`:

```sh
# fish (~/.config/fish/config.fish)
set -gx MEMVAULT_DIR "$HOME/Obsidian/Vault"
fish_add_path "$HOME/.local/bin"

# bash / zsh (~/.bashrc or ~/.zshrc)
export MEMVAULT_DIR="$HOME/Obsidian/Vault"
export PATH="$HOME/.local/bin:$PATH"
```

`--vault <path>` overrides `MEMVAULT_DIR` on any command. Then initialize, optionally import your existing Claude Code transcripts, and build the indexes:

```sh
memvault init

# Optional: pull existing Claude Code JSONL transcripts into raw/sessions/
memvault import-claude ~/.claude/projects --project myrepo

# Build Tantivy, SQLite FTS5, Datalog views, pending compactions, and Obsidian _views/
memvault rebuild
```

To try the bundled sample vault before installing anything, run `cargo run -- --vault ./sample-vault rebuild`, then `cargo run -- --vault ./sample-vault search "sqlite busy timeout"`.

Add `.mem/` to your vault's `.gitignore` (or Syncthing's `.stignore`) so the Tantivy index and SQLite database stay local and disposable per machine, while only plain Markdown syncs:

```gitignore
.mem/
```

## Wire it into your agent

Every harness runs the same command — `memvault --vault <vault> --mode <simple|full|raw> mcp` (or `MEMVAULT_MODE=...`) — as a local stdio MCP server, sharing a single `.mem/views.db` across all modes. Use absolute paths in config files; relative ones break when the agent starts in a different directory.

MCP exposes seventeen tools:

| Tool | What it does |
| :--- | :--- |
| `search_lessons` | Hybrid search over active lessons, filtered by Datalog views |
| `search_sessions` | Search raw transcripts for exact symbols, errors, or provenance |
| `get_note` | Read a full lesson or session by ID |
| `record_lesson` | Write a distilled lesson (with `aliases`, `paths`, `symbols`, and zero-LLM triage) and refresh views |
| `archive_session` | Archive a raw session (with a leaf summary) and re-index |
| `query_views` | Inspect `active`, `superseded`, `ungrounded`, `conflicts`, or `project` |
| `timeline` | Chronological zoom-tree timeline, scoped by project or vault |
| `zoom` | Expand a merged node into its children, or `span=1` for the raw transcript |
| `put_tree_node` | Write a leaf or merged summary node |
| `pending_compactions` | List sibling pairs ready to merge |
| `zoom_budget` | Monoidal frontier expansion fitting the best context into `max_tokens` |
| `retract_assumption` | Retract an assumption (persisted to `_assumptions/*.md`) and cascade staleness |
| `explain_fact` | Show a fact's ATMS justification chain, kill edges, and active conflicts |
| `record_access` | Record accessed item IDs to reinforce ACT-R base-level and spreading activation |
| `check_invariants` | Return ATMS-live invariants matching an edited file path or symbol within a token budget |
| `slice_session` | Backward causal slice of an archived session targeting a lesson, path, or symbol |
| `leave_feedback` | Append a comment, issue, or frustration to `_feedback/usage-log.md` |

### The memory protocol

Paste this into your agent's global instructions so it actually uses the memory:

```markdown
## Shared Memory (`memvault`)
- **Semantic lookup first:** Before solving a non-trivial bug or architectural task,
  call `search_lessons` (filtered by `project` when relevant).
- **Chronological context & zoom:** Use `timeline(scope="project:<repo>")` to review
  recent work over days or weeks. Call `zoom(scope, start_seq, span)` to expand a
  merged summary into its two child halves, or `span=1` to read the full raw
  transcript and linked lessons.
- **Exact fallback search:** Call `search_sessions` when you know an exact symbol,
  error, or file name that may not appear in a summary.
- **Persist & supersede:** Call `record_lesson` with `sources: ["<session-id>"]` for
  durable lessons; pass `supersedes: ["<old-id>"]` when replacing an older rule.
- **End of session:** Call `archive_session` with a rich `summary` (which seeds the
  `level=0` tree leaf immediately). Optionally call `pending_compactions` and merge
  ready sibling pairs with `put_tree_node`.
- **Leave breadcrumbs:** When a tool is confusing, slow, or broken, call
  `leave_feedback` with `kind` (`issue`, `frustration`, `idea`, `feedback`, or
  `praise`), `message`, and optional `context` describing what you were trying to do.
  MCP tool errors are recorded automatically, so you only need to log the human parts.
```

### Claude Code

Register the server:

```sh
claude mcp add --scope user memvault -- \
  "$HOME/.local/bin/memvault" --vault "$HOME/Obsidian/Vault" mcp

claude mcp list
```

Hooks in `~/.claude/settings.json` inject active lessons and the recent timeline when a session opens, nudge distillation before compaction, and keep indexes current when you edit vault files directly:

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
    "PreCompact": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "echo 'Reminder: Before context compacts, call memvault archive_session (with a concise summary), record_lesson for durable insights, and check pending_compactions if any sibling tree nodes are ready to merge via put_tree_node.'"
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
| `SessionStart` | Session opens | Injects Datalog-filtered active lessons plus the prefix-stable chronological timeline for the current repo |
| `PreCompact` | Before compaction | Nudges Claude to archive the session with a leaf summary, record lessons, and merge ready tree nodes |
| `PostToolUse` | After Write or Edit | Rebuilds Tantivy, SQLite FTS5, Datalog views, and `_views/*.md` when vault files are edited directly |
| `Stop` | End of turn/session | Keeps local `.mem/` indexes and Obsidian `_views/` synchronized |

Add the [memory protocol](#the-memory-protocol) to `~/.claude/CLAUDE.md`.

### Claude Cowork (Claude Desktop)

Edit Claude Desktop's MCP config — `~/Library/Application Support/Claude/claude_desktop_config.json` on macOS, `%APPDATA%\Claude\claude_desktop_config.json` on Windows — with absolute paths:

```json
{
  "mcpServers": {
    "memvault": {
      "command": "/Users/YOUR_USER/.local/bin/memvault",
      "args": ["--vault", "/Users/YOUR_USER/Obsidian/Vault", "mcp"]
    }
  }
}
```

Restart Claude Desktop and check that all seventeen tools show up in Cowork. Paste the [memory protocol](#the-memory-protocol) into your Cowork global or folder instructions. Because `record_lesson`, `archive_session`, and `put_tree_node` refresh the SQLite views and `_views/*.md` themselves, Cowork stays in sync without shell hooks.

### Goose

Run `goose configure` → Add Extension → Command-line Extension, or edit `~/.config/goose/config.yaml`:

```yaml
extensions:
  memvault:
    name: memvault
    type: stdio
    cmd: /Users/YOUR_USER/.local/bin/memvault
    args:
      - --vault
      - /Users/YOUR_USER/Obsidian/Vault
      - mcp
    enabled: true
```

Add the [memory protocol](#the-memory-protocol) to `~/.config/goose/.goosehints` (or your repo's `.goosehints`).

### OpenCode

Add to `~/.config/opencode/opencode.json`, or a project-local `opencode.json`:

```json
{
  "mcp": {
    "memvault": {
      "type": "local",
      "command": [
        "/Users/YOUR_USER/.local/bin/memvault",
        "--vault",
        "/Users/YOUR_USER/Obsidian/Vault",
        "mcp"
      ],
      "enabled": true
    }
  }
}
```

Add the [memory protocol](#the-memory-protocol) to `AGENTS.md`.

### Pi

Pi works cleanly with the CLI directly, using `$MEMVAULT_DIR` for the vault. Add this to `~/.pi/agent/AGENTS.md` (or your repo's `AGENTS.md`):

```markdown
## Shared Memory (`memvault` CLI)
Use `memvault` (vault set via `$MEMVAULT_DIR`):
- Search active lessons: `memvault search --tier lesson --project <repo> "<query>"`
- Search raw transcripts: `memvault search --tier session "<query>"`
- Read note: `memvault get <id>`
- Semantic views: `memvault views --kind active|superseded|ungrounded|conflicts|project`
- Chronological timeline: `memvault timeline --scope project:<repo> --recent-leaves 8`
- Zoom branch or leaf transcript: `memvault zoom --scope project:<repo> --start-seq <N> --span <1|2|4|...> --offset 0 --limit 16000`
- Check ready tree merges: `memvault pending-compactions --scope project:<repo>`
- Write leaf or merged node: `memvault put-node --scope project:<repo> --level <L> --start-seq <N> --summary "<text>"`
- Record lesson: `memvault add-lesson --id "<slug>" --title "<title>" --project "<repo>" --sources "<session-id>" --supersedes "<old-id>" --body "<markdown>"`
- Archive session: `memvault log-session --id "<YYYY-MM-DD-slug>" --title "<title>" --project "<repo>" --summary "<leaf-summary>" --body "<markdown>"`
- Leave feedback: `memvault feedback "<what was frustrating>" --kind issue --project "<repo>" --context "<tool or command>"`
- Read recent feedback: `memvault feedback --list --limit 50`
```

## Multiple machines and HTTP mode

**Offline-first (recommended to start).** Sync the Obsidian vault with Git or Syncthing, ignoring `.mem/`. Each machine builds its own local Tantivy and SQLite indexes from the same Markdown. If you want compacted tree nodes to travel between machines without being re-summarized, keep leaf summaries in session frontmatter (`summary:`) or run a single HTTP host.

**One live writer over Tailscale.** Run the HTTP server on one machine and point other machines at it:

```sh
memvault --vault /path/to/vault serve --bind 100.x.y.z:7777
```

Endpoints: `GET /health`, `POST /rebuild`, `GET /search`, `GET /notes/:id`, `GET /views/:kind`, `POST /lessons`, `POST /sessions`, `GET /timeline`, `GET /zoom`, `POST /tree-nodes`, `GET /pending-compactions`, `GET /feedback`, `POST /feedback`.

## Windows

**Prerequisites.** Install rustup (`x86_64-pc-windows-msvc`) and Visual Studio Build Tools with *Desktop development with C++* (needed for bundled `rusqlite`).

```powershell
Expand-Archive -Path .\memvault.zip -DestinationPath .
cd .\memvault
cargo build --release

$BinDir = "$env:USERPROFILE\.local\bin"
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
Copy-Item .\target\release\memvault.exe "$BinDir\memvault.exe"

[Environment]::SetEnvironmentVariable("MEMVAULT_DIR", "$env:USERPROFILE\Obsidian\Vault", "User")
$CurrentPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($CurrentPath -notlike "*$BinDir*") {
    [Environment]::SetEnvironmentVariable("Path", "$CurrentPath;$BinDir", "User")
}
```

Open a new PowerShell window, then bootstrap:

```powershell
memvault init
memvault import-claude "$env:USERPROFILE\.claude\projects" --project myrepo
memvault rebuild
```

Claude Code on Windows:

```powershell
claude mcp add --scope user memvault -- `
  "$env:USERPROFILE\.local\bin\memvault.exe" --vault "$env:USERPROFILE\Obsidian\Vault" mcp
```

PowerShell-native hooks for `%USERPROFILE%\.claude\settings.json`:

```json
{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "powershell -NoProfile -Command \"$proj = Split-Path -Leaf (Get-Location); Write-Output ('=== Active memvault lessons (' + $proj + ') ==='); $out = memvault views --kind project --project $proj 2>$null; if ($LASTEXITCODE -ne 0 -or -not $out) { memvault views --kind active 2>$null | Select-Object -First 30 } else { $out }; Write-Output ('=== Recent memvault timeline (project:' + $proj + ') ==='); memvault timeline --scope ('project:' + $proj) --recent-leaves 6 --max-chars 6000 2>$null\""
          }
        ]
      }
    ],
    "PreCompact": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "powershell -NoProfile -Command \"Write-Output 'Reminder: Before context compacts, call memvault archive_session (with summary), record_lesson for durable insights, and check pending_compactions to merge ready tree nodes via put_tree_node.'\""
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
            "command": "powershell -NoProfile -Command \"if ($env:CLAUDE_TOOL_INPUT -match 'Obsidian(\\\\|/)Vault') { memvault rebuild *> $null }\""
          }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "powershell -NoProfile -Command \"memvault rebuild *> $null; exit 0\""
          }
        ]
      }
    ]
  }
}
```

The other harnesses use the same configs as above, with escaped backslashes in JSON paths (`C:\\Users\\YOUR_USER\\.local\\bin\\memvault.exe` and `C:\\Users\\YOUR_USER\\Obsidian\\Vault`):

- **Cowork:** `%APPDATA%\Claude\claude_desktop_config.json`; quit Claude Desktop from the system tray and reopen.
- **Goose:** `%APPDATA%\Block\goose\config\config.yaml` (or `%USERPROFILE%\.config\goose\config.yaml`), pointing `cmd` at `memvault.exe`.
- **OpenCode:** `%USERPROFILE%\.config\opencode\opencode.json`.
- **Pi:** `%USERPROFILE%\.pi\agent\AGENTS.md`, using the CLI block above.

Two Windows gotchas: don't share `.mem/` between Windows and WSL2 over `/mnt/c` — SQLite WAL and Tantivy mmap don't mix well across 9P, so keep separate `.mem/` directories or use `memvault serve` on one side. If rebuilds feel slow, add a Windows Security exclusion for `.mem\`.

## Leave breadcrumbs for improvement

Memvault keeps an append-only usage log at `_feedback/usage-log.md` in your vault. It is deliberately plain Markdown — no database to query, no API key, and it syncs with the rest of the vault. Search indexing skips `_feedback/`, so feedback never shows up as a lesson.

Any surface can append to it:

```sh
memvault feedback "search --tier lesson ignored --project" \
  --kind issue --project memvault --agent claude-code --context "search --tier lesson"

memvault feedback --list --limit 20
```

From MCP, call `leave_feedback` with `message`, optional `kind` (`feedback`, `issue`, `frustration`, `idea`, `praise`), `project`, `agent`, and `context`. Over HTTP, `POST /feedback` with the same JSON fields; `GET /feedback?limit=20` reads them back. MCP tool errors are appended automatically with `kind: "error"` and the failing tool name as `context`, so a stuck agent leaves a trail even if it never writes a comment.

## Check that it works

Against the bundled `sample-vault`:

1. `memvault --vault ./sample-vault rebuild` indexes the sample sessions and lessons and writes `sample-vault/_views/active-lessons.md` and `timeline-project-memvault.md`.
2. `memvault --vault ./sample-vault search "sqlite"` returns `sqlite-wal-and-busy-timeout` and omits the superseded `sqlite-busy-timeout-old`.
3. `memvault --vault ./sample-vault timeline --scope project:memvault` shows the chronological leaves, including any seeded from frontmatter `summary:`.
4. `memvault --vault ./sample-vault pending-compactions --scope project:memvault` reports missing leaves and any sibling pairs ready to merge.
5. `memvault --vault ./sample-vault zoom --scope project:memvault --start-seq 0 --span 1` returns the full raw transcript plus `derived_lessons`.
6. `claude mcp list` shows `memvault` connected, and starting Claude Code prints both active lessons and the recent timeline.

## License

No license file is declared yet.

## Modes (`--mode simple|full|raw`)

One `memvault` binary serves three MCP tool surfaces against the **exact same vault and `.mem/views.db`** (no tables are dropped when switching modes):

| Mode | MCP Tools | Purpose |
| :--- | :--- | :--- |
| `raw` | **3** (`search`, `get`, `leave_feedback`) | Minimal "data + search" baseline |
| `simple` *(default)* | **5** (`search`, `get`, `remember`, `log_session`, `leave_feedback`) | Lean daily workflow with passive triage, causal slicing inside `get(id, target=...)`, and automatic ACT-R access reinforcement |
| `full` | **17** (`search_lessons`, `search_sessions`, `get_note`, `record_lesson`, `archive_session`, `query_views`, `timeline`, `zoom`, `put_tree_node`, `pending_compactions`, `zoom_budget`, `retract_assumption`, `explain_fact`, `record_access`, `check_invariants`, `slice_session`, `leave_feedback`) | Complete research workbench (ATMS, e-graph aliases, monoidal zoom tree, Prolly tree sync) |

Pass `--mode raw|simple|full` globally or set `MEMVAULT_MODE=raw|simple|full`. `tools/call` accepts both simple and full tool names while `tools/list` exposes strictly the active mode's schema.

CLI shortcuts work in every mode:
- `memvault search` (optional query; empty returns recent sessions + live lessons)
- `memvault get <id> [--target <path|symbol>] [--max-tokens 1200]`
- `memvault remember ...` (alias for `memvault add-lesson ...`)

## Evaluating Modes

### Layer A — Deterministic Offline Benchmark

```bash
cargo test --test eval_modes -- --nocapture
```

Seeds a synthetic vault (32 noisy multi-turn sessions, 12 lessons with transitive `supersedes:` chains, 2 retracted ATMS assumptions, 1 active conflict, and file-scoped `paths:` invariants) and prints a Markdown table comparing MCP schema overhead, Precision@3 / Recall@3, staleness leakage, context token efficiency, and guardrail hit rate.

### Layer B — Live Agent A/B Runner

```bash
# Dry run (validates configs & prints commands)
python3 eval/run_live.py --dry-run

# OpenCode with free Nemotron model
python3 eval/run_live.py --harness opencode --model opencode/nemotron-3.5-lightning-free --vault sample-vault

# Claude Code
python3 eval/run_live.py --harness claude --vault sample-vault
```

Writes a side-by-side Markdown report to `eval/results.md` with wall-clock time, tool calls, tokens/cost, expected hits, and `_feedback/usage-log.md` deltas.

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
