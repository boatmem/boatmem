use super::*;
use boatmem_search::{
    Aliases, EmbeddingClient, FactFilters, FactObjectKind, Query, QueryMode, RerankClient, Route,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PacketMode {
    #[default]
    Fast,
    Deep,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PacketOperator {
    #[default]
    Lookup,
    Enumerate,
    State,
    Timeline,
    Chain,
    Summarize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PacketQuery {
    pub query: String,
    #[serde(default)]
    pub mode: PacketMode,
    pub operator: Option<PacketOperator>,
    pub budget_bytes: Option<usize>,
    pub ambient_budget_bytes: Option<usize>,
    pub window_turns: Option<usize>,
    pub limit: Option<usize>,
    pub scope: Option<String>,
    pub topic: Option<String>,
    #[serde(default)]
    pub require_evidence: bool,
    #[serde(default)]
    pub aliases: Aliases,
}
fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceStatus {
    Supported,
    Conflict,
    Unknown,
}

#[derive(Debug, Serialize)]
pub struct CoverageReceipt {
    pub search_mode: &'static str,
    pub vector_status: String,
    pub rerank_status: Option<String>,
    pub matched_hits: usize,
    pub hydrated_turns: usize,
    pub redacted_turns: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub omitted_conflicts: usize,
    pub truncated_by_budget: bool,
}
#[derive(Debug, Serialize)]
pub struct EvidencePacket {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ambient_prefix: Option<AmbientPrefix>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cortex_overview: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncompiled_tail: Option<Value>,
    pub watermark: PacketView,
    pub mode: PacketMode,
    pub evidence_status: EvidenceStatus,
    pub coverage_receipt: CoverageReceipt,
    pub hits: Vec<Value>,
    pub verbatim_evidence: Vec<WindowTurn>,
    pub conflicts: Vec<ConflictCard>,
    pub counterexamples: Vec<String>,
}

// Whether the hit is a verified card, its grounding centers, its wire hit and counterexamples.
type Seed = (bool, Vec<String>, Value, Vec<String>);

impl Store {
    pub fn compile_evidence_packet(
        &self,
        d: i64,
        k: Known,
        index: &Path,
        q: &PacketQuery,
        client: Option<&EmbeddingClient>,
    ) -> Result<EvidencePacket> {
        self.compile_evidence_with_cortex(d, k, index, q, client, None, None)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn compile_evidence_with_cortex(
        &self,
        d: i64,
        k: Known,
        index: &Path,
        q: &PacketQuery,
        client: Option<&EmbeddingClient>,
        cortex: Option<&Path>,
        reranker: Option<&RerankClient>,
    ) -> Result<EvidencePacket> {
        self.with_packet_snapshot(d, k, |r| {
            r.compile_packet(index, q, client, cortex, reranker)
        })
    }
}
pub(super) fn terms_overlap(terms: &[String], lower_text: &str) -> f64 {
    if terms.is_empty() {
        return 0.;
    }
    let matched = terms
        .iter()
        .filter(|term| lower_text.contains(term.as_str()))
        .count();
    matched as f64 / terms.len() as f64
}
fn exact_field_match(query: &str, fields: &[&str]) -> bool {
    let trimmed = query.trim().to_lowercase();
    if trimmed.is_empty() {
        return false;
    }
    const STOP: &[&str] = &[
        "a", "an", "and", "are", "at", "be", "by", "for", "from", "how", "in", "is", "it", "of",
        "on", "or", "the", "to", "was", "what", "who", "with",
    ];
    let ascii_terms: Vec<String> = trimmed
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .filter(|t| t.len() >= 2 && !STOP.contains(t))
        .map(str::to_owned)
        .take(32)
        .collect();
    fields.iter().any(|field| {
        let lower = field.trim().to_lowercase();
        if lower.is_empty() {
            return false;
        }
        if lower == trimmed {
            return true;
        }
        // Match exact delimited segments (works symmetrically for CJK and ASCII without
        // substring false positives such as "方案" matching "落地方案冻结").
        if lower
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .any(|seg| !seg.is_empty() && seg == trimmed)
        {
            return true;
        }
        !ascii_terms.is_empty()
            && lower
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
                .any(|tok| ascii_terms.iter().any(|term| tok == term))
    })
}
fn conflict_is_relevant(
    card: &ConflictCard,
    operator: PacketOperator,
    topic: Option<&str>,
    query: &str,
    matched_memory_ids: &BTreeSet<String>,
    matched_topics: &BTreeSet<String>,
) -> bool {
    let is_state = operator == PacketOperator::State;
    match card {
        ConflictCard::EvolvesChallenges {
            from_id,
            to_id,
            from_title,
            to_title,
            ..
        } => {
            matched_memory_ids.contains(from_id)
                || matched_memory_ids.contains(to_id)
                || (is_state && exact_field_match(query, &[from_id, to_id, from_title, to_title]))
        }
        ConflictCard::ContestedCommitment { item_id, title, .. } => {
            matched_memory_ids.contains(item_id)
                || (is_state && exact_field_match(query, &[item_id, title]))
        }
        ConflictCard::ContestedDecision {
            decision_key,
            title,
            topic_key,
        } => {
            matched_topics.contains(topic_key)
                || matched_memory_ids.contains(decision_key)
                || (is_state
                    && (topic == Some(topic_key.as_str())
                        || exact_field_match(query, &[decision_key, title, topic_key])))
        }
    }
}
pub(super) fn wire_size(value: &impl Serialize) -> Result<usize> {
    struct CountingWriter(usize);
    impl std::io::Write for CountingWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut size = CountingWriter(0);
    serde_json::to_writer(&mut size, value).map_err(|e| error("INVALID_JSON", e))?;
    Ok(size.0)
}
fn pack<T: Serialize>(items: &mut Vec<T>, item: T, remaining: &mut usize) -> Result<bool> {
    let bytes = wire_size(&item)? + usize::from(!items.is_empty());
    if bytes > *remaining {
        return Ok(false);
    }
    *remaining -= bytes;
    items.push(item);
    Ok(true)
}
impl SearchReader<'_> {
    // Verify the complete canonical lineage. Association responses intentionally
    // carry only visible inputs, so their returned citations alone cannot do this.
    pub(super) fn packet_inputs_visible(
        &self,
        kind: &str,
        id: &str,
        cache: &mut BTreeMap<(String, String), bool>,
    ) -> Result<bool> {
        let view = self.watermark();
        let mut stmt = self
            .conn
            .prepare_cached(
                "WITH RECURSIVE inputs(kind,id) AS (
            SELECT ?1,?2 UNION SELECT d.input_kind,d.input_id FROM derivation_inputs d
            JOIN inputs i ON i.kind=d.derived_kind AND i.id=d.derived_id WHERE d.created_seq<=?3
        ) SELECT kind,id FROM inputs",
            )
            .map_err(sql)?;
        let mut rows = stmt.query(params![kind, id, view.known_seq]).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            let key: (String, String) = (row.get(0).map_err(sql)?, row.get(1).map_err(sql)?);
            let visible = if let Some(v) = cache.get(&key) {
                *v
            } else {
                let (kind, id) = (&key.0, &key.1);
                let v = match kind.as_str() {
                    "memory_item" | "observation" => {
                        let query = if kind == "memory_item" {
                            format!(
                                "SELECT EXISTS(SELECT 1 FROM ({PROJECT_MEMORY}) p WHERE item_id=:id AND effective_status='active')"
                            )
                        } else {
                            format!(
                                "SELECT EXISTS(SELECT 1 FROM observations o WHERE o.observation_id=:id AND {} AND {})",
                                reflection::OBSERVATION_VISIBLE,
                                reflection::OBSERVATION_ACTIVE
                            )
                        };
                        self.conn.prepare_cached(&query).map_err(sql)?.query_row(named_params!{":k":view.known_seq,":d":view.valid_at_utc_us,":id":id},|r|r.get(0)).map_err(sql)?
                    }
                    _ => self.packet_source_visible(kind, id)?,
                };
                cache.insert(key, v);
                v
            };
            if !visible {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn packet_centers(&self, kind: &str, id: &str, limit: usize) -> Result<Vec<String>> {
        if kind == "occurrence" {
            return Ok(vec![id.to_owned()]);
        }
        if kind != "memory_item" {
            return Ok(Vec::new());
        }
        let mut stmt=self.conn.prepare_cached("SELECT occurrence_id,anchor_id FROM item_evidence WHERE item_id=? AND created_seq<=? AND occurrence_id IS NOT NULL AND role IN ('primary','supporting') ORDER BY role,occurrence_id,anchor_id").map_err(sql)?;
        let mut rows = stmt
            .query(params![id, self.watermark().known_seq])
            .map_err(sql)?;
        let mut centers = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let id: String = row.get(0).map_err(sql)?;
            let anchor: Option<String> = row.get(1).map_err(sql)?;
            if !centers.contains(&id)
                && (match anchor {
                    Some(a) => self.packet_source_visible("anchor", &a)?,
                    None => true,
                })
                && self.packet_source_visible("occurrence", &id)?
            {
                centers.push(id);
                if centers.len() == limit {
                    break;
                }
            }
        }
        Ok(centers)
    }
    fn pack_turn(
        &self,
        packet: &mut EvidencePacket,
        mut turn: WindowTurn,
        positions: &mut BTreeSet<String>,
        remaining: &mut usize,
        hydration_budget: &mut usize,
        scope: Option<&str>,
    ) -> Result<()> {
        let o = &turn.occurrence;
        if let Some(scope) = scope
            && self.namespace(&o.revision_id)? != scope
        {
            return Ok(());
        }
        let key = o.quote_sha256.clone();
        if positions.contains(&key) {
            return Ok(());
        }
        let len = o.end_byte - o.start_byte;
        if len > *hydration_budget || wire_size(&turn)? + len > *remaining {
            packet.coverage_receipt.truncated_by_budget = true;
            return Ok(());
        }
        match self.hydrate_turn(&mut turn, hydration_budget) {
            Ok(()) => {}
            Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => {
                packet.coverage_receipt.truncated_by_budget = true;
                return Ok(());
            }
            Err(e) => return Err(e),
        }
        if pack(&mut packet.verbatim_evidence, turn, remaining)? {
            positions.insert(key);
        } else {
            packet.coverage_receipt.truncated_by_budget = true;
        }
        Ok(())
    }
    fn session_key(&self, o: &RecordOccurrence, work: &mut usize) -> Result<String> {
        match self.bindings(&o.occurrence_id, work) {
            Ok(rows) => Ok(rows
                .into_iter()
                .map(|b| b.value.entity_id)
                .find(|e| e.starts_with("session:"))
                .unwrap_or_else(|| o.revision_id.clone())),
            Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => Ok(o.revision_id.clone()),
            Err(e) => Err(e),
        }
    }
    fn source_id(&self, rev: &str) -> Result<String> {
        self.conn
            .prepare_cached("SELECT source_id FROM source_revisions WHERE revision_id=?")
            .map_err(sql)?
            .query_row([rev], |r| r.get(0))
            .map_err(sql)
    }
    fn tail_centers(
        &self,
        candidates: &Value,
        query_terms: &[String],
        limit: usize,
        budget: usize,
        deep: bool,
    ) -> Result<Vec<String>> {
        if query_terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut ranked = Vec::new();
        let mut scan = budget * if deep { 4 } else { 1 };
        for id in candidates
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .filter_map(Value::as_str)
        {
            let o = indexed::one::<RecordOccurrence>(
                self.conn,
                indexed::OCCURRENCE,
                "WHERE occurrence_id=?",
                [id],
            )?
            .ok_or_else(|| error("NOT_FOUND", "tail occurrence"))?
            .value;
            let mut t = WindowTurn {
                occurrence: o,
                text: String::new(),
                is_center: true,
                distance: 0,
            };
            match self.hydrate_turn(&mut t, &mut scan) {
                Ok(()) => (),
                Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => continue,
                Err(e) => return Err(e),
            }
            let mut score = terms_overlap(query_terms, &t.text.to_lowercase());
            if score == 0.0 && !t.occurrence.topics.is_empty() {
                let topics_lower = t.occurrence.topics.join(" ").to_lowercase();
                score = terms_overlap(query_terms, &topics_lower);
            }
            ranked.push((score, id.to_owned()));
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(ranked
            .into_iter()
            .filter(|(score, _)| *score > 0.)
            .take(limit.min(if deep { 4 } else { 1 }))
            .map(|(_, id)| id)
            .collect())
    }
    fn rank_operator_seeds(
        &self,
        operator: PacketOperator,
        seeds: Vec<Seed>,
        challenged: &BTreeSet<String>,
        limit: usize,
        metadata_budget: &mut usize,
    ) -> Result<Vec<Seed>> {
        let mut ranked = Vec::new();
        let mut by_session = BTreeMap::new();
        let mut by_day = BTreeMap::new();
        let mut digests = BTreeSet::new();
        for seed in seeds {
            let (memory, centers, hit, _) = &seed;
            let mut duplicate = false;
            let id = hit["object_id"].as_str().unwrap_or("");
            let mut timestamp = None;
            let mut session = None;
            if let Some(center) = centers.first()
                && let Some(o) = indexed::one::<RecordOccurrence>(
                    self.conn,
                    indexed::OCCURRENCE,
                    "WHERE occurrence_id=?",
                    [center],
                )?
            {
                duplicate = !digests.insert(o.value.quote_sha256.clone());
                timestamp = o.value.observed_utc_us;
                session = Some(self.session_key(&o.value, metadata_budget)?);
            }
            if *memory && operator == PacketOperator::State {
                timestamp=self.conn.prepare_cached("SELECT coalesce(valid_from_utc_us,occurred_from_utc_us) FROM memory_items WHERE item_id=?").map_err(sql)?.query_row([id],|row|row.get::<_,Option<i64>>(0)).map_err(sql)?.or(timestamp);
            }
            let key = if operator == PacketOperator::State {
                (
                    false,
                    usize::from(!challenged.contains(id)),
                    0,
                    std::cmp::Reverse(timestamp),
                )
            } else {
                let count = by_session
                    .entry(session.unwrap_or_else(|| id.to_owned()))
                    .or_insert(0);
                let day = by_day
                    .entry(timestamp.map(|t| t.div_euclid(86_400_000_000)))
                    .or_insert(0);
                let rank = (
                    duplicate || centers.is_empty(),
                    *count,
                    *day,
                    std::cmp::Reverse(None),
                );
                *count += 1;
                *day += 1;
                rank
            };
            ranked.push((key, seed));
        }
        ranked.sort_by_key(|(rank, _)| *rank);
        Ok(ranked
            .into_iter()
            .take(limit)
            .map(|(_, seed)| seed)
            .collect())
    }
    #[allow(clippy::too_many_arguments)]
    fn complementary_endpoint(
        &self,
        query: &str,
        topic: Option<&str>,
        members: Vec<RecordOccurrence>,
        packed: &[WindowTurn],
        remaining: usize,
        metadata_budget: &mut usize,
        ranking_budget: &mut usize,
    ) -> Result<Option<WindowTurn>> {
        let mut entities = BTreeSet::new();
        let mut sessions = BTreeSet::new();
        let mut sources = BTreeSet::new();
        let mut dates = Vec::new();
        let mut missing: BTreeSet<_> = query.split_whitespace().take(32).collect();
        for t in packed {
            let text = t.text.to_lowercase();
            missing.retain(|term| !text.contains(term));
            sessions.insert(self.session_key(&t.occurrence, metadata_budget)?);
            sources.insert(self.source_id(&t.occurrence.revision_id)?);
            dates.extend(t.occurrence.observed_utc_us);
            match self.bindings(&t.occurrence.occurrence_id, metadata_budget) {
                Ok(bindings) => entities.extend(bindings.into_iter().map(|b| b.value.entity_id)),
                Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => (),
                Err(e) => return Err(e),
            }
        }
        let mut best = None;
        for o in members {
            if packed
                .iter()
                .any(|t| t.occurrence.quote_sha256 == o.quote_sha256)
                || topic.is_some_and(|topic| !o.topics.iter().any(|v| v == topic))
            {
                continue;
            }
            let session = self.session_key(&o, metadata_budget)?;
            let source = self.source_id(&o.revision_id)?;
            let spread = o
                .observed_utc_us
                .and_then(|t| dates.iter().map(|d| t.abs_diff(*d)).min())
                .unwrap_or_default();
            let fresh = match self.bindings(&o.occurrence_id, metadata_budget) {
                Ok(bs) => bs
                    .iter()
                    .filter(|b| {
                        !b.value.entity_id.starts_with("session:")
                            && !entities.contains(&b.value.entity_id)
                    })
                    .count(),
                Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => 0,
                Err(e) => return Err(e),
            };
            let mut t = WindowTurn {
                occurrence: o,
                text: String::new(),
                is_center: true,
                distance: 0,
            };
            if wire_size(&t)? + t.occurrence.end_byte - t.occurrence.start_byte > remaining {
                continue;
            }
            match self.hydrate_turn(&mut t, ranking_budget) {
                Ok(()) => (),
                Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => continue,
                Err(e) => return Err(e),
            }
            let lower = t.text.to_lowercase();
            let rank = (
                missing.iter().filter(|term| lower.contains(**term)).count(),
                fresh,
                !sessions.contains(&session),
                !sources.contains(&source),
                spread,
            );
            if wire_size(&t)? + usize::from(!packed.is_empty()) <= remaining
                && best.as_ref().is_none_or(|(prior, _)| rank > *prior)
            {
                best = Some((rank, t));
            }
        }
        Ok(best.map(|(_, turn)| turn))
    }
    fn compile_packet(
        &self,
        index: &Path,
        q: &PacketQuery,
        client: Option<&EmbeddingClient>,
        cortex: Option<&Path>,
        reranker: Option<&RerankClient>,
    ) -> Result<EvidencePacket> {
        let (radius, limit) = match q.mode {
            PacketMode::Fast => (1, 8),
            PacketMode::Deep => (2, 16),
        };
        let operator = q.operator.unwrap_or_default();
        let distributed = matches!(
            operator,
            PacketOperator::Timeline | PacketOperator::Summarize
        );
        let radius = if operator == PacketOperator::Enumerate {
            0
        } else {
            q.window_turns.unwrap_or(radius)
        };
        let limit = q.limit.unwrap_or(limit);
        let budget = q.budget_bytes.unwrap_or(24000);
        require(
            q.window_turns.is_none_or(|r| r <= 20)
                && radius <= 20
                && (1..=100).contains(&limit)
                && budget <= 131072
                && q.ambient_budget_bytes.is_none_or(|b| b <= 4000),
            "packet parameters exceed limits",
        )?;
        let query = Query {
            query: &q.query,
            aliases: Some(&q.aliases),
            limit: if matches!(operator, PacketOperator::Enumerate | PacketOperator::State) {
                (limit * 4).min(100)
            } else {
                limit
            },
            route: Some(if client.is_some() {
                Route::Auto
            } else {
                Route::Lexical
            }),
            ..Default::default()
        };
        let filters = FactFilters {
            scope: q.scope.as_deref(),
            topic: q.topic.as_deref(),
            require_evidence: q.require_evidence,
        };
        let mut visibility = BTreeMap::new();
        let mut allowed =
            |kind: &str, id: &str| self.packet_inputs_visible(kind, id, &mut visibility);
        let mut seeds = Vec::new();
        let (search_mode, vector_status, rerank_status);
        if q.require_evidence {
            let facts = boatmem_search::search_facts_with_reranker(
                self,
                index,
                query,
                QueryMode::Natural,
                filters,
                client,
                reranker,
            )?;
            (search_mode, vector_status, rerank_status) =
                (facts.search_mode, facts.vector_status, facts.rerank_status);
            for h in facts.hits {
                let occurrence = matches!(h.object_kind, FactObjectKind::RecordOccurrence);
                if !occurrence && !allowed("memory_item", &h.object_id)? {
                    continue;
                }
                seeds.push((
                    !occurrence,
                    self.packet_centers(
                        if occurrence {
                            "occurrence"
                        } else {
                            "memory_item"
                        },
                        &h.object_id,
                        limit,
                    )?,
                    json!(h),
                    Vec::new(),
                ));
            }
        } else {
            let fused = self.fused_candidates(
                index,
                query,
                QueryMode::Natural,
                filters,
                client,
                reranker,
                matches!(q.mode, PacketMode::Deep),
                cortex,
            )?;
            (search_mode, vector_status, rerank_status) =
                (fused.search_mode, fused.vector_status, fused.rerank_status);
            'hit: for h in fused.hits {
                if h.object_kind != AssociationKind::RecordOccurrence
                    && !allowed(h.object_kind.lineage_name(), &h.object_id)?
                {
                    continue;
                }
                for step in &h.path {
                    if !allowed(step.from_kind.lineage_name(), &step.from_id)?
                        || !allowed(step.to_kind.lineage_name(), &step.to_id)?
                    {
                        continue 'hit;
                    }
                }
                seeds.push((
                    h.object_kind == AssociationKind::MemoryItem,
                    self.packet_centers(h.object_kind.lineage_name(), &h.object_id, limit)?,
                    json!(h),
                    h.counterexamples,
                ));
            }
        }
        let view = self.watermark();
        let conflict_limit = if operator == PacketOperator::State {
            10_000
        } else {
            (limit * 4).clamp(64, 256)
        };
        let conflict_query = ContextQuery {
            scope: q.scope.clone(),
            topic: q.topic.clone(),
            limit: conflict_limit,
            ..Default::default()
        };
        register_unicode_functions(self.conn)?;
        let (conflicts, _) = conflicts(
            self.conn,
            view,
            self.head_seq()?,
            &conflict_query,
            true,
            conflict_limit.into(),
        )?;
        let mut packet = EvidencePacket {
            ambient_prefix: None,
            cortex_overview: None,
            uncompiled_tail: None,
            watermark: self.packet_view()?,
            mode: q.mode,
            // Reserve longest serialized variant ("supported", 9 bytes) so status transitions
            // to "conflict" (8) or "unknown" (7) can never exceed budget_bytes.
            evidence_status: EvidenceStatus::Supported,
            coverage_receipt: CoverageReceipt {
                search_mode,
                vector_status,
                rerank_status,
                matched_hits: seeds.len(),
                hydrated_turns: 0,
                redacted_turns: 0,
                // Reserve upper-bound digit width before packing.
                omitted_conflicts: conflicts.len(),
                truncated_by_budget: false,
            },
            hits: Vec::new(),
            verbatim_evidence: Vec::new(),
            conflicts: Vec::new(),
            counterexamples: Vec::new(),
        };
        let mut redacted = BTreeSet::new();
        // Reserve receipt digits before packing. Final counts can only shrink.
        packet.coverage_receipt.hydrated_turns = limit * (radius * 2 + 1) * limit;
        packet.coverage_receipt.redacted_turns = packet.coverage_receipt.hydrated_turns;
        let deep =
            matches!(q.mode, PacketMode::Deep) || distributed || operator == PacketOperator::Chain;
        let mut overview = None;
        let mut tail = None;
        let mut pointers = Vec::new();
        if let Some(path) = cortex {
            let mut info = self.tree_overview(
                path,
                &CortexQuery {
                    scope: q.scope.clone(),
                    topic: q.topic.clone(),
                    level: Some(
                        if distributed {
                            "leaf_day"
                        } else {
                            "episode_leaf"
                        }
                        .into(),
                    ),
                    limit: Some(limit.max(3)),
                    ..Default::default()
                },
                Some((budget / 128).clamp(1, 256)),
                Some(if deep { &q.query } else { "" }),
                distributed,
            )?;
            let ready = info["cortex_status"] == "ready";
            let candidates = info
                .as_object_mut()
                .unwrap()
                .remove("tail_candidates")
                .unwrap_or(Value::Null);
            let query_terms = if ready {
                boatmem_search::natural_query_terms(&q.query)
            } else {
                Vec::new()
            };
            if deep && ready {
                if distributed {
                    let all_nodes = info["nodes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                    let sampled_nodes: Vec<&Value> = if all_nodes.len() > 3 {
                        [0, (all_nodes.len() - 1) / 2, all_nodes.len() - 1]
                            .into_iter()
                            .map(|i| &all_nodes[i])
                            .collect()
                    } else {
                        all_nodes.iter().collect()
                    };
                    for node in sampled_nodes {
                        let payload = &node["payload"];
                        let best = payload["key_highlights"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .max_by_key(|h| {
                                (terms_overlap(
                                    &query_terms,
                                    &h["text"].as_str().unwrap_or("").to_lowercase(),
                                ) * 1000.) as usize
                            });
                        if let Some(id) = best
                            .and_then(|h| h["occurrence_id"].as_str())
                            .or_else(|| payload["first_occurrence_id"].as_str())
                            && !pointers.iter().any(|p| p == id)
                        {
                            pointers.push(id.to_string());
                        }
                    }
                } else {
                    let mut scored_pointers: Vec<(f64, String)> = Vec::new();
                    for node in info["nodes"].as_array().into_iter().flatten() {
                        let payload = &node["payload"];
                        let target_score = terms_overlap(
                            &query_terms,
                            &node["target_key"].as_str().unwrap_or("").to_lowercase(),
                        );
                        let best_hl = payload["key_highlights"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|h| {
                                let id = h["occurrence_id"].as_str()?;
                                let text = h["text"].as_str().unwrap_or("").to_lowercase();
                                let score = terms_overlap(&query_terms, &text);
                                Some((score, id.to_string()))
                            })
                            .max_by(|a, b| a.0.total_cmp(&b.0));
                        let best = match best_hl {
                            Some((hl_score, id)) if hl_score > 0.0 => {
                                Some((hl_score.max(target_score), id))
                            }
                            Some((_, id)) if target_score > 0.0 => Some((target_score, id)),
                            None if target_score > 0.0 => payload["first_occurrence_id"]
                                .as_str()
                                .map(|id| (target_score, id.to_string())),
                            _ => None,
                        };
                        if let Some(hit) = best {
                            scored_pointers.push(hit);
                        }
                    }
                    scored_pointers.sort_by(|a, b| b.0.total_cmp(&a.0));
                    let pointer_cap = limit.clamp(3, 6);
                    for (_, id) in scored_pointers.into_iter().take(pointer_cap) {
                        if !pointers.contains(&id) {
                            pointers.push(id);
                        }
                    }
                }
                if q.require_evidence {
                    let found = self.associations_with_cortex(
                        index,
                        query,
                        QueryMode::Natural,
                        FactFilters {
                            require_evidence: false,
                            ..filters
                        },
                        client,
                        None,
                        cortex,
                    )?;
                    'witness: for h in found.hits {
                        for step in &h.path {
                            if !allowed(step.from_kind.lineage_name(), &step.from_id)?
                                || !allowed(step.to_kind.lineage_name(), &step.to_id)?
                            {
                                continue 'witness;
                            }
                        }
                        if allowed(h.object_kind.lineage_name(), &h.object_id)? {
                            pointers.extend(self.packet_centers(
                                h.object_kind.lineage_name(),
                                &h.object_id,
                                limit,
                            )?);
                        }
                    }
                }
            }
            if ready {
                pointers.extend(self.tail_centers(
                    &candidates,
                    &query_terms,
                    limit,
                    budget,
                    deep,
                )?);
            }
            // The packet already carries verified quotes. Keep only compact branch coordinates here.
            if let Some(nodes) = info["nodes"].as_array_mut() {
                if nodes.len() > 3 && distributed {
                    *nodes = [0, (nodes.len() - 1) / 2, nodes.len() - 1]
                        .map(|i| nodes[i].take())
                        .into();
                } else {
                    nodes.truncate(3);
                }
                for node in nodes.iter_mut() {
                    *node = json!({"node_id":node["node_id"],"scope":node["scope"],"target_key":node["target_key"],"level":node["level"],"bucket_key":node["bucket_key"],"occurrence_count":node["payload"]["occurrence_count"]});
                }
            }
            if deep {
                let covered = info["nodes"].as_array().unwrap().len();
                let eligible = info["eligible_periods"].as_u64().unwrap_or(covered as u64);
                info["eligible_periods"] = json!(eligible);
                info["covered_periods"] = json!(covered);
                info["omitted_periods"] = json!(eligible - covered as u64);
            }
            tail = info.as_object_mut().unwrap().remove("uncompiled_tail");
            overview = Some(info);
        }
        if (cortex.is_some() && (deep || !pointers.is_empty())) || operator == PacketOperator::Chain
        {
            let centers = limit * limit + pointers.len() + 4;
            packet.coverage_receipt.hydrated_turns = centers * (2 * radius + 1);
            packet.coverage_receipt.redacted_turns = packet.coverage_receipt.hydrated_turns;
            if q.require_evidence {
                packet.coverage_receipt.matched_hits = centers;
            }
        }
        if deep && let Some(mut info) = overview.take() {
            packet.watermark.cortex_compiled_through_seq = info["compiled_through_seq"].as_u64();
            let Value::Array(nodes) = info["nodes"].take() else {
                unreachable!("overview nodes")
            };
            info["nodes"] = json!([]);
            packet.cortex_overview = Some(info);
            let mut room = budget
                .saturating_sub(wire_size(&packet)?)
                .min((budget / 8).max(256));
            let info = packet.cortex_overview.as_mut().unwrap();
            let mut compact = Vec::new();
            for mut node in nodes {
                if wire_size(&node)? + 1 > room {
                    node = json!({"node_id":node["node_id"],"level":node["level"],"bucket_key":node["bucket_key"]});
                }
                if !pack(&mut compact, node, &mut room)? {
                    break;
                }
            }
            info["covered_periods"] = json!(compact.len());
            info["omitted_periods"] =
                json!(info["eligible_periods"].as_u64().unwrap() - compact.len() as u64);
            info["nodes"] = json!(compact);
            if let Some(value) = tail.take()
                && wire_size(&value)? + 20 <= room
            {
                packet.uncompiled_tail = Some(value);
            }
        }
        let mut remaining = budget.checked_sub(wire_size(&packet)?).ok_or_else(|| {
            error(
                "INVALID_PARAMS",
                "budget_bytes cannot fit the packet watermark and coverage receipt",
            )
        })?;
        let mut positions = BTreeSet::new();
        let mut counters_seen = BTreeSet::new();
        let mut seen_centers = BTreeSet::new();
        let mut neighbors = Vec::new();
        let mut counters = Vec::new();
        let mut metadata_budget = budget.saturating_mul(16);
        let mut hydration_budget = budget.saturating_mul(2);
        let mut matched = 0;
        let strict = q.require_evidence && cortex.is_some();
        let mut packed_hits = Vec::new();
        let mut conflicts = conflicts;
        let challenged: BTreeSet<_> = conflicts
            .iter()
            .filter_map(|card| match card {
                ConflictCard::EvolvesChallenges { from_id, to_id, .. } => {
                    Some([from_id.clone(), to_id.clone()])
                }
                _ => None,
            })
            .flatten()
            .collect();
        let mut matched_memory_ids = BTreeSet::new();
        let mut visible_conflicts = Vec::new();
        let mut omitted_conflicts = 0usize;
        let mut pack_conflicts = |cards: Vec<ConflictCard>,
                                  packet: &mut EvidencePacket,
                                  remaining: &mut usize|
         -> Result<()> {
            for card in cards {
                let visible = match &card {
                    ConflictCard::EvolvesChallenges { from_id, to_id, .. } => {
                        allowed("memory_item", from_id)? && allowed("memory_item", to_id)?
                    }
                    ConflictCard::ContestedCommitment { item_id, .. } => {
                        allowed("memory_item", item_id)?
                    }
                    ConflictCard::ContestedDecision { .. } => true,
                };
                if !visible {
                    continue;
                }
                visible_conflicts.push(card.clone());
                if !pack(&mut packet.conflicts, card, remaining)? {
                    packet.coverage_receipt.truncated_by_budget = true;
                    omitted_conflicts += 1;
                }
            }
            Ok(())
        };
        if operator == PacketOperator::State {
            let seed_memory_ids: BTreeSet<String> = seeds
                .iter()
                .filter_map(|(from_mem, _, hit, _)| {
                    from_mem
                        .then(|| hit["object_id"].as_str().map(str::to_owned))
                        .flatten()
                })
                .collect();
            let empty_topics = BTreeSet::new();
            conflicts.sort_by_key(|card| {
                !conflict_is_relevant(
                    card,
                    operator,
                    q.topic.as_deref(),
                    &q.query,
                    &seed_memory_ids,
                    &empty_topics,
                )
            });
            pack_conflicts(std::mem::take(&mut conflicts), &mut packet, &mut remaining)?;
        }
        if matches!(operator, PacketOperator::Enumerate | PacketOperator::State) {
            let mut rank_budget = metadata_budget / 2;
            let pre_rank = rank_budget;
            seeds =
                self.rank_operator_seeds(operator, seeds, &challenged, limit, &mut rank_budget)?;
            metadata_budget = metadata_budget.saturating_sub(pre_rank.saturating_sub(rank_budget));
        }
        let bridge_reserve = if operator == PacketOperator::Chain {
            remaining / 4
        } else {
            0
        };
        remaining -= bridge_reserve;
        let pointer_seeds: Vec<Seed> = pointers
            .into_iter()
            .map(|id| (false, vec![id], Value::Null, vec![]))
            .collect();
        if distributed && !pointer_seeds.is_empty() {
            // Keep the top search hit first when present, then guarantee sampled period
            // endpoints reach the quote budget before remaining hits consume it.
            let insert_at = usize::from(!seeds.is_empty());
            let tail = seeds.split_off(insert_at);
            seeds.extend(pointer_seeds);
            seeds.extend(tail);
        } else {
            seeds.extend(pointer_seeds);
        }

        // Reserve each verified card until its own turn has survived hydration and packing.
        let mut reserved = BTreeMap::new();
        if strict {
            for (memory, _, hit, _) in &seeds {
                if *memory && let Some(id) = hit["object_id"].as_str() {
                    let bytes = wire_size(hit)? + 1;
                    if bytes <= remaining {
                        remaining -= bytes;
                        reserved.insert(id.to_owned(), bytes);
                    }
                }
            }
        }
        for (from_memory, centers, hit, examples) in seeds {
            if from_memory && let Some(id) = hit["object_id"].as_str() {
                remaining += reserved.remove(id).unwrap_or_default();
            }
            let mut visible = true;
            let mut represented = false;
            for id in centers {
                if seen_centers.contains(&id) {
                    represented = true;
                    continue;
                }
                let window = match self.window_coordinates(
                    &WindowQuery {
                        occurrence_id: id.clone(),
                        before_turns: Some(radius),
                        after_turns: Some(radius),
                        max_bytes: Some(budget),
                    },
                    &mut redacted,
                    &mut metadata_budget,
                ) {
                    Ok(window) => window,
                    Err(e) if matches!(e.code, "NOT_FOUND" | "FORGOTTEN") => {
                        redacted.insert(id);
                        visible = from_memory;
                        continue;
                    }
                    Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => {
                        packet.coverage_receipt.truncated_by_budget = true;
                        visible = from_memory;
                        continue;
                    }
                    Err(e)
                        if e.code == "INVALID_PARAMS"
                            && e.message == "max_bytes cannot fit the center occurrence" =>
                    {
                        packet.coverage_receipt.truncated_by_budget = true;
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                packet.coverage_receipt.truncated_by_budget |= window.truncated_by_bytes;
                for t in window.turns {
                    if t.is_center {
                        let prior = packet.verbatim_evidence.len();
                        self.pack_turn(
                            &mut packet,
                            t,
                            &mut positions,
                            &mut remaining,
                            &mut hydration_budget,
                            q.scope.as_deref(),
                        )?;
                        if packet.verbatim_evidence.len() > prior {
                            seen_centers.insert(id.clone());
                            represented = true;
                        }
                    } else {
                        neighbors.push(t);
                    }
                }
            }
            if visible {
                if from_memory && let Some(id) = hit["object_id"].as_str() {
                    matched_memory_ids.insert(id.to_owned());
                }
                matched += usize::from(!hit.is_null());
                if strict && from_memory && !represented {
                    packet.coverage_receipt.truncated_by_budget |=
                        !pack(&mut packet.hits, hit, &mut remaining)?;
                } else if !hit.is_null() && !strict {
                    packed_hits.push(hit);
                }
                counters.extend(examples);
            }
        }
        remaining += bridge_reserve;
        if (deep && cortex.is_some()) || operator == PacketOperator::Chain {
            let hop_zero: Vec<_> = packet
                .verbatim_evidence
                .iter()
                .take(limit)
                .map(|t| t.occurrence.occurrence_id.clone())
                .collect();
            let mut visited = BTreeSet::new();
            let mut bridges = Vec::new();
            let query = q.query.to_lowercase();
            for id in hop_zero {
                let bindings = match self.bindings(&id, &mut metadata_budget) {
                    Ok(b) => b,
                    Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => break,
                    Err(e) => return Err(e),
                };
                for b in bindings {
                    let entity = b.value.entity_id;
                    if !visited.insert(entity.clone())
                        || !self.eligible_entity(&entity, q.scope.as_deref(), &query)?
                    {
                        continue;
                    }
                    let members = match self.bridge_members(
                        &entity,
                        q.scope.as_deref(),
                        &mut metadata_budget,
                    ) {
                        Ok(m) => m,
                        Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => break,
                        Err(e) => return Err(e),
                    };
                    if members.len() > 1 {
                        bridges.push((members.len(), entity, members));
                    }
                }
            }
            bridges.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
            let mut ranking_budget = budget.saturating_mul(2);
            for (_, _, members) in bridges.into_iter().take(4) {
                if operator == PacketOperator::Chain {
                    if let Some(turn) = self.complementary_endpoint(
                        &query,
                        q.topic.as_deref(),
                        members,
                        &packet.verbatim_evidence,
                        remaining,
                        &mut metadata_budget,
                        &mut ranking_budget,
                    )? {
                        seen_centers.insert(turn.occurrence.occurrence_id.clone());
                        positions.insert(turn.occurrence.quote_sha256.clone());
                        pack(&mut packet.verbatim_evidence, turn, &mut remaining)?;
                    }
                    continue;
                }
                for o in members {
                    let id = o.occurrence_id;
                    if seen_centers.contains(&id)
                        || q.topic
                            .as_ref()
                            .is_some_and(|topic| !o.topics.contains(topic))
                    {
                        continue;
                    }
                    let w = match self.window_coordinates(
                        &WindowQuery {
                            occurrence_id: id.clone(),
                            before_turns: Some(0),
                            after_turns: Some(0),
                            max_bytes: Some(budget),
                        },
                        &mut redacted,
                        &mut metadata_budget,
                    ) {
                        Ok(w) => w,
                        Err(e)
                            if matches!(
                                e.code,
                                "NOT_FOUND"
                                    | "FORGOTTEN"
                                    | "QUERY_BUDGET_EXCEEDED"
                                    | "INVALID_PARAMS"
                            ) =>
                        {
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    let count = packet.verbatim_evidence.len();
                    self.pack_turn(
                        &mut packet,
                        w.turns.into_iter().next().expect("center"),
                        &mut positions,
                        &mut remaining,
                        &mut hydration_budget,
                        q.scope.as_deref(),
                    )?;
                    if packet.verbatim_evidence.len() > count {
                        seen_centers.insert(id);
                        break;
                    }
                }
            }
        }
        if strict {
            packed_hits.extend(packet.verbatim_evidence.iter().filter(|t|t.is_center).map(|t|json!({"object_kind":"record_occurrence","object_id":t.occurrence.occurrence_id,"excerpt":t.text})));
            matched = packet.hits.len() + packed_hits.len();
        }
        for hit in packed_hits {
            packet.coverage_receipt.truncated_by_budget |=
                !pack(&mut packet.hits, hit, &mut remaining)?;
        }
        neighbors.sort_by_key(|t| t.distance);
        for t in neighbors {
            self.pack_turn(
                &mut packet,
                t,
                &mut positions,
                &mut remaining,
                &mut hydration_budget,
                q.scope.as_deref(),
            )?;
        }
        for counter in counters {
            if counters_seen.insert(counter.clone()) {
                packet.coverage_receipt.truncated_by_budget |=
                    !pack(&mut packet.counterexamples, counter, &mut remaining)?;
            }
        }
        packet.coverage_receipt.matched_hits = matched;
        packet.coverage_receipt.redacted_turns = redacted.len();
        for hit in &packet.hits {
            if hit["object_kind"] == "memory_item"
                && let Some(id) = hit["object_id"].as_str()
            {
                matched_memory_ids.insert(id.to_owned());
            }
        }
        let collect_topics = |evidence: &[WindowTurn]| -> BTreeSet<String> {
            evidence
                .iter()
                .flat_map(|t| t.occurrence.topics.iter().cloned())
                .collect()
        };
        let mut matched_topics = if conflicts.is_empty() {
            BTreeSet::new()
        } else {
            collect_topics(&packet.verbatim_evidence)
        };
        if !conflicts.is_empty() {
            conflicts.sort_by_key(|card| {
                !conflict_is_relevant(
                    card,
                    operator,
                    q.topic.as_deref(),
                    &q.query,
                    &matched_memory_ids,
                    &matched_topics,
                )
            });
            pack_conflicts(conflicts, &mut packet, &mut remaining)?;
        }
        packet.coverage_receipt.omitted_conflicts = omitted_conflicts;
        if matched_topics.is_empty() && !visible_conflicts.is_empty() {
            matched_topics = collect_topics(&packet.verbatim_evidence);
        }
        let has_relevant_conflict = visible_conflicts.iter().any(|card| {
            conflict_is_relevant(
                card,
                operator,
                q.topic.as_deref(),
                &q.query,
                &matched_memory_ids,
                &matched_topics,
            )
        });
        packet.evidence_status = if has_relevant_conflict {
            EvidenceStatus::Conflict
        } else if !packet.verbatim_evidence.is_empty() || !packet.hits.is_empty() {
            EvidenceStatus::Supported
        } else {
            EvidenceStatus::Unknown
        };
        let mut session_keys = BTreeMap::new();
        for t in &packet.verbatim_evidence {
            session_keys.insert(
                t.occurrence.occurrence_id.clone(),
                self.session_key(&t.occurrence, &mut metadata_budget)?,
            );
        }
        packet.verbatim_evidence.sort_by(|a, b| {
            (
                a.occurrence.observed_utc_us.is_none(),
                a.occurrence.observed_utc_us,
                &session_keys[&a.occurrence.occurrence_id],
                a.occurrence.start_byte,
                &a.occurrence.occurrence_id,
            )
                .cmp(&(
                    b.occurrence.observed_utc_us.is_none(),
                    b.occurrence.observed_utc_us,
                    &session_keys[&b.occurrence.occurrence_id],
                    b.occurrence.start_byte,
                    &b.occurrence.occurrence_id,
                ))
        });
        if operator == PacketOperator::Enumerate {
            // Select for breadth first. Present the surviving hits on the same timeline as the quotes.
            let mut ordered = Vec::new();
            for hit in std::mem::take(&mut packet.hits) {
                let id = hit["object_id"].as_str().unwrap_or("");
                let timestamp=match hit["object_kind"].as_str() {
                    Some("record_occurrence")=>self.conn.prepare_cached("SELECT CAST(json_extract(occurrence_json,'$.observed_utc_us') AS INTEGER) FROM record_occurrences WHERE occurrence_id=?").map_err(sql)?.query_row([id],|r|r.get::<_,Option<i64>>(0)).map_err(sql)?,
                    Some("memory_item")=>self.conn.prepare_cached("SELECT coalesce(occurred_from_utc_us,valid_from_utc_us) FROM memory_items WHERE item_id=?").map_err(sql)?.query_row([id],|r|r.get::<_,Option<i64>>(0)).map_err(sql)?,
                    _=>None,
                };
                ordered.push(((timestamp.is_none(), timestamp), hit));
            }
            ordered.sort_by_key(|(key, _)| *key);
            packet.hits = ordered.into_iter().map(|(_, hit)| hit).collect();
        }
        packet.coverage_receipt.hydrated_turns = packet.verbatim_evidence.len();
        if let Some(info) = overview {
            packet.watermark.cortex_compiled_through_seq = info["compiled_through_seq"].as_u64();
            packet.cortex_overview = Some(info);
            packet.uncompiled_tail = tail;
            // Fast lookup has no reserved projection budget. Its nodes are empty.
            if wire_size(&packet)? > budget {
                packet.uncompiled_tail = None;
            }
            if wire_size(&packet)? > budget {
                packet.cortex_overview = None;
                packet.watermark.cortex_compiled_through_seq = None;
            }
        }
        let cap = q
            .ambient_budget_bytes
            .unwrap_or_else(|| budget.saturating_sub(19))
            .min(4000);
        let cap = if q.ambient_budget_bytes.is_none() {
            cap.min(budget.saturating_sub(wire_size(&packet)? + 19))
        } else {
            cap.saturating_sub(19)
        };
        if cap > 64 {
            packet.ambient_prefix = self.ambient_prefix(q.scope.as_deref(), cap)?;
        }
        Ok(packet)
    }
}
