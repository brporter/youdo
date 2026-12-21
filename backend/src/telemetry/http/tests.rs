use super::*;

#[test]
fn templates_keep_labels_finite() {
    use Operation::*;
    let routes = [
        ("/api/v2/tasks/{id}", "PUT", TaskCreate, "v2"),
        (
            "/api/v2/shares/{share}/tasks/{id}",
            "PATCH",
            TaskUpdate,
            "v2",
        ),
        ("/api/v2/tasks/{id}", "HEAD", TaskRead, "v2"),
        ("/api/v2/tasks/{id}", "DELETE", TaskDelete, "v2"),
        ("/api/v2/lists/{id}", "PUT", ListCreate, "v2"),
        ("/api/v2/lists/{id}", "PATCH", ListUpdate, "v2"),
        ("/api/v2/lists/{id}", "GET", ListRead, "v2"),
        ("/api/v2/groups/{id}", "PUT", GroupCreate, "v2"),
        ("/api/v2/groups/{id}", "PATCH", GroupUpdate, "v2"),
        ("/api/v2/groups/{id}", "GET", GroupRead, "v2"),
        ("/api/shares", "POST", ListShare, "common"),
        ("/api/shares/accept", "POST", ShareAccept, "common"),
        ("/api/shares/{id}", "DELETE", ShareRevoke, "common"),
        (
            "/api/v2/shares/{share}/commands",
            "POST",
            CommandUnknown,
            "v2",
        ),
        ("/api/v2/shares/{share}/snapshot", "GET", SnapshotRead, "v2"),
        ("/api/v2/changes", "GET", ChangesRead, "v2"),
        ("/api/v2/pages/{token}", "GET", PageRead, "v2"),
        ("/api/v2/uploads", "POST", UploadStart, "v2"),
        (
            "/api/v2/uploads/{upload}/parts/{index}",
            "PUT",
            UploadPart,
            "v2",
        ),
        (
            "/api/v2/uploads/{upload}/commit",
            "POST",
            UploadCommit,
            "v2",
        ),
        ("/api/session", "GET", SessionRead, "common"),
        ("/auth/logout", "POST", AuthOther, "common"),
        ("unmatched_api", "TRACE", ApiOther, "common"),
    ];
    for (template, method, expected, protocol) in routes {
        let (op, p) = operation(template, method);
        assert_eq!((op.label(), p), (expected.label(), protocol));
    }
    for verb in [
        "GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "CONNECT", "TRACE",
    ] {
        assert_eq!(normalize_method(&verb.parse().unwrap()), verb);
    }
    for (path, expected) in [
        ("/api/private-1234", ("app", "unmatched_api")),
        ("/auth/private-1234", ("app", "unmatched_api")),
        ("/private-1234", ("other", "unmatched")),
    ] {
        assert_eq!(classify(None, path), expected);
        assert_eq!(classify(Some("/{*fallback}"), path), expected);
    }
    assert_eq!(classify(Some("/health"), "/health"), ("system", "/health"));
    assert_eq!(classify(Some("/"), "/"), ("static", "/"));
}
