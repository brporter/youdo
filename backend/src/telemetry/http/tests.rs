use super::*;

#[test]
fn templates_keep_labels_finite() {
    use Operation::*;
    let routes = [
        ("/api/v2/live", "GET", LiveSocket),
        ("/api/v2/wait", "GET", LiveWait),
        ("/api/v2/shares", "GET", ShareCatalog),
        ("/api/v2/commands", "POST", CommandUnknown),
        ("/api/v2/snapshot", "GET", SnapshotRead),
        ("/api/v2/shares/{share}/changes", "GET", ChangesRead),
        ("/api/v2/shares/{share}/pages/{token}", "GET", PageRead),
        ("/api/v2/tasks/{id}", "PUT", TaskCreate),
        ("/api/v2/shares/{share}/tasks/{id}", "PATCH", TaskUpdate),
        ("/api/v2/tasks/{id}", "HEAD", TaskRead),
        ("/api/v2/tasks/{id}", "DELETE", TaskDelete),
        ("/api/v2/lists/{id}", "PUT", ListCreate),
        ("/api/v2/lists/{id}", "PATCH", ListUpdate),
        ("/api/v2/lists/{id}", "GET", ListRead),
        ("/api/v2/groups/{id}", "PUT", GroupCreate),
        ("/api/v2/groups/{id}", "PATCH", GroupUpdate),
        ("/api/v2/groups/{id}", "GET", GroupRead),
        ("/api/shares", "POST", ListShare),
        ("/api/shares/accept", "POST", ShareAccept),
        ("/api/shares/{id}", "DELETE", ShareRevoke),
        ("/api/v2/shares/{share}/commands", "POST", CommandUnknown),
        ("/api/v2/shares/{share}/snapshot", "GET", SnapshotRead),
        ("/api/v2/changes", "GET", ChangesRead),
        ("/api/v2/pages/{token}", "GET", PageRead),
        ("/api/v2/uploads", "POST", UploadStart),
        ("/api/v2/uploads/{upload}/parts/{index}", "PUT", UploadPart),
        ("/api/v2/uploads/{upload}/commit", "POST", UploadCommit),
        ("/api/session", "GET", SessionRead),
        ("/auth/logout", "POST", AuthOther),
        ("unmatched_api", "TRACE", ApiOther),
    ];
    for (template, method, expected) in routes {
        assert_eq!(operation(template, method).label(), expected.label());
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
