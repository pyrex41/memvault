# `memvault` User Guide

A practical walkthrough for setting up `memvault`, wiring hooks, and using shared AI memory across everyday workflows.

For a quick trial with disposable sample data, start with the [README](../README.md).

---

## Table of Contents

1. [What Lives in Your Vault](#what-lives-in-your-vault)
2. [Full Setup Walkthrough](#full-setup-walkthrough)
   - [Session archives](#session-archives)
   - [Watching exports and verifying backups](session-backup.md)
3. [Setting Up Claude Code Hooks](#setting-up-claude-code-hooks)
4. [Everyday Workflow Examples (User Stories)](#everyday-workflow-examples-user-stories)
   - [Story 1: Teach Once, Remember Everywhere](#story-1-teach-once-remember-everywhere)
   - [Story 2: Replace Outdated Advice Cleanly](#story-2-replace-outdated-advice-cleanly)
   - [Story 3: Automatic Reminders Before Editing Risky Files](#story-3-automatic-reminders-before-editing-risky-files)
   - [Story 4: Ask "Why Did We Build It This Way?" Without Reading a Novel](#story-4-ask-why-did-we-build-it-this-way-without-reading-a-novel)
   - [Story 5: When a Core Assumption Stops Being True (`--mode full`)](#story-5-when-a-core-assumption-stops-being-true---mode-full)
   - [Story 6: Multi-Machine Sync & Feedback Breadcrumbs](#story-6-multi-machine-sync--feedback-breadcrumbs)
5. [Choosing Between `simple`, `raw`, and `full`](#choosing-between-simple-raw-and-full)
6. [Troubleshooting](#troubleshooting)

---

## What Lives in Your Vault

Memvault keeps editable notes, original exports and local application state in separate locations.

```text
vault/
├── lessons/                Markdown lessons
├── raw/sessions/           Markdown transcripts
│   └── archive/            Original JSON or JSONL snapshots and manifests
├── _assumptions/           Recorded assumptions and retractions
├── _views/                 Generated Markdown dashboards
├── _feedback/              Feedback excluded from search
└── .mem/                   Local indexes, access history, tree nodes and ingestion state
```

Back up your source files. The [archive inventory](session-backup.md) covers
only session originals and their manifests. A rebuild regenerates search
indexes and dashboards from Markdown and archived sessions. Access history
and manually created tree summaries can exist only in `.mem/`.

## Full Setup Walkthrough

### 1. Build and install

Run these commands from a checkout with current stable [Rust](https://rustup.rs).
On macOS or Linux, install the release binary in your user directory.

```sh
cargo build --release --locked
mkdir -p "$HOME/.local/bin"
cp target/release/memvault "$HOME/.local/bin/"
```

With Nix, use `nix develop --command cargo build --release --locked` for the build.
Set the vault and executable paths in your shell profile. For Bash or Zsh use

```sh
export MEMVAULT_DIR="$HOME/Obsidian/Vault"
export PATH="$HOME/.local/bin:$PATH"
```

For fish use

```fish
set -gx MEMVAULT_DIR "$HOME/Obsidian/Vault"
fish_add_path "$HOME/.local/bin"
```

<details>
<summary><strong>Windows Setup</strong></summary>

Requires [rustup](https://rustup.rs) (`x86_64-pc-windows-msvc`) and Visual Studio Build Tools (*Desktop development with C++*).

```powershell
cargo build --release --locked
$BinDir = "$env:USERPROFILE\.local\bin"
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
Copy-Item .\target\release\memvault.exe "$BinDir\memvault.exe"
[Environment]::SetEnvironmentVariable("MEMVAULT_DIR", "$env:USERPROFILE\Obsidian\Vault", "User")
```

Add `$BinDir` to your user PATH and open a new PowerShell session.

</details>

### 2. Initialize your vault

```sh
memvault init
memvault rebuild
memvault search
```

An empty vault returns an empty list. An explicit `--vault` takes precedence
over `MEMVAULT_DIR`. Without either setting, commands operate in the current directory.

### Session archives

To try a round trip, run the [README example](../README.md#try-it-with-a-sample-conversation)
first. Continue in the same Bash or Zsh session. This example uses Python 3 to
select the only session ID in the temporary vault.

```sh
ID=$(memvault --vault "$demo/vault" verify-archive | python3 -c 'import json, sys; print(json.load(sys.stdin)[0]["id"])')
memvault --vault "$demo/vault" get "$ID" --target lunar --max-tokens 64
memvault --vault "$demo/vault" restore-session "$ID" "$demo/recovered.json"
cmp "$demo/exports/flight.json" "$demo/recovered.json"
```

A successful `cmp` prints nothing. Restore verifies the snapshot and refuses
to overwrite an existing file. A targeted read returns indexed text. Restore
returns the exact original bytes, including unindexed fields and line endings.

**Supported exports**

- JSON accepts one message, an array, or an object with a `messages` or `turns` array.
- JSONL expects one object per nonblank line. A malformed line fails the file.
- Messages can appear directly or inside `message` or `payload`. Memvault indexes
  readable user, assistant, system and tool turns with string content or text
  blocks. At least one readable turn is required.

**Choosing an import method**

- `archive-session a.json b.jsonl --project space` stores both files and rebuilds
  once. Add `--no-rebuild` to index later with `memvault rebuild`. Valid files
  remain saved if another input fails. Check the exit status and stderr.
- `ingest ./exports --project space --watch 60` checks a dedicated folder
  recursively. Read the [watcher and recovery guide](session-backup.md) for
  retries, rescan behavior and storage costs.
- `import-claude ./exports --project space` converts selected Claude Code turns
  to Markdown. Use the archive commands when you need exact originals.

Identical bytes share one BLAKE3 session ID. A conflicting project assignment
is rejected. Changed files receive new IDs. Preserve the entire snapshot directory,
including its manifest. Avoid editing archived files in place.

### 3. Connect your AI apps

All apps run the same stdio command (`memvault --vault <ABS_PATH> [--mode simple|raw|full] mcp`). Always use **absolute paths** in config files.

- **Claude Code:**
  ```sh
  claude mcp add --scope user memvault -- \
    "$HOME/.local/bin/memvault" --vault "$HOME/Obsidian/Vault" mcp
  claude mcp list
  ```
- **Claude Desktop (Cowork):** edit `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS) or `%APPDATA%\Claude\claude_desktop_config.json` (Windows):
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
- **OpenCode:** edit `~/.config/opencode/opencode.json` (or a project-local `opencode.json`):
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
- **Goose:** edit `~/.config/goose/config.yaml`:
  ```yaml
  extensions:
    memvault:
      name: memvault
      type: stdio
      cmd: /Users/YOUR_USER/.local/bin/memvault
      args: ["--vault", "/Users/YOUR_USER/Obsidian/Vault", "--mode", "simple", "mcp"]
      enabled: true
  ```

### 4. Give your AI a quick habit (system instructions)

Paste this into `~/.claude/CLAUDE.md`, `AGENTS.md`, `.goosehints`, or Cowork instructions:

```markdown
## Shared Memory (memvault)
- Before starting a non-trivial task, call `search` to check past lessons and sessions.
- Call `get(id)` to read a note. For long past sessions, pass `target` (a topic, file path, or function name) to read only the relevant parts.
- When we solve something worth remembering, call `remember` to save a short lesson (include `sources` pointing to the session and `paths` if it guards specific files). If it replaces an older lesson, link it with `supersedes`.
- At the end of a major session, call `log_session` with a brief summary.
- If a memory tool is confusing or fails, call `leave_feedback` so we can improve it.
```

---

## Setting Up Claude Code Hooks

MCP tools work when the AI *remembers* to call them. Hooks turn memory into an **automatic safety net**—using **zero extra MCP tool slots**.

Add these to `~/.claude/settings.json` (adjust paths to match your machine):

```json
{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "bash -c 'PROJ=$(basename \"$PWD\"); echo \"=== Active memvault lessons ($PROJ) ===\"; memvault views --kind project --project \"$PROJ\" 2>/dev/null || memvault search --project \"$PROJ\" --limit 10 2>/dev/null || true'"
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

### What each hook does

| Hook | When it runs | Why it helps |
| :--- | :--- | :--- |
| `SessionStart` | Opening a chat | Injects active lessons for the current repo so Claude starts informed. |
| `PreToolUse` | Before `Edit` or `Write` | Runs `hooks/claude-pre-edit.sh`, which detects your git repo name (`--scope "$REPO"`), checks `memvault check-invariants`, and injects only active lessons bound to that exact file or glob. |
| `PreCompact` | Before context compacts | Reminds Claude to archive the session and distill key takeaways before older turns fade out. |
| `PostToolUse` | After editing vault files directly | Rebuilds `.mem/` so hand-edits in Obsidian or Claude take effect immediately. |
| `Stop` | End of turn/session | Keeps local indexes and `_views/*.md` up to date. |

### Test the `PreToolUse` hook yourself

```sh
echo '{"tool_input":{"file_path":"src/store.rs"}}' \
  | MEMVAULT_DIR=/abs/path/to/vault ./hooks/claude-pre-edit.sh
```

If any active lesson in the current repo matches `src/store.rs` (via `paths: ["src/store.rs"]` or `paths: ["src/*.rs"]`), you'll see JSON containing `hookSpecificOutput.additionalContext`. If nothing matches—or if matching lessons were superseded or retracted—it stays completely silent.

---

## Everyday Workflow Examples (User Stories)

### Story 1: Teach Once, Remember Everywhere

**Scenario:** You spend 20 minutes in Claude Code fixing a flaky SQLite lock error by pairing `WAL` mode with `busy_timeout = 5000`. The next day you ask Claude Desktop (Cowork) to help design a new feature touching the database.

1. **In Claude Code**, when the bug is fixed, you ask Claude to save it (or it does so automatically via `CLAUDE.md`):
   - It calls `log_session` with a concise `summary`: *"Fixed intermittent SQLITE_BUSY by enabling WAL and busy_timeout=5000."*
   - It calls `remember`:
     - `id`: `"sqlite-wal-busy-timeout"`
     - `project`: `"myapp"`
     - `paths`: `["src/db.rs"]`
     - `sources`: `["2026-12-28-sqlite-lock"]`
     - `body`: *"Always enable `PRAGMA journal_mode = WAL;` and `PRAGMA busy_timeout = 5000;` on every connection."*
2. **Next day in Claude Desktop**, you ask *"How should we open our new background worker's SQLite connection?"*
   - Claude calls `search(query="sqlite connection", project="myapp")`.
   - `sqlite-wal-busy-timeout` comes back immediately—even though Claude Desktop never saw yesterday's chat.

---

### Story 2: Replace Outdated Advice Cleanly

**Scenario:** Months ago you saved a rule saying *"Set `busy_timeout = 1000`."* Today you discover 1000ms still fails under heavy load, so you want to replace it with 5000ms—without deleting history.

1. You (or your agent) call `remember` with the new lesson:
   - `id`: `"sqlite-wal-and-busy-timeout"`
   - `title`: `"Pair WAL mode with busy_timeout=5000"`
   - `tags`: `["sqlite"]`
   - `body`: *"Always enable WAL mode and set busy_timeout=5000."*
2. **Automatic triage runs on write (no extra LLM call):** the response includes:
   - `possible_supersedes`: flagging the older `busy_timeout = 1000` lesson because of high text + tag overlap.
   - *(If the new lesson said `"Never enable WAL mode"` instead, it would flag `possible_conflicts` using opposite-polarity detection.)*
3. Your agent updates the call (or frontmatter) to include `supersedes: ["sqlite-busy-timeout-old"]`.
4. **Result:**
   - Normal `search("sqlite")` now returns **only** the new 5000ms rule.
   - `sqlite-busy-timeout-old.md` stays safely on disk and is still inspectable with `search --include-superseded` or `get sqlite-busy-timeout-old`.
   - Transitive chains (`v3` → `v2` → `v1`) hide both `v2` and `v1` automatically.

---

### Story 3: Automatic Reminders Before Editing Risky Files

**Scenario:** You have a tricky invariant in `src/search.rs` (*"Never open a second Tantivy `IndexWriter` while the server is running"*). You don't want to rely on an AI remembering to search for it before editing.

1. Attach `paths:` in the lesson frontmatter (or via `--path`):
   ```sh
   memvault remember \
     --id tantivy-single-writer \
     --title "Open Tantivy IndexWriter only during rebuilds" \
     --project memvault \
     --path "src/search.rs" \
     --body "Tantivy allows only one IndexWriter per directory; keep search paths read-only."
   ```
2. With `hooks/claude-pre-edit.sh` wired as `PreToolUse`, the moment Claude attempts to edit `src/search.rs` inside the `memvault` repo:
   - The hook runs `check-invariants --path src/search.rs --scope memvault --format hook`.
   - Claude receives the active invariant right before making the edit.
   - Editing `src/search.rs` in a *different* repo won't trigger `memvault`'s rule because the hook passes `--scope "$REPO"`.

---

### Story 4: Ask "Why Did We Build It This Way?" Without Reading a Novel

**Scenario:** A 60-turn past session touched CSS styling, lunch chatter, three dead-end experiments, and the real fix in `enrich_hits`. Loading the entire transcript wastes thousands of tokens.

1. In MCP (`simple` or `raw` mode), your agent calls:
   ```json
   { "id": "2026-12-27-debug-search", "target": "enrich_hits", "max_tokens": 800 }
   ```
   Or from the CLI:
   ```sh
   memvault get 2026-12-27-debug-search --target enrich_hits --max-tokens 800
   ```
2. Memvault starts at turns mentioning `enrich_hits` and follows shared paths, symbols and errors backward. In a targeted session read, `body` and `slice.assembled` contain the same excerpt. The estimate covers one copy including gap markers and separators. Metadata and JSON formatting add overhead. A line range takes precedence over `--target`.
3. On the same call, `memvault` automatically records an access event so frequently read notes naturally bubble up in future searches.

---

### Story 5: When a Core Assumption Stops Being True (`--mode full`)

**Scenario:** Several lessons depend on an assumption like `nfs-mount` (*"Vault lives on an NFS share"*). You move everything to a local NVMe SSD, so all lessons relying on `nfs-mount` should go quiet—and any conflict caused by `nfs-mount` should clear.

1. Start your agent with `--mode full` (or run the CLI directly):
   ```sh
   # See which assumption is blamed for an active conflict
   memvault views --kind conflicts
   memvault explain-fact disable-wal-on-nfs

   # Retract the assumption (saved to _assumptions/nfs-mount.md)
   memvault retract-assumption nfs-mount --reason "migrated to local NVMe"
   ```
2. Memvault marks the assumption as retracted and refreshes the active, project and conflict views. Given revisions A → B → C, withdrawing support for B leaves a supported C current. If C then loses support, A becomes active again if its own assumptions still hold.
3. Even if you delete `.mem/` and rebuild on another machine, the retraction stays in effect because it lives in Markdown.

---

### Story 6: Multi-Machine Sync & Feedback Breadcrumbs

Sync only the source files you intend to share. Review plaintext transcripts
before copying them to another device. Exclude `.mem/` and generated `_views/`
from live sync. Run `memvault rebuild` on each receiving machine after files
finish syncing. Keep independent backups so a synced deletion is recoverable.

The optional `sync-tree pull` command transfers summary tree changes between
peers. Use the [archive recovery procedure](session-backup.md) to move original
JSON or JSONL snapshots.

**Logging friction for later improvement:** Whenever an agent or human hits a confusing search result or missing feature:

```sh
memvault feedback "Search missed a lesson that used an acronym" --kind idea --project myapp
memvault feedback --list --limit 20
```

Feedback lives in `_feedback/usage-log.md` and is deliberately excluded from search so it never pollutes answers.

---

## Choosing Between `simple`, `raw`, and `full`

All three modes share the **exact same vault and `.mem/views.db`**—switching modes never deletes data.

| Mode | MCP Tools | Schema Overhead | Best When |
| :--- | ---: | ---: | :--- |
| **`simple`** *(default)* | 5 | ~591 est. tokens | Daily coding and writing with Claude Code, Cowork, OpenCode, or Goose |
| **`raw`** | 3 | ~347 est. tokens | You want search, reads and feedback without lesson creation |
| **`full`** | 17 | ~1,667 est. tokens | You want ATMS assumption tracking, conflict blame, zoom trees, or targeted session slices |

*(In our `sample-vault` evaluation with `opencode/nemotron-3.5-lightning-free`, `simple` was the fastest overall and cut tool calls nearly in half vs `raw`, while `full` used the fewest total tokens on view-heavy questions.)*

---

## Troubleshooting

- **Search seems stale after editing files outside `memvault`:** run `memvault rebuild`.
- **MCP tool shows disconnected or can't find notes:** make sure your config uses **absolute paths** for both the `memvault` binary and `--vault`.
- **Hooks don't trigger in Claude Code:** run `chmod +x hooks/claude-pre-edit.sh` and double-check `MEMVAULT_DIR` is set in the hook command.
- **A changed export is missing.** Run `memvault ingest ./exports --rescan` to read files even when size and modification time match. Check stderr for malformed inputs.
- **The search index needs rebuilding.** Start with `memvault rebuild`. Before replacing `.mem/`, stop writers and preserve a copy if you need access history or tree summaries.
- **Windows + WSL2:** don't share the same `.mem/` directory across `/mnt/c` (SQLite WAL and Tantivy mmap conflict over 9P). Keep separate `.mem/` folders or run `memvault serve` on one side.
