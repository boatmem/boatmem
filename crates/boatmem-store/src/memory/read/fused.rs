use super::*;
use boatmem_search::{
    AssociationQuery, EmbeddingClient, FactFilters, FactObjectKind, Query, QueryMode, RerankClient,
    rerank_doc_text,
};

#[derive(Debug, Serialize)]
pub struct FusedScores {
    pub facts_rank: Option<usize>,
    pub associations_rank: Option<usize>,
    pub fused_rrf_score: f64,
    pub rerank_score: Option<f64>,
}

impl FusedScores {
    fn new(facts_rank: Option<usize>, associations_rank: Option<usize>) -> Self {
        const FACT_WEIGHT: f64 = 1.0;
        const ASSOCIATION_WEIGHT: f64 = 0.85;
        let fused_rrf_score = facts_rank.map_or(0.0, |r| FACT_WEIGHT / (60.0 + r as f64))
            + associations_rank.map_or(0.0, |r| ASSOCIATION_WEIGHT / (60.0 + r as f64));
        Self {
            facts_rank,
            associations_rank,
            fused_rrf_score,
            rerank_score: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct FusedHit {
    pub object_kind: AssociationKind,
    pub object_id: String,
    pub source_channels: Vec<SearchChannel>,
    pub epistemic_level: Option<EpistemicLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authority_tag: Option<AuthorityTag>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub counterexamples: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counterexample_matched: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<AssociationStep>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub derivation_inputs: Vec<DerivationInput>,
    pub title: Option<String>,
    pub excerpt: String,
    pub score_breakdown: FusedScores,
}

#[derive(Debug, Serialize)]
pub struct FusedResults {
    #[serde(flatten)]
    pub view: View,
    pub channel: &'static str,
    pub search_mode: &'static str,
    pub vector_status: String,
    pub rerank_status: Option<String>,
    pub hits: Vec<FusedHit>,
    pub next_offset: Option<usize>,
}

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub fn search_fused_with_cortex(
        &self,
        d: i64,
        k: Known,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
        reranker: Option<&RerankClient>,
        cortex: Option<&Path>,
    ) -> Result<FusedResults> {
        self.with_packet_snapshot(d, k, |reader| {
            reader.fused_candidates(index, query, mode, filters, client, reranker, false, cortex)
        })
    }
}
impl SearchReader<'_> {
    pub fn search_fused(
        &self,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
        reranker: Option<&RerankClient>,
    ) -> Result<FusedResults> {
        self.fused_candidates(index, query, mode, filters, client, reranker, false, None)
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn fused_candidates(
        &self,
        index: &Path,
        query: Query<'_>,
        mode: QueryMode,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
        reranker: Option<&RerankClient>,
        deep: bool,
        cortex: Option<&Path>,
    ) -> Result<FusedResults> {
        require(self.projects_documents(), "fused requires a v5 ledger")?;
        let plan = AssociationQuery::new(self, index, query, mode, filters.require_evidence)?;
        let mut inputs = plan.fusion_vectors(self, filters, client)?;
        let search_mode = if inputs.all.is_some() {
            "hybrid_rrf"
        } else {
            "lexical_only"
        };
        // Pagination applies after fusion. A low-ranked hit in either list may appear in both.
        let all_scores = inputs.all.take();
        let associations = self.ranked_associations(
            &plan,
            Query {
                limit: super::associations::MAX_GRAPH_HITS,
                offset: 0,
                ..query
            },
            filters,
            all_scores.as_ref(),
            search_mode,
            inputs.status.clone(),
            None,
            cortex,
        )?;
        let window = query
            .offset
            .saturating_add(query.limit)
            .max(reranker.map_or(0, RerankClient::top_n))
            .saturating_add(1);
        let facts = plan.fusion_facts(self, filters, inputs, &associations.hits, window)?;
        let overlaps: std::collections::BTreeSet<_> = associations
            .hits
            .iter()
            .map(|h| (h.object_kind, h.object_id.as_str()))
            .collect();
        let mut by_object = BTreeMap::new();
        for (i, fact) in facts.into_iter().enumerate() {
            let object_kind = match fact.object_kind {
                FactObjectKind::MemoryItem => AssociationKind::MemoryItem,
                FactObjectKind::RecordOccurrence => AssociationKind::RecordOccurrence,
            };
            if i >= window && !overlaps.contains(&(object_kind, fact.object_id.as_str())) {
                continue;
            }
            by_object.insert(
                (object_kind, fact.object_id.clone()),
                FusedHit {
                    object_kind,
                    object_id: fact.object_id,
                    source_channels: vec![SearchChannel::Facts],
                    epistemic_level: Some(fact.epistemic_level),
                    authority_tag: None,
                    counterexamples: Vec::new(),
                    counterexample_matched: None,
                    path: Vec::new(),
                    derivation_inputs: Vec::new(),
                    title: fact.title,
                    excerpt: fact.excerpt,
                    score_breakdown: FusedScores::new(Some(i + 1), None),
                },
            );
        }
        for (i, assoc) in associations.hits.into_iter().enumerate() {
            use std::collections::btree_map::Entry;
            let rank = Some(i + 1);
            match by_object.entry((assoc.object_kind, assoc.object_id.clone())) {
                Entry::Occupied(mut entry) => {
                    let hit = entry.get_mut();
                    hit.authority_tag = Some(assoc.authority_tag);
                    hit.counterexample_matched = Some(assoc.counterexample_matched);
                    hit.counterexamples = assoc.counterexamples;
                    hit.path = assoc.path;
                    hit.derivation_inputs = assoc.derivation_inputs;
                    hit.source_channels.push(SearchChannel::Associations);
                    hit.score_breakdown = FusedScores::new(hit.score_breakdown.facts_rank, rank);
                }
                Entry::Vacant(entry) => {
                    let level = match assoc.authority_tag {
                        AuthorityTag::Epistemic { level } => Some(level),
                        AuthorityTag::DerivedObservation | AuthorityTag::SourceRecord => None,
                    };
                    entry.insert(FusedHit {
                        object_kind: assoc.object_kind,
                        object_id: assoc.object_id,
                        source_channels: vec![SearchChannel::Associations],
                        epistemic_level: level,
                        authority_tag: Some(assoc.authority_tag),
                        counterexamples: assoc.counterexamples,
                        counterexample_matched: Some(assoc.counterexample_matched),
                        path: assoc.path,
                        derivation_inputs: assoc.derivation_inputs,
                        title: assoc.title,
                        excerpt: assoc.excerpt,
                        score_breakdown: FusedScores::new(None, rank),
                    });
                }
            }
        }
        let mut hits: Vec<_> = by_object.into_values().collect();
        // Stable sort preserves (object_kind, object_id) for ties.
        hits.sort_by(|a, b| {
            b.score_breakdown
                .fused_rrf_score
                .total_cmp(&a.score_breakdown.fused_rrf_score)
        });
        // Expanded witnesses are already PPR-ranked by the association channel. Reserve
        // one deep slot for its highest-ranked two-hop witness before optional reranking.
        if deep
            && query.limit >= 2
            && hits.len() > query.limit
            && let Some((pos, _)) = hits
                .iter()
                .enumerate()
                .filter(|(_, h)| h.path.len() >= 2)
                .min_by_key(|(_, h)| h.score_breakdown.associations_rank)
            && pos >= query.limit
        {
            hits[query.limit - 1..=pos].rotate_right(1);
        }
        let mut degraded = false;
        let rerank_status = if let Some(rr) = reranker {
            let n = rr.top_n().min(hits.len());
            if n < 2 {
                Some("skipped:insufficient_candidates".into())
            } else {
                let prefix = &mut hits[..n];
                let docs = prefix
                    .iter()
                    .map(|h| rerank_doc_text(h.title.as_deref(), &h.excerpt))
                    .collect::<Vec<_>>();
                let _guard = self.lock_outbound_disclosure()?;
                match rr.rerank(query.query, &docs) {
                    Ok(scores) => {
                        for (hit, score) in prefix.iter_mut().zip(scores) {
                            hit.score_breakdown.rerank_score = Some(score);
                        }
                        prefix.sort_by(|a, b| {
                            b.score_breakdown
                                .rerank_score
                                .unwrap()
                                .total_cmp(&a.score_breakdown.rerank_score.unwrap())
                        });
                        Some("ready".into())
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
                        degraded = true;
                        Some(format!("degraded:{}", e.code.to_ascii_lowercase()))
                    }
                }
            }
        } else {
            None
        };
        let end = query.offset.saturating_add(query.limit);
        Ok(FusedResults {
            view: self.watermark().clone(),
            channel: "fused",
            search_mode,
            vector_status: associations.vector_status,
            rerank_status,
            next_offset: (!degraded && end < hits.len()).then_some(end),
            hits: hits
                .into_iter()
                .skip(query.offset)
                .take(query.limit)
                .collect(),
        })
    }
}
