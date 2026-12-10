use super::*;
use std::collections::BTreeSet;

#[derive(Serialize)]
pub struct VerificationReport {
    pub replay: &'static str,
    pub checkpoint: Checkpoint,
    pub shredded_payloads: usize,
}

impl Store {
    pub fn verify_store(&self) -> Result<VerificationReport> {
        let mut conn = self.read_connection()?;
        let tx = conn.transaction().map_err(sql)?;
        let k = resolve(&tx, Known::Latest)?;
        let l = load(&tx, k)?;
        checkpoint::verify_chain(&tx, &l)?;
        let shredded_payloads = if l.meta.schema_version >= 5 {
            compare_materialized(&tx, &l)?;
            verify_payloads(&tx, &l)?
        } else {
            0
        };
        let root = l.root(k)?.to_owned();
        Ok(VerificationReport {
            replay: "pass",
            checkpoint: Checkpoint {
                store_id: l.meta.store_id,
                seq: k,
                root,
            },
            shredded_payloads,
        })
    }
}

fn compare_materialized(conn: &Connection, l: &Ledger) -> Result<()> {
    let mut expected = Connection::open_in_memory().map_err(sql)?;
    expected
        .execute_batch("PRAGMA foreign_keys=OFF")
        .map_err(sql)?;
    let tx = expected.transaction().map_err(sql)?;
    for &table in checkpoint::MATERIALIZED {
        let definition: String = conn
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?",
                [table],
                |r| r.get(0),
            )
            .map_err(sql)?;
        tx.execute_batch(&definition).map_err(sql)?;
    }
    tx.execute_batch("CREATE TABLE materialized_epoch(singleton INTEGER PRIMARY KEY,epoch INTEGER); INSERT INTO materialized_epoch VALUES(1,0); CREATE TABLE materialized_counts(table_name TEXT PRIMARY KEY,row_count INTEGER);").map_err(sql)?;
    checkpoint::install_counters(&tx)?;
    let legacy = evidence_upgrade::legacy_through(conn)?;
    if legacy == Some(0) || legacy.is_none() && evidence_upgrade::coordinates(conn)? {
        evidence_upgrade::install_index(&tx)?;
    } else if legacy.is_some() {
        tx.execute_batch(
            "CREATE UNIQUE INDEX legacy_family ON item_evidence(item_id,source_family_hash,role)",
        )
        .map_err(sql)?;
    }
    let mut bytes = BTreeMap::new();
    for transaction in &l.transactions {
        if legacy.is_some_and(|k| k > 0 && k + 1 == transaction.tx_seq) {
            tx.execute_batch("DROP INDEX legacy_family").map_err(sql)?;
            evidence_upgrade::install_index(&tx)?;
            evidence_upgrade::recover_coordinates(&tx)?;
        }
        if let [Row::ForgetRule(rule), Row::ForgetReceipt(receipt)] = transaction.rows.as_slice() {
            let (keys, derived, _) = erasable::effects(&tx, rule, &receipt.co_witness_occurrences)?;
            if (!receipt.co_witness_occurrences.is_empty()
                && receipt.co_witness_occurrences != erasable::co_witnesses(&tx, rule)?)
                || keys != receipt.destroyed_key_ids
                || derived != receipt.invalidated_derived
            {
                return Err(error(
                    "PAYLOAD_INTEGRITY",
                    "forget receipt disagrees with canonical reverse lineage",
                ));
            }
        }
        for (ordinal, row) in transaction.application_rows() {
            match row {
                Row::Blob(blob) => {
                    bytes.insert(
                        blob.sha256.clone(),
                        erasable::plain_bytes(conn, l.seq(), &blob.sha256)?,
                    );
                }
                Row::ErasableBlob(p) => {
                    tx.execute("INSERT INTO payload_keys VALUES(?,'chacha20poly1305',NULL,'active',?,NULL)",params![p.key_id,transaction.tx_seq]).map_err(sql)?;
                    tx.execute("INSERT INTO erasable_payloads VALUES(?,?,zeroblob(12),zeroblob(1),?,?,?,NULL)",params![p.sha256,p.key_id,p.ciphertext_sha256,p.byte_len,transaction.tx_seq]).map_err(sql)?;
                }
                _ => {}
            }
            write_row(&tx, transaction.tx_seq, ordinal, row, &bytes)?;
            checkpoint::emit(&tx, transaction, row)?;
            if let Row::Candidate(c) = row {
                indexed::index_candidate(&tx, c)?;
            }
            bytes.clear();
        }
        checkpoint::compare_counters(conn, &tx, transaction.tx_seq)?;
    }
    for &table in checkpoint::MATERIALIZED {
        if matches!(table, "payload_keys" | "erasable_payloads") {
            continue;
        }
        let count = tx
            .prepare(&format!("SELECT * FROM {table}"))
            .map_err(sql)?
            .column_count();
        let ordinals = (1..=count)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let query = format!("SELECT * FROM {table} ORDER BY {ordinals}");
        let (mut left, mut right) = (
            conn.prepare(&query).map_err(sql)?,
            tx.prepare(&query).map_err(sql)?,
        );
        let (mut actual, mut expected) =
            (left.query([]).map_err(sql)?, right.query([]).map_err(sql)?);
        loop {
            match (actual.next().map_err(sql)?, expected.next().map_err(sql)?) {
                (None, None) => break,
                (Some(a), Some(b))
                    if (0..count).all(|i| a.get_ref(i).ok() == b.get_ref(i).ok()) => {}
                _ => return Err(error("MATERIALIZED_MISMATCH", table)),
            }
        }
    }
    Ok(())
}

fn verify_payloads(conn: &Connection, l: &Ledger) -> Result<usize> {
    let key_seqs = l
        .forget_receipts
        .values()
        .flat_map(|r| {
            r.value
                .destroyed_key_ids
                .iter()
                .map(move |key| (key, r.seq))
        })
        .collect::<BTreeMap<_, _>>();
    let mut seen = BTreeSet::new();
    for item in l.erasable_blobs.values() {
        let v = &item.value;
        let state=conn.query_row("SELECT p.key_id,p.ciphertext_sha256,p.byte_len,p.created_seq,p.erased_seq,p.ciphertext IS NULL,k.algorithm,k.key_bytes IS NULL,k.status,k.created_seq,k.destroyed_seq FROM erasable_payloads p JOIN payload_keys k USING(key_id) WHERE p.sha256=?",[&v.sha256],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,usize>(2)?,r.get::<_,u64>(3)?,r.get::<_,Option<u64>>(4)?,r.get::<_,bool>(5)?,r.get::<_,String>(6)?,r.get::<_,bool>(7)?,r.get::<_,String>(8)?,r.get::<_,u64>(9)?,r.get::<_,Option<u64>>(10)?))).map_err(sql)?;
        let destroyed = key_seqs.get(&v.key_id).copied();
        if state.0 != v.key_id
            || state.1 != v.ciphertext_sha256
            || state.2 != v.byte_len
            || state.3 != item.seq
            || state.4 != destroyed
            || state.5 != destroyed.is_some()
            || state.6 != "chacha20poly1305"
            || state.7 != destroyed.is_some()
            || state.8
                != if destroyed.is_some() {
                    "destroyed"
                } else {
                    "active"
                }
            || state.9 != item.seq
            || state.10 != destroyed
            || !seen.insert(&v.key_id)
        {
            return Err(error("PAYLOAD_INTEGRITY", &v.sha256));
        }
    }
    for table in ["payload_keys", "erasable_payloads"] {
        let count: usize = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .map_err(sql)?;
        if count != seen.len() {
            return Err(error("PAYLOAD_INTEGRITY", table));
        }
    }
    Ok(key_seqs.len())
}
