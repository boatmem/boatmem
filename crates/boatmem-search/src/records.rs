use super::*;
use std::cmp::Reverse;

#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueryMode {
    #[default]
    Natural,
    Terms,
    Literal,
}
#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    #[default]
    Record,
    Revision,
}
#[derive(Debug, Serialize)]
pub struct RecordHit {
    #[serde(flatten)]
    pub hit: Hit,
    pub record_id: String,
    pub topics: Vec<String>,
    pub occurrence_count: usize,
    pub winning_occurrence_id: String,
    pub unit_start_byte: usize,
    pub unit_end_byte: usize,
    pub unit_quote_sha256: String,
    pub source_kind: String,
    pub speaker: Option<String>,
    pub stance: Option<String>,
    #[serde(with = "integer::optional")]
    pub observed_utc_us: Option<i64>,
    pub support_status: &'static str,
}
#[derive(Debug, Serialize)]
pub struct RecordResults {
    #[serde(flatten)]
    pub view: View,
    pub hits: Vec<RecordHit>,
    pub next_offset: Option<usize>,
    pub search_mode: &'static str,
    pub vector_status: String,
    pub expects_quantity: bool,
}

fn ideograph(c: char) -> bool {
    matches!(c,'\u{3400}'..='\u{9fff}'|'\u{f900}'..='\u{faff}'|'\u{20000}'..='\u{323af}')
}
fn natural_labels<'a>(mut text: &'a str, aliases: Option<&Aliases>) -> Vec<&'a str> {
    let mut protected: Vec<_> = aliases
        .into_iter()
        .flatten()
        .flat_map(|(name, values)| std::iter::once(name).chain(values))
        .map(String::as_str)
        .filter(|s| s.chars().next().is_some_and(ideograph))
        .collect();
    protected.sort_by_key(|s| Reverse(s.len()));
    const FRAMES: &[&str] = &[
        "是怎么说的",
        "怎么说的",
        "具体说了",
        "具体说",
        "说什么",
        "请问",
        "帮我",
        "查一下",
        "看一下",
        "只看",
        "关于",
        "针对",
        "当时",
        "一下",
        "是多少",
        "多少钱",
        "多少",
        "是什么",
        "有哪些",
        "有什么",
        "为什么",
        "怎么",
        "什么",
        "哪些",
        "哪个",
        "哪里",
        "讨论",
        "谈到",
        "提到",
        "说到",
        "讲到",
        "问到",
        "几",
        "的",
        "了",
        "吗",
        "呢",
        "啊",
        "吧",
    ];
    const ENGLISH_FRAMES: &[&str] = &[
        "i",
        "me",
        "my",
        "mine",
        "myself",
        "we",
        "us",
        "our",
        "ours",
        "ourselves",
        "you",
        "your",
        "yours",
        "yourself",
        "yourselves",
        "he",
        "him",
        "his",
        "himself",
        "she",
        "her",
        "hers",
        "herself",
        "it",
        "its",
        "itself",
        "they",
        "them",
        "their",
        "theirs",
        "themselves",
        "a",
        "an",
        "the",
        "to",
        "of",
        "in",
        "on",
        "at",
        "for",
        "with",
        "by",
        "from",
        "about",
        "as",
        "into",
        "is",
        "am",
        "are",
        "was",
        "were",
        "be",
        "been",
        "being",
        "do",
        "does",
        "did",
        "have",
        "has",
        "had",
        "can",
        "could",
        "would",
        "should",
        "will",
        "shall",
        "may",
        "might",
        "that",
        "this",
        "these",
        "those",
        "and",
        "or",
        "but",
        "if",
        "when",
        "where",
        "which",
        "who",
        "whom",
        "whose",
        "why",
        "what",
        "how",
        "many",
        "much",
        "please",
        "tell",
        "told",
        "ask",
        "asked",
        "say",
        "said",
        "talk",
        "talked",
        "mention",
        "mentioned",
    ];
    const NEGATIONS: &[&str] = &["没有", "暂停", "取消", "撤回", "未", "不"];
    let mut labels = Vec::new();
    while let Some(first) = text.chars().next() {
        if let Some(close) = match first {
            '"' => Some('"'),
            '“' => Some('”'),
            _ => None,
        } {
            text = &text[first.len_utf8()..];
            let end = text.find(close).unwrap_or(text.len());
            if end > 0 {
                labels.push(&text[..end]);
            }
            text = &text[(end + close.len_utf8()).min(text.len())..];
            continue;
        }
        if let Some(word) = protected.iter().find(|w| text.starts_with(**w)) {
            labels.push(&text[..word.len()]);
            text = &text[word.len()..];
            continue;
        }
        if let Some(frame) = FRAMES.iter().find(|f| text.starts_with(**f)) {
            text = &text[frame.len()..];
            continue;
        }
        if let Some(word) = NEGATIONS.iter().find(|f| text.starts_with(**f)) {
            labels.push(&text[..word.len()]);
            text = &text[word.len()..];
            continue;
        }
        if ideograph(first) {
            let end = text
                .char_indices()
                .skip(1)
                .find(|(i, c)| {
                    !ideograph(*c)
                        || FRAMES
                            .iter()
                            .chain(NEGATIONS)
                            .chain(&protected)
                            .any(|w| text[*i..].starts_with(w))
                })
                .map_or(text.len(), |(i, _)| i);
            let mut clause = &text[..end];
            const LEADING_PARTICLES: &[char] =
                &['在', '对', '从', '把', '被', '向', '与', '和', '或', '是'];
            const TRAILING_PARTICLES: &[char] = &['时', '中', '里', '上', '下', '说'];
            loop {
                let mut trimmed = false;
                if clause.chars().count() >= 3
                    && let Some(first_ch) = clause.chars().next()
                    && LEADING_PARTICLES.contains(&first_ch)
                {
                    clause = &clause[first_ch.len_utf8()..];
                    trimmed = true;
                }
                if clause.chars().count() >= 3
                    && let Some(last_ch) = clause.chars().next_back()
                    && TRAILING_PARTICLES.contains(&last_ch)
                {
                    clause = &clause[..clause.len() - last_ch.len_utf8()];
                    trimmed = true;
                }
                if !trimmed {
                    break;
                }
            }
            let mut indices = clause.char_indices().map(|(i, _)| i).collect::<Vec<_>>();
            indices.push(clause.len());
            if indices.len() > 5 {
                for w in indices.windows(3) {
                    labels.push(&clause[w[0]..w[2]]);
                }
            } else if !clause.is_empty() {
                labels.push(clause);
            }
            text = &text[end..];
            continue;
        }
        if first.is_alphanumeric()
            || (matches!(first, '-' | '+')
                && text.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
        {
            let end = text
                .char_indices()
                .skip(1)
                .find(|(i, c)| {
                    ideograph(*c)
                        || !(c.is_alphanumeric()
                            || matches!(c, '%' | '_' | '-' | '/')
                            || (matches!(c, '\'' | '’')
                                && text[..*i].ends_with(['n', 'N'])
                                && text[i + c.len_utf8()..].starts_with(['t', 'T']))
                            || (*c == '.'
                                && text
                                    .as_bytes()
                                    .get(i + 1)
                                    .is_some_and(u8::is_ascii_alphanumeric))
                            || (*c == ','
                                && text.as_bytes().get(i + 1).is_some_and(u8::is_ascii_digit)))
                })
                .map_or(text.len(), |(i, _)| i);
            let word = &text[..end];
            if !ENGLISH_FRAMES.iter().any(|w| word.eq_ignore_ascii_case(w))
                || aliases.into_iter().flatten().any(|(name, values)| {
                    name.eq_ignore_ascii_case(word)
                        || values.iter().any(|v| v.eq_ignore_ascii_case(word))
                })
            {
                labels.push(word);
            }
            text = &text[end..];
            continue;
        }
        text = &text[first.len_utf8()..];
    }
    labels
}

/// Extract normalized, deduplicated natural-language query terms (ASCII words without
/// framing stopwords + CJK bigrams/phrases) for reuse across search, cortex routing,
/// and episode highlight scoring.
pub fn natural_query_terms(query: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for label in natural_labels(query, None) {
        let lower = label.to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        if seen.insert(lower.clone()) {
            out.push(lower);
            if out.len() >= 32 {
                break;
            }
        }
    }
    out
}

pub(super) fn analyze(query: Query<'_>, mode: QueryMode) -> Result<(Vec<Term<'_>>, bool)> {
    if query.exact_phrase || mode != QueryMode::Natural {
        let mut terms = query_terms(Query {
            exact_phrase: query.exact_phrase || mode == QueryMode::Literal,
            ..query
        })?;
        for term in &mut terms {
            term.variants.insert(term.label.to_ascii_lowercase());
        }
        return Ok((terms, false));
    }
    let labels = natural_labels(query.query, query.aliases);
    if labels.is_empty() {
        return Err(error(
            "NO_SEARCHABLE_TERMS",
            "query contains only question framing",
        ));
    }
    let mut terms = Vec::<Term>::new();
    for label in labels {
        let mut variants =
            BTreeSet::from([Normalized::new(label).text, label.to_ascii_lowercase()]);
        for (name, aliases) in query.aliases.into_iter().flatten() {
            if name.eq_ignore_ascii_case(label)
                || aliases.iter().any(|a| a.eq_ignore_ascii_case(label))
            {
                require(
                    !name.trim().is_empty() && name.len() <= EXCERPT_LIMIT,
                    "invalid alias label",
                )?;
                variants.insert(Normalized::new(name).text);
                for a in aliases {
                    require(
                        !a.trim().is_empty() && a.len() <= EXCERPT_LIMIT,
                        "invalid alias",
                    )?;
                    variants.insert(Normalized::new(a).text);
                    variants.insert(a.to_ascii_lowercase());
                }
            }
        }
        if let Some(term) = terms
            .iter_mut()
            .find(|t| !t.variants.is_disjoint(&variants))
        {
            term.variants.extend(variants);
        } else {
            terms.push(Term { label, variants });
        }
    }
    Ok((
        terms,
        ["多少", "几", "单价", "起订量", "金额", "数量", "百分比"]
            .iter()
            .any(|w| query.query.contains(w))
            || ["how many", "how much", "quantity", "unit price"]
                .iter()
                .any(|w| query.query.to_ascii_lowercase().contains(w)),
    ))
}
fn contains_quantity(text: &str) -> bool {
    let numeric = text
        .split(|c: char| {
            !c.is_ascii_alphanumeric() && !matches!(c, '-' | '+' | '%' | '_' | '.' | ',')
        })
        .any(|word| {
            let word = word.trim_start_matches(['-', '+']);
            let n = word
                .find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ','))
                .unwrap_or(word.len());
            word[..n].bytes().any(|b| b.is_ascii_digit())
                && matches!(
                    word[n..].to_ascii_lowercase().as_str(),
                    "" | "%"
                        | "kg"
                        | "g"
                        | "mg"
                        | "mm"
                        | "cm"
                        | "m"
                        | "km"
                        | "ml"
                        | "l"
                        | "ms"
                        | "s"
                        | "pcs"
                )
        });
    numeric
        || text.char_indices().any(|(i, c)| {
            "零〇一二两三四五六七八九十百千万亿".contains(c)
                && text[i + c.len_utf8()..].starts_with([
                    '件', '个', '元', '吨', '次', '箱', '套', '台', '成', '米', '克', '份',
                ])
        })
}
struct Winner {
    semantic_score: f64,
    hit: RecordHit,
    count: usize,
    matched_terms: Vec<bool>,
    idf_score: f64,
    width: usize,
}
struct Membership {
    topics: BTreeSet<String>,
    count: usize,
}
pub(super) fn visibility(
    occur: &RecordOccurrence,
    rev_hidden: bool,
    spans: &[ScopedSpan],
) -> (bool, bool) {
    let mut hidden = rev_hidden;
    let mut revoked = rev_hidden;
    for span in spans
        .iter()
        .filter(|s| s.range.start < occur.end_byte && occur.start_byte < s.range.end)
    {
        hidden |= !span.visible || span.retracted;
        revoked |= span.retracted;
    }
    (hidden, revoked)
}
pub(super) fn matches(raw: &str, terms: &[Term], literal: bool) -> (Vec<bool>, Vec<Match>) {
    if literal {
        let phrase = terms[0].label;
        let found = raw.find(phrase).map(|start| Match {
            range: start..start + phrase.len(),
            group: 0,
            visible_range: 0,
        });
        return (vec![found.is_some()], found.into_iter().collect());
    }
    let folded = Normalized::new(raw);
    let original = (!folded.removed.is_empty()).then(|| Normalized {
        text: raw.to_ascii_lowercase(),
        removed: vec![],
    });
    let mut matched = vec![false; terms.len()];
    let mut found = Vec::new();
    for norm in std::iter::once(&folded).chain(original.as_ref()) {
        for (group, term) in terms.iter().enumerate() {
            for variant in &term.variants {
                let mut offset = 0;
                while let Some(at) = norm.text[offset..].find(variant) {
                    let start = offset + at;
                    found.push(Match {
                        range: norm.raw_range(start, start + variant.len()),
                        group,
                        visible_range: 0,
                    });
                    matched[group] = true;
                    if terms.len() == 1 {
                        break;
                    }
                    offset = start + variant.chars().next().expect("nonempty term").len_utf8();
                }
            }
        }
    }
    (matched, found)
}

pub fn search_records(
    reader: &(impl SearchRead + ?Sized),
    index: &Path,
    query: Query<'_>,
    mode: QueryMode,
    topic: Option<&str>,
    root_at: impl FnOnce(u64) -> Result<String>,
    client: Option<&EmbeddingClient>,
) -> Result<RecordResults> {
    require(
        query.query.len() <= EXCERPT_LIMIT && (1..=100).contains(&query.limit),
        "query or limit out of bounds",
    )?;
    let (terms, quantity) = analyze(query, mode)?;
    let projection = open_projection(
        index,
        reader.watermark(),
        reader.forget_watermark()?,
        root_at,
    )?;
    let request = RecordRequest {
        terms,
        quantity,
        query,
        mode,
        topic,
        scan_without_index: projection.is_none() && reader.forget_watermark()? > 0,
    };
    let route = query.route.unwrap_or_default();
    if client.is_none() || route == Route::Lexical {
        return request.rank(reader, &projection, None, "disabled".into(), "lexical_only");
    }
    let client = client.expect("embedding route has a client");
    if route == Route::Auto {
        let mut lexical = request.rank(
            reader,
            &projection,
            None,
            "skipped:lexical_direct".into(),
            "lexical_direct",
        )?;
        let strong = lexical
            .hits
            .first()
            .is_some_and(|h| h.support_status == "supported" && h.hit.coverage_ratio >= 0.75);
        if strong
            && (query.exact_phrase
                || mode == QueryMode::Literal
                || identifier_query(query.query)
                || lexical.hits.len() >= query.limit.min(3))
        {
            return Ok(lexical);
        }
        if projection.is_none() {
            lexical.vector_status = "degraded:vector_missing".into();
            for hit in &mut lexical.hits {
                hit.hit.score_breakdown.route_taken = Some("lexical_only".into());
            }
            return Ok(lexical);
        }
    }
    let (vectors, status) = match &projection {
        Some((conn, h)) => match vector::scores(
            conn,
            h,
            client,
            query.query,
            topic,
            reader.watermark().known_seq,
        ) {
            Ok(v) => (Some(v), "ready".into()),
            Err(e) => (None, format!("degraded:{}", e.code.to_ascii_lowercase())),
        },
        None => (None, "degraded:vector_missing".into()),
    };
    let taken = match (vectors.is_some(), route) {
        (true, Route::Hybrid) => "hybrid_forced",
        (true, _) => "hybrid_adaptive",
        _ => "lexical_only",
    };
    match request.rank(reader, &projection, vectors.as_ref(), status, taken) {
        Err(e) if e.code == "VECTOR_CHUNK" => request.rank(
            reader,
            &projection,
            None,
            "degraded:vector_chunk".into(),
            "lexical_only",
        ),
        result => result,
    }
}
/// Search the ledger through the same evidence checks and byte budget as indexed record search.
pub fn scan_records(
    reader: &(impl SearchRead + ?Sized),
    query: Query<'_>,
    mode: QueryMode,
) -> Result<RecordResults> {
    require(
        query.query.len() <= EXCERPT_LIMIT && (1..=100).contains(&query.limit),
        "query or limit out of bounds",
    )?;
    let (terms, quantity) = analyze(query, mode)?;
    RecordRequest {
        terms,
        quantity,
        query,
        mode,
        topic: None,
        scan_without_index: true,
    }
    .rank(reader, &None, None, "disabled".into(), "canonical_scan")
}

struct RecordRequest<'a> {
    terms: Vec<Term<'a>>,
    quantity: bool,
    query: Query<'a>,
    mode: QueryMode,
    topic: Option<&'a str>,
    scan_without_index: bool,
}
impl RecordRequest<'_> {
    fn rank(
        &self,
        reader: &(impl SearchRead + ?Sized),
        projection: &Projection,
        vectors: Option<&BTreeMap<i64, vector::ChunkScore>>,
        status: String,
        route: &str,
    ) -> Result<RecordResults> {
        let Self {
            terms,
            quantity,
            query,
            mode,
            topic,
            scan_without_index,
        } = self;
        let quantity = *quantity;
        let variants = terms
            .iter()
            .flat_map(|term| &term.variants)
            .collect::<BTreeSet<_>>();
        let has_indexed = variants.iter().any(|s| s.chars().count() >= 2);
        let scan = if *scan_without_index {
            true
        } else if *mode == QueryMode::Natural {
            !has_indexed
        } else {
            variants.iter().any(|s| s.chars().count() == 1)
        };
        if projection.is_none() && !scan {
            return Err(error("INDEX_MISSING", "rebuild the search projection"));
        }
        let view = reader.watermark();

        let built = projection.as_ref().map_or(0, |(_, h)| h.built_through_seq);
        let mut candidates = BTreeMap::<String, BTreeMap<String, i64>>::new();
        let mut changed = BTreeSet::<String>::new();
        let mut record_ids = BTreeSet::new();
        let mut bm25 = BTreeMap::new();
        if let Some((conn, _)) = projection {
            bm25 = projection::candidate_scores(conn, &variants)?;
            let mut docs: BTreeSet<_> = bm25.keys().copied().collect();
            if let Some(v) = vectors {
                docs.extend(v.keys());
            }
            let mut stmt = conn
                .prepare("SELECT revision_id,occurrence_id,record_id FROM occurrences JOIN units USING(doc_id) WHERE doc_id=?")
                .map_err(sql)?;
            for doc in docs {
                for row in stmt
                    .query_map([doc], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(sql)?
                {
                    let (rev, id, record) = row.map_err(sql)?;
                    record_ids.insert(record);
                    candidates.entry(rev).or_default().insert(id, doc);
                }
            }
            if view.known_seq < built {
                let mut stmt = conn
                    .prepare("SELECT DISTINCT revision_id FROM occurrences WHERE seq>?")
                    .map_err(sql)?;
                for id in stmt
                    .query_map([view.known_seq], |r| r.get(0))
                    .map_err(sql)?
                {
                    changed.insert(id.map_err(sql)?);
                }
            }
        }
        let revisions = candidates.keys().chain(&changed).cloned().collect();
        let meta = reader.scoped(ReadScope::Search {
            revisions: &revisions,
            after: built,
            scan,
            record_ids: &record_ids,
            rescan: &changed,
        })?;
        let ledger = &*meta;
        let vis = Visibility::new(ledger, view.valid_at_utc_us, view.known_seq);
        let mut memberships = BTreeMap::<String, Membership>::new();
        let mut winners = BTreeMap::<String, Winner>::new();
        let mut cosines = BTreeMap::<String, f64>::new();
        let mut scanned = 0usize;
        let mut by_rev = BTreeMap::<&str, Vec<_>>::new();
        for row in ledger
            .record_occurrences
            .values()
            .filter(|r| r.seq <= view.known_seq)
        {
            by_rev.entry(&row.value.revision_id).or_default().push(row);
        }
        for rev in ledger
            .revisions
            .values()
            .filter(|r| r.seq <= view.known_seq && is_text(&r.value.media_type))
        {
            let id = &rev.value.revision_id;
            if reader
                .forgotten(Some(id), None, Some(&rev.value.blob_sha256))?
                .is_some()
            {
                continue;
            }
            let revoked = vis.revision_retracted(id);
            if revoked && query.mode == Mode::Current {
                continue;
            }
            let scan_rev = scan || rev.seq > built || changed.contains(id);
            let docs = candidates.get(id);
            let explicit = by_rev.get(id.as_str());
            if !scan_rev && docs.is_none() && explicit.is_none() {
                continue;
            }
            if scan_rev
                && explicit.is_none()
                && ledger
                    .blobs
                    .get(&rev.value.blob_sha256)
                    .is_some_and(|b| b.value.byte_len > query.scan_budget.saturating_sub(scanned))
            {
                return Err(error(
                    "QUERY_BUDGET_EXCEEDED",
                    "canonical fallback scan exceeded byte budget",
                ));
            }
            let spans = scoped_spans(&vis, &rev.value);
            let mut bytes = None;
            if explicit.is_none() && reader.has_explicit_records(id)? {
                continue;
            }
            let locals;
            let units: Vec<_> = if let Some(rows) = explicit {
                rows.iter().map(|r| (&r.value, r.seq)).collect()
            } else {
                bytes = Some(reader.blob(&rev.value.blob_sha256)?);
                let raw = std::str::from_utf8(bytes.as_deref().unwrap())
                    .map_err(|e| error("INVALID_TEXT", e))?;
                locals = if scan_rev {
                    projection::local_units(id, raw)
                } else {
                    docs.into_iter()
                        .flat_map(|docs| docs.keys())
                        .map(|o| projection::local_by_id(id, raw, o))
                        .collect::<Result<Vec<_>>>()?
                };
                locals.iter().map(|o| (o, rev.seq)).collect()
            };
            for (o, seq) in units {
                if reader
                    .forgotten(Some(id), Some(&o.occurrence_id), Some(&o.quote_sha256))?
                    .is_some()
                {
                    continue;
                }
                let (hidden, retracted) = visibility(o, revoked, &spans);
                if hidden && query.mode == Mode::Current {
                    continue;
                }
                let member = memberships
                    .entry(o.record_id.clone())
                    .or_insert_with(|| Membership {
                        topics: BTreeSet::new(),
                        count: 0,
                    });
                member.count += 1;
                member.topics.extend(o.topics.iter().cloned());
                if topic.is_some_and(|t| !o.topics.iter().any(|v| v == t)) {
                    continue;
                }
                let doc = docs.and_then(|d| d.get(&o.occurrence_id));
                let scan_unit = scan_rev || seq > built;
                if doc.is_none() && !scan_unit {
                    continue;
                }
                if scan_unit {
                    scanned = scanned.saturating_add(o.end_byte - o.start_byte);
                    if scanned > query.scan_budget {
                        return Err(error(
                            "QUERY_BUDGET_EXCEEDED",
                            "canonical record scan exceeded byte budget",
                        ));
                    }
                }
                if bytes.is_none() {
                    bytes = Some(reader.blob(&rev.value.blob_sha256)?);
                }
                let raw = revision_span(bytes.as_ref().unwrap(), o.start_byte, o.end_byte)?;
                require(
                    sha256(raw.as_bytes()) == o.quote_sha256,
                    "canonical unit digest mismatch",
                )?;
                let (matched, mut found) = matches(
                    raw,
                    terms,
                    query.exact_phrase || *mode == QueryMode::Literal,
                );
                let count = matched.iter().filter(|x| **x).count();
                if (query.require_all_terms || query.exact_phrase || *mode == QueryMode::Literal)
                    && count < terms.len()
                {
                    continue;
                }
                let vec = doc
                    .filter(|_| !hidden && seq <= built)
                    .and_then(|d| vectors.as_ref()?.get(d));
                if count == 0 && vec.is_none() {
                    continue;
                }
                let semantic = if let Some(v) = vec {
                    let chunk = raw
                        .get(v.start..v.end)
                        .ok_or_else(|| error("VECTOR_CHUNK", "invalid chunk range"))?;
                    if sha256(chunk.as_bytes()) != v.digest {
                        return Err(error("VECTOR_CHUNK", "chunk checksum mismatch"));
                    }
                    cosines
                        .entry(o.record_id.clone())
                        .and_modify(|n| *n = n.max(v.cosine))
                        .or_insert(v.cosine);
                    Some(v.start..v.end)
                } else {
                    None
                };
                let (primary, cover) = if count > 0 {
                    let (p, c) = compact_span(&mut found, count);
                    (p.range.clone(), c)
                } else {
                    let r = semantic.unwrap();
                    (r.clone(), r)
                };
                let width = cover.len();
                let matched_terms = matched.clone();
                let mut hit = RankedHit {
                    revision: &rev.value,
                    raw,
                    primary,
                    visible: 0..raw.len(),
                    matched,
                    count,
                    retracted,
                }
                .render(terms, query.context_bytes, &Ranks::default());
                const FULL_RECORD_EXCERPT_BYTES: usize = 2048;
                if query.context_bytes >= DEFAULT_CONTEXT_BYTES
                    && raw.len() <= FULL_RECORD_EXCERPT_BYTES
                {
                    hit.window_start_byte = 0;
                    hit.window_end_byte = raw.len();
                    hit.window_excerpt = raw.into();
                } else {
                    hit.window_end_byte = hit.window_end_byte.max(cover.end);
                    hit.window_excerpt = raw[hit.window_start_byte..hit.window_end_byte].into();
                }
                let status = if count == 0 {
                    "semantic_only"
                } else if count < terms.len() {
                    "partial"
                } else if quantity && !contains_quantity(&hit.window_excerpt) {
                    "insufficient"
                } else {
                    "supported"
                };
                let bm25_score = doc.and_then(|id| bm25.get(id)).copied().unwrap_or(0.);
                hit.score_breakdown.bm25_score = Some(bm25_score);
                hit.score_breakdown.lexical_coverage = Some(hit.coverage_ratio);
                hit.score_breakdown.route_taken = Some(route.into());
                let semantic_score = vec.map_or(-1., |v| v.cosine);
                if let Some(w) = winners.get(&o.record_id) {
                    // Keep intra-record winner selection strictly watermark-stable (no global BM25)
                    // so future index writes cannot flip matched_terms and perturb visible_df / IDF.
                    let ordering = (count > 0, status == "supported", count)
                        .cmp(&(w.count > 0, w.hit.support_status == "supported", w.count))
                        .then_with(|| matched_terms.cmp(&w.matched_terms))
                        .then_with(|| {
                            if count == 0 {
                                semantic_score.total_cmp(&w.semantic_score)
                            } else {
                                std::cmp::Ordering::Equal
                            }
                        })
                        .then_with(|| w.width.cmp(&width))
                        .then_with(|| w.hit.winning_occurrence_id.cmp(&o.occurrence_id));
                    if !ordering.is_gt() {
                        continue;
                    }
                }
                hit.start_byte += o.start_byte;
                hit.end_byte += o.start_byte;
                hit.window_start_byte += o.start_byte;
                hit.window_end_byte += o.start_byte;
                winners.insert(
                    o.record_id.clone(),
                    Winner {
                        semantic_score,
                        count,
                        matched_terms,
                        idf_score: 0.0,
                        width,
                        hit: RecordHit {
                            hit,
                            record_id: o.record_id.clone(),
                            topics: vec![],
                            occurrence_count: 0,
                            winning_occurrence_id: o.occurrence_id.clone(),
                            unit_start_byte: o.start_byte,
                            unit_end_byte: o.end_byte,
                            unit_quote_sha256: o.quote_sha256.clone(),
                            source_kind: o.source_kind.clone(),
                            speaker: o.speaker.clone(),
                            stance: o.stance.clone(),
                            observed_utc_us: o.observed_utc_us,
                            support_status: status,
                        },
                    },
                );
            }
        }
        let mut hits = winners.into_values().collect::<Vec<_>>();
        // Watermark-pure IDF computed strictly over visible candidates at (known_seq, valid_at_utc_us):
        // immune to future records or erased records while still letting rare proper nouns beat
        // common-bigram padding. Precomputed once per candidate before sorting (zero ln() in comparator).
        let n_visible = hits.len().max(1) as f64;
        let mut visible_df = vec![0usize; terms.len()];
        for w in &hits {
            for (i, &m) in w.matched_terms.iter().enumerate() {
                if m {
                    visible_df[i] += 1;
                }
            }
        }
        let term_idf: Vec<f64> = visible_df
            .iter()
            .map(|&df| ((n_visible + 1.0) / (df as f64 + 1.0)).ln() + 1.0)
            .collect();
        for w in &mut hits {
            w.idf_score = w
                .matched_terms
                .iter()
                .enumerate()
                .filter(|(_, m)| **m)
                .map(|(i, _)| term_idf[i])
                .sum();
        }
        hits.sort_by(|a, b| {
            let a_bm25 = a.hit.hit.score_breakdown.bm25_score.unwrap_or_default();
            let b_bm25 = b.hit.hit.score_breakdown.bm25_score.unwrap_or_default();
            (
                Reverse(a.count > 0),
                Reverse(a.hit.support_status == "supported"),
            )
                .cmp(&(
                    Reverse(b.count > 0),
                    Reverse(b.hit.support_status == "supported"),
                ))
                .then_with(|| b.idf_score.total_cmp(&a.idf_score))
                .then_with(|| b.count.cmp(&a.count))
                .then_with(|| b_bm25.total_cmp(&a_bm25))
                .then_with(|| (a.width, &a.hit.record_id).cmp(&(b.width, &b.hit.record_id)))
        });
        let mut scores = cosines.into_iter().collect::<Vec<_>>();
        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let ranks: BTreeMap<_, _> = scores
            .into_iter()
            .enumerate()
            .map(|(i, (id, score))| (id, (i + 1, score)))
            .collect();
        for (i, w) in hits.iter_mut().enumerate() {
            let h = &mut w.hit;
            let ranks = Ranks {
                lexical: (w.count > 0).then_some(i + 1),
                vector: ranks.get(&h.record_id).copied(),
            };
            let s = &mut h.hit.score_breakdown;
            s.lexical_rank = ranks.lexical;
            s.vector_rank = ranks.vector.map(|r| r.0);
            s.vector_cosine = ranks.vector.map(|r| r.1);
            s.rrf_score = if vectors.is_some() {
                ranks.lexical.map_or(0., |r| 2. / (60 + r) as f64)
                    + ranks.vector.map_or(0., |(r, _)| 1. / (60 + r) as f64)
            } else {
                ranks.score()
            };
            let m = memberships.remove(&h.record_id).unwrap();
            h.occurrence_count = m.count;
            h.topics = m.topics.into_iter().collect();
        }
        if vectors.is_some() {
            hits.sort_by(|a, b| {
                let anchored = |w: &Winner| w.hit.support_status == "supported";
                anchored(b)
                    .cmp(&anchored(a))
                    .then_with(|| {
                        b.hit
                            .hit
                            .score_breakdown
                            .rrf_score
                            .total_cmp(&a.hit.hit.score_breakdown.rrf_score)
                    })
                    .then(a.hit.record_id.cmp(&b.hit.record_id))
            });
        }
        let end = query.limit.saturating_add(query.offset);
        Ok(RecordResults {
            view: view.clone(),
            next_offset: (hits.len() > end).then_some(end),
            hits: hits
                .into_iter()
                .skip(query.offset)
                .take(query.limit)
                .map(|w| w.hit)
                .collect(),
            search_mode: if vectors.is_some() {
                "hybrid_rrf"
            } else {
                "lexical_only"
            },
            vector_status: status,
            expects_quantity: quantity,
        })
    }
}

pub fn occurrence_evidence(
    reader: &(impl SearchRead + ?Sized),
    id: &str,
) -> Result<EvidenceResult> {
    occurrence_evidence_range(reader, id, None)
}
pub fn occurrence_evidence_range(
    reader: &(impl SearchRead + ?Sized),
    id: &str,
    range: Option<Range<usize>>,
) -> Result<EvidenceResult> {
    let metadata = reader.scoped(ReadScope::Occurrence(id))?;
    let ledger = &*metadata;
    let view = reader.watermark();
    if let Some(forget) = reader.forgotten(None, Some(id), None)? {
        return Err(error("FORGOTTEN", forget));
    }
    let local;
    let o = if let Some(o) = ledger
        .record_occurrences
        .get(id)
        .filter(|o| o.seq <= view.known_seq)
    {
        &o.value
    } else {
        let (prefix, _) = id
            .rsplit_once(':')
            .ok_or_else(|| error("NOT_FOUND", "occurrence"))?;
        let (prefix, _) = prefix
            .rsplit_once(':')
            .ok_or_else(|| error("NOT_FOUND", "occurrence"))?;
        let rev = prefix
            .strip_prefix("local:")
            .and_then(|rev| ledger.revisions.get(rev))
            .ok_or_else(|| error("NOT_FOUND", "occurrence"))?;
        if reader.has_explicit_records(&rev.value.revision_id)? {
            return Err(error("NOT_FOUND", "occurrence"));
        }
        let bytes = reader.blob_for_revision(&rev.value.revision_id)?;
        local = projection::local_by_id(
            &rev.value.revision_id,
            std::str::from_utf8(&bytes).map_err(|e| error("INVALID_TEXT", e))?,
            id,
        )?;
        &local
    };
    let rev = &ledger.revisions[&o.revision_id].value;
    if let Some(forget) = reader.forgotten(Some(&o.revision_id), Some(id), Some(&o.quote_sha256))? {
        return Err(error("FORGOTTEN", forget));
    }
    let bytes = reader.blob_for_revision(&o.revision_id)?;
    let raw = revision_span(&bytes, o.start_byte, o.end_byte)?;
    require(
        sha256(raw.as_bytes()) == o.quote_sha256,
        "occurrence digest mismatch",
    )?;
    let vis = Visibility::new(ledger, view.valid_at_utc_us, view.known_seq);
    let (_, retracted) = visibility(
        o,
        vis.revision_retracted(&rev.revision_id),
        &scoped_spans(&vis, rev),
    );
    let range = range.unwrap_or(o.start_byte..o.end_byte);
    require(
        range.start >= o.start_byte && range.end <= o.end_byte,
        "evidence range escapes occurrence",
    )?;
    let raw = revision_span(&bytes, range.start, range.end)?;
    let len = raw.floor_char_boundary(EXCERPT_LIMIT.min(raw.len()));
    Ok(EvidenceResult {
        occurrence_id: Some(id.into()),
        unit_quote_sha256: Some(o.quote_sha256.clone()),
        view: view.clone(),
        revision_id: o.revision_id.clone(),
        blob_sha256: rev.blob_sha256.clone(),
        anchor: None,
        excerpt: raw[..len].into(),
        excerpt_start_byte: range.start,
        excerpt_end_byte: range.start + len,
        truncated: len < raw.len(),
        retracted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn natural_analysis_preserves_identifiers_quantities_phrases_and_negation() {
        let q = Query {
            query: "请问当时 SKU-81.rev 的起订量是多少？ -1,120.50% 未 不 没有 暂停 取消 撤回 no not “当时的 价格”",
            ..Default::default()
        };
        let (terms, quantity) = analyze(q, QueryMode::Natural).unwrap();
        assert!(quantity);
        let labels: Vec<_> = terms.iter().map(|t| t.label).collect();
        for expected in [
            "SKU-81.rev",
            "起订量",
            "-1,120.50%",
            "未",
            "不",
            "没有",
            "暂停",
            "取消",
            "撤回",
            "no",
            "not",
            "当时的 价格",
        ] {
            assert!(labels.contains(&expected), "{labels:?}");
        }
        assert!(!labels.contains(&"当时"));
        let aliases = Aliases::from([("最小订购数量".into(), vec!["起订量".into()])]);
        let q = Query {
            query: "请问最小订购数量和起订量是多少",
            aliases: Some(&aliases),
            ..Default::default()
        };
        let (terms, _) = analyze(q, QueryMode::Natural).unwrap();
        assert_eq!(
            terms
                .iter()
                .filter(|t| t.variants.contains("起订量"))
                .count(),
            1
        );
        assert!(terms.iter().any(|t| t.label == "最小订购数量"));
        assert!(contains_quantity("起订量三百件"));
        assert!(contains_quantity("weight 120kg"));
        assert!(!contains_quantity("SKU-123 起订量待定"));
    }
    #[test]
    fn english_question_frames_are_natural_only() {
        let kept = "no not never none without neither nor cancel cancelled canceled stop stopped can't didn’t SKU-81 42";
        let text = format!("Could you tell me what they said about {kept}?");
        assert_eq!(
            natural_labels(&text, None),
            kept.split_whitespace().collect::<Vec<_>>()
        );
        let entities = Aliases::from([("May".into(), vec!["M. Jones".into()])]);
        assert_eq!(
            natural_labels("who mentioned May?", Some(&entities)),
            ["May"]
        );
        let framed = Query {
            query: "how are you",
            ..Default::default()
        };
        assert!(
            matches!(analyze(framed, QueryMode::Natural), Err(e) if e.code == "NO_SEARCHABLE_TERMS")
        );
        assert_eq!(analyze(framed, QueryMode::Terms).unwrap().0.len(), 3);
        for (query, mode) in [
            (framed, QueryMode::Literal),
            (
                Query {
                    exact_phrase: true,
                    ..framed
                },
                QueryMode::Natural,
            ),
        ] {
            assert_eq!(analyze(query, mode).unwrap().0[0].label, "how are you");
        }
    }
    #[test]
    fn local_line_ids_use_canonical_utf8_coordinates() {
        let raw = "# 标题\rfirst\r\n- 第二条\u{2029}last";
        let units = projection::local_units("x:y", raw);
        assert_eq!(units.len(), 4);
        for o in units {
            assert_eq!(
                projection::local_by_id("x:y", raw, &o.occurrence_id).unwrap(),
                o
            );
        }
        assert!(projection::local_by_id("x:y", raw, "local:x:y:0:15").is_err());
    }
}
