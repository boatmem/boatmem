use super::*;
use boatmem_store::{Known, Store, now};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Disclosure {
    revision_id: String,
    blob_sha256: String,
    start_byte: usize,
    end_byte: usize,
    quote_sha256: String,
    full: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopeInputs {
    rows: Vec<Row>,
    disclosed: BTreeSet<Disclosure>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopeReceipt {
    verification_scope: String,
    checkpoint: Checkpoint,
}
struct Material {
    inputs: ScopeInputs,
    files: BTreeMap<String, Vec<u8>>,
    compiled: Compilation,
    seal: ScopeSeal,
}
fn unavailable() -> Error {
    error(
        "SCOPE_DEPENDENCY_UNDISCLOSABLE",
        "topic dependency cannot be disclosed",
    )
}
fn digest(v: &impl Serialize) -> Result<String> {
    Ok(sha256(&canonical(v)?))
}
fn material(
    snapshot: &dyn Snapshot,
    topic: &TopicSpec,
    policy: &CoveragePolicy,
    slices: bool,
) -> Result<Material> {
    let l = snapshot.ledger();
    require_v3(&l.meta)?;
    let view = snapshot.view();
    let key = &topic.topic_key;
    if topic.decision_keys.iter().any(|id| {
        l.decisions
            .get(id)
            .is_none_or(|d| &d.value.topic_key != key)
    }) {
        return Err(unavailable());
    }
    let decision = |id: &str| {
        l.decisions
            .get(id)
            .is_some_and(|d| &d.value.topic_key == key)
    };
    let event = |id: &str| {
        l.events
            .get(id)
            .is_some_and(|e| decision(&e.value.decision_key))
    };
    let mut selected = BTreeSet::new();
    let mut other = BTreeSet::new();
    for edge in l.evidence.values() {
        let e = &edge.value;
        if event(&e.event_id) {
            selected.insert(e.anchor_id.clone());
        } else {
            other.insert(e.anchor_id.clone());
        }
    }
    let mut ranges = BTreeMap::<String, BTreeSet<(usize, usize)>>::new();
    let mut ownership = BTreeMap::<&str, BTreeSet<(usize, usize)>>::new();
    let mut foreign = BTreeMap::<&str, Vec<(usize, usize)>>::new();
    let mut shared_blobs = BTreeSet::new();
    for row in l.anchors.values() {
        let a = &row.value;
        let blob = l.revisions[&a.revision_id].value.blob_sha256.as_str();
        let span = (a.start_byte, a.end_byte);
        if selected.contains(&a.anchor_id) {
            ranges
                .entry(a.revision_id.clone())
                .or_default()
                .insert(span);
            ownership.entry(blob).or_default().insert(span);
            if other.contains(&a.anchor_id) {
                shared_blobs.insert(blob);
            }
        } else if other.contains(&a.anchor_id) {
            foreign.entry(blob).or_default().push(span);
        }
    }
    // Occurrences establish ownership. Mixed revisions disclose only the slices used by scoped evidence.
    let declared = l
        .record_occurrences
        .values()
        .map(|r| &r.value)
        .filter(|o| o.topics.contains(key))
        .map(|o| (o.record_id.as_str(), o.quote_sha256.as_str()))
        .collect::<BTreeSet<_>>();
    for row in l.record_occurrences.values() {
        let o = &row.value;
        let blob = l.revisions[&o.revision_id].value.blob_sha256.as_str();
        let span = (o.start_byte, o.end_byte);
        if o.topics.contains(key) {
            ownership.entry(blob).or_default().insert(span);
            if o.topics.len() > 1 {
                shared_blobs.insert(blob);
            }
        } else if declared.contains(&(o.record_id.as_str(), o.quote_sha256.as_str())) {
            shared_blobs.insert(blob);
        } else {
            foreign.entry(blob).or_default().push(span);
        }
    }
    let mut disclosed = BTreeSet::new();
    let mut files = BTreeMap::new();
    for (id, spans) in &ranges {
        let rev = &l.revisions[id].value;
        let bytes = l.bytes(&rev.blob_sha256)?;
        // Only authorize a whole blob when all non-whitespace bytes are accounted for.
        let mut end = 0;
        let mut whole = !foreign.contains_key(rev.blob_sha256.as_str())
            && !shared_blobs.contains(rev.blob_sha256.as_str());
        for &(a, b) in &ownership[rev.blob_sha256.as_str()] {
            if a > end && !bytes[end..a].iter().all(u8::is_ascii_whitespace) {
                whole = false;
            }
            end = end.max(b);
        }
        whole &= bytes[end..].iter().all(u8::is_ascii_whitespace);
        if !whole && !slices {
            return Err(unavailable());
        }
        let intervals = if whole {
            BTreeSet::from([(0, bytes.len())])
        } else {
            spans.clone()
        };
        for (a, b) in intervals {
            if foreign
                .get(rev.blob_sha256.as_str())
                .is_some_and(|others| others.iter().any(|&(x, y)| x < b && a < y))
            {
                return Err(unavailable());
            }
            let data = &bytes[a..b];
            let hash = sha256(data);
            files.entry(hash.clone()).or_insert_with(|| data.to_vec());
            disclosed.insert(Disclosure {
                revision_id: id.clone(),
                blob_sha256: rev.blob_sha256.clone(),
                start_byte: a,
                end_byte: b,
                quote_sha256: hash,
                full: whole,
            });
        }
    }
    let mut rows = Vec::new();
    for row in l.transactions.iter().flat_map(|t| &t.rows) {
        let keep = match row {
            Row::Decision(v) => decision(&v.decision_key),
            Row::Claim(v) => decision(&v.decision_key),
            Row::Evidence(v) => event(&v.event_id),
            Row::Anchor(v) => selected.contains(&v.anchor_id),
            Row::Event(v) => {
                if !event(&v.event_id)
                    && matches!(&v.payload,Payload::Retraction{target:Tombstone::SourceRevision{revision_id},..} if ranges.contains_key(revision_id))
                {
                    let mut v = v.clone();
                    v.actor = None;
                    v.decision_key = String::new();
                    v.claim_id = None;
                    if let Payload::Retraction {
                        reason, authority, ..
                    } = &mut v.payload
                    {
                        reason.clear();
                        authority.clear();
                    }
                    rows.push(Row::Event(v));
                }
                event(&v.event_id)
            }
            Row::Link(v) => {
                if event(&v.event_id) != event(&v.target_id) {
                    return Err(unavailable());
                }
                event(&v.event_id)
            }
            Row::Coverage(v) if &v.topic_key == key => {
                let mut v = v.clone();
                v.receipt = serde_json::Value::Null;
                rows.push(Row::Coverage(v));
                false
            }
            _ => false,
        };
        if keep {
            rows.push(row.clone());
        }
    }
    let inputs = ScopeInputs { rows, disclosed };
    let compiled = compile(snapshot, topic, policy)?;
    let seal = ScopeSeal {
        parent_seq: view.known_seq,
        parent_root: view.snapshot_root.clone(),
        valid_at_utc_us: view.valid_at_utc_us,
        topic_key: key.clone(),
        topic_spec_sha256: digest(topic)?,
        policy_sha256: digest(policy)?,
        inputs_sha256: digest(&inputs)?,
        manifest_sha256: sha256(&compiled.manifest_json),
        dossier_sha256: sha256(compiled.dossier.as_bytes()),
        ruleset_version: RULESET_VERSION,
        renderer_version: RENDERER_VERSION,
        disclosure_mode: if slices { "allow_slices" } else { "full_blobs" }.into(),
    };
    let offline = recompile(&l.meta, &seal, &inputs, &files, topic, policy)?;
    require(
        offline.manifest_json == compiled.manifest_json && offline.dossier == compiled.dossier,
        "scope inputs do not reproduce topic compilation",
    )?;
    Ok(Material {
        inputs,
        files,
        compiled,
        seal,
    })
}
pub fn seal_topic(
    store: &Store,
    valid_at: i64,
    known: Option<u64>,
    topic: &TopicSpec,
    policy: &CoveragePolicy,
    slices: bool,
) -> Result<Checkpoint> {
    let head = store.snapshot(valid_at, Known::Latest)?;
    require_v3(&head.ledger().meta)?;
    let k = head.view().known_seq;
    if let Some(seal) = head.ledger().scope_seals.get(&k)
        && known.is_none_or(|v| v == k || v == seal.parent_seq)
        && seal.topic_spec_sha256 == digest(topic)?
        && seal.policy_sha256 == digest(policy)?
        && seal.valid_at_utc_us == valid_at
        && slices == (seal.disclosure_mode == "allow_slices")
    {
        return store.append_seal(now(), seal.clone(), topic, policy);
    }
    if known.is_some_and(|v| v != k) {
        return Err(error("STALE_PRECONDITION", "seal requires current head"));
    }
    store.append_seal(
        now(),
        material(&head, topic, policy, slices)?.seal,
        topic,
        policy,
    )
}
pub fn export_topic(
    store: &Store,
    valid_at: i64,
    topic: &TopicSpec,
    policy: &CoveragePolicy,
    seq: Option<u64>,
    out: &Path,
) -> Result<Compilation> {
    export_selected(store, Some(valid_at), Some(topic), Some(policy), seq, out)
}
pub fn export_selected(
    store: &Store,
    valid_at: Option<i64>,
    topic: Option<&TopicSpec>,
    policy: Option<&CoveragePolicy>,
    seq: Option<u64>,
    out: &Path,
) -> Result<Compilation> {
    require(
        topic.is_some() || seq.is_some(),
        "select a topic or a seal sequence",
    )?;
    let head = store.snapshot(valid_at.unwrap_or(0), seq.map_or(Known::Latest, Known::Seq))?;
    let ledger = head.ledger();
    require_v3(&ledger.meta)?;
    let th = topic.map(digest).transpose()?;
    let ph = policy.map(digest).transpose()?;
    let (s, seal) = ledger
        .scope_seals
        .iter()
        .rev()
        .find(|(s, v)| {
            seq.is_none_or(|n| **s == n)
                && valid_at.is_none_or(|d| d == v.valid_at_utc_us)
                && th.as_ref().is_none_or(|h| h == &v.topic_spec_sha256)
                && ph.as_ref().is_none_or(|h| h == &v.policy_sha256)
        })
        .ok_or_else(|| error("SCOPE_SEAL_REQUIRED", "no matching topic seal"))?;
    let cached = if topic.is_none() || policy.is_none() {
        store.seal_parameters(*s)?
    } else {
        None
    };
    let topic = topic
        .or_else(|| cached.as_ref().map(|p| &p.0))
        .ok_or_else(|| {
            error(
                "SCOPE_INPUTS_REQUIRED",
                "supply the sealed topic specification",
            )
        })?;
    let policy = policy
        .or_else(|| cached.as_ref().map(|p| &p.1))
        .ok_or_else(|| error("SCOPE_INPUTS_REQUIRED", "supply the sealed coverage policy"))?;
    require(
        digest(topic)? == seal.topic_spec_sha256 && digest(policy)? == seal.policy_sha256,
        "sealed parameter checksum mismatch",
    )?;
    let valid_at = seal.valid_at_utc_us;
    let content = store.snapshot(valid_at, Known::Seq(seal.parent_seq))?;
    let m = material(
        &content,
        topic,
        policy,
        seal.disclosure_mode == "allow_slices",
    )?;
    require(&m.seal == seal, "scope seal differs from replay")?;
    let tx = &ledger.transactions[*s as usize - 1];
    write_directory(out, |dir| {
        fs::create_dir(dir.join("disclosed")).map_err(io_error)?;
        for (name, bytes) in &m.files {
            fs::write(dir.join("disclosed").join(name), bytes).map_err(io_error)?;
        }
        write_json(dir, "meta.json", &ledger.meta)?;
        write_json(dir, "seal_tx.json", tx)?;
        write_json(dir, "scope_inputs.json", &m.inputs)?;
        write_json(dir, "topic_spec.json", topic)?;
        write_json(dir, "coverage_policy.json", policy)?;
        write_outputs(dir, &m.compiled)?;
        write_json(
            dir,
            "bundle_receipt.json",
            &ScopeReceipt {
                verification_scope: "topic_scope".into(),
                checkpoint: Checkpoint {
                    store_id: ledger.meta.store_id.clone(),
                    seq: *s,
                    root: tx.tx_root.clone(),
                },
            },
        )?;
        write_json(dir, "bundle_files.json", &inventory(dir)?)
    })?;
    Ok(m.compiled)
}
fn inventory(dir: &Path) -> Result<BTreeMap<String, String>> {
    require(
        fs::symlink_metadata(dir).map_err(io_error)?.is_dir(),
        "expected bundle directory",
    )?;
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let key = entry
            .file_name()
            .into_string()
            .map_err(|_| error("INVALID_RECORD", "invalid filename"))?;
        if key == "disclosed" {
            require(
                entry.file_type().map_err(io_error)?.is_dir(),
                "invalid disclosure directory",
            )?;
            for file in fs::read_dir(entry.path()).map_err(io_error)? {
                let file = file.map_err(io_error)?;
                let name = file
                    .file_name()
                    .into_string()
                    .map_err(|_| error("INVALID_RECORD", "invalid disclosure filename"))?;
                require(is_digest(&name), "invalid disclosure filename")?;
                entries.insert(
                    format!("disclosed/{name}"),
                    sha256(&read_regular(file.path())?),
                );
            }
        } else if key != "bundle_files.json" {
            require(
                matches!(
                    key.as_str(),
                    "seal_tx.json"
                        | "meta.json"
                        | "scope_inputs.json"
                        | "topic_spec.json"
                        | "coverage_policy.json"
                        | "manifest.json"
                        | "dossier.md"
                        | "bundle_receipt.json"
                ),
                "unexpected bundle member",
            )?;
            entries.insert(key, sha256(&read_regular(entry.path())?));
        }
    }
    require(
        fs::symlink_metadata(dir.join("disclosed"))
            .map_err(io_error)?
            .is_dir(),
        "missing disclosures",
    )?;
    Ok(entries)
}
struct ScopedView {
    view: View,
    ledger: Ledger,
}
impl Snapshot for ScopedView {
    fn view(&self) -> &View {
        &self.view
    }
    fn ledger(&self) -> &Ledger {
        &self.ledger
    }
}
fn recompile(
    meta: &StoreMeta,
    seal: &ScopeSeal,
    input: &ScopeInputs,
    files: &BTreeMap<String, Vec<u8>>,
    topic: &TopicSpec,
    policy: &CoveragePolicy,
) -> Result<Compilation> {
    let mut ledger = Ledger::new(meta.clone())?;
    let full_only = match seal.disclosure_mode.as_str() {
        "full_blobs" => true,
        "allow_slices" => false,
        _ => return Err(unavailable()),
    };
    let mut by_rev = BTreeMap::<&str, Vec<&Disclosure>>::new();
    for d in &input.disclosed {
        let data = files.get(&d.quote_sha256).ok_or_else(unavailable)?;
        require(
            is_digest(&d.blob_sha256)
                && d.end_byte.checked_sub(d.start_byte) == Some(data.len())
                && !data.is_empty()
                && sha256(data) == d.quote_sha256
                && (!d.full || (d.start_byte == 0 && d.blob_sha256 == d.quote_sha256))
                && (!full_only || d.full),
            "invalid disclosure",
        )?;
        let rev = ledger
            .revisions
            .entry(d.revision_id.clone())
            .or_insert_with(|| Stamped {
                seq: 1,
                value: Revision {
                    revision_id: d.revision_id.clone(),
                    source_id: String::new(),
                    blob_sha256: d.blob_sha256.clone(),
                    upstream_version: None,
                    parent_revision_id: None,
                    media_type: "text/plain".into(),
                },
            });
        require(
            rev.value.blob_sha256 == d.blob_sha256,
            "revision digest mismatch",
        )?;
        by_rev.entry(&d.revision_id).or_default().push(d);
    }
    // Every input is already restricted to the sealed knowledge prefix. Preserve event
    // order in a single local watermark for the same deterministic state reducer.
    let mut events = Vec::new();
    macro_rules! add {
        ($map:ident,$key:expr,$v:expr) => {
            require(
                ledger
                    .$map
                    .insert(
                        $key,
                        Stamped {
                            seq: 1,
                            value: $v.clone(),
                        },
                    )
                    .is_none(),
                "duplicate scoped row",
            )?
        };
    }
    for row in &input.rows {
        match row {
            Row::Decision(v) => {
                require(v.topic_key == topic.topic_key, "foreign decision")?;
                add!(decisions, v.decision_key.clone(), v);
            }
            Row::Claim(v) => {
                add!(claims, v.claim_id.clone(), v);
            }
            Row::Event(v) => {
                if matches!(
                    v.payload,
                    Payload::Proposal { .. } | Payload::Execution { .. }
                ) {
                    require(v.claim_id.is_some(), "missing scoped claim")?;
                }
                add!(events, v.event_id.clone(), v);
                ledger.set_event_ordinal(v.event_id.clone(), events.len());
                events.push(row.clone());
            }
            Row::Anchor(v) => {
                add!(anchors, v.anchor_id.clone(), v);
            }
            Row::Evidence(v) => {
                add!(
                    evidence,
                    (v.event_id.clone(), v.anchor_id.clone(), v.role),
                    v
                );
            }
            Row::Link(v) => {
                add!(
                    links,
                    (v.event_id.clone(), v.relation, v.target_id.clone()),
                    v
                );
            }
            Row::Coverage(v) => {
                require(
                    v.topic_key == topic.topic_key && v.receipt.is_null(),
                    "invalid scoped coverage",
                )?;
                add!(coverage, v.coverage_id.clone(), v);
            }
            _ => return Err(unavailable()),
        }
    }
    for e in ledger.evidence.values() {
        require(
            ledger.anchors.contains_key(&e.value.anchor_id)
                && ledger.events.contains_key(&e.value.event_id),
            "dangling evidence",
        )?;
    }
    for l in ledger.links.values() {
        require(
            ledger.events.contains_key(&l.value.event_id)
                && ledger.events.contains_key(&l.value.target_id),
            "dangling relation",
        )?;
    }
    let mut quotes = BTreeMap::new();
    for (id, a) in &ledger.anchors {
        let a = &a.value;
        let d = by_rev
            .get(a.revision_id.as_str())
            .and_then(|items| {
                items
                    .iter()
                    .find(|d| d.start_byte <= a.start_byte && d.end_byte >= a.end_byte)
            })
            .ok_or_else(unavailable)?;
        let q = anchor_quote(
            &files[&d.quote_sha256],
            a.start_byte - d.start_byte,
            a.end_byte - d.start_byte,
        )?;
        require(
            sha256(q.as_bytes()) == a.quote_sha256,
            "disclosed anchor checksum mismatch",
        )?;
        quotes.insert(id.clone(), q);
    }
    ledger.transactions.push(Transaction {
        tx_seq: 1,
        wall_utc_us: 0,
        recorded_utc_us: 0,
        prev_root: GENESIS.into(),
        tx_root: seal.parent_root.clone(),
        rows: events,
    });
    let snap = ScopedView {
        view: View {
            store_id: meta.store_id.clone(),
            known_seq: 1,
            snapshot_root: seal.parent_root.clone(),
            valid_at_utc_us: seal.valid_at_utc_us,
        },
        ledger,
    };
    let mut output = compile_with_quotes(&snap, topic, policy, true, |id| {
        quotes
            .get(id)
            .map(|q| q.to_string())
            .ok_or_else(unavailable)
    })?;
    output.manifest.snapshot_seq = seal.parent_seq;
    output.manifest_json = canonical(&output.manifest)?;
    output.dossier = render(&output.manifest);
    Ok(output)
}
pub(super) fn verify(dir: &Path, checkpoint: Option<&Checkpoint>) -> Verification {
    let mut verdict = if checkpoint.is_some() {
        CheckpointVerdict::Mismatch
    } else {
        CheckpointVerdict::Unanchored
    };
    let mut content_seq = None;
    let result = (|| -> Result<()> {
        let meta: StoreMeta = read_json(dir, "meta.json")?;
        require(
            (3..=SCHEMA_VERSION).contains(&meta.schema_version),
            "topic seals require v3",
        )?;
        let tx: Transaction = read_json(dir, "seal_tx.json")?;
        let [Row::ScopeSeal(seal)] = tx.rows.as_slice() else {
            return Err(unavailable());
        };
        require(
            tx.tx_seq > 0
                && tx.recorded_utc_us >= tx.wall_utc_us
                && (tx.tx_seq != 1
                    || (tx.prev_root == GENESIS && tx.recorded_utc_us == tx.wall_utc_us))
                && seal.parent_seq == tx.tx_seq - 1
                && tx.prev_root == seal.parent_root
                && transaction_root(&meta, &tx)? == tx.tx_root
                && seal.ruleset_version == RULESET_VERSION
                && seal.renderer_version == RENDERER_VERSION,
            "invalid seal transaction",
        )?;
        let cp = Checkpoint {
            store_id: meta.store_id.clone(),
            seq: tx.tx_seq,
            root: tx.tx_root.clone(),
        };
        let receipt: ScopeReceipt = read_json(dir, "bundle_receipt.json")?;
        require(
            receipt.verification_scope == "topic_scope" && receipt.checkpoint == cp,
            "invalid receipt",
        )?;
        content_seq = Some(seal.parent_seq);
        verdict = match checkpoint {
            None => CheckpointVerdict::Unanchored,
            Some(c) if c == &cp => CheckpointVerdict::Matched,
            Some(c)
                if c.store_id == meta.store_id
                    && c.seq == seal.parent_seq
                    && c.root == seal.parent_root =>
            {
                CheckpointVerdict::ScopeCheckpointRequired
            }
            _ => CheckpointVerdict::Mismatch,
        };
        let listing: BTreeMap<String, String> = read_json(dir, "bundle_files.json")?;
        require(listing == inventory(dir)?, "bundle inventory mismatch")?;
        let input: ScopeInputs = read_json(dir, "scope_inputs.json")?;
        let topic: TopicSpec = read_json(dir, "topic_spec.json")?;
        let policy: CoveragePolicy = read_json(dir, "coverage_policy.json")?;
        require(
            digest(&input)? == seal.inputs_sha256
                && digest(&topic)? == seal.topic_spec_sha256
                && topic.topic_key == seal.topic_key
                && digest(&policy)? == seal.policy_sha256,
            "seal inputs mismatch",
        )?;
        let mut files = BTreeMap::new();
        for d in &input.disclosed {
            require(is_digest(&d.quote_sha256), "unsafe disclosure digest")?;
            if !files.contains_key(&d.quote_sha256) {
                files.insert(
                    d.quote_sha256.clone(),
                    read_regular(dir.join("disclosed").join(&d.quote_sha256))?,
                );
            }
        }
        require(
            listing.len() == 8 + files.len(),
            "unexpected disclosure files",
        )?;
        let output = recompile(&meta, seal, &input, &files, &topic, &policy)?;
        require(
            sha256(&output.manifest_json) == seal.manifest_sha256
                && sha256(output.dossier.as_bytes()) == seal.dossier_sha256
                && read_regular(dir.join("manifest.json"))? == output.manifest_json
                && read_regular(dir.join("dossier.md"))? == output.dossier.as_bytes(),
            "scope replay differs from sealed compilation",
        )
    })();
    Verification {
        replay: if result.is_ok() {
            ReplayVerdict::Pass
        } else {
            ReplayVerdict::Fail
        },
        checkpoint: verdict,
        content_seq,
        verification_scope: Some("topic_scope"),
        error: result.err().map(|e| e.to_string()),
    }
}
