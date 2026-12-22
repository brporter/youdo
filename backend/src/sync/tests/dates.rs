use super::*;

#[test]
fn monthly_and_dst_rules() {
    let mut original = task("t7", "work");
    original["repeat"] = json!("monthly");
    original["due"] = json!("2024-01-31");
    original["reminder"] = json!(1706700600000_i64);
    let next = super::recurrence::successor(&original, "t8", 1706700600000, "America/Chicago")
        .unwrap()
        .unwrap();
    assert_eq!(next["due"], "2024-02-29");
    assert_eq!(next["anchorDay"], 31);
    original["repeat"] = json!("daily");
    original["due"] = json!("2024-03-09");
    let before = chrono::DateTime::parse_from_rfc3339("2024-03-09T02:30:00-06:00")
        .unwrap()
        .timestamp_millis();
    original["reminder"] = json!(before);
    let next = super::recurrence::successor(&original, "t8", before, "America/Chicago")
        .unwrap()
        .unwrap();
    let after = chrono::DateTime::parse_from_rfc3339("2024-03-10T03:30:00-05:00")
        .unwrap()
        .timestamp_millis();
    assert_eq!(next["reminder"], after);
}

#[test]
fn anchor_after_due_day() {
    let mut value = task("monthly", "inbox");
    value["repeat"] = json!("monthly");
    value["due"] = json!("2026-01-10");
    value["anchorDay"] = json!(20);
    let next = recurrence::successor(&value, "next", 0, "UTC")
        .unwrap()
        .unwrap();
    assert_eq!(next["due"], "2026-02-20");
}

#[test]
fn recurrence_edge_cases() {
    let mut value = task("repeat", "inbox");
    value["steps"] = json!([{"id":"check","title":"Check","done":true}]);
    value["anchorDay"] = json!(15);
    value["due"] = json!("2026-01-15");
    value["repeat"] = json!("monthly");
    let finish = chrono::DateTime::parse_from_rfc3339("2026-02-01T12:00:00Z")
        .unwrap()
        .timestamp_millis();
    let next = recurrence::successor(&value, "next", finish, "UTC")
        .unwrap()
        .unwrap();
    assert_eq!(next["due"], "2026-02-15");
    assert_eq!(next["steps"][0]["done"], false);
    value["due"] = json!("2026-01-30");
    value["repeat"] = json!("weekdays");
    assert_eq!(
        recurrence::successor(&value, "next", finish - 2 * 86_400_000, "UTC")
            .unwrap()
            .unwrap()["due"],
        "2026-02-02"
    );
    value["repeat"] = json!("weekly");
    assert_eq!(
        recurrence::successor(&value, "next", finish, "UTC")
            .unwrap()
            .unwrap()["due"],
        "2026-02-06"
    );
    value["repeat"] = json!("unknown");
    assert!(
        recurrence::successor(&value, "next", finish, "UTC")
            .unwrap()
            .is_none()
    );
    assert!(recurrence::successor(&value, "next", finish, "Unknown/Timezone").is_err());
    value["due"] = json!("impossible-date");
    assert!(recurrence::successor(&value, "next", finish, "UTC").is_err());
    value["completedAt"] = json!(finish);
    assert_eq!(
        recurrence::successor(&value, "next", finish, "UTC")
            .unwrap_err()
            .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}
