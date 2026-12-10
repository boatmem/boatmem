use crate::*;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SearchChannel {
    Facts,
    Associations,
    Fused,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum AssociationKind {
    MemoryItem,
    Observation,
    RecordOccurrence,
}

impl AssociationKind {
    pub fn lineage_name(self) -> &'static str {
        match self {
            Self::MemoryItem => "memory_item",
            Self::Observation => "observation",
            Self::RecordOccurrence => "occurrence",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuthorityTag {
    Epistemic { level: EpistemicLevel },
    DerivedObservation,
    SourceRecord,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecallReason {
    LexicalSeed,
    SemanticSeed,
    GraphExpansion,
}

#[derive(Clone, Debug, Serialize)]
pub struct AssociationStep {
    pub from_kind: AssociationKind,
    pub from_id: String,
    pub to_kind: AssociationKind,
    pub to_id: String,
    pub relation: String,
    pub direction: String,
    pub via_id: Option<String>,
    pub rationale: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AssociationHit {
    pub object_kind: AssociationKind,
    pub object_id: String,
    pub memory_kind: Option<MemoryKind>,
    pub observation_kind: Option<ObservationKind>,
    pub authority_tag: AuthorityTag,
    pub title: Option<String>,
    pub excerpt: String,
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub counterexamples: Vec<String>,
    pub counterexample_matched: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub derivation_inputs: Vec<DerivationInput>,
    pub recall_reason: RecallReason,
    pub hop: usize,
    pub path: Vec<AssociationStep>,
    pub matched_terms: Vec<String>,
    pub score: f64,
    #[serde(with = "integer")]
    pub created_seq: u64,
}

#[derive(Debug, Serialize)]
pub struct AssociationResults {
    #[serde(flatten)]
    pub view: View,
    pub channel: &'static str,
    pub search_mode: &'static str,
    pub vector_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerank_status: Option<String>,
    pub hits: Vec<AssociationHit>,
    pub next_offset: Option<usize>,
    pub truncated: bool,
}
