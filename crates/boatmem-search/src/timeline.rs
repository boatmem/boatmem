use super::*;
use serde_json::{Value, json};

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TimelineOptions {
    pub mode: Mode,
    pub role: Option<EntityRole>,
    #[serde(alias = "grade")]
    pub identity_grade: Option<IdentityGrade>,
    pub topic: Option<String>,
    pub include_pending: bool,
    pub limit: Option<usize>,
    pub offset: usize,
}

fn response(view: &View, fields: Value) -> Value {
    let mut out = json!(view);
    out.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    out
}

pub fn list_entities(
    reader: &dyn SearchRead,
    query: &str,
    kind: Option<EntityKind>,
) -> Result<Value> {
    let view = reader.watermark();
    let metadata = reader.scoped(ReadScope::Entities)?;
    let l = &*metadata;
    require_v4(&l.meta)?;
    let ev = EvidenceView::new(l, view.valid_at_utc_us, view.known_seq);
    let needle = query.to_lowercase();
    let mut entities = Vec::new();
    let mut bindings = BTreeMap::<&str, Vec<_>>::new();
    for b in l
        .occurrence_entities
        .values()
        .filter(|b| b.seq <= view.known_seq)
    {
        bindings
            .entry(&b.value.entity_id)
            .or_default()
            .push(&b.value);
    }
    let mut aliases_by_entity = BTreeMap::<&str, Vec<_>>::new();
    for a in l
        .entity_aliases
        .values()
        .filter(|a| a.seq <= view.known_seq)
    {
        aliases_by_entity
            .entry(&a.value.entity_id)
            .or_default()
            .push(&a.value);
    }
    for e in l
        .entities
        .values()
        .filter(|e| e.seq <= view.known_seq && kind.is_none_or(|k| e.value.kind == k))
    {
        let id = &e.value.entity_id;
        let aliases = ev.visible_aliases(
            aliases_by_entity
                .get(id.as_str())
                .into_iter()
                .flatten()
                .copied(),
        );
        if !id.to_lowercase().contains(&needle)
            && !aliases
                .iter()
                .any(|a| a.alias_text.to_lowercase().contains(&needle))
        {
            continue;
        }
        let mut topics = BTreeSet::new();
        let mut seen = BTreeSet::new();
        for b in bindings.get(id.as_str()).into_iter().flatten() {
            let o = &l.record_occurrences[&b.occurrence_id].value;
            if !ev.binding(b).0
                || reader
                    .forgotten(
                        Some(&o.revision_id),
                        Some(&o.occurrence_id),
                        Some(&o.quote_sha256),
                    )?
                    .is_some()
            {
                continue;
            }
            seen.insert(&o.occurrence_id);
            topics.extend(&o.topics);
        }
        entities.push(json!({"entity_id":id,"display_name":aliases.first().map_or(id.as_str(),|a|&a.alias_text),"kind":e.value.kind,"aliases":aliases,"topics":topics,"occurrence_count":seen.len()}));
    }
    Ok(response(view, json!({"entities":entities})))
}

struct Group<'a> {
    winner: &'a RecordOccurrence,
    reason: Option<&'a str>,
    retractions: BTreeMap<&'a str, &'a str>,
    occurrences: BTreeSet<&'a str>,
    topics: BTreeSet<&'a str>,
    events: BTreeMap<&'a str, &'a Event>,
    pending: BTreeSet<&'a str>,
    date: Option<(i64, Option<DatePrecision>)>,
}

pub fn timeline(reader: &dyn SearchRead, id: &str, opts: &TimelineOptions) -> Result<Value> {
    let view = reader.watermark();
    let metadata = reader.scoped(ReadScope::Entity {
        id,
        pending: opts.include_pending,
    })?;
    let l = &*metadata;
    require_v4(&l.meta)?;
    let limit = opts.limit.unwrap_or(20);
    require((1..=100).contains(&limit), "timeline limit must be 1..100")?;
    let entity = &l
        .entities
        .get(id)
        .filter(|e| e.seq <= view.known_seq)
        .ok_or_else(|| error("NOT_FOUND", "entity"))?
        .value;
    let ev = EvidenceView::new(l, view.valid_at_utc_us, view.known_seq);
    let mut groups = BTreeMap::new();
    let mut edges = BTreeMap::<&str, Vec<(&Anchor, &Event)>>::new();
    for edge in l.evidence.values().filter(|e| e.seq <= view.known_seq) {
        let a = &l.anchors[&edge.value.anchor_id].value;
        let e = &l.events[&edge.value.event_id];
        if ev.visibility.includes(e)
            && (opts.mode == Mode::HistoricalEvidence || ev.anchor(&a.anchor_id).0)
            && opts
                .topic
                .as_ref()
                .is_none_or(|t| l.decisions[&e.value.decision_key].value.topic_key == *t)
        {
            edges.entry(&a.revision_id).or_default().push((a, &e.value));
        }
    }
    for rows in edges.values_mut() {
        rows.sort_unstable_by_key(|(a, _)| a.start_byte);
    }
    let mut pending = BTreeMap::<&str, Vec<(&Anchor, &str)>>::new();
    if opts.include_pending {
        let reviewed: BTreeSet<_> = l
            .reviews
            .values()
            .filter(|r| r.seq <= view.known_seq)
            .map(|r| r.value.input.candidate_id.as_str())
            .collect();
        for c in l.candidates.values().filter(|c| {
            c.seq <= view.known_seq && !reviewed.contains(c.value.candidate_id.as_str())
        }) {
            for row in &c.value.input.rows {
                let a = match row {
                    Row::Anchor(a) => Some(a),
                    Row::Evidence(e) => l.anchors.get(&e.anchor_id).map(|a| &a.value),
                    _ => None,
                };
                if let Some(a) = a {
                    pending
                        .entry(&a.revision_id)
                        .or_default()
                        .push((a, &c.value.candidate_id));
                }
            }
        }
    }
    for rows in pending.values_mut() {
        rows.sort_unstable_by_key(|(a, _)| a.start_byte);
    }
    for stamped in l
        .occurrence_entities
        .values()
        .filter(|b| b.seq <= view.known_seq && b.value.entity_id == id)
    {
        let b = &stamped.value;
        if opts.role.is_some_and(|r| r != b.role)
            || opts.identity_grade.is_some_and(|g| g != b.identity_grade)
        {
            continue;
        }
        let o = &l.record_occurrences[&b.occurrence_id].value;
        if opts.topic.as_ref().is_some_and(|t| !o.topics.contains(t)) {
            continue;
        }
        if reader
            .forgotten(
                Some(&o.revision_id),
                Some(&o.occurrence_id),
                Some(&o.quote_sha256),
            )?
            .is_some()
        {
            continue;
        }
        let (visible, reason) = ev.binding(b);
        if !visible && (opts.mode == Mode::Current || reason.is_none()) {
            continue;
        }
        let g = groups
            .entry((&o.record_id, &o.quote_sha256, b.role, b.identity_grade))
            .or_insert_with(|| Group {
                winner: o,
                reason,
                retractions: BTreeMap::new(),
                occurrences: BTreeSet::new(),
                topics: BTreeSet::new(),
                events: BTreeMap::new(),
                pending: BTreeSet::new(),
                date: None,
            });
        if (reason.is_some(), &o.occurrence_id) < (g.reason.is_some(), &g.winner.occurrence_id) {
            g.winner = o;
            g.reason = reason;
        }
        if let Some(reason) = reason {
            g.retractions.insert(&b.binding_id, reason);
        }
        if !g.occurrences.insert(o.occurrence_id.as_str()) {
            continue;
        }
        g.topics.extend(
            o.topics
                .iter()
                .filter(|t| opts.topic.as_ref().is_none_or(|filter| *t == filter))
                .map(String::as_str),
        );
        if let Some(date) = o.observed_utc_us
            && g.date.is_none_or(|(current, _)| date > current)
        {
            g.date = Some((date, o.date_precision));
        }
        if let Some(rows) = edges.get(o.revision_id.as_str()) {
            let start = rows.partition_point(|(a, _)| a.start_byte < o.start_byte);
            for (a, e) in rows[start..]
                .iter()
                .take_while(|(a, _)| a.start_byte < o.end_byte)
            {
                if o.contains_anchor(a) {
                    g.events.insert(&e.event_id, e);
                }
            }
        }
        if let Some(rows) = pending.get(o.revision_id.as_str()) {
            let start = rows.partition_point(|(a, _)| a.start_byte < o.start_byte);
            for (a, id) in rows[start..]
                .iter()
                .take_while(|(a, _)| a.start_byte < o.end_byte)
            {
                if o.contains_anchor(a) {
                    g.pending.insert(id);
                }
            }
        }
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    for (_, g) in &mut groups {
        if g.date.is_none() {
            g.date = g
                .events
                .values()
                .map(|e| e.effective_utc_us)
                .max()
                .map(|d| (d, None));
        }
    }
    groups.sort_by(|(ka, a), (kb, b)| {
        b.date
            .map(|(d, _)| d)
            .cmp(&a.date.map(|(d, _)| d))
            .then_with(|| (ka.0, ka.2, ka.3, ka.1).cmp(&(kb.0, kb.2, kb.3, kb.1)))
    });
    let total = groups.len();
    let mut items = Vec::new();
    for ((record_id, digest, role, grade), g) in groups.into_iter().skip(opts.offset).take(limit) {
        let o = g.winner;
        let raw = reader.blob(&l.revisions[&o.revision_id].value.blob_sha256)?;
        let quote = revision_span(&raw, o.start_byte, o.end_byte)?;
        require(
            sha256(quote.as_bytes()) == *digest,
            "timeline excerpt digest mismatch",
        )?;
        let mut item = json!({"record_id":record_id,"entity_id":id,"role":role,"identity_grade":grade,"topics":g.topics,"occurrence_count":g.occurrences.len(),"occurrence_id":o.occurrence_id,"revision_id":o.revision_id,"start_byte":o.start_byte,"end_byte":o.end_byte,"quote_sha256":digest,"excerpt":quote,"effective_or_observed_utc_us":g.date.map(|(d,_)|Micros(d)),"date_precision":g.date.map_or(json!("unknown"), |(_,p)| p.map_or(json!("unspecified"),|v|json!(v))),"retracted":g.reason.is_some(),"retraction_reason":g.reason,"retracted_bindings":g.retractions,"events":g.events.values().collect::<Vec<_>>()});
        if opts.include_pending {
            item["pending_candidates"] = json!(g.pending)
        }
        items.push(item);
    }
    let aliases = ev.aliases(id);
    let next = opts.offset.saturating_add(items.len());
    Ok(response(
        view,
        json!({"entity":entity,"entity_id":id,"display_name":aliases.first().map_or(id,|a|a.alias_text.as_str()),"aliases":aliases,"items":items,"total":total,"next_offset":(next<total).then_some(next)}),
    ))
}
#[derive(Serialize)]
struct Micros(#[serde(with = "integer")] i64);
