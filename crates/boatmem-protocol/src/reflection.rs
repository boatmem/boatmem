use crate::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ObservationKind {
    LongTermInstruction,
    Preference,
    Relationship,
    Pattern,
    StageNarrative,
    RiskHypothesis,
    SkillCandidate,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ObservationStatus {
    Active,
    Retracted,
    Invalidated,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ObservationMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epistemic_level: Option<ObservationLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concept_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alias_tags: Vec<String>,
    /// Equality commitments retained when a derived envelope protects the raw concepts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub concept_hashes: Vec<String>,
    #[serde(
        default,
        with = "integer::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub expires_utc_us: Option<i64>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ObservationLevel {
    Attributed,
    Inferred,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    #[serde(flatten)]
    pub metadata: ObservationMetadata,
    pub observation_id: String,
    pub target_key: String,
    pub kind: ObservationKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_blob_sha256: Option<String>,
    pub summary: String,
    pub counterexamples: Vec<String>,
    pub independent_event_count: u32,
    #[serde(default, with = "integer::optional")]
    pub span_from_utc_us: Option<i64>,
    #[serde(default, with = "integer::optional")]
    pub span_to_utc_us: Option<i64>,
    pub scope: String,
    pub model_version: String,
    pub ruleset_version: String,
    pub status: ObservationStatus,
    #[serde(default)]
    pub rejection_signature: String,
}

pub fn normalized_concept(key: &str) -> String {
    key.split(|c: char| c.is_whitespace() || matches!(c, '-' | '_'))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_")
        .to_lowercase()
}

pub fn concept_hash(key: &str) -> String {
    sha256(normalized_concept(key).as_bytes())
}

impl Observation {
    pub const MAX_SUMMARY_BYTES: usize = 16 * 1024;

    /// Exclude generated prose and the observation ID so a retry can use different wording.
    pub fn signature<'a>(
        &self,
        inputs: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<String> {
        let sorted = inputs.into_iter().collect::<BTreeSet<_>>();
        Ok(sha256(&canonical(&(
            &self.target_key,
            self.kind,
            &self.scope,
            sorted,
        ))?))
    }

    pub fn concept_keys(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.target_key)
            .chain(&self.metadata.concept_id)
            .chain(&self.metadata.alias_tags)
    }
    pub fn matches_concept(&self, token: &str) -> bool {
        self.metadata.concept_hashes.iter().any(|h| h == token)
            || self
                .concept_keys()
                .any(|key| concept_hash(key) == token || sha256(key.as_bytes()) == token)
    }
    pub fn validate(&self) -> Result<()> {
        require(
            match self.kind {
                ObservationKind::LongTermInstruction => {
                    self.metadata.epistemic_level == Some(ObservationLevel::Attributed)
                }
                ObservationKind::Preference | ObservationKind::Pattern => {
                    self.metadata.epistemic_level != Some(ObservationLevel::Attributed)
                }
                _ => true,
            },
            "invalid observation epistemic level",
        )?;
        require(
            [
                &self.observation_id,
                &self.target_key,
                &self.scope,
                &self.summary,
                &self.model_version,
                &self.ruleset_version,
            ]
            .iter()
            .all(|s| !s.trim().is_empty())
                && self.summary.len() <= Self::MAX_SUMMARY_BYTES
                && self.independent_event_count > 0
                && self
                    .span_from_utc_us
                    .zip(self.span_to_utc_us)
                    .is_none_or(|(from, to)| from <= to)
                && self.status == ObservationStatus::Active
                && is_digest(&self.rejection_signature),
            "invalid active observation, evidence count, span, or provenance",
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CaseSkillKind {
    Case,
    Skill,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CaseSkill {
    pub item_id: String,
    pub record_kind: CaseSkillKind,
    pub preconditions: Vec<String>,
    pub counterexamples: Vec<String>,
    pub verification_receipt: serde_json::Value,
    pub source_case_ids: Vec<String>,
    pub version: u32,
}

impl Ledger {
    pub(crate) fn add_observation(&mut self, value: &Observation, seq: u64) -> Result<()> {
        value.validate()?;
        if let Some(rule) = self.forget_rules.values().find(|r| {
            r.value.target_kind == "concept_deny" && value.matches_concept(&r.value.target_key)
        }) {
            return Err(error("REJECTED_OBSERVATION", &rule.value.forget_id));
        }
        if let Some(id) = self
            .rejected_observation_signatures
            .get(&value.rejection_signature)
        {
            return Err(error("REJECTED_OBSERVATION", id));
        }
        let first_key = (
            "observation".into(),
            value.observation_id.clone(),
            String::new(),
            String::new(),
        );
        require(
            !self
                .derivation_inputs
                .range(first_key..)
                .next()
                .is_some_and(|((kind, id, _, _), row)| {
                    kind == "observation" && id == &value.observation_id && row.seq < seq
                }),
            "observation ID already has legacy lineage",
        )?;
        ledger::insert(
            &mut self.observations,
            value.observation_id.clone(),
            value,
            seq,
        )
    }

    pub(crate) fn apply_observation_rule(&mut self, rule: &ForgetRule) -> Result<()> {
        let Some(row) = self.observations.get_mut(&rule.target_key) else {
            // A cold restore can predate the observation whose signature the owner rejected.
            let ("observation_reject", Some(fingerprint)) =
                (rule.mode.as_str(), &rule.fingerprint_sha256)
            else {
                return Err(error("NOT_FOUND", "observation"));
            };
            require(
                rule.authority == "owner",
                "rejecting a missing observation requires owner authority",
            )?;
            self.rejected_observation_signatures
                .insert(fingerprint.clone(), rule.forget_id.clone());
            return Ok(());
        };
        let observation = &mut row.value;
        if rule.mode == "observation_reject" {
            if observation.status == ObservationStatus::Invalidated {
                return Err(error("FORGOTTEN", &rule.target_key));
            }
            let signature = &observation.rejection_signature;
            require(
                rule.fingerprint_sha256
                    .as_ref()
                    .is_none_or(|fingerprint| fingerprint == signature),
                "rejection fingerprint differs from observation signature",
            )?;
            self.rejected_observation_signatures
                .insert(signature.clone(), rule.forget_id.clone());
            observation.status = ObservationStatus::Retracted;
        }
        Ok(())
    }

    pub fn block_observation(&mut self, id: String, forget_id: String) {
        if let Some(observation) = self.observations.get_mut(&id) {
            observation.value.status = ObservationStatus::Invalidated;
            self.forgotten_observations.insert(id, forget_id);
        }
    }

    pub(crate) fn add_case_skill(&mut self, record: &CaseSkill, seq: u64) -> Result<()> {
        let item = &self.require_memory(&record.item_id)?.value;
        let skill = record.record_kind == CaseSkillKind::Skill;
        let receipt = record.verification_receipt.as_object();
        require(
            matches!(
                (item.kind, record.record_kind),
                (MemoryKind::Case, CaseSkillKind::Case) | (MemoryKind::Skill, CaseSkillKind::Skill)
            ) && record.version > 0
                && receipt.is_some()
                && (!skill
                    || (!record.source_case_ids.is_empty()
                        && receipt.is_some_and(|object| !object.is_empty()))),
            "invalid case or skill metadata and verification receipt",
        )?;
        let mut sources = BTreeSet::new();
        for id in &record.source_case_ids {
            let source = self.require_memory(id)?;
            require(
                id != &record.item_id
                    && source.value.kind == MemoryKind::Case
                    && sources.insert(id),
                "source cases must reference distinct prior or same-transaction cases",
            )?;
            if skill {
                self.add_memory_input(&record.item_id, "memory_item", id, source.seq, seq);
            }
        }
        ledger::insert(&mut self.case_skills, record.item_id.clone(), record, seq)
    }

    pub(crate) fn validate_skill_replacement(&self, edge: &MemoryEdge) -> Result<()> {
        if edge.edge_kind == MemoryEdgeKind::EvolvesReplaces
            && self
                .memory_items
                .get(&edge.from_id)
                .is_some_and(|row| row.value.kind == MemoryKind::Skill)
            && let Some(old) = self.case_skills.get(&edge.to_id)
            && old.value.record_kind == CaseSkillKind::Skill
        {
            require(
                self.case_skills
                    .get(&edge.from_id)
                    .is_some_and(|new| new.value.version > old.value.version),
                "a replacement skill must strictly increase the version",
            )?;
        }
        Ok(())
    }

    pub(crate) fn validate_observation_inputs(&self, tx: &Transaction) -> Result<()> {
        let mut inputs = BTreeMap::<&str, Vec<&DerivationInput>>::new();
        for row in &tx.rows {
            if let Row::DerivationInput(edge) = row
                && edge.derived_kind == "observation"
                && let Some(observation) = self.observations.get(&edge.derived_id)
            {
                require(
                    observation.seq == tx.tx_seq,
                    "observation lineage is immutable",
                )?;
                inputs.entry(&edge.derived_id).or_default().push(edge);
            }
        }
        for row in &tx.rows {
            if let Row::Observation(observation) = row {
                let edges = inputs
                    .remove(observation.observation_id.as_str())
                    .unwrap_or_default();
                if observation.kind == ObservationKind::LongTermInstruction {
                    require(
                        edges
                            .iter()
                            .any(|e| matches!(e.input_kind.as_str(), "occurrence" | "anchor")),
                        "instruction requires verbatim lineage",
                    )?;
                }
                let count = self.observation_event_count(&edges)?;
                require(
                    count == observation.independent_event_count as usize,
                    "observation must cite its distinct backing evidence in the same transaction",
                )?;
            }
        }
        Ok(())
    }

    // Occurrences identify an event by its record ID. Unstructured source references
    // deduplicate by content, including when an occurrence already cites that exact quote.
    fn observation_event_count(&self, edges: &[&DerivationInput]) -> Result<usize> {
        let mut records = BTreeSet::new();
        let mut occurrence_quotes = BTreeSet::new();
        let mut source_quotes = BTreeSet::new();
        let mut memory = BTreeSet::new();
        for edge in edges {
            let id = &edge.input_id;
            let missing = || error("NOT_FOUND", "observation evidence input");
            let (seq, revision, occurrence, digest) = match edge.input_kind.as_str() {
                "source_revision" => {
                    let row = self.revisions.get(id).ok_or_else(missing)?;
                    source_quotes.insert(row.value.blob_sha256.as_str());
                    (
                        row.seq,
                        Some(id.as_str()),
                        None,
                        Some(row.value.blob_sha256.as_str()),
                    )
                }
                "anchor" => {
                    let row = self.anchors.get(id).ok_or_else(missing)?;
                    source_quotes.insert(row.value.quote_sha256.as_str());
                    (
                        row.seq,
                        Some(row.value.revision_id.as_str()),
                        None,
                        Some(row.value.quote_sha256.as_str()),
                    )
                }
                "occurrence" => {
                    let row = self.record_occurrences.get(id).ok_or_else(missing)?;
                    records.insert(row.value.record_id.as_str());
                    occurrence_quotes.insert(row.value.quote_sha256.as_str());
                    (
                        row.seq,
                        Some(row.value.revision_id.as_str()),
                        Some(id.as_str()),
                        Some(row.value.quote_sha256.as_str()),
                    )
                }
                "memory_item" => {
                    let row = self.require_memory(id)?;
                    memory.insert(id);
                    (row.seq, None, None, None)
                }
                _ => {
                    return Err(error(
                        "INVALID_RECORD",
                        "unsupported observation input kind",
                    ));
                }
            };
            if let Some(rule) = self.forgotten(revision, occurrence, digest) {
                return Err(error("FORGOTTEN", &rule.forget_id));
            }
            require(
                edge.input_seq == seq,
                "observation input sequence differs from its canonical input",
            )?;
        }
        Ok(records.len() + source_quotes.difference(&occurrence_quotes).count() + memory.len())
    }
}
