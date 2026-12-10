use crate::*;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Person,
    Organization,
    Project,
    Other,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum IdentityGrade {
    Confirmed,
    SourceReported,
    Inferred,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum EntityRole {
    Mentioned,
    Speaker,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EntityRef {
    pub entity_id: String,
    pub kind: EntityKind,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EntityAlias {
    pub alias_id: String,
    pub entity_id: String,
    pub alias_text: String,
    pub scope: String,
    pub identity_grade: IdentityGrade,
    pub basis_anchor_id: Option<String>,
    #[serde(with = "integer")]
    pub effective_from_utc_us: i64,
    #[serde(default, with = "integer::optional")]
    pub effective_to_utc_us: Option<i64>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OccurrenceEntity {
    pub binding_id: String,
    pub occurrence_id: String,
    pub entity_id: String,
    pub role: EntityRole,
    pub identity_grade: IdentityGrade,
    pub span_anchor_id: String,
    #[serde(default)]
    pub basis_anchor_ids: Vec<String>,
    #[serde(with = "integer")]
    pub effective_from_utc_us: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum EntityAssertionTarget {
    Alias { alias_id: String },
    Binding { binding_id: String },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EntityAssertionRetraction {
    pub retraction_id: String,
    pub target_kind: EntityAssertionTarget,
    #[serde(with = "integer")]
    pub effective_utc_us: i64,
    pub reason: String,
    pub basis_anchor_id: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CandidateSnooze {
    pub snooze_id: String,
    pub candidate_id: String,
    pub candidate_digest: String,
    pub reviewer: String,
    #[serde(with = "integer")]
    pub until_utc_us: i64,
    #[serde(with = "integer")]
    pub expected_head_seq: u64,
    pub rationale: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReviewSummary {
    pub change_kind: String,
    pub before_anchor_ids: Vec<String>,
    pub after_anchor_ids: Vec<String>,
    pub gaps: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CandidatePayload {
    #[serde(flatten)]
    pub base: CandidateInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_summary: Option<ReviewSummary>,
    /// Original occurrence for each resolved staged anchor.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub occurrence_sources: BTreeMap<String, String>,
}
impl std::ops::Deref for CandidatePayload {
    type Target = CandidateInput;
    fn deref(&self) -> &CandidateInput {
        &self.base
    }
}
impl RecordOccurrence {
    pub fn contains_anchor(&self, a: &Anchor) -> bool {
        self.revision_id == a.revision_id
            && self.start_byte <= a.start_byte
            && a.end_byte <= self.end_byte
    }
}
pub fn require_v4(meta: &StoreMeta) -> Result<()> {
    if meta.schema_version < 4 {
        Err(error("SCHEMA_VERSION", "this operation requires schema v4"))
    } else {
        Ok(())
    }
}

/// Visibility of source coordinates, including evidence edges on overlapping anchors.
type SpanStatus<'a> = (usize, usize, Option<&'a str>);
pub struct EvidenceView<'a> {
    revision_reasons: BTreeMap<&'a str, &'a str>,
    alias_reasons: BTreeMap<&'a str, &'a EntityAssertionRetraction>,
    binding_reasons: BTreeMap<&'a str, &'a EntityAssertionRetraction>,
    spans: BTreeMap<&'a str, Vec<SpanStatus<'a>>>,
    pub ledger: &'a Ledger,
    pub visibility: Visibility<'a>,
    pub d: i64,
    pub k: u64,
}
impl<'a> EvidenceView<'a> {
    pub fn new(ledger: &'a Ledger, d: i64, k: u64) -> Self {
        let visibility = Visibility::new(ledger, d, k);
        let mut withdrawn = BTreeMap::new();
        let mut revision_reasons = BTreeMap::new();
        let mut closures = BTreeMap::new();
        for e in ledger.events.values().filter(|e| {
            visibility.includes(e) && e.value.epistemic_level != EpistemicLevel::Hearsay
        }) {
            if let Payload::Retraction { target, reason, .. } = &e.value.payload {
                match target {
                    Tombstone::SourceRevision { revision_id } => {
                        revision_reasons.insert(revision_id.as_str(), reason.as_str());
                    }
                    Tombstone::EvidenceEdge { anchor_id, .. } => {
                        withdrawn.insert(anchor_id.as_str(), (&e.value.event_id, reason.as_str()));
                    }
                    Tombstone::DecisionGeneration {
                        decision_key,
                        generation,
                    } => {
                        closures.insert(
                            (decision_key.as_str(), *generation),
                            (&e.value.event_id, reason.as_str()),
                        );
                    }
                }
            }
        }
        for edge in ledger.evidence.values().filter(|row| row.seq <= k) {
            let event = &ledger.events[&edge.value.event_id].value;
            if let Some(reason) = closures.get(&(event.decision_key.as_str(), event.generation)) {
                let entry = withdrawn
                    .entry(edge.value.anchor_id.as_str())
                    .or_insert(*reason);
                *entry = (*entry).max(*reason);
            }
        }
        let mut alias_reasons = BTreeMap::new();
        let mut binding_reasons = BTreeMap::new();
        for row in ledger
            .entity_retractions
            .values()
            .filter(|row| row.seq <= k && row.value.effective_utc_us <= d)
        {
            let (target, id) = match &row.value.target_kind {
                EntityAssertionTarget::Alias { alias_id } => {
                    (&mut alias_reasons, alias_id.as_str())
                }
                EntityAssertionTarget::Binding { binding_id } => {
                    (&mut binding_reasons, binding_id.as_str())
                }
            };
            let current = target.entry(id).or_insert(row);
            if (row.seq, &row.value.retraction_id) < (current.seq, &current.value.retraction_id) {
                *current = row;
            }
        }
        let mut spans: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for a in ledger.anchors.values().filter(|a| a.seq <= k) {
            let a = &a.value;
            let reason = withdrawn
                .get(a.anchor_id.as_str())
                .map(|(_, reason)| *reason);
            if reason.is_some() || !visibility.anchor_visibility(a).0 {
                spans.entry(a.revision_id.as_str()).or_default().push((
                    a.start_byte,
                    a.end_byte,
                    reason,
                ));
            }
        }
        Self {
            ledger,
            visibility,
            d,
            k,
            revision_reasons,
            alias_reasons: alias_reasons
                .into_iter()
                .map(|(id, r)| (id, &r.value))
                .collect(),
            binding_reasons: binding_reasons
                .into_iter()
                .map(|(id, r)| (id, &r.value))
                .collect(),
            spans,
        }
    }
    pub fn span(&self, revision: &str, start: usize, end: usize) -> (bool, Option<&'a str>) {
        if let Some(reason) = self.revision_reasons.get(revision) {
            return (false, Some(*reason));
        }
        let mut visible = true;
        for &(lo, hi, reason) in self.spans.get(revision).into_iter().flatten() {
            if lo < end && start < hi {
                visible = false;
                if reason.is_some() {
                    return (false, reason);
                }
            }
        }
        (visible, None)
    }
    pub fn anchor(&self, id: &str) -> (bool, Option<&'a str>) {
        self.ledger
            .anchors
            .get(id)
            .filter(|a| a.seq <= self.k)
            .map_or((false, None), |a| {
                self.span(&a.value.revision_id, a.value.start_byte, a.value.end_byte)
            })
    }
    pub fn binding(&self, b: &OccurrenceEntity) -> (bool, Option<&'a str>) {
        let o = &self.ledger.record_occurrences[&b.occurrence_id].value;
        if b.effective_from_utc_us > self.d || o.observed_utc_us.is_some_and(|d| d > self.d) {
            return (false, None);
        }
        if let Some(r) = self.binding_reasons.get(b.binding_id.as_str()) {
            return (false, Some(&r.reason));
        }
        let mut status = self.span(&o.revision_id, o.start_byte, o.end_byte);
        for id in &b.basis_anchor_ids {
            let (visible, reason) = self.anchor(id);
            status.0 &= visible;
            status.1 = status.1.or(reason);
        }
        status
    }
    pub fn aliases(&self, id: &str) -> Vec<&'a EntityAlias> {
        self.visible_aliases(
            self.ledger
                .entity_aliases
                .values()
                .filter(|a| a.seq <= self.k && a.value.entity_id == id)
                .map(|a| &a.value),
        )
    }
    pub fn visible_aliases(
        &self,
        entries: impl Iterator<Item = &'a EntityAlias>,
    ) -> Vec<&'a EntityAlias> {
        let mut aliases: Vec<_> = entries
            .filter(|v| {
                v.effective_from_utc_us <= self.d
                    && v.effective_to_utc_us.is_none_or(|end| self.d < end)
                    && v.basis_anchor_id
                        .as_ref()
                        .is_none_or(|id| self.anchor(id).0)
                    && !self.alias_reasons.contains_key(v.alias_id.as_str())
            })
            .collect();
        aliases.sort_by_key(|a| {
            (
                a.identity_grade,
                std::cmp::Reverse(a.effective_from_utc_us),
                &a.alias_id,
            )
        });
        aliases
    }
    pub fn stale_evidence(&self, c: &Candidate) -> Vec<String> {
        let mut stale = std::collections::BTreeSet::new();
        for a in c.input.rows.iter().filter_map(|r| match r {
            Row::Anchor(a) => Some(a),
            Row::Evidence(e) => self.ledger.anchors.get(&e.anchor_id).map(|a| &a.value),
            _ => None,
        }) {
            if self
                .ledger
                .forgotten(Some(&a.revision_id), None, None)
                .is_some()
                || self
                    .span(&a.revision_id, a.start_byte, a.end_byte)
                    .1
                    .is_some()
            {
                stale.insert(a.anchor_id.clone());
            }
        }
        for (anchor, id) in &c.input.occurrence_sources {
            let o = &self.ledger.record_occurrences[id].value;
            if self
                .ledger
                .forgotten(Some(&o.revision_id), Some(id), Some(&o.quote_sha256))
                .is_some()
                || self
                    .span(&o.revision_id, o.start_byte, o.end_byte)
                    .1
                    .is_some()
            {
                stale.insert(anchor.clone());
            }
        }
        if let Some(summary) = &c.input.review_summary {
            for id in summary
                .before_anchor_ids
                .iter()
                .chain(&summary.after_anchor_ids)
            {
                let forgotten = self.ledger.anchors.get(id).is_some_and(|a| {
                    self.ledger
                        .forgotten(Some(&a.value.revision_id), None, None)
                        .is_some()
                });
                if forgotten || self.anchor(id).1.is_some() {
                    stale.insert(id.clone());
                }
            }
        }
        stale.into_iter().collect()
    }
}
impl Ledger {
    pub fn snoozed_until(&self, id: &str, at: i64) -> Option<i64> {
        self.candidate_snoozes
            .values()
            .filter(|s| s.value.candidate_id == id)
            .max_by_key(|s| s.seq)
            .map(|s| s.value.until_utc_us)
            .filter(|u| *u > at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_snooze_round_trips_large_microsecond_and_sequence_values() {
        let row = Row::CandidateSnooze(CandidateSnooze {
            snooze_id: "s".into(),
            candidate_id: "c".into(),
            candidate_digest: GENESIS.into(),
            reviewer: "reviewer".into(),
            until_utc_us: i64::MAX,
            expected_head_seq: u64::MAX,
            rationale: None,
        });
        let wire = canonical(&row).unwrap();
        let v: serde_json::Value = strict_json(&wire).unwrap();
        assert_eq!(v["record"]["expected_head_seq"], u64::MAX.to_string());
        assert_eq!(v["record"]["until_utc_us"], i64::MAX.to_string());
        assert_eq!(strict_json::<Row>(&wire).unwrap(), row);
    }
}
