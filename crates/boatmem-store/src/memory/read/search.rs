use super::*;
use std::collections::BTreeSet;

// Keep immutable text and original valid intervals available for historical reads.
// Mutable relations are included in the delta independently of outbox event kinds.
const MEMORY_CHANGES: &str = "
    SELECT item_id,created_seq AS seq FROM memory_items WHERE created_seq>:after AND created_seq<=:k
    UNION ALL SELECT e.from_id,e.tx_from_seq FROM memory_edges e WHERE e.tx_from_seq>:after AND e.tx_from_seq<=:k
    UNION ALL SELECT e.to_id,e.tx_from_seq FROM memory_edges e WHERE e.tx_from_seq>:after AND e.tx_from_seq<=:k
    UNION ALL SELECT e.from_id,e.tx_to_seq FROM memory_edges e WHERE e.tx_to_seq>:after AND e.tx_to_seq<=:k
    UNION ALL SELECT e.to_id,e.tx_to_seq FROM memory_edges e WHERE e.tx_to_seq>:after AND e.tx_to_seq<=:k
    UNION ALL SELECT item_id,created_seq FROM item_evidence WHERE created_seq>:after AND created_seq<=:k
    UNION ALL SELECT item_id,created_seq FROM commitments WHERE created_seq>:after AND created_seq<=:k
    UNION ALL SELECT item_id,created_seq FROM case_skills WHERE created_seq>:after AND created_seq<=:k
    UNION ALL SELECT json_extract(j.value,'$.record.item_id'),t.tx_seq
        FROM transactions t JOIN json_each(CAST(t.rows_json AS TEXT)) j
        WHERE t.tx_seq>:after AND t.tx_seq<=:k AND json_extract(j.value,'$.table')='commitment_update'
    UNION ALL SELECT target_key,created_seq FROM forget_rules WHERE target_kind='memory_item' AND created_seq>:after AND created_seq<=:k
    UNION ALL SELECT derived_id,created_seq FROM derivation_inputs WHERE derived_kind='memory_item' AND created_seq>:after AND created_seq<=:k
    UNION ALL SELECT derived_id,created_seq FROM derived_invalidations WHERE derived_kind='memory_item' AND created_seq>:after AND created_seq<=:k
    UNION ALL SELECT m.item_id,b.created_seq FROM blobs b JOIN memory_items m ON b.sha256=m.body_blob_sha256
        WHERE b.created_seq>:after AND b.created_seq<=:k
    UNION ALL SELECT m.item_id,b.created_seq FROM erasable_payloads b JOIN memory_items m ON b.sha256=m.body_blob_sha256
        WHERE b.created_seq>:after AND b.created_seq<=:k";

const OBSERVATION_CHANGES: &str = "
    SELECT observation_id,created_seq AS seq FROM observations WHERE created_seq>:after AND created_seq<=:k
    UNION ALL SELECT target_key,created_seq FROM forget_rules WHERE target_kind='observation' AND created_seq>:after AND created_seq<=:k
    UNION ALL SELECT derived_id,created_seq FROM derivation_inputs WHERE derived_kind='observation' AND created_seq>:after AND created_seq<=:k
    UNION ALL SELECT derived_id,created_seq FROM derived_invalidations WHERE derived_kind='observation' AND created_seq>:after AND created_seq<=:k";

pub(crate) fn memory_documents(
    conn: &Connection,
    view: &View,
    page: DocumentPage<'_>,
) -> Result<Vec<SearchDocument<MemorySearchDocument>>> {
    let (changes, join, changed_seq) = if page.after_seq.is_some() {
        (
            format!(
                "WITH changes AS ({MEMORY_CHANGES}), latest AS (SELECT item_id,MAX(seq) AS seq FROM changes GROUP BY item_id)"
            ),
            "JOIN latest ON latest.item_id=m.item_id",
            "latest.seq",
        )
    } else {
        (
            String::new(),
            "",
            "MAX(m.created_seq, COALESCE(c.created_seq, 0), \
             COALESCE((SELECT MAX(o.tx_seq) FROM projection_outbox o \
                 WHERE o.event_kind='memory_item' AND o.object_id=m.item_id \
                   AND o.tx_seq<=:k AND json_extract(o.payload_json,'$.table')='commitment_update'), 0), \
             COALESCE((SELECT b.created_seq FROM blobs b WHERE b.sha256=m.body_blob_sha256 AND b.created_seq<=:k), 0), \
             COALESCE((SELECT b.created_seq FROM erasable_payloads b WHERE b.sha256=m.body_blob_sha256 AND b.created_seq<=:k), 0))",
        )
    };
    let query = format!("{changes} SELECT m.payload_json,m.created_seq,c.matter_key,{changed_seq} FROM memory_items m
        {join} LEFT JOIN commitments c ON c.item_id=m.item_id AND c.created_seq<=:k
        WHERE m.created_seq<=:k AND m.status<>'forgotten' AND m.item_id>COALESCE(:cursor,'') ORDER BY m.item_id LIMIT :limit");
    let args = page_args(view, &page);
    memory_rows(conn, view, &query, args.as_slice(), true)
}

pub(crate) fn content_versions(
    conn: &Connection,
    known: u64,
    doc: &SearchDocument<MemorySearchDocument>,
) -> Result<Vec<(u64, MemorySearchDocument)>> {
    let item = &doc.value.item;
    let mut start = doc.created_seq;
    if let Some(digest) = &item.body_blob_sha256 {
        let payload_sql = "SELECT MIN(created_seq) FROM (
            SELECT created_seq FROM blobs WHERE sha256=?1
            UNION ALL SELECT created_seq FROM erasable_payloads WHERE sha256=?1)";
        let payload: Option<u64> = conn
            .prepare_cached(payload_sql)
            .map_err(sql)?
            .query_row([digest], |r| r.get(0))
            .map_err(sql)?;
        start = start.max(payload.unwrap_or(start));
    }
    if item.kind != MemoryKind::Commitment {
        return Ok(vec![(start, doc.value.clone())]);
    }
    let mut cuts = BTreeSet::from([start]);
    let version_sql = "SELECT DISTINCT tx_seq FROM projection_outbox
        WHERE event_kind='memory_item' AND object_id=? AND tx_seq>? AND tx_seq<=?
        AND json_extract(payload_json,'$.table') IN ('commitment','commitment_update')
        AND (json_extract(payload_json,'$.table')='commitment'
          OR json_type(payload_json,'$.record.body_blob_sha256')='text'
          OR json_type(payload_json,'$.record.condition_text')='text')";
    let mut stmt = conn.prepare_cached(version_sql).map_err(sql)?;
    let versions = stmt
        .query_map(params![item.item_id, start, known], |r| r.get(0))
        .map_err(sql)?;
    for seq in versions {
        cuts.insert(seq.map_err(sql)?);
    }
    let commitment: Option<u64> = conn
        .prepare_cached("SELECT created_seq FROM commitments WHERE item_id=?")
        .map_err(sql)?
        .query_row([&item.item_id], |r| r.get(0))
        .optional()
        .map_err(sql)?;
    cuts.into_iter()
        .map(|seq| {
            let version = MemorySearchDocument {
                item: item.clone(),
                conditions: condition_texts(conn, seq, &item.item_id, false)?,
                matter_key: commitment
                    .filter(|s| *s <= seq)
                    .and(doc.value.matter_key.clone()),
            };
            Ok((seq, version))
        })
        .collect()
}

fn page_args<'a>(
    view: &'a View,
    page: &'a DocumentPage<'_>,
) -> Vec<(&'static str, &'a dyn rusqlite::ToSql)> {
    let mut args: Vec<(&str, &dyn rusqlite::ToSql)> = vec![
        (":k", &view.known_seq),
        (":cursor", &page.after_id),
        (":limit", &page.limit),
    ];
    if page.after_seq.is_some() {
        args.push((":after", &page.after_seq));
    }
    args
}

fn fact_memory_query(after: Option<u64>, known_seq: u64, require_evidence: bool) -> String {
    let kind = if after.is_some() { "+m.kind" } else { "m.kind" };
    let indexed = match after {
        Some(after) if after < known_seq => {
            "AND m.item_id IN (SELECT value FROM json_each(:ids)
            UNION SELECT item_id FROM memory_items WHERE created_seq>:after AND created_seq<=:k
            UNION SELECT item_id FROM commitments WHERE created_seq>:after AND created_seq<=:k
            UNION SELECT object_id FROM projection_outbox WHERE tx_seq>:after AND tx_seq<=:k AND event_kind='memory_item' AND json_extract(payload_json,'$.table')='commitment_update')"
        }
        Some(_) => "AND m.item_id IN (SELECT value FROM json_each(:ids))",
        None => "",
    };
    let evidence = if require_evidence {
        "AND EXISTS (SELECT 1 FROM item_evidence ie WHERE ie.item_id=p.item_id AND ie.created_seq<=:k AND ie.role<>'counter')"
    } else {
        ""
    };
    // With indexed candidates, use the item ID to look up canonical rows. The kind index
    // otherwise scans every fact and commitment again for each keyset page.
    format!("SELECT p.payload_json,p.created_seq,c.matter_key,p.created_seq
        FROM ({PROJECT_MEMORY} AND {kind} IN ('fact','commitment') AND m.epistemic_level IN ('attributed','formal_evidence')
            AND m.item_id>COALESCE(:cursor,'') {indexed}) p
        LEFT JOIN commitments c ON c.item_id=p.item_id AND c.created_seq<=:k
        WHERE p.effective_status='active' AND (:topic IS NULL OR p.subject_key=:topic OR c.matter_key=:topic)
          AND (:scope IS NULL OR p.scope=:scope) {evidence} ORDER BY p.item_id LIMIT :limit")
}

pub(crate) fn fact_memories(
    conn: &Connection,
    view: &View,
    request: FactMemoryPage<'_>,
) -> Result<Vec<SearchDocument<MemorySearchDocument>>> {
    let page = request.page;
    let query = fact_memory_query(page.after_seq, view.known_seq, request.require_evidence);
    let mut args = page_args(view, &page);
    if page.after_seq.is_some_and(|after| after >= view.known_seq) {
        args.retain(|(name, _)| *name != ":after");
    }
    args.extend_from_slice(
        named_params! {":d":view.valid_at_utc_us,":topic":request.topic,":scope":request.scope},
    );
    let ids;
    if page.after_seq.is_some() {
        ids = serde_json::to_string(request.indexed_ids).map_err(|e| error("INVALID_JSON", e))?;
        args.push((":ids", &ids));
    }
    memory_rows(conn, view, &query, args.as_slice(), false)
}

fn memory_rows(
    conn: &Connection,
    view: &View,
    sql_text: &str,
    args: impl rusqlite::Params,
    historical_conditions: bool,
) -> Result<Vec<SearchDocument<MemorySearchDocument>>> {
    let mut stmt = conn.prepare_cached(sql_text).map_err(sql)?;
    let mut rows = stmt.query(args).map_err(sql)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().map_err(sql)? {
        let mut item: MemoryItem = strict_json(&row.get::<_, Vec<u8>>(0).map_err(sql)?)?;
        restore_item(conn, view.known_seq, &mut item)?;
        result.push(SearchDocument {
            value: MemorySearchDocument {
                conditions: if item.kind == MemoryKind::Commitment {
                    condition_texts(conn, view.known_seq, &item.item_id, historical_conditions)?
                } else {
                    Vec::new()
                },
                item,
                matter_key: row.get(2).map_err(sql)?,
            },
            created_seq: row.get(1).map_err(sql)?,
            changed_seq: row.get(3).map_err(sql)?,
        });
    }
    Ok(result)
}

pub(crate) fn observation_documents(
    conn: &Connection,
    view: &View,
    page: DocumentPage<'_>,
) -> Result<Vec<SearchDocument<Observation>>> {
    let (changes, join, changed_seq) = if page.after_seq.is_some() {
        (
            format!(
                "WITH changes AS ({OBSERVATION_CHANGES}), latest AS (SELECT observation_id,MAX(seq) AS seq FROM changes GROUP BY observation_id)"
            ),
            "JOIN latest USING(observation_id)",
            "latest.seq",
        )
    } else {
        (String::new(), "", "o.created_seq")
    };
    let query = format!("{changes} SELECT o.payload_json,o.created_seq,{changed_seq} FROM observations o {join}
        WHERE o.created_seq<=:k AND o.status<>'invalidated' AND o.observation_id>COALESCE(:cursor,'') ORDER BY o.observation_id LIMIT :limit");
    let args = page_args(view, &page);
    conn.prepare_cached(&query)
        .map_err(sql)?
        .query_map(args.as_slice(), |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(sql)?
        .map(|row| {
            let (raw, created_seq, changed_seq) = row.map_err(sql)?;
            Ok(SearchDocument {
                value: observation_text(conn, view.known_seq, &raw)?,
                created_seq,
                changed_seq,
            })
        })
        .collect()
}

pub(crate) fn item_evidence(
    conn: &Connection,
    k: u64,
    ids: &BTreeSet<&str>,
) -> Result<Vec<ItemEvidence>> {
    let ids = serde_json::to_string(ids).map_err(|e| error("INVALID_JSON", e))?;
    indexed::rows(
        conn,
        ITEM_EVIDENCE,
        "WHERE item_id IN (SELECT value FROM json_each(?)) AND created_seq<=? AND role<>'counter'
         ORDER BY item_id,created_seq,source_family_hash,role,anchor_id,occurrence_id",
        params![ids, k],
    )
    .map(|rows| rows.into_iter().map(|row| row.value).collect())
}

pub(super) fn candidates(
    conn: &Connection,
    view: &View,
    index: &Path,
    kind: DocumentKind,
    needle: Option<&str>,
) -> Result<Option<String>> {
    let Some(needle) = needle
        .filter(|needle| !needle.is_empty())
        .map(str::to_lowercase)
    else {
        return Ok(None);
    };
    let forget = conn
        .query_row(
            "SELECT COALESCE(MAX(created_seq),0) FROM forget_rules WHERE mode='hard_forget'",
            [],
            |r| r.get(0),
        )
        .map_err(sql)?;
    let Ok(Some(mut candidates)) =
        boatmem_search::card_candidates(index, view, kind, &needle, forget, |seq| {
            root_at(conn, seq)
        })
    else {
        return Ok(None);
    };
    if candidates.built_through_seq < view.known_seq {
        // Text is immutable once written. Include new documents and commitment matter keys;
        // status, evidence and validity are evaluated on every candidate by the calling SQL.
        let query = match kind {
            DocumentKind::Memory => {
                "SELECT item_id FROM memory_items WHERE created_seq>?1 AND created_seq<=?2
                UNION SELECT item_id FROM commitments WHERE created_seq>?1 AND created_seq<=?2 UNION SELECT object_id FROM projection_outbox WHERE event_kind='memory_item' AND tx_seq>?1 AND tx_seq<=?2 AND json_extract(payload_json,'$.table')='commitment_update'"
            }
            DocumentKind::Observation => {
                "SELECT observation_id FROM observations WHERE created_seq>?1 AND created_seq<=?2"
            }
        };
        candidates.ids.extend(erasable::strings(
            conn,
            query,
            params![candidates.built_through_seq, view.known_seq],
        )?);
    }
    serde_json::to_string(&candidates.ids)
        .map(Some)
        .map_err(|e| error("INVALID_JSON", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_fact_pages_look_up_candidates_by_primary_key() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::SCHEMA).unwrap();
        conn.execute_batch(include_str!("../../schema_v5.sql"))
            .unwrap();
        for after in [40, 50, 60] {
            for required in [false, true] {
                let query = fact_memory_query(Some(after), 50, required);
                assert_eq!(query.contains("UNION SELECT"), after < 50);
                let mut stmt = conn
                    .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
                    .unwrap();
                let mut args: Vec<(&str, &dyn rusqlite::ToSql)> = vec![
                    (":k", &50),
                    (":d", &100),
                    (":cursor", &"candidate-010"),
                    (":limit", &256),
                    (":scope", &"synthetic"),
                    (":topic", &"test-topic"),
                    (":ids", &r#"["candidate-011","candidate-012"]"#),
                ];
                if after < 50 {
                    args.push((":after", &after));
                }
                let plan: Vec<_> = stmt
                    .query_map(args.as_slice(), |r| r.get::<_, String>(3))
                    .unwrap()
                    .collect::<rusqlite::Result<_>>()
                    .unwrap();
                assert!(
                    plan.iter().any(|step| step.contains(
                        "SEARCH m USING INDEX sqlite_autoindex_memory_items_1 (item_id=?)"
                    )),
                    "{plan:?}"
                );
                assert!(
                    !plan
                        .iter()
                        .any(|step| step.contains("memory_items_kind_status")),
                    "{plan:?}"
                );
            }
        }
    }
}
