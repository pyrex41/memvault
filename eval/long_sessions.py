"""Compare release binaries on the same synthetic vault."""
import json
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time


def run(binary, *args):
    return subprocess.check_output([binary, "--vault", root, *args], timeout=60)


with tempfile.TemporaryDirectory() as root:
    sessions = Path(root, "raw", "sessions")
    sessions.mkdir(parents=True)
    for n in range(40):
        (sessions / f"log-{n:02}.md").write_text(
            "### USER\n\n" + "orbit telemetry packet " * 3000 + "lunarprobe",
            encoding="utf8",
        )
    for binary in sys.argv[1:]:
        run(binary, "rebuild")
        for engine in ("fts5", "hybrid"):
            for query in ("orbit", "lunarprobe"):
                times = []
                for _ in range(3):
                    start = time.perf_counter()
                    hits = json.loads(run(binary, "search", query, "--engine", engine, "--limit", "5"))
                    times.append(time.perf_counter() - start)
                    assert len(hits) == 5 and all(query in hit["snippet"] for hit in hits)
                print(binary, engine, query, round(statistics.median(times)*1000), "ms", flush=True)
