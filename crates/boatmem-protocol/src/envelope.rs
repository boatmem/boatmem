use crate::*;

/// Owner and record kind domain-separate independently erasable texts with identical content.
#[derive(Serialize, Deserialize)]
pub struct DerivedEnvelope {
    pub boatmem_erasable_envelope: u8,
    pub record_id: String,
    #[serde(flatten)]
    pub text: DerivedText,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DerivedText {
    Memory {
        title: String,
        body_text: Option<String>,
        condition_text: Option<String>,
    },
    Commitment {
        condition_text: String,
    },
    Update {
        condition_text: String,
    },
    Observation {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trigger_context: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        concept_id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        alias_tags: Vec<String>,
        summary: String,
        counterexamples: Vec<String>,
    },
}

impl DerivedEnvelope {
    pub fn decode(raw: &[u8], owner: &str) -> Result<DerivedText> {
        let envelope: Self = strict_json(raw)?;
        require(
            envelope.boatmem_erasable_envelope == 1 && envelope.record_id == owner,
            "invalid derived envelope version or owner",
        )?;
        Ok(envelope.text)
    }
}

impl MemoryItem {
    pub fn restore_body(&mut self, raw: &[u8]) -> Result<()> {
        if self.envelope_version.is_some() {
            let DerivedText::Memory {
                title, body_text, ..
            } = DerivedEnvelope::decode(raw, &self.item_id)?
            else {
                return Err(error("INVALID_PAYLOAD", "expected memory envelope"));
            };
            self.title = title;
            self.body_text = body_text;
        } else {
            self.body_text = std::str::from_utf8(raw).ok().map(str::to_owned);
        }
        Ok(())
    }
}

impl Commitment {
    pub fn restore_condition(&mut self, raw: &[u8]) -> Result<()> {
        self.condition_text = match DerivedEnvelope::decode(raw, &self.item_id)? {
            DerivedText::Memory { condition_text, .. } => condition_text,
            DerivedText::Commitment { condition_text } => Some(condition_text),
            _ => return Err(error("INVALID_PAYLOAD", "expected commitment condition")),
        };
        Ok(())
    }
}

impl CommitmentUpdate {
    pub fn restore_condition(&mut self, raw: &[u8]) -> Result<()> {
        let DerivedText::Update { condition_text } = DerivedEnvelope::decode(raw, &self.update_id)?
        else {
            return Err(error("INVALID_PAYLOAD", "expected update envelope"));
        };
        self.condition_text = Some(condition_text);
        Ok(())
    }
}

impl Observation {
    pub fn restore_summary(&mut self, raw: &[u8]) -> Result<()> {
        let DerivedText::Observation {
            summary,
            trigger_context,
            concept_id,
            alias_tags,
            counterexamples,
        } = DerivedEnvelope::decode(raw, &self.observation_id)?
        else {
            return Err(error("INVALID_PAYLOAD", "expected observation envelope"));
        };
        let hashes: Vec<_> = concept_id
            .iter()
            .chain(&alias_tags)
            .map(|s| sha256(s.as_bytes()))
            .collect();
        require(
            self.metadata.concept_hashes == hashes
                || self.metadata.concept_hashes.iter().cloned().eq(concept_id
                    .iter()
                    .chain(&alias_tags)
                    .map(|s| concept_hash(s))),
            "observation concept commitment mismatch",
        )?;
        self.metadata.trigger_context = trigger_context;
        self.metadata.concept_id = concept_id;
        self.metadata.alias_tags = alias_tags;
        self.metadata.concept_hashes.clear();
        self.summary = summary;
        self.counterexamples = counterexamples;
        Ok(())
    }
}

impl Ledger {
    /// Even after key destruction the row must still reference a committed, owner-scoped payload
    /// from the same transaction. When bytes survive, also authenticate the envelope shape.
    pub(crate) fn validate_derived_envelope(&self, row: &Row, seq: u64) -> Result<()> {
        let digest = match row {
            Row::MemoryItem(m) if m.envelope_version.is_some() => {
                require(
                    m.envelope_version == Some(1)
                        && m.body_text.is_none()
                        && m.input_blob_sha256
                            .as_ref()
                            .is_none_or(|d| self.blobs.contains_key(d)),
                    "invalid encrypted memory",
                )?;
                Some(
                    m.body_blob_sha256
                        .as_deref()
                        .ok_or_else(|| error("MISSING_BLOB", "memory envelope"))?,
                )
            }
            Row::Observation(o) => o.body_blob_sha256.as_deref(),
            Row::Commitment(c) => c.body_blob_sha256.as_deref(),
            Row::CommitmentUpdate(u) => u.body_blob_sha256.as_deref(),
            _ => None,
        };
        let Some(digest) = digest else { return Ok(()) };
        require(
            self.erasable_blobs
                .get(digest)
                .is_some_and(|b| b.seq == seq),
            "missing new erasable payload commitment",
        )?;
        let marker = format!("enc:{digest}");
        require(
            match row {
                Row::MemoryItem(m) => m.title == marker,
                Row::Observation(o) => {
                    o.summary == marker
                        && o.counterexamples.is_empty()
                        && o.metadata.trigger_context.is_none()
                        && o.metadata.concept_id.is_none()
                        && o.metadata.alias_tags.is_empty()
                }
                Row::Commitment(c) => c.condition_text.is_none(),
                Row::CommitmentUpdate(u) => u.condition_text.is_none(),
                _ => false,
            },
            "noncanonical encrypted text reference",
        )?;
        if self.has_blob_bytes(digest) {
            let raw = self.bytes(digest)?;
            match row {
                Row::MemoryItem(m) => m.clone().restore_body(raw)?,
                Row::Observation(o) => o.clone().restore_summary(raw)?,
                Row::Commitment(c) => c.clone().restore_condition(raw)?,
                Row::CommitmentUpdate(u) => u.clone().restore_condition(raw)?,
                _ => unreachable!(),
            }
        }
        Ok(())
    }
}
