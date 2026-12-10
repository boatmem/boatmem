use super::*;

// Commit only native observation coordinates. Prose, expiration, rejection and conflict
// calibration are resolved from the canonical ledger at packet time.
pub(super) fn rebuild(
    db: &Connection,
    r: &SearchReader<'_>,
    allow_erasable: bool,
    changed: Option<&[String]>,
) -> Result<()> {
    let mut stmt=r.conn.prepare("SELECT observation_id,scope,created_seq,json_extract(payload_json,'$.kind') FROM observations WHERE (?1 IS NULL OR observation_id IN (SELECT value FROM json_each(?1))) AND status='active' AND json_extract(payload_json,'$.kind') IN ('preference','pattern','long_term_instruction') ORDER BY observation_id").map_err(sql)?;
    let mut rows = stmt
        .query([changed.map(|ids| json!(ids).to_string())])
        .map_err(sql)?;
    let mut visible = VisibleTurns::default();
    while let Some(row) = rows.next().map_err(sql)? {
        let id: String = row.get(0).map_err(sql)?;
        let kind: String = row.get(3).map_err(sql)?;
        let node = sha256(&canonical(&("L0", "observation", &id))?);
        let level = if kind == "long_term_instruction" {
            "attributed"
        } else {
            "inferred"
        };
        db.execute("INSERT INTO cortex_nodes VALUES(?1,'L0',?2,?3,'','observation','',?4,NULL,NULL,?5,?6,'plaintext',NULL,'native/v1','','','active')",params![node,kind,row.get::<_,String>(1).map_err(sql)?,row.get::<_,u64>(2).map_err(sql)?,level,canonical(&json!({"observation_id":id}))?]).map_err(sql)?;
        let mut inputs=r.conn.prepare_cached("WITH RECURSIVE deps(kind,id,seq) AS (SELECT 'observation',?1,?2 UNION SELECT d.input_kind,d.input_id,d.input_seq FROM derivation_inputs d JOIN deps ON d.derived_kind=deps.kind AND d.derived_id=deps.id), revs AS (SELECT revision_id FROM record_occurrences JOIN deps ON kind='occurrence' AND occurrence_id=id UNION SELECT revision_id FROM anchors JOIN deps ON kind='anchor' AND anchor_id=id UNION SELECT id FROM deps WHERE kind='source_revision') SELECT kind,id,seq FROM deps UNION SELECT 'source_revision',revision_id,created_seq FROM source_revisions JOIN revs USING(revision_id) UNION SELECT 'source',s.source_id,s.created_seq FROM sources s JOIN source_revisions USING(source_id) JOIN revs USING(revision_id) ORDER BY 1,2").map_err(sql)?;
        let mut deps = inputs
            .query(params![id, row.get::<_, u64>(2).map_err(sql)?])
            .map_err(sql)?;
        while let Some(dep) = deps.next().map_err(sql)? {
            let input: String = dep.get(1).map_err(sql)?;
            db.execute(
                "INSERT INTO cortex_read_inputs VALUES(?,?,?,?,?)",
                params![
                    node,
                    dep.get::<_, String>(0).map_err(sql)?,
                    input,
                    dep.get::<_, u64>(2).map_err(sql)?,
                    sha256(input.as_bytes())
                ],
            )
            .map_err(sql)?;
        }
        if query::visible_inputs(r, db, &node, None, &mut visible, allow_erasable)? {
            tree::seal_node(db, &node)?;
        } else {
            db.execute("DELETE FROM cortex_nodes WHERE node_id=?", [node])
                .map_err(sql)?;
        }
    }
    Ok(())
}

// Start at immutable delta records, then walk canonical dependencies. This also finds
// observations absent from the projection that become eligible after a replacement is withdrawn.
pub(super) fn affected(
    r: &SearchReader<'_>,
    after: u64,
    revisions: &BTreeSet<String>,
) -> Result<Vec<String>> {
    erasable::strings(r.conn,"WITH RECURSIVE
      rev(id) AS (SELECT value FROM json_each(?2) UNION SELECT a.revision_id FROM event_evidence ee JOIN anchors a USING(anchor_id) WHERE ee.tx_seq>?1),
      touched(id) AS (SELECT object_id FROM projection_outbox WHERE tx_seq>?1 AND event_kind IN ('memory_item','observation','forget')
        UNION SELECT occurrence_id FROM record_occurrences JOIN rev ON revision_id=id
        UNION SELECT anchor_id FROM anchors JOIN rev ON revision_id=id UNION SELECT id FROM rev),
      inputs(id) AS (SELECT id FROM touched UNION SELECT to_id FROM memory_edges WHERE edge_kind='evolves_replaces' AND (from_id IN touched OR basis_anchor_id IN touched OR tx_from_seq>?1)
        UNION SELECT derived_id FROM derivation_inputs d JOIN inputs ON d.input_id=inputs.id)
      SELECT observation_id FROM observations WHERE created_seq>?1 OR observation_id IN inputs ORDER BY observation_id",params![after,json!(revisions).to_string()])
}
