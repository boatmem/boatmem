use super::*;
use crate::web::overlay::Day;
use chrono::{Datelike, NaiveDate};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TrendsRequest {
    range: Option<String>,
}

const METRICS: [&str; 6] = [
    "sleep_hours",
    "resting_hr",
    "hrv_ms",
    "steps",
    "active_kcal",
    "spo2_pct",
];

fn observations(day: &Day) -> [Option<f64>; 6] {
    let vitals = day.vitals.as_ref();
    [
        day.sleep_minutes.map(|v| v as f64 / 60.0),
        vitals.and_then(|v| v.resting_hr).filter(|v| *v > 0.0),
        vitals.and_then(|v| v.hrv_ms).filter(|v| *v >= 0.0),
        day.steps.map(|v| v as f64),
        vitals.and_then(|v| v.active_kcal).filter(|v| *v >= 0.0),
        vitals
            .and_then(|v| v.spo2_pct)
            .filter(|v| *v > 0.0 && *v <= 100.0),
    ]
}

fn baseline(values: &mut [f64]) -> Value {
    if values.is_empty() {
        return json!({"sample_count":0,"mean":null,"stddev":null,"p25":null,"p75":null});
    }
    values.sort_by(f64::total_cmp);
    let count = values.len() as f64;
    let mean = values.iter().sum::<f64>() / count;
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / count;
    let percentile = |fraction: f64| {
        let i = (count - 1.0) * fraction;
        let low = values[i.floor() as usize];
        low + i.fract() * (values[i.ceil() as usize] - low)
    };
    json!({"sample_count":values.len(),"mean":mean,"stddev":variance.sqrt(),"p25":percentile(0.25),"p75":percentile(0.75)})
}

#[derive(Default)]
struct Bucket {
    first: Option<NaiveDate>,
    last: Option<NaiveDate>,
    samples: [Vec<f64>; 6],
}

pub(super) fn trends(days: &[Day], args: TrendsRequest) -> Result<Value> {
    let range = args.range.as_deref().unwrap_or("30d");
    let (window, unit) = match range {
        "30d" => (30, "day"),
        "90d" => (90, "day"),
        "1y" => (365, "week"),
        "10y" => (3650, "month"),
        "all" => (i64::MAX, "month"),
        _ => return Err(error("INVALID_PARAMS", "unknown health trend range")),
    };
    // Match the river's one journal entry per date, including its last-row precedence.
    let days: BTreeMap<_, _> = days
        .iter()
        .filter_map(|day| Some((NaiveDate::parse_from_str(&day.date, "%Y-%m-%d").ok()?, day)))
        .collect();
    let mut samples: [Vec<f64>; 6] = Default::default();
    let mut buckets = BTreeMap::<String, Bucket>::new();
    let mut first = None;
    let mut total_days = 0;
    let last = days.keys().next_back().copied();
    for (date, day) in days {
        let age = (last.expect("nonempty journal") - date).num_days();
        if age >= window.max(60) {
            continue;
        }
        let values = observations(day);
        if age < 60 {
            for (series, val) in samples.iter_mut().zip(values) {
                series.extend(val);
            }
        }
        if age >= window {
            continue;
        }
        first.get_or_insert(date);
        total_days += 1;
        let key = match unit {
            "week" => format!(
                "{:04}-W{:02}",
                date.iso_week().year(),
                date.iso_week().week()
            ),
            "month" => date.format("%Y-%m").to_string(),
            _ => date.to_string(),
        };
        let bucket = buckets.entry(key).or_default();
        bucket.first.get_or_insert(date);
        bucket.last = Some(date);
        for (series, val) in bucket.samples.iter_mut().zip(values) {
            series.extend(val);
        }
    }
    let mut baseline_60d = json!({});
    for (metric, series) in METRICS.iter().zip(&mut samples) {
        baseline_60d[metric] = baseline(series);
    }
    let points: Vec<_> = buckets.into_iter().map(|(key, bucket)| {
        let mut metrics = json!({});
        for (metric, series) in METRICS.iter().zip(bucket.samples) {
            if !series.is_empty() {
                metrics[metric] = json!({"mean":series.iter().sum::<f64>() / series.len() as f64,
                    "min":series.iter().copied().reduce(f64::min),"max":series.iter().copied().reduce(f64::max),"days":series.len()});
            }
        }
        json!({"bucket":key,"first_date":bucket.first.map(|date| date.to_string()),"last_date":bucket.last.map(|date| date.to_string()),"metrics":metrics})
    }).collect();
    Ok(
        json!({"range":range,"span":{"first_date":first.map(|date| date.to_string()),"last_date":last.map(|date| date.to_string()),"total_days":total_days,"bucket_unit":unit},"baseline_60d":baseline_60d,"points":points}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_ranges_and_baseline_use_distinct_observed_dates() {
        let end = NaiveDate::from_ymd_opt(2021, 1, 3).unwrap();
        let mut days = Vec::new();
        for age in [0, 4000, 3649, 365, 364, 90, 89, 60, 59, 30, 29, 1] {
            days.push(serde_json::from_value(json!({
                "date":(end - chrono::Duration::days(age)).to_string(),"summary":"",
                "sleep_minutes": if age == 59 { Some(240) } else if age == 0 { Some(480) } else { None },
                "steps":age,"vitals":{"spo2_pct":101.0,"resting_hr":60.0}
            })).unwrap());
        }
        for (range, count, unit) in [
            ("30d", 3, "day"),
            ("90d", 7, "day"),
            ("1y", 9, "week"),
            ("10y", 11, "month"),
            ("all", 12, "month"),
        ] {
            let result = trends(
                &days,
                TrendsRequest {
                    range: Some(range.into()),
                },
            )
            .unwrap();
            assert_eq!(result["span"]["total_days"], count);
            assert_eq!(result["span"]["bucket_unit"], unit);
            assert_eq!(
                result["baseline_60d"]["sleep_hours"],
                json!({"sample_count":2,"mean":6.0,"stddev":2.0,"p25":5.0,"p75":7.0})
            );
            assert_eq!(result["baseline_60d"]["steps"]["sample_count"], 5);
            assert_eq!(result["baseline_60d"]["spo2_pct"]["sample_count"], 0);
            let latest = result["points"].as_array().unwrap().last().unwrap();
            if unit == "week" {
                assert_eq!(latest["bucket"], "2020-W53");
                assert_eq!(
                    latest["metrics"]["steps"],
                    json!({"mean":0.5,"min":0.0,"max":1.0,"days":2})
                );
            } else if unit == "month" {
                assert_eq!(latest["bucket"], "2021-01");
                assert_eq!(latest["metrics"]["steps"]["days"], 2);
            } else {
                assert_eq!(latest["metrics"]["steps"]["mean"], 0.0);
            }
        }
    }
}
