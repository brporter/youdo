use super::*;

#[test]
fn strict_json_types() {
    assert_eq!(
        parse(br#"[-1,18446744073709551615,1.25,true,false,null,"one",{"n":3}]"#).unwrap(),
        json!([-1, u64::MAX, 1.25, true, false, null, "one", {"n":3}])
    );
    let bad = serde::de::value::BytesDeserializer::<serde::de::value::Error>::new(b"raw bytes");
    let error = Strict::deserialize(bad).err().unwrap();
    assert!(error.to_string().contains("JSON with unique object keys"));
}

#[test]
fn retryable_database_error() {
    let response = ApiError::from(sqlx::Error::PoolClosed).into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "5");
}

#[test]
fn invalid_header_precondition() {
    let mut headers = HeaderMap::new();
    headers.insert(header::IF_MATCH, HeaderValue::from_bytes(&[0xff]).unwrap());
    assert_eq!(
        if_match(&headers).unwrap_err().body["error"]["code"],
        "invalid_precondition"
    );
}
