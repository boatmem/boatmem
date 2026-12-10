use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(crate) struct Payloads {
    pub(super) bytes: BTreeMap<String, Vec<u8>>,
    encrypted: Vec<erasable::Encrypted>,
}

impl Payloads {
    fn seal(&mut self, owner: &str, text: DerivedText) -> Result<String> {
        let raw = canonical(&DerivedEnvelope {
            boatmem_erasable_envelope: 1,
            record_id: owner.into(),
            text,
        })?;
        let digest = sha256(&raw);
        self.encrypted
            .push(erasable::Encrypted::new(&raw, digest.clone())?);
        self.bytes.insert(digest.clone(), raw);
        Ok(digest)
    }
    pub(crate) fn commit(
        self,
        conn: &Connection,
        ledger: Ledger,
        wall: i64,
        rows: Vec<Row>,
    ) -> Result<Transaction> {
        commit_with_payload(conn, ledger, wall, rows, &self.bytes, &self.encrypted)
    }
}

pub(crate) fn prepare(
    conn: &Connection,
    seq: u64,
    mut rows: Vec<Row>,
    enabled: bool,
) -> Result<(Vec<Row>, Payloads)> {
    let mut payloads = Payloads::default();
    let mut conditions = BTreeMap::new();
    let mut memories = BTreeMap::new();
    if enabled {
        for row in &rows {
            if let Row::Commitment(c) = row {
                conditions.insert(c.item_id.clone(), c.condition_text.clone());
            }
        }
        for row in &mut rows {
            if let Row::MemoryItem(m) = row {
                require(
                    !m.title.trim().is_empty()
                        && m.title.chars().count() <= 256
                        && (m.body_text.is_some() || m.body_blob_sha256.is_some()),
                    "invalid memory text",
                )?;
                if let Some(source) = m.body_blob_sha256.take() {
                    let raw = erasable::bytes(conn, 5, seq, &source)?;
                    if m.body_text.is_none() {
                        m.body_text = String::from_utf8(raw).ok();
                    }
                    m.input_blob_sha256 = Some(source);
                }
                let digest = payloads.seal(
                    &m.item_id,
                    DerivedText::Memory {
                        title: std::mem::take(&mut m.title),
                        body_text: m.body_text.take(),
                        condition_text: conditions.remove(&m.item_id).flatten(),
                    },
                )?;
                m.title = format!("enc:{digest}");
                m.envelope_version = Some(1);
                m.body_blob_sha256 = Some(digest.clone());
                memories.insert(m.item_id.clone(), digest);
            }
        }
    }
    let mut protected = BTreeSet::new();
    if !enabled {
        for row in &rows {
            if let Row::MemoryItem(item) = row
                && let Some(digest) = &item.body_blob_sha256
                && conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM erasable_payloads WHERE sha256=?)",
                        [digest],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(sql)?
            {
                protected.insert(item.item_id.clone());
            }
        }
    }
    for row in &mut rows {
        match row {
            Row::Commitment(c)
                if c.condition_text.is_some()
                    && (enabled
                        || protected.contains(&c.item_id)
                        || encrypted_item(conn, &c.item_id)?) =>
            {
                let condition_text = c.condition_text.take().unwrap();
                c.body_blob_sha256 = Some(match memories.get(&c.item_id) {
                    Some(d) => d.clone(),
                    None => {
                        payloads.seal(&c.item_id, DerivedText::Commitment { condition_text })?
                    }
                });
            }
            Row::CommitmentUpdate(u)
                if u.condition_text.is_some()
                    && (enabled
                        || protected.contains(&u.item_id)
                        || encrypted_item(conn, &u.item_id)?) =>
            {
                u.body_blob_sha256 = Some(payloads.seal(
                    &u.update_id,
                    DerivedText::Update {
                        condition_text: u.condition_text.take().unwrap(),
                    },
                )?);
            }
            Row::Observation(o) if enabled => {
                o.validate()?;
                o.metadata.concept_hashes = o
                    .metadata
                    .concept_id
                    .iter()
                    .chain(&o.metadata.alias_tags)
                    .map(|key| concept_hash(key))
                    .collect();
                let digest = payloads.seal(
                    &o.observation_id,
                    DerivedText::Observation {
                        trigger_context: o.metadata.trigger_context.take(),
                        concept_id: o.metadata.concept_id.take(),
                        alias_tags: std::mem::take(&mut o.metadata.alias_tags),
                        summary: std::mem::take(&mut o.summary),
                        counterexamples: std::mem::take(&mut o.counterexamples),
                    },
                )?;
                o.summary = format!("enc:{digest}");
                o.body_blob_sha256 = Some(digest);
            }
            _ => {}
        }
    }
    let mut all: Vec<_> = payloads
        .encrypted
        .iter()
        .map(erasable::Encrypted::row)
        .collect();
    all.append(&mut rows);
    Ok((all, payloads))
}
pub(super) fn encrypted_item(conn: &Connection, id: &str) -> Result<bool> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_items m JOIN erasable_payloads p ON m.body_blob_sha256=p.sha256 WHERE item_id=?)",[id],|r| r.get(0)).map_err(sql)
}
