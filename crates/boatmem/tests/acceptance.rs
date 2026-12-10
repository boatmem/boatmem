use boatmem_compile::{CheckpointVerdict, ReplayVerdict, export, verify_bundle};
use boatmem_protocol::*;
use boatmem_search::{DEFAULT_SCAN_BUDGET, Mode, Query, rebuild, search};
use boatmem_store::{Known, Store, time};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_boatmem");
const DECISION: &str = "shipment";
const THU: &str = "2026-12-03T23:59:59.999999+08:00";

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("boatmem-acceptance-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli() -> Command {
    let mut cli = Command::new(BIN);
    for key in [
        "BOATMEM_EMBED_URL",
        "BOATMEM_EMBED_MODEL",
        "BOATMEM_EMBED_PROVIDER",
        "BOATMEM_EMBED_API_KEY",
        "BOATMEM_ALIASES_FILE",
        "BOATMEM_DEPLOYMENT_EPOCH",
        "BOATMEM_EMBED_DIMENSION",
        "VERIMEM_EMBED_URL",
        "VERIMEM_EMBED_MODEL",
        "VERIMEM_EMBED_API_KEY",
        "VERIMEM_ALIASES_FILE",
        "VERIMEM_DEPLOYMENT_EPOCH",
        "VERIMEM_EMBED_DIMENSION",
    ] {
        cli.env_remove(key);
    }
    cli
}

fn command(args: &[&str]) -> Output {
    cli().args(args).output().unwrap()
}
fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    strict_json(&output.stdout).unwrap()
}
fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}
fn units(value: i64) -> Terms {
    Quantity {
        value,
        unit: "units".into(),
    }
    .into()
}

struct Fixture {
    _temp: Temp,
    store: Store,
    db: PathBuf,
    index: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let temp = Temp::new();
        let db = temp.path("ledger.db");
        let index = temp.path("search.db");
        let store = Store::init(&db).unwrap();
        store
            .append(
                1,
                vec![Row::Decision(Decision {
                    decision_key: DECISION.into(),
                    title: "Synthetic shipment".into(),
                    topic_key: DECISION.into(),
                })],
                &BTreeMap::new(),
            )
            .unwrap();
        Self {
            _temp: temp,
            store,
            db,
            index,
        }
    }
    fn append(&self, rows: Vec<Row>) -> Transaction {
        self.store.append(100, rows, &BTreeMap::new()).unwrap()
    }
    fn text(&self, id: &str, text: &str) {
        let digest = sha256(text.as_bytes());
        let mut rows = vec![Row::Source(Source {
            source_id: id.into(),
            namespace: "synthetic".into(),
            upstream_object_id: id.into(),
        })];
        let snapshot = self.snap(100);
        let mut bytes = BTreeMap::new();
        if !snapshot.ledger().blobs.contains_key(&digest) {
            rows.push(Row::Blob(Blob {
                sha256: digest.clone(),
                byte_len: text.len(),
            }));
            bytes.insert(digest.clone(), text.as_bytes().to_vec());
        }
        rows.extend([
            Row::Revision(Revision {
                revision_id: id.into(),
                source_id: id.into(),
                upstream_version: None,
                blob_sha256: digest.clone(),
                media_type: "text/plain".into(),
                parent_revision_id: None,
            }),
            Row::Anchor(Anchor {
                anchor_id: id.into(),
                revision_id: id.into(),
                start_byte: 0,
                end_byte: text.len(),
                quote_sha256: digest,
            }),
        ]);
        self.store.append(100, rows, &bytes).unwrap();
    }
    fn snap(&self, valid: i64) -> boatmem_store::Pinned {
        self.store.snapshot(valid, Known::Latest).unwrap()
    }
    fn state(&self, valid: i64) -> State {
        let snapshot = self.snap(valid);
        as_of(
            snapshot.ledger(),
            DECISION,
            valid,
            snapshot.view().known_seq,
        )
        .unwrap()
    }
    fn tombstone(&self, id: &str, target: Tombstone, effective: i64) -> Transaction {
        self.append(event(
            id,
            1,
            effective,
            Payload::Retraction {
                target,
                reason: "synthetic correction".into(),
                authority: "owner".into(),
            },
            &["tombstone-proof"],
            &[],
        ))
    }
    fn approval(&self, id: &str, anchors: &[&str]) -> Transaction {
        self.append(event(
            id,
            1,
            10,
            Payload::Decision {
                terms: DecisionAction::Approve { terms: units(300) },
            },
            anchors,
            &[],
        ))
    }
    fn rebuild(&self) {
        rebuild(&self.snap(100), &self.index).unwrap();
    }
}

fn event(
    id: &str,
    generation: u32,
    effective: i64,
    payload: Payload,
    anchors: &[&str],
    links: &[(Relation, &str)],
) -> Vec<Row> {
    let facet = match payload {
        Payload::Proposal { .. } => Some(Facet::Proposal),
        Payload::Execution { .. } => Some(Facet::Execution),
        Payload::Decision {
            terms:
                DecisionAction::Approve { .. }
                | DecisionAction::Amend { .. }
                | DecisionAction::Reopen { .. },
        } => Some(Facet::Approval),
        _ => None,
    };
    let claim_id = facet.map(|_| format!("{id}-claim"));
    let mut rows = Vec::new();
    if let Some(facet) = facet {
        rows.push(Row::Claim(Claim {
            claim_id: claim_id.clone().unwrap(),
            decision_key: DECISION.into(),
            generation,
            facet,
            subject_key: "shipment-quantity".into(),
        }));
    }
    rows.push(Row::Event(Event {
        event_id: id.into(),
        decision_key: DECISION.into(),
        generation,
        claim_id,
        effective_utc_us: effective,
        payload,
        epistemic_level: EpistemicLevel::FormalEvidence,
        actor: None,
    }));
    rows.extend(anchors.iter().map(|anchor| {
        Row::Evidence(Evidence {
            event_id: id.into(),
            anchor_id: (*anchor).into(),
            role: EvidenceRole::Primary,
        })
    }));
    rows.extend(links.iter().map(|(relation, target)| {
        Row::Link(Link {
            event_id: id.into(),
            relation: *relation,
            target_id: (*target).into(),
        })
    }));
    rows
}

fn edge(event_id: &str, anchor_id: &str) -> Tombstone {
    Tombstone::EvidenceEdge {
        event_id: event_id.into(),
        anchor_id: anchor_id.into(),
    }
}
fn revision(revision_id: &str) -> Tombstone {
    Tombstone::SourceRevision {
        revision_id: revision_id.into(),
    }
}
fn generation() -> Tombstone {
    Tombstone::DecisionGeneration {
        decision_key: DECISION.into(),
        generation: 1,
    }
}

#[test]
fn trap_cli_runs_six_cells_and_rebuilds_byte_identically() {
    let temp = Temp::new();
    let result = success(command(&["demo-trap", "--dir", path(&temp.0)]));
    let cells = result["cells"].as_array().unwrap();
    assert_eq!(cells.len(), 6);
    assert_eq!(cells[0]["state"]["authorization"], "none");
    assert_eq!(cells[1]["state"]["approval"]["quantity"]["value"], 300);
    assert_eq!(cells[2]["state"]["authorization"], "active");
    assert_eq!(cells[3]["state"]["authorization"], "paused");
    assert_eq!(cells[3]["state"]["executions"], json!([]));
    assert_eq!(cells[4]["state"]["discrepancies"], json!([]));
    assert_eq!(
        cells[4]["state"]["executions"][0]["terms"]["quantity"]["value"],
        200
    );
    assert_eq!(cells[5]["state"]["authorization"], "paused");
    assert_eq!(
        cells[5]["state"]["proposals"][0]["terms"]["quantity"]["value"],
        500
    );
    assert_eq!(cells[5]["state"]["approval"]["quantity"]["value"], 300);
    assert_eq!(
        cells[5]["state"]["discrepancies"][0]["anchors"],
        json!(["fri-pause", "thu-receipt"])
    );
    assert_eq!(
        cells[5]["state"]["executions"][0]["terms"]["quantity"]["value"],
        200
    );
    assert_eq!(result["monday_reimport_same_receipt"], true);
    assert_eq!(result["index_rebuild_byte_identical"], true);
    assert_eq!(
        result["offline_verification"],
        json!({"replay":"pass","checkpoint":"matched"})
    );
    let markdown = fs::read_to_string(temp.path("bundle/dossier.md")).unwrap();
    assert!(!markdown.contains("100 units"));
    assert!(!markdown.contains('\r'));
    assert!(markdown.ends_with('\n'));
    for needle in ["暂停", "AI", "件"] {
        let hits = success(command(&[
            "search",
            "--db",
            path(&temp.path("ledger.db")),
            "--index",
            path(&temp.path("search.db")),
            "--query",
            needle,
            "--valid-at",
            THU,
        ]));
        let hits = hits["hits"].as_array().unwrap();
        assert!(hits.iter().any(|hit| hit["excerpt"] == needle), "{needle}");
        assert!(hits.iter().all(|hit| {
            hit["excerpt"]
                .as_str()
                .unwrap()
                .eq_ignore_ascii_case(needle)
        }));
    }
    let earlier = success(command(&[
        "state",
        "--db",
        path(&temp.path("ledger.db")),
        "--decision",
        "initial-shipment",
        "--valid-at",
        THU,
        "--known-at",
        THU,
    ]));
    assert_eq!(earlier["known_seq"], 3);
    assert_eq!(earlier["state"], cells[4]["state"]);
}

#[test]
fn edge_retraction_two_to_one_and_one_to_zero_respects_both_clocks() {
    let f = Fixture::new();
    for id in ["first", "second", "tombstone-proof"] {
        f.text(id, id);
    }
    f.approval("approval", &["first", "second"]);
    let before = f.tombstone("retract-first", edge("approval", "first"), 20);
    assert_eq!(f.state(20).authorization, Status::Active);
    assert_eq!(f.state(20).anchors, ["second"]);
    f.tombstone("retract-second", edge("approval", "second"), 30);
    assert_eq!(f.state(29).authorization, Status::Active);
    assert_eq!(f.state(30).authorization, Status::Unsupported);
    let pinned = f.store.snapshot(30, Known::Seq(before.tx_seq)).unwrap();
    assert_eq!(
        as_of(pinned.ledger(), DECISION, 30, before.tx_seq)
            .unwrap()
            .authorization,
        Status::Active
    );
}

#[test]
fn loss_of_sole_pause_evidence_is_indeterminate() {
    let f = Fixture::new();
    for id in ["approved", "pause", "tombstone-proof"] {
        f.text(id, id);
    }
    f.approval("approval", &["approved"]);
    f.append(event(
        "pause",
        1,
        11,
        Payload::Decision {
            terms: DecisionAction::Pause,
        },
        &["pause"],
        &[(Relation::Controls, "approval")],
    ));
    assert_eq!(f.state(11).authorization, Status::Paused);
    f.tombstone("retract-pause", edge("pause", "pause"), 12);
    assert_eq!(f.state(12).authorization, Status::Indeterminate);
    assert_eq!(f.state(12).approval, Some(units(300)));
}

#[test]
fn revision_retraction_removes_every_edge_and_tombstone_is_irreversible() {
    let f = Fixture::new();
    f.text("evidence", "source proof");
    f.text("tombstone-proof", "withdrawal proof");
    f.approval("approval", &["evidence"]);
    f.append(event(
        "proposal",
        1,
        11,
        Payload::Proposal { terms: units(500) },
        &["evidence"],
        &[],
    ));
    f.tombstone("remove-source", revision("evidence"), 12);
    assert_eq!(f.state(12).authorization, Status::Unsupported);
    assert!(f.state(12).proposals.is_empty());
    let head = f.snap(100).view().clone();
    let invalid = event(
        "undo",
        1,
        13,
        Payload::Retraction {
            target: edge("remove-source", "tombstone-proof"),
            reason: "undo".into(),
            authority: "owner".into(),
        },
        &["tombstone-proof"],
        &[],
    );
    let err = f.store.append(100, invalid, &BTreeMap::new()).unwrap_err();
    assert!(err.message.contains("tombstones cannot be retracted"));
    assert_eq!(f.snap(100).view(), &head);
}

#[test]
fn closure_resists_reproposal_and_concurrent_reopens_allocate_once() {
    let f = Fixture::new();
    for id in ["approved", "tombstone-proof", "new-proposal", "reopened"] {
        f.text(id, id);
    }
    f.approval("approval", &["approved"]);
    f.tombstone("closure", generation(), 20);
    f.append(event(
        "new-proposal",
        1,
        21,
        Payload::Proposal { terms: units(500) },
        &["new-proposal"],
        &[],
    ));
    assert_eq!(f.state(21).authorization, Status::Closed);
    assert_eq!(f.state(21).generation, 1);
    let gate = std::sync::Barrier::new(2);
    let outcomes = std::thread::scope(|scope| {
        let submit = |id| {
            gate.wait();
            f.store.append(
                100,
                event(
                    id,
                    2,
                    22,
                    Payload::Decision {
                        terms: DecisionAction::Reopen { terms: units(250) },
                    },
                    &["reopened"],
                    &[(Relation::Reopens, "closure")],
                ),
                &BTreeMap::new(),
            )
        };
        let a = scope.spawn(move || submit("first-reopen"));
        let b = scope.spawn(move || submit("second-reopen"));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .into_iter()
            .find_map(|outcome| outcome.err())
            .unwrap()
            .code,
        "STALE_PRECONDITION"
    );
    assert_eq!(f.state(22).generation, 2);
    assert_eq!(f.state(22).authorization, Status::Active);
    assert_eq!(f.state(22).approval, Some(units(250)));
    assert!(f.state(22).proposals.is_empty());
}

#[test]
fn independent_authority_is_contested_and_ruling_needs_a_decision() {
    let f = Fixture::new();
    for id in ["a", "b", "conflict", "ruling", "settlement"] {
        f.text(id, id);
    }
    f.approval("first", &["a"]);
    f.append(event(
        "second",
        1,
        10,
        Payload::Decision {
            terms: DecisionAction::Approve { terms: units(400) },
        },
        &["b"],
        &[],
    ));
    assert_eq!(f.state(10).authorization, Status::Contested);
    assert_eq!(f.state(10).anchors, ["a", "b"]);
    f.append(event(
        "conflict",
        1,
        11,
        Payload::Conflict {
            reason: "incompatible quantities".into(),
        },
        &["conflict"],
        &[],
    ));
    assert_eq!(f.state(11).discrepancies.len(), 2);
    f.append(event(
        "ruling",
        1,
        12,
        Payload::Ruling {
            reviewer: "human".into(),
            rationale: "checked original".into(),
            scope: DECISION.into(),
            candidate_ids: vec![],
        },
        &["ruling"],
        &[(Relation::Resolves, "conflict")],
    ));
    assert_eq!(f.state(12).authorization, Status::Contested);
    assert_eq!(f.state(12).discrepancies.len(), 1);
    f.append(event(
        "settlement",
        1,
        13,
        Payload::Decision {
            terms: DecisionAction::Approve { terms: units(350) },
        },
        &["settlement"],
        &[
            (Relation::Supersedes, "first"),
            (Relation::Supersedes, "second"),
        ],
    ));
    assert_eq!(f.state(13).authorization, Status::Active);
    assert_eq!(f.state(13).approval, Some(units(350)));
}

#[test]
fn execution_counts_physical_occurrences_once_and_keeps_unknown_receipts_separate() {
    let f = Fixture::new();
    f.text("receipt", "signed evidence");
    assert!(f.state(10).executions.is_empty());
    for (id, key, value) in [
        ("a", Some("same"), 0),
        ("b", Some("same"), 0),
        ("c", None, 10),
        ("d", None, 10),
    ] {
        f.append(event(
            id,
            1,
            10,
            Payload::Execution {
                terms: units(value),
                occurrence_key: key.map(str::to_owned),
            },
            &["receipt"],
            &[],
        ));
    }
    let state = f.state(10);
    assert_eq!(state.executions.len(), 3);
    let known = state
        .executions
        .iter()
        .find(|execution| execution.occurrence_key.is_some())
        .unwrap();
    assert_eq!(known.terms, Some(units(0)));
    assert_eq!(known.receipts.len(), 2);
    f.append(event(
        "e",
        1,
        10,
        Payload::Execution {
            terms: units(5),
            occurrence_key: Some("same".into()),
        },
        &["receipt"],
        &[],
    ));
    let conflict = f.state(10);
    assert_eq!(conflict.executions[2].terms, None);
    assert_eq!(
        conflict.discrepancies[0].kind,
        "conflicting_execution_receipts"
    );
}

#[test]
fn search_reverifies_withdrawals_future_points_and_refills_pages() {
    let f = Fixture::new();
    for (id, text) in [
        ("a", "暂停 AI 件 first"),
        ("b", "暂停 AI 件 second"),
        ("c", "暂停 AI 件 third"),
        ("tombstone-proof", "retraction notice"),
    ] {
        f.text(id, text);
    }
    f.approval("approval", &["b"]);
    f.rebuild();
    f.tombstone("remove-a", revision("a"), 12);
    f.tombstone("remove-b", edge("approval", "b"), 12);
    f.text("d", "暂停 AI 件 fourth");
    let run = |d, mode, q, budget, offset| {
        search(
            &f.snap(d),
            &f.index,
            Query {
                query: q,
                mode,
                limit: 1,
                offset,
                scan_budget: budget,
                ..Query::default()
            },
            |seq| f.store.root_at(seq),
        )
    };
    for needle in ["暂停", "AI", "件", "AI 件"] {
        let first = run(12, Mode::Current, needle, DEFAULT_SCAN_BUDGET, 0).unwrap();
        assert_eq!(first.hits[0].revision_id, "c");
        let second = run(
            12,
            Mode::Current,
            needle,
            DEFAULT_SCAN_BUDGET,
            first.next_offset.unwrap(),
        )
        .unwrap();
        assert_eq!(second.hits[0].revision_id, "d");
        assert_eq!(second.next_offset, None);
        let historic = run(12, Mode::HistoricalEvidence, needle, DEFAULT_SCAN_BUDGET, 0).unwrap();
        assert_eq!(historic.hits[0].revision_id, "a");
        assert!(historic.hits[0].retracted);
    }
    assert_eq!(
        run(11, Mode::Current, "件", DEFAULT_SCAN_BUDGET, 0)
            .unwrap()
            .hits[0]
            .revision_id,
        "a"
    );
    assert_eq!(
        run(12, Mode::Current, "件", 1, 0).unwrap_err().code,
        "QUERY_BUDGET_EXCEEDED"
    );
    let foreign = Fixture::new();
    foreign.rebuild();
    let mismatch = search(
        &f.snap(12),
        &foreign.index,
        Query {
            query: "件",
            mode: Mode::Current,
            limit: 10,
            offset: 0,
            scan_budget: DEFAULT_SCAN_BUDGET,
            ..Query::default()
        },
        |seq| f.store.root_at(seq),
    );
    assert_eq!(mismatch.unwrap_err().code, "INDEX_MISMATCH");
}

#[test]
fn offline_verify_distinguishes_tampering_and_a_self_consistent_truncation() {
    let temp = Temp::new();
    let demo = success(command(&["demo-trap", "--dir", path(&temp.0)]));
    let checkpoint: Checkpoint = serde_json::from_value(demo["checkpoint"].clone()).unwrap();
    let checkpoint_arg = format!(
        "{}:{}:{}",
        checkpoint.store_id, checkpoint.seq, checkpoint.root
    );
    let db = temp.path("ledger.db");
    let truncated = temp.path("truncated");
    success(command(&[
        "export",
        "--db",
        path(&db),
        "--topic",
        "shipment",
        "--valid-at",
        THU,
        "--known-seq",
        "3",
        "--out",
        path(&truncated),
    ]));
    let proof = verify_bundle(&truncated, None);
    assert_eq!(proof.replay, ReplayVerdict::Pass);
    assert_eq!(proof.checkpoint, CheckpointVerdict::Unanchored);
    let result = command(&["verify", path(&truncated), "--checkpoint", &checkpoint_arg]);
    assert!(!result.status.success());
    assert_eq!(
        strict_json::<Value>(&result.stdout).unwrap(),
        json!({"replay":"pass", "checkpoint":"mismatch"})
    );
    let bundle = temp.path("bundle");
    fs::remove_file(db).unwrap();
    fs::remove_file(temp.path("search.db")).unwrap();
    assert_eq!(
        success(command(&[
            "verify",
            path(&bundle),
            "--checkpoint",
            &checkpoint_arg
        ])),
        json!({"replay":"pass", "checkpoint":"matched"})
    );
    let blob = fs::read_dir(bundle.join("blobs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let original = fs::read(&blob).unwrap();
    let mut mutated = original.clone();
    mutated[0] ^= 1;
    fs::write(&blob, mutated).unwrap();
    let verdict = verify_bundle(&bundle, Some(&checkpoint));
    assert_eq!(verdict.replay, ReplayVerdict::Fail);
    assert_eq!(verdict.checkpoint, CheckpointVerdict::Matched);
    assert!(verdict.error.unwrap().contains("blob digest"));
    fs::write(&blob, original).unwrap();
    fs::write(
        bundle.join("topic_spec.json"),
        br#"{"decision_keys":[],"topic_key":"shipment","topic_key":"shipment"}"#,
    )
    .unwrap();
    let failure = verify_bundle(&bundle, Some(&checkpoint));
    assert_eq!(failure.replay, ReplayVerdict::Fail);
    assert!(failure.error.unwrap().contains("duplicate JSON key"));
}

#[test]
fn offline_replay_rejects_forged_anchors_even_with_a_rehashed_prefix() {
    let f = Fixture::new();
    f.text("raw", "A中🙂\r\nB");
    f.approval("approval", &["raw"]);
    let snap = f.snap(20);
    let bundle = f._temp.path("bundle");
    export(
        &snap,
        &TopicSpec {
            topic_key: DECISION.into(),
            decision_keys: vec![],
        },
        &CoveragePolicy::default(),
        &bundle,
    )
    .unwrap();
    let ledger = snap.ledger();
    let mut txs = ledger.transactions.clone();
    for tx in &mut txs {
        for row in &mut tx.rows {
            if let Row::Anchor(anchor) = row {
                anchor.start_byte = 1;
                anchor.end_byte = 3;
            }
        }
    }
    let mut previous = GENESIS.to_owned();
    for tx in &mut txs {
        tx.prev_root = previous;
        tx.tx_root = transaction_root(&ledger.meta, tx).unwrap();
        previous = tx.tx_root.clone();
    }
    fs::write(
        bundle.join("prefix.json"),
        canonical(&json!({"meta": ledger.meta, "transactions":txs})).unwrap(),
    )
    .unwrap();
    let mut receipt: Value =
        strict_json(&fs::read(bundle.join("bundle_receipt.json")).unwrap()).unwrap();
    receipt["snapshot_root"] = json!(previous);
    fs::write(
        bundle.join("bundle_receipt.json"),
        canonical(&receipt).unwrap(),
    )
    .unwrap();
    let verdict = verify_bundle(&bundle, None);
    assert_eq!(verdict.replay, ReplayVerdict::Fail);
    assert!(verdict.error.unwrap().contains("UTF-8 scalar"));
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn stdio_mcp_exposes_five_tools_and_only_stages_writes() {
    let f = Fixture::new();
    f.text("original", "actual approval");
    f.approval("first", &["original"]);
    f.text("proposed", "proposed amendment");
    f.rebuild();
    let mut process = Process(
        cli()
            .args([
                "serve",
                "--db",
                path(&f.db),
                "--index",
                path(&f.index),
                "--stdio",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = process.0.stdin.take().unwrap();
    let mut output = BufReader::new(process.0.stdout.take().unwrap());
    let mut receive = |message: Value| -> Value {
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
        if message.get("id").is_none() {
            return Value::Null;
        }
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let response: Value = strict_json(line.as_bytes()).unwrap();
        assert_eq!(response["id"], message["id"]);
        response
    };
    let hello = receive(
        json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"acceptance","version":"1"}}}),
    );
    assert_eq!(hello["result"]["protocolVersion"], "2025-11-25");
    receive(json!({"jsonrpc":"2.0", "method":"notifications/initialized"}));
    let listing = receive(json!({"jsonrpc":"2.0", "id":2, "method":"tools/list"}));
    let names: Vec<_> = listing["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "search",
            "get_evidence",
            "get_state",
            "compile_topic",
            "submit_candidate"
        ]
    );
    let search_schema = &listing["result"]["tools"][0]["inputSchema"];
    assert_eq!(search_schema["additionalProperties"], false);
    for parameter in [
        "query",
        "mode",
        "limit",
        "offset",
        "valid_at_utc_us",
        "scan_budget",
        "require_all_terms",
        "exact_phrase",
        "context_bytes",
        "aliases",
    ] {
        assert!(
            search_schema["properties"].get(parameter).is_some(),
            "missing {parameter}"
        );
    }
    let submit_schema = &listing["result"]["tools"][4]["inputSchema"];
    assert_eq!(submit_schema["additionalProperties"], false);
    assert_eq!(
        submit_schema["properties"]["quote_anchors"]["items"]["additionalProperties"],
        false
    );
    let row_kinds: Vec<_> = submit_schema["$defs"]["row"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            assert_eq!(row["properties"]["record"]["additionalProperties"], false);
            row["properties"]["table"]["const"].as_str().unwrap()
        })
        .collect();
    assert_eq!(
        row_kinds,
        [
            "source", "blob", "revision", "anchor", "decision", "claim", "event", "evidence",
            "link", "coverage"
        ]
    );
    assert_eq!(
        submit_schema["$defs"]["terms"]["oneOf"][1]["properties"]["term_kind"]["const"],
        "statement"
    );
    let mut call = |id, name, arguments| {
        receive(json!({"jsonrpc":"2.0", "id":id, "method":"tools/call", "params":{"name":name,"arguments": arguments}}))["result"].clone()
    };
    let before = call(
        3,
        "get_state",
        json!({"decision_key": DECISION, "valid_at_utc_us":100}),
    );
    let before = &before["structuredContent"];
    assert_eq!(before["state"]["approval"]["quantity"]["value"], 300);
    for field in ["store_id", "valid_at_utc_us", "known_seq", "snapshot_root"] {
        assert!(before.get(field).is_some());
    }
    let staged = candidate("candidate-1", "amendment");
    let submitted = call(4, "submit_candidate", json!(staged));
    assert_eq!(submitted["isError"], false);
    let repeat = call(5, "submit_candidate", json!(staged));
    assert_eq!(submitted, repeat);
    let after = call(
        6,
        "get_state",
        json!({"decision_key": DECISION,"valid_at_utc_us":100}),
    );
    assert_eq!(before["state"], after["structuredContent"]["state"]);
    for forbidden in [
        json!({"path":"/etc/passwd"}),
        json!({"revision_id":"/etc/passwd"}),
        json!({"anchor_id":"original", "path":"/etc/passwd"}),
    ] {
        assert_eq!(call(7, "get_evidence", forbidden)["isError"], true);
    }
    let evidence = call(
        8,
        "get_evidence",
        json!({"anchor_id":"original", "valid_at_utc_us":100}),
    );
    assert_eq!(evidence["structuredContent"]["excerpt"], "actual approval");
    assert!(evidence["structuredContent"]["anchor"]["quote_sha256"].is_string());
    assert_eq!(call(9, "approve", json!({}))["isError"], true);
    let compiled = call(
        10,
        "compile_topic",
        json!({"topic_key":DECISION,"valid_at_utc_us":100}),
    );
    assert_eq!(
        compiled["structuredContent"]["manifest"]["states"][0]["approval"]["quantity"]["value"],
        300
    );
    assert!(compiled["structuredContent"]["bundle"].is_null());
    let search = call(
        11,
        "search",
        json!({"query":"actual", "valid_at_utc_us":100}),
    );
    assert_eq!(
        search["structuredContent"]["hits"][0]["revision_id"],
        "original"
    );
    let partial = call(
        12,
        "search",
        json!({"query":"ACTUAL absent", "valid_at_utc_us":100, "context_bytes":0}),
    );
    let partial = &partial["structuredContent"]["hits"][0];
    assert_eq!(partial["coverage_ratio"], 0.5);
    assert_eq!(partial["matched_terms"], json!(["ACTUAL"]));
    assert_eq!(partial["missing_terms"], json!(["absent"]));
    assert_eq!(partial["window_excerpt"], "actual");
    let strict = call(
        13,
        "search",
        json!({"query":"ACTUAL absent", "valid_at_utc_us":100, "require_all_terms":true}),
    );
    assert_eq!(strict["structuredContent"]["hits"], json!([]));
    let alias = call(
        14,
        "search",
        json!({"query":"actaul approval", "aliases":{"actaul":["actual"]}, "require_all_terms":true, "valid_at_utc_us":100}),
    );
    assert_eq!(alias["structuredContent"]["hits"][0]["coverage_ratio"], 1.0);
    assert_eq!(
        call(15, "search", json!({"query":"actual", "unused":true}))["isError"],
        true
    );

    f.text("quotes", "月面 AAA \r\n月面 AAA");
    let quote = |key, text, occurrence: Option<usize>| {
        json!({
            "producer_namespace": "synthetic-quotes", "idempotency_key": key,
            "quote_anchors":[{"anchor_id":key,"revision_id":"quotes","exact_quote":text,"occurrence_index":occurrence}]
        })
    };
    let before = f.snap(100).view().known_seq;
    for (id, args, code) in [
        (16, quote("missing", "aaa", None), "QUOTE_NOT_FOUND"),
        (17, quote("ambiguous", "月面", None), "AMBIGUOUS_QUOTE"),
        (18, quote("overlap", "AA", None), "AMBIGUOUS_QUOTE"),
        (
            19,
            quote("out-of-range", "月面", Some(2)),
            "QUOTE_NOT_FOUND",
        ),
    ] {
        let rejected = call(id, "submit_candidate", args);
        assert_eq!(rejected["isError"], true);
        assert_eq!(rejected["structuredContent"]["code"], code);
        if id == 18 {
            assert!(
                rejected["structuredContent"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("4 occurrences")
            );
        }
    }
    assert_eq!(f.snap(100).view().known_seq, before);
    let selected = quote("picked", "月面", Some(1));
    let staged = call(20, "submit_candidate", selected.clone());
    assert_eq!(staged["isError"], false);
    assert_eq!(call(21, "submit_candidate", selected), staged);
    let unique = call(
        22,
        "submit_candidate",
        quote("unique", "AAA \r\n月面", None),
    );
    assert_eq!(unique["isError"], false);
    let snap = f.snap(100);
    assert!(!snap.ledger().anchors.contains_key("picked"));
    let id = staged["structuredContent"]["candidate_id"]
        .as_str()
        .unwrap();
    let candidate = &snap.ledger().candidates[id].value;
    let expected = "月面 AAA \r\n".len();
    let [Row::Anchor(anchor)] = candidate.input.rows.as_slice() else {
        panic!("expected a staged anchor")
    };
    assert_eq!(anchor.start_byte, expected);
    assert_eq!(anchor.end_byte, expected + "月面".len());
    assert_eq!(anchor.quote_sha256, sha256("月面".as_bytes()));
    f.store
        .review(200, review_payload(candidate, None, ReviewAction::Approve))
        .unwrap();
    assert_eq!(f.snap(100).ledger().quote("picked").unwrap(), "月面");
}

fn candidate(key: &str, id: &str) -> CandidateInput {
    CandidateInput {
        quote_anchors: vec![],
        producer_namespace: "test-agent".into(),
        idempotency_key: key.into(),
        target_decision_key: Some(DECISION.into()),
        rows: event(
            id,
            1,
            15,
            Payload::Decision {
                terms: DecisionAction::Amend { terms: units(250) },
            },
            &["proposed"],
            &[(Relation::Amends, "first")],
        ),
        blobs: BTreeMap::new(),
    }
}

fn review_payload(
    candidate: &Candidate,
    head: Option<String>,
    action: ReviewAction,
) -> ReviewInput {
    ReviewInput {
        candidate_id: candidate.candidate_id.clone(),
        reviewer: "human".into(),
        action,
        reviewed_payload_sha256: candidate.payload_sha256.clone(),
        expected_target_head: head,
        note: "checked raw evidence".into(),
    }
}

#[test]
fn human_review_uses_candidate_digest_and_target_head_as_atomic_cas() {
    let f = Fixture::new();
    for id in ["original", "proposed", "new"] {
        f.text(id, id);
    }
    f.approval("first", &["original"]);
    let candidate = f
        .store
        .submit(102, candidate("review", "amendment"))
        .unwrap();
    let head = f.snap(20).ledger().target_head(DECISION);
    let mut bad = review_payload(&candidate, head.clone(), ReviewAction::Approve);
    bad.reviewed_payload_sha256 = GENESIS.into();
    assert_eq!(
        f.store.review(103, bad).unwrap_err().code,
        "STALE_PRECONDITION"
    );
    f.append(event(
        "new-proposal",
        1,
        12,
        Payload::Proposal { terms: units(500) },
        &["new"],
        &[],
    ));
    assert_eq!(
        f.store
            .review(104, review_payload(&candidate, head, ReviewAction::Approve))
            .unwrap_err()
            .code,
        "STALE_PRECONDITION"
    );
    let head = f.snap(20).ledger().target_head(DECISION);
    let input = review_payload(&candidate, head, ReviewAction::Approve);
    let review = f.store.review(104, input.clone()).unwrap();
    assert_eq!(f.state(20).approval, Some(units(250)));
    assert_eq!(review.resulting_tx_seq, Some(f.snap(20).view().known_seq));
    assert_eq!(
        f.store.review(104, input).unwrap_err().code,
        "STALE_PRECONDITION"
    );
}

fn http(addr: &str, host: &str, route: &str, body: Option<&Value>, origin: Option<&str>) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let body = body.map(Value::to_string);
    let method = if body.is_some() { "POST" } else { "GET" };
    write!(
        stream,
        "{method} {route} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n"
    )
    .unwrap();
    if let Some(origin) = origin {
        write!(stream, "Origin: {origin}\r\n").unwrap();
    }
    if let Some(body) = body {
        write!(
            stream,
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    } else {
        write!(stream, "\r\n").unwrap();
    }
    stream.flush().unwrap();
    let mut result = String::new();
    stream.read_to_string(&mut result).unwrap();
    result
}

#[test]
fn local_web_serves_embedded_assets_and_only_reviews_with_local_origin_and_cas() {
    let f = Fixture::new();
    for id in ["original", "proposed"] {
        f.text(id, id);
    }
    f.approval("first", &["original"]);
    let approval = f
        .store
        .submit(100, candidate("web-approve", "change"))
        .unwrap();
    let rejection = f
        .store
        .submit(101, candidate("web-reject", "reject-me"))
        .unwrap();
    let mut process = Process(
        cli()
            .args(["serve-web", "--db", path(&f.db), "--bind", "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut startup = String::new();
    BufReader::new(process.0.stderr.take().unwrap())
        .read_line(&mut startup)
        .unwrap();
    let origin = startup.trim().strip_prefix("Web review ").unwrap();
    let address = origin.strip_prefix("http://").unwrap();
    let root = http(address, address, "/", None, None);
    assert!(root.contains("200 OK") && root.contains("Pending candidates"));
    assert!(http(address, address, "/review.js", None, None).contains("showCandidate"));
    assert!(http(address, "external.invalid", "/", None, None).contains("403 Forbidden"));
    let review = json!(review_payload(
        &approval,
        f.snap(30).ledger().target_head(DECISION),
        ReviewAction::Approve
    ));
    assert!(
        http(
            address,
            address,
            "/api/review",
            Some(&review),
            Some("http://external.invalid")
        )
        .contains("403 Forbidden")
    );
    assert!(
        http(
            address,
            address,
            "/api/candidates",
            Some(&json!({})),
            Some(origin)
        )
        .contains(&approval.candidate_id)
    );
    assert!(
        http(
            address,
            address,
            "/api/evidence",
            Some(&json!({"anchor_id":"original"})),
            Some(origin)
        )
        .contains("\"excerpt\":\"original\"")
    );
    assert!(
        http(
            address,
            address,
            "/api/compile",
            Some(&json!({"topic_key": DECISION})),
            Some(origin)
        )
        .contains("coverage_unknown")
    );
    assert!(http(address, address, "/api/review", Some(&review), Some(origin)).contains("200 OK"));
    assert!(
        http(address, address, "/api/review", Some(&review), Some(origin)).contains("409 Conflict")
    );
    let reject = json!(review_payload(
        &rejection,
        f.snap(30).ledger().target_head(DECISION),
        ReviewAction::Reject
    ));
    assert!(http(address, address, "/api/review", Some(&reject), Some(origin)).contains("200 OK"));
    assert!(
        http(
            address,
            address,
            "/api/state",
            Some(&json!({"decision_key": DECISION})),
            Some(origin)
        )
        .contains("\"value\":250")
    );
    assert!(!f.snap(30).ledger().events.contains_key("reject-me"));
    assert!(
        !command(&["serve-web", "--db", path(&f.db), "--bind", "0.0.0.0:0"])
            .status
            .success()
    );
}

#[test]
fn cli_import_persists_raw_text_and_prevents_path_based_identity() {
    let temp = Temp::new();
    let db = temp.path("ledger.db");
    let raw = temp.path("first.txt");
    let moved = temp.path("moved.txt");
    fs::write(&raw, "\u{feff}A中🙂\r\nB").unwrap();
    success(command(&["init", "--db", path(&db)]));
    let import = |file: &Path| {
        success(command(&[
            "import",
            "--db",
            path(&db),
            "--file",
            path(file),
            "--object-id",
            "minutes",
            "--version",
            "1",
        ]))
    };
    let first = import(&raw);
    fs::rename(raw, &moved).unwrap();
    assert_eq!(first, import(&moved));
    let store = Store::open(db).unwrap();
    let snapshot = store.snapshot(time(THU).unwrap(), Known::Latest).unwrap();
    assert_eq!(snapshot.view().known_seq, 1);
    let blob = first["blob_sha256"].as_str().unwrap();
    assert_eq!(
        snapshot.ledger().bytes(blob).unwrap(),
        "\u{feff}A中🙂\r\nB".as_bytes()
    );
}

fn statement(key: &str, summary: &str) -> Terms {
    Terms::Statement {
        key: key.into(),
        summary: summary.into(),
        attributes: BTreeMap::from([("profile".into(), "synthetic".into())]),
    }
}

fn attributed(mut rows: Vec<Row>, level: EpistemicLevel, actor: &str) -> Vec<Row> {
    for row in &mut rows {
        if let Row::Event(event) = row {
            event.epistemic_level = level;
            event.actor = Some(actor.into());
        }
    }
    rows
}

#[test]
fn statement_heads_contest_until_explicitly_superseded() {
    let f = Fixture::new();
    f.text("a", "Use imaging mode");
    f.text("b", "Use radar mode");
    f.text("c", "Select imaging mode after review");
    let imaging = statement("imaging", "Use imaging mode");
    let radar = statement("radar", "Use radar mode");
    for (id, terms) in [("a", &imaging), ("b", &radar)] {
        f.append(event(
            id,
            1,
            10,
            Payload::Decision {
                terms: DecisionAction::Approve {
                    terms: terms.clone(),
                },
            },
            &[id],
            &[],
        ));
    }
    let state = f.state(10);
    assert_eq!(state.authorization, Status::Contested);
    assert_eq!(state.approval, None);
    assert_eq!(state.discrepancies[0].kind, "contested_authorization");
    assert_eq!(state.discrepancies[0].anchors, ["a", "b"]);
    f.append(event(
        "c",
        1,
        11,
        Payload::Decision {
            terms: DecisionAction::Amend {
                terms: imaging.clone(),
            },
        },
        &["c"],
        &[(Relation::Amends, "a"), (Relation::Supersedes, "b")],
    ));
    assert_eq!(f.state(10).authorization, Status::Contested);
    assert_eq!(f.state(11).authorization, Status::Active);
    assert_eq!(f.state(11).approval, Some(imaging));
}

#[test]
fn hearsay_decisions_cannot_grant_change_or_reopen_authority() {
    use EpistemicLevel::{Attributed, Hearsay};
    let f = Fixture::new();
    f.text("record", "Synthetic observation");
    f.text("tombstone-proof", "End generation one");
    let allowed = statement("observe", "Observe only");
    let rumor = statement("transmit", "Transmit immediately");
    let decision = |id, generation, at, terms, links: &[(Relation, &str)], tier| {
        f.append(attributed(
            event(
                id,
                generation,
                at,
                Payload::Decision { terms },
                &["record"],
                links,
            ),
            tier,
            "Operator",
        ));
    };
    decision(
        "hearsay-approve",
        1,
        2,
        DecisionAction::Approve {
            terms: rumor.clone(),
        },
        &[],
        Hearsay,
    );
    let unapproved = f.state(2);
    assert_eq!(unapproved.authorization, Status::None);
    assert_eq!(unapproved.approval, None);
    assert_eq!(
        unapproved.discrepancies[0].kind,
        "unverified_decision_claim"
    );
    assert_eq!(unapproved.discrepancies[0].anchors, ["record"]);
    assert_eq!(
        unapproved.discrepancies[0].events[0].actor.as_deref(),
        Some("Operator")
    );
    decision(
        "attributed-approve",
        1,
        3,
        DecisionAction::Approve {
            terms: allowed.clone(),
        },
        &[],
        Attributed,
    );
    decision(
        "hearsay-amend",
        1,
        4,
        DecisionAction::Amend {
            terms: rumor.clone(),
        },
        &[(Relation::Amends, "attributed-approve")],
        Hearsay,
    );
    decision(
        "hearsay-pause",
        1,
        5,
        DecisionAction::Pause,
        &[(Relation::Controls, "attributed-approve")],
        Hearsay,
    );
    assert_eq!(f.state(5).authorization, Status::Active);
    assert_eq!(f.state(5).approval, Some(allowed.clone()));
    decision(
        "actual-pause",
        1,
        6,
        DecisionAction::Pause,
        &[(Relation::Controls, "attributed-approve")],
        Attributed,
    );
    decision(
        "hearsay-resume",
        1,
        7,
        DecisionAction::Resume,
        &[(Relation::Controls, "actual-pause")],
        Hearsay,
    );
    let paused = f.state(7);
    assert_eq!(paused.authorization, Status::Paused);
    assert_eq!(paused.discrepancies.len(), 4);
    assert_eq!(paused.approval, Some(allowed.clone()));
    f.tombstone("close", generation(), 8);
    decision(
        "hearsay-reopen",
        2,
        9,
        DecisionAction::Reopen { terms: rumor },
        &[(Relation::Reopens, "close")],
        Hearsay,
    );
    let closed = f.state(9);
    assert_eq!(closed.authorization, Status::Closed);
    assert_eq!(closed.generation, 1);
    assert!(
        closed
            .discrepancies
            .iter()
            .any(|d| d.event_ids == ["hearsay-reopen"])
    );
    decision(
        "actual-reopen",
        2,
        10,
        DecisionAction::Reopen {
            terms: allowed.clone(),
        },
        &[(Relation::Reopens, "close")],
        Attributed,
    );
    let reopened = f.state(10);
    assert_eq!(reopened.authorization, Status::Active);
    assert_eq!(reopened.approval, Some(allowed));
    assert_eq!(reopened.generation, 2);
}

#[test]
fn hearsay_execution_stays_separate_and_dossier_verifies_offline() {
    use EpistemicLevel::{FormalEvidence, Hearsay};
    let f = Fixture::new();
    f.text("formal", "Signed observation\r\n```\n月面");
    f.text("reported", "Unconfirmed observation");
    let verified_terms = statement("radar", "Radar survey");
    let unverified_terms = statement("imaging", "Imaging survey");
    f.append(attributed(
        event(
            "approve",
            1,
            3,
            Payload::Decision {
                terms: DecisionAction::Approve {
                    terms: verified_terms.clone(),
                },
            },
            &["formal"],
            &[],
        ),
        FormalEvidence,
        "Reviewer",
    ));
    f.append(attributed(
        event(
            "proposal",
            1,
            2,
            Payload::Proposal {
                terms: unverified_terms.clone(),
            },
            &["reported"],
            &[],
        ),
        Hearsay,
        "Observer",
    ));
    for (id, tier, terms, actor) in [
        ("formal", FormalEvidence, &verified_terms, "Recorder"),
        ("reported", Hearsay, &unverified_terms, "Observer"),
    ] {
        f.append(attributed(
            event(
                id,
                1,
                5,
                Payload::Execution {
                    terms: terms.clone(),
                    occurrence_key: Some("orbit-01".into()),
                },
                &[id],
                &[],
            ),
            tier,
            actor,
        ));
    }
    let state = f.state(7);
    assert_eq!(state.approval, Some(verified_terms.clone()));
    assert_eq!(state.proposals[0].epistemic_level, Hearsay);
    assert_eq!(state.executions.len(), 2);
    let formal = state
        .executions
        .iter()
        .find(|entry| entry.epistemic_level == FormalEvidence)
        .unwrap();
    assert_eq!(formal.terms, Some(verified_terms));
    assert_eq!(formal.receipts.len(), 1);
    let hearsay = state
        .executions
        .iter()
        .find(|entry| entry.epistemic_level == Hearsay)
        .unwrap();
    assert_eq!(hearsay.terms, None);
    assert_eq!(hearsay.receipts[0].terms, unverified_terms);
    assert_eq!(hearsay.receipts[0].anchors, ["reported"]);
    assert_eq!(state.discrepancies.len(), 1);
    assert_eq!(state.discrepancies[0].kind, "unverified_execution_claim");
    assert_eq!(state.discrepancies[0].anchors, ["reported"]);

    let snap = f.snap(7);
    let topic = TopicSpec {
        topic_key: DECISION.into(),
        decision_keys: vec![],
    };
    let policy = CoveragePolicy::default();
    let output = f._temp.path("bundle");
    let compilation = export(&snap, &topic, &policy, &output).unwrap();
    let second = boatmem_compile::compile(&snap, &topic, &policy).unwrap();
    assert_eq!(compilation.dossier.as_bytes(), second.dossier.as_bytes());
    assert_eq!(compilation.manifest_json, second.manifest_json);
    let dossier = compilation.dossier;
    assert!(!dossier.contains('\r'));
    assert!(dossier.ends_with('\n'));
    for expected in [
        "## Coverage gaps",
        "### Approved terms",
        "Radar survey (radar)",
        "profile = synthetic",
        "### Proposals",
        "### Executions",
        "| orbit-01 | formal |",
        "`formal_evidence` | Recorder",
        "`hearsay` | Observer",
        "Unverified execution claim",
        "## Verified evidence",
        "````text\nSigned observation\\r\n```\n月面\n````",
    ] {
        assert!(
            dossier.contains(expected),
            "missing {expected:?}\n{dossier}"
        );
    }
    let checkpoint = format!(
        "{}:{}:{}",
        snap.view().store_id,
        snap.view().known_seq,
        snap.view().snapshot_root
    );
    fs::remove_file(&f.db).unwrap();
    assert_eq!(
        success(command(&[
            "verify",
            path(&output),
            "--checkpoint",
            &checkpoint
        ])),
        json!({"replay":"pass", "checkpoint":"matched"})
    );
    fs::write(
        output.join("dossier.md"),
        dossier.replace("Recorder", "Different actor"),
    )
    .unwrap();
    assert!(!command(&["verify", path(&output)]).status.success());
}

#[test]
fn mixed_language_search_ranks_coverage_then_proximity_and_respects_phrase_and_aliases() {
    let f = Fixture::new();
    for (id, content) in [
        (
            "a",
            "月面 here is a long gap between the records 信标 1,120",
        ),
        ("b", "星月面 观测信标 1,120🌕夜"),
        ("c", "月面 only"),
        ("d", "星月面 观测信标 1,120🌕夜"),
        ("e", "beacon 1120"),
    ] {
        f.text(id, content);
    }
    f.rebuild();
    let aliases = BTreeMap::from([("bacon".into(), vec!["beacon".into()])]);
    let run = |query| search(&f.snap(20), &f.index, query, |seq| f.store.root_at(seq));
    let query = Query {
        query: "月面　信标 1120",
        limit: 2,
        ..Query::default()
    };
    let results = run(query).unwrap();
    assert_eq!(
        results
            .hits
            .iter()
            .map(|hit| hit.revision_id.as_str())
            .collect::<Vec<_>>(),
        ["b", "d"]
    );
    assert_eq!(results.hits[0].matched_terms, ["月面", "信标", "1120"]);
    assert!(results.hits[0].missing_terms.is_empty());
    let page_two = run(Query {
        offset: results.next_offset.unwrap(),
        ..query
    })
    .unwrap();
    assert_eq!(page_two.hits[0].revision_id, "a");
    // The partial numeric match has the same coverage as the partial CJK match.
    let page_three = run(Query {
        offset: page_two.next_offset.unwrap(),
        ..query
    })
    .unwrap();
    assert_eq!(page_three.hits[0].revision_id, "c");
    assert_eq!(page_three.hits[0].coverage_ratio, 1.0 / 3.0);
    assert_eq!(page_two.hits[1].revision_id, "e");
    assert_eq!(page_three.hits[0].missing_terms, ["信标", "1120"]);
    assert_eq!(
        run(Query {
            require_all_terms: true,
            limit: 20,
            ..query
        })
        .unwrap()
        .hits
        .len(),
        3
    );
    assert!(
        run(Query {
            exact_phrase: true,
            ..query
        })
        .unwrap()
        .hits
        .is_empty()
    );
    assert_eq!(
        run(Query {
            query: "beacon 1,120",
            exact_phrase: true,
            ..Query::default()
        })
        .unwrap()
        .hits[0]
            .excerpt,
        "beacon 1120"
    );
    let alias = run(Query {
        query: "BACON",
        aliases: Some(&aliases),
        ..Query::default()
    })
    .unwrap();
    assert_eq!(alias.hits[0].excerpt, "beacon");
    assert_eq!(alias.hits[0].matched_terms, ["BACON"]);
    let number = run(Query {
        query: "1120",
        context_bytes: 3,
        ..Query::default()
    })
    .unwrap();
    let hit = number
        .hits
        .iter()
        .find(|hit| hit.revision_id == "b")
        .unwrap();
    assert_eq!(hit.excerpt, "1,120");
    let snap = f.snap(20);
    let raw = std::str::from_utf8(snap.ledger().bytes(&hit.blob_sha256).unwrap()).unwrap();
    assert_eq!(raw, "星月面 观测信标 1,120🌕夜");
    assert_eq!(&raw[hit.start_byte..hit.end_byte], hit.excerpt);
    assert_eq!(
        &raw[hit.window_start_byte..hit.window_end_byte],
        hit.window_excerpt
    );
    assert_eq!(hit.window_excerpt, " 1,120");
    // 2-char CJK multi-term query uses the bigram index without triggering canonical scan budget.
    let bigram_hit = run(Query {
        query: "月面 信标",
        scan_budget: 1,
        ..Query::default()
    })
    .unwrap();
    assert!(!bigram_hit.hits.is_empty());
    assert_eq!(bigram_hit.hits[0].matched_terms, vec!["月面", "信标"]);
    // 1-char query falls back to bounded canonical scan and enforces scan_budget.
    assert_eq!(
        run(Query {
            query: "夜",
            scan_budget: 1,
            ..Query::default()
        })
        .unwrap_err()
        .code,
        "QUERY_BUDGET_EXCEEDED"
    );
}

#[test]
fn current_search_context_does_not_expose_revoked_bytes() {
    let f = Fixture::new();
    let raw = "visible left\n撤回 token\nvisible right";
    f.text("document", raw);
    f.text("tombstone-proof", "withdraw scoped evidence");
    let hidden = "撤回 token";
    let start = raw.find(hidden).unwrap();
    f.append(vec![Row::Anchor(Anchor {
        anchor_id: "hidden".into(),
        revision_id: "document".into(),
        start_byte: start,
        end_byte: start + hidden.len(),
        quote_sha256: sha256(hidden.as_bytes()),
    })]);
    f.approval("approval", &["hidden"]);
    f.rebuild();
    f.tombstone("withdraw", edge("approval", "hidden"), 14);
    let run = |mode, query| {
        search(
            &f.snap(14),
            &f.index,
            Query {
                query,
                mode,
                ..Query::default()
            },
            |seq| f.store.root_at(seq),
        )
        .unwrap()
    };
    let result = run(Mode::Current, "visible token");
    assert_eq!(result.hits[0].matched_terms, ["visible"]);
    assert_eq!(result.hits[0].missing_terms, ["token"]);
    assert_eq!(result.hits[0].window_excerpt, "visible left\n");
    let historical = run(Mode::HistoricalEvidence, "token");
    assert!(
        historical
            .hits
            .iter()
            .any(|hit| hit.revision_id == "document" && hit.retracted)
    );
}

#[test]
fn import_dir_is_sorted_reports_invalid_text_and_tracks_reversions() {
    let temp = Temp::new();
    let dir = temp.path("sources");
    let db = temp.path("ledger.db");
    let store = Store::init(&db).unwrap();
    fs::create_dir_all(dir.join("nested")).unwrap();
    fs::write(dir.join("z.txt"), "Z line\r\n").unwrap();
    fs::write(dir.join("a.MD"), "月面").unwrap();
    fs::write(dir.join("nested/b.txt"), "Nested").unwrap();
    fs::write(dir.join("nested/binary.txt"), [0xff, 0]).unwrap();
    fs::write(dir.join("other.log"), "Ignored").unwrap();
    let run = |extensions: &[&str]| {
        let mut args = vec![
            "import-dir",
            "--db",
            path(&db),
            "--dir",
            path(&dir),
            "--namespace",
            "sample",
        ];
        args.extend_from_slice(extensions);
        success(command(&args))
    };
    let report = run(&[]);
    assert_eq!(report["imported"], 3);
    assert_eq!(report["unchanged"], 0);
    assert_eq!(report["skipped_non_utf8"][0]["path"], "nested/binary.txt");
    assert_eq!(report["final_tx_seq"], 3);
    let snapshot = store.snapshot(0, Known::Latest).unwrap();
    let order = snapshot
        .ledger()
        .transactions
        .iter()
        .flat_map(|tx| &tx.rows)
        .filter_map(|row| {
            if let Row::Source(source) = row {
                Some(source.upstream_object_id.as_str())
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(order, ["a.MD", "nested/b.txt", "z.txt"]);
    let repeat = run(&[]);
    assert_eq!(repeat["unchanged"], 3);
    assert_eq!(repeat["final_tx_seq"], 3);
    fs::write(dir.join("z.txt"), "Z changed").unwrap();
    assert_eq!(run(&[])["imported"], 1);
    fs::write(dir.join("z.txt"), "Z line\r\n").unwrap();
    assert_eq!(run(&[])["final_tx_seq"], 5);
    let log = run(&["--extensions", "log"]);
    assert_eq!(log["imported"], 1);
    assert_eq!(log["final_tx_seq"], 6);
    let latest = store.snapshot(0, Known::Latest).unwrap();
    let last = latest
        .ledger()
        .revisions
        .values()
        .find(|row| row.seq == 5)
        .unwrap();
    let parent = &latest.ledger().revisions[last.value.parent_revision_id.as_ref().unwrap()];
    assert_eq!(parent.seq, 4);
    assert_eq!(
        latest.ledger().bytes(&last.value.blob_sha256).unwrap(),
        b"Z line\r\n"
    );
}

#[test]
fn coverage_import_rolls_back_invalid_batches_and_surfaces_receipt_windows() {
    let f = Fixture::new();
    let file = f._temp.path("coverage.json");
    let coverage = |id: &str, scope: &str, status, watermark: Option<i64>| CoverageRecord {
        coverage_id: id.into(),
        topic_key: DECISION.into(),
        source_scope: scope.into(),
        expected_from_utc_us: 0,
        expected_to_utc_us: 10,
        covered_through_utc_us: watermark,
        status,
        receipt: json!({"source": "synthetic"}),
    };
    let partial = coverage("first", "telemetry", CoverageStatus::Partial, Some(4));
    let mut missing = coverage("second", "images", CoverageStatus::Missing, None);
    let run = |rows: &[CoverageRecord]| {
        fs::write(&file, canonical(rows).unwrap()).unwrap();
        command(&[
            "coverage",
            "import",
            "--db",
            path(&f.db),
            "--file",
            path(&file),
        ])
    };
    missing.covered_through_utc_us = Some(3);
    assert!(!run(&[partial.clone(), missing.clone()]).status.success());
    assert!(f.snap(10).ledger().coverage.is_empty());
    assert_eq!(f.snap(10).view().known_seq, 1);
    missing.covered_through_utc_us = None;
    let report = success(run(&[partial.clone(), missing]));
    assert_eq!(report, json!({"imported":2, "final_tx_seq":2}));
    assert!(!run(&[partial]).status.success());
    let snap = f.snap(10);
    assert!(snap.ledger().coverage.values().all(|row| row.seq == 2));
    let topic = TopicSpec {
        topic_key: DECISION.into(),
        decision_keys: vec![],
    };
    let policy = CoveragePolicy::default();
    let output = f._temp.path("coverage-bundle");
    let result = export(&snap, &topic, &policy, &output).unwrap();
    assert_eq!(result.manifest.coverage_gaps.len(), 2);
    assert!(result.dossier.contains("| images | 0 | 10 | Uncovered |"));
    assert!(
        result
            .dossier
            .contains("| telemetry | 4 | 10 | Uncovered |")
    );
    assert_eq!(verify_bundle(&output, None).replay, ReplayVerdict::Pass);
    let older = f.store.snapshot(10, Known::Seq(1)).unwrap();
    assert!(
        boatmem_compile::compile(&older, &topic, &policy)
            .unwrap()
            .manifest
            .coverage_gaps
            .is_empty()
    );
}

#[test]
fn m0_bundle_verifies_against_its_original_checkpoint() {
    // Exported by the M0 binary from the synthetic demo at knowledge sequence 1.
    let fixture: BTreeMap<String, String> =
        strict_json(include_bytes!("fixtures/m0-bundle.json")).unwrap();
    let temp = Temp::new();
    fs::create_dir(temp.path("blobs")).unwrap();
    for (name, contents) in &fixture {
        fs::write(temp.path(name), contents).unwrap();
    }
    let receipt: Value = strict_json(fixture["bundle_receipt.json"].as_bytes()).unwrap();
    let checkpoint = format!(
        "{}:{}:{}",
        receipt["store_id"].as_str().unwrap(),
        receipt["snapshot_seq"],
        receipt["snapshot_root"].as_str().unwrap()
    );
    assert_eq!(
        success(command(&[
            "verify",
            path(&temp.0),
            "--checkpoint",
            &checkpoint
        ])),
        json!({"replay":"pass", "checkpoint":"matched"})
    );
}

#[path = "acceptance/m2.rs"]
mod m2;

#[path = "acceptance/m3.rs"]
mod m3;

#[path = "acceptance/m4.rs"]
mod m4;

#[path = "acceptance/p1.rs"]
mod p1;
#[path = "acceptance/p2.rs"]
mod p2;

#[path = "acceptance/p3.rs"]
mod p3;

#[path = "acceptance/phase1a.rs"]
mod phase1a;

#[path = "acceptance/phase1b.rs"]
mod phase1b;

#[path = "acceptance/callosum.rs"]
mod callosum;
#[path = "acceptance/closed_loop.rs"]
mod closed_loop;
#[path = "acceptance/cortex.rs"]
mod cortex;
#[path = "acceptance/onboarding.rs"]
mod onboarding;
