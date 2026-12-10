use super::{Manifest, markdown};
use boatmem_protocol::{AttestedTerms, Result, Terms, canonical, error, sha256};
use serde_json::{Value, json};
use std::fmt::Write as _;

// Immutable RFC-0001 v1 ruleset byte string preserved verbatim for historical bundle ruleset_hash compatibility.
pub(super) const RULESET: &[u8] = b"verimem RFC-0001 v1: temporal cutoff, explicit causal authorization, immutable tombstones, deduplicated occurrences, half-open coverage windows";

pub(super) fn outputs(mut manifest: Manifest) -> Result<(Vec<u8>, String)> {
    manifest.ruleset_version = 1;
    manifest.renderer_version = 1;
    manifest.ruleset_hash = sha256(RULESET);
    let mut wire = serde_json::to_value(&manifest).map_err(|e| error("INVALID_JSON", e))?;
    let states: Vec<_> = manifest.states.iter().map(|state| {
        let proposals: Vec<_> = state.proposals.iter().map(reported_quantity).collect();
        let executions: Vec<_> = state.executions.iter().map(|execution| {
            let receipts: Vec<_> = execution.receipts.iter().map(reported_quantity).collect();
            json!({"occurrence_key":execution.occurrence_key, "quantity":execution.terms.as_ref().and_then(Terms::quantity), "receipts":receipts})
        }).collect();
        let discrepancies: Vec<_> = state.discrepancies.iter().map(|item| {
            json!({"kind":item.kind, "event_ids":item.event_ids, "anchors":item.anchors})
        }).collect();
        json!({"decision_key":state.decision_key, "generation":state.generation,
            "proposals":proposals, "approval":state.approval.as_ref().and_then(Terms::quantity),
            "authorization":state.authorization, "executions":executions,
            "discrepancies":discrepancies, "anchors":state.anchors})
    }).collect();
    let dossier = render(&manifest, &states, &wire["coverage_gaps"])?;
    wire["states"] = Value::Array(states);
    Ok((canonical(&wire)?, dossier))
}

fn reported_quantity(report: &AttestedTerms) -> Value {
    json!({"event_id":report.event_id, "claim_id":report.claim_id, "quantity":report.terms.quantity(), "anchors":report.anchors})
}

fn json_cell(value: &Value) -> Result<String> {
    let text = String::from_utf8(canonical(value)?).map_err(|e| error("INVALID_JSON", e))?;
    Ok(markdown(&text))
}

fn render(manifest: &Manifest, states: &[Value], coverage_gaps: &Value) -> Result<String> {
    let mut text = String::new();
    writeln!(text, "# Topic {}\n", markdown(&manifest.topic_key)).unwrap();
    writeln!(text, "- Store `{}`\n- Snapshot `{}` `{}`\n- Valid at `{}` (UTC microseconds)\n- coverage_unknown `{}`\n- coverage_gaps {}", manifest.store_id, manifest.snapshot_seq, manifest.snapshot_root, manifest.valid_at_utc_us, manifest.coverage_unknown, json_cell(coverage_gaps)?).unwrap();
    for (state, wire) in manifest.states.iter().zip(states) {
        writeln!(text, "\n## {}\n\n- Generation `{}`\n- Authorization {}\n- Approval {}\n- Proposals {}\n- Execution evidence {}\n- Discrepancies {}", markdown(&state.decision_key), state.generation, json_cell(&wire["authorization"])?, json_cell(&wire["approval"])?, json_cell(&wire["proposals"])?, json_cell(&wire["executions"])?, json_cell(&wire["discrepancies"])?).unwrap();
    }
    if !manifest.evidence.is_empty() {
        text.push_str("\n## Evidence\n");
    }
    for evidence in &manifest.evidence {
        writeln!(
            text,
            "\n- {} (revision {}, bytes `[{}, {})`, SHA-256 `{}`, retracted `{}`)\n  > {}",
            markdown(&evidence.anchor.anchor_id),
            markdown(&evidence.anchor.revision_id),
            evidence.anchor.start_byte,
            evidence.anchor.end_byte,
            evidence.anchor.quote_sha256,
            evidence.retracted,
            json_cell(&json!(evidence.quote))?
        )
        .unwrap();
    }
    Ok(text)
}
