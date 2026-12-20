use crate::telemetry;
use std::{
    env,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use openidconnect::{
    AsyncHttpClient, AuthType, AuthorizationCode, ClientId, ClientSecret, CsrfToken,
    EndpointMaybeSet, EndpointNotSet, EndpointSet, HttpRequest, IssuerUrl, Nonce,
    OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, TokenResponse,
    core::{CoreAuthenticationFlow, CoreClient, CoreJwsSigningAlgorithm, CoreProviderMetadata},
};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use uuid::Uuid;

// Discovery performs two HTTP requests inside the provider library.
struct Discovery<'a>(&'a reqwest::Client);

impl<'a> AsyncHttpClient<'a> for Discovery<'_> {
    type Error = <reqwest::Client as AsyncHttpClient<'a>>::Error;
    type Future = <reqwest::Client as AsyncHttpClient<'a>>::Future;

    fn call(&'a self, request: HttpRequest) -> Self::Future {
        let name = if request
            .uri()
            .path()
            .ends_with("/.well-known/openid-configuration")
        {
            "oidc.discovery"
        } else {
            "oidc.keys"
        };
        Box::pin(telemetry::client(name, self.0.call(request)))
    }
}

type Client = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;
type OidcResult<T> = Result<T, &'static str>;

const MS_HOST: &str = "https://login.microsoftonline.com";
const MS_TEMPLATE: &str = "https://login.microsoftonline.com/{tenantid}/v2.0";

pub struct Authorization {
    pub url: String,
    pub state: String,
    pub nonce: String,
    pub verifier: Option<String>,
}

pub struct VerifiedIdentity {
    pub issuer: String,
    pub subject: String,
    pub email: Option<String>,
    pub verified: bool,
    pub revocation_token: Option<AppleRevocationToken>,
}

pub enum AppleRevocationToken {
    Access(String),
    Refresh(String),
}

struct Metadata {
    provider: CoreProviderMetadata,
    microsoft_keys: Option<Value>,
    refreshed: Instant,
}

enum LoginAudience {
    Browser,
    AppleApp,
    GoogleApp,
    MicrosoftApp,
}

pub struct Provider {
    pub name: &'static str,
    issuer: String,
    tenant_template: bool,
    id: ClientId,
    secret: ClientSecret,
    redirect: RedirectUrl,
    http: reqwest::Client,
    metadata: Mutex<Option<Metadata>>,
    apple_revocation_url: String,
    ios_id: Option<ClientId>,
    ios_secret: Option<ClientSecret>,
}

impl Provider {
    pub fn from_env(name: &'static str, origin: &str) -> OidcResult<Option<Self>> {
        let prefix = format!("YOUDO_{}", name.to_uppercase());
        let id = env::var(format!("{prefix}_CLIENT_ID"))
            .ok()
            .filter(|s| !s.is_empty());
        let secret = env::var(format!("{prefix}_CLIENT_SECRET"))
            .ok()
            .filter(|s| !s.is_empty());
        let mut configured = Self::configured(
            name,
            origin,
            id,
            secret,
            env::var("YOUDO_MICROSOFT_TENANT").ok(),
        )?;
        if let Some(provider) = configured.as_mut() {
            provider.ios_id = env::var(format!("{prefix}_IOS_CLIENT_ID"))
                .ok()
                .filter(|s| !s.is_empty())
                .map(ClientId::new);
            provider.ios_secret = env::var(format!("{prefix}_IOS_CLIENT_SECRET"))
                .ok()
                .filter(|s| !s.is_empty())
                .map(ClientSecret::new);
            if name == "apple" && provider.ios_id.is_some() != provider.ios_secret.is_some() {
                return Err("Apple iOS requires both client ID and secret");
            }
            if name == "microsoft"
                && provider
                    .ios_id
                    .as_ref()
                    .is_some_and(|id| id != &provider.id)
            {
                return Err("Microsoft iOS must use the same registration as web");
            }
        }
        Ok(configured)
    }

    pub(crate) fn ios_config(&self) -> Option<Value> {
        self.ios_id.as_ref().map(|id| json!({"provider":self.name,"client":id.as_str(),"server":self.id.as_str(),"issuer":self.issuer}))
    }

    #[cfg(test)]
    pub(crate) fn test_provider(name: &'static str) -> Self {
        Self::configured(
            name,
            "https://youdo.test",
            Some("test-client".into()),
            Some("test-secret".into()),
            None,
        )
        .unwrap()
        .unwrap()
    }

    fn configured(
        name: &'static str,
        origin: &str,
        id: Option<String>,
        secret: Option<String>,
        tenant: Option<String>,
    ) -> OidcResult<Option<Self>> {
        let (id, secret) = match (id, secret) {
            (None, None) => return Ok(None),
            (Some(id), Some(secret)) => (id, secret),
            _ => return Err("provider requires both a client ID and a client secret"),
        };
        let (issuer, tenant_template) = match name {
            "microsoft" => {
                let tenant = tenant.unwrap_or_else(|| "common".into());
                let flexible = matches!(tenant.as_str(), "common" | "consumers" | "organizations");
                if !flexible && !valid_tenant(&tenant) {
                    return Err(
                        "Microsoft authority must be common, consumers, organizations or a tenant GUID",
                    );
                }
                (format!("{MS_HOST}/{tenant}/v2.0"), flexible)
            }
            "google" => ("https://accounts.google.com".into(), false),
            "apple" => ("https://appleid.apple.com".into(), false),
            _ => return Err("unknown provider"),
        };
        let redirect = RedirectUrl::new(format!("{origin}/auth/{name}/callback"))
            .map_err(|_| "invalid callback URL")?;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| "could not configure provider HTTP client")?;
        Ok(Some(Self {
            name,
            issuer,
            tenant_template,
            id: ClientId::new(id),
            secret: ClientSecret::new(secret),
            redirect,
            http,
            metadata: Mutex::new(None),
            ios_id: None,
            ios_secret: None,
            apple_revocation_url: "https://appleid.apple.com/auth/revoke".into(),
        }))
    }

    async fn discovery_json(&self, url: &str) -> OidcResult<Value> {
        self.http
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| "provider metadata unavailable")?
            .json()
            .await
            .map_err(|_| "invalid provider metadata")
    }

    async fn metadata(&self) -> OidcResult<(CoreProviderMetadata, Option<Value>)> {
        let mut cached = telemetry::internal("oidc.metadata_lock", async {
            Ok::<_, &'static str>(self.metadata.lock().await)
        })
        .await?;
        if let Some(entry) = cached
            .as_ref()
            .filter(|entry| entry.refreshed.elapsed() < Duration::from_secs(300))
        {
            return Ok((entry.provider.clone(), entry.microsoft_keys.clone()));
        }
        let issuer = IssuerUrl::new(self.issuer.clone()).map_err(|_| "invalid issuer")?;
        let (provider, microsoft_keys) = if self.name == "microsoft" {
            let mut document = telemetry::client(
                "oidc.discovery",
                self.discovery_json(&format!("{}/.well-known/openid-configuration", self.issuer)),
            )
            .await?;
            let expected = if self.tenant_template {
                MS_TEMPLATE
            } else {
                &self.issuer
            };
            if document["issuer"].as_str() != Some(expected) {
                return Err("unexpected Microsoft discovery issuer");
            }
            document["issuer"] = json!(self.issuer);
            let provider: CoreProviderMetadata =
                serde_json::from_value(document).map_err(|_| "invalid Microsoft metadata")?;
            let keys = telemetry::client(
                "oidc.keys",
                self.discovery_json(provider.jwks_uri().as_str()),
            )
            .await?;
            (provider, Some(keys))
        } else {
            let provider = CoreProviderMetadata::discover_async(issuer, &Discovery(&self.http))
                .await
                .map_err(|_| "provider discovery failed")?;
            (provider, None)
        };
        *cached = Some(Metadata {
            provider: provider.clone(),
            microsoft_keys: microsoft_keys.clone(),
            refreshed: Instant::now(),
        });
        Ok((provider, microsoft_keys))
    }

    fn client(&self, metadata: CoreProviderMetadata, exchange: bool) -> Client {
        CoreClient::from_provider_metadata(
            metadata,
            self.id.clone(),
            exchange.then(|| self.secret.clone()),
        )
        .set_auth_type(AuthType::RequestBody)
        .set_redirect_uri(self.redirect.clone())
    }

    pub async fn authorize(&self, reauthenticate: bool) -> OidcResult<Authorization> {
        let (metadata, _) = self.metadata().await?;
        let client = self.client(metadata, false);
        let mut request = client.authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        );
        request = request.add_scope(openidconnect::Scope::new("email".into()));
        if reauthenticate && self.name == "google" {
            request = request
                .add_extra_param("prompt", "select_account")
                .add_extra_param("max_age", "0");
        }
        let verifier = if self.name == "apple" {
            // Apple does not advertise PKCE. Bind its confidential-client flow
            // to the browser and ID token with the same one-time state and nonce.
            request = request.add_extra_param("response_mode", "form_post");
            None
        } else {
            let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
            request = request.set_pkce_challenge(challenge);
            Some(verifier.secret().to_owned())
        };
        if reauthenticate && self.name == "microsoft" {
            request = request.add_extra_param("prompt", "login");
        }
        let (url, state, nonce) = request.url();
        Ok(Authorization {
            url: url.into(),
            state: state.secret().to_owned(),
            nonce: nonce.secret().to_owned(),
            verifier,
        })
    }

    pub async fn verify(
        &self,
        code: String,
        nonce: String,
        verifier: Option<String>,
        deleting: bool,
    ) -> OidcResult<VerifiedIdentity> {
        let (metadata, keys) = self.metadata().await?;
        let exchange_client = self.client(metadata.clone(), true);
        let mut request = exchange_client
            .exchange_code(AuthorizationCode::new(code))
            .map_err(|_| "provider lacks a token endpoint")?;
        if let Some(verifier) = verifier {
            request = request.set_pkce_verifier(PkceCodeVerifier::new(verifier));
        }
        let response = telemetry::client("oidc.exchange", request.request_async(&self.http))
            .await
            .map_err(|_| "code exchange failed")?;
        telemetry::local("oidc.verify", || {
            let token = response.id_token().ok_or("provider returned no ID token")?;
            let revocation_token =
                (deleting && self.name == "apple").then(|| match response.refresh_token() {
                    Some(token) => AppleRevocationToken::Refresh(token.secret().to_owned()),
                    None => {
                        AppleRevocationToken::Access(response.access_token().secret().to_owned())
                    }
                });
            self.validate_token(
                token,
                metadata,
                keys,
                nonce,
                LoginAudience::Browser,
                revocation_token,
            )
        })
    }

    pub(crate) async fn verify_app(
        &self,
        proof: String,
        nonce: String,
    ) -> OidcResult<VerifiedIdentity> {
        let (metadata, keys) = self.metadata().await?;
        let (token, flow) = match self.name {
            "apple" => {
                // Native codes use the bundle ID and have no redirect URI.
                let client = CoreClient::from_provider_metadata(
                    metadata.clone(),
                    self.ios_id.clone().ok_or("missing iOS client")?,
                    self.ios_secret.clone(),
                )
                .set_auth_type(AuthType::RequestBody);
                let response = client
                    .exchange_code(AuthorizationCode::new(proof))
                    .map_err(|_| "missing endpoint")?
                    .request_async(&self.http)
                    .await
                    .map_err(|_| "invalid Apple code")?;
                (
                    response.id_token().ok_or("missing Apple ID token")?.clone(),
                    LoginAudience::AppleApp,
                )
            }
            "google" => (
                proof.parse().map_err(|_| "invalid Google token")?,
                LoginAudience::GoogleApp,
            ),
            _ => (
                proof.parse().map_err(|_| "invalid Microsoft token")?,
                LoginAudience::MicrosoftApp,
            ),
        };
        self.validate_token(&token, metadata, keys, nonce, flow, None)
    }

    fn validate_token(
        &self,
        token: &openidconnect::core::CoreIdToken,
        metadata: CoreProviderMetadata,
        keys: Option<Value>,
        nonce: String,
        flow: LoginAudience,
        revocation_token: Option<AppleRevocationToken>,
    ) -> OidcResult<VerifiedIdentity> {
        let metadata = if let Some(keys) = keys {
            let issuer = if self.tenant_template {
                microsoft_issuer(&token.to_string(), &self.issuer)?
            } else {
                self.issuer.clone()
            };
            let keys = microsoft_keys(&keys, &issuer)?;
            metadata
                .set_issuer(IssuerUrl::new(issuer).map_err(|_| "invalid tenant issuer")?)
                .set_jwks(
                    serde_json::from_value(keys).map_err(|_| "invalid Microsoft signing keys")?,
                )
        } else {
            metadata
        };
        let metadata = metadata.set_id_token_signing_alg_values_supported(vec![
            CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
        ]);
        let audience = if matches!(flow, LoginAudience::AppleApp) {
            self.ios_id.clone().ok_or("missing iOS client")?
        } else {
            self.id.clone()
        };
        let client = CoreClient::from_provider_metadata(metadata, audience, None);
        let claims = token
            .claims(&client.id_token_verifier(), &Nonce::new(nonce))
            .map_err(|_| "ID token verification failed")?;
        if claims.subject().as_str().is_empty() {
            return Err("ID token has an empty subject");
        }
        if matches!(flow, LoginAudience::GoogleApp)
            && claims.authorized_party() != self.ios_id.as_ref()
        {
            return Err("wrong Google presenter");
        }
        Ok(VerifiedIdentity {
            issuer: claims.issuer().as_str().to_owned(),
            email: claims.email().map(|value| value.as_str().to_owned()),
            verified: claims.email_verified().unwrap_or_default(),
            subject: claims.subject().as_str().to_owned(),
            revocation_token,
        })
    }

    pub async fn revoke_apple_token(&self, token: Option<AppleRevocationToken>) -> bool {
        let (kind, value) = match token {
            Some(AppleRevocationToken::Access(value)) => ("access_token", value),
            Some(AppleRevocationToken::Refresh(value)) => ("refresh_token", value),
            None => return false,
        };
        telemetry::client("oidc.revoke", async {
            self.http
                .post(&self.apple_revocation_url)
                .timeout(Duration::from_secs(5))
                .form(&[
                    ("client_id", self.id.as_str()),
                    ("client_secret", self.secret.secret()),
                    ("token", value.as_str()),
                    ("token_type_hint", kind),
                ])
                .send()
                .await
                .map_err(|_| ())?
                .status()
                .is_success()
                .then_some(())
                .ok_or(())
        })
        .await
        .is_ok()
    }
}

fn valid_tenant(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| id.hyphenated().to_string() == value)
}

fn microsoft_issuer(token: &str, authority: &str) -> OidcResult<String> {
    // This claim selects verification inputs only. The OIDC verifier validates
    // the signed token against the resulting exact issuer and trusted keys.
    let payload = token.split('.').nth(1).ok_or("missing JWT payload")?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| "invalid JWT payload")?;
    let claims: Value = serde_json::from_slice(&bytes).map_err(|_| "invalid JWT claims")?;
    let tenant = claims["tid"]
        .as_str()
        .filter(|tid| valid_tenant(tid))
        .ok_or("invalid tenant ID")?;
    let consumer = tenant == "9188040d-6c67-4c5b-b112-36a304b66dad";
    if (authority.ends_with("/consumers/v2.0") && !consumer)
        || (authority.ends_with("/organizations/v2.0") && consumer)
    {
        return Err("tenant excluded by configured authority");
    }
    Ok(MS_TEMPLATE.replace("{tenantid}", tenant))
}

fn microsoft_keys(keys: &Value, issuer: &str) -> OidcResult<Value> {
    let keys = keys["keys"].as_array().ok_or("invalid Microsoft keys")?;
    let matching: Vec<_> = keys.iter().filter(|key| {
        matches!(key["issuer"].as_str(), Some(value) if value == issuer || value == MS_TEMPLATE)
    }).collect();
    Ok(json!({ "keys": matching }))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod flow_tests;
