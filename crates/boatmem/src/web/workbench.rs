use super::{overlay::Overlays, *};
use boatmem_store::{
    CommitmentCard, CommitmentFilter, ContextMemoryCard, ContextQuery, MemoirFilter, MemoryFilter,
    ObservationFilter, SkillFilter, WorkbenchTopic,
};
use chrono::{DateTime, Utc};
use std::collections::BTreeSet;

#[path = "workbench/health.rs"]
mod health;
#[path = "workbench/people.rs"]
mod people;

pub(super) struct Workbench<'a> {
    pub store: &'a Store,
    pub search: &'a SearchService,
    overlays: Overlays<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryRequest {
    item_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObservationRequest {
    observation_id: String,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RiverRequest {
    date: Option<String>,
    topic_key: Option<String>,
    limit: Option<usize>,
    offset: usize,
    include_system: bool,
    date_offset_minutes: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WikiRequest {
    #[serde(default)]
    include_retired: bool,
    topic_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlacesRequest {
    place_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchRequest {
    query: String,
    limit: Option<usize>,
}

fn date(us: i64, offset: i32) -> Option<String> {
    DateTime::<Utc>::from_timestamp_micros(us.checked_add(i64::from(offset) * 60_000_000)?)
        .map(|time| time.format("%Y-%m-%d").to_string())
}

fn display_limit(limit: Option<usize>, default: usize) -> Result<usize> {
    let limit = limit.unwrap_or(default);
    require((1..=100).contains(&limit), "limit must be 1 through 100")?;
    Ok(limit)
}

fn normalized(text: &str) -> String {
    text.trim().to_lowercase()
}

fn system_memory(card: &ContextMemoryCard) -> bool {
    [&card.scope, &card.subject_key].into_iter().any(|field| {
        field.split([':', '/', '.', '-', '_']).any(|tag| {
            matches!(
                normalized(tag).as_str(),
                "system" | "technical" | "audit" | "系统" | "技术" | "审计"
            )
        })
    })
}

#[derive(Default)]
struct RiverDay<'a> {
    journal: Option<&'a super::overlay::Day>,
    memories: Vec<ContextMemoryCard>,
    system_memories: Vec<ContextMemoryCard>,
}

type Topics = BTreeMap<String, WorkbenchTopic>;

fn catalog_titles(entries: &[Value]) -> BTreeMap<&str, &str> {
    entries
        .iter()
        .filter_map(|t| Some((t["topic_key"].as_str()?, t["title"].as_str()?)))
        .collect()
}

pub(super) fn api(
    store: &Store,
    search: &SearchService,
    files: &super::overlay::OverlayFiles,
    route: &str,
    body: &[u8],
) -> Result<Value> {
    let mut args: serde_json::Map<String, Value> = strict_json(body)?;
    let explicit_date = args.contains_key("valid_at") || args.contains_key("valid_at_utc_us");
    let (d, k) = boatmem_mcp::take_read_watermark(&mut args)?;
    let body = canonical(&Value::Object(args))?;
    store.with_search_snapshot(d, k, |reader| {
        let view = reader.watermark();
        let historical = explicit_date || view.known_seq < reader.head_seq()?;
        let overlays = Overlays {
            files,
            reader,
            historical,
            barrier: reader.disclosure_seq()?,
            hard_forget_barrier: reader.hard_forget_seq()?,
            timestamps: Default::default(),
        };
        let workbench = Workbench {
            store,
            search,
            overlays,
        };
        let mut result = workbench.read(route, &body, view)?;
        let dates = workbench.overlays.timestamps.borrow();
        result["overlay_status"] = json!(if historical {
            "omitted_historical_snapshot"
        } else if dates.is_empty() {
            "absent"
        } else if workbench.overlays.barrier > 0 {
            "filtered_forget_rules"
        } else {
            "live_unversioned"
        });
        let first = dates.values().next();
        result["overlay_generated_at"] = if dates.values().all(|date| Some(date) == first) {
            json!(first)
        } else {
            json!(*dates)
        };
        Ok(result)
    })
}

impl Workbench<'_> {
    fn read(&self, route: &str, body: &[u8], view: &View) -> Result<Value> {
        let store = self.store;
        let d = view.valid_at_utc_us;
        let k = Known::Seq(view.known_seq);
        match route {
            "/api/workbench/packet" => Ok(json!(self.search.compile_evidence_packet(
                store,
                d,
                k,
                strict_json(body)?
            )?)),
            "/api/workbench/overview" => {
                require(body == b"{}", "overview takes only watermark selectors")?;
                let result = store.workbench_overview(d, k)?;
                let cards = self.commitments(&result.view, &result.urgent_commitments)?;
                let mut result = json!(result);
                result["urgent_commitments"] = json!(cards);
                result["read_only"] = json!(store.is_read_only());
                Ok(result)
            }
            "/api/workbench/context" => {
                let filter: ContextQuery = strict_json(body)?;
                let result = store.get_context(d, k, &filter)?;
                let cards = self.commitments(&result.view, &result.commitments)?;
                let mut result = json!(result);
                result["commitments"] = json!(cards);
                Ok(result)
            }
            "/api/workbench/memories" => {
                Ok(json!(store.list_memories(d, k, &strict_json(body)?)?))
            }
            "/api/workbench/memory" => {
                let args: MemoryRequest = strict_json(body)?;
                Ok(json!(store.get_memory(d, k, &args.item_id)?))
            }
            "/api/workbench/commitments" => {
                let filter: CommitmentFilter = strict_json(body)?;
                let result = store.list_commitments(d, k, &filter)?;
                let cards = self.commitments(&result.view, &result.commitments)?;
                let mut result = json!(result);
                result["commitments"] = json!(cards);
                Ok(result)
            }
            "/api/workbench/observations" => {
                let filter: ObservationFilter = strict_json(body)?;
                Ok(json!(store.list_observations(d, k, &filter)?))
            }
            "/api/workbench/observation" => {
                let args: ObservationRequest = strict_json(body)?;
                Ok(json!(store.get_observation(d, k, &args.observation_id)?))
            }
            "/api/workbench/skills" => {
                let filter: SkillFilter = strict_json(body)?;
                Ok(json!(store.list_skills(d, k, &filter)?))
            }
            "/api/workbench/memoir" => {
                let filter: MemoirFilter = strict_json(body)?;
                Ok(json!(store.memoir_timeline(d, k, &filter)?))
            }
            _ => {
                let result = match route {
                    "/api/workbench/health_trends" => {
                        health::trends(&self.overlays.journal().days, strict_json(body)?)
                    }
                    "/api/workbench/river" => self.river(view, strict_json(body)?),
                    "/api/workbench/people_stories" => {
                        let args = strict_json(body)?;
                        let (_, catalog) = self.topic_catalog(view, false)?;
                        self.people(view, args, &catalog_titles(&catalog))
                    }
                    "/api/workbench/wiki" => self.wiki(view, strict_json(body)?),
                    "/api/workbench/places" => self.places(view, strict_json(body)?),
                    "/api/workbench/unified_search" => {
                        self.unified_search(view, strict_json(body)?)
                    }
                    _ => Err(error("NOT_FOUND", "workbench route")),
                }?;
                Ok(boatmem_mcp::with_view(view, result))
            }
        }
    }

    fn commitments(&self, view: &View, cards: &[CommitmentCard]) -> Result<Vec<Value>> {
        if cards.is_empty() {
            return Ok(Vec::new());
        }
        let overlay = self.overlays.people();
        let owners: BTreeSet<_> = overlay
            .owner_names
            .iter()
            .flatten()
            .map(|s| normalized(s))
            .collect();
        let canonical = people::profile_names(&overlay);
        let topics = self.overlays.topics();
        let titles: BTreeMap<_, _> = topics
            .topics
            .iter()
            .map(|t| (&t.topic_key, &t.title))
            .collect();
        self.store
            .with_search_snapshot(view.valid_at_utc_us, Known::Seq(view.known_seq), |r| {
                let ids = cards
                    .iter()
                    .flat_map(|card| {
                        [
                            &card.commitment.promisor_entity_id,
                            &card.commitment.promisee_entity_id,
                        ]
                    })
                    .map(String::as_str)
                    .collect();
                let ledger = r.scoped(ReadScope::EntityNames(&ids))?;
                let evidence = EvidenceView::new(&ledger, view.valid_at_utc_us, view.known_seq);
                let name = |id: &str| {
                    let aliases = evidence.aliases(id);
                    let names = std::iter::once(id)
                        .chain(aliases.iter().map(|alias| alias.alias_text.as_str()));
                    let profile = overlay.profiles.iter().flatten().find(|p| {
                        !p.hidden
                            && (p.entity_id.as_deref() == Some(id)
                                || p.canonical_entity_id.as_deref() == Some(id))
                    });
                    let is_owner = profile
                        .is_some_and(|p| owners.contains(&normalized(&p.canonical_name)))
                        || names.clone().any(|s| {
                            owners.contains(&normalized(s))
                                || canonical
                                    .get(&normalized(s))
                                    .is_some_and(|s| owners.contains(&normalized(s)))
                        });
                    let preferred = aliases.first().map_or(id, |alias| &alias.alias_text);
                    let resolved = profile
                        .map(|p| p.canonical_name.clone())
                        .or_else(|| {
                            names
                                .filter_map(|s| canonical.get(&normalized(s)))
                                .next()
                                .cloned()
                        })
                        .or_else(|| aliases.first().map(|_| preferred.to_owned()))
                        .unwrap_or_else(|| short_id(id));
                    (resolved, is_owner)
                };
                Ok(cards
                    .iter()
                    .map(|card| {
                        let (promisor, from_owner) = name(&card.commitment.promisor_entity_id);
                        let (promisee, to_owner) = name(&card.commitment.promisee_entity_id);
                        let mut value = json!(card);
                        value["promisor_name"] = json!(promisor);
                        value["promisee_name"] = json!(promisee);
                        value["topic_title"] = json!(
                            titles
                                .get(&card.commitment.matter_key)
                                .copied()
                                .unwrap_or(&card.commitment.matter_key)
                        );
                        if self.overlays.barrier == 0 && !owners.is_empty() {
                            value["direction"] = json!(match (from_owner, to_owner) {
                                (true, false) => "outgoing",
                                (false, true) => "incoming",
                                _ => "other",
                            });
                        }
                        value
                    })
                    .collect())
            })
    }

    fn river(&self, view: &View, args: RiverRequest) -> Result<Value> {
        let limit = display_limit(args.limit, 24)?;
        let offset = args.date_offset_minutes;
        require((-840..=840).contains(&offset), "invalid date offset")?;
        let d = view.valid_at_utc_us;
        let known = Known::Seq(view.known_seq);
        let topic = args.topic_key.as_deref();
        let today = date(d, offset).unwrap_or_default();
        let journal = self.overlays.journal();
        let mut days: BTreeMap<String, RiverDay<'_>> = BTreeMap::new();
        for day in &journal.days {
            if day.date <= today && topic.is_none() {
                days.entry(day.date.clone()).or_default().journal = Some(day);
            }
        }
        for memory in self.store.workbench_memories(d, known, topic, None, None)? {
            if memory
                .occurred_from_utc_us
                .is_some_and(|occurred| occurred > d)
            {
                continue;
            }
            let key = memory
                .occurred_from_utc_us
                .and_then(|us| date(us, offset))
                .unwrap_or_default();
            let day = days.entry(key).or_default();
            if system_memory(&memory) && !args.include_system {
                day.system_memories.push(memory);
            } else {
                day.memories.push(memory);
            }
        }
        if let Some(topic) = topic {
            for day in &journal.days {
                let matches = day
                    .segments
                    .iter()
                    .flatten()
                    .any(|s| s.topic_key.as_deref() == Some(topic));
                if day.date <= today && (matches || days.contains_key(&day.date)) {
                    days.entry(day.date.clone()).or_default().journal = Some(day);
                }
            }
        }
        if let Some(selected) = args.date {
            days.retain(|date, _| *date == selected);
        }
        let mut years: BTreeMap<String, (String, usize)> = BTreeMap::new();
        for day in days.keys().rev().filter(|key| !key.is_empty()) {
            if let Some(year) = day.split('-').next() {
                years
                    .entry(year.to_owned())
                    .or_insert_with(|| (day.clone(), 0))
                    .1 += 1;
            }
        }
        let values: Vec<_> = days.iter().rev().skip(args.offset).take(limit).map(|(date, day)| {
            let milestones: Vec<_> = years.iter().filter(|(_, (anchor, _))| anchor == date)
                .map(|(year, (_, count))| json!({"year":year,"day_count":count})).collect();
            json!({"date": if date.is_empty() { None } else { Some(date) }, "journal":day.journal,
                "memories":day.memories,"system_memories":day.system_memories,"milestones":milestones})
        }).collect();
        let next = args.offset.saturating_add(values.len());
        let agenda = self.overlays.upcoming();
        let mut upcoming: Vec<_> = agenda
            .items
            .iter()
            .filter(|item| {
                item.date >= today && topic.is_none_or(|key| item.topic_key.as_deref() == Some(key))
            })
            .map(|item| json!(item))
            .collect();
        let commitments = self.store.workbench_open_commitments(d, known, topic)?;
        for mut card in self.commitments(view, &commitments)? {
            let due = card["due_utc_us"]
                .as_i64()
                .or_else(|| card["due_utc_us"].as_str()?.parse().ok())
                .and_then(|us| date(us, offset));
            card["id"] = card["item_id"].clone();
            card["date"] = json!(due);
            card["kind"] = json!("commitment");
            card["topic_key"] = card["matter_key"].clone();
            upcoming.push(card);
        }
        upcoming.sort_by(|a, b| {
            let key = |v: &Value| {
                (
                    v["date"].is_null(),
                    v["date"].as_str().unwrap_or_default().to_owned(),
                    v["time"].as_str().unwrap_or_default().to_owned(),
                )
            };
            key(a).cmp(&key(b))
        });
        Ok(
            json!({"upcoming":upcoming,"days":values,"next_offset":(next < days.len()).then_some(next)}),
        )
    }

    fn topic_catalog(&self, view: &View, include_retired: bool) -> Result<(Topics, Vec<Value>)> {
        let mut topics = self
            .store
            .workbench_topics(view.valid_at_utc_us, Known::Seq(view.known_seq))?;
        let overlay = self.overlays.topics();
        let supplied: BTreeMap<_, _> = overlay
            .topics
            .iter()
            .map(|t| (t.topic_key.clone(), t))
            .collect();
        for key in supplied.keys() {
            topics.entry(key.clone()).or_default();
        }
        if !include_retired {
            topics.retain(|key, _| {
                supplied.get(key).is_none_or(|t| {
                    t.status != "retired_fragment"
                        && t.governance_tier.as_deref() != Some("retired_fragment")
                })
            });
        }
        let mut entries: Vec<_> = topics
            .iter()
            .map(|(key, info)| {
                let mut value = supplied.get(key).map_or_else(
                    || {
                        if info.coverage_only {
                            json!({"topic_key":key,"title":key,"status":"system"})
                        } else {
                            json!({"topic_key":key,"title":key})
                        }
                    },
                    |topic| json!(topic),
                );
                value["decision_count"] = json!(info.decisions.len());
                value
            })
            .collect();
        entries.sort_by(|a, b| {
            b["latest_date"]
                .as_str()
                .cmp(&a["latest_date"].as_str())
                .then_with(|| a["title"].as_str().cmp(&b["title"].as_str()))
        });
        Ok((topics, entries))
    }

    fn wiki(&self, view: &View, args: WikiRequest) -> Result<Value> {
        let (topics, entries) = self.topic_catalog(view, args.include_retired)?;
        let Some(key) = args.topic_key else {
            return Ok(json!({"topics":entries}));
        };
        let Some(ledger) = topics.get(&key) else {
            if self.overlays.historical {
                return Ok(json!({"topic":null, "topics":entries}));
            }
            return Err(error("NOT_FOUND", "topic"));
        };
        let topic = entries.iter().find(|topic| topic["topic_key"] == key);
        let d = view.valid_at_utc_us;
        let k = Known::Seq(view.known_seq);
        let context = self.store.get_context(
            d,
            k,
            &ContextQuery {
                topic: Some(key.clone()),
                limit: 100,
                ..Default::default()
            },
        )?;
        let commitments = self.store.workbench_open_commitments(d, k, Some(&key))?;
        let mut decisions = Vec::new();
        for decision in ledger.decisions.iter().take(30) {
            let (_, state, _) = self.store.get_state(d, k, &decision.decision_key)?;
            decisions.push(
                json!({"decision_key":decision.decision_key,"title":decision.title,"state":state}),
            );
        }
        let memories = self
            .store
            .workbench_memories(d, k, Some(&key), None, Some(20))?;
        Ok(
            json!({"topic":topic,"topics":entries,"decisions":decisions,"conflicts":context.conflicts,
            "commitments":self.commitments(view,&commitments)?,"recent_memories":memories}),
        )
    }

    fn places(&self, view: &View, args: PlacesRequest) -> Result<Value> {
        let overlay = self.overlays.places();
        let d = view.valid_at_utc_us;
        let k = Known::Seq(view.known_seq);
        let mut stay_memories = Vec::new();
        let mut mention_memories = Vec::new();
        let memories = if let Some(id) = args.place_id.as_deref() {
            let place = overlay.places.iter().find(|place| place.place_id == id);
            if place.is_none() && !self.overlays.historical {
                return Err(error("NOT_FOUND", "place"));
            }
            let journal = self.overlays.journal();
            let place_name = place.map_or(id, |p| p.name.as_str());
            let mut stay_dates: BTreeSet<String> = journal
                .days
                .iter()
                .filter(|day| {
                    day.city_stays
                        .as_deref()
                        .into_iter()
                        .flatten()
                        .any(|cs| cs.city == place_name && cs.kind == "stay")
                })
                .map(|day| day.date.clone())
                .collect();
            if stay_dates.is_empty() {
                stay_dates.extend(
                    place
                        .filter(|p| p.visit_kind.as_deref().unwrap_or("stay") == "stay")
                        .and_then(|p| p.highlights.as_deref())
                        .into_iter()
                        .flatten()
                        .map(|h| h.date.clone()),
                );
            }
            let mut terms = BTreeSet::from([id.trim()]);
            if let Some(place) = place {
                terms.extend(
                    std::iter::once(&place.name)
                        .chain(&place.aliases)
                        .chain(&place.match_terms)
                        .map(|s| s.trim()),
                );
            }
            let mut found = self
                .store
                .workbench_memories(d, k, None, Some(id), Some(30))?;
            for term in terms.into_iter().filter(|term| !term.is_empty()) {
                found.extend(
                    self.store
                        .workbench_memories(d, k, Some(term), None, Some(30))?,
                );
                found.extend(
                    self.store
                        .list_memories(
                            d,
                            k,
                            &MemoryFilter {
                                query: Some(term.to_owned()),
                                status: Some(MemoryStatus::Active),
                                limit: 30,
                                ..Default::default()
                            },
                        )?
                        .memories,
                );
            }
            found.sort_by(|a, b| {
                b.occurred_from_utc_us
                    .cmp(&a.occurred_from_utc_us)
                    .then_with(|| a.item_id.cmp(&b.item_id))
            });
            let mut seen = BTreeSet::new();
            found.retain(|card| seen.insert(card.item_id.clone()));
            found.truncate(30);
            for card in &found {
                let on_stay_day = card
                    .occurred_from_utc_us
                    .and_then(|us| date(us, 480))
                    .is_some_and(|day| stay_dates.contains(&day));
                if on_stay_day {
                    stay_memories.push(card.clone());
                } else {
                    mention_memories.push(card.clone());
                }
            }
            found
        } else {
            Vec::new()
        };
        Ok(json!({
            "places": overlay.places,
            "place_id": args.place_id,
            "memories": memories,
            "stay_memories": stay_memories,
            "mention_memories": mention_memories
        }))
    }

    fn unified_search(&self, view: &View, args: SearchRequest) -> Result<Value> {
        let limit = display_limit(args.limit, 12)?;
        let query = args.query.trim();
        if query.is_empty() {
            return Ok(
                json!({"people":[],"topics":[],"places":[],"memories":[],"evidence":[],"evidence_search_mode":null,"evidence_vector_status":null}),
            );
        }
        let needle = normalized(query);
        let (_, topics) = self.topic_catalog(view, false)?;
        let titles = catalog_titles(&topics);
        let matching_topics: Vec<_> = topics
            .iter()
            .filter(|t| {
                ["topic_key", "title", "summary"].iter().any(|k| {
                    t[k].as_str()
                        .is_some_and(|s| normalized(s).contains(&needle))
                })
            })
            .take(limit)
            .collect();
        let places_overlay = self.overlays.places();
        let matching_places: Vec<_> = places_overlay
            .places
            .iter()
            .filter(|p| {
                normalized(&p.name).contains(&needle)
                    || normalized(&p.place_id).contains(&needle)
                    || p.aliases.iter().any(|a| normalized(a).contains(&needle))
                    || p.summary
                        .as_deref()
                        .is_some_and(|s| normalized(s).contains(&needle))
            })
            .take(limit)
            .collect();
        let people = self.people(
            view,
            people::PeopleRequest {
                person_name: None,
                query: Some(query.into()),
                month: None,
                limit: Some(limit),
                offset: 0,
                date_offset_minutes: 0,
            },
            &titles,
        )?;
        let mut memories: Vec<ContextMemoryCard> = Vec::new();
        let mut seen_memories = BTreeSet::new();
        let mut memories_search_mode = Value::Null;
        let mem_request = json!({"query":query,"channel":"fused","route":"auto","limit":(limit * 3).min(100),
            "valid_at_utc_us":view.valid_at_utc_us.to_string(),"known_seq":view.known_seq});
        let fused = self
            .search
            .request(self.store, mem_request.as_object().expect("object").clone());
        if matches!(&fused,Err(e) if e.code=="INVALID_EDGE_COMMITMENT") {
            return fused;
        }
        if let Ok(fused) = fused {
            memories_search_mode = fused["search_mode"].clone();
            let mut candidate_ids = Vec::new();
            if let Some(hits) = fused["hits"].as_array() {
                for hit in hits {
                    if hit["object_kind"].as_str() != Some("memory_item") {
                        continue;
                    }
                    let Some(id) = hit["object_id"].as_str() else {
                        continue;
                    };
                    if seen_memories.insert(id.to_owned()) {
                        candidate_ids.push(id.to_owned());
                    }
                }
            }
            if !candidate_ids.is_empty()
                && let Ok(mut cards) = self.store.memory_cards_by_ids(
                    view.valid_at_utc_us,
                    Known::Seq(view.known_seq),
                    &candidate_ids,
                    Some(MemoryStatus::Active),
                )
            {
                cards.truncate(limit);
                memories = cards;
            }
        }
        seen_memories = memories.iter().map(|c| c.item_id.clone()).collect();
        if memories.len() < limit {
            let listed = self.store.list_memories(
                view.valid_at_utc_us,
                Known::Seq(view.known_seq),
                &MemoryFilter {
                    query: Some(query.into()),
                    status: Some(MemoryStatus::Active),
                    limit,
                    ..Default::default()
                },
            )?;
            for card in listed.memories {
                if seen_memories.insert(card.item_id.clone()) {
                    memories.push(card);
                    if memories.len() >= limit {
                        break;
                    }
                }
            }
        }
        let request = json!({"query":query,"unit":"record","route":"auto","limit":limit,"context_bytes":400,
            "valid_at_utc_us":view.valid_at_utc_us.to_string(),"known_seq":view.known_seq});
        let indexed = self
            .search
            .request(self.store, request.as_object().expect("object").clone());
        let evidence = match indexed {
            Err(e) if e.code == "INDEX_MISSING" || e.code == "INDEX_MISMATCH" => self
                .store
                .with_search_snapshot(view.valid_at_utc_us, Known::Seq(view.known_seq), |reader| {
                    Ok(json!(boatmem_search::scan_records(
                        reader,
                        boatmem_search::Query {
                            query,
                            limit,
                            context_bytes: 400,
                            ..Default::default()
                        },
                        boatmem_search::QueryMode::Natural
                    )?))
                }),
            result => result,
        };
        let (mut evidence, evidence_status) = match evidence {
            Ok(value) => (value, None),
            Err(e) if e.code == "QUERY_BUDGET_EXCEEDED" => (json!({"hits":[]}), Some(e.code)),
            Err(e) => return Err(e),
        };
        if let Some(hits) = evidence["hits"].as_array_mut() {
            for hit in hits {
                if let Some(keys) = hit["topics"].as_array() {
                    let labels: Vec<_> = keys
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|key| titles.get(key).copied().unwrap_or(key))
                        .collect();
                    hit["topic_titles"] = json!(labels);
                }
                hit["source_label"] = hit["source_kind"].clone();
            }
        }
        Ok(
            json!({"people":people["people"],"topics":matching_topics,"places":matching_places,"memories":memories,"memories_search_mode":memories_search_mode,"evidence":evidence["hits"],"evidence_status":evidence_status,"evidence_search_mode":evidence["search_mode"],"evidence_vector_status":evidence["vector_status"]}),
        )
    }
}

fn short_id(id: &str) -> String {
    if id.chars().count() <= 12 {
        id.into()
    } else {
        format!("{}…", id.chars().take(10).collect::<String>())
    }
}
