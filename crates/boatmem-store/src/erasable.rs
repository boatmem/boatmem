use super::*;
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, aead::Aead};
use rusqlite::OptionalExtension;
use std::collections::BTreeSet;
use zeroize::Zeroizing;

pub(crate) struct Encrypted {
    commitment: ErasableBlob,
    key: Zeroizing<[u8; 32]>,
    nonce: chacha20poly1305::Nonce,
    ciphertext: Vec<u8>,
}

impl Encrypted {
    pub(crate) fn new(bytes: &[u8], digest: String) -> Result<Self> {
        use chacha20poly1305::aead::{AeadCore, OsRng, rand_core::RngCore};
        let mut key = Zeroizing::new([0u8; 32]);
        OsRng
            .try_fill_bytes(key.as_mut_slice())
            .map_err(|e| error("ENTROPY", e))?;
        let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
        let ciphertext = ChaCha20Poly1305::new((&*key).into())
            .encrypt(&nonce, bytes)
            .map_err(|_| error("INVALID_PAYLOAD", "encryption failed"))?;
        Ok(Self {
            commitment: ErasableBlob {
                sha256: digest,
                byte_len: bytes.len(),
                key_id: uuid::Uuid::new_v4().to_string(),
                ciphertext_sha256: sha256(&ciphertext),
            },
            key,
            nonce,
            ciphertext,
        })
    }

    pub(crate) fn row(&self) -> Row {
        Row::ErasableBlob(self.commitment.clone())
    }

    pub(crate) fn insert(&self, conn: &Connection, seq: u64) -> Result<()> {
        let r = &self.commitment;
        conn.execute(
            "INSERT INTO payload_keys VALUES(?,'chacha20poly1305',?,'active',?,NULL)",
            params![r.key_id, self.key.as_slice(), seq],
        )
        .map_err(sql)?;
        conn.execute(
            "INSERT INTO erasable_payloads VALUES(?,?,?,?,?,?,?,NULL)",
            params![
                r.sha256,
                r.key_id,
                self.nonce.as_slice(),
                self.ciphertext,
                r.ciphertext_sha256,
                r.byte_len,
                seq
            ],
        )
        .map_err(sql)?;
        Ok(())
    }
}

struct PayloadRow {
    digest: String,
    key: Option<Vec<u8>>,
    nonce: Vec<u8>,
    ciphertext: Option<Vec<u8>>,
    ciphertext_digest: String,
    byte_len: usize,
}

impl PayloadRow {
    fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            digest: r.get(0)?,
            key: r.get(1)?,
            nonce: r.get(2)?,
            ciphertext: r.get(3)?,
            ciphertext_digest: r.get(4)?,
            byte_len: r.get(5)?,
        })
    }
    fn decrypt(self) -> Result<Vec<u8>> {
        let key = Zeroizing::new(self.key.ok_or_else(|| error("FORGOTTEN", &self.digest))?);
        let ciphertext = self
            .ciphertext
            .ok_or_else(|| error("FORGOTTEN", &self.digest))?;
        require(
            key.len() == 32
                && self.nonce.len() == 12
                && sha256(&ciphertext) == self.ciphertext_digest,
            "invalid ciphertext commitment",
        )?;
        let cipher = ChaCha20Poly1305::new_from_slice(&key)
            .map_err(|_| error("INVALID_PAYLOAD", "invalid key length"))?;
        let raw = cipher
            .decrypt(
                chacha20poly1305::Nonce::from_slice(&self.nonce),
                ciphertext.as_slice(),
            )
            .map_err(|_| error("INVALID_PAYLOAD", "payload authentication failed"))?;
        require(
            raw.len() == self.byte_len && sha256(&raw) == self.digest,
            "invalid plaintext commitment",
        )?;
        Ok(raw)
    }
}

const PAYLOAD: &str = "SELECT p.sha256,k.key_bytes,p.nonce,p.ciphertext,p.ciphertext_sha256,p.byte_len FROM erasable_payloads p JOIN payload_keys k USING(key_id)";

pub(crate) fn plain_bytes(conn: &Connection, seq: u64, digest: &str) -> Result<Vec<u8>> {
    conn.query_row(
        "SELECT bytes FROM blobs WHERE sha256=? AND created_seq<=?",
        params![digest, seq],
        |r| r.get(0),
    )
    .map_err(sql)
}

pub(crate) fn bytes(conn: &Connection, version: u32, seq: u64, digest: &str) -> Result<Vec<u8>> {
    let plain = conn
        .query_row(
            "SELECT bytes FROM blobs WHERE sha256=? AND created_seq<=?",
            params![digest, seq],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .optional()
        .map_err(sql)?;
    if let Some(raw) = plain {
        require(sha256(&raw) == digest, "canonical blob digest mismatch")?;
        return Ok(raw);
    }
    if version >= 5
        && let Some(row) = conn
            .query_row(
                &format!("{PAYLOAD} WHERE p.sha256=? AND p.created_seq<=?"),
                params![digest, seq],
                PayloadRow::read,
            )
            .optional()
            .map_err(sql)?
    {
        return row.decrypt();
    }
    Err(error("MISSING_BLOB", digest))
}

pub(crate) fn load_active(
    conn: &Connection,
    seq: u64,
    bytes: &mut BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    let mut stmt = conn
        .prepare(&format!(
            "{PAYLOAD} WHERE p.created_seq<=? AND k.status='active'"
        ))
        .map_err(sql)?;
    for row in stmt.query_map([seq], PayloadRow::read).map_err(sql)? {
        let row = row.map_err(sql)?;
        bytes.insert(row.digest.clone(), row.decrypt()?);
    }
    Ok(())
}

pub(crate) fn erased_keys(conn: &Connection) -> Result<BTreeSet<String>> {
    strings(
        conn,
        "SELECT key_id FROM payload_keys WHERE status='destroyed'",
        [],
    )
    .map(|v| v.into_iter().collect())
}

pub(crate) fn strings(
    conn: &Connection,
    query: &str,
    args: impl rusqlite::Params,
) -> Result<Vec<String>> {
    conn.prepare_cached(query)
        .map_err(sql)?
        .query_map(args, |r| r.get(0))
        .map_err(sql)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sql)
}

pub(crate) fn apply_current_barriers(conn: &Connection, ledger: &mut Ledger) -> Result<()> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT payload_json,created_seq FROM forget_rules WHERE mode='hard_forget'",
        )
        .map_err(sql)?;
    for row in stmt
        .query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, u64>(1)?)))
        .map_err(sql)?
    {
        let (raw, seq) = row.map_err(sql)?;
        let value: ForgetRule = strict_json(&raw)?;
        ledger
            .forget_rules
            .insert(value.forget_id.clone(), Stamped { seq, value });
    }
    let mut stmt=conn.prepare_cached("SELECT object_id,json_extract(payload_json,'$.forget_id') FROM projection_outbox WHERE event_kind='forget' AND json_type(payload_json,'$.revision_id')='text' ORDER BY tx_seq DESC").map_err(sql)?;
    for row in stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(sql)?
    {
        let (revision, id) = row.map_err(sql)?;
        ledger.blocked_revisions.insert(revision, id);
    }
    let mut stmt = conn.prepare_cached("SELECT derived_kind,derived_id,forget_id FROM derived_invalidations WHERE derived_kind IN ('memory_item','observation') ORDER BY created_seq").map_err(sql)?;
    for row in stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))
        .map_err(sql)?
    {
        let (kind, id, rule) = row.map_err(sql)?;
        if kind == "observation" {
            ledger.block_observation(id, rule);
        } else {
            ledger.block_memory(id, rule);
        }
    }
    Ok(())
}

pub(crate) fn forgotten(
    conn: &Connection,
    version: u32,
    revision: Option<&str>,
    occurrence: Option<&str>,
    fingerprint: Option<&str>,
) -> Result<Option<String>> {
    if version < 5
        || !conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM forget_rules WHERE mode='hard_forget')")
            .map_err(sql)?
            .query_row([], |r| r.get::<_, bool>(0))
            .map_err(sql)?
    {
        return Ok(None);
    }
    let statement="SELECT MIN(forget_id) FROM (
        SELECT forget_id FROM forget_rules WHERE target_kind='source_revision' AND target_key=?1 AND mode='hard_forget'
        UNION ALL SELECT forget_id FROM forget_rules WHERE target_kind='occurrence' AND target_key=?2 AND mode='hard_forget'
        UNION ALL SELECT forget_id FROM forget_rules WHERE target_kind='fingerprint' AND target_key=?3 AND mode='hard_forget'
        UNION ALL SELECT forget_id FROM forget_rules WHERE fingerprint_sha256=?3 AND mode='hard_forget'
        UNION ALL SELECT f.forget_id FROM erasable_payloads p JOIN forget_receipts r ON r.created_seq=p.erased_seq JOIN forget_rules f USING(forget_id) WHERE p.sha256=?3
        UNION ALL SELECT json_extract(payload_json,'$.forget_id') FROM projection_outbox WHERE event_kind='forget' AND json_type(payload_json,'$.occurrence_id')='text' AND object_id=?2
        UNION ALL SELECT json_extract(payload_json,'$.forget_id') FROM projection_outbox WHERE event_kind='forget' AND json_type(payload_json,'$.revision_id')='text' AND object_id=?1)";
    conn.prepare_cached(statement)
        .map_err(sql)?
        .query_row(params![revision, occurrence, fingerprint], |r| r.get(0))
        .map_err(sql)
}

pub(crate) fn apply_scoped_barriers(
    conn: &Connection,
    ledger: &mut Ledger,
    revisions: &[String],
) -> Result<()> {
    for revision in revisions {
        if let Some(id) = forgotten(conn, ledger.meta.schema_version, Some(revision), None, None)? {
            if !ledger.forget_rules.contains_key(&id)
                && let Some(rule) = indexed::one(
                    conn,
                    "SELECT created_seq,payload_json FROM forget_rules",
                    "WHERE forget_id=?",
                    [&id],
                )?
            {
                ledger.forget_rules.insert(id.clone(), rule);
            }
            ledger.blocked_revisions.insert(revision.clone(), id);
        }
    }
    Ok(())
}

impl Store {
    pub fn ingest_erasable(
        &self,
        wall: i64,
        input: &SourceInput,
        key: &str,
        extra: Vec<Row>,
    ) -> Result<ImportResult> {
        self.write(|conn, ledger| {
            require_v5(&ledger.meta)?;
            ingest_locked(conn, ledger, wall, input, key, extra, true)
        })
    }

    fn erasure_lock_path(&self) -> Result<PathBuf> {
        let canonical = std::fs::canonicalize(&self.path).map_err(|e| error("STORAGE", e))?;
        let parent = canonical
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = canonical
            .file_name()
            .ok_or_else(|| error("STORAGE", "store path requires a filename"))?;
        let mut lock_name = std::ffi::OsString::from(".");
        lock_name.push(name);
        lock_name.push(".erasure.lock");
        Ok(parent.join(lock_name))
    }

    pub(crate) fn ensure_erasure_lock(&self) -> Result<()> {
        if self.read_only {
            return Ok(());
        }
        let path = self.erasure_lock_path()?;
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| error("STORAGE", e))?;
        Ok(())
    }

    pub(crate) fn erasure_lock_exclusive(&self) -> Result<std::fs::File> {
        if self.read_only {
            return Err(error("READ_ONLY", "store is open in read-only mode"));
        }
        let path = self.erasure_lock_path()?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| error("STORAGE", e))?;
        file.lock().map_err(|e| error("STORAGE", e))?;
        Ok(file)
    }

    pub(crate) fn erasure_lock_shared(&self) -> Result<Option<std::fs::File>> {
        let path = self.erasure_lock_path()?;
        let file = match std::fs::OpenOptions::new().read(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .read(true)
                    .write(true)
                    .open(&path)
                {
                    Ok(file) => file,
                    // On a read-only mount/directory where no writer can commit hard_forget,
                    // allow read-only search to proceed after checking the live disclosure barrier.
                    Err(err)
                        if self.read_only
                            && (err.kind() == std::io::ErrorKind::PermissionDenied
                                || err.kind() == std::io::ErrorKind::ReadOnlyFilesystem) =>
                    {
                        return Ok(None);
                    }
                    Err(err) => return Err(error("STORAGE", err)),
                }
            }
            Err(e) => return Err(error("STORAGE", e)),
        };
        file.lock_shared().map_err(|e| error("STORAGE", e))?;
        Ok(Some(file))
    }

    pub fn hard_forget(&self, wall: i64, rule: ForgetRule) -> Result<ForgetReceipt> {
        // Hold exclusive erasure lock across commit so no concurrent outbound disclosure
        // (e.g. reranker HTTP POST) can dispatch snapshot text after erasure commits.
        // Release before wal_checkpoint(TRUNCATE) so WAL checkpoint never deadlocks with readers.
        let guard = self.erasure_lock_exclusive()?;
        let (receipt,store_id) = self.write(|conn, ledger| {
            require_v5(&ledger.meta)?;
            let store_id=ledger.meta.store_id.clone();
            rule.validate()?;
            require(
                rule.mode == "hard_forget",
                "hard forget requires hard_forget mode",
            )?;
            // A pinned reader can block truncation after the receipt has committed.
            // Retrying the same rule must reach the checkpoint again without issuing a new receipt.
            let previous: Option<Vec<u8>> = conn.query_row(
                "SELECT t.rows_json FROM forget_rules f JOIN transactions t ON t.tx_seq=f.created_seq WHERE f.forget_id=?",
                [&rule.forget_id], |r|r.get(0)).optional().map_err(sql)?;
            if let Some(previous)=previous {
                let rows:Vec<Row>=strict_json(&previous)?;
                if let [Row::ForgetRule(old),Row::ForgetReceipt(receipt)] = rows.as_slice() && *old==rule {return Ok((receipt.clone(),store_id));}
                return Err(error("INVALID_RECORD","forget ID already used"));
            }
            evidence_upgrade::upgrade(conn, ledger.seq())?;
            let co_witness_occurrences = co_witnesses(conn, &rule)?;
            let (keys, derived, _) = effects(conn, &rule, &co_witness_occurrences)?;
            let receipt = ForgetReceipt {
                receipt_id: uuid::Uuid::new_v4().to_string(),
                forget_id: rule.forget_id.clone(),
                co_witness_occurrences,
                destroyed_key_ids: keys,
                invalidated_derived: derived,
            };
            commit(
                conn,
                ledger,
                wall,
                vec![Row::ForgetRule(rule), Row::ForgetReceipt(receipt.clone())],
                &BTreeMap::new(),
            )?;
            Ok((receipt,store_id))
        })?;
        boatmem_search::invalidate_vector_cache(&store_id);
        drop(guard);
        let busy: u32 = self
            .write_connection()?
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
            .map_err(sql)?;
        if busy > 0 {
            return Err(error(
                "ERASURE_CHECKPOINT_BUSY",
                format!(
                    "forget receipt {} committed; WAL truncation is blocked by an active reader",
                    receipt.receipt_id
                ),
            ));
        }
        Ok(receipt)
    }
}

pub(crate) fn check_disclosure_since(conn: &Connection, seq: u64) -> Result<()> {
    let forgotten: Option<String> = conn.prepare_cached(
        "SELECT forget_id FROM forget_rules WHERE mode='hard_forget' AND created_seq>? ORDER BY created_seq LIMIT 1",
    ).map_err(sql)?.query_row([seq], |row| row.get(0)).optional().map_err(sql)?;
    match forgotten {
        Some(id) => Err(error("FORGOTTEN", id)),
        None => Ok(()),
    }
}

pub(crate) fn require_v5(meta: &StoreMeta) -> Result<()> {
    if meta.schema_version < 5 {
        Err(error("SCHEMA_VERSION", "this operation requires schema v5"))
    } else {
        Ok(())
    }
}

const MEMORY_BLOB_OWNERS: &str = "SELECT item_id FROM memory_items WHERE body_blob_sha256=?1 OR json_extract(payload_json,'$.input_blob_sha256')=?1";

fn enqueue_revision(
    conn: &Connection,
    queue: &mut BTreeSet<(String, String)>,
    revision: &str,
) -> Result<()> {
    queue.insert(("source_revision".into(), revision.to_owned()));
    for (kind, query) in [
        (
            "anchor",
            "SELECT anchor_id FROM anchors WHERE revision_id=?",
        ),
        (
            "occurrence",
            "SELECT occurrence_id FROM record_occurrences WHERE revision_id=?",
        ),
    ] {
        queue.extend(
            strings(conn, query, [revision])?
                .into_iter()
                .map(|id| (kind.to_owned(), id)),
        );
    }
    Ok(())
}

pub(crate) fn co_witnesses(conn: &Connection, rule: &ForgetRule) -> Result<Vec<String>> {
    let selector = match rule.target_kind.as_str() {
        "source_revision" => "a.revision_id=?",
        "occurrence" => "a.occurrence_id=?",
        _ => return Ok(Vec::new()),
    };
    strings(conn, &format!("SELECT DISTINCT b.occurrence_id FROM record_occurrences a
        JOIN record_occurrences b ON b.record_id=a.record_id AND b.revision_id<>a.revision_id
        AND json_extract(b.occurrence_json,'$.quote_sha256')=json_extract(a.occurrence_json,'$.quote_sha256')
        WHERE {selector} ORDER BY b.occurrence_id"), [&rule.target_key])
}

pub(crate) fn effects(
    conn: &Connection,
    rule: &ForgetRule,
    witnesses: &[String],
) -> Result<(Vec<String>, Vec<DerivedRef>, BTreeSet<String>)> {
    let mut revisions = BTreeSet::new();
    for id in witnesses {
        revisions.extend(strings(
            conn,
            "SELECT revision_id FROM record_occurrences WHERE occurrence_id=?",
            [id],
        )?);
    }
    if rule.target_kind == "source_revision" {
        revisions.extend(strings(
            conn,
            "SELECT revision_id FROM source_revisions WHERE revision_id=?",
            [&rule.target_key],
        )?);
    }
    if rule.target_kind == "occurrence" {
        revisions.extend(strings(
            conn,
            "SELECT revision_id FROM record_occurrences WHERE occurrence_id=?",
            [&rule.target_key],
        )?);
        if let Some((revision, range)) = rule
            .target_key
            .strip_prefix("local:")
            .and_then(|v| v.split_once(':'))
        {
            require(
                range.split_once(':').is_some_and(|(a, b)| {
                    a.parse::<usize>()
                        .ok()
                        .zip(b.parse::<usize>().ok())
                        .is_some_and(|(a, b)| a < b)
                }),
                "invalid local occurrence selector",
            )?;
            revisions.extend(strings(
                conn,
                "SELECT revision_id FROM source_revisions WHERE revision_id=?",
                [revision],
            )?);
        }
    }
    if rule.target_kind == "anchor" {
        revisions.extend(strings(
            conn,
            "SELECT revision_id FROM anchors WHERE anchor_id=?",
            [&rule.target_key],
        )?);
    }
    let mut fingerprints = BTreeSet::new();
    for fingerprint in (rule.target_kind == "fingerprint")
        .then_some(&rule.target_key)
        .into_iter()
        .chain(&rule.fingerprint_sha256)
    {
        fingerprints.insert(fingerprint.clone());
        revisions.extend(strings(conn,"SELECT revision_id FROM source_revisions WHERE blob_sha256=? UNION SELECT revision_id FROM record_occurrences WHERE json_extract(occurrence_json,'$.quote_sha256')=?",params![fingerprint,fingerprint])?);
    }
    let mut keys = BTreeSet::new();
    let mut queue = BTreeSet::new();
    let mut derived = BTreeSet::new();
    if matches!(rule.target_kind.as_str(), "memory_item" | "observation") {
        let query = if rule.target_kind == "observation" {
            "SELECT EXISTS(SELECT 1 FROM observations WHERE observation_id=?)"
        } else {
            "SELECT EXISTS(SELECT 1 FROM memory_items WHERE item_id=?)"
        };
        require(
            conn.query_row(query, [&rule.target_key], |r| r.get(0))
                .map_err(sql)?,
            "missing forget target",
        )?;
        queue.insert((rule.target_kind.clone(), rule.target_key.clone()));
        derived.insert(DerivedRef {
            kind: rule.target_kind.clone(),
            id: rule.target_key.clone(),
        });
    }
    for id in revisions.clone() {
        if let Some((digest,key,status)) = conn.query_row("SELECT r.blob_sha256,k.key_id,k.status FROM source_revisions r JOIN erasable_payloads p ON p.sha256=r.blob_sha256 JOIN payload_keys k USING(key_id) WHERE revision_id=?",[&id],|r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional().map_err(sql)? {
            if status == "active" { keys.insert(key); }
            revisions.extend(strings(conn,"SELECT revision_id FROM source_revisions WHERE blob_sha256=?",[digest])?);
        }
    }
    for id in &revisions {
        enqueue_revision(conn, &mut queue, id)?;
    }
    for revision in &revisions {
        fingerprints.extend(strings(
            conn,
            "SELECT blob_sha256 FROM source_revisions WHERE revision_id=?",
            [revision],
        )?);
    }
    for digest in fingerprints {
        for id in strings(conn, MEMORY_BLOB_OWNERS, [&digest])? {
            queue.insert(("memory_item".into(), id.clone()));
            derived.insert(DerivedRef {
                kind: "memory_item".into(),
                id,
            });
        }
    }
    require(
        !revisions.is_empty() || !queue.is_empty(),
        "forget selector matches no canonical input or derived record",
    )?;
    let mut seen = BTreeSet::new();
    let mut stmt = conn.prepare_cached("SELECT derived_kind,derived_id FROM derivation_inputs WHERE input_kind=? AND input_id=?").map_err(sql)?;
    let full_closure = evidence_upgrade::coordinates(conn)?;
    while let Some((kind, id)) = queue.pop_first() {
        if !seen.insert((kind.clone(), id.clone())) {
            continue;
        }
        if full_closure && matches!(kind.as_str(), "memory_item" | "observation") {
            let query = if kind == "memory_item" {
                "SELECT body_blob_sha256 FROM memory_items WHERE item_id=?1 AND body_blob_sha256 IS NOT NULL
                 UNION SELECT json_extract(payload_json,'$.record.body_blob_sha256') FROM projection_outbox WHERE event_kind='memory_item' AND object_id=?1 AND json_extract(payload_json,'$.table') IN ('commitment','commitment_update') AND json_type(payload_json,'$.record.body_blob_sha256')='text'"
            } else {
                "SELECT json_extract(payload_json,'$.body_blob_sha256') FROM observations WHERE observation_id=? AND json_type(payload_json,'$.body_blob_sha256')='text'"
            };
            for digest in strings(conn, query, [&id])? {
                let Some(key) = conn.query_row("SELECT k.key_id FROM payload_keys k JOIN erasable_payloads p USING(key_id) WHERE p.sha256=? AND k.status='active'",[&digest],|r|r.get::<_,String>(0)).optional().map_err(sql)? else {continue};
                if !keys.insert(key) {
                    continue;
                }
                for sibling in strings(conn, MEMORY_BLOB_OWNERS, [&digest])? {
                    queue.insert(("memory_item".into(), sibling.clone()));
                    derived.insert(DerivedRef {
                        kind: "memory_item".into(),
                        id: sibling,
                    });
                }
                for rev in strings(
                    conn,
                    "SELECT revision_id FROM source_revisions WHERE blob_sha256=?",
                    [&digest],
                )? {
                    if revisions.insert(rev.clone()) {
                        enqueue_revision(conn, &mut queue, &rev)?;
                    }
                }
            }
        }
        for row in stmt
            .query_map(params![kind, id], |r| {
                Ok(DerivedRef {
                    kind: r.get(0)?,
                    id: r.get(1)?,
                })
            })
            .map_err(sql)?
        {
            let row = row.map_err(sql)?;
            queue.insert((row.kind.clone(), row.id.clone()));
            derived.insert(row);
        }
    }
    Ok((
        keys.into_iter().collect(),
        derived.into_iter().collect(),
        revisions,
    ))
}
