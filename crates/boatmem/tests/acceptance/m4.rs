use super::*;
use boatmem_search::TimelineOptions;
use boatmem_store::SnoozeInput;

const QUOTE: &str = "Approved · 42 units.";
fn entity(id: &str) -> Row {
    Row::EntityRef(EntityRef {
        entity_id: id.into(),
        kind: EntityKind::Person,
    })
}
fn alias(id: &str, text: &str) -> Row {
    Row::EntityAlias(EntityAlias {
        alias_id: format!("alias-{id}"),
        entity_id: id.into(),
        alias_text: text.into(),
        scope: "global".into(),
        identity_grade: IdentityGrade::Confirmed,
        basis_anchor_id: Some("note".into()),
        effective_from_utc_us: 1,
        effective_to_utc_us: None,
    })
}
fn binding(entity: &str, revision: &str, role: EntityRole) -> Row {
    Row::OccurrenceEntity(OccurrenceEntity {
        binding_id: format!("{entity}-{revision}-{role:?}"),
        entity_id: entity.into(),
        occurrence_id: format!("occ-{revision}"),
        role,
        identity_grade: IdentityGrade::Confirmed,
        span_anchor_id: revision.into(),
        basis_anchor_ids: vec![],
        effective_from_utc_us: 1,
    })
}
fn record(f: &Fixture, rev: &str, text: &str, key: &str, topic: &str, date: Option<i64>) {
    f.text(rev, text);
    f.store
        .import_records(
            10,
            vec![RecordOccurrence {
                occurrence_id: format!("occ-{rev}"),
                revision_id: rev.into(),
                record_id: key.into(),
                source_kind: "transcript".into(),
                start_byte: 0,
                end_byte: text.len(),
                quote_sha256: sha256(text.as_bytes()),
                topics: vec![topic.into()],
                date_precision: None,
                observed_utc_us: date,
                speaker: None,
                stance: None,
            }],
        )
        .unwrap();
}
fn fixture() -> Fixture {
    let f = Fixture::new();
    record(&f, "note", QUOTE, "record", "alpha", Some(4));
    f.store
        .import_entities(
            10,
            vec![
                alias("e1", "Shared"),
                entity("e1"),
                binding("e1", "note", EntityRole::Speaker),
            ],
        )
        .unwrap();
    f
}
fn timeline(f: &Fixture, d: i64, k: Known, opts: Value) -> Value {
    f.store
        .timeline(
            d,
            k,
            "e1",
            &serde_json::from_value::<TimelineOptions>(opts).unwrap(),
        )
        .unwrap()
}
fn batch(f: &Fixture, rows: Vec<Row>) -> u64 {
    f.store.import_entities(15, rows).unwrap()
}
fn stage(f: &Fixture) -> Candidate {
    let mut rows = event(
        "approve-42",
        1,
        10,
        Payload::Decision {
            terms: DecisionAction::Approve { terms: units(42) },
        },
        &["quote"],
        &[],
    );
    for row in &mut rows {
        match row {
            Row::Event(e) => e.decision_key = "release".into(),
            Row::Claim(c) => c.decision_key = "release".into(),
            _ => {}
        }
    }
    rows.insert(
        0,
        Row::Decision(Decision {
            decision_key: "release".into(),
            topic_key: "alpha".into(),
            title: "Release quantity".into(),
        }),
    );
    f.store.submit_candidate(20,json!({"producer_namespace":"fixture","idempotency_key":"stage","target_decision_key":"release","rows":rows,"occurrence_anchors":[{"anchor_id":"quote","occurrence_id":"occ-note","exact_quote":"42 units"}],"review_summary":{"change_kind":"proposal prose","before_anchor_ids":[],"after_anchor_ids":["quote"],"gaps":[]}})).unwrap()
}
fn preview(f: &Fixture, c: &Candidate) -> Value {
    f.store
        .preview_candidate(&c.candidate_id, 30, Known::Latest)
        .unwrap()
}
fn withdraw(id: &str, target_kind: EntityAssertionTarget) -> Row {
    Row::EntityAssertionRetraction(EntityAssertionRetraction {
        retraction_id: id.into(),
        target_kind,
        effective_utc_us: 20,
        reason: "revised attribution".into(),
        basis_anchor_id: None,
    })
}

#[test]
fn frozen_v3_bundle_and_legacy_version_fences() {
    let bundle: BTreeMap<String, String> =
        strict_json(include_bytes!("../fixtures/v3-bundle.json")).unwrap();
    let dir = Temp::new();
    fs::create_dir(dir.path("blobs")).unwrap();
    for (name, bytes) in bundle {
        fs::write(dir.path(&name), bytes).unwrap();
    }
    let cp:Checkpoint="a89e1d00-ee05-40e0-a220-3e7c9a03c588:1:6771df1d11ed7d5fa745227ec6f111e8bc562aa92538212c47ccfdf718b15e68".parse().unwrap();
    let verdict = verify_bundle(&dir.0, Some(&cp));
    assert_eq!(verdict.replay, ReplayVerdict::Pass);
    assert_eq!(verdict.checkpoint, CheckpointVerdict::Matched);
    for version in 1..=3 {
        let db = dir.path(&format!("legacy-{version}.db"));
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL;CREATE TABLE store_meta(singleton,store_id,schema_version,created_utc_us);CREATE TABLE transactions(tx_seq,wall_utc_us,recorded_utc_us,prev_root,tx_root,rows_json);CREATE TABLE blobs(sha256,bytes,created_seq);").unwrap();
        conn.execute(
            "INSERT INTO store_meta VALUES(1,?,?,0)",
            rusqlite::params![cp.store_id, version],
        )
        .unwrap();
        let store = Store::open(&db).unwrap();
        assert_eq!(
            store
                .import_entities(1, vec![entity("e")])
                .unwrap_err()
                .code,
            "SCHEMA_VERSION"
        );
        assert_eq!(
            store
                .snapshot(1, Known::Latest)
                .unwrap()
                .ledger()
                .meta
                .schema_version,
            version
        );
    }
}
#[test]
fn homonyms_roles_and_retractions_replay_at_exact_watermarks() {
    let f = fixture();
    let mention = binding("e1", "note", EntityRole::Mentioned);
    let k = batch(
        &f,
        vec![
            entity("e2"),
            alias("e2", "Shared"),
            binding("e2", "note", EntityRole::Mentioned),
            mention,
        ],
    );
    let before = timeline(&f, 30, Known::Seq(k), json!({}));
    assert_eq!(before["total"], 2);
    assert_eq!(
        f.store
            .list_entities(30, Known::Seq(k), "Shared", None)
            .unwrap()["entities"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    batch(
        &f,
        vec![
            withdraw(
                "withdraw",
                EntityAssertionTarget::Binding {
                    binding_id: "e1-note-Speaker".into(),
                },
            ),
            withdraw(
                "rename",
                EntityAssertionTarget::Alias {
                    alias_id: "alias-e1".into(),
                },
            ),
        ],
    );
    let current = timeline(&f, 30, Known::Latest, json!({}));
    assert_eq!(current["total"], 1);
    assert_eq!(current["items"][0]["role"], "mentioned");
    assert_eq!(current["aliases"], json!([]));
    let historical = timeline(
        &f,
        30,
        Known::Latest,
        json!({"role":"speaker","mode":"historical_evidence"}),
    );
    assert_eq!(
        historical["items"][0]["retraction_reason"],
        "revised attribution"
    );
    assert_eq!(historical["items"][0]["retracted"], true);
    assert_eq!(timeline(&f, 30, Known::Seq(k), json!({})), before);
    assert!(!before.to_string().contains("revised attribution"));
    assert_eq!(timeline(&f, 19, Known::Latest, json!({}))["total"], 2);
    assert_eq!(f.snap(30).ledger().quote("note").unwrap(), QUOTE);
}
#[test]
fn dedup_after_visibility_sorted_dates_and_disposable_index() {
    let f = fixture();
    record(&f, "copy", QUOTE, "record", "beta", Some(4));
    record(
        &f,
        "undated",
        "No time supplied.",
        "earlier-id",
        "gamma",
        None,
    );
    let k = batch(
        &f,
        vec![
            binding("e1", "copy", EntityRole::Speaker),
            binding("e1", "undated", EntityRole::Speaker),
        ],
    );
    let original = timeline(&f, 30, Known::Seq(k), json!({}));
    assert_eq!(original["total"], 2);
    let item = &original["items"][0];
    assert_eq!(item["topics"], json!(["alpha", "beta"]));
    assert_eq!(item["occurrence_count"], 2);
    assert_eq!(item["excerpt"], QUOTE);
    assert_eq!(original["items"][1]["date_precision"], "unknown");
    f.rebuild();
    fs::remove_file(&f.index).unwrap();
    assert_eq!(original, timeline(&f, 30, Known::Seq(k), json!({})));
    assert!(!f.index.exists());
    assert_eq!(timeline(&f, 3, Known::Seq(k), json!({}))["total"], 1);
    assert_eq!(
        timeline(&f, 30, Known::Seq(k), json!({"topic":"beta"}))["items"][0]["occurrence_count"],
        1
    );
    assert_eq!(
        timeline(&f, 30, Known::Seq(k), json!({"limit":1,"offset":1}))["items"][0],
        original["items"][1]
    );
}
#[test]
fn entity_batch_is_idempotent_atomic_and_cannot_import_authority() {
    let f = fixture();
    let k = f.snap(30).view().known_seq;
    assert_eq!(
        batch(&f, vec![entity("e1"), alias("e1", "Shared"), entity("e1")]),
        k
    );
    assert_eq!(
        f.store
            .import_entities(20, vec![entity("uncommitted"), alias("e1", "Changed")])
            .unwrap_err()
            .code,
        "ENTITY_CONFLICT"
    );
    let rows = stage_rows_for_fence();
    for row in rows {
        assert!(
            f.store
                .import_entities(20, vec![entity("uncommitted"), row])
                .is_err()
        );
    }
    let Row::EntityAlias(mut a) = alias("e1", "Shared") else {
        unreachable!()
    };
    a.alias_id = "unproven".into();
    a.basis_anchor_id = None;
    assert!(
        f.store
            .import_entities(20, vec![Row::EntityAlias(a)])
            .is_err()
    );
    let Row::OccurrenceEntity(mut b) = binding("e1", "note", EntityRole::Speaker) else {
        unreachable!()
    };
    b.binding_id = "missing".into();
    b.occurrence_id = "missing".into();
    assert!(
        f.store
            .import_entities(20, vec![Row::OccurrenceEntity(b)])
            .is_err()
    );
    assert_eq!(f.snap(30).view().known_seq, k);
}
fn stage_rows_for_fence() -> Vec<Row> {
    let mut rows = event(
        "decision",
        1,
        1,
        Payload::Decision {
            terms: DecisionAction::Approve { terms: units(42) },
        },
        &["note"],
        &[],
    );
    rows.push(Row::Decision(Decision {
        decision_key: "other".into(),
        title: "test".into(),
        topic_key: "alpha".into(),
    }));
    rows.extend(event(
        "ruling",
        1,
        1,
        Payload::Ruling {
            reviewer: "reviewer".into(),
            rationale: "fixture".into(),
            scope: "alpha".into(),
            candidate_ids: vec![],
        },
        &["note"],
        &[(Relation::Resolves, "decision")],
    ));
    rows
}
#[test]
fn v4_wire_requires_explicit_levels_and_rejects_hearsay_authority() {
    let f = fixture();
    for row in stage_rows_for_fence()
        .into_iter()
        .filter(|r| matches!(r, Row::Event(_)))
    {
        let mut wire = json!({"producer_namespace":"fixture","idempotency_key":"key","target_decision_key":DECISION,"rows":[row]});
        wire["rows"][0]["record"]
            .as_object_mut()
            .unwrap()
            .remove("epistemic_level");
        assert!(
            f.store
                .submit_candidate(10, wire.clone())
                .unwrap_err()
                .message
                .contains("explicit")
        );
        wire["rows"][0]["record"]["epistemic_level"] = json!("hearsay");
        assert!(
            f.store
                .submit_candidate(10, wire)
                .unwrap_err()
                .message
                .contains("hearsay")
        );
    }
    assert!(f.snap(30).ledger().candidates.is_empty());
}
#[test]
fn occurrence_anchor_enforces_scoped_quotes_utf8_and_hash() {
    let f = Fixture::new();
    let text = "前|word word|后";
    f.text("span", text);
    f.store
        .import_records(
            10,
            vec![RecordOccurrence {
                occurrence_id: "o".into(),
                record_id: "r".into(),
                revision_id: "span".into(),
                start_byte: 4,
                end_byte: 13,
                quote_sha256: sha256(b"word word"),
                source_kind: "note".into(),
                topics: vec![],
                date_precision: None,
                observed_utc_us: None,
                speaker: None,
                stance: None,
            }],
        )
        .unwrap();
    for fields in [
        json!({"start_byte":0,"end_byte":3,"quote_sha256":sha256("前".as_bytes())}),
        json!({"start_byte":4,"end_byte":8,"quote_sha256":GENESIS}),
        json!({"exact_quote":"word"}),
        json!({"exact_quote":"后"}),
    ] {
        let mut entry = fields;
        entry["anchor_id"] = json!("a");
        entry["occurrence_id"] = json!("o");
        assert!(f.store.submit_candidate(20,json!({"producer_namespace":"test","idempotency_key":"s","occurrence_anchors":[entry]})).is_err());
    }
    let input = json!({"producer_namespace":"test","idempotency_key":"s","quote_anchors":[{"anchor_id":"a","occurrence_id":"o","exact_quote":"word","occurrence_index":1}]});
    let candidate = f.store.submit_candidate(20, input.clone()).unwrap();
    assert_eq!(candidate, f.store.submit_candidate(21, input).unwrap());
    assert!(matches!(&candidate.input.rows[0],Row::Anchor(a) if a.start_byte==9 && a.end_byte==13));
}
#[test]
fn preview_reduces_both_sides_and_retracted_evidence_blocks_approval() {
    let f = fixture();
    let c = stage(&f);
    let initial = preview(&f, &c);
    assert_eq!(initial["before_state"], Value::Null);
    assert_eq!(initial["after_state"]["authorization"], "active");
    assert_eq!(initial["after_evidence"][0]["excerpt"], "42 units");
    assert_eq!(
        initial["after_evidence"][0]["speakers"][0]["identity_grade"],
        "confirmed"
    );
    assert!(
        !initial["headline"]
            .as_str()
            .unwrap()
            .contains("proposal prose")
    );
    assert_eq!(
        timeline(&f, 30, Known::Latest, json!({"include_pending":true}))["items"][0]["pending_candidates"],
        json!([c.candidate_id])
    );
    f.text("tombstone-proof", "Correction.");
    f.tombstone("withdraw-note", revision("note"), 25);
    let read = preview(&f, &c);
    assert_eq!(read["stale_evidence"], json!(["quote"]));
    let input = review_payload(&c, None, ReviewAction::Approve);
    assert_eq!(
        f.store
            .review_fenced(30, input, read["known_seq"].as_u64())
            .unwrap_err()
            .code,
        "STALE_PRECONDITION"
    );
    assert_eq!(
        f.store
            .preview_candidate(
                &c.candidate_id,
                30,
                Known::Seq(initial["known_seq"].as_u64().unwrap())
            )
            .unwrap(),
        initial
    );
}
#[test]
fn snooze_expiry_and_two_racing_reviewers() {
    let f = fixture();
    let c = stage(&f);
    let seq = f.snap(30).view().known_seq;
    f.store
        .snooze_candidate(
            21,
            SnoozeInput {
                candidate_id: c.candidate_id.clone(),
                reviewer: "human".into(),
                candidate_digest: c.payload_sha256.clone(),
                expected_head_seq: seq,
                until_utc_us: 40,
                rationale: None,
            },
        )
        .unwrap();
    let s = f.snap(30);
    assert!(s.ledger().candidate_review(&c.candidate_id).is_none());
    assert_eq!(s.ledger().snoozed_until(&c.candidate_id, 39), Some(40));
    assert_eq!(s.ledger().snoozed_until(&c.candidate_id, 40), None);
    let active = f.store.review_queue(39).unwrap();
    let expired = f.store.review_queue(40).unwrap();
    assert_eq!(active["pending"], json!([]));
    assert_eq!(expired["snoozed"], json!([]));
    assert_eq!(expired["pending"][0]["candidate_id"], c.candidate_id);
    let input = review_payload(&c, None, ReviewAction::Approve);
    assert_eq!(
        f.store
            .review_fenced(30, input.clone(), Some(seq))
            .unwrap_err()
            .code,
        "STALE_PRECONDITION"
    );
    let start = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let attempt = || {
            start.wait();
            f.store.review_fenced(30, input.clone(), Some(seq + 1))
        };
        let other = scope.spawn(attempt);
        [attempt(), other.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results.into_iter().find_map(|r| r.err()).unwrap().code,
        "STALE_PRECONDITION"
    );
    assert_eq!(f.snap(30).ledger().reviews.len(), 1);
}
#[test]
fn shared_entity_single_topic_export_has_no_foreign_bytes() {
    let f = fixture();
    record(
        &f,
        "foreign-revision",
        "FOREIGN-RECORD-CONTENT",
        "foreign-record",
        "private-topic-fixture",
        Some(4),
    );
    let mut name = alias("e1", "FOREIGN-ALIAS-MARKER");
    if let Row::EntityAlias(a) = &mut name {
        a.alias_id = "foreign-alias".into();
        a.scope = "source:foreign-revision".into();
    }
    batch(
        &f,
        vec![name, binding("e1", "foreign-revision", EntityRole::Speaker)],
    );
    let c = stage(&f);
    f.store
        .review(20, review_payload(&c, None, ReviewAction::Approve))
        .unwrap();
    let topic = TopicSpec {
        topic_key: "alpha".into(),
        decision_keys: vec![],
    };
    let policy = CoveragePolicy::default();
    let seal = boatmem_compile::seal_topic(&f.store, 30, None, &topic, &policy, false).unwrap();
    let dir = f._temp.path("scoped");
    success(command(&[
        "export",
        "--db",
        path(&f.db),
        "--out",
        path(&dir),
        "--scope",
        "topic",
        "--seal-seq",
        &seal.seq.to_string(),
    ]));
    fn scan(p: &Path) {
        for entry in fs::read_dir(p).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path)
            } else {
                let text = fs::read_to_string(&path).unwrap();
                for needle in [
                    "FOREIGN-",
                    "foreign-revision",
                    "private-topic-fixture",
                    "foreign-alias",
                    "occ-foreign",
                ] {
                    assert!(
                        !text.contains(needle),
                        "foreign content in {}",
                        path.display()
                    );
                }
            }
        }
    }
    scan(&dir);
    assert_eq!(
        verify_bundle(&dir, Some(&seal)).checkpoint,
        CheckpointVerdict::Matched
    );
}
#[test]
fn web_preview_snooze_cas_and_committed_dossier_timeline_readback() {
    let f = fixture();
    let c = stage(&f);
    let mut server = Process(
        cli()
            .args(["serve-web", "--db", path(&f.db), "--bind", "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut startup = String::new();
    BufReader::new(server.0.stderr.take().unwrap())
        .read_line(&mut startup)
        .unwrap();
    let origin = startup.trim().strip_prefix("Web review ").unwrap();
    let addr = origin.strip_prefix("http://").unwrap();
    let api = |route: &str, body: Value, code: &str| {
        let response = http(addr, addr, route, Some(&body), Some(origin));
        let (header, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(header.contains(code), "{response}");
        strict_json::<Value>(body.as_bytes()).unwrap()
    };
    let view = || {
        api(
            "/api/review/preview",
            json!({"candidate_id":c.candidate_id}),
            "200 OK",
        )
    };
    let p = view();
    let input = |v: &Value| json!({"candidate_id":c.candidate_id,"reviewer":"human","action":"approve","note":"verified","reviewed_payload_sha256":v["cas_tokens"]["candidate_digest"],"expected_target_head":v["cas_tokens"]["expected_target_head"],"expected_head_seq":v["cas_tokens"]["expected_head_seq"]});
    let until = boatmem_store::now() + 86400000000;
    api(
        "/api/review/snooze",
        json!({"candidate_id":c.candidate_id,"candidate_digest":c.payload_sha256,"reviewer":"human","expected_head_seq":p["known_seq"],"until_utc_us":until}),
        "200 OK",
    );
    assert_eq!(
        api("/api/review", input(&p), "409")["code"],
        "STALE_PRECONDITION"
    );
    let p = view();
    let queue = api("/api/review/queue", json!({}), "200 OK");
    assert_eq!(queue["pending"], json!([]));
    assert_eq!(queue["snoozed"][0]["candidate_id"], c.candidate_id);
    assert_eq!(p["snoozed_until_utc_us"], until);
    let source = api(
        "/api/review/source",
        json!({"anchor_id":"quote","candidate_id":c.candidate_id,"valid_at_utc_us":p["valid_at_utc_us"],"known_seq":p["known_seq"]}),
        "200 OK",
    );
    assert_eq!(source["excerpt"], QUOTE);
    let barrier = std::sync::Barrier::new(2);
    let request = input(&p);
    let replies = std::thread::scope(|threads| {
        let send = || {
            barrier.wait();
            http(addr, addr, "/api/review", Some(&request), Some(origin))
        };
        let other = threads.spawn(send);
        [send(), other.join().unwrap()]
    });
    assert_eq!(
        replies
            .iter()
            .filter(|r| r.contains("409") && r.contains("STALE_PRECONDITION"))
            .count(),
        1
    );
    let success_reply = replies
        .iter()
        .find(|r| r.starts_with("HTTP/1.1 200"))
        .unwrap();
    let result: Value =
        strict_json(success_reply.split_once("\r\n\r\n").unwrap().1.as_bytes()).unwrap();
    let seq = result["committed_seq"].as_u64().unwrap();
    let dossier = api(
        "/api/compile",
        json!({"topic_key":"alpha","known_seq":seq}),
        "200 OK",
    );
    let timeline = api(
        "/api/timeline",
        json!({"entity_id":"e1","known_seq":seq,"include_pending":true}),
        "200 OK",
    );
    assert_eq!(timeline["snapshot_root"], result["snapshot_root"]);
    assert_eq!(dossier["snapshot_root"], result["snapshot_root"]);
    assert!(dossier["dossier"].as_str().unwrap().contains("42 units"));
    assert_eq!(timeline["items"][0]["events"][0]["event_id"], "approve-42");
    assert_eq!(timeline["items"][0]["pending_candidates"], json!([]));
    let snapshot = f.store.snapshot(30, Known::Seq(seq)).unwrap();
    let tx = snapshot.ledger().transactions.last().unwrap();
    let tables: Vec<_> = tx
        .rows
        .iter()
        .map(|r| json!(r)["table"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        tables,
        ["anchor", "decision", "claim", "event", "evidence", "review"]
    );
    assert_eq!(p["after_state"], dossier["manifest"]["states"][0]);
    let out = f._temp.path("compiled");
    let receipt = success(command(&[
        "compile",
        "--db",
        path(&f.db),
        "--topic",
        "alpha",
        "--known-seq",
        &seq.to_string(),
        "--valid-at",
        "2026-01-01T00:00:00Z",
        "--out",
        path(&out),
    ]));
    assert_eq!(receipt["snapshot_root"], result["snapshot_root"]);
    assert!(
        fs::read_to_string(out.join("dossier.md"))
            .unwrap()
            .contains("42 units")
    );
}

#[test]
fn cli_and_mcp_share_entity_resolution_and_preserve_five_tools() {
    let f = fixture();
    let data = f._temp.path("entities.json");
    fs::write(
        &data,
        canonical(&vec![entity("e2"), alias("e2", "Shared")]).unwrap(),
    )
    .unwrap();
    let db = path(&f.db);
    success(command(&[
        "import-entities",
        "--db",
        db,
        "--file",
        path(&data),
    ]));
    let listing = success(command(&[
        "entities", "--db", db, "--query", "Shared", "--kind", "person",
    ]));
    assert_eq!(listing["entities"].as_array().unwrap().len(), 2);
    let d = "2026-01-01T00:00:00Z";
    let cli_result = success(command(&[
        "timeline",
        "--db",
        db,
        "--entity-id",
        "e1",
        "--role",
        "speaker",
        "--grade",
        "confirmed",
        "--topic",
        "alpha",
        "--valid-at",
        d,
    ]));
    let call = |id, name, args| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}});
    let messages = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        call(
            3,
            "search",
            json!({"entity_id":"e1","valid_at":d,"role":"speaker","identity_grade":"confirmed","topic":"alpha"}),
        ),
        call(4, "search", json!({"entity_query":"Shared"})),
        call(5, "search", json!({"query":"Shared","entity_id":"e1"})),
        call(6, "snooze", json!({})),
        call(
            7,
            "submit_candidate",
            json!({"producer_namespace":"fixture","idempotency_key":"wire","occurrence_anchors":[{"anchor_id":"slice","occurrence_id":"occ-note","start_byte":0,"end_byte":8,"quote_sha256":sha256(b"Approved")}],"review_summary":{"change_kind":"attach","before_anchor_ids":[],"after_anchor_ids":["slice"],"gaps":[]}}),
        ),
    ];
    let server = boatmem_mcp::Server::new(f.store.clone(), &f.index);
    let mut out = Vec::new();
    server
        .serve(
            messages
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                .as_bytes(),
            &mut out,
        )
        .unwrap();
    let responses: Vec<Value> = out
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|v| strict_json(v).unwrap())
        .collect();
    assert_eq!(responses[1]["result"]["tools"].as_array().unwrap().len(), 5);
    assert_eq!(responses[2]["result"]["structuredContent"], cli_result);
    assert_eq!(
        responses[3]["result"]["structuredContent"]["entities"],
        listing["entities"]
    );
    assert_eq!(responses[4]["result"]["isError"], true);
    assert_eq!(responses[5]["result"]["isError"], true);
    let id = responses[6]["result"]["structuredContent"]["candidate_id"]
        .as_str()
        .unwrap();
    let preview = success(command(&[
        "review",
        "preview",
        "--db",
        db,
        "--candidate-id",
        id,
    ]));
    let digest = preview["cas_tokens"]["candidate_digest"].as_str().unwrap();
    let seq = preview["known_seq"].to_string();
    let snoozed = success(command(&[
        "review",
        "snooze",
        "--db",
        db,
        "--candidate-id",
        id,
        "--digest",
        digest,
        "--reviewer",
        "reviewer",
        "--until",
        "2099-01-01T00:00:00Z",
        "--expected-head-seq",
        &seq,
    ]));
    let old = command(&[
        "review",
        "reject",
        "--db",
        db,
        "--candidate-id",
        id,
        "--digest",
        digest,
        "--reviewer",
        "reviewer",
        "--expected-head-seq",
        &seq,
    ]);
    assert!(!old.status.success());
    assert!(String::from_utf8_lossy(&old.stderr).contains("STALE_PRECONDITION"));
    success(command(&[
        "review",
        "reject",
        "--db",
        db,
        "--candidate-id",
        id,
        "--digest",
        digest,
        "--reviewer",
        "reviewer",
        "--expected-head-seq",
        &snoozed["committed_seq"].to_string(),
    ]));
}
#[test]
fn future_alias_and_retracted_proof_do_not_leak_across_snapshots() {
    let f = fixture();
    f.text("proof", "Confirmation evidence.");
    let Row::OccurrenceEntity(mut b) = binding("e1", "note", EntityRole::Mentioned) else {
        unreachable!()
    };
    b.basis_anchor_ids = vec!["proof".into()];
    let k = batch(&f, vec![Row::OccurrenceEntity(b)]);
    let Row::EntityAlias(mut a) = alias("e1", "Later alias") else {
        unreachable!()
    };
    a.alias_id = "rename".into();
    a.effective_from_utc_us = 25;
    a.effective_to_utc_us = Some(50);
    batch(&f, vec![Row::EntityAlias(a)]);
    f.text("tombstone-proof", "Withdrawal evidence.");
    f.tombstone("withdraw-proof", revision("proof"), 23);
    assert!(
        !timeline(&f, 30, Known::Seq(k), json!({}))
            .to_string()
            .contains("Later alias")
    );
    assert!(
        !timeline(&f, 24, Known::Latest, json!({}))
            .to_string()
            .contains("Later alias")
    );
    assert!(
        timeline(&f, 25, Known::Latest, json!({}))
            .to_string()
            .contains("Later alias")
    );
    assert!(
        !timeline(&f, 50, Known::Latest, json!({}))
            .to_string()
            .contains("Later alias")
    );
    assert_eq!(
        timeline(&f, 30, Known::Latest, json!({"role":"mentioned"}))["total"],
        0
    );
    assert_eq!(
        timeline(
            &f,
            30,
            Known::Latest,
            json!({"role":"mentioned","mode":"historical_evidence"})
        )["items"][0]["retraction_reason"],
        "synthetic correction"
    );
    assert_eq!(
        timeline(&f, 30, Known::Latest, json!({"role":"speaker"}))["total"],
        1
    );
}

#[test]
fn cross_revision_span_and_utf8_split_are_rejected_atomically() {
    let f = fixture();
    record(&f, "copy", QUOTE, "r2", "beta", None);
    let Row::OccurrenceEntity(mut b) = binding("e1", "copy", EntityRole::Speaker) else {
        unreachable!()
    };
    b.span_anchor_id = "note".into();
    assert!(
        f.store
            .import_entities(10, vec![Row::OccurrenceEntity(b)])
            .is_err()
    );
    let a = Anchor {
        anchor_id: "broken".into(),
        revision_id: "note".into(),
        start_byte: 0,
        end_byte: 10,
        quote_sha256: sha256(&QUOTE.as_bytes()[..10]),
    };
    assert!(
        f.store
            .import_entities(10, vec![entity("uncommitted"), Row::Anchor(a)])
            .is_err()
    );
    assert!(!f.snap(30).ledger().entities.contains_key("uncommitted"));
}

#[test]
fn randomized_v5_read_watermarks_match_offline_replay() {
    let f = fixture();
    let candidate = stage(&f);
    let staged = f.snap(30).view().known_seq;
    f.store
        .snooze_candidate(
            21,
            SnoozeInput {
                candidate_id: candidate.candidate_id.clone(),
                candidate_digest: candidate.payload_sha256.clone(),
                reviewer: "fixture-owner".into(),
                until_utc_us: 39,
                expected_head_seq: staged,
                rationale: None,
            },
        )
        .unwrap();
    f.store
        .approve_candidate(
            22,
            ReviewInput {
                candidate_id: candidate.candidate_id.clone(),
                reviewer: "fixture-owner".into(),
                action: ReviewAction::Approve,
                reviewed_payload_sha256: candidate.payload_sha256.clone(),
                expected_target_head: None,
                note: "synthetic approval".into(),
            },
            Some(staged + 1),
        )
        .unwrap();
    record(&f, "forward", QUOTE, "record", "beta", Some(6));
    batch(
        &f,
        vec![
            binding("e1", "forward", EntityRole::Mentioned),
            withdraw(
                "revised-first",
                EntityAssertionTarget::Binding {
                    binding_id: "e1-note-Speaker".into(),
                },
            ),
        ],
    );
    f.text("tombstone-proof", "Synthetic correction receipt");
    f.tombstone(
        "source-withdrawal",
        Tombstone::SourceRevision {
            revision_id: "note".into(),
        },
        27,
    );
    batch(
        &f,
        vec![withdraw(
            "alias-revision",
            EntityAssertionTarget::Alias {
                alias_id: "alias-e1".into(),
            },
        )],
    );
    rebuild(&f.snap(80), &f.index).unwrap();
    let max = f.snap(80).view().known_seq;
    let mut rng = 0xa076_1d64_78bd_642f_u64;
    let mut distinct = std::collections::BTreeSet::new();
    for i in 0..96 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let k = rng % (max + 1);
        let d = ((rng >> 26) % 60) as i64;
        distinct.insert((d, k));
        let known = Known::Seq(k);
        let replay = f.store.snapshot(d, known).unwrap();
        assert_eq!(
            f.store.list_entities(d, known, "", None).unwrap(),
            boatmem_search::list_entities(&replay, "", None).unwrap(),
            "D={d} K={k}"
        );
        let options = TimelineOptions {
            include_pending: i % 2 == 0,
            mode: if i % 2 == 0 {
                Mode::Current
            } else {
                Mode::HistoricalEvidence
            },
            ..Default::default()
        };
        match (
            f.store.timeline(d, known, "e1", &options),
            boatmem_search::timeline(&replay, "e1", &options),
        ) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "D={d} K={k}"),
            (Err(a), Err(b)) => assert_eq!(a.code, b.code, "D={d} K={k}"),
            (a, b) => panic!("timeline mismatch D={d} K={k}: {a:?} vs {b:?}"),
        }
        for key in [DECISION, "release"] {
            match (
                f.store.get_state(d, known, key),
                as_of(replay.ledger(), key, d, k),
            ) {
                (Ok((view, state, head)), Ok(expected)) => {
                    assert_eq!(&view, replay.view());
                    assert_eq!(state, expected, "D={d} K={k} decision={key}");
                    assert_eq!(head, replay.ledger().target_head(key));
                }
                (Err(a), Err(b)) => assert_eq!(a.code, b.code),
                (a, b) => panic!("state mismatch D={d} K={k}: {a:?} vs {b:?}"),
            }
        }
        f.store
            .with_search_snapshot(d, known, |r| {
                let hot = r.scoped(ReadScope::Candidate(&candidate.candidate_id))?;
                let snoozes = |l: &Ledger| {
                    l.candidate_snoozes
                        .values()
                        .map(|row| (row.seq, row.value.clone()))
                        .collect::<Vec<_>>()
                };
                assert_eq!(snoozes(&hot), snoozes(replay.ledger()));
                Ok(())
            })
            .unwrap();
        let query = Query {
            query: "Approved 42",
            mode: options.mode,
            ..Default::default()
        };
        let hits = |r: &dyn SearchRead| {
            boatmem_search::search_records(
                r,
                &f.index,
                query,
                boatmem_search::QueryMode::Terms,
                None,
                |seq| f.store.root_at(seq),
                None,
            )
        };
        assert_eq!(
            json!(f.store.with_search_snapshot(d, known, |r| hits(r)).unwrap()),
            json!(hits(&replay).unwrap()),
            "D={d} K={k}"
        );
    }
    assert!(distinct.len() >= 50);
}
