use super::*;

#[test]
fn insertion_at_an_empty_boundary_reserves_the_initial_slot() {
    assert_eq!(between(None, None).unwrap(), 1024);
    assert_eq!(between(Some(i64::MAX - 1), None).unwrap(), i64::MAX);
    assert_eq!(between(None, Some(i64::MIN + 1)).unwrap(), i64::MIN);
}

#[test]
fn large_acknowledgments_keep_the_full_affected_count() {
    let changes = (0..40)
        .map(|i| affected(Kind::Task, &i.to_string(), 7, false))
        .collect();
    let result = acknowledgment(Uuid::nil(), 7, changes, None, StatusCode::OK);
    assert_eq!(result.changed, 40);
    assert_eq!(result.response["affectedCount"], 40);
    assert_eq!(result.response["moreAffected"], true);
    assert_eq!(result.response["affected"].as_array().unwrap().len(), 32);
}

#[test]
fn edits_use_bounded_action_names() {
    use super::super::activity::edit;
    let before = json!({"steps":[{"id":"a","title":"old","done":false},{"id":"b","done":true}]});
    for (fields, expected) in [
        (json!({"completedAt":null}), "task_reopen"),
        (json!({"completedAt":1}), "task_complete"),
        (json!({"title":"private","due":""}), "task_update"),
        (json!({"title":"private"}), "task_rename"),
        (json!({"listId":"inbox"}), "task_move_list"),
        (json!({"notes":"private"}), "task_notes"),
        (json!({"due":"","anchorDay":1}), "task_due"),
        (json!({"repeat":"daily"}), "task_recurrence"),
        (json!({"priority":true}), "task_prioritize"),
        (json!({"priority":false}), "task_unprioritize"),
        (json!({"selectedDate":""}), "today_remove"),
        (json!({"selectedDate":"2026-01-01"}), "today_add"),
        (
            json!({"reminder":1,"reminderDelivered":false}),
            "reminder_set",
        ),
        (json!({"reminderDelivered":true}), "reminder_delivered"),
        (json!({"reminderDismissed":true}), "reminder_dismiss"),
        (json!({}), "task_update"),
        (json!({"steps":null}), "step_edit"),
        (json!({"steps":[]}), "step_remove"),
        (json!({"steps":[{}, {}, {}]}), "step_add"),
        (json!({"steps":[{"id":"b"},{"id":"a"}]}), "step_reorder"),
        (
            json!({"steps":[{"id":"a","done":true},{}]}),
            "step_complete",
        ),
        (
            json!({"steps":[{"id":"a","done":false},{"id":"b","done":false}]}),
            "step_reopen",
        ),
        (
            json!({"steps":[{"id":"a","done":false,"title":"new"},{"id":"b","done":true}]}),
            "step_edit",
        ),
    ] {
        assert_eq!(
            edit(Kind::Task, fields.as_object().unwrap(), &before),
            expected
        );
    }
    for (kind, fields, expected) in [
        (Kind::Group, json!({"name":"private"}), "group_rename"),
        (Kind::List, json!({"name":"private"}), "list_rename"),
        (Kind::List, json!({"sort":"manual"}), "list_sort"),
        (Kind::List, json!({"groupId":"private"}), "list_move_group"),
    ] {
        assert_eq!(edit(kind, fields.as_object().unwrap(), &before), expected);
    }
}
