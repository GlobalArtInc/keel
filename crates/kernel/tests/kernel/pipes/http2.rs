use std::net::{Ipv4Addr, SocketAddr};

use axum::http::Method;
use keel_kernel::http::Served;
use keel_kernel::tls::{Names, TlsMaterial};
use keel_testkit::TestHttp2;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

use super::*;

const URL: &str = "https://keel.test/api/v1/pipe";
const BEARER: (&str, &str) = ("authorization", "Bearer a1");

struct Panel {
    served: Served,
    http: TestHttp2,
}

impl Panel {
    async fn start(harness: &Harness, options: HttpOptions) -> Self {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let material = TlsMaterial::generate(&Names::for_host(Some(SITE), addr)).expect("a pair");
        let http = Http::new(harness.db().clone(), harness.readiness().clone(), options);
        let dispatcher = harness.dispatcher().clone();
        http.attach(dispatcher).expect("the kernel attaches once");
        let served = http.bind_tls(addr, &material).await.expect("a server");

        let wire = TcpStream::connect(served.addr()).await.expect("connected");
        let name = ServerName::try_from(SITE).expect("a name");
        let wire = TlsConnector::from(trusting(&material)).connect(name, wire);
        let wire = wire.await.expect("a TLS handshake");
        assert_eq!(wire.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
        let http = TestHttp2::over(wire).await;
        Self { served, http }
    }

    async fn offer(&self, card: Id, request_id: &str, holder: (&str, &str)) -> String {
        let id_header = REQUEST_ID;
        let headers = [(id_header.as_str(), request_id), holder];
        let url = format!("{ORIGIN}{}", route(OPEN));
        let body = json!({ "id": card }).to_string();
        let asked = self
            .http
            .request(Method::POST, &url, &headers, Some(&body))
            .await;
        offer_in(&asked)
    }

    async fn connect(
        &self,
        url: &str,
        offered: &str,
        headers: &[(&str, &str)],
    ) -> std::result::Result<TestPipe, Answer> {
        let headers = [&[("sec-websocket-protocol", offered)][..], headers].concat();
        self.http.pipe_with(url, "websocket", &headers).await
    }

    async fn opened(&self, card: Id, request_id: &str) -> (TestPipe, DuplexStream) {
        let offered = self.offer(card, request_id, BEARER).await;
        let pipe = self.connect(URL, &offered, &[BEARER]).await;
        let pipe = pipe.expect("a stream");
        (pipe, machine(card).expect("the handler ran"))
    }
}

fn trusting(material: &TlsMaterial) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(material.certificate_pem().as_bytes()) {
        let certificate = certificate.expect("a certificate");
        roots.add(certificate).expect("a trust anchor");
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Arc::new(config)
}

fn refusal(status: u16, key: &str) -> (u16, String) {
    (status, format!("keel.error.{key}"))
}

#[keel_testkit::tokio::test]
async fn a_stream_over_http2_carries_every_byte_and_its_end_leaves_its_neighbour_alone() {
    let harness = Harness::new().module(&DESK).boot().await;
    let first = card_of(&harness, Who::A1).await;
    let second = card_of(&harness, Who::A1).await;
    let panel = Panel::start(&harness, HttpOptions::default()).await;
    let (mut pipe, mut machine) = panel.opened(first, "h2-first").await;
    let (mut other, mut neighbour) = panel.opened(second, "h2-second").await;
    assert_eq!(pipe.protocol(), Some(PIPE_PROTOCOL));

    echoes(&mut pipe, &mut machine).await;
    drop(machine);
    assert_eq!(pipe.next().await, closed(1000, "done"));
    ends(first, "h2-first", "done", MEGABYTE, MEGABYTE).await;

    echoes(&mut other, &mut neighbour).await;
    other.close().await;
    ends(second, "h2-second", "left", MEGABYTE, MEGABYTE).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn keys_a_machine_does_not_read_yet_are_kept_and_leave_the_connection_to_the_others() {
    const KEYS: usize = 3000;
    let harness = Harness::new().module(&DESK).boot().await;
    let first = card_of(&harness, Who::A1).await;
    let second = card_of(&harness, Who::A1).await;
    let panel = Panel::start(&harness, HttpOptions::default()).await;
    let (mut pipe, mut machine) = panel.opened(first, "h2-keys").await;
    let (mut other, mut neighbour) = panel.opened(second, "h2-keys-beside").await;
    let mut typed = vec![b'='; FRAME];
    pipe.send(&typed).await;
    for key in (b'a'..=b'z').cycle().take(KEYS) {
        pipe.send(&[key]).await;
        typed.push(key);
    }

    echoes(&mut other, &mut neighbour).await;
    let health = format!("{ORIGIN}/healthz");
    let health = panel.http.request(Method::GET, &health, &[], None).await;
    assert_eq!(health.status, 200);
    let mut taken = vec![0; typed.len()];
    let taking = machine.read_exact(&mut taken);
    let taking = tokio::time::timeout(SOON, taking).await;
    taking.expect("in time").expect("the input");
    assert!(taken == typed, "the input differs");
    pipe.close().await;
    ends(first, "h2-keys", "left", 0, FRAME + KEYS).await;
    other.close().await;
    ends(second, "h2-keys-beside", "left", MEGABYTE, MEGABYTE).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_stream_over_http2_that_holds_too_much_input_fails_without_its_neighbour() {
    let harness = Harness::new().module(&DESK).boot().await;
    let first = card_of(&harness, Who::A1).await;
    let second = card_of(&harness, Who::A1).await;
    let panel = Panel::start(&harness, with_pipes(tight())).await;
    let (mut pipe, _machine) = panel.opened(first, "h2-overrun").await;
    let (mut other, mut neighbour) = panel.opened(second, "h2-overrun-beside").await;

    overruns(&mut pipe, first, "h2-overrun").await;
    echoes(&mut other, &mut neighbour).await;
    other.close().await;
    ends(second, "h2-overrun-beside", "left", MEGABYTE, MEGABYTE).await;
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_body_nobody_reads_leaves_room_for_the_other_requests_of_its_connection() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let panel = Panel::start(&harness, HttpOptions::default()).await;
    let url = format!("{ORIGIN}{}", route(OPEN));
    let cookie = format!("{SESSION_COOKIE}={UNREAD}");
    let headers = [("cookie", cookie.as_str())];
    let body = " ".repeat(2 * MEGABYTE);
    let unread = panel
        .http
        .request(Method::POST, &url, &headers, Some(&body));
    let other = tokio::time::timeout(SOON, panel.offer(card, "h2-roomy", BEARER));
    tokio::select! {
        biased;
        answer = unread => panic!("its body was not read: {}", answer.status),
        offered = other => drop(offered.expect("room for the other request")),
    }
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_handshake_over_http2_is_refused_for_all_that_refuses_one_over_http1() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let panel = Panel::start(&harness, HttpOptions::default()).await;
    let cookie = session_of(&harness, Who::A1, "h2-refused");
    let holder = ("cookie", cookie.as_str());
    let own = ("origin", ORIGIN);
    let foreign = ("origin", "https://shop.keel.test");
    let elsewhere = ("host", "shop.keel.test");
    let offered = panel.offer(card, "h2-refused", holder).await;

    for (headers, expected) in [
        (vec![holder, foreign], refusal(403, "cross_site")),
        (vec![holder], refusal(403, "cross_site")),
        (vec![holder, foreign, elsewhere], refusal(403, "cross_site")),
        (vec![holder, own, elsewhere], refusal(403, "cross_site")),
        (vec![own], refusal(401, "unauthenticated")),
    ] {
        let refused = panel.connect(URL, &offered, &headers).await;
        let refused = refused.expect_err("no stream");
        assert_eq!(declined(&refused), expected, "{headers:?}");
    }
    let headers = [holder, own];
    let alien = panel.http.pipe_with(URL, "connect-udp", &headers).await;
    let alien = alien.expect_err("another protocol");
    assert_eq!(declined(&alien), refusal(422, "pipe_upgrade"));
    let bare = panel.http.request(Method::CONNECT, URL, &headers, None);
    assert_eq!(declined(&bare.await), refusal(404, "route_not_found"));
    let boot = format!("{ORIGIN}/api/v1/boot");
    let astray = panel.connect(&boot, &offered, &headers).await;
    assert_eq!(astray.expect_err("another route").status, 405);

    let pipe = panel.connect(URL, &offered, &headers).await;
    pipe.expect("the ticket still works").close().await;
    ends_unused(card, "h2-refused", "left").await;
    let spent = panel.connect(URL, &offered, &headers).await;
    assert_eq!(declined(&spent.expect_err("spent")), invalid());
    harness.readiness().draining();
    let late = panel.connect(URL, &offered, &headers).await;
    let late = late.expect_err("the server stops");
    assert_eq!(declined(&late), refusal(503, "pipe_draining"));
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn an_origin_over_http2_is_held_against_the_forwarded_host_of_a_trusted_proxy_alone() {
    const UPSTREAM: &str = "https://upstream.test:1500";
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let url = format!("{UPSTREAM}{PIPE_PATH}");
    let loopback = "127.0.0.0/8".parse().expect("a net");
    for (order, trusted_proxies, own, foreign) in [
        ("h2-trusted", vec![loopback], ORIGIN, UPSTREAM),
        ("h2-untrusted", vec![], UPSTREAM, ORIGIN),
    ] {
        let options = HttpOptions {
            trusted_proxies,
            ..HttpOptions::default()
        };
        let panel = Panel::start(&harness, options).await;
        let cookie = session_of(&harness, Who::A1, order);
        let holder = ("cookie", cookie.as_str());
        let forwarded = ("x-forwarded-host", SITE);
        let offered = panel.offer(card, order, holder).await;
        for headers in [
            vec![holder, forwarded, ("origin", foreign)],
            vec![holder, forwarded],
        ] {
            let refused = panel.connect(&url, &offered, &headers).await;
            let refused = refused.expect_err(order);
            assert_eq!(declined(&refused), refusal(403, "cross_site"), "{order}");
        }
        let headers = [holder, forwarded, ("origin", own)];
        let pipe = panel.connect(&url, &offered, &headers).await;
        pipe.expect(order).close().await;
        ends_unused(card, order, "left").await;
    }
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn a_server_that_stops_ends_a_stream_over_http2_as_one_over_http1_and_as_soon() {
    let harness = Harness::new().module(&DESK).boot().await;
    let told = card_of(&harness, Who::A1).await;
    let mute = card_of(&harness, Who::A1).await;
    let panel = Panel::start(&harness, HttpOptions::default()).await;
    let (mut pipe, _machine) = panel.opened(told, "h2-stop-told").await;
    let (unread, _idle) = panel.opened(mute, "h2-stop-mute").await;

    let started = Instant::now();
    let stop = async {
        panel.served.stop().await.expect("the server stops");
        started.elapsed()
    };
    let (took, last) = tokio::join!(stop, pipe.next());
    assert_eq!(last, closed(1012, "draining"));
    assert!(took < PIPE_SHUTDOWN_GRACE, "{took:?}");
    for (card, order) in [(told, "h2-stop-told"), (mute, "h2-stop-mute")] {
        ends(card, order, "draining", 0, 0).await;
    }
    drop(unread);
    harness.finish().await;
}

#[keel_testkit::tokio::test]
async fn neither_the_ticket_nor_the_bytes_of_a_stream_over_http2_reach_a_log() {
    let harness = Harness::new().module(&DESK).boot().await;
    let card = card_of(&harness, Who::A1).await;
    let panel = Panel::start(&harness, HttpOptions::default()).await;
    let (journal, logging) = journalled("trace");
    let offered = async {
        let offered = panel.offer(card, "h2-hushed", BEARER).await;
        let pipe = panel.connect(URL, &offered, &[BEARER]).await;
        let mut pipe = pipe.expect("a stream");
        let mut machine = machine(card).expect("the handler ran");
        pipe.send(b"typed-by-hand").await;
        let mut typed = [0; 13];
        machine.read_exact(&mut typed).await.expect("the input");
        drop(machine);
        assert_eq!(pipe.next().await, closed(1000, "done"));
        ends(card, "h2-hushed", "done", 0, 13).await;
        offered
    }
    .with_subscriber(Dispatch::none())
    .await;
    drop(logging);
    harness.finish().await;

    let journal = journal.text();
    assert!(journal.contains("a byte stream ended"), "{journal}");
    let ticket = offered.rsplit(' ').next().expect("a ticket");
    for content in [ticket, "typed-by-hand"] {
        assert!(!journal.contains(content), "{content}");
    }
}
