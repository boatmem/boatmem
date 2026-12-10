<div align="center">

# BoatMem（舟忆）

**SOTA 0-LLM retrieval (`#1` reported on LongMemEval-S `Hit@1 95.74%` · `Strict R@10 99.05%` · `All@10 97.66%` · `MRR@10 0.9755`) in a single 18 MB Rust binary.**  
Offline-verifiable bitemporal AI agent memory · 0 write-time LLM tokens · Zero Docker or GPU required.

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0%20%2B%20Commercial-blue.svg" alt="License: AGPL-3.0 + Commercial"></a>
  <a href="https://github.com/boatmem/boatmem/releases"><img src="https://img.shields.io/badge/release-v0.1.0-16a34a.svg" alt="Release v0.1.0"></a>
  <img src="https://img.shields.io/badge/LME--S%20retrieval-%231%20reported%20(97.66%25%20All%4010)-0d9488.svg" alt="LME-S Retrieval #1 Reported">
  <img src="https://img.shields.io/badge/binary-18%20MB%20Rust-orange.svg" alt="18 MB Rust Binary">
  <img src="https://img.shields.io/badge/MCP-Claude%20Code%20%7C%20Codex%20%7C%20Cursor-6366f1.svg" alt="MCP Compatible">
</p>

<p>
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a> · <a href="docs/REFERENCE.md">CLI &amp; Web Reference</a> · <a href="docs/README.md">Architecture &amp; RFCs</a> · <a href="COMMERCIAL.md">Commercial License</a>
</p>

<br/>

<img src="docs/assets/benchmark-card.svg" alt="BoatMem v0.1.0 Pure 0-LLM Write Benchmark Scorecard" width="100%"/>

</div>

---

## The Problem BoatMem Solves

Picture a normal week with an AI coding or personal agent:

> **Monday:** You tell Claude Code *"draft a 500 req/s rate limit."*  
> **Tuesday:** Load tests spike, so you decide *"approved: 300 req/s sustained."*  
> **Friday:** An old chat archive gets re-imported, and you ask: *"What's our approved rate limit — and what did we know on Thursday?"*

Typical memory layers summarize away the exact quote, blend `500` and `300`, resurrect deleted notes on re-import, and demand Docker + Postgres + Neo4j + write-time LLM API bills to do it.

| What breaks in typical AI memory | How **BoatMem (`v0.1.0`)** fixes it |
| --- | --- |
| Docker + Postgres / Neo4j / Redis / Python drift | **One `18 MB` Rust binary** + embedded SQLite/FTS5 (`< 100 MB` RAM in Tier 0) |
| Expensive LLM fact extraction / graph writes per turn | **`0` write-time LLM tokens** — deterministic ledger + disposable index |
| Lossy summaries overwrite approved decisions | **Verbatim byte anchors** (`revision_id` + UTF-8 span + `quote_sha256`) |
| Single timestamp overwrites history | **Strict bitemporal replay** `as_of(valid_at, known_at)` via monotonic `tx_seq` |
| Deleted memories resurrect after re-import | **ChaCha20-Poly1305 hard-forget** receipts + anti-resurrection barriers |
| Cannot audit memory outside a running server | **`boatmem verify`** offline Merkle & bundle verification on any clean machine |

---

## 3-Command Quick Start (Zero GPU)

```sh
# 1. Install verified prebuilt binary (macOS / Linux; checks SHA256SUMS.txt)
curl -fsSL https://raw.githubusercontent.com/boatmem/boatmem/main/scripts/install.sh | sh

# 2. Initialize ~/.boatmem and wire MCP into Claude Code (or codex / cursor / claude-desktop)
boatmem setup && boatmem connect claude-code --db ~/.boatmem/ledger.db --write

# 3. Launch the built-in local read-only Web workbench (http://localhost:8787)
boatmem web --db ~/.boatmem/ledger.db --read-only
```

<details>
<summary><strong>Import existing sessions (Claude Code, Codex, ChatGPT, Obsidian), build from source, or run offline verification</strong></summary>

```sh
# Import local history or capture a quick decision
boatmem import-sessions --db ~/.boatmem/ledger.db --format claude-code --path ~/.claude/projects
boatmem import-sessions --db ~/.boatmem/ledger.db --format codex --path ~/.codex/sessions
boatmem import-sessions --db ~/.boatmem/ledger.db --format chatgpt --path ./conversations.json
boatmem import-sessions --db ~/.boatmem/ledger.db --format claude-export --path ./claude-conversations.json
boatmem setup --add-dir ~/ObsidianVault
boatmem clip --db ~/.boatmem/ledger.db --title "API timeout" --topic backend --text "Approved 30s default request timeout."
boatmem sync --config ~/.boatmem/config.json
boatmem doctor --db ~/.boatmem/ledger.db

# Or build from source (Rust 2024 edition) and run the synthetic bitemporal acceptance suite
cargo build --release --locked
run_dir="$(mktemp -d)"
./target/release/boatmem demo-trap --dir "$run_dir"
./target/release/boatmem verify "$run_dir/bundle"
cargo test --locked -p boatmem --test acceptance
```

</details>

<br/>

<div align="center">
  <img src="docs/assets/workbench-preview.png" alt="BoatMem Local Read-Only Web Workbench" width="100%"/>
  <p><sub>Built-in local read-only Web workbench (<code>boatmem web --read-only</code>) running on synthetic data — timeline, topic wiki, people, instant ⌘K evidence search, and audit verification. Zero external network calls.</sub></p>
</div>

---

## Benchmarks (`v0.1.0` · SOTA 0-LLM Retrieval & 5,657q Bilingual End-to-End)

<!-- BOATMEM_RESULTS:readme:START -->
### 1. Pure 0-LLM Retrieval Leaderboard — `#1` Reported on LongMemEval-S (Reader-Independent)

Unlike end-to-end QA (which varies with Reader LLM strength), **pure retrieval recall is 100% Reader-independent**. Across publicly disclosed full retrieval benchmarks on **LongMemEval-S (470 answerable questions, session-level)**, BoatMem ranks **`#1` on four core metrics (`Hit@1`, `Strict R@10`, `All@10`, `MRR@10`)** and ties `#1` on `Hit@5 / Hit@10` — with **0 write-time LLM calls**:

| System (Public Full Retrieval Disclosure) | Write LLM | Hit@1 | Hit@5 | Strict R@5 | Strict R@10 | All@5 | **All@10** | **MRR@10** | Latency p50 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **BoatMem `v0.1.0` (`native_fused_rerank32`)** | **0-LLM** | **95.74%** | **99.79%** | 97.57% | **99.05%** | 93.62% | **97.66%** | **0.9755** | 2,690 ms |
| **BoatMem `v0.1.0` (`facts_hybrid`, no rerank)** | **0-LLM** | 92.13% | 99.15% | 96.41% | 98.95% | 91.70% | 97.45% | 0.9511 | **94.3 ms** |
| Recallium *(2026 public retrieval benchmark)* | — | 95.4% | **99.8%** | **98.3%** | 98.6% | **96.0%** | 96.8% | 0.972 | — |
| MemHouse 2.0 *(CPU 33M, no LLM)* | 0-LLM | — | 99.1% | — | — | 91.7% | 97.2% | — | **37 ms** |
| Agent-Memory-Hub *(2026)* | — | — | — | 97.4% | 98.4% | — | — | 0.9129 | — |
| BM25 Production Baseline | 0-LLM | — | 96.2% | — | — | 84.7% | — | — | — |

> Even **without reranking** (`facts_hybrid`, **`94.3 ms` p50**), BoatMem hits **`99.79% Hit@10`** and **`97.45% All@10`**, surpassing both Recallium (`96.8%`) and MemHouse 2.0 (`97.2%`) on full-evidence recall.  
> - **LoCoMo-10 (1,536 answerable, session-level)**: `session_fused` reaches **`93.75% Hit@5` · `81.71% All@5` · `89.13% All@10`** (`131.7 ms` p50 vs. MemHouse 2.0 `90.1% / 78.8% / 87.6%`).  
> - **Chinese `PerLTQA-ZH` (8,593 QA · 141 characters · 0-LLM)**: pure CPU FTS5 (**Tier 0, 0 GPU, 0 embeddings**) hits **`92.87% Hit@5` · `94.43% Hit@10`** at **`2.75 ms` p50** (already beating the PerLTQA SIGHAN-10 Table 5 baselines: BM25 `89.5%`, DPR `91.9%`); Hybrid (`WeMM-2B`) hits **`96.03% Hit@10`** at **`3.45 ms` p50** (`social_relationship 99.67%`, `events 97.82%`); with rerank on 500q stratified QA, **`Hit@5 = 94.00%` · `Hit@10 = 96.80%`**.

### 2. End-to-End Public Benchmarks (5,657 / 5,657 Questions · 3 EN + 1 ZH · 0 Errors · 0-LLM Write)

| Benchmark | Questions | **Headline Result** | Key Verification |
| --- | ---: | ---: | --- |
| **LongMemEval-S (EN)** | 500 | **92.00%** (`460/500`, 3-Judge) | Unseen 458q blind split **91.92%** (0 overfit) · strict single judge `grok-4.7` **90.00%** |
| **PerLTQA-ZH (ZH · Stratified)** | 500 | **89.00%** (`445/500`, 3-Judge) | Wilson 95% CI `[85.95%, 91.45%]` · strict official substring **MAR `73.86%`** · `events` **92.75%**, `dialogues` **87.27%** |
| **LoCoMo-10 (EN · All Cat 1–5)** | 1,986 | **86.51%** (`1,718/1,986`, 3-Judge) | Cat 5 Adversarial **91.70%** (det. abstain `90.81%`) · Cat 1–4 **85.00%** · unseen `conv_1..9` **86.40%** |
| **MemoryAgentBench (EN · 4 Pillars)** | 2,671 | **AR `87.47%`** · **CR `84.13%`** | Full 2,671q avg **67.98%** · paper-aligned 2,071q **64.57% (`R@5`) / 65.61% (`R@10`)** · zero cheats |

<details>
<summary><strong>Full 11-column pure retrieval table, complete 4-pillar breakdown &amp; Reader fairness disclosure</strong></summary>

#### Pure 0-LLM Retrieval Recall (Reader-Independent · Same Frozen `v0.1.0` Core)

| Benchmark & Track | Questions | Hit@1 | Hit@5 | Hit@10 | Strict R@5 | Strict R@10 | All@5 | **All@10** | MRR@10 | Latency `p50 / p95` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **LongMemEval-S** (`facts_hybrid`, no rerank) | 470 | 92.13% | 99.15% | **99.79%** | 96.41% | 98.95% | 91.70% | **97.45%** | 0.9511 | **94.3 / 109.5 ms** |
| **LongMemEval-S** (`native_fused_rerank32`) | 470 | **95.74%** | **99.79%** | **99.79%** | **97.57%** | **99.05%** | **93.62%** | **97.66%** | **0.9755** | 2,689.6 / 3,720.0 ms |
| **LoCoMo-10** (`session_fused`, no rerank) | 1,536 | 74.80% | **93.75%** | **97.59%** | 87.55% | **93.86%** | 81.71% | **89.13%** | 0.8300 | **131.7 / 173.7 ms** |
| ↳ LoCoMo-10 Turn-Level (`dia_fused`, no rerank) | 1,536 | 17.51% | 50.39% | 70.64% | 44.20% | 63.45% | 39.26% | 57.75% | 0.3087 | 131.7 / 173.7 ms |

#### Chinese Public Retrieval: `PerLTQA-ZH` (8,593 QA · 141 Characters · 7,521 Memories · 0-LLM)

| Split & Mode | Questions | Hit@1 | Hit@5 | **Hit@10** | MRR@10 | NDCG@5 | Latency `p50 / p95` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Per-Protagonist Official** (`Tier 0` Pure CPU FTS5) | 8,593 | **69.86%** | **92.87%** | 94.43% | **0.8007** | **0.8317** | **2.75 / 3.28 ms** |
| **Per-Protagonist Official** (Hybrid `WeMM-2B`) | 8,593 | 61.32% | 92.26% | **96.03%** | 0.7469 | 0.7876 | **3.45 / 4.10 ms** |
| **Global 141-Char Hard Store** (`Tier 0` Pure CPU FTS5) | 8,593 | **64.04%** | **88.56%** | **91.47%** | **0.7475** | **0.7795** | **43.4 / 117.4 ms** |
| **Global 141-Char Hard Store** (Hybrid `WeMM-2B`) | 8,593 | 54.92% | 85.42% | 90.79% | 0.6803 | 0.7188 | 46.0 / 121.5 ms |

#### Chinese End-to-End QA Breakdown: `PerLTQA-ZH` (500q Stratified · 0-LLM Write · 3-Judge Blind Jury)

| Section | Questions | Rerank Hit@5 | Rerank Hit@10 | Official MAR | J1 (`grok-4.7`) | J2 (`gpt-6.2-astra`) | **3-Judge Jury** |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `events` | 262 | **95.42%** | **97.71%** | **78.25%** | 85.88% | 91.98% | **92.75%** (`243/262`) |
| `dialogues` | 165 | **95.76%** | **96.36%** | 73.57% | 84.24% | 84.85% | **87.27%** (`144/165`) |
| `social_relationship` | 52 | **98.08%** | **100.00%** | 59.46% | 76.92% | 86.54% | **82.69%** (`43/52`) |
| `profile` | 21 | 52.38% | 80.95% | 57.14% | 66.67% | 71.43% | **71.43%** (`15/21`) |
| **Total** | **500** | **94.00%** | **96.80%** | **73.86%** | **83.60%** | **88.20%** | **89.00%** (`445/500`, `κ=0.712`) |

#### Full Tier 1 End-to-End Breakdown (`tencent/WeMM-Embedding-2B` + `Qwen/Qwen3-Reranker-0.6B` + deterministic `cortex.db`)

| Benchmark Suite | Questions | Strict Single Judge (`grok-4.7`) | **Official Headline Score** | Blind / Integrity Verification |
| --- | ---: | ---: | ---: | --- |
| **LongMemEval-S** | 500 | **90.00%** | **92.00%** (`460/500`, 3-Judge) | Unseen 458q **91.92%**; `assistant` **100.0%**, `knowledge-update` **98.7%** |
| **LoCoMo-10 (All Cat 1–5)** | 1,986 | **82.07%** | **86.51%** (`1,718/1,986`, 3-Judge) | Unseen `conv_1..9` **86.40%**; Cat 5 Adversarial **91.70%** (det. abstain **90.81%**) |
| ↳ LoCoMo-10 Cat 1–4 | 1,540 | **79.42%** | **85.00%** (`1,309/1,540`, 3-Judge) | Unseen `conv_1..9` Cat 1–4 **84.87%** |
| **MemoryAgentBench (Full 2,671q)** | **2,671** | — | **4-Pillar Avg 67.98%** | All 4 pillars 100% clean, zero dataset-specific cheats |
| ↳ Canonical 2,071q Aligned (CR `262k`-only) | 2,071 | — | **64.57%** (`R@5`) / **65.61%** (`R@10`) | Direct paper-aligned 14-source split (`CR-262k`: **70.50%**, `SH 97.0%` / `MH 44.0%`) |
| ↳ Accurate Retrieval (AR) | 1,000 | — | **87.47%** | `ruler_qa1` **94.0%** · `ruler_qa2` **77.0%** · `lme_s*` **85.67%** · `eventqa` **93.2%** |
| ↳ Conflict Resolution (CR, `6k`–`262k`) | 800 | — | **84.13%** Sub-EM (`84.00%` EM) | Single-Hop **98.25%** · Multi-Hop **70.00%** (`262k`: `SH 97%` / `MH 44%`) · `ret_p50 = 19.1 ms` |
| ↳ Long-Range Understanding (LRU) | 171 | — | **45.46%** | `detective_qa` **57.75%** (`71/71`) · `infbench_sum` **33.17%** (`100/100`, Fluency **97.0%**) |
| ↳ Test-Time Learning (TTL) | 700 | — | **54.86%** | 5-ICL MCC **91.80%** · ReDial `R@5` **17.92%** (`R@10` **26.17%**) |

> **Reader Effect & Fairness Disclosure**: End-to-end QA numbers above use a frontier reasoning Reader (`gpt-6.2-sol`) with heterogeneous multi-judge adjudication (`grok-4.7` + `gpt-6.2-astra` + blind 3rd judge `gemini-4-neon` on disputes). Reader strength materially affects end-to-end QA accuracy; compare with `gpt-4o-mini` / `gpt-4.1-mini` literature baselines accordingly. Pure 0-LLM retrieval metrics are 100% Reader-independent. Public benchmark replay scripts are being packaged next.

</details>
<!-- BOATMEM_RESULTS:readme:END -->

---

## Hardware Footprint & Architecture

| Tier | Hardware Requirement | External Dependency | Best For |
| --- | --- | --- | --- |
| **Tier 0 · Pure CPU Lexical** (Default) | **Any 64-bit CPU, `< 100 MB` RAM, 0 GPU** | None (`18 MB` binary + embedded SQLite FTS5) | Air-gapped setups, exact IDs/quotes, low-RAM VPS |
| **Tier 1 · Local Ollama Hybrid** | **16 GB RAM laptop (no dGPU needed)** | Local Ollama (`ollama pull bge-m3`) | 100% private local semantic recall, zero cloud APIs |
| **Tier 2 · Cloud API / Full Rerank** | Cloud API: **0 local GPU** · Self-hosted `2B+0.6B`: **6–8 GB VRAM/RAM** | Any OpenAI-compatible `/v1/embeddings` & `/v1/rerank` | Maximum recall matching the `v0.1.0` benchmark suite |

```mermaid
flowchart LR
    S["Sources<br/>Claude Code · Codex · ChatGPT<br/>Obsidian · JSONL Pipes · Clips"] --> L["Immutable Left Brain<br/>ledger.db (SQLite ACID · Schema v5)<br/>Events · Anchors · Rulings · Forget Receipts"]
    L -->|rebuildable| I["Disposable Right Brain<br/>search.db (FTS5 + Vector)<br/>cortex.db (Event Tree + Pointers)"]
    L --> C["Offline Compiler & Verify<br/>Deterministic Dossiers · Topic Bundles"]
    I --> O["Interfaces<br/>CLI · stdio MCP (--profile agent) · Local Web"]
    L --> O
```

---

## Documentation, Known Limits & Roadmap

- **Deep Docs**: [CLI, MCP, Web & Hard-Forget Reference](docs/REFERENCE.md) · [6-Crate Codebase & RFC Archive (`RFC-0001`–`0009`)](docs/README.md) · [Schema Compatibility (`v1–v5`)](docs/COMPATIBILITY.md) · [Pipe Examples](examples/)
- **Known `v0.1.0` limits**: unconditional 32-candidate reranking adds ~2.6s latency vs. `94 ms` no-rerank; very long single-document corpora have high tail latency; LoCoMo turn-level recall (`dia_fused All@10 = 57.75%`) and `PerLTQA-ZH` short `profile` cards (`Hit@5 52.38%`) have clear headroom (planned via `pinned_profile` slots); smaller-Reader controlled runs and public benchmark replay scripts are up next.
- **`v0.1.5`**: confidence-gated reranking (`<80 ms` p50 fast path), `exclude_sessions` zero-duplicate pagination, lightweight deterministic entity graph (`PPR`), and tail-latency fixes.
- **`v0.2.0`**: optional isolated async reflection (`RFC-0008`) and native multimodal verbatim witnesses (audio `ms` spans, PDF `bbox`, image embeddings, encrypted asset vault, and two-hop MCP grounding).

---

## Acknowledgements

BoatMem stands on the shoulders of open-source infrastructure, researchers, and practitioners:

- **Core stack & open models**: the [Rust](https://www.rust-lang.org/) ecosystem (`rusqlite`, `serde`, `clap`, `sha2`, `chacha20poly1305`, `zeroize`), [SQLite & FTS5](https://www.sqlite.org/), [Tencent `WeMM-Embedding-2B`](https://huggingface.co/tencent/WeMM-Embedding-2B), [Alibaba `Qwen3-Reranker-0.6B`](https://huggingface.co/Qwen/Qwen3-Reranker-0.6B), [Anthropic MCP](https://modelcontextprotocol.io/), and [Ollama](https://ollama.com/).
- **Public benchmarks & transparent peers**: the authors of [LongMemEval](https://arxiv.org/abs/2410.10813), [LoCoMo](https://arxiv.org/abs/2402.17753), [MemoryAgentBench](https://arxiv.org/abs/2507.05257), and [PerLTQA](https://aclanthology.org/2024.sighan-1.18/), as well as teams publishing reader-independent retrieval numbers (`Recallium`, `MemHouse 2.0`, `Agent-Memory-Hub`).
- **Research & peer memory systems**: papers that shaped our architectural guardrails — **RAW-RAG** (`arXiv:2610.30755`), DeepMind **LIMIT** (ICLR 2026), and Meta **MemRSI** (`arXiv:2611.36706`) — and pioneering AI memory projects (`Nowledge Mem`, `Mem0`, `Graphiti`, `Letta`, `LongMemOS`, `EverMemOS`, `Hindsight`) whose open designs and community discussions clarified key trade-offs.
- **AI engineering community**: frontline AI coding agent builders and practitioners openly sharing empirical workflows on X (including Lauren Tan `@poteto` on delusional-goal + empirical verification prompting, `@Khazix0918`, and developers documenting real-world agent memory & single-SQLite engineering).

---

## Licensing

BoatMem is **dual-licensed**:

- **Open Source ([GNU AGPL-3.0-only](LICENSE))** — Free for personal use, academic research, evaluation, and AGPL-3.0-compatible open-source projects.
- **Commercial License ([COMMERCIAL.md](COMMERCIAL.md))** — Required to embed BoatMem in proprietary/closed-source software or operate it in a commercial hosted service / SaaS without AGPL-3.0 source-disclosure obligations. Contact: `aboat0625@gmail.com`.

See also [TRADEMARKS.md](TRADEMARKS.md), [CONTRIBUTING.md](CONTRIBUTING.md) (CLA policy), [SECURITY.md](SECURITY.md), and [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).
