# BoatMem (`boatmem`) Engineering Rules

1. **Single ACID Source of Truth**: SQLite is the canonical ledger for sources, revisions, anchors, events, rulings, and retractions. Every search index (FTS5 / vector) and compiled Markdown dossier is a strictly disposable, rebuildable projection.
2. **Evidence-First Invariant**: No decision, ruling, or compiled claim may point to an unverified anchor. Anchor verification checks byte/char range and SHA-256 against the immutable source revision.
3. **Never Auto-Rule**: LLMs and external agents may only propose candidates or flag suspected conflicts. Only explicit source authority or an explicit human ruling event changes decision state.
4. **Public-Private Isolation**: This repository is the AGPL-3.0 dual-licensed core (`LICENSE` + `COMMERCIAL.md`). Never commit personal credentials, private chat exports, business records, or owner-specific connector logic here. All public test fixtures must be synthetic.
5. **Determinism & Offline Verification**: Given the same canonical event watermark (`snapshot_seq`) and `ruleset_version`, compilation must produce byte-identical manifests and pass `boatmem verify` offline on a clean machine.
6. **Quality Gates**: Every change must pass `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test --workspace`.
