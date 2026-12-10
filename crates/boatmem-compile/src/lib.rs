use boatmem_protocol::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

mod legacy;
mod scope;
pub use scope::{export_selected, export_topic, seal_topic};

pub const RULESET_VERSION: u32 = 2;
pub const RENDERER_VERSION: u32 = 2;
// Immutable RFC-0002 v2 ruleset byte string preserved verbatim for historical bundle ruleset_hash compatibility.
const RULESET: &[u8] = b"verimem RFC-0002 v2: explicit causal authorization with typed terms, epistemic isolation, immutable tombstones, deduplicated verified occurrences, half-open coverage windows";

pub use boatmem_protocol::Gap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EvidenceQuote {
    pub anchor: Anchor,
    pub blob_sha256: String,
    pub quote: String,
    pub retracted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub store_id: String,
    #[serde(with = "integer")]
    pub valid_at_utc_us: i64,
    #[serde(with = "integer")]
    pub snapshot_seq: u64,
    pub snapshot_root: String,
    pub topic_key: String,
    pub topic_spec_hash: String,
    pub ruleset_version: u32,
    pub ruleset_hash: String,
    pub renderer_version: u32,
    pub coverage_policy_hash: String,
    pub coverage_unknown: bool,
    pub coverage_gaps: Vec<Gap>,
    pub states: Vec<State>,
    pub evidence: Vec<EvidenceQuote>,
}

pub struct Compilation {
    pub manifest: Manifest,
    pub manifest_json: Vec<u8>,
    pub dossier: String,
}

pub fn compile(
    snapshot: &dyn Snapshot,
    topic: &TopicSpec,
    policy: &CoveragePolicy,
) -> Result<Compilation> {
    compile_snapshot(snapshot, topic, policy, true)
}

fn compile_snapshot(
    snapshot: &dyn Snapshot,
    topic: &TopicSpec,
    policy: &CoveragePolicy,
    include_receipt_windows: bool,
) -> Result<Compilation> {
    compile_with_quotes(snapshot, topic, policy, include_receipt_windows, |id| {
        snapshot.ledger().quote(id).map(str::to_owned)
    })
}
fn compile_with_quotes(
    snapshot: &dyn Snapshot,
    topic: &TopicSpec,
    policy: &CoveragePolicy,
    include_receipt_windows: bool,
    quote: impl Fn(&str) -> Result<String>,
) -> Result<Compilation> {
    snapshot.check_disclosure()?;
    let view = snapshot.view();
    let ledger = snapshot.ledger();
    require(!topic.topic_key.trim().is_empty(), "topic key is required")?;
    require(
        view.store_id == ledger.meta.store_id
            && view.snapshot_root == ledger.root(view.known_seq)?,
        "invalid snapshot receipt",
    )?;
    let visibility = Visibility::new(ledger, view.valid_at_utc_us, view.known_seq);
    for key in &topic.decision_keys {
        require(
            ledger
                .decisions
                .get(key)
                .is_some_and(|entry| entry.seq <= view.known_seq),
            "topic explicitly links an unknown decision",
        )?;
    }
    let mut states = Vec::new();
    let mut evidence = BTreeMap::new();
    for row in ledger.decisions.values().filter(|entry| {
        entry.seq <= view.known_seq
            && (entry.value.topic_key == topic.topic_key
                || topic.decision_keys.contains(&entry.value.decision_key))
    }) {
        let state = as_of(
            ledger,
            &row.value.decision_key,
            view.valid_at_utc_us,
            view.known_seq,
        )?;
        for id in &state.anchors {
            if !evidence.contains_key(id) {
                let anchor = &ledger.anchors[id].value;
                let revision = &ledger.revisions[&anchor.revision_id].value;
                evidence.insert(
                    id.clone(),
                    EvidenceQuote {
                        anchor: anchor.clone(),
                        blob_sha256: revision.blob_sha256.clone(),
                        quote: quote(id)?,
                        retracted: visibility.anchor_visibility(anchor).1,
                    },
                );
            }
        }
        states.push(state);
    }
    let manifest = Manifest {
        store_id: view.store_id.clone(),
        valid_at_utc_us: view.valid_at_utc_us,
        snapshot_seq: view.known_seq,
        snapshot_root: view.snapshot_root.clone(),
        topic_key: topic.topic_key.clone(),
        topic_spec_hash: sha256(&canonical(topic)?),
        ruleset_version: RULESET_VERSION,
        ruleset_hash: sha256(RULESET),
        renderer_version: RENDERER_VERSION,
        coverage_policy_hash: sha256(&canonical(policy)?),
        coverage_unknown: policy.scopes.is_empty(),
        coverage_gaps: coverage_gaps(
            snapshot.ledger(),
            view,
            &topic.topic_key,
            policy,
            include_receipt_windows,
        )?,
        states,
        evidence: evidence.into_values().collect(),
    };
    let manifest_json = canonical(&manifest)?;
    let dossier = render(&manifest);
    Ok(Compilation {
        manifest,
        manifest_json,
        dossier,
    })
}

fn render(manifest: &Manifest) -> String {
    let mut text = String::new();
    writeln!(text, "# Topic {}\n", markdown(&manifest.topic_key)).unwrap();
    writeln!(
        text,
        "- Store `{}`\n- Snapshot `{}`\n- Snapshot root `{}`\n- Valid at `{}` (UTC microseconds)",
        manifest.store_id, manifest.snapshot_seq, manifest.snapshot_root, manifest.valid_at_utc_us
    )
    .unwrap();
    text.push_str("\n## Coverage gaps\n\n| Source scope | From (UTC µs) | To (UTC µs, exclusive) | Status |\n| --- | ---: | ---: | --- |\n");
    if manifest.coverage_unknown {
        text.push_str("| Overall coverage | — | — | Unknown (no coverage policy supplied) |\n");
    } else if manifest.coverage_gaps.is_empty() {
        text.push_str("| All expected scopes | — | — | Complete |\n");
    }
    for gap in &manifest.coverage_gaps {
        writeln!(
            text,
            "| {} | {} | {} | Uncovered |",
            markdown(&gap.source_scope),
            gap.from_utc_us,
            gap.to_utc_us
        )
        .unwrap();
    }
    for state in &manifest.states {
        render_decision(&mut text, state);
    }
    if !manifest.evidence.is_empty() {
        text.push_str("\n## Verified evidence\n");
    }
    for evidence in &manifest.evidence {
        writeln!(text, "\n### {}\n\n- Revision {}\n- Bytes `[{}, {})`\n- Quote SHA-256 `{}`\n- Blob SHA-256 `{}`\n- Retracted `{}`\n",
            markdown(&evidence.anchor.anchor_id), markdown(&evidence.anchor.revision_id),
            evidence.anchor.start_byte, evidence.anchor.end_byte, evidence.anchor.quote_sha256,
            evidence.blob_sha256, evidence.retracted).unwrap();
        // The manifest also carries the exact quote, including any CR or control characters.
        let mut quote = String::with_capacity(evidence.quote.len());
        for ch in evidence.quote.chars() {
            if ch.is_control() && !matches!(ch, '\n' | '\t') {
                quote.extend(ch.escape_default());
            } else {
                quote.push(ch);
            }
        }
        let fence_length = quote
            .split(|ch: char| ch != '`')
            .map(str::len)
            .max()
            .unwrap_or(0)
            + 1;
        let fence = "`".repeat(fence_length.max(3));
        writeln!(text, "{fence}text\n{quote}\n{fence}").unwrap();
    }
    text
}

fn render_decision(text: &mut String, state: &State) {
    writeln!(
        text,
        "\n## {}\n\n**{}** · Generation {}\n\n### Approved terms\n\n{}",
        markdown(&state.decision_key),
        status_label(state.authorization),
        state.generation,
        state
            .approval
            .as_ref()
            .map_or_else(|| "—".into(), format_terms)
    )
    .unwrap();
    for evidence in &state.authority_evidence {
        writeln!(
            text,
            "\n- {} · `{}` · {} · {}",
            markdown(&evidence.event_id),
            tier(evidence.epistemic_level),
            actor(evidence.actor.as_deref()),
            ids(&evidence.anchors)
        )
        .unwrap();
    }
    text.push_str("\n### Proposals\n\n| Event | Terms | Evidence level | Actor | Anchors |\n| --- | --- | --- | --- | --- |\n");
    if state.proposals.is_empty() {
        text.push_str("| — | — | — | — | — |\n");
    }
    for proposal in &state.proposals {
        writeln!(
            text,
            "| {} | {} | `{}` | {} | {} |",
            markdown(&proposal.event_id),
            format_terms(&proposal.terms),
            tier(proposal.epistemic_level),
            actor(proposal.actor.as_deref()),
            ids(&proposal.anchors)
        )
        .unwrap();
    }
    text.push_str("\n### Executions\n\n| Occurrence | Event | Reported terms | Evidence level | Actor | Anchors |\n| --- | --- | --- | --- | --- | --- |\n");
    if state.executions.is_empty() {
        text.push_str("| — | — | — | — | — | — |\n");
    }
    for execution in &state.executions {
        for receipt in &execution.receipts {
            writeln!(
                text,
                "| {} | {} | {} | `{}` | {} | {} |",
                actor(execution.occurrence_key.as_deref()),
                markdown(&receipt.event_id),
                format_terms(&receipt.terms),
                tier(receipt.epistemic_level),
                actor(receipt.actor.as_deref()),
                ids(&receipt.anchors)
            )
            .unwrap();
        }
    }
    text.push_str("\n### Discrepancies\n\n");
    if state.discrepancies.is_empty() {
        text.push_str("None.\n");
    }
    for discrepancy in &state.discrepancies {
        writeln!(
            text,
            "- **{}** · Events {} · Anchors {}",
            discrepancy_label(&discrepancy.kind),
            discrepancy
                .events
                .iter()
                .map(|event| format!(
                    "{} (`{}`, {})",
                    markdown(&event.event_id),
                    tier(event.epistemic_level),
                    actor(event.actor.as_deref())
                ))
                .collect::<Vec<_>>()
                .join(", "),
            ids(&discrepancy.anchors)
        )
        .unwrap();
    }
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::None => "No authorization",
        Status::Active => "Active",
        Status::Paused => "Paused",
        Status::Closed => "Closed",
        Status::Contested => "Contested",
        Status::Unsupported => "Unsupported",
        Status::Indeterminate => "Indeterminate",
    }
}

fn discrepancy_label(kind: &str) -> &str {
    match kind {
        "contested_authorization" => "Contested authorization",
        "execution_during_pause" => "Execution during a pause",
        "conflicting_execution_receipts" => "Conflicting execution receipts",
        "registered_conflict" => "Registered conflict",
        "unverified_execution_claim" => "Unverified execution claim",
        "unverified_decision_claim" => "Unverified decision claim",
        _ => "Discrepancy",
    }
}

fn tier(level: EpistemicLevel) -> &'static str {
    match level {
        EpistemicLevel::Hearsay => "hearsay",
        EpistemicLevel::Attributed => "attributed",
        EpistemicLevel::FormalEvidence => "formal_evidence",
    }
}

fn format_terms(terms: &Terms) -> String {
    match terms {
        Terms::Quantity { quantity } => format!("{} {}", quantity.value, markdown(&quantity.unit)),
        Terms::Statement {
            key,
            summary,
            attributes,
        } => {
            let mut text = format!("{} ({})", markdown(summary), markdown(key));
            for (name, value) in attributes {
                write!(text, " · {} = {}", markdown(name), markdown(value)).unwrap();
            }
            text
        }
    }
}

fn ids(values: &[String]) -> String {
    if values.is_empty() {
        return "—".into();
    }
    values
        .iter()
        .map(|value| markdown(value))
        .collect::<Vec<_>>()
        .join(", ")
}

fn actor(value: Option<&str>) -> String {
    value.map_or_else(|| "—".into(), markdown)
}

fn markdown(value: &str) -> String {
    let mut escaped = String::new();
    for character in value.chars() {
        match character {
            '\r' => escaped.push_str("\\r"),
            '\n' => escaped.push_str("\\n"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '&' => escaped.push_str("&amp;"),
            '\\' | '`' | '*' | '_' | '[' | ']' | '#' | '|' => {
                escaped.push('\\');
                escaped.push(character);
            }
            _ => escaped.push(character),
        }
    }
    escaped
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Prefix {
    meta: StoreMeta,
    transactions: Vec<Transaction>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Receipt {
    manifest_sha256: String,
    dossier_sha256: String,
    store_id: String,
    #[serde(with = "integer")]
    snapshot_seq: u64,
    snapshot_root: String,
}

pub fn write_compiled(
    snapshot: &dyn Snapshot,
    topic: &TopicSpec,
    policy: &CoveragePolicy,
    out: &Path,
) -> Result<Compilation> {
    let compiled = compile(snapshot, topic, policy)?;
    write_directory(out, |staging| {
        write_outputs(staging, &compiled)?;
        snapshot.check_disclosure()
    })?;
    Ok(compiled)
}

pub fn export(
    snapshot: &dyn Snapshot,
    topic: &TopicSpec,
    policy: &CoveragePolicy,
    out: &Path,
) -> Result<Compilation> {
    let ledger = snapshot.ledger();
    if let Some(rule) = ledger.forgotten_observations.values().next() {
        return Err(error("FORGOTTEN", rule));
    }
    let compiled = compile(snapshot, topic, policy)?;
    write_directory(out, |staging| {
        let seq = snapshot.view().known_seq;
        require(
            !ledger
                .forget_rules
                .values()
                .any(|rule| rule.value.mode == "hard_forget" && rule.seq > seq),
            "historical export predates a hard-forget receipt",
        )?;
        if let Some(rule) = ledger
            .memory_items
            .keys()
            .find_map(|id| ledger.forgotten_memory(id))
        {
            return Err(error("FORGOTTEN", rule));
        }
        let prefix = Prefix {
            meta: ledger.meta.clone(),
            transactions: ledger.transactions[..seq as usize].to_vec(),
        };
        let receipt = Receipt {
            manifest_sha256: sha256(&compiled.manifest_json),
            dossier_sha256: sha256(compiled.dossier.as_bytes()),
            store_id: compiled.manifest.store_id.clone(),
            snapshot_seq: seq,
            snapshot_root: compiled.manifest.snapshot_root.clone(),
        };
        let blobs = staging.join("blobs");
        fs::create_dir(&blobs).map_err(io_error)?;
        for (digest, row) in ledger.blobs.iter().filter(|(_, row)| row.seq <= seq) {
            require(
                row.value.sha256 == *digest && is_digest(digest),
                "unsafe blob identifier",
            )?;
            if ledger.shredded_in_prefix(digest, seq) {
                continue;
            }
            if let Some(rule) = ledger
                .revisions
                .values()
                .filter(|r| &r.value.blob_sha256 == digest)
                .find_map(|r| ledger.forgotten(Some(&r.value.revision_id), None, Some(digest)))
            {
                return Err(error("FORGOTTEN", &rule.forget_id));
            }
            fs::write(blobs.join(digest), ledger.bytes(digest)?).map_err(io_error)?;
        }
        fs::write(staging.join("prefix.json"), encode_prefix(&prefix)?).map_err(io_error)?;
        write_json(staging, "topic_spec.json", topic)?;
        write_json(staging, "coverage_policy.json", policy)?;
        write_outputs(staging, &compiled)?;
        write_json(staging, "bundle_receipt.json", &receipt)?;
        snapshot.check_disclosure()
    })?;
    Ok(compiled)
}

fn write_outputs(dir: &Path, compiled: &Compilation) -> Result<()> {
    fs::write(dir.join("manifest.json"), &compiled.manifest_json).map_err(io_error)?;
    fs::write(dir.join("dossier.md"), &compiled.dossier).map_err(io_error)
}

fn write_json(dir: &Path, name: &str, content: &impl Serialize) -> Result<()> {
    fs::write(dir.join(name), canonical(content)?).map_err(io_error)
}

fn write_directory(out: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let parent = out
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    require(out.file_name().is_some(), "output must name a directory")?;
    fs::create_dir_all(parent).map_err(io_error)?;
    if let Ok(meta) = fs::symlink_metadata(out) {
        require(
            meta.is_dir() && fs::read_dir(out).map_err(io_error)?.next().is_none(),
            "output directory must be empty",
        )?;
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let staging = loop {
        let path = parent.join(format!(
            ".boatmem-export-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => break path,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_error(e)),
        }
    };
    let result = write(&staging).and_then(|()| fs::rename(&staging, out).map_err(io_error));
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn io_error(e: std::io::Error) -> Error {
    error("IO", e)
}

fn read_regular(path: PathBuf) -> Result<Vec<u8>> {
    require(
        fs::symlink_metadata(&path).map_err(io_error)?.is_file(),
        "bundle member must be a regular file",
    )?;
    fs::read(path).map_err(io_error)
}

fn read_json<T: serde::de::DeserializeOwned + Serialize>(dir: &Path, name: &str) -> Result<T> {
    let bytes = read_regular(dir.join(name))?;
    let value = strict_json::<T>(&bytes)?;
    require(canonical(&value)? == bytes, "bundle JSON is not canonical")?;
    Ok(value)
}

fn encode_prefix(prefix: &Prefix) -> Result<Vec<u8>> {
    if prefix.meta.schema_version != boatmem_protocol::legacy::V1 {
        return canonical(prefix);
    }
    let mut wire = serde_json::to_value(prefix).map_err(|e| error("INVALID_JSON", e))?;
    for (index, tx) in prefix.transactions.iter().enumerate() {
        wire["transactions"][index]["rows"] = boatmem_protocol::legacy::encode_v1_rows(&tx.rows)?;
    }
    canonical(&wire)
}

fn read_prefix(dir: &Path) -> Result<Prefix> {
    let bytes = read_regular(dir.join("prefix.json"))?;
    let mut wire: serde_json::Value = strict_json(&bytes)?;
    if wire["meta"]["schema_version"] == boatmem_protocol::legacy::V1 {
        let transactions = wire["transactions"]
            .as_array_mut()
            .ok_or_else(|| error("INVALID_JSON", "expected transactions"))?;
        for tx in transactions {
            let rows = boatmem_protocol::legacy::decode_v1_rows(tx["rows"].take())?;
            tx["rows"] = serde_json::to_value(rows).map_err(|e| error("INVALID_JSON", e))?;
        }
    }
    let prefix = serde_json::from_value(wire).map_err(|e| error("INVALID_JSON", e))?;
    require(
        encode_prefix(&prefix)? == bytes,
        "bundle JSON is not canonical",
    )?;
    Ok(prefix)
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReplayVerdict {
    Pass,
    Fail,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointVerdict {
    Matched,
    Unanchored,
    ScopeCheckpointRequired,
    Mismatch,
}

#[derive(Debug, Serialize)]
pub struct Verification {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_scope: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_seq: Option<u64>,
    pub replay: ReplayVerdict,
    pub checkpoint: CheckpointVerdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn verify_bundle(dir: &Path, checkpoint: Option<&Checkpoint>) -> Verification {
    if read_json::<serde_json::Value>(dir, "bundle_receipt.json")
        .is_ok_and(|r| r["verification_scope"] == "topic_scope")
    {
        return scope::verify(dir, checkpoint);
    }
    let receipt = read_json::<Receipt>(dir, "bundle_receipt.json");
    let prefix = read_prefix(dir);
    let checkpoint_verdict = match (checkpoint, &receipt, &prefix) {
        (None, _, _) => CheckpointVerdict::Unanchored,
        (Some(expected), Ok(receipt), Ok(prefix))
            if expected.store_id == receipt.store_id
                && expected.store_id == prefix.meta.store_id
                && expected.seq == receipt.snapshot_seq
                && expected.seq == prefix.transactions.last().map_or(0, |tx| tx.tx_seq)
                && expected.root == receipt.snapshot_root
                && expected.root
                    == prefix
                        .transactions
                        .last()
                        .map_or(GENESIS, |tx| tx.tx_root.as_str()) =>
        {
            CheckpointVerdict::Matched
        }
        _ => CheckpointVerdict::Mismatch,
    };
    let content_seq = receipt.as_ref().ok().map(|r| r.snapshot_seq);
    let replay = receipt.and_then(|receipt| verify_replay(dir, receipt, prefix?));
    Verification {
        verification_scope: Some("full"),
        content_seq,
        replay: if replay.is_ok() {
            ReplayVerdict::Pass
        } else {
            ReplayVerdict::Fail
        },
        checkpoint: checkpoint_verdict,
        error: replay.err().map(|e| e.to_string()),
    }
}

fn verify_replay(dir: &Path, receipt: Receipt, prefix: Prefix) -> Result<()> {
    #[derive(Deserialize)]
    struct ManifestHeader {
        #[serde(with = "integer")]
        valid_at_utc_us: i64,
        renderer_version: u32,
        ruleset_version: u32,
        ruleset_hash: String,
    }
    let manifest = read_json::<serde_json::Value>(dir, "manifest.json")?;
    let header: ManifestHeader =
        serde_json::from_value(manifest.clone()).map_err(|e| error("INVALID_JSON", e))?;
    let legacy_renderer = header.renderer_version == 1
        && header.ruleset_version == 1
        && prefix.meta.schema_version == boatmem_protocol::legacy::V1
        && header.ruleset_hash == sha256(legacy::RULESET);
    require(
        legacy_renderer
            || (header.ruleset_version == RULESET_VERSION
                && header.renderer_version == RENDERER_VERSION
                && header.ruleset_hash == sha256(RULESET)),
        "unsupported ruleset or renderer",
    )?;
    require(
        prefix.meta.store_id == receipt.store_id
            && prefix.transactions.len() as u64 == receipt.snapshot_seq,
        "receipt does not match full prefix",
    )?;
    let blobs = dir.join("blobs");
    require(
        fs::symlink_metadata(&blobs).map_err(io_error)?.is_dir(),
        "bundle blobs must be a directory",
    )?;
    let mut bytes = BTreeMap::new();
    let shredded: std::collections::BTreeSet<_> = prefix
        .transactions
        .iter()
        .flat_map(|tx| &tx.rows)
        .filter_map(|row| {
            if let Row::ForgetReceipt(r) = row {
                Some(&r.destroyed_key_ids)
            } else {
                None
            }
        })
        .flatten()
        .collect();
    for row in prefix.transactions.iter().flat_map(|tx| &tx.rows) {
        let digest = match row {
            Row::Blob(blob) => Some(&blob.sha256),
            Row::ErasableBlob(blob) if !shredded.contains(&blob.key_id) => Some(&blob.sha256),
            Row::ErasableBlob(blob) => {
                require(
                    is_digest(&blob.sha256)
                        && !blobs.join(&blob.sha256).try_exists().map_err(io_error)?,
                    "shredded blob must have no disclosed preimage",
                )?;
                None
            }
            _ => None,
        };
        if let Some(digest) = digest {
            require(
                is_digest(digest) && !bytes.contains_key(digest),
                "invalid or repeated blob identifier",
            )?;
            bytes.insert(digest.clone(), read_regular(blobs.join(digest))?);
        }
    }
    let ledger = Ledger::replay(prefix.meta, prefix.transactions, &bytes)?;
    require(
        ledger.root(receipt.snapshot_seq)? == receipt.snapshot_root,
        "receipt root mismatch",
    )?;
    let topic: TopicSpec = read_json(dir, "topic_spec.json")?;
    let policy: CoveragePolicy = read_json(dir, "coverage_policy.json")?;
    struct Offline {
        view: View,
        ledger: Ledger,
    }
    impl Snapshot for Offline {
        fn view(&self) -> &View {
            &self.view
        }
        fn ledger(&self) -> &Ledger {
            &self.ledger
        }
    }
    let view = View {
        store_id: receipt.store_id,
        valid_at_utc_us: header.valid_at_utc_us,
        known_seq: receipt.snapshot_seq,
        snapshot_root: receipt.snapshot_root,
    };
    let compiled = compile_snapshot(&Offline { view, ledger }, &topic, &policy, !legacy_renderer)?;
    let (manifest_json, expected_dossier) = if legacy_renderer {
        legacy::outputs(compiled.manifest)?
    } else {
        (compiled.manifest_json, compiled.dossier)
    };
    let dossier = read_regular(dir.join("dossier.md"))?;
    require(
        canonical(&manifest)? == manifest_json && dossier == expected_dossier.as_bytes(),
        "compiled output differs from replay",
    )?;
    require(
        receipt.manifest_sha256 == sha256(&manifest_json)
            && receipt.dossier_sha256 == sha256(&dossier),
        "bundle receipt digest mismatch",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemorySnapshot {
        view: View,
        ledger: Ledger,
    }
    impl Snapshot for MemorySnapshot {
        fn view(&self) -> &View {
            &self.view
        }
        fn ledger(&self) -> &Ledger {
            &self.ledger
        }
    }

    #[test]
    fn coverage_contract_reports_uncovered_intervals_at_the_watermark() {
        let meta = StoreMeta {
            store_id: "00000000-0000-4000-8000-000000000000".into(),
            schema_version: SCHEMA_VERSION,
            created_utc_us: 0,
        };
        let record = |id: &str, from, to| {
            Row::Coverage(CoverageRecord {
                coverage_id: id.into(),
                topic_key: "topic".into(),
                source_scope: "scope".into(),
                expected_from_utc_us: from,
                expected_to_utc_us: to,
                covered_through_utc_us: Some(to),
                status: CoverageStatus::Complete,
                receipt: serde_json::json!({}),
            })
        };
        let ledger = Ledger::new(meta).unwrap();
        let tx = ledger
            .next_transaction(
                5,
                vec![record("a", 0, 10), record("b", 8, 13), record("c", 15, 20)],
            )
            .unwrap();
        let ledger = ledger
            .validated_append(tx.clone(), &BTreeMap::new())
            .unwrap();
        let snapshot = MemorySnapshot {
            view: View {
                store_id: ledger.meta.store_id.clone(),
                valid_at_utc_us: 23,
                known_seq: 1,
                snapshot_root: tx.tx_root,
            },
            ledger,
        };
        let topic = TopicSpec {
            topic_key: "topic".into(),
            decision_keys: vec![],
        };
        let unknown = compile(&snapshot, &topic, &CoveragePolicy::default()).unwrap();
        assert!(unknown.manifest.coverage_unknown);
        assert!(unknown.manifest.coverage_gaps.is_empty());
        let policy = CoveragePolicy {
            scopes: [(
                "scope".into(),
                CoverageWindow {
                    from_utc_us: 0,
                    to_utc_us: 25,
                },
            )]
            .into(),
        };
        let result = compile(&snapshot, &topic, &policy).unwrap();
        assert!(!result.manifest.coverage_unknown);
        assert_eq!(
            result.manifest.coverage_gaps,
            vec![
                Gap {
                    source_scope: "scope".into(),
                    from_utc_us: 13,
                    to_utc_us: 15
                },
                Gap {
                    source_scope: "scope".into(),
                    from_utc_us: 20,
                    to_utc_us: 23
                }
            ]
        );
        assert_eq!(
            result.manifest_json,
            compile(&snapshot, &topic, &policy).unwrap().manifest_json
        );
    }
}
