use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use serde_json::json;

const LIMITS_MS: [u64; 9] = [1, 2, 5, 10, 25, 50, 100, 500, 1000];

#[derive(Default)]
struct Bucket {
    count: u64,
    duration: [u64; 10],
}

type Key = (String, &'static str, &'static str, String, u16);
type Counts = Mutex<BTreeMap<Key, Bucket>>;
static COUNTS: OnceLock<Counts> = OnceLock::new();

pub(crate) fn observe(template: &str, method: &str, status: u16, elapsed: Duration) {
    if std::env::var("YOUDO_SYNC_METRICS").as_deref() == Ok("1") {
        record(
            COUNTS.get_or_init(Mutex::default),
            template,
            method,
            status,
            elapsed,
        );
    }
}

fn record(counts: &Counts, template: &str, method: &str, status: u16, elapsed: Duration) {
    let (protocol, scope) = if template.starts_with("/api/v2/") {
        (
            "v2",
            if template.starts_with("/api/v2/shares/{share}") {
                "share"
            } else {
                "personal"
            },
        )
    } else if template.starts_with("/api/shares") || template.starts_with("/api/workspace") {
        (
            "v1",
            if template.starts_with("/api/shares") {
                "share"
            } else {
                "personal"
            },
        )
    } else {
        return;
    };
    let method = match method {
        "GET" | "HEAD" | "PATCH" | "PUT" | "POST" | "DELETE" => method,
        _ => "other",
    };
    let key = (
        template.to_owned(),
        protocol,
        scope,
        method.to_owned(),
        status,
    );
    let millis = elapsed.as_millis();
    let Ok(mut counts) = counts.lock() else {
        return;
    };
    let metric = counts.entry(key).or_default();
    metric.count += 1;
    let bucket = LIMITS_MS
        .iter()
        .position(|limit| millis <= u128::from(*limit))
        .unwrap_or(LIMITS_MS.len());
    metric.duration[bucket] += 1;
}

fn drain(counts: &Counts) -> BTreeMap<Key, Bucket> {
    let Ok(mut metrics) = counts.lock() else {
        return BTreeMap::new();
    };
    std::mem::take(&mut *metrics)
}

pub(super) fn flush() {
    flush_counts(&COUNTS);
}

fn flush_counts(counts: &OnceLock<Counts>) {
    let Some(metrics) = counts.get() else {
        return;
    };
    for ((route, protocol, scope, method, status), bucket) in drain(metrics) {
        eprintln!(
            "{}",
            json!({"event":"sync_requests","route":route,"protocol":protocol,
            "scope":scope,"method":method,"status":status,"count":bucket.count,
            "durationBoundsMs":LIMITS_MS,"durationCounts":bucket.duration})
        );
    }
}

#[cfg(test)]
mod tests;
