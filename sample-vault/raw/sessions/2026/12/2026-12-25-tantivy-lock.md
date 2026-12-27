---
id: 2026-12-25-tantivy-lock
tier: session
title: "Tantivy IndexWriter single-writer lock behavior"
project: memvault
summary: "Confirmed Tantivy enforces a single active IndexWriter per directory; kept search strictly on IndexReader and isolated IndexWriter to rebuild()."
tags: [tantivy, indexing]
updated_at: "2026-12-25T16:30:00Z"
---

Tantivy enforces a single active `IndexWriter` per index directory. Readers (`IndexReader`) can query concurrently without blocking, but writers must be serialized or opened only during `rebuild`.
