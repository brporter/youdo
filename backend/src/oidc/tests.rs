use super::*;

#[test]
fn common_authority_uses_guid_and_restricts_key_issuers() {
    let tenant = "9188040d-6c67-4c5b-b112-36a304b66dad";
    let token = format!(
        "header.{}.signature",
        URL_SAFE_NO_PAD.encode(json!({"tid": tenant}).to_string())
    );
    let issuer = microsoft_issuer(&token, "https://login.microsoftonline.com/common/v2.0").unwrap();
    assert_eq!(issuer, format!("{MS_HOST}/{tenant}/v2.0"));
    assert!(
        microsoft_issuer(
            &token,
            "https://login.microsoftonline.com/organizations/v2.0"
        )
        .is_err()
    );
    let selected = microsoft_keys(
        &json!({"keys":[{"issuer":MS_TEMPLATE},{"issuer":"https://other"},{"kid":"unscoped"}]}),
        &issuer,
    )
    .unwrap();
    assert_eq!(selected["keys"].as_array().unwrap().len(), 1);
}
