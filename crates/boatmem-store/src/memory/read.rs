mod cortex;
pub use cortex::*;

mod sessions;
pub use sessions::*;
mod ambient;
pub use ambient::AmbientPrefix;
mod packet;
pub use packet::*;
mod associations;
mod fused;
use super::*;
use crate::indexed;
use boatmem_search::DocumentKind;
pub use fused::*;
use rusqlite::{OptionalExtension, named_params};

mod reflection;
pub(crate) mod search;
pub use reflection::*;

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;

fn default_limit() -> usize {
    DEFAULT_LIMIT
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContextQuery {
    pub topic: Option<String>,
    pub scope: Option<String>,
    pub entity_id: Option<String>,
    pub query: Option<String>,
    pub limit: usize,
    pub include_superseded: bool,
}

impl Default for ContextQuery {
    fn default() -> Self {
        Self {
            topic: None,
            scope: None,
            entity_id: None,
            query: None,
            limit: default_limit(),
            include_superseded: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryFilter {
    pub kind: Option<MemoryKind>,
    pub scope: Option<String>,
    pub subject_key: Option<String>,
    pub status: Option<MemoryStatus>,
    pub epistemic_level: Option<EpistemicLevel>,
    pub query: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for MemoryFilter {
    fn default() -> Self {
        Self {
            kind: None,
            scope: None,
            subject_key: None,
            status: None,
            epistemic_level: None,
            query: None,
            limit: default_limit(),
            offset: 0,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommitmentFilter {
    pub entity_id: Option<String>,
    pub promisor_entity_id: Option<String>,
    pub promisee_entity_id: Option<String>,
    pub matter_key: Option<String>,
    pub fulfillment_status: Option<FulfillmentStatus>,
    pub overdue_only: bool,
    pub query: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for CommitmentFilter {
    fn default() -> Self {
        Self {
            entity_id: None,
            promisor_entity_id: None,
            promisee_entity_id: None,
            matter_key: None,
            fulfillment_status: None,
            overdue_only: false,
            query: None,
            limit: default_limit(),
            offset: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ContextMemoryCard {
    pub item_id: String,
    pub kind: MemoryKind,
    pub subject_key: String,
    pub scope: String,
    pub title: String,
    pub body_excerpt: Option<String>,
    pub epistemic_level: EpistemicLevel,
    pub date_precision: DatePrecision,
    #[serde(with = "integer::optional")]
    pub occurred_from_utc_us: Option<i64>,
    #[serde(with = "integer::optional")]
    pub occurred_to_utc_us: Option<i64>,
    pub status: MemoryStatus,
    pub evidence_count: usize,
    pub source_family_count: usize,
    pub evolves_count: usize,
    pub challenged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitmentDirection {
    Outgoing,
    Incoming,
    #[serde(rename = "self")]
    SelfCommitment,
}

#[derive(Clone, Debug, Serialize)]
pub struct CommitmentCard {
    #[serde(flatten)]
    pub commitment: Commitment,
    pub title: String,
    pub scope: String,
    pub status: MemoryStatus,
    pub direction: Option<CommitmentDirection>,
    pub overdue: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConflictCard {
    EvolvesChallenges {
        edge_id: String,
        from_id: String,
        to_id: String,
        from_title: String,
        to_title: String,
        rationale: String,
        scope: String,
    },
    ContestedCommitment {
        item_id: String,
        title: String,
        scope: String,
    },
    ContestedDecision {
        decision_key: String,
        title: String,
        topic_key: String,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct CoverageSummary {
    pub coverage_id: String,
    pub topic_key: String,
    pub source_scope: String,
    #[serde(with = "integer")]
    pub expected_from_utc_us: i64,
    #[serde(with = "integer")]
    pub expected_to_utc_us: i64,
    #[serde(with = "integer::optional")]
    pub covered_through_utc_us: Option<i64>,
    #[serde(with = "integer::optional")]
    pub latest_evidence_utc_us: Option<i64>,
    pub status: CoverageStatus,
}

#[derive(Clone, Debug, Serialize)]
pub struct ContextBundle {
    pub view: View,
    pub facts_and_preferences: Vec<ContextMemoryCard>,
    pub commitments: Vec<CommitmentCard>,
    pub conflicts: Vec<ConflictCard>,
    pub observations: Vec<ObservationCard>,
    pub coverage_gaps: Vec<CoverageSummary>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoryDetailEdge {
    #[serde(flatten)]
    pub edge: MemoryEdge,
    pub from_title: Option<String>,
    pub to_title: String,
    pub target_title: Option<String>,
}

impl std::ops::Deref for MemoryDetailEdge {
    type Target = MemoryEdge;

    fn deref(&self) -> &Self::Target {
        &self.edge
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoryDetail {
    pub view: View,
    pub item: MemoryItem,
    pub commitment: Option<Commitment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case_skill: Option<CaseSkill>,
    pub commitment_updates: Vec<CommitmentUpdate>,
    pub item_evidence: Vec<ItemEvidence>,
    pub incoming_edges: Vec<MemoryDetailEdge>,
    pub outgoing_edges: Vec<MemoryDetailEdge>,
}

#[derive(Debug, Serialize)]
pub struct MemoryBatch {
    pub view: View,
    pub items: Vec<MemoryDetail>,
    pub missing_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoryList {
    pub view: View,
    pub memories: Vec<ContextMemoryCard>,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct CommitmentList {
    pub view: View,
    pub commitments: Vec<CommitmentCard>,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
}

#[derive(Clone, Debug, Default)]
pub struct WorkbenchTopic {
    pub decisions: Vec<Decision>,
    pub coverage_only: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct WorkbenchCounts {
    pub active_memories: usize,
    pub active_observations: usize,
    pub skills_total: usize,
    pub cases_total: usize,
    pub by_kind: BTreeMap<MemoryKind, usize>,
    pub open_commitments: usize,
    pub overdue_commitments: usize,
    pub active_conflicts: usize,
    pub entities_total: usize,
    pub occurrences_total: usize,
    pub revisions_total: usize,
    pub pending_candidates: usize,
    pub coverage_complete: usize,
    pub coverage_partial: usize,
    pub coverage_missing: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkbenchOverview {
    pub view: View,
    pub schema_version: u32,
    pub counts: WorkbenchCounts,
    pub recent_memories: Vec<ContextMemoryCard>,
    pub recent_observations: Vec<ObservationCard>,
    pub urgent_commitments: Vec<CommitmentCard>,
    pub coverage: Vec<CoverageSummary>,
}

macro_rules! edge_visibility {
    () => { "e.tx_from_seq<=:k AND e.tx_to_seq IS NULL
    AND (e.valid_from_utc_us IS NULL OR e.valid_from_utc_us<=:d)
    AND (e.valid_to_utc_us IS NULL OR :d<e.valid_to_utc_us)
    AND NOT EXISTS (SELECT 1 FROM anchors a JOIN projection_outbox p ON p.object_id=a.revision_id
        WHERE a.anchor_id=e.basis_anchor_id AND p.event_kind='forget' AND json_type(p.payload_json,'$.revision_id')='text')" };
}
const EDGE_VISIBILITY: &str = edge_visibility!();

macro_rules! visible_replacement {
    () => { concat!("e.to_id=m.item_id AND e.edge_kind='evolves_replaces' AND ", edge_visibility!(),
        " AND NOT EXISTS (SELECT 1 FROM memory_items replacement WHERE replacement.item_id=e.from_id AND replacement.status='forgotten')
          AND NOT EXISTS (SELECT 1 FROM forget_rules f WHERE f.target_kind='memory_item' AND f.target_key=e.from_id AND f.mode='audit_retract' AND f.created_seq<=:k)") };
}
const VISIBLE_REPLACEMENT: &str = visible_replacement!();

// Keep the original interval in payload_json. Replacement and retraction only take effect
// when their canonical transaction is known. Hard-forget barriers always use the live head.
const PROJECT_MEMORY: &str = concat!("SELECT m.*,
    CASE
        WHEN EXISTS (SELECT 1 FROM forget_rules f WHERE f.target_kind='memory_item' AND f.target_key=m.item_id AND f.mode='audit_retract' AND f.created_seq<=:k) THEN 'retracted'
        WHEN EXISTS (SELECT 1 FROM memory_edges e WHERE ", visible_replacement!(), ") THEN 'superseded'
        WHEN CAST(json_extract(m.payload_json,'$.valid_to_utc_us') AS INTEGER)<=:d OR m.expires_utc_us<=:d THEN 'expired'
        ELSE 'active'
    END AS effective_status
    FROM memory_items m WHERE m.created_seq<=:k
      AND (m.valid_from_utc_us IS NULL OR m.valid_from_utc_us<=:d)
      AND m.status<>'forgotten'");

const ENTITY_MATCH: &str = "(:entity IS NULL OR m.subject_key=:entity OR EXISTS (
    SELECT 1 FROM memory_edges e WHERE e.from_id=:entity AND e.to_id=m.item_id
        AND e.edge_kind NOT GLOB 'evolves_*' AND e.tx_from_seq<=:k AND e.tx_to_seq IS NULL
        AND (e.valid_from_utc_us IS NULL OR e.valid_from_utc_us<=:d) AND (e.valid_to_utc_us IS NULL OR :d<e.valid_to_utc_us)
        AND NOT EXISTS (SELECT 1 FROM anchors a JOIN projection_outbox p ON p.object_id=a.revision_id
            WHERE a.anchor_id=e.basis_anchor_id AND p.event_kind='forget' AND json_type(p.payload_json,'$.revision_id')='text')) OR EXISTS (
    SELECT 1 FROM occurrence_entities oe JOIN derivation_inputs i
      ON i.input_kind='occurrence' AND i.input_id=oe.occurrence_id
    WHERE i.derived_kind='memory_item' AND i.derived_id=m.item_id AND i.created_seq<=:k
      AND oe.entity_id=:entity AND oe.created_seq<=:k
      AND CAST(json_extract(oe.payload,'$.effective_from_utc_us') AS INTEGER)<=:d
      AND NOT EXISTS (SELECT 1 FROM entity_retractions er
          WHERE json_extract(er.payload,'$.target_kind.binding.binding_id')=oe.binding_id AND er.created_seq<=:k
            AND CAST(json_extract(er.payload,'$.effective_utc_us') AS INTEGER)<=:d)))";

fn validate_page(limit: usize, offset: usize) -> Result<()> {
    require(
        (1..=MAX_LIMIT).contains(&limit) && i64::try_from(offset).is_ok(),
        "limit must be 1 through 100 and offset must fit a signed integer",
    )
}

impl Store {
    fn memory_read<T>(
        &self,
        d: i64,
        known: Known,
        read: impl FnOnce(&Connection, View, u64) -> Result<T>,
    ) -> Result<T> {
        let mut conn = self.read_connection()?;
        register_unicode_functions(&conn)?;
        let tx = conn.transaction().map_err(sql)?;
        let info = meta(&tx)?;
        erasable::require_v5(&info)?;
        let k = resolve(&tx, known)?;
        let head = resolve(&tx, Known::Latest)?;
        let snapshot_root = root_at(&tx, k)?;
        checkpoint::verify_head(&tx, &info, k, &snapshot_root)?;
        let result = read(
            &tx,
            View {
                store_id: info.store_id,
                known_seq: k,
                valid_at_utc_us: d,
                snapshot_root,
            },
            head,
        )?;
        tx.commit().map_err(sql)?;
        erasable::check_disclosure_since(&conn, head)?;
        Ok(result)
    }

    pub fn get_context(&self, d: i64, known: Known, query: &ContextQuery) -> Result<ContextBundle> {
        self.get_context_with_index(d, known, query, &self.path().with_file_name("search.db"))
    }

    pub fn get_context_with_index(
        &self,
        d: i64,
        known: Known,
        query: &ContextQuery,
        index: &Path,
    ) -> Result<ContextBundle> {
        validate_page(query.limit, 0)?;
        self.memory_read(d, known, |conn, view, head| {
            let filter = MemoryFilter {
                scope: query.scope.clone(),
                subject_key: query.topic.clone(),
                query: query.query.clone(),
                limit: query.limit,
                ..Default::default()
            };
            let memory_ids = search::candidates(
                conn,
                &view,
                index,
                DocumentKind::Memory,
                query.query.as_deref(),
            )?;
            let observation_ids = search::candidates(
                conn,
                &view,
                index,
                DocumentKind::Observation,
                query.query.as_deref(),
            )?;
            let page = CardPage::with_candidates(query.limit, memory_ids.as_deref());
            let facts_and_preferences = memory_cards(
                conn,
                &view,
                &filter,
                query.entity_id.as_deref(),
                MemorySelection::Context,
                query.include_superseded,
                page,
            )?;
            let options = CommitmentFilter {
                entity_id: query.entity_id.clone(),
                limit: query.limit,
                ..Default::default()
            };
            let commitments = commitment_cards(conn, &view, head, &options, Some(query), page)?;
            let (conflicts, _) = conflicts(conn, &view, head, query, true, page)?;
            let observations = observation_cards(
                conn,
                &view,
                &ObservationFilter {
                    target_key: query.topic.clone(),
                    scope: query.scope.clone(),
                    query: query.query.clone(),
                    status: Some(ObservationStatus::Active),
                    ..Default::default()
                },
                query.entity_id.as_deref(),
                CardPage::with_candidates(query.limit, observation_ids.as_deref()),
            )?;
            Ok(ContextBundle {
                coverage_gaps: coverage(
                    conn,
                    &view,
                    query.topic.as_deref(),
                    query.scope.as_deref(),
                )?,
                view,
                facts_and_preferences,
                commitments,
                conflicts,
                observations,
            })
        })
    }

    pub fn get_memory(&self, d: i64, known: Known, id: &str) -> Result<MemoryDetail> {
        self.memory_read(d, known, |conn, view, _| memory_detail(conn, &view, id))
    }

    pub fn get_memories(&self, d: i64, known: Known, ids: &[String]) -> Result<MemoryBatch> {
        self.memory_read(d, known, |conn, view, _| {
            let mut seen = std::collections::BTreeSet::new();
            let mut items = Vec::new();
            let mut missing_ids = Vec::new();
            for id in ids.iter().filter(|id| seen.insert(id.as_str())) {
                match memory_detail(conn, &view, id) {
                    Ok(detail) => items.push(detail),
                    Err(e) if matches!(e.code, "FORGOTTEN" | "NOT_FOUND") => {
                        missing_ids.push(id.clone())
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(MemoryBatch {
                view,
                items,
                missing_ids,
            })
        })
    }

    pub fn get_lineage(&self, d: i64, known: Known, id: &str) -> Result<Vec<MemoryEdge>> {
        self.memory_read(d, known, |conn, view, _| {
            write::reject_forgotten(conn, id)?;
            require_item_at(conn, &view, id)?;
            Ok(get_edges(conn, &view, id)?
                .into_iter()
                .map(|row| row.edge)
                .collect())
        })
    }

    pub fn list_memories(&self, d: i64, known: Known, filter: &MemoryFilter) -> Result<MemoryList> {
        self.list_memories_with_index(d, known, filter, &self.path().with_file_name("search.db"))
    }

    pub fn memory_cards_by_ids(
        &self,
        d: i64,
        known: Known,
        ids: &[String],
        status: Option<MemoryStatus>,
    ) -> Result<Vec<ContextMemoryCard>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let encoded = serde_json::to_string(ids).map_err(|e| error("JSON", e))?;
        let filter = MemoryFilter {
            status,
            limit: ids.len(),
            ..Default::default()
        };
        let cards = self.memory_read(d, known, |conn, view, _| {
            memory_cards(
                conn,
                &view,
                &filter,
                None,
                MemorySelection::All,
                false,
                CardPage::with_candidates(ids.len(), Some(&encoded)),
            )
        })?;
        let mut by_id: BTreeMap<String, ContextMemoryCard> =
            cards.into_iter().map(|c| (c.item_id.clone(), c)).collect();
        Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
    }

    pub fn list_memories_with_index(
        &self,
        d: i64,
        known: Known,
        filter: &MemoryFilter,
        index: &Path,
    ) -> Result<MemoryList> {
        validate_page(filter.limit, filter.offset)?;
        self.memory_read(d, known, |conn, view, _| {
            let candidates = search::candidates(
                conn,
                &view,
                index,
                DocumentKind::Memory,
                filter.query.as_deref(),
            )?;
            let mut memories = memory_cards(
                conn,
                &view,
                filter,
                None,
                MemorySelection::All,
                false,
                CardPage::with_candidates(filter.limit + 1, candidates.as_deref()),
            )?;
            let has_more = memories.len() > filter.limit;
            memories.truncate(filter.limit);
            Ok(MemoryList {
                view,
                memories,
                limit: filter.limit,
                offset: filter.offset,
                has_more,
            })
        })
    }

    pub fn list_commitments(
        &self,
        d: i64,
        known: Known,
        filter: &CommitmentFilter,
    ) -> Result<CommitmentList> {
        validate_page(filter.limit, filter.offset)?;
        self.memory_read(d, known, |conn, view, head| {
            let mut commitments =
                commitment_cards(conn, &view, head, filter, None, (filter.limit + 1).into())?;
            let has_more = commitments.len() > filter.limit;
            commitments.truncate(filter.limit);
            Ok(CommitmentList {
                view,
                commitments,
                limit: filter.limit,
                offset: filter.offset,
                has_more,
            })
        })
    }

    pub fn workbench_memories(
        &self,
        d: i64,
        known: Known,
        topic: Option<&str>,
        entity: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<ContextMemoryCard>> {
        self.memory_read(d, known, |conn, view, _| {
            memory_cards(
                conn,
                &view,
                &MemoryFilter {
                    subject_key: topic.map(str::to_owned),
                    status: Some(MemoryStatus::Active),
                    ..Default::default()
                },
                entity,
                MemorySelection::Workbench,
                false,
                limit.unwrap_or(usize::MAX).into(),
            )
        })
    }

    /// Entity IDs and evidence occurrence IDs associated with currently visible memories.
    pub fn workbench_memory_associations(
        &self,
        d: i64,
        known: Known,
    ) -> Result<Vec<(String, String, bool)>> {
        self.memory_read(d, known, |conn, view, _| {
            let mut stmt = conn.prepare_cached(&format!("WITH projected AS ({PROJECT_MEMORY})
                SELECT e.to_id,e.from_id,0 FROM memory_edges e JOIN projected m ON m.item_id=e.to_id
                JOIN entities n ON n.entity_id=e.from_id AND n.created_seq<=:k
                WHERE e.edge_kind NOT GLOB 'evolves_*' AND {EDGE_VISIBILITY} AND m.effective_status='active'
                UNION SELECT i.derived_id,i.input_id,1 FROM derivation_inputs i JOIN projected m ON m.item_id=i.derived_id
                WHERE i.derived_kind='memory_item' AND i.input_kind='occurrence' AND i.created_seq<=:k AND m.effective_status='active'"))
                .map_err(sql)?;
            stmt.query_map(named_params! {":k":view.known_seq,":d":view.valid_at_utc_us}, |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            }).map_err(sql)?.map(|row| row.map_err(sql)).collect()
        })
    }

    pub fn workbench_open_commitments(
        &self,
        d: i64,
        known: Known,
        topic: Option<&str>,
    ) -> Result<Vec<CommitmentCard>> {
        self.memory_read(d, known, |conn, view, head| {
            let context = ContextQuery {
                topic: topic.map(str::to_owned),
                ..Default::default()
            };
            commitment_cards(
                conn,
                &view,
                head,
                &CommitmentFilter::default(),
                Some(&context),
                usize::MAX.into(),
            )
        })
    }

    pub fn workbench_topics(
        &self,
        d: i64,
        known: Known,
    ) -> Result<BTreeMap<String, WorkbenchTopic>> {
        self.memory_read(d, known, |conn, view, _| {
            let mut topics = BTreeMap::<String, WorkbenchTopic>::new();
            let mut coverage_keys = conn
                .prepare_cached(
                    "SELECT DISTINCT topic_key FROM coverage_records WHERE tx_seq<=?1 AND expected_from_utc_us<=?2",
                )
                .map_err(sql)?;
            for key in coverage_keys
                .query_map(params![view.known_seq, view.valid_at_utc_us], |r| {
                    r.get::<_, String>(0)
                })
                .map_err(sql)?
            {
                topics.entry(key.map_err(sql)?).or_insert(WorkbenchTopic {
                    decisions: Vec::new(),
                    coverage_only: true,
                });
            }
            let mut content_keys = conn.prepare_cached(
                "SELECT c.matter_key FROM commitments c JOIN memory_items m USING(item_id)
                  WHERE c.created_seq<=?1 AND m.status<>'forgotten' AND (m.valid_from_utc_us IS NULL OR m.valid_from_utc_us<=?2)
                UNION SELECT DISTINCT j.value FROM record_occurrences o JOIN json_each(o.occurrence_json,'$.topics') j
                  WHERE o.created_seq<=?1 AND (json_extract(o.occurrence_json,'$.observed_utc_us') IS NULL OR CAST(json_extract(o.occurrence_json,'$.observed_utc_us') AS INTEGER)<=?2)
                    AND NOT EXISTS (SELECT 1 FROM projection_outbox p WHERE p.event_kind='forget' AND p.object_id=o.revision_id AND json_type(p.payload_json,'$.revision_id')='text')",
            )
            .map_err(sql)?;
            for key in content_keys
                .query_map(params![view.known_seq, view.valid_at_utc_us], |r| {
                    r.get::<_, String>(0)
                })
                .map_err(sql)?
            {
                let entry = topics.entry(key.map_err(sql)?).or_default();
                entry.coverage_only = false;
            }
            for row in indexed::rows::<Decision>(
                conn,
                indexed::DECISION,
                "WHERE created_seq<=? ORDER BY created_seq DESC,decision_key",
                [view.known_seq],
            )? {
                let entry = topics.entry(row.value.topic_key.clone()).or_default();
                entry.coverage_only = false;
                entry.decisions.push(row.value);
            }
            Ok(topics)
        })
    }

    pub fn workbench_overview(&self, d: i64, known: Known) -> Result<WorkbenchOverview> {
        self.memory_read(d, known, |conn, view, head| {
            let query = ContextQuery {
                limit: 8,
                ..Default::default()
            };
            let recent_memories = memory_cards(
                conn,
                &view,
                &MemoryFilter {
                    status: Some(MemoryStatus::Active),
                    ..Default::default()
                },
                None,
                MemorySelection::All,
                false,
                8.into(),
            )?;
            let urgent_commitments = commitment_cards(
                conn,
                &view,
                head,
                &CommitmentFilter::default(),
                Some(&query),
                8.into(),
            )?;
            let coverage = coverage(conn, &view, None, None)?;
            let (_, formal_conflicts) = conflicts(conn, &view, head, &query, false, 8.into())?;
            let counts = overview_counts(conn, &view, head, formal_conflicts)?;
            let recent_observations = observation_cards(
                conn,
                &view,
                &ObservationFilter {
                    status: Some(ObservationStatus::Active),
                    ..Default::default()
                },
                None,
                6.into(),
            )?;
            Ok(WorkbenchOverview {
                view,
                schema_version: 5,
                counts,
                recent_memories,
                recent_observations,
                urgent_commitments,
                coverage,
            })
        })
    }
}

fn memory_detail(conn: &Connection, view: &View, id: &str) -> Result<MemoryDetail> {
    write::reject_forgotten(conn, id)?;
    let item = item_at(conn, view, id)?;
    let (commitment, commitment_updates) = commitment_history(conn, view.known_seq, id)?;
    let item_evidence = evidence(conn, view.known_seq, id)?;
    let (incoming_edges, outgoing_edges) = get_edges(conn, view, id)?
        .into_iter()
        .partition(|edge| edge.to_id == id);
    let case_skill = case_skill_at(conn, view, id)?;
    Ok(MemoryDetail {
        view: view.clone(),
        item,
        commitment,
        commitment_updates,
        case_skill,
        item_evidence,
        incoming_edges,
        outgoing_edges,
    })
}

fn require_item_at(conn: &Connection, view: &View, id: &str) -> Result<()> {
    let exists: bool = conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM memory_items WHERE item_id=? AND created_seq<=? AND (valid_from_utc_us IS NULL OR valid_from_utc_us<=?))").map_err(sql)?
        .query_row(params![id,view.known_seq,view.valid_at_utc_us], |r| r.get(0)).map_err(sql)?;
    if !exists {
        return Err(error("NOT_FOUND", "memory item at requested watermark"));
    }
    Ok(())
}

fn item_at(conn: &Connection, view: &View, id: &str) -> Result<MemoryItem> {
    let query = format!(
        "SELECT m.payload_json,m.effective_status,
        (SELECT MIN(e.valid_from_utc_us) FROM memory_edges e WHERE {VISIBLE_REPLACEMENT})
        FROM ({PROJECT_MEMORY} AND m.item_id=:id) m"
    );
    let (raw, status, end): (Vec<u8>, String, Option<i64>) = conn
        .prepare_cached(&query)
        .map_err(sql)?
        .query_row(
            named_params! {":d":view.valid_at_utc_us,":k":view.known_seq,":id":id},
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(sql)?
        .ok_or_else(|| error("NOT_FOUND", "memory item at requested watermark"))?;
    let mut item: MemoryItem = strict_json(&raw)?;
    item.status = decode_enum(&status)?;
    if let Some(end) = end {
        item.valid_to_utc_us = Some(item.valid_to_utc_us.map_or(end, |old| old.min(end)));
    }
    restore_item(conn, view.known_seq, &mut item)?;
    Ok(item)
}

fn decode_enum<T: serde::de::DeserializeOwned>(value: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(value.to_owned()))
        .map_err(|e| error("MATERIALIZED_MISMATCH", e))
}

fn restore_item(conn: &Connection, seq: u64, item: &mut MemoryItem) -> Result<()> {
    if item.body_text.is_none()
        && let Some(digest) = &item.body_blob_sha256
    {
        item.restore_body(&erasable::bytes(conn, 5, seq, digest)?)?;
    }
    Ok(())
}

fn read_item(conn: &Connection, seq: u64, raw: &[u8]) -> Result<MemoryItem> {
    let mut item = strict_json(raw)?;
    restore_item(conn, seq, &mut item)?;
    Ok(item)
}

fn observation_text(conn: &Connection, seq: u64, raw: &[u8]) -> Result<Observation> {
    let mut o: Observation = strict_json(raw)?;
    if let Some(digest) = &o.body_blob_sha256 {
        o.restore_summary(&erasable::bytes(conn, 5, seq, digest)?)?;
    }
    Ok(o)
}

const ITEM_EVIDENCE: &str = "SELECT created_seq,json_object('item_id',item_id,'anchor_id',anchor_id,'occurrence_id',occurrence_id,'role',role,'source_family_hash',source_family_hash) FROM item_evidence";

fn evidence(conn: &Connection, k: u64, id: &str) -> Result<Vec<ItemEvidence>> {
    indexed::rows(
        conn,
        ITEM_EVIDENCE,
        "WHERE item_id=? AND created_seq<=? ORDER BY created_seq,source_family_hash,role,anchor_id,occurrence_id",
        params![id, k],
    )
    .map(|rows| rows.into_iter().map(|row| row.value).collect())
}

fn get_edges(conn: &Connection, view: &View, id: &str) -> Result<Vec<MemoryDetailEdge>> {
    let query = format!("SELECT e.payload_json,f.payload_json,t.payload_json FROM memory_edges e
        LEFT JOIN memory_items f ON f.item_id=e.from_id AND f.created_seq<=:k
        JOIN memory_items t ON t.item_id=e.to_id
        WHERE (e.from_id=:id OR e.to_id=:id) AND {EDGE_VISIBILITY}
        AND (EXISTS (SELECT 1 FROM ({PROJECT_MEMORY} AND m.item_id=e.from_id) f WHERE f.effective_status<>'retracted')
             OR (e.edge_kind NOT GLOB 'evolves_*' AND NOT EXISTS (SELECT 1 FROM memory_items f WHERE f.item_id=e.from_id AND f.created_seq<=:k)))
        AND EXISTS (SELECT 1 FROM ({PROJECT_MEMORY} AND m.item_id=e.to_id) t WHERE t.effective_status<>'retracted')
        ORDER BY e.tx_from_seq,e.edge_id");
    conn.prepare_cached(&query)
        .map_err(sql)?
        .query_map(
            named_params! {":d":view.valid_at_utc_us,":k":view.known_seq,":id":id},
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            },
        )
        .map_err(sql)?
        .map(|row| {
            let (raw, from, to) = row.map_err(sql)?;
            let from_title = from
                .map(|v| read_item(conn, view.known_seq, &v).map(|m| m.title))
                .transpose()?;
            let to_title = read_item(conn, view.known_seq, &to)?.title;
            let edge: MemoryEdge = strict_json(&raw)?;
            let target_title = if edge.to_id == id {
                from_title.clone()
            } else {
                Some(to_title.clone())
            };
            Ok(MemoryDetailEdge {
                edge,
                from_title,
                to_title,
                target_title,
            })
        })
        .collect()
}

fn evolution_stats(conn: &Connection, view: &View, id: &str) -> Result<(usize, bool)> {
    let query = format!("SELECT COUNT(*),COALESCE(MAX(e.edge_kind='evolves_challenges' AND p.effective_status='active'),0)
        FROM memory_edges e JOIN ({PROJECT_MEMORY}) p ON p.item_id=CASE WHEN e.from_id=:id THEN e.to_id ELSE e.from_id END
        WHERE (e.from_id=:id OR e.to_id=:id) AND e.edge_kind GLOB 'evolves_*' AND {EDGE_VISIBILITY}
            AND p.effective_status<>'retracted'");
    conn.prepare_cached(&query)
        .map_err(sql)?
        .query_row(
            named_params! {":d":view.valid_at_utc_us,":k":view.known_seq,":id":id},
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(sql)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MemorySelection {
    All,
    Context,
    CaseSkill,
    Workbench,
}

#[derive(Clone, Copy)]
struct CardPage<'a> {
    take: usize,
    ids: Option<&'a str>,
}

impl<'a> CardPage<'a> {
    fn with_candidates(take: usize, ids: Option<&'a str>) -> Self {
        Self { take, ids }
    }

    fn predicate(self, id: &str) -> String {
        match self.ids {
            Some(_) => format!("AND {id} IN (SELECT value FROM json_each(:ids))"),
            None => "AND :ids IS NULL".into(),
        }
    }
}

impl From<usize> for CardPage<'_> {
    fn from(take: usize) -> Self {
        Self { take, ids: None }
    }
}

fn memory_cards(
    conn: &Connection,
    view: &View,
    filter: &MemoryFilter,
    entity: Option<&str>,
    selection: MemorySelection,
    include_superseded: bool,
    page: CardPage<'_>,
) -> Result<Vec<ContextMemoryCard>> {
    let predicate = page.predicate("m.item_id");
    let order = match selection {
        MemorySelection::All | MemorySelection::Workbench => {
            "m.occurred_from_utc_us DESC NULLS LAST,"
        }
        _ => "",
    };
    let take = page.take;
    let query = format!("SELECT m.payload_json, m.effective_status,
        (SELECT COUNT(*) FROM item_evidence i WHERE i.item_id=m.item_id AND i.created_seq<=:k),
        (SELECT COUNT(DISTINCT i.source_family_hash) FROM item_evidence i WHERE i.item_id=m.item_id AND i.created_seq<=:k)
        FROM ({PROJECT_MEMORY} AND (:scope IS NULL OR m.scope=:scope) AND (:subject IS NULL OR m.subject_key=:subject OR (:workbench AND m.scope=:subject))
            AND (:kind IS NULL OR m.kind=:kind) AND (:epistemic IS NULL OR m.epistemic_level=:epistemic)
            AND (:context=0 OR m.kind<>'commitment')
            AND (:case_skill=0 OR EXISTS (SELECT 1 FROM case_skills s WHERE s.item_id=m.item_id AND s.created_seq<=:k))
            AND {ENTITY_MATCH} {predicate}) m
        WHERE (:status IS NULL OR m.effective_status=:status)
          AND (:context=0 OR m.effective_status='active' OR (:superseded AND m.effective_status='superseded'))
          AND (:query IS NULL OR boatmem_contains(m.title,:query) OR boatmem_contains(m.body_text,:query)
              OR (m.body_text IS NULL AND m.body_blob_sha256 IS NOT NULL))
        ORDER BY {order}m.created_seq DESC,m.item_id LIMIT :take OFFSET :offset");
    let search = filter
        .query
        .as_deref()
        .filter(|text| !text.is_empty())
        .map(str::to_lowercase);
    let sql_search = search.as_deref();
    let (sql_take, sql_offset) = if search.is_some() {
        (-1, 0)
    } else {
        (i64::try_from(take).unwrap_or(-1), filter.offset)
    };
    let mut remaining_offset = if search.is_some() { filter.offset } else { 0 };
    let mut stmt = conn.prepare_cached(&query).map_err(sql)?;
    let mut rows = stmt.query(named_params!{":k":view.known_seq, ":d":view.valid_at_utc_us, ":scope":filter.scope, ":subject":filter.subject_key,
        ":kind":filter.kind.map(enum_value).transpose()?, ":epistemic":filter.epistemic_level.map(enum_value).transpose()?,
        ":status":filter.status.map(enum_value).transpose()?, ":context":selection == MemorySelection::Context, ":case_skill":selection == MemorySelection::CaseSkill, ":superseded":include_superseded,
        ":query":sql_search, ":entity":entity, ":take":sql_take, ":offset":sql_offset,
        ":workbench":selection == MemorySelection::Workbench, ":ids":page.ids}).map_err(sql)?;
    let mut cards = Vec::new();
    while cards.len() < take
        && let Some(row) = rows.next().map_err(sql)?
    {
        let mut item: MemoryItem = strict_json(&row.get::<_, Vec<u8>>(0).map_err(sql)?)?;
        let status = decode_enum(&row.get::<_, String>(1).map_err(sql)?)?;
        restore_item(conn, view.known_seq, &mut item)?;
        let text = item.body_text;
        if search.as_ref().is_some_and(|needle| {
            !item.title.to_lowercase().contains(needle)
                && !text
                    .as_ref()
                    .is_some_and(|body| body.to_lowercase().contains(needle))
        }) {
            continue;
        }
        if remaining_offset > 0 {
            remaining_offset -= 1;
            continue;
        }
        let (evolves_count, challenged) = if status == MemoryStatus::Retracted {
            (0, false)
        } else {
            evolution_stats(conn, view, &item.item_id)?
        };
        cards.push(ContextMemoryCard {
            item_id: item.item_id,
            kind: item.kind,
            subject_key: item.subject_key,
            scope: item.scope,
            title: item.title,
            body_excerpt: text.map(|text| text.chars().take(240).collect()),
            epistemic_level: item.epistemic_level,
            date_precision: item.date_precision,
            occurred_from_utc_us: item.occurred_from_utc_us,
            occurred_to_utc_us: item.occurred_to_utc_us,
            status,
            evidence_count: row.get(2).map_err(sql)?,
            source_family_count: row.get(3).map_err(sql)?,
            evolves_count,
            challenged: challenged && status == MemoryStatus::Active,
        });
    }
    Ok(cards)
}

fn commitment_history(
    conn: &Connection,
    k: u64,
    id: &str,
) -> Result<(Option<Commitment>, Vec<CommitmentUpdate>)> {
    let rows = indexed::rows::<Row>(
        conn,
        "SELECT tx_seq,payload_json FROM projection_outbox",
        "WHERE event_kind='memory_item' AND object_id=? AND tx_seq<=? AND json_extract(payload_json,'$.table') IN ('commitment','commitment_update') ORDER BY tx_seq,outbox_seq",
        params![id, k],
    )?;
    let mut current = None::<Commitment>;
    let mut history = Vec::new();
    for row in rows {
        match row.value {
            Row::Commitment(mut value) => {
                if let Some(digest) = &value.body_blob_sha256 {
                    value.restore_condition(&erasable::bytes(conn, 5, k, digest)?)?;
                }
                current = Some(value);
            }
            Row::CommitmentUpdate(mut update) => {
                if let Some(digest) = &update.body_blob_sha256 {
                    update.restore_condition(&erasable::bytes(conn, 5, k, digest)?)?;
                }
                current
                    .as_mut()
                    .ok_or_else(|| error("MATERIALIZED_MISMATCH", "missing original commitment"))?
                    .apply_update(&update)?;
                history.push(update);
            }
            _ => unreachable!("filtered commitment history"),
        }
    }
    Ok((current, history))
}

// Project all protected condition versions as candidate postings so an index at head also
// serves older watermarks. Query-time verification only matches the effective condition.
fn condition_texts(conn: &Connection, k: u64, id: &str, all: bool) -> Result<Vec<String>> {
    let limit = if all { -1 } else { 1 };
    let rows = indexed::rows::<Row>(
        conn,
        "SELECT tx_seq,payload_json FROM projection_outbox",
        "WHERE event_kind='memory_item' AND object_id=? AND tx_seq<=? AND json_extract(payload_json,'$.table') IN ('commitment','commitment_update') AND (json_type(payload_json,'$.record.body_blob_sha256')='text' OR json_type(payload_json,'$.record.condition_text')='text') ORDER BY tx_seq DESC,outbox_seq DESC LIMIT ?",
        params![id, k, limit],
    )?;
    let mut texts = Vec::new();
    for row in rows {
        let text = match row.value {
            Row::Commitment(mut c) if c.body_blob_sha256.is_some() => {
                c.restore_condition(&erasable::bytes(
                    conn,
                    5,
                    k,
                    c.body_blob_sha256.as_ref().unwrap(),
                )?)?;
                c.condition_text
            }
            Row::CommitmentUpdate(mut u) if u.body_blob_sha256.is_some() => {
                u.restore_condition(&erasable::bytes(
                    conn,
                    5,
                    k,
                    u.body_blob_sha256.as_ref().unwrap(),
                )?)?;
                u.condition_text
            }
            Row::Commitment(c) => c.condition_text,
            Row::CommitmentUpdate(u) => u.condition_text,
            _ => None,
        };
        texts.extend(text);
    }
    Ok(texts)
}

fn project_commitments(latest: bool) -> String {
    if latest {
        return "SELECT c.* FROM commitments c WHERE c.created_seq<=:k".into();
    }
    let history_field = |field, integer| {
        let expression = format!("json_extract(p.payload_json,'$.record.{field}')");
        let value = if integer {
            format!("CAST({expression} AS INTEGER)")
        } else {
            expression.clone()
        };
        format!("(SELECT {value} FROM projection_outbox p WHERE p.event_kind='memory_item'
            AND p.object_id=c.item_id AND p.tx_seq<=:k AND json_extract(p.payload_json,'$.table') IN ('commitment','commitment_update')
            AND {expression} IS NOT NULL ORDER BY p.tx_seq DESC,p.outbox_seq DESC LIMIT 1) AS {field}")
    };
    format!("SELECT c.item_id,c.promisor_entity_id,c.promisee_entity_id,c.matter_key,c.created_seq,{},{}
        FROM commitments c WHERE c.created_seq<=:k", history_field("fulfillment_status", false), history_field("due_utc_us", true))
}

const OPEN: &str = "c.fulfillment_status IN ('proposed','committed','contested')";

fn commitment_cards(
    conn: &Connection,
    view: &View,
    head: u64,
    filter: &CommitmentFilter,
    context: Option<&ContextQuery>,
    page: CardPage<'_>,
) -> Result<Vec<CommitmentCard>> {
    let take = page.take;
    let predicate = page.predicate("m.item_id");
    let projected = project_commitments(view.known_seq == head);
    let search = context
        .and_then(|q| q.query.as_ref())
        .or(filter.query.as_ref())
        .filter(|text| !text.is_empty())
        .map(|text| text.to_lowercase());
    let sql_search = search.as_deref();
    let (sql_take, sql_offset) = if search.is_some() {
        (-1, 0)
    } else {
        (i64::try_from(take).unwrap_or(-1), filter.offset)
    };
    let mut remaining_offset = if search.is_some() { filter.offset } else { 0 };
    // Start from the smaller commitment table for unfiltered reads. With a posting list,
    // the planner can instead probe commitments by candidate ID.
    let join = if page.ids.is_none() {
        "CROSS JOIN"
    } else {
        "JOIN"
    };
    let query = format!("SELECT c.item_id,m.title,m.scope,m.effective_status,({OPEN} AND COALESCE(c.due_utc_us<:d,0)) AS overdue,
            c.matter_key,m.payload_json
        FROM ({projected}) c {join} ({PROJECT_MEMORY} {predicate}) m ON c.item_id=m.item_id
        WHERE m.effective_status='active' AND (:open=0 OR {OPEN})
        AND (:entity IS NULL OR c.promisor_entity_id=:entity OR c.promisee_entity_id=:entity)
        AND (:promisor IS NULL OR c.promisor_entity_id=:promisor) AND (:promisee IS NULL OR c.promisee_entity_id=:promisee)
        AND (:matter IS NULL OR c.matter_key=:matter) AND (:status IS NULL OR c.fulfillment_status=:status)
        AND (:scope IS NULL OR m.scope=:scope) AND (:topic IS NULL OR m.subject_key=:topic OR m.scope=:topic OR c.matter_key=:topic)
        AND (:query IS NULL OR boatmem_contains(m.title,:query) OR boatmem_contains(m.body_text,:query) OR boatmem_contains(c.matter_key,:query)
            OR EXISTS(SELECT 1 FROM projection_outbox p WHERE p.object_id=c.item_id AND p.event_kind='memory_item' AND json_type(p.payload_json,'$.record.body_blob_sha256')='text')
            OR (m.body_text IS NULL AND m.body_blob_sha256 IS NOT NULL))
        AND (:overdue_only=0 OR overdue)
        ORDER BY overdue DESC,c.due_utc_us IS NULL,c.due_utc_us,m.created_seq DESC,c.item_id LIMIT :take OFFSET :offset");
    let mut stmt = conn.prepare_cached(&query).map_err(sql)?;
    let mut rows = stmt.query(named_params!{":d":view.valid_at_utc_us, ":k":view.known_seq, ":open":context.is_some(),
        ":entity":filter.entity_id, ":promisor":filter.promisor_entity_id, ":promisee":filter.promisee_entity_id, ":matter":filter.matter_key,
        ":status":filter.fulfillment_status.map(enum_value).transpose()?, ":scope":context.and_then(|q| q.scope.as_deref()), ":topic":context.and_then(|q| q.topic.as_deref()),
        ":query":sql_search, ":overdue_only":filter.overdue_only, ":take":sql_take, ":offset":sql_offset, ":ids":page.ids}).map_err(sql)?;
    let mut commitments = Vec::new();
    while commitments.len() < take
        && let Some(row) = rows.next().map_err(sql)?
    {
        let id: String = row.get(0).map_err(sql)?;
        let mut item: MemoryItem = strict_json(&row.get::<_, Vec<u8>>(6).map_err(sql)?)?;
        restore_item(conn, view.known_seq, &mut item)?;
        let commitment = commitment_history(conn, view.known_seq, &id)?
            .0
            .ok_or_else(|| error("MATERIALIZED_MISMATCH", "missing commitment"))?;
        let title = item.title;
        if let Some(needle) = &search {
            let matter: String = row.get(5).map_err(sql)?;
            if ![
                Some(title.as_str()),
                Some(&matter),
                item.body_text.as_deref(),
                commitment
                    .body_blob_sha256
                    .as_ref()
                    .and(commitment.condition_text.as_deref()),
            ]
            .into_iter()
            .flatten()
            .any(|s| s.to_lowercase().contains(needle))
            {
                continue;
            }
        }
        if remaining_offset > 0 {
            remaining_offset -= 1;
            continue;
        }
        let direction = filter.entity_id.as_ref().and_then(|id| {
            match (
                id == &commitment.promisor_entity_id,
                id == &commitment.promisee_entity_id,
            ) {
                (true, true) => Some(CommitmentDirection::SelfCommitment),
                (true, false) => Some(CommitmentDirection::Outgoing),
                (false, true) => Some(CommitmentDirection::Incoming),
                _ => None,
            }
        });
        commitments.push(CommitmentCard {
            commitment,
            title,
            scope: row.get(2).map_err(sql)?,
            status: decode_enum(&row.get::<_, String>(3).map_err(sql)?)?,
            direction,
            overdue: row.get(4).map_err(sql)?,
        });
    }
    Ok(commitments)
}

fn coverage(
    conn: &Connection,
    view: &View,
    topic: Option<&str>,
    scope: Option<&str>,
) -> Result<Vec<CoverageSummary>> {
    indexed::rows::<CoverageRecord>(
        conn,
        "SELECT tx_seq,json_object('coverage_id',coverage_id,'topic_key',topic_key,'source_scope',source_scope,'expected_from_utc_us',CAST(expected_from_utc_us AS TEXT),'expected_to_utc_us',CAST(expected_to_utc_us AS TEXT),'covered_through_utc_us',CAST(covered_through_utc_us AS TEXT),'status',status,'receipt',json(receipt_json)) FROM (
            SELECT tx_seq,coverage_id,topic_key,source_scope,expected_from_utc_us,expected_to_utc_us,covered_through_utc_us,status,receipt_json,
                ROW_NUMBER() OVER (PARTITION BY topic_key,source_scope ORDER BY expected_to_utc_us DESC,tx_seq DESC,coverage_id DESC) AS rn
            FROM coverage_records
            WHERE tx_seq<=?1 AND expected_from_utc_us<=?2 AND (?3 IS NULL OR topic_key=?3) AND (?4 IS NULL OR source_scope=?4)
        )",
        "WHERE rn=1 ORDER BY topic_key,source_scope,expected_from_utc_us,coverage_id",
        params![view.known_seq, view.valid_at_utc_us, topic, scope],
    )?
        .into_iter().map(|row| {
            let r = row.value;
            let latest_evidence_utc_us = r.receipt.get("latest_evidence_utc_us")
                .and_then(|value| value.as_i64().or_else(|| value.as_str()?.parse().ok()))
                .or(r.covered_through_utc_us);
            Ok(CoverageSummary { coverage_id:r.coverage_id, topic_key:r.topic_key, source_scope:r.source_scope, status:r.status,
                expected_from_utc_us:r.expected_from_utc_us, expected_to_utc_us:r.expected_to_utc_us,
                covered_through_utc_us:r.covered_through_utc_us, latest_evidence_utc_us })
        }).collect()
}

fn challenge_candidates() -> String {
    format!("FROM memory_edges e CROSS JOIN projected f ON f.item_id=e.from_id CROSS JOIN projected t ON t.item_id=e.to_id
    WHERE e.edge_kind='evolves_challenges' AND {EDGE_VISIBILITY} AND f.effective_status='active' AND t.effective_status='active'")
}

fn conflicts(
    conn: &Connection,
    view: &View,
    head: u64,
    filter: &ContextQuery,
    working_conflicts: bool,
    page: CardPage<'_>,
) -> Result<(Vec<ConflictCard>, usize)> {
    let needle = filter
        .query
        .as_deref()
        .filter(|q| !q.is_empty())
        .map(str::to_lowercase);
    let mut cards = Vec::new();
    if working_conflicts {
        let query = format!("WITH projected AS NOT MATERIALIZED ({PROJECT_MEMORY} AND {ENTITY_MATCH})
            SELECT e.edge_id,e.from_id,e.to_id,e.rationale,e.scope,f.payload_json,t.payload_json,e.basis_anchor_id {} AND (:scope IS NULL OR e.scope=:scope)
            AND (:topic IS NULL OR f.subject_key=:topic OR t.subject_key=:topic OR f.scope=:topic OR t.scope=:topic)
            AND (:query IS NULL OR boatmem_contains(f.title,:query) OR boatmem_contains(t.title,:query)
                OR boatmem_contains(f.body_text,:query) OR boatmem_contains(t.body_text,:query) OR f.body_blob_sha256 IS NOT NULL OR t.body_blob_sha256 IS NOT NULL)
            ORDER BY e.tx_from_seq DESC,e.edge_id", challenge_candidates());
        let mut stmt = conn.prepare_cached(&query).map_err(sql)?;
        let mut rows = stmt.query(named_params!{":d":view.valid_at_utc_us,":k":view.known_seq,":scope":filter.scope,":topic":filter.topic,":query":needle.as_deref(),":entity":filter.entity_id}).map_err(sql)?;
        let reader = reader::snapshot_reader(conn, view)?;
        while cards.len() < filter.limit
            && let Some(row) = rows.next().map_err(sql)?
        {
            if let Some(anchor) = row.get::<_, Option<String>>(7).map_err(sql)?
                && !reader.packet_source_visible("anchor", &anchor)?
            {
                continue;
            }
            let from = read_item(
                conn,
                view.known_seq,
                &row.get::<_, Vec<u8>>(5).map_err(sql)?,
            )?;
            let to = read_item(
                conn,
                view.known_seq,
                &row.get::<_, Vec<u8>>(6).map_err(sql)?,
            )?;
            if needle.as_ref().is_some_and(|q| {
                ![
                    Some(&from.title),
                    from.body_text.as_ref(),
                    Some(&to.title),
                    to.body_text.as_ref(),
                ]
                .into_iter()
                .flatten()
                .any(|s| s.to_lowercase().contains(q))
            }) {
                continue;
            }
            cards.push(ConflictCard::EvolvesChallenges {
                edge_id: row.get(0).map_err(sql)?,
                from_id: row.get(1).map_err(sql)?,
                to_id: row.get(2).map_err(sql)?,
                from_title: from.title,
                to_title: to.title,
                rationale: row.get(3).map_err(sql)?,
                scope: row.get(4).map_err(sql)?,
            });
        }
        let options = CommitmentFilter {
            entity_id: filter.entity_id.clone(),
            fulfillment_status: Some(FulfillmentStatus::Contested),
            limit: filter.limit,
            ..Default::default()
        };
        cards.extend(
            commitment_cards(conn, view, head, &options, Some(filter), page)?
                .into_iter()
                .map(|c| ConflictCard::ContestedCommitment {
                    item_id: c.commitment.item_id,
                    title: c.title,
                    scope: c.scope,
                }),
        );
    }
    // A contested authorization has at least two effective decision events or a formal conflict.
    let decisions = indexed::rows::<Decision>(conn, indexed::DECISION,
        "WHERE created_seq<=?1 AND (?3 IS NULL OR topic_key=?3)
        AND (?4 IS NULL OR boatmem_contains(title,?4))
        AND decision_key IN (SELECT decision_key FROM events WHERE tx_seq<=?1 AND effective_utc_us<=?2 AND epistemic_level<>'hearsay'
            AND kind IN ('decision','conflict') GROUP BY decision_key HAVING COUNT(*)>=2 OR MAX(kind='conflict')) ORDER BY decision_key",
        params![view.known_seq,view.valid_at_utc_us,filter.topic.as_deref().or(filter.scope.as_deref()),needle.as_deref()])?;
    let mut formal_count = 0;
    for row in decisions {
        let decision = row.value;
        if reader::state_on(conn, view, &decision.decision_key)?.authorization == Status::Contested
        {
            formal_count += 1;
            if working_conflicts && cards.len() < filter.limit {
                cards.push(ConflictCard::ContestedDecision {
                    decision_key: decision.decision_key,
                    title: decision.title,
                    topic_key: decision.topic_key,
                });
            }
        }
    }
    cards.truncate(filter.limit);
    Ok((cards, formal_count))
}

fn overview_counts(
    conn: &Connection,
    view: &View,
    head: u64,
    formal_conflicts: usize,
) -> Result<WorkbenchCounts> {
    let projected = project_commitments(view.known_seq == head);
    let challenge = challenge_candidates();
    let query = format!("WITH projected AS ({PROJECT_MEMORY}), open AS (
        SELECT c.* FROM ({projected}) c JOIN projected m ON m.item_id=c.item_id WHERE m.effective_status='active' AND {OPEN}),
        latest_coverage AS (
        SELECT status, ROW_NUMBER() OVER (PARTITION BY topic_key,source_scope ORDER BY expected_to_utc_us DESC,tx_seq DESC,coverage_id DESC) AS rn
        FROM coverage_records WHERE tx_seq<=:k AND expected_from_utc_us<=:d)
        SELECT (SELECT json_group_object(kind,num) FROM (SELECT kind,COUNT(*) num FROM projected WHERE effective_status='active' GROUP BY kind)),
            (SELECT COUNT(*) FROM open), (SELECT COUNT(*) FROM open WHERE due_utc_us<:d),
            (SELECT COUNT(*) FROM open WHERE fulfillment_status='contested')+(SELECT COUNT(*) {challenge}),
            (SELECT COUNT(*) FROM entities WHERE created_seq<=:k),
            (SELECT COUNT(*) FROM record_occurrences o WHERE o.created_seq<=:k AND NOT EXISTS (
                SELECT 1 FROM projection_outbox p WHERE p.event_kind='forget' AND json_type(p.payload_json,'$.revision_id')='text' AND p.object_id=o.revision_id)),
            (SELECT COUNT(*) FROM source_revisions r WHERE r.created_seq<=:k AND NOT EXISTS (
                SELECT 1 FROM projection_outbox p WHERE p.event_kind='forget' AND json_type(p.payload_json,'$.revision_id')='text' AND p.object_id=r.revision_id)),
            (SELECT COUNT(*) FROM candidates c WHERE c.created_seq<=:k AND NOT EXISTS(SELECT 1 FROM reviews r WHERE r.candidate_id=c.candidate_id AND r.created_seq<=:k)),
            (SELECT COALESCE(SUM(status='complete'),0) FROM latest_coverage WHERE rn=1),
            (SELECT COALESCE(SUM(status='partial'),0) FROM latest_coverage WHERE rn=1),
            (SELECT COALESCE(SUM(status='missing'),0) FROM latest_coverage WHERE rn=1)");
    let (mut counts, raw) = conn
        .prepare_cached(&query)
        .map_err(sql)?
        .query_row(
            named_params! {":d":view.valid_at_utc_us,":k":view.known_seq},
            |r| {
                Ok((
                    WorkbenchCounts {
                        open_commitments: r.get(1)?,
                        overdue_commitments: r.get(2)?,
                        active_conflicts: r.get::<_, usize>(3)? + formal_conflicts,
                        entities_total: r.get(4)?,
                        occurrences_total: r.get(5)?,
                        revisions_total: r.get(6)?,
                        pending_candidates: r.get(7)?,
                        coverage_complete: r.get(8)?,
                        coverage_partial: r.get(9)?,
                        coverage_missing: r.get(10)?,
                        ..Default::default()
                    },
                    r.get::<_, String>(0)?,
                ))
            },
        )
        .map_err(sql)?;
    counts.by_kind = strict_json(raw.as_bytes())?;
    counts.active_observations = active_observation_count(conn, view)?;
    let counts_query = format!(
        "SELECT COALESCE(SUM(kind='skill'),0),COALESCE(SUM(kind='case'),0)
        FROM ({PROJECT_MEMORY} AND m.kind IN ('case','skill'))"
    );
    (counts.skills_total, counts.cases_total) = conn
        .prepare_cached(&counts_query)
        .map_err(sql)?
        .query_row(
            named_params! {":k":view.known_seq,":d":view.valid_at_utc_us},
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(sql)?;
    counts.active_memories = counts.by_kind.values().sum();
    Ok(counts)
}

#[cfg(test)]
mod replacement_tests {
    use super::*;

    #[test]
    fn replacement_status_and_end_require_the_same_visible_edge() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE memory_items(item_id,status,payload_json,expires_utc_us,created_seq,valid_from_utc_us);
            CREATE TABLE memory_edges(from_id,to_id,edge_kind,tx_from_seq,tx_to_seq,valid_from_utc_us,valid_to_utc_us,basis_anchor_id);
            CREATE TABLE anchors(anchor_id,revision_id);
            CREATE TABLE projection_outbox(object_id,event_kind,payload_json);
            CREATE TABLE forget_rules(target_kind,target_key,mode,created_seq);
            INSERT INTO memory_items VALUES ('old','superseded','{}',NULL,1,NULL),('new','active','{}',NULL,2,NULL);
            INSERT INTO memory_edges VALUES ('new','old','evolves_replaces',2,NULL,10,20,'basis');
            INSERT INTO anchors VALUES ('basis','fixture-revision');").unwrap();
        let check = |d: i64, k: i64, expected| {
            let query = format!(
                "SELECT m.effective_status, (SELECT MIN(e.valid_from_utc_us) FROM memory_edges e WHERE {VISIBLE_REPLACEMENT}) FROM ({PROJECT_MEMORY} AND m.item_id='old') m"
            );
            let (status, end): (String, Option<i64>) = conn
                .query_row(&query, named_params! {":d":d, ":k":k}, |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .unwrap();
            assert_eq!(status, if expected { "superseded" } else { "active" });
            assert_eq!(end, expected.then_some(10));
        };
        check(10, 1, false);
        check(9, 2, false);
        check(10, 2, true);
        check(19, 2, true);
        check(20, 2, false);
        conn.execute("UPDATE memory_edges SET tx_to_seq=3", [])
            .unwrap();
        check(10, 2, false);
        conn.execute_batch("UPDATE memory_edges SET tx_to_seq=NULL; INSERT INTO forget_rules VALUES ('memory_item','new','audit_retract',3);").unwrap();
        check(10, 2, true);
        check(10, 3, false);
        conn.execute(
            "UPDATE memory_items SET status='forgotten' WHERE item_id='new'",
            [],
        )
        .unwrap();
        check(10, 2, false);
        conn.execute_batch("UPDATE memory_items SET status='active' WHERE item_id='new'; INSERT INTO projection_outbox VALUES ('fixture-revision','forget','{\"revision_id\":\"fixture-revision\"}');").unwrap();
        check(10, 2, false);
    }
}
