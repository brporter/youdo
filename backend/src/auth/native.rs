use super::*;

fn valid_secret(value: &str) -> bool {
    URL_SAFE_NO_PAD
        .decode(value)
        .is_ok_and(|bytes| bytes.len() == 32)
}

#[derive(Deserialize)]
pub(super) struct Initiate {
    pub(super) challenge: String,
    pub(super) state: String,
}

impl Initiate {
    pub(super) fn validate(&self, provider: &str) -> ResultStatus<()> {
        if !matches!(provider, "apple" | "microsoft" | "google") {
            return Err(StatusCode::NOT_FOUND);
        }
        if !valid_secret(&self.challenge) || !valid_secret(&self.state) {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok(())
    }
}

pub(super) async fn begin(
    state: State<Auth>,
    path: Path<String>,
    jar: CookieJar,
    Query(parameters): Query<Initiate>,
) -> ResultStatus<impl IntoResponse> {
    parameters.validate(&path.0)?;
    super::start_login(state, path, jar, LoginPurpose::Native(parameters)).await
}

pub(super) async fn handoff(
    auth: &Auth,
    provider: &str,
    identity: &crate::oidc::VerifiedIdentity,
    challenge: String,
    state: String,
) -> ResultStatus<String> {
    telemetry::internal("native.handoff", async {
    let code = new_session()?;
    let mut tx = telemetry::begin(&auth.pool).await.map_err(unavailable)?;
    let account_id = Auth::ensure_account(&mut tx, provider, &identity.issuer, &identity.subject).await?;
    remember_email(&mut tx,provider,identity).await?;
    telemetry::client("db.native.cleanup_codes", sqlx::query("DELETE FROM native_login_codes WHERE expires_at<=now()")
        .execute(&mut *tx))
        .await
        .map_err(unavailable)?;
    telemetry::client("db.native.create_code", sqlx::query("INSERT INTO native_login_codes (code_hash, account_id, challenge, provider, expires_at) VALUES ($1,$2,$3,$4,now()+interval '1 minute')")
        .bind(digest(&code).as_slice()).bind(account_id).bind(challenge).bind(provider)
        .execute(&mut *tx)).await.map_err(unavailable)?;
    telemetry::client("db.commit", tx.commit()).await.map_err(unavailable)?;
    Ok(format!(
        "{}/auth/native/complete?code={code}&state={state}",
        auth.public_base()
    ))
    }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Exchange {
    code: String,
    verifier: String,
}

#[derive(Serialize)]
pub(super) struct Credential {
    token: String,
    account: Account,
}

pub(super) async fn exchange(
    State(auth): State<Auth>,
    Json(input): Json<Exchange>,
) -> ResultStatus<Json<Credential>> {
    if !valid_secret(&input.code) || !valid_secret(&input.verifier) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let challenge = URL_SAFE_NO_PAD.encode(digest(input.verifier));
    let mut tx = telemetry::begin(&auth.pool).await.map_err(unavailable)?;
    let account: Option<Account> = telemetry::client(
        "db.native.consume_code",
        sqlx::query_as(
            "WITH exchanged AS (
            DELETE FROM native_login_codes WHERE code_hash=$1 AND challenge=$2 AND expires_at>now()
            RETURNING account_id,provider
        ) SELECT a.id,coalesce(exchanged.provider,a.provider) AS provider FROM exchanged JOIN accounts a ON a.id=exchanged.account_id",
        )
        .bind(digest(input.code).as_slice())
        .bind(challenge)
        .fetch_optional(&mut *tx),
    )
    .await
    .map_err(unavailable)?;
    let Some(account) = account else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    issue(tx, account).await
}

async fn issue(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    account: Account,
) -> ResultStatus<Json<Credential>> {
    let token = new_session()?;
    telemetry::client(
        "db.native.cleanup_sessions",
        sqlx::query("DELETE FROM native_sessions WHERE expires_at<=now()").execute(&mut *tx),
    )
    .await
    .map_err(unavailable)?;
    telemetry::client("db.native.create_session", sqlx::query("INSERT INTO native_sessions (token_hash,account_id,provider,expires_at) VALUES ($1,$2,$3,now()+interval '7 days')")
        .bind(digest(&token).as_slice()).bind(account.id).bind(&account.provider).execute(&mut *tx)).await.map_err(unavailable)?;
    telemetry::client("db.commit", tx.commit())
        .await
        .map_err(unavailable)?;
    telemetry::action("sign_in");
    Ok(Json(Credential { token, account }))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .filter(|token| valid_secret(token))
}

pub(crate) async fn authenticate(
    State(auth): State<Auth>,
    mut req: Request,
    next: Next,
) -> ResultStatus<Response> {
    if req.headers().contains_key(header::AUTHORIZATION) {
        let headers = req.headers();
        let account = telemetry::internal("auth.native", async {
            if headers.contains_key(header::ORIGIN) || headers.contains_key(header::COOKIE) {
                return Err(StatusCode::FORBIDDEN);
            }
            let token = bearer(headers).ok_or(StatusCode::UNAUTHORIZED)?;
            let account: Account = telemetry::client("db.session.lookup", sqlx::query_as(
            "SELECT a.id,coalesce(s.provider,a.provider) AS provider FROM native_sessions s JOIN accounts a ON a.id=s.account_id
             WHERE s.token_hash=$1 AND s.expires_at>now()",
        )
        .bind(digest(token).as_slice())
        .fetch_optional(&mut *telemetry::acquire(&auth.pool).await.map_err(unavailable)?))
        .await
        .map_err(unavailable)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
            telemetry::local("auth.account_check", || check_account(headers, &account))?;
            Ok(account)
        })
        .await?;
        req.extensions_mut().insert(account);
        return Ok(next.run(req).await);
    }
    super::authenticate(State(auth), req, next).await
}

pub(super) async fn revoke(
    State(auth): State<Auth>,
    headers: HeaderMap,
) -> ResultStatus<StatusCode> {
    if headers.contains_key(header::ORIGIN) || headers.contains_key(header::COOKIE) {
        return Err(StatusCode::FORBIDDEN);
    }
    let token = bearer(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    telemetry::client(
        "db.native.delete_session",
        sqlx::query("DELETE FROM native_sessions WHERE token_hash=$1")
            .bind(digest(token).as_slice())
            .execute(&mut *telemetry::acquire(&auth.pool).await.map_err(unavailable)?),
    )
    .await
    .map_err(unavailable)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct Challenge {
    challenge: String,
}

#[derive(Deserialize)]
pub(super) struct Proof {
    nonce: String,
    verifier: String,
    proof: String,
}

pub(super) async fn challenge(
    State(auth): State<Auth>,
    Path(name): Path<String>,
    Json(input): Json<Challenge>,
) -> ResultStatus<Json<serde_json::Value>> {
    auth.provider(&name)?
        .ios_config()
        .ok_or(StatusCode::NOT_FOUND)?;
    if !valid_secret(&input.challenge) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let nonce = new_session()?;
    let mut tx = auth.pool.begin().await.map_err(unavailable)?;
    sqlx::query("SELECT pg_advisory_xact_lock(4655151207290295)")
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
    sqlx::query("DELETE FROM native_challenges WHERE expires_at<=now()")
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
    sqlx::query_scalar::<_, String>(
        "INSERT INTO native_challenges(nonce,provider,challenge)
        SELECT $1,$2,$3 WHERE (SELECT count(*) FROM native_challenges)<2000 RETURNING nonce",
    )
    .bind(&nonce)
    .bind(name)
    .bind(input.challenge)
    .fetch_optional(&mut *tx)
    .await
    .map_err(unavailable)?
    .ok_or(StatusCode::TOO_MANY_REQUESTS)?;
    tx.commit().await.map_err(unavailable)?;
    Ok(Json(serde_json::json!({"nonce":nonce})))
}

pub(super) async fn app_login(
    State(auth): State<Auth>,
    Path(name): Path<String>,
    Json(input): Json<Proof>,
) -> ResultStatus<Json<Credential>> {
    let provider = auth.provider(&name)?;
    provider.ios_config().ok_or(StatusCode::NOT_FOUND)?;
    let nonce:String=sqlx::query_scalar("DELETE FROM native_challenges WHERE nonce=$1 AND provider=$2 AND challenge=$3 AND expires_at>now() RETURNING nonce")
        .bind(input.nonce).bind(&name).bind(URL_SAFE_NO_PAD.encode(digest(input.verifier)))
        .fetch_optional(&auth.pool).await.map_err(unavailable)?.ok_or(StatusCode::UNAUTHORIZED)?;
    let identity = provider
        .verify_app(input.proof, nonce)
        .await
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let mut tx = auth.pool.begin().await.map_err(unavailable)?;
    let id = Auth::ensure_account(&mut tx, &name, &identity.issuer, &identity.subject).await?;
    remember_email(&mut tx, &name, &identity).await?;
    issue(tx, Account { id, provider: name }).await
}
