use super::*;
use rusqlite::{OptionalExtension, Params};
use serde::de::DeserializeOwned;

pub(crate) const SOURCE: &str = "SELECT created_seq,json_object('source_id',source_id,'namespace',namespace,'upstream_object_id',upstream_object_id) FROM sources";
pub(crate) const REVISION: &str = "SELECT created_seq,json_object('revision_id',revision_id,'source_id',source_id,'upstream_version',upstream_version,'blob_sha256',blob_sha256,'media_type',media_type,'parent_revision_id',parent_revision_id) FROM source_revisions";
pub(crate) const ANCHOR: &str = "SELECT created_seq,json_object('anchor_id',anchor_id,'revision_id',revision_id,'start_byte',start_byte,'end_byte',end_byte,'quote_sha256',quote_sha256) FROM anchors";
pub(crate) const DECISION: &str = "SELECT created_seq,json_object('decision_key',decision_key,'title',title,'topic_key',topic_key) FROM decisions";
pub(crate) const CLAIM: &str = "SELECT created_seq,json_object('claim_id',claim_id,'decision_key',decision_key,'generation',generation,'facet',facet,'subject_key',subject_key) FROM claims";
pub(crate) const EVENT: &str = "SELECT tx_seq,json_object('event_id',event_id,'decision_key',decision_key,'generation',generation,'claim_id',claim_id,'effective_utc_us',CAST(effective_utc_us AS TEXT),'payload',json(payload_json),'epistemic_level',epistemic_level,'actor',actor) FROM events";
pub(crate) const EVIDENCE: &str = "SELECT tx_seq,json_object('event_id',event_id,'anchor_id',anchor_id,'role',role) FROM event_evidence";
pub(crate) const LINK: &str = "SELECT tx_seq,json_object('event_id',event_id,'target_id',target_id,'relation',relation) FROM event_links";
pub(crate) const CANDIDATE: &str = "SELECT created_seq,json_object('candidate_id',candidate_id,'payload_sha256',payload_sha256,'input',json(payload_json)) FROM candidates";
pub(crate) const REVIEW: &str = "SELECT created_seq,json_object('review_id',review_id,'input',json_object('candidate_id',candidate_id,'reviewer',reviewer,'action',action,'reviewed_payload_sha256',reviewed_payload_sha256,'expected_target_head',expected_target_head,'note',note),'resulting_tx_seq',resulting_tx_seq) FROM reviews";
pub(crate) const RECEIPT: &str = "SELECT tx_seq,json_object('producer_namespace',producer_namespace,'idempotency_key',idempotency_key,'request_sha256',request_sha256,'result',json(result_json)) FROM ingest_receipts";
pub(crate) const OCCURRENCE: &str = "SELECT created_seq,occurrence_json FROM record_occurrences";
pub(crate) const SEAL: &str = "SELECT seal_seq,seal_json FROM scope_seals";
pub(crate) const ENTITY: &str = "SELECT created_seq,payload FROM entities";
pub(crate) const ALIAS: &str = "SELECT created_seq,payload FROM entity_aliases";
pub(crate) const BINDING: &str = "SELECT created_seq,payload FROM occurrence_entities";
pub(crate) const ENTITY_RETRACTION: &str = "SELECT created_seq,payload FROM entity_retractions";
pub(crate) const BLOB: &str =
    "SELECT created_seq,json_object('sha256',sha256,'byte_len',byte_len) FROM blobs";
pub(crate) const ERASABLE: &str = "SELECT created_seq,json_object('sha256',sha256,'byte_len',byte_len,'key_id',key_id,'ciphertext_sha256',ciphertext_sha256) FROM erasable_payloads";

fn encoded(r: &rusqlite::Row<'_>) -> rusqlite::Result<(u64, Vec<u8>)> {
    use rusqlite::types::ValueRef;
    match r.get_ref(1)? {
        ValueRef::Blob(b) | ValueRef::Text(b) => Ok((r.get(0)?, b.to_vec())),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

pub(crate) fn one<T: DeserializeOwned>(
    conn: &Connection,
    base: &str,
    filter: &str,
    args: impl Params,
) -> Result<Option<Stamped<T>>> {
    conn.prepare_cached(&format!("{base} {filter}"))
        .map_err(sql)?
        .query_row(args, encoded)
        .optional()
        .map_err(sql)?
        .map(|(seq, raw)| {
            Ok(Stamped {
                seq,
                value: strict_json(&raw)?,
            })
        })
        .transpose()
}

pub(crate) fn rows<T: DeserializeOwned>(
    conn: &Connection,
    base: &str,
    filter: &str,
    args: impl Params,
) -> Result<Vec<Stamped<T>>> {
    let mut stmt = conn
        .prepare_cached(&format!("{base} {filter}"))
        .map_err(sql)?;
    stmt.query_map(args, encoded)
        .map_err(sql)?
        .map(|r| {
            let (seq, raw) = r.map_err(sql)?;
            Ok(Stamped {
                seq,
                value: strict_json(&raw)?,
            })
        })
        .collect()
}

pub(crate) fn head(conn: &Connection, info: StoreMeta, seq: u64) -> Result<Ledger> {
    let recorded = conn
        .query_row(
            "SELECT recorded_utc_us FROM transactions WHERE tx_seq=?",
            [seq],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    Ledger::at_head(info, seq, root_at(conn, seq)?, recorded)
}

pub(crate) fn target_head(conn: &Connection, key: &str, seq: u64) -> Result<Option<String>> {
    let at: Option<u64> = conn.query_row("SELECT MAX(seq) FROM (
        SELECT created_seq AS seq FROM decisions WHERE decision_key=?1 AND created_seq<=?2
        UNION ALL SELECT MAX(tx_seq) FROM events WHERE decision_key=?1 AND tx_seq<=?2
        UNION ALL SELECT MAX(edge.tx_seq) FROM events e JOIN event_evidence edge USING(event_id) WHERE e.decision_key=?1 AND edge.tx_seq<=?2
        UNION ALL SELECT MAX(r.tx_seq) FROM events e JOIN event_evidence edge USING(event_id) JOIN anchors a USING(anchor_id)
          JOIN events r ON r.kind='retraction' AND json_extract(r.payload_json,'$.target.revision_id')=a.revision_id AND r.tx_seq BETWEEN edge.tx_seq AND ?2 WHERE e.decision_key=?1)", params![key,seq], |r| r.get(0)).map_err(sql)?;
    at.map(|s| root_at(conn, s)).transpose()
}

pub(crate) fn read_blob_meta(conn: &Connection, l: &mut Ledger, id: &str) -> Result<()> {
    if l.blobs.contains_key(id) {
        return Ok(());
    }
    if let Some(row) = one(conn, BLOB, "WHERE sha256=?", [id])? {
        l.blobs.insert(id.to_owned(), row);
    } else if l.meta.schema_version >= 5
        && let Some(row) = one::<ErasableBlob>(conn, ERASABLE, "WHERE sha256=?", [id])?
    {
        l.blobs.insert(
            id.to_owned(),
            Stamped {
                seq: row.seq,
                value: Blob {
                    sha256: id.to_owned(),
                    byte_len: row.value.byte_len,
                },
            },
        );
        l.erasable_blobs.insert(id.to_owned(), row);
    }
    Ok(())
}

macro_rules! fetch {
    ($conn:expr, $map:expr, $base:ident, $filter:literal, $id:expr) => {
        if !$map.contains_key($id)
            && let Some(row) = one($conn, $base, $filter, [$id])?
        {
            $map.insert($id.to_owned(), row);
        }
    };
}

pub(crate) fn revision(
    conn: &Connection,
    ledger: &mut Ledger,
    id: &str,
    bytes: bool,
) -> Result<()> {
    fetch!(conn, ledger.revisions, REVISION, "WHERE revision_id=?", id);
    if bytes && let Some(row) = ledger.revisions.get(id) {
        let digest = row.value.blob_sha256.clone();
        if let Some(forget) = erasable::forgotten(
            conn,
            ledger.meta.schema_version,
            Some(id),
            None,
            Some(&digest),
        )? {
            return Err(error("FORGOTTEN", forget));
        }
        verified_bytes(conn, ledger, &digest)?;
    }
    Ok(())
}

fn verified_bytes(conn: &Connection, ledger: &mut Ledger, digest: &str) -> Result<()> {
    if !ledger.has_blob_bytes(digest) {
        read_blob_meta(conn, ledger, digest)?;
        if ledger.blobs.contains_key(digest) {
            ledger.seed_blob_bytes(
                digest.to_owned(),
                erasable::bytes(conn, ledger.meta.schema_version, ledger.seq(), digest)?,
            );
        }
    }
    Ok(())
}

pub(crate) fn occurrence(conn: &Connection, l: &mut Ledger, id: &str, bytes: bool) -> Result<()> {
    fetch!(
        conn,
        l.record_occurrences,
        OCCURRENCE,
        "WHERE occurrence_id=?",
        id
    );
    if let Some(row) = l.record_occurrences.get(id) {
        let revision_id = row.value.revision_id.clone();
        revision(conn, l, &revision_id, bytes)?;
    }
    Ok(())
}

pub(crate) fn review(conn: &Connection, l: &mut Ledger, id: &str) -> Result<()> {
    candidate(conn, l, id)?;
    if let Some(row) = one::<Review>(conn, REVIEW, "WHERE candidate_id=?", [id])? {
        l.reviews.insert(row.value.review_id.clone(), row);
    }
    Ok(())
}

pub(crate) fn review_context(
    conn: &Connection,
    l: &mut Ledger,
    id: &str,
    approving: bool,
) -> Result<()> {
    review(conn, l, id)?;
    if let Some(row) = l.candidates.get(id) {
        let input = row.value.input.clone();
        if let Some(key) = &input.target_decision_key {
            l.set_target_head(key.clone(), target_head(conn, key, l.seq())?);
        }
        let mut revisions = Vec::new();
        for row in &input.rows {
            match row {
                Row::Evidence(v) => {
                    event(conn, l, &v.event_id)?;
                    if approving {
                        fetch!(
                            conn,
                            l.anchors,
                            ANCHOR,
                            "WHERE anchor_id=?",
                            v.anchor_id.as_str()
                        );
                        if let Some(a) = l.anchors.get(&v.anchor_id) {
                            revisions.push(a.value.revision_id.clone());
                        }
                    }
                }
                Row::Anchor(a) if approving => revisions.push(a.revision_id.clone()),
                _ => {}
            }
        }
        if approving {
            for id in input.occurrence_sources.values() {
                occurrence(conn, l, id, false)?;
                if let Some(o) = l.record_occurrences.get(id) {
                    revisions.push(o.value.revision_id.clone());
                }
            }
            if let Some(summary) = &input.review_summary {
                for id in summary
                    .before_anchor_ids
                    .iter()
                    .chain(&summary.after_anchor_ids)
                {
                    fetch!(conn, l.anchors, ANCHOR, "WHERE anchor_id=?", id.as_str());
                    if let Some(anchor) = l.anchors.get(id) {
                        revisions.push(anchor.value.revision_id.clone());
                    }
                }
            }
            revisions.sort_unstable();
            revisions.dedup();
            add_visibility(conn, l, &revisions, l.seq())?;
        }
    }
    Ok(())
}

fn candidate(conn: &Connection, l: &mut Ledger, id: &str) -> Result<()> {
    fetch!(conn, l.candidates, CANDIDATE, "WHERE candidate_id=?", id);
    Ok(())
}

fn event(conn: &Connection, l: &mut Ledger, id: &str) -> Result<()> {
    fetch!(conn, l.events, EVENT, "WHERE event_id=?", id);
    Ok(())
}

pub(crate) fn add_visibility(
    conn: &Connection,
    l: &mut Ledger,
    revisions: &[String],
    seq: u64,
) -> Result<()> {
    load_visibility(conn, l, revisions, seq, None)
}

pub(crate) fn add_fact_visibility(
    conn: &Connection,
    l: &mut Ledger,
    revisions: &[String],
    seq: u64,
    requested_anchors: &std::collections::BTreeSet<String>,
    has_forgets: bool,
    cache: &mut BTreeMap<String, Vec<String>>,
) -> Result<()> {
    // Coordinates with evidence or an erased quote can affect overlapping occurrences.
    // Their IDs depend only on the pinned transaction and revision. Discover them once,
    // then fetch just those coordinates and the explicitly requested anchors by primary key.
    let missing: Vec<_> = revisions
        .iter()
        .filter(|id| !cache.contains_key(*id))
        .collect();
    if !missing.is_empty() {
        let ids = serde_json::to_string(&missing).map_err(|e| error("INVALID_JSON", e))?;
        let erased = if has_forgets {
            "OR quote_sha256 IN (SELECT target_key FROM forget_rules WHERE mode='hard_forget' AND target_kind='fingerprint' UNION SELECT fingerprint_sha256 FROM forget_rules WHERE mode='hard_forget' AND fingerprint_sha256 IS NOT NULL UNION SELECT sha256 FROM erasable_payloads WHERE erased_seq IS NOT NULL)"
        } else {
            ""
        };
        let mut stmt=conn.prepare_cached(&format!("SELECT revision_id,anchor_id FROM anchors WHERE revision_id IN (SELECT value FROM json_each(?1)) AND created_seq<=?2 AND (EXISTS(SELECT 1 FROM event_evidence x WHERE x.anchor_id=anchors.anchor_id AND x.tx_seq<=?2) {erased})")).map_err(sql)?;
        let mut discovered: BTreeMap<_, Vec<_>> = missing
            .into_iter()
            .map(|id| (id.clone(), Vec::new()))
            .collect();
        for row in stmt
            .query_map(params![ids, seq], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(sql)?
        {
            let (rev, anchor) = row.map_err(sql)?;
            discovered.entry(rev).or_default().push(anchor);
        }
        cache.extend(discovered);
    }
    let mut selected = requested_anchors.clone();
    for rev in revisions {
        selected.extend(cache.get(rev).into_iter().flatten().cloned());
    }
    load_visibility(conn, l, revisions, seq, Some(&selected))
}

fn load_visibility(
    conn: &Connection,
    l: &mut Ledger,
    revisions: &[String],
    seq: u64,
    facts: Option<&std::collections::BTreeSet<String>>,
) -> Result<()> {
    if revisions.is_empty() {
        return Ok(());
    }
    let ids = serde_json::to_string(revisions).map_err(|e| error("INVALID_JSON", e))?;
    let anchor_filter =
        "WHERE revision_id IN (SELECT value FROM json_each(?1)) AND created_seq<=?2";
    let anchors = if let Some(selected) = facts {
        let selected = serde_json::to_string(selected).map_err(|e| error("INVALID_JSON", e))?;
        rows(
            conn,
            ANCHOR,
            "WHERE anchor_id IN (SELECT value FROM json_each(?1)) AND created_seq<=?2",
            params![selected, seq],
        )?
    } else {
        rows::<Anchor>(conn, ANCHOR, anchor_filter, params![ids, seq])?
    };
    let evidence = if facts.is_some() {
        let selected: Vec<_> = anchors.iter().map(|row| &row.value.anchor_id).collect();
        let selected = serde_json::to_string(&selected).map_err(|e| error("INVALID_JSON", e))?;
        rows::<Evidence>(
            conn,
            EVIDENCE,
            "WHERE anchor_id IN (SELECT value FROM json_each(?1)) AND tx_seq<=?2",
            params![selected, seq],
        )?
    } else {
        rows(
            conn,
            EVIDENCE,
            "WHERE anchor_id IN (SELECT anchor_id FROM anchors WHERE revision_id IN (SELECT value FROM json_each(?1))) AND tx_seq<=?2",
            params![ids, seq],
        )?
    };
    for row in anchors {
        l.anchors.insert(row.value.anchor_id.clone(), row);
    }
    if !evidence.is_empty() {
        let event_ids = evidence
            .iter()
            .map(|row| &row.value.event_id)
            .collect::<std::collections::BTreeSet<_>>();
        let event_ids = serde_json::to_string(&event_ids).map_err(|e| error("INVALID_JSON", e))?;
        for event in rows::<Event>(
            conn,
            EVENT,
            "WHERE event_id IN (SELECT value FROM json_each(?))",
            [event_ids],
        )? {
            l.events.insert(event.value.event_id.clone(), event);
        }
    }
    for row in evidence {
        l.evidence.insert(
            (
                row.value.event_id.clone(),
                row.value.anchor_id.clone(),
                row.value.role,
            ),
            row,
        );
    }
    let anchor_ids = l.anchors.keys().collect::<Vec<_>>();
    let decision_ids = l
        .events
        .values()
        .map(|row| &row.value.decision_key)
        .collect::<std::collections::BTreeSet<_>>();
    let anchor_ids = serde_json::to_string(&anchor_ids).map_err(|e| error("INVALID_JSON", e))?;
    let decision_ids =
        serde_json::to_string(&decision_ids).map_err(|e| error("INVALID_JSON", e))?;
    for (selector, keys) in [
        ("revision_id", &ids),
        ("anchor_id", &anchor_ids),
        ("decision_key", &decision_ids),
    ] {
        if keys == "[]" {
            continue;
        }
        let filter = format!(
            "WHERE kind='retraction' AND json_extract(payload_json,'$.target.{selector}') IN (SELECT value FROM json_each(?)) AND tx_seq<=?"
        );
        for row in rows::<Event>(conn, EVENT, &filter, params![keys, seq])? {
            l.events.insert(row.value.event_id.clone(), row);
        }
    }
    if l.meta.schema_version >= 5 {
        erasable::apply_scoped_barriers(conn, l, revisions)?;
    }
    Ok(())
}

pub(crate) fn dependencies(
    conn: &Connection,
    l: &mut Ledger,
    input: &[Row],
    bytes: &BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    let mut revision_ids = std::collections::BTreeSet::new();
    let mut digests = std::collections::BTreeSet::new();
    let new_observations = input
        .iter()
        .filter_map(|row| match row {
            Row::Observation(value) => Some(value.observation_id.as_str()),
            _ => None,
        })
        .collect();
    for row in input {
        if l.meta.schema_version >= 5 {
            memory::reflection_write::seed_dependencies(conn, l, row, &new_observations)?;
        }
        memory::seed_dependencies(conn, l, row)?;
        match row {
            Row::Source(v) => {
                if let Some(row) = one::<Source>(
                    conn,
                    SOURCE,
                    "WHERE source_id=?1 OR (namespace=?2 AND upstream_object_id=?3)",
                    params![v.source_id, v.namespace, v.upstream_object_id],
                )? {
                    l.sources.insert(row.value.source_id.clone(), row);
                }
            }
            Row::Blob(v) => read_blob_meta(conn, l, &v.sha256)?,
            Row::ErasableBlob(v) => read_blob_meta(conn, l, &v.sha256)?,
            Row::Revision(v) => {
                fetch!(
                    conn,
                    l.sources,
                    SOURCE,
                    "WHERE source_id=?",
                    v.source_id.as_str()
                );
                if let Some(p) = &v.parent_revision_id {
                    revision(conn, l, p, false)?;
                }
                if let Some(row) = existing_revision(
                    conn,
                    &v.source_id,
                    v.upstream_version.as_deref(),
                    &v.blob_sha256,
                )? {
                    l.revisions.insert(row.value.revision_id.clone(), row);
                }
                revision(conn, l, &v.revision_id, false)?;
                digests.insert(v.blob_sha256.as_str());
            }
            Row::Anchor(v) => {
                fetch!(
                    conn,
                    l.anchors,
                    ANCHOR,
                    "WHERE anchor_id=?",
                    v.anchor_id.as_str()
                );
                revision_ids.insert(v.revision_id.as_str());
            }
            Row::RecordOccurrence(v) => {
                if let Some(id) = erasable::forgotten(
                    conn,
                    l.meta.schema_version,
                    Some(&v.revision_id),
                    Some(&v.occurrence_id),
                    Some(&v.quote_sha256),
                )? {
                    return Err(error("FORGOTTEN", id));
                }
                fetch!(
                    conn,
                    l.record_occurrences,
                    OCCURRENCE,
                    "WHERE occurrence_id=?",
                    v.occurrence_id.as_str()
                );
                revision_ids.insert(v.revision_id.as_str());
            }
            Row::EntityRef(v) => {
                fetch!(
                    conn,
                    l.entities,
                    ENTITY,
                    "WHERE entity_id=?",
                    v.entity_id.as_str()
                );
            }
            Row::EntityAlias(v) => {
                fetch!(
                    conn,
                    l.entity_aliases,
                    ALIAS,
                    "WHERE alias_id=?",
                    v.alias_id.as_str()
                );
                fetch!(
                    conn,
                    l.entities,
                    ENTITY,
                    "WHERE entity_id=?",
                    v.entity_id.as_str()
                );
                if let Some(id) = &v.basis_anchor_id {
                    fetch!(conn, l.anchors, ANCHOR, "WHERE anchor_id=?", id.as_str());
                }
            }
            Row::OccurrenceEntity(v) => {
                fetch!(
                    conn,
                    l.occurrence_entities,
                    BINDING,
                    "WHERE binding_id=?",
                    v.binding_id.as_str()
                );
                fetch!(
                    conn,
                    l.entities,
                    ENTITY,
                    "WHERE entity_id=?",
                    v.entity_id.as_str()
                );
                occurrence(conn, l, &v.occurrence_id, false)?;
                for id in std::iter::once(&v.span_anchor_id).chain(&v.basis_anchor_ids) {
                    fetch!(conn, l.anchors, ANCHOR, "WHERE anchor_id=?", id.as_str());
                }
            }
            Row::EntityAssertionRetraction(v) => {
                fetch!(
                    conn,
                    l.entity_retractions,
                    ENTITY_RETRACTION,
                    "WHERE retraction_id=?",
                    v.retraction_id.as_str()
                );
                if let Some(id) = &v.basis_anchor_id {
                    fetch!(conn, l.anchors, ANCHOR, "WHERE anchor_id=?", id.as_str());
                }
                match &v.target_kind {
                    EntityAssertionTarget::Alias { alias_id } => {
                        fetch!(
                            conn,
                            l.entity_aliases,
                            ALIAS,
                            "WHERE alias_id=?",
                            alias_id.as_str()
                        );
                    }
                    EntityAssertionTarget::Binding { binding_id } => {
                        fetch!(
                            conn,
                            l.occurrence_entities,
                            BINDING,
                            "WHERE binding_id=?",
                            binding_id.as_str()
                        );
                    }
                }
            }
            Row::Decision(v) => {
                fetch!(
                    conn,
                    l.decisions,
                    DECISION,
                    "WHERE decision_key=?",
                    v.decision_key.as_str()
                );
            }
            Row::Claim(v) => {
                fetch!(
                    conn,
                    l.claims,
                    CLAIM,
                    "WHERE claim_id=?",
                    v.claim_id.as_str()
                );
                fetch!(
                    conn,
                    l.decisions,
                    DECISION,
                    "WHERE decision_key=?",
                    v.decision_key.as_str()
                );
            }
            Row::Event(v) => {
                event(conn, l, &v.event_id)?;
                fetch!(
                    conn,
                    l.decisions,
                    DECISION,
                    "WHERE decision_key=?",
                    v.decision_key.as_str()
                );
                if let Some(id) = &v.claim_id {
                    fetch!(conn, l.claims, CLAIM, "WHERE claim_id=?", id.as_str());
                }
                for (filter, generation) in [
                    (
                        "WHERE decision_key=?1 AND epistemic_level<>'hearsay' AND ?2>=0 ORDER BY generation DESC LIMIT 1",
                        0,
                    ),
                    (
                        "WHERE decision_key=?1 AND generation=?2 AND epistemic_level<>'hearsay' AND kind='decision' AND json_extract(payload_json,'$.terms.action')='reopen' ORDER BY effective_utc_us LIMIT 1",
                        v.generation,
                    ),
                    (
                        "WHERE decision_key=?1 AND generation=?2 AND epistemic_level<>'hearsay' AND kind<>'retraction' LIMIT 1",
                        v.generation,
                    ),
                ] {
                    if let Some(row) =
                        one::<Event>(conn, EVENT, filter, params![v.decision_key, generation])?
                    {
                        l.events.insert(row.value.event_id.clone(), row);
                    }
                }
                match &v.payload {
                    Payload::Retraction {
                        target: Tombstone::SourceRevision { revision_id },
                        ..
                    } => revision(conn, l, revision_id, false)?,
                    Payload::Retraction {
                        target:
                            Tombstone::EvidenceEdge {
                                event_id,
                                anchor_id,
                            },
                        ..
                    } => {
                        event(conn, l, event_id)?;
                        for row in rows::<Evidence>(
                            conn,
                            EVIDENCE,
                            "WHERE event_id=? AND anchor_id=?",
                            params![event_id, anchor_id],
                        )? {
                            l.evidence.insert(
                                (
                                    row.value.event_id.clone(),
                                    row.value.anchor_id.clone(),
                                    row.value.role,
                                ),
                                row,
                            );
                        }
                    }
                    Payload::Ruling { candidate_ids, .. } => {
                        for id in candidate_ids {
                            candidate(conn, l, id)?;
                        }
                    }
                    _ => {}
                }
            }
            Row::Evidence(v) => {
                event(conn, l, &v.event_id)?;
                fetch!(
                    conn,
                    l.anchors,
                    ANCHOR,
                    "WHERE anchor_id=?",
                    v.anchor_id.as_str()
                );
            }
            Row::Link(v) => {
                event(conn, l, &v.event_id)?;
                event(conn, l, &v.target_id)?;
            }
            Row::Candidate(v) => {
                candidate(conn, l, &v.candidate_id)?;
                if let Some(old) = candidate_by_request(
                    conn,
                    &v.input.producer_namespace,
                    &v.input.idempotency_key,
                )? {
                    l.candidates.insert(old.value.candidate_id.clone(), old);
                }
                for id in v.input.occurrence_sources.values() {
                    occurrence(conn, l, id, false)?;
                }
                if let Some(summary) = &v.input.review_summary {
                    for id in summary
                        .before_anchor_ids
                        .iter()
                        .chain(&summary.after_anchor_ids)
                    {
                        fetch!(conn, l.anchors, ANCHOR, "WHERE anchor_id=?", id.as_str());
                    }
                }
            }
            Row::CandidateSnooze(v) => review(conn, l, &v.candidate_id)?,
            Row::Review(v) => review_context(
                conn,
                l,
                &v.input.candidate_id,
                v.input.action == ReviewAction::Approve,
            )?,
            Row::Receipt(v) => {
                fetch!(
                    conn,
                    l.sources,
                    SOURCE,
                    "WHERE source_id=?",
                    v.result.source_id.as_str()
                );
                revision(conn, l, &v.result.revision_id, false)?;
            }
            Row::DerivationInput(v) => {
                if l.meta.schema_version >= 5 {
                    let forgotten:Option<String>=conn.prepare_cached("SELECT MIN(forget_id) FROM derived_invalidations WHERE (derived_kind=?1 AND derived_id=?2) OR (derived_kind=?3 AND derived_id=?4)").map_err(sql)?
                        .query_row(params![v.derived_kind,v.derived_id,v.input_kind,v.input_id],|r|r.get(0)).map_err(sql)?;
                    if let Some(id) = forgotten {
                        return Err(error("FORGOTTEN", id));
                    }
                    let revision: Option<String> = match v.input_kind.as_str() {
                        "source_revision" => Some(v.input_id.clone()),
                        "occurrence" => conn
                            .prepare_cached(
                                "SELECT revision_id FROM record_occurrences WHERE occurrence_id=?",
                            )
                            .map_err(sql)?
                            .query_row([&v.input_id], |r| r.get(0))
                            .optional()
                            .map_err(sql)?,
                        "anchor" => conn
                            .prepare_cached("SELECT revision_id FROM anchors WHERE anchor_id=?")
                            .map_err(sql)?
                            .query_row([&v.input_id], |r| r.get(0))
                            .optional()
                            .map_err(sql)?,
                        _ => None,
                    };
                    if let Some(id) = erasable::forgotten(
                        conn,
                        l.meta.schema_version,
                        revision.as_deref(),
                        None,
                        None,
                    )? {
                        return Err(error("FORGOTTEN", id));
                    }
                }
            }
            Row::ForgetReceipt(v) => {
                for key in &v.destroyed_key_ids {
                    if let Some(row) = one::<ErasableBlob>(conn, ERASABLE, "WHERE key_id=?", [key])?
                    {
                        l.erasable_blobs.insert(row.value.sha256.clone(), row);
                    }
                }
            }
            _ => {}
        }
    }
    for id in revision_ids {
        revision(conn, l, id, true)?;
    }
    for digest in digests {
        if !bytes.contains_key(digest) {
            verified_bytes(conn, l, digest)?;
        }
    }
    Ok(())
}

pub(crate) fn candidate_by_request(
    conn: &Connection,
    namespace: &str,
    key: &str,
) -> Result<Option<Stamped<Candidate>>> {
    one(
        conn,
        CANDIDATE,
        "WHERE producer_namespace=? AND idempotency_key=?",
        params![namespace, key],
    )
}

pub(crate) fn existing_revision(
    conn: &Connection,
    source: &str,
    version: Option<&str>,
    digest: &str,
) -> Result<Option<Stamped<Revision>>> {
    if let Some(v) = version {
        one(
            conn,
            REVISION,
            "WHERE source_id=? AND upstream_version=?",
            params![source, v],
        )
    } else {
        one(
            conn,
            REVISION,
            "WHERE source_id=? AND upstream_version IS NULL AND blob_sha256=?",
            params![source, digest],
        )
    }
}

pub(crate) fn index_candidate(conn: &Connection, candidate: &Candidate) -> Result<()> {
    let mut revisions = std::collections::BTreeSet::new();
    for row in &candidate.input.rows {
        match row {
            Row::Anchor(a) => {
                revisions.insert(a.revision_id.clone());
            }
            Row::Evidence(e) => {
                if let Some(revision) = conn
                    .query_row(
                        "SELECT revision_id FROM anchors WHERE anchor_id=?",
                        [&e.anchor_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(sql)?
                {
                    revisions.insert(revision);
                }
            }
            _ => {}
        }
    }
    for id in revisions {
        conn.execute(
            "INSERT INTO candidate_revision_refs VALUES(?,?)",
            params![id, candidate.candidate_id],
        )
        .map_err(sql)?;
    }
    Ok(())
}
