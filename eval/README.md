# BoatMem Benchmark Reproduction (`eval/`)

This directory provides a **zero-dependency Python 3.10+ script** ([`reproduce_retrieval.py`](reproduce_retrieval.py)) to reproduce BoatMem's **0-LLM write, reader-independent pure-retrieval** benchmarks directly against the compiled `boatmem` binary.

No third-party Python packages, Docker containers, or write-time LLM calls are required.

## 1. Build `boatmem`

```sh
cargo build --release --locked -p boatmem
```

Or use a prebuilt release binary on your `PATH`.

## 2. Download the Public Datasets

BoatMem does not redistribute third-party benchmark datasets. Download them from their official sources:

| Benchmark | Official Source | File / Directory Passed to `--dataset` |
| --- | --- | --- |
| **LongMemEval-S** | [xiaowu0162/longmemeval-cleaned](https://huggingface.co/datasets/xiaowu0162/longmemeval-cleaned) | `longmemeval_s_cleaned.json` |
| **LoCoMo-10** | [snap-research/locomo](https://github.com/snap-research/locomo) | `data/locomo10.json` |
| **PerLTQA-ZH** | [Elvin-Yiming-Du/PerLTQA](https://github.com/Elvin-Yiming-Du/PerLTQA) | `Dataset/zh` (containing `perltmem.json` and `perltqa.json`) |

## 3. Run Tier 0 (Pure CPU Lexical · Zero GPU · Zero APIs)

```sh
# PerLTQA-ZH (official per-protagonist split, 8,593 questions, ~2.75 ms p50 via warm stdio MCP)
python3 eval/reproduce_retrieval.py \
  --benchmark perltqa-zh \
  --dataset /path/to/PerLTQA/Dataset/zh \
  --pool per-protagonist \
  --boatmem-bin ./target/release/boatmem

# PerLTQA-ZH global 141-character hard distractor pool
python3 eval/reproduce_retrieval.py \
  --benchmark perltqa-zh \
  --dataset /path/to/PerLTQA/Dataset/zh \
  --pool global \
  --boatmem-bin ./target/release/boatmem

# LongMemEval-S (470 answerable questions, pure CPU lexical)
python3 eval/reproduce_retrieval.py \
  --benchmark longmemeval-s \
  --dataset /path/to/longmemeval_s_cleaned.json \
  --boatmem-bin ./target/release/boatmem

# LoCoMo-10 (Cat 1-4 answerable questions, pure CPU lexical)
python3 eval/reproduce_retrieval.py \
  --benchmark locomo \
  --dataset /path/to/locomo10.json \
  --boatmem-bin ./target/release/boatmem
```

Tip: add `--limit 20` (or `--limit-convs 1 --limit 20` for LoCoMo) for a quick smoke check.

## 4. Run Tier 1 / Tier 2 (Hybrid Embeddings + Optional Rerank)

Pass any OpenAI-compatible `/v1/embeddings` endpoint (e.g. Ollama `bge-m3`, vLLM / TEI serving `tencent/WeMM-Embedding-2B`, or a cloud API) and optionally a `/v1/rerank` endpoint (e.g. `Qwen/Qwen3-Reranker-0.6B`):

```sh
# LongMemEval-S hybrid + rerank32 (matching the v0.1.0 README retrieval table)
python3 eval/reproduce_retrieval.py \
  --benchmark longmemeval-s \
  --dataset /path/to/longmemeval_s_cleaned.json \
  --boatmem-bin ./target/release/boatmem \
  --embed-url http://127.0.0.1:8000/v1/embeddings \
  --embed-model tencent/WeMM-Embedding-2B \
  --embed-dim 1024 \
  --rerank-url http://127.0.0.1:8001/v1/rerank \
  --rerank-model Qwen/Qwen3-Reranker-0.6B \
  --rerank-top-n 32 \
  --output results/lme_s_retrieval.json
```

If your endpoints require bearer tokens, export `BOATMEM_EMBED_API_KEY` / `BOATMEM_RERANK_API_KEY` (or override the env var names via `--embed-api-key-env` / `--rerank-api-key-env`).

## 5. Protocol & Anti-Leakage Guarantees

- **Zero write-time LLM calls**: every session or character record is deterministically ingested into `ledger.db` via `boatmem import-memories` and indexed via `boatmem index sync`.
- **Blind opaque session IDs**: LongMemEval-S and LoCoMo session IDs are hashed to opaque `sess_<sha256[:12]>` identifiers before ingestion so raw gold session names never appear in stored keys or text.
- **Standard metrics**:
  - `Hit@k`: fraction of questions with at least one gold session/memory in the top `k`.
  - `Strict R@k`: mean per-question recall `|gold ∩ top_k| / |gold|`.
  - `All@k`: fraction of questions where **all** gold sessions/memories appear in the top `k`.
  - `MRR@10` / `NDCG@5`: rank-sensitive retrieval quality.
  - `p50_ms` / `p95_ms`: wall-clock retrieval latency measured per query.
