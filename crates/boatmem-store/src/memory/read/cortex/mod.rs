use super::*;
use rusqlite::TransactionBehavior;
use serde_json::{Value, json};
use std::collections::BTreeSet;
mod edges;
mod observations;

mod tree;
use tree::{Branch, Changes, LEVELS};
mod summarizer;
pub use summarizer::{
    CortexSummarizer, EpisodeSummary, EpisodeTurn, FirstSentence, HttpHighScentSummarizer,
};
mod query;
pub use query::CortexQuery;
const SCHEMA: &str = include_str!("schema.sql");
const TABLES: [&str; 14] = [
    "cortex_pending_edges",
    "cortex_refresh",
    "cortex_binding_support",
    "cortex_bindings",
    "cortex_edges",
    "cortex_read_inputs",
    "cortex_minimal_support",
    "cortex_nodes",
    "cortex_anchor_inputs",
    "cortex_members",
    "cortex_children",
    "cortex_hashes",
    "cortex_pending",
    "cortex_meta",
];
const RULES: &str = "corpus-callosum/v3";
#[derive(Debug, Clone, Default)]
pub struct CortexSyncPolicy {
    pub allow_local_erasable: bool,
    pub episode_size: usize,
    pub external_allow_namespaces: BTreeSet<String>,
}
impl CortexSyncPolicy {
    fn size(&self) -> Result<usize> {
        let size = if self.episode_size == 0 {
            16
        } else {
            self.episode_size
        };
        require(
            (4..=64).contains(&size),
            "episode_size must be between 4 and 64",
        )?;
        Ok(size)
    }
}
fn occurrence(r: &SearchReader<'_>, id: &str) -> Result<Stamped<RecordOccurrence>> {
    indexed::one(
        r.conn,
        indexed::OCCURRENCE,
        "WHERE occurrence_id=? AND created_seq<=?",
        params![id, r.watermark().known_seq],
    )?
    .ok_or_else(|| error("NOT_FOUND", "occurrence"))
}
#[cfg(unix)]
fn tighten_sidecar_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(path, mode.clone()).map_err(|e| error("STORAGE", e))?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        match std::fs::set_permissions(&p, mode.clone()) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(error("STORAGE", e)),
        }
    }
    Ok(())
}

fn db_open(path: &Path, write: bool) -> Result<Connection> {
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    #[cfg(unix)]
    if write {
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(error("STORAGE", e)),
        }
    }
    let db = Connection::open_with_flags(path, flags).map_err(sql)?;
    db.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(sql)?;
    // Check identity before changing journal mode, including for aliases/hard links to the ledger.
    let names = erasable::strings(
        &db,
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        [],
    )?;
    require(
        names.iter().all(|n| n.starts_with("cortex_")),
        "path is not a cortex database",
    )?;
    #[cfg(unix)]
    if write {
        tighten_sidecar_permissions(path)?;
    }
    let mode: String = db
        .query_row(
            if write {
                "PRAGMA journal_mode=WAL"
            } else {
                "PRAGMA journal_mode"
            },
            [],
            |r| r.get(0),
        )
        .map_err(sql)?;
    require(mode.eq_ignore_ascii_case("wal"), "cortex requires WAL")?;
    #[cfg(unix)]
    if write {
        tighten_sidecar_permissions(path)?;
    }
    db.execute_batch("PRAGMA secure_delete=ON; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY; PRAGMA trusted_schema=OFF;").map_err(sql)?;
    Ok(db)
}
#[derive(Debug)]
struct Meta {
    store: String,
    root: String,
    seq: u64,
    barrier: u64,
    rules: String,
    version: u64,
    tree: String,
    policy: CortexSyncPolicy,
    model: String,
    prompt: String,
    external: bool,
}
impl Meta {
    fn valid_rules(&self) -> Result<bool> {
        Ok(self.version == 4
            && self.rules == rules(&self.model, &self.prompt, self.external, &self.policy)?)
    }
}
fn meta(db: &Connection) -> Result<Option<Meta>> {
    db.query_row(
        "SELECT store_id,ledger_root,compiled_through_seq,forget_watermark,ruleset_version,
                schema_version,tree_root_hash,allow_local_erasable,episode_size,external_allow_namespaces,
                model_version,prompt_sha256,external FROM cortex_meta WHERE singleton=1",
        [],
        |r| {
            let namespaces: String = r.get(9)?;
            let policy = CortexSyncPolicy {
                allow_local_erasable: r.get(7)?,
                episode_size: r.get(8)?,
                external_allow_namespaces: serde_json::from_str(&namespaces).map_err(|e|
                    rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
                )?,
            };
            Ok(Meta {
                store: r.get(0)?, root: r.get(1)?, seq: r.get(2)?, barrier: r.get(3)?,
                rules: r.get(4)?, version: r.get(5)?, tree: r.get(6)?, policy,
                model: r.get(10)?, prompt: r.get(11)?, external: r.get(12)?,
            })
        },
    ).optional().map_err(sql)
}
fn manifest(db: &Connection) -> Result<Vec<String>> {
    erasable::strings(
        db,
        "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY name",
        [],
    )
}
fn schema_db() -> Result<Connection> {
    let db = Connection::open_in_memory().map_err(sql)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;")
        .map_err(sql)?;
    db.execute_batch(SCHEMA).map_err(sql)?;
    Ok(db)
}
fn rules(model: &str, prompt: &str, external: bool, policy: &CortexSyncPolicy) -> Result<String> {
    let empty = BTreeSet::new();
    let allow = if external {
        &policy.external_allow_namespaces
    } else {
        &empty
    };
    Ok(format!(
        "{RULES}/{}",
        sha256(&canonical(&(
            model,
            prompt,
            external,
            policy.allow_local_erasable,
            policy.size()?,
            allow
        ))?)
    ))
}
impl Store {
    pub fn cortex_sync(&self, path: &Path) -> Result<Value> {
        self.cortex_sync_with(path, &FirstSentence)
    }
    pub fn cortex_sync_with(&self, path: &Path, model: &dyn CortexSummarizer) -> Result<Value> {
        self.cortex_sync_with_policy(path, model, &CortexSyncPolicy::default())
    }
    pub fn cortex_sync_with_policy(
        &self,
        path: &Path,
        model: &dyn CortexSummarizer,
        policy: &CortexSyncPolicy,
    ) -> Result<Value> {
        policy.size()?;
        let mut db = db_open(path, true)?;
        let _guard = self.erasure_lock_shared()?;
        loop {
            // A failed checkpoint must be retried before any outbound call, including on restart.
            let data_version = |db: &Connection| {
                db.query_row("PRAGMA data_version", [], |row| row.get::<_, u64>(0))
                    .map_err(sql)
            };
            let version = data_version(&db)?;
            // This marker commits atomically with a scrub. A crash or a pinned reader
            // must never turn the next zero-delta sync into an erasure acknowledgement.
            let marker: u32 = db
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .map_err(sql)?;
            let legacy_erasure =
                marker == 0 && meta(&db).ok().flatten().is_some_and(|m| m.barrier > 0);
            let checkpointed =
                marker == 1 || (marker == 0 && model.is_external()) || legacy_erasure;
            if checkpointed {
                checkpoint(&db, true)?;
            }
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql)?;
            if data_version(&tx)? != version {
                continue;
            }
            let (receipt, scrubbed) = self.with_packet_snapshot(i64::MAX, Known::Latest, |r| {
                let (report, scrubbed) = sync_snapshot(&tx, r, model, policy, checkpointed)?;
                let next = if scrubbed { 1 } else { 2 };
                if marker != next {
                    tx.pragma_update(None, "user_version", next).map_err(sql)?;
                }
                tx.commit().map_err(sql)?;
                Ok((report, scrubbed))
            })?;
            let mut status = checkpoint(&db, scrubbed)?;
            if receipt.is_some() && scrubbed && status == "complete" {
                db.pragma_update(None, "user_version", 2).map_err(sql)?;
                status = checkpoint(&db, false)?;
            }
            if let Some(mut report) = receipt {
                report["checkpoint"] = json!(status);
                return Ok(report);
            }
            // Re-pin L2 after the durable scrub in case another sync advanced the sidecar.
        }
    }
    pub fn cortex_verify(&self, path: &Path) -> Result<Value> {
        self.cortex_verify_with(path, &FirstSentence)
    }
    pub fn cortex_verify_with(&self, path: &Path, model: &dyn CortexSummarizer) -> Result<Value> {
        let _guard = self.erasure_lock_shared()?;
        let mut side = db_open(path, false)?;
        let db = side.transaction().map_err(sql)?;
        let report =
            self.with_packet_snapshot(i64::MAX, Known::Latest, |r| verify_snapshot(&db, r, model))?;
        // A scrub transaction can commit while an older WAL reader still pins the
        // original pages. Logical replay alone cannot certify physical erasure.
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        match std::fs::metadata(wal) {
            Ok(file) => require(
                file.len() == 0,
                "cortex WAL is still present; retry sync after readers drain",
            )?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(error("STORAGE", e)),
        }
        Ok(report)
    }
}
fn checkpoint(db: &Connection, strict: bool) -> Result<&'static str> {
    let busy: i64 = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
        .map_err(sql)?;
    require(
        !strict || busy == 0,
        "cortex WAL checkpoint busy; retry sync",
    )?;
    Ok(if busy == 0 { "complete" } else { "busy" })
}
fn verify_snapshot(
    db: &Connection,
    r: &SearchReader<'_>,
    model: &dyn CortexSummarizer,
) -> Result<Value> {
    let m = meta(db)?.ok_or_else(|| error("INVALID_CORTEX", "missing metadata"))?;
    let view = r.watermark();
    require(
        m.store == view.store_id
            && m.root == view.snapshot_root
            && m.seq == view.known_seq
            && m.barrier == r.disclosure_seq()?
            && m.valid_rules()?,
        "cortex watermark or version mismatch",
    )?;
    let reference = schema_db()?;
    require(
        manifest(&reference)? == manifest(db)?,
        "cortex schema mismatch",
    )?;
    let stored = tree::StoredSummaries { db, meta: &m };
    let replay: &dyn CortexSummarizer = if !m.external
        && m.model == FirstSentence.model_version()
        && m.prompt == FirstSentence.prompt_sha256()
    {
        &FirstSentence
    } else if !model.is_external()
        && !m.external
        && model.model_version() == m.model
        && model.prompt_sha256() == m.prompt
    {
        model
    } else {
        &stored
    };
    let expected = compile(&reference, r, 0, None, replay, &m.policy)?;
    require(m.tree == expected.root, "cortex root mismatch")?;
    for table in TABLES.iter().filter(|&&t| t != "cortex_meta") {
        verify_table(table, db, &reference)?;
    }
    Ok(
        json!({"verified":true,"tree_root_hash":m.tree,"compiled_through_seq":m.seq,"forget_watermark":m.barrier}),
    )
}
fn sync_snapshot(
    tx: &Connection,
    r: &SearchReader<'_>,
    model: &dyn CortexSummarizer,
    policy: &CortexSyncPolicy,
    checkpointed: bool,
) -> Result<(Option<Value>, bool)> {
    let compatible = manifest(tx)? == manifest(&schema_db()?)?;
    // Old layouts may have a different set of columns. Protect the store identity
    // whenever that column exists, even when the remaining schema needs a rebuild.
    if tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('cortex_meta') WHERE name='store_id')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(sql)?
    {
        let ids = erasable::strings(tx, "SELECT DISTINCT store_id FROM cortex_meta", [])?;
        require(
            ids.iter().all(|id| id == &r.watermark().store_id),
            "cortex store_id mismatch",
        )?;
    }
    let old = if compatible { meta(tx)? } else { None };
    let view = r.watermark();
    let version = rules(
        model.model_version(),
        &model.prompt_sha256(),
        model.is_external(),
        policy,
    )?;
    let rebuild = match &old {
        Some(m) if m.valid_rules()? && m.rules == version && m.seq <= view.known_seq => {
            r.root_at(m.seq)? != m.root
        }
        _ => true,
    };
    let barrier = r.disclosure_seq()?;
    let mut changed = None;
    let mut scrubbed = false;
    if !rebuild && let Some(m) = &old {
        if m.seq==view.known_seq && m.barrier==barrier && !tx.query_row("SELECT EXISTS(SELECT 1 FROM cortex_pending UNION ALL SELECT 1 FROM cortex_refresh UNION ALL SELECT 1 FROM cortex_pending_edges)",[],|row|row.get::<_,bool>(0)).map_err(sql)? {
            return Ok((Some(json!({"rebuilt":false,"tree_root_hash":m.tree,"compiled_through_seq":m.seq,"forget_watermark":barrier,"recomputed_nodes":0,"skipped_erasable_count":0,"external_llm_skipped_erasable_count":0})),false));
        }
        let delta = prepare_delta(
            tx,
            r,
            m.seq,
            !model.is_external() && policy.allow_local_erasable,
        )?;
        // A previously dropped node can still have pages in an ordinary busy WAL.
        scrubbed = delta.scrubbed || r.hard_forget_seq()? > m.barrier;
        changed = Some(delta.observations);
        if model.is_external() && (delta.removed || (scrubbed && !checkpointed)) {
            return Ok((None, scrubbed));
        }
    }
    // Replacing the whole schema or policy also needs a durable scrub before HTTP.
    if model.is_external() && rebuild {
        let populated: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name GLOB 'cortex_*')",
                [],
                |row| row.get(0),
            )
            .map_err(sql)?;
        if populated && (!compatible || tx.query_row("SELECT EXISTS(SELECT 1 FROM cortex_nodes UNION ALL SELECT 1 FROM cortex_members)", [], |row|row.get::<_,bool>(0)).map_err(sql)?) {
            reset_schema(tx)?;
            tx.execute("INSERT INTO cortex_meta VALUES(1,?,'',0,0,'pending',0,'',0,16,'[]','','',0)", [&view.store_id]).map_err(sql)?;
            return Ok((None,true));
        }
    }
    if rebuild {
        scrubbed = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='cortex_nodes')",
                [],
                |row| row.get(0),
            )
            .map_err(sql)?;
        reset_schema(tx)?;
    }
    let after = old.as_ref().filter(|_| !rebuild).map_or(0, |m| m.seq);
    let result = compile(tx, r, after, changed.as_deref(), model, policy)?;
    if rebuild || after != view.known_seq {
        tx.execute(
            "INSERT OR REPLACE INTO cortex_meta VALUES(1,?,?,?,?,?,4,?,?,?,?,?,?,?)",
            params![
                view.store_id,
                view.snapshot_root,
                view.known_seq,
                barrier,
                version,
                result.root,
                policy.allow_local_erasable,
                policy.size()?,
                serde_json::to_string(&policy.external_allow_namespaces)
                    .map_err(|e| error("JSON", e))?,
                model.model_version(),
                model.prompt_sha256(),
                model.is_external()
            ],
        )
        .map_err(sql)?;
    }
    Ok((
        Some(json!({
            "rebuilt":rebuild,"tree_root_hash":result.root,"compiled_through_seq":view.known_seq,
            "forget_watermark":barrier,"recomputed_nodes":result.nodes,"skipped_erasable_count":result.skipped,"external_llm_skipped_erasable_count":result.external_skipped
        })),
        scrubbed,
    ))
}
fn mark_branches(db: &Connection, id: &str) -> Result<()> {
    for (level, col) in ["leaf", "week", "month"].iter().enumerate() {
        db.execute(&format!("INSERT OR IGNORE INTO cortex_pending(node_id,level) SELECT {col},? FROM cortex_members WHERE occurrence_id=?"),params![level+1,id]).map_err(sql)?;
    }
    Ok(())
}
// Changing from a singleton revision to a multi-turn revision (or back) can
// regroup the surviving singleton's episode even when it occupies a different day.
fn singleton_branch(db: &Connection, revision: &str) -> Result<()> {
    let members = erasable::strings(
        db,
        "SELECT occurrence_id FROM cortex_members WHERE revision_id=? LIMIT 2",
        [revision],
    )?;
    if let [id] = members.as_slice() {
        mark_branches(db, id)?;
    }
    Ok(())
}
struct PreparedDelta {
    removed: bool,
    scrubbed: bool,
    observations: Vec<String>,
}
fn prepare_delta(
    db: &Connection,
    r: &SearchReader<'_>,
    after: u64,
    allow_erasable: bool,
) -> Result<PreparedDelta> {
    let mut candidates = BTreeSet::new();
    let mut revisions = changed_revisions(r, after)?;
    changed_anchors(db, r, after, &mut candidates, &mut revisions)?;
    let mut aliases: BTreeSet<_> = erasable::strings(r.conn,"SELECT alias_id FROM entity_aliases WHERE created_seq>?1 UNION SELECT json_extract(payload,'$.target_kind.alias.alias_id') FROM entity_retractions WHERE created_seq>?1 AND json_type(payload,'$.target_kind.alias.alias_id')='text'",[after])?.into_iter().collect();
    // Ordinary rebucketing also replaces physical rows. Only a visibility withdrawal
    // (including a newly intersecting historical fingerprint) needs a durable scrub.
    let withdrawal=!revisions.is_empty() || r.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM forget_rules WHERE created_seq>?1 UNION ALL SELECT 1 FROM projection_outbox WHERE tx_seq>?1 AND event_kind='retraction')").map_err(sql)?.query_row([after],|row|row.get::<_,bool>(0)).map_err(sql)?;
    let observations = observations::affected(r, after, &revisions)?;
    for rev in revisions {
        candidates.extend(erasable::strings(db,"SELECT occurrence_id FROM cortex_members WHERE revision_id=?1 UNION SELECT occurrence_id FROM cortex_binding_support WHERE kind='source_revision' AND id=?1",[&rev])?);
        aliases.extend(erasable::strings(r.conn,"SELECT alias_id FROM entity_aliases WHERE json_extract(payload,'$.basis_anchor_id') IN (SELECT anchor_id FROM anchors WHERE revision_id=?)",[rev])?);
    }
    for alias in aliases {
        let (scope,entity):(String,String)=r.conn.query_row("SELECT json_extract(payload,'$.scope'),entity_id FROM entity_aliases WHERE alias_id=?",[alias],|r|Ok((r.get(0)?,r.get(1)?))).map_err(sql)?;
        edges::changed_entity(db, &scope, &entity)?;
    }
    candidates.extend(erasable::strings(r.conn,"SELECT occurrence_id FROM occurrence_entities WHERE created_seq>?1 UNION SELECT b.occurrence_id FROM entity_retractions e JOIN occurrence_entities b ON b.binding_id=json_extract(e.payload,'$.target_kind.binding.binding_id') WHERE e.created_seq>?1",[after])?);
    let mut visible = VisibleTurns::default();
    let mut removed = false;
    for id in &observations {
        let node = sha256(&canonical(&("L0", "observation", id))?);
        removed |= db
            .execute("DELETE FROM cortex_nodes WHERE node_id=?", [node])
            .map_err(sql)?
            > 0;
    }
    for id in candidates {
        if !db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM cortex_members WHERE occurrence_id=?)",
                [&id],
                |r| r.get::<_, bool>(0),
            )
            .map_err(sql)?
        {
            continue;
        }
        let o = occurrence(r, &id)?.value;
        let retained = visible.contains(r, &o.revision_id, &id)?;
        if retained {
            let old = erasable::strings(
                db,
                "SELECT binding_id FROM cortex_bindings WHERE occurrence_id=? ORDER BY binding_id",
                [&id],
            )?;
            let mut current: Vec<_> = r
                .cortex_bindings(&id, allow_erasable)?
                .into_iter()
                .map(|b| b.value.binding_id)
                .collect();
            current.sort();
            if current == old {
                continue;
            }
            db.execute("INSERT OR IGNORE INTO cortex_refresh VALUES(?)", [&id])
                .map_err(sql)?;
        }
        edges::changed_member(db, &id)?;
        let old_entities = edges::member_entities(db, &id)?;
        let scope: String = db
            .query_row(
                "SELECT scope FROM cortex_members WHERE occurrence_id=?",
                [&id],
                |r| r.get(0),
            )
            .map_err(sql)?;
        db.execute("DELETE FROM cortex_nodes WHERE (layer='L1_edge' OR (layer='L0' AND NOT ?1)) AND node_id IN (SELECT node_id FROM cortex_read_inputs WHERE input_kind='occurrence' AND input_id=?2)",params![retained,id]).map_err(sql)?;
        let branches: [String; 3] = db
            .query_row(
                "SELECT leaf,week,month FROM cortex_members WHERE occurrence_id=?",
                [&id],
                |row| Ok([row.get(0)?, row.get(1)?, row.get(2)?]),
            )
            .map_err(sql)?;
        // Drop summaries that contain the changed input before an external call.
        // Other episodes can retain their model choices if their membership still matches.
        let episodes=db.execute("DELETE FROM cortex_nodes WHERE level='episode_leaf' AND node_id IN (SELECT node_id FROM cortex_read_inputs WHERE input_kind='occurrence' AND input_id=?)",[&id]).map_err(sql)?;
        db.execute("DELETE FROM cortex_children WHERE parent=? AND NOT EXISTS(SELECT 1 FROM cortex_nodes WHERE node_id=child)",[&branches[0]]).map_err(sql)?;
        for (i, branch) in branches.iter().enumerate() {
            db.execute(
                "INSERT INTO cortex_pending VALUES(?,?,?) ON CONFLICT(node_id) DO UPDATE SET old_episodes=old_episodes+excluded.old_episodes",
                params![branch, i + 1,if i==0 {episodes} else {0}],
            )
            .map_err(sql)?;
            db.execute("DELETE FROM cortex_nodes WHERE node_id=?", [branch])
                .map_err(sql)?;
        }
        db.execute("DELETE FROM cortex_members WHERE occurrence_id=?", [id])
            .map_err(sql)?;
        singleton_branch(db, &o.revision_id)?;
        for entity in old_entities {
            edges::changed_entity(db, &scope, &entity)?;
        }
        removed = true;
    }
    removed |= db.execute("DELETE FROM cortex_nodes WHERE node_id IN (SELECT node_id FROM cortex_edges JOIN cortex_pending_edges p ON p.occurrence_id=dst_id)",[]).map_err(sql)?>0;
    Ok(PreparedDelta {
        removed,
        scrubbed: removed && withdrawal,
        observations,
    })
}
fn reset_schema(db: &Connection) -> Result<()> {
    db.execute_batch("DROP VIEW IF EXISTS cortex_member_inputs")
        .map_err(sql)?;
    for name in TABLES {
        db.execute_batch(&format!("DROP TABLE IF EXISTS {name}"))
            .map_err(sql)?;
    }
    let rest = erasable::strings(
        db,
        "SELECT name FROM sqlite_schema WHERE type='table' AND name GLOB 'cortex_*'",
        [],
    )?;
    for name in rest {
        db.execute_batch(&format!("DROP TABLE \"{}\"", name.replace('"', "\"\"")))
            .map_err(sql)?;
    }
    db.execute_batch(SCHEMA).map_err(sql)
}
// Compare every stored field, dependency and support against a fresh in-memory L2 replay.
fn verify_table(table: &str, db: &Connection, reference: &Connection) -> Result<()> {
    let columns = erasable::strings(
        db,
        "SELECT name FROM pragma_table_info(?) ORDER BY cid",
        [table],
    )?;
    let select = format!("SELECT * FROM {table} ORDER BY {}", columns.join(","));
    let mut actual = db.prepare(&select).map_err(sql)?;
    let mut expected = reference.prepare(&select).map_err(sql)?;
    let mut a = actual.query([]).map_err(sql)?;
    let mut b = expected.query([]).map_err(sql)?;
    loop {
        match (a.next().map_err(sql)?, b.next().map_err(sql)?) {
            (None, None) => return Ok(()),
            (Some(actual), Some(expected)) => {
                for i in 0..columns.len() {
                    require(
                        actual.get_ref(i).map_err(sql)? == expected.get_ref(i).map_err(sql)?,
                        "cortex replay field mismatch",
                    )?;
                }
            }
            _ => return Err(error("INVALID_CORTEX", "cortex replay row count mismatch")),
        }
    }
}

struct Compiled {
    root: String,
    nodes: usize,
    skipped: usize,
    external_skipped: usize,
}
// The outbox covers revision-wide erasures. Fingerprints can also hide an interior
// anchor of an otherwise surviving revision, including anchors created after a rule.
fn changed_revisions(r: &SearchReader<'_>, after: u64) -> Result<BTreeSet<String>> {
    let mut revisions = BTreeSet::new();
    if r.hard_forget_seq()? > after {
        revisions.extend(erasable::strings(r.conn,
            "SELECT revision_id FROM source_revisions WHERE blob_sha256 IN (SELECT sha256 FROM erasable_payloads WHERE erased_seq>?)",
            [after],
        )?);
        revisions.extend(erasable::strings(r.conn,"SELECT object_id FROM projection_outbox WHERE tx_seq>? AND event_kind='forget' AND json_type(payload_json,'$.revision_id')='text'",[after])?);
    }
    if !r
        .conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE kind='retraction')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(sql)?
    {
        return Ok(revisions);
    }
    revisions.extend(erasable::strings(r.conn,"WITH retracted(payload) AS (SELECT payload_json FROM events WHERE kind='retraction' AND tx_seq>?1)
        SELECT json_extract(payload,'$.target.revision_id') FROM retracted WHERE json_type(payload,'$.target.revision_id')='text'
        UNION SELECT revision_id FROM anchors WHERE anchor_id IN (SELECT json_extract(payload,'$.target.anchor_id') FROM retracted)
        UNION SELECT a.revision_id FROM retracted r JOIN events e ON e.decision_key=json_extract(r.payload,'$.target.decision_key') AND e.generation=json_extract(r.payload,'$.target.generation') JOIN event_evidence ee USING(event_id) JOIN anchors a USING(anchor_id)
        UNION SELECT a.revision_id FROM event_evidence ee JOIN anchors a USING(anchor_id) JOIN events e USING(event_id) WHERE ee.tx_seq>?1 AND EXISTS(SELECT 1 FROM events t WHERE t.kind='retraction' AND json_extract(t.payload_json,'$.target.decision_key')=e.decision_key AND json_extract(t.payload_json,'$.target.generation')=e.generation)",[after])?);
    Ok(revisions)
}

// Maintain fingerprint -> turn intersections independently of minimal citations.
// Only eligible members can enter this index, and their physical deletion cascades.
fn changed_anchors(
    db: &Connection,
    r: &SearchReader<'_>,
    after: u64,
    candidates: &mut BTreeSet<String>,
    revisions: &mut BTreeSet<String>,
) -> Result<()> {
    let mut stm=r.conn.prepare_cached("SELECT j.value -> '$.record' FROM transactions t,json_each(t.rows_json) j WHERE t.tx_seq>? AND j.value ->> '$.table'='anchor'").map_err(sql)?;
    let mut rows = stm.query([after]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let anchor: Anchor = strict_json(row.get::<_, String>(0).map_err(sql)?.as_bytes())?;
        db.execute("INSERT OR IGNORE INTO cortex_anchor_inputs SELECT ?1,occurrence_id FROM cortex_members WHERE revision_id=?2 AND start_byte<?3 AND end_byte>?4",params![anchor.quote_sha256,anchor.revision_id,anchor.end_byte,anchor.start_byte]).map_err(sql)?;
        if r.forgotten(None, None, Some(&anchor.quote_sha256))?
            .is_some()
        {
            revisions.insert(anchor.revision_id);
            candidates.extend(erasable::strings(
                db,
                "SELECT occurrence_id FROM cortex_anchor_inputs WHERE fingerprint=?",
                [anchor.quote_sha256],
            )?);
        }
    }
    if r.hard_forget_seq()? > after {
        let fingerprints = erasable::strings(
            r.conn,
            "SELECT fingerprint_sha256 FROM forget_rules WHERE created_seq>?1 AND mode='hard_forget' AND fingerprint_sha256 IS NOT NULL \
             UNION SELECT target_key FROM forget_rules WHERE created_seq>?1 AND mode='hard_forget' AND target_kind='fingerprint' \
             UNION SELECT sha256 FROM erasable_payloads WHERE erased_seq>?1",
            [after],
        )?;
        for fp in fingerprints {
            revisions.extend(erasable::strings(r.conn,"SELECT revision_id FROM anchors WHERE quote_sha256=?1 UNION SELECT revision_id FROM record_occurrences WHERE json_extract(occurrence_json,'$.quote_sha256')=?1",[&fp])?);
            candidates.extend(erasable::strings(
                db,
                "SELECT occurrence_id FROM cortex_anchor_inputs WHERE fingerprint=?",
                [fp],
            )?);
        }
    }
    Ok(())
}
#[derive(Default)]
struct VisibleTurns(BTreeMap<String, std::rc::Rc<BTreeSet<String>>>);
impl VisibleTurns {
    fn revision(&mut self, r: &SearchReader<'_>, revision: &str) -> Result<&BTreeSet<String>> {
        if !self.0.contains_key(revision) {
            self.0
                .insert(revision.to_string(), r.visible_occurrences(revision)?);
        }
        Ok(self.0[revision].as_ref())
    }
    fn contains(&mut self, r: &SearchReader<'_>, revision: &str, id: &str) -> Result<bool> {
        Ok(self.revision(r, revision)?.contains(id))
    }
}
fn compile(
    db: &Connection,
    r: &SearchReader<'_>,
    after: u64,
    changed_observations: Option<&[String]>,
    model: &dyn CortexSummarizer,
    policy: &CortexSyncPolicy,
) -> Result<Compiled> {
    let mut dirty: BTreeMap<Branch, Changes> = BTreeMap::new();
    let mut skipped = 0;
    let mut candidates: BTreeSet<String> = erasable::strings(
        r.conn,
        "SELECT occurrence_id FROM record_occurrences WHERE created_seq>? AND created_seq<=?",
        params![after, r.watermark().known_seq],
    )?
    .into_iter()
    .collect();
    candidates.extend(erasable::strings(
        db,
        "SELECT occurrence_id FROM cortex_refresh",
        [],
    )?);
    db.execute("DELETE FROM cortex_refresh", []).map_err(sql)?;
    // At the unbounded compilation date every ledger event is effective. In the
    // absence of erasures and tombstones every canonical occurrence is visible.
    let simple = r.hard_forget_seq()? == 0
        && !r
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE kind='retraction')",
                [],
                |row| row.get::<_, bool>(0),
            )
            .map_err(sql)?;
    let mut visible_turns = VisibleTurns::default();
    type RevisionMetadata = (String, String, u64, u64, bool, bool);
    let mut revision_metadata = BTreeMap::<String, RevisionMetadata>::new();
    for id in candidates {
        let row = occurrence(r, &id)?;
        let o = row.value;
        let (scope, source, source_seq, revision_seq, erasable, erased) = if let Some(meta) =
            revision_metadata.get(&o.revision_id)
        {
            meta.clone()
        } else {
            let meta:RevisionMetadata=r.conn.prepare_cached(
            "SELECT s.namespace,s.source_id,s.created_seq,r.created_seq,e.sha256 IS NOT NULL,e.erased_seq IS NOT NULL
             FROM source_revisions r JOIN sources s USING(source_id) LEFT JOIN erasable_payloads e ON e.sha256=r.blob_sha256 WHERE revision_id=?"
        ).map_err(sql)?.query_row([&o.revision_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).map_err(sql)?;
            revision_metadata.insert(o.revision_id.clone(), meta.clone());
            meta
        };
        let excluded = erasable && (model.is_external() || !policy.allow_local_erasable || erased);
        if excluded {
            skipped += 1;
        }
        let visible = !excluded && (simple || visible_turns.contains(r, &o.revision_id, &id)?);
        if !visible {
            continue;
        }
        let bindings =
            r.cortex_bindings(&id, !model.is_external() && policy.allow_local_erasable)?;
        let path = Branch::path(&scope, &o, &bindings)?;
        let ids = [path[0].id()?, path[1].id()?, path[2].id()?];
        singleton_branch(db, &o.revision_id)?;
        db.execute(
            "INSERT INTO cortex_members VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                id,
                o.revision_id,
                o.start_byte,
                o.end_byte,
                revision_seq,
                source,
                source_seq,
                sha256(source.as_bytes()),
                row.seq,
                o.observed_utc_us,
                ids[0],
                ids[1],
                ids[2],
                scope,
                path[0].topic
            ],
        )
        .map_err(sql)?;
        db.execute(
            "INSERT OR IGNORE INTO cortex_anchor_inputs VALUES(?,?)",
            params![o.quote_sha256, id],
        )
        .map_err(sql)?;
        for fp in erasable::strings(
            r.conn,
            "SELECT DISTINCT quote_sha256 FROM anchors WHERE revision_id=? AND start_byte<? AND end_byte>?",
            params![o.revision_id, o.end_byte, o.start_byte],
        )? {
            db.execute(
                "INSERT OR IGNORE INTO cortex_anchor_inputs VALUES(?,?)",
                params![fp, id],
            )
            .map_err(sql)?;
        }
        for entity in bindings
            .iter()
            .map(|b| &b.value.entity_id)
            .collect::<BTreeSet<_>>()
        {
            if after > 0 && !entity.starts_with("topic:") && !entity.starts_with("session:") {
                edges::changed_entity(db, &scope, entity)?;
            }
        }
        for b in bindings {
            for anchor in std::iter::once(&b.value.span_anchor_id).chain(&b.value.basis_anchor_ids)
            {
                for (kind, input, seq, family) in r.anchor_dependencies(anchor)? {
                    db.execute(
                        "INSERT OR IGNORE INTO cortex_binding_support VALUES(?,?,?,?,?)",
                        params![id, kind, input, seq, family],
                    )
                    .map_err(sql)?;
                }
            }
            db.execute(
                "INSERT INTO cortex_bindings VALUES(?,?,?,?,?)",
                params![
                    id,
                    b.value.binding_id,
                    b.value.entity_id,
                    enum_value(b.value.role)?,
                    b.seq
                ],
            )
            .map_err(sql)?;
        }
        for pair in ids.windows(2) {
            db.execute(
                "INSERT OR IGNORE INTO cortex_children VALUES(?,?)",
                params![pair[0], pair[1]],
            )
            .map_err(sql)?;
        }
        for b in path {
            dirty.entry(b).or_default().inserted.push(id.clone());
        }
        if after > 0 {
            edges::changed_member(db, &id)?;
        } else {
            edges::schedule(db, &id)?;
        }
    }
    let mut months = BTreeSet::new();
    // Recover only the paths pruned by a committed scrub, including after a restart.
    let mut pruned_nodes = 0;
    let mut old_episodes = BTreeMap::new();
    for (i, column) in ["leaf", "week", "month"].iter().enumerate() {
        for id in erasable::strings(
            db,
            "SELECT node_id FROM cortex_pending WHERE level=?",
            [i + 1],
        )? {
            let episodes: usize = db
                .query_row(
                    "SELECT old_episodes FROM cortex_pending WHERE node_id=?",
                    [&id],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            if i == 2 {
                months.insert(id.clone());
            }
            let member: Option<String> = db
                .query_row(
                    &format!("SELECT occurrence_id FROM cortex_members WHERE {column}=? LIMIT 1"),
                    [&id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql)?;
            if let Some(member) = member {
                let o = occurrence(r, &member)?.value;
                let scope:String=r.conn.query_row("SELECT namespace FROM sources JOIN source_revisions USING(source_id) WHERE revision_id=?",[&o.revision_id],|row|row.get(0)).map_err(sql)?;
                let branch = Branch::path(
                    &scope,
                    &o,
                    &r.cortex_bindings(
                        &member,
                        !model.is_external() && policy.allow_local_erasable,
                    )?,
                )?[i]
                    .clone();
                require(branch.id()? == id, "invalid pending branch")?;
                if episodes > 0 {
                    old_episodes.insert(id, episodes);
                }
                dirty.entry(branch).or_default().pruned = true;
            } else {
                pruned_nodes += 1 + episodes;
                db.execute("DELETE FROM cortex_children WHERE child=?", [id])
                    .map_err(sql)?;
            }
        }
    }
    db.execute("DELETE FROM cortex_pending", []).map_err(sql)?;
    let mut nodes = dirty.len() + pruned_nodes;
    let external_skipped = if model.is_external() { skipped } else { 0 };
    for (branch, delta) in dirty {
        if branch.level == 1 {
            nodes += tree::rebuild_episodes(db, r, &branch, model, policy)?
                .max(*old_episodes.get(&branch.id()?).unwrap_or(&0));
        }
        if branch.level == 3 {
            months.insert(branch.id()?);
        }
        tree::rebuild_node(db, &branch, delta, model)?;
    }
    if after == 0 || after < r.watermark().known_seq {
        edges::refresh(db, r, !model.is_external() && policy.allow_local_erasable)?;
        if changed_observations.is_none_or(|ids| !ids.is_empty()) {
            observations::rebuild(
                db,
                r,
                !model.is_external() && policy.allow_local_erasable,
                changed_observations,
            )?;
        }
    }
    let additional_roots = erasable::strings(
        db,
        "SELECT node_hash FROM cortex_nodes WHERE layer IN ('L1_edge','L0') ORDER BY layer,node_id",
        [],
    )?;
    Ok(Compiled {
        root: sha256(&canonical(&(
            tree::update_roots(db, months)?,
            additional_roots,
        ))?),
        nodes,
        skipped,
        external_skipped,
    })
}

impl SearchReader<'_> {
    fn anchor_dependencies(
        &self,
        anchor: &str,
    ) -> Result<Vec<(&'static str, String, u64, String)>> {
        let (seq,rev,rev_seq,source,source_seq):(u64,String,u64,String,u64)=self.conn.prepare_cached("SELECT a.created_seq,r.revision_id,r.created_seq,s.source_id,s.created_seq FROM anchors a JOIN source_revisions r USING(revision_id) JOIN sources s USING(source_id) WHERE anchor_id=?").map_err(sql)?.query_row([anchor],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?))).map_err(sql)?;
        let family = sha256(source.as_bytes());
        Ok(vec![
            ("anchor", anchor.into(), seq, family.clone()),
            ("source_revision", rev, rev_seq, family.clone()),
            ("source", source, source_seq, family),
        ])
    }
    fn encrypted_anchor(&self, id: &str) -> Result<bool> {
        self.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM anchors JOIN source_revisions USING(revision_id) JOIN erasable_payloads ON sha256=blob_sha256 WHERE anchor_id=?)").map_err(sql)?.query_row([id],|row|row.get(0)).map_err(sql)
    }
    fn cortex_bindings(
        &self,
        id: &str,
        allow_erasable: bool,
    ) -> Result<Vec<Stamped<OccurrenceEntity>>> {
        let mut work = usize::MAX;
        self.cortex_bindings_with_budget(id, allow_erasable, &mut work)
    }
    fn cortex_bindings_with_budget(
        &self,
        id: &str,
        allow_erasable: bool,
        work: &mut usize,
    ) -> Result<Vec<Stamped<OccurrenceEntity>>> {
        let mut out = Vec::new();
        for b in self.bindings(id, work)? {
            let mut allowed = true;
            if !allow_erasable {
                for a in std::iter::once(&b.value.span_anchor_id).chain(&b.value.basis_anchor_ids) {
                    if self.encrypted_anchor(a)? {
                        allowed = false;
                        break;
                    }
                }
            }
            if allowed {
                out.push(b);
            }
        }
        Ok(out)
    }
}
