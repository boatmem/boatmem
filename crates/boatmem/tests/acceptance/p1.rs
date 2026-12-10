use super::*;
use boatmem_search::{QueryMode, Route, TimelineOptions, search_records, sync_reader};
use rusqlite::Connection;
use std::time::{Duration, Instant};

fn record(revision: &str, id: &str, start: usize, text: &str) -> RecordOccurrence {
    RecordOccurrence {
        occurrence_id: id.into(),
        record_id: id.into(),
        revision_id: revision.into(),
        start_byte: start,
        end_byte: start + text.len(),
        quote_sha256: sha256(text.as_bytes()),
        source_kind: "synthetic".into(),
        topics: vec![DECISION.into()],
        observed_utc_us: Some(1),
        date_precision: Some(DatePrecision::Day),
        speaker: None,
        stance: None,
    }
}

fn binding(id: &str, occurrence: &str, anchor: &str) -> Row {
    Row::OccurrenceEntity(OccurrenceEntity {
        binding_id: id.into(),
        occurrence_id: occurrence.into(),
        entity_id: "sample-entity".into(),
        role: EntityRole::Mentioned,
        identity_grade: IdentityGrade::Confirmed,
        span_anchor_id: anchor.into(),
        basis_anchor_ids: Vec::new(),
        effective_from_utc_us: 1,
    })
}

fn entity() -> Row {
    Row::EntityRef(EntityRef {
        entity_id: "sample-entity".into(),
        kind: EntityKind::Other,
    })
}

#[test]
fn checkpoint_and_materialized_tampering_fail_closed() {
    for (table, key, update) in [
        ("store_checkpoints", "tx_seq", "state_digest='forged'"),
        (
            "source_revisions",
            "created_seq",
            "media_type='text/forged'",
        ),
    ] {
        let f = Fixture::new();
        f.text("anchor", "Synthetic integrity fixture");
        assert_eq!(f.store.verify_store().unwrap().replay, "pass");
        let conn = Connection::open(&f.db).unwrap();
        let trigger = format!("immutable_{table}_UPDATE");
        let definition: String = conn
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name=?",
                [&trigger],
                |row| row.get(0),
            )
            .unwrap();
        conn.execute_batch(&format!(
            "DROP TRIGGER {trigger}; UPDATE {table} SET {update} WHERE {key}=2; {definition};"
        ))
        .unwrap();
        assert_eq!(
            f.store
                .with_search_snapshot(100, Known::Latest, |_| Ok(()))
                .unwrap_err()
                .code,
            "CHECKPOINT_INTEGRITY"
        );
        assert!(
            !command(&["verify-db", "--db", path(&f.db)])
                .status
                .success()
        );
    }
}

#[test]
fn erasable_import_purges_all_read_exits_and_shreds_lineage() {
    let f = Fixture::new();
    let text = "ERASABLE-SYNTHETIC-610453 sample disposable evidence";
    let file = f._temp.path("sample.txt");
    fs::write(&file, text).unwrap();
    let import = success(command(&[
        "import",
        "--db",
        path(&f.db),
        "--file",
        path(&file),
        "--object-id",
        "synthetic-object",
        "--erasable",
    ]));
    let revision = import["revision_id"].as_str().unwrap();
    let digest = sha256(text.as_bytes());
    let occurrence = record(revision, "synthetic-occurrence", 0, text);
    f.store
        .import_records(105, vec![occurrence.clone()])
        .unwrap();
    f.store
        .import_entities(
            106,
            vec![
                entity(),
                Row::Anchor(Anchor {
                    anchor_id: "erasable-anchor".into(),
                    revision_id: revision.into(),
                    start_byte: 0,
                    end_byte: text.len(),
                    quote_sha256: digest.clone(),
                }),
                binding(
                    "sample-binding",
                    &occurrence.occurrence_id,
                    "erasable-anchor",
                ),
            ],
        )
        .unwrap();
    f.approval("erasable-approval", &["erasable-anchor"]);
    f.append(vec![
        Row::DerivationInput(DerivationInput {
            derived_kind: "observation".into(),
            derived_id: "sample-observation".into(),
            input_kind: "occurrence".into(),
            input_id: occurrence.occurrence_id.clone(),
            input_seq: 3,
        }),
        Row::DerivationInput(DerivationInput {
            derived_kind: "dossier".into(),
            derived_id: "sample-dossier".into(),
            input_kind: "observation".into(),
            input_id: "sample-observation".into(),
            input_seq: 6,
        }),
    ]);
    let baseline = f.snap(200);
    let k = baseline.view().known_seq;
    let point = TimelineOptions::default();
    assert_eq!(
        f.store
            .timeline(200, Known::Latest, "sample-entity", &point)
            .unwrap()["items"][0]["date_precision"],
        "day"
    );
    let sync = || {
        success(command(&[
            "index",
            "sync",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
        ]))
    };
    assert_eq!(sync()["status"], "rebuilt");
    assert_eq!(f.store.verify_store().unwrap().shredded_payloads, 0);
    let conn = Connection::open(&f.db).unwrap();
    let (key_id,key,ciphertext):(String,Vec<u8>,Vec<u8>)=conn.query_row("SELECT k.key_id,k.key_bytes,p.ciphertext FROM payload_keys k JOIN erasable_payloads p USING(key_id)",[],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert!(
        conn.execute("UPDATE payload_keys SET key_bytes=zeroblob(32)", [])
            .is_err()
    );
    let receipt = success(command(&[
        "forget",
        "--db",
        path(&f.db),
        "--mode",
        "hard-forget",
        "--target-kind",
        "occurrence",
        "--target-key",
        &occurrence.occurrence_id,
        "--reason",
        "synthetic erasure",
        "--authority",
        "fixture-owner",
    ]));
    assert_eq!(receipt["destroyed_key_ids"], json!([key_id]));
    assert_eq!(
        receipt["invalidated_derived"],
        json!([{"kind":"dossier","id":"sample-dossier"},{"kind":"observation","id":"sample-observation"}])
    );
    assert!(
        conn.execute(
            "UPDATE payload_keys SET status='active',destroyed_seq=NULL,key_bytes=zeroblob(32)",
            []
        )
        .is_err()
    );
    let data = fs::read(&f.db).unwrap();
    for forbidden in [text.as_bytes(), key.as_slice(), ciphertext.as_slice()] {
        assert!(
            !data
                .windows(forbidden.len())
                .any(|window| window == forbidden)
        );
    }
    for mode in [Mode::Current, Mode::HistoricalEvidence] {
        let opt = TimelineOptions {
            mode,
            ..Default::default()
        };
        for known in [Known::Latest, Known::Seq(k)] {
            assert_eq!(
                f.store.timeline(200, known, "sample-entity", &opt).unwrap()["total"],
                0
            );
            f.store
                .with_search_snapshot(200, known, |reader| {
                    let q = Query {
                        query: "ERASABLE-SYNTHETIC-610453",
                        mode,
                        ..Default::default()
                    };
                    assert!(
                        search_records(
                            reader,
                            &f.index,
                            q,
                            QueryMode::Terms,
                            None,
                            |seq| reader.root_at(seq),
                            None
                        )?
                        .hits
                        .is_empty()
                    );
                    let occurrence =
                        boatmem_search::occurrence_evidence(reader, &occurrence.occurrence_id)
                            .unwrap_err();
                    assert_eq!(occurrence.code, "FORGOTTEN");
                    let anchor = boatmem_search::evidence_reader(
                        reader,
                        Some("erasable-anchor"),
                        None,
                        None,
                    )
                    .unwrap_err();
                    assert_eq!(anchor.code, "FORGOTTEN");
                    assert_eq!(anchor.message, receipt["forget_id"]);
                    Ok(())
                })
                .unwrap();
        }
    }
    assert_eq!(sync()["status"], "incremental");
    let projection = Connection::open(&f.index).unwrap();
    assert_eq!(
        projection
            .query_row("SELECT count(*) FROM occurrences", [], |r| r
                .get::<_, usize>(0))
            .unwrap(),
        0
    );
    let topic = TopicSpec {
        topic_key: DECISION.into(),
        decision_keys: vec![],
    };
    assert_eq!(
        boatmem_compile::compile(&baseline, &topic, &CoveragePolicy::default())
            .err()
            .expect("a new hard-forget receipt invalidates earlier disclosures")
            .code,
        "FORGOTTEN"
    );
    let bundle = f._temp.path("bundle");
    let exported = export(&f.snap(200), &topic, &CoveragePolicy::default(), &bundle).unwrap();
    assert!(!exported.dossier.contains(text));
    assert!(exported.manifest.evidence.is_empty());
    assert_eq!(verify_bundle(&bundle, None).replay, ReplayVerdict::Pass);
    let report = success(command(&["verify-db", "--db", path(&f.db)]));
    assert_eq!(report["shredded_payloads"], 1);
}

#[test]
fn bm25_rewards_a_rare_identifier_over_a_frequent_term() {
    let f = Fixture::new();
    for i in 0..12 {
        f.text(&format!("common-{i}"), "sample sample sample sample sample");
    }
    f.text("rare", "ZQ841765");
    f.store
        .with_search_snapshot(100, Known::Latest, |r| rebuild(r, &f.index))
        .unwrap();
    let result = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            search_records(
                r,
                &f.index,
                Query {
                    query: "sample ZQ841765",
                    route: Some(Route::Lexical),
                    ..Default::default()
                },
                QueryMode::Terms,
                None,
                |seq| r.root_at(seq),
                None,
            )
        })
        .unwrap();
    let first = &result.hits[0];
    assert_eq!(first.hit.revision_id, "rare");
    assert!(first.hit.score_breakdown.bm25_score > result.hits[1].hit.score_breakdown.bm25_score);
}

fn batch(store: &Store, batch: usize, size: usize) -> (String, String, Duration) {
    let upstream = format!("synthetic-batch-{batch}");
    let lines = (0..size)
        .map(|i| format!("SYNTHETIC{batch:04}ROW{i:04} test occurrence for projection sync."))
        .collect::<Vec<_>>();
    let bytes = lines.join("\n").into_bytes();
    let source_id = boatmem_store::source_id("performance", &upstream).unwrap();
    let digest = sha256(&bytes);
    let revision = boatmem_store::revision_id(&source_id, None, &digest).unwrap();
    let mut start = 0;
    let mut rows = Vec::new();
    for (i, text) in lines.iter().enumerate() {
        rows.push(Row::RecordOccurrence(record(
            &revision,
            &format!("{batch}:{i}"),
            start,
            text,
        )));
        start += text.len() + 1;
    }
    let input = SourceInput {
        namespace: "performance".into(),
        upstream_object_id: upstream,
        upstream_version: None,
        media_type: "text/plain".into(),
        parent_revision_id: None,
        bytes,
    };
    let started = Instant::now();
    store
        .ingest(batch as i64, &input, &format!("batch-{batch}"), rows)
        .unwrap();
    (revision, lines[0].clone(), started.elapsed())
}

fn p95(mut times: Vec<Duration>) -> Duration {
    times.sort_unstable();
    times[(times.len() * 95).div_ceil(100) - 1]
}

#[test]
fn indexed_hotpath_and_sync_at_ten_thousand_occurrences() {
    let f = Fixture::new();
    let mut times = Vec::new();
    let build_start = Instant::now();
    for b in 0..500 {
        times.push(batch(&f.store, b, 20).2);
    }
    let total_write = build_start.elapsed();
    let (revision, line, _) = batch(&f.store, 500, 10);
    f.store
        .import_entities(
            501,
            vec![
                entity(),
                Row::Anchor(Anchor {
                    anchor_id: "sample".into(),
                    revision_id: revision,
                    start_byte: 0,
                    end_byte: line.len(),
                    quote_sha256: sha256(line.as_bytes()),
                }),
                binding("sample", "500:0", "sample"),
            ],
        )
        .unwrap();
    let sync = || {
        f.store
            .with_search_snapshot(600, Known::Latest, |r| {
                sync_reader(r, &f.index, None, false)
            })
            .unwrap()
    };
    let full_start = Instant::now();
    assert_eq!(sync().status, "rebuilt");
    let full = full_start.elapsed();
    let zero_start = Instant::now();
    assert_eq!(sync().delta_transactions, 0);
    let zero = zero_start.elapsed();
    let sync_cli = || {
        success(command(&[
            "index",
            "sync",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
        ]))
    };
    // The first launch of a newly linked executable can include OS startup work.
    let first_start = Instant::now();
    assert_eq!(sync_cli()["status"], "up_to_date");
    let cli_first = first_start.elapsed();
    let mut cli_zero_times = Vec::new();
    for _ in 0..10 {
        let start = Instant::now();
        let report = sync_cli();
        cli_zero_times.push(start.elapsed());
        assert_eq!(report["delta_transactions"], 0);
    }
    let cli_zero = p95(cli_zero_times);
    batch(&f.store, 501, 10);
    let delta_start = Instant::now();
    let delta = sync();
    let incremental = delta_start.elapsed();
    assert_eq!((delta.status, delta.delta_transactions), ("incremental", 1));
    batch(&f.store, 502, 10);
    let cli_delta_start = Instant::now();
    let cli_delta = sync_cli();
    let cli_incremental = cli_delta_start.elapsed();
    assert_eq!(cli_delta["status"], "incremental");
    assert_eq!(cli_delta["delta_transactions"], 1);
    let mut searches = Vec::new();
    let mut timelines = Vec::new();
    for i in 0..20 {
        let query = format!("SYNTHETIC{:04}ROW0002", i * 25);
        let started = Instant::now();
        let result = f
            .store
            .with_search_snapshot(600, Known::Latest, |r| {
                search_records(
                    r,
                    &f.index,
                    Query {
                        query: &query,
                        ..Default::default()
                    },
                    QueryMode::Terms,
                    None,
                    |s| r.root_at(s),
                    None,
                )
            })
            .unwrap();
        searches.push(started.elapsed());
        assert_eq!(result.hits.len(), 1);
        let started = Instant::now();
        let result = f
            .store
            .timeline(
                600,
                Known::Latest,
                "sample-entity",
                &TimelineOptions::default(),
            )
            .unwrap();
        timelines.push(started.elapsed());
        assert_eq!(result["total"], 1);
    }
    let (early, late, search, timeline) = (
        p95(times[..50].to_vec()),
        p95(times[450..].to_vec()),
        p95(searches),
        p95(timelines),
    );
    println!(
        "10k writes={total_write:?}, write p95 early={early:?} late={late:?}, full sync={full:?}, zero sync={zero:?}, CLI first launch={cli_first:?}, CLI warm zero sync p95={cli_zero:?}, 10-record sync={incremental:?}, CLI 10-record sync={cli_incremental:?}, search p95={search:?}, timeline p95={timeline:?}"
    );
    assert!(late < early * 5 + Duration::from_millis(5));
    assert!(zero < Duration::from_millis(20));
    assert!(incremental < Duration::from_millis(100));
    assert!(cli_zero < Duration::from_millis(20));
    assert!(cli_incremental < Duration::from_millis(100));
    assert!(search < Duration::from_millis(100));
    assert!(timeline < Duration::from_millis(100));
}

#[test]
fn index_sync_replaces_local_units_and_rebuilds_differing_roots() {
    let f = Fixture::new();
    f.text(
        "two-lines",
        "First synthetic fragment\nSecond synthetic SKU64281",
    );
    let sync = || {
        f.store
            .with_search_snapshot(200, Known::Latest, |r| {
                sync_reader(r, &f.index, None, false)
            })
            .unwrap()
    };
    assert_eq!(sync().status, "rebuilt");
    let before = f.snap(200).view().known_seq;
    let line = "Second synthetic SKU64281";
    f.store
        .import_records(
            110,
            vec![record(
                "two-lines",
                "declared",
                "First synthetic fragment\n".len(),
                line,
            )],
        )
        .unwrap();
    assert_eq!(sync().status, "incremental");
    for (k, kind) in [(before, "revision_local"), (before + 1, "synthetic")] {
        let result = f
            .store
            .with_search_snapshot(200, Known::Seq(k), |r| {
                search_records(
                    r,
                    &f.index,
                    Query {
                        query: "SKU64281",
                        ..Default::default()
                    },
                    QueryMode::Terms,
                    None,
                    |seq| r.root_at(seq),
                    None,
                )
            })
            .unwrap();
        assert_eq!(result.hits[0].source_kind, kind);
    }
    let conn = Connection::open(&f.index).unwrap();
    conn.execute("UPDATE metadata SET prefix_root='fork'", [])
        .unwrap();
    drop(conn);
    assert_eq!(sync().status, "rebuilt");
    assert_eq!(sync().status, "up_to_date");
}

#[test]
fn old_schema_rejects_v5_only_rows_explicitly() {
    for version in 1..=4 {
        let dir = Temp::new();
        let path = dir.path("legacy.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE store_meta(singleton,store_id,schema_version,created_utc_us); CREATE TABLE transactions(tx_seq,wall_utc_us,recorded_utc_us,prev_root,tx_root,rows_json);").unwrap();
        db.execute(
            "INSERT INTO store_meta VALUES(1,?, ?,0)",
            rusqlite::params![uuid::Uuid::new_v4().to_string(), version],
        )
        .unwrap();
        let l = Store::open(&path).unwrap();
        let row = Row::DerivationInput(DerivationInput {
            derived_kind: "working_set".into(),
            derived_id: "synthetic".into(),
            input_kind: "source_revision".into(),
            input_id: "synthetic".into(),
            input_seq: 0,
        });
        assert_eq!(
            l.append(1, vec![row], &BTreeMap::new()).unwrap_err().code,
            "SCHEMA_VERSION"
        );
    }
}

#[test]
fn unsynced_tail_search_preserves_full_record_membership() {
    let f = Fixture::new();
    let first = "initial synthetic note";
    f.text("rev-a", first);
    let mut occ_a = record("rev-a", "occ-a", 0, first);
    occ_a.record_id = "shared-rec".into();
    occ_a.topics = vec!["alpha".into()];
    f.store.import_records(100, vec![occ_a]).unwrap();
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            sync_reader(r, &f.index, None, false)
        })
        .unwrap();

    let second = "tailmarker99 synthetic follow-up";
    f.text("rev-b", second);
    let mut occ_b = record("rev-b", "occ-b", 0, second);
    occ_b.record_id = "shared-rec".into();
    occ_b.topics = vec!["beta".into()];
    f.store.import_records(110, vec![occ_b]).unwrap();

    // Query before syncing index: unsynced tail must still report complete record membership.
    let result = f
        .store
        .with_search_snapshot(120, Known::Latest, |r| {
            search_records(
                r,
                &f.index,
                Query {
                    query: "tailmarker99",
                    ..Default::default()
                },
                QueryMode::Terms,
                None,
                |s| r.root_at(s),
                None,
            )
        })
        .unwrap();
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].record_id, "shared-rec");
    assert_eq!(result.hits[0].occurrence_count, 2);
    assert_eq!(result.hits[0].topics, vec!["alpha", "beta"]);
}
