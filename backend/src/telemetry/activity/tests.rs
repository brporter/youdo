use super::*;

#[test]
fn outcomes() {
    for (status, expected) in [
        (StatusCode::PRECONDITION_FAILED, "conflict"),
        (StatusCode::BAD_REQUEST, "rejected"),
        (StatusCode::OK, "success"),
        (StatusCode::INTERNAL_SERVER_ERROR, "error"),
    ] {
        assert_eq!(result(status), expected);
    }
    let context = Context::new().with_value(Activity::start("task_create"));
    let _guard = context.clone().attach();
    action("task_reorder");
    let state = context.get::<Mutex<Activity>>().unwrap();
    for (count, outcome) in [(0, "noop"), (4, "success")] {
        committed(count);
        assert_eq!(state.lock().unwrap().outcome, Some(outcome));
    }
    replay();
    assert_eq!(state.lock().unwrap().outcome, Some("replayed"));
}

#[test]
fn browser_session_redirect_is_success() {
    assert_eq!(result(StatusCode::SEE_OTHER), "success");
}
