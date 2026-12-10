use super::*;
use AssociationKind::*;

/// Rank values in this map belong to a single FTS corpus.
pub struct AssociationCandidates {
    pub ranked: Vec<AssociationCandidate>,
    pub through: u64,
}

pub struct AssociationCandidate {
    pub id: String,
    pub coverage: usize,
    pub score: f64,
    pub seq: u64,
}

pub use vector::MemoryScores;

pub struct AssociationQuery<'a> {
    query: Query<'a>,
    mode: QueryMode,
    terms: Vec<Term<'a>>,
    literal: bool,
    folded: Vec<Term<'a>>,
    projection: Projection,
}
impl<'a> AssociationQuery<'a> {
    pub fn new(
        reader: &impl SearchRead,
        index: &Path,
        query: Query<'a>,
        mode: QueryMode,
        require_evidence: bool,
    ) -> Result<Self> {
        require(
            !require_evidence,
            "require_evidence requires the facts channel",
        )?;
        require(
            query.mode == Mode::Current,
            "associations channel only supports current mode",
        )?;
        require(
            query.query.len() <= EXCERPT_LIMIT && (1..=100).contains(&query.limit),
            "query or limit out of bounds",
        )?;
        let terms = match records::analyze(query, mode) {
            Err(e) if e.code == "NO_SEARCHABLE_TERMS" => records::analyze(query, QueryMode::Terms)?,
            other => other?,
        }
        .0;
        let projection = open_projection(
            index,
            reader.watermark(),
            reader.forget_watermark()?,
            |seq| reader.root_at(seq),
        )?;
        let folded = terms
            .iter()
            .map(|t| Term {
                label: t.label,
                variants: t.variants.iter().map(|v| v.to_lowercase()).collect(),
            })
            .collect();
        Ok(Self {
            folded,
            query,
            mode,
            terms,
            literal: query.exact_phrase || mode == QueryMode::Literal,
            projection,
        })
    }
    pub fn strict_lexical(&self) -> bool {
        self.literal || self.query.require_all_terms
    }
    pub fn memory_vector_scores(
        &self,
        view: &View,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
    ) -> (Option<SemanticScores>, &'static str, String) {
        let scores = vector::rank_memories(
            &self.projection,
            view,
            self.query,
            self.literal,
            filters,
            client,
            vector::MemoryChannel::All,
        );
        let mode = if scores.all.is_some() {
            "hybrid_rrf"
        } else {
            "lexical_only"
        };
        (scores.all, mode, scores.status)
    }

    /// Both channels see the same pinned projection, including its vector profile and ordering.
    pub fn fusion_vectors(
        &self,
        reader: &impl SearchRead,
        filters: FactFilters<'_>,
        client: Option<&EmbeddingClient>,
    ) -> Result<MemoryScores> {
        require(
            !filters.require_evidence,
            "require_evidence requires the facts channel",
        )?;
        Ok(vector::rank_memories(
            &self.projection,
            reader.watermark(),
            self.query,
            self.literal,
            filters,
            client,
            vector::MemoryChannel::Both,
        ))
    }

    /// Supply enough fact ranks for an exact fused page, including every association overlap.
    pub fn fusion_facts(
        &self,
        reader: &impl SearchRead,
        filters: FactFilters<'_>,
        vectors: MemoryScores,
        associations: &[AssociationHit],
        window: usize,
    ) -> Result<Vec<FactHit>> {
        require(
            !filters.require_evidence,
            "require_evidence requires the facts channel",
        )?;
        let request = facts::FactRequest {
            query: Query {
                offset: 0,
                limit: window,
                ..self.query
            },
            terms: &self.terms,
            literal: self.literal,
            filters,
        };
        facts::rank_facts(
            reader,
            &self.projection,
            request,
            vectors,
            None,
            Some(associations),
        )
        .map(|r| r.hits)
    }
    fn terms_for(&self, kind: AssociationKind) -> &[Term<'_>] {
        if kind == RecordOccurrence {
            &self.terms
        } else {
            &self.folded
        }
    }
    fn ranked_tokens(&self, kind: AssociationKind) -> String {
        self.terms_for(kind)
            .iter()
            .flat_map(|term| &term.variants)
            .flat_map(|v| projection::ranked_grams(v).chain(projection::words(v)))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(" OR ")
    }
    /// A missing or lagging projection has no BM25 statistics for the merged matches.
    /// Rank that corpus in one transient FTS table so indexed and tail rows share statistics.
    pub fn merged_ranker(&self, kind: AssociationKind) -> Result<MergedAssociationRanker> {
        let conn = Connection::open_in_memory().map_err(sql)?;
        conn.execute_batch(
            "CREATE VIRTUAL TABLE corpus USING fts5(terms,content='',tokenize='ascii'); BEGIN",
        )
        .map_err(sql)?;
        Ok(MergedAssociationRanker {
            conn,
            query: self.ranked_tokens(kind),
        })
    }
    /// Positive BM25 matches precede substring-only matches. If every accepted memory
    /// has the same term coverage, a verified prefix can settle the top ranks exactly.
    pub fn memory_prefix(&self, view: &View, limit: usize) -> Result<Vec<(String, f64)>> {
        let Some((conn, head)) = &self.projection else {
            return Ok(Vec::new());
        };
        if (self.terms.len() != 1 && !self.query.require_all_terms)
            || head.built_through_seq != view.known_seq
            || head.index_schema != INDEX_SCHEMA
            || !documents::complete(conn)?
            || !documents::initialized(conn)?
        {
            return Ok(Vec::new());
        }
        let tokens = self.ranked_tokens(MemoryItem);
        if tokens.is_empty() {
            return Ok(Vec::new());
        }
        conn.prepare_cached("SELECT d.item_id,-bm25(memory_terms) FROM memory_terms JOIN memory_docs d ON d.doc_id=memory_terms.rowid WHERE memory_terms MATCH ? AND d.created_seq<=? ORDER BY bm25(memory_terms),d.created_seq DESC,d.item_id LIMIT ?").map_err(sql)?.query_map(params![tokens,view.known_seq,limit],|r|Ok((r.get(0)?,r.get(1)?))).map_err(sql)?.collect::<rusqlite::Result<_>>().map_err(sql)
    }
    pub fn candidates(
        &self,
        reader: &impl SearchRead,
        kind: AssociationKind,
    ) -> Result<Option<AssociationCandidates>> {
        let view = reader.watermark();
        let Some((conn, head)) = &self.projection else {
            return Ok(None);
        };
        let (docs, key, terms, sub, condition) = match kind {
            MemoryItem => (
                "memory_docs",
                "item_id",
                "memory_terms",
                "memory_substrings",
                "d.created_seq<=?2",
            ),
            Observation => (
                "observation_docs",
                "observation_id",
                "observation_terms",
                "observation_substrings",
                "d.created_seq<=?2",
            ),
            RecordOccurrence => (
                "occurrences",
                "occurrence_id",
                "unit_terms",
                "unit_substrings",
                "d.seq<=?2 AND d.is_local=0",
            ),
        };
        if kind != RecordOccurrence
            && (head.index_schema != INDEX_SCHEMA
                || !documents::complete(conn)?
                || !documents::initialized(conn)?)
        {
            return Ok(None);
        }
        let seq = if kind == RecordOccurrence {
            "d.seq"
        } else {
            "d.created_seq"
        };
        let mut postings=conn.prepare_cached(&format!("SELECT d.{key},{seq},d.doc_id FROM {sub} JOIN {docs} d ON d.doc_id={sub}.rowid WHERE {sub} MATCH ?1 AND {condition}")).map_err(sql)?;
        let mut candidates = BTreeMap::new();
        let mut unindexed_terms = 0usize;
        let terms_slice = self.terms_for(kind);
        let natural_record = kind == RecordOccurrence && self.mode == QueryMode::Natural;
        let mut indexed_terms = 0usize;
        for term in terms_slice {
            let mut clauses = BTreeSet::new();
            let mut has_short_record_variant = false;
            for v in &term.variants {
                let mut tokens: Vec<_> = projection::grams(v).into_iter().take(32).collect();
                if tokens.is_empty() {
                    if kind == RecordOccurrence {
                        has_short_record_variant = true;
                        continue;
                    }
                    tokens.extend(v.chars().map(|c| format!("u{:x}", c as u32)));
                }
                if !tokens.is_empty() {
                    clauses.insert(format!("({})", tokens.join(" AND ")));
                }
            }
            if has_short_record_variant {
                if !natural_record {
                    return Ok(None);
                }
                unindexed_terms += 1;
                continue;
            }
            if clauses.is_empty() {
                continue;
            }
            indexed_terms += 1;
            let expr = clauses.into_iter().collect::<Vec<_>>().join(" OR ");
            for row in postings
                .query_map(params![expr, view.known_seq], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, u64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })
                .map_err(sql)?
            {
                let (id, seq, doc) = row.map_err(sql)?;
                let entry = candidates.entry(id).or_insert((seq, doc, 0));
                entry.2 += 1;
            }
        }
        if kind == RecordOccurrence && indexed_terms == 0 && unindexed_terms > 0 {
            return Ok(None);
        }
        let tokens = self.ranked_tokens(kind);
        let mut scores = BTreeMap::new();
        let mut historical = None;
        if kind == MemoryItem
            && head.built_through_seq > view.known_seq
            && !candidates.is_empty()
            && !tokens.is_empty()
        {
            historical = Some(documents::historical_memory_ranks(reader, &tokens)?);
        } else if !candidates.is_empty() && !tokens.is_empty() {
            let mut stmt = conn
                .prepare_cached(&format!(
                    "SELECT rowid,-bm25({terms}) FROM {terms} WHERE {terms} MATCH ?"
                ))
                .map_err(sql)?;
            for row in stmt
                .query_map([tokens], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?)))
                .map_err(sql)?
            {
                let (doc, score) = row.map_err(sql)?;
                scores.insert(doc, score);
            }
        }
        let mut ranked: Vec<_> = candidates
            .into_iter()
            .map(|(id, (seq, doc, n))| (id, seq, doc, n + unindexed_terms))
            .filter(|(_, _, _, n)| !self.query.require_all_terms || *n == self.terms.len())
            .map(|(id, seq, doc, coverage)| AssociationCandidate {
                score: historical
                    .as_ref()
                    .map_or_else(|| scores.get(&doc), |s| s.get(&id))
                    .copied()
                    .unwrap_or_default(),
                id,
                seq,
                coverage,
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.coverage
                .cmp(&a.coverage)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| b.seq.cmp(&a.seq))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(Some(AssociationCandidates {
            ranked,
            through: head.built_through_seq,
        }))
    }
    /// Fields are matched independently, including individual counterexamples.
    pub fn lexical_match(
        &self,
        kind: AssociationKind,
        fields: &[&str],
        counter_start: usize,
    ) -> Option<(Vec<String>, String, bool)> {
        let mut groups = vec![false; self.terms.len()];
        let mut best = None;
        let mut counter = false;
        for (i, field) in fields.iter().enumerate() {
            let (matched, first) = if kind == RecordOccurrence || self.literal || field.is_ascii() {
                let (matched, ranges) = records::matches(field, self.terms_for(kind), self.literal);
                (matched, ranges.into_iter().next().map(|m| m.range))
            } else {
                folded_matches(field, &self.folded)
            };
            let count = matched.iter().filter(|x| **x).count();
            if let Some(range) = first {
                counter |= i >= counter_start;
                if best.as_ref().is_none_or(|(n, _)| *n < count) {
                    let context = self.query.context_bytes.min(EXCERPT_LIMIT);
                    let start = field.ceil_char_boundary(
                        range
                            .start
                            .saturating_sub(context)
                            .max(range.end.saturating_sub(EXCERPT_LIMIT).min(range.start)),
                    );
                    let end = field.floor_char_boundary(
                        field
                            .len()
                            .min(range.end.saturating_add(context))
                            .min(start + EXCERPT_LIMIT),
                    );
                    best = Some((count, field[start..end].to_owned()));
                }
            }
            for (a, b) in groups.iter_mut().zip(matched) {
                *a |= b;
            }
        }
        if self.query.require_all_terms && groups.contains(&false) {
            return None;
        }
        best.map(|(_, excerpt)| {
            (
                self.terms
                    .iter()
                    .zip(groups)
                    .filter(|(_, m)| *m)
                    .map(|(t, _)| t.label.to_owned())
                    .collect(),
                excerpt,
                counter,
            )
        })
    }
}

// Lowercasing can expand a character. Keep the excerpt in original UTF-8 coordinates.
fn folded_matches(raw: &str, terms: &[Term<'_>]) -> (Vec<bool>, Option<Range<usize>>) {
    let normalized = Normalized::new(raw);
    let mut matched = vec![false; terms.len()];
    let mut first = None;
    for (text, strip) in std::iter::once((normalized.text.as_str(), true))
        .chain((!normalized.removed.is_empty()).then_some((raw, false)))
    {
        let lower = text.to_lowercase();
        for (i, t) in terms.iter().enumerate() {
            for variant in &t.variants {
                if let Some(at) = lower.find(variant) {
                    matched[i] = true;
                    if first.is_none() {
                        let range = original_case_range(text, at..at + variant.len());
                        first = Some(if strip {
                            normalized.raw_range(range.start, range.end)
                        } else {
                            range
                        });
                    }
                    break;
                }
            }
        }
    }
    (matched, first)
}

fn original_case_range(text: &str, folded: Range<usize>) -> Range<usize> {
    let mut offset = 0;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        let next = offset + c.to_lowercase().map(char::len_utf8).sum::<usize>();
        if offset <= folded.start && folded.start < next {
            start = i
        }
        if next >= folded.end {
            return start..i + c.len_utf8();
        }
        offset = next;
    }
    start..text.len()
}

pub struct MergedAssociationRanker {
    conn: Connection,
    query: String,
}
impl MergedAssociationRanker {
    pub fn insert(&self, ordinal: usize, fields: &[&str], kind: AssociationKind) -> Result<()> {
        let mut tokens = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            if kind == AssociationKind::Observation && i > 2 {
                tokens.push("boundary".into());
            }
            let normalized = if kind == AssociationKind::RecordOccurrence {
                Normalized::new(field).text
            } else {
                documents::normalized(field)
            };
            tokens.extend(
                projection::ranked_grams(&normalized).chain(projection::words(&normalized)),
            );
        }
        self.conn
            .prepare_cached("INSERT INTO corpus(rowid,terms) VALUES(?,?)")
            .map_err(sql)?
            .execute(params![ordinal, tokens.join(" ")])
            .map_err(sql)?;
        Ok(())
    }
    pub fn apply(self, hits: &mut [(f64, AssociationHit)]) -> Result<()> {
        if self.query.is_empty() {
            return Ok(());
        }
        let mut stmt = self
            .conn
            .prepare("SELECT rowid,-bm25(corpus) FROM corpus WHERE corpus MATCH ?")
            .map_err(sql)?;
        for row in stmt
            .query_map([self.query], |r| Ok((r.get::<_, usize>(0)?, r.get(1)?)))
            .map_err(sql)?
        {
            let (i, score) = row.map_err(sql)?;
            hits[i].0 = score;
        }
        Ok(())
    }
}

pub type AssociationOccurrence = (boatmem_protocol::RecordOccurrence, u64, String);
pub fn association_occurrences(
    reader: &impl SearchRead,
    ids: &BTreeSet<String>,
) -> Result<BTreeMap<String, AssociationOccurrence>> {
    let data = reader.scoped(ReadScope::FactEvidence {
        anchors: &BTreeSet::new(),
        occurrences: ids,
    })?;
    let view = reader.watermark();
    let vis = Visibility::new(&data, view.valid_at_utc_us, view.known_seq);
    let mut grouped = BTreeMap::<_, Vec<_>>::new();
    for row in ids
        .iter()
        .filter_map(|id| data.record_occurrences.get(id))
        .filter(|row| row.seq <= view.known_seq)
    {
        grouped.entry(&row.value.revision_id).or_default().push(row);
    }
    let mut by_blob = BTreeMap::<_, Vec<_>>::new();
    for (revision, rows) in grouped {
        let Some(rev) = data
            .revisions
            .get(revision)
            .filter(|row| row.seq <= view.known_seq)
        else {
            continue;
        };
        let digest = &rev.value.blob_sha256;
        if !is_text(&rev.value.media_type)
            || vis.revision_retracted(revision)
            || reader
                .forgotten(Some(revision), None, Some(digest))?
                .is_some()
        {
            continue;
        }
        let spans = scoped_spans(&vis, &rev.value);
        let mut erased = Vec::new();
        for a in vis.anchors_in_revision(revision) {
            if reader
                .forgotten(None, None, Some(&a.quote_sha256))?
                .is_some()
            {
                erased.push(a.start_byte..a.end_byte);
            }
        }
        for row in rows {
            let o = &row.value;
            if o.observed_utc_us.is_some_and(|d| d > view.valid_at_utc_us)
                || records::visibility(o, false, &spans).0
                || erased
                    .iter()
                    .any(|r| r.start < o.end_byte && o.start_byte < r.end)
                || reader
                    .forgotten(None, Some(&o.occurrence_id), Some(&o.quote_sha256))?
                    .is_some()
            {
                continue;
            }
            by_blob.entry(digest).or_default().push(row);
        }
    }
    let mut result = BTreeMap::new();
    for (digest, rows) in by_blob {
        let bytes = reader.blob(digest)?;
        for row in rows {
            let o = &row.value;
            let text = facts::verified_occurrence(&bytes, o)?;
            result.insert(o.occurrence_id.clone(), (o.clone(), row.seq, text.into()));
        }
    }
    Ok(result)
}

/// Read and verify a single occurrence under the same visibility rules as a seed batch.
pub fn association_occurrence(
    reader: &impl SearchRead,
    id: &str,
) -> Result<Option<AssociationOccurrence>> {
    Ok(association_occurrences(reader, &BTreeSet::from([id.to_owned()]))?.remove(id))
}
