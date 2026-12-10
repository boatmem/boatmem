use super::*;
use boatmem_search::{EmbeddingClient, rebuild_with_embeddings, search_with_embeddings};
use rusqlite::Connection;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MODEL: &str = "synthetic-embeddings";
const QUERY: &str = "mending workshop";

struct Request {
    authorization: Option<String>,
    model: String,
    input: Vec<String>,
}

pub(super) struct Mock {
    url: String,
    requests: Arc<Mutex<Vec<Request>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Mock {
    pub(super) fn start() -> Self {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let requests = Arc::clone(&requests);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let Some(mut request) = server.recv_timeout(Duration::from_millis(25)).unwrap()
                    else {
                        continue;
                    };
                    assert_eq!(request.method(), &tiny_http::Method::Post);
                    assert_eq!(request.url(), "/v1/embeddings");
                    let authorization = request
                        .headers()
                        .iter()
                        .find(|header| header.field.equiv("Authorization"))
                        .map(|header| header.value.to_string());
                    let mut body = Vec::new();
                    request.as_reader().read_to_end(&mut body).unwrap();
                    let body: Value = strict_json(&body).unwrap();
                    let input: Vec<String> = serde_json::from_value(body["input"].clone()).unwrap();
                    let data: Vec<_> = input
                        .iter()
                        .enumerate()
                        .rev()
                        .map(|(index, text)| {
                            let vector = match text.as_str() {
                                "slow query" => {
                                    thread::sleep(Duration::from_millis(160));
                                    vec![40.0, 0.0, 0.0]
                                }
                                "invalid dimension" => vec![1.0, 2.0],
                                "invalid norm" => vec![0.0, 0.0, 0.0],
                                "uncommon" => vec![1.0, 1.0, 1.0],
                                "cabinet" => vec![1.0, 0.0, 0.0],
                                QUERY | "repair session" => vec![200.0, 0.0, 0.0],
                                "repair session restored" => vec![5.0, 0.0, 0.0],
                                "session pantry" => vec![1000.0, 9000.0, 0.0],
                                "ZQ675120" | "session pantry calibration" => vec![0.0, 10.0, 0.0],
                                "ZQ675120 calibrated receiver" => vec![0.0, 0.0, 10.0],
                                "cabinet inventory" => vec![0.0, 14.0, 0.0],
                                _ if text.contains("withdrawn phrase") => vec![90.0, 0.0, 0.0],
                                _ if text.starts_with("repair session") => vec![200.0, 0.0, 0.0],
                                _ if text.starts_with("session pantry\n") => vec![1.0, 9.0, 0.0],
                                _ if text.starts_with("cabinet inventory") => vec![0.0, 14.0, 0.0],
                                _ => vec![0.0, 0.0, 600.0],
                            };
                            json!({"index":index, "embedding":vector})
                        })
                        .collect();
                    requests.lock().unwrap().push(Request {
                        authorization,
                        model: body["model"].as_str().unwrap().into(),
                        input,
                    });
                    let response =
                        tiny_http::Response::from_string(json!({"data": data}).to_string());
                    let _ = request.respond(response);
                }
            })
        };
        Self {
            url,
            requests,
            stop,
            worker: Some(worker),
        }
    }

    pub(super) fn client(&self, timeout_ms: u64) -> EmbeddingClient {
        EmbeddingClient::new(&self.url, MODEL.into(), None, 2, timeout_ms).unwrap()
    }

    fn inputs(&self) -> Vec<Vec<String>> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| request.input.clone())
            .collect()
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
    }
}

fn hybrid(
    f: &Fixture,
    client: &EmbeddingClient,
    d: i64,
    query: Query<'_>,
) -> boatmem_search::Results {
    search_with_embeddings(
        &f.snap(d),
        &f.index,
        query,
        |seq| f.store.root_at(seq),
        Some(client),
    )
    .unwrap()
}

fn cli_search(f: &Fixture, query: &str, options: &[&str]) -> Value {
    let mut args = vec![
        "search",
        "--db",
        path(&f.db),
        "--index",
        path(&f.index),
        "--query",
        query,
    ];
    args.extend_from_slice(options);
    success(command(&args))
}

#[test]
fn cli_hybrid_normalizes_vectors_and_explains_both_rankings() {
    let f = Fixture::new();
    f.text("semantic", "repair session restored");
    f.text("unrelated", "session pantry");
    let mock = Mock::start();
    let output = cli()
        .args([
            "index",
            "rebuild",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
            "--embed-url",
            &format!("{}/v1/embeddings", mock.url),
            "--embed-model",
            MODEL,
            "--embed-api-key-env",
            "BOATMEM_TEST_EMBED_TOKEN",
            "--embed-batch-size",
            "2",
        ])
        .env("BOATMEM_TEST_EMBED_TOKEN", "synthetic-test-token")
        .output()
        .unwrap();
    success(output);
    {
        let requests = mock.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].input.len(), 2);
        assert_eq!(requests[0].model, MODEL);
        assert_eq!(
            requests[0].authorization.as_deref(),
            Some("Bearer synthetic-test-token")
        );
    }
    let options = ["--embed-url", &mock.url, "--embed-model", MODEL];
    let semantic = cli_search(&f, QUERY, &options);
    assert_eq!(semantic["search_mode"], "hybrid_rrf");
    assert_eq!(semantic["vector_status"], "ready");
    let hit = &semantic["hits"][0];
    assert_eq!(hit["revision_id"], "semantic");
    assert_eq!(hit["window_excerpt"], "repair session restored");
    assert_eq!(
        hit["score_breakdown"],
        json!({
            "rrf_score": 1.0 / 61.0, "lexical_rank": null, "vector_rank": 1,
            "vector_cosine": 1.0, "matched_terms": [], "missing_terms": ["mending", "workshop"], "coverage_ratio": 0.0,
            "bm25_score": 0.0, "lexical_coverage": 0.0, "route_taken": "hybrid_adaptive"
        })
    );
    let mixed = cli_search(&f, "repair session", &options);
    let score = &mixed["hits"][0]["score_breakdown"];
    assert_eq!(score["lexical_rank"], 1);
    assert_eq!(score["vector_rank"], 1);
    assert_eq!(score["rrf_score"], 3.0 / 61.0);
    assert_eq!(score["matched_terms"], json!(["repair", "session"]));
    let score = &mixed["hits"][1]["score_breakdown"];
    assert_eq!(score["rrf_score"], 3.0 / 62.0);
    assert_eq!(score["coverage_ratio"], 0.5);
    assert!((score["vector_cosine"].as_f64().unwrap() - 1.0_f64 / 82.0_f64.sqrt()).abs() < 1e-6);
    let strict = cli_search(
        &f,
        "repair session",
        &[options.as_slice(), &["--require-all-terms"]].concat(),
    );
    assert_eq!(strict["hits"].as_array().unwrap().len(), 1);
    let exact = cli_search(
        &f,
        QUERY,
        &[options.as_slice(), &["--exact-phrase"]].concat(),
    );
    assert_eq!(exact["hits"], json!([]));
}

#[test]
fn rebuild_reuses_content_cache_and_preserves_exact_utf8_chunk_receipts() {
    let f = Fixture::new();
    let raw = format!("{}\r\n\r\n{}", "月🙂".repeat(110), "字🙂".repeat(210));
    f.text("original", &raw);
    f.text("mirror", &raw);
    let mock = Mock::start();
    let client = mock.client(1000);
    let rebuild = || rebuild_with_embeddings(&f.snap(100), &f.index, Some(&client)).unwrap();
    let header = rebuild();
    let inputs = mock.inputs();
    assert!(inputs.len() > 1 && inputs.iter().all(|batch| batch.len() <= 2));
    let conn = Connection::open(&f.index).unwrap();
    let vector_meta: (String, String, usize, usize, usize, u64, String) = conn.query_row(
        "SELECT store_id,embedding_model,dimension,chunk_bytes,chunk_overlap_bytes,built_through_seq,prefix_root FROM projection_vector_meta", [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
    ).unwrap();
    assert_eq!(
        vector_meta,
        (
            header.store_id,
            MODEL.into(),
            3,
            900,
            150,
            header.built_through_seq,
            header.prefix_root
        )
    );
    let cache_count: usize = conn
        .query_row("SELECT count(*) FROM chunk_embeddings", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(cache_count, inputs.iter().map(Vec::len).sum::<usize>());
    let mut stmt = conn.prepare("SELECT start_byte,end_byte,text_sha256,norm_f32_le FROM vector_chunks ORDER BY revision_id,start_byte").unwrap();
    let mut rows = stmt.query([]).unwrap();
    let mut count = 0;
    while let Some(row) = rows.next().unwrap() {
        let start: usize = row.get(0).unwrap();
        let end: usize = row.get(1).unwrap();
        let digest: String = row.get(2).unwrap();
        let vector: Vec<u8> = row.get(3).unwrap();
        assert_eq!(sha256(raw.get(start..end).unwrap().as_bytes()), digest);
        assert_eq!(vector.len(), 12);
        let norm = vector
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes).powi(2))
            .sum::<f32>();
        assert!((norm - 1.0).abs() < 1e-6);
        count += 1;
    }
    assert_eq!(count, 2 * cache_count);
    rebuild();
    assert_eq!(
        mock.inputs(),
        inputs,
        "unchanged rebuild sent an embedding request"
    );
    f.text("new", "cabinet inventory");
    rebuild();
    assert_eq!(
        &mock.inputs()[inputs.len()..],
        &[vec!["cabinet inventory".to_owned()]]
    );
}

#[test]
fn embedding_outages_dimension_errors_and_identity_mismatch_degrade_to_lexical() {
    let f = Fixture::new();
    for (id, text) in [
        ("slow", "slow query notes"),
        ("invalid", "invalid dimension notes"),
        ("known", "repair session restored"),
    ] {
        f.text(id, text);
    }
    let mock = Mock::start();
    let client = mock.client(1000);
    rebuild_with_embeddings(&f.snap(100), &f.index, Some(&client)).unwrap();
    let query = |query| Query {
        query,
        ..Query::default()
    };
    let mismatch = hybrid(&f, &client, 100, query("invalid dimension"));
    assert_eq!(mismatch.search_mode, "lexical_only");
    assert_eq!(mismatch.vector_status, "degraded:embed_dimension");
    assert_eq!(mismatch.hits[0].revision_id, "invalid");
    let timeout = hybrid(&f, &mock.client(35), 100, query("slow query"));
    assert_eq!(timeout.search_mode, "lexical_only");
    assert_eq!(timeout.vector_status, "degraded:embed_timeout");
    assert_eq!(timeout.hits[0].revision_id, "slow");
    let other_model =
        EmbeddingClient::new(&mock.url, "another-model".into(), None, 2, 1000).unwrap();
    assert_eq!(
        hybrid(&f, &other_model, 100, query("repair")).vector_status,
        "degraded:vector_mismatch"
    );
    drop(mock);
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let offline_url = format!("http://{}", socket.local_addr().unwrap());
    drop(socket);
    let disconnected = EmbeddingClient::new(&offline_url, MODEL.into(), None, 2, 1000).unwrap();
    let offline = hybrid(&f, &disconnected, 100, query("repair"));
    assert_eq!(offline.search_mode, "lexical_only");
    assert_eq!(offline.vector_status, "degraded:embed_unavailable");
    assert_eq!(offline.hits[0].revision_id, "known");
    assert_eq!(offline.hits[0].score_breakdown.vector_rank, None);
    let disabled = cli_search(&f, "repair", &[]);
    assert_eq!(disabled["vector_status"], "disabled");
    let conn = Connection::open(&f.index).unwrap();
    conn.execute(
        "UPDATE projection_vector_meta SET prefix_root = 'different'",
        [],
    )
    .unwrap();
    assert_eq!(
        hybrid(&f, &client, 100, query("repair")).vector_status,
        "degraded:vector_mismatch"
    );
}

#[test]
fn failed_vector_rebuild_keeps_the_previous_projection() {
    let f = Fixture::new();
    f.text("original", "repair session restored");
    let mock = Mock::start();
    let client = mock.client(1000);
    let rebuild = || rebuild_with_embeddings(&f.snap(100), &f.index, Some(&client));
    rebuild().unwrap();
    let previous = fs::read(&f.index).unwrap();
    f.text("invalid", "invalid norm");
    assert_eq!(rebuild().unwrap_err().code, "EMBED_VECTOR");
    assert_eq!(fs::read(&f.index).unwrap(), previous);
    assert!(
        !fs::read_dir(f.index.parent().unwrap())
            .unwrap()
            .any(|entry| entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".boatmem-index-"))
    );
}

#[test]
fn hybrid_applies_both_watermarks_and_refills_after_retractions() {
    let f = Fixture::new();
    f.text("a", "withdrawn phrase A");
    f.text("b", "visible left\nwithdrawn phrase B\nvisible right");
    f.text("c", "session pantry");
    f.text("d", "cabinet inventory");
    f.text("tombstone-proof", "synthetic retraction notice");
    let hidden = "withdrawn phrase B";
    let start = "visible left\n".len();
    f.append(vec![Row::Anchor(Anchor {
        anchor_id: "hidden".into(),
        revision_id: "b".into(),
        start_byte: start,
        end_byte: start + hidden.len(),
        quote_sha256: sha256(hidden.as_bytes()),
    })]);
    let before = f.approval("initial", &["hidden"]).tx_seq;
    f.text("future", "repair session restored");
    let mock = Mock::start();
    let client = mock.client(1000);
    rebuild_with_embeddings(&f.snap(100), &f.index, Some(&client)).unwrap();
    f.tombstone("remove-a", revision("a"), 14);
    f.tombstone("remove-b", edge("initial", "hidden"), 14);
    let query = Query {
        query: QUERY,
        limit: 2,
        ..Query::default()
    };
    let first = hybrid(&f, &client, 14, query);
    assert_eq!(
        first
            .hits
            .iter()
            .map(|hit| hit.revision_id.as_str())
            .collect::<Vec<_>>(),
        ["future", "c"]
    );
    assert_eq!(first.hits[1].score_breakdown.vector_rank, Some(2));
    let second = hybrid(
        &f,
        &client,
        14,
        Query {
            offset: first.next_offset.unwrap(),
            ..query
        },
    );
    assert_eq!(
        second
            .hits
            .iter()
            .map(|hit| hit.revision_id.as_str())
            .collect::<Vec<_>>(),
        ["d", "tombstone-proof"]
    );
    assert_eq!(second.next_offset, None);
    let historical = hybrid(
        &f,
        &client,
        14,
        Query {
            mode: Mode::HistoricalEvidence,
            ..query
        },
    );
    assert!(
        historical
            .hits
            .iter()
            .all(|hit| !hit.window_excerpt.contains("withdrawn phrase"))
    );
    let older_valid = hybrid(&f, &client, 13, query);
    assert_eq!(older_valid.hits[0].revision_id, "a");
    let older_knowledge = f.store.snapshot(14, Known::Seq(before)).unwrap();
    let result = search_with_embeddings(
        &older_knowledge,
        &f.index,
        Query { limit: 10, ..query },
        |seq| f.store.root_at(seq),
        Some(&client),
    )
    .unwrap();
    assert_eq!(result.hits[0].revision_id, "a");
    assert!(!result.hits.iter().any(|hit| hit.revision_id == "future"));
}

#[test]
fn stdio_and_web_share_configured_aliases_and_per_request_expansion() {
    let f = Fixture::new();
    f.text("evidence", "laser ranging surface echo");
    f.text("pantry", "cabinet inventory");
    f.approval("first", &["evidence"]);
    let topic_key = "sample/topic 甲";
    f.append(vec![Row::Decision(Decision {
        decision_key: "other".into(),
        title: "Synthetic topic".into(),
        topic_key: topic_key.into(),
    })]);
    f.store
        .import_coverage(
            100,
            vec![CoverageRecord {
                coverage_id: "sample-coverage".into(),
                topic_key: DECISION.into(),
                source_scope: "telemetry".into(),
                expected_from_utc_us: 0,
                expected_to_utc_us: 10,
                covered_through_utc_us: Some(4),
                status: CoverageStatus::Partial,
                receipt: json!({"source":"synthetic"}),
            }],
        )
        .unwrap();
    let aliases = f.db.with_file_name("aliases.json");
    fs::write(&aliases, br#"{"probe": ["laser ranging"]}"#).unwrap();
    let mock = Mock::start();
    let client = mock.client(1000);
    rebuild_with_embeddings(&f.snap(100), &f.index, Some(&client)).unwrap();
    let lexical = cli_search(&f, "probe", &["--aliases-file", path(&aliases)]);
    assert_eq!(lexical["hits"][0]["revision_id"], "evidence");
    assert_eq!(cli_search(&f, "probe", &[])["hits"], json!([]));

    let args = json!({"query":"probe", "aliases":{"probe":["cabinet inventory"]}});
    let mut process = Process(
        cli()
            .args([
                "serve",
                "--db",
                path(&f.db),
                "--index",
                path(&f.index),
                "--stdio",
                "--aliases-file",
                path(&aliases),
            ])
            .env("BOATMEM_EMBED_URL", format!("{}/v1", mock.url))
            .env("BOATMEM_EMBED_MODEL", MODEL)
            .env("BOATMEM_EMBED_API_KEY", "synthetic-default-token")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdin = process.0.stdin.take().unwrap();
    let mut stdout = BufReader::new(process.0.stdout.take().unwrap());
    for message in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search","arguments":args}}),
    ] {
        writeln!(stdin, "{message}").unwrap();
        if message.get("id").is_some() {
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
            let value: Value = strict_json(line.as_bytes()).unwrap();
            if message["id"] == 2 {
                assert_alias_hits(&value["result"]["structuredContent"]);
            }
        }
    }
    assert_eq!(
        mock.requests
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .authorization
            .as_deref(),
        Some("Bearer synthetic-default-token")
    );

    // Explicit empty BOATMEM_EMBED_API_KEY must NOT fall back to legacy VERIMEM_EMBED_API_KEY.
    let no_auth = cli()
        .args([
            "search",
            "--db",
            path(&f.db),
            "--index",
            path(&f.index),
            "--query",
            "laser ranging",
            "--unit",
            "revision",
        ])
        .env("BOATMEM_EMBED_URL", format!("{}/v1", mock.url))
        .env("BOATMEM_EMBED_MODEL", MODEL)
        .env("BOATMEM_EMBED_API_KEY", "")
        .env("VERIMEM_EMBED_API_KEY", "legacy-secret-must-not-leak")
        .output()
        .unwrap();
    assert!(no_auth.status.success());
    assert_eq!(
        mock.requests
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .authorization
            .as_deref(),
        None
    );

    // Invalid or empty legacy VERIMEM_* config must fail with exit code 2 before opening the DB.
    let missing_db = f._temp.path("never-opened.db");
    for (env_key, env_val) in [
        ("VERIMEM_EMBED_DIMENSION", "abc"),
        ("VERIMEM_EMBED_DIMENSION", ""),
        ("VERIMEM_EMBED_DIMENSION", "0"),
        ("BOATMEM_EMBED_DIMENSION", "0"),
        ("VERIMEM_ALIASES_FILE", ""),
    ] {
        let bad = cli()
            .args([
                "search",
                "--db",
                path(&missing_db),
                "--index",
                path(&f.index),
                "--query",
                "test",
            ])
            .env(env_key, env_val)
            .output()
            .unwrap();
        assert_eq!(
            bad.status.code(),
            Some(2),
            "expected exit code 2 for {env_key}={env_val:?}, got {:?}: {}",
            bad.status.code(),
            String::from_utf8_lossy(&bad.stderr)
        );
    }

    let mut web = Process(
        cli()
            .args([
                "serve-web",
                "--db",
                path(&f.db),
                "--bind",
                "127.0.0.1:0",
                "--embed-url",
                &mock.url,
                "--embed-model",
                MODEL,
            ])
            .env("VERIMEM_ALIASES_FILE", &aliases)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut startup = String::new();
    BufReader::new(web.0.stderr.take().unwrap())
        .read_line(&mut startup)
        .unwrap();
    let origin = startup.trim().strip_prefix("Web review ").unwrap();
    let addr = origin.strip_prefix("http://").unwrap();
    let api = |route, body| {
        let response = http(addr, addr, route, body, Some(origin));
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        strict_json::<Value>(response.split_once("\r\n\r\n").unwrap().1.as_bytes()).unwrap()
    };
    let topics = api("/api/topics", None);
    assert_eq!(
        topics["topics"],
        json!([{"topic_key":topic_key,"decision_count":1},{"topic_key":DECISION,"decision_count":1}])
    );
    assert_eq!(
        api("/api/topics/sample%2Ftopic%20%E7%94%B2/compile", None)["manifest"]["topic_key"],
        topic_key
    );
    let point = json!({"valid_at_utc_us":"11"});
    let dossier = api("/api/topics/shipment/compile", Some(&point));
    assert_eq!(dossier["manifest"]["states"][0]["authorization"], "active");
    assert_eq!(
        dossier["manifest"]["evidence"][0]["quote"],
        "laser ranging surface echo"
    );
    assert_eq!(
        dossier["manifest"]["coverage_gaps"][0]["source_scope"],
        "telemetry"
    );
    assert_alias_hits(&api("/api/search", Some(&args)));
}

fn assert_alias_hits(result: &Value) {
    assert_eq!(result["search_mode"], "hybrid_rrf", "{result}");
    let hits = result["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    for hit in hits {
        assert_eq!(hit["score_breakdown"]["matched_terms"], json!(["probe"]));
        assert!(hit["score_breakdown"]["lexical_rank"].is_u64());
    }
}

#[test]
fn record_rrf_votes_once_and_invalidates_changed_deployments() {
    use boatmem_search::{QueryMode, search_records};
    let f = Fixture::new();
    let mut occurrences = vec![];
    for (id, text, record) in [
        ("a", "repair session restored", "shared"),
        ("b", "repair session restored", "shared"),
        ("c", "session pantry", "shared"),
        ("d", "cabinet inventory", "separate"),
    ] {
        f.text(id, text);
        occurrences.push(RecordOccurrence {
            occurrence_id: id.into(),
            record_id: record.into(),
            revision_id: id.into(),
            start_byte: 0,
            end_byte: text.len(),
            quote_sha256: sha256(text.as_bytes()),
            source_kind: "raw_record".into(),
            topics: vec![id.into()],
            speaker: None,
            stance: None,
            date_precision: None,
            observed_utc_us: None,
        });
    }
    f.store.import_records(100, occurrences).unwrap();
    let server = Mock::start();
    let client = server.client(1000).with_deployment_epoch("first".into());
    let snap = f.snap(100);
    rebuild_with_embeddings(&snap, &f.index, Some(&client)).unwrap();
    let q = Query {
        query: "repair session",
        ..Default::default()
    };
    let search = |c: Option<&EmbeddingClient>| {
        search_records(
            &snap,
            &f.index,
            q,
            QueryMode::Terms,
            None,
            |s| f.store.root_at(s),
            c,
        )
        .unwrap()
    };
    let hybrid = search(Some(&client));
    assert_eq!(hybrid.search_mode, "hybrid_rrf");
    let h = &hybrid.hits[0];
    assert_eq!((&*h.record_id, h.occurrence_count), ("shared", 3));
    assert_eq!(h.hit.score_breakdown.rrf_score, 3. / 61.);
    assert_eq!(h.hit.window_excerpt, "repair session restored");
    let second = server.client(1000).with_deployment_epoch("second".into());
    let calls = server.inputs().len();
    assert_eq!(
        search(Some(&second)).vector_status,
        "degraded:vector_mismatch"
    );
    assert_eq!(server.inputs().len(), calls);
    rebuild_with_embeddings(&snap, &f.index, Some(&second)).unwrap();
    assert!(server.inputs().len() > calls);
    drop(server);
    let offline = search(Some(&second));
    let lexical = search(None);
    assert_eq!(offline.search_mode, "lexical_only");
    assert_eq!(json!(offline.hits), json!(lexical.hits));
}

#[test]
fn auto_route_skips_embeddings_for_exact_ids_and_recovers_paraphrases() {
    use boatmem_search::{QueryMode, Route, search_records, sync_reader};
    let f = Fixture::new();
    f.text("exact", "ZQ675120 calibrated receiver");
    f.text("semantic", "repair session restored");
    f.text("noise", "session pantry calibration");
    let mock = Mock::start();
    let client = mock.client(1000);
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();
    let search = |query, route| {
        f.store
            .with_search_snapshot(100, Known::Latest, |r| {
                search_records(
                    r,
                    &f.index,
                    Query {
                        query,
                        route: Some(route),
                        ..Default::default()
                    },
                    QueryMode::Terms,
                    None,
                    |seq| r.root_at(seq),
                    Some(&client),
                )
            })
            .unwrap()
    };
    let calls = mock.inputs().len();
    let hit = search("ZQ675120", Route::Auto)
        .hits
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(hit.hit.revision_id, "exact");
    assert_eq!(
        hit.hit.score_breakdown.route_taken.as_deref(),
        Some("lexical_direct")
    );
    assert_eq!(mock.inputs().len(), calls);
    let hit = search("ZQ675120", Route::Hybrid)
        .hits
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(hit.hit.revision_id, "exact");
    assert_eq!(
        hit.hit.score_breakdown.route_taken.as_deref(),
        Some("hybrid_forced")
    );
    let hit = search(QUERY, Route::Auto).hits.into_iter().next().unwrap();
    assert_eq!(hit.hit.revision_id, "semantic");
    assert_eq!(
        hit.hit.score_breakdown.route_taken.as_deref(),
        Some("hybrid_adaptive")
    );
    let calls = mock.inputs().len();
    f.text("same-text", "repair session restored");
    let delta = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();
    assert_eq!(delta.delta_transactions, 1);
    assert_eq!(delta.status, "incremental");
    assert_eq!(
        mock.inputs().len(),
        calls,
        "reuse the same encoded chunk for a new unit"
    );
}

#[test]
fn workbench_auto_search_exposes_adaptive_evidence_route() {
    let f = Fixture::new();
    f.text("exact", "ZQ675120 calibrated receiver");
    f.text("semantic", "repair session restored");
    let mock = Mock::start();
    rebuild_with_embeddings(&f.snap(100), &f.index, Some(&mock.client(1000))).unwrap();
    let mut web = Process(
        cli()
            .args([
                "web",
                "--db",
                path(&f.db),
                "--bind",
                "127.0.0.1:0",
                "--embed-url",
                &mock.url,
                "--embed-model",
                MODEL,
            ])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut startup = String::new();
    BufReader::new(web.0.stderr.take().unwrap())
        .read_line(&mut startup)
        .unwrap();
    let origin = startup.trim().strip_prefix("Web review ").unwrap();
    let addr = origin.strip_prefix("http://").unwrap();
    for (query, mode, status, id) in [
        (
            "ZQ675120",
            "lexical_only",
            "skipped:lexical_direct",
            "exact",
        ),
        (QUERY, "hybrid_rrf", "ready", "semantic"),
    ] {
        let raw = http(
            addr,
            addr,
            "/api/workbench/unified_search",
            Some(&json!({"query":query})),
            Some(origin),
        );
        assert!(raw.contains("200 OK"), "{raw}");
        let result: Value = strict_json(raw.split_once("\r\n\r\n").unwrap().1.as_bytes()).unwrap();
        assert_eq!(result["evidence_search_mode"], mode, "{result}");
        assert_eq!(result["evidence_vector_status"], status);
        assert_eq!(result["evidence"][0]["revision_id"], id);
    }
}

#[test]
fn lexical_sync_on_vector_index_avoids_stale_vector_metadata() {
    use boatmem_search::{QueryMode, Route, search_records, sync_reader};
    let f = Fixture::new();
    f.text("first", "repair session restored");
    let mock = Mock::start();
    let client = mock.client(1000);
    let sync = |c: Option<&EmbeddingClient>| {
        f.store
            .with_search_snapshot(100, Known::Latest, |r| sync_reader(r, &f.index, c, false))
            .unwrap()
    };
    assert_eq!(sync(Some(&client)).status, "rebuilt");
    // Zero-delta lexical sync keeps existing vectors intact.
    assert_eq!(sync(None).status, "up_to_date");
    let ready = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            search_records(
                r,
                &f.index,
                Query {
                    query: QUERY,
                    route: Some(Route::Hybrid),
                    ..Default::default()
                },
                QueryMode::Terms,
                None,
                |s| r.root_at(s),
                Some(&client),
            )
        })
        .unwrap();
    assert_eq!(ready.vector_status, "ready");
    // A delta sync without embeddings must rebuild lexical-only rather than leaving stale vector metadata.
    f.text("second", "cabinet inventory");
    assert_eq!(sync(None).status, "rebuilt");
    let missing = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            search_records(
                r,
                &f.index,
                Query {
                    query: QUERY,
                    route: Some(Route::Hybrid),
                    ..Default::default()
                },
                QueryMode::Terms,
                None,
                |s| r.root_at(s),
                Some(&client),
            )
        })
        .unwrap();
    assert_eq!(missing.vector_status, "degraded:vector_missing");
    // Re-syncing with embeddings cleanly restores vectors.
    assert_eq!(sync(Some(&client)).status, "rebuilt");
}

fn memory_item(id: &str, title: &str, level: EpistemicLevel, scope: &str) -> MemoryItem {
    MemoryItem {
        envelope_version: None,
        input_blob_sha256: None,
        item_id: id.into(),
        kind: MemoryKind::Fact,
        subject_key: "workshop".into(),
        scope: scope.into(),
        title: title.into(),
        body_text: Some("fixture detail".into()),
        body_blob_sha256: None,
        epistemic_level: level,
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

#[test]
fn memory_docs_hybrid_rrf_on_facts_associations_and_workbench() {
    use boatmem_search::{FactFilters, QueryMode, Route, sync_reader};
    use boatmem_store::RememberInput;
    let f = Fixture::new();
    f.text("source-doc", "repair session notes");
    f.store
        .import_records(
            100,
            vec![RecordOccurrence {
                occurrence_id: "occ:mem-1".into(),
                record_id: "rec:mem-1".into(),
                revision_id: "source-doc".into(),
                start_byte: 0,
                end_byte: 14,
                quote_sha256: sha256(b"repair session"),
                source_kind: "note".into(),
                topics: vec!["workshop".into()],
                speaker: None,
                stance: None,
                date_precision: None,
                observed_utc_us: None,
            }],
        )
        .unwrap();
    f.store
        .remember(
            100,
            RememberInput {
                item: Some(memory_item(
                    "mem:attributed",
                    "repair session",
                    EpistemicLevel::Attributed,
                    "personal",
                )),
                evidence: vec![ItemEvidence {
                    item_id: "mem:attributed".into(),
                    anchor_id: None,
                    occurrence_id: Some("occ:mem-1".into()),
                    role: ItemEvidenceRole::Primary,
                    source_family_hash: sha256(b"synthetic"),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    f.store
        .remember(
            100,
            RememberInput {
                item: Some(memory_item(
                    "mem:hearsay",
                    "repair session",
                    EpistemicLevel::Hearsay,
                    "external",
                )),
                ..Default::default()
            },
        )
        .unwrap();
    f.store
        .remember(
            100,
            RememberInput {
                item: Some(memory_item(
                    "mem:other",
                    "cabinet inventory",
                    EpistemicLevel::Attributed,
                    "personal",
                )),
                ..Default::default()
            },
        )
        .unwrap();

    let mock = Mock::start();
    let client = mock.client(1000);
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();

    let before_fusion = mock.inputs().len();
    let fused = success(command(&[
        "search",
        "--db",
        path(&f.db),
        "--index",
        path(&f.index),
        "--channel",
        "fused",
        "--query",
        QUERY,
        "--embed-url",
        &mock.url,
        "--embed-model",
        MODEL,
    ]));
    assert_eq!(&mock.inputs()[before_fusion..], &[vec![QUERY.to_string()]]);
    assert_eq!(fused["vector_status"], "ready");
    let rows = fused["hits"].as_array().unwrap();
    let attributed = rows
        .iter()
        .find(|h| h["object_id"] == "mem:attributed")
        .unwrap();
    assert_eq!(
        attributed["source_channels"],
        json!(["facts", "associations"])
    );
    assert_eq!(attributed["score_breakdown"]["facts_rank"], 1);
    let rumor = rows
        .iter()
        .find(|h| h["object_id"] == "mem:hearsay")
        .unwrap();
    assert_eq!(rumor["source_channels"], json!(["associations"]));
    assert_eq!(rumor["epistemic_level"], "hearsay");
    assert!(rumor["score_breakdown"]["facts_rank"].is_null());
    let denied = command(&[
        "search",
        "--db",
        path(&f.db),
        "--index",
        path(&f.index),
        "--channel",
        "fused",
        "--query",
        QUERY,
        "--require-evidence",
    ]);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("requires the facts channel"));

    // Paraphrase query ("mending workshop") matches no lexical terms in "repair session",
    // yet hybrid RRF recalls the attributed memory on facts and both memories on associations.
    let facts_res = f
        .store
        .search_facts_with_embeddings(
            100,
            Known::Latest,
            &f.index,
            Query {
                query: QUERY,
                route: Some(Route::Auto),
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters {
                require_evidence: true,
                ..Default::default()
            },
            Some(&client),
        )
        .unwrap();
    assert_eq!(facts_res.search_mode, "hybrid_rrf");
    assert_eq!(facts_res.vector_status, "ready");
    assert_eq!(facts_res.hits[0].object_id, "mem:attributed");
    assert!(facts_res.hits.iter().all(|h| h.object_id != "mem:hearsay"));

    // Strict require_all_terms skips semantic expansion on Route::Auto.
    let strict_facts = f
        .store
        .search_facts_with_embeddings(
            100,
            Known::Latest,
            &f.index,
            Query {
                query: QUERY,
                route: Some(Route::Auto),
                require_all_terms: true,
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            Some(&client),
        )
        .unwrap();
    assert_eq!(strict_facts.search_mode, "lexical_only");
    assert_eq!(strict_facts.vector_status, "skipped:require_all_terms");

    let assoc_res = f
        .store
        .search_associations_with_embeddings(
            100,
            Known::Latest,
            &f.index,
            Query {
                query: QUERY,
                route: Some(Route::Hybrid),
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            Some(&client),
        )
        .unwrap();
    assert_eq!(assoc_res.search_mode, "hybrid_rrf");
    assert_eq!(assoc_res.vector_status, "ready");
    let assoc_ids: Vec<_> = assoc_res
        .hits
        .iter()
        .map(|h| h.object_id.as_str())
        .collect();
    assert!(assoc_ids.contains(&"mem:attributed"));
    assert!(assoc_ids.contains(&"mem:hearsay"));

    // Workbench unified_search ranks memories via hybrid associations when embeddings are configured.
    let mut web = Command::new(BIN)
        .args([
            "web",
            "--db",
            f.db.to_str().unwrap(),
            "--index",
            f.index.to_str().unwrap(),
            "--bind",
            "127.0.0.1:0",
            "--read-only",
            "--embed-url",
            &mock.url,
            "--embed-model",
            MODEL,
        ])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut startup = String::new();
    BufReader::new(web.stderr.take().unwrap())
        .read_line(&mut startup)
        .unwrap();
    let origin = startup.trim().strip_prefix("Web review ").unwrap();
    let addr = origin.strip_prefix("http://").unwrap();
    let raw = http(
        addr,
        addr,
        "/api/workbench/unified_search",
        Some(&json!({"query": QUERY})),
        Some(origin),
    );
    let _ = web.kill();
    let _ = web.wait();
    assert!(raw.starts_with("HTTP/1.1 200"), "{raw}");
    let unified: Value = strict_json(raw.split_once("\r\n\r\n").unwrap().1.as_bytes()).unwrap();
    assert_eq!(unified["memories_search_mode"], "hybrid_rrf");
    let mem_cards = unified["memories"].as_array().unwrap();
    let mem_ids: Vec<_> = mem_cards
        .iter()
        .filter_map(|m| m["item_id"].as_str())
        .collect();
    assert!(mem_ids.contains(&"mem:attributed"));
    for card in mem_cards {
        assert!(
            card.get("body_excerpt").is_some(),
            "missing body_excerpt: {card}"
        );
        assert!(card.get("body_text").is_none(), "leaked body_text: {card}");
        assert!(card.get("author").is_none(), "leaked author: {card}");
    }

    // Forced route=hybrid must still obey require_all_terms and exact_phrase on both channels.
    for (req_all, exact) in [(true, false), (false, true)] {
        let f_strict = f
            .store
            .search_facts_with_embeddings(
                100,
                Known::Latest,
                &f.index,
                Query {
                    query: QUERY,
                    route: Some(Route::Hybrid),
                    require_all_terms: req_all,
                    exact_phrase: exact,
                    ..Default::default()
                },
                QueryMode::Natural,
                FactFilters::default(),
                Some(&client),
            )
            .unwrap();
        assert!(
            f_strict.hits.is_empty(),
            "forced hybrid leaked unmatched fact"
        );
        let a_strict = f
            .store
            .search_associations_with_embeddings(
                100,
                Known::Latest,
                &f.index,
                Query {
                    query: QUERY,
                    route: Some(Route::Hybrid),
                    require_all_terms: req_all,
                    exact_phrase: exact,
                    ..Default::default()
                },
                QueryMode::Natural,
                FactFilters::default(),
                Some(&client),
            )
            .unwrap();
        assert!(
            a_strict.hits.is_empty(),
            "forced hybrid leaked unmatched association"
        );
    }

    // Offline embedding endpoint degrades gracefully to lexical_only without errors.
    drop(mock);
    let offline_facts = f
        .store
        .search_facts_with_embeddings(
            100,
            Known::Latest,
            &f.index,
            Query {
                query: QUERY,
                route: Some(Route::Auto),
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            Some(&client),
        )
        .unwrap();
    assert_eq!(offline_facts.search_mode, "lexical_only");
    assert!(offline_facts.vector_status.starts_with("degraded:"));
    let offline_assoc = f
        .store
        .search_associations_with_embeddings(
            100,
            Known::Latest,
            &f.index,
            Query {
                query: QUERY,
                route: Some(Route::Auto),
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            Some(&client),
        )
        .unwrap();
    assert_eq!(offline_assoc.search_mode, "lexical_only");
    assert!(offline_assoc.vector_status.starts_with("degraded:"));
}

#[test]
fn memory_docs_v2_to_v4_upgrade_reuses_unit_embeddings_and_incremental_sync_embeds_new() {
    use boatmem_search::{FactFilters, QueryMode, Route, sync_reader};
    use boatmem_store::RememberInput;
    let f = Fixture::new();
    f.text("unit-1", "cabinet inventory");
    let mock = Mock::start();
    let client = mock.client(1000);
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();
    // Simulate a live v2 vector index before adding memories.
    {
        let conn = Connection::open(&f.index).unwrap();
        conn.execute("UPDATE projection_vector_meta SET index_schema=2", [])
            .unwrap();
        conn.execute("DROP TABLE memory_chunks", []).unwrap();
    }
    let before_calls = mock.inputs().len();
    f.store
        .remember(
            100,
            RememberInput {
                item: Some(memory_item(
                    "mem:first",
                    "repair session",
                    EpistemicLevel::Attributed,
                    "personal",
                )),
                ..Default::default()
            },
        )
        .unwrap();
    let report = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();
    assert_eq!(report.status, "rebuilt");
    let new_inputs: Vec<_> = mock
        .inputs()
        .into_iter()
        .skip(before_calls)
        .flatten()
        .collect();
    assert_eq!(
        new_inputs,
        vec!["repair session\nfixture detail".to_owned()]
    );
    let conn = Connection::open(&f.index).unwrap();
    let schema: u32 = conn
        .query_row("SELECT index_schema FROM projection_vector_meta", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(schema, 4);
    drop(conn);

    // Next memory embeds incrementally without full rebuild.
    f.store
        .remember(
            101,
            RememberInput {
                item: Some(memory_item(
                    "mem:second",
                    "repair session restored",
                    EpistemicLevel::Attributed,
                    "personal",
                )),
                ..Default::default()
            },
        )
        .unwrap();
    let inc = f
        .store
        .with_search_snapshot(101, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();
    assert_eq!(inc.status, "incremental");
    let found = f
        .store
        .search_facts_with_embeddings(
            101,
            Known::Latest,
            &f.index,
            Query {
                query: QUERY,
                route: Some(Route::Auto),
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            Some(&client),
        )
        .unwrap();
    let ids: Vec<_> = found.hits.iter().map(|h| h.object_id.as_str()).collect();
    assert!(ids.contains(&"mem:first") && ids.contains(&"mem:second"));
}

#[test]
fn hard_forget_purges_memory_chunks_and_orphan_embeddings() {
    use boatmem_search::{FactFilters, QueryMode, Route, sync_reader};
    use boatmem_store::RememberInput;
    let f = Fixture::new();
    let canary = "withdrawn phrase memory";
    f.store
        .remember(
            100,
            RememberInput {
                item: Some(memory_item(
                    "mem:secret",
                    canary,
                    EpistemicLevel::Attributed,
                    "personal",
                )),
                ..Default::default()
            },
        )
        .unwrap();
    let mock = Mock::start();
    let client = mock.client(1000);
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();
    let digest = sha256(format!("{canary}\nfixture detail").as_bytes());
    let counts = || -> (i64, i64) {
        let conn = Connection::open(&f.index).unwrap();
        let mc: i64 = conn
            .query_row(
                "SELECT count(*) FROM memory_chunks WHERE text_sha256=?",
                [&digest],
                |r| r.get(0),
            )
            .unwrap();
        let ce: i64 = conn
            .query_row(
                "SELECT count(*) FROM chunk_embeddings WHERE text_sha256=?",
                [&digest],
                |r| r.get(0),
            )
            .unwrap();
        (mc, ce)
    };
    assert_eq!(counts(), (1, 1));
    f.store
        .hard_forget(
            101,
            ForgetRule {
                forget_id: "fg:mem-secret".into(),
                mode: "hard_forget".into(),
                target_kind: "memory_item".into(),
                target_key: "mem:secret".into(),
                fingerprint_sha256: None,
                reason: "erase test".into(),
                authority: "owner".into(),
            },
        )
        .unwrap();
    f.store
        .with_search_snapshot(101, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();
    assert_eq!(counts(), (0, 0));
    let after = f
        .store
        .search_facts_with_embeddings(
            101,
            Known::Latest,
            &f.index,
            Query {
                query: QUERY,
                route: Some(Route::Auto),
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            Some(&client),
        )
        .unwrap();
    assert!(after.hits.is_empty());
}

#[test]
fn memory_hybrid_prevents_starvation_pagination_drift_and_lexical_rank_truncation() {
    use boatmem_search::{FactFilters, QueryMode, Route, sync_reader};
    use boatmem_store::RememberInput;
    let f = Fixture::new();

    // 85 expired or out-of-scope high-cosine memories ahead of 1 eligible semantic match.
    for i in 0..85 {
        let mut item = memory_item(
            &format!("mem:ineligible-{i:03}"),
            "repair session",
            EpistemicLevel::Attributed,
            if i % 2 == 0 {
                "other-scope"
            } else {
                "personal"
            },
        );
        if i % 2 == 1 {
            item.expires_utc_us = Some(50);
        }
        f.store
            .remember(
                100,
                RememberInput {
                    item: Some(item),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    for i in 0..10 {
        let item = memory_item(
            &format!("mem:z-page-{i}"),
            "repair session",
            EpistemicLevel::Attributed,
            "personal",
        );
        f.store
            .remember(
                100,
                RememberInput {
                    item: Some(item),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    // 25 lexically matching memories for "cabinet" plus 1 semantic+lexical memory ranked >21 lexically.
    for i in 0..25 {
        let mut item = memory_item(
            &format!("mem:lex-{i:02}"),
            "cabinet inventory",
            EpistemicLevel::Attributed,
            "personal",
        );
        item.body_text = Some("cabinet cabinet cabinet".into());
        f.store
            .remember(
                100,
                RememberInput {
                    item: Some(item),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    // Dual-modality winner: matches "cabinet" once (lower lexical BM25 -> rank > 21)
    // AND starts with "repair session" (semantic rank 1 for QUERY).
    let mut dual = memory_item(
        "mem:dual-winner",
        "repair session",
        EpistemicLevel::Attributed,
        "personal",
    );
    dual.body_text = Some("cabinet note".into());
    f.store
        .remember(
            100,
            RememberInput {
                item: Some(dual),
                ..Default::default()
            },
        )
        .unwrap();

    let mock = Mock::start();
    let client = mock.client(1000);
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();

    // 1. Ineligible expired/out-of-scope vectors never starve the eligible semantic match.
    let f_hit = f
        .store
        .search_facts_with_embeddings(
            100,
            Known::Latest,
            &f.index,
            Query {
                query: QUERY,
                limit: 1,
                route: Some(Route::Auto),
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters {
                scope: Some("personal"),
                ..Default::default()
            },
            Some(&client),
        )
        .unwrap();
    assert_eq!(f_hit.hits.len(), 1);
    assert_eq!(f_hit.hits[0].object_id, "mem:dual-winner");

    // 2. Facts pagination is strictly invariant across offsets (no duplicate hits across pages).
    let mut paged = Vec::new();
    for offset in 0..10 {
        let page = f
            .store
            .search_facts_with_embeddings(
                100,
                Known::Latest,
                &f.index,
                Query {
                    query: QUERY,
                    limit: 1,
                    offset,
                    route: Some(Route::Auto),
                    ..Default::default()
                },
                QueryMode::Natural,
                FactFilters {
                    scope: Some("personal"),
                    ..Default::default()
                },
                Some(&client),
            )
            .unwrap();
        assert_eq!(page.hits.len(), 1);
        paged.push(page.hits[0].object_id.clone());
    }
    let unique: std::collections::BTreeSet<_> = paged.iter().collect();
    assert_eq!(unique.len(), paged.len(), "pagination drift: {paged:?}");

    // 3. Associations retains lexical rank >21 before RRF so dual-modality seed wins #1.
    let assoc = f
        .store
        .search_associations_with_embeddings(
            100,
            Known::Latest,
            &f.index,
            Query {
                query: "cabinet",
                limit: 5,
                route: Some(Route::Auto),
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters {
                scope: Some("personal"),
                ..Default::default()
            },
            Some(&client),
        )
        .unwrap();
    assert_eq!(assoc.search_mode, "hybrid_rrf");
    assert!(assoc.truncated);
    assert!(
        assoc.hits.iter().any(|h| h.object_id == "mem:dual-winner"),
        "expected dual-modality memory in top 5: {:?}",
        assoc.hits.iter().map(|h| &h.object_id).collect::<Vec<_>>()
    );
}

#[test]
fn historical_known_seq_excludes_post_watermark_commitment_condition_vectors() {
    use boatmem_search::{FactFilters, QueryMode, Route, sync_reader};
    use boatmem_store::RememberInput;
    let f = Fixture::new();
    let mut item = memory_item(
        "mem:commit-1",
        "neutral milestone",
        EpistemicLevel::Attributed,
        "personal",
    );
    item.kind = MemoryKind::Commitment;
    item.subject_key = "milestone".into();
    let first = f
        .store
        .remember(
            100,
            RememberInput {
                item: Some(item),
                commitment: Some(Commitment {
                    body_blob_sha256: None,
                    item_id: "mem:commit-1".into(),
                    promisor_entity_id: "owner".into(),
                    promisee_entity_id: "partner".into(),
                    matter_key: "milestone".into(),
                    condition_text: Some("initial terms".into()),
                    due_utc_us: Some(500),
                    fulfillment_status: FulfillmentStatus::Proposed,
                    status_anchor_id: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let before_update_seq = first.tx_seq;

    // Append a later commitment update whose text triggers the Mock semantic vector.
    f.store
        .remember(
            110,
            RememberInput {
                commitment_update: Some(CommitmentUpdate {
                    body_blob_sha256: None,
                    update_id: "upd:1".into(),
                    item_id: "mem:commit-1".into(),
                    fulfillment_status: FulfillmentStatus::Committed,
                    condition_text: Some("withdrawn phrase later update".into()),
                    due_utc_us: Some(500),
                    status_anchor_id: None,
                    actor: "owner".into(),
                    rationale: "updated condition".into(),
                }),
                ..Default::default()
            },
        )
        .unwrap();

    let mock = Mock::start();
    let client = mock.client(1000);
    // Full rebuild at latest head: memory_docs.changed_seq must reflect the commitment update tx_seq.
    f.store
        .with_search_snapshot(120, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), true)
        })
        .unwrap();

    // Historical query pinned BEFORE the commitment update must not be seeded by future text.
    let hist = f
        .store
        .search_facts_with_embeddings(
            105,
            Known::Seq(before_update_seq),
            &f.index,
            Query {
                query: QUERY,
                route: Some(Route::Auto),
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            Some(&client),
        )
        .unwrap();
    assert!(
        hist.hits.iter().all(|h| h.object_id != "mem:commit-1"),
        "historical search leaked post-watermark commitment vector: {:?}",
        hist.hits
    );

    // Current query at latest head DOES recall it semantically.
    let latest = f
        .store
        .search_facts_with_embeddings(
            120,
            Known::Latest,
            &f.index,
            Query {
                query: QUERY,
                route: Some(Route::Auto),
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            Some(&client),
        )
        .unwrap();
    assert!(latest.hits.iter().any(|h| h.object_id == "mem:commit-1"));
}

#[test]
fn rerank_reorders_facts_and_associations_while_preserving_invariants() {
    use boatmem_search::{FactFilters, QueryMode, RerankClient, sync_reader};
    use boatmem_store::RememberInput;
    use std::sync::{Arc, Mutex};

    struct RerankMock {
        url: String,
        seen_docs: Arc<Mutex<Vec<Vec<String>>>>,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }
    impl RerankMock {
        fn start(expected_auth: Option<&str>) -> Self {
            let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let url = format!("http://{}", server.server_addr());
            let seen_docs = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let seen_c = Arc::clone(&seen_docs);
            let stop_c = Arc::clone(&stop);
            let auth = expected_auth.map(str::to_owned);
            let handle = thread::spawn(move || {
                while !stop_c.load(Ordering::Relaxed) {
                    let Ok(Some(mut req)) = server.recv_timeout(Duration::from_millis(20)) else {
                        continue;
                    };
                    if let Some(expected) = &auth {
                        let ok = req.headers().iter().any(|h| {
                            h.field.equiv("Authorization") && h.value.as_str() == expected
                        });
                        if !ok {
                            let _ = req.respond(
                                tiny_http::Response::from_string("{}").with_status_code(401),
                            );
                            continue;
                        }
                    }
                    let mut body = String::new();
                    let _ = req.as_reader().read_to_string(&mut body);
                    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
                    let docs: Vec<String> = v["documents"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|d| d.as_str().unwrap().to_owned())
                        .collect();
                    let results: Vec<serde_json::Value> = docs
                        .iter()
                        .enumerate()
                        .map(|(i, d)| {
                            let score = if d.contains("GOLD_TARGET_SIGNAL") {
                                0.99
                            } else if d.contains("SECOND_TARGET_SIGNAL") {
                                0.77
                            } else {
                                0.01 + (i as f64) * 1e-5
                            };
                            serde_json::json!({"index": i, "relevance_score": score})
                        })
                        .collect();
                    seen_c.lock().unwrap().push(docs);
                    let resp = serde_json::json!({"model": "mock-rerank", "results": results});
                    let _ = req.respond(tiny_http::Response::from_string(resp.to_string()));
                }
            });
            Self {
                url,
                seen_docs,
                stop,
                handle: Some(handle),
            }
        }
    }
    impl Drop for RerankMock {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    let f = Fixture::new();
    let put = |id: &str, body: &str, epistemic: EpistemicLevel, ts: i64| -> u64 {
        let item = memory_item(id, body, epistemic, "personal");
        f.store
            .remember(
                ts,
                RememberInput {
                    item: Some(item),
                    ..Default::default()
                },
            )
            .unwrap()
            .tx_seq
    };
    // Insert 24 active attributed facts matching "dietary", putting GOLD_TARGET_SIGNAL oldest so lexical puts it past #20.
    put(
        "mem:gold",
        "dietary preference GOLD_TARGET_SIGNAL celiac gluten-free",
        EpistemicLevel::Attributed,
        100,
    );
    put(
        "mem:second",
        "dietary preference SECOND_TARGET_SIGNAL dairy-free",
        EpistemicLevel::Attributed,
        101,
    );
    for i in 0..22 {
        put(
            &format!("mem:fill-{i:02}"),
            &format!("dietary routine filler item {i}"),
            EpistemicLevel::Attributed,
            102 + i as i64,
        );
    }
    // Add a hearsay item containing GOLD_TARGET_SIGNAL that MUST NOT appear on facts channel.
    let before_future = put(
        "mem:hearsay",
        "dietary rumor GOLD_TARGET_SIGNAL untrusted hearsay",
        EpistemicLevel::Hearsay,
        150,
    );
    // Add a future fact after before_future that MUST NOT leak at Known::Seq(before_future).
    put(
        "mem:future",
        "dietary GOLD_TARGET_SIGNAL future secret",
        EpistemicLevel::Attributed,
        200,
    );
    f.store
        .with_search_snapshot(200, Known::Latest, |r| sync_reader(r, &f.index, None, true))
        .unwrap();

    let rmock = RerankMock::start(Some("Bearer secret-tok"));
    let rr = RerankClient::new(
        &rmock.url,
        "mock-rerank".into(),
        Some("secret-tok".into()),
        32,
        5_000,
    )
    .unwrap();

    // 1. Facts rerank at historical known_seq promotes mem:gold to #1, mem:second to #2, excludes hearsay & future.
    let p1 = f
        .store
        .search_facts_with_reranker(
            150,
            Known::Seq(before_future),
            &f.index,
            Query {
                query: "dietary",
                limit: 1,
                offset: 0,
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            None,
            Some(&rr),
        )
        .unwrap();
    assert_eq!(p1.rerank_status.as_deref(), Some("ready"));
    assert_eq!(p1.hits[0].object_id, "mem:gold");
    let p2 = f
        .store
        .search_facts_with_reranker(
            150,
            Known::Seq(before_future),
            &f.index,
            Query {
                query: "dietary",
                limit: 1,
                offset: 1,
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            None,
            Some(&rr),
        )
        .unwrap();
    assert_eq!(p2.hits[0].object_id, "mem:second");
    // Ensure hearsay and future were never even sent to the reranker!
    {
        let seen = rmock.seen_docs.lock().unwrap();
        assert!(
            seen.iter()
                .flatten()
                .all(|d| !d.contains("untrusted hearsay") && !d.contains("future secret")),
            "ineligible docs leaked to reranker"
        );
    }

    // 2. Associations rerank expands seed pool beyond MAX_SEEDS=20 and promotes mem:gold (#24 lexically) to top 2!
    let assoc = f
        .store
        .search_associations_with_reranker(
            150,
            Known::Seq(before_future),
            &f.index,
            Query {
                query: "dietary",
                limit: 5,
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            None,
            Some(&rr),
        )
        .unwrap();
    assert_eq!(assoc.rerank_status.as_deref(), Some("ready"));
    assert!(
        assoc.hits[0].object_id == "mem:gold" || assoc.hits[0].object_id == "mem:hearsay",
        "expected reranked top hit, got {:?}",
        assoc.hits[0].object_id
    );
    assert!(assoc.hits.iter().take(2).any(|h| h.object_id == "mem:gold"));

    // 3. Graceful degradation on bad auth / HTTP error
    let bad_rr = RerankClient::new(
        &rmock.url,
        "mock-rerank".into(),
        Some("wrong-tok".into()),
        32,
        2_000,
    )
    .unwrap();
    let degraded = f
        .store
        .search_facts_with_reranker(
            150,
            Known::Seq(before_future),
            &f.index,
            Query {
                query: "dietary",
                limit: 3,
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            None,
            Some(&bad_rr),
        )
        .unwrap();
    assert_eq!(
        degraded.rerank_status.as_deref(),
        Some("degraded:rerank_http")
    );
    assert_eq!(degraded.hits.len(), 3);
    assert_eq!(
        degraded.next_offset, None,
        "degraded page 1 must suppress next_offset to avoid cross-page drift"
    );

    let fuse = |rr: &RerankClient, offset| {
        f.store
            .with_search_snapshot(150, Known::Seq(before_future), |r| {
                r.search_fused(
                    &f.index,
                    Query {
                        query: "dietary",
                        limit: 1,
                        offset,
                        ..Default::default()
                    },
                    QueryMode::Natural,
                    FactFilters::default(),
                    None,
                    Some(rr),
                )
            })
    };
    let before = rmock.seen_docs.lock().unwrap().len();
    let result = fuse(&rr, 0).unwrap();
    assert_eq!(result.rerank_status.as_deref(), Some("ready"));
    assert_eq!(result.hits[0].score_breakdown.rerank_score, Some(0.99));
    {
        let calls = rmock.seen_docs.lock().unwrap();
        assert_eq!(calls.len(), before + 1);
        let q = Query {
            query: "dietary",
            limit: 100,
            ..Default::default()
        };
        let facts = f
            .store
            .search_facts(
                150,
                Known::Seq(before_future),
                &f.index,
                q,
                QueryMode::Natural,
                FactFilters::default(),
            )
            .unwrap();
        let associations = f
            .store
            .search_associations(
                150,
                Known::Seq(before_future),
                &f.index,
                q,
                QueryMode::Natural,
                FactFilters::default(),
            )
            .unwrap();
        let union: std::collections::BTreeSet<_> = facts
            .hits
            .iter()
            .map(|h| &h.object_id)
            .chain(associations.hits.iter().map(|h| &h.object_id))
            .collect();
        assert_eq!(calls[before].len(), union.len());
        assert!(calls[before].iter().all(|d| !d.contains("future secret")));
    }
    let degraded = fuse(&bad_rr, 0).unwrap();
    assert_eq!(
        degraded.rerank_status.as_deref(),
        Some("degraded:rerank_http")
    );
    assert_eq!(degraded.next_offset, None);
    assert!(degraded.hits[0].score_breakdown.rerank_score.is_none());
    assert_eq!(fuse(&bad_rr, 1).unwrap_err().code, "RERANK_UNAVAILABLE");
    let seq = before_future.to_string();
    let args = [
        "compile-evidence",
        "--db",
        path(&f.db),
        "--index",
        path(&f.index),
        "--known-seq",
        &seq,
        "--query",
        "dietary",
        "--limit",
        "2",
        "--rerank-url",
        &rmock.url,
        "--rerank-model",
        "mock-rerank",
        "--rerank-top-n",
        "32",
        "--rerank-api-key-env",
        "BOATMEM_SYNTHETIC_RERANK_KEY",
    ];
    let packet = success(
        cli()
            .env("BOATMEM_SYNTHETIC_RERANK_KEY", "secret-tok")
            .args(args)
            .output()
            .unwrap(),
    );
    assert_eq!(packet["hits"][0]["object_id"], "mem:gold");
    let receipt = &packet["coverage_receipt"];
    assert_eq!(receipt["search_mode"], "lexical_only");
    assert_eq!(receipt["vector_status"], "disabled");
    assert_eq!(receipt["rerank_status"], "ready");
    let mcp = p2::serve_mcp_options(
        &f,
        "agent",
        &[
            json!({"name":"compile_evidence_packet","arguments":{"query":"dietary","known_seq":before_future}}),
        ],
        &["--rerank-url", &rmock.url, "--rerank-model", "mock-rerank"],
    );
    assert_eq!(
        mcp[2]["result"]["structuredContent"]["coverage_receipt"]["rerank_status"],
        "degraded:rerank_http"
    );
    // 4. Paginated continuation (offset > 0) must fail closed when reranker is unavailable
    let err_facts = f
        .store
        .search_facts_with_reranker(
            150,
            Known::Seq(before_future),
            &f.index,
            Query {
                query: "dietary",
                limit: 1,
                offset: 1,
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            None,
            Some(&bad_rr),
        )
        .unwrap_err();
    assert_eq!(err_facts.code, "RERANK_UNAVAILABLE");

    let err_assoc = f
        .store
        .search_associations_with_reranker(
            150,
            Known::Seq(before_future),
            &f.index,
            Query {
                query: "dietary",
                limit: 1,
                offset: 1,
                ..Default::default()
            },
            QueryMode::Natural,
            FactFilters::default(),
            None,
            Some(&bad_rr),
        )
        .unwrap_err();
    assert_eq!(err_assoc.code, "RERANK_UNAVAILABLE");
}

#[test]
fn concurrent_hard_forget_blocks_outbound_rerank_disclosure() {
    rerank_disclosure_race(false);
}
#[test]
fn concurrent_hard_forget_blocks_fused_rerank_disclosure() {
    rerank_disclosure_race(true);
}
fn rerank_disclosure_race(fused: bool) {
    use boatmem_search::{
        EmbeddingClient, FactFilters, QueryMode, RerankClient, Route, sync_reader,
    };
    use boatmem_store::RememberInput;
    use std::sync::{Arc, Mutex, mpsc};

    // Mock embedding server that can pause on query embeddings so hard_forget races mid-snapshot.
    let embed_server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let embed_url = format!("http://{}", embed_server.server_addr());
    let (arrived_tx, arrived_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let pause_query = Arc::new(AtomicBool::new(false));
    let pause_c = Arc::clone(&pause_query);
    let stop_e = Arc::new(AtomicBool::new(false));
    let stop_ec = Arc::clone(&stop_e);
    let release_c = Arc::clone(&release_rx);
    let embed_handle = thread::spawn(move || {
        while !stop_ec.load(Ordering::Relaxed) {
            let Ok(Some(mut req)) = embed_server.recv_timeout(Duration::from_millis(20)) else {
                continue;
            };
            let mut body = String::new();
            let _ = req.as_reader().read_to_string(&mut body);
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            let inputs = v["input"].as_array().unwrap();
            if pause_c.load(Ordering::Relaxed) {
                let _ = arrived_tx.send(());
                let _ = release_c
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5));
            }
            let data: Vec<serde_json::Value> = (0..inputs.len())
                .map(|i| serde_json::json!({"index": i, "embedding": [1.0, 0.0, 0.0, 0.0]}))
                .collect();
            let resp = serde_json::json!({"model": "mock-embed", "data": data});
            let _ = req.respond(tiny_http::Response::from_string(resp.to_string()));
        }
    });

    // Mock rerank server counting any inbound requests (must stay 0 after concurrent hard_forget!).
    let rr_server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let rr_url = format!("http://{}", rr_server.server_addr());
    let rr_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rr_calls_c = Arc::clone(&rr_calls);
    let stop_r = Arc::new(AtomicBool::new(false));
    let stop_rc = Arc::clone(&stop_r);
    let rr_handle = thread::spawn(move || {
        while !stop_rc.load(Ordering::Relaxed) {
            let Ok(Some(mut req)) = rr_server.recv_timeout(Duration::from_millis(20)) else {
                continue;
            };
            rr_calls_c.fetch_add(1, Ordering::SeqCst);
            let mut body = String::new();
            let _ = req.as_reader().read_to_string(&mut body);
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            let n = v["documents"].as_array().map_or(0, Vec::len);
            let results: Vec<serde_json::Value> = (0..n)
                .map(|i| serde_json::json!({"index": i, "relevance_score": 0.5}))
                .collect();
            let resp = serde_json::json!({"model": "mock-rr", "results": results});
            let _ = req.respond(tiny_http::Response::from_string(resp.to_string()));
        }
    });

    let f = Fixture::new();
    for (id, body) in [
        ("mem:erase-me", "dietary SECRET_ERASED_PAYLOAD item"),
        ("mem:keep-me", "dietary normal retained item"),
    ] {
        let item = memory_item(id, body, EpistemicLevel::Attributed, "personal");
        f.store
            .remember(
                100,
                RememberInput {
                    item: Some(item),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let emb = EmbeddingClient::new(&embed_url, "mock-embed".into(), None, 8, 5_000).unwrap();
    let rr = RerankClient::new(&rr_url, "mock-rr".into(), None, 16, 5_000).unwrap();
    f.store
        .with_search_snapshot(120, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&emb), true)
        })
        .unwrap();

    // Arm pause on the query embedding call so hard_forget commits while WAL snapshot is pinned.
    pause_query.store(true, Ordering::Relaxed);
    let store_c = f.store.clone();
    let index_c = f.index.clone();
    let emb_c = emb.clone();
    let rr_c = rr.clone();
    let search_thread = thread::spawn(move || {
        let query = Query {
            query: "dietary",
            route: Some(Route::Auto),
            ..Default::default()
        };
        if fused {
            store_c
                .with_search_snapshot(120, Known::Latest, |r| {
                    r.search_fused(
                        &index_c,
                        query,
                        QueryMode::Natural,
                        FactFilters::default(),
                        Some(&emb_c),
                        Some(&rr_c),
                    )
                })
                .map(|_| ())
        } else {
            store_c
                .search_facts_with_reranker(
                    120,
                    Known::Latest,
                    &index_c,
                    query,
                    QueryMode::Natural,
                    FactFilters::default(),
                    Some(&emb_c),
                    Some(&rr_c),
                )
                .map(|_| ())
        }
    });

    // Wait until search has pinned its WAL snapshot and reached the embedding HTTP call.
    arrived_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    // Commit hard_forget while search holds its old WAL snapshot (checkpoint may report busy, receipt commits).
    let forget_res = f.store.hard_forget(
        130,
        ForgetRule {
            forget_id: "fg:race-1".into(),
            target_kind: "memory_item".into(),
            target_key: "mem:erase-me".into(),
            mode: "hard_forget".into(),
            reason: "concurrent erasure race test".into(),
            authority: "owner".into(),
            fingerprint_sha256: None,
        },
    );
    assert!(
        forget_res.is_ok()
            || forget_res
                .as_ref()
                .is_err_and(|e| e.code == "ERASURE_CHECKPOINT_BUSY"),
        "unexpected hard_forget result: {forget_res:?}"
    );
    release_tx.send(()).unwrap();

    let err = search_thread.join().unwrap().unwrap_err();
    assert_eq!(err.code, "FORGOTTEN");
    assert_eq!(
        rr_calls.load(Ordering::SeqCst),
        0,
        "erased text must NEVER be transmitted to reranker after concurrent hard_forget"
    );

    stop_e.store(true, Ordering::Relaxed);
    stop_r.store(true, Ordering::Relaxed);
    let _ = embed_handle.join();
    let _ = rr_handle.join();
}

#[test]
fn stale_background_builds_neither_send_text_nor_publish_vectors() {
    use super::phase1a::rule;
    use boatmem_search::{rebuild_reader, sync_reader};
    // A fully cached delta skips HTTP and still has to pass the commit barrier.
    for pending_text in ["Synthetic text pending indexing", "Synthetic base text"] {
        let f = Fixture::new();
        let mock = Mock::start();
        let client = mock.client(2000);
        f.text("base", "Synthetic base text");
        f.store
            .with_search_snapshot(100, Known::Latest, |r| {
                sync_reader(r, &f.index, Some(&client), false)
            })
            .unwrap();
        let original = fs::read(&f.index).unwrap();
        let prior_requests = mock.inputs();
        f.text("pending", pending_text);
        let stale = f.snap(100);
        let fresh_path = f._temp.path("fresh.db");
        thread::scope(|scope| {
            let err = f
                .store
                .with_search_snapshot(100, Known::Latest, |r| {
                    scope.spawn(|| {
                        f.store
                            .hard_forget(110, rule("hard_forget", "source_revision", "pending"))
                            .unwrap()
                    });
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    while f.store.root_at(r.watermark().known_seq + 1).is_err() {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "forget did not commit"
                        );
                        thread::sleep(Duration::from_millis(5));
                    }
                    assert_eq!(
                        sync_reader(r, &f.index, Some(&client), false)
                            .unwrap_err()
                            .code,
                        "FORGOTTEN"
                    );
                    assert_eq!(
                        rebuild_reader(r, &fresh_path, Some(&client))
                            .unwrap_err()
                            .code,
                        "FORGOTTEN"
                    );
                    Ok(())
                })
                .unwrap_err();
            assert_eq!(err.code, "FORGOTTEN");
        });
        assert_eq!(
            rebuild_reader(&stale, &fresh_path, Some(&client))
                .unwrap_err()
                .code,
            "FORGOTTEN"
        );
        assert_eq!(mock.inputs(), prior_requests);
        assert!(!fresh_path.exists());
        assert_eq!(fs::read(&f.index).unwrap(), original);
        f.store
            .with_search_snapshot(120, Known::Latest, |r| {
                sync_reader(r, &f.index, Some(&client), false)
            })
            .unwrap();
        assert_eq!(mock.inputs(), prior_requests);
    }
}

#[test]
fn background_embedding_holds_the_erasure_lock_until_the_service_replies() {
    let f = Fixture::new();
    f.text("record", "Synthetic text to embed");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let client = EmbeddingClient::new(
        &format!("http://{}", server.server_addr()),
        MODEL.into(),
        None,
        2,
        5000,
    )
    .unwrap();
    thread::scope(|scope| {
        let store = &f.store;
        let index = &f.index;
        scope.spawn(move || {
            store
                .with_search_snapshot(100, Known::Latest, |r| {
                    rebuild_with_embeddings(r, index, Some(&client))
                })
                .unwrap()
        });
        let request = server
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .expect("embedding request");
        // A hard-forget writer must be excluded for the entire outbound call.
        let lock = fs::File::open(f.db.with_file_name(".ledger.db.erasure.lock")).unwrap();
        let exclusive = lock.try_lock();
        request
            .respond(tiny_http::Response::from_string(
                json!({"data":[{"index":0,"embedding":[1.,0.]}]}).to_string(),
            ))
            .unwrap();
        assert!(matches!(exclusive, Err(std::fs::TryLockError::WouldBlock)));
    });
}

#[test]
fn fused_pages_equal_independent_channel_ranks_and_rerank_exactly_64() {
    use boatmem_search::{FactFilters, QueryMode, RerankClient, sync_reader};
    let f = Fixture::new();
    let mut rows = Vec::new();
    for n in 0..96 {
        let title = match n % 3 {
            0 => "repair session",
            1 => "cabinet inventory",
            _ => "lexically uncommon",
        };
        let level = if n % 7 == 0 {
            EpistemicLevel::Hearsay
        } else {
            EpistemicLevel::Attributed
        };
        rows.push(Row::MemoryItem(memory_item(
            &format!("m-{n:03}"),
            title,
            level,
            "personal",
        )));
    }
    f.append(rows);
    let mock = Mock::start();
    let client = mock.client(5000);
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            sync_reader(r, &f.index, Some(&client), false)
        })
        .unwrap();
    let q = Query {
        query: "uncommon",
        limit: 100,
        ..Default::default()
    };
    let mode = QueryMode::Natural;
    let filters = FactFilters::default();
    let facts = f
        .store
        .search_facts_with_embeddings(
            100,
            Known::Latest,
            &f.index,
            q,
            mode,
            filters,
            Some(&client),
        )
        .unwrap();
    let assoc = f
        .store
        .search_associations_with_embeddings(
            100,
            Known::Latest,
            &f.index,
            q,
            mode,
            filters,
            Some(&client),
        )
        .unwrap();
    let mut expected = BTreeMap::new();
    for (i, h) in facts.hits.iter().enumerate() {
        expected.insert(&h.object_id, (Some(i + 1), None));
    }
    for (i, h) in assoc.hits.iter().enumerate() {
        expected.entry(&h.object_id).or_insert((None, None)).1 = Some(i + 1);
    }
    let mut expected: Vec<_> = expected
        .into_iter()
        .map(|(id, (f, a))| {
            let score = f.map_or(0.0, |r| 1.0 / (60 + r) as f64)
                + a.map_or(0.0, |r| 0.85 / (60 + r) as f64);
            (id, f, a, score)
        })
        .collect();
    expected.sort_by(|a, b| b.3.total_cmp(&a.3));
    let run = |query, rr: Option<&RerankClient>| {
        f.store
            .with_search_snapshot(100, Known::Latest, |r| {
                r.search_fused(&f.index, query, mode, filters, Some(&client), rr)
            })
            .unwrap()
    };
    for offset in [0, 18, 62, 80, 100] {
        let calls = mock.inputs().len();
        let page = run(
            Query {
                offset,
                limit: 6,
                ..q
            },
            None,
        );
        assert_eq!(mock.inputs().len(), calls + 1);
        let actual: Vec<_> = page
            .hits
            .iter()
            .map(|h| {
                (
                    &h.object_id,
                    h.score_breakdown.facts_rank,
                    h.score_breakdown.associations_rank,
                    h.score_breakdown.fused_rrf_score,
                )
            })
            .collect();
        assert_eq!(
            actual,
            expected
                .iter()
                .skip(offset)
                .take(6)
                .copied()
                .collect::<Vec<_>>()
        );
        assert_eq!(
            page.next_offset,
            (offset + 6 < expected.len()).then_some(offset + 6)
        );
    }
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let rr = RerankClient::new(
        &format!("http://{}", server.server_addr()),
        "test".into(),
        None,
        64,
        5000,
    )
    .unwrap();
    let worker = thread::spawn(move || {
        let mut req = server
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(req.url(), "/v1/rerank");
        let body: Value = serde_json::from_reader(req.as_reader()).unwrap();
        assert_eq!(body["documents"].as_array().unwrap().len(), 64);
        let results: Vec<_> = (0..64)
            .map(|i| json!({"index":i,"relevance_score":i as f64 / 64.0}))
            .collect();
        req.respond(tiny_http::Response::from_string(
            json!({"results":results}).to_string(),
        ))
        .unwrap();
    });
    let calls = mock.inputs().len();
    let ranked = run(Query { limit: 1, ..q }, Some(&rr));
    worker.join().unwrap();
    assert_eq!(mock.inputs().len(), calls + 1);
    assert_eq!(ranked.rerank_status.as_deref(), Some("ready"));
    assert_eq!(&ranked.hits[0].object_id, expected[63].0);
    let no_index = f._temp.path("missing.db");
    let degraded = f
        .store
        .with_search_snapshot(100, Known::Latest, |r| {
            r.search_fused(&no_index, q, mode, filters, Some(&client), None)
        })
        .unwrap();
    assert_eq!(degraded.vector_status, "degraded:vector_missing");
    assert!(!degraded.hits.is_empty());
    assert_eq!(mock.inputs().len(), calls + 1);
}

fn sync_vectors(f: &Fixture, client: &EmbeddingClient, full: bool) {
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            boatmem_search::sync_reader(r, &f.index, Some(client), full)
        })
        .unwrap();
}
fn vector_facts(f: &Fixture, client: &EmbeddingClient, known: Known, query: &str) -> Value {
    json!(
        f.store
            .search_facts_with_embeddings(
                100,
                known,
                &f.index,
                Query {
                    query,
                    route: Some(boatmem_search::Route::Hybrid),
                    ..Default::default()
                },
                boatmem_search::QueryMode::Natural,
                Default::default(),
                Some(client)
            )
            .unwrap()
    )
}
#[test]
fn hard_forget_blocks_warm_projection_before_sync_even_for_historical_pins() {
    let f = Fixture::new();
    let mock = Mock::start();
    let client = mock.client(1000);
    let pin = f
        .append(vec![
            Row::MemoryItem(memory_item(
                "erased",
                "withdrawn phrase canary",
                EpistemicLevel::Attributed,
                "personal",
            )),
            Row::MemoryItem(memory_item(
                "survives",
                "neutral witness",
                EpistemicLevel::Attributed,
                "personal",
            )),
        ])
        .tx_seq;
    sync_vectors(&f, &client, false);
    assert_eq!(
        phase1a::hits(&vector_facts(&f, &client, Known::Seq(pin), QUERY)),
        ["erased"]
    );
    let count = mock.inputs().len();
    f.store
        .hard_forget(110, phase1a::rule("hard_forget", "memory_item", "erased"))
        .unwrap();
    for point in [Known::Seq(pin), Known::Latest] {
        let res = vector_facts(&f, &client, point, "canary");
        assert!(phase1a::hits(&res).is_empty());
        assert_eq!(res["search_mode"], "lexical_only");
        assert_ne!(res["vector_status"], "ready");
        assert!(!res.to_string().contains("withdrawn phrase"));
        assert!(phase1a::hits(&vector_facts(&f, &client, point, QUERY)).is_empty());
        assert_eq!(
            phase1a::hits(&vector_facts(&f, &client, point, "neutral witness")),
            ["survives"]
        );
    }
    assert_eq!(mock.inputs().len(), count);
    sync_vectors(&f, &client, false);
    let res = vector_facts(&f, &client, Known::Latest, QUERY);
    assert_eq!(res["vector_status"], "ready");
    assert!(phase1a::hits(&res).is_empty());
}
#[test]
fn tail_chunk_maxsim_and_occurrence_evidence_survive_route_change_and_rebuild() {
    let f = Fixture::new();
    let old = Mock::start();
    let new = Mock::start();
    let mut memory = memory_item(
        "long",
        "long synthetic note",
        EpistemicLevel::Attributed,
        "personal",
    );
    memory.body_text = Some(format!("{}\n\nwithdrawn phrase tail", "月🙂".repeat(900)));
    f.append(vec![
        Row::MemoryItem(memory),
        Row::MemoryItem(memory_item(
            "noise",
            "cabinet inventory",
            EpistemicLevel::Attributed,
            "personal",
        )),
    ]);
    for (id, title) in [
        ("confirmed", "repair session restored"),
        ("ungrounded", "repair session ungraded"),
    ] {
        f.text(id, title);
        f.store
            .import_records(100, vec![phase1a::occurrence(id, id, title)])
            .unwrap();
    }
    f.approval("confirm", &["confirmed"]);
    sync_vectors(&f, &old.client(1000), false);
    let client = new.client(1000);
    let query = || vector_facts(&f, &client, Known::Latest, QUERY);
    let initial = query();
    assert_eq!(initial["vector_status"], "ready");
    let ids = phase1a::hits(&initial);
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&"long") && ids.contains(&"confirmed"));
    let rec = initial["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["object_id"] == "confirmed")
        .unwrap();
    assert_eq!(rec["evidence"][0]["occurrence_id"], "confirmed");
    assert!(rec["matched_terms"].as_array().unwrap().is_empty());
    let fresh = f._temp.path("clean-search.db");
    f.store
        .with_search_snapshot(100, Known::Latest, |r| {
            boatmem_search::sync_reader(r, &fresh, Some(&client), true)
        })
        .unwrap();
    let read_chunks = |path: &Path| {
        let conn = Connection::open(path).unwrap();
        conn.prepare("SELECT from_seq,start_byte,text_sha256,vec_blob FROM memory_chunks JOIN chunk_embeddings USING(text_sha256) ORDER BY from_seq,start_byte,text_sha256").unwrap().query_map([],|r|Ok((r.get::<_,u64>(0)?,r.get::<_,usize>(1)?,r.get::<_,String>(2)?,r.get::<_,Vec<u8>>(3)?))).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    let chunks = read_chunks(&f.index);
    assert!(chunks.iter().any(|r| r.1 > 2048));
    assert_eq!(chunks, read_chunks(&fresh));
}
#[test]
fn pinned_memory_ranks_survive_add_edge_condition_update_and_retraction() {
    use boatmem_store::RememberInput;
    let f = Fixture::new();
    let server = Mock::start();
    let client = server.client(1000);
    f.append(vec![Row::MemoryItem(memory_item(
        "old-lexical",
        "original original original",
        EpistemicLevel::Attributed,
        "personal",
    ))]);
    let mut item = memory_item(
        "versioned",
        "milestone",
        EpistemicLevel::Attributed,
        "personal",
    );
    item.kind = MemoryKind::Commitment;
    let pin = f
        .store
        .remember(
            100,
            RememberInput {
                item: Some(item),
                commitment: Some(Commitment {
                    body_blob_sha256: None,
                    item_id: "versioned".into(),
                    promisor_entity_id: "owner".into(),
                    promisee_entity_id: "partner".into(),
                    matter_key: "milestone".into(),
                    condition_text: Some("withdrawn phrase original".into()),
                    due_utc_us: None,
                    fulfillment_status: FulfillmentStatus::Proposed,
                    status_anchor_id: None,
                }),
                ..Default::default()
            },
        )
        .unwrap()
        .tx_seq;
    let read = || {
        [
            vector_facts(&f, &client, Known::Seq(pin), QUERY),
            vector_facts(&f, &client, Known::Seq(pin), "original"),
            json!(
                f.store
                    .with_search_snapshot(100, Known::Seq(pin), |r| r.search_fused(
                        &f.index,
                        Query {
                            query: "original",
                            ..Default::default()
                        },
                        boatmem_search::QueryMode::Natural,
                        Default::default(),
                        Some(&client),
                        None
                    ))
                    .unwrap()
            ),
        ]
    };
    sync_vectors(&f, &client, false);
    let baseline = read();
    assert_eq!(phase1a::hits(&baseline[0]), ["versioned"]);
    assert_eq!(phase1a::hits(&baseline[1]).len(), 2);
    f.append(vec![Row::MemoryItem(memory_item(
        "later",
        "withdrawn phrase later",
        EpistemicLevel::Attributed,
        "personal",
    ))]);
    sync_vectors(&f, &client, false);
    assert_eq!(read(), baseline);
    f.append(vec![Row::MemoryEdge(MemoryEdge {
        edge_id: "relation".into(),
        from_id: "later".into(),
        to_id: "versioned".into(),
        edge_kind: MemoryEdgeKind::RelatesTo,
        scope: "personal".into(),
        valid_from_utc_us: None,
        valid_to_utc_us: None,
        authority_grade: AuthorityGrade::Owner,
        basis_anchor_id: None,
        rationale: "synthetic relation".into(),
    })]);
    sync_vectors(&f, &client, false);
    assert_eq!(read(), baseline);
    let changed = f
        .store
        .remember(
            110,
            RememberInput {
                commitment_update: Some(CommitmentUpdate {
                    body_blob_sha256: None,
                    update_id: "change".into(),
                    item_id: "versioned".into(),
                    fulfillment_status: FulfillmentStatus::Committed,
                    condition_text: Some("neutral successor".into()),
                    due_utc_us: None,
                    status_anchor_id: None,
                    actor: "owner".into(),
                    rationale: "synthetic change".into(),
                }),
                ..Default::default()
            },
        )
        .unwrap()
        .tx_seq;
    sync_vectors(&f, &client, false);
    assert_eq!(read(), baseline);
    assert!(
        !phase1a::hits(&vector_facts(&f, &client, Known::Latest, QUERY)).contains(&"versioned")
    );
    let db = Connection::open(&f.index).unwrap();
    let bounds:Vec<(u64,Option<u64>)>=db.prepare("SELECT DISTINCT from_seq,until_seq FROM memory_chunks JOIN memory_docs USING(doc_id) WHERE item_id='versioned' ORDER BY 1").unwrap().query_map([],|r|Ok((r.get(0)?,r.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    assert_eq!(bounds, [(pin, Some(changed)), (changed, None)]);
    f.store
        .audit_retract_memory(
            120,
            phase1a::rule("audit_retract", "memory_item", "versioned"),
        )
        .unwrap();
    for full in [false, true] {
        sync_vectors(&f, &client, full);
        assert_eq!(read(), baseline);
    }
}

#[test]
fn fused_cli_mcp_and_web_return_the_same_pinned_page() {
    let f = Fixture::new();
    f.append(vec![Row::MemoryItem(memory_item(
        "portability",
        "synthetic portability",
        EpistemicLevel::Attributed,
        "personal",
    ))]);
    phase1a::sync(&f, Known::Latest);
    let expected = cli_search(
        &f,
        "portability",
        &[
            "--channel",
            "fused",
            "--route",
            "lexical",
            "--valid-at",
            "1970-01-01T00:00:00.000100Z",
        ],
    );
    assert_eq!(expected["channel"], "fused");
    assert_eq!(phase1a::hits(&expected), ["portability"]);
    let args =
        json!({"query":"portability","channel":"fused","route":"lexical","valid_at_utc_us":100});
    let mcp = p2::serve_mcp(&f, "agent", &[json!({"name":"search","arguments":args})]);
    assert_eq!(mcp[2]["result"]["structuredContent"], expected);
    let mut web = Process(
        cli()
            .args(["serve-web", "--db", path(&f.db), "--bind", "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut startup = String::new();
    BufReader::new(web.0.stderr.take().unwrap())
        .read_line(&mut startup)
        .unwrap();
    let origin = startup.trim().strip_prefix("Web review ").unwrap();
    let addr = origin.strip_prefix("http://").unwrap();
    let response = http(addr, addr, "/api/search", Some(&args), Some(origin));
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(
        strict_json::<Value>(response.split_once("\r\n\r\n").unwrap().1.as_bytes()).unwrap(),
        expected
    );
}

#[test]
fn delta_embedding_wait_leaves_live_sqlite_writer_available_and_head_atomic() {
    let f = Fixture::new();
    let original = Mock::start();
    f.text("first", "cabinet inventory");
    sync_vectors(&f, &original.client(1000), false);
    f.text("added", "repair session restored");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let client = EmbeddingClient::new(
        &format!("http://{}", server.server_addr()),
        MODEL.into(),
        None,
        32,
        5000,
    )
    .unwrap();
    thread::scope(|threads| {
        let store = &f.store;
        let index = &f.index;
        let worker = threads.spawn(move || {
            store.with_search_snapshot(100, Known::Latest, |r| {
                boatmem_search::sync_reader(r, index, Some(&client), false)
            })
        });
        let request = server
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let writer = Connection::open(&f.index).unwrap();
        writer.busy_timeout(Duration::ZERO).unwrap();
        let lock = writer.execute_batch("BEGIN IMMEDIATE");
        let count: i64 = writer
            .query_row("SELECT count(*) FROM units", [], |r| r.get(0))
            .unwrap();
        if lock.is_ok() {
            writer.execute_batch("ROLLBACK").unwrap();
        }
        request
            .respond(tiny_http::Response::from_string(
                json!({"data":[{"index":0,"embedding":[1.,0.,0.]}]}).to_string(),
            ))
            .unwrap();
        lock.unwrap();
        assert_eq!(count, 1);
        assert_eq!(worker.join().unwrap().unwrap().status, "incremental");
        assert_eq!(
            writer
                .query_row("SELECT count(*) FROM units", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
    });
}

#[test]
fn lexical_vote_precedes_semantic_only_and_low_cosine_has_no_vote() {
    let f = Fixture::new();
    let mock = Mock::start();
    let client = mock.client(1000);
    let rows = [
        ("literal", "cabinet inventory"),
        ("weak", "session pantry"),
        ("strong", "repair session"),
    ]
    .into_iter()
    .map(|(id, title)| {
        Row::MemoryItem(memory_item(
            id,
            title,
            EpistemicLevel::Attributed,
            "personal",
        ))
    })
    .collect();
    f.append(rows);
    sync_vectors(&f, &client, false);
    let hits = vector_facts(&f, &client, Known::Latest, "cabinet");
    assert_eq!(phase1a::hits(&hits), ["literal", "strong"]);
}
