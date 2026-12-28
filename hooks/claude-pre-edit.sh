#!/usr/bin/env bash
# Claude Code PreToolUse hook for Edit / Write.
# Reads tool call JSON on stdin, extracts tool_input.file_path, and prints
# memvault live invariant context JSON when any active invariant matches.
set -euo pipefail

INPUT="$(cat)"
FILE="$(printf '%s' "$INPUT" | python3 -c '
import json, sys
try:
    data = json.load(sys.stdin)
    ti = data.get("tool_input") or {}
    print(ti.get("file_path") or ti.get("path") or "")
except Exception:
    print("")
' 2>/dev/null || true)"

if [ -z "${FILE}" ]; then
  exit 0
fi

VAULT="${MEMVAULT_DIR:-.}"
MEMVAULT_BIN="${MEMVAULT_BIN:-memvault}"
if ! command -v "$MEMVAULT_BIN" >/dev/null 2>&1; then
  exit 0
fi

REPO="$(basename "$(git rev-parse --show-toplevel 2>/dev/null || pwd)")"
"$MEMVAULT_BIN" --vault "$VAULT" check-invariants --path "$FILE" --scope "$REPO" --format hook 2>/dev/null || true
