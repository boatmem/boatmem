use super::*;
use boatmem_compile::{export_topic, seal_topic};
use boatmem_search::{QueryMode, RecordResults, rebuild_reader, search_records};
use rusqlite::Connection;

fn occurrence(rev: &str, record: &str, start: usize, text: &str, topic: &str) -> RecordOccurrence {
    RecordOccurrence {
        occurrence_id: format!("{rev}/{record}/{start}"),
        revision_id: rev.into(),
        record_id: record.into(),
        start_byte: start,
        end_byte: start + text.len(),
        quote_sha256: sha256(text.as_bytes()),
        source_kind: "raw_record".into(),
        topics: vec![topic.into()],
        date_precision: None,
        observed_utc_us: Some(10),
        speaker: Some("Observer".into()),
        stance: Some("reported".into()),
    }
}
fn build(f: &Fixture) {
    f.store
        .with_search_snapshot(100, Known::Latest, |r| rebuild_reader(r, &f.index, None))
        .unwrap();
}
fn find(f: &Fixture, q: &str, known: Known) -> RecordResults {
    f.store
        .with_search_snapshot(100, known, |r| {
            search_records(
                r,
                &f.index,
                Query {
                    query: q,
                    ..Default::default()
                },
                QueryMode::Natural,
                None,
                |s| f.store.root_at(s),
                None,
            )
        })
        .unwrap()
}
#[test]
fn occurrences_are_atomic_idempotent_and_replay_verified() {
    let f = Fixture::new();
    f.text("rev", "编号 A17");
    let mut row = occurrence("rev", "r", 0, "编号", "one");
    row.topics = vec!["z".into(), "a".into(), "a".into()];
    let k = f
        .store
        .import_records(10, vec![row.clone(), row.clone()])
        .unwrap();
    assert_eq!(f.store.import_records(10, vec![row.clone()]).unwrap(), k);
    row.speaker = None;
    assert_eq!(
        f.store
            .import_records(10, vec![row.clone()])
            .unwrap_err()
            .code,
        "OCCURRENCE_CONFLICT"
    );
    let snap = f.snap(100);
    let l = snap.ledger();
    assert_eq!(
        l.record_occurrences[&row.occurrence_id].value.topics,
        ["a", "z"]
    );
    let mut bad = row;
    bad.occurrence_id = "bad".into();
    bad.start_byte = 1;
    let valid = occurrence("rev", "new", 7, "A17", "a");
    assert!(
        f.store
            .import_records(10, vec![valid, bad.clone()])
            .is_err()
    );
    assert_eq!(f.snap(100).view().known_seq, k);
    for (id, a, b, hash) in [
        ("rev", 0, 6, GENESIS),
        ("rev", 1, 6, GENESIS),
        ("rev", 4, 3, GENESIS),
        ("missing", 0, 6, GENESIS),
    ] {
        bad.revision_id = id.into();
        bad.start_byte = a;
        bad.end_byte = b;
        bad.topics.clear();
        bad.quote_sha256 = hash.into();
        let tx = l
            .next_transaction(100, vec![Row::RecordOccurrence(bad.clone())])
            .unwrap();
        assert!(l.clone().validated_append(tx, &BTreeMap::new()).is_err());
    }
}
#[test]
fn natural_record_dedup_is_bitemporal_and_record_local() {
    let f = Fixture::new();
    let body = "蓝色零件的起订量为 1,120 件";
    let mut rows = vec![];
    for i in 0..6 {
        let rev = format!("copy{i}");
        f.text(&rev, body);
        rows.push(occurrence(&rev, "entry", 0, body, &format!("topic{i}")));
    }
    let k = f.store.import_records(10, rows).unwrap();
    f.text("log", "蓝色零件\n起订量\n");
    build(&f);
    let r = find(&f, "请问当时蓝色零件的起订量是多少？", Known::Latest);
    assert!(r.expects_quantity);
    let best = &r.hits[0];
    assert_eq!(
        (
            best.record_id.as_str(),
            best.occurrence_count,
            best.topics.len(),
            best.support_status
        ),
        ("entry", 6, 6, "supported")
    );
    assert_eq!(best.speaker.as_deref(), Some("Observer"));
    assert!(
        r.hits
            .iter()
            .skip(1)
            .all(|h| h.hit.coverage_ratio < 1. && !h.hit.window_excerpt.contains('\n'))
    );
    let filtered = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            search_records(
                r,
                &f.index,
                Query {
                    query: "1120",
                    ..Default::default()
                },
                QueryMode::Terms,
                Some("topic4"),
                |s| f.store.root_at(s),
                None,
            )
        })
        .unwrap();
    assert_eq!(filtered.hits[0].hit.revision_id, "copy4");
    assert_eq!(filtered.hits[0].topics.len(), 6);
    f.text("tombstone-proof", "source retracted");
    f.tombstone("withdraw", revision("copy0"), 14);
    let now = find(&f, "零件", Known::Latest);
    assert_eq!(
        now.hits
            .iter()
            .find(|h| h.record_id == "entry")
            .unwrap()
            .occurrence_count,
        5
    );
    assert_eq!(find(&f, "零件", Known::Seq(k)).hits[0].occurrence_count, 6);
    let e = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            search_records(
                r,
                &f.index,
                Query {
                    query: "请问当时是多少呢？",
                    ..Default::default()
                },
                QueryMode::Natural,
                None,
                |s| f.store.root_at(s),
                None,
            )
        })
        .unwrap_err();
    assert_eq!(e.code, "NO_SEARCHABLE_TERMS");
}
#[test]
fn fallback_evidence_is_exact_and_future_occurrences_do_not_replace_past_units() {
    let f = Fixture::new();
    f.text("notes", "# Notes\r\n- 价格 1,234.50%\n暂停 A-1120\n");
    let before = f.snap(100).view().known_seq;
    f.store
        .import_records(20, vec![occurrence("notes", "title", 0, "# Notes", "t")])
        .unwrap();
    build(&f);
    let r = find(&f, "价格", Known::Seq(before));
    assert_eq!(r.hits.len(), 1);
    let h = &r.hits[0];
    assert_eq!(h.source_kind, "revision_local");
    let e = f
        .store
        .with_search_snapshot(100, Known::Seq(before), |r| {
            boatmem_search::occurrence_evidence(r, &h.winning_occurrence_id)
        })
        .unwrap();
    assert_eq!(e.excerpt, "- 价格 1,234.50%");
    assert_eq!(e.excerpt_start_byte, 9);
    assert!(find(&f, "价格", Known::Latest).hits.is_empty());
    let e = f
        .store
        .with_search_snapshot(100, Known::Seq(before), |r| {
            search_records(
                r,
                &f.index,
                Query {
                    query: "价",
                    scan_budget: 1,
                    ..Default::default()
                },
                QueryMode::Natural,
                None,
                |s| f.store.root_at(s),
                None,
            )
        })
        .unwrap_err();
    assert_eq!(e.code, "QUERY_BUDGET_EXCEEDED");
}
#[test]
fn lexical_index_size_on_six_topic_long_logs() {
    let f = Fixture::new();
    let count = std::env::var("BOATMEM_TEST_LOG_ROWS")
        .or_else(|_| std::env::var("VERIMEM_TEST_LOG_ROWS"))
        .ok()
        .map(|s| s.parse::<usize>().expect("positive row count"))
        .unwrap_or(512);
    assert!(count > 0);
    let mut raw_size = 0;
    for topic in 0..6 {
        let tag = format!("topic-{topic}");
        let mut raw = format!("# Synthetic log {topic}\n");
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let key = if i % 4 == 0 {
                format!("{tag}-entry-{i}")
            } else {
                format!("entry-{i}")
            };
            let record_id = sha256(key.as_bytes());
            let quantity = 1120 + i;
            let line = format!(
                "[{:02} {:02}:{:02}] 批次 SKU-{} 的起订量为 {},{:03} 件。样本测量完成，保留原始读数用于对照。 Inspection sample {} was checked against the previous observation and recorded in section {}.",
                i / 1440 + 1,
                i / 60 % 24,
                i % 60,
                &record_id[..10],
                quantity / 1000,
                quantity % 1000,
                &record_id[10..22],
                i % 73
            );
            let start = raw.len();
            raw.push_str(&line);
            entries.push((record_id, start, raw.len(), sha256(line.as_bytes())));
            raw.push('\n');
        }
        raw_size += raw.len();
        let input = SourceInput {
            namespace: "local-files".into(),
            upstream_object_id: tag.clone(),
            upstream_version: None,
            media_type: "text/plain".into(),
            parent_revision_id: None,
            bytes: raw.into_bytes(),
        };
        let rev = f
            .store
            .ingest(100, &input, &tag, vec![])
            .unwrap()
            .revision_id;
        let rows = entries
            .into_iter()
            .map(
                |(record_id, start_byte, end_byte, quote_sha256)| RecordOccurrence {
                    occurrence_id: sha256(format!("{rev}/{start_byte}/{end_byte}").as_bytes()),
                    record_id,
                    revision_id: rev.clone(),
                    start_byte,
                    end_byte,
                    quote_sha256,
                    source_kind: "raw_record".into(),
                    topics: vec![tag.clone()],
                    date_precision: None,
                    observed_utc_us: None,
                    speaker: None,
                    stance: None,
                },
            )
            .collect();
        f.store.import_records(100, rows).unwrap();
    }
    build(&f);
    let index_size = fs::metadata(&f.index).unwrap().len();
    let conn = Connection::open(&f.index).unwrap();
    let n: usize = conn
        .query_row("SELECT count(*) FROM units", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, count + 5 * count.div_ceil(4));
    println!(
        "{} occurrences, {n} units, {index_size} index bytes / {raw_size} raw bytes = {:.6}x",
        6 * count,
        index_size as f64 / raw_size as f64
    );
    assert!(index_size <= 3 * raw_size as u64);
    assert_eq!(conn.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('bigrams','documents_content','unit_terms_content')",[],|r|r.get::<_,usize>(0)).unwrap(),0);
}
#[test]
fn sealed_mixed_sources_disclose_only_the_authorized_slice() {
    let f = Fixture::new();
    let public = "quantity approved";
    let secret = "withheld-other-topic-message";
    let mixed = format!("{public}\n{secret}");
    f.text("mixed", &mixed);
    f.text("foreign", secret);
    let mut records = vec![
        occurrence("mixed", "public", 0, public, DECISION),
        occurrence("mixed", "private", public.len() + 1, secret, "other"),
    ];
    records.push(occurrence("foreign", "private", 0, secret, "other"));
    f.store.import_records(100, records).unwrap();
    f.append(vec![Row::Anchor(Anchor {
        anchor_id: "approved".into(),
        revision_id: "mixed".into(),
        start_byte: 0,
        end_byte: public.len(),
        quote_sha256: sha256(public.as_bytes()),
    })]);
    f.approval("decision", &["approved"]);
    f.append(vec![Row::Decision(Decision {
        decision_key: "foreign".into(),
        title: "unrelated title sentinel".into(),
        topic_key: "other".into(),
    })]);
    f.store
        .submit(
            100,
            CandidateInput {
                producer_namespace: "sample".into(),
                idempotency_key: "unrelated-candidate-sentinel".into(),
                target_decision_key: None,
                rows: vec![Row::Source(Source {
                    source_id: "pending".into(),
                    namespace: "sample".into(),
                    upstream_object_id: "pending".into(),
                })],
                blobs: BTreeMap::new(),
                quote_anchors: vec![],
            },
        )
        .unwrap();
    let spec = TopicSpec {
        topic_key: DECISION.into(),
        decision_keys: vec![],
    };
    let policy = CoveragePolicy::default();
    let snap = f.snap(100);
    let parent = Checkpoint {
        store_id: snap.view().store_id.clone(),
        seq: snap.view().known_seq,
        root: snap.view().snapshot_root.clone(),
    };
    let out = f._temp.path("bundle");
    assert!(export_topic(&f.store, 100, &spec, &policy, None, &out).is_err());
    assert_eq!(
        seal_topic(&f.store, 100, None, &spec, &policy, false)
            .unwrap_err()
            .code,
        "SCOPE_DEPENDENCY_UNDISCLOSABLE"
    );
    assert!(
        seal_topic(
            &f.store,
            100,
            None,
            &TopicSpec {
                decision_keys: vec!["foreign".into()],
                ..spec.clone()
            },
            &policy,
            true
        )
        .is_err()
    );
    let seal = seal_topic(&f.store, 100, Some(parent.seq), &spec, &policy, true).unwrap();
    assert_eq!(seal.seq, parent.seq + 1);
    assert_eq!(
        seal_topic(&f.store, 100, Some(parent.seq), &spec, &policy, true).unwrap(),
        seal
    );
    export_topic(&f.store, 100, &spec, &policy, Some(seal.seq), &out).unwrap();
    for entry in fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().path())
        .chain(
            fs::read_dir(out.join("disclosed"))
                .unwrap()
                .map(|e| e.unwrap().path()),
        )
        .filter(|p| p.is_file())
    {
        let bytes = fs::read(entry).unwrap();
        for forbidden in [
            secret,
            "unrelated-candidate-sentinel",
            "unrelated title sentinel",
        ] {
            assert!(
                !bytes
                    .windows(forbidden.len())
                    .any(|w| w == forbidden.as_bytes())
            );
        }
    }
    let v = verify_bundle(&out, Some(&seal));
    assert_eq!(v.replay, ReplayVerdict::Pass, "{:?}", v.error);
    assert_eq!(v.checkpoint, CheckpointVerdict::Matched);
    assert_eq!(
        verify_bundle(&out, Some(&parent)).checkpoint,
        CheckpointVerdict::ScopeCheckpointRequired
    );
    assert_eq!(
        verify_bundle(&out, None).checkpoint,
        CheckpointVerdict::Unanchored
    );
    fs::write(out.join("extra"), b"extra").unwrap();
    assert_eq!(verify_bundle(&out, None).replay, ReplayVerdict::Fail);
    fs::remove_file(out.join("extra")).unwrap();
    let file = out.join("disclosed").join(sha256(public.as_bytes()));
    fs::write(file, b"changed").unwrap();
    assert_eq!(verify_bundle(&out, Some(&seal)).replay, ReplayVerdict::Fail);
}

#[test]
fn original_v1_and_v2_checkpoints_remain_readable_and_searchable() {
    for (schema, fixture) in [
        (1, include_str!("../fixtures/m0-bundle.json")),
        (2, include_str!("../fixtures/v2-bundle.json")),
    ] {
        let files: BTreeMap<String, String> = strict_json(fixture.as_bytes()).unwrap();
        let temp = Temp::new();
        fs::create_dir(temp.path("blobs")).unwrap();
        for (name, data) in &files {
            fs::write(temp.path(name), data).unwrap();
        }
        let prefix: Value = strict_json(files["prefix.json"].as_bytes()).unwrap();
        let meta: StoreMeta = serde_json::from_value(prefix["meta"].clone()).unwrap();
        assert_eq!(meta.schema_version, schema);
        let receipt: Value = strict_json(files["bundle_receipt.json"].as_bytes()).unwrap();
        let cp = Checkpoint {
            store_id: meta.store_id.clone(),
            seq: receipt["snapshot_seq"].as_u64().unwrap(),
            root: receipt["snapshot_root"].as_str().unwrap().into(),
        };
        assert_eq!(
            verify_bundle(&temp.0, Some(&cp)).replay,
            ReplayVerdict::Pass
        );
        let db = temp.path("old.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL;CREATE TABLE store_meta(singleton,store_id,schema_version,created_utc_us);CREATE TABLE transactions(tx_seq,wall_utc_us,recorded_utc_us,prev_root,tx_root,rows_json);CREATE TABLE blobs(sha256,bytes,created_seq);").unwrap();
        conn.execute(
            "INSERT INTO store_meta VALUES(1,?,?,?)",
            rusqlite::params![meta.store_id, schema, meta.created_utc_us],
        )
        .unwrap();
        for tx in prefix["transactions"].as_array().unwrap() {
            let seq = tx["tx_seq"].as_u64().unwrap();
            conn.execute(
                "INSERT INTO transactions VALUES(?,?,?,?,?,?)",
                rusqlite::params![
                    seq,
                    tx["wall_utc_us"].as_i64(),
                    tx["recorded_utc_us"].as_i64(),
                    tx["prev_root"].as_str(),
                    tx["tx_root"].as_str(),
                    canonical(&tx["rows"]).unwrap()
                ],
            )
            .unwrap();
            for row in tx["rows"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["table"] == "blob")
            {
                let digest = row["record"]["sha256"].as_str().unwrap();
                conn.execute(
                    "INSERT INTO blobs VALUES(?,?,?)",
                    rusqlite::params![digest, files[&format!("blobs/{digest}")].as_bytes(), seq],
                )
                .unwrap();
            }
        }
        drop(conn);
        let store = Store::open(&db).unwrap();
        assert_eq!(
            store
                .snapshot(100, Known::Latest)
                .unwrap()
                .view()
                .snapshot_root,
            cp.root
        );
        assert_eq!(
            store.import_records(10, vec![]).unwrap_err().code,
            "SCHEMA_VERSION"
        );
        let index = temp.path("search.db");
        store
            .with_search_snapshot(i64::MAX, Known::Latest, |r| {
                rebuild_reader(r, &index, None)?;
                let q = if schema == 1 { "units" } else { "archive" };
                let result = search_records(
                    r,
                    &index,
                    Query {
                        query: q,
                        ..Default::default()
                    },
                    QueryMode::Terms,
                    None,
                    |s| r.root_at(s),
                    None,
                )?;
                assert!(!result.hits.is_empty());
                assert_eq!(result.hits[0].source_kind, "revision_local");
                Ok(())
            })
            .unwrap();
        assert_eq!(
            store
                .snapshot(100, Known::Latest)
                .unwrap()
                .ledger()
                .meta
                .schema_version,
            schema
        );
    }
}
#[test]
fn full_disclosure_and_seal_inventory_are_authenticated() {
    let f = Fixture::new();
    f.text("note", "evidence for one decision");
    f.approval("action", &["note"]);
    let topic = TopicSpec {
        topic_key: DECISION.into(),
        decision_keys: vec![],
    };
    let policy = CoveragePolicy::default();
    let cp = seal_topic(&f.store, 100, None, &topic, &policy, false).unwrap();
    let dir = f._temp.path("scope");
    export_topic(&f.store, 100, &topic, &policy, None, &dir).unwrap();
    let input: Value = strict_json(&fs::read(dir.join("scope_inputs.json")).unwrap()).unwrap();
    assert_eq!(input["disclosed"][0]["full"], true);
    let original = fs::read(dir.join("seal_tx.json")).unwrap();
    let mut forged: Value = strict_json(&original).unwrap();
    forged["rows"][0]["record"]["topic_key"] = json!("other");
    fs::write(dir.join("seal_tx.json"), canonical(&forged).unwrap()).unwrap();
    let result = verify_bundle(&dir, Some(&cp));
    assert_eq!(
        (result.replay, result.checkpoint),
        (ReplayVerdict::Fail, CheckpointVerdict::Mismatch)
    );
    fs::write(dir.join("seal_tx.json"), original).unwrap();
    let file = dir.join("topic_spec.json");
    let original = fs::read(&file).unwrap();
    fs::write(&file, [original.as_slice(), b"\n"].concat()).unwrap();
    assert_eq!(verify_bundle(&dir, Some(&cp)).replay, ReplayVerdict::Fail);
    fs::remove_file(&file).unwrap();
    assert_eq!(verify_bundle(&dir, Some(&cp)).replay, ReplayVerdict::Fail);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("manifest.json"), file).unwrap();
        assert_eq!(verify_bundle(&dir, None).replay, ReplayVerdict::Fail);
    }
}
#[test]
fn verified_blob_cache_and_knowledge_watermark_share_one_read_transaction() {
    let f = Fixture::new();
    f.text("a", "retained body");
    let digest = sha256(b"retained body");
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            let seq = r.watermark().known_seq;
            let first = r.blob(&digest)?;
            f.text("b", "later body");
            assert!(!r.metadata().revisions.contains_key("b"));
            assert!(r.root_at(seq + 1).is_err());
            assert!(std::rc::Rc::ptr_eq(&first, &r.blob(&digest)?));
            Ok(())
        })
        .unwrap();
    let conn = Connection::open(&f.db).unwrap();
    conn.execute_batch("DROP TRIGGER immutable_blobs_UPDATE")
        .unwrap();
    conn.execute(
        "UPDATE blobs SET bytes=? WHERE sha256=?",
        rusqlite::params![b"modified body".as_slice(), digest],
    )
    .unwrap();
    let err = f
        .store
        .with_search_snapshot(100, Known::Latest, |_| Ok(()))
        .unwrap_err();
    assert_eq!(err.code, "CHECKPOINT_INTEGRITY");
}

#[test]
fn compact_postings_preserve_substrings_and_cli_surface() {
    let f = Fixture::new();
    let text = "ABC-9123X 中文连续词 1,234.50%";
    f.text("rev", text);
    let file = f._temp.path("records.json");
    let row = occurrence("rev", "r", 0, text, "alpha");
    fs::write(&file, canonical(&vec![row.clone()]).unwrap()).unwrap();
    success(command(&[
        "import-records",
        "--db",
        path(&f.db),
        "--file",
        path(&file),
    ]));
    build(&f);
    for needle in [
        "中文",
        "文连",
        "连续词",
        "BC-91",
        "23X",
        "12",
        "1,23",
        "234.5",
        "50%",
    ] {
        let r = success(command(&[
            "search",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
            "--query-mode",
            "literal",
            "--query",
            needle,
            "--topic",
            "alpha",
            "--scan-budget",
            "0",
        ]));
        assert_eq!(r["hits"][0]["excerpt"], needle, "{r}");
        assert_eq!(r["hits"][0]["winning_occurrence_id"], row.occurrence_id);
    }
    let old = success(command(&[
        "search",
        "--db",
        path(&f.db),
        "--index",
        path(&f.index),
        "--unit",
        "revision",
        "--query",
        "中文",
    ]));
    assert!(old["hits"][0].get("record_id").is_none());
    assert!(rebuild(&f.snap(100), &f.db).is_err());
    assert!(f.store.snapshot(100, Known::Latest).is_ok());
}
#[test]
fn scoped_cli_exports_by_seal_and_rejects_stale_writers() {
    let f = Fixture::new();
    f.text("note", "scope evidence");
    f.approval("approved", &["note"]);
    let topic = TopicSpec {
        topic_key: DECISION.into(),
        decision_keys: vec![DECISION.into()],
    };
    let policy = CoveragePolicy {
        scopes: [(
            "source".into(),
            CoverageWindow {
                from_utc_us: 1,
                to_utc_us: 999,
            },
        )]
        .into(),
    };
    let spec = f._temp.path("topic.json");
    let rules = f._temp.path("coverage.json");
    fs::write(&spec, canonical(&topic).unwrap()).unwrap();
    fs::write(&rules, canonical(&policy).unwrap()).unwrap();
    let head = f.snap(100);
    let cp = success(command(&[
        "seal-topic",
        "--db",
        path(&f.db),
        "--topic",
        path(&spec),
        "--policy",
        path(&rules),
        "--valid-at",
        THU,
        "--known-seq",
        &head.view().known_seq.to_string(),
    ]));
    let seq = cp["seq"].as_u64().unwrap();
    let out = f._temp.path("handoff");
    success(command(&[
        "export",
        "--scope",
        "topic",
        "--db",
        path(&f.db),
        "--seal-seq",
        &seq.to_string(),
        "--out",
        path(&out),
    ]));
    let check = format!(
        "{}:{seq}:{}",
        cp["store_id"].as_str().unwrap(),
        cp["root"].as_str().unwrap()
    );
    let v = success(command(&[
        "verify",
        "--bundle",
        path(&out),
        "--checkpoint",
        &check,
    ]));
    assert_eq!(v["verification_scope"], "topic_scope");
    assert_eq!(v["content_seq"], head.view().known_seq);
    let parent = format!(
        "{}:{}:{}",
        head.view().store_id,
        head.view().known_seq,
        head.view().snapshot_root
    );
    let result = command(&["verify", "--bundle", path(&out), "--checkpoint", &parent]);
    assert!(!result.status.success());
    let v: Value = strict_json(&result.stdout).unwrap();
    assert_eq!(v["checkpoint"], "scope_checkpoint_required");
    f.text("later", "new data");
    assert_eq!(
        seal_topic(&f.store, 100, Some(seq), &topic, &policy, false)
            .unwrap_err()
            .code,
        "STALE_PRECONDITION"
    );
}
#[test]
fn mcp_occurrence_evidence_and_search_use_the_same_pinned_span() {
    let f = Fixture::new();
    let text = "first\nsecond result";
    f.text("rev", text);
    let row = occurrence("rev", "entry", 6, "second result", "topic");
    let seq = f.store.import_records(100, vec![row.clone()]).unwrap();
    build(&f);
    let server = boatmem_mcp::Server::new(f.store.clone(), &f.index);
    let msg = |id, name: &str, args: Value| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}});
    let input=[json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}),json!({"jsonrpc":"2.0","method":"notifications/initialized"}),msg(2,"boatmem_search",json!({"query":"result","topic":"topic","known_seq":seq})),msg(3,"verimem_get_evidence",json!({"occurrence_id":row.occurrence_id,"known_seq":seq})),msg(4,"get_evidence",json!({"occurrence_id":row.occurrence_id,"known_seq":seq-1})),msg(5,"get_evidence",json!({"revision_id":"rev","start_byte":6,"end_byte":12}))].map(|m|format!("{m}\n")).concat();
    let mut out = vec![];
    server.serve(input.as_bytes(), &mut out).unwrap();
    let lines: Vec<Value> = std::str::from_utf8(&out)
        .unwrap()
        .lines()
        .map(|l| strict_json(l.as_bytes()).unwrap())
        .collect();
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "boatmem");
    let hit = &lines[1]["result"]["structuredContent"]["hits"][0];
    let evidence = &lines[2]["result"]["structuredContent"];
    assert_eq!(hit["winning_occurrence_id"], evidence["occurrence_id"]);
    assert_eq!(hit["unit_quote_sha256"], evidence["unit_quote_sha256"]);
    assert_eq!(evidence["excerpt"], "second result");
    assert_eq!(lines[3]["result"]["isError"], true);
    assert_eq!(lines[4]["result"]["structuredContent"]["excerpt"], "second");
}

#[test]
fn overlapping_edge_retraction_hides_the_whole_record() {
    let f = Fixture::new();
    let text = "public left — withdrawn — public right";
    let start = text.find("withdrawn").unwrap();
    f.text("line", text);
    f.text("tombstone-proof", "test notice");
    let row = occurrence("line", "record", 0, text, "topic");
    f.store.import_records(100, vec![row]).unwrap();
    f.append(vec![Row::Anchor(Anchor {
        anchor_id: "inside".into(),
        revision_id: "line".into(),
        start_byte: start,
        end_byte: start + 9,
        quote_sha256: sha256(b"withdrawn"),
    })]);
    let k = f.approval("active", &["inside"]).tx_seq;
    build(&f);
    f.tombstone("withdraw", edge("active", "inside"), 14);
    assert!(find(&f, "public", Known::Latest).hits.is_empty());
    assert_eq!(find(&f, "public", Known::Seq(k)).hits.len(), 1);
    let historical = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            search_records(
                r,
                &f.index,
                Query {
                    query: "public",
                    mode: Mode::HistoricalEvidence,
                    ..Default::default()
                },
                QueryMode::Terms,
                None,
                |s| r.root_at(s),
                None,
            )
        })
        .unwrap();
    assert!(historical.hits[0].hit.retracted);
}

#[test]
fn natural_cjk_question_with_framing_and_full_record_excerpt() {
    let f = Fixture::new();
    let line = "[2025-12-01｜测试员甲｜未签] 测试员甲说明本次样件校准方案仍在等待正式确认，暂未签署放行单。详细背景补充说明用于拉长前缀字节数超过一百二十字节阈值。 原话：样件校准参数为12毫米，当前未签放行。";
    f.text("daily-0", line);
    f.store
        .import_records(
            100,
            vec![occurrence("daily-0", "rec-0", 0, line, "topic-a")],
        )
        .unwrap();
    build(&f);
    let results = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            search_records(
                r,
                &f.index,
                Query {
                    query: "只看2025-12-01关于校准的讨论，测试员甲当时是怎么说的？未签吗？",
                    scan_budget: 1,
                    ..Default::default()
                },
                QueryMode::Natural,
                None,
                |s| r.root_at(s),
                None,
            )
        })
        .unwrap();
    assert_eq!(results.hits.len(), 1);
    let hit = &results.hits[0];
    assert_eq!(hit.record_id, "rec-0");
    assert!(
        hit.hit
            .window_excerpt
            .contains("原话：样件校准参数为12毫米，当前未签放行。")
    );
    assert_eq!(hit.hit.window_excerpt, line);
}

#[test]
fn natural_mode_preserves_two_char_nouns_containing_common_morphemes() {
    let f = Fixture::new();
    let doc = "第一条记录只提到时效要求。\n第二条记录只提到存在差异。\n";
    f.text("daily-1", doc);
    let second = doc.find("第二条").unwrap();
    f.store
        .import_records(
            100,
            vec![
                occurrence(
                    "daily-1",
                    "rec-a",
                    0,
                    "第一条记录只提到时效要求。",
                    "topic-a",
                ),
                occurrence(
                    "daily-1",
                    "rec-b",
                    second,
                    "第二条记录只提到存在差异。",
                    "topic-a",
                ),
            ],
        )
        .unwrap();
    build(&f);
    let results = find(&f, "时效 存在", Known::Latest);
    assert_eq!(results.hits.len(), 2);
    assert!(results.hits.iter().all(|h| h.hit.coverage_ratio < 1.0));
}
