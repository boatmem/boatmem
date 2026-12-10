use super::*;
use boatmem_store::{PacketQuery, SessionQuery, WindowQuery};
use phase1a::{memory, observe, occurrence, rule, sync};

const SECRET: &str = "private-hidden-cedar";
fn session(f: &Fixture, id: &str, lines: &[&str]) -> u64 {
    f.text(id, &lines.join("\n"));
    let mut pos = 0;
    let rows = lines
        .iter()
        .enumerate()
        .map(|(i, &line)| {
            let mut o = occurrence(&format!("{id}-{i}"), id, line);
            o.start_byte = pos;
            pos += line.len();
            o.end_byte = pos;
            pos += 1;
            o.speaker = Some(format!("speaker-{i}"));
            o.topics = vec![format!("topic-{i}")];
            o.date_precision = Some(DatePrecision::Day);
            o.observed_utc_us = Some(if line == SECRET { 200 } else { 90 });
            o
        })
        .collect();
    f.store.import_records(100, rows).unwrap()
}
fn window(f: &Fixture, d: i64, k: Known, args: Value) -> Result<Value> {
    let q: WindowQuery = serde_json::from_value(args).unwrap();
    f.store.read_window(d, k, &q).map(|x| json!(x))
}
fn sessions(f: &Fixture, d: i64, k: Known, args: Value) -> Value {
    let q: SessionQuery = serde_json::from_value(args).unwrap();
    json!(f.store.list_sessions(d, k, &q).unwrap())
}
fn packet(f: &Fixture, d: i64, k: Known, args: Value) -> Value {
    let q: PacketQuery = serde_json::from_value(args).unwrap();
    json!(
        f.store
            .compile_evidence_packet(d, k, &f.index, &q, None)
            .unwrap()
    )
}
#[test]
fn window_and_enumeration_visibility_pagination_and_hard_forget() {
    let f = Fixture::new();
    let k = session(&f, "one", &["首轮", SECRET, "needle center", "tail"]);
    session(&f, "two", &["second document"]);
    let args = json!({"occurrence_id":"one-2"});
    let w = window(&f, 100, Known::Latest, args.clone()).unwrap();
    assert_eq!(w["redacted_count"], 1);
    assert!(!w.to_string().contains(SECRET));
    assert_eq!(w["turns"][0]["text"], "首轮");
    assert_eq!(w["turns"][1]["is_center"], true);
    assert_eq!(
        window(&f, 200, Known::Seq(k), args.clone()).unwrap()["turns"][1]["text"],
        SECRET
    );
    assert_eq!(
        window(&f, 200, Known::Seq(k - 1), args.clone())
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );
    let small = window(
        &f,
        100,
        Known::Latest,
        json!({"occurrence_id":"one-2","max_bytes":13}),
    )
    .unwrap();
    assert_eq!(small["truncated_by_bytes"], true);
    assert_eq!(small["turns"].as_array().unwrap().len(), 1);
    assert_eq!(small["turns"][0]["text"], "needle center");
    let list = sessions(
        &f,
        100,
        Known::Latest,
        json!({"scope":"synthetic","limit":1}),
    );
    assert_eq!(list["total_sessions"], 2);
    assert_eq!(list["next_offset"], 1);
    assert_eq!(list["sessions"][0]["occurrence_count"], 3);
    assert!(!list.to_string().contains("speaker-1"));
    assert_eq!(
        sessions(&f, 100, Known::Latest, json!({"limit":1,"offset":1}))["sessions"][0]["revision_id"],
        "two"
    );
    assert_eq!(
        sessions(&f, 100, Known::Latest, json!({"topic":"topic-1"}))["total_sessions"],
        0
    );
    assert_eq!(
        sessions(
            &f,
            200,
            Known::Latest,
            json!({"topic":"topic-1","valid_from":200,"valid_to":200})
        )["total_sessions"],
        1
    );
    f.store
        .hard_forget(201, rule("hard_forget", "occurrence", "one-1"))
        .unwrap();
    for target in ["one-1", "one-2"] {
        assert_eq!(
            window(&f, 300, Known::Seq(k), json!({"occurrence_id":target}))
                .unwrap_err()
                .code,
            "FORGOTTEN"
        );
    }
    let list = sessions(&f, 300, Known::Seq(k), json!({}));
    assert_eq!(list["total_sessions"], 0);
    assert!(!list.to_string().contains("one"));
    assert_ne!(list["view"]["forget_watermark"], 0);
}
#[test]
fn packet_merges_overlapping_windows_and_respects_the_wire_budget() {
    let f = Fixture::new();
    let k = session(
        &f,
        "session",
        &["outer", "near", "needle oak", "needle ash", SECRET, "end"],
    );
    sync(&f, Known::Latest);
    let fast = packet(&f, 100, Known::Latest, json!({"query":"needle"}));
    let deep = packet(
        &f,
        100,
        Known::Latest,
        json!({"query":"needle","mode":"deep"}),
    );
    assert_eq!(fast["coverage_receipt"]["matched_hits"], 2);
    assert_eq!(fast["coverage_receipt"]["hydrated_turns"], 3);
    assert_eq!(deep["coverage_receipt"]["hydrated_turns"], 5);
    for p in [&fast, &deep] {
        assert!(!p.to_string().contains(SECRET));
        let turns = p["verbatim_evidence"].as_array().unwrap();
        assert!(
            turns
                .windows(2)
                .all(|w| w[0]["start_byte"].as_u64() < w[1]["start_byte"].as_u64())
        );
    }
    for budget in [520, 720, 1200] {
        let p = packet(
            &f,
            100,
            Known::Latest,
            json!({"query":"needle","budget_bytes":budget}),
        );
        assert!(serde_json::to_vec(&p).unwrap().len() <= budget);
        assert_eq!(p["coverage_receipt"]["truncated_by_budget"], true);
    }
    f.store
        .hard_forget(200, rule("hard_forget", "occurrence", "session-2"))
        .unwrap();
    let p = packet(&f, 300, Known::Seq(k), json!({"query":"needle"}));
    assert_eq!(p["hits"], json!([]));
    assert_eq!(p["verbatim_evidence"], json!([]));
    assert!(!p.to_string().contains(SECRET));
}
#[test]
fn fused_lineage_survives_fusion_and_audit_retraction() {
    let f = Fixture::new();
    session(&f, "source", &["needle"]);
    observe(&f, "obs", "occurrence", "source-0", "violet pattern");
    f.append(vec![Row::MemoryItem(memory(
        "private-mem",
        "unique-audit-canary",
    ))]);
    sync(&f, Known::Latest);
    let p = packet(&f, 120, Known::Latest, json!({"query":"needle"}));
    let hit = p["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["object_id"] == "obs")
        .unwrap();
    assert_eq!(hit["authority_tag"]["kind"], "derived_observation");
    assert_eq!(hit["derivation_inputs"][0]["input_id"], "source-0");
    assert!(!hit["path"].as_array().unwrap().is_empty());
    assert_eq!(p["counterexamples"], hit["counterexamples"]);
    observe(
        &f,
        "audit-derivative",
        "memory_item",
        "private-mem",
        "derived-retract-canary",
    );
    let k = f.snap(120).view().known_seq;
    f.store
        .audit_retract_memory(121, rule("audit_retract", "memory_item", "private-mem"))
        .unwrap();
    let args = json!({"query":"unique-audit-canary"});
    assert!(
        packet(&f, 130, Known::Seq(k), args.clone())
            .to_string()
            .contains("unique-audit-canary")
    );
    assert!(
        !packet(&f, 130, Known::Latest, args)
            .to_string()
            .contains("unique-audit-canary")
    );
    let derived = json!({"query":"derived-retract-canary"});
    assert!(
        packet(&f, 130, Known::Seq(k), derived.clone())
            .to_string()
            .contains("derived-retract-canary")
    );
    assert!(
        !packet(&f, 130, Known::Latest, derived)
            .to_string()
            .contains("derived-retract-canary")
    );
}
#[test]
fn cli_mcp_parity_and_restricted_profiles() {
    let f = Fixture::new();
    let k = session(&f, "doc", &["needle"]);
    sync(&f, Known::Latest);
    let list = [
        (
            "read_window",
            "read-window",
            json!({"occurrence_id":"doc-0"}),
            vec!["--occurrence-id", "doc-0"],
        ),
        (
            "list_sessions",
            "list-sessions",
            json!({"namespace":"synthetic"}),
            vec!["--namespace", "synthetic"],
        ),
        (
            "compile_evidence_packet",
            "compile-evidence",
            json!({"query":"needle","operator":"enumerate"}),
            vec![
                "--query",
                "needle",
                "--index",
                path(&f.index),
                "--operator",
                "enumerate",
            ],
        ),
    ];
    let calls: Vec<_> = list
        .iter()
        .map(|(name, _, args, _)| {
            let mut args = args.clone();
            args["valid_at_utc_us"] = json!(100);
            args["known_seq"] = json!(k);
            json!({"name":name,"arguments":args})
        })
        .collect();
    let responses = p2::serve_mcp(&f, "agent", &calls);
    for ((_, cmd, _, params), res) in list.into_iter().zip(&responses[2..]) {
        let mut a = vec![
            cmd,
            "--db",
            path(&f.db),
            "--valid-at",
            "1970-01-01T00:00:00.000100Z",
            "--known-seq",
        ];
        let ks = k.to_string();
        a.push(&ks);
        a.extend(params);
        assert_eq!(res["result"]["isError"], false);
        assert_eq!(res["result"]["structuredContent"], success(command(&a)));
    }
    for profile in ["legacy", "reflection-worker"] {
        let responses = p2::serve_mcp(&f, profile, &calls);
        assert_eq!(responses[1]["result"]["tools"].as_array().unwrap().len(), 5);
        for r in &responses[2..] {
            assert_eq!(r["result"]["structuredContent"]["code"], "UNKNOWN_TOOL");
        }
    }
}

#[test]
fn hard_forgotten_anchor_fingerprint_redacts_only_its_turn_at_a_historical_pin() {
    let f = Fixture::new();
    session(&f, "later", &["needle oak", SECRET, "needle tail"]);
    let start = "needle oak\n".len();
    f.append(vec![
        Row::Anchor(Anchor {
            anchor_id: "inner".into(),
            revision_id: "later".into(),
            start_byte: start,
            end_byte: start + 7,
            quote_sha256: sha256(b"private"),
        }),
        Row::MemoryItem(memory("erased", "retired memory")),
    ]);
    let k = observe(
        &f,
        "inner-observation",
        "anchor",
        "inner",
        "derived-private-signal",
    );
    sync(&f, Known::Latest);
    let mut deny = rule("hard_forget", "memory_item", "erased");
    deny.fingerprint_sha256 = Some(sha256(b"private"));
    f.store.hard_forget(101, deny).unwrap();
    let w = window(&f, 300, Known::Seq(k), json!({"occurrence_id":"later-0"})).unwrap();
    assert_eq!(w["redacted_count"], 1);
    assert_eq!(w["turns"].as_array().unwrap().len(), 2);
    assert!(!w.to_string().contains(SECRET));
    assert_eq!(
        window(&f, 300, Known::Seq(k), json!({"occurrence_id":"later-1"}))
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );
    let s = sessions(&f, 300, Known::Seq(k), json!({}));
    assert_eq!(s["sessions"][0]["occurrence_count"], 2);
    assert!(!s.to_string().contains("speaker-1"));
    let p = packet(
        &f,
        300,
        Known::Seq(k),
        json!({"query":"needle","mode":"deep"}),
    );
    assert_eq!(p["coverage_receipt"]["redacted_turns"], 1);
    assert!(!p.to_string().contains(SECRET));
    let derivative = packet(
        &f,
        300,
        Known::Seq(k),
        json!({"query":"derived-private-signal"}),
    );
    assert!(!derivative.to_string().contains("derived-private-signal"));
}

#[test]
fn sessions_and_packets_follow_bindings_and_evidence_retractions() {
    let f = Fixture::new();
    session(&f, "bound", &["needle"]);
    f.text("tombstone-proof", "withdrawal evidence");
    f.append(vec![
        Row::EntityRef(EntityRef {
            entity_id: "person".into(),
            kind: EntityKind::Person,
        }),
        Row::OccurrenceEntity(OccurrenceEntity {
            binding_id: "mention".into(),
            entity_id: "person".into(),
            occurrence_id: "bound-0".into(),
            role: EntityRole::Mentioned,
            identity_grade: IdentityGrade::Confirmed,
            span_anchor_id: "bound".into(),
            basis_anchor_ids: vec![],
            effective_from_utc_us: 100,
        }),
    ]);
    let k = f.approval("approved", &["bound"]).tx_seq;
    sync(&f, Known::Latest);
    let query = json!({"entity_id":"person"});
    assert_eq!(
        sessions(&f, 99, Known::Latest, query.clone())["total_sessions"],
        0
    );
    assert_eq!(
        sessions(&f, 100, Known::Latest, query.clone())["total_sessions"],
        1
    );
    let args = json!({"query":"needle","require_evidence":true});
    let p = packet(&f, 110, Known::Seq(k), args.clone());
    assert_eq!(p["hits"][0]["evidence_status"], "evidenced");
    assert_eq!(p["verbatim_evidence"][0]["text"], "needle");
    f.tombstone(
        "withdraw",
        Tombstone::SourceRevision {
            revision_id: "bound".into(),
        },
        105,
    );
    assert_eq!(sessions(&f, 110, Known::Latest, query)["total_sessions"], 0);
    assert_eq!(
        window(&f, 110, Known::Latest, json!({"occurrence_id":"bound-0"}))
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );
    assert_eq!(packet(&f, 110, Known::Latest, args)["hits"], json!([]));
}

#[test]
fn packets_include_visible_conflicts_and_reject_impossible_budgets() {
    let f = Fixture::new();
    f.append(vec![
        Row::MemoryItem(memory("oak", "needle oak")),
        Row::MemoryItem(memory("ash", "opposing answer")),
        Row::MemoryEdge(MemoryEdge {
            edge_id: "challenge".into(),
            from_id: "ash".into(),
            to_id: "oak".into(),
            edge_kind: MemoryEdgeKind::EvolvesChallenges,
            scope: "synthetic".into(),
            valid_from_utc_us: Some(100),
            valid_to_utc_us: None,
            authority_grade: AuthorityGrade::Owner,
            basis_anchor_id: None,
            rationale: "alternative account".into(),
        }),
    ]);
    sync(&f, Known::Latest);
    let args = json!({"query":"needle","scope":"synthetic"});
    assert_eq!(
        packet(&f, 99, Known::Latest, args.clone())["conflicts"],
        json!([])
    );
    assert_eq!(
        packet(&f, 100, Known::Latest, args.clone())["conflicts"][0]["edge_id"],
        "challenge"
    );
    f.store
        .audit_retract_memory(101, rule("audit_retract", "memory_item", "ash"))
        .unwrap();
    let p = packet(&f, 200, Known::Latest, args);
    assert_eq!(p["conflicts"], json!([]));
    assert!(!p.to_string().contains("opposing answer"));
    let q = serde_json::from_value(json!({"query":"needle","budget_bytes":1})).unwrap();
    assert_eq!(
        f.store
            .compile_evidence_packet(200, Known::Latest, &f.index, &q, None)
            .unwrap_err()
            .code,
        "INVALID_PARAMS"
    );
}

#[test]
fn fingerprint_hard_forget_blocks_historical_known_seq_before_anchor_creation() {
    // Regression for B1: anchor created AFTER historical pin `k`, then forgotten by fingerprint;
    // querying at Known::Seq(k) MUST NOT resurrect the forgotten span in any Stage 1 primitive.
    let f = Fixture::new();
    let k = session(&f, "later", &["alpha needle", SECRET, "omega needle"]);
    sync(&f, Known::Latest);

    let start = "alpha needle\n".len();
    let fp = sha256(b"private");
    f.append(vec![
        Row::Anchor(Anchor {
            anchor_id: "later-secret-anchor".into(),
            revision_id: "later".into(),
            start_byte: start,
            end_byte: start + 7,
            quote_sha256: fp.clone(),
        }),
        Row::MemoryItem(memory("m-secret", "retired secret")),
    ]);
    let mut forget = rule("hard_forget", "memory_item", "m-secret");
    forget.fingerprint_sha256 = Some(fp);
    f.store.hard_forget(170, forget).unwrap();
    sync(&f, Known::Latest);

    // At historical Known::Seq(k) (BEFORE the anchor existed), SECRET must still be redacted.
    let associations = f
        .store
        .search_associations(
            250,
            Known::Seq(k),
            &f.index,
            Query {
                query: SECRET,
                ..Default::default()
            },
            boatmem_search::QueryMode::Natural,
            Default::default(),
        )
        .unwrap();
    assert!(associations.hits.is_empty());
    let w = window(&f, 250, Known::Seq(k), json!({"occurrence_id":"later-0"})).unwrap();
    assert_eq!(w["redacted_count"], 1);
    assert!(!w.to_string().contains(SECRET));
    assert_eq!(
        window(&f, 250, Known::Seq(k), json!({"occurrence_id":"later-1"}))
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );

    let sl = sessions(&f, 250, Known::Seq(k), json!({"scope":"synthetic"}));
    assert_eq!(sl["sessions"][0]["occurrence_count"], 2);
    assert!(!sl.to_string().contains("speaker-1"));
    assert!(!sl.to_string().contains("topic-1"));

    let p = packet(
        &f,
        250,
        Known::Seq(k),
        json!({"query":"needle","scope":"synthetic"}),
    );
    assert!(!p.to_string().contains(SECRET));
}

#[test]
fn read_window_rejects_oversized_center_and_keeps_truncated_neighbors_contiguous() {
    let f = Fixture::new();
    session(
        &f,
        "contig",
        &["aa", "012345678901234567890123456789", "center1234", "bb"],
    );
    // Center is 10 bytes; max_bytes=5 must reject rather than dropping center.
    assert_eq!(
        window(
            &f,
            200,
            Known::Latest,
            json!({"occurrence_id":"contig-2","max_bytes":5})
        )
        .unwrap_err()
        .code,
        "INVALID_PARAMS"
    );
    // max_bytes=15 fits center (10) + right neighbor "bb" (2), NOT left neighbor (30);
    // must NOT jump over left neighbor to include "aa" (2) and leave a hole.
    let w = window(
        &f,
        200,
        Known::Latest,
        json!({"occurrence_id":"contig-2","before_turns":2,"after_turns":2,"max_bytes":15}),
    )
    .unwrap();
    assert_eq!(w["truncated_by_bytes"], true);
    let ids: Vec<_> = w["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["occurrence_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["contig-2", "contig-3"]);
}

#[test]
fn forgotten_basis_fingerprint_hides_challenge_and_rationale_at_every_pin() {
    let f = Fixture::new();
    f.text("basis", "outside synthetic premise outside");
    let k = f.append(vec![
        Row::Anchor(Anchor {
            anchor_id: "basis-span".into(),
            revision_id: "basis".into(),
            start_byte: 8,
            end_byte: 25,
            quote_sha256: sha256(b"synthetic premise"),
        }),
        Row::MemoryItem(memory("erasable-target", "retire")),
        Row::MemoryItem(memory("left", "needle")),
        Row::MemoryItem(memory("right", "alternative")),
        Row::MemoryEdge(MemoryEdge {
            edge_id: "private-challenge".into(),
            from_id: "left".into(),
            to_id: "right".into(),
            edge_kind: MemoryEdgeKind::EvolvesChallenges,
            scope: "synthetic".into(),
            valid_from_utc_us: Some(100),
            valid_to_utc_us: None,
            authority_grade: AuthorityGrade::Owner,
            basis_anchor_id: Some("basis-span".into()),
            rationale: "private synthetic rationale".into(),
        }),
    ]);
    sync(&f, Known::Latest);
    let args = json!({"query":"needle"});
    assert_eq!(
        packet(&f, 110, Known::Latest, args.clone())["conflicts"][0]["edge_id"],
        "private-challenge"
    );
    let mut deny = rule("hard_forget", "memory_item", "erasable-target");
    deny.fingerprint_sha256 = Some(sha256(b"synthetic premise"));
    f.store.hard_forget(120, deny).unwrap();
    for pin in [Known::Seq(k.tx_seq), Known::Latest] {
        let result = packet(&f, 130, pin, args.clone());
        assert_eq!(result["conflicts"], json!([]));
        assert!(!result.to_string().contains("private synthetic rationale"));
        assert!(!result.to_string().contains("private-challenge"));
    }
}

#[test]
fn deep_packet_packs_distinct_centers_before_neighbors_and_skips_large_turns() {
    let f = Fixture::new();
    let filler = "a".repeat(1500);
    session(&f, "a", &[&filler, "needle oak", &filler]);
    session(&f, "b", &[&filler, "needle ash", &filler]);
    let overlap = occurrence("other-occ", "a", "needle oak");
    f.store
        .import_records(
            100,
            vec![RecordOccurrence {
                start_byte: 1501,
                end_byte: 1511,
                ..overlap
            }],
        )
        .unwrap();
    sync(&f, Known::Latest);
    let out = packet(
        &f,
        200,
        Known::Latest,
        json!({"query":"needle","mode":"deep","budget_bytes":3000}),
    );
    let turns = out["verbatim_evidence"].as_array().unwrap();
    assert_eq!(turns.len(), 2);
    assert!(turns.iter().all(|t| t["is_center"] == true));
    assert_ne!(turns[0]["revision_id"], turns[1]["revision_id"]);
    let huge = format!("needle {}", "cedar ".repeat(45_000));
    session(&f, "oversize", &[&huge]);
    sync(&f, Known::Latest);
    let out = packet(
        &f,
        200,
        Known::Latest,
        json!({"query":"needle","mode":"deep"}),
    );
    assert!(
        out["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["object_id"] == "oversize-0")
    );
    assert_eq!(out["coverage_receipt"]["truncated_by_budget"], true);
    assert!(
        out["verbatim_evidence"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["revision_id"] != "oversize")
    );
}

#[test]
fn packet_caps_missing_cortex_tail_and_omits_unrelated_fast_overview() {
    let f = Fixture::new();
    let side = f._temp.path("cortex.db");
    let lines = vec!["synthetic tail"; 100];
    session(&f, "dense", &lines);
    sync(&f, Known::Latest);
    let compile = |budget| {
        let q = serde_json::from_value(json!({"query":"unmatched","budget_bytes":budget})).unwrap();
        json!(
            f.store
                .compile_evidence_with_cortex(
                    i64::MAX,
                    Known::Latest,
                    &f.index,
                    &q,
                    None,
                    Some(&side),
                    None
                )
                .unwrap()
        )
    };
    let missing = compile(8000);
    assert_eq!(missing["cortex_overview"]["cortex_status"], "unavailable");
    assert_eq!(missing["uncompiled_tail"]["truncated"], true);
    assert!(
        missing["uncompiled_tail"]["occurrence_count"]
            .as_u64()
            .unwrap()
            < 100
    );
    for (id, date) in [
        ("older", "2025-01-01T00:00:00Z"),
        ("recent", "2026-12-01T00:00:00Z"),
    ] {
        f.text(id, id);
        let mut o = occurrence(id, id, id);
        o.observed_utc_us = Some(time(date).unwrap());
        f.store.import_records(100, vec![o]).unwrap();
    }
    f.store.cortex_sync(&side).unwrap();
    let recent = compile(8000);
    assert_eq!(recent["cortex_overview"]["nodes"], json!([]));
    assert!(
        serde_json::to_vec(&recent["cortex_overview"])
            .unwrap()
            .len()
            + serde_json::to_vec(&recent["uncompiled_tail"])
                .unwrap()
                .len()
            <= 2000
    );
}
