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
    assert_eq!(result.response["affectedCount"], 40);
    assert_eq!(result.response["moreAffected"], true);
    assert_eq!(result.response["affected"].as_array().unwrap().len(), 32);
}
