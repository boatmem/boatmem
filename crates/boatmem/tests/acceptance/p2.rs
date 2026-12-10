use super::*;
use boatmem_store::{
    CommitmentDirection, CommitmentFilter, ContextQuery, MemoryFilter, RememberInput,
    RememberReceipt,
};

fn item(id: &str, kind: MemoryKind) -> MemoryItem {
    MemoryItem {
        envelope_version: None,
        input_blob_sha256: None,
        item_id: id.into(),
        kind,
        subject_key: "lab".into(),
        scope: "workspace".into(),
        title: format!("Synthetic {id}"),
        body_text: Some("Test fixture body".into()),
        body_blob_sha256: None,
        epistemic_level: EpistemicLevel::Attributed,
        date_precision: DatePrecision::Day,
        occurred_from_utc_us: Some(5),
        occurred_to_utc_us: None,
        valid_from_utc_us: Some(10),
        valid_to_utc_us: None,
        expires_utc_us: None,
        author: "test-actor".into(),
        status: MemoryStatus::Active,
    }
}

fn citation(id: &str, anchor: &str, role: ItemEvidenceRole) -> ItemEvidence {
    ItemEvidence {
        item_id: id.into(),
        anchor_id: Some(anchor.into()),
        occurrence_id: None,
        role,
        source_family_hash: sha256(b"synthetic source family"),
    }
}

fn edge(from: &str, to: &str, kind: MemoryEdgeKind) -> MemoryEdge {
    MemoryEdge {
        edge_id: format!("{from}-{to}"),
        from_id: from.into(),
        to_id: to.into(),
        edge_kind: kind,
        scope: "workspace".into(),
        valid_from_utc_us: Some(20),
        valid_to_utc_us: None,
        authority_grade: AuthorityGrade::Agent,
        basis_anchor_id: None,
        rationale: "Synthetic relationship".into(),
    }
}

fn remember(
    store: &Store,
    item: MemoryItem,
    evidence: Vec<ItemEvidence>,
    edges: Vec<MemoryEdge>,
) -> RememberReceipt {
    store
        .remember_with_options(
            100,
            RememberInput {
                item: Some(item),
                evidence,
                edges,
                ..Default::default()
            },
            false, // Exercise the legacy inline representation.
        )
        .unwrap()
}

fn make_commitment(
    store: &Store,
    id: &str,
    promisor: &str,
    promisee: &str,
    due: i64,
    evidence: Vec<ItemEvidence>,
) -> RememberReceipt {
    store
        .remember_with_options(
            100,
            RememberInput {
                item: Some(item(id, MemoryKind::Commitment)),
                evidence,
                commitment: Some(Commitment {
                    body_blob_sha256: None,
                    item_id: id.into(),
                    promisor_entity_id: promisor.into(),
                    promisee_entity_id: promisee.into(),
                    matter_key: "lab".into(),
                    condition_text: Some("If the test passes".into()),
                    due_utc_us: Some(due),
                    fulfillment_status: FulfillmentStatus::Proposed,
                    status_anchor_id: None,
                }),
                ..Default::default()
            },
            false, // Exercise the legacy inline representation.
        )
        .unwrap()
}

fn transition(id: &str, update_id: &str, status: FulfillmentStatus) -> RememberInput {
    RememberInput {
        commitment_update: Some(CommitmentUpdate {
            body_blob_sha256: None,
            update_id: update_id.into(),
            item_id: id.into(),
            fulfillment_status: status,
            condition_text: None,
            due_utc_us: None,
            status_anchor_id: None,
            actor: "test-actor".into(),
            rationale: "Synthetic transition".into(),
        }),
        ..Default::default()
    }
}

fn rule(mode: &str, kind: &str, id: &str) -> ForgetRule {
    ForgetRule {
        forget_id: format!("{mode}-{id}"),
        mode: mode.into(),
        target_kind: kind.into(),
        target_key: id.into(),
        fingerprint_sha256: None,
        reason: "Synthetic retention test".into(),
        authority: "test-owner".into(),
    }
}

#[test]
fn replacements_agree_in_replay_and_sql_across_disclosure_barriers() {
    for (mode, kind, key) in [
        ("audit_retract", "memory_item", "new"),
        ("hard_forget", "memory_item", "new"),
        ("hard_forget", "source_revision", "basis"),
    ] {
        let f = Fixture::new();
        f.text("basis", "Synthetic edge justification");
        remember(&f.store, item("old", MemoryKind::Fact), vec![], vec![]);
        let mut replaces = edge("new", "old", MemoryEdgeKind::EvolvesReplaces);
        replaces.valid_to_utc_us = Some(30);
        replaces.basis_anchor_id = Some("basis".into());
        let seq = remember(
            &f.store,
            item("new", MemoryKind::Fact),
            vec![],
            vec![replaces],
        )
        .tx_seq;
        let check = |d, known, status, end| {
            let materialized = f.store.get_memory(d, known, "old").unwrap().item;
            let snap = f.store.snapshot(d, known).unwrap();
            let replayed = snap
                .ledger()
                .memory_as_of("old", d, snap.view().known_seq)
                .unwrap();
            assert_eq!(materialized, replayed);
            assert_eq!(
                (materialized.status, materialized.valid_to_utc_us),
                (status, end)
            );
        };
        check(19, Known::Latest, MemoryStatus::Active, None);
        check(20, Known::Latest, MemoryStatus::Superseded, Some(20));
        check(30, Known::Latest, MemoryStatus::Active, None);
        let rule = rule(mode, kind, key);
        if mode == "audit_retract" {
            f.store.audit_retract_memory(200, rule).unwrap();
            check(20, Known::Seq(seq), MemoryStatus::Superseded, Some(20));
        } else {
            f.store.hard_forget(200, rule).unwrap();
            check(20, Known::Seq(seq), MemoryStatus::Active, None);
        }
        check(20, Known::Latest, MemoryStatus::Active, None);
    }
}

#[test]
fn working_memory_evidence_and_four_way_evolution_are_bitemporal() {
    use ItemEvidenceRole::*;
    use MemoryEdgeKind::*;
    use MemoryKind::*;
    let f = Fixture::new();
    f.text("record-a", "A synthetic test quote");
    f.text("record-b", "A forwarded copy of the test quote");
    f.append(vec![Row::RecordOccurrence(RecordOccurrence {
        occurrence_id: "occ-a".into(),
        record_id: "rec-a".into(),
        revision_id: "record-a".into(),
        start_byte: 0,
        end_byte: 22,
        quote_sha256: sha256(b"A synthetic test quote"),
        source_kind: "fixture".into(),
        topics: vec!["lab".into()],
        observed_utc_us: Some(5),
        date_precision: Some(DatePrecision::Day),
        speaker: None,
        stance: None,
    })]);
    f.append(vec![Row::Coverage(CoverageRecord {
        coverage_id: "coverage-a".into(),
        topic_key: "lab".into(),
        source_scope: "workspace".into(),
        expected_from_utc_us: 10,
        expected_to_utc_us: 90,
        covered_through_utc_us: Some(40),
        status: CoverageStatus::Partial,
        receipt: json!({"latest_evidence_utc_us":30}),
    })]);
    let mut evidence = citation("fact-old", "record-a", Primary);
    evidence.occurrence_id = Some("occ-a".into());
    let original = remember(
        &f.store,
        item("fact-old", Fact),
        vec![
            evidence,
            citation("fact-old", "record-b", Primary),
            citation("fact-old", "record-b", Counter),
        ],
        vec![],
    );
    let replacement = remember(
        &f.store,
        item("fact-new", Fact),
        vec![citation("fact-new", "record-a", Primary)],
        vec![edge("fact-new", "fact-old", EvolvesReplaces)],
    );
    let enriched = remember(
        &f.store,
        item("episode", Episode),
        vec![citation("episode", "record-a", Supporting)],
        vec![edge("episode", "fact-new", EvolvesEnriches)],
    );
    remember(
        &f.store,
        item("preference", Preference),
        vec![citation("preference", "record-b", Primary)],
        vec![edge("preference", "episode", EvolvesConfirms)],
    );
    remember(
        &f.store,
        item("challenge", Case),
        vec![],
        vec![
            edge("challenge", "preference", EvolvesChallenges),
            edge("challenge", "episode", RelatesTo),
        ],
    );
    let mut expired = item("expired", Skill);
    expired.expires_utc_us = Some(50);
    remember(&f.store, expired, vec![], vec![]);
    make_commitment(
        &f.store,
        "commitment",
        "entity-a",
        "entity-b",
        15,
        vec![citation("commitment", "record-b", Primary)],
    );

    let old = f
        .store
        .get_memory(100, Known::Seq(original.tx_seq), "fact-old")
        .unwrap();
    assert_eq!(old.item.status, MemoryStatus::Active);
    assert_eq!(old.item.valid_to_utc_us, None);
    assert_eq!(old.item_evidence.len(), 3);
    assert_eq!(
        old.item_evidence
            .iter()
            .filter(|e| e.role == Primary)
            .count(),
        2
    );
    assert_eq!(
        old.item_evidence
            .iter()
            .find(|e| e.role == Primary)
            .unwrap()
            .anchor_id
            .as_deref(),
        Some("record-a")
    );
    let old_after = f
        .store
        .get_memory(100, Known::Seq(replacement.tx_seq), "fact-old")
        .unwrap();
    assert_eq!(old_after.item.status, MemoryStatus::Superseded);
    assert_eq!(old_after.item.valid_to_utc_us, Some(20));
    assert_eq!(old_after.incoming_edges[0].edge_kind, EvolvesReplaces);
    assert!(
        f.store
            .get_memory(19, Known::Seq(replacement.tx_seq), "fact-old")
            .unwrap()
            .incoming_edges
            .is_empty()
    );
    let merged = f.store.get_memory(100, Known::Latest, "episode").unwrap();
    assert_eq!(merged.item.status, MemoryStatus::Active);
    assert_eq!(merged.outgoing_edges[0].edge_kind, EvolvesEnriches);
    assert!(
        merged
            .incoming_edges
            .iter()
            .any(|e| e.edge_kind == EvolvesConfirms)
    );
    assert!(
        merged
            .incoming_edges
            .iter()
            .any(|e| e.edge_kind == RelatesTo)
    );
    assert!(
        f.store
            .get_memory(9, Known::Seq(enriched.tx_seq), "episode")
            .is_err()
    );

    let mut query = ContextQuery {
        topic: Some("lab".into()),
        scope: Some("workspace".into()),
        ..Default::default()
    };
    let result = f.store.get_context(100, Known::Latest, &query).unwrap();
    let ids = result
        .facts_and_preferences
        .iter()
        .map(|m| m.item_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["challenge", "preference", "episode", "fact-new"]);
    assert_eq!(result.commitments.len(), 1);
    assert_eq!(result.conflicts.len(), 1);
    assert_eq!(result.coverage_gaps[0].latest_evidence_utc_us, Some(30));
    assert!(result.observations.is_empty());
    assert!(
        result.facts_and_preferences[0].challenged && result.facts_and_preferences[1].challenged
    );
    query.include_superseded = true;
    let with_old = f.store.get_context(100, Known::Latest, &query).unwrap();
    let first = with_old
        .facts_and_preferences
        .iter()
        .find(|m| m.item_id == "fact-old")
        .unwrap();
    assert_eq!((first.evidence_count, first.source_family_count), (3, 1));
    let page = f
        .store
        .list_memories(
            100,
            Known::Latest,
            &MemoryFilter {
                query: Some("SYNTHETIC".into()),
                limit: 1,
                offset: 1,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(page.has_more);
    assert_eq!(page.memories.len(), 1);
    let view = f.snap(100);
    let ledger = view.ledger();
    assert_eq!(
        ledger
            .memory_as_of("fact-old", 100, original.tx_seq)
            .unwrap()
            .status,
        MemoryStatus::Active
    );
    assert_eq!(
        ledger
            .memory_as_of("fact-old", 100, replacement.tx_seq)
            .unwrap(),
        old_after.item
    );
    assert!(
        ledger
            .challenged_memory_as_of("preference", 100, view.view().known_seq)
            .unwrap()
            .contains("challenge")
    );
    assert_eq!(
        ledger
            .derivation_inputs
            .keys()
            .filter(|(_, id, _, _)| id == "fact-old")
            .count(),
        3
    );
    f.store.verify_store().unwrap();
}

#[test]
fn commitment_direction_overdue_updates_and_retraction_match_history() {
    use FulfillmentStatus::*;
    let f = Fixture::new();
    let out = make_commitment(&f.store, "outgoing", "entity-a", "entity-b", 60, vec![]);
    make_commitment(&f.store, "incoming", "entity-b", "entity-a", 80, vec![]);
    make_commitment(&f.store, "self", "entity-a", "entity-a", 120, vec![]);
    let filter = CommitmentFilter {
        entity_id: Some("entity-a".into()),
        ..Default::default()
    };
    let at_due = f
        .store
        .list_commitments(60, Known::Latest, &filter)
        .unwrap();
    assert!(!at_due.commitments[0].overdue);
    let list = f
        .store
        .list_commitments(100, Known::Latest, &filter)
        .unwrap()
        .commitments;
    assert_eq!(
        list.iter()
            .map(|c| (c.direction.unwrap(), c.overdue))
            .collect::<Vec<_>>(),
        [
            (CommitmentDirection::Outgoing, true),
            (CommitmentDirection::Incoming, true),
            (CommitmentDirection::SelfCommitment, false)
        ]
    );
    let mut commit = transition("outgoing", "update-1", Committed);
    let update = commit.commitment_update.as_mut().unwrap();
    update.condition_text = Some("When ready".into());
    update.due_utc_us = Some(140);
    let mark = f.store.remember(110, commit.clone()).unwrap();
    assert_eq!(mark.tx_seq, f.store.remember(111, commit).unwrap().tx_seq);
    f.store
        .remember(120, transition("outgoing", "update-2", Contested))
        .unwrap();
    let contested = f
        .store
        .get_context(100, Known::Latest, &ContextQuery::default())
        .unwrap();
    assert_eq!(contested.conflicts.len(), 1);
    f.store
        .remember(130, transition("outgoing", "update-3", Fulfilled))
        .unwrap();
    f.store
        .remember(140, transition("incoming", "cancel", Cancelled))
        .unwrap();
    let invalid = f
        .store
        .remember(150, transition("outgoing", "invalid", Committed))
        .unwrap_err();
    assert_eq!(invalid.code, "INVALID_RECORD");
    let latest = f.store.get_memory(100, Known::Latest, "outgoing").unwrap();
    assert_eq!(latest.commitment_updates.len(), 3);
    let commitment = latest.commitment.unwrap();
    assert_eq!(commitment.fulfillment_status, Fulfilled);
    assert_eq!(commitment.due_utc_us, Some(140));
    assert_eq!(commitment.condition_text.as_deref(), Some("When ready"));
    let historical = f
        .store
        .list_commitments(100, Known::Seq(out.tx_seq), &filter)
        .unwrap();
    assert_eq!(
        historical.commitments[0].commitment.fulfillment_status,
        Proposed
    );
    let historical = f
        .store
        .list_commitments(100, Known::Seq(mark.tx_seq), &filter)
        .unwrap();
    assert_eq!(
        historical
            .commitments
            .iter()
            .find(|c| c.commitment.item_id == "outgoing")
            .unwrap()
            .commitment
            .fulfillment_status,
        Committed
    );
    assert_eq!(
        f.store
            .get_context(100, Known::Latest, &ContextQuery::default())
            .unwrap()
            .commitments
            .len(),
        1
    );
    let at = f.snap(100);
    assert_eq!(
        at.ledger()
            .commitment_as_of("outgoing", 100, at.view().known_seq)
            .unwrap(),
        commitment
    );
    let audit = f
        .store
        .audit_retract_memory(160, rule("audit_retract", "memory_item", "self"))
        .unwrap();
    assert_eq!(
        f.store
            .get_memory(100, Known::Latest, "self")
            .unwrap()
            .item
            .status,
        MemoryStatus::Retracted
    );
    assert!(
        f.store
            .get_context(100, Known::Latest, &ContextQuery::default())
            .unwrap()
            .commitments
            .is_empty()
    );
    assert_eq!(
        f.store
            .get_memory(100, Known::Seq(audit.tx_seq - 1), "self")
            .unwrap()
            .item
            .status,
        MemoryStatus::Active
    );
    f.store.verify_store().unwrap();
}

#[test]
fn hard_forget_removes_source_body_derivatives_and_direct_edges_from_every_view() {
    let f = Fixture::new();
    let source = SourceInput {
        namespace: "synthetic".into(),
        upstream_object_id: "erasable-p2".into(),
        upstream_version: None,
        media_type: "text/plain".into(),
        parent_revision_id: None,
        bytes: b"An erasable fixture quote".to_vec(),
    };
    let original = f
        .store
        .ingest_erasable(100, &source, "erasable-p2", vec![])
        .unwrap();
    f.append(vec![Row::Anchor(Anchor {
        anchor_id: "ephemeral".into(),
        revision_id: original.revision_id.clone(),
        start_byte: 0,
        end_byte: source.bytes.len(),
        quote_sha256: original.blob_sha256.clone(),
    })]);
    let origin = make_commitment(
        &f.store,
        "grounded",
        "entity-a",
        "entity-b",
        50,
        vec![citation("grounded", "ephemeral", ItemEvidenceRole::Primary)],
    );
    let mut body = item("blob-backed", MemoryKind::Fact);
    body.body_text = None;
    body.body_blob_sha256 = Some(original.blob_sha256.clone());
    let backed = remember(&f.store, body.clone(), vec![], vec![]);
    let child = remember(
        &f.store,
        item("dependent", MemoryKind::Episode),
        vec![],
        vec![edge(
            "dependent",
            "grounded",
            MemoryEdgeKind::EvolvesConfirms,
        )],
    );
    f.append(vec![Row::DerivationInput(DerivationInput {
        derived_kind: "memory_item".into(),
        derived_id: "dependent".into(),
        input_kind: "memory_item".into(),
        input_id: "grounded".into(),
        input_seq: origin.tx_seq,
    })]);
    remember(
        &f.store,
        item("kept", MemoryKind::Fact),
        vec![],
        vec![edge("kept", "dependent", MemoryEdgeKind::RelatesTo)],
    );
    let direct = remember(
        &f.store,
        item("erase-direct", MemoryKind::Preference),
        vec![],
        vec![edge("erase-direct", "kept", MemoryEdgeKind::RelatesTo)],
    );
    assert_eq!(
        f.store
            .get_memory(100, Known::Seq(backed.tx_seq), "blob-backed")
            .unwrap()
            .item
            .body_text
            .as_deref(),
        Some("An erasable fixture quote")
    );
    assert_eq!(
        f.store
            .list_memories(
                100,
                Known::Latest,
                &MemoryFilter {
                    query: Some("fixture quote".into()),
                    ..Default::default()
                }
            )
            .unwrap()
            .memories[0]
            .item_id,
        "blob-backed"
    );
    let receipt = f
        .store
        .hard_forget(
            190,
            rule("hard_forget", "source_revision", &original.revision_id),
        )
        .unwrap();
    assert_eq!(receipt.destroyed_key_ids.len(), 1);
    assert_eq!(
        receipt
            .invalidated_derived
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["blob-backed", "dependent", "grounded"]
    );
    assert_eq!(
        f.store
            .hard_forget(200, rule("hard_forget", "memory_item", "erase-direct"))
            .unwrap()
            .invalidated_derived[0]
            .id,
        "erase-direct"
    );
    for known in [Known::Latest, Known::Seq(direct.tx_seq)] {
        for id in ["grounded", "dependent", "blob-backed", "erase-direct"] {
            assert_eq!(
                f.store.get_memory(100, known, id).unwrap_err().code,
                "FORGOTTEN"
            );
        }
        let context = f
            .store
            .get_context(100, known, &ContextQuery::default())
            .unwrap();
        assert_eq!(context.facts_and_preferences.len(), 1);
        assert!(context.commitments.is_empty() && context.conflicts.is_empty());
        assert!(
            f.store
                .list_commitments(100, known, &CommitmentFilter::default())
                .unwrap()
                .commitments
                .is_empty()
        );
        assert_eq!(
            f.store
                .list_memories(100, known, &MemoryFilter::default())
                .unwrap()
                .memories[0]
                .item_id,
            "kept"
        );
        let kept = f.store.get_memory(100, known, "kept").unwrap();
        assert!(kept.incoming_edges.is_empty() && kept.outgoing_edges.is_empty());
        let counts = f.store.workbench_overview(100, known).unwrap().counts;
        assert_eq!(
            (
                counts.active_memories,
                counts.revisions_total,
                counts.open_commitments
            ),
            (1, 0, 0)
        );
    }
    assert_eq!(
        f.snap(100)
            .ledger()
            .memory_as_of("dependent", 100, child.tx_seq)
            .unwrap_err()
            .code,
        "FORGOTTEN"
    );
    body.item_id = "reintroduced".into();
    for input in [
        RememberInput {
            item: Some(body),
            ..Default::default()
        },
        RememberInput {
            item: Some(item("reintroduced", MemoryKind::Fact)),
            evidence: vec![citation(
                "reintroduced",
                "ephemeral",
                ItemEvidenceRole::Primary,
            )],
            ..Default::default()
        },
        RememberInput {
            item: Some(item("reintroduced", MemoryKind::Fact)),
            edges: vec![edge(
                "reintroduced",
                "dependent",
                MemoryEdgeKind::EvolvesEnriches,
            )],
            ..Default::default()
        },
    ] {
        assert_eq!(f.store.remember(201, input).unwrap_err().code, "FORGOTTEN");
    }
    assert_eq!(
        f.store
            .get_lineage(100, Known::Seq(child.tx_seq), "dependent")
            .unwrap_err()
            .code,
        "FORGOTTEN"
    );
    let historical = f.store.snapshot(100, Known::Seq(child.tx_seq)).unwrap();
    assert_eq!(
        historical
            .ledger()
            .memory_as_of("dependent", 100, child.tx_seq)
            .unwrap_err()
            .code,
        "FORGOTTEN"
    );
    let result = export(
        &f.snap(100),
        &TopicSpec {
            topic_key: "lab".into(),
            decision_keys: vec![],
        },
        &CoveragePolicy::default(),
        &f._temp.path("forgotten-full"),
    );
    assert_eq!(result.err().unwrap().code, "FORGOTTEN");
    let verified = success(command(&["verify-db", "--db", path(&f.db)]));
    assert_eq!(verified["replay"], "pass");
    assert_eq!(verified["shredded_payloads"], 1);
}

pub(super) fn serve_mcp(f: &Fixture, profile: &str, calls: &[Value]) -> Vec<Value> {
    serve_mcp_options(f, profile, calls, &[])
}
pub(super) fn serve_mcp_options(
    f: &Fixture,
    profile: &str,
    calls: &[Value],
    options: &[&str],
) -> Vec<Value> {
    let mut process = cli()
        .args([
            "serve",
            "--stdio",
            "--profile",
            profile,
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
        ])
        .args(options)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    writeln!(input,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}})).unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})
    )
    .unwrap();
    for (i, call) in calls.iter().enumerate() {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":i+3,"method":"tools/call","params":call})
        )
        .unwrap();
    }
    drop(input);
    let output = process.wait_with_output().unwrap();
    assert!(output.status.success());
    BufReader::new(output.stdout.as_slice())
        .lines()
        .map(|l| strict_json(l.unwrap().as_bytes()).unwrap())
        .collect()
}

#[test]
fn agent_mcp_direct_memory_and_default_legacy_profiles_preserve_lane_c() {
    let f = Fixture::new();
    let calls = [
        json!({"name":"remember","arguments":{"item":item("agent-fact",MemoryKind::Fact)}}),
        json!({"name":"get_context","arguments":{"valid_at_utc_us":100}}),
        json!({"name":"get_memory","arguments":{"item_id":"agent-fact","valid_at_utc_us":100}}),
        json!({"name":"remember","arguments":{"item":item("malformed",MemoryKind::Fact),"rows":[{"table":"decision","record":{"decision_key":"bypass","title":"Synthetic","topic_key":"lab"}}]}}),
        json!({"name":"get_context","arguments":{"known_seq":0,"known_at":"1970-01-01T00:00:00Z"}}),
        json!({"name":"get_memory","arguments":{"memories":{"kind":"fact"}}}),
        json!({"name":"get_memory","arguments":{"commitments":{}}}),
    ];
    let legacy = serve_mcp(&f, "legacy", &calls[..3]);
    let names = |results: &[Value]| {
        results[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&legacy),
        [
            "search",
            "get_evidence",
            "get_state",
            "compile_topic",
            "submit_candidate"
        ]
    );
    for result in &legacy[2..] {
        assert_eq!(
            result["result"]["structuredContent"]["code"],
            "UNKNOWN_TOOL"
        );
    }
    let agent = serve_mcp_options(
        &f,
        "agent",
        &calls,
        &["--cortex", path(&f._temp.path("cortex.db"))],
    );
    assert_eq!(
        names(&agent),
        [
            "get_context",
            "search",
            "get_memory",
            "get_evidence",
            "get_state",
            "compile_topic",
            "read_window",
            "cortex_tree",
            "list_sessions",
            "compile_evidence_packet",
            "remember",
            "reject_observation",
            "submit_candidate"
        ]
    );
    for tool in agent[1]["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
    assert_eq!(agent[2]["result"]["isError"], false);
    assert_eq!(
        agent[3]["result"]["structuredContent"]["facts_and_preferences"][0]["item_id"],
        "agent-fact"
    );
    assert_eq!(
        agent[4]["result"]["structuredContent"]["item"]["item_id"],
        "agent-fact"
    );
    assert_eq!(
        agent[5]["result"]["structuredContent"]["code"],
        "INVALID_PARAMS"
    );
    assert_eq!(
        agent[6]["result"]["structuredContent"]["code"],
        "INVALID_PARAMS"
    );
    assert_eq!(
        agent[7]["result"]["structuredContent"]["memories"][0]["item_id"],
        "agent-fact"
    );
    assert_eq!(
        agent[8]["result"]["structuredContent"]["commitments"],
        json!([])
    );
    let snapshot = f.snap(100);
    assert_eq!(snapshot.ledger().decisions.len(), 1);
    assert!(snapshot.ledger().events.is_empty() && snapshot.ledger().candidates.is_empty());
}

#[test]
fn cli_and_workbench_are_bitemporal_and_web_reads_are_local_only() {
    let f = Fixture::new();
    let input = f._temp.path("remember.json");
    fs::write(
        &input,
        canonical(&RememberInput {
            item: Some(item("cli-fact", MemoryKind::Fact)),
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    let seq = success(command(&[
        "remember",
        "--db",
        path(&f.db),
        "--file",
        path(&input),
    ]))["tx_seq"]
        .as_u64()
        .unwrap();
    let context = success(command(&[
        "context",
        "--db",
        path(&f.db),
        "--topic",
        "lab",
        "--known-seq",
        &seq.to_string(),
    ]));
    assert_eq!(context["facts_and_preferences"][0]["item_id"], "cli-fact");
    let detail = success(command(&[
        "memory",
        "--db",
        path(&f.db),
        "--item-id",
        "cli-fact",
    ]));
    assert_eq!(detail["item"]["item_id"], "cli-fact");
    make_commitment(&f.store, "due", "entity-a", "entity-b", 70, vec![]);
    let listed = success(command(&[
        "commitments",
        "--db",
        path(&f.db),
        "--entity-id",
        "entity-b",
        "--overdue",
    ]));
    assert_eq!(listed["commitments"][0]["direction"], "incoming");
    let mut proc = Process(
        cli()
            .args(["web", "--db", path(&f.db), "--bind", "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut startup = String::new();
    BufReader::new(proc.0.stderr.take().unwrap())
        .read_line(&mut startup)
        .unwrap();
    let origin = startup.trim().strip_prefix("Web review ").unwrap();
    let host = origin.strip_prefix("http://").unwrap();
    let root = http(host, host, "/", None, None);
    assert!(root.contains("data-online-tiles-enabled=\"false\""));
    for prefix in ["/api/tile", "/api/map_tile"] {
        let response = http(
            host,
            host,
            &format!("{prefix}/clean-light/0/0/0"),
            None,
            None,
        );
        assert!(response.contains("403 Forbidden"));
        assert!(
            response
                .to_ascii_lowercase()
                .contains("content-security-policy:")
        );
    }
    // The interim response proves a worker is waiting for the unfinished body.
    let mut slow = TcpStream::connect(host).unwrap();
    slow.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    write!(slow, "POST /api/workbench/wiki HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nExpect: 100-continue\r\nContent-Length: 8192\r\n\r\n").unwrap();
    let mut interim = String::new();
    BufReader::new(&slow).read_line(&mut interim).unwrap();
    assert!(interim.contains("100 Continue"));
    assert!(
        http(
            host,
            host,
            "/api/workbench/wiki",
            Some(&json!({})),
            Some(origin)
        )
        .contains("200 OK")
    );
    drop(slow);
    for text in [
        "Memories &amp; Evolution",
        "People &amp; Commitments",
        "Search Inspector",
        "Coverage &amp; Ledger",
        "Formal Review",
    ] {
        assert!(root.contains(text));
    }
    let response = |route: &str, args: &Value| -> Value {
        let output = http(
            host,
            host,
            &format!("/api/workbench/{route}"),
            Some(args),
            Some(origin),
        );
        let (headers, body) = output.split_once("\r\n\r\n").unwrap();
        assert!(headers.to_ascii_lowercase().contains("content-security-policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"));
        strict_json(body.as_bytes()).unwrap()
    };
    let empty_health = response("health_trends", &json!({}));
    assert_eq!(empty_health["range"], "30d");
    assert_eq!(empty_health["overlay_status"], "absent");
    assert_eq!(empty_health["points"], json!([]));
    assert!(empty_health["span"]["last_date"].is_null());
    for invalid in [json!({"range":"3d"}), json!({"unexpected":true})] {
        assert!(response("health_trends", &invalid)["code"].is_string());
    }
    let head = f.snap(100).view().known_seq;
    assert_eq!(
        response("overview", &json!({"valid_at_utc_us":100}))["counts"]["active_memories"],
        2
    );
    assert_eq!(
        response("context", &json!({"known_seq":seq}))["commitments"],
        json!([])
    );
    assert_eq!(
        response("memories", &json!({"kind":"fact"}))["memories"][0]["item_id"],
        "cli-fact"
    );
    assert_eq!(
        response("memory", &json!({"item_id":"cli-fact"}))["item"]["item_id"],
        "cli-fact"
    );
    assert_eq!(
        response("commitments", &json!({"entity_id":"entity-a"}))["commitments"][0]["direction"],
        "outgoing"
    );
    for route in ["overview", "context", "memories", "memory", "commitments"] {
        let route = format!("/api/workbench/{route}");
        let body = json!({});
        assert!(
            http(host, "other.invalid", &route, Some(&body), Some(origin))
                .contains("403 Forbidden")
        );
        assert!(http(host, host, &route, Some(&body), None).contains("403 Forbidden"));
        assert!(
            http(
                host,
                host,
                &route,
                Some(&body),
                Some("http://other.invalid")
            )
            .contains("403 Forbidden")
        );
        assert!(http(host, host, &route, None, Some(origin)).contains("404 Not Found"));
    }
    let mut raw = TcpStream::connect(host).unwrap();
    write!(raw,"POST /api/workbench/overview HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
    let mut bad = String::new();
    raw.read_to_string(&mut bad).unwrap();
    assert!(bad.contains("403 Forbidden"));
    assert!(
        !cli()
            .args(["web", "--db", path(&f.db), "--bind", "0.0.0.0:0"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        response("overview", &json!({"known_seq":head+1}))["code"],
        "INVALID_SNAPSHOT"
    );
    assert_eq!(
        response("memories", &json!({"limit":101}))["code"],
        "INVALID_RECORD"
    );
    assert_eq!(
        response("context", &json!({"row":"write forbidden"}))["code"],
        "INVALID_JSON"
    );
    assert_eq!(
        response(
            "remember",
            &json!({"item":item("should-not-exist",MemoryKind::Fact)})
        )["code"],
        "NOT_FOUND"
    );
    assert_eq!(f.snap(100).view().known_seq, head);
    for body in [
        json!({"item_id":"cli-fact","reason":"fixture","confirm_item_id":"other"}),
        json!({"item_id":"cli-fact","reason":"  ","confirm_item_id":"cli-fact"}),
        json!({"item_id":"cli-fact","reason":"fixture","confirm_item_id":"cli-fact","mode":"hard_forget"}),
    ] {
        assert!(response("retract", &body)["code"].is_string());
    }
    assert_eq!(f.snap(100).view().known_seq, head);
    let receipt = response(
        "retract",
        &json!({"item_id":"cli-fact","reason":"fixture correction","confirm_item_id":"cli-fact"}),
    );
    assert_eq!(receipt["committed_seq"], head + 1);
    assert_eq!(
        response("memory", &json!({"item_id":"cli-fact"}))["item"]["status"],
        "retracted"
    );
    f.store
        .hard_forget(250, rule("hard_forget", "memory_item", "cli-fact"))
        .unwrap();
    f.store
        .hard_forget(251, rule("hard_forget", "memory_item", "due"))
        .unwrap();
    assert_eq!(
        response("memory", &json!({"item_id":"cli-fact","known_seq":head}))["code"],
        "FORGOTTEN"
    );
    for (route, key) in [
        ("context", "facts_and_preferences"),
        ("memories", "memories"),
        ("commitments", "commitments"),
    ] {
        assert_eq!(response(route, &json!({"known_seq":head}))[key], json!([]));
    }
    assert_eq!(
        response("overview", &json!({"known_seq":head}))["counts"]["active_memories"],
        0
    );
}

#[test]
fn p2_rows_are_fenced_from_every_legacy_schema_and_p1_v5_upgrades_in_place() {
    for version in 1..=4 {
        let temp = Temp::new();
        let db = temp.path("legacy.db");
        let connection = rusqlite::Connection::open(&db).unwrap();
        connection.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE store_meta(singleton,store_id,schema_version,created_utc_us); CREATE TABLE transactions(tx_seq,wall_utc_us,recorded_utc_us,prev_root,tx_root,rows_json);").unwrap();
        let metadata = StoreMeta {
            store_id: uuid::Uuid::new_v4().to_string(),
            schema_version: version,
            created_utc_us: 0,
        };
        connection
            .execute(
                "INSERT INTO store_meta VALUES(1,?,?,0)",
                rusqlite::params![metadata.store_id, version],
            )
            .unwrap();
        let memory = item("legacy-denied", MemoryKind::Fact);
        let row = Row::MemoryItem(memory.clone());
        let ledger = Ledger::new(metadata.clone()).unwrap();
        assert_eq!(
            ledger
                .next_transaction(1, vec![row.clone()])
                .unwrap_err()
                .code,
            "SCHEMA_VERSION"
        );
        let mut tx = Transaction {
            tx_seq: 1,
            wall_utc_us: 1,
            recorded_utc_us: 1,
            prev_root: GENESIS.into(),
            tx_root: String::new(),
            rows: vec![row],
        };
        tx.tx_root = transaction_root(&metadata, &tx).unwrap();
        assert_eq!(
            Ledger::replay(metadata, vec![tx], &BTreeMap::new())
                .unwrap_err()
                .code,
            "SCHEMA_VERSION"
        );
        let store = Store::open(&db).unwrap();
        assert_eq!(
            store
                .remember(
                    1,
                    RememberInput {
                        item: Some(memory),
                        ..Default::default()
                    }
                )
                .unwrap_err()
                .code,
            "SCHEMA_VERSION"
        );
        assert_eq!(
            store
                .get_context(1, Known::Latest, &ContextQuery::default())
                .unwrap_err()
                .code,
            "SCHEMA_VERSION"
        );
    }

    let f = Fixture::new();
    let former = f.snap(100).view().clone();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    for index in [
        "p2_memory_outbox_item",
        "p2_memory_update_id",
        "p2_memory_body",
        "p2_memory_created",
        "p2_commitments_promisee",
    ] {
        db.execute_batch(&format!("DROP INDEX {index}")).unwrap();
    }
    assert_eq!(*f.snap(100).view(), former);
    assert!(
        f.store
            .list_memories(100, Known::Latest, &MemoryFilter::default())
            .unwrap()
            .memories
            .is_empty()
    );
    remember(
        &f.store,
        item("p1-upgrade", MemoryKind::Fact),
        vec![],
        vec![],
    );
    assert_eq!(
        *f.store
            .snapshot(100, Known::Seq(former.known_seq))
            .unwrap()
            .view(),
        former
    );
    assert_eq!(f.store.schema_version().unwrap(), 5);
    f.store.verify_store().unwrap();
    db.execute(
        "UPDATE memory_items SET status='forgotten' WHERE item_id='p1-upgrade'",
        [],
    )
    .unwrap();
    assert_eq!(
        f.store.verify_store().err().unwrap().code,
        "CHECKPOINT_INTEGRITY"
    );
}

#[test]
fn same_transaction_references_external_relations_and_formal_conflicts_replay() {
    let f = Fixture::new();
    f.text("evidence-one", "First synthetic authorization");
    f.text("evidence-two", "Second synthetic authorization");
    f.approval("approval-one", &["evidence-one"]);
    f.append(event(
        "approval-two",
        1,
        10,
        Payload::Decision {
            terms: DecisionAction::Approve { terms: units(75) },
        },
        &["evidence-two"],
        &[],
    ));
    let tx = f.append(vec![
        Row::MemoryEdge(edge("external-entity", "same-tx", MemoryEdgeKind::Owns)),
        Row::ItemEvidence(citation(
            "same-tx",
            "evidence-one",
            ItemEvidenceRole::Primary,
        )),
        Row::MemoryItem(item("same-tx", MemoryKind::Episode)),
    ]);
    let by_entity = f
        .store
        .get_context(
            100,
            Known::Latest,
            &ContextQuery {
                entity_id: Some("external-entity".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(by_entity.facts_and_preferences[0].item_id, "same-tx");
    assert_eq!(
        f.store
            .get_lineage(100, Known::Seq(tx.tx_seq), "same-tx")
            .unwrap()[0]
            .edge_kind,
        MemoryEdgeKind::Owns
    );
    assert_eq!(
        f.snap(100)
            .ledger()
            .memory_lineage_as_of("same-tx", 100, tx.tx_seq)
            .unwrap()
            .len(),
        1
    );
    let scope = ContextQuery {
        topic: Some(DECISION.into()),
        ..Default::default()
    };
    let result = json!(f.store.get_context(100, Known::Latest, &scope).unwrap());
    assert_eq!(result["conflicts"][0]["kind"], "contested_decision");
    assert_eq!(
        f.store
            .workbench_overview(100, Known::Latest)
            .unwrap()
            .counts
            .active_conflicts,
        1
    );
    f.store.verify_store().unwrap();
}

#[test]
fn import_memories_cli_commits_batches_and_fences_lane_c() {
    let f = Fixture::new();
    let batch_file = f._temp.path("memories-batch.json");
    let rows = vec![
        Row::MemoryItem(item("batch-1", MemoryKind::Fact)),
        Row::MemoryItem(item("batch-2", MemoryKind::Episode)),
        Row::MemoryEdge(edge("batch-2", "batch-1", MemoryEdgeKind::EvolvesEnriches)),
    ];
    fs::write(&batch_file, canonical(&rows).unwrap()).unwrap();
    let first = success(command(&[
        "import-memories",
        "--db",
        path(&f.db),
        "--file",
        path(&batch_file),
    ]));
    let seq = first["final_tx_seq"].as_u64().unwrap();
    assert!(seq >= 1);
    let empty_file = f._temp.path("empty-batch.json");
    fs::write(&empty_file, b"[]").unwrap();
    let second = success(command(&[
        "import-memories",
        "--db",
        path(&f.db),
        "--file",
        path(&empty_file),
    ]));
    assert_eq!(second["final_tx_seq"].as_u64().unwrap(), seq);
    let lane_c = f._temp.path("lane-c.json");
    let forbidden = vec![Row::Decision(Decision {
        decision_key: "forbidden-lane-c".into(),
        title: "Forbidden".into(),
        topic_key: DECISION.into(),
    })];
    fs::write(&lane_c, canonical(&forbidden).unwrap()).unwrap();
    let denied = command(&[
        "import-memories",
        "--db",
        path(&f.db),
        "--file",
        path(&lane_c),
    ]);
    assert!(!denied.status.success());
    let detail = f.store.get_memory(100, Known::Latest, "batch-1").unwrap();
    assert_eq!(detail.incoming_edges.len(), 1);
    assert_eq!(f.store.verify_store().unwrap().replay, "pass");
}

#[test]
fn boatmem_aggregates_synthetic_overlays_and_verifies_context_on_loopback_aliases() {
    let f = Fixture::new();
    let overlays = f._temp.path("overlay");
    fs::create_dir(&overlays).unwrap();
    let write_overlay = |name: &str, key: &str, data: Value| {
        let mut envelope = json!({"schema_version":1,"generated_at":"2024-01-03T00:00:00Z"});
        envelope[key] = data;
        fs::write(overlays.join(name), envelope.to_string()).unwrap();
    };
    write_overlay(
        "topic_catalog.json",
        "topics",
        json!([{
            "topic_key":"lab","title":"实验专题","domain":"Research","status":"active","latest_date":"2024-01-03",
            "p0_count":0,"conflict_count":1,"summary":"Synthetic topic","highlights":["Synthetic result"],"people":["Sam"]
        }]),
    );
    write_overlay(
        "daily_journal.json",
        "days",
        json!([{
            "date":"2024-01-02","summary":"Synthetic day","distance_km":9.5,"route_points":[[20.25,31.25],[21.5,32.5]],
            "segments":[{"id":"segment","time":"09:00","title":"Morning session","topic_key":"lab"}],
            "ribbon_segments":[{"start":"00:00","end":"08:00","pct":33.3,"kind":"sleep","label":"Sleep"}]
        }]),
    );
    write_overlay(
        "upcoming_items.json",
        "items",
        json!([{
            "id":"agenda","date":"2024-01-06","kind":"event","title":"Review session","topic_key":"lab"
        }]),
    );
    write_overlay(
        "places_index.json",
        "places",
        json!([{
            "place_id":"lab","name":"Test lab","basis_memory_ids":["recent"],"aliases":["fixture-zone"]
        }, {
            "place_id":"test-annex","name":"Derived fixture label","basis_memory_ids":["located"]
        }, {
            "place_id":"located","name":"Direct fixture label","basis_memory_ids":["recent"]
        }]),
    );
    fs::write(overlays.join("person_profiles.json"), json!({
        "schema_version":1,"generated_at":"2024-01-03T00:00:00Z","owner_names":["Alex"],"hidden_patterns":["placeholder"],
        "profiles":[{"canonical_name":"Sam","aliases":["Sammy"],"role":"Colleague"},
            {"entity_id":"party-1","canonical_entity_id":"identity-1","canonical_name":"Fixture Twin"},
            {"entity_id":"party-2","canonical_entity_id":"identity-2","canonical_name":"Fixture Twin","summary":"Reviewed fixture summary."},
            {"entity_id":"party-3","canonical_entity_id":"identity-1","canonical_name":"Fixture Alias"},
            {"entity_id":"device","canonical_entity_id":"device","canonical_name":"Fixture Robot","hidden":true}]
    }).to_string()).unwrap();

    let start_day = time("2024-01-02T00:00:00Z").unwrap();
    let raw = "开场记录\n测试中确认交付样品和日期。\n散会记录\n下次会议";
    f.text("synthetic-source", raw);
    let line = "测试中确认交付样品和日期。";
    let start = raw.find(line).unwrap();
    let upcoming_start = raw.find("下次会议").unwrap();
    let occurrence = RecordOccurrence {
        occurrence_id: "sample-occurrence".into(),
        record_id: "sample-record".into(),
        revision_id: "synthetic-source".into(),
        start_byte: start,
        end_byte: start + line.len(),
        quote_sha256: sha256(line.as_bytes()),
        source_kind: "transcript".into(),
        topics: vec!["lab".into()],
        observed_utc_us: Some(start_day),
        date_precision: None,
        speaker: Some("Sammy".into()),
        stance: None,
    };
    let mut future = occurrence.clone();
    future.occurrence_id = "future-occurrence".into();
    future.record_id = "future-record".into();
    future.start_byte = upcoming_start;
    future.end_byte = raw.len();
    future.quote_sha256 = sha256(&raw.as_bytes()[upcoming_start..]);
    future.speaker = Some("Placeholder 1".into());
    future.observed_utc_us = Some(time("2024-02-01T00:00:00Z").unwrap());
    f.store
        .import_records(10, vec![occurrence, future])
        .unwrap();
    for (id, name) in [
        ("person-a", "Alex"),
        ("person-b", "Sammy"),
        ("party-1", "Fixture Twin"),
        ("party-2", "Fixture Twin"),
        ("party-3", "Fixture Alias"),
        ("device", "Fixture Robot"),
        ("unknown-1", "Unprofiled Twin"),
        ("unknown-2", "Unprofiled Twin"),
    ] {
        f.store
            .import_entities(
                10,
                vec![
                    Row::EntityRef(EntityRef {
                        entity_id: id.into(),
                        kind: EntityKind::Person,
                    }),
                    Row::EntityAlias(EntityAlias {
                        alias_id: format!("alias-{id}"),
                        entity_id: id.into(),
                        alias_text: name.into(),
                        scope: "global".into(),
                        identity_grade: IdentityGrade::Confirmed,
                        basis_anchor_id: Some("synthetic-source".into()),
                        effective_from_utc_us: 1,
                        effective_to_utc_us: None,
                    }),
                ],
            )
            .unwrap();
    }
    let mut recent = item("recent", MemoryKind::Episode);
    recent.occurred_from_utc_us = Some(start_day);
    recent.subject_key = "person-b".into();
    recent.scope = "lab".into();
    recent.title = "Latest field note".into();
    remember(&f.store, recent, vec![], vec![]);
    let mut earlier = item("earlier", MemoryKind::Episode);
    earlier.occurred_from_utc_us = Some(start_day - 86_400_000_000);
    remember(
        &f.store,
        earlier,
        vec![],
        vec![edge("earlier", "recent", MemoryEdgeKind::EvolvesChallenges)],
    );
    let mut system = item("system", MemoryKind::Fact);
    system.scope = "technical/audit".into();
    system.occurred_from_utc_us = Some(start_day);
    remember(&f.store, system, vec![], vec![]);
    make_commitment(
        &f.store,
        "open-task",
        "person-a",
        "person-b",
        time("2024-01-05T00:00:00Z").unwrap(),
        vec![],
    );

    let mut located = item("located", MemoryKind::Episode);
    located.subject_key = "unrelated".into();
    located.body_text = Some("Visited the fixture-zone for a check".into());
    remember(&f.store, located, vec![], vec![]);

    let mut process = Process(
        cli()
            .args([
                "web",
                "--db",
                path(&f.db),
                "--bind",
                "127.0.0.1:0",
                "--read-only",
                "--overlay-dir",
                path(&overlays),
            ])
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
    let port = address.split_once(':').unwrap().1;
    let localhost = format!("localhost:{port}");
    let ipv6 = format!("[::1]:{port}");
    for host in [address, localhost.as_str(), ipv6.as_str()] {
        assert!(http(address, host, "/", None, None).contains("200 OK"));
        assert!(
            http(
                address,
                host,
                "/api/workbench/wiki",
                Some(&json!({})),
                Some(&format!("http://{host}"))
            )
            .contains("200 OK")
        );
    }
    assert!(
        http(
            address,
            &localhost,
            "/api/workbench/wiki",
            Some(&json!({})),
            Some(origin)
        )
        .contains("403 Forbidden")
    );
    assert!(
        http(
            address,
            &localhost,
            "/",
            None,
            Some("http://offsite.invalid")
        )
        .contains("403 Forbidden")
    );
    let localhost_origin = format!("http://{localhost}");
    let call = |route: &str, payload: Value| -> Value {
        let response = http(
            address,
            &localhost,
            &format!("/api/{route}"),
            Some(&payload),
            Some(&localhost_origin),
        );
        assert!(response.contains("200 OK"), "{route}: {response}");
        strict_json(response.split_once("\r\n\r\n").unwrap().1.as_bytes()).unwrap()
    };
    let river = call("workbench/river", json!({"limit":1}));
    assert_eq!(river["days"][0]["date"], "2024-01-02");
    assert_eq!(river["days"][0]["journal"]["distance_km"], 9.5);
    assert_eq!(river["days"][0]["system_memories"][0]["item_id"], "system");
    assert_eq!(river["upcoming"][0]["date"], "2024-01-05");
    assert_eq!(river["upcoming"][0]["promisee_name"], "Sam");
    assert_eq!(river["upcoming"][0]["direction"], "outgoing");
    assert_eq!(river["upcoming"][0]["topic_title"], "实验专题");
    let earlier = call(
        "workbench/river",
        json!({"limit":1,"offset":river["next_offset"]}),
    );
    assert_eq!(earlier["days"][0]["date"], "2024-01-01");
    let memories = call("workbench/memories", json!({"kind":"episode"}));
    assert_eq!(memories["memories"][0]["item_id"], "recent");
    let detail = call("workbench/memory", json!({"item_id":"earlier"}));
    assert_eq!(
        detail["outgoing_edges"][0]["target_title"],
        "Latest field note"
    );
    let wiki = call("workbench/wiki", json!({"topic_key":"lab"}));
    assert_eq!(wiki["topic"]["title"], "实验专题");
    assert_eq!(wiki["conflicts"][0]["to_title"], "Latest field note");
    let unprofiled = call(
        "workbench/people_stories",
        json!({"query":"Unprofiled Twin"}),
    );
    assert_eq!(unprofiled["people"].as_array().unwrap().len(), 2);
    let directory = call("workbench/people_stories", json!({"query":"Fixture"}));
    let people = directory["people"].as_array().unwrap();
    assert_eq!(people.len(), 2);
    assert_eq!(people[0]["canonical_name"], people[1]["canonical_name"]);
    assert_ne!(
        people[0]["canonical_entity_id"],
        people[1]["canonical_entity_id"]
    );
    let alias = call(
        "workbench/people_stories",
        json!({"person_name":"Fixture Alias"}),
    );
    assert_eq!(alias["person"]["canonical_entity_id"], "identity-1");
    let twin = call(
        "workbench/people_stories",
        json!({"person_name":"identity-2"}),
    );
    assert_eq!(twin["person"]["canonical_name"], "Fixture Twin");
    assert_eq!(
        twin["person"]["relationship_summary"],
        "Reviewed fixture summary."
    );
    assert!(people.iter().all(|p| p["active_months"].is_number()
        && p["top_topics"].is_array()
        && p["relationship_summary"].is_string()
        && p.get("last_seen").is_some()));
    let story = call("workbench/people_stories", json!({"person_name":"Sammy"}));
    assert_eq!(story["person"]["canonical_name"], "Sam");
    assert_eq!(story["person"]["monthly_wave"][0]["count"], 2);
    assert_eq!(story["person"]["commitments"][0]["promisor_name"], "Alex");
    assert_eq!(story["person"]["last_seen"], "2024-01-02");
    assert_eq!(story["person"]["active_months"], 1);
    assert_eq!(
        story["person"]["top_topics"][0],
        json!({"topic_key":"lab","title":"实验专题","count":2})
    );
    assert_eq!(story["person"]["open_commitment_count"], 1);
    assert_eq!(
        story["person"]["relationship_summary"],
        "1 quote and 1 memory recorded. 1 open commitment."
    );
    for range in ["30d", "90d", "1y", "10y", "all"] {
        let result = call("workbench/health_trends", json!({"range":range}));
        assert_eq!(result["span"]["first_date"], "2024-01-02");
        assert_eq!(result["points"].as_array().unwrap().len(), 1);
    }
    let places = call("workbench/places", json!({"place_id":"lab"}));
    assert_eq!(places["places"][0]["name"], "Test lab");
    assert_eq!(places["memories"][0]["item_id"], "recent");
    assert!(
        places["memories"]
            .as_array()
            .unwrap()
            .iter()
            .any(|card| card["item_id"] == "located")
    );
    assert_eq!(places["overlay_status"], "live_unversioned");
    assert_eq!(places["overlay_generated_at"], "2024-01-03T00:00:00Z");
    for selector in [
        json!({"known_seq":1}),
        json!({"valid_at_utc_us":start_day}),
        json!({"valid_at":"2024-01-03T00:00:00Z"}),
    ] {
        for route in [
            "river",
            "places",
            "wiki",
            "people_stories",
            "health_trends",
            "unified_search",
            "commitments",
            "overview",
            "context",
        ] {
            let mut args = selector.clone();
            if route == "unified_search" {
                args["query"] = json!("Synthetic");
            }
            let historical = call(&format!("workbench/{route}"), args);
            assert_eq!(historical["overlay_status"], "omitted_historical_snapshot");
            assert!(historical["overlay_generated_at"].is_null());
            if route == "health_trends" {
                assert_eq!(historical["points"], json!([]));
                assert_eq!(historical["baseline_60d"]["steps"]["sample_count"], 0);
            }
            let raw = historical.to_string();
            for marker in ["Test lab", "Synthetic day", "Synthetic topic", "Colleague"] {
                assert!(!raw.contains(marker), "{route}: {marker}");
            }
        }
    }
    let snippet = "交付";
    let location = raw.find(snippet).unwrap();
    let evidence = call(
        "evidence",
        json!({"valid_at":"2024-01-03T00:00:00Z","occurrence_id":"sample-occurrence","start_byte":location,"end_byte":location+snippet.len()}),
    );
    assert_eq!(evidence["excerpt"], snippet);
    assert_eq!(evidence["context_match"], snippet);
    assert!(
        evidence["context_before"]
            .as_str()
            .unwrap()
            .contains("开场记录")
    );
    assert!(
        evidence["context_after"]
            .as_str()
            .unwrap()
            .contains("散会记录")
    );
    assert!(
        !evidence["context_after"]
            .as_str()
            .unwrap()
            .contains("下次会议")
    );
    assert_eq!(evidence["topic_keys"], json!(["lab"]));
    let search = call("workbench/unified_search", json!({"query":"交付"}));
    assert_eq!(search["evidence"][0]["topic_titles"], json!(["实验专题"]));
    let mut topic = wiki["topic"].clone();
    topic.as_object_mut().unwrap().remove("decision_count");
    let mut retired = topic.clone();
    retired["topic_key"] = json!("fixture-archive");
    retired["governance_tier"] = json!("retired_fragment");
    topic["status"] = json!("retired_fragment");
    write_overlay("topic_catalog.json", "topics", json!([topic, retired]));
    let catalog = call("workbench/wiki", json!({}));
    assert!(!catalog["topics"].to_string().contains("retired_fragment"));
    let archived = call(
        "workbench/wiki",
        json!({"include_retired":true,"topic_key":"lab"}),
    );
    assert_eq!(archived["topic"]["status"], "retired_fragment");
    assert!(archived["topics"].to_string().contains("fixture-archive"));

    let journal = fs::read(overlays.join("daily_journal.json")).unwrap();
    let mut journal: Value = strict_json(&journal).unwrap();
    journal["days"].as_array_mut().unwrap().push(json!({
        "date":"2024-01-01","summary":"Derived day","steps":123,"basis_memory_ids":["recent"]
    }));
    write_overlay("daily_journal.json", "days", journal["days"].clone());
    assert_eq!(
        call("workbench/health_trends", json!({}))["baseline_60d"]["steps"]["sample_count"],
        1
    );
    // Ordinary audit_retract filters rows that depend on retracted memories without
    // wiping unrelated non-memory overlays (e.g. unattributed journal days).
    f.store
        .audit_retract_memory(190, rule("audit_retract", "memory_item", "recent"))
        .unwrap();
    assert_eq!(
        call("workbench/health_trends", json!({}))["span"]["total_days"],
        1
    );
    assert_eq!(
        call("workbench/health_trends", json!({}))["baseline_60d"]["steps"]["sample_count"],
        0
    );
    let retracted_places = call("workbench/places", json!({}));
    assert_eq!(retracted_places["overlay_status"], "filtered_forget_rules");
    assert!(!retracted_places.to_string().contains("Test lab"));
    assert!(retracted_places.to_string().contains("test-annex"));
    assert!(
        call("workbench/river", json!({}))
            .to_string()
            .contains("Synthetic day")
    );

    // Cryptographic hard_forget triggers strict fail-closed filtering of unattributed overlays.
    f.store
        .hard_forget(200, rule("hard_forget", "memory_item", "located"))
        .unwrap();
    assert_eq!(
        call("workbench/health_trends", json!({}))["span"]["total_days"],
        0
    );
    let filtered = call("workbench/places", json!({}));
    assert_eq!(filtered["overlay_status"], "filtered_forget_rules");
    assert_eq!(filtered["places"], json!([]));
    assert!(!filtered.to_string().contains("fixture label"));
    assert!(
        !call("workbench/river", json!({}))
            .to_string()
            .contains("Synthetic day")
    );
    fs::write(overlays.join("topic_catalog.json"), "{unfinished").unwrap();
    let fallback = call("workbench/wiki", json!({"topic_key":"lab"}));
    assert_eq!(fallback["topic"]["title"], "lab");
    fs::write(overlays.join("places_index.json"), "42").unwrap();
    assert_eq!(
        call("workbench/places", json!({}))["overlay_status"],
        "absent"
    );
    fs::remove_file(overlays.join("places_index.json")).unwrap();
    assert_eq!(call("workbench/places", json!({}))["places"], json!([]));
}

#[test]
fn encrypted_derivatives_are_readable_then_physically_erased() {
    use boatmem_search::{FactFilters, QueryMode, rebuild_reader};
    const TITLE: &str = "CANARY_TITLE_9F3A";
    const BODY: &str = "CANARY_BODY_7B2C";
    const COND: &str = "CANARY_COND_4D8E";
    const SOURCE: &str = "CANARY_SOURCE_1A6F";
    const UPDATED: &str = "CANARY_UPDATE_3CA1";
    const SUMMARY: &str = "CANARY_OBSERVATION_6F21";
    let canaries = [TITLE, BODY, COND, SOURCE, UPDATED, SUMMARY];
    for cascade in [true, false] {
        let f = Fixture::new();
        let ledger_wal = rusqlite::Connection::open(&f.db).unwrap();
        ledger_wal
            .query_row("SELECT count(*) FROM transactions", [], |r| {
                r.get::<_, usize>(0)
            })
            .unwrap();
        let source = SourceInput {
            namespace: "test".into(),
            upstream_object_id: "fixture".into(),
            upstream_version: None,
            media_type: "text/plain".into(),
            parent_revision_id: None,
            bytes: SOURCE.as_bytes().to_vec(),
        };
        let revision = f
            .store
            .ingest_erasable(100, &source, "fixture", vec![])
            .unwrap()
            .revision_id;
        for (id, start, end) in [("a", 0, 6), ("b", 7, SOURCE.len())] {
            f.append(vec![Row::Anchor(Anchor {
                anchor_id: id.into(),
                revision_id: revision.clone(),
                start_byte: start,
                end_byte: end,
                quote_sha256: sha256(&source.bytes[start..end]),
            })]);
        }
        let mut memory = item("promise", MemoryKind::Commitment);
        memory.title = TITLE.into();
        memory.body_text = Some(BODY.into());
        let input = RememberInput {
            item: Some(memory.clone()),
            evidence: vec![
                citation("promise", "a", ItemEvidenceRole::Primary),
                citation("promise", "b", ItemEvidenceRole::Primary),
            ],
            commitment: Some(Commitment {
                item_id: "promise".into(),
                promisor_entity_id: "party-a".into(),
                promisee_entity_id: "party-b".into(),
                matter_key: "test".into(),
                condition_text: Some(COND.into()),
                body_blob_sha256: None,
                due_utc_us: None,
                fulfillment_status: FulfillmentStatus::Proposed,
                status_anchor_id: None,
            }),
            ..Default::default()
        };
        let (cmd, payload) = if cascade {
            ("remember", json!(input))
        } else {
            let mut rows = vec![
                Row::MemoryItem(memory),
                Row::Commitment(input.commitment.unwrap()),
            ];
            rows.extend(input.evidence.into_iter().map(Row::ItemEvidence));
            ("import-memories", json!(rows))
        };
        let mut child = cli()
            .args([cmd, "--db", path(&f.db), "--file", "-", "--erasable"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        serde_json::to_writer(child.stdin.take().unwrap(), &payload).unwrap();
        let receipt = success(child.wait_with_output().unwrap());
        let then = Known::Seq(
            receipt[if cascade { "tx_seq" } else { "final_tx_seq" }]
                .as_u64()
                .unwrap(),
        );
        let detail = f.store.get_memory(100, then, "promise").unwrap();
        assert_eq!(detail.item.title, TITLE);
        assert_eq!(detail.item.body_text.as_deref(), Some(BODY));
        let card = &f
            .store
            .list_memories(100, then, &Default::default())
            .unwrap()
            .memories[0];
        assert_eq!(
            (
                card.title.as_str(),
                card.evidence_count,
                card.source_family_count
            ),
            (TITLE, 2, 1)
        );
        assert_eq!(
            f.store
                .list_commitments(100, then, &Default::default())
                .unwrap()
                .commitments[0]
                .commitment
                .condition_text
                .as_deref(),
            Some(COND)
        );
        let snap = f.store.snapshot(100, then).unwrap();
        assert_eq!(snap.ledger().item_evidence.len(), 2);
        assert_eq!(
            snap.ledger()
                .memory_as_of("promise", 100, snap.view().known_seq)
                .unwrap(),
            detail.item
        );
        let mut update = transition("promise", "update", FulfillmentStatus::Committed);
        update.commitment_update.as_mut().unwrap().condition_text = Some(UPDATED.into());
        let seq = f.store.remember(101, update.clone()).unwrap().tx_seq;
        assert_eq!(f.store.remember(102, update).unwrap().tx_seq, seq);
        let mut observation = super::p3::observation(
            "observed",
            ObservationKind::Pattern,
            &[("memory_item", "promise")],
        );
        observation.observation.summary = SUMMARY.into();
        f.store
            .record_observation_with_options(103, observation, true)
            .unwrap();
        assert_eq!(
            f.store
                .get_observation(100, Known::Latest, "observed")
                .unwrap()
                .observation
                .summary,
            SUMMARY
        );
        assert_eq!(
            f.store
                .list_observations(
                    100,
                    Known::Latest,
                    &boatmem_store::ObservationFilter {
                        query: Some(SUMMARY.into()),
                        ..Default::default()
                    }
                )
                .unwrap()
                .observations
                .len(),
            1
        );
        let facts = |known, needle| {
            f.store
                .search_facts(
                    100,
                    known,
                    &f.index,
                    Query {
                        query: needle,
                        ..Default::default()
                    },
                    QueryMode::Literal,
                    FactFilters {
                        require_evidence: true,
                        ..Default::default()
                    },
                )
                .unwrap()
                .hits
        };
        super::phase1a::sync(&f, Known::Latest);
        let search_wal = rusqlite::Connection::open(&f.index).unwrap();
        search_wal.execute_batch("PRAGMA journal_mode=WAL").unwrap();
        let hits = facts(then, TITLE);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title.as_deref(), Some(TITLE));
        assert_eq!(hits[0].evidence.len(), 2);
        assert_eq!(facts(then, COND).len(), 1);
        assert_eq!(facts(Known::Latest, UPDATED).len(), 1);
        assert!(facts(Known::Latest, COND).is_empty());
        assert!(facts(then, UPDATED).is_empty());
        assert_eq!(
            f.store
                .workbench_open_commitments(100, Known::Latest, None)
                .unwrap()[0]
                .commitment
                .condition_text
                .as_deref(),
            Some(UPDATED)
        );
        let scan = |paths: &[&str]| {
            for filename in paths {
                match fs::read(f._temp.path(filename)) {
                    Ok(raw) => {
                        for marker in canaries {
                            assert!(
                                !raw.windows(marker.len()).any(|w| w == marker.as_bytes()),
                                "{filename} contains {marker}"
                            );
                        }
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::NotFound
                            && (filename.ends_with("-wal")
                                || filename.ends_with("-shm")
                                || filename.ends_with("-journal")) => {}
                    Err(e) => panic!("{filename}: {e}"),
                }
            }
        };
        scan(&["ledger.db", "ledger.db-wal"]);
        f.store.verify_store().unwrap();
        let sealed = {
            let conn = rusqlite::Connection::open(&f.db).unwrap();
            let mut stmt=conn.prepare("SELECT key_id,key_bytes,ciphertext FROM payload_keys JOIN erasable_payloads USING(key_id)").unwrap();
            stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
        };
        let target = if cascade {
            ("source_revision", revision.as_str())
        } else {
            ("memory_item", "promise")
        };
        let receipt = f
            .store
            .hard_forget(104, rule("hard_forget", target.0, target.1))
            .unwrap();
        assert_eq!(receipt.destroyed_key_ids.len(), if cascade { 4 } else { 3 });
        assert_eq!(
            f.store
                .hard_forget(105, rule("hard_forget", target.0, target.1))
                .unwrap(),
            receipt
        );
        let ledger_bytes = fs::read(&f.db).unwrap();
        for (key_id, key, ciphertext) in sealed {
            if receipt.destroyed_key_ids.contains(&key_id) {
                for secret in [&key, &ciphertext] {
                    assert!(!ledger_bytes.windows(secret.len()).any(|w| w == secret));
                }
            }
        }
        super::phase1a::sync(&f, Known::Latest);
        {
            let conn = rusqlite::Connection::open(&f.index).unwrap();
            for table in [
                "memory_terms",
                "memory_substrings",
                "observation_terms",
                "observation_substrings",
            ] {
                conn.execute_batch(&format!(
                    "CREATE VIRTUAL TABLE temp.vocab USING fts5vocab(main,{table},row)"
                ))
                .unwrap();
                assert_eq!(
                    conn.query_row("SELECT count(*) FROM temp.vocab", [], |r| r
                        .get::<_, usize>(0))
                        .unwrap(),
                    0
                );
                conn.execute_batch("DROP TABLE temp.vocab").unwrap();
            }
        }
        let files = [
            "ledger.db",
            "ledger.db-wal",
            "search.db",
            "search.db-wal",
            "search.db-shm",
            "search.db-journal",
        ];
        scan(&files);
        drop(search_wal);
        drop(ledger_wal);
        for known in [then, Known::Latest] {
            assert!(facts(known, TITLE).is_empty());
            assert_eq!(
                f.store.get_memory(100, known, "promise").unwrap_err().code,
                "FORGOTTEN"
            );
            assert!(
                f.store
                    .list_commitments(100, known, &Default::default())
                    .unwrap()
                    .commitments
                    .is_empty()
            );
        }
        assert_eq!(
            f.store
                .get_observation(100, Known::Seq(seq), "observed")
                .unwrap_err()
                .code,
            "FORGOTTEN"
        );
        assert_eq!(
            f.store.verify_store().unwrap().shredded_payloads,
            receipt.destroyed_key_ids.len()
        );
        f.store
            .with_search_snapshot(100, Known::Latest, |r| rebuild_reader(r, &f.index, None))
            .unwrap();
        assert!(facts(then, TITLE).is_empty());
        scan(&files);
    }
}

#[test]
fn encrypted_batch_is_atomic_and_a_protected_update_can_target_a_plain_item() {
    let f = Fixture::new();
    let initial = f.store.verify_store().unwrap().checkpoint;
    let memory = item("duplicate", MemoryKind::Fact);
    let duplicate = vec![Row::MemoryItem(memory.clone()), Row::MemoryItem(memory)];
    assert!(
        f.store
            .import_memories_with_options(100, duplicate, true)
            .is_err()
    );
    assert_eq!(
        f.store.verify_store().unwrap().checkpoint.root,
        initial.root
    );
    let conn = rusqlite::Connection::open(&f.db).unwrap();
    assert_eq!(
        conn.query_row("SELECT count(*) FROM payload_keys", [], |r| r
            .get::<_, usize>(0))
            .unwrap(),
        0
    );
    let base = make_commitment(&f.store, "existing", "party-a", "party-b", 200, vec![]);
    let mut update = transition("existing", "protected-update", FulfillmentStatus::Committed);
    update.commitment_update.as_mut().unwrap().condition_text =
        Some("Protected update fixture".into());
    f.store.remember_with_options(110, update, true).unwrap();
    assert!(
        conn.query_row(
            "SELECT condition_text IS NULL FROM commitments WHERE item_id='existing'",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    for (known, expected) in [
        (Known::Seq(base.tx_seq), "If the test passes"),
        (Known::Latest, "Protected update fixture"),
    ] {
        assert_eq!(
            f.store
                .get_memory(115, known, "existing")
                .unwrap()
                .commitment
                .unwrap()
                .condition_text
                .as_deref(),
            Some(expected)
        );
    }
    assert_eq!(
        f.store
            .hard_forget(120, rule("hard_forget", "memory_item", "existing"))
            .unwrap()
            .destroyed_key_ids
            .len(),
        1
    );
    assert_eq!(f.store.verify_store().unwrap().shredded_payloads, 1);
}

#[test]
fn default_writer_retries_a_legacy_plaintext_commitment_update() {
    let f = Fixture::new();
    make_commitment(&f.store, "legacy", "party-a", "party-b", 200, vec![]);
    let mut update = transition("legacy", "retry", FulfillmentStatus::Committed);
    update.commitment_update.as_mut().unwrap().condition_text =
        Some("Synthetic prior condition".into());
    let original = f
        .store
        .remember_with_options(110, update.clone(), false)
        .unwrap();
    assert_eq!(
        f.store.remember(120, update.clone()).unwrap().tx_root,
        original.tx_root
    );
    update.commitment_update.as_mut().unwrap().condition_text =
        Some("A different condition".into());
    assert_eq!(
        f.store.remember(130, update).unwrap_err().code,
        "INVALID_RECORD"
    );
}
