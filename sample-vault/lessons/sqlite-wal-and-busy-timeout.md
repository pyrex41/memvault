---
id: sqlite-wal-and-busy-timeout
tier: lesson
title: "Always pair SQLite WAL mode with busy_timeout=5000"
project: memvault
tags: [sqlite, concurrency]
sources: ["[[2026-12-25-sqlite-wal]]"]
supersedes: ["[[sqlite-busy-timeout-old]]"]
updated_at: "2026-12-25T16:15:00Z"
---

For shared local-first SQLite databases accessed by both CLI and MCP agents, always set `PRAGMA journal_mode = WAL`, `PRAGMA synchronous = NORMAL`, and `PRAGMA busy_timeout = 5000` on every connection open. See also [[tantivy-single-writer]].
