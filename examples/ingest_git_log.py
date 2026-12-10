#!/usr/bin/env python3
"""Minimal zero-dependency Git history -> BoatMem JSONL pipe bridge.

Uses NUL-delimited `git log -z` with fixed-prefix maxsplit so arbitrary control
characters or newlines inside commit subjects/bodies cannot corrupt parsing.

Usage:
  python3 examples/ingest_git_log.py --repo . --limit 200 \
    | boatmem import-records --db ~/.boatmem/ledger.db --stdin --jsonl
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path


def main() -> int:
    parser = argparse.ArgumentParser(description="Pipe git commit log into BoatMem JSONL")
    parser.add_argument("--repo", default=".", help="Path to git repository")
    parser.add_argument("--limit", type=int, default=200, help="Max commits to emit")
    args = parser.parse_args()

    repo = Path(args.repo).resolve()
    repo_name = repo.name
    proc = subprocess.run(
        [
            "git",
            "-C",
            str(repo),
            "log",
            "-z",
            f"-n{args.limit}",
            "--format=%H%n%aI%n%an%n%s%n%b",
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    for raw in proc.stdout.split("\x00"):
        if not raw:
            continue
        parts = raw.split("\n", 4)
        if len(parts) < 5:
            continue
        sha, iso_ts, author, subject, body = parts
        body_clean = body.strip()
        subject_clean = subject.strip()
        full_text = f"{subject_clean}\n\n{body_clean}".strip() if body_clean else subject_clean
        if not full_text:
            continue
        record = {
            "id": f"git:{repo_name}:{sha}",
            "source": "git-log",
            "occurred_at": iso_ts.strip(),
            "title": f"{repo_name}@{sha[:8]}: {subject_clean}",
            "speaker": author.strip(),
            "topics": ["git", repo_name],
            "body": full_text,
        }
        sys.stdout.write(json.dumps(record, ensure_ascii=False) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
