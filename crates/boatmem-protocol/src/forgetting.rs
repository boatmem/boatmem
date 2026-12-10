use crate::*;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DatePrecision {
    Year,
    Month,
    Day,
    Second,
    Microsecond,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ErasableBlob {
    pub sha256: String,
    pub byte_len: usize,
    pub key_id: String,
    pub ciphertext_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ForgetRule {
    pub forget_id: String,
    pub mode: String,
    pub target_kind: String,
    pub target_key: String,
    pub fingerprint_sha256: Option<String>,
    pub reason: String,
    pub authority: String,
}

impl ForgetRule {
    pub fn validate(&self) -> Result<()> {
        require(
            (self.mode == "hard_forget"
                && matches!(
                    self.target_kind.as_str(),
                    "source_revision"
                        | "occurrence"
                        | "anchor"
                        | "fingerprint"
                        | "memory_item"
                        | "observation"
                )
                || self.mode == "observation_reject"
                    && (self.target_kind == "observation"
                        || self.target_kind == "concept_deny"
                            && self.authority == "owner"
                            && self.fingerprint_sha256.is_none())
                || self.mode == "audit_retract"
                    && self.target_kind == "memory_item"
                    && self.fingerprint_sha256.is_none())
                && [
                    &self.forget_id,
                    &self.target_key,
                    &self.reason,
                    &self.authority,
                ]
                .iter()
                .all(|s| !s.trim().is_empty())
                && (self.target_kind != "fingerprint" || is_digest(&self.target_key))
                && self.fingerprint_sha256.as_deref().is_none_or(is_digest),
            "invalid hard forget selector or authority",
        )
    }

    pub fn matches(
        &self,
        revision: Option<&str>,
        occurrence: Option<&str>,
        fingerprint: Option<&str>,
    ) -> bool {
        self.mode == "hard_forget"
            && (match self.target_kind.as_str() {
                "source_revision" => revision == Some(&self.target_key),
                "occurrence" => occurrence == Some(&self.target_key),
                "fingerprint" => fingerprint == Some(&self.target_key),
                _ => false,
            } || fingerprint.is_some() && self.fingerprint_sha256.as_deref() == fingerprint)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct DerivedRef {
    pub kind: String,
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ForgetReceipt {
    pub receipt_id: String,
    pub forget_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub co_witness_occurrences: Vec<String>,
    pub destroyed_key_ids: Vec<String>,
    pub invalidated_derived: Vec<DerivedRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DerivationInput {
    pub derived_kind: String,
    pub derived_id: String,
    pub input_kind: String,
    pub input_id: String,
    #[serde(with = "integer")]
    pub input_seq: u64,
}

impl DerivationInput {
    pub fn validate(&self) -> Result<()> {
        require(
            matches!(
                self.derived_kind.as_str(),
                "observation" | "working_set" | "dossier" | "skill" | "memory_item"
            ) && matches!(
                self.input_kind.as_str(),
                "source_revision" | "occurrence" | "anchor" | "memory_item" | "observation"
            ) && !self.derived_id.trim().is_empty()
                && !self.input_id.trim().is_empty(),
            "invalid derivation input",
        )
    }
}

impl Row {
    pub fn is_working_memory(&self) -> bool {
        matches!(
            self,
            Row::MemoryItem(_)
                | Row::ItemEvidence(_)
                | Row::Commitment(_)
                | Row::CommitmentUpdate(_)
                | Row::MemoryEdge(_)
                | Row::CaseSkill(_)
        )
    }

    pub fn check_schema(&self, meta: &StoreMeta) -> Result<()> {
        if meta.schema_version < 5
            && (matches!(
                self,
                Row::Observation(_)
                    | Row::ErasableBlob(_)
                    | Row::ForgetRule(_)
                    | Row::ForgetReceipt(_)
                    | Row::DerivationInput(_)
                    | Row::MemoryItem(_)
                    | Row::ItemEvidence(_)
                    | Row::Commitment(_)
                    | Row::CommitmentUpdate(_)
                    | Row::MemoryEdge(_)
                    | Row::CaseSkill(_)
            ) || matches!(self, Row::RecordOccurrence(row) if row.date_precision.is_some()))
        {
            return Err(error("SCHEMA_VERSION", "row requires schema v5"));
        }
        Ok(())
    }
}
