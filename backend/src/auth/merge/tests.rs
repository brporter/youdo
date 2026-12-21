use super::*;

#[test]
fn reject_unsafe_merge() {
    let empty = json!({"groups":[],"lists":[],"tasks":[]});
    for (name, status) in [
        ("".into(), StatusCode::CONFLICT),
        (
            "x".repeat(crate::WORKSPACE_LIMIT),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ] {
        let mut doc = empty.clone();
        doc["groups"] = json!([{"id":"g","name":name}]);
        assert_eq!(
            combine(&mut doc, empty.clone(), &HashSet::new()),
            Err(status)
        );
    }
}

#[test]
fn preserve_recurrence_and_copies() {
    let task = json!({"id":"one","title":"call","listId":"inbox","selectedDate":"","due":"","priority":false,"notes":"","repeat":"","steps":[],"reminderDelivered":false});
    let mut left = json!({"tasks":[task],"groups":[],"lists":[]});
    let mut right = left.clone();
    right["tasks"][0]["title"] = json!("another call");
    let mut predecessor = task.clone();
    predecessor["id"] = json!("zero");
    predecessor["successorId"] = json!("one");
    right["tasks"].as_array_mut().unwrap().push(predecessor);
    combine(&mut left, right, &HashSet::new()).unwrap();
    assert_eq!(left["tasks"][2]["successorId"], left["tasks"][1]["id"]);
    assert_ne!(left["tasks"][1]["id"], "one");
    combine(
        &mut left,
        json!({"tasks":[task],"groups":[],"lists":[]}),
        &HashSet::new(),
    )
    .unwrap();
    assert_eq!(left["tasks"].as_array().unwrap().len(), 3);
}
