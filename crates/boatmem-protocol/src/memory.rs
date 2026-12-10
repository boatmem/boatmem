use crate::*;
use std::collections::{BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Fact,
    Episode,
    Preference,
    Commitment,
    Case,
    Skill,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    Active,
    Superseded,
    Expired,
    Retracted,
    Forgotten,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ItemEvidenceRole {
    Primary,
    Supporting,
    Counter,
    ExecutionReceipt,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FulfillmentStatus {
    Proposed,
    Committed,
    Fulfilled,
    Cancelled,
    Contested,
}

impl FulfillmentStatus {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Proposed | Self::Committed | Self::Contested)
    }

    fn can_transition_to(self, next: Self) -> bool {
        use FulfillmentStatus::*;
        self == next
            || matches!(
                (self, next),
                (Proposed, Committed | Cancelled | Contested)
                    | (Committed, Fulfilled | Cancelled | Contested)
                    | (Contested, Committed | Fulfilled | Cancelled)
            )
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryEdgeKind {
    EvolvesReplaces,
    EvolvesEnriches,
    EvolvesConfirms,
    EvolvesChallenges,
    Owns,
    DependsOn,
    AppliesTo,
    RelatesTo,
}

impl MemoryEdgeKind {
    pub fn is_evolves(self) -> bool {
        matches!(
            self,
            Self::EvolvesReplaces
                | Self::EvolvesEnriches
                | Self::EvolvesConfirms
                | Self::EvolvesChallenges
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthorityGrade {
    Agent,
    Owner,
    FormalEvidence,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryItem {
    pub item_id: String,
    pub kind: MemoryKind,
    pub subject_key: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope_version: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_blob_sha256: Option<String>,
    pub title: String,
    pub body_text: Option<String>,
    pub body_blob_sha256: Option<String>,
    pub epistemic_level: EpistemicLevel,
    pub date_precision: DatePrecision,
    #[serde(default, with = "integer::optional")]
    pub occurred_from_utc_us: Option<i64>,
    #[serde(default, with = "integer::optional")]
    pub occurred_to_utc_us: Option<i64>,
    #[serde(default, with = "integer::optional")]
    pub valid_from_utc_us: Option<i64>,
    #[serde(default, with = "integer::optional")]
    pub valid_to_utc_us: Option<i64>,
    #[serde(default, with = "integer::optional")]
    pub expires_utc_us: Option<i64>,
    pub author: String,
    pub status: MemoryStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ItemEvidence {
    pub item_id: String,
    pub anchor_id: Option<String>,
    pub occurrence_id: Option<String>,
    pub role: ItemEvidenceRole,
    pub source_family_hash: String,
}

pub type EvidenceKey = (
    String,
    Option<String>,
    Option<String>,
    ItemEvidenceRole,
    String,
);

impl ItemEvidence {
    pub fn inputs(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.anchor_id
            .as_deref()
            .map(|id| ("anchor", id))
            .into_iter()
            .chain(self.occurrence_id.as_deref().map(|id| ("occurrence", id)))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Commitment {
    pub item_id: String,
    pub promisor_entity_id: String,
    pub promisee_entity_id: String,
    pub matter_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_blob_sha256: Option<String>,
    pub condition_text: Option<String>,
    #[serde(default, with = "integer::optional")]
    pub due_utc_us: Option<i64>,
    pub fulfillment_status: FulfillmentStatus,
    pub status_anchor_id: Option<String>,
}

impl Commitment {
    pub fn apply_update(&mut self, update: &CommitmentUpdate) -> Result<()> {
        require(
            self.item_id == update.item_id
                && self
                    .fulfillment_status
                    .can_transition_to(update.fulfillment_status)
                && nonempty(&[&update.update_id, &update.actor, &update.rationale]),
            "invalid commitment update or status transition",
        )?;
        if self.fulfillment_status != update.fulfillment_status || update.status_anchor_id.is_some()
        {
            self.status_anchor_id.clone_from(&update.status_anchor_id);
        }
        self.fulfillment_status = update.fulfillment_status;
        if update.condition_text.is_some() || update.body_blob_sha256.is_some() {
            self.condition_text.clone_from(&update.condition_text);
            self.body_blob_sha256.clone_from(&update.body_blob_sha256);
        }
        if let Some(due) = update.due_utc_us {
            self.due_utc_us = Some(due);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommitmentUpdate {
    pub update_id: String,
    pub item_id: String,
    pub fulfillment_status: FulfillmentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_blob_sha256: Option<String>,
    pub condition_text: Option<String>,
    #[serde(default, with = "integer::optional")]
    pub due_utc_us: Option<i64>,
    pub status_anchor_id: Option<String>,
    pub actor: String,
    pub rationale: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryEdge {
    pub edge_id: String,
    pub from_id: String,
    pub to_id: String,
    pub edge_kind: MemoryEdgeKind,
    pub scope: String,
    #[serde(default, with = "integer::optional")]
    pub valid_from_utc_us: Option<i64>,
    #[serde(default, with = "integer::optional")]
    pub valid_to_utc_us: Option<i64>,
    pub authority_grade: AuthorityGrade,
    pub basis_anchor_id: Option<String>,
    pub rationale: String,
}

fn nonempty(values: &[&str]) -> bool {
    values.iter().all(|value| !value.trim().is_empty())
}

fn valid_interval(from: Option<i64>, to: Option<i64>) -> bool {
    from.zip(to).is_none_or(|(from, to)| from <= to)
}

impl Ledger {
    pub(crate) fn require_memory(&self, id: &str) -> Result<&Stamped<MemoryItem>> {
        if let Some(rule) = self.forgotten_memory(id) {
            return Err(error("FORGOTTEN", rule));
        }
        self.memory_items
            .get(id)
            .ok_or_else(|| error("NOT_FOUND", "memory item"))
    }

    fn memory_anchor(&self, id: &str) -> Result<u64> {
        let row = self
            .anchors
            .get(id)
            .ok_or_else(|| error("NOT_FOUND", "memory evidence anchor"))?;
        if let Some(rule) = self.forgotten(Some(&row.value.revision_id), None, None) {
            return Err(error("FORGOTTEN", &rule.forget_id));
        }
        Ok(row.seq)
    }

    pub fn forgotten_memory(&self, id: &str) -> Option<&str> {
        self.forgotten_memory_items.get(id).map(String::as_str)
    }

    pub fn block_memory(&mut self, item_id: String, forget_id: String) {
        if let Some(item) = self.memory_items.get_mut(&item_id) {
            item.value.status = MemoryStatus::Forgotten;
        }
        self.forgotten_memory_items.insert(item_id, forget_id);
    }

    pub(crate) fn forget_memory_projection(&mut self, receipt: &ForgetReceipt) {
        for derived in &receipt.invalidated_derived {
            if derived.kind == "memory_item" {
                self.block_memory(derived.id.clone(), receipt.forget_id.clone());
            } else if derived.kind == "observation" {
                self.block_observation(derived.id.clone(), receipt.forget_id.clone());
            }
        }
    }

    pub(crate) fn validate_memory_forget(&mut self, receipt: &ForgetReceipt) -> Result<()> {
        let rule = &self.forget_rules[&receipt.forget_id].value;
        let mut revisions = BTreeSet::new();
        let mut digests = BTreeSet::new();
        digests.extend(rule.fingerprint_sha256.as_deref());
        if rule.target_kind == "fingerprint" {
            digests.insert(&rule.target_key);
        }
        if rule.target_kind == "anchor"
            && let Some(anchor) = self.anchors.get(&rule.target_key)
        {
            revisions.insert(anchor.value.revision_id.as_str());
        }
        if rule.target_kind == "occurrence"
            && let Some((revision, _)) = rule
                .target_key
                .strip_prefix("local:")
                .and_then(|text| text.split_once(':'))
        {
            revisions.insert(revision);
        }
        for id in &receipt.co_witness_occurrences {
            let matched = self
                .record_occurrences
                .get(id)
                .ok_or_else(|| error("INVALID_RECORD", "missing co-witness occurrence"))?;
            revisions.insert(matched.value.revision_id.as_str());
        }
        revisions.extend(self.record_occurrences.values().filter_map(|row| {
            let occurrence = &row.value;
            (rule.matches(
                None,
                Some(&occurrence.occurrence_id),
                Some(&occurrence.quote_sha256),
            ))
            .then_some(occurrence.revision_id.as_str())
        }));
        revisions.extend(self.revisions.values().filter_map(|row| {
            let revision = &row.value;
            (rule.matches(
                Some(&revision.revision_id),
                None,
                Some(&revision.blob_sha256),
            ) || self
                .erasable_blobs
                .get(&revision.blob_sha256)
                .is_some_and(|blob| {
                    receipt
                        .destroyed_key_ids
                        .binary_search(&blob.value.key_id)
                        .is_ok()
                }))
            .then_some(revision.revision_id.as_str())
        }));
        let aliases = revisions
            .iter()
            .filter_map(|id| self.revisions.get(*id))
            .filter_map(|row| {
                self.erasable_blobs
                    .contains_key(&row.value.blob_sha256)
                    .then_some(row.value.blob_sha256.as_str())
            })
            .collect::<BTreeSet<_>>();
        revisions.extend(self.revisions.values().filter_map(|row| {
            aliases
                .contains(row.value.blob_sha256.as_str())
                .then_some(row.value.revision_id.as_str())
        }));
        digests.extend(
            revisions
                .iter()
                .filter_map(|id| self.revisions.get(*id))
                .map(|row| row.value.blob_sha256.as_str()),
        );
        digests.extend(
            self.erasable_blobs
                .values()
                .filter(|b| {
                    receipt
                        .destroyed_key_ids
                        .binary_search(&b.value.key_id)
                        .is_ok()
                })
                .map(|b| b.value.sha256.as_str()),
        );
        let mut queue = VecDeque::new();
        let mut invalidated = BTreeSet::new();
        if rule.target_kind == "observation" {
            queue.push_back(("observation", rule.target_key.as_str()));
            invalidated.insert(("observation", rule.target_key.as_str()));
        }
        for id in &revisions {
            queue.push_back(("source_revision", *id));
        }
        for (id, row) in &self.anchors {
            if revisions.contains(row.value.revision_id.as_str()) {
                queue.push_back(("anchor", id));
            }
        }
        for (id, row) in &self.record_occurrences {
            if revisions.contains(row.value.revision_id.as_str()) {
                queue.push_back(("occurrence", id));
            }
        }
        for (id, row) in &self.memory_items {
            if (rule.target_kind == "memory_item" && &rule.target_key == id)
                || row
                    .value
                    .body_blob_sha256
                    .as_deref()
                    .is_some_and(|digest| digests.contains(digest))
                || row
                    .value
                    .input_blob_sha256
                    .as_deref()
                    .is_some_and(|d| digests.contains(d))
            {
                queue.push_back(("memory_item", id));
                invalidated.insert(("memory_item", id.as_str()));
            }
        }
        let mut reverse = BTreeMap::<_, Vec<_>>::new();
        for input in self.derivation_inputs.values().map(|row| &row.value) {
            reverse
                .entry((input.input_kind.as_str(), input.input_id.as_str()))
                .or_default()
                .push((input.derived_kind.as_str(), input.derived_id.as_str()));
        }
        let mut seen = BTreeSet::new();
        while let Some(input) = queue.pop_front() {
            if seen.insert(input)
                && let Some(outputs) = reverse.get(&input)
            {
                for &output in outputs {
                    if invalidated.insert(output) {
                        queue.push_back(output);
                    }
                }
            }
        }
        require(
            invalidated
                .into_iter()
                .filter(|(kind, _)| matches!(*kind, "memory_item" | "observation"))
                .eq(receipt
                    .invalidated_derived
                    .iter()
                    .filter(|value| matches!(value.kind.as_str(), "memory_item" | "observation"))
                    .map(|val| (val.kind.as_str(), val.id.as_str()))),
            "hard forget receipt differs from replayed memory lineage",
        )?;
        self.blocked_revisions.extend(
            revisions
                .into_iter()
                .map(|id| (id.into(), receipt.forget_id.clone())),
        );
        Ok(())
    }

    fn memory_retracted_at(&self, id: &str, known_seq: u64) -> bool {
        self.forget_rules.values().any(|rule| {
            rule.seq <= known_seq
                && rule.value.mode == "audit_retract"
                && rule.value.target_kind == "memory_item"
                && rule.value.target_key == id
        })
    }

    pub fn memory_as_of(&self, id: &str, d: i64, k: u64) -> Result<MemoryItem> {
        self.root(k)?;
        self.require_memory(id)?;
        let item = &self.memory_origins[id];
        if item.seq > k || item.value.valid_from_utc_us.is_some_and(|from| d < from) {
            return Err(error("NOT_FOUND", "memory item at requested watermark"));
        }
        let value = &item.value;
        let mut projected = value.clone();
        let replacement = self.memory_edges.values().filter(|edge| {
            edge.seq <= k
                && edge.value.to_id == id
                && edge.value.edge_kind == MemoryEdgeKind::EvolvesReplaces
                && edge.value.valid_from_utc_us.is_none_or(|from| from <= d)
                && edge.value.valid_to_utc_us.is_none_or(|to| d < to)
                && edge
                    .value
                    .basis_anchor_id
                    .as_deref()
                    .is_none_or(|id| self.memory_anchor(id).is_ok())
                && self.forgotten_memory(&edge.value.from_id).is_none()
                && !self.memory_retracted_at(&edge.value.from_id, k)
        });
        for edge in replacement {
            projected.status = MemoryStatus::Superseded;
            if let Some(from) = edge.value.valid_from_utc_us {
                projected.valid_to_utc_us =
                    Some(projected.valid_to_utc_us.map_or(from, |to| to.min(from)));
            }
        }
        if self.memory_retracted_at(id, k) {
            projected.status = MemoryStatus::Retracted;
        } else if projected.status == MemoryStatus::Active
            && [projected.valid_to_utc_us, projected.expires_utc_us]
                .into_iter()
                .flatten()
                .any(|end| d >= end)
        {
            projected.status = MemoryStatus::Expired;
        }
        if projected.body_text.is_none()
            && let Some(digest) = &projected.body_blob_sha256
        {
            match self.bytes(digest) {
                Ok(raw) => projected.restore_body(raw)?,
                Err(e) if e.code == "MISSING_BLOB" && !self.erasable_blobs.contains_key(digest) => {
                }
                Err(e) => return Err(e),
            }
        }
        Ok(projected)
    }

    pub fn commitment_as_of(&self, id: &str, d: i64, k: u64) -> Result<Commitment> {
        self.memory_as_of(id, d, k)?;
        let mut commitment = self
            .commitment_origins
            .get(id)
            .filter(|row| row.seq <= k)
            .ok_or_else(|| error("NOT_FOUND", "commitment at requested watermark"))?
            .value
            .clone();
        if let Some(digest) = &commitment.body_blob_sha256 {
            commitment.restore_condition(self.bytes(digest)?)?;
        }
        let mut updates = self
            .commitment_updates
            .values()
            .filter(|row| row.seq <= k && row.value.item_id == id)
            .collect::<Vec<_>>();
        // The transaction row order breaks ties when multiple transitions share a sequence.
        updates.sort_by_key(|row| {
            (
                row.seq,
                self.commitment_update_ordinals[&row.value.update_id],
            )
        });
        for update in updates {
            let mut value = update.value.clone();
            if let Some(digest) = &value.body_blob_sha256 {
                value.restore_condition(self.bytes(digest)?)?;
            }
            commitment.apply_update(&value)?;
        }
        Ok(commitment)
    }

    pub(crate) fn apply_memory_row(&mut self, row: &Row, seq: u64) -> Result<()> {
        match row {
            Row::MemoryItem(item) => {
                require(
                    nonempty(&[
                        &item.item_id,
                        &item.subject_key,
                        &item.scope,
                        &item.title,
                        &item.author,
                    ]) && item.title.chars().count() <= 256
                        && (item.body_text.is_some() || item.body_blob_sha256.is_some())
                        && item.status == MemoryStatus::Active
                        && valid_interval(item.occurred_from_utc_us, item.occurred_to_utc_us)
                        && valid_interval(item.valid_from_utc_us, item.valid_to_utc_us),
                    "invalid new memory item",
                )?;
                for digest in item.body_blob_sha256.iter().chain(&item.input_blob_sha256) {
                    require(self.blobs.contains_key(digest), "missing memory body blob")?;
                    if let Some(rule) = self.forgotten(None, None, Some(digest)).or_else(|| {
                        self.revisions
                            .values()
                            .filter(|revision| &revision.value.blob_sha256 == digest)
                            .find_map(|revision| {
                                self.blocked_revisions
                                    .get(&revision.value.revision_id)
                                    .and_then(|id| self.forget_rules.get(id))
                                    .map(|rule| &rule.value)
                            })
                    }) {
                        return Err(error("FORGOTTEN", &rule.forget_id));
                    }
                }
                ledger::insert(&mut self.memory_origins, item.item_id.clone(), item, seq)?;
                ledger::insert(&mut self.memory_items, item.item_id.clone(), item, seq)
            }
            Row::ItemEvidence(evidence) => {
                self.require_memory(&evidence.item_id)?;
                require(
                    evidence.inputs().next().is_some() && is_digest(&evidence.source_family_hash),
                    "invalid item evidence",
                )?;
                for (kind, id) in evidence.inputs() {
                    let input_seq = if kind == "anchor" {
                        self.memory_anchor(id)?
                    } else {
                        let row = self
                            .record_occurrences
                            .get(id)
                            .ok_or_else(|| error("NOT_FOUND", "memory evidence occurrence"))?;
                        if let Some(rule) = self.forgotten(
                            Some(&row.value.revision_id),
                            Some(id),
                            Some(&row.value.quote_sha256),
                        ) {
                            return Err(error("FORGOTTEN", &rule.forget_id));
                        }
                        row.seq
                    };
                    self.add_memory_input(&evidence.item_id, kind, id, input_seq, seq);
                }
                self.item_evidence
                    .entry((
                        evidence.item_id.clone(),
                        evidence.anchor_id.clone(),
                        evidence.occurrence_id.clone(),
                        evidence.role,
                        evidence.source_family_hash.clone(),
                    ))
                    .or_insert_with(|| Stamped {
                        seq,
                        value: evidence.clone(),
                    });
                Ok(())
            }
            Row::Commitment(commitment) => {
                let item = self.require_memory(&commitment.item_id)?;
                require(
                    item.value.kind == MemoryKind::Commitment
                        && nonempty(&[
                            &commitment.promisor_entity_id,
                            &commitment.promisee_entity_id,
                            &commitment.matter_key,
                        ]),
                    "invalid commitment item or parties",
                )?;
                self.add_status_input(
                    &commitment.item_id,
                    commitment.status_anchor_id.as_deref(),
                    seq,
                )?;
                ledger::insert(
                    &mut self.commitment_origins,
                    commitment.item_id.clone(),
                    commitment,
                    seq,
                )?;
                ledger::insert(
                    &mut self.commitments,
                    commitment.item_id.clone(),
                    commitment,
                    seq,
                )
            }
            Row::CommitmentUpdate(update) => {
                self.require_memory(&update.item_id)?;
                self.add_status_input(&update.item_id, update.status_anchor_id.as_deref(), seq)?;
                self.commitments
                    .get_mut(&update.item_id)
                    .ok_or_else(|| error("NOT_FOUND", "commitment"))?
                    .value
                    .apply_update(update)?;
                self.commitment_update_ordinals
                    .insert(update.update_id.clone(), self.commitment_updates.len());
                ledger::insert(
                    &mut self.commitment_updates,
                    update.update_id.clone(),
                    update,
                    seq,
                )
            }
            Row::MemoryEdge(edge) => {
                self.validate_skill_replacement(edge)?;
                let to = self.require_memory(&edge.to_id)?;
                if let Some(rule) = self.forgotten_memory(&edge.from_id) {
                    return Err(error("FORGOTTEN", rule));
                }
                let follows = !edge.edge_kind.is_evolves()
                    || self.require_memory(&edge.from_id)?.seq >= to.seq;
                require(
                    edge.from_id != edge.to_id
                        && follows
                        && nonempty(&[&edge.edge_id, &edge.from_id, &edge.scope, &edge.rationale])
                        && valid_interval(edge.valid_from_utc_us, edge.valid_to_utc_us),
                    "invalid memory edge",
                )?;
                if let Some(anchor) = &edge.basis_anchor_id {
                    self.memory_anchor(anchor)?;
                }
                ledger::insert(&mut self.memory_edges, edge.edge_id.clone(), edge, seq)?;
                if edge.edge_kind == MemoryEdgeKind::EvolvesReplaces {
                    let old = &mut self
                        .memory_items
                        .get_mut(&edge.to_id)
                        .expect("checked target")
                        .value;
                    if old.status == MemoryStatus::Active {
                        old.status = MemoryStatus::Superseded;
                    }
                    if let Some(from) = edge.valid_from_utc_us {
                        old.valid_to_utc_us =
                            Some(old.valid_to_utc_us.map_or(from, |to| to.min(from)));
                    }
                }
                Ok(())
            }
            _ => unreachable!("non-memory row"),
        }
    }

    fn add_status_input(&mut self, item_id: &str, anchor: Option<&str>, seq: u64) -> Result<()> {
        if let Some(id) = anchor {
            let input_seq = self.memory_anchor(id)?;
            self.add_memory_input(item_id, "anchor", id, input_seq, seq);
        }
        Ok(())
    }

    pub(crate) fn add_memory_input(
        &mut self,
        item_id: &str,
        kind: &str,
        id: &str,
        input_seq: u64,
        seq: u64,
    ) {
        let value = DerivationInput {
            derived_kind: "memory_item".into(),
            derived_id: item_id.into(),
            input_kind: kind.into(),
            input_id: id.into(),
            input_seq,
        };
        self.derivation_inputs
            .entry((
                value.derived_kind.clone(),
                value.derived_id.clone(),
                value.input_kind.clone(),
                value.input_id.clone(),
            ))
            .or_insert(Stamped { seq, value });
    }

    pub(crate) fn validate_memory_derivation(&self, input: &DerivationInput) -> Result<()> {
        for (kind, id) in [
            (&input.input_kind, &input.input_id),
            (&input.derived_kind, &input.derived_id),
        ] {
            if kind == "memory_item"
                && let Some(rule) = self.forgotten_memory(id)
            {
                return Err(error("FORGOTTEN", rule));
            }
        }
        Ok(())
    }

    pub fn memory_lineage_as_of(
        &self,
        id: &str,
        d: i64,
        k: u64,
    ) -> Result<Vec<&Stamped<MemoryEdge>>> {
        self.memory_as_of(id, d, k)?;
        let mut edges = self
            .memory_edges
            .values()
            .filter(|row| {
                let edge = &row.value;
                row.seq <= k
                    && (edge.from_id == id || edge.to_id == id)
                    && edge.valid_from_utc_us.is_none_or(|from| from <= d)
                    && edge.valid_to_utc_us.is_none_or(|to| d < to)
                    && self
                        .memory_as_of(&edge.to_id, d, k)
                        .is_ok_and(|item| item.status != MemoryStatus::Retracted)
                    && (self
                        .memory_as_of(&edge.from_id, d, k)
                        .is_ok_and(|item| item.status != MemoryStatus::Retracted)
                        || (!edge.edge_kind.is_evolves()
                            && self
                                .memory_items
                                .get(&edge.from_id)
                                .is_none_or(|item| item.seq > k)))
                    && edge
                        .basis_anchor_id
                        .as_deref()
                        .is_none_or(|id| self.memory_anchor(id).is_ok())
            })
            .collect::<Vec<_>>();
        edges.sort_by_key(|row| (row.seq, &row.value.edge_id));
        Ok(edges)
    }

    pub fn challenged_memory_as_of(&self, id: &str, d: i64, k: u64) -> Result<BTreeSet<&str>> {
        Ok(self
            .memory_lineage_as_of(id, d, k)?
            .into_iter()
            .filter_map(|row| {
                let edge = &row.value;
                (edge.edge_kind == MemoryEdgeKind::EvolvesChallenges
                    && [&edge.from_id, &edge.to_id].into_iter().all(|endpoint| {
                        self.memory_as_of(endpoint, d, k)
                            .is_ok_and(|item| item.status == MemoryStatus::Active)
                    }))
                .then_some(if edge.from_id == id {
                    edge.to_id.as_str()
                } else {
                    edge.from_id.as_str()
                })
            })
            .collect())
    }
}
