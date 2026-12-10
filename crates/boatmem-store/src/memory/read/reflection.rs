use super::*;
use crate::memory::reflection_write::CASE_SKILL;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ObservationFilter {
    pub kind: Option<ObservationKind>,
    pub target_key: Option<String>,
    pub scope: Option<String>,
    pub status: Option<ObservationStatus>,
    pub query: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for ObservationFilter {
    fn default() -> Self {
        Self {
            kind: None,
            target_key: None,
            scope: None,
            status: None,
            query: None,
            limit: default_limit(),
            offset: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ObservationCard {
    #[serde(flatten)]
    pub observation: Observation,
    #[serde(with = "integer")]
    pub created_seq: u64,
    pub derivation_inputs: Vec<DerivationInput>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ObservationDetail {
    pub view: View,
    pub observation: Observation,
    pub derivation_inputs: Vec<DerivationInput>,
    pub rejection: Option<ObservationRejection>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ObservationRejection {
    pub created_seq: u64,
    pub rule: ForgetRule,
}

#[derive(Clone, Debug, Serialize)]
pub struct ObservationList {
    pub view: View,
    pub observations: Vec<ObservationCard>,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkillFilter {
    pub record_kind: Option<CaseSkillKind>,
    pub scope: Option<String>,
    pub status: Option<MemoryStatus>,
    pub query: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for SkillFilter {
    fn default() -> Self {
        Self {
            record_kind: None,
            scope: None,
            status: None,
            query: None,
            limit: default_limit(),
            offset: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SkillCard {
    #[serde(flatten)]
    pub item: ContextMemoryCard,
    pub case_skill: CaseSkill,
}

#[derive(Clone, Debug, Serialize)]
pub struct SkillList {
    pub view: View,
    pub skills: Vec<SkillCard>,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoirFilter {
    pub scope: Option<String>,
    pub subject_key: Option<String>,
    #[serde(with = "integer::optional")]
    pub from_utc_us: Option<i64>,
    #[serde(with = "integer::optional")]
    pub to_utc_us: Option<i64>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for MemoirFilter {
    fn default() -> Self {
        Self {
            scope: None,
            subject_key: None,
            from_utc_us: None,
            to_utc_us: None,
            limit: default_limit(),
            offset: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoirTimeline {
    pub view: View,
    pub buckets: Vec<MemoirBucket>,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoirBucket {
    pub date: Option<String>,
    pub precision: MemoirPrecision,
    pub entries: Vec<MemoirEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoirPrecision {
    Year,
    Month,
    Day,
    Undated,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoirEntry {
    pub is_observation: bool,
    pub date_precision: DatePrecision,
    #[serde(with = "integer::optional")]
    pub occurred_from_utc_us: Option<i64>,
    #[serde(with = "integer::optional")]
    pub occurred_to_utc_us: Option<i64>,
    pub source_family_count: usize,
    #[serde(flatten)]
    pub record: MemoirRecord,
}

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum MemoirRecord {
    Memory {
        item_id: String,
        kind: MemoryKind,
        title: String,
        item_evidence: Vec<ItemEvidence>,
    },
    Observation {
        observation: Box<ObservationCard>,
    },
}

// A synthesis becomes visible once its evidence span is complete. Without an end,
// bound it by the recorded synthesis time and any later dated inputs.
pub(super) const OBSERVATION_VISIBLE: &str = "o.created_seq<=:k AND o.status<>'invalidated'
    AND (o.span_from_utc_us IS NULL OR o.span_from_utc_us<=:d)
    AND (o.span_to_utc_us<=:d OR (o.span_to_utc_us IS NULL
      AND (SELECT recorded_utc_us FROM transactions WHERE tx_seq=o.created_seq)<=:d
      AND NOT EXISTS (SELECT 1 FROM derivation_inputs i
        WHERE i.derived_kind='observation' AND i.derived_id=o.observation_id AND i.created_seq<=:k
          AND (CASE i.input_kind
            WHEN 'memory_item' THEN (SELECT COALESCE(m.occurred_to_utc_us,m.occurred_from_utc_us,m.valid_from_utc_us)
              FROM memory_items m WHERE m.item_id=i.input_id)
            WHEN 'occurrence' THEN (SELECT CAST(json_extract(r.occurrence_json,'$.observed_utc_us') AS INTEGER)
              FROM record_occurrences r WHERE r.occurrence_id=i.input_id)
          END)>:d)))";
pub(super) const OBSERVATION_ACTIVE: &str = "(NOT EXISTS (
    SELECT 1 FROM forget_rules f WHERE ((f.target_kind='observation' AND f.target_key=o.observation_id) OR (f.target_kind='scope' AND (EXISTS(SELECT 1 FROM projection_outbox p WHERE p.event_kind='observation' AND p.object_id=o.observation_id AND p.tx_seq=f.created_seq AND json_extract(p.payload_json,'$.record.forget_id')=f.forget_id))))
      AND f.mode='observation_reject' AND f.created_seq BETWEEN o.created_seq AND :k))";
const OBSERVATION_ENTITY: &str = "(:entity IS NULL OR o.target_key=:entity OR EXISTS (
    SELECT 1 FROM derivation_inputs i WHERE i.derived_kind='observation' AND i.derived_id=o.observation_id
      AND i.created_seq<=:k AND (
        (i.input_kind='memory_item' AND EXISTS (SELECT 1 FROM memory_items m WHERE m.item_id=i.input_id AND m.subject_key=:entity))
        OR (i.input_kind='occurrence' AND EXISTS (
            SELECT 1 FROM occurrence_entities oe WHERE oe.occurrence_id=i.input_id
              AND oe.entity_id=:entity AND oe.created_seq<=:k
              AND CAST(json_extract(oe.payload,'$.effective_from_utc_us') AS INTEGER)<=:d
              AND NOT EXISTS (SELECT 1 FROM entity_retractions er
                WHERE json_extract(er.payload,'$.target_kind.binding.binding_id')=oe.binding_id
                  AND er.created_seq<=:k AND CAST(json_extract(er.payload,'$.effective_utc_us') AS INTEGER)<=:d))))))";

impl Store {
    pub fn get_observation(&self, d: i64, known: Known, id: &str) -> Result<ObservationDetail> {
        self.memory_read(d, known, |conn, view, _| {
            let card = observation_at(conn, &view, id)?;
            let rejection = if card.observation.status == ObservationStatus::Retracted {
                indexed::one(conn, "SELECT created_seq,payload_json FROM forget_rules",
                    "WHERE mode='observation_reject' AND created_seq BETWEEN ?2 AND ?3 AND ((target_kind='observation' AND target_key=?1) OR (target_kind='scope' AND EXISTS(SELECT 1 FROM projection_outbox p WHERE p.tx_seq=forget_rules.created_seq AND p.event_kind='observation' AND p.object_id=?1))) ORDER BY created_seq,forget_id LIMIT 1",
                    params![id,card.created_seq,view.known_seq])?.map(|row| {
                        let mut rule: ForgetRule = row.value;
                        if rule.target_kind=="observation" {rule.fingerprint_sha256.get_or_insert_with(|| card.observation.rejection_signature.clone());}
                        ObservationRejection { created_seq: row.seq, rule }
                    })
            } else { None };
            Ok(ObservationDetail { view, observation: card.observation, derivation_inputs: card.derivation_inputs, rejection })
        })
    }

    pub fn list_observations(
        &self,
        d: i64,
        known: Known,
        filter: &ObservationFilter,
    ) -> Result<ObservationList> {
        validate_page(filter.limit, filter.offset)?;
        self.memory_read(d, known, |conn, view, _| {
            let mut observations =
                observation_cards(conn, &view, filter, None, (filter.limit + 1).into())?;
            let has_more = observations.len() > filter.limit;
            observations.truncate(filter.limit);
            Ok(ObservationList {
                view,
                observations,
                limit: filter.limit,
                offset: filter.offset,
                has_more,
            })
        })
    }

    pub fn list_skills(&self, d: i64, known: Known, filter: &SkillFilter) -> Result<SkillList> {
        validate_page(filter.limit, filter.offset)?;
        self.memory_read(d, known, |conn, view, _| {
            let memories = MemoryFilter {
                kind: filter.record_kind.map(|kind| match kind {
                    CaseSkillKind::Case => MemoryKind::Case,
                    CaseSkillKind::Skill => MemoryKind::Skill,
                }),
                scope: filter.scope.clone(),
                status: filter.status.or(Some(MemoryStatus::Active)),
                query: filter.query.clone(),
                offset: filter.offset,
                ..Default::default()
            };
            let mut cards = memory_cards(
                conn,
                &view,
                &memories,
                None,
                MemorySelection::CaseSkill,
                false,
                (filter.limit + 1).into(),
            )?;
            let has_more = cards.len() > filter.limit;
            cards.truncate(filter.limit);
            let skills = cards
                .into_iter()
                .map(|item| {
                    let case_skill =
                        case_skill_at(conn, &view, &item.item_id)?.ok_or_else(|| {
                            error("MATERIALIZED_MISMATCH", "missing case or skill metadata")
                        })?;
                    Ok(SkillCard { item, case_skill })
                })
                .collect::<Result<_>>()?;
            Ok(SkillList {
                view,
                skills,
                limit: filter.limit,
                offset: filter.offset,
                has_more,
            })
        })
    }

    pub fn memoir_timeline(
        &self,
        d: i64,
        known: Known,
        filter: &MemoirFilter,
    ) -> Result<MemoirTimeline> {
        validate_page(filter.limit, filter.offset)?;
        require(
            filter
                .from_utc_us
                .zip(filter.to_utc_us)
                .is_none_or(|(from, to)| from <= to),
            "invalid memoir time range",
        )?;
        self.memory_read(d, known, |conn, view, _| {
            let mut buckets: Vec<MemoirBucket> = Vec::new();
            let query = format!("WITH memoir AS (
              SELECT m.item_id AS id,0 AS is_observation,m.kind,m.payload_json AS title,m.date_precision AS precision,
                  m.occurred_from_utc_us AS starts,m.occurred_to_utc_us AS ends
              FROM ({PROJECT_MEMORY} AND m.kind IN ('episode','fact','preference') AND (:scope IS NULL OR m.scope=:scope)
                  AND (:subject IS NULL OR m.subject_key=:subject)) m WHERE m.effective_status='active'
              UNION ALL
              SELECT o.observation_id,1,o.kind,o.summary,'unknown',o.span_from_utc_us,o.span_to_utc_us
              FROM observations o WHERE o.kind='stage_narrative' AND {OBSERVATION_VISIBLE} AND {OBSERVATION_ACTIVE}
                  AND (:scope IS NULL OR o.scope=:scope) AND (:subject IS NULL OR o.target_key=:subject))
              SELECT id,is_observation,kind,title,precision,starts,ends,
                strftime(CASE precision WHEN 'year' THEN '%Y' WHEN 'month' THEN '%Y-%m'
                    WHEN 'unknown' THEN NULL ELSE '%Y-%m-%d' END,
                  COALESCE(starts,ends)/1000000 - (COALESCE(starts,ends)<0 AND COALESCE(starts,ends)%1000000<>0),'unixepoch') AS bucket
              FROM memoir
              WHERE (:from IS NULL OR (precision<>'unknown' OR is_observation) AND COALESCE(ends,starts)>=:from)
                AND (:to IS NULL OR (precision<>'unknown' OR is_observation) AND COALESCE(starts,ends)<=:to)
              ORDER BY bucket IS NULL,bucket,is_observation,id LIMIT :take OFFSET :offset");
            let mut stmt = conn.prepare_cached(&query).map_err(sql)?;
            let mut rows = stmt.query(named_params!{":k":view.known_seq,":d":view.valid_at_utc_us,
                ":scope":filter.scope,":subject":filter.subject_key,":from":filter.from_utc_us,":to":filter.to_utc_us,
                ":take":filter.limit + 1,":offset":filter.offset}).map_err(sql)?;
            let mut has_more = false;
            for index in 0..=filter.limit {
                let Some(row) = rows.next().map_err(sql)? else { break };
                if index == filter.limit { has_more = true; break; }
                let id: String = row.get(0).map_err(sql)?;
                let is_observation = row.get(1).map_err(sql)?;
                let date_precision = decode_enum(&row.get::<_, String>(4).map_err(sql)?)?;
                let date: Option<String> = row.get(7).map_err(sql)?;
                let precision = match (&date, date_precision) {
                    (None, _) | (_, DatePrecision::Unknown) => MemoirPrecision::Undated,
                    (_, DatePrecision::Year) => MemoirPrecision::Year,
                    (_, DatePrecision::Month) => MemoirPrecision::Month,
                    _ => MemoirPrecision::Day,
                };
                let (record, source_family_count) = if is_observation {
                    let observation = observation_at(conn, &view, &id)?;
                    let count = observation.observation.independent_event_count as usize;
                    (MemoirRecord::Observation { observation:Box::new(observation) }, count)
                } else {
                    let mut item_evidence = evidence(conn, view.known_seq, &id)?;
                    let mut seen = std::collections::BTreeSet::new();
                    item_evidence.retain(|item| seen.insert(item.source_family_hash.clone()));
                    let count = item_evidence.len();
                    (MemoirRecord::Memory { item_id: id, kind: decode_enum(&row.get::<_, String>(2).map_err(sql)?)?,
                        title: read_item(conn,view.known_seq,&row.get::<_,Vec<u8>>(3).map_err(sql)?)?.title, item_evidence }, count)
                };
                if buckets.last().is_none_or(|bucket| bucket.date != date || bucket.precision != precision) {
                    buckets.push(MemoirBucket { date, precision, entries: Vec::new() });
                }
                buckets.last_mut().expect("bucket exists").entries.push(MemoirEntry {
                    is_observation, date_precision, occurred_from_utc_us: row.get(5).map_err(sql)?,
                    occurred_to_utc_us: row.get(6).map_err(sql)?, source_family_count, record,
                });
            }
            Ok(MemoirTimeline { view, buckets, limit: filter.limit, offset: filter.offset, has_more })
        })
    }
}

pub(super) fn case_skill_at(conn: &Connection, view: &View, id: &str) -> Result<Option<CaseSkill>> {
    Ok(indexed::one(
        conn,
        CASE_SKILL,
        "WHERE item_id=? AND created_seq<=?",
        params![id, view.known_seq],
    )?
    .map(|row| row.value))
}

pub(super) fn observation_at(conn: &Connection, view: &View, id: &str) -> Result<ObservationCard> {
    let forgotten: Option<String> = conn.prepare_cached("SELECT forget_id FROM derived_invalidations WHERE derived_kind='observation' AND derived_id=? LIMIT 1")
        .map_err(sql)?.query_row([id], |r| r.get(0)).optional().map_err(sql)?;
    if let Some(rule) = forgotten {
        return Err(error("FORGOTTEN", rule));
    }
    let sql_text = format!(
        "SELECT o.payload_json,{OBSERVATION_ACTIVE},o.created_seq FROM observations o WHERE o.observation_id=:id AND {OBSERVATION_VISIBLE}"
    );
    let (raw, active, created_seq) = conn
        .prepare_cached(&sql_text)
        .map_err(sql)?
        .query_row(
            named_params! {":k":view.known_seq,":d":view.valid_at_utc_us,":id":id},
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(sql)?
        .ok_or_else(|| error("NOT_FOUND", "observation at requested watermark"))?;
    observation_card(conn, view, &raw, active, created_seq)
}

fn observation_card(
    conn: &Connection,
    view: &View,
    raw: &[u8],
    active: bool,
    created_seq: u64,
) -> Result<ObservationCard> {
    let mut observation = observation_text(conn, view.known_seq, raw)?;
    observation.status = if active {
        ObservationStatus::Active
    } else {
        ObservationStatus::Retracted
    };
    let id = &observation.observation_id;
    let mut stmt = conn.prepare_cached("SELECT input_kind,input_id,input_seq FROM derivation_inputs
        WHERE derived_kind='observation' AND derived_id=? AND created_seq<=? ORDER BY input_kind,input_id").map_err(sql)?;
    let derivation_inputs = stmt
        .query_map(params![id, view.known_seq], |r| {
            Ok(DerivationInput {
                derived_kind: "observation".into(),
                derived_id: id.clone(),
                input_kind: r.get(0)?,
                input_id: r.get(1)?,
                input_seq: r.get(2)?,
            })
        })
        .map_err(sql)?
        .collect::<std::result::Result<_, _>>()
        .map_err(sql)?;
    Ok(ObservationCard {
        created_seq,
        observation,
        derivation_inputs,
    })
}

pub(super) fn observation_cards(
    conn: &Connection,
    view: &View,
    filter: &ObservationFilter,
    entity: Option<&str>,
    page: CardPage<'_>,
) -> Result<Vec<ObservationCard>> {
    let take = page.take;
    let predicate = page.predicate("o.observation_id");
    if filter.status == Some(ObservationStatus::Invalidated) {
        return Ok(Vec::new());
    }
    let kind = if filter.kind.is_some() {
        "json_extract(o.payload_json,'$.kind')=:kind"
    } else {
        ":kind IS NULL"
    };
    let target = if filter.target_key.is_some() {
        "o.target_key=:target"
    } else {
        ":target IS NULL"
    };
    let scope = if filter.scope.is_some() {
        "o.scope=:scope"
    } else {
        ":scope IS NULL"
    };
    let query = format!(
        "SELECT o.payload_json,{OBSERVATION_ACTIVE} AS active,o.created_seq FROM observations o
        WHERE {OBSERVATION_VISIBLE} AND {kind} AND {target} AND {scope} {predicate}
          AND (:active IS NULL OR active=:active) AND {OBSERVATION_ENTITY}
          AND (:query IS NULL OR json_extract(o.payload_json,'$.body_blob_sha256') IS NOT NULL OR boatmem_contains(o.summary,:query) OR boatmem_contains(o.target_key,:query) OR boatmem_json_array_contains(o.counterexamples_json,:query))
        ORDER BY o.created_seq DESC,o.observation_id LIMIT :take OFFSET :offset"
    );
    let search = filter
        .query
        .as_deref()
        .filter(|text| !text.is_empty())
        .map(str::to_lowercase);
    let sql_search = search.as_deref();
    let (sql_take, sql_offset) = if search.is_some() {
        (-1, 0)
    } else {
        (take as i64, filter.offset)
    };
    let mut remaining_offset = if search.is_some() { filter.offset } else { 0 };
    let mut stmt = conn.prepare_cached(&query).map_err(sql)?;
    let mut rows = stmt.query(named_params!{":k":view.known_seq,":d":view.valid_at_utc_us,
        ":kind":filter.kind.map(enum_value).transpose()?,":target":filter.target_key,":scope":filter.scope,
        ":active":filter.status.map(|status| status == ObservationStatus::Active),":entity":entity,
        ":query":sql_search,":take":sql_take,":offset":sql_offset,":ids":page.ids}).map_err(sql)?;
    let mut cards = Vec::new();
    while cards.len() < take
        && let Some(row) = rows.next().map_err(sql)?
    {
        let raw = row.get::<_, Vec<u8>>(0).map_err(sql)?;
        if let Some(needle) = &search {
            let observation = observation_text(conn, view.known_seq, &raw)?;
            if ![&observation.summary, &observation.target_key]
                .into_iter()
                .chain(&observation.counterexamples)
                .any(|text| text.to_lowercase().contains(needle))
            {
                continue;
            }
        }
        if remaining_offset > 0 {
            remaining_offset -= 1;
            continue;
        }
        cards.push(observation_card(
            conn,
            view,
            &raw,
            row.get(1).map_err(sql)?,
            row.get(2).map_err(sql)?,
        )?);
    }
    Ok(cards)
}

pub(super) fn active_observation_count(conn: &Connection, view: &View) -> Result<usize> {
    let query = format!(
        "SELECT COUNT(*) FROM observations o WHERE {OBSERVATION_VISIBLE} AND {OBSERVATION_ACTIVE}"
    );
    conn.prepare_cached(&query)
        .map_err(sql)?
        .query_row(
            named_params! {":k":view.known_seq,":d":view.valid_at_utc_us},
            |r| r.get(0),
        )
        .map_err(sql)
}
