use super::*;
use ring::signature::{ECDSA_P256_SHA256_FIXED, KeyPair, UnparsedPublicKey};
use std::sync::Arc;

fn load(pem: &str, app: &str) -> OidcResult<Signer> {
    let path = std::env::temp_dir().join(format!("youdo-apple-{}-{}.p8", std::process::id(), app));
    fs::File::create_new(&path).unwrap();
    fs::write(&path, pem).unwrap();
    let signer = Signer::load(
        Some("TESTTEAM01".into()),
        Some("TESTKEY001".into()),
        Some(path.display().to_string()),
        Some("web"),
        Some(app),
    );
    fs::remove_file(path).unwrap();
    signer?.ok_or("expected signing mode")
}

fn pem(bytes: &[u8]) -> String {
    pem_rfc7468::encode_string("PRIVATE KEY", pem_rfc7468::LineEnding::LF, bytes).unwrap()
}

#[test]
fn invalid_signing_settings() {
    assert!(load("bad", "web").is_err());
    assert!(load("bad", "invalid id").is_err());
    assert!(load("bad", "ios").is_err());
    assert!(load(&pem(b"bad"), "ios").is_err());
    assert!(identifier(Some("lowercase1".into()), "team").is_err());
    assert_eq!(
        signing_error(ring::error::Unspecified),
        "Apple client secret signing failed"
    );
}

fn check(signer: &Signer, secret: &ClientSecret, id: &str, now: i64) {
    let (input, sig) = secret.secret().rsplit_once('.').unwrap();
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, signer.key.public_key())
        .verify(input.as_bytes(), &URL_SAFE_NO_PAD.decode(sig).unwrap())
        .unwrap();
    let (header, claims) = input.split_once('.').unwrap();
    let decode = |part: &str| {
        serde_json::from_slice::<serde_json::Value>(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap()
    };
    assert_eq!(decode(header), json!({"alg":"ES256","kid":"TESTKEY001"}));
    assert_eq!(
        decode(claims),
        json!({"iss":"TESTTEAM01","sub":id,"aud":"https://appleid.apple.com","iat":now,"exp":now+300})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn coordinated_renewal() {
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
        .unwrap();
    let signer = Arc::new(load(&pem(key.as_ref()), "app").unwrap());
    let web = signer.cached("web", || 0).await.unwrap();
    let ios = signer.cached("app", || 100).await.unwrap();
    check(&signer, &web, "web", 0);
    check(&signer, &ios, "app", 100);
    assert_eq!(
        signer.cached("web", || 239).await.unwrap().secret(),
        web.secret()
    );

    let mut requests = tokio::task::JoinSet::new();
    for _ in 0..16 {
        let signer = signer.clone();
        requests.spawn(async move { signer.cached("web", || 240).await.unwrap() });
    }
    let renewed = requests.join_next().await.unwrap().unwrap();
    check(&signer, &renewed, "web", 240);
    while let Some(token) = requests.join_next().await {
        assert_eq!(token.unwrap().secret(), renewed.secret());
    }
    assert_eq!(
        signer.cached("app", || 240).await.unwrap().secret(),
        ios.secret()
    );
    check(
        &signer,
        &signer.cached("app", || 400).await.unwrap(),
        "app",
        400,
    );
    check(
        &signer,
        &signer.cached("web", || 20).await.unwrap(),
        "web",
        20,
    );
}
