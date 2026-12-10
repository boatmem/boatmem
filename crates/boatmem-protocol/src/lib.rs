mod association;
pub use association::*;
mod coverage;
pub use coverage::*;
mod entities;
pub use entities::*;
mod envelope;
pub use envelope::*;
mod forgetting;
mod ledger;
mod memory;
pub use memory::*;
mod reflection;
pub use reflection::*;
pub mod legacy;
mod state;
pub use forgetting::*;
mod wire;

pub use ledger::*;
pub use state::*;
pub use wire::*;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 5;
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, thiserror::Error)]
#[error("{code}: {message}")]
pub struct Error {
    pub code: &'static str,
    pub message: String,
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn error(code: &'static str, message: impl std::fmt::Display) -> Error {
    Error {
        code,
        message: message.to_string(),
    }
}

pub fn require(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(error("INVALID_RECORD", message))
    }
}

pub fn anchor_quote(bytes: &[u8], start: usize, end: usize) -> Result<&str> {
    let text = std::str::from_utf8(bytes).map_err(|e| error("INVALID_ANCHOR", e))?;
    require(start < end, "empty or reversed anchor")?;
    text.get(start..end).ok_or_else(|| {
        error(
            "INVALID_ANCHOR",
            "span is out of bounds or splits a UTF-8 scalar",
        )
    })
}

/// Select a nonempty UTF-8 span from an already validated text revision.
pub fn revision_span(bytes: &[u8], start: usize, end: usize) -> Result<&str> {
    let slice = bytes
        .get(start..end)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error("INVALID_ANCHOR", "invalid revision span"))?;
    std::str::from_utf8(slice).map_err(|e| error("INVALID_ANCHOR", e))
}

pub fn verify_anchor(bytes: &[u8], anchor: &Anchor) -> Result<()> {
    let quote = anchor_quote(bytes, anchor.start_byte, anchor.end_byte)?;
    require(
        sha256(quote.as_bytes()) == anchor.quote_sha256,
        "anchor quote digest mismatch",
    )
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct View {
    pub store_id: String,
    #[serde(with = "integer")]
    pub valid_at_utc_us: i64,
    #[serde(with = "integer")]
    pub known_seq: u64,
    pub snapshot_root: String,
}

pub trait Snapshot {
    fn view(&self) -> &View;
    fn ledger(&self) -> &Ledger;
    fn disclosure_guard(&self) -> Result<Option<std::fs::File>> {
        self.check_disclosure()?;
        Ok(None)
    }
    fn check_disclosure(&self) -> Result<()> {
        Ok(())
    }
}

pub trait SourceAdapter {
    fn namespace(&self) -> &str;
    fn read(&self, upstream_object_id: &str) -> Result<SourceInput>;
}

pub trait CandidateRetriever {
    fn retrieve(&self, snapshot: &dyn Snapshot, query: &str, limit: usize) -> Result<Vec<String>>;
}

pub trait CheckpointAttestor {
    fn attest(&self, checkpoint: &Checkpoint) -> Result<Vec<u8>>;
    fn verify(&self, checkpoint: &Checkpoint, attestation: &[u8]) -> Result<()>;
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub store_id: String,
    #[serde(with = "integer")]
    pub seq: u64,
    pub root: String,
}

impl std::str::FromStr for Checkpoint {
    type Err = Error;
    fn from_str(value: &str) -> Result<Self> {
        let parts: Vec<_> = value.split(':').collect();
        require(
            parts.len() == 3 && valid_store_id(parts[0]) && is_digest(parts[2]),
            "expected checkpoint store_id:seq:root",
        )?;
        let seq = parts[1]
            .parse()
            .map_err(|e| error("INVALID_CHECKPOINT", e))?;
        Ok(Self {
            store_id: parts[0].into(),
            seq,
            root: parts[2].into(),
        })
    }
}

pub fn valid_store_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit() && !b.is_ascii_uppercase()
            }
        })
        && value.as_bytes()[14] == b'4'
        && matches!(value.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceInput {
    pub namespace: String,
    pub upstream_object_id: String,
    pub upstream_version: Option<String>,
    pub media_type: String,
    pub parent_revision_id: Option<String>,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TopicSpec {
    pub topic_key: String,
    #[serde(default)]
    pub decision_keys: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CoveragePolicy {
    pub scopes: BTreeMap<String, CoverageWindow>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CoverageWindow {
    #[serde(with = "integer")]
    pub from_utc_us: i64,
    #[serde(with = "integer")]
    pub to_utc_us: i64,
}

pub fn require_v3(meta: &StoreMeta) -> Result<()> {
    if meta.schema_version < 3 {
        return Err(error("SCHEMA_VERSION", "a new schema v3 store is required"));
    }
    Ok(())
}
/// Materialized rows needed by one operation at a pinned watermark.
pub enum ReadScope<'a> {
    All,
    Projection {
        after: Option<u64>,
    },
    Search {
        revisions: &'a std::collections::BTreeSet<String>,
        after: u64,
        scan: bool,
        record_ids: &'a std::collections::BTreeSet<String>,
        rescan: &'a std::collections::BTreeSet<String>,
    },
    AssociationRevisions(&'a std::collections::BTreeSet<String>),
    FactOccurrences {
        ids: &'a std::collections::BTreeSet<String>,
        after: u64,
    },
    FactEvidence {
        anchors: &'a std::collections::BTreeSet<String>,
        occurrences: &'a std::collections::BTreeSet<String>,
    },
    Evidence {
        anchor: Option<&'a str>,
        revision: Option<&'a str>,
    },
    EvidenceContext(&'a str),
    Occurrence(&'a str),
    Entities,
    WorkbenchPeople,
    EntityNames(&'a std::collections::BTreeSet<&'a str>),
    Entity {
        id: &'a str,
        pending: bool,
    },
    Decision(&'a str),
    Candidate(&'a str),
}

/// A keyset page of documents created or changed after an optional knowledge watermark.
#[derive(Clone, Copy)]
pub struct DocumentPage<'a> {
    pub after_seq: Option<u64>,
    pub after_id: Option<&'a str>,
    pub limit: usize,
}

pub struct SearchDocument<T> {
    pub value: T,
    pub created_seq: u64,
    pub changed_seq: u64,
}

#[derive(Clone)]
pub struct MemorySearchDocument {
    pub conditions: Vec<String>,
    pub item: MemoryItem,
    pub matter_key: Option<String>,
}

pub struct FactMemoryPage<'a> {
    pub page: DocumentPage<'a>,
    pub indexed_ids: &'a std::collections::BTreeSet<String>,
    pub topic: Option<&'a str>,
    pub scope: Option<&'a str>,
    pub require_evidence: bool,
}

/// Search metadata and verified bytes pinned to one read watermark.
pub trait SearchRead {
    fn watermark(&self) -> &View;
    /// Search-relevant rows and transaction roots. Use `Snapshot` for full audit replay.
    fn metadata(&self) -> &Ledger;
    fn blob(&self, digest: &str) -> Result<std::rc::Rc<[u8]>>;
    fn scoped(&self, _scope: ReadScope<'_>) -> Result<std::borrow::Cow<'_, Ledger>> {
        Ok(std::borrow::Cow::Borrowed(self.metadata()))
    }
    fn root_at(&self, seq: u64) -> Result<String> {
        self.metadata().root(seq).map(str::to_owned)
    }
    fn forgotten(
        &self,
        revision: Option<&str>,
        occurrence: Option<&str>,
        fingerprint: Option<&str>,
    ) -> Result<Option<String>> {
        Ok(self
            .metadata()
            .forgotten(revision, occurrence, fingerprint)
            .map(|r| r.forget_id.clone()))
    }
    fn blob_for_revision(&self, revision: &str) -> Result<std::rc::Rc<[u8]>> {
        self.blob(
            &self
                .metadata()
                .revisions
                .get(revision)
                .ok_or_else(|| error("NOT_FOUND", "revision"))?
                .value
                .blob_sha256,
        )
    }
    fn has_explicit_records(&self, revision: &str) -> Result<bool> {
        Ok(self
            .metadata()
            .record_occurrences
            .values()
            .any(|o| o.seq <= self.watermark().known_seq && o.value.revision_id == revision))
    }
    fn projects_documents(&self) -> bool {
        false
    }
    /// Acquire the live erasure synchronization guard and fail closed with `FORGOTTEN`
    /// if any `hard_forget` committed after this reader's snapshot barrier.
    fn lock_outbound_disclosure(&self) -> Result<Option<std::fs::File>> {
        Ok(None)
    }
    fn memory_documents(
        &self,
        _page: DocumentPage<'_>,
    ) -> Result<Vec<SearchDocument<MemorySearchDocument>>> {
        Ok(Vec::new())
    }
    /// Effective text at each content boundary. Relation-only changes do not create versions.
    fn memory_content_versions(
        &self,
        doc: &SearchDocument<MemorySearchDocument>,
    ) -> Result<Vec<(u64, MemorySearchDocument)>> {
        // Readers without history can only attest to the current version.
        Ok(vec![(doc.changed_seq, doc.value.clone())])
    }
    fn observation_documents(
        &self,
        _page: DocumentPage<'_>,
    ) -> Result<Vec<SearchDocument<Observation>>> {
        Ok(Vec::new())
    }
    fn fact_memories(
        &self,
        _request: FactMemoryPage<'_>,
    ) -> Result<Vec<SearchDocument<MemorySearchDocument>>> {
        Ok(Vec::new())
    }
    /// An alternate source of candidates for a broad, evidence-required query.
    /// Return None when more than `limit` distinct memories have positive citations.
    fn small_evidenced_memory_set(
        &self,
        _limit: usize,
    ) -> Result<Option<std::collections::BTreeSet<String>>> {
        Ok(None)
    }
    fn fact_item_evidence(
        &self,
        _ids: &std::collections::BTreeSet<&str>,
    ) -> Result<Vec<ItemEvidence>> {
        Ok(Vec::new())
    }
    fn fact_occurrence_scope(&self, occurrence: &RecordOccurrence, scope: &str) -> Result<bool> {
        Ok(self
            .metadata()
            .revisions
            .get(&occurrence.revision_id)
            .and_then(|r| self.metadata().sources.get(&r.value.source_id))
            .is_some_and(|s| s.value.namespace == scope))
    }
    fn forget_watermark(&self) -> Result<u64> {
        Ok(0)
    }
    fn purged_documents(&self, _after: u64) -> Result<Vec<DerivedRef>> {
        Ok(Vec::new())
    }
    fn purged_revisions(&self, after: u64) -> Result<Vec<String>> {
        let ledger = self.metadata();
        Ok(ledger
            .revisions
            .values()
            .filter(|r| {
                ledger
                    .forgotten(Some(&r.value.revision_id), None, Some(&r.value.blob_sha256))
                    .is_some_and(|rule| ledger.forget_rules[&rule.forget_id].seq > after)
            })
            .map(|r| r.value.revision_id.clone())
            .collect())
    }
}
impl<T: Snapshot + ?Sized> SearchRead for T {
    fn lock_outbound_disclosure(&self) -> Result<Option<std::fs::File>> {
        self.disclosure_guard()
    }
    fn watermark(&self) -> &View {
        self.view()
    }
    fn metadata(&self) -> &Ledger {
        self.ledger()
    }
    fn scoped(&self, _scope: ReadScope<'_>) -> Result<std::borrow::Cow<'_, Ledger>> {
        self.check_disclosure()?;
        Ok(std::borrow::Cow::Borrowed(self.ledger()))
    }
    fn forget_watermark(&self) -> Result<u64> {
        Ok(self
            .ledger()
            .forget_rules
            .values()
            .filter(|r| r.value.mode == "hard_forget")
            .map(|r| r.seq)
            .max()
            .unwrap_or(0))
    }
    fn purged_documents(&self, after: u64) -> Result<Vec<DerivedRef>> {
        let ledger = self.ledger();
        Ok([
            ("memory_item", &ledger.forgotten_memory_items),
            ("observation", &ledger.forgotten_observations),
        ]
        .into_iter()
        .flat_map(|(kind, blocked)| {
            blocked.iter().filter_map(move |(id, rule)| {
                ledger
                    .forget_rules
                    .get(rule)
                    .filter(|row| row.seq > after)
                    .map(|_| DerivedRef {
                        kind: kind.into(),
                        id: id.clone(),
                    })
            })
        })
        .collect())
    }
    fn blob(&self, digest: &str) -> Result<std::rc::Rc<[u8]>> {
        self.check_disclosure()?;
        Ok(self.ledger().bytes(digest)?.into())
    }
}
#[cfg(test)]
#[test]
fn agpl3_license_matches_fsf() {
    assert_eq!(
        sha256(include_bytes!("../../../LICENSE")),
        "0d96a4ff68ad6d4b6f1f30f713b18d5184912ba8dd389f86aa7710db079abcb0"
    );
}
