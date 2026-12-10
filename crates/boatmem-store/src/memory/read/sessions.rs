use super::*;
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

const CACHED_PROBE_COST: usize = 64;
const REVISION_CACHE_CAP: usize = 64;

type BindingRows = Vec<Stamped<OccurrenceEntity>>;
#[derive(Default)]
pub(crate) struct SessionCache {
    bindings: RefCell<BTreeMap<String, BindingRows>>,
    revisions: RefCell<BTreeMap<String, Rc<OrderedRevision>>>,
    visible_ids: RefCell<BTreeMap<String, Rc<BTreeSet<String>>>>,
    namespaces: RefCell<BTreeMap<String, String>>,
    anchors: RefCell<BTreeMap<String, bool>>,
    simple: std::cell::OnceCell<bool>,
    unrestricted: RefCell<BTreeMap<String, bool>>,
    costs: RefCell<BTreeMap<String, usize>>,
}
struct OrderedRevision {
    ledger: Ledger,
    ordered: Vec<String>,
    visible: BTreeSet<String>,
}

#[derive(Debug, Serialize)]
pub struct PacketView {
    #[serde(flatten)]
    pub view: View,
    #[serde(with = "integer")]
    pub forget_watermark: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cortex_compiled_through_seq: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowQuery {
    pub occurrence_id: String,
    pub before_turns: Option<usize>,
    pub after_turns: Option<usize>,
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct WindowTurn {
    #[serde(flatten)]
    pub occurrence: RecordOccurrence,
    pub text: String,
    pub is_center: bool,
    #[serde(skip)]
    pub(super) distance: usize,
}

#[derive(Debug, Serialize)]
pub struct ReadWindow {
    pub view: PacketView,
    pub revision_id: String,
    pub object_id: String,
    pub namespace: String,
    pub center_occurrence_id: String,
    pub redacted_count: usize,
    pub truncated_by_bytes: bool,
    pub turns: Vec<WindowTurn>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionQuery {
    #[serde(alias = "scope")]
    pub namespace: Option<String>,
    pub topic: Option<String>,
    pub entity_id: Option<String>,
    #[serde(default, deserialize_with = "date_bound")]
    pub valid_from: Option<i64>,
    #[serde(default, deserialize_with = "date_bound")]
    pub valid_to: Option<i64>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: usize,
}

pub(super) fn date_bound<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<i64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Bound {
        Micros(i64),
        Timestamp(String),
    }
    Option::<Bound>::deserialize(d)?
        .map(|b| match b {
            Bound::Micros(t) => Ok(t),
            Bound::Timestamp(t) => t
                .parse()
                .or_else(|_| time(&t))
                .map_err(serde::de::Error::custom),
        })
        .transpose()
}

#[derive(Debug, Serialize)]
pub struct SessionSummary {
    pub revision_id: String,
    pub source_id: String,
    pub object_id: String,
    pub namespace: String,
    pub occurrence_count: usize,
    #[serde(with = "integer::optional")]
    pub min_observed_utc_us: Option<i64>,
    #[serde(with = "integer::optional")]
    pub max_observed_utc_us: Option<i64>,
    pub speakers: BTreeSet<String>,
    pub topics: BTreeSet<String>,
    pub first_occurrence_id: String,
    pub last_occurrence_id: String,
}
#[derive(Debug, Serialize)]
pub struct SessionList {
    pub view: PacketView,
    pub total_sessions: usize,
    pub next_offset: Option<usize>,
    pub sessions: Vec<SessionSummary>,
}

impl Store {
    pub(super) fn with_packet_snapshot<T>(
        &self,
        d: i64,
        k: Known,
        read: impl FnOnce(&SearchReader<'_>) -> Result<T>,
    ) -> Result<T> {
        let (result, barrier) = self.with_search_snapshot(d, k, |r| {
            require(
                r.projects_documents(),
                "closed-loop reads require a v5 ledger",
            )?;
            Ok((
                read(r)?,
                r.conn
                    .query_row(
                        "SELECT coalesce(max(created_seq),0) FROM forget_rules",
                        [],
                        |row| row.get::<_, u64>(0),
                    )
                    .map_err(sql)?,
            ))
        })?;
        // Audit retractions committed during packet assembly also invalidate the read.
        let changed: bool = self
            .read_connection()?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM forget_rules WHERE created_seq>?)",
                [barrier],
                |row| row.get(0),
            )
            .map_err(sql)?;
        if changed {
            return Err(error(
                "DISCLOSURE_CHANGED",
                "disclosure barrier advanced during read",
            ));
        }
        Ok(result)
    }

    pub fn read_window(&self, d: i64, k: Known, q: &WindowQuery) -> Result<ReadWindow> {
        self.with_packet_snapshot(d, k, |r| r.read_window(q))
    }
    pub fn list_sessions(&self, d: i64, k: Known, q: &SessionQuery) -> Result<SessionList> {
        self.with_packet_snapshot(d, k, |r| r.list_sessions(q))
    }
}

fn ordered_turns<'a>(ledger: &'a Ledger, revision: &str) -> Vec<&'a RecordOccurrence> {
    let mut turns: Vec<_> = ledger
        .record_occurrences
        .values()
        .map(|r| &r.value)
        .filter(|o| o.revision_id == revision)
        .collect();
    turns.sort_by_key(|o| (o.start_byte, &o.occurrence_id));
    turns
}

impl SearchReader<'_> {
    pub(super) fn packet_view(&self) -> Result<PacketView> {
        Ok(PacketView {
            view: self.watermark().clone(),
            forget_watermark: self.forget_watermark()?,
            cortex_compiled_through_seq: None,
        })
    }
    // An anchor fingerprint can be blocked inside a surviving revision. Mask every
    // intersecting turn, even if a larger occurrence has a different digest.
    fn hidden_ranges(
        &self,
        ev: &EvidenceView<'_>,
        rev: &str,
        turns: &[&RecordOccurrence],
    ) -> Result<Vec<(usize, usize)>> {
        let mut hidden = Vec::new();
        for o in turns {
            if o.observed_utc_us.is_some_and(|t| t > ev.d)
                || self
                    .forgotten(Some(rev), Some(&o.occurrence_id), Some(&o.quote_sha256))?
                    .is_some()
            {
                hidden.push((o.start_byte, o.end_byte));
            }
        }
        if self.forget_watermark()? > 0 {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT start_byte,end_byte,quote_sha256 FROM anchors WHERE revision_id=?",
                )
                .map_err(sql)?;
            let rows = stmt
                .query_map([rev], |r| {
                    Ok((
                        r.get::<_, usize>(0)?,
                        r.get::<_, usize>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(sql)?;
            for row in rows {
                let (start_byte, end_byte, quote_sha256) = row.map_err(sql)?;
                if self
                    .forgotten(Some(rev), None, Some(&quote_sha256))?
                    .is_some()
                {
                    hidden.push((start_byte, end_byte));
                }
            }
        }
        hidden.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in hidden {
            if let Some(last) = merged.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
            } else {
                merged.push((start, end));
            }
        }
        Ok(merged)
    }
    fn ordered_revision(&self, revision: &str) -> Result<Rc<OrderedRevision>> {
        if let Some(row) = self.session_cache.revisions.borrow().get(revision) {
            return Ok(row.clone());
        }
        let ledger = self
            .scoped(ReadScope::EvidenceContext(revision))?
            .into_owned();
        let view = self.watermark();
        let ev = EvidenceView::new(&ledger, view.valid_at_utc_us, view.known_seq);
        let turns = ordered_turns(&ledger, revision);
        let hidden = self.hidden_ranges(&ev, revision, &turns)?;
        let mut visible = BTreeSet::new();
        if let Some(rev) = ledger.revisions.get(revision)
            && self
                .forgotten(Some(revision), None, Some(&rev.value.blob_sha256))?
                .is_none()
        {
            visible.extend(
                turns
                    .iter()
                    .filter(|o| turn_visible(&hidden, &ev, o))
                    .map(|o| o.occurrence_id.clone()),
            );
        }
        let ordered = turns.into_iter().map(|o| o.occurrence_id.clone()).collect();
        let row = Rc::new(OrderedRevision {
            ledger,
            ordered,
            visible,
        });
        let mut revisions = self.session_cache.revisions.borrow_mut();
        if revisions.len() >= REVISION_CACHE_CAP {
            revisions.clear();
        }
        revisions.insert(revision.to_owned(), row.clone());
        Ok(row)
    }
    // With no applicable tombstone, future assertion or future overlapping turn,
    // the full span mask is empty. Its revision membership still comes from L2.
    fn unrestricted_spans(&self, revision: &str) -> Result<bool> {
        let view = self.watermark();
        let simple = if let Some(v) = self.session_cache.simple.get() {
            *v
        } else {
            let v=self.forget_watermark()?==0 && !self.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM events WHERE tx_seq<=? AND (kind='retraction' OR effective_utc_us>?))").map_err(sql)?.query_row(params![view.known_seq,view.valid_at_utc_us],|r|r.get::<_,bool>(0)).map_err(sql)?;
            self.session_cache.simple.set(v).unwrap();
            v
        };
        if !simple {
            return Ok(false);
        }
        if let Some(v) = self.session_cache.unrestricted.borrow().get(revision) {
            return Ok(*v);
        }
        let v=!self.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM record_occurrences WHERE revision_id=? AND created_seq<=? AND CAST(json_extract(occurrence_json,'$.observed_utc_us') AS INTEGER)>?)").map_err(sql)?.query_row(params![revision,view.known_seq,view.valid_at_utc_us],|r|r.get::<_,bool>(0)).map_err(sql)?;
        self.session_cache
            .unrestricted
            .borrow_mut()
            .insert(revision.into(), v);
        Ok(v)
    }
    pub(super) fn visible_occurrences(&self, revision: &str) -> Result<Rc<BTreeSet<String>>> {
        if let Some(cached) = self.session_cache.visible_ids.borrow().get(revision) {
            return Ok(cached.clone());
        }
        let ids: Rc<BTreeSet<String>> = if self.unrestricted_spans(revision)? {
            Rc::new(
                erasable::strings(
                    self.conn,
                    "SELECT occurrence_id FROM record_occurrences WHERE revision_id=? AND created_seq<=?",
                    params![revision, self.watermark().known_seq],
                )?
                .into_iter()
                .collect(),
            )
        } else {
            Rc::new(self.ordered_revision(revision)?.visible.clone())
        };
        let mut visible_ids = self.session_cache.visible_ids.borrow_mut();
        if visible_ids.len() >= REVISION_CACHE_CAP {
            visible_ids.clear();
        }
        visible_ids.insert(revision.to_owned(), ids.clone());
        Ok(ids)
    }
    pub(super) fn namespace(&self, revision: &str) -> Result<String> {
        if let Some(scope) = self.session_cache.namespaces.borrow().get(revision) {
            return Ok(scope.clone());
        }
        let scope:String=self.conn.prepare_cached("SELECT namespace FROM source_revisions JOIN sources USING(source_id) WHERE revision_id=?").map_err(sql)?.query_row([revision],|r|r.get(0)).map_err(sql)?;
        self.session_cache
            .namespaces
            .borrow_mut()
            .insert(revision.into(), scope.clone());
        Ok(scope)
    }
    pub(super) fn packet_source_visible(&self, kind: &str, id: &str) -> Result<bool> {
        let view = self.watermark();
        if kind == "anchor"
            && let Some(v) = self.session_cache.anchors.borrow().get(id)
        {
            return Ok(*v);
        }
        let coordinate = match kind {
            "source_revision" => Some((id.to_owned(), 0, usize::MAX)),
            "anchor" => indexed::one::<Anchor>(
                self.conn,
                indexed::ANCHOR,
                "WHERE anchor_id=? AND created_seq<=?",
                params![id, view.known_seq],
            )?
            .map(|a| (a.value.revision_id, a.value.start_byte, a.value.end_byte)),
            "occurrence" => indexed::one::<RecordOccurrence>(
                self.conn,
                indexed::OCCURRENCE,
                "WHERE occurrence_id=? AND created_seq<=?",
                params![id, view.known_seq],
            )?
            .map(|o| (o.value.revision_id, o.value.start_byte, o.value.end_byte)),
            _ => None,
        };
        let Some((revision, start, end)) = coordinate else {
            return Ok(false);
        };
        if self.forgotten(Some(&revision), None, None)?.is_some() {
            return Ok(false);
        }
        if kind != "source_revision" && self.unrestricted_spans(&revision)? {
            return Ok(true);
        }
        let ledger = self.scoped(ReadScope::EvidenceContext(&revision))?;
        let Some(rev) = ledger.revisions.get(&revision) else {
            return Ok(false);
        };
        if self
            .forgotten(Some(&revision), None, Some(&rev.value.blob_sha256))?
            .is_some()
        {
            return Ok(false);
        }
        let ev = EvidenceView::new(&ledger, view.valid_at_utc_us, view.known_seq);
        let turns = ordered_turns(&ledger, &revision);
        let hidden = self.hidden_ranges(&ev, &revision, &turns)?;
        let visible = span_visible(&hidden, &ev, &revision, start, end);
        if kind == "anchor" {
            self.session_cache
                .anchors
                .borrow_mut()
                .insert(id.to_owned(), visible);
        }
        Ok(visible)
    }
    // A structural coordinate is usable only while its assertion and every supporting span are visible.
    pub(super) fn bindings(
        &self,
        occurrence: &str,
        work: &mut usize,
    ) -> Result<Vec<Stamped<OccurrenceEntity>>> {
        if let Some(rows) = self.session_cache.bindings.borrow().get(occurrence) {
            *work = work.checked_sub(CACHED_PROBE_COST).ok_or_else(|| {
                error(
                    "QUERY_BUDGET_EXCEEDED",
                    "binding metadata exceeds scan budget",
                )
            })?;
            return Ok(rows.clone());
        }
        let view = self.watermark();
        let mut stmt = self.conn.prepare_cached("SELECT created_seq,payload FROM occurrence_entities b WHERE occurrence_id=?1 AND created_seq<=?2 AND CAST(json_extract(payload,'$.effective_from_utc_us') AS INTEGER)<=?3 AND NOT EXISTS (SELECT 1 FROM entity_retractions e WHERE e.created_seq<=?2 AND CAST(json_extract(e.payload,'$.effective_utc_us') AS INTEGER)<=?3 AND json_extract(e.payload,'$.target_kind.binding.binding_id')=b.binding_id) ORDER BY entity_id,binding_id").map_err(sql)?;
        let mut rows = stmt
            .query(params![occurrence, view.known_seq, view.valid_at_utc_us])
            .map_err(sql)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let bytes: Vec<u8> = row.get(1).map_err(sql)?;
            *work = work.checked_sub(bytes.len() + 64).ok_or_else(|| {
                error(
                    "QUERY_BUDGET_EXCEEDED",
                    "binding metadata exceeds scan budget",
                )
            })?;
            let b: OccurrenceEntity = strict_json(&bytes)?;
            let mut visible = true;
            for anchor in std::iter::once(&b.span_anchor_id).chain(&b.basis_anchor_ids) {
                let rev: String = self
                    .conn
                    .query_row(
                        "SELECT revision_id FROM anchors WHERE anchor_id=?",
                        [anchor],
                        |row| row.get(0),
                    )
                    .map_err(sql)?;
                let anchor_cached = self.session_cache.anchors.borrow().contains_key(anchor)
                    || self.session_cache.revisions.borrow().contains_key(&rev)
                    || self.session_cache.unrestricted.borrow().get(&rev) == Some(&true);
                self.charge_revision_inner(&rev, work, anchor_cached)?;
                if !self.packet_source_visible("anchor", anchor)? {
                    visible = false;
                    break;
                }
            }
            if visible {
                out.push(Stamped {
                    seq: row.get(0).map_err(sql)?,
                    value: b,
                });
            }
        }
        self.session_cache
            .bindings
            .borrow_mut()
            .insert(occurrence.to_owned(), out.clone());
        Ok(out)
    }
    /// Count only visible, independently supported memberships. Reaching the hub cap
    /// retires this bridge before sampling so hidden neighbors never consume its slots.
    pub(super) fn bridge_members(
        &self,
        entity: &str,
        scope: Option<&str>,
        work: &mut usize,
    ) -> Result<Vec<RecordOccurrence>> {
        let view = self.watermark();
        let mut stmt=self.conn.prepare_cached("SELECT DISTINCT o.revision_id,o.occurrence_id FROM occurrence_entities b JOIN record_occurrences o USING(occurrence_id) JOIN source_revisions r USING(revision_id) JOIN sources s USING(source_id) WHERE b.entity_id=?1 AND b.created_seq<=?2 AND (?3 IS NULL OR s.namespace=?3) ORDER BY o.revision_id,o.occurrence_id").map_err(sql)?;
        let mut rows = stmt
            .query(params![entity, view.known_seq, scope])
            .map_err(sql)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let rev: String = row.get(0).map_err(sql)?;
            let id: String = row.get(1).map_err(sql)?;
            let rev_cached = self.session_cache.revisions.borrow().contains_key(&rev)
                || self.session_cache.visible_ids.borrow().contains_key(&rev);
            self.charge_revision_inner(&rev, work, rev_cached)?;
            if !self.visible_occurrences(&rev)?.contains(&id)
                || !self
                    .bindings(&id, work)?
                    .iter()
                    .any(|b| b.value.entity_id == entity)
            {
                continue;
            }
            let o = indexed::one::<RecordOccurrence>(
                self.conn,
                indexed::OCCURRENCE,
                "WHERE occurrence_id=?",
                [id],
            )?
            .ok_or_else(|| error("NOT_FOUND", "bridge member"))?
            .value;
            out.push(o);
            if out.len() == super::associations::HUB_DEGREE {
                return Ok(vec![]);
            }
        }
        Ok(out)
    }
    pub(super) fn read_window(&self, q: &WindowQuery) -> Result<ReadWindow> {
        let mut work = boatmem_search::DEFAULT_SCAN_BUDGET;
        let mut result = self.window_coordinates(q, &mut BTreeSet::new(), &mut work)?;
        let mut hydration_budget = boatmem_search::DEFAULT_SCAN_BUDGET;
        for turn in &mut result.turns {
            self.hydrate_turn(turn, &mut hydration_budget)?;
        }
        Ok(result)
    }
    // Charge full revision metadata whenever the caller will miss the resident cache;
    // pay only a bounded probe fee when the data is already resident in memory.
    pub(super) fn charge_revision(&self, revision: &str, work: &mut usize) -> Result<()> {
        let resident = self.session_cache.revisions.borrow().contains_key(revision);
        self.charge_revision_inner(revision, work, resident)
    }
    fn charge_revision_inner(
        &self,
        revision: &str,
        work: &mut usize,
        resident: bool,
    ) -> Result<()> {
        if *work == 0 {
            return Err(error(
                "QUERY_BUDGET_EXCEEDED",
                "session metadata exceeds scan budget",
            ));
        }
        if resident {
            *work = work.checked_sub(CACHED_PROBE_COST).ok_or_else(|| {
                error(
                    "QUERY_BUDGET_EXCEEDED",
                    "session metadata exceeds scan budget",
                )
            })?;
            return Ok(());
        }
        let cost = if let Some(&cached) = self.session_cache.costs.borrow().get(revision) {
            cached
        } else {
            let computed: usize = self
                .conn
                .prepare_cached(
                    "SELECT COALESCE(sum(n),0) FROM (
                     SELECT length(occurrence_json)+64 AS n FROM record_occurrences
                     WHERE revision_id=?1 AND created_seq<=?2
                     UNION ALL
                     SELECT length(anchor_id)+length(quote_sha256)+64 FROM anchors
                     WHERE revision_id=?1 LIMIT ?3)",
                )
                .map_err(sql)?
                .query_row(
                    params![revision, self.watermark().known_seq, *work / 64 + 1],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            if computed <= *work {
                self.session_cache
                    .costs
                    .borrow_mut()
                    .insert(revision.to_owned(), computed);
            }
            computed
        };
        *work = work.checked_sub(cost).ok_or_else(|| {
            *work = 0;
            error(
                "QUERY_BUDGET_EXCEEDED",
                "session metadata exceeds scan budget",
            )
        })?;
        Ok(())
    }
    pub(super) fn hydrate_turn(&self, t: &mut WindowTurn, budget: &mut usize) -> Result<()> {
        let o = &t.occurrence;
        let len = o.end_byte - o.start_byte;
        let row_id:Option<i64>=self.conn.prepare_cached("SELECT b.rowid FROM source_revisions r JOIN blobs b ON b.sha256=r.blob_sha256 WHERE r.revision_id=?").map_err(sql)?.query_row([&o.revision_id],|r|r.get(0)).optional().map_err(sql)?;
        let bytes = match row_id {
            Some(row_id) => {
                *budget = budget.checked_sub(len).ok_or_else(|| {
                    error("QUERY_BUDGET_EXCEEDED", "span exceeds hydration budget")
                })?;
                let blob = self
                    .conn
                    .blob_open("main", "blobs", "bytes", row_id, true)
                    .map_err(sql)?;
                let mut span = vec![0; len];
                blob.read_at_exact(&mut span, o.start_byte).map_err(sql)?;
                span
            }
            None => {
                let (size,digest):(usize,String)=self.conn.query_row("SELECT e.byte_len,e.sha256 FROM source_revisions r JOIN erasable_payloads e ON e.sha256=r.blob_sha256 WHERE revision_id=?",[&o.revision_id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(sql)?;
                // The cipher authenticates the complete revision. Charge that work on a cache miss.
                let cached = self.cached_blob(&digest);
                *budget = budget
                    .checked_sub(if cached { len } else { size.max(len) })
                    .ok_or_else(|| {
                        error(
                            "QUERY_BUDGET_EXCEEDED",
                            "encrypted revision exceeds hydration budget",
                        )
                    })?;
                revision_span(
                    &self.blob_for_revision(&o.revision_id)?,
                    o.start_byte,
                    o.end_byte,
                )?
                .as_bytes()
                .to_vec()
            }
        };
        require(
            bytes.len() == len && sha256(&bytes) == o.quote_sha256,
            "occurrence digest mismatch",
        )?;
        t.text = String::from_utf8(bytes).map_err(|e| error("INVALID_ANCHOR", e))?;
        Ok(())
    }
    pub(super) fn window_coordinates(
        &self,
        q: &WindowQuery,
        redacted: &mut BTreeSet<String>,
        work: &mut usize,
    ) -> Result<ReadWindow> {
        let (before, after, mut remaining) = (
            q.before_turns.unwrap_or(2),
            q.after_turns.unwrap_or(2),
            q.max_bytes.unwrap_or(32768),
        );
        require(
            before <= 20 && after <= 20 && remaining <= 262144,
            "window exceeds maximum size",
        )?;
        let view = self.watermark();
        if let Some(rule) = self.forgotten(None, Some(&q.occurrence_id), None)? {
            return Err(error("FORGOTTEN", rule));
        }
        let revision: String = self.conn.query_row(
            "SELECT revision_id FROM record_occurrences WHERE occurrence_id=? AND created_seq<=?",
            params![q.occurrence_id,view.known_seq], |r|r.get(0),
        ).optional().map_err(sql)?.ok_or_else(||error("NOT_FOUND","occurrence"))?;
        if let Some(rule) = self.forgotten(Some(&revision), None, None)? {
            return Err(error("FORGOTTEN", rule));
        }
        self.charge_revision(&revision, work)?;
        let cached = self.ordered_revision(&revision)?;
        let ledger = &cached.ledger;
        let rev = &ledger
            .revisions
            .get(&revision)
            .ok_or_else(|| error("NOT_FOUND", "revision"))?
            .value;
        if let Some(rule) = self.forgotten(Some(&revision), None, Some(&rev.blob_sha256))? {
            return Err(error("FORGOTTEN", rule));
        }
        let source = &ledger.sources[&rev.source_id].value;
        let ordered = &cached.ordered;
        let center = ordered
            .iter()
            .position(|id| id == &q.occurrence_id)
            .ok_or_else(|| error("NOT_FOUND", "occurrence"))?;
        let o = &ledger.record_occurrences[&ordered[center]].value;
        if let Some(rule) = self.forgotten(
            Some(&revision),
            Some(&o.occurrence_id),
            Some(&o.quote_sha256),
        )? {
            return Err(error("FORGOTTEN", rule));
        }
        if !cached.visible.contains(&o.occurrence_id) {
            return Err(error("NOT_FOUND", "occurrence"));
        }
        let mut result = ReadWindow {
            view: self.packet_view()?,
            revision_id: revision.clone(),
            object_id: source.upstream_object_id.clone(),
            namespace: source.namespace.clone(),
            center_occurrence_id: q.occurrence_id.clone(),
            redacted_count: 0,
            truncated_by_bytes: false,
            turns: Vec::new(),
        };
        // Pack the center first; fail explicitly if max_bytes cannot fit the center turn.
        let center_bytes = o.end_byte - o.start_byte;
        if center_bytes > remaining {
            return Err(error(
                "INVALID_PARAMS",
                "max_bytes cannot fit the center occurrence",
            ));
        }
        remaining -= center_bytes;
        result.turns.push(WindowTurn {
            occurrence: o.clone(),
            text: String::new(),
            distance: 0,
            is_center: true,
        });
        macro_rules! neighbor_budget {
            ($result:expr) => {
                match $result {
                    Ok(value) => value,
                    Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => {
                        result.truncated_by_bytes = true;
                        return Ok(result);
                    }
                    Err(e) => return Err(e),
                }
            };
        }
        if ordered.len() == 1
            && before.max(after) > 0
            && let Some(session) = neighbor_budget!(self.bindings(&q.occurrence_id, work))
                .into_iter()
                .map(|b| b.value.entity_id)
                .find(|id| id.starts_with("session:"))
        {
            let seq = ledger.record_occurrences[&o.occurrence_id].seq;
            let mut sides = [Vec::new(), Vec::new()];
            for (neighbors, (count, op, order)) in sides
                .iter_mut()
                .zip([(before, "<", "DESC"), (after, ">", "ASC")])
            {
                if count == 0 {
                    continue;
                }
                let query = format!(
                    "WITH siblings AS (SELECT o.occurrence_id,o.revision_id,o.created_seq,CAST(json_extract(o.occurrence_json,'$.observed_utc_us') AS INTEGER) observed FROM record_occurrences o JOIN source_revisions r USING(revision_id) JOIN sources s USING(source_id) WHERE s.namespace=?6 AND o.occurrence_id IN (SELECT occurrence_id FROM occurrence_entities WHERE entity_id=?1 AND created_seq<=?2) AND o.created_seq<=?2) SELECT occurrence_id,revision_id FROM siblings WHERE (observed IS NOT NULL,coalesce(observed,0),created_seq,occurrence_id) {op} (?3 IS NOT NULL,coalesce(?3,0),?4,?5) ORDER BY observed {order},created_seq {order},occurrence_id {order}"
                );
                let mut stmt = self.conn.prepare_cached(&query).map_err(sql)?;
                let mut rows = stmt
                    .query(params![
                        session,
                        view.known_seq,
                        o.observed_utc_us,
                        seq,
                        o.occurrence_id,
                        source.namespace
                    ])
                    .map_err(sql)?;
                while let Some(row) = rows.next().map_err(sql)? {
                    let id: String = row.get(0).map_err(sql)?;
                    let revision: String = row.get(1).map_err(sql)?;
                    let rev_cached = self
                        .session_cache
                        .revisions
                        .borrow()
                        .contains_key(&revision)
                        || self
                            .session_cache
                            .visible_ids
                            .borrow()
                            .contains_key(&revision);
                    neighbor_budget!(self.charge_revision_inner(&revision, work, rev_cached));
                    if !self.visible_occurrences(&revision)?.contains(&id)
                        || !neighbor_budget!(self.bindings(&id, work))
                            .iter()
                            .any(|b| b.value.entity_id == session)
                    {
                        continue;
                    }
                    let occurrence = indexed::one::<RecordOccurrence>(
                        self.conn,
                        indexed::OCCURRENCE,
                        "WHERE occurrence_id=?",
                        [id],
                    )?
                    .ok_or_else(|| error("NOT_FOUND", "session occurrence"))?
                    .value;
                    neighbors.push(WindowTurn {
                        occurrence,
                        text: String::new(),
                        distance: neighbors.len() + 1,
                        is_center: false,
                    });
                    if neighbors.len() == count {
                        break;
                    }
                }
            }
            let [left, right] = sides;
            let mut left = left.into_iter();
            let mut right = right.into_iter();
            let mut packed_left = Vec::new();
            let mut packed_right = Vec::new();
            let mut stopped = [false; 2];
            for distance in 1..=before.max(after) {
                for (side, next) in [left.next(), right.next()].into_iter().enumerate() {
                    if let Some(mut turn) = next
                        && !stopped[side]
                    {
                        let size = turn.occurrence.end_byte - turn.occurrence.start_byte;
                        if size > remaining {
                            stopped[side] = true;
                            result.truncated_by_bytes = true;
                            continue;
                        }
                        remaining -= size;
                        turn.distance = distance;
                        if side == 0 {
                            packed_left.push(turn);
                        } else {
                            packed_right.push(turn);
                        }
                    }
                }
            }
            result.turns = packed_left
                .into_iter()
                .rev()
                .chain(result.turns)
                .chain(packed_right)
                .collect();
            return Ok(result);
        }
        // Expand symmetrically outward; stop each side on the first visible turn exceeding budget
        // so returned neighbors stay contiguous without skipping larger intermediate turns.
        let min_pos = center.saturating_sub(before);
        let max_pos = (center + after).min(ordered.len().saturating_sub(1));
        let mut left_stop = false;
        let mut right_stop = false;
        for dist in 1..=before.max(after) {
            for (side_stop, target) in [
                (
                    &mut left_stop,
                    center.checked_sub(dist).filter(|&i| i >= min_pos),
                ),
                (
                    &mut right_stop,
                    center.checked_add(dist).filter(|&i| i <= max_pos),
                ),
            ] {
                if *side_stop {
                    continue;
                }
                let Some(i) = target else {
                    *side_stop = true;
                    continue;
                };
                let turn = &ledger.record_occurrences[&ordered[i]].value;
                if !cached.visible.contains(&turn.occurrence_id) {
                    redacted.insert(turn.occurrence_id.clone());
                    result.redacted_count += 1;
                    continue;
                }
                let size = turn.end_byte - turn.start_byte;
                if size > remaining {
                    result.truncated_by_bytes = true;
                    *side_stop = true;
                    continue;
                }
                remaining -= size;
                result.turns.push(WindowTurn {
                    occurrence: turn.clone(),
                    text: String::new(),
                    distance: dist,
                    is_center: false,
                });
            }
        }
        result.turns.sort_by(|a, b| {
            (a.occurrence.start_byte, &a.occurrence.occurrence_id)
                .cmp(&(b.occurrence.start_byte, &b.occurrence.occurrence_id))
        });
        Ok(result)
    }
    fn list_sessions(&self, q: &SessionQuery) -> Result<SessionList> {
        let limit = q.limit.unwrap_or(50);
        require(
            (1..=200).contains(&limit),
            "limit must be between 1 and 200",
        )?;
        require(
            !matches!((q.valid_from,q.valid_to),(Some(a),Some(b)) if a>b),
            "reversed date range",
        )?;
        let view = self.watermark();
        let mut work = boatmem_search::DEFAULT_SCAN_BUDGET;
        let mut bound = BTreeSet::new();
        if let Some(id) = &q.entity_id {
            let bytes: usize = self
                .conn
                .query_row(
                    "SELECT COALESCE(sum(n),0) FROM (
                SELECT length(payload)+64 AS n FROM occurrence_entities
                WHERE entity_id=?1 AND created_seq<=?2 LIMIT ?3)",
                    params![id, view.known_seq, work / 64 + 1],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            work = work.checked_sub(bytes).ok_or_else(|| {
                error(
                    "QUERY_BUDGET_EXCEEDED",
                    "entity bindings exceed session scan budget",
                )
            })?;
            let ledger = self.scoped(ReadScope::Entity { id, pending: false })?;
            let ev = EvidenceView::new(&ledger, view.valid_at_utc_us, view.known_seq);
            for row in ledger.occurrence_entities.values() {
                let b = &row.value;
                if b.entity_id != *id || !ev.binding(b).0 {
                    continue;
                }
                let mut visible = true;
                for anchor in std::iter::once(&b.span_anchor_id).chain(&b.basis_anchor_ids) {
                    if !self.packet_source_visible("anchor", anchor)? {
                        visible = false;
                        break;
                    }
                }
                if visible {
                    bound.insert(b.occurrence_id.clone());
                }
            }
        }
        let mut ids=self.conn.prepare_cached(
            "SELECT r.revision_id FROM source_revisions r JOIN sources s USING(source_id) WHERE r.created_seq<=?1 AND (?2 IS NULL OR s.namespace=?2) AND EXISTS(SELECT 1 FROM record_occurrences o WHERE o.revision_id=r.revision_id AND o.created_seq<=?1)",
        ).map_err(sql)?;
        let mut ids = ids
            .query(params![view.known_seq, q.namespace])
            .map_err(sql)?;
        let mut result = SessionList {
            view: self.packet_view()?,
            sessions: Vec::new(),
            total_sessions: 0,
            next_offset: None,
        };
        while let Some(row) = ids.next().map_err(sql)? {
            let id: String = row.get(0).map_err(sql)?;
            self.charge_revision(&id, &mut work)?;
            if self.forgotten(Some(&id), None, None)?.is_some() {
                continue;
            }
            let ledger = self.scoped(ReadScope::EvidenceContext(&id))?;
            let ev = EvidenceView::new(&ledger, view.valid_at_utc_us, view.known_seq);
            let mut turns = Vec::new();
            let ordered = ordered_turns(&ledger, &id);
            if self
                .forgotten(
                    Some(&id),
                    None,
                    Some(&ledger.revisions[&id].value.blob_sha256),
                )?
                .is_some()
            {
                continue;
            }
            let hidden = self.hidden_ranges(&ev, &id, &ordered)?;
            for o in ordered {
                if turn_visible(&hidden, &ev, o) {
                    turns.push(o);
                }
            }
            // Filters select sessions via one matching turn. Summaries describe the whole visible session.
            if !turns.iter().any(|o| {
                q.topic.as_ref().is_none_or(|t| o.topics.contains(t))
                    && (q.entity_id.is_none() || bound.contains(&o.occurrence_id))
                    && q.valid_from
                        .is_none_or(|a| o.observed_utc_us.is_some_and(|t| t >= a))
                    && q.valid_to
                        .is_none_or(|b| o.observed_utc_us.is_some_and(|t| t <= b))
            }) {
                continue;
            }
            result.total_sessions += 1;

            let rev = &ledger.revisions[&id].value;
            let source = &ledger.sources[&rev.source_id].value;
            let times = turns.iter().filter_map(|o| o.observed_utc_us);
            result.sessions.push(SessionSummary {
                revision_id: id,
                source_id: rev.source_id.clone(),
                object_id: source.upstream_object_id.clone(),
                namespace: source.namespace.clone(),
                occurrence_count: turns.len(),
                min_observed_utc_us: times.clone().min(),
                max_observed_utc_us: times.max(),
                speakers: turns.iter().filter_map(|o| o.speaker.clone()).collect(),
                topics: turns
                    .iter()
                    .flat_map(|o| o.topics.iter().cloned())
                    .collect(),
                first_occurrence_id: turns[0].occurrence_id.clone(),
                last_occurrence_id: turns[turns.len() - 1].occurrence_id.clone(),
            });
        }
        result.sessions.sort_by(|a, b| {
            (a.max_observed_utc_us, a.min_observed_utc_us, &a.revision_id).cmp(&(
                b.max_observed_utc_us,
                b.min_observed_utc_us,
                &b.revision_id,
            ))
        });
        result.sessions = result
            .sessions
            .into_iter()
            .skip(q.offset)
            .take(limit)
            .collect();
        let end = q.offset.saturating_add(limit);
        result.next_offset = (end < result.total_sessions).then_some(end);
        Ok(result)
    }
}

fn turn_visible(hidden: &[(usize, usize)], ev: &EvidenceView<'_>, o: &RecordOccurrence) -> bool {
    span_visible(hidden, ev, &o.revision_id, o.start_byte, o.end_byte)
}
fn span_visible(
    hidden: &[(usize, usize)],
    ev: &EvidenceView<'_>,
    revision: &str,
    start: usize,
    end: usize,
) -> bool {
    let i = hidden.partition_point(|&(_, hi)| hi <= start);
    hidden.get(i).is_none_or(|&(lo, _)| lo >= end) && ev.span(revision, start, end).0
}
