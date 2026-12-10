use super::*;
use boatmem_store::{
    CommitmentFilter, ContextQuery, MemoirFilter, MemoirPrecision, MemoryFilter, ObservationFilter,
    ObservationInputRef, ObserveInput, RejectObservationInput, RememberInput, SkillFilter,
};
use rusqlite::Connection;

fn item(id: &str, kind: MemoryKind) -> MemoryItem {
    MemoryItem {
        envelope_version: None,
        input_blob_sha256: None,
        item_id: id.into(),
        kind,
        subject_key: "fixture-topic".into(),
        scope: "fixture-scope".into(),
        title: format!("Fixture {id}"),
        body_text: Some("Synthetic entry".into()),
        body_blob_sha256: None,
        epistemic_level: EpistemicLevel::Attributed,
        date_precision: DatePrecision::Unknown,
        occurred_from_utc_us: None,
        occurred_to_utc_us: None,
        valid_from_utc_us: None,
        valid_to_utc_us: None,
        expires_utc_us: None,
        author: "fixture-actor".into(),
        status: MemoryStatus::Active,
    }
}

pub(super) fn observation(id: &str, kind: ObservationKind, refs: &[(&str, &str)]) -> ObserveInput {
    ObserveInput {
        observation: Observation {
            metadata: Default::default(),
            body_blob_sha256: None,
            observation_id: id.into(),
            target_key: "fixture-topic".into(),
            kind,
            summary: "Synthetic repeated pattern".into(),
            counterexamples: vec!["Synthetic exception".into()],
            independent_event_count: refs.len() as u32,
            span_from_utc_us: Some(5),
            span_to_utc_us: Some(10),
            scope: "fixture-scope".into(),
            model_version: "fixture-model-1".into(),
            ruleset_version: "fixture-rules-1".into(),
            status: ObservationStatus::Active,
            rejection_signature: String::new(),
        },
        inputs: refs
            .iter()
            .map(|(kind, id)| ObservationInputRef {
                input_kind: (*kind).into(),
                input_id: (*id).into(),
            })
            .collect(),
    }
}

fn rejection(id: &str) -> RejectObservationInput {
    RejectObservationInput {
        concept_deny: None,
        fingerprint_sha256: None,
        observation_id: id.into(),
        reason: "Synthetic correction".into(),
        authority: "fixture-owner".into(),
    }
}

fn forget(kind: &str, id: &str) -> ForgetRule {
    ForgetRule {
        forget_id: format!("forget-{kind}-{id}"),
        mode: "hard_forget".into(),
        target_kind: kind.into(),
        target_key: id.into(),
        fingerprint_sha256: None,
        reason: "Synthetic erasure".into(),
        authority: "fixture-owner".into(),
    }
}

fn citation(id: &str, anchor: &str, role: ItemEvidenceRole) -> ItemEvidence {
    ItemEvidence {
        item_id: id.into(),
        anchor_id: Some(anchor.into()),
        occurrence_id: None,
        role,
        source_family_hash: sha256(b"fixture-family"),
    }
}

fn case_skill(id: &str, version: u32, source: Option<&str>) -> CaseSkill {
    CaseSkill {
        item_id: id.into(),
        record_kind: if source.is_some() {
            CaseSkillKind::Skill
        } else {
            CaseSkillKind::Case
        },
        preconditions: vec!["Synthetic prerequisite".into()],
        counterexamples: vec!["Synthetic exclusion".into()],
        verification_receipt: json!({"test":"fixture-check","outcome":"passed"}),
        source_case_ids: source.into_iter().map(str::to_owned).collect(),
        version,
    }
}

fn skill(id: &str, version: u32, source: &str, replaces: Option<&str>) -> RememberInput {
    RememberInput {
        item: Some(item(id, MemoryKind::Skill)),
        case_skill: Some(case_skill(id, version, Some(source))),
        edges: replaces
            .into_iter()
            .map(|old| MemoryEdge {
                edge_id: format!("{id}-replaces-{old}"),
                from_id: id.into(),
                to_id: old.into(),
                edge_kind: MemoryEdgeKind::EvolvesReplaces,
                scope: "fixture-scope".into(),
                valid_from_utc_us: Some(20),
                valid_to_utc_us: None,
                authority_grade: AuthorityGrade::Agent,
                basis_anchor_id: None,
                rationale: "Synthetic version upgrade".into(),
            })
            .collect(),
        ..Default::default()
    }
}

fn put_case(f: &Fixture, anchor: Option<&str>) -> u64 {
    f.store
        .remember(
            11,
            RememberInput {
                item: Some(item("case-1", MemoryKind::Case)),
                evidence: anchor
                    .into_iter()
                    .map(|anchor| citation("case-1", anchor, ItemEvidenceRole::Primary))
                    .collect(),
                case_skill: Some(case_skill("case-1", 1, None)),
                ..Default::default()
            },
        )
        .unwrap()
        .tx_seq
}

fn erasable_source(f: &Fixture, text: &str) -> ImportResult {
    let source = f
        .store
        .ingest_erasable(
            3,
            &SourceInput {
                namespace: "fixture".into(),
                upstream_object_id: "fixture-erasable".into(),
                upstream_version: None,
                media_type: "text/plain".into(),
                parent_revision_id: None,
                bytes: text.as_bytes().to_vec(),
            },
            "fixture-erasable",
            vec![],
        )
        .unwrap();
    f.append(vec![
        Row::Anchor(Anchor {
            anchor_id: "fixture-anchor".into(),
            revision_id: source.revision_id.clone(),
            start_byte: 0,
            end_byte: text.len(),
            quote_sha256: source.blob_sha256.clone(),
        }),
        Row::RecordOccurrence(RecordOccurrence {
            occurrence_id: "fixture-occurrence".into(),
            record_id: "fixture-record".into(),
            revision_id: source.revision_id.clone(),
            start_byte: 0,
            end_byte: text.len(),
            quote_sha256: source.blob_sha256.clone(),
            source_kind: "fixture".into(),
            topics: vec![],
            observed_utc_us: None,
            date_precision: None,
            speaker: None,
            stance: None,
        }),
    ]);
    source
}

fn tool_content(result: &Value) -> &Value {
    &result["result"]["structuredContent"]
}

fn tool_names(result: &Value) -> Vec<&str> {
    result["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect()
}

#[test]
fn reflection_worker_is_capability_isolated_and_agent_reads_are_extended() {
    let f = Fixture::new();
    f.text("fixture-doc", "Synthetic quote");
    let input = observation(
        "obs-1",
        ObservationKind::Pattern,
        &[("anchor", "fixture-doc")],
    );
    let worker = p2::serve_mcp(
        &f,
        "reflection-worker",
        &[
            json!({"name":"record_observation","arguments":input}),
            json!({"name":"get_context","arguments":{"valid_at_utc_us":100,"topic":"fixture-topic","entity_id":"fixture-topic","scope":"fixture-scope","query":"exception"}}),
            json!({"name":"remember","arguments":{"item":item("unwritten", MemoryKind::Fact)}}),
            json!({"name":"submit_candidate"}),
            json!({"name":"reject_observation"}),
            json!({"name":"get_state"}),
            json!({"name":"boatmem_compile_topic"}),
            json!({"name":"get_memory","arguments":{"observation_id":"obs-1"}}),
            json!({"name":"get_evidence","arguments":{"anchor_id":"fixture-doc"}}),
        ],
    );
    assert_eq!(
        tool_names(&worker[1]),
        [
            "get_context",
            "search",
            "get_memory",
            "get_evidence",
            "record_observation"
        ]
    );
    assert_eq!(tool_content(&worker[2])["observation_id"], "obs-1");
    let context = tool_content(&worker[3]);
    assert_eq!(context["facts_and_preferences"], json!([]));
    assert_eq!(context["observations"][0]["observation_id"], "obs-1");
    assert_eq!(
        context["observations"][0]["model_version"],
        "fixture-model-1"
    );
    assert_eq!(
        context["observations"][0]["ruleset_version"],
        "fixture-rules-1"
    );
    assert_eq!(context["observations"][0]["independent_event_count"], 1);
    assert_eq!(
        context["observations"][0]["derivation_inputs"][0]["input_id"],
        "fixture-doc"
    );
    for response in &worker[4..9] {
        assert_eq!(tool_content(response)["code"], "UNKNOWN_TOOL");
    }
    assert_eq!(tool_content(&worker[9])["observation"]["status"], "active");
    assert_eq!(tool_content(&worker[10])["excerpt"], "Synthetic quote");
    assert_eq!(f.snap(100).ledger().observations.len(), 1);
    assert!(f.snap(100).ledger().memory_items.is_empty());
    let agent = p2::serve_mcp(
        &f,
        "agent",
        &[
            json!({"name":"record_observation","arguments":input}),
            json!({"name":"get_memory","arguments":{"observations":{"kind":"pattern"}}}),
            json!({"name":"get_memory","arguments":{"skills":{}}}),
            json!({"name":"get_memory","arguments":{"memoir":{}}}),
            json!({"name":"get_memory","arguments":{"memoir":{},"observations":{}}}),
            json!({"name":"remember","arguments":{"item":item("agent-case",MemoryKind::Case),"case_skill":case_skill("agent-case",1,None)}}),
            json!({"name":"get_memory","arguments":{"item_id":"agent-case"}}),
            json!({"name":"reject_observation","arguments":rejection("obs-1")}),
            json!({"name":"reject_observation","arguments":{"observation_id":"missing","fingerprint_sha256":sha256(b"missing"),"reason":"restore","authority":"owner"}}),
        ],
    );
    assert_eq!(
        tool_names(&agent[1]),
        [
            "get_context",
            "search",
            "get_memory",
            "get_evidence",
            "get_state",
            "compile_topic",
            "read_window",
            "list_sessions",
            "compile_evidence_packet",
            "remember",
            "reject_observation",
            "submit_candidate"
        ]
    );
    assert_eq!(tool_content(&agent[2])["code"], "UNKNOWN_TOOL");
    assert_eq!(
        tool_content(&agent[3])["observations"][0]["observation_id"],
        "obs-1"
    );
    assert_eq!(tool_content(&agent[4])["skills"], json!([]));
    assert_eq!(tool_content(&agent[5])["buckets"], json!([]));
    assert_eq!(tool_content(&agent[6])["code"], "INVALID_PARAMS");
    assert_eq!(tool_content(&agent[7])["item_id"], "agent-case");
    assert_eq!(tool_content(&agent[8])["case_skill"]["version"], 1);
    assert_eq!(
        tool_content(&agent[9])["rows"][0]["record"]["mode"],
        "observation_reject"
    );
    assert_eq!(tool_content(&agent[10])["code"], "INVALID_PARAMS");
    f.store.verify_store().unwrap();
}

#[test]
fn cli_replays_owner_rejection_on_a_snapshot_predating_the_observation() {
    let f = Fixture::new();
    f.text("fixture-doc", "Synthetic restore evidence");
    let restored = f._temp.path("restored.db");
    Connection::open(&f.db)
        .unwrap()
        .execute("VACUUM INTO ?", [path(&restored)])
        .unwrap();
    Connection::open(&restored)
        .unwrap()
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    let mut input = observation(
        "obs-after-snapshot",
        ObservationKind::Pattern,
        &[("anchor", "fixture-doc")],
    );
    let id = input.observation.observation_id.clone();
    f.store.record_observation(10, input.clone()).unwrap();

    let reject = |db: &Path, authority: &str, fingerprint: Option<&str>| {
        let mut args = vec![
            "reject-observation",
            "--db",
            path(db),
            "--observation-id",
            &id,
            "--reason",
            "Synthetic correction",
            "--authority",
            authority,
        ];
        if let Some(fp) = fingerprint {
            args.extend(["--fingerprint", fp]);
        }
        command(&args)
    };
    let assert_error = |output: Output, code: &str| {
        assert!(!output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            stderr.split_once(':').map(|(c, _)| c),
            Some(code),
            "{stderr}"
        );
    };
    assert_error(
        reject(&f.db, "owner", Some(&sha256(b"mismatch"))),
        "INVALID_RECORD",
    );
    let original = success(reject(&f.db, "owner", None));
    let record = &original["rows"][0]["record"];
    let fingerprint = record["fingerprint_sha256"].as_str().unwrap();
    assert_error(reject(&restored, "owner", None), "NOT_FOUND");
    for invalid in ["a".repeat(63), "A".repeat(64), "g".repeat(64)] {
        assert_error(reject(&restored, "owner", Some(&invalid)), "INVALID_RECORD");
    }
    assert_error(
        reject(&restored, "agent", Some(fingerprint)),
        "INVALID_RECORD",
    );
    let replay = success(reject(&restored, "owner", Some(fingerprint)));
    for key in [
        "mode",
        "target_kind",
        "target_key",
        "fingerprint_sha256",
        "reason",
        "authority",
    ] {
        assert_eq!(replay["rows"][0]["record"][key], record[key]);
    }
    let store = Store::open(&restored).unwrap();
    assert_eq!(
        store
            .get_observation(100, Known::Latest, &id)
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );
    assert_eq!(
        success(command(&["verify-db", "--db", path(&restored)]))["replay"],
        "pass"
    );
    let file = f._temp.path("retry.json");
    input.observation.observation_id = "obs-rephrased".into();
    fs::write(&file, canonical(&input).unwrap()).unwrap();
    assert_error(
        command(&["observe", "--db", path(&restored), "--file", path(&file)]),
        "REJECTED_OBSERVATION",
    );

    // The earlier rule belongs to its signature, even if this ID is later reused.
    input.observation.scope = "different-scope".into();
    input.observation.observation_id = id.clone();
    let created = store.record_observation(20, input.clone()).unwrap();
    input.observation.observation_id = "another-new-observation".into();
    store.record_observation(21, input).unwrap();
    let later = success(reject(&restored, "owner", None));
    let detail = |known| store.get_observation(100, known, &id).unwrap();
    assert_eq!(
        detail(Known::Seq(created.tx_seq)).observation.status,
        ObservationStatus::Active
    );
    assert_eq!(
        detail(Known::Latest).rejection.unwrap().rule.forget_id,
        later["rows"][0]["record"]["forget_id"]
    );
    store.verify_store().unwrap();
}

#[test]
fn rejection_preserves_history_and_evidence_and_blocks_paraphrases() {
    let f = Fixture::new();
    f.text("fixture-doc", "Synthetic underlying evidence");
    f.store
        .remember(
            5,
            RememberInput {
                item: Some(item("fixture-fact", MemoryKind::Fact)),
                ..Default::default()
            },
        )
        .unwrap();
    let input = observation(
        "obs-1",
        ObservationKind::Pattern,
        &[("anchor", "fixture-doc"), ("memory_item", "fixture-fact")],
    );
    let receipt = f.store.record_observation(6, input.clone()).unwrap();
    let initial = f
        .store
        .get_observation(100, Known::Latest, "obs-1")
        .unwrap();
    assert!(is_digest(&initial.observation.rejection_signature));
    assert_eq!(initial.derivation_inputs.len(), 2);
    let mut wrong = forget("observation", "obs-1");
    wrong.mode = "observation_reject".into();
    wrong.fingerprint_sha256 = Some(sha256(b"different fixture"));
    assert_eq!(
        f.store
            .append(7, vec![Row::ForgetRule(wrong)], &BTreeMap::new())
            .unwrap_err()
            .code,
        "INVALID_RECORD"
    );
    let rejected = f.store.reject_observation(8, rejection("obs-1")).unwrap();
    let now = f
        .store
        .get_observation(100, Known::Latest, "obs-1")
        .unwrap();
    assert_eq!(now.observation.status, ObservationStatus::Retracted);
    assert_eq!(now.rejection.unwrap().created_seq, rejected.tx_seq);
    let read = |known| {
        f.store
            .get_context(100, known, &ContextQuery::default())
            .unwrap()
    };
    assert_eq!(
        read(Known::Latest).facts_and_preferences[0].item_id,
        "fixture-fact"
    );
    assert!(read(Known::Latest).observations.is_empty());
    assert_eq!(
        read(Known::Seq(receipt.tx_seq)).observations[0]
            .observation
            .status,
        ObservationStatus::Active
    );
    assert_eq!(
        f.snap(100).ledger().quote("fixture-doc").unwrap(),
        "Synthetic underlying evidence"
    );
    let mut reworded = input.clone();
    reworded.observation.observation_id = "obs-paraphrased".into();
    reworded.observation.summary = "Reworded synthetic pattern".into();
    reworded.inputs.reverse();
    assert_eq!(
        f.store.record_observation(9, reworded).unwrap_err().code,
        "REJECTED_OBSERVATION"
    );
    let mut canonical = initial.observation;
    canonical.body_blob_sha256 = None; // A new inline replay cannot reuse another envelope.
    canonical.observation_id = "obs-direct-replay".into();
    let snapshot = f.snap(100);
    let ledger = snapshot.ledger().clone();
    let tx = ledger
        .next_transaction(200, vec![Row::Observation(canonical)])
        .unwrap();
    assert_eq!(
        ledger
            .validated_append(tx, &BTreeMap::new())
            .unwrap_err()
            .code,
        "REJECTED_OBSERVATION"
    );
    let conn = Connection::open(&f.db).unwrap();
    let count: u64 = conn.query_row("SELECT COUNT(*) FROM projection_outbox WHERE event_kind='observation' AND object_id='obs-1'", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 2);
    f.store.verify_store().unwrap();
}

#[test]
fn canonical_observations_enforce_schema_lineage_and_event_deduplication() {
    let f = Fixture::new();
    let src = erasable_source(&f, "Synthetic repeated source");
    let mut input = observation(
        "obs-count",
        ObservationKind::Pattern,
        &[
            ("source_revision", &src.revision_id),
            ("anchor", "fixture-anchor"),
            ("occurrence", "fixture-occurrence"),
        ],
    );
    input.observation.rejection_signature = input
        .observation
        .signature(
            input
                .inputs
                .iter()
                .map(|r| (r.input_kind.as_str(), r.input_id.as_str())),
        )
        .unwrap();
    let rows = [
        Row::Observation(input.observation.clone()),
        Row::CaseSkill(case_skill("case-1", 1, None)),
        Row::ForgetRule(forget("observation", "obs-count")),
    ];
    for version in 1..=4 {
        let mut meta = f.snap(100).ledger().meta.clone();
        meta.schema_version = version;
        let ledger = Ledger::new(meta).unwrap();
        for row in &rows {
            assert_eq!(
                ledger
                    .next_transaction(0, vec![row.clone()])
                    .unwrap_err()
                    .code,
                "SCHEMA_VERSION"
            );
        }
    }
    let before = f.snap(100).view().known_seq;
    assert_eq!(
        f.store
            .append(100, vec![rows[0].clone()], &BTreeMap::new())
            .unwrap_err()
            .code,
        "INVALID_RECORD"
    );
    assert_eq!(
        f.store
            .record_observation(100, input.clone())
            .unwrap_err()
            .code,
        "INVALID_RECORD"
    );
    input.observation.independent_event_count = 1;
    for invalid in [
        Observation {
            summary: " ".into(),
            ..input.observation.clone()
        },
        Observation {
            model_version: String::new(),
            ..input.observation.clone()
        },
        Observation {
            ruleset_version: String::new(),
            ..input.observation.clone()
        },
        Observation {
            rejection_signature: "short".into(),
            ..input.observation.clone()
        },
        Observation {
            status: ObservationStatus::Retracted,
            ..input.observation.clone()
        },
        Observation {
            span_to_utc_us: Some(0),
            ..input.observation.clone()
        },
    ] {
        assert_eq!(
            f.store
                .record_observation(
                    100,
                    ObserveInput {
                        observation: invalid,
                        inputs: input.inputs.clone()
                    }
                )
                .unwrap_err()
                .code,
            "INVALID_RECORD"
        );
    }
    assert_eq!(
        f.store
            .record_observation(
                100,
                ObserveInput {
                    observation: input.observation.clone(),
                    inputs: vec![ObservationInputRef {
                        input_kind: "anchor".into(),
                        input_id: "missing".into()
                    }]
                }
            )
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );
    assert_eq!(f.snap(100).view().known_seq, before);
    let receipt = f.store.record_observation(100, input).unwrap();
    assert_eq!(
        f.store
            .get_observation(100, Known::Seq(before), "obs-count")
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );
    assert_eq!(
        f.store
            .get_observation(4, Known::Latest, "obs-count")
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );
    let detail = f
        .store
        .get_observation(100, Known::Seq(receipt.tx_seq), "obs-count")
        .unwrap();
    assert_eq!(detail.derivation_inputs.len(), 3);
    let mut extra = detail.derivation_inputs[0].clone();
    extra.input_id = "other".into();
    assert_eq!(
        f.store
            .append(100, vec![Row::DerivationInput(extra)], &BTreeMap::new())
            .unwrap_err()
            .code,
        "INVALID_RECORD"
    );
    f.store.verify_store().unwrap();
}

#[test]
fn case_versions_and_source_selectors_cascade_to_observations_and_skills() {
    for selector in ["source_revision", "anchor", "occurrence", "memory_item"] {
        let f = Fixture::new();
        let source = erasable_source(&f, "Synthetic test result");
        let case_seq = put_case(&f, Some("fixture-anchor"));
        let mut no_proof = skill("invalid-skill", 1, "case-1", None);
        no_proof.case_skill.as_mut().unwrap().verification_receipt = json!({});
        let mut no_source = skill("invalid-skill", 1, "case-1", None);
        no_source
            .case_skill
            .as_mut()
            .unwrap()
            .source_case_ids
            .clear();
        let mut mismatch = skill("invalid-skill", 1, "case-1", None);
        mismatch.case_skill.as_mut().unwrap().record_kind = CaseSkillKind::Case;
        for invalid in [no_proof, no_source, mismatch] {
            assert_eq!(
                f.store.remember(100, invalid).unwrap_err().code,
                "INVALID_RECORD"
            );
        }
        assert_eq!(
            f.store
                .remember(100, skill("invalid-skill", 1, "missing", None))
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        let v1 = f
            .store
            .remember(100, skill("skill-1", 1, "case-1", None))
            .unwrap();
        assert_eq!(
            f.store
                .remember(100, skill("invalid-skill", 1, "skill-1", None))
                .unwrap_err()
                .code,
            "INVALID_RECORD"
        );
        assert_eq!(
            f.store
                .remember(100, skill("invalid-skill", 1, "case-1", Some("skill-1")))
                .unwrap_err()
                .code,
            "INVALID_RECORD"
        );
        f.store
            .remember(100, skill("skill-2", 2, "case-1", Some("skill-1")))
            .unwrap();
        let latest = f
            .store
            .list_skills(
                100,
                Known::Latest,
                &SkillFilter {
                    record_kind: Some(CaseSkillKind::Skill),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(latest.skills[0].case_skill.version, 2);
        assert_eq!(
            f.store
                .get_memory(100, Known::Seq(v1.tx_seq), "skill-1")
                .unwrap()
                .case_skill
                .unwrap()
                .version,
            1
        );
        let record = observation(
            "stage-1",
            ObservationKind::StageNarrative,
            &[
                ("memory_item", "case-1"),
                ("occurrence", "fixture-occurrence"),
            ],
        );
        let observed = f.store.record_observation(100, record).unwrap();
        let snapshot = f.snap(100);
        let lineage = &snapshot.ledger().derivation_inputs;
        assert!(lineage.values().any(|r| r.value.derived_id == "skill-2"
            && r.value.input_id == "case-1"
            && r.value.input_seq == case_seq));
        let id = match selector {
            "source_revision" => &source.revision_id,
            "anchor" => "fixture-anchor",
            "occurrence" => "fixture-occurrence",
            _ => "case-1",
        };
        let receipt = f.store.hard_forget(200, forget(selector, id)).unwrap();
        for (kind, id) in [
            ("observation", "stage-1"),
            ("memory_item", "case-1"),
            ("memory_item", "skill-1"),
            ("memory_item", "skill-2"),
        ] {
            assert!(receipt.invalidated_derived.contains(&DerivedRef {
                kind: kind.into(),
                id: id.into()
            }));
        }
        let pinned = Known::Seq(observed.tx_seq);
        assert_eq!(
            f.store
                .get_observation(100, pinned, "stage-1")
                .unwrap_err()
                .code,
            "FORGOTTEN"
        );
        assert_eq!(
            f.store.get_memory(100, pinned, "skill-2").unwrap_err().code,
            "FORGOTTEN"
        );
        assert!(
            f.store
                .get_context(100, pinned, &ContextQuery::default())
                .unwrap()
                .observations
                .is_empty()
        );
        assert!(
            f.store
                .list_observations(100, pinned, &ObservationFilter::default())
                .unwrap()
                .observations
                .is_empty()
        );
        assert!(
            f.store
                .list_skills(100, pinned, &SkillFilter::default())
                .unwrap()
                .skills
                .is_empty()
        );
        assert!(
            f.store
                .list_memories(100, pinned, &MemoryFilter::default())
                .unwrap()
                .memories
                .is_empty()
        );
        assert!(
            f.store
                .memoir_timeline(100, pinned, &MemoirFilter::default())
                .unwrap()
                .buckets
                .is_empty()
        );
        assert_eq!(
            f.store
                .remember(201, skill("cannot-revive", 3, "case-1", None))
                .unwrap_err()
                .code,
            "FORGOTTEN"
        );
        assert_eq!(
            f.store
                .record_observation(
                    201,
                    observation(
                        "cannot-observe",
                        ObservationKind::Pattern,
                        &[("memory_item", "case-1")]
                    )
                )
                .unwrap_err()
                .code,
            "FORGOTTEN"
        );
        let tip = f.snap(100);
        assert_eq!(
            tip.ledger().observations["stage-1"].value.status,
            ObservationStatus::Invalidated
        );
        assert_eq!(
            tip.ledger().memory_items["skill-2"].value.status,
            MemoryStatus::Forgotten
        );
        assert_eq!(
            success(command(&["verify-db", "--db", path(&f.db)]))["replay"],
            "pass"
        );
    }
}

#[test]
fn observation_hard_forget_blocks_prefix_export_and_preserves_its_inputs() {
    let f = Fixture::new();
    f.text("fixture-doc", "Synthetic exact quote");
    let observed = f
        .store
        .record_observation_with_options(
            100,
            observation(
                "obs-1",
                ObservationKind::Pattern,
                &[("anchor", "fixture-doc")],
            ),
            false, // Legacy inline observations have no key to destroy.
        )
        .unwrap();
    let pinned = f.store.snapshot(100, Known::Seq(observed.tx_seq)).unwrap();
    let topic = TopicSpec {
        topic_key: DECISION.into(),
        decision_keys: vec![],
    };
    let policy = CoveragePolicy::default();
    let out = f._temp.path("bundle");
    let control = f._temp.path("before-forget");
    export(&pinned, &topic, &policy, &control).unwrap();
    assert_eq!(verify_bundle(&control, None).replay, ReplayVerdict::Pass);
    let receipt = f
        .store
        .hard_forget(200, forget("observation", "obs-1"))
        .unwrap();
    assert_eq!(
        receipt.invalidated_derived,
        [DerivedRef {
            kind: "observation".into(),
            id: "obs-1".into()
        }]
    );
    assert!(receipt.destroyed_key_ids.is_empty());
    assert_eq!(
        f.snap(100).ledger().quote("fixture-doc").unwrap(),
        "Synthetic exact quote"
    );
    for snapshot in [
        pinned,
        f.store.snapshot(100, Known::Seq(observed.tx_seq)).unwrap(),
        f.snap(100),
    ] {
        assert_eq!(
            export(&snapshot, &topic, &policy, &out).err().unwrap().code,
            "FORGOTTEN"
        );
        assert!(!out.exists());
    }
    f.store.verify_store().unwrap();
}

#[test]
fn memoir_uses_precision_buckets_and_keeps_observations_and_source_families_visible() {
    let f = Fixture::new();
    f.text("fixture-doc", "Synthetic dated source");
    for (id, kind, precision, start) in [
        (
            "year",
            MemoryKind::Episode,
            DatePrecision::Year,
            Some("2021-01-01T00:00:00Z"),
        ),
        (
            "month",
            MemoryKind::Fact,
            DatePrecision::Month,
            Some("2021-02-01T00:00:00Z"),
        ),
        (
            "day",
            MemoryKind::Preference,
            DatePrecision::Day,
            Some("2021-02-03T00:00:00Z"),
        ),
        ("unknown", MemoryKind::Episode, DatePrecision::Unknown, None),
    ] {
        let mut memory = item(id, kind);
        memory.date_precision = precision;
        memory.occurred_from_utc_us = start.map(|date| time(date).unwrap());
        f.store
            .remember(
                100,
                RememberInput {
                    item: Some(memory),
                    evidence: vec![
                        citation(id, "fixture-doc", ItemEvidenceRole::Primary),
                        citation(id, "fixture-doc", ItemEvidenceRole::Supporting),
                    ],
                    ..Default::default()
                },
            )
            .unwrap();
    }
    f.store
        .record_observation(
            100,
            observation(
                "stage-1",
                ObservationKind::StageNarrative,
                &[("anchor", "fixture-doc")],
            ),
        )
        .unwrap();
    let default = f
        .store
        .memoir_timeline(100, Known::Latest, &MemoirFilter::default())
        .unwrap();
    assert_eq!(
        default
            .buckets
            .iter()
            .map(|b| (b.precision, b.date.as_deref()))
            .collect::<Vec<_>>(),
        [
            (MemoirPrecision::Year, Some("2021")),
            (MemoirPrecision::Month, Some("2021-02")),
            (MemoirPrecision::Day, Some("2021-02-03")),
            (MemoirPrecision::Undated, None),
        ]
    );
    let json = serde_json::to_value(&default).unwrap();
    assert_eq!(json["buckets"][0]["entries"][0]["date_precision"], "year");
    assert_eq!(json["buckets"][0]["entries"][0]["source_family_count"], 1);
    assert_eq!(
        json["buckets"][0]["entries"][0]["item_evidence"][0]["anchor_id"],
        "fixture-doc"
    );
    assert_eq!(
        json["buckets"][3]["entries"][0]["occurred_from_utc_us"],
        Value::Null
    );
    assert_eq!(json["buckets"][3]["entries"][1]["is_observation"], true);
    assert_eq!(
        json["buckets"][3]["entries"][1]["observation"]["kind"],
        "stage_narrative"
    );
    let result = f
        .store
        .memoir_timeline(
            100,
            Known::Latest,
            &MemoirFilter {
                limit: 1,
                offset: 1,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(result.has_more);
    assert_eq!(result.buckets[0].date.as_deref(), Some("2021-02"));
    let listed = success(command(&[
        "memoir",
        "--db",
        path(&f.db),
        "--scope",
        "fixture-scope",
        "--subject",
        "fixture-topic",
        "--from",
        "2021-02-01",
        "--to",
        "2021-02-03",
    ]));
    assert_eq!(listed["buckets"].as_array().unwrap().len(), 2);
}

#[test]
fn blob_backed_commitments_match_keywords_before_pagination() {
    let f = Fixture::new();
    let source = erasable_source(&f, "Synthetic payload with ÉCLAT keyword");
    for (id, digest) in [
        ("blob", Some(source.blob_sha256.clone())),
        ("unmatched", None),
    ] {
        let mut commitment_item = item(id, MemoryKind::Commitment);
        if digest.is_some() {
            commitment_item.body_text = None;
        }
        commitment_item.body_blob_sha256 = digest;
        f.store
            .remember(
                100,
                RememberInput {
                    item: Some(commitment_item),
                    commitment: Some(Commitment {
                        body_blob_sha256: None,
                        item_id: id.into(),
                        promisor_entity_id: "fixture-a".into(),
                        promisee_entity_id: "fixture-b".into(),
                        matter_key: "fixture-topic".into(),
                        condition_text: None,
                        due_utc_us: None,
                        fulfillment_status: FulfillmentStatus::Proposed,
                        status_anchor_id: None,
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    for query in ["payload", "éclat"] {
        let filter = CommitmentFilter {
            query: Some(query.into()),
            limit: 1,
            ..Default::default()
        };
        let listed = f
            .store
            .list_commitments(100, Known::Latest, &filter)
            .unwrap();
        assert_eq!(listed.commitments[0].commitment.item_id, "blob");
        assert!(!listed.has_more);
        let context = f
            .store
            .get_context(
                100,
                Known::Latest,
                &ContextQuery {
                    query: Some(query.into()),
                    limit: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(context.commitments[0].commitment.item_id, "blob");
    }
    f.store
        .hard_forget(200, forget("source_revision", &source.revision_id))
        .unwrap();
    assert!(
        f.store
            .list_commitments(
                100,
                Known::Latest,
                &CommitmentFilter {
                    query: Some("keyword".into()),
                    ..Default::default()
                }
            )
            .unwrap()
            .commitments
            .is_empty()
    );
    f.store.verify_store().unwrap();
}

#[test]
fn workbench_p3_endpoints_are_pinned_local_and_respect_hard_forget() {
    let f = Fixture::new();
    f.text("fixture-doc", "Synthetic quote");
    put_case(&f, Some("fixture-doc"));
    f.store
        .remember(100, skill("skill-1", 1, "case-1", None))
        .unwrap();
    let file = f._temp.path("observe.json");
    fs::write(
        &file,
        canonical(&observation(
            "obs-1",
            ObservationKind::StageNarrative,
            &[("memory_item", "case-1")],
        ))
        .unwrap(),
    )
    .unwrap();
    let receipt = success(command(&[
        "observe",
        "--db",
        path(&f.db),
        "--file",
        path(&file),
    ]));
    let seq = receipt["tx_seq"].as_u64().unwrap();
    let listed = success(command(&[
        "observations",
        "--db",
        path(&f.db),
        "--target",
        "fixture-topic",
        "--kind",
        "stage_narrative",
        "--status",
        "active",
    ]));
    assert_eq!(listed["observations"][0]["observation_id"], "obs-1");
    let listed = success(command(&[
        "skills",
        "--db",
        path(&f.db),
        "--record-kind",
        "skill",
        "--query",
        "synthetic",
    ]));
    assert_eq!(listed["skills"][0]["item_id"], "skill-1");
    let mut process = Process(
        cli()
            .args(["web", "--db", path(&f.db), "--bind", "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut startup = String::new();
    BufReader::new(process.0.stderr.take().unwrap())
        .read_line(&mut startup)
        .unwrap();
    let origin = startup.trim().strip_prefix("Web review ").unwrap();
    let host = origin.strip_prefix("http://").unwrap();
    for asset in ["/", "/review.js", "/review.css"] {
        let raw = http(host, host, asset, None, None);
        let (_, body) = raw.split_once("\r\n\r\n").unwrap();
        assert!(
            !body.contains("innerHTML") && !body.contains("https://") && !body.contains("http://")
        );
        if asset == "/" {
            assert!(
                body.contains("Memoir &amp; Observations")
                    && body.contains("Cases &amp; Skills")
                    && body.contains("Non-Authoritative")
            );
        }
    }
    let read = |route: &str, body: Value| -> Value {
        let raw = http(
            host,
            host,
            &format!("/api/workbench/{route}"),
            Some(&body),
            Some(origin),
        );
        let (headers, body) = raw.split_once("\r\n\r\n").unwrap();
        assert!(headers.to_ascii_lowercase().contains("content-security-policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"));
        strict_json(body.as_bytes()).unwrap()
    };
    let overview = read("overview", json!({"known_seq":seq}));
    assert_eq!(overview["counts"]["skills_total"], 1);
    assert_eq!(overview["counts"]["cases_total"], 1);
    assert_eq!(overview["counts"]["active_observations"], 1);
    assert_eq!(
        overview["recent_observations"][0]["observation_id"],
        "obs-1"
    );
    assert_eq!(
        read("observations", json!({"known_seq":seq-1}))["observations"],
        json!([])
    );
    assert_eq!(
        read(
            "observation",
            json!({"observation_id":"obs-1","known_seq":seq,"valid_at_utc_us":100})
        )["derivation_inputs"][0]["input_id"],
        "case-1"
    );
    assert_eq!(
        read("memoir", json!({"known_seq":seq}))["buckets"][0]["entries"][0]["is_observation"],
        true
    );
    assert_eq!(
        read("skills", json!({"known_seq":seq,"record_kind":"skill"}))["skills"][0]["case_skill"]["source_case_ids"],
        json!(["case-1"])
    );
    for route in ["observations", "observation", "skills", "memoir"] {
        let url = format!("/api/workbench/{route}");
        let args = if route == "observation" {
            json!({"observation_id":"obs-1"})
        } else {
            json!({})
        };
        assert!(
            http(host, "other.invalid", &url, Some(&args), Some(origin)).contains("403 Forbidden")
        );
        assert!(http(host, host, &url, Some(&args), None).contains("403 Forbidden"));
        assert!(
            http(host, host, &url, Some(&args), Some("http://other.invalid"))
                .contains("403 Forbidden")
        );
        assert!(http(host, host, &url, None, Some(origin)).contains("404 Not Found"));
        let mut raw = TcpStream::connect(host).unwrap();
        raw.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        write!(raw,"POST {url} HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
        let mut denied = String::new();
        raw.read_to_string(&mut denied).unwrap();
        assert!(denied.contains("403 Forbidden"));
        let mut bad_point = args.clone();
        bad_point["known_seq"] = json!(seq + 1);
        assert_eq!(read(route, bad_point)["code"], "INVALID_SNAPSHOT");
        let mut bad_point = args;
        bad_point["known_seq"] = Value::Null;
        assert_eq!(read(route, bad_point)["code"], "INVALID_RECORD");
    }
    success(command(&[
        "reject-observation",
        "--db",
        path(&f.db),
        "--observation-id",
        "obs-1",
        "--reason",
        "Synthetic rejection",
        "--authority",
        "fixture-owner",
    ]));
    assert_eq!(
        read("observation", json!({"observation_id":"obs-1"}))["observation"]["status"],
        "retracted"
    );
    assert_eq!(
        read(
            "observation",
            json!({"observation_id":"obs-1","known_seq":seq})
        )["observation"]["status"],
        "active"
    );
    f.store
        .hard_forget(200, forget("memory_item", "case-1"))
        .unwrap();
    assert_eq!(
        read(
            "observation",
            json!({"observation_id":"obs-1","known_seq":seq})
        )["code"],
        "FORGOTTEN"
    );
    for (route, key) in [
        ("observations", "observations"),
        ("skills", "skills"),
        ("memoir", "buckets"),
    ] {
        assert_eq!(read(route, json!({"known_seq":seq}))[key], json!([]));
    }
    f.store.verify_store().unwrap();
}

#[test]
fn existing_v5_store_adopts_optional_indexes_without_changing_its_schema_digest() {
    let f = Fixture::new();
    f.text("fixture-doc", "Synthetic upgrade fixture");
    put_case(&f, Some("fixture-doc"));
    let conn = Connection::open(&f.db).unwrap();
    let digest = || {
        conn.query_row("SELECT digest FROM store_schema_digest", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
    };
    let before = digest();
    conn.execute_batch("DROP INDEX p3_observations_kind; DROP INDEX p3_observations_scope; DROP INDEX p3_observations_recent").unwrap();
    f.store.verify_store().unwrap();
    f.store
        .record_observation(
            100,
            observation(
                "obs-1",
                ObservationKind::Pattern,
                &[("anchor", "fixture-doc")],
            ),
        )
        .unwrap();
    assert_eq!(before, digest());
    assert_eq!(f.store.schema_version().unwrap(), 5);
    f.store.verify_store().unwrap();
    conn.execute(
        "UPDATE observations SET summary='Synthetic tampering' WHERE observation_id='obs-1'",
        [],
    )
    .unwrap();
    assert!(f.store.verify_store().is_err());
}

fn serve_mcp_read_only(f: &Fixture, profile: &str, calls: &[Value]) -> Vec<Value> {
    let mut process = cli()
        .args([
            "serve",
            "--stdio",
            "--profile",
            profile,
            "--read-only",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}})
    )
    .unwrap();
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
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| strict_json(line.as_bytes()).unwrap())
        .collect()
}

#[test]
fn read_only_store_mcp_and_web_block_all_mutations_while_preserving_reads() {
    let f = Fixture::new();
    f.text("fixture-doc", "Synthetic read-only fixture");
    f.store
        .remember(
            10,
            RememberInput {
                item: Some(item("fact-1", MemoryKind::Fact)),
                ..Default::default()
            },
        )
        .unwrap();
    let seq = f.snap(100).view().known_seq;
    let ro = Store::open_read_only(&f.db).unwrap();
    assert!(ro.is_read_only());
    assert_eq!(
        ro.remember(
            20,
            RememberInput {
                item: Some(item("fact-2", MemoryKind::Fact)),
                ..Default::default()
            }
        )
        .unwrap_err()
        .code,
        "READ_ONLY"
    );
    assert_eq!(
        ro.record_observation(
            20,
            observation(
                "obs-ro",
                ObservationKind::Pattern,
                &[("anchor", "fixture-doc")]
            )
        )
        .unwrap_err()
        .code,
        "READ_ONLY"
    );
    assert_eq!(
        ro.get_context(100, Known::Latest, &ContextQuery::default())
            .unwrap()
            .facts_and_preferences
            .len(),
        1
    );

    let agent = serve_mcp_read_only(
        &f,
        "agent",
        &[
            json!({"name":"get_context","arguments":{}}),
            json!({"name":"remember","arguments":{"item":item("blocked",MemoryKind::Fact)}}),
            json!({"name":"boatmem_remember","arguments":{"item":item("blocked",MemoryKind::Fact)}}),
            json!({"name":"verimem_remember","arguments":{"item":item("blocked",MemoryKind::Fact)}}),
            json!({"name":"reject_observation","arguments":rejection("obs-1")}),
            json!({"name":"submit_candidate","arguments":{}}),
        ],
    );
    assert_eq!(
        tool_names(&agent[1]),
        [
            "get_context",
            "search",
            "get_memory",
            "get_evidence",
            "get_state",
            "compile_topic",
            "read_window",
            "list_sessions",
            "compile_evidence_packet"
        ]
    );
    assert_eq!(
        tool_content(&agent[2])["facts_and_preferences"][0]["item_id"],
        "fact-1"
    );
    for blocked in &agent[3..8] {
        assert_eq!(tool_content(blocked)["code"], "READ_ONLY");
    }

    let default_profile = serve_mcp_read_only(
        &f,
        "legacy",
        &[json!({"name":"submit_candidate","arguments":{}})],
    );
    assert_eq!(
        tool_names(&default_profile[1]),
        ["search", "get_evidence", "get_state", "compile_topic"]
    );
    assert_eq!(tool_content(&default_profile[2])["code"], "READ_ONLY");

    let worker = serve_mcp_read_only(
        &f,
        "reflection-worker",
        &[
            json!({"name":"record_observation","arguments":observation("obs-blocked", ObservationKind::Pattern, &[("anchor", "fixture-doc")])}),
        ],
    );
    assert_eq!(
        tool_names(&worker[1]),
        ["get_context", "search", "get_memory", "get_evidence"]
    );
    assert_eq!(tool_content(&worker[2])["code"], "READ_ONLY");

    let mut process = Process(
        cli()
            .args([
                "web",
                "--db",
                path(&f.db),
                "--bind",
                "127.0.0.1:0",
                "--read-only",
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
    let host = origin.strip_prefix("http://").unwrap();
    let overview_raw = http(
        host,
        host,
        "/api/workbench/overview",
        Some(&json!({})),
        Some(origin),
    );
    assert!(overview_raw.starts_with("HTTP/1.1 200"));
    for mutation_route in [
        "/api/review",
        "/api/review/snooze",
        "/api/workbench/retract",
    ] {
        let raw = http(host, host, mutation_route, Some(&json!({})), Some(origin));
        assert!(raw.starts_with("HTTP/1.1 403"));
        let (_, body) = raw.split_once("\r\n\r\n").unwrap();
        assert_eq!(
            strict_json::<Value>(body.as_bytes()).unwrap()["code"],
            "READ_ONLY"
        );
    }
    assert_eq!(f.snap(100).view().known_seq, seq);
    f.store.verify_store().unwrap();
}

#[test]
fn forged_observation_rejection_signature_is_rejected_and_cannot_bypass_rejection() {
    let f = Fixture::new();
    f.text("fixture-doc", "Synthetic signature guard fixture");
    let input = observation(
        "obs-orig",
        ObservationKind::Pattern,
        &[("anchor", "fixture-doc")],
    );
    f.store.record_observation(10, input.clone()).unwrap();
    f.store
        .reject_observation(20, rejection("obs-orig"))
        .unwrap();

    let mut forged = input.clone();
    forged.observation.observation_id = "obs-forged".into();
    forged.observation.rejection_signature = sha256(b"forged-random-signature");
    assert_eq!(
        f.store.record_observation(30, forged).unwrap_err().code,
        "INVALID_RECORD"
    );

    let mut direct_obs = input.observation.clone();
    direct_obs.observation_id = "obs-direct-forged".into();
    direct_obs.rejection_signature = sha256(b"another-forged-signature");
    let seq = f.snap(100).ledger().anchors["fixture-doc"].seq;
    assert_eq!(
        f.store
            .append(
                40,
                vec![
                    Row::Observation(direct_obs.clone()),
                    Row::DerivationInput(DerivationInput {
                        derived_kind: "observation".into(),
                        derived_id: "obs-direct-forged".into(),
                        input_kind: "anchor".into(),
                        input_id: "fixture-doc".into(),
                        input_seq: seq,
                    }),
                ],
                &BTreeMap::new(),
            )
            .unwrap_err()
            .code,
        "INVALID_RECORD"
    );
    // Missing input takes precedence over forged/rejected signature on both record_observation and append.
    assert_eq!(
        f.store
            .append(
                41,
                vec![
                    Row::Observation(direct_obs),
                    Row::DerivationInput(DerivationInput {
                        derived_kind: "observation".into(),
                        derived_id: "obs-direct-forged".into(),
                        input_kind: "anchor".into(),
                        input_id: "missing-anchor".into(),
                        input_seq: seq,
                    }),
                ],
                &BTreeMap::new(),
            )
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );
    f.store.verify_store().unwrap();
}

#[test]
fn coverage_deduplicates_to_latest_per_scope_in_context_and_overview() {
    let f = Fixture::new();
    let seq1 = f
        .append(vec![
            Row::Coverage(CoverageRecord {
                coverage_id: "cov-a-1".into(),
                topic_key: "global-waterline".into(),
                source_scope: "src-a".into(),
                expected_from_utc_us: 10,
                expected_to_utc_us: 20,
                covered_through_utc_us: Some(15),
                status: CoverageStatus::Partial,
                receipt: json!({}),
            }),
            Row::Coverage(CoverageRecord {
                coverage_id: "cov-b-1".into(),
                topic_key: "global-waterline".into(),
                source_scope: "src-b".into(),
                expected_from_utc_us: 10,
                expected_to_utc_us: 20,
                covered_through_utc_us: Some(20),
                status: CoverageStatus::Complete,
                receipt: json!({}),
            }),
        ])
        .tx_seq;
    f.append(vec![Row::Coverage(CoverageRecord {
        coverage_id: "cov-a-2".into(),
        topic_key: "global-waterline".into(),
        source_scope: "src-a".into(),
        expected_from_utc_us: 20,
        expected_to_utc_us: 30,
        covered_through_utc_us: Some(30),
        status: CoverageStatus::Complete,
        receipt: json!({}),
    })]);
    let seq3 = f
        .append(vec![Row::Coverage(CoverageRecord {
            coverage_id: "cov-a-3".into(),
            topic_key: "global-waterline".into(),
            source_scope: "src-a".into(),
            expected_from_utc_us: 30,
            expected_to_utc_us: 40,
            covered_through_utc_us: None,
            status: CoverageStatus::Missing,
            receipt: json!({}),
        })])
        .tx_seq;

    let ctx_latest = f
        .store
        .get_context(100, Known::Seq(seq3), &ContextQuery::default())
        .unwrap();
    assert_eq!(ctx_latest.coverage_gaps.len(), 2);
    let src_a = ctx_latest
        .coverage_gaps
        .iter()
        .find(|c| c.source_scope == "src-a")
        .unwrap();
    assert_eq!(src_a.coverage_id, "cov-a-3");
    assert_eq!(src_a.status, CoverageStatus::Missing);

    let overview = f.store.workbench_overview(100, Known::Seq(seq3)).unwrap();
    assert_eq!(overview.coverage.len(), 2);
    assert_eq!(overview.counts.coverage_complete, 1);
    assert_eq!(overview.counts.coverage_partial, 0);
    assert_eq!(overview.counts.coverage_missing, 1);

    // Overlapping earlier-end window [25, 35) written later must not displace [30, 40) (highest expected_to_utc_us wins).
    let seq4 = f
        .append(vec![Row::Coverage(CoverageRecord {
            coverage_id: "cov-a-overlap".into(),
            topic_key: "global-waterline".into(),
            source_scope: "src-a".into(),
            expected_from_utc_us: 25,
            expected_to_utc_us: 35,
            covered_through_utc_us: Some(35),
            status: CoverageStatus::Complete,
            receipt: json!({}),
        })])
        .tx_seq;
    let ctx_overlap = f
        .store
        .get_context(100, Known::Seq(seq4), &ContextQuery::default())
        .unwrap();
    assert_eq!(
        ctx_overlap
            .coverage_gaps
            .iter()
            .find(|c| c.source_scope == "src-a")
            .unwrap()
            .coverage_id,
        "cov-a-3"
    );

    // Bitemporal as_of at seq1 still returns cov-a-1 as Partial.
    let overview_old = f.store.workbench_overview(100, Known::Seq(seq1)).unwrap();
    assert_eq!(overview_old.counts.coverage_complete, 1);
    assert_eq!(overview_old.counts.coverage_partial, 1);
    assert_eq!(overview_old.counts.coverage_missing, 0);
}

#[test]
fn cjk_and_mixed_case_queries_filter_memories_and_observations() {
    let f = Fixture::new();
    f.text("fixture-doc", "Synthetic CJK evidence");
    let mut mem = item("cjk-mem", MemoryKind::Fact);
    mem.title = "合成测试SKU指标核验 \u{212A}猫 \u{0130}标".into();
    mem.body_text = Some("合成条目包含混合大小写 SampleNote 与星云组件".into());
    f.store
        .remember(
            10,
            RememberInput {
                item: Some(mem),
                ..Default::default()
            },
        )
        .unwrap();
    let mut obs = observation(
        "cjk-obs",
        ObservationKind::Pattern,
        &[("anchor", "fixture-doc")],
    );
    obs.observation.summary = "合成跨专题轨道调度复盘模式 \u{212A}猫".into();
    obs.observation.counterexamples = vec![
        "quote A\"B slash A\\B".into(),
        "line1\nline2".into(),
        "ctrl X\u{0001}Y".into(),
    ];
    f.store.record_observation(15, obs).unwrap();

    for needle in ["测试sku", "星云组件", "samplenote", "k猫", "i\u{0307}标"] {
        let listed = f
            .store
            .list_memories(
                100,
                Known::Latest,
                &MemoryFilter {
                    query: Some(needle.into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(listed.memories.len(), 1, "failed needle={needle:?}");
        assert_eq!(listed.memories[0].item_id, "cjk-mem");
    }
    for needle in [
        "轨道调度",
        "k猫",
        "A\"B",
        "A\\B",
        "line1\nline2",
        "X\u{0001}Y",
    ] {
        let obs_hits = f
            .store
            .list_observations(
                100,
                Known::Latest,
                &ObservationFilter {
                    query: Some(needle.into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            obs_hits.observations.len(),
            1,
            "failed obs needle={needle:?}"
        );
        assert_eq!(
            obs_hits.observations[0].observation.observation_id,
            "cjk-obs"
        );
    }
}

#[test]
fn index_sync_refuses_to_downgrade_a_newer_projection() {
    let f = Fixture::new();
    f.text("doc-1", "Synthetic first revision");
    let seq1 = f.snap(100).view().known_seq;
    f.text("doc-2", "Synthetic second revision");

    // Sync to latest (seq2).
    let report = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            boatmem_search::sync_reader(r, &f.index, None, false)
        })
        .unwrap();
    assert_eq!(report.status, "rebuilt");

    // A stale snapshot pinned to seq1 must not silently downgrade search.db on incremental, full sync, or rebuild.
    for full in [false, true] {
        let err = f
            .store
            .with_search_snapshot(100, Known::Seq(seq1), |r| {
                boatmem_search::sync_reader(r, &f.index, None, full)
            })
            .unwrap_err();
        assert_eq!(err.code, "STALE_SNAPSHOT");
    }
    let err = f
        .store
        .with_search_snapshot(100, Known::Seq(seq1), |r| {
            boatmem_search::rebuild_reader(r, &f.index, None)
        })
        .unwrap_err();
    assert_eq!(err.code, "STALE_SNAPSHOT");

    // Full sync at the same (or newer) head still succeeds.
    let full_ok = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            boatmem_search::sync_reader(r, &f.index, None, true)
        })
        .unwrap();
    assert_eq!(full_ok.status, "rebuilt");

    // Legacy v3 index schema (missing unitizer_fingerprint/analyzer_fingerprint) still refuses downgrade.
    let store_id = f.snap(100).view().store_id.clone();
    let v3_index = f._temp.path("legacy-v3-search.db");
    {
        let conn = rusqlite::Connection::open(&v3_index).unwrap();
        conn.execute_batch(
            "CREATE TABLE metadata(store_id TEXT NOT NULL,index_schema INTEGER NOT NULL,tokenizer_fingerprint TEXT NOT NULL,built_through_seq INTEGER NOT NULL,prefix_root TEXT NOT NULL);
             CREATE TABLE documents(doc_id INTEGER PRIMARY KEY);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO metadata VALUES (?1, 3, 'v3-tok', ?2, '00')",
            rusqlite::params![store_id, seq1 + 5],
        )
        .unwrap();
    }
    for full in [false, true] {
        let err = f
            .store
            .with_search_snapshot(100, Known::Seq(seq1), |r| {
                boatmem_search::sync_reader(r, &v3_index, None, full)
            })
            .unwrap_err();
        assert_eq!(err.code, "STALE_SNAPSHOT");
    }
    let err = f
        .store
        .with_search_snapshot(100, Known::Seq(seq1), |r| {
            boatmem_search::rebuild_reader(r, &v3_index, None)
        })
        .unwrap_err();
    assert_eq!(err.code, "STALE_SNAPSHOT");
}

#[test]
fn historical_observations_wait_for_complete_evidence_and_report_the_creation_seq() {
    let f = Fixture::new();
    let mut dated = item("dated", MemoryKind::Episode);
    dated.date_precision = DatePrecision::Microsecond;
    dated.occurred_from_utc_us = Some(80);
    dated.occurred_to_utc_us = Some(120);
    f.store
        .remember(
            5,
            RememberInput {
                item: Some(dated),
                ..Default::default()
            },
        )
        .unwrap();
    let record = |id, end, wall| {
        let mut input = observation(
            id,
            ObservationKind::StageNarrative,
            &[("memory_item", "dated")],
        );
        input.observation.span_to_utc_us = end;
        f.store.record_observation(wall, input).unwrap().tx_seq
    };
    let closed = record("closed", Some(120), 10);
    let open = record("open", None, 20);
    f.text("undated-source", "Synthetic undated evidence");
    let mut undated = observation(
        "undated",
        ObservationKind::Pattern,
        &[("anchor", "undated-source")],
    );
    undated.observation.span_from_utc_us = None;
    undated.observation.span_to_utc_us = None;
    let recorded = f.store.record_observation(150, undated).unwrap().tx_seq;
    let list = |d, k| {
        f.store
            .list_observations(d, k, &ObservationFilter::default())
            .unwrap()
            .observations
    };
    assert!(list(119, Known::Latest).is_empty());
    assert!(list(120, Known::Seq(closed - 1)).is_empty());
    let cards = list(120, Known::Latest);
    assert_eq!(
        cards
            .iter()
            .map(|c| (c.observation.observation_id.as_str(), c.created_seq))
            .collect::<Vec<_>>(),
        [("open", open), ("closed", closed)]
    );
    assert_eq!(list(150, Known::Latest)[0].created_seq, recorded);
    for id in ["open", "closed"] {
        assert_eq!(
            f.store
                .get_observation(119, Known::Latest, id)
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        f.store.get_observation(121, Known::Latest, id).unwrap();
    }
    assert!(
        f.store
            .memoir_timeline(119, Known::Latest, &MemoirFilter::default())
            .unwrap()
            .buckets
            .iter()
            .flat_map(|bucket| &bucket.entries)
            .all(|entry| !entry.is_observation)
    );
}

#[test]
fn mcp_initialize_guides_each_profile_and_writes_erasable_text_by_default() {
    let f = Fixture::new();
    let mut memory = item("mcp-fact", MemoryKind::Fact);
    memory.title = "synthetic-private-title".into();
    let mut input = observation(
        "mcp-pattern",
        ObservationKind::Pattern,
        &[("memory_item", "mcp-fact")],
    );
    input.observation.summary = "synthetic-private-summary".into();
    let legacy = p2::serve_mcp(&f, "legacy", &[]);
    let agent = p2::serve_mcp(
        &f,
        "agent",
        &[json!({"name":"remember","arguments":{"item":memory}})],
    );
    let worker = p2::serve_mcp(
        &f,
        "reflection-worker",
        &[json!({"name":"record_observation","arguments":input})],
    );
    for (reply, first_tool) in [
        (&legacy, "search"),
        (&agent, "get_context"),
        (&worker, "get_context"),
    ] {
        let instructions = reply[0]["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains(first_tool));
        for concept in [
            "original",
            "event time",
            "deduplicate",
            "relative dates",
            "natural language",
            "targeted lookup",
            "decline",
        ] {
            assert!(instructions.contains(concept), "{concept}");
        }
    }
    assert!(
        !legacy[0]["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("get_context")
    );
    for (reply, secret) in [
        (&agent, "synthetic-private-title"),
        (&worker, "synthetic-private-summary"),
    ] {
        let seq = tool_content(&reply[2])["tx_seq"].as_u64().unwrap();
        let conn = Connection::open(&f.db).unwrap();
        let raw: Vec<u8> = conn
            .query_row(
                "SELECT rows_json FROM transactions WHERE tx_seq=?",
                [seq],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!String::from_utf8(raw).unwrap().contains(secret));
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM erasable_payloads WHERE created_seq=?",
                [seq],
                |r| r.get::<_, usize>(0)
            )
            .unwrap(),
            1
        );
    }
    assert_eq!(
        f.store
            .get_observation(120, Known::Latest, "mcp-pattern")
            .unwrap()
            .observation
            .summary,
        "synthetic-private-summary"
    );
    let receipt = f
        .store
        .hard_forget(200, forget("memory_item", "mcp-fact"))
        .unwrap();
    assert_eq!(receipt.destroyed_key_ids.len(), 2);
}
