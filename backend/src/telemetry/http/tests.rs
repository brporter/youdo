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
        ("/api/shares", "GET", ShareCatalog, "common"),
        ("/api/shares/accept", "POST", ShareAccept, "common"),
        ("/api/shares/{id}", "DELETE", ShareRevoke, "common"),
        ("/api/shares/{id}", "GET", SharedListRead, "v1"),
        ("/api/shares/{id}", "PUT", SharedListWrite, "v1"),
        ("/api/workspace", "GET", WorkspaceRead, "v1"),
        ("/api/workspace", "PUT", WorkspaceWrite, "v1"),
        ("/api/workspace/claim", "POST", WorkspaceClaim, "v1"),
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
        ("/api/v2/capabilities", "GET", CapabilitiesRead, "v2"),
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
    assert_eq!(
        classify(Some(AUTH_ROUTE), AUTH_ROUTE),
        ("telemetry", AUTH_ROUTE)
    );
    assert_eq!(classify(Some("/health"), "/health"), ("system", "/health"));
    assert_eq!(classify(Some("/"), "/"), ("static", "/"));
}

#[test]
fn legacy_hints_only_refine_authorized_legacy_writes() {
    use Operation::*;
    for (label, expected, shared) in [
        ("task_create", TaskCreate, true),
        ("task_update", TaskUpdate, true),
        ("task_delete", TaskDelete, true),
        ("batch_write", BatchWrite, true),
        ("list_create", ListCreate, false),
        ("list_update", ListUpdate, false),
        ("list_remove", ListRemove, false),
        ("group_create", GroupCreate, false),
        ("group_update", GroupUpdate, false),
        ("group_remove", GroupRemove, false),
    ] {
        for operation in [WorkspaceWrite, SharedListWrite, TaskUpdate] {
            let mut request = Request::new(axum::body::Body::empty());
            request
                .headers_mut()
                .insert(OPERATION_HEADER, HeaderValue::from_static(label));
            let slot = Slot(Arc::new(Mutex::new((operation, "server"))));
            request.extensions_mut().insert(slot.clone());
            allow_legacy_hint(&request);
            let (actual, source) = *slot.0.lock().unwrap();
            let accepted = operation == WorkspaceWrite || (operation == SharedListWrite && shared);
            assert_eq!(
                (actual.label(), source),
                if accepted {
                    (expected.label(), "client_hint")
                } else {
                    (operation.label(), "server")
                }
            );
        }
    }
    let mut headers = HeaderMap::new();
    assert!(hint(&headers, true).is_none());
    headers.append(OPERATION_HEADER, HeaderValue::from_static("task_create"));
    headers.append(OPERATION_HEADER, HeaderValue::from_static("task_create"));
    assert!(hint(&headers, true).is_none());
    headers.insert(OPERATION_HEADER, HeaderValue::from_static("unknown"));
    assert!(hint(&headers, true).is_none());
}
