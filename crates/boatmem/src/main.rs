mod demo;
mod import_dir;
mod importers;
mod setup;
mod web;

use boatmem_mcp::SearchService;
use boatmem_protocol::*;
use boatmem_search::{
    Aliases, DEFAULT_CONTEXT_BYTES, DEFAULT_EMBED_BATCH_SIZE, DEFAULT_EMBED_TIMEOUT_MS,
    DEFAULT_RERANK_TIMEOUT_MS, DEFAULT_RERANK_TOP_N, DEFAULT_SCAN_BUDGET, EmbeddingClient, Mode,
    Query, RerankClient,
};
use boatmem_store::{
    CommitmentFilter, ContextQuery, Known, MemoirFilter, MemoryFilter, ObservationFilter,
    RejectObservationInput, SkillFilter, Store, now, time,
};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};
use std::io;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    version,
    about = "Evidence-first bitemporal ledger and offline topic compiler"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Init {
        #[arg(long)]
        db: PathBuf,
    },
    DemoTrap {
        #[arg(long)]
        dir: PathBuf,
    },
    Import {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        file: PathBuf,
        #[arg(long, default_value = "local-files")]
        namespace: String,
        #[arg(
            long,
            help = "Stable upstream object identity assigned by the producer"
        )]
        object_id: String,
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
        #[arg(long, default_value = "text/plain")]
        media_type: String,
        #[arg(long)]
        parent_revision_id: Option<String>,
        #[arg(long)]
        erasable: bool,
    },
    Forget {
        #[arg(long)]
        db: PathBuf,
        #[arg(long, value_parser=["hard-forget","audit-retract"])]
        mode: String,
        #[arg(long, value_parser=["source_revision","occurrence","anchor","fingerprint","memory_item","observation"])]
        target_kind: String,
        #[arg(long)]
        target_key: String,
        #[arg(long)]
        fingerprint: Option<String>,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        authority: String,
    },
    ImportEntities {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        file: PathBuf,
    },
    ImportMemories {
        #[arg(long, help = "Encrypt derived text for every row in the atomic batch")]
        erasable: bool,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        file: PathBuf,
    },
    Entities {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long, default_value = "")]
        query: String,
        #[arg(long)]
        kind: Option<String>,
    },
    Timeline {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long)]
        entity_id: String,
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        grade: Option<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long, value_enum, default_value = "current")]
        mode: SearchMode,
        #[arg(long)]
        include_pending: bool,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    ImportRecords {
        #[arg(long)]
        db: PathBuf,
        #[arg(long, conflicts_with = "stdin")]
        file: Option<PathBuf>,
        #[arg(long, help = "Read JSON array or JSONL records from stdin")]
        stdin: bool,
        #[arg(
            long,
            help = "Parse newline-delimited JSONL (supports RecordOccurrence or simplified {id,source,body,occurred_at,...} objects)"
        )]
        jsonl: bool,
    },
    ImportSessions {
        #[arg(long)]
        db: PathBuf,
        #[arg(long, value_enum)]
        format: importers::SessionFormat,
        #[arg(long, help = "Session file or directory to import")]
        path: PathBuf,
        #[arg(
            long,
            help = "Namespace for imported sessions (defaults to format name)"
        )]
        namespace: Option<String>,
    },
    Setup {
        #[arg(long, help = "Data directory (defaults to ~/.boatmem)")]
        dir: Option<PathBuf>,
        #[arg(long)]
        embed_url: Option<String>,
        #[arg(long)]
        embed_model: Option<String>,
        #[arg(long)]
        embed_api_key_env: Option<String>,
        #[arg(long)]
        rerank_url: Option<String>,
        #[arg(long)]
        rerank_model: Option<String>,
        #[arg(long)]
        rerank_api_key_env: Option<String>,
        #[arg(long)]
        ollama_url: Option<String>,
        #[arg(long, help = "Skip probing local Ollama endpoint")]
        skip_probe: bool,
        #[arg(
            long = "add-dir",
            help = "Register a local Markdown/notes directory in config.json for `boatmem sync`"
        )]
        add_dirs: Vec<PathBuf>,
    },
    Sync {
        #[arg(
            long,
            help = "Path to config.json (defaults to ~/.boatmem/config.json)"
        )]
        config: Option<PathBuf>,
        #[arg(long, help = "Force full index rebuild even when no sources changed")]
        full: bool,
    },
    Clip {
        #[arg(long)]
        db: PathBuf,
        #[arg(long, conflicts_with = "stdin")]
        text: Option<String>,
        #[arg(long, help = "Read clip text from stdin")]
        stdin: bool,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, default_value = "clip")]
        source: String,
        #[arg(long = "topic")]
        topics: Vec<String>,
        #[arg(long)]
        speaker: Option<String>,
        #[arg(long)]
        id: Option<String>,
    },
    Doctor {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        index: Option<PathBuf>,
        #[arg(long)]
        cortex: Option<PathBuf>,
        #[arg(long)]
        embed_url: Option<String>,
        #[arg(long)]
        rerank_url: Option<String>,
        #[arg(long, default_value_t = 2000)]
        timeout_ms: u64,
    },
    Connect {
        #[arg(value_enum)]
        host: setup::ConnectHost,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        index: Option<PathBuf>,
        #[arg(long)]
        cortex: Option<PathBuf>,
        #[arg(long)]
        boatmem_bin: Option<PathBuf>,
        #[arg(long, default_value = "boatmem")]
        server_name: String,
        #[arg(long, value_enum, default_value_t = ProfileArg::Agent)]
        profile: ProfileArg,
        #[arg(long)]
        read_only: bool,
        #[arg(long)]
        embed_url: Option<String>,
        #[arg(long)]
        embed_model: Option<String>,
        #[arg(long)]
        embed_api_key_env: Option<String>,
        #[arg(long)]
        rerank_url: Option<String>,
        #[arg(long)]
        rerank_model: Option<String>,
        #[arg(long)]
        rerank_api_key_env: Option<String>,
        #[arg(long, help = "Override target host config path")]
        config_path: Option<PathBuf>,
        #[arg(
            long,
            help = "Atomically write config (creates .bak backup if file exists)"
        )]
        write: bool,
        #[arg(
            long,
            help = "Print only the 5-line host prompt snippet for CLAUDE.md / AGENTS.md / .cursorrules"
        )]
        print_prompt: bool,
    },
    SealTopic {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        topic: PathBuf,
        #[arg(long)]
        policy: PathBuf,
        #[arg(long)]
        valid_at: String,
        #[arg(long)]
        known_seq: Option<u64>,
        #[arg(long)]
        allow_slice_disclosure: bool,
    },
    ImportDir {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        dir: PathBuf,
        #[arg(long)]
        namespace: String,
        #[arg(long, value_delimiter = ',', default_value = "md,txt")]
        extensions: Vec<String>,
        #[arg(
            long,
            help = "Include hidden files and dot-directories (e.g. .obsidian)"
        )]
        include_hidden: bool,
    },
    Coverage {
        #[command(subcommand)]
        action: CoverageCommand,
    },
    State {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        decision: String,
        #[arg(long)]
        valid_at: String,
        #[command(flatten)]
        knowledge: Knowledge,
    },
    ReadWindow {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long)]
        occurrence_id: String,
        #[arg(long)]
        before_turns: Option<usize>,
        #[arg(long)]
        after_turns: Option<usize>,
        #[arg(long)]
        max_bytes: Option<usize>,
    },
    ListSessions {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long, visible_alias = "scope")]
        namespace: Option<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        entity_id: Option<String>,
        #[arg(long)]
        valid_from: Option<String>,
        #[arg(long)]
        valid_to: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    Cortex {
        #[command(subcommand)]
        command: CortexCommand,
    },
    CompileEvidence {
        #[arg(long)]
        cortex: Option<PathBuf>,
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long)]
        index: Option<PathBuf>,
        #[arg(long)]
        query: String,
        #[arg(long,default_value="fast",value_parser=["fast","deep"])]
        mode: String,
        #[arg(long,value_parser=["lookup","enumerate","state","timeline","chain","summarize"])]
        operator: Option<String>,
        #[arg(long)]
        budget_bytes: Option<usize>,
        /// Optional additional allowance for ambient context, up to 4,000 bytes.
        #[arg(long)]
        ambient_budget_bytes: Option<usize>,
        #[arg(long)]
        window_turns: Option<usize>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        require_evidence: bool,
        #[command(flatten)]
        retrieval: RetrievalArgs,
    },
    Search {
        #[arg(long)]
        cortex: Option<PathBuf>,
        #[arg(long,default_value="record",value_parser=["record","revision"])]
        unit: String,
        #[arg(long,default_value="natural",value_parser=["natural","terms","literal"])]
        query_mode: String,
        #[arg(long, value_parser=["auto","lexical","hybrid"])]
        route: Option<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long, value_parser=["facts","associations","fused"], help="Search facts, associations, or their explicit RRF fusion")]
        channel: Option<String>,
        #[arg(
            long,
            requires = "channel",
            help = "Require visible evidence (facts channel only)"
        )]
        require_evidence: bool,
        #[arg(
            long,
            requires = "channel",
            help = "Match memory scope or source namespace"
        )]
        scope: Option<String>,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        index: PathBuf,
        #[arg(long)]
        query: String,
        #[arg(long, value_enum, default_value = "current")]
        mode: SearchMode,
        #[arg(long)]
        valid_at: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = DEFAULT_SCAN_BUDGET)]
        scan_budget: usize,
        #[arg(long)]
        require_all_terms: bool,
        #[arg(long)]
        exact_phrase: bool,
        #[arg(long, default_value_t = DEFAULT_CONTEXT_BYTES)]
        context_bytes: usize,
        #[command(flatten)]
        retrieval: RetrievalArgs,
        #[command(flatten)]
        knowledge: Knowledge,
    },
    Review {
        #[command(subcommand)]
        action: ReviewCommand,
    },
    Compile(TopicArgs),
    Export {
        #[command(flatten)]
        args: TopicArgs,
        #[arg(long,default_value="full",value_parser=["full","topic"])]
        scope: String,
        #[arg(long)]
        seal_seq: Option<u64>,
    },
    Verify {
        #[arg(required_unless_present_any = ["bundle", "db"], conflicts_with_all = ["bundle", "db"])]
        bundle_dir: Option<PathBuf>,
        #[arg(long)]
        bundle: Option<PathBuf>,
        #[arg(long, conflicts_with = "bundle")]
        db: Option<PathBuf>,
        #[arg(long)]
        checkpoint: Option<Checkpoint>,
    },
    VerifyDb {
        #[arg(long)]
        db: PathBuf,
    },
    Index {
        #[command(subcommand)]
        action: IndexCommand,
    },
    Remember {
        #[arg(
            long, action = clap::ArgAction::Set, default_value_t = true,
            num_args = 0..=1, require_equals = true, default_missing_value = "true",
            help = "Encrypt memory text and commitment conditions before appending"
        )]
        erasable: bool,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        file: PathBuf,
    },
    Observe {
        #[arg(
            long, action = clap::ArgAction::Set, default_value_t = true,
            num_args = 0..=1, require_equals = true, default_missing_value = "true",
            help = "Encrypt the observation summary and counterexamples"
        )]
        erasable: bool,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        file: PathBuf,
    },
    RejectObservation {
        #[arg(long)]
        concept_deny: Option<String>,
        /// Canonical rejection signature for replaying a rejection after a cold restore.
        #[arg(long)]
        fingerprint: Option<String>,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        observation_id: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        authority: String,
    },
    Observations {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long, value_parser = parse_enum::<ObservationKind>)]
        kind: Option<ObservationKind>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, value_parser = parse_enum::<ObservationStatus>)]
        status: Option<ObservationStatus>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    Skills {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long, value_parser = parse_enum::<CaseSkillKind>)]
        record_kind: Option<CaseSkillKind>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, value_parser = parse_enum::<MemoryStatus>)]
        status: Option<MemoryStatus>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    Memoir {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        subject: Option<String>,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    Context {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        entity_id: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        include_superseded: bool,
    },
    Memory {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long, conflicts_with_all = ["kind","scope","subject","status","query","epistemic_level","limit","offset"])]
        item_id: Vec<String>,
        #[arg(long, conflicts_with_all = ["item_id","kind","scope","subject","status","query","epistemic_level","limit","offset"])]
        item_ids_file: Option<PathBuf>,
        #[arg(long, value_parser = parse_enum::<MemoryKind>)]
        kind: Option<MemoryKind>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        subject: Option<String>,
        #[arg(long, value_parser = parse_enum::<MemoryStatus>)]
        status: Option<MemoryStatus>,
        #[arg(long, value_parser = parse_enum::<EpistemicLevel>)]
        epistemic_level: Option<EpistemicLevel>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    Commitments {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long)]
        entity_id: Option<String>,
        #[arg(long)]
        promisor: Option<String>,
        #[arg(long)]
        promisee: Option<String>,
        #[arg(long)]
        matter: Option<String>,
        #[arg(long, value_parser = parse_enum::<FulfillmentStatus>)]
        status: Option<FulfillmentStatus>,
        #[arg(long)]
        overdue: bool,
        #[arg(long)]
        query: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    Serve {
        #[arg(long)]
        cortex: Option<PathBuf>,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        index: PathBuf,
        #[arg(long, required = true)]
        stdio: bool,
        #[arg(long, value_enum, default_value_t = ProfileArg::Legacy)]
        profile: ProfileArg,
        #[arg(
            long,
            help = "Disable all write tools and refuse any ledger write connection"
        )]
        read_only: bool,
        #[command(flatten)]
        retrieval: RetrievalArgs,
    },
    #[command(visible_alias = "web")]
    ServeWeb {
        #[arg(long)]
        cortex: Option<PathBuf>,
        #[arg(long)]
        db: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8787")]
        bind: std::net::SocketAddrV4,
        #[arg(
            long,
            help = "Path to the projection (defaults to search.db beside the ledger)"
        )]
        index: Option<PathBuf>,
        #[arg(long, default_value = "")]
        title: String,
        #[arg(long, default_value = "en")]
        lang: String,
        #[arg(
            long,
            value_name = "PATH",
            help = "Load optional read-only workbench overlays"
        )]
        overlay_dir: Option<PathBuf>,
        #[arg(long, help = "Allow map tiles to be fetched from external providers")]
        allow_online_tiles: bool,
        #[arg(
            long,
            value_name = "PATH",
            help = "Serve local offline map assets (PMTiles, MapLibre bundle, styles) from this directory"
        )]
        map_assets_dir: Option<PathBuf>,
        #[arg(
            long,
            help = "Disable review/snooze mutation routes and refuse any ledger write connection"
        )]
        read_only: bool,
        #[command(flatten)]
        retrieval: RetrievalArgs,
    },
}

#[derive(Subcommand)]
enum CortexCommand {
    Sync {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        cortex: PathBuf,
        #[arg(long)]
        allow_local_erasable: bool,
        #[arg(long, default_value_t = 16, value_parser = clap::value_parser!(u8).range(4..=64))]
        episode_size: u8,
        #[arg(long, requires = "summarizer_model")]
        summarizer_url: Option<String>,
        #[arg(long, requires = "summarizer_url")]
        summarizer_model: Option<String>,
        #[arg(long, requires = "summarizer_url")]
        summarizer_api_key_env: Option<String>,
        #[arg(long)]
        external_allow_namespace: Vec<String>,
    },
    Verify {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        cortex: PathBuf,
    },
    Tree {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long)]
        cortex: PathBuf,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long,value_parser=["episode_leaf","leaf_day","week","month"])]
        level: Option<String>,
        #[arg(long)]
        valid_from: Option<String>,
        #[arg(long)]
        valid_to: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ProfileArg {
    Legacy,
    Agent,
    ReflectionWorker,
}

fn parse_enum<T: serde::de::DeserializeOwned>(value: &str) -> std::result::Result<T, String> {
    serde_json::from_value(json!(value)).map_err(|e| e.to_string())
}

fn invalid_env_exit(flag: &str, env_name: &str, detail: &str) -> ! {
    Cli::command()
        .error(
            clap::error::ErrorKind::InvalidValue,
            format!("invalid value for '{flag}' from {env_name}: {detail}"),
        )
        .exit()
}

fn legacy_env_string(flag: &str, suffix: &str) -> Option<String> {
    let raw = std::env::var_os(format!("VERIMEM_{suffix}"))?;
    match raw.into_string() {
        Ok(value) => Some(value),
        Err(_) => invalid_env_exit(
            flag,
            &format!("BOATMEM_{suffix}"),
            "value is not valid UTF-8",
        ),
    }
}

#[derive(Args)]
struct SearchInputs {
    #[arg(
        long,
        alias = "aliases",
        env = "BOATMEM_ALIASES_FILE",
        help = "JSON file mapping query terms to lists of aliases"
    )]
    aliases_file: Option<PathBuf>,
    #[command(flatten)]
    embedding: EmbeddingArgs,
}

#[derive(Args)]
struct RetrievalArgs {
    #[command(flatten)]
    inputs: SearchInputs,
    #[command(flatten)]
    rerank: RerankArgs,
}

impl SearchInputs {
    fn resolve_legacy_env(&mut self) {
        if self.aliases_file.is_none()
            && std::env::var_os("BOATMEM_ALIASES_FILE").is_none()
            && let Some(raw) = std::env::var_os("VERIMEM_ALIASES_FILE")
        {
            if raw.is_empty() {
                invalid_env_exit(
                    "--aliases-file",
                    "BOATMEM_ALIASES_FILE",
                    "a non-empty path is required",
                );
            }
            self.aliases_file = Some(PathBuf::from(raw));
        }
        self.embedding.resolve_legacy_env();
    }

    fn aliases(&self) -> Result<Aliases> {
        self.aliases_file
            .as_ref()
            .map(|path| strict_json(&std::fs::read(path).map_err(io_error)?))
            .transpose()
            .map(Option::unwrap_or_default)
    }

    fn service(self, index: PathBuf) -> Result<SearchService> {
        Ok(SearchService::new(
            index,
            self.embedding.client()?,
            self.aliases()?,
        ))
    }
}

impl RetrievalArgs {
    fn service(self, index: PathBuf) -> Result<SearchService> {
        Ok(self
            .inputs
            .service(index)?
            .with_reranker(self.rerank.client()?))
    }
}

#[derive(Args)]
struct RerankArgs {
    #[arg(long, env = "BOATMEM_RERANK_URL")]
    rerank_url: Option<String>,
    #[arg(long, env = "BOATMEM_RERANK_MODEL")]
    rerank_model: Option<String>,
    #[arg(
        long,
        help = "Read the rerank API key from this variable (defaults to BOATMEM_RERANK_API_KEY)"
    )]
    rerank_api_key_env: Option<String>,
    #[arg(
        long,
        help = "Candidate pool size to rerank (1..=64, falls back to BOATMEM_RERANK_TOP_N)"
    )]
    rerank_top_n: Option<String>,
    #[arg(
        long,
        help = "Rerank HTTP timeout in ms (falls back to BOATMEM_RERANK_TIMEOUT_MS)"
    )]
    rerank_timeout_ms: Option<String>,
}

impl RerankArgs {
    fn resolve_env_opt(flag: Option<&str>, env_name: &str) -> Result<Option<String>> {
        if let Some(raw) = flag.map(str::trim).filter(|v| !v.is_empty()) {
            return Ok(Some(raw.to_owned()));
        }
        match std::env::var_os(env_name) {
            None => Ok(None),
            Some(val) if val.is_empty() => Ok(None),
            Some(val) => {
                let s = val.into_string().map_err(|_| {
                    error("RERANK_CONFIG", format!("{env_name} is not valid UTF-8"))
                })?;
                let trimmed = s.trim();
                Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
            }
        }
    }

    fn client(&self) -> Result<Option<RerankClient>> {
        let Some(url) = self
            .rerank_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
        else {
            return Ok(None);
        };
        let model = self
            .rerank_model
            .clone()
            .filter(|m| !m.trim().is_empty())
            .ok_or_else(|| {
                error(
                    "RERANK_CONFIG",
                    "--rerank-model is required with --rerank-url",
                )
            })?;
        let top_n =
            match Self::resolve_env_opt(self.rerank_top_n.as_deref(), "BOATMEM_RERANK_TOP_N")? {
                Some(raw) => raw
                    .parse::<usize>()
                    .map_err(|_| error("RERANK_CONFIG", "invalid --rerank-top-n"))?,
                None => DEFAULT_RERANK_TOP_N,
            };
        let timeout_ms = match Self::resolve_env_opt(
            self.rerank_timeout_ms.as_deref(),
            "BOATMEM_RERANK_TIMEOUT_MS",
        )? {
            Some(raw) => raw
                .parse::<u64>()
                .map_err(|_| error("RERANK_CONFIG", "invalid --rerank-timeout-ms"))?,
            None => DEFAULT_RERANK_TIMEOUT_MS,
        };
        let key = match &self.rerank_api_key_env {
            Some(name) => Some(std::env::var(name).map_err(|_| {
                error(
                    "RERANK_CONFIG",
                    "configured rerank API key environment variable is unavailable",
                )
            })?),
            None => match std::env::var("BOATMEM_RERANK_API_KEY") {
                Ok(value) => Some(value),
                Err(std::env::VarError::NotPresent) => None,
                Err(std::env::VarError::NotUnicode(_)) => {
                    return Err(error(
                        "RERANK_CONFIG",
                        "BOATMEM_RERANK_API_KEY is not valid UTF-8",
                    ));
                }
            },
        }
        .filter(|key| !key.is_empty());
        RerankClient::new(url, model, key, top_n, timeout_ms).map(Some)
    }
}

#[derive(Args)]
struct EmbeddingArgs {
    #[arg(long, env = "BOATMEM_EMBED_URL")]
    embed_url: Option<String>,
    #[arg(long, env = "BOATMEM_EMBED_MODEL")]
    embed_model: Option<String>,
    #[arg(
        long,
        help = "Read the API key from this variable (defaults to BOATMEM_EMBED_API_KEY)"
    )]
    embed_api_key_env: Option<String>,
    #[arg(long, default_value_t = DEFAULT_EMBED_BATCH_SIZE)]
    embed_batch_size: usize,
    #[arg(long, default_value_t = DEFAULT_EMBED_TIMEOUT_MS)]
    embed_timeout_ms: u64,
    #[arg(
        long,
        env = "BOATMEM_EMBED_PROVIDER",
        default_value = "openai-compatible"
    )]
    embed_provider: String,
    #[arg(long, env = "BOATMEM_DEPLOYMENT_EPOCH")]
    deployment_epoch: Option<String>,
    #[arg(long, env = "BOATMEM_EMBED_DIMENSION")]
    embed_dimension: Option<usize>,
}

impl EmbeddingArgs {
    fn resolve_legacy_env(&mut self) {
        if self.embed_url.is_none() && std::env::var_os("BOATMEM_EMBED_URL").is_none() {
            self.embed_url = legacy_env_string("--embed-url", "EMBED_URL");
        }
        if self.embed_model.is_none() && std::env::var_os("BOATMEM_EMBED_MODEL").is_none() {
            self.embed_model = legacy_env_string("--embed-model", "EMBED_MODEL");
        }
        if self.deployment_epoch.is_none() && std::env::var_os("BOATMEM_DEPLOYMENT_EPOCH").is_none()
        {
            self.deployment_epoch = legacy_env_string("--deployment-epoch", "DEPLOYMENT_EPOCH");
        }
        if self.embed_dimension.is_none()
            && std::env::var_os("BOATMEM_EMBED_DIMENSION").is_none()
            && let Some(raw) = legacy_env_string("--embed-dimension", "EMBED_DIMENSION")
        {
            match raw.parse::<usize>() {
                Ok(dim) => self.embed_dimension = Some(dim),
                Err(err) => invalid_env_exit(
                    "--embed-dimension",
                    "BOATMEM_EMBED_DIMENSION",
                    &err.to_string(),
                ),
            }
        }
        if self.embed_dimension == Some(0) {
            invalid_env_exit(
                "--embed-dimension",
                "BOATMEM_EMBED_DIMENSION",
                "embedding dimension must be greater than zero",
            );
        }
    }

    fn client(&self) -> Result<Option<EmbeddingClient>> {
        let Some(url) = self
            .embed_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
        else {
            return Ok(None);
        };
        let model = self
            .embed_model
            .clone()
            .unwrap_or_else(|| "text-embedding-3-small".to_owned());
        let deployment_epoch = self.deployment_epoch.clone().unwrap_or_default();
        let key = match &self.embed_api_key_env {
            Some(name) => Some(std::env::var(name).map_err(|_| {
                error(
                    "EMBED_CONFIG",
                    "configured API key environment variable is unavailable",
                )
            })?),
            None => match std::env::var("BOATMEM_EMBED_API_KEY") {
                Ok(value) => Some(value),
                Err(std::env::VarError::NotPresent) => std::env::var("VERIMEM_EMBED_API_KEY").ok(),
                Err(std::env::VarError::NotUnicode(_)) => {
                    return Err(error(
                        "EMBED_CONFIG",
                        "BOATMEM_EMBED_API_KEY is not valid UTF-8",
                    ));
                }
            },
        }
        .filter(|key| !key.is_empty());
        EmbeddingClient::new(
            url,
            model,
            key,
            self.embed_batch_size,
            self.embed_timeout_ms,
        )
        .and_then(|client| client.with_dimension(self.embed_dimension))
        .map(|client| {
            Some(
                client
                    .with_provider(self.embed_provider.clone())
                    .with_deployment_epoch(deployment_epoch),
            )
        })
    }
}

#[derive(Args)]
struct TopicArgs {
    #[arg(long)]
    db: PathBuf,
    #[arg(long)]
    topic: Option<String>,
    #[arg(long)]
    valid_at: Option<String>,
    #[arg(long)]
    out: PathBuf,
    #[arg(long, alias = "policy")]
    coverage_policy: Option<PathBuf>,
    #[arg(long)]
    link_decision: Vec<String>,
    #[command(flatten)]
    knowledge: Knowledge,
}

#[derive(Subcommand)]
enum CoverageCommand {
    Import {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        file: PathBuf,
    },
}

#[derive(Subcommand)]
enum IndexCommand {
    Rebuild {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        index: PathBuf,
        #[command(flatten)]
        embedding: EmbeddingArgs,
    },
    Sync {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        index: PathBuf,
        #[arg(long)]
        full: bool,
        #[command(flatten)]
        embedding: EmbeddingArgs,
    },
}

#[derive(Args)]
struct ReadPoint {
    #[arg(long)]
    db: PathBuf,
    #[arg(long)]
    valid_at: Option<String>,
    #[command(flatten)]
    knowledge: Knowledge,
}
impl ReadPoint {
    fn date(&self) -> Result<i64> {
        Ok(self
            .valid_at
            .as_deref()
            .map(time)
            .transpose()?
            .unwrap_or_else(now))
    }
}
fn memoir_bound(value: &str, end_of_day: bool) -> Result<i64> {
    if let Ok(date) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        let boundary = if end_of_day {
            (23, 59, 59, 999_999)
        } else {
            (0, 0, 0, 0)
        };
        return Ok(date
            .and_hms_micro_opt(boundary.0, boundary.1, boundary.2, boundary.3)
            .expect("valid UTC day boundary")
            .and_utc()
            .timestamp_micros());
    }
    time(value)
}

#[derive(Subcommand)]
enum ReviewCommand {
    List {
        #[arg(long)]
        db: PathBuf,
    },
    Preview {
        #[command(flatten)]
        point: ReadPoint,
        #[arg(long)]
        candidate_id: String,
    },
    Snooze {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        candidate_id: String,
        #[arg(long)]
        digest: String,
        #[arg(long)]
        reviewer: String,
        #[arg(long)]
        until: String,
        #[arg(long)]
        expected_head_seq: u64,
        #[arg(long)]
        rationale: Option<String>,
    },
    Approve(ReviewArgs),
    Reject(ReviewArgs),
}

#[derive(Args)]
struct ReviewArgs {
    #[arg(long)]
    db: PathBuf,
    #[arg(long)]
    candidate_id: String,
    #[arg(long, alias = "digest")]
    payload_sha256: String,
    #[arg(long)]
    expected_head_seq: Option<u64>,
    #[arg(long)]
    expected_target_head: Option<String>,
    #[arg(long)]
    reviewer: String,
    #[arg(long, default_value = "")]
    note: String,
}

#[derive(Args, Default)]
struct Knowledge {
    #[arg(long, conflicts_with = "known_at")]
    known_seq: Option<u64>,
    #[arg(long)]
    known_at: Option<String>,
}

impl Knowledge {
    fn known(&self) -> Result<Known> {
        if let Some(seq) = self.known_seq {
            Ok(Known::Seq(seq))
        } else if let Some(at) = &self.known_at {
            Ok(Known::At(time(at)?))
        } else {
            Ok(Known::Latest)
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum SearchMode {
    Current,
    #[value(alias = "historical")]
    HistoricalEvidence,
}

fn resolve_legacy_env(command: &mut Command) {
    match command {
        Command::Search { retrieval, .. }
        | Command::Serve { retrieval, .. }
        | Command::CompileEvidence { retrieval, .. }
        | Command::ServeWeb { retrieval, .. } => retrieval.inputs.resolve_legacy_env(),
        Command::Index {
            action: IndexCommand::Rebuild { embedding, .. } | IndexCommand::Sync { embedding, .. },
        } => embedding.resolve_legacy_env(),
        _ => {}
    }
}

fn read_intake(path: &std::path::Path) -> Result<Vec<u8>> {
    if path == std::path::Path::new("-") {
        use std::io::Read;
        let mut raw = Vec::new();
        io::stdin().lock().read_to_end(&mut raw).map_err(io_error)?;
        return Ok(raw);
    }
    std::fs::read(path).map_err(io_error)
}

fn main() -> std::process::ExitCode {
    let mut cli = Cli::parse();
    resolve_legacy_env(&mut cli.command);
    match run(cli.command) {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<bool> {
    match command {
        Command::Init { db } => {
            let view = Store::init(db)?
                .with_search_snapshot(now(), Known::Latest, |r| Ok(r.watermark().clone()))?;
            print_json(&view)?;
        }
        Command::DemoTrap { dir } => print_json(&demo::run(&dir)?)?,
        Command::Import {
            db,
            file,
            namespace,
            object_id,
            version,
            idempotency_key,
            media_type,
            parent_revision_id,
            erasable,
        } => {
            require(
                is_text(&media_type),
                "local import requires a text media type",
            )?;
            let input = SourceInput {
                namespace,
                upstream_object_id: object_id,
                upstream_version: version,
                media_type,
                parent_revision_id,
                bytes: read_intake(&file)?,
            };
            let digest = sha256(&input.bytes);
            let key = match idempotency_key {
                Some(key) => key,
                None => sha256(&canonical(&(
                    &input.namespace,
                    &input.upstream_object_id,
                    &input.upstream_version,
                    &input.media_type,
                    &input.parent_revision_id,
                    &digest,
                ))?),
            };
            let store = Store::open(db)?;
            let result = if erasable {
                store.ingest_erasable(now(), &input, &key, Vec::new())?
            } else {
                store.ingest(now(), &input, &key, Vec::new())?
            };
            print_json(&result)?;
        }
        Command::Forget {
            db,
            mode,
            target_kind,
            target_key,
            fingerprint,
            reason,
            authority,
        } => {
            let rule = ForgetRule {
                forget_id: uuid::Uuid::new_v4().to_string(),
                mode: mode.replace('-', "_"),
                target_kind,
                target_key,
                fingerprint_sha256: fingerprint,
                reason,
                authority,
            };
            let store = Store::open(db)?;
            if rule.mode == "audit_retract" {
                print_json(&store.audit_retract_memory(now(), rule)?)?;
            } else {
                print_json(&store.hard_forget(now(), rule)?)?;
            }
        }
        Command::ImportEntities { db, file } => {
            let rows = strict_json(&std::fs::read(file).map_err(io_error)?)?;
            print_json(&json!({"final_tx_seq":Store::open(db)?.import_entities(now(),rows)?}))?;
        }
        Command::ImportMemories { db, file, erasable } => {
            let rows = strict_json(&read_intake(&file)?)?;
            print_json(
                &json!({"final_tx_seq":Store::open(db)?.import_memories_with_options(now(), rows, erasable)?}),
            )?;
        }
        Command::Entities { point, query, kind } => {
            let kind = kind
                .map(|k| serde_json::from_value(json!(k)))
                .transpose()
                .map_err(|e| error("INVALID_PARAMS", e))?;
            print_json(&Store::open(&point.db)?.list_entities(
                point.date()?,
                point.knowledge.known()?,
                &query,
                kind,
            )?)?;
        }
        Command::ReadWindow {
            point,
            occurrence_id,
            before_turns,
            after_turns,
            max_bytes,
        } => {
            print_json(&Store::open(&point.db)?.read_window(
                point.date()?,
                point.knowledge.known()?,
                &boatmem_store::WindowQuery {
                    occurrence_id,
                    before_turns,
                    after_turns,
                    max_bytes,
                },
            )?)?;
        }
        Command::ListSessions {
            point,
            namespace,
            topic,
            entity_id,
            valid_from,
            valid_to,
            limit,
            offset,
        } => {
            let bound = |value: String| value.parse().or_else(|_| time(&value));
            print_json(&Store::open(&point.db)?.list_sessions(
                point.date()?,
                point.knowledge.known()?,
                &boatmem_store::SessionQuery {
                    namespace,
                    topic,
                    entity_id,
                    valid_from: valid_from.map(bound).transpose()?,
                    valid_to: valid_to.map(bound).transpose()?,
                    limit,
                    offset,
                },
            )?)?;
        }
        Command::Cortex { command } => match command {
            CortexCommand::Sync {
                db,
                cortex,
                allow_local_erasable,
                episode_size,
                summarizer_url,
                summarizer_model,
                summarizer_api_key_env,
                external_allow_namespace,
            } => {
                use boatmem_store::{
                    CortexSummarizer, CortexSyncPolicy, FirstSentence, HttpHighScentSummarizer,
                };
                let policy = CortexSyncPolicy {
                    allow_local_erasable,
                    episode_size: usize::from(episode_size),
                    external_allow_namespaces: external_allow_namespace.into_iter().collect(),
                };
                let http;
                let model: &dyn CortexSummarizer =
                    if let (Some(url), Some(name)) = (summarizer_url, summarizer_model) {
                        let key = match summarizer_api_key_env {
                            Some(var) => std::env::var(var).map_err(|_| {
                                error(
                                    "CONFIG",
                                    "summarizer API key environment variable is unavailable",
                                )
                            })?,
                            None => "local".into(),
                        };
                        http = HttpHighScentSummarizer::new(&url, name, key)?;
                        &http
                    } else {
                        &FirstSentence
                    };
                print_json(
                    &Store::open_read_only(db)?.cortex_sync_with_policy(&cortex, model, &policy)?,
                )?
            }
            CortexCommand::Verify { db, cortex } => {
                print_json(&Store::open_read_only(db)?.cortex_verify(&cortex)?)?
            }
            CortexCommand::Tree {
                point,
                cortex,
                scope,
                topic,
                level,
                valid_from,
                valid_to,
                limit,
            } => {
                let bound = |s: String| s.parse().or_else(|_| time(&s));
                let q = boatmem_store::CortexQuery {
                    scope,
                    topic,
                    level,
                    valid_from: valid_from.map(bound).transpose()?,
                    valid_to: valid_to.map(bound).transpose()?,
                    limit,
                };
                print_json(&Store::open_read_only(&point.db)?.cortex_tree(
                    &cortex,
                    point.date()?,
                    point.knowledge.known()?,
                    &q,
                )?)?;
            }
        },
        Command::CompileEvidence {
            cortex,
            point,
            index,
            query,
            mode,
            operator,
            budget_bytes,
            ambient_budget_bytes,
            window_turns,
            limit,
            scope,
            topic,
            require_evidence,
            retrieval,
        } => {
            let options = boatmem_store::PacketQuery {
                operator: operator
                    .map(|value| serde_json::from_value(json!(value)))
                    .transpose()
                    .map_err(|e| error("INVALID_PARAMS", e))?,
                query,
                mode: if mode == "fast" {
                    boatmem_store::PacketMode::Fast
                } else {
                    boatmem_store::PacketMode::Deep
                },
                budget_bytes,
                ambient_budget_bytes,
                window_turns,
                limit,
                scope,
                topic,
                require_evidence,
                aliases: Aliases::new(),
            };
            let index = index.unwrap_or_else(|| point.db.with_file_name("search.db"));
            let packet = retrieval
                .service(index)?
                .with_cortex(cortex)
                .compile_evidence_packet(
                    &Store::open(&point.db)?,
                    point.date()?,
                    point.knowledge.known()?,
                    options,
                )?;
            serde_json::to_writer(io::stdout().lock(), &packet).map_err(|e| error("IO", e))?;
            println!();
        }
        Command::Timeline {
            point,
            entity_id,
            role,
            grade,
            topic,
            mode,
            include_pending,
            limit,
            offset,
        } => {
            let options=serde_json::from_value(json!({"role":role,"grade":grade,"topic":topic,"mode":match mode{SearchMode::Current=>"current",SearchMode::HistoricalEvidence=>"historical_evidence"},"include_pending":include_pending,"limit":limit,"offset":offset})).map_err(|e|error("INVALID_PARAMS",e))?;
            print_json(&Store::open(&point.db)?.timeline(
                point.date()?,
                point.knowledge.known()?,
                &entity_id,
                &options,
            )?)?;
        }
        Command::ImportRecords {
            db,
            file,
            stdin,
            jsonl,
        } => {
            let raw = importers::read_bytes_or_stdin(file.as_deref(), stdin)?;
            let store = Store::open(db)?;
            if jsonl {
                print_json(&importers::import_records_jsonl(&store, &raw)?)?;
            } else {
                let seq = store.import_records(now(), strict_json(&raw)?)?;
                print_json(&json!({"final_tx_seq":seq}))?;
            }
        }
        Command::ImportSessions {
            db,
            format,
            path,
            namespace,
        } => {
            let report =
                importers::import_sessions(&Store::open(db)?, format, &path, namespace.as_deref())?;
            print_json(&report)?;
            return Ok(report.errors.is_empty());
        }
        Command::Setup {
            dir,
            embed_url,
            embed_model,
            embed_api_key_env,
            rerank_url,
            rerank_model,
            rerank_api_key_env,
            ollama_url,
            skip_probe,
            add_dirs,
        } => {
            print_json(&setup::run_setup(setup::SetupOptions {
                dir,
                embed_url,
                embed_model,
                embed_api_key_env,
                rerank_url,
                rerank_model,
                rerank_api_key_env,
                ollama_url,
                skip_probe,
                add_dirs,
            })?)?;
        }
        Command::Sync { config, full } => {
            let (report, ok) = setup::run_sync(setup::SyncOptions { config, full })?;
            print_json(&report)?;
            return Ok(ok);
        }
        Command::Clip {
            db,
            text,
            stdin,
            title,
            source,
            topics,
            speaker,
            id,
        } => {
            print_json(&importers::run_clip(
                &Store::open(db)?,
                importers::ClipOptions {
                    text,
                    stdin,
                    title,
                    source,
                    topics,
                    speaker,
                    id,
                },
            )?)?;
        }
        Command::Doctor {
            db,
            index,
            cortex,
            embed_url,
            rerank_url,
            timeout_ms,
        } => {
            let (report, ok) = setup::run_doctor(setup::DoctorOptions {
                db,
                index,
                cortex,
                embed_url,
                rerank_url,
                timeout_ms,
            })?;
            print_json(&report)?;
            return Ok(ok);
        }
        Command::Connect {
            host,
            db,
            index,
            cortex,
            boatmem_bin,
            server_name,
            profile,
            read_only,
            embed_url,
            embed_model,
            embed_api_key_env,
            rerank_url,
            rerank_model,
            rerank_api_key_env,
            config_path,
            write,
            print_prompt,
        } => {
            if print_prompt {
                println!("{}", setup::HOST_PROMPT_SNIPPET);
                return Ok(true);
            }
            let profile_str = match profile {
                ProfileArg::Legacy => "legacy",
                ProfileArg::Agent => "agent",
                ProfileArg::ReflectionWorker => "reflection-worker",
            };
            print_json(&setup::run_connect(setup::ConnectOptions {
                host,
                db,
                index,
                cortex,
                boatmem_bin,
                server_name,
                profile: profile_str.into(),
                read_only,
                embed_url,
                embed_model,
                embed_api_key_env,
                rerank_url,
                rerank_model,
                rerank_api_key_env,
                config_path,
                write,
            })?)?;
        }
        Command::SealTopic {
            db,
            topic,
            policy,
            valid_at,
            known_seq,
            allow_slice_disclosure,
        } => {
            print_json(&boatmem_compile::seal_topic(
                &Store::open(db)?,
                time(&valid_at)?,
                known_seq,
                &strict_json(&std::fs::read(topic).map_err(io_error)?)?,
                &strict_json(&std::fs::read(policy).map_err(io_error)?)?,
                allow_slice_disclosure,
            )?)?;
        }
        Command::ImportDir {
            db,
            dir,
            namespace,
            extensions,
            include_hidden,
        } => {
            let report = import_dir::run(
                &Store::open(db)?,
                &dir,
                &namespace,
                &extensions,
                include_hidden,
            )?;
            print_json(&report)?;
            return Ok(report.errors.is_empty());
        }
        Command::Coverage {
            action: CoverageCommand::Import { db, file },
        } => {
            let records =
                strict_json::<Vec<CoverageRecord>>(&std::fs::read(file).map_err(io_error)?)?;
            let imported = records.len();
            let seq = Store::open(db)?.import_coverage(now(), records)?;
            print_json(&json!({"imported": imported, "final_tx_seq": seq}))?;
        }
        Command::State {
            db,
            decision,
            valid_at,
            knowledge,
        } => {
            let (view, state, head) =
                Store::open(db)?.get_state(time(&valid_at)?, knowledge.known()?, &decision)?;
            print_json(&boatmem_mcp::with_view(
                &view,
                json!({"state":state,"target_head":head}),
            ))?;
        }
        Command::Search {
            cortex,
            unit,
            query_mode,
            route,
            topic,
            channel,
            require_evidence,
            scope,
            db,
            index,
            query,
            mode,
            valid_at,
            limit,
            offset,
            scan_budget,
            require_all_terms,
            exact_phrase,
            context_bytes,
            retrieval,
            knowledge,
        } => {
            require(
                !require_evidence || channel.as_deref() == Some("facts"),
                "require_evidence requires the facts channel",
            )?;
            let store = Store::open(db)?;
            let d = valid_at
                .as_deref()
                .map(time)
                .transpose()?
                .unwrap_or_else(now);

            let mode = match mode {
                SearchMode::Current => Mode::Current,
                SearchMode::HistoricalEvidence => Mode::HistoricalEvidence,
            };
            let aliases = retrieval.inputs.aliases()?;
            let client = retrieval.inputs.embedding.client()?;
            let reranker = retrieval.rerank.client()?;
            let query = Query {
                query: &query,
                mode,
                limit,
                offset,
                scan_budget,
                require_all_terms,
                exact_phrase: exact_phrase || (unit == "revision" && query_mode == "literal"),
                context_bytes,
                aliases: Some(&aliases),
                route: route
                    .map(|v| serde_json::from_value(json!(v)))
                    .transpose()
                    .map_err(|e| error("INVALID_PARAMS", e))?
                    .or_else(|| {
                        (channel.is_some() || unit == "record").then_some(if client.is_some() {
                            boatmem_search::Route::Auto
                        } else {
                            boatmem_search::Route::Lexical
                        })
                    }),
            };
            let known = knowledge.known()?;
            if let Some(channel) = channel {
                let mode = serde_json::from_value(json!(query_mode))
                    .map_err(|e| error("INVALID_PARAMS", e))?;
                let filters = boatmem_search::FactFilters {
                    topic: topic.as_deref(),
                    scope: scope.as_deref(),
                    require_evidence,
                };
                match channel.as_str() {
                    "fused" => {
                        let service = SearchService::new(&index, client, Aliases::new())
                            .with_reranker(reranker)
                            .with_cortex(cortex);
                        let results = service.fused(&store, d, known, query, mode, filters)?;
                        serde_json::to_writer(io::stdout().lock(), &results)
                            .map_err(|e| error("IO", e))?;
                        println!();
                    }
                    "associations" => {
                        let results = store.search_associations_with_cortex(
                            d,
                            known,
                            &index,
                            query,
                            mode,
                            filters,
                            client.as_ref(),
                            reranker.as_ref(),
                            cortex.as_deref(),
                        )?;
                        serde_json::to_writer(io::stdout().lock(), &results)
                            .map_err(|e| error("IO", e))?;
                        println!();
                    }
                    _ => print_json(&store.search_facts_with_reranker(
                        d,
                        known,
                        &index,
                        query,
                        mode,
                        filters,
                        client.as_ref(),
                        reranker.as_ref(),
                    )?)?,
                }
                return Ok(true);
            }
            if unit == "record" {
                let mode = serde_json::from_value(json!(query_mode))
                    .map_err(|e| error("INVALID_PARAMS", e))?;
                let results = store.with_search_snapshot(d, known, |r| {
                    boatmem_search::search_records(
                        r,
                        &index,
                        query,
                        mode,
                        topic.as_deref(),
                        |seq| r.root_at(seq),
                        client.as_ref(),
                    )
                })?;
                serde_json::to_writer(io::stdout().lock(), &results).map_err(|e| error("IO", e))?;
                println!();
                return Ok(true);
            }
            require(topic.is_none(), "topic filtering requires record search")?;
            let results = store.with_search_snapshot(d, known, |r| {
                boatmem_search::search_revisions(
                    r,
                    &index,
                    query,
                    |seq| r.root_at(seq),
                    client.as_ref(),
                )
            })?;
            use io::Write;
            let mut out = io::stdout().lock();
            serde_json::to_writer(&mut out, &results).map_err(|e| error("INVALID_JSON", e))?;
            out.write_all(b"\n").map_err(io_error)?;
        }
        Command::Review { action } => match action {
            ReviewCommand::Preview {
                point,
                candidate_id,
            } => print_json(&Store::open(&point.db)?.preview_candidate(
                &candidate_id,
                point.date()?,
                point.knowledge.known()?,
            )?)?,
            ReviewCommand::Snooze {
                db,
                candidate_id,
                digest,
                reviewer,
                until,
                expected_head_seq,
                rationale,
            } => {
                let tx = Store::open(db)?.snooze_candidate(
                    now(),
                    boatmem_store::SnoozeInput {
                        candidate_id,
                        candidate_digest: digest,
                        reviewer,
                        until_utc_us: time(&until)?,
                        expected_head_seq,
                        rationale,
                    },
                )?;
                print_json(&json!({"committed_seq":tx.tx_seq,"snapshot_root":tx.tx_root}))?;
            }
            ReviewCommand::List { db } => print_json(&candidates(
                &Store::open(db)?.snapshot(now(), Known::Latest)?,
            ))?,
            ReviewCommand::Approve(args) => review(args, ReviewAction::Approve)?,
            ReviewCommand::Reject(args) => review(args, ReviewAction::Reject)?,
        },
        Command::Compile(args) => topic(args, None, None)?,
        Command::Export {
            args,
            scope,
            seal_seq,
        } => topic(args, Some(&scope), seal_seq)?,
        Command::Verify {
            bundle_dir,
            bundle,
            db,
            checkpoint,
        } => {
            if let Some(db) = db {
                let report = Store::open(db)?.verify_store()?;
                if checkpoint.is_some_and(|cp| cp != report.checkpoint) {
                    return Err(error("CHECKPOINT_INTEGRITY", "external checkpoint differs"));
                }
                print_json(&report)?;
                return Ok(true);
            }
            let legacy_report = bundle_dir.is_some();
            let mut verification = boatmem_compile::verify_bundle(
                &bundle.or(bundle_dir).expect("bundle argument"),
                checkpoint.as_ref(),
            );
            if legacy_report && verification.verification_scope == Some("full") {
                verification.verification_scope = None;
                verification.content_seq = None;
            }
            print_json(&verification)?;
            return Ok(verification.replay == boatmem_compile::ReplayVerdict::Pass
                && matches!(
                    verification.checkpoint,
                    boatmem_compile::CheckpointVerdict::Matched
                        | boatmem_compile::CheckpointVerdict::Unanchored
                ));
        }
        Command::VerifyDb { db } => print_json(&Store::open(db)?.verify_store()?)?,
        Command::Index {
            action:
                IndexCommand::Rebuild {
                    db,
                    index,
                    embedding,
                },
        } => {
            let store = Store::open(db)?;
            let client = embedding.client()?;
            let lock = boatmem_search::IndexLock::acquire(&index)?;
            print_json(&store.with_search_snapshot(now(), Known::Latest, |r| {
                lock.rebuild_reader(r, client.as_ref())
            })?)?;
        }
        Command::Index {
            action:
                IndexCommand::Sync {
                    db,
                    index,
                    full,
                    embedding,
                },
        } => {
            let store = Store::open(db)?;
            let client = embedding.client()?;
            let lock = boatmem_search::IndexLock::acquire(&index)?;
            print_json(&store.with_search_snapshot(now(), Known::Latest, |r| {
                lock.sync_reader(r, client.as_ref(), full)
            })?)?;
        }
        Command::Remember { db, file, erasable } => {
            let input = strict_json(&read_intake(&file)?)?;
            print_json(&Store::open(db)?.remember_with_options(now(), input, erasable)?)?;
        }
        Command::Observe { db, file, erasable } => {
            let input = strict_json(&read_intake(&file)?)?;
            print_json(&Store::open(db)?.record_observation_with_options(
                now(),
                input,
                erasable,
            )?)?;
        }
        Command::RejectObservation {
            concept_deny,
            fingerprint,
            db,
            observation_id,
            reason,
            authority,
        } => {
            print_json(&Store::open(db)?.reject_observation(
                now(),
                RejectObservationInput {
                    concept_deny,
                    fingerprint_sha256: fingerprint,
                    observation_id,
                    reason,
                    authority,
                },
            )?)?;
        }
        Command::Observations {
            point,
            kind,
            target,
            scope,
            status,
            query,
            limit,
            offset,
        } => {
            print_json(&Store::open(&point.db)?.list_observations(
                point.date()?,
                point.knowledge.known()?,
                &ObservationFilter {
                    kind,
                    target_key: target,
                    scope,
                    status,
                    query,
                    limit,
                    offset,
                },
            )?)?;
        }
        Command::Skills {
            point,
            record_kind,
            scope,
            status,
            query,
            limit,
            offset,
        } => {
            print_json(&Store::open(&point.db)?.list_skills(
                point.date()?,
                point.knowledge.known()?,
                &SkillFilter {
                    record_kind,
                    scope,
                    status,
                    query,
                    limit,
                    offset,
                },
            )?)?;
        }
        Command::Memoir {
            point,
            scope,
            subject,
            from,
            to,
            limit,
            offset,
        } => {
            print_json(
                &Store::open(&point.db)?.memoir_timeline(
                    point.date()?,
                    point.knowledge.known()?,
                    &MemoirFilter {
                        scope,
                        subject_key: subject,
                        from_utc_us: from
                            .as_deref()
                            .map(|value| memoir_bound(value, false))
                            .transpose()?,
                        to_utc_us: to
                            .as_deref()
                            .map(|value| memoir_bound(value, true))
                            .transpose()?,
                        limit,
                        offset,
                    },
                )?,
            )?;
        }
        Command::Context {
            point,
            topic,
            scope,
            entity_id,
            query,
            limit,
            include_superseded,
        } => {
            print_json(&Store::open(&point.db)?.get_context(
                point.date()?,
                point.knowledge.known()?,
                &ContextQuery {
                    topic,
                    scope,
                    entity_id,
                    query,
                    limit,
                    include_superseded,
                },
            )?)?;
        }
        Command::Memory {
            point,
            item_id,
            item_ids_file,
            kind,
            scope,
            subject,
            status,
            epistemic_level,
            query,
            limit,
            offset,
        } => {
            let store = Store::open(&point.db)?;
            let d = point.date()?;
            let k = point.knowledge.known()?;
            if let Some(file) = item_ids_file {
                let input = read_intake(&file)?;
                let text = std::str::from_utf8(&input).map_err(|e| error("INVALID_PARAMS", e))?;
                let ids = if text.trim_start().starts_with('[') {
                    strict_json::<Vec<String>>(&input)?
                } else {
                    text.lines()
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)
                        .collect()
                };
                print_json(&store.get_memories(d, k, &ids)?)?;
            } else if let [id] = item_id.as_slice() {
                print_json(&store.get_memory(d, k, id)?)?;
            } else if !item_id.is_empty() {
                print_json(&store.get_memories(d, k, &item_id)?)?;
            } else {
                print_json(&store.list_memories(
                    d,
                    k,
                    &MemoryFilter {
                        kind,
                        scope,
                        subject_key: subject,
                        status,
                        epistemic_level,
                        query,
                        limit,
                        offset,
                    },
                )?)?;
            }
        }
        Command::Commitments {
            point,
            entity_id,
            promisor,
            promisee,
            matter,
            status,
            overdue,
            query,
            limit,
            offset,
        } => {
            print_json(&Store::open(&point.db)?.list_commitments(
                point.date()?,
                point.knowledge.known()?,
                &CommitmentFilter {
                    entity_id,
                    promisor_entity_id: promisor,
                    promisee_entity_id: promisee,
                    matter_key: matter,
                    fulfillment_status: status,
                    overdue_only: overdue,
                    query,
                    limit,
                    offset,
                },
            )?)?;
        }
        Command::Serve {
            cortex,
            db,
            index,
            stdio: true,
            profile,
            read_only,
            retrieval,
        } => {
            let store = if read_only {
                Store::open_read_only(db)?
            } else {
                Store::open(db)?
            };
            boatmem_mcp::Server::with_search(store, retrieval.service(index)?.with_cortex(cortex))
                .with_profile(match profile {
                    ProfileArg::Legacy => boatmem_mcp::McpProfile::Legacy,
                    ProfileArg::Agent => boatmem_mcp::McpProfile::Agent,
                    ProfileArg::ReflectionWorker => boatmem_mcp::McpProfile::ReflectionWorker,
                })
                .serve(io::stdin().lock(), io::stdout().lock())
                .map_err(io_error)?;
        }
        Command::Serve { stdio: false, .. } => {
            return Err(error("INVALID_PARAMS", "--stdio is required"));
        }
        Command::ServeWeb {
            cortex,
            db,
            bind,
            index,
            title,
            lang,
            overlay_dir,
            allow_online_tiles,
            map_assets_dir,
            read_only,
            retrieval,
        } => {
            let index = index.unwrap_or_else(|| db.with_file_name("search.db"));
            let store = if read_only {
                Store::open_read_only(db)?
            } else {
                Store::open(db)?
            };
            web::serve(
                store,
                bind,
                retrieval.service(index)?.with_cortex(cortex),
                web::WebUiConfig {
                    title,
                    lang,
                    overlay_dir,
                    allow_online_tiles,
                    map_assets_dir,
                },
            )?;
        }
    }
    Ok(true)
}

fn topic(args: TopicArgs, scope: Option<&str>, seal_seq: Option<u64>) -> Result<()> {
    let store = Store::open(args.db)?;
    let d = args.valid_at.as_deref().map(time).transpose()?;
    let mut decision_keys = args.link_decision;
    decision_keys.sort();
    decision_keys.dedup();
    require(
        decision_keys.is_empty() || args.topic.is_some(),
        "linked decisions require a topic",
    )?;
    let spec = args
        .topic
        .map(|key| {
            if scope == Some("topic") && std::path::Path::new(&key).is_file() {
                require(
                    decision_keys.is_empty(),
                    "choose a topic file or linked decisions",
                )?;
                strict_json(&std::fs::read(key).map_err(io_error)?)
            } else {
                Ok(TopicSpec {
                    topic_key: key,
                    decision_keys,
                })
            }
        })
        .transpose()?;
    let policy = args
        .coverage_policy
        .map(|path| strict_json::<CoveragePolicy>(&std::fs::read(path).map_err(io_error)?))
        .transpose()?;
    let compiled = if scope == Some("topic") {
        require(
            args.knowledge.known_seq.is_none() && args.knowledge.known_at.is_none(),
            "use seal-seq for topic export",
        )?;
        boatmem_compile::export_selected(
            &store,
            d,
            spec.as_ref(),
            policy.as_ref(),
            seal_seq,
            &args.out,
        )?
    } else {
        require(seal_seq.is_none(), "seal-seq requires topic scope")?;
        let snapshot = store.snapshot(
            d.ok_or_else(|| error("INVALID_PARAMS", "valid-at required"))?,
            args.knowledge.known()?,
        )?;
        let spec = spec.ok_or_else(|| error("INVALID_PARAMS", "topic required"))?;
        let policy = policy.unwrap_or_default();
        if scope.is_some() {
            boatmem_compile::export(&snapshot, &spec, &policy, &args.out)?
        } else {
            boatmem_compile::write_compiled(&snapshot, &spec, &policy, &args.out)?
        }
    };
    print_json(
        &json!({"store_id": compiled.manifest.store_id, "snapshot_seq": compiled.manifest.snapshot_seq, "snapshot_root": compiled.manifest.snapshot_root, "manifest_sha256": sha256(&compiled.manifest_json), "dossier_sha256": sha256(compiled.dossier.as_bytes())}),
    )
}

fn review(args: ReviewArgs, action: ReviewAction) -> Result<()> {
    let input = ReviewInput {
        candidate_id: args.candidate_id,
        reviewer: args.reviewer,
        action,
        reviewed_payload_sha256: args.payload_sha256,
        expected_target_head: args.expected_target_head,
        note: args.note,
    };
    print_json(&review_receipt(
        &Store::open(args.db)?,
        input,
        args.expected_head_seq,
    )?)
}

fn review_receipt(store: &Store, input: ReviewInput, seq: Option<u64>) -> Result<Value> {
    let (review, checkpoint) = match input.action {
        ReviewAction::Approve => store.approve_candidate(now(), input, seq)?,
        ReviewAction::Reject => store.reject_candidate(now(), input, seq)?,
    };
    let mut out = json!(review);
    out["committed_seq"] = json!(checkpoint.seq);
    out["snapshot_root"] = json!(checkpoint.root);
    Ok(out)
}
fn candidates(snapshot: &dyn Snapshot) -> Value {
    let ledger = snapshot.ledger();
    let candidates: Vec<_> = ledger.candidates.values().map(|row| {
        let candidate = &row.value;
        let status = match ledger.candidate_review(&candidate.candidate_id).map(|r| r.value.input.action) {
            Some(ReviewAction::Approve) => "approved", Some(ReviewAction::Reject) => "rejected", None => "pending",
        };
        json!({"candidate": candidate, "status": status,"snoozed_until_utc_us":ledger.snoozed_until(&candidate.candidate_id,snapshot.view().valid_at_utc_us), "expected_target_head": candidate.input.target_decision_key.as_deref().and_then(|key| ledger.target_head(key))})
    }).collect();
    boatmem_mcp::with_view(snapshot.view(), json!({"candidates": candidates}))
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    use std::io::Write;
    let mut out = io::stdout().lock();
    out.write_all(&canonical(value)?).map_err(io_error)?;
    out.write_all(b"\n").map_err(io_error)
}

fn io_error(e: io::Error) -> Error {
    error("IO", e)
}
