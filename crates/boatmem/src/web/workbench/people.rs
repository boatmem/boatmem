use super::*;
use crate::web::overlay::{ContactCard, IntimacyProfile, People, Profile};
use std::cmp::Reverse;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PeopleRequest {
    pub person_name: Option<String>,
    pub query: Option<String>,
    #[serde(default)]
    pub month: Option<String>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub date_offset_minutes: i32,
}

#[derive(Default)]
struct Person {
    canonical_entity_id: Option<String>,
    canonical_name: String,
    role: Option<String>,
    featured: bool,
    aliases: BTreeSet<String>,
    first_seen: Option<String>,
    last_seen: Option<String>,
    topics: BTreeMap<String, usize>,
    open_commitments: usize,
    summary: Option<String>,
    intimacy: Option<IntimacyProfile>,
    contact_card: Option<ContactCard>,
    occurrences: BTreeSet<String>,
    memories: BTreeSet<String>,
    months: BTreeMap<String, usize>,
}

impl Person {
    fn observe(&mut self, observed: Option<i64>, offset: i32) {
        let Some(day) = observed.and_then(|at| date(at, offset)) else {
            return;
        };
        if self.first_seen.as_ref().is_none_or(|known| day < *known) {
            self.first_seen = Some(day.clone());
        }
        if self.last_seen.as_ref().is_none_or(|known| day > *known) {
            self.last_seen = Some(day.clone());
        }
        if let Some(month) = day.get(..7) {
            *self.months.entry(month.into()).or_default() += 1;
        }
    }

    fn card(&self, titles: &BTreeMap<&str, &str>) -> Value {
        let monthly_wave: Vec<_> = self
            .months
            .iter()
            .map(|(month, count)| json!({"month": month, "count": count}))
            .collect();
        let mut ranked: Vec<_> = self.topics.iter().collect();
        ranked.sort_by_key(|(key, count)| (Reverse(**count), *key));
        let top_topics: Vec<_> = ranked.into_iter().take(5).map(|(key, count)|
            json!({"topic_key":key,"title":titles.get(key.as_str()).copied().unwrap_or(key),"count":count})
        ).collect();
        let relationship_summary = self
            .summary
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                fn counted(n: usize, one: &str, many: &str) -> String {
                    format!("{n} {}", if n == 1 { one } else { many })
                }
                format!(
                    "{} and {} recorded. {}.",
                    counted(self.occurrences.len(), "quote", "quotes"),
                    counted(self.memories.len(), "memory", "memories"),
                    counted(self.open_commitments, "open commitment", "open commitments")
                )
            });
        json!({"last_seen":self.last_seen,"active_months":self.months.len(),"open_commitment_count":self.open_commitments,
            "top_topics":top_topics,"relationship_summary":relationship_summary,"canonical_entity_id":self.canonical_entity_id,"canonical_name":self.canonical_name,"role":self.role,"aliases":self.aliases,"first_seen":self.first_seen,
            "occurrence_count":self.occurrences.len(),"memory_count":self.memories.len(),"monthly_wave":monthly_wave,"summary":self.summary,"intimacy":self.intimacy,"contact_card":self.contact_card})
    }
}

fn is_cjk(ch: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&ch)
}

/// Split a display name with a parenthetical qualifier (`Alice (Ops)`, `张三(24届管培生)`,
/// or truncated `name(role...`) into `(base_name, optional_role_note)`.
/// Also handles `latin_name(CJK_name role...)` by promoting the embedded CJK name.
pub(super) fn split_parenthetical(raw: &str) -> (&str, Option<&str>) {
    let trimmed = raw.trim();
    let Some(open_idx) = trimmed.find(['(', '（']) else {
        return (trimmed, None);
    };
    let prefix = trimmed[..open_idx].trim();
    let rest = &trimmed[open_idx + trimmed[open_idx..].chars().next().map_or(1, char::len_utf8)..];
    let inner = rest.trim_end_matches([')', '）']).trim();
    if prefix.chars().count() >= 2
        && prefix
            .chars()
            .all(|ch| ch.is_ascii_alphabetic() || ch == ' ' || ch == '-' || ch == '.')
    {
        let mut split = inner.splitn(2, char::is_whitespace);
        if let Some(first) = split.next() {
            let count = first.chars().count();
            if (2..=4).contains(&count) && first.chars().all(is_cjk) {
                let role = split.next().map(str::trim).filter(|s| !s.is_empty());
                return (first, role);
            }
        }
    }
    if prefix.chars().count() >= 2 && !inner.is_empty() {
        return (prefix, Some(inner));
    }
    (trimmed, None)
}

pub(super) fn profile_names(overlay: &People) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for p in overlay
        .profiles
        .iter()
        .flatten()
        .filter(|p| !p.hidden && p.entity_id.is_none() && p.canonical_entity_id.is_none())
    {
        let (base_canon, _) = split_parenthetical(&p.canonical_name);
        let target = if base_canon.is_empty() {
            p.canonical_name.clone()
        } else {
            base_canon.to_string()
        };
        for name in std::iter::once(&p.canonical_name).chain(p.aliases.iter().flatten()) {
            let key = normalized(name);
            if !key.is_empty() {
                map.entry(key).or_insert_with(|| target.clone());
            }
            let (base, _) = split_parenthetical(name);
            let base_key = normalized(base);
            if !base_key.is_empty() {
                map.entry(base_key).or_insert_with(|| target.clone());
            }
        }
    }
    map
}

fn add_name(
    people: &mut BTreeMap<String, Person>,
    names: &BTreeMap<String, String>,
    name: &str,
    identity: Option<&str>,
) -> String {
    let raw_key = normalized(name);
    let (base, note) = split_parenthetical(name);
    let base_key = normalized(base);
    let canonical = names
        .get(&raw_key)
        .or_else(|| names.get(&base_key))
        .map_or(base, String::as_str);
    let key = identity.map_or_else(
        || format!("name:{}", normalized(canonical)),
        |id| format!("id:{id}"),
    );
    let person = people.entry(key.clone()).or_insert_with(|| Person {
        canonical_entity_id: identity.map(str::to_owned),
        canonical_name: canonical.into(),
        ..Default::default()
    });
    if person.role.is_none()
        && let Some(role) = note.filter(|r| {
            let len = r.chars().count();
            (2..=28).contains(&len) && !matches!(*r, "推测" | "inferred" | "guess")
        })
    {
        person.role = Some(role.into());
    }
    if name != person.canonical_name && !name.is_empty() {
        person.aliases.insert(name.into());
    }
    key
}

/// Names may identify an unkeyed legacy profile only when its aliases have one native owner.
struct Identities<'a> {
    by_native: BTreeMap<&'a str, &'a str>,
    by_name: BTreeMap<String, BTreeSet<&'a str>>,
}

impl<'a> Identities<'a> {
    fn new(profiles: &'a [Profile], ledger: &'a Ledger, evidence: &EvidenceView<'_>) -> Self {
        let mut by_native = BTreeMap::new();
        let mut by_name = BTreeMap::<String, BTreeSet<&str>>::new();
        for p in profiles {
            if let Some(id) = p.entity_id.as_deref() {
                by_native.insert(id, p.canonical_entity_id.as_deref().unwrap_or(id));
            }
        }
        for person in ledger
            .entities
            .values()
            .filter(|r| r.value.kind == EntityKind::Person)
        {
            let id = person.value.entity_id.as_str();
            for alias in evidence.aliases(id) {
                by_name
                    .entry(normalized(split_parenthetical(&alias.alias_text).0))
                    .or_default()
                    .insert(id);
            }
        }
        let mut result = Self { by_native, by_name };
        let mut inferred = BTreeMap::<&str, BTreeSet<&str>>::new();
        for profile in profiles.iter().filter(|p| p.entity_id.is_none()) {
            if let Some(canonical) = profile.canonical_entity_id.as_deref() {
                for native in result.matching_natives(profile) {
                    inferred.entry(native).or_default().insert(canonical);
                }
            }
        }
        for (native, ids) in inferred {
            if ids.len() == 1 {
                result
                    .by_native
                    .entry(native)
                    .or_insert(*ids.first().unwrap());
            }
        }
        result
    }
    fn native_id(&self, native: &'a str) -> &'a str {
        self.by_native.get(native).copied().unwrap_or(native)
    }
    fn matching_natives(&self, p: &Profile) -> BTreeSet<&'a str> {
        std::iter::once(&p.canonical_name)
            .chain(p.aliases.iter().flatten())
            .filter_map(|name| self.by_name.get(&normalized(split_parenthetical(name).0)))
            .filter(|ids| ids.len() == 1)
            .flatten()
            .copied()
            .collect()
    }
    fn profile_id(&self, p: &'a Profile) -> Option<&'a str> {
        if let Some(id) = p.canonical_entity_id.as_deref().or(p.entity_id.as_deref()) {
            return Some(id);
        }
        let ids: BTreeSet<_> = self
            .matching_natives(p)
            .into_iter()
            .map(|id| self.native_id(id))
            .collect();
        (ids.len() == 1).then(|| *ids.first().unwrap())
    }
}

impl Workbench<'_> {
    pub(super) fn people(
        &self,
        view: &View,
        args: PeopleRequest,
        titles: &BTreeMap<&str, &str>,
    ) -> Result<Value> {
        let limit = display_limit(
            args.limit,
            if args.person_name.is_some() { 40 } else { 100 },
        )?;
        let offset_minutes = args.date_offset_minutes;
        require(
            (-840..=840).contains(&offset_minutes),
            "invalid date offset",
        )?;
        let overlay = self.overlays.people();
        let names = profile_names(&overlay);
        let hidden: Vec<_> = overlay
            .hidden_patterns
            .iter()
            .flatten()
            .map(|s| normalized(s))
            .filter(|s| !s.is_empty())
            .collect();
        let owners: BTreeSet<_> = overlay
            .owner_names
            .iter()
            .flatten()
            .map(|s| normalized(s))
            .map(|s| names.get(&s).map_or(s, |name| normalized(name)))
            .collect();
        let allowed = |key: &str| {
            !key.is_empty()
                && !owners
                    .iter()
                    .any(|owner| key == owner || key.starts_with(owner))
                && !hidden.iter().any(|pattern| key.contains(pattern))
                && ![
                    "unknown",
                    "anonymous",
                    "speaker",
                    "participant",
                    "匿名",
                    "未知",
                    "说话人",
                    "发言人",
                ]
                .iter()
                .any(|prefix| {
                    key.strip_prefix(prefix).is_some_and(|suffix| {
                        suffix
                            .trim_matches([' ', '-', '_', '#', ':'])
                            .chars()
                            .all(|ch| ch.is_ascii_digit())
                    })
                })
        };
        let d = view.valid_at_utc_us;
        let k = Known::Seq(view.known_seq);
        let cards = self.store.workbench_memories(d, k, None, None, None)?;
        let memories: BTreeMap<_, _> = cards
            .iter()
            .map(|card| (card.item_id.as_str(), card))
            .collect();
        let commitments = self.store.workbench_open_commitments(d, k, None)?;
        let links = self.store.workbench_memory_associations(d, k)?;
        self.store.with_search_snapshot(d, k, |reader| {
            let ledger = reader.scoped(ReadScope::WorkbenchPeople)?;
            let evidence = EvidenceView::new(&ledger, d, view.known_seq);
            let mut people = BTreeMap::new();
            let profiles = overlay.profiles.as_deref().unwrap_or_default();
            let identities = Identities::new(profiles, &ledger, &evidence);
            let mut hidden_keys = BTreeSet::new();
            let mut shown_keys = BTreeSet::new();
            for profile in profiles {
                let identity = identities.profile_id(profile);
                if profile.hidden {
                    let key = identity.map_or_else(
                        || format!("name:{}", normalized(&profile.canonical_name)),
                        |id| format!("id:{id}"),
                    );
                    hidden_keys.insert(key);
                    continue;
                }
                let key = add_name(&mut people, &names, &profile.canonical_name, identity);
                shown_keys.insert(key.clone());
                let person = people.get_mut(&key).expect("profile inserted");
                if let Some(role) = profile
                    .role
                    .as_deref()
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                {
                    person.role = Some(role.into());
                    person.featured = true;
                }
                if person.summary.is_none() && profile.summary.is_some() {
                    person.summary = profile.summary.clone();
                }
                if let Some(intimacy) = &profile.intimacy
                    && person
                        .intimacy
                        .as_ref()
                        .is_none_or(|cur| intimacy.score > cur.score)
                {
                    person.intimacy = Some(intimacy.clone());
                }
                if let Some(card) = &profile.contact_card {
                    let dst = person.contact_card.get_or_insert_with(ContactCard::default);
                    if dst.remark.is_none() {
                        dst.remark = card.remark.clone();
                    }
                    if dst.organization.is_none() {
                        dst.organization = card.organization.clone();
                    }
                    if dst.job_title.is_none() {
                        dst.job_title = card.job_title.clone();
                    }
                    if dst.handle.is_none() {
                        dst.handle = card.handle.clone();
                    }
                    if dst.wechat_id.is_none() {
                        dst.wechat_id = card.wechat_id.clone();
                    }
                    if dst.note.is_none() {
                        dst.note = card.note.clone();
                    }
                    for p in &card.phones {
                        if !dst.phones.contains(p) {
                            dst.phones.push(p.clone());
                        }
                    }
                    for e in &card.emails {
                        if !dst.emails.contains(e) {
                            dst.emails.push(e.clone());
                        }
                    }
                    for n in &card.nicknames {
                        if !dst.nicknames.contains(n) {
                            dst.nicknames.push(n.clone());
                        }
                    }
                }
                if let Some(first) = &profile.first_seen
                    && person.first_seen.as_ref().is_none_or(|known| first < known)
                {
                    person.first_seen = Some(first.clone());
                }
                person.aliases.extend(
                    profile
                        .aliases
                        .iter()
                        .flatten()
                        .filter(|alias| {
                            *alias != &person.canonical_name && allowed(&normalized(alias))
                        })
                        .cloned(),
                );
            }
            hidden_keys.retain(|key| !shown_keys.contains(key));
            let mut entities = BTreeMap::new();
            let mut aliases = BTreeMap::<String, BTreeSet<String>>::new();
            for row in ledger
                .entities
                .values()
                .filter(|row| row.value.kind == EntityKind::Person)
            {
                let id = &row.value.entity_id;
                let visible = evidence.aliases(id);
                let name = visible
                    .iter()
                    .find_map(|a| {
                        let raw = normalized(&a.alias_text);
                        let (base, _) = split_parenthetical(&a.alias_text);
                        names
                            .get(&raw)
                            .or_else(|| names.get(&normalized(base)))
                            .map(String::as_str)
                    })
                    .or_else(|| names.get(&normalized(id)).map(String::as_str))
                    .or_else(|| visible.first().map(|a| a.alias_text.as_str()))
                    .or_else(|| {
                        profiles
                            .iter()
                            .find(|p| {
                                p.entity_id.as_ref() == Some(id)
                                    || p.canonical_entity_id.as_ref() == Some(id)
                            })
                            .map(|p| p.canonical_name.as_str())
                    });
                let Some(name) = name.filter(|name| !name.trim().is_empty()) else {
                    continue;
                };
                let identity = identities.native_id(id);
                let key = add_name(&mut people, &names, name, Some(identity));
                let person = people.get_mut(&key).expect("entity inserted");
                for alias in visible {
                    let text = &alias.alias_text;
                    let (base, note) = split_parenthetical(text);
                    if person.role.is_none()
                        && let Some(role) = note.filter(|r| {
                            let len = r.chars().count();
                            (2..=28).contains(&len) && !matches!(*r, "推测" | "inferred" | "guess")
                        })
                    {
                        person.role = Some(role.into());
                    }
                    if text != &person.canonical_name && allowed(&normalized(text)) {
                        person.aliases.insert(text.clone());
                    }
                    aliases
                        .entry(normalized(text))
                        .or_default()
                        .insert(key.clone());
                    let base_key = normalized(base);
                    if !base_key.is_empty() {
                        aliases.entry(base_key).or_default().insert(key.clone());
                    }
                }
                entities.insert(id.as_str(), key);
            }
            for (key, person) in &people {
                for name in std::iter::once(&person.canonical_name).chain(&person.aliases) {
                    aliases
                        .entry(normalized(name))
                        .or_default()
                        .insert(key.clone());
                    aliases
                        .entry(normalized(split_parenthetical(name).0))
                        .or_default()
                        .insert(key.clone());
                }
            }
            let mut bindings = BTreeMap::<&str, BTreeSet<String>>::new();
            for row in ledger.occurrence_entities.values() {
                let b = &row.value;
                if let Some(key) = entities.get(b.entity_id.as_str())
                    && ledger.record_occurrences.contains_key(&b.occurrence_id)
                    && evidence.binding(b).0
                {
                    bindings
                        .entry(&b.occurrence_id)
                        .or_default()
                        .insert(key.clone());
                }
            }
            let mut occurrence_people = BTreeMap::new();
            for row in ledger.record_occurrences.values() {
                let occurrence = &row.value;
                let id = occurrence.occurrence_id.as_str();
                if occurrence.observed_utc_us.is_some_and(|time| time > d)
                    || !evidence
                        .span(
                            &occurrence.revision_id,
                            occurrence.start_byte,
                            occurrence.end_byte,
                        )
                        .0
                    || reader
                        .forgotten(
                            Some(&occurrence.revision_id),
                            Some(id),
                            Some(&occurrence.quote_sha256),
                        )?
                        .is_some()
                {
                    continue;
                }
                let mut linked = bindings.remove(id).unwrap_or_default();
                if let Some(speaker) = occurrence
                    .speaker
                    .as_deref()
                    .filter(|speaker| allowed(&normalized(speaker)))
                {
                    let raw_key = normalized(speaker);
                    let (base, _) = split_parenthetical(speaker);
                    let base_key = normalized(base);
                    let key = if let Some(keys) =
                        aliases.get(&raw_key).or_else(|| aliases.get(&base_key))
                    {
                        if keys.len() == 1 {
                            let resolved = keys.first().cloned();
                            if let Some(ref k) = resolved
                                && let Some(person) = people.get_mut(k)
                                && speaker != person.canonical_name
                            {
                                person.aliases.insert(speaker.into());
                            }
                            resolved
                        } else {
                            None
                        }
                    } else {
                        Some(add_name(&mut people, &names, speaker, None))
                    };
                    linked.extend(key);
                }
                for key in &linked {
                    let person = people.get_mut(key).expect("person exists");
                    if person.occurrences.insert(id.into()) {
                        person.observe(occurrence.observed_utc_us, offset_minutes);
                        for topic in occurrence.topics.iter().collect::<BTreeSet<_>>() {
                            if titles.contains_key(topic.as_str()) {
                                *person.topics.entry(topic.clone()).or_default() += 1;
                            }
                        }
                    }
                }
                if !linked.is_empty() {
                    occurrence_people.insert(id, linked);
                }
            }
            let mut memory_people = BTreeMap::<&str, BTreeSet<String>>::new();
            let mut memory_occurrences = BTreeMap::<&str, BTreeSet<&str>>::new();
            for (memory, input, is_occurrence) in &links {
                let keys = memory_people.entry(memory).or_default();
                if *is_occurrence {
                    memory_occurrences
                        .entry(memory.as_str())
                        .or_default()
                        .insert(input.as_str());
                    if let Some(people) = occurrence_people.get(input.as_str()) {
                        keys.extend(people.iter().cloned());
                    }
                } else if let Some(key) = entities.get(input.as_str()) {
                    keys.insert(key.clone());
                }
            }
            for (id, card) in &memories {
                let keys = memory_people.entry(id).or_default();
                let subject = normalized(&card.subject_key);
                if let Some(key) = entities
                    .get(card.subject_key.as_str())
                    .cloned()
                    .or_else(|| {
                        aliases
                            .get(&subject)
                            .filter(|keys| keys.len() == 1)
                            .and_then(|keys| keys.first().cloned())
                    })
                    .or_else(|| {
                        let key = format!("name:{subject}");
                        people.contains_key(&key).then_some(key)
                    })
                {
                    keys.insert(key);
                }
                for key in keys.iter() {
                    let person = people.get_mut(key).expect("person exists");
                    if person.memories.insert((*id).into()) {
                        person.observe(card.occurred_from_utc_us, offset_minutes);
                        for topic in BTreeSet::from([&card.subject_key, &card.scope]) {
                            if titles.contains_key(topic.as_str()) {
                                *person.topics.entry(topic.clone()).or_default() += 1;
                            }
                        }
                    }
                }
            }
            for card in &commitments {
                let parties = [
                    &card.commitment.promisor_entity_id,
                    &card.commitment.promisee_entity_id,
                ];
                for key in parties
                    .iter()
                    .filter_map(|id| entities.get(id.as_str()))
                    .collect::<BTreeSet<_>>()
                {
                    people.get_mut(key).expect("known entity").open_commitments += 1;
                }
            }
            let matching = |person: &Person, needle: &str| {
                normalized(&person.canonical_name).contains(needle)
                    || person
                        .aliases
                        .iter()
                        .any(|alias| normalized(alias).contains(needle))
            };
            let query = args.query.as_deref().map(normalized);
            let mut visible: Vec<_> = people
                .iter()
                .filter(|(key, person)| {
                    !hidden_keys.contains(*key)
                        && allowed(&normalized(&person.canonical_name))
                        && query
                            .as_deref()
                            .is_none_or(|needle| matching(person, needle))
                })
                .collect();
            visible.sort_by_key(|(key, p)| {
                (
                    !p.featured,
                    Reverse(p.occurrences.len() + p.memories.len()),
                    *key,
                )
            });
            let Some(requested) = args.person_name.as_deref() else {
                let cards: Vec<_> = visible
                    .iter()
                    .skip(args.offset)
                    .take(limit)
                    .map(|(_, person)| person.card(titles))
                    .collect();
                let next = args.offset.saturating_add(cards.len());
                return Ok(
                    json!({"people":cards,"next_offset":(next < visible.len()).then_some(next)}),
                );
            };
            let display = normalized(requested);
            let by_id = visible
                .iter()
                .find(|(_, p)| p.canonical_entity_id.as_deref() == Some(requested));
            let mut by_name = visible.iter().filter(|(_, p)| {
                normalized(&p.canonical_name) == display
                    || p.aliases.iter().any(|a| normalized(a) == display)
            });
            let named = by_name.next();
            if by_id.is_none() && by_name.next().is_some() {
                return Err(error("AMBIGUOUS_PERSON", "select a canonical entity ID"));
            }
            let Some(chosen) = by_id.or(named) else {
                if self.overlays.historical {
                    return Ok(json!({"person":null}));
                }
                return Err(error("NOT_FOUND", "person"));
            };
            let person = chosen.1;
            let mut timeline: Vec<_> = person
                .occurrences
                .iter()
                .map(|id| {
                    let occurrence = &ledger.record_occurrences[id].value;
                    (occurrence.observed_utc_us, "evidence", id)
                })
                .chain(
                    person
                        .memories
                        .iter()
                        .map(|id| (memories[id.as_str()].occurred_from_utc_us, "memory", id)),
                )
                .collect();
            timeline.sort_by_key(|(at, kind, id)| (Reverse(*at), *kind, *id));
            // Compute featured_memories (top 3 distinct recent memories) and monthly_highlights
            // across the person's full memory history before pagination or month filtering.
            let mut featured_memories = Vec::new();
            let mut seen_titles = BTreeSet::new();
            let mut monthly_highlights = BTreeMap::<String, Value>::new();
            for (at, kind, id) in &timeline {
                if *kind != "memory" {
                    continue;
                }
                let card = memories[id.as_str()];
                let title = card.title.trim();
                if title.is_empty() {
                    continue;
                }
                let day = at.and_then(|us| date(us, offset_minutes));
                if let Some(ref d_str) = day
                    && let Some(ym) = d_str.get(..7)
                {
                    monthly_highlights.entry(ym.to_owned()).or_insert_with(|| {
                        json!({"month": ym, "date": d_str, "title": title, "item_id": card.item_id})
                    });
                }
                if featured_memories.len() < 3 && seen_titles.insert(title.to_owned()) {
                    featured_memories.push(json!({
                        "item_id": card.item_id,
                        "date": day,
                        "title": title,
                        "body_excerpt": card.body_excerpt,
                        "kind": card.kind,
                    }));
                }
            }
            if let Some(month_filter) = args
                .month
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
            {
                let valid_month = month_filter.len() == 7
                    && month_filter.as_bytes()[4] == b'-'
                    && month_filter[..4].bytes().all(|b| b.is_ascii_digit())
                    && month_filter[5..7].bytes().all(|b| b.is_ascii_digit())
                    && month_filter[5..7]
                        .parse::<u8>()
                        .is_ok_and(|mm| (1..=12).contains(&mm));
                require(valid_month, "month filter must be YYYY-MM")?;
                timeline.retain(|(at, _, _)| {
                    at.and_then(|us| date(us, offset_minutes))
                        .is_some_and(|d_str| d_str.starts_with(month_filter))
                });
            }
            let next = args.offset.saturating_add(limit);
            let mut events = Vec::new();
            let mut attached_occ_ids = BTreeSet::<String>::new();
            for (at, kind, id) in timeline.iter().skip(args.offset).take(limit) {
                let day = at.and_then(|us| date(us, offset_minutes));
                if *kind == "memory" {
                    let card = memories[id.as_str()];
                    let mut linked_quotes = Vec::new();
                    if let Some(occ_ids) = memory_occurrences.get(id.as_str()) {
                        for oid in occ_ids.iter().take(4) {
                            if person.occurrences.contains(*oid)
                                && let Ok(quote) = boatmem_search::occurrence_evidence(reader, oid)
                            {
                                let occurrence = &ledger.record_occurrences[*oid].value;
                                attached_occ_ids.insert((*oid).to_owned());
                                linked_quotes.push(json!({
                                    "occurrence_id": oid,
                                    "speaker": occurrence.speaker,
                                    "source_label": occurrence.source_kind,
                                    "excerpt": quote.excerpt
                                }));
                            }
                        }
                    }
                    events.push(json!({
                        "date": day,
                        "kind": kind,
                        "memory": card,
                        "quotes": linked_quotes
                    }));
                } else {
                    let occurrence = &ledger.record_occurrences[*id].value;
                    let quote = boatmem_search::occurrence_evidence(reader, id)?;
                    events.push(json!({
                        "date": day,
                        "kind": kind,
                        "occurrence_id": id,
                        "speaker": occurrence.speaker,
                        "source_label": occurrence.source_kind,
                        "topic_keys": occurrence.topics,
                        "excerpt": quote.excerpt
                    }));
                }
            }
            // Build deduplicated story_events: skip raw occurrences already attached to a memory card
            // or whose excerpt duplicates a same-day memory card, and group adjacent quotes by day+source.
            let mut day_mem_texts: BTreeMap<String, String> = BTreeMap::new();
            for ev in &events {
                if ev["kind"] == "memory"
                    && let Some(d_str) = ev["date"].as_str()
                {
                    let entry = day_mem_texts.entry(d_str.to_owned()).or_default();
                    if let Some(t) = ev["memory"]["title"].as_str() {
                        entry.push_str(t);
                        entry.push(' ');
                    }
                    if let Some(b) = ev["memory"]["body_excerpt"].as_str() {
                        entry.push_str(b);
                        entry.push(' ');
                    }
                }
            }
            let mut story_events: Vec<Value> = Vec::new();
            for ev in &events {
                if ev["kind"] == "memory" {
                    story_events.push(ev.clone());
                    continue;
                }
                let oid = ev["occurrence_id"].as_str().unwrap_or_default();
                if attached_occ_ids.contains(oid) {
                    continue;
                }
                let day_key = ev["date"].as_str().unwrap_or_default();
                let excerpt = ev["excerpt"].as_str().unwrap_or_default().trim();
                if !excerpt.is_empty()
                    && day_mem_texts
                        .get(day_key)
                        .is_some_and(|blob| blob.contains(excerpt))
                {
                    // Fold into the matching memory card on the same day if present
                    if let Some(parent) = story_events.iter_mut().find(|item| {
                        item["kind"] == "memory" && item["date"].as_str() == Some(day_key)
                    }) && let Some(arr) = parent["quotes"].as_array_mut()
                        && arr.len() < 5
                    {
                        arr.push(json!({
                            "occurrence_id": oid,
                            "speaker": ev["speaker"],
                            "source_label": ev["source_label"],
                            "excerpt": excerpt
                        }));
                    }
                    continue;
                }
                // Merge consecutive standalone occurrences on the same day & source into one dialogue card
                if let Some(prev) = story_events.last_mut()
                    && prev["kind"] == "dialogue"
                    && prev["date"] == ev["date"]
                    && prev["source_label"] == ev["source_label"]
                    && let Some(arr) = prev["quotes"].as_array_mut()
                    && arr.len() < 6
                {
                    arr.push(json!({
                        "occurrence_id": oid,
                        "speaker": ev["speaker"],
                        "source_label": ev["source_label"],
                        "excerpt": excerpt
                    }));
                } else {
                    story_events.push(json!({
                        "date": ev["date"],
                        "kind": "dialogue",
                        "source_label": ev["source_label"],
                        "topic_keys": ev["topic_keys"],
                        "quotes": [{
                            "occurrence_id": oid,
                            "speaker": ev["speaker"],
                            "source_label": ev["source_label"],
                            "excerpt": excerpt
                        }]
                    }));
                }
            }
            let flags = |id: &str| entities.get(id) == Some(chosen.0);
            let commitments: Vec<_> = commitments
                .into_iter()
                .filter(|c| {
                    flags(&c.commitment.promisor_entity_id)
                        || flags(&c.commitment.promisee_entity_id)
                })
                .collect();
            let mut detail = person.card(titles);
            detail["timeline"] = json!(events);
            detail["story_events"] = json!(story_events);
            detail["featured_memories"] = json!(featured_memories);
            detail["monthly_highlights"] = json!(monthly_highlights);
            detail["commitments"] = json!(self.commitments(view, &commitments)?);
            detail["next_offset"] = json!((next < timeline.len()).then_some(next));
            Ok(json!({"person":detail}))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_parenthetical_and_pinyin_cjk_qualifiers() {
        assert_eq!(
            split_parenthetical("Alice (Operations)"),
            ("Alice", Some("Operations"))
        );
        assert_eq!(
            split_parenthetical("张三(24届管培生)"),
            ("张三", Some("24届管培生"))
        );
        assert_eq!(
            split_parenthetical("李四(生产计划负责人(兼项目"),
            ("李四", Some("生产计划负责人(兼项目"))
        );
        assert_eq!(
            split_parenthetical("zhang san(张三 产品经理)"),
            ("张三", Some("产品经理"))
        );
        let mut people = BTreeMap::new();
        let names = BTreeMap::new();
        let k1 = add_name(&mut people, &names, "张三", None);
        let k2 = add_name(&mut people, &names, "张三(24届管培生)", None);
        let k3 = add_name(&mut people, &names, "zhang san(张三 24届管培生)", None);
        assert_eq!(k1, k2);
        assert_eq!(k1, k3);
        assert_eq!(people.len(), 1);
        let person = &people[&k1];
        assert_eq!(person.canonical_name, "张三");
        assert_eq!(person.role.as_deref(), Some("24届管培生"));
        assert!(person.aliases.contains("张三(24届管培生)"));
    }
}
