use super::*;
use crate::memory::search_documents;
use std::{
    borrow::Cow,
    cell::{OnceCell, RefCell},
    collections::{BTreeSet, VecDeque},
    rc::Rc,
};

const CACHE_BYTES: usize = 4 * 1024 * 1024;
#[derive(Default)]
struct BlobCache {
    entries: VecDeque<(String, Rc<[u8]>)>,
    size: usize,
}
pub struct SearchReader<'a> {
    view: View,
    info: StoreMeta,
    ledger: OnceCell<Ledger>,
    has_forgets: bool,
    visibility_anchors: RefCell<BTreeMap<String, Vec<String>>>,
    pub(crate) conn: &'a Connection,
    store: Option<&'a Store>,
    live_barrier: Option<u64>,
    pub(crate) session_cache: crate::memory::SessionCache,
    cache: RefCell<BlobCache>,
}
impl SearchReader<'_> {
    pub(crate) fn cached_blob(&self, digest: &str) -> bool {
        self.cache
            .borrow()
            .entries
            .iter()
            .any(|(key, _)| key == digest)
    }
    pub fn head_seq(&self) -> Result<u64> {
        resolve(self.conn, Known::Latest)
    }

    /// Invalidates unversioned display caches when a disclosure barrier changes.
    pub fn disclosure_seq(&self) -> Result<u64> {
        if self.info.schema_version < 5 {
            return Ok(0);
        }
        self.conn.query_row("SELECT COALESCE(MAX(created_seq),0) FROM forget_rules WHERE mode IN ('hard_forget','audit_retract')", [], |r| r.get(0)).map_err(sql)
    }

    /// Strict fail-closed barrier triggered only by cryptographic hard_forget rules.
    pub fn hard_forget_seq(&self) -> Result<u64> {
        if self.info.schema_version < 5 {
            return Ok(0);
        }
        self.conn
            .query_row(
                "SELECT COALESCE(MAX(created_seq),0) FROM forget_rules WHERE mode='hard_forget'",
                [],
                |r| r.get(0),
            )
            .map_err(sql)
    }

    /// Identifiers which must also disappear from unversioned external projections.
    pub fn overlay_blocked_keys(&self) -> Result<BTreeSet<String>> {
        let keys = erasable::strings(self.conn, "WITH erased(revision_id) AS (
            SELECT object_id FROM projection_outbox WHERE event_kind='forget' AND json_type(payload_json,'$.revision_id')='text'
        ), hidden_anchors AS (SELECT anchor_id FROM anchors JOIN erased USING(revision_id)),
        hidden_occurrences AS (SELECT * FROM record_occurrences JOIN erased USING(revision_id))
        SELECT target_key FROM forget_rules WHERE mode IN ('hard_forget','audit_retract')
        UNION SELECT derived_id FROM derived_invalidations
        UNION SELECT item_id FROM memory_items WHERE status='forgotten'
        UNION SELECT revision_id FROM erased
        UNION SELECT source_id FROM source_revisions JOIN erased USING(revision_id)
        UNION SELECT anchor_id FROM hidden_anchors
        UNION SELECT occurrence_id FROM hidden_occurrences
        UNION SELECT j.value FROM hidden_occurrences o, json_each(o.occurrence_json,'$.topics') j
        UNION SELECT entity_id FROM occurrence_entities JOIN hidden_occurrences USING(occurrence_id)
        UNION SELECT entity_id FROM entity_aliases WHERE json_extract(payload,'$.basis_anchor_id') IN hidden_anchors
        UNION SELECT json_extract(payload,'$.alias_text') FROM entity_aliases WHERE json_extract(payload,'$.basis_anchor_id') IN hidden_anchors", [])?;
        Ok(keys.into_iter().collect())
    }

    pub fn overlay_basis_disclosable(&self, id: &str) -> Result<bool> {
        self.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM memory_items WHERE item_id=? AND status NOT IN ('forgotten','retracted'))").map_err(sql)?.query_row([id], |r| r.get(0)).map_err(sql)
    }

    pub fn root_at(&self, seq: u64) -> Result<String> {
        root_at(self.conn, seq)
    }
}
impl SearchRead for SearchReader<'_> {
    fn watermark(&self) -> &View {
        &self.view
    }
    fn lock_outbound_disclosure(&self) -> Result<Option<std::fs::File>> {
        let (Some(store), Some(barrier)) = (self.store, self.live_barrier) else {
            return Ok(None);
        };
        let guard = store.erasure_lock_shared()?;
        let live = store.read_connection()?;
        erasable::check_disclosure_since(&live, barrier)?;
        Ok(guard)
    }
    fn metadata(&self) -> &Ledger {
        self.ledger.get_or_init(|| {
            self.read_scope(ReadScope::All)
                .expect("verified search metadata")
        })
    }
    fn blob(&self, digest: &str) -> Result<Rc<[u8]>> {
        let mut cache = self.cache.borrow_mut();
        if let Some(i) = cache.entries.iter().position(|(key, _)| key == digest) {
            let entry = cache.entries.remove(i).expect("cache position");
            let data = entry.1.clone();
            cache.entries.push_front(entry);
            return Ok(data);
        }
        if let Some(id) = self.forgotten(None, None, Some(digest))? {
            return Err(error("FORGOTTEN", id));
        }
        let bytes = erasable::bytes(
            self.conn,
            self.info.schema_version,
            self.view.known_seq,
            digest,
        )?;
        let data: Rc<[u8]> = bytes.into();
        let charge = data.len() + digest.len();
        if charge <= CACHE_BYTES {
            while cache.size + charge > CACHE_BYTES {
                let (key, bytes) = cache.entries.pop_back().expect("nonempty cache");
                cache.size -= key.len() + bytes.len();
            }
            cache.size += charge;
            cache.entries.push_front((digest.into(), data.clone()));
        }
        Ok(data)
    }
    fn scoped(&self, scope: ReadScope<'_>) -> Result<Cow<'_, Ledger>> {
        if self.info.schema_version <= 4 {
            return Ok(Cow::Borrowed(self.metadata()));
        }
        self.read_scope(scope).map(Cow::Owned)
    }
    fn root_at(&self, seq: u64) -> Result<String> {
        self.root_at(seq)
    }
    fn forgotten(
        &self,
        revision: Option<&str>,
        occurrence: Option<&str>,
        fingerprint: Option<&str>,
    ) -> Result<Option<String>> {
        if !self.has_forgets {
            return Ok(None);
        }
        erasable::forgotten(
            self.conn,
            self.info.schema_version,
            revision,
            occurrence,
            fingerprint,
        )
    }
    fn blob_for_revision(&self, id: &str) -> Result<Rc<[u8]>> {
        let digest: String = if self.info.schema_version < 5 {
            self.metadata()
                .revisions
                .get(id)
                .ok_or_else(|| error("NOT_FOUND", "revision"))?
                .value
                .blob_sha256
                .clone()
        } else {
            self.conn.prepare_cached("SELECT blob_sha256 FROM source_revisions WHERE revision_id=? AND created_seq<=?").map_err(sql)?
                .query_row(params![id,self.view.known_seq],|r|r.get(0)).map_err(sql)?
        };
        if let Some(id) = self.forgotten(Some(id), None, Some(&digest))? {
            return Err(error("FORGOTTEN", id));
        }
        self.blob(&digest)
    }
    fn has_explicit_records(&self, revision: &str) -> Result<bool> {
        if self.info.schema_version < 5 {
            return Ok(self
                .metadata()
                .record_occurrences
                .values()
                .any(|o| o.value.revision_id == revision));
        }
        self.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM record_occurrences WHERE revision_id=? AND created_seq<=?)").map_err(sql)?
            .query_row(params![revision,self.view.known_seq],|r|r.get(0)).map_err(sql)
    }
    fn projects_documents(&self) -> bool {
        self.info.schema_version >= 5
    }
    fn memory_documents(
        &self,
        page: DocumentPage<'_>,
    ) -> Result<Vec<SearchDocument<MemorySearchDocument>>> {
        if !self.projects_documents() {
            return Ok(Vec::new());
        }
        search_documents::memory_documents(self.conn, &self.view, page)
    }
    fn memory_content_versions(
        &self,
        doc: &SearchDocument<MemorySearchDocument>,
    ) -> Result<Vec<(u64, MemorySearchDocument)>> {
        search_documents::content_versions(self.conn, self.view.known_seq, doc)
    }
    fn observation_documents(
        &self,
        page: DocumentPage<'_>,
    ) -> Result<Vec<SearchDocument<Observation>>> {
        if !self.projects_documents() {
            return Ok(Vec::new());
        }
        search_documents::observation_documents(self.conn, &self.view, page)
    }
    fn fact_memories(
        &self,
        request: FactMemoryPage<'_>,
    ) -> Result<Vec<SearchDocument<MemorySearchDocument>>> {
        if !self.projects_documents() {
            return Ok(Vec::new());
        }
        search_documents::fact_memories(self.conn, &self.view, request)
    }
    fn small_evidenced_memory_set(&self, limit: usize) -> Result<Option<BTreeSet<String>>> {
        let ids = erasable::strings(
            self.conn,
            "SELECT DISTINCT item_id FROM item_evidence WHERE created_seq<=? AND role<>'counter' LIMIT ?",
            params![self.view.known_seq, limit.saturating_add(1)],
        )?;
        Ok((ids.len() <= limit).then(|| ids.into_iter().collect()))
    }
    fn fact_item_evidence(&self, ids: &BTreeSet<&str>) -> Result<Vec<ItemEvidence>> {
        search_documents::item_evidence(self.conn, self.view.known_seq, ids)
    }
    fn fact_occurrence_scope(&self, occurrence: &RecordOccurrence, scope: &str) -> Result<bool> {
        self.conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sources s JOIN source_revisions r USING(source_id)
            WHERE r.revision_id=? AND s.namespace=?)",
            )
            .map_err(sql)?
            .query_row(params![occurrence.revision_id, scope], |row| row.get(0))
            .map_err(sql)
    }
    fn forget_watermark(&self) -> Result<u64> {
        if !self.has_forgets {
            return Ok(0);
        }
        self.conn
            .prepare_cached(
                "SELECT COALESCE(MAX(created_seq),0) FROM forget_rules WHERE mode='hard_forget'",
            )
            .map_err(sql)?
            .query_row([], |row| row.get(0))
            .map_err(sql)
    }
    fn purged_documents(&self, after: u64) -> Result<Vec<DerivedRef>> {
        if !self.has_forgets {
            return Ok(Vec::new());
        }
        self.conn
            .prepare_cached(
                "SELECT DISTINCT derived_kind,derived_id FROM derived_invalidations
            WHERE derived_kind IN ('memory_item','observation') AND created_seq>?",
            )
            .map_err(sql)?
            .query_map([after], |row| {
                Ok(DerivedRef {
                    kind: row.get(0)?,
                    id: row.get(1)?,
                })
            })
            .map_err(sql)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sql)
    }
    fn purged_revisions(&self, after: u64) -> Result<Vec<String>> {
        if !self.has_forgets {
            return Ok(Vec::new());
        }
        erasable::strings(
            self.conn,
            "SELECT DISTINCT object_id FROM projection_outbox WHERE event_kind='forget' AND json_type(payload_json,'$.revision_id')='text' AND tx_seq>?",
            [after],
        )
    }
}
fn materialized<T: serde::de::DeserializeOwned>(
    conn: &Connection,
    table: &str,
    key: &str,
    k: u64,
) -> Result<BTreeMap<String, Stamped<T>>> {
    let mut statement = conn
        .prepare(&format!(
            "SELECT {key},created_seq,payload FROM {table} WHERE created_seq<=?1"
        ))
        .map_err(sql)?;
    let mut cursor = statement.query([k]).map_err(sql)?;
    let mut entries = BTreeMap::new();
    while let Some(row) = cursor.next().map_err(sql)? {
        let raw: Vec<u8> = row.get(2).map_err(sql)?;
        entries.insert(
            row.get(0).map_err(sql)?,
            Stamped {
                seq: row.get(1).map_err(sql)?,
                value: strict_json(&raw)?,
            },
        );
    }
    Ok(entries)
}
fn verify_materialized<T: PartialEq>(
    entries: &BTreeMap<String, Stamped<T>>,
    id: &str,
    seq: u64,
    value: &T,
) -> Result<()> {
    require(
        entries
            .get(id)
            .is_some_and(|r| r.seq == seq && &r.value == value),
        "identity table differs from authenticated ledger",
    )
}
impl Store {
    pub fn search_facts(
        &self,
        d: i64,
        known: Known,
        index: &Path,
        query: boatmem_search::Query<'_>,
        mode: boatmem_search::QueryMode,
        filters: boatmem_search::FactFilters<'_>,
    ) -> Result<boatmem_search::FactResults> {
        self.search_facts_with_embeddings(d, known, index, query, mode, filters, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search_facts_with_embeddings(
        &self,
        d: i64,
        known: Known,
        index: &Path,
        query: boatmem_search::Query<'_>,
        mode: boatmem_search::QueryMode,
        filters: boatmem_search::FactFilters<'_>,
        client: Option<&boatmem_search::EmbeddingClient>,
    ) -> Result<boatmem_search::FactResults> {
        self.search_facts_with_reranker(d, known, index, query, mode, filters, client, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search_facts_with_reranker(
        &self,
        d: i64,
        known: Known,
        index: &Path,
        query: boatmem_search::Query<'_>,
        mode: boatmem_search::QueryMode,
        filters: boatmem_search::FactFilters<'_>,
        client: Option<&boatmem_search::EmbeddingClient>,
        reranker: Option<&boatmem_search::RerankClient>,
    ) -> Result<boatmem_search::FactResults> {
        self.with_search_snapshot(d, known, |reader| {
            boatmem_search::search_facts_with_reranker(
                reader, index, query, mode, filters, client, reranker,
            )
        })
    }

    pub fn with_search_snapshot<T>(
        &self,
        valid_at_utc_us: i64,
        known: Known,
        read: impl FnOnce(&SearchReader<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut conn = self.read_connection()?;
        let tx = conn.transaction().map_err(sql)?;
        let seq = resolve(&tx, known)?;
        let info = meta(&tx)?;
        let snapshot_root = root_at(&tx, seq)?;
        checkpoint::verify_head(&tx, &info, seq, &snapshot_root)?;
        let store_id = info.store_id.clone();
        let ledger = OnceCell::new();
        if info.schema_version < 5 {
            let _ = ledger.set(legacy_metadata(&tx, info.clone(), seq)?);
        }
        let live_barrier = if info.schema_version >= 5 {
            Some(tx.query_row(
                "SELECT COALESCE(MAX(created_seq),0) FROM forget_rules WHERE mode='hard_forget'",
                [], |row| row.get::<_, u64>(0),
            ).map_err(sql)?)
        } else {
            None
        };
        let view = View {
            store_id,
            known_seq: seq,
            valid_at_utc_us,
            snapshot_root,
        };
        let result = read(&SearchReader {
            view,
            info,
            ledger,
            has_forgets: live_barrier.is_some_and(|seq| seq > 0),
            conn: &tx,
            store: Some(self),
            live_barrier,
            session_cache: Default::default(),
            visibility_anchors: RefCell::default(),
            cache: RefCell::default(),
        })?;
        tx.commit().map_err(sql)?;
        if let Some(barrier) = live_barrier {
            erasable::check_disclosure_since(&conn, barrier)?;
        }
        Ok(result)
    }
}

fn legacy_metadata(tx: &Connection, info: StoreMeta, seq: u64) -> Result<Ledger> {
    let mut ledger = Ledger::new(info)?;
    if ledger.meta.schema_version >= 4 {
        ledger.entities = materialized(tx, "entities", "entity_id", seq)?;
        ledger.entity_aliases = materialized(tx, "entity_aliases", "alias_id", seq)?;
        ledger.occurrence_entities = materialized(tx, "occurrence_entities", "binding_id", seq)?;
        ledger.entity_retractions = materialized(tx, "entity_retractions", "retraction_id", seq)?;
        ledger.candidate_snoozes = materialized(tx, "candidate_snoozes", "snooze_id", seq)?;
    }
    let mut verified_assertions = 0;
    // Authenticate one transaction at a time. Keep only fields used by search visibility.
    let mut stmt=tx.prepare("SELECT tx_seq,wall_utc_us,recorded_utc_us,prev_root,tx_root,rows_json FROM transactions WHERE tx_seq<=? ORDER BY tx_seq").map_err(sql)?;
    let mut cursor = stmt.query([seq]).map_err(sql)?;
    while let Some(row) = cursor.next().map_err(sql)? {
        let bytes: Vec<u8> = row.get(5).map_err(sql)?;
        let mut t = Transaction {
            tx_seq: row.get(0).map_err(sql)?,
            wall_utc_us: row.get(1).map_err(sql)?,
            recorded_utc_us: row.get(2).map_err(sql)?,
            prev_root: row.get(3).map_err(sql)?,
            tx_root: row.get(4).map_err(sql)?,
            rows: if ledger.meta.schema_version == legacy::V1 {
                legacy::decode_v1_rows(strict_json(&bytes)?)?
            } else {
                strict_json(&bytes)?
            },
        };
        require(
            t.tx_seq == ledger.seq() + 1
                && t.prev_root == ledger.root(ledger.seq())?
                && t.tx_root == transaction_root(&ledger.meta, &t)?,
            "invalid search prefix",
        )?;
        let seq = t.tx_seq;
        for row in std::mem::take(&mut t.rows) {
            match row {
                Row::EntityRef(v) => {
                    verify_materialized(&ledger.entities, &v.entity_id, seq, &v)?;
                    verified_assertions += 1;
                }
                Row::EntityAlias(v) => {
                    verify_materialized(&ledger.entity_aliases, &v.alias_id, seq, &v)?;
                    verified_assertions += 1;
                }
                Row::OccurrenceEntity(v) => {
                    verify_materialized(&ledger.occurrence_entities, &v.binding_id, seq, &v)?;
                    verified_assertions += 1;
                }
                Row::EntityAssertionRetraction(v) => {
                    verify_materialized(&ledger.entity_retractions, &v.retraction_id, seq, &v)?;
                    verified_assertions += 1;
                }
                Row::CandidateSnooze(v) => {
                    verify_materialized(&ledger.candidate_snoozes, &v.snooze_id, seq, &v)?;
                    verified_assertions += 1;
                }
                Row::Candidate(value) => {
                    ledger
                        .candidates
                        .insert(value.candidate_id.clone(), Stamped { seq, value });
                }
                Row::Review(value) => {
                    ledger
                        .reviews
                        .insert(value.review_id.clone(), Stamped { seq, value });
                }
                Row::Decision(value) => {
                    ledger
                        .decisions
                        .insert(value.decision_key.clone(), Stamped { seq, value });
                }
                Row::Blob(value) => {
                    ledger
                        .blobs
                        .insert(value.sha256.clone(), Stamped { seq, value });
                }
                Row::Revision(value) => {
                    ledger
                        .revisions
                        .insert(value.revision_id.clone(), Stamped { seq, value });
                }
                Row::Anchor(value) => {
                    ledger
                        .anchors
                        .insert(value.anchor_id.clone(), Stamped { seq, value });
                }
                Row::Event(value) => {
                    ledger
                        .events
                        .insert(value.event_id.clone(), Stamped { seq, value });
                }
                Row::Evidence(value) => {
                    ledger.evidence.insert(
                        (value.event_id.clone(), value.anchor_id.clone(), value.role),
                        Stamped { seq, value },
                    );
                }
                Row::RecordOccurrence(value) => {
                    require_v3(&ledger.meta)?;
                    ledger
                        .record_occurrences
                        .insert(value.occurrence_id.clone(), Stamped { seq, value });
                }
                _ => {}
            }
        }
        ledger.transactions.push(t);
    }
    require(
        verified_assertions
            == ledger.entities.len()
                + ledger.entity_aliases.len()
                + ledger.occurrence_entities.len()
                + ledger.entity_retractions.len()
                + ledger.candidate_snoozes.len(),
        "uncommitted identity assertion in materialized table",
    )?;
    Ok(ledger)
}

fn json_ids(ids: &BTreeSet<String>) -> Result<String> {
    serde_json::to_string(ids).map_err(|e| error("INVALID_JSON", e))
}

impl SearchReader<'_> {
    fn read_scope(&self, scope: ReadScope<'_>) -> Result<Ledger> {
        use indexed::*;
        let conn = self.conn;
        let k = self.view.known_seq;
        let mut l = indexed::head(conn, self.info.clone(), k)?;
        let mut revisions = BTreeSet::new();
        let mut membership = BTreeSet::new();
        let mut fallback_revisions = BTreeSet::new();
        let mut projections = false;
        let mut fact_occurrences = Vec::new();
        match scope {
            ReadScope::All | ReadScope::WorkbenchPeople | ReadScope::Projection { after: None } => {
                projections = matches!(scope, ReadScope::Projection { .. });
                if matches!(scope, ReadScope::WorkbenchPeople) {
                    self.entities(&mut l, &mut revisions, None, false)?;
                }
                revisions.extend(erasable::strings(
                    conn,
                    "SELECT revision_id FROM source_revisions WHERE created_seq<=?",
                    [k],
                )?);
            }
            ReadScope::Projection { after: Some(after) } => {
                projections = true;
                revisions.extend(if self.info.schema_version >= 5 {
                    erasable::strings(conn,"SELECT DISTINCT CASE event_kind WHEN 'occurrence' THEN json_extract(payload_json,'$.record.revision_id') ELSE object_id END FROM projection_outbox WHERE tx_seq>?1 AND tx_seq<=?2 AND event_kind IN ('revision','occurrence')",params![after,k])?
                } else {
                    erasable::strings(conn,"SELECT revision_id FROM source_revisions WHERE created_seq BETWEEN ?1+1 AND ?2 UNION SELECT revision_id FROM record_occurrences WHERE created_seq BETWEEN ?1+1 AND ?2",params![after,k])?
                });
            }
            ReadScope::Search {
                revisions: candidates,
                after,
                scan,
                record_ids,
                rescan: _,
            } => {
                revisions.extend(candidates.iter().cloned());
                if scan {
                    fallback_revisions.extend(erasable::strings(
                        conn,
                        "SELECT revision_id FROM source_revisions WHERE created_seq<=?",
                        [k],
                    )?);
                } else if after < k {
                    fallback_revisions.extend(erasable::strings(conn,"SELECT DISTINCT CASE event_kind WHEN 'occurrence' THEN json_extract(payload_json,'$.record.revision_id') ELSE object_id END FROM projection_outbox WHERE tx_seq>?1 AND tx_seq<=?2 AND event_kind IN ('revision','occurrence')",params![after,k])?);
                    membership.extend(erasable::strings(
                        conn,
                        "SELECT DISTINCT record_id FROM record_occurrences WHERE created_seq>?1 AND created_seq<=?2",
                        params![after, k],
                    )?);
                }
                revisions.extend(fallback_revisions.iter().cloned());
                membership.extend(record_ids.iter().cloned());
            }
            ReadScope::AssociationRevisions(ids) => revisions.extend(ids.iter().cloned()),
            ReadScope::FactOccurrences { ids, after } => {
                let ids = json_ids(ids)?;
                fact_occurrences = rows::<RecordOccurrence>(conn, OCCURRENCE,
                    "WHERE created_seq<=?1 AND occurrence_id IN (SELECT value FROM json_each(?2)
                        UNION SELECT occurrence_id FROM record_occurrences WHERE created_seq>?3 AND created_seq<=?1)
                    AND EXISTS (SELECT 1 FROM event_evidence WHERE tx_seq<=?1 AND role<>'counter')
                    AND EXISTS (SELECT 1 FROM anchors a JOIN event_evidence x USING(anchor_id) JOIN events e USING(event_id)
                        WHERE a.revision_id=record_occurrences.revision_id AND a.created_seq<=?1 AND x.tx_seq<=?1 AND e.tx_seq<=?1
                          AND a.start_byte>=json_extract(record_occurrences.occurrence_json,'$.start_byte')
                          AND a.end_byte<=json_extract(record_occurrences.occurrence_json,'$.end_byte')
                          AND e.effective_utc_us<=?4 AND e.kind<>'retraction' AND x.role<>'counter'
                          AND e.epistemic_level IN ('attributed','formal_evidence'))",
                    params![k,ids,after,self.view.valid_at_utc_us])?;
                revisions.extend(
                    fact_occurrences
                        .iter()
                        .map(|row| row.value.revision_id.clone()),
                );
            }
            ReadScope::FactEvidence {
                anchors,
                occurrences,
            } => {
                let anchor_ids = json_ids(anchors)?;
                revisions.extend(erasable::strings(
                    conn,
                    "SELECT DISTINCT revision_id FROM anchors
                    WHERE created_seq<=?1 AND anchor_id IN (SELECT value FROM json_each(?2))",
                    params![k, anchor_ids],
                )?);
                fact_occurrences = rows::<RecordOccurrence>(
                    conn,
                    OCCURRENCE,
                    "WHERE created_seq<=?1 AND occurrence_id IN (SELECT value FROM json_each(?2))",
                    params![k, json_ids(occurrences)?],
                )?;
                revisions.extend(
                    fact_occurrences
                        .iter()
                        .map(|row| row.value.revision_id.clone()),
                );
            }
            ReadScope::Evidence { anchor, revision } => {
                revisions.extend(revision.map(str::to_owned));
                if let Some(id) = anchor
                    && let Some(row) = one::<Anchor>(
                        conn,
                        ANCHOR,
                        "WHERE anchor_id=? AND created_seq<=?",
                        params![id, k],
                    )?
                {
                    revisions.insert(row.value.revision_id);
                }
            }
            ReadScope::EvidenceContext(id) => {
                revisions.insert(id.to_owned());
            }
            ReadScope::Occurrence(id) => {
                if let Some(o) = one::<RecordOccurrence>(
                    conn,
                    OCCURRENCE,
                    "WHERE occurrence_id=? AND created_seq<=?",
                    params![id, k],
                )? {
                    revisions.insert(o.value.revision_id);
                } else if let Some((rev, _)) = id
                    .strip_prefix("local:")
                    .and_then(|id| id.rsplit_once(':'))
                    .and_then(|(prefix, end)| prefix.rsplit_once(':').map(|(rev, _)| (rev, end)))
                {
                    revisions.insert(rev.to_owned());
                }
            }
            ReadScope::EntityNames(ids) => {
                let ids = serde_json::to_string(ids).map_err(|e| error("INVALID_JSON", e))?;
                for row in rows::<EntityAlias>(
                    conn,
                    ALIAS,
                    "WHERE created_seq<=?1 AND entity_id IN (SELECT value FROM json_each(?2))",
                    params![k, ids],
                )? {
                    l.entity_aliases.insert(row.value.alias_id.clone(), row);
                }
                let aliases = json_ids(&l.entity_aliases.keys().cloned().collect())?;
                for row in rows::<EntityAssertionRetraction>(
                    conn,
                    ENTITY_RETRACTION,
                    "WHERE created_seq<=?1 AND json_extract(payload,'$.target_kind.alias.alias_id') IN (SELECT value FROM json_each(?2))",
                    params![k, aliases],
                )? {
                    l.entity_retractions
                        .insert(row.value.retraction_id.clone(), row);
                }
                let anchor_ids = l
                    .entity_aliases
                    .values()
                    .filter_map(|alias| alias.value.basis_anchor_id.clone())
                    .collect();
                revisions.extend(erasable::strings(conn,"SELECT DISTINCT revision_id FROM anchors WHERE anchor_id IN (SELECT value FROM json_each(?))",[json_ids(&anchor_ids)?])?);
            }
            ReadScope::Entities => self.entities(&mut l, &mut revisions, None, false)?,
            ReadScope::Entity { id, pending } => {
                self.entities(&mut l, &mut revisions, Some(id), pending)?
            }
            ReadScope::Candidate(id) => {
                if let Some(row) = one::<Candidate>(
                    conn,
                    CANDIDATE,
                    "WHERE candidate_id=? AND created_seq<=?",
                    params![id, k],
                )? {
                    l.candidates.insert(id.to_owned(), row);
                }
                if let Some(row) = one::<Review>(
                    conn,
                    REVIEW,
                    "WHERE candidate_id=? AND created_seq<=?",
                    params![id, k],
                )? {
                    l.reviews.insert(row.value.review_id.clone(), row);
                }
                for row in rows::<CandidateSnooze>(
                    conn,
                    "SELECT created_seq,payload FROM candidate_snoozes",
                    "WHERE candidate_id=? AND created_seq<=?",
                    params![id, k],
                )? {
                    l.candidate_snoozes.insert(row.value.snooze_id.clone(), row);
                }
            }
            ReadScope::Decision(key) => {
                if let Some(row) = one(
                    conn,
                    DECISION,
                    "WHERE decision_key=? AND created_seq<=?",
                    params![key, k],
                )? {
                    l.decisions.insert(key.to_owned(), row);
                }
                for row in rows::<Event>(
                    conn,
                    EVENT,
                    "WHERE decision_key=? AND tx_seq<=?",
                    params![key, k],
                )? {
                    let id = row.value.event_id.clone();
                    let ordinal = conn
                        .prepare_cached("SELECT ordinal FROM events WHERE event_id=?")
                        .map_err(sql)?
                        .query_row([&id], |r| r.get(0))
                        .map_err(sql)?;
                    l.set_event_ordinal(id.clone(), ordinal);
                    l.events.insert(id, row);
                }
                for row in rows::<Link>(
                    conn,
                    LINK,
                    "WHERE event_id IN (SELECT event_id FROM events WHERE decision_key=?1 AND tx_seq<=?2) AND tx_seq<=?2",
                    params![key, k],
                )? {
                    l.links.insert(
                        (
                            row.value.event_id.clone(),
                            row.value.relation,
                            row.value.target_id.clone(),
                        ),
                        row,
                    );
                }
                revisions.extend(erasable::strings(conn,"SELECT DISTINCT a.revision_id FROM events e JOIN event_evidence ev USING(event_id) JOIN anchors a USING(anchor_id) WHERE e.decision_key=? AND ev.tx_seq<=?",params![key,k])?);
                l.set_target_head(key.to_owned(), target_head(conn, key, k)?);
            }
        }
        if !membership.is_empty() {
            revisions.extend(erasable::strings(conn,"SELECT DISTINCT revision_id FROM record_occurrences WHERE record_id IN (SELECT value FROM json_each(?)) AND created_seq<=?",params![json_ids(&membership)?,k])?);
        }
        let revs = json_ids(&revisions)?;
        for row in rows::<Revision>(
            conn,
            REVISION,
            "WHERE revision_id IN (SELECT value FROM json_each(?)) AND created_seq<=?",
            params![revs, k],
        )? {
            let id = row.value.revision_id.clone();
            if projections
                && self
                    .forgotten(Some(&id), None, Some(&row.value.blob_sha256))?
                    .is_some()
            {
                continue;
            }
            if !projections
                && !matches!(
                    scope,
                    ReadScope::AssociationRevisions(_)
                        | ReadScope::FactEvidence { .. }
                        | ReadScope::FactOccurrences { .. }
                )
            {
                read_blob_meta(conn, &mut l, &row.value.blob_sha256)?;
            }
            if matches!(scope, ReadScope::EvidenceContext(_))
                && let Some(source) = one::<Source>(
                    conn,
                    SOURCE,
                    "WHERE source_id=? AND created_seq<=?",
                    params![row.value.source_id, k],
                )?
            {
                l.sources.insert(source.value.source_id.clone(), source);
            }
            l.revisions.insert(id, row);
        }
        let occurrences: Vec<Stamped<RecordOccurrence>> = match scope {
            ReadScope::FactOccurrences { .. } | ReadScope::FactEvidence { .. } => fact_occurrences,
            ReadScope::Decision(_)
            | ReadScope::AssociationRevisions(_)
            | ReadScope::Evidence { .. }
            | ReadScope::EntityNames(_)
            | ReadScope::Candidate(_) => Vec::new(),
            ReadScope::Search {
                scan: false,
                after,
                rescan,
                ..
            } => {
                let mut exact = rows(
                    conn,
                    OCCURRENCE,
                    "WHERE record_id IN (SELECT value FROM json_each(?)) AND created_seq<=?",
                    params![json_ids(&membership)?, k],
                )?;
                exact.extend(rows(
                    conn,
                    OCCURRENCE,
                    "WHERE created_seq>? AND created_seq<=?",
                    params![after, k],
                )?);
                exact.extend(rows(
                    conn,
                    OCCURRENCE,
                    "WHERE revision_id IN (SELECT value FROM json_each(?)) AND created_seq<=?",
                    params![json_ids(rescan)?, k],
                )?);
                exact
            }
            ReadScope::Projection { after: Some(after) } => rows(
                conn,
                OCCURRENCE,
                "WHERE created_seq>? AND created_seq<=?",
                params![after, k],
            )?,
            ReadScope::Entity { .. } | ReadScope::Entities => {
                let ids = l
                    .occurrence_entities
                    .values()
                    .map(|b| b.value.occurrence_id.clone())
                    .collect();
                rows(
                    conn,
                    OCCURRENCE,
                    "WHERE occurrence_id IN (SELECT value FROM json_each(?)) AND created_seq<=?",
                    params![json_ids(&ids)?, k],
                )?
            }
            ReadScope::Occurrence(id) => one(
                conn,
                OCCURRENCE,
                "WHERE occurrence_id=? AND created_seq<=?",
                params![id, k],
            )?
            .into_iter()
            .collect(),
            _ => rows(
                conn,
                OCCURRENCE,
                "WHERE revision_id IN (SELECT value FROM json_each(?)) AND created_seq<=?",
                params![revs, k],
            )?,
        };
        for row in occurrences {
            if l.revisions.contains_key(&row.value.revision_id) {
                l.record_occurrences
                    .insert(row.value.occurrence_id.clone(), row);
            }
        }
        if !projections {
            let revisions = revisions.into_iter().collect::<Vec<_>>();
            match scope {
                ReadScope::FactEvidence { anchors, .. } => add_fact_visibility(
                    conn,
                    &mut l,
                    &revisions,
                    k,
                    anchors,
                    self.has_forgets,
                    &mut self.visibility_anchors.borrow_mut(),
                )?,
                ReadScope::AssociationRevisions(_) | ReadScope::FactOccurrences { .. } => {
                    add_fact_visibility(
                        conn,
                        &mut l,
                        &revisions,
                        k,
                        &BTreeSet::new(),
                        self.has_forgets,
                        &mut self.visibility_anchors.borrow_mut(),
                    )?
                }
                _ => add_visibility(conn, &mut l, &revisions, k)?,
            }
            if matches!(scope, ReadScope::Decision(_) | ReadScope::Entity { .. }) {
                let keys = l
                    .events
                    .values()
                    .map(|row| row.value.decision_key.clone())
                    .collect();
                for row in rows::<Decision>(
                    conn,
                    DECISION,
                    "WHERE decision_key IN (SELECT value FROM json_each(?)) AND created_seq<=?",
                    params![json_ids(&keys)?, k],
                )? {
                    l.decisions.insert(row.value.decision_key.clone(), row);
                }
            }
        }
        Ok(l)
    }

    fn entities(
        &self,
        l: &mut Ledger,
        revisions: &mut BTreeSet<String>,
        id: Option<&str>,
        pending: bool,
    ) -> Result<()> {
        use indexed::*;
        let conn = self.conn;
        let k = self.view.known_seq;
        let filter = if id.is_some() {
            "WHERE created_seq<=?1 AND entity_id=?2"
        } else {
            "WHERE created_seq<=?1 AND ?2 IS NULL"
        };
        for row in rows::<EntityRef>(conn, ENTITY, filter, params![k, id])? {
            l.entities.insert(row.value.entity_id.clone(), row);
        }
        for row in rows::<EntityAlias>(conn, ALIAS, filter, params![k, id])? {
            l.entity_aliases.insert(row.value.alias_id.clone(), row);
        }
        for row in rows::<OccurrenceEntity>(conn, BINDING, filter, params![k, id])? {
            l.occurrence_entities
                .insert(row.value.binding_id.clone(), row);
        }
        let bindings = json_ids(&l.occurrence_entities.keys().cloned().collect())?;
        let aliases = json_ids(&l.entity_aliases.keys().cloned().collect())?;
        for row in rows::<EntityAssertionRetraction>(
            conn,
            ENTITY_RETRACTION,
            "WHERE created_seq<=?1 AND (json_extract(payload,'$.target_kind.alias.alias_id') IN (SELECT value FROM json_each(?2)) OR json_extract(payload,'$.target_kind.binding.binding_id') IN (SELECT value FROM json_each(?3)))",
            params![k, aliases, bindings],
        )? {
            l.entity_retractions
                .insert(row.value.retraction_id.clone(), row);
        }
        let occurrences = json_ids(
            &l.occurrence_entities
                .values()
                .map(|b| b.value.occurrence_id.clone())
                .collect(),
        )?;
        revisions.extend(erasable::strings(conn,"SELECT DISTINCT revision_id FROM record_occurrences WHERE occurrence_id IN (SELECT value FROM json_each(?))",[occurrences])?);
        let anchor_ids = l
            .entity_aliases
            .values()
            .filter_map(|row| row.value.basis_anchor_id.clone())
            .chain(
                l.occurrence_entities
                    .values()
                    .flat_map(|row| row.value.basis_anchor_ids.iter().cloned()),
            )
            .collect();
        revisions.extend(erasable::strings(conn,"SELECT DISTINCT revision_id FROM anchors WHERE anchor_id IN (SELECT value FROM json_each(?))",[json_ids(&anchor_ids)?])?);
        if pending {
            for row in rows::<Candidate>(
                conn,
                CANDIDATE,
                "WHERE candidate_id IN (SELECT candidate_id FROM candidate_revision_refs WHERE revision_id IN (SELECT value FROM json_each(?1))) AND created_seq<=?2 AND candidate_id NOT IN (SELECT candidate_id FROM reviews WHERE created_seq<=?2)",
                params![json_ids(revisions)?, k],
            )? {
                l.candidates.insert(row.value.candidate_id.clone(), row);
            }
        }
        Ok(())
    }
}

impl Store {
    pub fn get_state(&self, d: i64, k: Known, key: &str) -> Result<(View, State, Option<String>)> {
        self.with_search_snapshot(d, k, |r| {
            let view = r.watermark();
            let l = if view.known_seq > 0 && r.info.schema_version < 5 {
                Cow::Owned(load(r.conn, view.known_seq)?)
            } else {
                r.scoped(ReadScope::Decision(key))?
            };
            Ok((
                view.clone(),
                as_of(&l, key, d, view.known_seq)?,
                l.target_head(key),
            ))
        })
    }
}

pub(crate) fn state_on(conn: &Connection, view: &View, key: &str) -> Result<State> {
    let reader = snapshot_reader(conn, view)?;
    let ledger = reader.read_scope(ReadScope::Decision(key))?;
    as_of(&ledger, key, view.valid_at_utc_us, view.known_seq)
}

pub(crate) fn snapshot_reader<'a>(conn: &'a Connection, view: &View) -> Result<SearchReader<'a>> {
    Ok(SearchReader {
        conn,
        info: meta(conn)?,
        view: view.clone(),
        ledger: OnceCell::new(),
        has_forgets: true,
        store: None,
        live_barrier: None,
        session_cache: Default::default(),
        visibility_anchors: RefCell::default(),
        cache: RefCell::new(BlobCache::default()),
    })
}
