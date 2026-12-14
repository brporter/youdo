use super::*;

#[test]
fn conversion_rejects_invalid_and_oversize_legacy_documents() {
    let invalid = json!({"tasks":[],"groups":[]});
    assert_eq!(
        validate(&invalid).unwrap_err().body["error"]["code"],
        "invalid_record"
    );
    let oversized = json!({"tasks":[],"lists":[],"groups":[{"id":"g1","name":"x".repeat(super::super::protocol::RECORD_LIMIT)}]});
    assert_eq!(
        validate(&oversized).unwrap_err().status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[sqlx::test]
#[ignore = "requires DATABASE_URL for a disposable PostgreSQL test database"]
async fn maintenance_checks_stale_and_changed_conversion_sources(pool: PgPool) {
    let actor: i64 = sqlx::query_scalar(
        "INSERT INTO accounts(provider,issuer,subject) VALUES('test','test','test') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO account_workspaces(account_id) VALUES($1)")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        operate(&pool, "convert")
            .await
            .unwrap_err()
            .to_string()
            .contains("maintenance")
    );
    assert!(
        operate(&pool, "nonsense")
            .await
            .unwrap_err()
            .to_string()
            .contains("expected sync")
    );
    assert!(
        convert_owner(&pool, actor, false, false)
            .await
            .unwrap_err()
            .to_string()
            .contains("maintenance")
    );
    operate(&pool, "maintenance").await.unwrap();
    assert!(
        operate(&pool, "rows")
            .await
            .unwrap_err()
            .to_string()
            .contains("unconverted")
    );
    assert!(
        operate(&pool, "verify")
            .await
            .unwrap_err()
            .to_string()
            .contains("not been converted")
    );
    sqlx::query("INSERT INTO list_shares(owner_id,list_id,email,expires_at) VALUES($1,'missing','user@example.invalid',now()+interval '1 day')")
        .bind(actor).execute(&pool).await.unwrap();
    assert!(
        operate(&pool, "convert")
            .await
            .unwrap_err()
            .to_string()
            .contains("stale list grant")
    );
    sqlx::query("DELETE FROM list_shares")
        .execute(&pool)
        .await
        .unwrap();
    operate(&pool, "convert").await.unwrap();
    sqlx::query("UPDATE account_workspaces SET revision=1 WHERE account_id=$1")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        operate(&pool, "verify")
            .await
            .unwrap_err()
            .to_string()
            .contains("source changed")
    );
    sqlx::query("UPDATE account_workspaces SET revision=0 WHERE account_id=$1")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO workspace_groups(owner_id,id,version,position,value) VALUES($1,'unexpected',0,1,'{\"id\":\"unexpected\",\"name\":\"Unexpected\"}')")
        .bind(actor).execute(&pool).await.unwrap();
    assert!(
        operate(&pool, "verify")
            .await
            .unwrap_err()
            .to_string()
            .contains("round trip differs")
    );
    sqlx::query("DELETE FROM workspace_groups")
        .execute(&pool)
        .await
        .unwrap();
    operate(&pool, "rows").await.unwrap();
    operate(&pool, "maintenance").await.unwrap();
    let before: uuid::Uuid =
        sqlx::query_scalar("SELECT generation FROM account_workspaces WHERE account_id=$1")
            .bind(actor)
            .fetch_one(&pool)
            .await
            .unwrap();
    operate(&pool, "reset-generations").await.unwrap();
    let after: uuid::Uuid =
        sqlx::query_scalar("SELECT generation FROM account_workspaces WHERE account_id=$1")
            .bind(actor)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_ne!(before, after);
    // Reopening row mode keeps its existing foreign key rather than attempting to recreate it.
    operate(&pool, "rows").await.unwrap();
}
