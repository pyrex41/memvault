---
id: 2026-12-25-sqlite-wal
tier: session
title: "Debugging SQLite SQLITE_BUSY under concurrent CLI and MCP access"
project: memvault
summary: "Hit SQLITE_BUSY during concurrent CLI rebuild + MCP query; fixed with PRAGMA journal_mode=WAL, synchronous=NORMAL, and busy_timeout=5000."
tags: [sqlite, concurrency]
updated_at: "2026-12-25T16:10:00Z"
---

Hit `SQLITE_BUSY` when running `memvault rebuild` from the CLI while an MCP agent was querying `views.db`.
Enabling `PRAGMA journal_mode = WAL`, `PRAGMA synchronous = NORMAL`, and `PRAGMA busy_timeout = 5000` resolved the lock contention completely.
