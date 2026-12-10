use crate::{import_dir, importers};
use boatmem_protocol::{Error, Result, SearchRead, error, require};
use boatmem_store::{Known, Store, now};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
const PREFERRED_OLLAMA_EMBED_MODELS: &[&str] = &[
    "bge-m3",
    "qwen3-embedding",
    "nomic-embed-text",
    "mxbai-embed-large",
    "snowflake-arctic-embed",
    "all-minilm",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ConnectHost {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
    Cursor,
    Print,
}

impl ConnectHost {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::ClaudeDesktop => "claude-desktop",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Print => "print",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SemanticConfig {
    pub tier: String,
    pub embed_url: Option<String>,
    pub embed_model: Option<String>,
    pub embed_api_key_env: Option<String>,
    pub rerank_url: Option<String>,
    pub rerank_model: Option<String>,
    pub rerank_api_key_env: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConfiguredSource {
    Dir {
        path: String,
        namespace: String,
        #[serde(default = "default_dir_extensions")]
        extensions: Vec<String>,
        #[serde(default)]
        include_hidden: bool,
    },
    Sessions {
        format: String,
        path: String,
        #[serde(default)]
        namespace: Option<String>,
    },
}

fn default_dir_extensions() -> Vec<String> {
    vec!["md".into(), "txt".into()]
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoatMemConfigFile {
    pub schema_version: u32,
    pub db: String,
    pub index: String,
    pub semantic: SemanticConfig,
    #[serde(default)]
    pub sources: Vec<ConfiguredSource>,
}

pub struct SetupOptions {
    pub dir: Option<PathBuf>,
    pub embed_url: Option<String>,
    pub embed_model: Option<String>,
    pub embed_api_key_env: Option<String>,
    pub rerank_url: Option<String>,
    pub rerank_model: Option<String>,
    pub rerank_api_key_env: Option<String>,
    pub ollama_url: Option<String>,
    pub skip_probe: bool,
    pub add_dirs: Vec<PathBuf>,
}

pub struct SyncOptions {
    pub config: Option<PathBuf>,
    pub full: bool,
}

pub struct DoctorOptions {
    pub db: PathBuf,
    pub index: Option<PathBuf>,
    pub cortex: Option<PathBuf>,
    pub embed_url: Option<String>,
    pub rerank_url: Option<String>,
    pub timeout_ms: u64,
}

pub struct ConnectOptions {
    pub host: ConnectHost,
    pub db: PathBuf,
    pub index: Option<PathBuf>,
    pub cortex: Option<PathBuf>,
    pub boatmem_bin: Option<PathBuf>,
    pub server_name: String,
    pub profile: String,
    pub read_only: bool,
    pub embed_url: Option<String>,
    pub embed_model: Option<String>,
    pub embed_api_key_env: Option<String>,
    pub rerank_url: Option<String>,
    pub rerank_model: Option<String>,
    pub rerank_api_key_env: Option<String>,
    pub config_path: Option<PathBuf>,
    pub write: bool,
}

pub fn run_setup(opts: SetupOptions) -> Result<Value> {
    let dir = match &opts.dir {
        Some(dir) => dir.clone(),
        None => default_boatmem_dir()?,
    };
    fs::create_dir_all(&dir).map_err(io_err)?;
    restrict_dir_mode(&dir);

    let db = dir.join("ledger.db");
    let index = dir.join("search.db");
    let db_created = !db.exists();
    let store = if db_created {
        Store::init(&db)?
    } else {
        Store::open(&db)?
    };
    let lock = boatmem_search::IndexLock::acquire(&index)?;
    let index_report =
        store.with_search_snapshot(now(), Known::Latest, |r| lock.sync_reader(r, None, false))?;

    let config_path = dir.join("config.json");
    let env_path = dir.join("boatmem.env");
    let mut sources = load_existing_sources(&config_path);
    for add_dir in &opts.add_dirs {
        let path_str = add_dir.display().to_string();
        let already = sources.iter().any(|s| match s {
            ConfiguredSource::Dir { path, .. } => path == &path_str,
            ConfiguredSource::Sessions { .. } => false,
        });
        if !already {
            let ns = add_dir
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("notes")
                .to_string();
            sources.push(ConfiguredSource::Dir {
                path: path_str,
                namespace: ns,
                extensions: default_dir_extensions(),
                include_hidden: false,
            });
        }
    }

    let semantic = resolve_semantic_config(&opts);
    let config = BoatMemConfigFile {
        schema_version: 1,
        db: db.display().to_string(),
        index: index.display().to_string(),
        semantic: semantic.clone(),
        sources,
    };

    let config_bytes =
        serde_json::to_vec_pretty(&config).map_err(|e| error("INVALID_PARAMS", e))?;
    atomic_write(&config_path, &config_bytes, true)?;
    let env_text = render_env_file(&config);
    atomic_write(&env_path, env_text.as_bytes(), true)?;

    let mut next_steps = vec![
        format!(
            "Import notes: boatmem import-dir --db {} --dir <your-notes-dir> --namespace notes",
            shell_quote(&db.display().to_string())
        ),
        format!(
            "Import AI sessions: boatmem import-sessions --db {} --format claude-code --path ~/.claude/projects",
            shell_quote(&db.display().to_string())
        ),
        format!(
            "Connect MCP host (preview): boatmem connect claude-code --db {}",
            shell_quote(&db.display().to_string())
        ),
    ];
    if semantic.tier == "lexical_only" {
        next_steps.push(
            "Optional semantic recall: install Ollama (`ollama pull bge-m3`) or export OPENAI_API_KEY and re-run `boatmem setup`."
                .into(),
        );
    }

    Ok(json!({
        "dir": dir.display().to_string(),
        "db": db.display().to_string(),
        "db_created": db_created,
        "index": index.display().to_string(),
        "index_status": index_report.status,
        "index_synced_records": index_report.synced,
        "config_path": config_path.display().to_string(),
        "env_path": env_path.display().to_string(),
        "sources_count": config.sources.len(),
        "semantic": semantic,
        "next_steps": next_steps,
    }))
}

pub fn run_sync(opts: SyncOptions) -> Result<(Value, bool)> {
    let config_path = match opts.config {
        Some(path) => path,
        None => default_boatmem_dir()?.join("config.json"),
    };
    require(
        config_path.is_file(),
        "config.json not found; run `boatmem setup` first or pass --config <PATH>",
    )?;
    let raw = fs::read_to_string(&config_path).map_err(io_err)?;
    let config: BoatMemConfigFile = serde_json::from_str(&raw)
        .map_err(|e| error("INVALID_PARAMS", format!("invalid config.json: {e}")))?;

    let db = PathBuf::from(&config.db);
    let index = PathBuf::from(&config.index);
    let store = Store::open(&db)?;
    let before_seq =
        store.with_search_snapshot(now(), Known::Latest, |r| Ok(r.watermark().known_seq))?;

    let mut source_reports = Vec::new();
    let mut had_errors = false;

    for source in &config.sources {
        match source {
            ConfiguredSource::Dir {
                path,
                namespace,
                extensions,
                include_hidden,
            } => {
                let root = PathBuf::from(path);
                if !root.exists() {
                    had_errors = true;
                    source_reports.push(json!({
                        "kind": "dir",
                        "path": path,
                        "status": "missing",
                    }));
                    continue;
                }
                match import_dir::run(&store, &root, namespace, extensions, *include_hidden) {
                    Ok(rep) => {
                        if !rep.errors.is_empty() {
                            had_errors = true;
                        }
                        source_reports.push(json!({
                            "kind": "dir",
                            "path": path,
                            "namespace": namespace,
                            "report": rep,
                        }));
                    }
                    Err(err) => {
                        had_errors = true;
                        source_reports.push(json!({
                            "kind": "dir",
                            "path": path,
                            "status": "error",
                            "detail": err.to_string(),
                        }));
                    }
                }
            }
            ConfiguredSource::Sessions {
                format,
                path,
                namespace,
            } => {
                let Some(fmt) = parse_session_format(format) else {
                    had_errors = true;
                    source_reports.push(json!({
                        "kind": "sessions",
                        "format": format,
                        "path": path,
                        "status": "error",
                        "detail": "unsupported session format",
                    }));
                    continue;
                };
                let target = PathBuf::from(path);
                if !target.exists() {
                    had_errors = true;
                    source_reports.push(json!({
                        "kind": "sessions",
                        "format": format,
                        "path": path,
                        "status": "missing",
                    }));
                    continue;
                }
                match importers::import_sessions(&store, fmt, &target, namespace.as_deref()) {
                    Ok(rep) => {
                        if !rep.errors.is_empty() {
                            had_errors = true;
                        }
                        source_reports.push(json!({
                            "kind": "sessions",
                            "format": format,
                            "path": path,
                            "report": rep,
                        }));
                    }
                    Err(err) => {
                        had_errors = true;
                        source_reports.push(json!({
                            "kind": "sessions",
                            "format": format,
                            "path": path,
                            "status": "error",
                            "detail": err.to_string(),
                        }));
                    }
                }
            }
        }
    }

    let after_seq =
        store.with_search_snapshot(now(), Known::Latest, |r| Ok(r.watermark().known_seq))?;
    let changed = after_seq != before_seq;
    let lock = boatmem_search::IndexLock::acquire(&index)?;
    let report = store.with_search_snapshot(now(), Known::Latest, |r| {
        lock.sync_reader(r, None, opts.full)
    })?;
    let index_caught_up = !changed && !opts.full && report.delta_transactions == 0;
    let index_report = json!({
        "ran": !index_caught_up,
        "status": if index_caught_up { "zero_delta_fast_exit" } else { report.status },
        "synced": report.synced,
        "delta_transactions": report.delta_transactions,
    });

    Ok((
        json!({
            "config_path": config_path.display().to_string(),
            "before_seq": before_seq,
            "after_seq": after_seq,
            "changed": changed,
            "sources": source_reports,
            "index": index_report,
        }),
        !had_errors,
    ))
}

fn load_existing_sources(config_path: &Path) -> Vec<ConfiguredSource> {
    fs::read_to_string(config_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<BoatMemConfigFile>(&raw).ok())
        .map(|cfg| cfg.sources)
        .unwrap_or_default()
}

fn parse_session_format(name: &str) -> Option<importers::SessionFormat> {
    match name.trim().to_ascii_lowercase().as_str() {
        "claude-code" => Some(importers::SessionFormat::ClaudeCode),
        "codex" => Some(importers::SessionFormat::Codex),
        "chatgpt" => Some(importers::SessionFormat::Chatgpt),
        "claude-export" => Some(importers::SessionFormat::ClaudeExport),
        _ => None,
    }
}

pub fn run_doctor(opts: DoctorOptions) -> Result<(Value, bool)> {
    let index = opts
        .index
        .unwrap_or_else(|| default_sibling_index(&opts.db));
    let mut all_ok = true;

    let ledger_check = match Store::open(&opts.db) {
        Ok(store) => match store.verify_store() {
            Ok(report) => json!({
                "status": "ok",
                "path": opts.db.display().to_string(),
                "store_id": report.checkpoint.store_id,
                "head_seq": report.checkpoint.seq,
            }),
            Err(err) => {
                all_ok = false;
                json!({
                    "status": "error",
                    "path": opts.db.display().to_string(),
                    "detail": err.to_string(),
                })
            }
        },
        Err(err) => {
            all_ok = false;
            json!({
                "status": "error",
                "path": opts.db.display().to_string(),
                "detail": err.to_string(),
            })
        }
    };

    let index_check = if index.exists() {
        json!({
            "status": "present",
            "path": index.display().to_string(),
        })
    } else {
        all_ok = false;
        json!({
            "status": "missing",
            "path": index.display().to_string(),
            "hint": "Run `boatmem index sync --db <ledger.db> --index <search.db>`",
        })
    };

    let cortex_check = match opts.cortex {
        Some(path) if path.exists() => {
            json!({"status": "present", "path": path.display().to_string()})
        }
        Some(path) => {
            all_ok = false;
            json!({"status": "missing", "path": path.display().to_string()})
        }
        None => json!({"status": "not_configured"}),
    };

    let embed_url = opts.embed_url.or_else(|| env_nonempty("BOATMEM_EMBED_URL"));
    let embed_check = probe_http_endpoint(embed_url.as_deref(), opts.timeout_ms);
    if embed_check["status"] == "unreachable" {
        all_ok = false;
    }

    let rerank_url = opts
        .rerank_url
        .or_else(|| env_nonempty("BOATMEM_RERANK_URL"));
    let rerank_check = probe_http_endpoint(rerank_url.as_deref(), opts.timeout_ms);
    if rerank_check["status"] == "unreachable" {
        all_ok = false;
    }

    Ok((
        json!({
            "ok": all_ok,
            "checks": {
                "ledger": ledger_check,
                "index": index_check,
                "cortex": cortex_check,
                "embedding": embed_check,
                "reranker": rerank_check,
            }
        }),
        all_ok,
    ))
}

pub const HOST_PROMPT_SNIPPET: &str = "\
## BoatMem Memory Discipline\n\
- Before answering questions about past decisions, preferences, prior debugging, or historical timelines, call `compile_evidence_packet` (or `search`) first.\n\
- Respect `evidence_status` (`supported` / `conflict` / `unknown`): cite source revision/date when supported, surface both sides when conflicted, and never guess when unknown.\n\
- Never treat casual discussion or unverified notes as approved policy; stage durable decisions/preferences through `submit_candidate` for explicit review rather than overwriting history.\n\
- When the user asks to forget or retract something, direct them to `boatmem forget --mode hard-forget` instead of leaving stale summaries behind.";

pub fn run_connect(opts: ConnectOptions) -> Result<Value> {
    require(
        is_valid_server_name(&opts.server_name),
        "server_name must contain only ASCII letters, digits, '-' or '_'",
    )?;
    let bin = match opts.boatmem_bin {
        Some(path) => path,
        None => std::env::current_exe().map_err(io_err)?,
    };
    let index = opts
        .index
        .unwrap_or_else(|| default_sibling_index(&opts.db));

    let mut args = vec![
        "serve".to_string(),
        "--db".to_string(),
        opts.db.display().to_string(),
        "--index".to_string(),
        index.display().to_string(),
        "--stdio".to_string(),
        "--profile".to_string(),
        opts.profile.clone(),
    ];
    if opts.read_only {
        args.push("--read-only".into());
    }
    if let Some(cortex) = &opts.cortex {
        args.push("--cortex".into());
        args.push(cortex.display().to_string());
    }
    if let Some(url) = &opts.embed_url {
        args.push("--embed-url".into());
        args.push(url.clone());
    }
    if let Some(model) = &opts.embed_model {
        args.push("--embed-model".into());
        args.push(model.clone());
    }
    if let Some(env_name) = &opts.embed_api_key_env {
        args.push("--embed-api-key-env".into());
        args.push(env_name.clone());
    }
    if let Some(url) = &opts.rerank_url {
        args.push("--rerank-url".into());
        args.push(url.clone());
    }
    if let Some(model) = &opts.rerank_model {
        args.push("--rerank-model".into());
        args.push(model.clone());
    }
    if let Some(env_name) = &opts.rerank_api_key_env {
        args.push("--rerank-api-key-env".into());
        args.push(env_name.clone());
    }

    let command_str = bin.display().to_string();
    let json_entry = json!({
        "command": command_str,
        "args": args,
    });
    let toml_snippet = render_codex_toml_section(&opts.server_name, &command_str, &args);

    if opts.host == ConnectHost::Print {
        return Ok(json!({
            "host": opts.host.as_str(),
            "written": false,
            "server_name": opts.server_name,
            "mcp_json": { "mcpServers": { &opts.server_name: json_entry } },
            "codex_toml": toml_snippet,
            "host_prompt_snippet": HOST_PROMPT_SNIPPET,
        }));
    }

    let target_path = match opts.config_path {
        Some(path) => path,
        None => default_host_config_path(opts.host)?,
    };

    if !opts.write {
        return Ok(json!({
            "host": opts.host.as_str(),
            "written": false,
            "dry_run": true,
            "target_path": target_path.display().to_string(),
            "server_name": opts.server_name,
            "entry": if opts.host == ConnectHost::Codex {
                Value::String(toml_snippet)
            } else {
                json_entry
            },
            "host_prompt_snippet": HOST_PROMPT_SNIPPET,
            "hint": "Re-run with --write to atomically update this file (a .bak backup is created automatically).",
        }));
    }

    let write_target = resolve_write_target(&target_path)?;
    let backup_path = backup_if_exists(&write_target)?;
    if opts.host == ConnectHost::Codex {
        let existing = if write_target.exists() {
            fs::read_to_string(&write_target).map_err(io_err)?
        } else {
            String::new()
        };
        let updated = upsert_codex_toml(&existing, &opts.server_name, &command_str, &args);
        if let Some(parent) = write_target.parent() {
            fs::create_dir_all(parent).map_err(io_err)?;
        }
        atomic_write(&write_target, updated.as_bytes(), true)?;
    } else {
        let mut root = if write_target.exists() {
            let raw = fs::read_to_string(&write_target).map_err(io_err)?;
            if raw.trim().is_empty() {
                Value::Object(Map::new())
            } else {
                serde_json::from_str::<Value>(&raw).map_err(|e| {
                    error(
                        "INVALID_PARAMS",
                        format!("invalid JSON in {}: {e}", write_target.display()),
                    )
                })?
            }
        } else {
            Value::Object(Map::new())
        };
        let root_obj = root.as_object_mut().ok_or_else(|| {
            error(
                "INVALID_PARAMS",
                "target JSON config root must be an object",
            )
        })?;
        let servers = root_obj
            .entry("mcpServers".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        let servers_obj = servers
            .as_object_mut()
            .ok_or_else(|| error("INVALID_PARAMS", "mcpServers field must be a JSON object"))?;
        servers_obj.insert(opts.server_name.clone(), json_entry.clone());
        if let Some(parent) = write_target.parent() {
            fs::create_dir_all(parent).map_err(io_err)?;
        }
        let encoded = serde_json::to_vec_pretty(&root).map_err(|e| error("INVALID_PARAMS", e))?;
        atomic_write(&write_target, &encoded, true)?;
    }

    Ok(json!({
        "host": opts.host.as_str(),
        "written": true,
        "target_path": target_path.display().to_string(),
        "resolved_target_path": write_target.display().to_string(),
        "backup_path": backup_path.map(|p| p.display().to_string()),
        "server_name": opts.server_name,
        "host_prompt_snippet": HOST_PROMPT_SNIPPET,
    }))
}

fn resolve_semantic_config(opts: &SetupOptions) -> SemanticConfig {
    let rerank_url = opts
        .rerank_url
        .clone()
        .or_else(|| env_nonempty("BOATMEM_RERANK_URL"));
    let rerank_model = opts
        .rerank_model
        .clone()
        .or_else(|| env_nonempty("BOATMEM_RERANK_MODEL"));
    let rerank_api_key_env = opts
        .rerank_api_key_env
        .clone()
        .or_else(|| env_nonempty("BOATMEM_RERANK_API_KEY_ENV"));

    if let Some(url) = &opts.embed_url {
        return SemanticConfig {
            tier: "custom_endpoint".into(),
            embed_url: Some(url.clone()),
            embed_model: opts
                .embed_model
                .clone()
                .or_else(|| Some("text-embedding-3-small".into())),
            embed_api_key_env: opts.embed_api_key_env.clone(),
            rerank_url,
            rerank_model,
            rerank_api_key_env,
        };
    }

    if let Some(url) = env_nonempty("BOATMEM_EMBED_URL") {
        return SemanticConfig {
            tier: "env_configured".into(),
            embed_url: Some(url),
            embed_model: opts
                .embed_model
                .clone()
                .or_else(|| env_nonempty("BOATMEM_EMBED_MODEL"))
                .or_else(|| Some("text-embedding-3-small".into())),
            embed_api_key_env: opts
                .embed_api_key_env
                .clone()
                .or_else(|| Some("BOATMEM_EMBED_API_KEY".into())),
            rerank_url,
            rerank_model,
            rerank_api_key_env,
        };
    }

    if !opts.skip_probe {
        let ollama_base = opts
            .ollama_url
            .clone()
            .or_else(|| env_nonempty("OLLAMA_HOST"))
            .unwrap_or_else(|| DEFAULT_OLLAMA_URL.into());
        let ollama_base = normalize_ollama_base(&ollama_base);
        if let Some(model) = probe_ollama_embed_model(&ollama_base) {
            return SemanticConfig {
                tier: "local_ollama".into(),
                embed_url: Some(format!("{ollama_base}/v1")),
                embed_model: Some(model),
                embed_api_key_env: None,
                rerank_url,
                rerank_model,
                rerank_api_key_env,
            };
        }
    }

    if env_nonempty("OPENAI_API_KEY").is_some() {
        return SemanticConfig {
            tier: "openai_cloud".into(),
            embed_url: Some("https://api.openai.com/v1".into()),
            embed_model: opts
                .embed_model
                .clone()
                .or_else(|| Some("text-embedding-3-small".into())),
            embed_api_key_env: Some("OPENAI_API_KEY".into()),
            rerank_url,
            rerank_model,
            rerank_api_key_env,
        };
    }

    SemanticConfig {
        tier: "lexical_only".into(),
        embed_url: None,
        embed_model: None,
        embed_api_key_env: None,
        rerank_url,
        rerank_model,
        rerank_api_key_env,
    }
}

fn normalize_ollama_base(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

fn probe_ollama_embed_model(base_url: &str) -> Option<String> {
    let url = format!("{}/api/tags", base_url.trim_end_matches('/'));
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(1200)))
        .build()
        .new_agent();
    let mut resp = agent.get(&url).call().ok()?;
    let mut bytes = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(256 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let body: Value = serde_json::from_slice(&bytes).ok()?;
    let models = body.get("models")?.as_array()?;
    let names: Vec<String> = models
        .iter()
        .filter_map(|m| m.get("name").and_then(|v| v.as_str()).map(str::to_string))
        .collect();
    for preferred in PREFERRED_OLLAMA_EMBED_MODELS {
        if let Some(found) = names
            .iter()
            .find(|n| n.to_ascii_lowercase().starts_with(preferred))
        {
            return Some(found.clone());
        }
    }
    names
        .into_iter()
        .find(|n| n.to_ascii_lowercase().contains("embed"))
}

fn probe_http_endpoint(url: Option<&str>, timeout_ms: u64) -> Value {
    let Some(raw) = url else {
        return json!({"status": "not_configured"});
    };
    let base = raw.trim().trim_end_matches('/');
    let probe_url = if base.ends_with("/embeddings") {
        format!("{}/models", base.trim_end_matches("/embeddings"))
    } else if base.ends_with("/rerank") {
        base.trim_end_matches("/rerank").to_string()
    } else {
        base.to_string()
    };
    let safe_url = redact_url(raw);
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms.max(200))))
        .build()
        .new_agent();
    match agent.get(&probe_url).call() {
        Ok(resp) => json!({
            "status": "reachable",
            "url": safe_url,
            "http_status": resp.status().as_u16(),
        }),
        Err(ureq::Error::StatusCode(code)) => json!({
            "status": "reachable",
            "url": safe_url,
            "http_status": code,
        }),
        Err(err) => {
            let detail = err
                .to_string()
                .replace(raw, &safe_url)
                .replace(&probe_url, &safe_url);
            json!({
                "status": "unreachable",
                "url": safe_url,
                "detail": detail,
            })
        }
    }
}

fn redact_url(raw: &str) -> String {
    let no_query = raw.split(['?', '#']).next().unwrap_or(raw);
    if let Some((scheme, rest)) = no_query.split_once("://")
        && let Some((_, host_and_path)) = rest.split_once('@')
    {
        return format!("{scheme}://***@{host_and_path}");
    }
    no_query.to_string()
}

fn render_env_file(config: &BoatMemConfigFile) -> String {
    let mut lines = vec![
        "# Generated by `boatmem setup` (safe to re-run; never stores literal API keys)"
            .to_string(),
        format!("BOATMEM_DB={}", shell_quote(&config.db)),
        format!("BOATMEM_INDEX={}", shell_quote(&config.index)),
        format!("# Detected tier: {}", config.semantic.tier),
    ];
    if let Some(url) = &config.semantic.embed_url {
        lines.push(format!("BOATMEM_EMBED_URL={}", shell_quote(url)));
    }
    if let Some(model) = &config.semantic.embed_model {
        lines.push(format!("BOATMEM_EMBED_MODEL={}", shell_quote(model)));
    }
    if let Some(key_env) = &config.semantic.embed_api_key_env {
        lines.push(format!(
            "# Supply your secret via environment variable: {key_env}"
        ));
    }
    if let Some(url) = &config.semantic.rerank_url {
        lines.push(format!("BOATMEM_RERANK_URL={}", shell_quote(url)));
    }
    if let Some(model) = &config.semantic.rerank_model {
        lines.push(format!("BOATMEM_RERANK_MODEL={}", shell_quote(model)));
    }
    if let Some(key_env) = &config.semantic.rerank_api_key_env {
        lines.push(format!(
            "# Supply your rerank secret via environment variable: {key_env}"
        ));
    }
    lines.push(String::new());
    lines.join("\n")
}

fn render_codex_toml_section(server_name: &str, command: &str, args: &[String]) -> String {
    let encoded_args: Vec<String> = args
        .iter()
        .map(|arg| serde_json::to_string(arg).unwrap_or_else(|_| format!("\"{arg}\"")))
        .collect();
    let encoded_cmd = serde_json::to_string(command).unwrap_or_else(|_| format!("\"{command}\""));
    format!(
        "[mcp_servers.{server_name}]\ncommand = {encoded_cmd}\nargs = [{}]\n",
        encoded_args.join(", ")
    )
}

pub fn upsert_codex_toml(
    existing: &str,
    server_name: &str,
    command: &str,
    args: &[String],
) -> String {
    let encoded_args: Vec<String> = args
        .iter()
        .map(|arg| serde_json::to_string(arg).unwrap_or_else(|_| format!("\"{arg}\"")))
        .collect();
    let encoded_cmd = serde_json::to_string(command).unwrap_or_else(|_| format!("\"{command}\""));
    let cmd_line = format!("command = {encoded_cmd}");
    let args_line = format!("args = [{}]", encoded_args.join(", "));
    let target_header = format!("[mcp_servers.{server_name}]");

    let mut out: Vec<String> = Vec::new();
    let mut in_target = false;
    let mut found_target = false;
    let mut wrote_cmd = false;
    let mut wrote_args = false;
    let mut args_bracket_depth: i32 = 0;
    let mut multiline_delim: Option<&'static str> = None;

    for line in existing.lines() {
        if let Some(delim) = multiline_delim {
            out.push(line.to_string());
            if closes_multiline_string(line, delim) {
                multiline_delim = None;
            }
            continue;
        }

        if args_bracket_depth > 0 {
            args_bracket_depth += bracket_delta(line);
            if args_bracket_depth < 0 {
                args_bracket_depth = 0;
            }
            continue;
        }

        let trimmed = line.trim();
        let header = parse_toml_table_header(trimmed);

        if let Some(hdr) = header {
            if in_target {
                if !wrote_cmd {
                    out.push(cmd_line.clone());
                }
                if !wrote_args {
                    out.push(args_line.clone());
                }
                in_target = false;
            }
            if hdr == target_header {
                in_target = true;
                found_target = true;
                wrote_cmd = false;
                wrote_args = false;
            }
            out.push(line.to_string());
            continue;
        }

        if in_target && let Some((key, rhs)) = split_toml_key_value(trimmed) {
            if key == "command" {
                out.push(cmd_line.clone());
                wrote_cmd = true;
                continue;
            }
            if key == "args" {
                out.push(args_line.clone());
                wrote_args = true;
                let delta = bracket_delta(rhs);
                if delta > 0 {
                    args_bracket_depth = delta;
                }
                continue;
            }
        }

        if let Some(delim) = opens_multiline_string(line) {
            multiline_delim = Some(delim);
        }
        out.push(line.to_string());
    }

    if in_target {
        if !wrote_cmd {
            out.push(cmd_line.clone());
        }
        if !wrote_args {
            out.push(args_line.clone());
        }
    }

    if !found_target {
        let section = render_codex_toml_section(server_name, command, args);
        let mut body = out.join("\n");
        while body.ends_with('\n') {
            body.pop();
        }
        return if body.is_empty() {
            section
        } else {
            format!("{body}\n\n{section}")
        };
    }

    let mut rendered = out.join("\n");
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    rendered
}

fn parse_toml_table_header(trimmed: &str) -> Option<&str> {
    if !trimmed.starts_with('[') || trimmed.starts_with("[[") {
        return None;
    }
    let code = trimmed.split('#').next().unwrap_or(trimmed).trim();
    if code.starts_with('[') && code.ends_with(']') {
        Some(code)
    } else {
        None
    }
}

fn split_toml_key_value(trimmed: &str) -> Option<(&str, &str)> {
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (k, v) = trimmed.split_once('=')?;
    Some((k.trim(), v.trim()))
}

fn opens_multiline_string(line: &str) -> Option<&'static str> {
    for delim in ["\"\"\"", "'''"] {
        if let Some((_, after_first)) = line.split_once(delim)
            && !after_first.contains(delim)
        {
            return Some(delim);
        }
    }
    None
}

fn closes_multiline_string(line: &str, delim: &str) -> bool {
    line.contains(delim)
}

fn bracket_delta(s: &str) -> i32 {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut depth: i32 = 0;
    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => break,
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
    }
    depth
}

fn default_boatmem_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join(".boatmem"))
}

fn default_host_config_path(host: ConnectHost) -> Result<PathBuf> {
    let home = home_dir()?;
    Ok(match host {
        ConnectHost::ClaudeCode => home.join(".claude.json"),
        ConnectHost::ClaudeDesktop => {
            if cfg!(target_os = "macos") {
                home.join("Library")
                    .join("Application Support")
                    .join("Claude")
                    .join("claude_desktop_config.json")
            } else {
                home.join(".config")
                    .join("Claude")
                    .join("claude_desktop_config.json")
            }
        }
        ConnectHost::Codex => home.join(".codex").join("config.toml"),
        ConnectHost::Cursor => home.join(".cursor").join("mcp.json"),
        ConnectHost::Print => home.join(".boatmem").join("mcp.json"),
    })
}

fn default_sibling_index(db: &Path) -> PathBuf {
    db.parent()
        .unwrap_or_else(|| Path::new("."))
        .join("search.db")
}

fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| error("INVALID_PARAMS", "HOME is not set; pass an explicit path"))
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn is_valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b':'))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn resolve_write_target(path: &Path) -> Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(path).map_err(|err| {
            error(
                "IO",
                format!("cannot follow symlink target {}: {err}", path.display()),
            )
        }),
        Ok(_) => Ok(path.to_path_buf()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(err) => Err(io_err(err)),
    }
}

fn backup_if_exists(path: &Path) -> Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let backup = path.with_file_name(format!("{name}.bak-{stamp}-{suffix}"));
    fs::copy(path, &backup).map_err(io_err)?;
    restrict_file_mode(&backup);
    Ok(Some(backup))
}

fn atomic_write(path: &Path, bytes: &[u8], restrict_owner_only: bool) -> Result<()> {
    let existing_mode = existing_file_mode(path);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("boatmem"),
        uuid::Uuid::new_v4()
    ));
    let mut file = fs::File::create(&tmp).map_err(io_err)?;
    if restrict_owner_only {
        apply_file_mode(&tmp, existing_mode.map(|m| m & 0o600).unwrap_or(0o600));
    } else if let Some(mode) = existing_mode {
        apply_file_mode(&tmp, mode);
    }
    file.write_all(bytes).map_err(io_err)?;
    file.sync_all().map_err(io_err)?;
    drop(file);
    fs::rename(&tmp, path).map_err(io_err)?;
    Ok(())
}

#[cfg(unix)]
fn existing_file_mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn existing_file_mode(_path: &Path) -> Option<u32> {
    None
}

#[cfg(unix)]
fn apply_file_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn apply_file_mode(_path: &Path, _mode: u32) {}

#[cfg(unix)]
fn restrict_dir_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn restrict_dir_mode(_path: &Path) {}

#[cfg(unix)]
fn restrict_file_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_file_mode(_path: &Path) {}

fn io_err(err: std::io::Error) -> Error {
    error("IO", err)
}
