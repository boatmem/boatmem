use super::*;
use AssociationKind as Kind;
use boatmem_search::AssociationOccurrence;
use boatmem_search::{
    AssociationQuery, EmbeddingClient, FactFilters, Query, QueryMode, RerankClient,
    association_occurrences, rerank_doc_text,
};
use std::{cell::RefCell, collections::BTreeSet};
const SEED_BATCH: usize = 32;

const MAX_SEEDS: usize = 20;
pub(super) const HUB_DEGREE: usize = 24;
const MAX_NEIGHBORS_PER_NODE: usize = 8;
const PPR_RESTART: f64 = 0.25;
const PPR_ROUNDS: usize = 8;
const MAX_HOPS: usize = 2;
const MAX_EDGES: usize = 128;
pub(super) const MAX_GRAPH_HITS: usize = MAX_SEEDS + MAX_EDGES;
const CORPORA: [Kind; 3] = [Kind::MemoryItem, Kind::Observation, Kind::RecordOccurrence];

fn seed_order(
    (a, x): &(f64, AssociationHit),
    (b, y): &(f64, AssociationHit),
) -> std::cmp::Ordering {
    y.matched_terms
        .len()
        .cmp(&x.matched_terms.len())
        .then_with(|| b.total_cmp(a))
        .then_with(|| y.created_seq.cmp(&x.created_seq))
        .then_with(|| x.object_id.cmp(&y.object_id))
}

struct Document {
    hit: AssociationHit,
    fields: Vec<String>,
}
struct Graph<'a, 'db> {
    reader: &'a SearchReader<'db>,
    has_erasure: bool,
    occurrences: RefCell<BTreeMap<String, Option<AssociationOccurrence>>>,
    anchors: RefCell<BTreeMap<String, Option<String>>>,
    revisions: RefCell<BTreeMap<String, Option<String>>>,
    scope: Option<&'a str>,
    cortex: Option<&'a Path>,
}
impl Store {
    pub fn search_associations(
        &self,
        d: i64,
        known: Known,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
    ) -> Result<AssociationResults> {
        self.search_associations_with_embeddings(d, known, index, query, mode, filters, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search_associations_with_embeddings(
        &self,
        d: i64,
        known: Known,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
    ) -> Result<AssociationResults> {
        self.search_associations_with_reranker(d, known, index, query, mode, filters, client, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search_associations_with_reranker(
        &self,
        d: i64,
        known: Known,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
        reranker: Option<&RerankClient>,
    ) -> Result<AssociationResults> {
        self.search_associations_with_cortex(
            d, known, index, query, mode, filters, client, reranker, None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn search_associations_with_cortex(
        &self,
        d: i64,
        known: Known,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
        reranker: Option<&RerankClient>,
        cortex: Option<&Path>,
    ) -> Result<AssociationResults> {
        self.with_packet_snapshot(d, known, |reader| {
            reader.associations_with_cortex(index, query, mode, filters, client, reranker, cortex)
        })
    }
}
impl SearchReader<'_> {
    pub fn associations(
        &self,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
    ) -> Result<AssociationResults> {
        self.associations_with_embeddings(index, query, mode, filters, None)
    }

    pub fn associations_with_embeddings(
        &self,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
    ) -> Result<AssociationResults> {
        self.associations_with_reranker(index, query, mode, filters, client, None)
    }

    pub fn associations_with_reranker(
        &self,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
        reranker: Option<&RerankClient>,
    ) -> Result<AssociationResults> {
        self.associations_with_cortex(index, query, mode, filters, client, reranker, None)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn associations_with_cortex(
        &self,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
        reranker: Option<&RerankClient>,
        cortex: Option<&Path>,
    ) -> Result<AssociationResults> {
        let reader = self;
        require(
            reader.projects_documents(),
            "associations requires a v5 ledger",
        )?;
        let plan = AssociationQuery::new(reader, index, query, mode, filters.require_evidence)?;
        let (scores, search_mode, vector_status) =
            plan.memory_vector_scores(reader.watermark(), filters, client);
        self.ranked_associations(
            &plan,
            query,
            filters,
            scores.as_ref(),
            search_mode,
            vector_status,
            reranker,
            cortex,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn ranked_associations(
        &self,
        plan: &AssociationQuery<'_>,
        query: Query<'_>,
        filters: FactFilters<'_>,
        vec_scores: Option<&boatmem_search::SemanticScores>,
        search_mode: &'static str,
        vector_status: String,
        reranker: Option<&RerankClient>,
        cortex: Option<&Path>,
    ) -> Result<AssociationResults> {
        let reader = self;
        let graph = Graph {
            reader,
            cortex,
            scope: filters.scope,
            has_erasure: reader.hard_forget_seq()? > 0,
            occurrences: Default::default(),
            anchors: Default::default(),
            revisions: Default::default(),
        };
        let view = reader.watermark();
        let seed_cap = reranker.map_or(MAX_SEEDS, |r| r.top_n().max(MAX_SEEDS));
        let mut budget = query.scan_budget;
        let mut seeds = Vec::new();
        for kind in CORPORA {
            let hybrid_memory = kind == Kind::MemoryItem && vec_scores.is_some();
            if kind == Kind::MemoryItem && vec_scores.is_none() {
                let prefix = plan.memory_prefix(view, seed_cap * 2)?;
                if prefix.len() > seed_cap {
                    let mut verified = Vec::new();
                    for (id, _) in prefix {
                        if let Some(mut doc) =
                            graph.matched(plan, kind, &id, filters.topic, None)?
                        {
                            doc.hit.score = 1.0 / (61 + verified.len()) as f64;
                            verified.push(doc.hit);
                            if verified.len() > seed_cap {
                                break;
                            }
                        }
                    }
                    if verified.len() > seed_cap {
                        seeds.extend(verified);
                        continue;
                    }
                }
            }
            let candidates = plan.candidates(reader, kind)?;
            let mut ranked = Vec::new();
            let through = candidates.as_ref().map_or(0, |c| c.through);
            let merged_ranker = (through < view.known_seq)
                .then(|| plan.merged_ranker(kind))
                .transpose()?;
            let mut visit = |ranked: &mut Vec<(f64, AssociationHit)>,
                             id: &str,
                             score: f64,
                             tail: bool|
             -> Result<()> {
                if let Some(doc) =
                    graph.matched(plan, kind, id, filters.topic, tail.then_some(&mut budget))?
                {
                    if let Some(ranker) = &merged_ranker {
                        let fields: Vec<_> = doc.fields.iter().map(String::as_str).collect();
                        ranker.insert(ranked.len(), &fields, kind)?;
                        ranked.push((0.0, doc.hit));
                    } else if hybrid_memory {
                        ranked.push((score, doc.hit));
                    } else {
                        let hit = (score, doc.hit);
                        let pos = ranked.partition_point(|entry| !seed_order(entry, &hit).is_gt());
                        if pos <= seed_cap {
                            ranked.insert(pos, hit);
                            ranked.truncate(seed_cap + 1);
                        }
                    }
                }
                Ok(())
            };
            if let Some(c) = &candidates {
                let settled = |candidate: &boatmem_search::AssociationCandidate,
                               ranked: &[(f64, AssociationHit)]| {
                    if merged_ranker.is_some() || hybrid_memory {
                        return false;
                    }
                    let Some((score, worst)) = ranked.get(seed_cap) else {
                        return false;
                    };
                    // Substring postings bound coverage from above. Canonical checks can
                    // only lower it. Include both deterministic tie breakers in the bound.
                    !candidate
                        .coverage
                        .cmp(&worst.matched_terms.len())
                        .then_with(|| candidate.score.total_cmp(score))
                        .then_with(|| candidate.seq.cmp(&worst.created_seq))
                        .then_with(|| worst.object_id.cmp(&candidate.id))
                        .is_gt()
                };
                'batches: for batch in c.ranked.chunks(SEED_BATCH) {
                    if settled(&batch[0], &ranked) {
                        break;
                    }
                    if kind == Kind::RecordOccurrence {
                        graph.prime_occurrences(batch.iter().map(|c| c.id.as_str()))?;
                    }
                    for candidate in batch {
                        if settled(candidate, &ranked) {
                            break 'batches;
                        }
                        visit(&mut ranked, &candidate.id, candidate.score, false)?;
                    }
                }
            }
            if through < view.known_seq {
                let indexed: BTreeSet<_> = candidates
                    .iter()
                    .flat_map(|c| c.ranked.iter().map(|c| c.id.as_str()))
                    .collect();
                let sql_text = match kind {
                    Kind::MemoryItem => {
                        "SELECT item_id FROM memory_items WHERE created_seq>?1 AND created_seq<=?2 UNION SELECT item_id FROM commitments WHERE created_seq>?1 AND created_seq<=?2 UNION SELECT object_id FROM projection_outbox WHERE event_kind='memory_item' AND tx_seq>?1 AND tx_seq<=?2 AND json_extract(payload_json,'$.table')='commitment_update' UNION SELECT m.item_id FROM memory_items m JOIN blobs b ON b.sha256=m.body_blob_sha256 WHERE b.created_seq>?1 AND b.created_seq<=?2 UNION SELECT m.item_id FROM memory_items m JOIN erasable_payloads b ON b.sha256=m.body_blob_sha256 WHERE b.created_seq>?1 AND b.created_seq<=?2"
                    }
                    Kind::Observation => {
                        "SELECT observation_id FROM observations WHERE created_seq>?1 AND created_seq<=?2"
                    }
                    Kind::RecordOccurrence => {
                        "SELECT occurrence_id FROM record_occurrences WHERE created_seq>?1 AND created_seq<=?2 ORDER BY revision_id,occurrence_id"
                    }
                };
                let mut stmt = reader.conn.prepare_cached(sql_text).map_err(sql)?;
                let mut rows = stmt.query(params![through, view.known_seq]).map_err(sql)?;
                loop {
                    let mut ids = Vec::new();
                    while ids.len() < SEED_BATCH {
                        let Some(row) = rows.next().map_err(sql)? else {
                            break;
                        };
                        let id: String = row.get(0).map_err(sql)?;
                        if !indexed.contains(id.as_str()) {
                            ids.push(id)
                        }
                    }
                    if ids.is_empty() {
                        break;
                    }
                    if kind == Kind::RecordOccurrence {
                        graph.prime_occurrences(ids.iter().map(String::as_str))?;
                    }
                    for id in ids {
                        visit(&mut ranked, &id, 0.0, true)?;
                    }
                }
            }
            if let Some(ranker) = merged_ranker {
                ranker.apply(&mut ranked)?;
            }
            ranked.sort_by(seed_order);
            if hybrid_memory && let Some(scores) = &vec_scores {
                let vec_rank = scores.ranks_for(ranked.iter().map(|(_, h)| h.object_id.as_str()));
                let mut seen_lex = BTreeSet::new();
                let mut fused = Vec::new();
                for (i, (_, mut hit)) in ranked.into_iter().enumerate() {
                    let lr = 1.0 / (61 + i) as f64;
                    let vr = vec_rank
                        .get(hit.object_id.as_str())
                        .map_or(0.0, |r| boatmem_search::semantic_rrf_boost(*r));
                    hit.score = lr + vr;
                    seen_lex.insert(hit.object_id.clone());
                    fused.push(hit);
                }
                let cmp = |x: &AssociationHit, y: &AssociationHit| {
                    y.score
                        .total_cmp(&x.score)
                        .then_with(|| y.created_seq.cmp(&x.created_seq))
                        .then_with(|| x.object_id.cmp(&y.object_id))
                };
                fused.sort_by(cmp);
                if !plan.strict_lexical() {
                    let target = seed_cap + 1;
                    for (i, (id, _)) in scores.ranked().enumerate() {
                        if seen_lex.contains(id.as_ref()) {
                            continue;
                        }
                        let vec_rrf = boatmem_search::semantic_rrf(i + 1);
                        if fused.len() >= target && fused[target - 1].score > vec_rrf {
                            break;
                        }
                        if let Some(mut doc) = graph.load(Kind::MemoryItem, id, filters.topic)? {
                            let raw = doc
                                .fields
                                .get(1)
                                .filter(|s| !s.trim().is_empty())
                                .or_else(|| doc.fields.first())
                                .map(String::as_str)
                                .unwrap_or("");
                            doc.hit.excerpt = raw[..raw
                                .floor_char_boundary(boatmem_search::EXCERPT_LIMIT.min(raw.len()))]
                                .to_owned();
                            doc.hit.recall_reason = RecallReason::SemanticSeed;
                            doc.hit.score = vec_rrf;
                            let pos = fused.partition_point(|e| !cmp(e, &doc.hit).is_gt());
                            if pos < target {
                                fused.insert(pos, doc.hit);
                                fused.truncate(target);
                            }
                        }
                    }
                }
                seeds.extend(fused.into_iter().take(seed_cap + 1));
            } else {
                for (i, (_, mut hit)) in ranked.into_iter().take(seed_cap + 1).enumerate() {
                    hit.score = 1.0 / (61 + i) as f64;
                    seeds.push(hit);
                }
            }
        }
        seeds.sort_by(|x, y| {
            y.score
                .total_cmp(&x.score)
                .then_with(|| y.created_seq.cmp(&x.created_seq))
                .then_with(|| x.object_kind.cmp(&y.object_kind))
                .then_with(|| x.object_id.cmp(&y.object_id))
        });
        let mut rerank_degraded = false;
        let rerank_status = if let Some(rr) = reranker {
            if seeds.len() <= 1 {
                Some("skipped:insufficient_candidates".to_owned())
            } else {
                let n = seeds.len().min(rr.top_n());
                let docs: Vec<String> = seeds[..n]
                    .iter()
                    .map(|h| rerank_doc_text(h.title.as_deref(), &h.excerpt))
                    .collect();
                let _disclosure_guard = reader.lock_outbound_disclosure()?;
                match rr.rerank(query.query, &docs) {
                    Ok(scores) => {
                        let mut prefix: Vec<(f64, usize, AssociationHit)> = seeds
                            .drain(..n)
                            .enumerate()
                            .map(|(i, mut h)| {
                                h.score = scores[i];
                                (scores[i], i, h)
                            })
                            .collect();
                        prefix.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                        let mut reordered: Vec<AssociationHit> =
                            prefix.into_iter().map(|(_, _, h)| h).collect();
                        reordered.append(&mut seeds);
                        seeds = reordered;
                        Some("ready".to_owned())
                    }
                    Err(e) if query.offset > 0 => {
                        return Err(error(
                            "RERANK_UNAVAILABLE",
                            format!(
                                "reranker unavailable during paginated continuation ({}); restart from offset 0",
                                e.code
                            ),
                        ));
                    }
                    Err(e) => {
                        rerank_degraded = true;
                        Some(format!("degraded:{}", e.code.to_ascii_lowercase()))
                    }
                }
            }
        } else {
            None
        };
        let mut truncated = seeds.len() > MAX_SEEDS;
        seeds.truncate(MAX_SEEDS);
        graph.expand(&mut seeds, &mut truncated, query.query, vec_scores)?;
        let next = query.offset.saturating_add(query.limit);
        let next_offset = (!rerank_degraded && next < seeds.len()).then_some(next);
        let mut hits: Vec<_> = seeds
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
            .collect();
        for hit in &mut hits {
            if hit.object_kind == Kind::Observation {
                hit.derivation_inputs = graph.inputs(&hit.object_id)?;
            }
        }
        Ok(AssociationResults {
            view: view.clone(),
            channel: "associations",
            search_mode,
            vector_status,
            rerank_status,
            hits,
            next_offset,
            truncated,
        })
    }
}
impl Graph<'_, '_> {
    fn matched(
        &self,
        plan: &AssociationQuery<'_>,
        kind: Kind,
        id: &str,
        topic: Option<&str>,
        budget: Option<&mut usize>,
    ) -> Result<Option<Document>> {
        let Some(mut doc) = self.load(kind, id, topic)? else {
            return Ok(None);
        };
        if let Some(remaining) = budget {
            *remaining = remaining
                .checked_sub(doc.fields.iter().map(String::len).sum::<usize>().max(1))
                .ok_or_else(|| {
                    error(
                        "QUERY_BUDGET_EXCEEDED",
                        "canonical association scan exceeded the byte budget",
                    )
                })?;
        }
        let fields: Vec<_> = doc.fields.iter().map(String::as_str).collect();
        let counter_start = if kind == Kind::Observation {
            2
        } else {
            usize::MAX
        };
        let Some((terms, excerpt, counter)) = plan.lexical_match(kind, &fields, counter_start)
        else {
            return Ok(None);
        };
        doc.hit.matched_terms = terms;
        doc.hit.excerpt = excerpt;
        doc.hit.counterexample_matched = counter;
        Ok(Some(doc))
    }
    fn load(&self, kind: Kind, id: &str, topic: Option<&str>) -> Result<Option<Document>> {
        let conn = self.reader.conn;
        let view = self.reader.watermark();
        let args = named_params! {":id":id,":topic":topic,":scope":self.scope,":k":view.known_seq,":d":view.valid_at_utc_us};
        let mut hit = AssociationHit {
            object_kind: kind,
            object_id: id.into(),
            memory_kind: None,
            observation_kind: None,
            authority_tag: AuthorityTag::SourceRecord,
            title: None,
            excerpt: String::new(),
            scope: None,
            counterexamples: Vec::new(),
            counterexample_matched: false,
            derivation_inputs: Vec::new(),
            recall_reason: RecallReason::LexicalSeed,
            hop: 0,
            path: Vec::new(),
            matched_terms: Vec::new(),
            score: 0.,
            created_seq: 0,
        };
        let fields = match kind {
            Kind::MemoryItem => {
                let query = format!(
                    "SELECT p.payload_json,p.created_seq,c.matter_key FROM ({PROJECT_MEMORY} AND m.item_id=:id) p LEFT JOIN commitments c ON c.item_id=p.item_id AND c.created_seq<=:k WHERE p.effective_status='active' AND (:scope IS NULL OR p.scope=:scope) AND (:topic IS NULL OR p.subject_key=:topic OR c.matter_key=:topic) AND NOT EXISTS(SELECT 1 FROM derived_invalidations WHERE derived_kind='memory_item' AND derived_id=p.item_id)"
                );
                let Some((raw, seq, matter)) = conn
                    .prepare_cached(&query)
                    .map_err(sql)?
                    .query_row(args, |r| {
                        Ok((
                            r.get::<_, Vec<u8>>(0)?,
                            r.get(1)?,
                            r.get::<_, Option<String>>(2)?,
                        ))
                    })
                    .optional()
                    .map_err(sql)?
                else {
                    return Ok(None);
                };
                let mut item: MemoryItem = strict_json(&raw)?;
                restore_item(conn, view.known_seq, &mut item)?;
                let body = item.body_text;
                hit.title = Some(item.title.clone());
                hit.scope = Some(item.scope);
                hit.memory_kind = Some(item.kind);
                hit.authority_tag = AuthorityTag::Epistemic {
                    level: item.epistemic_level,
                };
                hit.created_seq = seq;
                std::iter::once(item.title)
                    .chain(body)
                    .chain(matter)
                    .chain(if item.kind == MemoryKind::Commitment {
                        condition_texts(conn, view.known_seq, id, false)?
                    } else {
                        Vec::new()
                    })
                    .collect::<Vec<_>>()
            }
            Kind::Observation => {
                let query = format!(
                    "SELECT o.payload_json,o.created_seq FROM observations o WHERE o.observation_id=:id AND {} AND {} AND (:scope IS NULL OR o.scope=:scope) AND (:topic IS NULL OR o.target_key=:topic) AND NOT EXISTS(SELECT 1 FROM derived_invalidations WHERE derived_kind='observation' AND derived_id=o.observation_id)",
                    reflection::OBSERVATION_VISIBLE,
                    reflection::OBSERVATION_ACTIVE
                );
                let Some((raw, seq)) = conn
                    .prepare_cached(&query)
                    .map_err(sql)?
                    .query_row(args, |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?)))
                    .optional()
                    .map_err(sql)?
                else {
                    return Ok(None);
                };
                let o = observation_text(conn, view.known_seq, &raw)?;
                hit.title = Some(o.summary.clone());
                hit.scope = Some(o.scope);
                hit.observation_kind = Some(o.kind);
                hit.authority_tag = AuthorityTag::DerivedObservation;
                hit.created_seq = seq;
                hit.counterexamples = o.counterexamples.clone();
                [o.summary, o.target_key]
                    .into_iter()
                    .chain(o.counterexamples)
                    .collect()
            }
            Kind::RecordOccurrence => {
                self.prime_occurrences(std::iter::once(id))?;
                let cache = self.occurrences.borrow();
                let Some((o, seq, text)) = cache.get(id).and_then(Option::as_ref) else {
                    return Ok(None);
                };
                let scope = self.reader.namespace(&o.revision_id)?;
                if self.scope.is_some_and(|s| s != scope)
                    || topic.is_some_and(|t| !o.topics.iter().any(|x| x == t))
                {
                    return Ok(None);
                }
                hit.scope = Some(scope);
                hit.created_seq = *seq;
                vec![text.clone()]
            }
        };
        hit.excerpt = fields[0]
            [..fields[0].floor_char_boundary(boatmem_search::EXCERPT_LIMIT.min(fields[0].len()))]
            .into();
        Ok(Some(Document { hit, fields }))
    }
    fn prime_occurrences<'s>(&self, ids: impl Iterator<Item = &'s str>) -> Result<()> {
        let requested: BTreeSet<_> = ids.collect();
        let ids: BTreeSet<_> = requested
            .iter()
            .filter(|id| !self.occurrences.borrow().contains_key(**id))
            .map(|id| (*id).to_owned())
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        // Even at a historical pin, an erased fingerprint on a later anchor
        // blocks the intersecting occurrence before it can become a seed.
        let visible = if self.has_erasure {
            let query = format!(
                "WITH {EVIDENCE_CTES} SELECT occurrence_id FROM live_occurrence WHERE occurrence_id IN (SELECT value FROM json_each(:ids))"
            );
            let view = self.reader.watermark();
            self.reader
                .conn
                .prepare_cached(&query)
                .map_err(sql)?
                .query_map(
                    named_params! {
                        ":ids":serde_json::to_string(&ids).map_err(|e| error("INVALID_JSON",e))?,
                        ":d":view.valid_at_utc_us, ":k":view.known_seq, ":scope":self.scope
                    },
                    |r| r.get(0),
                )
                .map_err(sql)?
                .collect::<rusqlite::Result<BTreeSet<_>>>()
                .map_err(sql)?
        } else {
            ids.clone()
        };
        let mut rows = association_occurrences(self.reader, &visible)?;
        let mut cache = self.occurrences.borrow_mut();
        if cache.len() + ids.len() > 128 {
            cache.retain(|id, _| requested.contains(id.as_str()));
        }
        for id in ids {
            let value = rows.remove(&id);
            cache.insert(id, value);
        }
        Ok(())
    }
    fn prime_sources(&self, kind: &str, ids: BTreeSet<String>) -> Result<()> {
        let anchors = kind == "anchor";
        let cache = if anchors {
            &self.anchors
        } else {
            &self.revisions
        };
        let missing = ids
            .into_iter()
            .filter(|id| !cache.borrow().contains_key(id))
            .collect::<BTreeSet<_>>();
        if missing.is_empty() {
            return Ok(());
        }
        let empty = BTreeSet::new();
        let scope = if anchors {
            ReadScope::FactEvidence {
                anchors: &missing,
                occurrences: &empty,
            }
        } else {
            ReadScope::AssociationRevisions(&missing)
        };
        let data = self.reader.scoped(scope)?;
        let view = self.reader.watermark();
        let vis = EvidenceView::new(&data, view.valid_at_utc_us, view.known_seq);
        for id in missing {
            let revision = if anchors {
                match data.anchors.get(&id) {
                    Some(a)
                        if vis.anchor(&id).0
                            && self
                                .reader
                                .forgotten(None, None, Some(&a.value.quote_sha256))?
                                .is_none() =>
                    {
                        Some(a.value.revision_id.as_str())
                    }
                    _ => None,
                }
            } else {
                vis.span(&id, 0, usize::MAX).0.then_some(id.as_str())
            };
            let namespace = if let Some(r) = revision.and_then(|id| data.revisions.get(id))
                && self
                    .reader
                    .forgotten(Some(&r.value.revision_id), None, Some(&r.value.blob_sha256))?
                    .is_none()
            {
                Some(self.reader.namespace(&r.value.revision_id)?)
            } else {
                None
            };
            cache.borrow_mut().insert(id, namespace);
        }
        Ok(())
    }
    fn inputs(&self, id: &str) -> Result<Vec<DerivationInput>> {
        let mut stmt=self.reader.conn.prepare_cached("SELECT input_kind,input_id,input_seq FROM derivation_inputs WHERE derived_kind='observation' AND derived_id=? AND created_seq<=? ORDER BY input_kind,input_id").map_err(sql)?;
        let mut result = Vec::new();
        let inputs = stmt
            .query_map(params![id, self.reader.watermark().known_seq], |r| {
                Ok(DerivationInput {
                    derived_kind: "observation".into(),
                    derived_id: id.into(),
                    input_kind: r.get(0)?,
                    input_id: r.get(1)?,
                    input_seq: r.get(2)?,
                })
            })
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        for kind in ["anchor", "source_revision"] {
            self.prime_sources(
                kind,
                inputs
                    .iter()
                    .filter(|i| i.input_kind == kind)
                    .map(|i| i.input_id.clone())
                    .collect(),
            )?;
        }
        for batch in inputs.chunks(SEED_BATCH) {
            self.prime_occurrences(
                batch
                    .iter()
                    .filter(|i| i.input_kind == "occurrence")
                    .map(|i| i.input_id.as_str()),
            )?;
            for input in batch {
                let visible = if let Some(kind) = CORPORA
                    .into_iter()
                    .find(|k| k.lineage_name() == input.input_kind)
                {
                    self.load(kind, &input.input_id, None)?.is_some()
                } else {
                    let cache = if input.input_kind == "anchor" {
                        &self.anchors
                    } else {
                        &self.revisions
                    };
                    cache
                        .borrow()
                        .get(&input.input_id)
                        .and_then(Option::as_deref)
                        .is_some_and(|s| self.scope.is_none_or(|scope| s == scope))
                };
                if visible {
                    result.push(input.clone())
                }
            }
        }
        Ok(result)
    }
    fn expand(
        &self,
        hits: &mut Vec<AssociationHit>,
        truncated: &mut bool,
        query: &str,
        scores: Option<&boatmem_search::SemanticScores>,
    ) -> Result<()> {
        if hits.is_empty() {
            return Ok(());
        }
        let seed_count = hits.len();
        let mut positions: BTreeMap<Node, usize> = hits
            .iter()
            .enumerate()
            .map(|(i, h)| ((h.object_kind, h.object_id.clone()), i))
            .collect();
        let mut front: Vec<_> = positions.keys().cloned().collect();
        let mut adjacency = BTreeMap::<Node, BTreeMap<Node, f64>>::new();
        let mut remaining = MAX_EDGES;
        let sql_text = route_query();
        let mut stmt = self.reader.conn.prepare_cached(&sql_text).map_err(sql)?;
        let side = self
            .cortex
            .map(|p| self.reader.edge_snapshot(p))
            .transpose()?
            .flatten();
        for depth in 0..=MAX_HOPS {
            if front.is_empty() || (*truncated && remaining == 0) {
                break;
            }
            // Reserve room for the next frontier even if the first one contains a hub.
            let cap = if depth == 0 {
                remaining / MAX_HOPS
            } else {
                remaining
            };
            struct RouteEdge {
                src: Node,
                dst: Node,
                relation: String,
                direction: String,
                via_id: Option<String>,
                rationale: Option<String>,
                weight: f64,
                clipped: bool,
            }
            let mut accepted = 0;
            let view = self.reader.watermark();
            let batch: Vec<RouteEdge> = {
                let front_json = encode_nodes(front.iter())?;
                let edges = if let Some((db, allow)) = &side {
                    self.reader
                        .frontier_edges(db, *allow, &front_json, self.scope)?
                } else {
                    vec![]
                };
                let mut rows = stmt
                    .query(named_params! {
                        ":edges":serde_json::to_string(&edges).map_err(|e|error("JSON",e))?, ":front": front_json, ":seen": encode_nodes(positions.keys())?,
                        ":k":view.known_seq, ":d":view.valid_at_utc_us, ":scope":self.scope,
                        ":depth":depth, ":max_hops":MAX_HOPS, ":hub":HUB_DEGREE,
                        ":sample":MAX_EDGES / MAX_HOPS, ":take":cap+1
                    })
                    .map_err(sql)?;
                let mut out = Vec::new();
                while let Some(row) = rows.next().map_err(sql)? {
                    out.push(RouteEdge {
                        src: read_node(row, 0)?,
                        dst: read_node(row, 2)?,
                        relation: row.get(4).map_err(sql)?,
                        direction: row.get(5).map_err(sql)?,
                        via_id: row.get(6).map_err(sql)?,
                        rationale: row.get(7).map_err(sql)?,
                        weight: row.get(8).map_err(sql)?,
                        clipped: row.get(9).map_err(sql)?,
                    });
                }
                out
            };
            front.clear();
            // Batch-prime newly discovered occurrences before loading to prevent N+1
            // evidence queries when hard_forget_seq() > 0.
            self.prime_occurrences(
                batch
                    .iter()
                    .take(cap)
                    .filter(|e| {
                        e.dst.0 == Kind::RecordOccurrence && !positions.contains_key(&e.dst)
                    })
                    .map(|e| e.dst.1.as_str()),
            )?;
            for edge in batch {
                let RouteEdge {
                    src,
                    dst,
                    relation,
                    direction,
                    via_id,
                    rationale,
                    weight,
                    clipped,
                } = edge;
                if accepted == cap {
                    *truncated = true;
                    break;
                }
                if depth == MAX_HOPS && !positions.contains_key(&dst) {
                    *truncated = true;
                    break;
                }
                if !positions.contains_key(&dst) {
                    let Some(mut doc) = self.load(dst.0, &dst.1, None)? else {
                        continue;
                    };
                    let parent = &hits[positions[&src]];
                    doc.hit.path = parent.path.clone();
                    doc.hit.path.push(AssociationStep {
                        from_kind: src.0,
                        from_id: src.1.clone(),
                        to_kind: dst.0,
                        to_id: dst.1.clone(),
                        relation,
                        direction,
                        via_id,
                        rationale,
                    });
                    doc.hit.hop = depth + 1;
                    doc.hit.recall_reason = RecallReason::GraphExpansion;
                    positions.insert(dst.clone(), hits.len());
                    hits.push(doc.hit);
                    front.push(dst.clone());
                }
                *truncated |= clipped;
                // Traversal is bidirectional; the witness records the ledger direction.
                adjacency
                    .entry(src.clone())
                    .or_default()
                    .insert(dst.clone(), weight);
                adjacency.entry(dst).or_default().insert(src, weight);
                accepted += 1;
                remaining -= 1;
            }
        }
        if hits.len() > seed_count {
            let semantic = scores
                .map(|s| {
                    s.similarities_for(
                        hits.iter()
                            .filter(|h| h.object_kind == Kind::MemoryItem)
                            .map(|h| h.object_id.as_str()),
                    )
                })
                .unwrap_or_default();
            let query_terms = boatmem_search::natural_query_terms(query);
            let factors: Vec<_> = hits
                .iter()
                .map(|h| {
                    let fields = format!(
                        "{} {} {}",
                        h.title.as_deref().unwrap_or(""),
                        h.excerpt,
                        h.matched_terms.join(" ")
                    )
                    .to_lowercase();
                    let lexical = super::packet::terms_overlap(&query_terms, &fields);
                    let sim = if h.object_kind == Kind::MemoryItem {
                        semantic.get(h.object_id.as_str()).copied().unwrap_or(0.)
                    } else {
                        0.
                    };
                    0.25 + 0.75 * lexical.max(sim.clamp(0., 1.))
                })
                .collect();
            for neighbors in adjacency.values_mut() {
                for (dst, weight) in neighbors {
                    *weight *= factors[positions[dst]];
                }
            }
            let ranks = personalized_rank(&hits[..seed_count], &adjacency);
            let expanded = &mut hits[seed_count..];
            for h in expanded.iter_mut() {
                h.score = ranks
                    .get(&(h.object_kind, h.object_id.clone()))
                    .copied()
                    .unwrap_or(0.0);
            }
            expanded.sort_by(|a, b| {
                b.score
                    .total_cmp(&a.score)
                    .then_with(|| a.hop.cmp(&b.hop))
                    .then_with(|| a.object_kind.cmp(&b.object_kind))
                    .then_with(|| a.object_id.cmp(&b.object_id))
            });
            // Apply the fan-out contract to ranked witnesses. Keep the path to every
            // emitted two-hop hit present on the unpaginated result as well.
            let mut kept = BTreeSet::new();
            for hop in 1..=MAX_HOPS {
                let mut counts = BTreeMap::new();
                for hit in expanded.iter().filter(|h| h.hop == hop) {
                    let step = hit.path.last().expect("expanded witness");
                    let parent = (step.from_kind, step.from_id.clone());
                    let count = counts.entry(parent.clone()).or_insert(0);
                    if (hop == 1 || kept.contains(&parent)) && *count < MAX_NEIGHBORS_PER_NODE {
                        kept.insert((hit.object_kind, hit.object_id.clone()));
                        *count += 1;
                    } else {
                        *truncated = true;
                    }
                }
            }
            hits.retain(|h| h.hop == 0 || kept.contains(&(h.object_kind, h.object_id.clone())));
        }
        Ok(())
    }
}

type Node = (Kind, String);

fn read_node(row: &rusqlite::Row<'_>, column: usize) -> Result<Node> {
    let name: String = row.get(column).map_err(sql)?;
    let kind = CORPORA
        .into_iter()
        .find(|k| k.lineage_name() == name)
        .ok_or_else(|| error("INVALID_GRAPH", "unknown association endpoint"))?;
    Ok((kind, row.get(column + 1).map_err(sql)?))
}

fn encode_nodes<'a>(nodes: impl Iterator<Item = &'a Node>) -> Result<String> {
    let ids: Vec<_> = nodes.map(|(k, id)| (k.lineage_name(), id)).collect();
    serde_json::to_string(&ids).map_err(|e| error("INVALID_JSON", e))
}

const EVIDENCE_CTES: &str = include_str!("association_evidence.sql");

fn route_query() -> String {
    let visible = |endpoint: &str| {
        format!("CASE i.{endpoint}_kind
        WHEN 'memory_item' THEN EXISTS(SELECT 1 FROM live_memory m WHERE m.item_id=i.{endpoint}_id)
        WHEN 'observation' THEN EXISTS(SELECT 1 FROM live_observation o WHERE o.observation_id=i.{endpoint}_id)
        WHEN 'occurrence' THEN EXISTS(SELECT 1 FROM live_occurrence r WHERE r.occurrence_id=i.{endpoint}_id) END")
    };
    format!(
        include_str!("association_routes.sql"),
        project_memory = PROJECT_MEMORY,
        edge_visibility = EDGE_VISIBILITY,
        observation_visible = reflection::OBSERVATION_VISIBLE,
        observation_active = reflection::OBSERVATION_ACTIVE,
        evidence = EVIDENCE_CTES,
        anonymous_alias = "label GLOB 'speaker*' OR label GLOB 'unknown*'
            OR label GLOB '*:speaker*' OR label GLOB '*:unknown*'
            OR label GLOB '*待核发言人*' OR label GLOB '*录音参与者*'
            OR label GLOB '*缺失实名*' OR label GLOB '*实名缺失*'",
        front_members = format_args!(
            include_str!("association_membership.sql"),
            memory_filter = "m.item_id IN (SELECT id FROM front WHERE kind='memory_item')",
            edge_filter = "e.to_id IN (SELECT id FROM front WHERE kind='memory_item')",
            binding_filter = "oe.occurrence_id IN (SELECT id FROM front WHERE kind='occurrence')"
        ),
        local_members = format_args!(
            include_str!("association_membership.sql"),
            memory_filter = "m.subject_key IN (SELECT entity FROM origin)",
            edge_filter = "e.from_id IN (SELECT entity FROM origin)",
            binding_filter = "oe.entity_id IN (SELECT entity FROM origin)"
        ),
        input_visible = visible("input"),
        derived_visible = visible("derived")
    )
}

fn personalized_rank(
    seeds: &[AssociationHit],
    adjacency: &BTreeMap<Node, BTreeMap<Node, f64>>,
) -> BTreeMap<Node, f64> {
    // Scale first so arbitrary finite reranker logits cannot overflow the sum.
    let scale = seeds
        .iter()
        .map(|h| h.score.abs())
        .fold(0.0, f64::max)
        .max(f64::MIN_POSITIVE);
    let floor = seeds.iter().map(|h| h.score / scale).fold(0.0, f64::min);
    let mut restart: BTreeMap<_, _> = seeds
        .iter()
        .map(|h| {
            (
                (h.object_kind, h.object_id.clone()),
                h.score / scale - floor,
            )
        })
        .collect();
    let total: f64 = restart.values().sum();
    for p in restart.values_mut() {
        *p = if total > 0.0 {
            *p / total
        } else {
            1.0 / seeds.len() as f64
        };
    }
    let mut rank = restart.clone();
    for _ in 0..PPR_ROUNDS {
        let mut next = BTreeMap::new();
        let mut returned = PPR_RESTART;
        for (node, mass) in &rank {
            let moving = (1.0 - PPR_RESTART) * mass;
            if let Some(edges) = adjacency.get(node) {
                // A lone weak bridge must still attenuate. Return unspent transition
                // mass to the personalization distribution, just as for dangling nodes.
                let sum: f64 = edges.values().sum();
                let denominator = sum.max(1.0);
                returned += moving * (1.0 - sum / denominator);
                for (dst, w) in edges {
                    *next.entry(dst.clone()).or_default() += moving * w / denominator;
                }
            } else {
                returned += moving;
            }
        }
        for (node, p) in &restart {
            *next.entry(node.clone()).or_default() += returned * p;
        }
        rank = next;
    }
    rank
}
