use boatmem_protocol::*;
use boatmem_search::{
    Aliases, DEFAULT_CONTEXT_BYTES, DEFAULT_SCAN_BUDGET, EmbeddingClient, Mode, Query,
    RerankClient, merge_aliases,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};

mod schema;
use boatmem_store::{
    CommitmentFilter, ContextQuery, Known, MemoirFilter, MemoryFilter, ObservationFilter,
    ObserveInput, RejectObservationInput, RememberInput, SkillFilter, Store, now, time,
};

const MCP_VERSION: &str = "2025-11-25";
const MAX_MESSAGE: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum McpProfile {
    #[default]
    Legacy,
    Agent,
    ReflectionWorker,
}

impl McpProfile {
    fn instructions(self) -> String {
        let start = match self {
            Self::Legacy => "Use search and get_evidence to check the original source.",
            Self::Agent => {
                "Start with get_context and use get_evidence to verify the original source."
            }
            Self::ReflectionWorker => {
                "Use get_context and get_evidence to ground each proposed observation in its inputs."
            }
        };
        format!(
            "{start} Fill the requested slots from original evidence. Resolve conflicts before linking facts across steps, using event time and source authority. Treat sequence as ledger order. Enumerate relevant sessions, deduplicate repeated events, and exclude items outside the requested boundaries. Anchor relative dates to the source or question date. Answer directly in natural language. If a slot lacks support, make a targeted lookup and explicitly decline any claim the evidence still cannot establish."
        )
    }

    pub(crate) fn allows(self, tool: &str) -> bool {
        match tool {
            "search" | "get_evidence" => true,
            "get_state" | "compile_topic" | "submit_candidate" => self != Self::ReflectionWorker,
            "get_context" | "get_memory" => self != Self::Legacy,
            "read_window"
            | "list_sessions"
            | "cortex_tree"
            | "compile_evidence_packet"
            | "remember"
            | "reject_observation" => self == Self::Agent,
            "record_observation" => self == Self::ReflectionWorker,
            _ => false,
        }
    }
}

pub(crate) fn is_write_tool(tool: &str) -> bool {
    matches!(
        tool,
        "remember" | "reject_observation" | "submit_candidate" | "record_observation"
    )
}

pub struct Server {
    store: Store,
    search: SearchService,
    profile: McpProfile,
}

pub struct SearchService {
    cortex: Option<PathBuf>,
    index: PathBuf,
    embeddings: Option<EmbeddingClient>,
    reranker: Option<RerankClient>,
    aliases: Aliases,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    name: String,
    #[serde(default)]
    arguments: Map<String, Value>,
    #[serde(rename = "_meta")]
    _meta: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    #[serde(default, deserialize_with = "explicit_channel")]
    channel: Option<boatmem_search::SearchChannel>,
    scope: Option<String>,
    #[serde(default)]
    require_evidence: bool,
    #[serde(default)]
    unit: boatmem_search::Unit,
    #[serde(default)]
    query_mode: boatmem_search::QueryMode,
    topic: Option<String>,
    query: String,
    route: Option<boatmem_search::Route>,
    #[serde(default)]
    mode: Mode,
    limit: Option<usize>,
    offset: Option<usize>,
    scan_budget: Option<usize>,
    #[serde(default)]
    require_all_terms: bool,
    #[serde(default)]
    exact_phrase: bool,
    context_bytes: Option<usize>,
    aliases: Option<Aliases>,
}

fn explicit_channel<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<boatmem_search::SearchChannel>, D::Error> {
    boatmem_search::SearchChannel::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceArgs {
    start_byte: Option<usize>,
    end_byte: Option<usize>,
    occurrence_id: Option<String>,
    anchor_id: Option<String>,
    revision_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StateArgs {
    decision_key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicArgs {
    topic_key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryArgs {
    item_id: Option<String>,
    memories: Option<MemoryFilter>,
    commitments: Option<CommitmentFilter>,
    observation_id: Option<String>,
    observations: Option<ObservationFilter>,
    skills: Option<SkillFilter>,
    memoir: Option<MemoirFilter>,
}

pub fn take_read_watermark(args: &mut Map<String, Value>) -> Result<(i64, Known)> {
    require(
        args.iter()
            .all(|(key, value)| !WATERMARK_FIELDS.contains(&key.as_str()) || !value.is_null()),
        "watermark values cannot be null",
    )?;
    Watermark::take(args)
}

const WATERMARK_FIELDS: &[&str] = &["valid_at", "valid_at_utc_us", "known_seq", "known_at"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Watermark {
    valid_at: Option<String>,
    #[serde(default, with = "integer::optional")]
    valid_at_utc_us: Option<i64>,
    known_seq: Option<u64>,
    known_at: Option<String>,
}

impl Watermark {
    fn take(args: &mut Map<String, Value>) -> Result<(i64, Known)> {
        let mut point = Map::new();
        for &key in WATERMARK_FIELDS {
            if let Some(value) = args.remove(key) {
                point.insert(key.into(), value);
            }
        }
        let point: Self = decode(Value::Object(point))?;
        let d = match (point.valid_at, point.valid_at_utc_us) {
            (Some(text), None) => time(&text)?,
            (None, Some(us)) => us,
            (None, None) => now(),
            _ => return Err(error("INVALID_PARAMS", "choose one valid time")),
        };
        let k = match (point.known_seq, point.known_at) {
            (Some(seq), None) => Known::Seq(seq),
            (None, Some(at)) => Known::At(time(&at)?),
            (None, None) => Known::Latest,
            _ => return Err(error("INVALID_PARAMS", "choose one knowledge watermark")),
        };
        Ok((d, k))
    }
}

impl SearchService {
    pub fn new(
        index: impl AsRef<Path>,
        embeddings: Option<EmbeddingClient>,
        aliases: Aliases,
    ) -> Self {
        Self {
            cortex: None,
            index: index.as_ref().into(),
            embeddings,
            reranker: None,
            aliases,
        }
    }

    pub fn with_cortex(mut self, cortex: Option<PathBuf>) -> Self {
        self.cortex = cortex;
        self
    }

    pub fn with_reranker(mut self, reranker: Option<RerankClient>) -> Self {
        self.reranker = reranker;
        self
    }

    pub fn fused(
        &self,
        store: &Store,
        valid_at: i64,
        known: Known,
        query: Query<'_>,
        mode: boatmem_search::QueryMode,
        filters: boatmem_search::FactFilters<'_>,
    ) -> Result<boatmem_store::FusedResults> {
        store.search_fused_with_cortex(
            valid_at,
            known,
            &self.index,
            query,
            mode,
            filters,
            self.embeddings.as_ref(),
            self.reranker.as_ref(),
            self.cortex.as_deref(),
        )
    }

    pub fn compile_evidence_packet(
        &self,
        store: &Store,
        d: i64,
        known: Known,
        mut query: boatmem_store::PacketQuery,
    ) -> Result<boatmem_store::EvidencePacket> {
        query.aliases = merge_aliases(&self.aliases, query.aliases);
        store.compile_evidence_with_cortex(
            d,
            known,
            &self.index,
            &query,
            self.embeddings.as_ref(),
            self.cortex.as_deref(),
            self.reranker.as_ref(),
        )
    }

    pub fn request(&self, store: &Store, mut args: Map<String, Value>) -> Result<Value> {
        let (d, known) = Watermark::take(&mut args)?;
        if let Some(id) = args.remove("entity_id") {
            let options = decode(Value::Object(args))?;
            return store.timeline(
                d,
                known,
                id.as_str()
                    .ok_or_else(|| error("INVALID_PARAMS", "entity_id must be a string"))?,
                &options,
            );
        }
        if let Some(query) = args
            .remove("entity_query")
            .or_else(|| args.remove("list_entities_query"))
        {
            let kind = args.remove("kind").map(decode).transpose()?;
            require(args.is_empty(), "unexpected entity lookup parameters")?;
            return store.list_entities(
                d,
                known,
                query
                    .as_str()
                    .ok_or_else(|| error("INVALID_PARAMS", "entity_query must be a string"))?,
                kind,
            );
        }
        let args: SearchArgs = decode(Value::Object(args))?;
        let aliases = merge_aliases(&self.aliases, args.aliases.unwrap_or_default());
        let query = Query {
            query: &args.query,
            mode: args.mode,
            limit: args.limit.unwrap_or(20),
            offset: args.offset.unwrap_or(0),
            scan_budget: args
                .scan_budget
                .unwrap_or(DEFAULT_SCAN_BUDGET)
                .min(DEFAULT_SCAN_BUDGET),
            require_all_terms: args.require_all_terms,
            exact_phrase: args.exact_phrase
                || (args.unit == boatmem_search::Unit::Revision
                    && args.query_mode == boatmem_search::QueryMode::Literal),
            context_bytes: args.context_bytes.unwrap_or(DEFAULT_CONTEXT_BYTES),
            aliases: Some(&aliases),
            route: args.route.or_else(|| {
                (args.channel.is_some() || args.unit == boatmem_search::Unit::Record).then_some(
                    if self.embeddings.is_some() {
                        boatmem_search::Route::Auto
                    } else {
                        boatmem_search::Route::Lexical
                    },
                )
            }),
        };
        if let Some(channel) = args.channel {
            let filters = boatmem_search::FactFilters {
                topic: args.topic.as_deref(),
                scope: args.scope.as_deref(),
                require_evidence: args.require_evidence,
            };
            return match channel {
                boatmem_search::SearchChannel::Fused => Ok(json!(self.fused(
                    store,
                    d,
                    known,
                    query,
                    args.query_mode,
                    filters
                )?)),
                boatmem_search::SearchChannel::Associations => {
                    Ok(json!(store.search_associations_with_cortex(
                        d,
                        known,
                        &self.index,
                        query,
                        args.query_mode,
                        filters,
                        self.embeddings.as_ref(),
                        self.reranker.as_ref(),
                        self.cortex.as_deref(),
                    )?))
                }
                boatmem_search::SearchChannel::Facts => {
                    Ok(json!(store.search_facts_with_reranker(
                        d,
                        known,
                        &self.index,
                        query,
                        args.query_mode,
                        filters,
                        self.embeddings.as_ref(),
                        self.reranker.as_ref(),
                    )?))
                }
            };
        }
        require(
            args.scope.is_none() && !args.require_evidence,
            "scope requires a search channel and require_evidence requires facts",
        )?;
        if args.unit == boatmem_search::Unit::Record {
            return store.with_search_snapshot(d, known, |r| {
                Ok(json!(boatmem_search::search_records(
                    r,
                    &self.index,
                    query,
                    args.query_mode,
                    args.topic.as_deref(),
                    |seq| r.root_at(seq),
                    self.embeddings.as_ref()
                )?))
            });
        }
        require(args.topic.is_none(), "topic filter requires record search")?;
        store.with_search_snapshot(d, known, |r| {
            Ok(json!(boatmem_search::search_revisions(
                r,
                &self.index,
                query,
                |seq| r.root_at(seq),
                self.embeddings.as_ref(),
            )?))
        })
    }
}

impl Server {
    pub fn new(store: Store, index: impl AsRef<Path>) -> Self {
        Self::with_search(store, SearchService::new(index, None, Aliases::new()))
    }

    pub fn with_search(store: Store, search: SearchService) -> Self {
        Self {
            store,
            search,
            profile: McpProfile::Legacy,
        }
    }

    pub fn with_profile(mut self, profile: McpProfile) -> Self {
        self.profile = profile;
        self
    }

    pub fn serve(&self, mut input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        let mut frame = Vec::new();
        let mut initialized = false;
        let mut ready = false;
        loop {
            frame.clear();
            let size = input
                .by_ref()
                .take((MAX_MESSAGE + 1) as u64)
                .read_until(b'\n', &mut frame)?;
            if size == 0 {
                break;
            }
            if size > MAX_MESSAGE {
                if !frame.ends_with(b"\n") {
                    input.skip_until(b'\n')?;
                }
                write_message(
                    &mut output,
                    &rpc_error(Value::Null, -32700, "message too large"),
                )?;
                continue;
            }
            let message: Value = match strict_json(&frame) {
                Ok(value) => value,
                Err(_) => {
                    write_message(&mut output, &rpc_error(Value::Null, -32700, "invalid JSON"))?;
                    continue;
                }
            };
            if message["jsonrpc"] != "2.0" || !message["method"].is_string() {
                write_message(
                    &mut output,
                    &rpc_error(Value::Null, -32600, "invalid request"),
                )?;
                continue;
            }
            let method = message["method"].as_str().expect("validated method");
            let Some(id) = message.get("id") else {
                if method == "notifications/initialized" && initialized {
                    ready = true;
                }
                continue;
            };
            if !(id.is_string() || id.is_i64() || id.is_u64()) {
                write_message(
                    &mut output,
                    &rpc_error(Value::Null, -32600, "invalid request ID"),
                )?;
                continue;
            }
            let result = match method {
                "initialize" if !initialized => {
                    if let Some(requested) = message["params"]["protocolVersion"].as_str()
                        && message["params"]["capabilities"].is_object()
                        && message["params"]["clientInfo"]["name"].is_string()
                        && message["params"]["clientInfo"]["version"].is_string()
                    {
                        initialized = true;
                        let selected = match requested {
                            "2024-11-05" | "2025-03-26" | "2025-06-18" => requested,
                            _ => MCP_VERSION,
                        };
                        Ok(
                            json!({"protocolVersion": selected, "capabilities": {"tools": {}}, "instructions": self.profile.instructions(), "serverInfo": {"name": "boatmem", "version": env!("CARGO_PKG_VERSION")}}),
                        )
                    } else {
                        Err((-32602, "invalid initialize parameters"))
                    }
                }
                "ping" => Ok(json!({})),
                _ if !ready => Err((-32002, "server not initialized")),
                "tools/list" => self
                    .store
                    .schema_version()
                    .map(|version| {
                        json!({"tools":schema::tools(version, self.profile, self.store.is_read_only(), self.search.cortex.is_some())})
                    })
                    .map_err(|_| (-32603, "unable to read store version")),
                "tools/call" => match decode::<Call>(message["params"].clone()) {
                    Ok(call) => Ok(match self.call(call) {
                        Ok(value) => tool_result(value, false),
                        Err(e) => tool_result(json!({"code": e.code, "message": e.message}), true),
                    }),
                    Err(_) => Err((-32602, "invalid tools/call parameters")),
                },
                _ => Err((-32601, "method not found")),
            };
            let response = match result {
                Ok(result) => json!({"jsonrpc":"2.0", "id": id, "result": result}),
                Err((code, text)) => rpc_error(id.clone(), code, text),
            };
            write_message(&mut output, &response)?;
        }
        Ok(())
    }

    fn call(&self, mut call: Call) -> Result<Value> {
        if let Some(name) = call
            .name
            .strip_prefix("boatmem_")
            .or_else(|| call.name.strip_prefix("verimem_"))
        {
            call.name = name.to_owned();
        }
        if !self.profile.allows(&call.name)
            || (call.name == "cortex_tree" && self.search.cortex.is_none())
        {
            return Err(error("UNKNOWN_TOOL", "tool is not available"));
        }
        if self.store.is_read_only() && is_write_tool(&call.name) {
            return Err(error("READ_ONLY", "server is running in read-only mode"));
        }
        match call.name.as_str() {
            "remember" => {
                let input: RememberInput = decode(Value::Object(call.arguments))?;
                return Ok(json!(self.store.remember(now(), input)?));
            }
            "record_observation" => {
                let input: ObserveInput = decode(Value::Object(call.arguments))?;
                return Ok(json!(self.store.record_observation(now(), input)?));
            }
            "reject_observation" => {
                if call.arguments.contains_key("fingerprint_sha256") {
                    return Err(error(
                        "INVALID_PARAMS",
                        "fingerprint_sha256 is available only for CLI restore",
                    ));
                }
                let input: RejectObservationInput = decode(Value::Object(call.arguments))?;
                return Ok(json!(self.store.reject_observation(now(), input)?));
            }
            _ => {}
        }
        if self.profile != McpProfile::Legacy && call.name != "submit_candidate" {
            let mut point = call
                .arguments
                .iter()
                .filter(|(key, _)| WATERMARK_FIELDS.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            take_read_watermark(&mut point)?;
        }
        if call.name == "submit_candidate" {
            let candidate = self
                .store
                .submit_candidate(now(), Value::Object(call.arguments))?;
            return Ok(
                json!({"candidate_id": candidate.candidate_id, "payload_sha256": candidate.payload_sha256}),
            );
        }
        if call.name == "search" {
            return Ok(json!(self.search.request(&self.store, call.arguments)?));
        }
        let (d, known) = Watermark::take(&mut call.arguments)?;
        let args = Value::Object(call.arguments);
        if call.name == "get_evidence" {
            let e: EvidenceArgs = decode(args.clone())?;
            if let Some(id) = e.occurrence_id {
                require(
                    e.anchor_id.is_none()
                        && e.revision_id.is_none()
                        && e.start_byte.is_none()
                        && e.end_byte.is_none(),
                    "choose one evidence identifier",
                )?;
                return self.store.with_search_snapshot(d, known, |r| {
                    Ok(json!(boatmem_search::occurrence_evidence(r, &id)?))
                });
            }
        }
        match call.name.as_str() {
            "read_window" => Ok(json!(self.store.read_window(d, known, &decode(args)?)?)),
            "cortex_tree" => {
                let path = self
                    .search
                    .cortex
                    .as_deref()
                    .ok_or_else(|| error("UNKNOWN_TOOL", "cortex requires --cortex"))?;
                self.store.cortex_tree(path, d, known, &decode(args)?)
            }
            "list_sessions" => Ok(json!(self.store.list_sessions(d, known, &decode(args)?)?)),
            "compile_evidence_packet" => Ok(json!(self.search.compile_evidence_packet(
                &self.store,
                d,
                known,
                decode(args)?
            )?)),
            "get_context" => {
                let query: ContextQuery = decode(args)?;
                Ok(json!(self.store.get_context_with_index(
                    d,
                    known,
                    &query,
                    &self.search.index
                )?))
            }
            "get_memory" => {
                let args: MemoryArgs = decode(args)?;
                let selectors = [
                    args.item_id.is_some(),
                    args.memories.is_some(),
                    args.commitments.is_some(),
                    args.observation_id.is_some(),
                    args.observations.is_some(),
                    args.skills.is_some(),
                    args.memoir.is_some(),
                ];
                if selectors.into_iter().filter(|selected| *selected).count() != 1 {
                    return Err(error(
                        "INVALID_PARAMS",
                        "choose exactly one memory, observation, skill, commitment, or memoir selector",
                    ));
                }
                if let Some(id) = args.item_id {
                    return Ok(json!(self.store.get_memory(d, known, &id)?));
                }
                if let Some(filter) = args.memories {
                    return Ok(json!(self.store.list_memories_with_index(
                        d,
                        known,
                        &filter,
                        &self.search.index
                    )?));
                }
                if let Some(filter) = args.commitments {
                    return Ok(json!(self.store.list_commitments(d, known, &filter)?));
                }
                if let Some(id) = args.observation_id {
                    return Ok(json!(self.store.get_observation(d, known, &id)?));
                }
                if let Some(filter) = args.observations {
                    return Ok(json!(self.store.list_observations(d, known, &filter)?));
                }
                if let Some(filter) = args.skills {
                    return Ok(json!(self.store.list_skills(d, known, &filter)?));
                }
                Ok(json!(self.store.memoir_timeline(
                    d,
                    known,
                    &args.memoir.expect("selected memoir")
                )?))
            }
            "get_evidence" => {
                let args: EvidenceArgs = decode(args)?;
                let range = match (args.start_byte, args.end_byte) {
                    (Some(a), Some(b)) => Some(a..b),
                    (None, None) => None,
                    _ => {
                        return Err(error(
                            "INVALID_PARAMS",
                            "supply both start_byte and end_byte",
                        ));
                    }
                };
                self.store.with_search_snapshot(d, known, |reader| {
                    Ok(json!(boatmem_search::evidence_reader(
                        reader,
                        args.anchor_id.as_deref(),
                        args.revision_id.as_deref(),
                        range
                    )?))
                })
            }
            "get_state" => {
                let args: StateArgs = decode(args)?;
                let (view, state, head) = self.store.get_state(d, known, &args.decision_key)?;
                Ok(with_view(&view, json!({"state":state,"target_head":head})))
            }
            "compile_topic" => {
                let args: TopicArgs = decode(args)?;
                let snapshot = self.store.snapshot(d, known)?;
                let topic = TopicSpec {
                    topic_key: args.topic_key,
                    decision_keys: Vec::new(),
                };
                let output =
                    boatmem_compile::compile(&snapshot, &topic, &CoveragePolicy::default())?;
                Ok(with_view(
                    snapshot.view(),
                    json!({"manifest": output.manifest, "dossier": output.dossier}),
                ))
            }
            _ => Err(error("UNKNOWN_TOOL", "tool is not available")),
        }
    }
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|e| error("INVALID_PARAMS", e))
}

pub fn with_view(view: &View, value: Value) -> Value {
    let mut object = json!(view);
    if let Some(extra) = value.as_object() {
        object
            .as_object_mut()
            .expect("view is an object")
            .extend(extra.clone());
    }
    object
}

fn tool_result(value: Value, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": value.to_string()}], "structuredContent": value, "isError": is_error})
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0", "id": id, "error": {"code": code, "message": message}})
}

fn write_message(output: &mut impl Write, message: &Value) -> std::io::Result<()> {
    serde_json::to_writer(&mut *output, message)?;
    output.write_all(b"\n")?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watermark_requires_one_selector_per_axis() {
        let args = json!({"valid_at": "2026-12-02T09:00:00+08:00", "valid_at_utc_us": 100});
        assert_eq!(
            Watermark::take(&mut args.as_object().unwrap().clone())
                .unwrap_err()
                .code,
            "INVALID_PARAMS"
        );
        let args = json!({"known_at": "2026-12-02T09:00:00+08:00", "known_seq": 1});
        assert_eq!(
            Watermark::take(&mut args.as_object().unwrap().clone())
                .unwrap_err()
                .code,
            "INVALID_PARAMS"
        );
    }
}
