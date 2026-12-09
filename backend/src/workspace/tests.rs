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

#[test]
fn validation_checks_ids_relations_dates_and_nested_values() {
    let grouped = json!({"groups":[{"id":"g","name":"Group"}],
        "lists":[{"id":"l","name":"List","groupId":"g","sort":"priority"}],
        "tasks":[{"id":"t","title":"one","listId":"l","due":"","selectedDate":"",
        "repeat":"","reminder":0,"completedAt":null,"priority":false,"reminderDelivered":true,
        "successorId":"next","steps":[{"id":"s","title":"Step","done":false}],"notes":""}]});
    assert!(validate(&grouped));
    for (path, value) in [
        ("/groups/0/id", json!("")),
        ("/lists/0/id", json!("a".repeat(81))),
        ("/lists/0/id", json!("search")),
        ("/lists/0/groupId", json!("missing")),
        ("/lists/0/sort", json!("bad")),
        ("/groups/0/name", json!(" ")),
        ("/tasks/0/reminder", json!(8_640_000_000_000_001i64)),
        ("/tasks/0/title", json!(" ")),
        ("/tasks/0/selectedDate", json!("2001-02-29")),
        ("/tasks/0/listId", json!("missing")),
        ("/tasks/0/steps/0/title", json!(" ")),
        ("/tasks/0/successorId", json!("t")),
        ("/tasks/0/repeat", json!("weekly")),
        ("/tasks/0/priority", Value::Null),
    ] {
        let mut invalid = grouped.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(!validate(&invalid), "{path}");
    }
    for path in ["/tasks", "/lists", "/groups", "/tasks/0/steps"] {
        let mut invalid = grouped.clone();
        let items = invalid.pointer_mut(path).unwrap().as_array_mut().unwrap();
        items.push(items[0].clone());
        assert!(!validate(&invalid), "{path}");
    }
    assert!(!validate(&json!({})));
}

#[test]
fn workspace_contract_matches_browser() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/workspace-contract.json"
    ))
    .unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let mut workspace = fixture["base"].clone();
        *workspace
            .pointer_mut(case["path"].as_str().unwrap())
            .unwrap() = case["value"].clone();
        assert_eq!(
            validate(&workspace),
            case["valid"].as_bool().unwrap(),
            "{case}"
        );
    }
}
