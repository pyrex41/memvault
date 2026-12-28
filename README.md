# memvault

**Give your AI assistants a shared, long-term memory—stored as plain notes you own.**

AI assistants forget everything the moment you start a new chat. `memvault` fixes that by connecting your AI tools (Claude Desktop, Claude Code, Goose, OpenCode, and more) to a single local folder of plain Markdown notes.

- **100% local & private.** No cloud account, no subscription, no API keys required.
- **Plain files you can read and edit.** Open your memory folder in [Obsidian](https://obsidian.md) (or any text editor) to browse, edit, or delete what your AI remembers.
- **Never gives outdated advice.** When you save a new rule that replaces an older one, `memvault` automatically hides the old one from search while keeping your history intact.
- **Works across all your AI tools.** Teach something to Claude Code in the morning, and Claude Desktop or Goose already knows it in the afternoon.

> **New here?** See the **[User Guide (`docs/guide.md`)](docs/guide.md)** for full setup steps, Claude Code hooks, and everyday workflow examples.

---

## How It Works (in 30 Seconds)

`memvault` organizes your AI's memory into two simple folders:

1. **Sessions (`raw/sessions/`)** — Full transcripts of past conversations, like a searchable archive.
2. **Lessons (`lessons/`)** — Short, reusable takeaways distilled from those conversations, like sticky notes.

When you ask your AI a question, it searches both your distilled lessons and your past conversations, automatically skips outdated lessons, and reads only the relevant parts so it stays fast and focused.

---

## Choose Your Mode

One `memvault` installation supports three modes. You can switch anytime without losing data:

| Mode | Best for | What your AI gets |
| :--- | :--- | :--- |
| **`simple`** *(default)* | **Almost everyone** | **5 tools:** search, read, save a lesson, save a session, leave feedback. Fast, clean, and hard for the AI to misuse. |
| **`raw`** | Minimalists / testing | **3 tools:** search, read, and leave feedback. Pure "search my past notes" with no automatic lesson-saving. |
| **`full`** | Power users & researchers | **17 tools:** adds time-based summary trees, assumption tracking, conflict resolution, and peer-to-peer sync. |

---

## Getting Started

### Step 1: Install `memvault`

**macOS / Linux:**

```sh
cargo build --release
mkdir -p ~/.local/bin
cp target/release/memvault ~/.local/bin/memvault
```

*(Requires [Rust](https://rustup.rs). Nix users can run `nix develop --command cargo build --release`.)*

### Step 2: Pick a Folder for Your Memory

You can use an existing Obsidian vault or create a new folder (for example, `~/Obsidian/Vault`):

```sh
# Tell memvault where your folder lives (add to ~/.zshrc, ~/.bashrc, or ~/.config/fish/config.fish)
export MEMVAULT_DIR="$HOME/Obsidian/Vault"
export PATH="$HOME/.local/bin:$PATH"

# Set up the folders and build the search index
memvault init
memvault rebuild
```

*(Optional: Already use Claude Code? Pull in all your past conversations at once with `memvault import-claude ~/.claude/projects`.)*

### Step 3: Connect Your AI App

#### Claude Desktop (Cowork)

1. Open your Claude Desktop config file:
   - **macOS:** `~/Library/Application Support/Claude/claude_desktop_config.json`
   - **Windows:** `%APPDATA%\Claude\claude_desktop_config.json`
2. Add `memvault` (replace `YOUR_USER` with your username):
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
3. Quit and reopen Claude Desktop. You'll see 5 `memvault` tools ready to use.

#### Claude Code

```sh
claude mcp add --scope user memvault -- \
  "$HOME/.local/bin/memvault" --vault "$HOME/Obsidian/Vault" mcp
```

#### Tell Your AI How to Use Its Memory

Paste this short block into your AI's custom instructions (`CLAUDE.md`, Cowork instructions, `AGENTS.md`, or `.goosehints`):

```markdown
## Shared Memory (memvault)
- Before starting a non-trivial task, call `search` to check past lessons and sessions.
- Call `get(id)` to read a note. For long past sessions, pass `target` (a topic or filename) to read only the relevant parts.
- When we solve something worth remembering, call `remember` to save a short lesson. If it replaces an older lesson, link it with `supersedes`.
- At the end of a major session, call `log_session` with a brief summary.
- If a memory tool is confusing or fails, call `leave_feedback` so we can improve it.
```

---

## Try It Right Now (Sample Vault)

Want to see it work before touching your own files? Run these commands against the included `sample-vault`:

```sh
# Build the index
cargo run -- --vault ./sample-vault rebuild

# Search for a topic (automatically hides the outdated 1000ms rule!)
cargo run -- --vault ./sample-vault search "sqlite busy timeout"

# Browse recent sessions and active lessons
cargo run -- --vault ./sample-vault search
```

---

## Syncing Across Computers

Because your memory is just a folder of plain Markdown files, you can sync it with **iCloud Drive, Dropbox, Syncthing, or Git**.

Just exclude the `.mem/` folder from syncing (for example, add `.mem/` to `.gitignore` or `.stignore`). `.mem/` only holds the local search index—each computer rebuilds it automatically from your notes.

---

## Developer & Power-User Reference

<details>
<summary><strong>Other AI Harnesses (Goose, OpenCode, Claude Code Hooks)</strong></summary>

### Goose (`~/.config/goose/config.yaml`)

```yaml
extensions:
  memvault:
    name: memvault
    type: stdio
    cmd: /Users/YOUR_USER/.local/bin/memvault
    args: ["--vault", "/Users/YOUR_USER/Obsidian/Vault", "--mode", "simple", "mcp"]
    enabled: true
```

### OpenCode (`~/.config/opencode/opencode.json`)

```json
{
  "mcp": {
    "memvault": {
      "type": "local",
      "command": ["/Users/YOUR_USER/.local/bin/memvault", "--vault", "/Users/YOUR_USER/Obsidian/Vault", "--mode", "simple", "mcp"],
      "enabled": true
    }
  }
}
```

### Claude Code Hooks (`~/.claude/settings.json`)

Wire `hooks/claude-pre-edit.sh` as a `PreToolUse` hook to automatically remind Claude of file-specific lessons before it edits sensitive files—using zero MCP tool slots (it automatically scopes checks to the current git repo name):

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

</details>

<details>
<summary><strong>Windows Setup</strong></summary>

Requires [rustup](https://rustup.rs) (`x86_64-pc-windows-msvc`) and Visual Studio Build Tools (*Desktop development with C++*).

```powershell
cargo build --release
$BinDir = "$env:USERPROFILE\.local\bin"
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
Copy-Item .\target\release\memvault.exe "$BinDir\memvault.exe"
[Environment]::SetEnvironmentVariable("MEMVAULT_DIR", "$env:USERPROFILE\Obsidian\Vault", "User")
```

Then run `memvault init`, `memvault rebuild`, and register with Claude Code:

```powershell
claude mcp add --scope user memvault -- `
  "$env:USERPROFILE\.local\bin\memvault.exe" --vault "$env:USERPROFILE\Obsidian\Vault" mcp
```

*Tip:* Don't share `.mem/` between Windows and WSL2 over `/mnt/c`—keep separate `.mem/` folders or use `memvault serve`.

</details>

<details>
<summary><strong>CLI Commands & HTTP API</strong></summary>

### Common CLI Commands

- `memvault init` / `memvault rebuild` — create folders / rebuild indexes and Obsidian `_views/*.md`
- `memvault search [query] [--tier lesson|session] [--project <name>] [--include-superseded]`
- `memvault get <id[:from[:count]]> [--target <path|symbol>] [--max-tokens 1200] [--from-line N] [--max-lines M] [--line-numbers]`
- `memvault remember --id <id> --title <t> --body <b> [--project <p>] [--path glob] [--symbol sym] [--sources s] [--supersedes old]` *(alias: `add-lesson`)*
- `memvault log-session --id <id> --title <t> --body <b> [--summary <s>] [--project <p>]`
- `memvault import-claude <path> [--project <name>]`
- `memvault check-invariants --path <file> --scope <repo> [--format json|hook]`
- `memvault context list` / `memvault context add <prefix> <description>` — manage folder context strings in `_context.yaml` (attached as `context` on search hits and `get` responses)
- `memvault feedback "<msg>"` (or `--list`)
- `memvault --mode raw|simple|full mcp` — run stdio MCP server
- `memvault serve --bind 127.0.0.1:7777` — run local HTTP API

### HTTP Endpoints

Requests are guarded against cross-origin and DNS-rebinding attacks (loopback allowed by default; configure `MEMVAULT_ALLOWED_ORIGINS` and `MEMVAULT_ALLOWED_HOSTS` as comma-separated allowlists, or `"*"` to disable origin checks; binding `0.0.0.0` with no `MEMVAULT_ALLOWED_HOSTS` disables host checks with a stderr warning).

`GET /health`, `POST /rebuild`, `GET /search`, `GET /notes/:id?target=&max_tokens=`, `GET /views/:kind`, `POST /lessons`, `POST /sessions`, `POST /invariants/check`, `GET|POST /feedback`, plus full-mode endpoints (`/timeline`, `/zoom`, `/tree-nodes`, `/pending-compactions`, `/zoom-budget`, `/retract-assumption`, `/explain/:id`, `/record-access`, `/sessions/:id/slice`, `/sync/*`).

</details>

<details>
<summary><strong>Architecture Under the Hood</strong></summary>

`memvault` combines:

- **Hybrid Search:** Tantivy (BM25) + SQLite FTS5 fused via Reciprocal Rank Fusion, boosted by ACT-R recency/frequency activation (`src/search.rs`, `src/rank.rs`).
- **Truth Maintenance:** Ascent Datalog + ATMS views (`src/datalog.rs`, `src/atms.rs`) for transitive `supersedes:` chains, assumption retraction (`_assumptions/*.md`), and conflict blame, plus union-find alias canonicalization (`src/egraph.rs`).
- **Context Compression:** Per-seed backward causal session slicing (`src/slice.rs`), zero-LLM ingest triage (`src/triage.rs`), UniiChat-style temporal zoom tree (`src/tree.rs`), and BLAKE3 Prolly tree sync (`src/prolly.rs`).
- **Branches & Tags:** `master` (unified multi-mode `v0.5.0`), `v0.4.0-research` (pre-merge research tag), `feat/v0.5-simple` (standalone lean SQLite CTE branch).

</details>

<details>
<summary><strong>Running the Benchmarks</strong></summary>

```sh
# Fast deterministic offline benchmark
cargo test --test eval_modes -- --nocapture

# Live A/B agent evaluation (OpenCode or Claude Code)
python3 eval/run_live.py --harness opencode --model opencode/nemotron-3.5-lightning-free --vault sample-vault
```

| Metric (Offline Benchmark) | `raw` (3 tools) | `simple` (5 tools) | `full` (17 tools) |
| :--- | ---: | ---: | ---: |
| MCP tool schema overhead | 347 tokens | 591 tokens | 1,667 tokens |
| Recall@3 | 1.00 | 1.00 | 1.00 |
| Outdated-lesson leakage | 39.1% | 0.0% | 0.0% |
| Session context size | 212 tokens (full) | 99 tokens (sliced) | 423 tokens (`zoom_budget`) |

| Live OpenCode Eval (`nemotron-3.5-lightning-free`, 3 tasks × 3 modes, `eval/results.md`) | Total Time | Tool Calls | Total Tokens | Hits | Feedback Errors | Cost |
| :--- | ---: | ---: | ---: | :---: | ---: | ---: |
| `raw` (3 tools) | 72.22s | 22 | 52,726 | 3/3 | 0 | $0.00 |
| `simple` (5 tools) | 61.08s | 12 | 36,380 | 3/3 | 0 | $0.00 |
| `full` (17 tools) | 64.72s | 8 | 29,864 | 3/3 | 0 | $0.00 |

</details>

## License

No license file is declared yet.
