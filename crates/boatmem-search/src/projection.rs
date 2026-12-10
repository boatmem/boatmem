use super::*;
use rusqlite::OptionalExtension;

pub(super) const UNITIZER: &str = "markdown-lines/1";
pub(super) const ANALYZER: &str = "natural-cjk/5";
// BM25 needs term positions for contentless FTS. A second compact index keeps
// substring matching independent of word boundaries and of BM25 statistics.
const SCHEMA:&str="
CREATE TABLE metadata(store_id TEXT,index_schema INTEGER,tokenizer_fingerprint TEXT,built_through_seq INTEGER,prefix_root TEXT,rows_sha256 TEXT,unitizer_fingerprint TEXT,analyzer_fingerprint TEXT,forget_watermark INTEGER NOT NULL,documents_complete INTEGER NOT NULL);
CREATE TABLE units(doc_id INTEGER PRIMARY KEY AUTOINCREMENT,record_id TEXT NOT NULL,quote_sha256 TEXT NOT NULL,source_kind TEXT NOT NULL,canonical_revision_id TEXT NOT NULL,canonical_start_byte INTEGER NOT NULL,canonical_end_byte INTEGER NOT NULL,speaker TEXT,stance TEXT,observed_utc_us INTEGER,UNIQUE(record_id,quote_sha256));
CREATE TABLE revision_scan(revision_id TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE occurrences(occurrence_id TEXT PRIMARY KEY,doc_id INTEGER NOT NULL,revision_id TEXT NOT NULL,start_byte INTEGER NOT NULL,end_byte INTEGER NOT NULL,seq INTEGER NOT NULL,is_local INTEGER NOT NULL);
CREATE INDEX occurrence_doc ON occurrences(doc_id);
CREATE INDEX occurrence_revision ON occurrences(revision_id);
CREATE TABLE occurrence_topics(topic TEXT NOT NULL, doc_id INTEGER NOT NULL, occurrence_rowid INTEGER NOT NULL, PRIMARY KEY(topic,doc_id,occurrence_rowid)) WITHOUT ROWID;
CREATE INDEX occurrence_topics_by_occurrence ON occurrence_topics(occurrence_rowid);
CREATE VIRTUAL TABLE unit_terms USING fts5(terms,content='',contentless_delete=1,detail=full,columnsize=1,tokenize='ascii');
CREATE VIRTUAL TABLE unit_substrings USING fts5(terms,content='',contentless_delete=1,detail=none,columnsize=1,tokenize='ascii');";

pub(super) fn grams(text: &str) -> BTreeSet<String> {
    text.chars()
        .zip(text.chars().skip(1))
        .map(|(a, b)| format!("b{:x}z{:x}", a as u32, b as u32))
        .collect()
}

pub(super) fn ranked_grams(text: &str) -> impl Iterator<Item = String> + '_ {
    text.chars()
        .zip(text.chars().skip(1))
        .filter(|(a, b)| is_cjk(*a) && is_cjk(*b))
        .map(|(a, b)| format!("b{:x}z{:x}", a as u32, b as u32))
}

fn is_cjk(c: char) -> bool {
    matches!(c,'\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}' | '\u{3040}'..='\u{30ff}' | '\u{ac00}'..='\u{d7af}')
}
pub(super) fn local_units(revision: &str, raw: &str) -> Vec<RecordOccurrence> {
    let mut start = 0;
    let mut units = Vec::new();
    for line in raw.split_inclusive(['\n', '\r', '\u{2028}', '\u{2029}']) {
        let body = line.trim_end_matches(['\n', '\r', '\u{2028}', '\u{2029}']);
        if !body.trim().is_empty() {
            units.push(local_occurrence(revision, start, body));
        }
        start += line.len();
    }
    units
}
fn local_occurrence(revision: &str, start: usize, body: &str) -> RecordOccurrence {
    let end = start + body.len();
    let id = format!("local:{revision}:{start}:{end}");
    RecordOccurrence {
        record_id: id.clone(),
        occurrence_id: id,
        revision_id: revision.into(),
        start_byte: start,
        end_byte: end,
        quote_sha256: sha256(body.as_bytes()),
        source_kind: "revision_local".into(),
        topics: vec![],
        speaker: None,
        stance: None,
        date_precision: None,
        observed_utc_us: None,
    }
}
/// Resolve a disposable local ID against canonical line boundaries at this watermark.
pub(super) fn local_by_id(revision: &str, raw: &str, id: &str) -> Result<RecordOccurrence> {
    let missing = || error("NOT_FOUND", "local occurrence");
    let (prefix, end) = id.rsplit_once(':').ok_or_else(missing)?;
    let (prefix, start) = prefix.rsplit_once(':').ok_or_else(missing)?;
    require(
        prefix.strip_prefix("local:") == Some(revision),
        "local revision mismatch",
    )?;
    let start = start.parse::<usize>().map_err(|_| missing())?;
    let end = end.parse::<usize>().map_err(|_| missing())?;
    let body = raw.get(start..end).ok_or_else(missing)?;
    let breaks = ['\n', '\r', '\u{2028}', '\u{2029}'];
    if (start != 0 && !raw[..start].ends_with(breaks))
        || body.trim().is_empty()
        || body.contains(breaks)
        || !(end == raw.len() || raw[end..].starts_with(breaks))
    {
        return Err(missing());
    }
    let local = local_occurrence(revision, start, body);
    require(local.occurrence_id == id, "noncanonical local ID")?;
    Ok(local)
}
pub(super) fn build(
    reader: &(impl SearchRead + ?Sized),
    path: &Path,
    previous: Option<(&Connection, &IndexHeader)>,
    client: Option<&EmbeddingClient>,
) -> Result<IndexHeader> {
    let head = head(reader.watermark());
    let mut conn = Connection::open(path).map_err(sql)?;
    conn.execute_batch("PRAGMA secure_delete=ON;")
        .map_err(sql)?;
    let prepared = client
        .map(|c| vector::prepare(reader, previous, c, None).map(|p| (p, c)))
        .transpose()?;
    let tx = conn.transaction().map_err(sql)?;
    tx.execute_batch(SCHEMA).map_err(sql)?;
    tx.execute_batch("PRAGMA secure_delete=ON; INSERT INTO unit_terms(unit_terms,rank) VALUES('secure-delete',1); INSERT INTO unit_substrings(unit_substrings,rank) VALUES('secure-delete',1);").map_err(sql)?;
    project(&tx, reader, None)?;
    documents::project(&tx, reader, None)?;
    documents::purge(&tx, reader, 0)?;
    documents::finish(&tx)?;
    let digest = rows_digest(&tx)?;
    tx.execute(
        "INSERT INTO metadata VALUES(?,?,?,?,?,?,?,?,?,?)",
        params![
            head.store_id,
            INDEX_SCHEMA,
            TOKENIZER,
            head.built_through_seq,
            head.prefix_root,
            digest,
            UNITIZER,
            ANALYZER,
            reader.forget_watermark()?,
            reader.projects_documents(),
        ],
    )
    .map_err(sql)?;
    tx.execute_batch("INSERT INTO unit_terms(unit_terms) VALUES('optimize'); INSERT INTO unit_terms(unit_terms) VALUES('integrity-check'); INSERT INTO unit_substrings(unit_substrings) VALUES('optimize'); INSERT INTO unit_substrings(unit_substrings) VALUES('integrity-check');").map_err(sql)?;
    if let Some((plan, client)) = prepared {
        plan.write(&tx, &head, client, false)?;
    }
    {
        let _guard = reader.lock_outbound_disclosure()?;
        tx.commit().map_err(sql)?;
    }
    // Release pages freed by FTS segment merging before publishing the physical file.
    conn.execute_batch("VACUUM").map_err(sql)?;
    require(
        rows_digest(&conn)? == digest,
        "projection checksum mismatch",
    )?;
    Ok(head)
}
// Keep the old record row IDs and vector rows when the v5 prefix can be synced directly.
pub(super) fn upgrade_v5(
    old: &Connection,
    reader: &(impl SearchRead + ?Sized),
    temp: &Path,
) -> Result<()> {
    old.execute(
        "VACUUM INTO CAST(? AS TEXT)",
        [temp.as_os_str().as_encoded_bytes()],
    )
    .map_err(sql)?;
    let mut conn = Connection::open(temp).map_err(sql)?;
    conn.execute_batch("PRAGMA secure_delete=ON").map_err(sql)?;
    let tx = conn.transaction().map_err(sql)?;
    tx.execute_batch(
        "ALTER TABLE metadata ADD COLUMN forget_watermark INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE metadata ADD COLUMN documents_complete INTEGER NOT NULL DEFAULT 0;",
    )
    .map_err(sql)?;
    tx.execute(
        "UPDATE metadata SET index_schema=?,documents_complete=?",
        params![INDEX_SCHEMA, reader.projects_documents()],
    )
    .map_err(sql)?;
    documents::project(&tx, reader, None)?;
    documents::finish(&tx)?;
    tx.commit().map_err(sql)
}

pub(super) fn head(view: &View) -> IndexHeader {
    IndexHeader {
        store_id: view.store_id.clone(),
        index_schema: INDEX_SCHEMA,
        tokenizer_fingerprint: TOKENIZER.into(),
        unitizer_fingerprint: UNITIZER.into(),
        analyzer_fingerprint: ANALYZER.into(),
        built_through_seq: view.known_seq,
        prefix_root: view.snapshot_root.clone(),
    }
}
pub(super) fn project(
    tx: &Connection,
    reader: &(impl SearchRead + ?Sized),
    after: Option<u64>,
) -> Result<()> {
    visit_units(
        reader,
        after,
        |id, explicit, scan| {
            if after.is_some() && explicit {
                purge_revision(tx, id, true)?;
            }
            if scan {
                tx.execute("INSERT OR IGNORE INTO revision_scan VALUES(?)", [id])
                    .map_err(sql)?;
            }
            Ok(())
        },
        |o, seq, body, local| {
            let existing: Option<i64> = tx
                .query_row(
                    "SELECT doc_id FROM units WHERE record_id=? AND quote_sha256=?",
                    params![o.record_id, o.quote_sha256],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql)?;
            let doc = if let Some(doc) = existing {
                doc
            } else {
                tx.execute(
                    "INSERT INTO units VALUES(NULL,?,?,?,?,?,?,?,?,?)",
                    params![
                        o.record_id,
                        o.quote_sha256,
                        o.source_kind,
                        o.revision_id,
                        o.start_byte,
                        o.end_byte,
                        o.speaker,
                        o.stance,
                        o.observed_utc_us
                    ],
                )
                .map_err(sql)?;
                let id = tx.last_insert_rowid();
                let normalized = Normalized::new(body).text;
                let tokens = ranked_grams(&normalized)
                    .chain(words(&normalized))
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut substrings = grams(&normalized);
                if normalized.len() != body.len() {
                    substrings.extend(grams(&body.to_ascii_lowercase()));
                }
                tx.execute(
                    "INSERT INTO unit_terms(rowid,terms) VALUES(?,?)",
                    params![id, tokens],
                )
                .map_err(sql)?;
                tx.execute(
                    "INSERT INTO unit_substrings(rowid,terms) VALUES(?,?)",
                    params![id, substrings.into_iter().collect::<Vec<_>>().join(" ")],
                )
                .map_err(sql)?;
                id
            };
            tx.execute(
                "INSERT INTO occurrences VALUES(?,?,?,?,?,?,?)",
                params![
                    o.occurrence_id,
                    doc,
                    o.revision_id,
                    o.start_byte,
                    o.end_byte,
                    seq,
                    local
                ],
            )
            .map_err(sql)?;
            let occurrence_rowid = tx.last_insert_rowid();
            for topic in &o.topics {
                tx.execute(
                    "INSERT INTO occurrence_topics VALUES(?,?,?)",
                    params![topic, doc, occurrence_rowid],
                )
                .map_err(sql)?;
            }
            Ok(())
        },
    )
}

pub(super) fn visit_units(
    reader: &(impl SearchRead + ?Sized),
    after: Option<u64>,
    mut revision: impl FnMut(&str, bool, bool) -> Result<()>,
    mut unit: impl FnMut(&RecordOccurrence, u64, &str, bool) -> Result<()>,
) -> Result<()> {
    let view = reader.watermark();
    let metadata = reader.scoped(ReadScope::Projection { after })?;
    let ledger = &*metadata;
    let mut by_revision = BTreeMap::<&str, Vec<_>>::new();
    for o in ledger
        .record_occurrences
        .values()
        .filter(|o| o.seq <= view.known_seq)
    {
        by_revision.entry(&o.value.revision_id).or_default().push(o);
    }

    for rev in ledger
        .revisions
        .values()
        .filter(|r| r.seq <= view.known_seq && is_text(&r.value.media_type))
    {
        if reader
            .forgotten(
                Some(&rev.value.revision_id),
                None,
                Some(&rev.value.blob_sha256),
            )?
            .is_some()
        {
            continue;
        }
        let bytes = reader.blob(&rev.value.blob_sha256)?;
        let raw = std::str::from_utf8(&bytes).map_err(|e| error("INVALID_TEXT", e))?;
        let explicit = by_revision.contains_key(rev.value.revision_id.as_str());
        let locals;
        let units: Vec<_> = if let Some(rows) = by_revision.get(rev.value.revision_id.as_str()) {
            rows.iter().map(|o| (&o.value, o.seq)).collect()
        } else {
            locals = local_units(&rev.value.revision_id, raw);
            locals.iter().map(|o| (o, rev.seq)).collect()
        };
        revision(
            &rev.value.revision_id,
            explicit,
            !matches!(units.as_slice(),[(u,_)] if u.start_byte==0 && u.end_byte==raw.len()),
        )?;
        for (o, seq) in units {
            if after.is_some_and(|k| seq <= k) {
                continue;
            }
            if reader
                .forgotten(
                    Some(&o.revision_id),
                    Some(&o.occurrence_id),
                    Some(&o.quote_sha256),
                )?
                .is_some()
            {
                continue;
            }
            let body = raw
                .get(o.start_byte..o.end_byte)
                .ok_or_else(|| error("INVALID_RECORD", "unit range"))?;
            require(
                sha256(body.as_bytes()) == o.quote_sha256,
                "unit checksum mismatch",
            )?;
            unit(o, seq, body, !explicit)?;
        }
    }
    Ok(())
}

pub(super) fn purge_revision(conn: &Connection, revision: &str, local_only: bool) -> Result<()> {
    let filter = if local_only {
        "revision_id=?1 AND is_local=1"
    } else {
        "revision_id=?1"
    };
    let mut stmt = conn
        .prepare_cached(&format!(
            "SELECT DISTINCT doc_id FROM occurrences WHERE {filter}"
        ))
        .map_err(sql)?;
    let docs = stmt
        .query_map([revision], |r| r.get::<_, i64>(0))
        .map_err(sql)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql)?;
    conn.execute(&format!("DELETE FROM occurrence_topics WHERE occurrence_rowid IN (SELECT rowid FROM occurrences WHERE {filter})"),[revision]).map_err(sql)?;
    conn.execute(
        &format!("DELETE FROM occurrences WHERE {filter}"),
        [revision],
    )
    .map_err(sql)?;
    conn.execute("DELETE FROM revision_scan WHERE revision_id=?", [revision])
        .map_err(sql)?;
    let vectors = vector::exists(conn)?;
    for doc in docs {
        let remaining = conn
            .query_row(
                "SELECT revision_id,start_byte,end_byte FROM occurrences WHERE doc_id=? LIMIT 1",
                [doc],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, usize>(1)?,
                        r.get::<_, usize>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(sql)?;
        if let Some((other, start, end)) = remaining {
            conn.execute("UPDATE units SET canonical_revision_id=?,canonical_start_byte=?,canonical_end_byte=? WHERE doc_id=? AND canonical_revision_id=?",params![other,start,end,doc,revision]).map_err(sql)?;
        } else {
            if vectors {
                vector::purge_doc(conn, doc)?;
            }
            conn.execute("DELETE FROM unit_terms WHERE rowid=?", [doc])
                .map_err(sql)?;
            conn.execute("DELETE FROM unit_substrings WHERE rowid=?", [doc])
                .map_err(sql)?;
            conn.execute("DELETE FROM units WHERE doc_id=?", [doc])
                .map_err(sql)?;
        }
    }
    Ok(())
}

// Hash framed SQLite scalar values in primary-key order, without buffering the projection.
fn rows_digest(conn: &Connection) -> Result<String> {
    use rusqlite::types::ValueRef;
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for query in [
        "SELECT * FROM units ORDER BY doc_id",
        "SELECT * FROM occurrences ORDER BY occurrence_id",
        "SELECT * FROM revision_scan ORDER BY revision_id",
    ] {
        hash.update(query.as_bytes());
        let mut stmt = conn.prepare(query).map_err(sql)?;
        let columns = stmt.column_count();
        let mut rows = stmt.query([]).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            for i in 0..columns {
                match row.get_ref(i).map_err(sql)? {
                    ValueRef::Text(bytes) => {
                        hash.update(b"t");
                        hash.update((bytes.len() as u64).to_be_bytes());
                        hash.update(bytes);
                    }
                    ValueRef::Integer(n) => {
                        hash.update(b"i");
                        hash.update(n.to_be_bytes());
                    }
                    ValueRef::Null => hash.update(b"n"),
                    _ => return Err(error("SEARCH_INDEX", "unexpected projection value type")),
                }
            }
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}
pub(super) fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| {
            let mut token = String::from("w");
            for c in s.chars() {
                use std::fmt::Write;
                let _ = write!(&mut token, "{:x}z", c as u32);
            }
            token
        })
}

pub(super) fn candidate_scores(
    conn: &Connection,
    variants: &BTreeSet<&String>,
) -> Result<BTreeMap<i64, f64>> {
    let fallback = variants
        .iter()
        .filter_map(|v| {
            let tokens = grams(v).into_iter().collect::<Vec<_>>();
            (!tokens.is_empty()).then(|| format!("({})", tokens.join(" AND ")))
        })
        .collect::<Vec<_>>()
        .join(" OR ");
    if fallback.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut result = conn
        .prepare("SELECT rowid FROM unit_substrings WHERE unit_substrings MATCH ?")
        .map_err(sql)?
        .query_map([fallback], |r| Ok((r.get(0)?, 0.)))
        .map_err(sql)?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()
        .map_err(sql)?;
    let tokens = variants
        .iter()
        .flat_map(|v| ranked_grams(v).chain(words(v)))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(" OR ");
    if tokens.is_empty() || result.is_empty() {
        return Ok(result);
    }
    let mut stmt = conn
        .prepare("SELECT rowid,-bm25(unit_terms) FROM unit_terms WHERE unit_terms MATCH ?")
        .map_err(sql)?;
    for scored in stmt
        .query_map([tokens], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?)))
        .map_err(sql)?
    {
        let (id, score) = scored.map_err(sql)?;
        if let Some(value) = result.get_mut(&id) {
            *value = score;
        }
    }
    Ok(result)
}
