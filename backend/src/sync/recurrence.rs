use chrono::{DateTime, Datelike, Days, LocalResult, NaiveDate, TimeDelta, TimeZone, Utc, Weekday};
use chrono_tz::Tz;
use serde_json::{Value, json};

use super::protocol::{ApiError, Result};
use axum::http::StatusCode;

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_recurrence")
}

fn monthly(boundary: NaiveDate, anchor: u32) -> Option<NaiveDate> {
    (1..=anchor)
        .rev()
        .find_map(|day| NaiveDate::from_ymd_opt(boundary.year(), boundary.month(), day))
}

fn next_date(rule: &str, due: NaiveDate, finished: NaiveDate, anchor: u32) -> Option<NaiveDate> {
    let boundary = due.max(finished);
    match rule {
        "daily" => boundary.succ_opt(),
        "weekdays" => {
            let mut next = boundary.succ_opt()?;
            while matches!(next.weekday(), Weekday::Sat | Weekday::Sun) {
                next = next.succ_opt()?;
            }
            Some(next)
        }
        "weekly" => due.checked_add_days(Days::new(
            (((boundary - due).num_days() / 7 + 1) * 7) as u64,
        )),
        "monthly" => {
            let candidate = monthly(boundary, anchor)?;
            // The first repeat must fall after the original due month.
            if candidate > boundary
                && (boundary.year(), boundary.month()) != (due.year(), due.month())
            {
                return Some(candidate);
            }
            let month = NaiveDate::from_ymd_opt(boundary.year(), boundary.month(), 1)?
                .checked_add_months(chrono::Months::new(1))?;
            monthly(month, anchor)
        }
        _ => None,
    }
    .filter(|date| (0..=9999).contains(&date.year()))
}

fn shift_reminder(zone: Tz, reminder: i64, days: i64) -> Option<i64> {
    let original = DateTime::<Utc>::from_timestamp_millis(reminder)?.with_timezone(&zone);
    let mut local = original
        .naive_local()
        .checked_add_signed(TimeDelta::try_days(days)?)?;
    // For a skipped clock hour shift by the offset change, preserving the minute and second.
    if matches!(zone.from_local_datetime(&local), LocalResult::None) {
        let gap = chrono_tz::GapInfo::new(&local, &zone)?;
        let (_, before) = gap.begin?;
        let after = gap.end?;
        use chrono::Offset;
        let seconds = after.offset().fix().local_minus_utc() - before.fix().local_minus_utc();
        local = local.checked_add_signed(TimeDelta::seconds(i64::from(seconds)))?;
    }
    zone.from_local_datetime(&local)
        .earliest()
        .map(|time| time.timestamp_millis())
}

pub(super) fn successor(
    task: &Value,
    id: &str,
    completed_at: i64,
    time_zone: &str,
) -> Result<Option<Value>> {
    let rule = task["repeat"]
        .as_str()
        .filter(|rule| !rule.is_empty())
        .ok_or_else(invalid)?;
    if !task["completedAt"].is_null() || !task["successorId"].is_null() {
        return Err(invalid());
    }
    let zone: Tz = time_zone.parse().map_err(|_| invalid())?;
    let finished = DateTime::<Utc>::from_timestamp_millis(completed_at)
        .ok_or_else(invalid)?
        .with_timezone(&zone);
    let due = NaiveDate::parse_from_str(task["due"].as_str().ok_or_else(invalid)?, "%Y-%m-%d")
        .map_err(|_| invalid())?;
    let anchor = task["anchorDay"]
        .as_u64()
        .map_or_else(|| due.day(), |day| day as u32);
    let Some(next) = next_date(rule, due, finished.date_naive(), anchor) else {
        return Ok(None);
    };
    let mut new = task.clone();
    new["id"] = json!(id);
    new["due"] = json!(next.format("%Y-%m-%d").to_string());
    new["anchorDay"] = json!(anchor);
    new["selectedDate"] = json!("");
    new["completedAt"] = Value::Null;
    new["successorId"] = Value::Null;
    new["reminderDelivered"] = json!(false);
    new.as_object_mut()
        .expect("validated task")
        .remove("reminderDismissed");
    new["reminder"] = json!(
        task["reminder"]
            .as_i64()
            .and_then(|reminder| shift_reminder(zone, reminder, (next - due).num_days()))
    );
    for step in new["steps"].as_array_mut().expect("validated task steps") {
        step["done"] = json!(false);
    }
    Ok(Some(new))
}
