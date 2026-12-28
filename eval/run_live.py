#!/usr/bin/env python3
"""Zero-dependency live A/B eval runner for memvault modes (raw | simple | full).

Supports both `opencode` (`opencode run --standalone --auto --archived --format json`)
and `claude` (`claude -p ... --mcp-config ... --output-format json`).
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def parse_json_events(stdout: str):
    """Parse either a single JSON document (claude) or JSONL events (opencode)."""
    text = stdout.strip()
    if not text:
        return {"text": "", "tool_calls": 0, "tokens": None, "cost": None}

    # Try single JSON object first (claude -p --output-format json).
    if text.startswith("{") and "\n{" not in text:
        try:
            obj = json.loads(text)
            usage = obj.get("usage") or {}
            tokens = None
            if isinstance(usage, dict) and (usage.get("input_tokens") or usage.get("output_tokens")):
                tokens = int(usage.get("input_tokens", 0)) + int(usage.get("output_tokens", 0))
            return {
                "text": str(obj.get("result") or obj.get("text") or ""),
                "tool_calls": int(obj.get("num_turns", 0)) if "num_turns" in obj else 0,
                "tokens": tokens,
                "cost": obj.get("total_cost_usd") or obj.get("cost"),
            }
        except json.JSONDecodeError:
            pass

    # JSONL stream parsing (opencode run --format json).
    texts = []
    tool_calls = 0
    total_tokens = 0
    saw_tokens = False
    total_cost = 0.0
    saw_cost = False
    for line in text.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        ev_type = str(ev.get("type") or "")
        part = ev.get("part") if isinstance(ev.get("part"), dict) else {}

        if ev_type in ("text", "message"):
            t = part.get("text") or ev.get("text") or ""
            if isinstance(t, str) and t:
                texts.append(t)
        elif ev_type == "tool_use" or part.get("type") == "tool":
            tool_calls += 1
        elif ev_type == "step_finish":
            tk = part.get("tokens") or {}
            if isinstance(tk, dict):
                inp = tk.get("input", 0) or 0
                out = tk.get("output", 0) or 0
                reas = tk.get("reasoning", 0) or 0
                if inp or out or reas:
                    total_tokens += int(inp) + int(out) + int(reas)
                    saw_tokens = True
            c = part.get("cost")
            if isinstance(c, (int, float)):
                total_cost += float(c)
                saw_cost = True
        elif "result" in ev and isinstance(ev["result"], str):
            texts.append(ev["result"])

    return {
        "text": "\n".join(texts).strip(),
        "tool_calls": tool_calls,
        "tokens": total_tokens if saw_tokens else None,
        "cost": round(total_cost, 6) if saw_cost else None,
    }


def read_feedback_delta(vault_dir: Path, before: str) -> int:
    log = vault_dir / "_feedback" / "usage-log.md"
    if not log.exists():
        return 0
    after = log.read_text(errors="replace")
    if after == before:
        return 0
    new_chunk = after[len(before):] if after.startswith(before) else after
    return sum(1 for line in new_chunk.splitlines() if line.startswith("### ") or line.startswith("- "))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--vault", default="sample-vault", help="Vault directory to copy per run")
    ap.add_argument("--tasks", default="eval/tasks.jsonl", help="JSONL task suite")
    ap.add_argument("--modes", default="raw,simple,full", help="Comma-separated modes")
    ap.add_argument("--harness", choices=["opencode", "claude"], default="opencode")
    ap.add_argument("--model", default="opencode/nemotron-3.5-lightning-free")
    ap.add_argument("--bin", dest="memvault_bin", default="target/debug/memvault")
    ap.add_argument("--limit", type=int, default=0, help="Run only the first N tasks (0 = all)")
    ap.add_argument("--timeout", type=int, default=180, help="Per-run timeout in seconds")
    ap.add_argument("--out", default="eval/results.md")
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args()

    repo_root = Path.cwd()
    vault_src = (repo_root / args.vault).resolve()
    bin_path = (repo_root / args.memvault_bin).resolve()
    if not vault_src.is_dir():
        sys.exit(f"Vault directory not found: {vault_src}")
    if not bin_path.is_file():
        sys.exit(f"memvault binary not found at {bin_path}; run `cargo build` first")

    tasks = []
    for line in Path(args.tasks).read_text().splitlines():
        line = line.strip()
        if line:
            tasks.append(json.loads(line))
    if args.limit > 0:
        tasks = tasks[: args.limit]
    modes = [m.strip() for m in args.modes.split(",") if m.strip()]

    results = []
    with tempfile.TemporaryDirectory(prefix="memvault-live-eval-") as td:
        base_tmp = Path(td)
        for task in tasks:
            for mode in modes:
                run_dir = base_tmp / f"{task['id']}-{mode}"
                vault_copy = run_dir / "vault"
                shutil.copytree(vault_src, vault_copy)
                subprocess.run(
                    [str(bin_path), "--vault", str(vault_copy), "rebuild"],
                    check=True,
                    capture_output=True,
                )
                fb_path = vault_copy / "_feedback" / "usage-log.md"
                fb_before = fb_path.read_text(errors="replace") if fb_path.exists() else ""

                if args.harness == "opencode":
                    cfg_path = run_dir / "opencode.json"
                    cfg = {
                        "$schema": "https://opencode.ai/config.json",
                        "mcp": {
                            "memvault": {
                                "type": "local",
                                "command": [
                                    str(bin_path),
                                    "--vault",
                                    str(vault_copy),
                                    "--mode",
                                    mode,
                                    "mcp",
                                ],
                                "enabled": True,
                            }
                        },
                    }
                    cfg_path.write_text(json.dumps(cfg, indent=2))
                    cmd = [
                        "opencode",
                        "run",
                        "--standalone",
                        "--auto",
                        "--archived",
                        "--format",
                        "json",
                        "-m",
                        args.model,
                        task["prompt"],
                    ]
                else:
                    cfg_path = run_dir / "mcp.json"
                    cfg = {
                        "mcpServers": {
                            "memvault": {
                                "command": str(bin_path),
                                "args": [
                                    "--vault",
                                    str(vault_copy),
                                    "--mode",
                                    mode,
                                    "mcp",
                                ],
                            }
                        }
                    }
                    cfg_path.write_text(json.dumps(cfg, indent=2))
                    cmd = [
                        "claude",
                        "-p",
                        task["prompt"],
                        "--mcp-config",
                        str(cfg_path),
                        "--output-format",
                        "json",
                    ]

                if args.dry_run:
                    print(f"[dry-run] cwd={run_dir} cmd={' '.join(cmd)}")
                    results.append(
                        {
                            "task": task["id"],
                            "mode": mode,
                            "seconds": 0.0,
                            "tool_calls": 0,
                            "tokens": None,
                            "cost": None,
                            "hit": None,
                            "feedback_added": 0,
                            "answer": "(dry-run)",
                            "rc": 0,
                        }
                    )
                    continue

                t0 = time.monotonic()
                try:
                    proc = subprocess.run(
                        cmd,
                        cwd=str(run_dir),
                        capture_output=True,
                        text=True,
                        timeout=args.timeout,
                    )
                    elapsed = time.monotonic() - t0
                    parsed = parse_json_events(proc.stdout)
                    answer = parsed["text"] or proc.stderr.strip()[:240]
                    rc = proc.returncode
                except subprocess.TimeoutExpired:
                    elapsed = time.monotonic() - t0
                    parsed = {"text": "", "tool_calls": 0, "tokens": None, "cost": None}
                    answer = f"(timeout after {args.timeout}s)"
                    rc = -1

                expects = task.get("expect_contains") or []
                hit = all(e.lower() in answer.lower() for e in expects) if expects else None
                fb_delta = read_feedback_delta(vault_copy, fb_before)
                results.append(
                    {
                        "task": task["id"],
                        "mode": mode,
                        "seconds": round(elapsed, 2),
                        "tool_calls": parsed["tool_calls"],
                        "tokens": parsed["tokens"],
                        "cost": parsed["cost"],
                        "hit": hit,
                        "feedback_added": fb_delta,
                        "answer": answer.replace("\n", " ").replace("|", "\\|")[:220],
                        "rc": rc,
                    }
                )
                print(
                    f"[{task['id']} | {mode}] rc={rc} {elapsed:.2f}s tools={parsed['tool_calls']} "
                    f"tokens={parsed['tokens']} hit={hit} fb+={fb_delta}"
                )

    lines = [
        "# memvault Live Mode Evaluation",
        "",
        f"- Harness: `{args.harness}`",
        f"- Model: `{args.model if args.harness == 'opencode' else 'default'}`",
        f"- Vault: `{vault_src}`",
        "",
        "| Task | Mode | Time (s) | Tool calls | Tokens | Cost | Expected hit | Feedback+ | Exit | Answer excerpt |",
        "| :--- | :--- | ---: | ---: | ---: | ---: | :---: | ---: | ---: | :--- |",
    ]
    for r in results:
        lines.append(
            f"| `{r['task']}` | `{r['mode']}` | {r['seconds']:.2f} | {r['tool_calls']} | "
            f"{r['tokens'] if r['tokens'] is not None else '—'} | "
            f"{r['cost'] if r['cost'] is not None else '—'} | "
            f"{'yes' if r['hit'] is True else ('no' if r['hit'] is False else '—')} | "
            f"{r['feedback_added']} | {r['rc']} | {r['answer']} |"
        )
    out_path = repo_root / args.out
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text("\n".join(lines) + "\n")
    print(f"Wrote report to {out_path}")


if __name__ == "__main__":
    main()
