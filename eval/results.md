# memvault Live Mode Evaluation

- Harness: `opencode`
- Model: `opencode/nemotron-3.5-lightning-free`
- Vault: `/Users/reuben/projects/memvault/sample-vault`

| Task | Mode | Time (s) | Tool calls | Tokens | Cost | Expected hit | Feedback+ | Exit | Answer excerpt |
| :--- | :--- | ---: | ---: | ---: | ---: | :---: | ---: | ---: | :--- |
| `t1-wal-current` | `raw` | 24.87 | 4 | 19674 | 0.0 | yes | 0 | 0 | The current active recommendation for SQLite concurrency and busy timeout is from **lesson ID `sqlite-wal-and-busy-timeout`**.  **Recommendation:** Always pair SQLite WAL mode with `busy_timeout=5000`, along with `PRAGMA |
| `t1-wal-current` | `simple` | 17.59 | 2 | 10536 | 0.0 | yes | 0 | 0 | **Current active recommendation:** Lesson ID **`sqlite-wal-and-busy-timeout`**  **What the lesson says:**  > For shared local-first SQLite databases accessed by both CLI and MCP agents, always set `PRAGMA journal_mode =  |
| `t1-wal-current` | `full` | 33.04 | 2 | 9732 | 0.0 | yes | 0 | 0 | The current active recommendation for SQLite concurrency and busy timeout is:  **Lesson ID:** `sqlite-wal-and-busy-timeout`  **Recommendation:** Always pair SQLite WAL mode with `busy_timeout=5000`. This means setting `P |
| `t2-tantivy-writer` | `raw` | 15.62 | 4 | 11638 | 0.0 | yes | 0 | 0 | The lesson that governs Tantivy IndexWriter usage in this vault is:  **Lesson ID: `tantivy-single-writer`**  The lesson states: *"Because Tantivy allows only one `IndexWriter` per directory, keep read paths (`search`) st |
| `t2-tantivy-writer` | `simple` | 22.34 | 5 | 13187 | 0.0 | yes | 0 | 0 | The lesson that governs Tantivy IndexWriter usage in this vault is:  **Lesson ID:** `tantivy-single-writer`  From the lesson file `vault/lessons/tantivy-single-writer.md`, the key principle is:  > Because Tantivy allows  |
| `t2-tantivy-writer` | `full` | 15.15 | 2 | 9665 | 0.0 | yes | 0 | 0 | The lesson that governs Tantivy IndexWriter usage in this vault is:  **Lesson ID: `tantivy-single-writer`**  This lesson (titled "Open Tantivy IndexWriter only during rebuilds") states that because Tantivy allows only on |
| `t3-superseded-check` | `raw` | 31.73 | 14 | 21414 | 0.0 | yes | 0 | 0 | Based on the memvault vault contents, here's the status:  ## `sqlite-busy-timeout-old` is **superseded**  - **Replaced by**: `sqlite-wal-and-busy-timeout` - **Relationship**: The newer note `sqlite-wal-and-busy-timeout`  |
| `t3-superseded-check` | `simple` | 21.15 | 5 | 12657 | 0.0 | yes | 0 | 0 | **Result:** `sqlite-busy-timeout-old` is **superseded**.  - **Old note:** `sqlite-busy-timeout-old` — titled "Set SQLite busy_timeout to 1000ms" (updated 2026‑12‑25T16:12:00Z). It only set `busy_timeout = 1000`, which st |
| `t3-superseded-check` | `full` | 16.53 | 4 | 10467 | 0.0 | yes | 0 | 0 | **Result:** `sqlite-busy-timeout-old` is **superseded** — it has been replaced by a newer note.  **Which note replaced it:** [`sqlite-wal-and-busy-timeout`] (`vault/lessons/sqlite-wal-and-busy-timeout.md`)  **Why the sup |
