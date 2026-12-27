use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::header::{SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_PROTOCOL};
use axum::http::{HeaderName, Method, Request, Response, StatusCode};
use hyper::body::Incoming;
use hyper::client::conn::http2::{self, SendRequest};
use hyper::ext::Protocol;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::http::Answer;
use crate::pipe::{TestPipe, within};

const SETTLE: Duration = Duration::from_millis(5);
const VERSION: (&str, &str) = ("sec-websocket-version", "13");

pub struct TestHttp2 {
    sender: SendRequest<Body>,
}

impl TestHttp2 {
    pub async fn over<S>(stream: S) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let handshake = http2::handshake::<_, _, Body>(TokioExecutor::new(), TokioIo::new(stream));
        let (sender, connection) = match within("the HTTP/2 handshake", handshake).await {
            Ok(opened) => opened,
            Err(error) => panic!("the HTTP/2 handshake failed: {error}"),
        };
        within("the announcement of the extended CONNECT", async {
            while !connection.is_extended_connect_protocol_enabled() {
                tokio::time::sleep(SETTLE).await;
            }
        })
        .await;
        tokio::spawn(async move {
            if let Err(error) = connection.await {
                tracing::debug!(error = %error, "an HTTP/2 connection broke");
            }
        });
        Self { sender }
    }

    pub async fn request(
        &self,
        method: Method,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> Answer {
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_owned()));
        let answer = self.send(built(method, url, headers, body)).await;
        answered(url, answer).await
    }

    pub async fn pipe_with(
        &self,
        url: &str,
        protocol: &'static str,
        headers: &[(&str, &str)],
    ) -> Result<TestPipe, Answer> {
        let headers = [&[VERSION][..], headers].concat();
        let mut request = built(Method::CONNECT, url, &headers, Body::empty());
        request
            .extensions_mut()
            .insert(Protocol::from_static(protocol));
        let mut answer = self.send(request).await;
        if answer.status() != StatusCode::OK {
            return Err(answered(url, answer).await);
        }
        let said = |name: HeaderName| {
            let value = answer.headers().get(name)?;
            Some(String::from_utf8_lossy(value.as_bytes()).into_owned())
        };
        let protocol = said(SEC_WEBSOCKET_PROTOCOL);
        let accept = said(SEC_WEBSOCKET_ACCEPT);
        match within("the upgrade", hyper::upgrade::on(&mut answer)).await {
            Ok(upgraded) => Ok(TestPipe::upgraded(TokioIo::new(upgraded), protocol, accept).await),
            Err(error) => panic!("the stream of {url} did not open: {error}"),
        }
    }

    async fn send(&self, request: Request<Body>) -> Response<Incoming> {
        let url = request.uri().clone();
        let mut sender = self.sender.clone();
        match within("the answer", sender.send_request(request)).await {
            Ok(answer) => answer,
            Err(error) => panic!("the request to {url} failed: {error}"),
        }
    }
}

fn built(method: Method, url: &str, headers: &[(&str, &str)], body: Body) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(url);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    match request.body(body) {
        Ok(request) => request,
        Err(error) => panic!("the request to {url} is malformed: {error}"),
    }
}

async fn answered(url: &str, answer: Response<Incoming>) -> Answer {
    let (head, body) = answer.into_parts();
    let body = match within("the body", to_bytes(Body::new(body), usize::MAX)).await {
        Ok(body) => body,
        Err(error) => panic!("reading the answer to {url} failed: {error}"),
    };
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Answer {
        status: head.status.as_u16(),
        headers: head
            .headers
            .iter()
            .map(|(name, value)| (name.as_str().to_owned(), text(value.as_bytes())))
            .collect(),
        body: text(&body),
    }
}
