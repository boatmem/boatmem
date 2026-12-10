use super::*;
use std::thread;

fn spawn_mock_http(
    response_body: &'static str,
    status_code: u16,
) -> (String, thread::JoinHandle<()>) {
    let server = tiny_http::Server::http("127.0.0.1:0").expect("bind mock http");
    let addr = server.server_addr().to_ip().expect("ip addr");
    let url = format!("http://{addr}");
    let handle = thread::spawn(move || {
        if let Ok(Some(req)) = server.recv_timeout(std::time::Duration::from_secs(5)) {
            let resp =
                tiny_http::Response::from_string(response_body).with_status_code(status_code);
            let _ = req.respond(resp);
        }
    });
    (url, handle)
}

#[test]
fn setup_and_doctor_support_lexical_ollama_and_env_without_leaking_secrets() {
    let temp = Temp::new();

    // 1. Zero-config lexical fallback (--skip-probe, no OPENAI_API_KEY)
    let dir_lex = temp.path("lex");
    let mut cmd = cli();
    cmd.env_remove("OPENAI_API_KEY")
        .env_remove("OLLAMA_HOST")
        .args(["setup", "--dir", path(&dir_lex), "--skip-probe"]);
    let out = success(cmd.output().unwrap());
    assert_eq!(out["db_created"], true);
    assert_eq!(out["semantic"]["tier"], "lexical_only");
    assert!(dir_lex.join("ledger.db").exists());
    assert!(dir_lex.join("search.db").exists());
    assert!(dir_lex.join("config.json").exists());
    assert!(dir_lex.join("boatmem.env").exists());

    // Idempotent second run
    let mut cmd2 = cli();
    cmd2.env_remove("OPENAI_API_KEY")
        .env_remove("OLLAMA_HOST")
        .args(["setup", "--dir", path(&dir_lex), "--skip-probe"]);
    let out2 = success(cmd2.output().unwrap());
    assert_eq!(out2["db_created"], false);

    // Doctor passes on initialized store
    let doc = success(command(&[
        "doctor",
        "--db",
        path(&dir_lex.join("ledger.db")),
    ]));
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["checks"]["ledger"]["status"], "ok");
    assert_eq!(doc["checks"]["index"]["status"], "present");
    assert_eq!(doc["checks"]["embedding"]["status"], "not_configured");

    // 2. Local Ollama auto-detection
    let (ollama_url, handle) = spawn_mock_http(
        r#"{"models":[{"name":"llama3.2:latest"},{"name":"bge-m3:latest"}]}"#,
        200,
    );
    let dir_ollama = temp.path("ollama");
    let mut cmd_ol = cli();
    cmd_ol.env_remove("OPENAI_API_KEY").args([
        "setup",
        "--dir",
        path(&dir_ollama),
        "--ollama-url",
        &ollama_url,
    ]);
    let out_ol = success(cmd_ol.output().unwrap());
    let _ = handle.join();
    assert_eq!(out_ol["semantic"]["tier"], "local_ollama");
    assert_eq!(out_ol["semantic"]["embed_model"], "bge-m3:latest");
    assert_eq!(out_ol["semantic"]["embed_url"], format!("{ollama_url}/v1"));

    // 3. OPENAI_API_KEY detected, literal secret NEVER persisted to disk
    let dir_cloud = temp.path("cloud");
    let fake_secret = "sk-test-must-never-touch-disk-99999";
    let mut cmd_cloud = cli();
    cmd_cloud.env("OPENAI_API_KEY", fake_secret).args([
        "setup",
        "--dir",
        path(&dir_cloud),
        "--skip-probe",
    ]);
    let out_cloud = success(cmd_cloud.output().unwrap());
    assert_eq!(out_cloud["semantic"]["tier"], "openai_cloud");
    assert_eq!(out_cloud["semantic"]["embed_api_key_env"], "OPENAI_API_KEY");
    let env_text = fs::read_to_string(dir_cloud.join("boatmem.env")).unwrap();
    let cfg_text = fs::read_to_string(dir_cloud.join("config.json")).unwrap();
    assert!(
        !env_text.contains(fake_secret),
        "secret leaked into boatmem.env"
    );
    assert!(
        !cfg_text.contains(fake_secret),
        "secret leaked into config.json"
    );
}

#[test]
fn connect_previews_and_atomically_updates_json_and_codex_toml() {
    let temp = Temp::new();
    let db = temp.path("ledger.db");
    let claude_cfg = temp.path("claude.json");
    fs::write(
        &claude_cfg,
        r#"{"theme":"dark","mcpServers":{"other":{"command":"echo","args":["hi"]}}}"#,
    )
    .unwrap();

    // Dry run does not mutate file
    let dry = success(command(&[
        "connect",
        "claude-code",
        "--db",
        path(&db),
        "--config-path",
        path(&claude_cfg),
    ]));
    assert_eq!(dry["written"], false);
    assert_eq!(dry["dry_run"], true);
    assert!(
        dry["host_prompt_snippet"]
            .as_str()
            .unwrap()
            .contains("compile_evidence_packet")
    );
    let prompt_out = command(&["connect", "print", "--db", path(&db), "--print-prompt"]);
    assert!(prompt_out.status.success());
    assert!(
        String::from_utf8(prompt_out.stdout)
            .unwrap()
            .contains("submit_candidate")
    );
    let unchanged: Value = serde_json::from_str(&fs::read_to_string(&claude_cfg).unwrap()).unwrap();
    assert!(unchanged["mcpServers"].get("boatmem").is_none());

    // --write merges cleanly and preserves existing servers + creates backup
    let written = success(command(&[
        "connect",
        "claude-code",
        "--db",
        path(&db),
        "--config-path",
        path(&claude_cfg),
        "--write",
    ]));
    assert_eq!(written["written"], true);
    let backup = PathBuf::from(written["backup_path"].as_str().unwrap());
    assert!(backup.exists());
    let merged: Value = serde_json::from_str(&fs::read_to_string(&claude_cfg).unwrap()).unwrap();
    assert_eq!(merged["theme"], "dark");
    assert_eq!(merged["mcpServers"]["other"]["command"], "echo");
    assert!(
        merged["mcpServers"]["boatmem"]["args"]
            .as_array()
            .unwrap()
            .contains(&json!("--stdio"))
    );

    // Codex TOML upsert is idempotent and preserves unrelated sections
    let codex_cfg = temp.path("config.toml");
    fs::write(
        &codex_cfg,
        "model = \"gpt-6.2\"\n\n[mcp_servers.other]\ncommand = \"other\"\nargs = []\n",
    )
    .unwrap();
    let w1 = success(command(&[
        "connect",
        "codex",
        "--db",
        path(&db),
        "--config-path",
        path(&codex_cfg),
        "--write",
    ]));
    assert_eq!(w1["written"], true);
    let w2 = success(command(&[
        "connect",
        "codex",
        "--db",
        path(&db),
        "--config-path",
        path(&codex_cfg),
        "--read-only",
        "--write",
    ]));
    assert_eq!(w2["written"], true);
    let toml_text = fs::read_to_string(&codex_cfg).unwrap();
    assert!(toml_text.contains("model = \"gpt-6.2\""));
    assert!(toml_text.contains("[mcp_servers.other]"));
    assert_eq!(toml_text.matches("[mcp_servers.boatmem]").count(), 1);
    assert!(toml_text.contains("\"--read-only\""));
}

#[test]
fn import_records_stdin_jsonl_and_sessions_are_searchable_and_idempotent() {
    let temp = Temp::new();
    let db = temp.path("ledger.db");
    let index = temp.path("search.db");
    success(command(&["init", "--db", path(&db)]));

    // 1. Pipe simplified JSONL via stdin
    let jsonl_payload = concat!(
        r#"{"id":"sp-1","source":"screenpipe","occurred_at":"2026-12-08T10:00:00Z","title":"Cache Spec","body":"Approved 64MB LRU page cache limit for Q4."}"#,
        "\n",
        r#"{"id":"git-1","source":"git","occurred_at":1765191600,"speaker":"alice","topics":["release"],"body":"Fix WAL checkpoint race before tagging v0.1.0."}"#,
        "\n"
    );
    let mut child = cli()
        .args(["import-records", "--db", path(&db), "--stdin", "--jsonl"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(jsonl_payload.as_bytes())
        .unwrap();
    let pipe_out = success(child.wait_with_output().unwrap());
    assert_eq!(pipe_out["sources_imported"], 2);
    assert_eq!(pipe_out["records_committed"], 2);

    // Re-piping identical lines is a no-op
    let mut child2 = cli()
        .args(["import-records", "--db", path(&db), "--stdin", "--jsonl"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child2
        .stdin
        .as_mut()
        .unwrap()
        .write_all(jsonl_payload.as_bytes())
        .unwrap();
    let pipe_repeat = success(child2.wait_with_output().unwrap());
    assert_eq!(pipe_repeat["sources_imported"], 0);
    assert_eq!(pipe_repeat["sources_unchanged"], 2);

    // 2. Import all 4 personal session formats
    let cc_dir = temp.path("claude_code");
    fs::create_dir(&cc_dir).unwrap();
    fs::write(
        cc_dir.join("sess1.jsonl"),
        concat!(
            r#"{"sessionId":"cc-01","type":"user","timestamp":"2026-12-01T08:00:00Z","message":{"role":"user","content":"Why did we switch from DuckDB to SQLite?"}}"#,
            "\n",
            r#"{"sessionId":"cc-01","type":"assistant","timestamp":"2026-12-01T08:00:12Z","message":{"role":"assistant","content":[{"type":"text","text":"Single-file ACID durability and zero daemon overhead."}]}}"#,
            "\n"
        ),
    )
    .unwrap();
    let cc_rep = success(command(&[
        "import-sessions",
        "--db",
        path(&db),
        "--format",
        "claude-code",
        "--path",
        path(&cc_dir),
    ]));
    assert_eq!(cc_rep["sessions_imported"], 1);
    assert_eq!(cc_rep["turns_committed"], 2);

    let codex_file = temp.path("codex_rollout.jsonl");
    fs::write(
        &codex_file,
        concat!(
            r#"{"type":"session_meta","payload":{"id":"cx-01"}}"#,
            "\n",
            r#"{"type":"response_item","timestamp":"2026-12-02T09:00:00Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Remember to pin Cargo.lock in CI."}]}}"#,
            "\n"
        ),
    )
    .unwrap();
    let cx_rep = success(command(&[
        "import-sessions",
        "--db",
        path(&db),
        "--format",
        "codex",
        "--path",
        path(&codex_file),
    ]));
    assert_eq!(cx_rep["sessions_imported"], 1);
    assert_eq!(cx_rep["turns_committed"], 1);

    let chatgpt_file = temp.path("chatgpt.json");
    fs::write(
        &chatgpt_file,
        r#"[{"id":"cg-01","title":"Build Notes","current_node":"n2","mapping":{"n1":{"parent":null,"message":{"author":{"role":"user"},"create_time":1764662400,"content":{"parts":["Target worker pool size is 16."]}}},"n2":{"parent":"n1","message":{"author":{"role":"assistant"},"create_time":1764662410,"content":{"parts":["Logged worker pool target 16."]}}}}}]"#,
    )
    .unwrap();
    let cg_rep = success(command(&[
        "import-sessions",
        "--db",
        path(&db),
        "--format",
        "chatgpt",
        "--path",
        path(&chatgpt_file),
    ]));
    assert_eq!(cg_rep["sessions_imported"], 1);
    assert_eq!(cg_rep["turns_committed"], 2);

    let claude_export = temp.path("claude_export.json");
    fs::write(
        &claude_export,
        r#"[{"uuid":"ce-01","name":"TLS Config","chat_messages":[{"uuid":"m1","sender":"human","text":"Minimum TLS protocol threshold set to 1.3 strictly.","created_at":"2026-12-03T12:00:00Z"}]}]"#,
    )
    .unwrap();
    let ce_rep = success(command(&[
        "import-sessions",
        "--db",
        path(&db),
        "--format",
        "claude-export",
        "--path",
        path(&claude_export),
    ]));
    assert_eq!(ce_rep["sessions_imported"], 1);
    assert_eq!(ce_rep["turns_committed"], 1);

    // Re-running import-sessions is idempotent
    let ce_repeat = success(command(&[
        "import-sessions",
        "--db",
        path(&db),
        "--format",
        "claude-export",
        "--path",
        path(&claude_export),
    ]));
    assert_eq!(ce_repeat["sessions_imported"], 0);
    assert_eq!(ce_repeat["sessions_unchanged"], 1);

    // Sync index and verify search hits piped & session records with intact ledger verification
    success(command(&[
        "index",
        "sync",
        "--db",
        path(&db),
        "--index",
        path(&index),
    ]));
    let hit = success(command(&[
        "search",
        "--db",
        path(&db),
        "--index",
        path(&index),
        "--query",
        "Minimum TLS protocol",
    ]));
    assert!(!hit["hits"].as_array().unwrap().is_empty());
    let hit_pipe = success(command(&[
        "search",
        "--db",
        path(&db),
        "--index",
        path(&index),
        "--query",
        "LRU page cache",
    ]));
    assert!(!hit_pipe["hits"].as_array().unwrap().is_empty());
    success(command(&["verify-db", "--db", path(&db)]));
}

#[test]
fn import_dir_skips_hidden_dirs_by_default_for_obsidian_vaults() {
    let temp = Temp::new();
    let db = temp.path("ledger.db");
    let vault = temp.path("vault");
    fs::create_dir_all(vault.join(".obsidian")).unwrap();
    fs::write(vault.join("note.md"), "Real personal note").unwrap();
    fs::write(vault.join(".obsidian/workspace.md"), "Internal state").unwrap();
    success(command(&["init", "--db", path(&db)]));

    let rep = success(command(&[
        "import-dir",
        "--db",
        path(&db),
        "--dir",
        path(&vault),
        "--namespace",
        "obsidian",
    ]));
    assert_eq!(rep["imported"], 1);

    let rep_all = success(command(&[
        "import-dir",
        "--db",
        path(&db),
        "--dir",
        path(&vault),
        "--namespace",
        "obsidian",
        "--include-hidden",
    ]));
    assert_eq!(rep_all["imported"], 1);
    assert_eq!(rep_all["unchanged"], 1);
}

#[test]
fn onboarding_regression_covers_all_adversarial_edge_cases() {
    let temp = Temp::new();
    let db = temp.path("ledger.db");
    let index = temp.path("search.db");
    success(command(&["init", "--db", path(&db)]));

    // Blocker #1: invalid line 2 must not orphan line 1's source before occurrences commit.
    let bad_batch = concat!(
        r#"{"id":"b1","source":"pipe","occurred_at":"2026-12-08T10:00:00Z","speaker":"alice","body":"First line must not be orphaned."}"#,
        "\n",
        r#"{"id":"b2","source":"pipe","occurred_at":"not-a-date","body":"Bad timestamp line."}"#,
        "\n"
    );
    let mut c_bad = cli()
        .args(["import-records", "--db", path(&db), "--stdin", "--jsonl"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c_bad
        .stdin
        .as_mut()
        .unwrap()
        .write_all(bad_batch.as_bytes())
        .unwrap();
    let out_bad = c_bad.wait_with_output().unwrap();
    assert!(!out_bad.status.success(), "bad batch must fail");

    // Retry line 1 alone: must import source AND commit occurrence with speaker+timestamp.
    let good_line1 = r#"{"id":"b1","source":"pipe","occurred_at":"2026-12-08T10:00:00Z","speaker":"alice","body":"First line must not be orphaned."}"#;
    let mut c_ok = cli()
        .args(["import-records", "--db", path(&db), "--stdin", "--jsonl"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c_ok.stdin
        .as_mut()
        .unwrap()
        .write_all(good_line1.as_bytes())
        .unwrap();
    let rep_ok = success(c_ok.wait_with_output().unwrap());
    assert_eq!(rep_ok["sources_imported"], 1);
    assert_eq!(rep_ok["records_committed"], 1);

    // Blocker #3: changing only speaker/topics/occurred_at must NOT silently report unchanged.
    let updated_meta = r#"{"id":"b1","source":"pipe","occurred_at":"2026-12-09T11:00:00Z","speaker":"bob","topics":["ops"],"body":"First line must not be orphaned."}"#;
    let mut c_meta = cli()
        .args(["import-records", "--db", path(&db), "--stdin", "--jsonl"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c_meta
        .stdin
        .as_mut()
        .unwrap()
        .write_all(updated_meta.as_bytes())
        .unwrap();
    let rep_meta = success(c_meta.wait_with_output().unwrap());
    assert_eq!(rep_meta["sources_imported"], 1);
    assert_eq!(rep_meta["records_committed"], 1);

    // Blocker #2: inserting an earlier Codex turn must never collide record_id with a different quote,
    // and appending a new turn must only commit the newly added turn.
    let codex_file = temp.path("codex_shift.jsonl");
    fs::write(
        &codex_file,
        concat!(
            r#"{"type":"session_meta","payload":{"id":"cx-shift"}}"#,
            "\n",
            r#"{"type":"response_item","timestamp":"2026-12-02T09:00:00Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Pin Cargo.lock in CI."}]}}"#,
            "\n"
        ),
    )
    .unwrap();
    let cx1 = success(command(&[
        "import-sessions",
        "--db",
        path(&db),
        "--format",
        "codex",
        "--path",
        path(&codex_file),
    ]));
    assert_eq!(cx1["turns_committed"], 1);

    fs::write(
        &codex_file,
        concat!(
            r#"{"type":"session_meta","payload":{"id":"cx-shift"}}"#,
            "\n",
            r#"{"type":"response_item","timestamp":"2026-12-02T08:55:00Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"NEW earlier turn."}]}}"#,
            "\n",
            r#"{"type":"response_item","timestamp":"2026-12-02T09:00:00Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Pin Cargo.lock in CI."}]}}"#,
            "\n"
        ),
    )
    .unwrap();
    let cx2 = success(command(&[
        "import-sessions",
        "--db",
        path(&db),
        "--format",
        "codex",
        "--path",
        path(&codex_file),
    ]));
    assert_eq!(
        cx2["turns_committed"], 1,
        "only the newly inserted turn should be committed; existing turn must not duplicate"
    );
    let store = Store::open(&db).unwrap();
    let snap = store.snapshot(0, Known::Latest).unwrap();
    let mut quotes_by_record: BTreeMap<String, std::collections::BTreeSet<String>> =
        BTreeMap::new();
    for row in snap.ledger().record_occurrences.values() {
        quotes_by_record
            .entry(row.value.record_id.clone())
            .or_default()
            .insert(row.value.quote_sha256.clone());
    }
    for (rec_id, hashes) in &quotes_by_record {
        assert_eq!(
            hashes.len(),
            1,
            "record_id {rec_id} must never map to contradictory quotes"
        );
    }

    // Blocker #4: Codex TOML upsert preserves sibling keys, .env subtable, and multiline strings.
    let codex_cfg = temp.path("codex_full.toml");
    fs::write(
        &codex_cfg,
        concat!(
            "notes = \"\"\"\n[mcp_servers.boatmem]\nfake = true\n\"\"\"\n\n",
            "[mcp_servers.boatmem]\n",
            "enabled = true\n",
            "command = \"old-bin\"\n",
            "args = [\n  \"serve\",\n  \"--filter=[prod]\",\n  \"--old\"\n]\n\n",
            "[mcp_servers.boatmem.env]\n",
            "OPENAI_API_KEY = \"sk-live\"\n",
        ),
    )
    .unwrap();
    success(command(&[
        "connect",
        "codex",
        "--db",
        path(&db),
        "--config-path",
        path(&codex_cfg),
        "--write",
    ]));
    let toml_after = fs::read_to_string(&codex_cfg).unwrap();
    assert!(
        toml_after.contains("fake = true"),
        "multiline string was truncated"
    );
    assert!(
        toml_after.contains("enabled = true"),
        "enabled key was lost"
    );
    assert!(
        toml_after.contains("[mcp_servers.boatmem.env]")
            && toml_after.contains("OPENAI_API_KEY = \"sk-live\""),
        "env subtable was dropped"
    );
    assert!(!toml_after.contains("old-bin"), "command was not updated");
    assert!(
        !toml_after.contains("--filter=[prod]"),
        "multiline args with bracket string leaked"
    );
    assert!(
        !toml_after.contains("\"--old\""),
        "multiline args was not replaced"
    );

    // Blocker #5: preserve 0600 permissions and write through symlinks without breaking them.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let real_json = temp.path("real_claude.json");
        let link_json = temp.path("link_claude.json");
        fs::write(&real_json, r#"{"oauth":"keep"}"#).unwrap();
        fs::set_permissions(&real_json, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&real_json, &link_json).unwrap();
        let w = success(command(&[
            "connect",
            "claude-code",
            "--db",
            path(&db),
            "--config-path",
            path(&link_json),
            "--write",
        ]));
        assert!(
            fs::symlink_metadata(&link_json)
                .unwrap()
                .file_type()
                .is_symlink(),
            "symlink must stay a symlink"
        );
        let mode = fs::metadata(&real_json).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "permissions must remain 0600");
        let bak_mode = fs::metadata(w["backup_path"].as_str().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(bak_mode, 0o600, "backup must also be 0600");
    }

    // Clip + Sync + Doctor redaction & non-zero exit on missing index / unreachable embed
    let clip1 = success(command(&[
        "clip",
        "--db",
        path(&db),
        "--title",
        "Spec",
        "--topic",
        "ops",
        "--text",
        "Target moisture under 4 percent.",
    ]));
    assert_eq!(clip1["status"], "imported");
    let clip2 = success(command(&[
        "clip",
        "--db",
        path(&db),
        "--title",
        "Spec",
        "--topic",
        "ops",
        "--text",
        "Target moisture under 4 percent.",
    ]));
    assert_eq!(clip2["status"], "unchanged");

    // Setup with --add-dir + sync + zero-delta fast exit
    let notes_dir = temp.path("vault_sync");
    fs::create_dir(&notes_dir).unwrap();
    fs::write(notes_dir.join("day1.md"), "Sync test content alpha.").unwrap();
    let sync_home = temp.path("sync_home");
    let mut s_cmd = cli();
    s_cmd
        .env_remove("OPENAI_API_KEY")
        .env_remove("OLLAMA_HOST")
        .args([
            "setup",
            "--dir",
            path(&sync_home),
            "--skip-probe",
            "--add-dir",
            path(&notes_dir),
        ]);
    let s_out = success(s_cmd.output().unwrap());
    assert_eq!(s_out["sources_count"], 1);
    let cfg_path = sync_home.join("config.json");
    let sync1 = success(command(&["sync", "--config", path(&cfg_path)]));
    assert_eq!(sync1["changed"], true);
    assert_eq!(sync1["index"]["ran"], true);
    let sync2 = success(command(&["sync", "--config", path(&cfg_path)]));
    assert_eq!(sync2["changed"], false);
    assert_eq!(sync2["index"]["ran"], false);
    assert_eq!(sync2["index"]["status"], "zero_delta_fast_exit");

    // Round-2 Blocker D: if ledger advances outside sync (leaving search.db stale), sync MUST catch up index.
    success(command(&[
        "clip",
        "--db",
        path(&sync_home.join("ledger.db")),
        "--text",
        "External clip making search index stale.",
    ]));
    let sync3 = success(command(&["sync", "--config", path(&cfg_path)]));
    assert_eq!(sync3["changed"], false);
    assert_eq!(
        sync3["index"]["ran"], true,
        "stale index must be synced even when dir sources had 0 delta"
    );

    // Round-2 Blocker B: same (source, id) & same body with DIFFERENT metadata in one batch must be rejected.
    let dup_meta_batch = concat!(
        r#"{"id":"dm1","source":"pipe","speaker":"alice","body":"Same body text."}"#,
        "\n",
        r#"{"id":"dm1","source":"pipe","speaker":"bob","body":"Same body text."}"#,
        "\n"
    );
    let mut c_dm = cli()
        .args(["import-records", "--db", path(&db), "--stdin", "--jsonl"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c_dm.stdin
        .as_mut()
        .unwrap()
        .write_all(dup_meta_batch.as_bytes())
        .unwrap();
    let out_dm = c_dm.wait_with_output().unwrap();
    assert!(
        !out_dm.status.success(),
        "duplicate (source, id) with differing metadata must fail"
    );

    // Doctor fails on missing index + redacts query token in embed URL
    let doc_out = command(&[
        "doctor",
        "--db",
        path(&db),
        "--index",
        path(&index),
        "--embed-url",
        "http://127.0.0.1:1/v1/embeddings?api_key=supersecret",
        "--timeout-ms",
        "300",
    ]);
    assert!(
        !doc_out.status.success(),
        "doctor must fail when index missing or embed unreachable"
    );
    let doc_stdout = String::from_utf8(doc_out.stdout).unwrap();
    assert!(
        !doc_stdout.contains("supersecret"),
        "doctor must redact query secrets"
    );
}
