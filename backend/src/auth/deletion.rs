use super::*;
use crate::oidc::VerifiedIdentity;
use subtle::ConstantTimeEq;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    id: String,
    claim: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeletionStatus {
    completed: bool,
    apple_revoked: Option<bool>,
}

const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;

fn require_supported_provider(provider: &str) -> ResultStatus<()> {
    match provider {
        "apple" | "microsoft" | "google" => Ok(()),
        _ => Err(NOT_FOUND),
    }
}

pub(super) async fn prepare(
    State(auth): State<Auth>,
    axum::Extension(account): axum::Extension<Account>,
) -> ResultStatus<Json<Receipt>> {
    require_supported_provider(&account.provider)?;
    auth.provider(&account.provider)?;
    let id = new_session()?;
    let claim = new_session()?;
    let mut tx = telemetry::begin(&auth.pool).await.map_err(unavailable)?;
    telemetry::client(
        "db.account.lock",
        sqlx::query("SELECT id FROM accounts WHERE id=$1 FOR UPDATE")
            .bind(account.id)
            .execute(&mut *tx),
    )
    .await
    .map_err(unavailable)?;
    telemetry::client(
        "db.deletion.cleanup",
        sqlx::query("DELETE FROM account_deletions WHERE expires_at<=now()").execute(&mut *tx),
    )
    .await
    .map_err(unavailable)?;
    let active: i64 = telemetry::client(
        "db.deletion.count",
        sqlx::query_scalar("SELECT count(*) FROM account_deletions WHERE account_id=$1")
            .bind(account.id)
            .fetch_one(&mut *tx),
    )
    .await
    .map_err(unavailable)?;
    if active >= 3 {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    telemetry::client("db.deletion.create", sqlx::query("INSERT INTO account_deletions(id,account_id,claim_hash,expires_at) VALUES ($1,$2,$3,now()+interval '10 minutes')")
        .bind(&id).bind(account.id).bind(digest(&claim).as_slice()).execute(&mut *tx)).await.map_err(unavailable)?;
    telemetry::client("db.commit", tx.commit())
        .await
        .map_err(unavailable)?;
    Ok(Json(Receipt { id, claim }))
}

pub(super) async fn begin(
    State(auth): State<Auth>,
    Path(id): Path<String>,
    jar: CookieJar,
) -> ResultStatus<impl IntoResponse> {
    let provider: String = telemetry::client(
        "db.deletion.provider",
        sqlx::query_scalar(
            "SELECT a.provider FROM account_deletions d JOIN account_identities a ON a.account_id=d.account_id
        WHERE d.id=$1 AND d.expires_at>now() AND NOT d.completed ORDER BY (a.provider='apple') DESC,a.provider LIMIT 1",
        )
        .bind(&id)
        .fetch_optional(&mut *telemetry::acquire(&auth.pool).await.map_err(unavailable)?),
    )
    .await
    .map_err(unavailable)?
    .ok_or(NOT_FOUND)?;
    require_supported_provider(&provider)?;
    super::start_login(State(auth), Path(provider), jar, LoginPurpose::Delete(id)).await
}

pub(super) async fn status(
    State(auth): State<Auth>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ResultStatus<Json<DeletionStatus>> {
    let raw = headers
        .get("x-youdo-deletion-claim")
        .and_then(|value| value.to_str().ok())
        .filter(|value| value.len() == 43)
        .ok_or(NOT_FOUND)?;
    let (claim, completed, apple_revoked): (Vec<u8>, bool, Option<bool>) =
        telemetry::client("db.deletion.lookup", sqlx::query_as("SELECT claim_hash,completed,apple_revoked FROM account_deletions WHERE id=$1 AND expires_at>now()")
            .bind(id).fetch_optional(&mut *telemetry::acquire(&auth.pool).await.map_err(unavailable)?)).await.map_err(unavailable)?.ok_or(NOT_FOUND)?;
    if !bool::from(claim.ct_eq(&digest(raw))) {
        return Err(NOT_FOUND);
    }
    Ok(Json(DeletionStatus {
        completed,
        apple_revoked,
    }))
}

pub(super) async fn apply(
    auth: &Auth,
    id: &str,
    provider: &Provider,
    identity: VerifiedIdentity,
) -> ResultStatus<()> {
    // Also reject attempts issued before a provider was excluded.
    require_supported_provider(provider.name)?;
    let mut tx = telemetry::begin(&auth.pool).await.map_err(unavailable)?;
    crate::sync::legacy_mode(&mut tx, true).await?;
    let account_id: i64 = telemetry::client(
        "db.deletion.lock",
        sqlx::query_scalar(
            "SELECT a.id FROM accounts a JOIN account_deletions d ON d.account_id=a.id
        JOIN account_identities i ON i.account_id=a.id
        WHERE d.id=$1 AND d.expires_at>now() AND NOT d.completed
        AND i.provider=$2 AND i.issuer=$3 AND i.subject=$4
        AND ($2='apple' OR NOT EXISTS (SELECT FROM account_identities WHERE account_id=a.id AND provider='apple'))
        FOR UPDATE OF a",
        )
        .bind(id)
        .bind(provider.name)
        .bind(identity.issuer)
        .bind(identity.subject)
        .fetch_optional(&mut *tx),
    )
    .await
    .map_err(unavailable)?
    .ok_or(StatusCode::UNAUTHORIZED)?;
    let apple_revoked = if provider.name == "apple" {
        Some(provider.revoke_apple_token(identity.revocation_token).await)
    } else {
        None
    };
    telemetry::client(
        "db.workspace.lock",
        sqlx::query("SELECT account_id FROM account_workspaces WHERE account_id=$1 FOR UPDATE")
            .bind(account_id)
            .execute(&mut *tx),
    )
    .await
    .map_err(unavailable)?;
    // The old singleton can still reference this account. Drop it only if this
    // account claimed it. The unclaimed singleton and other accounts stay intact.
    telemetry::client(
        "db.deletion.workspace",
        sqlx::query("DELETE FROM workspace WHERE claimed_by=$1")
            .bind(account_id)
            .execute(&mut *tx),
    )
    .await
    .map_err(unavailable)?;
    telemetry::client("db.deletion.complete", sqlx::query("UPDATE account_deletions SET completed=true,apple_revoked=$2,expires_at=now()+interval '1 day' WHERE id=$1")
        .bind(id).bind(apple_revoked).execute(&mut *tx)).await.map_err(unavailable)?;
    telemetry::client(
        "db.account.delete",
        sqlx::query("DELETE FROM accounts WHERE id=$1")
            .bind(account_id)
            .execute(&mut *tx),
    )
    .await
    .map_err(unavailable)?;
    telemetry::client("db.commit", tx.commit())
        .await
        .map_err(unavailable)?;
    Ok(())
}

#[cfg(test)]
mod tests;
