use super::*;
use chrono::{DateTime, Datelike};

#[derive(Clone, Debug, Ord, PartialOrd, Eq, PartialEq)]
pub(super) struct Branch {
    pub level: usize,
    pub scope: String,
    pub topic: String,
    pub bucket: String,
    pub month: String,
}
pub(super) const LEVELS: [&str; 4] = ["episode_leaf", "leaf_day", "week", "month"];
impl Branch {
    pub fn path(
        scope: &str,
        o: &RecordOccurrence,
        bindings: &[Stamped<OccurrenceEntity>],
    ) -> Result<[Self; 3]> {
        let date = o.observed_utc_us.and_then(DateTime::from_timestamp_micros);
        let buckets = date
            .map(|t| {
                [
                    t.format("%Y-%m-%d").to_string(),
                    format!("{:04}-W{:02}", t.iso_week().year(), t.iso_week().week()),
                    t.format("%Y-%m").to_string(),
                ]
            })
            .unwrap_or_else(|| std::array::from_fn(|_| "undated".into()));
        let topic = o
            .topics
            .iter()
            .min()
            .map(String::as_str)
            .or_else(|| {
                bindings
                    .iter()
                    .find_map(|b| b.value.entity_id.strip_prefix("topic:"))
            })
            .unwrap_or("");
        Ok(std::array::from_fn(|level| Self {
            level: level + 1,
            scope: scope.into(),
            topic: topic.into(),
            bucket: buckets[level].clone(),
            month: buckets[2].clone(),
        }))
    }
    pub fn id(&self) -> Result<String> {
        Ok(sha256(&canonical(&(
            &self.scope,
            &self.topic,
            LEVELS[self.level],
            &self.month,
            &self.bucket,
        ))?))
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct Highlight {
    occurrence_id: String,
    text: String,
    start_byte: usize,
    end_byte: usize,
    quote_sha256: String,
}
#[derive(Default, Serialize, Deserialize)]
struct Summary {
    #[serde(skip_serializing_if = "Option::is_none")]
    segment_title: Option<String>,
    occurrence_count: u64,
    #[serde(with = "integer::optional")]
    min_observed_utc_us: Option<i64>,
    #[serde(with = "integer::optional")]
    max_observed_utc_us: Option<i64>,
    speakers: BTreeSet<String>,
    first_occurrence_id: String,
    last_occurrence_id: String,
    key_highlights: Vec<Highlight>,
    open_threads: Vec<String>,
    child_node_ids: Vec<String>,
    leaf_seq_range: [u64; 2],
}

// Reuse only the model's choices during offline verification. Compilation derives every
// coordinate, citation, edge, dependency and hash again from the L2 snapshot.
pub(super) struct StoredSummaries<'a> {
    pub db: &'a Connection,
    pub meta: &'a Meta,
}
impl CortexSummarizer for StoredSummaries<'_> {
    fn model_version(&self) -> &str {
        &self.meta.model
    }
    fn prompt_sha256(&self) -> String {
        self.meta.prompt.clone()
    }
    fn is_external(&self) -> bool {
        self.meta.external
    }
    fn summarize_episode(&self, turns: &[EpisodeTurn]) -> Result<EpisodeSummary> {
        let bytes: Vec<u8> = self.db.query_row("SELECT payload_json FROM cortex_read_inputs JOIN cortex_nodes USING(node_id) WHERE input_kind='occurrence' AND input_id=? AND layer='L1_tree' AND level='episode_leaf'", [&turns[0].occurrence_id], |row| row.get(0)).map_err(sql)?;
        let payload: Summary = strict_json(&bytes)?;
        Ok(EpisodeSummary {
            segment_title: payload.segment_title,
            highlights: payload
                .key_highlights
                .into_iter()
                .map(|h| (h.occurrence_id, h.text))
                .collect(),
        })
    }
}

fn episode(
    r: &SearchReader<'_>,
    db: &Connection,
    ids: &[String],
    model: &dyn CortexSummarizer,
) -> Result<(Summary, String, String)> {
    let mut turns = Vec::with_capacity(ids.len());
    let mut records = BTreeMap::new();
    let mut summary = Summary {
        first_occurrence_id: ids[0].clone(),
        last_occurrence_id: ids[ids.len() - 1].clone(),
        occurrence_count: ids.len() as u64,
        leaf_seq_range: [u64::MAX, 0],
        ..Default::default()
    };
    for id in ids {
        let row = occurrence(r, id)?;
        let o = row.value;
        if model.is_external() {
            let erasable: bool = r.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM source_revisions r JOIN erasable_payloads e ON e.sha256=r.blob_sha256 WHERE r.revision_id=?)").map_err(sql)?.query_row([&o.revision_id], |row| row.get(0)).map_err(sql)?;
            require(
                !erasable,
                "external summarizer cannot receive erasable text",
            )?;
        }
        let bytes = r.blob_for_revision(&o.revision_id)?;
        let text = revision_span(&bytes, o.start_byte, o.end_byte)?;
        require(
            sha256(text.as_bytes()) == o.quote_sha256,
            "invalid occurrence digest",
        )?;
        summary.leaf_seq_range[0] = summary.leaf_seq_range[0].min(row.seq);
        summary.leaf_seq_range[1] = summary.leaf_seq_range[1].max(row.seq);
        if let Some(t) = o.observed_utc_us {
            summary.min_observed_utc_us.get_or_insert(t);
            summary.max_observed_utc_us = Some(t);
        }
        let mut speakers: Vec<_> = o.speaker.iter().cloned().collect();
        if speakers.is_empty() {
            speakers = erasable::strings(
                db,
                "SELECT DISTINCT entity_id FROM cortex_bindings WHERE occurrence_id=? AND role='speaker' ORDER BY entity_id",
                [id],
            )?;
        }
        summary.speakers.extend(speakers.iter().cloned());
        if summary.open_threads.len() < 4
            && matches!(o.stance.as_deref(), Some("open" | "pending" | "unresolved"))
        {
            summary.open_threads.push(id.clone());
        }
        turns.push(EpisodeTurn {
            occurrence_id: id.clone(),
            speaker: speakers.into_iter().next(),
            observed_utc_us: o.observed_utc_us,
            text: text.to_owned(),
        });
        records.insert(id, o);
    }
    let choices = model.summarize_episode(&turns)?.grounded(&turns)?;
    summary.speakers = summary.speakers.into_iter().take(16).collect();
    summary.segment_title = choices.segment_title;
    for (id, text) in choices.highlights {
        let o = &records[&id];
        summary.key_highlights.push(Highlight {
            occurrence_id: id,
            text,
            start_byte: o.start_byte,
            end_byte: o.end_byte,
            quote_sha256: o.quote_sha256.clone(),
        });
    }
    Ok((
        summary,
        model.model_version().to_owned(),
        model.prompt_sha256(),
    ))
}

pub(super) fn rebuild_episodes(
    db: &Connection,
    r: &SearchReader<'_>,
    day: &Branch,
    model: &dyn CortexSummarizer,
    policy: &CortexSyncPolicy,
) -> Result<usize> {
    let parent = day.id()?;
    let mut old: BTreeSet<_> = erasable::strings(
        db,
        "SELECT child FROM cortex_children WHERE parent=?",
        [&parent],
    )?
    .into_iter()
    .collect();
    let mut groups = BTreeMap::<String, Vec<String>>::new();
    let mut stmt=db.prepare("SELECT occurrence_id, coalesce((SELECT min(entity_id) FROM cortex_bindings b WHERE b.occurrence_id=m.occurrence_id AND entity_id GLOB 'session:*'), CASE WHEN EXISTS(SELECT 1 FROM cortex_members x WHERE x.revision_id=m.revision_id AND x.occurrence_id<>m.occurrence_id) THEN 'revision:'||revision_id END,'') FROM cortex_members m WHERE leaf=? ORDER BY observed,seq,occurrence_id").map_err(sql)?;
    let mut rows = stmt.query([&parent]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        groups
            .entry(row.get(1).map_err(sql)?)
            .or_default()
            .push(row.get(0).map_err(sql)?);
    }
    let size = policy.size()?;
    let chunks = groups
        .values()
        .flat_map(|g| g.chunks(size))
        .collect::<Vec<_>>();
    let mut changed = 0;
    for (i, chunk) in chunks.into_iter().enumerate() {
        let branch = Branch {
            level: 0,
            bucket: format!("{}#e{i:04}", day.bucket),
            ..day.clone()
        };
        let id = branch.id()?;
        if old.remove(&id) {
            // Rebound or hidden members have already had their episodes pruned.
            // Remaining occurrences are immutable and ordered by their ledger coordinates.
            let previous = erasable::strings(
                db,
                "SELECT input_id FROM cortex_read_inputs WHERE node_id=? AND input_kind='occurrence' ORDER BY input_id",
                [&id],
            )?;
            if previous.iter().eq(chunk.iter().collect::<BTreeSet<_>>()) {
                continue;
            }
            db.execute("DELETE FROM cortex_nodes WHERE node_id=?", [&id])
                .map_err(sql)?;
        }
        changed += 1;
        let (summary, version, prompt) = episode(r, db, chunk, model)?;
        write_node(db, &branch, &summary, &version, &prompt)?;
        db.execute(
            "INSERT OR IGNORE INTO cortex_children VALUES(?,?)",
            params![id, parent],
        )
        .map_err(sql)?;
        for member in chunk {
            add_input(db, &id, member)?;
        }
        seal_node(db, &id)?;
    }
    changed += old.len();
    for id in old {
        db.execute("DELETE FROM cortex_nodes WHERE node_id=?", [&id])
            .map_err(sql)?;
        db.execute("DELETE FROM cortex_children WHERE child=?", [id])
            .map_err(sql)?;
    }
    Ok(changed)
}
fn parent(db: &Connection, id: &str) -> Result<Summary> {
    let mut stmt=db.prepare_cached("SELECT n.node_id,n.payload_json FROM cortex_children c JOIN cortex_nodes n ON n.node_id=c.child WHERE n.layer='L1_tree' AND c.parent=? ORDER BY n.valid_from_utc_us,length(n.bucket_key),n.bucket_key,n.node_id").map_err(sql)?;
    let mut rows = stmt.query([id]).map_err(sql)?;
    let mut summary = Summary::default();
    let mut last = None;
    while let Some(row) = rows.next().map_err(sql)? {
        let child: Summary = strict_json(&row.get::<_, Vec<u8>>(1).map_err(sql)?)?;
        if summary.child_node_ids.is_empty() {
            summary.first_occurrence_id = child.first_occurrence_id;
            summary.leaf_seq_range = child.leaf_seq_range;
        }
        summary.last_occurrence_id = child.last_occurrence_id;
        if let Some(t) = child.min_observed_utc_us {
            summary.min_observed_utc_us.get_or_insert(t);
        }
        summary.max_observed_utc_us = summary.max_observed_utc_us.max(child.max_observed_utc_us);
        summary.leaf_seq_range[0] = summary.leaf_seq_range[0].min(child.leaf_seq_range[0]);
        summary.leaf_seq_range[1] = summary.leaf_seq_range[1].max(child.leaf_seq_range[1]);
        summary.occurrence_count += child.occurrence_count;
        summary.speakers.extend(child.speakers);
        summary.open_threads.extend(
            child
                .open_threads
                .into_iter()
                .take(4 - summary.open_threads.len()),
        );
        last = child.key_highlights.last().cloned();
        summary.key_highlights.extend(
            child
                .key_highlights
                .into_iter()
                .take(3_usize.saturating_sub(summary.key_highlights.len())),
        );
        summary.child_node_ids.push(row.get(0).map_err(sql)?);
    }
    summary.speakers = summary.speakers.into_iter().take(16).collect();
    if let Some(last) = last
        && !summary
            .key_highlights
            .iter()
            .any(|h| h.occurrence_id == last.occurrence_id)
    {
        summary.key_highlights.push(last);
    }
    Ok(summary)
}
#[derive(Default)]
pub(super) struct Changes {
    pub inserted: Vec<String>,
    pub pruned: bool,
}
pub(super) fn rebuild_node(
    db: &Connection,
    branch: &Branch,
    delta: Changes,
    model: &dyn CortexSummarizer,
) -> Result<()> {
    let id = branch.id()?;
    let column = ["leaf", "week", "month"][branch.level - 1];
    let count = if delta.pruned {
        db.query_row(
            &format!("SELECT count(*) FROM cortex_members WHERE {column}=?"),
            [&id],
            |row| row.get(0),
        )
        .map_err(sql)?
    } else {
        let old:u64=db.query_row("SELECT json_extract(payload_json,'$.occurrence_count') FROM cortex_nodes WHERE layer='L1_tree' AND node_id=?",[&id],|r|r.get(0)).optional().map_err(sql)?.unwrap_or(0);
        old.checked_add(delta.inserted.len() as u64)
            .ok_or_else(|| error("INVALID_CORTEX", "inconsistent segment count"))?
    };
    let summary = parent(db, &id)?;
    require(summary.occurrence_count == count, "inconsistent tree count")?;
    write_node(
        db,
        branch,
        &summary,
        model.model_version(),
        &model.prompt_sha256(),
    )?;
    if delta.pruned {
        db.execute("DELETE FROM cortex_read_inputs WHERE node_id=?", [&id])
            .map_err(sql)?;
        db.execute(&format!("INSERT OR IGNORE INTO cortex_read_inputs SELECT ?1,kind,id,seq,family FROM cortex_member_inputs WHERE {column}=?1"),[&id]).map_err(sql)?;
    } else {
        for input in delta.inserted {
            add_input(db, &id, &input)?;
        }
    }
    seal_node(db, &id)
}
pub(super) fn add_input(db: &Connection, id: &str, input: &str) -> Result<()> {
    db.execute("INSERT OR IGNORE INTO cortex_read_inputs SELECT ?,kind,id,seq,family FROM cortex_member_inputs WHERE occurrence_id=?",params![id,input]).map_err(sql)?;
    Ok(())
}
fn write_node(
    db: &Connection,
    branch: &Branch,
    summary: &Summary,
    version: &str,
    prompt: &str,
) -> Result<()> {
    let id = branch.id()?;
    let level = LEVELS[branch.level];
    db.execute("INSERT INTO cortex_nodes VALUES(?1,'L1_tree','segment',?2,?3,?4,?5,?6,?7,?8,'derived',?9,'plaintext',NULL,?10,?11,?12,'active') ON CONFLICT(node_id) DO UPDATE SET basis_max_seq=excluded.basis_max_seq,valid_from_utc_us=excluded.valid_from_utc_us,valid_to_utc_us=excluded.valid_to_utc_us,payload_json=excluded.payload_json,node_hash=excluded.node_hash",params![id,branch.scope,branch.topic,level,branch.bucket,summary.leaf_seq_range[1],summary.min_observed_utc_us,summary.max_observed_utc_us,canonical(&summary)?,version,prompt,""]).map_err(sql)?;
    db.execute("DELETE FROM cortex_minimal_support WHERE node_id=?", [&id])
        .map_err(sql)?;
    for h in &summary.key_highlights {
        db.execute(
            "INSERT INTO cortex_minimal_support VALUES(?,?,?,?,?,'highlight')",
            params![
                id,
                h.occurrence_id,
                h.start_byte,
                h.end_byte,
                h.quote_sha256
            ],
        )
        .map_err(sql)?;
    }
    Ok(())
}
// Seal after inserting lineage so identical-size substitutions and deleted dependencies
// invalidate the same commitment as a changed title or highlight.
pub(super) fn node_hash(db: &Connection, id: &str) -> Result<String> {
    let (header,payload):(String,Vec<u8>)=db.prepare_cached("SELECT json_array(node_id,layer,kind,scope,target_key,level,bucket_key,basis_max_seq,valid_from_utc_us,valid_to_utc_us,epistemic_level,encryption_mode,key_id,model_version,prompt_sha256,status),payload_json FROM cortex_nodes WHERE node_id=?").map_err(sql)?.query_row([id],|r| Ok((r.get(0)?,r.get(1)?))).map_err(sql)?;
    let inputs = erasable::strings(
        db,
        "SELECT json_array(input_kind,input_id,input_seq,source_family_hash) FROM cortex_read_inputs WHERE node_id=? ORDER BY input_kind,input_id",
        [id],
    )?;
    let children = erasable::strings(
        db,
        "SELECT json_array(c.child,n.node_hash) FROM cortex_children c LEFT JOIN cortex_nodes n ON n.node_id=c.child WHERE c.parent=? ORDER BY c.child",
        [id],
    )?;
    Ok(sha256(&canonical(&(
        header,
        sha256(&payload),
        inputs,
        children,
        erasable::strings(
            db,
            "SELECT json_array(src_kind,src_id,relation,dst_kind,dst_id,weight) FROM cortex_edges WHERE node_id=?",
            [id],
        )?,
    ))?))
}
pub(super) fn seal_node(db: &Connection, id: &str) -> Result<()> {
    db.execute(
        "UPDATE cortex_nodes SET node_hash=? WHERE node_id=?",
        params![node_hash(db, id)?, id],
    )
    .map_err(sql)?;
    Ok(())
}
// A sparse hexadecimal trie commits to the set of month roots without a full-tree scan.
pub(super) fn update_roots(db: &Connection, months: BTreeSet<String>) -> Result<String> {
    let mut prefixes = BTreeSet::new();
    for month in months {
        db.execute("DELETE FROM cortex_hashes WHERE prefix=?", [&month])
            .map_err(sql)?;
        db.execute(
            "INSERT INTO cortex_hashes SELECT node_id,node_hash FROM cortex_nodes WHERE layer='L1_tree' AND node_id=?",
            [&month],
        )
        .map_err(sql)?;
        prefixes.insert(month[..63].to_owned());
    }
    while !prefixes.is_empty() {
        let mut next = BTreeSet::new();
        for p in prefixes {
            let pattern = format!("{p}?");
            let children = erasable::strings(
                db,
                "SELECT prefix||digest FROM cortex_hashes WHERE length(prefix)=?1 AND prefix GLOB ?2 ORDER BY prefix",
                params![p.len() + 1, pattern],
            )?;
            if children.is_empty() {
                db.execute("DELETE FROM cortex_hashes WHERE prefix=?", [&p])
                    .map_err(sql)?;
            } else {
                db.execute(
                    "INSERT OR REPLACE INTO cortex_hashes VALUES(?,?)",
                    params![p, sha256(&canonical(&children)?)],
                )
                .map_err(sql)?;
            }
            if !p.is_empty() {
                next.insert(p[..p.len() - 1].to_owned());
            }
        }
        prefixes = next;
    }
    Ok(db
        .query_row(
            "SELECT digest FROM cortex_hashes WHERE prefix=''",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?
        .unwrap_or_else(|| sha256(b"[]")))
}
