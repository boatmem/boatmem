use super::*;

const SCHEMA_V5: &str = include_str!("schema_v5.sql");
fn ddl(prefix: &str) -> &str {
    let start = SCHEMA_V5.find(prefix).expect("evidence DDL");
    SCHEMA_V5[start..].split_once(';').unwrap().0
}

pub(crate) fn coordinates(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='item_evidence_coordinates')",
        [],
        |r| r.get(0),
    )
    .map_err(sql)
}

pub(crate) fn install_index(conn: &Connection) -> Result<()> {
    conn.execute_batch(ddl("CREATE UNIQUE INDEX item_evidence_coordinates"))
        .map_err(sql)
}

pub(crate) fn legacy_through(conn: &Connection) -> Result<Option<u64>> {
    if conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='evidence_legacy_watermark')",
            [],
            |r| r.get(0),
        )
        .map_err(sql)?
    {
        return conn
            .query_row(
                "SELECT through_seq FROM evidence_legacy_watermark",
                [],
                |r| r.get(0),
            )
            .map_err(sql);
    }
    Ok(None)
}

pub(crate) fn recover_coordinates(conn: &Connection) -> Result<()> {
    conn.execute_batch("INSERT OR IGNORE INTO item_evidence SELECT object_id,json_extract(payload_json,'$.record.anchor_id'),json_extract(payload_json,'$.record.occurrence_id'),json_extract(payload_json,'$.record.role'),json_extract(payload_json,'$.record.source_family_hash'),tx_seq FROM projection_outbox WHERE event_kind='memory_item' AND json_extract(payload_json,'$.table')='item_evidence' ORDER BY tx_seq,outbox_seq").map_err(sql)
}

/// Called inside the first new append, after verifying the old schema and head. The schema
/// digest commits the replay boundary. Historical checkpoints retain their original counts.
pub(crate) fn upgrade(conn: &Connection, through: u64) -> Result<()> {
    if coordinates(conn)? {
        return Ok(());
    }
    let triggers = erasable::strings(
        conn,
        "SELECT sql FROM sqlite_schema WHERE type='trigger' AND tbl_name='item_evidence' ORDER BY name",
        [],
    )?;
    conn.execute_batch("ALTER TABLE item_evidence RENAME TO old_item_evidence")
        .map_err(sql)?;
    conn.execute_batch(ddl("CREATE TABLE IF NOT EXISTS item_evidence"))
        .map_err(sql)?;
    conn.execute_batch(
        "INSERT INTO item_evidence SELECT * FROM old_item_evidence; DROP TABLE old_item_evidence",
    )
    .map_err(sql)?;
    install_index(conn)?;
    for trigger in triggers {
        conn.execute_batch(&trigger).map_err(sql)?;
    }
    recover_coordinates(conn)?;
    conn.execute_batch(&format!(
        "CREATE VIEW evidence_legacy_watermark AS SELECT {through} AS through_seq"
    ))
    .map_err(sql)?;
    let digest = checkpoint::schema_digest(conn)?;
    let triggers = erasable::strings(
        conn,
        "SELECT sql FROM sqlite_schema WHERE name IN ('immutable_store_schema_digest_UPDATE','detect_store_schema_digest_UPDATE') ORDER BY name",
        [],
    )?;
    conn.execute_batch("DROP TRIGGER immutable_store_schema_digest_UPDATE; DROP TRIGGER detect_store_schema_digest_UPDATE").map_err(sql)?;
    conn.execute(
        "UPDATE store_schema_digest SET digest=? WHERE singleton=1",
        [digest],
    )
    .map_err(sql)?;
    for trigger in triggers {
        conn.execute_batch(&trigger).map_err(sql)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_family_collision_is_recovered_on_write_with_historical_checkpoints_intact() {
        let temp = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&temp).unwrap();
        let path = temp.join("ledger.db");
        let table = ddl("CREATE TABLE IF NOT EXISTS item_evidence");
        let legacy = SCHEMA_V5
            .replace(
                table,
                &format!(
                    "{},\n    PRIMARY KEY(item_id, source_family_hash, role)\n)",
                    table.strip_suffix("\n)").unwrap()
                ),
            )
            .replace(ddl("CREATE UNIQUE INDEX item_evidence_coordinates"), "");
        let store = Store::init_schema(&path, &legacy).unwrap();
        // Materialize a transaction using the original SQLite family key, including the two
        // distinct rows in the immutable transaction and outbox, as the old writer did.
        let initial=store.write(|c,ledger| {
            let bytes=b"fixture".to_vec();let digest=sha256(&bytes);
            let item: MemoryItem=strict_json(br#"{"item_id":"fixture","kind":"fact","subject_key":"test","scope":"test","title":"Synthetic","body_text":"Sample","epistemic_level":"attributed","date_precision":"unknown","author":"test","status":"active"}"#)?;
            let mut rows=vec![Row::Source(Source{source_id:"source".into(),namespace:"test".into(),upstream_object_id:"test".into()}),Row::Blob(Blob{sha256:digest.clone(),byte_len:bytes.len()}),Row::Revision(Revision{revision_id:"revision".into(),source_id:"source".into(),upstream_version:None,blob_sha256:digest.clone(),media_type:"text/plain".into(),parent_revision_id:None}),Row::MemoryItem(item)];
            for (id,start,end) in [("first",0,3),("second",3,7)] {
                rows.push(Row::Anchor(Anchor{anchor_id:id.into(),revision_id:"revision".into(),start_byte:start,end_byte:end,quote_sha256:sha256(&bytes[start..end])}));
                rows.push(Row::ItemEvidence(ItemEvidence{item_id:"fixture".into(),anchor_id:Some(id.into()),occurrence_id:None,role:ItemEvidenceRole::Primary,source_family_hash:digest.clone()}));
            }
            let tx=ledger.next_transaction(1,rows)?;
            c.execute("INSERT INTO transactions VALUES(?,?,?,?,?,?)",params![tx.tx_seq,tx.wall_utc_us,tx.recorded_utc_us,tx.prev_root,tx.tx_root,canonical(&tx.rows)?]).map_err(sql)?;
            let blobs=BTreeMap::from([(digest,bytes)]);
            for (ordinal,row) in tx.application_rows() {write_row(c,tx.tx_seq,ordinal,row,&blobs)?;checkpoint::emit(c,&tx,row)?;}
            checkpoint::append(c,&tx)?;
            Ok(tx.tx_root)
        }).unwrap();
        let reader = Store::open_read_only(&path).unwrap();
        assert_eq!(reader.verify_store().unwrap().checkpoint.root, initial);
        assert_eq!(
            reader
                .get_memory(1, Known::Seq(1), "fixture")
                .unwrap()
                .item_evidence
                .len(),
            1
        );
        assert!(!coordinates(&reader.read_connection().unwrap()).unwrap());
        store
            .append(
                2,
                vec![Row::Decision(Decision {
                    decision_key: "decision".into(),
                    title: "Synthetic decision".into(),
                    topic_key: "test".into(),
                })],
                &BTreeMap::new(),
            )
            .unwrap();
        assert_eq!(reader.verify_store().unwrap().checkpoint.seq, 2);
        let historical = reader.get_memory(1, Known::Seq(1), "fixture").unwrap();
        assert_eq!(historical.view.snapshot_root, initial);
        assert_eq!(historical.item_evidence.len(), 2);
        std::fs::remove_dir_all(temp).unwrap();
    }
}
