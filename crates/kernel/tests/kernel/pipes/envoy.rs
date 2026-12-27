use std::net::TcpListener;

use testcontainers::core::WaitFor;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};

use super::*;

const IMAGE: &str = "mirror.gcr.io/envoyproxy/envoy";
const TAG: &str =
    "distroless-v1.38.3@sha256:574348fada8eb1130b448132287d76626dfb07525b16668075382f8e154a45a8";
const CONFIG: &str = "/etc/envoy/envoy.json";
const CLUSTER: &str = "panel";
const PATIENT: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_secs(17);

struct Envoy {
    addr: SocketAddr,
    admin: SocketAddr,
    _container: ContainerAsync<GenericImage>,
}

impl Envoy {
    async fn start(panel: &Panel, idle: Duration) -> Self {
        let [addr, admin] = free_addresses();
        let config = config(addr, admin, panel, idle).to_string().into_bytes();
        let container = GenericImage::new(IMAGE, TAG)
            .with_wait_for(WaitFor::message_on_either_std(
                "starting main dispatch loop",
            ))
            .with_network("host")
            .with_copy_to(CONFIG, config)
            .with_cmd(["-c", CONFIG, "--concurrency", "1", "--disable-hot-restart"])
            .start()
            .await
            .unwrap_or_else(|error| panic!("{IMAGE}:{TAG} could not be started: {error}"));
        Self {
            addr,
            admin,
            _container: container,
        }
    }

    async fn connect(
        &self,
        offered: &str,
        cookie: Option<&str>,
    ) -> std::result::Result<TestPipe, Answer> {
        let mut headers = vec![
            ("host", SITE),
            ("origin", ORIGIN),
            ("sec-websocket-protocol", offered),
        ];
        headers.extend(cookie.map(|cookie| ("cookie", cookie)));
        let wire = dialled(self.addr).await;
        TestPipe::connect_over(wire, PIPE_PATH, &headers).await
    }

    async fn opened(
        &self,
        panel: &Panel,
        card: Id,
        request_id: &str,
        cookie: &str,
    ) -> (TestPipe, DuplexStream) {
        let offered = panel.offer(card, request_id, ("cookie", cookie)).await;
        let pipe = self.connect(&offered, Some(cookie)).await;
        let pipe = pipe.expect("a stream");
        (pipe, machine(card).expect("the handler ran"))
    }

    async fn counted(&self, counter: &str) -> u64 {
        keel_kernel::tls::install_provider();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(SOON)
            .build()
            .expect("a client");
        let url = format!("http://{}/stats", self.admin);
        let answer = client.get(url).send().await.expect("the admin answers");
        let stats = answer.text().await.expect("the counters");
        let name = format!("cluster.{CLUSTER}.{counter}: ");
        let value = stats.lines().find_map(|line| line.strip_prefix(&name));
        value
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("no {name}among {stats}"))
    }
}

fn free_addresses() -> [SocketAddr; 2] {
    let held = [(); 2].map(|()| TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port"));
    held.map(|listener| listener.local_addr().expect("its address"))
}

async fn dialled(addr: SocketAddr) -> TcpStream {
    let dialling = async {
        loop {
            if let Ok(wire) = TcpStream::connect(addr).await {
                break wire;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let wire = tokio::time::timeout(SOON, dialling).await;
    wire.unwrap_or_else(|_| panic!("nothing listens on {addr}"))
}

fn socket(addr: SocketAddr) -> Value {
    json!({ "socket_address": { "address": addr.ip().to_string(), "port_value": addr.port() } })
}

fn config(addr: SocketAddr, admin: SocketAddr, panel: &Panel, idle: Duration) -> Value {
    let connections = json!({
        "@type": "type.googleapis.com/envoy.extensions.filters.network.http_connection_manager.v3.HttpConnectionManager",
        "stat_prefix": "entry",
        "upgrade_configs": [{ "upgrade_type": "websocket" }],
        "stream_idle_timeout": format!("{}s", idle.as_secs()),
        "route_config": {
            "virtual_hosts": [{
                "name": CLUSTER,
                "domains": ["*"],
                "routes": [{ "match": { "prefix": "/" }, "route": { "cluster": CLUSTER } }],
            }],
        },
        "http_filters": [{
            "name": "envoy.filters.http.router",
            "typed_config": {
                "@type": "type.googleapis.com/envoy.extensions.filters.http.router.v3.Router",
            },
        }],
    });
    let cluster = json!({
        "name": CLUSTER,
        "type": "STATIC",
        "connect_timeout": "10s",
        "load_assignment": {
            "cluster_name": CLUSTER,
            "endpoints": [{
                "lb_endpoints": [{ "endpoint": { "address": socket(panel.served.addr()) } }],
            }],
        },
        "transport_socket": {
            "name": "envoy.transport_sockets.tls",
            "typed_config": {
                "@type": "type.googleapis.com/envoy.extensions.transport_sockets.tls.v3.UpstreamTlsContext",
                "sni": SITE,
                "common_tls_context": {
                    "validation_context": {
                        "trusted_ca": { "inline_string": panel.certificate },
                    },
                },
            },
        },
        "typed_extension_protocol_options": {
            "envoy.extensions.upstreams.http.v3.HttpProtocolOptions": {
                "@type": "type.googleapis.com/envoy.extensions.upstreams.http.v3.HttpProtocolOptions",
                "auto_config": { "http2_protocol_options": { "allow_connect": true } },
            },
        },
    });
    json!({
        "admin": { "address": socket(admin) },
        "static_resources": {
            "listeners": [{
                "name": "entry",
                "address": socket(addr),
                "filter_chains": [{
                    "filters": [{
                        "name": "envoy.filters.network.http_connection_manager",
                        "typed_config": connections,
                    }],
                }],
            }],
            "clusters": [cluster],
        },
    })
}

fn pinging(ping: Duration) -> HttpOptions {
    with_pipes(PipeOptions {
        ping,
        ..PipeOptions::default()
    })
}

#[keel_testkit::tokio::test]
#[ignore = "starts Envoy in a container"]
async fn a_browser_stream_through_envoy_crosses_http2_and_carries_every_byte() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let first = card_of(&harness, Who::A1).await;
    let second = card_of(&harness, Who::A1).await;
    let panel = Panel::start(&harness, HttpOptions::default()).await;
    let envoy = Envoy::start(&panel, PATIENT).await;
    let cookie = session_of(&harness, Who::A1, "envoy-bytes");

    let offered = panel.offer(first, "envoy-first", ("cookie", &cookie)).await;
    let stranger = envoy.connect(&offered, None).await;
    let stranger = stranger.expect_err("no session");
    assert_eq!(declined(&stranger), refusal(401, "unauthenticated"));
    let pipe = envoy.connect(&offered, Some(&cookie)).await;
    let mut pipe = pipe.expect("a stream");
    let mut near = machine(first).expect("the handler ran");
    assert_eq!(pipe.protocol(), Some(PIPE_PROTOCOL));
    let (mut other, mut beside) = envoy.opened(&panel, second, "envoy-second", &cookie).await;

    tokio::join!(
        echoes(&mut pipe, &mut near),
        echoes(&mut other, &mut beside)
    );
    drop(near);
    assert_eq!(pipe.next().await, closed(1000, "done"));
    ends(first, "envoy-first", "done", MEGABYTE, MEGABYTE).await;
    other.close().await;
    ends(second, "envoy-second", "left", MEGABYTE, MEGABYTE).await;

    assert_eq!(envoy.counted("upstream_cx_http2_total").await, 1);
    assert_eq!(envoy.counted("upstream_cx_http1_total").await, 0);
    harness.finish().await;
}

#[keel_testkit::tokio::test]
#[ignore = "starts Envoy in a container"]
async fn a_quiet_stream_through_envoy_outlives_its_limits_only_while_the_kernel_pings() {
    let harness = Harness::new().module(&DESK).module(&WARDEN).boot().await;
    let mute = card_of(&harness, Who::A1).await;
    let pinged = card_of(&harness, Who::A1).await;
    let cookie = session_of(&harness, Who::A1, "envoy-quiet");

    let panel = Panel::start(&harness, pinging(Duration::from_secs(60))).await;
    let envoy = Envoy::start(&panel, IDLE).await;
    let (mut cut, _idle) = envoy.opened(&panel, mute, "envoy-mute", &cookie).await;
    let started = Instant::now();
    assert_eq!(cut.next().await, PipeFrame::Gone);
    let took = started.elapsed();
    assert!(took > IDLE - Duration::from_secs(1), "{took:?}");
    assert!(took < IDLE * 2, "{took:?}");

    let panel = Panel::start(&harness, pinging(Duration::from_secs(1))).await;
    let envoy = Envoy::start(&panel, IDLE).await;
    let (mut pipe, mut near) = envoy.opened(&panel, pinged, "envoy-pinged", &cookie).await;
    tokio::select! {
        frame = pipe.next() => panic!("the stream did not last: {frame:?}"),
        () = tokio::time::sleep(QUIET) => {}
    }
    echoes(&mut pipe, &mut near).await;
    pipe.close().await;
    ends(pinged, "envoy-pinged", "left", MEGABYTE, MEGABYTE).await;
    harness.finish().await;
}
