#!/usr/bin/env python3
"""Standalone 0-LLM Pure-Retrieval Benchmark Reproduction Script for BoatMem.

Zero third-party Python dependencies (Python 3.10+ standard library only).
Reproduces reader-independent retrieval metrics reported for BoatMem v0.1.0 across:
  - longmemeval-s : LongMemEval-S (470 answerable questions, session-level)
  - locomo        : LoCoMo-10 (Cat 1-4 answerable questions, session-level)
  - perltqa-zh    : PerLTQA-ZH (8,593 Chinese QA across 141 characters, via warm stdio MCP)

Supports Tier 0 (pure CPU FTS5, zero GPU / zero external API) by default, as well as
Tier 1 / Tier 2 hybrid vector + optional reranking via any OpenAI-compatible
`/v1/embeddings` and `/v1/rerank` endpoints.
"""

from __future__ import annotations

import argparse
import ast
import hashlib
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

UTC = timezone.utc

_DATE_SLASH_RE = re.compile(r"(\d{4})/(\d{2})/(\d{2})(?:\s*\([^)]*\))?(?:\s*(\d{2}):(\d{2}))?")
_DATE_ISO_RE = re.compile(r"(\d{4})-(\d{2})-(\d{2})(?:[T\s](\d{2}):(\d{2})(?::(\d{2}))?)?")
_DATE_LOCOMO_RE = re.compile(
    r"(?:(\d{1,2}):(\d{2})\s*(am|pm)\s+on\s+)?(\d{1,2})\s+([A-Za-z]+),?\s+(\d{4})",
    re.IGNORECASE,
)
_DATE_MON_DAY_YEAR_RE = re.compile(
    r"([A-Za-z]{3,9})\s+(\d{1,2}),?\s+(\d{4})(?:[,\s]+(\d{1,2}):(\d{2})(?::(\d{2}))?)?",
    re.IGNORECASE,
)
_DATE_ZH_RE = re.compile(r"(\d{4})[-/年](\d{1,2})[-/月](\d{1,2})")
_ITEM_ID_RE = re.compile(r"^(.*)::s(\d+)::r(\d+)$")
_DUP_SID_RE = re.compile(r"__dup\d+$")
_MONTH_MAP = {
    "jan": 1, "january": 1, "feb": 2, "february": 2, "mar": 3, "march": 3,
    "apr": 4, "april": 4, "may": 5, "jun": 6, "june": 6, "jul": 7, "july": 7,
    "aug": 8, "august": 8, "sep": 9, "september": 9, "oct": 10, "october": 10,
    "nov": 11, "november": 11, "dec": 12, "december": 12,
}


@dataclass(frozen=True)
class Episode:
    session_id: str
    timestamp: str
    turns: list[dict[str, str]]


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def parse_timestamp_us(raw: str | int | None) -> int:
    if isinstance(raw, int):
        return raw
    s = (raw or "").strip()
    m = _DATE_SLASH_RE.search(s)
    if m:
        y, mo, d = int(m.group(1)), int(m.group(2)), int(m.group(3))
        hh, mm = int(m.group(4) or 0), int(m.group(5) or 0)
        return int(datetime(y, mo, d, hh, mm, tzinfo=UTC).timestamp() * 1_000_000)
    m2 = _DATE_ISO_RE.search(s)
    if m2:
        y, mo, d = int(m2.group(1)), int(m2.group(2)), int(m2.group(3))
        hh, mm, ss = int(m2.group(4) or 0), int(m2.group(5) or 0), int(m2.group(6) or 0)
        return int(datetime(y, mo, d, hh, mm, ss, tzinfo=UTC).timestamp() * 1_000_000)
    m3 = _DATE_LOCOMO_RE.search(s)
    if m3 and m3.group(5).lower() in _MONTH_MAP:
        mo = _MONTH_MAP[m3.group(5).lower()]
        d, y = int(m3.group(4)), int(m3.group(6))
        hh, mm = int(m3.group(1) or 0), int(m3.group(2) or 0)
        ampm = (m3.group(3) or "").lower()
        if ampm == "pm" and hh < 12:
            hh += 12
        elif ampm == "am" and hh == 12:
            hh = 0
        try:
            return int(datetime(y, mo, d, hh, mm, tzinfo=UTC).timestamp() * 1_000_000)
        except ValueError:
            pass
    m4 = _DATE_MON_DAY_YEAR_RE.search(s)
    if m4 and m4.group(1).lower() in _MONTH_MAP:
        mo = _MONTH_MAP[m4.group(1).lower()]
        d, y = int(m4.group(2)), int(m4.group(3))
        hh, mm, ss = int(m4.group(4) or 0), int(m4.group(5) or 0), int(m4.group(6) or 0)
        try:
            return int(datetime(y, mo, d, hh, mm, ss, tzinfo=UTC).timestamp() * 1_000_000)
        except ValueError:
            pass
    return int(datetime(2024, 1, 1, tzinfo=UTC).timestamp() * 1_000_000)


def parse_zh_date_us(text: str, fallback_idx: int) -> int:
    m = _DATE_ZH_RE.search(text or "")
    if m:
        try:
            dt = datetime(int(m.group(1)), int(m.group(2)), int(m.group(3)), tzinfo=UTC)
            return int(dt.timestamp() * 1_000_000)
        except ValueError:
            pass
    return (fallback_idx + 1) * 1_000_000


def split_text_lossless(text: str, max_chars: int = 1400, overlap: int = 120) -> list[str]:
    if len(text) <= max_chars:
        return [text]
    chunks: list[str] = []
    start = 0
    n = len(text)
    while start < n:
        end = min(n, start + max_chars)
        if end < n:
            cut = text.rfind("\n", start + max_chars // 2, end)
            if cut == -1:
                cut = text.rfind(" ", start + max_chars // 2, end)
            if cut > start:
                end = cut
        part = text[start:end].strip()
        if part:
            chunks.append(part)
        if end >= n:
            break
        start = max(start + 1, end - overlap)
    return chunks


def make_opaque_session_id(namespace: str, raw_sid: str, salt: str = "blind-v2") -> str:
    """Deterministic opaque session ID to prevent gold-label prefix leakage."""
    h = hashlib.sha256(f"{salt}|{namespace}|{raw_sid}".encode("utf-8")).hexdigest()[:12]
    return f"sess_{h}"


def episode_to_memory_rows(
    ep: Episode,
    *,
    scope: str,
    blind_sid: str,
    ep_index: int,
    max_chars: int = 1400,
    overlap: int = 120,
) -> list[dict[str, Any]]:
    occ_us = parse_timestamp_us(ep.timestamp)
    date_prefix = f"[{ep.timestamp}]"
    chunks: list[tuple[str, set[str]]] = []
    buf: list[str] = []
    buf_roles: set[str] = set()
    buf_len = 0

    for turn in ep.turns:
        raw_role = (turn.get("role") or "user").strip()
        role = raw_role.lower()
        content = (turn.get("content") or "").strip()
        if not content:
            continue
        role_tag = raw_role or "user"
        line = f"{role_tag}: {content}"
        if len(line) > max_chars:
            if buf:
                chunks.append(("\n".join(buf), set(buf_roles)))
                buf, buf_roles, buf_len = [], set(), 0
            for p_idx, part in enumerate(split_text_lossless(content, max_chars=max_chars - 50, overlap=overlap)):
                prefix = f"{role_tag}: " if p_idx == 0 else f"{role_tag} (cont.): "
                chunks.append((prefix + part, {role}))
            continue
        if buf and (buf_len + len(line) > max_chars or (role == "user" and len(buf) >= 2)):
            chunks.append(("\n".join(buf), set(buf_roles)))
            buf, buf_roles, buf_len = [], set(), 0
        buf.append(line)
        buf_roles.add(role)
        buf_len += len(line) + 1
    if buf:
        chunks.append(("\n".join(buf), set(buf_roles)))

    rows: list[dict[str, Any]] = []
    for r_idx, (text, roles) in enumerate(chunks):
        first_line = text.splitlines()[0][:120]
        author = "user" if roles == {"user"} else ("assistant" if roles == {"assistant"} else "dialogue")
        rows.append(
            {
                "table": "memory_item",
                "record": {
                    "item_id": f"{scope}::{blind_sid}::s{ep_index}::r{r_idx}",
                    "kind": "fact",
                    "subject_key": f"{scope}::{blind_sid}",
                    "scope": scope,
                    "title": f"{date_prefix} {first_line}",
                    "body_text": text,
                    "epistemic_level": "attributed",
                    "date_precision": "day",
                    "occurred_from_utc_us": occ_us,
                    "valid_from_utc_us": occ_us,
                    "author": author,
                    "status": "active",
                },
            }
        )
    return rows


def unique_orig_sessions(hits: list[dict[str, Any]], scope: str, blind_to_orig: dict[str, str]) -> list[str]:
    out: list[str] = []
    seen: set[str] = set()
    prefix = f"{scope}::"
    for h in hits:
        oid = str(h.get("object_id") or "")
        m = _ITEM_ID_RE.match(oid)
        if not m:
            continue
        subj = m.group(1)
        blind_sid = subj[len(prefix):] if subj.startswith(prefix) else subj
        orig_sid = _DUP_SID_RE.sub("", blind_to_orig.get(blind_sid, blind_sid))
        if orig_sid and orig_sid not in seen:
            seen.add(orig_sid)
            out.append(orig_sid)
    return out


def ndcg_at_k(ranked: list[str], gold: set[str], k: int = 5) -> float:
    if not gold:
        return 0.0
    dcg = sum(1.0 / math.log2(i + 2) for i, sid in enumerate(ranked[:k]) if sid in gold)
    idcg = sum(1.0 / math.log2(i + 2) for i in range(min(k, len(gold))))
    return (dcg / idcg) if idcg > 0 else 0.0


def score_ranked_ids(ranked: list[str], gold: set[str], latency_ms: float) -> dict[str, float]:
    r1 = len(gold & set(ranked[:1])) / len(gold)
    r5 = len(gold & set(ranked[:5])) / len(gold)
    r10 = len(gold & set(ranked[:10])) / len(gold)
    rr = next((1.0 / i for i, s in enumerate(ranked[:10], 1) if s in gold), 0.0)
    return {
        "hit1": 1.0 if r1 > 0 else 0.0,
        "hit5": 1.0 if r5 > 0 else 0.0,
        "hit10": 1.0 if r10 > 0 else 0.0,
        "strict_r1": r1,
        "strict_r5": r5,
        "strict_r10": r10,
        "all5": 1.0 if r5 >= 0.9999 else 0.0,
        "all10": 1.0 if r10 >= 0.9999 else 0.0,
        "mrr10": rr,
        "ndcg5": ndcg_at_k(ranked, gold, 5),
        "latency_ms": latency_ms,
    }


def summarize_scores(rows: list[dict[str, float]]) -> dict[str, Any]:
    n = len(rows)
    if n == 0:
        return {"n": 0}
    lats = sorted(r["latency_ms"] for r in rows)
    return {
        "n": n,
        "hit_at_1": round(sum(r["hit1"] for r in rows) / n * 100.0, 2),
        "hit_at_5": round(sum(r["hit5"] for r in rows) / n * 100.0, 2),
        "hit_at_10": round(sum(r["hit10"] for r in rows) / n * 100.0, 2),
        "strict_r5": round(sum(r["strict_r5"] for r in rows) / n * 100.0, 2),
        "strict_r10": round(sum(r["strict_r10"] for r in rows) / n * 100.0, 2),
        "all_at_5": round(sum(r["all5"] for r in rows) / n * 100.0, 2),
        "all_at_10": round(sum(r["all10"] for r in rows) / n * 100.0, 2),
        "mrr_at_10": round(sum(r["mrr10"] for r in rows) / n, 4),
        "ndcg_at_5": round(sum(r["ndcg5"] for r in rows) / n, 4),
        "p50_ms": round(lats[n // 2], 2),
        "p95_ms": round(lats[min(n - 1, int(n * 0.95))], 2),
    }


@dataclass
class EngineConfig:
    boatmem_bin: Path
    embed_url: str | None = None
    embed_model: str = "tencent/WeMM-Embedding-2B"
    embed_dim: int = 1024
    embed_api_key_env: str = "BOATMEM_EMBED_API_KEY"
    embed_batch_size: int = 32
    rerank_url: str | None = None
    rerank_model: str = "Qwen/Qwen3-Reranker-0.6B"
    rerank_top_n: int = 32
    rerank_api_key_env: str = "BOATMEM_RERANK_API_KEY"

    @property
    def route(self) -> str:
        return "auto" if self.embed_url else "lexical"


def run_boatmem(
    cfg: EngineConfig,
    db: Path,
    cmd: list[str],
    *,
    data: bytes | None = None,
    timeout: int = 600,
) -> dict[str, Any]:
    env = {k: v for k, v in os.environ.items() if not k.startswith("VERIMEM_")}
    proc = subprocess.run(
        [str(cfg.boatmem_bin), *cmd, "--db", str(db)],
        input=data,
        capture_output=True,
        env=env,
        timeout=timeout,
    )
    if proc.returncode != 0:
        err = proc.stderr.decode("utf-8", "replace")[:600]
        raise RuntimeError(f"boatmem {' '.join(cmd)} failed ({proc.returncode}): {err}")
    return json.loads(proc.stdout)


def build_index_sync_args(cfg: EngineConfig, index: Path) -> list[str]:
    args = ["index", "sync", "--index", str(index)]
    if cfg.embed_url:
        args += [
            "--embed-url", cfg.embed_url,
            "--embed-model", cfg.embed_model,
            "--embed-dimension", str(cfg.embed_dim),
            "--embed-batch-size", str(cfg.embed_batch_size),
            "--embed-timeout-ms", "60000",
            "--embed-api-key-env", cfg.embed_api_key_env,
        ]
    return args


def build_search_args(
    cfg: EngineConfig,
    index: Path,
    query: str,
    *,
    channel: str,
    scope: str,
    limit: int,
    use_rerank: bool,
) -> list[str]:
    args = [
        "search",
        "--index", str(index),
        "--channel", channel,
        "--route", cfg.route,
        "--scope", scope,
        "--limit", str(limit),
        "--query", query,
    ]
    if cfg.embed_url:
        args += [
            "--embed-url", cfg.embed_url,
            "--embed-model", cfg.embed_model,
            "--embed-dimension", str(cfg.embed_dim),
            "--embed-timeout-ms", "30000",
            "--embed-api-key-env", cfg.embed_api_key_env,
        ]
    if use_rerank and cfg.rerank_url:
        args += [
            "--rerank-url", cfg.rerank_url,
            "--rerank-model", cfg.rerank_model,
            "--rerank-top-n", str(cfg.rerank_top_n),
            "--rerank-timeout-ms", "60000",
            "--rerank-api-key-env", cfg.rerank_api_key_env,
        ]
    return args


class WarmMcpSession:
    """Persistent `boatmem serve --stdio` client keeping SQLite & index warm in RAM."""

    def __init__(self, cfg: EngineConfig, db: Path, index: Path) -> None:
        self.cfg = cfg
        self.db = db
        self.index = index
        self._proc: subprocess.Popen[bytes] | None = None
        self._req_id = 0

    def _start(self) -> None:
        cmd = [
            str(self.cfg.boatmem_bin),
            "serve",
            "--db", str(self.db),
            "--index", str(self.index),
            "--stdio",
            "--profile", "agent",
            "--read-only",
        ]
        if self.cfg.embed_url:
            cmd += [
                "--embed-url", self.cfg.embed_url,
                "--embed-model", self.cfg.embed_model,
                "--embed-dimension", str(self.cfg.embed_dim),
                "--embed-timeout-ms", "15000",
                "--embed-api-key-env", self.cfg.embed_api_key_env,
            ]
        if self.cfg.rerank_url:
            cmd += [
                "--rerank-url", self.cfg.rerank_url,
                "--rerank-model", self.cfg.rerank_model,
                "--rerank-top-n", str(self.cfg.rerank_top_n),
                "--rerank-timeout-ms", "30000",
                "--rerank-api-key-env", self.cfg.rerank_api_key_env,
            ]
        env = {k: v for k, v in os.environ.items() if not k.startswith("VERIMEM_")}
        self._proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        init_res = self._rpc(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "boatmem-eval", "version": "0.1.0"},
            },
        )
        if "error" in init_res:
            raise RuntimeError(f"MCP initialize failed: {init_res['error']}")
        assert self._proc.stdin is not None
        self._proc.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        self._proc.stdin.flush()

    def _rpc(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        assert self._proc is not None and self._proc.stdin is not None and self._proc.stdout is not None
        self._req_id += 1
        req = {"jsonrpc": "2.0", "id": self._req_id, "method": method, "params": params}
        self._proc.stdin.write(json.dumps(req, ensure_ascii=False).encode("utf-8") + b"\n")
        self._proc.stdin.flush()
        line = self._proc.stdout.readline()
        if not line:
            err = self._proc.stderr.read().decode("utf-8", "replace")[:400] if self._proc.stderr else ""
            raise BrokenPipeError(f"boatmem serve exited unexpectedly: {err}")
        return json.loads(line.decode("utf-8"))

    def search(self, *, query: str, channel: str, scope: str, limit: int) -> dict[str, Any]:
        if self._proc is None or self._proc.poll() is not None:
            self._start()
        resp = self._rpc(
            "tools/call",
            {
                "name": "search",
                "arguments": {
                    "query": query,
                    "channel": channel,
                    "route": self.cfg.route,
                    "scope": scope,
                    "limit": limit,
                },
            },
        )
        if "error" in resp:
            raise RuntimeError(f"MCP search error: {resp['error']}")
        result = resp.get("result") or {}
        if result.get("isError"):
            raise RuntimeError(f"MCP search tool error: {result}")
        if isinstance(result.get("structuredContent"), dict):
            return result["structuredContent"]
        content = result.get("content") or []
        return json.loads(content[0]["text"])

    def close(self) -> None:
        if self._proc is not None:
            try:
                if self._proc.stdin:
                    self._proc.stdin.close()
                self._proc.wait(timeout=5)
            except Exception:
                self._proc.kill()
            finally:
                self._proc = None


# ----------------------------- LongMemEval-S -----------------------------


def load_longmemeval_episodes(row: dict[str, Any]) -> list[Episode]:
    sids = row.get("haystack_session_ids") or []
    dates = row.get("haystack_dates") or []
    sessions = row.get("haystack_sessions") or []
    episodes: list[Episode] = []
    seen_counts: dict[str, int] = {}
    for sid, dt, turns in zip(sids, dates, sessions, strict=True):
        base = str(sid)
        occ = seen_counts.get(base, 0)
        seen_counts[base] = occ + 1
        unique_sid = base if occ == 0 else f"{base}__dup{occ}"
        clean_turns = [
            {"role": str(t.get("role") or "user").strip().lower(), "content": str(t.get("content") or "")}
            for t in turns
            if isinstance(t, dict) and str(t.get("content") or "").strip()
        ]
        episodes.append(Episode(session_id=unique_sid, timestamp=str(dt), turns=clean_turns))
    return episodes


def eval_longmemeval_s(cfg: EngineConfig, dataset_path: Path, *, limit: int | None, workers: int) -> dict[str, Any]:
    raw = json.loads(dataset_path.read_text(encoding="utf-8"))
    answerable = [q for q in raw if not str(q["question_id"]).endswith("_abs")]
    if limit is not None:
        answerable = answerable[:limit]

    scope = "lme_s"
    facts_scores: list[dict[str, float]] = []
    fused_scores: list[dict[str, float]] = []
    lock = threading.Lock()
    done = 0

    with tempfile.TemporaryDirectory(prefix="boatmem-lmes-") as tmp_str:
        tmp_root = Path(tmp_str)

        def run_one(q: dict[str, Any]) -> tuple[dict[str, float], dict[str, float]]:
            qid = str(q["question_id"])
            qdir = tmp_root / hashlib.sha1(qid.encode("utf-8")).hexdigest()[:12]
            qdir.mkdir(parents=True, exist_ok=True)
            db, index = qdir / "ledger.db", qdir / "search.db"
            try:
                run_boatmem(cfg, db, ["init"])
                episodes = load_longmemeval_episodes(q)
                rows: list[dict[str, Any]] = []
                blind_to_orig: dict[str, str] = {}
                for idx, ep in enumerate(episodes):
                    blind = make_opaque_session_id(f"{qid}|{scope}", ep.session_id)
                    blind_to_orig[blind] = ep.session_id
                    rows.extend(episode_to_memory_rows(ep, scope=scope, blind_sid=blind, ep_index=idx))
                run_boatmem(
                    cfg,
                    db,
                    ["import-memories", "--file", "-"],
                    data=json.dumps(rows, ensure_ascii=False).encode("utf-8"),
                )
                run_boatmem(cfg, db, build_index_sync_args(cfg, index))

                gold = {str(x) for x in (q.get("answer_session_ids") or [])}

                t0 = time.monotonic()
                facts_res = run_boatmem(
                    cfg,
                    db,
                    build_search_args(cfg, index, q["question"], channel="facts", scope=scope, limit=50, use_rerank=False),
                )
                facts_ms = (time.monotonic() - t0) * 1000.0
                facts_sids = unique_orig_sessions(facts_res.get("hits") or [], scope, blind_to_orig)

                t1 = time.monotonic()
                fused_res = run_boatmem(
                    cfg,
                    db,
                    build_search_args(
                        cfg,
                        index,
                        q["question"],
                        channel="fused",
                        scope=scope,
                        limit=64,
                        use_rerank=bool(cfg.rerank_url),
                    ),
                )
                fused_ms = (time.monotonic() - t1) * 1000.0
                fused_sids = unique_orig_sessions(fused_res.get("hits") or [], scope, blind_to_orig)

                return score_ranked_ids(facts_sids, gold, facts_ms), score_ranked_ids(fused_sids, gold, fused_ms)
            finally:
                shutil.rmtree(qdir, ignore_errors=True)

        with ThreadPoolExecutor(max_workers=max(1, workers)) as ex:
            futs = [ex.submit(run_one, q) for q in answerable]
            for fut in as_completed(futs):
                fs, us = fut.result()
                with lock:
                    facts_scores.append(fs)
                    fused_scores.append(us)
                    done += 1
                    if done % 25 == 0 or done == len(answerable):
                        print(f"[longmemeval-s] {done}/{len(answerable)} done", flush=True)

    fused_label = f"native_fused_rerank{cfg.rerank_top_n}" if cfg.rerank_url else "native_fused_no_rerank"
    facts_label = "facts_hybrid" if cfg.embed_url else "facts_lexical_tier0"
    return {
        "benchmark": "longmemeval-s",
        "questions": len(answerable),
        "tracks": {
            facts_label: summarize_scores(facts_scores),
            fused_label: summarize_scores(fused_scores),
        },
    }


# ----------------------------- LoCoMo-10 -----------------------------


def build_locomo_episodes(conv_entry: dict[str, Any]) -> list[Episode]:
    conv = conv_entry["conversation"]
    sess_nums = sorted(
        int(k.split("_", 1)[1])
        for k in conv
        if k.startswith("session_") and k.split("_", 1)[1].isdigit()
    )
    episodes: list[Episode] = []
    for num in sess_nums:
        skey = f"session_{num}"
        dt = str(conv.get(f"{skey}_date_time") or f"2023-05-{num:02d} 12:00")
        turns: list[dict[str, str]] = []
        for t in conv.get(skey) or []:
            spk = str(t.get("speaker") or "speaker")
            dia_id = str(t.get("dia_id") or "")
            txt = str(t.get("text") or "").strip()
            cap = str(t.get("blip_caption") or "").strip()
            if cap:
                txt = f"{txt} [Image: {cap}]".strip()
            if not txt:
                continue
            tag = f"[{dia_id}] " if dia_id else ""
            turns.append({"role": spk, "content": f"{tag}{txt}"})
        if turns:
            episodes.append(Episode(session_id=skey, timestamp=dt, turns=turns))
    return episodes


def eval_locomo(
    cfg: EngineConfig,
    dataset_path: Path,
    *,
    limit_convs: int | None,
    limit_q: int | None,
) -> dict[str, Any]:
    convs = json.loads(dataset_path.read_text(encoding="utf-8"))
    if limit_convs is not None:
        convs = convs[:limit_convs]

    scores: list[dict[str, float]] = []
    with tempfile.TemporaryDirectory(prefix="boatmem-locomo-") as tmp_str:
        tmp_root = Path(tmp_str)
        for c_idx, conv_entry in enumerate(convs):
            sample_id = str(conv_entry.get("sample_id") or f"conv_{c_idx}")
            scope = f"locomo_{sample_id}"
            cdir = tmp_root / f"conv_{c_idx}"
            cdir.mkdir(parents=True, exist_ok=True)
            db, index = cdir / "ledger.db", cdir / "search.db"
            run_boatmem(cfg, db, ["init"])
            episodes = build_locomo_episodes(conv_entry)
            rows: list[dict[str, Any]] = []
            blind_to_orig: dict[str, str] = {}
            for idx, ep in enumerate(episodes):
                blind = make_opaque_session_id(f"{sample_id}|{scope}", ep.session_id)
                blind_to_orig[blind] = ep.session_id
                rows.extend(episode_to_memory_rows(ep, scope=scope, blind_sid=blind, ep_index=idx))
            run_boatmem(
                cfg,
                db,
                ["import-memories", "--file", "-"],
                data=json.dumps(rows, ensure_ascii=False).encode("utf-8"),
            )
            run_boatmem(cfg, db, build_index_sync_args(cfg, index))

            qas = [qa for qa in (conv_entry.get("qa") or []) if int(qa.get("category") or 0) in (1, 2, 3, 4)]
            if limit_q is not None:
                qas = qas[:limit_q]

            ws = WarmMcpSession(cfg, db, index)
            try:
                for qa in qas:
                    raw_ev = qa.get("evidence") or []
                    gold_sessions: set[str] = set()
                    for ev in raw_ev:
                        for part in str(ev).replace(";", ",").split(","):
                            m = re.match(r"D(\d+):", part.strip())
                            if m:
                                gold_sessions.add(f"session_{int(m.group(1))}")
                    if not gold_sessions:
                        continue
                    t0 = time.monotonic()
                    res = ws.search(query=str(qa["question"]), channel="fused", scope=scope, limit=64)
                    ms = (time.monotonic() - t0) * 1000.0
                    ranked = unique_orig_sessions(res.get("hits") or [], scope, blind_to_orig)
                    scores.append(score_ranked_ids(ranked, gold_sessions, ms))
            finally:
                ws.close()
            print(f"[locomo] conv {c_idx + 1}/{len(convs)} ({sample_id}): total_scored={len(scores)}", flush=True)

    track = "session_fused_hybrid" if cfg.embed_url else "session_fused_lexical_tier0"
    return {
        "benchmark": "locomo",
        "questions": len(scores),
        "tracks": {track: summarize_scores(scores)},
    }


# ----------------------------- PerLTQA-ZH -----------------------------


def format_perltqa_memories(char_obj: dict[str, Any]) -> list[tuple[str, str, str, int]]:
    prof = char_obj.get("profile") or {}
    prot = str(prof.get("Protagonist") or "unknown").strip()
    out: list[tuple[str, str, str, int]] = []

    desc = str(char_obj.get("profile_description") or "").strip()
    kv_lines = [f"{k}：{v}" for k, v in prof.items() if str(v).strip()]
    prof_text = f"【人物档案：{prot}】\n{desc}\n详细属性：" + "；".join(kv_lines)
    out.append(("profile_description", "profile", prof_text, 1_000_000))

    for idx, (rid, robj) in enumerate(sorted((char_obj.get("social_relationship") or {}).items())):
        sc = str(robj.get("Supporting Characters") or robj.get("配角") or "").strip()
        rel = str(robj.get("Relationship") or robj.get("关系") or "").strip()
        rdesc = str(robj.get("Description") or robj.get("描述") or "").strip()
        out.append((str(rid), "social_relationship", f"【人物关系：{prot} 与 {sc}（{rel}）】\n{rdesc}", (idx + 10) * 1_000_000))

    for idx, (eid, eobj) in enumerate(sorted((char_obj.get("events") or {}).items())):
        content = str(eobj.get("content") or eobj.get("Content") or "").strip()
        summary = str(eobj.get("summary") or eobj.get("Summary") or "").strip()
        theme = str(eobj.get("theme") or eobj.get("Theme") or "").strip()
        ctime = str(eobj.get("creation_time") or eobj.get("Creation Time") or "").strip()
        chars = eobj.get("characters") or eobj.get("Characters") or []
        chars_str = "、".join(str(c) for c in chars) if isinstance(chars, list) else str(chars)
        header = f"【事件：{prot} | 主题：{theme} | 时间：{ctime} | 人物：{chars_str}】"
        body = f"{header}\n{content}" + (f"\n摘要：{summary}" if summary else "")
        out.append((str(eid), "event", body, parse_zh_date_us(ctime or content, idx + 100)))

    for idx, (did, dobj) in enumerate(sorted((char_obj.get("dialogues") or {}).items())):
        contents = dobj.get("contents") or {}
        parts: list[str] = []
        first_ts = ""
        if isinstance(contents, dict):
            for ts_key, lines in sorted(contents.items()):
                if not first_ts:
                    first_ts = str(ts_key)
                if isinstance(lines, list):
                    parts.append(f"[{ts_key}]\n" + "\n".join(str(x) for x in lines))
                else:
                    parts.append(f"[{ts_key}]\n{lines}")
        else:
            parts.append(str(contents))
        body = f"【对话：{prot} | 关联事件：{dobj.get('events', '')} | 时间：{first_ts}】\n" + "\n\n".join(parts)
        out.append((str(did), "dialogue", body, parse_zh_date_us(first_ts, idx + 500)))

    return out


def parse_perltqa_refs(sec: str, ref_raw: Any) -> list[str]:
    if sec == "profile":
        return ["profile_description"]
    if isinstance(ref_raw, str) and ref_raw.strip().startswith("["):
        try:
            vals = ast.literal_eval(ref_raw)
            if isinstance(vals, list):
                return [str(v).strip() for v in vals if str(v).strip()]
        except Exception:
            pass
    if isinstance(ref_raw, list):
        return [str(v).strip() for v in ref_raw if str(v).strip()]
    return [str(ref_raw).strip()] if str(ref_raw).strip() else []


def eval_perltqa_zh(
    cfg: EngineConfig,
    zh_dir: Path,
    *,
    pool: str,
    limit: int | None,
) -> dict[str, Any]:
    mem_list = json.loads((zh_dir / "perltmem.json").read_text(encoding="utf-8"))
    qa_raw = json.loads((zh_dir / "perltqa.json").read_text(encoding="utf-8"))
    all_qa: list[dict[str, Any]] = []
    for entry in qa_raw:
        for prot, secs in entry.items():
            for sec, val in secs.items():
                if isinstance(val, list):
                    qobjs = val
                elif isinstance(val, dict):
                    qobjs = [x for k in sorted(val.keys()) for x in (val[k] if isinstance(val[k], list) else [val[k]])]
                else:
                    continue
                for q in qobjs:
                    all_qa.append(
                        {
                            "protagonist": prot,
                            "section": sec,
                            "question": str(q.get("Question") or "").strip(),
                            "gold_refs": parse_perltqa_refs(sec, q.get("Reference Memory")),
                        }
                    )
    if limit is not None:
        all_qa = all_qa[:limit]

    mem_by_prot = {str(m["profile"]["Protagonist"]).strip(): m for m in mem_list}
    by_section: dict[str, list[dict[str, float]]] = defaultdict(list)

    def build_perltqa_store(sdir: Path, recs: list[tuple[str, str, str, str, int]]) -> tuple[Path, Path]:
        sdir.mkdir(parents=True, exist_ok=True)
        db, index = sdir / "ledger.db", sdir / "search.db"
        run_boatmem(cfg, db, ["init"])
        rows = []
        for item_id, scope, kind, body, ts_us in recs:
            first_line = next((ln.strip() for ln in body.splitlines() if ln.strip()), "")[:120]
            rows.append(
                {
                    "table": "memory_item",
                    "record": {
                        "item_id": item_id,
                        "kind": "fact",
                        "subject_key": f"{scope}::{kind}",
                        "scope": scope,
                        "title": first_line,
                        "body_text": body,
                        "epistemic_level": "attributed",
                        "date_precision": "day",
                        "occurred_from_utc_us": ts_us,
                        "valid_from_utc_us": ts_us,
                        "author": "user",
                        "status": "active",
                    },
                }
            )
        for start in range(0, len(rows), 2000):
            run_boatmem(
                cfg,
                db,
                ["import-memories", "--file", "-"],
                data=json.dumps(rows[start : start + 2000], ensure_ascii=False).encode("utf-8"),
            )
        run_boatmem(cfg, db, build_index_sync_args(cfg, index), timeout=max(900, len(rows)))
        return db, index

    with tempfile.TemporaryDirectory(prefix="boatmem-perltqa-") as tmp_str:
        tmp_root = Path(tmp_str)
        if pool == "global":
            global_recs: list[tuple[str, str, str, str, int]] = []
            for m in mem_list:
                prot = str(m["profile"]["Protagonist"]).strip()
                phash = hashlib.sha1(prot.encode("utf-8")).hexdigest()[:10]
                for mid, kind, body, ts in format_perltqa_memories(m):
                    global_recs.append((f"global::{phash}::{mid}", "perltqa_global", kind, body, ts))
            db, index = build_perltqa_store(tmp_root / "global_141chars", global_recs)
            ws = WarmMcpSession(cfg, db, index)
            try:
                for i, q in enumerate(all_qa, 1):
                    phash = hashlib.sha1(q["protagonist"].encode("utf-8")).hexdigest()[:10]
                    gold = {f"global::{phash}::{r}" for r in q["gold_refs"]}
                    t0 = time.monotonic()
                    res = ws.search(query=q["question"], channel="facts", scope="perltqa_global", limit=10)
                    ms = (time.monotonic() - t0) * 1000.0
                    ranked = [str(h.get("object_id") or "") for h in (res.get("hits") or [])]
                    by_section[q["section"]].append(score_ranked_ids(ranked, gold, ms))
                    if i % 1000 == 0 or i == len(all_qa):
                        print(f"[perltqa-zh global] {i}/{len(all_qa)} done", flush=True)
            finally:
                ws.close()
        else:
            by_prot: dict[str, list[dict[str, Any]]] = defaultdict(list)
            for q in all_qa:
                by_prot[q["protagonist"]].append(q)
            done = 0
            for prot in sorted(by_prot.keys()):
                phash = hashlib.sha1(prot.encode("utf-8")).hexdigest()[:10]
                scope = f"prot::{phash}"
                mems = format_perltqa_memories(mem_by_prot[prot])
                recs = [(f"{scope}::{mid}", scope, kind, body, ts) for mid, kind, body, ts in mems]
                db, index = build_perltqa_store(tmp_root / f"prot_{phash}", recs)
                ws = WarmMcpSession(cfg, db, index)
                try:
                    for q in by_prot[prot]:
                        gold = {f"{scope}::{r}" for r in q["gold_refs"]}
                        t0 = time.monotonic()
                        res = ws.search(query=q["question"], channel="facts", scope=scope, limit=10)
                        ms = (time.monotonic() - t0) * 1000.0
                        ranked = [str(h.get("object_id") or "") for h in (res.get("hits") or [])]
                        by_section[q["section"]].append(score_ranked_ids(ranked, gold, ms))
                        done += 1
                finally:
                    ws.close()
            print(f"[perltqa-zh per-protagonist] {done}/{len(all_qa)} done", flush=True)

    all_scores = [x for v in by_section.values() for x in v]
    mode_label = f"{pool}_{'hybrid' if cfg.embed_url else 'tier0_cpu_fts5'}"
    return {
        "benchmark": "perltqa-zh",
        "pool": pool,
        "questions": len(all_scores),
        "tracks": {mode_label: summarize_scores(all_scores)},
        "by_section": {sec: summarize_scores(rows) for sec, rows in sorted(by_section.items())},
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Reproduce BoatMem 0-LLM pure-retrieval benchmarks.")
    ap.add_argument("--benchmark", required=True, choices=["longmemeval-s", "locomo", "perltqa-zh"])
    ap.add_argument(
        "--dataset",
        required=True,
        type=Path,
        help="Path to longmemeval_s_cleaned.json, locomo10.json, or PerLTQA Dataset/zh directory",
    )
    ap.add_argument("--boatmem-bin", type=Path, default=Path(shutil.which("boatmem") or "./target/release/boatmem"))
    ap.add_argument("--embed-url", type=str, default=None, help="Optional OpenAI-compatible /v1/embeddings endpoint")
    ap.add_argument("--embed-model", type=str, default="tencent/WeMM-Embedding-2B")
    ap.add_argument("--embed-dim", type=int, default=1024)
    ap.add_argument("--embed-api-key-env", type=str, default="BOATMEM_EMBED_API_KEY")
    ap.add_argument("--embed-batch-size", type=int, default=32)
    ap.add_argument("--rerank-url", type=str, default=None, help="Optional OpenAI-compatible /v1/rerank endpoint")
    ap.add_argument("--rerank-model", type=str, default="Qwen/Qwen3-Reranker-0.6B")
    ap.add_argument("--rerank-top-n", type=int, default=32)
    ap.add_argument("--rerank-api-key-env", type=str, default="BOATMEM_RERANK_API_KEY")
    ap.add_argument("--pool", choices=["per-protagonist", "global"], default="per-protagonist", help="PerLTQA-ZH pool")
    ap.add_argument("--limit", type=int, default=None, help="Optional question cap for fast smoke runs")
    ap.add_argument("--limit-convs", type=int, default=None, help="Optional conversation cap for LoCoMo")
    ap.add_argument("--workers", type=int, default=4, help="Worker count for LongMemEval-S")
    ap.add_argument("--output", type=Path, default=None, help="Optional JSON summary output path")
    args = ap.parse_args()

    if not args.boatmem_bin.exists():
        print(f"error: boatmem binary not found at {args.boatmem_bin}", file=sys.stderr)
        return 2
    if not args.dataset.exists():
        print(f"error: dataset path not found at {args.dataset}", file=sys.stderr)
        return 2

    cfg = EngineConfig(
        boatmem_bin=args.boatmem_bin.resolve(),
        embed_url=args.embed_url,
        embed_model=args.embed_model,
        embed_dim=args.embed_dim,
        embed_api_key_env=args.embed_api_key_env,
        embed_batch_size=args.embed_batch_size,
        rerank_url=args.rerank_url,
        rerank_model=args.rerank_model,
        rerank_top_n=args.rerank_top_n,
        rerank_api_key_env=args.rerank_api_key_env,
    )

    t0 = time.monotonic()
    if args.benchmark == "longmemeval-s":
        res = eval_longmemeval_s(cfg, args.dataset, limit=args.limit, workers=args.workers)
    elif args.benchmark == "locomo":
        res = eval_locomo(cfg, args.dataset, limit_convs=args.limit_convs, limit_q=args.limit)
    else:
        res = eval_perltqa_zh(cfg, args.dataset, pool=args.pool, limit=args.limit)

    payload = {
        "boatmem_bin_sha256": sha256_file(cfg.boatmem_bin),
        "route": cfg.route,
        "embed_model": cfg.embed_model if cfg.embed_url else None,
        "rerank_model": cfg.rerank_model if cfg.rerank_url else None,
        "elapsed_s": round(time.monotonic() - t0, 2),
        **res,
    }
    text = json.dumps(payload, indent=2, ensure_ascii=False)
    print(text)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(text + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
