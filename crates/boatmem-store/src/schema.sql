CREATE TABLE IF NOT EXISTS store_meta (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), store_id TEXT NOT NULL,
    schema_version INTEGER NOT NULL, created_utc_us INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS transactions (
    tx_seq INTEGER PRIMARY KEY CHECK(tx_seq >= 1), wall_utc_us INTEGER NOT NULL,
    recorded_utc_us INTEGER NOT NULL, prev_root TEXT NOT NULL, tx_root TEXT NOT NULL,
    rows_json BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS transactions_recorded ON transactions(recorded_utc_us, tx_seq);
CREATE TABLE IF NOT EXISTS sources (
    source_id TEXT PRIMARY KEY, namespace TEXT NOT NULL, upstream_object_id TEXT NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions, UNIQUE(namespace, upstream_object_id)
);
CREATE TABLE IF NOT EXISTS blobs (
    sha256 TEXT PRIMARY KEY, byte_len INTEGER NOT NULL, bytes BLOB NOT NULL CHECK(length(bytes)=byte_len),
    created_seq INTEGER NOT NULL REFERENCES transactions
);
CREATE TABLE IF NOT EXISTS source_revisions (
    revision_id TEXT PRIMARY KEY, source_id TEXT NOT NULL REFERENCES sources, upstream_version TEXT,
    blob_sha256 TEXT NOT NULL REFERENCES blobs, media_type TEXT NOT NULL,
    parent_revision_id TEXT REFERENCES source_revisions, created_seq INTEGER NOT NULL REFERENCES transactions,
    UNIQUE(source_id, upstream_version)
);
CREATE UNIQUE INDEX IF NOT EXISTS unversioned_revisions ON source_revisions(source_id, blob_sha256) WHERE upstream_version IS NULL;
CREATE TABLE IF NOT EXISTS anchors (
    anchor_id TEXT PRIMARY KEY, revision_id TEXT NOT NULL REFERENCES source_revisions,
    start_byte INTEGER NOT NULL CHECK(start_byte>=0), end_byte INTEGER NOT NULL CHECK(end_byte>start_byte),
    quote_sha256 TEXT NOT NULL, created_seq INTEGER NOT NULL REFERENCES transactions
);
CREATE TABLE IF NOT EXISTS decisions (
    decision_key TEXT PRIMARY KEY, title TEXT NOT NULL, topic_key TEXT NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions
);
CREATE TABLE IF NOT EXISTS claims (
    claim_id TEXT PRIMARY KEY, decision_key TEXT NOT NULL REFERENCES decisions,
    generation INTEGER NOT NULL CHECK(generation >= 1), facet TEXT NOT NULL, subject_key TEXT NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions
);
CREATE TABLE IF NOT EXISTS events (
    event_id TEXT PRIMARY KEY, tx_seq INTEGER NOT NULL REFERENCES transactions, ordinal INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('proposal','decision','execution','conflict','ruling','retraction')),
    decision_key TEXT NOT NULL REFERENCES decisions, generation INTEGER NOT NULL CHECK(generation>=1),
    claim_id TEXT REFERENCES claims, effective_utc_us INTEGER NOT NULL, payload_json BLOB NOT NULL,
    epistemic_level TEXT NOT NULL CHECK(epistemic_level IN ('hearsay','attributed','formal_evidence')),
    actor TEXT, UNIQUE(tx_seq, ordinal)
);
CREATE TABLE IF NOT EXISTS event_evidence (
    event_id TEXT NOT NULL REFERENCES events, anchor_id TEXT NOT NULL REFERENCES anchors,
    role TEXT NOT NULL, tx_seq INTEGER NOT NULL REFERENCES transactions, PRIMARY KEY(event_id, anchor_id, role)
);
CREATE TABLE IF NOT EXISTS event_links (
    event_id TEXT NOT NULL REFERENCES events, relation TEXT NOT NULL, target_id TEXT NOT NULL REFERENCES events,
    tx_seq INTEGER NOT NULL REFERENCES transactions, PRIMARY KEY(event_id, relation, target_id)
);
CREATE TABLE IF NOT EXISTS ingest_receipts (
    producer_namespace TEXT NOT NULL, idempotency_key TEXT NOT NULL, request_sha256 TEXT NOT NULL,
    result_json BLOB NOT NULL, tx_seq INTEGER NOT NULL REFERENCES transactions,
    PRIMARY KEY(producer_namespace, idempotency_key)
);
CREATE TABLE IF NOT EXISTS candidates (
    candidate_id TEXT PRIMARY KEY, producer_namespace TEXT NOT NULL, idempotency_key TEXT NOT NULL,
    target_decision_key TEXT, payload_json BLOB NOT NULL, payload_sha256 TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','approved','rejected')),
    created_seq INTEGER NOT NULL REFERENCES transactions, UNIQUE(producer_namespace,idempotency_key)
);
CREATE TABLE IF NOT EXISTS reviews (
    review_id TEXT PRIMARY KEY, candidate_id TEXT NOT NULL UNIQUE REFERENCES candidates,
    reviewer TEXT NOT NULL, action TEXT NOT NULL CHECK(action IN ('approve','reject')),
    reviewed_payload_sha256 TEXT NOT NULL, expected_target_head TEXT, note TEXT NOT NULL,
    resulting_tx_seq INTEGER REFERENCES transactions, created_seq INTEGER NOT NULL REFERENCES transactions
);
CREATE TABLE IF NOT EXISTS coverage_records (
    coverage_id TEXT PRIMARY KEY, topic_key TEXT NOT NULL, source_scope TEXT NOT NULL,
    expected_from_utc_us INTEGER NOT NULL, expected_to_utc_us INTEGER NOT NULL,
    covered_through_utc_us INTEGER, status TEXT NOT NULL, receipt_json BLOB NOT NULL,
    tx_seq INTEGER NOT NULL REFERENCES transactions
);
CREATE TABLE IF NOT EXISTS revision_quarantine (
    source_id TEXT NOT NULL, upstream_version TEXT NOT NULL, blob_sha256 TEXT NOT NULL,
    bytes BLOB NOT NULL, detected_utc_us INTEGER NOT NULL,
    PRIMARY KEY(source_id, upstream_version, blob_sha256)
);
CREATE TABLE IF NOT EXISTS record_occurrences (
    occurrence_id TEXT PRIMARY KEY, revision_id TEXT NOT NULL REFERENCES source_revisions,
    record_id TEXT NOT NULL, occurrence_json BLOB NOT NULL, created_seq INTEGER NOT NULL REFERENCES transactions
);
CREATE TABLE IF NOT EXISTS scope_seals (
    seal_seq INTEGER PRIMARY KEY REFERENCES transactions, topic_key TEXT NOT NULL, seal_json BLOB NOT NULL
);
-- Local preimages for read-only export by checkpoint. The authoritative seal commits both hashes.
CREATE TABLE IF NOT EXISTS seal_parameters (
    seal_seq INTEGER PRIMARY KEY REFERENCES scope_seals, topic_spec BLOB NOT NULL, policy BLOB NOT NULL
);

CREATE TABLE entities (entity_id TEXT PRIMARY KEY, payload BLOB NOT NULL, created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq));
CREATE INDEX entities_created_seq ON entities(created_seq);
CREATE TABLE entity_aliases (alias_id TEXT PRIMARY KEY, entity_id TEXT NOT NULL REFERENCES entities, payload BLOB NOT NULL, created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq));
CREATE INDEX entity_aliases_entity_id ON entity_aliases(entity_id);
CREATE INDEX entity_aliases_created_seq ON entity_aliases(created_seq);
CREATE TABLE occurrence_entities (binding_id TEXT PRIMARY KEY, occurrence_id TEXT NOT NULL REFERENCES record_occurrences, entity_id TEXT NOT NULL REFERENCES entities, payload BLOB NOT NULL, created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq));
CREATE INDEX occurrence_entities_occurrence_id ON occurrence_entities(occurrence_id);
CREATE INDEX occurrence_entities_entity_id ON occurrence_entities(entity_id);
CREATE INDEX occurrence_entities_created_seq ON occurrence_entities(created_seq);
CREATE TABLE entity_retractions (retraction_id TEXT PRIMARY KEY, payload BLOB NOT NULL, created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq));
CREATE INDEX entity_retractions_created_seq ON entity_retractions(created_seq);
CREATE TABLE candidate_snoozes (snooze_id TEXT PRIMARY KEY, candidate_id TEXT NOT NULL REFERENCES candidates, payload BLOB NOT NULL, created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq));
CREATE INDEX candidate_snoozes_candidate_id ON candidate_snoozes(candidate_id);
CREATE INDEX candidate_snoozes_created_seq ON candidate_snoozes(created_seq);
