-- Trusted materialized checkpoints binding canonical head to state integrity
CREATE TABLE IF NOT EXISTS store_checkpoints (
    tx_seq INTEGER PRIMARY KEY REFERENCES transactions(tx_seq),
    tx_root TEXT NOT NULL,
    state_digest TEXT NOT NULL,
    created_utc_us INTEGER NOT NULL
);

-- Transactional outbox for O(delta) projection sync and downstream invalidation
CREATE TABLE IF NOT EXISTS projection_outbox (
    outbox_seq INTEGER PRIMARY KEY AUTOINCREMENT,
    tx_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    event_kind TEXT NOT NULL,   -- 'revision' | 'occurrence' | 'entity' | 'retraction' | 'memory_item' | 'observation' | 'forget'
    object_id TEXT NOT NULL,
    payload_json BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS projection_outbox_tx_seq ON projection_outbox(tx_seq, outbox_seq);

-- Cryptographic shredding key ring for erasable payloads (physically zeroable on hard_forget)
CREATE TABLE IF NOT EXISTS payload_keys (
    key_id TEXT PRIMARY KEY,
    algorithm TEXT NOT NULL CHECK(algorithm IN ('chacha20poly1305')),
    key_bytes BLOB,             -- NULL once destroyed
    status TEXT NOT NULL CHECK(status IN ('active', 'destroyed')),
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    destroyed_seq INTEGER REFERENCES transactions(tx_seq)
);

-- Encrypted erasable payloads: canonical transactions commit only (sha256, key_id, ciphertext_sha256)
CREATE TABLE IF NOT EXISTS erasable_payloads (
    sha256 TEXT PRIMARY KEY,
    key_id TEXT NOT NULL REFERENCES payload_keys(key_id),
    nonce BLOB NOT NULL CHECK(length(nonce) = 12),
    ciphertext BLOB,            -- NULL once physically erased
    ciphertext_sha256 TEXT NOT NULL,
    byte_len INTEGER NOT NULL CHECK(byte_len >= 0),
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    erased_seq INTEGER REFERENCES transactions(tx_seq)
);
CREATE INDEX IF NOT EXISTS erasable_payloads_key_id ON erasable_payloads(key_id);

CREATE TABLE IF NOT EXISTS memory_items (
    item_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK(kind IN ('fact', 'episode', 'preference', 'commitment', 'case', 'skill')),
    subject_key TEXT NOT NULL,
    scope TEXT NOT NULL,
    title TEXT NOT NULL,
    body_text TEXT,                     -- NULL when body_blob_sha256 points to erasable storage
    body_blob_sha256 TEXT,              -- optional reference into blobs / erasable_payloads
    epistemic_level TEXT NOT NULL CHECK(epistemic_level IN ('hearsay', 'attributed', 'formal_evidence')),
    date_precision TEXT NOT NULL CHECK(date_precision IN ('year', 'month', 'day', 'second', 'microsecond', 'unknown')),
    occurred_from_utc_us INTEGER,
    occurred_to_utc_us INTEGER,
    valid_from_utc_us INTEGER,
    valid_to_utc_us INTEGER,
    expires_utc_us INTEGER,
    author TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('active', 'superseded', 'expired', 'retracted', 'forgotten')),
    payload_json BLOB NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);
CREATE INDEX IF NOT EXISTS memory_items_subject_scope ON memory_items(subject_key, scope, created_seq);
CREATE INDEX IF NOT EXISTS memory_items_kind_status ON memory_items(kind, status, created_seq);

CREATE TABLE IF NOT EXISTS item_evidence (
    item_id TEXT NOT NULL REFERENCES memory_items(item_id),
    anchor_id TEXT REFERENCES anchors(anchor_id),
    occurrence_id TEXT REFERENCES record_occurrences(occurrence_id),
    role TEXT NOT NULL CHECK(role IN ('primary', 'supporting', 'counter', 'execution_receipt')),
    source_family_hash TEXT NOT NULL,   -- dedupes repeated forwards of the same underlying message/doc
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);

CREATE UNIQUE INDEX item_evidence_coordinates ON item_evidence(item_id,COALESCE(anchor_id,''),COALESCE(occurrence_id,''),role,source_family_hash);

CREATE TABLE IF NOT EXISTS commitments (
    item_id TEXT PRIMARY KEY REFERENCES memory_items(item_id),
    promisor_entity_id TEXT NOT NULL,   -- who promised
    promisee_entity_id TEXT NOT NULL,   -- to whom it was promised
    matter_key TEXT NOT NULL,
    condition_text TEXT,
    due_utc_us INTEGER,
    fulfillment_status TEXT NOT NULL CHECK(fulfillment_status IN ('proposed', 'committed', 'fulfilled', 'cancelled', 'contested')),
    status_anchor_id TEXT REFERENCES anchors(anchor_id),
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);
CREATE INDEX IF NOT EXISTS commitments_parties ON commitments(promisor_entity_id, promisee_entity_id, fulfillment_status);

CREATE TABLE IF NOT EXISTS memory_edges (
    edge_id TEXT PRIMARY KEY,
    from_id TEXT NOT NULL,              -- for EVOLVES: newer item pointing to older item
    to_id TEXT NOT NULL,
    edge_kind TEXT NOT NULL CHECK(edge_kind IN (
        'evolves_replaces', 'evolves_enriches', 'evolves_confirms', 'evolves_challenges',
        'owns', 'depends_on', 'applies_to', 'relates_to'
    )),
    scope TEXT NOT NULL,
    valid_from_utc_us INTEGER,
    valid_to_utc_us INTEGER,
    tx_from_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    tx_to_seq INTEGER REFERENCES transactions(tx_seq),
    authority_grade TEXT NOT NULL CHECK(authority_grade IN ('agent', 'owner', 'formal_evidence')),
    basis_anchor_id TEXT REFERENCES anchors(anchor_id),
    rationale TEXT NOT NULL,
    payload_json BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS memory_edges_from ON memory_edges(from_id, edge_kind);
CREATE INDEX IF NOT EXISTS memory_edges_to ON memory_edges(to_id, edge_kind);

CREATE TABLE IF NOT EXISTS observations (
    observation_id TEXT PRIMARY KEY,
    target_key TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('relationship', 'pattern', 'stage_narrative', 'risk_hypothesis', 'skill_candidate')),
    summary TEXT NOT NULL,
    counterexamples_json BLOB NOT NULL,
    independent_event_count INTEGER NOT NULL CHECK(independent_event_count >= 1),
    span_from_utc_us INTEGER,
    span_to_utc_us INTEGER,
    scope TEXT NOT NULL,
    model_version TEXT NOT NULL,
    ruleset_version TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('active', 'retracted', 'invalidated')),
    rejection_signature TEXT,           -- blocks re-generation under paraphrasing after user rejection
    payload_json BLOB NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);
CREATE INDEX IF NOT EXISTS observations_target_status ON observations(target_key, status);

-- Bidirectional lineage table: find all derived outputs affected by any retracted/forgotten input
CREATE TABLE IF NOT EXISTS derivation_inputs (
    derived_kind TEXT NOT NULL,         -- 'observation' | 'working_set' | 'dossier' | 'skill' | 'memory_item'
    derived_id TEXT NOT NULL,
    input_kind TEXT NOT NULL,           -- 'source_revision' | 'occurrence' | 'anchor' | 'memory_item' | 'observation'
    input_id TEXT NOT NULL,
    input_seq INTEGER NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    PRIMARY KEY(derived_kind, derived_id, input_kind, input_id)
);
CREATE INDEX IF NOT EXISTS derivation_inputs_reverse ON derivation_inputs(input_kind, input_id);

CREATE TABLE IF NOT EXISTS case_skills (
    item_id TEXT PRIMARY KEY REFERENCES memory_items(item_id),
    record_kind TEXT NOT NULL CHECK(record_kind IN ('case', 'skill')),
    preconditions_json BLOB NOT NULL,
    counterexamples_json BLOB NOT NULL,
    verification_receipt_json BLOB NOT NULL,
    source_case_ids_json BLOB NOT NULL,
    version INTEGER NOT NULL CHECK(version >= 1),
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);

CREATE TABLE IF NOT EXISTS forget_rules (
    forget_id TEXT PRIMARY KEY,
    mode TEXT NOT NULL CHECK(mode IN ('audit_retract', 'observation_reject', 'hard_forget')),
    target_kind TEXT NOT NULL CHECK(target_kind IN (
        'source_revision', 'occurrence', 'anchor', 'memory_item', 'observation', 'fingerprint', 'scope'
    )),
    target_key TEXT NOT NULL,
    fingerprint_sha256 TEXT,
    reason TEXT NOT NULL,
    authority TEXT NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    payload_json BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS forget_rules_target ON forget_rules(target_kind, target_key);
CREATE INDEX IF NOT EXISTS forget_rules_fingerprint ON forget_rules(fingerprint_sha256) WHERE fingerprint_sha256 IS NOT NULL;

CREATE TABLE IF NOT EXISTS forget_receipts (
    receipt_id TEXT PRIMARY KEY,
    forget_id TEXT NOT NULL REFERENCES forget_rules(forget_id),
    destroyed_key_ids_json BLOB NOT NULL,
    invalidated_derived_json BLOB NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);

CREATE UNIQUE INDEX payload_key_per_blob ON erasable_payloads(key_id);
CREATE INDEX revisions_blob ON source_revisions(blob_sha256);
CREATE INDEX revisions_source_seq ON source_revisions(source_id,created_seq DESC,revision_id DESC);
CREATE INDEX revisions_seq ON source_revisions(created_seq);
CREATE INDEX occurrences_revision_seq ON record_occurrences(revision_id,created_seq);
CREATE INDEX occurrences_created_seq ON record_occurrences(created_seq);
CREATE INDEX occurrences_record ON record_occurrences(record_id,created_seq);
CREATE INDEX occurrences_fingerprint ON record_occurrences(json_extract(occurrence_json,'$.quote_sha256'));
CREATE INDEX anchors_revision_span ON anchors(revision_id,start_byte,end_byte);
CREATE INDEX evidence_by_anchor ON event_evidence(anchor_id,tx_seq);
CREATE INDEX events_decision_seq ON events(decision_key,tx_seq);
CREATE INDEX events_authority_generation ON events(decision_key,generation DESC) WHERE epistemic_level <> 'hearsay';
CREATE INDEX events_retraction ON events(tx_seq) WHERE kind='retraction';
CREATE INDEX source_retractions ON events(json_extract(payload_json,'$.target.revision_id'),tx_seq) WHERE kind='retraction';
CREATE INDEX entity_retractions_alias ON entity_retractions(json_extract(payload,'$.target_kind.alias.alias_id'),created_seq);
CREATE INDEX entity_retractions_binding ON entity_retractions(json_extract(payload,'$.target_kind.binding.binding_id'),created_seq);
CREATE INDEX outbox_projection ON projection_outbox(event_kind,tx_seq);

CREATE TABLE materialized_epoch (singleton INTEGER PRIMARY KEY CHECK(singleton=1), epoch INTEGER NOT NULL);
INSERT INTO materialized_epoch VALUES(1,0);
CREATE TABLE checkpoint_deltas (
    tx_seq INTEGER PRIMARY KEY REFERENCES store_checkpoints,
    epoch INTEGER NOT NULL,
    delta_hash TEXT NOT NULL,
    counts_hash TEXT NOT NULL
);
CREATE TABLE materialized_counts (table_name TEXT PRIMARY KEY, row_count INTEGER NOT NULL CHECK(row_count>=0)) WITHOUT ROWID;
CREATE TABLE store_schema_digest (singleton INTEGER PRIMARY KEY CHECK(singleton=1), digest TEXT NOT NULL);

CREATE TRIGGER revision_blob_exists BEFORE INSERT ON source_revisions
WHEN NOT EXISTS (SELECT 1 FROM blobs WHERE sha256=NEW.blob_sha256)
 AND NOT EXISTS (SELECT 1 FROM erasable_payloads WHERE sha256=NEW.blob_sha256)
BEGIN SELECT RAISE(ABORT, 'revision blob does not exist'); END;

CREATE TRIGGER payload_keys_insert BEFORE INSERT ON payload_keys
WHEN NEW.status <> 'active' OR typeof(NEW.key_bytes) <> 'blob'
 OR length(NEW.key_bytes) <> 32 OR NEW.destroyed_seq IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'invalid active payload key'); END;
CREATE TRIGGER payload_keys_update BEFORE UPDATE ON payload_keys
WHEN OLD.status <> 'active' OR NEW.status <> 'destroyed'
 OR NEW.key_bytes IS NOT NULL OR NEW.destroyed_seq IS NULL OR NEW.destroyed_seq <= OLD.created_seq
 OR NEW.key_id IS NOT OLD.key_id OR NEW.algorithm IS NOT OLD.algorithm OR NEW.created_seq IS NOT OLD.created_seq
BEGIN SELECT RAISE(ABORT, 'invalid key destruction transition'); END;
CREATE TRIGGER payload_keys_delete BEFORE DELETE ON payload_keys
BEGIN SELECT RAISE(ABORT, 'payload key commitments are immutable'); END;

CREATE TRIGGER erasable_payloads_insert BEFORE INSERT ON erasable_payloads
WHEN typeof(NEW.ciphertext) <> 'blob' OR length(NEW.ciphertext) <> NEW.byte_len + 16
 OR NEW.erased_seq IS NOT NULL OR EXISTS (SELECT 1 FROM blobs WHERE sha256=NEW.sha256)
 OR NOT EXISTS (SELECT 1 FROM payload_keys WHERE key_id=NEW.key_id AND status='active' AND created_seq=NEW.created_seq)
BEGIN SELECT RAISE(ABORT, 'invalid erasable payload'); END;
CREATE TRIGGER erasable_payloads_update BEFORE UPDATE ON erasable_payloads
WHEN OLD.ciphertext IS NULL OR NEW.ciphertext IS NOT NULL
 OR NEW.erased_seq IS NULL OR NEW.erased_seq <= OLD.created_seq
 OR NEW.sha256 IS NOT OLD.sha256 OR NEW.key_id IS NOT OLD.key_id OR NEW.nonce IS NOT OLD.nonce
 OR NEW.ciphertext_sha256 IS NOT OLD.ciphertext_sha256 OR NEW.byte_len IS NOT OLD.byte_len
 OR NEW.created_seq IS NOT OLD.created_seq
 OR NOT EXISTS (SELECT 1 FROM payload_keys WHERE key_id=NEW.key_id AND destroyed_seq=NEW.erased_seq)
BEGIN SELECT RAISE(ABORT, 'invalid ciphertext erasure transition'); END;
CREATE TRIGGER erasable_payloads_delete BEFORE DELETE ON erasable_payloads
BEGIN SELECT RAISE(ABORT, 'payload commitments are immutable'); END;

CREATE TABLE candidate_revision_refs (
    revision_id TEXT NOT NULL,
    candidate_id TEXT NOT NULL REFERENCES candidates,
    PRIMARY KEY(revision_id,candidate_id)
) WITHOUT ROWID;
CREATE INDEX forget_receipts_seq ON forget_receipts(created_seq);
CREATE INDEX event_openings ON events(decision_key,generation,effective_utc_us)
    WHERE kind='decision' AND epistemic_level<>'hearsay' AND json_extract(payload_json,'$.terms.action')='reopen';

CREATE INDEX edge_retractions ON events(json_extract(payload_json,'$.target.anchor_id'),tx_seq) WHERE kind='retraction';
CREATE INDEX generation_retractions ON events(json_extract(payload_json,'$.target.decision_key'),tx_seq) WHERE kind='retraction';
CREATE TABLE derived_invalidations (
    derived_kind TEXT NOT NULL, derived_id TEXT NOT NULL,
    forget_id TEXT NOT NULL REFERENCES forget_rules,
    created_seq INTEGER NOT NULL REFERENCES transactions,
    PRIMARY KEY(derived_kind,derived_id,forget_id)
) WITHOUT ROWID;

CREATE INDEX outbox_forget_revision ON projection_outbox(object_id,tx_seq) WHERE event_kind='forget' AND json_type(payload_json,'$.revision_id')='text';
CREATE TRIGGER candidates_review_transition BEFORE UPDATE ON candidates
WHEN OLD.status <> 'pending'
 OR NEW.candidate_id IS NOT OLD.candidate_id OR NEW.producer_namespace IS NOT OLD.producer_namespace
 OR NEW.idempotency_key IS NOT OLD.idempotency_key OR NEW.target_decision_key IS NOT OLD.target_decision_key
 OR NEW.payload_json IS NOT OLD.payload_json OR NEW.payload_sha256 IS NOT OLD.payload_sha256
 OR NEW.created_seq IS NOT OLD.created_seq
 OR NOT EXISTS (SELECT 1 FROM reviews WHERE candidate_id=OLD.candidate_id
                 AND NEW.status=CASE action WHEN 'approve' THEN 'approved' ELSE 'rejected' END)
BEGIN SELECT RAISE(ABORT, 'invalid candidate review transition'); END;

CREATE INDEX forget_rules_created_seq ON forget_rules(created_seq) WHERE mode='hard_forget';
