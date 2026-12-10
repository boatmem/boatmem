use super::*;
use crate::indexed::{self, OCCURRENCE, REVISION};
use rusqlite::OptionalExtension;
use std::collections::BTreeSet;

pub(super) const OBSERVATION: &str = "SELECT created_seq,payload_json FROM observations";
pub(super) const CASE_SKILL: &str = "SELECT created_seq,json_object('item_id',item_id,'record_kind',record_kind,'preconditions',json(CAST(preconditions_json AS TEXT)),'counterexamples',json(CAST(counterexamples_json AS TEXT)),'verification_receipt',json(CAST(verification_receipt_json AS TEXT)),'source_case_ids',json(CAST(source_case_ids_json AS TEXT)),'version',version) FROM case_skills";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct ObservationInputRef {
    pub input_kind: String,
    pub input_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObserveInput {
    pub observation: Observation,
    pub inputs: Vec<ObservationInputRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObserveReceipt {
    pub observation_id: String,
    pub tx_seq: u64,
    pub tx_root: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RejectObservationInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concept_deny: Option<String>,
    pub observation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint_sha256: Option<String>,
    pub reason: String,
    pub authority: String,
}

impl Store {
    pub fn record_observation(&self, wall: i64, input: ObserveInput) -> Result<ObserveReceipt> {
        self.record_observation_with_options(wall, input, true)
    }

    pub fn record_observation_with_options(
        &self,
        wall: i64,
        input: ObserveInput,
        erasable: bool,
    ) -> Result<ObserveReceipt> {
        self.write(|conn, mut ledger| {
            erasable::require_v5(&ledger.meta)?;
            let ObserveInput {
                mut observation,
                inputs,
            } = input;
            if observation.metadata.epistemic_level.is_none() {
                observation.metadata.epistemic_level = match observation.kind {
                    ObservationKind::Preference | ObservationKind::Pattern => {
                        Some(ObservationLevel::Inferred)
                    }
                    ObservationKind::LongTermInstruction => Some(ObservationLevel::Attributed),
                    _ => None,
                };
            }
            let id = observation.observation_id.clone();
            let inputs = inputs.into_iter().collect::<BTreeSet<_>>();
            let mut input_rows = Vec::with_capacity(inputs.len());
            for input in &inputs {
                let seq = seed_input(conn, &mut ledger, &input.input_kind, &input.input_id)?
                    .ok_or_else(|| error("NOT_FOUND", "observation evidence input"))?;
                input_rows.push(Row::DerivationInput(DerivationInput {
                    derived_kind: "observation".into(),
                    derived_id: id.clone(),
                    input_kind: input.input_kind.clone(),
                    input_id: input.input_id.clone(),
                    input_seq: seq,
                }));
            }
            let expected_signature = observation.signature(
                inputs
                    .iter()
                    .map(|input| (input.input_kind.as_str(), input.input_id.as_str())),
            )?;
            if observation.rejection_signature.is_empty() {
                observation.rejection_signature = expected_signature;
            }
            let mut rows = Vec::with_capacity(1 + input_rows.len());
            rows.push(Row::Observation(observation));
            rows.extend(input_rows);
            let (rows, payloads) = derived::prepare(conn, ledger.seq(), rows, erasable)?;
            let tx = payloads.commit(conn, ledger, wall, rows)?;
            Ok(ObserveReceipt {
                observation_id: id,
                tx_seq: tx.tx_seq,
                tx_root: tx.tx_root,
            })
        })
    }

    pub fn reject_observation(
        &self,
        wall: i64,
        input: RejectObservationInput,
    ) -> Result<Transaction> {
        self.write(|conn, ledger| {
            erasable::require_v5(&ledger.meta)?;
            if let Some(key) = input.concept_deny {
                require(
                    !normalized_concept(&key).is_empty()
                        && !input.observation_id.trim().is_empty()
                        && input.authority == "owner",
                    "concept denial requires a key and owner authority",
                )?;
                let key = concept_hash(&key);
                if let Some(row) = observation(conn, &input.observation_id)? {
                    require(
                        row.value.status != ObservationStatus::Invalidated
                            && row.value.matches_concept(&key),
                        "concept must identify the selected observation",
                    )?;
                }
                let rule = ForgetRule {
                    forget_id: uuid::Uuid::new_v4().to_string(),
                    mode: "observation_reject".into(),
                    target_kind: "concept_deny".into(),
                    target_key: key,
                    fingerprint_sha256: None,
                    reason: input.reason,
                    authority: input.authority,
                };
                return commit(
                    conn,
                    ledger,
                    wall,
                    vec![Row::ForgetRule(rule)],
                    &BTreeMap::new(),
                );
            }
            let fingerprint = match observation(conn, &input.observation_id)? {
                Some(row) => {
                    if row.value.status == ObservationStatus::Invalidated {
                        return Err(error("FORGOTTEN", &input.observation_id));
                    }
                    // Ledger validation compares the supplied fingerprint with this row on commit and replay.
                    input
                        .fingerprint_sha256
                        .unwrap_or(row.value.rejection_signature)
                }
                None => input
                    .fingerprint_sha256
                    .ok_or_else(|| error("NOT_FOUND", "observation"))?,
            };
            let rule = ForgetRule {
                forget_id: uuid::Uuid::new_v4().to_string(),
                mode: "observation_reject".into(),
                target_kind: "observation".into(),
                target_key: input.observation_id,
                fingerprint_sha256: Some(fingerprint),
                reason: input.reason,
                authority: input.authority,
            };
            commit(
                conn,
                ledger,
                wall,
                vec![Row::ForgetRule(rule)],
                &BTreeMap::new(),
            )
        })
    }
}

fn check_rejection(conn: &Connection, candidate: &Observation, signature: &str) -> Result<()> {
    for key in candidate
        .concept_keys()
        .flat_map(|s| [concept_hash(s), sha256(s.as_bytes())])
        .chain(candidate.metadata.concept_hashes.iter().cloned())
    {
        if let Some(id)=conn.prepare_cached("SELECT forget_id FROM forget_rules WHERE mode='observation_reject' AND target_kind='scope' AND target_key=? LIMIT 1").map_err(sql)?.query_row([key],|r|r.get::<_,String>(0)).optional().map_err(sql)? {return Err(error("REJECTED_OBSERVATION",id));}
    }
    let id: Option<String> = conn
        .prepare_cached(
            "SELECT forget_id FROM forget_rules WHERE mode='observation_reject' AND fingerprint_sha256=? LIMIT 1",
        )
        .map_err(sql)?
        .query_row([signature], |r| r.get(0))
        .optional()
        .map_err(sql)?;
    if let Some(id) = id {
        return Err(error("REJECTED_OBSERVATION", id));
    }
    // Also match legacy rejected observations whose stored signature predated canonical enforcement.
    let kind = enum_value(candidate.kind)?;
    let mut stmt = conn
        .prepare_cached(
            "SELECT o.observation_id,o.payload_json,f.forget_id FROM observations o
             JOIN forget_rules f ON f.mode='observation_reject' AND f.target_kind='observation' AND f.target_key=o.observation_id AND f.created_seq>=o.created_seq
             WHERE o.target_key=?1 AND json_extract(o.payload_json,'$.kind')=?2 AND o.scope=?3
             ORDER BY f.created_seq,f.forget_id",
        )
        .map_err(sql)?;
    let rows = stmt
        .query_map(params![candidate.target_key, kind, candidate.scope], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(sql)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql)?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut input_stmt = conn
        .prepare_cached(
            "SELECT input_kind,input_id FROM derivation_inputs WHERE derived_kind='observation' AND derived_id=?",
        )
        .map_err(sql)?;
    for (obs_id, raw, forget_id) in rows {
        let prior: Observation = strict_json(&raw)?;
        let prior_inputs = input_stmt
            .query_map([&obs_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        let canonical_prior =
            prior.signature(prior_inputs.iter().map(|(k, id)| (k.as_str(), id.as_str())))?;
        if canonical_prior == signature {
            return Err(error("REJECTED_OBSERVATION", forget_id));
        }
    }
    Ok(())
}

pub(crate) fn validate_live_observations(conn: &Connection, rows: &[Row]) -> Result<()> {
    let mut edges_by_obs = BTreeMap::<&str, Vec<&DerivationInput>>::new();
    for row in rows {
        if let Row::DerivationInput(edge) = row
            && edge.derived_kind == "observation"
        {
            edges_by_obs
                .entry(edge.derived_id.as_str())
                .or_default()
                .push(edge);
        }
    }
    for row in rows {
        let Row::Observation(obs) = row else {
            continue;
        };
        let edges = edges_by_obs
            .get(obs.observation_id.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let expected = obs.signature(
            edges
                .iter()
                .map(|edge| (edge.input_kind.as_str(), edge.input_id.as_str())),
        )?;
        require(
            obs.rejection_signature == expected,
            "observation rejection signature does not match canonical inputs",
        )?;
        check_rejection(conn, obs, &expected)?;
    }
    Ok(())
}

fn observation(conn: &Connection, id: &str) -> Result<Option<Stamped<Observation>>> {
    indexed::one(
        conn,
        "SELECT created_seq,json_set(CAST(payload_json AS TEXT),'$.status',status) FROM observations",
        "WHERE observation_id=?",
        [id],
    )
}

fn seed_input(conn: &Connection, ledger: &mut Ledger, kind: &str, id: &str) -> Result<Option<u64>> {
    match kind {
        "source_revision" => {
            if let Some(row) =
                indexed::one::<Revision>(conn, REVISION, "WHERE revision_id=?", [id])?
            {
                write::reject_evidence(conn, id, None, Some(&row.value.blob_sha256))?;
                ledger.revisions.insert(id.into(), row);
            }
            Ok(ledger.revisions.get(id).map(|row| row.seq))
        }
        "anchor" => {
            write::seed_anchor(conn, ledger, id)?;
            let row = ledger.anchors.get(id);
            if let Some(row) = row {
                write::reject_evidence(
                    conn,
                    &row.value.revision_id,
                    None,
                    Some(&row.value.quote_sha256),
                )?;
            }
            Ok(row.map(|row| row.seq))
        }
        "occurrence" => {
            if let Some(row) =
                indexed::one::<RecordOccurrence>(conn, OCCURRENCE, "WHERE occurrence_id=?", [id])?
            {
                write::reject_evidence(
                    conn,
                    &row.value.revision_id,
                    Some(id),
                    Some(&row.value.quote_sha256),
                )?;
                ledger.record_occurrences.insert(id.into(), row);
            }
            Ok(ledger.record_occurrences.get(id).map(|row| row.seq))
        }
        "memory_item" => {
            write::seed_item(conn, ledger, id)?;
            Ok(ledger.memory_items.get(id).map(|row| row.seq))
        }
        _ => Err(error(
            "INVALID_RECORD",
            "unsupported observation input kind",
        )),
    }
}

fn seed_case_skill(conn: &Connection, ledger: &mut Ledger, id: &str) -> Result<()> {
    if let Some(row) = indexed::one(conn, CASE_SKILL, "WHERE item_id=?", [id])? {
        ledger.case_skills.insert(id.into(), row);
    }
    Ok(())
}

pub(crate) fn seed_dependencies(
    conn: &Connection,
    ledger: &mut Ledger,
    row: &Row,
    new_observations: &BTreeSet<&str>,
) -> Result<()> {
    match row {
        Row::Observation(value) => {
            require(
                indexed::one::<Observation>(
                    conn,
                    OBSERVATION,
                    "WHERE observation_id=?",
                    [&value.observation_id],
                )?
                .is_none(),
                "duplicate observation ID",
            )?;
            require(!conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM derivation_inputs WHERE derived_kind='observation' AND derived_id=?)")
                .map_err(sql)?.query_row([&value.observation_id], |r| r.get(0)).map_err(sql)?,
                "observation ID already has legacy lineage")?;
        }
        Row::DerivationInput(edge) if edge.derived_kind == "observation" => {
            if new_observations.contains(edge.derived_id.as_str()) {
                seed_input(conn, ledger, &edge.input_kind, &edge.input_id)?;
            } else {
                require(
                    indexed::one::<Observation>(
                        conn,
                        OBSERVATION,
                        "WHERE observation_id=?",
                        [&edge.derived_id],
                    )?
                    .is_none(),
                    "observation lineage is immutable",
                )?;
            }
        }
        Row::ForgetRule(rule) if rule.target_kind == "observation" => {
            if let Some(row) = observation(conn, &rule.target_key)? {
                ledger.observations.insert(rule.target_key.clone(), row);
            }
        }
        Row::CaseSkill(value) => {
            write::seed_item(conn, ledger, &value.item_id)?;
            seed_case_skill(conn, ledger, &value.item_id)?;
            for id in &value.source_case_ids {
                write::seed_item(conn, ledger, id)?;
            }
        }
        Row::MemoryEdge(edge) if edge.edge_kind == MemoryEdgeKind::EvolvesReplaces => {
            seed_case_skill(conn, ledger, &edge.from_id)?;
            seed_case_skill(conn, ledger, &edge.to_id)?;
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn materialize(conn: &Connection, seq: u64, row: &Row) -> Result<()> {
    match row {
        Row::Observation(v) => {
            conn.prepare_cached("INSERT INTO observations VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)")
                .map_err(sql)?
                .execute(params![
                    v.observation_id,
                    v.target_key,
                    // The v5 indexed family is fixed. payload_json preserves the exact subtype.
                    match v.kind {
                        ObservationKind::LongTermInstruction | ObservationKind::Preference =>
                            "pattern".into(),
                        kind => enum_value(kind)?,
                    },
                    v.summary,
                    canonical(&v.counterexamples)?,
                    v.independent_event_count,
                    v.span_from_utc_us,
                    v.span_to_utc_us,
                    v.scope,
                    v.model_version,
                    v.ruleset_version,
                    enum_value(v.status)?,
                    v.rejection_signature,
                    canonical(v)?,
                    seq
                ])
                .map_err(sql)?;
        }
        Row::CaseSkill(v) => {
            conn.prepare_cached("INSERT INTO case_skills VALUES(?,?,?,?,?,?,?,?)")
                .map_err(sql)?
                .execute(params![
                    v.item_id,
                    enum_value(v.record_kind)?,
                    canonical(&v.preconditions)?,
                    canonical(&v.counterexamples)?,
                    canonical(&v.verification_receipt)?,
                    canonical(&v.source_case_ids)?,
                    v.version,
                    seq
                ])
                .map_err(sql)?;
            if v.record_kind == CaseSkillKind::Skill {
                for source in &v.source_case_ids {
                    write::add_input(conn, seq, &v.item_id, "memory_item", source)?;
                }
            }
        }
        _ => unreachable!("non-reflection row"),
    }
    Ok(())
}

// Concept denial is rare. Replay uses the same canonical equality test as the live writer,
// including for encrypted observations whose source keys have since been destroyed.
pub(crate) fn denied_observations(conn: &Connection, token: &str) -> Result<Vec<String>> {
    let mut stmt=conn.prepare("SELECT payload_json FROM observations WHERE status<>'invalidated' ORDER BY observation_id").map_err(sql)?;
    let mut rows = stmt.query([]).map_err(sql)?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().map_err(sql)? {
        let o: Observation = strict_json(&row.get::<_, Vec<u8>>(0).map_err(sql)?)?;
        if o.matches_concept(token) {
            ids.push(o.observation_id);
        }
    }
    Ok(ids)
}
