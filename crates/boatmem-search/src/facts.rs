use super::*;
use std::cmp::Reverse;

#[derive(Clone, Copy, Debug, Default)]
pub struct FactFilters<'a> {
    pub topic: Option<&'a str>,
    pub scope: Option<&'a str>,
    pub require_evidence: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FactObjectKind {
    MemoryItem,
    RecordOccurrence,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FactEvidenceStatus {
    Evidenced,
    Attributed,
}

#[derive(Clone, Debug, Serialize)]
pub struct FactEvidenceRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occurrence_id: Option<String>,
    pub revision_id: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub quote_sha256: String,
}

impl From<&Anchor> for FactEvidenceRef {
    fn from(a: &Anchor) -> Self {
        Self {
            anchor_id: Some(a.anchor_id.clone()),
            occurrence_id: None,
            revision_id: a.revision_id.clone(),
            start_byte: a.start_byte,
            end_byte: a.end_byte,
            quote_sha256: a.quote_sha256.clone(),
        }
    }
}

impl From<&RecordOccurrence> for FactEvidenceRef {
    fn from(o: &RecordOccurrence) -> Self {
        Self {
            anchor_id: None,
            occurrence_id: Some(o.occurrence_id.clone()),
            revision_id: o.revision_id.clone(),
            start_byte: o.start_byte,
            end_byte: o.end_byte,
            quote_sha256: o.quote_sha256.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct FactHit {
    #[serde(skip)]
    rrf: f64,
    pub object_kind: FactObjectKind,
    pub object_id: String,
    pub epistemic_level: EpistemicLevel,
    pub evidence_status: FactEvidenceStatus,
    pub evidence: Vec<FactEvidenceRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub excerpt: String,
    pub matched_terms: Vec<String>,
    #[serde(with = "integer")]
    pub created_seq: u64,
}

#[derive(Debug, Serialize)]
pub struct FactResults {
    #[serde(flatten)]
    pub view: View,
    pub channel: &'static str,
    pub search_mode: &'static str,
    pub vector_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerank_status: Option<String>,
    pub hits: Vec<FactHit>,
    pub next_offset: Option<usize>,
}

struct Budget(usize);
impl Budget {
    fn scan(&mut self, bytes: usize) -> Result<()> {
        self.0 = self.0.checked_sub(bytes.max(1)).ok_or_else(|| {
            error(
                "QUERY_BUDGET_EXCEEDED",
                "canonical facts scan exceeded the byte budget",
            )
        })?;
        Ok(())
    }
}

pub fn search_facts(
    reader: &(impl SearchRead + ?Sized),
    index: &Path,
    query: Query<'_>,
    mode: QueryMode,
    filters: FactFilters<'_>,
) -> Result<FactResults> {
    search_facts_with_embeddings(reader, index, query, mode, filters, None)
}

pub fn search_facts_with_embeddings(
    reader: &(impl SearchRead + ?Sized),
    index: &Path,
    query: Query<'_>,
    mode: QueryMode,
    filters: FactFilters<'_>,
    client: Option<&EmbeddingClient>,
) -> Result<FactResults> {
    search_facts_with_reranker(reader, index, query, mode, filters, client, None)
}

pub fn search_facts_with_reranker(
    reader: &(impl SearchRead + ?Sized),
    index: &Path,
    query: Query<'_>,
    mode: QueryMode,
    filters: FactFilters<'_>,
    client: Option<&EmbeddingClient>,
    reranker: Option<&RerankClient>,
) -> Result<FactResults> {
    require(
        query.query.len() <= EXCERPT_LIMIT && (1..=100).contains(&query.limit),
        "query or limit out of bounds",
    )?;
    require(
        query.mode == Mode::Current,
        "facts channel only supports current mode",
    )?;
    let literal = query.exact_phrase || mode == QueryMode::Literal;
    let (terms, _) = match records::analyze(query, mode) {
        Err(e) if e.code == "NO_SEARCHABLE_TERMS" => records::analyze(query, QueryMode::Terms)?,
        result => result?,
    };
    let view = reader.watermark();
    let projection = open_projection(index, view, reader.forget_watermark()?, |seq| {
        reader.root_at(seq)
    })?;
    let vectors = vector::rank_memories(
        &projection,
        view,
        query,
        literal,
        filters,
        client,
        vector::MemoryChannel::Facts,
    );
    let request = FactRequest {
        query,
        terms: &terms,
        literal,
        filters,
    };
    rank_facts(reader, &projection, request, vectors, reranker, None)
}

pub(super) fn rank_facts(
    reader: &(impl SearchRead + ?Sized),
    projection: &Projection,
    request: FactRequest<'_>,
    vectors: vector::MemoryScores,
    reranker: Option<&RerankClient>,
    overlaps: Option<&[AssociationHit]>,
) -> Result<FactResults> {
    let view = reader.watermark();
    let FactRequest {
        query,
        literal,
        filters,
        ..
    } = request;
    let vector::MemoryScores {
        facts: vec_scores,
        records,
        status: vector_status,
        ..
    } = vectors;
    let mut hits = request.lexical_hits(reader, projection)?;
    let strict_lexical = literal || query.require_all_terms;
    let search_mode = if let Some(scores) = vec_scores {
        let key = |kind: &FactObjectKind| matches!(kind, FactObjectKind::MemoryItem);
        let mut lexical = [BTreeMap::new(), BTreeMap::new()];
        for (i, h) in hits.iter_mut().enumerate() {
            h.rrf = 1.0 / (61.0 + i as f64);
            lexical[usize::from(key(&h.object_kind))].insert(h.object_id.clone(), h.rrf);
        }
        let order = |a: &FactHit, b: &FactHit| {
            b.rrf
                .total_cmp(&a.rrf)
                .then_with(|| b.matched_terms.len().cmp(&a.matched_terms.len()))
                .then_with(|| b.created_seq.cmp(&a.created_seq))
                .then_with(|| key(&b.object_kind).cmp(&key(&a.object_kind)))
                .then_with(|| a.object_id.cmp(&b.object_id))
        };
        let channels = [(true, &scores), (false, &records)];
        let mut overlap_floor = f64::INFINITY;
        for (memory, candidates) in channels {
            let assoc_kind = if memory {
                AssociationKind::MemoryItem
            } else {
                AssociationKind::RecordOccurrence
            };
            let assoc_ids = || {
                overlaps
                    .into_iter()
                    .flatten()
                    .filter(|h| h.object_kind == assoc_kind)
                    .map(|h| h.object_id.as_str())
            };
            let ranks = candidates.ranks_for(
                lexical[usize::from(memory)]
                    .keys()
                    .map(String::as_str)
                    .chain(assoc_ids()),
            );
            for h in hits.iter_mut().filter(|h| key(&h.object_kind) == memory) {
                if let Some(rank) = ranks.get(h.object_id.as_str()) {
                    h.rrf += crate::semantic_rrf_boost(*rank);
                }
            }
            for id in assoc_ids() {
                let lex = lexical[usize::from(memory)].get(id).copied();
                let score = match lex {
                    Some(base) => {
                        base + ranks.get(id).map_or(0.0, |r| crate::semantic_rrf_boost(*r))
                    }
                    None => ranks.get(id).map_or(0.0, |r| crate::semantic_rrf(*r)),
                };
                if score > 0.0 {
                    overlap_floor = overlap_floor.min(score);
                }
            }
        }
        if !strict_lexical {
            let target = query
                .offset
                .saturating_add(query.limit)
                .max(reranker.map_or(0, RerankClient::top_n))
                .saturating_add(1);
            if filters.require_evidence {
                load_evidence(reader, &mut hits)?;
                hits.retain(|h| !h.evidence.is_empty());
            }
            hits.sort_by(order);
            let lexical_floor = hits.get(target - 1).map_or(0.0, |h| h.rrf);
            for (memory, candidates) in channels {
                let mut semantic_count = 0;
                let mut ranked = candidates.ranked().enumerate().peekable();
                while let Some((i, _)) = ranked.peek() {
                    let ceiling = crate::semantic_rrf(*i + 1);
                    if ceiling < overlap_floor
                        && (semantic_count >= target || ceiling < lexical_floor)
                    {
                        break;
                    }
                    let ranks: BTreeMap<_, _> = ranked
                        .by_ref()
                        .take(64)
                        .filter(|(_, (id, _))| {
                            !lexical[usize::from(memory)].contains_key(id.as_ref())
                        })
                        .map(|(i, (id, _))| (id.to_string(), i + 1))
                        .collect();
                    if ranks.is_empty() {
                        continue;
                    }
                    let ids = ranks.keys().cloned().collect();
                    let mut batch = if memory {
                        request.semantic_memory_hits(reader, &ids)?
                    } else {
                        request.occurrence_hits(
                            reader,
                            projection,
                            &mut Budget(query.scan_budget),
                            Some(ids),
                        )?
                    };
                    if filters.require_evidence && memory {
                        load_evidence(reader, &mut batch)?;
                        batch.retain(|h| !h.evidence.is_empty());
                    }
                    for hit in &mut batch {
                        hit.rrf = crate::semantic_rrf(ranks[&hit.object_id]);
                    }
                    semantic_count += batch.len();
                    hits.extend(batch);
                }
            }
        }
        hits.sort_by(order);
        "hybrid_rrf"
    } else {
        "lexical_only"
    };
    let mut evidence_loaded =
        search_mode == "hybrid_rrf" && !strict_lexical && filters.require_evidence;
    if reranker.is_some() && filters.require_evidence && !evidence_loaded {
        load_evidence(reader, &mut hits)?;
        hits.retain(|h| !h.evidence.is_empty());
        evidence_loaded = true;
    }
    let mut rerank_degraded = false;
    let rerank_status = if let Some(rr) = reranker {
        if hits.len() <= 1 {
            Some("skipped:insufficient_candidates".to_owned())
        } else {
            let n = hits.len().min(rr.top_n());
            let docs: Vec<String> = hits[..n]
                .iter()
                .map(|h| rerank_doc_text(h.title.as_deref(), &h.excerpt))
                .collect();
            let _disclosure_guard = reader.lock_outbound_disclosure()?;
            match rr.rerank(query.query, &docs) {
                Ok(scores) => {
                    let mut prefix: Vec<(f64, usize, FactHit)> = hits
                        .drain(..n)
                        .enumerate()
                        .map(|(i, h)| (scores[i], i, h))
                        .collect();
                    prefix.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                    let mut reordered: Vec<FactHit> =
                        prefix.into_iter().map(|(_, _, h)| h).collect();
                    reordered.append(&mut hits);
                    hits = reordered;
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
    let (hits, has_more) = if overlaps.is_some() {
        (hits, false)
    } else if evidence_loaded {
        let has_more = hits.len() > query.offset.saturating_add(query.limit);
        let page = hits
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
            .collect();
        (page, has_more)
    } else {
        page_hits(reader, hits, query, filters.require_evidence)?
    };
    Ok(FactResults {
        view: view.clone(),
        channel: "facts",
        search_mode,
        vector_status,
        rerank_status,
        next_offset: (!rerank_degraded && has_more)
            .then(|| query.offset.saturating_add(query.limit)),
        hits,
    })
}

fn page_hits(
    reader: &(impl SearchRead + ?Sized),
    hits: Vec<FactHit>,
    query: Query<'_>,
    require_evidence: bool,
) -> Result<(Vec<FactHit>, bool)> {
    if !require_evidence {
        let has_more = hits.len() > query.offset.saturating_add(query.limit);
        let mut page: Vec<_> = hits
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
            .collect();
        load_evidence(reader, &mut page)?;
        return Ok((page, has_more));
    }

    let mut hits = hits.into_iter();
    let mut page = Vec::new();
    let mut remaining_offset = query.offset;
    loop {
        let mut batch: Vec<_> = hits.by_ref().take(query.limit.max(32)).collect();
        if batch.is_empty() {
            return Ok((page, false));
        }
        load_evidence(reader, &mut batch)?;
        for hit in batch.into_iter().filter(|hit| !hit.evidence.is_empty()) {
            if remaining_offset > 0 {
                remaining_offset -= 1;
            } else if page.len() == query.limit {
                return Ok((page, true));
            } else {
                page.push(hit);
            }
        }
    }
}

pub(super) struct FactRequest<'a> {
    pub query: Query<'a>,
    pub terms: &'a [Term<'a>],
    pub literal: bool,
    pub filters: FactFilters<'a>,
}

impl FactRequest<'_> {
    fn lexical_hits(
        &self,
        reader: &(impl SearchRead + ?Sized),
        projection: &Projection,
    ) -> Result<Vec<FactHit>> {
        let view = reader.watermark();
        let mut budget = Budget(self.query.scan_budget);
        let mut memories = self.memory_hits(reader, projection, &mut budget)?;
        let mut occurrences = self.occurrence_hits(reader, projection, &mut budget, None)?;
        let legacy_order = |hit: &FactHit| {
            (
                Reverse(hit.matched_terms.len()),
                Reverse(hit.created_seq),
                matches!(hit.object_kind, FactObjectKind::RecordOccurrence),
            )
        };
        let order = |a: &FactHit, b: &FactHit| {
            legacy_order(a)
                .cmp(&legacy_order(b))
                .then_with(|| a.object_id.cmp(&b.object_id))
        };
        memories.sort_by(order);
        occurrences.sort_by(order);
        // BM25 statistics belong to the memory corpus. Keep record positions and their internal
        // ordering intact while replacing the legacy ordering within the memory slots.
        let record_positions: Vec<_> = occurrences
            .iter()
            .enumerate()
            .map(|(i, hit)| i + memories.partition_point(|m| order(m, hit).is_lt()))
            .collect();
        if let Some((conn, head)) = projection
            && head.index_schema == INDEX_SCHEMA
            && head.built_through_seq >= view.known_seq
            && memories.len() > 1
            && documents::complete(conn)?
            && documents::initialized(conn)?
        {
            let tokens = self
                .terms
                .iter()
                .flat_map(|t| &t.variants)
                .map(|v| v.to_lowercase())
                .flat_map(|v| {
                    projection::ranked_grams(&v)
                        .chain(projection::words(&v))
                        .collect::<Vec<_>>()
                })
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(" OR ");
            if !tokens.is_empty() {
                let scores = if head.built_through_seq > view.known_seq {
                    documents::historical_memory_ranks(reader, &tokens)?
                } else {
                    let mut stmt = conn
                        .prepare_cached(
                            "SELECT d.item_id,-bm25(memory_terms) FROM memory_terms
                    JOIN memory_docs d ON d.doc_id=memory_terms.rowid WHERE memory_terms MATCH ?",
                        )
                        .map_err(sql)?;
                    stmt.query_map([tokens], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
                    })
                    .map_err(sql)?
                    .collect::<rusqlite::Result<BTreeMap<_, _>>>()
                    .map_err(sql)?
                };
                let score = |h: &FactHit| scores.get(&h.object_id).copied().unwrap_or_default();
                memories.sort_by(|a, b| score(b).total_cmp(&score(a)));
            }
        }
        let count = memories.len() + occurrences.len();
        let mut records = record_positions.into_iter().zip(occurrences).peekable();
        let mut memories = memories.into_iter();
        Ok((0..count)
            .map(|i| {
                records
                    .next_if(|(at, _)| *at == i)
                    .map(|(_, h)| h)
                    .unwrap_or_else(|| memories.next().expect("memory slot"))
            })
            .collect())
    }

    fn memory_hits(
        &self,
        reader: &(impl SearchRead + ?Sized),
        projection: &Projection,
        budget: &mut Budget,
    ) -> Result<Vec<FactHit>> {
        let view = reader.watermark();
        let mut normalized_variants: Vec<_> = self
            .terms
            .iter()
            .flat_map(|term| &term.variants)
            .map(|variant| variant.to_lowercase())
            .collect();
        if self.literal {
            normalized_variants.push(self.query.query.to_owned());
        }
        let collect = |cap| {
            documents::indexed_candidates(
                projection,
                view,
                DocumentKind::Memory,
                normalized_variants.iter().map(String::as_str),
                true,
                cap,
            )
        };
        let full_index = if let Some((conn, head)) = projection {
            head.index_schema == INDEX_SCHEMA
                && head.built_through_seq >= view.known_seq
                && documents::complete(conn)?
                && documents::initialized(conn)?
        } else {
            false
        };
        // An evidence-required result is the intersection of lexical matches and positive
        // citations. When postings are broad, probe a small citation set and recheck the
        // canonical fields. Only a complete projection may bypass the fallback byte budget.
        let candidates = if self.filters.require_evidence && full_index {
            match collect(Some(512))? {
                Some(candidates) => Some(candidates),
                None => match reader.small_evidenced_memory_set(1024)? {
                    Some(ids) => Some(DocumentCandidates {
                        ids,
                        built_through_seq: view.known_seq,
                    }),
                    None => collect(None)?,
                },
            }
        } else {
            collect(None)?
        };
        let empty = BTreeSet::new();
        let indexed_ids = candidates.as_ref().map_or(&empty, |c| &c.ids);
        let after_seq = candidates.as_ref().map(|c| c.built_through_seq);
        let mut cursor = None;
        let mut hits = Vec::new();
        loop {
            let rows = reader.fact_memories(FactMemoryPage {
                page: DocumentPage {
                    after_seq,
                    after_id: cursor.as_deref(),
                    limit: documents::PAGE_SIZE,
                },
                indexed_ids,
                topic: self.filters.topic,
                scope: self.filters.scope,
                require_evidence: self.filters.require_evidence,
            })?;
            let done = rows.len() < documents::PAGE_SIZE;
            for row in rows {
                let MemorySearchDocument {
                    item,
                    matter_key,
                    conditions,
                } = row.value;
                cursor = Some(item.item_id.clone());
                if item.status != MemoryStatus::Active
                    || item.epistemic_level == EpistemicLevel::Hearsay
                    || !matches!(item.kind, MemoryKind::Fact | MemoryKind::Commitment)
                {
                    continue;
                }
                let fields = [
                    Some(item.title.as_str()),
                    item.body_text.as_deref(),
                    matter_key.as_deref(),
                    conditions.first().map(String::as_str),
                ];
                if !indexed_ids.contains(&item.item_id)
                    || after_seq.is_some_and(|built| row.created_seq > built)
                {
                    budget.scan(fields.iter().flatten().map(|field| field.len()).sum())?;
                }
                let Some((matched_terms, excerpt)) = self.match_memory(&fields) else {
                    continue;
                };
                hits.push(FactHit {
                    rrf: 0.0,
                    object_kind: FactObjectKind::MemoryItem,
                    object_id: item.item_id,
                    epistemic_level: item.epistemic_level,
                    evidence_status: FactEvidenceStatus::Attributed,
                    evidence: Vec::new(),
                    title: Some(item.title),
                    excerpt,
                    matched_terms,
                    created_seq: row.created_seq,
                });
            }
            if done {
                break;
            }
        }
        Ok(hits)
    }

    fn semantic_memory_hits(
        &self,
        reader: &(impl SearchRead + ?Sized),
        ids: &BTreeSet<String>,
    ) -> Result<Vec<FactHit>> {
        let view = reader.watermark();
        let mut cursor = None;
        let mut hits = Vec::new();
        loop {
            let rows = reader.fact_memories(FactMemoryPage {
                page: DocumentPage {
                    after_seq: Some(view.known_seq),
                    after_id: cursor.as_deref(),
                    limit: documents::PAGE_SIZE,
                },
                indexed_ids: ids,
                topic: self.filters.topic,
                scope: self.filters.scope,
                require_evidence: self.filters.require_evidence,
            })?;
            let done = rows.len() < documents::PAGE_SIZE;
            for row in rows {
                let MemorySearchDocument { item, .. } = row.value;
                cursor = Some(item.item_id.clone());
                if item.status != MemoryStatus::Active
                    || item.epistemic_level == EpistemicLevel::Hearsay
                    || !matches!(item.kind, MemoryKind::Fact | MemoryKind::Commitment)
                {
                    continue;
                }
                let raw = item
                    .body_text
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&item.title);
                let excerpt =
                    raw[..raw.floor_char_boundary(EXCERPT_LIMIT.min(raw.len()))].to_owned();
                hits.push(FactHit {
                    rrf: 0.0,
                    object_kind: FactObjectKind::MemoryItem,
                    object_id: item.item_id,
                    epistemic_level: item.epistemic_level,
                    evidence_status: FactEvidenceStatus::Attributed,
                    evidence: Vec::new(),
                    title: Some(item.title),
                    excerpt,
                    matched_terms: Vec::new(),
                    created_seq: row.created_seq,
                });
            }
            if done {
                break;
            }
        }
        Ok(hits)
    }

    fn match_memory(&self, fields: &[Option<&str>]) -> Option<(Vec<String>, String)> {
        let mut matched = vec![false; self.terms.len()];
        let mut best = None;
        for field in fields.iter().flatten() {
            let normalized = documents::normalized(field);
            let lower = field.to_lowercase();
            let mut count = 0;
            for (i, term) in self.terms.iter().enumerate() {
                let found = if self.literal {
                    field.contains(self.query.query)
                } else {
                    term.variants.iter().any(|variant| {
                        let variant = variant.to_lowercase();
                        normalized.contains(&variant) || lower.contains(&variant)
                    })
                };
                matched[i] |= found;
                count += usize::from(found);
            }
            if count > 0 && best.is_none_or(|(n, _)| count > n) {
                best = Some((count, *field));
            }
        }
        self.labels(&matched).zip(best).map(|(labels, (_, field))| {
            (
                labels,
                field[..field.floor_char_boundary(EXCERPT_LIMIT.min(field.len()))].to_owned(),
            )
        })
    }

    fn labels(&self, matched: &[bool]) -> Option<Vec<String>> {
        let labels = self
            .terms
            .iter()
            .zip(matched)
            .filter(|(_, found)| **found)
            .map(|(term, _)| term.label.to_owned())
            .collect::<Vec<_>>();
        (!labels.is_empty() && (!self.query.require_all_terms || labels.len() == self.terms.len()))
            .then_some(labels)
    }

    fn occurrence_hits(
        &self,
        reader: &(impl SearchRead + ?Sized),
        projection: &Projection,
        budget: &mut Budget,
        semantic_ids: Option<BTreeSet<String>>,
    ) -> Result<Vec<FactHit>> {
        let semantic = semantic_ids.is_some();
        let (ids, built) = match semantic_ids {
            Some(ids) => (ids, reader.watermark().known_seq),
            None => self.occurrence_candidates(projection, reader.watermark().known_seq)?,
        };
        let data = reader.scoped(ReadScope::FactOccurrences {
            ids: &ids,
            after: built,
        })?;
        let view = reader.watermark();
        let visibility = Visibility::new(&data, view.valid_at_utc_us, view.known_seq);
        let mut hits = Vec::new();
        for row in data.record_occurrences.values().filter(|r| {
            r.seq <= view.known_seq && (r.seq > built || ids.contains(&r.value.occurrence_id))
        }) {
            let occurrence = &row.value;
            if self
                .filters
                .topic
                .is_some_and(|t| !occurrence.topics.iter().any(|topic| topic == t))
            {
                continue;
            }
            if let Some(scope) = self.filters.scope
                && !reader.fact_occurrence_scope(occurrence, scope)?
            {
                continue;
            }
            let Some((revision, level)) = occurrence_grade(reader, &visibility, occurrence)? else {
                continue;
            };
            if row.seq > built {
                budget.scan(occurrence.end_byte - occurrence.start_byte)?;
            }
            let bytes = reader.blob(&revision.blob_sha256)?;
            let raw = verified_occurrence(&bytes, occurrence)?;
            let (matched, ranges) = records::matches(raw, self.terms, self.literal);
            let matched_terms = match self.labels(&matched) {
                Some(labels) => labels,
                None if semantic => Vec::new(),
                None => continue,
            };
            let range = ranges
                .first()
                .map(|r| r.range.clone())
                .unwrap_or(0..raw.len());
            let context = self.query.context_bytes.min(EXCERPT_LIMIT);
            let start = raw.ceil_char_boundary(range.start.saturating_sub(context));
            let end = raw.floor_char_boundary(
                raw.len()
                    .min(range.end.saturating_add(context))
                    .min(start.saturating_add(EXCERPT_LIMIT)),
            );
            hits.push(FactHit {
                rrf: 0.0,
                object_kind: FactObjectKind::RecordOccurrence,
                object_id: occurrence.occurrence_id.clone(),
                epistemic_level: level,
                evidence_status: FactEvidenceStatus::Evidenced,
                evidence: vec![occurrence.into()],
                title: None,
                excerpt: raw[start..end].to_owned(),
                matched_terms,
                created_seq: row.seq,
            });
        }
        Ok(hits)
    }

    fn occurrence_candidates(
        &self,
        projection: &Projection,
        k: u64,
    ) -> Result<(BTreeSet<String>, u64)> {
        let variants: BTreeSet<_> = self.terms.iter().flat_map(|term| &term.variants).collect();
        // The existing record corpus has bigrams only. Short queries need a bounded canonical scan.
        let Some((conn, head)) = projection
            .as_ref()
            .filter(|_| variants.iter().all(|v| v.chars().count() >= 2))
        else {
            return Ok((BTreeSet::new(), 0));
        };
        let mut ids = BTreeSet::new();
        let mut stmt = conn.prepare_cached("SELECT o.occurrence_id FROM unit_substrings s JOIN occurrences o ON o.doc_id=s.rowid
            WHERE unit_substrings MATCH ? AND o.is_local=0 AND o.seq<=?").map_err(sql)?;
        for variant in variants {
            let tokens = projection::grams(variant)
                .into_iter()
                .take(32)
                .collect::<Vec<_>>()
                .join(" AND ");
            for row in stmt
                .query_map(params![tokens, k], |r| r.get(0))
                .map_err(sql)?
            {
                ids.insert(row.map_err(sql)?);
            }
        }
        Ok((ids, head.built_through_seq))
    }
}

fn occurrence_grade<'a>(
    reader: &(impl SearchRead + ?Sized),
    vis: &Visibility<'a>,
    occurrence: &RecordOccurrence,
) -> Result<Option<(&'a Revision, EpistemicLevel)>> {
    let Some(revision) = visible_occurrence(reader, vis, occurrence)? else {
        return Ok(None);
    };
    // Standalone occurrences require positive authority within their own byte range.
    let grade = vis
        .anchors_in_revision(&revision.revision_id)
        .iter()
        .filter(|anchor| {
            occurrence.start_byte <= anchor.start_byte && anchor.end_byte <= occurrence.end_byte
        })
        .flat_map(|anchor| vis.anchor_events(&anchor.anchor_id))
        .filter(|(_, role)| *role != EvidenceRole::Counter)
        .map(|(event, _)| event.epistemic_level)
        .min();
    Ok(grade.map(|level| (revision, level)))
}

fn visible_occurrence<'a>(
    reader: &(impl SearchRead + ?Sized),
    vis: &Visibility<'a>,
    occurrence: &RecordOccurrence,
) -> Result<Option<&'a Revision>> {
    if occurrence
        .observed_utc_us
        .is_some_and(|at| at > reader.watermark().valid_at_utc_us)
        || reader
            .forgotten(
                Some(&occurrence.revision_id),
                Some(&occurrence.occurrence_id),
                Some(&occurrence.quote_sha256),
            )?
            .is_some()
    {
        return Ok(None);
    }
    visible_span(
        reader,
        vis,
        &occurrence.revision_id,
        occurrence.start_byte..occurrence.end_byte,
    )
}

fn visible_span<'a>(
    reader: &(impl SearchRead + ?Sized),
    vis: &Visibility<'a>,
    revision_id: &str,
    range: Range<usize>,
) -> Result<Option<&'a Revision>> {
    let Some(rev) = vis
        .ledger
        .revisions
        .get(revision_id)
        .filter(|row| row.seq <= reader.watermark().known_seq)
        .map(|row| &row.value)
    else {
        return Ok(None);
    };
    if !is_text(&rev.media_type)
        || vis.revision_retracted(revision_id)
        || reader
            .forgotten(Some(revision_id), None, Some(&rev.blob_sha256))?
            .is_some()
    {
        return Ok(None);
    }
    for anchor in vis
        .anchors_in_revision(revision_id)
        .iter()
        .filter(|a| a.start_byte < range.end && range.start < a.end_byte)
    {
        let (visible, retracted) = vis.anchor_visibility(anchor);
        if !visible
            || retracted
            || reader
                .forgotten(None, None, Some(&anchor.quote_sha256))?
                .is_some()
            || vis
                .anchor_events(&anchor.anchor_id)
                .any(|(event, _)| event.epistemic_level == EpistemicLevel::Hearsay)
        {
            return Ok(None);
        }
    }
    Ok(Some(rev))
}

pub(super) fn verified_occurrence<'a>(bytes: &'a [u8], o: &RecordOccurrence) -> Result<&'a str> {
    let raw = revision_span(bytes, o.start_byte, o.end_byte)?;
    require(
        sha256(raw.as_bytes()) == o.quote_sha256,
        "occurrence digest mismatch",
    )?;
    Ok(raw)
}

fn load_evidence(reader: &(impl SearchRead + ?Sized), hits: &mut [FactHit]) -> Result<()> {
    let ids: BTreeSet<_> = hits
        .iter()
        .filter(|hit| matches!(hit.object_kind, FactObjectKind::MemoryItem))
        .map(|hit| hit.object_id.as_str())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let citations = reader.fact_item_evidence(&ids)?;
    // The chronological order within each item also defines the output order of its citations.
    let mut inputs_by_item = BTreeMap::<_, Vec<_>>::new();
    let mut seen = BTreeSet::new();
    let mut anchors = BTreeSet::new();
    let mut occurrences = BTreeSet::new();
    for citation in &citations {
        if citation.role == ItemEvidenceRole::Counter {
            continue;
        }
        for (kind, id) in citation.inputs() {
            if seen.insert((citation.item_id.as_str(), kind, id)) {
                inputs_by_item
                    .entry(citation.item_id.as_str())
                    .or_default()
                    .push((kind, id));
                if kind == "anchor" {
                    anchors.insert(id.to_owned());
                } else {
                    occurrences.insert(id.to_owned());
                }
            }
        }
    }
    if inputs_by_item.is_empty() {
        return Ok(());
    }
    let verified = verify_evidence(reader, &anchors, &occurrences)?;
    for hit in hits
        .iter_mut()
        .filter(|hit| matches!(hit.object_kind, FactObjectKind::MemoryItem))
    {
        if let Some(inputs) = inputs_by_item.get(hit.object_id.as_str()) {
            hit.evidence.extend(
                inputs
                    .iter()
                    .filter_map(|input| verified.get(input).cloned()),
            );
            if !hit.evidence.is_empty() {
                hit.evidence_status = FactEvidenceStatus::Evidenced;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum EvidenceInput<'a> {
    Anchor(&'a Anchor),
    Occurrence(&'a RecordOccurrence),
}

fn verify_evidence<'a>(
    reader: &(impl SearchRead + ?Sized),
    anchors: &'a BTreeSet<String>,
    occurrences: &'a BTreeSet<String>,
) -> Result<BTreeMap<(&'static str, &'a str), FactEvidenceRef>> {
    let view = reader.watermark();
    let data = reader.scoped(ReadScope::FactEvidence {
        anchors,
        occurrences,
    })?;
    let vis = Visibility::new(&data, view.valid_at_utc_us, view.known_seq);
    let mut revisions = BTreeMap::<_, Vec<_>>::new();
    for id in anchors {
        if let Some(row) = data.anchors.get(id).filter(|row| row.seq <= view.known_seq) {
            let anchor = &row.value;
            if let Some(rev) = visible_span(
                reader,
                &vis,
                &anchor.revision_id,
                anchor.start_byte..anchor.end_byte,
            )? {
                revisions
                    .entry(&rev.blob_sha256)
                    .or_default()
                    .push((("anchor", id.as_str()), EvidenceInput::Anchor(anchor)));
            }
        }
    }
    for id in occurrences {
        if let Some(row) = data
            .record_occurrences
            .get(id)
            .filter(|row| row.seq <= view.known_seq)
            && let Some(rev) = visible_occurrence(reader, &vis, &row.value)?
        {
            revisions.entry(&rev.blob_sha256).or_default().push((
                ("occurrence", id.as_str()),
                EvidenceInput::Occurrence(&row.value),
            ));
        }
    }
    let mut verified = BTreeMap::new();
    // Exact bytes may be shared by multiple revisions. Verify and read each blob once per batch.
    for (digest, inputs) in revisions {
        let bytes = reader.blob(digest)?;
        for (key, input) in inputs {
            let reference = match input {
                EvidenceInput::Anchor(anchor) => {
                    verify_anchor(&bytes, anchor)?;
                    anchor.into()
                }
                EvidenceInput::Occurrence(occurrence) => {
                    verified_occurrence(&bytes, occurrence)?;
                    occurrence.into()
                }
            };
            verified.insert(key, reference);
        }
    }
    Ok(verified)
}
