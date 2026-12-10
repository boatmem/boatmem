use super::*;
use boatmem_store::CortexQuery;
use phase1a::{cite, memory, occurrence, rule};
const CANARY: &str = "private-violet-needle-7319";
fn turn(f: &Fixture, id: &str, text: &str, topic: &str, observed: Option<i64>) -> u64 {
    f.text(id, text);
    let mut o = occurrence(&format!("turn-{id}"), id, text);
    o.topics = vec![topic.into()];
    o.observed_utc_us = observed;
    f.store.import_records(100, vec![o]).unwrap()
}
fn tree(f: &Fixture, side: &Path, k: Known) -> Value {
    f.store
        .cortex_tree(side, 200, k, &CortexQuery::default())
        .unwrap()
}
fn contains(path: &Path, text: &str) -> bool {
    fs::read(path)
        .unwrap()
        .windows(text.len())
        .any(|b| b == text.as_bytes())
}
#[test]
fn hard_forget_scrubs_revision_occurrence_and_late_anchor_without_touching_other_paths() {
    for kind in ["source_revision", "occurrence", "fingerprint"] {
        let f = Fixture::new();
        let side = f._temp.path("cortex.db");
        turn(&f, "other", "surviving branch", "other", None);
        let k = turn(&f, "secret", CANARY, "private", Some(90));
        f.store.cortex_sync(&side).unwrap();
        let before = tree(&f, &side, Known::Latest);
        assert!(contains(&side, CANARY));
        assert!(before.to_string().contains(CANARY));
        let mut deny = rule(
            "hard_forget",
            kind,
            if kind == "occurrence" {
                "turn-secret"
            } else {
                "secret"
            },
        );
        if kind == "fingerprint" {
            f.append(vec![
                Row::Anchor(Anchor {
                    anchor_id: "inner".into(),
                    revision_id: "secret".into(),
                    start_byte: 8,
                    end_byte: 14,
                    quote_sha256: sha256(b"violet"),
                }),
                Row::MemoryItem(memory("retired", "retired")),
            ]);
            deny = rule("hard_forget", "memory_item", "retired");
            deny.fingerprint_sha256 = Some(sha256(b"violet"));
        }
        f.store.hard_forget(120, deny).unwrap();
        let stale = tree(&f, &side, Known::Seq(k));
        assert_eq!(stale["cortex_status"], "stale_forget_barrier");
        assert!(!stale.to_string().contains(CANARY));
        assert_eq!(stale["nodes"], json!([]));
        assert_eq!(
            stale["uncompiled_tail"]["first_occurrence_id"],
            "turn-other"
        );
        let receipt = f.store.cortex_sync(&side).unwrap();
        assert_eq!(receipt["recomputed_nodes"], 4);
        assert!(!contains(&side, CANARY));
        let wal = side.with_extension("db-wal");
        assert!(!wal.exists() || fs::metadata(wal).unwrap().len() == 0);
        assert_eq!(f.store.cortex_verify(&side).unwrap()["verified"], true);
        let survivors: Vec<_> = before["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["target_key"] == "other")
            .collect();
        assert_eq!(tree(&f, &side, Known::Latest)["nodes"], json!(survivors));
    }
}
#[test]
fn incremental_calendar_tree_and_visible_uncompiled_tail_replay_exactly() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    let d = time("2026-04-30T12:00:00Z").unwrap();
    let day = 86_400_000_000;
    let k = turn(&f, "a", "April text", "topic", Some(d));
    f.store.cortex_sync(&side).unwrap();
    turn(&f, "b", "May text", "topic", Some(d + day));
    turn(&f, "c", "May later", "topic", Some(d + day + 1));
    let q = CortexQuery::default();
    let tail = &f
        .store
        .cortex_tree(&side, d + day, Known::Latest, &q)
        .unwrap()["uncompiled_tail"];
    assert_eq!(tail["session_count"], 1);
    assert_eq!(tail["first_occurrence_id"], "turn-b");
    assert_eq!(tail["last_occurrence_id"], "turn-b");
    let receipt = f.store.cortex_sync(&side).unwrap();
    assert_eq!(receipt["recomputed_nodes"], 4);
    let past = f
        .store
        .cortex_tree(&side, i64::MAX, Known::Seq(k), &q)
        .unwrap();
    assert_eq!(past["nodes"].as_array().unwrap().len(), 4);
    assert!(!past.to_string().contains("May"));
    let mixed = f
        .store
        .cortex_tree(&side, d + day, Known::Latest, &q)
        .unwrap();
    assert_eq!(mixed["cortex_status"], "stale_forget_barrier");
    assert!(!mixed.to_string().contains("May later"));
    assert_eq!(
        f.store.cortex_verify(&side).unwrap()["tree_root_hash"],
        receipt["tree_root_hash"]
    );
    fs::remove_file(&side).unwrap();
    assert_eq!(
        f.store.cortex_sync(&side).unwrap()["tree_root_hash"],
        receipt["tree_root_hash"]
    );
    let bad = rusqlite::Connection::open(&side).unwrap();
    bad.execute("UPDATE cortex_minimal_support SET end_byte=end_byte+1", [])
        .unwrap();
    drop(bad);
    assert!(f.store.cortex_verify(&side).is_err());
}
#[test]
fn erasable_turns_never_reach_summarizer_or_sidecar() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    let input = SourceInput {
        namespace: "test".into(),
        upstream_object_id: "sensitive".into(),
        upstream_version: None,
        media_type: "text/plain".into(),
        parent_revision_id: None,
        bytes: CANARY.as_bytes().to_vec(),
    };
    let rev = f
        .store
        .ingest_erasable(100, &input, "private", vec![])
        .unwrap();
    f.store
        .import_records(100, vec![occurrence("private", &rev.revision_id, CANARY)])
        .unwrap();
    let receipt = success(command(&[
        "cortex",
        "sync",
        "--db",
        path(&f.db),
        "--cortex",
        path(&side),
    ]));
    assert_eq!(receipt["skipped_erasable_count"], 1);
    assert_eq!(receipt["recomputed_nodes"], 0);
    assert!(!contains(&side, CANARY));
    assert_eq!(
        success(command(&[
            "cortex",
            "verify",
            "--db",
            path(&f.db),
            "--cortex",
            path(&side)
        ]))["verified"],
        true
    );
}
#[test]
fn packet_hydrates_only_visible_memory_item_coordinates_and_profiles_isolate_tree() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    let k = turn(&f, "doc", CANARY, "topic", None);
    f.append(vec![
        Row::MemoryItem(memory("memo", "unique-query-token")),
        cite("memo", None, Some("turn-doc")),
    ]);
    phase1a::sync(&f, Known::Latest);
    f.store.cortex_sync(&side).unwrap();
    let packet = || {
        success(command(&[
            "compile-evidence",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
            "--cortex",
            path(&side),
            "--query",
            "unique-query-token",
            "--limit",
            "1",
            "--window-turns",
            "0",
        ]))
    };
    let p = packet();
    assert_eq!(p["hits"][0]["object_kind"], "memory_item");
    assert_eq!(p["coverage_receipt"]["hydrated_turns"], 1);
    assert_eq!(p["verbatim_evidence"][0]["text"], CANARY);
    assert_eq!(p["cortex_overview"]["cortex_status"], "ready");
    assert_eq!(p["uncompiled_tail"]["occurrence_count"], 0);
    let call = json!({"name":"cortex_tree","arguments":{"known_seq":k,"level":"leaf_day"}});
    for profile in ["legacy", "reflection-worker"] {
        let res = p2::serve_mcp(&f, profile, std::slice::from_ref(&call));
        assert_eq!(res[1]["result"]["tools"].as_array().unwrap().len(), 5);
        assert_eq!(
            res[2]["result"]["structuredContent"]["code"],
            "UNKNOWN_TOOL"
        );
    }
    let unattached = p2::serve_mcp_options(&f, "agent", std::slice::from_ref(&call), &[]);
    assert!(
        unattached[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["name"] != "cortex_tree")
    );
    assert_eq!(
        unattached[2]["result"]["structuredContent"]["code"],
        "UNKNOWN_TOOL"
    );
    let agent = p2::serve_mcp_options(&f, "agent", &[call], &["--cortex", path(&side)]);
    assert_eq!(
        agent[2]["result"]["structuredContent"]["nodes"][0]["level"],
        "leaf_day"
    );
    f.store
        .hard_forget(120, rule("hard_forget", "occurrence", "turn-doc"))
        .unwrap();
    let p = packet();
    assert!(!p.to_string().contains(CANARY));
    assert_eq!(p["coverage_receipt"]["hydrated_turns"], 0);
}

#[test]
fn late_anchor_after_compilation_rechecks_every_read_input_and_rebuilds_shared_segment() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    let mut ids = Vec::new();
    // The middle occurrence is deliberately absent from the four minimal-support highlights.
    for (i, text) in [
        "first",
        "second alpha bravo charlie delta 2024",
        "third echo foxtrot golf hotel 2025",
        CANARY,
        "last",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("doc{i}");
        turn(&f, &id, text, "one", Some(90));
        ids.push(id);
    }
    f.append(vec![Row::MemoryItem(memory("retired", "retired"))]);
    let mut deny = rule("hard_forget", "memory_item", "retired");
    deny.fingerprint_sha256 = Some(sha256(b"violet"));
    f.store.hard_forget(120, deny).unwrap();
    let initial = f.store.cortex_sync(&side).unwrap();
    let pin = initial["compiled_through_seq"].as_u64().unwrap();
    let db = rusqlite::Connection::open(&side).unwrap();
    assert_eq!(db.query_row("SELECT count(*) FROM cortex_read_inputs WHERE input_kind='occurrence' AND input_id='turn-doc3'",[],|row|row.get::<_,u32>(0)).unwrap(),4);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM cortex_minimal_support WHERE occurrence_id='turn-doc3'",
            [],
            |row| row.get::<_, u32>(0)
        )
        .unwrap(),
        0
    );
    drop(db);
    f.append(vec![Row::Anchor(Anchor {
        anchor_id: "late-inner".into(),
        revision_id: ids[3].clone(),
        start_byte: 8,
        end_byte: 14,
        quote_sha256: sha256(b"violet"),
    })]);
    // No new forget rule: watermark equality alone would incorrectly disclose the old aggregate.
    let blocked = tree(&f, &side, Known::Seq(pin));
    assert_eq!(blocked["cortex_status"], "stale_forget_barrier");
    assert_eq!(blocked["nodes"], json!([]));
    let receipt = f.store.cortex_sync(&side).unwrap();
    assert_eq!(receipt["recomputed_nodes"], 4);
    assert_eq!(receipt["forget_watermark"], initial["forget_watermark"]);
    assert!(f.store.cortex_verify(&side).is_ok());
    let current = tree(&f, &side, Known::Latest);
    for n in current["nodes"].as_array().unwrap() {
        assert_eq!(n["payload"]["occurrence_count"], 4);
    }
}

#[test]
fn stale_audit_schema_and_prefix_handle_recovery_without_repurposing_other_stores() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    turn(&f, "a", "visible", "topic", None);
    f.append(vec![Row::MemoryItem(memory("m", "audit-target"))]);
    let first = f.store.cortex_sync(&side).unwrap();
    let seq = first["compiled_through_seq"].as_u64().unwrap();
    f.store
        .audit_retract_memory(101, rule("audit_retract", "memory_item", "m"))
        .unwrap();
    assert_eq!(
        tree(&f, &side, Known::Seq(seq))["cortex_status"],
        "stale_forget_barrier"
    );
    assert_eq!(f.store.cortex_sync(&side).unwrap()["recomputed_nodes"], 0);
    let other = Fixture::new();
    assert!(other.store.cortex_sync(&side).is_err());
    assert!(f.store.cortex_sync(&f.db).is_err());
    for mutation in [
        "UPDATE cortex_meta SET ledger_root='unrelated-root'",
        "ALTER TABLE cortex_nodes ADD COLUMN obsolete TEXT",
    ] {
        rusqlite::Connection::open(&side)
            .unwrap()
            .execute_batch(mutation)
            .unwrap();
        let receipt = f.store.cortex_sync(&side).unwrap();
        assert_eq!(receipt["rebuilt"], true);
        assert_eq!(receipt["tree_root_hash"], first["tree_root_hash"]);
        assert!(f.store.cortex_verify(&side).is_ok());
    }
}

#[test]
fn pinned_sidecar_reader_requires_a_successful_checkpoint_on_retry() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    turn(&f, "secret", CANARY, "one", None);
    f.store.cortex_sync(&side).unwrap();
    let reader = rusqlite::Connection::open(&side).unwrap();
    reader
        .execute_batch("BEGIN; SELECT * FROM cortex_nodes;")
        .unwrap();
    turn(&f, "new", "Ordinary incremental change.", "one", Some(110));
    f.append(vec![
        Row::EntityRef(EntityRef {
            entity_id: "session:updated".into(),
            kind: EntityKind::Other,
        }),
        Row::OccurrenceEntity(OccurrenceEntity {
            binding_id: "session-binding".into(),
            entity_id: "session:updated".into(),
            occurrence_id: "turn-secret".into(),
            role: EntityRole::Mentioned,
            identity_grade: IdentityGrade::Confirmed,
            span_anchor_id: "secret".into(),
            basis_anchor_ids: vec![],
            effective_from_utc_us: 0,
        }),
    ]);
    let receipt = f.store.cortex_sync(&side).unwrap();
    assert_eq!(receipt["checkpoint"], "busy");
    assert_eq!(
        receipt["compiled_through_seq"].as_u64(),
        Some(f.snap(130).view().known_seq)
    );
    f.store
        .hard_forget(120, rule("hard_forget", "source_revision", "secret"))
        .unwrap();
    assert!(
        f.store
            .cortex_sync(&side)
            .unwrap_err()
            .message
            .contains("checkpoint")
    );
    assert!(
        f.store
            .cortex_sync(&side)
            .unwrap_err()
            .message
            .contains("checkpoint")
    );
    assert!(f.store.cortex_verify(&side).is_err());
    assert!(!tree(&f, &side, Known::Latest).to_string().contains(CANARY));
    reader.execute_batch("ROLLBACK").unwrap();
    drop(reader);
    assert_eq!(f.store.cortex_sync(&side).unwrap()["recomputed_nodes"], 0);
    assert!(f.store.cortex_verify(&side).is_ok());
    assert!(!contains(&side, CANARY));

    // A clean scrub with no pinned reader must clear the strict-checkpoint marker so a
    // subsequent ordinary incremental sync degrades cleanly to "busy" when a reader pins WAL.
    turn(&f, "secret2", "SECOND-CANARY", "two", Some(140));
    f.store.cortex_sync(&side).unwrap();
    f.store
        .hard_forget(150, rule("hard_forget", "source_revision", "secret2"))
        .unwrap();
    let scrubbed = f.store.cortex_sync(&side).unwrap();
    assert_eq!(scrubbed["checkpoint"], "complete");
    assert!(f.store.cortex_verify(&side).is_ok());

    let reader2 = rusqlite::Connection::open(&side).unwrap();
    reader2
        .execute_batch("BEGIN; SELECT * FROM cortex_nodes;")
        .unwrap();
    turn(
        &f,
        "after-scrub",
        "Ordinary post-scrub turn.",
        "two",
        Some(160),
    );
    let busy = f.store.cortex_sync(&side).unwrap();
    assert_eq!(busy["checkpoint"], "busy");
    reader2.execute_batch("ROLLBACK").unwrap();
    drop(reader2);
}

#[test]
fn erased_erasable_digest_scrubs_matching_plaintext_member_on_incremental_sync() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    // Plaintext revision T contains turn X plus extra text so E can hold exact bytes X separately.
    let prefix = "header: ";
    let full = format!("{prefix}{CANARY}");
    f.text("plain", &full);
    let mut occ = occurrence("turn-x", "plain", CANARY);
    occ.start_byte = prefix.len();
    occ.end_byte = full.len();
    occ.topics = vec!["shared".into()];
    occ.observed_utc_us = Some(90);
    f.store.import_records(100, vec![occ]).unwrap();
    turn(&f, "keep", "surviving branch", "keep", Some(90));
    f.store.cortex_sync(&side).unwrap();
    assert!(contains(&side, CANARY));

    // Ingest an erasable revision E whose bytes equal X, then hard-forget E.
    let erasable_rev = f
        .store
        .ingest_erasable(
            110,
            &SourceInput {
                namespace: "test".into(),
                upstream_object_id: "erasable-dup".into(),
                upstream_version: None,
                media_type: "text/plain".into(),
                parent_revision_id: None,
                bytes: CANARY.as_bytes().to_vec(),
            },
            "private",
            vec![],
        )
        .unwrap();
    f.store
        .hard_forget(
            120,
            rule("hard_forget", "source_revision", &erasable_rev.revision_id),
        )
        .unwrap();

    // Before sync: fail-closed read barrier hides CANARY.
    let stale = tree(&f, &side, Known::Latest);
    assert_eq!(stale["cortex_status"], "stale_forget_barrier");
    assert!(!stale.to_string().contains(CANARY));

    // Incremental sync must pick up the erased digest, physically scrub CANARY, and match fresh rebuild.
    let inc = f.store.cortex_sync(&side).unwrap();
    assert_eq!(inc["rebuilt"], false);
    assert_eq!(inc["recomputed_nodes"], 4);
    assert!(!contains(&side, CANARY));
    let verified = f.store.cortex_verify(&side).unwrap();
    assert_eq!(verified["verified"], true);

    let fresh_side = f._temp.path("cortex-fresh.db");
    let fresh = f.store.cortex_sync(&fresh_side).unwrap();
    assert_eq!(inc["tree_root_hash"], fresh["tree_root_hash"]);
    assert!(!contains(&fresh_side, CANARY));
}

#[test]
fn out_of_calendar_timestamp_and_erasable_tail_and_pinned_read_bounds() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    let k1 = turn(&f, "extreme", "extreme date turn", "t", Some(i64::MAX));
    f.store.cortex_sync(&side).unwrap();
    let k2 = turn(&f, "later", "later turn", "t", Some(1_700_000_000_000_000));
    let erasable_rev = f
        .store
        .ingest_erasable(
            110,
            &SourceInput {
                namespace: "test".into(),
                upstream_object_id: "erasable-tail".into(),
                upstream_version: None,
                media_type: "text/plain".into(),
                parent_revision_id: None,
                bytes: b"hidden erasable tail".to_vec(),
            },
            "private",
            vec![],
        )
        .unwrap();
    f.store
        .import_records(
            110,
            vec![occurrence(
                "occ-erasable-tail",
                &erasable_rev.revision_id,
                "hidden erasable tail",
            )],
        )
        .unwrap();

    // Uncompiled tail must exclude erasable occurrences.
    let pre = f
        .store
        .cortex_tree(&side, i64::MAX, Known::Latest, &CortexQuery::default())
        .unwrap();
    assert_eq!(pre["uncompiled_tail"]["occurrence_count"], 1);
    assert_eq!(pre["uncompiled_tail"]["first_occurrence_id"], "turn-later");

    // Sync succeeds despite i64::MAX timestamp, placing it into "undated".
    let synced = f.store.cortex_sync(&side).unwrap();
    assert_eq!(synced["skipped_erasable_count"], 1);
    assert!(f.store.cortex_verify(&side).is_ok());

    // Pinned read k1 < compiled_through_seq must never report after_seq > through_seq.
    let pinned = f
        .store
        .cortex_tree(&side, i64::MAX, Known::Seq(k1), &CortexQuery::default())
        .unwrap();
    assert!(k1 < k2);
    assert_eq!(pinned["compiled_through_seq"], k1);
    assert_eq!(pinned["uncompiled_tail"]["after_seq"], k1);
    assert_eq!(pinned["uncompiled_tail"]["through_seq"], k1);
    assert!(
        pinned["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["bucket_key"] == "undated")
    );
}

fn erasable_turn(f: &Fixture, ns: &str, id: &str, text: &str) -> String {
    let rev = f
        .store
        .ingest_erasable(
            100,
            &SourceInput {
                namespace: ns.into(),
                upstream_object_id: id.into(),
                upstream_version: None,
                media_type: "text/plain".into(),
                parent_revision_id: None,
                bytes: text.as_bytes().into(),
            },
            "private",
            vec![],
        )
        .unwrap();
    f.store
        .import_records(100, vec![occurrence(id, &rev.revision_id, text)])
        .unwrap();
    rev.revision_id
}

fn cortex_cli(f: &Fixture, side: &Path, cmd: &str, options: &[&str]) -> Value {
    let mut args = vec!["cortex", cmd, "--db", path(&f.db), "--cortex", path(side)];
    args.extend_from_slice(options);
    success(command(&args))
}

#[test]
fn allow_local_erasable_compiles_and_hard_forget_scrubs_raw_bytes_to_zero() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    let rev = erasable_turn(&f, "test", "private", CANARY);
    let local = ["--allow-local-erasable"];
    assert_eq!(
        cortex_cli(&f, &side, "sync", &[])["skipped_erasable_count"],
        1
    );
    assert!(!contains(&side, CANARY));
    let synced = cortex_cli(&f, &side, "sync", &local);
    assert_eq!(synced["rebuilt"], true);
    assert_eq!(synced["recomputed_nodes"], 4);
    assert!(contains(&side, CANARY));
    assert!(tree(&f, &side, Known::Latest).to_string().contains(CANARY));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&side).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(f.store.cortex_verify(&side).unwrap()["verified"], true);
    erasable_turn(&f, "other", "tail-private", "active tail");
    assert_eq!(
        tree(&f, &side, Known::Latest)["uncompiled_tail"]["occurrence_count"],
        1
    );
    f.store
        .hard_forget(120, rule("hard_forget", "source_revision", &rev))
        .unwrap();
    let stale = tree(
        &f,
        &side,
        Known::Seq(synced["compiled_through_seq"].as_u64().unwrap()),
    );
    assert_eq!(stale["cortex_status"], "stale_forget_barrier");
    assert_eq!(stale["nodes"], json!([]));
    assert!(!stale.to_string().contains(CANARY));
    assert_eq!(cortex_cli(&f, &side, "sync", &local)["rebuilt"], false);
    assert!(!contains(&side, CANARY));
    let wal = side.with_extension("db-wal");
    assert!(!wal.exists() || fs::metadata(wal).unwrap().len() == 0);
    assert_eq!(f.store.cortex_verify(&side).unwrap()["verified"], true);
    assert_eq!(cortex_cli(&f, &side, "sync", &[])["rebuilt"], true);
    assert!(!contains(&side, "active tail"));
}

#[test]
fn external_summarizer_never_receives_even_allowlisted_erasable_turns() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    turn(&f, "public", "public episode", "other", Some(90));
    turn(&f, "later", "second public turn", "other", Some(91));
    turn(
        &f,
        "neighbor",
        "same episode as private",
        "test-topic",
        Some(90),
    );
    erasable_turn(&f, "synthetic", "denied", CANARY);
    erasable_turn(&f, "allowed", "allowed-id", "allowlisted content");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", server.server_addr());
    let (stop, done) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut bodies = Vec::new();
        while matches!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
            let Some(mut req) = server
                .recv_timeout(std::time::Duration::from_millis(30))
                .unwrap()
            else {
                continue;
            };
            assert_eq!(req.url(), "/v1/chat/completions");
            let mut body = String::new();
            req.as_reader().read_to_string(&mut body).unwrap();
            bodies.push(body);
            let events = json!({"segment_title":"標".repeat(150), "events":[
                {"occ_id":"hallucinated","cue":"invented"}, {"occ_id":"turn-later","cue":"second"},
                {"occ_id":"turn-public","cue":"文".repeat(300)}, {"occ_id":"turn-public","cue":"duplicate"}]});
            req.respond(tiny_http::Response::from_string(
                json!({"choices":[{"message":{"content":events.to_string()}}]}).to_string(),
            ))
            .unwrap();
        }
        bodies
    });
    let receipt = cortex_cli(
        &f,
        &side,
        "sync",
        &[
            "--allow-local-erasable",
            "--summarizer-url",
            &url,
            "--summarizer-model",
            "fixture",
            "--external-allow-namespace",
            "allowed",
            "--external-allow-namespace",
            "unused",
        ],
    );
    assert_eq!(receipt["external_llm_skipped_erasable_count"], 2);
    stop.send(()).unwrap();
    let bodies = worker.join().unwrap();
    assert_eq!(bodies.len(), 2);
    let requests = bodies.join("\n");
    assert!(requests.contains("public episode") && !requests.contains("allowlisted content"));
    assert!(!requests.contains(CANARY) && requests.contains("same episode as private"));
    let leaves = cortex_cli(&f, &side, "tree", &["--level", "episode_leaf"]);
    assert_eq!(leaves["cortex_status"], "ready");
    let public = &leaves["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["target_key"] == "other")
        .unwrap()["payload"];
    assert_eq!(public["segment_title"], "標".repeat(120));
    let cues = public["key_highlights"].as_array().unwrap();
    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0]["occurrence_id"], "turn-public");
    assert_eq!(cues[0]["text"], "文".repeat(240));
    assert_eq!(cues[0]["quote_sha256"], sha256(b"public episode"));
    assert_eq!(cues[1]["occurrence_id"], "turn-later");
    assert!(!leaves.to_string().contains("hallucinated"));
    assert!(!leaves.to_string().contains("allowlisted content"));
    assert_eq!(cortex_cli(&f, &side, "verify", &[])["verified"], true);
    for mutation in [
        "UPDATE cortex_nodes SET node_hash='bad' WHERE level='episode_leaf'",
        "DELETE FROM cortex_read_inputs WHERE input_kind='source'",
        "UPDATE cortex_minimal_support SET start_byte=start_byte+1",
        "DELETE FROM cortex_hashes WHERE length(prefix)=1",
    ] {
        let bad = f._temp.path("mutated.db");
        fs::copy(&side, &bad).unwrap();
        rusqlite::Connection::open(&bad)
            .unwrap()
            .execute_batch(mutation)
            .unwrap();
        assert!(f.store.cortex_verify(&bad).is_err(), "accepted {mutation}");
    }
}

#[test]
fn multires_episode_leaf_partitions_dense_day_and_updates_incrementally() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    for i in (1..40).rev() {
        let id = format!("dense-{i:02}");
        turn(&f, &id, &format!("turn {i}"), "dense", Some(i));
    }
    cortex_cli(&f, &side, "sync", &[]);
    turn(&f, "dense-00", "inserted at start", "dense", Some(0));
    let synced = cortex_cli(&f, &side, "sync", &["--episode-size", "16"]);
    assert_eq!(synced["rebuilt"], false);
    assert_eq!(synced["recomputed_nodes"], 6);
    let leaves = cortex_cli(&f, &side, "tree", &["--level", "episode_leaf"]);
    let chunks = leaves["nodes"].as_array().unwrap();
    assert_eq!(chunks.len(), 3);
    for (i, chunk) in chunks.iter().enumerate() {
        let start = i * 16;
        assert_eq!(chunk["bucket_key"], format!("1970-01-01#e{i:04}"));
        assert_eq!(
            chunk["payload"]["first_occurrence_id"],
            format!("turn-dense-{start:02}")
        );
        assert_eq!(chunk["payload"]["occurrence_count"], 16.min(40 - start));
    }
    let days = cortex_cli(&f, &side, "tree", &["--level", "leaf_day"]);
    assert_eq!(days["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(days["nodes"][0]["payload"]["occurrence_count"], 40);
    let db = rusqlite::Connection::open(&side).unwrap();
    for kind in ["occurrence", "source_revision", "source"] {
        let count: u64 = db
            .query_row(
                "SELECT count(*) FROM cortex_read_inputs JOIN cortex_nodes USING(node_id) WHERE layer='L1_tree' AND input_kind=?",
                [kind],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 4 * 40);
    }
    drop(db);
    for i in 0..9 {
        f.store
            .hard_forget(
                120,
                rule("hard_forget", "source_revision", &format!("dense-{i:02}")),
            )
            .unwrap();
    }
    let shrunk = cortex_cli(&f, &side, "sync", &[]);
    assert_eq!(shrunk["rebuilt"], false);
    let leaves = cortex_cli(&f, &side, "tree", &["--level", "episode_leaf"]);
    assert_eq!(leaves["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(
        leaves["nodes"][0]["payload"]["first_occurrence_id"],
        "turn-dense-09"
    );
    assert_eq!(leaves["nodes"][1]["payload"]["occurrence_count"], 15);
    assert_eq!(f.store.cortex_verify(&side).unwrap()["verified"], true);
    fs::remove_file(&side).unwrap();
    assert_eq!(
        cortex_cli(&f, &side, "sync", &[])["tree_root_hash"],
        shrunk["tree_root_hash"]
    );
    let resized = cortex_cli(&f, &side, "sync", &["--episode-size", "4"]);
    assert_eq!(resized["rebuilt"], true);
    assert_eq!(resized["recomputed_nodes"], 11);
    assert_eq!(f.store.cortex_verify(&side).unwrap()["verified"], true);
}

#[cfg(unix)]
#[test]
fn permissive_existing_sidecar_and_wal_shm_are_tightened_to_0600_even_with_pinned_reader() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    turn(&f, "pub", "public bootstrap", "t", Some(90));
    f.store.cortex_sync(&side).unwrap();
    // Simulate a legacy permissive 0644 sidecar before opting into --allow-local-erasable.
    fs::set_permissions(&side, fs::Permissions::from_mode(0o644)).unwrap();
    let reader = rusqlite::Connection::open(&side).unwrap();
    reader
        .execute_batch("BEGIN; SELECT count(*) FROM cortex_nodes;")
        .unwrap();
    let rev = f
        .store
        .ingest_erasable(
            100,
            &SourceInput {
                namespace: "test".into(),
                upstream_object_id: "secret-wal".into(),
                upstream_version: None,
                media_type: "text/plain".into(),
                parent_revision_id: None,
                bytes: CANARY.as_bytes().to_vec(),
            },
            "private",
            vec![],
        )
        .unwrap();
    f.store
        .import_records(
            100,
            vec![occurrence("occ-secret-wal", &rev.revision_id, CANARY)],
        )
        .unwrap();
    let policy = boatmem_store::CortexSyncPolicy {
        allow_local_erasable: true,
        ..Default::default()
    };
    // Sync commits into WAL while the pinned reader blocks checkpoint truncate; WAL/SHM must be 0600!
    let _ = f
        .store
        .cortex_sync_with_policy(&side, &boatmem_store::FirstSentence, &policy);
    for suffix in ["", "-wal", "-shm"] {
        let mut p = side.as_os_str().to_owned();
        p.push(suffix);
        if Path::new(&p).exists() {
            let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "expected 0600 on {p:?}, got {mode:o}");
        }
    }
    reader.execute_batch("ROLLBACK").unwrap();
    drop(reader);
    f.store
        .cortex_sync_with_policy(&side, &boatmem_store::FirstSentence, &policy)
        .unwrap();
    assert_eq!(f.store.cortex_verify(&side).unwrap()["verified"], true);
}

#[test]
fn external_outage_after_forget_leaves_no_plaintext_or_pinned_wal() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    turn(&f, "withdrawn", CANARY, "shared", Some(90));
    turn(&f, "survivor", "surviving sibling", "shared", Some(91));
    turn(&f, "unrelated", "unrelated original", "elsewhere", Some(90));
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let options = ["--summarizer-url", &url, "--summarizer-model", "synthetic"];
    let probe = side.clone();
    let worker = std::thread::spawn(move || {
        let next = || {
            server
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
                .unwrap()
        };
        let respond = |req: tiny_http::Request, title: &str| {
            let summary = json!({"segment_title":title,"events":[]});
            req.respond(tiny_http::Response::from_string(
                json!({"choices":[{"message":{"content":summary.to_string()}}]}).to_string(),
            ))
            .unwrap();
        };
        for _ in 0..2 {
            let mut req = next();
            let mut body = String::new();
            req.as_reader().read_to_string(&mut body).unwrap();
            respond(
                req,
                if body.contains(CANARY) {
                    CANARY
                } else {
                    "preserved model choice"
                },
            );
        }
        let req = next();
        assert!(!contains(&probe, CANARY));
        let wal = probe.with_extension("db-wal");
        assert!(!wal.exists() || fs::metadata(wal).unwrap().len() == 0);
        let db = rusqlite::Connection::open(&probe).unwrap();
        for (table, predicate) in [
            ("cortex_nodes", "target_key='shared'"),
            ("cortex_members", "occurrence_id='turn-withdrawn'"),
            ("cortex_read_inputs", "input_id='turn-withdrawn'"),
            ("cortex_minimal_support", "occurrence_id='turn-withdrawn'"),
        ] {
            assert_eq!(
                db.query_row(
                    &format!("SELECT count(*) FROM {table} WHERE {predicate}"),
                    [],
                    |r| r.get::<_, usize>(0)
                )
                .unwrap(),
                0
            );
        }
        req.respond(tiny_http::Response::empty(503)).unwrap();
        let mut retry = next();
        let mut body = String::new();
        retry.as_reader().read_to_string(&mut body).unwrap();
        assert!(body.contains("surviving sibling"));
        assert!(!body.contains(CANARY));
        respond(retry, "recovered");
    });
    cortex_cli(&f, &side, "sync", &options);
    assert!(contains(&side, CANARY));
    f.store
        .hard_forget(120, rule("hard_forget", "source_revision", "withdrawn"))
        .unwrap();
    let mut args = vec![
        "cortex",
        "sync",
        "--db",
        path(&f.db),
        "--cortex",
        path(&side),
    ];
    args.extend_from_slice(&options);
    let failed = command(&args);
    assert!(!failed.status.success());

    assert!(!contains(&side, CANARY));
    assert_eq!(
        tree(&f, &side, Known::Latest)["uncompiled_tail"]["occurrence_count"],
        2
    );
    cortex_cli(&f, &side, "sync", &options);
    worker.join().unwrap();
    assert!(
        tree(&f, &side, Known::Latest)
            .to_string()
            .contains("preserved model choice")
    );
    assert_eq!(f.store.cortex_verify(&side).unwrap()["verified"], true);
}

#[test]
fn mixed_historical_segment_keeps_older_turn_in_tail() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    let pin = turn(&f, "a", "older survivor", "shared", Some(90));
    turn(&f, "b", "later addition", "shared", Some(91));
    f.store.cortex_sync(&side).unwrap();
    let result = tree(&f, &side, Known::Seq(pin));
    assert_eq!(result["nodes"], json!([]));
    assert_eq!(result["compiled_through_seq"], 0);
    assert_eq!(result["uncompiled_tail"]["occurrence_count"], 1);
    assert_eq!(result["uncompiled_tail"]["first_occurrence_id"], "turn-a");
}

#[test]
fn online_tree_rejects_changed_payload_or_substituted_lineage() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    turn(&f, "a", "summarized turn", "one", Some(90));
    turn(&f, "b", "unrelated turn", "two", Some(90));
    f.store.cortex_sync(&side).unwrap();
    for sql in [
        "UPDATE cortex_nodes SET payload_json=CAST(json_set(payload_json,'$.key_highlights[0].text','changed') AS BLOB) WHERE target_key='one'",
        "UPDATE cortex_read_inputs SET input_id='turn-b' WHERE input_id='turn-a' AND input_kind='occurrence'",
        "DELETE FROM cortex_read_inputs WHERE input_kind='source_revision'",
    ] {
        let bad = f._temp.path("copy.db");
        fs::copy(&side, &bad).unwrap();
        rusqlite::Connection::open(&bad)
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        let result = tree(&f, &bad, Known::Latest);
        assert_eq!(result["cortex_status"], "unavailable");
        assert_eq!(result["nodes"], json!([]));
        assert_eq!(result["uncompiled_tail"]["occurrence_count"], 2);
    }
}
