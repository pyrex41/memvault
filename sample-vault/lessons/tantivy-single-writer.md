---
id: tantivy-single-writer
tier: lesson
title: "Open Tantivy IndexWriter only during rebuilds"
project: memvault
tags: [tantivy, concurrency]
sources: ["[[2026-12-25-tantivy-lock]]"]
updated_at: "2026-12-25T16:35:00Z"
---

Because Tantivy allows only one `IndexWriter` per directory, keep read paths (`search`) strictly on `IndexReader` and acquire `IndexWriter` only inside `rebuild()`.
