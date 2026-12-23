use super::*;
use std::{collections::VecDeque, io};

#[derive(Clone, Copy, PartialEq, Eq)]
enum EndSignal {
    Pending,
    Complete,
}

struct Frames {
    frames: VecDeque<Result<Frame<Bytes>, io::Error>>,
    end: EndSignal,
}

impl http_body::Body for Frames {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        Poll::Ready(self.frames.pop_front())
    }

    fn is_end_stream(&self) -> bool {
        self.end == EndSignal::Complete && self.frames.is_empty()
    }
}

fn stream(frames: Vec<Result<Frame<Bytes>, io::Error>>, end: EndSignal) -> Body {
    Body::new(Frames {
        frames: frames.into(),
        end,
    })
}

#[tokio::test]
async fn preserve_body_frames() {
    for end in [EndSignal::Pending, EndSignal::Complete] {
        let frames = stream(
            vec![
                Ok(Frame::data(Bytes::from_static("é".as_bytes()))),
                Ok(Frame::trailers(Default::default())),
            ],
            end,
        );
        let (mut body, size) = RequestSize::wrap(frames);
        assert!(matches!(size.get(), Size::Unknown("unread")));
        let data = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(data.into_data().unwrap(), "é");
        let trailer = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
            .await
            .unwrap()
            .unwrap();
        assert!(trailer.is_trailers());
        assert_eq!(body.is_end_stream(), end == EndSignal::Complete);
        assert!(
            std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
                .await
                .is_none()
        );
        assert!(matches!(size.get(), Size::Observed(2)));
    }
    let (mut body, size) = RequestSize::wrap(stream(
        vec![Err(io::Error::other("test"))],
        EndSignal::Pending,
    ));
    assert!(
        std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
            .await
            .unwrap()
            .is_err()
    );
    assert!(matches!(size.get(), Size::Unknown("error")));

    let (body, size) = RequestSize::wrap(stream(vec![], EndSignal::Pending));
    drop(body);
    assert!(matches!(size.get(), Size::Unknown("unread")));
    let (body, size) = RequestSize::wrap(Body::from("partial"));
    assert_eq!(body.size_hint().exact(), Some(7));
    drop(body);
    assert!(matches!(size.get(), Size::Hint(7)));

    let (body, size) = RequestSize::wrap(Body::empty());
    assert!(body.is_end_stream());
    assert!(matches!(size.get(), Size::Hint(0)));
}

#[tokio::test]
async fn response_finalizes_once() {
    for (body, empty, consume, expected) in [
        (Body::from("é"), true, false, Size::Empty),
        (Body::from("é"), false, false, Size::Hint(2)),
        (
            stream(vec![], EndSignal::Complete),
            false,
            false,
            Size::Observed(0),
        ),
        (
            stream(vec![], EndSignal::Pending),
            false,
            false,
            Size::Unknown("cancelled"),
        ),
        (
            stream(
                vec![Ok(Frame::data(Bytes::from_static(b"a")))],
                EndSignal::Pending,
            ),
            false,
            true,
            Size::Observed(1),
        ),
        (
            stream(vec![Err(io::Error::other("test"))], EndSignal::Pending),
            false,
            true,
            Size::Unknown("error"),
        ),
    ] {
        let final_sizes = Arc::new(Mutex::new(Vec::new()));
        let observer = final_sizes.clone();
        let body = response(body, empty, move |size| observer.lock().unwrap().push(size));
        if consume {
            let _ = axum::body::to_bytes(body, 1024).await;
        } else {
            drop(body);
        }
        let sizes = final_sizes.lock().unwrap();
        assert_eq!(sizes.len(), 1);
        assert_eq!(sizes[0].values(), expected.values());
        if let Size::Unknown(expected) = expected {
            assert!(matches!(sizes[0], Size::Unknown(actual) if actual == expected));
        }
    }
    let (send, receive) = tokio::sync::oneshot::channel();
    let overflow = Monitor {
        body: stream(
            vec![Ok(Frame::data(Bytes::from_static(b"a")))],
            EndSignal::Complete,
        ),
        bytes: Some(u64::MAX),
        done: Some(move |size| {
            let _ = send.send(size);
        }),
    };
    let _ = axum::body::to_bytes(Body::new(overflow), 1024).await;
    assert!(matches!(receive.await.unwrap(), Size::Unknown("overflow")));
}
