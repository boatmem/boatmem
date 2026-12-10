use boatmem_compile::{CheckpointVerdict, ReplayVerdict, export, verify_bundle};
use boatmem_protocol::*;
use boatmem_search::{DEFAULT_SCAN_BUDGET, Mode, Query, rebuild, search};
use boatmem_store::{Known, Store, revision_id, source_id, time};
use serde_json::{Value, json};
use std::path::Path;

pub const DECISION: &str = "initial-shipment";
pub const TOPIC: &str = "shipment";
pub const MON: &str = "2026-11-30T10:00:00+08:00";
pub const TUE: &str = "2026-12-01T10:00:00+08:00";
pub const WED_BEFORE: &str = "2026-12-02T08:59:59.999999+08:00";
pub const WED_PAUSE: &str = "2026-12-02T09:00:00.000000+08:00";
pub const THU: &str = "2026-12-03T10:00:00+08:00";
pub const THU_END: &str = "2026-12-03T23:59:59.999999+08:00";
pub const FRI: &str = "2026-12-04T10:00:00+08:00";

struct Item {
    id: &'static str,
    text: &'static str,
    recorded: &'static str,
    effective: &'static str,
}

const MINUTES: Item = Item {
    id: "mon-minutes",
    text: "Meeting minutes: proposal to ship 500 units (500 件), with AI notes.\r\n",
    recorded: MON,
    effective: MON,
};
const APPROVAL: Item = Item {
    id: "tue-approval",
    text: "Customer email: approved initial shipment of 300 units.\n",
    recorded: TUE,
    effective: TUE,
};
const RECEIPT: Item = Item {
    id: "thu-receipt",
    text: "Warehouse receipt: 200 units delivered. Occurrence WH-001.\n",
    recorded: THU,
    effective: THU,
};
const PAUSE: Item = Item {
    id: "fri-pause",
    text: "暂停: pause shipment effective Wednesday 09:00 Asia/Shanghai.\n",
    recorded: FRI,
    effective: WED_PAUSE,
};

pub fn run(dir: &Path) -> Result<Value> {
    std::fs::create_dir_all(dir).map_err(super::io_error)?;
    let db = dir.join("ledger.db");
    require(
        !db.try_exists().map_err(super::io_error)?,
        "demo requires a fresh ledger directory",
    )?;
    let store = Store::init(db)?;
    let payload = Payload::Proposal { terms: units(500) };
    let monday = ingest(&store, &MINUTES, payload.clone(), None)?;
    ingest(
        &store,
        &APPROVAL,
        Payload::Decision {
            terms: DecisionAction::Approve { terms: units(300) },
        },
        None,
    )?;
    ingest(
        &store,
        &RECEIPT,
        Payload::Execution {
            terms: units(200),
            occurrence_key: Some("WH-001".into()),
        },
        None,
    )?;
    ingest(
        &store,
        &PAUSE,
        Payload::Decision {
            terms: DecisionAction::Pause,
        },
        Some(APPROVAL.id),
    )?;
    let index = dir.join("search.db");
    let spec = TopicSpec {
        topic_key: TOPIC.into(),
        decision_keys: Vec::new(),
    };
    let policy = CoveragePolicy::default();
    let snap = store.snapshot(time(THU_END)?, Known::Latest)?;
    rebuild(&snap, &index)?;
    let before = grid(&store)?;
    let query = Query {
        query: "shipment",
        mode: Mode::Current,
        limit: 20,
        offset: 0,
        scan_budget: DEFAULT_SCAN_BUDGET,
        ..Query::default()
    };
    let search_before =
        serde_json::to_vec(&search(&snap, &index, query, |seq| store.root_at(seq))?)
            .map_err(|e| error("INVALID_JSON", e))?;
    let compiled_before = boatmem_compile::compile(&snap, &spec, &policy)?;
    let replayed = ingest(&store, &MINUTES, payload, None)?;
    require(monday == replayed, "reimport changed the Monday receipt")?;
    std::fs::remove_file(&index).map_err(super::io_error)?;
    let snap = store.snapshot(time(THU_END)?, Known::Latest)?;
    let header = rebuild(&snap, &index)?;
    let after = grid(&store)?;
    require(
        canonical(&before)? == canonical(&after)?,
        "reimport changed state answers",
    )?;
    require(
        search_before
            == serde_json::to_vec(&search(&snap, &index, query, |seq| store.root_at(seq))?)
                .map_err(|e| error("INVALID_JSON", e))?,
        "rebuild changed canonical search results",
    )?;
    let compiled = export(&snap, &spec, &policy, &dir.join("bundle"))?;
    require(
        compiled_before.manifest_json == compiled.manifest_json
            && compiled_before.dossier == compiled.dossier,
        "rebuild changed deterministic compilation",
    )?;
    let checkpoint = Checkpoint {
        store_id: header.store_id,
        seq: header.built_through_seq,
        root: header.prefix_root,
    };
    let verified = verify_bundle(&dir.join("bundle"), Some(&checkpoint));
    require(
        verified.replay == ReplayVerdict::Pass && verified.checkpoint == CheckpointVerdict::Matched,
        "offline verification failed",
    )?;
    Ok(
        json!({"cells": after, "monday_reimport_same_receipt": true, "index_rebuild_byte_identical": true, "manifest_sha256": sha256(&compiled.manifest_json), "dossier_sha256": sha256(compiled.dossier.as_bytes()), "checkpoint": checkpoint, "offline_verification": {"replay":verified.replay,"checkpoint":verified.checkpoint}}),
    )
}

fn grid(store: &Store) -> Result<Vec<Value>> {
    let points = [
        (
            "mon_k1",
            "2026-11-30T23:59:59.999999+08:00",
            1,
            Status::None,
            None,
            false,
        ),
        (
            "tue_k2",
            "2026-12-01T23:59:59.999999+08:00",
            2,
            Status::Active,
            None,
            false,
        ),
        (
            "wed_before_pause_k4",
            WED_BEFORE,
            4,
            Status::Active,
            None,
            false,
        ),
        ("wed_at_pause_k4", WED_PAUSE, 4, Status::Paused, None, false),
        ("thu_k3", THU_END, 3, Status::Active, Some(200), false),
        ("thu_k4", THU_END, 4, Status::Paused, Some(200), true),
    ];
    points
        .into_iter()
        .map(|(case, at, seq, expected, delivered, discrepancy)| {
            let d = time(at)?;
            let snap = store.snapshot(d, Known::Seq(seq))?;
            let state = as_of(snap.ledger(), DECISION, d, seq)?;
            require(
                state.proposals.len() == 1
                    && state.proposals[0].terms == units(500)
                    && state.authorization == expected
                    && state.approval == (seq > 1).then(|| units(300)),
                "trap proposal or authorization result differs",
            )?;
            require(
                state.executions.len() == usize::from(delivered.is_some())
                    && state
                        .executions
                        .first()
                        .and_then(|execution| execution.terms.as_ref().and_then(Terms::quantity))
                        .map(|quantity| quantity.value)
                        == delivered,
                "trap execution differs",
            )?;
            require(
                state.discrepancies.len() == usize::from(discrepancy),
                "trap discrepancies differ",
            )?;
            if discrepancy {
                let discrepancy = &state.discrepancies[0];
                require(
                    discrepancy.kind == "execution_during_pause"
                        && discrepancy.anchors == [PAUSE.id, RECEIPT.id],
                    "pause discrepancy lacks both verified anchors",
                )?;
            }
            Ok(json!({"case": case, "view": snap.view(), "state": state}))
        })
        .collect()
}

fn units(value: i64) -> Terms {
    Quantity {
        value,
        unit: "units".into(),
    }
    .into()
}

fn ingest(
    store: &Store,
    item: &Item,
    payload: Payload,
    prior: Option<&str>,
) -> Result<ImportResult> {
    let source = SourceInput {
        namespace: "synthetic.trap".into(),
        upstream_object_id: item.id.into(),
        upstream_version: Some("1".into()),
        media_type: "text/plain".into(),
        parent_revision_id: None,
        bytes: item.text.as_bytes().into(),
    };
    let revision = revision_id(
        &source_id(&source.namespace, &source.upstream_object_id)?,
        source.upstream_version.as_deref(),
        &sha256(&source.bytes),
    )?;
    let mut rows = vec![Row::Anchor(Anchor {
        anchor_id: item.id.into(),
        revision_id: revision,
        start_byte: 0,
        end_byte: source.bytes.len(),
        quote_sha256: sha256(&source.bytes),
    })];
    let facet = match &payload {
        Payload::Proposal { .. } => {
            rows.push(Row::Decision(Decision {
                decision_key: DECISION.into(),
                title: "Initial shipment".into(),
                topic_key: TOPIC.into(),
            }));
            Some(Facet::Proposal)
        }
        Payload::Decision {
            terms: DecisionAction::Approve { .. },
        } => Some(Facet::Approval),
        Payload::Execution { .. } => Some(Facet::Execution),
        _ => None,
    };
    let claim_id = facet.map(|facet| {
        let id = format!("{}-claim", item.id);
        rows.push(Row::Claim(Claim {
            claim_id: id.clone(),
            decision_key: DECISION.into(),
            generation: 1,
            facet,
            subject_key: "shipment-quantity".into(),
        }));
        id
    });
    rows.push(Row::Event(Event {
        event_id: item.id.into(),
        decision_key: DECISION.into(),
        generation: 1,
        claim_id,
        effective_utc_us: time(item.effective)?,
        payload,
        epistemic_level: EpistemicLevel::FormalEvidence,
        actor: None,
    }));
    rows.push(Row::Evidence(Evidence {
        event_id: item.id.into(),
        anchor_id: item.id.into(),
        role: EvidenceRole::Primary,
    }));
    if let Some(prior) = prior {
        rows.push(Row::Link(Link {
            event_id: item.id.into(),
            relation: Relation::Controls,
            target_id: prior.into(),
        }));
    }
    store.ingest(time(item.recorded)?, &source, item.id, rows)
}
