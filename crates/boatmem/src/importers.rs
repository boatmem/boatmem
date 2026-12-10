use boatmem_protocol::{
    DatePrecision, Error, RecordOccurrence, Result, SearchRead, Snapshot, SourceInput, canonical,
    error, require, sha256,
};
use boatmem_store::{Known, Store, now, time};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SessionFormat {
    ClaudeCode,
    Codex,
    Chatgpt,
    ClaudeExport,
}

impl SessionFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Chatgpt => "chatgpt",
            Self::ClaudeExport => "claude-export",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimpleIngestRecord {
    pub id: String,
    pub source: String,
    pub body: String,
    #[serde(default)]
    pub occurred_at: Option<Value>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub stance: Option<String>,
}

struct ValidatedSimpleRecord {
    id: String,
    source: String,
    body: String,
    observed_utc_us: Option<i64>,
    title: Option<String>,
    speaker: Option<String>,
    topics: Vec<String>,
    stance: Option<String>,
}

pub struct ClipOptions {
    pub text: Option<String>,
    pub stdin: bool,
    pub title: Option<String>,
    pub source: String,
    pub topics: Vec<String>,
    pub speaker: Option<String>,
    pub id: Option<String>,
}

#[derive(Default, Serialize)]
pub struct JsonlImportReport {
    pub sources_imported: usize,
    pub sources_unchanged: usize,
    pub records_committed: usize,
    pub final_tx_seq: u64,
}

#[derive(Default, Serialize)]
pub struct SessionImportReport {
    pub format: String,
    pub namespace: String,
    pub sessions_imported: usize,
    pub sessions_unchanged: usize,
    pub sessions_skipped_empty: usize,
    pub turns_committed: usize,
    pub errors: Vec<ImportIssue>,
    pub final_tx_seq: u64,
}

#[derive(Serialize)]
pub struct ImportIssue {
    pub path: String,
    pub reason: String,
}

struct ParsedSession {
    session_id: String,
    title: Option<String>,
    turns: Vec<ParsedTurn>,
}

struct ParsedTurn {
    speaker: String,
    observed_utc_us: Option<i64>,
    text: String,
}

pub fn run_clip(store: &Store, opts: ClipOptions) -> Result<Value> {
    let body = if opts.stdin {
        let raw = read_bytes_or_stdin(None, true)?;
        String::from_utf8(raw)
            .map_err(|_| error("INVALID_PARAMS", "clip stdin must be valid UTF-8"))?
    } else {
        opts.text
            .ok_or_else(|| error("INVALID_PARAMS", "pass --text <TEXT> or --stdin"))?
    };
    let clean = body.trim().to_string();
    require(!clean.is_empty(), "clip text must not be empty")?;
    require(
        !clean.contains('\0'),
        "clip text must not contain NUL bytes",
    )?;
    let source = opts.source.trim().to_string();
    require(!source.is_empty(), "clip source must not be empty")?;

    let id = opts
        .id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let digest = sha256(clean.as_bytes());
            format!("clip:{}", &digest[..16])
        });
    let observed = now();
    let validated = ValidatedSimpleRecord {
        id: id.clone(),
        source: source.clone(),
        body: clean,
        observed_utc_us: None,
        title: opts
            .title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        speaker: opts
            .speaker
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        topics: normalize_topics(opts.topics),
        stance: None,
    };
    let (doc_bytes, start_byte, end_byte) = format_simple_doc(&validated);
    let quote = &doc_bytes[start_byte..end_byte];
    let quote_hash = sha256(quote);
    let record_id = stable_id("rec", &json!(["clip", source, id, quote_hash]))?;
    let input = SourceInput {
        namespace: source.clone(),
        upstream_object_id: id.clone(),
        upstream_version: None,
        media_type: "text/markdown".into(),
        parent_revision_id: None,
        bytes: doc_bytes.clone(),
    };
    let (status, revision_id) = match store.ingest_changed(observed, input)? {
        Some(imported) => ("imported", Some(imported.revision_id)),
        None => {
            let existing = existing_record_quote_pairs(store)?;
            if existing.contains(&(record_id.clone(), quote_hash.clone())) {
                ("unchanged", None)
            } else {
                ("repaired", find_latest_revision_id(store, &source, &id)?)
            }
        }
    };
    if let Some(revision_id) = revision_id {
        let occurrence_id = stable_id(
            "occ",
            &json!(["clip_occ", revision_id, start_byte, end_byte]),
        )?;
        let seq = store.import_records(
            observed,
            vec![RecordOccurrence {
                occurrence_id: occurrence_id.clone(),
                record_id: record_id.clone(),
                revision_id: revision_id.clone(),
                start_byte,
                end_byte,
                quote_sha256: quote_hash,
                source_kind: source,
                topics: validated.topics,
                observed_utc_us: Some(observed),
                date_precision: Some(DatePrecision::Second),
                speaker: validated.speaker,
                stance: None,
            }],
        )?;
        Ok(json!({
            "status": status,
            "id": id,
            "revision_id": revision_id,
            "record_id": record_id,
            "occurrence_id": occurrence_id,
            "final_tx_seq": seq,
        }))
    } else {
        Ok(json!({
            "status": "unchanged",
            "id": id,
            "final_tx_seq": latest_seq(store)?,
        }))
    }
}

pub fn read_bytes_or_stdin(file: Option<&Path>, stdin: bool) -> Result<Vec<u8>> {
    if stdin || file == Some(Path::new("-")) {
        let mut raw = Vec::new();
        std::io::stdin()
            .lock()
            .read_to_end(&mut raw)
            .map_err(io_err)?;
        return Ok(raw);
    }
    let path = file.ok_or_else(|| error("INVALID_PARAMS", "pass --file <PATH> or --stdin"))?;
    fs::read(path).map_err(io_err)
}

pub fn import_records_jsonl(store: &Store, raw: &[u8]) -> Result<JsonlImportReport> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| error("INVALID_PARAMS", "JSONL input must be valid UTF-8"))?;

    // Phase 1: strictly parse and validate the ENTIRE batch before any ledger write.
    let mut direct_occurrences = Vec::new();
    let mut validated_simple = Vec::new();
    let mut seen_keys: BTreeMap<(String, String), String> = BTreeMap::new();

    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line_no = idx + 1;
        let val: Value = serde_json::from_str(trimmed).map_err(|e| {
            error(
                "INVALID_PARAMS",
                format!("invalid JSON on line {line_no}: {e}"),
            )
        })?;
        let obj = val.as_object().ok_or_else(|| {
            error(
                "INVALID_PARAMS",
                format!("line {line_no} must be a JSON object"),
            )
        })?;
        if obj.contains_key("occurrence_id") && obj.contains_key("revision_id") {
            let occ: RecordOccurrence = serde_json::from_value(val).map_err(|e| {
                error(
                    "INVALID_PARAMS",
                    format!("invalid RecordOccurrence on line {line_no}: {e}"),
                )
            })?;
            direct_occurrences.push(occ);
        } else {
            let rec: SimpleIngestRecord = serde_json::from_value(val).map_err(|e| {
                error(
                    "INVALID_PARAMS",
                    format!("invalid ingest record on line {line_no}: {e}"),
                )
            })?;
            let v = validate_simple_record(rec, line_no)?;
            let key = (v.source.clone(), v.id.clone());
            let (canon_doc, _, _) = format_simple_doc(&v);
            let doc_sig = sha256(&canon_doc);
            if let Some(prev_sig) = seen_keys.get(&key) {
                require(
                    prev_sig == &doc_sig,
                    &format!(
                        "line {line_no}: conflicting duplicate (source, id) = ({}, {}) in the same batch",
                        v.source, v.id
                    ),
                )?;
                continue;
            }
            seen_keys.insert(key, doc_sig);
            validated_simple.push(v);
        }
    }

    // Phase 2: inspect existing (record_id, quote_sha256) pairs so re-imports never mint duplicates,
    // and repair missing occurrences if a source already exists without its occurrence.
    let mut existing_pairs = existing_record_quote_pairs(store)?;
    let mut report = JsonlImportReport::default();

    if !direct_occurrences.is_empty() {
        report.records_committed += direct_occurrences.len();
        report.final_tx_seq = store.import_records(now(), direct_occurrences)?;
    }

    for rec in validated_simple {
        let (doc_bytes, start_byte, end_byte) = format_simple_doc(&rec);
        let quote = &doc_bytes[start_byte..end_byte];
        let quote_hash = sha256(quote);
        let record_id = stable_id("rec", &json!(["pipe", rec.source, rec.id, quote_hash]))?;

        let input = SourceInput {
            namespace: rec.source.clone(),
            upstream_object_id: rec.id.clone(),
            upstream_version: None,
            media_type: "text/markdown".into(),
            parent_revision_id: None,
            bytes: doc_bytes.clone(),
        };

        let revision_id = match store.ingest_changed(now(), input)? {
            Some(imported) => {
                report.sources_imported += 1;
                Some(imported.revision_id)
            }
            None => {
                report.sources_unchanged += 1;
                if existing_pairs.contains(&(record_id.clone(), quote_hash.clone())) {
                    None
                } else {
                    find_latest_revision_id(store, &rec.source, &rec.id)?
                }
            }
        };

        if let Some(revision_id) = revision_id {
            let occurrence_id = stable_id(
                "occ",
                &json!(["pipe_occ", revision_id, start_byte, end_byte]),
            )?;
            let occ = RecordOccurrence {
                occurrence_id,
                record_id: record_id.clone(),
                revision_id,
                start_byte,
                end_byte,
                quote_sha256: quote_hash.clone(),
                source_kind: rec.source,
                topics: rec.topics,
                observed_utc_us: rec.observed_utc_us,
                date_precision: rec.observed_utc_us.map(|_| DatePrecision::Second),
                speaker: rec.speaker,
                stance: rec.stance,
            };
            report.final_tx_seq = store.import_records(now(), vec![occ])?;
            report.records_committed += 1;
            existing_pairs.insert((record_id, quote_hash));
        }
    }

    if report.final_tx_seq == 0 {
        report.final_tx_seq = latest_seq(store)?;
    }
    Ok(report)
}

pub fn import_sessions(
    store: &Store,
    format: SessionFormat,
    path: &Path,
    namespace: Option<&str>,
) -> Result<SessionImportReport> {
    let ns = namespace
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format.as_str())
        .to_string();
    require(path.exists(), "import path does not exist")?;

    let mut report = SessionImportReport {
        format: format.as_str().into(),
        namespace: ns.clone(),
        ..SessionImportReport::default()
    };

    // Phase 1: parse all sessions upfront before writing to the store.
    let mut sessions = Vec::new();
    match format {
        SessionFormat::ClaudeCode => {
            for file in collect_files(path, "jsonl", &mut report.errors) {
                match parse_claude_code_jsonl(&file, path) {
                    Ok(Some(session)) => sessions.push(session),
                    Ok(None) => report.sessions_skipped_empty += 1,
                    Err(err) => report.errors.push(issue(&file.display().to_string(), err)),
                }
            }
        }
        SessionFormat::Codex => {
            for file in collect_files(path, "jsonl", &mut report.errors) {
                match parse_codex_jsonl(&file, path) {
                    Ok(Some(session)) => sessions.push(session),
                    Ok(None) => report.sessions_skipped_empty += 1,
                    Err(err) => report.errors.push(issue(&file.display().to_string(), err)),
                }
            }
        }
        SessionFormat::Chatgpt => {
            for file in collect_files(path, "json", &mut report.errors) {
                match parse_chatgpt_export(&file) {
                    Ok(parsed) => {
                        for item in parsed {
                            if item.turns.is_empty() {
                                report.sessions_skipped_empty += 1;
                            } else {
                                sessions.push(item);
                            }
                        }
                    }
                    Err(err) => report.errors.push(issue(&file.display().to_string(), err)),
                }
            }
        }
        SessionFormat::ClaudeExport => {
            for file in collect_files(path, "json", &mut report.errors) {
                match parse_claude_export(&file) {
                    Ok(parsed) => {
                        for item in parsed {
                            if item.turns.is_empty() {
                                report.sessions_skipped_empty += 1;
                            } else {
                                sessions.push(item);
                            }
                        }
                    }
                    Err(err) => report.errors.push(issue(&file.display().to_string(), err)),
                }
            }
        }
    }

    sessions.sort_unstable_by(|a, b| a.session_id.cmp(&b.session_id));

    let mut existing_pairs = existing_record_quote_pairs(store)?;

    // Phase 2: ingest each session and immediately commit only its new/missing turn occurrences.
    for session in sessions {
        let (doc_bytes, spans) = render_session_markdown(&session);
        let upstream_id = format!("{}:{}", format.as_str(), session.session_id);
        let input = SourceInput {
            namespace: ns.clone(),
            upstream_object_id: upstream_id.clone(),
            upstream_version: None,
            media_type: "text/markdown".into(),
            parent_revision_id: None,
            bytes: doc_bytes.clone(),
        };
        let revision_id = match store.ingest_changed(now(), input) {
            Ok(Some(imported)) => {
                report.sessions_imported += 1;
                Some(imported.revision_id)
            }
            Ok(None) => {
                report.sessions_unchanged += 1;
                find_latest_revision_id(store, &ns, &upstream_id)?
            }
            Err(err) => {
                report.errors.push(issue(&upstream_id, err));
                None
            }
        };

        let Some(revision_id) = revision_id else {
            continue;
        };

        let mut session_occs = Vec::new();
        let mut content_ordinals: BTreeMap<(String, String), usize> = BTreeMap::new();
        for (turn, (start_byte, end_byte)) in session.turns.iter().zip(spans) {
            let quote = &doc_bytes[start_byte..end_byte];
            let quote_hash = sha256(quote);
            let ord = content_ordinals
                .entry((turn.speaker.clone(), quote_hash.clone()))
                .or_insert(0);
            let occurrence_ordinal = *ord;
            *ord += 1;

            // Content-addressed turn identity: inserting an earlier turn or appending later turns
            // never reuses an existing record_id for a contradictory quote.
            let record_id = stable_id(
                "rec",
                &json!([
                    "session_turn",
                    format.as_str(),
                    session.session_id,
                    turn.speaker,
                    quote_hash,
                    occurrence_ordinal
                ]),
            )?;
            if existing_pairs.contains(&(record_id.clone(), quote_hash.clone())) {
                continue;
            }
            let occurrence_id = stable_id(
                "occ",
                &json!(["session_occ", revision_id, start_byte, end_byte]),
            )?;
            session_occs.push(RecordOccurrence {
                occurrence_id,
                record_id: record_id.clone(),
                revision_id: revision_id.clone(),
                start_byte,
                end_byte,
                quote_sha256: quote_hash.clone(),
                source_kind: format.as_str().into(),
                topics: vec![ns.clone()],
                observed_utc_us: turn.observed_utc_us,
                date_precision: turn.observed_utc_us.map(|_| DatePrecision::Second),
                speaker: Some(turn.speaker.clone()),
                stance: None,
            });
            existing_pairs.insert((record_id, quote_hash));
        }

        if !session_occs.is_empty() {
            let count = session_occs.len();
            report.final_tx_seq = store.import_records(now(), session_occs)?;
            report.turns_committed += count;
        }
    }

    if report.final_tx_seq == 0 {
        report.final_tx_seq = latest_seq(store)?;
    }
    report
        .errors
        .sort_unstable_by(|a, b| (&a.path, &a.reason).cmp(&(&b.path, &b.reason)));
    Ok(report)
}

fn validate_simple_record(
    rec: SimpleIngestRecord,
    line_no: usize,
) -> Result<ValidatedSimpleRecord> {
    let id = rec.id.trim().to_string();
    let source = rec.source.trim().to_string();
    let body = rec.body.trim_end().to_string();
    require(
        !id.is_empty(),
        &format!("line {line_no}: ingest record id is required"),
    )?;
    require(
        !source.is_empty(),
        &format!("line {line_no}: ingest record source is required"),
    )?;
    require(
        !body.trim().is_empty(),
        &format!("line {line_no}: ingest record body is required"),
    )?;
    require(
        !body.contains('\0'),
        &format!("line {line_no}: ingest record body must not contain NUL bytes"),
    )?;
    let observed_utc_us = match rec.occurred_at.as_ref() {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_flexible_timestamp(v).map_err(|e| {
            error(
                "INVALID_PARAMS",
                format!("line {line_no}: invalid occurred_at: {e}"),
            )
        })?),
    };
    let title = rec
        .title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(t) = &title {
        require(
            !t.contains('\0'),
            &format!("line {line_no}: title must not contain NUL bytes"),
        )?;
    }
    let speaker = rec
        .speaker
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let stance = rec
        .stance
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(ValidatedSimpleRecord {
        id,
        source,
        body,
        observed_utc_us,
        title,
        speaker,
        topics: normalize_topics(rec.topics),
        stance,
    })
}

fn format_simple_doc(rec: &ValidatedSimpleRecord) -> (Vec<u8>, usize, usize) {
    // Include metadata in the hashed canonical document so updating speaker, occurred_at,
    // topics, or stance produces a new revision instead of silently reporting unchanged,
    // while keeping start_byte..end_byte pinned strictly to the verbatim body bytes.
    let mut doc = String::new();
    let mut meta = Vec::new();
    if let Some(speaker) = &rec.speaker {
        meta.push(format!("speaker: {speaker}"));
    }
    if let Some(us) = rec.observed_utc_us {
        let label = chrono::DateTime::from_timestamp_micros(us)
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_else(|| us.to_string());
        meta.push(format!("occurred_at: {label}"));
    }
    if !rec.topics.is_empty() {
        meta.push(format!("topics: {}", rec.topics.join(", ")));
    }
    if let Some(stance) = &rec.stance {
        meta.push(format!("stance: {stance}"));
    }
    if !meta.is_empty() {
        doc.push_str("---\n");
        for line in meta {
            doc.push_str(&line);
            doc.push('\n');
        }
        doc.push_str("---\n\n");
    }
    if let Some(title) = &rec.title {
        doc.push_str("# ");
        doc.push_str(title);
        doc.push_str("\n\n");
    }
    let start_byte = doc.len();
    doc.push_str(&rec.body);
    let end_byte = doc.len();
    doc.push('\n');
    (doc.into_bytes(), start_byte, end_byte)
}

fn render_session_markdown(session: &ParsedSession) -> (Vec<u8>, Vec<(usize, usize)>) {
    let mut doc = String::new();
    let heading = session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&session.session_id);
    doc.push_str("# ");
    doc.push_str(heading);
    doc.push_str("\n\n");

    let mut spans = Vec::with_capacity(session.turns.len());
    for (idx, turn) in session.turns.iter().enumerate() {
        let ts_label = turn
            .observed_utc_us
            .and_then(chrono::DateTime::from_timestamp_micros)
            .map(|dt| format!(" ({})", dt.to_rfc3339()))
            .unwrap_or_default();
        doc.push_str(&format!(
            "## Turn {} [{}]{}\n",
            idx + 1,
            turn.speaker,
            ts_label
        ));
        let start = doc.len();
        doc.push_str(turn.text.trim());
        let end = doc.len();
        doc.push_str("\n\n");
        spans.push((start, end));
    }
    (doc.into_bytes(), spans)
}

fn existing_record_quote_pairs(store: &Store) -> Result<BTreeSet<(String, String)>> {
    let snapshot = store.snapshot(now(), Known::Latest)?;
    let mut pairs = BTreeSet::new();
    for row in snapshot.ledger().record_occurrences.values() {
        pairs.insert((row.value.record_id.clone(), row.value.quote_sha256.clone()));
    }
    Ok(pairs)
}

fn find_latest_revision_id(
    store: &Store,
    namespace: &str,
    upstream_object_id: &str,
) -> Result<Option<String>> {
    let snapshot = store.snapshot(now(), Known::Latest)?;
    let ledger = snapshot.ledger();
    let Some(source) = ledger.sources.values().find(|row| {
        row.value.namespace == namespace && row.value.upstream_object_id == upstream_object_id
    }) else {
        return Ok(None);
    };
    let latest = ledger
        .revisions
        .values()
        .filter(|row| row.value.source_id == source.value.source_id)
        .max_by_key(|row| row.seq)
        .map(|row| row.value.revision_id.clone());
    Ok(latest)
}

fn collect_files(root: &Path, ext: &str, errors: &mut Vec<ImportIssue>) -> Vec<PathBuf> {
    if root.is_file() {
        return vec![root.to_path_buf()];
    }
    let mut files = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        match fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = match entry {
                        Ok(entry) => entry,
                        Err(err) => {
                            errors.push(issue(&dir.display().to_string(), err));
                            continue;
                        }
                    };
                    let path = entry.path();
                    match entry.file_type() {
                        Ok(ft) if ft.is_dir() => dirs.push(path),
                        Ok(ft) if ft.is_file() => {
                            if path
                                .extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|e| e.eq_ignore_ascii_case(ext))
                            {
                                files.push(path);
                            }
                        }
                        Ok(_) => {}
                        Err(err) => errors.push(issue(&path.display().to_string(), err)),
                    }
                }
            }
            Err(err) => errors.push(issue(&dir.display().to_string(), err)),
        }
    }
    files.sort_unstable();
    files
}

fn parse_claude_code_jsonl(file: &Path, root: &Path) -> Result<Option<ParsedSession>> {
    let raw = fs::read_to_string(file).map_err(io_err)?;
    let fallback_id = fallback_session_id(file, root);
    let mut session_id: Option<String> = None;
    let mut turns = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if session_id.is_none() {
            session_id = val
                .get("sessionId")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        let msg = val.get("message").unwrap_or(&val);
        let role = msg
            .get("role")
            .or_else(|| val.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let speaker = match role {
            "user" | "human" => "user",
            "assistant" => "assistant",
            _ => continue,
        };
        let text = extract_text_content(msg.get("content"));
        let clean = validate_turn_text(&text)?;
        if clean.is_empty() {
            continue;
        }
        let observed = val
            .get("timestamp")
            .or_else(|| msg.get("timestamp"))
            .and_then(|v| parse_flexible_timestamp(v).ok());
        turns.push(ParsedTurn {
            speaker: speaker.into(),
            observed_utc_us: observed,
            text: clean,
        });
    }

    if turns.is_empty() {
        return Ok(None);
    }
    Ok(Some(ParsedSession {
        session_id: session_id.unwrap_or(fallback_id),
        title: None,
        turns,
    }))
}

fn parse_codex_jsonl(file: &Path, root: &Path) -> Result<Option<ParsedSession>> {
    let raw = fs::read_to_string(file).map_err(io_err)?;
    let fallback_id = fallback_session_id(file, root);
    let mut session_id: Option<String> = None;
    let mut turns = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "session_meta" {
            if let Some(id) = val
                .pointer("/payload/id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                session_id = Some(id.to_string());
            }
            continue;
        }

        let (role_opt, content_opt) = if kind == "response_item" {
            let payload = val.get("payload");
            if payload.and_then(|p| p.get("type")).and_then(|v| v.as_str()) == Some("message") {
                (
                    payload.and_then(|p| p.get("role")).and_then(|v| v.as_str()),
                    payload.and_then(|p| p.get("content")),
                )
            } else {
                (None, None)
            }
        } else {
            (val.get("role").and_then(|v| v.as_str()), val.get("content"))
        };

        let speaker = match role_opt {
            Some("user") => "user",
            Some("assistant") => "assistant",
            _ => continue,
        };
        let text = extract_text_content(content_opt);
        let clean = validate_turn_text(&text)?;
        if clean.is_empty() {
            continue;
        }
        let observed = val
            .get("timestamp")
            .and_then(|v| parse_flexible_timestamp(v).ok());
        turns.push(ParsedTurn {
            speaker: speaker.into(),
            observed_utc_us: observed,
            text: clean,
        });
    }

    if turns.is_empty() {
        return Ok(None);
    }
    Ok(Some(ParsedSession {
        session_id: session_id.unwrap_or(fallback_id),
        title: None,
        turns,
    }))
}

fn parse_chatgpt_export(file: &Path) -> Result<Vec<ParsedSession>> {
    let raw = fs::read_to_string(file).map_err(io_err)?;
    let root: Value = serde_json::from_str(&raw)
        .map_err(|e| error("INVALID_PARAMS", format!("invalid ChatGPT JSON: {e}")))?;
    let convs = root
        .as_array()
        .ok_or_else(|| error("INVALID_PARAMS", "ChatGPT export must be a JSON array"))?;

    let mut sessions = Vec::new();
    for (idx, conv) in convs.iter().enumerate() {
        let session_id = conv
            .get("id")
            .or_else(|| conv.get("conversation_id"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("chatgpt-{idx}"));
        let title = conv
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let Some(mapping) = conv.get("mapping").and_then(|v| v.as_object()) else {
            continue;
        };

        let mut ordered_ids = Vec::new();
        if let Some(mut cur) = conv.get("current_node").and_then(|v| v.as_str()) {
            let mut visited = BTreeSet::new();
            while visited.insert(cur.to_string()) {
                ordered_ids.push(cur.to_string());
                match mapping
                    .get(cur)
                    .and_then(|n| n.get("parent"))
                    .and_then(|v| v.as_str())
                {
                    Some(parent) => cur = parent,
                    None => break,
                }
            }
            ordered_ids.reverse();
        } else {
            let mut by_time: BTreeMap<(i64, String), String> = BTreeMap::new();
            for (node_id, node) in mapping {
                let ts = node
                    .pointer("/message/create_time")
                    .and_then(|v| parse_flexible_timestamp(v).ok())
                    .unwrap_or(0);
                by_time.insert((ts, node_id.clone()), node_id.clone());
            }
            ordered_ids.extend(by_time.into_values());
        }

        let mut turns = Vec::new();
        for node_id in ordered_ids {
            let Some(msg) = mapping.get(&node_id).and_then(|n| n.get("message")) else {
                continue;
            };
            let role = msg
                .pointer("/author/role")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let speaker = match role {
                "user" => "user",
                "assistant" => "assistant",
                _ => continue,
            };
            let parts = msg.pointer("/content/parts").and_then(|v| v.as_array());
            let mut joined = Vec::new();
            if let Some(parts) = parts {
                for part in parts {
                    if let Some(s) = part.as_str() {
                        joined.push(s.to_string());
                    } else if let Some(s) = part.get("text").and_then(|v| v.as_str()) {
                        joined.push(s.to_string());
                    }
                }
            }
            let clean = validate_turn_text(&joined.join("\n"))?;
            if clean.is_empty() {
                continue;
            }
            let observed = msg
                .get("create_time")
                .and_then(|v| parse_flexible_timestamp(v).ok());
            turns.push(ParsedTurn {
                speaker: speaker.into(),
                observed_utc_us: observed,
                text: clean,
            });
        }
        sessions.push(ParsedSession {
            session_id,
            title,
            turns,
        });
    }
    Ok(sessions)
}

fn parse_claude_export(file: &Path) -> Result<Vec<ParsedSession>> {
    let raw = fs::read_to_string(file).map_err(io_err)?;
    let root: Value = serde_json::from_str(&raw)
        .map_err(|e| error("INVALID_PARAMS", format!("invalid Claude export JSON: {e}")))?;
    let convs = root
        .as_array()
        .ok_or_else(|| error("INVALID_PARAMS", "Claude export must be a JSON array"))?;

    let mut sessions = Vec::new();
    for (idx, conv) in convs.iter().enumerate() {
        let session_id = conv
            .get("uuid")
            .or_else(|| conv.get("id"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("claude-{idx}"));
        let title = conv
            .get("name")
            .or_else(|| conv.get("title"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let Some(messages) = conv.get("chat_messages").and_then(|v| v.as_array()) else {
            continue;
        };

        let mut turns = Vec::new();
        for msg in messages {
            let sender = msg
                .get("sender")
                .or_else(|| msg.get("role"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let speaker = match sender {
                "human" | "user" => "user",
                "assistant" => "assistant",
                _ => continue,
            };
            let direct = msg.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let text = if !direct.trim().is_empty() {
                direct.to_string()
            } else {
                extract_text_content(msg.get("content"))
            };
            let clean = validate_turn_text(&text)?;
            if clean.is_empty() {
                continue;
            }
            let observed = msg
                .get("created_at")
                .and_then(|v| parse_flexible_timestamp(v).ok());
            turns.push(ParsedTurn {
                speaker: speaker.into(),
                observed_utc_us: observed,
                text: clean,
            });
        }
        sessions.push(ParsedSession {
            session_id,
            title,
            turns,
        });
    }
    Ok(sessions)
}

fn extract_text_content(content: Option<&Value>) -> String {
    let Some(val) = content else {
        return String::new();
    };
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    if let Some(arr) = val.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str() {
                parts.push(s.to_string());
                continue;
            }
            let block_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if matches!(block_type, "text" | "input_text" | "output_text" | "")
                && let Some(s) = item.get("text").and_then(|v| v.as_str())
            {
                parts.push(s.to_string());
            }
        }
        return parts.join("\n");
    }
    String::new()
}

fn validate_turn_text(raw: &str) -> Result<String> {
    require(
        !raw.contains('\0'),
        "session text must not contain NUL bytes",
    )?;
    Ok(raw.trim().to_string())
}

fn parse_flexible_timestamp(val: &Value) -> Result<i64> {
    if let Some(s) = val.as_str() {
        return time(s.trim());
    }
    if let Some(n) = val.as_i64() {
        return Ok(epoch_to_micros(n));
    }
    if let Some(f) = val.as_f64() {
        require(f.is_finite(), "timestamp must be finite")?;
        if f.abs() < 1e11 {
            return Ok((f * 1_000_000.0) as i64);
        }
        if f.abs() < 1e14 {
            return Ok((f * 1_000.0) as i64);
        }
        return Ok(f as i64);
    }
    Err(error(
        "INVALID_PARAMS",
        "occurred_at must be RFC3339 string or numeric epoch",
    ))
}

fn epoch_to_micros(n: i64) -> i64 {
    let abs = n.unsigned_abs();
    if abs < 100_000_000_000 {
        n.saturating_mul(1_000_000)
    } else if abs < 100_000_000_000_000 {
        n.saturating_mul(1_000)
    } else {
        n
    }
}

fn normalize_topics(topics: Vec<String>) -> Vec<String> {
    let mut set = BTreeSet::new();
    for topic in topics {
        let t = topic.trim();
        if !t.is_empty() {
            set.insert(t.to_string());
        }
    }
    set.into_iter().collect()
}

fn fallback_session_id(file: &Path, root: &Path) -> String {
    file.strip_prefix(root)
        .ok()
        .and_then(|rel| rel.to_str())
        .filter(|s| !s.is_empty())
        .or_else(|| file.file_name().and_then(|n| n.to_str()))
        .unwrap_or("session")
        .to_string()
}

fn latest_seq(store: &Store) -> Result<u64> {
    store.with_search_snapshot(now(), Known::Latest, |reader| {
        Ok(reader.watermark().known_seq)
    })
}

fn issue(path: &str, reason: impl std::fmt::Display) -> ImportIssue {
    ImportIssue {
        path: path.into(),
        reason: reason.to_string(),
    }
}

fn stable_id(prefix: &str, value: &Value) -> Result<String> {
    let digest = sha256(&canonical(value)?);
    Ok(format!("{prefix}:{}", &digest[..32]))
}

fn io_err(err: std::io::Error) -> Error {
    error("IO", err)
}
