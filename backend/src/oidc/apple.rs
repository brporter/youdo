use super::{ClientId, ClientSecret, OidcResult, URL_SAFE_NO_PAD, json};
use base64::Engine;
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use std::{collections::HashMap, fs};
use tokio::sync::Mutex;

pub(super) const ISSUER: &str = "https://appleid.apple.com";
const LIFETIME: i64 = 300;
const REFRESH_MARGIN: i64 = 60;
const ID_LENGTH: usize = 10;

struct Token {
    issued: i64,
    secret: ClientSecret,
}

pub(super) struct Signer {
    team: String,
    kid: String,
    key: EcdsaKeyPair,
    cache: Mutex<HashMap<String, Token>>,
}

fn identifier(value: Option<String>, setting: &'static str) -> OidcResult<String> {
    value
        .filter(|id| {
            id.len() == ID_LENGTH
                && id
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
        .ok_or(setting)
}

fn client_id<'a>(id: Option<&'a str>, setting: &'static str) -> OidcResult<&'a str> {
    id.filter(|s| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    })
    .ok_or(setting)
}

fn signing_error(_: ring::error::Unspecified) -> &'static str {
    const MESSAGE: &str = "Apple client secret signing failed";
    tracing::error!("{MESSAGE}");
    MESSAGE
}

impl Signer {
    pub(super) fn load(
        team: Option<String>,
        kid: Option<String>,
        path: Option<String>,
        web: Option<&str>,
        app: Option<&str>,
    ) -> OidcResult<Option<Self>> {
        if team.is_none() && kid.is_none() && path.is_none() {
            return Ok(None);
        }

        let team = identifier(team, "missing or invalid YOUDO_APPLE_TEAM_ID")?;
        let kid = identifier(kid, "missing or invalid YOUDO_APPLE_KEY_ID")?;
        let path = path.ok_or("missing YOUDO_APPLE_PRIVATE_KEY_PATH")?;
        let web = client_id(web, "missing or invalid YOUDO_APPLE_CLIENT_ID")?;
        let app = client_id(app, "missing or invalid YOUDO_APPLE_IOS_CLIENT_ID")?;
        if web == app {
            return Err("YOUDO_APPLE_IOS_CLIENT_ID must differ from YOUDO_APPLE_CLIENT_ID");
        }

        let pem = fs::read(path).map_err(|_| "cannot read YOUDO_APPLE_PRIVATE_KEY_PATH")?;
        let (_, der) =
            pem_rfc7468::decode_vec(&pem).map_err(|_| "invalid Apple private key PEM")?;
        let key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new())
                .map_err(|_| "expected a P-256 Apple private key")?;
        Ok(Some(Self {
            team,
            kid,
            key,
            cache: Mutex::default(),
        }))
    }

    pub(super) async fn secret(&self, id: &ClientId) -> OidcResult<ClientSecret> {
        self.cached(id.as_str(), || {
            time::OffsetDateTime::now_utc().unix_timestamp()
        })
        .await
    }

    async fn cached(&self, id: &str, clock: impl FnOnce() -> i64) -> OidcResult<ClientSecret> {
        // Read the clock after waiting so concurrent exchanges share one renewal.
        let mut cache = self.cache.lock().await;
        let now = clock();
        if let Some(token) = cache.get(id)
            && (token.issued..token.issued + LIFETIME - REFRESH_MARGIN).contains(&now)
        {
            return Ok(token.secret.clone());
        }

        let header = json!({"alg":"ES256", "kid":self.kid});
        let claims =
            json!({"iss":self.team, "sub":id, "aud":ISSUER, "iat":now, "exp":now + LIFETIME});
        let encode = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let input = format!("{}.{}", encode(header), encode(claims));
        let signature = self
            .key
            .sign(&SystemRandom::new(), input.as_bytes())
            .map_err(signing_error)?;
        let secret = ClientSecret::new(format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature)));
        cache.insert(
            id.to_owned(),
            Token {
                issued: now,
                secret: secret.clone(),
            },
        );
        Ok(secret)
    }
}

#[cfg(test)]
mod tests;
