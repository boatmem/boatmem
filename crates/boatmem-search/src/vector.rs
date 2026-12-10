use crate::{EmbeddingClient, IndexHeader, sql, visible_ranges};
use boatmem_protocol::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::ops::Range;

const VECTOR_SCHEMA: u32 = 4;
const CHUNK_BYTES: usize = 900;
const OVERLAP_BYTES: usize = 150;
pub(super) const MIN_COSINE: f64 = 0.20;

const SCHEMA: &str = "
CREATE TABLE projection_vector_meta (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), store_id TEXT NOT NULL,
    index_schema INTEGER NOT NULL, embedding_model TEXT NOT NULL, dimension INTEGER NOT NULL,
    chunk_bytes INTEGER NOT NULL, chunk_overlap_bytes INTEGER NOT NULL,
    built_through_seq INTEGER NOT NULL, prefix_root TEXT NOT NULL, profile_hash TEXT NOT NULL, generation TEXT NOT NULL
);
CREATE TABLE chunk_embeddings (
    profile_hash TEXT NOT NULL,text_sha256 TEXT NOT NULL,
    vec_blob BLOB NOT NULL, PRIMARY KEY (profile_hash,text_sha256)
) WITHOUT ROWID;
CREATE INDEX chunk_embeddings_by_digest ON chunk_embeddings(text_sha256);
CREATE TABLE unit_chunks(doc_id INTEGER,start_byte INTEGER,end_byte INTEGER,text_sha256 TEXT,PRIMARY KEY(doc_id,start_byte)) WITHOUT ROWID;
CREATE INDEX unit_chunks_by_digest ON unit_chunks(text_sha256);
CREATE TABLE memory_chunks(doc_id INTEGER NOT NULL, from_seq INTEGER NOT NULL, until_seq INTEGER, start_byte INTEGER NOT NULL, text_sha256 TEXT NOT NULL, matter_key TEXT, PRIMARY KEY(doc_id,from_seq,start_byte)) WITHOUT ROWID;
CREATE INDEX memory_chunks_by_digest ON memory_chunks(text_sha256);
CREATE VIEW vector_chunks AS SELECT o.revision_id,o.start_byte+c.start_byte AS start_byte,o.start_byte+c.end_byte AS end_byte,c.text_sha256,e.vec_blob AS norm_f32_le FROM occurrences o JOIN unit_chunks c USING(doc_id) JOIN chunk_embeddings e USING(text_sha256);";

struct Header {
    profile: String,
    store_id: String,
    schema: u32,
    model: String,
    dimension: usize,
    chunk_bytes: usize,
    overlap_bytes: usize,
    seq: u64,
    root: String,
}

impl Header {
    fn read(conn: &Connection) -> Result<Option<Self>> {
        let exists = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='projection_vector_meta')",
            [], |row| row.get::<_, bool>(0),
        ).map_err(sql)?;
        if !exists {
            return Ok(None);
        }
        conn.query_row(
            "SELECT store_id,index_schema,embedding_model,dimension,chunk_bytes,chunk_overlap_bytes,built_through_seq,prefix_root,profile_hash FROM projection_vector_meta WHERE singleton=1",
            [], |row| Ok(Self {
                store_id: row.get(0)?, schema: row.get(1)?, model: row.get(2)?, dimension: row.get(3)?,
                chunk_bytes: row.get(4)?, overlap_bytes: row.get(5)?, seq: row.get(6)?, root: row.get(7)?,profile:row.get(8)?,
            }),
        ).optional().map_err(sql)
    }

    fn matches(&self, lexical: &IndexHeader, model: &str) -> bool {
        self.store_id == lexical.store_id
            && self.schema == VECTOR_SCHEMA
            && self.model == model
            && self.dimension > 0
            && self.chunk_bytes == CHUNK_BYTES
            && self.overlap_bytes == OVERLAP_BYTES
            && self.seq == lexical.built_through_seq
            && self.root == lexical.prefix_root
    }
}

fn chunks(raw: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    std::iter::from_fn(move || {
        if start == raw.len() {
            return None;
        }
        let mut end = raw.floor_char_boundary(start.saturating_add(CHUNK_BYTES).min(raw.len()));
        if end < raw.len() {
            let midpoint = raw.ceil_char_boundary(start + (end - start) / 2);
            let tail = &raw[midpoint..end];
            let line_end = tail
                .rfind("\r\n\r\n")
                .map(|i| i + 4)
                .or_else(|| tail.rfind("\n\n").map(|i| i + 2))
                .or_else(|| tail.rfind('\n').map(|i| i + 1))
                .or_else(|| {
                    tail.char_indices()
                        .rev()
                        .find(|(_, ch)| matches!(ch, '。' | '？' | '！' | '!' | '?'))
                        .map(|(i, ch)| i + ch.len_utf8())
                });
            if let Some(boundary) = line_end {
                end = midpoint + boundary;
            }
        }
        let range = start..end;
        start = if end == raw.len() {
            end
        } else {
            raw.ceil_char_boundary(end - OVERLAP_BYTES)
        };
        Some(range)
    })
}

pub(super) fn compatible(
    conn: &Connection,
    head: &IndexHeader,
    client: &EmbeddingClient,
) -> Result<bool> {
    Ok(Header::read(conn)?.is_some_and(|m| {
        m.matches(head, client.model())
            && client.dimension().is_none_or(|d| d == m.dimension)
            && client.profile(m.dimension).is_ok_and(|p| p == m.profile)
    }))
}

pub(super) fn exists(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='unit_chunks')",
        [],
        |r| r.get(0),
    )
    .map_err(sql)
}

fn has_memory_chunks(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='memory_chunks')",
        [],
        |r| r.get(0),
    )
    .map_err(sql)
}

fn has_orphan_chunks(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_temp_schema WHERE name='orphan_chunks')",
        [],
        |r| r.get(0),
    )
    .map_err(sql)
}

pub(super) fn begin_pruning(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS orphan_chunks(text_sha256 TEXT PRIMARY KEY) WITHOUT ROWID;",
    )
    .map_err(sql)
}

pub(super) fn purge_doc(conn: &Connection, doc: i64) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO orphan_chunks SELECT text_sha256 FROM unit_chunks WHERE doc_id=?",
        [doc],
    )
    .map_err(sql)?;
    conn.execute("DELETE FROM unit_chunks WHERE doc_id=?", [doc])
        .map_err(sql)?;
    Ok(())
}

pub(super) fn purge_memory_doc(conn: &Connection, doc: i64) -> Result<()> {
    if !has_memory_chunks(conn)? {
        return Ok(());
    }
    if has_orphan_chunks(conn)? {
        conn.execute(
            "INSERT OR IGNORE INTO orphan_chunks SELECT text_sha256 FROM memory_chunks WHERE doc_id=?",
            [doc],
        )
        .map_err(sql)?;
    }
    conn.execute("DELETE FROM memory_chunks WHERE doc_id=?", [doc])
        .map_err(sql)?;
    Ok(())
}

pub(super) fn finish_pruning(conn: &Connection) -> Result<()> {
    if has_memory_chunks(conn)? {
        conn.execute(
            "DELETE FROM chunk_embeddings WHERE text_sha256 IN (SELECT text_sha256 FROM orphan_chunks o \
             WHERE NOT EXISTS (SELECT 1 FROM unit_chunks u WHERE u.text_sha256=o.text_sha256) \
             AND NOT EXISTS (SELECT 1 FROM memory_chunks m WHERE m.text_sha256=o.text_sha256))",
            [],
        )
        .map_err(sql)?;
    } else {
        conn.execute(
            "DELETE FROM chunk_embeddings WHERE text_sha256 IN (SELECT text_sha256 FROM orphan_chunks o \
             WHERE NOT EXISTS (SELECT 1 FROM unit_chunks u WHERE u.text_sha256=o.text_sha256))",
            [],
        )
        .map_err(sql)?;
    }
    Ok(())
}

fn memory_embed_text(doc: &MemorySearchDocument) -> String {
    let mut parts = Vec::new();
    let title = doc.item.title.trim();
    if !title.is_empty() {
        parts.push(title);
    }
    if let Some(body) = doc
        .item
        .body_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(body);
    }
    if let Some(matter) = doc
        .matter_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(matter);
    }
    for cond in &doc.conditions {
        let cond = cond.trim();
        if !cond.is_empty() {
            parts.push(cond);
        }
    }
    parts.join("\n")
}

// Everything that may need network I/O is prepared against the pinned ledger snapshot.
// The caller holds the projection writer's file lock, but no SQLite write transaction.
type UnitChunks = Vec<(Range<usize>, String)>;
pub(super) struct Prepared {
    dimension: Option<usize>,
    units: BTreeMap<(String, String), UnitChunks>,
    memories: BTreeMap<String, Vec<MemoryChunk>>,
    blobs: BTreeMap<String, Vec<u8>>,
}
struct MemoryChunk {
    from: u64,
    until: Option<u64>,
    start: usize,
    digest: String,
    matter: Option<String>,
}
struct Batch<'a> {
    client: &'a EmbeddingClient,
    prior: Option<(&'a Connection, String)>,
    incremental: bool,
    seen: std::collections::HashSet<String>,
    missing: BTreeMap<String, String>,
}
impl Batch<'_> {
    fn add(
        &mut self,
        plan: &mut Prepared,
        reader: &(impl SearchRead + ?Sized),
        text: &str,
    ) -> Result<String> {
        let digest = sha256(text.as_bytes());
        if !self.seen.insert(digest.clone()) {
            return Ok(digest);
        }
        if let Some((conn, profile)) = &self.prior {
            if self.incremental {
                let exists: bool = conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM chunk_embeddings WHERE profile_hash=? AND text_sha256=?)").map_err(sql)?.query_row(params![profile,digest],|r|r.get(0)).map_err(sql)?;
                if exists {
                    return Ok(digest);
                }
            } else if let Some(blob) = conn
                .prepare_cached(
                    "SELECT vec_blob FROM chunk_embeddings WHERE profile_hash=? AND text_sha256=?",
                )
                .map_err(sql)?
                .query_row(params![profile, digest], |r| r.get::<_, Vec<u8>>(0))
                .optional()
                .map_err(sql)?
            {
                validate_norm(&blob, plan.dimension.expect("validated header"))?;
                plan.blobs.insert(digest.clone(), blob);
                return Ok(digest);
            }
        }
        self.missing.insert(digest.clone(), text.to_owned());
        if self.missing.len() >= self.client.batch_size() {
            self.flush(plan, reader)?;
        }
        Ok(digest)
    }
    fn flush(&mut self, plan: &mut Prepared, reader: &(impl SearchRead + ?Sized)) -> Result<()> {
        if self.missing.is_empty() {
            return Ok(());
        }
        let _guard = reader.lock_outbound_disclosure()?;
        let input = self
            .missing
            .values()
            .map(String::as_str)
            .collect::<Vec<_>>();
        let vectors = self.client.embed(&input, plan.dimension)?;
        for ((digest, _), v) in std::mem::take(&mut self.missing).into_iter().zip(vectors) {
            plan.dimension = Some(v.len());
            plan.blobs
                .insert(digest, v.into_iter().flat_map(f32::to_le_bytes).collect());
        }
        Ok(())
    }
}

pub(super) fn prepare(
    reader: &(impl SearchRead + ?Sized),
    previous: Option<(&Connection, &IndexHeader)>,
    client: &EmbeddingClient,
    after: Option<u64>,
) -> Result<Prepared> {
    let prior = if let Some((old, h)) = previous
        && h.store_id == reader.watermark().store_id
        && reader
            .root_at(h.built_through_seq)
            .is_ok_and(|r| r == h.prefix_root)
    {
        Header::read(old)?
            .filter(|m| {
                (2..=VECTOR_SCHEMA).contains(&m.schema)
                    && m.store_id == h.store_id
                    && m.model == client.model()
                    && reader.root_at(m.seq).is_ok_and(|r| r == m.root)
                    && client.dimension().is_none_or(|d| d == m.dimension)
                    && client.profile(m.dimension).is_ok_and(|p| p == m.profile)
            })
            .map(|m| (old, m))
    } else {
        None
    };
    let mut plan = Prepared {
        dimension: prior
            .as_ref()
            .map(|(_, m)| m.dimension)
            .or(client.dimension()),
        units: Default::default(),
        memories: Default::default(),
        blobs: Default::default(),
    };
    let mut batch = Batch {
        client,
        prior: prior.map(|(old, m)| (old, m.profile)),
        incremental: after.is_some(),
        seen: Default::default(),
        missing: Default::default(),
    };
    crate::projection::visit_units(
        reader,
        after,
        |_, _, _| Ok(()),
        |o, _, body, _| {
            let key = (o.record_id.clone(), o.quote_sha256.clone());
            if !plan.units.contains_key(&key) {
                let mut parts = Vec::new();
                for range in chunks(body) {
                    let digest = batch.add(&mut plan, reader, &body[range.clone()])?;
                    parts.push((range, digest));
                }
                plan.units.insert(key, parts);
            }
            Ok(())
        },
    )?;
    let erased = reader
        .purged_documents(0)?
        .into_iter()
        .filter(|x| x.kind == "memory_item")
        .map(|x| x.id)
        .collect::<std::collections::HashSet<_>>();
    let mut cursor = None;
    loop {
        let rows = reader.memory_documents(DocumentPage {
            after_seq: after,
            after_id: cursor.as_deref(),
            limit: crate::documents::PAGE_SIZE,
        })?;
        let done = rows.len() < crate::documents::PAGE_SIZE;
        for row in rows {
            let id = &row.value.item.item_id;
            cursor = Some(id.clone());
            if erased.contains(id) {
                continue;
            }
            let versions = reader.memory_content_versions(&row)?;
            let mut parts = Vec::new();
            for (i, (from, doc)) in versions.iter().enumerate() {
                let text = memory_embed_text(doc);
                for range in chunks(&text) {
                    parts.push(MemoryChunk {
                        from: *from,
                        until: versions.get(i + 1).map(|(s, _)| *s),
                        start: range.start,
                        digest: batch.add(&mut plan, reader, &text[range])?,
                        matter: doc.matter_key.clone(),
                    });
                }
            }
            plan.memories.insert(id.clone(), parts);
        }
        if done {
            break;
        }
    }
    batch.flush(&mut plan, reader)?;
    Ok(plan)
}
impl Prepared {
    pub(super) fn write(
        self,
        conn: &Connection,
        head: &IndexHeader,
        client: &EmbeddingClient,
        incremental: bool,
    ) -> Result<()> {
        if !incremental {
            conn.execute_batch(SCHEMA).map_err(sql)?;
        }
        for ((record, digest), chunks) in self.units {
            let doc: i64 = conn
                .prepare_cached("SELECT doc_id FROM units WHERE record_id=? AND quote_sha256=?")
                .map_err(sql)?
                .query_row(params![record, digest], |r| r.get(0))
                .map_err(sql)?;
            for (range, digest) in chunks {
                conn.prepare_cached("INSERT OR IGNORE INTO unit_chunks VALUES(?,?,?,?)")
                    .map_err(sql)?
                    .execute(params![doc, range.start, range.end, digest])
                    .map_err(sql)?;
            }
        }
        for (id, chunks) in self.memories {
            let doc: i64 = conn
                .prepare_cached("SELECT doc_id FROM memory_docs WHERE item_id=?")
                .map_err(sql)?
                .query_row([id], |r| r.get(0))
                .map_err(sql)?;
            if incremental {
                purge_memory_doc(conn, doc)?;
            }
            for c in chunks {
                conn.prepare_cached("INSERT INTO memory_chunks VALUES(?,?,?,?,?,?)")
                    .map_err(sql)?
                    .execute(params![doc, c.from, c.until, c.start, c.digest, c.matter])
                    .map_err(sql)?;
            }
        }
        if let Some(dim) = self.dimension {
            let profile = client.profile(dim)?;
            for (digest, blob) in self.blobs {
                conn.prepare_cached("INSERT INTO chunk_embeddings VALUES(?,?,?)")
                    .map_err(sql)?
                    .execute(params![profile, digest, blob])
                    .map_err(sql)?;
            }
            conn.execute(
                "INSERT OR REPLACE INTO projection_vector_meta VALUES(1,?,?,?,?,?,?,?,?,?,?)",
                params![
                    head.store_id,
                    VECTOR_SCHEMA,
                    client.model(),
                    dim,
                    CHUNK_BYTES,
                    OVERLAP_BYTES,
                    head.built_through_seq,
                    head.prefix_root,
                    profile,
                    uuid::Uuid::new_v4().to_string()
                ],
            )
            .map_err(sql)?;
        }
        Ok(())
    }
}
pub(super) struct ChunkScore {
    pub start: usize,
    pub end: usize,
    pub digest: String,
    pub cosine: f64,
}
pub(super) fn scores(
    conn: &Connection,
    head: &IndexHeader,
    client: &EmbeddingClient,
    query: &str,
    topic: Option<&str>,
    known_seq: u64,
) -> Result<BTreeMap<i64, ChunkScore>> {
    let meta = Header::read(conn)?
        .ok_or_else(|| error("VECTOR_MISSING", "rebuild with embeddings enabled"))?;
    if !meta.matches(head, client.model())
        || client.dimension().is_some_and(|d| d != meta.dimension)
        || client.profile(meta.dimension)? != meta.profile
    {
        return Err(error("VECTOR_MISMATCH", "vector profile differs"));
    }
    let vectors = client.embed(&[query], Some(meta.dimension))?;
    let matrix =
        crate::vector_scan::Matrix::get(conn, &head.store_id, &meta.profile, meta.dimension)?;
    let dots = matrix.scan(&vectors[0]);
    let mut best = BTreeMap::<i64, ChunkScore>::new();
    for record in matrix
        .records
        .iter()
        .filter(|r| r.eligible(known_seq, topic))
    {
        if best.contains_key(&record.doc) {
            continue;
        }
        if let Some(chunks) = matrix.units.get(&record.doc)
            && let Some(c) = chunks
                .iter()
                .reduce(|a, b| if dots[b.row] > dots[a.row] { b } else { a })
        {
            best.insert(
                record.doc,
                ChunkScore {
                    start: c.start,
                    end: c.end,
                    digest: c.digest.clone(),
                    cosine: f64::from(dots[c.row]),
                },
            );
        }
    }
    Ok(best)
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MemoryChannel {
    Facts,
    All,
    Both,
}

use super::vector_scan::Scores;
#[derive(Default)]
pub struct MemoryScores {
    pub(super) facts: Option<Scores>,
    pub all: Option<Scores>,
    pub(super) records: Scores,
    pub status: String,
}

pub(super) fn rank_memories(
    projection: &crate::Projection,
    view: &View,
    query: crate::Query<'_>,
    literal: bool,
    filters: crate::FactFilters<'_>,
    client: Option<&EmbeddingClient>,
    channel: MemoryChannel,
) -> MemoryScores {
    use crate::Route;
    let status = match (client, query.route.unwrap_or(Route::Auto)) {
        (None, _) | (_, Route::Lexical) => "disabled",
        (_, Route::Auto) if literal => "skipped:literal",
        (_, Route::Auto) if query.require_all_terms => "skipped:require_all_terms",
        (Some(client), _) => {
            if let Some((conn, head)) = projection {
                return match memory_scores(conn, head, client, query.query, view, filters, channel)
                {
                    Ok(scores) => scores,
                    Err(e) => MemoryScores {
                        status: format!("degraded:{}", e.code.to_ascii_lowercase()),
                        ..Default::default()
                    },
                };
            }
            "degraded:vector_missing"
        }
    };
    MemoryScores {
        status: status.to_owned(),
        ..Default::default()
    }
}

fn memory_scores(
    conn: &Connection,
    head: &IndexHeader,
    client: &EmbeddingClient,
    query: &str,
    view: &View,
    filters: crate::FactFilters<'_>,
    channel: MemoryChannel,
) -> Result<MemoryScores> {
    if !has_memory_chunks(conn)? {
        return Err(error(
            "VECTOR_MISSING",
            "rebuild with memory embeddings enabled",
        ));
    }
    let meta = Header::read(conn)?
        .ok_or_else(|| error("VECTOR_MISSING", "rebuild with embeddings enabled"))?;
    if !meta.matches(head, client.model())
        || client.dimension().is_some_and(|d| d != meta.dimension)
        || client.profile(meta.dimension)? != meta.profile
    {
        return Err(error("VECTOR_MISMATCH", "vector profile differs"));
    }
    let vectors = client.embed(&[query], Some(meta.dimension))?;
    let matrix =
        crate::vector_scan::Matrix::get(conn, &head.store_id, &meta.profile, meta.dimension)?;
    let dots = matrix.scan(&vectors[0]);
    let mut facts = (channel != MemoryChannel::All).then(Scores::default);
    let mut all = (channel != MemoryChannel::Facts).then(Scores::default);
    for m in &matrix.memories {
        if (channel == MemoryChannel::Facts && !m.fact)
            || filters.scope.is_some_and(|scope| m.scope != scope)
            || m.valid_from.is_some_and(|t| t > view.valid_at_utc_us)
            || [m.valid_to, m.expires]
                .into_iter()
                .flatten()
                .any(|t| t <= view.valid_at_utc_us)
        {
            continue;
        }
        let cosine = m
            .chunks
            .iter()
            .filter(|c| {
                c.from <= view.known_seq
                    && c.until.is_none_or(|s| s > view.known_seq)
                    && filters
                        .topic
                        .is_none_or(|t| m.subject == t || c.matter.as_deref() == Some(t))
            })
            .map(|c| dots[c.row])
            .reduce(f32::max);
        if let Some(score) = cosine.map(f64::from).filter(|v| *v >= MIN_COSINE) {
            if let Some(rows) = &mut facts
                && m.fact
            {
                rows.push((m.id.clone(), score));
            }
            if let Some(rows) = &mut all {
                rows.push((m.id.clone(), score));
            }
        }
    }
    let mut records = Scores::default();
    if facts.is_some() {
        for r in matrix
            .records
            .iter()
            .filter(|r| !r.local && r.eligible(view.known_seq, filters.topic))
        {
            if let Some(cosine) = matrix
                .units
                .get(&r.doc)
                .and_then(|cs| cs.iter().map(|c| dots[c.row]).reduce(f32::max))
                .map(f64::from)
                .filter(|v| *v >= MIN_COSINE)
            {
                records.push((r.id.clone(), cosine));
            }
        }
    }
    Ok(MemoryScores {
        facts,
        all,
        records,
        status: "ready".into(),
    })
}

fn decode(blob: &[u8], dimension: usize) -> Result<impl Iterator<Item = f32> + Clone + '_> {
    let (values, remainder) = blob.as_chunks::<4>();
    if !remainder.is_empty() || values.len() != dimension {
        return Err(error(
            "VECTOR_DIMENSION",
            "stored vector dimension mismatch",
        ));
    }
    Ok(values.iter().copied().map(f32::from_le_bytes))
}

pub(super) fn validate_norm(blob: &[u8], dimension: usize) -> Result<()> {
    let values = decode(blob, dimension)?;
    let squared_norm = values
        .clone()
        .map(|value| f64::from(value).powi(2))
        .sum::<f64>();
    if !squared_norm.is_finite() || (squared_norm - 1.0).abs() > 1e-5 {
        return Err(error(
            "VECTOR_NORM",
            "stored vector is not a finite unit vector",
        ));
    }
    Ok(())
}

pub(super) fn revision_hits(
    conn: &Connection,
    head: &IndexHeader,
    client: &EmbeddingClient,
    reader: &(impl SearchRead + ?Sized),
    query: super::Query<'_>,
    terms: &[super::Term<'_>],
) -> Result<Vec<(super::Hit, f64)>> {
    let view = reader.watermark();
    let all = reader.scoped(ReadScope::Projection { after: None })?;
    let ids = all.revisions.keys().cloned().collect();
    let metadata = reader.scoped(ReadScope::Search {
        revisions: &ids,
        after: head.built_through_seq,
        scan: false,
        record_ids: &Default::default(),
        rescan: &Default::default(),
    })?;
    let ledger = &*metadata;
    let visibility = Visibility::new(ledger, view.valid_at_utc_us, view.known_seq);
    let meta = Header::read(conn)?
        .ok_or_else(|| error("VECTOR_MISSING", "rebuild with embeddings enabled"))?;
    if !meta.matches(head, client.model())
        || client.dimension().is_some_and(|d| d != meta.dimension)
    {
        return Err(error(
            "VECTOR_MISMATCH",
            "vector projection identity differs",
        ));
    }
    if client.profile(meta.dimension)? != meta.profile {
        return Err(error("VECTOR_MISMATCH", "vector profile differs"));
    }
    let vectors = client.embed(&[query.query], Some(meta.dimension))?;
    let matrix =
        crate::vector_scan::Matrix::get(conn, &head.store_id, &meta.profile, meta.dimension)?;
    let dots = matrix.scan(&vectors[0]);
    let mut stmt = conn.prepare("SELECT o.revision_id,o.start_byte+c.start_byte,o.start_byte+c.end_byte,c.text_sha256 FROM occurrences o JOIN unit_chunks c USING(doc_id) ORDER BY 1,2").map_err(sql)?;
    let mut rows = stmt.query([]).map_err(sql)?;
    let mut best = BTreeMap::<String, (super::Hit, f64)>::new();
    let mut prior_id = String::new();
    let mut source = None;
    while let Some(row) = rows.next().map_err(sql)? {
        let id: &str = row
            .get_ref(0)
            .and_then(|value| value.as_str().map_err(Into::into))
            .map_err(sql)?;
        if id != prior_id {
            prior_id.clear();
            prior_id.push_str(id);
            source = None;
            if let Some(rev) = ledger
                .revisions
                .get(id)
                .filter(|row| row.seq <= view.known_seq.min(meta.seq))
                && !visibility.revision_retracted(id)
                && is_text(&rev.value.media_type)
                && reader
                    .forgotten(Some(id), None, Some(&rev.value.blob_sha256))?
                    .is_none()
            {
                let raw = reader.blob(&rev.value.blob_sha256)?;
                let spans = super::scoped_spans(&visibility, &rev.value);
                let visible = visible_ranges(
                    spans
                        .iter()
                        .filter(|span| !span.visible)
                        .map(|span| &span.range),
                    raw.len(),
                );
                let raw = std::str::from_utf8(&raw)
                    .map_err(|e| error("INVALID_TEXT", e))?
                    .to_owned();
                let envelopes = chunks(&raw)
                    .filter(|range| {
                        let i = visible.partition_point(|part| part.end <= range.start);
                        visible
                            .get(i)
                            .is_some_and(|part| part.start <= range.start && range.end <= part.end)
                    })
                    .collect::<Vec<_>>();
                source = Some((&rev.value, raw, visible, envelopes));
            }
        }
        let Some((revision, raw, visible, envelopes)) = &source else {
            continue;
        };

        let range: Range<usize> = row.get(1).map_err(sql)?..row.get(2).map_err(sql)?;
        let digest: String = row.get(3).map_err(sql)?;
        let body = raw
            .get(range.clone())
            .filter(|body| !body.is_empty())
            .ok_or_else(|| error("VECTOR_CHUNK", "invalid canonical chunk range"))?;
        let i = visible.partition_point(|part| part.end <= range.start);
        let Some(part) = visible
            .get(i)
            .filter(|part| part.start <= range.start && range.end <= part.end)
        else {
            continue;
        };
        // The revision API preserves the visibility envelope of its original chunks.
        let i = envelopes.partition_point(|part| part.end < range.end);
        if envelopes
            .get(i)
            .is_none_or(|legacy| legacy.start > range.start)
        {
            continue;
        }
        if sha256(body.as_bytes()) != digest {
            return Err(error("VECTOR_CHUNK", "canonical chunk checksum mismatch"));
        }
        let cosine = f64::from(dots[matrix.row(&digest)?]);
        if best
            .get(&revision.revision_id)
            .is_none_or(|(_, score)| *score < cosine)
        {
            let h = super::RankedHit {
                revision,
                raw,
                primary: range,
                visible: part.clone(),
                matched: vec![false; terms.len()],
                count: 0,
                retracted: false,
            }
            .render(terms, query.context_bytes, &super::Ranks::default());
            best.insert(revision.revision_id.clone(), (h, cosine));
        }
    }
    let mut hits = best.into_values().collect::<Vec<_>>();
    hits.sort_by(|(a, x), (b, y)| y.total_cmp(x).then(a.revision_id.cmp(&b.revision_id)));
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunking_preserves_utf8_offsets_coverage_and_paragraph_breaks() {
        let first = format!("{}\r\n\r\n", "月🙂".repeat(110));
        let raw = format!("{first}{}", "字🙂".repeat(210));
        let ranges: Vec<_> = chunks(&raw).collect();
        assert_eq!(ranges[0], 0..first.len());
        assert_eq!(ranges.last().unwrap().end, raw.len());
        for range in &ranges {
            assert!(range.len() <= CHUNK_BYTES && raw.get(range.clone()).is_some());
        }
        for pair in ranges.windows(2) {
            assert!(pair[1].start > pair[0].start);
            assert!((OVERLAP_BYTES - 3..=OVERLAP_BYTES).contains(&(pair[0].end - pair[1].start)));
        }
        assert!(chunks("").next().is_none());
    }
}
