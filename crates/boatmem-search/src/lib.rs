mod associations;
pub use associations::*;
pub use boatmem_protocol::SearchChannel;
mod timeline;
use boatmem_protocol::*;
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::Range;
use std::path::Path;
pub use timeline::*;

mod documents;
mod embedding;
mod facts;
mod projection;
mod records;
mod rerank;
mod vector;
mod vector_scan;
pub use documents::{DocumentCandidates, DocumentKind, card_candidates, document_candidates};
pub use facts::*;
pub use records::*;
pub use vector_scan::Scores as SemanticScores;
pub use vector_scan::invalidate as invalidate_vector_cache;

pub use embedding::{DEFAULT_EMBED_BATCH_SIZE, DEFAULT_EMBED_TIMEOUT_MS, EmbeddingClient};
pub use rerank::{
    DEFAULT_RERANK_TIMEOUT_MS, DEFAULT_RERANK_TOP_N, MAX_RERANK_TOP_N, RerankClient,
    rerank_doc_text,
};

pub type Aliases = BTreeMap<String, Vec<String>>;

pub fn merge_aliases(configured: &Aliases, requested: Aliases) -> Aliases {
    let mut merged = configured.clone();
    for (term, values) in requested {
        merged.entry(term).or_default().extend(values);
    }
    for values in merged.values_mut() {
        values.sort_unstable();
        values.dedup();
    }
    merged
}

/// Maximum semantic rank that may add a dual-channel RRF bonus to a lexical hit.
pub const SEMANTIC_BOOST_MAX_RANK: usize = 64;

/// Balanced RRF vote (1.0 relative to lexical 1.0), applied after the cosine gate.
pub fn semantic_rrf(rank: usize) -> f64 {
    1.0 / (60.0 + rank as f64)
}

/// Dual-channel semantic bonus for lexical hits, capped to the top semantic pool so
/// deep-tail semantic distractors cannot leapfrog top pure-semantic matches.
pub fn semantic_rrf_boost(rank: usize) -> f64 {
    if rank == 0 || rank > SEMANTIC_BOOST_MAX_RANK {
        0.0
    } else {
        semantic_rrf(rank)
    }
}

pub const INDEX_SCHEMA: u32 = 6;
const TOKENIZER: &str = "fts5/ascii/bigrams+words/grouped_digits/v5";
pub const DEFAULT_SCAN_BUDGET: usize = 8 * 1024 * 1024;
pub const DEFAULT_CONTEXT_BYTES: usize = 120;
pub const EXCERPT_LIMIT: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexHeader {
    pub store_id: String,
    pub index_schema: u32,
    pub tokenizer_fingerprint: String,
    pub unitizer_fingerprint: String,
    pub analyzer_fingerprint: String,
    #[serde(with = "integer")]
    pub built_through_seq: u64,
    pub prefix_root: String,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Current,
    #[serde(alias = "historical")]
    HistoricalEvidence,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    #[default]
    Auto,
    Lexical,
    Hybrid,
}

#[derive(Clone, Copy, Debug)]
pub struct Query<'a> {
    pub query: &'a str,
    pub mode: Mode,
    pub limit: usize,
    pub offset: usize,
    pub scan_budget: usize,
    pub require_all_terms: bool,
    pub exact_phrase: bool,
    pub context_bytes: usize,
    pub aliases: Option<&'a Aliases>,
    pub route: Option<Route>,
}

impl Default for Query<'_> {
    fn default() -> Self {
        Self {
            query: "",
            mode: Mode::Current,
            limit: 20,
            offset: 0,
            scan_budget: DEFAULT_SCAN_BUDGET,
            require_all_terms: false,
            exact_phrase: false,
            context_bytes: DEFAULT_CONTEXT_BYTES,
            aliases: None,
            route: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hit {
    pub revision_id: String,
    pub blob_sha256: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub excerpt: String,
    pub window_start_byte: usize,
    pub window_end_byte: usize,
    pub window_excerpt: String,
    pub matched_terms: Vec<String>,
    pub missing_terms: Vec<String>,
    pub coverage_ratio: f64,
    pub retracted: bool,
    pub score_breakdown: ScoreBreakdown,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScoreBreakdown {
    pub rrf_score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bm25_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lexical_coverage: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_taken: Option<String>,
    pub lexical_rank: Option<usize>,
    pub vector_rank: Option<usize>,
    pub vector_cosine: Option<f64>,
    pub matched_terms: Vec<String>,
    pub missing_terms: Vec<String>,
    pub coverage_ratio: f64,
}

#[derive(Debug, Serialize)]
pub struct Results {
    #[serde(flatten)]
    pub view: View,
    pub hits: Vec<Hit>,
    pub next_offset: Option<usize>,
    pub search_mode: &'static str,
    pub vector_status: String,
}

fn sql(e: rusqlite::Error) -> Error {
    error("SEARCH_INDEX", e)
}
fn io(e: std::io::Error) -> Error {
    error("SEARCH_INDEX", e)
}

pub fn rebuild(snapshot: &(impl SearchRead + ?Sized), path: &Path) -> Result<IndexHeader> {
    rebuild_with_embeddings(snapshot, path, None)
}

pub fn rebuild_with_embeddings(
    snapshot: &(impl SearchRead + ?Sized),
    path: &Path,
    client: Option<&EmbeddingClient>,
) -> Result<IndexHeader> {
    rebuild_reader(snapshot, path, client)
}
pub struct IndexLock {
    path: std::path::PathBuf,
    _lock: fs::File,
}

impl IndexLock {
    pub fn acquire(path: &Path) -> Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            _lock: index_lock(path)?,
        })
    }

    pub fn rebuild_reader(
        &self,
        snapshot: &(impl SearchRead + ?Sized),
        client: Option<&EmbeddingClient>,
    ) -> Result<IndexHeader> {
        rebuild_locked(snapshot, &self.path, client)
    }

    pub fn sync_reader(
        &self,
        reader: &(impl SearchRead + ?Sized),
        client: Option<&EmbeddingClient>,
        full: bool,
    ) -> Result<SyncReport> {
        sync_reader_locked(reader, &self.path, client, full)
    }
}

pub fn rebuild_reader(
    snapshot: &(impl SearchRead + ?Sized),
    path: &Path,
    client: Option<&EmbeddingClient>,
) -> Result<IndexHeader> {
    IndexLock::acquire(path)?.rebuild_reader(snapshot, client)
}

fn index_lock(path: &Path) -> Result<fs::File> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(io)?;
    let name = path
        .file_name()
        .ok_or_else(|| error("SEARCH_INDEX", "index requires a filename"))?;
    let mut lock_name = std::ffi::OsString::from(".");
    lock_name.push(name);
    lock_name.push(".lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(parent.join(lock_name))
        .map_err(io)?;
    lock.lock().map_err(io)?;
    Ok(lock)
}

fn rebuild_locked(
    snapshot: &(impl SearchRead + ?Sized),
    path: &Path,
    client: Option<&EmbeddingClient>,
) -> Result<IndexHeader> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(io)?;
    let head = projection::head(snapshot.watermark());
    let previous = if path.try_exists().map_err(io)? {
        // A rebuild may replace an older projection, including one bound to another store.
        let existing =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
        let recognizable:bool=existing.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name IN ('documents','unit_terms') AND type='table') AND NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='store_meta')",[],|r|r.get(0)).map_err(sql)?;
        require(recognizable, "index destination is not a search projection")?;
        let version: u32 = existing
            .query_row("SELECT index_schema FROM metadata", [], |r| r.get(0))
            .map_err(sql)?;
        let forget = snapshot.forget_watermark()?;
        check_index_watermarks(&existing, &head, forget)?;
        if (4..=INDEX_SCHEMA).contains(&version) {
            let parsed = header(&existing).ok();
            if let Some(old) = &parsed {
                erase_before_sync(&existing, path, snapshot, old, &head, forget)?;
            }
            parsed.map(|header| (header, existing))
        } else {
            require(version < INDEX_SCHEMA, "unsupported future index schema")?;
            None
        }
    } else {
        None
    };
    let prior = previous.as_ref().map(|(head, conn)| (conn, head));
    replace_projection(snapshot, path, |temp| {
        projection::build(snapshot, temp, prior, client)
    })
}

fn replace_projection<T>(
    reader: &(impl SearchRead + ?Sized),
    path: &Path,
    build: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = parent.join(format!(".boatmem-index-{}.tmp", uuid::Uuid::new_v4()));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(io)?;
    let result = build(&temp).and_then(|value| {
        let _guard = reader.lock_outbound_disclosure()?;
        fs::rename(&temp, path).map_err(io)?;
        Ok(value)
    });
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn metadata_watermark(conn: &Connection) -> Option<(String, u64)> {
    conn.query_row("SELECT store_id,built_through_seq FROM metadata", [], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .ok()
}

fn check_index_watermarks(conn: &Connection, head: &IndexHeader, forget: u64) -> Result<()> {
    if let Some((store_id, built)) = metadata_watermark(conn)
        && store_id == head.store_id
    {
        let erased = conn
            .query_row("SELECT forget_watermark FROM metadata", [], |r| {
                r.get::<_, u64>(0)
            })
            .unwrap_or(0);
        if built > head.built_through_seq || erased > forget {
            return Err(error(
                "STALE_SNAPSHOT",
                "search index is already ahead of the requested snapshot or its erasure watermark",
            ));
        }
    }
    Ok(())
}

fn header(conn: &Connection) -> Result<IndexHeader> {
    conn.query_row("SELECT store_id,index_schema,tokenizer_fingerprint,built_through_seq,prefix_root,unitizer_fingerprint,analyzer_fingerprint FROM metadata", [], |r| Ok(IndexHeader { store_id: r.get(0)?, index_schema: r.get(1)?, tokenizer_fingerprint: r.get(2)?, built_through_seq: r.get(3)?, prefix_root: r.get(4)?,unitizer_fingerprint:r.get(5)?,analyzer_fingerprint:r.get(6)? })).map_err(sql)
}

#[derive(Debug, Serialize)]
pub struct SyncReport {
    pub synced: bool,
    pub delta_transactions: u64,
    pub status: &'static str,
}

pub fn sync_reader(
    reader: &(impl SearchRead + ?Sized),
    path: &Path,
    client: Option<&EmbeddingClient>,
    full: bool,
) -> Result<SyncReport> {
    IndexLock::acquire(path)?.sync_reader(reader, client, full)
}

fn sync_reader_locked(
    reader: &(impl SearchRead + ?Sized),
    path: &Path,
    client: Option<&EmbeddingClient>,
    full: bool,
) -> Result<SyncReport> {
    let head = projection::head(reader.watermark());
    let forget = reader.forget_watermark()?;
    if path.try_exists().map_err(io)? {
        let conn =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
        let parsed = header(&conn).ok();
        check_index_watermarks(&conn, &head, forget)?;
        let erased = match &parsed {
            Some(old) => erase_before_sync(&conn, path, reader, old, &head, forget)?,
            None => false,
        };
        if !full
            && let Some(old) = &parsed
            && old.index_schema == 5
            && compatible_prefix(reader, old, &head)
            && can_sync_vectors(&conn, old, &head, client)
        {
            replace_projection(reader, path, |temp| {
                projection::upgrade_v5(&conn, reader, temp)?;
                sync_reader_locked(reader, temp, client, false)?;
                Ok(())
            })?;
            return Ok(SyncReport {
                synced: true,
                delta_transactions: head.built_through_seq - old.built_through_seq,
                status: "rebuilt",
            });
        }
        if !full
            && let Some(old) = parsed
            && old.index_schema == INDEX_SCHEMA
            && documents::complete(&conn)
                .is_ok_and(|complete| complete == reader.projects_documents())
            && compatible_prefix(reader, &old, &head)
            && can_sync_vectors(&conn, &old, &head, client)
        {
            let delta = head.built_through_seq - old.built_through_seq;
            if delta == 0 {
                return Ok(SyncReport {
                    synced: erased,
                    delta_transactions: 0,
                    status: if erased { "incremental" } else { "up_to_date" },
                });
            }
            let prepared = client
                .map(|c| {
                    vector::prepare(reader, Some((&conn, &old)), c, Some(old.built_through_seq))
                        .map(|p| (p, c))
                })
                .transpose()?;
            drop(conn);
            let mut conn = projection_writer(path)?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(sql)?;
            let has_vectors = vector::exists(&tx)?;
            if has_vectors {
                vector::begin_pruning(&tx)?;
            }
            projection::project(&tx, reader, Some(old.built_through_seq))?;
            documents::project(&tx, reader, Some(old.built_through_seq))?;
            if let Some((plan, client)) = prepared {
                plan.write(&tx, &head, client, true)?;
            }
            if has_vectors {
                vector::finish_pruning(&tx)?;
            }
            tx.execute(
                "UPDATE metadata SET built_through_seq=?,prefix_root=?,rows_sha256=NULL",
                params![head.built_through_seq, head.prefix_root],
            )
            .map_err(sql)?;
            let _guard = reader.lock_outbound_disclosure()?;
            tx.commit().map_err(sql)?;
            return Ok(SyncReport {
                synced: true,
                delta_transactions: delta,
                status: "incremental",
            });
        }
    }
    rebuild_locked(reader, path, client)?;
    Ok(SyncReport {
        synced: true,
        delta_transactions: head.built_through_seq,
        status: "rebuilt",
    })
}

fn projection_writer(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(sql)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))
        .map_err(sql)?;
    conn.execute_batch("PRAGMA secure_delete=ON").map_err(sql)?;
    Ok(conn)
}

// Commit erasure separately so a failed rebuild or embedding request cannot restore postings.
fn erase_before_sync(
    existing: &Connection,
    path: &Path,
    reader: &(impl SearchRead + ?Sized),
    old: &IndexHeader,
    head: &IndexHeader,
    forget: u64,
) -> Result<bool> {
    if forget == 0 || old.index_schema != INDEX_SCHEMA || !compatible_prefix(reader, old, head) {
        return Ok(false);
    }
    let after: u64 = existing
        .query_row("SELECT forget_watermark FROM metadata", [], |r| r.get(0))
        .map_err(sql)?;
    if after >= forget {
        truncate_projection_wal(path)?;
        return Ok(false);
    }
    let mut conn = projection_writer(path)?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(sql)?;
    let has_vectors = vector::exists(&tx)?;
    if has_vectors {
        vector::begin_pruning(&tx)?;
    }
    documents::purge(&tx, reader, after)?;
    for rev in reader.purged_revisions(after)? {
        projection::purge_revision(&tx, &rev, false)?;
    }
    if has_vectors {
        vector::finish_pruning(&tx)?;
    }
    tx.execute(
        "UPDATE metadata SET forget_watermark=?,rows_sha256=NULL",
        [forget],
    )
    .map_err(sql)?;
    tx.commit().map_err(sql)?;
    vector_scan::invalidate(&head.store_id);
    truncate_projection_wal(path)?;
    Ok(true)
}

fn truncate_projection_wal(path: &Path) -> Result<()> {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    if Path::new(&wal).try_exists().map_err(io)? {
        let busy: bool = projection_writer(path)?
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
            .map_err(sql)?;
        if busy {
            return Err(error(
                "ERASURE_CHECKPOINT_BUSY",
                "search WAL truncation blocked by an active reader",
            ));
        }
    }
    Ok(())
}

fn compatible_prefix(
    reader: &(impl SearchRead + ?Sized),
    old: &IndexHeader,
    head: &IndexHeader,
) -> bool {
    old.store_id == head.store_id
        && old.tokenizer_fingerprint == head.tokenizer_fingerprint
        && old.unitizer_fingerprint == head.unitizer_fingerprint
        && old.analyzer_fingerprint == head.analyzer_fingerprint
        && old.built_through_seq <= head.built_through_seq
        && reader
            .root_at(old.built_through_seq)
            .is_ok_and(|root| root == old.prefix_root)
}

fn can_sync_vectors(
    conn: &Connection,
    old: &IndexHeader,
    head: &IndexHeader,
    client: Option<&EmbeddingClient>,
) -> bool {
    match client {
        Some(client) => vector::compatible(conn, old, client).unwrap_or(false),
        None => {
            head.built_through_seq == old.built_through_seq
                || !vector::exists(conn).unwrap_or(false)
        }
    }
}

pub fn search(
    snapshot: &dyn Snapshot,
    index: &Path,
    query: Query<'_>,
    root_at: impl FnOnce(u64) -> Result<String>,
) -> Result<Results> {
    search_with_embeddings(snapshot, index, query, root_at, None)
}

pub fn search_with_embeddings(
    snapshot: &dyn Snapshot,
    index: &Path,
    query: Query<'_>,
    root_at: impl FnOnce(u64) -> Result<String>,
    client: Option<&EmbeddingClient>,
) -> Result<Results> {
    search_revisions(snapshot, index, query, root_at, client)
}
pub fn search_revisions(
    reader: &(impl SearchRead + ?Sized),
    index: &Path,
    query: Query<'_>,
    root_at: impl FnOnce(u64) -> Result<String>,
    client: Option<&EmbeddingClient>,
) -> Result<Results> {
    require(
        !query.query.is_empty()
            && query.query.len() <= EXCERPT_LIMIT
            && query.limit > 0
            && query.limit <= 100,
        "query and limit are out of bounds",
    )?;
    let terms = query_terms(query)?;
    let view = reader.watermark();
    let variants: BTreeSet<_> = terms.iter().flat_map(|term| &term.variants).collect();
    let needs_scan = variants
        .iter()
        .any(|variant| variant.chars().take(2).count() < 2 || variant.contains('\0'));
    let (projection, indexed) = indexed_candidates(
        index,
        view,
        &variants,
        needs_scan,
        reader.forget_watermark()?,
        root_at,
    )?;
    let candidates = LexicalCandidates {
        built_through: projection
            .as_ref()
            .map_or(0, |(_, head)| head.built_through_seq),
        indexed,
        needs_scan: needs_scan || projection.is_none(),
    };
    let active_client = client.filter(|_| query.route != Some(Route::Lexical));
    let extra = BTreeSet::new();
    let ids = candidates.indexed.keys().cloned().collect::<BTreeSet<_>>();
    let meta = reader.scoped(ReadScope::Search {
        revisions: &ids,
        after: candidates.built_through,
        scan: candidates.needs_scan,
        record_ids: &extra,
        rescan: &extra,
    })?;
    let visibility = Visibility::new(&meta, view.valid_at_utc_us, view.known_seq);
    let lexical = lexical_hits(
        reader,
        &visibility,
        query,
        &terms,
        &candidates,
        active_client.is_none(),
    )?;
    let direct = query.route == Some(Route::Auto)
        && active_client.is_some()
        && lexical.first().is_some_and(|h| h.coverage_ratio >= 0.75)
        && (query.exact_phrase
            || identifier_query(query.query)
            || lexical.len() >= query.limit.min(3));
    let (vectors, status) = if direct {
        (None, "skipped:lexical_direct".into())
    } else {
        match (active_client, projection) {
            (Some(client), Some((conn, head))) => {
                match vector::revision_hits(&conn, &head, client, reader, query, &terms) {
                    Ok(rows) => (Some(rows), "ready".into()),
                    Err(e) => (None, format!("degraded:{}", e.code.to_ascii_lowercase())),
                }
            }
            (Some(_), None) => (None, "degraded:vector_missing".into()),
            _ => (None, "disabled".into()),
        }
    };
    let search_mode = if vectors.is_some() {
        "hybrid_rrf"
    } else {
        "lexical_only"
    };
    let route = query.route.map(|r| match (direct, vectors.is_some(), r) {
        (true, _, _) => "lexical_direct",
        (_, true, Route::Hybrid) => "hybrid_forced",
        (_, true, _) => "hybrid_adaptive",
        _ => "lexical_only",
    });
    let hits = fuse(
        lexical,
        vectors,
        query.require_all_terms || query.exact_phrase,
        route,
    );
    let end = query.offset.saturating_add(query.limit);
    let next_offset = (hits.len() > end).then_some(end);
    Ok(Results {
        view: view.clone(),
        hits: hits
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
            .collect(),
        next_offset,
        search_mode,
        vector_status: status,
    })
}

fn identifier_query(query: &str) -> bool {
    query.split_whitespace().any(|term| {
        term.chars().any(|c| c.is_ascii_digit()) && term.chars().any(|c| c.is_alphabetic())
    })
}

struct LexicalCandidates {
    built_through: u64,
    indexed: BTreeMap<String, f64>,
    needs_scan: bool,
}

fn lexical_hits(
    reader: &(impl SearchRead + ?Sized),
    visibility: &Visibility<'_>,
    query: Query<'_>,
    terms: &[Term<'_>],
    candidates: &LexicalCandidates,
    page_only: bool,
) -> Result<Vec<Hit>> {
    let ledger = visibility.ledger;
    let view = reader.watermark();
    let mut hits = Vec::new();
    let mut scanned = 0usize;
    for row in ledger
        .revisions
        .values()
        .filter(|r| r.seq <= view.known_seq)
    {
        let rev = &row.value;
        if reader
            .forgotten(Some(&rev.revision_id), None, Some(&rev.blob_sha256))?
            .is_some()
        {
            continue;
        }
        let scan = candidates.needs_scan || row.seq > candidates.built_through;
        if !scan && !candidates.indexed.contains_key(&rev.revision_id) {
            continue;
        }
        let revision_retracted = visibility.revision_retracted(&rev.revision_id);
        if query.mode == Mode::Current && revision_retracted {
            continue;
        }
        if !is_text(&rev.media_type) {
            continue;
        }
        let bytes = reader.blob(&rev.blob_sha256)?;
        let raw = std::str::from_utf8(&bytes).map_err(|e| error("INVALID_TEXT", e))?;
        if scan {
            scanned = scanned.saturating_add(raw.len().max(1));
            if scanned > query.scan_budget {
                return Err(error(
                    "QUERY_BUDGET_EXCEEDED",
                    "canonical search scan exceeded the byte budget",
                ));
            }
        }
        let spans = scoped_spans(visibility, rev);
        let searchable = if query.mode == Mode::Current {
            visible_ranges(
                spans
                    .iter()
                    .filter(|span| !span.visible)
                    .map(|span| &span.range),
                raw.len(),
            )
        } else {
            std::iter::once(0..raw.len()).collect()
        };
        let normalized = Normalized::new(raw);
        let mut matches = Vec::new();
        let mut matched = vec![false; terms.len()];
        for (group, term) in terms.iter().enumerate() {
            for variant in &term.variants {
                let mut offset = 0;
                while let Some(relative) = normalized.text[offset..].find(variant) {
                    let start = offset + relative;
                    let range = normalized.raw_range(start, start + variant.len());
                    offset = start + variant.chars().next().expect("nonempty variant").len_utf8();
                    let i = searchable.partition_point(|visible| visible.end <= range.start);
                    if searchable.get(i).is_some_and(|visible| {
                        visible.start <= range.start && range.end <= visible.end
                    }) {
                        matched[group] = true;
                        matches.push(Match {
                            range,
                            group,
                            visible_range: i,
                        });
                        if terms.len() == 1 {
                            break;
                        }
                    }
                }
            }
        }
        let count = matched.iter().filter(|&&matched| matched).count();
        if count == 0 || (query.require_all_terms && count != terms.len()) {
            continue;
        }
        let (primary, cover) = if terms.len() > 1 {
            compact_span(&mut matches, count)
        } else {
            let first = matches
                .iter()
                .min_by_key(|hit| (hit.range.start, hit.range.end))
                .expect("matched term");
            (first, first.range.clone())
        };
        let retracted = query.mode == Mode::HistoricalEvidence
            && (revision_retracted
                || spans.iter().any(|span| {
                    span.retracted && cover.start < span.range.end && span.range.start < cover.end
                }));
        hits.push((
            cover.len(),
            RankedHit {
                revision: rev,
                raw,
                primary: primary.range.clone(),
                visible: searchable[primary.visible_range].clone(),
                matched,
                count,
                retracted,
            }
            .render(terms, query.context_bytes, &Ranks::default()),
        ));
        // A single literal term keeps revision order, so later revisions cannot change this page.
        if page_only
            && terms.len() == 1
            && query.route.is_none()
            && hits.len() > query.offset.saturating_add(query.limit)
        {
            break;
        }
    }
    if terms.len() > 1 || query.route.is_some() {
        let score = |id: &str| candidates.indexed.get(id).copied().unwrap_or_default();
        hits.sort_by(|(w, a), (v, b)| {
            b.matched_terms
                .len()
                .cmp(&a.matched_terms.len())
                .then_with(|| {
                    if query.route.is_some() {
                        score(&b.revision_id).total_cmp(&score(&a.revision_id))
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| (w, &a.revision_id).cmp(&(v, &b.revision_id)))
        });
        if query.route.is_some() {
            for (_, hit) in &mut hits {
                hit.score_breakdown.bm25_score = Some(score(&hit.revision_id));
            }
        }
    }
    Ok(hits.into_iter().map(|(_, h)| h).collect())
}

#[derive(Default)]
struct Ranks {
    lexical: Option<usize>,
    vector: Option<(usize, f64)>,
}

impl Ranks {
    fn score(&self) -> f64 {
        const K: f64 = 60.0;
        let term = |rank| 1.0 / (K + rank as f64);
        self.lexical.map_or(0.0, term) + self.vector.map_or(0.0, |(rank, _)| term(rank))
    }
}

fn fuse(
    mut lexical: Vec<Hit>,
    vectors: Option<Vec<(Hit, f64)>>,
    strict: bool,
    route: Option<&str>,
) -> Vec<Hit> {
    let lexical_weight = if vectors.is_some() && route.is_some() {
        2.
    } else {
        1.
    };
    for (i, hit) in lexical.iter_mut().enumerate() {
        let rank = i + 1;
        hit.score_breakdown.lexical_rank = Some(rank);
        hit.score_breakdown.rrf_score = lexical_weight / (60. + rank as f64);
        if let Some(route) = route {
            hit.score_breakdown.route_taken = Some(route.into());
            hit.score_breakdown.lexical_coverage = Some(hit.coverage_ratio);
        }
    }
    let Some(vectors) = vectors else {
        return lexical;
    };
    let mut hits: BTreeMap<_, _> = lexical
        .into_iter()
        .map(|h| (h.revision_id.clone(), h))
        .collect();
    for (i, (h, cosine)) in vectors.into_iter().enumerate() {
        if strict && !hits.contains_key(&h.revision_id) {
            continue;
        }
        let entry = hits.entry(h.revision_id.clone()).or_insert(h);
        let rank = i + 1;
        if let Some(route) = route {
            entry.score_breakdown.route_taken = Some(route.into());
            entry.score_breakdown.lexical_coverage = Some(entry.coverage_ratio);
            entry.score_breakdown.bm25_score.get_or_insert(0.);
        }
        entry.score_breakdown.vector_rank = Some(rank);
        entry.score_breakdown.vector_cosine = Some(cosine);
        entry.score_breakdown.rrf_score += 1. / (60. + rank as f64);
    }
    let mut hits = hits.into_values().collect::<Vec<_>>();
    let anchored = |h: &Hit| route.is_some() && h.coverage_ratio >= 0.75;
    hits.sort_by(|a, b| {
        anchored(b)
            .cmp(&anchored(a))
            .then_with(|| {
                b.score_breakdown
                    .rrf_score
                    .total_cmp(&a.score_breakdown.rrf_score)
            })
            .then_with(|| a.revision_id.cmp(&b.revision_id))
    });
    hits
}

struct Normalized {
    text: String,
    removed: Vec<usize>,
}

impl Normalized {
    fn new(raw: &str) -> Self {
        let bytes = raw.as_bytes();
        let mut text = String::with_capacity(raw.len());
        let mut removed = Vec::new();
        for (i, ch) in raw.char_indices() {
            if ch == ','
                && i > 0
                && bytes[i - 1].is_ascii_digit()
                && bytes
                    .get(i + 1..i + 4)
                    .is_some_and(|group| group.iter().all(u8::is_ascii_digit))
                && !bytes.get(i + 4).is_some_and(u8::is_ascii_digit)
            {
                removed.push(text.len());
            } else {
                text.push(ch.to_ascii_lowercase());
            }
        }
        Self { text, removed }
    }

    fn raw_range(&self, start: usize, end: usize) -> Range<usize> {
        let start = start + self.removed.partition_point(|&comma| comma <= start);
        let end = end + self.removed.partition_point(|&comma| comma < end);
        start..end
    }
}

struct Term<'a> {
    label: &'a str,
    variants: BTreeSet<String>,
}

fn query_terms(query: Query<'_>) -> Result<Vec<Term<'_>>> {
    let labels: Vec<_> = if query.exact_phrase {
        vec![query.query]
    } else {
        query.query.split_whitespace().collect()
    };
    require(
        !query.query.trim().is_empty(),
        "query requires a nonempty term",
    )?;
    let mut aliases = BTreeMap::<String, Vec<&str>>::new();
    for (label, values) in query
        .aliases
        .filter(|_| !query.exact_phrase)
        .into_iter()
        .flatten()
    {
        aliases
            .entry(Normalized::new(label).text)
            .or_default()
            .extend(values.iter().map(String::as_str));
    }
    let mut terms = Vec::new();
    let mut groups = BTreeMap::<String, usize>::new();
    for label in labels {
        let normalized = Normalized::new(label).text;
        let mut variants = BTreeSet::from([normalized.clone()]);
        for alias in aliases.get(&normalized).into_iter().flatten() {
            require(
                !alias.trim().is_empty() && alias.len() <= EXCERPT_LIMIT,
                "alias is empty or too long",
            )?;
            variants.insert(Normalized::new(alias).text);
        }
        match groups.entry(normalized) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(terms.len());
                terms.push(Term { label, variants });
            }
            std::collections::btree_map::Entry::Occupied(entry) => {
                terms[*entry.get()].variants.extend(variants)
            }
        }
    }
    Ok(terms)
}

type Projection = Option<(Connection, IndexHeader)>;

fn open_projection(
    index: &Path,
    view: &View,
    forget: u64,
    root_at: impl FnOnce(u64) -> Result<String>,
) -> Result<Projection> {
    if !index.try_exists().map_err(io)? {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(index, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
    conn.execute_batch("BEGIN").map_err(sql)?;
    let head =
        header(&conn).map_err(|_| error("INDEX_MISMATCH", "rebuild the search projection"))?;
    if head.store_id != view.store_id
        || !(5..=INDEX_SCHEMA).contains(&head.index_schema)
        || head.unitizer_fingerprint != projection::UNITIZER
        || head.analyzer_fingerprint != projection::ANALYZER
        || head.tokenizer_fingerprint != TOKENIZER
        || root_at(head.built_through_seq)? != head.prefix_root
    {
        return Err(error(
            "INDEX_MISMATCH",
            "projection store, schema, tokenizer, or prefix differs",
        ));
    }
    if forget > 0
        && (head.index_schema < 6
            || conn
                .query_row("SELECT forget_watermark FROM metadata", [], |r| {
                    r.get::<_, u64>(0)
                })
                .map_err(sql)?
                < forget)
    {
        vector_scan::invalidate(&head.store_id);
        return Ok(None);
    }
    Ok(Some((conn, head)))
}
fn indexed_candidates(
    index: &Path,
    view: &View,
    variants: &BTreeSet<&String>,
    needs_scan: bool,
    forget: u64,
    root_at: impl FnOnce(u64) -> Result<String>,
) -> Result<(Projection, BTreeMap<String, f64>)> {
    let projection = open_projection(index, view, forget, root_at)?;
    let Some((conn, _)) = &projection else {
        return if needs_scan || forget > 0 {
            Ok((None, BTreeMap::new()))
        } else {
            Err(error("INDEX_MISSING", "rebuild the search projection"))
        };
    };
    let mut indexed = BTreeMap::<String, f64>::new();
    if !needs_scan {
        let mut stmt = conn
            .prepare_cached("SELECT revision_id FROM occurrences WHERE doc_id=?")
            .map_err(sql)?;
        for (doc, score) in projection::candidate_scores(conn, variants)? {
            for id in stmt.query_map([doc], |r| r.get(0)).map_err(sql)? {
                indexed
                    .entry(id.map_err(sql)?)
                    .and_modify(|old| *old = old.max(score))
                    .or_insert(score);
            }
        }
        // Revision searches can cross record boundaries or include undeclared spans.
        let mut stmt = conn
            .prepare("SELECT revision_id FROM revision_scan")
            .map_err(sql)?;
        for id in stmt.query_map([], |r| r.get(0)).map_err(sql)? {
            indexed.entry(id.map_err(sql)?).or_default();
        }
    }
    Ok((projection, indexed))
}

struct Match {
    range: Range<usize>,
    group: usize,
    visible_range: usize,
}

fn compact_span(matches: &mut [Match], group_count: usize) -> (&Match, Range<usize>) {
    // For each possible left edge, track the smallest available right edge in every group.
    matches
        .sort_unstable_by_key(|hit| (std::cmp::Reverse(hit.range.start), hit.range.end, hit.group));
    let mut ends_by_group = BTreeMap::new();
    let mut ends = BTreeSet::new();
    let mut best = None;
    for hit in matches {
        let end = hit.range.end;
        let prior = ends_by_group.entry(hit.group).or_insert(usize::MAX);
        if end < *prior {
            ends.remove(&(*prior, hit.group));
            ends.insert((end, hit.group));
            *prior = end;
        }
        if ends.len() == group_count {
            let cover = hit.range.start..end.max(ends.last().expect("matched groups").0);
            if best
                .as_ref()
                .is_none_or(|(primary, span): &(&Match, Range<usize>)| {
                    (cover.len(), cover.start, end, hit.group)
                        < (span.len(), span.start, primary.range.end, primary.group)
                })
            {
                best = Some((&*hit, cover));
            }
        }
    }
    best.expect("all matched groups have a span")
}

struct RankedHit<'a> {
    revision: &'a Revision,
    raw: &'a str,
    primary: Range<usize>,
    visible: Range<usize>,
    matched: Vec<bool>,
    count: usize,
    retracted: bool,
}

impl RankedHit<'_> {
    fn render(self, terms: &[Term<'_>], context_bytes: usize, ranks: &Ranks) -> Hit {
        let start = self.primary.start;
        let end = self.primary.end;
        let mut window_start = start.saturating_sub(context_bytes).max(self.visible.start);
        let mut window_end = end.saturating_add(context_bytes).min(self.visible.end);
        while !self.raw.is_char_boundary(window_start) {
            window_start += 1;
        }
        while !self.raw.is_char_boundary(window_end) {
            window_end -= 1;
        }
        let mut matched_terms: Vec<String> = Vec::new();
        let mut missing_terms = Vec::new();
        for (term, matched) in terms.iter().zip(self.matched) {
            if matched {
                matched_terms.push(term.label.into());
            } else {
                missing_terms.push(term.label.into());
            }
        }
        let coverage_ratio = self.count as f64 / terms.len() as f64;
        let score_breakdown = ScoreBreakdown {
            rrf_score: ranks.score(),
            bm25_score: None,
            lexical_coverage: None,
            route_taken: None,
            lexical_rank: ranks.lexical,
            vector_rank: ranks.vector.map(|(rank, _)| rank),
            vector_cosine: ranks.vector.map(|(_, cosine)| cosine),
            matched_terms: matched_terms.clone(),
            missing_terms: missing_terms.clone(),
            coverage_ratio,
        };
        Hit {
            revision_id: self.revision.revision_id.clone(),
            blob_sha256: self.revision.blob_sha256.clone(),
            start_byte: start,
            end_byte: end,
            excerpt: self.raw[start..end].into(),
            window_start_byte: window_start,
            window_end_byte: window_end,
            window_excerpt: self.raw[window_start..window_end].into(),
            matched_terms,
            missing_terms,
            coverage_ratio,
            retracted: self.retracted,
            score_breakdown,
        }
    }
}

struct ScopedSpan {
    range: Range<usize>,
    visible: bool,
    retracted: bool,
}

fn scoped_spans(visibility: &Visibility<'_>, revision: &Revision) -> Vec<ScopedSpan> {
    let mut excluded = visibility
        .anchors_in_revision(&revision.revision_id)
        .iter()
        .filter_map(|anchor| {
            let (visible, retracted) = visibility.anchor_visibility(anchor);
            (!visible || retracted).then_some(ScopedSpan {
                range: anchor.start_byte..anchor.end_byte,
                visible,
                retracted,
            })
        })
        .collect::<Vec<_>>();
    excluded.sort_by_key(|span| (span.range.start, span.range.end));
    excluded
}

fn visible_ranges<'a>(
    excluded: impl IntoIterator<Item = &'a Range<usize>>,
    length: usize,
) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut cursor = 0;
    for range in excluded {
        if cursor < range.start {
            ranges.push(cursor..range.start);
        }
        cursor = cursor.max(range.end);
    }
    if cursor < length {
        ranges.push(cursor..length);
    }
    ranges
}

#[derive(Debug, Serialize)]
pub struct EvidenceResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occurrence_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_quote_sha256: Option<String>,
    #[serde(flatten)]
    pub view: View,
    pub revision_id: String,
    pub blob_sha256: String,
    pub anchor: Option<Anchor>,
    pub excerpt: String,
    pub excerpt_start_byte: usize,
    pub excerpt_end_byte: usize,
    pub truncated: bool,
    pub retracted: bool,
}

pub fn evidence(
    snapshot: &dyn Snapshot,
    anchor_id: Option<&str>,
    revision_id: Option<&str>,
) -> Result<EvidenceResult> {
    evidence_range(snapshot, anchor_id, revision_id, None)
}
pub fn evidence_range(
    snapshot: &dyn Snapshot,
    anchor_id: Option<&str>,
    revision_id: Option<&str>,
    range: Option<Range<usize>>,
) -> Result<EvidenceResult> {
    evidence_reader(snapshot, anchor_id, revision_id, range)
}

pub fn evidence_reader(
    reader: &(impl SearchRead + ?Sized),
    anchor_id: Option<&str>,
    revision_id: Option<&str>,
    range: Option<Range<usize>>,
) -> Result<EvidenceResult> {
    require(
        range.is_none() || revision_id.is_some(),
        "explicit range requires a revision ID",
    )?;
    require(
        anchor_id.is_some() ^ revision_id.is_some(),
        "supply exactly one anchor ID or revision ID",
    )?;
    let view = reader.watermark();
    let metadata = reader.scoped(ReadScope::Evidence {
        anchor: anchor_id,
        revision: revision_id,
    })?;
    let ledger = &*metadata;
    let visibility = Visibility::new(ledger, view.valid_at_utc_us, view.known_seq);
    let anchor = anchor_id
        .map(|id| {
            ledger
                .anchors
                .get(id)
                .filter(|r| r.seq <= view.known_seq)
                .map(|r| &r.value)
                .ok_or_else(|| error("NOT_FOUND", "anchor"))
        })
        .transpose()?;
    let id = anchor
        .map(|a| a.revision_id.as_str())
        .or(revision_id)
        .expect("validated evidence lookup");
    let revision = &ledger
        .revisions
        .get(id)
        .filter(|r| r.seq <= view.known_seq)
        .ok_or_else(|| error("NOT_FOUND", "revision"))?
        .value;
    if let Some(forget) = reader.forgotten(Some(id), None, Some(&revision.blob_sha256))? {
        return Err(error("FORGOTTEN", forget));
    }
    require(is_text(&revision.media_type), "revision is not text")?;
    let bytes = reader.blob(&revision.blob_sha256)?;
    if let Some(a) = anchor {
        verify_anchor(&bytes, a)?;
    }
    let raw = std::str::from_utf8(&bytes).map_err(|e| error("INVALID_TEXT", e))?;
    let (start, end) = if let Some(range) = range {
        revision_span(raw.as_bytes(), range.start, range.end)?;
        (range.start, range.end)
    } else {
        anchor.map_or((0, raw.len()), |a| (a.start_byte, a.end_byte))
    };
    let mut excerpt_end = end.min(start.saturating_add(EXCERPT_LIMIT));
    while !raw.is_char_boundary(excerpt_end) {
        excerpt_end -= 1;
    }
    let retracted = visibility.revision_retracted(id)
        || anchor.map_or_else(
            || {
                scoped_spans(&visibility, revision)
                    .iter()
                    .any(|span| span.retracted && span.range.start < end && start < span.range.end)
            },
            |a| visibility.anchor_visibility(a).1,
        );
    Ok(EvidenceResult {
        occurrence_id: None,
        unit_quote_sha256: None,
        view: view.clone(),
        revision_id: id.into(),
        blob_sha256: revision.blob_sha256.clone(),
        anchor: anchor.cloned(),
        excerpt: raw[start..excerpt_end].into(),
        excerpt_start_byte: start,
        excerpt_end_byte: excerpt_end,
        truncated: excerpt_end < end,
        retracted,
    })
}

/// Add surrounding lines without changing the coordinates or quote of the verified excerpt.
pub fn evidence_context(
    reader: &(impl SearchRead + ?Sized),
    evidence: &EvidenceResult,
    context_bytes: usize,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let id = &evidence.revision_id;
    let ledger = reader.scoped(ReadScope::EvidenceContext(id))?;
    let revision = &ledger
        .revisions
        .get(id)
        .ok_or_else(|| error("NOT_FOUND", "revision"))?
        .value;
    let bytes = reader.blob_for_revision(id)?;
    let raw = std::str::from_utf8(&bytes).map_err(|e| error("INVALID_TEXT", e))?;
    let start = evidence.excerpt_start_byte;
    let end = evidence.excerpt_end_byte;
    require(
        reader.watermark() == &evidence.view
            && raw.get(start..end) == Some(evidence.excerpt.as_str()),
        "evidence context requires a verified excerpt at the same watermark",
    )?;
    let size = context_bytes.min(EXCERPT_LIMIT);
    let mut before = start;
    let mut after = end;
    let view = &evidence.view;
    let visibility = Visibility::new(&ledger, view.valid_at_utc_us, view.known_seq);
    let spans = scoped_spans(&visibility, revision);
    if size > 0 && !evidence.retracted {
        before = raw.ceil_char_boundary(start.saturating_sub(size));
        after = raw.floor_char_boundary(end.saturating_add(size).min(raw.len()));
        if before > 0
            && raw.as_bytes()[before - 1] != b'\n'
            && let Some(index) = raw[before..start].find('\n')
        {
            before += index + 1;
        }
        if after < raw.len()
            && raw.as_bytes()[after] != b'\n'
            && let Some(index) = raw[end..after].rfind('\n')
        {
            after = end + index;
        }
    }
    let clip = |before: &mut usize, after: &mut usize, lo: usize, hi: usize| {
        if hi > *before && lo < start {
            *before = (*before).max(hi.min(start));
        }
        if lo < *after && hi > end {
            *after = (*after).min(lo.max(end));
        }
    };
    for span in &spans {
        clip(&mut before, &mut after, span.range.start, span.range.end);
    }
    let mut topics = std::collections::BTreeSet::new();
    let mut source_kind = None;
    for row in ledger.record_occurrences.values() {
        let record = &row.value;
        if record.start_byte >= after || record.end_byte <= before {
            continue;
        }
        let visible = record
            .observed_utc_us
            .is_none_or(|time| time <= view.valid_at_utc_us)
            && !records::visibility(record, evidence.retracted, &spans).0
            && reader
                .forgotten(
                    Some(id),
                    Some(&record.occurrence_id),
                    Some(&record.quote_sha256),
                )?
                .is_none();
        if !visible {
            clip(&mut before, &mut after, record.start_byte, record.end_byte);
        } else if record.start_byte < end && start < record.end_byte {
            topics.extend(&record.topics);
            source_kind.get_or_insert(&record.source_kind);
        }
    }
    let mut value = json!(evidence);
    value["context_before"] = json!(&raw[before..start]);
    value["context_match"] = json!(&evidence.excerpt);
    value["context_after"] = json!(&raw[end..after]);
    value["source_label"] = json!(
        source_kind
            .map(String::as_str)
            .or_else(|| {
                ledger
                    .sources
                    .get(&revision.source_id)
                    .map(|row| row.value.namespace.as_str())
            })
            .unwrap_or(&revision.media_type)
    );
    value["topic_keys"] = json!(topics);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_revoked_spans_never_bridge_visible_text() {
        assert_eq!(visible_ranges(&[1..4, 2..8, 8..10], 11), [0..1, 10..11]);
        assert!(visible_ranges(std::iter::once(&(0..11)), 11).is_empty());
    }

    #[test]
    fn grouping_preserves_raw_offsets_and_leaves_non_grouping_commas() {
        let raw = "星1,234,567 9,1234 7,80 ABC";
        let normalized = Normalized::new(raw);
        assert_eq!(normalized.text, "星1234567 9,1234 7,80 abc");
        for (needle, expected) in [
            ("1234567", "1,234,567"),
            ("234", "234"),
            ("4567", "4,567"),
            ("abc", "ABC"),
        ] {
            let start = normalized.text.find(needle).unwrap();
            assert_eq!(
                &raw[normalized.raw_range(start, start + needle.len())],
                expected
            );
        }
    }

    #[test]
    fn compact_span_uses_later_occurrences_and_compares_alias_extents() {
        let mut matches = [
            Match {
                range: 0..8,
                group: 0,
                visible_range: 0,
            },
            Match {
                range: 20..25,
                group: 1,
                visible_range: 0,
            },
            Match {
                range: 22..35,
                group: 0,
                visible_range: 0,
            },
            Match {
                range: 23..26,
                group: 0,
                visible_range: 0,
            },
            Match {
                range: 24..30,
                group: 1,
                visible_range: 0,
            },
        ];
        let (primary, extent) = compact_span(&mut matches, 2);
        assert_eq!(primary.range, 20..25);
        assert_eq!(extent, 20..26);
    }
}
