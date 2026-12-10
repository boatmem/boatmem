use super::*;
use projection::{grams, ranked_grams, words};
use rusqlite::OptionalExtension;

pub(super) const PAGE_SIZE: usize = 256;

pub(super) const SCHEMA: &str = "
CREATE TABLE memory_docs(doc_id INTEGER PRIMARY KEY, item_id TEXT NOT NULL UNIQUE, kind TEXT NOT NULL,
    subject_key TEXT NOT NULL, scope TEXT NOT NULL, epistemic_level TEXT NOT NULL, created_seq INTEGER NOT NULL,
    occurred_from_utc_us INTEGER, valid_from_utc_us INTEGER, valid_to_utc_us INTEGER, expires_utc_us INTEGER,
    matter_key TEXT, content_digest TEXT NOT NULL, changed_seq INTEGER NOT NULL);
CREATE TABLE observation_docs(doc_id INTEGER PRIMARY KEY, observation_id TEXT NOT NULL UNIQUE, target_key TEXT NOT NULL,
    kind TEXT NOT NULL, scope TEXT NOT NULL, created_seq INTEGER NOT NULL, span_from_utc_us INTEGER, span_to_utc_us INTEGER,
    content_digest TEXT NOT NULL, changed_seq INTEGER NOT NULL);
CREATE VIRTUAL TABLE memory_terms USING fts5(title,body,matter_key,content='',contentless_delete=1,detail=full,tokenize='ascii');
CREATE VIRTUAL TABLE memory_substrings USING fts5(title,body,matter_key,content='',contentless_delete=1,detail=column,tokenize='ascii');
CREATE VIRTUAL TABLE observation_terms USING fts5(summary,target_key,counterexamples,content='',contentless_delete=1,detail=full,tokenize='ascii');
CREATE VIRTUAL TABLE observation_substrings USING fts5(summary,target_key,counterexamples,content='',contentless_delete=1,detail=column,tokenize='ascii');";

#[derive(Clone, Copy)]
pub enum DocumentKind {
    Memory,
    Observation,
}

impl DocumentKind {
    fn tables(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Memory => (
                "memory_docs",
                "item_id",
                "memory_terms",
                "memory_substrings",
            ),
            Self::Observation => (
                "observation_docs",
                "observation_id",
                "observation_terms",
                "observation_substrings",
            ),
        }
    }
}

fn index_tables() -> impl Iterator<Item = &'static str> {
    [DocumentKind::Memory, DocumentKind::Observation]
        .into_iter()
        .flat_map(|kind| {
            let (_, _, terms, substrings) = kind.tables();
            [terms, substrings]
        })
}

fn init(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA).map_err(sql)?;
    for table in index_tables() {
        conn.execute(
            &format!("INSERT INTO {table}({table},rank) VALUES('secure-delete',1)"),
            [],
        )
        .map_err(sql)?;
    }
    Ok(())
}

pub(super) fn finish(conn: &Connection) -> Result<()> {
    if !initialized(conn)? {
        return Ok(());
    }
    for table in index_tables() {
        for command in ["optimize", "integrity-check"] {
            conn.execute(
                &format!("INSERT INTO {table}({table}) VALUES(?)"),
                [command],
            )
            .map_err(sql)?;
        }
    }
    Ok(())
}

pub(super) fn initialized(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='memory_docs' AND type='table')",
        [],
        |row| row.get(0),
    )
    .map_err(sql)
}

pub(super) fn project(
    conn: &Connection,
    reader: &(impl SearchRead + ?Sized),
    after_seq: Option<u64>,
) -> Result<()> {
    // Defer FTS shadow pages for record-only stores. The first document creates both corpora.
    let mut has_tables = initialized(conn)?;
    let mut cursor = None;
    loop {
        let rows = reader.memory_documents(DocumentPage {
            after_seq,
            after_id: cursor.as_deref(),
            limit: PAGE_SIZE,
        })?;
        let done = rows.len() < PAGE_SIZE;
        if !has_tables && !rows.is_empty() {
            init(conn)?;
            has_tables = true;
        }
        for row in rows {
            let MemorySearchDocument {
                item,
                matter_key,
                conditions,
            } = row.value;
            let fields = [
                vec![item.title.as_str()],
                item.body_text
                    .as_deref()
                    .into_iter()
                    .chain(conditions.iter().map(String::as_str))
                    .collect(),
                matter_key.as_deref().into_iter().collect(),
            ];
            let digest = sha256(&canonical(&fields)?);
            let doc = current_doc(
                conn,
                DocumentKind::Memory,
                &item.item_id,
                &digest,
                row.changed_seq,
            )?;
            if doc.is_none() {
                conn.prepare_cached("INSERT INTO memory_docs(item_id,kind,subject_key,scope,epistemic_level,created_seq,occurred_from_utc_us,
                    valid_from_utc_us,valid_to_utc_us,expires_utc_us,matter_key,content_digest,changed_seq) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)")
                    .map_err(sql)?.execute(params![item.item_id, enum_name(item.kind)?, item.subject_key, item.scope, enum_name(item.epistemic_level)?,
                    row.created_seq,item.occurred_from_utc_us,item.valid_from_utc_us,item.valid_to_utc_us,item.expires_utc_us,matter_key,digest,row.changed_seq]).map_err(sql)?;
                insert_postings(
                    conn,
                    DocumentKind::Memory,
                    conn.last_insert_rowid(),
                    &fields,
                )?;
            }
            cursor = Some(item.item_id);
        }
        if done {
            break;
        }
    }
    let mut cursor = None;
    loop {
        let rows = reader.observation_documents(DocumentPage {
            after_seq,
            after_id: cursor.as_deref(),
            limit: PAGE_SIZE,
        })?;
        let done = rows.len() < PAGE_SIZE;
        if !has_tables && !rows.is_empty() {
            init(conn)?;
            has_tables = true;
        }
        for row in rows {
            let o = row.value;
            let fields = [
                vec![o.summary.as_str()],
                vec![o.target_key.as_str()],
                o.counterexamples.iter().map(String::as_str).collect(),
            ];
            let digest = sha256(&canonical(&fields)?);
            let doc = current_doc(
                conn,
                DocumentKind::Observation,
                &o.observation_id,
                &digest,
                row.changed_seq,
            )?;
            if doc.is_none() {
                conn.prepare_cached("INSERT INTO observation_docs(observation_id,target_key,kind,scope,created_seq,span_from_utc_us,span_to_utc_us,content_digest,changed_seq)
                    VALUES(?,?,?,?,?,?,?,?,?)").map_err(sql)?.execute(params![o.observation_id,o.target_key,enum_name(o.kind)?,o.scope,
                        row.created_seq,o.span_from_utc_us,o.span_to_utc_us,digest,row.changed_seq]).map_err(sql)?;
                insert_postings(
                    conn,
                    DocumentKind::Observation,
                    conn.last_insert_rowid(),
                    &fields,
                )?;
            }
            cursor = Some(o.observation_id);
        }
        if done {
            break;
        }
    }
    Ok(())
}

fn enum_name(value: impl Serialize) -> Result<String> {
    match serde_json::to_value(value).map_err(|e| error("SEARCH_INDEX", e))? {
        serde_json::Value::String(name) => Ok(name),
        _ => Err(error("SEARCH_INDEX", "expected enum name")),
    }
}

// Keep doc IDs stable when only an edge, evidence relation or status changed.
fn current_doc(
    conn: &Connection,
    kind: DocumentKind,
    id: &str,
    digest: &str,
    changed: u64,
) -> Result<Option<i64>> {
    let (docs, key, _, _) = kind.tables();
    let previous: Option<(i64, String)> = conn
        .prepare_cached(&format!(
            "SELECT doc_id,content_digest FROM {docs} WHERE {key}=?"
        ))
        .map_err(sql)?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(sql)?;
    let Some((doc, previous_digest)) = previous else {
        return Ok(None);
    };
    if previous_digest != digest {
        delete_doc(conn, kind, doc)?;
        return Ok(None);
    }
    conn.prepare_cached(&format!(
        "UPDATE {docs} SET changed_seq=MAX(changed_seq,?) WHERE doc_id=?"
    ))
    .map_err(sql)?
    .execute(params![changed, doc])
    .map_err(sql)?;
    Ok(Some(doc))
}

fn unigrams(text: &str) -> impl Iterator<Item = String> + '_ {
    text.chars().map(|c| format!("u{:x}", c as u32))
}

pub(super) fn normalized(text: &str) -> String {
    Normalized::new(text).text.to_lowercase()
}

fn ranked_fields(fields: &[Vec<&str>; 3]) -> [String; 3] {
    fields.each_ref().map(|values| {
        values
            .iter()
            .map(|value| {
                let folded = normalized(value);
                ranked_grams(&folded)
                    .chain(words(&folded))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join(" boundary ")
    })
}
/// BM25 corpus statistics depend on document count and length, including nonmatches.
/// Reconstruct the same ranked corpus for a pin older than the disposable projection.
pub(super) fn historical_memory_ranks(
    reader: &(impl SearchRead + ?Sized),
    tokens: &str,
) -> Result<BTreeMap<String, f64>> {
    let conn = Connection::open_in_memory().map_err(sql)?;
    conn.execute_batch("CREATE VIRTUAL TABLE corpus USING fts5(title,body,matter_key,item_id UNINDEXED,tokenize='ascii'); BEGIN").map_err(sql)?;
    let mut cursor = None;
    loop {
        let rows = reader.memory_documents(DocumentPage {
            after_seq: None,
            after_id: cursor.as_deref(),
            limit: PAGE_SIZE,
        })?;
        let done = rows.len() < PAGE_SIZE;
        for row in rows {
            let d = row.value;
            let fields = [
                vec![d.item.title.as_str()],
                d.item
                    .body_text
                    .as_deref()
                    .into_iter()
                    .chain(d.conditions.iter().map(String::as_str))
                    .collect(),
                d.matter_key.as_deref().into_iter().collect(),
            ];
            let [a, b, c] = ranked_fields(&fields);
            conn.prepare_cached("INSERT INTO corpus VALUES(?,?,?,?)")
                .map_err(sql)?
                .execute(params![a, b, c, d.item.item_id])
                .map_err(sql)?;
            cursor = Some(d.item.item_id);
        }
        if done {
            break;
        }
    }
    conn.prepare_cached("SELECT item_id,-bm25(corpus) FROM corpus WHERE corpus MATCH ?")
        .map_err(sql)?
        .query_map([tokens], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(sql)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sql)
}

fn insert_postings(
    conn: &Connection,
    kind: DocumentKind,
    doc: i64,
    fields: &[Vec<&str>; 3],
) -> Result<()> {
    let (_, _, terms, substrings) = kind.tables();
    let ranked = ranked_fields(fields);
    let grams = fields.each_ref().map(|values| {
        let mut tokens = BTreeSet::new();
        for value in values {
            for text in [normalized(value), value.to_lowercase(), (*value).to_owned()] {
                tokens.extend(unigrams(&text));
                tokens.extend(grams(&text));
            }
        }
        tokens.into_iter().collect::<Vec<_>>().join(" ")
    });
    for (table, [a, b, c]) in [(terms, ranked), (substrings, grams)] {
        // FTS columns do not include rowid in a positional INSERT.
        let columns = match kind {
            DocumentKind::Memory => "title,body,matter_key",
            DocumentKind::Observation => "summary,target_key,counterexamples",
        };
        conn.prepare_cached(&format!(
            "INSERT INTO {table}(rowid,{columns}) VALUES(?,?,?,?)"
        ))
        .map_err(sql)?
        .execute(params![doc, a, b, c])
        .map_err(sql)?;
    }
    Ok(())
}

pub(super) fn purge(
    conn: &Connection,
    reader: &(impl SearchRead + ?Sized),
    after: u64,
) -> Result<()> {
    if !initialized(conn)? {
        return Ok(());
    }
    for row in reader.purged_documents(after)? {
        let kind = match row.kind.as_str() {
            "memory_item" => DocumentKind::Memory,
            "observation" => DocumentKind::Observation,
            _ => continue,
        };
        let (docs, key, _, _) = kind.tables();
        let doc = conn
            .prepare_cached(&format!("SELECT doc_id FROM {docs} WHERE {key}=?"))
            .map_err(sql)?
            .query_row([row.id], |r| r.get(0))
            .optional()
            .map_err(sql)?;
        if let Some(doc) = doc {
            delete_doc(conn, kind, doc)?;
        }
    }
    Ok(())
}

fn delete_doc(conn: &Connection, kind: DocumentKind, doc: i64) -> Result<()> {
    if matches!(kind, DocumentKind::Memory) {
        vector::purge_memory_doc(conn, doc)?;
    }
    let (docs, _, terms, substrings) = kind.tables();
    for (table, key) in [(terms, "rowid"), (substrings, "rowid"), (docs, "doc_id")] {
        conn.prepare_cached(&format!("DELETE FROM {table} WHERE {key}=?"))
            .map_err(sql)?
            .execute([doc])
            .map_err(sql)?;
    }
    Ok(())
}

pub struct DocumentCandidates {
    pub built_through_seq: u64,
    pub ids: BTreeSet<String>,
}

/// A conservative substring prefilter. Callers must recheck canonical text and visibility.
pub fn document_candidates(
    index: &Path,
    view: &View,
    kind: DocumentKind,
    needle: &str,
    forget: u64,
    root_at: impl FnOnce(u64) -> Result<String>,
) -> Result<Option<DocumentCandidates>> {
    let projection = open_projection(index, view, forget, root_at)?;
    indexed_candidates(
        &projection,
        view,
        kind,
        std::iter::once(needle),
        false,
        None,
    )
}

/// Switch to an ordered canonical card scan when a posting list is too broad.
pub fn card_candidates(
    index: &Path,
    view: &View,
    kind: DocumentKind,
    needle: &str,
    forget: u64,
    root_at: impl FnOnce(u64) -> Result<String>,
) -> Result<Option<DocumentCandidates>> {
    let projection = open_projection(index, view, forget, root_at)?;
    indexed_candidates(
        &projection,
        view,
        kind,
        std::iter::once(needle),
        false,
        Some(512),
    )
}

pub(super) fn indexed_candidates<'a>(
    projection: &Projection,
    view: &View,
    kind: DocumentKind,
    variants: impl IntoIterator<Item = &'a str>,
    facts: bool,
    cap: Option<usize>,
) -> Result<Option<DocumentCandidates>> {
    let Some((conn, head)) = projection else {
        return Ok(None);
    };
    if head.index_schema != INDEX_SCHEMA || !complete(conn)? || !initialized(conn)? {
        return Ok(None);
    }
    let (docs, key, _, substrings) = kind.tables();
    let qualification = if facts {
        "AND d.kind IN ('fact','commitment') AND d.epistemic_level IN ('attributed','formal_evidence')"
    } else {
        ""
    };
    let mut stmt = conn
        .prepare_cached(&format!(
            "SELECT d.{key} FROM {substrings} JOIN {docs} d ON d.doc_id={substrings}.rowid
        WHERE {substrings} MATCH ? AND d.created_seq<=? {qualification}"
        ))
        .map_err(sql)?;
    let mut ids = BTreeSet::new();
    for needle in variants {
        // A subset of grams is sufficient for a conservative filter and bounds the FTS parser depth.
        let mut tokens = grams(needle).into_iter().take(32).collect::<Vec<_>>();
        if tokens.is_empty() {
            tokens.extend(unigrams(needle));
        }
        if tokens.is_empty() {
            continue;
        }
        for row in stmt
            .query_map(params![tokens.join(" AND "), view.known_seq], |r| r.get(0))
            .map_err(sql)?
        {
            ids.insert(row.map_err(sql)?);
            if cap.is_some_and(|cap| ids.len() > cap) {
                return Ok(None);
            }
        }
    }
    Ok(Some(DocumentCandidates {
        built_through_seq: head.built_through_seq,
        ids,
    }))
}

pub(super) fn complete(conn: &Connection) -> Result<bool> {
    conn.query_row("SELECT documents_complete FROM metadata", [], |row| {
        row.get(0)
    })
    .map_err(sql)
}
