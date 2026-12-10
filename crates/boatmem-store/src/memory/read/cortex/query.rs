use super::*;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CortexQuery {
    pub scope: Option<String>,
    pub topic: Option<String>,
    pub level: Option<String>,
    #[serde(default, deserialize_with = "super::super::sessions::date_bound")]
    pub valid_from: Option<i64>,
    #[serde(default, deserialize_with = "super::super::sessions::date_bound")]
    pub valid_to: Option<i64>,
    pub limit: Option<usize>,
}
impl Store {
    pub fn cortex_tree(&self, path: &Path, d: i64, k: Known, q: &CortexQuery) -> Result<Value> {
        self.with_packet_snapshot(d, k, |r| r.tree_overview(path, q, None, None, false))
    }
}
impl SearchReader<'_> {
    pub(in crate::memory::read) fn tree_overview(
        &self,
        path: &Path,
        q: &CortexQuery,
        packet_scan_limit: Option<usize>,
        packet_query: Option<&str>,
        distributed: bool,
    ) -> Result<Value> {
        let limit = q.limit.unwrap_or(32);
        require(
            (1..=200).contains(&limit)
                && q.level.as_deref().is_none_or(|l| LEVELS.contains(&l))
                && !matches!((q.valid_from,q.valid_to),(Some(a),Some(b)) if a>b),
            "invalid cortex tree filter",
        )?;
        let view = self.watermark();
        let mut result = json!({"cortex_status":"unavailable","nodes":[],"compiled_through_seq":0});
        let mut after = 0;
        let mut allow_local_erasable = false;
        let mut visible_turns = VisibleTurns::default();
        let side_result = (|| -> Result<()> {
            let mut side = db_open(path, false)?;
            let tx = side.transaction().map_err(sql)?;
            if let Some(m) = meta(&tx)? {
                let prefix = m.store == view.store_id
                    && m.valid_rules()?
                    && m.seq <= self.head_seq()?
                    && self.root_at(m.seq)? == m.root;
                if prefix {
                    allow_local_erasable = !m.external && m.policy.allow_local_erasable;
                    after = m.seq.min(view.known_seq);
                    result["compiled_through_seq"] = json!(after);
                }
                // Choose the coarsest occupied calendar level that can fill the sample.
                let level = if distributed && prefix && m.barrier == self.disclosure_seq()? {
                    tx.query_row("SELECT level FROM cortex_nodes WHERE layer='L1_tree' AND basis_max_seq<=?1 AND (?2 IS NULL OR scope=?2) AND (?3 IS NULL OR target_key=?3) AND (?4 IS NULL OR valid_to_utc_us>=?4) AND (?5 IS NULL OR valid_from_utc_us<=?5) GROUP BY level ORDER BY min(count(DISTINCT bucket_key),?6) DESC, CASE level WHEN 'month' THEN 1 WHEN 'week' THEN 2 WHEN 'leaf_day' THEN 3 ELSE 4 END LIMIT 1",params![view.known_seq,q.scope,q.topic,q.valid_from,q.valid_to,limit],|row|row.get::<_,String>(0)).optional().map_err(sql)?
                } else {
                    q.level.clone()
                };
                // A segment spanning K cannot represent its earlier turns. Fall back to
                // canonical coverage if the selected level contains any such segment.
                let mixed = prefix && view.known_seq < m.seq && tx.query_row("SELECT EXISTS(SELECT 1 FROM cortex_nodes WHERE layer='L1_tree' AND basis_max_seq>?1 AND json_extract(payload_json,'$.leaf_seq_range[0]')<=?1 AND (?2 IS NULL OR scope=?2) AND (?3 IS NULL OR target_key=?3) AND (?4 IS NULL OR level=?4))",params![view.known_seq,q.scope,q.topic,level],|row|row.get::<_,bool>(0)).map_err(sql)?;
                if !prefix
                    || m.barrier != self.disclosure_seq()?
                    || tx
                        .query_row("SELECT EXISTS(SELECT 1 FROM cortex_pending)", [], |r| {
                            r.get::<_, bool>(0)
                        })
                        .map_err(sql)?
                {
                    result["cortex_status"] = json!("stale_forget_barrier");
                } else if mixed {
                    result["cortex_status"] = json!("historical_tail");
                } else {
                    result["cortex_status"] = json!("ready");
                    let mut nodes = Vec::new();
                    let select = "SELECT node_id,level,scope,target_key,bucket_key,basis_max_seq,node_hash,payload_json,valid_from_utc_us FROM cortex_nodes WHERE layer='L1_tree' AND basis_max_seq<=?1 AND (?2 IS NULL OR scope=?2) AND (?3 IS NULL OR target_key=?3) AND (?4 IS NULL OR level=?4) AND (?5 IS NULL OR valid_to_utc_us>=?5) AND (?6 IS NULL OR valid_from_utc_us<=?6)";
                    let sql_text = if distributed {
                        format!(
                            "{select} AND ?7 IS NOT NULL ORDER BY valid_from_utc_us,bucket_key,node_id"
                        )
                    } else if packet_query == Some("") {
                        format!("{select} AND ?7 IS NOT NULL LIMIT 0")
                    } else if packet_query.is_some() {
                        format!(
                            "WITH scored AS (SELECT n.*, (SELECT count(*) FROM json_each(?7) t WHERE instr(lower(target_key||' '||coalesce(json_extract(payload_json,'$.segment_title'),'')),t.value)>0 OR EXISTS(SELECT 1 FROM json_each(n.payload_json,'$.key_highlights') h WHERE instr(lower(h.value->>'text'),t.value)>0)) score FROM ({select}) n), ranked AS (SELECT *,row_number() OVER(PARTITION BY score ORDER BY valid_from_utc_us,node_id) pos,count(*) OVER(PARTITION BY score) n FROM scored WHERE score>0) SELECT * FROM ranked ORDER BY score DESC,CASE WHEN pos=1 THEN 0 WHEN pos=(n+1)/2 THEN 1 WHEN pos=n THEN 2 ELSE 3 END,pos"
                        )
                    } else {
                        format!(
                            "{select} AND ?7 IS NOT NULL ORDER BY bucket_key,level,scope,target_key,node_id"
                        )
                    };
                    let analyzed = boatmem_search::natural_query_terms(packet_query.unwrap_or(""));
                    let terms = json!(analyzed).to_string();
                    let mut stmt = tx.prepare(&sql_text).map_err(sql)?;
                    let mut rows = stmt
                        .query(params![
                            view.known_seq,
                            q.scope,
                            q.topic,
                            level,
                            q.valid_from,
                            q.valid_to,
                            terms
                        ])
                        .map_err(sql)?;

                    let count_periods = packet_query.is_some_and(|q| !q.is_empty()) || distributed;
                    let mut eligible_periods = BTreeSet::new();
                    while let Some(row) = rows.next().map_err(sql)? {
                        let id: String = row.get(0).map_err(sql)?;
                        require(
                            tree::node_hash(&tx, &id)? == row.get::<_, String>(6).map_err(sql)?,
                            "cortex content or lineage mismatch",
                        )?;
                        let payload: Value = strict_json(&row.get::<_, Vec<u8>>(7).map_err(sql)?)?;
                        let visible = visible_inputs(
                            self,
                            &tx,
                            &id,
                            Some(&payload),
                            &mut visible_turns,
                            allow_local_erasable,
                        )?;
                        if !visible {
                            result["cortex_status"] = json!("stale_forget_barrier");
                            break;
                        }
                        if count_periods {
                            let level: String = row.get(1).map_err(sql)?;
                            let period = if level == "episode_leaf" {
                                id.clone()
                            } else {
                                row.get::<_, String>(4).map_err(sql)?
                            };
                            let distinct = eligible_periods.insert(period);
                            if (distributed && !distinct) || (!distributed && nodes.len() == limit)
                            {
                                continue;
                            }
                        }
                        nodes.push(json!({"node_id":id,"level":row.get::<_,String>(1).map_err(sql)?,"scope":row.get::<_,String>(2).map_err(sql)?,"target_key":row.get::<_,String>(3).map_err(sql)?,"bucket_key":row.get::<_,String>(4).map_err(sql)?,"basis_max_seq":row.get::<_,u64>(5).map_err(sql)?,"node_hash":row.get::<_,String>(6).map_err(sql)?,"epistemic_level":"derived","payload":payload}));
                        if !count_periods && nodes.len() == limit {
                            break;
                        }
                    }
                    if count_periods && result["cortex_status"] == "ready" {
                        result["eligible_periods"] = json!(eligible_periods.len());
                    }
                    if distributed && result["cortex_status"] == "ready" {
                        let count = nodes.len();
                        if count > limit {
                            nodes = (0..limit)
                                .map(|i| nodes[i * (count - 1) / (limit - 1).max(1)].take())
                                .collect();
                        }
                    }
                    result["nodes"] = json!(nodes);
                }
            }
            Ok(())
        })();
        if side_result.is_err() {
            after = 0;
            allow_local_erasable = false;
            result = json!({"cortex_status":"unavailable","nodes":[],"compiled_through_seq":0});
        }
        if result["cortex_status"] != "ready" {
            after = 0;
            result["compiled_through_seq"] = json!(0);
            result["nodes"] = json!([]);
        }
        if packet_query.is_some_and(|q| !q.is_empty()) || distributed {
            let covered = result["nodes"].as_array().unwrap().len();
            let eligible = result["eligible_periods"]
                .as_u64()
                .unwrap_or(covered as u64);
            result["eligible_periods"] = json!(eligible);
            result["covered_periods"] = json!(covered);
            result["omitted_periods"] = json!(eligible - covered as u64);
        }
        let mut sessions = BTreeSet::new();
        let mut count = 0;
        let mut first = None;
        let mut last = None;
        // Apply the work cap before namespace, erasure and visibility filtering.
        let candidates = if packet_scan_limit.is_some() {
            "SELECT rowid FROM record_occurrences WHERE created_seq>?1 AND created_seq<=?2 ORDER BY created_seq DESC,rowid DESC LIMIT ?3"
        } else {
            "SELECT rowid FROM record_occurrences WHERE created_seq>?1 AND created_seq<=?2"
        };
        let tail_sql = format!(
            "SELECT o.occurrence_json,(?4 IS NULL OR s.namespace=?4) AND NOT EXISTS(SELECT 1 FROM erasable_payloads e WHERE e.sha256=r.blob_sha256 AND (NOT ?5 OR e.erased_seq IS NOT NULL)) FROM record_occurrences o JOIN source_revisions r USING(revision_id) JOIN sources s USING(source_id) WHERE o.rowid IN ({candidates}) ORDER BY o.created_seq,o.occurrence_id"
        );
        let mut tail = self.conn.prepare_cached(&tail_sql).map_err(sql)?;
        let mut rows = tail
            .query(params![
                after,
                view.known_seq,
                packet_scan_limit.map_or(-1, |n| n as i64 + 1),
                q.scope,
                allow_local_erasable
            ])
            .map_err(sql)?;
        let mut metadata_budget = packet_scan_limit.map(|cap| cap * 2048);
        let mut tail_ids = Vec::new();
        let mut scanned = 0;
        let mut truncated = false;
        while let Some(row) = rows.next().map_err(sql)? {
            if Some(scanned) == packet_scan_limit {
                truncated = true;
                break;
            }
            scanned += 1;
            if !row.get::<_, bool>(1).map_err(sql)? {
                continue;
            }
            let o: RecordOccurrence = strict_json(&row.get::<_, Vec<u8>>(0).map_err(sql)?)?;
            if q.valid_from
                .is_some_and(|t| o.observed_utc_us.is_none_or(|x| x < t))
                || q.valid_to
                    .is_some_and(|t| o.observed_utc_us.is_none_or(|x| x > t))
                || self.forgotten(Some(&o.revision_id), None, None)?.is_some()
            {
                continue;
            }
            if let Some(work) = &mut metadata_budget
                && !visible_turns.0.contains_key(&o.revision_id)
            {
                match self.charge_revision(&o.revision_id, work) {
                    Ok(()) => (),
                    Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => {
                        truncated = true;
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            if !visible_turns.contains(self, &o.revision_id, &o.occurrence_id)? {
                continue;
            }
            if let Some(topic) = &q.topic {
                let mut unlimited = usize::MAX;
                let found = if let Some(key) = o.topics.iter().min() {
                    key == topic
                } else {
                    match self.cortex_bindings_with_budget(
                        &o.occurrence_id,
                        allow_local_erasable,
                        metadata_budget.as_mut().unwrap_or(&mut unlimited),
                    ) {
                        Ok(bindings) => {
                            bindings
                                .iter()
                                .find_map(|b| b.value.entity_id.strip_prefix("topic:"))
                                .unwrap_or("")
                                == topic
                        }
                        Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => {
                            truncated = true;
                            break;
                        }
                        Err(e) => return Err(e),
                    }
                };
                if !found {
                    continue;
                }
            }
            if packet_query.is_some() {
                tail_ids.push(o.occurrence_id.clone());
            }
            sessions.insert(o.revision_id);
            count += 1;
            first.get_or_insert_with(|| o.occurrence_id.clone());
            last = Some(o.occurrence_id);
        }
        result["uncompiled_tail"] = json!({"truncated":truncated,"after_seq":after,"through_seq":view.known_seq,"session_count":sessions.len(),"occurrence_count":count,"first_occurrence_id":first,"last_occurrence_id":last});
        if packet_query.is_some() {
            result["tail_candidates"] = json!(tail_ids);
        }
        Ok(result)
    }
}

struct NodeInput {
    kind: String,
    id: String,
    seq: u64,
    revision: Option<String>,
}
fn load_inputs(db: &Connection, nodes: &[String]) -> Result<BTreeMap<String, Vec<NodeInput>>> {
    let mut stmt=db.prepare_cached("SELECT i.node_id,i.input_kind,i.input_id,i.input_seq,m.revision_id FROM cortex_read_inputs i LEFT JOIN cortex_members m ON i.input_kind='occurrence' AND m.occurrence_id=i.input_id WHERE i.node_id IN (SELECT value FROM json_each(?))").map_err(sql)?;
    let mut rows = stmt.query([json!(nodes).to_string()]).map_err(sql)?;
    let mut out = BTreeMap::<String, Vec<_>>::new();
    while let Some(row) = rows.next().map_err(sql)? {
        out.entry(row.get(0).map_err(sql)?)
            .or_default()
            .push(NodeInput {
                kind: row.get(1).map_err(sql)?,
                id: row.get(2).map_err(sql)?,
                seq: row.get(3).map_err(sql)?,
                revision: row.get(4).map_err(sql)?,
            });
    }
    Ok(out)
}
pub(super) fn visible_inputs(
    r: &SearchReader<'_>,
    db: &Connection,
    node: &str,
    tree_payload: Option<&Value>,
    cache: &mut VisibleTurns,
    allow_local_erasable: bool,
) -> Result<bool> {
    let inputs = load_inputs(db, &[node.to_owned()])?;
    validate_inputs(
        r,
        inputs.get(node).map(Vec::as_slice).unwrap_or_default(),
        tree_payload,
        cache,
        allow_local_erasable,
    )
}
fn validate_inputs(
    r: &SearchReader<'_>,
    inputs: &[NodeInput],
    tree_payload: Option<&Value>,
    cache: &mut VisibleTurns,
    allow_local_erasable: bool,
) -> Result<bool> {
    let mut by_revision = BTreeMap::<&str, Vec<&str>>::new();
    let mut turns = 0;
    for NodeInput {
        kind,
        id,
        seq,
        revision,
    } in inputs
    {
        if *seq > r.watermark().known_seq {
            return Ok(false);
        }
        let visible = match kind.as_str() {
            "occurrence" => {
                let Some(rev) = revision else {
                    return Ok(false);
                };
                by_revision.entry(rev).or_default().push(id);
                turns += 1;
                continue;
            }
            "source_revision" => {
                let available=r.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM source_revisions r WHERE revision_id=? AND created_seq=? AND NOT EXISTS(SELECT 1 FROM erasable_payloads e WHERE e.sha256=r.blob_sha256 AND (NOT ? OR e.erased_seq IS NOT NULL)))").map_err(sql)?.query_row(params![id,seq,allow_local_erasable],|row|row.get::<_,bool>(0)).map_err(sql)?;
                available && r.forgotten(Some(id), None, None)?.is_none()
            }
            "alias" => {
                let row: Option<Vec<u8>> = r
                    .conn
                    .query_row(
                        "SELECT payload FROM entity_aliases WHERE alias_id=? AND created_seq=?",
                        params![id, seq],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(sql)?;
                if let Some(bytes) = row {
                    let alias: EntityAlias = strict_json(&bytes)?;
                    r.bridge_aliases(&alias.entity_id, Some(&alias.scope))?
                        .iter()
                        .any(|a| a.value.alias_id == *id)
                } else {
                    false
                }
            }
            "binding" => {
                let occ:Option<String>=r.conn.query_row("SELECT occurrence_id FROM occurrence_entities WHERE binding_id=? AND created_seq=?",params![id,seq],|row|row.get(0)).optional().map_err(sql)?;
                if let Some(occ) = occ {
                    r.cortex_bindings(&occ, allow_local_erasable)?
                        .iter()
                        .any(|b| b.value.binding_id == *id)
                } else {
                    false
                }
            }
            "anchor" => r.packet_source_visible("anchor", id)?,
            "observation" | "memory_item" => {
                let (table, key) = if kind == "memory_item" {
                    ("memory_items", "item_id")
                } else {
                    ("observations", "observation_id")
                };
                let eligible:bool=r.conn.prepare_cached(&format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE {key}=?1 AND created_seq=?2 AND (?3 OR json_extract(payload_json,'$.body_blob_sha256') IS NULL))")).map_err(sql)?.query_row(params![id,seq,allow_local_erasable],|row|row.get(0)).map_err(sql)?;
                eligible && r.packet_inputs_visible(kind, id, &mut BTreeMap::new())?
            }
            "source" => r
                .conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM sources WHERE source_id=? AND created_seq=?)",
                )
                .map_err(sql)?
                .query_row(params![id, seq], |row| row.get(0))
                .map_err(sql)?,
            _ => false,
        };
        if !visible {
            return Ok(false);
        }
    }
    for (revision, ids) in by_revision {
        let visible = cache.revision(r, revision)?;
        if !ids.iter().all(|id| visible.contains(*id)) {
            return Ok(false);
        }
    }
    Ok(!inputs.is_empty()
        && tree_payload.is_none_or(|p| turns > 0 && Some(turns) == p["occurrence_count"].as_u64()))
}

impl SearchReader<'_> {
    // Stage only validated frontier edges in the canonical route query. A missing or stale
    // projection contributes no candidates and cannot change a canonical node's degree.
    pub(in crate::memory::read) fn edge_snapshot(
        &self,
        path: &Path,
    ) -> Result<Option<(Connection, bool)>> {
        let Ok(db) = db_open(path, false) else {
            return Ok(None);
        };
        db.execute_batch("BEGIN").map_err(sql)?;
        let Ok(Some(m)) = meta(&db) else {
            return Ok(None);
        };
        let view = self.watermark();
        if !m.valid_rules()?
            || m.store != view.store_id
            || m.seq > self.head_seq()?
            || self.root_at(m.seq)? != m.root
            || m.barrier != self.disclosure_seq()?
            || db
                .query_row("SELECT EXISTS(SELECT 1 FROM cortex_pending)", [], |r| {
                    r.get::<_, bool>(0)
                })
                .map_err(sql)?
        {
            return Ok(None);
        }
        // A later withdrawal may have removed a historically intervening member from
        // the sparse chain. New unrelated ledger rows do not invalidate an older edge.
        let withdrawn:bool=self.conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM events WHERE kind='retraction' AND tx_seq<=?1 AND (tx_seq>?2 OR effective_utc_us>?3) UNION ALL SELECT 1 FROM entity_retractions WHERE created_seq<=?1 AND (created_seq>?2 OR CAST(json_extract(payload,'$.effective_utc_us') AS INTEGER)>?3))").map_err(sql)?.query_row(params![m.seq,view.known_seq,view.valid_at_utc_us],|r|r.get(0)).map_err(sql)?;
        if withdrawn {
            return Ok(None);
        }
        Ok(Some((db, !m.external && m.policy.allow_local_erasable)))
    }
    pub(in crate::memory::read) fn frontier_edges(
        &self,
        db: &Connection,
        allow_local_erasable: bool,
        front: &str,
        scope: Option<&str>,
    ) -> Result<Vec<Value>> {
        let view = self.watermark();
        let mut stmt=db.prepare("WITH f AS (SELECT value->>1 AS id FROM json_each(?1) WHERE value->>0='occurrence') SELECT e.node_id,src_id,dst_id,relation,weight,node_hash,json_extract(payload_json,'$.entity'),n.scope FROM cortex_edges e JOIN cortex_nodes n USING(node_id) WHERE layer='L1_edge' AND basis_max_seq<=?3 AND (src_id IN f OR dst_id IN f) AND (?2 IS NULL OR n.scope=?2) ORDER BY node_id").map_err(sql)?;
        let mut rows = stmt
            .query(params![front, scope, view.known_seq])
            .map_err(sql)?;
        let mut cache = VisibleTurns::default();
        let mut out = Vec::new();
        let mut bridge_cache = BTreeMap::new();
        let mut work = boatmem_search::DEFAULT_SCAN_BUDGET;
        while let Some(row) = rows.next().map_err(sql)? {
            let id: String = row.get(0).map_err(sql)?;
            if tree::node_hash(db, &id)? != row.get::<_, String>(5).map_err(sql)? {
                return Err(error("INVALID_EDGE_COMMITMENT", "invalid edge commitment"));
            }
            if let Some(entity) = row.get::<_, Option<String>>(6).map_err(sql)? {
                let scope: String = row.get(7).map_err(sql)?;
                let allowed = match bridge_cache.entry((entity, scope)) {
                    std::collections::btree_map::Entry::Occupied(e) => *e.get(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        let (id, scope) = e.key();
                        let visible = self.eligible_entity(id, Some(scope), "")?
                            && self.bridge_members(id, Some(scope), &mut work)?.len() > 1;
                        *e.insert(visible)
                    }
                };
                if !allowed {
                    continue;
                }
            }
            out.push((
                id.clone(),
                json!([
                    row.get::<_, String>(1).map_err(sql)?,
                    row.get::<_, String>(2).map_err(sql)?,
                    row.get::<_, String>(3).map_err(sql)?,
                    id,
                    row.get::<_, f64>(4).map_err(sql)?
                ]),
            ));
        }
        let ids = out.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        let inputs = load_inputs(db, &ids)?;
        let mut edges = Vec::new();
        for (id, edge) in out {
            if validate_inputs(
                self,
                inputs.get(&id).map(Vec::as_slice).unwrap_or_default(),
                None,
                &mut cache,
                allow_local_erasable,
            )? {
                edges.push(edge);
            }
        }
        Ok(edges)
    }
}
