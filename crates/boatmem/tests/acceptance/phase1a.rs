use super::*;
use boatmem_search::{
    FactFilters, QueryMode, SyncReport, rebuild_reader, search_records, sync_reader,
};
use boatmem_store::{
    ContextQuery, MemoryFilter, ObservationInputRef, ObserveInput, RejectObservationInput,
};
use rusqlite::Connection;

pub(super) fn memory(id: &str, text: &str) -> MemoryItem {
    MemoryItem {
        envelope_version: None,
        input_blob_sha256: None,
        item_id: id.into(),
        kind: MemoryKind::Fact,
        subject_key: "test-topic".into(),
        scope: "synthetic".into(),
        title: text.into(),
        body_text: Some("synthetic body".into()),
        body_blob_sha256: None,
        epistemic_level: EpistemicLevel::Attributed,
        date_precision: DatePrecision::Microsecond,
        occurred_from_utc_us: Some(90),
        occurred_to_utc_us: None,
        valid_from_utc_us: Some(90),
        valid_to_utc_us: None,
        expires_utc_us: None,
        author: "synthetic-author".into(),
        status: MemoryStatus::Active,
    }
}

pub(super) fn rule(mode: &str, kind: &str, id: &str) -> ForgetRule {
    ForgetRule {
        forget_id: format!("{mode}-{id}"),
        mode: mode.into(),
        target_kind: kind.into(),
        target_key: id.into(),
        fingerprint_sha256: None,
        reason: "Synthetic removal".into(),
        authority: "test-authority".into(),
    }
}

pub(super) fn cite(item: &str, anchor: Option<&str>, occurrence: Option<&str>) -> Row {
    Row::ItemEvidence(ItemEvidence {
        item_id: item.into(),
        anchor_id: anchor.map(str::to_owned),
        occurrence_id: occurrence.map(str::to_owned),
        role: ItemEvidenceRole::Primary,
        source_family_hash: sha256(format!("{anchor:?} {occurrence:?}").as_bytes()),
    })
}

pub(super) fn observe(f: &Fixture, id: &str, kind: &str, input: &str, summary: &str) -> u64 {
    f.store
        .record_observation(
            100,
            ObserveInput {
                observation: Observation {
                    metadata: Default::default(),
                    body_blob_sha256: None,
                    observation_id: id.into(),
                    target_key: "test-topic".into(),
                    kind: ObservationKind::Pattern,
                    summary: summary.into(),
                    counterexamples: vec!["cyan".into(), "circle".into()],
                    independent_event_count: 1,
                    span_from_utc_us: Some(90),
                    span_to_utc_us: Some(100),
                    scope: "synthetic".into(),
                    model_version: "test-model".into(),
                    ruleset_version: "test-rules".into(),
                    status: ObservationStatus::Active,
                    rejection_signature: String::new(),
                },
                inputs: vec![ObservationInputRef {
                    input_kind: kind.into(),
                    input_id: input.into(),
                }],
            },
        )
        .unwrap()
        .tx_seq
}

pub(super) fn occurrence(id: &str, revision: &str, text: &str) -> RecordOccurrence {
    RecordOccurrence {
        occurrence_id: id.into(),
        record_id: "shared-record".into(),
        revision_id: revision.into(),
        start_byte: 0,
        end_byte: text.len(),
        quote_sha256: sha256(text.as_bytes()),
        source_kind: "raw_record".into(),
        topics: vec!["test-topic".into()],
        observed_utc_us: Some(90),
        date_precision: None,
        speaker: None,
        stance: None,
    }
}

pub(super) fn sync(f: &Fixture, known: Known) -> SyncReport {
    f.store
        .with_search_snapshot(100, known, |r| sync_reader(r, &f.index, None, false))
        .unwrap()
}

fn facts(f: &Fixture, d: i64, known: Known, query: Query<'_>, require: bool) -> Result<Value> {
    f.store
        .search_facts(
            d,
            known,
            &f.index,
            query,
            QueryMode::Natural,
            FactFilters {
                topic: Some("test-topic"),
                scope: Some("synthetic"),
                require_evidence: require,
            },
        )
        .map(|r| json!(r))
}

pub(super) fn hits(value: &Value) -> Vec<&str> {
    value["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["object_id"].as_str().unwrap())
        .collect()
}

#[test]
fn facts_are_positive_and_evidence_is_local_to_the_occurrence() {
    let f = Fixture::new();
    f.text("source-confirmed", "calibration approved");
    f.text("source-hearsay", "calibration rumored");
    f.text("source-ungraded", "calibration pending");
    f.store
        .import_records(
            100,
            vec![
                occurrence("confirmed", "source-confirmed", "calibration approved"),
                occurrence("rumored", "source-hearsay", "calibration rumored"),
                occurrence("ungraded", "source-ungraded", "calibration pending"),
            ],
        )
        .unwrap();
    f.approval("confirmation", &["source-confirmed"]);
    let mut hearsay = event(
        "rumor",
        1,
        99,
        Payload::Proposal { terms: units(5) },
        &["source-hearsay"],
        &[],
    );
    for row in &mut hearsay {
        if let Row::Event(event) = row {
            event.epistemic_level = EpistemicLevel::Hearsay;
        }
    }
    f.append(hearsay);
    let mut hearsay = memory("memory-hearsay", "calibration rumor");
    hearsay.epistemic_level = EpistemicLevel::Hearsay;
    let mut formal_without_proof = memory("memory-attributed", "calibration attributed");
    formal_without_proof.epistemic_level = EpistemicLevel::FormalEvidence;
    f.append(vec![
        Row::MemoryItem(hearsay),
        Row::MemoryItem(formal_without_proof),
        Row::MemoryItem(memory("memory-evidenced", "calibration fact")),
        Row::MemoryItem(memory("memory-hearsay-citation", "calibration claim")),
        cite("memory-evidenced", None, Some("confirmed")),
        cite(
            "memory-hearsay-citation",
            Some("source-hearsay"),
            Some("rumored"),
        ),
    ]);
    observe(
        &f,
        "hidden-observation",
        "anchor",
        "source-confirmed",
        "calibration observation",
    );
    sync(&f, Known::Latest);
    let query = Query {
        query: "calibration",
        ..Default::default()
    };
    let result = facts(&f, 100, Known::Latest, query, false).unwrap();
    assert_eq!(
        hits(&result),
        [
            "memory-attributed",
            "memory-evidenced",
            "memory-hearsay-citation",
            "confirmed"
        ]
    );
    let rows = result["hits"].as_array().unwrap();
    assert_eq!(rows[0]["epistemic_level"], "formal_evidence");
    assert_eq!(rows[0]["evidence_status"], "attributed");
    assert_eq!(rows[1]["evidence_status"], "evidenced");
    assert_eq!(rows[1]["evidence"][0]["occurrence_id"], "confirmed");
    assert_eq!(rows[2]["evidence"], json!([]));
    assert_eq!(rows[3]["object_kind"], "record_occurrence");
    assert_eq!(rows[3]["epistemic_level"], "formal_evidence");
    let required = facts(&f, 100, Known::Latest, query, true).unwrap();
    assert_eq!(hits(&required), ["memory-evidenced", "confirmed"]);
    let page = facts(&f, 100, Known::Latest, Query { limit: 1, ..query }, true).unwrap();
    assert_eq!(hits(&page), ["memory-evidenced"]);
    assert_eq!(page["next_offset"], 1);

    let cli = success(command(&[
        "search",
        "--db",
        path(&f.db),
        "--index",
        path(&f.index),
        "--channel",
        "facts",
        "--query",
        "calibration",
        "--topic",
        "test-topic",
        "--scope",
        "synthetic",
        "--require-evidence",
        "--valid-at",
        "1970-01-01T00:00:00.000100Z",
    ]));
    assert_eq!(cli, required);
    assert!(
        !command(&[
            "search",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
            "--query",
            "calibration",
            "--channel",
            "unknown-channel"
        ])
        .status
        .success()
    );
    let historical = command(&[
        "search",
        "--db",
        path(&f.db),
        "--index",
        path(&f.index),
        "--channel",
        "facts",
        "--query",
        "calibration",
        "--mode",
        "historical-evidence",
    ]);
    assert!(!historical.status.success());
    assert!(
        String::from_utf8_lossy(&historical.stderr)
            .contains("facts channel only supports current mode")
    );
    for profile in ["agent", "legacy", "reflection-worker"] {
        let responses = p2::serve_mcp(
            &f,
            profile,
            &[
                json!({"name":"search","arguments":{"query":"calibration","channel":"facts","require_evidence":true,
                "topic":"test-topic","scope":"synthetic","valid_at_utc_us":100}}),
                json!({"name":"search","arguments":{"query":"calibration","channel":"unknown-channel"}}),
                json!({"name":"search","arguments":{"query":"calibration","channel":"facts","mode":"historical_evidence"}}),
            ],
        );
        let schema = responses[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "search")
            .unwrap();
        assert_eq!(
            schema["inputSchema"]["properties"]["channel"]["enum"],
            json!(["facts", "associations", "fused"])
        );
        assert_eq!(
            schema["inputSchema"]["properties"]["require_evidence"]["type"],
            "boolean"
        );
        assert_eq!(responses[2]["result"]["structuredContent"], required);
        assert_eq!(responses[3]["result"]["isError"], true);
        assert_eq!(responses[4]["result"]["isError"], true);
        assert!(
            responses[4]["result"]["structuredContent"]
                .to_string()
                .contains("facts channel only supports current mode")
        );
    }

    f.text("tombstone-proof", "synthetic source correction");
    let retraction = f.tombstone(
        "hide-confirmed",
        Tombstone::SourceRevision {
            revision_id: "source-confirmed".into(),
        },
        101,
    );
    assert_eq!(
        hits(&facts(&f, 100, Known::Latest, query, true).unwrap()),
        ["memory-evidenced", "confirmed"]
    );
    assert!(hits(&facts(&f, 101, Known::Latest, query, true).unwrap()).is_empty());
    assert_eq!(
        hits(&facts(&f, 101, Known::Seq(retraction.tx_seq - 1), query, true).unwrap()),
        ["memory-evidenced", "confirmed"]
    );
}

#[test]
fn historical_fact_qualification_and_incremental_dependency_closure() {
    let f = Fixture::new();
    let mut original = memory("original", "historical calibration");
    original.valid_to_utc_us = Some(110);
    original.expires_utc_us = Some(106);
    let mut bounded = memory("bounded", "finite interval");
    bounded.valid_to_utc_us = Some(110);
    let original_seq = f
        .append(vec![Row::MemoryItem(original), Row::MemoryItem(bounded)])
        .tx_seq;
    f.text("proof", "canonical original quote");
    let observation = observe(
        &f,
        "correction",
        "anchor",
        "proof",
        "historical calibration observation",
    );
    let mut promise = memory("commitment", "synthetic commitment");
    promise.kind = MemoryKind::Commitment;
    f.append(vec![
        Row::MemoryItem(promise),
        Row::Commitment(Commitment {
            body_blob_sha256: None,
            item_id: "commitment".into(),
            promisor_entity_id: "actor-a".into(),
            promisee_entity_id: "actor-b".into(),
            matter_key: "commitment-matter".into(),
            condition_text: None,
            due_utc_us: Some(120),
            fulfillment_status: FulfillmentStatus::Proposed,
            status_anchor_id: None,
        }),
    ]);
    sync(&f, Known::Latest);
    let proof_seq = f.append(vec![cite("original", Some("proof"), None)]).tx_seq;
    let update = f
        .append(vec![Row::CommitmentUpdate(CommitmentUpdate {
            body_blob_sha256: None,
            update_id: "test-transition".into(),
            item_id: "commitment".into(),
            fulfillment_status: FulfillmentStatus::Committed,
            condition_text: None,
            due_utc_us: Some(130),
            status_anchor_id: Some("proof".into()),
            actor: "test-actor".into(),
            rationale: "Synthetic update".into(),
        })])
        .tx_seq;
    let replaces = f
        .append(vec![
            Row::MemoryItem(memory("replacement", "historical calibration replacement")),
            Row::MemoryEdge(MemoryEdge {
                edge_id: "replacement-edge".into(),
                from_id: "replacement".into(),
                to_id: "original".into(),
                edge_kind: MemoryEdgeKind::EvolvesReplaces,
                scope: "synthetic".into(),
                valid_from_utc_us: Some(99),
                valid_to_utc_us: None,
                authority_grade: AuthorityGrade::Owner,
                basis_anchor_id: None,
                rationale: "Synthetic replacement".into(),
            }),
        ])
        .tx_seq;
    let audit = f
        .store
        .audit_retract_memory(100, rule("audit_retract", "memory_item", "replacement"))
        .unwrap()
        .tx_seq;
    let rejection = f
        .store
        .reject_observation(
            100,
            RejectObservationInput {
                concept_deny: None,
                fingerprint_sha256: None,
                observation_id: "correction".into(),
                reason: "Synthetic rejection".into(),
                authority: "test-authority".into(),
            },
        )
        .unwrap()
        .tx_seq;
    let blob = f
        .store
        .ingest_erasable(
            100,
            &SourceInput {
                namespace: "synthetic".into(),
                upstream_object_id: "blob-source".into(),
                upstream_version: None,
                media_type: "text/plain".into(),
                parent_revision_id: None,
                bytes: "erased fixture 墨河 Ω".as_bytes().to_vec(),
            },
            "blob-intake",
            vec![],
        )
        .unwrap();
    let mut blob_item = memory("blob-item", "synthetic blob text");
    blob_item.body_text = None;
    blob_item.body_blob_sha256 = Some(blob.blob_sha256);
    let blob_seq = f.append(vec![Row::MemoryItem(blob_item)]).tx_seq;

    let query = Query {
        query: "calibration",
        ..Default::default()
    };
    assert!(hits(&facts(&f, 89, Known::Seq(original_seq), query, false).unwrap()).is_empty());
    assert_eq!(
        hits(&facts(&f, 90, Known::Seq(original_seq), query, false).unwrap()),
        ["original"]
    );
    assert_eq!(
        hits(&facts(&f, 105, Known::Seq(proof_seq), query, true).unwrap()),
        ["original"]
    );
    assert!(hits(&facts(&f, 106, Known::Seq(proof_seq), query, true).unwrap()).is_empty());
    assert_eq!(
        hits(&facts(&f, 100, Known::Seq(replaces), query, false).unwrap()),
        ["replacement"]
    );
    assert_eq!(
        hits(&facts(&f, 100, Known::Seq(audit), query, false).unwrap()),
        ["original"]
    );
    let cjk = Query {
        query: "墨",
        ..Default::default()
    };
    assert_eq!(
        hits(&facts(&f, 100, Known::Latest, cjk, false).unwrap()),
        ["blob-item"]
    );
    let budget = Query {
        scan_budget: 0,
        ..cjk
    };
    assert_eq!(
        facts(&f, 100, Known::Latest, budget, false)
            .unwrap_err()
            .code,
        "QUERY_BUDGET_EXCEEDED"
    );
    let report = sync(&f, Known::Latest);
    assert_eq!(report.status, "incremental");
    assert_eq!(report.delta_transactions, blob_seq - observation - 1);
    assert_eq!(
        hits(&facts(&f, 100, Known::Latest, budget, false).unwrap()),
        ["blob-item"]
    );
    assert_eq!(
        hits(&facts(&f, 105, Known::Seq(proof_seq), query, true).unwrap()),
        ["original"]
    );
    let finite = Query {
        query: "finite interval",
        exact_phrase: true,
        ..Default::default()
    };
    assert_eq!(
        hits(&facts(&f, 109, Known::Seq(original_seq), finite, false).unwrap()),
        ["bounded"]
    );
    assert!(hits(&facts(&f, 110, Known::Seq(original_seq), finite, false).unwrap()).is_empty());
    let context = ContextQuery {
        query: Some("commitment-matter".into()),
        ..Default::default()
    };
    let missing = f._temp.path("missing-projection.db");
    for (known, status) in [
        (Known::Seq(update - 1), FulfillmentStatus::Proposed),
        (Known::Latest, FulfillmentStatus::Committed),
    ] {
        let indexed = f.store.get_context(100, known, &context).unwrap();
        assert_eq!(indexed.commitments[0].commitment.fulfillment_status, status);
        assert_eq!(
            json!(indexed),
            json!(
                f.store
                    .get_context_with_index(100, known, &context, &missing)
                    .unwrap()
            )
        );
    }
    let context = ContextQuery {
        query: Some("observation".into()),
        ..Default::default()
    };
    assert_eq!(
        f.store
            .get_context(100, Known::Seq(rejection - 1), &context)
            .unwrap()
            .observations
            .len(),
        1
    );
    assert!(
        f.store
            .get_context(100, Known::Seq(rejection), &context)
            .unwrap()
            .observations
            .is_empty()
    );
    let idx = Connection::open(&f.index).unwrap();
    for (id, seq) in [
        ("original", replaces),
        ("replacement", audit),
        ("commitment", update),
        ("blob-item", blob_seq),
    ] {
        assert_eq!(
            idx.query_row(
                "SELECT changed_seq FROM memory_docs WHERE item_id=?",
                [id],
                |r| r.get::<_, u64>(0)
            )
            .unwrap(),
            seq
        );
    }
    assert_eq!(
        idx.query_row(
            "SELECT changed_seq FROM observation_docs WHERE observation_id='correction'",
            [],
            |r| r.get::<_, u64>(0)
        )
        .unwrap(),
        rejection
    );
    assert_eq!(idx.query_row("SELECT COUNT(*) FROM memory_terms WHERE memory_terms MATCH 'matter_key : w63z6fz6dz6dz69z74z6dz65z6ez74z'",[],|r| r.get::<_,u64>(0)).unwrap(),1);
}

#[test]
fn live_forget_fails_closed_and_purges_a_zero_delta_index() {
    let f = Fixture::new();
    f.text("erase-source", "erasable fixture token");
    f.append(vec![
        Row::MemoryItem(memory("erase-memory", "erasable fixture token")),
        cite("erase-memory", Some("erase-source"), None),
    ]);
    let pinned = observe(
        &f,
        "erase-observation",
        "anchor",
        "erase-source",
        "erasable fixture token",
    );
    sync(&f, Known::Latest);
    let query = Query {
        query: "erasable fixture token",
        exact_phrase: true,
        ..Default::default()
    };
    assert_eq!(
        hits(&facts(&f, 100, Known::Seq(pinned), query, true).unwrap()),
        ["erase-memory"]
    );
    let stale = f.store.snapshot(100, Known::Seq(pinned)).unwrap();
    let worker_store = f.store.clone();
    let mut worker = None;
    let error = f
        .store
        .with_search_snapshot(100, Known::Seq(pinned), |r| {
            let matched = boatmem_search::search_facts(
                r,
                &f.index,
                query,
                QueryMode::Literal,
                FactFilters::default(),
            )?;
            assert_eq!(hits(&json!(matched)), ["erase-memory"]);
            worker = Some(std::thread::spawn(move || {
                worker_store
                    .hard_forget(101, rule("hard_forget", "source_revision", "erase-source"))
            }));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while f.store.root_at(pinned + 1).is_err() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "forget did not commit while the reader was pinned"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Ok(matched)
        })
        .unwrap_err();
    assert_eq!(error.code, "FORGOTTEN");
    let receipt = worker.unwrap().join().unwrap().unwrap();
    assert_eq!(receipt.invalidated_derived.len(), 2);
    assert!(hits(&facts(&f, 100, Known::Seq(pinned), query, false).unwrap()).is_empty());
    let report = sync(&f, Known::Seq(pinned));
    assert_eq!(report.delta_transactions, 0);
    assert!(report.synced);
    let index = Connection::open(&f.index).unwrap();
    assert_eq!(
        index
            .query_row(
                "SELECT built_through_seq,forget_watermark FROM metadata",
                [],
                |r| Ok((r.get::<_, u64>(0)?, r.get::<_, u64>(1)?))
            )
            .unwrap(),
        (pinned, pinned + 1)
    );
    for table in [
        "memory_docs",
        "memory_terms",
        "memory_substrings",
        "observation_docs",
        "observation_terms",
        "observation_substrings",
        "units",
        "unit_terms",
        "unit_substrings",
    ] {
        assert_eq!(
            index
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, u64>(0))
                .unwrap(),
            0,
            "{table}"
        );
    }
    assert_eq!(sync(&f, Known::Seq(pinned)).status, "up_to_date");
    assert_eq!(
        rebuild_reader(&stale, &f.index, None).unwrap_err().code,
        "STALE_SNAPSHOT"
    );
    assert_eq!(
        sync_reader(&stale, &f.index, None, true).unwrap_err().code,
        "STALE_SNAPSHOT"
    );
    f.store.verify_store().unwrap();
}

#[test]
fn indexed_list_and_context_equal_scan_with_unicode_and_field_boundaries() {
    let f = Fixture::new();
    let mut split = memory("split", "cobalt");
    split.body_text = Some("orbit".into());
    f.text("obs-proof", "observation source");
    let mut blob = memory("blob", "synthetic file");
    blob.body_text = None;
    f.text("blob-text", "ÉCLAT 墨河 trailing");
    blob.body_blob_sha256 = Some(sha256("ÉCLAT 墨河 trailing".as_bytes()));
    let historic = f
        .append(vec![
            Row::MemoryItem(split),
            Row::MemoryItem(blob),
            Row::MemoryItem(memory("together", "cobalt orbit ÉCLAT")),
            Row::MemoryItem(memory("casefold", "Greek ΟΣΑ")),
        ])
        .tx_seq;
    observe(
        &f,
        "observation",
        "anchor",
        "obs-proof",
        "observation ÉCLAT",
    );
    sync(&f, Known::Latest);
    let mut tail = memory("tail", "Éclat cobalt orbit");
    tail.occurred_from_utc_us = None;
    f.append(vec![Row::MemoryItem(tail)]);
    let missing = f._temp.path("missing.db");
    for known in [Known::Seq(historic), Known::Latest] {
        for query in [
            None,
            Some("éclat"),
            Some("墨"),
            Some("墨河"),
            Some("cobalt orbit"),
            Some("cyan circle"),
            Some("circle"),
            Some("absent"),
        ] {
            let context = ContextQuery {
                query: query.map(str::to_owned),
                ..Default::default()
            };
            let with = f.store.get_context(100, known, &context).unwrap();
            let without = f
                .store
                .get_context_with_index(100, known, &context, &missing)
                .unwrap();
            assert_eq!(json!(with), json!(without), "{query:?} {known:?}");
            for offset in 0..5 {
                let filter = MemoryFilter {
                    query: query.map(str::to_owned),
                    offset,
                    limit: 1,
                    ..Default::default()
                };
                let with = f.store.list_memories(100, known, &filter).unwrap();
                let without = f
                    .store
                    .list_memories_with_index(100, known, &filter, &missing)
                    .unwrap();
                assert_eq!(
                    json!(with),
                    json!(without),
                    "{query:?} {known:?} offset={offset}"
                );
            }
        }
    }
    let phrase = Query {
        query: "cobalt orbit",
        exact_phrase: true,
        ..Default::default()
    };
    assert_eq!(
        hits(&facts(&f, 100, Known::Latest, phrase, false).unwrap()),
        ["tail", "together"]
    );
    let folded = Query {
        query: "ΟΣ",
        exact_phrase: true,
        ..Default::default()
    };
    assert_eq!(
        hits(&facts(&f, 100, Known::Latest, folded, false).unwrap()),
        ["casefold"]
    );
    let conn = Connection::open(&f.index).unwrap();
    assert_eq!(conn.query_row("SELECT COUNT(*) FROM observation_terms WHERE observation_terms MATCH 'counterexamples : \"w63z79z61z6ez w63z69z72z63z6cz65z\"'",[],|r| r.get::<_,u64>(0)).unwrap(),0);
    let ledger = Connection::open(&f.db).unwrap();
    let plan = ledger.prepare("EXPLAIN QUERY PLAN SELECT item_id FROM memory_items WHERE status<>'forgotten' AND created_seq<=100
        ORDER BY occurred_from_utc_us DESC NULLS LAST,created_seq DESC,item_id LIMIT 21").unwrap()
        .query_map([],|r| r.get::<_,String>(3)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
    assert!(
        plan.iter().any(|step| step.contains("p2_memory_occurred")),
        "{plan:?}"
    );
    f.store.verify_store().unwrap();
}

fn records(
    f: &Fixture,
    query: Query<'_>,
    mode: QueryMode,
    client: Option<&boatmem_search::EmbeddingClient>,
) -> Value {
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            search_records(r, &f.index, query, mode, None, |seq| r.root_at(seq), client)
        })
        .map(|r| json!(r))
        .unwrap()
}

#[test]
fn upgrades_v5_and_keeps_old_record_corpus_isolated_from_twenty_thousand_memories() {
    let f = Fixture::new();
    f.text("before", "quartz filament plus");
    f.text("after", "quartz filament minus");
    f.store
        .import_records(
            100,
            vec![
                occurrence("before-occ", "before", "quartz filament plus"),
                occurrence("after-occ", "after", "quartz filament minus"),
            ],
        )
        .unwrap();
    let mock = m2::Mock::start();
    let client = mock.client(1000);
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            rebuild_reader(r, &f.index, Some(&client))
        })
        .unwrap();
    let phrase = Query {
        query: "quartz filament",
        exact_phrase: true,
        ..Default::default()
    };
    let aliases = boatmem_search::Aliases::from([("fused".into(), vec!["filament".into()])]);
    let lexical = Query {
        query: "fused",
        aliases: Some(&aliases),
        ..Default::default()
    };
    let hybrid = Query {
        route: Some(boatmem_search::Route::Hybrid),
        ..lexical
    };
    let baseline = records(&f, phrase, QueryMode::Literal, None);
    let lexical_baseline = records(&f, lexical, QueryMode::Natural, None);
    let vector_baseline = records(&f, hybrid, QueryMode::Natural, Some(&client));
    assert_eq!(vector_baseline["vector_status"], "ready");
    let k = f.snap(100).view().known_seq;
    let doc_ids = |conn: &Connection| {
        conn.prepare("SELECT doc_id,record_id,quote_sha256 FROM units ORDER BY doc_id")
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let original_docs = {
        let conn = Connection::open(&f.index).unwrap();
        let ids = doc_ids(&conn);
        conn.execute_batch("DROP TABLE IF EXISTS memory_terms; DROP TABLE IF EXISTS memory_substrings; DROP TABLE IF EXISTS memory_docs;
            DROP TABLE IF EXISTS observation_terms; DROP TABLE IF EXISTS observation_substrings; DROP TABLE IF EXISTS observation_docs;
            ALTER TABLE metadata DROP COLUMN forget_watermark; ALTER TABLE metadata DROP COLUMN documents_complete;
            UPDATE metadata SET index_schema=5;").unwrap();
        ids
    };
    for full in [false, true] {
        assert_eq!(
            f.store
                .with_search_snapshot(100, Known::Seq(k - 1), |r| sync_reader(
                    r, &f.index, None, full
                ))
                .unwrap_err()
                .code,
            "STALE_SNAPSHOT"
        );
    }
    assert_eq!(
        f.store
            .with_search_snapshot(100, Known::Seq(k - 1), |r| rebuild_reader(
                r, &f.index, None
            ))
            .unwrap_err()
            .code,
        "STALE_SNAPSHOT"
    );
    let data = (0..20_000)
        .map(|i| Row::MemoryItem(memory(&format!("volume-{i:05}"), "quartz filament")))
        .collect();
    f.append(data);
    let upgrade = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();
    assert_eq!(upgrade.status, "rebuilt");
    let index = Connection::open(&f.index).unwrap();
    assert_eq!(doc_ids(&index), original_docs);
    assert_eq!(
        index
            .query_row("SELECT count(*) FROM memory_docs", [], |r| r
                .get::<_, u64>(0))
            .unwrap(),
        20_000
    );
    assert_eq!(
        records(&f, phrase, QueryMode::Literal, None)["hits"],
        baseline["hits"]
    );
    assert_eq!(
        records(&f, lexical, QueryMode::Natural, None)["hits"],
        lexical_baseline["hits"]
    );
    let vectors = records(&f, hybrid, QueryMode::Natural, Some(&client));
    assert_eq!(vectors["vector_status"], "ready");
    assert_eq!(vectors["hits"], vector_baseline["hits"]);
    assert!(!hits(&facts(&f, 100, Known::Latest, lexical, false).unwrap()).is_empty());
    index
        .execute("UPDATE metadata SET index_schema=7", [])
        .unwrap();
    for full in [false, true] {
        assert!(
            f.store
                .with_search_snapshot(100, Known::Latest, |r| sync_reader(r, &f.index, None, full))
                .is_err()
        );
    }
    assert!(
        f.store
            .with_search_snapshot(100, Known::Latest, |r| rebuild_reader(r, &f.index, None))
            .is_err()
    );
    assert_eq!(
        index
            .query_row("SELECT index_schema FROM metadata", [], |r| r
                .get::<_, u64>(0))
            .unwrap(),
        7
    );
}

#[test]
fn erasure_survives_an_embedding_failure_during_sync() {
    let f = Fixture::new();
    f.text("old-source", "repair session restored");
    let before = f
        .append(vec![Row::MemoryItem(memory(
            "erase-on-sync",
            "temporary fact",
        ))])
        .tx_seq;
    let mock = m2::Mock::start();
    let client = mock.client(1000);
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            rebuild_reader(r, &f.index, Some(&client))
        })
        .unwrap();
    f.store
        .hard_forget(100, rule("hard_forget", "memory_item", "erase-on-sync"))
        .unwrap();
    f.text("bad-new-source", "invalid dimension");
    assert!(
        f.store
            .with_search_snapshot(100, Known::Latest, |r| sync_reader(
                r,
                &f.index,
                Some(&client),
                false
            ))
            .is_err()
    );
    let conn = Connection::open(&f.index).unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT built_through_seq,forget_watermark FROM metadata",
            [],
            |r| Ok((r.get::<_, u64>(0)?, r.get::<_, u64>(1)?))
        )
        .unwrap(),
        (before, before + 1)
    );
    for table in ["memory_docs", "memory_terms", "memory_substrings"] {
        assert_eq!(
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, u64>(0))
                .unwrap(),
            0,
            "{table}"
        );
    }
}

#[test]
fn occurrence_citations_use_batched_verified_bytes_without_event_authority() {
    let f = Fixture::new();
    let quote = "synthetic original text";
    let filler = "unrelated marker ";
    let text = format!("{quote}\n{}{}", filler.repeat(1200), ".".repeat(1_500_000));
    let mut anchors = Vec::new();
    let mut memories = Vec::new();
    let mut occurrences = Vec::new();
    for suffix in ["a", "b", "c"] {
        let revision = format!("batch-source-{suffix}");
        let body = format!("{text}{suffix}");
        f.text(&revision, &body);
        for i in 0..1200 {
            let start = quote.len() + 1 + i * filler.len();
            anchors.push(Row::Anchor(Anchor {
                anchor_id: format!("unrelated-{suffix}-{i:04}"),
                revision_id: revision.clone(),
                start_byte: start,
                end_byte: start + filler.len(),
                quote_sha256: sha256(filler.as_bytes()),
            }));
        }
        anchors.push(Row::Anchor(Anchor {
            anchor_id: format!("quote-{suffix}"),
            revision_id: revision.clone(),
            start_byte: 0,
            end_byte: quote.len(),
            quote_sha256: sha256(quote.as_bytes()),
        }));
        let occurrence_id = format!("batch-occurrence-{suffix}");
        // Independent witnesses can use identical words without sharing a record identity.
        let mut witness = occurrence(&occurrence_id, &revision, quote);
        witness.record_id = format!("independent-{suffix}");
        occurrences.push(witness);
        for i in 0..14 {
            let id = format!("search-{i:02}-{suffix}");
            memories.push(Row::MemoryItem(memory(&id, "repeated synthetic claim")));
            memories.push(cite(&id, None, Some(&occurrence_id)));
        }
    }
    // Exercise an evidence anchor and repeated occurrence citations in the same batch.
    memories.push(cite("search-00-a", Some("quote-a"), None));
    f.append(anchors);
    f.store.import_records(100, occurrences).unwrap();
    let k = f.append(memories).tx_seq;
    sync(&f, Known::Latest);
    f.store
        .with_search_snapshot(100, Known::Seq(k), |reader| {
            let anchors = ["quote-a".to_owned()].into_iter().collect();
            let occurrences = [
                "batch-occurrence-a",
                "batch-occurrence-b",
                "batch-occurrence-c",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect();
            let scoped = reader.scoped(ReadScope::FactEvidence {
                anchors: &anchors,
                occurrences: &occurrences,
            })?;
            assert_eq!(scoped.anchors.keys().collect::<Vec<_>>(), ["quote-a"]);
            assert_eq!(scoped.record_occurrences.len(), 3);
            assert_eq!(scoped.revisions.len(), 3);
            assert!(scoped.events.is_empty());
            Ok(())
        })
        .unwrap();
    let query = Query {
        query: "repeated synthetic claim",
        exact_phrase: true,
        limit: 12,
        offset: 30,
        ..Default::default()
    };
    let evidence = facts(&f, 100, Known::Latest, query, true).unwrap();
    assert_eq!(hits(&evidence).len(), 12);
    assert_eq!(evidence["next_offset"], Value::Null);
    assert_eq!(
        facts(&f, 100, Known::Latest, query, false).unwrap(),
        evidence
    );
    for hit in evidence["hits"].as_array().unwrap() {
        assert_eq!(hit["evidence_status"], "evidenced");
        assert_eq!(hit["evidence"][0]["quote_sha256"], sha256(quote.as_bytes()));
    }
    let page = Query {
        limit: 2,
        offset: 0,
        ..query
    };
    let first = facts(&f, 100, Known::Latest, page, true).unwrap();
    assert_eq!(hits(&first), ["search-00-a", "search-00-b"]);
    assert_eq!(first["hits"][0]["evidence"].as_array().unwrap().len(), 2);
    assert_eq!(first["next_offset"], 2);
    // A raw citation is sufficient evidence for the memory, even with no standalone facts authority.
    assert!(
        hits(
            &facts(
                &f,
                100,
                Known::Latest,
                Query {
                    query: quote,
                    ..page
                },
                true
            )
            .unwrap()
        )
        .is_empty()
    );
    let mut rumor = event(
        "batch-rumor",
        1,
        101,
        Payload::Proposal { terms: units(7) },
        &["quote-a"],
        &[],
    );
    for row in &mut rumor {
        if let Row::Event(event) = row {
            event.epistemic_level = EpistemicLevel::Hearsay;
        }
    }
    let rumor = f.append(rumor).tx_seq;
    f.text("tombstone-proof", "synthetic correction");
    let revoked = f
        .tombstone(
            "batch-retract",
            Tombstone::SourceRevision {
                revision_id: "batch-source-b".into(),
            },
            102,
        )
        .tx_seq;
    assert_eq!(
        facts(&f, 100, Known::Latest, page, true).unwrap()["hits"][0]["object_id"],
        "search-00-b"
    );
    assert_eq!(
        hits(&facts(&f, 101, Known::Seq(rumor), page, true).unwrap()),
        ["search-00-b", "search-00-c"]
    );
    assert_eq!(
        hits(&facts(&f, 102, Known::Seq(revoked), page, true).unwrap()),
        ["search-00-c", "search-01-c"]
    );
    assert_eq!(
        hits(&facts(&f, 102, Known::Seq(k), page, true).unwrap()),
        ["search-00-a", "search-00-b"]
    );
    let unqualified = facts(&f, 102, Known::Latest, page, false).unwrap();
    assert_eq!(hits(&unqualified), ["search-00-a", "search-00-b"]);
    assert!(
        unqualified["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|hit| hit["evidence_status"] == "attributed")
    );
    f.store
        .hard_forget(
            103,
            rule("hard_forget", "source_revision", "batch-source-c"),
        )
        .unwrap();
    assert!(hits(&facts(&f, 102, Known::Latest, page, true).unwrap()).is_empty());
    assert_eq!(
        hits(&facts(&f, 102, Known::Seq(k), page, true).unwrap()),
        ["search-00-a", "search-00-b"]
    );
}

#[test]
fn facts_use_rare_word_weight_and_keep_all_frame_fallback() {
    let f = Fixture::new();
    f.append(vec![Row::MemoryItem(memory("rare", "Zirconax"))]);
    let mut common = Vec::new();
    for i in 0..32 {
        let mut item = memory(&format!("common-{i}"), "weekly meeting");
        item.body_text = Some("you told me about the weekly meeting ".repeat(32));
        common.push(Row::MemoryItem(item));
    }
    f.append(common);
    sync(&f, Known::Latest);
    let q = Query {
        query: "Could you tell me what they said about the weekly meeting with Zirconax?",
        ..Default::default()
    };
    let result = facts(&f, 100, Known::Latest, q, false).unwrap();
    assert_eq!(hits(&result)[0], "rare");
    assert_eq!(result["hits"][0]["matched_terms"], json!(["Zirconax"]));
    assert_eq!(
        result["hits"][1]["matched_terms"],
        json!(["weekly", "meeting"])
    );
    let frames = facts(
        &f,
        100,
        Known::Latest,
        Query {
            query: "you told me",
            ..q
        },
        false,
    )
    .unwrap();
    assert!(!hits(&frames).is_empty());
    assert!(
        hits(
            &facts(
                &f,
                100,
                Known::Latest,
                Query {
                    require_all_terms: true,
                    ..q
                },
                false
            )
            .unwrap()
        )
        .is_empty()
    );
}

#[test]
fn memory_batch_matches_single_bytes_and_visibility_at_one_read_point() {
    let f = Fixture::new();
    let put = |id, valid| {
        let mut item = memory(id, id);
        item.body_text = Some(format!("body for {id}"));
        item.valid_from_utc_us = Some(valid);
        f.store
            .remember(
                100,
                boatmem_store::RememberInput {
                    item: Some(item),
                    ..Default::default()
                },
            )
            .unwrap()
            .tx_seq
    };
    put("first", 90);
    put("second", 90);
    put("erased", 90);
    let pinned = put("not-yet-valid", 200).to_string();
    put("future-write", 90);
    f.store
        .hard_forget(101, rule("hard_forget", "memory_item", "erased"))
        .unwrap();
    let base = [
        "memory",
        "--db",
        path(&f.db),
        "--known-seq",
        &pinned,
        "--valid-at",
        "1970-01-01T00:00:00.000100Z",
    ];
    let run = |args: &[&str]| command(&[base.as_slice(), args].concat());
    let ids = [
        "second",
        "erased",
        "missing",
        "second",
        "future-write",
        "first",
        "not-yet-valid",
        "missing",
    ];
    let repeated = ids
        .iter()
        .flat_map(|id| ["--item-id", *id])
        .collect::<Vec<_>>();
    let batch = run(&repeated);
    let bytes = batch.stdout.clone();
    let batch = success(batch);
    assert_eq!(
        batch["missing_ids"],
        json!(["erased", "missing", "future-write", "not-yet-valid"])
    );
    assert_eq!(batch["items"].as_array().unwrap().len(), 2);
    for (i, id) in ["second", "first"].into_iter().enumerate() {
        let single = run(&["--item-id", id]);
        let payload = single.stdout.strip_suffix(b"\n").unwrap();
        assert!(bytes.windows(payload.len()).any(|w| w == payload));
        assert_eq!(batch["items"][i], success(single));
        assert_eq!(batch["items"][i]["view"], batch["view"]);
        assert_eq!(
            batch["items"][i]["item"]["body_text"],
            format!("body for {id}")
        );
    }
    let file = f._temp.path("ids.json");
    fs::write(&file, serde_json::to_vec(&ids).unwrap()).unwrap();
    assert_eq!(success(run(&["--item-ids-file", path(&file)])), batch);
    let mut cmd = cli()
        .args(base)
        .args(["--item-ids-file", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    cmd.stdin
        .take()
        .unwrap()
        .write_all(ids.join("\n").as_bytes())
        .unwrap();
    assert_eq!(success(cmd.wait_with_output().unwrap()), batch);
    assert!(
        !run(&["--scope", "synthetic", "--item-ids-file", path(&file)])
            .status
            .success()
    );
    fs::write(&file, "[1]").unwrap();
    assert!(!run(&["--item-ids-file", path(&file)]).status.success());
}
