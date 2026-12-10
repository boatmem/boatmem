use super::*;
use rusqlite::OptionalExtension;

pub(crate) const MATERIALIZED: &[&str] = &[
    "sources",
    "blobs",
    "source_revisions",
    "anchors",
    "decisions",
    "claims",
    "events",
    "event_evidence",
    "event_links",
    "ingest_receipts",
    "candidates",
    "reviews",
    "coverage_records",
    "record_occurrences",
    "scope_seals",
    "candidate_revision_refs",
    "entities",
    "entity_aliases",
    "occurrence_entities",
    "entity_retractions",
    "candidate_snoozes",
    "projection_outbox",
    "payload_keys",
    "erasable_payloads",
    "memory_items",
    "item_evidence",
    "commitments",
    "memory_edges",
    "observations",
    "derivation_inputs",
    "derived_invalidations",
    "case_skills",
    "forget_rules",
    "forget_receipts",
];

pub(crate) fn schema_digest(conn: &Connection) -> Result<String> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT type,name,sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY type,name",
        )
        .map_err(sql)?;
    let definitions = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(sql)?;
    let mut framed = Vec::new();
    for text in definitions {
        let (kind, name, text) = text.map_err(sql)?;
        if kind == "index" && memory::recognized_index(&name, &text) {
            continue;
        }
        framed.extend_from_slice(&(text.len() as u64).to_be_bytes());
        framed.extend_from_slice(text.as_bytes());
    }
    Ok(sha256(&framed))
}

pub(crate) fn install_counters(conn: &Connection) -> Result<()> {
    for table in MATERIALIZED {
        conn.execute("INSERT INTO materialized_counts VALUES(?,0)", [table])
            .map_err(sql)?;
        for (operation, count) in [("INSERT", 1), ("UPDATE", 0), ("DELETE", -1)] {
            let change = if count == 0 {
                String::new()
            } else {
                format!(
                    "UPDATE materialized_counts SET row_count=row_count+({count}) WHERE table_name='{table}';"
                )
            };
            conn.execute_batch(&format!("CREATE TRIGGER epoch_{table}_{operation} AFTER {operation} ON {table} BEGIN {change} UPDATE materialized_epoch SET epoch=epoch+1 WHERE singleton=1; END;")).map_err(sql)?;
        }
    }
    Ok(())
}

pub(crate) fn init(conn: &Connection) -> Result<()> {
    install_counters(conn)?;
    for table in [
        "transactions",
        "store_checkpoints",
        "checkpoint_deltas",
        "store_schema_digest",
    ] {
        for operation in ["UPDATE", "DELETE"] {
            conn.execute_batch(&format!("CREATE TRIGGER detect_{table}_{operation} AFTER {operation} ON {table} BEGIN UPDATE materialized_epoch SET epoch=epoch+1 WHERE singleton=1; END;")).map_err(sql)?;
        }
    }
    conn.execute(
        "INSERT INTO store_schema_digest VALUES(1,?)",
        [schema_digest(conn)?],
    )
    .map_err(sql)?;
    Ok(())
}

fn epoch(conn: &Connection) -> Result<u64> {
    conn.query_row(
        "SELECT epoch FROM materialized_epoch WHERE singleton=1",
        [],
        |r| r.get(0),
    )
    .map_err(sql)
}

fn integrity(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(error("CHECKPOINT_INTEGRITY", message))
    }
}

fn digest(
    previous: &str,
    seq: u64,
    root: &str,
    epoch: u64,
    delta: &str,
    counts: &str,
) -> Result<String> {
    Ok(sha256(&canonical(&(
        previous,
        seq.to_string(),
        root,
        epoch.to_string(),
        delta,
        counts,
    ))?))
}

fn counts_digest(conn: &Connection) -> Result<String> {
    let mut stmt = conn
        .prepare_cached("SELECT table_name,row_count FROM materialized_counts ORDER BY table_name")
        .map_err(sql)?;
    let mut framed = Vec::new();
    for row in stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)))
        .map_err(sql)?
    {
        let (name, count) = row.map_err(sql)?;
        framed.extend_from_slice(name.as_bytes());
        framed.push(0);
        framed.extend_from_slice(&count.to_be_bytes());
    }
    Ok(sha256(&framed))
}

pub(crate) fn append(conn: &Connection, tx: &Transaction) -> Result<()> {
    let previous = state_digest(conn, tx.tx_seq - 1)?;
    let epoch = epoch(conn)?;
    let delta = sha256(&canonical(&tx.rows)?);
    let counts = counts_digest(conn)?;
    let state = digest(&previous, tx.tx_seq, &tx.tx_root, epoch, &delta, &counts)?;
    conn.execute(
        "INSERT INTO store_checkpoints VALUES(?,?,?,?)",
        params![tx.tx_seq, tx.tx_root, state, tx.recorded_utc_us],
    )
    .map_err(sql)?;
    conn.execute(
        "INSERT INTO checkpoint_deltas VALUES(?,?,?,?)",
        params![tx.tx_seq, epoch, delta, counts,],
    )
    .map_err(sql)?;
    Ok(())
}

pub(crate) fn compare_counters(actual: &Connection, expected: &Connection, seq: u64) -> Result<()> {
    let (_, _, stored_epoch, _, stored_counts) = entry(actual, seq)?;
    integrity(
        stored_epoch == epoch(expected)? && stored_counts == counts_digest(expected)?,
        "audited row counts differ from checkpoint",
    )
}

fn state_digest(conn: &Connection, seq: u64) -> Result<String> {
    if seq == 0 {
        return Ok(GENESIS.into());
    }
    conn.query_row(
        "SELECT state_digest FROM store_checkpoints WHERE tx_seq=?",
        [seq],
        |r| r.get(0),
    )
    .optional()
    .map_err(sql)?
    .ok_or_else(|| error("CHECKPOINT_INTEGRITY", "missing previous checkpoint"))
}

type Entry = (String, String, u64, String, String);
fn entry(conn: &Connection, seq: u64) -> Result<Entry> {
    conn.query_row("SELECT c.tx_root,c.state_digest,d.epoch,d.delta_hash,d.counts_hash FROM store_checkpoints c JOIN checkpoint_deltas d USING(tx_seq) WHERE c.tx_seq=?", [seq], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))
        .optional().map_err(sql)?.ok_or_else(|| error("CHECKPOINT_INTEGRITY", "missing checkpoint"))
}

fn verify_entry(
    conn: &Connection,
    seq: u64,
    root: &str,
    expected_delta: Option<&str>,
) -> Result<u64> {
    let (actual_root, state, epoch, delta, counts) = entry(conn, seq)?;
    let previous = state_digest(conn, seq - 1)?;
    integrity(
        actual_root == root
            && expected_delta.is_none_or(|d| d == delta)
            && state == digest(&previous, seq, root, epoch, &delta, &counts)?,
        "invalid checkpoint root or state digest",
    )?;
    Ok(epoch)
}

pub(crate) fn verify_head(conn: &Connection, meta: &StoreMeta, seq: u64, root: &str) -> Result<()> {
    if meta.schema_version < 5 {
        return Ok(());
    }
    let expected: String = conn
        .query_row(
            "SELECT digest FROM store_schema_digest WHERE singleton=1",
            [],
            |r| r.get(0),
        )
        .map_err(sql)?;
    integrity(
        schema_digest(conn)? == expected,
        "canonical schema or integrity trigger changed",
    )?;
    let head = resolve(conn, Known::Latest)?;
    let expected_epoch = if head == 0 {
        0
    } else {
        let verified = verify_entry(conn, head, &root_at(conn, head)?, None)?;
        integrity(
            entry(conn, head)?.4 == counts_digest(conn)?,
            "materialized table counts differ from checkpoint",
        )?;
        verified
    };
    integrity(
        epoch(conn)? == expected_epoch,
        "materialized rows changed outside the canonical write",
    )?;
    if seq > 0 && seq != head {
        verify_entry(conn, seq, root, None)?;
    }
    Ok(())
}

pub(crate) fn verify_chain(conn: &Connection, ledger: &Ledger) -> Result<()> {
    if ledger.meta.schema_version < 5 {
        return Ok(());
    }
    verify_head(conn, &ledger.meta, ledger.seq(), ledger.root(ledger.seq())?)?;
    for tx in &ledger.transactions {
        verify_entry(
            conn,
            tx.tx_seq,
            &tx.tx_root,
            Some(&sha256(&canonical(&tx.rows)?)),
        )?;
    }
    let count: u64 = conn
        .query_row("SELECT COUNT(*) FROM store_checkpoints", [], |r| r.get(0))
        .map_err(sql)?;
    integrity(
        count == ledger.seq(),
        "checkpoint count differs from ledger",
    )
}

pub(crate) fn emit(conn: &Connection, transaction: &Transaction, row: &Row) -> Result<()> {
    let seq = transaction.tx_seq;
    let (kind, id) = match row {
        Row::Observation(r) => ("observation", &r.observation_id),
        Row::CaseSkill(r) => ("memory_item", &r.item_id),
        Row::MemoryItem(r) => ("memory_item", &r.item_id),
        Row::Commitment(r) => ("memory_item", &r.item_id),
        Row::CommitmentUpdate(r) => ("memory_item", &r.item_id),
        Row::MemoryEdge(r) => ("memory_item", &r.from_id),
        Row::ItemEvidence(r) => ("memory_item", &r.item_id),
        Row::Revision(r) => ("revision", &r.revision_id),
        Row::RecordOccurrence(r) => ("occurrence", &r.occurrence_id),
        Row::EntityRef(r) => ("entity", &r.entity_id),
        Row::EntityAlias(r) => ("entity", &r.entity_id),
        Row::OccurrenceEntity(r) => ("entity", &r.entity_id),
        Row::EntityAssertionRetraction(r) => ("retraction", &r.retraction_id),
        Row::Event(r) if matches!(r.payload, Payload::Retraction { .. }) => {
            ("retraction", &r.event_id)
        }
        Row::ForgetRule(r) if r.mode == "audit_retract" => ("memory_item", &r.target_key),
        Row::ForgetRule(r) if r.target_kind == "concept_deny" => {
            for id in memory::reflection_write::denied_observations(conn, &r.target_key)? {
                conn.execute("INSERT INTO projection_outbox(tx_seq,event_kind,object_id,payload_json) VALUES(?,'observation',?,?)",params![seq,id,canonical(row)?]).map_err(sql)?;
            }
            return Ok(());
        }
        Row::ForgetRule(r) if r.mode == "observation_reject" => ("observation", &r.target_key),
        Row::ForgetRule(r) => {
            let [_, Row::ForgetReceipt(receipt)] = transaction.rows.as_slice() else {
                return Err(error("INVALID_RECORD", "missing hard forget receipt"));
            };
            let (_, _, revisions) = erasable::effects(conn, r, &receipt.co_witness_occurrences)?;
            for id in &receipt.co_witness_occurrences {
                let payload = serde_json::json!({"forget_id":r.forget_id,"occurrence_id":id});
                conn.execute("INSERT INTO projection_outbox(tx_seq,event_kind,object_id,payload_json) VALUES(?,'forget',?,?)",params![seq,id,canonical(&payload)?]).map_err(sql)?;
            }
            for revision in revisions {
                let payload = serde_json::json!({"forget_id":r.forget_id,"revision_id":revision});
                conn.execute("INSERT INTO projection_outbox(tx_seq,event_kind,object_id,payload_json) VALUES(?,'forget',?,?)",params![seq,revision,canonical(&payload)?]).map_err(sql)?;
            }
            ("forget", &r.forget_id)
        }
        Row::ForgetReceipt(r) => {
            for derived in &r.invalidated_derived {
                conn.execute("INSERT INTO projection_outbox(tx_seq,event_kind,object_id,payload_json) VALUES(?,'forget',?,?)", params![seq, derived.id, canonical(derived)?]).map_err(sql)?;
            }
            return Ok(());
        }
        _ => return Ok(()),
    };
    conn.execute(
        "INSERT INTO projection_outbox(tx_seq,event_kind,object_id,payload_json) VALUES(?,?,?,?)",
        params![seq, kind, id, canonical(row)?],
    )
    .map_err(sql)?;
    Ok(())
}
