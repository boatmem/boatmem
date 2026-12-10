use super::phase1a::{cite, hits, memory, observe, occurrence, rule, sync};
use super::*;
use boatmem_search::{FactFilters, QueryMode};
use boatmem_store::{ContextQuery, MemoryFilter, RejectObservationInput};
use std::time::Instant;

fn edge(id: &str, from: &str, to: &str) -> Row {
    Row::MemoryEdge(MemoryEdge {
        edge_id: id.into(),
        from_id: from.into(),
        to_id: to.into(),
        edge_kind: MemoryEdgeKind::RelatesTo,
        scope: "synthetic".into(),
        valid_from_utc_us: Some(90),
        valid_to_utc_us: None,
        authority_grade: AuthorityGrade::Owner,
        basis_anchor_id: None,
        rationale: "Synthetic relationship".into(),
    })
}
fn assoc(f: &Fixture, d: i64, k: Known, q: Query<'_>, filters: FactFilters<'_>) -> Result<Value> {
    f.store
        .search_associations(d, k, &f.index, q, QueryMode::Natural, filters)
        .map(|r| json!(r))
}
fn query(q: &str) -> Query<'_> {
    Query {
        query: q,
        limit: 100,
        ..Default::default()
    }
}
fn by_id<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["object_id"] == id)
        .unwrap()
}
fn entity() -> Row {
    Row::EntityRef(EntityRef {
        entity_id: "synthetic-hub".into(),
        kind: EntityKind::Project,
    })
}
fn member(id: &str, title: &str) -> Row {
    let mut m = memory(id, title);
    m.subject_key = "synthetic-hub".into();
    Row::MemoryItem(m)
}

#[test]
fn corpora_have_independent_ranks_and_typed_authority() {
    let f = Fixture::new();
    f.text("src", "pulse source");
    f.store
        .import_records(100, vec![occurrence("occ", "src", "pulse source")])
        .unwrap();
    let mut m = memory("mem", "pulse memory");
    m.kind = MemoryKind::Preference;
    m.epistemic_level = EpistemicLevel::Hearsay;
    f.append(vec![Row::MemoryItem(m)]);
    let seq = observe(&f, "obs", "occurrence", "occ", "pulse pattern");
    sync(&f, Known::Latest);
    let r = assoc(
        &f,
        120,
        Known::Latest,
        query("pulse"),
        FactFilters::default(),
    )
    .unwrap();
    assert_eq!(hits(&r).len(), 3);
    for h in r["hits"].as_array().unwrap() {
        assert_eq!(h["score"], json!(1.0 / 61.0));
        assert_eq!(h["hop"], 0);
    }
    assert_eq!(
        by_id(&r, "mem")["authority_tag"],
        json!({"kind":"epistemic","level":"hearsay"})
    );
    assert_eq!(by_id(&r, "occ")["authority_tag"]["kind"], "source_record");
    assert_eq!(by_id(&r, "obs")["derivation_inputs"][0]["input_id"], "occ");
    let r = assoc(
        &f,
        120,
        Known::Latest,
        query("cyan"),
        FactFilters::default(),
    )
    .unwrap();
    assert_eq!(by_id(&r, "obs")["counterexample_matched"], true);
    assert_eq!(by_id(&r, "occ")["hop"], 1);
    assert!(
        hits(
            &assoc(
                &f,
                89,
                Known::Latest,
                query("pulse"),
                FactFilters::default()
            )
            .unwrap()
        )
        .is_empty()
    );
    assert!(
        hits(
            &assoc(
                &f,
                120,
                Known::Latest,
                Query {
                    exact_phrase: true,
                    ..query("cyan circle")
                },
                FactFilters::default()
            )
            .unwrap()
        )
        .is_empty()
    );
    f.store
        .reject_observation(
            130,
            RejectObservationInput {
                concept_deny: None,
                fingerprint_sha256: None,
                observation_id: "obs".into(),
                reason: "synthetic correction".into(),
                authority: "owner".into(),
            },
        )
        .unwrap();
    assert!(
        hits(
            &assoc(
                &f,
                140,
                Known::Latest,
                query("cyan"),
                FactFilters::default()
            )
            .unwrap()
        )
        .is_empty()
    );
    assert!(
        hits(
            &assoc(
                &f,
                140,
                Known::Seq(seq),
                query("cyan"),
                FactFilters::default()
            )
            .unwrap()
        )
        .contains(&"obs")
    );
}
#[test]
fn traversal_checks_topic_scope_and_intermediate_visibility() {
    let f = Fixture::new();
    let mut middle = memory("bridge", "private bridge");
    middle.subject_key = "other-topic".into();
    let mut end = memory("endpoint", "quartz");
    end.scope = "other-scope".into();
    let seq = f
        .append(vec![
            Row::MemoryItem(memory("seed", "saffron")),
            Row::MemoryItem(middle),
            Row::MemoryItem(end),
            edge("a", "bridge", "seed"),
            edge("b", "bridge", "endpoint"),
        ])
        .tx_seq;
    sync(&f, Known::Latest);
    let filters = FactFilters {
        topic: Some("test-topic"),
        ..Default::default()
    };
    let r = assoc(&f, 100, Known::Latest, query("saffron"), filters).unwrap();
    assert!(
        hits(&assoc(&f, 100, Known::Latest, query("private bridge"), filters).unwrap()).is_empty()
    );
    let second = assoc(
        &f,
        100,
        Known::Latest,
        Query {
            limit: 1,
            offset: 1,
            ..query("saffron")
        },
        filters,
    )
    .unwrap();
    assert_eq!(second["hits"][0], r["hits"][1]);
    assert_eq!(second["next_offset"], 2);
    let path = &by_id(&r, "endpoint")["path"];
    assert_eq!(path[0]["direction"], "incoming");
    assert_eq!(path[1]["direction"], "outgoing");
    assert_eq!(by_id(&r, "endpoint")["hop"], 2);
    let scoped = assoc(
        &f,
        100,
        Known::Latest,
        query("saffron"),
        FactFilters {
            scope: Some("synthetic"),
            ..filters
        },
    )
    .unwrap();
    assert!(!hits(&scoped).contains(&"endpoint"));
    f.store
        .audit_retract_memory(110, rule("audit_retract", "memory_item", "bridge"))
        .unwrap();
    assert_eq!(
        hits(&assoc(&f, 120, Known::Latest, query("saffron"), filters).unwrap()),
        ["seed"]
    );
    assert_eq!(
        hits(&assoc(&f, 120, Known::Seq(seq), query("saffron"), filters).unwrap()).len(),
        3
    );
    f.store
        .hard_forget(120, rule("hard_forget", "memory_item", "bridge"))
        .unwrap();
    let r = assoc(&f, 120, Known::Seq(seq), query("saffron"), filters).unwrap();
    assert_eq!(hits(&r), ["seed"]);
    assert!(!r.to_string().contains("bridge"));
}
#[test]
fn entity_neighbors_are_bounded_and_binding_retractions_are_temporal() {
    let f = Fixture::new();
    f.text("source", "cobalt");
    f.store
        .import_records(100, vec![occurrence("occ", "source", "cobalt")])
        .unwrap();
    let mut rows = vec![
        entity(),
        Row::OccurrenceEntity(OccurrenceEntity {
            binding_id: "binding".into(),
            occurrence_id: "occ".into(),
            entity_id: "synthetic-hub".into(),
            role: EntityRole::Mentioned,
            identity_grade: IdentityGrade::Confirmed,
            span_anchor_id: "source".into(),
            basis_anchor_ids: vec![],
            effective_from_utc_us: 95,
        }),
    ];
    rows.extend((0..205).map(|i| member(&format!("member-{i:03}"), "amber")));
    let k = f.append(rows).tx_seq;
    sync(&f, Known::Latest);
    let r = assoc(
        &f,
        100,
        Known::Latest,
        query("cobalt"),
        FactFilters::default(),
    )
    .unwrap();
    assert_eq!(r["truncated"], true);
    assert_eq!(
        r["hits"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|h| h["hop"] == 1)
            .count(),
        8
    );
    assert_eq!(r["hits"][1]["path"][0]["via_id"], "synthetic-hub");
    assert_eq!(
        hits(
            &assoc(
                &f,
                92,
                Known::Latest,
                query("cobalt"),
                FactFilters::default()
            )
            .unwrap()
        ),
        ["occ"]
    );
    f.append(vec![Row::EntityAssertionRetraction(
        EntityAssertionRetraction {
            retraction_id: "withdraw".into(),
            target_kind: EntityAssertionTarget::Binding {
                binding_id: "binding".into(),
            },
            effective_utc_us: 105,
            reason: "synthetic".into(),
            basis_anchor_id: None,
        },
    )]);
    assert_eq!(
        hits(
            &assoc(
                &f,
                110,
                Known::Latest,
                query("cobalt"),
                FactFilters::default()
            )
            .unwrap()
        ),
        ["occ"]
    );
    assert!(
        hits(
            &assoc(
                &f,
                110,
                Known::Seq(k),
                query("cobalt"),
                FactFilters::default()
            )
            .unwrap()
        )
        .len()
            > 1
    );
}
#[test]
fn all_search_frontends_validate_associations() {
    let f = Fixture::new();
    f.append(vec![Row::MemoryItem(memory("id", "amethyst"))]);
    let args = [
        "search",
        "--db",
        path(&f.db),
        "--index",
        path(&f.index),
        "--query",
        "amethyst",
        "--channel",
        "associations",
    ];
    assert_eq!(success(command(&args))["channel"], "associations");
    for extra in [
        &["--require-evidence"][..],
        &["--mode", "historical-evidence"],
    ] {
        assert!(!command(&[&args[..], extra].concat()).status.success());
    }
    for profile in ["agent", "legacy", "reflection-worker"] {
        let calls: Vec<_> = [
            json!({}),
            json!({"route":"hybrid"}),
            json!({"require_evidence":true}),
            json!({"mode":"historical_evidence"}),
        ]
        .into_iter()
        .map(|mut v| {
            v["query"] = json!("amethyst");
            v["channel"] = json!("associations");
            json!({"name":"search","arguments":v})
        })
        .collect();
        let responses = p2::serve_mcp(&f, profile, &calls);
        let schema = &responses[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "search")
            .unwrap()["inputSchema"];
        assert_eq!(
            schema["properties"]["channel"]["enum"],
            json!(["facts", "associations", "fused"])
        );
        let constraints = schema["allOf"].as_array().unwrap();
        assert!(constraints.iter().any(
            |rule| rule["if"]["properties"]["require_evidence"]["const"] == true
                && rule["then"]["properties"]["channel"]["const"] == "facts"
        ));
        assert!(
            constraints
                .iter()
                .any(
                    |rule| rule["if"]["properties"]["channel"]["const"] == "associations"
                        && rule["then"]["properties"]["mode"]["const"] == "current"
                        && rule["then"]["properties"]["route"]["enum"]
                            == json!(["auto", "lexical", "hybrid"])
                )
        );
        assert_eq!(
            responses[2]["result"]["structuredContent"]["channel"],
            "associations"
        );
        assert_eq!(
            responses[3]["result"]["structuredContent"]["channel"],
            "associations"
        );
        assert_eq!(
            responses[3]["result"]["structuredContent"]["search_mode"],
            "lexical_only"
        );
        for r in &responses[4..] {
            assert_eq!(r["result"]["isError"], true);
        }
    }
}

/// Nearest-rank percentiles of independent Store calls, including response serialization.
fn sample(label: &str, n: usize, mut run: impl FnMut() -> Vec<u8>) -> f64 {
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        let t = Instant::now();
        std::hint::black_box(run());
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(f64::total_cmp);
    let at = |p: usize| samples[(p * n).div_ceil(100) - 1];
    println!(
        "{label:26} n={n:3} p50={:.3} p95={:.3} p99={:.3} ms",
        at(50),
        at(95),
        at(99)
    );
    at(95)
}
#[test]
#[ignore = "release benchmark with 100,000 canonical memories"]
fn phase1b_benchmark_100k() {
    let f = Fixture::new();
    f.text("proof", "reference for zircon");
    f.approval("approval", &["proof"]);
    f.store
        .import_records(
            100,
            vec![occurrence("record", "proof", "reference for zircon")],
        )
        .unwrap();
    observe(&f, "pattern", "occurrence", "record", "zircon observation");
    let mut rows = vec![entity()];
    for i in 0..100_000 {
        let id = format!("m-{i:06}");
        let title = if i == 0 {
            "zircon zircon zircon"
        } else if i % 400 == 0 {
            "zircon"
        } else if i % 10 == 0 {
            "copper x"
        } else {
            "alloy"
        };
        let mut m = memory(&id, title);
        m.occurred_from_utc_us = Some(1 + (i % 89) as i64);
        if i < 225 {
            m.subject_key = "synthetic-hub".into();
        }
        if i % 997 == 0 {
            m.kind = MemoryKind::Commitment;
        }
        rows.push(Row::MemoryItem(m));
        if i % 997 == 0 {
            rows.push(Row::Commitment(Commitment {
                body_blob_sha256: None,
                item_id: id.clone(),
                promisor_entity_id: "actor-a".into(),
                promisee_entity_id: "actor-b".into(),
                matter_key: "test-topic".into(),
                condition_text: None,
                due_utc_us: Some(130),
                fulfillment_status: FulfillmentStatus::Proposed,
                status_anchor_id: None,
            }));
        }
        if i % 200 == 0 {
            rows.push(cite(&id, Some("proof"), None));
        }
        if i > 0 && i % 4000 == 0 {
            rows.push(edge(&format!("edge-{i}"), &id, &format!("m-{:06}", i - 1)));
        }
    }
    let bulk = f.append(rows).tx_seq;
    sync(&f, Known::Latest);
    println!(
        "100000 memories indexed; 250 zircon titles, 9750 copper/x titles, 225 entity members"
    );
    let q = Query {
        limit: 20,
        ..query("zircon")
    };
    let filters = FactFilters {
        require_evidence: true,
        ..Default::default()
    };
    let fact = |k, idx: &Path, q| {
        serde_json::to_vec(
            &f.store
                .search_facts(120, k, idx, q, QueryMode::Natural, filters)
                .unwrap(),
        )
        .unwrap()
    };
    let association = |k, q| {
        serde_json::to_vec(
            &f.store
                .search_associations(120, k, &f.index, q, QueryMode::Natural, Default::default())
                .unwrap(),
        )
        .unwrap()
    };
    let list = |index: &Path, text: Option<&str>, offset| {
        serde_json::to_vec(
            &f.store
                .list_memories_with_index(
                    120,
                    Known::Latest,
                    &MemoryFilter {
                        query: text.map(str::to_owned),
                        offset,
                        ..Default::default()
                    },
                    index,
                )
                .unwrap(),
        )
        .unwrap()
    };
    let context = |text: Option<&str>| {
        serde_json::to_vec(
            &f.store
                .get_context(
                    120,
                    Known::Latest,
                    &ContextQuery {
                        query: text.map(str::to_owned),
                        ..Default::default()
                    },
                )
                .unwrap(),
        )
        .unwrap()
    };
    let cold = || {
        let response = command(&[
            "search",
            "--channel",
            "facts",
            "--require-evidence",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
            "--query",
            "zircon",
            "--valid-at",
            "1970-01-01T00:00:00.000120Z",
        ]);
        assert!(response.status.success());
        response.stdout
    };
    assert_eq!(
        serde_json::from_slice::<Value>(&cold()).unwrap(),
        serde_json::from_slice::<Value>(&fact(Known::Latest, &f.index, q)).unwrap()
    );
    sample("cold-process-cli", 100, cold);
    let reference = f._temp.path("no-index.db");
    let expected = fact(
        Known::Latest,
        &reference,
        Query {
            scan_budget: usize::MAX,
            ..q
        },
    );
    assert_eq!(fact(Known::Latest, &f.index, q), expected);
    let mut regular = Vec::new();
    regular.push(sample("facts-evidence", 100, || {
        fact(Known::Latest, &f.index, q)
    }));
    let plain = || {
        serde_json::to_vec(
            &f.store
                .search_facts(
                    120,
                    Known::Latest,
                    &f.index,
                    q,
                    QueryMode::Natural,
                    Default::default(),
                )
                .unwrap(),
        )
        .unwrap()
    };
    plain();
    regular.push(sample("facts", 100, plain));
    for text in [Some("zircon"), None] {
        list(&f.index, text, 0);
        regular.push(sample(
            if text.is_some() {
                "list-term"
            } else {
                "list-empty"
            },
            100,
            || list(&f.index, text, 0),
        ));
        context(text);
        regular.push(sample(
            if text.is_some() {
                "context-term"
            } else {
                "context-empty"
            },
            100,
            || context(text),
        ));
    }
    let expanded: Value =
        serde_json::from_slice(&association(Known::Latest, Query { limit: 100, ..q })).unwrap();
    assert_eq!(expanded["truncated"], true);
    assert!(expanded["hits"].as_array().unwrap().iter().any(|h| {
        h["path"]
            .as_array()
            .unwrap()
            .iter()
            .any(|step| step["via_id"] == "synthetic-hub")
    }));
    regular.push(sample("associations", 100, || {
        association(Known::Latest, q)
    }));
    let hot = Query { query: "x", ..q };
    assert_eq!(
        fact(Known::Latest, &f.index, hot),
        fact(Known::Latest, &reference, hot)
    );
    sample("hot-single-character-facts", 100, || {
        fact(Known::Latest, &f.index, hot)
    });
    let hot_associations: Value = serde_json::from_slice(&association(Known::Latest, hot)).unwrap();
    assert_eq!(hot_associations["truncated"], true);
    assert!(
        hot_associations["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["matched_terms"] == json!(["x"]))
    );
    sample("hot-single-character-assoc", 100, || {
        association(Known::Latest, hot)
    });
    let hot_result = list(&f.index, Some("x"), 0);
    assert_eq!(hot_result, list(&reference, Some("x"), 0));
    sample("hot-single-character-list", 100, || {
        list(&f.index, Some("x"), 0)
    });
    let hot_context = f
        .store
        .get_context_with_index(
            120,
            Known::Latest,
            &ContextQuery {
                query: Some("x".into()),
                ..Default::default()
            },
            &reference,
        )
        .unwrap();
    assert_eq!(
        context(Some("x")),
        serde_json::to_vec(&hot_context).unwrap()
    );
    sample("hot-single-character-context", 100, || context(Some("x")));
    let deep = Query { offset: 200, ..q };
    let expected = fact(Known::Latest, &reference, deep);
    assert_eq!(fact(Known::Latest, &f.index, deep), expected);
    assert_eq!(
        list(&f.index, Some("zircon"), 200),
        list(&reference, Some("zircon"), 200)
    );
    sample("deep-page-facts", 100, || {
        fact(Known::Latest, &f.index, deep)
    });
    sample("deep-page-list", 100, || {
        list(&f.index, Some("zircon"), 200)
    });
    let later = f
        .append(vec![
            Row::MemoryItem(memory("tail", "zircon tail")),
            cite("tail", Some("proof"), None),
        ])
        .tx_seq;
    assert_eq!(
        fact(Known::Latest, &f.index, q),
        fact(Known::Latest, &reference, q)
    );
    sample("tail-merge-facts", 100, || fact(Known::Latest, &f.index, q));
    let fail = || {
        let err = f
            .store
            .search_facts(
                120,
                Known::Seq(later),
                &f.index,
                Query {
                    scan_budget: 0,
                    ..q
                },
                QueryMode::Natural,
                filters,
            )
            .unwrap_err();
        assert_eq!(err.code, "QUERY_BUDGET_EXCEEDED");
        err.code.as_bytes().to_vec()
    };
    sample("tail-budget-exceeded", 100, fail);
    sync(&f, Known::Latest);
    let historical = Query {
        scan_budget: 0,
        ..q
    };
    assert_eq!(
        fact(Known::Seq(bulk), &f.index, historical),
        fact(Known::Seq(bulk), &reference, q)
    );
    sample("historical-index-facts", 100, || {
        fact(Known::Seq(bulk), &f.index, historical)
    });
    assert!(
        regular.iter().all(|p95| *p95 < 20.0),
        "warm first-page p95 exceeded 20 ms: {regular:?}"
    );
}

#[test]
fn concurrent_forget_discards_already_ranked_associations() {
    let f = Fixture::new();
    f.text("removable", "violet source");
    f.store
        .import_records(
            100,
            vec![occurrence("removable-occ", "removable", "violet source")],
        )
        .unwrap();
    f.append(vec![
        Row::MemoryItem(memory("child", "violet memory")),
        cite("child", None, Some("removable-occ")),
    ]);
    let seq = observe(&f, "pattern", "memory_item", "child", "violet observation");
    sync(&f, Known::Latest);
    let writer = f.store.clone();
    let mut worker = None;
    let err = f
        .store
        .with_search_snapshot(100, Known::Seq(seq), |r| {
            let ranked = r.associations(
                &f.index,
                query("violet"),
                QueryMode::Natural,
                Default::default(),
            )?;
            assert_eq!(ranked.hits.len(), 3);
            worker = Some(std::thread::spawn(move || {
                writer.hard_forget(101, rule("hard_forget", "source_revision", "removable"))
            }));
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while f.store.root_at(seq + 1).is_err() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            Ok(ranked)
        })
        .unwrap_err();
    worker.unwrap().join().unwrap().unwrap();
    assert_eq!(err.code, "FORGOTTEN");
    let response = assoc(
        &f,
        100,
        Known::Seq(seq),
        query("violet"),
        Default::default(),
    )
    .unwrap();
    assert!(hits(&response).is_empty());
}

#[test]
fn blob_phrases_aliases_and_unsynced_seeds_use_canonical_fields() {
    let f = Fixture::new();
    f.text("blob-source", "silver needle");
    let mut m = memory("blob", "synthetic title");
    m.body_text = None;
    m.body_blob_sha256 = Some(sha256(b"silver needle"));
    f.append(vec![Row::MemoryItem(m)]);
    sync(&f, Known::Latest);
    let aliases = BTreeMap::from([("probe".into(), vec!["needle".into()])]);
    let q = Query {
        require_all_terms: true,
        context_bytes: 0,
        aliases: Some(&aliases),
        ..query("silver probe")
    };
    let r = assoc(&f, 100, Known::Latest, q, Default::default()).unwrap();
    assert_eq!(
        by_id(&r, "blob")["matched_terms"],
        json!(["silver", "probe"])
    );
    let hist = f
        .append(vec![Row::MemoryItem(memory("tail", "silver needle"))])
        .tx_seq;
    let phrase = Query {
        exact_phrase: true,
        ..query("silver needle")
    };
    assert_eq!(
        hits(&assoc(&f, 100, Known::Seq(hist), phrase, Default::default()).unwrap()).len(),
        2
    );
    assert_eq!(
        assoc(
            &f,
            100,
            Known::Latest,
            Query {
                scan_budget: 0,
                ..phrase
            },
            Default::default()
        )
        .unwrap_err()
        .code,
        "QUERY_BUDGET_EXCEEDED"
    );
    sync(&f, Known::Latest);
    assert_eq!(
        hits(
            &assoc(
                &f,
                100,
                Known::Seq(hist - 1),
                Query {
                    scan_budget: 0,
                    ..phrase
                },
                Default::default()
            )
            .unwrap()
        ),
        ["blob"]
    );
}

#[test]
fn retracted_basis_blocks_entity_edge_and_visible_lineage_is_bidirectional() {
    let f = Fixture::new();
    f.text("basis", "source coordinate");
    f.text("tombstone-proof", "synthetic correction");
    f.store
        .import_records(100, vec![occurrence("occ", "basis", "source coordinate")])
        .unwrap();
    let Row::MemoryEdge(mut owns) = edge("ownership", "synthetic-hub", "target") else {
        unreachable!()
    };
    owns.edge_kind = MemoryEdgeKind::Owns;
    owns.basis_anchor_id = Some("basis".into());
    f.append(vec![
        entity(),
        member("seed", "vermillion"),
        Row::MemoryItem(memory("target", "feldspar")),
        Row::MemoryEdge(owns),
        cite("target", None, Some("occ")),
    ]);
    let k = observe(&f, "pattern", "memory_item", "target", "quasar pattern");
    sync(&f, Known::Latest);
    let r = assoc(
        &f,
        100,
        Known::Latest,
        query("vermillion"),
        Default::default(),
    )
    .unwrap();
    assert_eq!(by_id(&r, "target")["path"][0]["relation"], "owns");
    assert_eq!(by_id(&r, "target")["path"][0]["direction"], "outgoing");
    assert_eq!(by_id(&r, "occ")["hop"], 2);
    let r = assoc(&f, 100, Known::Latest, query("quasar"), Default::default()).unwrap();
    assert_eq!(by_id(&r, "occ")["path"][0]["relation"], "derivation_input");
    assert_eq!(by_id(&r, "occ")["hop"], 2);
    f.tombstone(
        "withdraw",
        Tombstone::SourceRevision {
            revision_id: "basis".into(),
        },
        105,
    );
    assert_eq!(
        hits(
            &assoc(
                &f,
                106,
                Known::Latest,
                query("vermillion"),
                Default::default()
            )
            .unwrap()
        ),
        ["seed"]
    );
    assert!(
        hits(
            &assoc(
                &f,
                106,
                Known::Seq(k),
                query("vermillion"),
                Default::default()
            )
            .unwrap()
        )
        .contains(&"target")
    );
    f.store
        .audit_retract_memory(106, rule("audit_retract", "memory_item", "target"))
        .unwrap();
    let r = assoc(&f, 110, Known::Latest, query("quasar"), Default::default()).unwrap();
    assert_eq!(hits(&r), ["pattern"]);
    assert!(by_id(&r, "pattern").get("derivation_inputs").is_none());
    f.store
        .hard_forget(110, rule("hard_forget", "source_revision", "basis"))
        .unwrap();
    assert_eq!(
        hits(
            &assoc(
                &f,
                100,
                Known::Seq(k),
                query("vermillion"),
                Default::default()
            )
            .unwrap()
        ),
        ["seed"]
    );
}

#[test]
fn bm25_breaks_equal_coverage_before_recency_in_each_memory_run() {
    let f = Fixture::new();
    f.append(vec![Row::MemoryItem(memory(
        "dense",
        "zircon zircon zircon",
    ))]);
    sync(&f, Known::Latest);
    f.append(vec![Row::MemoryItem(memory(
        "sparse",
        "zircon with many distinct filler tokens in this longer title",
    ))]);
    for _ in 0..2 {
        let r = assoc(&f, 100, Known::Latest, query("zircon"), Default::default()).unwrap();
        assert_eq!(hits(&r), ["dense", "sparse"]);
        assert_eq!(by_id(&r, "sparse")["score"], json!(1.0 / 62.0));
        sync(&f, Known::Latest);
    }
}

#[test]
fn r1_hidden_neighbors_do_not_starve_live_nodes_or_signal_overflow() {
    let f = Fixture::new();
    let mut rows = vec![
        entity(),
        member("seed", "saffron"),
        member("z-one", "visible"),
        member("z-two", "visible"),
    ];
    for i in 0..22 {
        rows.push(member(&format!("a-{i:02}"), "hidden"));
    }
    f.append(rows);
    sync(&f, Known::Latest);
    for i in 0..22 {
        let id = format!("a-{i:02}");
        if i % 2 == 0 {
            f.store
                .hard_forget(110, rule("hard_forget", "memory_item", &id))
                .unwrap();
        } else {
            f.store
                .audit_retract_memory(110, rule("audit_retract", "memory_item", &id))
                .unwrap();
        }
    }
    let response = assoc(&f, 120, Known::Latest, query("saffron"), Default::default()).unwrap();
    assert_eq!(hits(&response), ["seed", "z-one", "z-two"]);
    assert_eq!(response["truncated"], false);
    assert!(!response.to_string().contains("a-0"));
}
#[test]
fn r1_two_hops_only_truncate_when_a_live_unseen_neighbor_exists() {
    let f = Fixture::new();
    f.append(vec![
        Row::MemoryItem(memory("seed", "saffron")),
        Row::MemoryItem(memory("mid", "other")),
        Row::MemoryItem(memory("end", "other")),
        edge("a", "seed", "mid"),
        edge("b", "mid", "end"),
        edge("duplicate", "mid", "end"),
    ]);
    sync(&f, Known::Latest);
    let search = || assoc(&f, 110, Known::Latest, query("saffron"), Default::default()).unwrap();
    let before = search();
    assert_eq!(hits(&before), ["seed", "mid", "end"]);
    assert_eq!(before["truncated"], false);
    f.append(vec![
        Row::MemoryItem(memory("third", "other")),
        edge("c", "end", "third"),
    ]);
    let after = search();
    assert_eq!(hits(&after), hits(&before));
    assert_eq!(after["truncated"], true);
    f.store
        .audit_retract_memory(110, rule("audit_retract", "memory_item", "third"))
        .unwrap();
    assert_eq!(search()["truncated"], false);
}
#[test]
fn r1_document_unicode_lowercase_preserves_literal_fields_and_original_excerpt() {
    let f = Fixture::new();
    f.append(vec![Row::MemoryItem(memory("word", "Prefix İ ÉCLAT ΟΣΑ"))]);
    observe(&f, "pattern", "memory_item", "word", "ÉCLAT ΟΣΑ");
    for _ in 0..2 {
        for (needle, excerpt) in [
            ("éclat", "ÉCLAT"),
            ("οσα", "ΟΣΑ"),
            ("ÉCLAT", "ÉCLAT"),
            ("ΟΣΑ", "ΟΣΑ"),
        ] {
            let result = assoc(
                &f,
                110,
                Known::Latest,
                Query {
                    context_bytes: 0,
                    ..query(needle)
                },
                Default::default(),
            )
            .unwrap();
            for id in ["word", "pattern"] {
                assert_eq!(by_id(&result, id)["excerpt"], excerpt);
                assert_eq!(by_id(&result, id)["hop"], 0);
            }
        }
        for needle in ["éclat", "οσα"] {
            assert!(
                hits(
                    &assoc(
                        &f,
                        110,
                        Known::Latest,
                        Query {
                            exact_phrase: true,
                            ..query(needle)
                        },
                        Default::default()
                    )
                    .unwrap()
                )
                .is_empty()
            );
        }
        assert_eq!(
            hits(
                &assoc(
                    &f,
                    110,
                    Known::Latest,
                    Query {
                        exact_phrase: true,
                        ..query("ÉCLAT")
                    },
                    Default::default()
                )
                .unwrap()
            )
            .len(),
            2
        );
        sync(&f, Known::Latest);
    }
}
#[test]
fn r1_large_revision_multi_term_and_high_fanout() {
    let f = Fixture::new();
    let n = if cfg!(debug_assertions) { 600 } else { 6000 };
    let mut text = String::new();
    let mut anchors = Vec::new();
    let mut occurrences = Vec::new();
    let mut bindings = vec![entity()];
    for i in 0..n + 2050 {
        let tokens = if i >= n {
            "unrelated"
        } else if i >= n - 32 {
            "amber coral jasper"
        } else if i % 2 == 0 {
            "amber"
        } else {
            "coral"
        };
        let line = format!("{tokens} coordinate {i}\n");
        let start = text.len();
        text.push_str(&line);
        let anchor = format!("coordinate-{i:05}");
        anchors.push(Row::Anchor(Anchor {
            anchor_id: anchor.clone(),
            revision_id: "large".into(),
            start_byte: start,
            end_byte: text.len(),
            quote_sha256: sha256(line.as_bytes()),
        }));
        if i < n {
            let id = format!("rec-{i:05}");
            let mut o = occurrence(&id, "large", &line);
            o.record_id = id.clone();
            o.start_byte = start;
            o.end_byte = text.len();
            occurrences.push(o);
            bindings.push(Row::OccurrenceEntity(OccurrenceEntity {
                binding_id: format!("binding-{i:05}"),
                entity_id: "synthetic-hub".into(),
                occurrence_id: id,
                role: EntityRole::Mentioned,
                identity_grade: IdentityGrade::Confirmed,
                span_anchor_id: anchor,
                basis_anchor_ids: vec![],
                effective_from_utc_us: 1,
            }));
        }
    }
    f.text("large", &text);
    f.append(anchors);
    f.approval("coordinate-proof", &["coordinate-00000"]);
    f.store.import_records(100, occurrences).unwrap();
    for i in 0..512 {
        let title = if i >= 480 { "amber coral" } else { "amber" };
        bindings.push(Row::MemoryItem(memory(&format!("m-{i:05}"), title)));
    }
    f.append(bindings);
    sync(&f, Known::Latest);
    f.store
        .with_search_snapshot(110, Known::Latest, |r| {
            let a = std::collections::BTreeSet::from(["coordinate-00000".into()]);
            let o = std::collections::BTreeSet::from(["rec-00000".into()]);
            let data = r.scoped(ReadScope::FactEvidence {
                anchors: &a,
                occurrences: &o,
            })?;
            assert_eq!(data.anchors.len(), 1);
            assert_eq!(data.record_occurrences.len(), 1);
            Ok(())
        })
        .unwrap();
    for needle in ["jasper", "amber coral"] {
        let q = Query {
            limit: 100,
            ..query(needle)
        };
        let run = || {
            f.store
                .search_associations(
                    110,
                    Known::Latest,
                    &f.index,
                    q,
                    QueryMode::Terms,
                    Default::default(),
                )
                .unwrap()
        };
        let result = run();
        let lexical: Vec<_> = result.hits.iter().filter(|h| h.hop == 0).collect();
        assert_eq!(lexical.len(), 20);
        assert!(
            lexical
                .iter()
                .all(|h| h.matched_terms.len() == needle.split_whitespace().count())
        );
        assert!(result.hits.iter().any(|h| {
            h.path
                .iter()
                .any(|s| s.via_id.as_deref() == Some("synthetic-hub"))
        }));
        assert!(result.truncated);
        let p95 = sample(
            &format!("r1-{n}-{needle}"),
            if cfg!(debug_assertions) { 3 } else { 100 },
            || serde_json::to_vec(&run()).unwrap(),
        );
        assert!(
            p95 < if cfg!(debug_assertions) {
                3000.0
            } else {
                500.0
            },
            "multi-anchor query took {p95:.2} ms"
        );
    }
}

#[test]
fn r2_natural_cjk_negation_uses_indexed_record_terms_without_full_scan() {
    let f = Fixture::new();
    f.text("rev-a", "条目未打款待确认");
    f.text("rev-b", "条目已打款完成");
    f.text("rev-c", "条目未完成审核");
    f.store
        .import_records(
            100,
            vec![
                occurrence("occ-a", "rev-a", "条目未打款待确认"),
                occurrence("occ-b", "rev-b", "条目已打款完成"),
                occurrence("occ-c", "rev-c", "条目未完成审核"),
            ],
        )
        .unwrap();
    sync(&f, Known::Latest);
    // Natural mode splits "未打款" into 1-char negation "未" + 2-char "打款".
    // With scan_budget=0, RecordOccurrence must still use the bigram index on "打款"
    // rather than scanning all occurrences, and rank the 2-term match first.
    let q = Query {
        scan_budget: 0,
        ..query("未打款")
    };
    let result = assoc(&f, 110, Known::Latest, q, Default::default()).unwrap();
    assert_eq!(hits(&result), ["occ-a", "occ-b"]);
    assert_eq!(
        by_id(&result, "occ-a")["matched_terms"],
        json!(["未", "打款"])
    );
    assert_eq!(by_id(&result, "occ-b")["matched_terms"], json!(["打款"]));
}

#[test]
fn local_ppr_ranks_a_rare_two_hop_bridge_ahead_of_hub_noise() {
    let f = Fixture::new();
    let mut rows = vec![
        entity(),
        member("seed", "ochre"),
        Row::EntityRef(EntityRef {
            entity_id: "narrow".into(),
            kind: EntityKind::Project,
        }),
    ];
    rows.extend((0..30).map(|i| member(&format!("noise-{i:02}"), "filler")));
    for id in ["bridge", "target"] {
        let mut m = memory(id, "trace");
        m.subject_key = "narrow".into();
        rows.push(Row::MemoryItem(m));
    }
    rows.push(edge("seed-bridge", "seed", "bridge"));
    f.append(rows);
    let search = || assoc(&f, 100, Known::Latest, query("ochre"), Default::default()).unwrap();
    let tail = search();
    sync(&f, Known::Latest);
    let indexed = search();
    assert_eq!(indexed["hits"], tail["hits"]);
    let result = hits(&indexed);
    assert_eq!(&result[..3], &["seed", "bridge", "target"]);
    let target = by_id(&indexed, "target");
    assert_eq!(target["hop"], 2);
    assert_eq!(target["path"][1]["via_id"], "narrow");
    let noise = result.iter().find(|id| id.starts_with("noise-")).unwrap();
    assert!(target["score"].as_f64().unwrap() > by_id(&indexed, noise)["score"].as_f64().unwrap());
    for (mode, expected) in [("fast", "bridge"), ("deep", "target")] {
        let q = serde_json::from_value(json!({"query":"ochre","limit":2,"mode":mode})).unwrap();
        let packet = f
            .store
            .compile_evidence_packet(100, Known::Latest, &f.index, &q, None)
            .unwrap();
        assert_eq!(packet.hits[0]["object_id"], "seed");
        assert_eq!(packet.hits[1]["object_id"], expected);
    }
}

#[test]
fn erased_membership_and_edge_basis_leave_bit_identical_ppr() {
    // Forgetting the edge's evidence leaves both endpoints alive. The membership
    // disappears only through its basis, including at the pin preceding the erase.
    let run = |sensitive: bool| {
        let f = Fixture::new();
        f.text("basis", "erasable coordinate");
        let mut rows = vec![
            entity(),
            member("seed", "ochre"),
            member("one", "trace"),
            member("two", "trace"),
            Row::MemoryItem(memory("extra", "trace")),
            edge("visible", "one", "extra"),
        ];
        if sensitive {
            for (id, from, to) in [
                ("private-member", "synthetic-hub", "extra"),
                ("private-edge", "seed", "extra"),
            ] {
                let Row::MemoryEdge(mut e) = edge(id, from, to) else {
                    unreachable!()
                };
                e.basis_anchor_id = Some("basis".into());
                rows.push(Row::MemoryEdge(e));
            }
        }
        let k = f.append(rows).tx_seq;
        sync(&f, Known::Latest);
        let search = |k| assoc(&f, 100, k, query("ochre"), Default::default()).unwrap();
        if sensitive {
            assert_eq!(by_id(&search(Known::Seq(k)), "extra")["hop"], 1);
        }
        f.store
            .hard_forget(110, rule("hard_forget", "source_revision", "basis"))
            .unwrap();
        let pinned = search(Known::Seq(k));
        let latest = search(Known::Latest);
        assert_eq!(by_id(&pinned, "extra")["hop"], 2);
        assert_eq!(pinned["hits"], latest["hits"]);
        (
            pinned["hits"].clone(),
            pinned["truncated"].clone(),
            pinned["next_offset"].clone(),
        )
    };
    assert_eq!(run(false), run(true));
}

#[test]
fn anonymous_memberships_do_not_bridge_records_but_explicit_links_survive() {
    for placeholder in [
        "speaker1",
        "待核发言人",
        "UNKNOWN",
        "录音参与者",
        "缺失实名",
    ] {
        let f = Fixture::new();
        let mut rows = vec![Row::EntityRef(EntityRef {
            entity_id: placeholder.into(),
            kind: EntityKind::Person,
        })];
        for (id, title) in [
            ("seed", "ochre"),
            ("noise", "unrelated"),
            ("linked", "related"),
        ] {
            let mut m = memory(id, title);
            m.subject_key = placeholder.into();
            rows.push(Row::MemoryItem(m));
        }
        rows.push(edge("explicit", "seed", "linked"));
        f.append(rows);
        let r = assoc(&f, 100, Known::Latest, query("ochre"), Default::default()).unwrap();
        assert_eq!(hits(&r), ["seed", "linked"], "{placeholder}");
        assert_eq!(by_id(&r, "linked")["path"][0]["relation"], "relates_to");
        assert_eq!(r["truncated"], false);
    }
}

#[test]
fn ppr_combines_visible_paths_before_the_eight_neighbor_cutoff() {
    let f = Fixture::new();
    let mut rows = vec![Row::MemoryItem(memory("seed", "ochre"))];
    for i in 0..12 {
        let id = format!("leaf-{i:02}");
        rows.push(Row::MemoryItem(memory(&id, "trace")));
        rows.push(edge(&format!("a-{i}"), "seed", &id));
    }
    for i in 0..11 {
        rows.push(edge(&format!("b-{i}"), &format!("leaf-{i:02}"), "leaf-11"));
    }
    f.append(rows);
    let r = assoc(&f, 100, Known::Latest, query("ochre"), Default::default()).unwrap();
    assert_eq!(hits(&r).len(), 9);
    assert_eq!(hits(&r)[1], "leaf-11");
    assert!(
        by_id(&r, "leaf-11")["score"].as_f64().unwrap()
            > by_id(&r, "leaf-00")["score"].as_f64().unwrap()
    );
    assert_eq!(r["truncated"], true);
}

#[test]
fn graph_restart_uses_the_original_seed_relevance() {
    let f = Fixture::new();
    f.append(vec![
        Row::MemoryItem(memory("a", "ochre ochre ochre")),
        Row::MemoryItem(memory("b", "ochre in a longer sentence with filler")),
        Row::MemoryItem(memory("first", "trace")),
        Row::MemoryItem(memory("second", "trace")),
        edge("one", "a", "first"),
        edge("two", "b", "second"),
    ]);
    let r = assoc(&f, 100, Known::Latest, query("ochre"), Default::default()).unwrap();
    let score = |id| by_id(&r, id)["score"].as_f64().unwrap();
    assert!(score("a") > score("b"));
    assert!((score("first") / score("second") - score("a") / score("b")).abs() < 1e-12);
}

#[test]
fn only_visible_anonymous_aliases_suppress_an_opaque_entity() {
    let f = Fixture::new();
    f.text("alias-basis", "synthetic attribution");
    let original = f
        .append(vec![
            entity(),
            member("seed", "ochre"),
            member("other", "trace"),
        ])
        .tx_seq;
    f.append(vec![Row::EntityAlias(EntityAlias {
        alias_id: "label".into(),
        entity_id: "synthetic-hub".into(),
        alias_text: "speaker1".into(),
        scope: "synthetic".into(),
        identity_grade: IdentityGrade::Confirmed,
        basis_anchor_id: Some("alias-basis".into()),
        effective_from_utc_us: 105,
        effective_to_utc_us: None,
    })]);
    let run = |d, k| assoc(&f, d, k, query("ochre"), Default::default()).unwrap();
    assert_eq!(hits(&run(110, Known::Seq(original))), ["seed", "other"]);
    assert_eq!(hits(&run(100, Known::Latest)), ["seed", "other"]);
    assert_eq!(hits(&run(110, Known::Latest)), ["seed"]);
    f.append(vec![Row::EntityAssertionRetraction(
        EntityAssertionRetraction {
            retraction_id: "withdraw-label".into(),
            target_kind: EntityAssertionTarget::Alias {
                alias_id: "label".into(),
            },
            effective_utc_us: 115,
            reason: "synthetic correction".into(),
            basis_anchor_id: None,
        },
    )]);
    assert_eq!(hits(&run(120, Known::Latest)), ["seed", "other"]);
}
