use crate::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    pub source_scope: String,
    #[serde(with = "integer")]
    pub from_utc_us: i64,
    #[serde(with = "integer")]
    pub to_utc_us: i64,
}

pub fn coverage_gaps(
    ledger: &Ledger,
    view: &View,
    topic: &str,
    policy: &CoveragePolicy,
    include_receipt_windows: bool,
) -> Result<Vec<Gap>> {
    let mut records = BTreeMap::<&str, Vec<&CoverageRecord>>::new();
    for row in ledger
        .coverage
        .values()
        .filter(|row| row.seq <= view.known_seq && row.value.topic_key == topic)
    {
        records
            .entry(&row.value.source_scope)
            .or_default()
            .push(&row.value);
    }
    let mut expected = BTreeMap::<&str, Vec<(i64, i64)>>::new();
    for (scope, window) in &policy.scopes {
        require(
            !scope.is_empty() && window.from_utc_us < window.to_utc_us,
            "invalid coverage contract",
        )?;
        expected
            .entry(scope)
            .or_default()
            .push((window.from_utc_us, window.to_utc_us));
    }
    for (&scope, entries) in &records {
        if include_receipt_windows && !policy.scopes.contains_key(scope) {
            expected.insert(
                scope,
                entries
                    .iter()
                    .map(|entry| (entry.expected_from_utc_us, entry.expected_to_utc_us))
                    .collect(),
            );
        }
    }
    let mut gaps = Vec::new();
    for (scope, windows) in expected {
        let covered = records
            .get(scope)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                entry
                    .covered_through_utc_us
                    .map(|end| (entry.expected_from_utc_us, end))
            })
            .collect();
        let covered = merged_intervals(covered);
        for (mut cursor, end) in merged_intervals(windows) {
            let end = end.min(view.valid_at_utc_us);
            let covered = &covered[covered.partition_point(|&(_, to)| to <= cursor)..];
            let mut gap = |from_utc_us, to_utc_us| {
                gaps.push(Gap {
                    source_scope: scope.into(),
                    from_utc_us,
                    to_utc_us,
                })
            };
            for &(from, through) in covered {
                if cursor >= end || from >= end {
                    break;
                }
                if from > cursor {
                    gap(cursor, from);
                }
                cursor = through;
            }
            if cursor < end {
                gap(cursor, end);
            }
        }
    }
    Ok(gaps)
}

fn merged_intervals(mut intervals: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    intervals.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (start, end) in intervals {
        if let Some(last) = merged.last_mut().filter(|last| start <= last.1) {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    merged
}
