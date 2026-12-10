use super::*;
use crate::indexed::{self, ANCHOR, OCCURRENCE};
use rusqlite::OptionalExtension;

pub(crate) const ITEM: &str = "SELECT created_seq,payload_json FROM memory_items";
const UPDATE_ID: &str = "json_extract(payload_json,'$.record.update_id')";
pub(crate) const COMMITMENT_JSON: &str = "json_object('item_id',item_id,'promisor_entity_id',promisor_entity_id,'promisee_entity_id',promisee_entity_id,'matter_key',matter_key,'condition_text',condition_text,'due_utc_us',CAST(due_utc_us AS TEXT),'fulfillment_status',fulfillment_status,'status_anchor_id',status_anchor_id)";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RememberInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<MemoryItem>,
    #[serde(default)]
    pub evidence: Vec<ItemEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commitment: Option<Commitment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commitment_update: Option<CommitmentUpdate>,
    #[serde(default)]
    pub edges: Vec<MemoryEdge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case_skill: Option<CaseSkill>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RememberReceipt {
    pub item_id: String,
    pub tx_seq: u64,
    pub tx_root: String,
}

impl Store {
    pub fn remember(&self, wall: i64, input: RememberInput) -> Result<RememberReceipt> {
        self.remember_with_options(wall, input, true)
    }

    pub fn remember_with_options(
        &self,
        wall: i64,
        input: RememberInput,
        erasable: bool,
    ) -> Result<RememberReceipt> {
        self.write(|conn, ledger| {
            erasable::require_v5(&ledger.meta)?;
            let id = match (&input.item, &input.commitment_update) {
                (Some(item), None) => item.item_id.clone(),
                (None, Some(update)) => update.item_id.clone(),
                _ => {
                    return Err(error(
                        "INVALID_RECORD",
                        "choose one memory item or commitment update",
                    ));
                }
            };
            require(
                input
                    .commitment
                    .as_ref()
                    .is_none_or(|v| input.item.is_some() && v.item_id == id)
                    && input.case_skill.as_ref().is_none_or(|v| v.item_id == id)
                    && input.evidence.iter().all(|v| v.item_id == id)
                    && input.edges.iter().all(|v| v.from_id == id || v.to_id == id),
                "remember attachments must reference the item being written",
            )?;
            ensure_indexes(conn)?;
            let previous = match &input.commitment_update {
                Some(update) => update_by_id(conn, &update.update_id)?,
                None => None,
            };
            let rows: Vec<_> = input
                .item
                .into_iter()
                .map(Row::MemoryItem)
                .chain(input.evidence.into_iter().map(Row::ItemEvidence))
                .chain(input.commitment.into_iter().map(Row::Commitment))
                .chain(
                    input
                        .commitment_update
                        .into_iter()
                        .map(Row::CommitmentUpdate),
                )
                .chain(input.case_skill.into_iter().map(Row::CaseSkill))
                .chain(input.edges.into_iter().map(Row::MemoryEdge))
                .collect();
            // Match a retried update in the representation used by its original writer.
            let seal = previous
                .as_ref()
                .map_or(erasable, |(_, update)| update.body_blob_sha256.is_some());
            let (rows, payloads) = derived::prepare(conn, ledger.seq(), rows, seal)?;
            if let Some((seq, _)) = previous {
                reject_forgotten(conn, &id)?;
                let original: Vec<u8> = conn
                    .query_row(
                        "SELECT rows_json FROM transactions WHERE tx_seq=?",
                        [seq],
                        |r| r.get(0),
                    )
                    .map_err(sql)?;
                require(
                    strict_json::<Vec<Row>>(&original)?
                        .iter()
                        .filter(|r| !matches!(r, Row::ErasableBlob(_)))
                        .eq(rows.iter().filter(|r| !matches!(r, Row::ErasableBlob(_)))),
                    "commitment update ID already used",
                )?;
                return Ok(RememberReceipt {
                    item_id: id,
                    tx_seq: seq,
                    tx_root: root_at(conn, seq)?,
                });
            }
            let tx = payloads.commit(conn, ledger, wall, rows)?;
            Ok(RememberReceipt {
                item_id: id,
                tx_seq: tx.tx_seq,
                tx_root: tx.tx_root,
            })
        })
    }

    pub fn import_memories(&self, wall: i64, rows: Vec<Row>) -> Result<u64> {
        self.import_memories_with_options(wall, rows, false)
    }

    pub fn import_memories_with_options(
        &self,
        wall: i64,
        rows: Vec<Row>,
        erasable: bool,
    ) -> Result<u64> {
        self.write(|conn, ledger| {
            erasable::require_v5(&ledger.meta)?;
            if rows.is_empty() {
                return Ok(ledger.seq());
            }
            require(
                rows.iter().all(|row| {
                    matches!(
                        row,
                        Row::MemoryItem(_)
                            | Row::ItemEvidence(_)
                            | Row::Commitment(_)
                            | Row::CommitmentUpdate(_)
                            | Row::MemoryEdge(_)
                            | Row::CaseSkill(_)
                    )
                }),
                "import-memories accepts only working memory rows",
            )?;
            ensure_indexes(conn)?;
            let (rows, payloads) = derived::prepare(conn, ledger.seq(), rows, erasable)?;
            Ok(payloads.commit(conn, ledger, wall, rows)?.tx_seq)
        })
    }

    pub fn audit_retract_memory(&self, wall: i64, rule: ForgetRule) -> Result<Transaction> {
        require(
            rule.mode == "audit_retract",
            "audit retraction requires audit_retract mode",
        )?;
        self.append(wall, vec![Row::ForgetRule(rule)], &BTreeMap::new())
    }
}

// Keep the P1 schema digest valid. These optional, non-unique indexes only affect query plans.
const P2_INDEXES: &[(&str, &str)] = &[
    (
        "p2_memory_occurred",
        "ON memory_items(occurred_from_utc_us DESC,created_seq DESC,item_id) WHERE status<>'forgotten'",
    ),
    (
        "p2_memory_outbox_item",
        "ON projection_outbox(object_id,tx_seq,outbox_seq) WHERE event_kind='memory_item'",
    ),
    (
        "p2_memory_update_id",
        "ON projection_outbox(json_extract(payload_json,'$.record.update_id')) WHERE event_kind='memory_item' AND json_extract(payload_json,'$.table')='commitment_update'",
    ),
    (
        "p2_memory_body",
        "ON memory_items(body_blob_sha256) WHERE body_blob_sha256 IS NOT NULL",
    ),
    (
        "p2_memory_input_blob",
        "ON memory_items(json_extract(payload_json,'$.input_blob_sha256')) WHERE json_extract(payload_json,'$.input_blob_sha256') IS NOT NULL",
    ),
    (
        "p2_memory_created",
        "ON memory_items(created_seq DESC,item_id)",
    ),
    (
        "p2_commitments_promisee",
        "ON commitments(promisee_entity_id)",
    ),
];

const P3_INDEXES: &[(&str, &str)] = &[
    (
        "p3_observations_recent",
        "ON observations(created_seq DESC,observation_id) WHERE status<>'invalidated'",
    ),
    (
        "p3_observations_scope",
        "ON observations(scope,created_seq DESC,observation_id) WHERE status<>'invalidated'",
    ),
    (
        "p3_observations_kind",
        "ON observations(kind,created_seq DESC,observation_id) WHERE status<>'invalidated'",
    ),
];

pub(crate) fn ensure_reflection_indexes(conn: &Connection) -> Result<()> {
    let initialized: bool = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='p3_observations_kind')",
        )
        .map_err(sql)?
        .query_row([], |r| r.get(0))
        .map_err(sql)?;
    if !initialized {
        for (name, definition) in P3_INDEXES {
            conn.execute_batch(&format!("CREATE INDEX IF NOT EXISTS {name} {definition}"))
                .map_err(sql)?;
        }
    }
    Ok(())
}

pub(crate) fn ensure_indexes(conn: &Connection) -> Result<()> {
    let names: Vec<_> = P2_INDEXES.iter().map(|(name, _)| *name).collect();
    let names = serde_json::to_string(&names).map_err(|e| error("INVALID_JSON", e))?;
    let existing: usize = conn.prepare_cached(
        "SELECT COUNT(*) FROM sqlite_schema WHERE type='index' AND name IN (SELECT value FROM json_each(?))",
    ).map_err(sql)?.query_row([names], |row| row.get(0)).map_err(sql)?;
    if existing != P2_INDEXES.len() {
        for (name, definition) in P2_INDEXES {
            conn.execute_batch(&format!("CREATE INDEX IF NOT EXISTS {name} {definition}"))
                .map_err(sql)?;
        }
    }
    Ok(())
}

pub(crate) fn recognized_index(name: &str, sql: &str) -> bool {
    P2_INDEXES
        .iter()
        .chain(P3_INDEXES)
        .any(|(index, definition)| {
            *index == name && sql == format!("CREATE INDEX {index} {definition}")
        })
}

pub(crate) fn reject_forgotten(conn: &Connection, id: &str) -> Result<()> {
    let rule: Option<String> = conn.prepare_cached("SELECT forget_id FROM derived_invalidations WHERE derived_kind='memory_item' AND derived_id=? ORDER BY created_seq DESC LIMIT 1").map_err(sql)?
        .query_row([id], |r| r.get(0)).optional().map_err(sql)?;
    match rule {
        Some(rule) => Err(error("FORGOTTEN", rule)),
        None => Ok(()),
    }
}

fn update_by_id(conn: &Connection, id: &str) -> Result<Option<(u64, CommitmentUpdate)>> {
    let row = indexed::one::<Row>(
        conn,
        "SELECT tx_seq,payload_json FROM projection_outbox",
        &format!(
            "WHERE event_kind='memory_item' AND json_extract(payload_json,'$.table')='commitment_update' AND {UPDATE_ID}=?"
        ),
        [id],
    )?;
    row.map(|row| match row.value {
        Row::CommitmentUpdate(update) => Ok((row.seq, update)),
        _ => Err(error("MATERIALIZED_MISMATCH", "commitment update outbox")),
    })
    .transpose()
}

pub(super) fn seed_item(conn: &Connection, ledger: &mut Ledger, id: &str) -> Result<()> {
    reject_forgotten(conn, id)?;
    if !ledger.memory_items.contains_key(id)
        && let Some(item) = indexed::one(conn, ITEM, "WHERE item_id=?", [id])?
    {
        ledger.memory_items.insert(id.into(), item);
    }
    Ok(())
}

pub(super) fn seed_anchor(conn: &Connection, ledger: &mut Ledger, id: &str) -> Result<()> {
    if !ledger.anchors.contains_key(id)
        && let Some(row) = indexed::one::<Anchor>(conn, ANCHOR, "WHERE anchor_id=?", [id])?
    {
        reject_evidence(conn, &row.value.revision_id, None, None)?;
        ledger.anchors.insert(id.to_owned(), row);
    }
    Ok(())
}

pub(super) fn reject_evidence(
    conn: &Connection,
    revision: &str,
    occurrence: Option<&str>,
    digest: Option<&str>,
) -> Result<()> {
    if let Some(rule) = erasable::forgotten(conn, 5, Some(revision), occurrence, digest)? {
        return Err(error("FORGOTTEN", rule));
    }
    Ok(())
}

fn seed_commitment(conn: &Connection, ledger: &mut Ledger, id: &str) -> Result<()> {
    seed_item(conn, ledger, id)?;
    if !ledger.commitments.contains_key(id)
        && let Some(row) = indexed::one(
            conn,
            &format!("SELECT created_seq,{COMMITMENT_JSON} FROM commitments"),
            "WHERE item_id=?",
            [id],
        )?
    {
        ledger.commitments.insert(id.into(), row);
    }
    Ok(())
}

pub(crate) fn seed_dependencies(conn: &Connection, ledger: &mut Ledger, row: &Row) -> Result<()> {
    match row {
        Row::MemoryItem(item) => {
            seed_item(conn, ledger, &item.item_id)?;
            for digest in item.body_blob_sha256.iter().chain(&item.input_blob_sha256) {
                let forgotten = conn.prepare_cached("SELECT json_extract(p.payload_json,'$.forget_id') FROM source_revisions r JOIN projection_outbox p ON p.object_id=r.revision_id WHERE r.blob_sha256=? AND p.event_kind='forget' AND json_type(p.payload_json,'$.revision_id')='text' LIMIT 1").map_err(sql)?
                    .query_row([digest], |r| r.get::<_,String>(0)).optional().map_err(sql)?;
                if let Some(rule) =
                    forgotten.or(erasable::forgotten(conn, 5, None, None, Some(digest))?)
                {
                    return Err(error("FORGOTTEN", rule));
                }
                indexed::read_blob_meta(conn, ledger, digest)?;
            }
        }
        Row::ItemEvidence(evidence) => {
            seed_item(conn, ledger, &evidence.item_id)?;
            if let Some(id) = &evidence.anchor_id {
                seed_anchor(conn, ledger, id)?;
            }
            if let Some(id) = &evidence.occurrence_id
                && let Some(row) = indexed::one::<RecordOccurrence>(
                    conn,
                    OCCURRENCE,
                    "WHERE occurrence_id=?",
                    [id],
                )?
            {
                reject_evidence(
                    conn,
                    &row.value.revision_id,
                    Some(id),
                    Some(&row.value.quote_sha256),
                )?;
                ledger.record_occurrences.insert(id.clone(), row);
            }
        }
        Row::Commitment(v) => {
            seed_commitment(conn, ledger, &v.item_id)?;
            if let Some(id) = &v.status_anchor_id {
                seed_anchor(conn, ledger, id)?;
            }
        }
        Row::CommitmentUpdate(v) => {
            seed_commitment(conn, ledger, &v.item_id)?;
            if let Some(id) = &v.status_anchor_id {
                seed_anchor(conn, ledger, id)?;
            }
            require(
                update_by_id(conn, &v.update_id)?.is_none(),
                "duplicate commitment update ID",
            )?;
        }
        Row::MemoryEdge(edge) => {
            seed_item(conn, ledger, &edge.from_id)?;
            seed_item(conn, ledger, &edge.to_id)?;
            if let Some(anchor) = &edge.basis_anchor_id {
                seed_anchor(conn, ledger, anchor)?;
            }
        }
        Row::ForgetRule(rule) if rule.target_kind == "memory_item" => {
            // Hard-forgetting an already invisible target still records a valid receipt.
            if let Some(item) = indexed::one(conn, ITEM, "WHERE item_id=?", [&rule.target_key])? {
                ledger.memory_items.insert(rule.target_key.clone(), item);
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn add_input(
    conn: &Connection,
    seq: u64,
    item_id: &str,
    kind: &str,
    id: &str,
) -> Result<()> {
    let table = match kind {
        "memory_item" => ("memory_items", "item_id"),
        "anchor" => ("anchors", "anchor_id"),
        "occurrence" => ("record_occurrences", "occurrence_id"),
        _ => unreachable!("invalid evidence kind"),
    };
    let statement = format!(
        "INSERT INTO derivation_inputs SELECT 'memory_item',?,?,?,created_seq,? FROM {} WHERE {}=? ON CONFLICT DO NOTHING",
        table.0, table.1
    );
    conn.prepare_cached(&statement)
        .map_err(sql)?
        .execute(params![item_id, kind, id, seq, id])
        .map_err(sql)?;
    Ok(())
}

pub(crate) fn materialize(conn: &Connection, seq: u64, row: &Row) -> Result<()> {
    match row {
        Row::MemoryItem(v) => {
            conn.prepare_cached(
                "INSERT INTO memory_items VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            )
            .map_err(sql)?
            .execute(params![
                v.item_id,
                enum_value(v.kind)?,
                v.subject_key,
                v.scope,
                v.title,
                v.body_text,
                v.body_blob_sha256,
                enum_value(v.epistemic_level)?,
                enum_value(v.date_precision)?,
                v.occurred_from_utc_us,
                v.occurred_to_utc_us,
                v.valid_from_utc_us,
                v.valid_to_utc_us,
                v.expires_utc_us,
                v.author,
                enum_value(v.status)?,
                canonical(v)?,
                seq
            ])
            .map_err(sql)?;
        }
        Row::ItemEvidence(v) => {
            conn.prepare_cached(
                "INSERT INTO item_evidence VALUES(?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            )
            .map_err(sql)?
            .execute(params![
                v.item_id,
                v.anchor_id,
                v.occurrence_id,
                enum_value(v.role)?,
                v.source_family_hash,
                seq
            ])
            .map_err(sql)?;
            for (kind, id) in v.inputs() {
                add_input(conn, seq, &v.item_id, kind, id)?;
            }
        }
        Row::Commitment(v) => {
            conn.prepare_cached("INSERT INTO commitments VALUES(?,?,?,?,?,?,?,?,?)")
                .map_err(sql)?
                .execute(params![
                    v.item_id,
                    v.promisor_entity_id,
                    v.promisee_entity_id,
                    v.matter_key,
                    v.condition_text,
                    v.due_utc_us,
                    enum_value(v.fulfillment_status)?,
                    v.status_anchor_id,
                    seq
                ])
                .map_err(sql)?;
            if let Some(id) = &v.status_anchor_id {
                add_input(conn, seq, &v.item_id, "anchor", id)?;
            }
        }
        Row::CommitmentUpdate(v) => {
            let status = enum_value(v.fulfillment_status)?;
            conn.prepare_cached("UPDATE commitments SET fulfillment_status=?1, condition_text=CASE WHEN ?6 THEN NULL ELSE COALESCE(?2,condition_text) END, due_utc_us=COALESCE(?3,due_utc_us), status_anchor_id=CASE WHEN fulfillment_status<>?1 OR ?4 IS NOT NULL THEN ?4 ELSE status_anchor_id END WHERE item_id=?5").map_err(sql)?.execute(params![status,v.condition_text,v.due_utc_us,v.status_anchor_id,v.item_id,v.body_blob_sha256.is_some()]).map_err(sql)?;
            if let Some(id) = &v.status_anchor_id {
                add_input(conn, seq, &v.item_id, "anchor", id)?;
            }
        }
        Row::MemoryEdge(v) => {
            conn.prepare_cached("INSERT INTO memory_edges VALUES(?,?,?,?,?,?,?,?,NULL,?,?,?,?)")
                .map_err(sql)?
                .execute(params![
                    v.edge_id,
                    v.from_id,
                    v.to_id,
                    enum_value(v.edge_kind)?,
                    v.scope,
                    v.valid_from_utc_us,
                    v.valid_to_utc_us,
                    seq,
                    enum_value(v.authority_grade)?,
                    v.basis_anchor_id,
                    v.rationale,
                    canonical(v)?
                ])
                .map_err(sql)?;
            if v.edge_kind == MemoryEdgeKind::EvolvesReplaces {
                conn.prepare_cached("UPDATE memory_items SET status=CASE WHEN status='active' THEN 'superseded' ELSE status END, valid_to_utc_us=CASE WHEN ?1 IS NULL THEN valid_to_utc_us WHEN valid_to_utc_us IS NULL THEN ?1 ELSE MIN(valid_to_utc_us,?1) END WHERE item_id=?2").map_err(sql)?.execute(params![v.valid_from_utc_us,v.to_id]).map_err(sql)?;
            }
        }
        _ => unreachable!("non-memory row"),
    }
    Ok(())
}
