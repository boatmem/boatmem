# BoatMem（舟忆 · `boatmem`）

<p>
  <strong>English</strong> | <a href="README.zh-CN.md">简体中文</a>
</p>

> **18 MB single Rust binary · 0-LLM write · single-file SQLite ACID ledger · zero Docker/GPU · offline-verifiable bitemporal memory kernel for AI agents.**

`boatmem` turns scattered AI sessions, Markdown notes, transcripts, and decisions into a **verifiable canonical event ledger** (`ledger.db`) paired with **disposable, rebuildable search & cortex projections** (`search.db`, `cortex.db`) — exposed over CLI, stdio MCP, and a local read-only Web workbench.

---

## Why BoatMem?

Most AI memory stacks require Docker + Postgres + graph DBs + heavy write-time LLM extraction, yet still drift, hallucinate over stale summaries, or resurrect deleted facts.

| Dimension | Typical RAG / Heavy Graph Memory | **BoatMem (`v0.1.0`)** |
| --- | --- | --- |
| **Deployment footprint** | Docker + Postgres / Neo4j / Redis / Python | **One `18 MB` Rust binary** + embedded SQLite/FTS5 |
| **Write-time LLM cost** | High (LLM fact extraction / graph building per turn) | **`0` LLM tokens** (deterministic ledger + disposable index) |
| **Truth & auditability** | Lossy summaries overwrite earlier state | **Evidence-first byte anchors** (`revision_id` + UTF-8 span + `quote_sha256`) |
| **Bitemporal queries** | Single timestamp or mutable overwrite | **Exact `as_of(valid_at, known_at)`** replay via monotonic `tx_seq` |
| **Deletion & forgetting** | Deleted facts resurface on re-import or rebuild | **ChaCha20-Poly1305 hard-forget** receipts + anti-resurrection barriers |
| **Offline verification** | Not verifiable outside live DB | **`boatmem verify`** offline bundle & Merkle chain verification |

---

## Architecture at a Glance

```mermaid
flowchart LR
    S["Sources<br/>Claude Code · Codex · ChatGPT<br/>Obsidian · JSONL Pipes · Clips"] --> L["Immutable Left Brain<br/>ledger.db (SQLite ACID · Schema v5)<br/>Events · Anchors · Rulings · Forget Receipts"]
    L -->|rebuildable| I["Disposable Right Brain<br/>search.db (FTS5 + Vector)<br/>cortex.db (Event Tree + Pointers)"]
    L --> C["Offline Compiler & Verify<br/>Deterministic Dossiers · Topic Bundles"]
    I --> O["Interfaces<br/>CLI · stdio MCP (--profile agent) · Local Web"]
    L --> O
```

- Deleting `search.db` or `cortex.db` never loses canonical memory — both rebuild deterministically from `ledger.db`.
- LLMs and external agents never silently overwrite authoritative decisions; they read verified evidence or stage candidates for explicit approval.

---

## Evaluation (`v0.1.0`)

<!-- BOATMEM_RESULTS:readme:START -->
### 1. Pure 0-LLM Retrieval Recall (Reader-Independent · `$0` LLM Cost)

Measured directly on the frozen `v0.1.0` release core (`0` write-time LLM calls, `0` Reader LLM variance, `0` errors):

| Benchmark & Track | Questions | Hit@1 | Hit@5 | Hit@10 | Strict R@5 | Strict R@10 | All@5 | **All@10** | MRR@10 | Latency `p50 / p95` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **LongMemEval-S** (`facts_hybrid`, no rerank) | 470 | 92.13% | 99.15% | **99.79%** | 96.41% | 98.95% | 91.70% | **97.45%** | 0.9511 | **94.3 / 109.5 ms** |
| **LongMemEval-S** (`native_fused_rerank32`) | 470 | **95.74%** | **99.79%** | **99.79%** | **97.57%** | **99.05%** | **93.62%** | **97.66%** | **0.9755** | 2,689.6 / 3,720.0 ms |
| **LoCoMo-10** (`session_fused`, no rerank) | 1,536 | 74.80% | **93.75%** | **97.59%** | 87.55% | **93.86%** | 81.71% | **89.13%** | 0.8300 | **131.7 / 173.7 ms** |
| ↳ LoCoMo-10 Turn-Level (`dia_fused`, no rerank) | 1,536 | 17.51% | 50.39% | 70.64% | 44.20% | 63.45% | 39.26% | 57.75% | 0.3087 | 131.7 / 173.7 ms |

### 2. Tier 1 End-to-End Public Benchmarks (5,157 / 5,157 Questions · 0 Errors · Pure 0-LLM Write)

Ingest uses **0 write-time LLM calls** (`tencent/WeMM-Embedding-2B` + `Qwen/Qwen3-Reranker-0.6B` + deterministic `cortex.db`):

| Benchmark Suite | Questions | Strict Single Judge (`grok-4.7`) | **Official Headline Score** | Blind / Integrity Verification |
| --- | ---: | ---: | ---: | --- |
| **LongMemEval-S** | 500 | **90.00%** | **92.00%** (`460/500`, 3-Judge Jury) | Unseen 458q blind split **91.92%** (zero overfit); `assistant` **100.0%**, `knowledge-update` **98.7%** |
| **LoCoMo-10 (All Cat 1–5)** | 1,986 | **82.07%** | **86.51%** (`1,718/1,986`, 3-Judge Jury) | Unseen `conv_1..9` (1,787q) **86.40%**; Cat 5 Adversarial **91.70%** (deterministic abstain **90.81%**) |
| ↳ LoCoMo-10 Cat 1–4 | 1,540 | **79.42%** | **85.00%** (`1,309/1,540`, 3-Judge Jury) | Unseen `conv_1..9` Cat 1–4 **84.87%** |
| **MemoryAgentBench (Full 2,671q)** | **2,671** | — | **4-Pillar Avg 67.98%** | All 4 pillars 100% clean, zero dataset-specific cheats |
| ↳ Canonical 2,071q Aligned (CR `262k`-only) | 2,071 | — | **64.57%** (`R@5`) / **65.61%** (`R@10`) | Direct paper-aligned 14-source split (`CR-262k`: **70.50%**, `SH 97.0%` / `MH 44.0%`) |
| ↳ Accurate Retrieval (AR) | 1,000 | — | **87.47%** | `ruler_qa1` **94.0%** · `ruler_qa2` **77.0%** · `lme_s*` **85.67%** · `eventqa` **93.2%** |
| ↳ Conflict Resolution (CR, `6k`–`262k`) | 800 | — | **84.13%** Sub-EM (`84.00%` EM) | Single-Hop **98.25%** · Multi-Hop **70.00%** (`262k`: `SH 97%` / `MH 44%`) · `ret_p50 = 19.1 ms` |
| ↳ Long-Range Understanding (LRU) | 171 | — | **45.46%** | `detective_qa` **57.75%** (`71/71`) · `infbench_sum` **33.17%** (`100/100`, Fluency **97.0%**) |
| ↳ Test-Time Learning (TTL) | 700 | — | **54.86%** | 5-ICL MCC **91.80%** · ReDial `R@5` **17.92%** (`R@10` **26.17%**) |

> **Reader Effect & Fairness Disclosure**: End-to-end QA numbers above use a frontier reasoning Reader (`gpt-6.2-sol`) with heterogeneous multi-judge adjudication (`grok-4.7` + `gpt-6.2-astra` + blind 3rd judge `gemini-4-neon` on disputes). Reader strength materially impacts QA accuracy; compare with `gpt-4o-mini` / `gpt-4.1-mini` literature baselines accordingly. Table 1 (Pure 0-LLM Retrieval) is 100% Reader-independent and measured on the frozen `v0.1.0` core codebase (`0` errors). Public benchmark replay runners are being packaged separately; the deterministic synthetic acceptance suite is runnable immediately below.
<!-- BOATMEM_RESULTS:readme:END -->

---

## Quick Start (3 Minutes, Zero GPU)

```sh
# 1. Install verified prebuilt binary (macOS / Linux; checks SHA256SUMS.txt)
curl -fsSL https://raw.githubusercontent.com/boatmem/boatmem/main/scripts/install.sh | sh

# Or build from source (Rust 2024 edition)
cargo build --release --locked

# 2. Initialize ~/.boatmem (auto-detects local Ollama or OPENAI_API_KEY; falls back to pure CPU lexical)
boatmem setup --add-dir ~/ObsidianVault

# 3. Import existing sessions or capture quick notes
boatmem import-sessions --db ~/.boatmem/ledger.db --format claude-code --path ~/.claude/projects
boatmem import-sessions --db ~/.boatmem/ledger.db --format codex --path ~/.codex/sessions
boatmem import-sessions --db ~/.boatmem/ledger.db --format chatgpt --path ./conversations.json
boatmem clip --db ~/.boatmem/ledger.db --title "API timeout" --topic backend --text "Approved 30s default request timeout."
boatmem sync --config ~/.boatmem/config.json

# 4. Wire MCP into Claude Code / Codex / Cursor / Claude Desktop (pass --write to apply with .bak backup)
boatmem connect claude-code --db ~/.boatmem/ledger.db
boatmem doctor --db ~/.boatmem/ledger.db
```

### Verify the Synthetic Bitemporal Acceptance Suite Locally

```sh
cargo build --locked -p boatmem
run_dir="$(mktemp -d)"
./target/debug/boatmem demo-trap --dir "$run_dir"
./target/debug/boatmem verify "$run_dir/bundle"
cargo test --locked -p boatmem --test acceptance
```

---

## Hardware & Three-Tier Footprint

| Tier | Hardware Requirement | External Dependency | Best For |
| --- | --- | --- | --- |
| **Tier 0 · Pure CPU Lexical** (Default) | **Any 64-bit CPU, `< 100 MB` RAM, 0 GPU** | None (`18 MB` binary + embedded SQLite FTS5) | Air-gapped setups, exact IDs, quotes, decisions, low-RAM VPS |
| **Tier 1 · Local Ollama Hybrid** | **16 GB RAM laptop (no dGPU needed)** | Local Ollama (`ollama pull bge-m3`) | 100% private local semantic recall with zero cloud APIs |
| **Tier 2 · Cloud API / Full Rerank** | Cloud API: **0 local GPU** · Self-hosted `2B + 0.6B`: **6–8 GB VRAM / unified RAM** | Any OpenAI-compatible `/v1/embeddings` & `/v1/rerank` | Maximum semantic recall matching the `v0.1.0` benchmark suite |

Prebuilt binaries ship for **macOS (`arm64`/`x86_64`)**, **Linux (`x86_64`/`aarch64`)**, and **Windows (`x86_64`)**.

---

## Documentation & Deep Reference

- **[CLI, MCP, Web Workbench & Hard-Forget Reference](docs/REFERENCE.md)** — Unix JSONL pipe ingestion, embedding flags, MCP profiles, `--overlay-dir` schemas, `/api/workbench/*` routes, `seal-topic`, and `hard-forget` / `verify-db`.
- **[Codebase & Versioning Guide](docs/README.md)** — 6-crate workspace map, SemVer vs. `Ledger Schema v5`, and complete `RFC-0001`–`RFC-0009` design archive.
- **[Compatibility Guarantees](docs/COMPATIBILITY.md)** — `Ledger Schema v1–v5` offline verification and non-breaking upgrade boundaries.
- **[Examples](examples/)** — Screenpipe (`ingest_screenpipe.py`) and Git log (`ingest_git_log.py`) JSONL pipe bridges.

---

## Known Limits & Roadmap (`v0.1.5` → `v0.2.0`)

- **Known `v0.1.0` limits**:
  - Unconditional 32-candidate reranking (`native_fused_rerank32`) adds ~2.6s latency vs. `94 ms` for `facts_hybrid` without rerank;
  - Very long single-document / large-event corpora (`MAB` `detective_qa` / `eventqa_full`) exhibit high retrieval tail latency;
  - LoCoMo turn-level recall (`dia_fused All@10 = 57.75%`) and `LME-S` multi-session packet packing leave measurable headroom;
  - Chinese public benchmark (`PerLTQA-ZH`), smaller-Reader controlled runs, `LongMemEval-M`, `BEAM 1M/10M`, and public benchmark replay scripts are scheduled next.
- **`v0.1.5`**: Confidence-gated reranking (`<80 ms` p50 fast path), `exclude_sessions` zero-duplicate pagination, lightweight deterministic entity graph (`PPR`), large-corpus tail-latency fixes, and Tier 0/1/smaller-Reader reference tables.
- **`v0.2.0`**: Optional capability-isolated async reflection (`RFC-0008`) and native multimodal verbatim witnesses (audio `ms` spans, PDF `bbox`, image embeddings, encrypted asset vault, and two-hop MCP grounding).

---

## Licensing & Governance

BoatMem is **dual-licensed**:

- **Open Source ([GNU AGPL-3.0-only](LICENSE))** — Free for personal use, academic research, evaluation, and AGPL-3.0-compatible open-source projects.
- **Commercial License ([COMMERCIAL.md](COMMERCIAL.md))** — Required to embed BoatMem in proprietary/closed-source software or operate it in a commercial hosted service / SaaS without AGPL-3.0 source-disclosure obligations. Inquiries: `aboat0625@gmail.com`.

See also [TRADEMARKS.md](TRADEMARKS.md), [CONTRIBUTING.md](CONTRIBUTING.md) (CLA policy for dual licensing), [SECURITY.md](SECURITY.md), and [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).
