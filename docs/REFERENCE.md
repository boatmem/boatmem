# BoatMem CLI, MCP, Web Workbench & Audit Reference

This reference covers advanced CLI workflows, Unix pipe ingestion, embedding configuration, capability-isolated MCP profiles, the local read-only Web workbench, topic-scoped export bundles, and cryptographic hard-forget erasure.

For a quick introduction and benchmark overview, see the root [README.md](../README.md) ([简体中文](../README.zh-CN.md)).

---

## 1. Unix Pipe Ingestion (`--stdin --jsonl`) & Ecosystem Bridges

Any script can pipe newline-delimited JSON objects (`{id, source, occurred_at, body, title?, speaker?, topics?}`) directly into the ledger with deterministic SHA-256 byte anchors:

```sh
python3 examples/ingest_screenpipe.py --limit 500 \
  | boatmem import-records --db ~/.boatmem/ledger.db --stdin --jsonl

python3 examples/ingest_git_log.py --repo . --limit 200 \
  | boatmem import-records --db ~/.boatmem/ledger.db --stdin --jsonl
```

---

## 2. Manual CLI & Record-Level Retrieval

Assign an upstream object ID that remains stable when a file moves. Text import preserves original UTF-8 bytes. Source imports carry evidence; an authoritative event requires explicit source authority or human review.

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

New stores initialize on **Ledger Schema v5** (historical `v1`–`v4` stores remain readable without modifying the ledger; see [COMPATIBILITY.md](COMPATIBILITY.md)). `index sync` updates compatible projections from the ledger outbox, exits early at the current watermark, and recreates an incompatible projection atomically. Use `--full` to force a rebuild. Record search is the default in the CLI, MCP, and Web workbench (`--query-mode natural|terms|literal`, `--unit revision` for legacy revision search).

```sh
boatmem import-records --db ledger.db --file occurrences.json
boatmem index sync --db ledger.db --index search.db
boatmem search --db ledger.db --index search.db --topic inventory --query '请问起订量是多少？'
boatmem compile-evidence --db ledger.db --index search.db --query '请问起订量是多少？' --mode deep
```

---

## 3. Hybrid Embeddings, Reranking & Aliases

For semantic recall, set `BOATMEM_EMBED_URL` to an OpenAI-compatible service you are authorized to send text to and set `BOATMEM_EMBED_MODEL` to its model. Base URLs, `/v1` base URLs, and full `/v1/embeddings` endpoints are supported.

- **CLI flags**: `--embed-url`, `--embed-model`, `--embed-api-key-env`, `--embed-batch-size` (default `32`), `--embed-timeout-ms` (default `5000`), `--embed-dimension`, `--deployment-epoch`.
- **Routing**: Record search defaults to `--route auto` when embeddings are configured (runs BM25 first and calls embeddings when lexical evidence is weak). `--route lexical` forces local lexical search; `--route hybrid` fuses both branches anchored by lexical evidence. `score_breakdown` reports BM25, lexical coverage, ranks, cosine similarity, and the selected route.
- **Aliases**: `--aliases-file` (or `BOATMEM_ALIASES_FILE`) works with `search`, `serve --stdio`, and `serve-web` (for example, `{"lidar": ["laser ranging"]}`). MCP and `/api/search` also accept per-request aliases.
- **Disposable projection**: The canonical ledger and offline compiler are completely independent of `search.db` and `cortex.db`.

---

## 4. Entity Timelines, Review Loop & MCP Profiles

Import identity assertions with `import-entities --db ledger.db --file entities.json`:

```sh
boatmem entities --db ledger.db --query Observer
boatmem timeline --db ledger.db --entity-id entity-1 --role speaker --include-pending
boatmem review preview --db ledger.db --candidate-id candidate-1
```

MCP supports capability-isolated profiles via `--profile legacy|agent|reflection-worker`:

- `--profile legacy` (default): exposes 5 staging-only tools.
- `--profile agent`: exposes 10 read and closed-loop tools (`get_context`, `search`, `get_memory`, `get_evidence`, `get_state`, `compile_topic`, `compile_evidence_packet`, `read_window`, `list_sessions`, and optional `cortex_tree` with `--cortex`).
- `--profile reflection-worker`: isolated background worker profile for `RFC-0008` observations.

Staged proposals require an explicit `epistemic_level` on every event. `review preview` returns replayed state on both sides, original excerpts, and CAS tokens (`--expected-head-seq`, payload digest, target head) for `review approve` / `review reject`. See [RFC-0005](RFC-0005-m4-entity-timelines-and-review-loop.md).

---

## 5. Bitemporal Views, Coverage Policies & Topic-Scoped Export

Use `state`, `compile`, or `export` with `--valid-at` and optional `--known-seq` or `--known-at` to reproduce any historical view. `compile` and `export` accept `--coverage-policy` JSON (`{"scopes":{}}` for empty policy) alongside `boatmem coverage import --db ledger.db --file coverage.json`.

`export --scope full` includes the full transaction prefix and available blob preimages (shredded payloads carry authenticated commitments and receipts). For a topic-only handoff, seal the topic first:

```sh
boatmem seal-topic --db ledger.db --topic topic.json --policy coverage.json --valid-at 2026-01-01T00:00:00Z
boatmem export --db ledger.db --scope topic --topic topic.json --out topic-bundle
boatmem verify --bundle topic-bundle --checkpoint "$SEAL_CHECKPOINT"
```

Use the returned seal checkpoint in `store_id:seq:root` form (`--seal-seq` selects a specific seal; a parent checkpoint yields `scope_checkpoint_required`). Mixed-source export requires `--allow-slice-disclosure` at sealing time.

---

## 6. Local Read-Only Web Workbench

```sh
boatmem web --db ledger.db --read-only --lang zh-CN --overlay-dir ./overlays
```

The listener binds strictly to IPv4 loopback (`127.0.0.1:8787` by default), validates `Host` (`127.0.0.1`, `localhost`, `[::1]`) and same-origin `Origin` on JSON `POST` requests, and disables all mutations under `--read-only`. Maps draw a local coordinate grid by default (`--allow-online-tiles` opts into external tile fetches).

### Optional `--overlay-dir` Files

Each file is read on demand, cached by mtime/size (32 MiB cap), and omitted automatically on historical watermarks (`overlay_status: "omitted_historical_snapshot"`). After hard forget or audit retraction, overlay rows are shown only when every memory in `basis_memory_ids` remains disclosable.

| Overlay file | Collection and contents |
| --- | --- |
| `topic_catalog.json` | `topics` with `topic_key`, localized `title`, status, date, summary, highlights, people, and optional Markdown |
| `daily_journal.json` | `days` with dates, summaries, and optional wake/sleep, route, segment, and raw message data |
| `upcoming_items.json` | `items` with IDs, dates, kinds, titles, and optional times, people, and topic keys |
| `places_index.json` | `places` with `place_id`, name, and optional coordinates, counts, summaries, and highlights |
| `person_profiles.json` | Optional `profiles`, `owner_names`, and `hidden_patterns` |

### JSON POST Endpoints

All endpoints accept `valid_at` / `valid_at_utc_us` and `known_seq` / `known_at` selectors and return the pinned ledger watermark:

| Route | Purpose |
| --- | --- |
| `/api/workbench/river` | Chronological stream with `upcoming`, days in descending order, `topic_key`, `limit`, `offset`, `include_system`, `date_offset_minutes` |
| `/api/workbench/people_stories` | People directory or single-person interaction counts, timeline, and commitments |
| `/api/workbench/wiki` | Topic catalog or single-topic decisions, memories, open commitments, and conflicts |
| `/api/workbench/places` | Overlay places and ledger memories matching relations, title, body, `aliases`, or `match_terms` |
| `/api/workbench/unified_search` | People, topics, memories, and verified record hits (with bounded canonical fallback) |
| `/api/evidence` | Exact byte-offset `excerpt` with `context_before`, `context_match`, `context_after` (400B default, 4096B max per side) |

---

## 7. Erasable Payloads & Database Audits

```sh
boatmem import --db ledger.db --file sample.txt --object-id synthetic-note --erasable
boatmem forget --db ledger.db --mode hard-forget --target-kind source_revision \
  --target-key "$REVISION_ID" --reason 'Owner-requested erasure' --authority owner
boatmem index sync --db ledger.db --index search.db
boatmem verify-db --db ledger.db
```

Erasable imports encrypt stored bodies with **ChaCha20-Poly1305** and commit content, key ID, and ciphertext digests. Hard forget commits a rule and receipt, destroys the key and ciphertext, records transitive derivation invalidations, and enforces erasure barriers even at historical watermarks.

`verify-db` replays the canonical transaction chain and checks `Ledger Schema v5` checkpoints, materialized tables, and destroyed keys. Restore procedures must honor forget receipts before serving a restored backup. See [RFC-0006](RFC-0006-v2-memory-os-and-p1-hotpath.md) and [COMPATIBILITY.md](COMPATIBILITY.md).
