use boatmem_search::{DEFAULT_CONTEXT_BYTES, DEFAULT_SCAN_BUDGET, EXCERPT_LIMIT};
use serde_json::{Map, Value, json};

use super::{McpProfile, is_write_tool};

pub(super) fn tools(
    version: u32,
    profile: McpProfile,
    read_only: bool,
    cortex: bool,
) -> Vec<Value> {
    [
        ("get_context", "Read working memory, open commitments, and isolated AI observations.", context()),
        ("search", "Find lexical and, when configured, semantic matches at a valid time and knowledge watermark.", search()),
        ("get_memory", "Inspect memory or observation lineage, or read filtered memory, commitment, observation, skill, and memoir views.", memory()),
        ("get_evidence", "Read a pinned occurrence, anchor, or revision byte range.", evidence()),
        ("get_state", "Replay one decision's authorization and evidenced execution.", reading(&[("decision_key", string())], &["decision_key"])),
        ("compile_topic", "Compile an evidence-backed dossier at the selected watermark.", reading(&[("topic_key", string())], &["topic_key"])),
        ("read_window", "Read complete neighboring turns in a visible session. max_bytes bounds the sum of verbatim text bytes.", read_window()),
        ("cortex_tree","Read derived segment pointers and the visible uncompiled tail.",reading(&[("scope",string()),("topic",string()),("level",json!({"enum":["episode_leaf","leaf_day","week","month"]})),("valid_from",date_bound()),("valid_to",date_bound()),("limit",bounded(1,200,32))],&[])),
        ("list_sessions", "Enumerate visible revisions by last visible observation time. Filters select sessions with a matching visible turn. Date bounds are inclusive.", list_sessions()),
        ("compile_evidence_packet", "Compile ranked hits, verified neighboring turns, and a three-valued evidence_status (supported, conflict, or unknown). budget_bytes bounds compact JSON including watermark and receipt (with omitted_conflicts when conflict cards exceed budget). Set ambient_budget_bytes to grant a separate allowance for ambient context.",compile_evidence_packet()),
        ("remember", "Commit working memory or update a commitment.", remember()),
        ("reject_observation", "Permanently reject an AI observation signature while retaining its evidence.", object(&[("observation_id", string()), ("reason", string()), ("authority", string()),("concept_deny",string())],&["observation_id","reason","authority"])),
        ("submit_candidate", "Stage source, event, evidence, link, or coverage rows for human review.", candidate(version)),
        ("record_observation", "Record a non-authoritative observation with canonical evidence lineage.", observe()),
    ].into_iter().filter(|(name, _, _)| profile.allows(name) && (*name != "cortex_tree" || cortex) && !(read_only && is_write_tool(name)))
    .map(|(name, description, schema)| json!({"name": name, "description": description, "inputSchema": schema}))
    .collect()
}

fn read_window() -> Value {
    reading(
        &[
            ("occurrence_id", string()),
            ("before_turns", bounded(0, 20, 2)),
            ("after_turns", bounded(0, 20, 2)),
            ("max_bytes", bounded(0, 262144, 32768)),
        ],
        &["occurrence_id"],
    )
}

fn list_sessions() -> Value {
    reading(
        &[
            ("namespace", string()),
            ("topic", string()),
            ("entity_id", string()),
            ("valid_from", date_bound()),
            ("valid_to", date_bound()),
            ("limit", bounded(1, 200, 50)),
            ("offset", unsigned_integer()),
        ],
        &[],
    )
}

fn compile_evidence_packet() -> Value {
    reading(
        &[
            ("query", string()),
            ("mode", json!({"enum":["fast","deep"],"default":"fast"})),
            (
                "operator",
                json!({
                    "enum": ["lookup", "enumerate", "state", "timeline", "chain", "summarize"],
                    "default": "lookup",
                    "description": "Evidence retrieval operator: lookup (specific fact), enumerate (cross-session breadth with radius 0), state (valid-time state & conflicts), timeline (chronological progression), chain (multi-hop entity bridge), summarize (period overview)."
                }),
            ),
            ("budget_bytes", bounded(1, 131072, 24000)),
            (
                "ambient_budget_bytes",
                json!({"type":"integer","minimum":0,"maximum":4000}),
            ),
            (
                "window_turns",
                json!({"type":"integer","minimum":0,"maximum":20,"description":"Maximum neighboring turn radius around each center (0 = centers only; use read_window for targeted expansion)."}),
            ),
            ("limit", json!({"type":"integer","minimum":1,"maximum":100})),
            ("scope", string()),
            ("topic", string()),
            ("require_evidence", json!({"type":"boolean"})),
            (
                "aliases",
                json!({"type":"object","additionalProperties":{"type":"array","items":{"type":"string"}}}),
            ),
        ],
        &["query"],
    )
}

fn bounded(min: usize, max: usize, default: usize) -> Value {
    json!({"type":"integer","minimum":min,"maximum":max,"default":default})
}
fn date_bound() -> Value {
    json!({"type":["integer","string"],"description":"UTC microseconds or RFC 3339 timestamp"})
}

fn object(properties: &[(&str, Value)], required: &[&str]) -> Value {
    let properties: Map<_, _> = properties
        .iter()
        .map(|(key, value)| ((*key).into(), value.clone()))
        .collect();
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

fn record(properties: &[(&str, Value)]) -> Value {
    let required: Vec<_> = properties.iter().map(|(key, _)| *key).collect();
    object(properties, &required)
}

fn reading(fields: &[(&str, Value)], required: &[&str]) -> Value {
    let mut fields = fields.to_vec();
    fields.extend([
        ("valid_at", json!({"type": "string", "format": "date-time", "description": "Valid time; supply at most one valid-time selector."})),
        ("valid_at_utc_us", signed_integer()),
        ("known_at", json!({"type": "string", "format": "date-time", "description": "Recorded-time cutoff; supply at most one knowledge selector."})),
        ("known_seq", unsigned_integer()),
    ]);
    let mut schema = object(&fields, required);
    schema["allOf"] = json!([
        {"not": {"required": ["valid_at", "valid_at_utc_us"]}},
        {"not": {"required": ["known_at", "known_seq"]}}
    ]);
    schema
}

fn evidence() -> Value {
    let mut schema = reading(
        &[
            ("anchor_id", string()),
            ("revision_id", string()),
            ("occurrence_id", string()),
            ("start_byte", unsigned_integer()),
            ("end_byte", unsigned_integer()),
        ],
        &[],
    );
    schema["oneOf"] = json!([{"required":["anchor_id"]},{"required":["revision_id"]},{"required":["occurrence_id"]}]);
    schema["properties"]["case_skill"]["description"] = json!(
        "Use abstract conditions and verification metadata. Omit private source quotations from all fields."
    );
    schema["dependentRequired"] =
        json!({"start_byte":["end_byte","revision_id"],"end_byte":["start_byte","revision_id"]});
    schema
}

fn search() -> Value {
    let mut schema = reading(
        &[
            (
                "unit",
                json!({"enum":["record","revision"],"default":"record"}),
            ),
            ("topic", string()),
            (
                "channel",
                json!({"enum":["facts","associations","fused"],"description":"Search facts, related memories and records, or both channels using reciprocal rank fusion."}),
            ),
            ("scope", string()),
            (
                "require_evidence",
                json!({"type":"boolean","default":false}),
            ),
            ("entity_id", string()),
            ("role", json!({"enum":["mentioned","speaker"]})),
            (
                "identity_grade",
                json!({"enum":["confirmed","source_reported","inferred"]}),
            ),
            ("entity_query", string()),
            ("list_entities_query", string()),
            (
                "kind",
                json!({"enum":["person","organization","project","other"]}),
            ),
            ("include_pending", json!({"type":"boolean"})),
            (
                "query_mode",
                json!({"enum":["natural","terms","literal"],"default":"natural"}),
            ),
            (
                "query",
                json!({"type": "string", "minLength": 1, "description": format!("One phrase or whitespace-separated terms; at most {EXCERPT_LIMIT} UTF-8 bytes.")}),
            ),
            (
                "mode",
                json!({"enum": ["current", "historical_evidence", "historical"], "default": "current"}),
            ),
            (
                "limit",
                json!({"type": "integer", "minimum": 1, "maximum": 100, "default": 20}),
            ),
            (
                "offset",
                json!({"type": "integer", "minimum": 0, "default": 0}),
            ),
            (
                "scan_budget",
                json!({"type": "integer", "minimum": 0, "default": DEFAULT_SCAN_BUDGET, "description": "Canonical fallback budget in bytes, capped at the default."}),
            ),
            (
                "require_all_terms",
                json!({"type": "boolean", "default": false, "description": "Require a lexical match for each term or one of its aliases."}),
            ),
            (
                "exact_phrase",
                json!({"type": "boolean", "default": false, "description": "Match the complete query as a contiguous phrase without alias expansion."}),
            ),
            (
                "context_bytes",
                json!({"type": "integer", "minimum": 0, "default": DEFAULT_CONTEXT_BYTES, "description": "Context bytes on each side of the primary hit, clipped to UTF-8 and visible evidence boundaries."}),
            ),
            (
                "aliases",
                map(array(json!({"type": "string", "minLength": 1}))),
            ),
        ],
        &[],
    );
    schema["oneOf"] = json!([{"required":["query"]},{"required":["entity_id"]},{"required":["entity_query"]},{"required":["list_entities_query"]}]);
    schema["dependentRequired"] = json!({"scope":["channel"],"channel":["query"]});
    if let Some(rules) = schema["allOf"].as_array_mut() {
        rules.push(json!({"if":{"required":["require_evidence"],"properties":{"require_evidence":{"const":true}}},"then":{"required":["channel"],"properties":{"channel":{"const":"facts"}}}}));
        rules.push(json!({"if":{"required":["channel"],"properties":{"channel":{"const":"fused"}}},"then":{"properties":{"mode":{"const":"current"}}}}));
        rules.push(json!({"if":{"required":["channel"],"properties":{"channel":{"const":"facts"}}},"then":{"properties":{"mode":{"const":"current"}}}}));
        rules.push(json!({"if":{"required":["channel"],"properties":{"channel":{"const":"associations"}}},"then":{"properties":{"mode":{"const":"current"},"route":{"enum":["auto","lexical","hybrid"]}}}}));
    }
    schema
}

fn occurrence_anchor() -> Value {
    let mut s = object(
        &[
            ("anchor_id", string()),
            ("occurrence_id", string()),
            ("start_byte", unsigned_integer()),
            ("end_byte", unsigned_integer()),
            ("quote_sha256", digest()),
            ("exact_quote", string()),
            ("occurrence_index", unsigned_integer()),
        ],
        &["anchor_id", "occurrence_id"],
    );
    s["oneOf"] = json!([{"required":["start_byte","end_byte","quote_sha256"],"not":{"anyOf":[{"required":["exact_quote"]},{"required":["occurrence_index"]}]}},{"required":["exact_quote"],"not":{"anyOf":[{"required":["start_byte"]},{"required":["end_byte"]}]}}]);
    s
}
fn candidate(version: u32) -> Value {
    let mut schema = object(
        &[
            ("producer_namespace", string()),
            ("idempotency_key", string()),
            ("target_decision_key", nullable(string())),
            ("rows", array(reference("row"))),
            ("occurrence_anchors", array(occurrence_anchor())),
            (
                "review_summary",
                record(&[
                    ("change_kind", string()),
                    ("before_anchor_ids", array(string())),
                    ("after_anchor_ids", array(string())),
                    ("gaps", array(string())),
                ]),
            ),
            (
                "blobs",
                map(array(
                    json!({"type": "integer", "minimum": 0, "maximum": 255}),
                )),
            ),
            (
                "quote_anchors",
                array(object(
                    &[
                        ("anchor_id", string()),
                        ("revision_id", string()),
                        ("occurrence_id", string()),
                        (
                            "exact_quote",
                            json!({"type": "string", "minLength": 1, "description": "Exact original UTF-8 text from an immutable ledger revision."}),
                        ),
                        (
                            "occurrence_index",
                            nullable(
                                json!({"type": "integer", "minimum": 0, "description": "Zero-based occurrence in byte order, required if the quote repeats."}),
                            ),
                        ),
                    ],
                    &["anchor_id", "exact_quote"],
                )),
            ),
        ],
        &["producer_namespace", "idempotency_key"],
    );
    schema["properties"]["quote_anchors"]["items"]["oneOf"] =
        json!([{"required":["revision_id"]},{"required":["occurrence_id"]}]);
    schema["anyOf"] = json!([
        {"required":["occurrence_anchors"],"properties":{"occurrence_anchors":{"minItems":1}}},
        {"required": ["rows"], "properties": {"rows": {"minItems": 1}}},
        {"required": ["quote_anchors"], "properties": {"quote_anchors": {"minItems": 1}}}
    ]);
    schema["$defs"] = json!({
        "row": rows(version),
        "terms": {"oneOf": [
            tagged("term_kind", "quantity", &[("quantity", record(&[("value", nonnegative_quantity()), ("unit", string())]))], &[]),
            tagged("term_kind", "statement", &[("key", string()), ("summary", string())], &[("attributes", map(string()))])
        ]},
        "action": {"oneOf": [
            tagged("action", "approve", &[("terms", reference("terms"))], &[]),
            tagged("action", "amend", &[("terms", reference("terms"))], &[]),
            tagged("action", "reopen", &[("terms", reference("terms"))], &[]),
            tagged("action", "pause", &[], &[]), tagged("action", "resume", &[], &[])
        ]},
        "tombstone": {"oneOf": [
            tagged("target_kind", "evidence_edge", &[("event_id", string()), ("anchor_id", string())], &[]),
            tagged("target_kind", "source_revision", &[("revision_id", string())], &[]),
            tagged("target_kind", "decision_generation", &[("decision_key", string()), ("generation", generation())], &[])
        ]},
        "payload": {"oneOf": [
            tagged("kind", "proposal", &[("terms", reference("terms"))], &[]),
            tagged("kind", "decision", &[("terms", reference("action"))], &[]),
            tagged("kind", "execution", &[("terms", reference("terms"))], &[("occurrence_key", nullable(string()))]),
            tagged("kind", "conflict", &[("reason", string())], &[]),
            tagged("kind", "ruling", &[("reviewer", string()), ("rationale", string()), ("scope", string()), ("candidate_ids", array(string()))], &[]),
            tagged("kind", "retraction", &[("target", reference("tombstone")), ("reason", string()), ("authority", string())], &[])
        ]}
    });
    schema
}

fn rows(version: u32) -> Value {
    let rows = [
        (
            "source",
            record(&[
                ("source_id", string()),
                ("namespace", string()),
                ("upstream_object_id", string()),
            ]),
        ),
        (
            "blob",
            record(&[("sha256", digest()), ("byte_len", unsigned_integer())]),
        ),
        (
            "revision",
            object(
                &[
                    ("revision_id", string()),
                    ("source_id", string()),
                    ("upstream_version", nullable(string())),
                    ("blob_sha256", digest()),
                    ("media_type", string()),
                    ("parent_revision_id", nullable(string())),
                ],
                &["revision_id", "source_id", "blob_sha256", "media_type"],
            ),
        ),
        (
            "anchor",
            record(&[
                ("anchor_id", string()),
                ("revision_id", string()),
                ("start_byte", unsigned_integer()),
                ("end_byte", unsigned_integer()),
                ("quote_sha256", digest()),
            ]),
        ),
        (
            "decision",
            record(&[
                ("decision_key", string()),
                ("title", string()),
                ("topic_key", string()),
            ]),
        ),
        (
            "claim",
            record(&[
                ("claim_id", string()),
                ("decision_key", string()),
                ("generation", generation()),
                (
                    "facet",
                    json!({"enum": ["proposal", "approval", "execution"]}),
                ),
                ("subject_key", string()),
            ]),
        ),
        (
            "event",
            object(
                &[
                    ("event_id", string()),
                    ("decision_key", string()),
                    ("generation", generation()),
                    ("claim_id", nullable(string())),
                    ("effective_utc_us", signed_integer()),
                    ("payload", reference("payload")),
                    (
                        "epistemic_level",
                        json!({"enum": ["hearsay", "attributed", "formal_evidence"]}),
                    ),
                    ("actor", nullable(string())),
                ],
                &[
                    "event_id",
                    "decision_key",
                    "generation",
                    "effective_utc_us",
                    "payload",
                    "epistemic_level",
                ],
            ),
        ),
        (
            "evidence",
            record(&[
                ("event_id", string()),
                ("anchor_id", string()),
                (
                    "role",
                    json!({"enum": ["primary", "supporting", "counter"]}),
                ),
            ]),
        ),
        (
            "link",
            record(&[
                ("event_id", string()),
                ("target_id", string()),
                (
                    "relation",
                    json!({"enum": ["supersedes", "resolves", "reopens", "amends", "controls"]}),
                ),
            ]),
        ),
        (
            "coverage",
            object(
                &[
                    ("coverage_id", string()),
                    ("topic_key", string()),
                    ("source_scope", string()),
                    ("expected_from_utc_us", signed_integer()),
                    ("expected_to_utc_us", signed_integer()),
                    ("covered_through_utc_us", nullable(signed_integer())),
                    (
                        "status",
                        json!({"enum": ["complete", "partial", "missing"]}),
                    ),
                    ("receipt", json!({})),
                ],
                &[
                    "coverage_id",
                    "topic_key",
                    "source_scope",
                    "expected_from_utc_us",
                    "expected_to_utc_us",
                    "status",
                    "receipt",
                ],
            ),
        ),
    ];
    let mut rows = rows;
    if version < 4
        && let Some((_, event)) = rows.iter_mut().find(|(table, _)| *table == "event")
    {
        event["required"]
            .as_array_mut()
            .unwrap()
            .retain(|field| field != "epistemic_level");
    }
    let variants: Vec<_> = rows
        .into_iter()
        .map(|(table, row)| tagged("table", table, &[("record", row)], &[]))
        .collect();
    json!({"oneOf": variants})
}

fn tagged(tag: &str, value: &str, required: &[(&str, Value)], optional: &[(&str, Value)]) -> Value {
    let mut fields = vec![(tag, json!({"const": value}))];
    fields.extend_from_slice(required);
    let required: Vec<_> = fields.iter().map(|(name, _)| *name).collect();
    fields.extend_from_slice(optional);
    object(&fields, &required)
}

fn reference(name: &str) -> Value {
    json!({"$ref": format!("#/$defs/{name}")})
}
fn string() -> Value {
    json!({"type": "string"})
}
fn digest() -> Value {
    json!({"type": "string", "pattern": "^[a-f0-9]{64}$"})
}
fn unsigned_integer() -> Value {
    json!({"type": "integer", "minimum": 0})
}
fn signed_integer() -> Value {
    json!({"oneOf": [{"type": "integer"}, {"type": "string", "pattern": "^(0|-?[1-9][0-9]*)$"}]})
}
fn generation() -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": u32::MAX})
}
fn nullable(schema: Value) -> Value {
    json!({"anyOf": [schema, {"type": "null"}]})
}
fn array(items: Value) -> Value {
    json!({"type": "array", "items": items})
}
fn map(items: Value) -> Value {
    json!({"type": "object", "patternProperties": {".*": items}, "additionalProperties": false})
}

fn nonnegative_quantity() -> Value {
    json!({"oneOf": [{"type": "integer", "minimum": 0}, {"type": "string", "pattern": "^(0|[1-9][0-9]*)$"}]})
}

fn memory_kind() -> Value {
    json!({"enum":["fact","episode","preference","commitment","case","skill"]})
}
fn memory_status() -> Value {
    json!({"enum":["active","superseded","expired","retracted","forgotten"]})
}
fn epistemic() -> Value {
    json!({"enum":["hearsay","attributed","formal_evidence"]})
}
fn fulfillment() -> Value {
    json!({"enum":["proposed","committed","fulfilled","cancelled","contested"]})
}
fn limit() -> Value {
    json!({"type":"integer","minimum":1,"maximum":100,"default":20})
}
fn boolean() -> Value {
    json!({"type":"boolean"})
}

fn context() -> Value {
    reading(
        &[
            ("topic", string()),
            ("scope", string()),
            ("entity_id", string()),
            ("query", string()),
            ("limit", limit()),
            ("include_superseded", boolean()),
        ],
        &[],
    )
}

fn memory() -> Value {
    let memories = object(
        &[
            ("kind", memory_kind()),
            ("scope", string()),
            ("subject_key", string()),
            ("status", memory_status()),
            ("epistemic_level", epistemic()),
            ("query", string()),
            ("limit", limit()),
            ("offset", unsigned_integer()),
        ],
        &[],
    );
    let commitments = object(
        &[
            ("entity_id", string()),
            ("promisor_entity_id", string()),
            ("promisee_entity_id", string()),
            ("matter_key", string()),
            ("fulfillment_status", fulfillment()),
            ("overdue_only", boolean()),
            ("query", string()),
            ("limit", limit()),
            ("offset", unsigned_integer()),
        ],
        &[],
    );
    let observations = object(
        &[
            ("kind", observation_kind()),
            ("target_key", string()),
            ("scope", string()),
            (
                "status",
                json!({"enum":["active","retracted","invalidated"]}),
            ),
            ("query", string()),
            ("limit", limit()),
            ("offset", unsigned_integer()),
        ],
        &[],
    );
    let skills = object(
        &[
            ("record_kind", case_skill_kind()),
            ("scope", string()),
            ("status", memory_status()),
            ("query", string()),
            ("limit", limit()),
            ("offset", unsigned_integer()),
        ],
        &[],
    );
    let memoir = object(
        &[
            ("scope", string()),
            ("subject_key", string()),
            ("from_utc_us", signed_integer()),
            ("to_utc_us", signed_integer()),
            ("limit", limit()),
            ("offset", unsigned_integer()),
        ],
        &[],
    );
    let selectors = [
        ("item_id", string()),
        ("memories", memories),
        ("commitments", commitments),
        ("observation_id", string()),
        ("observations", observations),
        ("skills", skills),
        ("memoir", memoir),
    ];
    let mut schema = reading(&selectors, &[]);
    schema["oneOf"] = Value::Array(
        selectors
            .into_iter()
            .map(|(key, _)| json!({"required":[key]}))
            .collect(),
    );
    schema
}

fn case_skill_kind() -> Value {
    json!({"enum":["case","skill"]})
}

fn observation_kind() -> Value {
    json!({"enum":["long_term_instruction","preference","relationship","pattern","stage_narrative","risk_hypothesis","skill_candidate"]})
}

fn observe() -> Value {
    let fields = [
        ("observation_id", string()),
        ("target_key", string()),
        ("kind", observation_kind()),
        (
            "summary",
            json!({"type":"string","minLength":1,"maxLength":boatmem_protocol::Observation::MAX_SUMMARY_BYTES}),
        ),
        ("counterexamples", array(string())),
        (
            "independent_event_count",
            json!({"type":"integer","minimum":1,"maximum":u32::MAX}),
        ),
        ("scope", string()),
        ("model_version", string()),
        ("ruleset_version", string()),
        ("status", json!({"const":"active"})),
        ("span_from_utc_us", nullable(signed_integer())),
        ("span_to_utc_us", nullable(signed_integer())),
        ("rejection_signature", digest()),
        ("epistemic_level", json!({"enum":["attributed","inferred"]})),
        ("trigger_context", string()),
        ("concept_id", string()),
        ("alias_tags", array(string())),
        ("expires_utc_us", signed_integer()),
    ];
    let required: Vec<_> = fields[..10].iter().map(|(key, _)| *key).collect();
    let inputs = record(&[
        (
            "input_kind",
            json!({"enum":["source_revision","occurrence","anchor","memory_item"]}),
        ),
        ("input_id", string()),
    ]);
    let mut inputs = array(inputs);
    inputs["minItems"] = json!(1);
    record(&[
        ("observation", object(&fields, &required)),
        ("inputs", inputs),
    ])
}

fn remember() -> Value {
    let optional_time = || nullable(signed_integer());
    let optional_text = || nullable(string());
    let mut item = object(
        &[
            ("item_id", string()),
            ("kind", memory_kind()),
            ("subject_key", string()),
            ("scope", string()),
            (
                "title",
                json!({"type":"string","minLength":1,"maxLength":256}),
            ),
            ("body_text", optional_text()),
            ("body_blob_sha256", nullable(digest())),
            ("epistemic_level", epistemic()),
            (
                "date_precision",
                json!({"enum":["year","month","day","second","microsecond","unknown"]}),
            ),
            ("occurred_from_utc_us", optional_time()),
            ("occurred_to_utc_us", optional_time()),
            ("valid_from_utc_us", optional_time()),
            ("valid_to_utc_us", optional_time()),
            ("expires_utc_us", optional_time()),
            ("author", string()),
            ("status", json!({"const":"active"})),
        ],
        &[
            "item_id",
            "kind",
            "subject_key",
            "scope",
            "title",
            "epistemic_level",
            "date_precision",
            "author",
            "status",
        ],
    );
    item["anyOf"] = json!([
        {"required":["body_text"], "properties":{"body_text":string()}},
        {"required":["body_blob_sha256"], "properties":{"body_blob_sha256":digest()}}
    ]);
    let mut evidence = object(
        &[
            ("item_id", string()),
            ("anchor_id", optional_text()),
            ("occurrence_id", optional_text()),
            (
                "role",
                json!({"enum":["primary","supporting","counter","execution_receipt"]}),
            ),
            ("source_family_hash", digest()),
        ],
        &["item_id", "role", "source_family_hash"],
    );
    evidence["anyOf"] = json!([
        {"required":["anchor_id"],"properties":{"anchor_id":string()}},
        {"required":["occurrence_id"],"properties":{"occurrence_id":string()}}
    ]);
    let commitment = object(
        &[
            ("item_id", string()),
            ("promisor_entity_id", string()),
            ("promisee_entity_id", string()),
            ("matter_key", string()),
            ("condition_text", optional_text()),
            ("due_utc_us", optional_time()),
            ("fulfillment_status", fulfillment()),
            ("status_anchor_id", optional_text()),
        ],
        &[
            "item_id",
            "promisor_entity_id",
            "promisee_entity_id",
            "matter_key",
            "fulfillment_status",
        ],
    );
    let update = object(
        &[
            ("update_id", string()),
            ("item_id", string()),
            ("condition_text", optional_text()),
            ("due_utc_us", optional_time()),
            ("fulfillment_status", fulfillment()),
            ("status_anchor_id", optional_text()),
            ("actor", string()),
            ("rationale", string()),
        ],
        &[
            "update_id",
            "item_id",
            "fulfillment_status",
            "actor",
            "rationale",
        ],
    );
    let edge = object(
        &[
            ("edge_id", string()),
            ("from_id", string()),
            ("to_id", string()),
            ("scope", string()),
            (
                "edge_kind",
                json!({"enum":["evolves_replaces","evolves_enriches","evolves_confirms","evolves_challenges","owns","depends_on","applies_to","relates_to"]}),
            ),
            ("valid_from_utc_us", optional_time()),
            ("valid_to_utc_us", optional_time()),
            (
                "authority_grade",
                json!({"enum":["agent","owner","formal_evidence"]}),
            ),
            ("basis_anchor_id", optional_text()),
            (
                "rationale",
                json!({"type":"string","description":"Describe the relationship without quoting private source text."}),
            ),
        ],
        &[
            "edge_id",
            "from_id",
            "to_id",
            "scope",
            "edge_kind",
            "authority_grade",
            "rationale",
        ],
    );
    let mut schema = object(
        &[
            ("item", item),
            ("evidence", array(evidence)),
            ("commitment", commitment),
            ("commitment_update", update),
            ("edges", array(edge)),
            (
                "case_skill",
                record(&[
                    ("item_id", string()),
                    ("record_kind", case_skill_kind()),
                    ("preconditions", array(string())),
                    ("counterexamples", array(string())),
                    ("verification_receipt", json!({"type":"object"})),
                    ("source_case_ids", array(string())),
                    (
                        "version",
                        json!({"type":"integer","minimum":1,"maximum":u32::MAX}),
                    ),
                ]),
            ),
        ],
        &[],
    );
    schema["oneOf"] = json!([{"required":["item"]},{"required":["commitment_update"]}]);
    schema["dependentRequired"] = json!({"commitment":["item"]});
    schema
}
