use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{cell::RefCell, fs::File, io::Read, path::PathBuf, rc::Rc, time::SystemTime};

const MAX_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Default)]
pub(super) struct OverlayFiles {
    dir: Option<PathBuf>,
    topics: Cache<Topics>,
    journal: Cache<Journal>,
    upcoming: Cache<Upcoming>,
    places: Cache<Places>,
    people: Cache<People>,
}

type Cached<T> = Option<((SystemTime, u64, u64, u64), Option<Rc<T>>)>;
struct Cache<T>(RefCell<Cached<T>>);

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self(RefCell::new(None))
    }
}

impl<T: DeserializeOwned + Schema> Cache<T> {
    fn get(&self, view: &Overlays<'_>, name: &str, rows: &str) -> Option<Rc<T>> {
        let mut cache = self.0.borrow_mut();
        if view.historical {
            return None;
        }
        let path = view.files.dir.as_deref()?.join(name);
        let metadata = match std::fs::metadata(&path) {
            Ok(m) if m.is_file() && m.len() <= MAX_BYTES => m,
            _ => {
                *cache = None;
                return None;
            }
        };
        let key = (
            metadata.modified().ok()?,
            metadata.len(),
            view.barrier,
            view.hard_forget_barrier,
        );
        if let Some((previous, data)) = &*cache
            && *previous == key
        {
            return data.clone();
        }
        let read = || {
            let mut data = Vec::new();
            File::open(path)
                .ok()?
                .take(MAX_BYTES + 1)
                .read_to_end(&mut data)
                .ok()?;
            if data.len() as u64 > MAX_BYTES {
                return None;
            }
            let mut value: serde_json::Value = boatmem_protocol::strict_json(&data).ok()?;
            let blocked = if view.barrier > 0 {
                view.reader.overlay_blocked_keys().ok()?
            } else {
                Default::default()
            };
            if let Some(entries) = value
                .get_mut(rows)
                .and_then(serde_json::Value::as_array_mut)
            {
                // Legacy free text has no lineage. After a hard_forget barrier, only publish rows
                // whose producer supplied their complete set of disclosable ledger memory inputs.
                // Under audit_retract alone, filter rows matching blocked keys or retracted basis IDs
                // without dropping unrelated non-memory overlays (e.g. places, health journals, catalog).
                entries.retain_mut(|entry| {
                    let basis = entry
                        .as_object_mut()
                        .and_then(|row| row.remove("basis_memory_ids"));
                    if view.barrier == 0 {
                        return true;
                    }
                    if contains_blocked_key(entry, &blocked) {
                        return false;
                    }
                    match basis {
                        Some(v) => {
                            serde_json::from_value::<Vec<String>>(v)
                                .ok()
                                .is_some_and(|ids| {
                                    !ids.is_empty()
                                        && ids.iter().all(|id| {
                                            view.reader
                                                .overlay_basis_disclosable(id)
                                                .unwrap_or(false)
                                        })
                                })
                        }
                        None => view.hard_forget_barrier == 0,
                    }
                });
            }
            let overlay: T = serde_json::from_value(value).ok()?;
            overlay.valid().then(|| Rc::new(overlay))
        };
        let data = read();
        *cache = Some((key, data.clone()));
        data
    }
}

fn contains_blocked_key(
    value: &serde_json::Value,
    blocked: &std::collections::BTreeSet<String>,
) -> bool {
    use serde_json::Value;
    match value {
        Value::String(s) => blocked.contains(s),
        Value::Array(items) => items.iter().any(|v| contains_blocked_key(v, blocked)),
        Value::Object(fields) => fields.values().any(|v| contains_blocked_key(v, blocked)),
        _ => false,
    }
}

trait Schema {
    fn valid(&self) -> bool;
}

macro_rules! overlay {
    ($name:ident, $getter:ident, $filename:literal, $rows:literal, $check:expr, $($field:ident: $ty:ty),+ $(,)?) => {
        #[derive(Deserialize, Default)]
        #[serde(deny_unknown_fields)]
        pub(super) struct $name {
            schema_version: u32,
            generated_at: String,
            $( pub $field: $ty, )+
        }
        impl Schema for $name {
            fn valid(&self) -> bool {
                self.schema_version == 1 && !self.generated_at.trim().is_empty() && ($check)(self)
            }
        }
        impl Overlays<'_> {
            pub(super) fn $getter(&self) -> Rc<$name> {
                let data = self.files.$getter.get(self, $filename, $rows).unwrap_or_default();
                if !data.generated_at.is_empty() {
                    self.timestamps.borrow_mut().insert($filename, data.generated_at.clone());
                }
                data
            }
        }
    };
}

pub(super) struct Overlays<'a> {
    pub files: &'a OverlayFiles,
    pub reader: &'a boatmem_store::SearchReader<'a>,
    pub historical: bool,
    pub barrier: u64,
    pub hard_forget_barrier: u64,
    pub timestamps: RefCell<std::collections::BTreeMap<&'static str, String>>,
}

impl OverlayFiles {
    pub(super) fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            ..Self::default()
        }
    }
}

fn date(s: &str) -> bool {
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

overlay!(Topics, topics, "topic_catalog.json", "topics", |x: &Topics| x.topics.iter().all(|t| !t.topic_key.trim().is_empty() && !t.title.trim().is_empty()), topics: Vec<Topic>);
overlay!(Journal, journal, "daily_journal.json", "days", |x: &Journal| x.days.iter().all(|d| date(&d.date)), days: Vec<Day>);
overlay!(Upcoming, upcoming, "upcoming_items.json", "items", |x: &Upcoming| x.items.iter().all(|i| date(&i.date)), items: Vec<UpcomingItem>);
overlay!(Places, places, "places_index.json", "places", |x: &Places| x.places.iter().all(|p| !p.place_id.trim().is_empty()), places: Vec<Place>);
overlay!(People, people, "person_profiles.json", "profiles", |x: &People| x.profiles.iter().flatten().all(|p| !p.canonical_name.trim().is_empty()), owner_names: Option<Vec<String>>, hidden_patterns: Option<Vec<String>>, profiles: Option<Vec<Profile>>);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Topic {
    pub topic_key: String,
    pub title: String,
    pub domain: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub governance_tier: Option<String>,
    pub status: String,
    pub latest_date: String,
    pub p0_count: u64,
    pub conflict_count: u64,
    pub summary: String,
    pub highlights: Vec<String>,
    pub people: Vec<String>,
    pub markdown: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Vitals {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resting_hr: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hr_avg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hr_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hr_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hrv_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spo2_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub respiratory_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_kcal: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exercise_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stand_hours: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walking_km: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_bed_hours: Option<f64>,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct RouteStop {
    pub lon: f64,
    pub lat: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    pub label: String,
    pub start_time: String,
    pub end_time: String,
    pub duration_min: u64,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct CityStay {
    pub city: String,
    pub kind: String,
    pub start_time: String,
    pub end_time: String,
    pub duration_min: u64,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct ExperienceEvidence {
    pub time: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence_id: Option<String>,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Experience {
    pub id: String,
    pub time: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub category: String,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub people: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub evidence: Vec<ExperienceEvidence>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Day {
    pub date: String,
    pub weekday: Option<String>,
    pub summary: String,
    pub cities_label: Option<String>,
    pub distance_km: Option<f64>,
    pub stop_count: Option<u64>,
    pub route_points: Option<Vec<[f64; 2]>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_stops: Option<Vec<RouteStop>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city_stays: Option<Vec<CityStay>>,
    pub sleep_minutes: Option<u64>,
    pub sleep_label: Option<String>,
    pub sleep_sub: Option<String>,
    pub steps: Option<u64>,
    pub steps_label: Option<String>,
    pub wake_time: Option<String>,
    pub sleep_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vitals: Option<Vitals>,
    ribbon_segments: Option<Vec<RibbonSegment>>,
    pub segments: Option<Vec<Segment>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiences: Option<Vec<Experience>>,
    raw_messages: Option<Vec<Message>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RibbonSegment {
    start: String,
    end: String,
    pct: f64,
    kind: String,
    label: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Segment {
    pub id: String,
    pub time: String,
    pub end_time: Option<String>,
    pub title: String,
    pub summary: Option<String>,
    pub source: Option<String>,
    pub people: Option<Vec<String>>,
    pub quote: Option<String>,
    pub topic_key: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Message {
    time: String,
    channel: Option<String>,
    speaker: String,
    text: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UpcomingItem {
    pub id: String,
    pub date: String,
    pub time: Option<String>,
    pub kind: String,
    pub title: String,
    pub summary: Option<String>,
    pub people: Option<Vec<String>>,
    pub topic_key: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Place {
    pub place_id: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub match_terms: Vec<String>,
    pub name: String,
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visit_kind: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub visit_days: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stay_days: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transit_days: Option<u64>,
    pub memory_count: Option<u64>,
    pub summary: Option<String>,
    pub highlights: Option<Vec<PlaceHighlight>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transit_notes: Option<Vec<PlaceHighlight>>,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct PlaceHighlight {
    pub date: String,
    pub title: String,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct IntimacyDimension {
    pub label: String,
    pub score: u32,
    pub detail: String,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct IntimacyMilestone {
    pub month: String,
    pub date: String,
    pub title: String,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct SharedCirclePeer {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    pub weight: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct IntimacyProfile {
    pub tier: String,
    pub score: u32,
    #[serde(default)]
    pub dimensions: Vec<IntimacyDimension>,
    #[serde(default)]
    pub milestones: Vec<IntimacyMilestone>,
    #[serde(default)]
    pub shared_circle: Vec<SharedCirclePeer>,
}

#[derive(Deserialize, Serialize, Clone, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct ContactCard {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phones: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emails: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wechat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nicknames: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    #[serde(default)]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub canonical_entity_id: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    pub canonical_name: String,
    pub role: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub first_seen: Option<String>,
    pub summary: Option<String>,
    #[serde(default)]
    pub intimacy: Option<IntimacyProfile>,
    #[serde(default)]
    pub contact_card: Option<ContactCard>,
}
