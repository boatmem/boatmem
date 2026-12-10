CREATE TABLE cortex_meta (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    store_id TEXT NOT NULL,
    ledger_root TEXT NOT NULL,
    compiled_through_seq INTEGER NOT NULL,
    forget_watermark INTEGER NOT NULL,
    ruleset_version TEXT NOT NULL,
    schema_version INTEGER NOT NULL,
    tree_root_hash TEXT NOT NULL,
    allow_local_erasable INTEGER NOT NULL CHECK(allow_local_erasable IN (0,1)),
    episode_size INTEGER NOT NULL CHECK(episode_size BETWEEN 4 AND 64),
    external_allow_namespaces TEXT NOT NULL,
    model_version TEXT NOT NULL,
    prompt_sha256 TEXT NOT NULL,
    external INTEGER NOT NULL CHECK(external IN (0,1))
);
CREATE TABLE cortex_nodes (
    node_id TEXT PRIMARY KEY,
    layer TEXT NOT NULL,
    kind TEXT NOT NULL,
    scope TEXT NOT NULL,
    target_key TEXT NOT NULL,
    level TEXT NOT NULL,
    bucket_key TEXT NOT NULL,
    basis_max_seq INTEGER NOT NULL,
    valid_from_utc_us INTEGER,
    valid_to_utc_us INTEGER,
    epistemic_level TEXT NOT NULL,
    payload_json BLOB NOT NULL,
    encryption_mode TEXT NOT NULL DEFAULT 'plaintext',
    key_id TEXT,
    model_version TEXT NOT NULL,
    prompt_sha256 TEXT NOT NULL,
    node_hash TEXT NOT NULL,
    status TEXT NOT NULL
);
CREATE INDEX cortex_lookup ON cortex_nodes(scope,target_key,level,bucket_key);
CREATE TABLE cortex_read_inputs (
    node_id TEXT NOT NULL REFERENCES cortex_nodes ON DELETE CASCADE,
    input_kind TEXT NOT NULL,
    input_id TEXT NOT NULL,
    input_seq INTEGER NOT NULL,
    source_family_hash TEXT NOT NULL,
    PRIMARY KEY(node_id,input_kind,input_id)
) WITHOUT ROWID;
CREATE INDEX cortex_reverse ON cortex_read_inputs(input_kind,input_id);
CREATE TABLE cortex_minimal_support (
    node_id TEXT NOT NULL REFERENCES cortex_nodes ON DELETE CASCADE,
    occurrence_id TEXT NOT NULL,
    start_byte INTEGER NOT NULL,
    end_byte INTEGER NOT NULL,
    quote_sha256 TEXT NOT NULL,
    role TEXT NOT NULL,
    PRIMARY KEY(node_id,occurrence_id,role)
) WITHOUT ROWID;
-- Per-turn compiler state contains coordinates only. Episode text is hydrated from verified L2 spans.
CREATE TABLE cortex_members (
    occurrence_id TEXT PRIMARY KEY,
    revision_id TEXT NOT NULL,
    start_byte INTEGER NOT NULL,
    end_byte INTEGER NOT NULL,
    revision_seq INTEGER NOT NULL,
    source_id TEXT NOT NULL,
    source_seq INTEGER NOT NULL,
    family TEXT NOT NULL,
    seq INTEGER NOT NULL,
    observed INTEGER,
    leaf TEXT NOT NULL,
    week TEXT NOT NULL,
    month TEXT NOT NULL,
    scope TEXT NOT NULL,
    topic TEXT NOT NULL
);
CREATE INDEX cortex_member_revision ON cortex_members(revision_id,start_byte,end_byte);
-- B1 selectors can name a substring anchor rather than the turn digest.
CREATE TABLE cortex_anchor_inputs (
    fingerprint TEXT NOT NULL,
    occurrence_id TEXT NOT NULL REFERENCES cortex_members ON DELETE CASCADE,
    PRIMARY KEY(fingerprint,occurrence_id)
) WITHOUT ROWID;
CREATE INDEX cortex_anchor_occurrence ON cortex_anchor_inputs(occurrence_id);
CREATE INDEX cortex_member_leaf ON cortex_members(leaf,observed,seq,occurrence_id);
CREATE INDEX cortex_member_week ON cortex_members(week);
CREATE INDEX cortex_member_month ON cortex_members(month);
CREATE TABLE cortex_children (
    child TEXT PRIMARY KEY,
    parent TEXT NOT NULL
);
CREATE INDEX cortex_parent ON cortex_children(parent);
-- Only hashed branch IDs survive an interrupted external rebuild.
CREATE TABLE cortex_pending (
    node_id TEXT PRIMARY KEY,
    level INTEGER NOT NULL CHECK(level BETWEEN 1 AND 3),
    old_episodes INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
-- Sparse radix tree over month node IDs. Updating one month never hashes unrelated months again.
CREATE TABLE cortex_hashes (
    prefix TEXT PRIMARY KEY,
    digest TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX cortex_prefix_depth ON cortex_hashes(length(prefix),prefix);

CREATE TABLE cortex_bindings (
    occurrence_id TEXT NOT NULL REFERENCES cortex_members ON DELETE CASCADE,
    binding_id TEXT PRIMARY KEY, entity_id TEXT NOT NULL, role TEXT NOT NULL, seq INTEGER NOT NULL
);
CREATE INDEX cortex_binding_member ON cortex_bindings(occurrence_id,entity_id);
CREATE TABLE cortex_binding_support (
    occurrence_id TEXT NOT NULL REFERENCES cortex_members ON DELETE CASCADE,
    kind TEXT NOT NULL,id TEXT NOT NULL,seq INTEGER NOT NULL,family TEXT NOT NULL,
    PRIMARY KEY(occurrence_id,kind,id)
) WITHOUT ROWID;
CREATE TABLE cortex_edges (
    node_id TEXT PRIMARY KEY REFERENCES cortex_nodes ON DELETE CASCADE,
    src_kind TEXT NOT NULL, src_id TEXT NOT NULL, relation TEXT NOT NULL,
    dst_kind TEXT NOT NULL, dst_id TEXT NOT NULL, weight REAL NOT NULL,
    UNIQUE(src_kind,src_id,relation,dst_kind,dst_id)
);
CREATE INDEX cortex_forward ON cortex_edges(src_kind,src_id);
CREATE INDEX cortex_reverse_edge ON cortex_edges(dst_kind,dst_id);
CREATE VIEW cortex_member_inputs AS
SELECT occurrence_id,leaf,week,month,'occurrence' AS kind,occurrence_id AS id,seq,family FROM cortex_members
UNION ALL SELECT occurrence_id,leaf,week,month,'source_revision',revision_id,revision_seq,family FROM cortex_members
UNION ALL SELECT occurrence_id,leaf,week,month,'source',source_id,source_seq,family FROM cortex_members
UNION ALL SELECT occurrence_id,leaf,week,month,'binding',b.binding_id,b.seq,m.family FROM cortex_members m JOIN cortex_bindings b USING(occurrence_id)
UNION ALL SELECT occurrence_id,leaf,week,month,b.kind,b.id,b.seq,b.family FROM cortex_members m JOIN cortex_binding_support b USING(occurrence_id);

CREATE INDEX cortex_topic_order ON cortex_members(scope,topic,(observed IS NOT NULL),coalesce(observed,0),seq,occurrence_id);
CREATE INDEX cortex_entity_members ON cortex_bindings(entity_id,occurrence_id);
CREATE INDEX cortex_support_dependents ON cortex_binding_support(kind,id,occurrence_id);
CREATE TABLE cortex_pending_edges (occurrence_id TEXT PRIMARY KEY);
CREATE TABLE cortex_refresh (occurrence_id TEXT PRIMARY KEY);
