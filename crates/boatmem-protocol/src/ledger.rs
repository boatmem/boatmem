use crate::*;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StoreMeta {
    pub store_id: String,
    pub schema_version: u32,
    #[serde(with = "integer")]
    pub created_utc_us: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub source_id: String,
    pub namespace: String,
    pub upstream_object_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Blob {
    pub sha256: String,
    pub byte_len: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub revision_id: String,
    pub source_id: String,
    pub upstream_version: Option<String>,
    pub blob_sha256: String,
    pub media_type: String,
    pub parent_revision_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub anchor_id: String,
    pub revision_id: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub quote_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub decision_key: String,
    pub title: String,
    pub topic_key: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Facet {
    Proposal,
    Approval,
    Execution,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub claim_id: String,
    pub decision_key: String,
    pub generation: u32,
    pub facet: Facet,
    pub subject_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Quantity {
    #[serde(with = "integer")]
    pub value: i64,
    pub unit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "term_kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Terms {
    Quantity {
        quantity: Quantity,
    },
    Statement {
        key: String,
        summary: String,
        #[serde(default)]
        attributes: BTreeMap<String, String>,
    },
}

impl Terms {
    pub fn quantity(&self) -> Option<&Quantity> {
        match self {
            Self::Quantity { quantity } => Some(quantity),
            Self::Statement { .. } => None,
        }
    }
}

impl From<Quantity> for Terms {
    fn from(quantity: Quantity) -> Self {
        Self::Quantity { quantity }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum DecisionAction {
    Approve { terms: Terms },
    Amend { terms: Terms },
    Pause,
    Resume,
    Reopen { terms: Terms },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "target_kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Tombstone {
    EvidenceEdge {
        event_id: String,
        anchor_id: String,
    },
    SourceRevision {
        revision_id: String,
    },
    DecisionGeneration {
        decision_key: String,
        generation: u32,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Payload {
    Proposal {
        terms: Terms,
    },
    Decision {
        terms: DecisionAction,
    },
    Execution {
        terms: Terms,
        occurrence_key: Option<String>,
    },
    Conflict {
        reason: String,
    },
    Ruling {
        reviewer: String,
        rationale: String,
        scope: String,
        candidate_ids: Vec<String>,
    },
    Retraction {
        target: Tombstone,
        reason: String,
        authority: String,
    },
}

impl Payload {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Proposal { .. } => "proposal",
            Self::Decision { .. } => "decision",
            Self::Execution { .. } => "execution",
            Self::Conflict { .. } => "conflict",
            Self::Ruling { .. } => "ruling",
            Self::Retraction { .. } => "retraction",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicLevel {
    Hearsay,
    Attributed,
    #[default]
    FormalEvidence,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub event_id: String,
    pub decision_key: String,
    pub generation: u32,
    pub claim_id: Option<String>,
    #[serde(with = "integer")]
    pub effective_utc_us: i64,
    pub payload: Payload,
    #[serde(default)]
    pub epistemic_level: EpistemicLevel,
    pub actor: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceRole {
    Primary,
    Supporting,
    Counter,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub event_id: String,
    pub anchor_id: String,
    pub role: EvidenceRole,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    Supersedes,
    Resolves,
    Reopens,
    Amends,
    Controls,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub event_id: String,
    pub relation: Relation,
    pub target_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ImportResult {
    pub source_id: String,
    pub revision_id: String,
    pub blob_sha256: String,
    #[serde(with = "integer")]
    pub tx_seq: u64,
}

#[derive(Serialize)]
pub struct ImportRequest<'a> {
    pub namespace: &'a str,
    pub upstream_object_id: &'a str,
    pub upstream_version: &'a Option<String>,
    pub media_type: &'a str,
    pub parent_revision_id: &'a Option<String>,
    pub blob_sha256: &'a str,
    pub extra_rows: &'a [Row],
}

impl ImportRequest<'_> {
    pub fn digest(&self) -> Result<String> {
        Ok(sha256(&canonical(self)?))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub producer_namespace: String,
    pub idempotency_key: String,
    pub request_sha256: String,
    pub result: ImportResult,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct QuoteAnchor {
    pub anchor_id: String,
    pub revision_id: String,
    pub exact_quote: String,
    pub occurrence_index: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CandidateInput {
    pub producer_namespace: String,
    pub idempotency_key: String,
    pub target_decision_key: Option<String>,
    #[serde(default)]
    pub rows: Vec<Row>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quote_anchors: Vec<QuoteAnchor>,
    #[serde(default)]
    pub blobs: BTreeMap<String, Vec<u8>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub candidate_id: String,
    pub payload_sha256: String,
    pub input: CandidatePayload,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewAction {
    Approve,
    Reject,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReviewInput {
    pub candidate_id: String,
    pub reviewer: String,
    pub action: ReviewAction,
    pub reviewed_payload_sha256: String,
    pub expected_target_head: Option<String>,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub review_id: String,
    pub input: ReviewInput,
    pub resulting_tx_seq: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoverageStatus {
    Complete,
    Partial,
    Missing,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CoverageRecord {
    pub coverage_id: String,
    pub topic_key: String,
    pub source_scope: String,
    #[serde(with = "integer")]
    pub expected_from_utc_us: i64,
    #[serde(with = "integer")]
    pub expected_to_utc_us: i64,
    #[serde(default, with = "integer::optional")]
    pub covered_through_utc_us: Option<i64>,
    pub status: CoverageStatus,
    pub receipt: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RecordOccurrence {
    pub occurrence_id: String,
    pub record_id: String,
    pub revision_id: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub quote_sha256: String,
    pub source_kind: String,
    pub topics: Vec<String>,
    #[serde(default, with = "integer::optional")]
    pub observed_utc_us: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_precision: Option<DatePrecision>,
    pub speaker: Option<String>,
    pub stance: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScopeSeal {
    #[serde(with = "integer")]
    pub parent_seq: u64,
    pub parent_root: String,
    #[serde(with = "integer")]
    pub valid_at_utc_us: i64,
    pub topic_key: String,
    pub topic_spec_sha256: String,
    pub policy_sha256: String,
    pub inputs_sha256: String,
    pub manifest_sha256: String,
    pub dossier_sha256: String,
    pub ruleset_version: u32,
    pub renderer_version: u32,
    pub disclosure_mode: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "table",
    content = "record",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Row {
    Source(Source),
    Blob(Blob),
    ErasableBlob(ErasableBlob),
    ForgetRule(ForgetRule),
    ForgetReceipt(ForgetReceipt),
    DerivationInput(DerivationInput),
    MemoryItem(MemoryItem),
    Observation(Observation),
    CaseSkill(CaseSkill),
    ItemEvidence(ItemEvidence),
    Commitment(Commitment),
    CommitmentUpdate(CommitmentUpdate),
    MemoryEdge(MemoryEdge),
    Revision(Revision),
    Anchor(Anchor),
    Decision(Decision),
    Claim(Claim),
    Event(Event),
    Evidence(Evidence),
    Link(Link),
    Receipt(Receipt),
    Candidate(Candidate),
    Review(Review),
    Coverage(CoverageRecord),
    RecordOccurrence(RecordOccurrence),
    ScopeSeal(ScopeSeal),
    EntityRef(EntityRef),
    EntityAlias(EntityAlias),
    OccurrenceEntity(OccurrenceEntity),
    EntityAssertionRetraction(EntityAssertionRetraction),
    CandidateSnooze(CandidateSnooze),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Transaction {
    #[serde(with = "integer")]
    pub tx_seq: u64,
    #[serde(with = "integer")]
    pub wall_utc_us: i64,
    #[serde(with = "integer")]
    pub recorded_utc_us: i64,
    pub prev_root: String,
    pub tx_root: String,
    pub rows: Vec<Row>,
}

impl Transaction {
    /// Preserve canonical ordinals while applying P2 rows after their in-transaction inputs.
    pub fn application_rows(&self) -> impl Iterator<Item = (usize, &Row)> {
        let rows = self.rows.iter().enumerate();
        rows.clone()
            .filter(|(_, row)| !row.is_working_memory())
            .chain(
                rows.clone()
                    .filter(|(_, row)| matches!(row, Row::MemoryItem(_))),
            )
            .chain(
                rows.clone()
                    .filter(|(_, row)| matches!(row, Row::ItemEvidence(_))),
            )
            .chain(
                rows.clone()
                    .filter(|(_, row)| matches!(row, Row::Commitment(_))),
            )
            .chain(
                rows.clone()
                    .filter(|(_, row)| matches!(row, Row::CommitmentUpdate(_))),
            )
            .chain(
                rows.clone()
                    .filter(|(_, row)| matches!(row, Row::CaseSkill(_))),
            )
            .chain(rows.filter(|(_, row)| matches!(row, Row::MemoryEdge(_))))
    }
}

#[derive(Clone, Debug)]
pub struct Stamped<T> {
    pub seq: u64,
    pub value: T,
}

#[derive(Clone, Debug)]
pub struct Ledger {
    pub meta: StoreMeta,
    pub transactions: Vec<Transaction>,
    base_seq: u64,
    base_root: String,
    base_recorded: Option<i64>,
    target_heads: BTreeMap<String, Option<String>>,
    event_ordinals: BTreeMap<String, usize>,
    pub sources: BTreeMap<String, Stamped<Source>>,
    pub blobs: BTreeMap<String, Stamped<Blob>>,
    pub revisions: BTreeMap<String, Stamped<Revision>>,
    pub anchors: BTreeMap<String, Stamped<Anchor>>,
    pub decisions: BTreeMap<String, Stamped<Decision>>,
    pub claims: BTreeMap<String, Stamped<Claim>>,
    pub events: BTreeMap<String, Stamped<Event>>,
    pub evidence: BTreeMap<(String, String, EvidenceRole), Stamped<Evidence>>,
    pub links: BTreeMap<(String, Relation, String), Stamped<Link>>,
    pub receipts: BTreeMap<(String, String), Stamped<Receipt>>,
    pub candidates: BTreeMap<String, Stamped<Candidate>>,
    pub reviews: BTreeMap<String, Stamped<Review>>,
    pub record_occurrences: BTreeMap<String, Stamped<RecordOccurrence>>,
    pub scope_seals: BTreeMap<u64, ScopeSeal>,
    pub coverage: BTreeMap<String, Stamped<CoverageRecord>>,
    pub entities: BTreeMap<String, Stamped<EntityRef>>,
    pub entity_aliases: BTreeMap<String, Stamped<EntityAlias>>,
    pub occurrence_entities: BTreeMap<String, Stamped<OccurrenceEntity>>,
    pub entity_retractions: BTreeMap<String, Stamped<EntityAssertionRetraction>>,
    pub candidate_snoozes: BTreeMap<String, Stamped<CandidateSnooze>>,
    pub erasable_blobs: BTreeMap<String, Stamped<ErasableBlob>>,
    pub blocked_revisions: BTreeMap<String, String>,
    pub forget_rules: BTreeMap<String, Stamped<ForgetRule>>,
    pub forget_receipts: BTreeMap<String, Stamped<ForgetReceipt>>,
    pub derivation_inputs: BTreeMap<(String, String, String, String), Stamped<DerivationInput>>,
    pub memory_items: BTreeMap<String, Stamped<MemoryItem>>,
    pub(crate) memory_origins: BTreeMap<String, Stamped<MemoryItem>>,
    pub item_evidence: BTreeMap<EvidenceKey, Stamped<ItemEvidence>>,
    pub commitments: BTreeMap<String, Stamped<Commitment>>,
    pub(crate) commitment_origins: BTreeMap<String, Stamped<Commitment>>,
    pub commitment_updates: BTreeMap<String, Stamped<CommitmentUpdate>>,
    pub(crate) commitment_update_ordinals: BTreeMap<String, usize>,
    pub memory_edges: BTreeMap<String, Stamped<MemoryEdge>>,
    pub observations: BTreeMap<String, Stamped<Observation>>,
    pub case_skills: BTreeMap<String, Stamped<CaseSkill>>,
    pub rejected_observation_signatures: BTreeMap<String, String>,
    pub forgotten_observations: BTreeMap<String, String>,
    pub forgotten_memory_items: BTreeMap<String, String>,
    shredded_keys: BTreeSet<String>,
    bytes: BTreeMap<String, Vec<u8>>,
    utf8_blobs: BTreeSet<String>,
}

pub(crate) fn insert<K: Ord, T: Clone>(
    map: &mut BTreeMap<K, Stamped<T>>,
    key: K,
    value: &T,
    seq: u64,
) -> Result<()> {
    require(!map.contains_key(&key), "duplicate canonical key")?;
    map.insert(
        key,
        Stamped {
            seq,
            value: value.clone(),
        },
    );
    Ok(())
}

impl Ledger {
    pub fn new(meta: StoreMeta) -> Result<Self> {
        require(
            matches!(meta.schema_version, 1..=SCHEMA_VERSION),
            "unsupported store schema version",
        )?;
        require(valid_store_id(&meta.store_id), "invalid store ID")?;
        Ok(Self {
            meta,
            transactions: Vec::new(),
            base_seq: 0,
            base_root: GENESIS.into(),
            base_recorded: None,
            target_heads: BTreeMap::new(),
            event_ordinals: BTreeMap::new(),
            sources: BTreeMap::new(),
            blobs: BTreeMap::new(),
            revisions: BTreeMap::new(),
            anchors: BTreeMap::new(),
            decisions: BTreeMap::new(),
            claims: BTreeMap::new(),
            events: BTreeMap::new(),
            evidence: BTreeMap::new(),
            links: BTreeMap::new(),
            receipts: BTreeMap::new(),
            candidates: BTreeMap::new(),
            reviews: BTreeMap::new(),
            record_occurrences: BTreeMap::new(),
            scope_seals: BTreeMap::new(),
            coverage: BTreeMap::new(),
            entities: BTreeMap::new(),
            entity_aliases: BTreeMap::new(),
            occurrence_entities: BTreeMap::new(),
            entity_retractions: BTreeMap::new(),
            candidate_snoozes: BTreeMap::new(),
            erasable_blobs: BTreeMap::new(),
            blocked_revisions: BTreeMap::new(),
            forget_rules: BTreeMap::new(),
            forget_receipts: BTreeMap::new(),
            derivation_inputs: BTreeMap::new(),
            memory_items: BTreeMap::new(),
            memory_origins: BTreeMap::new(),
            item_evidence: BTreeMap::new(),
            commitments: BTreeMap::new(),
            commitment_origins: BTreeMap::new(),
            commitment_updates: BTreeMap::new(),
            commitment_update_ordinals: BTreeMap::new(),
            memory_edges: BTreeMap::new(),
            observations: BTreeMap::new(),
            case_skills: BTreeMap::new(),
            rejected_observation_signatures: BTreeMap::new(),
            forgotten_observations: BTreeMap::new(),
            forgotten_memory_items: BTreeMap::new(),
            shredded_keys: BTreeSet::new(),
            bytes: BTreeMap::new(),
            utf8_blobs: BTreeSet::new(),
        })
    }

    /// A bounded validation or read context backed by an independently checked SQLite head.
    pub fn at_head(meta: StoreMeta, seq: u64, root: String, recorded: Option<i64>) -> Result<Self> {
        let mut ledger = Self::new(meta)?;
        ledger.base_seq = seq;
        ledger.base_root = root;
        ledger.base_recorded = recorded;
        Ok(ledger)
    }

    pub fn has_blob_bytes(&self, digest: &str) -> bool {
        self.bytes.contains_key(digest)
    }

    pub fn seed_blob_bytes(&mut self, digest: String, bytes: Vec<u8>) {
        self.bytes.insert(digest, bytes);
    }

    pub fn set_target_head(&mut self, key: String, root: Option<String>) {
        self.target_heads.insert(key, root);
    }

    pub fn set_event_ordinal(&mut self, id: String, ordinal: usize) {
        self.event_ordinals.insert(id, ordinal);
    }

    pub fn ordered_events(&self, k: u64) -> Vec<&Event> {
        let mut rows = self
            .events
            .values()
            .filter(|r| r.seq <= k)
            .collect::<Vec<_>>();
        rows.sort_by_key(|r| {
            (
                r.seq,
                self.event_ordinals
                    .get(&r.value.event_id)
                    .copied()
                    .unwrap_or(0),
            )
        });
        rows.into_iter().map(|r| &r.value).collect()
    }

    pub fn seq(&self) -> u64 {
        self.base_seq + self.transactions.len() as u64
    }

    pub fn root(&self, seq: u64) -> Result<&str> {
        if seq == 0 {
            return Ok(GENESIS);
        }
        if seq == self.base_seq {
            return Ok(&self.base_root);
        }
        let offset = seq
            .checked_sub(self.base_seq + 1)
            .ok_or_else(|| error("INVALID_SNAPSHOT", "root precedes indexed context"))?;
        self.transactions
            .get(offset as usize)
            .map(|tx| tx.tx_root.as_str())
            .ok_or_else(|| error("INVALID_SNAPSHOT", "snapshot sequence exceeds ledger head"))
    }

    pub fn bytes(&self, digest: &str) -> Result<&[u8]> {
        if let Some(rule) = self.forgotten(None, None, Some(digest)) {
            return Err(error("FORGOTTEN", &rule.forget_id));
        }
        if self.is_shredded(digest) {
            return Err(error("FORGOTTEN", digest));
        }
        self.bytes
            .get(digest)
            .map(Vec::as_slice)
            .ok_or_else(|| error("MISSING_BLOB", digest))
    }

    pub fn forgotten(
        &self,
        revision: Option<&str>,
        occurrence: Option<&str>,
        fingerprint: Option<&str>,
    ) -> Option<&ForgetRule> {
        if let Some(id) = revision.and_then(|revision| self.blocked_revisions.get(revision)) {
            return self.forget_rules.get(id).map(|row| &row.value);
        }
        let digest = fingerprint.or_else(|| {
            revision.and_then(|id| {
                self.revisions
                    .get(id)
                    .map(|row| row.value.blob_sha256.as_str())
            })
        });
        let erased_key = digest
            .and_then(|d| self.erasable_blobs.get(d))
            .map(|row| &row.value.key_id);
        self.forget_rules.values().find_map(|row| {
            let rule = &row.value;
            let related_anchor = revision.is_some_and(|id| {
                rule.target_kind == "anchor"
                    && self
                        .anchors
                        .get(&rule.target_key)
                        .is_some_and(|anchor| anchor.value.revision_id == id)
            });
            let related_occurrence = revision.is_some_and(|id| {
                self.record_occurrences.values().any(|o| {
                    o.value.revision_id == id
                        && rule.matches(
                            None,
                            Some(&o.value.occurrence_id),
                            Some(&o.value.quote_sha256),
                        )
                })
            });
            let shredded = erased_key.is_some_and(|key| {
                self.forget_receipts.values().any(|receipt| {
                    receipt.value.forget_id == rule.forget_id
                        && receipt.value.destroyed_key_ids.binary_search(key).is_ok()
                })
            });
            (rule.matches(revision, occurrence, digest)
                || related_occurrence
                || related_anchor
                || shredded)
                .then_some(rule)
        })
    }

    pub fn shredded_in_prefix(&self, digest: &str, seq: u64) -> bool {
        self.erasable_blobs.get(digest).is_some_and(|row| {
            self.forget_receipts.values().any(|r| {
                r.seq <= seq
                    && r.value
                        .destroyed_key_ids
                        .binary_search(&row.value.key_id)
                        .is_ok()
            })
        })
    }

    fn validation_bytes(&self, digest: &str) -> Result<&[u8]> {
        self.bytes
            .get(digest)
            .map(Vec::as_slice)
            .ok_or_else(|| error("MISSING_BLOB", digest))
    }

    fn is_shredded(&self, digest: &str) -> bool {
        self.erasable_blobs
            .get(digest)
            .is_some_and(|row| self.shredded_keys.contains(&row.value.key_id))
    }

    fn validate_shredded_span(
        &self,
        digest: &str,
        start: usize,
        end: usize,
        quote: &str,
    ) -> Result<()> {
        require(
            start < end && end <= self.blobs[digest].value.byte_len && is_digest(quote),
            "invalid shredded span commitment",
        )
    }

    pub fn quote(&self, anchor_id: &str) -> Result<&str> {
        let anchor = &self
            .anchors
            .get(anchor_id)
            .ok_or_else(|| error("NOT_FOUND", "anchor"))?
            .value;
        let revision = &self.revisions[&anchor.revision_id].value;
        if let Some(rule) =
            self.forgotten(Some(&anchor.revision_id), None, Some(&revision.blob_sha256))
        {
            return Err(error("FORGOTTEN", &rule.forget_id));
        }
        let raw = self.bytes(&revision.blob_sha256)?;
        if self.utf8_blobs.contains(&revision.blob_sha256) {
            revision_span(raw, anchor.start_byte, anchor.end_byte)
        } else {
            anchor_quote(raw, anchor.start_byte, anchor.end_byte)
        }
    }

    pub fn target_head(&self, decision_key: &str) -> Option<String> {
        if let Some(root) = self.target_heads.get(decision_key) {
            return root.clone();
        }
        self.transactions.iter().rev().find(|tx| tx.rows.iter().any(|row| match row {
            Row::Decision(decision) => decision.decision_key == decision_key,
            Row::Event(event) => event.decision_key == decision_key || matches!(&event.payload,
                Payload::Retraction { target: Tombstone::SourceRevision { revision_id }, .. }
                    if self.evidence.values().any(|edge| edge.seq <= tx.tx_seq && self.events[&edge.value.event_id].value.decision_key == decision_key && self.anchors[&edge.value.anchor_id].value.revision_id == *revision_id)),
            Row::Evidence(edge) => self.events[&edge.event_id].value.decision_key == decision_key,
            _ => false,
        })).map(|tx| tx.tx_root.clone())
    }

    pub fn candidate_review(&self, id: &str) -> Option<&Stamped<Review>> {
        self.reviews
            .values()
            .find(|review| review.value.input.candidate_id == id)
    }

    pub fn next_transaction(&self, wall_utc_us: i64, rows: Vec<Row>) -> Result<Transaction> {
        for row in &rows {
            row.check_schema(&self.meta)?;
        }
        let tx_seq = self.seq() + 1;
        let recorded_utc_us = self
            .transactions
            .last()
            .map(|last| last.recorded_utc_us)
            .or(self.base_recorded)
            .map_or(wall_utc_us, |last| wall_utc_us.max(last));
        let mut tx = Transaction {
            tx_seq,
            wall_utc_us,
            recorded_utc_us,
            prev_root: self.root(tx_seq - 1)?.into(),
            tx_root: String::new(),
            rows,
        };
        tx.tx_root = transaction_root(&self.meta, &tx)?;
        Ok(tx)
    }

    pub fn replay(
        meta: StoreMeta,
        transactions: Vec<Transaction>,
        bytes: &BTreeMap<String, Vec<u8>>,
    ) -> Result<Self> {
        Self::replay_with_shredded(meta, transactions, bytes, BTreeSet::new())
    }

    pub fn replay_with_shredded(
        meta: StoreMeta,
        transactions: Vec<Transaction>,
        bytes: &BTreeMap<String, Vec<u8>>,
        mut shredded: BTreeSet<String>,
    ) -> Result<Self> {
        let mut ledger = Self::new(meta)?;
        shredded.extend(
            transactions
                .iter()
                .flat_map(|tx| &tx.rows)
                .filter_map(|row| match row {
                    Row::ForgetReceipt(receipt) => Some(&receipt.destroyed_key_ids),
                    _ => None,
                })
                .flatten()
                .cloned(),
        );
        ledger.shredded_keys = shredded;
        for tx in transactions {
            ledger.apply(tx, bytes, true)?;
        }
        Ok(ledger)
    }

    pub fn validated_append(
        mut self,
        tx: Transaction,
        bytes: &BTreeMap<String, Vec<u8>>,
    ) -> Result<Self> {
        self.apply(tx, bytes, true)?;
        Ok(self)
    }

    // Callers discard the in-memory ledger when a transaction fails validation.
    fn apply(
        &mut self,
        tx: Transaction,
        bytes: &BTreeMap<String, Vec<u8>>,
        enforce_freshness: bool,
    ) -> Result<()> {
        for row in &tx.rows {
            row.check_schema(&self.meta)?;
        }
        require(
            !tx.rows.is_empty() && tx.tx_seq == self.seq() + 1,
            "empty transaction or noncontiguous sequence",
        )?;
        require(
            tx.prev_root == self.root(self.seq())?,
            "previous root mismatch",
        )?;
        let recorded = self
            .transactions
            .last()
            .map(|last| last.recorded_utc_us)
            .or(self.base_recorded)
            .map_or(tx.wall_utc_us, |last| tx.wall_utc_us.max(last));
        require(
            tx.recorded_utc_us == recorded && tx.tx_root == transaction_root(&self.meta, &tx)?,
            "transaction root or recorded clock mismatch",
        )?;
        if tx.rows.iter().any(|row| matches!(row, Row::ScopeSeal(_))) {
            require(tx.rows.len() == 1, "seal transaction must contain one row")?;
        }
        if tx
            .rows
            .iter()
            .any(|row| matches!(row, Row::CandidateSnooze(_)))
        {
            require_v4(&self.meta)?;
            require(
                matches!(tx.rows.as_slice(),[Row::CandidateSnooze(s)] if s.until_utc_us>tx.wall_utc_us),
                "snooze must be a single pending review with a future deadline",
            )?;
        }
        if tx
            .rows
            .iter()
            .any(|r| matches!(r, Row::ForgetRule(_) | Row::ForgetReceipt(_)))
        {
            require(
                matches!(tx.rows.as_slice(),[Row::ForgetRule(rule),Row::ForgetReceipt(receipt)] if rule.mode == "hard_forget" && rule.forget_id==receipt.forget_id)
                    || matches!(tx.rows.as_slice(), [Row::ForgetRule(rule)] if matches!(rule.mode.as_str(), "audit_retract" | "observation_reject")),
                "hard forget requires exactly one matching rule and receipt",
            )?;
        }
        self.validate_review(&tx, enforce_freshness)?;
        for (_, row) in tx.application_rows() {
            self.validate_derived_envelope(row, tx.tx_seq)?;
            self.apply_row(row, tx.tx_seq, bytes)?;
        }
        for (ordinal, row) in tx.rows.iter().enumerate() {
            if let Row::Event(event) = row {
                self.validate_event(event, tx.tx_seq, &tx.rows[..ordinal])?;
                self.set_event_ordinal(event.event_id.clone(), ordinal);
            }
        }
        self.validate_observation_inputs(&tx)?;
        self.validate_receipt(&tx)?;
        self.transactions.push(tx);
        Ok(())
    }

    fn validate_receipt(&self, tx: &Transaction) -> Result<()> {
        let Some(Row::Receipt(receipt)) = tx.rows.last() else {
            return require(
                !tx.rows.iter().any(|row| matches!(row, Row::Receipt(_))),
                "ingest receipt must be the final row",
            );
        };
        let result = &receipt.result;
        let source = &self
            .sources
            .get(&result.source_id)
            .ok_or_else(|| error("INVALID_RECORD", "receipt source not found"))?
            .value;
        let revision = &self
            .revisions
            .get(&result.revision_id)
            .ok_or_else(|| error("INVALID_RECORD", "receipt revision not found"))?
            .value;
        require(
            result.tx_seq == tx.tx_seq
                && source.namespace == receipt.producer_namespace
                && revision.source_id == source.source_id
                && revision.blob_sha256 == result.blob_sha256,
            "ingest receipt result does not match its revision",
        )?;
        let rows = &tx.rows[..tx.rows.len() - 1];
        let generated = rows
            .iter()
            .take_while(|row| {
                matches!(
                    row,
                    Row::Source(_) | Row::Blob(_) | Row::ErasableBlob(_) | Row::Revision(_)
                )
            })
            .count();
        require(
            rows[..generated].iter().all(|row| match row {
                Row::Source(v) => v.source_id == result.source_id,
                Row::Blob(v) => v.sha256 == result.blob_sha256,
                Row::ErasableBlob(v) => v.sha256 == result.blob_sha256,
                Row::Revision(v) => v.revision_id == result.revision_id,
                _ => false,
            }) && rows[generated..].iter().all(|row| {
                !matches!(
                    row,
                    Row::Source(_)
                        | Row::Blob(_)
                        | Row::ErasableBlob(_)
                        | Row::Revision(_)
                        | Row::Candidate(_)
                        | Row::Review(_)
                        | Row::Receipt(_)
                )
            }),
            "invalid rows in import transaction",
        )?;
        let request = ImportRequest {
            namespace: &source.namespace,
            upstream_object_id: &source.upstream_object_id,
            upstream_version: &revision.upstream_version,
            media_type: &revision.media_type,
            parent_revision_id: &revision.parent_revision_id,
            blob_sha256: &revision.blob_sha256,
            extra_rows: &rows[generated..],
        };
        require(
            (if self.meta.schema_version == legacy::V1 {
                let value =
                    legacy::encode_with_v1_rows(&request, "extra_rows", request.extra_rows)?;
                sha256(&canonical(&value)?)
            } else {
                request.digest()?
            }) == receipt.request_sha256,
            "ingest receipt request digest mismatch",
        )
    }

    fn apply_row(&mut self, row: &Row, seq: u64, bytes: &BTreeMap<String, Vec<u8>>) -> Result<()> {
        match row {
            Row::Observation(value) => self.add_observation(value, seq),
            Row::CaseSkill(value) => self.add_case_skill(value, seq),
            Row::MemoryItem(_)
            | Row::ItemEvidence(_)
            | Row::Commitment(_)
            | Row::CommitmentUpdate(_)
            | Row::MemoryEdge(_) => self.apply_memory_row(row, seq),
            Row::ErasableBlob(v) => {
                require(
                    is_digest(&v.sha256) && is_digest(&v.ciphertext_sha256) && !v.key_id.is_empty(),
                    "invalid erasable payload commitment",
                )?;
                if !self.shredded_keys.contains(&v.key_id) {
                    let raw = bytes
                        .get(&v.sha256)
                        .ok_or_else(|| error("MISSING_BLOB", &v.sha256))?;
                    require(
                        raw.len() == v.byte_len && sha256(raw) == v.sha256,
                        "erasable payload digest or length mismatch",
                    )?;
                    self.bytes.insert(v.sha256.clone(), raw.clone());
                }
                insert(
                    &mut self.blobs,
                    v.sha256.clone(),
                    &Blob {
                        sha256: v.sha256.clone(),
                        byte_len: v.byte_len,
                    },
                    seq,
                )?;
                insert(&mut self.erasable_blobs, v.sha256.clone(), v, seq)
            }
            Row::ForgetRule(v) => {
                v.validate()?;
                if v.target_kind == "memory_item" {
                    require(
                        self.memory_items.contains_key(&v.target_key),
                        "missing forget target memory item",
                    )?;
                }
                if v.target_kind == "concept_deny" {
                    for obs in self.observations.values_mut() {
                        if obs.value.status == ObservationStatus::Active
                            && obs.value.matches_concept(&v.target_key)
                        {
                            obs.value.status = ObservationStatus::Retracted;
                        }
                    }
                }
                if v.target_kind == "observation" {
                    self.apply_observation_rule(v)?;
                }
                if v.mode == "audit_retract" {
                    let item = &mut self
                        .memory_items
                        .get_mut(&v.target_key)
                        .expect("checked target")
                        .value;
                    if item.status != MemoryStatus::Forgotten {
                        item.status = MemoryStatus::Retracted;
                    }
                }
                insert(&mut self.forget_rules, v.forget_id.clone(), v, seq)
            }
            Row::ForgetReceipt(v) => {
                let rule = self.forget_rules.get(&v.forget_id);
                require(
                    rule.is_some_and(|r| r.seq == seq)
                        && !v.receipt_id.is_empty()
                        && v.destroyed_key_ids.windows(2).all(|pair| pair[0] < pair[1])
                        && v.invalidated_derived
                            .windows(2)
                            .all(|pair| pair[0] < pair[1]),
                    "invalid forget receipt",
                )?;
                for key in &v.destroyed_key_ids {
                    require(
                        self.erasable_blobs
                            .values()
                            .any(|row| &row.value.key_id == key),
                        "unknown destroyed key",
                    )?;
                }
                if self.base_seq == 0 {
                    self.validate_memory_forget(v)?;
                }
                self.forget_memory_projection(v);
                self.shredded_keys
                    .extend(v.destroyed_key_ids.iter().cloned());
                insert(&mut self.forget_receipts, v.receipt_id.clone(), v, seq)
            }
            Row::DerivationInput(v) => {
                v.validate()?;
                self.validate_memory_derivation(v)?;
                require(
                    v.input_seq <= seq,
                    "derivation input exceeds transaction sequence",
                )?;
                insert(
                    &mut self.derivation_inputs,
                    (
                        v.derived_kind.clone(),
                        v.derived_id.clone(),
                        v.input_kind.clone(),
                        v.input_id.clone(),
                    ),
                    v,
                    seq,
                )
            }
            Row::Source(v) => {
                require(
                    [&v.source_id, &v.namespace, &v.upstream_object_id]
                        .iter()
                        .all(|s| !s.is_empty()),
                    "empty source identity",
                )?;
                require(
                    !self.sources.values().any(|s| {
                        s.value.namespace == v.namespace
                            && s.value.upstream_object_id == v.upstream_object_id
                    }),
                    "duplicate upstream identity",
                )?;
                insert(&mut self.sources, v.source_id.clone(), v, seq)
            }
            Row::Blob(v) => {
                let raw = bytes
                    .get(&v.sha256)
                    .ok_or_else(|| error("MISSING_BLOB", &v.sha256))?;
                require(
                    raw.len() == v.byte_len && sha256(raw) == v.sha256,
                    "blob digest or length mismatch",
                )?;
                insert(&mut self.blobs, v.sha256.clone(), v, seq)?;
                self.bytes.insert(v.sha256.clone(), raw.clone());
                Ok(())
            }
            Row::Revision(v) => {
                require(
                    !v.revision_id.is_empty()
                        && !v.media_type.is_empty()
                        && self.sources.contains_key(&v.source_id)
                        && self.blobs.contains_key(&v.blob_sha256),
                    "invalid revision identity or reference",
                )?;
                if let Some(parent) = &v.parent_revision_id {
                    require(
                        self.revisions
                            .get(parent)
                            .is_some_and(|r| r.value.source_id == v.source_id),
                        "invalid revision parent",
                    )?;
                }
                if let Some(existing) = self.revisions.values().find(|r| {
                    r.value.source_id == v.source_id
                        && r.value.upstream_version == v.upstream_version
                        && (v.upstream_version.is_some() || r.value.blob_sha256 == v.blob_sha256)
                }) {
                    if existing.value.blob_sha256 != v.blob_sha256 {
                        return Err(error("REVISION_CONFLICT", &v.revision_id));
                    }
                    return Err(error("INVALID_RECORD", "duplicate revision identity"));
                }
                if is_text(&v.media_type) && !self.is_shredded(&v.blob_sha256) {
                    std::str::from_utf8(self.validation_bytes(&v.blob_sha256)?)
                        .map_err(|e| error("INVALID_TEXT", e))?;
                }
                insert(&mut self.revisions, v.revision_id.clone(), v, seq)
            }
            Row::EntityRef(v) => {
                require_v4(&self.meta)?;
                require(!v.entity_id.trim().is_empty(), "invalid entities assertion")?;
                insert(&mut self.entities, v.entity_id.clone(), v, seq)
            }
            Row::EntityAlias(v) => {
                require_v4(&self.meta)?;
                require(
                    !v.alias_id.trim().is_empty()
                        && !v.alias_text.trim().is_empty()
                        && !v.scope.trim().is_empty()
                        && self.entities.contains_key(&v.entity_id)
                        && v.effective_to_utc_us
                            .is_none_or(|d| d > v.effective_from_utc_us)
                        && (v.identity_grade != IdentityGrade::Confirmed
                            || v.basis_anchor_id.is_some())
                        && v.basis_anchor_id
                            .as_ref()
                            .is_none_or(|id| self.anchors.contains_key(id)),
                    "invalid entity_aliases assertion",
                )?;
                insert(&mut self.entity_aliases, v.alias_id.clone(), v, seq)
            }
            Row::OccurrenceEntity(v) => {
                require_v4(&self.meta)?;
                require(
                    !v.binding_id.trim().is_empty()
                        && self.entities.contains_key(&v.entity_id)
                        && self
                            .record_occurrences
                            .get(&v.occurrence_id)
                            .zip(self.anchors.get(&v.span_anchor_id))
                            .is_some_and(|(o, a)| o.value.contains_anchor(&a.value))
                        && v.basis_anchor_ids
                            .iter()
                            .all(|id| self.anchors.contains_key(id)),
                    "invalid occurrence_entities assertion",
                )?;
                insert(&mut self.occurrence_entities, v.binding_id.clone(), v, seq)
            }
            Row::EntityAssertionRetraction(v) => {
                require_v4(&self.meta)?;
                require(
                    !v.retraction_id.trim().is_empty()
                        && !v.reason.trim().is_empty()
                        && v.basis_anchor_id
                            .as_ref()
                            .is_none_or(|id| self.anchors.contains_key(id))
                        && match &v.target_kind {
                            EntityAssertionTarget::Alias { alias_id } => {
                                self.entity_aliases.contains_key(alias_id)
                            }
                            EntityAssertionTarget::Binding { binding_id } => {
                                self.occurrence_entities.contains_key(binding_id)
                            }
                        },
                    "invalid entity_retractions assertion",
                )?;
                insert(
                    &mut self.entity_retractions,
                    v.retraction_id.clone(),
                    v,
                    seq,
                )
            }
            Row::CandidateSnooze(v) => {
                require_v4(&self.meta)?;
                require(
                    !v.snooze_id.trim().is_empty() && !v.reviewer.trim().is_empty(),
                    "invalid candidate_snoozes assertion",
                )?;
                if v.expected_head_seq != seq - 1
                    || self.candidate_review(&v.candidate_id).is_some()
                    || !self
                        .candidates
                        .get(&v.candidate_id)
                        .is_some_and(|c| c.value.payload_sha256 == v.candidate_digest)
                {
                    return Err(error("STALE_PRECONDITION", "candidate or ledger changed"));
                }
                insert(&mut self.candidate_snoozes, v.snooze_id.clone(), v, seq)
            }
            Row::RecordOccurrence(v) => {
                require_v3(&self.meta)?;
                let revision = self
                    .revisions
                    .get(&v.revision_id)
                    .ok_or_else(|| error("INVALID_RECORD", "missing occurrence revision"))?;
                require(
                    !v.occurrence_id.is_empty()
                        && !v.record_id.is_empty()
                        && !v.source_kind.is_empty()
                        && is_text(&revision.value.media_type)
                        && v.topics.windows(2).all(|w| w[0] < w[1])
                        && v.topics.iter().all(|t| !t.is_empty()),
                    "invalid occurrence metadata or topic order",
                )?;
                if self.is_shredded(&revision.value.blob_sha256) {
                    self.validate_shredded_span(
                        &revision.value.blob_sha256,
                        v.start_byte,
                        v.end_byte,
                        &v.quote_sha256,
                    )?;
                } else {
                    let quote = revision_span(
                        self.validation_bytes(&revision.value.blob_sha256)?,
                        v.start_byte,
                        v.end_byte,
                    )?;
                    require(
                        sha256(quote.as_bytes()) == v.quote_sha256,
                        "occurrence digest mismatch",
                    )?;
                }
                insert(
                    &mut self.record_occurrences,
                    v.occurrence_id.clone(),
                    v,
                    seq,
                )
            }
            Row::ScopeSeal(v) => {
                require_v3(&self.meta)?;
                require(
                    v.parent_seq == seq - 1
                        && self.root(seq - 1)? == v.parent_root
                        && !v.topic_key.is_empty()
                        && matches!(v.disclosure_mode.as_str(), "full_blobs" | "allow_slices")
                        && [
                            &v.topic_spec_sha256,
                            &v.policy_sha256,
                            &v.inputs_sha256,
                            &v.manifest_sha256,
                            &v.dossier_sha256,
                        ]
                        .iter()
                        .all(|d| is_digest(d)),
                    "invalid seal parent or digests",
                )?;
                self.scope_seals.insert(seq, v.clone());
                Ok(())
            }
            Row::Anchor(v) => {
                let (media_type, digest) = {
                    let revision = &self
                        .revisions
                        .get(&v.revision_id)
                        .ok_or_else(|| error("INVALID_ANCHOR", "missing revision"))?
                        .value;
                    (revision.media_type.clone(), revision.blob_sha256.clone())
                };
                require(
                    !v.anchor_id.is_empty() && is_text(&media_type),
                    "anchor requires a text revision",
                )?;
                if self.is_shredded(&digest) {
                    self.validate_shredded_span(
                        &digest,
                        v.start_byte,
                        v.end_byte,
                        &v.quote_sha256,
                    )?;
                    return insert(&mut self.anchors, v.anchor_id.clone(), v, seq);
                }
                if !self.utf8_blobs.contains(&digest) {
                    let raw = self.validation_bytes(&digest)?;
                    std::str::from_utf8(raw).map_err(|e| error("INVALID_ANCHOR", e))?;
                    self.utf8_blobs.insert(digest.clone());
                }
                let raw = self.validation_bytes(&digest)?;
                require(v.start_byte < v.end_byte, "empty or reversed anchor")?;
                let quote = revision_span(raw, v.start_byte, v.end_byte).map_err(|_| {
                    error(
                        "INVALID_ANCHOR",
                        "span is out of bounds or splits a UTF-8 scalar",
                    )
                })?;
                require(
                    sha256(quote.as_bytes()) == v.quote_sha256,
                    "anchor quote digest mismatch",
                )?;
                insert(&mut self.anchors, v.anchor_id.clone(), v, seq)
            }
            Row::Decision(v) => {
                require(
                    [&v.decision_key, &v.title, &v.topic_key]
                        .iter()
                        .all(|s| !s.is_empty()),
                    "empty decision field",
                )?;
                insert(&mut self.decisions, v.decision_key.clone(), v, seq)
            }
            Row::Claim(v) => {
                require(
                    !v.claim_id.is_empty()
                        && !v.subject_key.is_empty()
                        && v.generation >= 1
                        && self.decisions.contains_key(&v.decision_key),
                    "invalid claim",
                )?;
                insert(&mut self.claims, v.claim_id.clone(), v, seq)
            }
            Row::Event(v) => {
                self.validate_event_identity(v, seq)?;
                insert(&mut self.events, v.event_id.clone(), v, seq)
            }
            Row::Evidence(v) => {
                require(
                    self.events.contains_key(&v.event_id)
                        && self.anchors.contains_key(&v.anchor_id),
                    "missing evidence endpoint",
                )?;
                insert(
                    &mut self.evidence,
                    (v.event_id.clone(), v.anchor_id.clone(), v.role),
                    v,
                    seq,
                )
            }
            Row::Link(v) => {
                let event = self
                    .events
                    .get(&v.event_id)
                    .ok_or_else(|| error("INVALID_RECORD", "missing link event"))?;
                let target = self
                    .events
                    .get(&v.target_id)
                    .ok_or_else(|| error("INVALID_RECORD", "missing link target"))?;
                require(
                    event.seq == seq
                        && event.value.decision_key == target.value.decision_key
                        && target.value.effective_utc_us <= event.value.effective_utc_us
                        && v.target_id != v.event_id,
                    "invalid causal link",
                )?;
                insert(
                    &mut self.links,
                    (v.event_id.clone(), v.relation, v.target_id.clone()),
                    v,
                    seq,
                )
            }
            Row::Receipt(v) => {
                require(
                    !v.producer_namespace.is_empty()
                        && !v.idempotency_key.is_empty()
                        && is_digest(&v.request_sha256),
                    "invalid receipt identity",
                )?;
                insert(
                    &mut self.receipts,
                    (v.producer_namespace.clone(), v.idempotency_key.clone()),
                    v,
                    seq,
                )
            }
            Row::Candidate(v) => {
                validate_candidate(v, self.meta.schema_version)?;
                let staged_anchor = |id: &str| {
                    v.input.rows.iter().find_map(|r| match r {
                        Row::Anchor(a) if a.anchor_id == id => Some(a),
                        _ => None,
                    })
                };
                for (anchor, occurrence) in &v.input.occurrence_sources {
                    require(
                        staged_anchor(anchor)
                            .zip(self.record_occurrences.get(occurrence))
                            .is_some_and(|(a, o)| o.value.contains_anchor(a)),
                        "candidate occurrence anchor outside record",
                    )?;
                }
                if let Some(s) = &v.input.review_summary {
                    require(
                        !s.change_kind.trim().is_empty()
                            && s.before_anchor_ids
                                .iter()
                                .all(|id| self.anchors.contains_key(id))
                            && s.after_anchor_ids.iter().all(|id| {
                                self.anchors.contains_key(id) || staged_anchor(id).is_some()
                            }),
                        "invalid review summary anchor",
                    )?;
                }

                require(
                    !self.candidates.values().any(|c| {
                        c.value.input.producer_namespace == v.input.producer_namespace
                            && c.value.input.idempotency_key == v.input.idempotency_key
                    }),
                    "duplicate candidate idempotency key",
                )?;
                insert(&mut self.candidates, v.candidate_id.clone(), v, seq)
            }
            Row::Review(v) => insert(&mut self.reviews, v.review_id.clone(), v, seq),
            Row::Coverage(v) => {
                require(
                    !v.coverage_id.is_empty()
                        && !v.topic_key.is_empty()
                        && !v.source_scope.is_empty()
                        && v.expected_from_utc_us < v.expected_to_utc_us,
                    "invalid coverage window",
                )?;
                let valid = match (v.status, v.covered_through_utc_us) {
                    (CoverageStatus::Complete, Some(end)) => end == v.expected_to_utc_us,
                    (CoverageStatus::Partial, Some(end)) => {
                        v.expected_from_utc_us < end && end < v.expected_to_utc_us
                    }
                    (CoverageStatus::Missing, None) => true,
                    _ => false,
                };
                require(valid, "invalid coverage status or watermark")?;
                insert(&mut self.coverage, v.coverage_id.clone(), v, seq)
            }
        }
    }

    fn validate_event_identity(&self, event: &Event, seq: u64) -> Result<()> {
        require(
            !event.event_id.is_empty()
                && event.generation >= 1
                && self.decisions.contains_key(&event.decision_key),
            "invalid event identity",
        )?;
        let reopened = matches!(
            event.payload,
            Payload::Decision {
                terms: DecisionAction::Reopen { .. }
            }
        );
        let generation = self
            .events
            .values()
            .filter(|prior| {
                prior.value.decision_key == event.decision_key
                    && prior.value.epistemic_level != EpistemicLevel::Hearsay
            })
            .map(|prior| prior.value.generation)
            .max()
            .unwrap_or(1);
        if reopened && generation.checked_add(1) != Some(event.generation) {
            return Err(error(
                "STALE_PRECONDITION",
                "generation already advanced or reopen skipped a generation",
            ));
        }
        require(
            reopened || event.generation <= generation,
            "generation must be allocated by a reopen",
        )?;
        if !reopened && event.generation > 1 {
            require(
                self.events.values().any(|prior| {
                    prior.value.decision_key == event.decision_key
                        && prior.value.epistemic_level != EpistemicLevel::Hearsay
                        && prior.value.generation == event.generation
                        && prior.value.effective_utc_us <= event.effective_utc_us
                        && matches!(
                            prior.value.payload,
                            Payload::Decision {
                                terms: DecisionAction::Reopen { .. }
                            }
                        )
                }),
                "event predates generation opening",
            )?;
        }
        if let Payload::Retraction {
            target,
            reason,
            authority,
        } = &event.payload
        {
            require(
                !reason.is_empty() && !authority.is_empty(),
                "retraction requires reason and authority",
            )?;
            match target {
                Tombstone::EvidenceEdge {
                    event_id,
                    anchor_id,
                } => {
                    let target = self.events.get(event_id).ok_or_else(|| {
                        error("INVALID_RECORD", "missing retraction event target")
                    })?;
                    require(
                        !matches!(target.value.payload, Payload::Retraction { .. }),
                        "tombstones cannot be retracted",
                    )?;
                    require(
                        target.value.decision_key == event.decision_key
                            && target.value.generation == event.generation
                            && self
                                .evidence
                                .keys()
                                .any(|(e, a, _)| e == event_id && a == anchor_id),
                        "unknown retraction edge",
                    )?;
                }
                Tombstone::SourceRevision { revision_id } => require(
                    self.revisions.contains_key(revision_id),
                    "unknown retraction revision",
                )?,
                Tombstone::DecisionGeneration {
                    decision_key,
                    generation,
                } => {
                    require(
                        *generation == event.generation && *decision_key == event.decision_key,
                        "retraction generation mismatch",
                    )?;
                    require(
                        self.events.values().any(|prior| {
                            prior.seq <= seq
                                && prior.value.decision_key == *decision_key
                                && prior.value.generation == *generation
                                && prior.value.epistemic_level != EpistemicLevel::Hearsay
                                && !matches!(prior.value.payload, Payload::Retraction { .. })
                        }),
                        "unknown retraction generation",
                    )?;
                }
            }
        }
        let facet = match &event.payload {
            Payload::Proposal { terms } => {
                validate_terms(terms)?;
                Some(Facet::Proposal)
            }
            Payload::Execution {
                terms,
                occurrence_key,
            } => {
                validate_terms(terms)?;
                require(
                    occurrence_key.as_ref().is_none_or(|key| !key.is_empty()),
                    "empty occurrence key",
                )?;
                Some(Facet::Execution)
            }
            Payload::Decision {
                terms:
                    DecisionAction::Approve { terms }
                    | DecisionAction::Amend { terms }
                    | DecisionAction::Reopen { terms },
            } => {
                validate_terms(terms)?;
                Some(Facet::Approval)
            }
            _ => None,
        };
        if let Some(facet) = facet {
            require(event.claim_id.is_some(), "terms event requires a claim")?;
            require(
                event
                    .claim_id
                    .as_ref()
                    .and_then(|id| self.claims.get(id))
                    .is_some_and(|claim| {
                        claim.value.decision_key == event.decision_key
                            && claim.value.generation == event.generation
                            && claim.value.facet == facet
                    }),
                "claim facet or generation mismatch",
            )?;
        } else {
            require(event.claim_id.is_none(), "event kind cannot carry a claim")?;
        }
        Ok(())
    }

    fn validate_event(&self, event: &Event, seq: u64, prior_rows: &[Row]) -> Result<()> {
        require(
            self.evidence.values().any(|edge| {
                edge.value.event_id == event.event_id && edge.value.role != EvidenceRole::Counter
            }),
            "event requires verified support",
        )?;
        let links: Vec<_> = self
            .links
            .values()
            .filter(|link| link.value.event_id == event.event_id)
            .map(|link| &link.value)
            .collect();
        let mut controls = 0;
        let mut reopens = 0;
        let mut resolves = 0;
        let mut amends = 0;
        for link in links {
            let target = &self.events[&link.target_id];
            require(
                target.seq < seq
                    || prior_rows.iter().any(
                        |row| matches!(row, Row::Event(prior) if prior.event_id == link.target_id),
                    ),
                "link must point to a prior event",
            )?;
            match link.relation {
                Relation::Reopens => {
                    require(
                        matches!(
                            &event.payload,
                            Payload::Decision {
                                terms: DecisionAction::Reopen { .. }
                            }
                        ) && matches!(&target.value.payload, Payload::Retraction { target: Tombstone::DecisionGeneration { generation, .. }, .. } if generation.checked_add(1) == Some(event.generation))
                            && target.value.epistemic_level != EpistemicLevel::Hearsay,
                        "reopen must reference the preceding generation's closing tombstone",
                    )?;
                    reopens += 1;
                }
                Relation::Controls | Relation::Amends | Relation::Supersedes => {
                    require(
                        target.value.generation == event.generation
                            && matches!(target.value.payload, Payload::Decision { .. })
                            && matches!(event.payload, Payload::Decision { .. }),
                        "decision link must reference a decision in the same generation",
                    )?;
                    require(
                        match link.relation {
                            Relation::Controls => matches!(
                                event.payload,
                                Payload::Decision {
                                    terms: DecisionAction::Pause | DecisionAction::Resume
                                }
                            ),
                            Relation::Amends => matches!(
                                event.payload,
                                Payload::Decision {
                                    terms: DecisionAction::Amend { .. }
                                }
                            ),
                            _ => true,
                        },
                        "wrong relation for decision action",
                    )?;
                    if link.relation == Relation::Amends {
                        amends += 1;
                    }
                    controls += 1;
                }
                Relation::Resolves => {
                    require(
                        target.value.generation == event.generation
                            && matches!(target.value.payload, Payload::Conflict { .. })
                            && matches!(
                                event.payload,
                                Payload::Ruling { .. } | Payload::Decision { .. }
                            ),
                        "resolves must target a conflict in the same generation",
                    )?;
                    resolves += 1;
                }
            }
        }
        match &event.payload {
            Payload::Decision {
                terms: DecisionAction::Pause | DecisionAction::Resume,
            } => require(
                controls == 1,
                "pause or resume requires exactly one prior decision",
            ),
            Payload::Decision {
                terms: DecisionAction::Amend { .. },
            } => require(amends == 1, "amend requires a prior decision"),
            Payload::Decision {
                terms: DecisionAction::Reopen { .. },
            } => require(
                reopens == 1 && controls == 0,
                "reopen requires a unique closing tombstone and fresh terms",
            ),
            Payload::Ruling {
                reviewer,
                rationale,
                scope,
                candidate_ids,
            } => {
                require(
                    !reviewer.is_empty()
                        && !rationale.is_empty()
                        && !scope.is_empty()
                        && (resolves > 0 || !candidate_ids.is_empty()),
                    "ruling requires reviewer, rationale, and conflicts or candidates",
                )?;
                require(
                    candidate_ids.iter().collect::<BTreeSet<_>>().len() == candidate_ids.len()
                        && candidate_ids
                            .iter()
                            .all(|id| self.candidates.get(id).is_some_and(|c| c.seq < seq)),
                    "unknown or duplicate candidate in ruling",
                )
            }
            Payload::Conflict { reason } => {
                require(!reason.is_empty(), "conflict requires rationale")
            }
            _ => Ok(()),
        }
    }

    fn validate_review(&self, tx: &Transaction, enforce_freshness: bool) -> Result<()> {
        let Some(review) = tx.rows.iter().find_map(|row| {
            if let Row::Review(review) = row {
                Some(review)
            } else {
                None
            }
        }) else {
            require(!tx.rows.iter().any(|row| matches!(row, Row::Evidence(edge) if self.events.contains_key(&edge.event_id))), "adding support to a past event requires review")?;
            return Ok(());
        };
        require(!review.review_id.is_empty(), "empty review ID")?;
        let candidate = self.check_review(&review.input)?;
        if enforce_freshness
            && self.meta.schema_version >= 4
            && review.input.action == ReviewAction::Approve
            && !EvidenceView::new(self, tx.wall_utc_us, self.seq())
                .stale_evidence(candidate)
                .is_empty()
        {
            return Err(error(
                "STALE_PRECONDITION",
                "staged evidence has been retracted",
            ));
        }
        let (prefix, last) = tx.rows.split_at(tx.rows.len() - 1);
        require(
            last == [Row::Review(review.clone())],
            "review must be the final row",
        )?;
        match review.input.action {
            ReviewAction::Approve => require(
                prefix == candidate.input.rows && review.resulting_tx_seq == Some(tx.tx_seq),
                "approval rows differ from staged payload",
            ),
            ReviewAction::Reject => require(
                prefix.is_empty() && review.resulting_tx_seq.is_none(),
                "rejection must not write authority rows",
            ),
        }
    }

    /// In-memory counterfactual. The caller reports stale evidence separately.
    pub fn simulate_approval(&self, c: &Candidate, d: i64) -> Result<Self> {
        let mut projected = self.clone();
        let mut rows = c.input.rows.clone();
        let review = Review {
            review_id: format!("preview:{}", c.candidate_id),
            input: ReviewInput {
                candidate_id: c.candidate_id.clone(),
                reviewer: "preview".into(),
                action: ReviewAction::Approve,
                reviewed_payload_sha256: c.payload_sha256.clone(),
                expected_target_head: c
                    .input
                    .target_decision_key
                    .as_deref()
                    .and_then(|key| self.target_head(key)),
                note: String::new(),
            },
            resulting_tx_seq: Some(self.seq() + 1),
        };
        rows.push(Row::Review(review));
        let tx = self.next_transaction(d, rows)?;
        projected.apply(tx, &c.input.blobs, false)?;
        Ok(projected)
    }
    pub fn check_review(&self, input: &ReviewInput) -> Result<&Candidate> {
        require(!input.reviewer.trim().is_empty(), "reviewer is required")?;
        let candidate = &self
            .candidates
            .get(&input.candidate_id)
            .ok_or_else(|| error("NOT_FOUND", "candidate"))?
            .value;
        if self.candidate_review(&input.candidate_id).is_some()
            || candidate.payload_sha256 != input.reviewed_payload_sha256
            || candidate
                .input
                .target_decision_key
                .as_deref()
                .and_then(|key| self.target_head(key))
                != input.expected_target_head
        {
            return Err(error(
                "STALE_PRECONDITION",
                "candidate payload, review status, or target head changed",
            ));
        }
        for row in &candidate.input.rows {
            if let Row::Evidence(edge) = row
                && let Some(event) = self.events.get(&edge.event_id)
            {
                require(
                    candidate.input.target_decision_key.as_deref()
                        == Some(&event.value.decision_key),
                    "reviewed evidence escapes candidate target",
                )?;
            }
        }
        Ok(candidate)
    }
}

pub fn is_text(media_type: &str) -> bool {
    media_type.starts_with("text/") || media_type.split(';').next() == Some("application/json")
}

fn validate_terms(terms: &Terms) -> Result<()> {
    match terms {
        Terms::Quantity { quantity } => require(
            quantity.value >= 0 && !quantity.unit.trim().is_empty(),
            "quantity requires a nonnegative integer and explicit unit",
        ),
        Terms::Statement { key, summary, .. } => require(
            !key.trim().is_empty() && !summary.trim().is_empty(),
            "statement requires a key and summary",
        ),
    }
}

pub fn transaction_root(meta: &StoreMeta, tx: &Transaction) -> Result<String> {
    #[derive(Serialize)]
    struct Body<'a, T> {
        meta: &'a StoreMeta,
        #[serde(with = "integer")]
        tx_seq: u64,
        #[serde(with = "integer")]
        wall_utc_us: i64,
        #[serde(with = "integer")]
        recorded_utc_us: i64,
        rows: T,
    }
    require(is_digest(&tx.prev_root), "invalid previous root digest")?;
    let mut bytes = hex::decode(&tx.prev_root).map_err(|e| error("INVALID_RECORD", e))?;
    let body = Body {
        meta,
        tx_seq: tx.tx_seq,
        wall_utc_us: tx.wall_utc_us,
        recorded_utc_us: tx.recorded_utc_us,
        rows: &tx.rows,
    };
    let encoded = if meta.schema_version == legacy::V1 {
        canonical(&legacy::encode_with_v1_rows(&body, "rows", &tx.rows)?)?
    } else {
        canonical(&body)?
    };
    bytes.extend(encoded);
    Ok(sha256(&bytes))
}

fn validate_candidate(candidate: &Candidate, schema_version: u32) -> Result<()> {
    let input = &candidate.input;
    require(
        !candidate.candidate_id.is_empty()
            && !input.producer_namespace.is_empty()
            && !input.idempotency_key.is_empty()
            && !input.rows.is_empty()
            && input.quote_anchors.is_empty(),
        "invalid candidate identity or empty payload",
    )?;
    if schema_version < 4
        && (input.review_summary.is_some() || !input.occurrence_sources.is_empty())
    {
        return Err(error(
            "SCHEMA_VERSION",
            "candidate metadata requires schema v4",
        ));
    }
    let encoded = if schema_version == legacy::V1 {
        canonical(&legacy::encode_with_v1_rows(input, "rows", &input.rows)?)?
    } else {
        canonical(input)?
    };
    require(
        candidate.payload_sha256 == sha256(&encoded),
        "candidate payload digest mismatch",
    )?;
    let mut required = BTreeSet::new();
    for row in &input.rows {
        match row {
            Row::Blob(blob) => {
                require(
                    input.blobs.get(&blob.sha256).is_some_and(|raw| {
                        raw.len() == blob.byte_len && sha256(raw) == blob.sha256
                    }),
                    "invalid candidate blob",
                )?;
                require(required.insert(&blob.sha256), "duplicate candidate blob")?;
            }
            Row::Decision(decision) => require(
                input.target_decision_key.as_ref() == Some(&decision.decision_key),
                "decision escapes candidate target",
            )?,
            Row::Claim(claim) => require(
                input.target_decision_key.as_ref() == Some(&claim.decision_key),
                "claim escapes candidate target",
            )?,
            Row::Event(event)
                if schema_version >= 4
                    && event.epistemic_level == EpistemicLevel::Hearsay
                    && matches!(
                        event.payload,
                        Payload::Ruling { .. }
                            | Payload::Decision {
                                terms: DecisionAction::Approve { .. }
                                    | DecisionAction::Amend { .. }
                                    | DecisionAction::Resume
                                    | DecisionAction::Reopen { .. }
                            }
                    ) =>
            {
                return Err(error(
                    "INVALID_RECORD",
                    "hearsay cannot stage an authorizing decision or ruling",
                ));
            }
            Row::Event(event) => require(
                input.target_decision_key.as_ref() == Some(&event.decision_key),
                "event escapes candidate target",
            )?,
            Row::EntityRef(_)
            | Row::EntityAlias(_)
            | Row::OccurrenceEntity(_)
            | Row::EntityAssertionRetraction(_)
            | Row::CandidateSnooze(_)
            | Row::RecordOccurrence(_)
            | Row::ScopeSeal(_) => {
                return Err(error(
                    "INVALID_RECORD",
                    "occurrences and seals require direct import",
                ));
            }
            Row::Coverage(_) if schema_version == legacy::V1 => {
                return Err(error("INVALID_RECORD", "unsupported staging row"));
            }
            Row::Candidate(_)
            | Row::Review(_)
            | Row::Receipt(_)
            | Row::MemoryItem(_)
            | Row::ItemEvidence(_)
            | Row::Commitment(_)
            | Row::CommitmentUpdate(_)
            | Row::MemoryEdge(_) => {
                return Err(error("INVALID_RECORD", "unsupported staging row"));
            }
            _ => {}
        }
    }
    require(
        required.len() == input.blobs.len(),
        "unexpected candidate blobs",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_wire_defaults_to_formal_evidence_and_statement_attributes_are_optional() {
        let event: Event = strict_json(
            br#"{
            "event_id": "e", "decision_key": "d", "generation": 1,
            "effective_utc_us": 42, "claim_id":"c",
            "payload": {"kind":"proposal", "terms":{
                "term_kind":"statement", "key":"observe", "summary":"Observe only"
            }}
        }"#,
        )
        .unwrap();
        assert_eq!(event.epistemic_level, EpistemicLevel::FormalEvidence);
        assert_eq!(event.actor, None);
        let Payload::Proposal {
            terms: Terms::Statement { attributes, .. },
        } = &event.payload
        else {
            panic!("expected statement proposal")
        };
        assert!(attributes.is_empty());
        assert_eq!(
            strict_json::<Event>(&canonical(&event).unwrap()).unwrap(),
            event
        );
        assert!(
            strict_json::<Terms>(
                br#"{"term_kind":"statement","key":"k","summary":"s","quantity":1}"#
            )
            .is_err()
        );
    }
}
