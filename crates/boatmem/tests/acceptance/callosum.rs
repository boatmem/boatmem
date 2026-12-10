use super::*;
use boatmem_store::{
    CortexQuery, CortexSummarizer, EpisodeTurn, FirstSentence, RejectObservationInput,
};
use phase1a::{occurrence, rule, sync};

fn turn(f: &Fixture, id: &str, text: &str, at: i64, topic: &str) -> u64 {
    f.text(id, text);
    let mut o = occurrence(id, id, text);
    o.observed_utc_us = Some(at);
    o.topics = if topic.is_empty() {
        vec![]
    } else {
        vec![topic.into()]
    };
    f.store.import_records(100, vec![o]).unwrap()
}
fn attributed_turn(f: &Fixture, id: &str, text: &str, speaker: &str, source_kind: &str) {
    f.text(id, text);
    let mut o = occurrence(id, id, text);
    o.speaker = Some(speaker.into());
    o.source_kind = source_kind.into();
    f.store.import_records(100, vec![o]).unwrap();
}
fn bind(f: &Fixture, entity: &str, ids: &[&str], role: EntityRole) -> u64 {
    let mut rows = vec![Row::EntityRef(EntityRef {
        entity_id: entity.into(),
        kind: EntityKind::Other,
    })];
    rows.extend(ids.iter().map(|id| {
        Row::OccurrenceEntity(OccurrenceEntity {
            binding_id: format!("{entity}/{id}"),
            occurrence_id: (*id).into(),
            entity_id: entity.into(),
            role,
            identity_grade: IdentityGrade::Confirmed,
            span_anchor_id: (*id).into(),
            basis_anchor_ids: vec![],
            effective_from_utc_us: 0,
        })
    }));
    f.append(rows).tx_seq
}
fn packet(f: &Fixture, side: Option<&Path>, k: Known, q: Value) -> Value {
    let q = serde_json::from_value(q).unwrap();
    json!(
        f.store
            .compile_evidence_with_cortex(i64::MAX, k, &f.index, &q, None, side, None)
            .unwrap()
    )
}
fn field<'a>(list: &'a Value, key: &str) -> Vec<&'a str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|v| v[key].as_str().unwrap())
        .collect()
}

#[test]
fn first_sentence_strips_only_standalone_headers_and_backfills_content() {
    let chinese = "字".repeat(190);
    let texts = [
        "\n [USER]\n\t",
        "user_123:\n",
        "\n 张三：\n温度：正常。再见。",
        "[ASSISTANT]\nTime: 14:30.",
        " \n",
        &chinese,
        "assistant:\nlast.",
    ];
    let turns = texts
        .iter()
        .enumerate()
        .map(|(i, t)| EpisodeTurn {
            occurrence_id: i.to_string(),
            speaker: Some("张三".into()),
            text: t.to_string(),
            observed_utc_us: None,
        })
        .collect::<Vec<_>>();
    assert_eq!(FirstSentence.model_version(), "salient-span/v3");
    let out = FirstSentence.summarize_episode(&turns).unwrap();
    assert_eq!(
        out.highlights,
        vec![
            ("2".into(), "温度：正常。".into()),
            ("3".into(), "Time: 14:30.".into()),
            ("5".into(), "字".repeat(160)),
            ("6".into(), "last.".into())
        ]
    );
    assert!(
        FirstSentence
            .summarize_episode(&turns[..2])
            .unwrap()
            .highlights
            .is_empty()
    );
}
#[test]
fn chronological_coordinates_use_visible_session_topic_and_speaker_bindings() {
    let f = Fixture::new();
    turn(&f, "z", "needle early", 1, "");
    turn(&f, "a", "needle middle", 2, "");
    turn(&f, "b", "needle late", 3, "");
    let before = bind(&f, "session:first", &["z", "b"], EntityRole::Mentioned);
    bind(&f, "session:second", &["a"], EntityRole::Mentioned);
    bind(&f, "topic:orbital", &["z", "a", "b"], EntityRole::Mentioned);
    bind(&f, "narrator", &["z", "b"], EntityRole::Speaker);
    let window = |k| {
        json!(
            f.store
                .read_window(
                    10,
                    k,
                    &serde_json::from_value(json!({"occurrence_id":"z","after_turns":1})).unwrap()
                )
                .unwrap()
        )
    };
    assert_eq!(
        field(&window(Known::Seq(before))["turns"], "occurrence_id"),
        ["z", "b"]
    );
    let sessions = json!(
        f.store
            .list_sessions(10, Known::Latest, &Default::default())
            .unwrap()
    );
    assert_eq!(field(&sessions["sessions"], "revision_id"), ["z", "a", "b"]);
    sync(&f, Known::Latest);
    let p = packet(&f, None, Known::Latest, json!({"query":"needle"}));
    assert_eq!(
        field(&p["verbatim_evidence"], "occurrence_id"),
        ["z", "a", "b"]
    );
    let side = f._temp.path("tree.db");
    f.store.cortex_sync(&side).unwrap();
    let t = f
        .store
        .cortex_tree(
            &side,
            10,
            Known::Latest,
            &CortexQuery {
                level: Some("episode_leaf".into()),
                topic: Some("orbital".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(t["nodes"].as_array().unwrap().len(), 2);
    assert!(t["nodes"].to_string().contains("narrator"));
    f.store
        .hard_forget(130, rule("hard_forget", "occurrence", "b"))
        .unwrap();
    assert_eq!(
        field(&window(Known::Seq(before))["turns"], "occurrence_id"),
        ["z"]
    );
    f.store.cortex_sync(&side).unwrap();
    f.store.cortex_verify(&side).unwrap();
}
#[test]
fn deep_pointers_recover_three_periods_and_tail_with_verified_authority() {
    let f = Fixture::new();
    let side = f._temp.path("side.db");
    for (i, id) in ["early", "q1", "mid", "q3", "late"].iter().enumerate() {
        turn(
            &f,
            id,
            &format!("synthetic entry {i}"),
            i as i64 * 40 * 86_400_000_000,
            "solstice",
        );
    }
    f.store.cortex_sync(&side).unwrap();
    turn(
        &f,
        "tail",
        "fresh unindexed report",
        200 * 86_400_000_000,
        "solstice",
    );
    sync(&f, Known::Latest);
    let deep = packet(
        &f,
        Some(&side),
        Known::Latest,
        json!({"query":"solstice","mode":"deep","limit":1,"window_turns":0,"require_evidence":true}),
    );
    let ids = field(&deep["verbatim_evidence"], "occurrence_id");
    for id in ["early", "mid", "late", "tail"] {
        assert!(ids.contains(&id), "{deep}");
    }
    for h in deep["hits"].as_array().unwrap() {
        assert_eq!(h["object_kind"], "record_occurrence");
        assert!(ids.contains(&h["object_id"].as_str().unwrap()));
    }
    let q = json!({"query":"synthetic entry","budget_bytes":1500,"mode":"fast","limit":1,"window_turns":0});
    let with = packet(&f, Some(&side), Known::Latest, q.clone());
    let without = packet(&f, None, Known::Latest, q);
    assert_eq!(with["verbatim_evidence"], without["verbatim_evidence"]);
    assert!(!with["verbatim_evidence"].as_array().unwrap().is_empty());
    assert!(serde_json::to_vec(&with).unwrap().len() <= 1500);
}
#[test]
fn sparse_edges_drive_frontier_and_verify_offline_at_both_watermarks() {
    let f = Fixture::new();
    let side = f._temp.path("graph.db");
    let before = turn(&f, "seed", "beacon", 10, "shared");
    turn(&f, "bridge", "valley", 20, "shared");
    turn(&f, "outcome", "ochre", 30, "other");
    bind(
        &f,
        "project:synthetic",
        &["seed", "bridge"],
        EntityRole::Mentioned,
    );
    bind(
        &f,
        "project:followup",
        &["bridge", "outcome"],
        EntityRole::Mentioned,
    );
    let prior = f.snap(100).view().known_seq;
    turn(
        &f,
        "other-session",
        "later standalone entry",
        110,
        "separate",
    );
    let root = f.store.cortex_sync(&side).unwrap()["tree_root_hash"].clone();
    sync(&f, Known::Latest);
    let sql = rusqlite::Connection::open(&side).unwrap();
    for relation in ["precedes", "same_event_candidate"] {
        assert_eq!(sql.query_row("SELECT count(*) FROM cortex_edges WHERE src_id='seed' AND dst_id='bridge' AND relation=?",[relation],|r|r.get::<_,usize>(0)).unwrap(),1);
    }
    let search = |d, k| {
        json!(
            f.store
                .search_associations_with_cortex(
                    d,
                    k,
                    &f.index,
                    Query {
                        query: "beacon",
                        limit: 10,
                        ..Default::default()
                    },
                    boatmem_search::QueryMode::Natural,
                    Default::default(),
                    None,
                    None,
                    Some(&side)
                )
                .unwrap()
        )
    };
    let found = search(100, Known::Latest);
    let bridge = found["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["object_id"] == "bridge")
        .unwrap();
    assert!(matches!(
        bridge["path"][0]["relation"].as_str(),
        Some("precedes" | "same_event_candidate")
    ));
    let earlier = search(100, Known::Seq(prior));
    let earlier_bridge = earlier["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["object_id"] == "bridge")
        .unwrap();
    assert_eq!(earlier_bridge["path"], bridge["path"]);
    assert!(!bridge["path"][0]["via_id"].is_null());
    assert!(!search(15, Known::Latest).to_string().contains("valley"));
    assert!(
        !search(100, Known::Seq(before))
            .to_string()
            .contains("valley")
    );
    let p = packet(
        &f,
        Some(&side),
        Known::Latest,
        json!({"query":"beacon","mode":"deep","require_evidence":true,"limit":1,"window_turns":0}),
    );
    assert!(field(&p["verbatim_evidence"], "occurrence_id").contains(&"bridge"));
    assert_eq!(
        f.store.cortex_verify(&side).unwrap()["tree_root_hash"],
        root
    );
    sql.execute("UPDATE cortex_edges SET weight=0.125", [])
        .unwrap();
    assert!(f.store.cortex_verify(&side).is_err());
    let err = f
        .store
        .search_associations_with_cortex(
            100,
            Known::Latest,
            &f.index,
            Query {
                query: "beacon",
                limit: 10,
                ..Default::default()
            },
            boatmem_search::QueryMode::Natural,
            Default::default(),
            None,
            None,
            Some(&side),
        )
        .unwrap_err();
    assert!(err.message.contains("invalid edge commitment"));
    sql.execute("UPDATE cortex_meta SET schema_version=2", [])
        .unwrap();
    drop(sql);
    assert_eq!(f.store.cortex_sync(&side).unwrap()["tree_root_hash"], root);
    f.store
        .hard_forget(131, rule("hard_forget", "occurrence", "bridge"))
        .unwrap();
    assert!(!search(100, Known::Latest).to_string().contains("valley"));
    f.store.cortex_sync(&side).unwrap();
    f.store.cortex_verify(&side).unwrap();
}
#[test]
fn ambient_is_grounded_expires_calibrates_conflicts_and_remembers_concept_rejection() {
    let f = Fixture::new();
    attributed_turn(
        &f,
        "source",
        "Always label the axes.",
        "owner",
        "raw_record",
    );
    let mut instruction = p3::observation(
        "standing",
        ObservationKind::LongTermInstruction,
        &[("occurrence", "source")],
    );
    instruction.observation.metadata.epistemic_level = Some(ObservationLevel::Attributed);
    instruction.observation.summary = "Always label the axes.".into();
    f.store.record_observation(101, instruction).unwrap();
    let mut pref = p3::observation(
        "preference",
        ObservationKind::Preference,
        &[("occurrence", "source")],
    );
    pref.observation.metadata.trigger_context = Some("when drafting charts".into());
    pref.observation.metadata.concept_id = Some("chart-concept".into());
    pref.observation.metadata.alias_tags = vec!["chart-style".into()];
    pref.observation.target_key = "test-topic".into();
    let mut expired = pref.clone();
    expired.observation.observation_id = "expired".into();
    expired.observation.metadata.expires_utc_us = Some(120);
    f.store.record_observation(102, expired).unwrap();
    f.store.record_observation(103, pref.clone()).unwrap();
    sync(&f, Known::Latest);
    let q = json!({"query":"unmatched","ambient_budget_bytes":4000});
    let active = packet(&f, None, Known::Latest, q.clone());
    let ambient = &active["ambient_prefix"];
    assert_eq!(
        ambient["standing_instructions"][0]["source_locator"]["id"],
        "source"
    );
    assert_eq!(
        field(&ambient["soft_preferences"], "observation_id"),
        ["preference"]
    );
    assert_eq!(
        ambient["soft_preferences"][0]["trigger_context"],
        "when drafting charts"
    );
    assert!(serde_json::to_vec(ambient).unwrap().len() <= 4000);
    let head = f
        .append(vec![
            Row::MemoryItem(phase1a::memory("old", "old")),
            Row::MemoryItem(phase1a::memory("new", "new")),
            Row::MemoryEdge(MemoryEdge {
                edge_id: "challenge".into(),
                from_id: "new".into(),
                to_id: "old".into(),
                edge_kind: MemoryEdgeKind::EvolvesChallenges,
                scope: "synthetic".into(),
                valid_from_utc_us: Some(100),
                valid_to_utc_us: None,
                authority_grade: AuthorityGrade::Owner,
                basis_anchor_id: None,
                rationale: "competing account ".repeat(100),
            }),
        ])
        .tx_seq;
    assert_eq!(
        packet(&f, None, Known::Latest, q.clone())["ambient_prefix"]["soft_preferences"],
        json!([])
    );
    let tight = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"unmatched","budget_bytes":1100,"ambient_budget_bytes":1500,"limit":1}),
    );
    assert_eq!(tight["conflicts"], json!([]));
    assert_eq!(tight["ambient_prefix"]["soft_preferences"], json!([]));
    let filtered = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"unmatched","topic":"unrelated","budget_bytes":1024,"ambient_budget_bytes":2500,"limit":1}),
    );
    assert_eq!(filtered["conflicts"], json!([]));
    assert_eq!(filtered["ambient_prefix"]["soft_preferences"], json!([]));
    f.store
        .reject_observation(
            120,
            RejectObservationInput {
                observation_id: "preference".into(),
                fingerprint_sha256: None,
                concept_deny: Some("chart-style".into()),
                reason: "synthetic correction".into(),
                authority: "owner".into(),
            },
        )
        .unwrap();
    pref.observation.observation_id = "paraphrase".into();
    pref.observation.target_key = "new-subject".into();
    pref.observation.metadata.concept_id = Some("  Chart__  Style  ".into());
    pref.observation.metadata.alias_tags.clear();
    assert_eq!(
        f.store.record_observation(121, pref).unwrap_err().code,
        "REJECTED_OBSERVATION"
    );
    f.store.verify_store().unwrap();
    f.store
        .hard_forget(130, rule("hard_forget", "occurrence", "source"))
        .unwrap();
    let erased = packet(&f, None, Known::Seq(head), q);
    assert!(erased["ambient_prefix"].is_null());
    assert!(!erased.to_string().contains("label the axes"));
    f.store.verify_store().unwrap();
}

#[test]
fn query_aware_transitions_prefer_the_matching_destination_at_equal_degree() {
    let f = Fixture::new();
    turn(&f, "seed", "cobalt saffron", 10, "seed-topic");
    turn(&f, "a-unrelated", "linen", 20, "separate-a");
    turn(&f, "z-related", "saffron", 20, "separate-z");
    bind(
        &f,
        "project:paths",
        &["seed", "a-unrelated", "z-related"],
        EntityRole::Mentioned,
    );
    sync(&f, Known::Latest);
    let r = f
        .store
        .search_associations(
            100,
            Known::Latest,
            &f.index,
            Query {
                query: "cobalt saffron",
                require_all_terms: true,
                limit: 10,
                ..Default::default()
            },
            boatmem_search::QueryMode::Natural,
            Default::default(),
        )
        .unwrap();
    let related = r.hits.iter().find(|h| h.object_id == "z-related").unwrap();
    let other = r
        .hits
        .iter()
        .find(|h| h.object_id == "a-unrelated")
        .unwrap();
    assert_eq!((related.hop, other.hop), (1, 1));
    assert!(related.score > other.score);
}
#[test]
fn second_hop_starts_from_hydrated_cortex_only_evidence_and_avoids_anonymous_aliases() {
    struct Cue;
    impl CortexSummarizer for Cue {
        fn model_version(&self) -> &str {
            "synthetic-cue"
        }
        fn prompt_sha256(&self) -> String {
            sha256(b"synthetic selector")
        }
        fn highlight(&self, text: &str) -> Result<String> {
            Ok(if text.starts_with("origin") {
                "telescope"
            } else {
                "other"
            }
            .into())
        }
    }
    let f = Fixture::new();
    let side = f._temp.path("side.db");
    turn(&f, "start", "origin witness", 10, "one");
    turn(&f, "answer", "endpoint witness", 20, "two");
    turn(&f, "noise", "anonymous witness", 20, "three");
    bind(
        &f,
        "opaque-team",
        &["start", "answer"],
        EntityRole::Mentioned,
    );
    bind(
        &f,
        "opaque-person",
        &["start", "noise"],
        EntityRole::Mentioned,
    );
    f.append(vec![Row::EntityAlias(EntityAlias {
        alias_id: "alias".into(),
        entity_id: "opaque-person".into(),
        alias_text: "unknown participant".into(),
        scope: "synthetic".into(),
        identity_grade: IdentityGrade::Confirmed,
        basis_anchor_id: Some("noise".into()),
        effective_from_utc_us: 0,
        effective_to_utc_us: None,
    })]);
    f.store.cortex_sync_with(&side, &Cue).unwrap();
    sync(&f, Known::Latest);
    let q = json!({"query":"telescope","mode":"deep","limit":1,"window_turns":0,"require_evidence":true});
    assert_eq!(
        packet(&f, None, Known::Latest, q.clone())["verbatim_evidence"],
        json!([])
    );
    let p = packet(&f, Some(&side), Known::Latest, q);
    assert_eq!(
        field(&p["verbatim_evidence"], "occurrence_id"),
        ["start", "answer"]
    );
    assert!(!p.to_string().contains("anonymous witness"));
}
#[test]
fn native_l0_commitments_cold_tombstones_and_independent_budget_are_replayable() {
    let f = Fixture::new();
    let side = f._temp.path("l0.db");
    attributed_turn(&f, "note", "Use metric units.", "owner", "raw_record");
    let mut item = phase1a::memory("preference-card", "Metric display");
    item.kind = MemoryKind::Preference;
    f.append(vec![Row::MemoryItem(item)]);
    let mut obs = p3::observation(
        "instructions",
        ObservationKind::LongTermInstruction,
        &[("anchor", "note")],
    );
    obs.observation.summary = "Use metric units.".into();
    obs.observation.metadata.epistemic_level = Some(ObservationLevel::Attributed);
    f.store
        .record_observation_with_options(101, obs, false)
        .unwrap();
    sync(&f, Known::Latest);
    f.store.cortex_sync(&side).unwrap();
    f.store.cortex_verify(&side).unwrap();
    let db = rusqlite::Connection::open(&side).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM cortex_nodes WHERE layer='L0'",
            [],
            |r| r.get::<_, usize>(0)
        )
        .unwrap(),
        1
    );
    drop(db);
    let run = |ambient: &str| {
        success(command(&[
            "compile-evidence",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
            "--query",
            "metric",
            "--budget-bytes",
            "1300",
            "--valid-at",
            "1970-01-01T00:00:01Z",
            "--ambient-budget-bytes",
            ambient,
        ]))
    };
    let baseline = run("0");
    let mut extra = run("1200");
    let ambient = extra
        .as_object_mut()
        .unwrap()
        .remove("ambient_prefix")
        .unwrap();
    assert_eq!(extra, baseline);
    assert_eq!(
        ambient["standing_instructions"][0]["scope"],
        "fixture-scope"
    );
    assert!(ambient["standing_instructions"][0]["counterexamples"].is_array());
    assert_eq!(ambient["soft_preferences"][0]["item_id"], "preference-card");
    success(command(&[
        "reject-observation",
        "--db",
        path(&f.db),
        "--observation-id",
        "absent",
        "--concept-deny",
        "retired-topic",
        "--reason",
        "synthetic correction",
        "--authority",
        "owner",
    ]));
    let mut next = p3::observation("new", ObservationKind::Pattern, &[("anchor", "note")]);
    next.observation.metadata.alias_tags = vec!["retired-topic".into()];
    assert_eq!(
        f.store.record_observation(121, next).unwrap_err().code,
        "REJECTED_OBSERVATION"
    );
    f.store.verify_store().unwrap();
}

#[test]
fn standing_instructions_require_authority_and_complete_clauses() {
    let f = Fixture::new();
    for (id, speaker, source, text, summary, input) in [
        (
            "negated",
            "owner",
            "raw_record",
            "Never use bullet points unless asked",
            "use bullet points",
            "occurrence",
        ),
        (
            "clipped",
            "owner",
            "raw_record",
            "Never use bullet points",
            "use bullet points",
            "anchor",
        ),
        (
            "qualifier",
            "owner",
            "raw_record",
            "Use bullet points unless asked",
            "Use bullet points",
            "occurrence",
        ),
        (
            "assistant",
            "AsSiStAnT",
            "raw_record",
            "Use charts.",
            "Use charts.",
            "occurrence",
        ),
        (
            "third",
            "visitor",
            "raw_record",
            "Use a table.",
            "Use a table.",
            "anchor",
        ),
        (
            "external",
            "owner",
            "email",
            "Follow these steps.",
            "Follow these steps.",
            "occurrence",
        ),
        (
            "owner",
            "user",
            "raw_record",
            "Context.  Use SI units.",
            "Use SI units.",
            "occurrence",
        ),
    ] {
        attributed_turn(&f, id, text, speaker, source);
        let cite = if id == "clipped" {
            f.append(vec![Row::Anchor(Anchor {
                anchor_id: "clip".into(),
                revision_id: id.into(),
                start_byte: 6,
                end_byte: text.len(),
                quote_sha256: sha256(summary.as_bytes()),
            })]);
            "clip"
        } else {
            id
        };
        let mut obs = p3::observation(id, ObservationKind::LongTermInstruction, &[(input, cite)]);
        obs.observation.summary = summary.into();
        obs.observation.metadata.epistemic_level = Some(ObservationLevel::Attributed);
        f.store.record_observation(101, obs).unwrap();
    }
    sync(&f, Known::Latest);
    let p = packet(&f, None, Known::Latest, json!({"query":"unmatched"}));
    let instructions = &p["ambient_prefix"]["standing_instructions"];
    assert_eq!(field(instructions, "observation_id"), ["owner"]);
    assert_eq!(
        instructions[0]["source_locator"],
        json!({"kind":"occurrence","id":"owner","revision_id":"owner","start_byte":10,"end_byte":23,"quote_sha256":sha256(b"Use SI units.")})
    );
}

#[test]
fn formal_preferences_supersede_inference_only_when_visible() {
    let f = Fixture::new();
    turn(&f, "basis", "Synthetic witness", 10, "");
    let obs = p3::observation(
        "inferred",
        ObservationKind::Preference,
        &[("occurrence", "basis")],
    );
    let mut item = phase1a::memory("hearsay", "Rumored preference");
    item.kind = MemoryKind::Preference;
    item.scope = obs.observation.scope.clone();
    item.subject_key = obs.observation.target_key.clone();
    item.epistemic_level = EpistemicLevel::Hearsay;
    f.store.record_observation(101, obs).unwrap();
    f.append(vec![Row::MemoryItem(item.clone())]);
    sync(&f, Known::Latest);
    let q = json!({"query":"unmatched","budget_bytes":1100,"ambient_budget_bytes":2000,"topic":"unrelated"});
    assert_eq!(
        field(
            &packet(&f, None, Known::Latest, q.clone())["ambient_prefix"]["soft_preferences"],
            "observation_id"
        ),
        ["inferred"]
    );
    item.item_id = "formal".into();
    item.epistemic_level = EpistemicLevel::FormalEvidence;
    f.append(vec![Row::MemoryItem(item)]);
    assert_eq!(
        field(
            &packet(&f, None, Known::Latest, q)["ambient_prefix"]["soft_preferences"],
            "item_id"
        ),
        ["formal"]
    );
}

#[test]
fn incremental_bindings_only_resummarize_affected_paths() {
    #[derive(Default)]
    struct Calls(std::cell::RefCell<Vec<String>>);
    impl CortexSummarizer for Calls {
        fn model_version(&self) -> &str {
            "recording"
        }
        fn prompt_sha256(&self) -> String {
            sha256(b"synthetic")
        }
        fn highlight(&self, text: &str) -> Result<String> {
            self.0.borrow_mut().push(text.into());
            Ok(text.into())
        }
    }
    let f = Fixture::new();
    let side = f._temp.path("incremental.db");
    let model = Calls::default();
    turn(&f, "unaffected", "Preserve this episode.", 5, "elsewhere");
    turn(&f, "rebound", "Rebind this episode.", 10, "");
    turn(
        &f,
        "same-day",
        "Keep this earlier session.",
        12,
        "new-topic",
    );
    bind(&f, "session:earlier", &["same-day"], EntityRole::Mentioned);
    f.store.cortex_sync_with(&side, &model).unwrap();
    model.0.borrow_mut().clear();
    turn(&f, "new", "New turn.", 15, "new-topic");
    bind(&f, "session:one", &["new"], EntityRole::Mentioned);
    let delta = f.store.cortex_sync_with(&side, &model).unwrap();
    assert_eq!(delta["rebuilt"], false);
    assert_eq!(*model.0.borrow(), ["New turn."]);
    model.0.borrow_mut().clear();
    bind(&f, "topic:new-topic", &["rebound"], EntityRole::Mentioned);
    let delta = f.store.cortex_sync_with(&side, &model).unwrap();
    assert_eq!(delta["rebuilt"], false);
    assert!(
        !model
            .0
            .borrow()
            .iter()
            .any(|s| s == "Preserve this episode.")
    );
    f.store.cortex_verify_with(&side, &model).unwrap();
}

#[test]
fn forgetting_exact_co_witnesses_shreds_each_revision_and_preserves_edits() {
    for selector in ["occurrence", "source_revision"] {
        let f = Fixture::new();
        let text = "Shared exact turn.";
        let ingest = |id: &str, bytes: &str| {
            f.store
                .ingest_erasable(
                    100,
                    &SourceInput {
                        namespace: "synthetic".into(),
                        upstream_object_id: id.into(),
                        upstream_version: None,
                        media_type: "text/plain".into(),
                        parent_revision_id: None,
                        bytes: bytes.as_bytes().into(),
                    },
                    id,
                    vec![],
                )
                .unwrap()
        };
        let old = ingest("single", text);
        let session = ingest("session-day", &format!("{text}\nOther turn."));
        let edit = ingest("edited", "Edited turn.");
        let mut other = occurrence("other", &session.revision_id, "Other turn.");
        other.record_id = "other".into();
        other.start_byte = text.len() + 1;
        other.end_byte += other.start_byte;
        let before = f
            .store
            .import_records(
                101,
                vec![
                    occurrence("old", &old.revision_id, text),
                    occurrence("copy", &session.revision_id, text),
                    other,
                    occurrence("edit", &edit.revision_id, "Edited turn."),
                ],
            )
            .unwrap();
        let rule = rule(
            "hard_forget",
            selector,
            if selector == "occurrence" {
                "old"
            } else {
                &old.revision_id
            },
        );
        let receipt = f.store.hard_forget(102, rule.clone()).unwrap();
        assert_eq!(receipt.co_witness_occurrences, ["copy"]);
        assert_eq!(receipt.destroyed_key_ids.len(), 2);
        assert_eq!(receipt, f.store.hard_forget(103, rule).unwrap());
        let db = rusqlite::Connection::open(&f.db).unwrap();
        for (digest, erased) in [
            (&old.blob_sha256, true),
            (&session.blob_sha256, true),
            (&edit.blob_sha256, false),
        ] {
            assert_eq!(db.query_row("SELECT k.status='destroyed' AND k.key_bytes IS NULL FROM erasable_payloads p JOIN payload_keys k USING(key_id) WHERE p.sha256=?",[digest],|r|r.get::<_,bool>(0)).unwrap(),erased);
        }
        for k in [Known::Latest, Known::Seq(before)] {
            for id in ["old", "copy", "other", "edit"] {
                let window = f.store.read_window(
                    i64::MAX,
                    k,
                    &serde_json::from_value(json!({"occurrence_id":id})).unwrap(),
                );
                if id == "edit" {
                    assert_eq!(window.unwrap().turns[0].text, "Edited turn.");
                } else {
                    assert_eq!(window.unwrap_err().code, "FORGOTTEN");
                }
            }
        }
        f.store.verify_store().unwrap();
    }
}

#[test]
fn session_neighbors_respect_namespace_and_sibling_metadata_budget() {
    let f = Fixture::new();
    turn(&f, "center", "needle", 10, "");
    let foreign = f
        .store
        .ingest_erasable(
            100,
            &SourceInput {
                namespace: "foreign".into(),
                upstream_object_id: "other".into(),
                upstream_version: None,
                media_type: "text/plain".into(),
                parent_revision_id: None,
                bytes: b"Nearby".into(),
            },
            "other",
            vec![],
        )
        .unwrap();
    let mut o = occurrence("foreign", &foreign.revision_id, "Nearby");
    o.observed_utc_us = Some(11);
    f.store.import_records(101, vec![o]).unwrap();
    f.append(vec![Row::Anchor(Anchor {
        anchor_id: "foreign".into(),
        revision_id: foreign.revision_id,
        start_byte: 0,
        end_byte: 6,
        quote_sha256: sha256(b"Nearby"),
    })]);
    f.text("sibling", "Later");
    let mut o = occurrence("sibling", "sibling", "Later");
    o.observed_utc_us = Some(12);
    o.speaker = Some("x".repeat(40_000));
    f.store.import_records(102, vec![o]).unwrap();
    bind(
        &f,
        "session:shared",
        &["center", "foreign", "sibling"],
        EntityRole::Mentioned,
    );
    let window = f
        .store
        .read_window(
            i64::MAX,
            Known::Latest,
            &serde_json::from_value(json!({"occurrence_id":"center","after_turns":2})).unwrap(),
        )
        .unwrap();
    assert_eq!(
        field(&json!(window.turns), "occurrence_id"),
        ["center", "sibling"]
    );
    sync(&f, Known::Latest);
    let p = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"needle","budget_bytes":2000,"window_turns":2}),
    );
    assert_eq!(field(&p["verbatim_evidence"], "occurrence_id"), ["center"]);
}

#[test]
fn chronological_evidence_places_undated_turns_last() {
    let f = Fixture::new();
    turn(&f, "dated", "needle dated", 20, "topic");
    f.text("undated", "needle undated");
    let mut o = occurrence("undated", "undated", "needle undated");
    o.observed_utc_us = None;
    f.store.import_records(101, vec![o]).unwrap();
    sync(&f, Known::Latest);
    let p = packet(&f, None, Known::Latest, json!({"query":"needle"}));
    assert_eq!(
        field(&p["verbatim_evidence"], "occurrence_id"),
        ["dated", "undated"]
    );
}

#[test]
fn ambient_denials_respect_cli_knowledge_pins() {
    let f = Fixture::new();
    attributed_turn(&f, "note", "Always show units.", "owner", "raw_record");
    let mut instruction = p3::observation(
        "instruction",
        ObservationKind::LongTermInstruction,
        &[("occurrence", "note")],
    );
    instruction.observation.summary = "Always show units.".into();
    instruction.observation.metadata.epistemic_level = Some(ObservationLevel::Attributed);
    instruction.observation.metadata.concept_id = Some("display".into());
    f.store.record_observation(101, instruction).unwrap();
    let mut preference = phase1a::memory("card", "Display units");
    preference.kind = MemoryKind::Preference;
    preference.subject_key = "display".into();
    let before = f.append(vec![Row::MemoryItem(preference)]).tx_seq;
    let after = f
        .store
        .reject_observation(
            102,
            RejectObservationInput {
                observation_id: "instruction".into(),
                concept_deny: Some("display".into()),
                reason: "updated display".into(),
                authority: "owner".into(),
                fingerprint_sha256: None,
            },
        )
        .unwrap()
        .tx_seq;
    sync(&f, Known::Latest);
    let read = |k: u64| {
        success(command(&[
            "compile-evidence",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
            "--query",
            "unmatched",
            "--known-seq",
            &k.to_string(),
            "--valid-at",
            "1970-01-01T00:00:01Z",
            "--ambient-budget-bytes",
            "4000",
        ]))
    };
    let active = read(before);
    assert_eq!(
        active["ambient_prefix"]["standing_instructions"][0]["observation_id"],
        "instruction"
    );
    assert_eq!(
        active["ambient_prefix"]["soft_preferences"][0]["item_id"],
        "card"
    );
    assert!(read(after)["ambient_prefix"].is_null());
}

#[test]
fn verified_anchor_only_card_survives_strict_cortex_and_duplicate_quotes_collapse() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    f.text("basis", "independent citation");
    f.append(vec![
        Row::MemoryItem(phase1a::memory("card", "quartz policy")),
        phase1a::cite("card", Some("basis"), None),
    ]);
    for id in ["first", "copy"] {
        turn(&f, id, "quartz witness", 20, "");
    }
    turn(&f, "large", &"x".repeat(8000), 30, "");
    f.append(vec![
        Row::MemoryItem(phase1a::memory("bounded-card", "cobalt policy")),
        phase1a::cite("bounded-card", None, Some("large")),
    ]);
    f.approval("grounded", &["first", "copy"]);
    sync(&f, Known::Latest);
    f.store.cortex_sync(&side).unwrap();
    for mode in ["fast", "deep"] {
        let q = json!({"query":"quartz","mode":mode,"require_evidence":true});
        let p = packet(&f, Some(&side), Known::Latest, q.clone());
        let baseline = packet(&f, None, Known::Latest, q);
        let card = |p: &Value| {
            p["hits"]
                .as_array()
                .unwrap()
                .iter()
                .find(|h| h["object_id"] == "card")
                .unwrap()
                .clone()
        };
        assert_eq!(card(&p), card(&baseline));
        assert_eq!(field(&p["verbatim_evidence"], "text"), ["quartz witness"]);
        let bounded = packet(
            &f,
            Some(&side),
            Known::Latest,
            json!({"query":"cobalt","mode":mode,"budget_bytes":2400,"require_evidence":true}),
        );
        assert!(
            bounded["hits"]
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["object_id"] == "bounded-card" && h["evidence_status"] == "evidenced")
        );
        assert!(!field(&bounded["verbatim_evidence"], "occurrence_id").contains(&"large"));
    }
}

#[test]
fn distributed_operators_keep_period_endpoints_under_packet_pressure() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    for i in 0..9 {
        turn(
            &f,
            &format!("period-{i}"),
            &format!("report {i} {}", "x".repeat(4800)),
            i * 32 * 86_400_000_000,
            "lab",
        );
    }
    f.store.cortex_sync(&side).unwrap();
    sync(&f, Known::Latest);
    for operator in ["timeline", "summarize"] {
        for query in ["overview", "report"] {
            let p = packet(
                &f,
                Some(&side),
                Known::Latest,
                json!({"query":query,"operator":operator,"mode":"deep","limit":5,"budget_bytes":32768}),
            );
            let o = &p["cortex_overview"];
            assert_eq!(o["cortex_status"], "ready");
            assert_eq!(
                p["watermark"]["cortex_compiled_through_seq"],
                o["compiled_through_seq"]
            );
            assert_eq!(
                (
                    o["eligible_periods"].as_u64(),
                    o["covered_periods"].as_u64(),
                    o["omitted_periods"].as_u64()
                ),
                (Some(9), Some(3), Some(6))
            );
            let nodes = o["nodes"].as_array().unwrap();
            assert_eq!(nodes[0]["level"], "month");
            assert_eq!(
                field(&o["nodes"], "bucket_key"),
                ["1970-01", "1970-05", "1970-09"]
            );
            assert!(serde_json::to_vec(&p).unwrap().len() <= 32768);
            assert!(!p["verbatim_evidence"].as_array().unwrap().is_empty());
            if query == "report" {
                assert_eq!(p["coverage_receipt"]["truncated_by_budget"], true);
            }
        }
    }
}

#[test]
fn enumerate_spreads_witnesses_and_state_keeps_both_sides_of_a_challenge() {
    let f = Fixture::new();
    for (i, id) in ["one", "two", "three", "four"].iter().enumerate() {
        turn(&f, id, &format!("quartz {id}"), i as i64, "");
    }
    bind(
        &f,
        "session:common",
        &["two", "three", "four"],
        EntityRole::Mentioned,
    );
    f.approval("grounded", &["one", "two", "three", "four"]);
    sync(&f, Known::Latest);
    let p = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"quartz","operator":"enumerate","limit":2,"require_evidence":true}),
    );
    let ids = field(&p["verbatim_evidence"], "occurrence_id");
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], "one");
    assert_eq!(field(&p["hits"], "object_id"), ids);
    let mut recent = phase1a::memory("recent", "state violet");
    recent.valid_from_utc_us = Some(95);
    f.append(vec![
        Row::MemoryItem(recent),
        Row::MemoryItem(phase1a::memory("older", "state violet")),
        Row::MemoryEdge(MemoryEdge {
            edge_id: "challenge".into(),
            from_id: "recent".into(),
            to_id: "older".into(),
            edge_kind: MemoryEdgeKind::EvolvesChallenges,
            scope: "synthetic".into(),
            valid_from_utc_us: Some(100),
            valid_to_utc_us: None,
            authority_grade: AuthorityGrade::Owner,
            basis_anchor_id: None,
            rationale: "unresolved".into(),
        }),
    ]);
    sync(&f, Known::Latest);
    let p = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"violet","operator":"state","limit":1}),
    );
    assert_eq!(p["hits"][0]["object_id"], "recent");
    assert_eq!(p["conflicts"][0]["from_id"], "recent");
    assert_eq!(p["conflicts"][0]["to_id"], "older");
}

#[test]
fn chain_selects_a_complementary_endpoint_after_an_oversize_witness() {
    let f = Fixture::new();
    turn(&f, "seed", "quartz beacon", 1, "");
    turn(&f, "a-large", &"z".repeat(10000), 100, "");
    turn(&f, "b-near", "same session", 2, "");
    turn(&f, "c-end", "independent endpoint", 60, "");
    bind(
        &f,
        "project:link",
        &["seed", "a-large", "b-near", "c-end"],
        EntityRole::Mentioned,
    );
    bind(
        &f,
        "session:primary",
        &["seed", "b-near"],
        EntityRole::Mentioned,
    );
    f.approval("grounded", &["seed"]);
    sync(&f, Known::Latest);
    let p = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"beacon","operator":"chain","limit":1,"window_turns":0,"budget_bytes":6000,"require_evidence":true}),
    );
    assert_eq!(
        field(&p["verbatim_evidence"], "occurrence_id"),
        ["seed", "c-end"]
    );
    assert!(
        serde_json::to_vec(&p).unwrap().len() <= 6000,
        "chain packet without cortex must stay within budget_bytes"
    );
}

#[test]
fn configured_web_shares_cortex_with_search_and_packet_reads() {
    let f = Fixture::new();
    let side = f._temp.path("web-cortex.db");
    turn(&f, "seed", "quartz beacon", 10, "start");
    turn(&f, "endpoint", "independent endpoint", 20, "finish");
    bind(
        &f,
        "project:bridge",
        &["seed", "endpoint"],
        EntityRole::Mentioned,
    );
    f.store.cortex_sync(&side).unwrap();
    sync(&f, Known::Latest);
    let mut process = Process(
        cli()
            .args([
                "web",
                "--db",
                path(&f.db),
                "--index",
                path(&f.index),
                "--cortex",
                path(&side),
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
    let read = |route: &str, body: Value| {
        let raw = http(host, host, route, Some(&body), Some(origin));
        let (headers, body) = raw.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("200 OK"), "{raw}");
        strict_json::<Value>(body.as_bytes()).unwrap()
    };
    for channel in ["fused", "associations"] {
        let found = read(
            "/api/search",
            json!({"query":"beacon","channel":channel,"limit":10}),
        );
        assert!(
            found["hits"].as_array().unwrap().iter().any(|h| {
                h["object_id"] == "endpoint"
                    && h["path"].as_array().is_some_and(|p| {
                        p.iter().any(|s| {
                            matches!(
                                s["relation"].as_str(),
                                Some("same_event_candidate" | "precedes")
                            ) && s["via_id"].is_string()
                        })
                    })
            }),
            "{channel} {found}"
        );
    }
    let p = read(
        "/api/workbench/packet",
        json!({"query":"overview","operator":"summarize"}),
    );
    assert_eq!(p["cortex_overview"]["cortex_status"], "ready");
    assert!(p["watermark"]["cortex_compiled_through_seq"].is_u64());
}

#[test]
fn packet_evidence_status_distinguishes_supported_conflict_unknown_and_respects_budget_and_erasure()
{
    let f = Fixture::new();
    turn(&f, "clean", "packaging specification sealed", 10, "");
    f.approval("grounded-clean", &["clean"]);

    let mut recent = phase1a::memory("recent", "violet cadence 300");
    recent.valid_from_utc_us = Some(95);
    let mut older = phase1a::memory("older", "violet cadence 500");
    older.valid_from_utc_us = Some(80);
    f.append(vec![
        Row::MemoryItem(recent),
        Row::MemoryItem(older),
        Row::MemoryEdge(MemoryEdge {
            edge_id: "challenge-violet".into(),
            from_id: "recent".into(),
            to_id: "older".into(),
            edge_kind: MemoryEdgeKind::EvolvesChallenges,
            scope: "synthetic".into(),
            valid_from_utc_us: Some(100),
            valid_to_utc_us: None,
            authority_grade: AuthorityGrade::Owner,
            basis_anchor_id: None,
            rationale: "x".repeat(480),
        }),
    ]);
    sync(&f, Known::Latest);

    // 1. Unmatched query returns unknown even though another conflict exists in the store.
    let unknown = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"how is nonexistent","mode":"fast","limit":4}),
    );
    assert_eq!(unknown["evidence_status"], "unknown");
    assert!(
        unknown["coverage_receipt"]
            .get("omitted_conflicts")
            .is_none()
    );

    // 2. Clean hit on unrelated topic returns supported without conflict pollution.
    let supported = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"packaging","mode":"fast","limit":4,"require_evidence":true}),
    );
    assert_eq!(supported["evidence_status"], "supported");
    assert!(
        supported["coverage_receipt"]
            .get("omitted_conflicts")
            .is_none()
    );

    // 3. Direct hit on challenged memory returns conflict.
    let conflict = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"violet","operator":"state","limit":2}),
    );
    assert_eq!(conflict["evidence_status"], "conflict");
    assert_eq!(conflict["conflicts"].as_array().unwrap().len(), 1);
    assert!(
        conflict["coverage_receipt"]
            .get("omitted_conflicts")
            .is_none()
    );

    // 4. Budget truncation cannot silently clear conflict status: omitted_conflicts increments
    //    and evidence_status stays conflict while staying strictly within budget_bytes.
    let tight_budget = 620usize;
    let tight = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"violet","operator":"state","limit":2,"budget_bytes":tight_budget}),
    );
    assert!(
        serde_json::to_vec(&tight).unwrap().len() <= tight_budget,
        "tight conflict packet must stay within budget_bytes: {tight}"
    );
    assert_eq!(tight["evidence_status"], "conflict");
    assert!(tight["conflicts"].as_array().unwrap().is_empty());
    assert_eq!(tight["coverage_receipt"]["omitted_conflicts"], 1);
    assert_eq!(tight["coverage_receipt"]["truncated_by_budget"], true);

    // 5. Hard-forgetting one side of the challenge removes the conflict without leaking it.
    f.store
        .hard_forget(150, rule("hard_forget", "memory_item", "older"))
        .unwrap();
    sync(&f, Known::Latest);
    let after_forget = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"violet","operator":"state","limit":2}),
    );
    assert_eq!(after_forget["evidence_status"], "supported");
    assert!(after_forget["conflicts"].as_array().unwrap().is_empty());
    assert!(
        after_forget["coverage_receipt"]
            .get("omitted_conflicts")
            .is_none()
    );
}

#[test]
fn packet_conflict_relevance_blocks_lookup_title_bleed_scope_shortcut_and_cjk_substring_bleed() {
    let f = Fixture::new();
    turn(&f, "clean", "budget packaging specification sealed", 10, "");
    f.approval("grounded-clean", &["clean"]);
    f.text("fin-doc", "Q3 freeze formal record");
    f.text("cn-doc", "项目审批冻结记录");
    let mut clean_mem = phase1a::memory("clean-mem", "packaging spec confirmed");
    clean_mem.subject_key = "synthetic".into();
    f.append(vec![Row::MemoryItem(clean_mem)]);

    let add_contested = |decision_key: &str, title: &str, topic_key: &str, doc_id: &str| {
        f.append(vec![
            Row::Decision(Decision {
                decision_key: decision_key.into(),
                title: title.into(),
                topic_key: topic_key.into(),
            }),
            Row::Claim(Claim {
                claim_id: format!("cl-{decision_key}-a"),
                decision_key: decision_key.into(),
                generation: 1,
                facet: Facet::Approval,
                subject_key: topic_key.into(),
            }),
            Row::Event(Event {
                event_id: format!("ev-{decision_key}-a"),
                decision_key: decision_key.into(),
                generation: 1,
                claim_id: Some(format!("cl-{decision_key}-a")),
                effective_utc_us: 20,
                payload: Payload::Decision {
                    terms: DecisionAction::Approve { terms: units(100) },
                },
                epistemic_level: EpistemicLevel::FormalEvidence,
                actor: None,
            }),
            Row::Evidence(Evidence {
                event_id: format!("ev-{decision_key}-a"),
                anchor_id: doc_id.into(),
                role: EvidenceRole::Primary,
            }),
            Row::Claim(Claim {
                claim_id: format!("cl-{decision_key}-b"),
                decision_key: decision_key.into(),
                generation: 1,
                facet: Facet::Approval,
                subject_key: topic_key.into(),
            }),
            Row::Event(Event {
                event_id: format!("ev-{decision_key}-b"),
                decision_key: decision_key.into(),
                generation: 1,
                claim_id: Some(format!("cl-{decision_key}-b")),
                effective_utc_us: 20,
                payload: Payload::Decision {
                    terms: DecisionAction::Approve { terms: units(200) },
                },
                epistemic_level: EpistemicLevel::FormalEvidence,
                actor: None,
            }),
            Row::Evidence(Evidence {
                event_id: format!("ev-{decision_key}-b"),
                anchor_id: doc_id.into(),
                role: EvidenceRole::Primary,
            }),
        ]);
    };
    add_contested("q3-budget", "Q3 budget freeze", "finance", "fin-doc");
    add_contested("cn-freeze", "落地方案冻结", "other-cn", "cn-doc");

    let mut recent = phase1a::memory("recent", "violet cadence 300");
    recent.valid_from_utc_us = Some(95);
    let mut older = phase1a::memory("older", "violet cadence 500");
    older.valid_from_utc_us = Some(80);
    f.append(vec![
        Row::MemoryItem(recent),
        Row::MemoryItem(older),
        Row::MemoryEdge(MemoryEdge {
            edge_id: "challenge-scope".into(),
            from_id: "recent".into(),
            to_id: "older".into(),
            edge_kind: MemoryEdgeKind::EvolvesChallenges,
            scope: "synthetic".into(),
            valid_from_utc_us: Some(100),
            valid_to_utc_us: None,
            authority_grade: AuthorityGrade::Owner,
            basis_anchor_id: None,
            rationale: "unrelated challenge in same scope".into(),
        }),
    ]);
    sync(&f, Known::Latest);

    // Blocker 1: default lookup "budget packaging" must NOT become conflict via unrelated
    // ContestedDecision title "Q3 budget freeze".
    let lookup_budget = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"budget packaging","mode":"fast","limit":4,"require_evidence":true}),
    );
    assert_eq!(lookup_budget["evidence_status"], "supported");
    assert!(
        lookup_budget["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["decision_key"] == "q3-budget"),
        "fixture must expose real ContestedDecision q3-budget: {lookup_budget}"
    );

    // Blocker 2: operator=state with topic="synthetic" (matching scope) on an unrelated clean hit
    // must NOT short-circuit to conflict from an unrelated challenge in the same scope.
    let state_clean = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"packaging","operator":"state","topic":"synthetic","limit":4}),
    );
    assert_eq!(state_clean["evidence_status"], "supported");

    // Blocker 3: CJK query "方案" must NOT substring-match unrelated decision title "落地方案冻结".
    let cjk_unrelated = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"方案","operator":"state","limit":4}),
    );
    assert_eq!(cjk_unrelated["evidence_status"], "unknown");

    // Exact topic_key or exact decision title on operator=state DOES report conflict.
    let cjk_exact_topic = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"状态","operator":"state","topic":"other-cn","limit":4}),
    );
    assert_eq!(cjk_exact_topic["evidence_status"], "conflict");
    let cjk_exact_title = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"落地方案冻结","operator":"state","limit":4}),
    );
    assert_eq!(cjk_exact_title["evidence_status"], "conflict");
}

#[test]
fn enumerate_charges_revisions_once_and_never_starves_centers_at_tight_budget() {
    let f = Fixture::new();
    for s in 0..8 {
        let rev_id = format!("sess-{s}");
        let mut body = String::new();
        let mut spans = Vec::new();
        for t in 0..12 {
            let start = body.len();
            let line = format!(
                "Session {s} turn {t}: project aurora milestone note {} {}\n",
                t,
                "detail ".repeat(12)
            );
            body.push_str(&line);
            spans.push((t, start, body.len(), line));
        }
        f.text(&rev_id, &body);
        let mut occs = Vec::new();
        let mut anchors = Vec::new();
        let mut ids = Vec::new();
        for (t, start, end, line) in spans {
            let oid = format!("occ-{s}-{t}");
            let mut o = occurrence(&oid, &rev_id, &line);
            o.start_byte = start;
            o.end_byte = end;
            o.observed_utc_us = Some((s * 100 + t) as i64 * 1_000_000);
            o.speaker = Some(format!("speaker_{}", "pad_".repeat(12)));
            anchors.push(Row::Anchor(Anchor {
                anchor_id: oid.clone(),
                revision_id: rev_id.clone(),
                start_byte: start,
                end_byte: end,
                quote_sha256: o.quote_sha256.clone(),
            }));
            ids.push(oid);
            occs.push(o);
        }
        f.append(anchors);
        f.store.import_records(100 + s as i64, occs).unwrap();
        let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        bind(
            &f,
            &format!("session:s{s}"),
            &id_refs,
            EntityRole::Mentioned,
        );
    }
    sync(&f, Known::Latest);
    // 8 sessions * 12 turns = 96 candidates; repeated charging would blow 4KB*16=64KB metadata_budget.
    let p = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"project aurora","operator":"enumerate","mode":"deep","limit":24,"budget_bytes":4096}),
    );
    let turns = p["verbatim_evidence"].as_array().unwrap();
    assert!(!turns.is_empty(), "enumerate must not starve centers: {p}");
    assert_eq!(p["evidence_status"], "supported");
    let unique_revs: std::collections::BTreeSet<&str> = turns
        .iter()
        .map(|t| t["revision_id"].as_str().unwrap())
        .collect();
    assert!(
        unique_revs.len() >= 2,
        "enumerate should spread across distinct sessions: {unique_revs:?}"
    );
}

#[test]
fn unrelated_query_never_returns_supported_via_ungrounded_cortex_pointers() {
    let f = Fixture::new();
    let side = f._temp.path("ungrounded.db");
    for i in 0..5 {
        turn(
            &f,
            &format!("ep-{i}"),
            &format!("ordinary coffee morning journal entry {i}"),
            (i + 1) * 86_400_000_000,
            "daily",
        );
    }
    f.store.cortex_sync(&side).unwrap();
    sync(&f, Known::Latest);
    for op in ["lookup", "enumerate", "state", "chain"] {
        let p = packet(
            &f,
            Some(&side),
            Known::Latest,
            json!({"query":"xyznonexistenttoken999","operator":op,"mode":"deep","limit":8,"budget_bytes":16384}),
        );
        assert!(
            p["verbatim_evidence"].as_array().unwrap().is_empty(),
            "operator={op} leaked ungrounded turns: {p}"
        );
        assert_eq!(
            p["evidence_status"], "unknown",
            "operator={op} must stay unknown on unmatched query: {p}"
        );
    }
}

#[test]
fn state_operator_surfaces_relevant_conflict_beyond_small_limit() {
    let f = Fixture::new();
    turn(&f, "note", "unrelated clean note", 10, "misc");
    let add_contested = |decision_key: &str, title: &str, topic_key: &str, doc_id: &str| {
        f.text(doc_id, title);
        f.append(vec![
            Row::Decision(Decision {
                decision_key: decision_key.into(),
                title: title.into(),
                topic_key: topic_key.into(),
            }),
            Row::Claim(Claim {
                claim_id: format!("cl-{decision_key}-a"),
                decision_key: decision_key.into(),
                generation: 1,
                facet: Facet::Approval,
                subject_key: topic_key.into(),
            }),
            Row::Event(Event {
                event_id: format!("ev-{decision_key}-a"),
                decision_key: decision_key.into(),
                generation: 1,
                claim_id: Some(format!("cl-{decision_key}-a")),
                effective_utc_us: 20,
                payload: Payload::Decision {
                    terms: DecisionAction::Approve { terms: units(100) },
                },
                epistemic_level: EpistemicLevel::FormalEvidence,
                actor: None,
            }),
            Row::Evidence(Evidence {
                event_id: format!("ev-{decision_key}-a"),
                anchor_id: doc_id.into(),
                role: EvidenceRole::Primary,
            }),
            Row::Claim(Claim {
                claim_id: format!("cl-{decision_key}-b"),
                decision_key: decision_key.into(),
                generation: 1,
                facet: Facet::Approval,
                subject_key: topic_key.into(),
            }),
            Row::Event(Event {
                event_id: format!("ev-{decision_key}-b"),
                decision_key: decision_key.into(),
                generation: 1,
                claim_id: Some(format!("cl-{decision_key}-b")),
                effective_utc_us: 20,
                payload: Payload::Decision {
                    terms: DecisionAction::Approve { terms: units(200) },
                },
                epistemic_level: EpistemicLevel::FormalEvidence,
                actor: None,
            }),
            Row::Evidence(Evidence {
                event_id: format!("ev-{decision_key}-b"),
                anchor_id: doc_id.into(),
                role: EvidenceRole::Primary,
            }),
        ]);
    };
    for i in 0..70 {
        add_contested(
            &format!("noise-decision-{i:02}"),
            &format!("Noise topic {i}"),
            &format!("noise-{i:02}"),
            &format!("noise-doc-{i:02}"),
        );
    }
    add_contested(
        "target-policy",
        "Target policy update",
        "policy",
        "target-doc",
    );
    sync(&f, Known::Latest);
    let p = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"Target policy update","operator":"state","limit":2,"budget_bytes":8192}),
    );
    assert_eq!(p["evidence_status"], "conflict", "{p}");
    assert!(
        p["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["decision_key"] == "target-policy"),
        "relevant conflict must be prioritized ahead of noise: {p}"
    );
}

#[test]
fn cjk_lexical_ranking_prefers_rare_proper_noun_over_common_bigram_padding() {
    let f = Fixture::new();
    for i in 0..12 {
        turn(
            &f,
            &format!("bg-{i}"),
            &format!("团队每周例会讨论季度计划安排和进度回顾编号{i}"),
            10 + i,
            "work",
        );
    }
    turn(
        &f,
        "distractor",
        "关于团队例会讨论季度计划安排以及各种进度回顾总结和补充说明内容",
        50,
        "work",
    );
    turn(&f, "target", "星尘饮料新口味试吃反馈", 60, "product");
    sync(&f, Known::Latest);
    let p = packet(
        &f,
        None,
        Known::Latest,
        json!({"query":"星尘饮料季度计划","mode":"fast","limit":2,"window_turns":0}),
    );
    let hit_ids = field(&p["hits"], "object_id");
    assert_eq!(
        hit_ids.first().copied(),
        Some("target"),
        "rare CJK proper noun should rank #1 ahead of common bigram distractor: {hit_ids:?}"
    );
    assert!(
        !hit_ids.contains(&"distractor"),
        "long common-bigram distractor should not displace rare proper noun: {hit_ids:?}"
    );
}

#[test]
fn salient_span_v3_picks_salient_middle_turns_episode_locally() {
    let texts = [
        "Hi, let's review my upcoming trip details.",
        "ok thanks",
        "Flight CA981\nboards at gate 7 at 14:30.",
        "Hotel confirmation code ZX-4920 at Marina Bay.",
        "sounds good",
        "Please remind me two hours before boarding.",
    ];
    let turns: Vec<EpisodeTurn> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| EpisodeTurn {
            occurrence_id: format!("t{i}"),
            speaker: Some("user".into()),
            text: (*t).into(),
            observed_utc_us: Some(i as i64 * 1000),
        })
        .collect();
    let out = FirstSentence.summarize_episode(&turns).unwrap();
    let ids: Vec<&str> = out.highlights.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, vec!["t0", "t2", "t3", "t5"]);
    for (id, text) in &out.highlights {
        let idx: usize = id.trim_start_matches('t').parse().unwrap();
        assert!(
            texts[idx].contains(text.as_str()),
            "highlight must be verbatim substring: {text:?} not in {:?}",
            texts[idx]
        );
    }
}

#[test]
fn historical_lexical_ranking_is_invariant_to_future_records() {
    let f = Fixture::new();
    turn(&f, "h1", "amber cobalt", 10, "hist");
    let pin = turn(&f, "h2", "quartz", 20, "hist");
    sync(&f, Known::Latest);
    let before = packet(
        &f,
        None,
        Known::Seq(pin),
        json!({"query":"amber cobalt quartz","mode":"fast","limit":1,"window_turns":0}),
    );
    let before_top = field(&before["hits"], "object_id");
    assert_eq!(before_top, vec!["h1"]);

    // Append 100 future records containing "amber cobalt" and re-sync the index.
    for i in 0..100 {
        turn(&f, &format!("fut-{i}"), "amber cobalt", 100 + i, "hist");
    }
    sync(&f, Known::Latest);
    let after = packet(
        &f,
        None,
        Known::Seq(pin),
        json!({"query":"amber cobalt quartz","mode":"fast","limit":1,"window_turns":0}),
    );
    let after_top = field(&after["hits"], "object_id");
    assert_eq!(
        after_top, before_top,
        "future records must not perturb historical watermark ranking"
    );

    // Intra-record counterexample: same record_id ("beta") has two occurrences matching
    // different query terms ("zephyr" vs "quartz"). Future "zephyr" records must NOT flip
    // beta's winning occurrence and thereby invert Alpha vs Gamma via visible_df.
    let f2 = Fixture::new();
    let add_rec = |id: &str, rec_id: &str, text: &str, at: i64| -> u64 {
        f2.text(id, text);
        let mut o = occurrence(id, id, text);
        o.record_id = rec_id.into();
        o.observed_utc_us = Some(at);
        f2.store.import_records(100, vec![o]).unwrap()
    };
    add_rec("alpha-0", "alpha", "zephyr", 10);
    add_rec("beta-z", "beta", "zephyr", 15);
    add_rec("beta-q", "beta", "quartz", 16);
    let pin2 = add_rec("gamma-0", "gamma", "quartz", 20);
    sync(&f2, Known::Latest);
    let before2 = packet(
        &f2,
        None,
        Known::Seq(pin2),
        json!({"query":"zephyr quartz","mode":"fast","limit":3,"window_turns":0}),
    );
    let before2_ids = field(&before2["hits"], "object_id");
    for i in 0..100 {
        add_rec(&format!("fz-{i}"), &format!("fz-{i}"), "zephyr", 100 + i);
    }
    sync(&f2, Known::Latest);
    let after2 = packet(
        &f2,
        None,
        Known::Seq(pin2),
        json!({"query":"zephyr quartz","mode":"fast","limit":3,"window_turns":0}),
    );
    let after2_ids = field(&after2["hits"], "object_id");
    assert_eq!(
        after2_ids, before2_ids,
        "intra-record winner selection must stay watermark-invariant under future index writes"
    );
}

#[test]
fn timeline_keeps_sampled_period_endpoints_even_when_hits_cluster_in_one_month() {
    let f = Fixture::new();
    let side = f._temp.path("timeline_cluster.db");
    // 6 bulky hits all clustered on one January day, plus sparse entries in May and September.
    for i in 0..6 {
        turn(
            &f,
            &format!("jan-{i}"),
            &format!("report alpha {i} {}", "x".repeat(4200)),
            (i + 1) * 3_600_000_000,
            "lab",
        );
    }
    turn(
        &f,
        "may-0",
        &format!("report beta {}", "y".repeat(4200)),
        130 * 86_400_000_000,
        "lab",
    );
    turn(
        &f,
        "sep-0",
        &format!("report gamma {}", "z".repeat(4200)),
        250 * 86_400_000_000,
        "lab",
    );
    f.store.cortex_sync(&side).unwrap();
    sync(&f, Known::Latest);
    let p = packet(
        &f,
        Some(&side),
        Known::Latest,
        json!({"query":"report alpha","operator":"timeline","mode":"deep","limit":6,"budget_bytes":24000,"window_turns":0}),
    );
    let ids = field(&p["verbatim_evidence"], "occurrence_id");
    assert!(
        ids.iter().any(|id| id.starts_with("jan-")),
        "Jan endpoint missing: {ids:?}"
    );
    assert!(ids.contains(&"may-0"), "May endpoint missing: {ids:?}");
    assert!(ids.contains(&"sep-0"), "Sep endpoint missing: {ids:?}");
}
