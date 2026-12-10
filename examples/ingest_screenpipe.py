#!/usr/bin/env python3
"""Minimal zero-dependency Screenpipe SQLite -> BoatMem JSONL pipe bridge.

Supports both current Screenpipe schemas (`frames.full_text`) and legacy schemas
(`ocr_text`), inspects columns dynamically via PRAGMA table_info, filters short
noise, and deduplicates consecutive identical frames per stream.

Usage:
  python3 examples/ingest_screenpipe.py --screenpipe-db ~/.screenpipe/db.sqlite --limit 500 \
    | boatmem import-records --db ~/.boatmem/ledger.db --stdin --jsonl
"""

from __future__ import annotations

import argparse
import json
import sqlite3
import sys
from pathlib import Path


def normalize_text(text: str) -> str:
    return " ".join(text.split()).lower()


def table_columns(conn: sqlite3.Connection, table: str) -> set[str]:
    rows = conn.execute(f"PRAGMA table_info({table})").fetchall()
    return {r[1] for r in rows}


def iter_ocr_rows(conn: sqlite3.Connection, limit: int, min_chars: int):
    ocr_cols = table_columns(conn, "ocr_text")
    frame_cols = table_columns(conn, "frames")
    last_by_stream: dict[str, str] = {}

    has_modern_full_text = False
    if frame_cols and "full_text" in frame_cols:
        has_modern_full_text = (
            conn.execute(
                "SELECT 1 FROM frames WHERE trim(coalesce(full_text, '')) != '' LIMIT 1"
            ).fetchone()
            is not None
        )

    if has_modern_full_text:
        id_expr = "id" if "id" in frame_cols else "rowid"
        ts_expr = "timestamp" if "timestamp" in frame_cols else "NULL"
        app_expr = "app_name" if "app_name" in frame_cols else "NULL"
        win_expr = "window_name" if "window_name" in frame_cols else "NULL"
        query = (
            f"SELECT {id_expr}, {ts_expr}, {app_expr}, {win_expr}, full_text "
            "FROM frames "
            "WHERE trim(coalesce(full_text, '')) != '' "
            f"ORDER BY {id_expr} DESC LIMIT ?"
        )
        rows = list(conn.execute(query, (limit,)))
        rows.reverse()
        for frame_id, ts, app, win, text in rows:
            clean = text.strip()
            if len(clean) < min_chars:
                continue
            title = " — ".join(p for p in (app, win) if p) or "Screenpipe OCR"
            norm = normalize_text(clean)
            if last_by_stream.get(title) == norm:
                continue
            last_by_stream[title] = norm
            yield {
                "id": f"screenpipe:frame:{frame_id}",
                "source": "screenpipe-ocr",
                "occurred_at": ts,
                "title": title,
                "topics": [t for t in ("screenpipe", app) if t],
                "body": clean,
            }
    elif ocr_cols and "text" in ocr_cols:
        ts_expr = "f.timestamp" if "timestamp" in frame_cols else "NULL"
        app_expr = "o.app_name" if "app_name" in ocr_cols else "NULL"
        win_expr = "o.window_name" if "window_name" in ocr_cols else "NULL"
        join_sql = (
            "LEFT JOIN frames f ON f.id = o.frame_id"
            if frame_cols and "id" in frame_cols and "frame_id" in ocr_cols
            else ""
        )
        query = (
            f"SELECT o.rowid, {ts_expr}, {app_expr}, {win_expr}, o.text "
            f"FROM ocr_text o {join_sql} "
            "WHERE trim(coalesce(o.text, '')) != '' "
            "ORDER BY o.rowid DESC LIMIT ?"
        )
        rows = list(conn.execute(query, (limit,)))
        rows.reverse()
        for row_id, ts, app, win, text in rows:
            clean = text.strip()
            if len(clean) < min_chars:
                continue
            title = " — ".join(p for p in (app, win) if p) or "Screenpipe OCR"
            norm = normalize_text(clean)
            if last_by_stream.get(title) == norm:
                continue
            last_by_stream[title] = norm
            yield {
                "id": f"screenpipe:ocr:{row_id}",
                "source": "screenpipe-ocr",
                "occurred_at": ts,
                "title": title,
                "topics": [t for t in ("screenpipe", app) if t],
                "body": clean,
            }


def iter_audio_rows(conn: sqlite3.Connection, limit: int, min_chars: int):
    cols = table_columns(conn, "audio_transcriptions")
    if not cols or "transcription" not in cols:
        return
    id_expr = "id" if "id" in cols else "rowid"
    ts_expr = "timestamp" if "timestamp" in cols else "NULL"
    dev_expr = "device" if "device" in cols else "NULL"
    query = (
        f"SELECT {id_expr}, {ts_expr}, {dev_expr}, transcription "
        "FROM audio_transcriptions "
        "WHERE trim(coalesce(transcription, '')) != '' "
        f"ORDER BY {id_expr} DESC LIMIT ?"
    )
    rows = list(conn.execute(query, (limit,)))
    rows.reverse()
    last_by_stream: dict[str, str] = {}
    for row_id, ts, device, text in rows:
        clean = text.strip()
        if len(clean) < min_chars:
            continue
        stream_key = device or "mic"
        norm = normalize_text(clean)
        if last_by_stream.get(stream_key) == norm:
            continue
        last_by_stream[stream_key] = norm
        yield {
            "id": f"screenpipe:audio:{row_id}",
            "source": "screenpipe-audio",
            "occurred_at": ts,
            "title": f"Audio ({stream_key})",
            "topics": ["screenpipe", "audio"],
            "body": clean,
        }


def main() -> int:
    parser = argparse.ArgumentParser(description="Pipe Screenpipe SQLite into BoatMem JSONL")
    parser.add_argument(
        "--screenpipe-db",
        default=str(Path.home() / ".screenpipe" / "db.sqlite"),
        help="Path to Screenpipe db.sqlite",
    )
    parser.add_argument("--limit", type=int, default=500, help="Max rows scanned per table")
    parser.add_argument(
        "--min-chars",
        type=int,
        default=20,
        help="Drop OCR/audio entries shorter than this many characters",
    )
    args = parser.parse_args()

    db_path = Path(args.screenpipe_db).expanduser()
    if not db_path.is_file():
        print(f"screenpipe db not found: {db_path}", file=sys.stderr)
        return 1

    conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    try:
        for item in iter_ocr_rows(conn, args.limit, args.min_chars):
            sys.stdout.write(json.dumps(item, ensure_ascii=False) + "\n")
        for item in iter_audio_rows(conn, args.limit, args.min_chars):
            sys.stdout.write(json.dumps(item, ensure_ascii=False) + "\n")
    finally:
        conn.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
