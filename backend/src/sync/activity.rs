// One save can edit several fields. Keep mixed edits in the general update bucket.
use super::protocol::Kind;
use serde_json::{Map, Value};

pub(super) fn edit(kind: Kind, fields: &Map<String, Value>, before: &Value) -> &'static str {
    match kind {
        Kind::Group => "group_rename",
        Kind::List if fields.contains_key("sort") => "list_sort",
        Kind::List if fields.contains_key("groupId") => "list_move_group",
        Kind::List => "list_rename",
        Kind::Task => task(fields, before),
    }
}

fn task(fields: &Map<String, Value>, before: &Value) -> &'static str {
    if fields.is_empty() {
        return "task_update";
    }
    if let Some(time) = fields.get("completedAt") {
        return if time.is_null() {
            "task_reopen"
        } else {
            "task_complete"
        };
    }
    if fields.contains_key("listId") {
        return "task_move_list";
    }
    let mut changes = fields.keys().filter(|key| {
        !matches!(
            key.as_str(),
            "anchorDay" | "reminderDelivered" | "reminderDismissed"
        )
    });
    let first = changes.next();
    if changes.next().is_some() {
        return "task_update";
    }
    match first.map(String::as_str) {
        Some("title") => "task_rename",
        Some("notes") => "task_notes",
        Some("due") => "task_due",
        Some("repeat") => "task_recurrence",
        Some("priority") if fields["priority"] == true => "task_prioritize",
        Some("priority") => "task_unprioritize",
        Some("selectedDate") if fields["selectedDate"] == "" => "today_remove",
        Some("selectedDate") => "today_add",
        Some("reminder") => "reminder_set",
        Some("steps") => steps(&before["steps"], &fields["steps"]),
        None if fields.get("reminderDismissed").is_some_and(|v| *v == true) => "reminder_dismiss",
        None if fields.get("reminderDelivered").is_some_and(|v| *v == true) => "reminder_delivered",
        _ => "task_update",
    }
}

fn steps(old: &Value, new: &Value) -> &'static str {
    let (Some(old), Some(new)) = (old.as_array(), new.as_array()) else {
        return "step_edit";
    };
    if new.len() > old.len() {
        return "step_add";
    }
    if new.len() < old.len() {
        return "step_remove";
    }
    for (a, b) in old.iter().zip(new) {
        if a["id"] != b["id"] {
            return "step_reorder";
        }
        if a["done"] != b["done"] {
            return if b["done"] == true {
                "step_complete"
            } else {
                "step_reopen"
            };
        }
    }
    "step_edit"
}
