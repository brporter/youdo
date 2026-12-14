use super::*;

fn access() -> Access {
    Access {
        owner: 1,
        generation: Uuid::nil(),
        through: 5,
        floor: 3,
        list_id: None,
        incarnation: None,
    }
}

#[test]
fn cursor_rejects_wrong_actor_scope_generation_and_size() {
    let context = access();
    let cursor = Cursor::encode(1, None, &context);
    assert_eq!(Cursor::decode(&cursor, 1, None, &context).unwrap(), 5);
    assert_eq!(
        Cursor::decode(&"a".repeat(513), 1, None, &context)
            .unwrap_err()
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        Cursor::decode(&cursor, 2, None, &context)
            .unwrap_err()
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        Cursor::decode(&cursor, 1, Some(31), &context)
            .unwrap_err()
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        Cursor::decode(
            &cursor,
            1,
            None,
            &Access {
                generation: uuid().unwrap(),
                ..context
            }
        )
        .unwrap_err()
        .body["error"]["code"],
        "generation_changed"
    );
    assert_eq!(
        delta_value(Kind::Task, "missing", 5, false, None, None)
            .unwrap_err()
            .status,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn page_serialization_respects_both_byte_budgets(pool: PgPool) {
    let context = access();
    let mut db = pool.acquire().await.unwrap();
    let mut page = Traversal::new(&context, None, true).unwrap();
    page.page.changes.push(json!("a".repeat(PAGE_LIMIT)));
    assert_eq!(
        page.seal(&mut db).await.unwrap_err().status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    page.page.changes.clear();
    page.total = READ_LIMIT;
    assert_eq!(
        page.seal(&mut db).await.unwrap_err().status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[test]
fn rejects_bad_encodings_and_handles_unavailable_entropy() {
    let context = access();
    for invalid in ["not?base64".to_owned(), URL_SAFE_NO_PAD.encode("not JSON")] {
        assert_eq!(
            Cursor::decode(&invalid, 1, None, &context)
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
    }
    let unavailable = random_bytes::<16>(|_| Err(getrandom::Error::UNSUPPORTED)).unwrap_err();
    assert_eq!(unavailable.status, StatusCode::SERVICE_UNAVAILABLE);
}
