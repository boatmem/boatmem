use super::*;
use serde::Deserialize;
use serde_json::{Value, json};

impl Store {
    pub fn import_entities(&self, wall: i64, rows: Vec<Row>) -> Result<u64> {
        self.write(|tx, mut ledger| {
            require_v4(&ledger.meta)?;
            indexed::dependencies(tx, &mut ledger, &rows, &BTreeMap::new())?;
            let mut pending = BTreeMap::new();
            for row in rows {
                let (order, id, existing) = match &row {
                    Row::Anchor(v) => (
                        0,
                        &v.anchor_id,
                        ledger
                            .anchors
                            .get(&v.anchor_id)
                            .map(|r| Row::Anchor(r.value.clone())),
                    ),
                    Row::EntityRef(v) => (
                        1,
                        &v.entity_id,
                        ledger
                            .entities
                            .get(&v.entity_id)
                            .map(|r| Row::EntityRef(r.value.clone())),
                    ),
                    Row::EntityAlias(v) => (
                        2,
                        &v.alias_id,
                        ledger
                            .entity_aliases
                            .get(&v.alias_id)
                            .map(|r| Row::EntityAlias(r.value.clone())),
                    ),
                    Row::OccurrenceEntity(v) => (
                        3,
                        &v.binding_id,
                        ledger
                            .occurrence_entities
                            .get(&v.binding_id)
                            .map(|r| Row::OccurrenceEntity(r.value.clone())),
                    ),
                    Row::EntityAssertionRetraction(v) => (
                        4,
                        &v.retraction_id,
                        ledger
                            .entity_retractions
                            .get(&v.retraction_id)
                            .map(|r| Row::EntityAssertionRetraction(r.value.clone())),
                    ),
                    _ => {
                        return Err(error(
                            "INVALID_RECORD",
                            "entity import accepts only identity assertions and supporting anchors",
                        ));
                    }
                };
                let key = (order, id.clone());
                if let Some(old) = existing.as_ref().or_else(|| pending.get(&key)) {
                    if old != &row {
                        return Err(error("ENTITY_CONFLICT", id));
                    }
                } else {
                    pending.insert(key, row);
                }
            }
            if pending.is_empty() {
                return Ok(ledger.seq());
            }
            Ok(commit(
                tx,
                ledger,
                wall,
                pending.into_values().collect(),
                &BTreeMap::new(),
            )?
            .tx_seq)
        })
    }
    pub fn snooze_candidate(&self, wall: i64, input: SnoozeInput) -> Result<Transaction> {
        self.write(|tx, l| {
            require_v4(&l.meta)?;
            require(
                input.until_utc_us > wall,
                "snooze deadline must be in the future",
            )?;
            let row = CandidateSnooze {
                snooze_id: uuid::Uuid::new_v4().to_string(),
                candidate_id: input.candidate_id,
                candidate_digest: input.candidate_digest,
                reviewer: input.reviewer,
                until_utc_us: input.until_utc_us,
                expected_head_seq: input.expected_head_seq,
                rationale: input.rationale,
            };
            commit(
                tx,
                l,
                wall,
                vec![Row::CandidateSnooze(row)],
                &BTreeMap::new(),
            )
        })
    }
    pub fn submit_candidate(&self, wall: i64, mut wire: Value) -> Result<Candidate> {
        let version = self.schema_version()?;
        let m = wire
            .as_object_mut()
            .ok_or_else(|| error("INVALID_PARAMS", "candidate object required"))?;
        if version >= 4 {
            for row in m
                .get("rows")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if row["table"] == "event" {
                    require(
                        row["record"].get("epistemic_level").is_some(),
                        "explicit epistemic_level required for staged event",
                    )?;
                }
            }
        }
        let mut occurrences: Vec<OccurrenceAnchor> =
            decode(m.remove("occurrence_anchors").unwrap_or(json!([])))?;
        if let Some(quotes) = m.get_mut("quote_anchors").and_then(Value::as_array_mut) {
            let mut revision_quotes = Vec::new();
            for q in std::mem::take(quotes) {
                if q.get("occurrence_id").is_some() {
                    occurrences.push(decode(q)?)
                } else {
                    revision_quotes.push(q)
                }
            }
            *quotes = revision_quotes;
        }
        let summary = m.remove("review_summary").map(decode).transpose()?;
        self.submit_resolved(wall, decode(wire)?, occurrences, summary)
    }
}
fn decode<T: serde::de::DeserializeOwned>(v: Value) -> Result<T> {
    serde_json::from_value(v).map_err(|e| error("INVALID_PARAMS", e))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnoozeInput {
    pub candidate_id: String,
    pub candidate_digest: String,
    pub expected_head_seq: u64,
    pub reviewer: String,
    #[serde(with = "integer")]
    pub until_utc_us: i64,
    pub rationale: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OccurrenceAnchor {
    anchor_id: String,
    pub(super) occurrence_id: String,
    start_byte: Option<usize>,
    end_byte: Option<usize>,
    quote_sha256: Option<String>,
    exact_quote: Option<String>,
    occurrence_index: Option<usize>,
}
impl OccurrenceAnchor {
    pub(super) fn resolve(self, l: &Ledger) -> Result<(Anchor, String)> {
        let o = &l
            .record_occurrences
            .get(&self.occurrence_id)
            .ok_or_else(|| error("NOT_FOUND", "occurrence"))?
            .value;
        let raw = l.bytes(&l.revisions[&o.revision_id].value.blob_sha256)?;
        let (start, end, digest) = match (
            self.start_byte,
            self.end_byte,
            self.exact_quote,
            self.quote_sha256,
        ) {
            (Some(start), Some(end), None, Some(hash)) if self.occurrence_index.is_none() => {
                (start, end, hash)
            }
            (None, None, Some(text), hash) => {
                let span = revision_span(raw, o.start_byte, o.end_byte)?;
                let start = o.start_byte + quote_offset(span, &text, self.occurrence_index)?;
                (
                    start,
                    start + text.len(),
                    hash.unwrap_or_else(|| sha256(text.as_bytes())),
                )
            }
            _ => {
                return Err(error(
                    "INVALID_PARAMS",
                    "supply a byte range and digest or an exact quote",
                ));
            }
        };
        let a = Anchor {
            anchor_id: self.anchor_id,
            revision_id: o.revision_id.clone(),
            start_byte: start,
            end_byte: end,
            quote_sha256: digest,
        };
        require(o.contains_anchor(&a), "span outside occurrence")?;
        verify_anchor(raw, &a)?;
        Ok((a, self.occurrence_id))
    }
}

impl Store {
    pub fn list_entities(
        &self,
        d: i64,
        k: Known,
        query: &str,
        kind: Option<EntityKind>,
    ) -> Result<Value> {
        self.with_search_snapshot(d, k, |r| boatmem_search::list_entities(r, query, kind))
    }
    pub fn timeline(
        &self,
        d: i64,
        k: Known,
        id: &str,
        options: &boatmem_search::TimelineOptions,
    ) -> Result<Value> {
        self.with_search_snapshot(d, k, |r| boatmem_search::timeline(r, id, options))
    }
}

fn reduced(l: &Ledger, key: Option<&str>, d: i64) -> Result<Option<State>> {
    key.filter(|k| l.decisions.contains_key(*k))
        .map(|k| as_of(l, k, d, l.seq()))
        .transpose()
}
fn evidence(
    ev: &EvidenceView<'_>,
    ids: &std::collections::BTreeSet<String>,
    sources: &BTreeMap<String, String>,
) -> Result<Vec<Value>> {
    let l = ev.ledger;
    let mut result = Vec::new();
    for id in ids {
        let anchor = &l
            .anchors
            .get(id)
            .ok_or_else(|| error("NOT_FOUND", "preview anchor"))?
            .value;
        let excerpt = l.quote(id)?;
        require(
            sha256(excerpt.as_bytes()) == anchor.quote_sha256,
            "preview digest mismatch",
        )?;
        let occurrence = l.record_occurrences.values().map(|o| &o.value).find(|o| {
            o.observed_utc_us.is_none_or(|date| date <= ev.d)
                && o.contains_anchor(anchor)
                && sources.get(id).is_none_or(|src| src == &o.occurrence_id)
        });
        let mut entity_ids = std::collections::BTreeSet::new();
        let mut speakers = Vec::new();
        for b in l
            .occurrence_entities
            .values()
            .map(|b| &b.value)
            .filter(|b| {
                occurrence.is_some_and(|o| o.occurrence_id == b.occurrence_id) && ev.binding(b).0
            })
        {
            entity_ids.insert(&b.entity_id);
            if b.role == EntityRole::Speaker {
                speakers.push(json!({"entity_id":b.entity_id,"identity_grade":b.identity_grade,"aliases":ev.aliases(&b.entity_id)}));
            }
        }
        let levels: std::collections::BTreeSet<_> = l
            .evidence
            .values()
            .filter(|e| e.seq <= ev.k && e.value.anchor_id == *id)
            .filter_map(|e| l.events.get(&e.value.event_id))
            .filter(|e| ev.visibility.includes(e))
            .map(|e| e.value.epistemic_level)
            .collect();
        result.push(json!({
          "anchor_id":id,"revision_id":anchor.revision_id,"start_byte":anchor.start_byte,"end_byte":anchor.end_byte,
          "quote_sha256":anchor.quote_sha256,"excerpt":excerpt,"speakers":speakers,"entity_ids":entity_ids,"epistemic_levels":levels,
          "occurrence_id":occurrence.map(|o|&o.occurrence_id),"observed_utc_us":occurrence.and_then(|o|o.observed_utc_us).map(Micros)
        }));
    }
    Ok(result)
}
#[derive(Serialize)]
struct Micros(#[serde(with = "integer")] i64);
impl Store {
    pub fn preview_candidate(&self, id: &str, d: i64, k: Known) -> Result<Value> {
        let snap = self.snapshot(d, k)?;
        preview_at(&snap, id, now())
    }
    pub fn preview_source(&self, id: &str, anchor_id: &str, d: i64, k: Known) -> Result<Value> {
        let snap = self.snapshot(d, k)?;
        let l = snap.ledger();
        let candidate = &l
            .candidates
            .get(id)
            .ok_or_else(|| error("NOT_FOUND", "candidate"))?
            .value;
        let staged = candidate.input.rows.iter().any(|r| match r {
            Row::Anchor(a) => a.anchor_id == anchor_id,
            Row::Evidence(e) => e.anchor_id == anchor_id,
            _ => false,
        });
        require(
            staged
                || candidate
                    .input
                    .review_summary
                    .as_ref()
                    .is_some_and(|s| s.after_anchor_ids.iter().any(|a| a == anchor_id)),
            "anchor outside candidate",
        )?;
        let projected = l.simulate_approval(candidate, d)?;
        let a = &projected
            .anchors
            .get(anchor_id)
            .ok_or_else(|| error("NOT_FOUND", "anchor"))?
            .value;
        let rev = &projected.revisions[&a.revision_id].value;
        let raw = projected.bytes(&rev.blob_sha256)?;
        verify_anchor(raw, a)?;
        let preferred = candidate.input.occurrence_sources.get(anchor_id);
        let source = projected
            .record_occurrences
            .values()
            .map(|o| &o.value)
            .find(|o| {
                o.contains_anchor(a)
                    && o.observed_utc_us.is_none_or(|date| date <= d)
                    && preferred.is_none_or(|id| id == &o.occurrence_id)
            });
        let (start, end) =
            source.map_or((a.start_byte, a.end_byte), |o| (o.start_byte, o.end_byte));
        let excerpt = revision_span(raw, start, end)?;
        if let Some(o) = source {
            require(
                sha256(excerpt.as_bytes()) == o.quote_sha256,
                "occurrence digest mismatch",
            )?;
        }
        Ok(
            json!({"revision_id":a.revision_id,"anchor":a,"blob_sha256":rev.blob_sha256,"excerpt":excerpt,"excerpt_start_byte":start,"excerpt_end_byte":end,"occurrence_id":source.map(|o|&o.occurrence_id)}),
        )
    }
    pub fn review_queue(&self, at: i64) -> Result<Value> {
        let snap = self.snapshot(at, Known::Latest)?;
        let l = snap.ledger();
        let mut pending = Vec::new();
        let mut snoozed = Vec::new();
        for id in l
            .candidates
            .keys()
            .filter(|id| l.candidate_review(id).is_none())
        {
            let preview = preview_at(&snap, id, at)?;
            if l.snoozed_until(id, at).is_some() {
                snoozed.push(preview)
            } else {
                pending.push(preview)
            }
        }
        let mut result = json!(snap.view());
        result["pending"] = json!(pending);
        result["snoozed"] = json!(snoozed);
        Ok(result)
    }
}
fn preview_at(snap: &Pinned, id: &str, at: i64) -> Result<Value> {
    let d = snap.view().valid_at_utc_us;
    let l = snap.ledger();
    let c = &l
        .candidates
        .get(id)
        .ok_or_else(|| error("NOT_FOUND", "candidate"))?
        .value;
    if l.candidate_review(id).is_some() {
        return Err(error("STALE_PRECONDITION", "candidate already reviewed"));
    }
    let key = c.input.target_decision_key.as_deref();
    let before = reduced(l, key, d)?;
    let ev = EvidenceView::new(l, d, l.seq());
    let stale = ev.stale_evidence(c);
    let mut gaps = std::collections::BTreeSet::new();
    let projected = l.simulate_approval(c, d);
    let after = match &projected {
        Ok(p) => reduced(p, key, d)?,
        Err(e) => {
            gaps.insert(format!("Cannot apply staged rows: {}", e.message));
            None
        }
    };
    let mut left: std::collections::BTreeSet<_> = before
        .iter()
        .flat_map(|s| s.anchors.iter().cloned())
        .collect();
    let mut right: std::collections::BTreeSet<_> = c
        .input
        .rows
        .iter()
        .filter_map(|r| match r {
            Row::Anchor(a) => Some(a.anchor_id.clone()),
            Row::Evidence(e) => Some(e.anchor_id.clone()),
            _ => None,
        })
        .collect();
    if let Some(s) = &c.input.review_summary {
        // Only reducer-selected baseline anchors can represent reviewed state.
        if !s.before_anchor_ids.is_empty() {
            let selected = left
                .intersection(&s.before_anchor_ids.iter().cloned().collect())
                .cloned()
                .collect::<std::collections::BTreeSet<_>>();
            if !selected.is_empty() {
                left = selected;
            }
        }
        right.extend(s.after_anchor_ids.iter().cloned());
        gaps.extend(s.gaps.iter().cloned());
    }
    let before_evidence = evidence(&ev, &left, &BTreeMap::new())?;
    let after_evidence = match &projected {
        Ok(p) => evidence(
            &EvidenceView::new(p, d, p.seq()),
            &right,
            &c.input.occurrence_sources,
        )?,
        Err(_) => Vec::new(),
    };
    if before_evidence.is_empty() {
        gaps.insert("No prior approved baseline".into());
    }
    if after_evidence.iter().any(|e| {
        !e["speakers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["identity_grade"] == "confirmed")
    }) {
        gaps.insert("Unconfirmed speaker".into());
    }
    if c.input
        .rows
        .iter()
        .any(|r| matches!(r,Row::Event(e) if e.epistemic_level==EpistemicLevel::Hearsay))
    {
        gaps.insert("Hearsay evidence".into());
    }
    let facets: std::collections::BTreeSet<_> = c
        .input
        .rows
        .iter()
        .filter_map(|r| {
            if let Row::Event(e) = r {
                Some(e.payload.kind())
            } else {
                None
            }
        })
        .collect();
    let facet = if facets.is_empty() {
        "evidence".into()
    } else {
        facets.into_iter().collect::<Vec<_>>().join(", ")
    };
    let describe = |s: &Option<State>| {
        let mut label = s
            .as_ref()
            .map_or_else(|| Ok("none".into()), |s| enum_value(s.authorization))?;
        if facet == "proposal" {
            return Ok(format!(
                "{} proposals",
                s.as_ref().map_or(0, |s| s.proposals.len())
            ));
        }
        if facet == "execution" {
            return Ok(format!(
                "{} executions",
                s.as_ref().map_or(0, |s| s.executions.len())
            ));
        }
        if let Some(state) = s
            && let Some(terms) = &state.approval
        {
            match terms {
                Terms::Quantity { quantity } => {
                    label.push_str(&format!(" {} {}", quantity.value, quantity.unit))
                }
                Terms::Statement { summary, .. } => label.push_str(&format!(" {summary}")),
            }
        }
        Ok::<_, Error>(label)
    };
    let from = describe(&before)?;
    let to = if projected.is_err() {
        "blocked".into()
    } else {
        describe(&after)?
    };
    let headline = format!(
        "{} · {} · {} → {}",
        key.unwrap_or("Source"),
        facet,
        from,
        to
    );
    let mut out = json!(snap.view());
    let topic = key
        .and_then(|key| projected.as_ref().unwrap_or(l).decisions.get(key))
        .map(|decision| &decision.value.topic_key);
    if let Some(topic) = topic {
        for gap in coverage_gaps(l, snap.view(), topic, &CoveragePolicy::default(), true)? {
            gaps.insert(format!(
                "Coverage gap · {} [{}, {})",
                gap.source_scope, gap.from_utc_us, gap.to_utc_us
            ));
        }
    }
    let fields = json!({
        "candidate_id":id,"headline":headline,"facet":facet,"transition":{"before":from,"after":to},"topic":topic,
        "before_state":before,"after_state":after,"before_evidence":before_evidence,"after_evidence":after_evidence,
        "gaps":gaps,"stale_evidence":stale,"applicable":projected.is_ok(),
        "cas_tokens":{"candidate_digest":c.payload_sha256,"expected_head_seq":l.seq(),"expected_target_head":key.and_then(|k|l.target_head(k))},
        "snoozed_until_utc_us":l.snoozed_until(id,at).map(Micros)
    });
    out.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    Ok(out)
}
