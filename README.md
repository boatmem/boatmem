# BoatMem（舟忆 · `boatmem`）

> Evidence-first, bitemporal, offline-verifiable local MCP memory & topic compiler for AI agents and personal digital twins.

`boatmem` turns scattered source files, notes, transcripts, and decisions into a **verifiable canonical event ledger** (single local SQLite ACID source of truth) plus **disposable, rebuildable search indices and deterministic compiled topic dossiers**.

## Why BoatMem?

Most AI memory systems collapse into noisy, uncheckable summaries as history grows:
- Discussions ("maybe ship 500") overwrite approved decisions ("approved 300").
- Late-arriving evidence silently rewrites history without distinguishing *what was valid on day D* from *what was known at time T*.
- Deleted or retracted memories resurrect on re-import or leak through stale derived summaries.
- Multiple databases (graph + vector + SQLite) drift apart after crashes.

`boatmem` enforces five core invariants:
1. **Single ACID Source of Truth**: SQLite stores canonical sources, revisions, SHA-256 verified anchors, append-only events, rulings, and retractions. All search indices and Markdown dossiers are disposable projections.
2. **Evidence-First Anchors**: Every proposal, decision, execution receipt, and ruling links to an immutable source revision, exact span, and `quote_sha256`.
3. **Strict Bitemporal Queries**: Query `as_of(valid_at = D, known_at = T)` deterministically via monotonic engine `tx_seq`.
4. **Retraction & Anti-Resurrection**: Retracting evidence or revoking a decision is bound to a stable `decision_key`, survives re-imports and full index rebuilds, and separates re-proposals from explicit re-approvals.
5. **Deterministic Compile & Offline `verify`**: Compile topic dossiers and handoff manifests from a fixed `(snapshot_seq, ruleset_version)` and verify bundles offline on any clean machine.

## Architecture & Licensing (AGPL-3.0 + Commercial Dual License)

- **Open Source Core ([GNU AGPL-3.0-only](LICENSE))**: Single Rust binary (`boatmem`, workspace SemVer `v0.1.0`) with embedded SQLite/FTS5 (`Ledger Schema v5`), deterministic topic compiler, offline `verify`, stdio MCP server, optional disposable `cortex.db`, and local static Web workbench. Free for personal use, research, evaluation, and AGPL-3.0-compatible open-source projects.
- **Commercial Licensing ([COMMERCIAL.md](COMMERCIAL.md))**: Required to embed BoatMem in a proprietary/closed-source product or operate it inside a commercial hosted service / SaaS without AGPL-3.0 source-disclosure obligations.
- **Codebase & Version Guide**: See [docs/README.md](docs/README.md) for the 6-crate layout, SemVer vs. storage schema separation, and RFC archive; see [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md) for historical `Ledger Schema v1–v4` compatibility.

## Evaluation

<!-- BOATMEM_RESULTS:readme:START -->
### `v0.1.0` Tier 1 Public Benchmark Summary (5,157 / 5,157 Questions · 0 Errors · Pure 0-LLM Write)

BoatMem ingests all benchmark corpora with **0 write-time LLM calls** (deterministic SQLite ledger + native disposable `cortex.db` + `tencent/WeMM-Embedding-2B` + `Qwen/Qwen3-Reranker-0.6B`; no LLM fact extraction, graph building, or reflection at ingest).

| Benchmark Suite | Questions | Strict Single Judge (`grok-4.7`) | **Official Headline Score** | Blind / Integrity Verification |
| --- | ---: | ---: | ---: | --- |
| **LongMemEval-S** | 500 | **90.00%** | **92.00%** (`460/500`, 3-Judge Jury) | Unseen 458q blind split **91.92%** (zero overfit); `assistant` **100.0%**, `knowledge-update` **98.7%** |
| **LoCoMo-10 (All Cat 1–5)** | 1,986 | **82.07%** | **86.51%** (`1,718/1,986`, 3-Judge Jury) | Unseen `conv_1..9` (1,787q) **86.40%**; Cat 5 Adversarial **91.70%** (deterministic abstain **90.81%**) |
| ↳ LoCoMo-10 Cat 1–4 | 1,540 | **79.42%** | **85.00%** (`1,309/1,540`, 3-Judge Jury) | Unseen `conv_1..9` Cat 1–4 **84.87%** |
| **MemoryAgentBench (4 Pillars · Full 2,671q)** | **2,671** | — | **4-Pillar Avg 67.98%** | All 4 pillars 100% clean, zero dataset-specific cheats |
| ↳ Canonical 2,071q Aligned (CR `262k`-only) | 2,071 | — | **64.57%** (`R@5`) / **65.61%** (`R@10`) | Direct paper-aligned 14-source split (`CR-262k`: **70.50%**, `SH 97.0%` / `MH 44.0%`) |
| ↳ Accurate Retrieval (AR) | 1,000 | — | **87.47%** | `ruler_qa1` **94.0%** · `ruler_qa2` **77.0%** · `lme_s*` **85.67%** · `eventqa` **93.2%** |
| ↳ Conflict Resolution (CR, `6k`–`262k`) | 800 | — | **84.13%** Sub-EM (`84.00%` EM) | Single-Hop **98.25%** · Multi-Hop **70.00%** (`262k`: `SH 97%` / `MH 44%`) · `ret_p50 = 19.1 ms` |
| ↳ Long-Range Understanding (LRU) | 171 | — | **45.46%** | `detective_qa` **57.75%** (`71/71`) · `infbench_sum` **33.17%** (`100/100`, Fluency **97.0%**) |
| ↳ Test-Time Learning (TTL) | 700 | — | **54.86%** | 5-ICL MCC **91.80%** · ReDial `R@5` **17.92%** (`R@10` **26.17%**) |

#### Pure 0-LLM Retrieval Recall (Reader-Independent · Same Frozen `v0.1.0` Binary)

| Benchmark & Track | Questions | Hit@1 | Hit@5 | Hit@10 | Strict R@5 | Strict R@10 | All@5 | **All@10** | MRR@10 | Latency `p50 / p95` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **LongMemEval-S** (`facts_hybrid`, no rerank) | 470 | 92.13% | 99.15% | **99.79%** | 96.41% | 98.95% | 91.70% | **97.45%** | 0.9511 | **94.3 / 109.5 ms** |
| **LongMemEval-S** (`native_fused_rerank32`) | 470 | **95.74%** | **99.79%** | **99.79%** | **97.57%** | **99.05%** | **93.62%** | **97.66%** | **0.9755** | 2,689.6 / 3,720.0 ms |
| **LoCoMo-10** (`session_fused`, no rerank) | 1,536 | 74.80% | **93.75%** | **97.59%** | 87.55% | **93.86%** | 81.71% | **89.13%** | 0.8300 | **131.7 / 173.7 ms** |
| ↳ LoCoMo-10 Turn-Level (`dia_fused`, no rerank) | 1,536 | 17.51% | 50.39% | 70.64% | 44.20% | 63.45% | 39.26% | 57.75% | 0.3087 | 131.7 / 173.7 ms |

> **Reader Effect & Fairness Disclosure**: End-to-end QA numbers above use a frontier reasoning Reader (`gpt-6.2-sol`) with heterogeneous multi-judge adjudication (`grok-4.7` + `gpt-6.2-astra` + blind 3rd judge `gemini-4-neon` on disputes). Reader model strength materially impacts end-to-end QA accuracy; compare with `gpt-4o-mini` / `gpt-4.1-mini` literature baselines accordingly. The pure retrieval table above is 100% Reader-independent and 0-LLM, measured directly on the same frozen `v0.1.0` binary (`9be53076fde9...`, `0` errors).
<!-- BOATMEM_RESULTS:readme:END -->

### Reproduce the synthetic acceptance check

```sh
cargo build --locked -p boatmem
run_dir="$(mktemp -d)"
./target/debug/boatmem demo-trap --dir "$run_dir"
./target/debug/boatmem verify "$run_dir/bundle"
cargo test --locked -p boatmem --test acceptance
```

The demo writes invented shipment records and exercises replay across effective time and recording time, index rebuild, and offline verification of the exported bundle.

## Quick start (5-minute personal setup)

No GPU, Docker, or external server is required to run BoatMem. Initialize a local store, import existing AI sessions or Markdown notes, and connect your MCP host in three commands:

```sh
# Option A: verified prebuilt release binary (macOS / Linux; checks SHA256SUMS.txt)
sh scripts/install.sh

# Option B: build from source
cargo build --release --locked

# 1. Initialize ~/.boatmem (auto-detects local Ollama or OPENAI_API_KEY; falls back to zero-dependency CPU lexical)
boatmem setup --add-dir ~/ObsidianVault

# 2. Import existing local history, capture quick notes, or incrementally sync registered sources
boatmem import-sessions --db ~/.boatmem/ledger.db --format claude-code --path ~/.claude/projects
boatmem import-sessions --db ~/.boatmem/ledger.db --format codex --path ~/.codex/sessions
boatmem import-sessions --db ~/.boatmem/ledger.db --format chatgpt --path ./conversations.json
boatmem import-sessions --db ~/.boatmem/ledger.db --format claude-export --path ./claude-conversations.json
boatmem clip --db ~/.boatmem/ledger.db --title "API timeout" --topic backend --text "Approved 30s default request timeout."
boatmem sync --config ~/.boatmem/config.json

# 3. Preview and wire MCP into Claude Code / Codex / Cursor / Claude Desktop (pass --write to apply with .bak backup)
boatmem connect claude-code --db ~/.boatmem/ledger.db
# Optional: print the 5-line host prompt snippet for CLAUDE.md / AGENTS.md / .cursorrules
boatmem connect print --db ~/.boatmem/ledger.db --print-prompt
boatmem doctor --db ~/.boatmem/ledger.db
```

Tagging a release (`git tag v0.1.0 && git push --tags`) triggers [release.yml](.github/workflows/release.yml) to build prebuilt binaries for macOS (`arm64`/`x86_64`), Linux (`x86_64`/`aarch64`), and Windows (`x86_64`), publish `SHA256SUMS.txt`, and generate a ready-to-publish Homebrew `boatmem.rb` formula.

### Three-tier retrieval presets (zero GPU required)

| Tier | Setup | External requirement | Best for |
| --- | --- | --- | --- |
| **Tier 0 · Pure CPU Lexical** | Default (`boatmem setup`) | None (single binary + SQLite FTS5) | Exact IDs, quotes, decisions, air-gapped use |
| **Tier 1 · Local Ollama Hybrid** | `ollama pull bge-m3` then `boatmem setup` | Local Ollama (`127.0.0.1:11434`) | Private semantic recall with zero cloud APIs |
| **Tier 2 · Cloud API + Optional Rerank** | Export `OPENAI_API_KEY` (or `--embed-url` / `--rerank-url`) | Any OpenAI-compatible `/v1/embeddings` & `/v1/rerank` | Highest semantic recall across paraphrases |

### Unix pipe ingestion (`--stdin --jsonl`) & ecosystem bridges

Any script can pipe newline-delimited JSON objects (`{id, source, occurred_at, body, title?, speaker?, topics?}`) directly into the ledger with deterministic SHA-256 byte anchors:

```sh
python3 examples/ingest_screenpipe.py --limit 500 \
  | boatmem import-records --db ~/.boatmem/ledger.db --stdin --jsonl

python3 examples/ingest_git_log.py --repo . --limit 200 \
  | boatmem import-records --db ~/.boatmem/ledger.db --stdin --jsonl
```

### Synthetic acceptance benchmark & manual CLI

Run the synthetic acceptance benchmark with an empty output directory. It exercises both timelines, reimports Monday's source, rebuilds the FTS5 index, and verifies the exported bundle against the Friday checkpoint.

```sh
cargo build --release
./target/release/boatmem demo-trap --dir ./tmp/trap
./target/release/boatmem verify ./tmp/trap/bundle
```

For a local ledger, assign an upstream object ID that remains stable when the file moves. Text import preserves the original UTF-8 bytes. Source imports carry evidence; an authoritative event requires explicit source authority or human review.

```sh
boatmem init --db ledger.db
boatmem import --db ledger.db --file minutes.txt --object-id meeting-2026-11-30 --version 1
boatmem import-dir --db ledger.db --dir ./notes --namespace lab-notes --extensions md,txt
boatmem index sync --db ledger.db --index search.db
boatmem search --db ledger.db --index search.db --query 'radar 月面 1,120' --require-all-terms
boatmem serve --db ledger.db --index search.db --stdio
boatmem serve-web --db ledger.db --bind 127.0.0.1:8787
```

Directory imports process relative paths in sorted order, report skipped non-UTF-8 or NUL-containing files, and skip files whose bytes match the latest revision. Search ranks partial matches by default and reports matched terms, missing terms, coverage, and raw byte offsets for the match and context. Use `--exact-phrase` for a contiguous match, `--context-bytes` to set the context size, or `--aliases-file` with a JSON term-to-alias map.

For semantic recall, set `BOATMEM_EMBED_URL` to an OpenAI-compatible service you are authorized to send text to and set `BOATMEM_EMBED_MODEL` to its model. A base URL, a `/v1` base URL, and a full `/v1/embeddings` endpoint are supported. The CLI also accepts `--embed-url`, `--embed-model`, `--embed-api-key-env`, `--embed-batch-size`, and `--embed-timeout-ms`. The model defaults to `text-embedding-3-small`, the batch size to 32, and the timeout to 5000 ms. `BOATMEM_EMBED_API_KEY` is optional unless your provider requires it. Rebuild the projection with the chosen configuration, then use the same URL and model for `search`, `serve --stdio`, and `serve-web`.

An embedding sync sends new source chunks to the configured service and reuses cached embeddings for unchanged chunk bytes. Record search defaults to `--route auto` with embeddings configured. It uses BM25 first and calls the embedding service when lexical evidence is weak. `--route lexical` uses local lexical retrieval. `--route hybrid` runs both branches and uses lexical evidence to anchor the fused ranking. `score_breakdown` reports BM25, lexical coverage, ranks, cosine similarity, and the selected route. `--require-all-terms` and `--exact-phrase` retain their lexical filters. Search reports `lexical_only` with a `vector_status` when embeddings are disabled or unavailable. Set `--deployment-epoch` when a deployment changes under the same model name. The endpoint, model, epoch, dimension, prefix mode, and normalization version identify the embedding cache. `--embed-dimension` selects an explicit dimension. The ledger and offline compiler are independent of this projection.

`--aliases-file` (or `BOATMEM_ALIASES_FILE`) works with `search`, `serve --stdio`, and `serve-web`. For example, `{"lidar": ["laser ranging"]}` expands `lidar` to either spelling. MCP and `/api/search` accept additional aliases per request. `serve-web` listens only on `127.0.0.1` and looks for `search.db` next to the ledger unless `--index` is supplied. Its Topics, Search, and Review views use the same local ledger and review controls.

MCP supports capability-isolated profiles via `--profile legacy|agent|reflection-worker`. The default `--profile legacy` exposes 5 staging-only tools; `--profile agent` exposes 10 read and closed-loop tools (including `compile_evidence_packet`, `read_window`, `list_sessions`, and optional `cortex_tree` when `--cortex` is passed). `submit_candidate` stages typed ledger rows and returns the candidate ID and payload digest. Supply `quote_anchors` with an anchor ID, revision ID, and exact quote to resolve offsets server-side. Add a zero-based `occurrence_index` for repeated quotes. The Web workspace or `review list` shows the current target head for human approval. Pass the displayed payload digest and target head to `review approve` or `review reject`. Omit the target head when the displayed value is null.

Use `state`, `compile`, or `export` with `--valid-at` and optional `--known-seq` or `--known-at` to reproduce a historical view. `compile` and `export` accept an optional `--coverage-policy` JSON file with a `scopes` map. Each scope specifies a half-open window with `from_utc_us` and `to_utc_us`. Use `boatmem coverage import --db ledger.db --file coverage.json` to append an array of coverage receipts atomically. The dossier lists gaps within policy windows and within receipt windows for additional scopes. Overall coverage stays `coverage_unknown` when the policy map is empty.

New stores initialize on **Ledger Schema v5** (historical `v1`–`v4` stores remain readable without modifying the ledger; see [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md)). `index sync` updates compatible projections from the ledger outbox, exits early at the current watermark, and recreates an incompatible projection atomically. Use `--full` to force a rebuild. Record search is the default in the CLI, MCP and Web workbench. `--query-mode natural|terms|literal` selects the analyzer. `--unit revision` returns the original revision search response. Import a JSON array of `RecordOccurrence` objects with `import-records` to declare shared record IDs, UTF-8 byte spans, SHA-256 digests, topic tags, optional speaker or stance labels, and `date_precision` when the source provides it. Timeline dates with a timestamp but no declared precision are `unspecified`. Search merges visible copies by record ID. Revisions without declared records use revision-local Markdown line spans. `get_evidence` accepts the winning `occurrence_id` and `known_seq` returned by search. For closed-loop agent workflows, `list-sessions`, `read-window`, `compile-evidence --mode fast|deep`, and optional `cortex` expose native verbatim context assembly directly from the binary.

```sh
boatmem import-records --db ledger.db --file occurrences.json
boatmem index sync --db ledger.db --index search.db
boatmem search --db ledger.db --index search.db --topic inventory --query '请问起订量是多少？'
boatmem compile-evidence --db ledger.db --index search.db --query '请问起订量是多少？' --mode deep
```

Import identity assertions with `import-entities --db ledger.db --file entities.json`. The file is an array of tagged ledger rows. `entities --query` lists matching IDs, visible aliases, topics and occurrence counts. Select an ID before reading its timeline. Both commands take `--db`, `--valid-at` and `--known-seq`.

```sh
boatmem entities --db ledger.db --query Observer
boatmem timeline --db ledger.db --entity-id entity-1 --role speaker --include-pending
boatmem review preview --db ledger.db --candidate-id candidate-1
```

Staged proposals require an explicit `epistemic_level` on every event. `occurrence_anchors` accepts an occurrence ID with a verified byte range or an exact quote from that occurrence. The review preview returns the replayed state on each side, original excerpts, and all three CAS tokens. `review approve` and `review reject` take `--expected-head-seq` alongside the digest and target head. The BoatMem workbench previews the candidate queue and its evidence from System & Audit. Use the CLI for review actions. See [RFC-0005](docs/RFC-0005-m4-entity-timelines-and-review-loop.md).

### BoatMem read-only workbench

```sh
boatmem web --db ledger.db --read-only --lang zh-CN --overlay-dir ./overlays
```

The web listener binds to IPv4 loopback. Browser requests accept `127.0.0.1`, `localhost` and `[::1]` as HTTP host authorities at the listener's port. JSON POST requests require the corresponding same-origin `Origin`. Open `http://localhost:8787` for the default bind. The `[::1]` authority is accepted for a connection forwarded to the IPv4 listener. `--read-only` disables ledger mutations, including the existing review and snooze endpoints.

The map draws a local coordinate grid, scale, tracks and place labels by default. `--allow-online-tiles` permits the server to send the requested tile coordinates to external map providers.

`--overlay-dir` is optional. Each file is read on demand and cached by modification time and size. Each JSON object has `schema_version: 1`, a `generated_at` string and the collection shown below. The loader ignores missing, malformed, oversized (over 32 MiB), or incompatible files independently. Use `YYYY-MM-DD` for calendar dates and `[longitude, latitude]` for route points. An explicit valid time or a knowledge watermark behind the head omits all overlays. `overlay_status` reports this as `omitted_historical_snapshot`. Current responses identify `live_unversioned`, `absent`, or `filtered_forget_rules` and include the contributing `generated_at` in `overlay_generated_at`. It is null when absent, a string for a shared timestamp, or a filename-to-timestamp object when the contributing files differ.

After a hard forget or audit retraction, an overlay row can be displayed only when its producer provides `basis_memory_ids`, a nonempty list of **all** canonical memories from which that row was derived. Every listed memory must still be disclosable. Rows containing blocked identifiers and legacy rows with unknown provenance are omitted. These checks apply to an entire journal day, including its nested free text.

| Overlay file | Collection and contents |
| --- | --- |
| `topic_catalog.json` | `topics` with stable `topic_key`, localized `title`, status, date, summary, highlights, people and optional Markdown |
| `daily_journal.json` | `days` with dates, summaries and optional wake/sleep, route, segment and raw message data |
| `upcoming_items.json` | `items` with IDs, dates, kinds, titles and optional times, people and topic keys |
| `places_index.json` | `places` with stable `place_id`, name and optional coordinates, counts, summaries and highlights |
| `person_profiles.json` | Optional `profiles`, `owner_names` and `hidden_patterns`. Profiles group aliases under `canonical_name`. Hidden patterns match case-insensitive substrings. |

These JSON POST endpoints accept the existing `valid_at` or `valid_at_utc_us` and `known_seq` or `known_at` selectors. The response root includes the pinned ledger watermark.

| Route | Arguments and response |
| --- | --- |
| `/api/workbench/river` | Optional `topic_key`, `limit`, `offset`, `include_system` and `date_offset_minutes`. Returns `upcoming`, days in descending date order and `next_offset`. Ledger dates use UTC by default. `include_system` puts system records in the regular memory list. |
| `/api/workbench/people_stories` | Optional `person_name`, `query`, `limit` and `offset`. Returns the people directory or a single person's interaction counts, timeline and commitments. |
| `/api/workbench/wiki` | Optional `topic_key` and `include_retired` (default `false`). Returns the catalog or topic details with recent decisions and memories, open commitments and conflicts. |
| `/api/workbench/places` | Optional `place_id`. Returns the overlay's places and, for a selected place, its ledger memories. The lookup uses ledger relations, scope and subject, as well as title and body matches for the place ID, name, `aliases` and `match_terms`. |
| `/api/workbench/unified_search` | `query` and optional `limit`. Returns people, topics, memories and verified record hits. A missing or incompatible projection uses a bounded canonical scan. `evidence_status` reports when the scan reaches its byte limit. |

`POST /api/evidence` preserves `excerpt` and its exact byte offsets. Optional `context_bytes` defaults to 400 per side and is capped at 4096 per side. Use `context_before`, `context_match` and `context_after` to render the excerpt in context. The response also supplies `source_label`, `revision_id` and `topic_keys`.

`export --scope full` includes the full transaction prefix and available blob preimages. Shredded payloads are represented by their authenticated commitments and receipts. For a topic-only handoff, seal the topic first. `topic.json` contains a `topic_key` and optional `decision_keys`. An empty coverage policy is `{"scopes":{}}`.

```sh
boatmem seal-topic --db ledger.db --topic topic.json --policy coverage.json --valid-at 2026-01-01T00:00:00Z
boatmem export --db ledger.db --scope topic --topic topic.json --out topic-bundle
boatmem verify --bundle topic-bundle --checkpoint "$SEAL_CHECKPOINT"
```

Use the returned seal checkpoint in `store_id:seq:root` form. `--seal-seq` selects a specific seal. A parent checkpoint yields `scope_checkpoint_required`. Mixed-source export requires `--allow-slice-disclosure` at sealing time. The verifier checks the file inventory and digests and recompiles from disclosed inputs offline.

See [docs/README.md](docs/README.md) for the complete architecture guide and [RFC-0001](docs/RFC-0001-core-protocol.md) through [RFC-0009](docs/RFC-0009-v3-closed-loop-primitives-and-cortex.md) for detailed protocol contracts.

## Erasable payloads and database audits

```sh
boatmem import --db ledger.db --file sample.txt --object-id synthetic-note --erasable
boatmem forget --db ledger.db --mode hard-forget --target-kind source_revision \
  --target-key "$REVISION_ID" --reason 'Owner-requested erasure' --authority owner
boatmem index sync --db ledger.db --index search.db
boatmem verify-db --db ledger.db
```

Erasable import commits the content digest, key ID, and ciphertext digest. ChaCha20-Poly1305 protects the stored body. Hard forget commits a rule and receipt, clears the key and ciphertext, and records transitive derivation invalidations. An occurrence selector erases its underlying encrypted blob and any revisions sharing that blob. A fingerprint can select a stored blob digest or an explicit occurrence quote digest. Hard-forget barriers apply even at historical watermarks. Previously imported plaintext is immutable and can be hidden through the read APIs. Use `--erasable` at intake when later key destruction is required.

`verify-db` replays the chain and compares Ledger Schema v5 checkpoints, materialized tables, and destroyed keys with the canonical transactions. An external checkpoint for `verify --db` can independently anchor the result. Hard forget truncates the WAL after committing. An active reader can delay truncation and the CLI reports the committed receipt if that occurs. Filesystem snapshots, backups, previously exported bundles, or embedding-service copies may still hold earlier data. Restore procedures must honor forget receipts before serving a restored ledger.

See [RFC-0006](docs/RFC-0006-v2-memory-os-and-p1-hotpath.md) for Ledger Schema v5 contracts and [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md) for historical format guarantees.

## Known Limits & Roadmap (`v0.1.5` → `v0.2.0`)

`v0.1.0` ships the verified 0-LLM deterministic core, bitemporal ledger, hard-forget erasure, and pure-retrieval baseline. Known gaps we are explicitly addressing next:

- **Known `v0.1.0` limits**:
  - Unconditional 32-candidate reranking (`native_fused_rerank32`) adds ~2.6s latency vs. `94 ms` for `facts_hybrid` without rerank;
  - Very long single-document / large-event corpora (`MAB` `detective_qa` / `eventqa_full`) exhibit high retrieval tail latency;
  - LoCoMo turn-level recall (`dia_fused All@10 = 57.75%`) and `LME-S` multi-session packet packing leave measurable headroom between pure retrieval and end-to-end QA;
  - Smaller-Reader controlled runs (`gpt-4.1-mini` / `gpt-5-mini`), `LongMemEval-M`, and `BEAM 1M/10M` stress tests are scheduled next.
- **`v0.1.5` (Retrieval Efficiency, Paging & Lightweight Tiers)**:
  - Confidence-gated reranking (Fast Track `<80 ms` p50 on unambiguous queries, narrow rerank only on ambiguous/multi-session slices);
  - `exclude_sessions` zero-duplicate pagination in `compile_evidence_packet` and turn-level focusing;
  - Lightweight deterministic entity/co-occurrence graph (`PPR`) inside disposable `cortex.db` + large-corpus tail-latency elimination;
  - Published Tier 0 (pure CPU) / Tier 1 (local Ollama) / smaller-Reader reference tables.
- **`v0.2.0` (Optional Isolated Reflection & Native Multimodal Witnesses)**:
  - Optional OpenAI-compatible async reflection track (`RFC-0008`, capability-isolated `--profile reflection-worker`) for long-book summarization and `case → skill` evolution with `rejection_signature` & hard-forget cascade;
  - Native multimodal verbatim witnesses (audio `ms` spans, PDF `bbox`, image embeddings, encrypted asset vault, and two-hop MCP delivery).
