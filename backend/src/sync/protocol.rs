use axum::{
    Json,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error as _, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value, json};
use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Presence {
    Present,
    Deleted,
}

impl From<bool> for Presence {
    fn from(deleted: bool) -> Self {
        if deleted {
            Self::Deleted
        } else {
            Self::Present
        }
    }
}

pub(super) const GENERATION: &str = "x-youdo-generation";
pub(super) const MUTATION: &str = "idempotency-key";
pub(super) const RECORD_LIMIT: usize = 1_500_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Group,
    List,
    Task,
}

impl Kind {
    pub(super) const ALL: [Self; 3] = [Self::Group, Self::List, Self::Task];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Group => "group",
            Self::List => "list",
            Self::Task => "task",
        }
    }

    pub(super) fn collection(self) -> &'static str {
        match self {
            Self::Group => "groups",
            Self::List => "lists",
            Self::Task => "tasks",
        }
    }

    pub(super) fn table(self) -> &'static str {
        match self {
            Self::Group => "workspace_groups",
            Self::List => "workspace_lists",
            Self::Task => "workspace_tasks",
        }
    }
}

#[derive(Debug)]
pub(super) struct ApiError {
    pub(super) status: StatusCode,
    pub(super) body: Value,
}

pub(super) type Result<T> = std::result::Result<T, ApiError>;

impl ApiError {
    pub(super) fn new(status: StatusCode, code: &'static str) -> Self {
        Self {
            status,
            body: json!({"error":{"code":code}}),
        }
    }

    pub(super) fn invalid() -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request")
    }

    pub(super) fn unavailable() -> Self {
        Self::new(StatusCode::NOT_FOUND, "unavailable")
    }

    pub(super) fn structural() -> Self {
        Self::new(StatusCode::CONFLICT, "structural_conflict")
    }

    pub(super) fn version(kind: Kind, id: &str, version: i64, presence: Presence) -> Self {
        Self {
            status: StatusCode::PRECONDITION_FAILED,
            body: json!({"error":{"code":if presence == Presence::Deleted {"deleted"} else {"version_conflict"},
                "kind":kind, "id":id, "currentVersion":version.to_string()}}),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (self.status, Json(self.body)).into_response();
        if self.status == StatusCode::SERVICE_UNAVAILABLE {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
        }
        response
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        // PostgreSQL details can contain record values and identifiers.
        eprintln!(
            "Item sync database failure ({})",
            error
                .as_database_error()
                .and_then(|error| error.code())
                .as_deref()
                .unwrap_or("connection")
        );
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable")
    }
}

pub(super) fn counter(text: &str) -> Option<i64> {
    if text.is_empty()
        || !text.bytes().all(|byte| byte.is_ascii_digit())
        || (text.len() > 1 && text.starts_with('0'))
    {
        return None;
    }
    text.parse().ok()
}

pub(super) fn one_header(headers: &HeaderMap, name: &HeaderName) -> Result<Option<String>> {
    let mut values = headers.get_all(name).iter();
    let first = values.next().map(|value| value.to_str().map(str::to_owned));
    if values.next().is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_precondition",
        ));
    }
    first
        .transpose()
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_precondition"))
}

pub(super) fn required_header(headers: &HeaderMap, name: &HeaderName) -> Result<String> {
    one_header(headers, name)?
        .ok_or_else(|| ApiError::new(StatusCode::PRECONDITION_REQUIRED, "precondition_required"))
}

pub(super) fn if_match(headers: &HeaderMap) -> Result<i64> {
    let tag = required_header(headers, &header::IF_MATCH)?;
    tag.strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .and_then(counter)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid_precondition"))
}

pub(super) fn etag(version: i64) -> String {
    format!("\"{version}\"")
}

pub(super) fn json_response(status: StatusCode, value: Value, tag: Option<&str>) -> Response {
    let mut response =
        crate::telemetry::local("sync.serialize", || (status, Json(value)).into_response());
    if let Some(tag) = tag {
        response.headers_mut().insert(
            header::ETAG,
            HeaderValue::from_str(tag).expect("generated ETag"),
        );
    }
    response
}

// serde_json's default Value deserializer keeps the last occurrence of an object key.
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct StrictVisitor;
        impl<'de> Visitor<'de> for StrictVisitor {
            type Value = Strict;
            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("JSON with unique object keys")
            }
            fn visit_bool<E: serde::de::Error>(
                self,
                value: bool,
            ) -> std::result::Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_i64<E: serde::de::Error>(self, value: i64) -> std::result::Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> std::result::Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, value: f64) -> std::result::Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> std::result::Result<Strict, E> {
                Ok(Strict(value.into()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<Strict, E> {
                Ok(Strict(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut input: A,
            ) -> std::result::Result<Strict, A::Error> {
                let mut values = Vec::new();
                while let Some(Strict(value)) = input.next_element()? {
                    values.push(value);
                }
                Ok(Strict(Value::Array(values)))
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut input: A,
            ) -> std::result::Result<Strict, A::Error> {
                let mut values = Map::new();
                while let Some((name, Strict(value))) = input.next_entry::<String, Strict>()? {
                    if values.insert(name, value).is_some() {
                        return Err(A::Error::custom("duplicate object key"));
                    }
                }
                Ok(Strict(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(StrictVisitor)
    }
}

pub(super) fn parse(body: &[u8]) -> Result<Value> {
    crate::telemetry::local("sync.parse", || serde_json::from_slice::<Strict>(body))
        .map(|Strict(value)| value)
        .map_err(|_| ApiError::invalid())
}

#[cfg(test)]
mod tests;
