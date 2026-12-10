use crate::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    None,
    Active,
    Paused,
    Closed,
    Contested,
    Unsupported,
    Indeterminate,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AttestedTerms {
    pub event_id: String,
    pub claim_id: String,
    pub terms: Terms,
    pub epistemic_level: EpistemicLevel,
    pub actor: Option<String>,
    pub anchors: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Execution {
    pub occurrence_key: Option<String>,
    pub receipts: Vec<AttestedTerms>,
    pub terms: Option<Terms>,
    pub epistemic_level: EpistemicLevel,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Discrepancy {
    pub kind: String,
    pub event_ids: Vec<String>,
    pub events: Vec<EventAttribution>,
    pub anchors: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EventAttribution {
    pub event_id: String,
    pub epistemic_level: EpistemicLevel,
    pub actor: Option<String>,
    pub anchors: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub decision_key: String,
    pub generation: u32,
    pub proposals: Vec<AttestedTerms>,
    pub approval: Option<Terms>,
    pub authority_evidence: Vec<EventAttribution>,
    pub authorization: Status,
    pub executions: Vec<Execution>,
    pub discrepancies: Vec<Discrepancy>,
    pub anchors: Vec<String>,
}

pub fn as_of(ledger: &Ledger, decision_key: &str, d: i64, k: u64) -> Result<State> {
    ledger.root(k)?;
    if !ledger
        .decisions
        .get(decision_key)
        .is_some_and(|decision| decision.seq <= k)
    {
        return Err(error("NOT_FOUND", "decision"));
    }
    let visibility = Visibility::new(ledger, d, k);
    let events: Vec<_> = ledger
        .events
        .values()
        .filter(|row| visibility.includes(row) && row.value.decision_key == decision_key)
        .map(|row| &row.value)
        .collect();
    let generation = events
        .iter()
        .filter(|event| event.epistemic_level != EpistemicLevel::Hearsay || event.generation == 1)
        .map(|event| event.generation)
        .max()
        .unwrap_or(1);
    let current: Vec<_> = events
        .iter()
        .copied()
        .filter(|event| event.generation == generation)
        .collect();
    let auth = authorization(&visibility, &current);
    let mut state = State {
        decision_key: decision_key.into(),
        generation,
        proposals: Vec::new(),
        approval: auth.terms.clone(),
        authority_evidence: auth
            .chain
            .iter()
            .map(|id| attribution(&visibility, id))
            .collect(),
        authorization: auth.status,
        executions: Vec::new(),
        discrepancies: Vec::new(),
        anchors: auth.anchors.iter().cloned().collect(),
    };
    if auth.status == Status::Contested {
        state.discrepancies.push(discrepancy(
            "contested_authorization",
            auth.heads,
            auth.anchors,
        ));
    }
    let closures = visibility.generation_tombstones(decision_key, generation);
    if !closures.is_empty() {
        state.authorization = Status::Closed;
        state.anchors.extend(
            closures
                .iter()
                .flat_map(|event| visibility.active_anchors(&event.event_id)),
        );
    }
    let mut executions = BTreeMap::<(Option<&str>, &str), Vec<AttestedTerms>>::new();
    for event in events {
        let hearsay = event.epistemic_level == EpistemicLevel::Hearsay;
        let unverified_decision = hearsay && matches!(event.payload, Payload::Decision { .. });
        if event.generation != generation && !(unverified_decision && event.generation > generation)
        {
            continue;
        }
        let anchors = visibility.active_anchors(&event.event_id);
        if anchors.is_empty() {
            continue;
        }
        match &event.payload {
            Payload::Proposal { terms } => state.proposals.push(attested(event, terms, anchors)),
            Payload::Decision { .. } if unverified_decision => {
                state.discrepancies.push(discrepancy(
                    "unverified_decision_claim",
                    [event.event_id.clone()],
                    anchors,
                ));
            }
            Payload::Execution {
                terms,
                occurrence_key,
            } => {
                if hearsay {
                    state.discrepancies.push(discrepancy(
                        "unverified_execution_claim",
                        [event.event_id.clone()],
                        anchors.iter().cloned(),
                    ));
                    state.executions.push(Execution {
                        occurrence_key: occurrence_key.clone(),
                        terms: None,
                        epistemic_level: event.epistemic_level,
                        receipts: vec![attested(event, terms, anchors)],
                    });
                    continue;
                }
                let key = (
                    occurrence_key.as_deref(),
                    if occurrence_key.is_some() {
                        ""
                    } else {
                        &event.event_id
                    },
                );
                let then = Visibility::new(ledger, event.effective_utc_us, k);
                let at_execution: Vec<_> = ledger
                    .events
                    .values()
                    .filter(|row| {
                        then.includes(row)
                            && row.value.decision_key == decision_key
                            && row.value.generation == generation
                    })
                    .map(|row| &row.value)
                    .collect();
                let permission = authorization(&then, &at_execution);
                if permission.status == Status::Paused
                    && then
                        .generation_tombstones(decision_key, generation)
                        .is_empty()
                {
                    let pause_anchors: Vec<_> = permission
                        .pauses
                        .iter()
                        .flat_map(|pause| then.active_anchors(pause))
                        .collect();
                    state.discrepancies.push(discrepancy(
                        "execution_during_pause",
                        permission
                            .pauses
                            .into_iter()
                            .chain([event.event_id.clone()]),
                        pause_anchors.into_iter().chain(anchors.iter().cloned()),
                    ));
                }
                executions
                    .entry(key)
                    .or_default()
                    .push(attested(event, terms, anchors));
            }
            Payload::Conflict { .. } => {
                let resolved = ledger.links.values().any(|row| {
                    row.seq <= k
                        && row.value.relation == Relation::Resolves
                        && row.value.target_id == event.event_id
                        && ledger.events[&row.value.event_id].value.epistemic_level
                            != EpistemicLevel::Hearsay
                        && visibility.includes(&ledger.events[&row.value.event_id])
                        && !visibility.active_anchors(&row.value.event_id).is_empty()
                });
                if !resolved {
                    state.discrepancies.push(discrepancy(
                        "registered_conflict",
                        [event.event_id.clone()],
                        anchors,
                    ));
                }
            }
            _ => {}
        }
    }
    for ((key, _), receipts) in executions {
        let first = &receipts[0].terms;
        let consistent = receipts.iter().all(|receipt| receipt.terms == *first);
        if !consistent {
            state.discrepancies.push(discrepancy(
                "conflicting_execution_receipts",
                receipts.iter().map(|r| r.event_id.clone()),
                receipts.iter().flat_map(|r| r.anchors.iter().cloned()),
            ));
        }
        state.executions.push(Execution {
            occurrence_key: key.map(str::to_owned),
            terms: consistent.then(|| first.clone()),
            epistemic_level: receipts
                .iter()
                .map(|receipt| receipt.epistemic_level)
                .min()
                .expect("nonempty receipts"),
            receipts,
        });
    }
    state.anchors.extend(
        state
            .proposals
            .iter()
            .flat_map(|claim| claim.anchors.iter().cloned()),
    );
    state
        .anchors
        .extend(state.executions.iter().flat_map(|execution| {
            execution
                .receipts
                .iter()
                .flat_map(|receipt| receipt.anchors.iter().cloned())
        }));
    state.anchors.extend(
        state
            .discrepancies
            .iter()
            .flat_map(|discrepancy| discrepancy.anchors.iter().cloned()),
    );
    for discrepancy in &mut state.discrepancies {
        discrepancy.events = discrepancy
            .event_ids
            .iter()
            .map(|id| attribution(&visibility, id))
            .collect();
    }
    state.anchors.sort();
    state.anchors.dedup();
    Ok(state)
}

fn attribution(view: &Visibility<'_>, id: &str) -> EventAttribution {
    let event = &view.ledger.events[id].value;
    EventAttribution {
        event_id: id.into(),
        epistemic_level: event.epistemic_level,
        actor: event.actor.clone(),
        anchors: view.active_anchors(id),
    }
}

fn attested(event: &Event, terms: &Terms, anchors: Vec<String>) -> AttestedTerms {
    AttestedTerms {
        event_id: event.event_id.clone(),
        claim_id: event.claim_id.clone().expect("validated terms event"),
        terms: terms.clone(),
        epistemic_level: event.epistemic_level,
        actor: event.actor.clone(),
        anchors,
    }
}

fn discrepancy(
    kind: &str,
    events: impl IntoIterator<Item = String>,
    anchors: impl IntoIterator<Item = String>,
) -> Discrepancy {
    Discrepancy {
        kind: kind.into(),
        event_ids: events
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        events: Vec::new(),
        anchors: anchors
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
    }
}

#[derive(Clone, Debug, Default)]
struct Authorization {
    status: Status,
    terms: Option<Terms>,
    heads: BTreeSet<String>,
    chain: BTreeSet<String>,
    anchors: BTreeSet<String>,
    pauses: BTreeSet<String>,
}

fn authorization(view: &Visibility<'_>, events: &[&Event]) -> Authorization {
    let decisions: BTreeMap<_, _> = events
        .iter()
        .filter(|event| {
            event.epistemic_level != EpistemicLevel::Hearsay
                && matches!(event.payload, Payload::Decision { .. })
        })
        .map(|event| (event.event_id.as_str(), *event))
        .collect();
    let mut parents = BTreeMap::new();
    let mut superseded = BTreeSet::new();
    for row in view.ledger.links.values() {
        let link = &row.value;
        if row.seq <= view.k
            && matches!(
                link.relation,
                Relation::Controls | Relation::Amends | Relation::Supersedes
            )
            && decisions.contains_key(link.event_id.as_str())
            && decisions.contains_key(link.target_id.as_str())
        {
            superseded.insert(link.target_id.as_str());
            if matches!(link.relation, Relation::Controls | Relation::Amends)
                || matches!(
                    decisions[link.event_id.as_str()].payload,
                    Payload::Decision {
                        terms: DecisionAction::Pause | DecisionAction::Resume
                    }
                )
            {
                parents.insert(link.event_id.as_str(), link.target_id.as_str());
            }
        }
    }
    let mut result = Authorization::default();
    let mut outcomes = BTreeMap::new();
    // Transaction order is causal order. Same-transaction event order is the order of the rows.
    for event in view.ledger.ordered_events(view.k) {
        if decisions.contains_key(event.event_id.as_str()) {
            let evidence = view.active_anchors(&event.event_id);
            let supported = !evidence.is_empty();
            let mut current = Authorization {
                heads: [event.event_id.clone()].into(),
                chain: [event.event_id.clone()].into(),
                anchors: evidence.into_iter().collect(),
                ..Authorization::default()
            };
            let prior = parents
                .get(event.event_id.as_str())
                .and_then(|id| outcomes.get(id))
                .cloned()
                .unwrap_or_else(Authorization::default);
            if let Payload::Decision { terms } = &event.payload {
                match terms {
                    DecisionAction::Approve { terms } | DecisionAction::Reopen { terms } => {
                        current.terms = Some(terms.clone());
                        current.status = Status::Active;
                    }
                    DecisionAction::Amend { terms } => {
                        current.terms = Some(terms.clone());
                        current.status = match prior.status {
                            Status::Paused | Status::Indeterminate | Status::Unsupported => {
                                prior.status
                            }
                            _ => Status::Active,
                        };
                        current.pauses = prior.pauses;
                        current.anchors.extend(prior.anchors);
                        current.chain.extend(prior.chain);
                    }
                    DecisionAction::Pause | DecisionAction::Resume => {
                        current.terms = prior.terms;
                        if matches!(terms, DecisionAction::Pause) {
                            current.status = Status::Paused;
                            current.pauses.insert(event.event_id.clone());
                        } else if current.terms.is_some()
                            && !matches!(prior.status, Status::Unsupported)
                        {
                            current.status = Status::Active;
                        } else {
                            current.status = Status::Unsupported;
                        }
                        current.anchors.extend(prior.anchors);
                        current.chain.extend(prior.chain);
                    }
                }
                if !supported {
                    current.status = if matches!(terms, DecisionAction::Pause) {
                        Status::Indeterminate
                    } else {
                        Status::Unsupported
                    };
                    if matches!(
                        terms,
                        DecisionAction::Approve { .. }
                            | DecisionAction::Amend { .. }
                            | DecisionAction::Reopen { .. }
                    ) {
                        current.terms = None;
                    }
                }
            }
            outcomes.insert(event.event_id.as_str(), current);
        }
    }
    for (id, outcome) in outcomes {
        if superseded.contains(id) {
            continue;
        }
        if result.heads.is_empty() {
            result = outcome;
            continue;
        }
        if result.status != outcome.status || result.terms != outcome.terms {
            result.status = Status::Contested;
            result.terms = None;
        }
        result.heads.extend(outcome.heads);
        result.chain.extend(outcome.chain);
        result.anchors.extend(outcome.anchors);
        result.pauses.extend(outcome.pauses);
    }
    result
}

pub struct Visibility<'a> {
    pub ledger: &'a Ledger,
    d: i64,
    k: u64,
    edge_tombstones: BTreeSet<(&'a str, &'a str)>,
    revision_tombstones: BTreeSet<&'a str>,
    anchors_by_revision: BTreeMap<&'a str, Vec<&'a Anchor>>,
    edges_by_anchor: BTreeMap<&'a str, Vec<&'a Stamped<Evidence>>>,
    closures: BTreeMap<&'a str, BTreeMap<u32, Vec<&'a Event>>>,
}

impl<'a> Visibility<'a> {
    pub fn new(ledger: &'a Ledger, d: i64, k: u64) -> Self {
        let mut view = Self {
            ledger,
            d,
            k,
            edge_tombstones: BTreeSet::new(),
            revision_tombstones: BTreeSet::new(),
            anchors_by_revision: BTreeMap::new(),
            edges_by_anchor: BTreeMap::new(),
            closures: BTreeMap::new(),
        };
        for row in ledger.anchors.values().filter(|row| row.seq <= k) {
            view.anchors_by_revision
                .entry(&row.value.revision_id)
                .or_default()
                .push(&row.value);
        }
        for row in ledger.evidence.values().filter(|r| r.seq <= k) {
            view.edges_by_anchor
                .entry(&row.value.anchor_id)
                .or_default()
                .push(row);
        }
        for row in ledger.events.values() {
            if !view.includes(row) || row.value.epistemic_level == EpistemicLevel::Hearsay {
                continue;
            }
            if let Payload::Retraction { target, .. } = &row.value.payload {
                match target {
                    Tombstone::EvidenceEdge {
                        event_id,
                        anchor_id,
                    } => {
                        view.edge_tombstones.insert((event_id, anchor_id));
                    }
                    Tombstone::SourceRevision { revision_id } => {
                        view.revision_tombstones.insert(revision_id);
                    }
                    Tombstone::DecisionGeneration {
                        decision_key,
                        generation,
                    } => {
                        view.closures
                            .entry(decision_key)
                            .or_default()
                            .entry(*generation)
                            .or_default()
                            .push(&row.value);
                    }
                }
            }
        }
        view
    }

    pub fn includes(&self, event: &Stamped<Event>) -> bool {
        event.seq <= self.k && event.value.effective_utc_us <= self.d
    }

    fn generation_tombstones(&self, key: &str, generation: u32) -> &[&'a Event] {
        self.closures
            .get(key)
            .and_then(|generations| generations.get(&generation))
            .map_or(&[], Vec::as_slice)
    }

    pub fn anchors_in_revision(&self, id: &str) -> &[&'a Anchor] {
        self.anchors_by_revision.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn revision_retracted(&self, revision_id: &str) -> bool {
        self.revision_tombstones.contains(revision_id)
    }

    fn edge_retracted(&self, event_id: &str, anchor_id: &str) -> bool {
        let revision = &self.ledger.anchors[anchor_id].value.revision_id;
        self.edge_tombstones.contains(&(event_id, anchor_id))
            || self.revision_retracted(revision)
            || self.ledger.forgotten(Some(revision), None, None).is_some()
    }

    /// Visible events with evidence referencing the specified anchor.
    pub fn anchor_events(
        &self,
        anchor_id: &str,
    ) -> impl Iterator<Item = (&Event, EvidenceRole)> + '_ {
        self.edges_by_anchor
            .get(anchor_id)
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let event = &self.ledger.events[&row.value.event_id];
                (self.includes(event)
                    && !matches!(event.value.payload, Payload::Retraction { .. })
                    && self
                        .generation_tombstones(&event.value.decision_key, event.value.generation)
                        .is_empty()
                    && !self.edge_retracted(&event.value.event_id, &row.value.anchor_id))
                .then_some((&event.value, row.value.role))
            })
    }

    pub fn active_anchors(&self, event_id: &str) -> Vec<String> {
        self.ledger
            .evidence
            .range((event_id.to_owned(), String::new(), EvidenceRole::Primary)..)
            .take_while(|((id, _, _), _)| id == event_id)
            .map(|(_, row)| row)
            .filter(|row| {
                row.seq <= self.k
                    && row.value.role != EvidenceRole::Counter
                    && !self.edge_retracted(event_id, &row.value.anchor_id)
            })
            .map(|row| row.value.anchor_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub fn anchor_visibility(&self, anchor: &Anchor) -> (bool, bool) {
        if self
            .ledger
            .forgotten(Some(&anchor.revision_id), None, None)
            .is_some()
        {
            return (false, false);
        }
        if self.revision_retracted(&anchor.revision_id) {
            return (false, true);
        }
        let mut linked = false;
        let mut visible = false;
        let mut retracted = false;
        for row in self
            .edges_by_anchor
            .get(anchor.anchor_id.as_str())
            .into_iter()
            .flatten()
        {
            linked = true;
            let event = &self.ledger.events[&row.value.event_id];
            let closed = !self
                .generation_tombstones(&event.value.decision_key, event.value.generation)
                .is_empty();
            let revoked = closed || self.edge_retracted(&event.value.event_id, &anchor.anchor_id);
            retracted |= revoked;
            visible |= self.includes(event) && !revoked;
        }
        (!linked || visible, retracted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(key: &str) -> Terms {
        Terms::Statement {
            key: key.into(),
            summary: key.into(),
            attributes: BTreeMap::new(),
        }
    }

    fn decision(key: &str) -> Payload {
        Payload::Decision {
            terms: DecisionAction::Approve { terms: terms(key) },
        }
    }

    fn reduce(events: Vec<(Payload, EpistemicLevel)>) -> State {
        let ledger = Ledger::new(StoreMeta {
            store_id: "00000000-0000-4000-8000-000000000000".into(),
            schema_version: SCHEMA_VERSION,
            created_utc_us: 0,
        })
        .unwrap();
        let raw = b"Synthetic evidence".to_vec();
        let digest = sha256(&raw);
        let mut rows = vec![
            Row::Source(Source {
                source_id: "s".into(),
                namespace: "synthetic".into(),
                upstream_object_id: "s".into(),
            }),
            Row::Blob(Blob {
                sha256: digest.clone(),
                byte_len: raw.len(),
            }),
            Row::Revision(Revision {
                revision_id: "r".into(),
                source_id: "s".into(),
                upstream_version: None,
                blob_sha256: digest.clone(),
                media_type: "text/plain".into(),
                parent_revision_id: None,
            }),
            Row::Anchor(Anchor {
                anchor_id: "a".into(),
                revision_id: "r".into(),
                start_byte: 0,
                end_byte: raw.len(),
                quote_sha256: digest.clone(),
            }),
            Row::Decision(Decision {
                decision_key: "d".into(),
                title: "Survey".into(),
                topic_key: "t".into(),
            }),
        ];
        for (index, (payload, epistemic_level)) in events.into_iter().enumerate() {
            let facet = if matches!(payload, Payload::Execution { .. }) {
                Facet::Execution
            } else {
                Facet::Approval
            };
            let id = format!("event-{index}");
            rows.extend([
                Row::Claim(Claim {
                    claim_id: id.clone(),
                    decision_key: "d".into(),
                    generation: 1,
                    facet,
                    subject_key: "survey-mode".into(),
                }),
                Row::Event(Event {
                    event_id: id.clone(),
                    decision_key: "d".into(),
                    generation: 1,
                    claim_id: Some(id.clone()),
                    effective_utc_us: 5,
                    payload,
                    epistemic_level,
                    actor: None,
                }),
                Row::Evidence(Evidence {
                    event_id: id,
                    anchor_id: "a".into(),
                    role: EvidenceRole::Primary,
                }),
            ]);
        }
        let tx = ledger.next_transaction(10, rows).unwrap();
        let ledger = ledger
            .validated_append(tx, &BTreeMap::from([(digest, raw)]))
            .unwrap();
        as_of(&ledger, "d", 5, 1).unwrap()
    }

    #[test]
    fn independent_statement_heads_are_contested_at_the_same_valid_time() {
        let state = reduce(vec![
            (decision("radar"), EpistemicLevel::FormalEvidence),
            (decision("imaging"), EpistemicLevel::Attributed),
        ]);
        assert_eq!(state.authorization, Status::Contested);
        assert_eq!(state.approval, None);
        assert_eq!(state.discrepancies[0].kind, "contested_authorization");
        assert_eq!(state.discrepancies[0].event_ids, ["event-0", "event-1"]);
    }

    #[test]
    fn hearsay_approval_has_evidence_but_no_authority() {
        let state = reduce(vec![(decision("radar"), EpistemicLevel::Hearsay)]);
        assert_eq!(state.authorization, Status::None);
        assert_eq!(state.approval, None);
        assert_eq!(state.discrepancies[0].kind, "unverified_decision_claim");
        assert_eq!(state.discrepancies[0].anchors, ["a"]);
    }

    #[test]
    fn hearsay_execution_does_not_count_as_a_verified_occurrence() {
        let execution = || Payload::Execution {
            terms: terms("radar"),
            occurrence_key: Some("orbit".into()),
        };
        let state = reduce(vec![
            (execution(), EpistemicLevel::Hearsay),
            (execution(), EpistemicLevel::FormalEvidence),
        ]);
        assert_eq!(state.executions.len(), 2);
        assert_eq!(state.executions[0].terms, None);
        assert_eq!(state.executions[1].terms, Some(terms("radar")));
        assert_eq!(state.executions[0].receipts[0].anchors, ["a"]);
        assert_eq!(state.discrepancies[0].kind, "unverified_execution_claim");
        assert_eq!(state.discrepancies[0].anchors, ["a"]);
    }
}
