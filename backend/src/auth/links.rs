use super::*;
use crate::oidc::VerifiedIdentity;
use serde_json::{Value, json};

fn session_key(headers: &HeaderMap) -> ResultStatus<Vec<u8>> {
    let jar = CookieJar::from_headers(headers);
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| jar.get(SESSION).map(Cookie::value))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(digest(token).to_vec())
}

pub(super) async fn methods(
    State(auth): State<Auth>,
    Extension(account): Extension<Account>,
) -> ResultStatus<Json<Value>> {
    let methods: Vec<String> = sqlx::query_scalar(
        "SELECT provider FROM account_identities WHERE account_id=$1 ORDER BY provider",
    )
    .bind(account.id)
    .fetch_all(&auth.pool)
    .await
    .map_err(unavailable)?;
    // Suggestions never grant access or disclose the matching account.
    let suggested:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM account_identities a JOIN account_identities b
        ON lower(a.email)=lower(b.email) AND a.account_id<>b.account_id
        WHERE a.account_id=$1 AND a.verified AND b.verified AND a.email NOT ILIKE '%@privaterelay.appleid.com')")
        .bind(account.id).fetch_one(&auth.pool).await.map_err(unavailable)?;
    Ok(Json(json!({"methods":methods,"suggested":suggested})))
}

pub(super) async fn prepare(
    State(auth): State<Auth>,
    Extension(account): Extension<Account>,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> ResultStatus<Json<Value>> {
    auth.provider(&account.provider)?;
    auth.provider(&target)?;
    if target == account.provider {
        return Err(StatusCode::CONFLICT);
    }
    let id = new_session()?;
    let key = session_key(&headers)?;
    sqlx::query("DELETE FROM identity_links WHERE expires_at<=now() OR session_hash=$1")
        .bind(&key)
        .execute(&auth.pool)
        .await
        .map_err(unavailable)?;
    sqlx::query("INSERT INTO identity_links(id,account_id,session_hash,current_provider,target) VALUES($1,$2,$3,$4,$5)")
        .bind(&id).bind(account.id).bind(key).bind(account.provider).bind(target).execute(&auth.pool).await.map_err(unavailable)?;
    Ok(Json(json!({"id":id})))
}

pub(super) async fn begin(
    State(auth): State<Auth>,
    Path(id): Path<String>,
    jar: CookieJar,
) -> ResultStatus<impl IntoResponse> {
    let current:String=sqlx::query_scalar("UPDATE identity_links SET started=true WHERE id=$1 AND NOT started AND expires_at>now() RETURNING current_provider")
        .bind(&id).fetch_optional(&auth.pool).await.map_err(unavailable)?.ok_or(StatusCode::NOT_FOUND)?;
    start_login(State(auth), Path(current), jar, LoginPurpose::Link(id)).await
}

pub(super) async fn prove(
    auth: &Auth,
    id: String,
    provider: &str,
    identity: VerifiedIdentity,
) -> ResultStatus<LoginDestination> {
    // The second provider starts only in the browser that proved the first.
    let target:Option<String>=sqlx::query_scalar("UPDATE identity_links l SET confirmed=true FROM account_identities i
        WHERE l.id=$1 AND l.started AND NOT l.confirmed AND l.expires_at>now() AND l.account_id=i.account_id
        AND l.current_provider=$2 AND i.provider=$2 AND i.issuer=$3 AND i.subject=$4 RETURNING l.target")
        .bind(&id).bind(provider).bind(&identity.issuer).bind(&identity.subject).fetch_optional(&auth.pool).await.map_err(unavailable)?;
    if let Some(target) = target {
        return Ok(LoginDestination::Next(id, target));
    }
    sqlx::query_scalar::<_,String>("UPDATE identity_links SET issuer=$3,subject=$4,email=$5,verified=$6
        WHERE id=$1 AND confirmed AND target=$2 AND expires_at>now() AND subject IS NULL RETURNING id")
        .bind(id).bind(provider).bind(identity.issuer).bind(identity.subject).bind(identity.email).bind(identity.verified)
        .fetch_optional(&auth.pool).await.map_err(unavailable)?.ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(LoginDestination::Native(format!(
        "{}/auth/link/complete",
        auth.public_base()
    )))
}

#[derive(Deserialize)]
pub(super) struct Review {
    id: String,
    version: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Link {
    target: String,
    issuer: String,
    subject: String,
    email: Option<String>,
    verified: bool,
}

pub(super) async fn review(
    State(auth): State<Auth>,
    Extension(account): Extension<Account>,
    headers: HeaderMap,
    Json(input): Json<Review>,
) -> ResultStatus<Json<Value>> {
    let mut tx = auth.pool.begin().await.map_err(unavailable)?;
    let key = session_key(&headers)?;
    if let Some(version) = &input.version {
        let previous: Option<Value> = sqlx::query_scalar(
            "SELECT result FROM sign_in_receipts WHERE id=$1 AND account_id=$2
             AND session_hash=$3 AND result->>'version'=$4 AND expires_at>now()",
        )
        .bind(&input.id)
        .bind(account.id)
        .bind(&key)
        .bind(version)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?;
        if let Some(result) = previous {
            return Ok(Json(result));
        }
    }
    let link:Link=sqlx::query_as("SELECT target,issuer,subject,email,verified FROM identity_links
        WHERE id=$1 AND account_id=$2 AND session_hash=$3 AND expires_at>now() AND subject IS NOT NULL FOR UPDATE")
        .bind(&input.id).bind(account.id).bind(&key).fetch_optional(&mut *tx).await.map_err(unavailable)?.ok_or(StatusCode::NOT_FOUND)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(&link.subject)
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
    let owner:Option<i64>=sqlx::query_scalar("SELECT account_id FROM account_identities WHERE provider=$1 AND issuer=$2 AND subject=$3 FOR UPDATE")
        .bind(&link.target).bind(&link.issuer).bind(&link.subject).fetch_optional(&mut *tx).await.map_err(unavailable)?;
    let remove = owner == Some(account.id);
    let source = owner.filter(|_| !remove);
    let mut result = merge::review(&mut tx, account.id, source, input.version.as_deref()).await?;
    result["target"] = json!(link.target);
    result["remove"] = json!(remove);
    if input.version.is_none() {
        return Ok(Json(result));
    }
    if remove {
        sqlx::query("DELETE FROM account_identities WHERE account_id=$1 AND provider=$2")
            .bind(account.id)
            .bind(&link.target)
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        sqlx::query("UPDATE accounts a SET provider=i.provider,issuer=i.issuer,subject=i.subject FROM account_identities i
            WHERE a.id=$1 AND i.account_id=a.id AND i.provider=$2")
            .bind(account.id).bind(account.provider).execute(&mut *tx).await.map_err(unavailable)?;
    } else if owner.is_none() {
        sqlx::query("INSERT INTO account_identities(account_id,provider,issuer,subject,email,verified) VALUES($1,$2,$3,$4,$5,$6)")
            .bind(account.id).bind(link.target).bind(link.issuer).bind(link.subject).bind(link.email).bind(link.verified)
            .execute(&mut *tx).await.map_err(unavailable)?;
    }
    // Preserve only the initiating session, which has just reauthenticated.
    for query in [
        "DELETE FROM native_login_codes WHERE account_id=$1",
        "DELETE FROM identity_links WHERE account_id=$1",
        "DELETE FROM sessions WHERE account_id=$1 AND token_hash<>$2",
        "DELETE FROM native_sessions WHERE account_id=$1 AND token_hash<>$2",
    ] {
        let mut statement = sqlx::query(query).bind(account.id);
        if query.contains("$2") {
            statement = statement.bind(&key);
        }
        statement.execute(&mut *tx).await.map_err(unavailable)?;
    }
    sqlx::query("DELETE FROM sign_in_receipts WHERE expires_at<=now()")
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
    sqlx::query(
        "INSERT INTO sign_in_receipts(id,account_id,session_hash,result) VALUES($1,$2,$3,$4)",
    )
    .bind(input.id)
    .bind(account.id)
    .bind(key)
    .bind(&result)
    .execute(&mut *tx)
    .await
    .map_err(unavailable)?;
    tx.commit().await.map_err(unavailable)?;
    Ok(Json(result))
}

#[cfg(test)]
mod tests;
