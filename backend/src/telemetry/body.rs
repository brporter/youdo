use std::{
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};

use axum::{
    body::{Body, Bytes},
    extract::{FromRequest, Request, rejection::JsonRejection},
    response::{IntoResponse, Response},
};
use http_body::{Body as _, Frame, SizeHint};
use serde::{Serialize, de::DeserializeOwned};

// Delegate to Axum to retain its body limits and rejection responses.
#[derive(Debug)]
pub(crate) struct TracedJson<T>(pub(crate) T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for TracedJson<T> {
    type Rejection = JsonRejection;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        super::internal(
            "http.decode_json",
            axum::Json::<T>::from_request(req, state),
        )
        .await
        .map(|body| Self(body.0))
    }
}

impl<T: Serialize> IntoResponse for TracedJson<T> {
    fn into_response(self) -> Response {
        super::local("http.serialize_json", || axum::Json(self.0).into_response())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Size {
    Observed(u64),
    Hint(u64),
    Empty,
    Unknown(&'static str),
}

impl Size {
    pub(super) fn values(self) -> (Option<u64>, &'static str) {
        match self {
            Self::Observed(bytes) => (Some(bytes), "observed"),
            Self::Hint(bytes) => (Some(bytes), "exact_hint"),
            Self::Empty => (Some(0), "empty"),
            Self::Unknown(_) => (None, "unknown"),
        }
    }
}

pub(super) struct RequestSize {
    hint: Option<u64>,
    observed: Arc<Mutex<Option<Size>>>,
}

impl RequestSize {
    pub(super) fn wrap(body: Body) -> (Body, Self) {
        let hint = body.size_hint().exact();
        let observed = Arc::new(Mutex::new(None));
        let result = Self {
            hint,
            observed: observed.clone(),
        };
        if body.is_end_stream() {
            return (body, result);
        }
        let body = Monitor::wrap(body, move |size| {
            let size = match size {
                Size::Unknown("cancelled") => Size::Unknown("unread"),
                size => size,
            };
            *observed.lock().expect("body size") = Some(size);
        });
        (body, result)
    }

    pub(super) fn get(&self) -> Size {
        match *self.observed.lock().expect("body size") {
            Some(size @ Size::Observed(_)) => size,
            other => self
                .hint
                .map(Size::Hint)
                .or(other)
                .unwrap_or(Size::Unknown("unread")),
        }
    }
}

struct Monitor<F: FnOnce(Size)> {
    body: Body,
    bytes: Option<u64>,
    done: Option<F>,
}

impl<F: FnOnce(Size) + Send + Unpin + 'static> Monitor<F> {
    fn wrap(body: Body, done: F) -> Body {
        Body::new(Self {
            body,
            bytes: Some(0),
            done: Some(done),
        })
    }

    fn complete(&mut self) {
        let size = self
            .bytes
            .map(Size::Observed)
            .unwrap_or(Size::Unknown("overflow"));
        if let Some(done) = self.done.take() {
            done(size);
        }
    }
}

impl<F: FnOnce(Size)> Drop for Monitor<F> {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            done(Size::Unknown("cancelled"));
        }
    }
}

impl<F: FnOnce(Size) + Unpin + Send + 'static> http_body::Body for Monitor<F> {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let result = std::task::ready!(Pin::new(&mut self.body).poll_frame(cx));
        match &result {
            Some(Ok(frame)) => {
                if let Some(data) = frame.data_ref() {
                    self.bytes = self
                        .bytes
                        .and_then(|count| count.checked_add(data.len() as u64));
                }
                if self.body.is_end_stream() {
                    self.complete();
                }
            }
            Some(Err(_)) => {
                if let Some(done) = self.done.take() {
                    done(Size::Unknown("error"));
                }
            }
            None => self.complete(),
        }
        Poll::Ready(result)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

pub(super) fn response(
    body: Body,
    empty: bool,
    done: impl FnOnce(Size) + Send + Unpin + 'static,
) -> Body {
    if empty {
        done(Size::Empty);
    } else if let Some(bytes) = body.size_hint().exact() {
        done(Size::Hint(bytes));
    } else if body.is_end_stream() {
        done(Size::Observed(0));
    } else {
        return Monitor::wrap(body, done);
    }
    body
}

#[cfg(test)]
mod tests;
