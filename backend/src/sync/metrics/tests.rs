use axum::http::StatusCode;

use super::*;

#[test]
fn buckets_use_route_and_verb() {
    let counts = Counts::default();
    let status = StatusCode::OK.as_u16();
    for (route, verb, protocol, scope, method) in [
        (
            "/api/v2/shares/{share}/snapshot",
            "HEAD",
            "v2",
            "share",
            "HEAD",
        ),
        ("/api/v2/tasks/{id}", "PUT", "v2", "personal", "PUT"),
        ("/api/v2/tasks/{id}", "OPTIONS", "v2", "personal", "other"),
        (
            "/api/v2/shares/{share}/tasks/{id}",
            "DELETE",
            "v2",
            "share",
            "DELETE",
        ),
    ] {
        record(&counts, route, verb, status, Duration::ZERO);
        let key = (route.to_owned(), protocol, scope, method.to_owned(), status);
        assert_eq!(counts.lock().unwrap()[&key].count, 1);
    }
    record(&counts, "/health", "GET", status, Duration::ZERO);
    assert_eq!(drain(&counts).len(), 4);
}

#[test]
fn buckets_aggregate_and_reset() {
    let metrics = OnceLock::new();
    flush_counts(&metrics);
    let counts = metrics.get_or_init(Counts::default);
    let route = "/api/v2/shares/{share}/snapshot";
    for millis in [1, 2, 2, 1001] {
        record(
            counts,
            route,
            "GET",
            StatusCode::OK.as_u16(),
            Duration::from_millis(millis),
        );
    }

    {
        let all = counts.lock().unwrap();
        let key = (
            route.to_owned(),
            "v2",
            "share",
            "GET".to_owned(),
            StatusCode::OK.as_u16(),
        );
        let bucket = &all[&key];
        assert_eq!(bucket.count, 4);
        assert_eq!(bucket.duration, [1, 2, 0, 0, 0, 0, 0, 0, 0, 1]);
    }
    flush_counts(&metrics);
    assert!(counts.lock().unwrap().is_empty());
}

#[test]
fn skips_poisoned_metrics() {
    let counts = Counts::default();
    assert!(
        std::panic::catch_unwind(|| {
            let _guard = counts.lock().unwrap();
            panic!("synthetic metrics writer failure");
        })
        .is_err()
    );
    record(
        &counts,
        "/api/v2/tasks/{id}",
        "PATCH",
        StatusCode::OK.as_u16(),
        Duration::from_millis(4),
    );
    assert!(drain(&counts).is_empty());
}
