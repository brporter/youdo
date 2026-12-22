use super::*;
use serde_json::json;

#[test]
fn validate_import_limits() {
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
async fn maintenance_rotates_generation(pool: PgPool) {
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

    let generation = async || {
        sqlx::query_scalar::<_, uuid::Uuid>("SELECT generation FROM account_workspaces")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = generation().await;
    assert!(operate(&pool, "reset-generations").await.is_err());
    operate(&pool, "maintenance").await.unwrap();
    super::super::cleanup::run(&pool).await.unwrap();
    assert!(
        super::super::ensure_writable(&mut pool.acquire().await.unwrap())
            .await
            .is_err()
    );
    operate(&pool, "reset-generations").await.unwrap();
    assert_ne!(before, generation().await);
    operate(&pool, "resume").await.unwrap();
    super::super::ensure_writable(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
}

#[sqlx::test]
#[ignore = "requires disposable PostgreSQL"]
async fn replace_reorders_and_removes(pool: PgPool) {
    let mut tx = pool.begin().await.unwrap();
    let owner: i64 = sqlx::query_scalar("INSERT INTO accounts(provider,issuer,subject) VALUES ('google','test','owner') RETURNING id").fetch_one(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO account_workspaces(account_id) VALUES ($1)")
        .bind(owner)
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut data = json!({"groups":[{"id":"one","name":"One"},{"id":"two","name":"Two"},{"id":"three","name":"Three"}],"lists":[],"tasks":[]});
    replace(&mut tx, owner, &data).await.unwrap();
    let groups = data["groups"].as_array_mut().unwrap();
    groups.pop();
    groups.reverse();
    replace(&mut tx, owner, &data).await.unwrap();
    assert_eq!(repository::assemble(&mut tx, owner).await.unwrap(), data);
}
