use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Debug, Default, Serialize)]
pub struct AmbientPrefix {
    pub standing_instructions: Vec<Value>,
    pub soft_preferences: Vec<Value>,
}
impl AmbientPrefix {
    fn push(&mut self, instruction: bool, item: Value, cap: usize) -> Result<()> {
        let group = if instruction {
            &mut self.standing_instructions
        } else {
            &mut self.soft_preferences
        };
        group.push(item);
        if super::packet::wire_size(self)? > cap {
            if instruction {
                self.standing_instructions.pop();
            } else {
                self.soft_preferences.pop();
            }
        }
        Ok(())
    }
}
fn instruction_author(o: &RecordOccurrence) -> bool {
    let speaker = o.speaker.as_deref().unwrap_or("").trim();
    (speaker.eq_ignore_ascii_case("user") || speaker.eq_ignore_ascii_case("owner"))
        && !o
            .source_kind
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .any(|part| {
                matches!(
                    part,
                    "web" | "website" | "webpage" | "email" | "mail" | "hearsay"
                )
            })
        && !o
            .stance
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("hearsay"))
}

fn grounded_clause(text: &str, offset: usize, quote: &str) -> bool {
    let sentence = ['\n', '.', '!', '?', '。', '！', '？', ';', '；'];
    let before = &text[..offset];
    let prefix = before.rsplit(sentence).next().unwrap_or("").trim();
    let suffix = text[offset + quote.len()..].trim_start_matches([' ', '\t']);
    if !prefix.is_empty() && !prefix.ends_with([',', '，']) {
        return false;
    }
    if !suffix.is_empty()
        && !quote.ends_with(sentence)
        && !suffix.starts_with(sentence)
        && !suffix.starts_with([',', '，'])
    {
        return false;
    }
    let prefix = prefix.to_lowercase();
    let quote = quote.to_lowercase();
    let mut previous = "";
    for word in prefix
        .split(|c: char| !c.is_alphabetic() && c != '\'')
        .filter(|word| !word.is_empty())
    {
        let negation = match word {
            "not" if previous == "do" => "do not",
            "never" | "don't" | "not" | "stop" | "avoid" => word,
            _ => {
                previous = word;
                continue;
            }
        };
        if !quote
            .strip_prefix(negation)
            .is_some_and(|rest| !rest.starts_with(char::is_alphabetic))
        {
            return false;
        }
        previous = word;
    }
    !["不要", "别", "严禁", "切勿", "禁止", "并非", "不是"]
        .iter()
        .any(|word| prefix.contains(word) && !quote.starts_with(word))
}

impl SearchReader<'_> {
    fn instruction_locator(
        &self,
        inputs: &[DerivationInput],
        summary: &str,
    ) -> Result<Option<Value>> {
        let summary = summary.trim();
        if summary.is_empty() {
            return Ok(None);
        }
        for input in inputs {
            let (rev, start, end, digest) = match input.input_kind.as_str() {
                "occurrence" => {
                    let Some(row) = indexed::one::<RecordOccurrence>(
                        self.conn,
                        indexed::OCCURRENCE,
                        "WHERE occurrence_id=?",
                        [&input.input_id],
                    )?
                    else {
                        continue;
                    };
                    let o = row.value;
                    if !instruction_author(&o) {
                        continue;
                    }
                    (o.revision_id, o.start_byte, o.end_byte, o.quote_sha256)
                }
                "anchor" => {
                    let Some(row) = indexed::one::<Anchor>(
                        self.conn,
                        indexed::ANCHOR,
                        "WHERE anchor_id=?",
                        [&input.input_id],
                    )?
                    else {
                        continue;
                    };
                    let a = row.value;
                    (a.revision_id, a.start_byte, a.end_byte, a.quote_sha256)
                }
                _ => continue,
            };
            if end - start > boatmem_search::DEFAULT_SCAN_BUDGET {
                continue;
            }
            let bytes = self.blob_for_revision(&rev)?;
            let text = revision_span(&bytes, start, end)?;
            require(
                sha256(text.as_bytes()) == digest,
                "invalid instruction source digest",
            )?;
            if input.input_kind == "anchor" && text.trim() != summary {
                continue;
            }
            // Authenticate speaker and clause boundaries against the enclosing turn as well.
            // A clipped anchor alone can omit a leading negation or an attribution.
            let overlaps = indexed::rows::<RecordOccurrence>(
                self.conn,
                indexed::OCCURRENCE,
                "WHERE revision_id=? AND created_seq<=? AND CAST(json_extract(occurrence_json,'$.start_byte') AS INTEGER)<? AND CAST(json_extract(occurrence_json,'$.end_byte') AS INTEGER)>?",
                params![rev, self.watermark().known_seq, end, start],
            )?;
            for (offset, _) in text.match_indices(summary) {
                let from = start + offset;
                let to = from + summary.len();
                let mut grounded = false;
                for o in overlaps
                    .iter()
                    .map(|r| &r.value)
                    .filter(|o| o.start_byte < to && from < o.end_byte)
                {
                    if !instruction_author(o) {
                        grounded = false;
                        break;
                    }
                    if o.start_byte <= from && to <= o.end_byte {
                        let enclosing_text = revision_span(&bytes, o.start_byte, o.end_byte)?;
                        grounded = grounded_clause(enclosing_text, from - o.start_byte, summary);
                        if !grounded {
                            break;
                        }
                    }
                }
                if grounded {
                    return Ok(Some(
                        json!({"kind":input.input_kind,"id":input.input_id,"revision_id":rev,"start_byte":start+offset,"end_byte":start+offset+summary.len(),"quote_sha256":sha256(summary.as_bytes())}),
                    ));
                }
            }
        }
        Ok(None)
    }
    pub(super) fn ambient_prefix(
        &self,
        scope: Option<&str>,
        cap: usize,
    ) -> Result<Option<AmbientPrefix>> {
        let view = self.watermark();
        let filter = ContextQuery {
            scope: scope.map(str::to_owned),
            limit: usize::MAX,
            ..Default::default()
        };
        let (cards, _) = conflicts(
            self.conn,
            view,
            self.head_seq()?,
            &filter,
            true,
            filter.limit.into(),
        )?;
        let mut cache = BTreeMap::new();
        let mut conflicts = BTreeSet::new();
        for card in &cards {
            let ids: Vec<_> = match card {
                ConflictCard::EvolvesChallenges { from_id, to_id, .. } => vec![from_id, to_id],
                ConflictCard::ContestedCommitment { item_id, .. } => vec![item_id],
                ConflictCard::ContestedDecision {
                    decision_key,
                    topic_key,
                    ..
                } => {
                    conflicts.extend([decision_key.clone(), topic_key.clone()]);
                    vec![]
                }
            };
            let mut visible = true;
            for id in &ids {
                visible &= self.packet_inputs_visible("memory_item", id, &mut cache)?;
            }
            if !visible {
                continue;
            }
            for id in ids {
                conflicts.insert(id.clone());
                conflicts.insert(
                    self.conn
                        .query_row(
                            "SELECT subject_key FROM memory_items WHERE item_id=?",
                            [id],
                            |row| row.get::<_, String>(0),
                        )
                        .map_err(sql)?,
                );
            }
        }
        let mut out = AmbientPrefix::default();
        let mut formal_keys = BTreeSet::new();
        let mut formal = AmbientPrefix::default();
        let mut inferred = AmbientPrefix::default();
        let query = format!(
            "SELECT item_id,subject_key,payload_json FROM ({PROJECT_MEMORY}) WHERE effective_status='active' AND kind='preference' AND (:scope IS NULL OR scope=:scope) AND json_extract(payload_json,'$.epistemic_level') IN ('attributed','formal_evidence') ORDER BY created_seq DESC,item_id"
        );
        let mut stmt = self.conn.prepare_cached(&query).map_err(sql)?;
        let mut rows = stmt
            .query(named_params! {":k":view.known_seq,":d":view.valid_at_utc_us,":scope":scope})
            .map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            let id: String = row.get(0).map_err(sql)?;
            let key: String = row.get(1).map_err(sql)?;
            let denied:bool=self.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM forget_rules WHERE mode='observation_reject' AND target_kind='scope' AND created_seq<=?3 AND target_key IN (?1,?2))").map_err(sql)?.query_row(params![sha256(key.as_bytes()),concept_hash(&key),view.known_seq],|r|r.get(0)).map_err(sql)?;
            if denied
                || conflicts.contains(&key)
                || !self.packet_inputs_visible("memory_item", &id, &mut cache)?
            {
                continue;
            }
            formal_keys.insert(key.clone());
            let item = read_item(
                self.conn,
                view.known_seq,
                &row.get::<_, Vec<u8>>(2).map_err(sql)?,
            )?;
            formal.push(false,json!({"item_id":id,"subject_key":key,"scope":item.scope,"counterexamples":[],"text":item.body_text.unwrap_or(item.title),"epistemic_level":item.epistemic_level}),cap)?;
        }

        let query = format!(
            "SELECT o.observation_id FROM observations o WHERE {} AND {} AND json_extract(o.payload_json,'$.kind') IN ('long_term_instruction','preference','pattern') AND (:scope IS NULL OR scope=:scope) AND (json_extract(payload_json,'$.expires_utc_us') IS NULL OR CAST(json_extract(payload_json,'$.expires_utc_us') AS INTEGER)>:d) ORDER BY json_extract(payload_json,'$.kind')='long_term_instruction' DESC,o.created_seq DESC,o.observation_id LIMIT 100",
            reflection::OBSERVATION_VISIBLE,
            reflection::OBSERVATION_ACTIVE
        );
        let mut stmt = self.conn.prepare_cached(&query).map_err(sql)?;
        let mut ids = stmt
            .query(named_params! {":k":view.known_seq,":d":view.valid_at_utc_us,":scope":scope})
            .map_err(sql)?;
        while let Some(row) = ids.next().map_err(sql)? {
            let id: String = row.get(0).map_err(sql)?;
            if !self.packet_inputs_visible("observation", &id, &mut cache)? {
                continue;
            }
            let card = reflection::observation_at(self.conn, view, &id)?;
            let o = card.observation;
            if o.summary.len() > cap || card.derivation_inputs.is_empty() {
                continue;
            }
            if o.kind == ObservationKind::LongTermInstruction {
                if let Some(locator) =
                    self.instruction_locator(&card.derivation_inputs, &o.summary)?
                {
                    out.push(true,json!({"observation_id":id,"target_key":o.target_key,"scope":o.scope,"text":o.summary.trim(),"epistemic_level":"attributed","source_locator":locator,"counterexamples":o.counterexamples}),cap)?;
                }
            } else if !conflicts.contains(&o.target_key) && !formal_keys.contains(&o.target_key) {
                inferred.push(false,json!({"observation_id":id,"target_key":o.target_key,"scope":o.scope,"text":o.summary,"epistemic_level":"inferred","trigger_context":o.metadata.trigger_context,"counterexamples":o.counterexamples}),cap)?;
            }
        }
        for item in formal
            .soft_preferences
            .into_iter()
            .chain(inferred.soft_preferences)
        {
            out.push(false, item, cap)?;
        }
        Ok(
            (!out.standing_instructions.is_empty() || !out.soft_preferences.is_empty())
                .then_some(out),
        )
    }
}
