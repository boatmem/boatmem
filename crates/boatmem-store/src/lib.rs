pub use boatmem_protocol::ImportResult;
use boatmem_protocol::*;
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

mod audit;
mod checkpoint;
mod derived;
mod erasable;
mod evidence_upgrade;
mod indexed;
mod memory;
pub use memory::*;
mod reader;
mod review;
pub use audit::VerificationReport;
pub use reader::SearchReader;
pub use review::SnoozeInput;

const SCHEMA: &str = include_str!("schema.sql");

#[derive(Clone, Debug)]
pub struct Store {
    path: PathBuf,
    read_only: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub enum Known {
    #[default]
    Latest,
    Seq(u64),
    At(i64),
}

pub struct Pinned {
    view: View,
    ledger: Ledger,
    store: Store,
    verified_through: u64,
}

impl Snapshot for Pinned {
    fn view(&self) -> &View {
        &self.view
    }
    fn ledger(&self) -> &Ledger {
        &self.ledger
    }
    fn disclosure_guard(&self) -> Result<Option<std::fs::File>> {
        if self.ledger.meta.schema_version < 5 {
            return Ok(None);
        }
        let guard = self.store.erasure_lock_shared()?;
        self.check_disclosure()?;
        Ok(guard)
    }
    fn check_disclosure(&self) -> Result<()> {
        if self.ledger.meta.schema_version < 5 {
            return Ok(());
        }
        erasable::check_disclosure_since(&self.store.read_connection()?, self.verified_through)
    }
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp_micros()
}

pub fn time(value: &str) -> Result<i64> {
    let time = chrono::DateTime::parse_from_rfc3339(value).map_err(|e| error("INVALID_TIME", e))?;
    require(
        time.timestamp_subsec_nanos().is_multiple_of(1000),
        "valid time must have microsecond precision",
    )?;
    Ok(time.timestamp_micros())
}

fn register_unicode_functions(conn: &Connection) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    conn.create_scalar_function("boatmem_contains", 2, flags, |ctx| {
        let Some(haystack) = ctx.get::<Option<String>>(0)? else {
            return Ok(false);
        };
        let Some(needle) = ctx.get::<Option<String>>(1)? else {
            return Ok(true);
        };
        Ok(haystack.to_lowercase().contains(&needle))
    })
    .map_err(sql)?;
    conn.create_scalar_function("boatmem_json_array_contains", 2, flags, |ctx| {
        let Some(needle) = ctx.get::<Option<String>>(1)? else {
            return Ok(true);
        };
        let bytes = match ctx.get_raw(0) {
            rusqlite::types::ValueRef::Blob(b) => b,
            rusqlite::types::ValueRef::Text(t) => t,
            rusqlite::types::ValueRef::Null => return Ok(false),
            _ => return Ok(false),
        };
        let Ok(items) = serde_json::from_slice::<Vec<String>>(bytes) else {
            return Ok(false);
        };
        Ok(items.iter().any(|s| s.to_lowercase().contains(&needle)))
    })
    .map_err(sql)?;
    Ok(())
}

fn sql(e: rusqlite::Error) -> Error {
    error("SQLITE", e)
}

impl Store {
    pub fn init(path: impl AsRef<Path>) -> Result<Self> {
        Self::init_schema(path.as_ref(), include_str!("schema_v5.sql"))
    }

    fn init_schema(path: &Path, schema_v5: &str) -> Result<Self> {
        let store = Self {
            path: path.into(),
            read_only: false,
        };
        let mut conn = store.connect(
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
            true,
        )?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let initialized=tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='store_meta')",[],|r|r.get::<_,bool>(0)).map_err(sql)?;
        if initialized {
            require_writable(&meta(&tx)?)?;
            return Ok(store);
        }
        tx.execute_batch(&SCHEMA.replace(
            "blob_sha256 TEXT NOT NULL REFERENCES blobs",
            "blob_sha256 TEXT NOT NULL",
        ))
        .map_err(sql)?;
        tx.execute_batch(schema_v5).map_err(sql)?;
        tx.execute(
            "INSERT OR IGNORE INTO store_meta VALUES (1,?1,?2,?3)",
            params![uuid::Uuid::new_v4().to_string(), SCHEMA_VERSION, now()],
        )
        .map_err(sql)?;
        for table in [
            "store_meta",
            "transactions",
            "sources",
            "blobs",
            "source_revisions",
            "anchors",
            "decisions",
            "claims",
            "events",
            "event_evidence",
            "event_links",
            "ingest_receipts",
            "reviews",
            "coverage_records",
            "record_occurrences",
            "scope_seals",
            "seal_parameters",
            "entities",
            "entity_aliases",
            "occurrence_entities",
            "entity_retractions",
            "candidate_snoozes",
            "candidate_revision_refs",
            "store_checkpoints",
            "checkpoint_deltas",
            "store_schema_digest",
            "projection_outbox",
            "derivation_inputs",
            "derived_invalidations",
            "forget_rules",
            "forget_receipts",
        ] {
            for operation in ["UPDATE", "DELETE"] {
                tx.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS immutable_{table}_{operation} BEFORE {operation} ON {table} BEGIN SELECT RAISE(ABORT, 'canonical row is immutable'); END;")).map_err(sql)?;
            }
        }
        memory::ensure_indexes(&tx)?;
        memory::ensure_reflection_indexes(&tx)?;
        checkpoint::init(&tx)?;
        require_writable(&meta(&tx)?)?;
        tx.commit().map_err(sql)?;
        store.ensure_erasure_lock()?;
        Ok(store)
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_mode(path, false)
    }

    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_mode(path, true)
    }

    fn open_mode(path: impl AsRef<Path>, read_only: bool) -> Result<Self> {
        let store = Self {
            path: path.as_ref().into(),
            read_only,
        };
        let conn = store.read_connection()?;
        Ledger::new(meta(&conn)?)?;
        if !read_only {
            store.ensure_erasure_lock()?;
        }
        Ok(store)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn schema_version(&self) -> Result<u32> {
        Ok(meta(&self.read_connection()?)?.schema_version)
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn connect(&self, flags: OpenFlags, initialize: bool) -> Result<Connection> {
        let conn = Connection::open_with_flags(&self.path, flags).map_err(sql)?;
        conn.busy_timeout(std::time::Duration::from_secs(10))
            .map_err(sql)?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;",
        )
        .map_err(sql)?;
        let wal: String = conn
            .query_row(
                if initialize {
                    "PRAGMA journal_mode=WAL"
                } else {
                    "PRAGMA journal_mode"
                },
                [],
                |r| r.get(0),
            )
            .map_err(sql)?;
        require(wal == "wal", "canonical store requires WAL journal mode")?;
        Ok(conn)
    }

    fn read_connection(&self) -> Result<Connection> {
        self.connect(OpenFlags::SQLITE_OPEN_READ_ONLY, false)
    }
    fn write_connection(&self) -> Result<Connection> {
        if self.read_only {
            return Err(error("READ_ONLY", "store opened in read-only mode"));
        }
        self.connect(OpenFlags::SQLITE_OPEN_READ_WRITE, false)
    }

    pub fn root_at(&self, seq: u64) -> Result<String> {
        root_at(&self.read_connection()?, seq)
    }

    pub fn snapshot(&self, valid_at_utc_us: i64, known: Known) -> Result<Pinned> {
        let mut connection = self.read_connection()?;
        let tx = connection.transaction().map_err(sql)?;
        let seq = resolve(&tx, known)?;
        checkpoint::verify_head(&tx, &meta(&tx)?, seq, &root_at(&tx, seq)?)?;
        let ledger = load(&tx, seq)?;
        let view = View {
            store_id: ledger.meta.store_id.clone(),
            valid_at_utc_us,
            known_seq: seq,
            snapshot_root: ledger.root(seq)?.into(),
        };
        let verified_through = resolve(&tx, Known::Latest)?;
        tx.commit().map_err(sql)?;
        Ok(Pinned {
            view,
            ledger,
            store: self.clone(),
            verified_through,
        })
    }

    pub fn list_topics(
        &self,
        valid_at_utc_us: i64,
        known: Known,
    ) -> Result<(View, BTreeMap<String, usize>)> {
        let mut conn = self.read_connection()?;
        let tx = conn.transaction().map_err(sql)?;
        let info = meta(&tx)?;
        let seq = resolve(&tx, known)?;
        let head = resolve(&tx, Known::Latest)?;
        let snapshot_root = root_at(&tx, seq)?;
        checkpoint::verify_head(&tx, &info, seq, &snapshot_root)?;
        let mut topics = BTreeMap::<String, usize>::new();
        {
            let mut stmt = tx
                .prepare_cached(
                    "SELECT topic_key, COUNT(*) FROM decisions WHERE created_seq<=?1 GROUP BY topic_key",
                )
                .map_err(sql)?;
            for row in stmt
                .query_map([seq], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, usize>(1)?))
                })
                .map_err(sql)?
            {
                let (key, count) = row.map_err(sql)?;
                *topics.entry(key).or_default() += count;
            }
        }
        {
            let mut stmt = tx
                .prepare_cached("SELECT DISTINCT topic_key FROM coverage_records WHERE tx_seq<=?1")
                .map_err(sql)?;
            for key in stmt
                .query_map([seq], |r| r.get::<_, String>(0))
                .map_err(sql)?
            {
                topics.entry(key.map_err(sql)?).or_default();
            }
        }
        {
            let mut stmt = tx
                .prepare_cached(
                    "SELECT DISTINCT j.value FROM record_occurrences o \
                     JOIN json_each(o.occurrence_json,'$.topics') j \
                     WHERE o.created_seq<=?1 \
                       AND NOT EXISTS ( \
                           SELECT 1 FROM projection_outbox p \
                           WHERE p.event_kind='forget' \
                             AND p.object_id=o.revision_id \
                             AND json_type(p.payload_json,'$.revision_id')='text' \
                       )",
                )
                .map_err(sql)?;
            for key in stmt
                .query_map([seq], |r| r.get::<_, String>(0))
                .map_err(sql)?
            {
                topics.entry(key.map_err(sql)?).or_default();
            }
        }
        tx.commit().map_err(sql)?;
        if info.schema_version >= 5 {
            erasable::check_disclosure_since(&conn, head)?;
        }
        Ok((
            View {
                store_id: info.store_id,
                valid_at_utc_us,
                known_seq: seq,
                snapshot_root,
            },
            topics,
        ))
    }

    pub fn append(
        &self,
        wall: i64,
        rows: Vec<Row>,
        bytes: &BTreeMap<String, Vec<u8>>,
    ) -> Result<Transaction> {
        let _guard = if rows
            .iter()
            .any(|r| matches!(r, Row::ForgetRule(rule) if rule.mode == "hard_forget"))
        {
            Some(self.erasure_lock_exclusive()?)
        } else {
            None
        };
        self.write(|tx, ledger| commit(tx, ledger, wall, rows, bytes))
    }

    pub fn ingest(
        &self,
        wall: i64,
        input: &SourceInput,
        idempotency_key: &str,
        extra_rows: Vec<Row>,
    ) -> Result<ImportResult> {
        let _guard = if extra_rows
            .iter()
            .any(|r| matches!(r, Row::ForgetRule(rule) if rule.mode == "hard_forget"))
        {
            Some(self.erasure_lock_exclusive()?)
        } else {
            None
        };
        self.write(|tx, ledger| {
            ingest_locked(tx, ledger, wall, input, idempotency_key, extra_rows, false)
        })
    }

    /// Append a text revision only when its bytes differ from the current revision.
    pub fn ingest_changed(
        &self,
        wall: i64,
        mut input: SourceInput,
    ) -> Result<Option<ImportResult>> {
        require(
            is_text(&input.media_type)
                && input.upstream_version.is_none()
                && input.parent_revision_id.is_none(),
            "changed import requires text and manages revision lineage",
        )?;
        let digest = sha256(&input.bytes);
        self.write(|tx, ledger| {
            let source = indexed::one::<Source>(
                tx,
                indexed::SOURCE,
                "WHERE namespace=? AND upstream_object_id=?",
                params![input.namespace, input.upstream_object_id],
            )?;
            let latest = if let Some(source) = source {
                indexed::one::<Revision>(
                    tx,
                    indexed::REVISION,
                    "WHERE source_id=? ORDER BY created_seq DESC,revision_id DESC LIMIT 1",
                    [source.value.source_id],
                )?
            } else {
                None
            };
            if let Some(latest) = latest {
                if latest.value.blob_sha256 == digest {
                    return Ok(None);
                }
                input.parent_revision_id = Some(latest.value.revision_id.clone());
            }
            let identity = sha256(&canonical(&(
                &input.upstream_object_id,
                &input.parent_revision_id,
                &digest,
            ))?);
            let key = format!("import-dir:{identity}");
            input.upstream_version = Some(key.clone());
            ingest_locked(tx, ledger, wall, &input, &key, Vec::new(), false).map(Some)
        })
    }

    pub fn import_records(&self, wall: i64, records: Vec<RecordOccurrence>) -> Result<u64> {
        self.write(|tx, ledger| {
            require_v3(&ledger.meta)?;
            let mut new = BTreeMap::new();
            for mut r in records {
                r.topics.sort();
                r.topics.dedup();
                let existing = indexed::one::<RecordOccurrence>(
                    tx,
                    indexed::OCCURRENCE,
                    "WHERE occurrence_id=?",
                    [&r.occurrence_id],
                )?;
                if let Some(old) = existing
                    .as_ref()
                    .map(|r| &r.value)
                    .or_else(|| new.get(&r.occurrence_id))
                {
                    if old != &r {
                        return Err(error("OCCURRENCE_CONFLICT", r.occurrence_id));
                    }
                } else {
                    new.insert(r.occurrence_id.clone(), r);
                }
            }
            if new.is_empty() {
                return Ok(ledger.seq());
            }
            commit(
                tx,
                ledger,
                wall,
                new.into_values().map(Row::RecordOccurrence).collect(),
                &BTreeMap::new(),
            )
            .map(|tx| tx.tx_seq)
        })
    }
    pub fn seal_parameters(&self, seq: u64) -> Result<Option<(TopicSpec, CoveragePolicy)>> {
        use rusqlite::OptionalExtension;
        let row = self
            .read_connection()?
            .query_row(
                "SELECT topic_spec,policy FROM seal_parameters WHERE seal_seq=?",
                [seq],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .optional()
            .map_err(sql)?;
        row.map(|(t, p)| Ok((strict_json(&t)?, strict_json(&p)?)))
            .transpose()
    }
    pub fn append_seal(
        &self,
        wall: i64,
        seal: ScopeSeal,
        topic: &TopicSpec,
        policy: &CoveragePolicy,
    ) -> Result<Checkpoint> {
        let spec = canonical(topic)?;
        let policy = canonical(policy)?;
        require(
            sha256(&spec) == seal.topic_spec_sha256 && sha256(&policy) == seal.policy_sha256,
            "seal parameter digest mismatch",
        )?;
        self.write(|conn, ledger| {
            require_v3(&ledger.meta)?;
            let store_id = ledger.meta.store_id.clone();
            if indexed::one::<ScopeSeal>(conn, indexed::SEAL, "WHERE seal_seq=?", [ledger.seq()])?
                .is_some_and(|r| r.value == seal)
            {
                return Ok(Checkpoint {
                    store_id,
                    seq: ledger.seq(),
                    root: ledger.root(ledger.seq())?.into(),
                });
            }
            if ledger.seq() != seal.parent_seq || ledger.root(ledger.seq())? != seal.parent_root {
                return Err(error("STALE_PRECONDITION", "seal parent changed"));
            }
            let tx = commit(
                conn,
                ledger,
                wall,
                vec![Row::ScopeSeal(seal)],
                &BTreeMap::new(),
            )?;
            conn.execute(
                "INSERT INTO seal_parameters VALUES(?,?,?)",
                params![tx.tx_seq, spec, policy],
            )
            .map_err(sql)?;
            Ok(Checkpoint {
                store_id,
                seq: tx.tx_seq,
                root: tx.tx_root,
            })
        })
    }
    pub fn import_coverage(&self, wall: i64, records: Vec<CoverageRecord>) -> Result<u64> {
        self.write(|tx, ledger| {
            if records.is_empty() {
                return Ok(ledger.seq());
            }
            let rows = records.into_iter().map(Row::Coverage).collect();
            commit(tx, ledger, wall, rows, &BTreeMap::new()).map(|committed| committed.tx_seq)
        })
    }

    pub fn submit(&self, wall: i64, input: CandidateInput) -> Result<Candidate> {
        self.submit_resolved(wall, input, Vec::new(), None)
    }
    fn submit_resolved(
        &self,
        wall: i64,
        mut input: CandidateInput,
        occurrences: Vec<review::OccurrenceAnchor>,
        review_summary: Option<ReviewSummary>,
    ) -> Result<Candidate> {
        self.write(|tx, mut ledger| {
            let quotes = std::mem::take(&mut input.quote_anchors);
            let mut resolved = Vec::with_capacity(quotes.len() + input.rows.len());
            for quote in quotes {
                indexed::revision(tx, &mut ledger, &quote.revision_id, true)?;
                let anchor = resolve_quote(&ledger, quote)?;
                require(!input.rows.iter().chain(&resolved).any(|row| {
                    matches!(row, Row::Anchor(other) if other.anchor_id == anchor.anchor_id)
                }), "duplicate candidate anchor ID")?;
                resolved.push(Row::Anchor(anchor));
            }
            let mut occurrence_sources = BTreeMap::new();
            for q in occurrences {
                require_v4(&ledger.meta)?;
                indexed::occurrence(tx, &mut ledger, &q.occurrence_id, true)?;
                let (a, id) = q.resolve(&ledger)?;
                require(
                    occurrence_sources.insert(a.anchor_id.clone(), id).is_none(),
                    "duplicate occurrence anchor ID",
                )?;
                resolved.push(Row::Anchor(a));
            }
            if !occurrence_sources.is_empty() {
                let mut ids = std::collections::BTreeSet::new();
                for row in resolved.iter().chain(&input.rows) {
                    if let Row::Anchor(a) = row {
                        require(ids.insert(&a.anchor_id), "duplicate candidate anchor ID")?;
                    }
                }
            }
            resolved.append(&mut input.rows);
            input.rows = resolved;
            let input = CandidatePayload {
                base: input,
                review_summary,
                occurrence_sources,
            };
            let digest = sha256(&canonical(&input)?);
            if let Some(existing) = indexed::candidate_by_request(
                tx,
                &input.producer_namespace,
                &input.idempotency_key,
            )? {
                if existing.value.payload_sha256 != digest {
                    return Err(error("IDEMPOTENCY_MISMATCH", &input.idempotency_key));
                }
                return Ok(existing.value.clone());
            }
            let candidate = Candidate {
                candidate_id: uuid::Uuid::new_v4().to_string(),
                payload_sha256: digest,
                input,
            };
            commit(
                tx,
                ledger,
                wall,
                vec![Row::Candidate(candidate.clone())],
                &BTreeMap::new(),
            )?;
            Ok(candidate)
        })
    }

    pub fn review(&self, wall: i64, input: ReviewInput) -> Result<Review> {
        Ok(self.review_fenced(wall, input, None)?.0)
    }
    pub fn approve_candidate(
        &self,
        wall: i64,
        input: ReviewInput,
        expected_head_seq: Option<u64>,
    ) -> Result<(Review, Checkpoint)> {
        require(
            input.action == ReviewAction::Approve,
            "approval action required",
        )?;
        self.review_fenced(wall, input, expected_head_seq)
    }
    pub fn reject_candidate(
        &self,
        wall: i64,
        input: ReviewInput,
        expected_head_seq: Option<u64>,
    ) -> Result<(Review, Checkpoint)> {
        require(
            input.action == ReviewAction::Reject,
            "rejection action required",
        )?;
        self.review_fenced(wall, input, expected_head_seq)
    }
    pub fn review_fenced(
        &self,
        wall: i64,
        input: ReviewInput,
        expected_head_seq: Option<u64>,
    ) -> Result<(Review, Checkpoint)> {
        self.write(|tx, mut ledger| {
            if expected_head_seq.is_some_and(|k| k != ledger.seq()) {
                return Err(error("STALE_PRECONDITION", "ledger head changed"));
            }
            indexed::review_context(
                tx,
                &mut ledger,
                &input.candidate_id,
                input.action == ReviewAction::Approve,
            )?;
            let candidate = ledger.check_review(&input)?;
            let approved = input.action == ReviewAction::Approve;
            let (mut rows, bytes) = if approved {
                (candidate.input.rows.clone(), candidate.input.blobs.clone())
            } else {
                (Vec::new(), BTreeMap::new())
            };
            let review = Review {
                review_id: uuid::Uuid::new_v4().to_string(),
                input,
                resulting_tx_seq: approved.then(|| ledger.seq() + 1),
            };
            rows.push(Row::Review(review.clone()));
            let store_id = ledger.meta.store_id.clone();
            let committed = commit(tx, ledger, wall, rows, &bytes)?;
            Ok((
                review,
                Checkpoint {
                    store_id,
                    seq: committed.tx_seq,
                    root: committed.tx_root,
                },
            ))
        })
    }

    fn write<T>(&self, operation: impl FnOnce(&Connection, Ledger) -> Result<T>) -> Result<T> {
        let mut connection = self.write_connection()?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        require_writable(&meta(&tx)?)?;
        let seq = resolve(&tx, Known::Latest)?;
        checkpoint::verify_head(&tx, &meta(&tx)?, seq, &root_at(&tx, seq)?)?;
        let ledger = indexed::head(&tx, meta(&tx)?, seq)?;
        let result = operation(&tx, ledger);
        match &result {
            // Revision conflicts are recorded before any authoritative row is written.
            Ok(_)
            | Err(Error {
                code: "REVISION_CONFLICT",
                ..
            }) => tx.commit().map_err(sql)?,
            Err(_) => {}
        }
        result
    }
}

fn resolve_quote(ledger: &Ledger, quote: QuoteAnchor) -> Result<Anchor> {
    require(!quote.anchor_id.trim().is_empty(), "anchor ID is required")?;
    let revision = &ledger
        .revisions
        .get(&quote.revision_id)
        .ok_or_else(|| error("NOT_FOUND", "quote revision"))?
        .value;
    require(
        is_text(&revision.media_type),
        "anchor requires a text revision",
    )?;
    let bytes = ledger.bytes(&revision.blob_sha256)?;
    let raw = std::str::from_utf8(bytes).map_err(|e| error("INVALID_TEXT", e))?;
    let start_byte = quote_offset(raw, &quote.exact_quote, quote.occurrence_index)?;
    let anchor = Anchor {
        anchor_id: quote.anchor_id,
        revision_id: quote.revision_id,
        start_byte,
        end_byte: start_byte + quote.exact_quote.len(),
        quote_sha256: sha256(quote.exact_quote.as_bytes()),
    };
    verify_anchor(bytes, &anchor)?;
    Ok(anchor)
}

fn quote_offset(raw: &str, text: &str, index: Option<usize>) -> Result<usize> {
    let mut count = 0;
    let mut offset = 0;
    let mut selected = None;
    if let Some(first) = text.chars().next() {
        while let Some(relative) = raw[offset..].find(text) {
            let start = offset + relative;
            if count == index.unwrap_or(0) {
                selected = Some(start);
            }
            count += 1;
            offset = start + first.len_utf8();
        }
    }
    if index.is_none() && count > 1 {
        return Err(error(
            "AMBIGUOUS_QUOTE",
            format!("quote has {count} occurrences"),
        ));
    }
    selected.ok_or_else(|| {
        error(
            "QUOTE_NOT_FOUND",
            format!("quote has {count} occurrences in revision"),
        )
    })
}

fn ingest_locked(
    tx: &Connection,
    mut ledger: Ledger,
    wall: i64,
    input: &SourceInput,
    idempotency_key: &str,
    extra_rows: Vec<Row>,
    erasable: bool,
) -> Result<ImportResult> {
    if is_text(&input.media_type) {
        std::str::from_utf8(&input.bytes).map_err(|e| error("INVALID_TEXT", e))?;
    }
    require(!idempotency_key.is_empty(), "empty idempotency key")?;
    let digest = sha256(&input.bytes);
    if erasable::forgotten(tx, ledger.meta.schema_version, None, None, Some(&digest))?.is_some() {
        return Err(error("FORGOTTEN", "payload is subject to hard forget"));
    }
    indexed::read_blob_meta(tx, &mut ledger, &digest)?;
    if ledger.blobs.contains_key(&digest) && ledger.erasable_blobs.contains_key(&digest) != erasable
    {
        return Err(error(
            "PAYLOAD_STORAGE_CONFLICT",
            "digest already uses a different payload storage mode",
        ));
    }
    let request = ImportRequest {
        namespace: &input.namespace,
        upstream_object_id: &input.upstream_object_id,
        upstream_version: &input.upstream_version,
        media_type: &input.media_type,
        parent_revision_id: &input.parent_revision_id,
        blob_sha256: &digest,
        extra_rows: &extra_rows,
    };
    let request_sha256 = request.digest()?;
    if let Some(receipt) = indexed::one::<Receipt>(
        tx,
        indexed::RECEIPT,
        "WHERE producer_namespace=? AND idempotency_key=?",
        params![input.namespace, idempotency_key],
    )? {
        if receipt.value.request_sha256 != request_sha256 {
            return Err(error("IDEMPOTENCY_MISMATCH", idempotency_key));
        }
        return Ok(receipt.value.result.clone());
    }
    let existing_source = indexed::one::<Source>(
        tx,
        indexed::SOURCE,
        "WHERE namespace=? AND upstream_object_id=?",
        params![input.namespace, input.upstream_object_id],
    )?;
    let source = if let Some(old) = &existing_source {
        old.value.source_id.clone()
    } else {
        source_id(&input.namespace, &input.upstream_object_id)?
    };
    let existing_revision =
        indexed::existing_revision(tx, &source, input.upstream_version.as_deref(), &digest)?;
    let revision = if let Some(old) = &existing_revision {
        old.value.revision_id.clone()
    } else {
        revision_id(&source, input.upstream_version.as_deref(), &digest)?
    };
    let mut rows = Vec::new();
    if existing_source.is_none() {
        rows.push(Row::Source(Source {
            source_id: source.clone(),
            namespace: input.namespace.clone(),
            upstream_object_id: input.upstream_object_id.clone(),
        }));
    }
    if let Some(ver) = &input.upstream_version
        && existing_revision
            .as_ref()
            .is_some_and(|old| old.value.blob_sha256 != digest)
    {
        if !erasable {
            quarantine(tx, &source, ver, &digest, &input.bytes, wall)?;
        }
        return Err(error("REVISION_CONFLICT", revision));
    }
    let mut bytes = BTreeMap::new();
    let mut encrypted = None;
    if !ledger.blobs.contains_key(&digest) {
        if erasable {
            let payload = erasable::Encrypted::new(&input.bytes, digest.clone())?;
            rows.push(payload.row());
            encrypted = Some(payload);
        } else {
            rows.push(Row::Blob(Blob {
                sha256: digest.clone(),
                byte_len: input.bytes.len(),
            }));
        }
        bytes.insert(digest.clone(), input.bytes.clone());
    }
    if let Some(old) = existing_revision {
        require(
            old.value.media_type == input.media_type
                && old.value.parent_revision_id == input.parent_revision_id,
            "immutable revision metadata differs",
        )?;
    } else {
        rows.push(Row::Revision(Revision {
            revision_id: revision.clone(),
            source_id: source.clone(),
            upstream_version: input.upstream_version.clone(),
            blob_sha256: digest.clone(),
            media_type: input.media_type.clone(),
            parent_revision_id: input.parent_revision_id.clone(),
        }));
    }
    rows.extend(extra_rows);
    let result = ImportResult {
        source_id: source,
        revision_id: revision,
        blob_sha256: digest,
        tx_seq: ledger.seq() + 1,
    };
    rows.push(Row::Receipt(Receipt {
        producer_namespace: input.namespace.clone(),
        idempotency_key: idempotency_key.into(),
        request_sha256,
        result: result.clone(),
    }));
    commit_with_payload(tx, ledger, wall, rows, &bytes, encrypted.as_slice())?;
    Ok(result)
}

pub fn source_id(namespace: &str, object: &str) -> Result<String> {
    Ok(sha256(&canonical(&(namespace, object))?))
}

pub fn revision_id(source: &str, version: Option<&str>, digest: &str) -> Result<String> {
    let identity = match version {
        Some(version) => (source, "version", version),
        None => (source, "blob", digest),
    };
    Ok(sha256(&canonical(&identity)?))
}

fn require_writable(meta: &StoreMeta) -> Result<()> {
    if meta.schema_version < 2 {
        return Err(error("SCHEMA_VERSION", "schema v1 is read-only"));
    }
    if meta.schema_version > SCHEMA_VERSION {
        return Err(error("SCHEMA_VERSION", "unsupported future store version"));
    }
    require(valid_store_id(&meta.store_id), "invalid store ID")
}

fn meta(conn: &Connection) -> Result<StoreMeta> {
    conn.query_row(
        "SELECT store_id,schema_version,created_utc_us FROM store_meta WHERE singleton=1",
        [],
        |r| {
            Ok(StoreMeta {
                store_id: r.get(0)?,
                schema_version: r.get(1)?,
                created_utc_us: r.get(2)?,
            })
        },
    )
    .map_err(sql)
}

fn root_at(conn: &Connection, seq: u64) -> Result<String> {
    if seq == 0 {
        return Ok(GENESIS.into());
    }
    conn.query_row(
        "SELECT tx_root FROM transactions WHERE tx_seq=?",
        [seq],
        |r| r.get(0),
    )
    .map_err(sql)
}

fn resolve(conn: &Connection, known: Known) -> Result<u64> {
    let latest: u64 = conn
        .query_row(
            "SELECT COALESCE(MAX(tx_seq),0) FROM transactions",
            [],
            |r| r.get(0),
        )
        .map_err(sql)?;
    match known {
        Known::Latest => Ok(latest),
        Known::At(time) => conn
            .query_row(
                "SELECT COALESCE((SELECT tx_seq FROM transactions WHERE recorded_utc_us<=?1 ORDER BY recorded_utc_us DESC,tx_seq DESC LIMIT 1),0)",
                [time],
                |r| r.get(0),
            )
            .map_err(sql),
        Known::Seq(seq) if seq <= latest => Ok(seq),
        Known::Seq(_) => Err(error(
            "INVALID_SNAPSHOT",
            "snapshot sequence exceeds ledger head",
        )),
    }
}

fn load(conn: &Connection, seq: u64) -> Result<Ledger> {
    let meta = meta(conn)?;
    let mut stmt = conn.prepare("SELECT tx_seq,wall_utc_us,recorded_utc_us,prev_root,tx_root,rows_json FROM transactions WHERE tx_seq<=?1 ORDER BY tx_seq").map_err(sql)?;
    let mut cursor = stmt.query([seq]).map_err(sql)?;
    let mut transactions = Vec::new();
    while let Some(row) = cursor.next().map_err(sql)? {
        let rows: Vec<u8> = row.get(5).map_err(sql)?;
        transactions.push(Transaction {
            tx_seq: row.get(0).map_err(sql)?,
            wall_utc_us: row.get(1).map_err(sql)?,
            recorded_utc_us: row.get(2).map_err(sql)?,
            prev_root: row.get(3).map_err(sql)?,
            tx_root: row.get(4).map_err(sql)?,
            rows: if meta.schema_version == legacy::V1 {
                legacy::decode_v1_rows(strict_json(&rows)?)?
            } else {
                strict_json(&rows)?
            },
        });
    }
    let mut stmt = conn
        .prepare("SELECT sha256,bytes FROM blobs WHERE created_seq<=?1")
        .map_err(sql)?;
    let mut bytes = stmt
        .query_map([seq], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(sql)?
        .collect::<std::result::Result<BTreeMap<_, _>, _>>()
        .map_err(sql)?;
    let plain_count = bytes.len();
    if meta.schema_version >= 5 {
        erasable::load_active(conn, seq, &mut bytes)?;
    }
    let mut ledger = if meta.schema_version >= 5 {
        Ledger::replay_with_shredded(meta, transactions, &bytes, erasable::erased_keys(conn)?)?
    } else {
        Ledger::replay(meta, transactions, &bytes)?
    };
    if ledger.meta.schema_version >= 5 {
        erasable::apply_current_barriers(conn, &mut ledger)?;
    }
    require(
        ledger.seq() == seq && ledger.blobs.len() - ledger.erasable_blobs.len() == plain_count,
        "canonical rows do not match transaction prefix",
    )?;
    Ok(ledger)
}

fn quarantine(
    conn: &Connection,
    source: &str,
    version: &str,
    digest: &str,
    raw: &[u8],
    wall: i64,
) -> Result<()> {
    require(sha256(raw) == digest, "quarantine blob digest mismatch")?;
    conn.execute(
        "INSERT OR IGNORE INTO revision_quarantine VALUES (?1,?2,?3,?4,?5)",
        params![source, version, digest, raw, wall],
    )
    .map_err(sql)?;
    Ok(())
}

fn check_versions(
    conn: &Connection,
    ledger: &Ledger,
    wall: i64,
    rows: &[Row],
    bytes: &BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    let revisions = rows.iter().filter_map(|row| match row {
        Row::Revision(revision) => revision
            .upstream_version
            .as_deref()
            .map(|version| (revision, version)),
        _ => None,
    });
    let mut seen: BTreeMap<_, _> = ledger
        .revisions
        .values()
        .filter_map(|prior| {
            let revision = &prior.value;
            revision.upstream_version.as_deref().map(|version| {
                (
                    (revision.source_id.as_str(), version),
                    revision.blob_sha256.as_str(),
                )
            })
        })
        .collect();
    for (revision, version) in revisions {
        let digest = revision.blob_sha256.as_str();
        let prior = seen.insert((revision.source_id.as_str(), version), digest);
        if prior.is_some_and(|prior| prior != digest) {
            let raw = match bytes.get(digest) {
                Some(raw) => raw,
                None => ledger.bytes(digest)?,
            };
            quarantine(conn, &revision.source_id, version, digest, raw, wall)?;
            return Err(error("REVISION_CONFLICT", &revision.revision_id));
        }
    }
    Ok(())
}

fn commit(
    conn: &Connection,
    ledger: Ledger,
    wall: i64,
    rows: Vec<Row>,
    bytes: &BTreeMap<String, Vec<u8>>,
) -> Result<Transaction> {
    if ledger.meta.schema_version >= 5
        && rows
            .iter()
            .any(|r| matches!(r, Row::Commitment(_) | Row::CommitmentUpdate(_)))
    {
        let (rows, mut payloads) = derived::prepare(conn, ledger.seq(), rows, false)?;
        payloads.bytes.extend(bytes.clone());
        return payloads.commit(conn, ledger, wall, rows);
    }
    commit_with_payload(conn, ledger, wall, rows, bytes, &[])
}

fn commit_with_payload(
    conn: &Connection,
    mut ledger: Ledger,
    wall: i64,
    rows: Vec<Row>,
    bytes: &BTreeMap<String, Vec<u8>>,
    encrypted: &[erasable::Encrypted],
) -> Result<Transaction> {
    for row in &rows {
        row.check_schema(&ledger.meta)?;
        let condition_owner = match row {
            Row::Commitment(c) if c.condition_text.is_some() => Some(&c.item_id),
            Row::CommitmentUpdate(u) if u.condition_text.is_some() => Some(&u.item_id),
            _ => None,
        };
        if let Some(id) = condition_owner {
            require(
                !derived::encrypted_item(conn, id)?,
                "encrypted item requires protected condition",
            )?;
        }
    }
    require(
        rows.iter()
            .filter(|r| matches!(r, Row::ErasableBlob(_)))
            .cloned()
            .eq(encrypted.iter().map(erasable::Encrypted::row)),
        "erasable rows require encrypted intake",
    )?;
    if rows.iter().any(Row::is_working_memory) {
        memory::ensure_indexes(conn)?;
    }
    if rows.iter().any(|row| matches!(row, Row::Observation(_))) {
        memory::ensure_reflection_indexes(conn)?;
    }
    indexed::dependencies(conn, &mut ledger, &rows, bytes)?;
    check_versions(conn, &ledger, wall, &rows, bytes)?;
    let transaction = ledger.next_transaction(wall, rows)?;
    let version = ledger.meta.schema_version;
    ledger.validated_append(transaction.clone(), bytes)?;
    memory::reflection_write::validate_live_observations(conn, &transaction.rows)?;
    if version >= 5 {
        evidence_upgrade::upgrade(conn, transaction.tx_seq - 1)?;
    }
    if let [Row::ForgetRule(rule), Row::ForgetReceipt(receipt)] = transaction.rows.as_slice() {
        let (keys, derived, _) = erasable::effects(conn, rule, &receipt.co_witness_occurrences)?;
        require(
            receipt.co_witness_occurrences == erasable::co_witnesses(conn, rule)?
                && keys == receipt.destroyed_key_ids
                && derived == receipt.invalidated_derived,
            "forget receipt differs from indexed effect",
        )?;
    }
    conn.execute(
        "INSERT INTO transactions VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            transaction.tx_seq,
            transaction.wall_utc_us,
            transaction.recorded_utc_us,
            transaction.prev_root,
            transaction.tx_root,
            canonical(&transaction.rows)?
        ],
    )
    .map_err(sql)?;
    for payload in encrypted {
        payload.insert(conn, transaction.tx_seq)?;
    }
    for (ordinal, row) in transaction.application_rows() {
        write_row(conn, transaction.tx_seq, ordinal, row, bytes)?;
        if version >= 5 {
            checkpoint::emit(conn, &transaction, row)?;
            if let Row::Candidate(candidate) = row {
                indexed::index_candidate(conn, candidate)?;
            }
        }
    }
    if version >= 5 {
        checkpoint::append(conn, &transaction)?;
    }
    Ok(transaction)
}

fn enum_value(value: impl Serialize) -> Result<String> {
    serde_json::to_value(value)
        .map_err(|e| error("INVALID_RECORD", e))?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| error("INVALID_RECORD", "expected enum string"))
}

fn write_row(
    conn: &Connection,
    seq: u64,
    ordinal: usize,
    row: &Row,
    blobs: &BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    match row {
        Row::ErasableBlob(_) => return Ok(()),
        Row::Observation(_) | Row::CaseSkill(_) => return memory::reflection_write::materialize(conn, seq, row),
        Row::MemoryItem(_) | Row::ItemEvidence(_) | Row::Commitment(_) | Row::CommitmentUpdate(_) | Row::MemoryEdge(_) => return memory::materialize(conn, seq, row),
        Row::ForgetRule(r) => {
            if r.mode == "audit_retract" {
                conn.execute("UPDATE memory_items SET status='retracted' WHERE item_id=? AND status<>'forgotten'", [&r.target_key]).map_err(sql)?;
            }
            let mut fingerprint = r.fingerprint_sha256.clone();
            if r.target_kind=="concept_deny" {
                for id in memory::reflection_write::denied_observations(conn,&r.target_key)? {conn.execute("UPDATE observations SET status='retracted' WHERE observation_id=?",[id]).map_err(sql)?;}
            } else if r.mode == "observation_reject" {
                conn.execute("UPDATE observations SET status='retracted' WHERE observation_id=?", [&r.target_key]).map_err(sql)?;
                if fingerprint.is_none() {
                    fingerprint = conn.query_row("SELECT rejection_signature FROM observations WHERE observation_id=?", [&r.target_key], |row| row.get(0)).map_err(sql)?;
                }
            }
            conn.execute("INSERT INTO forget_rules VALUES(?,?,?,?,?,?,?,?,?)", params![r.forget_id,r.mode,if r.target_kind=="concept_deny" {"scope"} else {&r.target_kind},r.target_key,fingerprint,r.reason,r.authority,seq,canonical(r)?])
        },
        Row::ForgetReceipt(r) => {
            for key in &r.destroyed_key_ids {
                require(conn.execute("UPDATE payload_keys SET key_bytes=NULL,status='destroyed',destroyed_seq=? WHERE key_id=? AND status='active'",params![seq,key]).map_err(sql)? == 1, "missing active key to destroy")?;
                require(conn.execute("UPDATE erasable_payloads SET ciphertext=NULL,erased_seq=? WHERE key_id=? AND ciphertext IS NOT NULL", params![seq,key]).map_err(sql)? == 1, "missing ciphertext to erase")?;
            }
            for item in &r.invalidated_derived {
                conn.execute("INSERT INTO derived_invalidations VALUES(?,?,?,?)",params![item.kind,item.id,r.forget_id,seq]).map_err(sql)?;
                if item.kind == "observation" {
                    conn.execute("UPDATE observations SET status='invalidated' WHERE observation_id=?", [&item.id]).map_err(sql)?;
                }
                if item.kind == "memory_item" {
                    conn.execute("UPDATE memory_items SET status='forgotten' WHERE item_id=? AND status<>'forgotten'", [&item.id]).map_err(sql)?;
                    conn.execute("UPDATE memory_edges SET tx_to_seq=? WHERE tx_to_seq IS NULL AND (from_id=?2 OR to_id=?2)", params![seq,item.id]).map_err(sql)?;
                }
            }
            conn.execute("INSERT INTO forget_receipts VALUES(?,?,?,?,?)",params![r.receipt_id,r.forget_id,canonical(&r.destroyed_key_ids)?,canonical(&r.invalidated_derived)?,seq])
        }
        Row::DerivationInput(r) => conn.execute("INSERT INTO derivation_inputs VALUES(?,?,?,?,?,?)",params![r.derived_kind,r.derived_id,r.input_kind,r.input_id,r.input_seq,seq]),
        Row::Source(r) => conn.execute(
            "INSERT INTO sources VALUES (?1,?2,?3,?4)",
            params![r.source_id, r.namespace, r.upstream_object_id, seq],
        ),
        Row::Blob(r) => conn.execute(
            "INSERT INTO blobs VALUES (?1,?2,?3,?4)",
            params![r.sha256, r.byte_len, blobs[&r.sha256], seq],
        ),
        Row::Revision(r) => conn.execute(
            "INSERT INTO source_revisions VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                r.revision_id,
                r.source_id,
                r.upstream_version,
                r.blob_sha256,
                r.media_type,
                r.parent_revision_id,
                seq
            ],
        ),
        Row::Anchor(r) => conn.execute(
            "INSERT INTO anchors VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                r.anchor_id,
                r.revision_id,
                r.start_byte,
                r.end_byte,
                r.quote_sha256,
                seq
            ],
        ),
        Row::Decision(r) => conn.execute(
            "INSERT INTO decisions VALUES (?1,?2,?3,?4)",
            params![r.decision_key, r.title, r.topic_key, seq],
        ),
        Row::Claim(r) => conn.execute(
            "INSERT INTO claims VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                r.claim_id,
                r.decision_key,
                r.generation,
                enum_value(r.facet)?,
                r.subject_key,
                seq
            ],
        ),
        Row::Event(r) => conn.execute(
            "INSERT INTO events VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                r.event_id,
                seq,
                ordinal,
                r.payload.kind(),
                r.decision_key,
                r.generation,
                r.claim_id,
                r.effective_utc_us,
                canonical(&r.payload)?,
                enum_value(r.epistemic_level)?,
                r.actor,
            ],
        ),
        Row::Evidence(r) => conn.execute(
            "INSERT INTO event_evidence VALUES (?1,?2,?3,?4)",
            params![r.event_id, r.anchor_id, enum_value(r.role)?, seq],
        ),
        Row::Link(r) => conn.execute(
            "INSERT INTO event_links VALUES (?1,?2,?3,?4)",
            params![r.event_id, enum_value(r.relation)?, r.target_id, seq],
        ),
        Row::Receipt(r) => conn.execute(
            "INSERT INTO ingest_receipts VALUES (?1,?2,?3,?4,?5)",
            params![
                r.producer_namespace,
                r.idempotency_key,
                r.request_sha256,
                canonical(&r.result)?,
                seq
            ],
        ),
        Row::Candidate(r) => conn.execute(
            "INSERT INTO candidates VALUES (?1,?2,?3,?4,?5,?6,'pending',?7)",
            params![
                r.candidate_id,
                r.input.producer_namespace,
                r.input.idempotency_key,
                r.input.target_decision_key,
                canonical(&r.input)?,
                r.payload_sha256,
                seq
            ],
        ),
        Row::Review(r) => {
            let input = &r.input;
            conn.execute(
                "INSERT INTO reviews VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    r.review_id,
                    input.candidate_id,
                    input.reviewer,
                    enum_value(input.action)?,
                    input.reviewed_payload_sha256,
                    input.expected_target_head,
                    input.note,
                    r.resulting_tx_seq,
                    seq
                ],
            )
            .map_err(sql)?;
            let status = match input.action {
                ReviewAction::Approve => "approved",
                ReviewAction::Reject => "rejected",
            };
            conn.execute(
                "UPDATE candidates SET status=?1 WHERE candidate_id=?2 AND status='pending'",
                params![status, input.candidate_id],
            )
        }
        Row::EntityRef(r) => conn.execute(
            "INSERT INTO entities VALUES (?,?,?)",
            params![r.entity_id, canonical(r)?, seq],
        ),
        Row::EntityAlias(r) => conn.execute(
            "INSERT INTO entity_aliases VALUES (?,?,?,?)",
            params![r.alias_id, r.entity_id, canonical(r)?, seq],
        ),
        Row::OccurrenceEntity(r) => conn.execute(
            "INSERT INTO occurrence_entities VALUES (?,?,?,?,?)",
            params![
                r.binding_id,
                r.occurrence_id,
                r.entity_id,
                canonical(r)?,
                seq
            ],
        ),
        Row::EntityAssertionRetraction(r) => conn.execute(
            "INSERT INTO entity_retractions VALUES (?,?,?)",
            params![r.retraction_id, canonical(r)?, seq],
        ),
        Row::CandidateSnooze(r) => conn.execute(
            "INSERT INTO candidate_snoozes VALUES (?,?,?,?)",
            params![r.snooze_id, r.candidate_id, canonical(r)?, seq],
        ),
        Row::RecordOccurrence(r) => conn.execute(
            "INSERT INTO record_occurrences VALUES (?1,?2,?3,?4,?5)",
            params![
                r.occurrence_id,
                r.revision_id,
                r.record_id,
                canonical(r)?,
                seq
            ],
        ),
        Row::ScopeSeal(r) => conn.execute(
            "INSERT INTO scope_seals VALUES (?1,?2,?3)",
            params![seq, r.topic_key, canonical(r)?],
        ),
        Row::Coverage(r) => conn.execute(
            "INSERT INTO coverage_records VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                r.coverage_id,
                r.topic_key,
                r.source_scope,
                r.expected_from_utc_us,
                r.expected_to_utc_us,
                r.covered_through_utc_us,
                enum_value(r.status)?,
                canonical(&r.receipt)?,
                seq
            ],
        ),
    }
    .map_err(sql)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("boatmem-store-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn store(&self) -> Store {
            Store::init(self.0.join("ledger.db")).unwrap()
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn input(id: &str, content: &[u8]) -> SourceInput {
        SourceInput {
            namespace: "fixture".into(),
            upstream_object_id: id.into(),
            upstream_version: Some("v1".into()),
            media_type: "text/plain".into(),
            parent_revision_id: None,
            bytes: content.into(),
        }
    }

    #[test]
    fn monotonic_recorded_clock_and_exact_knowledge_resolution() {
        let temp = Temp::new();
        let store = temp.store();
        store
            .ingest(200, &input("one", b"same bytes"), "1", vec![])
            .unwrap();
        store
            .ingest(100, &input("two", b"same bytes"), "2", vec![])
            .unwrap();
        assert_eq!(
            store
                .snapshot(300, Known::At(199))
                .unwrap()
                .view()
                .known_seq,
            0
        );
        let snap = store.snapshot(300, Known::At(200)).unwrap();
        assert_eq!(snap.view().known_seq, 2);
        assert_eq!(snap.ledger().transactions[1].recorded_utc_us, 200);
        assert_eq!(snap.ledger().transactions[1].wall_utc_us, 100);
        assert_eq!(
            snap.ledger().transactions[1].prev_root,
            snap.ledger().transactions[0].tx_root
        );
        assert_eq!(snap.ledger().sources.len(), 2);
        assert_eq!(snap.ledger().blobs.len(), 1);
        assert_eq!(
            store
                .snapshot(300, Known::Seq(1))
                .unwrap()
                .ledger()
                .sources
                .len(),
            1
        );
        let conn = store.write_connection().unwrap();
        assert_eq!(
            conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i32>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("PRAGMA synchronous", [], |row| row.get::<_, i32>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            conn.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
                .unwrap(),
            "wal"
        );
    }

    #[test]
    fn duplicate_receipt_and_revision_conflict_quarantine_are_atomic() {
        let temp = Temp::new();
        let store = temp.store();
        let original = input("object", b"original bytes");
        let change = input("object", b"changed bytes");
        let first = store.ingest(200, &original, "first", vec![]).unwrap();
        assert_eq!(
            store.ingest(300, &original, "first", vec![]).unwrap(),
            first
        );
        assert_eq!(
            store
                .ingest(301, &change, "first", vec![])
                .unwrap_err()
                .code,
            "IDEMPOTENCY_MISMATCH"
        );
        assert_eq!(
            store
                .ingest(302, &change, "second", vec![])
                .unwrap_err()
                .code,
            "REVISION_CONFLICT"
        );
        let snapshot = store.snapshot(400, Known::Latest).unwrap();
        assert_eq!(snapshot.view().known_seq, 1);
        assert_eq!(snapshot.ledger().blobs.len(), 1);
        assert_eq!(snapshot.ledger().revisions.len(), 1);
        let quarantine: Vec<u8> = store
            .read_connection()
            .unwrap()
            .query_row("SELECT bytes FROM revision_quarantine", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(quarantine, change.bytes);
    }

    #[test]
    fn invalid_anchor_rolls_back_every_row_and_receipt_then_retry_succeeds() {
        let temp = Temp::new();
        let store = temp.store();
        let raw = input("object", "A中🙂\r\nB".as_bytes());
        let id = source_id(&raw.namespace, &raw.upstream_object_id).unwrap();
        let digest = sha256(&raw.bytes);
        let revision = revision_id(&id, Some("v1"), &digest).unwrap();
        let mut anchor = Anchor {
            anchor_id: "anchor".into(),
            revision_id: revision,
            start_byte: 1,
            end_byte: 3,
            quote_sha256: sha256("中🙂".as_bytes()),
        };
        assert!(
            store
                .ingest(200, &raw, "first", vec![Row::Anchor(anchor.clone())])
                .is_err()
        );
        let empty = store.snapshot(220, Known::Latest).unwrap();
        assert_eq!(empty.view().known_seq, 0);
        assert!(empty.ledger().receipts.is_empty());
        assert!(empty.ledger().sources.is_empty());
        anchor.end_byte = 8;
        store
            .ingest(201, &raw, "first", vec![Row::Anchor(anchor)])
            .unwrap();
        assert_eq!(
            store
                .snapshot(220, Known::Latest)
                .unwrap()
                .ledger()
                .quote("anchor")
                .unwrap(),
            "中🙂"
        );
    }
    #[test]
    fn approved_candidate_cannot_replace_version_and_retains_quarantine() {
        let temp = Temp::new();
        let store = temp.store();
        let first = store
            .ingest(100, &input("object", b"trusted"), "first", vec![])
            .unwrap();
        let raw = b"conflicting".to_vec();
        let digest = sha256(&raw);
        let candidate = store
            .submit(
                101,
                CandidateInput {
                    producer_namespace: "candidate-fixture".into(),
                    idempotency_key: "conflict".into(),
                    target_decision_key: None,
                    quote_anchors: vec![],
                    rows: vec![
                        Row::Blob(Blob {
                            sha256: digest.clone(),
                            byte_len: raw.len(),
                        }),
                        Row::Revision(Revision {
                            revision_id: "attempted".into(),
                            source_id: first.source_id,
                            upstream_version: Some("v1".into()),
                            blob_sha256: digest.clone(),
                            media_type: "text/plain".into(),
                            parent_revision_id: None,
                        }),
                    ],
                    blobs: [(digest, raw.clone())].into(),
                },
            )
            .unwrap();
        let review = ReviewInput {
            candidate_id: candidate.candidate_id.clone(),
            reviewer: "human".into(),
            action: ReviewAction::Approve,
            reviewed_payload_sha256: candidate.payload_sha256,
            expected_target_head: None,
            note: String::new(),
        };
        assert_eq!(
            store.review(102, review).unwrap_err().code,
            "REVISION_CONFLICT"
        );
        let snapshot = store.snapshot(200, Known::Latest).unwrap();
        assert_eq!(snapshot.view().known_seq, 2);
        assert!(
            snapshot
                .ledger()
                .candidate_review(&candidate.candidate_id)
                .is_none()
        );
        assert_eq!(snapshot.ledger().revisions.len(), 1);
        let stored: Vec<u8> = store
            .read_connection()
            .unwrap()
            .query_row("SELECT bytes FROM revision_quarantine", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(stored, raw);
    }

    #[test]
    fn legacy_custom_signature_observation_replays_and_blocks_canonical_regeneration() {
        let temp = Temp::new();
        let store = temp.store();
        let imported = store
            .ingest(
                10,
                &input("legacy-obj", b"Synthetic legacy quote"),
                "k1",
                vec![],
            )
            .unwrap();
        let anchor = Anchor {
            anchor_id: "legacy-anchor".into(),
            revision_id: imported.revision_id.clone(),
            start_byte: 0,
            end_byte: 22,
            quote_sha256: imported.blob_sha256.clone(),
        };
        let anchor_tx = store
            .append(11, vec![Row::Anchor(anchor)], &BTreeMap::new())
            .unwrap();
        // Simulate a pre-hardening v5 ledger that committed an observation with a custom 64-hex signature.
        let legacy_obs = Observation {
            metadata: Default::default(),
            body_blob_sha256: None,
            observation_id: "legacy-obs-1".into(),
            target_key: "legacy-topic".into(),
            kind: ObservationKind::Pattern,
            summary: "Legacy pattern".into(),
            counterexamples: vec![],
            independent_event_count: 1,
            span_from_utc_us: Some(1),
            span_to_utc_us: Some(2),
            scope: "legacy-scope".into(),
            model_version: "legacy-model".into(),
            ruleset_version: "legacy-rules".into(),
            status: ObservationStatus::Active,
            rejection_signature: sha256(b"pre-hardening-custom-signature"),
        };
        let legacy_rows = vec![
            Row::Observation(legacy_obs.clone()),
            Row::DerivationInput(DerivationInput {
                derived_kind: "observation".into(),
                derived_id: "legacy-obs-1".into(),
                input_kind: "anchor".into(),
                input_id: "legacy-anchor".into(),
                input_seq: anchor_tx.tx_seq,
            }),
        ];
        store
            .write(|conn, mut ledger| {
                memory::ensure_reflection_indexes(conn)?;
                indexed::dependencies(conn, &mut ledger, &legacy_rows, &BTreeMap::new())?;
                let tx = ledger.next_transaction(12, legacy_rows.clone())?;
                ledger.validated_append(tx.clone(), &BTreeMap::new())?;
                conn.execute(
                    "INSERT INTO transactions VALUES (?1,?2,?3,?4,?5,?6)",
                    params![
                        tx.tx_seq,
                        tx.wall_utc_us,
                        tx.recorded_utc_us,
                        tx.prev_root,
                        tx.tx_root,
                        canonical(&tx.rows)?
                    ],
                )
                .map_err(sql)?;
                for (ordinal, row) in tx.application_rows() {
                    write_row(conn, tx.tx_seq, ordinal, row, &BTreeMap::new())?;
                    checkpoint::emit(conn, &tx, row)?;
                }
                checkpoint::append(conn, &tx)?;
                Ok(())
            })
            .unwrap();

        // Full offline replay and snapshot must still succeed on the upgraded binary.
        store.verify_store().unwrap();
        assert_eq!(
            store
                .snapshot(100, Known::Latest)
                .unwrap()
                .ledger()
                .observations
                .len(),
            1
        );

        // Rejecting the legacy observation must block a new canonical observation over the same inputs.
        store
            .reject_observation(
                20,
                RejectObservationInput {
                    concept_deny: None,
                    fingerprint_sha256: None,
                    observation_id: "legacy-obs-1".into(),
                    reason: "Synthetic legacy rejection".into(),
                    authority: "fixture-owner".into(),
                },
            )
            .unwrap();

        let retry = ObserveInput {
            observation: Observation {
                metadata: Default::default(),
                body_blob_sha256: None,
                observation_id: "canonical-retry".into(),
                summary: "Rephrased pattern".into(),
                rejection_signature: String::new(),
                ..legacy_obs
            },
            inputs: vec![ObservationInputRef {
                input_kind: "anchor".into(),
                input_id: "legacy-anchor".into(),
            }],
        };
        assert_eq!(
            store.record_observation(30, retry).unwrap_err().code,
            "REJECTED_OBSERVATION"
        );
        store.verify_store().unwrap();
    }

    #[test]
    fn list_topics_matches_snapshot_and_respects_seq_and_forget() {
        let temp = Temp::new();
        let store = temp.store();
        let rev_a = store
            .ingest(2, &input("doc-a", b"alpha note"), "k-a", vec![])
            .unwrap()
            .revision_id;
        let rev_b = store
            .ingest(3, &input("doc-b", b"beta note"), "k-b", vec![])
            .unwrap()
            .revision_id;
        let tx_occ = store
            .append(
                4,
                vec![
                    Row::RecordOccurrence(RecordOccurrence {
                        occurrence_id: "occ-a".into(),
                        revision_id: rev_a.clone(),
                        record_id: "rec-a".into(),
                        start_byte: 0,
                        end_byte: 5,
                        quote_sha256: sha256(b"alpha"),
                        observed_utc_us: Some(4),
                        date_precision: Some(DatePrecision::Day),
                        topics: vec!["topic-a".into()],
                        source_kind: "note".into(),
                        speaker: None,
                        stance: None,
                    }),
                    Row::RecordOccurrence(RecordOccurrence {
                        occurrence_id: "occ-b".into(),
                        revision_id: rev_b.clone(),
                        record_id: "rec-b".into(),
                        start_byte: 0,
                        end_byte: 4,
                        quote_sha256: sha256(b"beta"),
                        observed_utc_us: Some(4),
                        date_precision: Some(DatePrecision::Day),
                        topics: vec!["topic-b".into()],
                        source_kind: "note".into(),
                        speaker: None,
                        stance: None,
                    }),
                ],
                &BTreeMap::new(),
            )
            .unwrap();
        let tx_dec = store
            .append(
                5,
                vec![
                    Row::Decision(Decision {
                        decision_key: "dec-1".into(),
                        title: "Pick alpha".into(),
                        topic_key: "topic-a".into(),
                    }),
                    Row::Coverage(CoverageRecord {
                        coverage_id: "cov-1".into(),
                        topic_key: "topic-cov".into(),
                        source_scope: "notes".into(),
                        expected_from_utc_us: 0,
                        expected_to_utc_us: 10,
                        covered_through_utc_us: Some(10),
                        status: CoverageStatus::Complete,
                        receipt: serde_json::json!({}),
                    }),
                ],
                &BTreeMap::new(),
            )
            .unwrap();

        // Snapshot before decisions/coverage must only see occurrence topics.
        let (early_view, early_topics) = store.list_topics(10, Known::Seq(tx_occ.tx_seq)).unwrap();
        assert_eq!(early_view.known_seq, tx_occ.tx_seq);
        assert_eq!(
            early_topics,
            BTreeMap::from([("topic-a".into(), 0), ("topic-b".into(), 0)])
        );

        // Latest before forget must match full snapshot replay exactly.
        let (latest_view, latest_topics) = store.list_topics(10, Known::Latest).unwrap();
        let snap = store.snapshot(10, Known::Latest).unwrap();
        assert_eq!(latest_view, *snap.view());
        assert_eq!(latest_view.known_seq, tx_dec.tx_seq);
        assert_eq!(
            latest_topics,
            BTreeMap::from([
                ("topic-a".into(), 1),
                ("topic-b".into(), 0),
                ("topic-cov".into(), 0),
            ])
        );

        // Forgetting rev_b must suppress topic-b from indexed topic listing.
        store
            .hard_forget(
                6,
                ForgetRule {
                    forget_id: "forget-rev-b".into(),
                    mode: "hard_forget".into(),
                    target_kind: "source_revision".into(),
                    target_key: rev_b.clone(),
                    fingerprint_sha256: None,
                    reason: "user request".into(),
                    authority: "owner".into(),
                },
            )
            .unwrap();
        let (_, after_forget) = store.list_topics(10, Known::Latest).unwrap();
        assert!(!after_forget.contains_key("topic-b"));
        assert_eq!(after_forget.get("topic-a"), Some(&1));
        assert_eq!(after_forget.get("topic-cov"), Some(&0));
    }
}
