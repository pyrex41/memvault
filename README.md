# memvault

Search past conversations and keep project decisions available across AI tools.
Memvault stores lessons as Markdown and can preserve original JSON and JSONL
sessions alongside them. Run it from a terminal or connect an assistant through
the Model Context Protocol (MCP).

[User guide](docs/guide.md) · [Connect an assistant](docs/guide.md#3-connect-your-ai-apps) · [Backup and recovery](docs/session-backup.md) · [CLI reference](#common-cli-commands)

## Try it with a sample conversation

From a checkout with a current stable [Rust toolchain](https://rustup.rs),
run these commands in Bash or Zsh. The example uses a fresh temporary folder
and requires no assistant, API key or remote account.

```sh
cargo build --locked --release
export PATH="$PWD/target/release:$PATH"
demo=$(mktemp -d)
mkdir "$demo/exports"
echo '[{"role":"user","content":"Where is the lunar probe?"},{"role":"assistant","content":"The lunar probe is in orbit."}]' > "$demo/exports/flight.json"

memvault --vault "$demo/vault" ingest "$demo/exports" --project space
memvault --vault "$demo/vault" search lunar --project space
memvault --vault "$demo/vault" verify-archive
```

Expect one search result with a `session-` ID. Run the ingest command again
and look for `"unchanged":1` and `"indexed":0`. To explore lessons and
corrections, copy the included sample vault into the same temporary folder.

```sh
cp -R sample-vault "$demo/sample"
memvault --vault "$demo/sample" rebuild
memvault --vault "$demo/sample" search "sqlite busy timeout"
```

## Choose how to save a conversation

| Goal | Command | What you keep |
| --- | --- | --- |
| Save a takeaway | `memvault remember --id … --title … --body …` | An editable Markdown lesson |
| Write a session by hand | `memvault log-session --id … --title … --body …` | A Markdown transcript |
| Convert Claude Code logs | `memvault import-claude ./exports` | Readable Markdown from selected turns |
| Preserve specific exports | `memvault archive-session flight.json chat.jsonl` | Original files and manifests |
| Watch a folder every minute | `memvault ingest ./exports --watch 60` | A searchable snapshot for each distinct file version |

Set `MEMVAULT_DIR` or pass `--vault <folder>` before the command. Otherwise
Memvault uses the current directory. See the [installation guide](docs/guide.md#full-setup-walkthrough)
for a persistent setup.

### Watch an export folder

```sh
memvault --vault ./vault ingest ./exports --watch 60
```

The watcher runs in the foreground until stopped. Omit `--watch 60` for a
single pass. After the first build, changed files update both search indexes.
Each changed file is read in full, so successive snapshots of a growing log
can contain the same turns. [Input formats and examples](docs/guide.md#session-archives)
explain which fields are searchable and how to recover the exact original.

**Review the source folder before importing.** Originals are plaintext and can
include sensitive fields absent from search results. Connected assistants can
read indexed content. Choose what to share or sync.

### Find a decision and its source

Search combines SQLite FTS5 and Tantivy results. Use `--project` or `--tier`
to narrow the results. A lesson can link to its source sessions and supersede
an older decision. Default search hides withdrawn and superseded lessons.
Use `--include-superseded` to investigate earlier decisions.

For a long session, use `memvault get <id> --target lunar --max-tokens 64`
to read an excerpt. The budget estimates four Unicode characters per token
and covers the excerpt, including separators and omission markers. Omit
`--target` to read the full indexed text.

### Back up and restore

`memvault backup-plan` prints a verified inventory of session originals and
manifests. Your chosen tools handle encryption and remote storage. Compare a
restored vault with the saved inventory using `backup-plan --check plan.json`.
Markdown lessons and other vault files require separate coverage.

See [external backup and encryption](docs/session-backup.md) for the complete
workflow. For [multi-machine sync](docs/guide.md#story-6-multi-machine-sync--feedback-breadcrumbs),
keep `.mem/` local to each machine and run `memvault rebuild` after syncing.

## Connect an assistant

Point your MCP client at the installed binary with absolute paths. For example,
the default server command is `memvault --vault /path/to/vault mcp`.

| Mode | Tools | Use it for |
| --- | ---: | --- |
| `simple` (default) | 5 | Search, read, save lessons and sessions, leave feedback |
| `raw` | 3 | Search, read and leave feedback |
| `full` | 17 | Specialized tools for assumptions, conflicts, timelines and targeted reads |

The mode changes the MCP tool list. File ingestion, backup plans and restoring
originals are CLI operations. See [client configurations](docs/guide.md#3-connect-your-ai-apps)
and [Claude Code hooks](docs/guide.md#setting-up-claude-code-hooks).

## Developer reference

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
- `memvault archive-session <files...> [--project <name>] [--no-rebuild]`
- `memvault ingest <directory> [--project <name>] [--watch <seconds>] [--rescan]`
- `memvault verify-archive` / `memvault restore-session <id> <output>`
- `memvault backup-plan [--check <file>]`

### HTTP Endpoints

Requests are guarded against cross-origin and DNS-rebinding attacks (loopback allowed by default; configure `MEMVAULT_ALLOWED_ORIGINS` and `MEMVAULT_ALLOWED_HOSTS` as comma-separated allowlists, or `"*"` to disable origin checks; binding `0.0.0.0` with no `MEMVAULT_ALLOWED_HOSTS` disables host checks with a stderr warning).

`GET /health`, `POST /rebuild`, `GET /search`, `GET /notes/:id?target=&max_tokens=`, `GET /views/:kind`, `POST /lessons`, `POST /sessions`, `POST /invariants/check`, `GET|POST /feedback`, plus full-mode endpoints (`/timeline`, `/zoom`, `/tree-nodes`, `/pending-compactions`, `/zoom-budget`, `/retract-assumption`, `/explain/:id`, `/record-access`, `/sessions/:id/slice`, `/sync/*`).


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
# Release tests and synthetic long-session search timings
cargo test --locked --release
python3 eval/long_sessions.py target/release/memvault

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
