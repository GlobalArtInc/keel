use std::io;
use std::net::Ipv6Addr;

use axum::http::uri::Authority;
use axum_server::accept::Accept;
use futures::future::BoxFuture;
use httparse::{EMPTY_HEADER, Request, Status};
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy, sink};
use tokio::net::TcpStream;

use super::gate::{Gate, Held};

// https://www.rfc-editor.org/rfc/rfc8446#section-5.1
const HANDSHAKE_RECORD: u8 = 0x16;
const HEAD: usize = 8 * 1024;
const HEADERS: usize = 100;
const LEFTOVER: u64 = 1024 * 1024;
const END: &[u8] = b"\r\n\r\n";
const REFUSAL: &str = "This port speaks HTTPS. Open it with https://";
const PROXY_REFUSAL: &str =
    "This port speaks HTTPS. A proxy in front of it has to connect with https://";
const PROXY_HEADERS: [&str; 5] = [
    "forwarded",
    "via",
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-real-ip",
];

#[derive(Clone, Debug)]
pub(super) struct Greeted(pub(super) Gate);

impl<S: Send + 'static> Accept<TcpStream, S> for Greeted {
    type Stream = Held;
    type Service = S;
    type Future = BoxFuture<'static, io::Result<(Held, S)>>;

    fn accept(&self, stream: TcpStream, service: S) -> Self::Future {
        let admitted = self.0.accept(stream, service);
        Box::pin(async move {
            let (mut held, service) = admitted.await?;
            greet(&mut held.stream).await?;
            Ok((held, service))
        })
    }
}

async fn greet(stream: &mut TcpStream) -> io::Result<()> {
    let mut first = [0];
    if stream.peek(&mut first).await? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    match first[0] {
        HANDSHAKE_RECORD => Ok(()),
        b'A'..=b'Z' => {
            let peer = stream.peer_addr()?.ip();
            tracing::debug!(%peer, "a connection speaks plain http and is sent to https");
            turn_away(stream).await?;
            Err(io::Error::other("the connection speaks plain http"))
        }
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

async fn turn_away(stream: &mut TcpStream) -> io::Result<()> {
    let head = read_head(stream).await?;
    stream.write_all(answer(&head).as_bytes()).await?;
    stream.shutdown().await?;
    copy(&mut stream.take(LEFTOVER), &mut sink()).await?;
    Ok(())
}

async fn read_head(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(HEAD);
    let mut reader = stream.take(HEAD as u64);
    loop {
        let from = head.len().saturating_sub(END.len() - 1);
        let read = reader.read_buf(&mut head).await?;
        if read == 0 || head[from..].windows(END.len()).any(|part| part == END) {
            return Ok(head);
        }
    }
}

fn answer(head: &[u8]) -> String {
    let refusal = match location(head) {
        Ok(location) => {
            return format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\n\
                 Cache-Control: no-store\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            );
        }
        Err(refusal) => refusal,
    };
    let length = refusal.len();
    // https://www.rfc-editor.org/rfc/rfc9110#section-9.3.2
    let body = if head.starts_with(b"HEAD ") {
        ""
    } else {
        refusal
    };
    format!(
        "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Connection: close\r\nContent-Length: {length}\r\n\r\n{body}"
    )
}

fn location(head: &[u8]) -> Result<String, &'static str> {
    let mut headers = [EMPTY_HEADER; HEADERS];
    let mut request = Request::new(&mut headers);
    let Ok(Status::Complete(_)) = request.parse(head) else {
        return Err(REFUSAL);
    };
    let proxied = request.headers.iter().any(|header| {
        let same = |name: &&str| header.name.eq_ignore_ascii_case(name);
        PROXY_HEADERS.iter().any(same)
    });
    if proxied || request.version != Some(1) {
        return Err(PROXY_REFUSAL);
    }
    if !matches!(request.method, Some("GET" | "HEAD")) {
        return Err(REFUSAL);
    }
    let target = request.path.ok_or(REFUSAL)?;
    if !target.starts_with('/') || !target.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(REFUSAL);
    }
    let mut hosts = request
        .headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("host"));
    let (Some(host), None) = (hosts.next(), hosts.next()) else {
        return Err(REFUSAL);
    };
    let host = address(host.value).ok_or(REFUSAL)?;
    Ok(format!("https://{host}{target}"))
}

fn address(value: &[u8]) -> Option<&str> {
    let known = |byte: &u8| byte.is_ascii_alphanumeric() || b".-:[]".contains(byte);
    if !value.iter().all(known) {
        return None;
    }
    let text = std::str::from_utf8(value).ok()?;
    let authority = text.parse::<Authority>().ok()?;
    let host = authority.host();
    let named = match host.strip_prefix('[') {
        Some(rest) => rest.strip_suffix(']')?.parse::<Ipv6Addr>().is_ok(),
        None => !host.is_empty() && !host.contains(['[', ']']),
    };
    let port = text.strip_prefix(host)?;
    let numbered = match port.strip_prefix(':') {
        Some(number) => number.parse::<u16>().is_ok(),
        None => port.is_empty(),
    };
    (named && numbered).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn located(host: &str, target: &str) -> Option<String> {
        location(format!("GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes()).ok()
    }

    #[test]
    fn a_get_and_a_head_are_sent_to_the_same_address_over_https() {
        for method in ["GET", "HEAD"] {
            let head =
                format!("{method} /f/a?b=c&d=%20 HTTP/1.1\r\nhost: example.test:1500\r\n\r\n");
            assert_eq!(
                answer(head.as_bytes()),
                "HTTP/1.1 307 Temporary Redirect\r\n\
                 Location: https://example.test:1500/f/a?b=c&d=%20\r\n\
                 Cache-Control: no-store\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            );
        }
    }

    #[test]
    fn a_host_is_a_name_or_an_address_with_an_optional_port_and_nothing_else() {
        for good in [
            "example.test",
            "192.0.2.1:1500",
            "[2001:db8::1]:1500",
            "[::1]",
        ] {
            let expected = format!("https://{good}/");
            assert_eq!(located(good, "/"), Some(expected), "{good}");
        }
        for bad in [
            "",
            ":1500",
            "example.test:",
            "example.test:port",
            "example.test:65536",
            "user@example.test",
            "example.test/path",
            "example.test, other.test",
            "example.test\revil",
            "example.test\nevil",
            "2001:db8::1",
            "[example]",
            "[::1]1500",
            "ex\u{e4}mple.test",
        ] {
            assert_eq!(located(bad, "/"), None, "{bad:?}");
        }
    }

    #[test]
    fn a_target_is_a_path_of_printable_ascii() {
        for bad in ["*", "http://example.test/", "/\u{e4}", "/a\u{1}", "/a b"] {
            assert_eq!(located("example.test", bad), None, "{bad:?}");
        }
    }

    #[test]
    fn any_other_request_is_refused_in_words() {
        let refused = "HTTP/1.1 400 Bad Request\r\n\
             Content-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\
             Content-Length: 45\r\n\r\n";
        for head in [
            "POST / HTTP/1.1\r\nHost: example.test\r\n\r\n",
            "GET / HTTP/1.1\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: example.test\r\nHost: example.test\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: example.test\r\n",
        ] {
            let expected = format!("{refused}This port speaks HTTPS. Open it with https://");
            assert_eq!(answer(head.as_bytes()), expected, "{head:?}");
        }
        assert_eq!(answer(b"HEAD / HTTP/1.1\r\n\r\n"), refused);
    }

    #[test]
    fn a_request_that_came_through_a_proxy_is_refused_without_the_values_of_its_headers() {
        for name in [
            "Forwarded",
            "VIA",
            "x-forwarded-for",
            "X-Forwarded-Proto",
            "X-Real-IP",
        ] {
            let head = format!("GET / HTTP/1.1\r\nHost: example.test\r\n{name}: a\r\n\r\n");
            assert_eq!(
                answer(head.as_bytes()),
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain; charset=utf-8\r\n\
                 Connection: close\r\nContent-Length: 75\r\n\r\n\
                 This port speaks HTTPS. A proxy in front of it has to connect with https://",
                "{name}"
            );
        }
    }

    #[test]
    fn a_request_over_http_1_0_is_refused_as_one_of_a_proxy() {
        let refused = location(b"GET / HTTP/1.0\r\nHost: example.test\r\n\r\n");
        assert_eq!(refused, Err(PROXY_REFUSAL));
    }
}
