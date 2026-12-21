use super::*;

fn identity(subject: &str) -> VerifiedIdentity {
    VerifiedIdentity {
        issuer: "issuer".into(),
        subject: subject.into(),
        email: Some("test@example.org".into()),
        verified: true,
        revocation_token: None,
    }
}

#[sqlx::test]
#[ignore = "requires disposable PostgreSQL"]
async fn ownership_and_merge(pool: PgPool) {
    let auth = Auth {
        pool: pool.clone(),
        origin: "https://youdo.example".into(),
        base_path: String::new(),
        development_login: false,
        legacy_key: None,
        providers: Arc::new(vec![
            Provider::test_provider("google"),
            Provider::test_provider("microsoft"),
            Provider::test_provider("apple"),
        ]),
    };
    let token = auth
        .session("google", "issuer", "one", None, Some(&identity("one")))
        .await
        .unwrap();
    let other = auth
        .session("microsoft", "issuer", "two", None, Some(&identity("two")))
        .await
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::COOKIE,
        format!("{SESSION}={token}").parse().unwrap(),
    );
    let current = auth
        .account(&CookieJar::from_headers(&headers))
        .await
        .unwrap()
        .unwrap();
    let methods = async || {
        methods(State(auth.clone()), Extension(current.clone()))
            .await
            .unwrap()
            .0
    };
    assert_eq!(methods().await["suggested"], true);
    let prepare = async |name: &str| {
        prepare(
            State(auth.clone()),
            Extension(current.clone()),
            headers.clone(),
            Path(name.to_owned()),
        )
        .await
    };
    assert!(prepare("google").await.is_err());
    let document = json!({"groups":[{"id":"g","name":"Family"}],"lists":[{"id":"l","name":"Shop","groupId":"g","sort":"manual"}],
        "tasks":[{"id":"t","title":"Buy coffee","listId":"l","due":"","selectedDate":"","repeat":"","priority":false,"notes":"","steps":[],"reminderDelivered":false}]});
    sqlx::query("UPDATE account_workspaces SET document=$1")
        .bind(document)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO list_shares(owner_id,list_id,email,expires_at) VALUES(2,'l','guest@example.org',now()+interval '1 hour')").execute(&pool).await.unwrap();
    let review = async |id: &str, version: Option<String>| {
        review(
            State(auth.clone()),
            Extension(current.clone()),
            headers.clone(),
            Json(serde_json::from_value(json!({"id":id,"version":version})).unwrap()),
        )
        .await
    };
    for (target, subject, remove) in [
        ("microsoft", "two", false),
        ("apple", "three", false),
        ("apple", "three", true),
    ] {
        let id = prepare(target).await.unwrap().0["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(review(&id, None).await.is_err());
        sqlx::query("UPDATE identity_links SET started=true WHERE id=$1")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            prove(&auth, id.clone(), "google", identity("wrong"))
                .await
                .is_err()
        );
        assert!(matches!(
            prove(&auth, id.clone(), "google", identity("one")).await,
            Ok(LoginDestination::Next(..))
        ));
        prove(&auth, id.clone(), target, identity(subject))
            .await
            .unwrap();
        assert!(
            prove(&auth, id.clone(), target, identity(subject))
                .await
                .is_err()
        );
        let preview = review(&id, None).await.unwrap().0;
        assert_eq!(preview["remove"], remove);
        assert!(review(&id, Some("stale".into())).await.is_err());
        for _ in 0..2 {
            let receipt = review(&id, Some(preview["version"].as_str().unwrap().into()))
                .await
                .unwrap();
            assert_eq!(receipt.0, preview);
        }
        assert!(review(&id, None).await.is_err());
    }
    assert_eq!(methods().await["methods"], json!(["google", "microsoft"]));
    let original = auth
        .account(&CookieJar::new().add(Cookie::new(SESSION, other)))
        .await
        .unwrap();
    assert!(original.is_none());
    let token = auth
        .session("microsoft", "issuer", "two", None, None)
        .await
        .unwrap();
    let account = auth
        .account(&CookieJar::new().add(Cookie::new(SESSION, token)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(account.id, current.id);
    assert_eq!(account.provider, "microsoft");
    let (workspace, list): (Value, String) = sqlx::query_as(
        "SELECT document,list_id FROM account_workspaces JOIN list_shares ON owner_id=account_id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_ne!(list, "l");
    assert_eq!(workspace["tasks"][1]["listId"], list);
    assert_eq!(
        workspace["lists"][1]["groupId"],
        workspace["groups"][0]["id"]
    );
}

#[sqlx::test]
#[ignore = "requires disposable PostgreSQL"]
async fn row_merge(pool: PgPool) {
    sqlx::query("UPDATE sync_deployment SET mode='rows'")
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let mut missing = identity("absent");
    missing.email = None;
    remember_email(&mut tx, "apple", &missing).await.unwrap();
    let keep = Auth::ensure_account(&mut tx, "apple", "issuer", "keep")
        .await
        .unwrap();
    let source = Auth::ensure_account(&mut tx, "google", "issuer", "source")
        .await
        .unwrap();
    let doc = json!({"groups":[{"id":"g","name":"source"}],"lists":[],"tasks":[]});
    crate::sync::replace(&mut tx, source, &doc, false)
        .await
        .unwrap();
    sqlx::query("UPDATE sync_deployment SET account_merges=false")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        merge::review(&mut tx, keep, Some(source), None)
            .await
            .is_err()
    );
    sqlx::query("UPDATE sync_deployment SET account_merges=true")
        .execute(&mut *tx)
        .await
        .unwrap();
    let preview = merge::review(&mut tx, keep, Some(source), None)
        .await
        .unwrap();
    merge::review(&mut tx, keep, Some(source), preview["version"].as_str())
        .await
        .unwrap();
    assert_eq!(crate::sync::assemble(&mut tx, keep).await.unwrap(), doc);
    tx.commit().await.unwrap();
}

#[test]
fn native_session_binding() {
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, "Bearer secret".parse().unwrap());
    assert_eq!(session_key(&headers).unwrap(), digest("secret"));
}
