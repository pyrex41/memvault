---
id: 2026-12-26-claude-import
tier: session
title: "Claude Code JSONL transcript importer"
project: memvault
tags: [import, claude-code]
updated_at: "2026-12-26T18:30:00Z"
---

Added `memvault import-claude` to ingest existing Claude Code `.jsonl` session logs into `raw/sessions/YYYY/MM/` so historical work immediately joins both Tantivy search and the temporal zoom tree.
