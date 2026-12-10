use super::*;
use chrono::{DateTime, Datelike, Timelike};

// A precision bucket can establish order only when it ends before the next starts.
fn interval(o: &RecordOccurrence) -> Option<(i64, i64)> {
    let t = o.observed_utc_us?;
    let dt = DateTime::from_timestamp_micros(t)?;
    let date = dt.date_naive();
    let days = match o.date_precision {
        Some(DatePrecision::Year) => (
            date.with_ordinal(1)?,
            date.with_ordinal(1)?
                .checked_add_months(chrono::Months::new(12))?,
        ),
        Some(DatePrecision::Month) => (
            date.with_day(1)?,
            date.with_day(1)?
                .checked_add_months(chrono::Months::new(1))?,
        ),
        Some(DatePrecision::Day) => (date, date.succ_opt()?),
        Some(DatePrecision::Second) => {
            let lo = dt.with_nanosecond(0)?.timestamp_micros();
            return Some((lo, lo.checked_add(999999)?));
        }
        Some(DatePrecision::Unknown) => return None,
        _ => return Some((t, t)),
    };
    Some((
        days.0.and_hms_opt(0, 0, 0)?.and_utc().timestamp_micros(),
        days.1.and_hms_opt(0, 0, 0)?.and_utc().timestamp_micros() - 1,
    ))
}
struct Member {
    id: String,
    session: String,
    time: Option<(i64, i64)>,
}

const ORDER: &str = "(observed IS NOT NULL,coalesce(observed,0),seq,occurrence_id)";
const HUB: usize = super::super::associations::HUB_DEGREE;

fn topic_neighbor(db: &Connection, id: &str, next: bool) -> Result<Option<String>> {
    let (op, order) = if next { (">", "ASC") } else { ("<", "DESC") };
    db.prepare_cached(&format!("SELECT occurrence_id FROM cortex_members WHERE (scope,topic)=(SELECT scope,topic FROM cortex_members WHERE occurrence_id=?1 AND topic<>'') AND {ORDER} {op} (SELECT observed IS NOT NULL,coalesce(observed,0),seq,occurrence_id FROM cortex_members WHERE occurrence_id=?1) ORDER BY (observed IS NOT NULL) {order},coalesce(observed,0) {order},seq {order},occurrence_id {order} LIMIT 1"))
        .map_err(sql)?.query_row([id], |r|r.get(0)).optional().map_err(sql)
}
pub(super) fn member_entities(db: &Connection, id: &str) -> Result<Vec<String>> {
    erasable::strings(
        db,
        "SELECT DISTINCT entity_id FROM cortex_bindings WHERE occurrence_id=? AND entity_id NOT GLOB 'session:*' AND entity_id NOT GLOB 'topic:*' ORDER BY entity_id",
        [id],
    )
}
fn group(db: &Connection, scope: &str, entity: &str) -> Result<Vec<String>> {
    erasable::strings(db,
        "WITH bounded AS MATERIALIZED (
            SELECT DISTINCT b.occurrence_id FROM cortex_bindings b JOIN cortex_members m USING(occurrence_id)
            WHERE b.entity_id=?1 AND m.scope=?2 LIMIT ?3
        ) SELECT m.occurrence_id FROM bounded JOIN cortex_members m USING(occurrence_id)
        WHERE (SELECT count(*) FROM bounded)<?3 ORDER BY m.observed,m.seq,m.occurrence_id",
        params![entity,scope,HUB])
}
pub(super) fn schedule(db: &Connection, id: &str) -> Result<()> {
    db.execute("INSERT OR IGNORE INTO cortex_pending_edges VALUES(?)", [id])
        .map_err(sql)?;
    Ok(())
}
pub(super) fn changed_entity(db: &Connection, scope: &str, entity: &str) -> Result<()> {
    for id in group(db, scope, entity)? {
        schedule(db, &id)?;
    }
    Ok(())
}
// Schedule incoming chains in both the old and new membership. Only the next topic
// neighbor can acquire a different predecessor. Entity chains are degree-capped.
pub(super) fn changed_member(db: &Connection, id: &str) -> Result<()> {
    schedule(db, id)?;
    if let Some(next) = topic_neighbor(db, id, true)? {
        schedule(db, &next)?;
    }
    let scope: String = db
        .query_row(
            "SELECT scope FROM cortex_members WHERE occurrence_id=?",
            [id],
            |r| r.get(0),
        )
        .map_err(sql)?;
    for entity in member_entities(db, id)? {
        changed_entity(db, &scope, &entity)?;
    }
    Ok(())
}
fn member(db: &Connection, r: &SearchReader<'_>, id: &str) -> Result<Member> {
    Ok(Member{id:id.into(),time:interval(&occurrence(r,id)?.value),session:db.query_row("SELECT coalesce((SELECT min(entity_id) FROM cortex_bindings WHERE occurrence_id=?1 AND entity_id GLOB 'session:*'),'revision:'||revision_id) FROM cortex_members WHERE occurrence_id=?1",[id],|r|r.get(0)).map_err(sql)?})
}
fn incoming(db: &Connection, r: &SearchReader<'_>, dst: &str, allow_erasable: bool) -> Result<()> {
    db.execute("DELETE FROM cortex_nodes WHERE node_id IN (SELECT node_id FROM cortex_edges WHERE dst_id=?)",[dst]).map_err(sql)?;
    let Some((scope, topic)) = db
        .query_row(
            "SELECT scope,topic FROM cortex_members WHERE occurrence_id=?",
            [dst],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(sql)?
    else {
        return Ok(());
    };
    let b = member(db, r, dst)?;
    let edge = |src: &str,
                relation: &str,
                entity: Option<&str>,
                aliases: &[Stamped<EntityAlias>]|
     -> Result<()> {
        let a = member(db, r, src)?;
        if a.session == b.session
            || (relation == "precedes" && !a.time.zip(b.time).is_some_and(|(x, y)| x.1 < y.0))
        {
            return Ok(());
        }
        let id = sha256(&canonical(&("L1_edge", &a.id, relation, &b.id))?);
        let inserted=db.execute("INSERT OR IGNORE INTO cortex_nodes SELECT ?1,'L1_edge','relation',?2,'','edge','',max(seq),NULL,NULL,'derived',?5,'plaintext',NULL,'sparse-chain/v1','','','active' FROM cortex_member_inputs WHERE occurrence_id IN (?3,?4)",params![id,scope,a.id,b.id,canonical(&json!({"entity":entity}))?]).map_err(sql)?;
        if inserted > 0 {
            db.execute(
                "INSERT INTO cortex_edges VALUES(?,'occurrence',?,?,'occurrence',?,1.0)",
                params![id, a.id, relation, b.id],
            )
            .map_err(sql)?;
            tree::add_input(db, &id, &a.id)?;
            tree::add_input(db, &id, &b.id)?;
            for alias in aliases {
                db.execute(
                    "INSERT OR IGNORE INTO cortex_read_inputs VALUES(?,'alias',?,?,?)",
                    params![
                        id,
                        alias.value.alias_id,
                        alias.seq,
                        sha256(alias.value.entity_id.as_bytes())
                    ],
                )
                .map_err(sql)?;
                if let Some(anchor) = &alias.value.basis_anchor_id {
                    for (kind, input, seq, family) in r.anchor_dependencies(anchor)? {
                        db.execute(
                            "INSERT OR IGNORE INTO cortex_read_inputs VALUES(?,?,?,?,?)",
                            params![id, kind, input, seq, family],
                        )
                        .map_err(sql)?;
                    }
                }
            }
            tree::seal_node(db, &id)?;
        }
        Ok(())
    };
    if let Some(prev) = topic_neighbor(db, dst, false)? {
        edge(&prev, "precedes", None, &[])?;
    }
    for entity in member_entities(db, dst)? {
        let ids = group(db, &scope, &entity)?;
        let Some(pos) = ids.iter().position(|id| id == dst) else {
            continue;
        };
        if !r.eligible_entity(&entity, Some(&scope), "")? {
            continue;
        }
        let aliases = r.bridge_aliases(&entity, Some(&scope))?;
        if !allow_erasable {
            let mut protected = false;
            for alias in &aliases {
                if let Some(anchor) = &alias.value.basis_anchor_id
                    && r.encrypted_anchor(anchor)?
                {
                    protected = true;
                    break;
                }
            }
            if protected {
                continue;
            }
        }
        if let Some(prev) = ids[..pos].last() {
            edge(prev, "precedes", Some(&entity), &aliases)?;
        }
        if !topic.is_empty() {
            for prev in ids[..pos].iter().rev() {
                let same: bool = db
                    .query_row(
                        "SELECT topic=? FROM cortex_members WHERE occurrence_id=?",
                        params![topic, prev],
                        |r| r.get(0),
                    )
                    .map_err(sql)?;
                if same {
                    edge(prev, "same_event_candidate", Some(&entity), &aliases)?;
                    break;
                }
            }
        }
    }
    Ok(())
}
pub(super) fn refresh(db: &Connection, r: &SearchReader<'_>, allow_erasable: bool) -> Result<()> {
    for id in erasable::strings(
        db,
        "SELECT occurrence_id FROM cortex_pending_edges ORDER BY occurrence_id",
        [],
    )? {
        incoming(db, r, &id, allow_erasable)?;
    }
    db.execute("DELETE FROM cortex_pending_edges", [])
        .map_err(sql)?;
    Ok(())
}
pub(in crate::memory::read) fn anonymous_entity(label: &str) -> bool {
    let label = label.trim().to_lowercase();
    label
        .split(':')
        .any(|s| s.starts_with("speaker") || s.starts_with("unknown") || s.starts_with("anonymous"))
        || ["待核发言人", "录音参与者", "缺失实名", "实名缺失"]
            .iter()
            .any(|s| label.contains(s))
}

impl SearchReader<'_> {
    pub(in crate::memory::read) fn eligible_entity(
        &self,
        id: &str,
        scope: Option<&str>,
        query: &str,
    ) -> Result<bool> {
        if anonymous_entity(id)
            || id.starts_with("topic:")
            || id.starts_with("session:")
            || query.contains(&id.to_lowercase())
        {
            return Ok(false);
        }
        let aliases = self.bridge_aliases(id, scope)?;
        Ok(!aliases
            .iter()
            .any(|a| query.contains(&a.value.alias_text.to_lowercase()))
            && (aliases.is_empty()
                || aliases
                    .iter()
                    .any(|a| !anonymous_entity(&a.value.alias_text))))
    }
    pub(super) fn bridge_aliases(
        &self,
        id: &str,
        scope: Option<&str>,
    ) -> Result<Vec<Stamped<EntityAlias>>> {
        let view = self.watermark();
        let mut stmt=self.conn.prepare_cached("SELECT a.created_seq,a.payload FROM entity_aliases a WHERE a.entity_id=?1 AND a.created_seq<=?2 AND (?4 IS NULL OR json_extract(a.payload,'$.scope')=?4) AND CAST(json_extract(a.payload,'$.effective_from_utc_us') AS INTEGER)<=?3 AND (json_extract(a.payload,'$.effective_to_utc_us') IS NULL OR CAST(json_extract(a.payload,'$.effective_to_utc_us') AS INTEGER)>?3) AND NOT EXISTS (SELECT 1 FROM entity_retractions er WHERE er.created_seq<=?2 AND CAST(json_extract(er.payload,'$.effective_utc_us') AS INTEGER)<=?3 AND json_extract(er.payload,'$.target_kind.alias.alias_id')=a.alias_id)").map_err(sql)?;
        let mut rows = stmt
            .query(params![id, view.known_seq, view.valid_at_utc_us, scope])
            .map_err(sql)?;
        let mut aliases = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let alias: EntityAlias = strict_json(&row.get::<_, Vec<u8>>(1).map_err(sql)?)?;
            if let Some(anchor) = &alias.basis_anchor_id
                && !self.packet_source_visible("anchor", anchor)?
            {
                continue;
            }
            aliases.push(Stamped {
                seq: row.get(0).map_err(sql)?,
                value: alias,
            });
        }
        Ok(aliases)
    }
}
