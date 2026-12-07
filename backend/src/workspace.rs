use std::collections::HashSet;

use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document<'a> {
    #[serde(borrow)]
    tasks: Vec<Task<'a>>,
    #[serde(borrow)]
    lists: Vec<List<'a>>,
    #[serde(borrow)]
    groups: Vec<Named<'a>>,
}

#[derive(Deserialize)]
struct Named<'a> {
    id: &'a str,
    #[serde(borrow)]
    name: std::borrow::Cow<'a, str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct List<'a> {
    #[serde(flatten, borrow)]
    named: Named<'a>,
    group_id: &'a str,
    sort: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Task<'a> {
    id: &'a str,
    #[serde(borrow)]
    title: std::borrow::Cow<'a, str>,
    list_id: &'a str,
    due: &'a str,
    selected_date: &'a str,
    repeat: &'a str,
    reminder: Option<i64>,
    completed_at: Option<i64>,
    anchor_day: Option<u8>,
    successor_id: Option<&'a str>,
    #[serde(rename = "priority")]
    _priority: bool,
    #[serde(rename = "reminderDelivered")]
    _reminder_delivered: bool,
    #[serde(rename = "reminderDismissed")]
    _reminder_dismissed: Option<bool>,
    #[serde(rename = "notes", borrow)]
    _notes: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    steps: Vec<Step<'a>>,
}

#[derive(Deserialize)]
struct Step<'a> {
    id: &'a str,
    #[serde(borrow)]
    title: std::borrow::Cow<'a, str>,
    #[serde(rename = "done")]
    _done: bool,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
}

fn valid_date(date: &str) -> bool {
    date.is_empty()
        || (date.len() == 10
            && NaiveDate::parse_from_str(date, "%Y-%m-%d")
                .is_ok_and(|parsed| parsed.format("%Y-%m-%d").to_string() == date))
}

fn valid_timestamp(timestamp: Option<i64>) -> bool {
    timestamp.is_none_or(|value| (-8_640_000_000_000_000..=8_640_000_000_000_000).contains(&value))
}

fn unique<'a>(ids: impl Iterator<Item = &'a str>) -> Option<HashSet<&'a str>> {
    let mut collected = HashSet::new();
    for id in ids {
        if !valid_id(id) || !collected.insert(id) {
            return None;
        }
    }
    Some(collected)
}

// Store the original JSON after validation so older clients retain fields added by newer ones.
pub fn validate(value: &Value) -> bool {
    let Ok(document) = Document::deserialize(value) else {
        return false;
    };
    let Some(groups) = unique(document.groups.iter().map(|group| group.id)) else {
        return false;
    };
    let Some(lists) = unique(document.lists.iter().map(|list| list.named.id)) else {
        return false;
    };
    let reserved = [
        "today",
        "inbox",
        "upcoming",
        "priority",
        "completed",
        "search",
    ];
    document
        .groups
        .iter()
        .all(|group| !group.name.trim().is_empty())
        && document.lists.iter().all(|list| {
            !list.named.name.trim().is_empty()
                && !reserved.contains(&list.named.id)
                && (list.group_id.is_empty() || groups.contains(list.group_id))
                && matches!(list.sort, "manual" | "date" | "priority" | "title")
        })
        && unique(document.tasks.iter().map(|task| task.id)).is_some()
        && document.tasks.iter().all(|task| {
            !task.title.trim().is_empty()
                && (task.list_id == "inbox" || lists.contains(task.list_id))
                && valid_date(task.due)
                && valid_date(task.selected_date)
                && matches!(
                    task.repeat,
                    "" | "daily" | "weekdays" | "weekly" | "monthly"
                )
                && (task.repeat.is_empty() || !task.due.is_empty())
                && valid_timestamp(task.reminder)
                && valid_timestamp(task.completed_at)
                && task.anchor_day.is_none_or(|day| (1..=31).contains(&day))
                && task
                    .successor_id
                    .is_none_or(|id| valid_id(id) && id != task.id)
                && unique(task.steps.iter().map(|step| step.id)).is_some()
                && task.steps.iter().all(|step| !step.title.trim().is_empty())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_workspace_and_rejects_dangling_lists() {
        let mut value = json!({
            "groups": [],
            "lists": [{"id":"work","name":"Work","groupId":"","sort":"manual"}],
            "tasks": [{
                "id":"t-1","title":"Follow up","listId":"work","due":"2028-02-29",
                "selectedDate":"","repeat":"monthly","reminder":null,"completedAt":null,
                "anchorDay":29,"successorId":null,"priority":false,"reminderDelivered":false,
                "notes":"Remember the draft","steps":[{"id":"step-1","title":"Open draft","done":false}]
            }]
        });
        assert!(validate(&value));
        value["tasks"][0]["due"] = json!("2027-02-29");
        assert!(!validate(&value));
        value["tasks"][0]["due"] = json!("2028-02-29");
        value["lists"] = json!([]);
        assert!(!validate(&value));
    }
}
